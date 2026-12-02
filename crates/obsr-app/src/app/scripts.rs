//! ツール → スクリプト: OBS-compatible Lua scripts (obsr-script).
//! The loaded scripts and their settings are stored like OBS does, in the
//! scene collection's modules["scripts-tool"] array.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Instant;

use eframe::egui::{self, RichText, Ui};
use obsr_core::SceneCollection;
use obsr_script::{AnyScript, Host, Output, PropKind};
use obsr_win::OutputKind;
use serde_json::{json, Map, Value};

use super::{dialog, source_any_mut, App};
use crate::locale::tr;

#[derive(Default, Clone, Copy, PartialEq)]
struct Status {
    stream: bool,
    record: bool,
    replay: bool,
    vcam: bool,
    paused: bool,
    studio: bool,
}

enum Cmd {
    Program(String),
    Preview(String),
    Studio(bool),
    Output(Output, bool),
    Pause(bool),
    SaveReplay,
}

struct AppHost {
    shared: Arc<obsr_win::engine::Shared>,
    status: RefCell<Status>,
    cmds: RefCell<Vec<Cmd>>,
    log: RefCell<Vec<String>>,
}

impl AppHost {
    fn coll(&self) -> parking_lot::MutexGuard<'_, SceneCollection> {
        self.shared.collection.lock()
    }
}

impl Host for AppHost {
    fn log(&self, level: i64, script: &str, msg: &str) {
        let lv = match level {
            l if l <= obsr_script::LOG_ERROR => "error",
            l if l <= obsr_script::LOG_WARNING => "warning",
            l if l <= obsr_script::LOG_INFO => "info",
            _ => "debug",
        };
        log::info!("[Lua: {script}] {msg}");
        let mut l = self.log.borrow_mut();
        l.push(format!("[{script}] {lv}: {msg}"));
        if l.len() > 1000 {
            l.drain(..200);
        }
    }
    fn scene_names(&self) -> Vec<String> {
        self.coll().scene_order.clone()
    }
    fn current_scene(&self) -> String {
        self.coll().current_program_scene.clone()
    }
    fn set_current_scene(&self, name: &str) {
        self.cmds.borrow_mut().push(Cmd::Program(name.into()));
    }
    fn preview_scene(&self) -> String {
        self.coll().current_scene.clone()
    }
    fn set_preview_scene(&self, name: &str) {
        self.cmds.borrow_mut().push(Cmd::Preview(name.into()));
    }
    fn studio_mode(&self) -> bool {
        self.status.borrow().studio
    }
    fn set_studio_mode(&self, on: bool) {
        self.cmds.borrow_mut().push(Cmd::Studio(on));
    }
    fn sources(&self) -> Vec<(String, String)> {
        let c = self.coll();
        c.sources
            .iter()
            .chain(c.global_audio.iter().map(|g| &g.1))
            .map(|s| (s.name.clone(), s.id.clone()))
            .collect()
    }
    fn source_id(&self, name: &str) -> Option<String> {
        let c = self.coll();
        if c.scene(name).is_some() {
            return Some("scene".into());
        }
        c.sources
            .iter()
            .chain(c.global_audio.iter().map(|g| &g.1))
            .find(|s| s.name == name)
            .map(|s| s.id.clone())
    }
    fn source_settings(&self, name: &str) -> Value {
        let c = self.coll();
        c.sources
            .iter()
            .chain(c.global_audio.iter().map(|g| &g.1))
            .find(|s| s.name == name)
            .map(|s| Value::Object(s.settings.clone()))
            .unwrap_or(Value::Object(Map::new()))
    }
    fn update_source(&self, name: &str, settings: &Map<String, Value>) {
        let mut c = self.coll();
        if let Some(s) = source_any_mut(&mut c, name) {
            for (k, v) in settings {
                s.settings.insert(k.clone(), v.clone());
            }
        }
        self.shared.dirty.store(true, Ordering::Relaxed);
    }
    fn source_muted(&self, name: &str) -> bool {
        let mut c = self.coll();
        source_any_mut(&mut c, name)
            .map(|s| s.muted)
            .unwrap_or(false)
    }
    fn set_source_muted(&self, name: &str, muted: bool) {
        let mut c = self.coll();
        if let Some(s) = source_any_mut(&mut c, name) {
            s.muted = muted;
        }
        self.shared.dirty.store(true, Ordering::Relaxed);
    }
    fn source_volume(&self, name: &str) -> f64 {
        let mut c = self.coll();
        source_any_mut(&mut c, name)
            .map(|s| s.volume as f64)
            .unwrap_or(1.0)
    }
    fn set_source_volume(&self, name: &str, vol: f64) {
        let mut c = self.coll();
        if let Some(s) = source_any_mut(&mut c, name) {
            s.volume = vol.max(0.0) as f32;
        }
        self.shared.dirty.store(true, Ordering::Relaxed);
    }
    fn scene_items(&self, scene: &str) -> Vec<(i64, String, bool)> {
        self.coll()
            .scene(scene)
            .map(|s| {
                s.items
                    .iter()
                    .map(|i| (i.id, i.source.clone(), i.visible))
                    .collect()
            })
            .unwrap_or_default()
    }
    fn set_item_visible(&self, scene: &str, id: i64, visible: bool) {
        let mut c = self.coll();
        if let Some(i) = c
            .scene_mut(scene)
            .and_then(|s| s.items.iter_mut().find(|i| i.id == id))
        {
            i.visible = visible;
        }
        self.shared.dirty.store(true, Ordering::Relaxed);
    }
    fn output_active(&self, o: Output) -> bool {
        let s = self.status.borrow();
        match o {
            Output::Streaming => s.stream,
            Output::Recording => s.record,
            Output::ReplayBuffer => s.replay,
            Output::VirtualCam => s.vcam,
        }
    }
    fn output_control(&self, o: Output, start: bool) {
        self.cmds.borrow_mut().push(Cmd::Output(o, start));
    }
    fn recording_paused(&self) -> bool {
        self.status.borrow().paused
    }
    fn set_recording_paused(&self, pause: bool) {
        self.cmds.borrow_mut().push(Cmd::Pause(pause));
    }
    fn save_replay(&self) {
        self.cmds.borrow_mut().push(Cmd::SaveReplay);
    }
}

pub(super) struct Scripts {
    host: Option<Rc<AppHost>>,
    list: Vec<AnyScript>,
    loaded_for: Option<String>,
    sel: Option<usize>,
    prev: Status,
    prev_scene: String,
    prev_preview: String,
    last: Option<Instant>,
    show_log: bool,
    started: bool,
}

impl Default for Scripts {
    fn default() -> Self {
        Self {
            host: None,
            list: Vec::new(),
            loaded_for: None,
            sel: None,
            prev: Status::default(),
            prev_scene: String::new(),
            prev_preview: String::new(),
            last: None,
            show_log: false,
            started: false,
        }
    }
}

fn saved_scripts(c: &SceneCollection) -> Vec<(PathBuf, Map<String, Value>)> {
    if crate::app::safe_mode() {
        return Vec::new();
    }
    c.extra
        .get("modules")
        .and_then(|m| m.get("scripts-tool"))
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|s| {
                    let p = s.get("path")?.as_str()?;
                    let set = s
                        .get("settings")
                        .and_then(|v| v.as_object())
                        .cloned()
                        .unwrap_or_default();
                    Some((PathBuf::from(p), set))
                })
                .collect()
        })
        .unwrap_or_default()
}

impl Scripts {
    pub(super) fn is_empty(&self) -> bool {
        self.list.is_empty()
    }
}

impl App {
    pub(super) fn store_scripts_now(&mut self) {
        if crate::app::safe_mode() {
            // scripts were not loaded: keep the saved list untouched
            return;
        }
        self.store_scripts();
    }

    fn script_host(&mut self) -> Rc<AppHost> {
        self.scripts
            .host
            .get_or_insert_with(|| {
                Rc::new(AppHost {
                    shared: self.engine.shared.clone(),
                    status: RefCell::default(),
                    cmds: RefCell::default(),
                    log: RefCell::default(),
                })
            })
            .clone()
    }

    fn load_script(&mut self, path: PathBuf, settings: Map<String, Value>) {
        let host = self.script_host();
        let py = self.general.python_path.clone();
        let s = AnyScript::load(&path, settings, host, &py);
        self.scripts.list.push(s);
    }

    fn store_scripts(&mut self) {
        let arr: Vec<Value> = self
            .scripts
            .list
            .iter_mut()
            .map(|s| json!({"path": s.path().to_string_lossy().replace('\\', "/"), "settings": Value::Object(s.save())}))
            .collect();
        self.with_coll(|c| {
            let m = c
                .extra
                .entry("modules")
                .or_insert_with(|| Value::Object(Default::default()));
            if let Some(o) = m.as_object_mut() {
                o.insert("scripts-tool".into(), Value::Array(arr));
            }
        });
    }

    pub(super) fn unload_scripts(&mut self) {
        for s in &mut self.scripts.list {
            s.fire(obsr_script::event_id("SCRIPTING_SHUTDOWN").unwrap_or(36));
            s.unload();
        }
        self.scripts.list.clear();
    }

    /// Every frame: (re)load the collection's scripts, update the status the
    /// scripts see, run ticks/timers, fire frontend events, apply commands.
    pub(super) fn scripts_tick(&mut self) {
        let name = self.engine.shared.collection.lock().name.clone();
        if self.scripts.loaded_for.as_deref() != Some(name.as_str()) {
            if self.scripts.loaded_for.is_some() {
                self.unload_scripts();
            }
            self.scripts.loaded_for = Some(name);
            let saved = saved_scripts(&self.engine.shared.collection.lock());
            for (p, s) in saved {
                self.load_script(p, s);
            }
        }
        if self.scripts.list.is_empty() {
            self.scripts.last = None;
            return;
        }
        let host = self.script_host();
        let st = Status {
            stream: self.engine.is_active(OutputKind::Streaming),
            record: self.engine.is_active(OutputKind::Recording),
            replay: self.engine.is_active(OutputKind::ReplayBuffer),
            vcam: self.engine.virtualcam_active(),
            paused: self.engine.recording_paused(),
            studio: self.studio(),
        };
        *host.status.borrow_mut() = st;
        let (scene, preview) = {
            let c = self.engine.shared.collection.lock();
            (c.current_program_scene.clone(), c.current_scene.clone())
        };
        // frontend events from state changes
        let mut ev: Vec<&str> = Vec::new();
        let p = self.scripts.prev;
        let edge = |ev: &mut Vec<&str>, a: bool, b: bool, on: &'static str, off: &'static str| {
            if a != b {
                ev.push(if b { on } else { off });
            }
        };
        if self.scripts.started {
            edge(
                &mut ev,
                p.stream,
                st.stream,
                "STREAMING_STARTED",
                "STREAMING_STOPPED",
            );
            edge(
                &mut ev,
                p.record,
                st.record,
                "RECORDING_STARTED",
                "RECORDING_STOPPED",
            );
            edge(
                &mut ev,
                p.replay,
                st.replay,
                "REPLAY_BUFFER_STARTED",
                "REPLAY_BUFFER_STOPPED",
            );
            edge(
                &mut ev,
                p.vcam,
                st.vcam,
                "VIRTUALCAM_STARTED",
                "VIRTUALCAM_STOPPED",
            );
            edge(
                &mut ev,
                p.paused,
                st.paused,
                "RECORDING_PAUSED",
                "RECORDING_UNPAUSED",
            );
            edge(
                &mut ev,
                p.studio,
                st.studio,
                "STUDIO_MODE_ENABLED",
                "STUDIO_MODE_DISABLED",
            );
            if scene != self.scripts.prev_scene {
                ev.push("SCENE_CHANGED");
            }
            if st.studio && preview != self.scripts.prev_preview {
                ev.push("PREVIEW_SCENE_CHANGED");
            }
        } else {
            ev.push("FINISHED_LOADING");
            self.scripts.started = true;
        }
        self.scripts.prev = st;
        self.scripts.prev_scene = scene;
        self.scripts.prev_preview = preview;
        let now = Instant::now();
        let dt = self
            .scripts
            .last
            .map(|l| (now - l).as_secs_f64())
            .unwrap_or(0.0);
        self.scripts.last = Some(now);
        for s in &mut self.scripts.list {
            for e in &ev {
                if let Some(id) = obsr_script::event_id(e) {
                    s.fire(id);
                }
            }
            s.tick(dt);
        }
        let cmds: Vec<Cmd> = std::mem::take(&mut *host.cmds.borrow_mut());
        for c in cmds {
            match c {
                Cmd::Program(n) => {
                    if self.studio() {
                        self.engine.transition_to(&n);
                    } else {
                        self.select_scene(&n);
                    }
                }
                Cmd::Preview(n) => {
                    if self.studio() {
                        self.with_coll(|c| c.current_scene = n);
                    }
                }
                Cmd::Studio(on) => {
                    if on != self.studio() {
                        super::run_action(&self.engine, "studio");
                    }
                }
                Cmd::Output(o, start) => {
                    if o == Output::VirtualCam {
                        if start {
                            if let Err(e) = self.engine.start_virtualcam() {
                                self.msg(e);
                            }
                        } else {
                            self.engine.stop_virtualcam();
                        }
                        continue;
                    }
                    let k = match o {
                        Output::Streaming => OutputKind::Streaming,
                        Output::Recording => OutputKind::Recording,
                        _ => OutputKind::ReplayBuffer,
                    };
                    if start {
                        if let Err(e) = self.engine.start_output(k) {
                            self.msg(e);
                        }
                    } else {
                        self.engine.stop_output(k);
                    }
                }
                Cmd::Pause(p) => self.engine.set_recording_paused(p),
                Cmd::SaveReplay => {
                    if let Err(e) = self.engine.save_replay() {
                        self.msg(e);
                    }
                }
            }
        }
    }

    pub(super) fn scripts_dialog(&mut self, ctx: &egui::Context) {
        if !self.scripts_open {
            return;
        }
        let host = self.script_host();
        let mut opened = std::mem::take(&mut self.opened_dialogs);
        let mut add = false;
        let mut remove = None;
        let mut reload = None;
        let mut changed = false;
        let mut py_path = self.general.python_path.clone();
        let sc = &mut self.scripts;
        let (closed, _, _) = dialog(
            ctx,
            "scripts",
            tr("Scripts"),
            [900.0, 560.0],
            &mut opened,
            false,
            |ui| {
                ui.horizontal_top(|ui| {
                    ui.vertical(|ui| {
                        ui.set_width(260.0);
                        ui.label(tr("LoadedScripts"));
                        egui::Frame::new()
                            .fill(crate::theme::BG_BASE())
                            .inner_margin(4)
                            .show(ui, |ui| {
                                ui.set_min_size(egui::vec2(250.0, 380.0));
                                for (i, s) in sc.list.iter().enumerate() {
                                    let mut t = RichText::new(s.name());
                                    if s.error().is_some() {
                                        t = t.color(crate::theme::RED2);
                                    }
                                    if ui.selectable_label(sc.sel == Some(i), t).clicked() {
                                        sc.sel = Some(i);
                                    }
                                }
                            });
                        ui.horizontal(|ui| {
                            if ui.button("+").on_hover_text(tr("AddScripts")).clicked() {
                                add = true;
                            }
                            if ui.button("-").on_hover_text(tr("RemoveScripts")).clicked() {
                                remove = sc.sel;
                            }
                            if ui.button("⟳").on_hover_text(tr("ReloadScripts")).clicked() {
                                reload = sc.sel;
                            }
                            if ui.button(tr("ScriptLogWindow")).clicked() {
                                sc.show_log = !sc.show_log;
                            }
                        });
                        ui.add_space(8.0);
                        ui.collapsing(tr("PythonSettings"), |ui| {
                            ui.label(tr("PythonSettings.PythonInstallPath64bit"));
                            ui.horizontal(|ui| {
                                ui.add(
                                    egui::TextEdit::singleline(&mut py_path)
                                        .desired_width(170.0)
                                        .hint_text("PATH の python"),
                                );
                                if ui.button(tr("PythonSettings.BrowsePythonPath")).clicked() {
                                    if let Some(d) = rfd::FileDialog::new().pick_folder() {
                                        py_path = d.to_string_lossy().into_owned();
                                    }
                                }
                            });
                        });
                    });
                    ui.separator();
                    ui.vertical(|ui| {
                        if sc.show_log {
                            ui.label(tr("ScriptLogWindow"));
                            egui::ScrollArea::vertical()
                                .max_height(440.0)
                                .stick_to_bottom(true)
                                .show(ui, |ui| {
                                    for l in host.log.borrow().iter() {
                                        ui.label(RichText::new(l).monospace());
                                    }
                                });
                            return;
                        }
                        let Some(s) = sc.sel.and_then(|i| sc.list.get_mut(i)) else {
                            return;
                        };
                        if let Some(e) = s.error() {
                            ui.label(RichText::new(e).color(crate::theme::RED2));
                            return;
                        }
                        ui.label(RichText::new(tr("Description")).strong());
                        // OBS renders the description as rich text; show it as plain text
                        let desc = strip_html(s.description());
                        ui.label(desc);
                        ui.separator();
                        changed |= script_props(ui, s);
                    });
                });
            },
        );
        self.opened_dialogs = opened;
        if py_path != self.general.python_path {
            self.general.python_path = py_path;
            self.paths.save_general(&self.general);
        }
        if closed {
            self.scripts_open = false;
            self.store_scripts();
        }
        if add {
            if let Some(files) = rfd::FileDialog::new()
                .add_filter(tr("FileFilter.ScriptFiles"), &["lua", "py"])
                .pick_files()
            {
                for f in files {
                    self.load_script(f, Map::new());
                }
                changed = true;
            }
        }
        if let Some(i) = remove.filter(|i| *i < self.scripts.list.len()) {
            let mut s = self.scripts.list.remove(i);
            s.unload();
            self.scripts.sel = None;
            changed = true;
        }
        if let Some(i) = reload.filter(|i| *i < self.scripts.list.len()) {
            let mut old = self.scripts.list.remove(i);
            let set = old.save();
            let path = old.path().to_path_buf();
            old.unload();
            let host = self.script_host();
            let py = self.general.python_path.clone();
            self.scripts
                .list
                .insert(i, AnyScript::load(&path, set, host, &py));
        }
        if changed {
            self.store_scripts();
        }
    }
}

fn strip_html(s: &str) -> String {
    let s = s
        .replace("<br>", "\n")
        .replace("<br/>", "\n")
        .replace("<br />", "\n");
    let mut out = String::new();
    let mut tag = false;
    for c in s.chars() {
        match c {
            '<' => tag = true,
            '>' => tag = false,
            _ if !tag => out.push(c),
            _ => {}
        }
    }
    out.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .trim()
        .to_string()
}

/// Property panel for a script (same widgets as the source properties).
fn script_props(ui: &mut Ui, s: &mut AnyScript) -> bool {
    let vals = s.merged();
    let mut set: Option<(String, Value)> = None;
    let mut click = None;
    egui::Grid::new(("script-props", s.name().to_string()))
        .num_columns(2)
        .spacing([10.0, 6.0])
        .show(ui, |ui| {
            for (i, p) in s.props().iter().enumerate() {
                if !p.visible {
                    continue;
                }
                let v = vals.get(&p.name).cloned().unwrap_or(Value::Null);
                match &p.kind {
                    PropKind::Bool | PropKind::Button => ui.label(""),
                    _ => ui.label(&p.desc),
                };
                ui.add_enabled_ui(p.enabled, |ui| match &p.kind {
                    PropKind::Int {
                        min,
                        max,
                        step,
                        slider,
                    }
                    | PropKind::Float {
                        min,
                        max,
                        step,
                        slider,
                    } => {
                        let int = matches!(p.kind, PropKind::Int { .. });
                        let mut n = v.as_f64().unwrap_or(*min);
                        let r = if *slider {
                            ui.add(egui::Slider::new(&mut n, *min..=*max).step_by(*step))
                        } else {
                            ui.add(egui::DragValue::new(&mut n).range(*min..=*max).speed(*step))
                        };
                        if r.changed() {
                            set = Some((
                                p.name.clone(),
                                if int {
                                    Value::from(n.round() as i64)
                                } else {
                                    Value::from(n)
                                },
                            ));
                        }
                    }
                    PropKind::Text(t) => {
                        if *t == 3 {
                            ui.label(v.as_str().unwrap_or(""));
                            return;
                        }
                        let mut st = v.as_str().unwrap_or("").to_string();
                        let ed = if *t == 2 {
                            egui::TextEdit::multiline(&mut st)
                        } else {
                            egui::TextEdit::singleline(&mut st).password(*t == 1)
                        };
                        if ui.add(ed.desired_width(360.0)).changed() {
                            set = Some((p.name.clone(), st.into()));
                        }
                    }
                    PropKind::Path {
                        ptype,
                        filter,
                        default,
                    } => {
                        let mut st = v.as_str().unwrap_or("").to_string();
                        ui.horizontal(|ui| {
                            if ui
                                .add(egui::TextEdit::singleline(&mut st).desired_width(280.0))
                                .changed()
                            {
                                set = Some((p.name.clone(), st.clone().into()));
                            }
                            if ui.button(tr("Browse")).clicked() {
                                let mut d = rfd::FileDialog::new();
                                if !default.is_empty() {
                                    d = d.set_directory(default);
                                }
                                for part in filter.split(";;") {
                                    // "Images (*.png *.jpg)"
                                    if let (Some(a), Some(b)) = (part.find('('), part.rfind(')')) {
                                        let exts: Vec<String> = part[a + 1..b]
                                            .split_whitespace()
                                            .map(|e| e.trim_start_matches("*.").to_string())
                                            .filter(|e| e != "*")
                                            .collect();
                                        if !exts.is_empty() {
                                            d = d.add_filter(part[..a].trim(), &exts);
                                        }
                                    }
                                }
                                let r = match ptype {
                                    2 => d.pick_folder(),
                                    1 => d.save_file(),
                                    _ => d.pick_file(),
                                };
                                if let Some(r) = r {
                                    set = Some((
                                        p.name.clone(),
                                        r.to_string_lossy().replace('\\', "/").into(),
                                    ));
                                }
                            }
                        });
                    }
                    PropKind::List { ctype, items, .. } => {
                        let cur = items
                            .iter()
                            .find(|i| i.1 == v)
                            .map(|i| i.0.clone())
                            .unwrap_or_else(|| {
                                v.as_str()
                                    .map(String::from)
                                    .unwrap_or_else(|| v.to_string())
                            });
                        if *ctype == 3 {
                            ui.horizontal(|ui| {
                                for (l, iv) in items {
                                    if ui.radio(*iv == v, l).clicked() {
                                        set = Some((p.name.clone(), iv.clone()));
                                    }
                                }
                            });
                        } else {
                            egui::ComboBox::from_id_salt(("sp", &p.name))
                                .width(300.0)
                                .selected_text(cur)
                                .show_ui(ui, |ui| {
                                    for (l, iv) in items {
                                        if ui.selectable_label(*iv == v, l).clicked() {
                                            set = Some((p.name.clone(), iv.clone()));
                                        }
                                    }
                                });
                        }
                    }
                    PropKind::Color => {
                        // OBS stores colors as ABGR integers
                        let n = v.as_u64().unwrap_or(0xFFFFFFFF) as u32;
                        let mut c = [
                            (n & 0xFF) as u8,
                            (n >> 8 & 0xFF) as u8,
                            (n >> 16 & 0xFF) as u8,
                            (n >> 24) as u8,
                        ];
                        if ui.color_edit_button_srgba_unmultiplied(&mut c).changed() {
                            let v = c[0] as u32
                                | (c[1] as u32) << 8
                                | (c[2] as u32) << 16
                                | (c[3] as u32) << 24;
                            set = Some((p.name.clone(), Value::from(v as u64)));
                        }
                    }
                    PropKind::Bool => {
                        let mut b = v.as_bool().unwrap_or(false);
                        if ui.checkbox(&mut b, &p.desc).changed() {
                            set = Some((p.name.clone(), b.into()));
                        }
                    }
                    PropKind::Button => {
                        if ui.button(&p.desc).clicked() {
                            click = Some(i);
                        }
                    }
                    _ => {
                        ui.label(
                            RichText::new("（未対応のプロパティ）")
                                .color(crate::theme::TEXT_MUTED()),
                        );
                    }
                });
                ui.end_row();
            }
        });
    if let Some(i) = click {
        s.click(i);
    }
    match set {
        Some((k, v)) => {
            s.set_setting(&k, v);
            true
        }
        None => false,
    }
}
