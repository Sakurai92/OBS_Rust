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
            ui.label(RichText::new(title).font(egui::FontId::new(FONT_BASE, bold())));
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
                                        egui::FontId::proportional(FONT_BASE),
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
                                settings_page(ui, &mut d, &out_devices);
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
        *self.engine.shared.profile.lock() = live;
        *self.engine.shared.encoder.lock() = d.encoder;
        *self.engine.shared.monitoring_device.lock() = d.monitoring.clone();
        if let Err(e) = self.paths.save_profile(&d.profile, d.encoder.obs_id()) {
            self.msg(format!("設定を保存できません: {e}"));
        }
        self.paths.save_hotkeys(&d.hotkeys);
        self.apply_hotkeys(&d.hotkeys);
        self.paths.save_websocket(&d.websocket);
        self.paths.save_general(&d.general);
        if self.general.theme != d.general.theme {
            crate::theme::request(&d.general.theme);
        }
        if self.general.priority != d.general.priority {
            obsr_win::engine::set_process_priority(&d.general.priority);
        }
        self.general = d.general.clone();
        self.apply_websocket(&d.websocket);
    }
}

fn settings_page(ui: &mut Ui, d: &mut SettingsDraft, out_devices: &[wasapi::AudioDevice]) {
    let p = &mut d.profile;
    match d.tab {
        0 => {
            let g = &mut d.general;
            let indent = |ui: &mut Ui, v: &mut bool, key: &str, enabled: bool| {
                ui.horizontal(|ui| {
                    ui.add_space(208.0);
                    ui.add_enabled(enabled, egui::Checkbox::new(v, tr(key)));
                });
            };
            group(ui, tr("Basic.Settings.General"), |ui| {
                form_row(ui, tr("Basic.Settings.General.Language"), |ui| {
                    egui::ComboBox::from_id_salt("lang")
                        .width(ui.available_width() - 10.0)
                        .selected_text("日本語")
                        .show_ui(ui, |ui| {
                            let _ = ui.selectable_label(true, "日本語");
                        });
                });
                indent(
                    ui,
                    &mut g.open_stats_on_startup,
                    "Basic.Settings.General.OpenStatsOnStartup",
                    true,
                );
                indent(
                    ui,
                    &mut g.hide_from_capture,
                    "Basic.Settings.General.HideOBSWindowsFromCapture",
                    true,
                );
            });
            group(ui, tr("Basic.Settings.Output"), |ui| {
                indent(
                    ui,
                    &mut g.warn_start_stream,
                    "Basic.Settings.General.WarnBeforeStartingStream",
                    true,
                );
                indent(
                    ui,
                    &mut g.warn_stop_stream,
                    "Basic.Settings.General.WarnBeforeStoppingStream",
                    true,
                );
                indent(
                    ui,
                    &mut g.warn_stop_record,
                    "Basic.Settings.General.WarnBeforeStoppingRecord",
                    true,
                );
                indent(
                    ui,
                    &mut g.record_when_streaming,
                    "Basic.Settings.General.RecordWhenStreaming",
                    true,
                );
                let rws = g.record_when_streaming;
                indent(
                    ui,
                    &mut g.keep_recording,
                    "Basic.Settings.General.KeepRecordingWhenStreamStops",
                    rws,
                );
                let rb = d.profile.replay_buffer_enabled;
                indent(
                    ui,
                    &mut g.replay_when_streaming,
                    "Basic.Settings.General.ReplayBufferWhileStreaming",
                    rb,
                );
                let rbs = rb && g.replay_when_streaming;
                indent(
                    ui,
                    &mut g.keep_replay,
                    "Basic.Settings.General.KeepReplayBufferStreamStops",
                    rbs,
                );
            });
            group(ui, tr("Basic.Settings.General.Snapping"), |ui| {
                indent(ui, &mut g.snapping, "Enable", true);
                let on = g.snapping;
                form_row(ui, tr("Basic.Settings.General.SnapDistance"), |ui| {
                    ui.spacing_mut().interact_size = EVec2::new(ui.available_width() - 10.0, 28.0);
                    ui.add_enabled(
                        on,
                        egui::DragValue::new(&mut g.snap_distance)
                            .range(1.0..=100.0)
                            .speed(0.5)
                            .fixed_decimals(1),
                    );
                });
                indent(
                    ui,
                    &mut g.screen_snapping,
                    "Basic.Settings.General.ScreenSnapping",
                    on,
                );
                indent(
                    ui,
                    &mut g.source_snapping,
                    "Basic.Settings.General.SourceSnapping",
                    on,
                );
                indent(
                    ui,
                    &mut g.center_snapping,
                    "Basic.Settings.General.CenterSnapping",
                    on,
                );
            });
            group(ui, tr("Basic.Settings.General.Projectors"), |ui| {
                indent(
                    ui,
                    &mut g.projector_on_top,
                    "Basic.Settings.General.ProjectorAlwaysOnTop",
                    true,
                );
            });
        }
        1 => {
            let g = &mut d.general;
            group(ui, tr("Basic.Settings.Appearance.General"), |ui| {
                form_row(ui, tr("Basic.Settings.Appearance.General.Theme"), |ui| {
                    egui::ComboBox::from_id_salt("theme")
                        .width(ui.available_width() - 10.0)
                        .selected_text("Yami")
                        .show_ui(ui, |ui| {
                            let _ = ui.selectable_label(true, "Yami");
                        });
                });
                form_row(ui, tr("Basic.Settings.Appearance.General.Variant"), |ui| {
                    let cur = crate::theme::THEMES
                        .iter()
                        .find(|t| t.0 == g.theme)
                        .map(|t| t.1)
                        .unwrap_or("Yami");
                    egui::ComboBox::from_id_salt("variant")
                        .width(ui.available_width() - 10.0)
                        .selected_text(cur)
                        .show_ui(ui, |ui| {
                            for (id, name) in crate::theme::THEMES {
                                if ui.selectable_label(g.theme == id, name).clicked() {
                                    g.theme = id.to_string();
                                }
                            }
                        });
                });
            });
        }
        2 => {
            group(ui, tr("Basic.Settings.Stream.Destination"), |ui| {
                let custom = tr("Basic.Settings.Stream.ServiceCustomServer").to_string();
                form_row(ui, tr("Basic.AutoConfig.StreamPage.Service"), |ui| {
                    let cur = if p.stream_service.is_empty() {
                        custom.clone()
                    } else {
                        p.stream_service.clone()
                    };
                    egui::ComboBox::from_id_salt("svc")
                        .width(ui.available_width() - 10.0)
                        .height(420.0)
                        .selected_text(cur)
                        .show_ui(ui, |ui| {
                            if ui
                                .selectable_label(p.stream_service.is_empty(), &custom)
                                .clicked()
                            {
                                p.stream_service.clear();
                            }
                            ui.separator();
                            // common services first, then the rest (OBS' "すべて表示...")
                            for common in [true, false] {
                                for svc in
                                    crate::services::all().iter().filter(|x| x.common == common)
                                {
                                    if ui
                                        .selectable_label(p.stream_service == svc.name, &svc.name)
                                        .clicked()
                                    {
                                        p.stream_service = svc.name.clone();
                                        p.stream_server =
                                            crate::services::resolve_url(&svc.name, "auto");
                                    }
                                }
                                if common {
                                    ui.separator();
                                }
                            }
                        });
                });
                match crate::services::find(&p.stream_service) {
                    Some(svc) => {
                        form_row(ui, tr("Basic.AutoConfig.StreamPage.Server"), |ui| {
                            let label = svc
                                .servers
                                .iter()
                                .find(|(_, u)| *u == p.stream_server)
                                .map(|(n, _)| n.clone())
                                .unwrap_or(p.stream_server.clone());
                            egui::ComboBox::from_id_salt("svc-server")
                                .width(ui.available_width() - 10.0)
                                .selected_text(label)
                                .show_ui(ui, |ui| {
                                    for (n, u) in &svc.servers {
                                        if u == "auto" {
                                            continue;
                                        }
                                        if ui.selectable_label(p.stream_server == *u, n).clicked() {
                                            p.stream_server = u.clone();
                                        }
                                    }
                                });
                        });
                    }
                    None => {
                        form_row(ui, tr("Basic.AutoConfig.StreamPage.Server"), |ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut p.stream_server)
                                    .hint_text("rtmp://… / srt://… / https://…（WHIP）")
                                    .desired_width(ui.available_width() - 10.0),
                            );
                        });
                    }
                }
                form_row(ui, tr("Basic.AutoConfig.StreamPage.StreamKey"), |ui| {
                    let link = crate::services::find(&p.stream_service)
                        .and_then(|x| x.stream_key_link.clone());
                    let w = ui.available_width() - if link.is_some() { 170.0 } else { 10.0 };
                    ui.add(
                        egui::TextEdit::singleline(&mut p.stream_key)
                            .password(true)
                            .desired_width(w),
                    );
                    if let Some(l) = link {
                        if ui
                            .button(tr("Basic.AutoConfig.StreamPage.GetStreamKey"))
                            .clicked()
                        {
                            let _ = std::process::Command::new("explorer").arg(l).spawn();
                        }
                    }
                });
            });
        }
        3 => {
            group(ui, tr("Basic.Settings.Output.Adv.Streaming"), |ui| {
                form_row(ui, tr("Basic.Settings.Output.VideoBitrate"), |ui| {
                    ui.add(
                        egui::DragValue::new(&mut p.video_bitrate_kbps)
                            .range(200..=100000)
                            .suffix(" Kbps")
                            .speed(50),
                    );
                });
                form_row(ui, tr("Basic.Settings.Output.Encoder.Video"), |ui| {
                    egui::ComboBox::from_id_salt("enc")
                        .width(320.0)
                        .selected_text(d.encoder.label())
                        .show_ui(ui, |ui| {
                            for e in VideoEncoder::ALL {
                                ui.selectable_value(&mut d.encoder, e, e.label());
                            }
                        });
                });
                form_row(ui, tr("Basic.Settings.Output.Adv.Encoder"), |ui| {
                    egui::ComboBox::from_id_salt("rc")
                        .width(120.0)
                        .selected_text(p.rate_control.clone())
                        .show_ui(ui, |ui| {
                            for r in ["CBR", "VBR", "CQP"] {
                                ui.selectable_value(&mut p.rate_control, r.to_string(), r);
                            }
                        });
                    if p.rate_control == "CQP" {
                        ui.label("CQ");
                        ui.add(egui::DragValue::new(&mut p.cqp).range(0..=51));
                    }
                });
                form_row(ui, "キーフレーム間隔 (0=自動)", |ui| {
                    ui.add(
                        egui::DragValue::new(&mut p.keyint_sec)
                            .range(0..=20)
                            .suffix(" s"),
                    );
                });
                form_row(
                    ui,
                    tr("Basic.Settings.Output.EncoderPreset").trim_end_matches(':'),
                    |ui| {
                        let x264 = d.encoder == VideoEncoder::X264;
                        let opts: Vec<(&str, &str)> = if x264 {
                            vec![
                                ("ultrafast", "ultrafast"),
                                ("superfast", "superfast"),
                                ("veryfast", "veryfast (既定値)"),
                                ("faster", "faster"),
                                ("fast", "fast"),
                                ("medium", "medium"),
                                ("slow", "slow"),
                            ]
                        } else {
                            vec![
                                ("p1", "P1: 最速 (最低品質)"),
                                ("p2", "P2: より高速 (低品質)"),
                                ("p3", "P3: 高速 (低品質)"),
                                ("p4", "P4: 中速 (中品質)"),
                                ("p5", "P5: 低速 (高品質)"),
                                ("p6", "P6: より低速 (より高品質)"),
                                ("p7", "P7: 最低速 (最高品質)"),
                            ]
                        };
                        let cur = opts
                            .iter()
                            .find(|o| o.0 == p.preset)
                            .map(|o| o.1)
                            .unwrap_or(if x264 {
                                "veryfast (既定値)"
                            } else {
                                "P5: 低速 (高品質)"
                            });
                        egui::ComboBox::from_id_salt("preset")
                            .width(220.0)
                            .selected_text(cur)
                            .show_ui(ui, |ui| {
                                for (v, l) in &opts {
                                    ui.selectable_value(&mut p.preset, v.to_string(), *l);
                                }
                            });
                    },
                );
                form_row(ui, "最大Bフレーム", |ui| {
                    ui.add(egui::DragValue::new(&mut p.bframes).range(0..=4));
                });
                form_row(ui, "プロファイル", |ui| {
                    egui::ComboBox::from_id_salt("profile")
                        .width(120.0)
                        .selected_text(p.h264_profile.clone())
                        .show_ui(ui, |ui| {
                            for v in ["high", "main", "baseline"] {
                                ui.selectable_value(&mut p.h264_profile, v.to_string(), v);
                            }
                        });
                });
                form_row(ui, tr("Basic.Settings.Output.AudioBitrate"), |ui| {
                    egui::ComboBox::from_id_salt("ab")
                        .width(120.0)
                        .selected_text(format!("{}", p.audio_bitrate_kbps))
                        .show_ui(ui, |ui| {
                            for b in [64u32, 96, 128, 160, 192, 256, 320] {
                                ui.selectable_value(&mut p.audio_bitrate_kbps, b, b.to_string());
                            }
                        });
                });
            });
            group(ui, tr("Basic.Settings.Output.Adv.Recording"), |ui| {
                form_row(ui, tr("Basic.Settings.Output.Simple.SavePath"), |ui| {
                    ui.add(egui::TextEdit::singleline(&mut p.rec_path).desired_width(320.0));
                    if ui.button(tr("Browse")).clicked() {
                        if let Some(f) = rfd::FileDialog::new().pick_folder() {
                            p.rec_path = f.display().to_string();
                        }
                    }
                });
                form_row(
                    ui,
                    tr("Basic.Settings.Output.Simple.RecordingQuality"),
                    |ui| {
                        ui.label(tr("Basic.Settings.Output.Simple.RecordingQuality.Stream"));
                    },
                );
                form_row(ui, tr("Basic.Settings.Output.Format"), |ui| {
                    let label = |f: &str| match f {
                        "mkv" => "Matroska Video (.mkv)",
                        "hybrid_mp4" => "Hybrid MP4 (.mp4)",
                        "mp4" => "MPEG-4 (.mp4)",
                        "mov" => "QuickTime (.mov)",
                        "flv" => "Flash Video (.flv)",
                        "ts" => "MPEG-TS (.ts)",
                        _ => "?",
                    };
                    egui::ComboBox::from_id_salt("fmt")
                        .width(220.0)
                        .selected_text(label(&p.rec_format))
                        .show_ui(ui, |ui| {
                            for f in ["mkv", "hybrid_mp4", "mp4", "mov", "flv", "ts"] {
                                ui.selectable_value(&mut p.rec_format, f.to_string(), label(f));
                            }
                        });
                });
                ui.checkbox(
                    &mut p.split_file,
                    tr("Basic.Settings.Output.EnableSplitFile"),
                );
                if p.split_file {
                    form_row(ui, "", |ui| {
                        ui.radio_value(
                            &mut p.split_by_size,
                            false,
                            tr("Basic.Settings.Output.SplitFile.TypeTime"),
                        );
                        ui.radio_value(
                            &mut p.split_by_size,
                            true,
                            tr("Basic.Settings.Output.SplitFile.TypeSize"),
                        );
                    });
                    if p.split_by_size {
                        form_row(ui, tr("Basic.Settings.Output.SplitFile.Size"), |ui| {
                            ui.add(
                                egui::DragValue::new(&mut p.split_mb)
                                    .range(20..=1048576)
                                    .suffix(" MB"),
                            );
                        });
                    } else {
                        form_row(ui, tr("Basic.Settings.Output.SplitFile.Time"), |ui| {
                            ui.add(
                                egui::DragValue::new(&mut p.split_minutes)
                                    .range(1..=525600)
                                    .suffix(" min"),
                            );
                        });
                    }
                }
            });
            group(ui, "リプレイバッファ", |ui| {
                ui.checkbox(
                    &mut p.replay_buffer_enabled,
                    tr("Basic.Settings.Output.UseReplayBuffer"),
                );
                if p.replay_buffer_enabled {
                    form_row(
                        ui,
                        tr("Basic.Settings.Output.ReplayBuffer.SecondsMax"),
                        |ui| {
                            ui.add(
                                egui::DragValue::new(&mut p.replay_buffer_seconds)
                                    .range(5..=21600)
                                    .suffix(" s"),
                            );
                        },
                    );
                }
            });
        }
        4 => {
            group(ui, tr("Basic.Settings.General"), |ui| {
                form_row(ui, tr("Basic.Settings.Audio.SampleRate"), |ui| {
                    ui.label(format!("{} kHz", p.sample_rate as f32 / 1000.0));
                });
                form_row(ui, tr("Basic.Settings.Audio.Channels"), |ui| {
                    egui::ComboBox::from_id_salt("channels")
                        .selected_text(if p.channels == 1 {
                            "モノラル"
                        } else {
                            "ステレオ"
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut p.channels, 1, "モノラル");
                            ui.selectable_value(&mut p.channels, 2, "ステレオ");
                        });
                });
                form_row(ui, tr("Basic.Settings.Audio.SampleRate"), |ui| {
                    egui::ComboBox::from_id_salt("srate")
                        .selected_text(format!("{} kHz", p.sample_rate as f32 / 1000.0))
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut p.sample_rate, 44100, "44.1 kHz");
                            ui.selectable_value(&mut p.sample_rate, 48000, "48 kHz");
                        });
                });
                ui.label(RichText::new(tr("Basic.Settings.ProgramRestart")).color(YELLOW2));
            });
        }
        5 => {
            group(ui, tr("Basic.Settings.Video"), |ui| {
                let res = |ui: &mut Ui, w: &mut u32, h: &mut u32| {
                    ui.add(egui::DragValue::new(w).range(16..=8192));
                    ui.label("x");
                    ui.add(egui::DragValue::new(h).range(16..=8192));
                };
                form_row(ui, tr("Basic.Settings.Video.BaseResolution"), |ui| {
                    res(ui, &mut p.base_width, &mut p.base_height)
                });
                form_row(ui, tr("Basic.Settings.Video.ScaledResolution"), |ui| {
                    res(ui, &mut p.output_width, &mut p.output_height)
                });
                form_row(ui, tr("Basic.Settings.Video.DownscaleFilter"), |ui| {
                    let label = |s: &str| match s {
                        "bilinear" => tr("Basic.Settings.Video.DownscaleFilter.Bilinear"),
                        "lanczos" => tr("Basic.Settings.Video.DownscaleFilter.Lanczos"),
                        "area" => tr("Basic.Settings.Video.DownscaleFilter.Area"),
                        _ => tr("Basic.Settings.Video.DownscaleFilter.Bicubic"),
                    };
                    egui::ComboBox::from_id_salt("downscale")
                        .width(360.0)
                        .selected_text(label(&p.scale_type))
                        .show_ui(ui, |ui| {
                            for v in ["bilinear", "area", "bicubic", "lanczos"] {
                                ui.selectable_value(&mut p.scale_type, v.to_string(), label(v));
                            }
                        });
                });
                form_row(ui, tr("Basic.Settings.Video.FPSCommon"), |ui| {
                    let now = format!("{:.2}", p.fps_num as f64 / p.fps_den.max(1) as f64);
                    egui::ComboBox::from_id_salt("fps")
                        .width(120.0)
                        .selected_text(now)
                        .show_ui(ui, |ui| {
                            for (n, dd, l) in [
                                (10, 1, "10"),
                                (20, 1, "20"),
                                (24000, 1001, "23.976"),
                                (24, 1, "24"),
                                (25, 1, "25"),
                                (30000, 1001, "29.97"),
                                (30, 1, "30"),
                                (48, 1, "48"),
                                (50, 1, "50"),
                                (60000, 1001, "59.94"),
                                (60, 1, "60"),
                            ] {
                                if ui
                                    .selectable_label(p.fps_num == n && p.fps_den == dd, l)
                                    .clicked()
                                {
                                    p.fps_num = n;
                                    p.fps_den = dd;
                                }
                            }
                        });
                });
                ui.add_space(4.0);
                ui.label(RichText::new(tr("Basic.Settings.ProgramRestart")).color(YELLOW2));
            });
        }
        6 => {
            group(ui, tr("Basic.Settings.Hotkeys"), |ui| {
                ui.label(
                    RichText::new("例: Ctrl+Shift+R、F9、Alt+1（ゲーム中でも使えます）")
                        .color(TEXT_MUTED()),
                );
                ui.add_space(4.0);
                form_row(ui, tr("Basic.Settings.Hotkeys.Filter"), |ui| {
                    ui.add(egui::TextEdit::singleline(&mut d.hotkey_filter).desired_width(300.0));
                });
                ui.separator();
                let filter = d.hotkey_filter.to_lowercase();
                for (action, combo) in d.hotkeys.iter_mut() {
                    let label = hotkey_label(action);
                    if !filter.is_empty() && !label.to_lowercase().contains(&filter) {
                        continue;
                    }
                    form_row(ui, &label, |ui| {
                        ui.add(egui::TextEdit::singleline(combo).desired_width(220.0));
                    });
                }
            });
        }
        7 => {
            group(ui, tr("Basic.Settings.Accessibility"), |ui| {
                ui.label("色の設定は Yami テーマの既定値を使用しています。");
            });
        }
        _ => {
            {
                let p = &mut d.profile;
                group(ui, tr("Basic.Settings.Video"), |ui| {
                    form_row(ui, tr("Basic.Settings.Advanced.Video.ColorFormat"), |ui| {
                        ui.label("NV12 (8-bit, 4:2:0, 2 planes)");
                    });
                    form_row(ui, tr("Basic.Settings.Advanced.Video.ColorSpace"), |ui| {
                        egui::ComboBox::from_id_salt("cspace")
                            .selected_text(match p.color_space.as_str() {
                                "601" => "Rec. 601",
                                "sRGB" => "sRGB",
                                _ => "Rec. 709",
                            })
                            .show_ui(ui, |ui| {
                                for (v, l) in
                                    [("sRGB", "sRGB"), ("709", "Rec. 709"), ("601", "Rec. 601")]
                                {
                                    ui.selectable_value(&mut p.color_space, v.to_string(), l);
                                }
                            });
                    });
                    form_row(ui, tr("Basic.Settings.Advanced.Video.ColorRange"), |ui| {
                        egui::ComboBox::from_id_salt("crange")
                            .selected_text(if p.full_range {
                                tr("Basic.Settings.Advanced.Video.ColorRange.Full")
                            } else {
                                tr("Basic.Settings.Advanced.Video.ColorRange.Partial")
                            })
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut p.full_range,
                                    false,
                                    tr("Basic.Settings.Advanced.Video.ColorRange.Partial"),
                                );
                                ui.selectable_value(
                                    &mut p.full_range,
                                    true,
                                    tr("Basic.Settings.Advanced.Video.ColorRange.Full"),
                                );
                            });
                    });
                });
            }
            group(ui, tr("Basic.Settings.Audio"), |ui| {
                form_row(
                    ui,
                    tr("Basic.Settings.Advanced.Audio.MonitoringDevice"),
                    |ui| {
                        let cur = if d.monitoring == "default" {
                            tr("Basic.Settings.Advanced.Audio.MonitoringDevice.Default").to_string()
                        } else {
                            out_devices
                                .iter()
                                .find(|x| x.id == d.monitoring)
                                .map(|x| x.name.clone())
                                .unwrap_or(d.monitoring.clone())
                        };
                        egui::ComboBox::from_id_salt("mon")
                            .selected_text(cur)
                            .width(320.0)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut d.monitoring,
                                    "default".to_string(),
                                    tr("Basic.Settings.Advanced.Audio.MonitoringDevice.Default"),
                                );
                                for x in out_devices {
                                    ui.selectable_value(&mut d.monitoring, x.id.clone(), &x.name);
                                }
                            });
                    },
                );
            });
            group(ui, "録画", |ui| {
                let p = &mut d.profile;
                form_row(
                    ui,
                    tr("Basic.Settings.Output.Adv.Recording.Filename"),
                    |ui| {
                        ui.add(egui::TextEdit::singleline(&mut p.filename_format).desired_width(300.0))
                        .on_hover_text("%CCYY 年 / %MM 月 / %DD 日 / %hh 時 / %mm 分 / %ss 秒 / %FPS / %CRES / %ORES");
                    },
                );
                ui.checkbox(
                    &mut p.overwrite,
                    tr("Basic.Settings.Output.Adv.Recording.OverwriteIfExists"),
                );
                ui.checkbox(
                    &mut p.auto_remux,
                    crate::locale::trf("Basic.Settings.Advanced.AutoRemux", &["mp4"]),
                );
            });
            group(ui, tr("Basic.Settings.Output.Reconnect"), |ui| {
                let p = &mut d.profile;
                ui.checkbox(&mut p.reconnect, tr("Enable"));
                form_row(ui, tr("Basic.Settings.Output.RetryDelay"), |ui| {
                    ui.add_enabled(
                        p.reconnect,
                        egui::DragValue::new(&mut p.retry_delay)
                            .range(1..=30)
                            .suffix(" s"),
                    );
                });
                form_row(ui, tr("Basic.Settings.Output.MaxRetries"), |ui| {
                    ui.add_enabled(
                        p.reconnect,
                        egui::DragValue::new(&mut p.max_retries).range(1..=10000),
                    );
                });
            });
            group(
                ui,
                tr("Basic.Settings.Advanced.General.ProcessPriority"),
                |ui| {
                    let g = &mut d.general;
                    egui::ComboBox::from_id_salt("prio")
                        .selected_text(tr(&format!(
                            "Basic.Settings.Advanced.General.ProcessPriority.{}",
                            g.priority
                        )))
                        .show_ui(ui, |ui| {
                            for v in ["High", "AboveNormal", "Normal", "BelowNormal", "Idle"] {
                                ui.selectable_value(
                                    &mut g.priority,
                                    v.to_string(),
                                    tr(&format!(
                                        "Basic.Settings.Advanced.General.ProcessPriority.{v}"
                                    )),
                                );
                            }
                        });
                },
            );
            group(ui, tr("Basic.Settings.Advanced.StreamDelay"), |ui| {
                ui.checkbox(&mut d.profile.delay_enabled, tr("Enable"));
                form_row(
                    ui,
                    tr("Basic.Settings.Advanced.StreamDelay.Duration"),
                    |ui| {
                        ui.add_enabled(
                            d.profile.delay_enabled,
                            egui::DragValue::new(&mut d.profile.delay_secs)
                                .range(1..=1800)
                                .suffix(" s"),
                        );
                    },
                );
                ui.label(egui::RichText::new("エンコード済みのデータだけを保持するので、メモリ使用量は (ビットレート × 秒数) 程度です").color(TEXT_MUTED()));
            });
            group(
                ui,
                "WebSocket サーバー (obs-websocket 5.x 互換)",
                |ui| {
                    let w = &mut d.websocket;
                    ui.checkbox(&mut w.enabled, "WebSocket サーバーを有効にする");
                    form_row(ui, "サーバーポート", |ui| {
                        ui.add(egui::DragValue::new(&mut w.port).range(1024..=65535));
                    });
                    ui.checkbox(&mut w.auth, "認証を有効にする");
                    if w.auth {
                        form_row(ui, "サーバーパスワード", |ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut w.password)
                                    .password(true)
                                    .desired_width(220.0),
                            );
                        });
                    }
                },
            );
        }
    }
    let _ = StrokeKind::Inside;
}
