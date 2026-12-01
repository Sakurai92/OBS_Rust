//! Global hotkeys (port of the Windows side of libobs/obs-hotkey.c, using
//! RegisterHotKey so they work while another app — e.g. a game — has focus).

use std::sync::mpsc::{channel, Receiver, Sender};
use std::thread::JoinHandle;
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// Parse "Ctrl+Shift+F9" style combos into (modifiers, virtual key).
pub fn parse_combo(s: &str) -> Option<(HOT_KEY_MODIFIERS, u32)> {
    let mut mods = MOD_NOREPEAT;
    let mut vk = None;
    for part in s.split('+').map(|p| p.trim()) {
        match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => mods |= MOD_CONTROL,
            "shift" => mods |= MOD_SHIFT,
            "alt" => mods |= MOD_ALT,
            "win" => mods |= MOD_WIN,
            k => vk = Some(key_code(k)?),
        }
    }
    Some((mods, vk?))
}

fn key_code(k: &str) -> Option<u32> {
    if let Some(n) = k.strip_prefix('f').and_then(|n| n.parse::<u32>().ok()) {
        if (1..=24).contains(&n) {
            return Some(VK_F1.0 as u32 + n - 1);
        }
    }
    if k.len() == 1 {
        let c = k.chars().next()?.to_ascii_uppercase();
        if c.is_ascii_alphanumeric() {
            return Some(c as u32);
        }
    }
    if let Some(n) = k.strip_prefix("num").and_then(|n| n.parse::<u32>().ok()) {
        if n <= 9 {
            return Some(VK_NUMPAD0.0 as u32 + n);
        }
    }
    Some(match k {
        "space" => VK_SPACE.0,
        "enter" | "return" => VK_RETURN.0,
        "tab" => VK_TAB.0,
        "esc" | "escape" => VK_ESCAPE.0,
        "insert" | "ins" => VK_INSERT.0,
        "delete" | "del" => VK_DELETE.0,
        "home" => VK_HOME.0,
        "end" => VK_END.0,
        "pageup" | "pgup" => VK_PRIOR.0,
        "pagedown" | "pgdn" => VK_NEXT.0,
        "up" => VK_UP.0,
        "down" => VK_DOWN.0,
        "left" => VK_LEFT.0,
        "right" => VK_RIGHT.0,
        "pause" => VK_PAUSE.0,
        "scrolllock" => VK_SCROLL.0,
        "printscreen" | "prtsc" => VK_SNAPSHOT.0,
        _ => return None,
    } as u32)
}

/// Owns the hotkey thread. Fired binding indices arrive on `events`.
pub struct Hotkeys {
    thread_id: u32,
    thread: Option<JoinHandle<()>>,
    pub events: Receiver<usize>,
    /// Combos that failed to register (already used by another app).
    pub failed: Vec<String>,
}

impl Hotkeys {
    /// Register `combos`; the index of a combo is sent when it is pressed.
    pub fn start(combos: Vec<String>) -> Self {
        let (tx, rx) = channel::<usize>();
        let (id_tx, id_rx) = channel::<(u32, Vec<String>)>();
        let thread = std::thread::Builder::new()
            .name("hotkeys".into())
            .spawn(move || run(combos, tx, id_tx))
            .expect("spawn hotkeys");
        let (thread_id, failed) = id_rx.recv().unwrap_or((0, Vec::new()));
        Self {
            thread_id,
            thread: Some(thread),
            events: rx,
            failed,
        }
    }
}

fn run(combos: Vec<String>, tx: Sender<usize>, id_tx: Sender<(u32, Vec<String>)>) {
    let tid = unsafe { GetCurrentThreadId() };
    let mut failed = Vec::new();
    let mut registered = Vec::new();
    for (i, c) in combos.iter().enumerate() {
        if c.trim().is_empty() {
            continue;
        }
        match parse_combo(c) {
            Some((m, vk)) if unsafe { RegisterHotKey(None, i as i32 + 1, m, vk) }.is_ok() => {
                registered.push(i as i32 + 1)
            }
            _ => failed.push(c.clone()),
        }
    }
    let _ = id_tx.send((tid, failed));
    let mut msg = MSG::default();
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
        if msg.message == WM_HOTKEY {
            let _ = tx.send(msg.wParam.0 - 1);
        }
    }
    for id in registered {
        let _ = unsafe { UnregisterHotKey(None, id) };
    }
}

impl Drop for Hotkeys {
    fn drop(&mut self) {
        if self.thread_id != 0 {
            let _ = unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0)) };
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_combos() {
        let (m, vk) = parse_combo("Ctrl+Shift+F9").unwrap();
        assert!(m.contains(MOD_CONTROL) && m.contains(MOD_SHIFT));
        assert_eq!(vk, VK_F9.0 as u32);
        assert_eq!(parse_combo("Alt+R").unwrap().1, 'R' as u32);
        assert!(parse_combo("Ctrl+").is_none());
    }
}
