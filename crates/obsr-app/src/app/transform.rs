//! "変換の編集" dialog (OBSBasicTransform.ui): position, rotation, size,
//! alignment, bounding box and crop of the selected scene item.

use super::*;
use crate::locale::{tr, trf};
use obsr_core::scene::Align as A;

const ALIGNS: [(u32, &str); 9] = [
    (A::TOP | A::LEFT, "Basic.TransformWindow.Alignment.TopLeft"),
    (A::TOP, "Basic.TransformWindow.Alignment.TopCenter"),
    (
        A::TOP | A::RIGHT,
        "Basic.TransformWindow.Alignment.TopRight",
    ),
    (A::LEFT, "Basic.TransformWindow.Alignment.CenterLeft"),
    (A::CENTER, "Basic.TransformWindow.Alignment.Center"),
    (A::RIGHT, "Basic.TransformWindow.Alignment.CenterRight"),
    (
        A::BOTTOM | A::LEFT,
        "Basic.TransformWindow.Alignment.BottomLeft",
    ),
    (A::BOTTOM, "Basic.TransformWindow.Alignment.BottomCenter"),
    (
        A::BOTTOM | A::RIGHT,
        "Basic.TransformWindow.Alignment.BottomRight",
    ),
];

const BOUNDS: [(BoundsType, &str); 7] = [
    (BoundsType::None, "Basic.TransformWindow.BoundsType.None"),
    (
        BoundsType::MaxOnly,
        "Basic.TransformWindow.BoundsType.MaxOnly",
    ),
    (
        BoundsType::ScaleInner,
        "Basic.TransformWindow.BoundsType.ScaleInner",
    ),
    (
        BoundsType::ScaleOuter,
        "Basic.TransformWindow.BoundsType.ScaleOuter",
    ),
    (
        BoundsType::ScaleToWidth,
        "Basic.TransformWindow.BoundsType.ScaleToWidth",
    ),
    (
        BoundsType::ScaleToHeight,
        "Basic.TransformWindow.BoundsType.ScaleToHeight",
    ),
    (
        BoundsType::Stretch,
        "Basic.TransformWindow.BoundsType.Stretch",
    ),
];

fn align_combo(ui: &mut egui::Ui, salt: &str, v: &mut Align) {
    let cur = ALIGNS
        .iter()
        .find(|a| a.0 == v.0)
        .map(|a| tr(a.1))
        .unwrap_or("?");
    egui::ComboBox::from_id_salt(salt)
        .width(240.0)
        .selected_text(cur)
        .show_ui(ui, |ui| {
            for (a, k) in ALIGNS {
                if ui.selectable_label(v.0 == a, tr(k)).clicked() {
                    *v = Align(a);
                }
            }
        });
}

impl App {
    pub(super) fn transform_window(&mut self, ctx: &egui::Context) {
        if !self.transform_dialog {
            return;
        }
        let Some(id) = self.selected_item else {
            self.transform_dialog = false;
            return;
        };
        let Some(mut it) = ({
            let c = self.engine.shared.collection.lock();
            c.scene(&c.current_scene)
                .and_then(|s| s.items.iter().find(|i| i.id == id))
                .cloned()
        }) else {
            self.transform_dialog = false;
            return;
        };
        let orig = it.clone();
        let title = trf("Basic.TransformWindow.Title", &[&it.source]);
        let mut opened = std::mem::take(&mut self.opened_dialogs);
        let mut reset = false;
        let (closed, ok, cancel) = dialog(
            ctx,
            "transform",
            &title,
            [620.0, 560.0],
            &mut opened,
            true,
            |ui| {
                let row = |ui: &mut egui::Ui, key: &str, f: &mut dyn FnMut(&mut egui::Ui)| {
                    settings::form_row(ui, tr(key), |ui| f(ui));
                };
                let (w, h) = (it.last_width.max(1) as f32, it.last_height.max(1) as f32);
                row(ui, "Basic.TransformWindow.Position", &mut |ui| {
                    ui.add(egui::DragValue::new(&mut it.pos.x).speed(1.0).suffix(" px"));
                    ui.add(egui::DragValue::new(&mut it.pos.y).speed(1.0).suffix(" px"));
                });
                row(ui, "Basic.TransformWindow.Rotation", &mut |ui| {
                    ui.add(
                        egui::DragValue::new(&mut it.rot)
                            .range(-360.0..=360.0)
                            .speed(0.5)
                            .suffix(" °"),
                    );
                });
                row(ui, "Basic.TransformWindow.Size", &mut |ui| {
                    let mut sw = it.scale.x * w;
                    let mut sh = it.scale.y * h;
                    if ui
                        .add(egui::DragValue::new(&mut sw).speed(1.0).suffix(" px"))
                        .changed()
                    {
                        it.scale.x = sw / w;
                    }
                    if ui
                        .add(egui::DragValue::new(&mut sh).speed(1.0).suffix(" px"))
                        .changed()
                    {
                        it.scale.y = sh / h;
                    }
                });
                row(ui, "Basic.TransformWindow.Alignment", &mut |ui| {
                    align_combo(ui, "tf-align", &mut it.align)
                });
                ui.separator();
                row(ui, "Basic.TransformWindow.BoundsType", &mut |ui| {
                    let cur = BOUNDS
                        .iter()
                        .find(|b| b.0 == it.bounds_type)
                        .map(|b| tr(b.1))
                        .unwrap_or("?");
                    egui::ComboBox::from_id_salt("tf-bt")
                        .width(240.0)
                        .selected_text(cur)
                        .show_ui(ui, |ui| {
                            for (b, k) in BOUNDS {
                                if ui.selectable_label(it.bounds_type == b, tr(k)).clicked() {
                                    if it.bounds_type == BoundsType::None && b != BoundsType::None {
                                        it.bounds = obsr_core::Vec2::new(
                                            it.scale.x.abs() * w,
                                            it.scale.y.abs() * h,
                                        );
                                    }
                                    it.bounds_type = b;
                                }
                            }
                        });
                });
                if it.bounds_type != BoundsType::None {
                    row(ui, "Basic.TransformWindow.BoundsAlignment", &mut |ui| {
                        align_combo(ui, "tf-balign", &mut it.bounds_align)
                    });
                    row(ui, "Basic.TransformWindow.Bounds", &mut |ui| {
                        ui.add(
                            egui::DragValue::new(&mut it.bounds.x)
                                .range(1.0..=16384.0)
                                .suffix(" px"),
                        );
                        ui.add(
                            egui::DragValue::new(&mut it.bounds.y)
                                .range(1.0..=16384.0)
                                .suffix(" px"),
                        );
                    });
                    row(ui, "Basic.TransformWindow.CropToBounds", &mut |ui| {
                        ui.checkbox(&mut it.crop_to_bounds, "");
                    });
                }
                ui.separator();
                for (k, v) in [
                    ("Basic.TransformWindow.CropLeft", &mut it.crop.left),
                    ("Basic.TransformWindow.CropRight", &mut it.crop.right),
                    ("Basic.TransformWindow.CropTop", &mut it.crop.top),
                    ("Basic.TransformWindow.CropBottom", &mut it.crop.bottom),
                ] {
                    settings::form_row(ui, tr(k), |ui| {
                        ui.add(egui::DragValue::new(v).range(0..=16384).suffix(" px"));
                    });
                }
                ui.add_space(8.0);
                if ui
                    .button(tr("Basic.MainMenu.Edit.Transform.ResetTransform"))
                    .clicked()
                {
                    reset = true;
                }
            },
        );
        self.opened_dialogs = opened;
        let changed = it.pos != orig.pos
            || it.rot != orig.rot
            || it.scale != orig.scale
            || it.align != orig.align
            || it.bounds_type != orig.bounds_type
            || it.bounds_align != orig.bounds_align
            || it.bounds != orig.bounds
            || it.crop_to_bounds != orig.crop_to_bounds
            || it.crop != orig.crop;
        if changed || reset {
            self.edit_item(id, &move |x| {
                if reset {
                    x.pos = obsr_core::Vec2::ZERO;
                    x.scale = obsr_core::Vec2::ONE;
                    x.rot = 0.0;
                    x.crop = Crop::default();
                    x.bounds_type = BoundsType::None;
                    x.align = Align::TOP_LEFT;
                    return;
                }
                x.pos = it.pos;
                x.rot = it.rot;
                x.scale = it.scale;
                x.align = it.align;
                x.bounds_type = it.bounds_type;
                x.bounds_align = it.bounds_align;
                x.bounds = it.bounds;
                x.crop_to_bounds = it.crop_to_bounds;
                x.crop = it.crop;
            });
        }
        if closed || ok || cancel {
            self.transform_dialog = false;
        }
    }
}
