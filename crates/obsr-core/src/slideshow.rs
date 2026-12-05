//! Image slide show state machine (plugins/image-source/obs-slideshow-mk2.c).
//!
//! Works on file indices; the caller resolves the file list and renders the
//! transition from [`Slideshow::view`].

use std::collections::VecDeque;

/// obs_media_state values (same numbers as libobs).
pub mod state {
    pub const NONE: u8 = 0;
    pub const PLAYING: u8 = 1;
    pub const PAUSED: u8 = 4;
    pub const STOPPED: u8 = 5;
    pub const ENDED: u8 = 6;
}

const SLIDE_BUFFER_COUNT: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Behavior {
    StopRestart,
    PauseUnpause,
    AlwaysPlay,
}

/// Settings as ss_update reads them.
#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub behavior: Behavior,
    pub manual: bool,
    /// 0 cut, 1 fade, 2 swipe, 3 slide
    pub transition: u8,
    pub randomize: bool,
    pub looped: bool,
    pub hide: bool,
    /// seconds between slides (slide_time + transition, minimum applied)
    pub slide_time: f32,
    pub tr_speed_ms: u32,
    /// "use_custom_size" parsed as WxH; None = automatic
    pub size: Option<(u32, u32)>,
}

impl Config {
    /// Read the settings with ss_defaults applied, migrating old
    /// "loop" / "randomize" to "playback_mode" like ss_update.
    pub fn from_settings(s: &serde_json::Map<String, serde_json::Value>) -> Self {
        let st = |k: &str, d: &str| -> String {
            s.get(k).and_then(|v| v.as_str()).unwrap_or(d).to_string()
        };
        let int = |k: &str, d: i64| s.get(k).and_then(|v| v.as_i64()).unwrap_or(d);
        let behavior = match st("playback_behavior", "always_play").to_ascii_lowercase().as_str() {
            "pause_unpause" => Behavior::PauseUnpause,
            "always_play" => Behavior::AlwaysPlay,
            _ => Behavior::StopRestart,
        };
        let manual = st("slide_mode", "mode_auto").eq_ignore_ascii_case("mode_manual");
        let transition = match st("transition", "fade").to_ascii_lowercase().as_str() {
            "cut" => 0,
            "swipe" => 2,
            "slide" => 3,
            _ => 1,
        };
        let mode = match s.get("playback_mode").and_then(|v| v.as_str()) {
            Some(m) => m.to_string(),
            None => {
                if s.get("randomize").and_then(|v| v.as_bool()) == Some(true) {
                    "random".into()
                } else if let Some(l) = s.get("loop").and_then(|v| v.as_bool()) {
                    if l { "loop" } else { "once" }.into()
                } else {
                    "loop".into()
                }
            }
        };
        let tr_speed_ms = int("transition_speed", 700).clamp(0, u32::MAX as i64) as u32;
        let mut dur = int("slide_time", 2000).clamp(0, u32::MAX as i64) as u32;
        if transition != 0 {
            dur = dur.max(100) + tr_speed_ms;
        } else {
            dur = dur.max(50);
        }
        let size = {
            let r = st("use_custom_size", "1920x1080");
            let mut it = r.split('x');
            match (
                it.next().and_then(|a| a.trim().parse::<u32>().ok()),
                it.next().and_then(|b| b.trim().parse::<u32>().ok()),
            ) {
                (Some(w), Some(h)) => Some((w, h)),
                _ => None,
            }
        };
        Self {
            behavior,
            manual,
            transition,
            randomize: mode == "random",
            looped: mode == "loop",
            hide: s.get("hide").and_then(|v| v.as_bool()).unwrap_or(false),
            slide_time: dur as f32 / 1000.0,
            tr_speed_ms,
            size,
        }
    }
}

/// What to draw: the transition from `from` to `to` at `progress` (0..1).
/// `None` slots are transparent.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    pub from: Option<usize>,
    pub to: Option<usize>,
    pub progress: f32,
    /// 0 cut, 1 fade, 2 swipe, 3 slide
    pub kind: u8,
}

pub struct Slideshow {
    pub cfg: Config,
    files: usize,
    cur: usize,
    prev: VecDeque<usize>,
    next: VecDeque<usize>,
    manual: bool,
    paused: bool,
    stop: bool,
    restart_on_activate: bool,
    pause_on_deactivate: bool,
    use_cut: bool,
    elapsed: f32,
    pub state: u8,
    // transition
    from: Option<usize>,
    to: Option<usize>,
    tr_elapsed: f32,
    rng: u64,
}

impl Slideshow {
    pub fn new(cfg: Config, files: usize, seed: u64) -> Self {
        let mut s = Self {
            cfg: cfg.clone(),
            files: 0,
            cur: 0,
            prev: VecDeque::new(),
            next: VecDeque::new(),
            manual: false,
            paused: false,
            stop: false,
            restart_on_activate: false,
            pause_on_deactivate: false,
            use_cut: false,
            elapsed: 0.0,
            state: state::NONE,
            from: None,
            to: None,
            tr_elapsed: f32::MAX,
            rng: seed | 1,
        };
        s.update(cfg, files);
        s
    }

    /// ss_update: new settings or file list.
    pub fn update(&mut self, cfg: Config, files: usize) {
        self.manual = cfg.manual;
        self.cfg = cfg;
        self.files = files;
        self.paused = false;
        self.stop = false;
        self.restart_on_activate = false;
        self.pause_on_deactivate = false;
        self.use_cut = false;
        self.elapsed = 0.0;
        self.restart_slides();
        if self.files > 0 {
            self.do_transition(false);
            self.state = if self.manual {
                state::PAUSED
            } else {
                state::PLAYING
            };
        }
    }

    fn rand(&mut self) -> usize {
        // xorshift64*
        let mut x = self.rng;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.rng = x;
        (x.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33) as usize
    }

    fn random_file(&mut self, idx: usize) -> usize {
        let mut n = idx;
        if self.files > 1 {
            while n == idx {
                n = self.rand() % self.files;
            }
        }
        n
    }

    fn get_new_file(&mut self, idx: usize, next: bool) -> usize {
        if self.cfg.randomize {
            self.random_file(idx)
        } else if next {
            if idx + 1 >= self.files {
                0
            } else {
                idx + 1
            }
        } else if idx == 0 {
            self.files - 1
        } else {
            idx - 1
        }
    }

    fn restart_slides(&mut self) {
        self.prev.clear();
        self.next.clear();
        if self.files == 0 {
            self.cur = 0;
            return;
        }
        let start = if self.cfg.randomize {
            self.rand() % self.files
        } else {
            0
        };
        self.cur = start;
        let mut i = start;
        for _ in 0..SLIDE_BUFFER_COUNT {
            i = self.get_new_file(i, true);
            self.next.push_back(i);
        }
        let mut i = start;
        for _ in 0..SLIDE_BUFFER_COUNT {
            i = self.get_new_file(i, false);
            self.prev.push_front(i);
        }
    }

    fn tr_secs(&self) -> f32 {
        if self.cfg.transition == 0 {
            0.0
        } else {
            self.cfg.tr_speed_ms as f32 / 1000.0
        }
    }

    /// obs_transition_get_time
    fn tr_time(&self) -> f32 {
        let d = self.tr_secs();
        if d <= 0.0 {
            1.0
        } else {
            (self.tr_elapsed / d).min(1.0)
        }
    }

    fn start_transition(&mut self, to: Option<usize>, cut: bool) {
        let shown = if self.tr_time() < 0.5 { self.from } else { self.to };
        self.from = shown;
        self.to = to;
        self.tr_elapsed = if cut { f32::MAX } else { 0.0 };
    }

    fn do_transition(&mut self, to_null: bool) {
        let valid = self.files > 0;
        if valid && self.use_cut {
            self.start_transition(Some(self.cur), true);
        } else if valid && !to_null {
            self.start_transition(Some(self.cur), false);
        } else {
            self.start_transition(None, false);
            self.state = state::ENDED;
        }
    }

    /// ss_video_tick
    pub fn tick(&mut self, seconds: f32) {
        if self.tr_elapsed != f32::MAX {
            self.tr_elapsed += seconds;
        }
        if self.cfg.slide_time <= 0.0 {
            return;
        }
        if self.restart_on_activate && self.use_cut {
            self.elapsed = 0.0;
            self.restart_slides();
            self.do_transition(false);
            self.restart_on_activate = false;
            self.use_cut = false;
            self.stop = false;
            return;
        }
        if self.pause_on_deactivate || self.manual || self.stop || self.paused {
            return;
        }
        if self.files == 0 && self.to.is_some() {
            self.do_transition(true);
        }
        self.elapsed += seconds;
        if self.elapsed > self.cfg.slide_time {
            self.elapsed -= self.cfg.slide_time;
            if !self.cfg.randomize && !self.cfg.looped && self.cur + 1 == self.files {
                self.do_transition(self.cfg.hide);
                return;
            }
            self.next_slide();
        }
    }

    pub fn activate(&mut self) {
        match self.cfg.behavior {
            Behavior::StopRestart => {
                self.restart_on_activate = true;
                self.use_cut = true;
                self.state = state::PLAYING;
            }
            Behavior::PauseUnpause => {
                self.pause_on_deactivate = false;
                self.state = state::PLAYING;
            }
            Behavior::AlwaysPlay => {}
        }
    }

    pub fn deactivate(&mut self) {
        if self.cfg.behavior == Behavior::PauseUnpause {
            self.pause_on_deactivate = true;
            self.state = state::PAUSED;
        }
    }

    /// ss_play_pause
    pub fn play_pause(&mut self, pause: bool) {
        if self.stop {
            self.stop = false;
            self.paused = false;
            self.do_transition(false);
        } else {
            self.paused = pause;
            self.manual = pause;
        }
        self.state = if pause { state::PAUSED } else { state::PLAYING };
    }

    pub fn restart(&mut self) {
        self.restart_slides();
        self.elapsed = 0.0;
        self.stop = false;
        self.paused = false;
        self.do_transition(false);
        self.state = state::PLAYING;
    }

    pub fn stop(&mut self) {
        self.restart_slides();
        self.elapsed = 0.0;
        self.stop = true;
        self.paused = false;
        self.do_transition(true);
        self.state = state::STOPPED;
    }

    pub fn next_slide(&mut self) {
        if self.files == 0 || self.tr_time() < 1.0 {
            return;
        }
        let last = *self.next.back().unwrap_or(&self.cur);
        let idx = if self.cfg.randomize {
            self.random_file(last)
        } else if last + 1 >= self.files {
            0
        } else {
            last + 1
        };
        self.next.push_back(idx);
        self.prev.push_back(self.cur);
        self.cur = self.next.pop_front().unwrap_or(idx);
        self.prev.pop_front();
        self.do_transition(false);
    }

    pub fn previous_slide(&mut self) {
        if self.files == 0 || self.tr_time() < 1.0 {
            return;
        }
        let first = *self.prev.front().unwrap_or(&self.cur);
        let idx = if self.cfg.randomize {
            self.random_file(first)
        } else if first == 0 {
            self.files - 1
        } else {
            first - 1
        };
        self.prev.push_front(idx);
        self.next.push_front(self.cur);
        self.cur = self.prev.pop_back().unwrap_or(idx);
        self.next.pop_back();
        self.do_transition(false);
    }

    /// Hotkeys only step slides in manual mode (next/previous_slide_hotkey).
    pub fn manual(&self) -> bool {
        self.manual
    }
    pub fn paused(&self) -> bool {
        self.paused
    }
    /// proc "current_index"
    pub fn current_index(&self) -> usize {
        self.cur
    }
    /// proc "total_files"
    pub fn total_files(&self) -> usize {
        self.files
    }

    pub fn view(&self) -> View {
        View {
            from: self.from,
            to: self.to,
            progress: self.tr_time(),
            kind: self.cfg.transition,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(v: serde_json::Value) -> Config {
        Config::from_settings(v.as_object().unwrap())
    }

    #[test]
    fn defaults_match_obs() {
        let c = cfg(serde_json::json!({}));
        assert_eq!(c.behavior, Behavior::AlwaysPlay);
        assert!(!c.manual && c.looped && !c.randomize && !c.hide);
        assert_eq!(c.transition, 1);
        // 2000 ms + 700 ms transition
        assert!((c.slide_time - 2.7).abs() < 1e-6);
        assert_eq!(c.size, Some((1920, 1080)));
        let old = cfg(serde_json::json!({"loop": false}));
        assert!(!old.looped && !old.randomize);
    }

    #[test]
    fn advances_and_stops_once() {
        let c = cfg(serde_json::json!({"transition": "cut", "slide_time": 1000, "playback_mode": "once"}));
        let mut s = Slideshow::new(c, 3, 1);
        assert_eq!(s.current_index(), 0);
        s.tick(1.01);
        assert_eq!(s.current_index(), 1);
        s.tick(1.0);
        assert_eq!(s.current_index(), 2);
        s.tick(1.0);
        assert_eq!(s.current_index(), 2);
        assert_eq!(s.view().to, Some(2));
    }

    #[test]
    fn manual_next_previous_and_stop() {
        let c = cfg(serde_json::json!({"transition": "cut", "slide_mode": "mode_manual"}));
        let mut s = Slideshow::new(c, 4, 1);
        assert_eq!(s.state, state::PAUSED);
        s.tick(100.0);
        assert_eq!(s.current_index(), 0);
        s.next_slide();
        s.next_slide();
        assert_eq!(s.current_index(), 2);
        s.previous_slide();
        assert_eq!(s.current_index(), 1);
        s.previous_slide();
        s.previous_slide();
        assert_eq!(s.current_index(), 3);
        s.stop();
        assert_eq!(s.state, state::STOPPED);
        assert_eq!(s.view().to, None);
        s.play_pause(false);
        assert_eq!(s.view().to, Some(0));
    }

    #[test]
    fn pause_unpause_behavior() {
        let c = cfg(serde_json::json!({"transition": "cut", "slide_time": 1000, "playback_behavior": "pause_unpause"}));
        let mut s = Slideshow::new(c, 3, 1);
        s.deactivate();
        s.tick(5.0);
        assert_eq!(s.current_index(), 0);
        s.activate();
        s.tick(1.01);
        assert_eq!(s.current_index(), 1);
    }
}
