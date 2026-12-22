//! View → Stats (window-basic-stats.cpp): CPU, memory, disk space, render
//! times, skipped frames and per-output bitrate / dropped frames.

use super::App;
use eframe::egui;
use obsr_win::engine::OutputKind;
use std::time::Instant;

#[derive(Default)]
pub struct Stats {
    pub open: bool,
    last: Option<(Instant, u64)>,
    cpu: f64,
    /// per output: (time, bytes) for the bitrate
    rate: [(Option<(Instant, u64)>, f64); 2],
    /// counters at the last reset (OBSBasicStats::Reset): (skipped, total)
    base: (u64, u64),
    /// per output (dropped, frames) at the last reset
    out_base: [(u64, u64); 2],
    reset_pending: bool,
}

impl Stats {
    /// "統計をリセット" (button and OBSBasic.ResetStats hotkey).
    pub fn reset(&mut self) {
        self.reset_pending = true;
    }
}

fn human(b: u64) -> String {
    let b = b as f64;
    if b >= 1e9 {
        format!("{:.1} GB", b / 1073741824.0)
    } else {
        format!("{:.1} MB", b / 1048576.0)
    }
}

impl App {
    pub(super) fn stats_window(&mut self, ctx: &egui::Context) {
        if !self.stats.open {
            return;
        }
        let now = Instant::now();
        let cpu_t = obsr_win::engine::process_cpu_time();
        if let Some((t, c)) = self.stats.last {
            let dt = now.duration_since(t).as_secs_f64();
            if dt >= 1.0 {
                let cores = std::thread::available_parallelism()
                    .map(|n| n.get())
                    .unwrap_or(1) as f64;
                self.stats.cpu = (cpu_t - c) as f64 / 1e7 / dt / cores * 100.0;
                self.stats.last = Some((now, cpu_t));
            }
        } else {
            self.stats.last = Some((now, cpu_t));
        }
        let st = self.engine.shared.stats.lock().clone();
        if std::mem::take(&mut self.stats.reset_pending) {
            self.stats.base = (st.skipped_frames, st.total_frames);
            for (i, k) in [OutputKind::Streaming, OutputKind::Recording].into_iter().enumerate() {
                self.stats.out_base[i] = self
                    .engine
                    .output_stats(k)
                    .map(|(_, d, f)| (d, f))
                    .unwrap_or((0, 0));
            }
        }
        let skipped = st.skipped_frames.saturating_sub(self.stats.base.0);
        let total = st.total_frames.saturating_sub(self.stats.base.1);
        let rec_path = self.engine.shared.profile.lock().rec_path.clone();
        let mut open = true;
        egui::Window::new("統計")
            .open(&mut open)
            .default_size([560.0, 300.0])
            .show(ctx, |ui| {
                egui::Grid::new("stats_top")
                    .num_columns(4)
                    .striped(true)
                    .show(ui, |ui| {
                        ui.label("CPU使用率");
                        ui.label(format!("{:.1}%", self.stats.cpu));
                        ui.label("ディスク空き容量");
                        ui.label(
                            obsr_win::engine::disk_free_bytes(std::path::Path::new(&rec_path))
                                .map(human)
                                .unwrap_or_else(|| "-".into()),
                        );
                        ui.end_row();
                        ui.label("メモリ使用量");
                        ui.label(human(obsr_win::engine::process_memory_bytes()));
                        ui.label("FPS");
                        ui.label(format!("{:.2}", st.fps));
                        ui.end_row();
                        ui.label("フレームのレンダリングにかかる平均時間");
                        ui.label(format!("{:.1} ms", st.render_ms));
                        ui.label("レンダリングラグにより逃したフレーム");
                        let pct = if total > 0 {
                            skipped as f64 / total as f64 * 100.0
                        } else {
                            0.0
                        };
                        ui.label(format!("{skipped} / {total} ({pct:.1}%)"));
                        ui.end_row();
                    });
                ui.separator();
                egui::Grid::new("stats_out")
                    .num_columns(5)
                    .striped(true)
                    .show(ui, |ui| {
                        for h in [
                            "出力",
                            "状態",
                            "エンコードでドロップ",
                            "出力データの合計",
                            "ビットレート",
                        ] {
                            ui.strong(h);
                        }
                        ui.end_row();
                        for (i, (kind, label)) in [
                            (OutputKind::Streaming, "配信"),
                            (OutputKind::Recording, "録画"),
                        ]
                        .into_iter()
                        .enumerate()
                        {
                            ui.label(label);
                            match self.engine.output_stats(kind) {
                                Some((bytes, drop, frames)) => {
                                    let ob = self.stats.out_base[i];
                                    let drop = drop.saturating_sub(ob.0);
                                    let frames = frames.saturating_sub(ob.1);
                                    ui.label("アクティブ");
                                    let p = if frames > 0 {
                                        drop as f64 / frames as f64 * 100.0
                                    } else {
                                        0.0
                                    };
                                    ui.label(format!("{drop} / {frames} ({p:.1}%)"));
                                    ui.label(human(bytes));
                                    let r = &mut self.stats.rate[i];
                                    match r.0 {
                                        Some((t, b))
                                            if now.duration_since(t).as_secs_f64() >= 1.0 =>
                                        {
                                            r.1 = bytes.saturating_sub(b) as f64 * 8.0
                                                / now.duration_since(t).as_secs_f64()
                                                / 1000.0;
                                            r.0 = Some((now, bytes));
                                        }
                                        None => r.0 = Some((now, bytes)),
                                        _ => {}
                                    }
                                    ui.label(format!("{:.0} kb/s", r.1));
                                }
                                None => {
                                    self.stats.rate[i] = (None, 0.0);
                                    ui.label("非アクティブ");
                                    ui.label("-");
                                    ui.label("-");
                                    ui.label("-");
                                }
                            }
                            ui.end_row();
                        }
                    });
                ui.separator();
                if ui.button("リセット").clicked() {
                    self.stats.reset();
                }
            });
        self.stats.open = open;
        ctx.request_repaint_after(std::time::Duration::from_millis(500));
    }
}
