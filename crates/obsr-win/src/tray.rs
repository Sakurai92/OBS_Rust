//! System tray icon (OBSBasic::SystemTray): left-click / double-click toggles
//! the main window, right-click shows OBS' tray menu. Commands are queued for
//! the frontend, which polls `Tray::take`.

use parking_lot::Mutex;
use std::sync::Arc;
use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TrayCmd {
    Toggle,
    Stream,
    Record,
    Replay,
    VirtualCam,
    Exit,
}

/// What the menu labels depend on.
#[derive(Default, Clone)]
pub struct TrayState {
    pub visible: bool,
    pub streaming: bool,
    pub recording: bool,
    pub replay: bool,
    pub vcam: bool,
}

struct Inner {
    state: TrayState,
    cmds: Vec<TrayCmd>,
    wake: Option<Box<dyn Fn() + Send>>,
    hwnd: isize,
}

pub struct Tray {
    inner: Arc<Mutex<Inner>>,
}

static CURRENT: Mutex<Option<Arc<Mutex<Inner>>>> = Mutex::new(None);
const WM_TRAY: u32 = WM_APP + 1;

impl Tray {
    pub fn new(wake: impl Fn() + Send + 'static) -> Self {
        let inner = Arc::new(Mutex::new(Inner {
            state: TrayState { visible: true, ..Default::default() },
            cmds: Vec::new(),
            wake: Some(Box::new(wake)),
            hwnd: 0,
        }));
        *CURRENT.lock() = Some(inner.clone());
        std::thread::spawn(|| unsafe { thread() });
        Tray { inner }
    }
    pub fn set_state(&self, s: TrayState) {
        self.inner.lock().state = s;
    }
    pub fn take(&self) -> Vec<TrayCmd> {
        std::mem::take(&mut self.inner.lock().cmds)
    }
    /// Balloon notification (OBS shows one when minimized to tray etc.)
    pub fn notify(&self, title: &str, text: &str) {
        let hwnd = HWND(self.inner.lock().hwnd as _);
        if hwnd.0.is_null() {
            return;
        }
        let mut d = nid(hwnd);
        d.uFlags = NIF_INFO;
        copy(&mut d.szInfoTitle, title);
        copy(&mut d.szInfo, text);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &d);
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        let hwnd = self.inner.lock().hwnd;
        if hwnd != 0 {
            unsafe {
                let _ = PostMessageW(HWND(hwnd as _), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
        *CURRENT.lock() = None;
    }
}

fn copy<const N: usize>(dst: &mut [u16; N], s: &str) {
    for (i, c) in s.encode_utf16().take(N - 1).enumerate() {
        dst[i] = c;
    }
}

fn nid(hwnd: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        ..Default::default()
    }
}

fn push(c: TrayCmd) {
    let g = CURRENT.lock().clone();
    if let Some(i) = g {
        let mut i = i.lock();
        i.cmds.push(c);
        if let Some(w) = &i.wake {
            w();
        }
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_TRAY => {
            match (lp.0 as u32) & 0xffff {
                WM_LBUTTONUP | WM_LBUTTONDBLCLK => push(TrayCmd::Toggle),
                WM_RBUTTONUP | WM_CONTEXTMENU => menu(hwnd),
                _ => {}
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid(hwnd));
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

unsafe fn menu(hwnd: HWND) {
    let st = match CURRENT.lock().clone() {
        Some(i) => i.lock().state.clone(),
        None => return,
    };
    let Ok(m) = CreatePopupMenu() else { return };
    let add = |id: usize, s: &str| {
        let w: Vec<u16> = s.encode_utf16().chain([0]).collect();
        let _ = AppendMenuW(m, MF_STRING, id, windows::core::PCWSTR(w.as_ptr()));
    };
    add(1, if st.visible { "非表示" } else { "表示" });
    let _ = AppendMenuW(m, MF_SEPARATOR, 0, None);
    add(2, if st.streaming { "配信終了" } else { "配信開始" });
    add(3, if st.recording { "録画終了" } else { "録画開始" });
    add(4, if st.replay { "リプレイバッファ停止" } else { "リプレイバッファ開始" });
    add(5, if st.vcam { "仮想カメラ停止" } else { "仮想カメラ開始" });
    let _ = AppendMenuW(m, MF_SEPARATOR, 0, None);
    add(6, "終了");
    let mut pt = POINT::default();
    let _ = GetCursorPos(&mut pt);
    let _ = SetForegroundWindow(hwnd);
    let id = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON, pt.x, pt.y, 0, hwnd, None);
    let _ = DestroyMenu(m);
    let c = match id.0 {
        1 => TrayCmd::Toggle,
        2 => TrayCmd::Stream,
        3 => TrayCmd::Record,
        4 => TrayCmd::Replay,
        5 => TrayCmd::VirtualCam,
        6 => TrayCmd::Exit,
        _ => return,
    };
    push(c);
}

unsafe fn thread() {
    let inst = GetModuleHandleW(None).unwrap_or_default();
    let class = w!("OBSRustTray");
    let wc = WNDCLASSW {
        lpfnWndProc: Some(proc),
        hInstance: inst.into(),
        lpszClassName: class,
        ..Default::default()
    };
    RegisterClassW(&wc);
    let Ok(hwnd) = CreateWindowExW(
        Default::default(),
        class,
        w!(""),
        Default::default(),
        0,
        0,
        0,
        0,
        None,
        None,
        inst,
        None,
    ) else {
        return;
    };
    if let Some(i) = CURRENT.lock().clone() {
        i.lock().hwnd = hwnd.0 as isize;
    }
    let mut d = nid(hwnd);
    d.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
    d.uCallbackMessage = WM_TRAY;
    d.hIcon = LoadIconW(inst, windows::core::PCWSTR(1 as _))
        .or_else(|_| LoadIconW(None, IDI_APPLICATION))
        .unwrap_or_default();
    copy(&mut d.szTip, "OBS_Rust");
    let _ = Shell_NotifyIconW(NIM_ADD, &d);
    let mut msg = MSG::default();
    while GetMessageW(&mut msg, None, 0, 0).as_bool() {
        let _ = TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
}
