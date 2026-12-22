//! The editing preview (OBSBasicPreview): selecting, moving, stretching,
//! cropping, rotating, snapping, scrolling and zooming.

use super::{edit, icons, App};
use eframe::egui::{self, Color32, CursorIcon, Pos2, Rect, Sense, Stroke, TextureOptions};
use obsr_core::editing::{self as ed, Grab, Guide, Key, Node, Snap};
use obsr_core::locale::{tr, trf};
use obsr_core::{SceneCollection, Vec2};
use std::sync::atomic::Ordering;

/// MAX_SCALING_LEVEL; ZOOM_SENSITIVITY = 8^(1/32)
pub const MAX_LEVEL: i32 = 32;

#[derive(Default)]
pub struct Preview {
    /// the button is held since a press on the preview
    down: bool,
    moved: bool,
    start: Vec2,
    last_offset: Vec2,
    over: bool,
    cropping: bool,
    boxing: bool,
    grab: Option<Grab>,
    /// selection when the press happened (Alt / Shift / Ctrl keep it)
    kept: Vec<Key>,
    /// items under the pointer or in the rubber band
    hovered: Vec<Key>,
    pos: Vec2,
    guides: Vec<Guide>,
    /// arrow keys go to the preview
    pub focus: bool,
}

/// Zoom of the preview: `fixed` or fit to the window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Scaling {
    pub fixed: bool,
    pub level: i32,
    pub amount: f32,
    /// scroll offset in physical pixels
    pub off: egui::Vec2,
}

impl Default for Scaling {
    fn default() -> Self {
        Self { fixed: false, level: 0, amount: 1.0, off: egui::Vec2::ZERO }
    }
}

impl Scaling {
    pub fn set_level(&mut self, level: i32) {
        let level = level.clamp(-MAX_LEVEL, MAX_LEVEL);
        self.set_amount(8f32.powf(level as f32 / MAX_LEVEL as f32));
        self.level = level;
    }
    pub fn set_amount(&mut self, a: f32) {
        self.off *= a / self.amount.max(0.0001);
        self.amount = a;
        self.level = (a.ln() / 8f32.ln() * MAX_LEVEL as f32).round() as i32;
    }
}

impl App {
    /// Sizes of sources as closure over what the engine knows.
    pub(super) fn edit_scene<R>(&mut self, f: impl FnOnce(&mut SceneCollection, &str, ed::SizeOf) -> R) -> R {
        let shared = self.engine.shared.clone();
        let canvas = {
            let p = shared.profile.lock();
            (p.base_width, p.base_height)
        };
        let sizes = shared.source_sizes.lock().clone();
        self.with_coll(|c| {
            let scene = c.current_scene.clone();
            f(c, &scene, &|c, n| obsr_win::engine::source_size(c, n, &sizes, canvas))
        })
    }

    fn nodes(&self) -> Vec<Node> {
        let c = self.engine.shared.collection.lock();
        ed::nodes(&c, &c.current_scene)
    }

    /// The preview with its zoom controls and scroll bars.
    pub(super) fn edit_preview(&mut self, ui: &mut egui::Ui) {
        if self.edit.preview_disabled && !self.studio() {
            ui.centered_and_justified(|ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(ui.available_height() * 0.4);
                    ui.label(tr("Basic.Main.PreviewDisabled"));
                    if ui.button(tr("Basic.Main.PreviewConextMenu.Enable")).clicked() {
                        self.edit.preview_disabled = false;
                    }
                });
            });
            return;
        }
        ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
        let bar = 22.0;
        let all = ui.available_rect_before_wrap();
        let area = Rect::from_min_max(all.min, all.max - egui::vec2(bar, bar));
        self.preview_area(ui, area);
        let bottom = Rect::from_min_max(Pos2::new(all.min.x, area.max.y), Pos2::new(area.max.x, all.max.y));
        let mut used = bottom.min.x;
        ui.scope_builder(egui::UiBuilder::new().max_rect(bottom), |ui| {
            ui.horizontal_centered(|ui| {
                self.zoom_controls(ui);
                used = ui.min_rect().max.x + 4.0;
            });
        });
        // scroll bars: page is the visible part
        let ppp = ui.ctx().pixels_per_point();
        let lim = self.scroll_limit(area.size() * ppp);
        let sc = &mut self.edit.scaling;
        for (axis, r) in [
            (0, Rect::from_min_max(Pos2::new(used, bottom.min.y + 3.0), Pos2::new(area.max.x, all.max.y - 3.0))),
            (1, Rect::from_min_max(Pos2::new(area.max.x + 3.0, area.min.y), Pos2::new(all.max.x - 3.0, area.max.y))),
        ] {
            let v = ui.visuals();
            ui.painter().rect_filled(r, 4.0, v.faint_bg_color);
            if !sc.fixed || lim[axis] <= 0.0 {
                continue;
            }
            let page = area.size()[axis] * ppp / sc.amount.min(1.0);
            let len = r.size()[axis];
            let handle = (len * page / (lim[axis] * 2.0 + page)).max(16.0);
            let room = (len - handle).max(1.0);
            let at = (lim[axis] - sc.off[axis]) / (lim[axis] * 2.0) * room;
            let mut h = r;
            h.min[axis] = r.min[axis] + at;
            h.max[axis] = h.min[axis] + handle;
            let resp = ui.interact(h, ui.scope_id().with(("scroll", axis)), Sense::drag());
            if resp.dragged() {
                sc.off[axis] = (sc.off[axis] - resp.drag_delta()[axis] / room * lim[axis] * 2.0).clamp(-lim[axis], lim[axis]);
            }
            let fill = ui.style().interact(&resp).bg_fill;
            ui.painter().rect_filled(h, 2.0, fill);
        }
        ui.advance_cursor_after_rect(all);
    }

    /// ClampScrollingOffsets
    fn scroll_limit(&self, target: egui::Vec2) -> egui::Vec2 {
        let p = self.engine.shared.profile.lock();
        let s = egui::vec2(p.base_width as f32, p.base_height as f32) * self.edit.scaling.amount;
        ((s - target) * 0.5).max(egui::Vec2::ZERO) + target / 2.0
    }

    fn zoom_controls(&mut self, ui: &mut egui::Ui) {
        let sc = self.edit.scaling;
        let small = |ui: &mut egui::Ui, icon: &str, tip: &str, on: bool| {
            let b = egui::Button::image(icons::image(ui.ctx(), icon, 8.0)).min_size(egui::vec2(20.0, 16.0));
            ui.add_enabled(on, b).on_hover_text(tip).clicked()
        };
        if small(ui, "minus", tr("Basic.MainMenu.Edit.Scale.ZoomOut"), sc.level > -MAX_LEVEL) {
            self.zoom(-1);
        }
        let (w, _) = ui.allocate_exact_size(egui::vec2(40.0, 16.0), Sense::hover());
        let small_font = egui::TextStyle::Small.resolve(ui.style());
        ui.painter().text(
            w.center(),
            egui::Align2::CENTER_CENTER,
            format!("{}%", (100.0 * sc.amount).floor()),
            small_font.clone(),
            ui.visuals().text_color(),
        );
        if small(ui, "plus", tr("Basic.MainMenu.Edit.Scale.ZoomIn"), sc.level < MAX_LEVEL) {
            self.zoom(1);
        }
        ui.add_space(4.0);
        let list = self.scalings();
        let cur = list.iter().find(|x| x.2).map(|x| x.1.clone()).unwrap_or_else(|| {
            let p = self.engine.shared.profile.lock();
            let f = |v: u32| (v as f32 * sc.amount).floor().to_string();
            trf("Basic.MainMenu.Edit.Scale.Manual", &[&f(p.base_width), &f(p.base_height)])
        });
        ui.spacing_mut().interact_size.y = 16.0;
        ui.spacing_mut().button_padding.y = 0.0;
        egui::ComboBox::from_id_salt("previewScalingMode")
            .selected_text(egui::RichText::new(cur).small())
            .width(170.0)
            .show_ui(ui, |ui| {
                for (m, l, on) in list {
                    if ui.selectable_label(on, l).clicked() {
                        self.set_scaling(m);
                    }
                }
            });
    }

    /// The scaling modes: (mode, label, current).
    pub(super) fn scalings(&self) -> Vec<(edit::PreviewScale, String, bool)> {
        use edit::PreviewScale as M;
        let p = self.engine.shared.profile.lock();
        let s = self.edit.scaling;
        let out = p.output_width as f32 / p.base_width.max(1) as f32;
        let n = |v: u32| v.to_string();
        let mut v = vec![
            (M::Window, tr("Basic.MainMenu.Edit.Scale.Window").to_string(), !s.fixed),
            (
                M::Canvas,
                trf("Basic.MainMenu.Edit.Scale.Canvas", &[&n(p.base_width), &n(p.base_height)]),
                s.fixed && s.amount == 1.0,
            ),
        ];
        if (p.output_width, p.output_height) != (p.base_width, p.base_height) {
            v.push((
                M::Output,
                trf("Basic.MainMenu.Edit.Scale.Output", &[&n(p.output_width), &n(p.output_height)]),
                s.fixed && s.amount == out,
            ));
        }
        v
    }

    pub(super) fn set_scaling(&mut self, m: edit::PreviewScale) {
        let out = {
            let p = self.engine.shared.profile.lock();
            p.output_width as f32 / p.base_width.max(1) as f32
        };
        let s = &mut self.edit.scaling;
        match m {
            edit::PreviewScale::Window => {
                s.fixed = false;
                s.off = egui::Vec2::ZERO;
            }
            edit::PreviewScale::Canvas => {
                s.fixed = true;
                s.set_level(0);
            }
            edit::PreviewScale::Output => {
                s.fixed = true;
                s.set_amount(out);
            }
        }
        self.save_scaling();
    }

    pub(super) fn zoom(&mut self, by: i32) {
        let s = &mut self.edit.scaling;
        s.fixed = true;
        s.set_level(s.level + by);
        self.save_scaling();
    }

    pub(super) fn reset_zoom(&mut self) {
        self.edit.scaling.set_level(0);
        self.edit.scaling.off = egui::Vec2::ZERO;
        self.save_scaling();
    }

    fn save_scaling(&mut self) {
        let s = self.edit.scaling;
        let mut c = self.engine.shared.collection.lock();
        c.extra.insert("scaling_enabled".into(), s.fixed.into());
        c.extra.insert("scaling_level".into(), s.level.into());
        c.extra.insert("scaling_off_x".into(), s.off.x.into());
        c.extra.insert("scaling_off_y".into(), s.off.y.into());
        drop(c);
        self.dirty = true;
    }

    fn preview_area(&mut self, ui: &mut egui::Ui, outer: Rect) {
        let studio = self.studio();
        {
            let p = if studio { self.engine.shared.studio_preview.lock() } else { self.engine.shared.preview.lock() };
            if p.serial != self.preview_serial {
                self.preview_serial = p.serial;
                if p.width > 0 && p.rgba.len() == (p.width * p.height * 4) as usize {
                    let img = egui::ColorImage::from_rgba_unmultiplied([p.width as usize, p.height as usize], &p.rgba);
                    drop(p);
                    match &mut self.preview {
                        Some(t) => t.set(img, TextureOptions::LINEAR),
                        None => self.preview = Some(ui.ctx().load_texture("preview", img, TextureOptions::LINEAR)),
                    }
                }
            }
        }
        let (cw, ch) = {
            let p = self.engine.shared.profile.lock();
            (p.base_width as f32, p.base_height as f32)
        };
        let ppp = ui.ctx().pixels_per_point();
        let lim = self.scroll_limit(outer.size() * ppp);
        let sc = &mut self.edit.scaling;
        if !sc.fixed {
            sc.set_amount((outer.width() / cw).min(outer.height() / ch).max(0.001) * ppp);
            sc.off = egui::Vec2::ZERO;
        }
        // screen points per canvas pixel
        let scale = sc.amount / ppp;
        let id = ui.scope_id().with("preview");
        let resp = ui.interact(outer, id, Sense::click_and_drag());
        let (m, space, pos, press, held, wheel, dpos) = ui.input(|i| {
            (
                i.modifiers,
                i.key_down(egui::Key::Space),
                i.pointer.latest_pos(),
                i.pointer.any_pressed(),
                i.pointer.primary_down(),
                i.events.iter().map(|e| if let egui::Event::MouseWheel { delta, .. } = e { delta.y } else { 0.0 }).sum::<f32>(),
                i.pointer.delta(),
            )
        });
        let hovering = resp.hovered() || resp.is_pointer_button_down_on();
        // space: scroll and zoom a fixed scale
        let typing = ui.ctx().egui_wants_keyboard_input();
        let scroll = space && sc.fixed && !typing && (hovering || self.pv.focus);
        if scroll && hovering {
            if held && !press {
                sc.off = (sc.off + dpos * ppp).clamp(-lim, lim);
            }
            ui.ctx().set_cursor_icon(if held { CursorIcon::Grabbing } else { CursorIcon::Grab });
            if wheel != 0.0 {
                self.zoom(if wheel > 0.0 { 1 } else { -1 });
            }
        }
        let off = self.edit.scaling.off / ppp;
        let rect = Rect::from_center_size(outer.center() + off, egui::vec2(cw, ch) * scale);
        let painter = ui.painter_at(outer);
        // bg_preview (see apply_theme)
        let back = ui.visuals().code_bg_color;
        painter.rect_filled(outer, 0.0, back);
        match &self.preview {
            Some(t) => {
                painter.image(t.id(), rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
            }
            None => {
                painter.rect_filled(rect, 0.0, Color32::BLACK);
            }
        }
        let to_canvas = |p: Pos2| Vec2::new((p.x - rect.min.x) / scale, (p.y - rect.min.y) / scale);
        let to_screen = |v: Vec2| Pos2::new(rect.min.x + v.x * scale, rect.min.y + v.y * scale);
        let locked = self.edit.preview_locked;
        if press {
            self.pv.focus = resp.is_pointer_button_down_on();
        }
        if !locked && !scroll {
            self.preview_input(ui, &resp, pos.map(to_canvas), m, scale, Vec2::new(cw, ch));
        } else if !held {
            self.pv.down = false;
        }
        if locked {
            self.pv.hovered.clear();
        } else {
            self.draw_editing(&painter, rect, &to_screen, scale);
        }
        self.nudge(ui, typing);
        resp.context_menu(|ui| self.source_menu(ui, true));
    }

    fn snap(&self, scale: f32, canvas: Vec2) -> Snap {
        let g = &self.general;
        Snap {
            on: g.snapping_enabled,
            screen: g.screen_snapping,
            center: g.center_snapping,
            sources: g.source_snapping,
            dist: g.snap_distance / scale,
            canvas,
        }
    }

    fn preview_input(&mut self, ui: &egui::Ui, resp: &egui::Response, pos: Option<Vec2>, m: egui::Modifiers, scale: f32, canvas: Vec2) {
        let Some(p) = pos else { return };
        let (pressed, down, released) =
            ui.input(|i| (i.pointer.primary_pressed(), i.pointer.primary_down(), i.pointer.primary_released()));
        let nodes = self.nodes();
        let shared = self.engine.shared.clone();
        let grab_at = |sel: &[Key], p: Vec2| {
            ed::grab(&nodes, sel, p, scale, &|it| {
                if it.last_width != u32::MAX && it.last_width > 0 {
                    (it.last_width, it.last_height)
                } else {
                    obsr_win::engine::source_size_of(&shared, &it.source)
                }
            })
        };
        let right = resp.secondary_clicked();
        if pressed && resp.is_pointer_button_down_on() {
            let v = &mut self.pv;
            v.down = true;
            v.moved = false;
            v.boxing = false;
            v.cropping = m.alt;
            v.kept = if m.alt || m.shift || m.ctrl { self.sel.clone() } else { Vec::new() };
            v.grab = grab_at(&self.sel, p);
            v.start = Vec2::new(p.x.round(), p.y.round());
            v.over = ed::selected_at(&nodes, &self.sel, v.start);
            v.last_offset = Vec2::ZERO;
            v.pos = v.start;
            let group = v.grab.as_ref().is_some_and(|g| g.to_group.is_some());
            obsr_win::engine::DEFER_GROUP_RESIZE.store(group, Ordering::Relaxed);
        } else if right {
            // the menu is for the item under the pointer
            if !ed::selected_at(&nodes, &self.sel, p) {
                self.sel = ed::item_at(&nodes, &self.sel, p, true).into_iter().collect();
            }
        }
        if self.pv.down && down && (self.pv.moved || ui.input(|i| i.pointer.is_decidedly_dragging())) {
            self.preview_drag(ui, &nodes, Vec2::new(p.x.round(), p.y.round()), m, scale, canvas);
        } else if !self.pv.down {
            self.pv.hovered = resp.hovered().then(|| ed::item_at(&nodes, &self.sel, p, true)).flatten().into_iter().collect();
            if resp.hovered() {
                if let Some(g) = grab_at(&self.sel, p).filter(|g| !g.locked) {
                    let it = nodes.iter().find(|n| n.key == g.key).map(|n| &n.item);
                    ui.ctx().set_cursor_icon(match it {
                        _ if g.handle == ed::ROT => CursorIcon::Grab,
                        Some(it) => match ed::cursor(it, g.handle) {
                            0 => CursorIcon::ResizeNwSe,
                            1 => CursorIcon::ResizeNeSw,
                            2 => CursorIcon::ResizeHorizontal,
                            _ => CursorIcon::ResizeVertical,
                        },
                        None => CursorIcon::Default,
                    });
                }
            }
        }
        if self.pv.down && (released || !down) {
            obsr_win::engine::DEFER_GROUP_RESIZE.store(false, Ordering::Relaxed);
            if !self.pv.moved {
                self.click_select(&nodes, p, m.ctrl);
            }
            if self.pv.boxing {
                if m.alt || m.ctrl || m.shift {
                    for k in std::mem::take(&mut self.pv.kept) {
                        if !self.sel.contains(&k) {
                            self.sel.push(k);
                        }
                    }
                }
                for k in std::mem::take(&mut self.pv.hovered) {
                    let has = self.sel.contains(&k);
                    let want = if m.alt {
                        false
                    } else if m.ctrl {
                        !has
                    } else {
                        true
                    };
                    if want && !has {
                        self.sel.push(k);
                    } else if !want {
                        self.sel.retain(|x| *x != k);
                    }
                }
            }
            self.pv = Preview { focus: self.pv.focus, ..Default::default() };
        }
    }

    /// ProcessClick
    fn click_select(&mut self, nodes: &[Node], p: Vec2, ctrl: bool) {
        if ctrl {
            if let Some(k) = ed::item_at(nodes, &self.sel, p, false) {
                self.toggle_select(k);
            }
        } else {
            self.sel = ed::item_at(nodes, &self.sel, p, true).into_iter().collect();
        }
    }

    fn preview_drag(&mut self, ui: &egui::Ui, nodes: &[Node], p: Vec2, m: egui::Modifiers, scale: f32, canvas: Vec2) {
        if !self.pv.moved && !self.pv.over && self.pv.grab.is_none() {
            self.click_select(nodes, self.pv.start, m.ctrl);
            self.pv.over = ed::selected_at(nodes, &self.sel, self.pv.start);
        }
        self.pv.guides.clear();
        let snap = self.snap(scale, canvas);
        let mut guides = Vec::new();
        if let Some(g) = self.pv.grab.clone() {
            if g.locked {
                return;
            }
            let q = g.to_group.map_or(p, |t| t.apply(p));
            let crop = self.pv.cropping;
            self.edit_scene(|c, _, size| {
                if g.handle == ed::ROT {
                    g.rotate(c, q, m.shift, m.ctrl, size);
                } else if crop {
                    g.crop(c, q, size);
                } else {
                    g.stretch(c, q, m.shift, (!m.ctrl).then_some(&snap), &mut guides, size);
                }
            });
            if g.handle == ed::ROT {
                ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
            }
        } else if self.pv.over {
            ui.ctx().set_cursor_icon(CursorIcon::Move);
            let v = &self.pv;
            let mut by = Vec2::new(p.x - v.start.x - v.last_offset.x, p.y - v.start.y - v.last_offset.y);
            let sel = self.sel.clone();
            if !m.ctrl {
                let o = ed::snap_move(&snap, nodes, &sel, by, &mut guides);
                by = Vec2::new(by.x + o.x, by.y + o.y);
            }
            self.pv.last_offset = Vec2::new(self.pv.last_offset.x + by.x, self.pv.last_offset.y + by.y);
            if by != Vec2::ZERO {
                self.edit_scene(|c, s, size| ed::move_items(c, s, &sel, by, size));
            }
        } else {
            if !self.pv.boxing {
                self.sel = ed::item_at(nodes, &self.sel, self.pv.start, true).into_iter().collect();
            }
            self.pv.boxing = true;
            self.pv.hovered = ed::items_in_box(nodes, self.pv.start, p);
        }
        self.pv.guides = guides;
        self.pv.moved = true;
        self.pv.pos = p;
    }

    /// OBSBasic::Nudge: 1 px, 10 px with Shift.
    fn nudge(&mut self, ui: &egui::Ui, typing: bool) {
        if !self.pv.focus || typing || self.edit.preview_locked || self.sel.is_empty() {
            return;
        }
        use egui::Key::{ArrowDown, ArrowLeft, ArrowRight, ArrowUp};
        let by = ui.input(|i| {
            if i.modifiers.ctrl || i.modifiers.alt {
                return Vec2::ZERO;
            }
            let n = |k| i.events.iter().filter(|e| matches!(e, egui::Event::Key { key, pressed: true, .. } if *key == k)).count() as f32;
            let d = if i.modifiers.shift { 10.0 } else { 1.0 };
            Vec2::new((n(ArrowRight) - n(ArrowLeft)) * d, (n(ArrowDown) - n(ArrowUp)) * d)
        });
        if by != Vec2::ZERO {
            let sel = self.sel.clone();
            self.edit_scene(|c, s, size| ed::move_items(c, s, &sel, by, size));
        }
    }

    fn draw_editing(&self, painter: &egui::Painter, rect: Rect, to_screen: &dyn Fn(Vec2) -> Pos2, scale: f32) {
        let nodes = self.nodes();
        let g = &self.general;
        let (selc, cropc, hoverc) = (g.selection_color(), g.crop_color(), g.hover_color());
        let shown = |n: &&Node| n.video && !n.item.locked && !n.parent_locked;
        // overflow: striped parts outside the canvas
        if !g.overflow_hidden {
            for n in nodes.iter().filter(shown) {
                if !(self.sel.contains(&n.key) || g.overflow_always_visible) || (!n.item.visible && !g.overflow_selection_hidden) {
                    continue;
                }
                let q = n.corners().map(to_screen);
                if q.iter().all(|p| rect.expand(0.5).contains(*p)) {
                    continue;
                }
                overflow(painter, rect, q);
            }
        }
        for n in nodes.iter().filter(shown) {
            let sel = self.sel.contains(&n.key);
            let hover = self.pv.hovered.contains(&n.key);
            if !sel && !hover {
                continue;
            }
            let q = n.corners().map(to_screen);
            let it = &n.item;
            let none = it.bounds_type == obsr_core::BoundsType::None;
            let crop = [it.crop.top > 0, it.crop.right > 0, it.crop.bottom > 0, it.crop.left > 0];
            for i in 0..4 {
                let (a, b) = (q[i], q[(i + 1) % 4]);
                let w = ed::HANDLE_RADIUS / 2.0;
                if !sel {
                    painter.line_segment([a, b], Stroke::new(w, hoverc));
                } else if none && crop[i] {
                    painter.extend(egui::Shape::dashed_line(&[a, b], Stroke::new(w, cropc), 8.0, 8.0));
                } else {
                    painter.line_segment([a, b], Stroke::new(w, selc));
                }
            }
            if sel {
                let w = n.world();
                for (x, y, _) in ed::HANDLES {
                    let c = to_screen(w.apply(Vec2::new(x, y)));
                    painter.rect_filled(Rect::from_center_size(c, egui::Vec2::splat(ed::HANDLE_RADIUS * 2.0)), 0.0, selc);
                }
                let (e, h) = n.rot_handle(scale);
                painter.line_segment([to_screen(e), to_screen(h)], Stroke::new(ed::HANDLE_RADIUS / 2.0, selc));
                painter.circle_filled(to_screen(h), ed::HANDLE_RADIUS * 1.5, selc);
            }
        }
        for (a, b) in &self.pv.guides {
            painter.line_segment([to_screen(*a), to_screen(*b)], Stroke::new(2.0, Color32::from_rgba_unmultiplied(0, 255, 255, 204)));
        }
        if self.pv.boxing {
            let r = Rect::from_two_pos(to_screen(self.pv.start), to_screen(self.pv.pos));
            painter.rect(r, 0.0, Color32::from_rgba_unmultiplied(179, 179, 179, 128), Stroke::new(1.0, Color32::WHITE), egui::StrokeKind::Middle);
        }
        // spacing helpers for a single selected item
        if g.spacing_helpers && self.sel.len() == 1 {
            if let Some(n) = nodes.iter().filter(shown).find(|n| n.key == self.sel[0]) {
                let canvas = Vec2::new(rect.width() / scale, rect.height() / scale);
                for (a, b, px, horizontal) in ed::spacing(n, canvas) {
                    let (a, b) = (to_screen(a), to_screen(b));
                    painter.line_segment([a, b], Stroke::new(2.0, selc));
                    let mid = a + (b - a) / 2.0;
                    let (at, align) = if horizontal {
                        (mid - egui::vec2(0.0, 6.0), egui::Align2::CENTER_BOTTOM)
                    } else {
                        (mid + egui::vec2(6.0, 0.0), egui::Align2::LEFT_CENTER)
                    };
                    let f = egui::FontId::proportional(16.0);
                    for d in [(1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)] {
                        painter.text(at + egui::vec2(d.0, d.1), align, format!("{px} px"), f.clone(), Color32::BLACK);
                    }
                    painter.text(at, align, format!("{px} px"), f, Color32::WHITE);
                }
            }
        }
    }
}

/// The striped pattern of overflow.png over an item, outside the canvas.
fn overflow(painter: &egui::Painter, canvas: Rect, q: [Pos2; 4]) {
    let clip = painter.clip_rect();
    let bb = Rect::from_points(&q).intersect(clip);
    let outside = [
        Rect::from_min_max(clip.min, Pos2::new(clip.max.x, canvas.min.y)),
        Rect::from_min_max(Pos2::new(clip.min.x, canvas.max.y), clip.max),
        Rect::from_min_max(Pos2::new(clip.min.x, canvas.min.y), Pos2::new(canvas.min.x, canvas.max.y)),
        Rect::from_min_max(Pos2::new(canvas.max.x, canvas.min.y), Pos2::new(clip.max.x, canvas.max.y)),
    ];
    // clip each stripe to the item's (convex) quad
    let area: f32 = (0..4).map(|i| q[i].x * q[(i + 1) % 4].y - q[(i + 1) % 4].x * q[i].y).sum();
    let sign = if area < 0.0 { -1.0 } else { 1.0 };
    let mut lines = Vec::new();
    let step = 12.0;
    let mut x = ((bb.min.x - bb.height()) / step).floor() * step;
    while x < bb.max.x {
        let (a, b) = (Pos2::new(x, bb.max.y), Pos2::new(x + bb.height(), bb.min.y));
        let d = b - a;
        let (mut t0, mut t1) = (0.0f32, 1.0f32);
        for i in 0..4 {
            let (p, e) = (q[i], q[(i + 1) % 4] - q[i]);
            let at = |v: egui::Vec2| (e.x * v.y - e.y * v.x) * sign;
            let (n, f) = (at(d), at(a - p));
            if n.abs() < 1e-6 {
                if f < 0.0 {
                    t1 = -1.0;
                }
            } else if n > 0.0 {
                t0 = t0.max(-f / n);
            } else {
                t1 = t1.min(-f / n);
            }
        }
        if t0 < t1 {
            lines.push([a + d * t0, a + d * t1]);
        }
        x += step;
    }
    for r in outside {
        let r = r.intersect(bb);
        if r.is_positive() {
            let p = painter.with_clip_rect(r);
            for l in &lines {
                p.line_segment(*l, Stroke::new(4.0, Color32::from_rgba_unmultiplied(128, 128, 128, 110)));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_levels() {
        let mut s = Scaling { off: egui::vec2(10.0, 0.0), ..Default::default() };
        s.set_level(40);
        assert_eq!((s.level, s.amount.round()), (32, 8.0));
        assert_eq!(s.off.x.round(), 80.0);
        s.set_amount(2.0 / 3.0);
        assert_eq!(s.level, -6);
        s.set_level(0);
        assert_eq!(s.amount, 1.0);
    }
}
