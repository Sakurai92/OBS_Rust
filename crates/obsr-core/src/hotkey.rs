//! Hotkeys: port of the data model of libobs/obs-hotkey.c plus the
//! push-to-talk / push-to-mute logic from obs-source.c.
//!
//! Bindings use OBS' saved JSON format, e.g.
//! `{"key": "OBS_KEY_F1", "shift": true, "control": false, "alt": false, "command": false}`,
//! so hotkeys stored in scene collections (`"hotkeys"` of each source) and in
//! basic.ini `[Hotkeys]` load unchanged. Key polling is platform specific
//! (obsr-win maps `OBS_KEY_*` names to virtual keys).

use serde_json::{json, Map, Value};
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq, Eq, Hash, Default)]
pub struct KeyCombo {
    /// OBS key name, e.g. "OBS_KEY_F1", "OBS_KEY_A", "OBS_KEY_MOUSE4".
    pub key: String,
    pub shift: bool,
    pub control: bool,
    pub alt: bool,
    pub command: bool,
}

impl KeyCombo {
    pub fn from_json(v: &Value) -> Option<Self> {
        let key = v.get("key")?.as_str()?.to_string();
        if key.is_empty() || key == "OBS_KEY_NONE" {
            return None;
        }
        let b = |k: &str| v.get(k).and_then(|x| x.as_bool()).unwrap_or(false);
        Some(Self {
            key,
            shift: b("shift"),
            control: b("control"),
            alt: b("alt"),
            command: b("command"),
        })
    }
    pub fn to_json(&self) -> Value {
        let mut m = Map::new();
        m.insert("key".into(), json!(self.key));
        for (k, v) in [
            ("shift", self.shift),
            ("control", self.control),
            ("alt", self.alt),
            ("command", self.command),
        ] {
            if v {
                m.insert(k.into(), json!(true));
            }
        }
        Value::Object(m)
    }
    /// Human readable, like the OBS settings page ("Ctrl + Shift + F1").
    pub fn label(&self) -> String {
        let mut parts = Vec::new();
        if self.control {
            parts.push("Ctrl".to_string());
        }
        if self.alt {
            parts.push("Alt".to_string());
        }
        if self.shift {
            parts.push("Shift".to_string());
        }
        if self.command {
            parts.push("Win".to_string());
        }
        parts.push(self.key.trim_start_matches("OBS_KEY_").to_string());
        parts.join(" + ")
    }
}

/// Parse the array of bindings OBS saves for one hotkey name.
pub fn parse_bindings(v: Option<&Value>) -> Vec<KeyCombo> {
    v.and_then(|x| x.as_array())
        .map(|a| a.iter().filter_map(KeyCombo::from_json).collect())
        .unwrap_or_default()
}

pub fn bindings_json(b: &[KeyCombo]) -> Value {
    Value::Array(b.iter().map(|k| k.to_json()).collect())
}

/// Current keyboard state as seen by the platform poller.
pub trait KeyState {
    fn is_down(&self, obs_key: &str) -> bool;
    fn shift(&self) -> bool;
    fn control(&self) -> bool;
    fn alt(&self) -> bool;
    fn command(&self) -> bool;
}

/// Which hotkey was pressed or released this poll.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HotkeyEvent {
    /// Registered action id, e.g. "OBSBasic.StartRecording" or
    /// "source:Mic/Aux:libobs.push-to-talk".
    pub action: String,
    pub pressed: bool,
}

/// Registry of actions and their bindings with edge detection
/// (obs_hotkey_t / obs_hotkey_binding_t and query_hotkey()).
#[derive(Default, Debug)]
pub struct HotkeyManager {
    bindings: Vec<(String, KeyCombo, bool)>,
    /// OBS option "Disable hotkeys when main window is not focused" etc.
    pub enabled: bool,
}

impl HotkeyManager {
    pub fn new() -> Self {
        Self {
            bindings: Vec::new(),
            enabled: true,
        }
    }
    pub fn clear(&mut self) {
        self.bindings.clear();
    }
    /// Replace the bindings of an action, keeping the pressed state of
    /// unchanged combos so a held key does not re-trigger.
    pub fn set(&mut self, action: &str, combos: &[KeyCombo]) {
        let old: HashMap<KeyCombo, bool> = self
            .bindings
            .iter()
            .filter(|(a, _, _)| a == action)
            .map(|(_, k, p)| (k.clone(), *p))
            .collect();
        self.bindings.retain(|(a, _, _)| a != action);
        for c in combos {
            let p = old.get(c).copied().unwrap_or(false);
            self.bindings.push((action.to_string(), c.clone(), p));
        }
    }
    pub fn get(&self, action: &str) -> Vec<KeyCombo> {
        self.bindings
            .iter()
            .filter(|(a, _, _)| a == action)
            .map(|(_, k, _)| k.clone())
            .collect()
    }
    pub fn actions(&self) -> Vec<String> {
        self.union_state().into_iter().map(|(a, _)| a).collect()
    }

    /// Poll the keyboard and return press/release edges. Like libobs, the
    /// modifier set must match exactly at press time, and releasing the main
    /// key (or a modifier) releases the hotkey.
    pub fn poll(&mut self, ks: &dyn KeyState) -> Vec<HotkeyEvent> {
        let before = self.union_state();
        for (_, combo, pressed) in &mut self.bindings {
            let key_down = ks.is_down(&combo.key);
            *pressed = if *pressed {
                key_down
                    && (!combo.shift || ks.shift())
                    && (!combo.control || ks.control())
                    && (!combo.alt || ks.alt())
                    && (!combo.command || ks.command())
            } else {
                self.enabled
                    && key_down
                    && ks.shift() == combo.shift
                    && ks.control() == combo.control
                    && ks.alt() == combo.alt
                    && ks.command() == combo.command
            };
        }
        // an action bound to several combos fires once per edge of the union
        let after = self.union_state();
        after
            .into_iter()
            .filter(|(a, p)| before.iter().find(|(b, _)| b == a).map(|(_, q)| q) != Some(p))
            .map(|(action, pressed)| HotkeyEvent { action, pressed })
            .collect()
    }

    fn union_state(&self) -> Vec<(String, bool)> {
        let mut v: Vec<(String, bool)> = Vec::new();
        for (a, _, p) in &self.bindings {
            match v.iter_mut().find(|(b, _)| b == a) {
                Some(e) => e.1 |= *p,
                None => v.push((a.clone(), *p)),
            }
        }
        v
    }
}

/// Push-to-mute / push-to-talk state of one audio source
/// (source->push_to_mute_*, source->push_to_talk_* in obs-source.c).
#[derive(Clone, Debug, Default)]
pub struct PushToState {
    pub ptm_enabled: bool,
    pub ptm_delay_ns: u64,
    pub ptt_enabled: bool,
    pub ptt_delay_ns: u64,
    ptm_pressed: bool,
    ptm_stop: u64,
    ptt_pressed: bool,
    ptt_stop: u64,
}

impl PushToState {
    /// Load the source fields OBS saves ("push-to-mute", "push-to-mute-delay", ...).
    pub fn from_source_json(extra: &Map<String, Value>) -> Self {
        let b = |k: &str| extra.get(k).and_then(|v| v.as_bool()).unwrap_or(false);
        let ms = |k: &str| extra.get(k).and_then(|v| v.as_u64()).unwrap_or(0) * 1_000_000;
        Self {
            ptm_enabled: b("push-to-mute"),
            ptm_delay_ns: ms("push-to-mute-delay"),
            ptt_enabled: b("push-to-talk"),
            ptt_delay_ns: ms("push-to-talk-delay"),
            ..Default::default()
        }
    }
    pub fn configure(&mut self, other: &PushToState) {
        self.ptm_enabled = other.ptm_enabled;
        self.ptm_delay_ns = other.ptm_delay_ns;
        self.ptt_enabled = other.ptt_enabled;
        self.ptt_delay_ns = other.ptt_delay_ns;
    }
    pub fn set_push_to_mute_pressed(&mut self, pressed: bool, now: u64) {
        if self.ptm_pressed && !pressed {
            self.ptm_stop = now + self.ptm_delay_ns;
        }
        self.ptm_pressed = pressed;
    }
    pub fn set_push_to_talk_pressed(&mut self, pressed: bool, now: u64) {
        if self.ptt_pressed && !pressed {
            self.ptt_stop = now + self.ptt_delay_ns;
        }
        self.ptt_pressed = pressed;
    }
    /// Should audio at `now` be silenced?
    pub fn muted(&self, now: u64) -> bool {
        let ptm = self.ptm_enabled && (self.ptm_pressed || now < self.ptm_stop);
        let ptt = self.ptt_enabled && !(self.ptt_pressed || now < self.ptt_stop);
        ptm || ptt
    }
}

/// Frontend hotkey names used by OBS (window-basic-main.cpp), in the order
/// shown in Settings > Hotkeys.
pub const FRONTEND_HOTKEYS: &[(&str, &str)] = &[
    ("OBSBasic.StartStreaming", "配信開始"),
    ("OBSBasic.StopStreaming", "配信終了"),
    ("OBSBasic.ForceStopStreaming", "配信停止 (遅延破棄)"),
    ("OBSBasic.StartRecording", "録画開始"),
    ("OBSBasic.StopRecording", "録画終了"),
    ("OBSBasic.PauseRecording", "録画一時停止"),
    ("OBSBasic.UnpauseRecording", "録画再開"),
    ("OBSBasic.SplitFile", "録画ファイルの分割"),
    ("OBSBasic.StartReplayBuffer", "リプレイバッファ開始"),
    ("OBSBasic.StopReplayBuffer", "リプレイバッファ停止"),
    ("OBSBasic.SaveReplayBuffer", "リプレイを保存"),
    ("OBSBasic.StartVirtualCam", "仮想カメラ開始"),
    ("OBSBasic.StopVirtualCam", "仮想カメラ停止"),
    ("OBSBasic.EnablePreview", "プレビュー有効化"),
    ("OBSBasic.DisablePreview", "プレビュー無効化"),
    ("OBSBasic.ShowContextBar", "ソース ツールバーを表示"),
    ("OBSBasic.HideContextBar", "ソース ツールバーを非表示"),
    ("OBSBasic.EnablePreviewProgram", "スタジオモードを有効化"),
    ("OBSBasic.DisablePreviewProgram", "スタジオモードを無効化"),
    ("OBSBasic.AddChapterMarker", "チャプターマーカーを追加 (Hybrid MP4/MOV のみ)"),
    ("OBSBasic.Transition", "トランジション"),
    ("OBSBasic.ResetStats", "統計をリセット"),
    ("OBSBasic.Screenshot", "出力をスクリーンショット"),
    (
        "OBSBasic.SelectedSourceScreenshot",
        "選択したソースをスクリーンショット",
    ),
];

/// Per-source hotkey names (libobs).
pub const SOURCE_HOTKEYS_AUDIO: &[(&str, &str)] = &[
    ("libobs.mute", "ミュート"),
    ("libobs.unmute", "ミュート解除"),
    ("libobs.monitor-on", "モニタリングを有効化"),
    ("libobs.monitor-off", "モニタリングを無効化"),
    ("libobs.push-to-mute", "プッシュツーミュート"),
    ("libobs.push-to-talk", "プッシュツートーク"),
];
/// game_capture hotkey mode (obs_hotkey_pair "hotkey_start" / "hotkey_stop").
pub const SOURCE_HOTKEYS_GAME: &[(&str, &str)] = &[
    ("hotkey_start", "前面のウィンドウをキャプチャ"),
    ("hotkey_stop", "キャプチャを無効化"),
];
/// Media sources (obs-ffmpeg media hotkeys).
pub const SOURCE_HOTKEYS_MEDIA: &[(&str, &str)] = &[
    ("MediaSource.Restart", "再起動"),
    ("MediaSource.Play", "再生"),
    ("MediaSource.Pause", "一時停止"),
    ("MediaSource.Stop", "停止"),
];
/// image slide show (obs-slideshow-mk2.c)
pub const SOURCE_HOTKEYS_SLIDESHOW: &[(&str, &str)] = &[
    ("SlideShow.PlayPause", "再生/一時停止"),
    ("SlideShow.Restart", "再開"),
    ("SlideShow.Stop", "停止"),
    ("SlideShow.NextSlide", "次のスライド"),
    ("SlideShow.PreviousSlide", "前のスライド"),
];
pub const SCENE_HOTKEYS: &[(&str, &str)] = &[("OBSBasic.SelectScene", "シーンに切り替え")];

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[derive(Default)]
    struct Ks {
        down: HashSet<String>,
        shift: bool,
        ctrl: bool,
    }
    impl KeyState for Ks {
        fn is_down(&self, k: &str) -> bool {
            self.down.contains(k)
        }
        fn shift(&self) -> bool {
            self.shift
        }
        fn control(&self) -> bool {
            self.ctrl
        }
        fn alt(&self) -> bool {
            false
        }
        fn command(&self) -> bool {
            false
        }
    }

    #[test]
    fn json_roundtrip() {
        let v = json!({"key": "OBS_KEY_F1", "shift": true});
        let k = KeyCombo::from_json(&v).unwrap();
        assert_eq!(k.to_json(), v);
        assert_eq!(k.label(), "Shift + F1");
    }

    #[test]
    fn edges_and_modifiers() {
        let mut m = HotkeyManager::new();
        m.set(
            "rec",
            &[KeyCombo {
                key: "OBS_KEY_F9".into(),
                control: true,
                ..Default::default()
            }],
        );
        let mut ks = Ks::default();
        ks.down.insert("OBS_KEY_F9".into());
        assert!(m.poll(&ks).is_empty(), "ctrl missing");
        ks.ctrl = true;
        // modifier pressed after key: libobs requires the combo to be newly matched
        let e = m.poll(&ks);
        assert_eq!(
            e,
            vec![HotkeyEvent {
                action: "rec".into(),
                pressed: true
            }]
        );
        assert!(m.poll(&ks).is_empty());
        ks.down.clear();
        assert_eq!(m.poll(&ks)[0].pressed, false);
    }

    #[test]
    fn push_to_talk_delay() {
        let mut p = PushToState {
            ptt_enabled: true,
            ptt_delay_ns: 100,
            ..Default::default()
        };
        assert!(p.muted(0));
        p.set_push_to_talk_pressed(true, 10);
        assert!(!p.muted(20));
        p.set_push_to_talk_pressed(false, 30);
        assert!(!p.muted(120));
        assert!(p.muted(131));
    }

    #[test]
    fn push_to_mute() {
        let mut p = PushToState {
            ptm_enabled: true,
            ..Default::default()
        };
        assert!(!p.muted(0));
        p.set_push_to_mute_pressed(true, 0);
        assert!(p.muted(1));
        p.set_push_to_mute_pressed(false, 2);
        assert!(!p.muted(3));
    }
}
