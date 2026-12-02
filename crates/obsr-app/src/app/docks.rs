//! Main window laid out like OBS Studio (OBSBasic.ui, Yami theme): menu bar,
//! preview with the source toolbar (context bar), the five default docks
//! (Scenes / Sources / Audio Mixer / Scene Transitions / Controls) and the
//! status bar (StatusBarWidget.ui).

use super::*;
use crate::icons;
use crate::locale::{tr, trf};
use crate::theme::{self, *};
use eframe::egui::{Align, Align2, CornerRadius, FontId, Layout, StrokeKind, Ui, UiBuilder};

// Measured on OBS 33 (Yami, 100% scaling)
pub(super) const DOCK_TITLE_H: f32 = 21.0;
const TOOLBAR_H: f32 = 31.0;
const ROW_H: f32 = 29.0;
pub(super) const SPLIT: f32 = 4.0;

/// OBS 33 default layout: scenes / sources share the left column (280 px,
/// half each), mixer / transitions / controls at the bottom (593:185:210 px).
pub(super) const DEFAULT_DOCK_WIDTHS: [f32; 5] = [0.5, 0.5, 593.0, 185.0, 210.0];
pub(super) const DEFAULT_LEFT_WIDTH: f32 = 280.0;
pub(super) const DEFAULT_DOCK_HEIGHT: f32 = 245.0;

/// Paints an OBS dock (OBSDock + Yami): bold small title bar with the float
/// button, base-coloured body, optional toolbar along the bottom.
pub(super) fn dock(
    ui: &mut Ui,
    rect: Rect,
    title: &str,
    body: impl FnOnce(&mut Ui),
    toolbar: Option<&mut dyn FnMut(&mut Ui)>,
) {
    dock_with_bg(ui, rect, title, BG_BASE(), body, toolbar)
}

pub(super) fn dock_with_bg(
    ui: &mut Ui,
    rect: Rect,
    title: &str,
    bg: Color32,
    body: impl FnOnce(&mut Ui),
    toolbar: Option<&mut dyn FnMut(&mut Ui)>,
) {
    let p = ui.painter().clone();
    let r = RADIUS;
    let title_rect = Rect::from_min_size(rect.min, EVec2::new(rect.width(), DOCK_TITLE_H));
    p.rect(
        title_rect,
        CornerRadius {
            nw: r,
            ne: r,
            sw: 0,
            se: 0,
        },
        GREY5(),
        Stroke::new(1.0, GREY4()),
        StrokeKind::Inside,
    );
    p.text(
        title_rect.left_center() + EVec2::new(7.0, 0.0),
        Align2::LEFT_CENTER,
        title,
        FontId::new(FONT_SMALL(), theme::bold()),
        TEXT(),
    );
    icons::img(icons::popout(), 12.0).paint_at(
        ui,
        Rect::from_center_size(
            Pos2::new(title_rect.max.x - 12.0, title_rect.center().y),
            EVec2::splat(12.0),
        ),
    );
    let body_rect = Rect::from_min_max(Pos2::new(rect.min.x, title_rect.max.y - 1.0), rect.max);
    p.rect(
        body_rect,
        CornerRadius {
            nw: 0,
            ne: 0,
            sw: r,
            se: r,
        },
        BG_BASE(),
        Stroke::new(1.0, BORDER()),
        StrokeKind::Inside,
    );
    let tb = toolbar.is_some().then(|| {
        Rect::from_min_max(
            Pos2::new(body_rect.min.x + 1.0, body_rect.max.y - TOOLBAR_H),
            Pos2::new(body_rect.max.x - 1.0, body_rect.max.y - 1.0),
        )
    });
    let content_bottom = tb.map(|t| t.min.y).unwrap_or(body_rect.max.y - 1.0);
    if bg != BG_BASE() {
        // the mixer's scroll area is transparent (window colour) inside a 1px frame
        p.rect_filled(
            Rect::from_min_max(
                body_rect.min + EVec2::new(2.0, 1.0),
                Pos2::new(body_rect.max.x - 2.0, content_bottom - 1.0),
            ),
            0.0,
            bg,
        );
    }
    if let Some(tb) = tb {
        p.line_segment([tb.left_top(), tb.right_top()], Stroke::new(1.0, BORDER()));
    }
    let content = Rect::from_min_max(
        body_rect.min + EVec2::new(3.0, 2.0),
        Pos2::new(body_rect.max.x - 3.0, content_bottom - 1.0),
    );
    let mut cui = ui.new_child(
        UiBuilder::new()
            .max_rect(content)
            .layout(Layout::top_down(Align::Min))
            .id_salt(("dock", title)),
    );
    cui.set_clip_rect(content);
    body(&mut cui);
    if let (Some(tb), Some(f)) = (tb, toolbar) {
        let mut tui = ui.new_child(
            UiBuilder::new()
                .max_rect(tb.shrink2(EVec2::new(4.0, 2.0)))
                .layout(Layout::left_to_right(Align::Center))
                .id_salt(("dock-tb", title)),
        );
        tui.spacing_mut().item_spacing.x = 0.0;
        f(&mut tui);
    }
}

/// QToolButton in a dock toolbar: transparent, grey1 border on hover.
pub(super) fn tool_button(
    ui: &mut Ui,
    icon: egui::ImageSource<'static>,
    tip: &str,
    enabled: bool,
) -> bool {
    let (rect, resp) = ui.allocate_exact_size(EVec2::new(28.0, 26.0), Sense::click());
    let resp = resp.on_hover_text(tip);
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        if !enabled {
            p.rect_filled(rect.shrink(1.0), RADIUS, GREY7());
        } else if resp.is_pointer_button_down_on() {
            p.rect(
                rect.shrink(1.0),
                RADIUS,
                GREY7(),
                Stroke::new(1.0, GREY1()),
                StrokeKind::Inside,
            );
        } else if resp.hovered() {
            p.rect_stroke(
                rect.shrink(1.0),
                RADIUS,
                Stroke::new(1.0, GREY1()),
                StrokeKind::Inside,
            );
        }
        let tint = if enabled {
            Color32::WHITE
        } else {
            Color32::from_white_alpha(90)
        };
        icons::img(icon, 16.0).tint(tint).paint_at(
            ui,
            Rect::from_center_size(rect.center(), EVec2::splat(16.0)),
        );
    }
    enabled && resp.clicked()
}

pub(super) fn tool_separator(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(EVec2::new(7.0, 20.0), Sense::hover());
    ui.painter().line_segment(
        [rect.center_top(), rect.center_bottom()],
        Stroke::new(1.0, BORDER()),
    );
}

/// QListWidget item: rounded, primary when selected, grey4 on hover.
pub(super) fn list_item(ui: &mut Ui, selected: bool, id: egui::Id) -> (Rect, egui::Response) {
    let w = ui.available_width();
    let (outer, _) = ui.allocate_exact_size(EVec2::new(w, ROW_H + 1.0), Sense::hover());
    let rect = Rect::from_min_size(outer.min, EVec2::new(w, ROW_H));
    let resp = ui.interact(rect, id, Sense::click_and_drag());
    let (fill, stroke) = match (selected, resp.hovered()) {
        (true, true) => (PRIMARY_LIGHT(), PRIMARY_LIGHTER()),
        (true, false) => (PRIMARY(), PRIMARY_LIGHT()),
        (false, true) => (GREY4(), GREY3()),
        (false, false) => (Color32::TRANSPARENT, Color32::TRANSPARENT),
    };
    ui.painter().rect(
        rect,
        RADIUS,
        fill,
        Stroke::new(1.0, stroke),
        StrokeKind::Inside,
    );
    (rect, resp)
}

/// One of OBS' icon check boxes (visibility eye / lock).
fn icon_check(
    ui: &mut Ui,
    rect: Rect,
    on: bool,
    on_icon: egui::ImageSource<'static>,
    off_icon: egui::ImageSource<'static>,
    id: egui::Id,
    tip: &str,
) -> bool {
    let resp = ui.interact(rect, id, Sense::click()).on_hover_text(tip);
    if resp.hovered() {
        ui.painter().rect_stroke(
            rect,
            RADIUS,
            Stroke::new(1.0, PRIMARY_LIGHTER()),
            StrokeKind::Inside,
        );
    }
    icons::img(if on { on_icon } else { off_icon }, 16.0).paint_at(
        ui,
        Rect::from_center_size(rect.center(), EVec2::splat(16.0)),
    );
    resp.clicked()
}

fn row_text(ui: &Ui, rect: Rect, x: f32, text: &str, color: Color32) {
    let galley =
        ui.painter()
            .layout_no_wrap(text.to_string(), FontId::proportional(FONT_BASE()), color);
    let pos = Pos2::new(rect.min.x + x, rect.center().y - galley.size().y / 2.0);
    ui.painter()
        .with_clip_rect(rect.shrink2(EVec2::new(2.0, 0.0)))
        .galley(pos, galley, color);
}

fn fmt_time(since: Option<u64>) -> String {
    let secs = since
        .map(|s| (now_ns().saturating_sub(s)) / 1_000_000_000)
        .unwrap_or(0);
    format!("{:02}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60)
}

impl App {
    // ------------------------------------------------------------ menu bar

    pub(super) fn menu_bar(&mut self, ui: &mut Ui) {
        egui::MenuBar::new().ui(ui, |ui| {
            ui.spacing_mut().button_padding = EVec2::new(8.0, 4.0);
            ui.menu_button(tr("Basic.MainMenu.File"), |ui| self.file_menu(ui));
            ui.menu_button(tr("Basic.MainMenu.Edit"), |ui| self.edit_menu(ui));
            ui.menu_button(tr("Basic.MainMenu.View"), |ui| self.view_menu(ui));
            ui.menu_button(tr("Basic.MainMenu.Docks"), |ui| {
                if ui
                    .checkbox(&mut self.docks_locked, tr("Basic.MainMenu.Docks.LockDocks"))
                    .clicked()
                {
                    ui.close();
                }
                if ui
                    .checkbox(
                        &mut self.general.side_docks,
                        tr("Basic.MainMenu.Docks.SideDocks"),
                    )
                    .clicked()
                {
                    self.paths.save_general(&self.general);
                    ui.close();
                }
                if ui.button(tr("Basic.MainMenu.Docks.ResetDocks")).clicked() {
                    self.dock_widths = DEFAULT_DOCK_WIDTHS;
                    self.dock_height = DEFAULT_DOCK_HEIGHT;
                    self.left_width = DEFAULT_LEFT_WIDTH;
                    ui.close();
                }
                ui.separator();
                for (key, flag) in [
                    ("Basic.Main.Scenes", 0usize),
                    ("Basic.Main.Sources", 1),
                    ("Mixer", 2),
                    ("Basic.SceneTransitions", 3),
                    ("Basic.Main.Controls", 4),
                ] {
                    let mut v = self.dock_visible[flag];
                    if ui.checkbox(&mut v, tr(key)).clicked() {
                        self.dock_visible[flag] = v;
                    }
                }
                if !self.general.browser_docks.is_empty() {
                    ui.separator();
                    for (t, u, id) in self.general.browser_docks.clone() {
                        let mut v = self.browser_docks.contains_key(&id);
                        if ui.checkbox(&mut v, &t).clicked() {
                            if v {
                                self.browser_docks
                                    .insert(id, obsr_win::browser::BrowserWindow::open(&t, &u));
                            } else {
                                self.browser_docks.remove(&id);
                            }
                        }
                    }
                }
                ui.separator();
                if ui.button(format!("{}...", tr("ExtraBrowsers"))).clicked() {
                    self.browser_docks_edit = Some(self.general.browser_docks.clone());
                    ui.close();
                }
            });
            ui.menu_button(tr("Basic.MainMenu.Profile"), |ui| self.profile_menu(ui));
            ui.menu_button(tr("Basic.MainMenu.SceneCollection"), |ui| {
                self.collection_menu(ui)
            });
            ui.menu_button(tr("Basic.MainMenu.Tools"), |ui| {
                if ui.button(tr("Basic.AutoConfig")).clicked() {
                    self.wizard.open = true;
                    ui.close();
                }
                ui.separator();
                self.tools_menu(ui);
                ui.separator();
                if ui.button("WebSocket サーバー設定").clicked() {
                    self.open_settings();
                    if let Some(s) = &mut self.settings {
                        s.tab = 7;
                    }
                    ui.close();
                }
            });
            ui.menu_button(tr("Basic.MainMenu.Help"), |ui| {
                if ui.button(tr("Basic.MainMenu.Help.HelpPortal")).clicked() {
                    let _ = open_url("https://obsproject.com/help");
                    ui.close();
                }
                if ui.button(tr("Basic.MainMenu.Help.Website")).clicked() {
                    let _ = open_url("https://obsproject.com");
                    ui.close();
                }
                ui.separator();
                ui.menu_button(tr("Basic.MainMenu.Help.Logs"), |ui| {
                    if ui
                        .button(tr("Basic.MainMenu.Help.Logs.ViewCurrentLog"))
                        .clicked()
                    {
                        self.log_viewer = Some((String::new(), None));
                        ui.close();
                    }
                    if ui.button(tr("Basic.MainMenu.Help.Logs.ShowLogs")).clicked() {
                        let _ = std::process::Command::new("explorer")
                            .arg(super::log_dir())
                            .spawn();
                        ui.close();
                    }
                });
                if ui.button(tr("Basic.MainMenu.Help.WhatsNew")).clicked() {
                    self.whats_new(true);
                    ui.close();
                }
                ui.menu_button(tr("Basic.MainMenu.Help.CrashLogs"), |ui| {
                    if ui
                        .button(tr("Basic.MainMenu.Help.CrashLogs.ShowLogs"))
                        .clicked()
                    {
                        let d = super::crash_dir();
                        let _ = std::fs::create_dir_all(&d);
                        let _ = std::process::Command::new("explorer").arg(d).spawn();
                        ui.close();
                    }
                });
                ui.separator();
                if ui
                    .button(if super::safe_mode() {
                        tr("Basic.MainMenu.Help.RestartNormal")
                    } else {
                        tr("Basic.MainMenu.Help.RestartSafeMode")
                    })
                    .clicked()
                {
                    self.restart_safe = Some(!super::safe_mode());
                    ui.close();
                }
                ui.separator();
                if ui
                    .button(tr("Basic.MainMenu.Help.CheckForUpdates"))
                    .clicked()
                {
                    self.check_updates();
                    ui.close();
                }
                if ui.button("OBS_Rust について").clicked() {
                    self.about = true;
                    ui.close();
                }
            });
        });
    }

    fn file_menu(&mut self, ui: &mut Ui) {
        if ui
            .button(tr("Basic.MainMenu.File.ShowMissingFiles"))
            .clicked()
        {
            ui.close();
            self.check_missing_files(true);
        }
        if ui
            .button(tr("Basic.MainMenu.File.ShowRecordings"))
            .clicked()
        {
            let dir = self
                .last_rec_path
                .as_ref()
                .and_then(|p| p.parent().map(|d| d.to_path_buf()))
                .unwrap_or_else(|| {
                    let p = self.engine.shared.profile.lock().rec_path.clone();
                    if p.is_empty() {
                        std::path::PathBuf::from(std::env::var("USERPROFILE").unwrap_or_default())
                            .join("Videos")
                    } else {
                        p.into()
                    }
                });
            let _ = std::process::Command::new("explorer").arg(dir).spawn();
            ui.close();
        }
        if ui.button(tr("Basic.MainMenu.File.Remux")).clicked() {
            self.remux.open = true;
            ui.close();
        }
        ui.separator();
        if ui.button(tr("Basic.MainMenu.File.Settings")).clicked() {
            self.open_settings();
            ui.close();
        }
        if ui
            .button(tr("Basic.MainMenu.File.ShowSettingsFolder"))
            .clicked()
        {
            let _ = std::process::Command::new("explorer")
                .arg(self.paths.root())
                .spawn();
            ui.close();
        }
        if ui
            .button(tr("Basic.MainMenu.File.ShowProfileFolder"))
            .clicked()
        {
            let _ = std::process::Command::new("explorer")
                .arg(self.paths.profile_dir())
                .spawn();
            ui.close();
        }
        ui.separator();
        if ui.button(tr("Basic.MainMenu.File.Exit")).clicked() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    fn edit_menu(&mut self, ui: &mut Ui) {
        let sel = self.selected_item;
        if ui
            .add_enabled(
                self.undo.can_undo(),
                egui::Button::new(tr("Undo.Undo")).shortcut_text("Ctrl+Z"),
            )
            .clicked()
        {
            self.undo_redo(false);
            ui.close();
        }
        if ui
            .add_enabled(
                self.undo.can_redo(),
                egui::Button::new(tr("Undo.Redo")).shortcut_text("Ctrl+Y"),
            )
            .clicked()
        {
            self.undo_redo(true);
            ui.close();
        }
        ui.separator();
        if ui
            .add_enabled(sel.is_some(), egui::Button::new(tr("Copy")))
            .clicked()
        {
            if let Some(id) = sel {
                self.copy_item(id);
            }
            ui.close();
        }
        let scene = self.engine.shared.collection.lock().current_scene.clone();
        if ui
            .add_enabled(
                self.clipboard.is_some(),
                egui::Button::new(tr("PasteReference")),
            )
            .clicked()
        {
            self.paste_item(&scene, false);
            ui.close();
        }
        if ui
            .add_enabled(
                self.clipboard.is_some(),
                egui::Button::new(tr("PasteDuplicate")),
            )
            .clicked()
        {
            self.paste_item(&scene, true);
            ui.close();
        }
        ui.separator();
        if ui
            .add_enabled(sel.is_some(), egui::Button::new(tr("Copy.Filters")))
            .clicked()
        {
            self.filter_clipboard = self
                .selected_source_name()
                .and_then(|n| self.find_source(&n))
                .map(|s| s.filters);
            ui.close();
        }
        if ui
            .add_enabled(
                sel.is_some() && self.filter_clipboard.is_some(),
                egui::Button::new(tr("Paste.Filters")),
            )
            .clicked()
        {
            if let (Some(n), Some(f)) = (self.selected_source_name(), self.filter_clipboard.clone())
            {
                self.with_coll(|c| {
                    if let Some(x) = super::source_any_mut(c, &n) {
                        x.filters.extend(f);
                    }
                });
            }
            ui.close();
        }
        ui.separator();
        ui.add_enabled_ui(sel.is_some(), |ui| {
            ui.menu_button(tr("Basic.MainMenu.Edit.Transform"), |ui| {
                if let Some(id) = sel {
                    self.transform_menu(ui, id);
                }
            });
            ui.menu_button(tr("Basic.MainMenu.Edit.Order"), |ui| {
                if let Some(id) = sel {
                    self.order_menu(ui, id);
                }
            });
        });
        ui.menu_button(tr("Basic.MainMenu.Edit.Scale"), |ui| self.scaling_menu(ui));
        ui.separator();
        if ui
            .checkbox(
                &mut self.preview_locked,
                tr("Basic.MainMenu.Edit.LockPreview"),
            )
            .clicked()
        {
            ui.close();
        }
        ui.separator();
        if ui.button(tr("Basic.MainMenu.Edit.AdvAudio")).clicked() {
            self.adv_audio = true;
            ui.close();
        }
    }

    fn view_menu(&mut self, ui: &mut Ui) {
        ui.menu_button(tr("Basic.MainMenu.View.SceneListMode"), |ui| {
            if ui
                .radio(!self.general.scene_grid, tr("Basic.Main.ListMode"))
                .clicked()
            {
                self.general.scene_grid = false;
                self.paths.save_general(&self.general);
                ui.close();
            }
            if ui
                .radio(self.general.scene_grid, tr("Basic.Main.GridMode"))
                .clicked()
            {
                self.general.scene_grid = true;
                self.paths.save_general(&self.general);
                ui.close();
            }
        });
        if ui.button(tr("Basic.MainMenu.View.ResetUI")).clicked() {
            self.dock_widths = DEFAULT_DOCK_WIDTHS;
            self.dock_height = DEFAULT_DOCK_HEIGHT;
            self.left_width = DEFAULT_LEFT_WIDTH;
            self.dock_visible = [true; 5];
            self.show_context_bar = true;
            self.show_status_bar = true;
            ui.close();
        }
        if ui
            .button(tr("Basic.MainMenu.View.Fullscreen.Interface"))
            .clicked()
        {
            let full = ui.ctx().input(|i| i.viewport().fullscreen.unwrap_or(false));
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::Fullscreen(!full));
            ui.close();
        }
        ui.separator();
        ui.checkbox(
            &mut self.show_dock_toolbars,
            tr("Basic.MainMenu.View.ListboxToolbars"),
        );
        ui.checkbox(
            &mut self.show_context_bar,
            tr("Basic.MainMenu.View.ContextBar"),
        );
        ui.checkbox(
            &mut self.show_source_icons,
            tr("Basic.MainMenu.View.SourceIcons"),
        );
        ui.checkbox(
            &mut self.show_status_bar,
            tr("Basic.MainMenu.View.StatusBar"),
        );
        ui.separator();
        if ui.button(tr("Basic.Stats")).clicked() {
            self.stats_window = true;
            ui.close();
        }
        ui.separator();
        if ui.button(tr("Projector.Open.Multiview")).clicked() {
            self.multiview = true;
            ui.close();
        }
        if ui.button(tr("Projector.Open.Program")).clicked() {
            self.program_projector = true;
            ui.close();
        }
        if ui.button(tr("Projector.Open.Preview")).clicked() {
            self.open_projector(obsr_win::ViewTarget::Preview);
            ui.close();
        }
        if ui.button(tr("Screenshot")).clicked() {
            self.engine.screenshot(obsr_win::ViewTarget::Program);
            ui.close();
        }
        ui.separator();
        ui.menu_button("フェーダー曲線", |ui| {
            ui.radio_value(&mut self.fader, FaderType::Cubic, "3次（既定）");
            ui.radio_value(&mut self.fader, FaderType::Iec, "IEC 60268-18");
            ui.radio_value(&mut self.fader, FaderType::Log, "対数");
        });
        ui.separator();
        if ui
            .checkbox(
                &mut self.always_on_top,
                tr("Basic.MainMenu.View.AlwaysOnTop"),
            )
            .clicked()
        {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::WindowLevel(if self.always_on_top {
                    egui::WindowLevel::AlwaysOnTop
                } else {
                    egui::WindowLevel::Normal
                }));
        }
    }

    // ------------------------------------------------------------ dock area

    /// Bottom dock row: mixer, transitions, controls (draggable separators).
    pub(super) fn dock_area(&mut self, ui: &mut Ui) {
        let full = ui.available_rect_before_wrap();
        let vis: Vec<usize> = (2..5).filter(|&i| self.dock_visible[i]).collect();
        ui.allocate_rect(full, Sense::hover());
        if vis.is_empty() {
            return;
        }
        let total: f32 = vis
            .iter()
            .map(|&i| self.dock_widths[i])
            .sum::<f32>()
            .max(0.01);
        let avail = full.width() - SPLIT * (vis.len() as f32 - 1.0);
        let mut x = full.min.x;
        for (n, &i) in vis.iter().enumerate() {
            let w = avail * self.dock_widths[i] / total;
            let rect = Rect::from_min_size(Pos2::new(x, full.min.y), EVec2::new(w, full.height()));
            match i {
                2 => self.mixer_dock(ui, rect),
                3 => self.transitions_dock(ui, rect),
                _ => self.controls_dock(ui, rect),
            }
            x += w;
            if n + 1 < vis.len() {
                let sep =
                    Rect::from_min_size(Pos2::new(x, full.min.y), EVec2::new(SPLIT, full.height()));
                if let Some(d) = self.splitter(ui, sep, ("split", i), true) {
                    let d = d / avail * total;
                    let j = vis[n + 1];
                    let (a, b) = (self.dock_widths[i] + d, self.dock_widths[j] - d);
                    if a > total * 0.08 && b > total * 0.08 {
                        self.dock_widths[i] = a;
                        self.dock_widths[j] = b;
                    }
                }
                x += SPLIT;
            }
        }
    }

    /// Left column: scenes above sources (OBS 33 default, "full height docks").
    pub(super) fn left_docks(&mut self, ui: &mut Ui) {
        let full = ui.available_rect_before_wrap();
        ui.allocate_rect(full, Sense::hover());
        let (s, o) = (self.dock_visible[0], self.dock_visible[1]);
        let frac = self.dock_widths[0] / (self.dock_widths[0] + self.dock_widths[1]).max(0.01);
        match (s, o) {
            (true, true) => {
                let h = (full.height() - SPLIT) * frac;
                let top = Rect::from_min_size(full.min, EVec2::new(full.width(), h));
                let bottom = Rect::from_min_max(Pos2::new(full.min.x, top.max.y + SPLIT), full.max);
                self.scenes_dock(ui, top);
                self.sources_dock(ui, bottom);
                let sep = Rect::from_min_size(
                    Pos2::new(full.min.x, top.max.y),
                    EVec2::new(full.width(), SPLIT),
                );
                if let Some(d) = self.splitter(ui, sep, "vsplit", false) {
                    let f = (frac + d / (full.height() - SPLIT)).clamp(0.15, 0.85);
                    self.dock_widths[0] = f;
                    self.dock_widths[1] = 1.0 - f;
                }
            }
            (true, false) => self.scenes_dock(ui, full),
            (false, true) => self.sources_dock(ui, full),
            _ => {}
        }
    }

    /// QMainWindow::separator: drag to resize (white outline on hover).
    fn splitter(
        &mut self,
        ui: &mut Ui,
        sep: Rect,
        id: impl std::hash::Hash + std::fmt::Debug,
        horizontal: bool,
    ) -> Option<f32> {
        if self.docks_locked {
            return None;
        }
        let r = ui.interact(sep, ui.scope_id().with(id), Sense::drag());
        if r.hovered() || r.dragged() {
            ui.ctx().set_cursor_icon(if horizontal {
                egui::CursorIcon::ResizeHorizontal
            } else {
                egui::CursorIcon::ResizeVertical
            });
            ui.painter().rect_stroke(
                sep.shrink(1.0),
                0.0,
                Stroke::new(1.0, WHITE1),
                StrokeKind::Inside,
            );
        }
        r.dragged().then(|| {
            if horizontal {
                r.drag_delta().x
            } else {
                r.drag_delta().y
            }
        })
    }

    // ------------------------------------------------------------ scenes

    pub(super) fn scenes_dock(&mut self, ui: &mut Ui, rect: Rect) {
        let (order, current, program) = {
            let c = self.engine.shared.collection.lock();
            (
                c.scene_order.clone(),
                c.current_scene.clone(),
                c.current_program_scene.clone(),
            )
        };
        let studio = self.studio();
        let show_tb = self.show_dock_toolbars;
        let mut tb_act: Vec<u8> = Vec::new();
        let n_scenes = order.len();
        let mut toolbar = |ui: &mut Ui| {
            if tool_button(ui, icons::plus(), tr("Basic.Main.AddSceneDlg.Title"), true) {
                tb_act.push(6);
            }
            if tool_button(ui, icons::trash(), tr("RemoveScene"), true) && n_scenes > 1 {
                tb_act.push(3);
            }
            tool_separator(ui);
            if tool_button(ui, icons::filter(), tr("SceneFilters"), true) {
                tb_act.push(5);
            }
            tool_separator(ui);
            if tool_button(
                ui,
                icons::up(),
                tr("Basic.MainMenu.Edit.Order.MoveUp"),
                true,
            ) {
                tb_act.push(7);
            }
            if tool_button(
                ui,
                icons::down(),
                tr("Basic.MainMenu.Edit.Order.MoveDown"),
                true,
            ) {
                tb_act.push(8);
            }
        };
        let mut actions: Vec<(String, u8)> = Vec::new();
        dock(
            ui,
            rect,
            tr("Basic.Main.Scenes"),
            |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("scenes")
                    .auto_shrink(false)
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        let grid = self.general.scene_grid;
                        if grid {
                            ui.spacing_mut().item_spacing = EVec2::new(4.0, 4.0);
                        }
                        let mut grid_ui = |ui: &mut Ui, f: &mut dyn FnMut(&mut Ui)| {
                            if grid {
                                ui.horizontal_wrapped(|ui| f(ui));
                            } else {
                                f(ui);
                            }
                        };
                        grid_ui(ui, &mut |ui: &mut Ui| {
                            for name in &order {
                                let (r, resp) = if grid {
                                    let (r, resp) = ui.allocate_exact_size(
                                        EVec2::new(120.0, 36.0),
                                        Sense::click(),
                                    );
                                    let bg = if *name == current { PRIMARY() } else { GREY4() };
                                    ui.painter().rect_filled(r, RADIUS, bg);
                                    ui.painter().text(
                                        r.center(),
                                        egui::Align2::CENTER_CENTER,
                                        name,
                                        egui::FontId::proportional(FONT_BASE()),
                                        TEXT(),
                                    );
                                    (r, resp)
                                } else {
                                    let (r, resp) = list_item(
                                        ui,
                                        *name == current,
                                        ui.scope_id().with(("scene", name)),
                                    );
                                    row_text(ui, r, 6.0, name, TEXT());
                                    (r, resp)
                                };
                                if studio && *name == program {
                                    // OBS marks the program scene with a red border in studio mode
                                    ui.painter().rect_stroke(
                                        r,
                                        RADIUS,
                                        Stroke::new(1.0, RED2),
                                        StrokeKind::Inside,
                                    );
                                }
                                if resp.clicked() {
                                    actions.push((name.clone(), 0));
                                }
                                if resp.double_clicked() {
                                    actions.push((name.clone(), 1));
                                }
                                resp.context_menu(|ui| {
                                    if ui.button(tr("Duplicate")).clicked() {
                                        actions.push((name.clone(), 4));
                                        ui.close();
                                    }
                                    if ui.button(tr("Rename")).clicked() {
                                        actions.push((name.clone(), 2));
                                        ui.close();
                                    }
                                    if ui.button(tr("Remove")).clicked() {
                                        actions.push((name.clone(), 3));
                                        ui.close();
                                    }
                                    ui.separator();
                                    if ui.button(tr("SceneFilters")).clicked() {
                                        actions.push((name.clone(), 5));
                                        ui.close();
                                    }
                                    ui.separator();
                                    if ui.button(tr("Projector.Open.Scene")).clicked() {
                                        actions.push((name.clone(), 9));
                                        ui.close();
                                    }
                                    if ui.button(tr("Screenshot.Scene")).clicked() {
                                        actions.push((name.clone(), 10));
                                        ui.close();
                                    }
                                });
                            }
                        });
                        let rest = ui.available_rect_before_wrap();
                        if rest.height() > 0.0 {
                            let r = ui.allocate_rect(rest, Sense::click());
                            r.context_menu(|ui| {
                                if ui.button(tr("Add")).clicked() {
                                    actions.push((String::new(), 6));
                                    ui.close();
                                }
                            });
                        }
                    });
            },
            if show_tb { Some(&mut toolbar) } else { None },
        );
        actions.extend(tb_act.into_iter().map(|a| (current.clone(), a)));
        for (name, a) in actions {
            match a {
                7 => self.with_coll(|c| move_in(&mut c.scene_order, &name, -1)),
                8 => self.with_coll(|c| move_in(&mut c.scene_order, &name, 1)),
                0 if name != current => self.select_scene(&name),
                1 if studio && self.general.transition_on_dblclick => {
                    self.engine.transition_to(&name)
                }
                2 => self.rename = Some((name.clone(), name)),
                3 => self.remove_scene(&name),
                4 => {
                    let n = self.unique_name(&name);
                    self.with_coll(|c| c.duplicate_scene(&name, &n));
                }
                5 => self.filters = Some((name, None)),
                6 => self.new_scene = Some(self.unique_name(&scene_base_name())),
                9 => self.open_projector(obsr_win::ViewTarget::Scene(name)),
                10 => self.engine.screenshot(obsr_win::ViewTarget::Scene(name)),
                _ => {}
            }
        }
    }

    // ------------------------------------------------------------ sources

    pub(super) fn sources_dock(&mut self, ui: &mut Ui, rect: Rect) {
        let (items, scene) = {
            let c = self.engine.shared.collection.lock();
            let scene = c.current_scene.clone();
            let items: Vec<(i64, String, bool, bool, String)> = c
                .scene(&scene)
                .map(|s| {
                    s.items
                        .iter()
                        .rev()
                        .map(|i| {
                            let id = c
                                .source(&i.source)
                                .map(|s| s.id.clone())
                                .unwrap_or_default();
                            (i.id, i.source.clone(), i.visible, i.locked, id)
                        })
                        .collect()
                })
                .unwrap_or_default();
            (items, scene)
        };
        let sel = self.selected_item;
        let multi = self.multi_sel.clone();
        let mut child_toggle: Vec<(String, i64)> = Vec::new();
        let children: std::collections::HashMap<String, Vec<(i64, String, bool, String)>> = {
            let c = self.engine.shared.collection.lock();
            items
                .iter()
                .filter(|it| it.4 == "group")
                .map(|it| {
                    let kids = c
                        .scene(&it.1)
                        .map(|g| {
                            g.items
                                .iter()
                                .rev()
                                .map(|i| {
                                    (
                                        i.id,
                                        i.source.clone(),
                                        i.visible,
                                        c.source(&i.source)
                                            .map(|s| s.id.clone())
                                            .unwrap_or_default(),
                                    )
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    (it.1.clone(), kids)
                })
                .collect()
        };
        let show_icons = self.show_source_icons;
        let mut act: Vec<(i64, u8)> = Vec::new();
        let mut tb_act: Vec<(i64, u8)> = Vec::new();
        let mut add_menu = false;
        let mut toolbar = |ui: &mut Ui| {
            let act = &mut tb_act;
            let r = ui.allocate_ui(EVec2::new(26.0, 26.0), |ui| {
                tool_button(ui, icons::plus(), tr("AddSource"), true)
            });
            if r.inner {
                add_menu = true;
            }
            if tool_button(ui, icons::trash(), tr("RemoveSource"), sel.is_some()) {
                act.push((sel.unwrap_or(0), 3));
            }
            tool_separator(ui);
            if tool_button(ui, icons::gear(), tr("Properties"), sel.is_some()) {
                act.push((sel.unwrap_or(0), 1));
            }
            tool_separator(ui);
            if tool_button(
                ui,
                icons::up(),
                tr("Basic.MainMenu.Edit.Order.MoveUp"),
                sel.is_some(),
            ) {
                act.push((sel.unwrap_or(0), 5));
            }
            if tool_button(
                ui,
                icons::down(),
                tr("Basic.MainMenu.Edit.Order.MoveDown"),
                sel.is_some(),
            ) {
                act.push((sel.unwrap_or(0), 6));
            }
        };
        let show_tb = self.show_dock_toolbars;
        let mut ctx_menu_for: Option<i64> = None;
        let mut empty_menu = false;
        dock(
            ui,
            rect,
            tr("Basic.Main.Sources"),
            |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("sources")
                    .auto_shrink(false)
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        if items.is_empty() {
                            // OBS shows a hint graphic when the scene has no sources
                            let r = ui.available_rect_before_wrap();
                            let c = r.center() - EVec2::new(0.0, 14.0);
                            icons::img(icons::no_sources(), 32.0)
                                .tint(Color32::from_white_alpha(110))
                                .paint_at(ui, Rect::from_center_size(c, EVec2::splat(32.0)));
                            for (k, line) in tr("NoSources.Label").lines().enumerate() {
                                ui.painter().text(
                                    c + EVec2::new(0.0, 34.0 + k as f32 * 18.0),
                                    Align2::CENTER_CENTER,
                                    line,
                                    FontId::proportional(FONT_BASE()),
                                    TEXT(),
                                );
                            }
                        }
                        for (id, name, visible, locked, sid) in &items {
                            let (r, resp) = list_item(
                                ui,
                                sel == Some(*id) || multi.contains(id),
                                ui.scope_id().with(("src", id)),
                            );
                            let mut x = 6.0;
                            if show_icons {
                                icons::img(icons::for_source(sid), 16.0).paint_at(
                                    ui,
                                    Rect::from_min_size(
                                        Pos2::new(r.min.x + 6.0, r.center().y - 8.0),
                                        EVec2::splat(16.0),
                                    ),
                                );
                                x += 22.0;
                            }
                            let right = 2.0 * 24.0 + 6.0;
                            let text_rect =
                                Rect::from_min_max(r.min, Pos2::new(r.max.x - right, r.max.y));
                            row_text(
                                ui,
                                text_rect,
                                x,
                                name,
                                if *visible { TEXT() } else { TEXT_MUTED() },
                            );
                            let lock_r = Rect::from_center_size(
                                Pos2::new(r.max.x - 16.0, r.center().y),
                                EVec2::splat(22.0),
                            );
                            let eye_r = lock_r.translate(EVec2::new(-24.0, 0.0));
                            if icon_check(
                                ui,
                                eye_r,
                                *visible,
                                icons::visible(),
                                icons::invisible(),
                                ui.scope_id().with(("eye", id)),
                                &trf("Basic.Main.Sources.VisibilityDescription", &[name]),
                            ) {
                                act.push((*id, 7));
                            }
                            if icon_check(
                                ui,
                                lock_r,
                                *locked,
                                icons::locked(),
                                icons::unlocked(),
                                ui.scope_id().with(("lock", id)),
                                &trf("Basic.Main.Sources.LockDescription", &[name]),
                            ) {
                                act.push((*id, 8));
                            }
                            let ctrl = ui.input(|i| i.modifiers.ctrl);
                            if resp.clicked() && ctrl {
                                act.push((*id, 9)); // toggle multi-selection
                            } else if resp.clicked()
                                || (resp.secondary_clicked() && !multi.contains(id))
                            {
                                act.push((*id, 0));
                            }
                            if resp.double_clicked() {
                                act.push((*id, 1));
                            }
                            if resp.secondary_clicked() {
                                ctx_menu_for = Some(*id);
                            }
                            // group children, indented (SourceTree)
                            if sid == "group" {
                                for (cid, cname, cvis, csid) in
                                    children.get(name).cloned().unwrap_or_default()
                                {
                                    let (r, _) = list_item(
                                        ui,
                                        false,
                                        ui.scope_id().with(("child", name, cid)),
                                    );
                                    let mut x = 30.0;
                                    if show_icons {
                                        icons::img(icons::for_source(&csid), 16.0).paint_at(
                                            ui,
                                            Rect::from_min_size(
                                                Pos2::new(r.min.x + 30.0, r.center().y - 8.0),
                                                EVec2::splat(16.0),
                                            ),
                                        );
                                        x += 22.0;
                                    }
                                    row_text(
                                        ui,
                                        r,
                                        x,
                                        &cname,
                                        if cvis { TEXT() } else { TEXT_MUTED() },
                                    );
                                    let eye = Rect::from_center_size(
                                        Pos2::new(r.max.x - 40.0, r.center().y),
                                        EVec2::splat(22.0),
                                    );
                                    if icon_check(
                                        ui,
                                        eye,
                                        cvis,
                                        icons::visible(),
                                        icons::invisible(),
                                        ui.scope_id().with(("ceye", name, cid)),
                                        &cname,
                                    ) {
                                        child_toggle.push((name.clone(), cid));
                                    }
                                }
                            }
                        }
                        let rest = ui.available_rect_before_wrap();
                        if rest.height() > 0.0 {
                            let r = ui.allocate_rect(rest, Sense::click());
                            if r.clicked() {
                                act.push((-1, 0));
                            }
                            if r.secondary_clicked() {
                                empty_menu = true;
                            }
                        }
                    });
            },
            if show_tb { Some(&mut toolbar) } else { None },
        );
        act.extend(tb_act);
        for (group, cid) in child_toggle {
            self.with_coll(|c| {
                if let Some(it) = c.scene_mut(&group).and_then(|s| s.item_mut(cid)) {
                    it.visible = !it.visible;
                }
            });
        }
        let popup_id = ui.scope_id().with("src-ctx");
        if let Some(id) = ctx_menu_for {
            self.ctx_item = Some(id);
            egui::Popup::open_id(ui.ctx(), popup_id);
        }
        if empty_menu || add_menu {
            self.ctx_item = None;
            egui::Popup::open_id(ui.ctx(), popup_id);
        }
        let pos = self.popup_anchor(ui, add_menu || empty_menu || ctx_menu_for.is_some());
        egui::Popup::new(popup_id, ui.ctx().clone(), pos, ui.layer_id())
            .open_memory(None::<egui::SetOpenCommand>)
            .kind(egui::PopupKind::Menu)
            .layout(Layout::top_down_justified(Align::Min))
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                ui.set_min_width(180.0);
                match self.ctx_item {
                    Some(id) => self.item_menu(ui, id),
                    None => self.add_source_menu(ui, &scene),
                }
            });
        for (id, a) in act {
            match a {
                0 => {
                    self.selected_item = (id >= 0).then_some(id);
                    self.multi_sel = (id >= 0).then_some(vec![id]).unwrap_or_default();
                }
                9 => {
                    if let Some(p) = self.multi_sel.iter().position(|x| *x == id) {
                        self.multi_sel.remove(p);
                    } else {
                        if self.multi_sel.is_empty() {
                            if let Some(s) = self.selected_item {
                                self.multi_sel.push(s);
                            }
                        }
                        self.multi_sel.push(id);
                    }
                    self.selected_item = Some(id);
                }
                1 => {
                    self.selected_item = Some(id);
                    if let Some(n) = self.selected_source_name() {
                        self.open_props(&n);
                    }
                }
                3 => {
                    self.with_coll(|c| {
                        if let Some(s) = c.scene_mut(&scene) {
                            s.remove(id)
                        }
                    });
                    self.selected_item = None;
                }
                5 => {
                    self.with_coll(|c| c.scene_mut(&scene).map(|s| s.reorder(id, 1)));
                }
                6 => {
                    self.with_coll(|c| c.scene_mut(&scene).map(|s| s.reorder(id, -1)));
                }
                7 | 8 => {
                    self.with_coll(|c| {
                        if let Some(it) = c.scene_mut(&scene).and_then(|s| s.item_mut(id)) {
                            if a == 7 {
                                it.visible = !it.visible;
                            } else {
                                it.locked = !it.locked;
                            }
                        }
                    });
                }
                _ => {}
            }
        }
    }

    fn popup_anchor(&mut self, ui: &Ui, refresh: bool) -> Pos2 {
        if refresh {
            if let Some(p) = ui.ctx().pointer_latest_pos() {
                self.popup_pos = p;
            }
        }
        self.popup_pos
    }

    /// OBS' "+" menu: every source type, then "group".
    pub(super) fn add_source_menu(&mut self, ui: &mut Ui, scene: &str) {
        for (id, label) in ADDABLE {
            let label = *label;
            let b = egui::Button::image_and_text(icons::img(icons::for_source(id), 16.0), label);
            if ui.add(b).clicked() {
                self.add_source(id, label);
                ui.close();
            }
        }
        ui.separator();
        ui.menu_button(tr("Basic.SourceSelect.Accessible.Existing"), |ui| {
            let existing: Vec<(String, String)> = {
                let c = self.engine.shared.collection.lock();
                c.sources
                    .iter()
                    .filter(|s| {
                        s.kind == SourceKind::Input
                            || (s.kind == SourceKind::Scene && s.name != scene)
                    })
                    .map(|s| (s.name.clone(), s.id.clone()))
                    .collect()
            };
            for (n, id) in existing {
                if ui
                    .add(egui::Button::image_and_text(
                        icons::img(icons::for_source(&id), 16.0),
                        &n,
                    ))
                    .clicked()
                {
                    let scene = scene.to_string();
                    self.with_coll(|c| {
                        if let Some(s) = c.scene_mut(&scene) {
                            s.add(n.clone());
                        }
                    });
                    ui.close();
                }
            }
        });
    }

    // ------------------------------------------------------------ mixer

    /// OBS 33 vertical audio mixer: one strip per source with category
    /// header, name menu, dB label, vertical fader with ticks, stereo meter
    /// with dB scale, mute and monitor buttons.
    pub(super) fn mixer_dock(&mut self, ui: &mut Ui, rect: Rect) {
        let list: Vec<(Source, bool)> = {
            let c = self.engine.shared.collection.lock();
            let mut v: Vec<(Source, bool)> = c
                .global_audio
                .iter()
                .filter(|(_, s)| !super::editops::mixer_hidden(s))
                .map(|(_, s)| (s.clone(), true))
                .collect();
            if let Some(sc) = c.scene(&c.current_scene) {
                for it in &sc.items {
                    if let Some(s) = c.source(&it.source) {
                        if s.has_audio()
                            && !super::editops::mixer_hidden(s)
                            && !v.iter().any(|x| x.0.name == s.name)
                        {
                            v.push((s.clone(), false));
                        }
                    }
                }
            }
            v
        };
        let raw_levels = self.engine.shared.levels.lock().clone();
        // VolumeMeter: decay at MeterDecayRate dB/s, peak hold for 20 s
        let decay = self.engine.shared.profile.lock().meter_decay as f32;
        let now = Instant::now();
        let dt = self
            .meter_time
            .map(|t| now.duration_since(t).as_secs_f32())
            .unwrap_or(0.0)
            .min(0.5);
        self.meter_time = Some(now);
        let mut levels: std::collections::HashMap<String, Vec<(f32, f32)>> =
            std::collections::HashMap::new();
        for (name, pk) in &raw_levels {
            let st = self.meter_state.entry(name.clone()).or_default();
            st.resize(pk.len(), (f32::NEG_INFINITY, f32::NEG_INFINITY, now));
            let mut out = Vec::new();
            for (c, v) in pk.iter().enumerate() {
                let (disp, hold, at) = &mut st[c];
                *disp = if *v >= *disp {
                    *v
                } else {
                    (*disp - decay * dt).max(*v)
                };
                if *v >= *hold || now.duration_since(*at).as_secs_f32() > 20.0 {
                    *hold = *v;
                    *at = now;
                }
                out.push((*disp, *hold));
            }
            levels.insert(name.clone(), out);
        }
        let fader = self.fader;
        let mut changes: Vec<(String, Option<f32>, Option<bool>, Option<i64>)> = Vec::new();
        let mut menu: Vec<(String, u8)> = Vec::new();
        let mut tb_menu: Vec<(String, u8)> = Vec::new();
        let mut toolbar = |ui: &mut Ui| {
            if tool_button(ui, icons::cogs(), tr("Basic.AdvAudio"), true) {
                tb_menu.push((String::new(), 9));
            }
            if tool_button(ui, icons::dots_vert(), tr("MixerToolbarMenu"), true) {
                tb_menu.push((String::new(), 8));
            }
        };
        let show_tb = self.show_dock_toolbars;
        dock_with_bg(
            ui,
            rect,
            tr("Mixer"),
            BG_WINDOW(),
            |ui| {
                egui::ScrollArea::horizontal()
                    .id_salt("mixer")
                    .auto_shrink(false)
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing = EVec2::ZERO;
                        ui.horizontal_top(|ui| {
                            for (s, global) in &list {
                                let peaks = levels.get(&s.name).cloned().unwrap_or_default();
                                let colors = mixer_colors(&self.general);
                                let h = ui.available_height().max(200.0);
                                let (r, _) =
                                    ui.allocate_exact_size(EVec2::new(91.0, h), Sense::hover());
                                self.mixer_strip(
                                    ui,
                                    r,
                                    s,
                                    *global,
                                    &peaks,
                                    colors,
                                    fader,
                                    &mut changes,
                                    &mut menu,
                                );
                            }
                        });
                    });
            },
            if show_tb { Some(&mut toolbar) } else { None },
        );
        for (name, vol, mute, mon) in changes {
            self.with_coll(|c| {
                if let Some(src) = source_any_mut(c, &name) {
                    if let Some(v) = vol {
                        src.volume = v;
                    }
                    if let Some(m) = mute {
                        src.muted = m;
                    }
                    if let Some(m) = mon {
                        src.monitoring_type = m;
                    }
                }
            });
        }
        menu.extend(tb_menu);
        let popup_id = ui.scope_id().with("mixer-ctx");
        let mut open_now = false;
        for (name, a) in menu {
            match a {
                9 => self.adv_audio = true,
                _ => {
                    self.mixer_menu = Some(name);
                    open_now = true;
                    egui::Popup::open_id(ui.ctx(), popup_id);
                }
            }
        }
        let pos = self.popup_anchor(ui, open_now);
        egui::Popup::new(popup_id, ui.ctx().clone(), pos, ui.layer_id())
            .open_memory(None::<egui::SetOpenCommand>)
            .kind(egui::PopupKind::Menu)
            .layout(Layout::top_down_justified(Align::Min))
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                ui.set_min_width(180.0);
                let Some(name) = self.mixer_menu.clone() else {
                    return;
                };
                if name.is_empty() {
                    ui.menu_button("フェーダー曲線", |ui| {
                        ui.radio_value(&mut self.fader, FaderType::Cubic, "3次（既定）");
                        ui.radio_value(&mut self.fader, FaderType::Iec, "IEC 60268-18");
                        ui.radio_value(&mut self.fader, FaderType::Log, "対数");
                    });
                    if ui.button(tr("Basic.AdvAudio")).clicked() {
                        self.adv_audio = true;
                        ui.close();
                    }
                    return;
                }
                if ui.button(tr("Rename")).clicked() {
                    self.rename = Some((name.clone(), name.clone()));
                    ui.close();
                }
                ui.separator();
                if ui.button(tr("Filters")).clicked() {
                    self.filters = Some((name.clone(), None));
                    ui.close();
                }
                if ui.button(tr("Properties")).clicked() {
                    self.open_props(&name);
                    ui.close();
                }
                if ui.button(tr("Basic.MainMenu.Edit.AdvAudio")).clicked() {
                    self.adv_audio = true;
                    ui.close();
                }
                ui.separator();
                if ui.button(tr("Hide")).clicked() {
                    self.with_coll(|c| {
                        if let Some(s) = source_any_mut(c, &name) {
                            super::editops::set_mixer_hidden(s, true);
                        }
                    });
                    ui.close();
                }
                if ui.button(tr("UnhideAll")).clicked() {
                    self.with_coll(|c| {
                        for s in c.sources.iter_mut() {
                            super::editops::set_mixer_hidden(s, false);
                        }
                        for (_, s) in c.global_audio.iter_mut() {
                            super::editops::set_mixer_hidden(s, false);
                        }
                    });
                    ui.close();
                }
            });
    }

    #[allow(clippy::too_many_arguments)]
    fn mixer_strip(
        &self,
        ui: &mut Ui,
        r: Rect,
        s: &Source,
        global: bool,
        peaks: &[(f32, f32)],
        colors: [Color32; 6],
        fader: FaderType,
        changes: &mut Vec<(String, Option<f32>, Option<bool>, Option<i64>)>,
        menu: &mut Vec<(String, u8)>,
    ) {
        let p = ui.painter().clone();
        let x0 = r.min.x;
        let y0 = r.min.y;
        let strip = Rect::from_min_max(r.min, Pos2::new(r.max.x - 1.0, r.max.y));
        p.rect_filled(strip, 0.0, BG_BASE());
        p.line_segment(
            [
                Pos2::new(r.max.x - 0.5, r.min.y),
                Pos2::new(r.max.x - 0.5, r.max.y),
            ],
            Stroke::new(1.0, BORDER()),
        );
        // category header
        let head = Rect::from_min_size(Pos2::new(x0 + 1.0, y0 + 1.0), EVec2::new(88.0, 13.0));
        p.rect_filled(head, 0.0, hex_color(0x1A3278));
        p.text(
            head.center(),
            Align2::CENTER_CENTER,
            tr(if global {
                "Basic.AudioMixer.Category.Global"
            } else {
                "Basic.AudioMixer.Category.Active"
            }),
            FontId::new(10.0, theme::bold()),
            TEXT(),
        );
        // name + dropdown (VolumeName)
        let name_r = Rect::from_min_size(Pos2::new(x0 + 1.0, y0 + 15.0), EVec2::new(88.0, 20.0));
        let nr = ui.interact(
            name_r,
            ui.scope_id().with(("mxname", &s.name)),
            Sense::click(),
        );
        if nr.hovered() {
            p.rect(
                name_r,
                RADIUS,
                GREY3(),
                Stroke::new(1.0, GREY1()),
                StrokeKind::Inside,
            );
        }
        p.with_clip_rect(Rect::from_min_max(
            name_r.min,
            Pos2::new(name_r.max.x - 16.0, name_r.max.y),
        ))
        .text(
            Pos2::new(name_r.min.x + 4.0, name_r.center().y),
            Align2::LEFT_CENTER,
            &s.name,
            FontId::proportional(12.0),
            if s.muted { TEXT_MUTED() } else { TEXT() },
        );
        let a = Pos2::new(name_r.max.x - 9.0, name_r.center().y);
        p.add(egui::Shape::convex_polygon(
            vec![
                a + EVec2::new(-4.0, -2.0),
                a + EVec2::new(4.0, -2.0),
                a + EVec2::new(0.0, 2.5),
            ],
            TEXT(),
            Stroke::NONE,
        ));
        if nr.clicked() || nr.secondary_clicked() {
            menu.push((s.name.clone(), 0));
        }
        // dB label
        let db = obsr_core::audio::mul_to_db(s.volume);
        p.text(
            Pos2::new(x0 + 8.0, y0 + 45.0),
            Align2::LEFT_CENTER,
            if db.is_finite() {
                format!("{db:.1} dB")
            } else {
                "-inf dB".into()
            },
            FontId::proportional(10.0),
            TEXT_MUTED(),
        );
        // fader + ticks
        let top = y0 + 58.0;
        let bottom = (r.max.y - 34.0).max(top + 60.0);
        let cx = x0 + 24.5;
        for k in 0..=10 {
            let db = -6.0 * k as f32;
            let y = bottom - fader.db_to_def(db) * (bottom - top);
            p.line_segment(
                [Pos2::new(cx - 6.0, y), Pos2::new(cx + 6.0, y)],
                Stroke::new(1.0, GREY1()),
            );
        }
        let groove = Rect::from_min_max(Pos2::new(cx - 2.0, top), Pos2::new(cx + 2.0, bottom));
        let mut def = fader.db_to_def(db).clamp(0.0, 1.0);
        let sr = Rect::from_min_max(
            Pos2::new(cx - 10.0, top - 10.0),
            Pos2::new(cx + 10.0, bottom + 10.0),
        );
        let sresp = ui.interact(
            sr,
            ui.scope_id().with(("vol", &s.name)),
            Sense::click_and_drag(),
        );
        let mut changed = None;
        if sresp.dragged() || sresp.clicked() {
            if let Some(pp) = sresp.interact_pointer_pos() {
                def = ((bottom - pp.y) / (bottom - top)).clamp(0.0, 1.0);
                changed = Some(def);
            }
        }
        if sresp.hovered() {
            let sc = ui.input(|i| i.smooth_scroll_delta.y);
            if sc != 0.0 {
                def = (def + sc.signum() * 0.02).clamp(0.0, 1.0);
                changed = Some(def);
            }
        }
        if let Some(v) = changed {
            changes.push((
                s.name.clone(),
                Some(obsr_core::audio::db_to_mul(fader.def_to_db(v))),
                None,
                None,
            ));
        }
        let hy = bottom - def * (bottom - top);
        p.rect_filled(
            Rect::from_min_max(groove.min, Pos2::new(groove.max.x, hy)),
            2.0,
            BG_WINDOW(),
        );
        p.rect_filled(
            Rect::from_min_max(Pos2::new(groove.min.x, hy), groove.max),
            2.0,
            BLUE2,
        );
        let hc = if sresp.is_pointer_button_down_on() {
            WHITE3
        } else if sresp.hovered() {
            WHITE4
        } else {
            WHITE1
        };
        p.rect_filled(
            Rect::from_center_size(Pos2::new(cx, hy), EVec2::new(10.0, 20.0)),
            RADIUS,
            hc,
        );
        // meter (linear dB, 0 at the top) + scale
        let mtop = top;
        let mbot = bottom - 4.0;
        let ch = peaks.len().clamp(1, 2);
        let y_of = |db: f32| mbot - (mbot - mtop) * ((db + 60.0) / 60.0).clamp(0.0, 1.0);
        let (bg_n, bg_w, bg_e, fg_n, fg_w, fg_e) = if s.muted {
            (
                hex_color(0x646464),
                hex_color(0x828282),
                hex_color(0x414141),
                WHITE3,
                WHITE3,
                WHITE4,
            )
        } else {
            (
                colors[0], colors[1], colors[2], colors[3], colors[4], colors[5],
            )
        };
        for c in 0..ch {
            let bx = x0 + 37.0 + c as f32 * 7.0;
            let seg = |a: f32, b: f32, col: Color32| {
                p.rect_filled(
                    Rect::from_min_max(Pos2::new(bx, y_of(b)), Pos2::new(bx + 6.0, y_of(a))),
                    0.0,
                    col,
                );
            };
            seg(-60.0, -20.0, bg_n);
            seg(-20.0, -9.0, bg_w);
            seg(-9.0, 0.0, bg_e);
            let (pk, hold) = peaks
                .get(c)
                .copied()
                .unwrap_or((f32::NEG_INFINITY, f32::NEG_INFINITY));
            if hold > -60.0 {
                // peak hold indicator
                let hy = y_of(hold.min(0.0));
                let col = if hold > -9.0 {
                    fg_e
                } else if hold > -20.0 {
                    fg_w
                } else {
                    fg_n
                };
                p.line_segment(
                    [Pos2::new(bx, hy), Pos2::new(bx + 6.0, hy)],
                    Stroke::new(1.0, col),
                );
            }
            if pk > -60.0 {
                seg(-60.0, pk.min(-20.0), fg_n);
                if pk > -20.0 {
                    seg(-20.0, pk.min(-9.0), fg_w);
                }
                if pk > -9.0 {
                    seg(-9.0, pk.min(0.0), fg_e);
                }
            }
        }
        let lx = x0 + 37.0 + ch as f32 * 7.0;
        for k in 0..=10 {
            let db = -6 * k;
            let y = y_of(db as f32);
            p.line_segment(
                [Pos2::new(lx, y), Pos2::new(lx + 3.0, y)],
                Stroke::new(1.0, WHITE5),
            );
            p.text(
                Pos2::new(lx + 5.0, y),
                Align2::LEFT_CENTER,
                db.to_string(),
                FontId::new(8.0, theme::bold()),
                WHITE5,
            );
        }
        // mute / monitor buttons
        let by = r.max.y - 16.0;
        let mute_r = Rect::from_center_size(Pos2::new(x0 + 34.0, by), EVec2::splat(22.0));
        let mon_r = Rect::from_center_size(Pos2::new(x0 + 57.0, by), EVec2::splat(22.0));
        let mresp = ui
            .interact(
                mute_r,
                ui.scope_id().with(("mute", &s.name)),
                Sense::click(),
            )
            .on_hover_text(tr("Mute"));
        if mresp.hovered() {
            p.rect_filled(mute_r, RADIUS, GREY3());
        }
        icons::img(
            if s.muted {
                icons::mute()
            } else {
                icons::unmute()
            },
            16.0,
        )
        .tint(if s.muted { RED2 } else { Color32::WHITE })
        .paint_at(
            ui,
            Rect::from_center_size(mute_r.center(), EVec2::splat(16.0)),
        );
        if mresp.clicked() {
            changes.push((s.name.clone(), None, Some(!s.muted), None));
        }
        let monitoring = s.monitoring_type != 0;
        let oresp = ui
            .interact(mon_r, ui.scope_id().with(("mon", &s.name)), Sense::click())
            .on_hover_text(tr("Basic.AdvAudio.Monitoring"));
        if monitoring {
            p.rect_filled(mon_r, RADIUS, hex_color(0x1E8528));
        } else if oresp.hovered() {
            p.rect_filled(mon_r, RADIUS, GREY3());
        }
        icons::img(
            if monitoring {
                icons::headphones()
            } else {
                icons::headphones_off()
            },
            16.0,
        )
        .paint_at(
            ui,
            Rect::from_center_size(mon_r.center(), EVec2::splat(16.0)),
        );
        if oresp.clicked() {
            changes.push((
                s.name.clone(),
                None,
                None,
                Some(if monitoring { 0 } else { 2 }),
            ));
        }
    }

    // ------------------------------------------------------------ transitions

    pub(super) fn transitions_dock(&mut self, ui: &mut Ui, rect: Rect) {
        let (list, cur0, dur0) = {
            let c = self.engine.shared.collection.lock();
            (
                c.transitions.clone(),
                c.current_transition.clone(),
                c.transition_duration_ms,
            )
        };
        let (mut cur, mut dur) = (cur0.clone(), dur0);
        let mut add: Option<&'static str> = None;
        let mut remove = false;
        let mut props_open = false;
        let fixed = |t: &Transition| t.id == "cut_transition" || t.id == "fade_transition";
        let cur_fixed = list
            .iter()
            .find(|t| t.name == cur)
            .map(fixed)
            .unwrap_or(true);
        dock(
            ui,
            rect,
            tr("Basic.SceneTransitions"),
            |ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                ui.add_space(4.0);
                let w = ui.available_width() - 6.0;
                ui.horizontal(|ui| {
                    ui.add_space(3.0);
                    ui.spacing_mut().interact_size.y = 32.0;
                    egui::ComboBox::from_id_salt("transition")
                        .width(w)
                        .height(240.0)
                        .selected_text(transition_label(list.iter().find(|t| t.name == cur), &cur))
                        .show_ui(ui, |ui| {
                            for t in &list {
                                ui.selectable_value(
                                    &mut cur,
                                    t.name.clone(),
                                    transition_label(Some(t), &t.name),
                                );
                            }
                        });
                });
                ui.horizontal(|ui| {
                    ui.add_space(3.0);
                    ui.label(tr("Basic.TransitionDuration"));
                    let w = ui.available_width() - 3.0;
                    spin_box(ui, &mut dur, 50..=20000, 50, " ms", EVec2::new(w, 32.0));
                });
                ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    ui.add_space(2.0);
                    if tool_button(
                        ui,
                        icons::dots_vert(),
                        tr("Basic.TransitionProperties"),
                        true,
                    ) {
                        props_open = true;
                    }
                    if tool_button(ui, icons::trash(), tr("Basic.RemoveTransition"), !cur_fixed) {
                        remove = true;
                    }
                    let r = ui.allocate_ui(EVec2::new(28.0, 26.0), |ui| {
                        tool_button(ui, icons::plus(), tr("Basic.AddTransition"), true)
                    });
                    let pid = ui.scope_id().with("tr-add");
                    if r.inner {
                        egui::Popup::open_id(ui.ctx(), pid);
                    }
                    egui::Popup::menu(&r.response).id(pid).show(|ui| {
                        for (id, l) in props::TRANSITIONS {
                            if *id == "cut_transition" || *id == "fade_transition" {
                                continue;
                            }
                            if ui.button(*l).clicked() {
                                add = Some(id);
                                ui.close();
                            }
                        }
                    });
                });
            },
            None,
        );
        if let Some(id) = add {
            let label = props::TRANSITIONS
                .iter()
                .find(|(i, _)| *i == id)
                .map(|(_, l)| *l)
                .unwrap_or(id);
            let name = {
                let c = self.engine.shared.collection.lock();
                if c.transitions.iter().any(|t| t.name == label) {
                    (2..)
                        .map(|i| format!("{label} {i}"))
                        .find(|n| !c.transitions.iter().any(|t| &t.name == n))
                        .unwrap()
                } else {
                    label.to_string()
                }
            };
            let n2 = name.clone();
            self.with_coll(|c| {
                c.transitions.push(Transition {
                    id: id.to_string(),
                    name: n2.clone(),
                    settings: Default::default(),
                });
                c.current_transition = n2;
            });
            cur = name;
            self.transition_props = !props::params(id).is_empty();
        }
        if remove {
            let gone = cur.clone();
            self.with_coll(|c| {
                c.transitions.retain(|t| t.name != gone);
                c.current_transition = c
                    .transitions
                    .iter()
                    .find(|t| t.id == "fade_transition")
                    .map(|t| t.name.clone())
                    .unwrap_or_default();
            });
            return;
        }
        if props_open {
            self.transition_props = true;
        }
        if cur != cur0 || dur != dur0 {
            self.with_coll(|c| {
                c.current_transition = cur;
                c.transition_duration_ms = dur;
            });
        }
    }

    // ------------------------------------------------------------ controls

    pub(super) fn controls_dock(&mut self, ui: &mut Ui, rect: Rect) {
        let streaming = self.engine.is_active(OutputKind::Streaming);
        let recording = self.engine.is_active(OutputKind::Recording);
        let replay = self.engine.is_active(OutputKind::ReplayBuffer);
        let replay_enabled = self.engine.shared.profile.lock().replay_buffer_enabled;
        let studio = self.studio();
        let mut act: Vec<u8> = Vec::new();
        dock(
            ui,
            rect,
            tr("Basic.Main.Controls"),
            |ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                ui.add_space(4.0);
                let mut ui = ui.new_child(
                    UiBuilder::new()
                        .max_rect(
                            ui.available_rect_before_wrap()
                                .shrink2(EVec2::new(4.0, 0.0)),
                        )
                        .layout(Layout::top_down(Align::Min)),
                );
                let ui = &mut ui;
                ui.spacing_mut().item_spacing.y = 4.0;
                let w = ui.available_width();
                let big = |ui: &mut Ui, label: &str, active: bool, w: f32| -> bool {
                    control_button(ui, label, active, w)
                };
                if big(
                    ui,
                    tr(if streaming {
                        "Basic.Main.StopStreaming"
                    } else {
                        "Basic.Main.StartStreaming"
                    }),
                    streaming,
                    w,
                ) {
                    act.push(0);
                }
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    let bw = if recording { w - 36.0 } else { w };
                    if big(
                        ui,
                        tr(if recording {
                            "Basic.Main.StopRecording"
                        } else {
                            "Basic.Main.StartRecording"
                        }),
                        recording,
                        bw,
                    ) {
                        act.push(1);
                    }
                    let paused = self.engine.recording_paused();
                    if recording
                        && icon_square_button(
                            ui,
                            icons::media_pause(),
                            tr(if paused {
                                "Basic.Main.UnpauseRecording"
                            } else {
                                "Basic.Main.PauseRecording"
                            }),
                            paused,
                        )
                    {
                        act.push(9);
                    }
                });
                if replay_enabled || replay {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let bw = if replay { w - 36.0 } else { w };
                        if big(
                            ui,
                            tr(if replay {
                                "Basic.Main.StopReplayBuffer"
                            } else {
                                "Basic.Main.StartReplayBuffer"
                            }),
                            replay,
                            bw,
                        ) {
                            act.push(2);
                        }
                        if replay
                            && icon_square_button(
                                ui,
                                icons::save(),
                                tr("Basic.Main.SaveReplay"),
                                false,
                            )
                        {
                            act.push(3);
                        }
                    });
                }
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    let on = self.engine.virtualcam_active();
                    if big(
                        ui,
                        tr(if on {
                            "Basic.Main.StopVirtualCam"
                        } else {
                            "Basic.Main.StartVirtualCam"
                        }),
                        on,
                        w - 36.0,
                    ) {
                        act.push(4);
                    }
                    if icon_square_button(
                        ui,
                        icons::gear(),
                        tr("Basic.Main.VirtualCamConfig"),
                        false,
                    ) {
                        act.push(10);
                    }
                });
                if big(ui, tr("Basic.TogglePreviewProgramMode"), studio, w) {
                    act.push(5);
                }
                if big(ui, tr("Settings"), false, w) {
                    act.push(6);
                }
                if big(ui, tr("Exit"), false, w) {
                    act.push(7);
                }
            },
            None,
        );
        for a in act {
            match a {
                0 => self.toggle_output(OutputKind::Streaming),
                1 => self.toggle_output(OutputKind::Recording),
                2 => self.toggle_output(OutputKind::ReplayBuffer),
                3 => {
                    if let Err(e) = self.engine.save_replay() {
                        self.msg(e);
                    }
                }
                4 => {
                    if self.engine.virtualcam_active() {
                        self.engine.stop_virtualcam();
                    } else if let Err(e) = self.engine.start_virtualcam() {
                        self.msg(e);
                    }
                }
                5 => {
                    self.engine
                        .shared
                        .studio_mode
                        .store(!studio, Ordering::Relaxed);
                    if studio {
                        self.with_coll(|c| c.current_scene = c.current_program_scene.clone());
                    }
                }
                6 => self.open_settings(),
                7 => ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close),
                10 => self.msg(
                    "仮想カメラの出力: プログラム（出力解像度・FPS は 設定 → 映像 に従います）",
                ),
                9 => {
                    let p = self.engine.recording_paused();
                    self.engine.set_recording_paused(!p);
                }
                _ => {}
            }
        }
    }

    // ------------------------------------------------------------ context bar

    /// The source toolbar under the preview (OBSBasic contextContainer).
    pub(super) fn context_bar(&mut self, ui: &mut Ui) {
        let name = self.selected_source_name();
        let src = name.as_deref().and_then(|n| self.find_source(n));
        ui.spacing_mut().item_spacing.x = 8.0;
        ui.add_space(4.0);
        // fixed-width label area like OBS (the buttons do not move)
        ui.allocate_ui_with_layout(
            EVec2::new(200.0, 32.0),
            Layout::left_to_right(Align::Center),
            |ui| match &src {
                None => {
                    ui.label(tr("ContextBar.NoSelectedSource"));
                }
                Some(s) => {
                    ui.add(icons::img(icons::for_source(&s.id), 16.0));
                    ui.add(egui::Label::new(&s.name).truncate());
                }
            },
        );
        let enabled = src.is_some();
        let bordered = |ui: &mut Ui, icon: egui::ImageSource<'static>, label: &str| -> bool {
            let b = egui::Button::image_and_text(icons::img(icon, 16.0), label)
                .min_size(EVec2::new(92.0, 32.0))
                .fill(BG_BASE())
                .stroke(Stroke::new(1.0, GREY4()));
            ui.add_enabled(enabled, b).clicked()
        };
        if bordered(ui, icons::gear(), tr("Properties")) {
            if let Some(s) = &src {
                self.open_props(&s.name);
            }
        }
        if bordered(ui, icons::filter(), tr("Filters")) {
            if let Some(s) = &src {
                self.filters = Some((s.name.clone(), None));
            }
        }
        if let Some(s) = &src {
            ui.add_space(4.0);
            self.context_quick(ui, s);
        }
    }

    /// Preview zoom controls under the preview (OBS 32+).
    pub(super) fn zoom_bar(&mut self, ui: &mut Ui, rect: Rect) {
        let mut ui = ui.new_child(
            UiBuilder::new()
                .max_rect(rect)
                .layout(Layout::left_to_right(Align::Center))
                .id_salt("zoombar"),
        );
        let ui = &mut ui;
        ui.spacing_mut().item_spacing.x = 0.0;
        let small = FontId::proportional(9.5);
        let sep = |ui: &mut Ui| {
            let (r, _) =
                ui.allocate_exact_size(EVec2::new(1.0, rect.height() - 4.0), Sense::hover());
            ui.painter().rect_filled(r, 0.0, BG_BASE());
        };
        let btn = |ui: &mut Ui, w: f32, text: &str| -> egui::Response {
            let (r, resp) = ui.allocate_exact_size(EVec2::new(w, rect.height()), Sense::click());
            if resp.hovered() {
                ui.painter().rect_filled(r.shrink(1.0), 2.0, GREY3());
            }
            ui.painter().text(
                r.center(),
                Align2::CENTER_CENTER,
                text,
                FontId::proportional(9.5),
                TEXT(),
            );
            resp
        };
        let (mr, mresp) = ui.allocate_exact_size(EVec2::new(26.0, rect.height()), Sense::click());
        ui.painter().rect_stroke(
            Rect::from_center_size(mr.center(), EVec2::new(18.0, 12.0)),
            0.0,
            Stroke::new(1.0, WHITE5),
            StrokeKind::Inside,
        );
        ui.painter().line_segment(
            [
                mr.center() - EVec2::new(4.0, 0.0),
                mr.center() + EVec2::new(4.0, 0.0),
            ],
            Stroke::new(1.0, TEXT()),
        );
        let scale = self.preview_scale;
        if mresp.clicked() {
            self.preview_zoom = Some((scale / 1.1).max(0.05));
        }
        let (pr, _) = ui.allocate_exact_size(EVec2::new(50.0, rect.height()), Sense::hover());
        ui.painter().text(
            pr.center(),
            Align2::CENTER_CENTER,
            format!("{:.0}%", scale * 100.0),
            small.clone(),
            TEXT_MUTED(),
        );
        if btn(ui, 24.0, "+").clicked() {
            self.preview_zoom = Some((scale * 1.1).min(10.0));
        }
        sep(ui);
        let label = if self.preview_zoom.is_none() {
            tr("Basic.MainMenu.Edit.Scale.Window").to_string()
        } else {
            tr("Basic.MainMenu.Edit.Scale.Manual")
                .replace("%1x%2", "")
                .replace("()", "")
                .trim()
                .to_string()
        };
        let lw = ui.fonts_mut(|f| {
            f.layout_no_wrap(label.clone(), small.clone(), TEXT())
                .size()
                .x
        }) + 16.0;
        let (lr, _) = ui.allocate_exact_size(EVec2::new(lw, rect.height()), Sense::hover());
        ui.painter().text(
            lr.center(),
            Align2::CENTER_CENTER,
            &label,
            small,
            TEXT_MUTED(),
        );
        sep(ui);
        let dr = btn(ui, 26.0, "▼");
        let pid = ui.scope_id().with("zoom-menu");
        if dr.clicked() {
            egui::Popup::open_id(ui.ctx(), pid);
        }
        let (cw, ch, ow, oh) = {
            let p = self.engine.shared.profile.lock();
            (p.base_width, p.base_height, p.output_width, p.output_height)
        };
        egui::Popup::menu(&dr).id(pid).show(|ui| {
            if ui
                .radio(
                    self.preview_zoom.is_none(),
                    tr("Basic.MainMenu.Edit.Scale.Window"),
                )
                .clicked()
            {
                self.preview_zoom = None;
                ui.close();
            }
            let canvas = trf(
                "Basic.MainMenu.Edit.Scale.Canvas",
                &[&cw.to_string(), &ch.to_string()],
            );
            if ui.radio(self.preview_zoom == Some(1.0), canvas).clicked() {
                self.preview_zoom = Some(1.0);
                ui.close();
            }
            let out = trf(
                "Basic.MainMenu.Edit.Scale.Output",
                &[&ow.to_string(), &oh.to_string()],
            );
            let os = ow as f32 / cw.max(1) as f32;
            if ui.radio(self.preview_zoom == Some(os), out).clicked() {
                self.preview_zoom = Some(os);
                ui.close();
            }
            ui.separator();
            if ui
                .button(tr("Basic.MainMenu.Edit.Scale.ResetZoom"))
                .clicked()
            {
                self.preview_zoom = None;
                ui.close();
            }
        });
        // horizontal preview scroll bar track
        let rest = ui.available_rect_before_wrap();
        if rest.width() > 20.0 {
            let track = Rect::from_min_max(
                Pos2::new(rest.min.x + 2.0, rect.min.y + 2.0),
                Pos2::new(rest.max.x - 16.0, rect.max.y - 2.0),
            );
            ui.painter()
                .rect_stroke(track, 0.0, Stroke::new(1.0, BG_BASE()), StrokeKind::Inside);
        }
    }

    /// Source-specific quick controls (frontend/components/*-toolbar).
    fn context_quick(&mut self, ui: &mut Ui, s: &Source) {
        match s.id.as_str() {
            "monitor_capture" => {
                ui.label("ディスプレイ");
                if self.monitors.is_empty() {
                    self.monitors = capture::monitors();
                }
                let cur = s.setting_str("monitor_id").unwrap_or("").to_string();
                let label = self
                    .monitors
                    .iter()
                    .find(|m| m.device == cur)
                    .map(|m| format!("{} ({}x{})", m.device, m.width, m.height))
                    .unwrap_or_else(|| "既定".into());
                let mut pick = None;
                egui::ComboBox::from_id_salt("ctx-mon")
                    .selected_text(label)
                    .show_ui(ui, |ui| {
                        for (i, m) in self.monitors.iter().enumerate() {
                            if ui
                                .selectable_label(
                                    m.device == cur,
                                    format!("{} ({}x{})", m.device, m.width, m.height),
                                )
                                .clicked()
                            {
                                pick = Some((i, m.device.clone()));
                            }
                        }
                    });
                if let Some((i, d)) = pick {
                    let n = s.name.clone();
                    self.with_coll(|c| {
                        if let Some(x) = source_any_mut(c, &n) {
                            x.settings.insert("monitor_id".into(), d.into());
                            x.settings.insert("monitor".into(), (i as i64).into());
                        }
                    });
                }
            }
            "wasapi_input_capture" | "wasapi_output_capture" => {
                ui.label("デバイス");
                let input = s.id == "wasapi_input_capture";
                if self.in_devices.is_empty() && self.out_devices.is_empty() {
                    self.in_devices = wasapi::devices(false);
                    self.out_devices = wasapi::devices(true);
                }
                let devs = if input {
                    self.in_devices.clone()
                } else {
                    self.out_devices.clone()
                };
                let cur = s.setting_str("device_id").unwrap_or("default").to_string();
                let label = if cur == "default" {
                    "既定".to_string()
                } else {
                    devs.iter()
                        .find(|d| d.id == cur)
                        .map(|d| d.name.clone())
                        .unwrap_or(cur.clone())
                };
                let mut pick = None;
                egui::ComboBox::from_id_salt("ctx-dev")
                    .width(240.0)
                    .selected_text(label)
                    .show_ui(ui, |ui| {
                        if ui.selectable_label(cur == "default", "既定").clicked() {
                            pick = Some("default".to_string());
                        }
                        for d in &devs {
                            if ui.selectable_label(d.id == cur, &d.name).clicked() {
                                pick = Some(d.id.clone());
                            }
                        }
                    });
                if let Some(d) = pick {
                    let n = s.name.clone();
                    self.with_coll(|c| {
                        if let Some(x) = source_any_mut(c, &n) {
                            x.settings.insert("device_id".into(), d.into());
                        }
                    });
                }
            }
            id if id.starts_with("text_gdiplus") || id.starts_with("text_ft2") => {
                let mut text = s.setting_str("text").unwrap_or("").to_string();
                ui.label("テキスト");
                if ui
                    .add(egui::TextEdit::singleline(&mut text).desired_width(260.0))
                    .changed()
                {
                    let n = s.name.clone();
                    self.with_coll(|c| {
                        if let Some(x) = source_any_mut(c, &n) {
                            x.settings.insert("text".into(), text.into());
                        }
                    });
                }
            }
            id if id.starts_with("color_source") => {
                let col = s
                    .settings
                    .get("color")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0xFFD1D1D1) as u32;
                let mut c32 = Color32::from_rgba_unmultiplied(
                    col as u8,
                    (col >> 8) as u8,
                    (col >> 16) as u8,
                    (col >> 24) as u8,
                );
                ui.label("色");
                if ui.color_edit_button_srgba(&mut c32).changed() {
                    let v = (c32.a() as u32) << 24
                        | (c32.b() as u32) << 16
                        | (c32.g() as u32) << 8
                        | c32.r() as u32;
                    let n = s.name.clone();
                    self.with_coll(|c| {
                        if let Some(x) = source_any_mut(c, &n) {
                            x.settings.insert("color".into(), (v as i64).into());
                        }
                    });
                }
            }
            "ffmpeg_source" => {
                for (icon, key, a) in [
                    (
                        icons::media_restart(),
                        "ContextBar.MediaControls.RestartMedia",
                        "restart",
                    ),
                    (
                        icons::media_play(),
                        "ContextBar.MediaControls.PlayMedia",
                        "play",
                    ),
                    (
                        icons::media_stop(),
                        "ContextBar.MediaControls.StopMedia",
                        "stop",
                    ),
                ] {
                    if ui
                        .add(egui::Button::image(icons::img(icon, 14.0)))
                        .on_hover_text(tr(key))
                        .clicked()
                    {
                        self.engine.media_control(&s.name, a);
                    }
                }
            }
            _ => {}
        }
    }

    // ------------------------------------------------------------ status bar

    pub(super) fn status_bar(&mut self, ui: &mut Ui) {
        let st = self.engine.shared.stats.lock().clone();
        let cpu = self.cpu.sample();
        ui.horizontal_centered(|ui| {
            if let Some((m, t)) = &self.message {
                if t.elapsed() < Duration::from_secs(10) {
                    ui.add_space(4.0);
                    ui.label(m);
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let seg = |ui: &mut Ui, add: &mut dyn FnMut(&mut Ui)| {
                    ui.add_space(10.0);
                    add(ui);
                    ui.add_space(10.0);
                    let r = ui.max_rect();
                    let x = ui.cursor().min.x;
                    ui.painter().line_segment(
                        [Pos2::new(x, r.min.y + 3.0), Pos2::new(x, r.max.y - 3.0)],
                        Stroke::new(1.0, BORDER()),
                    );
                };
                seg(ui, &mut |ui| {
                    ui.label(format!("{:.2} / {:.2} FPS", st.fps, self.target_fps));
                });
                seg(ui, &mut |ui| {
                    ui.label(format!("CPU: {:.1}%", cpu));
                });
                seg(ui, &mut |ui| {
                    let shown = match (st.recording_since, st.recording_paused_at) {
                        (Some(s), Some(at)) => Some(s + now_ns().saturating_sub(at)),
                        (s, _) => s,
                    };
                    ui.label(fmt_time(shown));
                    let rec = st.recording_since.is_some();
                    ui.add(icons::img(
                        if st.recording_paused_at.is_some() {
                            icons::rec_pause()
                        } else if rec {
                            icons::rec_active()
                        } else {
                            icons::rec_inactive()
                        },
                        16.0,
                    ));
                });
                seg(ui, &mut |ui| {
                    ui.label(fmt_time(st.streaming_since));
                    let live = st.streaming_since.is_some();
                    ui.add(icons::img(
                        if live {
                            icons::stream_active()
                        } else {
                            icons::stream_inactive()
                        },
                        16.0,
                    ));
                });
                if st.streaming_since.is_some() {
                    seg(ui, &mut |ui| {
                        ui.label(format!("{} kbps", st.stream_kbps));
                        ui.add(icons::img(icons::net_excellent(), 16.0));
                    });
                }
                if st.skipped_frames > 0 && st.total_frames > 0 {
                    let pct = st.skipped_frames as f64 * 100.0 / st.total_frames as f64;
                    seg(ui, &mut |ui| {
                        ui.label(trf(
                            "DroppedFrames",
                            &[&st.skipped_frames.to_string(), &format!("{pct:.1}")],
                        ));
                    });
                }
            });
        });
    }
}

fn hex_color(c: u32) -> Color32 {
    Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8)
}

fn scene_base_name() -> String {
    tr("Basic.Main.DefaultSceneName.Text")
        .replace("%1", "")
        .trim()
        .to_string()
}

fn transition_label(t: Option<&Transition>, name: &str) -> String {
    match t {
        Some(t) if t.id == "cut_transition" && t.name == "Cut" => "カット".to_string(),
        Some(t) if t.id == "fade_transition" && t.name == "Fade" => "フェード".to_string(),
        _ => name.to_string(),
    }
}

/// #streamButton etc: full-width QPushButton, primary blue when active.
fn control_button(ui: &mut Ui, label: &str, active: bool, w: f32) -> bool {
    let (rect, resp) = ui.allocate_exact_size(EVec2::new(w, 32.0), Sense::click());
    let (fill, stroke) = if resp.is_pointer_button_down_on() {
        (GREY7(), GREY1())
    } else if active && resp.hovered() {
        (PRIMARY_LIGHT(), PRIMARY_LIGHTER())
    } else if active {
        (PRIMARY(), PRIMARY_LIGHT())
    } else if resp.hovered() {
        (GREY3(), GREY1())
    } else {
        (GREY4(), GREY4())
    };
    ui.painter().rect(
        rect,
        RADIUS,
        fill,
        Stroke::new(1.0, stroke),
        StrokeKind::Inside,
    );
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(FONT_BASE()),
        TEXT(),
    );
    resp.clicked()
}

fn icon_square_button(
    ui: &mut Ui,
    icon: egui::ImageSource<'static>,
    tip: &str,
    active: bool,
) -> bool {
    let (rect, resp) = ui.allocate_exact_size(EVec2::new(32.0, 32.0), Sense::click());
    let resp = resp.on_hover_text(tip);
    let (fill, stroke) = if resp.is_pointer_button_down_on() {
        (GREY7(), GREY1())
    } else if active {
        (PRIMARY(), PRIMARY_LIGHT())
    } else if resp.hovered() {
        (GREY3(), GREY1())
    } else {
        (GREY4(), GREY4())
    };
    ui.painter().rect(
        rect,
        RADIUS,
        fill,
        Stroke::new(1.0, stroke),
        StrokeKind::Inside,
    );
    icons::img(icon, 16.0).paint_at(
        ui,
        Rect::from_center_size(rect.center(), EVec2::splat(16.0)),
    );
    resp.clicked()
}

pub(super) fn open_url(url: &str) -> std::io::Result<std::process::Child> {
    std::process::Command::new("explorer").arg(url).spawn()
}

/// Process CPU usage like OBS' status bar (all cores = 100%).
pub(super) struct CpuMeter {
    last: Option<(Instant, u64)>,
    value: f64,
}

impl CpuMeter {
    pub fn new() -> Self {
        Self {
            last: None,
            value: 0.0,
        }
    }

    pub fn sample(&mut self) -> f64 {
        let now = Instant::now();
        let busy = obsr_win::engine::process_cpu_time_100ns();
        match self.last {
            Some((t, b)) if now.duration_since(t) >= Duration::from_millis(500) => {
                let cores = std::thread::available_parallelism()
                    .map(|n| n.get())
                    .unwrap_or(1) as f64;
                let wall = now.duration_since(t).as_secs_f64() * 1e7;
                self.value =
                    ((busy.saturating_sub(b)) as f64 / wall / cores * 100.0).clamp(0.0, 100.0);
                self.last = Some((now, busy));
            }
            None => self.last = Some((now, busy)),
            _ => {}
        }
        self.value
    }
}

/// QSpinBox (Yami): value left-aligned, up/down buttons on the right.
/// Drag or scroll to change, click the text to type.
pub(super) fn spin_box(
    ui: &mut Ui,
    value: &mut u32,
    range: std::ops::RangeInclusive<u32>,
    step: u32,
    suffix: &str,
    size: EVec2,
) -> bool {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let id = resp.id.with("edit");
    let mut changed = false;
    let editing = ui.data(|d| d.get_temp::<String>(id));
    let btn_w = 20.0;
    let text_r = Rect::from_min_max(rect.min, Pos2::new(rect.max.x - btn_w, rect.max.y));
    let up_r = Rect::from_min_max(
        Pos2::new(rect.max.x - btn_w, rect.min.y),
        Pos2::new(rect.max.x, rect.center().y),
    );
    let dn_r = Rect::from_min_max(Pos2::new(rect.max.x - btn_w, rect.center().y), rect.max);
    let p = ui.painter().clone();
    let border = if resp.hovered() || editing.is_some() {
        GREY1()
    } else {
        GREY4()
    };
    p.rect(
        rect,
        RADIUS,
        GREY4(),
        Stroke::new(1.0, border),
        StrokeKind::Inside,
    );
    let clamp = |v: i64| v.clamp(*range.start() as i64, *range.end() as i64) as u32;
    if let Some(mut text) = editing {
        let mut child =
            ui.new_child(UiBuilder::new().max_rect(text_r.shrink2(EVec2::new(6.0, 4.0))));
        let te = child.add(
            egui::TextEdit::singleline(&mut text)
                .frame(egui::Frame::NONE)
                .desired_width(text_r.width() - 12.0),
        );
        te.request_focus();
        let done = te.lost_focus() || ui.input(|i| i.key_pressed(egui::Key::Enter));
        if done {
            if let Ok(v) = text
                .trim()
                .trim_end_matches(suffix.trim())
                .trim()
                .parse::<i64>()
            {
                *value = clamp(v);
                changed = true;
            }
            ui.data_mut(|d| d.remove::<String>(id));
        } else {
            ui.data_mut(|d| d.insert_temp(id, text));
        }
    } else {
        p.text(
            Pos2::new(text_r.min.x + 10.0, text_r.center().y),
            Align2::LEFT_CENTER,
            format!("{value}{suffix}"),
            FontId::proportional(FONT_BASE()),
            TEXT(),
        );
        if resp.clicked() {
            if let Some(pos) = resp.interact_pointer_pos() {
                if up_r.contains(pos) {
                    *value = clamp(*value as i64 + step as i64);
                    changed = true;
                } else if dn_r.contains(pos) {
                    *value = clamp(*value as i64 - step as i64);
                    changed = true;
                } else {
                    ui.data_mut(|d| d.insert_temp(id, value.to_string()));
                }
            }
        }
        if resp.dragged() {
            let d = resp.drag_delta().x - resp.drag_delta().y;
            if d != 0.0 {
                *value = clamp(*value as i64 + (d * step as f32 / 5.0) as i64);
                changed = true;
            }
        }
        if resp.hovered() {
            let s = ui.input(|i| i.smooth_scroll_delta.y);
            if s != 0.0 {
                *value = clamp(*value as i64 + s.signum() as i64 * step as i64);
                changed = true;
            }
        }
    }
    for (r, icon) in [(up_r, icons::up()), (dn_r, icons::down())] {
        let hov = ui.rect_contains_pointer(r);
        if hov {
            p.rect_filled(r.shrink(1.0), 2.0, GREY3());
        }
        icons::img(icon, 10.0).paint_at(ui, Rect::from_center_size(r.center(), EVec2::splat(10.0)));
    }
    changed
}

/// Mixer meter colours (background green/yellow/red, active green/yellow/red),
/// with Settings → Accessibility overrides.
pub(super) fn mixer_colors(g: &crate::paths::GeneralSettings) -> [Color32; 6] {
    if !g.a11y_override {
        return [GREEN5, YELLOW5, RED5, GREEN2, YELLOW2, RED2];
    }
    let c = |i: usize| {
        let v = g.a11y_colors[i];
        Color32::from_rgb(
            (v & 0xff) as u8,
            (v >> 8 & 0xff) as u8,
            (v >> 16 & 0xff) as u8,
        )
    };
    [c(3), c(4), c(5), c(6), c(7), c(8)]
}
