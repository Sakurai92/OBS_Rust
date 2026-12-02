//! ツール → 自動構成ウィザード (OBS' AutoConfig with the bandwidth test:
//! a short test stream to each server measures the usable bitrate), and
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
    /// "帯域幅のテストでビットレートを推定する"
    bwtest: bool,
    bw: Option<Arc<Mutex<BwTest>>>,
}

/// Bandwidth test state (AutoConfigTestPage::TestBandwidthThread).
#[derive(Default)]
pub(super) struct BwTest {
    pub status: String,
    /// (server name, kbps, connect ms)
    pub results: Vec<(String, u32, u32)>,
    pub done: bool,
    pub failed: bool,
}

/// Stream a test pattern to each server for 10 s and measure what got through,
/// like OBS: below 75 % of the starting bitrate → 70 % of the measured value.
fn run_bandwidth_test(
    servers: Vec<(String, String)>,
    key: String,
    service: String,
    start_kbps: u32,
    st: Arc<Mutex<BwTest>>,
) {
    use std::io::BufRead;
    let mut key = key.trim().to_string();
    if service.starts_with("Twitch") || service.starts_with("Amazon IVS") {
        key.push_str("?bandwidthtest");
    } else if service.starts_with("Restream.io") {
        key.push_str("?test=true");
    }
    let ffmpeg = obsr_win::ffmpeg_out::find_ffmpeg();
    for (name, url) in servers {
        st.lock().unwrap().status = crate::locale::trf(
            "Basic.AutoConfig.TestPage.TestingBandwidth.Connecting",
            &[&name],
        );
        let dest = if key.is_empty() {
            url.clone()
        } else {
            format!("{}/{}", url.trim_end_matches('/'), key)
        };
        let b = format!("{start_kbps}k");
        let mut cmd = std::process::Command::new(&ffmpeg);
        cmd.args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-re",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=1280x720:rate=30",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000",
            "-c:v",
            "libx264",
            "-preset",
            "veryfast",
            "-tune",
            "zerolatency",
            "-b:v",
            &b,
            "-maxrate",
            &b,
            "-bufsize",
            &b,
            "-x264-params",
            "nal-hrd=cbr",
            "-g",
            "60",
            "-c:a",
            "aac",
            "-b:a",
            "128k",
            "-t",
            "10",
            "-progress",
            "pipe:1",
            "-f",
            "flv",
            &dest,
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        let t0 = std::time::Instant::now();
        let Ok(mut child) = cmd.spawn() else {
            continue;
        };
        let mut first: Option<std::time::Instant> = None;
        let mut bytes = 0u64;
        if let Some(out) = child.stdout.take() {
            for line in std::io::BufReader::new(out).lines().map_while(Result::ok) {
                if let Some(v) = line.strip_prefix("total_size=") {
                    bytes = v.trim().parse().unwrap_or(bytes);
                    if bytes > 0 && first.is_none() {
                        first = Some(std::time::Instant::now());
                        st.lock().unwrap().status = crate::locale::trf(
                            "Basic.AutoConfig.TestPage.TestingBandwidth.Server",
                            &[&name],
                        );
                    }
                }
                if t0.elapsed().as_secs() > 25 {
                    let _ = child.kill();
                    break;
                }
            }
        }
        let ok = child.wait().map(|s| s.success()).unwrap_or(false);
        if let (true, Some(f)) = (ok, first) {
            let secs = f.elapsed().as_secs_f64().max(1.0);
            let kbps = (bytes as f64 * 8.0 / 1000.0 / secs) as u32;
            let bitrate = if kbps < start_kbps * 75 / 100 {
                kbps * 70 / 100
            } else {
                start_kbps
            };
            let ms = f.duration_since(t0).as_millis() as u32;
            st.lock().unwrap().results.push((name, bitrate, ms));
        }
    }
    let mut s = st.lock().unwrap();
    s.failed = s.results.is_empty();
    if s.failed {
        s.status = tr("Basic.AutoConfig.TestPage.TestingBandwidth.ConnectFailed").to_string();
    }
    s.done = true;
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
            w.bwtest = true;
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
                        ui.checkbox(
                            &mut w.bwtest,
                            tr("Basic.AutoConfig.StreamPage.PerformBandwidthTest"),
                        );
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
                    _ => 'res: {
                        let base = if w.use_display {
                            disp
                        } else {
                            (p.base_width, p.base_height)
                        };
                        let svc = crate::services::find(&w.service);
                        let mut max = svc.and_then(|s| s.max_video_bitrate).unwrap_or(6000);
                        // bandwidth test (streaming only)
                        if w.usage == Usage::Stream && w.bwtest && !w.server.is_empty() {
                            let st =
                                w.bw.get_or_insert_with(|| {
                                    let st = Arc::new(Mutex::new(BwTest::default()));
                                    // the chosen server first, then two more of the service
                                    let mut servers: Vec<(String, String)> = Vec::new();
                                    let cur_name = svc
                                        .and_then(|s| {
                                            s.servers
                                                .iter()
                                                .find(|x| x.1 == w.server)
                                                .map(|x| x.0.clone())
                                        })
                                        .unwrap_or_else(|| w.server.clone());
                                    servers.push((cur_name, w.server.clone()));
                                    if let Some(s) = svc {
                                        for (n, u) in s.servers.iter().filter(|x| x.1 != "auto") {
                                            if servers.len() >= 3 {
                                                break;
                                            }
                                            if *u != w.server {
                                                servers.push((n.clone(), u.clone()));
                                            }
                                        }
                                    }
                                    let (k, sv, st2) =
                                        (w.key.clone(), w.service.clone(), st.clone());
                                    let start = max.max(1000);
                                    std::thread::spawn(move || {
                                        run_bandwidth_test(servers, k, sv, start, st2)
                                    });
                                    st
                                })
                                .clone();
                            let g = st.lock().unwrap();
                            if !g.done {
                                title(
                                    ui,
                                    tr("Basic.AutoConfig.TestPage"),
                                    tr("Basic.AutoConfig.TestPage.SubTitle.Testing"),
                                );
                                ui.label(tr("Basic.AutoConfig.TestPage.TestingBandwidth"));
                                ui.add_space(6.0);
                                ui.horizontal(|ui| {
                                    ui.spinner();
                                    ui.label(&g.status);
                                });
                                ui.ctx()
                                    .request_repaint_after(std::time::Duration::from_millis(200));
                                break 'res;
                            }
                            // best: highest bitrate; within 400 kbps the faster connection
                            let mut best: Option<&(String, u32, u32)> = None;
                            for r in &g.results {
                                best = match best {
                                    None => Some(r),
                                    Some(b) => {
                                        let close = (r.1 as i64 - b.1 as i64).abs() < 400;
                                        if (!close && r.1 > b.1) || (close && r.2 < b.2) {
                                            Some(r)
                                        } else {
                                            Some(b)
                                        }
                                    }
                                };
                            }
                            if let Some(b) = best {
                                max = max.min(b.1).max(500);
                                if let Some(s) = svc {
                                    if let Some((_, u)) = s.servers.iter().find(|x| x.0 == b.0) {
                                        w.server = u.clone();
                                    }
                                }
                            } else if g.failed {
                                ui.label(RichText::new(&g.status).color(crate::theme::RED2));
                            }
                        }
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
                            w.bw = None;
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

    /// ヘルプ → 更新を確認 / 起動時の自動確認 (EnableAutoUpdates): latest GitHub
    /// release (pre-releases too on the beta channel) vs this build.
    pub(super) fn check_updates_with(&mut self, manual: bool) {
        let out = self.update_result.clone();
        let found = self.update_found.clone();
        let beta = self.general.update_branch == "beta";
        let skip = self.paths.skipped_update();
        std::thread::spawn(move || {
            let url = if beta {
                "https://api.github.com/repos/Sakurai92/OBS_Rust/releases?per_page=5"
            } else {
                "https://api.github.com/repos/Sakurai92/OBS_Rust/releases/latest"
            };
            let r = std::process::Command::new("curl.exe")
                .args(["-s", "-L", "-H", "User-Agent: OBS_Rust", url])
                .output();
            let msg = match r {
                Ok(o) => {
                    let v: serde_json::Value =
                        serde_json::from_slice(&o.stdout).unwrap_or_default();
                    let rel = if beta {
                        v.get(0).cloned().unwrap_or_default()
                    } else {
                        v
                    };
                    match rel.get("tag_name").and_then(|t| t.as_str()) {
                        Some(tag) => {
                            let latest = tag.trim_start_matches('v');
                            if version_newer(latest, env!("CARGO_PKG_VERSION"))
                                && (manual || skip.as_deref() != Some(tag))
                            {
                                let zip = rel
                                    .get("assets")
                                    .and_then(|a| a.as_array())
                                    .and_then(|a| {
                                        a.iter().find_map(|x| {
                                            let n = x.get("name")?.as_str()?;
                                            n.ends_with(".zip").then(|| {
                                                x.get("browser_download_url")?.as_str().map(String::from)
                                            })?
                                        })
                                    });
                                let notes = rel
                                    .get("body")
                                    .and_then(|b| b.as_str())
                                    .unwrap_or("")
                                    .to_string();
                                *found.lock().unwrap() = Some(UpdateInfo {
                                    tag: tag.to_string(),
                                    zip,
                                    notes,
                                    state: String::new(),
                                });
                                None
                            } else if manual {
                                Some(format!(
                                    "{}（{}）",
                                    tr("Updater.NoUpdatesAvailable.Text"),
                                    env!("CARGO_PKG_VERSION")
                                ))
                            } else {
                                None
                            }
                        }
                        None if manual => Some(
                            "公開されているリリースが見つかりませんでした（GitHub Actions のビルド成果物をご利用ください）".into(),
                        ),
                        None => None,
                    }
                }
                Err(e) if manual => Some(format!("更新を確認できませんでした: {e}")),
                Err(_) => None,
            };
            if let Some(m) = msg {
                *out.lock().unwrap() = Some(m);
            }
        });
    }

    /// ヘルプ → 新機能 / first start after an update: this version's release notes.
    pub(super) fn whats_new(&mut self, manual: bool) {
        let ver = env!("CARGO_PKG_VERSION");
        if !manual {
            let last = self.paths.last_version();
            self.paths.set_last_version(ver);
            if last.is_none() || last.as_deref() == Some(ver) {
                return;
            }
        }
        let out = self.update_result.clone();
        std::thread::spawn(move || {
            let url =
                format!("https://api.github.com/repos/Sakurai92/OBS_Rust/releases/tags/v{ver}");
            let notes = std::process::Command::new("curl.exe")
                .args(["-s", "-L", "-H", "User-Agent: OBS_Rust", &url])
                .output()
                .ok()
                .and_then(|o| serde_json::from_slice::<serde_json::Value>(&o.stdout).ok())
                .and_then(|v| v.get("body").and_then(|b| b.as_str()).map(String::from));
            let text = match notes {
                Some(n) if !n.trim().is_empty() => format!("OBS_Rust {ver} の新機能\n\n{n}"),
                _ if manual => format!("OBS_Rust {ver}: リリースノートが見つかりませんでした"),
                _ => return,
            };
            *out.lock().unwrap() = Some(text);
        });
    }

    pub(super) fn check_updates(&mut self) {
        self.check_updates_with(true);
    }

    /// OBSUpdate dialog: 今すぐ更新 / 後で通知 / バージョンをスキップする.
    pub(super) fn update_dialog(&mut self, ctx: &egui::Context) {
        let Some(info) = self.update_found.lock().unwrap().clone() else {
            return;
        };
        let mut answer = 0;
        egui::Modal::new(egui::Id::new("obs-update")).show(ctx, |ui| {
            ui.set_width(460.0);
            ui.label(RichText::new(tr("Updater.Title")).strong());
            ui.add_space(6.0);
            ui.label(format!("{} OBS_Rust {}", tr("Updater.Text"), info.tag));
            if !info.notes.is_empty() {
                egui::ScrollArea::vertical()
                    .max_height(220.0)
                    .show(ui, |ui| {
                        ui.label(RichText::new(&info.notes).color(crate::theme::TEXT_MUTED()));
                    });
            }
            if !info.state.is_empty() {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(&info.state);
                });
                return;
            }
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(
                        info.zip.is_some(),
                        egui::Button::new(tr("Updater.UpdateNow")),
                    )
                    .clicked()
                {
                    answer = 1;
                }
                if ui.button(tr("Updater.RemindMeLater")).clicked() {
                    answer = 2;
                }
                if ui.button(tr("Updater.Skip")).clicked() {
                    answer = 3;
                }
            });
        });
        match answer {
            1 => {
                let zip = info.zip.clone().unwrap_or_default();
                let found = self.update_found.clone();
                if let Some(i) = found.lock().unwrap().as_mut() {
                    i.state = "ダウンロード中…".into();
                }
                std::thread::spawn(move || {
                    let r = install_update(&zip);
                    let mut f = found.lock().unwrap();
                    match r {
                        Ok(()) => {
                            if let Some(i) = f.as_mut() {
                                i.state = "更新を適用するため再起動します…".into();
                            }
                            std::thread::sleep(std::time::Duration::from_millis(500));
                            std::process::exit(0);
                        }
                        Err(e) => {
                            if let Some(i) = f.as_mut() {
                                i.state.clear();
                                i.notes = format!("更新に失敗しました: {e}");
                            }
                        }
                    }
                });
            }
            2 => *self.update_found.lock().unwrap() = None,
            3 => {
                self.paths.skip_update(&info.tag);
                *self.update_found.lock().unwrap() = None;
            }
            _ => {}
        }
    }
}

#[derive(Clone)]
pub(super) struct UpdateInfo {
    tag: String,
    zip: Option<String>,
    notes: String,
    state: String,
}

/// Download the release zip, unpack it next to this exe after we exit
/// (a small script waits for the process, copies the files and restarts).
fn install_update(url: &str) -> Result<(), String> {
    let dir = std::env::temp_dir().join(format!("obs-rust-update-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let zip = dir.join("update.zip");
    let ok = std::process::Command::new("curl.exe")
        .args(["-s", "-L", "-f", "-o"])
        .arg(&zip)
        .arg(url)
        .status()
        .map_err(|e| e.to_string())?
        .success();
    if !ok {
        return Err("ダウンロードできませんでした".into());
    }
    let files = dir.join("files");
    std::fs::create_dir_all(&files).map_err(|e| e.to_string())?;
    let ok = std::process::Command::new("tar.exe")
        .arg("-xf")
        .arg(&zip)
        .arg("-C")
        .arg(&files)
        .status()
        .map_err(|e| e.to_string())?
        .success();
    if !ok || !files.join("obs-rust.exe").exists() {
        return Err("更新ファイルを展開できませんでした".into());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let app_dir = exe.parent().ok_or("exe のフォルダが不明です")?;
    let script = dir.join("apply.cmd");
    let pid = std::process::id();
    std::fs::write(
        &script,
        format!(
            "@echo off\r\n:wait\r\ntasklist /FI \"PID eq {pid}\" | find \"{pid}\" >nul && (timeout /t 1 /nobreak >nul & goto wait)\r\nrobocopy \"{}\" \"{}\" /E /NFL /NDL /NJH /NJS >nul\r\nstart \"\" \"{}\"\r\n",
            files.display(),
            app_dir.display(),
            exe.display()
        ),
    )
    .map_err(|e| e.to_string())?;
    let mut cmd = std::process::Command::new("cmd.exe");
    cmd.arg("/C").arg(&script);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000 | 0x0000_0008); // CREATE_NO_WINDOW | DETACHED_PROCESS
    }
    cmd.spawn().map_err(|e| e.to_string())?;
    Ok(())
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
