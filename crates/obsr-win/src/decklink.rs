//! Blackmagic DeckLink input ("decklink-input", plugins/decklink): the
//! DeckLink driver's COM API (interfaces as in DeckLink SDK 12, the version
//! OBS builds against). Video arrives as 8-bit YUV 4:2:2 ('2vuy') and is
//! converted to BGRA; audio (48 kHz, 16-bit, stereo) goes to the mixer like
//! a media source's audio.

#![allow(non_snake_case)]

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex, OnceLock};

use windows::core::{
    implement, interface, IUnknown, IUnknown_Vtbl, Interface, BSTR, GUID, HRESULT,
};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};

use crate::clock::now_ns;
use crate::compositor::AlphaMode;
use crate::d3d::Device;
use crate::sources::VideoInput;

const CLSID_ITERATOR: GUID = GUID::from_u128(0xBA6C6F44_6DA5_4DCE_94AA_EE2D1372A676);
const FMT_2VUY: u32 = 0x3276_7579;
const ENABLE_FORMAT_DETECTION: u32 = 1;
const AUDIO_48K: u32 = 48000;
const AUDIO_16BIT: u32 = 16;
const MODE_HD1080P30: u32 = 0x4870_3330;

#[interface("50FB36CD-3063-4B73-BDBB-958087F2D8BA")]
unsafe trait IDeckLinkIterator: IUnknown {
    fn Next(&self, out: *mut *mut c_void) -> HRESULT;
}

#[interface("C418FBDD-0587-48ED-8FE5-640F0A14AF91")]
unsafe trait IDeckLink: IUnknown {
    fn GetModelName(&self, name: *mut BSTR) -> HRESULT;
    fn GetDisplayName(&self, name: *mut BSTR) -> HRESULT;
}

#[interface("3EB2C1AB-0A3D-4523-A3AD-F40D7FB14E78")]
unsafe trait IDeckLinkDisplayMode: IUnknown {
    fn GetName(&self, name: *mut BSTR) -> HRESULT;
    fn GetDisplayMode(&self) -> u32;
    fn GetWidth(&self) -> i32;
    fn GetHeight(&self) -> i32;
}

#[interface("9C88499F-F601-4021-B80B-032E4EB41C35")]
unsafe trait IDeckLinkDisplayModeIterator: IUnknown {
    fn Next(&self, out: *mut *mut c_void) -> HRESULT;
}

#[interface("C21CDB6E-F414-46E4-A636-80A566E0ED37")]
unsafe trait IDeckLinkInput: IUnknown {
    fn DoesSupportVideoMode(
        &self,
        c: u32,
        m: u32,
        pf: u32,
        conv: u32,
        f: u32,
        actual: *mut u32,
        ok: *mut i32,
    ) -> HRESULT;
    fn GetDisplayMode(&self, m: u32, out: *mut *mut c_void) -> HRESULT;
    fn GetDisplayModeIterator(&self, out: *mut *mut c_void) -> HRESULT;
    fn SetScreenPreviewCallback(&self, cb: *mut c_void) -> HRESULT;
    fn EnableVideoInput(&self, mode: u32, pf: u32, flags: u32) -> HRESULT;
    fn DisableVideoInput(&self) -> HRESULT;
    fn GetAvailableVideoFrameCount(&self, n: *mut u32) -> HRESULT;
    fn SetVideoInputFrameMemoryAllocator(&self, a: *mut c_void) -> HRESULT;
    fn EnableAudioInput(&self, rate: u32, ty: u32, ch: u32) -> HRESULT;
    fn DisableAudioInput(&self) -> HRESULT;
    fn GetAvailableAudioSampleFrameCount(&self, n: *mut u32) -> HRESULT;
    fn StartStreams(&self) -> HRESULT;
    fn StopStreams(&self) -> HRESULT;
    fn PauseStreams(&self) -> HRESULT;
    fn FlushStreams(&self) -> HRESULT;
    fn SetCallback(&self, cb: *mut c_void) -> HRESULT;
}

#[interface("3F716FE0-F023-4111-BE5D-EF4414C05B17")]
unsafe trait IDeckLinkVideoFrame: IUnknown {
    fn GetWidth(&self) -> i32;
    fn GetHeight(&self) -> i32;
    fn GetRowBytes(&self) -> i32;
    fn GetPixelFormat(&self) -> u32;
    fn GetFlags(&self) -> u32;
    fn GetBytes(&self, out: *mut *mut c_void) -> HRESULT;
}

#[interface("E43D5870-2894-11DE-8C30-0800200C9A66")]
unsafe trait IDeckLinkAudioInputPacket: IUnknown {
    fn GetSampleFrameCount(&self) -> i32;
    fn GetBytes(&self, out: *mut *mut c_void) -> HRESULT;
}

#[interface("C6FCE4C9-C4E4-4047-82FB-5D238232A902")]
unsafe trait IDeckLinkInputCallback: IUnknown {
    fn VideoInputFormatChanged(&self, events: u32, mode: *mut c_void, flags: u32) -> HRESULT;
    fn VideoInputFrameArrived(&self, frame: *mut c_void, audio: *mut c_void) -> HRESULT;
}

/// Display names of the installed DeckLink devices.
pub fn devices() -> Vec<String> {
    // the properties panel asks every frame: refresh at most every 5 s
    static C: Mutex<Option<(std::time::Instant, Vec<String>)>> = Mutex::new(None);
    let mut c = C.lock().unwrap();
    if let Some((t, v)) = c.as_ref() {
        if t.elapsed() < std::time::Duration::from_secs(5) {
            return v.clone();
        }
    }
    let v: Vec<String> = devices_raw().into_iter().map(|d| d.0).collect();
    *c = Some((std::time::Instant::now(), v.clone()));
    v
}

fn devices_raw() -> Vec<(String, IDeckLink)> {
    let mut out = Vec::new();
    unsafe {
        let Ok(it) = CoCreateInstance::<_, IDeckLinkIterator>(&CLSID_ITERATOR, None, CLSCTX_ALL)
        else {
            return out;
        };
        loop {
            let mut p: *mut c_void = std::ptr::null_mut();
            if it.Next(&mut p).is_err() || p.is_null() {
                break;
            }
            let d = IDeckLink::from_raw(p);
            let mut name = BSTR::new();
            let _ = d.GetDisplayName(&mut name);
            out.push((name.to_string(), d));
        }
    }
    out
}

/// Latest frame + audio sink, shared with the driver's callback thread.
pub struct Shared {
    frame: Mutex<(Vec<u8>, u32, u32, u64)>,
    audio_sink: Mutex<Option<crate::media::MediaAudioSink>>,
    pub audio_generation: AtomicU64,
}

impl Shared {
    pub fn set_audio_sink(&self, sink: crate::media::MediaAudioSink) {
        *self.audio_sink.lock().unwrap() = Some(sink);
    }
}

fn registry() -> &'static Mutex<HashMap<String, Arc<Shared>>> {
    static R: OnceLock<Mutex<HashMap<String, Arc<Shared>>>> = OnceLock::new();
    R.get_or_init(Default::default)
}

/// The running input of a source (for its audio).
pub fn input(source: &str) -> Option<Arc<Shared>> {
    registry().lock().unwrap().get(source).cloned()
}

#[implement(IDeckLinkInputCallback)]
struct Callback {
    shared: Arc<Shared>,
    input: Mutex<Option<IDeckLinkInput>>,
}

/// UYVY (BT.709 limited) → BGRA
fn uyvy_to_bgra(src: &[u8], row: usize, w: usize, h: usize, out: &mut Vec<u8>) {
    out.resize(w * h * 4, 255);
    let c = |v: i32| v.clamp(0, 255) as u8;
    for y in 0..h {
        let s = &src[y * row..];
        let d = &mut out[y * w * 4..(y + 1) * w * 4];
        for x in 0..w / 2 {
            let (u, y0, v, y1) = (
                s[x * 4] as i32 - 128,
                s[x * 4 + 1] as i32 - 16,
                s[x * 4 + 2] as i32 - 128,
                s[x * 4 + 3] as i32 - 16,
            );
            for (k, yy) in [y0, y1].into_iter().enumerate() {
                let yv = 298 * yy;
                let i = (x * 2 + k) * 4;
                d[i] = c((yv + 541 * u + 128) >> 8);
                d[i + 1] = c((yv - 55 * u - 136 * v + 128) >> 8);
                d[i + 2] = c((yv + 459 * v + 128) >> 8);
                d[i + 3] = 255;
            }
        }
    }
}

impl IDeckLinkInputCallback_Impl for Callback_Impl {
    unsafe fn VideoInputFormatChanged(
        &self,
        _events: u32,
        mode: *mut c_void,
        _flags: u32,
    ) -> HRESULT {
        // follow the detected signal (OBS: "auto" mode)
        if let (Some(m), Some(inp)) = (
            IDeckLinkDisplayMode::from_raw_borrowed(&mode),
            self.input.lock().unwrap().as_ref(),
        ) {
            let id = m.GetDisplayMode();
            let _ = inp.PauseStreams();
            let _ = inp.EnableVideoInput(id, FMT_2VUY, ENABLE_FORMAT_DETECTION);
            let _ = inp.FlushStreams();
            let _ = inp.StartStreams();
            log::info!("DeckLink: signal {}x{}", m.GetWidth(), m.GetHeight());
        }
        HRESULT(0)
    }

    unsafe fn VideoInputFrameArrived(&self, frame: *mut c_void, audio: *mut c_void) -> HRESULT {
        let ts = now_ns();
        if let Some(f) = IDeckLinkVideoFrame::from_raw_borrowed(&frame) {
            let (w, h, row) = (
                f.GetWidth().max(0) as usize,
                f.GetHeight().max(0) as usize,
                f.GetRowBytes().max(0) as usize,
            );
            let mut p: *mut c_void = std::ptr::null_mut();
            if w > 0
                && h > 0
                && f.GetPixelFormat() == FMT_2VUY
                && f.GetBytes(&mut p).is_ok()
                && !p.is_null()
            {
                let src = std::slice::from_raw_parts(p as *const u8, row * h);
                let mut fr = self.shared.frame.lock().unwrap();
                uyvy_to_bgra(src, row, w, h, &mut fr.0);
                fr.1 = w as u32;
                fr.2 = h as u32;
                fr.3 += 1;
            }
        }
        if let Some(a) = IDeckLinkAudioInputPacket::from_raw_borrowed(&audio) {
            let n = a.GetSampleFrameCount().max(0) as usize;
            let mut p: *mut c_void = std::ptr::null_mut();
            if n > 0 && a.GetBytes(&mut p).is_ok() && !p.is_null() {
                let s = std::slice::from_raw_parts(p as *const i16, n * 2);
                let l: Vec<f32> = s.iter().step_by(2).map(|v| *v as f32 / 32768.0).collect();
                let r: Vec<f32> = s
                    .iter()
                    .skip(1)
                    .step_by(2)
                    .map(|v| *v as f32 / 32768.0)
                    .collect();
                if let Some(sink) = self.shared.audio_sink.lock().unwrap().as_mut() {
                    sink(ts, AUDIO_48K, &[&l, &r]);
                }
            }
        }
        HRESULT(0)
    }
}

pub struct DeckLinkSource {
    name: String,
    input: Option<IDeckLinkInput>,
    shared: Arc<Shared>,
    tex: Option<(ID3D11Texture2D, u32, u32)>,
    uploaded: u64,
    dev: Device,
    _cb: Option<IDeckLinkInputCallback>,
}

unsafe impl Send for DeckLinkSource {}

impl DeckLinkSource {
    /// obs decklink-input settings: "device_name" / "device_hash" (we match the
    /// display name), "mode_id" (-1 = auto detect).
    pub fn new(dev: &Device, name: &str, s: &serde_json::Map<String, serde_json::Value>) -> Self {
        let shared = Arc::new(Shared {
            frame: Mutex::new((Vec::new(), 0, 0, 0)),
            audio_sink: Mutex::new(None),
            audio_generation: AtomicU64::new(1),
        });
        let mut me = DeckLinkSource {
            name: name.to_string(),
            input: None,
            shared: shared.clone(),
            tex: None,
            uploaded: 0,
            dev: dev.clone(),
            _cb: None,
        };
        let want = s
            .get("device_name")
            .or_else(|| s.get("device_hash"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let devs = devices_raw();
        let Some((dname, d)) = devs
            .into_iter()
            .find(|d| want.is_empty() || d.0 == want || want.contains(&d.0))
        else {
            log::warn!("DeckLink: device '{want}' not found");
            return me;
        };
        unsafe {
            let Ok(inp) = d.cast::<IDeckLinkInput>() else {
                log::warn!("DeckLink: {dname} has no input");
                return me;
            };
            let mode = s
                .get("mode_id")
                .and_then(|v| v.as_i64())
                .filter(|m| *m >= 0)
                .map(|m| m as u32)
                .unwrap_or(MODE_HD1080P30);
            let cb: IDeckLinkInputCallback = Callback {
                shared: shared.clone(),
                input: Mutex::new(Some(inp.clone())),
            }
            .into();
            let ok = inp.SetCallback(cb.as_raw()).is_ok()
                && inp
                    .EnableVideoInput(mode, FMT_2VUY, ENABLE_FORMAT_DETECTION)
                    .is_ok()
                && inp.EnableAudioInput(AUDIO_48K, AUDIO_16BIT, 2).is_ok()
                && inp.StartStreams().is_ok();
            if !ok {
                log::warn!("DeckLink: cannot start {dname}");
            } else {
                log::info!("DeckLink: capturing {dname}");
            }
            registry().lock().unwrap().insert(name.to_string(), shared);
            me.input = Some(inp);
            me._cb = Some(cb);
        }
        me
    }
}

impl Drop for DeckLinkSource {
    fn drop(&mut self) {
        registry().lock().unwrap().remove(&self.name);
        if let Some(i) = self.input.take() {
            unsafe {
                let _ = i.StopStreams();
                let _ = i.SetCallback(std::ptr::null_mut());
                let _ = i.DisableVideoInput();
                let _ = i.DisableAudioInput();
            }
        }
    }
}

impl VideoInput for DeckLinkSource {
    fn frame(&mut self) -> Option<(ID3D11Texture2D, u32, u32, AlphaMode)> {
        let f = self.shared.frame.lock().unwrap();
        if f.3 != self.uploaded && f.1 > 0 {
            if self
                .tex
                .as_ref()
                .map(|t| (t.1, t.2) != (f.1, f.2))
                .unwrap_or(true)
            {
                self.tex = self
                    .dev
                    .texture(
                        f.1,
                        f.2,
                        DXGI_FORMAT_B8G8R8A8_UNORM,
                        D3D11_BIND_SHADER_RESOURCE,
                    )
                    .ok()
                    .map(|t| (t, f.1, f.2));
            }
            if let Some((t, w, _)) = &self.tex {
                unsafe {
                    self.dev
                        .context
                        .UpdateSubresource(t, 0, None, f.0.as_ptr() as _, w * 4, 0)
                };
            }
            self.uploaded = f.3;
        }
        drop(f);
        self.tex
            .as_ref()
            .map(|(t, w, h)| (t.clone(), *w, *h, AlphaMode::Opaque))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn uyvy_grey_and_white() {
        let src = [128u8, 16, 128, 235];
        let mut out = Vec::new();
        super::uyvy_to_bgra(&src, 4, 2, 1, &mut out);
        assert_eq!(&out[..3], &[0, 0, 0]);
        assert_eq!(&out[4..7], &[255, 255, 255]);
    }
}
