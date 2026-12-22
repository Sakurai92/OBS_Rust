//! The main window's docks (OBSBasic_Docks): every dock can be moved, tabbed,
//! floated and resized around the preview; the arrangement is saved like
//! OBS' DockState.

use super::App;
use eframe::egui::{self, WidgetText};
use egui_dock::{DockArea, DockState, NodeIndex, Style, SurfaceIndex, TabViewer};
use obsr_core::locale::tr;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Tab {
    Preview,
    Scenes,
    Sources,
    Mixer,
    Transitions,
    Controls,
    Stats,
    /// custom browser dock, by uuid
    Browser(String),
}

/// The five docks of the View preferences, in their order.
pub const MAIN: [Tab; 5] = [Tab::Scenes, Tab::Sources, Tab::Mixer, Tab::Transitions, Tab::Controls];

pub type Layout = DockState<Tab>;

/// OBSBasic::on_resetDocks_triggered: scenes over sources at the side (full
/// height with `side`), mixer / transitions / controls along the bottom.
pub fn default_layout(side: bool) -> Layout {
    let mut d = DockState::new(vec![Tab::Preview]);
    let t = d.main_surface_mut();
    let (left, bottom) = if side {
        let [center, left] = t.split_left(NodeIndex::root(), 0.21, vec![Tab::Scenes]);
        let [_, bottom] = t.split_below(center, 0.72, vec![Tab::Mixer]);
        (left, bottom)
    } else {
        let [center, bottom] = t.split_below(NodeIndex::root(), 0.72, vec![Tab::Mixer]);
        let [_, left] = t.split_left(center, 0.21, vec![Tab::Scenes]);
        (left, bottom)
    };
    t.split_below(left, 0.5, vec![Tab::Sources]);
    let [_, tr] = t.split_right(bottom, 0.6, vec![Tab::Transitions]);
    t.split_right(tr, 0.47, vec![Tab::Controls]);
    hide_preview_bar(&mut d);
    d
}

/// The preview is the central widget, not a dock.
fn hide_preview_bar(d: &mut Layout) {
    for (_, leaf) in d.iter_leaves_mut() {
        leaf.tab_bar_hidden = leaf.tabs() == [Tab::Preview];
    }
}

/// A layout that lost the preview cannot be used.
fn valid(d: &Layout) -> bool {
    d.find_main_surface_tab(&Tab::Preview).is_some()
}

fn path() -> std::path::PathBuf {
    crate::paths::rust_root().join("docks.json")
}

/// Read a saved layout. Places not drawn yet are NaN, which JSON has as null.
fn parse(s: &str) -> Option<Layout> {
    fn fix(v: &mut serde_json::Value) {
        match v {
            serde_json::Value::Object(m) => {
                for (k, v) in m.iter_mut() {
                    if v.is_null() && (k == "x" || k == "y") {
                        *v = 0.0.into();
                    } else {
                        fix(v);
                    }
                }
            }
            serde_json::Value::Array(a) => a.iter_mut().for_each(fix),
            _ => {}
        }
    }
    let mut v: serde_json::Value = serde_json::from_str(s).ok()?;
    fix(&mut v);
    serde_json::from_value(v).ok()
}

pub fn load(side: bool) -> Layout {
    std::fs::read_to_string(path())
        .ok()
        .and_then(|s| parse(&s))
        .filter(valid)
        .unwrap_or_else(|| default_layout(side))
}

pub fn save(d: &Layout) {
    if let Ok(s) = serde_json::to_string(d) {
        let _ = std::fs::write(path(), s);
    }
}

/// Full height side docks on or off (setDockCornersVertical). The docked
/// arrangement returns to the default place; closed and floating docks stay.
pub fn with_corners(old: Option<Layout>, side: bool) -> Layout {
    let mut d = default_layout(side);
    let Some(old) = old else { return d };
    let floating: Vec<Tab> = MAIN
        .iter()
        .filter(|t| old.find_main_surface_tab(t).is_none() && has(&old, t))
        .cloned()
        .collect();
    keep(&mut d, |t| has(&old, t) && !floating.contains(t));
    for t in floating {
        d.add_window(vec![t]);
    }
    hide_preview_bar(&mut d);
    d
}

/// Close all docks but some. One at a time: DockState::retain_tabs breaks the
/// tree when a whole branch goes away.
fn keep(d: &mut Layout, f: impl Fn(&Tab) -> bool) {
    let gone: Vec<Tab> = d.iter_all_tabs().map(|x| x.1.clone()).filter(|t| !f(t)).collect();
    for t in gone {
        if let Some(p) = d.find_tab(&t) {
            d.remove_tab(p);
        }
    }
}

fn has(d: &Layout, t: &Tab) -> bool {
    d.find_tab(t).is_some()
}

/// Show a closed dock again: back into the default place when it is a main
/// dock whose neighbours are there, else floating like OBS' extra docks.
fn show(d: &mut Layout, t: &Tab, center: egui::Pos2) {
    if has(d, t) {
        return;
    }
    let beside = |d: &Layout, o: &Tab| d.find_main_surface_tab(o).map(|x| x.0);
    let split = match t {
        Tab::Scenes => beside(d, &Tab::Sources).map(|n| (n, 0)),
        Tab::Sources => beside(d, &Tab::Scenes).map(|n| (n, 1)),
        Tab::Mixer => beside(d, &Tab::Transitions).or(beside(d, &Tab::Controls)).map(|n| (n, 2)),
        Tab::Transitions => beside(d, &Tab::Controls)
            .map(|n| (n, 2))
            .or(beside(d, &Tab::Mixer).map(|n| (n, 3))),
        Tab::Controls => beside(d, &Tab::Transitions).or(beside(d, &Tab::Mixer)).map(|n| (n, 3)),
        _ => None,
    };
    let tabs = vec![t.clone()];
    match split {
        Some((n, how)) => {
            let m = d.main_surface_mut();
            match how {
                0 => m.split_above(n, 0.5, tabs),
                1 => m.split_below(n, 0.5, tabs),
                2 => m.split_left(n, 0.5, tabs),
                _ => m.split_right(n, 0.5, tabs),
            };
        }
        None if MAIN.contains(t) => {
            // no neighbour left: along the edge of the window
            let m = d.main_surface_mut();
            if matches!(t, Tab::Scenes | Tab::Sources) {
                m.split_left(NodeIndex::root(), 0.21, tabs);
            } else {
                m.split_below(NodeIndex::root(), 0.72, tabs);
            }
        }
        None => {
            let size = if matches!(t, Tab::Browser(_)) { egui::vec2(400.0, 600.0) } else { egui::vec2(580.0, 330.0) };
            let s: SurfaceIndex = d.add_window(tabs);
            if let Some(w) = d.get_window_state_mut(s) {
                w.set_position(center - size / 2.0).set_size(size);
            }
        }
    }
}

/// Make the docks in the layout the ones that should be visible.
pub fn sync(d: &mut Layout, wanted: &[Tab], center: egui::Pos2) {
    keep(d, |t| *t == Tab::Preview || wanted.contains(t));
    for t in wanted {
        show(d, t, center);
    }
    hide_preview_bar(d);
}

struct Viewer<'a> {
    app: &'a mut App,
    closed: Vec<Tab>,
}

impl TabViewer for Viewer<'_> {
    type Tab = Tab;

    fn id(&mut self, tab: &mut Tab) -> egui::Id {
        egui::Id::unique(&("dock", format!("{tab:?}")))
    }

    fn title(&mut self, tab: &mut Tab) -> WidgetText {
        match tab {
            Tab::Preview => tr("StudioMode.Preview").into(),
            Tab::Scenes => tr("Basic.Main.Scenes").into(),
            Tab::Sources => tr("Basic.Main.Sources").into(),
            Tab::Mixer => tr("Mixer").into(),
            Tab::Transitions => tr("Basic.SceneTransitions").into(),
            Tab::Controls => tr("Basic.Main.Controls").into(),
            Tab::Stats => tr("Basic.Stats").into(),
            Tab::Browser(u) => self.app.browser_dock_title(u).into(),
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, tab: &mut Tab) {
        match tab {
            Tab::Preview => self.app.preview_panel(ui),
            Tab::Scenes => self.app.scenes_dock(ui),
            Tab::Sources => self.app.sources_dock(ui),
            Tab::Mixer => self.app.mixer_dock(ui),
            Tab::Transitions => self.app.transitions_dock(ui),
            Tab::Controls => self.app.controls_dock(ui),
            Tab::Stats => self.app.stats_dock(ui),
            Tab::Browser(u) => self.app.browser_dock(ui, u),
        }
    }

    /// OBS' own docks have no close button, extra docks do.
    fn is_closeable(&self, tab: &Tab) -> bool {
        matches!(tab, Tab::Stats | Tab::Browser(_)) && !self.app.view.docks_locked
    }

    fn on_close(&mut self, tab: &mut Tab) -> egui_dock::tab_viewer::OnCloseResponse {
        self.closed.push(tab.clone());
        egui_dock::tab_viewer::OnCloseResponse::Close
    }

    fn allowed_in_windows(&self, tab: &mut Tab) -> bool {
        *tab != Tab::Preview
    }

    fn scroll_bars(&self, tab: &Tab) -> [bool; 2] {
        // lists scroll themselves
        [false, matches!(tab, Tab::Controls | Tab::Transitions | Tab::Stats)]
    }
}

impl App {
    fn wanted_docks(&self) -> Vec<Tab> {
        let mut v: Vec<Tab> = MAIN.iter().zip(self.view.docks).filter(|x| x.1).map(|x| x.0.clone()).collect();
        if self.stats.open {
            v.push(Tab::Stats);
        }
        v.extend(self.docks.list.iter().filter(|d| d.open).map(|d| Tab::Browser(d.uuid.clone())));
        v
    }

    pub(super) fn reset_docks(&mut self) {
        self.view.docks = [true; 5];
        self.view.docks_locked = false;
        self.view.side_docks = true;
        self.stats.open = false;
        for d in &mut self.docks.list {
            d.open = false;
        }
        self.layout = Some(default_layout(true));
        self.view.save();
    }

    /// The preview with the docks around it.
    pub(super) fn dock_area(&mut self, ui: &mut egui::Ui) {
        let mut d = self.layout.take().unwrap_or_else(|| load(self.view.side_docks));
        sync(&mut d, &self.wanted_docks(), ui.max_rect().center());
        let locked = self.view.docks_locked;
        let mut style = Style::from_egui(ui.style());
        style.tab.tab_body.inner_margin = egui::Margin::same(4);
        // QDockWidget::title / QTabBar::tab
        let v = ui.visuals().clone();
        style.tab_bar.fill_tab_bar = false;
        style.tab_bar.height = ui.text_style_height(&egui::TextStyle::Body) + 8.0;
        style.tab_bar.bg_fill = v.extreme_bg_color;
        style.tab_bar.hline_color = v.widgets.noninteractive.bg_stroke.color;
        style.tab.hline_below_active_tab_name = false;
        style.tab.tab_body.bg_fill = v.faint_bg_color;
        style.tab.tab_body.stroke = v.widgets.noninteractive.bg_stroke;
        style.separator.color_idle = egui::Color32::TRANSPARENT;
        style.separator.width = 5.0;
        d.translations.tab_context_menu.close_button = tr("Close").into();
        d.translations.tab_context_menu.eject_button = "フローティング".into();
        let mut v = Viewer { app: self, closed: Vec::new() };
        DockArea::new(&mut d)
            .id(egui::Id::unique("main_docks"))
            .style(style)
            .draggable_tabs(!locked)
            .draggable_separator_junctions(!locked)
            .hidable_tab_bars(true)
            .show_close_buttons(!locked)
            .show_leaf_close_all_buttons(false)
            .show_leaf_collapse_buttons(false)
            .tab_context_menus(!locked)
            .show_inside(ui, &mut v);
        let closed = v.closed;
        for t in closed {
            match t {
                Tab::Stats => self.stats.open = false,
                Tab::Browser(u) => {
                    if let Some(x) = self.docks.list.iter_mut().find(|x| x.uuid == u) {
                        x.open = false;
                    }
                }
                _ => {}
            }
        }
        // a drop can leave the preview without its place
        self.layout = Some(if valid(&d) { d } else { default_layout(self.view.side_docks) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Any set of visible docks can follow any other.
    #[test]
    fn every_combination() {
        let c = egui::pos2(500.0, 400.0);
        let set = |m: usize| (0..5).filter(|i| m >> i & 1 == 1).map(|i| MAIN[i].clone()).collect::<Vec<_>>();
        for side in [true, false] {
            for a in 0..32 {
                for b in 0..32 {
                    let mut d = default_layout(side);
                    sync(&mut d, &set(a), c);
                    d = with_corners(Some(d), !side);
                    sync(&mut d, &set(b), c);
                    assert!(valid(&d));
                    assert!(MAIN.iter().enumerate().all(|(i, t)| has(&d, t) == (b >> i & 1 == 1)), "{a} {b}");
                }
            }
        }
    }

    #[test]
    fn default_hide_show_roundtrip() {
        for side in [true, false] {
            let mut d = default_layout(side);
            assert!(valid(&d) && MAIN.iter().all(|t| has(&d, t)));
            let c = egui::pos2(500.0, 400.0);
            sync(&mut d, &[Tab::Controls], c);
            assert!(!has(&d, &Tab::Mixer) && has(&d, &Tab::Controls));
            let mut all = MAIN.to_vec();
            all.push(Tab::Stats);
            sync(&mut d, &all, c);
            assert!(valid(&d) && all.iter().all(|t| has(&d, t)));
            // stats floats
            assert!(d.find_main_surface_tab(&Tab::Stats).is_none());
            sync(&mut d, &[], c);
            sync(&mut d, &all, c);
            assert!(valid(&d) && all.iter().all(|t| has(&d, t)));
            let s = serde_json::to_string(&d).unwrap();
            assert!(valid(&parse(&s).unwrap()));
        }
    }
}
