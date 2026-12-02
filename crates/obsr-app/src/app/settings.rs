//! Settings dialog laid out like OBSBasicSettings.ui: page list with icons
//! on the left, group boxes on the right, OK / キャンセル / 適用 at the bottom.
//! Opens as its own OS window, like OBS.

use super::*;
use crate::icons;
use crate::locale::tr;
use crate::theme::*;
use eframe::egui::{Align, Layout, RichText, StrokeKind, Ui};

const PAGES: [(&str, fn() -> egui::ImageSource<'static>); 9] = [
    ("Basic.Settings.General", icons::set_general),
    ("Basic.Settings.Appearance", icons::set_appearance),
    ("Basic.Settings.Stream", icons::set_stream),
    ("Basic.Settings.Output", icons::set_output),
    ("Basic.Settings.Audio", icons::set_audio),
    ("Basic.Settings.Video", icons::set_video),
    ("Basic.Settings.Hotkeys", icons::set_hotkeys),
    ("Basic.Settings.Accessibility", icons::set_accessibility),
    ("Basic.Settings.Advanced", icons::set_advanced),
];

/// QGroupBox in Yami: base-coloured rounded box with a bold title.
pub(super) fn group(ui: &mut Ui, title: &str, body: impl FnOnce(&mut Ui)) {
    egui::Frame::new()
        .fill(BG_BASE())
        .corner_radius(RADIUS)
        .inner_margin(egui::Margin {
            left: 10,
            right: 10,
            top: 6,
            bottom: 10,
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(title).font(egui::FontId::new(FONT_BASE(), bold())));
            ui.add_space(6.0);
            body(ui);
        });
    ui.add_space(6.0);
}

/// Two-column form row (QFormLayout): right-aligned label, field.
pub(super) fn form_row(ui: &mut Ui, label: &str, field: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        let w = 200.0;
        ui.allocate_ui_with_layout(
            EVec2::new(w, 24.0),
            Layout::right_to_left(Align::Center),
            |ui| {
                ui.label(label);
            },
        );
        ui.add_space(8.0);
        field(ui);
    });
}

impl App {
    pub(super) fn settings_window(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.settings.take() else {
            return;
        };
        let mut result = 0u8; // 1 = OK, 2 = cancel, 3 = apply
        let out_devices = self.out_devices.clone();
        let in_devices = self.in_devices.clone();
        if self.opened_dialogs.insert("settings".into()) {
            ctx.send_viewport_cmd_to(
                egui::ViewportId::from_hash_of("obs-settings"),
                egui::ViewportCommand::Focus,
            );
        }
        let closed = ctx.show_viewport_immediate(
            egui::ViewportId::from_hash_of("obs-settings"),
            egui::ViewportBuilder::default()
                .with_title(tr("Settings"))
                .with_minimize_button(false)
                .with_maximize_button(false)
                .with_taskbar(false)
                .with_active(true)
                .with_inner_size([900.0, 640.0])
                .with_min_inner_size([700.0, 480.0]),
            |ui, _| {
                let ctx = ui.ctx().clone();
                egui::Panel::bottom("settings-buttons")
                    .frame(egui::Frame::new().fill(BG_WINDOW()).inner_margin(8))
                    .show_separator_line(false)
                    .show(ui, |ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            for (k, v) in [("Apply", 3u8), ("Cancel", 2), ("OK", 1)] {
                                if ui
                                    .add(egui::Button::new(tr(k)).min_size(EVec2::new(90.0, 26.0)))
                                    .clicked()
                                {
                                    result = v;
                                }
                            }
                        });
                    });
                egui::Panel::left("settings-pages")
                    .exact_size(170.0)
                    .frame(
                        egui::Frame::new()
                            .fill(BG_WINDOW())
                            .inner_margin(egui::Margin::same(6)),
                    )
                    .show_separator_line(false)
                    .show(ui, |ui| {
                        egui::Frame::new()
                            .fill(BG_BASE())
                            .corner_radius(RADIUS)
                            .inner_margin(3)
                            .show(ui, |ui| {
                                ui.set_min_height(ui.available_height());
                                ui.spacing_mut().item_spacing.y = 1.0;
                                for (i, (key, icon)) in PAGES.iter().enumerate() {
                                    let (r, resp) = docks::list_item(
                                        ui,
                                        d.tab as usize == i,
                                        ui.scope_id().with(("page", i)),
                                    );
                                    icons::img(icon(), 16.0).paint_at(
                                        ui,
                                        Rect::from_min_size(
                                            Pos2::new(r.min.x + 8.0, r.center().y - 8.0),
                                            EVec2::splat(16.0),
                                        ),
                                    );
                                    ui.painter().text(
                                        Pos2::new(r.min.x + 32.0, r.center().y),
                                        egui::Align2::LEFT_CENTER,
                                        tr(key),
                                        egui::FontId::proportional(FONT_BASE()),
                                        TEXT(),
                                    );
                                    if resp.clicked() {
                                        d.tab = i as u8;
                                    }
                                }
                            });
                    });
                egui::CentralPanel::default()
                    .frame(
                        egui::Frame::new()
                            .fill(BG_WINDOW())
                            .inner_margin(egui::Margin::same(6)),
                    )
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .auto_shrink(false)
                            .show(ui, |ui| {
                                settings_page(ui, &mut d, &out_devices, &in_devices);
                            });
                    });
                ctx.input(|i| i.viewport().close_requested())
            },
        );
        if result == 1 || result == 3 {
            self.apply_settings(&d);
        }
        if result == 1 || result == 2 || closed {
            self.opened_dialogs.remove("settings");
            return;
        }
        self.settings = Some(d);
    }

    pub(super) fn apply_settings(&mut self, d: &SettingsDraft) {
        let cur = self.engine.shared.profile.lock().clone();
        let mut live = d.profile.clone();
        // video changes need a restart (same as OBS while outputs are active)
        live.base_width = cur.base_width;
        live.base_height = cur.base_height;
        live.output_width = cur.output_width;
        live.output_height = cur.output_height;
        live.fps_num = cur.fps_num;
        live.fps_den = cur.fps_den;
        // HDR on/off (colour format, Rec. 2100) needs a restart too
        if d.profile.is_hdr() != cur.is_hdr() {
            live.color_space = cur.color_space.clone();
            live.color_format = cur.color_format.clone();
            self.msg("HDR の切り替えは再起動後に反映されます");
        }
        // audio format changes need a restart too
        live.sample_rate = cur.sample_rate;
        live.channels = cur.channels;
        let mut saved = d.profile.clone();
        saved.meter_decay = [23.53, 11.76, 8.57][d.meters.0.clamp(0, 2) as usize];
        saved.peak_meter = d.meters.1.max(0) as u32;
        live.meter_decay = saved.meter_decay;
        live.peak_meter = saved.peak_meter;
        *self.engine.shared.profile.lock() = live;
        *self.engine.shared.encoder.lock() = VideoEncoder::from_obs_id(&d.profile.stream_encoder);
        *self.engine.shared.monitoring_device.lock() = d.monitoring.clone();
        if let Err(e) = self.paths.save_profile(&saved) {
            self.msg(format!("設定を保存できません: {e}"));
        }
        // Settings → Audio → global devices (scene collection's DesktopAudioDevice1...)
        {
            let mut c = self.engine.shared.collection.lock();
            let names = [
                "Basic.DesktopDevice1",
                "Basic.DesktopDevice2",
                "Basic.AuxDevice1",
                "Basic.AuxDevice2",
                "Basic.AuxDevice3",
                "Basic.AuxDevice4",
            ];
            let mut changed = false;
            for (i, key) in obsr_core::collection::GLOBAL_AUDIO_KEYS.iter().enumerate() {
                let want = &d.global_audio[i];
                let pos = c.global_audio.iter().position(|(k, _)| k == key);
                match (pos, want.as_str()) {
                    (Some(p), "disabled") => {
                        c.global_audio.remove(p);
                        changed = true;
                    }
                    (Some(p), id) => {
                        let s = &mut c.global_audio[p].1;
                        if s.settings.get("device_id").and_then(|v| v.as_str()) != Some(id) {
                            s.settings.insert("device_id".into(), id.into());
                            changed = true;
                        }
                    }
                    (None, "disabled") => {}
                    (None, id) => {
                        let kind = if i < 2 {
                            "wasapi_output_capture"
                        } else {
                            "wasapi_input_capture"
                        };
                        let mut s = obsr_core::Source::new(kind, tr(names[i]));
                        s.settings.insert("device_id".into(), id.into());
                        c.global_audio.push((key.to_string(), s));
                        changed = true;
                    }
                }
            }
            if changed {
                self.dirty = true;
            }
        }
        obsr_win::d3d::ADAPTER_IDX.store(d.adapter.max(0) as u32, Ordering::Relaxed);
        self.paths.save_adapter(d.adapter.max(0) as u32);
        self.paths.save_hotkeys(&d.hotkeys);
        self.general.hotkey_focus = d.general.hotkey_focus.clone();
        self.apply_hotkeys(&d.hotkeys);
        self.paths.save_websocket(&d.websocket);
        self.paths.save_general(&d.general);
        if self.general.theme != d.general.theme {
            crate::theme::request(&d.general.theme);
        }
        crate::theme::set_appearance(d.general.font_scale, d.general.density);
        obsr_win::wasapi::DISABLE_DUCKING.store(d.general.disable_ducking, Ordering::Relaxed);
        obsr_win::browser::HW_ACCEL.store(d.general.browser_hwaccel, Ordering::Relaxed);
        if self.general.priority != d.general.priority {
            obsr_win::engine::set_process_priority(&d.general.priority);
        }
        self.general = d.general.clone();
        self.apply_websocket(&d.websocket);
    }
}

fn settings_page(
    ui: &mut Ui,
    d: &mut SettingsDraft,
    out_devices: &[wasapi::AudioDevice],
    in_devices: &[wasapi::AudioDevice],
) {
    use super::setpages::*;
    match d.tab {
        0 => page_general(ui, d),
        1 => page_appearance(ui, d),
        2 => page_stream(ui, d),
        3 => page_output(ui, d),
        4 => page_audio(ui, d, out_devices, in_devices),
        5 => page_video(ui, d),
        6 => page_hotkeys(ui, d),
        7 => page_accessibility(ui, d),
        _ => {
            let adapters = d.adapters.clone();
            page_advanced(ui, d, &adapters)
        }
    }
    let _ = StrokeKind::Inside;
}
