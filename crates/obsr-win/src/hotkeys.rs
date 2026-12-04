//! Global hotkey polling (port of libobs/obs-hotkeys-windows.c key mapping).
//! Uses GetAsyncKeyState like OBS, so hotkeys work while other apps have focus.

use obsr_core::hotkey::KeyState;
use windows::Win32::UI::Input::KeyboardAndMouse::*;

/// OBS_KEY_* name -> Windows virtual key (obs_key_to_virtual_key).
pub fn obs_key_to_vk(name: &str) -> Option<u16> {
    let k = name.strip_prefix("OBS_KEY_")?;
    if k.len() == 1 {
        let c = k.as_bytes()[0];
        if c.is_ascii_uppercase() || c.is_ascii_digit() {
            return Some(c as u16);
        }
    }
    if let Some(n) = k.strip_prefix('F').and_then(|n| n.parse::<u16>().ok()) {
        if (1..=24).contains(&n) {
            return Some(VK_F1.0 + n - 1);
        }
    }
    if let Some(n) = k.strip_prefix("NUM").and_then(|n| n.parse::<u16>().ok()) {
        if n <= 9 {
            return Some(VK_NUMPAD0.0 + n);
        }
    }
    let vk = match k {
        "RETURN" | "ENTER" => VK_RETURN,
        "ESCAPE" => VK_ESCAPE,
        "TAB" => VK_TAB,
        "BACKSPACE" => VK_BACK,
        "INSERT" => VK_INSERT,
        "DELETE" => VK_DELETE,
        "PAUSE" => VK_PAUSE,
        "PRINT" => VK_SNAPSHOT,
        "HOME" => VK_HOME,
        "END" => VK_END,
        "LEFT" => VK_LEFT,
        "UP" => VK_UP,
        "RIGHT" => VK_RIGHT,
        "DOWN" => VK_DOWN,
        "PAGEUP" => VK_PRIOR,
        "PAGEDOWN" => VK_NEXT,
        "SPACE" => VK_SPACE,
        "CAPSLOCK" => VK_CAPITAL,
        "NUMLOCK" => VK_NUMLOCK,
        "SCROLLLOCK" => VK_SCROLL,
        "NUMASTERISK" => VK_MULTIPLY,
        "NUMPLUS" => VK_ADD,
        "NUMMINUS" => VK_SUBTRACT,
        "NUMPERIOD" => VK_DECIMAL,
        "NUMSLASH" => VK_DIVIDE,
        "MINUS" => VK_OEM_MINUS,
        "EQUAL" => VK_OEM_PLUS,
        "COMMA" => VK_OEM_COMMA,
        "PERIOD" => VK_OEM_PERIOD,
        "SEMICOLON" => VK_OEM_1,
        "SLASH" => VK_OEM_2,
        "ASCIITILDE" | "DEAD_GRAVE" => VK_OEM_3,
        "BRACKETLEFT" => VK_OEM_4,
        "BACKSLASH" => VK_OEM_5,
        "BRACKETRIGHT" => VK_OEM_6,
        "APOSTROPHE" => VK_OEM_7,
        "MOUSE1" => VK_LBUTTON,
        "MOUSE2" => VK_RBUTTON,
        "MOUSE3" => VK_MBUTTON,
        "MOUSE4" => VK_XBUTTON1,
        "MOUSE5" => VK_XBUTTON2,
        "VK_VOLUME_MUTE" => VK_VOLUME_MUTE,
        "VK_VOLUME_DOWN" => VK_VOLUME_DOWN,
        "VK_VOLUME_UP" => VK_VOLUME_UP,
        "VK_MEDIA_PLAY_PAUSE" => VK_MEDIA_PLAY_PAUSE,
        "VK_MEDIA_STOP" => VK_MEDIA_STOP,
        "VK_MEDIA_PREV_TRACK" => VK_MEDIA_PREV_TRACK,
        "VK_MEDIA_NEXT_TRACK" => VK_MEDIA_NEXT_TRACK,
        _ => return None,
    };
    Some(vk.0)
}

/// Reverse mapping for the hotkey settings page (Windows VK -> OBS name).
pub fn vk_to_obs_key(vk: u16) -> Option<String> {
    (0x01..=0xFEu16).contains(&vk).then_some(())?;
    let names = [
        "RETURN",
        "ESCAPE",
        "TAB",
        "BACKSPACE",
        "INSERT",
        "DELETE",
        "PAUSE",
        "PRINT",
        "HOME",
        "END",
        "LEFT",
        "UP",
        "RIGHT",
        "DOWN",
        "PAGEUP",
        "PAGEDOWN",
        "SPACE",
        "NUMASTERISK",
        "NUMPLUS",
        "NUMMINUS",
        "NUMPERIOD",
        "NUMSLASH",
        "MINUS",
        "EQUAL",
        "COMMA",
        "PERIOD",
        "SEMICOLON",
        "SLASH",
        "ASCIITILDE",
        "BRACKETLEFT",
        "BACKSLASH",
        "BRACKETRIGHT",
        "APOSTROPHE",
        "MOUSE3",
        "MOUSE4",
        "MOUSE5",
    ];
    if (b'A' as u16..=b'Z' as u16).contains(&vk) || (b'0' as u16..=b'9' as u16).contains(&vk) {
        return Some(format!("OBS_KEY_{}", vk as u8 as char));
    }
    if (VK_F1.0..=VK_F24.0).contains(&vk) {
        return Some(format!("OBS_KEY_F{}", vk - VK_F1.0 + 1));
    }
    if (VK_NUMPAD0.0..=VK_NUMPAD9.0).contains(&vk) {
        return Some(format!("OBS_KEY_NUM{}", vk - VK_NUMPAD0.0));
    }
    names
        .iter()
        .find(|n| obs_key_to_vk(&format!("OBS_KEY_{n}")) == Some(vk))
        .map(|n| format!("OBS_KEY_{n}"))
}

/// Snapshot-free key state via GetAsyncKeyState.
pub struct AsyncKeys;

fn down(vk: VIRTUAL_KEY) -> bool {
    unsafe { (GetAsyncKeyState(vk.0 as i32) as u16 & 0x8000) != 0 }
}

impl KeyState for AsyncKeys {
    fn is_down(&self, obs_key: &str) -> bool {
        obs_key_to_vk(obs_key)
            .map(|v| down(VIRTUAL_KEY(v)))
            .unwrap_or(false)
    }
    fn shift(&self) -> bool {
        down(VK_SHIFT)
    }
    fn control(&self) -> bool {
        down(VK_CONTROL)
    }
    fn alt(&self) -> bool {
        down(VK_MENU)
    }
    fn command(&self) -> bool {
        down(VK_LWIN) || down(VK_RWIN)
    }
}

/// Keys currently held (for "click and press a key" in the settings page).
pub fn pressed_key() -> Option<String> {
    for vk in 0x08u16..=0xFE {
        if matches!(
            VIRTUAL_KEY(vk),
            VK_SHIFT
                | VK_CONTROL
                | VK_MENU
                | VK_LSHIFT
                | VK_RSHIFT
                | VK_LCONTROL
                | VK_RCONTROL
                | VK_LMENU
                | VK_RMENU
                | VK_LWIN
                | VK_RWIN
        ) {
            continue;
        }
        if down(VIRTUAL_KEY(vk)) {
            if let Some(n) = vk_to_obs_key(vk) {
                return Some(n);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mapping_roundtrip() {
        for k in [
            "OBS_KEY_A",
            "OBS_KEY_F13",
            "OBS_KEY_NUM5",
            "OBS_KEY_SPACE",
            "OBS_KEY_MOUSE4",
        ] {
            let vk = obs_key_to_vk(k).unwrap();
            assert_eq!(vk_to_obs_key(vk).as_deref(), Some(k));
        }
    }
}

/// Advanced > Hotkeys focus behaviour: 0 never disable, 1 disable while
/// OBS is focused, 2 disable while OBS is not focused.
pub static FOCUS_MODE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Whether key presses should currently trigger hotkeys.
pub fn hotkeys_allowed() -> bool {
    let mode = FOCUS_MODE.load(std::sync::atomic::Ordering::Relaxed);
    if mode == 0 {
        return true;
    }
    let focused = unsafe {
        use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
        let mut pid = 0u32;
        GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid));
        pid == std::process::id()
    };
    if mode == 1 { !focused } else { focused }
}
