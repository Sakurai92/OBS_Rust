use crate::paths::Paths;
use crate::props;
use eframe::egui::{
    self, Color32, Pos2, Rect, Sense, Stroke, TextureHandle, TextureOptions, Vec2 as EVec2,
};
use obsr_core::audio::FaderType;
use obsr_core::audio_filters::AUDIO_FILTERS;
use obsr_core::collection::Transition;
use obsr_core::math::Vec2;
use obsr_core::profile::Profile;
use obsr_core::scene::{Align, BoundsType, Crop};
use obsr_core::source::Filter;
use obsr_core::video_filters::VIDEO_FILTERS;
use obsr_core::{SceneCollection, Source, SourceKind};
use obsr_win::clock::now_ns;
use obsr_win::engine::{process_memory_bytes, PreviewFrame};
use obsr_win::ffmpeg_out::VideoEncoder;
use obsr_win::hotkeys::Hotkeys;
use obsr_win::{camera, capture, wasapi};
use obsr_win::{Engine, OutputKind};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

/// Log to %APPDATA%\obs-rust\logs\obs-rust.log (previous run kept as .prev.log)
/// and show a dialog on crash, so problems on real machines can be diagnosed.
fn init_logging() {
    let dir = std::path::PathBuf::from(std::env::var("APPDATA").unwrap_or_else(|_| ".".into()))
        .join("obs-rust")
        .join("logs");
    let _ = std::fs::create_dir_all(&dir);
    let log = dir.join("obs-rust.log");
    let _ = std::fs::rename(&log, dir.join("obs-rust.prev.log"));
    let mut b = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"));
    b.format_timestamp_millis();
    if let Ok(f) = std::fs::File::create(&log) {
        b.target(env_logger::Target::Pipe(Box::new(f)));
    }
    let _ = b.try_init();
    log::info!("OBS_Rust {} starting", env!("CARGO_PKG_VERSION"));
    let log_path = log.clone();
    std::panic::set_hook(Box::new(move |info| {
        let bt = std::backtrace::Backtrace::force_capture();
        let thread = std::thread::current().name().unwrap_or("?").to_string();
        log::error!("PANIC in thread '{thread}': {info}\n{bt}");
        log::logger().flush();
        error_box(&format!(
            "OBS_Rust でエラーが発生しました（スレッド: {thread}）\n\n{info}\n\nログ: {}",
            log_path.display()
        ));
    }));
}

pub fn error_box(text: &str) {
    use windows::core::PCWSTR;
    use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};
    let t: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
    let c: Vec<u16> = "OBS_Rust".encode_utf16().chain(Some(0)).collect();
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(t.as_ptr()),
            PCWSTR(c.as_ptr()),
            MB_OK | MB_ICONERROR,
        );
    }
}

pub fn run() -> eframe::Result {
    init_logging();
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("OBS_Rust")
            .with_inner_size([1280.0, 860.0])
            .with_min_inner_size([900.0, 600.0]),
        ..Default::default()
    };
    let r = eframe::run_native("OBS_Rust", opts, Box::new(|cc| Ok(Box::new(App::new(cc)))));
    if let Err(e) = &r {
        log::error!("window/OpenGL init failed: {e}");
        error_box(&format!("ウィンドウを作成できませんでした: {e}"));
    }
    log::info!("exit");
    r
}

/// Source types offered in the "+" menu (OBS id, label as in OBS' ja-JP locale).
const ADDABLE: &[(&str, &str)] = &[
    ("monitor_capture", "画面キャプチャ"),
    ("window_capture", "ウィンドウキャプチャ"),
    ("game_capture", "ゲームキャプチャ"),
    ("dshow_input", "映像キャプチャデバイス"),
    ("wasapi_input_capture", "音声入力キャプチャ"),
    ("wasapi_output_capture", "音声出力キャプチャ"),
    ("image_source", "画像"),
    ("text_gdiplus_v3", "テキスト (GDI+)"),
    ("color_source_v3", "色ソース"),
    ("scene", "シーン"),
];

fn type_label(id: &str) -> &str {
    ADDABLE
        .iter()
        .find(|(i, _)| *i == id)
        .map(|(_, l)| *l)
        .unwrap_or(id)
}

/// Fixed hotkey actions (id, label). Scene switches are "scene:<name>".
const HOTKEY_ACTIONS: &[(&str, &str)] = &[
    ("record", "録画開始/停止"),
    ("stream", "配信開始/停止"),
    ("replay", "リプレイバッファ開始/停止"),
    ("replay_save", "リプレイ保存"),
    ("transition", "トランジション（スタジオモード）"),
];

struct Drag {
    item: i64,
    start_pos: Vec2,
    start_canvas: Vec2,
}

struct SettingsDraft {
    profile: Profile,
    encoder: VideoEncoder,
    monitoring: String,
    hotkeys: Vec<(String, String)>,
    tab: u8,
}

struct App {
    engine: Arc<Engine>,
    paths: Paths,
    preview: Option<TextureHandle>,
    studio_tex: Option<TextureHandle>,
    preview_serial: u64,
    studio_serial: u64,
    selected_item: Option<i64>,
    drag: Option<Drag>,
    settings: Option<SettingsDraft>,
    props: Option<String>,
    filters: Option<(String, Option<usize>)>,
    transition_props: bool,
    rename: Option<(String, String)>,
    new_scene: Option<String>,
    message: Option<(String, Instant)>,
    dirty: bool,
    last_save: Instant,
    monitors: Vec<capture::MonitorInfo>,
    windows: Vec<capture::WindowInfo>,
    in_devices: Vec<wasapi::AudioDevice>,
    out_devices: Vec<wasapi::AudioDevice>,
    cameras: Vec<camera::CameraDevice>,
    camera_modes: Vec<(u32, u32)>,
    fader: FaderType,
    last_rec_path: Option<std::path::PathBuf>,
    _hotkeys: Option<Hotkeys>,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        install_japanese_font(&cc.egui_ctx);
        let (paths, mut collection, profile, note) = Paths::load_or_init();
        if collection.transitions.is_empty() {
            collection.transitions = vec![
                Transition {
                    id: "cut_transition".into(),
                    name: "Cut".into(),
                    settings: Default::default(),
                },
                Transition {
                    id: "fade_transition".into(),
                    name: "Fade".into(),
                    settings: Default::default(),
                },
            ];
        }
        if collection.current_transition.is_empty() {
            collection.current_transition = "Fade".into();
        }
        let engine = Arc::new(Engine::start(collection, profile));
        let mut app = Self {
            engine,
            paths,
            preview: None,
            studio_tex: None,
            preview_serial: 0,
            studio_serial: 0,
            selected_item: None,
            drag: None,
            settings: None,
            props: None,
            filters: None,
            transition_props: false,
            rename: None,
            new_scene: None,
            message: note.map(|n| (n, Instant::now())),
            dirty: false,
            last_save: Instant::now(),
            monitors: Vec::new(),
            windows: Vec::new(),
            in_devices: Vec::new(),
            out_devices: Vec::new(),
            cameras: Vec::new(),
            camera_modes: Vec::new(),
            fader: FaderType::Cubic,
            last_rec_path: None,
            _hotkeys: None,
        };
        let binds = app.paths.load_hotkeys();
        app.apply_hotkeys(&binds);
        app
    }

    /// (Re)register global hotkeys; a background thread runs the actions so
    /// they work while the window is minimized.
    fn apply_hotkeys(&mut self, binds: &[(String, String)]) {
        self._hotkeys = None;
        let binds: Vec<(String, String)> = binds
            .iter()
            .filter(|(_, c)| !c.trim().is_empty())
            .cloned()
            .collect();
        if binds.is_empty() {
            return;
        }
        let mut hk = Hotkeys::start(binds.iter().map(|(_, c)| c.clone()).collect());
        if !hk.failed.is_empty() {
            self.msg(format!(
                "登録できなかったホットキー: {}",
                hk.failed.join(", ")
            ));
        }
        let rx = std::mem::replace(&mut hk.events, std::sync::mpsc::channel().1);
        let weak: Weak<Engine> = Arc::downgrade(&self.engine);
        let actions: Vec<String> = binds.iter().map(|(a, _)| a.clone()).collect();
        std::thread::spawn(move || {
            while let Ok(i) = rx.recv() {
                let Some(engine) = weak.upgrade() else { break };
                let Some(action) = actions.get(i) else {
                    continue;
                };
                run_action(&engine, action);
            }
        });
        self._hotkeys = Some(hk);
    }

    fn msg(&mut self, m: impl Into<String>) {
        self.message = Some((m.into(), Instant::now()));
    }

    fn with_coll<R>(&mut self, f: impl FnOnce(&mut SceneCollection) -> R) -> R {
        self.dirty = true;
        let mut c = self.engine.shared.collection.lock();
        f(&mut c)
    }

    fn save_now(&mut self) {
        let c = self.engine.shared.collection.lock().clone();
        self.paths.save_collection(&c);
        self.dirty = false;
        self.last_save = Instant::now();
    }

    fn refresh_device_lists(&mut self) {
        self.monitors = capture::monitors();
        self.windows = capture::windows();
        self.in_devices = wasapi::devices(false);
        self.out_devices = wasapi::devices(true);
        self.cameras = camera::devices();
    }

    fn studio(&self) -> bool {
        self.engine.shared.studio_mode.load(Ordering::Relaxed)
    }

    fn toggle_output(&mut self, kind: OutputKind) {
        if self.engine.is_active(kind) {
            if let Some(p) = self.engine.stop_output(kind) {
                self.msg(format!(
                    "録画を停止しました（数秒で保存が完了します）: {}",
                    p.display()
                ));
                self.last_rec_path = Some(p);
            }
        } else if let Err(e) = self.engine.start_output(kind) {
            self.msg(e);
        }
    }

    // ------------------------------------------------------------ menu

    fn menu_bar(&mut self, ui: &mut egui::Ui) {
        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button("ファイル(F)", |ui| {
                if ui.button("録画を表示").clicked() {
                    let dir = self
                        .last_rec_path
                        .as_ref()
                        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
                        .unwrap_or_else(|| {
                            let p = self.engine.shared.profile.lock().rec_path.clone();
                            if p.is_empty() {
                                std::path::PathBuf::from(
                                    std::env::var("USERPROFILE").unwrap_or_default(),
                                )
                                .join("Videos")
                            } else {
                                p.into()
                            }
                        });
                    let _ = std::process::Command::new("explorer").arg(dir).spawn();
                    ui.close();
                }
                if ui.button("シーンコレクションを保存").clicked() {
                    self.save_now();
                    self.msg("保存しました");
                    ui.close();
                }
                if ui.button("OBS のシーンコレクションを読み込む…").clicked() {
                    ui.close();
                    if let Some(f) = rfd::FileDialog::new()
                        .set_directory(crate::paths::obs_root().join("basic").join("scenes"))
                        .add_filter("JSON", &["json"])
                        .pick_file()
                    {
                        match SceneCollection::load(&f) {
                            Ok(c) => {
                                *self.engine.shared.collection.lock() = c;
                                self.selected_item = None;
                                self.save_now();
                                self.msg(format!("読み込みました: {}", f.display()));
                            }
                            Err(e) => self.msg(format!("読み込み失敗: {e}")),
                        }
                    }
                }
                ui.separator();
                if ui.button("設定").clicked() {
                    self.open_settings();
                    ui.close();
                }
                if ui.button("終了").clicked() {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
            ui.menu_button("表示(V)", |ui| {
                ui.label("音量メーターの種類");
                ui.radio_value(&mut self.fader, FaderType::Cubic, "3次（既定）");
                ui.radio_value(&mut self.fader, FaderType::Iec, "IEC 60268-18");
                ui.radio_value(&mut self.fader, FaderType::Log, "対数");
            });
            ui.menu_button("ヘルプ(H)", |ui| {
                ui.label("OBS_Rust — OBS Studio の Rust 移植版 (GPL-2.0-or-later)");
                ui.hyperlink_to("OBS Studio", "https://obsproject.com");
            });
        });
    }

    fn open_settings(&mut self) {
        self.refresh_device_lists();
        let saved = self.paths.load_hotkeys();
        let find = |k: &str| {
            saved
                .iter()
                .find(|(a, _)| a == k)
                .map(|(_, v)| v.clone())
                .unwrap_or_default()
        };
        let mut hotkeys: Vec<(String, String)> = HOTKEY_ACTIONS
            .iter()
            .map(|(a, _)| (a.to_string(), find(a)))
            .collect();
        let scenes = self.engine.shared.collection.lock().scene_order.clone();
        for s in scenes {
            let k = format!("scene:{s}");
            let v = find(&k);
            hotkeys.push((k, v));
        }
        self.settings = Some(SettingsDraft {
            profile: self.engine.shared.profile.lock().clone(),
            encoder: *self.engine.shared.encoder.lock(),
            monitoring: self.engine.shared.monitoring_device.lock().clone(),
            hotkeys,
            tab: 0,
        });
    }

    // ------------------------------------------------------------ preview

    fn update_textures(&mut self, ctx: &egui::Context) {
        let upd = |frame: &PreviewFrame,
                   serial: &mut u64,
                   tex: &mut Option<TextureHandle>,
                   name: &str| {
            if frame.serial == *serial
                || frame.width == 0
                || frame.rgba.len() != (frame.width * frame.height * 4) as usize
            {
                return;
            }
            let img = egui::ColorImage::from_rgba_unmultiplied(
                [frame.width as usize, frame.height as usize],
                &frame.rgba,
            );
            match tex {
                Some(t) => t.set(img, TextureOptions::LINEAR),
                None => *tex = Some(ctx.load_texture(name, img, TextureOptions::LINEAR)),
            }
            *serial = frame.serial;
        };
        let pf = self.engine.shared.preview.lock().clone();
        upd(&pf, &mut self.preview_serial, &mut self.preview, "program");
        if self.studio() {
            let sf = self.engine.shared.studio_preview.lock().clone();
            upd(&sf, &mut self.studio_serial, &mut self.studio_tex, "studio");
        } else {
            self.studio_tex = None; // MEMORY
        }
    }

    fn preview_panel(&mut self, ui: &mut egui::Ui) {
        if self.studio() {
            let w = ui.available_width();
            let h = ui.available_height();
            ui.horizontal(|ui| {
                ui.allocate_ui(EVec2::new(w / 2.0 - 45.0, h), |ui| {
                    ui.vertical_centered(|ui| ui.strong("プレビュー"));
                    let t = self.studio_tex.clone();
                    self.canvas_view(ui, t.as_ref(), true);
                });
                ui.vertical(|ui| {
                    ui.add_space(h / 2.0 - 20.0);
                    if ui
                        .add_sized([80.0, 32.0], egui::Button::new("トランジション"))
                        .clicked()
                    {
                        let s = self.engine.shared.collection.lock().current_scene.clone();
                        self.engine.transition_to(&s);
                    }
                });
                ui.allocate_ui(EVec2::new(ui.available_width(), h), |ui| {
                    ui.vertical_centered(|ui| ui.strong("番組"));
                    let t = self.preview.clone();
                    self.canvas_view(ui, t.as_ref(), false);
                });
            });
        } else {
            let t = self.preview.clone();
            self.canvas_view(ui, t.as_ref(), true);
        }
    }

    fn canvas_view(&mut self, ui: &mut egui::Ui, tex: Option<&TextureHandle>, editable: bool) {
        let (cw, ch) = {
            let p = self.engine.shared.profile.lock();
            (p.base_width as f32, p.base_height as f32)
        };
        let avail = ui.available_size();
        let scale = (avail.x / cw).min(avail.y / ch).max(0.01);
        let size = EVec2::new(cw * scale, ch * scale);
        let (outer, _) = ui.allocate_exact_size(avail, Sense::hover());
        let rect = Rect::from_center_size(outer.center(), size);
        let resp = ui.interact(
            rect,
            ui.scope_id().with(("canvas", editable)),
            Sense::click_and_drag(),
        );
        let painter = ui.painter_at(outer);
        painter.rect_filled(outer, 0.0, Color32::from_gray(24));
        match tex {
            Some(t) => {
                painter.image(
                    t.id(),
                    rect,
                    Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                    Color32::WHITE,
                );
            }
            None => {
                painter.rect_filled(rect, 0.0, Color32::BLACK);
            }
        }
        if let Some(err) = self.engine.shared.stats.lock().last_error.clone() {
            painter.text(
                rect.left_top() + EVec2::new(8.0, 8.0),
                egui::Align2::LEFT_TOP,
                err,
                egui::FontId::proportional(14.0),
                Color32::LIGHT_RED,
            );
        }
        if !editable {
            return;
        }
        let to_canvas = |p: Pos2| Vec2::new((p.x - rect.min.x) / scale, (p.y - rect.min.y) / scale);
        let to_screen = |v: Vec2| Pos2::new(rect.min.x + v.x * scale, rect.min.y + v.y * scale);

        if resp.drag_started() || resp.clicked() {
            if let Some(p) = resp.interact_pointer_pos() {
                let cp = to_canvas(p);
                let hit = {
                    let c = self.engine.shared.collection.lock();
                    c.scene(&c.current_scene).and_then(|s| {
                        s.items
                            .iter()
                            .rev()
                            .find(|i| i.visible && !i.locked && i.contains(cp))
                            .map(|i| (i.id, i.pos))
                    })
                };
                self.selected_item = hit.map(|h| h.0);
                if resp.drag_started() {
                    self.drag = hit.map(|(id, pos)| Drag {
                        item: id,
                        start_pos: pos,
                        start_canvas: cp,
                    });
                }
            }
        }
        if resp.dragged() {
            if let (Some(d), Some(p)) = (&self.drag, resp.interact_pointer_pos()) {
                let cp = to_canvas(p);
                let (id, sp, sc) = (d.item, d.start_pos, d.start_canvas);
                self.with_coll(|c| {
                    let cur = c.current_scene.clone();
                    if let Some(it) = c.scene_mut(&cur).and_then(|s| s.item_mut(id)) {
                        it.pos =
                            Vec2::new((sp.x + cp.x - sc.x).round(), (sp.y + cp.y - sc.y).round());
                        it.last_width = u32::MAX;
                    }
                });
            }
        }
        if resp.drag_stopped() {
            self.drag = None;
        }
        if let Some(id) = self.selected_item {
            let (dx, dy) = ui.input(|i| {
                let mut d = (0.0, 0.0);
                if i.key_pressed(egui::Key::ArrowLeft) {
                    d.0 -= 1.0;
                }
                if i.key_pressed(egui::Key::ArrowRight) {
                    d.0 += 1.0;
                }
                if i.key_pressed(egui::Key::ArrowUp) {
                    d.1 -= 1.0;
                }
                if i.key_pressed(egui::Key::ArrowDown) {
                    d.1 += 1.0;
                }
                d
            });
            if (dx, dy) != (0.0, 0.0) && resp.hovered() {
                self.with_coll(|c| {
                    let cur = c.current_scene.clone();
                    if let Some(it) = c.scene_mut(&cur).and_then(|s| s.item_mut(id)) {
                        it.pos.x += dx;
                        it.pos.y += dy;
                        it.last_width = u32::MAX;
                    }
                });
            }
            {
                let c = self.engine.shared.collection.lock();
                if let Some(it) = c
                    .scene(&c.current_scene)
                    .and_then(|s| s.items.iter().find(|i| i.id == id))
                {
                    let pts: Vec<Pos2> = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)]
                        .iter()
                        .map(|&(x, y)| to_screen(it.box_transform.apply(Vec2::new(x, y))))
                        .collect();
                    for i in 0..4 {
                        painter.line_segment(
                            [pts[i], pts[(i + 1) % 4]],
                            Stroke::new(1.5, Color32::from_rgb(255, 64, 64)),
                        );
                        painter.rect_filled(
                            Rect::from_center_size(pts[i], EVec2::splat(6.0)),
                            0.0,
                            Color32::from_rgb(255, 64, 64),
                        );
                    }
                }
            }
            resp.context_menu(|ui| self.item_menu(ui, id));
        }
    }

    // ------------------------------------------------------------ docks

    fn select_scene(&mut self, name: &str) {
        self.with_coll(|c| c.current_scene = name.to_string());
        if !self.studio() {
            self.engine.transition_to(name);
        }
        self.selected_item = None;
    }

    fn scenes_dock(&mut self, ui: &mut egui::Ui) {
        ui.strong("シーン");
        let (order, current, program) = {
            let c = self.engine.shared.collection.lock();
            (
                c.scene_order.clone(),
                c.current_scene.clone(),
                c.current_program_scene.clone(),
            )
        };
        let studio = self.studio();
        egui::ScrollArea::vertical()
            .id_salt("scenes")
            .max_height(ui.available_height() - 30.0)
            .show(ui, |ui| {
                for name in &order {
                    let label = if studio && *name == program {
                        format!("● {name}")
                    } else {
                        name.clone()
                    };
                    let r = ui.selectable_label(*name == current, label);
                    if r.clicked() && *name != current {
                        self.select_scene(name);
                    }
                    if r.double_clicked() && studio {
                        self.engine.transition_to(name);
                    }
                    r.context_menu(|ui| {
                        if ui.button("名前を変更").clicked() {
                            self.rename = Some((name.clone(), name.clone()));
                            ui.close();
                        }
                        if ui.button("削除").clicked() {
                            self.remove_scene(name);
                            ui.close();
                        }
                    });
                }
            });
        ui.horizontal(|ui| {
            if ui
                .small_button("＋")
                .on_hover_text("シーンを追加")
                .clicked()
            {
                let n = self.unique_name("シーン");
                self.new_scene = Some(n);
            }
            if ui
                .small_button("－")
                .on_hover_text("シーンを削除")
                .clicked()
            {
                self.remove_scene(&current);
            }
            if ui.small_button("▲").clicked() {
                self.with_coll(|c| move_in(&mut c.scene_order, &current, -1));
            }
            if ui.small_button("▼").clicked() {
                self.with_coll(|c| move_in(&mut c.scene_order, &current, 1));
            }
        });
    }

    fn remove_scene(&mut self, name: &str) {
        let n = self.engine.shared.collection.lock().scenes.len();
        if n <= 1 {
            self.msg("最後のシーンは削除できません");
            return;
        }
        let name = name.to_string();
        let next = self.with_coll(|c| {
            c.remove_scene(&name);
            let first = c.scene_order.first().cloned().unwrap_or_default();
            if c.current_scene == name {
                c.current_scene = first.clone();
            }
            first
        });
        self.engine.transition_to(&next);
    }

    fn unique_name(&self, base: &str) -> String {
        let c = self.engine.shared.collection.lock();
        let exists =
            |n: &str| c.source(n).is_some() || c.global_audio.iter().any(|(_, s)| s.name == n);
        if !exists(base) {
            return base.to_string();
        }
        (2..)
            .map(|i| format!("{base} {i}"))
            .find(|n| !exists(n))
            .unwrap()
    }

    fn sources_dock(&mut self, ui: &mut egui::Ui) {
        ui.strong("ソース");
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
        egui::ScrollArea::vertical()
            .id_salt("sources")
            .max_height(ui.available_height() - 30.0)
            .show(ui, |ui| {
                for (id, name, visible, locked, sid) in items {
                    ui.horizontal(|ui| {
                        let mut v = visible;
                        if ui
                            .checkbox(&mut v, "")
                            .on_hover_text("表示/非表示")
                            .changed()
                        {
                            self.with_coll(|c| {
                                if let Some(it) = c.scene_mut(&scene).and_then(|s| s.item_mut(id)) {
                                    it.visible = v;
                                }
                            });
                        }
                        let mut l = locked;
                        if ui.toggle_value(&mut l, "固定").changed() {
                            self.with_coll(|c| {
                                if let Some(it) = c.scene_mut(&scene).and_then(|s| s.item_mut(id)) {
                                    it.locked = l;
                                }
                            });
                        }
                        let r = ui
                            .selectable_label(self.selected_item == Some(id), &name)
                            .on_hover_text(type_label(&sid));
                        if r.clicked() {
                            self.selected_item = Some(id);
                        }
                        if r.double_clicked() {
                            self.open_props(&name);
                        }
                        r.context_menu(|ui| {
                            self.selected_item = Some(id);
                            self.item_menu(ui, id)
                        });
                    });
                }
            });
        ui.horizontal(|ui| {
            ui.menu_button("＋", |ui| {
                for (id, label) in ADDABLE {
                    if ui.button(*label).clicked() {
                        self.add_source(id, label);
                        ui.close();
                    }
                }
                ui.separator();
                ui.menu_button("既存のソースを追加", |ui| {
                    let existing: Vec<String> = {
                        let c = self.engine.shared.collection.lock();
                        c.sources
                            .iter()
                            .filter(|s| {
                                s.kind == SourceKind::Input
                                    || (s.kind == SourceKind::Scene && s.name != scene)
                            })
                            .map(|s| s.name.clone())
                            .collect()
                    };
                    for n in existing {
                        if ui.button(&n).clicked() {
                            self.with_coll(|c| {
                                if let Some(s) = c.scene_mut(&scene) {
                                    s.add(n.clone());
                                }
                            });
                            ui.close();
                        }
                    }
                });
            });
            if ui
                .small_button("－")
                .on_hover_text("選択したソースを削除")
                .clicked()
            {
                if let Some(id) = self.selected_item.take() {
                    self.with_coll(|c| {
                        if let Some(s) = c.scene_mut(&scene) {
                            s.remove(id)
                        }
                    });
                }
            }
            if ui
                .small_button("設定")
                .on_hover_text("プロパティ")
                .clicked()
            {
                if let Some(n) = self.selected_source_name() {
                    self.open_props(&n);
                }
            }
            if ui.small_button("▲").clicked() {
                if let Some(id) = self.selected_item {
                    self.with_coll(|c| c.scene_mut(&scene).map(|s| s.reorder(id, 1)));
                }
            }
            if ui.small_button("▼").clicked() {
                if let Some(id) = self.selected_item {
                    self.with_coll(|c| c.scene_mut(&scene).map(|s| s.reorder(id, -1)));
                }
            }
        });
    }

    fn selected_source_name(&self) -> Option<String> {
        let id = self.selected_item?;
        let c = self.engine.shared.collection.lock();
        c.scene(&c.current_scene)?
            .items
            .iter()
            .find(|i| i.id == id)
            .map(|i| i.source.clone())
    }

    fn add_source(&mut self, id: &str, label: &str) {
        let name = self.unique_name(label);
        let canvas = {
            let p = self.engine.shared.profile.lock();
            (p.base_width, p.base_height)
        };
        let new_id = self.with_coll(|c| {
            let scene = c.current_scene.clone();
            if id == "scene" {
                c.add_scene(&name);
            } else {
                let mut s = Source::new(id, &name);
                match id {
                    "wasapi_input_capture" | "wasapi_output_capture" => {
                        s.settings.insert("device_id".into(), "default".into());
                    }
                    "color_source_v3" => {
                        s.settings.insert("color".into(), (0xFFD1D1D1u32 as i64).into());
                        s.settings.insert("width".into(), (canvas.0 as i64).into());
                        s.settings.insert("height".into(), (canvas.1 as i64).into());
                    }
                    "monitor_capture" => {
                        s.settings.insert("capture_cursor".into(), true.into());
                    }
                    "text_gdiplus_v3" => {
                        s.settings.insert("text".into(), "テキスト".into());
                        s.settings.insert(
                            "font".into(),
                            serde_json::json!({"face": "Yu Gothic UI", "size": 96, "style": "Regular", "flags": 0}),
                        );
                    }
                    _ => {}
                }
                c.sources.push(s);
            }
            c.scene_mut(&scene).map(|s| s.add(name.clone()).id)
        });
        self.selected_item = new_id;
        if id != "scene" {
            self.open_props(&name);
        }
    }

    fn open_props(&mut self, name: &str) {
        self.refresh_device_lists();
        let dev = self
            .engine
            .shared
            .collection
            .lock()
            .source(name)
            .filter(|s| s.id == "dshow_input")
            .and_then(|s| s.setting_str("video_device_id").map(String::from));
        self.camera_modes = dev
            .filter(|d| !d.is_empty())
            .map(|d| camera::resolutions(&d))
            .unwrap_or_default();
        self.props = Some(name.to_string());
    }

    fn item_menu(&mut self, ui: &mut egui::Ui, id: i64) {
        let canvas = {
            let p = self.engine.shared.profile.lock();
            Vec2::new(p.base_width as f32, p.base_height as f32)
        };
        let edit = |app: &mut Self, f: &dyn Fn(&mut obsr_core::SceneItem)| {
            app.with_coll(|c| {
                let cur = c.current_scene.clone();
                if let Some(it) = c.scene_mut(&cur).and_then(|s| s.item_mut(id)) {
                    f(it);
                    it.last_width = u32::MAX;
                }
            });
        };
        if ui.button("プロパティ").clicked() {
            if let Some(n) = self.selected_source_name() {
                self.open_props(&n);
            }
            ui.close();
        }
        if ui.button("フィルタ").clicked() {
            if let Some(n) = self.selected_source_name() {
                self.filters = Some((n, None));
            }
            ui.close();
        }
        if ui.button("名前を変更").clicked() {
            if let Some(n) = self.selected_source_name() {
                self.rename = Some((n.clone(), n));
            }
            ui.close();
        }
        ui.menu_button("変換", |ui| {
            if ui.button("変換をリセット").clicked() {
                edit(self, &|it| {
                    it.pos = Vec2::ZERO;
                    it.scale = Vec2::ONE;
                    it.rot = 0.0;
                    it.crop = Crop::default();
                    it.bounds_type = BoundsType::None;
                    it.align = Align::TOP_LEFT;
                });
                ui.close();
            }
            if ui.button("画面に合わせる").clicked() {
                edit(self, &move |it| {
                    it.bounds_type = BoundsType::ScaleInner;
                    it.bounds_align = Align(Align::CENTER);
                    it.bounds = canvas;
                    it.pos = Vec2::ZERO;
                    it.align = Align::TOP_LEFT;
                    it.rot = 0.0;
                });
                ui.close();
            }
            if ui.button("画面に引き伸ばす").clicked() {
                edit(self, &move |it| {
                    it.bounds_type = BoundsType::Stretch;
                    it.bounds = canvas;
                    it.pos = Vec2::ZERO;
                    it.align = Align::TOP_LEFT;
                    it.rot = 0.0;
                });
                ui.close();
            }
            if ui.button("画面の中央に配置").clicked() {
                edit(self, &move |it| {
                    it.align = Align(Align::CENTER);
                    it.pos = Vec2::new(canvas.x / 2.0, canvas.y / 2.0);
                });
                ui.close();
            }
            if ui.button("時計回りに90度回転").clicked() {
                edit(self, &|it| it.rot = (it.rot + 90.0) % 360.0);
                ui.close();
            }
            if ui.button("水平反転").clicked() {
                edit(self, &|it| it.scale.x = -it.scale.x);
                ui.close();
            }
            if ui.button("垂直反転").clicked() {
                edit(self, &|it| it.scale.y = -it.scale.y);
                ui.close();
            }
        });
        if ui.button("削除").clicked() {
            self.with_coll(|c| {
                let cur = c.current_scene.clone();
                if let Some(s) = c.scene_mut(&cur) {
                    s.remove(id);
                }
            });
            self.selected_item = None;
            ui.close();
        }
    }

    fn mixer_dock(&mut self, ui: &mut egui::Ui) {
        ui.strong("音声ミキサー");
        let list: Vec<Source> = {
            let c = self.engine.shared.collection.lock();
            let mut v: Vec<Source> = c.global_audio.iter().map(|(_, s)| s.clone()).collect();
            if let Some(sc) = c.scene(&c.current_scene) {
                for it in &sc.items {
                    if let Some(s) = c.source(&it.source) {
                        if s.has_audio() && !v.iter().any(|x| x.name == s.name) {
                            v.push(s.clone());
                        }
                    }
                }
            }
            v
        };
        let levels = self.engine.shared.levels.lock().clone();
        egui::ScrollArea::vertical()
            .id_salt("mixer")
            .show(ui, |ui| {
                for s in list {
                    let peak = levels
                        .get(&s.name)
                        .map(|v| v.iter().cloned().fold(f32::NEG_INFINITY, f32::max))
                        .unwrap_or(f32::NEG_INFINITY);
                    ui.horizontal(|ui| {
                        let r = ui.label(&s.name);
                        let name = s.name.clone();
                        r.context_menu(|ui| {
                            if ui.button("フィルタ").clicked() {
                                self.filters = Some((name.clone(), None));
                                ui.close();
                            }
                            if ui.button("プロパティ").clicked() {
                                self.open_props(&name);
                                ui.close();
                            }
                        });
                        if ui
                            .small_button("フィルタ")
                            .on_hover_text("フィルタ")
                            .clicked()
                        {
                            self.filters = Some((s.name.clone(), None));
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let db = obsr_core::audio::mul_to_db(s.volume);
                            ui.label(if db.is_finite() {
                                format!("{db:.1} dB")
                            } else {
                                "-inf dB".into()
                            });
                        });
                    });
                    let (r, _) = ui
                        .allocate_exact_size(EVec2::new(ui.available_width(), 8.0), Sense::hover());
                    let p = ui.painter();
                    p.rect_filled(r, 0.0, Color32::from_gray(40));
                    let frac = ((peak + 60.0) / 60.0).clamp(0.0, 1.0);
                    let col = if peak > -9.0 {
                        Color32::from_rgb(220, 60, 60)
                    } else if peak > -20.0 {
                        Color32::from_rgb(220, 200, 60)
                    } else {
                        Color32::from_rgb(70, 200, 90)
                    };
                    p.rect_filled(
                        Rect::from_min_size(r.min, EVec2::new(r.width() * frac, r.height())),
                        0.0,
                        col,
                    );
                    ui.horizontal(|ui| {
                        let mut def = self.fader.db_to_def(obsr_core::audio::mul_to_db(s.volume));
                        ui.spacing_mut().slider_width = (ui.available_width() - 70.0).max(60.0);
                        let changed = ui
                            .add(egui::Slider::new(&mut def, 0.0..=1.0).show_value(false))
                            .changed();
                        let mut muted = s.muted;
                        let mute = ui.toggle_value(&mut muted, "ミュート").changed();
                        if changed || mute {
                            let vol = obsr_core::audio::db_to_mul(self.fader.def_to_db(def));
                            let name = s.name.clone();
                            self.with_coll(|c| {
                                if let Some(src) = source_any_mut(c, &name) {
                                    if changed {
                                        src.volume = vol;
                                    }
                                    if mute {
                                        src.muted = muted;
                                    }
                                }
                            });
                        }
                    });
                    ui.separator();
                }
            });
    }

    fn transitions_dock(&mut self, ui: &mut egui::Ui) {
        ui.strong("シーントランジション");
        let (list, mut cur, mut dur) = {
            let c = self.engine.shared.collection.lock();
            (
                c.transitions.clone(),
                c.current_transition.clone(),
                c.transition_duration_ms,
            )
        };
        let label = |t: &Transition| {
            let kind = props::TRANSITIONS
                .iter()
                .find(|(i, _)| *i == t.id)
                .map(|(_, l)| l.to_string())
                .unwrap_or(t.id.clone());
            if t.name == "Fade" || t.name == "Cut" || t.name == kind {
                kind
            } else {
                t.name.clone()
            }
        };
        let before = (cur.clone(), dur);
        ui.horizontal(|ui| {
            let sel = list
                .iter()
                .find(|t| t.name == cur)
                .map(label)
                .unwrap_or(cur.clone());
            egui::ComboBox::from_id_salt("transition")
                .selected_text(sel)
                .show_ui(ui, |ui| {
                    for t in &list {
                        ui.selectable_value(&mut cur, t.name.clone(), label(t));
                    }
                });
            ui.menu_button("＋", |ui| {
                for (id, l) in props::TRANSITIONS {
                    if ui.button(*l).clicked() {
                        let name = {
                            let c = self.engine.shared.collection.lock();
                            let base = l.to_string();
                            if c.transitions.iter().any(|t| t.name == base) {
                                (2..)
                                    .map(|i| format!("{base} {i}"))
                                    .find(|n| !c.transitions.iter().any(|t| &t.name == n))
                                    .unwrap()
                            } else {
                                base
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
                        ui.close();
                    }
                }
            });
            if ui
                .small_button("設定")
                .on_hover_text("トランジションのプロパティ")
                .clicked()
            {
                self.transition_props = true;
            }
        });
        ui.horizontal(|ui| {
            ui.label("期間");
            ui.add(
                egui::DragValue::new(&mut dur)
                    .range(50..=20000)
                    .suffix(" ms")
                    .speed(10),
            );
        });
        if (cur.clone(), dur) != before {
            self.with_coll(|c| {
                c.current_transition = cur;
                c.transition_duration_ms = dur;
            });
        }
    }

    fn controls_dock(&mut self, ui: &mut egui::Ui) {
        ui.strong("コントロール");
        let w = ui.available_width();
        let streaming = self.engine.is_active(OutputKind::Streaming);
        let recording = self.engine.is_active(OutputKind::Recording);
        let replay = self.engine.is_active(OutputKind::ReplayBuffer);
        if ui
            .add_sized(
                [w, 24.0],
                egui::Button::new(if streaming {
                    "配信終了"
                } else {
                    "配信開始"
                }),
            )
            .clicked()
        {
            self.toggle_output(OutputKind::Streaming);
        }
        if ui
            .add_sized(
                [w, 24.0],
                egui::Button::new(if recording {
                    "録画終了"
                } else {
                    "録画開始"
                }),
            )
            .clicked()
        {
            self.toggle_output(OutputKind::Recording);
        }
        ui.horizontal(|ui| {
            let bw = if replay { w - 50.0 } else { w };
            let label = if replay {
                "リプレイバッファ停止"
            } else {
                "リプレイバッファ開始"
            };
            if ui.add_sized([bw, 24.0], egui::Button::new(label)).clicked() {
                self.toggle_output(OutputKind::ReplayBuffer);
            }
            if replay
                && ui
                    .add_sized([42.0, 24.0], egui::Button::new("保存"))
                    .on_hover_text("リプレイ保存")
                    .clicked()
            {
                if let Err(e) = self.engine.save_replay() {
                    self.msg(e);
                }
            }
        });
        let studio = self.studio();
        if ui
            .add_sized(
                [w, 24.0],
                egui::Button::new("スタジオモード").selected(studio),
            )
            .clicked()
        {
            self.engine
                .shared
                .studio_mode
                .store(!studio, Ordering::Relaxed);
            if studio {
                // leaving studio mode shows the program scene, like OBS
                self.with_coll(|c| c.current_scene = c.current_program_scene.clone());
            }
        }
        ui.add_enabled(
            false,
            egui::Button::new("仮想カメラ開始").min_size(EVec2::new(w, 24.0)),
        )
        .on_disabled_hover_text("今後のフェーズで移植予定");
        if ui.add_sized([w, 24.0], egui::Button::new("設定")).clicked() {
            self.open_settings();
        }
        if ui.add_sized([w, 24.0], egui::Button::new("終了")).clicked() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        let st = self.engine.shared.stats.lock().clone();
        let fmt_t = |since: Option<u64>| {
            since.map(|s| {
                let secs = (now_ns() - s) / 1_000_000_000;
                format!("{:02}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60)
            })
        };
        ui.horizontal(|ui| {
            if let Some((m, t)) = &self.message {
                if t.elapsed() < Duration::from_secs(8) {
                    ui.label(m);
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(format!("{:.2} / {:.0} FPS", st.render_ms, st.fps));
                let pct = if st.total_frames > 0 {
                    st.skipped_frames as f64 * 100.0 / st.total_frames as f64
                } else {
                    0.0
                };
                ui.label(format!("スキップ {} ({:.1}%)", st.skipped_frames, pct));
                ui.label(format!(
                    "メモリ {:.0} MB",
                    process_memory_bytes() as f64 / 1048576.0
                ));
                ui.label(format!(
                    "REC {}",
                    fmt_t(st.recording_since).unwrap_or_else(|| "00:00:00".into())
                ));
                ui.label(format!(
                    "LIVE {}",
                    fmt_t(st.streaming_since).unwrap_or_else(|| "00:00:00".into())
                ));
                if st.replay_since.is_some() {
                    ui.label("リプレイバッファ作動中");
                }
            });
        });
    }

    // ------------------------------------------------------------ dialogs

    fn dialogs(&mut self, ctx: &egui::Context) {
        if let Some(mut name) = self.new_scene.take() {
            let mut open = true;
            let mut done = false;
            egui::Window::new("シーンを追加")
                .collapsible(false)
                .open(&mut open)
                .show(ctx, |ui| {
                    ui.label("シーンの名前を入力してください");
                    ui.text_edit_singleline(&mut name).request_focus();
                    if ui.button("OK").clicked() || ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        done = true;
                    }
                });
            if done && !name.trim().is_empty() {
                let n = name.trim().to_string();
                if self.engine.shared.collection.lock().source(&n).is_some() {
                    self.msg("その名前は既に使われています");
                    self.new_scene = Some(n);
                } else {
                    self.with_coll(|c| c.add_scene(&n));
                    self.select_scene(&n);
                }
            } else if open && !done {
                self.new_scene = Some(name);
            }
        }
        if let Some((old, mut new)) = self.rename.take() {
            let mut open = true;
            let mut done = false;
            egui::Window::new("名前を変更")
                .collapsible(false)
                .open(&mut open)
                .show(ctx, |ui| {
                    ui.text_edit_singleline(&mut new);
                    if ui.button("OK").clicked() || ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        done = true;
                    }
                });
            if done {
                let ok = self.with_coll(|c| new == old || c.rename_source(&old, new.trim()));
                if !ok {
                    self.msg("その名前は既に使われています");
                }
            } else if open {
                self.rename = Some((old, new));
            }
        }
        self.props_window(ctx);
        self.filters_window(ctx);
        self.transition_window(ctx);
        self.settings_window(ctx);
    }

    fn find_source(&self, name: &str) -> Option<Source> {
        let c = self.engine.shared.collection.lock();
        c.source(name).cloned().or_else(|| {
            c.global_audio
                .iter()
                .find(|(_, s)| s.name == name)
                .map(|(_, s)| s.clone())
        })
    }

    fn props_window(&mut self, ctx: &egui::Context) {
        let Some(name) = self.props.clone() else {
            return;
        };
        let Some(src) = self.find_source(&name) else {
            self.props = None;
            return;
        };
        let mut s = src.settings.clone();
        let mut monitoring = src.monitoring_type;
        let mut sync_ms = (src.sync / 1_000_000) as i32;
        let mut open = true;
        egui::Window::new(format!("'{}' のプロパティ", name)).open(&mut open).default_width(440.0).show(ctx, |ui| {
            match src.id.as_str() {
                "monitor_capture" => {
                    let cur = s.get("monitor_id").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    let cur_label = self
                        .monitors
                        .iter()
                        .find(|m| m.device == cur)
                        .map(|m| format!("{} ({}x{})", m.device, m.width, m.height))
                        .unwrap_or_else(|| "（既定のモニター）".into());
                    egui::ComboBox::from_label("ディスプレイ").selected_text(cur_label).show_ui(ui, |ui| {
                        for (i, m) in self.monitors.iter().enumerate() {
                            let l = format!("{} ({}x{}){}", m.device, m.width, m.height, if m.primary { " [プライマリ]" } else { "" });
                            if ui.selectable_label(m.device == cur, l).clicked() {
                                s.insert("monitor_id".into(), m.device.clone().into());
                                s.insert("monitor".into(), (i as i64).into());
                            }
                        }
                    });
                    let mut cursor = s.get("capture_cursor").and_then(|v| v.as_bool()).unwrap_or(true);
                    if ui.checkbox(&mut cursor, "カーソルをキャプチャ").changed() {
                        s.insert("capture_cursor".into(), cursor.into());
                    }
                }
                "window_capture" | "game_capture" => {
                    if src.id == "game_capture" {
                        ui.colored_label(Color32::YELLOW, "ゲームキャプチャ（フック方式）は移植中です。現在はウィンドウキャプチャとして動作します。");
                    }
                    let cur = s.get("window").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    let cur_label = cur
                        .split(':')
                        .next()
                        .map(|t| t.replace("#3A", ":"))
                        .filter(|t| !t.is_empty())
                        .unwrap_or_else(|| "（未選択）".into());
                    egui::ComboBox::from_label("ウィンドウ").selected_text(cur_label).width(300.0).show_ui(ui, |ui| {
                        for w in &self.windows {
                            let id = w.obs_id();
                            if ui.selectable_label(id == cur, format!("[{}]: {}", w.exe, w.title)).clicked() {
                                s.insert("window".into(), id.into());
                                s.insert("capture_mode".into(), "window".into());
                            }
                        }
                    });
                    if ui.button("ウィンドウ一覧を更新").clicked() {
                        self.windows = capture::windows();
                    }
                    let mut cursor = s.get("cursor").and_then(|v| v.as_bool()).unwrap_or(true);
                    if ui.checkbox(&mut cursor, "カーソルをキャプチャ").changed() {
                        s.insert("cursor".into(), cursor.into());
                    }
                }
                "dshow_input" => {
                    let cur = s.get("video_device_id").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    let cur_label = cur
                        .split(':')
                        .next()
                        .map(|t| t.replace("#3A", ":"))
                        .filter(|t| !t.is_empty())
                        .unwrap_or_else(|| "（未選択）".into());
                    let mut picked = None;
                    egui::ComboBox::from_label("デバイス").selected_text(cur_label).width(300.0).show_ui(ui, |ui| {
                        for d in &self.cameras {
                            let id = d.obs_id();
                            if ui.selectable_label(id == cur, &d.name).clicked() {
                                picked = Some(id);
                            }
                        }
                    });
                    if let Some(id) = picked {
                        self.camera_modes = camera::resolutions(&id);
                        s.insert("video_device_id".into(), id.into());
                    }
                    let mut custom = s.get("res_type").and_then(|v| v.as_i64()).unwrap_or(0) == 1;
                    if ui.checkbox(&mut custom, "解像度を指定する").changed() {
                        s.insert("res_type".into(), (custom as i64).into());
                    }
                    if custom {
                        let cur_res = s.get("resolution").and_then(|v| v.as_str()).unwrap_or("").to_string();
                        egui::ComboBox::from_label("解像度").selected_text(cur_res.clone()).show_ui(ui, |ui| {
                            for (w, h) in &self.camera_modes {
                                let r = format!("{w}x{h}");
                                if ui.selectable_label(r == cur_res, &r).clicked() {
                                    s.insert("resolution".into(), r.into());
                                }
                            }
                        });
                    }
                    ui.label("キャプチャボードの音声は「音声入力キャプチャ」で追加してください。");
                }
                "wasapi_input_capture" | "wasapi_output_capture" => {
                    let devs = if src.id == "wasapi_input_capture" { &self.in_devices } else { &self.out_devices };
                    let cur = s.get("device_id").and_then(|v| v.as_str()).unwrap_or("default").to_string();
                    let cur_label = if cur == "default" {
                        "既定".to_string()
                    } else {
                        devs.iter().find(|d| d.id == cur).map(|d| d.name.clone()).unwrap_or(cur.clone())
                    };
                    egui::ComboBox::from_label("デバイス").selected_text(cur_label).width(300.0).show_ui(ui, |ui| {
                        if ui.selectable_label(cur == "default", "既定").clicked() {
                            s.insert("device_id".into(), "default".into());
                        }
                        for d in devs {
                            if ui.selectable_label(d.id == cur, &d.name).clicked() {
                                s.insert("device_id".into(), d.id.clone().into());
                            }
                        }
                    });
                }
                "image_source" => {
                    props::edit(ui, "img", &[props::Param { key: "file", label: "画像ファイル", kind: props::Kind::File }], &mut s);
                }
                id if id.starts_with("text_gdiplus") || id.starts_with("text_ft2") => {
                    text_props(ui, &mut s);
                }
                id if id.starts_with("color_source") => {
                    use props::{Kind, Param};
                    props::edit(
                        ui,
                        "color",
                        &[
                            Param { key: "color", label: "色", kind: Kind::Color(0xFFD1D1D1, true) },
                            Param { key: "width", label: "幅", kind: Kind::Int(1, 16384, 1920) },
                            Param { key: "height", label: "高さ", kind: Kind::Int(1, 16384, 1080) },
                        ],
                        &mut s,
                    );
                }
                other => {
                    ui.colored_label(Color32::YELLOW, format!("ソース種類 '{other}' はまだ移植されていません。設定は保持されます。"));
                    ui.add(
                        egui::Label::new(egui::RichText::new(serde_json::to_string_pretty(&s).unwrap_or_default()).monospace())
                            .wrap(),
                    );
                }
            }
            if src.has_audio() {
                ui.separator();
                ui.strong("詳細オーディオプロパティ");
                ui.horizontal(|ui| {
                    ui.label("同期オフセット");
                    ui.add(egui::DragValue::new(&mut sync_ms).range(-950..=20000).suffix(" ms"));
                });
                let names = ["モニターオフ", "モニターのみ（出力はミュート）", "モニターと出力"];
                ui.horizontal(|ui| {
                    ui.label("音声モニタリング");
                    egui::ComboBox::from_id_salt("monitoring")
                        .selected_text(names[monitoring.clamp(0, 2) as usize])
                        .show_ui(ui, |ui| {
                            for (i, n) in names.iter().enumerate() {
                                ui.selectable_value(&mut monitoring, i as i64, *n);
                            }
                        });
                });
            }
        });
        let sync = sync_ms as i64 * 1_000_000;
        if s != src.settings || monitoring != src.monitoring_type || sync != src.sync {
            self.with_coll(|c| {
                if let Some(x) = source_any_mut(c, &name) {
                    x.settings = s;
                    x.monitoring_type = monitoring;
                    x.sync = sync;
                }
            });
        }
        if !open {
            self.props = None;
        }
    }

    fn filters_window(&mut self, ctx: &egui::Context) {
        let Some((name, mut sel)) = self.filters.clone() else {
            return;
        };
        let Some(src) = self.find_source(&name) else {
            self.filters = None;
            return;
        };
        let mut list = src.filters.clone();
        let mut open = true;
        egui::Window::new(format!("'{}' のフィルタ", name)).open(&mut open).default_width(560.0).show(ctx, |ui| {
            ui.horizontal_top(|ui| {
                ui.vertical(|ui| {
                    ui.set_width(200.0);
                    let mut remove = None;
                    let mut swap = None;
                    for (i, f) in list.iter_mut().enumerate() {
                        ui.horizontal(|ui| {
                            ui.checkbox(&mut f.enabled, "");
                            if ui.selectable_label(sel == Some(i), &f.name).clicked() {
                                sel = Some(i);
                            }
                        });
                    }
                    ui.horizontal(|ui| {
                        ui.menu_button("＋", |ui| {
                            let before = list.len();
                            if src.has_audio() {
                                ui.label("音声フィルタ");
                                add_filter_buttons(ui, AUDIO_FILTERS, &mut list);
                            }
                            if src.has_video() && src.kind != SourceKind::Scene {
                                ui.separator();
                                ui.label("エフェクトフィルタ");
                                add_filter_buttons(ui, VIDEO_FILTERS, &mut list);
                            }
                            if list.len() > before {
                                sel = Some(list.len() - 1);
                            }
                        });
                        if ui.small_button("－").clicked() {
                            remove = sel;
                        }
                        if ui.small_button("▲").clicked() {
                            swap = sel.filter(|&i| i > 0).map(|i| (i, i - 1));
                        }
                        if ui.small_button("▼").clicked() {
                            swap = sel.filter(|&i| i + 1 < list.len()).map(|i| (i, i + 1));
                        }
                    });
                    if let Some(i) = remove {
                        if i < list.len() {
                            list.remove(i);
                            sel = None;
                        }
                    }
                    if let Some((a, b)) = swap {
                        list.swap(a, b);
                        sel = Some(b);
                    }
                });
                ui.separator();
                ui.vertical(|ui| {
                    if let Some(f) = sel.and_then(|i| list.get_mut(i)) {
                        ui.strong(&f.name);
                        let params = props::params(&f.id);
                        if params.is_empty() {
                            ui.label(match f.id.as_str() {
                                "noise_suppress_filter" | "noise_suppress_filter_v2" => "RNNoise（高品質）でノイズを抑制します。",
                                "invert_polarity_filter" => "音声の極性を反転します。",
                                _ => "このフィルタはまだ移植されていません（設定は保持されます）。",
                            });
                        } else {
                            let salt = format!("f{}", f.name);
                            props::edit(ui, &salt, &params, &mut f.settings);
                        }
                    } else {
                        ui.label("フィルタを選択するか、＋で追加してください。");
                    }
                });
            });
        });
        let changed = list.len() != src.filters.len()
            || list.iter().zip(&src.filters).any(|(a, b)| {
                a.name != b.name
                    || a.enabled != b.enabled
                    || a.settings != b.settings
                    || a.id != b.id
            });
        if changed {
            self.with_coll(|c| {
                if let Some(x) = source_any_mut(c, &name) {
                    x.filters = list;
                }
            });
        }
        self.filters = open.then_some((name, sel));
    }

    fn transition_window(&mut self, ctx: &egui::Context) {
        if !self.transition_props {
            return;
        }
        let (name, tr) = {
            let c = self.engine.shared.collection.lock();
            (
                c.current_transition.clone(),
                c.transitions
                    .iter()
                    .find(|t| t.name == c.current_transition)
                    .cloned(),
            )
        };
        let Some(tr) = tr else {
            self.transition_props = false;
            return;
        };
        let mut s = tr.settings.clone();
        let mut open = true;
        egui::Window::new(format!("トランジション '{}' のプロパティ", name))
            .open(&mut open)
            .show(ctx, |ui| {
                let params = props::params(&tr.id);
                if params.is_empty() {
                    ui.label("設定項目はありません。");
                } else {
                    props::edit(ui, "tr", &params, &mut s);
                }
            });
        if s != tr.settings {
            self.with_coll(|c| {
                if let Some(t) = c.transitions.iter_mut().find(|t| t.name == name) {
                    t.settings = s;
                }
            });
        }
        self.transition_props = open;
    }

    fn settings_window(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.settings.take() else {
            return;
        };
        let mut open = true;
        let mut apply = false;
        let mut cancel = false;
        let out_devices = self.out_devices.clone();
        egui::Window::new("設定")
            .open(&mut open)
            .default_width(560.0)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    for (i, l) in ["配信", "出力", "音声", "映像", "ホットキー"]
                        .iter()
                        .enumerate()
                    {
                        ui.selectable_value(&mut d.tab, i as u8, *l);
                    }
                });
                ui.separator();
                let p = &mut d.profile;
                egui::ScrollArea::vertical()
                    .max_height(420.0)
                    .show(ui, |ui| {
                        egui::Grid::new("settings")
                            .num_columns(2)
                            .spacing([12.0, 8.0])
                            .show(ui, |ui| match d.tab {
                                0 => {
                                    ui.label("サーバー");
                                    ui.add(
                                        egui::TextEdit::singleline(&mut p.stream_server)
                                            .hint_text("rtmp://live.twitch.tv/app")
                                            .desired_width(320.0),
                                    );
                                    ui.end_row();
                                    ui.label("ストリームキー");
                                    ui.add(
                                        egui::TextEdit::singleline(&mut p.stream_key)
                                            .password(true)
                                            .desired_width(320.0),
                                    );
                                    ui.end_row();
                                }
                                1 => {
                                    ui.label("映像エンコーダ");
                                    egui::ComboBox::from_id_salt("enc")
                                        .selected_text(d.encoder.label())
                                        .show_ui(ui, |ui| {
                                            for e in VideoEncoder::ALL {
                                                ui.selectable_value(&mut d.encoder, e, e.label());
                                            }
                                        });
                                    ui.end_row();
                                    ui.label("映像ビットレート");
                                    ui.add(
                                        egui::DragValue::new(&mut p.video_bitrate_kbps)
                                            .range(200..=100000)
                                            .suffix(" Kbps")
                                            .speed(50),
                                    );
                                    ui.end_row();
                                    ui.label("音声ビットレート");
                                    egui::ComboBox::from_id_salt("ab")
                                        .selected_text(format!("{}", p.audio_bitrate_kbps))
                                        .show_ui(ui, |ui| {
                                            for b in [64u32, 96, 128, 160, 192, 256, 320] {
                                                ui.selectable_value(
                                                    &mut p.audio_bitrate_kbps,
                                                    b,
                                                    b.to_string(),
                                                );
                                            }
                                        });
                                    ui.end_row();
                                    ui.label("録画ファイルのパス");
                                    ui.horizontal(|ui| {
                                        ui.add(
                                            egui::TextEdit::singleline(&mut p.rec_path)
                                                .desired_width(240.0),
                                        );
                                        if ui.button("参照").clicked() {
                                            if let Some(f) = rfd::FileDialog::new().pick_folder() {
                                                p.rec_path = f.display().to_string();
                                            }
                                        }
                                    });
                                    ui.end_row();
                                    ui.label("録画フォーマット");
                                    egui::ComboBox::from_id_salt("fmt")
                                        .selected_text(p.rec_format.clone())
                                        .show_ui(ui, |ui| {
                                            for f in
                                                ["mkv", "hybrid_mp4", "mp4", "mov", "flv", "ts"]
                                            {
                                                ui.selectable_value(
                                                    &mut p.rec_format,
                                                    f.to_string(),
                                                    f,
                                                );
                                            }
                                        });
                                    ui.end_row();
                                    ui.label("リプレイバッファ 最大時間");
                                    ui.add(
                                        egui::DragValue::new(&mut p.replay_buffer_seconds)
                                            .range(5..=21600)
                                            .suffix(" 秒"),
                                    );
                                    ui.end_row();
                                }
                                2 => {
                                    ui.label("モニタリングデバイス");
                                    let cur = if d.monitoring == "default" {
                                        "既定".to_string()
                                    } else {
                                        out_devices
                                            .iter()
                                            .find(|x| x.id == d.monitoring)
                                            .map(|x| x.name.clone())
                                            .unwrap_or(d.monitoring.clone())
                                    };
                                    egui::ComboBox::from_id_salt("mon")
                                        .selected_text(cur)
                                        .width(300.0)
                                        .show_ui(ui, |ui| {
                                            ui.selectable_value(
                                                &mut d.monitoring,
                                                "default".to_string(),
                                                "既定",
                                            );
                                            for x in &out_devices {
                                                ui.selectable_value(
                                                    &mut d.monitoring,
                                                    x.id.clone(),
                                                    &x.name,
                                                );
                                            }
                                        });
                                    ui.end_row();
                                }
                                3 => {
                                    ui.label("基本(キャンバス)解像度");
                                    ui.horizontal(|ui| {
                                        ui.add(
                                            egui::DragValue::new(&mut p.base_width)
                                                .range(16..=8192),
                                        );
                                        ui.label("x");
                                        ui.add(
                                            egui::DragValue::new(&mut p.base_height)
                                                .range(16..=8192),
                                        );
                                    });
                                    ui.end_row();
                                    ui.label("出力(スケーリング)解像度");
                                    ui.horizontal(|ui| {
                                        ui.add(
                                            egui::DragValue::new(&mut p.output_width)
                                                .range(16..=8192),
                                        );
                                        ui.label("x");
                                        ui.add(
                                            egui::DragValue::new(&mut p.output_height)
                                                .range(16..=8192),
                                        );
                                    });
                                    ui.end_row();
                                    ui.label("FPS");
                                    let fps_now =
                                        format!("{:.2}", p.fps_num as f64 / p.fps_den as f64);
                                    egui::ComboBox::from_id_salt("fps")
                                        .selected_text(fps_now)
                                        .show_ui(ui, |ui| {
                                            for (n, dd, l) in [
                                                (30, 1, "30"),
                                                (60, 1, "60"),
                                                (30000, 1001, "29.97"),
                                                (60000, 1001, "59.94"),
                                                (24, 1, "24"),
                                                (25, 1, "25"),
                                                (50, 1, "50"),
                                                (120, 1, "120"),
                                            ] {
                                                if ui
                                                    .selectable_label(
                                                        p.fps_num == n && p.fps_den == dd,
                                                        l,
                                                    )
                                                    .clicked()
                                                {
                                                    p.fps_num = n;
                                                    p.fps_den = dd;
                                                }
                                            }
                                        });
                                    ui.end_row();
                                    ui.label("");
                                    ui.label("※ 映像設定の変更は再起動後に反映されます");
                                    ui.end_row();
                                }
                                _ => {
                                    ui.label("");
                                    ui.label("例: Ctrl+Shift+R、F9、Alt+1（ゲーム中でも使えます）");
                                    ui.end_row();
                                    for (action, combo) in d.hotkeys.iter_mut() {
                                        let label = HOTKEY_ACTIONS
                                            .iter()
                                            .find(|(a, _)| a == action)
                                            .map(|(_, l)| l.to_string())
                                            .unwrap_or_else(|| {
                                                format!(
                                                    "シーン「{}」に切替",
                                                    action.trim_start_matches("scene:")
                                                )
                                            });
                                        ui.label(label);
                                        ui.add(
                                            egui::TextEdit::singleline(combo).desired_width(200.0),
                                        );
                                        ui.end_row();
                                    }
                                }
                            });
                    });
                ui.separator();
                ui.horizontal(|ui| {
                    if ui.button("OK").clicked() {
                        apply = true;
                    }
                    if ui.button("キャンセル").clicked() {
                        cancel = true;
                    }
                });
            });
        if apply {
            let cur = self.engine.shared.profile.lock().clone();
            let mut live = d.profile.clone();
            live.base_width = cur.base_width;
            live.base_height = cur.base_height;
            live.output_width = cur.output_width;
            live.output_height = cur.output_height;
            live.fps_num = cur.fps_num;
            live.fps_den = cur.fps_den;
            *self.engine.shared.profile.lock() = live;
            *self.engine.shared.encoder.lock() = d.encoder;
            *self.engine.shared.monitoring_device.lock() = d.monitoring.clone();
            if let Err(e) = self.paths.save_profile(&d.profile, d.encoder.obs_id()) {
                self.msg(format!("設定を保存できません: {e}"));
            }
            self.paths.save_hotkeys(&d.hotkeys);
            self.apply_hotkeys(&d.hotkeys);
        } else if open && !cancel {
            self.settings = Some(d);
        }
    }
}

fn add_filter_buttons(ui: &mut egui::Ui, items: &[(&str, &str)], list: &mut Vec<Filter>) {
    for (id, label) in items {
        if ui.button(*label).clicked() {
            let base = label.to_string();
            let n = if list.iter().any(|f| f.name == base) {
                (2..)
                    .map(|i| format!("{base} {i}"))
                    .find(|n| !list.iter().any(|f| &f.name == n))
                    .unwrap()
            } else {
                base
            };
            list.push(Filter {
                id: id.to_string(),
                name: n,
                enabled: true,
                settings: Default::default(),
            });
            ui.close();
        }
    }
}

/// Settings of text_gdiplus_v3 (subset of OBS' properties).
fn text_props(ui: &mut egui::Ui, s: &mut serde_json::Map<String, serde_json::Value>) {
    let mut text = s
        .get("text")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    ui.label("テキスト");
    if ui
        .add(
            egui::TextEdit::multiline(&mut text)
                .desired_rows(3)
                .desired_width(400.0),
        )
        .changed()
    {
        s.insert("text".into(), text.into());
    }
    let mut font = s
        .get("font")
        .and_then(|v| v.as_object())
        .cloned()
        .unwrap_or_default();
    let mut face = font
        .get("face")
        .and_then(|v| v.as_str())
        .unwrap_or("Arial")
        .to_string();
    let mut size = font.get("size").and_then(|v| v.as_i64()).unwrap_or(36);
    let flags = font.get("flags").and_then(|v| v.as_i64()).unwrap_or(0);
    let (mut b, mut i) = (flags & 1 != 0, flags & 2 != 0);
    let mut fchanged = false;
    ui.horizontal(|ui| {
        ui.label("フォント");
        fchanged |= ui
            .add(egui::TextEdit::singleline(&mut face).desired_width(160.0))
            .changed();
        fchanged |= ui
            .add(egui::DragValue::new(&mut size).range(4..=1024))
            .changed();
        fchanged |= ui.toggle_value(&mut b, "太字").changed();
        fchanged |= ui.toggle_value(&mut i, "斜体").changed();
    });
    if fchanged {
        font.insert("face".into(), face.into());
        font.insert("size".into(), size.into());
        font.insert(
            "flags".into(),
            ((flags & !3) | b as i64 | (i as i64) << 1).into(),
        );
        font.insert("style".into(), "Regular".into());
        s.insert("font".into(), serde_json::Value::Object(font));
    }
    use props::{Kind, Param};
    props::edit(
        ui,
        "text",
        &[
            Param {
                key: "color",
                label: "色",
                kind: Kind::Color(0x00FFFFFF, false),
            },
            Param {
                key: "opacity",
                label: "不透明度",
                kind: Kind::Int(0, 100, 100),
            },
            Param {
                key: "bk_color",
                label: "背景色",
                kind: Kind::Color(0, false),
            },
            Param {
                key: "bk_opacity",
                label: "背景の不透明度",
                kind: Kind::Int(0, 100, 0),
            },
            Param {
                key: "align",
                label: "配置",
                kind: Kind::Choice(
                    &[("left", "左"), ("center", "中央"), ("right", "右")],
                    "left",
                ),
            },
            Param {
                key: "valign",
                label: "垂直配置",
                kind: Kind::Choice(
                    &[("top", "上"), ("center", "中央"), ("bottom", "下")],
                    "top",
                ),
            },
            Param {
                key: "vertical",
                label: "縦書き",
                kind: Kind::Bool(false),
            },
            Param {
                key: "outline",
                label: "輪郭",
                kind: Kind::Bool(false),
            },
            Param {
                key: "outline_size",
                label: "輪郭のサイズ",
                kind: Kind::Int(1, 20, 2),
            },
            Param {
                key: "outline_color",
                label: "輪郭の色",
                kind: Kind::Color(0, false),
            },
            Param {
                key: "extents",
                label: "サイズ指定",
                kind: Kind::Bool(false),
            },
            Param {
                key: "extents_cx",
                label: "幅",
                kind: Kind::Int(32, 8000, 100),
            },
            Param {
                key: "extents_cy",
                label: "高さ",
                kind: Kind::Int(32, 8000, 100),
            },
            Param {
                key: "extents_wrap",
                label: "折り返し",
                kind: Kind::Bool(true),
            },
        ],
        s,
    );
}

fn source_any_mut<'a>(c: &'a mut SceneCollection, name: &str) -> Option<&'a mut Source> {
    if let Some(i) = c.global_audio.iter().position(|(_, s)| s.name == name) {
        return Some(&mut c.global_audio[i].1);
    }
    c.source_mut(name)
}

/// Run a hotkey action (on the hotkey thread).
fn run_action(engine: &Engine, action: &str) {
    let toggle = |k: OutputKind| {
        if engine.is_active(k) {
            engine.stop_output(k);
        } else if let Err(e) = engine.start_output(k) {
            engine.shared.messages.lock().push(e);
        }
    };
    match action {
        "record" => toggle(OutputKind::Recording),
        "stream" => toggle(OutputKind::Streaming),
        "replay" => toggle(OutputKind::ReplayBuffer),
        "replay_save" => {
            if let Err(e) = engine.save_replay() {
                engine.shared.messages.lock().push(e);
            }
        }
        "transition" => {
            let s = engine.shared.collection.lock().current_scene.clone();
            engine.transition_to(&s);
        }
        a if a.starts_with("scene:") => {
            let name = a.trim_start_matches("scene:").to_string();
            let studio = engine.shared.studio_mode.load(Ordering::Relaxed);
            engine.shared.collection.lock().current_scene = name.clone();
            if !studio {
                engine.transition_to(&name);
            }
        }
        _ => {}
    }
}

fn move_in(v: &mut [String], name: &str, delta: i32) {
    if let Some(i) = v.iter().position(|x| x == name) {
        let j = (i as i32 + delta).clamp(0, v.len() as i32 - 1) as usize;
        v.swap(i, j);
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let msgs: Vec<String> = std::mem::take(&mut *self.engine.shared.messages.lock());
        if let Some(m) = msgs.into_iter().last() {
            self.msg(m);
        }
        self.update_textures(&ctx);
        egui::Panel::top("menu").show(ui, |ui| self.menu_bar(ui));
        egui::Panel::bottom("status").show(ui, |ui| self.status_bar(ui));
        egui::Panel::bottom("docks")
            .resizable(true)
            .default_size(250.0)
            .min_size(160.0)
            .show(ui, |ui| {
                ui.columns(5, |cols| {
                    self.scenes_dock(&mut cols[0]);
                    self.sources_dock(&mut cols[1]);
                    self.mixer_dock(&mut cols[2]);
                    self.transitions_dock(&mut cols[3]);
                    self.controls_dock(&mut cols[4]);
                });
            });
        egui::CentralPanel::default().show(ui, |ui| self.preview_panel(ui));
        self.dialogs(&ctx);
        if self.dirty && self.last_save.elapsed() > Duration::from_secs(2) {
            self.save_now();
        }
        ctx.request_repaint_after(Duration::from_millis(33));
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.save_now();
    }
}

/// egui's default fonts have no Japanese glyphs; use the system's.
fn install_japanese_font(ctx: &egui::Context) {
    let dir =
        std::path::PathBuf::from(std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into()))
            .join("Fonts");
    for f in ["YuGothM.ttc", "meiryo.ttc", "msgothic.ttc"] {
        if let Ok(bytes) = std::fs::read(dir.join(f)) {
            ctx.add_font(egui::epaint::text::FontInsert::new(
                "jp",
                egui::FontData::from_owned(bytes),
                vec![
                    egui::epaint::text::InsertFontFamily {
                        family: egui::FontFamily::Proportional,
                        priority: egui::epaint::text::FontPriority::Lowest,
                    },
                    egui::epaint::text::InsertFontFamily {
                        family: egui::FontFamily::Monospace,
                        priority: egui::epaint::text::FontPriority::Lowest,
                    },
                ],
            ));
            return;
        }
    }
}
