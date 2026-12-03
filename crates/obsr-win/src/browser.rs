//! Browser source (obs-browser) on Microsoft Edge WebView2 instead of CEF.
//!
//! Each source runs a WebView2 in its own STA thread inside a hidden,
//! off-screen tool window. Frames are taken with the DevTools protocol
//! (`Page.captureScreenshot`, PNG with a transparent default background,
//! like obs-browser's transparent CSS) at the source's fps and handed to the
//! graphics thread as BGRA. Settings keys are obs-browser's: url,
//! is_local_file, local_file, width, height, fps, css.
//!
//! MEMORY: WebView2 shares one browser process per user data folder; the
//! frame buffer is one BGRA image per source.

use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::*;
use windows::core::{w, Interface, HSTRING, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

pub const DEFAULT_CSS: &str =
    "body { background-color: rgba(0, 0, 0, 0); margin: 0px auto; overflow: hidden; }";

#[derive(Clone, Debug, PartialEq)]
pub struct BrowserSettings {
    pub url: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub css: String,
}

impl BrowserSettings {
    pub fn from_settings(s: &serde_json::Map<String, serde_json::Value>) -> Self {
        let st = |k: &str| s.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
        let local = s
            .get("is_local_file")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let url = if local {
            let f = st("local_file").replace('\\', "/");
            if f.is_empty() {
                String::new()
            } else {
                format!("file:///{}", f.trim_start_matches('/'))
            }
        } else {
            let u = st("url");
            if u.is_empty() {
                "https://obsproject.com/browser-source".into()
            } else {
                u
            }
        };
        let num = |k: &str, d: u64| s.get(k).and_then(|v| v.as_u64()).unwrap_or(d) as u32;
        let custom = s
            .get("fps_custom")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        Self {
            url,
            width: num("width", 800).clamp(1, 8192),
            height: num("height", 600).clamp(1, 8192),
            fps: if custom { num("fps", 30) } else { 30 }.clamp(1, 60),
            css: s
                .get("css")
                .and_then(|v| v.as_str())
                .map(String::from)
                .unwrap_or_else(|| DEFAULT_CSS.into()),
        }
    }
}

#[derive(Default)]
pub struct BrowserFrame {
    pub bgra: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub serial: u64,
}

pub struct BrowserSource {
    pub frame: Arc<Mutex<BrowserFrame>>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
    thread_id: Arc<Mutex<u32>>,
}

impl Drop for BrowserSource {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let id = *self.thread_id.lock();
        if id != 0 {
            unsafe {
                let _ = PostThreadMessageW(id, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn user_data_dir() -> std::path::PathBuf {
    std::env::var_os("APPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| ".".into())
        .join("obs-rust/webview2")
}

unsafe extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    DefWindowProcW(h, m, w, l)
}

fn host_window(w: u32, h: u32) -> windows::core::Result<HWND> {
    unsafe {
        let inst = GetModuleHandleW(None)?;
        let class = w!("obsr_browser_host");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: inst.into(),
            lpszClassName: class,
            ..Default::default()
        };
        RegisterClassW(&wc); // fails harmlessly when already registered
                             // off-screen, never activated, not in the taskbar
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class,
            w!("obs-rust browser"),
            WS_POPUP,
            -32000,
            -32000,
            w as i32,
            h as i32,
            None,
            None,
            inst,
            None,
        )?;
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        Ok(hwnd)
    }
}

/// Pump pending messages for up to `ms` milliseconds.
fn pump_for(ms: u64, stop: &AtomicBool) -> bool {
    let end = std::time::Instant::now() + std::time::Duration::from_millis(ms);
    let mut msg = MSG::default();
    loop {
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    return false;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        if stop.load(Ordering::Relaxed) {
            return false;
        }
        let now = std::time::Instant::now();
        if now >= end {
            return true;
        }
        let left = (end - now).as_millis().min(5) as u32;
        unsafe {
            MsgWaitForMultipleObjects(None, false, left.max(1), QS_ALLINPUT);
        }
    }
}

fn devtools(wv: &ICoreWebView2, method: &str, params: &str) -> Result<String> {
    let (m, p) = (HSTRING::from(method), HSTRING::from(params));
    let out = Arc::new(Mutex::new(String::new()));
    let o2 = out.clone();
    let wv = wv.clone();
    CallDevToolsProtocolMethodCompletedHandler::wait_for_async_operation(
        Box::new(move |h| unsafe {
            wv.CallDevToolsProtocolMethod(PCWSTR(m.as_ptr()), PCWSTR(p.as_ptr()), &h)
                .map_err(webview2_com::Error::WindowsError)
        }),
        Box::new(move |hr, json| {
            hr?;
            *o2.lock() = json;
            Ok(())
        }),
    )?;
    let s = out.lock().clone();
    Ok(s)
}

fn run(cfg: BrowserSettings, frame: Arc<Mutex<BrowserFrame>>, stop: Arc<AtomicBool>) -> Result<()> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    let hwnd = host_window(cfg.width, cfg.height)?;
    let dir = HSTRING::from(user_data_dir().to_string_lossy().as_ref());
    let env = {
        let slot = Arc::new(Mutex::new(None));
        let s2 = slot.clone();
        CreateCoreWebView2EnvironmentCompletedHandler::wait_for_async_operation(
            Box::new(move |h| unsafe {
                CreateCoreWebView2EnvironmentWithOptions(
                    PCWSTR::null(),
                    PCWSTR(dir.as_ptr()),
                    None,
                    &h,
                )
                .map_err(webview2_com::Error::WindowsError)
            }),
            Box::new(move |hr, env| {
                hr?;
                *s2.lock() = env;
                Ok(())
            }),
        )?;
        let e = slot.lock().take();
        e.ok_or(Error::WindowsError(E_POINTER.into()))?
    };
    let controller = {
        let slot = Arc::new(Mutex::new(None));
        let s2 = slot.clone();
        let env2 = env.clone();
        CreateCoreWebView2ControllerCompletedHandler::wait_for_async_operation(
            Box::new(move |h| unsafe {
                env2.CreateCoreWebView2Controller(hwnd, &h)
                    .map_err(webview2_com::Error::WindowsError)
            }),
            Box::new(move |hr, c| {
                hr?;
                *s2.lock() = c;
                Ok(())
            }),
        )?;
        let c = slot.lock().take();
        c.ok_or(Error::WindowsError(E_POINTER.into()))?
    };
    unsafe {
        controller.SetBounds(RECT {
            left: 0,
            top: 0,
            right: cfg.width as i32,
            bottom: cfg.height as i32,
        })?;
        controller.SetIsVisible(true)?;
        if let Ok(c2) = controller.cast::<ICoreWebView2Controller2>() {
            let _ = c2.SetDefaultBackgroundColor(COREWEBVIEW2_COLOR {
                A: 0,
                R: 0,
                G: 0,
                B: 0,
            });
        }
    }
    let wv = unsafe { controller.CoreWebView2()? };
    // custom CSS, injected like obs-browser does on every load
    let css_js = format!(
        "(function(){{var s=document.createElement('style');s.textContent={};\
         (document.head||document.documentElement).appendChild(s);}})();",
        serde_json::to_string(&cfg.css).unwrap_or_else(|_| "''".into())
    );
    let script = HSTRING::from(format!(
        "document.addEventListener('DOMContentLoaded', function(){{{css_js}}});"
    ));
    unsafe {
        let _ = wv.AddScriptToExecuteOnDocumentCreated(PCWSTR(script.as_ptr()), None);
    }
    let _ = devtools(
        &wv,
        "Emulation.setDefaultBackgroundColorOverride",
        r#"{"color":{"r":0,"g":0,"b":0,"a":0}}"#,
    );
    let _ = devtools(
        &wv,
        "Emulation.setDeviceMetricsOverride",
        &format!(
            r#"{{"width":{},"height":{},"deviceScaleFactor":1,"mobile":false}}"#,
            cfg.width, cfg.height
        ),
    );
    if !cfg.url.is_empty() {
        let u = HSTRING::from(cfg.url.as_str());
        unsafe { wv.Navigate(PCWSTR(u.as_ptr()))? };
    }
    let interval = 1000 / cfg.fps.max(1) as u64;
    let params = format!(
        r#"{{"format":"png","fromSurface":true,"optimizeForSpeed":true,"clip":{{"x":0,"y":0,"width":{},"height":{},"scale":1}}}}"#,
        cfg.width, cfg.height
    );
    let mut serial = 0u64;
    while !stop.load(Ordering::Relaxed) {
        let t0 = std::time::Instant::now();
        if let Ok(json) = devtools(&wv, "Page.captureScreenshot", &params) {
            let data = serde_json::from_str::<serde_json::Value>(&json)
                .ok()
                .and_then(|v| v.get("data").and_then(|d| d.as_str()).map(String::from));
            if let Some(b64) = data {
                use base64::Engine;
                if let Ok(png) = base64::engine::general_purpose::STANDARD.decode(b64) {
                    if let Ok((bgra, w, h)) = crate::image::decode_bytes(&png) {
                        serial += 1;
                        *frame.lock() = BrowserFrame {
                            bgra,
                            width: w,
                            height: h,
                            serial,
                        };
                    }
                }
            }
        }
        let spent = t0.elapsed().as_millis() as u64;
        if !pump_for(interval.saturating_sub(spent).max(1), &stop) {
            break;
        }
    }
    unsafe {
        let _ = controller.Close();
        let _ = DestroyWindow(hwnd);
    }
    Ok(())
}

impl BrowserSource {
    pub fn start(cfg: BrowserSettings) -> Self {
        let frame = Arc::new(Mutex::new(BrowserFrame::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let thread_id = Arc::new(Mutex::new(0u32));
        let (f2, s2, t2) = (frame.clone(), stop.clone(), thread_id.clone());
        let thread = std::thread::Builder::new()
            .name("browser-source".into())
            .spawn(move || {
                *t2.lock() = unsafe { windows::Win32::System::Threading::GetCurrentThreadId() };
                if let Err(e) = run(cfg, f2, s2) {
                    log::warn!("browser source: {e:?} (WebView2 runtime installed?)");
                }
            })
            .ok();
        Self {
            frame,
            stop,
            thread,
            thread_id,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Renders a page with WebView2 and checks the captured pixels
    /// (needs the WebView2 runtime, which Windows 10/11 and CI images have).
    #[test]
    fn renders_page_with_transparency() {
        let cfg = BrowserSettings {
            url: "data:text/html,<html><body><div style='width:100px;height:100px;background:rgb(255,0,0)'></div></body></html>".into(),
            width: 200,
            height: 120,
            fps: 30,
            css: DEFAULT_CSS.into(),
        };
        let b = BrowserSource::start(cfg);
        let t0 = std::time::Instant::now();
        loop {
            {
                let f = b.frame.lock();
                if f.serial > 2 && f.width == 200 {
                    let px = |x: u32, y: u32| {
                        let i = ((y * f.width + x) * 4) as usize;
                        [f.bgra[i], f.bgra[i + 1], f.bgra[i + 2], f.bgra[i + 3]]
                    };
                    let red = px(50, 50);
                    let bg = px(150, 60);
                    if red == [0, 0, 255, 255] {
                        assert_eq!(bg[3], 0, "background should be transparent: {bg:?}");
                        return;
                    }
                }
            }
            assert!(
                t0.elapsed().as_secs() < 60,
                "no browser frame (WebView2 runtime missing?)"
            );
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
}
