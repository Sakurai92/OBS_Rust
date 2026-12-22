//! View menu (OBSBasic "表示(V)"): fullscreen interface, docks (lock /
//! reset / visibility), toolbars, source icons, status bar, multiview and
//! fullscreen projectors on a chosen monitor.

use super::App;
use eframe::egui;
use serde::{Deserialize, Serialize};

/// Built-in docks in OBS' default order.
pub const DOCKS: [&str; 5] = [
    "シーン",
    "ソース",
    "音声ミキサー",
    "シーントランジション",
    "コントロール",
];

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ViewPrefs {
    pub docks: [bool; 5],
    pub docks_locked: bool,
    /// docks at the sides take the full height (SideDocks)
    pub side_docks: bool,
    pub dock_height: f32,
    pub status_bar: bool,
    /// ソースツールバー (context bar)
    pub source_toolbar: bool,
    /// リストボックスのツールバー (+ / − / ⚙ … under the lists)
    pub listbox_toolbars: bool,
    pub source_icons: bool,
    /// audio mixer vertical layout (BasicWindow VerticalVolControl)
    pub mixer_vertical: bool,
    /// BasicWindow MixerShowHidden / MixerShowInactive / MixerKeep…Last
    pub mixer_show_hidden: bool,
    pub mixer_show_inactive: bool,
    pub mixer_hidden_last: bool,
    pub mixer_inactive_last: bool,
    /// scenes dock grid mode (BasicWindow gridMode)
    pub scene_grid: bool,
}

impl Default for ViewPrefs {
    fn default() -> Self {
        Self {
            docks: [true; 5],
            docks_locked: false,
            side_docks: true,
            dock_height: 250.0,
            status_bar: true,
            source_toolbar: true,
            listbox_toolbars: true,
            source_icons: true,
            mixer_vertical: true,
            mixer_show_hidden: false,
            mixer_show_inactive: false,
            mixer_hidden_last: false,
            mixer_inactive_last: false,
            scene_grid: false,
        }
    }
}

fn path() -> std::path::PathBuf {
    crate::paths::rust_root().join("view.json")
}

impl ViewPrefs {
    pub fn load() -> Self {
        std::fs::read_to_string(path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }
    pub fn save(&self) {
        if let Ok(s) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(path(), s);
        }
    }
}

/// A monitor as a logical rectangle (x, y, w, h in points).
pub type MonRect = [f32; 4];

/// Monitors for the fullscreen projector menus: ("ディスプレイ N: WxH @ X,Y", rect).
pub fn monitors(ppp: f32) -> Vec<(String, MonRect)> {
    obsr_win::capture::monitors()
        .into_iter()
        .enumerate()
        .map(|(i, m)| {
            let (x, y) = obsr_win::capture::monitor_origin(m.handle);
            let label = format!(
                "ディスプレイ {}: {}x{} @ {},{}{}",
                i + 1,
                m.width,
                m.height,
                x,
                y,
                if m.primary { " (プライマリ)" } else { "" }
            );
            (
                label,
                [
                    x as f32 / ppp,
                    y as f32 / ppp,
                    m.width as f32 / ppp,
                    m.height as f32 / ppp,
                ],
            )
        })
        .collect()
}

/// Monitor submenu; returns the chosen monitor.
pub fn monitor_menu(ui: &mut egui::Ui, title: &str) -> Option<MonRect> {
    let mut out = None;
    ui.menu_button(title, |ui| {
        for (l, r) in monitors(ui.ctx().pixels_per_point()) {
            if ui.button(l).clicked() {
                out = Some(r);
                ui.close();
            }
        }
    });
    out
}

/// Apply a fullscreen-on-monitor placement to a projector viewport.
pub fn place(b: egui::ViewportBuilder, m: Option<&MonRect>) -> egui::ViewportBuilder {
    match m {
        Some(r) => b
            .with_position([r[0], r[1]])
            .with_inner_size([r[2], r[3]])
            .with_decorations(false)
            .with_fullscreen(true),
        None => b,
    }
}

impl App {
    pub(super) fn view_menu(&mut self, ui: &mut egui::Ui) {
        let fs = ui.ctx().input(|i| i.viewport().fullscreen.unwrap_or(false));
        let mut f = fs;
        if ui
            .add(egui::Checkbox::new(&mut f, "全画面インターフェイス"))
            .clicked()
        {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::Fullscreen(f));
            ui.close();
        }
        ui.label(egui::RichText::new("F11").weak().small());
        ui.separator();
        let mut changed = false;
        ui.menu_button("ツールバー(T)", |ui| {
            changed |= ui
                .checkbox(&mut self.view.listbox_toolbars, "ドック ツールバー")
                .changed();
            changed |= ui
                .checkbox(&mut self.view.source_toolbar, "ソース ツールバー")
                .changed();
        });
        changed |= ui
            .checkbox(&mut self.view.source_icons, "ソース アイコン(I)")
            .changed();
        changed |= ui
            .checkbox(&mut self.view.status_bar, "ステータスバー(S)")
            .changed();
        ui.separator();
        if let Some(m) = monitor_menu(ui, "マルチビュー (全画面)") {
            self.fullscreen.insert("multiview".into(), m);
            self.mv.open = true;
        }
        if ui.button("マルチビュー (ウィンドウ)").clicked() {
            self.fullscreen.remove("multiview");
            self.mv.open = true;
            ui.close();
        }
        ui.separator();
        if ui.button("統計").clicked() {
            self.stats.open = true;
            ui.close();
        }
        if changed {
            self.view.save();
        }
    }

    /// F11 toggles the fullscreen interface (OBSBasic actionFullscreenInterface).
    pub(super) fn view_tick(&mut self, ctx: &egui::Context) {
        if !ctx.egui_wants_keyboard_input()
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F11))
        {
            let fs = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!fs));
        }
    }

    /// Open a preview/program projector fullscreen on a monitor.
    pub(super) fn open_fullscreen_projector(&mut self, program: bool, m: MonRect) {
        let id = self.next_projector;
        self.next_projector += 1;
        self.projectors.push((id, program));
        self.fullscreen.insert(format!("projector:{id}"), m);
    }
}

/// Icon per source type (OBS' source icons in the sources list / context bar).
pub fn source_icon(id: &str) -> &'static str {
    match id {
        "scene" => "🎬",
        "group" => "📁",
        "monitor_capture" => "🖥",
        "window_capture" => "▭",
        "game_capture" => "🎮",
        "dshow_input" => "📷",
        "wasapi_input_capture" => "🎤",
        "wasapi_output_capture" | "wasapi_process_output_capture" => "🔊",
        "image_source" | "slideshow" | "slideshow_v2" => "🖼",
        "color_source" | "color_source_v3" => "🎨",
        "browser_source" => "🌐",
        "ffmpeg_source" | "vlc_source" => "🎞",
        x if x.starts_with("text_") => "🔤",
        _ => "❔",
    }
}

impl App {
    /// ソースツールバー (OBSBasic context bar / source-toolbar/*): type-specific
    /// quick controls for the selected source plus Properties / Filters.
    pub(super) fn source_toolbar(&mut self, ui: &mut egui::Ui) {
        let sel = self.selected_source_name().and_then(|n| {
            let c = self.engine.shared.collection.lock();
            c.source(&n).map(|s| (n, s.id.clone(), s.settings.clone()))
        });
        egui::Panel::bottom("source_toolbar").show(ui, |ui| {
            let Some((name, id, settings)) = sel else {
                ui.horizontal(|ui| {
                    ui.weak("ソースが選択されていません");
                });
                return;
            };
            let mut set: Vec<(String, serde_json::Value)> = Vec::new();
            ui.horizontal(|ui| {
                if self.view.source_icons {
                    ui.label(source_icon(&id));
                }
                ui.add(egui::Label::new(egui::RichText::new(&name).strong()).truncate());
                ui.separator();
                let st = |k: &str| {
                    settings
                        .get(k)
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string()
                };
                match id.as_str() {
                    x if x == "ffmpeg_source" || x == "vlc_source" || x.starts_with("slideshow") => {
                        if let Some(m) = self.engine.shared.media(&name) {
                            if super::media_controls(ui, &m, &mut self.general.media_countdown) {
                                self.general.save();
                            }
                        }
                    }
                    x if x.starts_with("text_") => {
                        ui.label("テキスト");
                        let mut t = st("text");
                        if ui
                            .add(egui::TextEdit::singleline(&mut t).desired_width(320.0))
                            .changed()
                        {
                            set.push(("text".into(), t.into()));
                        }
                    }
                    "color_source" | "color_source_v3" => {
                        ui.label("色");
                        let v = settings
                            .get("color")
                            .and_then(|v| v.as_i64())
                            .unwrap_or(obsr_core::source::color_source_defaults(&id).0 as i64) as u32;
                        let mut c = egui::Color32::from_rgba_unmultiplied(
                            v as u8,
                            (v >> 8) as u8,
                            (v >> 16) as u8,
                            (v >> 24) as u8,
                        );
                        if ui.color_edit_button_srgba(&mut c).changed() {
                            let n = c.r() as u32
                                | (c.g() as u32) << 8
                                | (c.b() as u32) << 16
                                | (c.a() as u32) << 24;
                            set.push(("color".into(), (n as i64).into()));
                        }
                    }
                    "image_source" => {
                        ui.label("画像ファイル");
                        let f = st("file");
                        ui.add(
                            egui::Label::new(if f.is_empty() {
                                "(なし)".to_string()
                            } else {
                                f
                            })
                            .truncate(),
                        );
                        if ui.button("参照").clicked() {
                            if let Some(p) = rfd::FileDialog::new()
                                .add_filter(
                                    "画像",
                                    &[
                                        "png", "jpg", "jpeg", "bmp", "tga", "gif", "psd", "webp",
                                        "jxr",
                                    ],
                                )
                                .pick_file()
                            {
                                set.push(("file".into(), p.display().to_string().into()));
                            }
                        }
                    }
                    "monitor_capture" => {
                        if self.monitors.is_empty() {
                            self.monitors = obsr_win::capture::monitors();
                        }
                        let cur = st("monitor_id");
                        let label = self
                            .monitors
                            .iter()
                            .find(|m| m.device == cur)
                            .map(|m| format!("{} ({}x{})", m.device, m.width, m.height))
                            .unwrap_or_else(|| "（既定のモニター）".into());
                        egui::ComboBox::from_label("ディスプレイ")
                            .selected_text(label)
                            .width(240.0)
                            .show_ui(ui, |ui| {
                                for (i, m) in self.monitors.iter().enumerate() {
                                    if ui
                                        .selectable_label(
                                            m.device == cur,
                                            format!("{} ({}x{})", m.device, m.width, m.height),
                                        )
                                        .clicked()
                                    {
                                        set.push(("monitor_id".into(), m.device.clone().into()));
                                        set.push(("monitor".into(), (i as i64).into()));
                                    }
                                }
                            });
                    }
                    "window_capture" | "game_capture" => {
                        if id == "game_capture" {
                            let modes = [
                                (
                                    "any_fullscreen",
                                    "フルスクリーンアプリケーションをキャプチャ",
                                ),
                                ("window", "特定のウィンドウをキャプチャ"),
                                ("hotkey", "ホットキーで前面のウィンドウをキャプチャ"),
                            ];
                            let m = {
                                let v = st("capture_mode");
                                if v.is_empty() {
                                    "any_fullscreen".to_string()
                                } else {
                                    v
                                }
                            };
                            egui::ComboBox::from_label("モード")
                                .selected_text(
                                    modes.iter().find(|x| x.0 == m).map(|x| x.1).unwrap_or(""),
                                )
                                .width(260.0)
                                .show_ui(ui, |ui| {
                                    for (v, l) in modes {
                                        if ui.selectable_label(m == v, l).clicked() {
                                            set.push(("capture_mode".into(), v.into()));
                                        }
                                    }
                                });
                            if m != "window" {
                                return;
                            }
                        }
                        let cur = st("window");
                        let resp = egui::ComboBox::from_label("ウィンドウ")
                            .selected_text(cur.split(':').next().unwrap_or("").replace("#3A", ":"))
                            .width(300.0)
                            .show_ui(ui, |ui| {
                                for w in &self.windows {
                                    let oid = w.obs_id();
                                    if ui
                                        .selectable_label(
                                            oid == cur,
                                            format!("[{}]: {}", w.exe, w.title),
                                        )
                                        .clicked()
                                    {
                                        set.push(("window".into(), oid.into()));
                                    }
                                }
                            });
                        if resp.response.clicked() {
                            self.windows = obsr_win::capture::windows();
                        }
                    }
                    "wasapi_input_capture" | "wasapi_output_capture" => {
                        let input = id == "wasapi_input_capture";
                        if self.in_devices.is_empty() {
                            self.in_devices = obsr_win::wasapi::devices(false);
                        }
                        if self.out_devices.is_empty() {
                            self.out_devices = obsr_win::wasapi::devices(true);
                        }
                        let list = if input {
                            &self.in_devices
                        } else {
                            &self.out_devices
                        };
                        let cur = {
                            let v = st("device_id");
                            if v.is_empty() {
                                "default".to_string()
                            } else {
                                v
                            }
                        };
                        let label = if cur == "default" {
                            "既定".to_string()
                        } else {
                            list.iter()
                                .find(|d| d.id == cur)
                                .map(|d| d.name.clone())
                                .unwrap_or(cur.clone())
                        };
                        egui::ComboBox::from_label("デバイス")
                            .selected_text(label)
                            .width(280.0)
                            .show_ui(ui, |ui| {
                                if ui.selectable_label(cur == "default", "既定").clicked() {
                                    set.push(("device_id".into(), "default".into()));
                                }
                                for d in list {
                                    if ui.selectable_label(d.id == cur, &d.name).clicked() {
                                        set.push(("device_id".into(), d.id.clone().into()));
                                    }
                                }
                            });
                    }
                    "browser_source" => {
                        if ui
                            .button("更新")
                            .on_hover_text("現在のページのキャッシュを更新")
                            .clicked()
                        {
                            self.engine
                                .shared
                                .browser_input
                                .lock()
                                .push((name.clone(), obsr_win::browser::Cmd::refresh_nocache()));
                        }
                    }
                    "dshow_input" => {
                        let active = settings
                            .get("active")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(true);
                        if ui
                            .button(if active {
                                "非アクティブ化"
                            } else {
                                "アクティブ化"
                            })
                            .clicked()
                        {
                            set.push(("active".into(), (!active).into()));
                        }
                    }
                    _ => {}
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("フィルタ").clicked() {
                        self.filters_for = Some((name.clone(), 0));
                    }
                    if ui.button("⚙ プロパティ").clicked() {
                        self.open_props(&name);
                    }
                });
            });
            if !set.is_empty() {
                self.with_coll(|c| {
                    if let Some(s) = c.source_mut(&name) {
                        for (k, v) in set {
                            s.settings.insert(k, v);
                        }
                    }
                });
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefs_default_and_roundtrip() {
        let v = ViewPrefs::default();
        assert!(v.docks.iter().all(|d| *d) && v.status_bar && v.source_toolbar);
        let s = serde_json::to_string(&v).unwrap();
        let w: ViewPrefs = serde_json::from_str(&s).unwrap();
        assert_eq!(w.dock_height, 250.0);
        // missing keys fall back to defaults
        let x: ViewPrefs = serde_json::from_str(r#"{"status_bar":false}"#).unwrap();
        assert!(!x.status_bar && x.listbox_toolbars);
    }
}
