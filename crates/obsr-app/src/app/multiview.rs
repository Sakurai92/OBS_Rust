//! Multiview (multiview.cpp): preview + program on top (or bottom) and a
//! grid of scene thumbnails. Click selects the preview scene (studio mode)
//! or switches; double-click transitions.

use super::App;
use eframe::egui::{
    self, Color32, Pos2, Rect, Stroke, TextureHandle, TextureOptions, Vec2 as EVec2,
};
use std::collections::HashMap;
use std::sync::atomic::Ordering;

#[derive(Default)]
pub struct MultiviewState {
    pub open: bool,
    textures: HashMap<String, (TextureHandle, u64)>,
}

/// Grid for a layout: (big cells on top?, scene columns, scene rows).
fn layout(l: u32) -> (bool, usize, usize) {
    match l {
        1 => (false, 4, 2),
        4 => (true, 2, 2),
        6 => (true, 6, 4),
        _ => (true, 4, 2),
    }
}

impl App {
    pub(super) fn multiview_window(&mut self, ctx: &egui::Context) {
        let open = self.mv.open;
        self.engine
            .shared
            .multiview_on
            .store(open, Ordering::Relaxed);
        if !open {
            self.mv.textures.clear();
            return;
        }
        // upload changed thumbnails
        {
            let frames = self.engine.shared.multiview.lock();
            for (name, f) in frames.iter() {
                let fresh = self.mv.textures.get(name).map(|t| t.1) != Some(f.serial);
                if fresh && f.width > 0 && f.rgba.len() == (f.width * f.height * 4) as usize {
                    let img = egui::ColorImage::from_rgba_unmultiplied(
                        [f.width as usize, f.height as usize],
                        &f.rgba,
                    );
                    match self.mv.textures.get_mut(name) {
                        Some(t) => {
                            t.0.set(img, TextureOptions::LINEAR);
                            t.1 = f.serial;
                        }
                        None => {
                            let t =
                                ctx.load_texture(format!("mv:{name}"), img, TextureOptions::LINEAR);
                            self.mv.textures.insert(name.clone(), (t, f.serial));
                        }
                    }
                }
            }
            self.mv.textures.retain(|k, _| frames.contains_key(k));
        }
        let studio = self.studio();
        let preview = self.preview.as_ref().map(|t| t.id());
        let program = if studio {
            self.program_tex.as_ref().map(|t| t.id())
        } else {
            preview
        };
        let (order, cur_prev, cur_prog) = {
            let c = self.engine.shared.collection.lock();
            (
                obsr_win::engine::multiview_scenes(&c),
                c.current_scene.clone(),
                c.current_program_scene.clone(),
            )
        };
        let (top, cols, rows) = layout(self.general.multiview_layout);
        let names = self.general.multiview_draw_names;
        let areas = self.general.multiview_draw_areas;
        let on_top = self.general.projector_always_on_top;
        let thumbs: Vec<(String, Option<egui::TextureId>)> = order
            .iter()
            .take(cols * rows)
            .map(|n| (n.clone(), self.mv.textures.get(n).map(|t| t.0.id())))
            .collect();
        let mut clicked: Option<(String, bool)> = None;
        let mut close = false;
        ctx.show_viewport_immediate(
            egui::ViewportId::from_hash_of("multiview"),
            super::view::place(
                egui::ViewportBuilder::default()
                    .with_title("マルチビュー")
                    .with_inner_size([1280.0, 720.0])
                    .with_window_level(if on_top {
                        egui::WindowLevel::AlwaysOnTop
                    } else {
                        egui::WindowLevel::Normal
                    }),
                self.fullscreen.get("multiview"),
            ),
            |vui, _| {
                let ctx = vui.ctx().clone();
                if ctx.input(|i| i.viewport().close_requested()) {
                    close = true;
                }
                egui::CentralPanel::default()
                    .frame(egui::Frame::new().fill(Color32::BLACK))
                    .show(vui, |ui| {
                        let full = ui.max_rect();
                        let painter = ui.painter().clone();
                        let big_h = full.height() / 2.0;
                        let (big_y, small_y) = if top {
                            (full.min.y, full.min.y + big_h)
                        } else {
                            (full.min.y + big_h, full.min.y)
                        };
                        let draw = |r: Rect,
                                    tex: Option<egui::TextureId>,
                                    label: &str,
                                    border: Color32| {
                            let inner = fit16x9(r.shrink(2.0));
                            match tex {
                                Some(t) => painter.image(
                                    t,
                                    inner,
                                    Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                                    Color32::WHITE,
                                ),
                                None => painter.rect_filled(inner, 0.0, Color32::from_gray(20)),
                            };
                            painter.rect_stroke(
                                inner,
                                0.0,
                                Stroke::new(2.0, border),
                                egui::StrokeKind::Inside,
                            );
                            if names && !label.is_empty() {
                                let tr = Rect::from_min_size(
                                    Pos2::new(inner.center().x - 80.0, inner.max.y - 22.0),
                                    EVec2::new(160.0, 20.0),
                                );
                                painter.rect_filled(tr, 2.0, Color32::from_black_alpha(160));
                                painter.text(
                                    tr.center(),
                                    egui::Align2::CENTER_CENTER,
                                    label,
                                    egui::FontId::proportional(13.0),
                                    Color32::WHITE,
                                );
                            }
                            inner
                        };
                        let half = full.width() / 2.0;
                        let pr = Rect::from_min_size(
                            Pos2::new(full.min.x, big_y),
                            EVec2::new(half, big_h),
                        );
                        let gr = Rect::from_min_size(
                            Pos2::new(full.min.x + half, big_y),
                            EVec2::new(half, big_h),
                        );
                        let pv = draw(
                            pr,
                            preview,
                            if studio { "プレビュー" } else { "" },
                            Color32::from_gray(90),
                        );
                        let pg = draw(gr, program, "プログラム", Color32::from_gray(90));
                        if areas {
                            for r in [pv, pg] {
                                // action safe (90%) and title safe (80%) like OBS
                                for k in [0.9, 0.8] {
                                    let s = Rect::from_center_size(r.center(), r.size() * k);
                                    painter.rect_stroke(
                                        s,
                                        0.0,
                                        Stroke::new(1.0, Color32::from_gray(140)),
                                        egui::StrokeKind::Inside,
                                    );
                                }
                            }
                        }
                        let cw = full.width() / cols as f32;
                        let rh = (full.height() - big_h) / rows as f32;
                        for (i, (name, tex)) in thumbs.iter().enumerate() {
                            let (cx, cy) = (i % cols, i / cols);
                            let r = Rect::from_min_size(
                                Pos2::new(full.min.x + cx as f32 * cw, small_y + cy as f32 * rh),
                                EVec2::new(cw, rh),
                            );
                            let border = if *name == cur_prog {
                                Color32::from_rgb(220, 40, 40)
                            } else if studio && *name == cur_prev {
                                Color32::from_rgb(40, 200, 40)
                            } else {
                                Color32::from_gray(60)
                            };
                            draw(r, *tex, name, border);
                            let resp = ui.interact(
                                r,
                                egui::Id::unique(("mvcell", i)),
                                egui::Sense::click(),
                            );
                            if resp.double_clicked() {
                                clicked = Some((name.clone(), true));
                            } else if resp.clicked() {
                                clicked = Some((name.clone(), false));
                            }
                        }
                    });
                ctx.request_repaint_after(std::time::Duration::from_millis(66));
            },
        );
        if let Some((name, dbl)) = clicked.filter(|_| self.general.multiview_mouse_switch) {
            self.with_coll(|c| c.current_scene = name.clone());
            self.selected_item = None;
            if !studio || dbl {
                self.engine.transition_to(&name);
            }
        }
        if close {
            self.mv.open = false;
        }
    }
}

fn fit16x9(r: Rect) -> Rect {
    let ar = 16.0 / 9.0;
    let (w, h) = if r.width() / r.height() > ar {
        (r.height() * ar, r.height())
    } else {
        (r.width(), r.width() / ar)
    };
    Rect::from_center_size(r.center(), EVec2::new(w, h))
}
