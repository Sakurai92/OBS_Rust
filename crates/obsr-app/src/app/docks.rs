//! Custom browser docks (obs-browser's "Custom Browser Docks", stored in
//! user.ini [BasicWindow] ExtraBrowserDocks as JSON [{title,url,uuid}]).
//! Each dock is a WebView2 page rendered off-screen like a browser source,
//! shown in a window and fully interactive.

use super::interact::{page_input, update_tex};
use super::App;
use eframe::egui;
use obsr_win::browser::{BrowserSettings, BrowserSource};

pub struct Dock {
    pub title: String,
    pub url: String,
    pub uuid: String,
    pub open: bool,
    browser: Option<(BrowserSource, (u32, u32))>,
    tex: Option<egui::TextureHandle>,
    serial: u64,
    /// pending size change (applied when it settles)
    want: Option<((u32, u32), std::time::Instant)>,
}

#[derive(Default)]
pub struct Docks {
    pub list: Vec<Dock>,
    pub editor_open: bool,
    new_title: String,
    new_url: String,
    loaded: bool,
}

fn ini_path() -> std::path::PathBuf {
    crate::paths::rust_root().join("user.ini")
}

fn uuid() -> String {
    let n = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!(
        "{:08x}-{:04x}-4{:03x}-8{:03x}-{:012x}",
        (n >> 64) as u32,
        (n >> 48) as u16,
        (n >> 36) as u16 & 0xfff,
        (n >> 24) as u16 & 0xfff,
        n as u64 & 0xffff_ffff_ffff
    )
}

impl Docks {
    fn load(&mut self) {
        self.loaded = true;
        let Ok(ini) = obsr_core::profile::Ini::load(&ini_path()) else {
            return;
        };
        let Some(js) = ini.get("BasicWindow", "ExtraBrowserDocks") else {
            return;
        };
        let Ok(serde_json::Value::Array(a)) = serde_json::from_str(js) else {
            return;
        };
        for d in a {
            let s = |k: &str| d.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
            self.list.push(Dock {
                title: s("title"),
                url: s("url"),
                uuid: s("uuid"),
                open: true,
                browser: None,
                tex: None,
                serial: 0,
                want: None,
            });
        }
    }
    fn save(&self) {
        let mut ini = obsr_core::profile::Ini::load(&ini_path()).unwrap_or_default();
        let a: Vec<serde_json::Value> = self
            .list
            .iter()
            .map(|d| serde_json::json!({"title": d.title, "url": d.url, "uuid": d.uuid}))
            .collect();
        ini.set(
            "BasicWindow",
            "ExtraBrowserDocks",
            &serde_json::Value::Array(a).to_string(),
        );
        let _ = std::fs::write(ini_path(), ini.to_string());
    }
}

fn start(url: &str, size: (u32, u32)) -> BrowserSource {
    BrowserSource::start(BrowserSettings {
        restart_when_active: false,
        url: url.to_string(),
        width: size.0,
        height: size.1,
        fps: 30,
        // docks are normal pages: opaque white background, no source CSS
        css: "body { background-color: white; }".into(),
        control_level: 0,
        reroute_audio: false,
    })
}

impl App {
    /// Browser docks entries inside View > Docks.
    pub(super) fn docks_menu_items(&mut self, ui: &mut egui::Ui) {
        if !self.docks.loaded {
            self.docks.load();
        }
        for d in &mut self.docks.list {
            ui.checkbox(&mut d.open, &d.title);
        }
        if !self.docks.list.is_empty() {
            ui.separator();
        }
        if ui.button("カスタムブラウザドック(D)...").clicked() {
            self.docks.editor_open = true;
            ui.close();
        }
    }

    #[allow(dead_code)]
    pub(super) fn docks_menu(&mut self, ui: &mut egui::Ui) {
        if !self.docks.loaded {
            self.docks.load();
        }
        ui.menu_button("ドック", |ui| {
            for d in &mut self.docks.list {
                ui.checkbox(&mut d.open, &d.title);
            }
            if !self.docks.list.is_empty() {
                ui.separator();
            }
            if ui.button("カスタムブラウザドック(D)...").clicked() {
                self.docks.editor_open = true;
                ui.close();
            }
        });
    }

    pub(super) fn docks_windows(&mut self, ctx: &egui::Context) {
        if !self.docks.loaded {
            self.docks.load();
        }
        // editor (OBS "Custom Browser Docks" dialog)
        if self.docks.editor_open {
            let mut open = true;
            let mut changed = false;
            let mut remove = None;
            egui::Window::new("カスタムブラウザドック")
                .open(&mut open)
                .show(ctx, |ui| {
                    egui::Grid::new("docks").striped(true).show(ui, |ui| {
                        ui.strong("ドック名");
                        ui.strong("URL");
                        ui.label("");
                        ui.end_row();
                        for (i, d) in self.docks.list.iter_mut().enumerate() {
                            changed |= ui.text_edit_singleline(&mut d.title).changed();
                            if ui
                                .add(egui::TextEdit::singleline(&mut d.url).desired_width(320.0))
                                .changed()
                            {
                                changed = true;
                                d.browser = None; // reload with the new URL
                            }
                            if ui.button("削除").clicked() {
                                remove = Some(i);
                            }
                            ui.end_row();
                        }
                        ui.text_edit_singleline(&mut self.docks.new_title);
                        ui.add(
                            egui::TextEdit::singleline(&mut self.docks.new_url)
                                .desired_width(320.0),
                        );
                        if ui.button("追加").clicked() && !self.docks.new_url.trim().is_empty() {
                            let title = if self.docks.new_title.trim().is_empty() {
                                format!("ドック {}", self.docks.list.len() + 1)
                            } else {
                                self.docks.new_title.trim().to_string()
                            };
                            self.docks.list.push(Dock {
                                title,
                                url: self.docks.new_url.trim().to_string(),
                                uuid: uuid(),
                                open: true,
                                browser: None,
                                tex: None,
                                serial: 0,
                                want: None,
                            });
                            self.docks.new_title.clear();
                            self.docks.new_url.clear();
                            changed = true;
                        }
                        ui.end_row();
                    });
                });
            if let Some(i) = remove {
                self.docks.list.remove(i);
                changed = true;
            }
            if changed {
                self.docks.save();
            }
            self.docks.editor_open = open;
        }
        let mut any = false;
        for d in &mut self.docks.list {
            if !d.open {
                d.browser = None; // MEMORY: closed docks don't keep a WebView
                d.tex = None;
                continue;
            }
            any = true;
            let mut open = true;
            let mut cmds = Vec::new();
            egui::Window::new(&d.title)
                .id(egui::Id::unique(&("dock", &d.uuid)))
                .open(&mut open)
                .default_size([400.0, 600.0])
                .resizable(true)
                .show(ctx, |ui| {
                    let avail = ui.available_size();
                    let size = ((avail.x.max(100.0)) as u32, (avail.y.max(100.0)) as u32);
                    match &d.browser {
                        None => {
                            d.browser = Some((start(&d.url, size), size));
                            d.serial = 0;
                        }
                        Some((_, cur)) if *cur != size => {
                            // restart at the new size once resizing stops
                            let now = std::time::Instant::now();
                            match d.want {
                                Some((w, t)) if w == size && t.elapsed().as_millis() > 400 => {
                                    d.browser = Some((start(&d.url, size), size));
                                    d.want = None;
                                }
                                Some((w, _)) if w == size => {}
                                _ => d.want = Some((size, now)),
                            }
                        }
                        _ => {}
                    }
                    if let Some((b, _)) = &d.browser {
                        let f = b.frame.lock();
                        update_tex(ctx, &mut d.tex, &mut d.serial, &f, &d.uuid);
                    }
                    match &d.tex {
                        Some(t) => {
                            let resp = ui.add(
                                egui::Image::new((t.id(), t.size_vec2()))
                                    .sense(egui::Sense::click_and_drag()),
                            );
                            if resp.clicked() || resp.drag_started() {
                                resp.request_focus();
                            }
                            cmds = page_input(ui, &resp, 1.0);
                        }
                        None => {
                            ui.allocate_space(avail);
                        }
                    }
                });
            if let Some((b, _)) = &d.browser {
                b.cmds.lock().extend(cmds);
            }
            d.open = open;
        }
        if any {
            ctx.request_repaint_after(std::time::Duration::from_millis(33));
        }
    }
}
