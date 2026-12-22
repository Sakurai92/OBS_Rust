//! Tools → Scripts (frontend/forms/OBSBasic scripts-tool): load .lua files,
//! show their properties and drive timers / frontend events.

use super::App;
use eframe::egui;
use obsr_core::python::PyScript;
use obsr_core::scripting::{events, FrontendHost, Prop, PropKind, Script};
use obsr_core::SceneCollection;
use obsr_win::engine::OutputKind;
use serde_json::{Map, Value};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

pub enum Req {
    Output(OutputKind, bool),
    ReplaySave,
    Program(String),
    Studio(bool),
}

pub struct Host {
    coll: Arc<obsr_win::engine::Shared>,
    active: Cell<[bool; 3]>,
    studio: Cell<bool>,
    reqs: RefCell<Vec<Req>>,
    /// script hotkeys: (id, name, description)
    pub hotkeys: RefCell<Vec<(String, String, String)>>,
}

fn kind(w: &str) -> OutputKind {
    match w {
        "streaming" => OutputKind::Streaming,
        "recording" => OutputKind::Recording,
        _ => OutputKind::ReplayBuffer,
    }
}
fn idx(k: OutputKind) -> usize {
    match k {
        OutputKind::Streaming => 0,
        OutputKind::Recording => 1,
        OutputKind::ReplayBuffer => 2,
    }
}

impl FrontendHost for Host {
    fn collection(&self) -> parking_lot::MutexGuard<'_, SceneCollection> {
        self.coll.collection.lock()
    }
    fn output_active(&self, w: &str) -> bool {
        self.active.get()[idx(kind(w))]
    }
    fn output_set(&self, w: &str, on: bool) {
        self.reqs.borrow_mut().push(Req::Output(kind(w), on));
    }
    fn replay_save(&self) {
        self.reqs.borrow_mut().push(Req::ReplaySave);
    }
    fn set_program_scene(&self, s: &str) {
        self.reqs.borrow_mut().push(Req::Program(s.to_string()));
    }
    fn studio_mode(&self) -> bool {
        self.studio.get()
    }

    fn call(&self, name: &str, a: &[Value]) -> Option<Value> {
        use obsr_win::engine::FrontendCmd as F;
        use serde_json::json;
        let eng = obsr_win::engine::EngineHandle {
            shared: self.coll.clone(),
        };
        let st = |i: usize| a.get(i).and_then(|v| v.as_str()).unwrap_or("").to_string();
        let b = |i: usize| a.get(i).and_then(|v| v.as_bool()).unwrap_or(false);
        let cmd = |c: F| self.coll.frontend_cmds.lock().push(c);
        Some(match name {
            "source_size" => {
                let (w, h) = obsr_win::engine::source_size_of(&self.coll, &st(0));
                json!([w, h])
            }
            "media" => {
                // obs_source_media_*: (source, action, arg)
                let ctl = eng.shared.media_ctl(&st(0));
                let arg = a.get(2).and_then(|v| v.as_i64()).unwrap_or(0);
                match st(1).as_str() {
                    "play_pause" => ctl.play_pause(b(2)),
                    "restart" => ctl.restart(),
                    "stop" => ctl.stop(),
                    "set_time" => ctl.seek(arg),
                    _ => {}
                }
                json!({
                    "state": ctl.state(),
                    "time": ctl.cursor_ms.load(std::sync::atomic::Ordering::Relaxed),
                    "duration": ctl.duration_ms.load(std::sync::atomic::Ordering::Relaxed),
                })
            }
            "recording_pause" => {
                eng.set_recording_paused(b(0));
                Value::Null
            }
            "recording_paused" => json!(self.coll.stats.lock().recording_paused),
            "recording_split" => json!(eng.split_recording().ok().flatten().is_some()),
            "recording_add_chapter" => {
                json!(
                    eng.is_active(OutputKind::Recording)
                        && eng.add_chapter(a.first().and_then(|v| v.as_str()).map(str::to_string))
                )
            }
            "record_output_path" => json!(eng.recording_path().map(|p| p.display().to_string())),
            "last_replay" => json!(self
                .coll
                .last_replay
                .lock()
                .as_ref()
                .map(|p| p.display().to_string())),
            "virtualcam_set" => {
                if b(0) {
                    let _ = eng.start_virtualcam();
                } else {
                    eng.stop_virtualcam();
                }
                Value::Null
            }
            "virtualcam_active" => json!(eng.virtualcam_active()),
            "screenshot" => {
                let src = a.first().and_then(|v| v.as_str()).map(str::to_string);
                json!(eng.save_screenshot(src).display().to_string())
            }
            "set_studio_mode" => {
                self.reqs.borrow_mut().push(Req::Studio(b(0)));
                Value::Null
            }
            "studio_transition" => {
                let ps = self.coll.collection.lock().current_scene.clone();
                eng.transition_to(&ps);
                Value::Null
            }
            "tbar" => {
                eng.set_tbar(a.first().and_then(|v| v.as_f64()).unwrap_or(0.0) as f32 / 1023.0);
                Value::Null
            }
            "release_tbar" => {
                eng.release_tbar();
                Value::Null
            }
            "profiles" => {
                let f = self.coll.frontend.lock();
                json!({"list": f.profiles, "current": f.current_profile})
            }
            "collections" => {
                let f = self.coll.frontend.lock();
                json!({"list": f.collections, "current": f.current_collection})
            }
            "set_profile" => {
                cmd(F::SetProfile(st(0)));
                Value::Null
            }
            "create_profile" => {
                cmd(F::CreateProfile(st(0)));
                Value::Null
            }
            "delete_profile" => {
                cmd(F::RemoveProfile(st(0)));
                Value::Null
            }
            "set_collection" => {
                cmd(F::SetCollection(st(0)));
                Value::Null
            }
            "add_collection" => {
                cmd(F::CreateCollection(st(0)));
                Value::Null
            }
            "open_properties" => {
                cmd(F::OpenProperties(st(0)));
                Value::Null
            }
            "open_filters" => {
                cmd(F::OpenFilters(st(0)));
                Value::Null
            }
            "open_interaction" => {
                cmd(F::OpenInteract(st(0)));
                Value::Null
            }
            "open_projector" => {
                // obs_frontend_open_projector(type, monitor, geometry, name)
                match st(0).as_str() {
                    "Preview" | "StudioProgram" | "" => {
                        cmd(F::OpenVideoMixProjector(if st(0) == "StudioProgram" {
                            1
                        } else {
                            0
                        }))
                    }
                    "Multiview" => cmd(F::OpenVideoMixProjector(2)),
                    _ => cmd(F::OpenSourceProjector(st(3))),
                }
                Value::Null
            }
            "hotkey_register" => {
                // (id, name, description): bindings are set with hotkey_set
                self.hotkeys.borrow_mut().push((st(0), st(1), st(2)));
                Value::Null
            }
            "hotkey_set" => {
                // obs_hotkey_load: bindings array for a registered script hotkey
                let combos = obsr_core::hotkey::parse_bindings(Some(
                    &json!({"bindings": a.get(1).cloned().unwrap_or(json!([]))}),
                ));
                self.coll.script_hotkeys.lock().insert(st(0), combos);
                Value::Null
            }
            "hotkey_get" => {
                let b = self
                    .coll
                    .script_hotkeys
                    .lock()
                    .get(&st(0))
                    .map(|c| obsr_core::hotkey::bindings_json(c))
                    .unwrap_or(json!({"bindings": []}));
                b.get("bindings").cloned().unwrap_or(json!([]))
            }
            _ => return None,
        })
    }
}

/// A loaded Lua or Python script.
pub enum AnyScript {
    Lua(Script),
    Py(PyScript),
}

macro_rules! each {
    ($s:expr, $x:ident => $e:expr) => {
        match $s {
            AnyScript::Lua($x) => $e,
            AnyScript::Py($x) => $e,
        }
    };
}

impl AnyScript {
    fn load(
        path: &str,
        settings: Map<String, Value>,
        host: Rc<dyn FrontendHost>,
        py: Option<&std::path::Path>,
    ) -> Self {
        if path.to_lowercase().ends_with(".py") {
            AnyScript::Py(PyScript::load(path, settings, host, py))
        } else {
            AnyScript::Lua(Script::load(path, settings, host))
        }
    }
    fn path(&self) -> &str {
        each!(self, s => &s.path)
    }
    fn error(&self) -> Option<&String> {
        each!(self, s => s.error.as_ref())
    }
    fn description(&self) -> &str {
        each!(self, s => &s.description)
    }
    fn settings(&self) -> &Map<String, Value> {
        each!(self, s => &s.settings)
    }
    fn properties(&mut self) -> Vec<Prop> {
        each!(self, s => s.properties())
    }
    fn update(&mut self, m: Map<String, Value>) {
        each!(self, s => s.update(m))
    }
    fn press_button(&mut self, n: &str) {
        each!(self, s => s.press_button(n))
    }
    fn tick(&mut self, dt: f64) {
        each!(self, s => s.tick(dt))
    }
    fn event(&mut self, e: i64) {
        each!(self, s => s.event(e))
    }
    fn hotkey(&mut self, n: &str, pressed: bool) {
        each!(self, s => s.hotkey(n, pressed))
    }
    fn save(&mut self) -> Map<String, Value> {
        each!(self, s => s.save())
    }
    fn unload(&mut self) {
        each!(self, s => s.unload())
    }
    fn take_log(&mut self) -> Vec<String> {
        each!(self, s => s.take_log())
    }
    fn source_types(&mut self) -> Vec<(String, String, i64)> {
        each!(self, s => s.source_types())
    }
    fn source_defaults(&mut self, id: &str) -> Map<String, Value> {
        each!(self, s => s.source_defaults(id))
    }
    fn source_create(&mut self, id: &str, n: &str, m: &Map<String, Value>) {
        each!(self, s => s.source_create(id, n, m))
    }
    fn source_update(&mut self, n: &str, m: &Map<String, Value>) {
        each!(self, s => s.source_update(n, m))
    }
    fn source_destroy(&mut self, n: &str) {
        each!(self, s => s.source_destroy(n))
    }
    fn source_tick(&mut self, n: &str, dt: f64) {
        each!(self, s => s.source_tick(n, dt))
    }
    fn source_properties(&mut self, n: &str) -> Vec<Prop> {
        each!(self, s => s.source_properties(n))
    }
    fn source_render(&mut self, n: &str) -> Option<(u32, u32, Vec<Value>)> {
        each!(self, s => s.source_render(n))
    }
}

/// Image decoder for gs_image_file (WIC, BGRA -> RGBA).
fn decode_image(path: &str) -> Option<obsr_core::script_gfx::Image> {
    let bytes = std::fs::read(path).ok()?;
    let (mut px, w, h) = obsr_win::image::decode_bytes(&bytes).ok()?;
    for p in px.chunks_exact_mut(4) {
        p.swap(0, 2);
    }
    Some(obsr_core::script_gfx::Image { w, h, rgba: px })
}

fn python_ini() -> std::path::PathBuf {
    crate::paths::rust_root().join("user.ini")
}

/// [Python] Path64bit in user.ini (OBS keeps it in user.ini too).
pub fn python_path() -> String {
    obsr_core::profile::Ini::load(&python_ini())
        .ok()
        .and_then(|i| i.get("Python", "Path64bit").map(String::from))
        .unwrap_or_default()
}

fn set_python_path(p: &str) {
    let mut ini = obsr_core::profile::Ini::load(&python_ini()).unwrap_or_default();
    ini.set("Python", "Path64bit", p);
    let _ = std::fs::write(python_ini(), ini.to_string());
}

impl Scripts {
    /// Hotkeys registered by loaded scripts: (id, name, description).
    pub fn registered_hotkeys(&self) -> Vec<(String, String, String)> {
        self.host
            .as_ref()
            .map(|h| h.hotkeys.borrow().clone())
            .unwrap_or_default()
    }
}

#[derive(Default)]
pub struct Scripts {
    pub open: bool,
    host: Option<Rc<Host>>,
    pub list: Vec<AnyScript>,
    python: Option<String>,
    tab: u8,
    selected: usize,
    last: Option<Instant>,
    prev_active: [bool; 3],
    prev_scene: String,
    prev_studio: bool,
    log: Vec<String>,
    /// script-defined source types: id -> (display name, script path)
    pub src_types: Vec<(String, String, String)>,
    /// running instances: name -> (script path, type id, settings)
    src_inst: HashMap<String, (String, String, Map<String, Value>)>,
    src_serial: u64,
}

impl App {
    fn script_host(&mut self) -> Rc<Host> {
        let coll = self.engine.shared.clone();
        self.scripts
            .host
            .get_or_insert_with(|| {
                Rc::new(Host {
                    coll,
                    active: Cell::new([false; 3]),
                    studio: Cell::new(false),
                    reqs: RefCell::new(Vec::new()),
                    hotkeys: RefCell::new(Vec::new()),
                })
            })
            .clone()
    }

    fn python_lib(&mut self) -> Option<std::path::PathBuf> {
        let p = self.scripts.python.get_or_insert_with(python_path).clone();
        (!p.is_empty())
            .then(|| obsr_core::python::find_library(std::path::Path::new(&p)))
            .flatten()
    }

    /// Load the scripts stored in the current collection.
    pub(super) fn scripts_load(&mut self) {
        for (n, (p, _, _)) in std::mem::take(&mut self.scripts.src_inst) {
            if let Some(s) = self.scripts.list.iter_mut().find(|s| s.path() == p) {
                s.source_destroy(&n);
            }
        }
        self.engine.shared.script_frames.lock().clear();
        self.scripts.src_types.clear();
        obsr_core::script_gfx::set_loader(decode_image);
        for s in &mut self.scripts.list {
            s.unload();
        }
        self.scripts.list.clear();
        if super::menus::safe_mode() {
            return;
        }
        let saved = obsr_core::scripting::saved_scripts(&self.engine.shared.collection.lock());
        let host = self.script_host();
        let py = self.python_lib();
        for (p, settings) in saved {
            self.scripts
                .list
                .push(AnyScript::load(&p, settings, host.clone(), py.as_deref()));
        }
    }

    pub(super) fn scripts_store(&mut self) {
        let v: Vec<(String, Map<String, Value>)> = self
            .scripts
            .list
            .iter_mut()
            .map(|s| (s.path().to_string(), s.save()))
            .collect();
        if v.is_empty()
            && obsr_core::scripting::saved_scripts(&self.engine.shared.collection.lock()).is_empty()
        {
            return;
        }
        obsr_core::scripting::store_scripts(&mut self.engine.shared.collection.lock(), &v);
    }

    pub(super) fn scripts_tick(&mut self) {
        if self.scripts.list.is_empty() {
            return;
        }
        let host = self.script_host();
        let act = [
            self.engine.is_active(OutputKind::Streaming),
            self.engine.is_active(OutputKind::Recording),
            self.engine.is_active(OutputKind::ReplayBuffer),
        ];
        host.active.set(act);
        host.studio.set(self.studio());
        // frontend events from state changes
        let mut evs = Vec::new();
        let p = self.scripts.prev_active;
        for (i, (on, off)) in [
            (events::STREAMING_STARTED, events::STREAMING_STOPPED),
            (events::RECORDING_STARTED, events::RECORDING_STOPPED),
            (events::REPLAY_BUFFER_STARTED, events::REPLAY_BUFFER_STOPPED),
        ]
        .into_iter()
        .enumerate()
        {
            if act[i] != p[i] {
                evs.push(if act[i] { on } else { off });
            }
        }
        self.scripts.prev_active = act;
        let scene = self
            .engine
            .shared
            .collection
            .lock()
            .current_program_scene
            .clone();
        if scene != self.scripts.prev_scene {
            if !self.scripts.prev_scene.is_empty() {
                evs.push(events::SCENE_CHANGED);
            }
            self.scripts.prev_scene = scene;
        }
        let st = self.studio();
        if st != self.scripts.prev_studio {
            evs.push(if st {
                events::STUDIO_MODE_ENABLED
            } else {
                events::STUDIO_MODE_DISABLED
            });
            self.scripts.prev_studio = st;
        }
        let dt = self
            .scripts
            .last
            .map(|t| t.elapsed().as_secs_f64())
            .unwrap_or(0.0);
        self.scripts.last = Some(Instant::now());
        let hits = std::mem::take(&mut *self.engine.shared.script_hotkey_hits.lock());
        for s in &mut self.scripts.list {
            for e in &evs {
                s.event(*e);
            }
            for h in &hits {
                s.hotkey(h, true);
                s.hotkey(h, false);
            }
            s.tick(dt);
            for l in s.take_log() {
                log::info!("[script {}] {l}", s.path());
                self.scripts.log.push(l);
            }
        }
        self.script_sources_tick(dt);
        if self.scripts.log.len() > 500 {
            self.scripts.log.drain(..250);
        }
        let reqs: Vec<Req> = host.reqs.borrow_mut().drain(..).collect();
        for r in reqs {
            self.dirty = true;
            match r {
                Req::Output(k, on) => {
                    if self.engine.is_active(k) != on {
                        self.toggle_output(k);
                    }
                }
                Req::ReplaySave => self.save_replay(),
                Req::Program(s) => self.engine.transition_to(&s),
                Req::Studio(on) => {
                    if self.studio() != on {
                        self.set_studio(on);
                    }
                }
            }
        }
    }

    /// Run script-defined sources (obs_register_source): create / update /
    /// destroy instances to match the collection, tick and render them.
    fn script_sources_tick(&mut self, dt: f64) {
        // registered types (scripts may register at any time)
        let mut types = Vec::new();
        for s in &mut self.scripts.list {
            let p = s.path().to_string();
            for (id, name, _) in s.source_types() {
                types.push((id, name, p.clone()));
            }
        }
        self.scripts.src_types = types;
        let wanted: Vec<(String, String, Map<String, Value>)> = {
            let c = self.engine.shared.collection.lock();
            c.sources
                .iter()
                .filter(|s| self.scripts.src_types.iter().any(|t| t.0 == s.id))
                .map(|s| (s.name.clone(), s.id.clone(), s.settings.clone()))
                .collect()
        };
        // destroy vanished / retyped
        let gone: Vec<String> = self
            .scripts
            .src_inst
            .iter()
            .filter(|(n, (_, id, _))| !wanted.iter().any(|w| &w.0 == *n && &w.1 == id))
            .map(|(n, _)| n.clone())
            .collect();
        for n in gone {
            if let Some((p, _, _)) = self.scripts.src_inst.remove(&n) {
                if let Some(s) = self.scripts.list.iter_mut().find(|s| s.path() == p) {
                    s.source_destroy(&n);
                }
            }
            self.engine.shared.script_frames.lock().remove(&n);
        }
        for (name, id, settings) in wanted {
            let Some(path) = self.scripts.src_types.iter().find(|t| t.0 == id).map(|t| t.2.clone()) else {
                continue;
            };
            let Some(s) = self.scripts.list.iter_mut().find(|s| s.path() == path) else { continue };
            match self.scripts.src_inst.get_mut(&name) {
                None => {
                    s.source_create(&id, &name, &settings);
                    self.scripts.src_inst.insert(name.clone(), (path.clone(), id.clone(), settings));
                }
                Some(e) if e.2 != settings => {
                    s.source_update(&name, &settings);
                    e.2 = settings;
                }
                _ => {}
            }
            s.source_tick(&name, dt);
            if let Some((w, h, ops)) = s.source_render(&name) {
                let (w, h) = (w.clamp(1, 8192), h.clamp(1, 8192));
                let px = {
                    let imgs = obsr_core::script_gfx::IMAGES.lock();
                    let empty = HashMap::new();
                    obsr_core::script_gfx::rasterize(w, h, &ops, imgs.as_ref().unwrap_or(&empty))
                };
                self.scripts.src_serial += 1;
                self.engine.shared.script_frames.lock().insert(
                    name.clone(),
                    obsr_win::engine::ScriptFrame { width: w, height: h, bgra: px, serial: self.scripts.src_serial },
                );
            }
        }
    }

    /// Defaults for a new script-defined source.
    pub(super) fn script_source_defaults(&mut self, id: &str) -> Option<Map<String, Value>> {
        let path = self.scripts.src_types.iter().find(|t| t.0 == id)?.2.clone();
        let s = self.scripts.list.iter_mut().find(|s| s.path() == path)?;
        Some(s.source_defaults(id))
    }

    /// Properties UI for a script-defined source; returns new settings when changed.
    pub(super) fn script_source_props_ui(
        &mut self,
        ui: &mut egui::Ui,
        name: &str,
        settings: &mut Map<String, Value>,
    ) -> bool {
        let Some((path, _, _)) = self.scripts.src_inst.get(name).cloned() else {
            ui.label("スクリプトが読み込まれていません");
            return false;
        };
        let Some(s) = self.scripts.list.iter_mut().find(|s| s.path() == path) else { return false };
        let props = s.source_properties(name);
        let (changed, _press) = props_ui(ui, props, settings);
        changed
    }

    pub(super) fn scripts_window(&mut self, ctx: &egui::Context) {
        if !self.scripts.open {
            return;
        }
        let mut open = true;
        egui::Window::new("スクリプト")
            .open(&mut open)
            .default_size([640.0, 420.0])
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.scripts.tab, 0, "スクリプト");
                    ui.selectable_value(&mut self.scripts.tab, 1, "Python設定");
                });
                ui.separator();
                if self.scripts.tab == 1 {
                    let mut p = self.scripts.python.get_or_insert_with(python_path).clone();
                    ui.label("Pythonインストールパス (64bit)");
                    ui.horizontal(|ui| {
                        let mut ch = ui.text_edit_singleline(&mut p).changed();
                        if ui.button("参照").clicked() {
                            if let Some(d) = rfd::FileDialog::new().pick_folder() {
                                p = d.display().to_string();
                                ch = true;
                            }
                        }
                        if ch {
                            set_python_path(&p);
                            self.scripts.python = Some(p.clone());
                        }
                    });
                    match obsr_core::python::find_library(std::path::Path::new(&p)) {
                        _ if obsr_core::python::loaded() => {
                            ui.label("Python は読み込み済みです（変更は再起動後に反映）");
                        }
                        Some(l) => {
                            ui.label(format!("使用するライブラリ: {}", l.display()));
                        }
                        None => {
                            ui.colored_label(egui::Color32::YELLOW, "Python が見つかりません");
                        }
                    }
                    return;
                }
                ui.horizontal(|ui| {
                    if super::icons::button(ui, "plus", "追加").clicked() {
                        if let Some(p) = rfd::FileDialog::new()
                            .add_filter("スクリプト", &["lua", "py"])
                            .pick_file()
                        {
                            let host = self.script_host();
                            let py = self.python_lib();
                            let path = p.display().to_string();
                            self.scripts.list.push(AnyScript::load(
                                &path,
                                Map::new(),
                                host,
                                py.as_deref(),
                            ));
                            self.scripts.selected = self.scripts.list.len() - 1;
                            self.dirty = true;
                        }
                    }
                    if super::icons::button(ui, "trash", "削除").clicked()
                        && self.scripts.selected < self.scripts.list.len()
                    {
                        let mut s = self.scripts.list.remove(self.scripts.selected);
                        s.unload();
                        self.scripts.selected = 0;
                        self.dirty = true;
                    }
                    if ui.button("⟳ 再読み込み").clicked()
                        && self.scripts.selected < self.scripts.list.len()
                    {
                        let i = self.scripts.selected;
                        let host = self.script_host();
                        let py = self.python_lib();
                        let mut old = self.scripts.list.remove(i);
                        let st = old.save();
                        old.unload();
                        let path = old.path().to_string();
                        self.scripts
                            .list
                            .insert(i, AnyScript::load(&path, st, host, py.as_deref()));
                    }
                });
                ui.separator();
                ui.columns(2, |cols| {
                    for (i, s) in self.scripts.list.iter().enumerate() {
                        let name = std::path::Path::new(s.path())
                            .file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_default();
                        if cols[0]
                            .selectable_label(i == self.scripts.selected, name)
                            .clicked()
                        {
                            self.scripts.selected = i;
                        }
                    }
                    let ui = &mut cols[1];
                    let Some(s) = self.scripts.list.get_mut(self.scripts.selected) else {
                        return;
                    };
                    if let Some(e) = s.error() {
                        ui.colored_label(egui::Color32::RED, e);
                    }
                    if !s.description().is_empty() {
                        ui.label(s.description());
                        ui.separator();
                    }
                    let mut settings = s.settings().clone();
                    let (changed, press) = props_ui(ui, s.properties(), &mut settings);
                    if changed {
                        s.update(settings);
                    }
                    if let Some(b) = press {
                        s.press_button(&b);
                    }
                    ui.separator();
                    egui::ScrollArea::vertical()
                        .max_height(120.0)
                        .stick_to_bottom(true)
                        .show(ui, |ui| {
                            for l in &self.scripts.log {
                                ui.monospace(l);
                            }
                        });
                });
            });
        if !open {
            self.scripts.open = false;
            self.dirty = true;
        }
    }
}

/// Draw a script property list (obs_properties_t) over `settings`;
/// returns (changed, pressed button).
pub(super) fn props_ui(
    ui: &mut egui::Ui,
    props: Vec<Prop>,
    settings: &mut Map<String, Value>,
) -> (bool, Option<String>) {
    let mut changed = false;
    let mut press = None;
    let def = |m: &Map<String, Value>, k: &str| {
        m.get(k)
            .cloned()
            .or_else(|| obsr_core::scripting::default_of(m, k))
    };
    for p in props {
        let cur = def(settings, &p.name);
        ui.horizontal(|ui| match &p.kind {
            PropKind::Bool => {
                let mut b = cur.and_then(|v| v.as_bool()).unwrap_or(false);
                if ui.checkbox(&mut b, &p.desc).changed() {
                    settings.insert(p.name.clone(), b.into());
                    changed = true;
                }
            }
            PropKind::Button => {
                if ui.button(&p.desc).clicked() {
                    press = Some(p.name.clone());
                }
            }
            PropKind::Int { min, max, .. } => {
                ui.label(&p.desc);
                let mut v = cur.and_then(|v| v.as_i64()).unwrap_or(0);
                if ui
                    .add(egui::DragValue::new(&mut v).range(*min..=*max))
                    .changed()
                {
                    settings.insert(p.name.clone(), v.into());
                    changed = true;
                }
            }
            PropKind::Float { min, max, step, .. } => {
                ui.label(&p.desc);
                let mut v = cur.and_then(|v| v.as_f64()).unwrap_or(0.0);
                if ui
                    .add(
                        egui::DragValue::new(&mut v)
                            .range(*min..=*max)
                            .speed(*step),
                    )
                    .changed()
                {
                    settings.insert(p.name.clone(), v.into());
                    changed = true;
                }
            }
            PropKind::List { items, .. } => {
                ui.label(&p.desc);
                let v = cur
                    .map(|v| match v {
                        Value::String(s) => s,
                        o => o.to_string(),
                    })
                    .unwrap_or_default();
                let shown = items
                    .iter()
                    .find(|(_, x)| *x == v)
                    .map(|(l, _)| l.clone())
                    .unwrap_or(v.clone());
                egui::ComboBox::from_id_salt(&p.name)
                    .selected_text(shown)
                    .show_ui(ui, |ui| {
                        for (l, x) in items {
                            if ui.selectable_label(*x == v, l).clicked() {
                                let val = x
                                    .parse::<i64>()
                                    .map(Value::from)
                                    .ok()
                                    .filter(|_| {
                                        !matches!(
                                            def(settings, &p.name),
                                            Some(Value::String(_))
                                        )
                                    })
                                    .unwrap_or_else(|| Value::String(x.clone()));
                                settings.insert(p.name.clone(), val);
                                changed = true;
                            }
                        }
                    });
            }
            PropKind::Color => {
                ui.label(&p.desc);
                let c = cur.and_then(|v| v.as_i64()).unwrap_or(0xffffffff) as u32;
                let mut rgb = [
                    (c & 0xff) as u8,
                    (c >> 8 & 0xff) as u8,
                    (c >> 16 & 0xff) as u8,
                ];
                if ui.color_edit_button_srgb(&mut rgb).changed() {
                    let v = 0xff000000u32
                        | rgb[0] as u32
                        | (rgb[1] as u32) << 8
                        | (rgb[2] as u32) << 16;
                    settings.insert(p.name.clone(), (v as i64).into());
                    changed = true;
                }
            }
            PropKind::Text {
                multiline,
                password,
            } => {
                ui.label(&p.desc);
                let mut t = cur
                    .and_then(|v| v.as_str().map(String::from))
                    .unwrap_or_default();
                let r = if *multiline {
                    ui.text_edit_multiline(&mut t)
                } else {
                    ui.add(egui::TextEdit::singleline(&mut t).password(*password))
                };
                if r.changed() {
                    settings.insert(p.name.clone(), t.into());
                    changed = true;
                }
            }
            PropKind::Path { filter } => {
                ui.label(&p.desc);
                let mut t = cur
                    .and_then(|v| v.as_str().map(String::from))
                    .unwrap_or_default();
                let mut ch = ui.text_edit_singleline(&mut t).changed();
                if ui.button("参照").clicked() {
                    let _ = filter;
                    if let Some(f) = rfd::FileDialog::new().pick_file() {
                        t = f.display().to_string();
                        ch = true;
                    }
                }
                if ch {
                    settings.insert(p.name.clone(), t.into());
                    changed = true;
                }
            }
        });
    }
    (changed, press)
}
