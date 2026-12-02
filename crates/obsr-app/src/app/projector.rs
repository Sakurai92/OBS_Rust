//! Projectors (OBSProjector): program projector and the multiview, each in
//! its own OS window. Multiview layout = OBS' default "Horizontal, Top
//! (8 scenes)": preview + program on top, scenes in two rows below.

use super::*;
use crate::locale::{tr, trf};
use crate::theme::*;
use eframe::egui::{Align2, FontId, StrokeKind};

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
                            p.rect_filled(inner, 0.0, GREY8);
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
                                    Stroke::new(1.0, GREY4),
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
