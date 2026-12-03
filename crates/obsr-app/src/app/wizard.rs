//! Auto-Configuration Wizard (window-basic-auto-config.cpp): usage →
//! video → stream info → test → apply. The bandwidth test is replaced by
//! the upload speed the user enters; encoders are really tried.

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
                    ui.heading("使用目的");
                    ui.radio_value(
                        &mut w.usage,
                        Usage::Streaming,
                        "配信のために最適化し、録画は二次的とする",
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
                        "60 または 30 (可能なら 60 を優先)",
                    );
                    ui.radio_value(
                        &mut w.fps,
                        FpsPref::PreferRes,
                        "60 または 30 (高解像度を優先)",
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
                    ui.label(
                        "※ 回線速度テストの代わりに、測定済みのアップロード速度を入力してください",
                    );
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
