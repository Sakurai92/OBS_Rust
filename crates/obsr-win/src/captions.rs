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
    /// Start dictation from the default recording device. `on_text` gets
    /// every recognized phrase (also queued as a caption).
    pub fn start(on_text: impl Fn(String) + Send + 'static) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let s = stop.clone();
        let th = std::thread::spawn(move || {
            if let Err(e) = unsafe { run(&s, &on_text) } {
                log::warn!("captions: {e}");
            }
        });
        Captioner { stop, th: Some(th) }
    }
}

impl Drop for Captioner {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.th.take() {
            let _ = t.join();
        }
    }
}

unsafe fn run(stop: &AtomicBool, on_text: &dyn Fn(String)) -> windows::core::Result<()> {
    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    let reco: ISpRecognizer = CoCreateInstance(&SpInprocRecognizer, None, CLSCTX_ALL)?;
    let input: windows::core::IUnknown = CoCreateInstance(&SpMMAudioIn, None, CLSCTX_ALL)?;
    reco.SetInput(&input, true)?;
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
    let _ = reco.SetRecoState(SPRST_INACTIVE);
    Ok(())
}
