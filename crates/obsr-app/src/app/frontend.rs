//! Frontend side of obs-websocket's frontend calls (obs_frontend_*):
//! profile / collection lists and switching, dialogs, projectors.
//! Also the source projectors (OBSProjector, ProjectorType::Source).

use super::{App, NameAction, Paths};
use eframe::egui::{self, Color32, Pos2, Rect, Sense};
use obsr_win::engine::{FrontendCmd, FrontendInfo};
use std::collections::HashMap;

#[derive(Default)]
pub struct SourceProjectors {
    next: u64,
    open: Vec<(u64, String)>,
    tex: HashMap<String, (u64, egui::TextureHandle)>,
    tick: u32,
    pub(super) applied: bool,
}

impl App {
    /// Publish frontend state and run actions queued by obs-websocket.
    pub(super) fn sync_frontend(&mut self) {
        self.src_proj.tick = self.src_proj.tick.wrapping_add(1);
        if self.src_proj.tick % 30 == 1 {
            let info = FrontendInfo {
                profiles: Paths::list_profiles(),
                current_profile: self.paths.profile_name(),
                collections: Paths::list_collections(),
                current_collection: self.paths.collection_name(),
                profile_dir: self.paths.profile_dir.clone(),
            };
            *self.engine.shared.frontend.lock() = info;
        }
        let cmds: Vec<FrontendCmd> = std::mem::take(&mut *self.engine.shared.frontend_cmds.lock());
        if !cmds.is_empty() {
            // republish the lists on the next frame
            self.src_proj.tick = 0;
        }
        for c in cmds {
            match c {
                FrontendCmd::SetProfile(n) => self.switch_profile(&n),
                FrontendCmd::CreateProfile(n) => self.apply_name_action(NameAction::NewProfile, n),
                FrontendCmd::RemoveProfile(n) => {
                    if self.paths.profile_name() == n {
                        if let Some(o) = Paths::list_profiles().into_iter().find(|p| *p != n) {
                            self.switch_profile(&o);
                        }
                    }
                    if self.paths.profile_name() != n {
                        Paths::remove_profile(&n);
                    }
                }
                FrontendCmd::SetCollection(n) => self.switch_collection(&n),
                FrontendCmd::CreateCollection(n) => {
                    self.apply_name_action(NameAction::NewCollection, n)
                }
                FrontendCmd::OpenProperties(n) => self.open_props(&n),
                FrontendCmd::OpenFilters(n) => self.filters_for = Some((n, 0)),
                FrontendCmd::OpenInteract(n) => self.open_interact(&n),
                FrontendCmd::OpenVideoMixProjector(k) => match k {
                    2 => self.mv.open = true,
                    k => {
                        self.projectors.push((self.next_projector, k == 1));
                        self.next_projector += 1;
                    }
                },
                FrontendCmd::OpenSourceProjector(n) => {
                    self.open_source_projector(&n);
                }
            }
        }
    }

    /// SaveProjectors: open projectors kept in the collection
    /// ("saved_projectors", like OBS) and reopened at startup.
    pub(super) fn store_projectors(&mut self) {
        let mut c = self.engine.shared.collection.lock();
        if !self.general.save_projectors {
            c.extra.remove("saved_projectors");
            return;
        }
        // OBS ProjectorType: Source 0, Scene 1, Preview 2, StudioProgram 3,
        // Multiview 4; monitor -1 = windowed
        let mut v: Vec<serde_json::Value> = self
            .projectors
            .iter()
            .map(|(_, program)| serde_json::json!({"type": if *program { 3 } else { 2 }, "monitor": -1}))
            .collect();
        if self.mv.open {
            v.push(serde_json::json!({"type": 4, "monitor": -1}));
        }
        for (_, n) in &self.src_proj.open {
            let ty = if c.scene(n).is_some() { 1 } else { 0 };
            v.push(serde_json::json!({"type": ty, "name": n, "monitor": -1}));
        }
        c.extra.insert("saved_projectors".into(), v.into());
    }

    pub(super) fn restore_projectors(&mut self) {
        if !self.general.save_projectors {
            return;
        }
        let list = self
            .engine
            .shared
            .collection
            .lock()
            .extra
            .get("saved_projectors")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        for p in list {
            match p["type"].as_i64().unwrap_or(-1) {
                4 => self.mv.open = true,
                0 | 1 => {
                    if let Some(n) = p["name"].as_str() {
                        self.open_source_projector(n);
                    }
                }
                t @ (2 | 3) => {
                    self.projectors.push((self.next_projector, t == 3));
                    self.next_projector += 1;
                }
                _ => {}
            }
        }
    }

    /// Automatic recording split (AdvOut RecSplitFile, by time or size).
    pub(super) fn auto_split_tick(&mut self) {
        // window affinity / priority once the windows exist
        if self.src_proj.tick == 2 && !self.src_proj.applied {
            self.src_proj.applied = true;
            obsr_win::process::set_priority(&self.general.process_priority);
            obsr_win::process::hide_from_capture(self.general.hide_from_capture);
            self.general.apply_hotkey_focus();
            self.general.apply_audio_ducking();
            obsr_core::audio::TRUE_PEAK.store(self.engine.shared.profile.lock().true_peak, std::sync::atomic::Ordering::Relaxed);
            if self.general.preview_program_mode {
                self.set_studio(true);
            }
            if self.engine.shared.profile.lock().open_stats_on_startup {
                self.stats.open = true;
            }
            self.restore_projectors();
        }
        let (split, ty, mins, mb) = {
            let p = self.engine.shared.profile.lock();
            (
                p.output_mode == "Advanced" && p.rec_split,
                p.rec_split_type.clone(),
                p.rec_split_time_min,
                p.rec_split_size_mb,
            )
        };
        if !split || !self.engine.is_active(obsr_win::OutputKind::Recording) {
            return;
        }
        let due = match ty.as_str() {
            "Time" => self
                .engine
                .shared
                .stats
                .lock()
                .recording_since
                .is_some_and(|t| {
                    obsr_win::clock::now_ns().saturating_sub(t) >= mins as u64 * 60_000_000_000
                }),
            "Size" => self
                .engine
                .output_stats(obsr_win::OutputKind::Recording)
                .is_some_and(|(bytes, _, _)| bytes >= mb as u64 * 1024 * 1024),
            _ => false,
        };
        if due {
            match self.engine.split_recording() {
                Ok(Some(p)) => self.msg(format!("録画を分割しました: {}", p.display())),
                Ok(None) => {}
                Err(e) => self.msg(e),
            }
        }
    }

    pub(super) fn open_source_projector(&mut self, name: &str) -> u64 {
        let id = self.src_proj.next;
        self.src_proj.next += 1;
        self.src_proj.open.push((id, name.to_string()));
        self.engine
            .shared
            .source_views
            .lock()
            .entry(name.to_string())
            .or_default();
        id
    }

    /// Texture of a source view (rendered by the engine while requested).
    pub(super) fn source_view_tex(&mut self, ctx: &egui::Context, name: &str) -> Option<(egui::TextureId, egui::Vec2)> {
        let f = {
            let mut v = self.engine.shared.source_views.lock();
            let f = v.entry(name.to_string()).or_default();
            if f.width == 0 {
                return None;
            }
            if self.src_proj.tex.get(name).map(|t| t.0) == Some(f.serial) {
                None
            } else {
                Some(f.clone())
            }
        };
        if let Some(f) = f {
            let img = egui::ColorImage::from_rgba_unmultiplied([f.width as usize, f.height as usize], &f.rgba);
            match self.src_proj.tex.get_mut(name) {
                Some((s, t)) => {
                    t.set(img, egui::TextureOptions::LINEAR);
                    *s = f.serial;
                }
                None => {
                    let t = ctx.load_texture(format!("srcproj:{name}"), img, egui::TextureOptions::LINEAR);
                    self.src_proj.tex.insert(name.to_string(), (f.serial, t));
                }
            }
        }
        self.src_proj.tex.get(name).map(|t| (t.1.id(), t.1.size_vec2()))
    }

    /// Drop a source view no projector / dialog uses any more.
    pub(super) fn release_source_view(&mut self, name: &str) {
        if self.src_proj.open.iter().any(|(_, n)| n == name)
            || self.props.as_deref() == Some(name)
            || self.filters_for.as_ref().map(|f| f.0.as_str()) == Some(name)
        {
            return;
        }
        self.engine.shared.source_views.lock().remove(name);
        self.src_proj.tex.remove(name);
    }

    /// Fullscreen source/scene projector on a monitor.
    pub(super) fn open_source_projector_fullscreen(&mut self, name: &str, m: super::view::MonRect) {
        let id = self.open_source_projector(name);
        self.fullscreen.insert(format!("srcprojector:{id}"), m);
    }

    /// Windowed source/scene projectors. Double-click toggles fullscreen.
    pub(super) fn source_projector_windows(&mut self, ctx: &egui::Context) {
        if self.src_proj.open.is_empty() {
            return;
        }
        let on_top = self.general.projector_always_on_top;
        let frames = self.engine.shared.source_views.lock().clone();
        let mut closed = Vec::new();
        let open = self.src_proj.open.clone();
        for (id, name) in &open {
            let tex = frames.get(name).filter(|f| f.width > 0).map(|f| {
                let e = self.src_proj.tex.get(name).map(|t| t.0);
                if e != Some(f.serial) {
                    let img = egui::ColorImage::from_rgba_unmultiplied(
                        [f.width as usize, f.height as usize],
                        &f.rgba,
                    );
                    match self.src_proj.tex.get_mut(name) {
                        Some((s, t)) => {
                            t.set(img, egui::TextureOptions::LINEAR);
                            *s = f.serial;
                        }
                        None => {
                            let t = ctx.load_texture(
                                format!("srcproj:{name}"),
                                img,
                                egui::TextureOptions::LINEAR,
                            );
                            self.src_proj.tex.insert(name.clone(), (f.serial, t));
                        }
                    }
                }
                let t = &self.src_proj.tex[name].1;
                (t.id(), t.size_vec2())
            });
            ctx.show_viewport_immediate(
                egui::ViewportId::from_hash_of(("srcprojector", *id)),
                super::view::place(
                    egui::ViewportBuilder::default()
                        .with_title(format!("ウィンドウプロジェクター (ソース) - {name}"))
                        .with_inner_size([960.0, 540.0])
                        .with_window_level(if on_top {
                            egui::WindowLevel::AlwaysOnTop
                        } else {
                            egui::WindowLevel::Normal
                        }),
                    self.fullscreen.get(&format!("srcprojector:{id}")),
                ),
                |vui, _| {
                    let ctx = vui.ctx().clone();
                    egui::CentralPanel::default()
                        .frame(egui::Frame::new().fill(Color32::BLACK))
                        .show(vui, |ui| {
                            if let Some((t, sz)) = tex {
                                let avail = ui.available_size();
                                let sc = (avail.x / sz.x).min(avail.y / sz.y);
                                let r = Rect::from_center_size(ui.max_rect().center(), sz * sc);
                                ui.painter().image(
                                    t,
                                    r,
                                    Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                                    Color32::WHITE,
                                );
                            }
                            let resp = ui.interact(
                                ui.max_rect(),
                                ui.scope_id().with("sp"),
                                Sense::click(),
                            );
                            if resp.double_clicked() {
                                let fs = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
                                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!fs));
                            }
                        });
                    if ctx.input(|i| i.viewport().close_requested()) {
                        closed.push(*id);
                    }
                },
            );
        }
        if !closed.is_empty() {
            self.src_proj.open.retain(|(i, _)| !closed.contains(i));
            let mut still: Vec<String> = self.src_proj.open.iter().map(|(_, n)| n.clone()).collect();
            still.extend(self.props.clone()); // properties preview
            still.extend(self.filters_for.as_ref().map(|f| f.0.clone()));
            self.engine
                .shared
                .source_views
                .lock()
                .retain(|k, _| still.contains(k));
            self.src_proj.tex.retain(|k, _| still.contains(k));
        }
    }
}
