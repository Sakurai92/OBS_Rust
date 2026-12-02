//! OBS' frontend-tools plugin: ツール → 自動シーンスイッチャー / 出力タイマー.
//! Settings are kept where OBS keeps them, in the scene collection's
//! "modules" object ("auto-scene-switcher", "output-timer").

use std::time::{Duration, Instant};

use eframe::egui::{self, RichText, Ui};
use obsr_core::SceneCollection;
use obsr_win::OutputKind;
use serde_json::{json, Value};

use super::{dialog, App};
use crate::locale::tr;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct SwitcherCfg {
    pub switches: Vec<(String, String)>, // (window title / regex, scene)
    pub interval_ms: u64,
    pub switch_if_not_matching: bool,
    pub non_matching_scene: String,
    pub active: bool,
}

impl Default for SwitcherCfg {
    fn default() -> Self {
        Self {
            switches: Vec::new(),
            interval_ms: 300,
            switch_if_not_matching: false,
            non_matching_scene: String::new(),
            active: false,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct TimerCfg {
    pub stream: [u32; 3],
    pub record: [u32; 3],
    pub auto_stream: bool,
    pub auto_record: bool,
    pub pause_record: bool,
}

#[derive(Default)]
pub(super) struct Tools {
    pub captions_open: bool,
    captions_lang: String,
    captions_langs: Vec<(String, String)>,
    pub switcher_open: bool,
    pub timer_open: bool,
    loaded_for: Option<String>,
    pub sw: SwitcherCfg,
    pub ot: TimerCfg,
    sw_title: String,
    sw_scene: String,
    sw_sel: Option<usize>,
    sw_last: Option<Instant>,
    sw_last_title: String,
    regex_cache: Vec<(String, Option<regex::Regex>)>,
    stream_left: Option<Duration>,
    record_left: Option<Duration>,
    last_tick: Option<Instant>,
    prev_stream: bool,
    prev_record: bool,
}

fn module<'a>(c: &'a SceneCollection, key: &str) -> Option<&'a Value> {
    c.extra.get("modules").and_then(|m| m.get(key))
}

fn set_module(c: &mut SceneCollection, key: &str, v: Value) {
    let m = c
        .extra
        .entry("modules")
        .or_insert_with(|| Value::Object(Default::default()));
    if !m.is_object() {
        *m = Value::Object(Default::default());
    }
    m.as_object_mut().unwrap().insert(key.into(), v);
}

pub(super) fn load(c: &SceneCollection) -> (SwitcherCfg, TimerCfg) {
    let mut sw = SwitcherCfg::default();
    if let Some(o) = module(c, "auto-scene-switcher") {
        sw.interval_ms = o
            .get("interval")
            .and_then(|v| v.as_u64())
            .unwrap_or(300)
            .max(50);
        sw.switch_if_not_matching = o
            .get("switch_if_not_matching")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        sw.non_matching_scene = o
            .get("non_matching_scene")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .into();
        sw.active = o.get("active").and_then(|v| v.as_bool()).unwrap_or(false);
        if let Some(a) = o.get("switches").and_then(|v| v.as_array()) {
            for s in a {
                let g = |k: &str| s.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
                sw.switches.push((g("window_title"), g("scene")));
            }
        }
    }
    let mut ot = TimerCfg::default();
    if let Some(o) = module(c, "output-timer") {
        let i = |k: &str| o.get(k).and_then(|v| v.as_u64()).unwrap_or(0) as u32;
        let b = |k: &str| o.get(k).and_then(|v| v.as_bool()).unwrap_or(false);
        ot.stream = [
            i("streamTimerHours"),
            i("streamTimerMinutes"),
            i("streamTimerSeconds"),
        ];
        ot.record = [
            i("recordTimerHours"),
            i("recordTimerMinutes"),
            i("recordTimerSeconds"),
        ];
        ot.auto_stream = b("autoStartStreamTimer");
        ot.auto_record = b("autoStartRecordTimer");
        ot.pause_record = b("pauseRecordTimer");
    }
    if ot.stream == [0, 0, 0] {
        ot.stream = [0, 30, 0];
    }
    if ot.record == [0, 0, 0] {
        ot.record = [0, 30, 0];
    }
    (sw, ot)
}

fn store(c: &mut SceneCollection, sw: &SwitcherCfg, ot: &TimerCfg) {
    let switches: Vec<Value> = sw
        .switches
        .iter()
        .map(|(w, s)| json!({"window_title": w, "scene": s}))
        .collect();
    set_module(
        c,
        "auto-scene-switcher",
        json!({
            "interval": sw.interval_ms,
            "non_matching_scene": sw.non_matching_scene,
            "switch_if_not_matching": sw.switch_if_not_matching,
            "active": sw.active,
            "switches": switches,
        }),
    );
    set_module(
        c,
        "output-timer",
        json!({
            "streamTimerHours": ot.stream[0], "streamTimerMinutes": ot.stream[1],
            "streamTimerSeconds": ot.stream[2],
            "recordTimerHours": ot.record[0], "recordTimerMinutes": ot.record[1],
            "recordTimerSeconds": ot.record[2],
            "autoStartStreamTimer": ot.auto_stream, "autoStartRecordTimer": ot.auto_record,
            "pauseRecordTimer": ot.pause_record,
        }),
    );
}

fn dur(t: [u32; 3]) -> Duration {
    Duration::from_secs(t[0] as u64 * 3600 + t[1] as u64 * 60 + t[2] as u64)
}

fn fmt(d: Duration) -> String {
    let s = d.as_secs();
    format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

#[cfg(windows)]
fn foreground_title() -> String {
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowTextW};
    unsafe {
        let h = GetForegroundWindow();
        let mut buf = [0u16; 512];
        let n = GetWindowTextW(h, &mut buf);
        String::from_utf16_lossy(&buf[..n.max(0) as usize])
    }
}

/// OBS matches the exact title first, then the entry as a full regex.
pub(super) fn matches(title: &str, pat: &str, re: Option<&regex::Regex>) -> bool {
    title == pat || re.is_some_and(|r| r.is_match(title))
}

fn compile(pat: &str) -> Option<regex::Regex> {
    regex::Regex::new(&format!("^(?:{pat})$")).ok()
}

impl App {
    fn tools_sync(&mut self) {
        let c = self.engine.shared.collection.lock();
        if self.tools.loaded_for.as_deref() != Some(c.name.as_str()) {
            let (sw, ot) = load(&c);
            self.tools.loaded_for = Some(c.name.clone());
            self.tools.sw = sw;
            self.tools.ot = ot;
        }
    }

    fn tools_store(&mut self) {
        let (sw, ot) = (self.tools.sw.clone(), self.tools.ot.clone());
        self.with_coll(|c| store(c, &sw, &ot));
    }

    /// Called every frame: runs the scene switcher and the output timers.
    pub(super) fn tools_tick(&mut self) {
        self.tools_sync();
        let now = Instant::now();
        // ---- auto scene switcher
        let t = &mut self.tools;
        if t.sw.active
            && t.sw_last
                .is_none_or(|l| now - l >= Duration::from_millis(t.sw.interval_ms))
        {
            t.sw_last = Some(now);
            #[cfg(windows)]
            let title = foreground_title();
            #[cfg(not(windows))]
            let title = String::new();
            if title != t.sw_last_title {
                t.sw_last_title = title.clone();
                if t.regex_cache.len() != t.sw.switches.len()
                    || t.regex_cache
                        .iter()
                        .zip(&t.sw.switches)
                        .any(|(a, b)| a.0 != b.0)
                {
                    t.regex_cache =
                        t.sw.switches
                            .iter()
                            .map(|(w, _)| (w.clone(), compile(w)))
                            .collect();
                }
                let hit =
                    t.sw.switches
                        .iter()
                        .zip(&t.regex_cache)
                        .find(|((w, _), (_, re))| matches(&title, w, re.as_ref()))
                        .map(|((_, s), _)| s.clone());
                let target = hit.or_else(|| {
                    (t.sw.switch_if_not_matching && !t.sw.non_matching_scene.is_empty())
                        .then(|| t.sw.non_matching_scene.clone())
                });
                if let Some(scene) = target {
                    let cur = self
                        .engine
                        .shared
                        .collection
                        .lock()
                        .current_program_scene
                        .clone();
                    let exists = self.engine.shared.collection.lock().scene(&scene).is_some();
                    if exists && cur != scene {
                        self.select_scene(&scene);
                    }
                }
            }
        }
        // ---- output timer
        let elapsed = self.tools.last_tick.map(|l| now - l).unwrap_or_default();
        self.tools.last_tick = Some(now);
        let s_on = self.engine.is_active(OutputKind::Streaming);
        let r_on = self.engine.is_active(OutputKind::Recording);
        let t = &mut self.tools;
        if s_on && !t.prev_stream && t.ot.auto_stream {
            t.stream_left = Some(dur(t.ot.stream));
        }
        if r_on && !t.prev_record && t.ot.auto_record {
            t.record_left = Some(dur(t.ot.record));
        }
        if !s_on {
            t.stream_left = None;
        }
        if !r_on {
            t.record_left = None;
        }
        t.prev_stream = s_on;
        t.prev_record = r_on;
        if let Some(l) = &mut t.stream_left {
            *l = l.saturating_sub(elapsed);
            if l.is_zero() {
                t.stream_left = None;
                self.engine.stop_output(OutputKind::Streaming);
            }
        }
        let paused = self.engine.recording_paused();
        let t = &mut self.tools;
        if let Some(l) = &mut t.record_left {
            if !(paused && t.ot.pause_record) {
                *l = l.saturating_sub(elapsed);
            }
            if l.is_zero() {
                t.record_left = None;
                self.engine.stop_output(OutputKind::Recording);
            }
        }
    }

    pub(super) fn tools_menu(&mut self, ui: &mut Ui) {
        if ui.button(tr("SceneSwitcher")).clicked() {
            self.tools.switcher_open = true;
            ui.close();
        }
        if ui.button(tr("Captions")).clicked() {
            self.tools.captions_open = true;
            ui.close();
        }
        if ui.button(tr("OutputTimer")).clicked() {
            self.tools.timer_open = true;
            ui.close();
        }
        if ui.button(tr("Scripts")).clicked() {
            self.scripts_open = true;
            ui.close();
        }
    }

    pub(super) fn tools_dialogs(&mut self, ctx: &egui::Context) {
        if self.tools.switcher_open {
            self.switcher_dialog(ctx);
        }
        if self.tools.timer_open {
            self.timer_dialog(ctx);
        }
        if self.tools.captions_open {
            self.captions_dialog(ctx);
        }
    }

    /// 字幕 (実験的): Windows speech recognition → CEA-608 in the stream.
    fn captions_dialog(&mut self, ctx: &egui::Context) {
        #[cfg(windows)]
        {
            if self.tools.captions_langs.is_empty() {
                self.tools.captions_langs = obsr_win::captions::Captions::languages();
            }
            let running = obsr_win::captions::global().lock().unwrap().is_some();
            let mut toggle = false;
            let mut opened = std::mem::take(&mut self.opened_dialogs);
            let t = &mut self.tools;
            let last = obsr_win::captions::last_text().lock().unwrap().clone();
            let (closed, _, _) = dialog(
                ctx,
                "captions",
                tr("Captions"),
                [560.0, 300.0],
                &mut opened,
                false,
                |ui| {
                    ui.horizontal(|ui| {
                        ui.label(tr("Captions.AudioSource"));
                        ui.label("既定のマイク（Windows の音声認識）");
                    });
                    ui.horizontal(|ui| {
                        ui.label("言語");
                        let cur = t
                            .captions_langs
                            .iter()
                            .find(|l| l.0 == t.captions_lang)
                            .map(|l| l.1.clone())
                            .unwrap_or_else(|| "システムの言語".into());
                        ui.add_enabled_ui(!running, |ui| {
                            egui::ComboBox::from_id_salt("cc-lang")
                                .selected_text(cur)
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(
                                        &mut t.captions_lang,
                                        String::new(),
                                        "システムの言語",
                                    );
                                    for (tag, name) in &t.captions_langs {
                                        ui.selectable_value(
                                            &mut t.captions_lang,
                                            tag.clone(),
                                            name,
                                        );
                                    }
                                });
                        });
                    });
                    ui.add_space(6.0);
                    if ui
                        .button(if running { tr("Stop") } else { tr("Start") })
                        .clicked()
                    {
                        toggle = true;
                    }
                    ui.add_space(6.0);
                    ui.label(RichText::new(&last).strong());
                    ui.add_space(6.0);
                    ui.label(
                    RichText::new("配信（NVENC H.264）に CEA-608 字幕として埋め込みます。CEA-608 は英数字のみ対応のため、日本語は送られません（OBS と同じ制限）。")
                        .color(crate::theme::TEXT_MUTED()),
                );
                },
            );
            self.opened_dialogs = opened;
            if toggle {
                let mut g = obsr_win::captions::global().lock().unwrap();
                if g.is_some() {
                    *g = None;
                } else {
                    match obsr_win::captions::Captions::start(&self.tools.captions_lang) {
                        Ok(c) => *g = Some(c),
                        Err(e) => {
                            drop(g);
                            self.msg(format!("{}: {e}", tr("Captions.Error.GenericFail")));
                        }
                    }
                }
            }
            if closed {
                self.tools.captions_open = false;
            }
        }
        #[cfg(not(windows))]
        {
            let _ = ctx;
            self.tools.captions_open = false;
        }
    }

    fn switcher_dialog(&mut self, ctx: &egui::Context) {
        let scenes = self.engine.shared.collection.lock().scene_order.clone();
        let before = self.tools.sw.clone();
        let mut opened = std::mem::take(&mut self.opened_dialogs);
        #[cfg(windows)]
        let windows: Vec<String> = obsr_win::capture::windows()
            .into_iter()
            .map(|w| w.title)
            .filter(|t| !t.is_empty())
            .collect();
        #[cfg(not(windows))]
        let windows: Vec<String> = Vec::new();
        let t = &mut self.tools;
        let (closed, _, _) = dialog(
            ctx,
            "scene-switcher",
            tr("SceneSwitcher"),
            [640.0, 480.0],
            &mut opened,
            false,
            |ui| {
                ui.horizontal(|ui| {
                    egui::ComboBox::from_id_salt("sw-win")
                        .width(300.0)
                        .selected_text(&t.sw_title)
                        .show_ui(ui, |ui| {
                            for w in &windows {
                                if ui.selectable_label(&t.sw_title == w, w).clicked() {
                                    t.sw_title = w.clone();
                                }
                            }
                        });
                    egui::ComboBox::from_id_salt("sw-scene")
                        .width(180.0)
                        .selected_text(&t.sw_scene)
                        .show_ui(ui, |ui| {
                            for s in &scenes {
                                ui.selectable_value(&mut t.sw_scene, s.clone(), s);
                            }
                        });
                });
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut t.sw_title)
                            .desired_width(300.0)
                            .hint_text("ウィンドウタイトル（正規表現可）"),
                    );
                    if ui.button("+").clicked() && !t.sw_title.is_empty() && !t.sw_scene.is_empty()
                    {
                        if compile(&t.sw_title).is_none() && !windows.contains(&t.sw_title) {
                            // OBS: InvalidRegex
                            t.sw_title.clear();
                        } else if let Some(e) = t.sw.switches.iter_mut().find(|e| e.0 == t.sw_title)
                        {
                            e.1 = t.sw_scene.clone();
                        } else {
                            t.sw.switches.push((t.sw_title.clone(), t.sw_scene.clone()));
                        }
                    }
                    if ui.button("-").clicked() {
                        if let Some(i) = t.sw_sel.take().filter(|i| *i < t.sw.switches.len()) {
                            t.sw.switches.remove(i);
                        }
                    }
                });
                egui::Frame::new()
                    .fill(crate::theme::BG_BASE())
                    .inner_margin(4)
                    .show(ui, |ui| {
                        ui.set_min_size(egui::vec2(ui.available_width(), 200.0));
                        for (i, (w, s)) in t.sw.switches.iter().enumerate() {
                            if ui
                                .selectable_label(t.sw_sel == Some(i), format!("[{s}]: {w}"))
                                .clicked()
                            {
                                t.sw_sel = Some(i);
                                t.sw_title = w.clone();
                                t.sw_scene = s.clone();
                            }
                        }
                    });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label(tr("SceneSwitcher.OnNoMatch"));
                    ui.radio_value(
                        &mut t.sw.switch_if_not_matching,
                        false,
                        tr("SceneSwitcher.OnNoMatch.DontSwitch"),
                    );
                    ui.radio_value(
                        &mut t.sw.switch_if_not_matching,
                        true,
                        tr("SceneSwitcher.OnNoMatch.SwitchTo"),
                    );
                    ui.add_enabled_ui(t.sw.switch_if_not_matching, |ui| {
                        egui::ComboBox::from_id_salt("sw-nomatch")
                            .width(160.0)
                            .selected_text(&t.sw.non_matching_scene)
                            .show_ui(ui, |ui| {
                                for s in &scenes {
                                    ui.selectable_value(&mut t.sw.non_matching_scene, s.clone(), s);
                                }
                            });
                    });
                });
                ui.horizontal(|ui| {
                    ui.label(tr("SceneSwitcher.CheckInterval"));
                    ui.add(
                        egui::DragValue::new(&mut t.sw.interval_ms)
                            .range(50..=20000)
                            .suffix(" ms"),
                    );
                });
                ui.horizontal(|ui| {
                    ui.label(tr("SceneSwitcher.ActiveOrNotActive"));
                    if t.sw.active {
                        ui.label(RichText::new(tr("Active")).color(crate::theme::GREEN2));
                    } else {
                        ui.label(RichText::new(tr("Inactive")).color(crate::theme::RED2));
                    }
                    let label = if t.sw.active { tr("Stop") } else { tr("Start") };
                    if ui.button(label).clicked() {
                        t.sw.active = !t.sw.active;
                        t.sw_last_title.clear();
                    }
                });
            },
        );
        self.opened_dialogs = opened;
        if closed {
            self.tools.switcher_open = false;
        }
        if self.tools.sw != before {
            self.tools_store();
        }
    }

    fn timer_dialog(&mut self, ctx: &egui::Context) {
        let before = self.tools.ot.clone();
        let s_on = self.engine.is_active(OutputKind::Streaming);
        let r_on = self.engine.is_active(OutputKind::Recording);
        let mut start: Option<OutputKind> = None;
        let mut opened = std::mem::take(&mut self.opened_dialogs);
        let t = &mut self.tools;
        let (closed, _, _) = dialog(
            ctx,
            "output-timer",
            tr("OutputTimer"),
            [520.0, 260.0],
            &mut opened,
            false,
            |ui| {
                let row = |ui: &mut Ui,
                           label: &str,
                           v: &mut [u32; 3],
                           left: Option<Duration>,
                           on: bool,
                           kind: OutputKind,
                           start: &mut Option<OutputKind>,
                           stopping: &str| {
                    ui.horizontal(|ui| {
                        ui.label(label);
                        ui.add(egui::DragValue::new(&mut v[0]).range(0..=23).suffix("h"));
                        ui.add(egui::DragValue::new(&mut v[1]).range(0..=59).suffix("m"));
                        ui.add(egui::DragValue::new(&mut v[2]).range(0..=59).suffix("s"));
                        let running = left.is_some();
                        if ui
                            .button(if running { tr("Stop") } else { tr("Start") })
                            .clicked()
                        {
                            *start = Some(kind);
                        }
                        let _ = on;
                    });
                    if let Some(l) = left {
                        ui.label(format!("{stopping} {}", fmt(l)));
                    }
                };
                row(
                    ui,
                    tr("OutputTimer.Stream"),
                    &mut t.ot.stream,
                    t.stream_left,
                    s_on,
                    OutputKind::Streaming,
                    &mut start,
                    tr("OutputTimer.Stream.StoppingIn"),
                );
                row(
                    ui,
                    tr("OutputTimer.Record"),
                    &mut t.ot.record,
                    t.record_left,
                    r_on,
                    OutputKind::Recording,
                    &mut start,
                    tr("OutputTimer.Record.StoppingIn"),
                );
                ui.add_space(6.0);
                ui.checkbox(
                    &mut t.ot.auto_stream,
                    tr("OutputTimer.Stream.EnableEverytime"),
                );
                ui.checkbox(
                    &mut t.ot.auto_record,
                    tr("OutputTimer.Record.EnableEverytime"),
                );
                ui.checkbox(&mut t.ot.pause_record, tr("OutputTimer.Record.PauseTimer"));
            },
        );
        self.opened_dialogs = opened;
        if closed {
            self.tools.timer_open = false;
        }
        if let Some(kind) = start {
            let stream = kind == OutputKind::Streaming;
            let (left, on, d) = if stream {
                (
                    self.tools.stream_left.is_some(),
                    s_on,
                    dur(self.tools.ot.stream),
                )
            } else {
                (
                    self.tools.record_left.is_some(),
                    r_on,
                    dur(self.tools.ot.record),
                )
            };
            if left {
                // stop the timer (and the output, like OBS' "停止")
                self.engine.stop_output(kind);
            } else if !d.is_zero() {
                // OBS starts the output when it isn't running yet
                let ok = on
                    || self
                        .engine
                        .start_output(kind)
                        .map_err(|e| self.msg(e))
                        .is_ok();
                if ok {
                    if stream {
                        self.tools.prev_stream = true;
                        self.tools.stream_left = Some(d);
                    } else {
                        self.tools.prev_record = true;
                        self.tools.record_left = Some(d);
                    }
                }
            }
        }
        if self.tools.ot != before {
            self.tools_store();
        }
    }

    /// Remaining time of a running output timer (for the status bar).
    #[allow(dead_code)]
    pub(super) fn timer_left(&self, stream: bool) -> Option<String> {
        if stream {
            self.tools.stream_left
        } else {
            self.tools.record_left
        }
        .map(fmt)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switcher_config_roundtrip_and_match() {
        let mut c = SceneCollection::default();
        let sw = SwitcherCfg {
            switches: vec![("Game.*".into(), "Gameplay".into())],
            interval_ms: 500,
            switch_if_not_matching: true,
            non_matching_scene: "Desktop".into(),
            active: true,
        };
        let ot = TimerCfg {
            stream: [1, 2, 3],
            record: [0, 5, 0],
            auto_stream: true,
            auto_record: false,
            pause_record: true,
        };
        store(&mut c, &sw, &ot);
        let (sw2, ot2) = load(&c);
        assert_eq!(sw, sw2);
        assert_eq!(ot, ot2);
        let re = compile("Game.*");
        assert!(matches("Game - Level 1", "Game.*", re.as_ref()));
        assert!(!matches("My Game", "Game.*", re.as_ref()));
        assert!(matches("a(b", "a(b", compile("a(b").as_ref()));
    }
}
