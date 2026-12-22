//! The controls dock (OBSBasicControls) and the virtual camera
//! configuration (OBSBasicVCamConfig).

use super::{icons, App};
use eframe::egui;
use obsr_core::locale::tr;
use obsr_core::SourceKind;
use obsr_win::engine::OutputKind;

/// VCamOutputType
#[derive(Clone, PartialEq)]
pub struct VcamConfig {
    kind: usize,
    scene: String,
    source: String,
}

const PREVIEW: &str = "\u{1}preview";

impl App {
    pub(super) fn controls_dock(&mut self, ui: &mut egui::Ui) {
        const H: f32 = 26.0;
        let w = ui.available_width();
        let gap = ui.spacing().item_spacing.x;
        let small = 28.0;
        let wide = |ui: &mut egui::Ui, w: f32, t: &str, on: bool| {
            ui.add_sized([w, H], egui::Button::new(t).selected(on)).clicked()
        };
        let icon = |ui: &mut egui::Ui, n: &str, on: bool, tip: &str| {
            let b = egui::Button::image(icons::image(ui.ctx(), n, 16.0)).selected(on);
            ui.add_sized([small, H], b).on_hover_text(tip).clicked()
        };
        self.youtube_manage_button(ui, w);
        let streaming = self.streaming();
        let connected = !streaming
            || self.engine.shared.stats.lock().reconnect.is_some()
            || self.engine.output_connected(OutputKind::Streaming);
        let t = match (streaming, connected) {
            (true, true) => "Basic.Main.StopStreaming",
            (true, false) => "Basic.Main.Connecting",
            _ => "Basic.Main.StartStreaming",
        };
        if wide(ui, w, tr(t), streaming) {
            self.request_toggle(OutputKind::Streaming);
        }
        let recording = self.engine.is_active(OutputKind::Recording);
        ui.horizontal(|ui| {
            let w = if recording { w - small - gap } else { w };
            let t = tr(if recording { "Basic.Main.StopRecording" } else { "Basic.Main.StartRecording" });
            if wide(ui, w, t, recording) {
                self.request_toggle(OutputKind::Recording);
            }
            if recording {
                let paused = self.engine.shared.stats.lock().recording_paused;
                let tip = tr(if paused { "Basic.Main.UnpauseRecording" } else { "Basic.Main.PauseRecording" });
                if icon(ui, "media-pause", paused, tip) {
                    self.engine.set_recording_paused(!paused);
                    self.replay_pause_warning();
                }
            }
        });
        let replay = self.engine.is_active(OutputKind::ReplayBuffer);
        if replay || self.engine.shared.profile.lock().replay_enabled {
            ui.horizontal(|ui| {
                let w = if replay { w - small - gap } else { w };
                let t = tr(if replay { "Basic.Main.StopReplayBuffer" } else { "Basic.Main.StartReplayBuffer" });
                if wide(ui, w, t, replay) {
                    self.request_toggle(OutputKind::ReplayBuffer);
                }
                if replay && icon(ui, "save", false, tr("Basic.Main.SaveReplay")) {
                    self.save_replay();
                }
            });
        }
        let vc = self.engine.virtualcam_active();
        ui.horizontal(|ui| {
            let t = tr(if vc { "Basic.Main.StopVirtualCam" } else { "Basic.Main.StartVirtualCam" });
            if wide(ui, w - small - gap, t, vc) {
                self.toggle_vcam();
            }
            if icon(ui, "cogs", false, tr("Basic.Main.VirtualCamConfig")) {
                self.vcam_dialog = Some(self.vcam_config());
            }
        });
        let studio = self.studio();
        if wide(ui, w, tr("Basic.TogglePreviewProgramMode"), studio) {
            self.set_studio(!studio);
        }
        if wide(ui, w, tr("Settings"), false) {
            self.open_settings();
        }
        if wide(ui, w, tr("Exit"), false) {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    pub(super) fn toggle_vcam(&mut self) {
        if self.engine.virtualcam_active() {
            return self.engine.stop_virtualcam();
        }
        // first start: register the module (UAC), like OBS
        let mut r = Ok(());
        if !obsr_win::virtualcam::module_installed() {
            r = obsr_win::virtualcam::install_module().map_err(|e| e.to_string());
        }
        if let Err(e) = r.and_then(|_| self.engine.start_virtualcam()) {
            self.info(tr("Output.StartVirtualCamFailed"), e);
        }
    }

    fn vcam_config(&self) -> VcamConfig {
        let c = self.engine.shared.collection.lock();
        let mut v = VcamConfig { kind: 0, scene: c.current_scene.clone(), source: String::new() };
        match obsr_win::engine::VCAM_SOURCE.lock().as_deref() {
            None => {}
            Some(PREVIEW) => v.kind = 1,
            Some(n) if c.scenes.iter().any(|s| s.name == n) => {
                v.kind = 2;
                v.scene = n.into();
            }
            Some(n) => {
                v.kind = 3;
                v.source = n.into();
            }
        }
        v
    }

    pub(super) fn vcam_window(&mut self, ctx: &egui::Context) {
        let Some(mut v) = self.vcam_dialog.take() else { return };
        let (scenes, sources): (Vec<String>, Vec<String>) = {
            let c = self.engine.shared.collection.lock();
            (
                c.scene_order.clone(),
                c.sources
                    .iter()
                    .filter(|s| s.kind == SourceKind::Input && !s.id.starts_with("wasapi_"))
                    .map(|s| s.name.clone())
                    .collect(),
            )
        };
        let mut done = None;
        egui::Modal::new(egui::Id::unique("vcam_config")).show(ctx, |ui| {
            ui.set_width(380.0);
            ui.heading(tr("Basic.VCam.VirtualCamera"));
            let kinds = [
                "Basic.VCam.OutputType.Program",
                "StudioMode.Preview",
                "Basic.Scene",
                "Basic.Main.Source",
            ];
            super::propview::row(ui, tr("Basic.VCam.OutputType"), |ui| {
                egui::ComboBox::from_id_salt("vcam_kind").width(200.0).selected_text(tr(kinds[v.kind])).show_ui(ui, |ui| {
                    for (i, k) in kinds.iter().enumerate() {
                        ui.selectable_value(&mut v.kind, i, tr(k));
                    }
                });
            });
            super::propview::row(ui, tr("Basic.VCam.OutputSelection"), |ui| {
                let none = tr("Basic.VCam.OutputSelection.NoSelection").to_string();
                let (list, cur) = match v.kind {
                    2 => (&scenes[..], &mut v.scene),
                    3 => (&sources[..], &mut v.source),
                    _ => {
                        ui.add_enabled_ui(false, |ui| {
                            egui::ComboBox::from_id_salt("vcam_none").width(200.0).selected_text(none).show_ui(ui, |_| {});
                        });
                        return;
                    }
                };
                if !list.contains(cur) {
                    *cur = list.first().cloned().unwrap_or_default();
                }
                egui::ComboBox::from_id_salt("vcam_sel").width(200.0).selected_text(cur.clone()).show_ui(ui, |ui| {
                    for n in list {
                        ui.selectable_value(cur, n.clone(), n);
                    }
                });
            });
            if self.engine.virtualcam_active() {
                ui.label(tr("Basic.VCam.RestartWarning"));
            }
            ui.horizontal(|ui| {
                if ui.button(tr("OK")).clicked() {
                    done = Some(true);
                }
                if ui.button(tr("Cancel")).clicked() {
                    done = Some(false);
                }
            });
        });
        match done {
            None => self.vcam_dialog = Some(v),
            Some(false) => {}
            Some(true) => {
                let (sel, js) = match v.kind {
                    1 => (Some(PREVIEW.to_string()), serde_json::json!({"type2": 1})),
                    2 => (Some(v.scene.clone()), serde_json::json!({"type2": 2, "scene": v.scene})),
                    3 => (Some(v.source.clone()), serde_json::json!({"type2": 3, "source": v.source})),
                    _ => (None, serde_json::json!({"type2": 0})),
                };
                *obsr_win::engine::VCAM_SOURCE.lock() = sel;
                self.with_coll(|c| c.extra.insert("virtual-camera".into(), js));
            }
        }
    }
}
