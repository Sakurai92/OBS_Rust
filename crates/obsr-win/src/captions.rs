//! Captions (Experimental): Microsoft Speech API dictation, as OBS'
//! frontend captions (mssapi-captions) does. Recognized phrases are sent to
//! the stream output as CEA-608 captions via `native_out::queue_caption`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use windows::core::{Interface, PWSTR};
use windows::Win32::Media::Speech::*;
use windows::Win32::System::Com::*;

pub struct Captioner {
    stop: Arc<AtomicBool>,
    th: Option<std::thread::JoinHandle<()>>,
}

impl Captioner {
    /// Start dictation from `source`'s audio (as OBS does), or from the
    /// default recording device when `None`. `on_text` gets every recognized
    /// phrase (also queued as a caption).
    pub fn start(source: Option<String>, on_text: impl Fn(String) + Send + 'static) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let s = stop.clone();
        let feed = source.map(|name| {
            let buf = Arc::new(Feed::default());
            let b = buf.clone();
            let mut pos = 0.0f64;
            obsr_core::audio::set_caption_tap(Some((
                name,
                Box::new(move |rate, mono| {
                    // linear resample to 16 kHz, 16-bit (SAPI's preferred format)
                    let step = rate as f64 / 16_000.0;
                    let mut q = b.q.lock();
                    while (pos as usize) + 1 < mono.len() {
                        let i = pos as usize;
                        let f = (pos - i as f64) as f32;
                        let v = mono[i] * (1.0 - f) + mono[i + 1] * f;
                        q.push_back((v.clamp(-1.0, 1.0) * 32767.0) as i16);
                        pos += step;
                    }
                    pos -= mono.len() as f64 - 1.0;
                    pos = pos.max(0.0);
                    // keep at most 10 s
                    while q.len() > 160_000 {
                        q.pop_front();
                    }
                    b.cv.notify_all();
                }),
            )));
            buf
        });
        let th = std::thread::spawn(move || {
            if let Err(e) = unsafe { run(&s, feed, &on_text) } {
                log::warn!("captions: {e}");
            }
        });
        Captioner { stop, th: Some(th) }
    }
}

impl Drop for Captioner {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        obsr_core::audio::set_caption_tap(None);
        if let Some(t) = self.th.take() {
            let _ = t.join();
        }
    }
}

#[derive(Default)]
struct Feed {
    q: parking_lot::Mutex<std::collections::VecDeque<i16>>,
    cv: parking_lot::Condvar,
    closed: AtomicBool,
}

/// Endless PCM stream SAPI reads from (CaptionStream in OBS).
#[windows::core::implement(IStream)]
struct PcmStream(Arc<Feed>);

impl ISequentialStream_Impl for PcmStream_Impl {
    fn Read(&self, pv: *mut core::ffi::c_void, cb: u32, read: *mut u32) -> windows::core::HRESULT {
        let want = cb as usize / 2;
        let mut q = self.0.q.lock();
        while q.len() < want.min(1600) && !self.0.closed.load(Ordering::SeqCst) {
            self.0.cv.wait_for(&mut q, std::time::Duration::from_millis(100));
        }
        let n = want.min(q.len());
        let out = unsafe { std::slice::from_raw_parts_mut(pv as *mut i16, want) };
        for o in out.iter_mut().take(n) {
            *o = q.pop_front().unwrap();
        }
        if !read.is_null() {
            unsafe { *read = (n * 2) as u32 };
        }
        windows::Win32::Foundation::S_OK
    }
    fn Write(&self, _: *const core::ffi::c_void, _: u32, _: *mut u32) -> windows::core::HRESULT {
        windows::Win32::Foundation::E_NOTIMPL
    }
}

impl IStream_Impl for PcmStream_Impl {
    fn Seek(&self, _: i64, _: STREAM_SEEK, p: *mut u64) -> windows::core::Result<()> {
        if !p.is_null() {
            unsafe { *p = 0 };
        }
        Ok(())
    }
    fn SetSize(&self, _: u64) -> windows::core::Result<()> {
        Ok(())
    }
    fn CopyTo(&self, _: Option<&IStream>, _: u64, _: *mut u64, _: *mut u64) -> windows::core::Result<()> {
        Err(windows::Win32::Foundation::E_NOTIMPL.into())
    }
    fn Commit(&self, _: &STGC) -> windows::core::Result<()> {
        Ok(())
    }
    fn Revert(&self) -> windows::core::Result<()> {
        Ok(())
    }
    fn LockRegion(&self, _: u64, _: u64, _: &LOCKTYPE) -> windows::core::Result<()> {
        Ok(())
    }
    fn UnlockRegion(&self, _: u64, _: u64, _: u32) -> windows::core::Result<()> {
        Ok(())
    }
    fn Stat(&self, p: *mut STATSTG, _: &STATFLAG) -> windows::core::Result<()> {
        if !p.is_null() {
            unsafe { *p = STATSTG { cbSize: u64::MAX / 2, ..Default::default() } };
        }
        Ok(())
    }
    fn Clone(&self) -> windows::core::Result<IStream> {
        Err(windows::Win32::Foundation::E_NOTIMPL.into())
    }
}

/// SPDFID_WaveFormatEx
const WAVEFORMATEX_ID: windows::core::GUID =
    windows::core::GUID::from_u128(0xc31adbae_527f_4ff5_a230_f62bb61ff70c);

unsafe fn run(
    stop: &AtomicBool,
    feed: Option<Arc<Feed>>,
    on_text: &dyn Fn(String),
) -> windows::core::Result<()> {
    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    let reco: ISpRecognizer = CoCreateInstance(&SpInprocRecognizer, None, CLSCTX_ALL)?;
    if let Some(f) = &feed {
        let wfx = windows::Win32::Media::Audio::WAVEFORMATEX {
            wFormatTag: 1, // PCM
            nChannels: 1,
            nSamplesPerSec: 16_000,
            nAvgBytesPerSec: 32_000,
            nBlockAlign: 2,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        let base: IStream = PcmStream(f.clone()).into();
        let sp: ISpStream = CoCreateInstance(&SpStream, None, CLSCTX_ALL)?;
        sp.SetBaseStream(&base, &WAVEFORMATEX_ID, &wfx)?;
        reco.SetInput(&sp, true)?;
    } else {
        let input: windows::core::IUnknown = CoCreateInstance(&SpMMAudioIn, None, CLSCTX_ALL)?;
        reco.SetInput(&input, true)?;
    }
    let ctx = reco.CreateRecoContext()?;
    let bit = 1u64 << SPEI_RECOGNITION.0;
    ctx.SetInterest(bit, bit)?;
    ctx.SetNotifyWin32Event()?;
    let gram = ctx.CreateGrammar(0)?;
    gram.LoadDictation(windows::core::PCWSTR::null(), SPLO_STATIC)?;
    gram.SetDictationState(SPRS_ACTIVE)?;
    reco.SetRecoState(SPRST_ACTIVE)?;
    log::info!("captions: started");
    while !stop.load(Ordering::SeqCst) {
        let _ = ctx.WaitForNotifyEvent(200);
        loop {
            let mut ev = SPEVENT::default();
            let mut n = 0u32;
            if ctx.GetEvents(1, &mut ev, &mut n).is_err() || n == 0 {
                break;
            }
            let id = ev._bitfield & 0xffff;
            let kind = (ev._bitfield >> 16) & 0xffff;
            // SPET_LPARAM_IS_OBJECT = 2
            if kind == 2 && ev.lParam.0 != 0 {
                let unk = windows::core::IUnknown::from_raw(ev.lParam.0 as *mut _);
                if id == SPEI_RECOGNITION.0 {
                    if let Ok(r) = unk.cast::<ISpRecoResult>() {
                        let mut p = PWSTR::null();
                        if r.GetText(u32::MAX, u32::MAX, true, &mut p, None).is_ok() && !p.is_null() {
                            let t = p.to_string().unwrap_or_default();
                            CoTaskMemFree(Some(p.0 as _));
                            if !t.trim().is_empty() {
                                crate::native_out::queue_caption(&t);
                                on_text(t);
                            }
                        }
                    }
                }
            }
        }
    }
    if let Some(f) = &feed {
        f.closed.store(true, Ordering::SeqCst);
        f.cv.notify_all();
    }
    let _ = reco.SetRecoState(SPRST_INACTIVE);
    Ok(())
}
