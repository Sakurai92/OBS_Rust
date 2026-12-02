//! Projectors (OBSProjector): program projector and the multiview, each in
//! its own OS window. Multiview layout = OBS' default "Horizontal, Top
//! (8 scenes)": preview + program on top, scenes in two rows below.

use super::*;
use crate::locale::{tr, trf};
use crate::theme::*;
use eframe::egui::{Align2, FontId, StrokeKind};

pub(super) struct Proj {
    id: u64,
    title: String,
    tex: Option<TextureHandle>,
    serial: u64,
}

impl App {
    pub(super) fn projectors(&mut self, ctx: &egui::Context) {
        self.engine
            .shared
            .multiview
            .store(self.multiview, Ordering::Relaxed);
        if self.multiview {
            self.multiview_window(ctx);
        } else if !self.thumbs.is_empty() {
            self.thumbs.clear(); // MEMORY
        }
        if self.program_projector {
            self.program_projector_window(ctx);
        }
        self.view_projectors(ctx);
    }

    pub(super) fn open_projector(&mut self, target: obsr_win::ViewTarget) {
        let id = self.next_proj;
        self.next_proj += 1;
        let title = match &target {
            obsr_win::ViewTarget::Scene(n) => trf("Projector.Title.Scene", &[n]),
            obsr_win::ViewTarget::Source(n) => trf("Projector.Title.Source", &[n]),
            obsr_win::ViewTarget::Preview => {
                format!("{} - {}", tr("Projector.Title"), tr("StudioMode.Preview"))
            }
            obsr_win::ViewTarget::Program => {
                format!("{} - {}", tr("Projector.Title"), tr("StudioMode.Program"))
            }
        };
        self.engine.set_view(id, Some((target, 1280)));
        self.projs.push(Proj {
            id,
            title,
            tex: None,
            serial: 0,
        });
    }

    /// Scene / source / preview projectors (OBSProjector with a source).
    fn view_projectors(&mut self, ctx: &egui::Context) {
        if self.projs.is_empty() {
            return;
        }
        let frames = self.engine.shared.view_frames.lock().clone();
        let mut close = Vec::new();
        for p in &mut self.projs {
            if let Some(f) = frames.get(&p.id) {
                if f.serial != p.serial
                    && f.width > 0
                    && f.rgba.len() == (f.width * f.height * 4) as usize
                {
                    let img = egui::ColorImage::from_rgba_unmultiplied(
                        [f.width as usize, f.height as usize],
                        &f.rgba,
                    );
                    match &mut p.tex {
                        Some(t) => t.set(img, TextureOptions::LINEAR),
                        None => {
                            p.tex = Some(ctx.load_texture(
                                format!("proj-{}", p.id),
                                img,
                                TextureOptions::LINEAR,
                            ))
                        }
                    }
                    p.serial = f.serial;
                }
            }
            let tex = p.tex.clone();
            let mut toggle_full = false;
            let closed = ctx.show_viewport_immediate(
                egui::ViewportId::from_hash_of(("obs-projector", p.id)),
                egui::ViewportBuilder::default()
                    .with_title(&p.title)
                    .with_inner_size([960.0, 540.0]),
                |ui, _| {
                    let ctx = ui.ctx().clone();
                    egui::CentralPanel::default()
                        .frame(egui::Frame::new().fill(Color32::BLACK))
                        .show(ui, |ui| {
                            let full = ui.max_rect();
                            if let Some(t) = &tex {
                                let sz = t.size_vec2();
                                let k = (full.width() / sz.x).min(full.height() / sz.y);
                                ui.painter().image(
                                    t.id(),
                                    Rect::from_center_size(full.center(), sz * k),
                                    Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                                    Color32::WHITE,
                                );
                            }
                            let r = ui.interact(full, ui.scope_id().with("vproj"), Sense::click());
                            if r.double_clicked() {
                                toggle_full = true;
                            }
                            r.context_menu(|ui| {
                                if ui.button(trf("Projector.Display", &["1"])).clicked() {
                                    toggle_full = true;
                                    ui.close();
                                }
                            });
                        });
                    if toggle_full {
                        let f = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
                        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!f));
                    }
                    ctx.input(|i| {
                        i.viewport().close_requested() || i.key_pressed(egui::Key::Escape)
                    })
                },
            );
            if closed {
                close.push(p.id);
            }
        }
        for id in close {
            self.engine.set_view(id, None);
            self.projs.retain(|p| p.id != id);
        }
    }

    fn update_thumbs(&mut self, ctx: &egui::Context) {
        let th = self.engine.shared.thumbs.lock().clone();
        for (name, f) in th {
            if f.width == 0 || f.rgba.len() != (f.width * f.height * 4) as usize {
                continue;
            }
            let cur = self.thumbs.get(&name).map(|(_, s)| *s);
            if cur == Some(f.serial) {
                continue;
            }
            let img = egui::ColorImage::from_rgba_unmultiplied(
                [f.width as usize, f.height as usize],
                &f.rgba,
            );
            match self.thumbs.get_mut(&name) {
                Some((t, s)) => {
                    t.set(img, TextureOptions::LINEAR);
                    *s = f.serial;
                }
                None => {
                    let t = ctx.load_texture(format!("mv-{name}"), img, TextureOptions::LINEAR);
                    self.thumbs.insert(name, (t, f.serial));
                }
            }
        }
    }

    fn multiview_window(&mut self, ctx: &egui::Context) {
        self.update_thumbs(ctx);
        let (order, program, preview) = {
            let c = self.engine.shared.collection.lock();
            (
                c.scene_order.clone(),
                c.current_program_scene.clone(),
                c.current_scene.clone(),
            )
        };
        let studio = self.studio();
        let mut clicked: Option<(String, bool)> = None;
        let closed = ctx.show_viewport_immediate(
            egui::ViewportId::from_hash_of("obs-multiview"),
            egui::ViewportBuilder::default()
                .with_title(tr("Projector.Title.Multiview"))
                .with_inner_size([1280.0, 720.0]),
            |ui, _| {
                let ctx = ui.ctx().clone();
                egui::CentralPanel::default()
                    .frame(egui::Frame::new().fill(Color32::BLACK))
                    .show(ui, |ui| {
                        let full = ui.max_rect();
                        // 16:9 grid: top half = 2 big cells, bottom = 2 rows x 4
                        let cw = full.width() / 4.0;
                        let ch = full.height() / 4.0;
                        let p = ui.painter();
                        let draw = |p: &egui::Painter,
                                    r: Rect,
                                    tex: Option<&TextureHandle>,
                                    label: &str,
                                    border: Option<Color32>| {
                            let inner = r.shrink(2.0);
                            p.rect_filled(inner, 0.0, GREY8());
                            if let Some(t) = tex {
                                let sz = t.size_vec2();
                                let k = (inner.width() / sz.x).min(inner.height() / sz.y);
                                let ir = Rect::from_center_size(inner.center(), sz * k);
                                p.image(
                                    t.id(),
                                    ir,
                                    Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                                    Color32::WHITE,
                                );
                            }
                            let lr = Rect::from_min_size(
                                Pos2::new(inner.center().x - 80.0, inner.max.y - 24.0),
                                EVec2::new(160.0, 20.0),
                            );
                            p.rect_filled(lr, 0.0, Color32::from_black_alpha(180));
                            p.text(
                                lr.center(),
                                Align2::CENTER_CENTER,
                                label,
                                FontId::proportional(13.0),
                                Color32::WHITE,
                            );
                            if let Some(c) = border {
                                p.rect_stroke(inner, 0.0, Stroke::new(3.0, c), StrokeKind::Inside);
                            } else {
                                p.rect_stroke(
                                    inner,
                                    0.0,
                                    Stroke::new(1.0, GREY4()),
                                    StrokeKind::Inside,
                                );
                            }
                        };
                        let prev_tex = if studio {
                            self.studio_tex.as_ref()
                        } else {
                            self.preview.as_ref()
                        };
                        let top_l = Rect::from_min_size(full.min, EVec2::new(cw * 2.0, ch * 2.0));
                        let top_r = top_l.translate(EVec2::new(cw * 2.0, 0.0));
                        draw(
                            p,
                            top_l,
                            prev_tex,
                            tr("StudioMode.Preview"),
                            Some(Color32::from_rgb(0, 210, 0)),
                        );
                        draw(
                            p,
                            top_r,
                            self.preview.as_ref(),
                            tr("StudioMode.Program"),
                            Some(Color32::from_rgb(210, 0, 0)),
                        );
                        for (i, name) in order.iter().take(8).enumerate() {
                            let (col, row) = (i % 4, i / 4);
                            let r = Rect::from_min_size(
                                Pos2::new(
                                    full.min.x + col as f32 * cw,
                                    full.min.y + ch * 2.0 + row as f32 * ch,
                                ),
                                EVec2::new(cw, ch),
                            );
                            let border = if *name == program {
                                Some(Color32::from_rgb(210, 0, 0))
                            } else if studio && *name == preview {
                                Some(Color32::from_rgb(0, 210, 0))
                            } else {
                                None
                            };
                            draw(
                                p,
                                r,
                                self.thumbs.get(name).map(|(t, _)| t),
                                &format!("{} {}", i + 1, name),
                                border,
                            );
                            let resp =
                                ui.interact(r, ui.scope_id().with(("mv", i)), Sense::click());
                            if resp.clicked() {
                                clicked = Some((name.clone(), false));
                            }
                            if resp.double_clicked() {
                                clicked = Some((name.clone(), true));
                            }
                        }
                    });
                ctx.input(|i| i.viewport().close_requested())
            },
        );
        if let Some((name, dbl)) = clicked {
            if studio {
                self.with_coll(|c| c.current_scene = name.clone());
                if dbl {
                    self.engine.transition_to(&name);
                }
            } else {
                self.select_scene(&name);
            }
        }
        if closed {
            self.multiview = false;
        }
    }

    fn program_projector_window(&mut self, ctx: &egui::Context) {
        let tex = self.preview.clone();
        let mut toggle_full = false;
        let closed = ctx.show_viewport_immediate(
            egui::ViewportId::from_hash_of("obs-program-projector"),
            egui::ViewportBuilder::default()
                .with_title(format!(
                    "{} - {}",
                    tr("Projector.Title"),
                    tr("StudioMode.Program")
                ))
                .with_inner_size([960.0, 540.0]),
            |ui, _| {
                let ctx = ui.ctx().clone();
                egui::CentralPanel::default()
                    .frame(egui::Frame::new().fill(Color32::BLACK))
                    .show(ui, |ui| {
                        let full = ui.max_rect();
                        if let Some(t) = &tex {
                            let sz = t.size_vec2();
                            let k = (full.width() / sz.x).min(full.height() / sz.y);
                            ui.painter().image(
                                t.id(),
                                Rect::from_center_size(full.center(), sz * k),
                                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                                Color32::WHITE,
                            );
                        }
                        let r = ui.interact(full, ui.scope_id().with("proj"), Sense::click());
                        if r.double_clicked() {
                            toggle_full = true;
                        }
                        r.context_menu(|ui| {
                            if ui.button(trf("Projector.Display", &["1"])).clicked() {
                                toggle_full = true;
                                ui.close();
                            }
                        });
                    });
                if toggle_full {
                    let f = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!f));
                }
                ctx.input(|i| i.viewport().close_requested() || i.key_pressed(egui::Key::Escape))
            },
        );
        if closed {
            self.program_projector = false;
        }
    }
}

impl App {
    /// View → 統計 (OBSBasicStats): CPU, memory, render time, frames, outputs.
    pub(super) fn stats_dialog(&mut self, ctx: &egui::Context) {
        if !self.stats_window {
            return;
        }
        let st = self.engine.shared.stats.lock().clone();
        let cpu = self.cpu.sample();
        let mem = obsr_win::engine::process_memory_bytes() as f64 / 1048576.0;
        let rec = self.engine.output_bytes(OutputKind::Recording);
        let strm = self.engine.output_bytes(OutputKind::Streaming);
        let mut opened = std::mem::take(&mut self.opened_dialogs);
        let (closed, _, _) = dialog(
            ctx,
            "stats",
            tr("Basic.Stats"),
            [640.0, 420.0],
            &mut opened,
            false,
            |ui| {
                egui::Grid::new("stats-grid")
                    .num_columns(4)
                    .spacing([24.0, 6.0])
                    .show(ui, |ui| {
                        let pct = |a: u64, b: u64| {
                            if b > 0 {
                                a as f64 * 100.0 / b as f64
                            } else {
                                0.0
                            }
                        };
                        ui.label(tr("Basic.Stats.CPUUsage"));
                        ui.label(format!("{cpu:.1}%"));
                        ui.label(tr("Basic.Stats.MemoryUsage"));
                        ui.label(format!("{mem:.1} MB"));
                        ui.end_row();
                        ui.label("FPS");
                        ui.label(format!("{:.2}", st.fps));
                        ui.label(tr("Basic.Stats.AverageTimeToRender"));
                        ui.label(format!("{:.1} ms", st.render_ms));
                        ui.end_row();
                        ui.label(tr("Basic.Stats.MissedFrames"));
                        ui.label(format!(
                            "{} / {} ({:.1}%)",
                            st.skipped_frames,
                            st.total_frames,
                            pct(st.skipped_frames, st.total_frames)
                        ));
                        ui.end_row();
                    });
                ui.add_space(10.0);
                ui.separator();
                egui::Grid::new("stats-out")
                    .num_columns(4)
                    .striped(true)
                    .spacing([24.0, 6.0])
                    .show(ui, |ui| {
                        for h in [
                            "",
                            "Basic.Stats.Status",
                            "Basic.Stats.MegabytesSent",
                            "Basic.Stats.Bitrate",
                        ] {
                            ui.strong(if h.is_empty() { "" } else { tr(h) });
                        }
                        ui.end_row();
                        ui.label(tr("Basic.Stats.Output.Stream"));
                        ui.label(tr(if st.streaming_since.is_some() {
                            "Basic.Stats.Status.Live"
                        } else {
                            "Basic.Stats.Status.Inactive"
                        }));
                        ui.label(format!("{:.1} MB", strm as f64 / 1048576.0));
                        ui.label(format!("{} kb/s", st.stream_kbps));
                        ui.end_row();
                        ui.label(tr("Basic.Stats.Output.Recording"));
                        ui.label(tr(if st.recording_since.is_some() {
                            "Basic.Stats.Status.Recording"
                        } else {
                            "Basic.Stats.Status.Inactive"
                        }));
                        ui.label(format!("{:.1} MB", rec as f64 / 1048576.0));
                        ui.label("");
                        ui.end_row();
                    });
            },
        );
        self.opened_dialogs = opened;
        if closed {
            self.stats_window = false;
        }
    }
}

impl App {
    /// オーディオの詳細プロパティ (OBSAdvAudio): volume, balance, sync
    /// offset, monitoring and tracks of every audio source.
    pub(super) fn adv_audio_dialog(&mut self, ctx: &egui::Context) {
        if !self.adv_audio {
            return;
        }
        let list: Vec<Source> = {
            let c = self.engine.shared.collection.lock();
            c.global_audio
                .iter()
                .map(|(_, s)| s.clone())
                .chain(c.sources.iter().filter(|s| s.has_audio()).cloned())
                .collect()
        };
        let mut edited: Vec<Source> = Vec::new();
        let mut opened = std::mem::take(&mut self.opened_dialogs);
        let (closed, _, _) = dialog(
            ctx,
            "advaudio",
            tr("Basic.AdvAudio"),
            [1060.0, 420.0],
            &mut opened,
            false,
            |ui| {
                egui::Grid::new("adv-audio")
                    .num_columns(7)
                    .striped(true)
                    .spacing([14.0, 6.0])
                    .show(ui, |ui| {
                        for h in [
                            "Basic.AdvAudio.Name",
                            "Basic.AdvAudio.Volume",
                            "Basic.AdvAudio.Mono",
                            "Basic.AdvAudio.Balance",
                            "Basic.AdvAudio.SyncOffset",
                            "Basic.AdvAudio.Monitoring",
                            "Basic.AdvAudio.AudioTracks",
                        ] {
                            ui.strong(tr(h));
                        }
                        ui.end_row();
                        for src in &list {
                            let mut s = src.clone();
                            ui.label(&s.name);
                            let mut db = obsr_core::audio::mul_to_db(s.volume).max(-100.0);
                            if ui
                                .add(
                                    egui::DragValue::new(&mut db)
                                        .range(-100.0..=26.0)
                                        .speed(0.1)
                                        .suffix(" dB")
                                        .fixed_decimals(1),
                                )
                                .changed()
                            {
                                s.volume = obsr_core::audio::db_to_mul(db);
                            }
                            let mut mono = s.flags & 1 != 0; // OBS_SOURCE_FLAG_FORCE_MONO
                            if ui.checkbox(&mut mono, "").changed() {
                                s.flags = if mono { s.flags | 1 } else { s.flags & !1 };
                            }
                            ui.add(egui::Slider::new(&mut s.balance, 0.0..=1.0).show_value(false));
                            let mut ms = s.sync / 1_000_000;
                            if ui
                                .add(
                                    egui::DragValue::new(&mut ms)
                                        .range(-950..=20000)
                                        .suffix(" ms"),
                                )
                                .changed()
                            {
                                s.sync = ms * 1_000_000;
                            }
                            let names = [
                                "Basic.AdvAudio.Monitoring.None",
                                "Basic.AdvAudio.Monitoring.MonitorOnly",
                                "Basic.AdvAudio.Monitoring.Both",
                            ];
                            egui::ComboBox::from_id_salt(("mon", &s.name))
                                .width(170.0)
                                .selected_text(tr(names[s.monitoring_type.clamp(0, 2) as usize]))
                                .show_ui(ui, |ui| {
                                    for (i, n) in names.iter().enumerate() {
                                        ui.selectable_value(
                                            &mut s.monitoring_type,
                                            i as i64,
                                            tr(n),
                                        );
                                    }
                                });
                            ui.horizontal(|ui| {
                                for t in 0..6 {
                                    let mut on = s.mixers & (1 << t) != 0;
                                    if ui.checkbox(&mut on, format!("{}", t + 1)).changed() {
                                        s.mixers = if on {
                                            s.mixers | (1 << t)
                                        } else {
                                            s.mixers & !(1 << t)
                                        };
                                    }
                                }
                            });
                            ui.end_row();
                            if s.volume != src.volume
                                || s.flags != src.flags
                                || s.balance != src.balance
                                || s.sync != src.sync
                                || s.monitoring_type != src.monitoring_type
                                || s.mixers != src.mixers
                            {
                                edited.push(s);
                            }
                        }
                    });
            },
        );
        self.opened_dialogs = opened;
        for s in edited {
            self.with_coll(|c| {
                if let Some(x) = source_any_mut(c, &s.name) {
                    x.volume = s.volume;
                    x.flags = s.flags;
                    x.balance = s.balance;
                    x.sync = s.sync;
                    x.monitoring_type = s.monitoring_type;
                    x.mixers = s.mixers;
                }
            });
        }
        if closed {
            self.adv_audio = false;
        }
    }
}
