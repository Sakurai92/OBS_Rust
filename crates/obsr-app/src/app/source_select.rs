//! OBSBasicSourceSelect: "add source" with the type list on the left and the
//! existing sources (thumbnails) on the right.

use super::{view, App, ADDABLE};
use eframe::egui::{self, Color32, Sense, TextureHandle};
use obsr_core::locale::{tr, trf};
use std::collections::HashMap;
use std::sync::mpsc::Receiver;
use std::time::Instant;

/// kRecentTypeId / kRecentListLimit
const RECENT: &str = "_recent";
const RECENT_LIMIT: usize = 16;
const THUMB: egui::Vec2 = egui::vec2(160.0, 90.0);

type Shot = Option<(u32, u32, u32, u32, Vec<u8>)>;

#[derive(Default)]
pub struct SourceSelect {
    pub open: bool,
    pub kind: String,
    selected: Vec<String>,
    last: Option<String>,
    hidden: bool,
    thumbs: HashMap<String, (Instant, Option<TextureHandle>)>,
    pending: Option<(String, Receiver<Shot>)>,
}

/// Same type under any version ("text_gdiplus_v3" and "text_gdiplus_v2").
fn unversioned(id: &str) -> &str {
    match id.rsplit_once("_v") {
        Some((a, n)) if !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()) => a,
        _ => id,
    }
}

impl App {
    pub(super) fn open_source_select(&mut self) {
        self.source_select = SourceSelect {
            open: true,
            kind: RECENT.into(),
            ..Default::default()
        };
    }

    fn add_existing(&mut self, names: &[String], visible: bool) {
        let ids = self.with_coll(|c| {
            let scene = c.current_scene.clone();
            names
                .iter()
                .filter(|n| **n != scene)
                .filter_map(|n| {
                    c.scene_mut(&scene).map(|s| {
                        let it = s.add(n.clone());
                        it.visible = visible;
                        it.id
                    })
                })
                .collect::<Vec<_>>()
        });
        if let Some(i) = ids.last() {
            self.selected_item = Some(*i);
        }
    }

    /// Keep the thumbnails coming, one render at a time.
    fn source_thumbs(&mut self, ctx: &egui::Context, names: &[String]) {
        let s = &mut self.source_select;
        if let Some((n, rx)) = &s.pending {
            match rx.try_recv() {
                Ok(shot) => {
                    let tex = shot.map(|(sw, sh, w, h, rgba)| {
                        let k = (THUMB.x / sw.max(1) as f32).min(THUMB.y / sh.max(1) as f32) * 2.0;
                        let (tw, th) = (((sw as f32 * k) as u32).max(1), ((sh as f32 * k) as u32).max(1));
                        let (w, h, px) = obsr_win::shot::resize_rgba(&rgba, w, h, tw, th);
                        let img = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &px);
                        ctx.load_texture(format!("thumb:{n}"), img, egui::TextureOptions::LINEAR)
                    });
                    s.thumbs.insert(n.clone(), (Instant::now(), tex));
                    s.pending = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(_) => s.pending = None,
            }
        }
        if s.pending.is_none() {
            let next = names
                .iter()
                .map(|n| (s.thumbs.get(n).map(|t| t.0), n))
                .min_by_key(|(t, _)| *t)
                .filter(|(t, _)| t.map(|t| t.elapsed().as_secs() >= 5).unwrap_or(true));
            if let Some((_, n)) = next {
                s.pending = Some((n.clone(), self.engine.render_source(n)));
            }
        }
    }

    pub(super) fn source_select_window(&mut self, ctx: &egui::Context) {
        if !self.source_select.open {
            return;
        }
        // type list: names sorted, scenes included, groups are made elsewhere
        let mut types: Vec<(String, String)> = ADDABLE
            .iter()
            .filter(|t| t.0 != "group")
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .chain(self.scripts.src_types.iter().map(|(a, b, _)| (a.clone(), b.clone())))
            .collect();
        types.sort_by(|a, b| a.1.cmp(&b.1));
        let kind = self.source_select.kind.clone();
        let label = types.iter().find(|t| t.0 == kind).map(|t| t.1.clone()).unwrap_or_default();
        let existing: Vec<(String, String)> = {
            let c = self.engine.shared.collection.lock();
            let mut v: Vec<(String, String)> = c
                .sources
                .iter()
                .filter(|s| s.id != "group" && s.name != c.current_scene)
                .filter(|s| match kind.as_str() {
                    RECENT => s.id != "scene",
                    k => unversioned(&s.id) == unversioned(k),
                })
                .map(|s| (s.name.clone(), s.id.clone()))
                .collect();
            if kind == RECENT {
                v.reverse();
                v.truncate(RECENT_LIMIT);
            }
            v
        };
        let names: Vec<String> = existing.iter().map(|e| e.0.clone()).collect();
        self.source_select.selected.retain(|n| names.contains(n));
        self.source_thumbs(ctx, &names);

        let mut open = true;
        let mut create = false;
        let mut add = false;
        let mut close = false;
        egui::Window::new(tr("Basic.SourceSelect"))
            .open(&mut open)
            .collapsible(false)
            .default_size([800.0, 540.0])
            .show(ctx, |ui| {
                egui::Panel::left("source_types").resizable(true).default_size(230.0).show(ui, |ui| {
                    ui.strong(tr("Basic.SourceSelect.SelectType"));
                    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                        ui.with_layout(egui::Layout::top_down_justified(egui::Align::Min), |ui| {
                            let mut item = |ui: &mut egui::Ui, id: &str, text: String| {
                                let r = ui.selectable_label(kind == id, text);
                                if r.clicked() {
                                    self.source_select.kind = id.to_string();
                                    self.source_select.selected.clear();
                                }
                                if r.double_clicked() && id != RECENT && id != "scene" {
                                    self.source_select.kind = id.to_string();
                                    create = true;
                                }
                            };
                            item(ui, RECENT, tr("Basic.SourceSelect.Recent").to_string());
                            for (id, l) in &types {
                                item(ui, id, format!("{} {l}", view::source_icon(id)));
                            }
                        });
                    });
                });
                egui::Panel::bottom("source_select_footer").show(ui, |ui| {
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        let mut vis = !self.source_select.hidden;
                        if ui.checkbox(&mut vis, tr("Basic.SourceSelect.AddVisible")).changed() {
                            self.source_select.hidden = !vis;
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            close |= ui.button(tr("Cancel")).clicked();
                        });
                    });
                });
                egui::CentralPanel::default().show(ui, |ui| {
                    ui.heading(if kind == RECENT { tr("Basic.SourceSelect.Recent").to_string() } else { label.clone() });
                    ui.weak(tr("Basic.SourceSelect.Description"));
                    ui.add_space(6.0);
                    if kind != RECENT && kind != "scene" {
                        let b = egui::Button::new(trf("Basic.SourceSelect.NewSource", &[&label]));
                        create |= ui.add_sized([ui.available_width(), 28.0], b).clicked();
                        ui.add_space(6.0);
                    }
                    if existing.is_empty() && kind != RECENT {
                        ui.weak(trf("Basic.SourceSelect.NoExisting", &[&label]));
                    }
                    let h = (ui.available_height() - 40.0).max(80.0);
                    egui::ScrollArea::vertical().max_height(h).min_scrolled_height(h).auto_shrink(false).show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            for (n, id) in &existing {
                                self.source_card(ui, n, id, &names);
                            }
                        });
                    });
                    let k = self.source_select.selected.len();
                    let text = if k > 0 {
                        trf("Basic.SourceSelect.AddExisting", &[&k])
                    } else {
                        tr("Basic.SourceSelect.NoSelection").to_string()
                    };
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        add |= ui.add_enabled(k > 0, egui::Button::new(text)).clicked();
                    });
                });
            });
        close |= !open || ctx.input(|i| i.key_pressed(egui::Key::Escape));
        let visible = !self.source_select.hidden;
        if create {
            let kind = self.source_select.kind.clone();
            if let Some((id, l)) = types.iter().find(|t| t.0 == kind) {
                self.add_source(id, l);
                if !visible {
                    let sel = self.selected_item;
                    self.with_coll(|c| {
                        let scene = c.current_scene.clone();
                        if let Some(it) = sel.and_then(|i| c.scene_mut(&scene).and_then(|s| s.item_mut(i))) {
                            it.visible = false;
                        }
                    });
                }
                close = true;
            }
        } else if add {
            let v = std::mem::take(&mut self.source_select.selected);
            self.add_existing(&v, visible);
            close = true;
        }
        if close {
            // MEMORY: drops the thumbnails
            self.source_select = Default::default();
        }
    }

    /// SourceSelectButton: thumbnail over the name, Ctrl / Shift selection.
    fn source_card(&mut self, ui: &mut egui::Ui, name: &str, id: &str, order: &[String]) {
        let s = &mut self.source_select;
        let on = s.selected.iter().any(|n| n == name);
        let (r, resp) = ui.allocate_exact_size(THUMB + egui::vec2(8.0, 28.0), Sense::click());
        let v = ui.style().interact_selectable(&resp, on);
        let p = ui.painter();
        p.rect(r, 4.0, v.weak_bg_fill, v.bg_stroke, egui::StrokeKind::Inside);
        let img = egui::Rect::from_min_size(r.min + egui::vec2(4.0, 4.0), THUMB);
        p.rect_filled(img, 2.0, Color32::from_black_alpha(90));
        match s.thumbs.get(name).and_then(|t| t.1.as_ref()) {
            Some(t) => {
                let sz = t.size_vec2();
                let k = (img.width() / sz.x).min(img.height() / sz.y);
                p.image(
                    t.id(),
                    egui::Rect::from_center_size(img.center(), sz * k),
                    egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
                    Color32::WHITE,
                );
            }
            None => {
                p.text(
                    img.center(),
                    egui::Align2::CENTER_CENTER,
                    view::source_icon(id),
                    egui::FontId::proportional(32.0),
                    v.text_color(),
                );
            }
        }
        let g = ui.painter().layout(name.to_string(), egui::FontId::proportional(12.0), v.text_color(), f32::INFINITY);
        ui.painter()
            .with_clip_rect(r.shrink(4.0))
            .galley(egui::pos2(r.min.x + 6.0, img.max.y + 4.0), g, v.text_color());
        let resp = resp.on_hover_text(name);
        if resp.clicked() {
            let m = ui.input(|i| i.modifiers);
            let at = |n: &str| order.iter().position(|x| x == n).unwrap_or(0);
            if m.shift {
                if !m.ctrl {
                    s.selected.clear();
                }
                let a = s.last.as_deref().map(at).unwrap_or(0);
                let b = at(name);
                for n in &order[a.min(b)..=a.max(b)] {
                    if !s.selected.contains(n) {
                        s.selected.push(n.clone());
                    }
                }
            } else {
                s.last = Some(name.to_string());
                if m.ctrl {
                    if on {
                        s.selected.retain(|n| n != name);
                    } else {
                        s.selected.push(name.to_string());
                    }
                } else {
                    let single = on && s.selected.len() == 1;
                    s.selected.clear();
                    if !single {
                        s.selected.push(name.to_string());
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn versions() {
        assert_eq!(super::unversioned("text_gdiplus_v3"), "text_gdiplus");
        assert_eq!(super::unversioned("color_source"), "color_source");
        assert_eq!(super::unversioned("my_video"), "my_video");
    }
}
