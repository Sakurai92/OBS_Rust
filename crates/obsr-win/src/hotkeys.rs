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

/// Owns the hotkey thread. (binding index, pressed) arrives on `events`;
/// ordinary bindings only report presses, "hold" bindings (push-to-talk /
/// push-to-mute) report press and release.
pub struct Hotkeys {
    thread_id: u32,
    thread: Option<JoinHandle<()>>,
    poll: Option<(
        std::sync::Arc<std::sync::atomic::AtomicBool>,
        JoinHandle<()>,
    )>,
    pub events: Receiver<(usize, bool)>,
    /// Combos that failed to register (already used by another app).
    pub failed: Vec<String>,
}

impl Hotkeys {
    /// Register `combos`; `hold[i]` = report press and release of combo i.
    pub fn start(combos: Vec<String>, hold: Vec<bool>) -> Self {
        let (tx, rx) = channel::<(usize, bool)>();
        let (id_tx, id_rx) = channel::<(u32, Vec<String>)>();
        let press: Vec<String> = combos
            .iter()
            .enumerate()
            .map(|(i, c)| {
                if hold.get(i).copied().unwrap_or(false) {
                    String::new()
                } else {
                    c.clone()
                }
            })
            .collect();
        let tx2 = tx.clone();
        let thread = std::thread::Builder::new()
            .name("hotkeys".into())
            .spawn(move || run(press, tx, id_tx))
            .expect("spawn hotkeys");
        let (thread_id, failed) = id_rx.recv().unwrap_or((0, Vec::new()));
        // Hold keys are polled (RegisterHotKey has no release event); this
        // does not swallow the key, so a push-to-talk key also reaches the game.
        let held: Vec<(usize, HOT_KEY_MODIFIERS, u32)> = combos
            .iter()
            .enumerate()
            .filter(|(i, _)| hold.get(*i).copied().unwrap_or(false))
            .filter_map(|(i, c)| parse_combo(c).map(|(m, vk)| (i, m, vk)))
            .collect();
        let poll = (!held.is_empty()).then(|| {
            let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let s2 = stop.clone();
            let t = std::thread::Builder::new()
                .name("hotkeys: hold".into())
                .spawn(move || {
                    let down =
                        |vk: u32| unsafe { GetAsyncKeyState(vk as i32) } as u16 & 0x8000 != 0;
                    let mut state = vec![false; held.len()];
                    while !s2.load(std::sync::atomic::Ordering::Relaxed) {
                        for (k, (i, m, vk)) in held.iter().enumerate() {
                            let mods_ok = (!m.contains(MOD_CONTROL) || down(VK_CONTROL.0 as u32))
                                && (!m.contains(MOD_SHIFT) || down(VK_SHIFT.0 as u32))
                                && (!m.contains(MOD_ALT) || down(VK_MENU.0 as u32));
                            let now = mods_ok && down(*vk);
                            if now != state[k] {
                                state[k] = now;
                                let _ = tx2.send((*i, now));
                            }
                        }
                        std::thread::sleep(std::time::Duration::from_millis(15));
                    }
                })
                .expect("spawn hold poll");
            (stop, t)
        });
        Self {
            thread_id,
            thread: Some(thread),
            poll,
            events: rx,
            failed,
        }
    }
}

fn run(combos: Vec<String>, tx: Sender<(usize, bool)>, id_tx: Sender<(u32, Vec<String>)>) {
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
            let _ = tx.send((msg.wParam.0 - 1, true));
        }
    }
    for id in registered {
        let _ = unsafe { UnregisterHotKey(None, id) };
    }
}

impl Drop for Hotkeys {
    fn drop(&mut self) {
        if let Some((stop, t)) = self.poll.take() {
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
            let _ = t.join();
        }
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
