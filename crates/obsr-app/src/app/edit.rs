//! Edit menu (OBSBasic's "編集(E)"): undo/redo, copy/paste of sources,
//! filters and transforms, item order, preview lock and scaling, and the
//! Advanced Audio Properties dialog.

use super::outputs::Act;
use super::App;
use obsr_core::locale::{tr, trf};
use eframe::egui;
use obsr_core::scene::{Align, BoundsType, Crop};
use obsr_core::{math::Vec2, SceneCollection, SceneItem, SourceKind};
use serde_json::Value;
use std::time::{Duration, Instant};

/// Preview scaling ("プレビュースケーリング(S)").
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum PreviewScale {
    #[default]
    Window,
    Canvas,
    Output,
}

#[derive(Default)]
pub struct EditState {
    undo: Vec<(String, String)>,
    redo: Vec<(String, String)>,
    /// last committed snapshot (undo base)
    committed: Option<String>,
    pending: Option<(String, Instant)>,
    last_check: Option<Instant>,
    /// copied scene items: (source, item)
    pub(super) copied: Vec<(String, SceneItem)>,
    pub(super) copied_filters: Option<String>,
    pub(super) copied_transform: Option<SceneItem>,
    pub preview_locked: bool,
    /// 「プレビューを有効化」 off
    pub preview_disabled: bool,
    pub scaling: super::preview::Scaling,
    pub audio_open: bool,
    audio_active_only: bool,
    audio_percent: bool,
}

const MAX_UNDO: usize = 5000;

/// Undo snapshot: the collection minus what undo must not touch
/// (current scene selection, like OBS' undo which keeps the scene).
fn snapshot(c: &SceneCollection) -> String {
    let mut v = c.to_json();
    if let Some(o) = v.as_object_mut() {
        for k in [
            "current_scene",
            "current_program_scene",
            "preview_locked",
            "scaling_enabled",
            "scaling_level",
            "scaling_off_x",
            "scaling_off_y",
        ] {
            o.remove(k);
        }
    }
    v.to_string()
}

/// "元に戻す <action>" label from the difference of two snapshots.
fn describe(old: &str, new: &str) -> String {
    let (Ok(a), Ok(b)) = (
        serde_json::from_str::<Value>(old),
        serde_json::from_str::<Value>(new),
    ) else {
        return String::new();
    };
    let names = |v: &Value| -> Vec<(String, Value)> {
        v.get("sources")
            .and_then(|s| s.as_array())
            .map(|a| {
                a.iter()
                    .map(|x| {
                        (
                            x.get("name")
                                .and_then(|n| n.as_str())
                                .unwrap_or("")
                                .to_string(),
                            x.clone(),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    let (sa, sb) = (names(&a), names(&b));
    if let Some((n, _)) = sb.iter().find(|(n, _)| !sa.iter().any(|(m, _)| m == n)) {
        if sa.len() == sb.len() {
            return trf("Undo.Rename", &[n]);
        }
        return trf("Undo.Add", &[n]);
    }
    if let Some((n, _)) = sa.iter().find(|(n, _)| !sb.iter().any(|(m, _)| m == n)) {
        return trf("Undo.Delete", &[n]);
    }
    for (n, x) in &sb {
        let Some((_, y)) = sa.iter().find(|(m, _)| m == n) else {
            continue;
        };
        if x == y {
            continue;
        }
        let f = |k: &str| x.get(k) != y.get(k);
        if f("filters") {
            return trf("Undo.Filters", &[n]);
        }
        if f("settings") {
            if x.get("id").and_then(|v| v.as_str()) == Some("scene")
                || x.get("id").and_then(|v| v.as_str()) == Some("group")
            {
                return scene_change(x, y);
            }
            return trf("Undo.Properties", &[n]);
        }
        if f("volume")
            || f("muted")
            || f("balance")
            || f("sync")
            || f("mixers")
            || f("monitoring_type")
            || f("flags")
        {
            return format!("'{n}' の音声設定");
        }
        return format!("'{n}' の変更");
    }
    "変更".into()
}

/// What changed in a scene or group (new, old source data).
fn scene_change(new: &Value, old: &Value) -> String {
    let scene = new["name"].as_str().unwrap_or("");
    let items = |v: &Value| v["settings"]["items"].as_array().cloned().unwrap_or_default();
    let (a, b) = (items(old), items(new));
    let find = |l: &[Value], i: &Value| l.iter().find(|x| x["id"] == i["id"]).cloned();
    let name = |i: &Value| i["name"].as_str().unwrap_or("").to_string();
    if let Some(i) = b.iter().find(|i| find(&a, i).is_none()) {
        return trf("Undo.Add", &[&name(i)]);
    }
    let gone: Vec<&Value> = a.iter().filter(|i| find(&b, i).is_none()).collect();
    match gone.len() {
        0 => {}
        1 => return trf("Undo.Delete", &[&name(gone[0])]),
        n => return trf("Undo.Sources.Multi", &[&n]),
    }
    let ids = |l: &[Value]| l.iter().map(|i| i["id"].as_i64()).collect::<Vec<_>>();
    if ids(&a) != ids(&b) {
        return trf("Undo.ReorderSources", &[&scene]);
    }
    for i in &b {
        let Some(o) = find(&a, i).filter(|o| o != i) else { continue };
        let n = name(i);
        let diff = |k: &str| i[k] != o[k];
        return if diff("visible") {
            trf(if i["visible"] == true { "Undo.ShowSceneItem" } else { "Undo.HideSceneItem" }, &[&n, &scene])
        } else if diff("scale_filter") {
            trf("Undo.ScaleFiltering", &[&n, &scene])
        } else if diff("blend_type") {
            trf("Undo.BlendingMode", &[&n, &scene])
        } else if diff("blend_method") {
            trf("Undo.BlendingMethod", &[&n, &scene])
        } else if diff("show_transition") {
            trf("Undo.ShowTransition", &[&n])
        } else if diff("hide_transition") {
            trf("Undo.HideTransition", &[&n])
        } else {
            trf("Undo.Transform", &[&n])
        };
    }
    trf("Undo.Transform", &[&scene])
}

fn restore(c: &mut SceneCollection, snap: &str) {
    let Ok(mut v) = serde_json::from_str::<Value>(snap) else {
        return;
    };
    if let Some(o) = v.as_object_mut() {
        o.insert("current_scene".into(), c.current_scene.clone().into());
        o.insert(
            "current_program_scene".into(),
            c.current_program_scene.clone().into(),
        );
    }
    if let Ok(mut n) = SceneCollection::from_json(&v.to_string()) {
        n.name = c.name.clone();
        let keep = |s: &str, n: &SceneCollection| n.scene(s).is_some();
        let (cs, ps) = (c.current_scene.clone(), c.current_program_scene.clone());
        let first = n.scene_order.first().cloned().unwrap_or_default();
        n.current_scene = if keep(&cs, &n) { cs } else { first.clone() };
        n.current_program_scene = if keep(&ps, &n) { ps } else { first };
        for k in [
            "preview_locked",
            "scaling_enabled",
            "scaling_level",
            "scaling_off_x",
            "scaling_off_y",
        ] {
            match c.extra.get(k) {
                Some(x) => {
                    n.extra.insert(k.into(), x.clone());
                }
                None => {
                    n.extra.remove(k);
                }
            }
        }
        *c = n;
    }
}

/// Does scene `outer` (recursively) contain scene `target`?
fn contains(c: &SceneCollection, outer: &str, target: &str, depth: u32) -> bool {
    if depth > 16 {
        return true;
    }
    c.scene(outer)
        .map(|s| {
            s.items
                .iter()
                .any(|i| i.source == target || contains(c, &i.source, target, depth + 1))
        })
        .unwrap_or(false)
}

/// Item order in a scene (index 0 = bottom): OBS_ORDER_MOVE_UP/DOWN/TOP/BOTTOM.
pub fn order_item(c: &mut SceneCollection, scene: &str, id: i64, how: u8) {
    let Some(s) = c.scene_mut(scene) else { return };
    let Some(i) = s.items.iter().position(|it| it.id == id) else {
        return;
    };
    let last = s.items.len() - 1;
    let j = match how {
        0 => (i + 1).min(last),
        1 => i.saturating_sub(1),
        2 => last,
        _ => 0,
    };
    let it = s.items.remove(i);
    s.items.insert(j, it);
}

fn copy_transform_fields(dst: &mut SceneItem, src: &SceneItem) {
    dst.pos = src.pos;
    dst.scale = src.scale;
    dst.rot = src.rot;
    dst.align = src.align;
    dst.bounds_type = src.bounds_type;
    dst.bounds_align = src.bounds_align;
    dst.bounds = src.bounds;
    dst.crop_to_bounds = src.crop_to_bounds;
    dst.crop = src.crop;
    dst.last_width = u32::MAX;
}

impl App {
    /// Track collection changes for undo (one step per settled edit; a drag
    /// or a burst of typing becomes a single step) and the edit shortcuts.
    pub(super) fn edit_tick(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        let due = self
            .edit
            .last_check
            .map(|t| now - t >= Duration::from_millis(150))
            .unwrap_or(true);
        if due {
            self.edit.last_check = Some(now);
            let snap = snapshot(&self.engine.shared.collection.lock());
            match &self.edit.committed {
                None => self.edit.committed = Some(snap),
                Some(c) if *c == snap => self.edit.pending = None,
                Some(_) => {
                    let settled = match &self.edit.pending {
                        Some((p, t)) if *p == snap => now - *t >= Duration::from_millis(400),
                        _ => {
                            self.edit.pending = Some((snap.clone(), now));
                            false
                        }
                    };
                    let busy = ctx.input(|i| i.pointer.any_down());
                    if settled && !busy {
                        let old = self
                            .edit
                            .committed
                            .replace(snap.clone())
                            .unwrap_or_default();
                        let label = describe(&old, &snap);
                        self.edit.undo.push((label, old));
                        if self.edit.undo.len() > MAX_UNDO {
                            self.edit.undo.remove(0);
                        }
                        self.edit.redo.clear();
                        self.edit.pending = None;
                    }
                }
            }
        }
        // shortcuts (OBSBasic actions); not while typing in a text field
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        let (z, y, c, v, del, f2, order) = ctx.input_mut(|i| {
            use egui::{Key, Modifiers};
            let order = [Key::ArrowUp, Key::ArrowDown, Key::Home, Key::End]
                .iter()
                .position(|k| i.consume_key(Modifiers::COMMAND, *k));
            (
                i.consume_key(Modifiers::COMMAND, Key::Z),
                i.consume_key(Modifiers::COMMAND, Key::Y),
                i.consume_key(Modifiers::COMMAND, Key::C),
                i.consume_key(Modifiers::COMMAND, Key::V),
                i.consume_key(Modifiers::NONE, Key::Delete),
                i.consume_key(Modifiers::NONE, Key::F2),
                order,
            )
        });
        if let Some(how) = order {
            self.order_selected(how as u8);
        }
        if del {
            self.ask_remove_items();
        }
        if f2 {
            self.rename_selected();
        }
        if z {
            self.undo();
        }
        if y {
            self.redo();
        }
        if c {
            self.copy_items();
        }
        if v {
            self.paste_items(false);
        }
    }

    fn flush_pending(&mut self) {
        // an edit not yet committed becomes its own step before undo/redo
        let snap = snapshot(&self.engine.shared.collection.lock());
        if self.edit.committed.as_deref() != Some(snap.as_str()) {
            if let Some(old) = self.edit.committed.replace(snap.clone()) {
                let label = describe(&old, &snap);
                self.edit.undo.push((label, old));
                self.edit.redo.clear();
            }
        }
        self.edit.pending = None;
    }

    pub(super) fn undo(&mut self) {
        self.flush_pending();
        let Some((label, snap)) = self.edit.undo.pop() else {
            return;
        };
        let cur = self.edit.committed.clone().unwrap_or_default();
        self.with_coll(|c| restore(c, &snap));
        self.edit.committed = Some(snapshot(&self.engine.shared.collection.lock()));
        self.edit.redo.push((label, cur));
        self.sel.clear();
    }

    pub(super) fn redo(&mut self) {
        self.flush_pending();
        let Some((label, snap)) = self.edit.redo.pop() else {
            return;
        };
        let cur = self.edit.committed.clone().unwrap_or_default();
        self.with_coll(|c| restore(c, &snap));
        self.edit.committed = Some(snapshot(&self.engine.shared.collection.lock()));
        self.edit.undo.push((label, cur));
        self.sel.clear();
    }

    /// Reset history (scene collection switched / loaded).
    pub(super) fn reset_undo(&mut self) {
        self.edit.undo.clear();
        self.edit.redo.clear();
        self.edit.committed = None;
        self.edit.pending = None;
    }

    fn selected(&self) -> Option<(String, SceneItem)> {
        let it = self.item(&self.prim()?)?;
        Some((it.source.clone(), it))
    }

    /// on_actionCopySource_triggered: all selected items, bottom one first
    pub(super) fn copy_items(&mut self) {
        let c = self.engine.shared.collection.lock();
        let v: Vec<_> = obsr_core::editing::nodes(&c, &c.current_scene)
            .into_iter()
            .filter(|n| self.sel.contains(&n.key))
            .map(|n| (n.item.source.clone(), n.item))
            .collect();
        drop(c);
        if !v.is_empty() {
            self.edit.copied = v;
        }
    }

    /// Paste (reference) / Paste (duplicate) — OBSBasic::on_actionPasteRef_triggered / PasteDup.
    pub(super) fn paste_items(&mut self, duplicate: bool) {
        let copied = self.edit.copied.clone();
        let mut names = Vec::new();
        for (src, _) in &copied {
            names.push(if duplicate {
                self.unique_name(src)
            } else {
                src.clone()
            });
        }
        let mut new = Vec::new();
        self.with_coll(|c| {
            let cur = c.current_scene.clone();
            for ((src, item), name) in copied.iter().zip(names) {
                let Some(s) = c.source(src).cloned() else {
                    continue;
                };
                // a scene cannot contain itself (or a scene that contains it)
                if s.kind == SourceKind::Scene && (src == &cur || contains(c, src, &cur, 0)) {
                    continue;
                }
                if duplicate && s.kind != SourceKind::Scene {
                    let mut d = s.clone();
                    d.name = name.clone();
                    d.uuid = obsr_core::source::new_uuid();
                    c.sources.push(d);
                }
                let use_name = if duplicate && s.kind != SourceKind::Scene {
                    name
                } else {
                    src.clone()
                };
                if let Some(sc) = c.scene_mut(&cur) {
                    let it = sc.add(use_name);
                    copy_transform_fields(it, item);
                    it.visible = item.visible;
                    it.scale_filter = item.scale_filter;
                    it.blend = item.blend;
                    it.locked = item.locked;
                    it.extra = item.extra.clone();
                    new.push((cur.clone(), it.id));
                }
            }
        });
        if !new.is_empty() {
            self.sel = new;
        }
    }

    pub(super) fn target_source(&self) -> Option<String> {
        self.selected_source_name()
            .or_else(|| Some(self.engine.shared.collection.lock().current_scene.clone()))
    }

    pub(super) fn paste_filters(&mut self) {
        if let Some(to) = self.target_source() {
            self.paste_filters_to(&to);
        }
    }

    pub(super) fn paste_filters_to(&mut self, to: &str) {
        let Some(from) = self.edit.copied_filters.clone() else { return };
        if from == to {
            return;
        }
        self.with_coll(|c| {
            let global = |c: &obsr_core::SceneCollection, n: &str| c.global_audio.iter().position(|g| g.1.name == n);
            let fs = match global(c, &from) {
                Some(i) => c.global_audio[i].1.filters.clone(),
                None => match c.source(&from) {
                    Some(s) => s.filters.clone(),
                    None => return,
                },
            };
            let dst = match global(c, to) {
                Some(i) => &mut c.global_audio[i].1,
                None => match c.source_mut(to) {
                    Some(s) => s,
                    None => return,
                },
            };
            for mut f in fs {
                let base = f.name.clone();
                let mut n = 2;
                while dst.filters.iter().any(|x| x.name == f.name) {
                    f.name = format!("{base} {n}");
                    n += 1;
                }
                dst.filters.push(f);
            }
        });
    }

    /// Change every selected item that isn't locked.
    fn edit_items(&mut self, f: impl Fn(&mut SceneItem, Vec2, Vec2)) {
        let canvas = {
            let p = self.engine.shared.profile.lock();
            Vec2::new(p.base_width as f32, p.base_height as f32)
        };
        for k in self.sel.clone() {
            let Some(it) = self.item(&k) else { continue };
            let (w, h) = obsr_win::engine::source_size_of(&self.engine.shared, &it.source);
            self.with_item(&k, |it| {
                if !it.locked {
                    f(it, canvas, Vec2::new(w as f32, h as f32));
                    it.last_width = u32::MAX;
                }
            });
        }
    }

    /// Item's on-canvas size (bounds or scaled source).
    fn item_extent(it: &SceneItem, size: Vec2) -> Vec2 {
        if it.bounds_type != BoundsType::None {
            it.bounds
        } else {
            let w = (size.x - (it.crop.left + it.crop.right) as f32).max(0.0);
            let h = (size.y - (it.crop.top + it.crop.bottom) as f32).max(0.0);
            Vec2::new(w * it.scale.x.abs(), h * it.scale.y.abs())
        }
    }

    /// Center on one or both axes (OBSBasic::CenterSelectedSceneItems).
    fn center(it: &mut SceneItem, canvas: Vec2, size: Vec2, x: bool, y: bool) {
        let e = Self::item_extent(it, size);
        let (ox, oy) = {
            let a = it.align.0;
            let fx = if a & Align::LEFT != 0 {
                0.0
            } else if a & Align::RIGHT != 0 {
                1.0
            } else {
                0.5
            };
            let fy = if a & Align::TOP != 0 {
                0.0
            } else if a & Align::BOTTOM != 0 {
                1.0
            } else {
                0.5
            };
            (fx * e.x, fy * e.y)
        };
        if it.rot == 0.0 {
            if x {
                it.pos.x = (canvas.x - e.x) / 2.0 + ox;
            }
            if y {
                it.pos.y = (canvas.y - e.y) / 2.0 + oy;
            }
        } else {
            if x {
                it.pos.x = canvas.x / 2.0;
            }
            if y {
                it.pos.y = canvas.y / 2.0;
            }
            it.align = Align(Align::CENTER);
        }
    }

    /// on_actionRemoveSource_triggered / removeSelectedSceneItems
    pub(super) fn ask_remove_items(&mut self) {
        let n = self.sel.iter().filter(|k| self.item(k).is_some()).count();
        let text = match (n, self.selected_source_name()) {
            (1, Some(name)) => trf("ConfirmRemove.Text", &[&name]),
            (0, _) | (_, None) => return,
            _ => trf("ConfirmRemove.TextMultiple", &[&n]),
        };
        self.ask(tr("ConfirmRemove.Title"), &text, vec![(tr("Yes"), Act::RemoveItems), (tr("No"), Act::None)]);
    }

    pub(super) fn remove_items_now(&mut self) {
        let sel = std::mem::take(&mut self.sel);
        self.with_coll(|c| {
            for (from, id) in &sel {
                let group = c.scene(from).and_then(|s| s.items.iter().find(|i| i.id == *id)).map(|i| i.source.clone());
                if let Some(s) = c.scene_mut(from) {
                    s.remove(*id);
                }
                // a group goes away with its last item
                if let Some(g) = group.filter(|g| c.source(g).is_some_and(|s| s.kind == SourceKind::Group)) {
                    if !c.scenes.iter().any(|s| s.items.iter().any(|i| i.source == g)) {
                        c.scenes.retain(|s| s.name != g);
                        c.sources.retain(|s| s.name != g);
                    }
                }
            }
        });
    }

    /// The Edit menu, in OBS' order.
    pub(super) fn edit_menu(&mut self, ui: &mut egui::Ui) {
        let on = |b: bool, l: String, key: &str| (b, egui::Button::new(l).shortcut_text(key.to_string()));
        let undo = match self.edit.undo.last() {
            Some((l, _)) if !l.is_empty() => trf("Undo.Item.Undo", &[&l]),
            _ => tr("Undo.Undo").into(),
        };
        let redo = match self.edit.redo.last() {
            Some((l, _)) if !l.is_empty() => trf("Undo.Item.Redo", &[&l]),
            _ => tr("Undo.Redo").into(),
        };
        let (e, b) = on(!self.edit.undo.is_empty() || self.edit.pending.is_some(), undo, "Ctrl+Z");
        if ui.add_enabled(e, b).clicked() {
            self.undo();
            ui.close();
        }
        let (e, b) = on(!self.edit.redo.is_empty(), redo, "Ctrl+Y");
        if ui.add_enabled(e, b).clicked() {
            self.redo();
            ui.close();
        }
        ui.separator();
        let has_sel = self.prim().is_some();
        let (e, b) = on(has_sel, tr("Copy").into(), "Ctrl+C");
        if ui.add_enabled(e, b).clicked() {
            self.copy_items();
            ui.close();
        }
        self.paste_entries(ui);
        ui.separator();
        let filters = self.selected_source_name().filter(|n| self.engine.shared.collection.lock().source(n).is_some_and(|s| !s.filters.is_empty()));
        if ui.add_enabled(filters.is_some(), egui::Button::new(tr("Copy.Filters"))).clicked() {
            self.edit.copied_filters = filters;
            ui.close();
        }
        if ui.add_enabled(self.edit.copied_filters.is_some() && has_sel, egui::Button::new(tr("Paste.Filters"))).clicked() {
            self.paste_filters();
            ui.close();
        }
        ui.separator();
        ui.add_enabled_ui(has_sel, |ui| {
            ui.menu_button(tr("Basic.MainMenu.Edit.Transform"), |ui| self.transform_menu(ui));
            ui.menu_button(tr("Basic.MainMenu.Edit.Order"), |ui| self.order_menu(ui));
        });
        ui.menu_button(tr("Basic.MainMenu.Edit.Scale"), |ui| self.scaling_menu(ui));
        let mut locked = self.edit.preview_locked;
        if ui.checkbox(&mut locked, tr("Basic.MainMenu.Edit.LockPreview")).clicked() {
            self.set_preview_locked(locked);
            ui.close();
        }
        ui.separator();
        if ui.button(tr("Basic.MainMenu.Edit.AdvAudio")).clicked() {
            self.edit.audio_open = true;
            ui.close();
        }
    }

    pub(super) fn set_preview_locked(&mut self, v: bool) {
        self.edit.preview_locked = v;
        // stored in the scene collection like OBS ("preview_locked")
        self.engine
            .shared
            .collection
            .lock()
            .extra
            .insert("preview_locked".into(), v.into());
        self.dirty = true;
    }

    pub(super) fn scaling_menu(&mut self, ui: &mut egui::Ui) {
        for (m, l, on) in self.scalings() {
            if ui.radio(on, l).clicked() {
                self.set_scaling(m);
                ui.close();
            }
        }
        ui.separator();
        for (l, by) in [("Basic.MainMenu.Edit.Scale.ZoomIn", 1), ("Basic.MainMenu.Edit.Scale.ZoomOut", -1)] {
            if ui.button(tr(l)).clicked() {
                self.zoom(by);
                ui.close();
            }
        }
        if ui.add_enabled(self.edit.scaling.fixed, egui::Button::new(tr("Basic.MainMenu.Edit.Scale.ResetZoom"))).clicked() {
            self.reset_zoom();
            ui.close();
        }
    }

    pub(super) fn reset_transform(&mut self) {
        self.edit_items(|it, _, _| {
            it.pos = Vec2::ZERO;
            it.scale = Vec2::ONE;
            it.rot = 0.0;
            it.crop = Crop::default();
            it.bounds_type = BoundsType::None;
            it.align = Align::TOP_LEFT;
            it.crop_to_bounds = false;
        });
    }

    /// Edit > Transform (also the source context menu's "変換").
    pub(super) fn transform_menu(&mut self, ui: &mut egui::Ui) {
        if ui.button(tr("Basic.MainMenu.Edit.Transform.EditTransform")).clicked() {
            self.transform_edit = true;
            ui.close();
        }
        if ui.button(tr("Basic.MainMenu.Edit.Transform.CopyTransform")).clicked() {
            self.edit.copied_transform = self.selected().map(|(_, i)| i);
            ui.close();
        }
        if ui
            .add_enabled(
                self.edit.copied_transform.is_some(),
                egui::Button::new(tr("Basic.MainMenu.Edit.Transform.PasteTransform")),
            )
            .clicked()
        {
            if let Some(t) = self.edit.copied_transform.clone() {
                self.edit_items(move |it, _, _| copy_transform_fields(it, &t));
            }
            ui.close();
        }
        if ui.button(tr("Basic.MainMenu.Edit.Transform.ResetTransform")).clicked() {
            self.reset_transform();
            ui.close();
        }
        ui.separator();
        for (l, d) in [
            (tr("Basic.MainMenu.Edit.Transform.Rotate90CW"), 90.0f32),
            (tr("Basic.MainMenu.Edit.Transform.Rotate90CCW"), 270.0),
            (tr("Basic.MainMenu.Edit.Transform.Rotate180"), 180.0),
        ] {
            if ui.button(l).clicked() {
                self.edit_items(move |it, _, size| {
                    // rotate around the item's center (OBS rotates about the center)
                    let e = Self::item_extent(it, size);
                    let old = it.align;
                    let center = {
                        let a = old.0;
                        let fx = if a & Align::LEFT != 0 {
                            0.0
                        } else if a & Align::RIGHT != 0 {
                            1.0
                        } else {
                            0.5
                        };
                        let fy = if a & Align::TOP != 0 {
                            0.0
                        } else if a & Align::BOTTOM != 0 {
                            1.0
                        } else {
                            0.5
                        };
                        let (dx, dy) = ((0.5 - fx) * e.x, (0.5 - fy) * e.y);
                        let r = it.rot.to_radians();
                        Vec2::new(
                            it.pos.x + dx * r.cos() - dy * r.sin(),
                            it.pos.y + dx * r.sin() + dy * r.cos(),
                        )
                    };
                    it.rot = (it.rot + d) % 360.0;
                    it.align = Align(Align::CENTER);
                    it.pos = center;
                });
                ui.close();
            }
        }
        ui.separator();
        if ui.button(tr("Basic.MainMenu.Edit.Transform.FlipHorizontal")).clicked() {
            self.edit_items(|it, _, _| it.scale.x = -it.scale.x);
            ui.close();
        }
        if ui.button(tr("Basic.MainMenu.Edit.Transform.FlipVertical")).clicked() {
            self.edit_items(|it, _, _| it.scale.y = -it.scale.y);
            ui.close();
        }
        ui.separator();
        if ui.button(tr("Basic.MainMenu.Edit.Transform.FitToScreen")).clicked() {
            self.edit_items(|it, canvas, _| {
                it.bounds_type = BoundsType::ScaleInner;
                it.bounds_align = Align(Align::CENTER);
                it.bounds = canvas;
                it.pos = Vec2::ZERO;
                it.align = Align::TOP_LEFT;
                it.rot = 0.0;
            });
            ui.close();
        }
        if ui.button(tr("Basic.MainMenu.Edit.Transform.StretchToScreen")).clicked() {
            self.edit_items(|it, canvas, _| {
                it.bounds_type = BoundsType::Stretch;
                it.bounds_align = Align(Align::CENTER);
                it.bounds = canvas;
                it.pos = Vec2::ZERO;
                it.align = Align::TOP_LEFT;
                it.rot = 0.0;
            });
            ui.close();
        }
        if ui.button(tr("Basic.MainMenu.Edit.Transform.CenterToScreen")).clicked() {
            self.edit_items(|it, canvas, size| Self::center(it, canvas, size, true, true));
            ui.close();
        }
        if ui.button(tr("Basic.MainMenu.Edit.Transform.VerticalCenter")).clicked() {
            self.edit_items(|it, canvas, size| Self::center(it, canvas, size, false, true));
            ui.close();
        }
        if ui.button(tr("Basic.MainMenu.Edit.Transform.HorizontalCenter")).clicked() {
            self.edit_items(|it, canvas, size| Self::center(it, canvas, size, true, false));
            ui.close();
        }
    }

    pub(super) fn order_menu(&mut self, ui: &mut egui::Ui) {
        for (l, how, key) in [
            ("Basic.MainMenu.Edit.Order.MoveUp", 0u8, "Ctrl+Up"),
            ("Basic.MainMenu.Edit.Order.MoveDown", 1, "Ctrl+Down"),
            ("Basic.MainMenu.Edit.Order.MoveToTop", 2, "Ctrl+Home"),
            ("Basic.MainMenu.Edit.Order.MoveToBottom", 3, "Ctrl+End"),
        ] {
            if how == 2 {
                ui.separator();
            }
            if ui.add(egui::Button::new(tr(l)).shortcut_text(key)).clicked() {
                self.order_selected(how);
                ui.close();
            }
        }
    }

    /// Advanced Audio Properties (OBSBasicAdvAudio).
    pub(super) fn audio_advanced_window(&mut self, ctx: &egui::Context) {
        if !self.edit.audio_open {
            return;
        }
        let mut open = true;
        let list: Vec<obsr_core::Source> = {
            let c = self.engine.shared.collection.lock();
            let active: Vec<String> = c
                .scene(&c.current_program_scene)
                .map(|s| s.items.iter().map(|i| i.source.clone()).collect())
                .unwrap_or_default();
            c.global_audio
                .iter()
                .map(|(_, s)| s.clone())
                .chain(c.sources.iter().filter(|s| s.has_audio()).cloned())
                .filter(|s| {
                    !self.edit.audio_active_only
                        || active.contains(&s.name)
                        || c.global_audio.iter().any(|(_, g)| g.name == s.name)
                })
                .collect()
        };
        let mut changes: Vec<(String, &'static str, Value)> = Vec::new();
        egui::Window::new("オーディオの詳細プロパティ")
            .open(&mut open)
            .default_width(980.0)
            .show(ctx, |ui| {
                egui::ScrollArea::both().max_height(420.0).show(ui, |ui| {
                    egui::Grid::new("adv_audio")
                        .striped(true)
                        .spacing([10.0, 4.0])
                        .show(ui, |ui| {
                            for h in [
                                "名前",
                                "状態",
                                "モノラル",
                                "音量",
                                "バランス",
                                "同期オフセット",
                                "音声モニタリング",
                                "トラック",
                            ] {
                                ui.strong(h);
                            }
                            ui.end_row();
                            for s in &list {
                                ui.label(&s.name);
                                ui.label(if s.enabled {
                                    "アクティブ"
                                } else {
                                    "非アクティブ"
                                });
                                let flags =
                                    s.extra.get("flags").and_then(|v| v.as_i64()).unwrap_or(0);
                                let mut mono = flags & 2 != 0;
                                if ui.checkbox(&mut mono, "").changed() {
                                    changes.push((
                                        s.name.clone(),
                                        "flags",
                                        ((flags & !2) | if mono { 2 } else { 0 }).into(),
                                    ));
                                }
                                if self.edit.audio_percent {
                                    let mut p = (s.volume * 100.0).round() as i32;
                                    if ui
                                        .add(
                                            egui::DragValue::new(&mut p)
                                                .range(0..=2000)
                                                .suffix(" %"),
                                        )
                                        .changed()
                                    {
                                        changes.push((
                                            s.name.clone(),
                                            "volume",
                                            (p as f64 / 100.0).into(),
                                        ));
                                    }
                                } else {
                                    let mut db = if s.volume > 0.0 {
                                        20.0 * s.volume.log10()
                                    } else {
                                        -100.0
                                    };
                                    if ui
                                        .add(
                                            egui::DragValue::new(&mut db)
                                                .range(-100.0..=26.0)
                                                .speed(0.1)
                                                .max_decimals(1)
                                                .suffix(" dB"),
                                        )
                                        .changed()
                                    {
                                        let v = if db <= -100.0 {
                                            0.0
                                        } else {
                                            10f32.powf(db / 20.0)
                                        };
                                        changes.push((s.name.clone(), "volume", (v as f64).into()));
                                    }
                                }
                                ui.horizontal(|ui| {
                                    ui.label("L");
                                    let mut b = s.balance;
                                    if ui
                                        .add(egui::Slider::new(&mut b, 0.0..=1.0).show_value(false))
                                        .changed()
                                    {
                                        // snaps to center like OBS' balance slider
                                        let b = if (b - 0.5).abs() < 0.02 { 0.5 } else { b };
                                        changes.push((
                                            s.name.clone(),
                                            "balance",
                                            (b as f64).into(),
                                        ));
                                    }
                                    ui.label("R");
                                });
                                let mut ms = s.sync / 1_000_000;
                                if ui
                                    .add(
                                        egui::DragValue::new(&mut ms)
                                            .range(-950..=20000)
                                            .suffix(" ms"),
                                    )
                                    .changed()
                                {
                                    changes.push((s.name.clone(), "sync", (ms * 1_000_000).into()));
                                }
                                let mut mon = s.monitoring_type != 0;
                                if ui.checkbox(&mut mon, obsr_core::locale::tr("Enable")).changed() {
                                    changes.push((s.name.clone(), "monitoring_type", (if mon { 2i64 } else { 0 }).into()));
                                }
                                ui.horizontal(|ui| {
                                    for t in 0..6 {
                                        let mut on = s.mixers & (1 << t) != 0;
                                        if ui.checkbox(&mut on, format!("{}", t + 1)).changed() {
                                            let m = if on {
                                                s.mixers | (1 << t)
                                            } else {
                                                s.mixers & !(1 << t)
                                            };
                                            changes.push((
                                                s.name.clone(),
                                                "mixers",
                                                (m as u64).into(),
                                            ));
                                        }
                                    }
                                });
                                ui.end_row();
                            }
                        });
                });
                ui.separator();
                ui.horizontal(|ui| {
                    ui.checkbox(&mut self.edit.audio_active_only, "アクティブなソースのみ");
                    ui.checkbox(&mut self.edit.audio_percent, "音量をパーセントで表示");
                });
            });
        if !changes.is_empty() {
            self.with_coll(|c| {
                for (n, k, v) in changes {
                    let s = if c.source(&n).is_some() {
                        c.source_mut(&n)
                    } else {
                        c.global_audio
                            .iter_mut()
                            .map(|(_, s)| s)
                            .find(|s| s.name == n)
                    };
                    let Some(s) = s else { continue };
                    match k {
                        "flags" => {
                            s.extra.insert("flags".into(), v);
                        }
                        "volume" => s.volume = v.as_f64().unwrap_or(1.0) as f32,
                        "balance" => s.balance = v.as_f64().unwrap_or(0.5) as f32,
                        "sync" => s.sync = v.as_i64().unwrap_or(0),
                        "monitoring_type" => s.monitoring_type = v.as_i64().unwrap_or(0),
                        "mixers" => s.mixers = v.as_u64().unwrap_or(0) as u32,
                        _ => {}
                    }
                }
            });
        }
        if !open {
            self.edit.audio_open = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn undo_snapshot_roundtrip_keeps_current_scene() {
        let mut c = SceneCollection::new_default("t");
        c.add_scene("B");
        let before = snapshot(&c);
        c.sources
            .push(obsr_core::Source::new("color_source_v3", "Col"));
        let after = snapshot(&c);
        assert_eq!(describe(&before, &after), "'Col' を追加");
        c.current_scene = "B".into();
        restore(&mut c, &before);
        assert!(c.source("Col").is_none());
        assert_eq!(c.current_scene, "B");
        let mut d = SceneCollection::new_default("t");
        let s = d.current_scene.clone();
        let a = d.scene_mut(&s).unwrap().add("x").id;
        let b = d.scene_mut(&s).unwrap().add("y").id;
        order_item(&mut d, &s, a, 2);
        assert_eq!(d.scene(&s).unwrap().items.last().unwrap().id, a);
        order_item(&mut d, &s, a, 1);
        assert_eq!(d.scene(&s).unwrap().items.last().unwrap().id, b);
    }
}
