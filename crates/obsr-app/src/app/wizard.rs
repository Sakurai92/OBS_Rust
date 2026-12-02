//! ツール → 自動構成ウィザード (OBS' AutoConfig, without the bandwidth test:
//! the bitrate comes from the service's recommended maximum), and
//! ヘルプ → 更新を確認 (GitHub releases of OBS_Rust).

use std::sync::{Arc, Mutex};

use eframe::egui::{self, RichText};
use obsr_win::ffmpeg_out::VideoEncoder;

use super::{dialog, App};
use crate::locale::{tr, trf};

#[derive(Clone, Copy, PartialEq, Default)]
pub(super) enum Usage {
    #[default]
    Stream,
    Record,
    VirtualCam,
}

#[derive(Clone, Copy, PartialEq, Default)]
pub(super) enum FpsPref {
    #[default]
    Current,
    HighFps,
    HighRes,
}

#[derive(Default)]
pub(super) struct Wizard {
    pub open: bool,
    page: u8,
    usage: Usage,
    use_display: bool,
    fps: FpsPref,
    service: String,
    server: String,
    key: String,
    hardware: bool,
    result: Option<Plan>,
}

#[derive(Clone, PartialEq, Debug)]
pub(super) struct Plan {
    pub base: (u32, u32),
    pub out: (u32, u32),
    pub fps: u32,
    pub bitrate: u32,
    pub encoder: VideoEncoder,
}

/// OBS-like choice of output resolution / fps for a bitrate budget.
pub(super) fn plan(
    base: (u32, u32),
    fps_pref: FpsPref,
    cur_fps: u32,
    max_kbps: u32,
    hw: bool,
    usage: Usage,
) -> Plan {
    let encoder = if hw {
        VideoEncoder::NvencH264
    } else {
        VideoEncoder::X264
    };
    // hardware encoders need ~20% more bitrate for the same quality
    let eff = if hw {
        max_kbps as f64 / 1.2
    } else {
        max_kbps as f64
    };
    // kbps needed per (pixels * fps), roughly 6000 kbps for 1080p60 with x264
    let need = |w: u32, h: u32, f: u32| {
        (w as f64 * h as f64 * f as f64) / (1920.0 * 1080.0 * 60.0) * 6000.0
    };
    let heights: Vec<u32> = [base.1, 1080, 900, 720, 540, 480, 360]
        .into_iter()
        .filter(|h| *h <= base.1)
        .collect();
    let fps_opts: Vec<u32> = match fps_pref {
        FpsPref::Current => vec![cur_fps],
        FpsPref::HighFps | FpsPref::HighRes => vec![60, 30],
    };
    let scaled = |h: u32| -> (u32, u32) {
        let w = (base.0 as f64 * h as f64 / base.1 as f64).round() as u32;
        (w & !1, h & !1)
    };
    let mut best = None;
    if usage == Usage::Stream {
        let order: Vec<(u32, u32)> = match fps_pref {
            // prefer fps: try every height at 60 first
            FpsPref::HighFps | FpsPref::Current => fps_opts
                .iter()
                .flat_map(|f| heights.iter().map(move |h| (*h, *f)))
                .collect(),
            FpsPref::HighRes => heights
                .iter()
                .flat_map(|h| fps_opts.iter().map(move |f| (*h, *f)))
                .collect(),
        };
        for (h, f) in order {
            let (w, hh) = scaled(h);
            if need(w, hh, f) <= eff * 1.1 {
                best = Some(((w, hh), f));
                break;
            }
        }
    }
    let (out, fps) = best.unwrap_or_else(|| {
        if usage == Usage::Stream {
            (
                scaled(*heights.last().unwrap_or(&base.1)),
                *fps_opts.last().unwrap_or(&30),
            )
        } else {
            (base, fps_opts[0])
        }
    });
    let bitrate = if usage == Usage::Stream {
        (need(out.0, out.1, fps) * if hw { 1.2 } else { 1.0 })
            .min(max_kbps as f64)
            .max(1000.0) as u32
            / 50
            * 50
    } else {
        // recording: generous bitrate (OBS' "高品質、ファイルサイズ中")
        ((need(out.0, out.1, fps) * 2.5) as u32).clamp(8000, 50000) / 500 * 500
    };
    Plan {
        base,
        out,
        fps,
        bitrate,
        encoder,
    }
}

#[cfg(windows)]
fn display_size() -> (u32, u32) {
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};
    unsafe {
        (
            GetSystemMetrics(SM_CXSCREEN) as u32,
            GetSystemMetrics(SM_CYSCREEN) as u32,
        )
    }
}
#[cfg(not(windows))]
fn display_size() -> (u32, u32) {
    (1920, 1080)
}

impl App {
    pub(super) fn wizard_dialog(&mut self, ctx: &egui::Context) {
        if !self.wizard.open {
            return;
        }
        let p = self.engine.shared.profile.lock().clone();
        let cur_fps = (p.fps_num / p.fps_den.max(1)).max(1);
        let disp = display_size();
        let hw_ok = obsr_win::nvenc::available().is_ok();
        let mut opened = std::mem::take(&mut self.opened_dialogs);
        let w = &mut self.wizard;
        if w.page == 0 && w.service.is_empty() && w.key.is_empty() {
            w.service = p.stream_service.clone();
            w.server = p.stream_server.clone();
            w.key = p.stream_key.clone();
            w.hardware = hw_ok;
            w.use_display = true;
        }
        let (mut apply, mut cancel) = (false, false);
        let (closed, _, _) = dialog(
            ctx,
            "autoconfig",
            tr("Basic.AutoConfig"),
            [640.0, 480.0],
            &mut opened,
            false,
            |ui| {
                let title = |ui: &mut egui::Ui, t: &str, sub: &str| {
                    ui.label(RichText::new(t).size(18.0).strong());
                    ui.label(RichText::new(sub).color(crate::theme::TEXT_MUTED()));
                    ui.add_space(10.0);
                };
                match w.page {
                    0 => {
                        title(
                            ui,
                            tr("Basic.AutoConfig.StartPage"),
                            tr("Basic.AutoConfig.StartPage.SubTitle"),
                        );
                        ui.radio_value(
                            &mut w.usage,
                            Usage::Stream,
                            tr("Basic.AutoConfig.StartPage.PrioritizeStreaming"),
                        );
                        ui.radio_value(
                            &mut w.usage,
                            Usage::Record,
                            tr("Basic.AutoConfig.StartPage.PrioritizeRecording"),
                        );
                        ui.radio_value(
                            &mut w.usage,
                            Usage::VirtualCam,
                            tr("Basic.AutoConfig.StartPage.PrioritizeVirtualCam"),
                        );
                        ui.add_space(16.0);
                        ui.label(tr("Basic.AutoConfig.Info"));
                        ui.label(tr("Basic.AutoConfig.RunAnytime"));
                    }
                    1 => {
                        title(
                            ui,
                            tr("Basic.AutoConfig.VideoPage"),
                            tr("Basic.AutoConfig.VideoPage.SubTitle"),
                        );
                        egui::Grid::new("ac-video")
                            .num_columns(2)
                            .spacing([10.0, 8.0])
                            .show(ui, |ui| {
                                ui.label(tr("Basic.Settings.Video.BaseResolution"));
                                ui.vertical(|ui| {
                                    ui.radio_value(
                                        &mut w.use_display,
                                        false,
                                        trf(
                                            "Basic.AutoConfig.VideoPage.BaseResolution.UseCurrent",
                                            &[
                                                &p.base_width.to_string(),
                                                &p.base_height.to_string(),
                                            ],
                                        ),
                                    );
                                    ui.radio_value(
                                        &mut w.use_display,
                                        true,
                                        trf(
                                            "Basic.AutoConfig.VideoPage.BaseResolution.Display",
                                            &["1", &disp.0.to_string(), &disp.1.to_string()],
                                        ),
                                    );
                                });
                                ui.end_row();
                                ui.label("FPS");
                                ui.vertical(|ui| {
                                    ui.radio_value(
                                        &mut w.fps,
                                        FpsPref::Current,
                                        trf(
                                            "Basic.AutoConfig.VideoPage.FPS.UseCurrent",
                                            &[&cur_fps.to_string()],
                                        ),
                                    );
                                    ui.radio_value(
                                        &mut w.fps,
                                        FpsPref::HighFps,
                                        tr("Basic.AutoConfig.VideoPage.FPS.PreferHighFPS"),
                                    );
                                    ui.radio_value(
                                        &mut w.fps,
                                        FpsPref::HighRes,
                                        tr("Basic.AutoConfig.VideoPage.FPS.PreferHighRes"),
                                    );
                                });
                                ui.end_row();
                            });
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new(tr("Basic.AutoConfig.VideoPage.CanvasExplanation"))
                                .color(crate::theme::TEXT_MUTED()),
                        );
                    }
                    2 => {
                        title(
                            ui,
                            tr("Basic.AutoConfig.StreamPage"),
                            tr("Basic.AutoConfig.StreamPage.SubTitle"),
                        );
                        egui::Grid::new("ac-stream")
                            .num_columns(2)
                            .spacing([10.0, 8.0])
                            .show(ui, |ui| {
                                ui.label(tr("Basic.AutoConfig.StreamPage.Service"));
                                egui::ComboBox::from_id_salt("ac-svc")
                                    .width(320.0)
                                    .height(400.0)
                                    .selected_text(if w.service.is_empty() {
                                        tr("Basic.AutoConfig.StreamPage.Service.Custom")
                                    } else {
                                        w.service.as_str()
                                    })
                                    .show_ui(ui, |ui| {
                                        if ui
                                            .selectable_label(
                                                w.service.is_empty(),
                                                tr("Basic.AutoConfig.StreamPage.Service.Custom"),
                                            )
                                            .clicked()
                                        {
                                            w.service.clear();
                                        }
                                        for s in crate::services::all().iter().filter(|s| s.common)
                                        {
                                            if ui
                                                .selectable_label(w.service == s.name, &s.name)
                                                .clicked()
                                            {
                                                w.service = s.name.clone();
                                                w.server = s
                                                    .servers
                                                    .first()
                                                    .map(|x| x.1.clone())
                                                    .unwrap_or_default();
                                            }
                                        }
                                    });
                                ui.end_row();
                                ui.label(tr("Basic.AutoConfig.StreamPage.Server"));
                                if let Some(svc) = crate::services::find(&w.service) {
                                    let cur = svc
                                        .servers
                                        .iter()
                                        .find(|s| s.1 == w.server)
                                        .map(|s| s.0.clone())
                                        .unwrap_or_default();
                                    egui::ComboBox::from_id_salt("ac-srv")
                                        .width(320.0)
                                        .selected_text(cur)
                                        .show_ui(ui, |ui| {
                                            for (n, u) in &svc.servers {
                                                ui.selectable_value(&mut w.server, u.clone(), n);
                                            }
                                        });
                                } else {
                                    ui.add(
                                        egui::TextEdit::singleline(&mut w.server)
                                            .desired_width(320.0),
                                    );
                                }
                                ui.end_row();
                                ui.label(tr("Basic.AutoConfig.StreamPage.StreamKey"));
                                ui.horizontal(|ui| {
                                    ui.add(
                                        egui::TextEdit::singleline(&mut w.key)
                                            .password(true)
                                            .desired_width(240.0),
                                    );
                                    if let Some(link) = crate::services::find(&w.service)
                                        .and_then(|s| s.stream_key_link.clone())
                                    {
                                        if ui
                                            .button(tr("Basic.AutoConfig.StreamPage.GetStreamKey"))
                                            .clicked()
                                        {
                                            let _ = super::docks::open_url(&link);
                                        }
                                    }
                                });
                                ui.end_row();
                            });
                        ui.add_space(8.0);
                        ui.add_enabled(
                            hw_ok,
                            egui::Checkbox::new(
                                &mut w.hardware,
                                tr("Basic.AutoConfig.StreamPage.PreferHardwareEncoding"),
                            ),
                        )
                        .on_hover_text(tr(
                            "Basic.AutoConfig.StreamPage.PreferHardwareEncoding.ToolTip",
                        ));
                    }
                    _ => {
                        let base = if w.use_display {
                            disp
                        } else {
                            (p.base_width, p.base_height)
                        };
                        let max = crate::services::find(&w.service)
                            .and_then(|s| s.max_video_bitrate)
                            .unwrap_or(6000);
                        let r = plan(base, w.fps, cur_fps, max, w.hardware && hw_ok, w.usage);
                        title(
                            ui,
                            tr("Basic.AutoConfig.TestPage"),
                            tr("Basic.AutoConfig.TestPage.SubTitle.Complete"),
                        );
                        ui.label(tr("Basic.AutoConfig.TestPage.Result.Header"));
                        ui.add_space(6.0);
                        egui::Grid::new("ac-res")
                            .num_columns(2)
                            .spacing([16.0, 6.0])
                            .show(ui, |ui| {
                                if w.usage == Usage::Stream {
                                    ui.label(tr("Basic.AutoConfig.StreamPage.Service"));
                                    ui.label(if w.service.is_empty() {
                                        tr("Basic.AutoConfig.StreamPage.Service.Custom")
                                    } else {
                                        w.service.as_str()
                                    });
                                    ui.end_row();
                                    ui.label(tr(
                                        "Basic.AutoConfig.TestPage.Result.StreamingEncoder",
                                    ));
                                    ui.label(r.encoder.label());
                                    ui.end_row();
                                    ui.label(tr("Basic.Settings.Output.VideoBitrate"));
                                    ui.label(format!("{} Kbps", r.bitrate));
                                    ui.end_row();
                                } else {
                                    ui.label(tr(
                                        "Basic.AutoConfig.TestPage.Result.RecordingEncoder",
                                    ));
                                    ui.label(r.encoder.label());
                                    ui.end_row();
                                }
                                ui.label(tr("Basic.Settings.Video.BaseResolution"));
                                ui.label(format!("{}x{}", r.base.0, r.base.1));
                                ui.end_row();
                                ui.label(tr(
                                    "Basic.AutoConfig.TestPage.Result.StreamingResolution",
                                ));
                                ui.label(format!("{}x{}", r.out.0, r.out.1));
                                ui.end_row();
                                ui.label("FPS");
                                ui.label(r.fps.to_string());
                                ui.end_row();
                            });
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new(tr("Basic.AutoConfig.TestPage.Result.Footer"))
                                .color(crate::theme::TEXT_MUTED()),
                        );
                        w.result = Some(r);
                    }
                }
                ui.add_space(16.0);
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button(tr("Cancel")).clicked() {
                            cancel = true;
                        }
                        if w.page == 3 {
                            if ui.button(tr("Basic.AutoConfig.ApplySettings")).clicked() {
                                apply = true;
                            }
                        } else if ui.button(tr("Next")).clicked() {
                            w.page += 1;
                            if w.page == 2 && w.usage != Usage::Stream {
                                w.page = 3;
                            }
                        }
                        if w.page > 0 && ui.button(tr("Back")).clicked() {
                            w.page -= 1;
                            if w.page == 2 && w.usage != Usage::Stream {
                                w.page = 1;
                            }
                        }
                    });
                });
            },
        );
        self.opened_dialogs = opened;
        if apply {
            if let Some(r) = self.wizard.result.clone() {
                let (svc, srv, key, usage) = (
                    self.wizard.service.clone(),
                    self.wizard.server.clone(),
                    self.wizard.key.clone(),
                    self.wizard.usage,
                );
                self.open_settings();
                if let Some(mut d) = self.settings.take() {
                    let p = &mut d.profile;
                    p.base_width = r.base.0;
                    p.base_height = r.base.1;
                    p.output_width = r.out.0;
                    p.output_height = r.out.1;
                    p.fps_num = r.fps;
                    p.fps_den = 1;
                    p.fps_type = 1;
                    p.video_bitrate_kbps = r.bitrate;
                    if usage == Usage::Stream {
                        p.stream_service = svc;
                        p.stream_server = srv;
                        p.stream_key = key;
                    }
                    d.profile.stream_encoder = if d.profile.output_mode == "Advanced" {
                        r.encoder.adv_id().to_string()
                    } else {
                        r.encoder.obs_id().to_string()
                    };
                    self.apply_settings(&d);
                }
            }
        }
        if closed || apply || cancel {
            self.wizard = Wizard::default();
        }
    }

    /// ヘルプ → 更新を確認: latest GitHub release vs this build.
    pub(super) fn check_updates(&mut self) {
        let out: Arc<Mutex<Option<String>>> = self.update_result.clone();
        std::thread::spawn(move || {
            let r = std::process::Command::new("curl.exe")
                .args([
                    "-s",
                    "-L",
                    "-H",
                    "User-Agent: OBS_Rust",
                    "https://api.github.com/repos/Sakurai92/OBS_Rust/releases/latest",
                ])
                .output();
            let msg = match r {
                Ok(o) => {
                    let v: serde_json::Value =
                        serde_json::from_slice(&o.stdout).unwrap_or_default();
                    match v.get("tag_name").and_then(|t| t.as_str()) {
                        Some(tag) => {
                            let latest = tag.trim_start_matches('v');
                            if version_newer(latest, env!("CARGO_PKG_VERSION")) {
                                format!("新しいバージョン {tag} があります（現在 {}）。\nhttps://github.com/Sakurai92/OBS_Rust/releases/latest からダウンロードできます。", env!("CARGO_PKG_VERSION"))
                            } else {
                                format!("最新版です（{}）", env!("CARGO_PKG_VERSION"))
                            }
                        }
                        None => "公開されているリリースが見つかりませんでした（GitHub Actions のビルド成果物をご利用ください）".into(),
                    }
                }
                Err(e) => format!("更新を確認できませんでした: {e}"),
            };
            *out.lock().unwrap() = Some(msg);
        });
    }
}

pub(super) fn version_newer(a: &str, b: &str) -> bool {
    let parse = |s: &str| -> Vec<u32> {
        s.split(['.', '-'])
            .map(|x| x.parse().unwrap_or(0))
            .collect()
    };
    parse(a) > parse(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plans_like_obs() {
        // 1080p canvas, Twitch 6000 kbps, x264, prefer 60 fps → 1080p60 fits
        let p = plan(
            (1920, 1080),
            FpsPref::HighFps,
            30,
            6000,
            false,
            Usage::Stream,
        );
        assert_eq!((p.out, p.fps), ((1920, 1080), 60));
        // 2500 kbps budget: drop resolution before fps
        let p = plan(
            (1920, 1080),
            FpsPref::HighFps,
            30,
            2500,
            false,
            Usage::Stream,
        );
        assert_eq!(p.fps, 60);
        assert!(p.out.1 <= 720);
        // same budget, prefer resolution: keep 720p+ at 30
        let p = plan(
            (1920, 1080),
            FpsPref::HighRes,
            30,
            2500,
            false,
            Usage::Stream,
        );
        assert_eq!(p.fps, 30);
        assert!(p.out.1 >= 720);
        assert!(p.bitrate <= 2500);
        // recording keeps the canvas
        let p = plan(
            (2560, 1440),
            FpsPref::Current,
            60,
            6000,
            true,
            Usage::Record,
        );
        assert_eq!(p.out, (2560, 1440));
        assert_eq!(p.encoder, VideoEncoder::NvencH264);
        assert!(version_newer("0.2.0", "0.1.9"));
        assert!(!version_newer("0.1.0", "0.1.0"));
    }
}
