//! Video capture devices (webcams, capture cards) through Media Foundation.
//! Replaces plugins/win-dshow's video part (OBS uses DirectShow; the source id
//! and main settings — `video_device_id`, `res_type`, `resolution` — are kept
//! so OBS scene collections load).
//!
//! MEMORY: one CPU frame buffer + one GPU texture per device. Audio of capture
//! cards is captured with an "音声入力キャプチャ" (WASAPI) source.

use crate::d3d::Device;
use crate::sources::VideoInput;
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use windows::core::{Result, GUID, PWSTR};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::CoTaskMemFree;

#[derive(Clone, Debug)]
pub struct CameraDevice {
    pub name: String,
    pub link: String,
}

impl CameraDevice {
    /// OBS dshow `video_device_id` format: "Name:SymbolicLink" with ':' escaped as "#3A".
    pub fn obs_id(&self) -> String {
        format!(
            "{}:{}",
            self.name.replace(':', "#3A"),
            self.link.replace(':', "#3A")
        )
    }
}

fn mf_init() {
    crate::wasapi::com_init();
    unsafe {
        let _ = MFStartup(MF_VERSION, MFSTARTUP_FULL);
    }
}

fn get_string(a: &IMFActivate, key: &GUID) -> Option<String> {
    let mut p = PWSTR::null();
    let mut len = 0u32;
    unsafe {
        a.GetAllocatedString(key, &mut p, &mut len).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as _));
        s
    }
}

fn activates() -> Vec<IMFActivate> {
    mf_init();
    let mut out = Vec::new();
    unsafe {
        let mut attr: Option<IMFAttributes> = None;
        if MFCreateAttributes(&mut attr, 1).is_err() {
            return out;
        }
        let Some(attr) = attr else { return out };
        if attr
            .SetGUID(
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
            )
            .is_err()
        {
            return out;
        }
        let mut list: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count = 0u32;
        if MFEnumDeviceSources(&attr, &mut list, &mut count).is_err() || list.is_null() {
            return out;
        }
        for i in 0..count as usize {
            if let Some(a) = (*list.add(i)).take() {
                out.push(a);
            }
        }
        CoTaskMemFree(Some(list as _));
    }
    out
}

pub fn devices() -> Vec<CameraDevice> {
    activates()
        .iter()
        .filter_map(|a| {
            Some(CameraDevice {
                name: get_string(a, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME)?,
                link: get_string(a, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK)
                    .unwrap_or_default(),
            })
        })
        .collect()
}

/// Native resolutions a device offers (for the properties dialog).
pub fn resolutions(obs_id: &str) -> Vec<(u32, u32)> {
    let Some(reader) = open_reader(obs_id).ok().flatten() else {
        return Vec::new();
    };
    let mut v: Vec<(u32, u32)> = native_types(&reader)
        .into_iter()
        .map(|(_, w, h, _)| (w, h))
        .collect();
    v.sort_by(|a, b| (b.0 * b.1).cmp(&(a.0 * a.1)));
    v.dedup();
    v
}

const FIRST_VIDEO: u32 = 0xFFFF_FFFC; // MF_SOURCE_READER_FIRST_VIDEO_STREAM

fn open_reader(obs_id: &str) -> Result<Option<IMFSourceReader>> {
    let (name, link) = obs_id
        .split_once(':')
        .map(|(a, b)| (a.replace("#3A", ":"), b.replace("#3A", ":")))
        .unwrap_or((obs_id.to_string(), String::new()));
    let acts = activates();
    let act = acts
        .iter()
        .find(|a| {
            !link.is_empty()
                && get_string(a, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK)
                    .as_deref()
                    == Some(link.as_str())
        })
        .or_else(|| {
            acts.iter().find(|a| {
                get_string(a, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME).as_deref()
                    == Some(name.as_str())
            })
        })
        .or(if obs_id.is_empty() {
            acts.first()
        } else {
            None
        });
    let Some(act) = act else { return Ok(None) };
    unsafe {
        let source: IMFMediaSource = act.ActivateObject()?;
        let mut attr: Option<IMFAttributes> = None;
        MFCreateAttributes(&mut attr, 2)?;
        let attr = attr.unwrap();
        attr.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)?;
        Ok(Some(MFCreateSourceReaderFromMediaSource(&source, &attr)?))
    }
}

/// (type, width, height, fps)
fn native_types(reader: &IMFSourceReader) -> Vec<(IMFMediaType, u32, u32, f32)> {
    let mut v = Vec::new();
    for i in 0.. {
        let Ok(t) = (unsafe { reader.GetNativeMediaType(FIRST_VIDEO, i) }) else {
            break;
        };
        let size = unsafe { t.GetUINT64(&MF_MT_FRAME_SIZE) }.unwrap_or(0);
        let rate = unsafe { t.GetUINT64(&MF_MT_FRAME_RATE) }.unwrap_or(0);
        let (w, h) = ((size >> 32) as u32, size as u32);
        let fps = if rate as u32 == 0 {
            0.0
        } else {
            (rate >> 32) as f32 / rate as u32 as f32
        };
        if w > 0 && h > 0 {
            v.push((t, w, h, fps));
        }
    }
    v
}

struct Frame {
    data: Vec<u8>,
    w: u32,
    h: u32,
    serial: u64,
}

pub struct Camera {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    frame: Arc<Mutex<Frame>>,
    tex: Option<(ID3D11Texture2D, u32, u32)>,
    uploaded: u64,
    dev: Device,
}

impl Camera {
    /// `settings`: OBS dshow_input settings (`video_device_id`, `res_type`, `resolution`).
    pub fn start(dev: &Device, settings: &serde_json::Map<String, serde_json::Value>) -> Self {
        let id = settings
            .get("video_device_id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let want = (settings
            .get("res_type")
            .and_then(|v| v.as_i64())
            .unwrap_or(0)
            == 1)
            .then(|| settings.get("resolution").and_then(|v| v.as_str()))
            .flatten()
            .and_then(|r| r.split_once('x'))
            .and_then(|(a, b)| {
                Some((a.trim().parse::<u32>().ok()?, b.trim().parse::<u32>().ok()?))
            });
        let stop = Arc::new(AtomicBool::new(false));
        let frame = Arc::new(Mutex::new(Frame {
            data: Vec::new(),
            w: 0,
            h: 0,
            serial: 0,
        }));
        let (s2, f2) = (stop.clone(), frame.clone());
        let thread = std::thread::Builder::new()
            .name("camera".into())
            .spawn(move || {
                mf_init();
                if let Err(e) = read_loop(&id, want, &s2, &f2) {
                    log::warn!("camera {id}: {e}");
                }
            })
            .expect("spawn camera");
        Self {
            stop,
            thread: Some(thread),
            frame,
            tex: None,
            uploaded: 0,
            dev: dev.clone(),
        }
    }
}

fn read_loop(
    id: &str,
    want: Option<(u32, u32)>,
    stop: &AtomicBool,
    frame: &Mutex<Frame>,
) -> Result<()> {
    let Some(reader) = open_reader(id)? else {
        log::warn!("camera not found: {id}");
        return Ok(());
    };
    let types = native_types(&reader);
    // like OBS "preferred": the largest mode at the highest frame rate (<= 60 fps)
    let pick = match want {
        Some((w, h)) => types
            .iter()
            .filter(|t| t.1 == w && t.2 == h)
            .max_by(|a, b| a.3.total_cmp(&b.3)),
        None => types
            .iter()
            .filter(|t| t.3 <= 61.0)
            .max_by(|a, b| (a.1 * a.2).cmp(&(b.1 * b.2)).then(a.3.total_cmp(&b.3))),
    }
    .or(types.first());
    unsafe {
        if let Some((t, ..)) = pick {
            reader.SetCurrentMediaType(FIRST_VIDEO, None, t)?;
        }
        let out = MFCreateMediaType()?;
        out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        out.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
        reader.SetCurrentMediaType(FIRST_VIDEO, None, &out)?;
        let cur = reader.GetCurrentMediaType(FIRST_VIDEO)?;
        let size = cur.GetUINT64(&MF_MT_FRAME_SIZE)?;
        let (w, h) = ((size >> 32) as u32, size as u32);
        let stride = cur
            .GetUINT32(&MF_MT_DEFAULT_STRIDE)
            .map(|s| s as i32)
            .unwrap_or((w * 4) as i32);
        log::info!("camera {id}: {w}x{h} stride {stride}");
        while !stop.load(Ordering::Relaxed) {
            let mut flags = 0u32;
            let mut sample: Option<IMFSample> = None;
            reader.ReadSample(
                FIRST_VIDEO,
                0,
                None,
                Some(&mut flags),
                None,
                Some(&mut sample),
            )?;
            if flags & (MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 | MF_SOURCE_READERF_ERROR.0 as u32)
                != 0
            {
                break;
            }
            let Some(sample) = sample else { continue };
            let buf = sample.ConvertToContiguousBuffer()?;
            let mut p: *mut u8 = std::ptr::null_mut();
            let mut len = 0u32;
            buf.Lock(&mut p, None, Some(&mut len))?;
            {
                let row = (w * 4) as usize;
                let mut f = frame.lock();
                f.data.resize(row * h as usize, 0);
                for y in 0..h as usize {
                    // negative stride = bottom-up image
                    let src_row = if stride < 0 { h as usize - 1 - y } else { y };
                    let off = src_row * stride.unsigned_abs() as usize;
                    if off + row <= len as usize {
                        std::ptr::copy_nonoverlapping(
                            p.add(off),
                            f.data.as_mut_ptr().add(y * row),
                            row,
                        );
                    }
                }
                f.w = w;
                f.h = h;
                f.serial += 1;
            }
            buf.Unlock()?;
        }
    }
    Ok(())
}

impl VideoInput for Camera {
    fn frame(&mut self) -> Option<(ID3D11Texture2D, u32, u32, crate::compositor::AlphaMode)> {
        let f = self.frame.lock();
        if f.serial != self.uploaded && f.w > 0 {
            if self
                .tex
                .as_ref()
                .map(|t| (t.1, t.2) != (f.w, f.h))
                .unwrap_or(true)
            {
                // X8 format: RGB32 has undefined alpha, sample it as opaque
                self.tex = self
                    .dev
                    .texture(
                        f.w,
                        f.h,
                        DXGI_FORMAT_B8G8R8X8_UNORM,
                        D3D11_BIND_SHADER_RESOURCE,
                    )
                    .ok()
                    .map(|t| (t, f.w, f.h));
            }
            if let Some((t, w, _)) = &self.tex {
                unsafe {
                    self.dev
                        .context
                        .UpdateSubresource(t, 0, None, f.data.as_ptr() as _, w * 4, 0)
                };
            }
            self.uploaded = f.serial;
        }
        self.tex
            .as_ref()
            .map(|(t, w, h)| (t.clone(), *w, *h, crate::compositor::AlphaMode::Opaque))
    }
}

impl Drop for Camera {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // ReadSample blocks until the next frame (<= 1/fps), then the loop exits
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
