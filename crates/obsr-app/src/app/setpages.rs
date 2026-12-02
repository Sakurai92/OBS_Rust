//! The pages of the settings dialog, item for item like OBSBasicSettings.ui
//! (General / Appearance / Stream / Output (Simple + Advanced) / Audio / Video /
//! Hotkeys / Accessibility / Advanced).

use super::settings::{form_row, group};
use super::*;
use crate::locale::tr;
use crate::paths::{A11Y_COLORBLIND, A11Y_DEFAULT, A11Y_KEYS};
use crate::theme::*;
use eframe::egui::{RichText, Ui};
use obsr_core::profile::{parse_res, CHANNEL_SETUPS, COMMON_FPS};

const FIELD_W: f32 = 340.0;

/// Checkbox placed in the field column of a form (QFormLayout without label).
fn check(ui: &mut Ui, v: &mut bool, label: &str, enabled: bool) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.add_space(208.0);
        changed = ui
            .add_enabled(enabled, egui::Checkbox::new(v, label))
            .changed();
    });
    changed
}

/// String combo box: (value, label) pairs.
fn combo_s(ui: &mut Ui, id: &str, v: &mut String, opts: &[(&str, String)], w: f32) {
    let cur = opts
        .iter()
        .find(|o| o.0 == v.as_str())
        .map(|o| o.1.clone())
        .unwrap_or_else(|| v.clone());
    egui::ComboBox::from_id_salt(id)
        .width(w)
        .selected_text(cur)
        .show_ui(ui, |ui| {
            for (val, label) in opts {
                if ui.selectable_label(v.as_str() == *val, label).clicked() {
                    *v = val.to_string();
                }
            }
        });
}

fn combo_i(ui: &mut Ui, id: &str, v: &mut i32, opts: &[(i32, String)], w: f32) {
    let cur = opts
        .iter()
        .find(|o| o.0 == *v)
        .map(|o| o.1.clone())
        .unwrap_or_else(|| v.to_string());
    egui::ComboBox::from_id_salt(id)
        .width(w)
        .selected_text(cur)
        .show_ui(ui, |ui| {
            for (val, label) in opts {
                ui.selectable_value(v, *val, label);
            }
        });
}

fn text(ui: &mut Ui, v: &mut String) {
    ui.add(egui::TextEdit::singleline(v).desired_width(FIELD_W));
}

fn muted(ui: &mut Ui, s: &str) {
    ui.horizontal(|ui| {
        ui.add_space(208.0);
        ui.label(RichText::new(s).color(TEXT_MUTED()).size(FONT_SMALL()));
    });
}

fn warn(ui: &mut Ui, s: &str) {
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(s).color(YELLOW2));
    });
}

fn path_row(ui: &mut Ui, label: &str, v: &mut String) {
    form_row(ui, label, |ui| {
        ui.add(egui::TextEdit::singleline(v).desired_width(FIELD_W - 80.0));
        if ui.button(tr("Browse")).clicked() {
            if let Some(f) = rfd::FileDialog::new().pick_folder() {
                *v = f.display().to_string();
            }
        }
    });
}

fn res_combo(ui: &mut Ui, id: &str, v: &mut (u32, u32), base: (u32, u32)) {
    let mut s = format!("{}x{}", v.0, v.1);
    let opts = scaled_resolutions(base);
    egui::ComboBox::from_id_salt(id)
        .width(160.0)
        .selected_text(s.clone())
        .show_ui(ui, |ui| {
            for r in &opts {
                if ui.selectable_label(*r == s, r).clicked() {
                    s = r.clone();
                }
            }
        });
    if let Some(r) = parse_res(&s) {
        *v = r;
    }
}

/// OBS' list of downscaled resolutions (base / 1.0 .. 3.0, OBSBasicSettings::ResetDownscales).
pub(super) fn scaled_resolutions(base: (u32, u32)) -> Vec<String> {
    const VALS: [f64; 10] = [1.0, 1.25, 1.5, 1.67, 2.0, 2.25, 2.5, 2.75, 3.0, 4.0];
    let mut out: Vec<String> = Vec::new();
    for v in VALS {
        let w = ((base.0 as f64 / v) as u32) & !1;
        let h = ((base.1 as f64 / v) as u32) & !1;
        let s = format!("{w}x{h}");
        if !out.contains(&s) {
            out.push(s);
        }
    }
    out
}

fn track_checks(ui: &mut Ui, mask: &mut u32, single: bool) {
    ui.horizontal(|ui| {
        for i in 0..6 {
            let mut on = *mask & (1 << i) != 0;
            if single {
                if ui.radio(on, format!("{}", i + 1)).clicked() {
                    *mask = 1 << i;
                }
            } else if ui.checkbox(&mut on, format!("{}", i + 1)).changed() {
                if on {
                    *mask |= 1 << i;
                } else if *mask & !(1 << i) != 0 {
                    *mask &= !(1 << i);
                }
            }
        }
    });
}

/// Simple-mode encoder choices (value = SimpleOutput StreamEncoder id).
fn simple_encoders() -> Vec<(&'static str, String)> {
    vec![
        (
            "x264",
            tr("Basic.Settings.Output.Simple.Encoder.Software").into(),
        ),
        (
            "x264_lowcpu",
            tr("Basic.Settings.Output.Simple.Encoder.SoftwareLowCPU").into(),
        ),
        (
            "nvenc",
            tr("Basic.Settings.Output.Simple.Encoder.Hardware.NVENC.H264").into(),
        ),
        (
            "nvenc_hevc",
            tr("Basic.Settings.Output.Simple.Encoder.Hardware.NVENC.HEVC").into(),
        ),
        (
            "nvenc_av1",
            tr("Basic.Settings.Output.Simple.Encoder.Hardware.NVENC.AV1").into(),
        ),
        (
            "qsv",
            tr("Basic.Settings.Output.Simple.Encoder.Hardware.QSV.H264").into(),
        ),
        (
            "qsv_av1",
            tr("Basic.Settings.Output.Simple.Encoder.Hardware.QSV.AV1").into(),
        ),
        (
            "amd",
            tr("Basic.Settings.Output.Simple.Encoder.Hardware.AMD.H264").into(),
        ),
        (
            "amd_hevc",
            tr("Basic.Settings.Output.Simple.Encoder.Hardware.AMD.HEVC").into(),
        ),
        (
            "amd_av1",
            tr("Basic.Settings.Output.Simple.Encoder.Hardware.AMD.AV1").into(),
        ),
    ]
}

fn adv_encoders(with_none: bool) -> Vec<(&'static str, String)> {
    let mut v: Vec<(&'static str, String)> = Vec::new();
    if with_none {
        v.push((
            "none",
            tr("Basic.Settings.Output.Adv.Recording.UseStreamEncoder").into(),
        ));
    }
    for e in VideoEncoder::ALL {
        v.push((e.adv_id(), e.label().to_string()));
    }
    v
}

fn audio_encoders() -> Vec<(&'static str, String)> {
    vec![
        (
            "aac",
            tr("Basic.Settings.Output.Simple.Codec.AAC.Default").into(),
        ),
        ("opus", "Opus".into()),
    ]
}

fn rec_formats() -> Vec<(&'static str, String)> {
    vec![
        ("mkv", tr("Basic.Settings.Output.Format.MKV").into()),
        ("hybrid_mp4", tr("Basic.Settings.Output.Format.hMP4").into()),
        ("mp4", tr("Basic.Settings.Output.Format.MP4").into()),
        ("mov", tr("Basic.Settings.Output.Format.MOV").into()),
        (
            "fragmented_mp4",
            tr("Basic.Settings.Output.Format.fMP4").into(),
        ),
        (
            "fragmented_mov",
            tr("Basic.Settings.Output.Format.fMOV").into(),
        ),
        ("mpegts", tr("Basic.Settings.Output.Format.TS").into()),
        ("flv", "FLV".into()),
    ]
}

/// Encoder settings block (rate control, bitrate, keyframes, preset, profile, B-frames)
/// shown for the advanced streaming and recording encoders (OBS' encoder properties).
fn encoder_props(ui: &mut Ui, id: &str, e: &mut obsr_core::profile::EncSettings) {
    let enc = VideoEncoder::from_obs_id(&e.encoder);
    form_row(ui, tr("RateControl").trim_end_matches(':'), |ui| {
        let opts: Vec<(&str, String)> = ["CBR", "VBR", "CQP"]
            .iter()
            .map(|r| (*r, r.to_string()))
            .collect();
        combo_s(ui, &format!("{id}-rc"), &mut e.rate_control, &opts, 160.0);
    });
    if e.rate_control == "CQP" {
        form_row(
            ui,
            if enc == VideoEncoder::X264 {
                "CRF"
            } else {
                "CQ"
            },
            |ui| {
                ui.add(egui::DragValue::new(&mut e.cqp).range(0..=51));
            },
        );
    } else {
        form_row(ui, tr("Bitrate").trim_end_matches(':'), |ui| {
            ui.add(
                egui::DragValue::new(&mut e.bitrate)
                    .range(50..=300000)
                    .suffix(" Kbps")
                    .speed(50),
            );
        });
    }
    form_row(ui, tr("KeyframeIntervalSec").trim_end_matches(':'), |ui| {
        ui.add(
            egui::DragValue::new(&mut e.keyint_sec)
                .range(0..=20)
                .suffix(" s"),
        );
        ui.label(RichText::new("0 = 自動").color(TEXT_MUTED()));
    });
    let presets: Vec<(&str, String)> = if enc == VideoEncoder::X264 {
        [
            "ultrafast",
            "superfast",
            "veryfast",
            "faster",
            "fast",
            "medium",
            "slow",
            "slower",
            "veryslow",
            "placebo",
        ]
        .iter()
        .map(|p| (*p, p.to_string()))
        .collect()
    } else {
        ["p1", "p2", "p3", "p4", "p5", "p6", "p7"]
            .iter()
            .map(|p| (*p, tr(&format!("Preset.{p}")).to_string()))
            .collect()
    };
    form_row(ui, tr("Preset").trim_end_matches(':'), |ui| {
        combo_s(ui, &format!("{id}-preset"), &mut e.preset, &presets, 240.0);
    });
    form_row(ui, tr("Profile").trim_end_matches(':'), |ui| {
        let opts: Vec<(&str, String)> = match enc {
            VideoEncoder::NvencHevc | VideoEncoder::AmfHevc | VideoEncoder::QsvHevc => {
                vec![("main", "main".into()), ("main10", "main10".into())]
            }
            VideoEncoder::NvencAv1 | VideoEncoder::AmfAv1 | VideoEncoder::QsvAv1 => {
                vec![("main", "main".into())]
            }
            _ => vec![
                ("high", "high".into()),
                ("main", "main".into()),
                ("baseline", "baseline".into()),
            ],
        };
        combo_s(ui, &format!("{id}-profile"), &mut e.profile, &opts, 160.0);
    });
    if matches!(enc, VideoEncoder::NvencH264 | VideoEncoder::NvencHevc) {
        form_row(ui, tr("BFrames"), |ui| {
            ui.add(egui::DragValue::new(&mut e.bframes).range(0..=4));
        });
    }
}

impl SettingsDraft {
    /// Stream encoder settings as an EncSettings (profile keeps them flat).
    fn stream_enc(&self) -> obsr_core::profile::EncSettings {
        let p = &self.profile;
        obsr_core::profile::EncSettings {
            encoder: p.stream_encoder.clone(),
            bitrate: p.video_bitrate_kbps,
            rate_control: p.rate_control.clone(),
            cqp: p.cqp,
            keyint_sec: p.keyint_sec,
            preset: p.preset.clone(),
            profile: p.h264_profile.clone(),
            bframes: p.bframes,
        }
    }
    fn set_stream_enc(&mut self, e: obsr_core::profile::EncSettings) {
        let p = &mut self.profile;
        p.stream_encoder = e.encoder;
        p.video_bitrate_kbps = e.bitrate;
        p.rate_control = e.rate_control;
        p.cqp = e.cqp;
        p.keyint_sec = e.keyint_sec;
        p.preset = e.preset;
        p.h264_profile = e.profile;
        p.bframes = e.bframes;
    }
}

// ------------------------------------------------------------------ General

pub(super) fn page_general(ui: &mut Ui, d: &mut SettingsDraft) {
    let rb = d.profile.replay_buffer_enabled;
    let g = &mut d.general;
    group(ui, tr("Basic.Settings.General"), |ui| {
        form_row(ui, tr("Basic.Settings.General.Language"), |ui| {
            egui::ComboBox::from_id_salt("lang")
                .width(FIELD_W)
                .selected_text("日本語")
                .show_ui(ui, |ui| {
                    let _ = ui.selectable_label(true, "日本語");
                });
        });
        check(
            ui,
            &mut g.open_stats_on_startup,
            tr("Basic.Settings.General.OpenStatsOnStartup"),
            true,
        );
        check(
            ui,
            &mut g.hide_from_capture,
            tr("Basic.Settings.General.HideOBSWindowsFromCapture"),
            true,
        );
    });
    group(ui, tr("Basic.Settings.General.Updater"), |ui| {
        form_row(ui, tr("Basic.Settings.General.UpdateChannel"), |ui| {
            let opts = vec![
                (
                    "stable",
                    tr("Basic.Settings.General.UpdateChannelDefault").to_string(),
                ),
                ("beta", "Beta / Release Candidates".to_string()),
            ];
            combo_s(ui, "upd-ch", &mut g.update_branch, &opts, FIELD_W);
        });
        check(
            ui,
            &mut g.auto_updates,
            tr("Basic.Settings.General.EnableAutoUpdates"),
            true,
        );
    });
    group(ui, tr("Basic.Settings.Output"), |ui| {
        check(
            ui,
            &mut g.warn_start_stream,
            tr("Basic.Settings.General.WarnBeforeStartingStream"),
            true,
        );
        check(
            ui,
            &mut g.warn_stop_stream,
            tr("Basic.Settings.General.WarnBeforeStoppingStream"),
            true,
        );
        check(
            ui,
            &mut g.warn_stop_record,
            tr("Basic.Settings.General.WarnBeforeStoppingRecord"),
            true,
        );
        check(
            ui,
            &mut g.record_when_streaming,
            tr("Basic.Settings.General.RecordWhenStreaming"),
            true,
        );
        let rws = g.record_when_streaming;
        check(
            ui,
            &mut g.keep_recording,
            tr("Basic.Settings.General.KeepRecordingWhenStreamStops"),
            rws,
        );
        check(
            ui,
            &mut g.replay_when_streaming,
            tr("Basic.Settings.General.ReplayBufferWhileStreaming"),
            rb,
        );
        let rbs = rb && g.replay_when_streaming;
        check(
            ui,
            &mut g.keep_replay,
            tr("Basic.Settings.General.KeepReplayBufferStreamStops"),
            rbs,
        );
    });
    group(ui, tr("Basic.Settings.General.Snapping"), |ui| {
        check(ui, &mut g.snapping, tr("Enable"), true);
        let on = g.snapping;
        check(
            ui,
            &mut g.screen_snapping,
            tr("Basic.Settings.General.ScreenSnapping"),
            on,
        );
        check(
            ui,
            &mut g.center_snapping,
            tr("Basic.Settings.General.CenterSnapping"),
            on,
        );
        check(
            ui,
            &mut g.source_snapping,
            tr("Basic.Settings.General.SourceSnapping"),
            on,
        );
        form_row(ui, tr("Basic.Settings.General.SnapDistance"), |ui| {
            ui.add_enabled(
                on,
                egui::DragValue::new(&mut g.snap_distance)
                    .range(1.0..=100.0)
                    .speed(0.5)
                    .fixed_decimals(1),
            );
        });
    });
    group(ui, tr("Basic.Settings.General.Projectors"), |ui| {
        check(
            ui,
            &mut g.hide_projector_cursor,
            tr("Basic.Settings.General.HideProjectorCursor"),
            true,
        );
        check(
            ui,
            &mut g.projector_on_top,
            tr("Basic.Settings.General.ProjectorAlwaysOnTop"),
            true,
        );
        check(
            ui,
            &mut g.save_projectors,
            tr("Basic.Settings.General.SaveProjectors"),
            true,
        );
        check(
            ui,
            &mut g.close_projectors,
            tr("Basic.Settings.General.CloseExistingProjectors"),
            true,
        );
    });
    group(ui, tr("Basic.Settings.General.SysTray"), |ui| {
        check(ui, &mut g.sys_tray, tr("Enable"), true);
        let on = g.sys_tray;
        check(
            ui,
            &mut g.sys_tray_when_started,
            tr("Basic.Settings.General.SysTrayWhenStarted"),
            on,
        );
        check(
            ui,
            &mut g.sys_tray_minimize,
            tr("Basic.Settings.General.SystemTrayHideMinimize"),
            on,
        );
    });
    group(ui, tr("StudioMode.Preview"), |ui| {
        check(
            ui,
            &mut g.overflow_hidden,
            tr("Basic.Settings.General.OverflowHidden"),
            true,
        );
        let hid = g.overflow_hidden;
        check(
            ui,
            &mut g.overflow_always,
            tr("Basic.Settings.General.OverflowAlwaysVisible"),
            !hid,
        );
        check(
            ui,
            &mut g.overflow_selection_hidden,
            tr("Basic.Settings.General.OverflowSelectionHidden"),
            !hid,
        );
        check(
            ui,
            &mut g.safe_areas,
            tr("Basic.Settings.General.Multiview.DrawSafeAreas"),
            true,
        );
        check(
            ui,
            &mut g.spacing_helpers,
            tr("Basic.Settings.General.SpacingHelpers"),
            true,
        );
        check(
            ui,
            &mut g.hdr_preview,
            "HDR キャンバスのプレビューを HDR で表示する",
            true,
        );
    });
    group(ui, tr("Basic.Settings.General.Importers"), |ui| {
        check(
            ui,
            &mut g.auto_collection_search,
            tr("Basic.Settings.General.AutomaticCollectionSearch"),
            true,
        );
    });
    group(ui, tr("Basic.TogglePreviewProgramMode"), |ui| {
        check(
            ui,
            &mut g.transition_on_dblclick,
            tr("Basic.Settings.General.SwitchOnDoubleClick"),
            true,
        );
        check(
            ui,
            &mut g.portrait_layout,
            tr("Basic.Settings.General.StudioPortraitLayout"),
            true,
        );
        check(
            ui,
            &mut g.studio_labels,
            tr("Basic.Settings.General.TogglePreviewProgramLabels"),
            true,
        );
    });
    group(ui, tr("Basic.Settings.General.Multiview"), |ui| {
        check(
            ui,
            &mut g.mv_mouse_switch,
            tr("Basic.Settings.General.Multiview.MouseSwitch"),
            true,
        );
        check(
            ui,
            &mut g.mv_draw_names,
            tr("Basic.Settings.General.Multiview.DrawSourceNames"),
            true,
        );
        check(
            ui,
            &mut g.mv_draw_areas,
            tr("Basic.Settings.General.Multiview.DrawSafeAreas"),
            true,
        );
        form_row(ui, tr("Basic.Settings.General.MultiviewLayout"), |ui| {
            let k = "Basic.Settings.General.MultiviewLayout.";
            let opts: Vec<(i32, String)> = [
                (0, "Horizontal.Top"),
                (1, "Horizontal.Bottom"),
                (2, "Vertical.Left"),
                (3, "Vertical.Right"),
                (4, "Horizontal.18Scene.Top"),
                (5, "Horizontal.Extended.Top"),
                (6, "4Scene"),
                (7, "9Scene"),
                (8, "16Scene"),
                (9, "25Scene"),
            ]
            .iter()
            .map(|(i, s)| (*i, tr(&format!("{k}{s}")).to_string()))
            .collect();
            combo_i(ui, "mv-layout", &mut g.mv_layout, &opts, FIELD_W);
        });
    });
}

// ------------------------------------------------------------------ Appearance

pub(super) fn page_appearance(ui: &mut Ui, d: &mut SettingsDraft) {
    let g = &mut d.general;
    group(ui, tr("Basic.Settings.Appearance.General"), |ui| {
        form_row(ui, tr("Basic.Settings.Appearance.General.Theme"), |ui| {
            egui::ComboBox::from_id_salt("theme")
                .width(FIELD_W)
                .selected_text("Yami")
                .show_ui(ui, |ui| {
                    let _ = ui.selectable_label(true, "Yami");
                });
        });
        form_row(ui, tr("Basic.Settings.Appearance.General.Variant"), |ui| {
            let opts: Vec<(&str, String)> = crate::theme::THEMES
                .iter()
                .map(|(id, n)| (*id, n.to_string()))
                .collect();
            combo_s(ui, "variant", &mut g.theme, &opts, FIELD_W);
        });
        form_row(ui, tr("Basic.Settings.Appearance.FontScale"), |ui| {
            ui.add(egui::Slider::new(&mut g.font_scale, 8..=16).show_value(true));
        });
        form_row(ui, tr("Basic.Settings.Appearance.Density"), |ui| {
            for (id, k) in [
                (1, "Basic.Settings.Appearance.Classic"),
                (2, "Basic.Settings.Appearance.Compact"),
                (3, "Basic.Settings.Appearance.Normal"),
                (4, "Basic.Settings.Appearance.Comfortable"),
            ] {
                ui.radio_value(&mut g.density, id, tr(k));
            }
        });
        warn(ui, tr("Basic.Settings.Appearance.OptionsWarning"));
    });
}

// ------------------------------------------------------------------ Stream

pub(super) fn page_stream(ui: &mut Ui, d: &mut SettingsDraft) {
    let p = &mut d.profile;
    group(ui, tr("Basic.Settings.Stream.Destination"), |ui| {
        let custom = tr("Basic.Settings.Stream.ServiceCustomServer").to_string();
        form_row(ui, tr("Basic.AutoConfig.StreamPage.Service"), |ui| {
            let cur = if p.stream_service.is_empty() {
                custom.clone()
            } else {
                p.stream_service.clone()
            };
            egui::ComboBox::from_id_salt("svc")
                .width(FIELD_W)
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
                        for svc in crate::services::all().iter().filter(|x| x.common == common) {
                            if ui
                                .selectable_label(p.stream_service == svc.name, &svc.name)
                                .clicked()
                            {
                                p.stream_service = svc.name.clone();
                                p.stream_server = crate::services::resolve_url(&svc.name, "auto");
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
                        .width(FIELD_W)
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
                            .desired_width(FIELD_W),
                    );
                });
            }
        }
        form_row(ui, tr("Basic.AutoConfig.StreamPage.StreamKey"), |ui| {
            let link =
                crate::services::find(&p.stream_service).and_then(|x| x.stream_key_link.clone());
            let show_id = ui.id().with("show-key");
            let mut show = ui.data(|r| r.get_temp::<bool>(show_id).unwrap_or(false));
            ui.add(
                egui::TextEdit::singleline(&mut p.stream_key)
                    .password(!show)
                    .desired_width(FIELD_W - 60.0),
            );
            if ui
                .button(if show { tr("Hide") } else { tr("Show") })
                .clicked()
            {
                show = !show;
                ui.data_mut(|w| w.insert_temp(show_id, show));
            }
            if let Some(l) = link {
                if ui
                    .button(tr("Basic.AutoConfig.StreamPage.GetStreamKey"))
                    .clicked()
                {
                    let _ = docks::open_url(&l);
                }
            }
        });
        if p.stream_service.is_empty() {
            check(
                ui,
                &mut p.use_auth,
                tr("Basic.Settings.Stream.Custom.UseAuthentication"),
                true,
            );
            if p.use_auth {
                form_row(ui, tr("Basic.Settings.Stream.Custom.Username"), |ui| {
                    text(ui, &mut p.auth_user);
                });
                form_row(ui, tr("Basic.Settings.Stream.Custom.Password"), |ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut p.auth_pass)
                            .password(true)
                            .desired_width(FIELD_W),
                    );
                });
            }
        }
    });
    if !p.stream_service.is_empty() {
        group(ui, tr("Basic.Settings.Stream.AdvancedOptions"), |ui| {
            if p.stream_service.starts_with("Twitch") {
                check(
                    ui,
                    &mut p.bwtest,
                    tr("Basic.Settings.Stream.BandwidthTestMode"),
                    true,
                );
            }
            check(
                ui,
                &mut p.ignore_recommended,
                tr("Basic.Settings.Stream.IgnoreRecommended"),
                true,
            );
        });
    }
}

// ------------------------------------------------------------------ Output

pub(super) fn page_output(ui: &mut Ui, d: &mut SettingsDraft) {
    form_row(ui, tr("Basic.Settings.Output.Mode"), |ui| {
        let opts = vec![
            (
                "Simple",
                tr("Basic.Settings.Output.Mode.Simple").to_string(),
            ),
            ("Advanced", tr("Basic.Settings.Output.Mode.Adv").to_string()),
        ];
        let before = d.profile.output_mode.clone();
        combo_s(ui, "out-mode", &mut d.profile.output_mode, &opts, 200.0);
        if before != d.profile.output_mode {
            // switching modes re-reads that mode's own keys, like OBS
            if let Some(ini) = &d.ini {
                let mut q = d.profile.clone();
                let mut i2 = ini.clone();
                q.write_ini(&mut i2);
                i2.set("Output", "Mode", &d.profile.output_mode);
                let mut np = obsr_core::profile::Profile::from_ini(&i2, None);
                np.stream_server = q.stream_server;
                np.stream_key = q.stream_key;
                np.stream_service = q.stream_service;
                np.use_auth = q.use_auth;
                np.auth_user = q.auth_user;
                np.auth_pass = q.auth_pass;
                np.bwtest = q.bwtest;
                np.rate_control = q.rate_control;
                np.cqp = q.cqp;
                np.keyint_sec = q.keyint_sec;
                np.h264_profile = q.h264_profile;
                np.bframes = q.bframes;
                np.rec = q.rec;
                d.ini = Some(i2);
                d.profile = np;
            }
        }
    });
    ui.add_space(6.0);
    if d.profile.output_mode == "Advanced" {
        output_advanced(ui, d);
    } else {
        output_simple(ui, d);
    }
}

fn output_simple(ui: &mut Ui, d: &mut SettingsDraft) {
    let p = &mut d.profile;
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
            combo_s(
                ui,
                "s-enc",
                &mut p.stream_encoder,
                &simple_encoders(),
                FIELD_W,
            );
        });
        form_row(ui, tr("Basic.Settings.Output.Encoder.Audio"), |ui| {
            combo_s(
                ui,
                "s-aenc",
                &mut p.stream_aencoder,
                &audio_encoders(),
                FIELD_W,
            );
        });
        form_row(ui, tr("Basic.Settings.Output.AudioBitrate"), |ui| {
            let opts: Vec<(i32, String)> = [64, 96, 128, 160, 192, 224, 256, 288, 320]
                .iter()
                .map(|b| (*b, b.to_string()))
                .collect();
            let mut v = p.audio_bitrate_kbps as i32;
            combo_i(ui, "s-ab", &mut v, &opts, 160.0);
            p.audio_bitrate_kbps = v as u32;
        });
        let x264 = p.stream_encoder.starts_with("x264");
        if x264 {
            check(
                ui,
                &mut p.simple_use_advanced,
                tr("Basic.Settings.Output.Advanced"),
                true,
            );
        }
        if !x264 || p.simple_use_advanced {
            form_row(ui, tr("Basic.Settings.Output.EncoderPreset"), |ui| {
                let opts: Vec<(&str, String)> = if x264 {
                    [
                        "ultrafast",
                        "superfast",
                        "veryfast",
                        "faster",
                        "fast",
                        "medium",
                        "slow",
                        "slower",
                    ]
                    .iter()
                    .map(|p| (*p, p.to_string()))
                    .collect()
                } else if p.stream_encoder.starts_with("nvenc") {
                    (1..=7)
                        .map(|i| {
                            (
                                ["p1", "p2", "p3", "p4", "p5", "p6", "p7"][i - 1],
                                tr(&format!("Preset.p{i}")).to_string(),
                            )
                        })
                        .collect()
                } else {
                    vec![
                        ("speed", "Speed".into()),
                        ("balanced", "Balanced".into()),
                        ("quality", "Quality".into()),
                    ]
                };
                combo_s(ui, "s-preset", &mut p.preset, &opts, FIELD_W);
            });
        }
        if x264 && p.simple_use_advanced {
            form_row(
                ui,
                tr("Basic.Settings.Output.CustomEncoderSettings"),
                |ui| {
                    text(ui, &mut p.x264_custom);
                },
            );
        }
    });
    group(ui, tr("Basic.Settings.Output.Adv.Recording"), |ui| {
        path_row(
            ui,
            tr("Basic.Settings.Output.Simple.SavePath"),
            &mut p.rec_path,
        );
        check(
            ui,
            &mut p.no_space,
            tr("Basic.Settings.Output.NoSpaceFileName"),
            true,
        );
        form_row(
            ui,
            tr("Basic.Settings.Output.Simple.RecordingQuality"),
            |ui| {
                let k = "Basic.Settings.Output.Simple.RecordingQuality.";
                let opts: Vec<(&str, String)> = ["Stream", "Small", "HQ", "Lossless"]
                    .iter()
                    .map(|q| (*q, tr(&format!("{k}{q}")).to_string()))
                    .collect();
                combo_s(ui, "s-rq", &mut p.simple_rec_quality, &opts, FIELD_W);
            },
        );
        let q = p.simple_rec_quality.clone();
        if q == "Lossless" {
            warn(ui, tr("Basic.Settings.Output.Simple.Warn.Lossless"));
        } else {
            form_row(ui, tr("Basic.Settings.Output.Format"), |ui| {
                combo_s(ui, "s-fmt", &mut p.rec_format, &rec_formats(), FIELD_W);
            });
        }
        if q == "Small" || q == "HQ" {
            form_row(ui, tr("Basic.Settings.Output.Encoder.Video"), |ui| {
                combo_s(
                    ui,
                    "s-renc",
                    &mut p.rec_encoder,
                    &simple_encoders(),
                    FIELD_W,
                );
            });
            form_row(ui, tr("Basic.Settings.Output.Encoder.Audio"), |ui| {
                combo_s(
                    ui,
                    "s-raenc",
                    &mut p.rec_aencoder,
                    &audio_encoders(),
                    FIELD_W,
                );
            });
            if matches!(
                p.rec_format.as_str(),
                "mkv"
                    | "mov"
                    | "mp4"
                    | "hybrid_mp4"
                    | "fragmented_mp4"
                    | "fragmented_mov"
                    | "mpegts"
            ) {
                form_row(ui, tr("Basic.Settings.Output.Simple.RecAudioTrack"), |ui| {
                    track_checks(ui, &mut p.rec_tracks, false);
                });
            }
        }
        if q == "Stream" {
            muted(ui, tr("Basic.Settings.Output.Simple.Warn.CannotPause"));
        }
        form_row(ui, tr("Basic.Settings.Output.CustomMuxerSettings"), |ui| {
            text(ui, &mut p.mux_custom);
        });
    });
    group(ui, tr("ReplayBuffer"), |ui| {
        check(
            ui,
            &mut p.replay_buffer_enabled,
            tr("Basic.Settings.Output.UseReplayBuffer"),
            p.simple_rec_quality != "Lossless",
        );
        let on = p.replay_buffer_enabled;
        form_row(
            ui,
            tr("Basic.Settings.Output.ReplayBuffer.SecondsMax"),
            |ui| {
                ui.add_enabled(
                    on,
                    egui::DragValue::new(&mut p.replay_buffer_seconds)
                        .range(1..=21600)
                        .suffix(" s"),
                );
            },
        );
        form_row(
            ui,
            tr("Basic.Settings.Output.ReplayBuffer.MegabytesMax"),
            |ui| {
                ui.add_enabled(
                    on,
                    egui::DragValue::new(&mut p.rb_max_mb)
                        .range(1..=100000)
                        .suffix(" MB"),
                );
            },
        );
        muted(
            ui,
            "※ このアプリはリプレイを一時フォルダに保持するため、メモリ上限は目安です",
        );
    });
}

fn output_advanced(ui: &mut Ui, d: &mut SettingsDraft) {
    ui.horizontal(|ui| {
        for (i, k) in [
            "Basic.Settings.Output.Adv.Streaming",
            "Basic.Settings.Output.Adv.Recording",
            "Basic.Settings.Audio",
            "ReplayBuffer",
        ]
        .iter()
        .enumerate()
        {
            ui.selectable_value(&mut d.out_tab, i as u8, tr(k));
        }
    });
    ui.separator();
    let base = (d.profile.output_width, d.profile.output_height);
    match d.out_tab {
        0 => {
            group(
                ui,
                tr("Basic.Settings.Output.Adv.Streaming.Settings"),
                |ui| {
                    let p = &mut d.profile;
                    form_row(ui, tr("Basic.Settings.Output.Adv.AudioTrack"), |ui| {
                        let mut m = 1u32 << p.stream_track;
                        track_checks(ui, &mut m, true);
                        p.stream_track = m.trailing_zeros() as usize;
                    });
                    form_row(ui, tr("Basic.Settings.Output.Encoder.Video"), |ui| {
                        combo_s(
                            ui,
                            "a-enc",
                            &mut p.stream_encoder,
                            &adv_encoders(false),
                            FIELD_W,
                        );
                    });
                    form_row(ui, tr("Basic.Settings.Output.Encoder.Audio"), |ui| {
                        combo_s(
                            ui,
                            "a-aenc",
                            &mut p.stream_aencoder,
                            &audio_encoders(),
                            FIELD_W,
                        );
                    });
                    form_row(ui, tr("Basic.Settings.Output.Adv.Rescale"), |ui| {
                        let mut on = p.stream_rescale.is_some();
                        ui.checkbox(&mut on, "");
                        let mut r = p.stream_rescale.unwrap_or(base);
                        ui.add_enabled_ui(on, |ui| res_combo(ui, "a-rs", &mut r, base));
                        p.stream_rescale = on.then_some(r);
                    });
                },
            );
            group(ui, tr("Basic.Settings.Output.Adv.Encoder"), |ui| {
                let mut e = d.stream_enc();
                encoder_props(ui, "stream", &mut e);
                d.set_stream_enc(e);
            });
        }
        1 => {
            let p = &mut d.profile;
            group(
                ui,
                tr("Basic.Settings.Output.Adv.Recording.Settings"),
                |ui| {
                    form_row(ui, tr("Basic.Settings.Output.Adv.Recording.Type"), |ui| {
                        let opts = vec![
                            (
                                "Standard",
                                tr("Basic.Settings.Output.Adv.Recording.Type.Standard").to_string(),
                            ),
                            (
                                "FFmpeg",
                                tr("Basic.Settings.Output.Adv.Recording.Type.FFmpegOutput")
                                    .to_string(),
                            ),
                        ];
                        combo_s(ui, "a-rt", &mut p.rec_type, &opts, FIELD_W);
                    });
                    if p.rec_type == "FFmpeg" {
                        ffmpeg_custom(ui, p);
                        return;
                    }
                    path_row(
                        ui,
                        tr("Basic.Settings.Output.Simple.SavePath"),
                        &mut p.rec_path,
                    );
                    check(
                        ui,
                        &mut p.no_space,
                        tr("Basic.Settings.Output.NoSpaceFileName"),
                        true,
                    );
                    form_row(ui, tr("Basic.Settings.Output.Format"), |ui| {
                        combo_s(ui, "a-fmt", &mut p.rec_format, &rec_formats(), FIELD_W);
                    });
                    form_row(ui, tr("Basic.Settings.Output.Adv.AudioTrack"), |ui| {
                        track_checks(ui, &mut p.rec_tracks, p.rec_format == "flv");
                    });
                    form_row(ui, tr("Basic.Settings.Output.Encoder.Video"), |ui| {
                        combo_s(
                            ui,
                            "a-renc",
                            &mut p.rec.encoder,
                            &adv_encoders(true),
                            FIELD_W,
                        );
                    });
                    p.rec_encoder = p.rec.encoder.clone();
                    form_row(ui, tr("Basic.Settings.Output.Encoder.Audio"), |ui| {
                        combo_s(
                            ui,
                            "a-raenc",
                            &mut p.rec_aencoder,
                            &audio_encoders(),
                            FIELD_W,
                        );
                    });
                    if p.rec.encoder != "none" {
                        form_row(ui, tr("Basic.Settings.Output.Adv.Rescale"), |ui| {
                            let mut on = p.rec_rescale.is_some();
                            ui.checkbox(&mut on, "");
                            let mut r = p.rec_rescale.unwrap_or(base);
                            ui.add_enabled_ui(on, |ui| res_combo(ui, "a-rrs", &mut r, base));
                            p.rec_rescale = on.then_some(r);
                        });
                    }
                    form_row(ui, tr("Basic.Settings.Output.CustomMuxerSettings"), |ui| {
                        text(ui, &mut p.mux_custom);
                    });
                    check(
                        ui,
                        &mut p.split_file,
                        tr("Basic.Settings.Output.EnableSplitFile"),
                        true,
                    );
                    if p.split_file {
                        form_row(ui, "", |ui| {
                            let mut t = if p.split_manual {
                                2
                            } else if p.split_by_size {
                                1
                            } else {
                                0
                            };
                            let opts = vec![
                                (
                                    0,
                                    tr("Basic.Settings.Output.SplitFile.TypeTime").to_string(),
                                ),
                                (
                                    1,
                                    tr("Basic.Settings.Output.SplitFile.TypeSize").to_string(),
                                ),
                                (
                                    2,
                                    tr("Basic.Settings.Output.SplitFile.TypeManual").to_string(),
                                ),
                            ];
                            combo_i(ui, "a-split", &mut t, &opts, 200.0);
                            p.split_by_size = t == 1;
                            p.split_manual = t == 2;
                        });
                        if !p.split_manual {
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
                    }
                },
            );
            if p.rec_type != "FFmpeg" && p.rec.encoder != "none" {
                group(ui, tr("Basic.Settings.Output.Adv.Encoder"), |ui| {
                    encoder_props(ui, "rec", &mut p.rec);
                });
            }
        }
        2 => {
            let p = &mut d.profile;
            for i in 0..6 {
                group(
                    ui,
                    tr(&format!("Basic.Settings.Output.Adv.Audio.Track{}", i + 1)),
                    |ui| {
                        form_row(ui, tr("Basic.Settings.Output.AudioBitrate"), |ui| {
                            let opts: Vec<(i32, String)> =
                                [64, 96, 128, 160, 192, 224, 256, 288, 320]
                                    .iter()
                                    .map(|b| (*b, b.to_string()))
                                    .collect();
                            let mut v = p.track_bitrates[i] as i32;
                            combo_i(ui, &format!("tb{i}"), &mut v, &opts, 160.0);
                            p.track_bitrates[i] = v as u32;
                        });
                        form_row(ui, tr("Name"), |ui| {
                            text(ui, &mut p.track_names[i]);
                        });
                    },
                );
            }
            p.audio_bitrate_kbps = p.track_bitrates[p.stream_track];
        }
        _ => {
            let p = &mut d.profile;
            group(ui, tr("ReplayBuffer"), |ui| {
                if p.rec_type == "FFmpeg" {
                    warn(
                        ui,
                        tr("Basic.Settings.Output.ReplayBuffer.UnavailableCustomFFmpeg"),
                    );
                    return;
                }
                check(
                    ui,
                    &mut p.replay_buffer_enabled,
                    tr("Basic.Settings.Output.UseReplayBuffer"),
                    true,
                );
                let on = p.replay_buffer_enabled;
                form_row(
                    ui,
                    tr("Basic.Settings.Output.ReplayBuffer.SecondsMax"),
                    |ui| {
                        ui.add_enabled(
                            on,
                            egui::DragValue::new(&mut p.replay_buffer_seconds)
                                .range(1..=21600)
                                .suffix(" s"),
                        );
                    },
                );
                form_row(
                    ui,
                    tr("Basic.Settings.Output.ReplayBuffer.MegabytesMax"),
                    |ui| {
                        ui.add_enabled(
                            on,
                            egui::DragValue::new(&mut p.rb_max_mb)
                                .range(1..=100000)
                                .suffix(" MB"),
                        );
                    },
                );
            });
        }
    }
}

fn ffmpeg_custom(ui: &mut Ui, p: &mut obsr_core::profile::Profile) {
    let f = &mut p.ff;
    warn(ui, tr("Basic.Settings.Output.Adv.FFmpeg.CustomModeWarning"));
    form_row(ui, tr("Basic.Settings.Output.Adv.FFmpeg.Type"), |ui| {
        ui.radio_value(
            &mut f.to_file,
            true,
            tr("Basic.Settings.Output.Adv.FFmpeg.Type.RecordToFile"),
        );
        ui.radio_value(
            &mut f.to_file,
            false,
            tr("Basic.Settings.Output.Adv.FFmpeg.Type.URL"),
        );
    });
    if f.to_file {
        path_row(
            ui,
            tr("Basic.Settings.Output.Adv.FFmpeg.SavePathURL"),
            &mut f.path,
        );
        check(
            ui,
            &mut p.no_space,
            tr("Basic.Settings.Output.NoSpaceFileName"),
            true,
        );
    } else {
        form_row(
            ui,
            tr("Basic.Settings.Output.Adv.FFmpeg.SavePathURL"),
            |ui| text(ui, &mut f.url),
        );
    }
    form_row(ui, tr("Basic.Settings.Output.Adv.FFmpeg.Format"), |ui| {
        let opts: Vec<(&str, String)> = [
            (
                "",
                tr("Basic.Settings.Output.Adv.FFmpeg.FormatDefault").to_string(),
            ),
            ("matroska", "matroska (mkv)".into()),
            ("mp4", "mp4".into()),
            ("mov", "mov".into()),
            ("flv", "flv".into()),
            ("mpegts", "mpegts (ts)".into()),
            ("webm", "webm".into()),
            ("avi", "avi".into()),
            ("nut", "nut".into()),
            ("ogg", "ogg".into()),
            ("wav", "wav".into()),
            ("mp3", "mp3".into()),
            ("rtp_mpegts", "rtp_mpegts".into()),
            ("srt", "srt".into()),
        ]
        .into_iter()
        .collect();
        combo_s(ui, "ff-fmt", &mut f.format, &opts, FIELD_W);
        f.extension = match f.format.as_str() {
            "matroska" => "mkv",
            "mpegts" => "ts",
            "" => f.extension.as_str(),
            other => other,
        }
        .to_string();
    });
    form_row(
        ui,
        tr("Basic.Settings.Output.Adv.FFmpeg.MuxerSettings"),
        |ui| text(ui, &mut f.mux_custom),
    );
    form_row(ui, tr("Basic.Settings.Output.VideoBitrate"), |ui| {
        ui.add(
            egui::DragValue::new(&mut f.vbitrate)
                .range(0..=1000000)
                .suffix(" Kbps")
                .speed(50),
        );
    });
    form_row(ui, tr("Basic.Settings.Output.Adv.FFmpeg.GOPSize"), |ui| {
        ui.add(egui::DragValue::new(&mut f.gop).range(1..=1000000));
    });
    form_row(ui, tr("Basic.Settings.Output.Adv.Rescale"), |ui| {
        ui.checkbox(&mut f.use_rescale, "");
        let base = (p.output_width, p.output_height);
        ui.add_enabled_ui(f.use_rescale, |ui| {
            res_combo(ui, "ff-rs", &mut f.rescale, base)
        });
    });
    check(
        ui,
        &mut f.ignore_compat,
        tr("Basic.Settings.Output.Adv.FFmpeg.IgnoreCodecCompat"),
        true,
    );
    form_row(ui, tr("Basic.Settings.Output.Adv.FFmpeg.VEncoder"), |ui| {
        let opts: Vec<(&str, String)> = [
            (
                "",
                tr("Basic.Settings.Output.Adv.FFmpeg.AVEncoderDisable").to_string(),
            ),
            ("libx264", "libx264".into()),
            ("libx265", "libx265".into()),
            ("h264_nvenc", "h264_nvenc".into()),
            ("hevc_nvenc", "hevc_nvenc".into()),
            ("av1_nvenc", "av1_nvenc".into()),
            ("h264_qsv", "h264_qsv".into()),
            ("hevc_qsv", "hevc_qsv".into()),
            ("h264_amf", "h264_amf".into()),
            ("hevc_amf", "hevc_amf".into()),
            ("libsvtav1", "libsvtav1".into()),
            ("libaom-av1", "libaom-av1".into()),
            ("libvpx-vp9", "libvpx-vp9".into()),
            ("prores_ks", "prores_ks".into()),
            ("dnxhd", "dnxhd".into()),
            ("utvideo", "utvideo".into()),
            ("ffv1", "ffv1".into()),
        ]
        .into_iter()
        .collect();
        combo_s(ui, "ff-venc", &mut f.vencoder, &opts, FIELD_W);
    });
    form_row(
        ui,
        tr("Basic.Settings.Output.Adv.FFmpeg.VEncoderSettings"),
        |ui| text(ui, &mut f.vcustom),
    );
    form_row(ui, tr("Basic.Settings.Output.AudioBitrate"), |ui| {
        ui.add(
            egui::DragValue::new(&mut f.abitrate)
                .range(0..=2000)
                .suffix(" Kbps"),
        );
    });
    form_row(ui, tr("Basic.Settings.Output.Adv.AudioTrack"), |ui| {
        track_checks(ui, &mut f.amixes, false)
    });
    form_row(ui, tr("Basic.Settings.Output.Adv.FFmpeg.AEncoder"), |ui| {
        let opts: Vec<(&str, String)> = [
            ("aac", "aac".into()),
            ("libopus", "libopus".into()),
            ("libmp3lame", "libmp3lame".into()),
            ("flac", "flac".into()),
            ("alac", "alac".into()),
            ("pcm_s16le", "pcm_s16le".into()),
            ("pcm_s24le", "pcm_s24le".into()),
            ("libvorbis", "libvorbis".into()),
        ]
        .into_iter()
        .collect();
        combo_s(ui, "ff-aenc", &mut f.aencoder, &opts, FIELD_W);
    });
    form_row(
        ui,
        tr("Basic.Settings.Output.Adv.FFmpeg.AEncoderSettings"),
        |ui| text(ui, &mut f.acustom),
    );
}

// ------------------------------------------------------------------ Audio

pub(super) fn page_audio(
    ui: &mut Ui,
    d: &mut SettingsDraft,
    out_devices: &[wasapi::AudioDevice],
    in_devices: &[wasapi::AudioDevice],
) {
    group(ui, tr("Basic.Settings.General"), |ui| {
        let p = &mut d.profile;
        form_row(ui, tr("Basic.Settings.Audio.SampleRate"), |ui| {
            let opts = vec![
                (44100, "44.1 kHz".to_string()),
                (48000, "48 kHz".to_string()),
            ];
            let mut v = p.sample_rate as i32;
            combo_i(ui, "sr", &mut v, &opts, 160.0);
            p.sample_rate = v as u32;
        });
        form_row(ui, tr("Basic.Settings.Audio.Channels"), |ui| {
            let opts: Vec<(&str, String)> = CHANNEL_SETUPS
                .iter()
                .map(|c| {
                    (
                        *c,
                        if *c == "Mono" || *c == "Stereo" {
                            tr(c).to_string()
                        } else {
                            c.to_string()
                        },
                    )
                })
                .collect();
            combo_s(ui, "ch", &mut p.channel_setup, &opts, 160.0);
            p.channels = obsr_core::profile::channels_of(&p.channel_setup);
        });
        ui.label(RichText::new(tr("Basic.Settings.ProgramRestart")).color(YELLOW2));
    });
    group(ui, tr("Basic.Settings.Audio.Devices"), |ui| {
        let keys = [
            "Basic.Settings.Audio.DesktopDevice",
            "Basic.Settings.Audio.DesktopDevice2",
            "Basic.Settings.Audio.AuxDevice",
            "Basic.Settings.Audio.AuxDevice2",
            "Basic.Settings.Audio.AuxDevice3",
            "Basic.Settings.Audio.AuxDevice4",
        ];
        for (i, k) in keys.iter().enumerate() {
            let devs = if i < 2 { out_devices } else { in_devices };
            form_row(ui, tr(k), |ui| {
                let mut opts: Vec<(&str, String)> = vec![
                    ("disabled", tr("Basic.Settings.Audio.Disabled").to_string()),
                    ("default", tr("Default").to_string()),
                ];
                for dv in devs {
                    opts.push((dv.id.as_str(), dv.name.clone()));
                }
                combo_s(
                    ui,
                    &format!("gdev{i}"),
                    &mut d.global_audio[i],
                    &opts,
                    FIELD_W,
                );
            });
        }
    });
    group(ui, tr("Basic.Settings.Audio.Meters"), |ui| {
        let p = &mut d.meters;
        form_row(ui, tr("Basic.Settings.Audio.MeterDecayRate"), |ui| {
            let opts = vec![
                (
                    0,
                    tr("Basic.Settings.Audio.MeterDecayRate.Fast").to_string(),
                ),
                (
                    1,
                    tr("Basic.Settings.Audio.MeterDecayRate.Medium").to_string(),
                ),
                (
                    2,
                    tr("Basic.Settings.Audio.MeterDecayRate.Slow").to_string(),
                ),
            ];
            combo_i(ui, "decay", &mut p.0, &opts, FIELD_W);
        });
        form_row(ui, tr("Basic.Settings.Audio.PeakMeterType"), |ui| {
            let opts = vec![
                (
                    0,
                    tr("Basic.Settings.Audio.PeakMeterType.SamplePeak").to_string(),
                ),
                (
                    1,
                    tr("Basic.Settings.Audio.PeakMeterType.TruePeak").to_string(),
                ),
            ];
            combo_i(ui, "peak", &mut p.1, &opts, FIELD_W);
        });
    });
    group(ui, tr("Basic.Settings.Advanced"), |ui| {
        form_row(
            ui,
            tr("Basic.Settings.Advanced.Audio.MonitoringDevice"),
            |ui| {
                let mut opts: Vec<(&str, String)> = vec![(
                    "default",
                    tr("Basic.Settings.Advanced.Audio.MonitoringDevice.Default").to_string(),
                )];
                for dv in out_devices {
                    opts.push((dv.id.as_str(), dv.name.clone()));
                }
                combo_s(ui, "mon", &mut d.monitoring, &opts, FIELD_W);
            },
        );
        let g = &mut d.general;
        check(
            ui,
            &mut g.disable_ducking,
            tr("Basic.Settings.Advanced.Audio.DisableAudioDucking"),
            true,
        );
        check(
            ui,
            &mut g.low_latency_audio,
            tr("Basic.Settings.Audio.LowLatencyBufferingMode"),
            true,
        );
    });
    group(ui, tr("Basic.Settings.Hotkeys"), |ui| {
        let mut any = false;
        for (action, combo) in d.hotkeys.iter_mut() {
            if !(action.starts_with("ptt:") || action.starts_with("ptm:")) {
                continue;
            }
            any = true;
            form_row(ui, &hotkey_label(action), |ui| {
                hotkey_edit(ui, action, combo);
            });
        }
        if !any {
            muted(
                ui,
                "音声デバイスのプッシュ・トゥ・トーク/ミュートはホットキーで設定できます",
            );
        }
    });
}

// ------------------------------------------------------------------ Video

pub(super) fn page_video(ui: &mut Ui, d: &mut SettingsDraft) {
    let p = &mut d.profile;
    group(ui, tr("Basic.Settings.Video"), |ui| {
        let res_edit = |ui: &mut Ui, id: &str, w: &mut u32, h: &mut u32, opts: Vec<String>| {
            let mut s = format!("{w}x{h}");
            ui.horizontal(|ui| {
                let r = ui.add(egui::TextEdit::singleline(&mut s).desired_width(160.0));
                egui::ComboBox::from_id_salt(id)
                    .width(20.0)
                    .selected_text("")
                    .show_ui(ui, |ui| {
                        for o in &opts {
                            if ui.selectable_label(false, o).clicked() {
                                s = o.clone();
                            }
                        }
                    });
                let _ = r;
                if let Some((a, b)) = parse_res(&s) {
                    if a >= 8 && b >= 8 && a <= 16384 && b <= 16384 {
                        *w = a;
                        *h = b;
                    }
                }
                ui.label(RichText::new(aspect(*w, *h)).color(TEXT_MUTED()));
            });
        };
        form_row(ui, tr("Basic.Settings.Video.BaseResolution"), |ui| {
            let opts = vec![
                "3840x2160".into(),
                "2560x1440".into(),
                "1920x1080".into(),
                "1600x900".into(),
                "1280x720".into(),
            ];
            res_edit(ui, "base-res", &mut p.base_width, &mut p.base_height, opts);
        });
        form_row(ui, tr("Basic.Settings.Video.ScaledResolution"), |ui| {
            let opts = scaled_resolutions((p.base_width, p.base_height));
            res_edit(
                ui,
                "out-res",
                &mut p.output_width,
                &mut p.output_height,
                opts,
            );
        });
        form_row(ui, tr("Basic.Settings.Video.DownscaleFilter"), |ui| {
            let opts: Vec<(&str, String)> = [
                ("bilinear", "Basic.Settings.Video.DownscaleFilter.Bilinear"),
                ("area", "Basic.Settings.Video.DownscaleFilter.Area"),
                ("bicubic", "Basic.Settings.Video.DownscaleFilter.Bicubic"),
                ("lanczos", "Basic.Settings.Video.DownscaleFilter.Lanczos"),
            ]
            .iter()
            .map(|(v, k)| (*v, tr(k).to_string()))
            .collect();
            combo_s(ui, "scale", &mut p.scale_type, &opts, FIELD_W);
        });
        form_row(ui, "", |ui| {
            let mut t = p.fps_type as i32;
            let opts = vec![
                (0, tr("Basic.Settings.Video.FPSCommon").to_string()),
                (1, tr("Basic.Settings.Video.FPSInteger").to_string()),
                (2, tr("Basic.Settings.Video.FPSFraction").to_string()),
            ];
            combo_i(ui, "fps-type", &mut t, &opts, 200.0);
            if t as u32 != p.fps_type {
                p.fps_type = t as u32;
                if t == 1 {
                    p.fps_num = (p.fps_num as f64 / p.fps_den.max(1) as f64).round() as u32;
                    p.fps_den = 1;
                }
            }
        });
        match p.fps_type {
            0 => form_row(ui, tr("Basic.Settings.Video.FPSCommon"), |ui| {
                let opts: Vec<(&str, String)> =
                    COMMON_FPS.iter().map(|f| (*f, f.to_string())).collect();
                combo_s(ui, "fps-c", &mut p.fps_common, &opts, 200.0);
                (p.fps_num, p.fps_den) = obsr_core::profile::common_fps(&p.fps_common);
            }),
            1 => form_row(ui, tr("Basic.Settings.Video.FPSInteger"), |ui| {
                ui.add(egui::DragValue::new(&mut p.fps_num).range(1..=120));
                p.fps_den = 1;
            }),
            _ => {
                form_row(ui, tr("Basic.Settings.Video.Numerator"), |ui| {
                    ui.add(egui::DragValue::new(&mut p.fps_num).range(1..=1000000));
                });
                form_row(ui, tr("Basic.Settings.Video.Denominator"), |ui| {
                    ui.add(egui::DragValue::new(&mut p.fps_den).range(1..=1000000));
                });
            }
        }
        ui.label(RichText::new(tr("Basic.Settings.ProgramRestart")).color(YELLOW2));
    });
}

fn aspect(w: u32, h: u32) -> String {
    fn gcd(a: u32, b: u32) -> u32 {
        if b == 0 {
            a
        } else {
            gcd(b, a % b)
        }
    }
    let g = gcd(w, h).max(1);
    format!(
        "{} {}:{}",
        tr("AspectRatio").replace("%1", ""),
        w / g,
        h / g
    )
}

// ------------------------------------------------------------------ Hotkeys

/// OBSHotkeyEdit: click, then press the key combination (Esc/Backspace clears).
pub(super) fn hotkey_edit(ui: &mut Ui, id: &str, combo: &mut String) {
    let wid = ui.id().with(("hk", id));
    let capturing = ui.data(|r| r.get_temp::<bool>(wid).unwrap_or(false));
    let label = if capturing {
        "キーを押してください…".to_string()
    } else if combo.is_empty() {
        String::new()
    } else {
        combo.clone()
    };
    let resp = ui.add(
        egui::Button::new(label)
            .min_size(EVec2::new(220.0, 22.0))
            .selected(capturing),
    );
    if resp.clicked() {
        ui.data_mut(|w| w.insert_temp(wid, !capturing));
    }
    if capturing {
        let ev = ui.input(|i| {
            i.events.iter().find_map(|e| match e {
                egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } => Some((*key, *modifiers)),
                _ => None,
            })
        });
        if let Some((key, m)) = ev {
            if matches!(
                key,
                egui::Key::Escape | egui::Key::Backspace | egui::Key::Delete
            ) && !m.any()
            {
                combo.clear();
            } else {
                let mut s = String::new();
                if m.ctrl {
                    s.push_str("Ctrl+");
                }
                if m.shift {
                    s.push_str("Shift+");
                }
                if m.alt {
                    s.push_str("Alt+");
                }
                s.push_str(key.name());
                *combo = s;
            }
            ui.data_mut(|w| w.insert_temp(wid, false));
        }
        if resp.clicked_elsewhere() {
            ui.data_mut(|w| w.insert_temp(wid, false));
        }
    }
    if ui.small_button("🗑").on_hover_text(tr("Clear")).clicked() {
        combo.clear();
    }
}

pub(super) fn page_hotkeys(ui: &mut Ui, d: &mut SettingsDraft) {
    form_row(ui, tr("Basic.Settings.Hotkeys.Filter"), |ui| {
        ui.add(egui::TextEdit::singleline(&mut d.hotkey_filter).desired_width(FIELD_W));
    });
    ui.add_space(4.0);
    let filter = d.hotkey_filter.to_lowercase();
    // grouped like OBS: frontend, scenes, sources
    let sections: [(&str, fn(&str) -> bool); 3] = [
        ("", |a: &str| !a.contains(':')),
        ("Basic.Main.Scenes", |a: &str| {
            a.starts_with("scene:") || a.starts_with("show:") || a.starts_with("hide:")
        }),
        ("Basic.Main.Sources", |a: &str| {
            a.starts_with("mute:")
                || a.starts_with("unmute:")
                || a.starts_with("ptt:")
                || a.starts_with("ptm:")
        }),
    ];
    for (title, f) in sections {
        let rows: Vec<usize> = d
            .hotkeys
            .iter()
            .enumerate()
            .filter(|(_, (a, _))| f(a))
            .filter(|(_, (a, c))| {
                filter.is_empty()
                    || hotkey_label(a).to_lowercase().contains(&filter)
                    || c.to_lowercase().contains(&filter)
            })
            .map(|(i, _)| i)
            .collect();
        if rows.is_empty() {
            continue;
        }
        group(ui, if title.is_empty() { "OBS" } else { tr(title) }, |ui| {
            for i in rows {
                let (a, c) = &mut d.hotkeys[i];
                let label = hotkey_label(a);
                form_row(ui, &label, |ui| hotkey_edit(ui, a, c));
            }
        });
    }
}

// ------------------------------------------------------------------ Accessibility

pub(super) fn page_accessibility(ui: &mut Ui, d: &mut SettingsDraft) {
    let g = &mut d.general;
    group(
        ui,
        tr("Basic.Settings.Accessibility.ColorOverrides"),
        |ui| {
            ui.checkbox(&mut g.a11y_override, tr("Enable"));
            ui.add_enabled_ui(g.a11y_override, |ui| {
            form_row(ui, tr("Basic.Settings.Accessibility.ColorOverrides.Preset"), |ui| {
                let opts = vec![
                    (0, tr("Basic.Settings.Accessibility.ColorOverrides.Preset.Default").to_string()),
                    (1, tr("Basic.Settings.Accessibility.ColorOverrides.Preset.ColorBlind1").to_string()),
                    (99, tr("Basic.Settings.Accessibility.ColorOverrides.Preset.Custom").to_string()),
                ];
                let before = g.a11y_preset;
                combo_i(ui, "a11y-preset", &mut g.a11y_preset, &opts, FIELD_W);
                if before != g.a11y_preset {
                    match g.a11y_preset {
                        0 => g.a11y_colors = A11Y_DEFAULT,
                        1 => g.a11y_colors = A11Y_COLORBLIND,
                        _ => {}
                    }
                }
            });
            for (i, k) in A11Y_KEYS.iter().enumerate() {
                form_row(
                    ui,
                    tr(&format!("Basic.Settings.Accessibility.ColorOverrides.{k}")),
                    |ui| {
                        let c = g.a11y_colors[i];
                        let mut rgb = [
                            (c & 0xff) as u8,
                            ((c >> 8) & 0xff) as u8,
                            ((c >> 16) & 0xff) as u8,
                        ];
                        if ui.color_edit_button_srgb(&mut rgb).changed() {
                            g.a11y_colors[i] =
                                rgb[0] as u32 | (rgb[1] as u32) << 8 | (rgb[2] as u32) << 16;
                            g.a11y_preset = 99;
                        }
                    },
                );
            }
        });
        },
    );
}

// ------------------------------------------------------------------ Advanced

pub(super) fn page_advanced(ui: &mut Ui, d: &mut SettingsDraft, adapters: &[String]) {
    group(ui, tr("Basic.Settings.General"), |ui| {
        let g = &mut d.general;
        form_row(
            ui,
            tr("Basic.Settings.Advanced.General.ProcessPriority"),
            |ui| {
                let opts: Vec<(&str, String)> =
                    ["High", "AboveNormal", "Normal", "BelowNormal", "Idle"]
                        .iter()
                        .map(|v| {
                            (
                                *v,
                                tr(&format!(
                                    "Basic.Settings.Advanced.General.ProcessPriority.{v}"
                                ))
                                .to_string(),
                            )
                        })
                        .collect();
                combo_s(ui, "prio", &mut g.priority, &opts, FIELD_W);
            },
        );
        check(
            ui,
            &mut g.confirm_exit,
            tr("Basic.Settings.Advanced.General.ConfirmOnExit"),
            true,
        );
    });
    group(ui, tr("Basic.Settings.Video"), |ui| {
        form_row(ui, tr("Basic.Settings.Video.Renderer"), |ui| {
            let opts = vec![("Direct3D 11", "Direct3D 11".to_string())];
            combo_s(ui, "renderer", &mut d.general.renderer, &opts, FIELD_W);
        });
        form_row(ui, tr("Basic.Settings.Video.Adapter"), |ui| {
            let opts: Vec<(i32, String)> = adapters
                .iter()
                .enumerate()
                .map(|(i, n)| (i as i32, n.clone()))
                .collect();
            combo_i(ui, "adapter", &mut d.adapter, &opts, FIELD_W);
        });
        let p = &mut d.profile;
        form_row(ui, tr("Basic.Settings.Advanced.Video.ColorFormat"), |ui| {
            let opts: Vec<(&str, String)> = vec![
                ("NV12", "NV12 (8-bit, 4:2:0, 2 planes)".into()),
                ("P010", "P010 (10-bit, 4:2:0, 2 planes)".into()),
            ];
            combo_s(ui, "cfmt", &mut p.color_format, &opts, FIELD_W);
        });
        form_row(ui, tr("Basic.Settings.Advanced.Video.ColorSpace"), |ui| {
            let opts: Vec<(&str, String)> = [
                ("sRGB", "sRGB"),
                ("709", "Rec. 709"),
                ("601", "Rec. 601"),
                ("2100PQ", "Rec. 2100 (PQ)"),
                ("2100HLG", "Rec. 2100 (HLG)"),
            ]
            .iter()
            .map(|(v, l)| (*v, l.to_string()))
            .collect();
            combo_s(ui, "cspace", &mut p.color_space, &opts, FIELD_W);
        });
        let hdr_space = p.color_space.starts_with("2100");
        if hdr_space && p.color_format == "NV12" {
            warn(ui, tr("Basic.Settings.Advanced.FormatWarning2100"));
        } else if !hdr_space && p.color_format == "P010" {
            warn(ui, tr("Basic.Settings.Advanced.FormatWarningPreciseSdr"));
        }
        if hdr_space && p.color_format == "P010" {
            muted(
                ui,
                "HDR では HEVC または AV1 エンコーダを使ってください（H.264 は不可）",
            );
        }
        form_row(
            ui,
            tr("Basic.Settings.Advanced.Video.SdrWhiteLevel"),
            |ui| {
                ui.add(
                    egui::DragValue::new(&mut p.sdr_white)
                        .range(80..=480)
                        .suffix(" nits"),
                );
            },
        );
        form_row(
            ui,
            tr("Basic.Settings.Advanced.Video.HdrNominalPeakLevel"),
            |ui| {
                ui.add(
                    egui::DragValue::new(&mut p.hdr_peak)
                        .range(400..=10000)
                        .suffix(" nits"),
                );
            },
        );
        form_row(ui, tr("Basic.Settings.Advanced.Video.ColorRange"), |ui| {
            let opts = vec![
                (
                    0,
                    tr("Basic.Settings.Advanced.Video.ColorRange.Partial").to_string(),
                ),
                (
                    1,
                    tr("Basic.Settings.Advanced.Video.ColorRange.Full").to_string(),
                ),
            ];
            let mut v = p.full_range as i32;
            combo_i(ui, "crange", &mut v, &opts, FIELD_W);
            p.full_range = v == 1;
        });
    });
    group(ui, tr("Basic.Settings.Output.Adv.Recording"), |ui| {
        let p = &mut d.profile;
        form_row(
            ui,
            tr("Basic.Settings.Output.Adv.Recording.Filename"),
            |ui| {
                text(ui, &mut p.filename_format);
            },
        );
        check(
            ui,
            &mut p.overwrite,
            tr("Basic.Settings.Output.Adv.Recording.OverwriteIfExists"),
            true,
        );
        form_row(ui, tr("Basic.Settings.Output.ReplayBuffer.Prefix"), |ui| {
            text(ui, &mut p.rb_prefix)
        });
        form_row(ui, tr("Basic.Settings.Output.ReplayBuffer.Suffix"), |ui| {
            text(ui, &mut p.rb_suffix)
        });
        check(
            ui,
            &mut p.auto_remux,
            tr("Basic.Settings.Advanced.AutoRemux"),
            true,
        );
    });
    group(ui, tr("Basic.Settings.Advanced.StreamDelay"), |ui| {
        let p = &mut d.profile;
        check(ui, &mut p.delay_enabled, tr("Enable"), true);
        let on = p.delay_enabled;
        form_row(
            ui,
            tr("Basic.Settings.Advanced.StreamDelay.Duration"),
            |ui| {
                ui.add_enabled(
                    on,
                    egui::DragValue::new(&mut p.delay_secs)
                        .range(1..=1800)
                        .suffix(" s"),
                );
                let kb =
                    (p.video_bitrate_kbps + p.audio_bitrate_kbps) as u64 * p.delay_secs as u64 / 8;
                ui.label(
                    RichText::new(format!("（推定メモリ使用量: {} MB）", kb / 1024))
                        .color(TEXT_MUTED()),
                );
            },
        );
        check(
            ui,
            &mut p.delay_preserve,
            tr("Basic.Settings.Advanced.StreamDelay.Preserve"),
            on,
        );
    });
    group(ui, tr("Basic.Settings.Output.Reconnect"), |ui| {
        let p = &mut d.profile;
        check(ui, &mut p.reconnect, tr("Enable"), true);
        let on = p.reconnect;
        form_row(ui, tr("Basic.Settings.Output.RetryDelay"), |ui| {
            ui.add_enabled(
                on,
                egui::DragValue::new(&mut p.retry_delay)
                    .range(1..=30)
                    .suffix(" s"),
            );
        });
        form_row(ui, tr("Basic.Settings.Output.MaxRetries"), |ui| {
            ui.add_enabled(
                on,
                egui::DragValue::new(&mut p.max_retries).range(1..=10000),
            );
        });
    });
    group(ui, tr("Basic.Settings.Advanced.Network"), |ui| {
        let p = &mut d.profile;
        form_row(ui, tr("Basic.Settings.Advanced.Network.IPFamily"), |ui| {
            let opts: Vec<(&str, String)> = [
                ("IPv4+IPv6", "IPv4+IPv6 (既定値)"),
                ("IPv4", "IPv4"),
                ("IPv6", "IPv6"),
            ]
            .iter()
            .map(|(v, l)| (*v, l.to_string()))
            .collect();
            combo_s(ui, "ipfam", &mut p.ip_family, &opts, FIELD_W);
        });
        form_row(ui, tr("Basic.Settings.Advanced.Network.BindToIP"), |ui| {
            let mut opts: Vec<(String, String)> =
                vec![("default".into(), tr("Default").to_string())];
            for ip in d.local_ips.iter() {
                opts.push((ip.clone(), ip.clone()));
            }
            let o2: Vec<(&str, String)> =
                opts.iter().map(|(a, b)| (a.as_str(), b.clone())).collect();
            combo_s(ui, "bindip", &mut p.bind_ip, &o2, FIELD_W);
        });
        check(
            ui,
            &mut p.dyn_bitrate,
            tr("Basic.Settings.Output.DynamicBitrate.Beta"),
            true,
        );
        check(
            ui,
            &mut p.new_socket_loop,
            tr("Basic.Settings.Advanced.Network.EnableNewSocketLoop"),
            true,
        );
        check(
            ui,
            &mut p.low_latency,
            tr("Basic.Settings.Advanced.Network.EnableLowLatencyMode"),
            p.new_socket_loop,
        );
    });
    group(ui, tr("Basic.Main.Sources"), |ui| {
        let g = &mut d.general;
        check(
            ui,
            &mut g.browser_hwaccel,
            tr("BrowserSource.EnableHardwareAcceleration"),
            true,
        );
    });
    group(ui, tr("Basic.Settings.Hotkeys"), |ui| {
        let g = &mut d.general;
        form_row(
            ui,
            tr("Basic.Settings.Advanced.Hotkeys.HotkeyFocusBehavior"),
            |ui| {
                let k = "Basic.Settings.Advanced.Hotkeys.";
                let opts: Vec<(&str, String)> = [
                    "NeverDisableHotkeys",
                    "DisableHotkeysInFocus",
                    "DisableHotkeysOutOfFocus",
                ]
                .iter()
                .map(|v| (*v, tr(&format!("{k}{v}")).to_string()))
                .collect();
                combo_s(ui, "hkfocus", &mut g.hotkey_focus, &opts, FIELD_W);
            },
        );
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
