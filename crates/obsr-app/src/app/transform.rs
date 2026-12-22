//! OBSBasicTransform: the "edit transform" window. It follows the selection.

use super::App;
use eframe::egui::{self, vec2, Color32, Rect, Sense, Stroke};
use obsr_core::locale::{tr, trf};
use obsr_core::scene::{Align, BoundsType};
use obsr_core::{SceneItem, Vec2};

const ALIGNS: [(u32, &str); 9] = [
    (Align::TOP | Align::LEFT, "Basic.TransformWindow.Alignment.TopLeft"),
    (Align::TOP, "Basic.TransformWindow.Alignment.TopCenter"),
    (Align::TOP | Align::RIGHT, "Basic.TransformWindow.Alignment.TopRight"),
    (Align::LEFT, "Basic.TransformWindow.Alignment.CenterLeft"),
    (Align::CENTER, "Basic.TransformWindow.Alignment.Center"),
    (Align::RIGHT, "Basic.TransformWindow.Alignment.CenterRight"),
    (Align::BOTTOM | Align::LEFT, "Basic.TransformWindow.Alignment.BottomLeft"),
    (Align::BOTTOM, "Basic.TransformWindow.Alignment.BottomCenter"),
    (Align::BOTTOM | Align::RIGHT, "Basic.TransformWindow.Alignment.BottomRight"),
];

const BOUNDS: [(BoundsType, &str); 7] = [
    (BoundsType::None, "Basic.TransformWindow.BoundsType.None"),
    (BoundsType::Stretch, "Basic.TransformWindow.BoundsType.Stretch"),
    (BoundsType::ScaleInner, "Basic.TransformWindow.BoundsType.ScaleInner"),
    (BoundsType::ScaleOuter, "Basic.TransformWindow.BoundsType.ScaleOuter"),
    (BoundsType::ScaleToWidth, "Basic.TransformWindow.BoundsType.ScaleToWidth"),
    (BoundsType::ScaleToHeight, "Basic.TransformWindow.BoundsType.ScaleToHeight"),
    (BoundsType::MaxOnly, "Basic.TransformWindow.BoundsType.MaxOnly"),
];

/// getAlignmentConversion
fn ratio(a: Align) -> Vec2 {
    let f = |lo: u32, hi: u32| if a.0 & lo != 0 { 0.0 } else if a.0 & hi != 0 { 1.0 } else { 0.5 };
    Vec2::new(f(Align::LEFT, Align::RIGHT), f(Align::TOP, Align::BOTTOM))
}

/// onAlignChanged: the item stays where it is.
fn realign(it: &mut SceneItem, to: Align, size: Vec2) {
    let (a, b) = (ratio(it.align), ratio(to));
    let (mut w, mut h) = (size.x - (it.crop.left + it.crop.right) as f32, size.y - (it.crop.top + it.crop.bottom) as f32);
    if it.bounds_type != BoundsType::None {
        (w, h) = (it.bounds.x, it.bounds.y);
    }
    it.pos.x -= (a.x - b.x) * w * it.scale.x;
    it.pos.y -= (a.y - b.y) * h * it.scale.y;
    it.align = to;
}

/// onBoundsType: the box starts at the item's size and the other way round.
fn set_bounds(it: &mut SceneItem, to: BoundsType, size: Vec2) {
    let (w, h) = (size.x - (it.crop.left + it.crop.right) as f32, size.y - (it.crop.top + it.crop.bottom) as f32);
    if it.bounds_type == BoundsType::None && to != BoundsType::None {
        it.bounds = Vec2::new(w * it.scale.x, h * it.scale.y);
        it.scale = Vec2::ONE;
    } else if to == BoundsType::None && it.bounds_type != to {
        let d = it.draw_transform;
        it.scale = Vec2::new(d.a, d.d);
        let r = ratio(it.align);
        it.pos = Vec2::new(d.tx + r.x * w * d.a, d.ty + r.y * h * d.d);
    }
    it.bounds_type = to;
}

/// AlignmentSelector: a 3 x 3 grid.
fn align_grid(ui: &mut egui::Ui, id: &str, cur: Align) -> Option<Align> {
    let (rect, _) = ui.allocate_exact_size(vec2(60.0, 60.0), Sense::hover());
    let mut out = None;
    let v = ui.visuals().clone();
    let on = ui.is_enabled();
    ui.painter().rect_stroke(rect.shrink(10.0), 0.0, Stroke::new(1.0, v.weak_text_color()), egui::StrokeKind::Middle);
    for (i, (a, l)) in ALIGNS.iter().enumerate() {
        let c = rect.min + vec2(10.0 + (i % 3) as f32 * 20.0, 10.0 + (i / 3) as f32 * 20.0);
        let r = ui.interact(Rect::from_center_size(c, vec2(20.0, 20.0)), ui.scope_id().with((id, i)), Sense::click()).on_hover_text(tr(l));
        r.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, on, cur.0 == *a, tr(l)));
        let fill = if cur.0 == *a && on { v.selection.bg_fill } else if r.hovered() { v.widgets.hovered.weak_bg_fill } else { v.widgets.inactive.weak_bg_fill };
        let line = if cur.0 == *a && on { Color32::WHITE } else { v.weak_text_color() };
        ui.painter().rect(Rect::from_center_size(c, vec2(12.0, 12.0)), 2.0, fill, Stroke::new(1.0, line), egui::StrokeKind::Inside);
        if r.clicked() {
            out = Some(Align(*a));
        }
    }
    out
}

fn px(ui: &mut egui::Ui, on: bool, v: &mut f32, min: f64, decimals: usize) -> bool {
    let mut d = *v as f64;
    let r = ui.add_enabled_ui(on, |ui| {
        ui.add_sized(
            [120.0, ui.spacing().interact_size.y],
            egui::DragValue::new(&mut d).range(min..=90001.0).speed(1.0).fixed_decimals(decimals).suffix(" px"),
        )
    });
    let c = r.inner.changed();
    if c {
        *v = d as f32;
    }
    c
}

impl App {
    pub(super) fn transform_window(&mut self, ctx: &egui::Context) {
        if !self.transform_edit {
            return;
        }
        let key = self.prim();
        let found = key.as_ref().and_then(|k| self.item(k));
        let title = match &found {
            Some(i) => trf("Basic.TransformWindow.Title", &[&i.source]),
            None => tr("Basic.TransformWindow.NoSelectedSource").to_string(),
        };
        let on = found.as_ref().is_some_and(|i| !i.locked);
        let mut it = found.clone().unwrap_or_else(|| SceneItem::new(0, String::new()));
        let size = match &found {
            Some(i) => obsr_win::engine::source_size_of(&self.engine.shared, &i.source),
            None => (0, 0),
        };
        let size = Vec2::new(size.0 as f32, size.1 as f32);
        let valid = size.x > 0.0 && size.y > 0.0;
        let mut changed = false;
        let mut open = true;
        let (mut reset, mut close) = (false, false);
        egui::Window::new(title).id(egui::Id::unique("transform")).open(&mut open).collapsible(false).resizable(false).show(ctx, |ui| {
            let t = |ui: &mut egui::Ui, k: &'static str| ui.label(tr(k));
            let head = |ui: &mut egui::Ui, k: &'static str| ui.strong(tr(k));
            ui.add_enabled_ui(on, |ui| {
                ui.horizontal_top(|ui| {
                    ui.group(|ui| {
                        egui::Grid::new("tf_pos").show(ui, |ui| {
                            head(ui, "Basic.TransformWindow.Position");
                            ui.end_row();
                            t(ui, "Basic.TransformWindow.PositionX");
                            changed |= px(ui, true, &mut it.pos.x, -90001.0, 4);
                            t(ui, "Basic.TransformWindow.PositionY");
                            changed |= px(ui, true, &mut it.pos.y, -90001.0, 4);
                            ui.end_row();
                            head(ui, "Basic.TransformWindow.Size");
                            ui.end_row();
                            let mut s = Vec2::new(it.scale.x * size.x, it.scale.y * size.y);
                            t(ui, "Basic.TransformWindow.Width");
                            let a = px(ui, valid, &mut s.x, -90001.0, 4);
                            t(ui, "Basic.TransformWindow.Height");
                            let b = px(ui, valid, &mut s.y, -90001.0, 4);
                            if a || b {
                                it.scale = Vec2::new(s.x / size.x, s.y / size.y);
                                changed = true;
                            }
                            ui.end_row();
                        });
                        ui.horizontal_top(|ui| {
                            ui.vertical(|ui| {
                                head(ui, "Basic.TransformWindow.Rotation");
                                changed |= ui.add(egui::DragValue::new(&mut it.rot).range(-360.0..=360.0).suffix("°")).changed();
                            });
                            ui.vertical(|ui| {
                                head(ui, "Basic.TransformWindow.Alignment");
                                if let Some(a) = align_grid(ui, "pos", it.align) {
                                    realign(&mut it, a, size);
                                    changed = true;
                                }
                            });
                        });
                    });
                    ui.group(|ui| {
                        ui.vertical(|ui| {
                            head(ui, "Basic.TransformWindow.BoundsType");
                            let cur = BOUNDS.iter().find(|b| b.0 == it.bounds_type).map_or("", |b| tr(b.1));
                            egui::ComboBox::from_id_salt("bt").selected_text(cur).width(180.0).show_ui(ui, |ui| {
                                for (b, l) in BOUNDS {
                                    if ui.selectable_label(it.bounds_type == b, tr(l)).clicked() && it.bounds_type != b {
                                        set_bounds(&mut it, b, size);
                                        changed = true;
                                    }
                                }
                            });
                            let en = it.bounds_type != BoundsType::None;
                            head(ui, "Basic.TransformWindow.Bounds");
                            egui::Grid::new("tf_b").show(ui, |ui| {
                                t(ui, "Basic.TransformWindow.Width");
                                changed |= px(ui, en, &mut it.bounds.x, 0.0, 4);
                                ui.end_row();
                                t(ui, "Basic.TransformWindow.Height");
                                changed |= px(ui, en, &mut it.bounds.y, 0.0, 4);
                                ui.end_row();
                            });
                            head(ui, "Basic.TransformWindow.Alignment");
                            ui.add_enabled_ui(en && it.bounds_type != BoundsType::Stretch, |ui| {
                                if let Some(a) = align_grid(ui, "bounds", it.bounds_align) {
                                    it.bounds_align = a;
                                    changed = true;
                                }
                            });
                            let cover = matches!(it.bounds_type, BoundsType::ScaleOuter | BoundsType::ScaleToWidth | BoundsType::ScaleToHeight);
                            changed |= ui
                                .add_enabled(cover, egui::Checkbox::new(&mut it.crop_to_bounds, tr("Basic.TransformWindow.CropToBounds")))
                                .changed();
                        });
                    });
                    ui.group(|ui| {
                        ui.vertical(|ui| {
                            head(ui, "Basic.TransformWindow.Crop");
                            egui::Grid::new("tf_c").show(ui, |ui| {
                                for (k, v) in [
                                    ("Basic.TransformWindow.CropLeft", &mut it.crop.left),
                                    ("Basic.TransformWindow.CropRight", &mut it.crop.right),
                                    ("Basic.TransformWindow.CropTop", &mut it.crop.top),
                                    ("Basic.TransformWindow.CropBottom", &mut it.crop.bottom),
                                ] {
                                    t(ui, k);
                                    changed |= ui.add(egui::DragValue::new(v).range(0..=100000).suffix(" px")).changed();
                                    ui.end_row();
                                }
                            });
                        });
                    });
                });
            });
            ui.horizontal(|ui| {
                reset = ui.add_enabled(on, egui::Button::new(tr("Reset"))).clicked();
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    close = ui.button(tr("Close")).clicked();
                });
            });
        });
        if let (true, Some(k)) = (changed, key) {
            self.with_item(&k, |i| {
                it.last_width = u32::MAX;
                *i = it;
            });
        }
        if reset {
            self.reset_transform();
        }
        if !open || close {
            self.transform_edit = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stays_in_place() {
        let mut it = SceneItem::new(1, "a".to_string());
        (it.pos, it.scale) = (Vec2::new(10.0, 20.0), Vec2::new(2.0, 2.0));
        let size = Vec2::new(100.0, 50.0);
        it.update_transform(100, 50);
        let old = it.box_transform;
        realign(&mut it, Align(Align::BOTTOM | Align::RIGHT), size);
        it.update_transform(100, 50);
        assert_eq!(it.pos, Vec2::new(210.0, 120.0));
        assert_eq!(it.box_transform, old);
        set_bounds(&mut it, BoundsType::Stretch, size);
        assert_eq!((it.bounds, it.scale), (Vec2::new(200.0, 100.0), Vec2::ONE));
        it.update_transform(100, 50);
        assert_eq!(it.box_transform, old);
        set_bounds(&mut it, BoundsType::None, size);
        assert_eq!((it.pos, it.scale), (Vec2::new(210.0, 120.0), Vec2::new(2.0, 2.0)));
    }
}
