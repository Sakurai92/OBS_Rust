//! The HDR preview's child window: sits over the preview area, lets mouse
//! input fall through to the main window (HTTRANSPARENT) and is drawn by the
//! engine's graphics thread with an scRGB swap chain.

use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

unsafe extern "system" fn wndproc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match m {
        // clicks, wheel and hover go to the main window (egui) underneath
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_ERASEBKGND => LRESULT(1),
        _ => DefWindowProcW(h, m, wp, lp),
    }
}

/// Create the (hidden) child window of `parent`. 0 on failure.
pub fn create(parent: isize) -> isize {
    unsafe {
        let inst = GetModuleHandleW(None).unwrap_or_default();
        let class = w!("OBS_RustHdrPreview");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: inst.into(),
            lpszClassName: class,
            ..Default::default()
        };
        RegisterClassW(&wc);
        CreateWindowExW(
            WS_EX_NOACTIVATE,
            class,
            w!(""),
            WS_CHILD | WS_CLIPSIBLINGS,
            0,
            0,
            16,
            16,
            HWND(parent as _),
            None,
            inst,
            None,
        )
        .map(|h| h.0 as isize)
        .unwrap_or(0)
    }
}

/// Show at (x, y, w, h) in the parent's client pixels, or hide.
pub fn show(hwnd: isize, rect: Option<(i32, i32, u32, u32)>) {
    unsafe {
        let h = HWND(hwnd as _);
        match rect {
            Some((x, y, w, hh)) => {
                let _ = SetWindowPos(
                    h,
                    HWND_TOP,
                    x,
                    y,
                    w as i32,
                    hh as i32,
                    SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
            }
            None => {
                let _ = ShowWindow(h, SW_HIDE);
            }
        }
    }
}
