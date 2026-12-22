//! OBSPropertiesView (shared/properties-view): property pages as a two-column
//! form, labels right-aligned on the left, editors on the right.

use eframe::egui::{self, Color32};
use obsr_core::locale::tr;
use serde_json::{Map, Value};

#[derive(Clone, Copy)]
pub enum P {
    /// key, label, min, max, default, step (a trailing " (unit)" of the label
    /// is the spin box suffix, obs_property_float_set_suffix)
    Num(&'static str, &'static str, f64, f64, f64, f64),
    Int(&'static str, &'static str, i64, i64, i64),
    /// spin box without a slider (obs_properties_add_int)
    Spin(&'static str, &'static str, i64, i64, i64),
    Bool(&'static str, &'static str, bool),
    /// 0xAABBGGRR
    Color(&'static str, &'static str, i64),
    /// obs_properties_add_color_alpha
    Choice(
        &'static str,
        &'static str,
        &'static [(&'static str, &'static str)],
        &'static str,
    ),
    /// key, label (image file path)
    Path(&'static str, &'static str),
    /// key, label, filter name, extensions
    File(&'static str, &'static str, &'static str, &'static [&'static str]),
    /// integer list: key, label, options, default
    IChoice(&'static str, &'static str, &'static [(i64, &'static str)], i64),
    /// editable list: key, label, suggestions, default
    Combo(&'static str, &'static str, &'static [&'static str], &'static str),
    /// OBS_TEXT_INFO
    Info(&'static str),
    /// checkable group (OBS_GROUP_CHECKABLE): key, title, content
    Group(&'static str, &'static str, &'static [P]),
}

pub fn key_of(p: &P) -> &'static str {
    match *p {
        P::Num(k, ..)
        | P::Int(k, ..)
        | P::Spin(k, ..)
        | P::Bool(k, ..)
        | P::Color(k, ..)
        | P::Choice(k, ..)
        | P::Path(k, _)
        | P::File(k, ..)
        | P::IChoice(k, ..)
        | P::Combo(k, ..)
        | P::Group(k, ..) => k,
        P::Info(_) => "",
    }
}

/// Label column width of the form.
pub fn label_width(ui: &egui::Ui) -> f32 {
    (ui.available_width() * 0.34).clamp(90.0, 230.0)
}

/// One form row: right-aligned label, then the editors.
pub fn row<R>(ui: &mut egui::Ui, label: &str, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let lw = label_width(ui);
    ui.horizontal(|ui| {
        ui.allocate_ui_with_layout(
            egui::vec2(lw, ui.spacing().interact_size.y),
            egui::Layout::right_to_left(egui::Align::Center),
            |ui| {
                ui.set_min_width(lw);
                ui.add(egui::Label::new(label).wrap());
            },
        );
        add(ui)
    })
    .inner
}

/// A check box in the editor column.
pub fn check(ui: &mut egui::Ui, v: &mut bool, label: impl Into<egui::WidgetText>) -> egui::Response {
    row(ui, "", |ui| ui.checkbox(v, label))
}

/// A combo box with its label in the label column.
pub struct Combo {
    label: String,
    text: egui::WidgetText,
}

pub fn combo(label: impl Into<String>) -> Combo {
    Combo { label: label.into(), text: "".into() }
}

impl Combo {
    pub fn selected_text(mut self, t: impl Into<egui::WidgetText>) -> Self {
        self.text = t.into();
        self
    }

    /// The combo box always fills the editor column.
    pub fn width(self, _: f32) -> Self {
        self
    }

    pub fn show_ui<R>(self, ui: &mut egui::Ui, f: impl FnOnce(&mut egui::Ui) -> R) -> egui::InnerResponse<Option<R>> {
        row(ui, &self.label, |ui| {
            let w = ui.available_width();
            egui::ComboBox::from_id_salt(&self.label).width(w).truncate().selected_text(self.text).show_ui(ui, f)
        })
    }
}

/// "ゲイン (dB)" -> ("ゲイン", " dB")
fn unit(l: &str) -> (&str, String) {
    if let Some((a, b)) = l.strip_suffix(')').and_then(|x| x.rsplit_once(" (")) {
        if matches!(b, "dB" | "ms" | "nits" | "px" | "%") {
            return (a, format!(" {b}"));
        }
        if b == ":1" {
            return (a, ":1".into());
        }
    }
    (l, String::new())
}

fn decimals(step: f64) -> usize {
    if step >= 1.0 {
        0
    } else if step >= 0.1 {
        1
    } else if step >= 0.01 {
        2
    } else {
        4
    }
}

pub fn color32(v: u32) -> Color32 {
    Color32::from_rgba_unmultiplied(v as u8, (v >> 8) as u8, (v >> 16) as u8, (v >> 24) as u8)
}

/// Color row: swatch with "#aarrggbb" and 色を選択 (WidgetInfo::ColorChanged).
pub fn color_editor(ui: &mut egui::Ui, v: u32, alpha: bool) -> Option<u32> {
    let mut c = color32(if alpha { v } else { v | 0xFF00_0000 });
    let text = if alpha {
        format!("#{:02x}{:02x}{:02x}{:02x}", v >> 24, v & 0xff, v >> 8 & 0xff, v >> 16 & 0xff)
    } else {
        format!("#{:02x}{:02x}{:02x}", v & 0xff, v >> 8 & 0xff, v >> 16 & 0xff)
    };
    let r = if alpha {
        egui::color_picker::color_edit_button_srgba(ui, &mut c, egui::color_picker::Alpha::OnlyBlend)
    } else {
        egui::color_picker::color_edit_button_srgba(ui, &mut c, egui::color_picker::Alpha::Opaque)
    };
    ui.monospace(text);
    r.on_hover_text(tr("Basic.PropertiesWindow.SelectColor")).changed().then(|| {
        let [r, g, b, a] = c.to_srgba_unmultiplied();
        let a = if alpha { a as u32 } else { v >> 24 };
        a << 24 | (b as u32) << 16 | (g as u32) << 8 | r as u32
    })
}

/// Draw a property page. `visible(key)` = the modified-callback rules.
pub fn page(ui: &mut egui::Ui, props: &[P], s: &mut Map<String, Value>, visible: &dyn Fn(&str, &Map<String, Value>) -> bool) {
    for p in props {
        if !visible(key_of(p), s) {
            continue;
        }
        match *p {
            P::Info(t) => {
                row(ui, "", |ui| ui.add(egui::Label::new(t).wrap()));
            }
            P::Group(k, title, inner) => {
                ui.add_space(4.0);
                ui.group(|ui| {
                    ui.set_min_width(ui.available_width());
                    let mut v = s.get(k).and_then(|v| v.as_bool()).unwrap_or(false);
                    if ui.checkbox(&mut v, title).changed() {
                        s.insert(k.into(), v.into());
                    }
                    ui.add_enabled_ui(v, |ui| page(ui, inner, s, visible));
                });
                ui.add_space(4.0);
            }
            P::IChoice(k, l, opts, d) => row(ui, l, |ui| {
                let cur = s.get(k).and_then(|v| v.as_i64()).unwrap_or(d);
                let w = ui.available_width();
                egui::ComboBox::from_id_salt(k)
                    .width(w)
                    .truncate()
                    .selected_text(opts.iter().find(|o| o.0 == cur).map(|o| o.1).unwrap_or(""))
                    .show_ui(ui, |ui| {
                        for (v, lab) in opts {
                            if ui.selectable_label(cur == *v, *lab).clicked() {
                                s.insert(k.to_string(), (*v).into());
                            }
                        }
                    });
            }),
            P::Choice(k, l, opts, d) => row(ui, l, |ui| {
                let cur = s.get(k).and_then(|v| v.as_str()).unwrap_or(d).to_string();
                let label = opts.iter().find(|(v, _)| *v == cur).map(|(_, l)| *l).unwrap_or(&cur).to_string();
                let w = ui.available_width();
                egui::ComboBox::from_id_salt(k).width(w).truncate().selected_text(label).show_ui(ui, |ui| {
                    for (v, lab) in opts {
                        if ui.selectable_label(cur == *v, *lab).clicked() {
                            s.insert(k.to_string(), (*v).into());
                        }
                    }
                });
            }),
            P::Combo(k, l, opts, d) => row(ui, l, |ui| {
                let mut v = s.get(k).and_then(|v| v.as_str()).unwrap_or(d).to_string();
                let w = (ui.available_width() - 34.0).max(60.0);
                if ui.add(egui::TextEdit::singleline(&mut v).desired_width(w)).changed() {
                    s.insert(k.to_string(), v.clone().into());
                }
                egui::ComboBox::from_id_salt(k).selected_text("").width(20.0).show_ui(ui, |ui| {
                    for o in opts {
                        if ui.selectable_label(v == *o, *o).clicked() {
                            s.insert(k.to_string(), (*o).into());
                        }
                    }
                });
            }),
            P::Num(k, l, min, max, d, step) => {
                let (l, suffix) = unit(l);
                row(ui, l, |ui| {
                    let mut v = s.get(k).and_then(|v| v.as_f64()).unwrap_or(d);
                    ui.spacing_mut().slider_width = (ui.available_width() - 90.0).max(60.0);
                    let a = ui.add(egui::Slider::new(&mut v, min..=max).step_by(step).show_value(false)).changed();
                    let b = ui
                        .add(
                            egui::DragValue::new(&mut v)
                                .range(min..=max)
                                .speed(step)
                                .fixed_decimals(decimals(step))
                                .suffix(suffix),
                        )
                        .changed();
                    if a || b {
                        s.insert(k.into(), v.into());
                    }
                })
            }
            P::Int(k, l, min, max, d) => {
                let (l, suffix) = unit(l);
                row(ui, l, |ui| {
                    let mut v = s.get(k).and_then(|v| v.as_i64()).unwrap_or(d);
                    ui.spacing_mut().slider_width = (ui.available_width() - 90.0).max(60.0);
                    let a = ui.add(egui::Slider::new(&mut v, min..=max).show_value(false)).changed();
                    let b = ui.add(egui::DragValue::new(&mut v).range(min..=max).suffix(suffix)).changed();
                    if a || b {
                        s.insert(k.into(), v.into());
                    }
                })
            }
            P::Spin(k, l, min, max, d) => {
                let (l, suffix) = unit(l);
                row(ui, l, |ui| {
                    let mut v = s.get(k).and_then(|v| v.as_i64()).unwrap_or(d);
                    if ui.add(egui::DragValue::new(&mut v).range(min..=max).suffix(suffix)).changed() {
                        s.insert(k.into(), v.into());
                    }
                })
            }
            P::Bool(k, l, d) => row(ui, "", |ui| {
                let mut v = s.get(k).and_then(|v| v.as_bool()).unwrap_or(d);
                if ui.checkbox(&mut v, l).changed() {
                    s.insert(k.into(), v.into());
                }
            }),
            P::Color(k, l, d) => row(ui, l, |ui| {
                let v = s.get(k).and_then(|v| v.as_i64()).unwrap_or(d) as u32;
                if let Some(n) = color_editor(ui, v, false) {
                    s.insert(k.into(), (n as i64).into());
                }
            }),
            P::Path(k, l) => file_row(ui, k, l, "画像ファイル", &["png", "jpg", "jpeg", "bmp", "tga", "gif", "webp", "cube"], s),
            P::File(k, l, name, exts) => file_row(ui, k, l, name, exts, s),
        }
    }
}

fn file_row(ui: &mut egui::Ui, k: &str, l: &str, name: &str, exts: &[&str], s: &mut Map<String, Value>) {
    row(ui, l, |ui| {
        let mut v = s.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
        let w = (ui.available_width() - 60.0).max(80.0);
        // the path is read-only in OBS, picked with the button
        ui.add(egui::TextEdit::singleline(&mut v).desired_width(w).interactive(false));
        if ui.button(tr("Browse")).clicked() {
            if let Some(f) = rfd::FileDialog::new().add_filter(name, exts).pick_file() {
                s.insert(k.to_string(), f.to_string_lossy().to_string().into());
            }
        }
    })
}
