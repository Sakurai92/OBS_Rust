//! Edit menu (OBSBasic's "編集(E)"): undo/redo, copy/paste of sources,
//! filters and transforms, item order, preview lock and scaling, and the
//! Advanced Audio Properties dialog.

use super::App;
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
    copied_transform: Option<SceneItem>,
    pub preview_locked: bool,
    /// 「プレビューを有効化」 off
    pub preview_disabled: bool,
    pub preview_scale: PreviewScale,
    /// preview scroll offset in canvas pixels (non-window scaling)
    pub preview_pan: egui::Vec2,
    pub audio_open: bool,
    confirm_remove: Option<(i64, String)>,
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
            return format!("'{n}' の名前を変更");
        }
        return format!("'{n}' を追加");
    }
    if let Some((n, _)) = sa.iter().find(|(n, _)| !sb.iter().any(|(m, _)| m == n)) {
        return format!("'{n}' の削除");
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
            return format!("'{n}' のフィルタ変更");
        }
        if f("settings") {
            if x.get("id").and_then(|v| v.as_str()) == Some("scene")
                || x.get("id").and_then(|v| v.as_str()) == Some("group")
            {
                return format!("'{n}' のソース変換");
            }
            return format!("'{n}' のプロパティ変更");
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
        if let (Some(how), Some(id)) = (order, self.selected_item) {
            self.with_coll(|c| {
                let cur = c.current_scene.clone();
                order_item(c, &cur, id, how as u8);
            });
        }
        if del {
            if let Some(id) = self.selected_item {
                self.ask_remove_item(id);
            }
        }
        if f2 {
            if let Some(n) = self.selected_source_name() {
                self.rename = Some((n.clone(), n));
            }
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
        self.selected_item = None;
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
        self.selected_item = None;
    }

    /// Reset history (scene collection switched / loaded).
    pub(super) fn reset_undo(&mut self) {
        self.edit.undo.clear();
        self.edit.redo.clear();
        self.edit.committed = None;
        self.edit.pending = None;
    }

    fn selected(&self) -> Option<(String, SceneItem)> {
        let id = self.selected_item?;
        let c = self.engine.shared.collection.lock();
        let it = c
            .scene(&c.current_scene)?
            .items
            .iter()
            .find(|i| i.id == id)?
            .clone();
        Some((it.source.clone(), it))
    }

    pub(super) fn copy_items(&mut self) {
        if let Some(s) = self.selected() {
            self.edit.copied = vec![s];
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
        let mut last = None;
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
                    last = Some(it.id);
                }
            }
        });
        if last.is_some() {
            self.selected_item = last;
        }
    }

    pub(super) fn target_source(&self) -> Option<String> {
        self.selected_source_name()
            .or_else(|| Some(self.engine.shared.collection.lock().current_scene.clone()))
    }

    pub(super) fn paste_filters(&mut self) {
        let (Some(from), Some(to)) = (self.edit.copied_filters.clone(), self.target_source())
        else {
            return;
        };
        if from == to {
            return;
        }
        self.with_coll(|c| {
            let Some(fs) = c.source(&from).map(|s| s.filters.clone()) else {
                return;
            };
            let Some(dst) = c.source_mut(&to) else { return };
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

    fn edit_item(&mut self, f: impl Fn(&mut SceneItem, Vec2, Vec2)) {
        let Some(id) = self.selected_item else { return };
        let canvas = {
            let p = self.engine.shared.profile.lock();
            Vec2::new(p.base_width as f32, p.base_height as f32)
        };
        let size = self
            .selected()
            .map(|(s, _)| {
                let (w, h) = obsr_win::engine::source_size_of(&self.engine.shared, &s);
                Vec2::new(w as f32, h as f32)
            })
            .unwrap_or(canvas);
        self.with_coll(|c| {
            let cur = c.current_scene.clone();
            if let Some(it) = c.scene_mut(&cur).and_then(|s| s.item_mut(id)) {
                if it.locked {
                    return;
                }
                f(it, canvas, size);
                it.last_width = u32::MAX;
            }
        });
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

    /// "削除の確認" before removing a scene item (OBSBasic::on_actionRemoveSource_triggered).
    pub(super) fn ask_remove_item(&mut self, id: i64) {
        let name = {
            let c = self.engine.shared.collection.lock();
            c.scene(&c.current_scene)
                .and_then(|s| s.items.iter().find(|i| i.id == id))
                .map(|i| i.source.clone())
        };
        if let Some(n) = name {
            self.edit.confirm_remove = Some((id, n));
        }
    }

    pub(super) fn confirm_remove_window(&mut self, ctx: &egui::Context) {
        let Some((id, name)) = self.edit.confirm_remove.clone() else {
            return;
        };
        let mut done = None;
        egui::Window::new("削除の確認")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label(format!("'{name}' を削除してもよろしいですか？"));
                ui.horizontal(|ui| {
                    if ui.button("はい").clicked() || ui.input(|i| i.key_pressed(egui::Key::Enter))
                    {
                        done = Some(true);
                    }
                    if ui.button("いいえ").clicked()
                        || ui.input(|i| i.key_pressed(egui::Key::Escape))
                    {
                        done = Some(false);
                    }
                });
            });
        if let Some(yes) = done {
            if yes {
                self.with_coll(|c| {
                    let cur = c.current_scene.clone();
                    if let Some(s) = c.scene_mut(&cur) {
                        s.remove(id);
                    }
                });
                if self.selected_item == Some(id) {
                    self.selected_item = None;
                }
            }
            self.edit.confirm_remove = None;
        }
    }

    /// The Edit menu, in OBS' order.
    pub(super) fn edit_menu(&mut self, ui: &mut egui::Ui) {
        let sc = |s: &str| egui::Button::new(s.to_string());
        let undo_label = match self.edit.undo.last() {
            Some((l, _)) if !l.is_empty() => format!("元に戻す {l}"),
            _ => "元に戻す".into(),
        };
        let redo_label = match self.edit.redo.last() {
            Some((l, _)) if !l.is_empty() => format!("やり直し {l}"),
            _ => "やり直し".into(),
        };
        if ui
            .add_enabled(
                !self.edit.undo.is_empty() || self.edit.pending.is_some(),
                sc(&undo_label).shortcut_text("Ctrl+Z"),
            )
            .clicked()
        {
            self.undo();
            ui.close();
        }
        if ui
            .add_enabled(
                !self.edit.redo.is_empty(),
                sc(&redo_label).shortcut_text("Ctrl+Y"),
            )
            .clicked()
        {
            self.redo();
            ui.close();
        }
        ui.separator();
        let has_sel = self.selected_item.is_some();
        if ui
            .add_enabled(has_sel, sc("コピー").shortcut_text("Ctrl+C"))
            .clicked()
        {
            self.copy_items();
            ui.close();
        }
        let can_paste = !self.edit.copied.is_empty();
        if ui
            .add_enabled(can_paste, sc("貼り付け (参照)").shortcut_text("Ctrl+V"))
            .clicked()
        {
            self.paste_items(false);
            ui.close();
        }
        if ui.add_enabled(can_paste, sc("貼り付け (複製)")).clicked() {
            self.paste_items(true);
            ui.close();
        }
        ui.separator();
        if ui.add_enabled(true, sc("フィルタをコピー")).clicked() {
            self.edit.copied_filters = self.target_source();
            ui.close();
        }
        if ui
            .add_enabled(self.edit.copied_filters.is_some(), sc("フィルタを貼り付け"))
            .clicked()
        {
            self.paste_filters();
            ui.close();
        }
        ui.separator();
        ui.add_enabled_ui(has_sel, |ui| {
            ui.menu_button("変換", |ui| self.transform_menu(ui));
            ui.menu_button("順序", |ui| self.order_menu(ui));
        });
        ui.separator();
        let mut locked = self.edit.preview_locked;
        if ui.checkbox(&mut locked, "プレビューをロック(L)").clicked() {
            self.set_preview_locked(locked);
            ui.close();
        }
        ui.menu_button("プレビュースケーリング(S)", |ui| {
            self.scaling_menu(ui)
        });
        ui.separator();
        if ui.button("オーディオの詳細プロパティ").clicked() {
            self.edit.audio_open = true;
            ui.close();
        }
    }

    /// Preview context menu head (enable / lock / scaling / projector / screenshot).
    pub(super) fn preview_menu(&mut self, ui: &mut egui::Ui) {
        let mut en = !self.edit.preview_disabled;
        if ui.checkbox(&mut en, "プレビュー有効化").clicked() {
            self.edit.preview_disabled = !en;
            ui.close();
        }
        let mut locked = self.edit.preview_locked;
        if ui.checkbox(&mut locked, "プレビューをロック(L)").clicked() {
            self.set_preview_locked(locked);
            ui.close();
        }
        ui.menu_button("プレビュースケーリング(S)", |ui| {
            self.scaling_menu(ui)
        });
        if let Some(m) = super::view::monitor_menu(ui, "全画面プロジェクター (プレビュー)")
        {
            self.open_fullscreen_projector(false, m);
        }
        if ui.button("ウィンドウプロジェクター (プレビュー)").clicked() {
            self.projectors.push((self.next_projector, false));
            self.next_projector += 1;
            ui.close();
        }
        if ui.button("スクリーンショット (プレビュー)").clicked() {
            let p = self.engine.save_screenshot(None);
            self.msg(format!("スクリーンショットが '{}' に保存されました", p.display()));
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
        let (bw, bh, ow, oh) = {
            let p = self.engine.shared.profile.lock();
            (p.base_width, p.base_height, p.output_width, p.output_height)
        };
        for (m, l) in [
            (PreviewScale::Window, "ウィンドウに合わせて拡大縮小".to_string()),
            (PreviewScale::Canvas, format!("基本(キャンバス) ({bw}x{bh})")),
            (
                PreviewScale::Output,
                format!("出力(スケーリング) ({ow}x{oh})"),
            ),
        ] {
            if ui.radio(self.edit.preview_scale == m, l).clicked() {
                self.edit.preview_scale = m;
                self.edit.preview_pan = egui::Vec2::ZERO;
                let mut c = self.engine.shared.collection.lock();
                c.extra
                    .insert("scaling_enabled".into(), (m != PreviewScale::Window).into());
                c.extra.insert(
                    "scaling_level".into(),
                    (if m == PreviewScale::Output { 1 } else { 0 }).into(),
                );
                drop(c);
                self.dirty = true;
                ui.close();
            }
        }
    }

    /// Edit > Transform (also the source context menu's "変換").
    pub(super) fn transform_menu(&mut self, ui: &mut egui::Ui) {
        if ui.button("変換の編集(E)...").clicked() {
            self.transform_edit = self.selected_item;
            ui.close();
        }
        if ui.button("変換をコピー").clicked() {
            self.edit.copied_transform = self.selected().map(|(_, i)| i);
            ui.close();
        }
        if ui
            .add_enabled(
                self.edit.copied_transform.is_some(),
                egui::Button::new("変換を貼り付け"),
            )
            .clicked()
        {
            if let Some(t) = self.edit.copied_transform.clone() {
                self.edit_item(move |it, _, _| copy_transform_fields(it, &t));
            }
            ui.close();
        }
        if ui.button("変換をリセット(R)").clicked() {
            self.edit_item(|it, _, _| {
                it.pos = Vec2::ZERO;
                it.scale = Vec2::ONE;
                it.rot = 0.0;
                it.crop = Crop::default();
                it.bounds_type = BoundsType::None;
                it.align = Align::TOP_LEFT;
                it.crop_to_bounds = false;
            });
            ui.close();
        }
        ui.separator();
        for (l, d) in [
            ("時計回りに 90 度回転", 90.0f32),
            ("反時計回りに 90 度回転", 270.0),
            ("180 度回転", 180.0),
        ] {
            if ui.button(l).clicked() {
                self.edit_item(move |it, _, size| {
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
        if ui.button("水平反転(H)").clicked() {
            self.edit_item(|it, _, _| it.scale.x = -it.scale.x);
            ui.close();
        }
        if ui.button("垂直反転(V)").clicked() {
            self.edit_item(|it, _, _| it.scale.y = -it.scale.y);
            ui.close();
        }
        ui.separator();
        if ui.button("画面に合わせる(F)").clicked() {
            self.edit_item(|it, canvas, _| {
                it.bounds_type = BoundsType::ScaleInner;
                it.bounds_align = Align(Align::CENTER);
                it.bounds = canvas;
                it.pos = Vec2::ZERO;
                it.align = Align::TOP_LEFT;
                it.rot = 0.0;
            });
            ui.close();
        }
        if ui.button("画面に引き延ばして置く(S)").clicked() {
            self.edit_item(|it, canvas, _| {
                it.bounds_type = BoundsType::Stretch;
                it.bounds_align = Align(Align::CENTER);
                it.bounds = canvas;
                it.pos = Vec2::ZERO;
                it.align = Align::TOP_LEFT;
                it.rot = 0.0;
            });
            ui.close();
        }
        if ui.button("画面中央に置く(C)").clicked() {
            self.edit_item(|it, canvas, size| Self::center(it, canvas, size, true, true));
            ui.close();
        }
        if ui.button("垂直方向に中央揃え").clicked() {
            self.edit_item(|it, canvas, size| Self::center(it, canvas, size, false, true));
            ui.close();
        }
        if ui.button("水平方向に中央揃え").clicked() {
            self.edit_item(|it, canvas, size| Self::center(it, canvas, size, true, false));
            ui.close();
        }
    }

    pub(super) fn order_menu(&mut self, ui: &mut egui::Ui) {
        let Some(id) = self.selected_item else { return };
        for (l, how, key) in [
            ("上へ移動", 0u8, "Ctrl+Up"),
            ("下へ移動", 1, "Ctrl+Down"),
            ("最上部に移動(T)", 2, "Ctrl+Home"),
            ("最下部に移動(B)", 3, "Ctrl+End"),
        ] {
            if ui.add(egui::Button::new(l).shortcut_text(key)).clicked() {
                self.with_coll(|c| {
                    let cur = c.current_scene.clone();
                    order_item(c, &cur, id, how);
                });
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
                                let cur = s.monitoring_type;
                                let labels = [
                                    "モニターオフ",
                                    "モニターのみ (出力はミュート)",
                                    "モニターと出力",
                                ];
                                egui::ComboBox::from_id_salt(("mon", &s.name))
                                    .selected_text(labels[cur.clamp(0, 2) as usize])
                                    .show_ui(ui, |ui| {
                                        for (i, l) in labels.iter().enumerate() {
                                            if ui.selectable_label(cur == i as i64, *l).clicked() {
                                                changes.push((
                                                    s.name.clone(),
                                                    "monitoring_type",
                                                    (i as i64).into(),
                                                ));
                                            }
                                        }
                                    });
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
        assert_eq!(describe(&before, &after), "'Col' の追加");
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
