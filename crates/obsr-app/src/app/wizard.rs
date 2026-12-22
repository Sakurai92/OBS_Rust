//! Auto-Configuration Wizard (window-basic-auto-config.cpp): usage →
//! video → stream info (bandwidth test) → test → apply. Encoders are
//! really tried.

use super::App;
use eframe::egui;
use obsr_core::autoconfig::{recommend, FpsPref, Recommendation, Usage};
use obsr_win::ffmpeg_out::VideoEncoder;
use std::sync::{Arc, Mutex};

pub struct Wizard {
    page: u8,
    usage: Usage,
    base: (u32, u32),
    fps: FpsPref,
    upload_mbps: f32,
    probe: Option<Arc<Mutex<Option<Vec<VideoEncoder>>>>>,
    result: Option<(Recommendation, VideoEncoder)>,
    /// bandwidth test: measured kbps (None while running), error text
    bw: Option<Arc<Mutex<Option<Result<u32, String>>>>>,
}

/// Bandwidth test (AutoConfigTestPage::TestBandwidthThread): stream a
/// CBR test pattern to the configured server for 10 s and measure what
/// ffmpeg managed to send. Twitch keys get `?bandwidthtest=true` so the
/// stream does not go live.
fn bandwidth_test(url: String, key: String, service: String, kbps: u32) -> Result<u32, String> {
    let ffmpeg = obsr_win::ffmpeg_out::find_ffmpeg();
    let key = if service.to_lowercase().contains("twitch") {
        format!("{key}?bandwidthtest=true")
    } else {
        key
    };
    let target = if key.is_empty() {
        url
    } else {
        format!("{}/{}", url.trim_end_matches('/'), key)
    };
    let br = format!("{kbps}k");
    let mut cmd = std::process::Command::new(ffmpeg);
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
        "anullsrc=r=48000:cl=stereo",
        "-t",
        "10",
        "-c:v",
        "libx264",
        "-preset",
        "ultrafast",
        "-b:v",
        &br,
        "-minrate",
        &br,
        "-maxrate",
        &br,
        "-bufsize",
        &br,
        "-x264-params",
        "nal-hrd=cbr:force-cfr=1",
        "-c:a",
        "aac",
        "-b:a",
        "128k",
        "-progress",
        "pipe:1",
        "-f",
        "flv",
        &target,
    ])
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::piped());
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let start = std::time::Instant::now();
    let out = cmd.output().map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&out.stdout);
    let bytes: u64 = text
        .lines()
        .filter_map(|l| l.strip_prefix("total_size="))
        .filter_map(|v| v.trim().parse().ok())
        .last()
        .unwrap_or(0);
    let secs = start.elapsed().as_secs_f64().max(1.0);
    if !out.status.success() && bytes == 0 {
        return Err(String::from_utf8_lossy(&out.stderr)
            .lines()
            .last()
            .unwrap_or("接続に失敗しました")
            .to_string());
    }
    Ok((bytes as f64 * 8.0 / secs / 1000.0) as u32)
}

impl Wizard {
    pub fn new(base: (u32, u32)) -> Self {
        Self {
            page: 0,
            usage: Usage::Streaming,
            base,
            fps: FpsPref::PreferHigh,
            upload_mbps: 10.0,
            probe: None,
            result: None,
            bw: None,
        }
    }
}

impl App {
    pub(super) fn wizard_window(&mut self, ctx: &egui::Context) {
        let Some(mut w) = self.wizard.take() else {
            return;
        };
        let mut open = true;
        let mut apply = false;
        let service_max = {
            let p = self.engine.shared.profile.lock();
            if p.stream_service_type == "rtmp_common" {
                obsr_core::services::load(&crate::paths::services_json_paths())
                    .into_iter()
                    .find(|s| s.name == p.stream_service_name)
                    .and_then(|s| s.max_video_bitrate)
            } else {
                None
            }
        };
        egui::Window::new("自動構成ウィザード")
            .open(&mut open)
            .collapsible(false)
            .default_width(460.0)
            .show(ctx, |ui| match w.page {
                0 => {
                    ui.heading("使用情報");
                    ui.radio_value(
                        &mut w.usage,
                        Usage::Streaming,
                        "配信のために最適化し、録画は二次的なものとする",
                    );
                    ui.radio_value(
                        &mut w.usage,
                        Usage::Recording,
                        "録画のために最適化し、配信はしない",
                    );
                    ui.radio_value(&mut w.usage, Usage::VirtualCam, "仮想カメラのみ使用する");
                    if ui.button("次へ").clicked() {
                        w.page = 1;
                    }
                }
                1 => {
                    ui.heading("映像設定");
                    ui.horizontal(|ui| {
                        ui.label("基本 (キャンバス) 解像度");
                        for (l, r) in [
                            ("1920x1080", (1920, 1080)),
                            ("2560x1440", (2560, 1440)),
                            ("1280x720", (1280, 720)),
                        ] {
                            ui.radio_value(&mut w.base, r, l);
                        }
                    });
                    ui.label("FPS");
                    ui.radio_value(
                        &mut w.fps,
                        FpsPref::PreferHigh,
                        "60または30のいずれか、可能なら60を優先",
                    );
                    ui.radio_value(
                        &mut w.fps,
                        FpsPref::PreferRes,
                        "60または30のいずれか、高解像度を優先",
                    );
                    ui.radio_value(&mut w.fps, FpsPref::Fixed(60), "60");
                    ui.radio_value(&mut w.fps, FpsPref::Fixed(30), "30");
                    ui.horizontal(|ui| {
                        if ui.button("戻る").clicked() {
                            w.page = 0;
                        }
                        if ui.button("次へ").clicked() {
                            w.page = if w.usage == Usage::Streaming { 2 } else { 3 };
                        }
                    });
                }
                2 => {
                    ui.heading("配信情報");
                    ui.label("配信サービスとストリームキーは 設定 → 配信 で設定します。");
                    if let Some(m) = service_max {
                        ui.label(format!("選択中のサービスの最大映像ビットレート: {m} Kbps"));
                    }
                    ui.horizontal(|ui| {
                        ui.label("アップロード速度");
                        ui.add(
                            egui::DragValue::new(&mut w.upload_mbps)
                                .range(0.5..=1000.0)
                                .speed(0.5)
                                .suffix(" Mbps"),
                        );
                    });
                    let running =
                        w.bw.as_ref()
                            .map(|b| b.lock().unwrap().is_none())
                            .unwrap_or(false);
                    if running {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label("帯域テスト中… (約10秒)");
                        });
                        ui.ctx().request_repaint();
                    } else if ui.button("帯域テストを実行").clicked() {
                        let p = self.engine.shared.profile.lock().clone();
                        let slot = Arc::new(Mutex::new(None));
                        let s2 = slot.clone();
                        let cap = service_max.unwrap_or(10000).max(2500);
                        std::thread::spawn(move || {
                            let r = bandwidth_test(
                                p.stream_server,
                                p.stream_key,
                                p.stream_service_name,
                                cap,
                            );
                            *s2.lock().unwrap() = Some(r);
                        });
                        w.bw = Some(slot);
                    }
                    if let Some(b) = &w.bw {
                        match &*b.lock().unwrap() {
                            Some(Ok(k)) => {
                                ui.label(format!("測定結果: {k} Kbps"));
                                w.upload_mbps = (*k as f32 / 1000.0).max(0.5);
                            }
                            Some(Err(e)) => {
                                ui.colored_label(
                                    egui::Color32::RED,
                                    format!("帯域テスト失敗: {e}"),
                                );
                            }
                            None => {}
                        }
                    }
                    ui.label("※ Twitch 以外のサービスではテスト中に実際に配信されます");
                    ui.horizontal(|ui| {
                        if ui.button("戻る").clicked() {
                            w.page = 1;
                        }
                        if ui.button("次へ").clicked() {
                            w.page = 3;
                        }
                    });
                }
                3 => {
                    ui.heading("最終結果");
                    let probe = w.probe.get_or_insert_with(|| {
                        let slot = Arc::new(Mutex::new(None));
                        let s2 = slot.clone();
                        std::thread::spawn(move || {
                            let ff = obsr_win::ffmpeg_out::find_ffmpeg();
                            let ok: Vec<_> = [
                                VideoEncoder::NvencH264,
                                VideoEncoder::QsvH264,
                                VideoEncoder::AmfH264,
                                VideoEncoder::X264,
                            ]
                            .into_iter()
                            .filter(|e| e.probe(&ff))
                            .collect();
                            *s2.lock().unwrap() = Some(ok);
                        });
                        slot
                    });
                    let found = probe.lock().unwrap().clone();
                    match found {
                        None => {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label("エンコーダをテストしています...");
                            });
                            ctx.request_repaint();
                        }
                        Some(encs) => {
                            let enc = encs.first().copied().unwrap_or(VideoEncoder::X264);
                            let hw = enc != VideoEncoder::X264;
                            let upload = (w.usage == Usage::Streaming)
                                .then(|| (w.upload_mbps * 1000.0) as u32);
                            let r = recommend(w.usage, w.base, w.fps, upload, service_max, hw);
                            egui::Grid::new("wiz").show(ui, |ui| {
                                ui.label("基本 (キャンバス) 解像度");
                                ui.label(format!("{}x{}", w.base.0, w.base.1));
                                ui.end_row();
                                ui.label("出力 (スケーリング) 解像度");
                                ui.label(format!("{}x{}", r.output.0, r.output.1));
                                ui.end_row();
                                ui.label("FPS");
                                ui.label(r.fps.to_string());
                                ui.end_row();
                                ui.label("エンコーダ");
                                ui.label(enc.label());
                                ui.end_row();
                                ui.label("映像ビットレート");
                                ui.label(format!("{} Kbps", r.video_kbps));
                                ui.end_row();
                                ui.label("音声ビットレート");
                                ui.label(format!("{} Kbps", r.audio_kbps));
                                ui.end_row();
                            });
                            w.result = Some((r, enc));
                            ui.horizontal(|ui| {
                                if ui.button("戻る").clicked() {
                                    w.page = 1;
                                }
                                if ui.button("設定を適用").clicked() {
                                    apply = true;
                                }
                            });
                        }
                    }
                }
                _ => {}
            });
        if apply {
            if let Some((r, enc)) = w.result.take() {
                let mut p = self.engine.shared.profile.lock().clone();
                p.base_width = w.base.0;
                p.base_height = w.base.1;
                p.output_width = r.output.0;
                p.output_height = r.output.1;
                // AutoConfig::SaveSettings: FPSType 0 + FPSCommon
                p.fps_type = 0;
                p.fps_common = r.fps.to_string();
                p.fps_num = r.fps;
                p.fps_den = 1;
                p.video_bitrate_kbps = r.video_kbps;
                p.audio_bitrate_kbps = r.audio_kbps;
                // live: bitrate / encoder; video size needs a restart like OBS
                {
                    let mut live = self.engine.shared.profile.lock();
                    live.video_bitrate_kbps = r.video_kbps;
                    live.audio_bitrate_kbps = r.audio_kbps;
                }
                *self.engine.shared.encoder.lock() = enc;
                match self.paths.save_profile(&p, enc.obs_id()) {
                    Ok(()) => {
                        self.msg("自動構成の設定を保存しました（解像度・FPS は再起動後に反映）")
                    }
                    Err(e) => self.msg(format!("設定を保存できません: {e}")),
                }
            }
            return;
        }
        if open {
            self.wizard = Some(w);
        }
    }
}
