//! Process-wide settings from Settings > Advanced / General:
//! process priority (SetPriorityClass) and hiding the app's windows from
//! screen capture (SetWindowDisplayAffinity, OBSBasic::SetDisplayAffinity).

use windows::Win32::Foundation::{BOOL, HWND, LPARAM};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, SetPriorityClass, ABOVE_NORMAL_PRIORITY_CLASS,
    BELOW_NORMAL_PRIORITY_CLASS, HIGH_PRIORITY_CLASS, IDLE_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowThreadProcessId, SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE,
    WDA_NONE,
};

/// "High", "AboveNormal", "Normal", "BelowNormal", "Idle" (OBS' ProcessPriority).
pub fn set_priority(name: &str) {
    let class = match name {
        "High" => HIGH_PRIORITY_CLASS,
        "AboveNormal" => ABOVE_NORMAL_PRIORITY_CLASS,
        "BelowNormal" => BELOW_NORMAL_PRIORITY_CLASS,
        "Idle" => IDLE_PRIORITY_CLASS,
        _ => NORMAL_PRIORITY_CLASS,
    };
    unsafe {
        let _ = SetPriorityClass(GetCurrentProcess(), class);
    }
}

/// Exclude (or include again) every top-level window of this process from capture.
pub fn hide_from_capture(hide: bool) {
    unsafe extern "system" fn cb(hwnd: HWND, data: LPARAM) -> BOOL {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == GetCurrentProcessId() {
            let a = if data.0 != 0 {
                WDA_EXCLUDEFROMCAPTURE
            } else {
                WDA_NONE
            };
            let _ = SetWindowDisplayAffinity(hwnd, a);
        }
        true.into()
    }
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(hide as isize));
    }
}
