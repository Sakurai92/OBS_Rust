//! System tray icon (OBSBasic::SystemTray): notification-area icon with the
//! show/hide, output and exit menu. Runs its own message-only window thread;
//! menu picks come back through a channel.

use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const WM_TRAY: u32 = WM_APP + 7;
/// id sent for a double click on the icon (show / hide the main window)
pub const ACTIVATE: u32 = 0;

/// One menu entry: id (> 0), label, checked, enabled. id 0 = separator.
#[derive(Clone, Debug)]
pub struct MenuItem {
    pub id: u32,
    pub label: String,
    pub checked: bool,
    pub enabled: bool,
}

struct State {
    menu: Vec<MenuItem>,
    tx: Sender<u32>,
    tip: String,
    /// main window: shown/hidden directly (eframe does not run while hidden)
    main: isize,
    on_cmd: Option<Arc<dyn Fn(u32) + Send + Sync>>,
}

/// Show or hide the main window (also used for "minimize to tray").
pub fn set_main_visible(visible: bool) {
    let h = state()
        .lock()
        .unwrap()
        .as_ref()
        .map(|s| s.main)
        .unwrap_or(0);
    if h != 0 {
        unsafe {
            let hwnd = HWND(h as _);
            let _ = ShowWindow(hwnd, if visible { SW_RESTORE } else { SW_HIDE });
            if visible {
                let _ = SetForegroundWindow(hwnd);
            }
        }
    }
}

pub fn main_visible() -> bool {
    let h = state()
        .lock()
        .unwrap()
        .as_ref()
        .map(|s| s.main)
        .unwrap_or(0);
    h == 0 || unsafe { IsWindowVisible(HWND(h as _)).as_bool() }
}

/// Menu id that toggles the main window, and the one that exits.
pub const SHOW_HIDE: u32 = 1;
pub const EXIT: u32 = 99;

fn run_cmd(id: u32) {
    match id {
        ACTIVATE | SHOW_HIDE => set_main_visible(!main_visible()),
        EXIT => {
            set_main_visible(true);
            let h = state()
                .lock()
                .unwrap()
                .as_ref()
                .map(|s| s.main)
                .unwrap_or(0);
            if h != 0 {
                unsafe {
                    let _ = PostMessageW(HWND(h as _), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
            }
        }
        _ => {}
    }
    let (f, tx) = {
        let g = state().lock().unwrap();
        match g.as_ref() {
            Some(s) => (s.on_cmd.clone(), Some(s.tx.clone())),
            None => (None, None),
        }
    };
    if let Some(f) = f {
        f(id);
    }
    if let Some(tx) = tx {
        let _ = tx.send(id);
    }
}

fn state() -> &'static Mutex<Option<State>> {
    static S: OnceLock<Mutex<Option<State>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(None))
}

pub struct Tray {
    hwnd: Arc<Mutex<isize>>,
    pub events: Receiver<u32>,
}

impl Tray {
    /// `main` = the main window's HWND; `on_cmd` runs menu commands on the tray
    /// thread (they work while the main window is hidden).
    pub fn start(tip: &str, main: isize, on_cmd: Arc<dyn Fn(u32) + Send + Sync>) -> Self {
        let (tx, rx) = channel();
        *state().lock().unwrap() = Some(State {
            menu: Vec::new(),
            tx,
            tip: tip.to_string(),
            main,
            on_cmd: Some(on_cmd),
        });
        let hwnd = Arc::new(Mutex::new(0isize));
        let h2 = hwnd.clone();
        std::thread::Builder::new()
            .name("system tray".into())
            .spawn(move || unsafe { tray_thread(h2) })
            .ok();
        Self { hwnd, events: rx }
    }

    pub fn set_menu(&self, menu: Vec<MenuItem>) {
        if let Some(s) = state().lock().unwrap().as_mut() {
            s.menu = menu;
        }
    }

    /// Tooltip text (e.g. "配信中" while live).
    pub fn set_tip(&self, tip: &str) {
        let h = *self.hwnd.lock().unwrap();
        if let Some(s) = state().lock().unwrap().as_mut() {
            if s.tip == tip {
                return;
            }
            s.tip = tip.to_string();
        }
        if h != 0 {
            unsafe {
                let mut nid = nid(HWND(h as _));
                nid.uFlags = NIF_TIP;
                copy_tip(&mut nid, tip);
                let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
            }
        }
    }

    /// Balloon notification (OBS shows "Reconnecting" this way).
    pub fn notify(&self, title: &str, text: &str) {
        let h = *self.hwnd.lock().unwrap();
        if h == 0 {
            return;
        }
        unsafe {
            let mut nid = nid(HWND(h as _));
            nid.uFlags = NIF_INFO;
            let t: Vec<u16> = title.encode_utf16().take(63).collect();
            nid.szInfoTitle[..t.len()].copy_from_slice(&t);
            let m: Vec<u16> = text.encode_utf16().take(255).collect();
            nid.szInfo[..m.len()].copy_from_slice(&m);
            nid.dwInfoFlags = NIIF_INFO;
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        set_main_visible(true);
        let h = *self.hwnd.lock().unwrap();
        if h != 0 {
            unsafe {
                let _ = PostMessageW(HWND(h as _), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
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

fn copy_tip(nid: &mut NOTIFYICONDATAW, tip: &str) {
    let t: Vec<u16> = tip.encode_utf16().take(127).collect();
    nid.szTip = [0; 128];
    nid.szTip[..t.len()].copy_from_slice(&t);
}

/// A plain 32x32 icon drawn in code (dark disc with a light ring).
unsafe fn make_icon() -> HICON {
    const N: i32 = 32;
    let mut px = vec![0u32; (N * N) as usize];
    for y in 0..N {
        for x in 0..N {
            let dx = x as f32 - 15.5;
            let dy = y as f32 - 15.5;
            let r = (dx * dx + dy * dy).sqrt();
            px[(y * N + x) as usize] = if r < 15.5 {
                if (9.0..12.5).contains(&r) {
                    0xFFE6E6E6
                } else {
                    0xFF2B2E38
                }
            } else {
                0
            };
        }
    }
    let color = CreateBitmap(N, N, 1, 32, Some(px.as_ptr().cast()));
    let mask = CreateBitmap(N, N, 1, 1, None);
    let info = ICONINFO {
        fIcon: TRUE,
        hbmMask: mask,
        hbmColor: color,
        ..Default::default()
    };
    let icon = CreateIconIndirect(&info).unwrap_or_default();
    let _ = DeleteObject(color);
    let _ = DeleteObject(mask);
    icon
}

unsafe extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match m {
        WM_TRAY => {
            let ev = (l.0 & 0xFFFF) as u32;
            if ev == WM_LBUTTONDBLCLK {
                run_cmd(ACTIVATE);
            } else if ev == WM_RBUTTONUP || ev == WM_CONTEXTMENU {
                show_menu(h);
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let n = nid(h);
            let _ = Shell_NotifyIconW(NIM_DELETE, &n);
            let _ = DestroyWindow(h);
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(h, m, w, l),
    }
}

unsafe fn show_menu(h: HWND) {
    let items = state()
        .lock()
        .unwrap()
        .as_ref()
        .map(|s| s.menu.clone())
        .unwrap_or_default();
    let Ok(menu) = CreatePopupMenu() else {
        return;
    };
    for it in &items {
        if it.id == 0 {
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            continue;
        }
        let mut flags = MF_STRING;
        if it.checked {
            flags |= MF_CHECKED;
        }
        if !it.enabled {
            flags |= MF_GRAYED;
        }
        let _ = AppendMenuW(
            menu,
            flags,
            it.id as usize,
            &HSTRING::from(it.label.as_str()),
        );
    }
    let mut pt = POINT::default();
    let _ = GetCursorPos(&mut pt);
    // required so the menu closes when clicking elsewhere
    let _ = SetForegroundWindow(h);
    let cmd = TrackPopupMenu(
        menu,
        TPM_RETURNCMD | TPM_RIGHTBUTTON,
        pt.x,
        pt.y,
        0,
        h,
        None,
    );
    let _ = DestroyMenu(menu);
    if cmd.0 > 0 {
        run_cmd(cmd.0 as u32);
    }
}

unsafe fn tray_thread(out: Arc<Mutex<isize>>) {
    let inst = GetModuleHandleW(None).unwrap_or_default();
    let class = w!("OBS_RustTray");
    let wc = WNDCLASSW {
        lpfnWndProc: Some(wndproc),
        hInstance: inst.into(),
        lpszClassName: class,
        ..Default::default()
    };
    RegisterClassW(&wc);
    let Ok(hwnd) = CreateWindowExW(
        WINDOW_EX_STYLE::default(),
        class,
        w!("OBS_Rust tray"),
        WS_POPUP,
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
    let mut n = nid(hwnd);
    n.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
    n.uCallbackMessage = WM_TRAY;
    n.hIcon = make_icon();
    let tip = state()
        .lock()
        .unwrap()
        .as_ref()
        .map(|s| s.tip.clone())
        .unwrap_or_default();
    copy_tip(&mut n, &tip);
    let _ = Shell_NotifyIconW(NIM_ADD, &n);
    *out.lock().unwrap() = hwnd.0 as isize;
    let mut msg = MSG::default();
    while GetMessageW(&mut msg, None, 0, 0).as_bool() {
        let _ = TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    *out.lock().unwrap() = 0;
}
