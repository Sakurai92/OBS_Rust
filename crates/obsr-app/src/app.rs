use crate::paths::Paths;

mod docks;
mod edit;
mod filters_ui;
mod frontend;
mod general;
mod extras;
mod youtube;
mod interact;
mod menus;
mod missing;
mod multiview;
mod scripts;
mod stats;
mod tools;
mod uitest;
mod view;
mod wizard;
use eframe::egui::{
    self, Color32, Pos2, Rect, Sense, Stroke, TextureHandle, TextureOptions, Vec2 as EVec2,
};
use obsr_core::audio::FaderType;
use obsr_core::math::Vec2;
use obsr_core::profile::Profile;
use obsr_core::scene::{Align, BoundsType, Crop};
use obsr_core::{SceneCollection, Source, SourceKind};
use obsr_win::capture;
use obsr_win::clock::now_ns;
use obsr_win::ffmpeg_out::VideoEncoder;
use obsr_win::wasapi;
use obsr_win::{Engine, OutputKind};
use std::time::{Duration, Instant};

pub fn run() -> eframe::Result {
    tools::init_logger();
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("OBS_Rust")
            .with_inner_size([1280.0, 860.0])
            .with_min_inner_size([900.0, 600.0]),
        ..Default::default()
    };
    eframe::run_native("OBS_Rust", opts, Box::new(|cc| Ok(Box::new(App::new(cc)))))
}

/// Source types offered in the "+" menu (OBS id, Japanese label as in OBS' ja-JP locale).
const ADDABLE: &[(&str, &str)] = &[
    ("monitor_capture", "画面キャプチャ"),
    ("window_capture", "ウィンドウキャプチャ"),
    ("game_capture", "ゲームキャプチャ"),
    ("wasapi_input_capture", "音声入力キャプチャ"),
    ("wasapi_output_capture", "音声出力キャプチャ"),
    (
        "wasapi_process_output_capture",
        "アプリケーション音声キャプチャ",
    ),
    ("color_source_v3", "色ソース"),
    ("dshow_input", "映像キャプチャデバイス"),
    ("ffmpeg_source", "メディアソース"),
    ("vlc_source", "VLC ビデオソース"),
    ("image_source", "画像"),
    ("text_gdiplus_v3", "テキスト (GDI+)"),
    ("slideshow_v2", "画像スライドショー"),
    ("browser_source", "ブラウザ"),
    ("scene", "シーン"),
    ("group", "グループ"),
];

fn type_label(id: &str) -> &str {
    ADDABLE
        .iter()
        .find(|(i, _)| *i == id)
        .map(|(_, l)| *l)
        .unwrap_or(id)
}

struct Drag {
    item: i64,
    start_pos: Vec2,
    start_canvas: Vec2,
    /// Corner resize (OBSBasicPreview::StretchItem): opposite corner in unit
    /// box coords, plus the item state at drag start.
    resize: Option<Resize>,
    /// Bounding box at drag start (for snapping).
    start_bbox: (Vec2, Vec2),
    /// Rotation handle (OBSBasicPreview::RotateItem): center, start rot, start angle.
    rotate: Option<(Vec2, f32, f32)>,
}

/// Axis-aligned bounding box of an item in canvas coords.
fn item_bbox(it: &obsr_core::SceneItem) -> (Vec2, Vec2) {
    let pts = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)]
        .map(|(x, y)| it.box_transform.apply(Vec2::new(x, y)));
    let mut mn = pts[0];
    let mut mx = pts[0];
    for p in &pts[1..] {
        mn = Vec2::new(mn.x.min(p.x), mn.y.min(p.y));
        mx = Vec2::new(mx.x.max(p.x), mx.y.max(p.y));
    }
    (mn, mx)
}

/// Rotation handle position on screen: 25 px "above" the top edge center.
fn rot_handle(it: &obsr_core::SceneItem, to_screen: &dyn Fn(Vec2) -> Pos2) -> Pos2 {
    let top = to_screen(it.box_transform.apply(Vec2::new(0.5, 0.0)));
    let mid = to_screen(it.box_transform.apply(Vec2::new(0.5, 0.5)));
    let d = top - mid;
    let n = if d.length() > 0.001 {
        d / d.length()
    } else {
        EVec2::new(0.0, -1.0)
    };
    top + n * 25.0
}

#[derive(Clone)]
struct Resize {
    opp: Vec2,
    corner: Vec2,
    start_box: obsr_core::math::Affine2,
    start_scale: Vec2,
    start_bounds: Vec2,
    bounded: bool,
    align: Vec2,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum NameAction {
    NewCollection,
    DupCollection,
    RenameCollection,
    NewProfile,
    DupProfile,
    RenameProfile,
}

struct SettingsDraft {
    profile: Profile,
    encoder: VideoEncoder,
    tab: u8,
    /// Hotkey being recorded: (target, name). target "" = frontend (profile),
    /// otherwise the source name.
    capturing: Option<(String, String)>,
    general: general::GeneralSettings,
    services: Vec<obsr_core::services::Service>,
    show_all_services: bool,
}

struct App {
    engine: Engine,
    paths: Paths,
    preview: Option<TextureHandle>,
    preview_serial: u64,
    program_tex: Option<TextureHandle>,
    program_serial: u64,
    selected_item: Option<i64>,
    edit: edit::EditState,
    view: view::ViewPrefs,
    /// viewport key -> fullscreen monitor ("projector:N", "srcprojector:N", "multiview")
    fullscreen: std::collections::HashMap<String, view::MonRect>,
    dock_reset: bool,
    remux: menus::RemuxState,
    missing: missing::MissingState,
    menu_confirm: Option<menus::Confirm>,
    always_on_top: bool,
    about_open: bool,
    hidden_to_tray: bool,
    status_sample: Option<(std::time::Instant, u64, u64)>,
    status_cpu: f64,
    status_kbps: f64,
    trans_props: Option<String>,
    trans_rename: Option<(String, String)>,
    yt_was_streaming: bool,
    captions: extras::CaptionsState,
    tray: Option<extras::TrayHandle>,
    title: String,
    dock_gen: u32,
    drag: Option<Drag>,
    settings: Option<SettingsDraft>,
    props: Option<String>,
    name_prompt: Option<(NameAction, String)>,
    transform_edit: Option<i64>,
    /// Open projector windows (OBSProjector): true = program, false = preview.
    projectors: Vec<(u64, bool)>,
    /// SwapScenesMode: scene to put in preview once the transition stops
    pending_swap: Option<String>,
    /// displayed meter levels with VolumeMeter decay (MeterDecayRate dB/s)
    meter_disp: (std::collections::HashMap<String, Vec<f32>>, Instant),
    src_proj: frontend::SourceProjectors,
    /// properties dialog: source name and its settings when opened (キャンセル)
    props_orig: Option<(String, serde_json::Map<String, serde_json::Value>)>,
    ws_cfg: obsr_win::websocket::Config,
    ws_server: Option<obsr_win::websocket::Server>,
    ws_dialog: bool,
    tools: tools::Tools,
    next_projector: u64,
    /// Filters window: source name and selected filter index.
    filters_for: Option<(String, usize)>,
    rename: Option<(String, String)>,
    new_scene: Option<String>,
    message: Option<(String, Instant)>,
    dirty: bool,
    last_save: Instant,
    monitors: Vec<capture::MonitorInfo>,
    windows: Vec<capture::WindowInfo>,
    in_devices: Vec<wasapi::AudioDevice>,
    out_devices: Vec<wasapi::AudioDevice>,
    /// DirectShow (video, audio) device names
    dshow: (Vec<String>, Vec<String>),
    /// device id -> native modes (win-dshow resolution / FPS / format lists)
    dshow_modes: std::collections::HashMap<String, Vec<obsr_win::mf_capture::DeviceMode>>,
    fader: FaderType,
    last_rec_path: Option<std::path::PathBuf>,
    general: general::GeneralSettings,
    /// update check result (UI/update)
    update: std::sync::Arc<parking_lot::Mutex<UpdateState>>,
    update_window: bool,
    update_started: bool,
    update_shown: bool,
    /// Pending "are you sure" (OBS' WarnBefore* / ConfirmOnExit): output to toggle, or None = exit.
    confirm: Option<Option<OutputKind>>,
    exit_confirmed: bool,
    mv: multiview::MultiviewState,
    wizard: Option<wizard::Wizard>,
    vst_plugins: Option<Vec<String>>,
    scripts: scripts::Scripts,
    stats: stats::Stats,
    interact: interact::Interact,
    docks: docks::Docks,
    generic_new_key: String,
    uitest: Option<uitest::UiTest>,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        *obsr_core::services::PATHS.lock() = crate::paths::services_json_paths();
        install_japanese_font(&cc.egui_ctx);
        let (paths, collection, profile, note) = Paths::load_or_init();
        obsr_win::browser::HW_ACCEL.store(
            general::GeneralSettings::load().browser_hw_accel,
            std::sync::atomic::Ordering::Relaxed,
        );
        let engine = Engine::start(collection, profile);
        let mut app = Self {
            engine,
            paths,
            preview: None,
            preview_serial: 0,
            program_tex: None,
            program_serial: 0,
            selected_item: None,
            edit: Default::default(),
            view: view::ViewPrefs::load(),
            fullscreen: Default::default(),
            dock_reset: false,
            remux: Default::default(),
            missing: missing::MissingState {
                scan: true,
                ..Default::default()
            },
            menu_confirm: None,
            always_on_top: false,
            about_open: false,
            hidden_to_tray: false,
            status_sample: None,
            status_cpu: 0.0,
            status_kbps: 0.0,
            trans_props: None,
            trans_rename: None,
            yt_was_streaming: false,
            captions: Default::default(),
            tray: None,
            title: String::new(),
            dock_gen: 0,
            drag: None,
            settings: None,
            props: None,
            name_prompt: None,
            transform_edit: None,
            projectors: Vec::new(),
            pending_swap: None,
            meter_disp: (std::collections::HashMap::new(), Instant::now()),
            src_proj: Default::default(),
            props_orig: None,
            ws_cfg: obsr_win::websocket::Config::default(),
            ws_server: None,
            ws_dialog: false,
            tools: Default::default(),
            next_projector: 0,
            filters_for: None,
            rename: None,
            new_scene: None,
            message: note.map(|n| (n, Instant::now())),
            dirty: false,
            last_save: Instant::now(),
            monitors: Vec::new(),
            windows: Vec::new(),
            in_devices: Vec::new(),
            out_devices: Vec::new(),
            dshow: (Vec::new(), Vec::new()),
            dshow_modes: Default::default(),
            fader: FaderType::Cubic,
            last_rec_path: None,
            general: general::GeneralSettings::load(),
            update: Default::default(),
            update_window: false,
            update_started: false,
            update_shown: false,
            confirm: None,
            exit_confirmed: false,
            mv: Default::default(),
            wizard: None,
            vst_plugins: None,
            scripts: Default::default(),
            stats: Default::default(),
            interact: Default::default(),
            docks: Default::default(),
            generic_new_key: String::new(),
            uitest: uitest::UiTest::from_env(),
        };
        app.scripts_load();
        app.tools
            .load_switcher(&app.engine.shared.collection.lock());
        {
            let c = app.engine.shared.collection.lock();
            let v = c.extra.get("virtual-camera");
            let t = v.and_then(|v| v.get("type2")).and_then(|t| t.as_i64()).unwrap_or(0);
            let name = |k: &str| v.and_then(|v| v.get(k)).and_then(|n| n.as_str()).map(String::from);
            *obsr_win::engine::VCAM_SOURCE.lock() = match t {
                1 => Some("\u{1}preview".into()),
                2 => name("scene"),
                3 => name("source"),
                _ => None,
            };
        }
        obsr_win::game_capture::register_vulkan_layer();
        general::apply_theme(&cc.egui_ctx, &app.general);
        app.load_preview_state();
        app.init_websocket();
        app
    }

    /// preview_locked / scaling_* from the scene collection (OBS stores them there)
    fn load_preview_state(&mut self) {
        let c = self.engine.shared.collection.lock();
        let b = |k: &str| c.extra.get(k).and_then(|v| v.as_bool()).unwrap_or(false);
        self.edit.preview_locked = b("preview_locked");
        self.edit.preview_scale = if !b("scaling_enabled") {
            edit::PreviewScale::Window
        } else if c.extra.get("scaling_level").and_then(|v| v.as_i64()) == Some(1) {
            edit::PreviewScale::Output
        } else {
            edit::PreviewScale::Canvas
        };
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
        self.scripts_store();
        // PreviewProgramMode: studio mode survives restarts
        let studio = self.studio();
        if self.src_proj.applied && studio != self.general.preview_program_mode {
            self.general.preview_program_mode = studio;
            self.general.save();
        }
        self.store_projectors();
        self.tools
            .store_switcher(&mut self.engine.shared.collection.lock());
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
        self.dshow = obsr_win::ffmpeg_in::dshow_devices(&obsr_win::ffmpeg_in::ffmpeg_path());
        // video devices are opened in-process: list them with their path
        // ("Friendly Name:path", OBS' video_device_id format)
        let mf: Vec<String> = obsr_win::mf_capture::devices()
            .into_iter()
            .map(|d| format!("{}:{}", d.name, d.path))
            .collect();
        if !mf.is_empty() {
            self.dshow.0 = mf;
        }
    }

    /// OBSBasic::ChangeSceneCollection
    fn switch_collection(&mut self, name: &str) {
        if self.engine.is_active(OutputKind::Recording)
            || self.engine.is_active(OutputKind::Streaming)
        {
            self.msg("配信・録画中はシーンコレクションを切り替えられません");
            return;
        }
        self.save_now();
        let c = self.paths.use_collection(name);
        self.tools.load_switcher(&c);
        *self.engine.shared.collection.lock() = c;
        self.scripts_load();
        self.selected_item = None;
        self.reset_undo();
        self.load_preview_state();
        self.missing.scan = true;
        self.dirty = true;
        self.msg(format!("シーンコレクション「{name}」に切り替えました"));
    }

    /// OBSBasic::ChangeProfile (video size changes need a restart, like OBS while active)
    fn switch_profile(&mut self, name: &str) {
        if self.engine.is_active(OutputKind::Recording)
            || self.engine.is_active(OutputKind::Streaming)
        {
            self.msg("配信・録画中はプロファイルを切り替えられません");
            return;
        }
        let p = self.paths.use_profile(name);
        let cur = self.engine.shared.profile.lock().clone();
        let video_changed = (
            p.base_width,
            p.base_height,
            p.output_width,
            p.output_height,
            p.fps_num,
            p.fps_den,
        ) != (
            cur.base_width,
            cur.base_height,
            cur.output_width,
            cur.output_height,
            cur.fps_num,
            cur.fps_den,
        );
        let mut live = p.clone();
        if video_changed {
            live.base_width = cur.base_width;
            live.base_height = cur.base_height;
            live.output_width = cur.output_width;
            live.output_height = cur.output_height;
            live.fps_num = cur.fps_num;
            live.fps_den = cur.fps_den;
        }
        *self.engine.shared.encoder.lock() =
            obsr_win::ffmpeg_out::VideoEncoder::from_obs_id(&p.stream_encoder);
        *self.engine.shared.profile.lock() = live;
        self.msg(if video_changed {
            format!("プロファイル「{name}」に切り替えました（映像設定は再起動後に反映）")
        } else {
            format!("プロファイル「{name}」に切り替えました")
        });
    }

    fn ws_config_path() -> std::path::PathBuf {
        std::path::PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default())
            .join("obs-rust/plugin_config/obs-websocket/config.json")
    }

    /// Load obs-websocket config and start the server if enabled.
    fn init_websocket(&mut self) {
        if menus::safe_mode() {
            return;
        }
        let path = Self::ws_config_path();
        let mut cfg = std::fs::read_to_string(&path)
            .ok()
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
            .map(|v| obsr_win::websocket::Config::from_json(&v))
            .unwrap_or(obsr_win::websocket::Config {
                enabled: false,
                port: 4455,
                auth_required: true,
                password: String::new(),
            });
        if cfg.password.is_empty() {
            // obs-websocket generates a random password on first run
            cfg.password = obsr_win::random_bytes(12)
                .iter()
                .map(|b| (b'a' + b % 26) as char)
                .collect();
        }
        self.ws_cfg = cfg;
        self.restart_websocket();
    }

    fn restart_websocket(&mut self) {
        self.ws_server = None;
        if self.ws_cfg.enabled {
            match obsr_win::websocket::Server::start(
                self.ws_cfg.clone(),
                std::sync::Arc::new(self.engine.handle()),
            ) {
                Ok(s) => self.ws_server = Some(s),
                Err(e) => self.msg(format!("WebSocket サーバーを開始できません: {e}")),
            }
        }
    }

    fn websocket_window(&mut self, ctx: &egui::Context) {
        if !self.ws_dialog {
            return;
        }
        let mut open = true;
        let mut cfg = self.ws_cfg.clone();
        let mut apply = false;
        egui::Window::new("WebSocket サーバー設定")
            .open(&mut open)
            .show(ctx, |ui| {
                ui.checkbox(&mut cfg.enabled, "WebSocket サーバーを有効にする");
                ui.horizontal(|ui| {
                    ui.label("サーバーポート");
                    ui.add(egui::DragValue::new(&mut cfg.port).range(1024..=65535));
                });
                ui.checkbox(&mut cfg.auth_required, "認証を有効にする");
                ui.horizontal(|ui| {
                    ui.label("サーバーパスワード");
                    ui.add(egui::TextEdit::singleline(&mut cfg.password).password(true));
                    if ui.button("生成").clicked() {
                        cfg.password = obsr_win::random_bytes(16)
                            .iter()
                            .map(|b| (b'a' + b % 26) as char)
                            .collect();
                    }
                    if ui.button("コピー").clicked() {
                        ui.ctx().copy_text(cfg.password.clone());
                    }
                });
                ui.label(format!(
                    "状態: {}",
                    if self.ws_server.is_some() {
                        "実行中"
                    } else {
                        "停止"
                    }
                ));
                apply = ui.button("適用").clicked();
            });
        if apply {
            let path = Self::ws_config_path();
            if let Some(d) = path.parent() {
                let _ = std::fs::create_dir_all(d);
            }
            let _ = std::fs::write(
                &path,
                serde_json::to_string_pretty(&cfg.to_json()).unwrap_or_default(),
            );
            self.ws_cfg = cfg;
            self.restart_websocket();
        } else {
            self.ws_cfg = cfg;
        }
        self.ws_dialog = open;
    }

    /// Windowed projectors (OBSProjector, windowed mode). Double-click toggles fullscreen.
    fn projector_windows(&mut self, ctx: &egui::Context) {
        let mut closed = Vec::new();
        let studio = self.studio();
        let on_top = self.general.projector_always_on_top;
        let hide_cursor = self.general.projector_hide_cursor;
        for &(id, program) in &self.projectors {
            let tex = if program || !studio {
                self.preview.as_ref()
            } else {
                self.preview.as_ref()
            };
            // in studio mode the program image lives in program_tex
            let tex = if studio && program {
                self.program_tex.as_ref().or(tex)
            } else {
                tex
            };
            let tex_id = tex.map(|t| (t.id(), t.size_vec2()));
            let title = if program {
                "番組プロジェクター"
            } else {
                "プレビュープロジェクター"
            };
            ctx.show_viewport_immediate(
                egui::ViewportId::from_hash_of(("projector", id)),
                view::place(
                    egui::ViewportBuilder::default()
                        .with_title(title)
                        .with_inner_size([960.0, 540.0])
                        .with_window_level(if on_top {
                            egui::WindowLevel::AlwaysOnTop
                        } else {
                            egui::WindowLevel::Normal
                        }),
                    self.fullscreen.get(&format!("projector:{id}")),
                ),
                |vui, _| {
                    let ctx = vui.ctx().clone();
                    egui::CentralPanel::default()
                        .frame(egui::Frame::new().fill(Color32::BLACK))
                        .show(vui, |ui| {
                            if let Some((t, sz)) = tex_id {
                                let avail = ui.available_size();
                                let sc = (avail.x / sz.x).min(avail.y / sz.y);
                                let r = Rect::from_center_size(ui.max_rect().center(), sz * sc);
                                ui.painter().image(
                                    t,
                                    r,
                                    Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                                    Color32::WHITE,
                                );
                            }
                            let resp = ui.interact(
                                ui.max_rect(),
                                ui.scope_id().with("proj"),
                                Sense::click(),
                            );
                            if hide_cursor && resp.hovered() {
                                ctx.set_cursor_icon(egui::CursorIcon::None);
                            }
                            if resp.double_clicked() {
                                let fs = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
                                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!fs));
                            }
                        });
                    if ctx.input(|i| i.viewport().close_requested()) {
                        closed.push(id);
                    }
                },
            );
        }
        self.projectors.retain(|(i, _)| !closed.contains(i));
    }

    /// Edit Transform dialog (frontend/dialogs/OBSBasicTransform.cpp).
    fn transform_window(&mut self, ctx: &egui::Context) {
        let Some(id) = self.transform_edit else {
            return;
        };
        let item = {
            let c = self.engine.shared.collection.lock();
            c.scene(&c.current_scene)
                .and_then(|s| s.items.iter().find(|i| i.id == id).cloned())
        };
        let Some(mut it) = item else {
            self.transform_edit = None;
            return;
        };
        let before = it.clone();
        let mut open = true;
        let aligns: [(u32, &str); 9] = [
            (Align::TOP | Align::LEFT, "左上"),
            (Align::TOP, "上"),
            (Align::TOP | Align::RIGHT, "右上"),
            (Align::LEFT, "左"),
            (Align::CENTER, "中央"),
            (Align::RIGHT, "右"),
            (Align::BOTTOM | Align::LEFT, "左下"),
            (Align::BOTTOM, "下"),
            (Align::BOTTOM | Align::RIGHT, "右下"),
        ];
        let align_combo = |ui: &mut egui::Ui, label: &str, a: &mut Align| {
            let cur = aligns
                .iter()
                .find(|(v, _)| *v == a.0)
                .map(|(_, l)| *l)
                .unwrap_or("?");
            egui::ComboBox::from_label(label)
                .selected_text(cur)
                .show_ui(ui, |ui| {
                    for (v, l) in aligns {
                        if ui.selectable_label(a.0 == v, l).clicked() {
                            a.0 = v;
                        }
                    }
                });
        };
        egui::Window::new(format!("'{}' の変換の編集", it.source))
            .open(&mut open)
            .show(ctx, |ui| {
                egui::Grid::new("xf").num_columns(2).show(ui, |ui| {
                    ui.label("位置");
                    ui.horizontal(|ui| {
                        ui.add(egui::DragValue::new(&mut it.pos.x).speed(1.0).suffix(" px"));
                        ui.add(egui::DragValue::new(&mut it.pos.y).speed(1.0).suffix(" px"));
                    });
                    ui.end_row();
                    ui.label("回転");
                    ui.add(
                        egui::DragValue::new(&mut it.rot)
                            .range(-360.0..=360.0)
                            .suffix("°"),
                    );
                    ui.end_row();
                    ui.label("サイズ（倍率）");
                    ui.horizontal(|ui| {
                        ui.add(egui::DragValue::new(&mut it.scale.x).speed(0.01));
                        ui.add(egui::DragValue::new(&mut it.scale.y).speed(0.01));
                    });
                    ui.end_row();
                    ui.label("配置");
                    align_combo(ui, "", &mut it.align);
                    ui.end_row();
                    ui.label("バウンディングボックスの種類");
                    let bt = [
                        (BoundsType::None, "バウンディングボックスなし"),
                        (BoundsType::Stretch, "画面に合わせて引き伸ばし"),
                        (BoundsType::ScaleInner, "内側に合わせて拡大縮小"),
                        (BoundsType::ScaleOuter, "外側に合わせて拡大縮小"),
                        (BoundsType::ScaleToWidth, "幅に合わせて拡大縮小"),
                        (BoundsType::ScaleToHeight, "高さに合わせて拡大縮小"),
                        (BoundsType::MaxOnly, "最大サイズのみ"),
                    ];
                    let cur = bt
                        .iter()
                        .find(|(v, _)| *v == it.bounds_type)
                        .map(|(_, l)| *l)
                        .unwrap_or("");
                    egui::ComboBox::from_id_salt("bt")
                        .selected_text(cur)
                        .show_ui(ui, |ui| {
                            for (v, l) in bt {
                                ui.selectable_value(&mut it.bounds_type, v, l);
                            }
                        });
                    ui.end_row();
                    if it.bounds_type != BoundsType::None {
                        ui.label("バウンディングボックス内の配置");
                        align_combo(ui, " ", &mut it.bounds_align);
                        ui.end_row();
                        ui.label("バウンディングボックスのサイズ");
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::DragValue::new(&mut it.bounds.x)
                                    .range(1.0..=16384.0)
                                    .suffix(" px"),
                            );
                            ui.add(
                                egui::DragValue::new(&mut it.bounds.y)
                                    .range(1.0..=16384.0)
                                    .suffix(" px"),
                            );
                        });
                        ui.end_row();
                        ui.label("");
                        ui.checkbox(
                            &mut it.crop_to_bounds,
                            "バウンディングボックスに合わせて切り取り",
                        );
                        ui.end_row();
                    }
                    ui.label("切り取り（左/上/右/下）");
                    ui.horizontal(|ui| {
                        for v in [
                            &mut it.crop.left,
                            &mut it.crop.top,
                            &mut it.crop.right,
                            &mut it.crop.bottom,
                        ] {
                            ui.add(egui::DragValue::new(v).range(0..=16384));
                        }
                    });
                    ui.end_row();
                });
                if ui.button("リセット").clicked() {
                    it.pos = Vec2::ZERO;
                    it.rot = 0.0;
                    it.scale = Vec2::new(1.0, 1.0);
                    it.align = Align::TOP_LEFT;
                    it.bounds_type = BoundsType::None;
                    it.crop = Crop::default();
                }
            });
        if it != before {
            self.with_coll(|c| {
                let cur = c.current_scene.clone();
                if let Some(x) = c.scene_mut(&cur).and_then(|s| s.item_mut(id)) {
                    *x = it;
                    x.last_width = u32::MAX;
                }
            });
        }
        if !open {
            self.transform_edit = None;
        }
    }

    fn name_prompt_window(&mut self, ctx: &egui::Context) {
        let Some((act, mut name)) = self.name_prompt.take() else {
            return;
        };
        let mut open = true;
        let mut ok = false;
        let title = match act {
            NameAction::NewCollection => "シーンコレクションを追加",
            NameAction::DupCollection => "シーンコレクションを複製",
            NameAction::RenameCollection => "シーンコレクションの名前を変更",
            NameAction::NewProfile => "プロファイルを追加",
            NameAction::DupProfile => "プロファイルを複製",
            NameAction::RenameProfile => "プロファイルの名前を変更",
        };
        egui::Window::new(title)
            .collapsible(false)
            .open(&mut open)
            .show(ctx, |ui| {
                ui.label("名前を入力してください");
                ui.text_edit_singleline(&mut name).request_focus();
                ok = ui.button("OK").clicked() || ui.input(|i| i.key_pressed(egui::Key::Enter));
            });
        let n = name.trim().to_string();
        if ok && !n.is_empty() {
            self.apply_name_action(act, n);
        } else if open && !ok {
            self.name_prompt = Some((act, name));
        }
    }

    /// Add/duplicate/rename a collection or profile (also used by obs-websocket).
    fn apply_name_action(&mut self, act: NameAction, n: String) {
        let colls = Paths::list_collections();
        let profs = Paths::list_profiles();
        let fname = crate::paths::safe_file_name(&n);
        match act {
            NameAction::NewCollection
            | NameAction::DupCollection
            | NameAction::RenameCollection
                if colls.contains(&fname) =>
            {
                self.msg("その名前は既に使われています");
            }
            NameAction::NewProfile | NameAction::DupProfile | NameAction::RenameProfile
                if profs.contains(&fname) =>
            {
                self.msg("その名前は既に使われています");
            }
            NameAction::NewCollection => self.switch_collection(&n),
            NameAction::DupCollection | NameAction::RenameCollection => {
                let old = self.paths.collection_name();
                self.save_now();
                let mut c = self.engine.shared.collection.lock().clone();
                c.name = n.clone();
                let _ = self.paths.use_collection(&n);
                *self.engine.shared.collection.lock() = c;
                self.save_now();
                if matches!(act, NameAction::RenameCollection) {
                    Paths::remove_collection(&old);
                }
            }
            NameAction::NewProfile => {
                let _ = self
                    .paths
                    .save_profile(&obsr_core::profile::Profile::default(), "nvenc");
                let mut tmp = Paths {
                    collection_file: self.paths.collection_file.clone(),
                    profile_dir: self.paths.profile_dir.clone(),
                };
                let _ = tmp.use_profile(&n);
                let _ = tmp.save_profile(&obsr_core::profile::Profile::default(), "nvenc");
                self.switch_profile(&n);
            }
            NameAction::DupProfile | NameAction::RenameProfile => {
                let old = self.paths.profile_name();
                self.paths.copy_profile(&n);
                self.switch_profile(&n);
                if matches!(act, NameAction::RenameProfile) {
                    Paths::remove_profile(&old);
                }
            }
        }
    }

    fn save_replay(&mut self) {
        match self.engine.save_replay() {
            Ok(p) => self.msg(format!("リプレイを保存しています: {}", p.display())),
            Err(e) => self.msg(e),
        }
    }

    fn split_recording(&mut self) {
        match self.engine.split_recording() {
            Ok(Some(p)) => self.msg(format!("録画を分割しました: {}", p.display())),
            Ok(None) => {}
            Err(e) => self.msg(e),
        }
    }

    /// Start/stop button (OBSBasic::StreamActionTriggered etc.): asks first
    /// when the matching "warn before" option is on.
    fn request_toggle(&mut self, kind: OutputKind) {
        if kind == OutputKind::Streaming && self.youtube_intercept_start() {
            return;
        }
        let active = self.engine.is_active(kind);
        let g = &self.general;
        let warn = match kind {
            OutputKind::Streaming if active => g.warn_before_stop_stream,
            OutputKind::Streaming => g.warn_before_start_stream,
            OutputKind::Recording => active && g.warn_before_stop_record,
            _ => false,
        };
        if warn {
            self.confirm = Some(Some(kind));
        } else {
            self.toggle_output(kind);
        }
    }

    fn toggle_output(&mut self, kind: OutputKind) {
        let was_active = self.engine.is_active(kind);
        self.toggle_output_raw(kind);
        // OBS: RecordWhenStreaming / ReplayBufferWhileStreaming and their "keep" options
        if kind == OutputKind::Streaming {
            let now = self.engine.is_active(kind);
            if !was_active && now {
                if self.general.record_when_streaming
                    && !self.engine.is_active(OutputKind::Recording)
                {
                    self.toggle_output_raw(OutputKind::Recording);
                }
                if self.general.replay_when_streaming
                    && !self.engine.is_active(OutputKind::ReplayBuffer)
                {
                    self.toggle_output_raw(OutputKind::ReplayBuffer);
                }
            } else if was_active && !now {
                self.engine.shared.stats.lock().reconnect = None;
                if self.general.record_when_streaming
                    && !self.general.keep_recording_when_stream_stops
                    && self.engine.is_active(OutputKind::Recording)
                {
                    self.toggle_output_raw(OutputKind::Recording);
                }
                if self.general.replay_when_streaming
                    && !self.general.keep_replay_when_stream_stops
                    && self.engine.is_active(OutputKind::ReplayBuffer)
                {
                    self.toggle_output_raw(OutputKind::ReplayBuffer);
                }
            }
        }
    }

    /// Stream reconnect (OBS: rtmp reconnect with RetryDelay / MaxRetries).
    fn reconnect_tick(&mut self) {
        {
            let p = self.engine.shared.profile.lock();
            *obsr_core::rtmp::NETWORK.lock() = (
                p.bind_ip.parse().ok(),
                p.low_latency,
                obsr_core::rtmp::ip_family_code(&p.ip_family),
            );
            obsr_core::rtmp::NEW_SOCKET_LOOP.store(p.new_socket_loop, std::sync::atomic::Ordering::Relaxed);
            obsr_core::rtmp::dbr::ENABLED
                .store(p.dynamic_bitrate, std::sync::atomic::Ordering::Relaxed);
        }
        let due = self.engine.shared.stats.lock().reconnect;
        if let Some((_, at)) = due {
            if self.engine.is_active(OutputKind::Streaming) {
                return;
            }
            if now_ns() >= at {
                match self.engine.start_output(OutputKind::Streaming) {
                    Ok(()) => {
                        let mut st = self.engine.shared.stats.lock();
                        st.reconnect = None;
                        st.last_error = None;
                        drop(st);
                        self.msg("配信に再接続しました");
                    }
                    Err(e) => {
                        let p = self.engine.shared.profile.lock().clone();
                        let mut st = self.engine.shared.stats.lock();
                        let n = st.reconnect.map(|r| r.0).unwrap_or(0) + 1;
                        if n > p.max_retries {
                            st.reconnect = None;
                            st.last_error = Some(format!("再接続に失敗しました: {e}"));
                        } else {
                            st.reconnect =
                                Some((n, now_ns() + p.retry_delay as u64 * 1_000_000_000));
                        }
                    }
                }
            }
        }
    }

    fn confirm_window(&mut self, ctx: &egui::Context) {
        let Some(what) = self.confirm else { return };
        let text = match what {
            None => "配信または録画が実行中です。終了しますか？",
            Some(OutputKind::Streaming) if self.engine.is_active(OutputKind::Streaming) => {
                "本当に配信を停止しますか？"
            }
            Some(OutputKind::Streaming) => "本当に配信を開始しますか？",
            Some(_) => "本当に録画を停止しますか？",
        };
        let mut answer = None;
        egui::Window::new("確認")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label(text);
                ui.horizontal(|ui| {
                    if ui.button("はい").clicked() {
                        answer = Some(true);
                    }
                    if ui.button("いいえ").clicked() {
                        answer = Some(false);
                    }
                });
            });
        match answer {
            Some(true) => {
                self.confirm = None;
                match what {
                    Some(k) => self.toggle_output(k),
                    None => {
                        self.exit_confirmed = true;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                }
            }
            Some(false) => self.confirm = None,
            None => {}
        }
    }

    fn toggle_output_raw(&mut self, kind: OutputKind) {
        if self.engine.is_active(kind) {
            let p = self.engine.stop_output(kind);
            if kind == OutputKind::Recording {
                if let Some(p) = p {
                    self.msg(format!("録画を保存しました: {}", p.display()));
                    self.last_rec_path = Some(p);
                }
            }
        } else if let Err(e) = self.engine.start_output(kind) {
            self.msg(e);
        }
    }

    /// Frontend hotkeys fired by the engine's global hotkey thread
    /// (OBSBasic::InitHotkeys callbacks).
    fn handle_hotkeys(&mut self) {
        let evs: Vec<String> = std::mem::take(&mut *self.engine.shared.hotkey_events.lock());
        for e in evs {
            let rec = self.engine.is_active(OutputKind::Recording);
            let st = self.engine.is_active(OutputKind::Streaming);
            match e.as_str() {
                "OBSBasic.StartRecording" if !rec => self.toggle_output(OutputKind::Recording),
                "OBSBasic.StopRecording" if rec => self.toggle_output(OutputKind::Recording),
                "OBSBasic.StartStreaming" if !st => self.toggle_output(OutputKind::Streaming),
                "OBSBasic.StopStreaming" | "OBSBasic.ForceStopStreaming" if st => {
                    self.toggle_output(OutputKind::Streaming)
                }
                "OBSBasic.PauseRecording" if rec => self.engine.set_recording_paused(true),
                "OBSBasic.UnpauseRecording" if rec => self.engine.set_recording_paused(false),
                "OBSBasic.SplitFile" if rec => self.split_recording(),
                "OBSBasic.StartReplayBuffer"
                    if !self.engine.is_active(OutputKind::ReplayBuffer) =>
                {
                    self.toggle_output(OutputKind::ReplayBuffer)
                }
                "OBSBasic.StopReplayBuffer" if self.engine.is_active(OutputKind::ReplayBuffer) => {
                    self.toggle_output(OutputKind::ReplayBuffer)
                }
                "OBSBasic.SaveReplayBuffer" if self.engine.is_active(OutputKind::ReplayBuffer) => self.save_replay(),
                "OBSBasic.Screenshot" => {
                    let p = self.engine.save_screenshot(None);
                    self.msg(format!("スクリーンショットを保存しました: {}", p.display()));
                }
                "OBSBasic.SelectedSourceScreenshot" => {
                    if let Some(n) = self.selected_source_name() {
                        let p = self.engine.save_screenshot(Some(n));
                        self.msg(format!("スクリーンショットを保存しました: {}", p.display()));
                    }
                }
                "OBSBasic.EnablePreview" => self.edit.preview_disabled = false,
                "OBSBasic.DisablePreview" => self.edit.preview_disabled = true,
                "OBSBasic.ShowContextBar" => self.view.source_toolbar = true,
                "OBSBasic.HideContextBar" => self.view.source_toolbar = false,
                "OBSBasic.ResetStats" => self.stats.reset(),
                "OBSBasic.StartVirtualCam" if !self.engine.virtualcam_active() => self.toggle_vcam(),
                "OBSBasic.StopVirtualCam" if self.engine.virtualcam_active() => self.toggle_vcam(),
                "OBSBasic.EnablePreviewProgram" if !self.studio() => self.set_studio(true),
                "OBSBasic.DisablePreviewProgram" if self.studio() => self.set_studio(false),
                "OBSBasic.AddChapterMarker" if rec => {
                    self.engine.add_chapter(None);
                }
                "OBSBasic.Transition" if self.studio() => self.studio_transition(),
                _ if e.starts_with("OBSBasic.QuickTransition.") && self.studio() => {
                    let id: i64 = e.rsplit('.').next().and_then(|x| x.parse().ok()).unwrap_or(-1);
                    let q = self
                        .engine
                        .shared
                        .collection
                        .lock()
                        .extra
                        .get("quick_transitions")
                        .and_then(|v| v.as_array())
                        .and_then(|a| a.iter().find(|q| q["id"].as_i64() == Some(id)).cloned());
                    if let Some(q) = q {
                        self.quick_transition(
                            q["name"].as_str().unwrap_or("Cut"),
                            q["duration"].as_u64().unwrap_or(300) as u32,
                            q["fade_to_black"].as_bool().unwrap_or(false),
                        );
                    }
                }
                _ => {
                    if let Some(scene) = e.strip_prefix("OBSBasic.SelectScene:") {
                        let sc = scene.to_string();
                        self.with_coll(|c| c.current_scene = sc.clone());
                        if !self.studio() {
                            self.engine.transition_to(&sc);
                        }
                    }
                }
            }
        }
    }

    // ------------------------------------------------------------ menu

    fn menu_bar(&mut self, ui: &mut egui::Ui) {
        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button("ファイル(F)", |ui| self.file_menu(ui));
            ui.menu_button("編集(E)", |ui| self.edit_menu(ui));
            ui.menu_button("表示(V)", |ui| self.view_menu(ui));
            ui.menu_button("ドック(D)", |ui| self.docks_top_menu(ui));
            ui.menu_button("プロファイル(P)", |ui| self.profile_menu(ui));
            ui.menu_button("シーンコレクション(S)", |ui| {
                self.collection_menu(ui)
            });
            // OBS order: wizard, then frontend-tools / plugin entries
            ui.menu_button("ツール(T)", |ui| {
                if ui.button("自動構成ウィザード").clicked() {
                    let p = self.engine.shared.profile.lock();
                    self.wizard = Some(wizard::Wizard::new((p.base_width, p.base_height)));
                    drop(p);
                    ui.close();
                }
                if ui.button("字幕 (実験的)").clicked() {
                    self.captions.open = true;
                    ui.close();
                }
                ui.separator();
                if ui.button("自動シーン切替").clicked() {
                    self.tools.switcher_open = true;
                    ui.close();
                }
                if ui.button("出力タイマー").clicked() {
                    self.tools.timer_open = true;
                    ui.close();
                }
                if ui.button("スクリプト").clicked() {
                    self.scripts.open = true;
                    ui.close();
                }
                ui.separator();
                if ui.button("WebSocket サーバー設定").clicked() {
                    self.ws_dialog = true;
                    ui.close();
                }
            });
            ui.menu_button("ヘルプ(H)", |ui| self.help_menu(ui));
        });
    }

    /// Startup / manual update check on a background thread.
    fn check_updates(&mut self, manual: bool) {
        if matches!(*self.update.lock(), UpdateState::Checking) {
            return;
        }
        *self.update.lock() = UpdateState::Checking;
        self.update_window = manual;
        let st = self.update.clone();
        std::thread::spawn(move || {
            let r = obsr_core::updater::check(env!("CARGO_PKG_VERSION"));
            *st.lock() = match r {
                Ok(Some(rel)) => UpdateState::Available(rel),
                Ok(None) => UpdateState::Latest,
                Err(e) => {
                    log::info!("update check: {e}");
                    UpdateState::Error(e.to_string())
                }
            };
        });
    }

    fn update_dialog(&mut self, ctx: &egui::Context) {
        let st = self.update.lock().clone();
        if matches!(st, UpdateState::Available(_)) && !self.update_window {
            // startup check found something: show once
            if !self.update_shown {
                self.update_window = true;
                self.update_shown = true;
            }
        }
        if !self.update_window {
            return;
        }
        let mut open = true;
        egui::Window::new("更新")
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .show(ctx, |ui| match &st {
                UpdateState::Idle | UpdateState::Checking => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("更新を確認しています…");
                    });
                }
                UpdateState::Latest => {
                    ui.label(format!(
                        "最新バージョンです（{}）。",
                        env!("CARGO_PKG_VERSION")
                    ));
                }
                UpdateState::Error(e) => {
                    ui.label(format!("更新を確認できませんでした: {e}"));
                }
                UpdateState::Available(r) => {
                    ui.label(format!(
                        "新しいバージョン {} が利用可能です（現在 {}）。",
                        r.version,
                        env!("CARGO_PKG_VERSION")
                    ));
                    if !r.notes.is_empty() {
                        egui::ScrollArea::vertical()
                            .max_height(200.0)
                            .show(ui, |ui| {
                                ui.label(&r.notes);
                            });
                    }
                    if ui.button("ダウンロードページを開く").clicked() {
                        ui.ctx().open_url(egui::OpenUrl::new_tab(&r.url));
                    }
                }
            });
        if !open {
            self.update_window = false;
        }
    }

    fn open_settings(&mut self) {
        self.settings = Some(SettingsDraft {
            profile: self.engine.shared.profile.lock().clone(),
            encoder: *self.engine.shared.encoder.lock(),
            tab: 4,
            capturing: None,
            general: self.general.clone(),
            services: obsr_core::services::load(&crate::paths::services_json_paths()),
            show_all_services: false,
        });
    }

    // ------------------------------------------------------------ preview

    fn preview_panel(&mut self, ui: &mut egui::Ui) {
        if self.studio() && self.general.studio_portrait_layout {
            // OBS portrait studio layout: preview / controls / program
            let avail = ui.available_size();
            let h = ((avail.y - 110.0) / 2.0 - 8.0).max(50.0);
            ui.allocate_ui(egui::vec2(avail.x, h), |ui| {
                ui.vertical(|ui| {
                    if self.general.studio_labels {
                        let sc = self.engine.shared.collection.lock().current_scene.clone();
                        ui.label(egui::RichText::new(format!("プレビュー - {sc}")).strong());
                    }
                    self.edit_preview(ui);
                });
            });
            ui.allocate_ui(egui::vec2(avail.x, 110.0), |ui| {
                egui::ScrollArea::horizontal().id_salt("studio_mid").show(ui, |ui| {
                    ui.horizontal_top(|ui| self.studio_center(ui, 0.0));
                });
            });
            ui.allocate_ui(egui::vec2(avail.x, h), |ui| {
                ui.vertical(|ui| {
                    if self.general.studio_labels {
                        let sc = self.engine.shared.collection.lock().current_program_scene.clone();
                        ui.label(egui::RichText::new(format!("番組 - {sc}")).strong());
                    }
                    self.program_view(ui);
                });
            });
            return;
        }
        if self.studio() {
            // OBS: preview | transition controls | program
            let avail = ui.available_size();
            let mid = 120.0;
            let w = ((avail.x - mid) / 2.0 - 8.0).max(50.0);
            ui.horizontal_top(|ui| {
                ui.allocate_ui(egui::vec2(w, avail.y), |ui| {
                    ui.vertical(|ui| {
                        if self.general.studio_labels {
                            let sc = self.engine.shared.collection.lock().current_scene.clone();
                            ui.label(egui::RichText::new(format!("プレビュー - {sc}")).strong());
                        }
                        self.edit_preview(ui);
                    });
                });
                ui.allocate_ui(egui::vec2(mid, avail.y), |ui| {
                    ui.vertical_centered(|ui| self.studio_center(ui, avail.y));
                });
                ui.allocate_ui(egui::vec2(w, avail.y), |ui| {
                    ui.vertical(|ui| {
                        if self.general.studio_labels {
                            let sc = self.engine.shared.collection.lock().current_program_scene.clone();
                            ui.label(egui::RichText::new(format!("番組 - {sc}")).strong());
                        }
                        self.program_view(ui);
                    });
                });
            });
            return;
        }
        self.edit_preview(ui);
    }

    /// Studio mode center column (OBSBasic::CreateProgramOptions): the
    /// Transition button, quick transitions and the T-bar.
    /// Fire a quick transition (button or OBSBasic.QuickTransition.<id>).
    fn quick_transition(&mut self, name: &str, dur: u32, ftb: bool) {
        let c = self.engine.shared.collection.lock();
        let target = if ftb { String::new() } else { c.current_scene.clone() };
        let prev = (c.current_transition.clone(), c.transition_duration_ms);
        drop(c);
        self.with_coll(|c| {
            c.current_transition = name.to_string();
            c.transition_duration_ms = dur;
        });
        // fade to black: an empty program scene renders black
        self.engine.transition_to(&target);
        self.with_coll(|c| {
            c.current_transition = prev.0;
            c.transition_duration_ms = prev.1;
        });
    }

    /// Studio mode Transition (OBSBasic::TransitionClicked); with
    /// SwapScenesMode the old program scene becomes the preview.
    fn studio_transition(&mut self) {
        let (ps, old) = {
            let c = self.engine.shared.collection.lock();
            (c.current_scene.clone(), c.current_program_scene.clone())
        };
        self.engine.transition_to(&ps);
        // OBSBasic::TransitionToScene / TransitionStopped
        if self.general.swap_scenes_mode && !old.is_empty() && old != ps {
            self.pending_swap = Some(old);
        }
    }

    fn swap_tick(&mut self) {
        if self.pending_swap.is_some()
            && self.engine.transition_progress().is_none_or(|p| p >= 1.0)
            && self.engine.tbar().is_none()
        {
            let old = self.pending_swap.take().unwrap();
            if self.engine.shared.collection.lock().scene(&old).is_some() {
                self.with_coll(|c| c.current_scene = old);
                self.selected_item = None;
            }
        }
    }

    fn studio_center(&mut self, ui: &mut egui::Ui, h: f32) {
        self.swap_tick();
        ui.add_space(h * 0.25);
        let r = ui.add_sized([110.0, 28.0], egui::Button::new("トランジション"));
        if r.clicked() {
            self.studio_transition();
        }

        ui.add_space(8.0);
        ui.label("クイックトランジション");
        // OBS: collection "quick_transitions" [{id, name, duration, fade_to_black}]
        let (mut qts, names): (Vec<serde_json::Value>, Vec<String>) = {
            let c = self.engine.shared.collection.lock();
            let q = c.extra.get("quick_transitions").and_then(|v| v.as_array()).cloned().unwrap_or_else(|| {
                vec![
                    serde_json::json!({"id": 1, "name": "Cut", "duration": 300, "fade_to_black": false}),
                    serde_json::json!({"id": 2, "name": "Fade", "duration": 300, "fade_to_black": false}),
                    serde_json::json!({"id": 3, "name": "Fade", "duration": 300, "fade_to_black": true}),
                ]
            });
            let mut n = vec!["Cut".to_string(), "Fade".to_string()];
            n.extend(c.transitions.iter().map(|t| t.name.clone()).filter(|x| x != "Cut" && x != "Fade"));
            (q, n)
        };
        let before = qts.clone();
        let mut remove = None;
        let mut fire = None;
        for (i, q) in qts.iter().enumerate() {
            let name = q["name"].as_str().unwrap_or("Fade").to_string();
            let dur = q["duration"].as_u64().unwrap_or(300);
            let ftb = q["fade_to_black"].as_bool().unwrap_or(false);
            let label = match (name.as_str(), ftb) {
                ("Cut", _) => "カット".to_string(),
                (n, true) => format!("{} ({}ms) 黒へ", if n == "Fade" { "フェード" } else { n }, dur),
                (n, false) => format!("{} ({}ms)", if n == "Fade" { "フェード" } else { n }, dur),
            };
            ui.horizontal(|ui| {
                if ui.add_sized([88.0, 22.0], egui::Button::new(label)).clicked() {
                    fire = Some((name.clone(), dur as u32, ftb));
                }
                ui.menu_button("⋮", |ui| {
                    if ui.button("削除").clicked() {
                        remove = Some(i);
                        ui.close();
                    }
                });
            });
        }
        ui.horizontal(|ui| {
            ui.menu_button("＋", |ui| {
                for n in &names {
                    if ui.button(n).clicked() {
                        let id = qts.iter().filter_map(|q| q["id"].as_i64()).max().unwrap_or(0) + 1;
                        qts.push(serde_json::json!({"id": id, "name": n, "duration": 300, "fade_to_black": false}));
                        ui.close();
                    }
                }
            });
            // OBSBasic::CreateProgramOptions configTransitions menu
            ui.menu_button("⚙", |ui| {
                if ui
                    .checkbox(&mut self.general.swap_scenes_mode, "トランジション後に プレビュー/プログラム シーンを入れ替え")
                    .on_hover_text("トランジション後にプレビューとプログラムシーンを入れ替えます。(プログラムのオリジナルシーンがまだ存在する場合)\nこれはプログラムのオリジナルシーンに加えられた可能性があるすべての変更を元に戻しません。")
                    .changed()
                {
                    self.general.save();
                }
            });
        });
        if let Some(i) = remove {
            qts.remove(i);
        }
        if qts != before {
            self.with_coll(|c| {
                c.extra.insert("quick_transitions".into(), serde_json::Value::Array(qts));
            });
        }
        if let Some((name, dur, ftb)) = fire {
            self.quick_transition(&name, dur, ftb);
        }
        ui.add_space(8.0);
        // T-bar (OBSBasic::tBar), vertical like OBS' horizontal-layout studio mode
        let mut v = self.engine.tbar().unwrap_or(0.0);
        let r = ui.add(egui::Slider::new(&mut v, 0.0..=1.0).vertical().show_value(false));
        if r.changed() {
            self.engine.set_tbar(v);
        }
        if r.drag_stopped() || (r.changed() && !r.dragged()) {
            self.engine.release_tbar();
        }
    }

    fn set_studio(&mut self, studio: bool) {
        self.engine
            .shared
            .studio_mode
            .store(studio, std::sync::atomic::Ordering::Relaxed);
        if !studio {
            let prog = self
                .engine
                .shared
                .collection
                .lock()
                .current_program_scene
                .clone();
            self.with_coll(|c| c.current_scene = prog);
        }
    }

    fn studio(&self) -> bool {
        self.engine
            .shared
            .studio_mode
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Program output in studio mode (read-only).
    fn program_view(&mut self, ui: &mut egui::Ui) {
        let p = self.engine.shared.preview.lock().clone();
        if p.width > 0
            && p.rgba.len() == (p.width * p.height * 4) as usize
            && p.serial != self.program_serial
        {
            let img = egui::ColorImage::from_rgba_unmultiplied(
                [p.width as usize, p.height as usize],
                &p.rgba,
            );
            match &mut self.program_tex {
                Some(t) => t.set(img, TextureOptions::LINEAR),
                None => {
                    self.program_tex = Some(ui.ctx().load_texture(
                        "program",
                        img,
                        TextureOptions::LINEAR,
                    ))
                }
            }
            self.program_serial = p.serial;
        }
        let avail = ui.available_size();
        let ar = p.height.max(1) as f32 / p.width.max(1) as f32;
        let w = avail.x.min(avail.y / ar.max(0.01));
        if let Some(t) = &self.program_tex {
            let r = ui.add(egui::Image::new((t.id(), EVec2::new(w, w * ar))).sense(Sense::click()));
            // program context menu (OBSBasic::ProgramViewContextMenuRequested)
            r.context_menu(|ui| {
                if let Some(m) = view::monitor_menu(ui, "全画面プロジェクター (番組)") {
                    self.open_fullscreen_projector(true, m);
                }
                if ui.button("ウィンドウプロジェクター (番組)").clicked() {
                    self.projectors.push((self.next_projector, true));
                    self.next_projector += 1;
                    ui.close();
                }
                if ui.button("スクリーンショット (番組)").clicked() {
                    let p = self.engine.save_screenshot(None);
                    self.msg(format!("スクリーンショットを保存しました: {}", p.display()));
                    ui.close();
                }
            });
        }
    }

    fn edit_preview(&mut self, ui: &mut egui::Ui) {
        let studio = self.studio();
        let (fw, fh, rgba, serial) = {
            let p = if studio {
                self.engine.shared.studio_preview.lock()
            } else {
                self.engine.shared.preview.lock()
            };
            if p.serial != self.preview_serial {
                (p.width, p.height, Some(p.rgba.clone()), p.serial)
            } else {
                (p.width, p.height, None, p.serial)
            }
        };
        if let Some(rgba) = rgba {
            if fw > 0 && rgba.len() == (fw * fh * 4) as usize {
                let img =
                    egui::ColorImage::from_rgba_unmultiplied([fw as usize, fh as usize], &rgba);
                match &mut self.preview {
                    Some(t) => t.set(img, TextureOptions::LINEAR),
                    None => {
                        self.preview = Some(ui.ctx().load_texture(
                            "preview",
                            img,
                            TextureOptions::LINEAR,
                        ))
                    }
                }
            }
            self.preview_serial = serial;
        }
        let (cw, ch) = {
            let p = self.engine.shared.profile.lock();
            (p.base_width as f32, p.base_height as f32)
        };
        let avail = ui.available_size();
        // プレビューのスケーリング: window fit, canvas 1:1, or output size
        let ppp = ui.ctx().pixels_per_point();
        let scale = match self.edit.preview_scale {
            edit::PreviewScale::Window => (avail.x / cw).min(avail.y / ch).max(0.01),
            edit::PreviewScale::Canvas => 1.0 / ppp,
            edit::PreviewScale::Output => {
                let ow = self.engine.shared.profile.lock().output_width as f32;
                ow / cw / ppp
            }
        };
        let size = EVec2::new(cw * scale, ch * scale);
        let (outer, outer_resp) = ui.allocate_exact_size(avail, Sense::drag());
        // scroll a scaled preview: space + drag or middle drag (OBSBasicPreview)
        if self.edit.preview_scale != edit::PreviewScale::Window {
            let space = ui.input(|i| i.key_down(egui::Key::Space));
            let middle = ui.input(|i| i.pointer.middle_down());
            if (space || middle) && ui.rect_contains_pointer(outer) {
                let d = ui.input(|i| i.pointer.delta());
                self.edit.preview_pan += d;
            }
            let lim = ((size - outer.size()) / 2.0).max(EVec2::ZERO);
            self.edit.preview_pan = self.edit.preview_pan.clamp(-lim, lim);
        } else {
            self.edit.preview_pan = EVec2::ZERO;
        }
        let _ = outer_resp;
        let rect = Rect::from_center_size(outer.center() + self.edit.preview_pan, size);
        let locked = self.edit.preview_locked
            || ui.input(|i| i.key_down(egui::Key::Space) || i.pointer.middle_down());
        let resp = ui.interact(
            rect,
            ui.scope_id().with("preview"),
            if locked {
                Sense::click()
            } else {
                Sense::click_and_drag()
            },
        );
        let painter = ui.painter_at(outer);
        painter.rect_filled(outer, 0.0, Color32::from_gray(24));
        match &self.preview {
            _ if self.edit.preview_disabled => {
                painter.text(
                    outer.center(),
                    egui::Align2::CENTER_CENTER,
                    "プレビューは無効です",
                    egui::FontId::proportional(16.0),
                    Color32::GRAY,
                );
            }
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

        let to_canvas = |p: Pos2| Vec2::new((p.x - rect.min.x) / scale, (p.y - rect.min.y) / scale);
        let to_screen = |v: Vec2| Pos2::new(rect.min.x + v.x * scale, rect.min.y + v.y * scale);

        // selection / move (OBSBasicPreview, simplified: select + drag to move)
        // corner handles of the selected item take precedence
        let mut handle_hit = None;
        if resp.drag_started() {
            if let (Some(id), Some(p)) = (self.selected_item, resp.interact_pointer_pos()) {
                let c = self.engine.shared.collection.lock();
                if let Some(it) = c
                    .scene(&c.current_scene)
                    .and_then(|s| s.items.iter().find(|i| i.id == id))
                {
                    if !it.locked && (rot_handle(it, &to_screen) - p).length() < 10.0 {
                        let center = it.box_transform.apply(Vec2::new(0.5, 0.5));
                        let cp = to_canvas(p);
                        let ang = (cp.y - center.y).atan2(cp.x - center.x).to_degrees();
                        handle_hit = Some(Drag {
                            item: id,
                            start_pos: it.pos,
                            start_canvas: cp,
                            resize: None,
                            start_bbox: item_bbox(it),
                            rotate: Some((center, it.rot, ang)),
                        });
                    }
                    for (cx, cy) in [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)] {
                        if handle_hit.is_some() {
                            break;
                        }
                        let sp = to_screen(it.box_transform.apply(Vec2::new(cx, cy)));
                        if (sp - p).length() < 10.0 && !it.locked {
                            let ax = if it.align.0 & Align::LEFT != 0 {
                                0.0
                            } else if it.align.0 & Align::RIGHT != 0 {
                                1.0
                            } else {
                                0.5
                            };
                            let ay = if it.align.0 & Align::TOP != 0 {
                                0.0
                            } else if it.align.0 & Align::BOTTOM != 0 {
                                1.0
                            } else {
                                0.5
                            };
                            handle_hit = Some(Drag {
                                item: id,
                                start_pos: it.pos,
                                start_canvas: to_canvas(p),
                                resize: Some(Resize {
                                    opp: Vec2::new(1.0 - cx, 1.0 - cy),
                                    corner: Vec2::new(cx, cy),
                                    start_box: it.box_transform,
                                    start_scale: it.scale,
                                    start_bounds: it.bounds,
                                    bounded: it.bounds_type != BoundsType::None,
                                    align: Vec2::new(ax, ay),
                                }),
                                start_bbox: item_bbox(it),
                                rotate: None,
                            });
                        }
                    }
                }
            }
        }
        if let Some(d) = handle_hit {
            self.drag = Some(d);
        } else if (resp.drag_started() || resp.clicked()) && !locked {
            if let Some(p) = resp.interact_pointer_pos() {
                let cp = to_canvas(p);
                let hit = {
                    let c = self.engine.shared.collection.lock();
                    c.scene(&c.current_scene).and_then(|s| {
                        s.items
                            .iter()
                            .rev()
                            .find(|i| i.visible && !i.locked && i.contains(cp))
                            .map(|i| (i.id, i.pos, item_bbox(i)))
                    })
                };
                self.selected_item = hit.map(|h| h.0);
                if resp.drag_started() {
                    self.drag = hit.map(|(id, pos, bb)| Drag {
                        item: id,
                        start_pos: pos,
                        start_canvas: cp,
                        resize: None,
                        start_bbox: bb,
                        rotate: None,
                    });
                }
            }
        }
        if resp.dragged() {
            if let (Some(d), Some(p)) = (&self.drag, resp.interact_pointer_pos()) {
                let cp = to_canvas(p);
                let (id, sp, sc) = (d.item, d.start_pos, d.start_canvas);
                let (bb, rot) = (d.start_bbox, d.rotate);
                if let Some((center, r0, a0)) = rot {
                    // rotate around the item's center; Shift = 15° steps
                    let a = (cp.y - center.y).atan2(cp.x - center.x).to_degrees();
                    let mut r = r0 + a - a0;
                    if ui.input(|i| i.modifiers.shift) {
                        r = (r / 15.0).round() * 15.0;
                    }
                    let r = r.rem_euclid(360.0);
                    let delta = (r - r0).to_radians();
                    let (s, c) = delta.sin_cos();
                    let (vx, vy) = (sp.x - center.x, sp.y - center.y);
                    let np = Vec2::new(center.x + vx * c - vy * s, center.y + vx * s + vy * c);
                    self.with_coll(|cl| {
                        let cur = cl.current_scene.clone();
                        if let Some(it) = cl.scene_mut(&cur).and_then(|s| s.item_mut(id)) {
                            it.rot = r;
                            it.pos = np;
                            it.last_width = u32::MAX;
                        }
                    });
                } else if let Some(r) = d.resize.clone() {
                    let free = ui.input(|i| i.modifiers.shift);
                    if let Some(inv) = r.start_box.inverse() {
                        let u = inv.apply(cp);
                        let dx = r.corner.x - r.opp.x;
                        let dy = r.corner.y - r.opp.y;
                        let mut k = Vec2::new(
                            ((u.x - r.opp.x) / dx).max(0.01),
                            ((u.y - r.opp.y) / dy).max(0.01),
                        );
                        if !free {
                            // keep aspect ratio (default for corner handles in OBS)
                            let m = k.x.max(k.y);
                            k = Vec2::new(m, m);
                        }
                        let a = Vec2::new(
                            r.opp.x + (r.align.x - r.opp.x) * k.x,
                            r.opp.y + (r.align.y - r.opp.y) * k.y,
                        );
                        let new_pos = r.start_box.apply(a);
                        self.with_coll(|c| {
                            let cur = c.current_scene.clone();
                            if let Some(it) = c.scene_mut(&cur).and_then(|s| s.item_mut(id)) {
                                if r.bounded {
                                    it.bounds = Vec2::new(
                                        (r.start_bounds.x * k.x).round().max(1.0),
                                        (r.start_bounds.y * k.y).round().max(1.0),
                                    );
                                } else {
                                    it.scale =
                                        Vec2::new(r.start_scale.x * k.x, r.start_scale.y * k.y);
                                }
                                it.pos = Vec2::new(new_pos.x.round(), new_pos.y.round());
                                it.last_width = u32::MAX;
                            }
                        });
                    }
                } else {
                    let (mut ox, mut oy) = (cp.x - sc.x, cp.y - sc.y);
                    // OBSBasicPreview::SnapItemMovement (Ctrl disables, like OBS)
                    if !ui.input(|i| i.modifiers.ctrl) {
                        let (canvas, others) = {
                            let c = self.engine.shared.collection.lock();
                            let p = self.engine.shared.profile.lock();
                            let others: Vec<_> = c
                                .scene(&c.current_scene)
                                .map(|s| {
                                    s.items
                                        .iter()
                                        .filter(|i| i.id != id && i.visible)
                                        .map(|i| {
                                            let (a, b) = item_bbox(i);
                                            ((a.x, a.y), (b.x, b.y))
                                        })
                                        .collect()
                                })
                                .unwrap_or_default();
                            ((p.base_width as f32, p.base_height as f32), others)
                        };
                        let (dx, dy) = general::snap_offset(
                            &self.general,
                            (bb.0.x + ox, bb.0.y + oy),
                            (bb.1.x + ox, bb.1.y + oy),
                            canvas,
                            &others,
                            self.general.snap_distance / scale.max(0.01),
                        );
                        ox += dx;
                        oy += dy;
                    }
                    self.with_coll(|c| {
                        let cur = c.current_scene.clone();
                        if let Some(it) = c.scene_mut(&cur).and_then(|s| s.item_mut(id)) {
                            it.pos = Vec2::new((sp.x + ox).round(), (sp.y + oy).round());
                            it.last_width = u32::MAX; // force transform update
                        }
                    });
                }
            }
        }
        if resp.drag_stopped() {
            self.drag = None;
        }
        // arrow keys nudge like OBS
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
            let ctrl = ui.input(|i| i.modifiers.command);
            if (dx, dy) != (0.0, 0.0) && resp.hovered() && !ctrl && !self.edit.preview_locked {
                self.with_coll(|c| {
                    let cur = c.current_scene.clone();
                    if let Some(it) = c.scene_mut(&cur).and_then(|s| s.item_mut(id)) {
                        it.pos.x += dx;
                        it.pos.y += dy;
                        it.last_width = u32::MAX;
                    }
                });
            }
        }
        let selc = self.general.selection_color();
        // overflow (OBS: OverflowHidden / OverflowAlwaysVisible /
        // OverflowSelectionHidden): hatch item areas outside the canvas
        if !self.general.overflow_hidden {
            let c = self.engine.shared.collection.lock();
            if let Some(sc) = c.scene(&c.current_scene) {
                for it in &sc.items {
                    let sel = Some(it.id) == self.selected_item;
                    if !(sel || self.general.overflow_always_visible) {
                        continue;
                    }
                    if !it.visible && !self.general.overflow_selection_hidden {
                        continue;
                    }
                    let pts: Vec<Pos2> = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)]
                        .iter()
                        .map(|&(x, y)| to_screen(it.box_transform.apply(Vec2::new(x, y))))
                        .collect();
                    let bb = Rect::from_points(&pts);
                    if rect.contains_rect(bb) {
                        continue;
                    }
                    let strips = [
                        Rect::from_min_max(bb.min, Pos2::new(bb.max.x, rect.min.y)),
                        Rect::from_min_max(Pos2::new(bb.min.x, rect.max.y), bb.max),
                        Rect::from_min_max(Pos2::new(bb.min.x, rect.min.y.max(bb.min.y)), Pos2::new(rect.min.x, rect.max.y.min(bb.max.y))),
                        Rect::from_min_max(Pos2::new(rect.max.x, rect.min.y.max(bb.min.y)), Pos2::new(bb.max.x, rect.max.y.min(bb.max.y))),
                    ];
                    let col = Color32::from_rgba_unmultiplied(selc.r(), selc.g(), selc.b(), 110);
                    for st in strips {
                        if st.width() <= 0.0 || st.height() <= 0.0 {
                            continue;
                        }
                        let p = painter.with_clip_rect(st.intersect(painter.clip_rect()));
                        let mut x = st.min.x - st.height();
                        while x < st.max.x {
                            p.line_segment(
                                [Pos2::new(x, st.max.y), Pos2::new(x + st.height(), st.min.y)],
                                Stroke::new(1.0, col),
                            );
                            x += 8.0;
                        }
                    }
                }
            }
        }
        // hover box (OBSBasicPreview: hovered item outline in GetHoverColor)
        if self.drag.is_none() {
            if let Some(hp) = resp.hover_pos() {
                let cp = to_canvas(hp);
                let c = self.engine.shared.collection.lock();
                if let Some(it) = c.scene(&c.current_scene).and_then(|s| {
                    s.items.iter().rev().find(|i| i.visible && i.contains(cp))
                }) {
                    if Some(it.id) != self.selected_item {
                        let hc = self.general.hover_color();
                        let pts: Vec<Pos2> = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)]
                            .iter()
                            .map(|&(x, y)| to_screen(it.box_transform.apply(Vec2::new(x, y))))
                            .collect();
                        for i in 0..4 {
                            painter.line_segment([pts[i], pts[(i + 1) % 4]], Stroke::new(1.0, hc));
                        }
                    }
                }
            }
        }
        // selection box
        if let Some(id) = self.selected_item {
            let c = self.engine.shared.collection.lock();
            if let Some(it) = c
                .scene(&c.current_scene)
                .and_then(|s| s.items.iter().find(|i| i.id == id))
            {
                let pts: Vec<Pos2> = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)]
                    .iter()
                    .map(|&(x, y)| to_screen(it.box_transform.apply(Vec2::new(x, y))))
                    .collect();
                // cropped edges in GetCropColor (top, right, bottom, left)
                let cropc = self.general.crop_color();
                let cropped = [it.crop.top > 0, it.crop.right > 0, it.crop.bottom > 0, it.crop.left > 0];
                for i in 0..4 {
                    let ec = if cropped[i] { cropc } else { selc };
                    painter.line_segment([pts[i], pts[(i + 1) % 4]], Stroke::new(1.5, ec));
                    painter.rect_filled(
                        Rect::from_center_size(pts[i], EVec2::splat(6.0)),
                        0.0,
                        selc,
                    );
                }
                if !it.locked {
                    let h = rot_handle(it, &to_screen);
                    let top = to_screen(it.box_transform.apply(Vec2::new(0.5, 0.0)));
                    painter.line_segment([top, h], Stroke::new(1.5, selc));
                    painter.circle_filled(h, 5.0, selc);
                }
            }
        }
        // OBSBasic::CreateSourcePopupMenu(preview = true)
        let sel = self.selected_item;
        resp.context_menu(|ui| {
            self.preview_menu(ui);
            if let Some(id) = sel {
                ui.separator();
                self.item_menu(ui, id);
            }
        });
    }

    // ------------------------------------------------------------ docks

    fn scenes_dock(&mut self, ui: &mut egui::Ui) {
        ui.strong("シーン");
        let (order, current) = {
            let c = self.engine.shared.collection.lock();
            (c.scene_order.clone(), c.current_scene.clone())
        };
        egui::ScrollArea::vertical()
            .id_salt("scenes")
            .max_height(ui.available_height() - 30.0)
            .show(ui, |ui| {
                let grid = self.view.scene_grid;
                let cell = 110.0;
                let cols = ((ui.available_width() / (cell + 4.0)).floor() as usize).max(1);
                let rows: Vec<&[String]> = if grid { order.chunks(cols).collect() } else { order.chunks(1).collect() };
                for row in rows {
                ui.horizontal(|ui| {
                for name in row {
                    let r = if grid {
                        ui.add_sized([cell, 48.0], egui::Button::selectable(*name == current, name.as_str()))
                    } else {
                        let w = ui.available_width();
                        ui.add_sized([w, 18.0], egui::Button::selectable(*name == current, name.as_str()))
                    };
                    if r.clicked() && *name != current {
                        self.with_coll(|c| c.current_scene = name.clone());
                        if !self.studio() {
                            self.engine.transition_to(name);
                        }
                        self.selected_item = None;
                    }
                    // OBS: TransitionOnDoubleClick (studio mode)
                    if r.double_clicked()
                        && self.studio()
                        && self.general.transition_on_double_click
                    {
                        self.engine.transition_to(name);
                    }
                    r.context_menu(|ui| self.scene_menu(ui, name));
                }
                });
                }
            });
        if !self.view.listbox_toolbars {
            return;
        }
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
            if ui.small_button("⚙").on_hover_text("シーンフィルタを開く").clicked() {
                self.filters_for = Some((current.clone(), 0));
            }
            if ui.small_button("▲").clicked() {
                self.with_coll(|c| move_in(&mut c.scene_order, &current, -1));
            }
            if ui.small_button("▼").clicked() {
                self.with_coll(|c| move_in(&mut c.scene_order, &current, 1));
            }
        });
    }

    /// Scene list context menu (OBSBasic::on_scenes_customContextMenuRequested).
    fn scene_menu(&mut self, ui: &mut egui::Ui, name: &str) {
        if ui.button("複製").clicked() {
            let n = self.unique_name(name);
            let src = name.to_string();
            self.with_coll(|c| {
                c.add_scene(&n);
                let items = c.scene(&src).map(|s| s.items.clone()).unwrap_or_default();
                let settings = c.source(&src).map(|s| (s.filters.clone(), s.extra.clone()));
                if let Some(sc) = c.scene_mut(&n) {
                    sc.items = items;
                }
                if let (Some((f, e)), Some(dst)) = (settings, c.source_mut(&n)) {
                    dst.filters = f;
                    dst.extra = e;
                }
            });
            ui.close();
        }
        if ui.button("名前を変更").clicked() {
            self.rename = Some((name.to_string(), name.to_string()));
            ui.close();
        }
        if ui.button("削除").clicked() {
            self.remove_scene(name);
            ui.close();
        }
        ui.separator();
        ui.menu_button("順序", |ui| {
            let n = name.to_string();
            for (l, d) in [
                ("上へ", -1),
                ("下へ", 1),
                ("最上部へ", -10000),
                ("最下部へ", 10000),
            ] {
                if ui.button(l).clicked() {
                    self.with_coll(|c| move_in(&mut c.scene_order, &n, d));
                    ui.close();
                }
            }
        });
        ui.separator();
        if let Some(m) = view::monitor_menu(ui, "全画面プロジェクター (シーン)") {
            self.open_source_projector_fullscreen(name, m);
        }
        if ui.button("ウィンドウプロジェクター (シーン)").clicked() {
            self.open_source_projector(name);
            ui.close();
        }
        if ui.button("スクリーンショット (シーン)").clicked() {
            let p = self.engine.save_screenshot(Some(name.to_string()));
            self.msg(format!("スクリーンショットを保存しました: {}", p.display()));
            ui.close();
        }
        ui.separator();
        if ui.button("フィルタ").clicked() {
            self.filters_for = Some((name.to_string(), 0));
            ui.close();
        }
        ui.separator();
        // per-scene transition override (OBSBasic::CreatePerSceneTransitionMenu)
        let (cur, dur, list) = {
            let c = self.engine.shared.collection.lock();
            let ps = c
                .source(name)
                .and_then(|s| s.extra.get("private_settings"))
                .cloned();
            let cur = ps
                .as_ref()
                .and_then(|p| p.get("transition"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let dur = ps
                .as_ref()
                .and_then(|p| p.get("transition_duration"))
                .and_then(|v| v.as_i64())
                .unwrap_or(300);
            let mut list = vec!["Fade".to_string(), "Cut".to_string()];
            list.extend(
                c.transitions
                    .iter()
                    .map(|t| t.name.clone())
                    .filter(|n| n != "Fade" && n != "Cut"),
            );
            (cur, dur, list)
        };
        let set = |app: &mut Self, t: Option<String>, d: Option<i64>| {
            let n = name.to_string();
            app.with_coll(|c| {
                if let Some(s) = c.source_mut(&n) {
                    let ps = s
                        .extra
                        .entry("private_settings")
                        .or_insert_with(|| serde_json::json!({}));
                    if !ps.is_object() {
                        *ps = serde_json::json!({});
                    }
                    let m = ps.as_object_mut().unwrap();
                    match &t {
                        Some(t) if t.is_empty() => {
                            m.remove("transition");
                        }
                        Some(t) => {
                            m.insert("transition".into(), t.clone().into());
                        }
                        None => {}
                    }
                    if let Some(d) = d {
                        m.insert("transition_duration".into(), d.into());
                    }
                }
            });
        };
        ui.menu_button("トランジションの上書き", |ui| {
            if ui.radio(cur.is_empty(), "なし").clicked() {
                set(self, Some(String::new()), None);
                ui.close();
            }
            for t in &list {
                let label = match t.as_str() {
                    "Fade" => "フェード",
                    "Cut" => "カット",
                    t => t,
                };
                if ui.radio(cur == *t, label).clicked() {
                    set(self, Some(t.clone()), None);
                    ui.close();
                }
            }
            ui.separator();
            let mut d = dur;
            ui.horizontal(|ui| {
                ui.label("期間");
                if ui
                    .add(egui::DragValue::new(&mut d).range(50..=20000).suffix(" ms"))
                    .changed()
                {
                    set(self, None, Some(d));
                }
            });
        });
        // OBS: "Show in Multiview" (private setting show_in_multiview)
        let mut mv = {
            let c = self.engine.shared.collection.lock();
            c.source(name)
                .and_then(|s| s.extra.get("private_settings"))
                .and_then(|p| p.get("show_in_multiview"))
                .and_then(|v| v.as_bool())
                .unwrap_or(true)
        };
        if ui.checkbox(&mut mv, "マルチビューに表示").changed() {
            let n = name.to_string();
            self.with_coll(|c| {
                if let Some(s) = c.source_mut(&n) {
                    let ps = s
                        .extra
                        .entry("private_settings")
                        .or_insert_with(|| serde_json::json!({}));
                    if let Some(m) = ps.as_object_mut() {
                        m.insert("show_in_multiview".into(), mv.into());
                    }
                }
            });
        }
        ui.separator();
        let grid = self.view.scene_grid;
        if ui.button(if grid { "リストモード" } else { "グリッドモード" }).clicked() {
            self.view.scene_grid = !grid;
            self.view.save();
            ui.close();
        }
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
            let items: Vec<(i64, String, bool, bool, String, Option<Color32>)> = c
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
                            let col = i
                                .extra
                                .get("private_settings")
                                .and_then(|p| p.get("color"))
                                .and_then(|v| v.as_str())
                                .and_then(|h| u32::from_str_radix(h.trim_start_matches('#'), 16).ok())
                                .map(|v| Color32::from_rgba_unmultiplied((v >> 16) as u8, (v >> 8) as u8, v as u8, 90));
                            (i.id, i.source.clone(), i.visible, i.locked, id, col)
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
                for (id, name, visible, locked, sid, col) in items {
                    egui::Frame::new().fill(col.unwrap_or(Color32::TRANSPARENT)).show(ui, |ui| ui.horizontal(|ui| {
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
                        if ui
                            .toggle_value(&mut l, if locked { "🔒" } else { "🔓" })
                            .changed()
                        {
                            self.with_coll(|c| {
                                if let Some(it) = c.scene_mut(&scene).and_then(|s| s.item_mut(id)) {
                                    it.locked = l;
                                }
                            });
                        }
                        let shown = if self.view.source_icons {
                            format!("{} {name}", view::source_icon(&sid))
                        } else {
                            name.clone()
                        };
                        let r = ui
                            .selectable_label(self.selected_item == Some(id), shown)
                            .on_hover_text(type_label(&sid));
                        if r.clicked() {
                            self.selected_item = Some(id);
                        }
                        if r.double_clicked() {
                            self.open_props(&name);
                        }
                        r.context_menu(|ui| self.item_menu(ui, id));
                    }));
                }
            });
        if !self.view.listbox_toolbars {
            return;
        }
        ui.horizontal(|ui| {
            ui.menu_button("＋", |ui| {
                for (id, label) in ADDABLE {
                    if ui.button(*label).clicked() {
                        self.add_source(id, label);
                        ui.close();
                    }
                }
                // obs_register_source from scripts
                let st = self.scripts.src_types.clone();
                if !st.is_empty() {
                    ui.separator();
                    for (id, label, _) in st {
                        if ui.button(&label).clicked() {
                            self.add_source(&id, &label);
                            ui.close();
                        }
                    }
                }
                ui.separator();
                ui.menu_button("既存のソースを追加", |ui| {
                    let existing: Vec<String> = {
                        let c = self.engine.shared.collection.lock();
                        c.sources
                            .iter()
                            .filter(|s| s.kind == SourceKind::Input && s.name != scene)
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
                if let Some(id) = self.selected_item {
                    self.ask_remove_item(id);
                }
            }
            if ui.small_button("⚙").on_hover_text("プロパティ").clicked() {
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
        let script_defaults = self.script_source_defaults(id);
        let new_id = self.with_coll(|c| {
            let scene = c.current_scene.clone();
            if id == "scene" {
                c.add_scene(&name);
            } else if id == "group" {
                c.sources.push(Source::new("group", &name));
                c.scenes.push(obsr_core::scene::Scene::new(&name));
            } else {
                let mut s = Source::new(id, &name);
                if let Some(d) = script_defaults.clone() {
                    s.settings = d;
                }
                match id {
                    "wasapi_input_capture" | "wasapi_output_capture" => {
                        s.settings.insert("device_id".into(), "default".into());
                    }
                    "monitor_capture" => {
                        s.settings.insert("capture_cursor".into(), true.into());
                    }
                    "browser_source" => {
                        s.settings
                            .insert("url".into(), "https://obsproject.com/browser-source".into());
                        s.settings.insert("width".into(), 800.into());
                        s.settings.insert("height".into(), 600.into());
                        s.settings
                            .insert("css".into(), obsr_win::browser::DEFAULT_CSS.into());
                    }
                    _ => {}
                }
                c.sources.push(s);
            }
            c.scene_mut(&scene).map(|s| s.add(name.clone()).id)
        });
        self.selected_item = new_id;
        if id != "scene" && id != "group" {
            self.open_props(&name);
        }
    }

    fn open_props(&mut self, name: &str) {
        self.refresh_device_lists();
        self.props = Some(name.to_string());
    }

    fn item_menu(&mut self, ui: &mut egui::Ui, id: i64) {
        // OBSBasic::CreateSourcePopupMenu order
        self.selected_item = Some(id);
        ui.menu_button("追加", |ui| {
            for (sid, label) in ADDABLE {
                if ui.button(*label).clicked() {
                    self.add_source(sid, label);
                    ui.close();
                }
            }
        });
        ui.separator();
        if ui.add(egui::Button::new("コピー").shortcut_text("Ctrl+C")).clicked() {
            self.copy_items();
            ui.close();
        }
        let can_paste = !self.edit.copied.is_empty();
        if ui.add_enabled(can_paste, egui::Button::new("貼り付け (参照)").shortcut_text("Ctrl+V")).clicked() {
            self.paste_items(false);
            ui.close();
        }
        if ui.add_enabled(can_paste, egui::Button::new("貼り付け (複製)")).clicked() {
            self.paste_items(true);
            ui.close();
        }
        ui.separator();
        if ui.button("フィルタをコピー").clicked() {
            self.edit.copied_filters = self.target_source();
            ui.close();
        }
        if ui.add_enabled(self.edit.copied_filters.is_some(), egui::Button::new("フィルタを貼り付け")).clicked() {
            self.paste_filters();
            ui.close();
        }
        ui.separator();
        // groups (OBSBasic::GroupItems / UngroupItems / move into group)
        let (is_group, groups) = {
            let c = self.engine.shared.collection.lock();
            let sc = c.scene(&c.current_scene);
            let src = sc
                .and_then(|s| s.items.iter().find(|i| i.id == id))
                .map(|i| i.source.clone());
            let is_group = src
                .as_ref()
                .and_then(|n| c.source(n))
                .map(|s| s.kind == SourceKind::Group)
                .unwrap_or(false);
            let groups: Vec<String> = sc
                .map(|s| {
                    s.items
                        .iter()
                        .filter(|i| {
                            i.id != id
                                && c.source(&i.source)
                                    .map(|x| x.kind == SourceKind::Group)
                                    .unwrap_or(false)
                        })
                        .map(|i| i.source.clone())
                        .collect()
                })
                .unwrap_or_default();
            (is_group, groups)
        };
        if is_group {
            if ui.button("グループ解除").clicked() {
                self.with_coll(|c| {
                    let cur = c.current_scene.clone();
                    c.ungroup(&cur, id);
                });
                self.selected_item = None;
                ui.close();
            }
        } else {
            if ui.button("グループ化").clicked() {
                self.with_coll(|c| {
                    let mut n = 1;
                    while c.source(&format!("グループ {n}")).is_some() {
                        n += 1;
                    }
                    let cur = c.current_scene.clone();
                    c.group_items(&cur, &[id], &format!("グループ {n}"));
                });
                self.selected_item = None;
                ui.close();
            }
            if !groups.is_empty() {
                ui.menu_button("グループに移動", |ui| {
                    for g in &groups {
                        if ui.button(g).clicked() {
                            self.with_coll(|c| {
                                let cur = c.current_scene.clone();
                                let Some(it) = c
                                    .scene(&cur)
                                    .and_then(|s| s.items.iter().find(|i| i.id == id))
                                    .cloned()
                                else {
                                    return;
                                };
                                if let Some(gs) = c.scene_mut(g) {
                                    let mut it = it;
                                    it.id = gs.next_id;
                                    gs.next_id += 1;
                                    it.last_width = u32::MAX;
                                    gs.items.push(it);
                                }
                                if let Some(s) = c.scene_mut(&cur) {
                                    s.remove(id);
                                }
                            });
                            self.selected_item = None;
                            ui.close();
                        }
                    }
                });
            }
        }
        ui.separator();
        if ui.button("名前を変更").clicked() {
            if let Some(n) = self.selected_source_name() {
                self.rename = Some((n.clone(), n));
            }
            ui.close();
        }
        if ui
            .add(egui::Button::new("削除").shortcut_text("Del"))
            .clicked()
        {
            self.ask_remove_item(id);
            ui.close();
        }
        ui.separator();
        ui.menu_button("順序", |ui| self.order_menu(ui));
        ui.menu_button("変換", |ui| self.transform_menu(ui));
        ui.separator();
        self.item_render_menus(ui, id);
        if let Some(n) = self.selected_source_name() {
            let (is_async, mode) = {
                let c = self.engine.shared.collection.lock();
                c.source(&n)
                    .map(|s| {
                        (
                            s.id == "dshow_input" || s.id == "ffmpeg_source",
                            s.extra
                                .get("deinterlace_mode")
                                .and_then(|v| v.as_i64())
                                .unwrap_or(0),
                        )
                    })
                    .unwrap_or((false, 0))
            };
            if is_async {
                ui.menu_button("インターレース解除", |ui| {
                    for (v, l) in [
                        (0, "無効"),
                        (1, "破棄"),
                        (2, "レトロ"),
                        (3, "ブレンド"),
                        (4, "ブレンド 2x"),
                        (5, "線形"),
                        (6, "線形 2x"),
                        (7, "Yadif"),
                        (8, "Yadif 2x"),
                    ] {
                        if ui.radio(mode == v, l).clicked() {
                            let n2 = n.clone();
                            self.with_coll(|c| {
                                if let Some(s) = c.source_mut(&n2) {
                                    s.extra.insert("deinterlace_mode".into(), v.into());
                                }
                            });
                            ui.close();
                        }
                    }
                    ui.separator();
                    let order = self
                        .engine
                        .shared
                        .collection
                        .lock()
                        .source(&n)
                        .and_then(|s| {
                            s.extra
                                .get("deinterlace_field_order")
                                .and_then(|v| v.as_i64())
                        })
                        .unwrap_or(0);
                    for (v, l) in [(0, "上のフィールドが先"), (1, "下のフィールドが先")]
                    {
                        if ui.radio(order == v, l).clicked() {
                            let n2 = n.clone();
                            self.with_coll(|c| {
                                if let Some(s) = c.source_mut(&n2) {
                                    s.extra.insert("deinterlace_field_order".into(), v.into());
                                }
                            });
                            ui.close();
                        }
                    }
                });
            }
        }
        ui.separator();
        if let Some(n) = self.selected_source_name() {
            if let Some(m) = view::monitor_menu(ui, "全画面プロジェクター (ソース)") {
                self.open_source_projector_fullscreen(&n, m);
            }
            if ui.button("ウィンドウプロジェクター (ソース)").clicked() {
                self.open_source_projector(&n);
                ui.close();
            }
            if ui.button("スクリーンショット (ソース)").clicked() {
                let p = self.engine.save_screenshot(Some(n));
                self.msg(format!("スクリーンショットを保存しました: {}", p.display()));
                ui.close();
            }
        }
        ui.separator();
        if let Some(n) = self.selected_source_name() {
            let size = obsr_win::engine::source_size_of(&self.engine.shared, &n);
            if ui.add_enabled(size.0 > 0 && size.1 > 0, egui::Button::new("出力サイズを変更 (ソースサイズ)")).clicked() {
                self.menu_confirm = Some(menus::Confirm::ResizeOutput(size.0, size.1));
                ui.close();
            }
        }
        if let Some(n) = self.selected_source_name() {
            let is_browser = self
                .engine
                .shared
                .collection
                .lock()
                .source(&n)
                .map(|s| s.id == "browser_source")
                .unwrap_or(false);
            if is_browser {
                if ui.button("対話").clicked() {
                    self.open_interact(&n);
                    ui.close();
                }
                if ui.button("ページのキャッシュを更新").clicked() {
                    self.engine
                        .shared
                        .browser_input
                        .lock()
                        .push((n.clone(), obsr_win::browser::Cmd::refresh_nocache()));
                    ui.close();
                }
            }
        }
        if ui.button("フィルタ").clicked() {
            if let Some(n) = self.selected_source_name() {
                self.filters_for = Some((n, 0));
            }
            ui.close();
        }
        if ui.button("プロパティ").clicked() {
            if let Some(n) = self.selected_source_name() {
                self.open_props(&n);
            }
            ui.close();
        }
    }

    /// Hide in mixer / scale filtering / blending mode of the item.
    fn item_render_menus(&mut self, ui: &mut egui::Ui, id: i64) {
        use obsr_core::scene::{BlendType, ScaleFilter};
        let (it, has_audio, hidden) = {
            let c = self.engine.shared.collection.lock();
            let it = c.scene(&c.current_scene).and_then(|s| s.items.iter().find(|i| i.id == id)).cloned();
            let src = it.as_ref().and_then(|i| c.source(&i.source));
            (
                it.clone(),
                src.map(|s| s.has_audio()).unwrap_or(false),
                src.and_then(|s| s.extra.get("private_settings"))
                    .and_then(|p| p.get("mixer_hidden"))
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
            )
        };
        let Some(it) = it else { return };
        if has_audio {
            let mut h = hidden;
            if ui.checkbox(&mut h, "ミキサーで非表示").changed() {
                self.mixer_set_priv(&it.source, "mixer_hidden", h);
                ui.close();
            }
        }
        let set = |app: &mut App, f: &dyn Fn(&mut obsr_core::SceneItem)| {
            app.with_coll(|c| {
                let cur = c.current_scene.clone();
                if let Some(i) = c.scene_mut(&cur).and_then(|s| s.items.iter_mut().find(|i| i.id == id)) {
                    f(i);
                }
            });
        };
        ui.menu_button("スケールフィルタ", |ui| {
            for (v, l) in [
                (ScaleFilter::Disable, "無効"),
                (ScaleFilter::Point, "ポイント"),
                (ScaleFilter::Bicubic, "バイキュービック"),
                (ScaleFilter::Bilinear, "バイリニア"),
                (ScaleFilter::Lanczos, "ランチョス"),
                (ScaleFilter::Area, "エリア"),
            ] {
                if ui.radio(it.scale_filter == v, l).clicked() {
                    set(self, &|i| i.scale_filter = v);
                    ui.close();
                }
            }
        });
        // OBS 30 "色を設定" (private_settings color-preset / color)
        ui.menu_button("色を設定", |ui| {
            const PRESETS: [(&str, &str); 8] = [
                ("#ff5555", "赤"),
                ("#ffaa55", "オレンジ"),
                ("#ffff55", "黄"),
                ("#55ff55", "緑"),
                ("#55ffff", "シアン"),
                ("#5555ff", "青"),
                ("#aa55ff", "紫"),
                ("#ff55ff", "ピンク"),
            ];
            let mut pick: Option<Option<(i64, String)>> = None;
            if ui.button("なし").clicked() {
                pick = Some(None);
            }
            ui.horizontal(|ui| {
                for (i, (hex, name)) in PRESETS.iter().enumerate() {
                    let v = u32::from_str_radix(&hex[1..], 16).unwrap_or(0);
                    let c = Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8);
                    if ui.add(egui::Button::new("  ").fill(c)).on_hover_text(*name).clicked() {
                        pick = Some(Some((i as i64 + 1, hex.to_string())));
                    }
                }
            });
            if let Some(p) = pick {
                set(self, &|i| {
                    let ps = i.extra.entry("private_settings".to_string()).or_insert_with(|| serde_json::json!({}));
                    if let Some(o) = ps.as_object_mut() {
                        match &p {
                            Some((n, hex)) => {
                                o.insert("color-preset".into(), (*n).into());
                                o.insert("color".into(), hex.clone().into());
                            }
                            None => {
                                o.remove("color-preset");
                                o.remove("color");
                            }
                        }
                    }
                });
                ui.close();
            }
        });
        for (key, label) in [("show_transition", "表示トランジション"), ("hide_transition", "非表示トランジション")] {
            let cur = it.extra.get(key).cloned().unwrap_or(serde_json::Value::Null);
            let cur_id = cur.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let mut dur = cur.get("duration").and_then(|v| v.as_u64()).unwrap_or(300);
            ui.menu_button(label, |ui| {
                for (tid, tl) in [
                    ("", "なし"),
                    ("fade_transition", "フェード"),
                    ("cut_transition", "カット"),
                    ("slide_transition", "スライド"),
                    ("swipe_transition", "スワイプ"),
                ] {
                    if ui.radio(cur_id == tid, tl).clicked() {
                        let v = if tid.is_empty() {
                            None
                        } else {
                            Some(serde_json::json!({"id": tid, "name": tl, "settings": {}, "duration": dur}))
                        };
                        set(self, &|i| match &v {
                            Some(v) => {
                                i.extra.insert(key.to_string(), v.clone());
                            }
                            None => {
                                i.extra.remove(key);
                            }
                        });
                        ui.close();
                    }
                }
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label("期間");
                    if ui
                        .add_enabled(!cur_id.is_empty(), egui::DragValue::new(&mut dur).range(50..=20000).suffix(" ms"))
                        .changed()
                    {
                        set(self, &|i| {
                            if let Some(o) = i.extra.get_mut(key).and_then(|v| v.as_object_mut()) {
                                o.insert("duration".into(), dur.into());
                            }
                        });
                    }
                });
            });
        }
        ui.menu_button("ブレンドモード", |ui| {
            for (v, l) in [
                (BlendType::Normal, "通常"),
                (BlendType::Additive, "加算"),
                (BlendType::Subtract, "減算"),
                (BlendType::Screen, "スクリーン"),
                (BlendType::Multiply, "乗算"),
                (BlendType::Lighten, "比較 (明)"),
                (BlendType::Darken, "比較 (暗)"),
            ] {
                if ui.radio(it.blend == v, l).clicked() {
                    set(self, &|i| i.blend = v);
                    ui.close();
                }
            }
        });
    }

    fn mixer_set_priv(&mut self, name: &str, k: &str, v: bool) {
        let (name, k) = (name.to_string(), k.to_string());
        self.with_coll(|c| {
            let src = if let Some(g) = c.global_audio.iter_mut().find(|(_, g)| g.name == name) {
                Some(&mut g.1)
            } else {
                c.source_mut(&name)
            };
            if let Some(src) = src {
                let p = src
                    .extra
                    .entry("private_settings".to_string())
                    .or_insert_with(|| serde_json::json!({}));
                if let Some(o) = p.as_object_mut() {
                    o.insert(k, v.into());
                }
            }
        });
    }

    fn mixer_set_volume(&mut self, name: &str, vol: Option<f32>, muted: Option<bool>) {
        let name = name.to_string();
        self.with_coll(|c| {
            let src = if let Some(g) = c.global_audio.iter_mut().find(|(_, g)| g.name == name) {
                Some(&mut g.1)
            } else {
                c.source_mut(&name)
            };
            if let Some(src) = src {
                if let Some(v) = vol {
                    src.volume = v;
                }
                if let Some(m) = muted {
                    src.muted = m;
                }
            }
        });
    }

    /// The ⋮ menu of one volume control (VolControl context menu).
    fn mixer_item_menu(&mut self, ui: &mut egui::Ui, name: &str, locked: bool, all: &[String]) {
        let mut l = locked;
        if ui.checkbox(&mut l, "音量をロック").changed() {
            self.mixer_set_priv(name, "volume_locked", l);
            ui.close();
        }
        if ui.button("非表示").clicked() {
            self.mixer_set_priv(name, "mixer_hidden", true);
            ui.close();
        }
        if ui.button("すべて表示").clicked() {
            for x in all {
                self.mixer_set_priv(x, "mixer_hidden", false);
            }
            ui.close();
        }
        ui.separator();
        if ui.button("フィルタ").clicked() {
            self.filters_for = Some((name.to_string(), 0));
            ui.close();
        }
        if ui.button("プロパティ").clicked() {
            self.open_props(name);
            ui.close();
        }
        if ui.button("高度な音声プロパティ").clicked() {
            self.edit.audio_open = true;
            ui.close();
        }
    }

    fn mixer_dock(&mut self, ui: &mut egui::Ui) {
        ui.strong("音声ミキサー");
        let priv_bool = |s: &Source, k: &str| {
            s.extra
                .get("private_settings")
                .and_then(|p| p.get(k))
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
        };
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
        let all: Vec<String> = list.iter().map(|s| s.name.clone()).collect();
        let levels = {
            // VolumeMeter: rises immediately, falls at MeterDecayRate dB/s
            let raw = self.engine.shared.levels.lock().clone();
            let dt = self.meter_disp.1.elapsed().as_secs_f32().min(1.0);
            self.meter_disp.1 = Instant::now();
            let rate = self.engine.shared.profile.lock().meter_decay_rate as f32;
            let disp = &mut self.meter_disp.0;
            disp.retain(|k, _| raw.contains_key(k));
            for (k, v) in &raw {
                let d = disp.entry(k.clone()).or_insert_with(|| v.clone());
                d.resize(v.len(), f32::NEG_INFINITY);
                for (o, &n) in d.iter_mut().zip(v) {
                    let fallen = if o.is_finite() { *o - rate * dt } else { f32::NEG_INFINITY };
                    *o = if n >= fallen { n } else if fallen < -60.0 { n } else { fallen };
                }
            }
            disp.clone()
        };
        let [bg_g, bg_y, bg_r, cg, cy, cr] = self.general.mixer_colors();
        let vertical = self.view.mixer_vertical;
        let toolbar_h = 26.0;
        let avail_h = (ui.available_height() - toolbar_h).max(60.0);
        let shown: Vec<&Source> = list.iter().filter(|s| !priv_bool(s, "mixer_hidden")).collect();
        // draw one meter bar (horizontal or vertical)
        let meter = |ui: &mut egui::Ui, size: EVec2, peak: f32, vert: bool| {
            let (r, _) = ui.allocate_exact_size(size, Sense::hover());
            let p = ui.painter();
            p.rect_filled(r, 0.0, Color32::from_gray(40));
            let f = |db: f32| ((db + 60.0) / 60.0).clamp(0.0, 1.0);
            let fill = f(peak);
            // VolumeMeter: background bands, then the level in the active colors
            for (lo, hi, col, bgc) in [(-60.0, -20.0, cg, bg_g), (-20.0, -9.0, cy, bg_y), (-9.0, 0.0, cr, bg_r)] {
                let band = |a: f32, b: f32| {
                    if vert {
                        Rect::from_min_max(
                            egui::pos2(r.min.x, r.max.y - r.height() * b),
                            egui::pos2(r.max.x, r.max.y - r.height() * a),
                        )
                    } else {
                        Rect::from_min_max(
                            egui::pos2(r.min.x + r.width() * a, r.min.y),
                            egui::pos2(r.min.x + r.width() * b, r.max.y),
                        )
                    }
                };
                p.rect_filled(band(f(lo), f(hi)), 0.0, bgc);
                let (a, b) = (f(lo), f(hi).min(fill));
                if b > a {
                    let rr = if vert {
                        Rect::from_min_max(
                            egui::pos2(r.min.x, r.max.y - r.height() * b),
                            egui::pos2(r.max.x, r.max.y - r.height() * a),
                        )
                    } else {
                        Rect::from_min_max(
                            egui::pos2(r.min.x + r.width() * a, r.min.y),
                            egui::pos2(r.min.x + r.width() * b, r.max.y),
                        )
                    };
                    p.rect_filled(rr, 0.0, col);
                }
            }
        };
        let mut actions: Vec<(String, Option<f32>, Option<bool>)> = Vec::new();
        let mut menu_for: Vec<(String, bool)> = Vec::new();
        let _ = &mut menu_for;
        if vertical {
            egui::ScrollArea::horizontal().id_salt("mixer").max_height(avail_h).show(ui, |ui| {
                ui.horizontal_top(|ui| {
                    for s in &shown {
                        let locked = priv_bool(s, "volume_locked");
                        ui.allocate_ui(EVec2::new(84.0, avail_h), |ui| {
                            ui.vertical_centered(|ui| {
                                ui.add(egui::Label::new(egui::RichText::new(&s.name).small()).truncate());
                                let db = obsr_core::audio::mul_to_db(s.volume);
                                ui.small(if db.is_finite() { format!("{db:.1} dB") } else { "-inf dB".into() });
                                let h = (avail_h - 90.0).max(60.0);
                                ui.horizontal(|ui| {
                                    let chans: Vec<f32> = levels.get(&s.name).cloned().unwrap_or_else(|| vec![f32::NEG_INFINITY; 2]);
                                    for peak in chans.iter().take(8) {
                                        meter(ui, EVec2::new(4.0, h), *peak, true);
                                    }
                                    let mut def = self.fader.db_to_def(db);
                                    ui.spacing_mut().slider_width = h;
                                    if ui
                                        .add_enabled(!locked, egui::Slider::new(&mut def, 0.0..=1.0).vertical().show_value(false))
                                        .changed()
                                    {
                                        actions.push((s.name.clone(), Some(obsr_core::audio::db_to_mul(self.fader.def_to_db(def))), None));
                                    }
                                });
                                ui.horizontal(|ui| {
                                    let mut muted = s.muted;
                                    if ui.toggle_value(&mut muted, if s.muted { "🔇" } else { "🔊" }).changed() {
                                        actions.push((s.name.clone(), None, Some(muted)));
                                    }
                                    ui.menu_button("⋮", |ui| self.mixer_item_menu(ui, &s.name, locked, &all));
                                });
                            });
                        });
                        ui.separator();
                    }
                });
            });
        } else {
            egui::ScrollArea::vertical().id_salt("mixer").max_height(avail_h).show(ui, |ui| {
                for s in &shown {
                    let locked = priv_bool(s, "volume_locked");
                    let db = obsr_core::audio::mul_to_db(s.volume);
                    ui.horizontal(|ui| {
                        ui.label(&s.name);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(if db.is_finite() { format!("{db:.1} dB") } else { "-inf dB".into() });
                        });
                    });
                    let chans: Vec<f32> = levels.get(&s.name).cloned().unwrap_or_else(|| vec![f32::NEG_INFINITY; 2]);
                    for peak in chans.iter().take(8) {
                        let w = ui.available_width();
                        meter(ui, EVec2::new(w, 4.0), *peak, false);
                        ui.add_space(1.0);
                    }
                    ui.horizontal(|ui| {
                        let mut def = self.fader.db_to_def(db);
                        ui.spacing_mut().slider_width = (ui.available_width() - 56.0).max(60.0);
                        if ui
                            .add_enabled(!locked, egui::Slider::new(&mut def, 0.0..=1.0).show_value(false))
                            .changed()
                        {
                            actions.push((s.name.clone(), Some(obsr_core::audio::db_to_mul(self.fader.def_to_db(def))), None));
                        }
                        let mut muted = s.muted;
                        if ui.toggle_value(&mut muted, if s.muted { "🔇" } else { "🔊" }).changed() {
                            actions.push((s.name.clone(), None, Some(muted)));
                        }
                        ui.menu_button("⋮", |ui| self.mixer_item_menu(ui, &s.name, locked, &all));
                    });
                    ui.separator();
                }
            });
        }
        for (n, v, m) in actions {
            self.mixer_set_volume(&n, v, m);
        }
        // dock toolbar (OBS: advanced audio properties + menu)
        ui.horizontal(|ui| {
            if ui.small_button("⚙").on_hover_text("高度な音声プロパティ").clicked() {
                self.edit.audio_open = true;
            }
            ui.menu_button("⋮", |ui| {
                if ui.button("すべて表示").clicked() {
                    for x in &all {
                        self.mixer_set_priv(x, "mixer_hidden", false);
                    }
                    ui.close();
                }
                let mut v = self.view.mixer_vertical;
                if ui.checkbox(&mut v, "縦レイアウト").changed() {
                    self.view.mixer_vertical = v;
                    self.view.save();
                    ui.close();
                }
            });
        });
    }

    /// Transition properties / rename dialogs (transitions dock ⚙).
    fn transition_windows(&mut self, ctx: &egui::Context) {
        if let Some((old, mut name)) = self.trans_rename.clone() {
            let mut open = true;
            let mut done = false;
            egui::Window::new("名前を変更").open(&mut open).collapsible(false).show(ctx, |ui| {
                ui.text_edit_singleline(&mut name);
                if ui.button("OK").clicked() {
                    done = true;
                }
            });
            if done {
                let n = name.trim().to_string();
                if !n.is_empty() && n != old {
                    self.with_coll(|c| {
                        if !c.transitions.iter().any(|t| t.name == n) {
                            if let Some(t) = c.transitions.iter_mut().find(|t| t.name == old) {
                                t.name = n.clone();
                            }
                            if c.current_transition == old {
                                c.current_transition = n.clone();
                            }
                        }
                    });
                }
                self.trans_rename = None;
            } else if !open {
                self.trans_rename = None;
            } else {
                self.trans_rename = Some((old, name));
            }
        }
        let Some(cur) = self.trans_props.clone() else { return };
        let mut open = true;
        egui::Window::new(format!("'{cur}' のプロパティ"))
            .open(&mut open)
            .collapsible(false)
            .show(ctx, |ui| {
                let tsel = self
                    .engine
                    .shared
                    .collection
                    .lock()
                    .transitions
                    .iter()
                    .find(|t| t.name == cur)
                    .cloned();
                if let Some(t) = tsel {
                    let mut st = t.settings.clone();
                    match t.id.as_str() {
                        "swipe_transition" | "slide_transition" => {
                            let d = st
                                .get("direction")
                                .and_then(|v| v.as_str())
                                .unwrap_or("left")
                                .to_string();
                            egui::ComboBox::from_label("方向")
                                .selected_text(&d)
                                .show_ui(ui, |ui| {
                                    for (v, l) in [
                                        ("left", "左"),
                                        ("right", "右"),
                                        ("up", "上"),
                                        ("down", "下"),
                                    ] {
                                        if ui.selectable_label(d == v, l).clicked() {
                                            st.insert("direction".into(), v.into());
                                        }
                                    }
                                });
                            if t.id == "swipe_transition" {
                                let mut si = st
                                    .get("swipe_in")
                                    .and_then(|v| v.as_bool())
                                    .unwrap_or(false);
                                if ui.checkbox(&mut si, "スワイプイン").changed() {
                                    st.insert("swipe_in".into(), si.into());
                                }
                            }
                        }
                        "wipe_transition" => {
                            // OBS bundled luma_wipes (procedural fallback when OBS is absent)
                            const IMGS: [(&str, &str); 11] = [
                                ("linear-h.png", "水平線形"),
                                ("linear-v.png", "垂直線形"),
                                ("linear-topleft.png", "左上から"),
                                ("linear-topright.png", "右上から"),
                                ("barndoor-h.png", "観音開き (水平)"),
                                ("barndoor-v.png", "観音開き (垂直)"),
                                ("box.png", "ボックス"),
                                ("radial.png", "放射状"),
                                ("clock.png", "時計"),
                                ("diamond.png", "ダイヤモンド"),
                                ("circle.png", "円"),
                            ];
                            let cur = st.get("luma_image").and_then(|v| v.as_str()).unwrap_or("linear-h.png").to_string();
                            egui::ComboBox::from_label("画像")
                                .selected_text(IMGS.iter().find(|x| x.0 == cur).map(|x| x.1.to_string()).unwrap_or(cur.clone()))
                                .show_ui(ui, |ui| {
                                    for (v, l) in IMGS {
                                        if ui.selectable_label(cur == v, l).clicked() {
                                            st.insert("luma_image".into(), v.into());
                                        }
                                    }
                                });
                            let mut sf = st.get("luma_softness").and_then(|v| v.as_f64()).unwrap_or(0.03);
                            if ui.add(egui::Slider::new(&mut sf, 0.0..=1.0).text("柔らかさ")).changed() {
                                st.insert("luma_softness".into(), sf.into());
                            }
                            let mut inv = st.get("luma_invert").and_then(|v| v.as_bool()).unwrap_or(false);
                            if ui.checkbox(&mut inv, "反転").changed() {
                                st.insert("luma_invert".into(), inv.into());
                            }
                        }
                        "obs_stinger_transition" => {
                            let path = st.get("path").and_then(|v| v.as_str()).unwrap_or("").to_string();
                            ui.horizontal(|ui| {
                                ui.label("動画ファイル");
                                ui.label(if path.is_empty() { "（未選択）" } else { &path });
                                if ui.button("参照").clicked() {
                                    if let Some(f) = rfd::FileDialog::new()
                                        .add_filter("動画", &["webm", "mov", "mp4", "mkv", "avi", "gif"])
                                        .pick_file()
                                    {
                                        st.insert("path".into(), f.display().to_string().into());
                                    }
                                }
                            });
                            let mut pt = st.get("transition_point").and_then(|v| v.as_i64()).unwrap_or(0);
                            ui.horizontal(|ui| {
                                ui.label("トランジションポイント");
                                if ui.add(egui::DragValue::new(&mut pt).range(0..=600_000).suffix(" ms")).changed() {
                                    st.insert("transition_point".into(), pt.into());
                                }
                            });
                            ui.weak("※ 指定時刻でシーンが切り替わります（ミリ秒指定）");
                        }
                        "fade_to_color_transition" => {
                            let v = st
                                .get("color")
                                .and_then(|v| v.as_i64())
                                .unwrap_or(0xFF000000) as u32;
                            let mut c = Color32::from_rgb(
                                (v & 0xff) as u8,
                                (v >> 8 & 0xff) as u8,
                                (v >> 16 & 0xff) as u8,
                            );
                            ui.horizontal(|ui| {
                                ui.label("色");
                                if ui.color_edit_button_srgba(&mut c).changed() {
                                    let [r, g, b, _] = c.to_srgba_unmultiplied();
                                    st.insert(
                                        "color".into(),
                                        ((0xFF00_0000u32 | (b as u32) << 16 | (g as u32) << 8 | r as u32)
                                            as i64)
                                            .into(),
                                    );
                                }
                            });
                            let mut sp = st
                                .get("switch_point")
                                .and_then(|v| v.as_i64())
                                .unwrap_or(50);
                            if ui
                                .add(egui::Slider::new(&mut sp, 0..=100).text("切替点 (%)"))
                                .changed()
                            {
                                st.insert("switch_point".into(), sp.into());
                            }
                        }
                        _ => {}
                    }
                    if st != t.settings {
                        let n = t.name.clone();
                        self.with_coll(|c| {
                            if let Some(x) = c.transitions.iter_mut().find(|x| x.name == n) {
                                x.settings = st;
                            }
                        });
                    }
                }
            });
        if !open {
            self.trans_props = None;
        }
    }

    fn transitions_dock(&mut self, ui: &mut egui::Ui) {
        ui.strong("シーントランジション");
        let (mut cur, mut dur) = {
            let c = self.engine.shared.collection.lock();
            (c.current_transition.clone(), c.transition_duration_ms)
        };
        let label = |n: &str| match n {
            "Cut" => "カット".to_string(),
            "Fade" => "フェード".to_string(),
            x => x.to_string(),
        };
        let custom: Vec<String> = self
            .engine
            .shared
            .collection
            .lock()
            .transitions
            .iter()
            .map(|t| t.name.clone())
            .collect();
        let before = (cur.clone(), dur);
        egui::ComboBox::from_id_salt("transition")
            .selected_text(label(&cur))
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut cur, "Fade".to_string(), "フェード");
                ui.selectable_value(&mut cur, "Cut".to_string(), "カット");
                for n in &custom {
                    if n != "Fade" && n != "Cut" {
                        ui.selectable_value(&mut cur, n.clone(), n);
                    }
                }
            });
        ui.horizontal(|ui| {
            ui.menu_button("＋", |ui| {
                for (id, l) in [
                    ("swipe_transition", "スワイプ"),
                    ("slide_transition", "スライド"),
                    ("fade_to_color_transition", "色へフェード"),
                    ("wipe_transition", "ルマワイプ"),
                    ("obs_stinger_transition", "スティンガー"),
                ] {
                    if ui.button(l).clicked() {
                        let mut name = l.to_string();
                        let mut k = 2;
                        while custom.contains(&name) {
                            name = format!("{l} {k}");
                            k += 1;
                        }
                        let n2 = name.clone();
                        self.with_coll(|c| {
                            c.transitions.push(obsr_core::collection::Transition {
                                id: id.into(),
                                name: n2,
                                settings: Default::default(),
                            })
                        });
                        cur = name;
                        ui.close();
                    }
                }
            });
            let builtin = cur == "Fade" || cur == "Cut";
            if ui
                .add_enabled(!builtin, egui::Button::new("－"))
                .on_hover_text("トランジションを削除")
                .clicked()
            {
                let n = cur.clone();
                self.with_coll(|c| c.transitions.retain(|t| t.name != n));
                cur = "Fade".into();
            }
            ui.add_enabled_ui(!builtin, |ui| {
                ui.menu_button("⚙", |ui| {
                    if ui.button("名前を変更").clicked() {
                        self.trans_rename = Some((cur.clone(), cur.clone()));
                        ui.close();
                    }
                    if ui.button("プロパティ").clicked() {
                        self.trans_props = Some(cur.clone());
                        ui.close();
                    }
                });
            });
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
        self.youtube_manage_button(ui, w);
        if ui
            .add_sized(
                [w, 26.0],
                egui::Button::new(if streaming {
                    "配信終了"
                } else {
                    "配信開始"
                }),
            )
            .clicked()
        {
            self.request_toggle(OutputKind::Streaming);
        }
        if ui
            .add_sized(
                [w, 26.0],
                egui::Button::new(if recording {
                    "録画終了"
                } else {
                    "録画開始"
                }),
            )
            .clicked()
        {
            self.request_toggle(OutputKind::Recording);
        }
        if recording {
            let paused = self.engine.shared.stats.lock().recording_paused;
            ui.horizontal(|ui| {
                if ui
                    .button(if paused {
                        "▶ 再開"
                    } else {
                        "⏸ 一時停止"
                    })
                    .clicked()
                {
                    self.engine.set_recording_paused(!paused);
                }
                if ui
                    .button("✂ 分割")
                    .on_hover_text("録画ファイルを分割")
                    .clicked()
                {
                    self.split_recording();
                }
            });
        }
        let replay = self.engine.is_active(OutputKind::ReplayBuffer);
        let replay_on = replay || self.engine.shared.profile.lock().replay_enabled;
        if replay_on { ui.horizontal(|ui| {
            if ui
                .add_sized(
                    [w - 40.0, 26.0],
                    egui::Button::new(if replay {
                        "リプレイバッファ停止"
                    } else {
                        "リプレイバッファ開始"
                    }),
                )
                .clicked()
            {
                self.toggle_output(OutputKind::ReplayBuffer);
            }
            if ui
                .add_enabled(replay, egui::Button::new("💾"))
                .on_hover_text("リプレイを保存")
                .clicked()
            {
                self.save_replay();
            }
        }); }
        // OBS order: virtual camera, studio mode, settings, exit
        let vc = self.engine.virtualcam_active();
        ui.horizontal(|ui| {
            if ui
                .add_sized([w - 30.0, 26.0], egui::Button::new(if vc { "仮想カメラ停止" } else { "仮想カメラ開始" }).selected(vc))
                .clicked()
            {
                self.toggle_vcam();
            }
            ui.menu_button("⚙", |ui| {
                ui.label("出力の種類");
                let (scenes, inputs): (Vec<String>, Vec<String>) = {
                    let c = self.engine.shared.collection.lock();
                    (
                        c.scenes.iter().map(|s| s.name.clone()).collect(),
                        c.sources
                            .iter()
                            .filter(|s| s.kind == SourceKind::Input)
                            .map(|s| s.name.clone())
                            .collect(),
                    )
                };
                let mut sel = obsr_win::engine::VCAM_SOURCE.lock();
                if ui.radio(sel.is_none(), "番組").clicked() {
                    *sel = None;
                }
                if ui.radio(sel.as_deref() == Some("\u{1}preview"), "プレビュー").clicked() {
                    *sel = Some("\u{1}preview".into());
                }
                ui.menu_button("シーン", |ui| {
                    for n in &scenes {
                        if ui.radio(sel.as_deref() == Some(n.as_str()), n).clicked() {
                            *sel = Some(n.clone());
                        }
                    }
                });
                ui.menu_button("ソース", |ui| {
                    for n in &inputs {
                        if ui.radio(sel.as_deref() == Some(n.as_str()), n).clicked() {
                            *sel = Some(n.clone());
                        }
                    }
                });
                // persist like OBS (collection "virtual-camera")
                let v = match sel.as_deref() {
                    None => serde_json::json!({"type2": 0}),
                    Some("\u{1}preview") => serde_json::json!({"type2": 1}),
                    Some(n) if scenes.iter().any(|s| s == n) => serde_json::json!({"type2": 2, "scene": n}),
                    Some(n) => serde_json::json!({"type2": 3, "source": n}),
                };
                self.engine.shared.collection.lock().extra.insert("virtual-camera".into(), v);
            });
        });
        let studio = self.studio();
        if ui
            .add_sized([w, 26.0], egui::Button::new("スタジオモード").selected(studio))
            .clicked()
        {
            self.set_studio(!studio);
        }
        if ui.add_sized([w, 26.0], egui::Button::new("設定")).clicked() {
            self.open_settings();
        }
        if ui.add_sized([w, 26.0], egui::Button::new("終了")).clicked() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    fn toggle_vcam(&mut self) {
        if self.engine.virtualcam_active() {
            self.engine.stop_virtualcam();
        } else {
            // first start: register the module (UAC), like OBS
            if !obsr_win::virtualcam::module_installed() {
                if let Err(e) = obsr_win::virtualcam::install_module() {
                    self.msg(format!("仮想カメラをインストールできません: {e}"));
                }
            }
            if let Err(e) = self.engine.start_virtualcam() {
                self.msg(format!("仮想カメラを開始できません: {e}"));
            }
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
            // OBSBasicStatusBar: (right to left) kb/s, CPU + fps, REC, LIVE, dropped frames, delay
            let now = std::time::Instant::now();
            let cpu_t = obsr_win::engine::process_cpu_time();
            let out = self.engine.output_stats(OutputKind::Streaming);
            let (bytes, dropped, total) = out.unwrap_or((0, 0, 0));
            match self.status_sample {
                Some((t, c, b)) if now.duration_since(t).as_secs_f64() >= 1.0 => {
                    let dt = now.duration_since(t).as_secs_f64();
                    let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1) as f64;
                    self.status_cpu = cpu_t.saturating_sub(c) as f64 / 1e7 / dt / cores * 100.0;
                    self.status_kbps = bytes.saturating_sub(b) as f64 * 8.0 / 1000.0 / dt;
                    self.status_sample = Some((now, cpu_t, bytes));
                }
                None => self.status_sample = Some((now, cpu_t, bytes)),
                _ => {}
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let streaming = out.is_some();
                let kbps = if streaming { self.status_kbps } else { 0.0 };
                ui.label(format!("{kbps:.0} kb/s"));
                // stream health square (green / yellow / red by dropped %)
                let dpct = if total > 0 { dropped as f64 * 100.0 / total as f64 } else { 0.0 };
                let col = if !streaming {
                    Color32::from_gray(90)
                } else if dpct > 5.0 {
                    Color32::from_rgb(220, 60, 60)
                } else if dpct > 0.5 {
                    Color32::from_rgb(220, 200, 60)
                } else {
                    Color32::from_rgb(70, 200, 90)
                };
                let (r, _) = ui.allocate_exact_size(EVec2::splat(10.0), Sense::hover());
                ui.painter().rect_filled(r, 2.0, col);
                ui.label(format!("CPU: {:.1}%, {:.2} fps", self.status_cpu, st.fps));
                ui.label(format!(
                    "REC: {}{}",
                    fmt_t(st.recording_since).unwrap_or_else(|| "00:00:00".into()),
                    if st.recording_paused { " (一時停止)" } else { "" }
                ));
                ui.label(format!(
                    "LIVE: {}",
                    fmt_t(st.streaming_since).unwrap_or_else(|| "00:00:00".into())
                ));
                if streaming {
                    ui.label(format!("ドロップフレーム {dropped} ({dpct:.1}%)"));
                }
                let delay = {
                    let p = self.engine.shared.profile.lock();
                    p.delay_enable.then_some(p.delay_sec)
                };
                if let (Some(d), true) = (delay, streaming) {
                    ui.label(format!("遅延 {d} 秒"));
                }
                if st.replay_since.is_some() {
                    ui.label("リプレイ ●");
                }
            });
        });
    }

    // ------------------------------------------------------------ dialogs

    fn dialogs(&mut self, ctx: &egui::Context) {
        // new scene
        if let Some(mut name) = self.new_scene.take() {
            let mut open = true;
            let mut done = false;
            egui::Window::new("シーンを追加")
                .collapsible(false)
                .open(&mut open)
                .show(ctx, |ui| {
                    ui.label("シーンの名前を入力してください");
                    let r = ui.text_edit_singleline(&mut name);
                    r.request_focus();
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
                    self.with_coll(|c| {
                        c.add_scene(&n);
                        c.current_scene = n.clone();
                    });
                    self.engine.transition_to(&n);
                }
            } else if open && !done {
                self.new_scene = Some(name);
            }
        }
        // rename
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
        self.name_prompt_window(ctx);
        self.projector_windows(ctx);
        self.source_projector_windows(ctx);
        self.multiview_window(ctx);
        self.wizard_window(ctx);
        self.websocket_window(ctx);
        self.tools_windows(ctx);
        self.scripts_window(ctx);
        self.stats_window(ctx);
        self.interact_window(ctx);
        self.docks_windows(ctx);
        self.transform_window(ctx);
        self.settings_window(ctx);
    }

    fn props_window(&mut self, ctx: &egui::Context) {
        let canvas = {
            let p = self.engine.shared.profile.lock();
            format!("{}x{}", p.base_width, p.base_height)
        };
        let Some(name) = self.props.clone() else {
            return;
        };
        let Some(src) = self.engine.shared.collection.lock().source(&name).cloned() else {
            self.props = None;
            return;
        };
        let mut s = src.settings.clone();
        // OBS: the dialog edits live and "キャンセル" restores the settings
        // the source had when the dialog opened
        if self.props_orig.as_ref().map(|o| &o.0) != Some(&name) {
            if let Some((old, _)) = self.props_orig.take() {
                self.release_source_view(&old);
            }
            self.props_orig = Some((name.clone(), src.settings.clone()));
        }
        let preview = if src.has_video() {
            self.source_view_tex(ctx, &name)
        } else {
            None
        };
        let mut open = true;
        let mut action = 0u8; // 1 ok, 2 cancel, 3 defaults
        egui::Window::new(format!("'{}' のプロパティ", name)).open(&mut open).default_width(420.0).show(ctx, |ui| {
            if let Some((t, sz)) = preview {
                let w = ui.available_width().min(560.0);
                let h = (w * sz.y / sz.x.max(1.0)).min(260.0);
                let w = h * sz.x / sz.y.max(1.0);
                ui.vertical_centered(|ui| {
                    ui.add(egui::Image::new((t, egui::vec2(w, h))));
                });
                ui.separator();
            }
            {
                {
                    egui::ScrollArea::vertical().max_height(480.0).show(ui, |ui| {
            match src.id.as_str() {
                "monitor_capture" => {
                    // duplicator_capture_properties: method, display, cursor, force SDR
                    let m = s.get("method").and_then(|v| v.as_i64()).unwrap_or(0);
                    let methods = [(0i64, "自動"), (2, "新方式 (WGC)"), (1, "旧方式 (DXGI)")];
                    egui::ComboBox::from_label("キャプチャ方法")
                        .selected_text(methods.iter().find(|x| x.0 == m).map(|x| x.1).unwrap_or("自動"))
                        .show_ui(ui, |ui| {
                            for (v, l) in methods {
                                if ui.selectable_label(m == v, l).clicked() {
                                    s.insert("method".into(), v.into());
                                }
                            }
                        });
                    let cur = s.get("monitor_id").and_then(|v| v.as_str()).unwrap_or("DUMMY").to_string();
                    let cur_label = self
                        .monitors
                        .iter()
                        .find(|m| m.device == cur)
                        .map(|m| format!("{}: {}x{}", m.device, m.width, m.height))
                        .unwrap_or_else(|| "[キャプチャするディスプレイを選択]".into());
                    egui::ComboBox::from_label("ディスプレイ").selected_text(cur_label).show_ui(ui, |ui| {
                        if ui.selectable_label(cur == "DUMMY", "[キャプチャするディスプレイを選択]").clicked() {
                            s.insert("monitor_id".into(), "DUMMY".into());
                        }
                        for (i, m) in self.monitors.iter().enumerate() {
                            let l = format!("{}: {}x{}{}", m.device, m.width, m.height, if m.primary { " (プライマリモニター)" } else { "" });
                            if ui.selectable_label(m.device == cur, l).clicked() {
                                s.insert("monitor_id".into(), m.device.clone().into());
                                s.insert("monitor".into(), (i as i64).into());
                            }
                        }
                    });
                    let mut cursor = s.get("capture_cursor").and_then(|v| v.as_bool()).unwrap_or(true);
                    if ui.checkbox(&mut cursor, "カーソルをキャプチャする").changed() {
                        s.insert("capture_cursor".into(), cursor.into());
                    }
                    // update_settings_visibility: force SDR only for WGC
                    if m == 2 {
                        let mut v = s.get("force_sdr").and_then(|v| v.as_bool()).unwrap_or(false);
                        if ui.checkbox(&mut v, "SDRを強制する").changed() {
                            s.insert("force_sdr".into(), v.into());
                        }
                    }
                }
                "window_capture" | "game_capture" | "wasapi_process_output_capture" => {
                    let game = src.id == "game_capture";
                    let mut capture_window = true;
                    if game {
                        let modes = [("any_fullscreen", "フルスクリーンアプリケーションをキャプチャ"), ("window", "特定のウィンドウをキャプチャ"), ("hotkey", "ホットキーで前面のウィンドウをキャプチャ")];
                        let m = s.get("capture_mode").and_then(|v| v.as_str()).unwrap_or("any_fullscreen").to_string();
                        egui::ComboBox::from_label("モード")
                            .selected_text(modes.iter().find(|x| x.0 == m).map(|x| x.1).unwrap_or(modes[0].1))
                            .show_ui(ui, |ui| {
                                for (v, l) in modes {
                                    if ui.selectable_label(m == v, l).clicked() {
                                        s.insert("capture_mode".into(), v.into());
                                    }
                                }
                            });
                        // mode_callback: window / priority only for "window"
                        capture_window = s.get("capture_mode").and_then(|v| v.as_str()).unwrap_or("any_fullscreen") == "window";
                    }
                    let wmethod = s.get("method").and_then(|v| v.as_i64()).unwrap_or(0);
                    if capture_window {
                        let cur = s.get("window").and_then(|v| v.as_str()).unwrap_or("").to_string();
                        let cur_label = self
                            .windows
                            .iter()
                            .find(|w| w.obs_id() == cur)
                            .map(|w| format!("[{}]: {}", w.exe, w.title))
                            .or_else(|| cur.split(':').next().map(|t| t.replace("#3A", ":")).filter(|t| !t.is_empty()))
                            .unwrap_or_else(|| "[キャプチャするウィンドウを選択]".into());
                        egui::ComboBox::from_label("ウィンドウ").selected_text(cur_label).width(300.0).show_ui(ui, |ui| {
                            for w in &self.windows {
                                let id = w.obs_id();
                                if ui.selectable_label(id == cur, format!("[{}]: {}", w.exe, w.title)).clicked() {
                                    s.insert("window".into(), id.into());
                                }
                            }
                        });
                        if ui.button("ウィンドウ一覧を更新").clicked() {
                            self.windows = capture::windows();
                        }
                    }
                    if src.id == "window_capture" {
                        // METHOD_AUTO 0 / BITBLT 1 / WGC 2, listed auto, WGC, BitBlt
                        let methods = [(0i64, "自動"), (2, "新方式 (WGC)"), (1, "旧方式 (BitBlt)")];
                        egui::ComboBox::from_label("キャプチャ方法")
                            .selected_text(methods.iter().find(|x| x.0 == wmethod).map(|x| x.1).unwrap_or("自動"))
                            .show_ui(ui, |ui| {
                                for (v, l) in methods {
                                    if ui.selectable_label(wmethod == v, l).clicked() {
                                        s.insert("method".into(), v.into());
                                    }
                                }
                            });
                    }
                    if src.id != "wasapi_process_output_capture" && capture_window {
                        let pr = [
                            (1, "ウィンドウのタイトルに一致する必要があります"),
                            (0, "タイトルに一致、そうでなければ同じ種類のウィンドウを見つける"),
                            (2, "タイトルに一致、そうでなければ同じ実行可能ファイルのウィンドウを見つける"),
                        ];
                        let cur = s.get("priority").and_then(|v| v.as_i64()).unwrap_or(2);
                        egui::ComboBox::from_label("ウィンドウの一致優先順位")
                            .selected_text(pr.iter().find(|x| x.0 == cur).map(|x| x.1).unwrap_or(pr[2].1))
                            .show_ui(ui, |ui| {
                                for (v, l) in pr {
                                    if ui.selectable_label(cur == v, l).clicked() {
                                        s.insert("priority".into(), v.into());
                                    }
                                }
                            });
                    }
                    let check = |ui: &mut egui::Ui, s: &mut serde_json::Map<String, serde_json::Value>, k: &str, l: &str, d: bool| {
                        let mut v = s.get(k).and_then(|v| v.as_bool()).unwrap_or(d);
                        if ui.checkbox(&mut v, l).changed() {
                            s.insert(k.into(), v.into());
                        }
                    };
                    if game {
                        // game_capture_properties order
                        check(ui, &mut s, "sli_compatibility", "SLI/Crossfire キャプチャモード (遅い)", false);
                        check(ui, &mut s, "allow_transparency", "透過を許可", false);
                        check(ui, &mut s, "premultiplied_alpha", "乗算済みアルファ", false);
                        check(ui, &mut s, "limit_framerate", "キャプチャのフレームレートを制限する", false);
                        check(ui, &mut s, "capture_cursor", "カーソルをキャプチャする", true);
                        check(ui, &mut s, "anti_cheat_hook", "アンチチート互換性フックを使用する", true);
                        check(ui, &mut s, "capture_overlays", "サードパーティ製のオーバーレイ (Steamなど) をキャプチャする", false);
                        let rates = [(0i64, "低速"), (1, "通常 (推奨)"), (2, "高速"), (3, "最速")];
                        let hr = s.get("hook_rate").and_then(|v| v.as_i64()).unwrap_or(1);
                        egui::ComboBox::from_label("フック速度")
                            .selected_text(rates.iter().find(|x| x.0 == hr).map(|x| x.1).unwrap_or(rates[1].1))
                            .show_ui(ui, |ui| {
                                for (v, l) in rates {
                                    if ui.selectable_label(hr == v, l).clicked() {
                                        s.insert("hook_rate".into(), v.into());
                                    }
                                }
                            });
                        let sp = s.get("rgb10a2_space").and_then(|v| v.as_str()).unwrap_or("srgb").to_string();
                        egui::ComboBox::from_label("RGB10A2 色空間")
                            .selected_text(if sp == "2100pq" { "Rec. 2100 (PQ)" } else { "sRGB" })
                            .show_ui(ui, |ui| {
                                for (v, l) in [("srgb", "sRGB"), ("2100pq", "Rec. 2100 (PQ)")] {
                                    if ui.selectable_label(sp == v, l).clicked() {
                                        s.insert("rgb10a2_space".into(), v.into());
                                    }
                                }
                            });
                    } else if src.id == "window_capture" {
                        // update_settings_visibility uses the chosen method:
                        // automatic is BitBlt unless the window class is a WGC one
                        let cls = s.get("window").and_then(|v| v.as_str()).unwrap_or("").split(':').nth(1).unwrap_or("").to_string();
                        let wmethod = if wmethod == 0 { if obsr_win::capture::wgc_class(&cls) { 2 } else { 1 } } else { wmethod };
                        if wmethod == 1 || wmethod == 2 {
                            check(ui, &mut s, "cursor", "カーソルをキャプチャする", true);
                        }
                        if wmethod == 1 {
                            check(ui, &mut s, "compatibility", "マルチアダプターの互換性", false);
                        }
                        if wmethod == 2 {
                            check(ui, &mut s, "client_area", "クライアント領域", true);
                            check(ui, &mut s, "force_sdr", "SDRを強制する", false);
                        }
                    }
                }
                "wasapi_input_capture" | "wasapi_output_capture" => {
                    let devs = if src.id == "wasapi_input_capture" { &self.in_devices } else { &self.out_devices };
                    let cur = s.get("device_id").and_then(|v| v.as_str()).unwrap_or("default").to_string();
                    let cur_label = if cur == "default" { "既定".to_string() } else { devs.iter().find(|d| d.id == cur).map(|d| d.name.clone()).unwrap_or(cur.clone()) };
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
                    // win-wasapi: input default off, output default on
                    let d = src.id == "wasapi_output_capture";
                    let mut t = s.get("use_device_timing").and_then(|v| v.as_bool()).unwrap_or(d);
                    if ui.checkbox(&mut t, "デバイスのタイムスタンプを使用する").changed() {
                        s.insert("use_device_timing".into(), t.into());
                    }
                }
                id if id.starts_with("color_source") => {
                    let cd = obsr_core::source::color_source_defaults(id);
                    let v = s.get("color").and_then(|v| v.as_i64()).unwrap_or(cd.0 as i64) as u32;
                    let mut c = Color32::from_rgba_unmultiplied((v & 0xff) as u8, (v >> 8 & 0xff) as u8, (v >> 16 & 0xff) as u8, (v >> 24) as u8);
                    ui.horizontal(|ui| {
                        ui.label("色");
                        if ui.color_edit_button_srgba(&mut c).changed() {
                            let [r, g, b, a] = c.to_srgba_unmultiplied();
                            let packed = (a as u32) << 24 | (b as u32) << 16 | (g as u32) << 8 | r as u32;
                            s.insert("color".into(), (packed as i64).into());
                        }
                    });
                    for key in ["width", "height"] {
                        let mut v = s.get(key).and_then(|v| v.as_i64()).unwrap_or(if key == "width" { cd.1 } else { cd.2 } as i64);
                        ui.horizontal(|ui| {
                            ui.label(if key == "width" { "幅" } else { "高さ" });
                            if ui.add(egui::DragValue::new(&mut v).range(1..=4096)).changed() {
                                s.insert(key.into(), v.into());
                            }
                        });
                    }
                }
                id if id.starts_with("text_gdiplus") || id.starts_with("text_ft2") => {
                    text_props(ui, id, &mut s);
                }
                "dshow_input" => {
                    let s = &mut s;
                    let gb = |s: &serde_json::Map<String, serde_json::Value>, k: &str, d: bool| s.get(k).and_then(|v| v.as_bool()).unwrap_or(d);
                    let gi = |s: &serde_json::Map<String, serde_json::Value>, k: &str, d: i64| s.get(k).and_then(|v| v.as_i64()).unwrap_or(d);
                    let gs = |s: &serde_json::Map<String, serde_json::Value>, k: &str, d: &str| s.get(k).and_then(|v| v.as_str()).unwrap_or(d).to_string();
                    let combo = |ui: &mut egui::Ui, s: &mut serde_json::Map<String, serde_json::Value>, key: &str, label: &str, items: &[(serde_json::Value, String)], def: serde_json::Value| {
                        let cur = s.get(key).cloned().unwrap_or(def);
                        let shown = items.iter().find(|(v, _)| *v == cur).map(|(_, l)| l.clone()).unwrap_or_default();
                        egui::ComboBox::from_label(label).selected_text(shown).width(260.0).show_ui(ui, |ui| {
                            for (v, l) in items {
                                if ui.selectable_label(*v == cur, l).clicked() {
                                    s.insert(key.into(), v.clone());
                                }
                            }
                        });
                    };
                    let pick_dev = |ui: &mut egui::Ui, s: &mut serde_json::Map<String, serde_json::Value>, key: &str, label: &str, list: &Vec<String>| {
                        let cur = s.get(key).and_then(|v| v.as_str()).unwrap_or("").to_string();
                        let shown = cur.split(':').next().unwrap_or("").to_string();
                        egui::ComboBox::from_label(label).selected_text(if shown.is_empty() { "（なし）".to_string() } else { shown.clone() }).width(300.0).show_ui(ui, |ui| {
                            if key == "audio_device_id" && ui.selectable_label(shown.is_empty(), "（なし）").clicked() {
                                s.insert(key.into(), "".into());
                            }
                            for d in list {
                                let name = d.split(':').next().unwrap_or(d);
                                if ui.selectable_label(name == shown, name).clicked() {
                                    // OBS format "name:path"
                                    let id = if d.contains(':') { d.clone() } else { format!("{d}:") };
                                    s.insert(key.into(), id.into());
                                }
                            }
                        });
                    };
                    pick_dev(ui, s, "video_device_id", "デバイス", &self.dshow.0);
                    let dev = gs(s, "video_device_id", "");
                    // win-dshow: activate / deactivate, video config, crossbar config
                    let active = gb(s, "active", true);
                    if ui.button(if active { "無効化" } else { "有効化" }).clicked() {
                        s.insert("active".into(), (!active).into());
                    }
                    if ui.add_enabled(!dev.is_empty(), egui::Button::new("ビデオの設定")).clicked() {
                        obsr_win::mf_capture::configure_dialog(&dev);
                    }
                    let _ = ui.add_enabled(false, egui::Button::new("クロスバーの設定"));
                    let mut deact = gb(s, "deactivate_when_not_showing", false);
                    if ui.checkbox(&mut deact, "表示されていないときは無効にする").changed() {
                        s.insert("deactivate_when_not_showing".into(), deact.into());
                    }
                    combo(ui, s, "res_type", "解像度/FPS タイプ", &[(0.into(), "デバイスの既定値".into()), (1.into(), "カスタム".into())], 0.into());
                    if gi(s, "res_type", 0) == 1 {
                        if !dev.is_empty() && !self.dshow_modes.contains_key(&dev) {
                            self.dshow_modes.insert(dev.clone(), obsr_win::mf_capture::device_modes(&dev));
                        }
                        let modes = self.dshow_modes.get(&dev).cloned().unwrap_or_default();
                        let mut sizes: Vec<(u32, u32)> = modes.iter().map(|m| (m.width, m.height)).collect();
                        sizes.sort_by(|a, b| (b.0 * b.1).cmp(&(a.0 * a.1)));
                        sizes.dedup();
                        let mut r = gs(s, "resolution", "1920x1080");
                        ui.horizontal(|ui| {
                            ui.label("解像度");
                            if ui.add(egui::TextEdit::singleline(&mut r).desired_width(110.0)).changed() {
                                s.insert("resolution".into(), r.clone().into());
                            }
                            egui::ComboBox::from_id_salt("dshow_res").selected_text("▼").width(120.0).show_ui(ui, |ui| {
                                for (w, h) in &sizes {
                                    let t = format!("{w}x{h}");
                                    if ui.selectable_label(t == r, &t).clicked() {
                                        s.insert("resolution".into(), t.into());
                                    }
                                }
                            });
                        });
                        let size = r.split_once('x').and_then(|(w, h)| Some((w.trim().parse::<u32>().ok()?, h.trim().parse::<u32>().ok()?)));
                        let mut fps: Vec<(serde_json::Value, String)> = vec![(serde_json::json!(-1), "出力FPSに合わせる".into()), (serde_json::json!(0), "最高FPS".into())];
                        let mut ivs: Vec<i64> = modes.iter().filter(|m| Some((m.width, m.height)) == size && m.interval_100ns > 0).map(|m| m.interval_100ns).collect();
                        ivs.sort();
                        ivs.dedup();
                        for iv in ivs {
                            fps.push((serde_json::json!(iv), format!("{:.2}", 10_000_000.0 / iv as f64)));
                        }
                        combo(ui, s, "frame_interval", "FPS", &fps, serde_json::json!(-1));
                        let mut fmts: Vec<(serde_json::Value, String)> = vec![(serde_json::json!(0), "任意".into())];
                        for (f, l) in obsr_win::mf_capture::VIDEO_FORMATS {
                            if *f != 0 && modes.iter().any(|m| m.format == *f && (size.is_none() || Some((m.width, m.height)) == size)) {
                                fmts.push((serde_json::json!(f), l.to_string()));
                            }
                        }
                        combo(ui, s, "video_format", "映像フォーマット", &fmts, serde_json::json!(0));
                    }
                    combo(ui, s, "color_space", "色空間", &[("default".into(), "既定".into()), ("709".into(), "Rec. 709".into()), ("601".into(), "Rec. 601".into()), ("2100PQ".into(), "Rec. 2100 (PQ)".into()), ("2100HLG".into(), "Rec. 2100 (HLG)".into())], "default".into());
                    combo(ui, s, "color_range", "色範囲", &[("default".into(), "既定".into()), ("partial".into(), "リミテッド".into()), ("full".into(), "フル".into())], "default".into());
                    combo(ui, s, "buffering", "バッファリング", &[(0.into(), "自動検出".into()), (1.into(), "有効".into()), (2.into(), "無効".into())], 0.into());
                    ui.label("ⓘ").on_hover_text("有効の場合、最も正確で滑らかな再生を可能にするために映像/音声のデータをバッファしますが、遅延は増加します。\nビデオキャプチャカードでバッファリングを使用する場合は、最良の結果を得るためにカードとプログラムに同じフレームレートを設定することを推奨します。\n\n無効の場合、再生の遅延は最小になりますが、フレーム再生の精度が落ちます。\nこれは顔カメラや、コンソールで再生してプログラムのプレビューウィンドウを使用したい場合に最適です。\n\n自動検出 (既定) ではデバイスに遅延がある場合は有効にし、遅延がない場合は無効にします。");
                    let mut flip = gb(s, "flip_vertically", false);
                    if ui.checkbox(&mut flip, "垂直方向に反転").changed() {
                        s.insert("flip_vertically".into(), flip.into());
                    }
                    let mut rot = gb(s, "autorotation", true);
                    if ui.checkbox(&mut rot, "カメラから回転データを適用する (ある場合)").changed() {
                        s.insert("autorotation".into(), rot.into());
                    }
                    let mut hw = gb(s, "hw_decode", false);
                    if ui.checkbox(&mut hw, "利用可能な場合はハードウェアデコードを使用する").changed() {
                        s.insert("hw_decode".into(), hw.into());
                    }
                    ui.separator();
                    combo(ui, s, "audio_output_mode", "音声出力モード", &[(0.into(), "音声のみをキャプチャ".into()), (1.into(), "デスクトップ音声出力 (DirectSound)".into()), (2.into(), "デスクトップ音声出力 (WaveOut)".into())], 0.into());
                    let mut custom_audio = gb(s, "use_custom_audio_device", false);
                    if ui.checkbox(&mut custom_audio, "カスタム音声デバイスを使用する").changed() {
                        s.insert("use_custom_audio_device".into(), custom_audio.into());
                    }
                    if custom_audio {
                        pick_dev(ui, s, "audio_device_id", "音声デバイス", &self.dshow.1);
                    }
                }
                "vlc_source" => {
                    for (k, l, d) in [("loop", "プレイリストをループ再生", true), ("shuffle", "プレイリストをシャッフルする", false)] {
                        let mut v = s.get(k).and_then(|v| v.as_bool()).unwrap_or(d);
                        if ui.checkbox(&mut v, l).changed() {
                            s.insert(k.into(), v.into());
                        }
                    }
                    let bh = s.get("playback_behavior").and_then(|v| v.as_str()).unwrap_or("stop_restart").to_string();
                    let bhs = [
                        ("stop_restart", "表示されていないときは停止し、表示時に再開する"),
                        ("pause_unpause", "表示されていないときに一時停止、表示時に一時停止を解除する"),
                        ("always_play", "表示されていないときにも常に再生する"),
                    ];
                    egui::ComboBox::from_label("表示の動作")
                        .selected_text(bhs.iter().find(|x| x.0 == bh).map(|x| x.1).unwrap_or(bhs[0].1))
                        .show_ui(ui, |ui| {
                            for (v, l) in bhs {
                                if ui.selectable_label(bh == v, l).clicked() {
                                    s.insert("playback_behavior".into(), v.into());
                                }
                            }
                        });
                    ui.label("プレイリスト");
                    let mut pl: Vec<serde_json::Value> =
                        s.get("playlist").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                    let before = pl.clone();
                    let mut rm = None;
                    let mut mv: Option<(usize, usize)> = None;
                    let n = pl.len();
                    for (i, e) in pl.iter().enumerate() {
                        let v = e.get("value").and_then(|v| v.as_str()).unwrap_or("");
                        ui.horizontal(|ui| {
                            ui.label(v);
                            if ui.small_button("－").clicked() {
                                rm = Some(i);
                            }
                            if i > 0 && ui.small_button("▲").clicked() {
                                mv = Some((i, i - 1));
                            }
                            if i + 1 < n && ui.small_button("▼").clicked() {
                                mv = Some((i, i + 1));
                            }
                        });
                    }
                    if let Some(i) = rm {
                        pl.remove(i);
                    }
                    if let Some((a, b)) = mv {
                        pl.swap(a, b);
                    }
                    ui.horizontal(|ui| {
                        if ui.button("ファイルを追加").clicked() {
                            if let Some(fs) = rfd::FileDialog::new()
                                .add_filter("メディア", &["mp4", "ts", "mov", "flv", "mkv", "avi", "webm", "wmv", "mpg", "mp3", "aac", "ogg", "wav", "flac", "m4a"])
                                .pick_files()
                            {
                                for f in fs {
                                    pl.push(serde_json::json!({"value": f.display().to_string(), "hidden": false, "selected": false}));
                                }
                            }
                        }
                        if ui.button("ディレクトリを追加").clicked() {
                            if let Some(d) = rfd::FileDialog::new().pick_folder() {
                                pl.push(serde_json::json!({"value": d.display().to_string(), "hidden": false, "selected": false}));
                            }
                        }
                    });
                    if pl != before {
                        s.insert("playlist".into(), serde_json::Value::Array(pl));
                    }
                    for (k, l, r, d, suf) in [
                        ("network_caching", "ネットワークキャッシュ", 100..=60000, 400i64, " ms"),
                        ("track", "音声トラック", 1..=10, 1, ""),
                    ] {
                        let mut v = s.get(k).and_then(|v| v.as_i64()).unwrap_or(d);
                        ui.horizontal(|ui| {
                            ui.label(l);
                            if ui.add(egui::DragValue::new(&mut v).range(r).suffix(suf)).changed() {
                                s.insert(k.into(), v.into());
                            }
                        });
                    }
                    let mut se = s.get("subtitle_enable").and_then(|v| v.as_bool()).unwrap_or(false);
                    if ui.checkbox(&mut se, "字幕を有効にする").changed() {
                        s.insert("subtitle_enable".into(), se.into());
                    }
                    let mut st = s.get("subtitle").and_then(|v| v.as_i64()).unwrap_or(1);
                    ui.horizontal(|ui| {
                        ui.label("字幕トラック");
                        if ui.add(egui::DragValue::new(&mut st).range(1..=1000)).changed() {
                            s.insert("subtitle".into(), st.into());
                        }
                    });
                }
                "ffmpeg_source" => {
                    // ffmpeg_source_getproperties order / is_local_file_modified
                    let b = |s: &serde_json::Map<String, serde_json::Value>, k: &str, d: bool| s.get(k).and_then(|v| v.as_bool()).unwrap_or(d);
                    let check = |ui: &mut egui::Ui, s: &mut serde_json::Map<String, serde_json::Value>, k: &str, l: &str, d: bool| {
                        let mut v = s.get(k).and_then(|v| v.as_bool()).unwrap_or(d);
                        let r = ui.checkbox(&mut v, l);
                        if r.changed() {
                            s.insert(k.into(), v.into());
                        }
                        r
                    };
                    let slider = |ui: &mut egui::Ui, s: &mut serde_json::Map<String, serde_json::Value>, k: &str, l: &str, r: std::ops::RangeInclusive<i64>, d: i64, suf: &str| {
                        let mut v = s.get(k).and_then(|v| v.as_i64()).unwrap_or(d);
                        ui.horizontal(|ui| {
                            ui.label(l);
                            if ui.add(egui::Slider::new(&mut v, r).suffix(suf)).changed() {
                                s.insert(k.into(), v.into());
                            }
                        });
                    };
                    let text = |ui: &mut egui::Ui, s: &mut serde_json::Map<String, serde_json::Value>, k: &str, l: &str| {
                        let mut u = s.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
                        ui.horizontal(|ui| {
                            ui.label(l);
                            let r = ui.text_edit_singleline(&mut u);
                            if r.changed() {
                                s.insert(k.into(), u.into());
                            }
                            r
                        })
                        .inner
                    };
                    check(ui, &mut s, "is_local_file", "ローカルファイル", true);
                    let local = b(&s, "is_local_file", true);
                    if local {
                        let cur = s.get("local_file").and_then(|v| v.as_str()).unwrap_or("").to_string();
                        ui.horizontal(|ui| {
                            ui.label("ローカルファイル");
                            ui.label(if cur.is_empty() { "（未選択）" } else { &cur });
                            if ui.button("参照").clicked() {
                                let media = ["mp4", "m4v", "ts", "mov", "mxf", "flv", "mkv", "avi", "gif", "webm", "mp3", "aac", "ogg", "wav", "opus", "flac", "m4a"];
                                let video = ["mp4", "m4v", "ts", "mov", "mxf", "flv", "mkv", "avi", "gif", "webm"];
                                let audio = ["mp3", "aac", "ogg", "wav", "opus", "flac", "m4a"];
                                if let Some(f) = rfd::FileDialog::new()
                                    .add_filter("すべてのメディアファイル", &media)
                                    .add_filter("ビデオファイル", &video)
                                    .add_filter("オーディオファイル", &audio)
                                    .add_filter("すべてのファイル", &["*"])
                                    .pick_file()
                                {
                                    s.insert("local_file".into(), f.display().to_string().into());
                                }
                            }
                        });
                        check(ui, &mut s, "looping", "ループ (繰り返し)", false);
                    }
                    check(ui, &mut s, "restart_on_activate", "ソースがアクティブになったときに再生を再開する", true);
                    if !local {
                        slider(ui, &mut s, "buffering_mb", "ネットワークバッファリング", 0..=16, 2, " MB");
                        text(ui, &mut s, "input", "入力");
                        text(ui, &mut s, "input_format", "入力フォーマット");
                        slider(ui, &mut s, "reconnect_delay_sec", "再接続の遅延", 1..=60, 10, " S");
                    }
                    check(ui, &mut s, "hw_decode", "利用可能な場合はハードウェアデコードを使用する", false);
                    check(ui, &mut s, "clear_on_media_end", "再生終了時に何も表示しない", true);
                    check(ui, &mut s, "close_when_inactive", "非アクティブ時にファイルを閉じる", false).on_hover_text(
                        "ソースが配信または録画に表示されていないときにファイルを閉じます。\nこれによりソースが非アクティブのときにファイルを変更することができますが、\nソースが再度アクティブになる際に開始の遅延が発生することがあります。",
                    );
                    if local {
                        slider(ui, &mut s, "speed_percent", "速度", 1..=200, 100, "%");
                    }
                    let cr = s.get("color_range").and_then(|v| v.as_i64()).unwrap_or(0);
                    let crs = [(0i64, "自動"), (1, "リミテッド"), (2, "フル")];
                    egui::ComboBox::from_label("YUV色範囲")
                        .selected_text(crs.iter().find(|x| x.0 == cr).map(|x| x.1).unwrap_or("自動"))
                        .show_ui(ui, |ui| {
                            for (v, l) in crs {
                                if ui.selectable_label(cr == v, l).clicked() {
                                    s.insert("color_range".into(), v.into());
                                }
                            }
                        });
                    check(ui, &mut s, "linear_alpha", "アルファ値を線形空間に適用する", false);
                    if !local {
                        check(ui, &mut s, "seekable", "シーク可能", false);
                    }
                    text(ui, &mut s, "ffmpeg_options", "FFmpegオプション").on_hover_text(
                        "FFmpegのオプションを設定することができます。オプション=値 形式のオプションのみ受け入れます。\nスペースで区切ることで複数のオプションを設定することができます。\n例: rtsp_transport=tcp rtsp_flags=prefer_tcp",
                    );
                }
                "image_source" => {
                    let cur = s.get("file").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    ui.horizontal(|ui| {
                        ui.label("画像ファイル");
                        ui.label(if cur.is_empty() { "（未選択）" } else { &cur });
                        if ui.button("参照").clicked() {
                            if let Some(f) = rfd::FileDialog::new()
                                .add_filter("画像", &["bmp", "tga", "png", "jpeg", "jpg", "jxr", "gif", "psd", "webp"])
                                .pick_file()
                            {
                                s.insert("file".into(), f.display().to_string().into());
                            }
                        }
                    });
                    // image_source_properties: unload, linear_alpha
                    for (k, l) in [("unload", "表示されていないときに画像を読み込まない"), ("linear_alpha", "アルファ値を線形空間に適用する")] {
                        let mut v = s.get(k).and_then(|v| v.as_bool()).unwrap_or(false);
                        if ui.checkbox(&mut v, l).changed() {
                            s.insert(k.into(), v.into());
                        }
                    }
                }
                id if id.starts_with("slideshow") => {
                    // ss_properties (obs-slideshow-mk2.c), same order
                    let combo = |ui: &mut egui::Ui, s: &mut serde_json::Map<String, serde_json::Value>, key: &str, label: &str, def: &str, opts: &[(&str, &str)]| {
                        let cur = s.get(key).and_then(|v| v.as_str()).unwrap_or(def).to_string();
                        ui.horizontal(|ui| {
                            ui.label(label);
                            egui::ComboBox::from_id_salt(("ss", key))
                                .selected_text(opts.iter().find(|o| o.0.eq_ignore_ascii_case(&cur)).map(|o| o.1).unwrap_or(&cur))
                                .show_ui(ui, |ui| {
                                    for (id, l) in opts {
                                        if ui.selectable_label(cur.eq_ignore_ascii_case(id), *l).clicked() {
                                            s.insert(key.into(), (*id).into());
                                        }
                                    }
                                });
                        });
                    };
                    combo(ui, &mut s, "playback_behavior", "表示の動作", "always_play", &[
                        ("always_play", "表示されていないときにも常に再生する"),
                        ("stop_restart", "表示されていないときは停止し、表示時に再開する"),
                        ("pause_unpause", "表示されていないときに一時停止、表示時に一時停止を解除する"),
                    ]);
                    combo(ui, &mut s, "slide_mode", "スライドモード", "mode_auto", &[
                        ("mode_auto", "自動"),
                        ("mode_manual", "手動 (ホットキーを使用してスライドショーを制御する)"),
                    ]);
                    combo(ui, &mut s, "transition", "トランジション", "fade", &[
                        ("cut", "カット"),
                        ("fade", "フェード"),
                        ("swipe", "スワイプ"),
                        ("slide", "スライド"),
                    ]);
                    let mut slide = s.get("slide_time").and_then(|v| v.as_i64()).unwrap_or(2000);
                    ui.horizontal(|ui| {
                        ui.label("スライド時間間隔");
                        if ui.add(egui::DragValue::new(&mut slide).range(50..=3_600_000).speed(50).suffix(" ms")).changed() {
                            s.insert("slide_time".into(), slide.into());
                        }
                    });
                    let mut sp = s.get("transition_speed").and_then(|v| v.as_i64()).unwrap_or(700);
                    ui.horizontal(|ui| {
                        ui.label("画面切替速度");
                        if ui.add(egui::DragValue::new(&mut sp).range(0..=3_600_000).speed(50).suffix(" ms")).changed() {
                            s.insert("transition_speed".into(), sp.into());
                        }
                    });
                    // old "loop" / "randomize" migrate to playback_mode (ss_update)
                    if !s.contains_key("playback_mode") {
                        let m = if s.get("randomize").and_then(|v| v.as_bool()) == Some(true) {
                            Some("random")
                        } else {
                            s.get("loop").and_then(|v| v.as_bool()).map(|l| if l { "loop" } else { "once" })
                        };
                        if let Some(m) = m {
                            s.insert("playback_mode".into(), m.into());
                        }
                    }
                    combo(ui, &mut s, "playback_mode", "再生モード", "loop", &[
                        ("once", "1度だけ"),
                        ("loop", "ループ (繰り返し)"),
                        ("random", "ランダム"),
                    ]);
                    let mut hide = s.get("hide").and_then(|v| v.as_bool()).unwrap_or(false);
                    if ui.checkbox(&mut hide, "スライドショーが終わったら非表示にする").changed() {
                        s.insert("hide".into(), hide.into());
                    }
                    let mut size = s.get("use_custom_size").and_then(|v| v.as_str()).unwrap_or("1920x1080").to_string();
                    ui.horizontal(|ui| {
                        ui.label("バウンディングサイズ/アスペクト比");
                        let r = ui.add(egui::TextEdit::singleline(&mut size).desired_width(120.0));
                        egui::ComboBox::from_id_salt("ss_size").selected_text("▾").show_ui(ui, |ui| {
                            // ss_properties lists the canvas size only
                            for o in [canvas.clone()] {
                                if ui.selectable_label(size == o, &o).clicked() {
                                    s.insert("use_custom_size".into(), o.into());
                                }
                            }
                        });
                        if r.changed() {
                            s.insert("use_custom_size".into(), size.clone().into());
                        }
                    });
                    let mut files: Vec<serde_json::Value> = s.get("files").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                    let before = files.clone();
                    ui.label("画像ファイル");
                    let mut remove = None;
                    for (i, f) in files.iter().enumerate() {
                        ui.horizontal(|ui| {
                            ui.label(f.get("value").and_then(|v| v.as_str()).unwrap_or(""));
                            if ui.small_button("🗑").clicked() {
                                remove = Some(i);
                            }
                        });
                    }
                    if let Some(i) = remove {
                        files.remove(i);
                    }
                    ui.horizontal(|ui| {
                        if ui.button("ファイルを追加").clicked() {
                            for f in rfd::FileDialog::new().pick_files().unwrap_or_default() {
                                files.push(serde_json::json!({"value": f.display().to_string(), "hidden": false, "selected": false}));
                            }
                        }
                        if ui.button("ディレクトリの追加").clicked() {
                            if let Some(f) = rfd::FileDialog::new().pick_folder() {
                                files.push(serde_json::json!({"value": f.display().to_string(), "hidden": false, "selected": false}));
                            }
                        }
                    });
                    if files != before {
                        s.insert("files".into(), files.into());
                    }
                }
                "browser_source" => {
                    // browser_source_get_properties (obs-browser), same order and labels
                    let gb = |s: &serde_json::Map<String, serde_json::Value>, k: &str, d: bool| s.get(k).and_then(|v| v.as_bool()).unwrap_or(d);
                    let mut local = gb(&s, "is_local_file", false);
                    if ui.checkbox(&mut local, "ローカルファイル").changed() {
                        s.insert("is_local_file".into(), local.into());
                    }
                    if local {
                        let mut f = s.get("local_file").and_then(|v| v.as_str()).unwrap_or("").to_string();
                        ui.horizontal(|ui| {
                            ui.label("ローカルファイル");
                            if ui.text_edit_singleline(&mut f).changed() {
                                s.insert("local_file".into(), f.clone().into());
                            }
                            if ui.button("参照").clicked() {
                                if let Some(p) = rfd::FileDialog::new().pick_file() {
                                    s.insert("local_file".into(), p.display().to_string().into());
                                }
                            }
                        });
                    } else {
                        let mut u = s.get("url").and_then(|v| v.as_str()).unwrap_or("https://obsproject.com/browser-source").to_string();
                        ui.horizontal(|ui| {
                            ui.label("URL");
                            if ui.add(egui::TextEdit::singleline(&mut u).desired_width(360.0)).changed() {
                                s.insert("url".into(), u.clone().into());
                            }
                        });
                    }
                    for (k, l, d) in [("width", "幅", 800i64), ("height", "高さ", 600)] {
                        let mut v = s.get(k).and_then(|v| v.as_i64()).unwrap_or(d);
                        ui.horizontal(|ui| {
                            ui.label(l);
                            if ui.add(egui::DragValue::new(&mut v).range(1..=8192)).changed() {
                                s.insert(k.into(), v.into());
                            }
                        });
                    }
                    let mut ra = gb(&s, "reroute_audio", false);
                    if ui.checkbox(&mut ra, "OBSで音声を制御する").changed() {
                        s.insert("reroute_audio".into(), ra.into());
                    }
                    // shared texture builds default fps_custom off; fps only when on
                    let mut custom = gb(&s, "fps_custom", false);
                    if ui.checkbox(&mut custom, "カスタムフレームレートを使用する").changed() {
                        s.insert("fps_custom".into(), custom.into());
                    }
                    if custom {
                        let mut fps = s.get("fps").and_then(|v| v.as_i64()).unwrap_or(30);
                        ui.horizontal(|ui| {
                            ui.label("FPS");
                            if ui.add(egui::DragValue::new(&mut fps).range(1..=60)).changed() {
                                s.insert("fps".into(), fps.into());
                            }
                        });
                    }
                    let mut css = s.get("css").and_then(|v| v.as_str()).unwrap_or(obsr_win::browser::DEFAULT_CSS).to_string();
                    ui.label("カスタム CSS");
                    if ui.add(egui::TextEdit::multiline(&mut css).desired_rows(3).code_editor()).changed() {
                        s.insert("css".into(), css.into());
                    }
                    for (k, l) in [("shutdown", "表示されていないときにソースをシャットダウンする"), ("restart_when_active", "シーンがアクティブになったときにブラウザの表示を更新する")] {
                        let mut v = gb(&s, k, false);
                        if ui.checkbox(&mut v, l).changed() {
                            s.insert(k.into(), v.into());
                        }
                    }
                    let mut lv = s.get("webpage_control_level").and_then(|v| v.as_i64()).unwrap_or(1);
                    const LEVELS: [&str; 6] = [
                        "OBSへのアクセス権無し",
                        "OBSのステータス情報へのアクセス",
                        "ユーザー情報へのアクセス (現在のシーンコレクション、トランジション)",
                        "OBSへの基本的なアクセス (リプレイバッファの保存など。)",
                        "OBSへの高度なアクセス (シーンの変更、リプレイバッファの開始/停止など。)",
                        "OBSへのフルアクセス (警告なしで配信を開始/停止するなど。)",
                    ];
                    egui::ComboBox::from_label("ページ権限")
                        .selected_text(LEVELS[lv.clamp(0, 5) as usize])
                        .show_ui(ui, |ui| {
                            for (i, t) in LEVELS.iter().enumerate() {
                                if ui.selectable_value(&mut lv, i as i64, *t).changed() {
                                    s.insert("webpage_control_level".into(), lv.into());
                                }
                            }
                        });
                    if ui.button("現在のページのキャッシュを更新").clicked() {
                        self.engine
                            .shared
                            .browser_input
                            .lock()
                            .push((src.name.clone(), obsr_win::browser::Cmd::refresh_nocache()));
                    }
                }
                other if self.scripts.src_types.iter().any(|t| t.0 == other) => {
                    let n = src.name.clone();
                    self.script_source_props_ui(ui, &n, &mut s);
                }
                other => {
                    ui.colored_label(Color32::YELLOW, format!("ソース種類 '{other}' の専用画面はありません。設定値を直接編集できます。"));
                    generic_settings_editor(ui, &mut s, &mut self.generic_new_key);
                }
            }
            // sync offset for audio sources (Advanced Audio Properties)
            if src.has_audio() {
                ui.separator();
                let mut mt = src.monitoring_type;
                egui::ComboBox::from_label("音声モニタリング")
                    .selected_text(match mt { 1 => "モニターのみ（出力はミュート）", 2 => "モニターと出力", _ => "モニターオフ" })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut mt, 0, "モニターオフ");
                        ui.selectable_value(&mut mt, 1, "モニターのみ（出力はミュート）");
                        ui.selectable_value(&mut mt, 2, "モニターと出力");
                    });
                if mt != src.monitoring_type {
                    let n = name.clone();
                    self.with_coll(|c| {
                        if let Some(x) = c.source_mut(&n) {
                            x.monitoring_type = mt;
                        }
                    });
                }
                let mut ms = (src.sync / 1_000_000) as i32;
                ui.horizontal(|ui| {
                    ui.label("同期オフセット");
                    if ui.add(egui::DragValue::new(&mut ms).range(-950..=20000).suffix(" ms")).changed() {
                        let n = name.clone();
                        self.with_coll(|c| {
                            if let Some(x) = c.source_mut(&n) {
                                x.sync = ms as i64 * 1_000_000;
                            }
                        });
                    }
                });
            }
                    });
                }
            }
            ui.separator();
            ui.horizontal(|ui| {
                if ui.button("既定値").clicked() {
                    action = 3;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("キャンセル").clicked() {
                        action = 2;
                    }
                    if ui.button("OK").clicked() {
                        action = 1;
                    }
                });
            });
        });
        match action {
            2 => {
                // キャンセル: back to the settings at open time
                if let Some((_, orig)) = self.props_orig.take() {
                    s = orig;
                }
                open = false;
            }
            3 => s = self.default_source_settings(&src.id),
            1 => open = false,
            _ => {}
        }
        if s != src.settings {
            self.with_coll(|c| {
                if let Some(x) = c.source_mut(&name) {
                    x.settings = s;
                }
            });
        }
        if !open {
            self.props = None;
            self.props_orig = None;
            self.release_source_view(&name);
        }
    }

    /// Settings a new source of this type starts with ("既定値").
    fn default_source_settings(&mut self, id: &str) -> serde_json::Map<String, serde_json::Value> {
        let mut m = self.script_source_defaults(id).unwrap_or_default();
        let (cw, ch) = {
            let p = self.engine.shared.profile.lock();
            (p.base_width, p.base_height)
        };
        match id {
            "wasapi_input_capture" | "wasapi_output_capture" => {
                m.insert("device_id".into(), "default".into());
            }
            "color_source_v3" => {
                m.insert("color".into(), (0xFFD1D1D1u32 as i64).into());
                m.insert("width".into(), (cw as i64).into());
                m.insert("height".into(), (ch as i64).into());
            }
            "monitor_capture" => {
                m.insert("capture_cursor".into(), true.into());
            }
            "browser_source" => {
                m.insert("url".into(), "https://obsproject.com/browser-source".into());
                m.insert("width".into(), 800.into());
                m.insert("height".into(), 600.into());
                m.insert("css".into(), obsr_win::browser::DEFAULT_CSS.into());
            }
            _ => {}
        }
        m
    }

    fn settings_window(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.settings.take() else {
            return;
        };
        let mut open = true;
        let mut apply = false;
        let mut cancel = false;
        egui::Window::new("設定")
            .open(&mut open)
            .default_width(520.0)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut d.tab, 4, "一般");
                    ui.selectable_value(&mut d.tab, 8, "外観");
                    ui.selectable_value(&mut d.tab, 0, "配信");
                    ui.selectable_value(&mut d.tab, 1, "出力");
                    ui.selectable_value(&mut d.tab, 5, "音声");
                    ui.selectable_value(&mut d.tab, 2, "映像");
                    ui.selectable_value(&mut d.tab, 3, "ホットキー");
                    ui.selectable_value(&mut d.tab, 7, "アクセシビリティ");
                    ui.selectable_value(&mut d.tab, 6, "詳細設定");
                });
                ui.separator();
                if d.tab == 3 {
                    let script_hk = self.scripts.registered_hotkeys();
                    hotkeys_tab(
                        ui,
                        &mut d,
                        &self.engine.shared.collection,
                        &mut self.dirty,
                        &script_hk,
                        &self.engine.shared.script_hotkeys,
                    );
                    ui.ctx().request_repaint();
                }
                let theme_list = if d.tab == 8 { general::theme_tree() } else { Vec::new() };
                let p = &mut d.profile;
                let g = &mut d.general;
                egui::Grid::new("settings")
                    .num_columns(2)
                    .spacing([12.0, 8.0])
                    .show(ui, |ui| match d.tab {
                        3 => {}
                        7 => {
                            // OBSBasicSettings_A11y (ja-JP.ini の文言)
                            ui.checkbox(&mut g.override_colors, "異なる色を使用する");
                            ui.end_row();
                            ui.add_enabled_ui(g.override_colors, |ui| {
                                ui.label("カラープリセット");
                            });
                            let presets = [(0u32, "既定"), (1, "色覚異常の代替案"), (99, "カスタム")];
                            let mut pr = g.color_preset;
                            ui.add_enabled_ui(g.override_colors, |ui| {
                                egui::ComboBox::from_id_salt("a11ypreset")
                                    .selected_text(presets.iter().find(|x| x.0 == pr).map(|x| x.1).unwrap_or("カスタム"))
                                    .show_ui(ui, |ui| {
                                        for (v, l) in presets {
                                            ui.selectable_value(&mut pr, v, l);
                                        }
                                    });
                            });
                            if pr != g.color_preset {
                                g.apply_color_preset(pr);
                            }
                            ui.end_row();
                            let mut edited = false;
                            for (label, v) in [
                                ("ソースの枠線 (選択時)", &mut g.select_red),
                                ("ソースの枠線 (クロップ時)", &mut g.select_green),
                                ("ソースの枠線 (ホバー時)", &mut g.select_blue),
                                ("ミキサー音量バンド (-60 から -20dB)", &mut g.mixer_green),
                                ("ミキサー音量バンド (-20 から -9dB)", &mut g.mixer_yellow),
                                ("ミキサー音量バンド (-9 から 0dB)", &mut g.mixer_red),
                                ("ミキサー音量バンド (-60 から -20dB) (アクティブ)", &mut g.mixer_green_active),
                                ("ミキサー音量バンド (-20 から -9dB) (アクティブ)", &mut g.mixer_yellow_active),
                                ("ミキサー音量バンド (-9 から 0dB) (アクティブ)", &mut g.mixer_red_active),
                            ] {
                                ui.label(label);
                                let mut rgb = [(*v & 0xff) as u8, (*v >> 8 & 0xff) as u8, (*v >> 16 & 0xff) as u8];
                                let r = ui.add_enabled_ui(g.override_colors, |ui| ui.color_edit_button_srgb(&mut rgb)).inner;
                                if r.changed() {
                                    *v = rgb[0] as u32 | (rgb[1] as u32) << 8 | (rgb[2] as u32) << 16;
                                    edited = true;
                                }
                                ui.end_row();
                            }
                            // editing a color switches to the custom preset
                            if edited {
                                g.color_preset = 99;
                            }
                        }
                        8 => {
                            // OBSBasicSettings appearancePage
                            // OBSBasicSettings_Appearance: base theme + variant ("スタイル")
                            let base_of = |id: &str| {
                                theme_list
                                    .iter()
                                    .find(|b| b.id == id || b.variants.iter().any(|v| v.0 == id))
                                    .map(|b| b.id.clone())
                                    .unwrap_or_else(|| id.to_string())
                            };
                            let cur_base = base_of(&g.theme);
                            ui.label("テーマ");
                            egui::ComboBox::from_id_salt("theme")
                                .selected_text(theme_list.iter().find(|b| b.id == cur_base).map(|b| b.name.clone()).unwrap_or_else(|| cur_base.clone()))
                                .show_ui(ui, |ui| {
                                    for b in &theme_list {
                                        if ui.selectable_label(b.id == cur_base, &b.name).clicked() && b.id != cur_base {
                                            // first the variant sharing the base file (Default), else the first one
                                            g.theme = b
                                                .variants
                                                .iter()
                                                .find(|v| v.0.ends_with(".Original"))
                                                .or(b.variants.first())
                                                .map(|v| v.0.clone())
                                                .unwrap_or_else(|| b.id.clone());
                                        }
                                    }
                                });
                            ui.end_row();
                            ui.label("スタイル");
                            let vars: Vec<(String, String)> = theme_list.iter().find(|b| b.id == cur_base).map(|b| b.variants.clone()).unwrap_or_default();
                            ui.add_enabled_ui(!vars.is_empty(), |ui| {
                                egui::ComboBox::from_id_salt("theme_variant")
                                    .selected_text(
                                        vars.iter()
                                            .find(|v| v.0 == g.theme)
                                            .map(|v| v.1.clone())
                                            .unwrap_or_else(|| "利用可能なスタイルはありません".into()),
                                    )
                                    .show_ui(ui, |ui| {
                                        for (id, l) in &vars {
                                            ui.selectable_value(&mut g.theme, id.clone(), l);
                                        }
                                    });
                            });
                            ui.end_row();
                            ui.label("フォントサイズ");
                            ui.horizontal(|ui| {
                                ui.add(egui::Slider::new(&mut g.font_scale, 8..=12).step_by(2.0).show_value(false));
                                ui.label(g.font_scale.to_string());
                            });
                            ui.end_row();
                            ui.label("密度");
                            ui.horizontal(|ui| {
                                let cur = if (-5..=-2).contains(&g.density) { g.density } else { -4 };
                                for (id, l) in [(-2, "クラシック"), (-3, "コンパクト"), (-4, "通常"), (-5, "快適")] {
                                    if ui.selectable_label(cur == id, l).clicked() {
                                        g.density = id;
                                    }
                                }
                            });
                            ui.end_row();
                        }
                        4 => {
                            ui.label("出力");
                            ui.vertical(|ui| {
                                ui.checkbox(&mut g.enable_auto_updates, "起動時に自動的に更新を確認する");
                                ui.checkbox(&mut g.warn_before_start_stream, "配信を開始するときに確認ダイアログを表示する");
                                ui.checkbox(&mut g.warn_before_stop_stream, "配信を停止するときに確認ダイアログを表示する");
                                ui.checkbox(&mut g.warn_before_stop_record, "録画を停止するときに確認ダイアログを表示する");
                                ui.checkbox(&mut g.record_when_streaming, "配信時に自動的に録画する");
                                ui.add_enabled(
                                    g.record_when_streaming,
                                    egui::Checkbox::new(&mut g.keep_recording_when_stream_stops, "配信が停止しても録画を継続する"),
                                );
                                ui.checkbox(&mut g.replay_when_streaming, "配信時に自動的にリプレイバッファを開始する");
                                ui.add_enabled(
                                    g.replay_when_streaming,
                                    egui::Checkbox::new(&mut g.keep_replay_when_stream_stops, "配信停止時にリプレイバッファをアクティブにしておく"),
                                );
                                ui.checkbox(&mut g.confirm_on_exit, "終了時にアクティブな出力の警告を表示する");
                                ui.checkbox(&mut p.open_stats_on_startup, "起動時に統計ダイアログを開く");
                            });
                            ui.end_row();
                            ui.label("システムトレイ");
                            ui.vertical(|ui| {
                                ui.checkbox(&mut g.sys_tray_enabled, "有効");
                                ui.add_enabled_ui(g.sys_tray_enabled, |ui| {
                                    ui.checkbox(&mut g.sys_tray_when_started, "起動時にシステムトレイへ最小化する");
                                    ui.checkbox(&mut g.sys_tray_minimize, "タスクバーの代わりにシステムトレイに常に最小化する");
                                });
                            });
                            ui.end_row();
                            ui.label("スナップ");
                            ui.vertical(|ui| {
                                ui.checkbox(&mut g.snapping_enabled, "ソース配置のスナップ");
                                ui.add_enabled_ui(g.snapping_enabled, |ui| {
                                    ui.checkbox(&mut g.screen_snapping, "画面の端にソースをスナップする");
                                    ui.checkbox(&mut g.center_snapping, "水平方向および垂直方向の中心にソースをスナップする");
                                    ui.checkbox(&mut g.source_snapping, "他のソースにソースをスナップする");
                                    ui.add(egui::Slider::new(&mut g.snap_distance, 0.0..=99.9).step_by(0.5).fixed_decimals(1).text("スナップ感度"));
                                });
                            });
                            ui.end_row();
                            ui.label("スタジオモード");
                            ui.vertical(|ui| {
                                ui.checkbox(&mut g.transition_on_double_click, "ダブルクリックしたときにシーンに遷移する");
                                ui.checkbox(&mut g.studio_portrait_layout, "縦長/垂直レイアウトを有効にする");
                                ui.checkbox(&mut g.studio_labels, "プレビュー/プログラム ラベルを表示する");
                            });
                            ui.end_row();
                            ui.label("プレビュー");
                            ui.vertical(|ui| {
                                ui.checkbox(&mut g.overflow_hidden, "オーバーフローを非表示にする");
                                ui.add_enabled(!g.overflow_hidden, egui::Checkbox::new(&mut g.overflow_always_visible, "オーバーフローを常に表示する"));
                                ui.add_enabled(!g.overflow_hidden, egui::Checkbox::new(&mut g.overflow_selection_hidden, "ソースが表示されていない場合もオーバーフローを表示する"));
                            });
                            ui.end_row();
                            ui.label("プロジェクター");
                            ui.vertical(|ui| {
                                ui.checkbox(&mut g.projector_always_on_top, "プロジェクターを常に手前に表示する");
                                ui.checkbox(&mut g.projector_hide_cursor, "プロジェクター上のカーソルを非表示にする");
                                ui.checkbox(&mut g.save_projectors, "終了時にプロジェクターを保存する");
                            });
                            ui.end_row();
                            ui.label("マルチビュー");
                            ui.vertical(|ui| {
                                ui.checkbox(&mut g.multiview_mouse_switch, "クリックするとシーンを切り替える");
                                ui.checkbox(&mut g.multiview_draw_names, "シーン名を表示する");
                                ui.checkbox(&mut g.multiview_draw_areas, "セーフエリアを描画する (EBU R95)");
                                egui::ComboBox::from_id_salt("mvl")
                                    .selected_text(MULTIVIEW_LAYOUTS[g.multiview_layout as usize % MULTIVIEW_LAYOUTS.len()].1)
                                    .show_ui(ui, |ui| {
                                        for (i, (_, l)) in MULTIVIEW_LAYOUTS.iter().enumerate() {
                                            ui.selectable_value(&mut g.multiview_layout, i as u32, *l);
                                        }
                                    });
                            });
                            ui.end_row();
                        }
                        5 => {
                            ui.label("サンプルレート");
                            egui::ComboBox::from_id_salt("sr")
                                .selected_text(format!("{} kHz", p.sample_rate as f32 / 1000.0))
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(&mut p.sample_rate, 44_100, "44.1 kHz");
                                    ui.selectable_value(&mut p.sample_rate, 48_000, "48 kHz");
                                });
                            ui.end_row();
                            ui.label("チャンネル");
                            egui::ComboBox::from_id_salt("ch")
                                .selected_text(channel_label(p.channels))
                                .show_ui(ui, |ui| {
                                    for c in [1usize, 2, 3, 4, 5, 6, 8] {
                                        ui.selectable_value(&mut p.channels, c, channel_label(c));
                                    }
                                });
                            ui.end_row();
                            ui.label("モニタリングデバイス");
                            {
                                let devs = obsr_win::wasapi::devices(true);
                                let cur = if p.monitoring_device == "default" {
                                    "既定".to_string()
                                } else {
                                    devs.iter()
                                        .find(|d| d.id == p.monitoring_device)
                                        .map(|d| d.name.clone())
                                        .unwrap_or_else(|| p.monitoring_device.clone())
                                };
                                egui::ComboBox::from_id_salt("mondev").selected_text(cur).show_ui(ui, |ui| {
                                    ui.selectable_value(&mut p.monitoring_device, "default".to_string(), "既定");
                                    for d in &devs {
                                        ui.selectable_value(&mut p.monitoring_device, d.id.clone(), &d.name);
                                    }
                                });
                            }
                            ui.end_row();
                            // global audio devices (OBSBasicSettings audio tab)
                            {
                                let outs = obsr_win::wasapi::devices(true);
                                let ins = obsr_win::wasapi::devices(false);
                                for (key, label, name, output) in [
                                    ("DesktopAudioDevice1", "デスクトップ音声", "デスクトップ音声", true),
                                    ("DesktopAudioDevice2", "デスクトップ音声 2", "デスクトップ音声 2", true),
                                    ("AuxAudioDevice1", "マイク音声", "マイク", false),
                                    ("AuxAudioDevice2", "マイク音声 2", "マイク 2", false),
                                    ("AuxAudioDevice3", "マイク音声 3", "マイク 3", false),
                                    ("AuxAudioDevice4", "マイク音声 4", "マイク 4", false),
                                ] {
                                    let devs = if output { &outs } else { &ins };
                                    let cur: Option<String> = {
                                        let c = self.engine.shared.collection.lock();
                                        c.global_audio
                                            .iter()
                                            .find(|(k, _)| k == key)
                                            .map(|(_, s)| s.setting_str("device_id").unwrap_or("default").to_string())
                                    };
                                    let text = match cur.as_deref() {
                                        None => "無効".to_string(),
                                        Some("default") => "既定".to_string(),
                                        Some(id) => devs.iter().find(|d| d.id == id).map(|d| d.name.clone()).unwrap_or_else(|| id.to_string()),
                                    };
                                    ui.label(label);
                                    let mut pick: Option<Option<String>> = None;
                                    egui::ComboBox::from_id_salt(key).selected_text(text).width(260.0).show_ui(ui, |ui| {
                                        if ui.selectable_label(cur.is_none(), "無効").clicked() {
                                            pick = Some(None);
                                        }
                                        if ui.selectable_label(cur.as_deref() == Some("default"), "既定").clicked() {
                                            pick = Some(Some("default".into()));
                                        }
                                        for dv in devs {
                                            if ui.selectable_label(cur.as_deref() == Some(dv.id.as_str()), &dv.name).clicked() {
                                                pick = Some(Some(dv.id.clone()));
                                            }
                                        }
                                    });
                                    ui.end_row();
                                    if let Some(sel) = pick {
                                        let mut c = self.engine.shared.collection.lock();
                                        match sel {
                                            None => c.global_audio.retain(|(k, _)| k != key),
                                            Some(id) => {
                                                if let Some((_, s)) = c.global_audio.iter_mut().find(|(k, _)| k == key) {
                                                    s.settings.insert("device_id".into(), id.into());
                                                } else {
                                                    let kind = if output { "wasapi_output_capture" } else { "wasapi_input_capture" };
                                                    let mut s = obsr_core::Source::new(kind, name);
                                                    s.settings.insert("device_id".into(), id.into());
                                                    c.global_audio.push((key.to_string(), s));
                                                    let ord = |k: &str| obsr_core::collection::GLOBAL_AUDIO_KEYS.iter().position(|x| *x == k);
                                                    c.global_audio.sort_by_key(|(k, _)| ord(k));
                                                }
                                            }
                                        }
                                        self.dirty = true;
                                    }
                                }
                            }
                            ui.label("ピークメーターの種類");
                            egui::ComboBox::from_id_salt("peaktype")
                                .selected_text(if p.true_peak { "トゥルーピーク (CPU使用率高い)" } else { "サンプルピーク" })
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(&mut p.true_peak, false, "サンプルピーク");
                                    ui.selectable_value(&mut p.true_peak, true, "トゥルーピーク (CPU使用率高い)");
                                });
                            ui.end_row();
                            ui.label("減衰率");
                            egui::ComboBox::from_id_salt("decay")
                                .selected_text(if p.meter_decay_rate > 20.0 {
                                    "速い"
                                } else if p.meter_decay_rate > 10.0 {
                                    "中 (タイプ I PPM)"
                                } else {
                                    "遅い (タイプ II PPM)"
                                })
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(&mut p.meter_decay_rate, 23.53, "速い");
                                    ui.selectable_value(&mut p.meter_decay_rate, 11.76, "中 (タイプ I PPM)");
                                    ui.selectable_value(&mut p.meter_decay_rate, 8.57, "遅い (タイプ II PPM)");
                                });
                            ui.end_row();
                            ui.label("");
                            ui.label("※ サンプルレートとチャンネルの変更は再起動後に反映されます");
                            ui.end_row();
                        }
                        6 => {
                            ui.label("カラーフォーマット");
                            const FORMATS: [(&str, &str); 8] = [
                                ("NV12", "NV12 (8-bit, 4:2:0, 2 プレーン)"),
                                ("I420", "I420 (8-bit, 4:2:0, 3 プレーン)"),
                                ("I444", "I444 (8-bit, 4:4:4, 3 プレーン)"),
                                ("P010", "P010 (10-bit, 4:2:0, 2 プレーン)"),
                                ("I010", "I010 (10-bit, 4:2:0, 3 プレーン)"),
                                ("P216", "P216 (16-bit, 4:2:2, 2 プレーン)"),
                                ("P416", "P416 (16-bit, 4:4:4, 2 プレーン)"),
                                ("BGRA", "BGRA (8-bit)"),
                            ];
                            let cur = FORMATS.iter().find(|(k, _)| *k == p.color_format).map(|(_, l)| *l).unwrap_or("NV12");
                            egui::ComboBox::from_id_salt("cf")
                                .selected_text(cur)
                                .show_ui(ui, |ui| {
                                    for (k, l) in FORMATS {
                                        ui.selectable_value(&mut p.color_format, k.to_string(), l);
                                    }
                                });
                            ui.end_row();
                            ui.label("色空間");
                            const SPACES: [(&str, &str); 5] = [
                                ("sRGB", "sRGB"),
                                ("601", "Rec. 601"),
                                ("709", "Rec. 709"),
                                ("2100PQ", "Rec. 2100 (PQ)"),
                                ("2100HLG", "Rec. 2100 (HLG)"),
                            ];
                            let cur = SPACES.iter().find(|(k, _)| *k == p.color_space).map(|(_, l)| *l).unwrap_or("Rec. 709");
                            egui::ComboBox::from_id_salt("cs")
                                .selected_text(cur)
                                .show_ui(ui, |ui| {
                                    for (k, l) in SPACES {
                                        ui.selectable_value(&mut p.color_space, k.to_string(), l);
                                    }
                                });
                            ui.end_row();
                            ui.label("色範囲");
                            egui::ComboBox::from_id_salt("cr")
                                .selected_text(if p.color_range == "Full" { "フル" } else { "リミテッド" })
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(&mut p.color_range, "Partial".to_string(), "リミテッド");
                                    ui.selectable_value(&mut p.color_range, "Full".to_string(), "フル");
                                });
                            ui.end_row();
                            ui.label("SDRホワイトレベル");
                            ui.add(egui::DragValue::new(&mut p.sdr_white_level).range(80..=480).suffix(" nits"));
                            ui.end_row();
                            ui.label("HDR公称ピークレベル");
                            ui.add(egui::DragValue::new(&mut p.hdr_nominal_peak).range(400..=10000).suffix(" nits"));
                            ui.end_row();
                            {
                                let hdr = p.color_space.starts_with("2100");
                                let wide = matches!(p.color_format.as_str(), "P010" | "I010" | "P216" | "P416");
                                let warn = if hdr && !wide {
                                    Some("Rec. 2100 には 10-bit 以上の色フォーマット（P010 など）が必要です。")
                                } else if !hdr && wide {
                                    Some("SDR で 10-bit を使う場合、HEVC / AV1 エンコーダーが必要です。")
                                } else if hdr {
                                    Some("HDR 出力は HEVC / AV1 エンコーダーでのみ録画・配信できます。")
                                } else {
                                    None
                                };
                                if let Some(w) = warn {
                                    ui.label("");
                                    ui.colored_label(Color32::YELLOW, w);
                                    ui.end_row();
                                }
                            }
                            ui.label("自動的に mp4 に再多重化する");
                            ui.checkbox(&mut p.auto_remux, "");
                            ui.end_row();
                            ui.label("プロセスの優先度");
                            let pr = [
                                ("High", "高"),
                                ("AboveNormal", "通常以上"),
                                ("Normal", "通常"),
                                ("BelowNormal", "通常以下"),
                                ("Idle", "アイドル"),
                            ];
                            egui::ComboBox::from_id_salt("prio")
                                .selected_text(pr.iter().find(|x| x.0 == g.process_priority).map(|x| x.1).unwrap_or("通常"))
                                .show_ui(ui, |ui| {
                                    for (v, l) in pr {
                                        ui.selectable_value(&mut g.process_priority, v.to_string(), l);
                                    }
                                });
                            ui.end_row();
                            ui.label("レンダラー");
                            ui.label("Direct3D 11");
                            ui.end_row();
                            ui.label("スクリーンキャプチャからOBSウィンドウを非表示にする");
                            ui.checkbox(&mut g.hide_from_capture, "");
                            ui.end_row();
                            ui.label("ソース");
                            ui.checkbox(&mut g.browser_hw_accel, "ブラウザソースのハードウェアアクセラレーションを有効にする (再起動が必要)");
                            ui.end_row();
                            ui.label("ホットキーフォーカスの動作");
                            let hf = [
                                ("NeverDisableHotkeys", "ホットキーを無効にしない"),
                                ("DisableHotkeysInFocus", "OBS がフォーカスされている時は無効にする"),
                                ("DisableHotkeysOutOfFocus", "OBS がフォーカスされていない時は無効にする"),
                            ];
                            egui::ComboBox::from_id_salt("hkfocus")
                                .selected_text(hf.iter().find(|x| x.0 == g.hotkey_focus).map(|x| x.1).unwrap_or(hf[0].1))
                                .show_ui(ui, |ui| {
                                    for (v, l) in hf {
                                        ui.selectable_value(&mut g.hotkey_focus, v.to_string(), l);
                                    }
                                });
                            ui.end_row();
                            ui.label("ファイル名書式設定");
                            ui.add(egui::TextEdit::singleline(&mut p.filename_format).desired_width(280.0));
                            ui.end_row();
                            ui.label("");
                            ui.label(obsr_core::profile::format_filename(
                                &p.filename_format,
                                obsr_core::profile::DateTime { year: 2026, month: 1, day: 2, hour: 3, minute: 4, second: 5, weekday: 5 },
                                true,
                                p.fps_num as f64 / p.fps_den.max(1) as f64,
                                (p.base_width, p.base_height),
                                (p.output_width, p.output_height),
                            ));
                            ui.end_row();
                            ui.label("");
                            ui.checkbox(&mut p.overwrite_if_exists, "ファイルが存在する場合は上書きする");
                            ui.end_row();
                            ui.label("リプレイバッファのファイル名の接頭辞");
                            ui.horizontal(|ui| {
                                ui.add(egui::TextEdit::singleline(&mut p.replay_prefix).desired_width(100.0).hint_text("接頭辞"));
                                ui.add(egui::TextEdit::singleline(&mut p.replay_suffix).desired_width(100.0).hint_text("接尾辞"));
                            });
                            ui.end_row();
                            ui.label("自動的に再接続");
                            ui.horizontal(|ui| {
                                ui.checkbox(&mut p.reconnect, "有効");
                                ui.add_enabled(p.reconnect, egui::DragValue::new(&mut p.retry_delay).range(1..=30).prefix("再試行の遅延 ").suffix(" 秒"));
                                ui.add_enabled(p.reconnect, egui::DragValue::new(&mut p.max_retries).range(1..=10000).prefix("最大再試行回数 "));
                            });
                            ui.end_row();
                            ui.label("音声");
                            ui.checkbox(&mut g.disable_audio_ducking, "Windowsの音量を自動で下げる機能を無効にする");
                            ui.end_row();
                            ui.label("ネットワーク");
                            ui.vertical(|ui| {
                                ui.horizontal(|ui| {
                                    ui.label("IPにバインド");
                                    let mut ip = if p.bind_ip == "default" { String::new() } else { p.bind_ip.clone() };
                                    if ui.add(egui::TextEdit::singleline(&mut ip).desired_width(140.0).hint_text("既定")).changed() {
                                        p.bind_ip = if ip.trim().is_empty() { "default".into() } else { ip.trim().to_string() };
                                    }
                                });
                                ui.horizontal(|ui| {
                                    ui.label("IPファミリー");
                                    egui::ComboBox::from_id_salt("ipfam")
                                        .selected_text(match p.ip_family.as_str() {
                                            "IPv4 Only" => "IPv4のみ",
                                            "IPv6 Only" => "IPv6のみ",
                                            _ => "IPv4 および IPv6 (既定値)",
                                        })
                                        .show_ui(ui, |ui| {
                                            for (v, l) in [("IPv4+IPv6", "IPv4 および IPv6 (既定値)"), ("IPv4 Only", "IPv4のみ"), ("IPv6 Only", "IPv6のみ")] {
                                                if ui.selectable_label(p.ip_family == v, l).clicked() {
                                                    p.ip_family = v.into();
                                                }
                                            }
                                        });
                                });
                                ui.checkbox(&mut p.dynamic_bitrate, "輻輳を管理するためにビットレートを動的に変更する (ベータ版)");
                                ui.checkbox(&mut p.new_socket_loop, "ネットワークの最適化を有効にする");
                                ui.checkbox(&mut p.low_latency, "TCPペーシングを有効にする").on_hover_text("遅延の影響を受けやすいネットワーク上の他のアプリケーションに対応するため、RTMP出力の伝送速度を制限します。\n接続が不安定な場合、コマ落ちするリスクを高めることがあります。");
                            });
                            ui.end_row();
                        }
                        0 => {
                            ui.label("サービス");
                            let cur_label = match p.stream_service_type.as_str() {
                                "whip_custom" => "WHIP".to_string(),
                                "rtmp_common" => p.stream_service_name.clone(),
                                _ => "カスタム (RTMP/SRT)".to_string(),
                            };
                            let services = &d.services;
                            let show_all = &mut d.show_all_services;
                            ui.horizontal(|ui| {
                                egui::ComboBox::from_id_salt("svc_type")
                                    .selected_text(cur_label)
                                    .height(400.0)
                                    .show_ui(ui, |ui| {
                                        if ui
                                            .selectable_label(p.stream_service_type == "rtmp_custom", "カスタム (RTMP/SRT)")
                                            .clicked()
                                        {
                                            p.stream_service_type = "rtmp_custom".into();
                                        }
                                        if ui.selectable_label(p.stream_service_type == "whip_custom", "WHIP").clicked() {
                                            p.stream_service_type = "whip_custom".into();
                                        }
                                        ui.separator();
                                        for sv in services.iter().filter(|s| s.common || *show_all) {
                                            let sel = p.stream_service_type == "rtmp_common" && p.stream_service_name == sv.name;
                                            if ui.selectable_label(sel, &sv.name).clicked() {
                                                p.stream_service_type = "rtmp_common".into();
                                                p.stream_service_name = sv.name.clone();
                                                if let Some((_, url)) = sv.servers.first() {
                                                    p.stream_server = url.clone();
                                                }
                                            }
                                        }
                                    });
                                ui.checkbox(show_all, "すべて表示");
                            });
                            ui.end_row();
                            let svc = services
                                .iter()
                                .find(|s| p.stream_service_type == "rtmp_common" && s.name == p.stream_service_name);
                            ui.label("サーバー");
                            if let Some(sv) = svc {
                                let cur = sv
                                    .servers
                                    .iter()
                                    .find(|(_, u)| *u == p.stream_server)
                                    .map(|(n, _)| n.clone())
                                    .unwrap_or_else(|| p.stream_server.clone());
                                egui::ComboBox::from_id_salt("svc_server")
                                    .selected_text(cur)
                                    .show_ui(ui, |ui| {
                                        for (n, u) in &sv.servers {
                                            if ui.selectable_label(*u == p.stream_server, n).clicked() {
                                                p.stream_server = u.clone();
                                            }
                                        }
                                    });
                                if sv.max_video_bitrate.is_some() || sv.max_audio_bitrate.is_some() {
                                    ui.end_row();
                                    ui.label("");
                                    ui.checkbox(&mut p.ignore_recommended, "配信サービスの推奨設定値を無視する");
                                }
                                if let Some(max) = sv.max_video_bitrate {
                                    if !p.ignore_recommended {
                                        // OBS caps the bitrate to the service maximum
                                        p.video_bitrate_kbps = p.video_bitrate_kbps.min(max);
                                        p.stream_tuning.bitrate = p.stream_tuning.bitrate.min(max);
                                    } else if p.video_bitrate_kbps > max {
                                        ui.end_row();
                                        ui.label("");
                                        ui.colored_label(
                                            Color32::YELLOW,
                                            format!("推奨の最大映像ビットレートは {max} Kbps です"),
                                        );
                                    }
                                }
                                if let (Some(max), false) = (sv.max_audio_bitrate, p.ignore_recommended) {
                                    p.audio_bitrate_kbps = p.audio_bitrate_kbps.min(max);
                                }
                            } else {
                                ui.add(
                                    egui::TextEdit::singleline(&mut p.stream_server)
                                        .hint_text("rtmp://live.twitch.tv/app")
                                        .desired_width(320.0),
                                );
                            }
                            ui.end_row();
                            ui.label(if p.stream_service_type == "whip_custom" {
                                "Bearer トークン"
                            } else {
                                "ストリームキー"
                            });
                            {
                                let link = svc.and_then(|sv| sv.stream_key_link.clone());
                                let id = egui::Id::NULL.with("obsr_show_key");
                                let mut show: bool = ui.data(|d| d.get_temp(id)).unwrap_or(false);
                                ui.horizontal(|ui| {
                                    ui.add(
                                        egui::TextEdit::singleline(&mut p.stream_key)
                                            .password(!show)
                                            .desired_width(320.0),
                                    );
                                    if ui.button(if show { "非表示" } else { "表示" }).clicked() {
                                        show = !show;
                                    }
                                    if let Some(l) = link {
                                        if ui.button("ストリームキーを取得").clicked() {
                                            youtube::open_url(&l);
                                        }
                                    }
                                });
                                ui.data_mut(|d| d.insert_temp(id, show));
                            }
                            ui.end_row();
                            // multitrackVideoGroupBox (UpdateMultitrackVideo): RTMP services
                            // with a configuration URL, or custom RTMP
                            let mt_custom = p.stream_service_type == "rtmp_custom";
                            let mt_service = svc.filter(|sv| sv.multitrack_url.is_some());
                            if (mt_custom || mt_service.is_some()) && !p.stream_server.starts_with("srt") {
                                let mt_name = mt_service
                                    .and_then(|sv| sv.multitrack_name.clone())
                                    .unwrap_or_else(|| "マルチトラックビデオ".into());
                                let idle = ![OutputKind::Streaming, OutputKind::Recording, OutputKind::ReplayBuffer].iter().any(|k| self.engine.is_active(*k));
                                let m = &mut p.multitrack;
                                ui.label("マルチトラックビデオ");
                                ui.vertical(|ui| {
                                    ui.add_enabled(idle, egui::Checkbox::new(&mut m.enabled, format!("{mt_name} を有効にする")));
                                    if let Some(sv) = mt_service {
                                        ui.label(format!(
                                            "{mt_name} は配信設定を自動的に最適化し、複数の画質でのエンコードやキャンバスの向きなどが含まれる場合があります。 このオプションを選択するとコンピュータおよびソフトウェアの構成に関する情報が {} に送信されます。",
                                            sv.name
                                        ));
                                        if let Some(l) = &sv.multitrack_link {
                                            if ui.link("詳しくはこちら").clicked() {
                                                youtube::open_url(l);
                                            }
                                        }
                                    }
                                    let on = idle && m.enabled;
                                    ui.horizontal(|ui| {
                                        ui.add_enabled(on, egui::Label::new("最大配信帯域幅"));
                                        ui.add_enabled(on, egui::Checkbox::new(&mut m.bitrate_auto, "自動"));
                                        ui.add_enabled(
                                            on && !m.bitrate_auto,
                                            egui::DragValue::new(&mut m.bitrate).range(0..=1_000_000).suffix(" Kbps").speed(50),
                                        );
                                    });
                                    ui.horizontal(|ui| {
                                        ui.add_enabled(on, egui::Label::new("最大ビデオトラック数"));
                                        ui.add_enabled(on, egui::Checkbox::new(&mut m.tracks_auto, "自動"));
                                        ui.add_enabled(on && !m.tracks_auto, egui::DragValue::new(&mut m.tracks).range(0..=100));
                                    });
                                    if mt_custom {
                                        ui.add_enabled(on, egui::Checkbox::new(&mut m.dump, "FLVへのストリームダンプを有効にする (基本録画ファイル設定を使用)"));
                                        ui.add_enabled(on, egui::Checkbox::new(&mut m.override_enabled, "設定の上書きを有効にする"));
                                        ui.add_enabled(on && m.override_enabled, egui::Label::new("設定を上書き (JSON)"));
                                        ui.add_enabled(
                                            on && m.override_enabled,
                                            egui::TextEdit::multiline(&mut m.override_json).code_editor().desired_rows(6).desired_width(320.0),
                                        );
                                    }
                                });
                                ui.end_row();
                            } else if p.multitrack.enabled && p.stream_service_type != "rtmp_custom" {
                                // not available for this service: unchecked like OBS
                                p.multitrack.enabled = false;
                            }
                            if p.stream_service_type == "rtmp_custom" {
                                // OBSBasicSettings useAuth / authUsername / authPw
                                ui.label("");
                                ui.checkbox(&mut p.stream_use_auth, "認証を使用する");
                                ui.end_row();
                                if p.stream_use_auth {
                                    ui.label("ユーザー名");
                                    ui.add(egui::TextEdit::singleline(&mut p.stream_username).desired_width(320.0))
                                        .on_hover_text("RIST: srp_ユーザー名 を入力します。\nRTMP: ユーザー名 を入力します。\nSRT: 使用しません。");
                                    ui.end_row();
                                    ui.label("パスワード");
                                    ui.add(egui::TextEdit::singleline(&mut p.stream_password).password(true).desired_width(320.0));
                                    ui.end_row();
                                }
                            }
                            if p.stream_service_type == "rtmp_common"
                                && youtube::is_youtube(&p.stream_service_name)
                            {
                                youtube::account_rows(ui);
                            }
                            ui.label("遅延配信");
                            ui.horizontal(|ui| {
                                ui.checkbox(&mut p.delay_enable, "有効");
                                ui.add_enabled(
                                    p.delay_enable,
                                    egui::DragValue::new(&mut p.delay_sec)
                                        .range(1..=1800)
                                        .suffix(" 秒"),
                                );
                                ui.add_enabled(
                                    p.delay_enable,
                                    egui::Checkbox::new(&mut p.delay_preserve, "再接続時にカットオフポイントを保持する (増加遅延)"),
                                );
                            });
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
                            if p.output_mode == "Advanced" {
                                tuning_rows(ui, &mut p.stream_tuning, d.encoder, "st");
                                p.video_bitrate_kbps = p.stream_tuning.bitrate;
                                rescale_row(ui, &mut p.stream_rescale, (p.output_width, p.output_height), "st");
                                ui.label("配信の音声トラック");
                                ui.horizontal(|ui| {
                                    for t in 1..=6u32 {
                                        ui.radio_value(&mut p.stream_track, t, t.to_string());
                                    }
                                });
                                ui.end_row();
                                ui.label("音声トラック設定");
                                ui.vertical(|ui| {
                                    for i in 0..6 {
                                        ui.horizontal(|ui| {
                                            ui.label(format!("トラック {}", i + 1));
                                            ui.add(egui::TextEdit::singleline(&mut p.track_names[i]).desired_width(120.0).hint_text("名前"));
                                            egui::ComboBox::from_id_salt(format!("trk{i}"))
                                                .selected_text(format!("{} kbps", p.track_bitrates[i]))
                                                .show_ui(ui, |ui| {
                                                    for b in [64u32, 96, 128, 160, 192, 256, 320] {
                                                        ui.selectable_value(&mut p.track_bitrates[i], b, b.to_string());
                                                    }
                                                });
                                        });
                                    }
                                });
                                ui.end_row();
                            } else {
                                ui.label("映像ビットレート");
                                ui.add(
                                    egui::DragValue::new(&mut p.video_bitrate_kbps)
                                        .range(200..=100000)
                                        .suffix(" Kbps")
                                        .speed(50),
                                );
                                ui.end_row();
                                // OBSBasicSettings::SimpleStreamingEncoderChanged: the preset
                                // row is always shown, the checkbox only reveals the custom line
                                {
                                    let enc = VideoEncoder::from_obs_id(&p.stream_encoder);
                                    let (cur, opts): (&mut String, Vec<(&str, &str)>) = match enc {
                                        VideoEncoder::X264 => (
                                            &mut p.simple_preset_x264,
                                            vec![
                                                ("ultrafast", "ultrafast (低CPU使用率、最低品質)"),
                                                ("superfast", "superfast"),
                                                ("veryfast", "veryfast (既定値) (中程度のCPU使用率、標準品質)"),
                                                ("faster", "faster"),
                                                ("fast", "fast (高いCPU使用率、高品質)"),
                                            ],
                                        ),
                                        VideoEncoder::QsvH264 => (&mut p.simple_preset_qsv, vec![("speed", "speed"), ("balanced", "balanced"), ("quality", "quality")]),
                                        VideoEncoder::AmfH264 => (&mut p.simple_preset_amd, vec![("speed", "Speed"), ("balanced", "Balanced"), ("quality", "Quality")]),
                                        _ => (
                                            &mut p.simple_preset_nvenc,
                                            vec![("p1", "P1: 最速 (最低品質)"), ("p2", "P2: より速い (低品質)"), ("p3", "P3: 速い (低品質)"), ("p4", "P4: 中 (中品質)"), ("p5", "P5: 遅い (高品質)"), ("p6", "P6: より遅い (より高品質)"), ("p7", "P7: 最も遅い (最高品質)")],
                                        ),
                                    };
                                    ui.label("");
                                    ui.checkbox(&mut p.simple_use_advanced, "カスタムエンコーダ設定を有効にする (高度)");
                                    ui.end_row();
                                    ui.label("エンコーダプリセット");
                                    egui::ComboBox::from_id_salt("simplepre")
                                        .selected_text(opts.iter().find(|o| o.0 == cur.as_str()).map(|o| o.1).unwrap_or(cur.as_str()).to_string())
                                        .show_ui(ui, |ui| {
                                            for (v, l) in &opts {
                                                ui.selectable_value(cur, v.to_string(), *l);
                                            }
                                        });
                                    ui.end_row();
                                    if p.simple_use_advanced {
                                        ui.label("カスタムエンコーダ設定");
                                        ui.add(egui::TextEdit::singleline(&mut p.simple_x264_opts).desired_width(280.0).hint_text("key=value ..."));
                                        ui.end_row();
                                    }
                                }
                            }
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
                            ui.label("リプレイバッファ");
                            ui.checkbox(&mut p.replay_enabled, "リプレイバッファを有効にする");
                            ui.end_row();
                            ui.label("最大リプレイ時間");
                            ui.add(
                                egui::DragValue::new(&mut p.replay_buffer_seconds)
                                    .range(1..=21600)
                                    .suffix(" 秒"),
                            );
                            ui.end_row();
                            ui.label("リプレイバッファの最大メモリ");
                            ui.add(
                                egui::DragValue::new(&mut p.replay_buffer_mb)
                                    .range(1..=65536)
                                    .suffix(" MB"),
                            );
                            ui.end_row();
                            ui.label("出力モード");
                            egui::ComboBox::from_id_salt("outmode")
                                .selected_text(if p.output_mode == "Advanced" { "詳細設定" } else { "基本" })
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(&mut p.output_mode, "Simple".to_string(), "基本");
                                    ui.selectable_value(&mut p.output_mode, "Advanced".to_string(), "詳細設定");
                                });
                            ui.end_row();
                            if p.output_mode != "Advanced" {
                                ui.label("録画品質");
                                let qs = [
                                    ("Stream", "配信と同じ"),
                                    ("Small", "高画質、ファイルサイズ中"),
                                    ("HQ", "区別がつかない品質、ファイルサイズ大"),
                                    ("Lossless", "ロスレス品質、ファイルサイズ特大"),
                                ];
                                egui::ComboBox::from_id_salt("recq")
                                    .selected_text(qs.iter().find(|q| q.0 == p.rec_quality).map(|q| q.1).unwrap_or("配信と同じ"))
                                    .show_ui(ui, |ui| {
                                        for (v, l) in qs {
                                            ui.selectable_value(&mut p.rec_quality, v.to_string(), l);
                                        }
                                    });
                                ui.end_row();
                                if p.rec_quality != "Stream" {
                                    ui.label("録画エンコーダ");
                                    let cur = VideoEncoder::from_obs_id(&p.rec_encoder);
                                    egui::ComboBox::from_id_salt("recenc")
                                        .selected_text(cur.label())
                                        .show_ui(ui, |ui| {
                                            for e in VideoEncoder::ALL {
                                                if ui.selectable_label(cur == e, e.label()).clicked() {
                                                    p.rec_encoder = e.obs_id().to_string();
                                                }
                                            }
                                        });
                                    ui.end_row();
                                }
                            } else {
                                ui.label("録画の種類");
                                ui.horizontal(|ui| {
                                    ui.radio_value(&mut p.ff.enabled, false, "標準");
                                    ui.radio_value(&mut p.ff.enabled, true, "カスタム出力 (FFmpeg)");
                                });
                                ui.end_row();
                                if p.ff.enabled {
                                    let f = &mut p.ff;
                                    ui.label("");
                                    ui.colored_label(Color32::YELLOW, "カスタム出力 (FFmpeg) は保護機能なしで提供されています。\n録画種別 \"標準\" の使用を検討してください。");
                                    ui.end_row();
                                    ui.label("FFmpeg出力の種類");
                                    ui.horizontal(|ui| {
                                        ui.radio_value(&mut f.to_file, true, "ファイルに出力");
                                        ui.radio_value(&mut f.to_file, false, "URLに出力");
                                    });
                                    ui.end_row();
                                    if f.to_file {
                                        ui.label("ファイルパス");
                                        ui.horizontal(|ui| {
                                            ui.add(egui::TextEdit::singleline(&mut f.path).desired_width(240.0));
                                            if ui.button("参照").clicked() {
                                                if let Some(d) = rfd::FileDialog::new().pick_folder() {
                                                    f.path = d.display().to_string();
                                                }
                                            }
                                        });
                                        ui.end_row();
                                        ui.label("拡張子");
                                        ui.add(egui::TextEdit::singleline(&mut f.extension).desired_width(80.0));
                                        ui.end_row();
                                    } else {
                                        ui.label("ファイルパス または URL");
                                        ui.add(egui::TextEdit::singleline(&mut f.url).desired_width(280.0));
                                        ui.end_row();
                                    }
                                    ui.label("コンテナフォーマット");
                                    ui.add(egui::TextEdit::singleline(&mut f.format).desired_width(140.0).hint_text("既定 (拡張子から)"));
                                    ui.end_row();
                                    ui.label("マルチプレクサーの設定 (ある場合)");
                                    ui.add(egui::TextEdit::singleline(&mut f.mux_custom).desired_width(280.0).hint_text("key=value ..."));
                                    ui.end_row();
                                    ui.label("映像ビットレート");
                                    ui.add(egui::DragValue::new(&mut f.vbitrate).range(0..=300000).suffix(" Kbps").speed(50));
                                    ui.end_row();
                                    ui.label("キーフレーム間隔 (フレーム)");
                                    ui.add(egui::DragValue::new(&mut f.gop).range(0..=10000));
                                    ui.end_row();
                                    ui.label("映像エンコーダ");
                                    ui.add(egui::TextEdit::singleline(&mut f.vencoder).desired_width(160.0).hint_text("libx264 / h264_nvenc ..."));
                                    ui.end_row();
                                    ui.label("映像エンコーダ設定 (ある場合)");
                                    ui.add(egui::TextEdit::singleline(&mut f.vcustom).desired_width(280.0).hint_text("key=value ..."));
                                    ui.end_row();
                                    ui.label("音声ビットレート");
                                    ui.add(egui::DragValue::new(&mut f.abitrate).range(0..=1536).suffix(" Kbps"));
                                    ui.end_row();
                                    ui.label("音声エンコーダ");
                                    ui.add(egui::TextEdit::singleline(&mut f.aencoder).desired_width(160.0).hint_text("aac / libopus ..."));
                                    ui.end_row();
                                    ui.label("音声エンコーダ設定 (ある場合)");
                                    ui.add(egui::TextEdit::singleline(&mut f.acustom).desired_width(280.0).hint_text("key=value ..."));
                                    ui.end_row();
                                }
                                ui.label("録画エンコーダ");
                                let same = p.rec_encoder == "none" || p.rec_encoder.is_empty();
                                let cur = VideoEncoder::from_obs_id(&p.rec_encoder);
                                egui::ComboBox::from_id_salt("advrecenc")
                                    .selected_text(if same { "(配信エンコーダを使用)" } else { cur.label() })
                                    .show_ui(ui, |ui| {
                                        if ui.selectable_label(same, "(配信エンコーダを使用)").clicked() {
                                            p.rec_encoder = "none".into();
                                        }
                                        for e in VideoEncoder::ALL {
                                            if ui.selectable_label(!same && cur == e, e.label()).clicked() {
                                                p.rec_encoder = e.obs_id().to_string();
                                            }
                                        }
                                    });
                                ui.end_row();
                                if !same {
                                    tuning_rows(ui, &mut p.rec_tuning, cur, "rt");
                                    rescale_row(ui, &mut p.rec_rescale, (p.output_width, p.output_height), "rt");
                                }
                                ui.label("録画の音声トラック");
                                ui.horizontal(|ui| {
                                    for t in 0..6u32 {
                                        let mut on = p.rec_tracks & (1 << t) != 0;
                                        if ui.checkbox(&mut on, (t + 1).to_string()).changed() {
                                            p.rec_tracks ^= 1 << t;
                                            if p.rec_tracks == 0 {
                                                p.rec_tracks = 1 << t; // at least one
                                            }
                                        }
                                    }
                                });
                                ui.end_row();
                                ui.label("自動ファイル分割");
                                ui.checkbox(&mut p.rec_split, "");
                                ui.end_row();
                                if p.rec_split {
                                    let ts = [("Time", "時間で分割"), ("Size", "サイズで分割"), ("Manual", "手動で分割")];
                                    ui.label("");
                                    egui::ComboBox::from_id_salt("split")
                                        .selected_text(ts.iter().find(|t| t.0 == p.rec_split_type).map(|t| t.1).unwrap_or("時間で分割"))
                                        .show_ui(ui, |ui| {
                                            for (v, l) in ts {
                                                ui.selectable_value(&mut p.rec_split_type, v.to_string(), l);
                                            }
                                        });
                                    ui.end_row();
                                    match p.rec_split_type.as_str() {
                                        "Time" => {
                                            ui.label("分割時間");
                                            ui.add(egui::DragValue::new(&mut p.rec_split_time_min).range(1..=1_000_000).suffix(" 分"));
                                            ui.end_row();
                                        }
                                        "Size" => {
                                            ui.label("分割サイズ");
                                            ui.add(egui::DragValue::new(&mut p.rec_split_size_mb).range(20..=8_388_608).suffix(" MB"));
                                            ui.end_row();
                                        }
                                        _ => {}
                                    }
                                }
                            }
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
                                    for f in ["mkv", "hybrid_mp4", "mp4", "mov", "flv", "ts"] {
                                        ui.selectable_value(&mut p.rec_format, f.to_string(), f);
                                    }
                                });
                            ui.end_row();
                            ui.label("");
                            ui.checkbox(&mut p.no_space_filename, "スペースなしのファイル名を生成する");
                            ui.end_row();
                            ui.label("カスタムマルチプレクサ設定");
                            ui.add(egui::TextEdit::singleline(&mut p.mux_custom).desired_width(280.0).hint_text("key=value ..."));
                            ui.end_row();
                        }
                        _ => {
                            const RES: [(u32, u32); 10] = [
                                (3840, 2160), (2560, 1440), (1920, 1080), (1600, 900), (1280, 720),
                                (1080, 1920), (1024, 768), (960, 540), (854, 480), (640, 360),
                            ];
                            let aspect = |w: u32, h: u32| {
                                fn gcd(a: u32, b: u32) -> u32 { if b == 0 { a } else { gcd(b, a % b) } }
                                let g = gcd(w, h).max(1);
                                format!("アスペクト比 {}:{}", w / g, h / g)
                            };
                            for (label, w, h, salt) in [
                                ("基本(キャンバス)解像度", &mut p.base_width, &mut p.base_height, "base"),
                                ("出力(スケーリング)解像度", &mut p.output_width, &mut p.output_height, "outres"),
                            ] {
                                ui.label(label);
                                ui.horizontal(|ui| {
                                    egui::ComboBox::from_id_salt(salt)
                                        .selected_text(format!("{}x{}", *w, *h))
                                        .show_ui(ui, |ui| {
                                            for (rw, rh) in RES {
                                                if ui.selectable_label((*w, *h) == (rw, rh), format!("{rw}x{rh}")).clicked() {
                                                    (*w, *h) = (rw, rh);
                                                }
                                            }
                                        });
                                    ui.add(egui::DragValue::new(w).range(16..=8192));
                                    ui.label("x");
                                    ui.add(egui::DragValue::new(h).range(16..=8192));
                                    ui.weak(aspect(*w, *h));
                                });
                                ui.end_row();
                            }
                            let scaled = (p.base_width, p.base_height) != (p.output_width, p.output_height);
                            ui.label("縮小フィルタ");
                            let sts = [
                                ("bilinear", "バイリニア (最速、拡大縮小時はぼやける)"),
                                ("area", "エリア (超サンプリング、わずかに鮮明)"),
                                ("bicubic", "バイキュービック (鮮明なスケーリング、16 サンプル)"),
                                ("lanczos", "ランチョス (鮮明なスケーリング、36 サンプル)"),
                            ];
                            ui.add_enabled_ui(scaled, |ui| {
                                egui::ComboBox::from_id_salt("st")
                                    .selected_text(sts.iter().find(|x| x.0 == p.scale_type).map(|x| x.1).unwrap_or(sts[2].1))
                                    .show_ui(ui, |ui| {
                                        for (v, l) in sts {
                                            ui.selectable_value(&mut p.scale_type, v.to_string(), l);
                                        }
                                    });
                            });
                            ui.end_row();
                            // OBS FPSType: common / integer / fraction
                            // OBSBasicSettings.ui fpsCommon (GetFPSCommon)
                            const COMMON: [(u32, u32, &str); 10] = [
                                (10, 1, "10"), (20, 1, "20"), (24000, 1001, "24 NTSC"), (25, 1, "25 PAL"),
                                (30000, 1001, "29.97"), (30, 1, "30"), (48, 1, "48"), (50, 1, "50 PAL"),
                                (60000, 1001, "59.94"), (60, 1, "60"),
                            ];
                            let mut ft = p.fps_type.min(2);
                            const TYPES: [&str; 3] = ["FPS 共通値", "FPS 整数値", "FPS 分数値"];
                            ui.label("FPS の種類");
                            egui::ComboBox::from_id_salt("fpst")
                                .selected_text(TYPES[ft as usize])
                                .show_ui(ui, |ui| {
                                    for (i, t) in TYPES.iter().enumerate() {
                                        ui.selectable_value(&mut ft, i as u32, *t);
                                    }
                                });
                            if ft != p.fps_type {
                                p.fps_type = ft;
                                // switching type applies that type's value
                                match ft {
                                    0 => {
                                        let c = COMMON.iter().find(|c| c.2 == p.fps_common).unwrap_or(&COMMON[5]);
                                        (p.fps_num, p.fps_den) = (c.0, c.1);
                                    }
                                    1 => {
                                        p.fps_num = (p.fps_num / p.fps_den.max(1)).clamp(1, 120);
                                        p.fps_den = 1;
                                    }
                                    _ => {}
                                }
                            }
                            ui.end_row();
                            match ft {
                                0 => {
                                    ui.label("FPS 共通値");
                                    egui::ComboBox::from_id_salt("fps")
                                        .selected_text(p.fps_common.clone())
                                        .show_ui(ui, |ui| {
                                            for (n, dd, l) in COMMON {
                                                if ui.selectable_label(p.fps_common == l, l).clicked() {
                                                    p.fps_common = l.to_string();
                                                    p.fps_num = n;
                                                    p.fps_den = dd;
                                                }
                                            }
                                        });
                                }
                                1 => {
                                    ui.label("FPS 整数値");
                                    let mut v = (p.fps_num / p.fps_den.max(1)).clamp(1, 120);
                                    if ui.add(egui::DragValue::new(&mut v).range(1..=120)).changed() || p.fps_den != 1 {
                                        p.fps_num = v;
                                        p.fps_den = 1;
                                    }
                                }
                                _ => {
                                    ui.label("FPS 分数値");
                                    ui.horizontal(|ui| {
                                        ui.label("分子");
                                        ui.add(egui::DragValue::new(&mut p.fps_num).range(1..=1_000_000));
                                        ui.label("分母");
                                        ui.add(egui::DragValue::new(&mut p.fps_den).range(1..=1_000_000));
                                    });
                                }
                            }
                            ui.end_row();
                            ui.label("");
                            ui.label("※ 映像設定は出力中でなければすぐに反映されます（出力中は再起動後）");
                            ui.end_row();
                        }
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
            // service maximums unless "ignore recommended" (whatever tab was open)
            if !d.profile.ignore_recommended && d.profile.stream_service_type == "rtmp_common" {
                if let Some(sv) = d.services.iter().find(|s| s.name == d.profile.stream_service_name) {
                    if let Some(m) = sv.max_video_bitrate {
                        d.profile.video_bitrate_kbps = d.profile.video_bitrate_kbps.min(m);
                        d.profile.stream_tuning.bitrate = d.profile.stream_tuning.bitrate.min(m);
                    }
                    if let Some(m) = sv.max_audio_bitrate {
                        d.profile.audio_bitrate_kbps = d.profile.audio_bitrate_kbps.min(m);
                    }
                }
            }
            // OBS: video settings reset the video right away when no output
            // is active (obs_reset_video); otherwise on restart
            let cur = self.engine.shared.profile.lock().clone();
            let mut live = d.profile.clone();
            let idle = ![
                OutputKind::Streaming,
                OutputKind::Recording,
                OutputKind::ReplayBuffer,
            ]
            .iter()
            .any(|k| self.engine.is_active(*k))
                && !self.engine.virtualcam_active();
            if !idle {
                live.color_format = cur.color_format.clone();
                live.color_space = cur.color_space.clone();
                live.color_range = cur.color_range.clone();
                live.sdr_white_level = cur.sdr_white_level;
                live.hdr_nominal_peak = cur.hdr_nominal_peak;
            }
            if !idle {
                live.base_width = cur.base_width;
                live.base_height = cur.base_height;
                live.output_width = cur.output_width;
                live.output_height = cur.output_height;
                live.fps_num = cur.fps_num;
                live.fps_den = cur.fps_den;
            }
            *self.engine.shared.encoder.lock() = d.encoder;
            live.sample_rate = cur.sample_rate;
            live.channels = cur.channels;
            *self.engine.shared.profile.lock() = live;
            self.general = d.general.clone();
            self.general.save();
            obsr_win::process::set_priority(&self.general.process_priority);
            obsr_win::process::hide_from_capture(self.general.hide_from_capture);
            self.general.apply_hotkey_focus();
            self.general.apply_audio_ducking();
            obsr_core::audio::TRUE_PEAK.store(self.engine.shared.profile.lock().true_peak, std::sync::atomic::Ordering::Relaxed);
            general::apply_theme(ctx, &self.general);
            if let Err(e) = self.paths.save_profile(&d.profile, d.encoder.obs_id()) {
                self.msg(format!("設定を保存できません: {e}"));
            }
        } else if open && !cancel {
            self.settings = Some(d);
        }
    }
}

/// OBS' MultiviewLayout values (subset of multiview.hpp).
const MULTIVIEW_LAYOUTS: [(u32, &str); 4] = [
    (0, "横型・上 (8シーン)"),
    (1, "横型・下 (8シーン)"),
    (4, "横型・上 (4シーン)"),
    (6, "横型・上 (24シーン)"),
];

fn channel_label(c: usize) -> &'static str {
    match c {
        1 => "モノラル",
        3 => "2.1",
        4 => "4.0",
        5 => "4.1",
        6 => "5.1",
        8 => "7.1",
        _ => "ステレオ",
    }
}

fn move_in(v: &mut Vec<String>, name: &str, delta: i32) {
    if let Some(i) = v.iter().position(|x| x == name) {
        let j = (i as i32 + delta).clamp(0, v.len() as i32 - 1) as usize;
        let x = v.remove(i);
        v.insert(j, x);
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.uitest_tick(&ctx);
        self.handle_hotkeys();
        self.sync_frontend();
        self.auto_split_tick();
        self.tools_tick();
        self.scripts_tick();
        self.edit_tick(&ctx);
        self.view_tick(&ctx);
        self.audio_advanced_window(&ctx);
        self.confirm_remove_window(&ctx);
        self.menu_confirm_window(&ctx);
        self.remux_window(&ctx);
        self.missing_files_window(&ctx);
        self.about_window(&ctx);
        self.transition_windows(&ctx);
        self.captions_window(&ctx);
        self.tray_tick(&ctx);
        self.youtube_tick(&ctx);
        self.title_tick(&ctx);
        if self
            .engine
            .shared
            .profile_dirty
            .swap(false, std::sync::atomic::Ordering::Relaxed)
        {
            let p = self.engine.shared.profile.lock().clone();
            let enc = *self.engine.shared.encoder.lock();
            if let Err(e) = self.paths.save_profile(&p, enc.obs_id()) {
                self.msg(format!("プロファイルを保存できません: {e}"));
            }
        }
        self.reconnect_tick();
        // VST editor state -> filter settings (obs-vst saves the chunk)
        for (path, chunk) in obsr_win::vst::take_chunk_updates() {
            self.with_coll(|c| {
                let all = c
                    .sources
                    .iter_mut()
                    .chain(c.global_audio.iter_mut().map(|(_, s)| s));
                for s in all {
                    for f in s.filters.iter_mut().filter(|f| f.id == "vst_filter") {
                        if f.settings.get("plugin_path").and_then(|v| v.as_str())
                            == Some(path.as_str())
                        {
                            f.settings.insert("chunk_data".into(), chunk.clone().into());
                        }
                    }
                }
            });
        }
        if ctx.input(|i| i.viewport().close_requested())
            && !self.exit_confirmed
            && self.general.confirm_on_exit
            && (self.engine.is_active(OutputKind::Streaming)
                || self.engine.is_active(OutputKind::Recording))
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.confirm = Some(None);
        }
        self.confirm_window(&ctx);
        egui::Panel::top("menu").show(ui, |ui| self.menu_bar(ui));
        if self.view.status_bar {
            egui::Panel::bottom("status").show(ui, |ui| self.status_bar(ui));
        }
        if self.dock_reset {
            self.dock_reset = false;
            self.dock_gen += 1;
        }
        let shown: Vec<usize> = (0..5).filter(|i| self.view.docks[*i]).collect();
        if !shown.is_empty() {
            egui::Panel::bottom(format!("docks{}", self.dock_gen))
                .resizable(!self.view.docks_locked)
                .default_size(self.view.dock_height)
                .min_size(160.0)
                .show(ui, |ui| {
                    ui.columns(shown.len(), |cols| {
                        for (col, &d) in cols.iter_mut().zip(&shown) {
                            match d {
                                0 => self.scenes_dock(col),
                                1 => self.sources_dock(col),
                                2 => self.mixer_dock(col),
                                3 => self.transitions_dock(col),
                                _ => self.controls_dock(col),
                            }
                        }
                    });
                });
        }
        if self.view.source_toolbar {
            self.source_toolbar(ui);
        }
        egui::CentralPanel::default().show(ui, |ui| self.preview_panel(ui));
        self.dialogs(&ctx);
        if !self.update_started {
            self.update_started = true;
            if self.general.enable_auto_updates {
                self.check_updates(false);
            }
        }
        self.update_dialog(&ctx);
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

/// Properties of the Text (GDI+) source (obs-text.cpp get_properties).
/// obs_properties_add_font ("font": face, size, flags, style).
fn font_ui(ui: &mut egui::Ui, id: &str, s: &mut serde_json::Map<String, serde_json::Value>) {
    use serde_json::{json, Value};
    let mut font = s
        .get("font")
        .and_then(|v| v.as_object())
        .cloned()
        .unwrap_or_default();
    let before = font.clone();
    let mut face = font
        .get("face")
        .and_then(|v| v.as_str())
        .unwrap_or("Arial")
        .to_string();
    let mut size = font.get("size").and_then(|v| v.as_i64()).unwrap_or(obsr_core::source::text_default_size(id));
    let mut flags = font.get("flags").and_then(|v| v.as_i64()).unwrap_or(0);
    ui.horizontal(|ui| {
        ui.label("フォント");
        if ui.text_edit_singleline(&mut face).changed() {
            font.insert("face".into(), face.clone().into());
        }
        if ui
            .add(egui::DragValue::new(&mut size).range(1..=1024))
            .changed()
        {
            font.insert("size".into(), size.into());
        }
    });
    ui.horizontal(|ui| {
        for (bit, label) in [(1, "太字"), (2, "斜体"), (4, "下線"), (8, "取り消し線")] {
            let mut on = flags & bit != 0;
            if ui.checkbox(&mut on, label).changed() {
                flags ^= bit;
                font.insert("flags".into(), flags.into());
            }
        }
    });
    if font != before {
        font.entry("style").or_insert(json!("Regular"));
        s.insert("font".into(), Value::Object(font));
    }
}

/// text-freetype2 ft2_source_properties, same order and labels.
fn ft2_props(ui: &mut egui::Ui, id: &str, s: &mut serde_json::Map<String, serde_json::Value>) {
    let b = |s: &serde_json::Map<String, serde_json::Value>, k: &str, d: bool| {
        s.get(k).and_then(|v| v.as_bool()).unwrap_or(d)
    };
    font_ui(ui, id, s);
    let mut from_file = b(s, "from_file", false);
    ui.horizontal(|ui| {
        ui.label("テキスト入力モード");
        if ui.radio_value(&mut from_file, false, "マニュアル").changed()
            | ui.radio_value(&mut from_file, true, "ファイルから").changed()
        {
            s.insert("from_file".into(), from_file.into());
        }
    });
    // from_file_modified: show either the file or the text
    if from_file {
        let cur = s.get("text_file").and_then(|v| v.as_str()).unwrap_or("").to_string();
        ui.horizontal(|ui| {
            ui.label("テキストファイル").on_hover_text("UTF-8 または UTF-16");
            ui.label(&cur);
            if ui.button("参照").clicked() {
                if let Some(f) = rfd::FileDialog::new()
                    .add_filter("テキストファイル", &["txt"])
                    .pick_file()
                {
                    s.insert("text_file".into(), f.display().to_string().into());
                }
            }
        });
    } else {
        let mut t = s.get("text").and_then(|v| v.as_str()).unwrap_or("").to_string();
        ui.label("テキスト");
        if ui.text_edit_multiline(&mut t).changed() {
            s.insert("text".into(), t.into());
        }
    }
    for (k, label, d) in [("antialiasing", "アンチエイリアスを有効にする", true), ("log_mode", "チャットログモード", false)] {
        let mut v = b(s, k, d);
        if ui.checkbox(&mut v, label).changed() {
            s.insert(k.into(), v.into());
        }
    }
    let mut lines = s.get("log_lines").and_then(|v| v.as_i64()).unwrap_or(6);
    ui.horizontal(|ui| {
        ui.label("チャットログ行数");
        if ui.add(egui::DragValue::new(&mut lines).range(1..=1000)).changed() {
            s.insert("log_lines".into(), lines.into());
        }
    });
    for (k, label) in [("color1", "色 1"), ("color2", "色 2")] {
        let v = s.get(k).and_then(|v| v.as_i64()).unwrap_or(0xFFFF_FFFF) as u32;
        let mut c = Color32::from_rgba_unmultiplied(v as u8, (v >> 8) as u8, (v >> 16) as u8, (v >> 24) as u8);
        ui.horizontal(|ui| {
            ui.label(label);
            if ui.color_edit_button_srgba(&mut c).changed() {
                let [r, g, bl, a] = c.to_srgba_unmultiplied();
                let packed = (a as u32) << 24 | (bl as u32) << 16 | (g as u32) << 8 | r as u32;
                s.insert(k.into(), (packed as i64).into());
            }
        });
    }
    for (k, label) in [("outline", "輪郭"), ("drop_shadow", "影をつける")] {
        let mut v = b(s, k, false);
        if ui.checkbox(&mut v, label).changed() {
            s.insert(k.into(), v.into());
        }
    }
    let mut cw = s.get("custom_width").and_then(|v| v.as_i64()).unwrap_or(0);
    ui.horizontal(|ui| {
        ui.label("カスタムテキスト幅");
        if ui.add(egui::DragValue::new(&mut cw).range(0..=4096)).changed() {
            s.insert("custom_width".into(), cw.into());
        }
    });
    let mut ww = b(s, "word_wrap", false);
    if ui.checkbox(&mut ww, "折り返し表示").changed() {
        s.insert("word_wrap".into(), ww.into());
    }
}

fn text_props(ui: &mut egui::Ui, id: &str, s: &mut serde_json::Map<String, serde_json::Value>) {
    if id.starts_with("text_ft2") {
        return ft2_props(ui, id, s);
    }
    let mut from_file = s
        .get("read_from_file")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if ui
        .checkbox(&mut from_file, "ファイルから読み取り")
        .changed()
    {
        s.insert("read_from_file".into(), from_file.into());
    }
    if from_file {
        let cur = s
            .get("file")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        ui.horizontal(|ui| {
            ui.label(if cur.is_empty() {
                "（未選択）"
            } else {
                &cur
            });
            if ui.button("参照").clicked() {
                if let Some(f) = rfd::FileDialog::new()
                    .add_filter("テキスト", &["txt"])
                    .pick_file()
                {
                    s.insert("file".into(), f.display().to_string().into());
                }
            }
        });
    } else {
        let mut t = s
            .get("text")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        ui.label("テキスト");
        if ui.text_edit_multiline(&mut t).changed() {
            s.insert("text".into(), t.into());
        }
    }
    font_ui(ui, id, s);
    let color_row = |ui: &mut egui::Ui,
                     s: &mut serde_json::Map<String, serde_json::Value>,
                     ck: &str,
                     ok: &str,
                     label: &str,
                     dc: i64,
                     dop: i64| {
        ui.horizontal(|ui| {
            ui.label(label);
            let v = s.get(ck).and_then(|v| v.as_i64()).unwrap_or(dc) as u32;
            let mut c = Color32::from_rgb(
                (v & 0xff) as u8,
                (v >> 8 & 0xff) as u8,
                (v >> 16 & 0xff) as u8,
            );
            if ui.color_edit_button_srgba(&mut c).changed() {
                let [r, g, b, _] = c.to_srgba_unmultiplied();
                s.insert(
                    ck.into(),
                    (((b as u32) << 16 | (g as u32) << 8 | r as u32) as i64).into(),
                );
            }
            let mut op = s.get(ok).and_then(|v| v.as_i64()).unwrap_or(dop);
            if ui
                .add(egui::Slider::new(&mut op, 0..=100).text("不透明度"))
                .changed()
            {
                s.insert(ok.into(), op.into());
            }
        });
    };
    color_row(ui, s, "color", "opacity", "色", 0xFFFFFF, 100);
    color_row(ui, s, "bk_color", "bk_opacity", "背景色", 0, 0);
    let mut align = s
        .get("align")
        .and_then(|v| v.as_str())
        .unwrap_or("left")
        .to_string();
    egui::ComboBox::from_label("配置")
        .selected_text(match align.as_str() {
            "center" => "中央",
            "right" => "右",
            _ => "左",
        })
        .show_ui(ui, |ui| {
            for (v, l) in [("left", "左"), ("center", "中央"), ("right", "右")] {
                if ui.selectable_label(align == v, l).clicked() {
                    align = v.into();
                    s.insert("align".into(), v.into());
                }
            }
        });
    let mut outline = s.get("outline").and_then(|v| v.as_bool()).unwrap_or(false);
    if ui.checkbox(&mut outline, "輪郭").changed() {
        s.insert("outline".into(), outline.into());
    }
    if outline {
        let mut sz = s.get("outline_size").and_then(|v| v.as_i64()).unwrap_or(2);
        if ui
            .add(egui::Slider::new(&mut sz, 1..=20).text("輪郭のサイズ"))
            .changed()
        {
            s.insert("outline_size".into(), sz.into());
        }
        color_row(
            ui,
            s,
            "outline_color",
            "outline_opacity",
            "輪郭の色",
            0xFFFFFF,
            100,
        );
    }
    let bget = |s: &serde_json::Map<String, serde_json::Value>, k: &str, d: bool| {
        s.get(k).and_then(|v| v.as_bool()).unwrap_or(d)
    };
    let mut g = bget(s, "gradient", false);
    if ui.checkbox(&mut g, "グラデーション").changed() {
        s.insert("gradient".into(), g.into());
    }
    if g {
        color_row(
            ui,
            s,
            "gradient_color",
            "gradient_opacity",
            "グラデーションの色",
            0xFFFFFF,
            100,
        );
        let mut dir = s
            .get("gradient_dir")
            .and_then(|v| v.as_f64())
            .unwrap_or(90.0);
        if ui
            .add(egui::Slider::new(&mut dir, 0.0..=360.0).text("グラデーションの方向"))
            .changed()
        {
            s.insert("gradient_dir".into(), dir.into());
        }
    }
    let mut va = s
        .get("valign")
        .and_then(|v| v.as_str())
        .unwrap_or("top")
        .to_string();
    egui::ComboBox::from_label("垂直方向の配置")
        .selected_text(match va.as_str() {
            "center" => "中央",
            "bottom" => "下",
            _ => "上",
        })
        .show_ui(ui, |ui| {
            for (v, l) in [("top", "上"), ("center", "中央"), ("bottom", "下")] {
                if ui.selectable_label(va == v, l).clicked() {
                    va = v.into();
                    s.insert("valign".into(), v.into());
                }
            }
        });
    let tr = s.get("transform").and_then(|v| v.as_i64()).unwrap_or(0);
    let trs = ["なし", "大文字", "小文字", "先頭を大文字"];
    egui::ComboBox::from_label("テキストの変換")
        .selected_text(trs[tr.clamp(0, 3) as usize])
        .show_ui(ui, |ui| {
            for (i, l) in trs.iter().enumerate() {
                if ui.selectable_label(tr == i as i64, *l).clicked() {
                    s.insert("transform".into(), (i as i64).into());
                }
            }
        });
    for (k, l, d) in [
        ("vertical", "縦書き", false),
        ("antialiasing", "アンチエイリアス", true),
    ] {
        let mut v = bget(s, k, d);
        if ui.checkbox(&mut v, l).changed() {
            s.insert(k.into(), v.into());
        }
    }
    let mut cl = bget(s, "chatlog", false);
    if ui.checkbox(&mut cl, "チャットログモード").changed() {
        s.insert("chatlog".into(), cl.into());
    }
    if cl {
        let mut n = s.get("chatlog_lines").and_then(|v| v.as_i64()).unwrap_or(6);
        if ui
            .add(egui::Slider::new(&mut n, 1..=1000).text("チャットの行数制限"))
            .changed()
        {
            s.insert("chatlog_lines".into(), n.into());
        }
    }
    let mut ext = bget(s, "extents", false);
    if ui
        .checkbox(&mut ext, "テキスト領域のサイズを指定")
        .changed()
    {
        s.insert("extents".into(), ext.into());
    }
    if ext {
        for (k, l) in [("extents_cx", "幅"), ("extents_cy", "高さ")] {
            let mut v = s.get(k).and_then(|v| v.as_i64()).unwrap_or(100);
            ui.horizontal(|ui| {
                ui.label(l);
                if ui
                    .add(egui::DragValue::new(&mut v).range(1..=8192))
                    .changed()
                {
                    s.insert(k.into(), v.into());
                }
            });
        }
        let mut w = bget(s, "extents_wrap", true);
        if ui.checkbox(&mut w, "折り返し").changed() {
            s.insert("extents_wrap".into(), w.into());
        }
    }
}

/// Settings > Hotkeys (OBSBasicSettings::LoadHotkeySettings): frontend
/// hotkeys go to the profile, scene / audio-source hotkeys into the
/// collection's per-source "hotkeys" like OBS.
/// Advanced output encoder properties as settings grid rows.
/// "出力をリスケール" row (advanced output).
fn rescale_row(ui: &mut egui::Ui, v: &mut Option<(u32, u32)>, out: (u32, u32), salt: &str) {
    ui.label("出力をリスケール");
    ui.horizontal(|ui| {
        let mut on = v.is_some();
        if ui.checkbox(&mut on, "").changed() {
            *v = on.then_some(out);
        }
        if let Some((w, h)) = v.as_mut() {
            egui::ComboBox::from_id_salt(format!("{salt}rs"))
                .selected_text(format!("{w}x{h}"))
                .show_ui(ui, |ui| {
                    for (rw, rh) in [(3840, 2160), (2560, 1440), (1920, 1080), (1600, 900), (1280, 720), (1080, 1920), (854, 480), (640, 360)] {
                        if ui.selectable_label((*w, *h) == (rw, rh), format!("{rw}x{rh}")).clicked() {
                            (*w, *h) = (rw, rh);
                        }
                    }
                });
            ui.add(egui::DragValue::new(w).range(2..=16384));
            ui.label("x");
            ui.add(egui::DragValue::new(h).range(2..=16384));
        }
    });
    ui.end_row();
}

fn tuning_rows(ui: &mut egui::Ui, t: &mut obsr_core::profile::EncoderTuning, enc: VideoEncoder, salt: &str) {
    let x264 = enc == VideoEncoder::X264;
    let rcs: &[&str] = if x264 { &["CBR", "VBR", "CRF"] } else { &["CBR", "VBR", "CQP"] };
    if !rcs.contains(&t.rate_control.as_str()) {
        t.rate_control = "CBR".into();
    }
    ui.label("レート制御");
    egui::ComboBox::from_id_salt(format!("{salt}rc"))
        .selected_text(t.rate_control.clone())
        .show_ui(ui, |ui| {
            for r in rcs {
                ui.selectable_value(&mut t.rate_control, r.to_string(), *r);
            }
        });
    ui.end_row();
    if t.constant_quality() {
        ui.label(if x264 { "CRF" } else { "CQ レベル" });
        ui.add(egui::DragValue::new(&mut t.cq).range(0..=51));
        ui.end_row();
    } else {
        ui.label("ビットレート");
        ui.add(egui::DragValue::new(&mut t.bitrate).range(50..=300000).suffix(" Kbps").speed(50));
        ui.end_row();
        if t.rate_control == "VBR" {
            ui.label("最大ビットレート");
            ui.add(egui::DragValue::new(&mut t.max_bitrate).range(0..=300000).suffix(" Kbps").speed(50));
            ui.end_row();
        }
    }
    ui.label("キーフレーム間隔 (0=自動)");
    ui.add(egui::DragValue::new(&mut t.keyint_sec).range(0..=20).suffix(" 秒"));
    ui.end_row();
    let presets: Vec<(&str, &str)> = match enc {
        VideoEncoder::X264 => ["ultrafast", "superfast", "veryfast", "faster", "fast", "medium", "slow", "slower", "veryslow", "placebo"]
            .iter()
            .map(|p| (*p, *p))
            .collect(),
        VideoEncoder::QsvH264 => vec![("veryfast", "速度"), ("medium", "バランス"), ("veryslow", "品質")],
        VideoEncoder::AmfH264 => vec![("speed", "速度"), ("balanced", "バランス"), ("quality", "品質")],
        _ => vec![
            ("p1", "P1: 最速 (最低品質)"),
            ("p2", "P2: より速い"),
            ("p3", "P3: 速い"),
            ("p4", "P4: 中"),
            ("p5", "P5: 遅い (高品質)"),
            ("p6", "P6: より遅い"),
            ("p7", "P7: 最も遅い (最高品質)"),
        ],
    };
    ui.label("プリセット");
    egui::ComboBox::from_id_salt(format!("{salt}pre"))
        .selected_text(presets.iter().find(|p| p.0 == t.preset).map(|p| p.1).unwrap_or("(既定)"))
        .show_ui(ui, |ui| {
            ui.selectable_value(&mut t.preset, String::new(), "(既定)");
            for (v, l) in &presets {
                ui.selectable_value(&mut t.preset, v.to_string(), *l);
            }
        });
    ui.end_row();
    let profiles: &[&str] = match enc {
        VideoEncoder::NvencHevc => &["main", "main10"],
        VideoEncoder::NvencAv1 => &["main"],
        _ => &["baseline", "main", "high"],
    };
    ui.label("プロファイル");
    egui::ComboBox::from_id_salt(format!("{salt}prof"))
        .selected_text(if t.profile.is_empty() { "(既定)".to_string() } else { t.profile.clone() })
        .show_ui(ui, |ui| {
            ui.selectable_value(&mut t.profile, String::new(), "(既定)");
            for p in profiles {
                ui.selectable_value(&mut t.profile, p.to_string(), *p);
            }
        });
    ui.end_row();
    ui.label("B フレーム (-1=既定)");
    ui.add(egui::DragValue::new(&mut t.bframes).range(-1..=4));
    ui.end_row();
}

fn hotkeys_tab(
    ui: &mut egui::Ui,
    d: &mut SettingsDraft,
    coll: &parking_lot::Mutex<SceneCollection>,
    dirty: &mut bool,
    script_hk: &[(String, String, String)],
    script_keys: &parking_lot::Mutex<
        std::collections::HashMap<String, Vec<obsr_core::hotkey::KeyCombo>>,
    >,
) {
    const SCRIPT: &str = "\u{2}script";
    use obsr_core::hotkey::{
        bindings_json, parse_bindings, KeyCombo, KeyState, FRONTEND_HOTKEYS, SCENE_HOTKEYS,
        SOURCE_HOTKEYS_AUDIO, SOURCE_HOTKEYS_GAME, SOURCE_HOTKEYS_MEDIA,
    };
    // record a key press
    if let Some((target, name)) = d.capturing.clone() {
        if let Some(key) = obsr_win::hotkeys::pressed_key() {
            let ks = obsr_win::hotkeys::AsyncKeys;
            let combo = KeyCombo {
                key,
                shift: ks.shift(),
                control: ks.control(),
                alt: ks.alt(),
                command: ks.command(),
            };
            if combo.key == "OBS_KEY_ESCAPE" {
                // Esc cancels, like OBS' hotkey edit
            } else if target == SCRIPT {
                script_keys.lock().insert(name.clone(), vec![combo]);
            } else if target.is_empty() {
                d.profile.hotkeys.insert(
                    name.clone(),
                    serde_json::json!({"bindings": [combo.to_json()]}).to_string(),
                );
            } else {
                let mut c = coll.lock();
                let src = if c.sources.iter().any(|s| s.name == target) {
                    c.source_mut(&target)
                } else {
                    c.global_audio
                        .iter_mut()
                        .find(|(_, s)| s.name == target)
                        .map(|(_, s)| s)
                };
                if let Some(src) = src {
                    let h = src
                        .extra
                        .entry("hotkeys")
                        .or_insert_with(|| serde_json::json!({}));
                    if let Some(o) = h.as_object_mut() {
                        o.insert(name.clone(), bindings_json(&[combo]));
                    }
                    *dirty = true;
                }
            }
            d.capturing = None;
        }
    }
    // OBSBasicSettings hotkeyFilterSearch ("絞り込み": action / source name)
    // and hotkeyFilterInput ("ホットキーで絞り込み": the bound key)
    let fid = egui::Id::NULL.with("obsr_hk_filter");
    let kid = egui::Id::NULL.with("obsr_hk_filter_key");
    let mut filter: String = ui.data(|x| x.get_temp(fid)).unwrap_or_default();
    let mut kfilter: String = ui.data(|x| x.get_temp(kid)).unwrap_or_default();
    ui.horizontal(|ui| {
        ui.label("絞り込み");
        ui.add(egui::TextEdit::singleline(&mut filter).desired_width(200.0));
        ui.label("ホットキーで絞り込み");
        ui.add(egui::TextEdit::singleline(&mut kfilter).desired_width(140.0));
        if ui.button("リセット").clicked() {
            filter.clear();
            kfilter.clear();
        }
    });
    ui.data_mut(|x| {
        x.insert_temp(fid, filter.clone());
        x.insert_temp(kid, kfilter.clone());
    });
    let filter = filter.to_lowercase();
    let kfilter = kfilter.to_lowercase();
    let row = |ui: &mut egui::Ui,
               d: &mut SettingsDraft,
               target: &str,
               name: &str,
               label: &str,
               cur: Vec<KeyCombo>|
     -> bool {
        if !filter.is_empty() && !label.to_lowercase().contains(&filter) && !target.to_lowercase().contains(&filter) {
            return false;
        }
        if !kfilter.is_empty() {
            let keys = cur.iter().map(|k| k.label()).collect::<Vec<_>>().join(" ").to_lowercase();
            if !keys.contains(&kfilter) {
                return false;
            }
        }
        let mut clear = false;
        ui.horizontal(|ui| {
            ui.add_sized([220.0, 18.0], egui::Label::new(label));
            let capturing = d
                .capturing
                .as_ref()
                .map(|(t, n)| t == target && n == name)
                .unwrap_or(false);
            let text = if capturing {
                "キーを押してください…".to_string()
            } else if cur.is_empty() {
                "（なし）".to_string()
            } else {
                cur.iter().map(|k| k.label()).collect::<Vec<_>>().join(", ")
            };
            if ui
                .add_sized([200.0, 18.0], egui::Button::new(text))
                .clicked()
            {
                d.capturing = Some((target.to_string(), name.to_string()));
            }
            if ui.small_button("✖").on_hover_text("クリア").clicked() {
                clear = true;
            }
        });
        clear
    };
    egui::ScrollArea::vertical()
        .max_height(420.0)
        .show(ui, |ui| {
            if !script_hk.is_empty() {
                // obs_hotkey_register_frontend from scripts
                ui.strong("スクリプト");
                for (id, _name, desc) in script_hk {
                    let cur = script_keys.lock().get(id).cloned().unwrap_or_default();
                    if row(ui, d, SCRIPT, id, desc, cur) {
                        script_keys.lock().remove(id);
                    }
                }
                ui.separator();
            }
            ui.strong("全般");
            for (name, label) in FRONTEND_HOTKEYS {
                let cur = d
                    .profile
                    .hotkeys
                    .get(*name)
                    .and_then(|j| serde_json::from_str::<serde_json::Value>(j).ok())
                    .map(|v| parse_bindings(v.get("bindings")))
                    .unwrap_or_default();
                if row(ui, d, "", name, label, cur) {
                    d.profile.hotkeys.remove(*name);
                }
            }
            // quick transitions (OBSBasic.QuickTransition.<id>)
            let qts: Vec<(String, String)> = coll
                .lock()
                .extra
                .get("quick_transitions")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|q| {
                            let id = q["id"].as_i64()?;
                            let n = q["name"].as_str().unwrap_or("");
                            let l = if q["fade_to_black"].as_bool().unwrap_or(false) {
                                format!("クイックトランジション: {n} (黒へフェード)")
                            } else {
                                format!("クイックトランジション: {n}")
                            };
                            Some((format!("OBSBasic.QuickTransition.{id}"), l))
                        })
                        .collect()
                })
                .unwrap_or_default();
            for (name, label) in &qts {
                let cur = d
                    .profile
                    .hotkeys
                    .get(name)
                    .and_then(|j| serde_json::from_str::<serde_json::Value>(j).ok())
                    .map(|v| parse_bindings(v.get("bindings")))
                    .unwrap_or_default();
                if row(ui, d, "", name, label, cur) {
                    d.profile.hotkeys.remove(name);
                }
            }
            let srcs: Vec<(
                String,
                bool,
                bool,
                serde_json::Map<String, serde_json::Value>,
                String,
            )> = {
                let c = coll.lock();
                c.sources
                    .iter()
                    .chain(c.global_audio.iter().map(|(_, s)| s))
                    .filter(|s| {
                        s.has_audio()
                            || matches!(s.kind, SourceKind::Scene)
                            || matches!(s.id.as_str(), "game_capture" | "ffmpeg_source" | "vlc_source")
                    })
                    .map(|s| {
                        (
                            s.name.clone(),
                            matches!(s.kind, SourceKind::Scene),
                            s.has_audio(),
                            s.extra.clone(),
                            s.id.clone(),
                        )
                    })
                    .collect()
            };
            for (name, is_scene, audio, extra, sid) in srcs {
                ui.separator();
                ui.strong(&name);
                let hk = extra
                    .get("hotkeys")
                    .and_then(|v| v.as_object())
                    .cloned()
                    .unwrap_or_default();
                let base: &[(&str, &str)] = if is_scene {
                    SCENE_HOTKEYS
                } else if audio {
                    SOURCE_HOTKEYS_AUDIO
                } else {
                    &[]
                };
                let mut list: Vec<(String, String)> =
                    base.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
                match sid.as_str() {
                    "game_capture" => list.extend(SOURCE_HOTKEYS_GAME.iter().map(|(a, b)| (a.to_string(), b.to_string()))),
                    "ffmpeg_source" | "vlc_source" => list.extend(SOURCE_HOTKEYS_MEDIA.iter().map(|(a, b)| (a.to_string(), b.to_string()))),
                    x if x.starts_with("slideshow") => list.extend(obsr_core::hotkey::SOURCE_HOTKEYS_SLIDESHOW.iter().map(|(a, b)| (a.to_string(), b.to_string()))),
                    _ => {}
                }
                if is_scene {
                    // obs-scene.c: per item show / hide hotkeys
                    let items: Vec<(i64, String)> = coll
                        .lock()
                        .scene(&name)
                        .map(|sc| sc.items.iter().map(|i| (i.id, i.source.clone())).collect())
                        .unwrap_or_default();
                    for (id, src) in items {
                        list.push((format!("libobs.show_scene_item.{id}"), format!("'{src}' を表示")));
                        list.push((format!("libobs.hide_scene_item.{id}"), format!("'{src}' を非表示")));
                    }
                }
                for (k, label) in &list {
                    let k = &k.as_str();
                    if row(ui, d, &name, k, label, parse_bindings(hk.get(*k))) {
                        let mut g = coll.lock();
                        let c = &mut *g;
                        if let Some(s) = c
                            .sources
                            .iter_mut()
                            .chain(c.global_audio.iter_mut().map(|(_, s)| s))
                            .find(|s| s.name == name)
                        {
                            if let Some(o) =
                                s.extra.get_mut("hotkeys").and_then(|v| v.as_object_mut())
                            {
                                o.remove(*k);
                            }
                        }
                        *dirty = true;
                    }
                }
                if audio {
                    // push-to-mute / push-to-talk enable + delay (advanced audio)
                    ui.horizontal(|ui| {
                        for (en, delay, l) in [
                            (
                                "push-to-mute",
                                "push-to-mute-delay",
                                "プッシュ・トゥ・ミュート有効",
                            ),
                            (
                                "push-to-talk",
                                "push-to-talk-delay",
                                "プッシュ・トゥ・トーク有効",
                            ),
                        ] {
                            let mut on = extra.get(en).and_then(|v| v.as_bool()).unwrap_or(false);
                            let mut ms = extra.get(delay).and_then(|v| v.as_i64()).unwrap_or(0);
                            let a = ui.checkbox(&mut on, l).changed();
                            let b = ui
                                .add(egui::DragValue::new(&mut ms).range(0..=5000).suffix(" ms"))
                                .changed();
                            if a || b {
                                let mut g = coll.lock();
                                let c = &mut *g;
                                if let Some(s) = c
                                    .sources
                                    .iter_mut()
                                    .chain(c.global_audio.iter_mut().map(|(_, s)| s))
                                    .find(|s| s.name == name)
                                {
                                    s.extra.insert(en.into(), on.into());
                                    s.extra.insert(delay.into(), ms.into());
                                }
                                *dirty = true;
                            }
                        }
                    });
                }
            }
        });
}

/// Generic properties view (obs_properties for unknown kinds): edits the
/// settings object by value type; nested objects/arrays as JSON text.
fn generic_settings_editor(
    ui: &mut egui::Ui,
    s: &mut serde_json::Map<String, serde_json::Value>,
    new_key: &mut String,
) {
    use serde_json::Value;
    let mut remove = None;
    egui::Grid::new("generic_props")
        .num_columns(3)
        .striped(true)
        .show(ui, |ui| {
            let keys: Vec<String> = s.keys().cloned().collect();
            for k in keys {
                ui.label(&k);
                let v = s.get_mut(&k).unwrap();
                match v {
                    Value::Bool(b) => {
                        ui.checkbox(b, "");
                    }
                    Value::Number(n) => {
                        if let Some(i) = n.as_i64() {
                            let mut x = i;
                            if ui.add(egui::DragValue::new(&mut x)).changed() {
                                *v = x.into();
                            }
                        } else {
                            let mut x = n.as_f64().unwrap_or(0.0);
                            if ui.add(egui::DragValue::new(&mut x).speed(0.01)).changed() {
                                *v = x.into();
                            }
                        }
                    }
                    Value::String(t) => {
                        ui.text_edit_singleline(t);
                    }
                    other => {
                        let mut t = serde_json::to_string(other).unwrap_or_default();
                        if ui.text_edit_singleline(&mut t).changed() {
                            if let Ok(nv) = serde_json::from_str::<Value>(&t) {
                                *other = nv;
                            }
                        }
                    }
                }
                if ui.small_button("🗑").clicked() {
                    remove = Some(k.clone());
                }
                ui.end_row();
            }
        });
    if let Some(k) = remove {
        s.remove(&k);
    }
    ui.horizontal(|ui| {
        ui.label("キーを追加");
        ui.text_edit_singleline(new_key);
        for (l, v) in [
            ("文字列", Value::String(String::new())),
            ("数値", Value::from(0)),
            ("真偽", Value::Bool(false)),
        ] {
            if ui.small_button(l).clicked() && !new_key.is_empty() {
                s.insert(std::mem::take(new_key), v);
            }
        }
    });
}

/// Media controls bar for the selected media source (OBS MediaControls).
/// Media controls (MediaControls): clicking the duration toggles the
/// countdown display (MediaControlsCountdownTimer). Returns true when toggled.
pub(crate) fn media_controls(
    ui: &mut egui::Ui,
    m: &obsr_win::mf_media::MediaCtl,
    countdown: &mut bool,
) -> bool {
    let mut toggled = false;
    use obsr_win::mf_media::state;
    use std::sync::atomic::Ordering::Relaxed;
    let fmt = |ms: i64| {
        let s = ms.max(0) / 1000;
        format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    };
    ui.horizontal(|ui| {
        let st = m.state();
        let playing = st == state::PLAYING;
        if ui
            .button(if playing { "⏸" } else { "▶" })
            .on_hover_text(if playing { "一時停止" } else { "再生" })
            .clicked()
        {
            m.play_pause(playing);
        }
        if ui.button("⏹").on_hover_text("停止").clicked() {
            m.stop();
        }
        if ui.button("⟲").on_hover_text("再始動").clicked() {
            m.restart();
        }
        // MediaControls: previous / next for playlists, slide counter
        // instead of the seek bar for slide shows
        if m.queue.load(Relaxed) {
            if ui.button("⏮").on_hover_text("プレイリスト内の前").clicked() {
                m.previous();
            }
            if ui.button("⏭").on_hover_text("プレイリスト内の次").clicked() {
                m.next();
            }
            let total = m.slide_total.load(Relaxed);
            if total > 0 {
                ui.label(format!("{} / {}", m.slide.load(Relaxed) + 1, total));
            } else {
                ui.label("- / -");
            }
            return;
        }
        let dur = m.duration_ms.load(Relaxed);
        let mut cur = m.cursor_ms.load(Relaxed) as f64;
        ui.label(fmt(cur as i64));
        let w = (ui.available_width() - 70.0).max(50.0);
        ui.spacing_mut().slider_width = w;
        let r = ui.add_enabled(
            dur > 0,
            egui::Slider::new(&mut cur, 0.0..=dur.max(1) as f64).show_value(false),
        );
        if r.drag_stopped() || (r.changed() && !r.dragged()) {
            m.seek(cur as i64);
        }
        let t = if *countdown {
            format!("-{}", fmt(dur - cur as i64))
        } else {
            fmt(dur)
        };
        if ui
            .add(egui::Label::new(t).sense(egui::Sense::click()))
            .on_hover_text("クリックで残り時間表示を切り替え")
            .clicked()
        {
            *countdown = !*countdown;
            toggled = true;
        }
    });
    ui.ctx()
        .request_repaint_after(std::time::Duration::from_millis(250));
    toggled
}

#[derive(Clone, Default)]
enum UpdateState {
    #[default]
    Idle,
    Checking,
    Latest,
    Available(obsr_core::updater::Release),
    Error(String),
}
