//! View → Stats (window-basic-stats.cpp): CPU, memory, disk space, render
//! times, skipped frames and per-output bitrate / dropped frames.

use super::App;
use eframe::egui;
use obsr_core::locale::{tr, trf};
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
    /// recording bitrates measured so far (sum, count)
    rec_rates: (f64, u32),
}

impl Stats {
    /// "統計をリセット" (button and OBSBasic.ResetStats hotkey).
    pub fn reset(&mut self) {
        self.reset_pending = true;
    }
}

/// Danger above `bad`, warning above `warn` (setClasses "text-danger" / "text-warning").
fn level(ui: &egui::Ui, v: f64, warn: f64, bad: f64) -> egui::Color32 {
    let s = ui.visuals();
    if v > bad {
        s.error_fg_color
    } else if v > warn {
        s.warn_fg_color
    } else {
        s.text_color()
    }
}

fn frames(a: u64, b: u64) -> (String, f64) {
    let p = if b > 0 { a as f64 / b as f64 * 100.0 } else { 0.0 };
    (format!("{a} / {b} ({p:.1}%)"), p)
}

fn free_space(b: u64) -> String {
    let mb = b as f64 / 1048576.0;
    match b {
        0x100_0000_0001.. => format!("{:.1} TB", mb / 1048576.0),
        0x4000_0001.. => format!("{:.1} GB", mb / 1024.0),
        _ => format!("{mb:.1} MB"),
    }
}

fn sent(b: u64) -> String {
    let mb = b as f64 / 1048576.0;
    if mb > 1024.0 {
        format!("{:.1} GiB", mb / 1024.0)
    } else {
        format!("{mb:.1} MiB")
    }
}

fn rate(kbps: f64) -> String {
    if kbps >= 10_000.0 {
        format!("{:.0} Mb/s", kbps / 1000.0)
    } else {
        format!("{kbps:.0} kb/s")
    }
}

impl App {
    /// OBSBasicStats, shown in its dock.
    pub(super) fn stats_dock(&mut self, ui: &mut egui::Ui) {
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
        let mut rec_path = self.engine.shared.profile.lock().rec_path.clone();
        if rec_path.is_empty() {
            rec_path = obsr_win::engine::default_video_dir().display().to_string();
        }
        let fps_set = {
            let p = self.engine.shared.profile.lock();
            p.fps_num as f64 / p.fps_den.max(1) as f64
        };
        let free = obsr_win::engine::disk_free_bytes(std::path::Path::new(&rec_path)).unwrap_or(0);
        const GB: f64 = 1073741824.0;
        egui::ScrollArea::both().auto_shrink(false).show(ui, |ui| {
            let plain = ui.visuals().text_color();
            let enc = self.engine.output_stats(OutputKind::Streaming).or_else(|| self.engine.output_stats(OutputKind::Recording));
            let (skipped_enc, p_enc) = frames(enc.map(|e| e.1).unwrap_or(0), enc.map(|e| e.2).unwrap_or(0));
            let (missed, p_missed) = frames(skipped, total);
            // seconds until the disk is full at the recording's average rate
            let full = match self.stats.rec_rates {
                (sum, n) if n > 0 && sum > 0.0 => {
                    let m = (free as f64 / (sum / n as f64 / 8.0 * 1000.0)) as u64 / 60;
                    trf("Basic.Stats.DiskFullIn.Text", &[&(m / 60), &(m % 60)])
                }
                _ => String::new(),
            };
            let left = [
                ("Basic.Stats.CPUUsage", format!("{:.1}%", self.stats.cpu), plain),
                ("Basic.Stats.HDDSpaceAvailable", free_space(free), level(ui, -(free as f64), -5.0 * GB, -GB)),
                ("Basic.Stats.DiskFullIn", full, plain),
                ("Basic.Stats.MemoryUsage", format!("{:.1} MB", obsr_win::engine::process_memory_bytes() as f64 / 1048576.0), plain),
            ];
            let right = [
                ("FPS", format!("{:.2}", st.fps), level(ui, -(st.fps as f64), -fps_set * 0.95, -fps_set * 0.8)),
                ("Basic.Stats.AverageTimeToRender", format!("{:.1} ms", st.render_ms), level(ui, st.render_ms as f64, 750.0 / fps_set, 1000.0 / fps_set)),
                ("Basic.Stats.MissedFrames", missed, level(ui, p_missed, 1.0, 5.0)),
                ("Basic.Stats.SkippedFrames", skipped_enc, level(ui, p_enc, 1.0, 5.0)),
            ];
            egui::Grid::new("stats_top").num_columns(4).spacing([16.0, 4.0]).show(ui, |ui| {
                for (a, b) in left.into_iter().zip(right) {
                    for (k, v, c) in [a, b] {
                        ui.label(if k == "FPS" { k } else { tr(k) });
                        ui.colored_label(c, v);
                    }
                    ui.end_row();
                }
            });
            ui.separator();
            egui::Grid::new("stats_out").num_columns(5).spacing([16.0, 4.0]).show(ui, |ui| {
                for h in ["", "Basic.Stats.Status", "Basic.Stats.DroppedFrames", "Basic.Stats.MegabytesSent", "Basic.Stats.Bitrate"] {
                    ui.strong(if h.is_empty() { h } else { tr(h) });
                }
                ui.end_row();
                for (i, kind) in [OutputKind::Streaming, OutputKind::Recording].into_iter().enumerate() {
                    let rec = i == 1;
                    ui.label(tr(if rec { "Basic.Stats.Output.Recording" } else { "Basic.Stats.Output.Stream" }));
                    let now_stats = self.engine.output_stats(kind);
                    let (text, color) = match now_stats {
                        None => ("Basic.Stats.Status.Inactive", plain),
                        Some(_) if rec => ("Basic.Stats.Status.Recording", plain),
                        Some(_) if !self.engine.output_connected(kind) => ("Basic.Stats.Status.Reconnecting", ui.visuals().error_fg_color),
                        Some(_) => ("Basic.Stats.Status.Live", egui::Color32::from_rgb(0x59, 0xd9, 0x66)),
                    };
                    ui.colored_label(color, tr(text));
                    let (bytes, drop, n) = now_stats.unwrap_or_default();
                    let ob = self.stats.out_base[i];
                    let (t, p) = frames(drop.saturating_sub(ob.0), n.saturating_sub(ob.1));
                    if rec {
                        ui.label("");
                    } else {
                        ui.colored_label(level(ui, p, 1.0, 5.0), t);
                    }
                    ui.label(sent(bytes));
                    let r = &mut self.stats.rate[i];
                    match r.0 {
                        _ if now_stats.is_none() => *r = (None, 0.0),
                        Some((t, b)) if now.duration_since(t).as_secs_f64() >= 1.0 => {
                            r.1 = bytes.saturating_sub(b) as f64 * 8.0 / now.duration_since(t).as_secs_f64() / 1000.0;
                            r.0 = Some((now, bytes));
                            if rec {
                                self.stats.rec_rates.0 += r.1;
                                self.stats.rec_rates.1 += 1;
                            }
                        }
                        None => {
                            r.0 = Some((now, bytes));
                            if rec {
                                self.stats.rec_rates = (0.0, 0);
                            }
                        }
                        _ => {}
                    }
                    ui.label(rate(self.stats.rate[i].1));
                    ui.end_row();
                }
            });
            ui.add_space(6.0);
            if ui.button(tr("Basic.Stats.ResetStats")).clicked() {
                self.stats.reset();
            }
        });
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_like_obs() {
        assert_eq!(frames(1, 200), ("1 / 200 (0.5%)".into(), 0.5));
        assert_eq!((free_space(5 << 30), free_space(3 << 40), free_space(1 << 29)), ("5.0 GB".into(), "3.0 TB".into(), "512.0 MB".into()));
        assert_eq!((sent(2 << 30), rate(12_400.0), rate(900.0)), ("2.0 GiB".into(), "12 Mb/s".into(), "900 kb/s".into()));
    }
}
