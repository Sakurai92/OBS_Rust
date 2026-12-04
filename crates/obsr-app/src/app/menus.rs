//! OBS main menus in OBS' order: ファイル / 編集 / 表示 / ドック / プロファイル /
//! シーンコレクション / ツール / ヘルプ (the File, Docks, Profile and Scene
//! Collection menus live here), plus Remux Recordings and the delete
//! confirmations they use.

use super::{App, NameAction};
use crate::paths::{rust_root, Paths};
use eframe::egui;
use obsr_core::SceneCollection;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// A pending "削除の確認" for a profile / scene collection.
#[derive(Clone)]
pub enum Confirm {
    RemoveCollection(String),
    RemoveProfile(String),
    /// Resize output (source size): base + output resolution
    ResizeOutput(u32, u32),
}

/// Remux Recordings dialog (OBSRemux): rows of (input, output, status).
#[derive(Default)]
pub struct RemuxState {
    pub open: bool,
    rows: Vec<(PathBuf, PathBuf, Arc<Mutex<String>>)>,
    running: bool,
}

fn open_dir(p: &std::path::Path) {
    let _ = std::fs::create_dir_all(p);
    let _ = std::process::Command::new("explorer").arg(p).spawn();
}

fn copy_dir(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        if e.path().is_file() {
            std::fs::copy(e.path(), to.join(e.file_name()))?;
        }
    }
    Ok(())
}

/// `--safe-mode`: scripts and the WebSocket server are not started (OBS 30 safe mode).
pub fn safe_mode() -> bool {
    std::env::args().any(|a| a == "--safe-mode")
}

impl App {
    /// ヘルプ(H), in OBS' order.
    pub(super) fn help_menu(&mut self, ui: &mut egui::Ui) {
        let url = |ui: &mut egui::Ui, label: &str, u: &str| {
            if ui.button(label).clicked() {
                let _ = std::process::Command::new("explorer").arg(u).spawn();
                ui.close();
            }
        };
        url(ui, "ヘルプポータル", "https://obsproject.com/help");
        url(ui, "Web サイトにアクセス", "https://github.com/sakurai92/obs_rust");
        url(ui, "Discord サーバーに参加", "https://obsproject.com/discord");
        ui.separator();
        ui.menu_button("ログファイル", |ui| {
            if ui.button("ログファイルを表示").clicked() {
                open_dir(&rust_root().join("logs"));
                ui.close();
            }
            ui.separator();
            if ui.button("ログビューア").clicked() {
                self.tools.log_open = true;
                ui.close();
            }
        });
        ui.menu_button("クラッシュレポート", |ui| {
            if ui.button("クラッシュレポートを表示").clicked() {
                open_dir(&rust_root().join("crashes"));
                ui.close();
            }
        });
        ui.separator();
        if ui.button("更新を確認").clicked() {
            self.check_updates(true);
            ui.close();
        }
        url(ui, "新機能", "https://github.com/sakurai92/obs_rust/releases");
        ui.separator();
        if safe_mode() {
            if ui.button("通常モードで再起動").clicked() {
                self.restart(false);
            }
        } else if ui.button("セーフモードで再起動").clicked() {
            self.restart(true);
        }
        ui.separator();
        if ui.button("OBS_Rust について").clicked() {
            self.about_open = true;
            ui.close();
        }
    }

    fn restart(&mut self, safe: bool) {
        self.save_now();
        if let Ok(exe) = std::env::current_exe() {
            let mut c = std::process::Command::new(exe);
            if safe {
                c.arg("--safe-mode");
            }
            if c.spawn().is_ok() {
                std::process::exit(0);
            }
        }
    }

    /// OBSAbout
    pub(super) fn about_window(&mut self, ctx: &egui::Context) {
        if !self.about_open {
            return;
        }
        let mut open = true;
        egui::Window::new("OBS_Rust について")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                ui.vertical_centered(|ui| {
                    ui.heading("OBS_Rust");
                    ui.label(format!("バージョン {}", env!("CARGO_PKG_VERSION")));
                    ui.label("OBS Studio の Rust 移植版");
                    ui.add_space(6.0);
                    ui.label("ライセンス: GNU General Public License v2.0 以降");
                    ui.label("元の C/C++ コード: OBS Project contributors");
                    ui.hyperlink_to("OBS Studio", "https://obsproject.com");
                    ui.hyperlink_to("ソースコード", "https://github.com/sakurai92/obs_rust");
                });
            });
        if !open {
            self.about_open = false;
        }
    }

    /// Window title like OBS: "OBS <ver> - プロファイル: P - シーン: C".
    pub(super) fn title_tick(&mut self, ctx: &egui::Context) {
        let t = format!(
            "OBS_Rust {}{} - プロファイル: {} - シーン: {}",
            env!("CARGO_PKG_VERSION"),
            if safe_mode() { " (セーフモード)" } else { "" },
            self.paths.profile_name(),
            self.paths.collection_name()
        );
        if self.title != t {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(t.clone()));
            self.title = t;
        }
    }

    pub(super) fn file_menu(&mut self, ui: &mut egui::Ui) {
        if ui.button("録画を表示").clicked() {
            let dir = self
                .last_rec_path
                .as_ref()
                .and_then(|p| p.parent().map(|d| d.to_path_buf()))
                .unwrap_or_else(|| {
                    let p = self.engine.shared.profile.lock().rec_path.clone();
                    if p.is_empty() {
                        PathBuf::from(std::env::var("USERPROFILE").unwrap_or_default())
                            .join("Videos")
                    } else {
                        p.into()
                    }
                });
            open_dir(&dir);
            ui.close();
        }
        if ui.button("録画の再多重化").clicked() {
            self.remux.open = true;
            ui.close();
        }
        ui.separator();
        if ui.button("設定").clicked() {
            self.open_settings();
            ui.close();
        }
        if ui.button("設定フォルダーを表示").clicked() {
            open_dir(&rust_root());
            ui.close();
        }
        if ui.button("プロファイルフォルダーを表示").clicked() {
            open_dir(&self.paths.profile_dir.clone());
            ui.close();
        }
        ui.separator();
        let mut top = self.always_on_top;
        if ui.checkbox(&mut top, "常に手前に表示").clicked() {
            self.always_on_top = top;
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::WindowLevel(if top {
                    egui::WindowLevel::AlwaysOnTop
                } else {
                    egui::WindowLevel::Normal
                }));
            ui.close();
        }
        ui.separator();
        if ui.button("終了").clicked() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    /// ドック(D) (OBS 30+ top-level docks menu).
    pub(super) fn docks_top_menu(&mut self, ui: &mut egui::Ui) {
        let mut changed = false;
        changed |= ui
            .checkbox(&mut self.view.docks_locked, "ドックをロック")
            .changed();
        if ui.button("ドックをリセット").clicked() {
            let v = super::view::ViewPrefs::default();
            self.view.docks = v.docks;
            self.view.dock_height = v.dock_height;
            self.view.docks_locked = false;
            self.dock_reset = true;
            changed = true;
            ui.close();
        }
        ui.separator();
        for (i, n) in super::view::DOCKS.iter().enumerate() {
            changed |= ui.checkbox(&mut self.view.docks[i], *n).changed();
        }
        ui.checkbox(&mut self.stats.open, "統計");
        ui.separator();
        self.docks_menu_items(ui);
        if changed {
            self.view.save();
        }
    }

    pub(super) fn profile_menu(&mut self, ui: &mut egui::Ui) {
        let cur = self.paths.profile_name();
        for n in Paths::list_profiles() {
            if ui.radio(n == cur, &n).clicked() && n != cur {
                self.switch_profile(&n);
                ui.close();
            }
        }
        ui.separator();
        for (label, act) in [
            ("新規", NameAction::NewProfile),
            ("複製", NameAction::DupProfile),
            ("名前を変更", NameAction::RenameProfile),
        ] {
            if ui.button(label).clicked() {
                self.name_prompt = Some((act, String::new()));
                ui.close();
            }
        }
        if ui
            .add_enabled(Paths::list_profiles().len() > 1, egui::Button::new("削除"))
            .clicked()
        {
            self.menu_confirm = Some(Confirm::RemoveProfile(cur.clone()));
            ui.close();
        }
        ui.separator();
        if ui.button("インポート").clicked() {
            ui.close();
            if let Some(dir) = rfd::FileDialog::new()
                .set_title("プロファイルのインポート")
                .pick_folder()
            {
                let name = dir
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let dst = rust_root()
                    .join("basic/profiles")
                    .join(crate::paths::safe_file_name(&name));
                if dst.exists() {
                    self.msg(format!("プロファイル「{name}」は既に存在します"));
                } else if !dir.join("basic.ini").exists() {
                    self.msg("basic.ini が見つかりません");
                } else {
                    match copy_dir(&dir, &dst) {
                        Ok(()) => self.msg(format!("プロファイル「{name}」をインポートしました")),
                        Err(e) => self.msg(format!("インポートできません: {e}")),
                    }
                }
            }
        }
        if ui.button("エクスポート").clicked() {
            ui.close();
            if let Some(dir) = rfd::FileDialog::new()
                .set_title("プロファイルのエクスポート")
                .pick_folder()
            {
                let dst = dir.join(&cur);
                match copy_dir(&self.paths.profile_dir.clone(), &dst) {
                    Ok(()) => self.msg(format!("エクスポートしました: {}", dst.display())),
                    Err(e) => self.msg(format!("エクスポートできません: {e}")),
                }
            }
        }
    }

    pub(super) fn collection_menu(&mut self, ui: &mut egui::Ui) {
        let cur = self.paths.collection_name();
        for n in Paths::list_collections() {
            if ui.radio(n == cur, &n).clicked() && n != cur {
                self.switch_collection(&n);
                ui.close();
            }
        }
        ui.separator();
        for (label, act) in [
            ("新規", NameAction::NewCollection),
            ("複製", NameAction::DupCollection),
            ("名前を変更", NameAction::RenameCollection),
        ] {
            if ui.button(label).clicked() {
                self.name_prompt = Some((act, String::new()));
                ui.close();
            }
        }
        if ui
            .add_enabled(
                Paths::list_collections().len() > 1,
                egui::Button::new("削除"),
            )
            .clicked()
        {
            self.menu_confirm = Some(Confirm::RemoveCollection(cur.clone()));
            ui.close();
        }
        ui.separator();
        if ui.button("インポート").clicked() {
            ui.close();
            if let Some(files) = rfd::FileDialog::new()
                .set_title("シーンコレクションのインポート")
                .set_directory(crate::paths::obs_root().join("basic").join("scenes"))
                .add_filter("JSON", &["json"])
                .pick_files()
            {
                let mut n = 0;
                for f in files {
                    let loaded = match std::fs::read_to_string(&f)
                        .ok()
                        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
                    {
                        Some(v) if obsr_core::importers::is_slobs(&v) => {
                            let stem = f
                                .file_stem()
                                .map(|s| s.to_string_lossy().into_owned())
                                .unwrap_or_default();
                            SceneCollection::from_json(
                                &obsr_core::importers::slobs_to_obs(&v, &stem).to_string(),
                            )
                        }
                        _ => SceneCollection::load(&f),
                    };
                    match loaded {
                        Ok(mut c) => {
                            // keep the name; avoid clobbering an existing collection
                            let base = if c.name.is_empty() {
                                f.file_stem()
                                    .map(|s| s.to_string_lossy().into_owned())
                                    .unwrap_or_default()
                            } else {
                                c.name.clone()
                            };
                            let list = Paths::list_collections();
                            let mut name = base.clone();
                            let mut k = 2;
                            while list.contains(&crate::paths::safe_file_name(&name)) {
                                name = format!("{base} {k}");
                                k += 1;
                            }
                            c.name = name.clone();
                            let p = rust_root()
                                .join("basic/scenes")
                                .join(format!("{}.json", crate::paths::safe_file_name(&name)));
                            if c.save(&p).is_ok() {
                                n += 1;
                            }
                        }
                        Err(e) => self.msg(format!("{}: {e}", f.display())),
                    }
                }
                if n > 0 {
                    self.msg(format!("{n} 個のシーンコレクションをインポートしました"));
                }
            }
        }
        if ui.button("エクスポート").clicked() {
            ui.close();
            if let Some(f) = rfd::FileDialog::new()
                .set_title("シーンコレクションのエクスポート")
                .set_file_name(format!("{cur}.json"))
                .add_filter("JSON", &["json"])
                .save_file()
            {
                self.save_now();
                let c = self.engine.shared.collection.lock().clone();
                match c.save(&f) {
                    Ok(()) => self.msg(format!("エクスポートしました: {}", f.display())),
                    Err(e) => self.msg(format!("エクスポートできません: {e}")),
                }
            }
        }
        ui.separator();
        if ui.button("ファイルが見つかりません…").clicked() {
            self.missing.open = true;
            self.missing.scan = true;
            ui.close();
        }
    }

    pub(super) fn menu_confirm_window(&mut self, ctx: &egui::Context) {
        let Some(c) = self.menu_confirm.clone() else {
            return;
        };
        let (title, text) = match &c {
            Confirm::RemoveCollection(n) | Confirm::RemoveProfile(n) => {
                ("削除の確認".to_string(), format!("'{n}' を削除してもよろしいですか？"))
            }
            Confirm::ResizeOutput(w, h) => (
                "出力サイズを変更".to_string(),
                format!("基本解像度と出力解像度を {w}x{h} に変更します。よろしいですか？"),
            ),
        };
        let mut done = None;
        egui::Window::new(title)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label(&text);
                ui.horizontal(|ui| {
                    if ui.button("はい").clicked() {
                        done = Some(true);
                    }
                    if ui.button("いいえ").clicked() {
                        done = Some(false);
                    }
                });
            });
        let Some(yes) = done else { return };
        self.menu_confirm = None;
        if !yes {
            return;
        }
        match c {
            Confirm::RemoveCollection(cur) => {
                if let Some(next) = Paths::list_collections().into_iter().find(|n| *n != cur) {
                    self.switch_collection(&next);
                    Paths::remove_collection(&cur);
                }
            }
            Confirm::RemoveProfile(cur) => {
                if let Some(next) = Paths::list_profiles().into_iter().find(|n| *n != cur) {
                    self.switch_profile(&next);
                    Paths::remove_profile(&cur);
                }
            }
            Confirm::ResizeOutput(w, h) => {
                {
                    let mut p = self.engine.shared.profile.lock();
                    p.base_width = w;
                    p.base_height = h;
                    p.output_width = w;
                    p.output_height = h;
                }
                self.engine.shared.profile_dirty.store(true, std::sync::atomic::Ordering::Relaxed);
                self.dirty = true;
            }
        }
    }

    /// 録画の再多重化 (OBSRemux): mkv/flv/ts/mov → mp4 with ffmpeg (stream copy).
    pub(super) fn remux_window(&mut self, ctx: &egui::Context) {
        if !self.remux.open {
            return;
        }
        let mut open = true;
        let rec_dir = {
            let p = self.engine.shared.profile.lock().rec_path.clone();
            if p.is_empty() {
                PathBuf::from(std::env::var("USERPROFILE").unwrap_or_default()).join("Videos")
            } else {
                PathBuf::from(p)
            }
        };
        if self.remux.running
            && self.remux.rows.iter().all(|r| {
                let s = r.2.lock().unwrap();
                s.starts_with("完了") || s.starts_with("失敗")
            })
        {
            self.remux.running = false;
        }
        egui::Window::new("録画の再多重化")
            .open(&mut open)
            .default_width(760.0)
            .show(ctx, |ui| {
                egui::Grid::new("remux")
                    .striped(true)
                    .num_columns(3)
                    .show(ui, |ui| {
                        ui.strong("OBS 録画");
                        ui.strong("対象ファイル");
                        ui.strong("状態");
                        ui.end_row();
                        let mut remove = None;
                        for (i, (inp, out, st)) in self.remux.rows.iter().enumerate() {
                            ui.horizontal(|ui| {
                                if !self.remux.running && ui.small_button("✖").clicked() {
                                    remove = Some(i);
                                }
                                ui.label(inp.display().to_string());
                            });
                            ui.label(out.display().to_string());
                            ui.label(st.lock().unwrap().clone());
                            ui.end_row();
                        }
                        if let Some(i) = remove {
                            self.remux.rows.remove(i);
                        }
                    });
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(!self.remux.running, egui::Button::new("追加…"))
                        .clicked()
                    {
                        if let Some(files) = rfd::FileDialog::new()
                            .set_directory(&rec_dir)
                            .add_filter(
                                "OBS 録画",
                                &["mkv", "flv", "mov", "ts", "mts", "m2ts", "mp4", "m4v"],
                            )
                            .pick_files()
                        {
                            for f in files {
                                let mut out = f.with_extension("mp4");
                                if out == f {
                                    out = f.with_file_name(format!(
                                        "{}_remuxed.mp4",
                                        f.file_stem()
                                            .map(|s| s.to_string_lossy())
                                            .unwrap_or_default()
                                    ));
                                }
                                self.remux.rows.push((
                                    f,
                                    out,
                                    Arc::new(Mutex::new("準備完了".into())),
                                ));
                            }
                        }
                    }
                    if ui
                        .add_enabled(
                            !self.remux.running && !self.remux.rows.is_empty(),
                            egui::Button::new("リセット"),
                        )
                        .clicked()
                    {
                        self.remux.rows.clear();
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add_enabled(
                                !self.remux.running && !self.remux.rows.is_empty(),
                                egui::Button::new("再多重化"),
                            )
                            .clicked()
                        {
                            self.remux.running = true;
                            let jobs: Vec<_> = self
                                .remux
                                .rows
                                .iter()
                                .map(|(a, b, s)| (a.clone(), b.clone(), s.clone()))
                                .collect();
                            std::thread::spawn(move || {
                                let ff = obsr_win::ffmpeg_in::ffmpeg_path();
                                for (inp, out, st) in jobs {
                                    *st.lock().unwrap() = "再多重化中…".into();
                                    let r = std::process::Command::new(&ff)
                                        .args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
                                        .arg(&inp)
                                        .args([
                                            "-map",
                                            "0",
                                            "-c",
                                            "copy",
                                            "-movflags",
                                            "+faststart",
                                        ])
                                        .arg(&out)
                                        .output();
                                    *st.lock().unwrap() = match r {
                                        Ok(o) if o.status.success() => "完了".into(),
                                        Ok(o) => format!(
                                            "失敗: {}",
                                            String::from_utf8_lossy(&o.stderr)
                                                .lines()
                                                .next()
                                                .unwrap_or("")
                                        ),
                                        Err(e) => format!("失敗: {e}"),
                                    };
                                }
                            });
                        }
                    });
                });
            });
        if !open && !self.remux.running {
            self.remux.open = false;
        }
        if self.remux.running {
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }
    }
}
