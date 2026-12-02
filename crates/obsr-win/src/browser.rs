//! "browser_source" (obs-browser) on Microsoft Edge WebView2.
//!
//! The page is rendered off-screen with a WebView2 *composition* controller
//! into a Windows.UI.Composition visual, and that visual is captured with
//! Windows Graphics Capture (GraphicsCaptureItem::CreateFromVisual) — so the
//! page keeps its transparency, like OBS' CEF browser source. Settings use
//! obs-browser's keys (url, is_local_file, local_file, width, height, css,
//! fps, shutdown, restart_when_active).

use std::sync::mpsc;

use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    CreateCoreWebView2CompositionControllerCompletedHandler,
    CreateCoreWebView2EnvironmentCompletedHandler,
};
use windows::core::{Interface, HSTRING, PCWSTR};
use windows::Foundation::Numerics::Vector2;
use windows::Graphics::Capture::GraphicsCaptureItem;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::System::WinRT::{
    CreateDispatcherQueueController, DispatcherQueueOptions, DQTAT_COM_STA, DQTYPE_THREAD_CURRENT,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::UI::Composition::{Compositor, Visual};

use crate::capture::{CaptureTarget, WgcCapture};
use crate::compositor::AlphaMode;
use crate::d3d::Device;
use crate::sources::VideoInput;

pub const DEFAULT_CSS: &str =
    "body { background-color: rgba(0, 0, 0, 0); margin: 0px auto; overflow: hidden; }";

#[derive(Clone, Debug, PartialEq)]
pub struct BrowserSettings {
    pub url: String,
    pub width: u32,
    pub height: u32,
    pub css: String,
    /// "reroute_audio": own browser process so its audio can be captured alone
    pub reroute: bool,
}

impl BrowserSettings {
    pub fn from_obs(s: &serde_json::Map<String, serde_json::Value>) -> Self {
        let st = |k: &str, d: &str| s.get(k).and_then(|v| v.as_str()).unwrap_or(d).to_string();
        let n = |k: &str, d: u64| s.get(k).and_then(|v| v.as_u64()).unwrap_or(d) as u32;
        let local = s
            .get("is_local_file")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let url = if local {
            let f = st("local_file", "").replace('\\', "/");
            if f.is_empty() {
                String::new()
            } else {
                format!("file:///{}", f.trim_start_matches('/'))
            }
        } else {
            st("url", "https://obsproject.com/browser-source")
        };
        Self {
            url,
            width: n("width", 800).clamp(1, 8192),
            height: n("height", 600).clamp(1, 8192),
            css: st("css", DEFAULT_CSS),
            reroute: s
                .get("reroute_audio")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
        }
    }
}

/// JS that adds the custom CSS like obs-browser does.
pub fn css_script(css: &str) -> String {
    let lit = serde_json::to_string(css).unwrap_or_else(|_| "\"\"".into());
    format!(
        "(function(){{var c={lit};function add(){{var s=document.createElement('style');s.textContent=c;(document.head||document.documentElement).appendChild(s);}}if(document.readyState==='loading'){{document.addEventListener('DOMContentLoaded',add);}}else{{add();}}}})();"
    )
}

/// WebView2 browser process of each browser source (for "OBS経由で音声を
/// 制御": its audio is captured with process loopback).
fn pids() -> &'static std::sync::Mutex<std::collections::HashMap<String, u32>> {
    static P: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, u32>>> =
        std::sync::OnceLock::new();
    P.get_or_init(Default::default)
}

pub fn browser_pid(source: &str) -> Option<u32> {
    pids().lock().unwrap().get(source).copied()
}

pub struct BrowserSource {
    name: String,
    dev: Device,
    rx: mpsc::Receiver<Result<GraphicsCaptureItem, String>>,
    thread: u32,
    wgc: Option<WgcCapture>,
    failed: bool,
}

impl BrowserSource {
    pub fn new(dev: &Device, name: &str, s: &serde_json::Map<String, serde_json::Value>) -> Self {
        let cfg = BrowserSettings::from_obs(s);
        let src_name = name.to_string();
        let (tx, rx) = mpsc::channel();
        let (tid_tx, tid_rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("browser".into())
            .spawn(move || {
                let _ = tid_tx.send(unsafe { GetCurrentThreadId() });
                let send = |r: Result<GraphicsCaptureItem, String>| {
                    let _ = tx.send(r);
                };
                if let Err(e) = unsafe { run(&cfg, &src_name, &send) } {
                    log::warn!("browser source: {e}");
                    send(Err(e));
                }
            })
            .ok();
        let thread = tid_rx.recv().unwrap_or(0);
        Self {
            name: name.to_string(),
            dev: dev.clone(),
            rx,
            thread,
            wgc: None,
            failed: false,
        }
    }
}

impl Drop for BrowserSource {
    fn drop(&mut self) {
        pids().lock().unwrap().remove(&self.name);
        self.wgc = None;
        if self.thread != 0 {
            unsafe {
                let _ = PostThreadMessageW(self.thread, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        }
    }
}

impl VideoInput for BrowserSource {
    fn frame(&mut self) -> Option<(ID3D11Texture2D, u32, u32, AlphaMode)> {
        if self.wgc.is_none() && !self.failed {
            match self.rx.try_recv() {
                Ok(Ok(item)) => {
                    match WgcCapture::start(&self.dev, CaptureTarget::Item(item), false) {
                        Ok(c) => self.wgc = Some(c),
                        Err(e) => {
                            log::warn!("browser source capture: {e}");
                            self.failed = true;
                        }
                    }
                }
                Ok(Err(_)) | Err(mpsc::TryRecvError::Disconnected) => self.failed = true,
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        self.wgc
            .as_mut()
            .and_then(|c| c.frame())
            .map(|(t, w, h, _)| (t, w, h, AlphaMode::Premultiplied))
    }
}

unsafe extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    DefWindowProcW(h, m, w, l)
}

unsafe fn run(
    cfg: &BrowserSettings,
    source: &str,
    send: &dyn Fn(Result<GraphicsCaptureItem, String>),
) -> Result<(), String> {
    let e = |x: windows::core::Error| x.to_string();
    let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    let _dq = CreateDispatcherQueueController(DispatcherQueueOptions {
        dwSize: std::mem::size_of::<DispatcherQueueOptions>() as u32,
        threadType: DQTYPE_THREAD_CURRENT,
        apartmentType: DQTAT_COM_STA,
    })
    .map_err(e)?;
    let compositor = Compositor::new().map_err(e)?;
    let root = compositor.CreateContainerVisual().map_err(e)?;
    root.SetSize(Vector2 {
        X: cfg.width as f32,
        Y: cfg.height as f32,
    })
    .map_err(e)?;

    // hidden parent window (input / DPI owner for the composition controller)
    let inst = GetModuleHandleW(None).map_err(e)?;
    let class = windows::core::w!("OBS_RustBrowserHost");
    let wc = WNDCLASSW {
        lpfnWndProc: Some(wndproc),
        hInstance: inst.into(),
        lpszClassName: class,
        ..Default::default()
    };
    RegisterClassW(&wc);
    let hwnd = CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
        class,
        PCWSTR::null(),
        WS_POPUP,
        0,
        0,
        cfg.width as i32,
        cfg.height as i32,
        None,
        None,
        inst,
        None,
    )
    .map_err(e)?;

    let mut data = std::env::temp_dir().join("obs-rust-webview2");
    if cfg.reroute {
        // a separate user data folder = a separate browser process (its audio only)
        let h = source.bytes().fold(0xcbf29ce484222325u64, |h, b| {
            (h ^ b as u64).wrapping_mul(0x100000001b3)
        });
        data = data.join(format!("src-{h:016x}"));
    }
    let data = HSTRING::from(data.as_os_str());
    let (etx, erx) = mpsc::channel();
    CreateCoreWebView2EnvironmentCompletedHandler::wait_for_async_operation(
        Box::new(move |handler| {
            CreateCoreWebView2EnvironmentWithOptions(PCWSTR::null(), &data, None, &handler)
                .map_err(webview2_com::Error::WindowsError)
        }),
        Box::new(move |err, env| {
            err?;
            let _ = etx.send(env);
            Ok(())
        }),
    )
    .map_err(|x| format!("WebView2 ランタイムを初期化できません: {x:?}"))?;
    let env =
        erx.recv().ok().flatten().ok_or(
            "WebView2 環境を作成できません（Microsoft Edge WebView2 ランタイムが必要です）",
        )?;
    let env3: ICoreWebView2Environment3 = env.cast().map_err(e)?;
    let (ctx, crx) = mpsc::channel();
    CreateCoreWebView2CompositionControllerCompletedHandler::wait_for_async_operation(
        Box::new(move |handler| {
            env3.CreateCoreWebView2CompositionController(hwnd, &handler)
                .map_err(webview2_com::Error::WindowsError)
        }),
        Box::new(move |err, c| {
            err?;
            let _ = ctx.send(c);
            Ok(())
        }),
    )
    .map_err(|x| format!("WebView2: {x:?}"))?;
    let comp = crx
        .recv()
        .ok()
        .flatten()
        .ok_or("WebView2 コントローラを作成できません")?;
    comp.SetRootVisualTarget(&root).map_err(e)?;
    let controller: ICoreWebView2Controller = comp.cast().map_err(e)?;
    controller
        .SetBounds(RECT {
            left: 0,
            top: 0,
            right: cfg.width as i32,
            bottom: cfg.height as i32,
        })
        .map_err(e)?;
    controller.SetIsVisible(true).map_err(e)?;
    if let Ok(c2) = controller.cast::<ICoreWebView2Controller2>() {
        let _ = c2.SetDefaultBackgroundColor(COREWEBVIEW2_COLOR {
            A: 0,
            R: 0,
            G: 0,
            B: 0,
        });
    }
    let webview = controller.CoreWebView2().map_err(e)?;
    let mut pid = 0u32;
    if webview.BrowserProcessId(&mut pid).is_ok() && pid != 0 {
        pids().lock().unwrap().insert(source.to_string(), pid);
    }
    if !cfg.css.is_empty() {
        let _ =
            webview.AddScriptToExecuteOnDocumentCreated(&HSTRING::from(css_script(&cfg.css)), None);
    }
    if !cfg.url.is_empty() {
        webview
            .Navigate(&HSTRING::from(cfg.url.as_str()))
            .map_err(e)?;
    }
    let visual: Visual = root.cast().map_err(e)?;
    send(GraphicsCaptureItem::CreateFromVisual(&visual).map_err(e));

    let mut msg = MSG::default();
    while GetMessageW(&mut msg, None, 0, 0).as_bool() {
        let _ = TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    let _ = controller.Close();
    let _ = DestroyWindow(hwnd);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn obs_browser_settings() {
        let s = serde_json::json!({"is_local_file": true, "local_file": "C:\\overlay\\index.html", "width": 1920, "height": 1080});
        let b = BrowserSettings::from_obs(s.as_object().unwrap());
        assert_eq!(b.url, "file:///C:/overlay/index.html");
        assert_eq!((b.width, b.height), (1920, 1080));
        assert_eq!(b.css, DEFAULT_CSS);
        assert!(css_script("a{color:\"red\"}").contains("\\\"red\\\""));
    }
}

// ------------------------------------------------------- custom browser docks

/// ドック → カスタムブラウザドック: a page in its own window (OBS docks it
/// into the main window; here it floats).
pub struct BrowserWindow {
    thread: u32,
    pub open: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl BrowserWindow {
    pub fn open(title: &str, url: &str) -> Self {
        let open = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let (tx, rx) = mpsc::channel();
        let (title, url, o2) = (title.to_string(), url.to_string(), open.clone());
        std::thread::Builder::new()
            .name("browser-dock".into())
            .spawn(move || {
                let _ = tx.send(unsafe { GetCurrentThreadId() });
                if let Err(e) = unsafe { run_window(&title, &url) } {
                    log::warn!("browser dock: {e}");
                }
                o2.store(false, std::sync::atomic::Ordering::SeqCst);
            })
            .ok();
        Self {
            thread: rx.recv().unwrap_or(0),
            open,
        }
    }

    pub fn is_open(&self) -> bool {
        self.open.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl Drop for BrowserWindow {
    fn drop(&mut self) {
        if self.thread != 0 {
            unsafe {
                let _ = PostThreadMessageW(self.thread, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        }
    }
}

thread_local! {
    static DOCK_CONTROLLER: std::cell::RefCell<Option<ICoreWebView2Controller>> = const { std::cell::RefCell::new(None) };
}

unsafe extern "system" fn dock_wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match m {
        WM_SIZE => {
            let mut r = RECT::default();
            let _ = GetClientRect(h, &mut r);
            DOCK_CONTROLLER.with(|c| {
                if let Some(c) = c.borrow().as_ref() {
                    let _ = c.SetBounds(r);
                }
            });
            LRESULT(0)
        }
        WM_CLOSE => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(h, m, w, l),
    }
}

unsafe fn run_window(title: &str, url: &str) -> Result<(), String> {
    let e = |x: windows::core::Error| x.to_string();
    let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    let inst = GetModuleHandleW(None).map_err(e)?;
    let class = windows::core::w!("OBS_RustBrowserDock");
    let wc = WNDCLASSW {
        lpfnWndProc: Some(dock_wndproc),
        hInstance: inst.into(),
        lpszClassName: class,
        hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
        ..Default::default()
    };
    RegisterClassW(&wc);
    let hwnd = CreateWindowExW(
        WS_EX_TOOLWINDOW,
        class,
        &HSTRING::from(title),
        WS_OVERLAPPEDWINDOW,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        420,
        640,
        None,
        None,
        inst,
        None,
    )
    .map_err(e)?;
    let data = HSTRING::from(std::env::temp_dir().join("obs-rust-webview2").as_os_str());
    let (etx, erx) = mpsc::channel();
    CreateCoreWebView2EnvironmentCompletedHandler::wait_for_async_operation(
        Box::new(move |handler| {
            CreateCoreWebView2EnvironmentWithOptions(PCWSTR::null(), &data, None, &handler)
                .map_err(webview2_com::Error::WindowsError)
        }),
        Box::new(move |err, env| {
            err?;
            let _ = etx.send(env);
            Ok(())
        }),
    )
    .map_err(|x| format!("WebView2: {x:?}"))?;
    let env = erx
        .recv()
        .ok()
        .flatten()
        .ok_or("WebView2 環境を作成できません")?;
    let (ctx, crx) = mpsc::channel();
    webview2_com::CreateCoreWebView2ControllerCompletedHandler::wait_for_async_operation(
        Box::new(move |handler| {
            env.CreateCoreWebView2Controller(hwnd, &handler)
                .map_err(webview2_com::Error::WindowsError)
        }),
        Box::new(move |err, c| {
            err?;
            let _ = ctx.send(c);
            Ok(())
        }),
    )
    .map_err(|x| format!("WebView2: {x:?}"))?;
    let controller = crx
        .recv()
        .ok()
        .flatten()
        .ok_or("WebView2 コントローラを作成できません")?;
    let mut r = RECT::default();
    let _ = GetClientRect(hwnd, &mut r);
    controller.SetBounds(r).map_err(e)?;
    controller.SetIsVisible(true).map_err(e)?;
    controller
        .CoreWebView2()
        .map_err(e)?
        .Navigate(&HSTRING::from(url))
        .map_err(e)?;
    DOCK_CONTROLLER.with(|c| *c.borrow_mut() = Some(controller.clone()));
    let _ = ShowWindow(hwnd, SW_SHOW);
    let mut msg = MSG::default();
    while GetMessageW(&mut msg, None, 0, 0).as_bool() {
        let _ = TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    DOCK_CONTROLLER.with(|c| *c.borrow_mut() = None);
    let _ = controller.Close();
    let _ = DestroyWindow(hwnd);
    Ok(())
}
