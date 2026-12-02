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
    pub(super) target: obsr_win::ViewTarget,
    fullscreen: bool,
    /// open fullscreen on this monitor (x, y, w, h)
    monitor: Option<(i32, i32, u32, u32)>,
}

/// Window options shared by every projector: always on top (General → Projectors).
pub(super) fn projector_builder(title: &str, on_top: bool) -> egui::ViewportBuilder {
    let b = egui::ViewportBuilder::default()
        .with_title(title)
        .with_inner_size([960.0, 540.0]);
    if on_top {
        b.with_window_level(egui::WindowLevel::AlwaysOnTop)
    } else {
        b
    }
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
        self.open_projector_on(target, None);
    }

    /// Fullscreen projector on a display (OBS' "全画面プロジェクター > ディスプレイ").
    pub(super) fn open_projector_on(
        &mut self,
        target: obsr_win::ViewTarget,
        monitor: Option<(i32, i32, u32, u32)>,
    ) {
        if monitor.is_some() && self.general.close_projectors {
            // one fullscreen projector per display
            let same: Vec<u64> = self
                .projs
                .iter()
                .filter(|p| p.monitor == monitor)
                .map(|p| p.id)
                .collect();
            for id in same {
                self.engine.set_view(id, None);
                self.projs.retain(|p| p.id != id);
            }
        }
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
        self.engine.set_view(id, Some((target.clone(), 1280)));
        self.projs.push(Proj {
            id,
            title,
            tex: None,
            serial: 0,
            target,
            fullscreen: false,
            monitor,
        });
    }

    /// 対話 (操作): the browser source's page with mouse and keyboard
    /// forwarded to it (OBSBasicInteraction).
    pub(super) fn interact_window(&mut self, ctx: &egui::Context) {
        const VIEW_ID: u64 = u64::MAX - 7;
        let Some(name) = self.interact.clone() else {
            if self.interact_tex.take().is_some() {
                self.engine.set_view(VIEW_ID, None);
            }
            return;
        };
        let (pw, ph) = {
            let c = self.engine.shared.collection.lock();
            let s = c.source(&name);
            let n = |k: &str, d: u64| {
                s.and_then(|s| s.settings.get(k))
                    .and_then(|v| v.as_u64())
                    .unwrap_or(d) as f32
            };
            (n("width", 800), n("height", 600))
        };
        if self.interact_tex.is_none() {
            self.engine.set_view(
                VIEW_ID,
                Some((obsr_win::ViewTarget::Source(name.clone()), 1920)),
            );
        }
        if let Some(f) = self.engine.shared.view_frames.lock().get(&VIEW_ID).cloned() {
            let serial = self.interact_tex.as_ref().map(|t| t.1).unwrap_or(0);
            if f.serial != serial
                && f.width > 0
                && f.rgba.len() == (f.width * f.height * 4) as usize
            {
                let img = egui::ColorImage::from_rgba_unmultiplied(
                    [f.width as usize, f.height as usize],
                    &f.rgba,
                );
                match &mut self.interact_tex {
                    Some((Some(t), s)) => {
                        t.set(img, TextureOptions::LINEAR);
                        *s = f.serial;
                    }
                    _ => {
                        let t = ctx.load_texture("interact", img, TextureOptions::LINEAR);
                        self.interact_tex = Some((Some(t), f.serial));
                    }
                }
            }
        } else if self.interact_tex.is_none() {
            self.interact_tex = Some((None, 0));
        }
        let tex = self.interact_tex.as_ref().and_then(|t| t.0.clone());
        let src = name.clone();
        let closed = ctx.show_viewport_immediate(
            egui::ViewportId::from_hash_of("obs-interact"),
            egui::ViewportBuilder::default()
                .with_title(trf("Basic.InteractionWindow", &[&name]))
                .with_inner_size([pw.min(1280.0), ph.min(800.0)]),
            |ui, _| {
                let ctx = ui.ctx().clone();
                egui::CentralPanel::default()
                    .frame(egui::Frame::new().fill(Color32::BLACK))
                    .show(ui, |ui| {
                        let full = ui.max_rect();
                        let k = (full.width() / pw).min(full.height() / ph);
                        let r = Rect::from_center_size(full.center(), EVec2::new(pw * k, ph * k));
                        if let Some(t) = &tex {
                            ui.painter().image(
                                t.id(),
                                r,
                                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                                Color32::WHITE,
                            );
                        }
                        let resp = ui.interact(r, ui.scope_id().with("interact"), Sense::click_and_drag());
                        if resp.hovered() || resp.has_focus() {
                            resp.request_focus();
                        }
                        let to_page = |p: Pos2| ((p.x - r.min.x) / k, (p.y - r.min.y) / k);
                        let send = |m: &str, v: serde_json::Value| obsr_win::browser::send_input(&src, m, v);
                        let mods = |m: egui::Modifiers| {
                            (m.alt as u32) | (m.ctrl as u32) << 1 | (m.shift as u32) << 3
                        };
                        let events = ui.input(|i| i.events.clone());
                        for ev in events {
                            match ev {
                                egui::Event::PointerMoved(p) if r.contains(p) => {
                                    let (x, y) = to_page(p);
                                    send("Input.dispatchMouseEvent", serde_json::json!({"type": "mouseMoved", "x": x, "y": y}));
                                }
                                egui::Event::PointerButton { pos, button, pressed, modifiers } if r.contains(pos) => {
                                    let (x, y) = to_page(pos);
                                    let b = match button {
                                        egui::PointerButton::Secondary => "right",
                                        egui::PointerButton::Middle => "middle",
                                        _ => "left",
                                    };
                                    send(
                                        "Input.dispatchMouseEvent",
                                        serde_json::json!({
                                            "type": if pressed { "mousePressed" } else { "mouseReleased" },
                                            "x": x, "y": y, "button": b, "clickCount": 1,
                                            "modifiers": mods(modifiers)
                                        }),
                                    );
                                }
                                egui::Event::MouseWheel { delta, .. } => {
                                    if let Some(p) = ui.input(|i| i.pointer.hover_pos()).filter(|p| r.contains(*p)) {
                                        let (x, y) = to_page(p);
                                        send(
                                            "Input.dispatchMouseEvent",
                                            serde_json::json!({"type": "mouseWheel", "x": x, "y": y,
                                                "deltaX": -delta.x * 40.0, "deltaY": -delta.y * 40.0}),
                                        );
                                    }
                                }
                                egui::Event::Text(t) => {
                                    send("Input.insertText", serde_json::json!({"text": t}));
                                }
                                egui::Event::Key { key, pressed, modifiers, .. } => {
                                    let (name, vk) = match key {
                                        egui::Key::Enter => ("Enter", 13),
                                        egui::Key::Backspace => ("Backspace", 8),
                                        egui::Key::Tab => ("Tab", 9),
                                        egui::Key::Escape => ("Escape", 27),
                                        egui::Key::Delete => ("Delete", 46),
                                        egui::Key::ArrowLeft => ("ArrowLeft", 37),
                                        egui::Key::ArrowUp => ("ArrowUp", 38),
                                        egui::Key::ArrowRight => ("ArrowRight", 39),
                                        egui::Key::ArrowDown => ("ArrowDown", 40),
                                        egui::Key::Home => ("Home", 36),
                                        egui::Key::End => ("End", 35),
                                        egui::Key::PageUp => ("PageUp", 33),
                                        egui::Key::PageDown => ("PageDown", 34),
                                        egui::Key::Space => (" ", 32),
                                        _ => continue,
                                    };
                                    send(
                                        "Input.dispatchKeyEvent",
                                        serde_json::json!({
                                            "type": if pressed { "rawKeyDown" } else { "keyUp" },
                                            "key": name, "code": name,
                                            "windowsVirtualKeyCode": vk,
                                            "modifiers": mods(modifiers)
                                        }),
                                    );
                                }
                                _ => {}
                            }
                        }
                    });
                ctx.input(|i| i.viewport().close_requested())
            },
        );
        if closed {
            self.interact = None;
        }
    }

    /// General → "終了時にプロジェクターを保存する": the open projectors are kept in
    /// the scene collection ("saved_projectors", like OBS) and reopened at start.
    pub(super) fn store_saved_projectors(&mut self) {
        let list: Vec<serde_json::Value> = if self.general.save_projectors {
            let mut v: Vec<serde_json::Value> = self
                .projs
                .iter()
                .map(|p| match &p.target {
                    obsr_win::ViewTarget::Scene(n) => {
                        serde_json::json!({"type": "Scene", "name": n})
                    }
                    obsr_win::ViewTarget::Source(n) => {
                        serde_json::json!({"type": "Source", "name": n})
                    }
                    obsr_win::ViewTarget::Preview => serde_json::json!({"type": "Preview"}),
                    obsr_win::ViewTarget::Program => serde_json::json!({"type": "StudioProgram"}),
                })
                .collect();
            if self.program_projector {
                v.push(serde_json::json!({"type": "StudioProgram"}));
            }
            if self.multiview {
                v.push(serde_json::json!({"type": "Multiview"}));
            }
            v
        } else {
            Vec::new()
        };
        self.engine
            .shared
            .collection
            .lock()
            .extra
            .insert("saved_projectors".into(), serde_json::Value::Array(list));
    }

    pub(super) fn open_saved_projectors(&mut self) {
        if !self.general.save_projectors {
            return;
        }
        let list = self
            .engine
            .shared
            .collection
            .lock()
            .extra
            .get("saved_projectors")
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default();
        for p in list {
            let name = p
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            match p.get("type").and_then(|v| v.as_str()).unwrap_or("") {
                "Scene" => self.open_projector(obsr_win::ViewTarget::Scene(name)),
                "Source" => self.open_projector(obsr_win::ViewTarget::Source(name)),
                "Preview" => self.open_projector(obsr_win::ViewTarget::Preview),
                "StudioProgram" => self.program_projector = true,
                "Multiview" => self.multiview = true,
                _ => {}
            }
        }
    }

    /// Scene / source / preview projectors (OBSProjector with a source).
    fn view_projectors(&mut self, ctx: &egui::Context) {
        if self.projs.is_empty() {
            return;
        }
        let frames = self.engine.shared.view_frames.lock().clone();
        let mut close = Vec::new();
        let on_top = self.general.projector_on_top;
        let hide_cursor = self.general.hide_projector_cursor;
        let mut went_full: Option<u64> = None;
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
            let pid = p.id;
            let mut now_full = p.fullscreen;
            let mut builder = projector_builder(&p.title, on_top);
            if let Some((x, y, w, h)) = p.monitor {
                // monitor rects are physical pixels, viewports use points
                let k = ctx.pixels_per_point().max(0.5);
                builder = builder
                    .with_position(Pos2::new(x as f32 / k, y as f32 / k))
                    .with_inner_size([w as f32 / k, h as f32 / k])
                    .with_decorations(false)
                    .with_fullscreen(true);
            }
            let closed = ctx.show_viewport_immediate(
                egui::ViewportId::from_hash_of(("obs-projector", p.id)),
                builder,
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
                            if hide_cursor && r.hovered() {
                                ui.ctx().set_cursor_icon(egui::CursorIcon::None);
                            }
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
                    now_full = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
                    ctx.input(|i| {
                        i.viewport().close_requested() || i.key_pressed(egui::Key::Escape)
                    })
                },
            );
            if now_full && !p.fullscreen {
                went_full = Some(pid);
            }
            p.fullscreen = now_full;
            if closed {
                close.push(p.id);
            }
        }
        // "画面ごとに1つの全画面プロジェクターに制限する": a new fullscreen projector
        // closes the other fullscreen ones
        if let (Some(id), true) = (went_full, self.general.close_projectors) {
            for p in &self.projs {
                if p.id != id && p.fullscreen {
                    close.push(p.id);
                }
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
        let layout = self.general.mv_layout;
        let draw_names = self.general.mv_draw_names;
        let draw_areas = self.general.mv_draw_areas;
        let mouse_switch = self.general.mv_mouse_switch;
        let mut clicked: Option<(String, bool)> = None;
        let closed = ctx.show_viewport_immediate(
            egui::ViewportId::from_hash_of("obs-multiview"),
            projector_builder(
                tr("Projector.Title.Multiview"),
                self.general.projector_on_top,
            )
            .with_inner_size([1280.0, 720.0]),
            |ui, _| {
                let ctx = ui.ctx().clone();
                egui::CentralPanel::default()
                    .frame(egui::Frame::new().fill(Color32::BLACK))
                    .show(ui, |ui| {
                        let win = ui.max_rect();
                        // the multiview keeps the canvas aspect ratio
                        let full = {
                            let k = (win.width() / 16.0).min(win.height() / 9.0);
                            Rect::from_center_size(win.center(), EVec2::new(16.0 * k, 9.0 * k))
                        };
                        let (pv_r, pg_r, cells) = multiview_layout(layout, full);
                        let p = ui.painter();
                        let draw = |p: &egui::Painter,
                                    r: Rect,
                                    tex: Option<&TextureHandle>,
                                    label: &str,
                                    border: Option<Color32>,
                                    areas: bool| {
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
                            if areas {
                                // EBU R 95 safe areas
                                let st = Stroke::new(1.0, Color32::from_gray(180));
                                for f in [0.035, 0.05] {
                                    p.rect_stroke(
                                        Rect::from_min_max(
                                            inner.min + inner.size() * f,
                                            inner.max - inner.size() * f,
                                        ),
                                        0.0,
                                        st,
                                        StrokeKind::Inside,
                                    );
                                }
                            }
                            if draw_names && !label.is_empty() {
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
                            }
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
                        if let Some(r) = pv_r {
                            draw(
                                p,
                                r,
                                prev_tex,
                                tr("StudioMode.Preview"),
                                Some(Color32::from_rgb(0, 210, 0)),
                                draw_areas,
                            );
                        }
                        if let Some(r) = pg_r {
                            draw(
                                p,
                                r,
                                self.preview.as_ref(),
                                tr("StudioMode.Program"),
                                Some(Color32::from_rgb(210, 0, 0)),
                                draw_areas,
                            );
                        }
                        for (i, (name, r)) in order.iter().zip(cells.iter()).enumerate() {
                            let r = *r;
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
                                false,
                            );
                            if !mouse_switch {
                                continue;
                            }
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
            projector_builder(
                &format!("{} - {}", tr("Projector.Title"), tr("StudioMode.Program")),
                self.general.projector_on_top,
            ),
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

/// Multiview.cpp layouts: (preview, program, scene cells) inside `full` (16:9).
fn multiview_layout(layout: i32, full: Rect) -> (Option<Rect>, Option<Rect>, Vec<Rect>) {
    let (fw, fh) = (full.width(), full.height());
    let at = |x: f32, y: f32, w: f32, h: f32| {
        Rect::from_min_size(full.min + EVec2::new(x, y), EVec2::new(w, h))
    };
    match layout {
        // scenes only: n x n grid
        6..=9 => {
            let n = (layout - 4) as usize; // 2, 3, 4, 5
            let (cw, ch) = (fw / n as f32, fh / n as f32);
            let cells = (0..n * n)
                .map(|i| at((i % n) as f32 * cw, (i / n) as f32 * ch, cw, ch))
                .collect();
            (None, None, cells)
        }
        // 18 scenes: preview/program top half, 6 columns x 3 rows below
        4 => {
            let (pw, ph) = (fw / 2.0, fh / 2.0);
            let (cw, ch) = (pw / 3.0, ph / 3.0);
            let cells = (0..18)
                .map(|i| at((i % 6) as f32 * cw, ph + (i / 6) as f32 * ch, cw, ch))
                .collect();
            (Some(at(0.0, 0.0, pw, ph)), Some(at(pw, 0.0, pw, ph)), cells)
        }
        // 24 scenes: smaller preview/program centred on top, 6 x 4 below
        5 => {
            let (pw, ph) = (fw / 3.0, fh / 3.0);
            let (cw, ch) = (pw / 2.0, ph / 2.0);
            let cells = (0..24)
                .map(|i| at((i % 6) as f32 * cw, ph + (i / 6) as f32 * ch, cw, ch))
                .collect();
            (
                Some(at(pw / 2.0, 0.0, pw, ph)),
                Some(at(pw * 1.5, 0.0, pw, ph)),
                cells,
            )
        }
        // vertical: preview/program stacked (program on top), scenes 2 x 4 beside
        2 | 3 => {
            let (pw, ph) = (fw / 2.0, fh / 2.0);
            let (cw, ch) = (pw / 2.0, ph / 2.0);
            let (pv_x, sc_x) = if layout == 2 { (0.0, pw) } else { (pw, 0.0) };
            let cells = (0..8)
                .map(|i| at(sc_x + (i % 2) as f32 * cw, (i / 2) as f32 * ch, cw, ch))
                .collect();
            (
                Some(at(pv_x, ph, pw, ph)),
                Some(at(pv_x, 0.0, pw, ph)),
                cells,
            )
        }
        // horizontal bottom: scenes 4 x 2 on top, preview/program below
        1 => {
            let (pw, ph) = (fw / 2.0, fh / 2.0);
            let (cw, ch) = (pw / 2.0, ph / 2.0);
            let cells = (0..8)
                .map(|i| at((i % 4) as f32 * cw, (i / 4) as f32 * ch, cw, ch))
                .collect();
            (Some(at(0.0, ph, pw, ph)), Some(at(pw, ph, pw, ph)), cells)
        }
        // horizontal top (default)
        _ => {
            let (pw, ph) = (fw / 2.0, fh / 2.0);
            let (cw, ch) = (pw / 2.0, ph / 2.0);
            let cells = (0..8)
                .map(|i| at((i % 4) as f32 * cw, ph + (i / 4) as f32 * ch, cw, ch))
                .collect();
            (Some(at(0.0, 0.0, pw, ph)), Some(at(pw, 0.0, pw, ph)), cells)
        }
    }
}
