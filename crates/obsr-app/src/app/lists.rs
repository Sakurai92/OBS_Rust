//! The scenes and sources lists (SceneTree, SourceTree) with their toolbars
//! and context menus.

use super::outputs::Act;
use super::{edit, icons, menus, view, App};
use eframe::egui::{self, Color32, Key as K, Rect, Sense, Stroke};
use obsr_core::editing::Key;
use obsr_core::locale::{module, tr, trf};
use obsr_core::scene::{BlendType, ScaleFilter};
use obsr_core::{SceneCollection, SceneItem, SourceKind};
use serde_json::{json, Value};

/// setStyleSheet of AddBackgroundColorMenu (rgba, 33 %)
const PRESETS: [u32; 8] = [0xff4444, 0xffff44, 0x44ff44, 0x44ffff, 0x4444ff, 0xff44ff, 0x444444, 0xffffff];

pub const TRANSITIONS: [(&str, &str); 7] = [
    ("cut_transition", "CutTransition"),
    ("fade_transition", "FadeTransition"),
    ("swipe_transition", "SwipeTransition"),
    ("slide_transition", "SlideTransition"),
    ("obs_stinger_transition", "StingerTransition"),
    ("fade_to_color_transition", "FadeToColorTransition"),
    ("wipe_transition", "LumaWipeTransition"),
];

#[derive(Default)]
pub struct Lists {
    /// inline rename: scene/source name being edited, text, focus given
    pub rename: Option<(String, String, bool)>,
    /// row clicked last (Shift selects from here)
    anchor: Option<Key>,
    dragging: bool,
    drag_scene: Option<String>,
    copied_transition: Option<Value>,
}

/// One line of the sources list.
#[derive(Clone, Debug)]
struct Row {
    key: Key,
    name: String,
    id: String,
    visible: bool,
    locked: bool,
    group: bool,
    child: bool,
    collapsed: bool,
    color: Option<Color32>,
    /// top item of a group
    top: Option<i64>,
}

fn item_priv<'a>(it: &'a SceneItem, k: &str) -> Option<&'a Value> {
    it.extra.get("private_settings")?.get(k)
}

pub fn priv_mut(extra: &mut serde_json::Map<String, Value>) -> &mut serde_json::Map<String, Value> {
    let v = extra.entry("private_settings").or_insert_with(|| json!({}));
    if !v.is_object() {
        *v = json!({});
    }
    v.as_object_mut().unwrap()
}

/// "#AARRGGBB" / "#RRGGBB" as Qt writes colors.
fn qcolor(h: &str) -> Option<Color32> {
    let h = h.strip_prefix('#')?;
    let v = u32::from_str_radix(h, 16).ok()?;
    let a = if h.len() == 8 { (v >> 24) as u8 } else { 255 };
    Some(Color32::from_rgba_unmultiplied((v >> 16) as u8, (v >> 8) as u8, v as u8, a))
}

fn preset(i: usize) -> Color32 {
    let v = PRESETS[i];
    Color32::from_rgba_unmultiplied((v >> 16) as u8, (v >> 8) as u8, v as u8, 84)
}

fn rows(c: &SceneCollection, scene: &str) -> Vec<Row> {
    let row = |it: &SceneItem, from: &str, child: bool| {
        let s = c.source(&it.source);
        let group = s.is_some_and(|s| s.kind == SourceKind::Group);
        let color = match item_priv(it, "color-preset").and_then(|v| v.as_i64()).unwrap_or(0) {
            1 => item_priv(it, "color").and_then(|v| v.as_str()).and_then(qcolor),
            n @ 2..=9 => Some(preset(n as usize - 2)),
            _ => None,
        };
        Row {
            key: (from.to_string(), it.id),
            name: it.source.clone(),
            id: s.map(|s| s.id.clone()).unwrap_or_default(),
            visible: it.visible,
            locked: it.locked,
            group,
            child,
            collapsed: item_priv(it, "collapsed").and_then(|v| v.as_bool()).unwrap_or(false),
            color,
            top: group.then(|| c.scene(&it.source)?.items.last().map(|i| i.id)).flatten(),
        }
    };
    let mut out = Vec::new();
    for it in c.scene(scene).map(|s| s.items.as_slice()).unwrap_or_default().iter().rev() {
        let r = row(it, scene, false);
        let open = r.group && !r.collapsed;
        out.push(r);
        if open {
            for ch in c.scene(&it.source).map(|s| s.items.as_slice()).unwrap_or_default().iter().rev() {
                out.push(row(ch, &it.source, true));
            }
        }
    }
    out
}

/// SourceTree::dropEvent: where a drop goes. `row` is the row under the
/// pointer (None = below the list), `above` its upper edge.
/// Gives (scene or group, item to put them above).
fn drop_target(rows: &[Row], scene: &str, moving: &[Key], row: Option<usize>, above: bool) -> Option<(String, Option<i64>)> {
    let groups = rows.iter().any(|r| r.group && moving.contains(&r.key));
    let mut r = row.unwrap_or(rows.len());
    let mut dest = None;
    if let Some(d) = row.and_then(|i| rows.get(i)) {
        if d.group && !above {
            dest = Some(d.name.clone());
        } else if d.child {
            dest = Some(d.key.0.clone());
        }
        if !above {
            r += 1;
        }
        if groups && rows.get(r).filter(|b| b.child).map(|b| &b.key.0) != dest.as_ref() {
            dest = None;
        }
        if groups && dest.is_some() {
            return None;
        }
        if d.group && d.collapsed && dest.is_some() {
            return Some((d.name.clone(), d.top.filter(|t| !moving.contains(&(d.name.clone(), *t)))));
        }
    }
    let rest = rows.get(r..).unwrap_or_default().iter().filter(|x| !moving.contains(&x.key));
    let below = match &dest {
        Some(g) => rest.take_while(|x| x.child).find(|x| x.key.0 == *g).map(|x| x.key.1),
        None => rest.into_iter().find(|x| x.key.0 == scene).map(|x| x.key.1),
    };
    Some((dest.unwrap_or_else(|| scene.to_string()), below))
}

/// An inline name editor; Some(text) once done, Some(None) when cancelled.
fn name_edit(ui: &mut egui::Ui, rect: Rect, text: &mut String, focused: &mut bool) -> Option<bool> {
    let r = ui.put(rect, egui::TextEdit::singleline(text).margin(egui::Margin::symmetric(4, 0)));
    if !*focused {
        *focused = true;
        r.request_focus();
        // selectAll
        if let Some(mut st) = egui::TextEdit::load_state(ui.ctx(), r.id) {
            let all = egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(text.chars().count()));
            st.cursor.set_char_range(Some(all));
            st.store(ui.ctx(), r.id);
        }
    }
    if ui.input(|i| i.key_pressed(K::Escape)) {
        return Some(false);
    }
    r.lost_focus().then_some(true)
}

/// NameDialog: Some(true) = OK, Some(false) = cancelled.
pub fn name_dialog(ctx: &egui::Context, title: &str, text: &str, name: &mut String) -> Option<bool> {
    let mut done = None;
    egui::Modal::new(egui::Id::unique("name_dialog")).show(ctx, |ui| {
        ui.set_width(400.0);
        ui.strong(title);
        ui.label(text);
        let r = ui.add(egui::TextEdit::singleline(name).desired_width(f32::INFINITY).char_limit(170));
        if !r.has_focus() && !r.lost_focus() {
            r.request_focus();
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
            if ui.button(tr("Cancel")).clicked() || ui.input(|i| i.key_pressed(K::Escape)) {
                done = Some(false);
            }
            if ui.button(tr("OK")).clicked() || ui.input(|i| i.key_pressed(K::Enter)) {
                done = Some(true);
            }
        });
    });
    done
}

/// Background of a list row.
fn row_bg(ui: &egui::Ui, r: &egui::Response, on: bool) {
    let v = ui.visuals();
    if on {
        ui.painter().rect(r.rect, 4.0, v.selection.bg_fill, v.selection.stroke, egui::StrokeKind::Inside);
    } else if r.hovered() {
        ui.painter().rect(r.rect, 4.0, v.widgets.hovered.weak_bg_fill, v.widgets.hovered.bg_stroke, egui::StrokeKind::Inside);
    }
}

fn row_height(ui: &egui::Ui) -> f32 {
    ui.text_style_height(&egui::TextStyle::Body).max(16.0) + 6.0
}

fn shortcut(l: &str, key: &str) -> egui::Button<'static> {
    egui::Button::new(l.to_string()).shortcut_text(key.to_string())
}

/// Projector submenu: a monitor, or None for a window.
fn projector_menu(ui: &mut egui::Ui, title: &str) -> Option<Option<view::MonRect>> {
    let mut out = None;
    ui.menu_button(title, |ui| {
        for (l, r) in view::monitors(ui.ctx().pixels_per_point()) {
            if ui.button(l).clicked() {
                out = Some(Some(r));
                ui.close();
            }
        }
        ui.separator();
        if ui.button(tr("Projector.Window")).clicked() {
            out = Some(None);
            ui.close();
        }
    });
    out
}

impl App {
    /// GetCurrentSceneItem: the item selected last.
    pub(super) fn prim(&self) -> Option<Key> {
        let c = self.engine.shared.collection.lock();
        self.sel.iter().rev().find(|k| c.scene(&k.0).is_some_and(|s| s.items.iter().any(|i| i.id == k.1))).cloned()
    }

    pub(super) fn select_id(&mut self, id: Option<i64>) {
        let scene = self.engine.shared.collection.lock().current_scene.clone();
        self.sel = id.map(|i| (scene, i)).into_iter().collect();
    }

    pub(super) fn toggle_select(&mut self, k: Key) {
        if self.sel.contains(&k) {
            self.sel.retain(|x| *x != k);
        } else {
            self.sel.push(k);
        }
    }

    pub(super) fn item(&self, k: &Key) -> Option<SceneItem> {
        self.engine.shared.collection.lock().scene(&k.0)?.items.iter().find(|i| i.id == k.1).cloned()
    }

    pub(super) fn with_item<R>(&mut self, k: &Key, f: impl FnOnce(&mut SceneItem) -> R) -> Option<R> {
        self.with_coll(|c| c.scene_mut(&k.0)?.item_mut(k.1).map(f))
    }

    pub(super) fn selected_source_name(&self) -> Option<String> {
        self.item(&self.prim()?).map(|i| i.source)
    }

    fn name_taken(&mut self, n: &str) -> bool {
        let c = self.engine.shared.collection.lock();
        let taken = c.source(n).is_some() || c.global_audio.iter().any(|g| g.1.name == n);
        drop(c);
        if taken {
            self.info(tr("NameExists.Title"), tr("NameExists.Text"));
        }
        taken
    }

    /// SceneNameEdited / SourceTreeItem::ExitEditMode
    fn finish_rename(&mut self, ok: bool) {
        let Some((old, new, _)) = self.lists.rename.take() else { return };
        let new = new.trim();
        if !ok || new == old {
            return;
        }
        if new.is_empty() {
            self.info(tr("NoNameEntered.Title"), tr("NoNameEntered.Text"));
        } else if !self.name_taken(new) {
            let new = new.to_string();
            self.with_coll(|c| c.rename_source(&old, &new));
            for k in &mut self.sel {
                if k.0 == old {
                    k.0 = new.clone();
                }
            }
        }
    }

    // ---------------------------------------------------------- scenes

    pub(super) fn show_scene(&mut self, name: &str) {
        self.with_coll(|c| c.current_scene = name.to_string());
        if !self.studio() {
            self.engine.transition_to(name);
        }
        self.sel.clear();
    }

    pub(super) fn scenes_dock(&mut self, ui: &mut egui::Ui) {
        let (order, current) = {
            let c = self.engine.shared.collection.lock();
            (c.scene_order.clone(), c.current_scene.clone())
        };
        let bar = if self.view.listbox_toolbars { super::view::toolbar_height(ui) } else { 0.0 };
        let h = (ui.available_height() - bar).max(20.0);
        let grid = self.view.scene_grid;
        egui::ScrollArea::vertical().id_salt("scenes").max_height(h).min_scrolled_height(h).auto_shrink(false).show(ui, |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
            let w = ui.available_width();
            let (cols, rh) = if grid { (((w / 154.0) as usize).max(1), row_height(ui) + 6.0) } else { (1, row_height(ui)) };
            let mut rects = Vec::new();
            for line in order.chunks(cols) {
                ui.horizontal(|ui| {
                    for name in line {
                        let (rect, r) = ui.allocate_exact_size(egui::vec2(w / cols as f32, rh), Sense::click_and_drag());
                        rects.push(rect);
                        r.widget_info(|| egui::WidgetInfo::selected(egui::Role::ListItem, true, *name == current, name));
                        row_bg(ui, &r, *name == current);
                        let inner = rect.shrink2(egui::vec2(6.0, 0.0));
                        if let Some((_, t, f)) = self.lists.rename.as_mut().filter(|x| x.0 == *name) {
                            if let Some(ok) = name_edit(ui, inner, t, f) {
                                self.finish_rename(ok);
                            }
                            continue;
                        }
                        let p = ui.painter().with_clip_rect(inner.intersect(ui.clip_rect()));
                        let (at, al) = if grid { (inner.center(), egui::Align2::CENTER_CENTER) } else { (inner.left_center(), egui::Align2::LEFT_CENTER) };
                        p.text(at, al, name, egui::TextStyle::Body.resolve(ui.style()), ui.visuals().text_color());
                        if (r.clicked() || r.secondary_clicked()) && *name != current {
                            self.show_scene(name);
                        }
                        if r.double_clicked() && self.studio() && self.general.transition_on_double_click {
                            self.engine.transition_to(name);
                        }
                        if r.drag_started() {
                            self.lists.drag_scene = Some(name.clone());
                        }
                        r.context_menu(|ui| self.scene_menu(ui, Some(name)));
                    }
                });
            }
            self.scene_drop(ui, &order, &rects, grid);
            let rest = ui.available_size().max(egui::vec2(1.0, 1.0));
            let (_, r) = ui.allocate_exact_size(rest, Sense::click());
            r.context_menu(|ui| self.scene_menu(ui, None));
        });
        if !self.view.listbox_toolbars {
            return;
        }
        ui.separator();
        ui.horizontal(|ui| {
            if icons::button(ui, "plus", tr("AddScene")).clicked() {
                self.add_scene_dialog();
            }
            if icons::button(ui, "trash", tr("RemoveScene")).clicked() {
                self.remove_scene(&current);
            }
            if icons::button(ui, "filter", tr("SceneFilters")).clicked() {
                self.filters_for = Some((current.clone(), 0));
            }
            ui.separator();
            if icons::button(ui, "up", tr("MoveSceneUp")).clicked() {
                self.with_coll(|c| super::move_in(&mut c.scene_order, &current, -1));
            }
            if icons::button(ui, "down", tr("MoveSceneDown")).clicked() {
                self.with_coll(|c| super::move_in(&mut c.scene_order, &current, 1));
            }
        });
    }

    fn scene_drop(&mut self, ui: &egui::Ui, order: &[String], rects: &[Rect], grid: bool) {
        let Some(name) = self.lists.drag_scene.clone() else { return };
        let Some(p) = ui.input(|i| i.pointer.latest_pos()) else { return };
        let at = rects
            .iter()
            .position(|r| if grid { p.y < r.max.y && p.x < r.center().x } else { p.y < r.center().y })
            .unwrap_or(rects.len());
        let v = ui.visuals().text_color();
        let s = Stroke::new(2.0, v);
        match (rects.get(at), rects.last()) {
            (Some(r), _) if grid => ui.painter().vline(r.min.x, r.y_range(), s),
            (Some(r), _) => ui.painter().hline(r.x_range(), r.min.y, s),
            (None, Some(r)) if grid => ui.painter().vline(r.max.x, r.y_range(), s),
            (None, Some(r)) => ui.painter().hline(r.x_range(), r.max.y, s),
            _ => return,
        };
        if ui.input(|i| i.pointer.any_released() || !i.pointer.any_down()) {
            self.lists.drag_scene = None;
            if let Some(from) = order.iter().position(|n| *n == name) {
                self.with_coll(|c| {
                    let n = c.scene_order.remove(from);
                    let to = if at > from { at - 1 } else { at };
                    c.scene_order.insert(to.min(c.scene_order.len()), n);
                });
            }
        }
    }

    pub(super) fn add_scene_dialog(&mut self) {
        let n = {
            let c = self.engine.shared.collection.lock();
            (1..).map(|i| trf("Basic.Main.DefaultSceneName.Text", &[&i])).find(|n| c.source(n).is_none())
        };
        self.new_scene = n;
    }

    /// The "add scene" name dialog (NameDialog::AskForName).
    pub(super) fn new_scene_window(&mut self, ctx: &egui::Context) {
        let Some(mut name) = self.new_scene.take() else { return };
        let done = name_dialog(ctx, tr("Basic.Main.AddSceneDlg.Title"), tr("Basic.Main.AddSceneDlg.Text"), &mut name);
        match done {
            None => self.new_scene = Some(name),
            Some(false) => {}
            Some(true) => {
                let n = name.trim().to_string();
                if n.is_empty() {
                    self.info(tr("NoNameEntered.Title"), tr("NoNameEntered.Text"));
                    self.new_scene = Some(name);
                } else if self.name_taken(&n) {
                    self.new_scene = Some(name);
                } else {
                    self.with_coll(|c| c.add_scene(&n));
                    self.show_scene(&n);
                }
            }
        }
    }

    /// VolumeControl::renameSource
    pub(super) fn mixer_rename_window(&mut self, ctx: &egui::Context) {
        let Some((old, mut new)) = self.mixer_rename.take() else { return };
        match name_dialog(ctx, tr("Basic.Main.MixerRename.Title"), tr("Basic.Main.MixerRename.Text"), &mut new) {
            None => self.mixer_rename = Some((old, new)),
            Some(ok) => {
                self.lists.rename = Some((old, new, true));
                self.finish_rename(ok);
            }
        }
    }

    pub(super) fn remove_scene(&mut self, name: &str) {
        if self.engine.shared.collection.lock().scene_order.len() <= 1 {
            self.info(tr("FinalScene.Title"), tr("FinalScene.Text"));
            return;
        }
        let text = trf("ConfirmRemove.Text", &[&name]);
        let b = vec![(tr("Yes"), Act::RemoveScene(name.to_string())), (tr("No"), Act::None)];
        self.ask(tr("ConfirmRemove.Title"), &text, b);
    }

    pub(super) fn remove_scene_now(&mut self, name: &str) {
        let next = self.with_coll(|c| {
            c.remove_scene(name);
            let first = c.scene_order.first().cloned().unwrap_or_default();
            if c.current_scene == name {
                c.current_scene = first.clone();
            }
            if c.current_program_scene == name { Some(c.current_scene.clone()) } else { None }
        });
        self.sel.clear();
        if let Some(n) = next {
            self.engine.transition_to(&n);
        }
    }

    fn duplicate_scene(&mut self, name: &str) {
        let n = self.unique_name(name);
        self.with_coll(|c| {
            c.add_scene(&n);
            let items = c.scene(name).map(|s| (s.items.clone(), s.next_id));
            let settings = c.source(name).map(|s| (s.filters.clone(), s.extra.clone()));
            if let (Some((i, id)), Some(sc)) = (items, c.scene_mut(&n)) {
                (sc.items, sc.next_id) = (i, id);
            }
            if let (Some((f, e)), Some(dst)) = (settings, c.source_mut(&n)) {
                (dst.filters, dst.extra) = (f, e);
            }
        });
        self.show_scene(&n);
        self.lists.rename = Some((n.clone(), n, false));
    }

    /// on_scenes_customContextMenuRequested
    fn scene_menu(&mut self, ui: &mut egui::Ui, name: Option<&String>) {
        if ui.button(format!("{}...", tr("AddScene"))).clicked() {
            self.add_scene_dialog();
            ui.close();
        }
        ui.separator();
        if let Some(name) = name {
            if ui.button(tr("Duplicate")).clicked() {
                self.duplicate_scene(name);
                ui.close();
            }
            let has = self.engine.shared.collection.lock().source(name).is_some_and(|s| !s.filters.is_empty());
            if ui.add_enabled(has, egui::Button::new(tr("Copy.Filters"))).clicked() {
                self.edit.copied_filters = Some(name.clone());
                ui.close();
            }
            if ui.add_enabled(self.edit.copied_filters.is_some(), egui::Button::new(tr("Paste.Filters"))).clicked() {
                self.paste_filters_to(name);
                ui.close();
            }
            ui.separator();
            if ui.add(shortcut(tr("Rename"), "F2")).clicked() {
                self.lists.rename = Some((name.clone(), name.clone(), false));
                ui.close();
            }
            if ui.add(shortcut(tr("Remove"), "Del")).clicked() {
                self.remove_scene(name);
                ui.close();
            }
            ui.separator();
            ui.menu_button(tr("Basic.MainMenu.Edit.Order"), |ui| {
                for (l, d) in [
                    (tr("Basic.MainMenu.Edit.Order.MoveUp"), -1),
                    (tr("Basic.MainMenu.Edit.Order.MoveDown"), 1),
                    (tr("Basic.MainMenu.Edit.Order.MoveToTop"), -10000),
                    (tr("Basic.MainMenu.Edit.Order.MoveToBottom"), 10000),
                ] {
                    if d == -10000 {
                        ui.separator();
                    }
                    if ui.button(l).clicked() {
                        self.with_coll(|c| super::move_in(&mut c.scene_order, name, d));
                        ui.close();
                    }
                }
            });
            ui.separator();
            match projector_menu(ui, tr("Projector.Open.Scene")) {
                Some(Some(m)) => self.open_source_projector_fullscreen(name, m),
                Some(None) => drop(self.open_source_projector(name)),
                None => {}
            }
            ui.separator();
            if ui.button(tr("Screenshot.Scene")).clicked() {
                self.screenshot(Some(name.clone()));
                ui.close();
            }
            ui.separator();
            if ui.button(tr("Filters")).clicked() {
                self.filters_for = Some((name.clone(), 0));
                ui.close();
            }
            ui.separator();
            self.scene_transition_menu(ui, name);
            let mut mv = {
                let c = self.engine.shared.collection.lock();
                let p = c.source(name).and_then(|s| s.extra.get("private_settings")?.get("show_in_multiview")?.as_bool());
                p.unwrap_or(true)
            };
            if ui.checkbox(&mut mv, tr("ShowInMultiview")).changed() {
                self.scene_priv(name, "show_in_multiview", mv.into());
                ui.close();
            }
            ui.separator();
        }
        let grid = self.view.scene_grid;
        if ui.button(tr(if grid { "Basic.Main.ListMode" } else { "Basic.Main.GridMode" })).clicked() {
            self.view.scene_grid = !grid;
            self.view.save();
            ui.close();
        }
    }

    pub(super) fn screenshot(&mut self, source: Option<String>) {
        let p = self.engine.save_screenshot(source);
        self.msg(trf("Basic.StatusBar.ScreenshotSavedTo", &[&p.display()]));
    }

    fn scene_priv(&mut self, scene: &str, k: &str, v: Value) {
        self.with_coll(|c| {
            if let Some(s) = c.source_mut(scene) {
                priv_mut(&mut s.extra).insert(k.into(), v);
            }
        });
    }

    /// CreatePerSceneTransitionMenu
    fn scene_transition_menu(&mut self, ui: &mut egui::Ui, name: &str) {
        let (cur, mut dur, list) = {
            let c = self.engine.shared.collection.lock();
            let p = c.source(name).and_then(|s| s.extra.get("private_settings")).cloned().unwrap_or_default();
            let mut l = vec!["Fade".to_string(), "Cut".to_string()];
            l.extend(c.transitions.iter().map(|t| t.name.clone()).filter(|n| n != "Fade" && n != "Cut"));
            (p["transition"].as_str().unwrap_or("").to_string(), p["transition_duration"].as_i64().unwrap_or(300), l)
        };
        ui.menu_button(tr("TransitionOverride"), |ui| {
            if ui.radio(cur.is_empty(), tr("None")).clicked() {
                self.scene_priv(name, "transition", "".into());
                ui.close();
            }
            for t in list {
                if ui.radio(cur == t, transition_label(&t)).clicked() {
                    self.scene_priv(name, "transition", t.into());
                    ui.close();
                }
            }
            ui.separator();
            if ui.add(egui::DragValue::new(&mut dur).range(50..=20000).suffix(" ms")).changed() {
                self.scene_priv(name, "transition_duration", dur.into());
            }
        });
    }

    // ---------------------------------------------------------- sources

    pub(super) fn sources_dock(&mut self, ui: &mut egui::Ui) {
        let (rows, scene) = {
            let c = self.engine.shared.collection.lock();
            (rows(&c, &c.current_scene), c.current_scene.clone())
        };
        let bar = if self.view.listbox_toolbars { super::view::toolbar_height(ui) } else { 0.0 };
        let h = (ui.available_height() - bar).max(20.0);
        egui::ScrollArea::vertical().id_salt("sources").max_height(h).min_scrolled_height(h).auto_shrink(false).show(ui, |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
            let mut rects = Vec::new();
            for r in &rows {
                rects.push(self.source_row(ui, r, &rows));
            }
            if self.lists.dragging {
                self.source_drop(ui, &rows, &rects, &scene);
            }
            let rest = ui.available_size().max(egui::vec2(1.0, 1.0));
            let (rect, r) = ui.allocate_exact_size(rest, Sense::click());
            if rows.is_empty() {
                // SourceTree::paintEvent
                let col = ui.visuals().text_color();
                let g = ui.painter().layout(super::outputs::plain(tr("NoSources.Label")), egui::TextStyle::Body.resolve(ui.style()), col, rect.width());
                let total = 48.0 + g.size().y + 8.0;
                let top = rect.center().y - total / 2.0;
                let ic = Rect::from_min_size(egui::pos2(rect.center().x - 24.0, top), egui::Vec2::splat(48.0));
                icons::image(ui.ctx(), "no_sources", 48.0).paint_at(ui, ic);
                let n = g.rows.len();
                for (i, line) in super::outputs::plain(tr("NoSources.Label")).lines().enumerate() {
                    let y = top + 56.0 + (i as f32 + 0.5) * g.size().y / n.max(1) as f32;
                    ui.painter().text(egui::pos2(rect.center().x, y), egui::Align2::CENTER_CENTER, line, egui::TextStyle::Body.resolve(ui.style()), col);
                }
            }
            if r.clicked() || r.secondary_clicked() {
                self.sel.clear();
            }
            r.context_menu(|ui| self.source_menu(ui, false));
        });
        if !self.view.listbox_toolbars {
            return;
        }
        ui.separator();
        ui.horizontal(|ui| {
            if icons::button(ui, "plus", tr("AddSource")).clicked() {
                self.open_source_select();
            }
            let any = self.prim().is_some();
            ui.add_enabled_ui(any, |ui| {
                if icons::button(ui, "trash", tr("RemoveSource")).clicked() {
                    self.ask_remove_items();
                }
                if icons::button(ui, "cogs", tr("SourceProperties")).clicked() {
                    self.selected_props();
                }
            });
            ui.separator();
            ui.add_enabled_ui(any, |ui| {
                if icons::button(ui, "up", tr("MoveSourceUp")).clicked() {
                    self.order_selected(0);
                }
                if icons::button(ui, "down", tr("MoveSourceDown")).clicked() {
                    self.order_selected(1);
                }
            });
        });
    }

    fn selected_props(&mut self) {
        if let Some(n) = self.selected_source_name() {
            let c = self.engine.shared.collection.lock();
            let plain = c.source(&n).is_some_and(|s| !matches!(s.kind, SourceKind::Scene | SourceKind::Group));
            drop(c);
            if plain {
                self.open_props(&n);
            }
        }
    }

    fn set_collapsed(&mut self, k: &Key, v: bool) {
        self.with_item(k, |i| priv_mut(&mut i.extra).insert("collapsed".into(), v.into()));
    }

    fn source_row(&mut self, ui: &mut egui::Ui, row: &Row, rows: &[Row]) -> Rect {
        let on = self.sel.contains(&row.key);
        let (rect, r) = ui.allocate_exact_size(egui::vec2(ui.available_width(), row_height(ui)), Sense::click_and_drag());
        r.widget_info(|| egui::WidgetInfo::selected(egui::Role::ListItem, true, on, &row.name));
        if let Some(c) = row.color.filter(|_| !on) {
            ui.painter().rect_filled(rect, 4.0, c);
        }
        row_bg(ui, &r, on);
        let mut x = rect.min.x + 5.0 + if row.child { 16.0 } else { 0.0 };
        let cy = rect.center().y;
        let square = |x: f32| Rect::from_center_size(egui::pos2(x + 8.0, cy), egui::Vec2::splat(16.0));
        if row.group {
            let b = ui.interact(square(x), r.id.with("expand"), Sense::click());
            icons::image(ui.ctx(), if row.collapsed { "expand" } else { "collapse" }, 16.0).paint_at(ui, square(x).shrink(3.0));
            if b.clicked() {
                self.set_collapsed(&row.key, !row.collapsed);
            }
            x += 20.0;
        }
        if self.view.source_icons {
            icons::image(ui.ctx(), icons::source(&row.id), 16.0).paint_at(ui, square(x));
            x += 21.0;
        }
        // eye and lock at the right
        let lock = square(rect.max.x - 23.0);
        let eye = square(rect.max.x - 46.0);
        for (at, name, tip, k) in [
            (eye, if row.visible { "visible" } else { "invisible" }, "Basic.Main.Sources.Visibility", 0),
            (lock, if row.locked { "locked" } else { "unlocked" }, "Basic.Main.Sources.Lock", 1),
        ] {
            let b = ui.interact(at, r.id.with(tip), Sense::click()).on_hover_text(tr(tip));
            b.widget_info(|| egui::WidgetInfo::labeled(egui::Role::CheckBox, true, tr(tip)));
            icons::image(ui.ctx(), name, 16.0).paint_at(ui, at);
            if b.clicked() {
                self.with_item(&row.key, |i| if k == 0 { i.visible = !row.visible } else { i.locked = !row.locked });
            }
        }
        let inner = Rect::from_min_max(egui::pos2(x, rect.min.y), egui::pos2(eye.min.x - 4.0, rect.max.y));
        // one source can be in the list twice: edit it in the selected row
        if on && self.lists.rename.as_ref().is_some_and(|x| x.0 == row.name) {
            let (_, t, f) = self.lists.rename.as_mut().unwrap();
            if let Some(ok) = name_edit(ui, inner, t, f) {
                self.finish_rename(ok);
            }
            return rect;
        }
        let col = if row.visible { ui.visuals().text_color() } else { ui.visuals().weak_text_color() };
        let p = ui.painter().with_clip_rect(inner.intersect(ui.clip_rect()));
        p.text(inner.left_center(), egui::Align2::LEFT_CENTER, &row.name, egui::TextStyle::Body.resolve(ui.style()), col);
        let m = ui.input(|i| i.modifiers);
        if r.clicked() {
            let from = self.lists.anchor.as_ref().and_then(|a| rows.iter().position(|x| x.key == *a));
            if m.command {
                self.toggle_select(row.key.clone());
            } else if let (true, Some(a)) = (m.shift, from) {
                let b = rows.iter().position(|x| x.key == row.key).unwrap_or(a);
                self.sel = rows[a.min(b)..=a.max(b)].iter().map(|x| x.key.clone()).collect();
            } else {
                self.sel = vec![row.key.clone()];
            }
            if !m.shift {
                self.lists.anchor = Some(row.key.clone());
            }
        }
        if (r.secondary_clicked() || r.drag_started()) && !on {
            self.sel = vec![row.key.clone()];
            self.lists.anchor = Some(row.key.clone());
        }
        self.lists.dragging |= r.drag_started();
        if r.double_clicked() {
            if row.group {
                self.set_collapsed(&row.key, !row.collapsed);
            } else {
                self.selected_props();
            }
        }
        r.context_menu(|ui| self.source_menu(ui, false));
        rect
    }

    fn source_drop(&mut self, ui: &egui::Ui, rows: &[Row], rects: &[Rect], scene: &str) {
        let Some(p) = ui.input(|i| i.pointer.latest_pos()) else { return };
        let row = rects.iter().position(|r| p.y < r.max.y);
        let above = row.is_some_and(|i| p.y < rects[i].center().y);
        let s = Stroke::new(2.0, ui.visuals().text_color());
        if let Some(r) = row.map(|i| &rects[i]).or(rects.last()) {
            ui.painter().hline(r.x_range(), if above { r.min.y } else { r.max.y }, s);
        }
        if ui.input(|i| i.pointer.any_released() || !i.pointer.any_down()) {
            self.lists.dragging = false;
            let group = |k: &Key| rows.iter().any(|r| r.group && r.key == *k);
            let base_only = self.sel.iter().any(group);
            let moving: Vec<Key> =
                rows.iter().map(|r| r.key.clone()).filter(|k| self.sel.contains(k) && (!base_only || k.0 == scene)).collect();
            if let Some((dest, below)) = drop_target(rows, scene, &moving, row, above) {
                self.sel = self.with_coll(|c| c.move_items(scene, &moving, &dest, below));
            }
        }
    }

    /// CreateSourcePopupMenu, for the list or the preview.
    pub(super) fn source_menu(&mut self, ui: &mut egui::Ui, preview: bool) {
        let prim = self.prim();
        let it = prim.as_ref().and_then(|k| self.item(k));
        let src = it.as_ref().and_then(|i| self.engine.shared.collection.lock().source(&i.source).cloned());
        let has = it.is_some();
        let video = src.as_ref().is_some_and(|s| s.has_video());
        let audio = src.as_ref().is_some_and(|s| s.has_audio());
        if ui.button(tr("AddSource")).clicked() {
            self.open_source_select();
            ui.close();
        }
        ui.separator();
        if !preview && !has && ui.button(tr("Basic.Main.NewGroup")).clicked() {
            self.group_selected(&[]);
            ui.close();
        }
        if preview {
            let mut en = !self.edit.preview_disabled;
            if ui.add_enabled(!self.studio(), egui::Checkbox::new(&mut en, tr("Basic.Main.PreviewConextMenu.Enable"))).clicked() {
                self.edit.preview_disabled = !en;
                ui.close();
            }
            let mut l = self.edit.preview_locked;
            if ui.checkbox(&mut l, tr("Basic.MainMenu.Edit.LockPreview")).clicked() {
                self.set_preview_locked(l);
                ui.close();
            }
            ui.menu_button(tr("Basic.MainMenu.Edit.Scale"), |ui| self.scaling_menu(ui));
            ui.separator();
            match projector_menu(ui, tr("Projector.Open.Preview")) {
                Some(Some(m)) => self.open_fullscreen_projector(false, m),
                Some(None) => {
                    self.projectors.push((self.next_projector, false));
                    self.next_projector += 1;
                }
                None => {}
            }
        }
        if let Some(s) = src.as_ref().filter(|_| video) {
            match projector_menu(ui, tr("Projector.Open.Source")) {
                Some(Some(m)) => self.open_source_projector_fullscreen(&s.name, m),
                Some(None) => drop(self.open_source_projector(&s.name)),
                None => {}
            }
        }
        if preview || video {
            ui.separator();
        }
        if preview && ui.button(tr("Screenshot.Preview")).clicked() {
            let scene = self.engine.shared.collection.lock().current_scene.clone();
            self.screenshot(Some(scene));
            ui.close();
        }
        if let Some(s) = src.as_ref().filter(|_| video) {
            if ui.button(tr("Screenshot.Source")).clicked() {
                self.screenshot(Some(s.name.clone()));
                ui.close();
            }
        }
        if preview || video {
            ui.separator();
        }
        let (Some(key), Some(it), Some(src)) = (prim, it, src) else {
            self.paste_entries(ui);
            return;
        };
        if !preview {
            self.color_menu(ui, &it);
            if audio {
                let mut h = src.extra.get("private_settings").and_then(|p| p.get("mixer_hidden")?.as_bool()).unwrap_or(false);
                if ui.checkbox(&mut h, tr("HideMixer")).changed() {
                    self.mixer_set_priv(&src.name, "mixer_hidden", h);
                    ui.close();
                }
            }
            ui.separator();
        }
        if video {
            self.render_menus(ui, &key, &it, &src);
            ui.separator();
            let size = obsr_win::engine::source_size_of(&self.engine.shared, &src.name);
            let busy = super::OutputKind::ALL.iter().any(|k| self.engine.is_active(*k));
            if ui.add_enabled(size.0 >= 32 && size.1 >= 32 && !busy, egui::Button::new(tr("ResizeOutputSizeOfSource"))).clicked() {
                self.menu_confirm = Some(menus::Confirm::ResizeOutput(size.0, size.1));
                ui.close();
            }
            ui.separator();
        }
        ui.menu_button(tr("Basic.MainMenu.Edit.Order"), |ui| self.order_menu(ui));
        if video {
            ui.menu_button(tr("Basic.MainMenu.Edit.Transform"), |ui| self.transform_menu(ui));
        }
        ui.separator();
        let (base, groups) = self.selected_base();
        if base.len() > 1 {
            // MultipleBaseSelected: no groups and nothing inside one
            if groups.is_empty() && base.len() == self.sel.len() {
                if ui.button(tr("Basic.Main.GroupItems")).clicked() {
                    self.group_selected(&base);
                    ui.close();
                }
                ui.separator();
            }
        }
        if !groups.is_empty() && groups.len() == self.sel.len() {
            if ui.button(tr("Basic.Main.Ungroup")).clicked() {
                self.with_coll(|c| {
                    let s = c.current_scene.clone();
                    groups.iter().for_each(|g| {
                        c.ungroup(&s, *g);
                    });
                });
                self.sel.clear();
                ui.close();
            }
            ui.separator();
        }
        if ui.add(shortcut(tr("Copy"), "Ctrl+C")).clicked() {
            self.copy_items();
            ui.close();
        }
        self.paste_entries(ui);
        ui.separator();
        if video || audio {
            if ui.add_enabled(!src.filters.is_empty(), egui::Button::new(tr("Copy.Filters"))).clicked() {
                self.edit.copied_filters = Some(src.name.clone());
                ui.close();
            }
            if ui.add_enabled(self.edit.copied_filters.is_some(), egui::Button::new(tr("Paste.Filters"))).clicked() {
                self.paste_filters();
                ui.close();
            }
            ui.separator();
        }
        if ui.add(shortcut(tr("Remove"), "Del")).clicked() {
            self.ask_remove_items();
            ui.close();
        }
        if ui.add(shortcut(tr("Rename"), "F2")).clicked() {
            self.rename_selected();
            ui.close();
        }
        ui.separator();
        if src.id == "browser_source" && ui.button(tr("Interact")).clicked() {
            self.open_interact(&src.name);
            ui.close();
        }
        if ui.button(tr("Filters")).clicked() {
            self.filters_for = Some((src.name.clone(), 0));
            ui.close();
        }
        let conf = !matches!(src.kind, SourceKind::Scene | SourceKind::Group);
        if ui.add_enabled(conf, egui::Button::new(tr("Properties"))).clicked() {
            self.open_props(&src.name);
            ui.close();
        }
    }

    pub(super) fn rename_selected(&mut self) {
        if let Some(n) = self.selected_source_name() {
            self.sel = self.prim().into_iter().collect();
            self.lists.rename = Some((n.clone(), n, false));
        }
    }

    pub(super) fn paste_entries(&mut self, ui: &mut egui::Ui) {
        let can = !self.edit.copied.is_empty();
        if ui.add_enabled(can, shortcut(tr("PasteReference"), "Ctrl+V")).clicked() {
            self.paste_items(false);
            ui.close();
        }
        if ui.add_enabled(can, egui::Button::new(tr("PasteDuplicate"))).clicked() {
            self.paste_items(true);
            ui.close();
        }
    }

    /// Selected items of the scene itself: (not groups, groups)
    fn selected_base(&self) -> (Vec<i64>, Vec<i64>) {
        let c = self.engine.shared.collection.lock();
        let Some(s) = c.scene(&c.current_scene) else { return Default::default() };
        s.items
            .iter()
            .filter(|i| self.sel.contains(&(s.name.clone(), i.id)))
            .map(|i| (i.id, c.source(&i.source).is_some_and(|x| x.kind == SourceKind::Group)))
            .fold(Default::default(), |mut v: (Vec<i64>, Vec<i64>), (i, g)| {
                if g { v.1.push(i) } else { v.0.push(i) }
                v
            })
    }

    /// SourceTreeModel::GroupSelectedItems / AddGroup; the name is edited right away.
    fn group_selected(&mut self, ids: &[i64]) {
        let id = self.with_coll(|c| {
            let name = (1..).map(|i| trf("Basic.Main.Group", &[&i])).find(|n| c.source(n).is_none())?;
            let scene = c.current_scene.clone();
            if ids.is_empty() {
                c.sources.push(obsr_core::Source::new("group", &name));
                c.scenes.push(obsr_core::scene::Scene::new(&name));
                return c.scene_mut(&scene).map(|s| s.add(name).id);
            }
            c.group_items(&scene, ids, &name)
        });
        self.select_id(id);
        self.rename_selected();
    }

    /// AddBackgroundColorMenu / ColorChange: applies to all selected items.
    fn color_menu(&mut self, ui: &mut egui::Ui, it: &SceneItem) {
        let cur = item_priv(it, "color-preset").and_then(|v| v.as_i64()).unwrap_or(0);
        ui.menu_button(tr("ChangeBG"), |ui| {
            let mut pick: Option<(i64, String)> = None;
            if ui.radio(cur == 0, tr("Clear")).clicked() {
                pick = Some((0, String::new()));
                ui.close();
            }
            let mut c = item_priv(it, "color").and_then(|v| v.as_str()).and_then(qcolor).unwrap_or(Color32::from_rgba_unmultiplied(255, 0, 0, 85));
            ui.horizontal(|ui| {
                let _ = ui.radio(cur == 1, tr("CustomColor"));
                if ui.color_edit_button_srgba(&mut c).changed() {
                    let [r, g, b, a] = c.to_srgba_unmultiplied();
                    pick = Some((1, format!("#{a:02x}{r:02x}{g:02x}{b:02x}")));
                }
            });
            ui.separator();
            egui::Grid::new("presets").spacing([4.0, 4.0]).show(ui, |ui| {
                for i in 0..8 {
                    let s = Stroke::new(2.0, if cur == i as i64 + 2 { Color32::WHITE } else { Color32::TRANSPARENT });
                    if ui.add(egui::Button::new("").fill(preset(i)).stroke(s).min_size(egui::vec2(24.0, 24.0))).clicked() {
                        pick = Some((i as i64 + 2, String::new()));
                        ui.close();
                    }
                    if i == 3 {
                        ui.end_row();
                    }
                }
            });
            if let Some((p, hex)) = pick {
                for k in self.sel.clone() {
                    self.with_item(&k, |i| {
                        let o = priv_mut(&mut i.extra);
                        o.insert("color-preset".into(), p.into());
                        o.insert("color".into(), hex.clone().into());
                    });
                }
            }
        });
    }

    /// Scale filtering, blending, deinterlacing and show/hide transitions.
    fn render_menus(&mut self, ui: &mut egui::Ui, key: &Key, it: &SceneItem, src: &obsr_core::Source) {
        ui.menu_button(tr("ScaleFiltering"), |ui| {
            for (v, l) in [
                (ScaleFilter::Disable, "Disable"),
                (ScaleFilter::Point, "ScaleFiltering.Point"),
                (ScaleFilter::Bilinear, "ScaleFiltering.Bilinear"),
                (ScaleFilter::Bicubic, "ScaleFiltering.Bicubic"),
                (ScaleFilter::Lanczos, "ScaleFiltering.Lanczos"),
                (ScaleFilter::Area, "ScaleFiltering.Area"),
            ] {
                if ui.radio(it.scale_filter == v, tr(l)).clicked() {
                    self.with_item(key, |i| i.scale_filter = v);
                    ui.close();
                }
            }
        });
        ui.menu_button(tr("BlendingMode"), |ui| {
            for (v, l) in [
                (BlendType::Normal, "BlendingMode.Normal"),
                (BlendType::Additive, "BlendingMode.Additive"),
                (BlendType::Subtract, "BlendingMode.Subtract"),
                (BlendType::Screen, "BlendingMode.Screen"),
                (BlendType::Multiply, "BlendingMode.Multiply"),
                (BlendType::Lighten, "BlendingMode.Lighten"),
                (BlendType::Darken, "BlendingMode.Darken"),
            ] {
                if ui.radio(it.blend == v, tr(l)).clicked() {
                    self.with_item(key, |i| i.blend = v);
                    ui.close();
                }
            }
        });
        ui.menu_button(tr("BlendingMethod"), |ui| {
            let off = it.srgb_off();
            for (v, l) in [(false, "BlendingMethod.Default"), (true, "BlendingMethod.SrgbOff")] {
                if ui.radio(off == v, tr(l)).clicked() {
                    self.with_item(key, |i| i.set_srgb_off(v));
                    ui.close();
                }
            }
        });
        if src.id == "dshow_input" || src.id == "ffmpeg_source" {
            ui.menu_button(tr("Deinterlacing"), |ui| {
                let get = |k: &str| src.extra.get(k).and_then(|v| v.as_i64()).unwrap_or(0);
                let (mode, order) = (get("deinterlace_mode"), get("deinterlace_field_order"));
                let mut set = |k: &str, v: usize| {
                    self.with_coll(|c| c.source_mut(&src.name).map(|s| s.extra.insert(k.into(), v.into())));
                };
                for (v, l) in [
                    "Disable",
                    "Deinterlacing.Discard",
                    "Deinterlacing.Retro",
                    "Deinterlacing.Blend",
                    "Deinterlacing.Blend2x",
                    "Deinterlacing.Linear",
                    "Deinterlacing.Linear2x",
                    "Deinterlacing.Yadif",
                    "Deinterlacing.Yadif2x",
                ]
                .into_iter()
                .enumerate()
                {
                    if ui.radio(mode == v as i64, tr(l)).clicked() {
                        set("deinterlace_mode", v);
                        ui.close();
                    }
                }
                ui.separator();
                for (v, l) in ["Deinterlacing.TopFieldFirst", "Deinterlacing.BottomFieldFirst"].into_iter().enumerate() {
                    if ui.radio(order == v as i64, tr(l)).clicked() {
                        set("deinterlace_field_order", v);
                        ui.close();
                    }
                }
            });
        }
        for (k, l) in [("show_transition", "ShowTransition"), ("hide_transition", "HideTransition")] {
            ui.menu_button(tr(l), |ui| self.visibility_menu(ui, key, it, k));
        }
    }

    /// CreateVisibilityTransitionMenu
    fn visibility_menu(&mut self, ui: &mut egui::Ui, key: &Key, it: &SceneItem, k: &'static str) {
        let cur = it.extra.get(k).cloned().unwrap_or_default();
        let id = cur["id"].as_str().unwrap_or("").to_string();
        let general = self.engine.shared.collection.lock().transition_duration_ms as u64;
        let mut dur = cur["duration"].as_u64().filter(|d| *d > 0).unwrap_or(general);
        if ui.radio(id.is_empty(), tr("None")).clicked() {
            self.with_item(key, |i| i.extra.remove(k));
            ui.close();
        }
        for (t, l) in TRANSITIONS {
            let l = module("obs-transitions", l);
            if ui.radio(id == t, l).clicked() {
                if id != t {
                    let v = json!({"id": t, "name": format!("{} {}", it.source, l), "transition": {}, "duration": dur});
                    self.with_item(key, |i| i.extra.insert(k.into(), v));
                }
                if !matches!(t, "cut_transition" | "fade_transition") {
                    self.item_trans = Some((key.clone(), k));
                }
                ui.close();
            }
        }
        ui.separator();
        if ui.add_enabled(!id.is_empty(), egui::DragValue::new(&mut dur).range(50..=20000).suffix(" ms")).changed() {
            self.with_item(key, |i| {
                if let Some(o) = i.extra.get_mut(k).and_then(|v| v.as_object_mut()) {
                    o.insert("duration".into(), dur.into());
                }
            });
        }
        if !id.is_empty() && !matches!(id.as_str(), "cut_transition" | "fade_transition") {
            ui.separator();
            if ui.button(tr("Properties")).clicked() {
                self.item_trans = Some((key.clone(), k));
                ui.close();
            }
        }
        ui.separator();
        if ui.add_enabled(!id.is_empty(), egui::Button::new(tr("Copy"))).clicked() {
            self.lists.copied_transition = Some(cur);
            ui.close();
        }
        if ui.add_enabled(self.lists.copied_transition.is_some(), egui::Button::new(tr("Paste"))).clicked() {
            if let Some(v) = self.lists.copied_transition.clone() {
                for key in self.sel.clone() {
                    self.with_item(&key, |i| i.extra.insert(k.into(), v.clone()));
                }
            }
            ui.close();
        }
    }

    /// Properties of an item's show or hide transition.
    pub(super) fn item_transition_window(&mut self, ctx: &egui::Context) {
        let Some((key, k)) = self.item_trans.clone() else { return };
        let Some(t) = self.item(&key).and_then(|i| i.extra.get(k).cloned()) else {
            self.item_trans = None;
            return;
        };
        let old = t["transition"].as_object().cloned().unwrap_or_default();
        let mut s = old.clone();
        let mut open = true;
        egui::Window::new(trf("Basic.PropertiesWindow", &[&t["name"].as_str().unwrap_or("")]))
            .id(egui::Id::unique("item_transition"))
            .open(&mut open)
            .collapsible(false)
            .show(ctx, |ui| {
                ui.set_min_width(460.0);
                super::transition_ui::page(ui, t["id"].as_str().unwrap_or(""), &mut s);
            });
        if s != old {
            self.with_item(&key, |i| {
                if let Some(o) = i.extra.get_mut(k).and_then(|v| v.as_object_mut()) {
                    o.insert("transition".into(), Value::Object(s));
                }
            });
        }
        if !open {
            self.item_trans = None;
        }
    }

    /// Move the selected items in their scene or group.
    pub(super) fn order_selected(&mut self, how: u8) {
        // several items move one after the other, in the order that keeps them apart
        let nodes = {
            let c = self.engine.shared.collection.lock();
            obsr_core::editing::nodes(&c, &c.current_scene)
        };
        let mut keys: Vec<Key> = nodes.into_iter().map(|n| n.key).filter(|k| self.sel.contains(k)).collect();
        if how == 0 || how == 3 {
            keys.reverse();
        }
        self.with_coll(|c| keys.iter().for_each(|k| edit::order_item(c, &k.0, k.1, how)));
    }
}

/// Names of the two built-in transitions are stored in English.
pub fn transition_label(n: &str) -> &str {
    match n {
        "Fade" => module("obs-transitions", "FadeTransition"),
        "Cut" => module("obs-transitions", "CutTransition"),
        n => n,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(from: &str, id: i64, name: &str, group: bool) -> Row {
        Row {
            key: (from.into(), id),
            name: name.into(),
            id: String::new(),
            visible: true,
            locked: false,
            group,
            child: from != "s",
            collapsed: false,
            color: None,
            top: group.then_some(12),
        }
    }

    #[test]
    fn drops() {
        // a, group g (x, y), b
        let mut v = vec![r("s", 3, "a", false), r("s", 2, "g", true), r("g", 12, "x", false), r("g", 11, "y", false), r("s", 1, "b", false)];
        let a = [("s".to_string(), 3)];
        let to = |v: &[Row], m: &[Key], row, above| drop_target(v, "s", m, row, above);
        assert_eq!(to(&v, &a, Some(4), false), Some(("s".into(), None)));
        assert_eq!(to(&v, &a, Some(4), true), Some(("s".into(), Some(1))));
        assert_eq!(to(&v, &a, None, false), Some(("s".into(), None)));
        assert_eq!(to(&v, &a, Some(1), false), Some(("g".into(), Some(12))));
        assert_eq!(to(&v, &a, Some(2), false), Some(("g".into(), Some(11))));
        assert_eq!(to(&v, &a, Some(3), false), Some(("g".into(), None)));
        let x = [("g".to_string(), 12)];
        assert_eq!(to(&v, &x, Some(1), true), Some(("s".into(), Some(2))));
        // a group stays out of groups but may go right below one
        let g = [("s".to_string(), 2)];
        assert_eq!(to(&v, &g, Some(0), true), Some(("s".into(), Some(3))));
        v.push(r("s", 5, "h", true));
        v.push(r("h", 1, "z", false));
        assert_eq!(to(&v, &g, Some(5), false), None);
        assert_eq!(to(&v, &g, Some(6), false), Some(("s".into(), None)));
        v[1].collapsed = true;
        v.drain(2..4);
        assert_eq!(to(&v, &a, Some(1), false), Some(("g".into(), Some(12))));
        assert_eq!(qcolor("#55ff0000"), Some(Color32::from_rgba_unmultiplied(255, 0, 0, 0x55)));
    }
}
