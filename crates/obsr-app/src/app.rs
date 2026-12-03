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
use obsr_win::engine::PreviewFrame;
use obsr_win::ffmpeg_out::VideoEncoder;
use obsr_win::hotkeys::Hotkeys;
use obsr_win::{camera, capture, wasapi};
use obsr_win::{Engine, OutputKind};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

mod collections;
mod docks;
mod editops;
mod projector;
mod remux;
mod scripts;
mod setpages;
mod settings;
mod tools;
mod transform;
mod undo;
mod wizard;

/// Log to %APPDATA%\obs-rust\logs\obs-rust.log (previous run kept as .prev.log)
/// and show a dialog on crash, so problems on real machines can be diagnosed.
fn log_dir() -> std::path::PathBuf {
    std::path::PathBuf::from(std::env::var("APPDATA").unwrap_or_else(|_| ".".into()))
        .join("obs-rust")
        .join("logs")
}

fn init_logging() {
    let dir = log_dir();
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

/// Started with --safe-mode (Help → セーフモードで再起動): scripts, the
/// WebSocket server and VST plugins stay off, like OBS' safe mode.
pub(crate) fn safe_mode() -> bool {
    static S: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *S.get_or_init(|| std::env::args().any(|a| a == "--safe-mode"))
}

/// Crash reports folder (like obs-studio/crashes).
pub(crate) fn crash_dir() -> std::path::PathBuf {
    log_dir()
        .parent()
        .map(|p| p.join("crashes"))
        .unwrap_or_else(|| "crashes".into())
}

fn install_crash_handler() {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let dir = crash_dir();
        let _ = std::fs::create_dir_all(&dir);
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let bt = std::backtrace::Backtrace::force_capture();
        let thread = std::thread::current().name().unwrap_or("?").to_string();
        let _ = std::fs::write(
            dir.join(format!("Crash {t}.txt")),
            format!(
                "OBS_Rust {} crash report\nthread: {thread}\n{info}\n\n{bt}\n",
                env!("CARGO_PKG_VERSION")
            ),
        );
        log::error!("panic: {info}");
        prev(info);
    }));
}

pub fn run() -> eframe::Result {
    init_logging();
    install_crash_handler();
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(if safe_mode() {
                "OBS_Rust - セーフモード"
            } else {
                "OBS_Rust"
            })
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
/// Same order as OBS' menu on a Japanese system.
const ADDABLE: &[(&str, &str)] = &[
    ("decklink-input", "Blackmagic デバイス"),
    (
        "wasapi_process_output_capture",
        "アプリケーション音声キャプチャ (ベータ)",
    ),
    ("window_capture", "ウィンドウキャプチャ"),
    ("game_capture", "ゲームキャプチャ"),
    ("scene", "シーン"),
    ("text_gdiplus_v3", "テキスト (GDI+)"),
    ("browser_source", "ブラウザ"),
    ("ffmpeg_source", "メディアソース"),
    ("dshow_input", "映像キャプチャデバイス"),
    ("image_source", "画像"),
    ("slideshow_v2", "画像スライドショー"),
    ("monitor_capture", "画面キャプチャ"),
    ("color_source_v3", "色ソース"),
    ("wasapi_input_capture", "音声入力キャプチャ"),
    ("asio_input_capture", "ASIO 入力キャプチャ"),
    ("wasapi_output_capture", "音声出力キャプチャ"),
];

/// Fixed hotkey actions (id, label). Scene switches are "scene:<name>".
/// Local IP addresses for Settings → Advanced → Network → Bind to IP.
fn local_ips() -> Vec<String> {
    // the address used for outbound traffic, plus loopback (no extra crate needed)
    let mut v = Vec::new();
    if let Ok(s) = std::net::UdpSocket::bind("0.0.0.0:0") {
        if s.connect("8.8.8.8:80").is_ok() {
            if let Ok(a) = s.local_addr() {
                v.push(a.ip().to_string());
            }
        }
    }
    v
}

/// Frontend hotkeys (OBSBasic::InitHotkeys), labelled with OBS' strings.
const HOTKEY_ACTIONS: &[(&str, &str)] = &[
    ("stream_start", "Basic.Main.StartStreaming"),
    ("stream_stop", "Basic.Main.StopStreaming"),
    ("stream_force_stop", "Basic.Main.ForceStopStreaming"),
    ("record_start", "Basic.Main.StartRecording"),
    ("record_stop", "Basic.Main.StopRecording"),
    ("pause", "Basic.Main.PauseRecording"),
    ("unpause", "Basic.Main.UnpauseRecording"),
    ("split_file", "Basic.Main.SplitFile"),
    ("replay_start", "Basic.Main.StartReplayBuffer"),
    ("replay_stop", "Basic.Main.StopReplayBuffer"),
    ("replay_save", "Basic.Main.SaveReplay"),
    ("vcam_start", "Basic.Main.StartVirtualCam"),
    ("vcam_stop", "Basic.Main.StopVirtualCam"),
    ("preview_enable", "Basic.Main.PreviewConextMenu.Enable"),
    ("preview_disable", "Basic.Main.Preview.Disable"),
    ("studio_enable", "Basic.EnablePreviewProgramMode"),
    ("studio_disable", "Basic.DisablePreviewProgramMode"),
    ("transition", "Transition"),
    ("reset_stats", "Basic.Stats.ResetStats"),
    ("screenshot", "Screenshot"),
    ("screenshot_source", "Screenshot.SourceHotkey"),
    // toggles (this app's older bindings stay usable)
    ("stream", "配信開始/停止"),
    ("record", "録画開始/停止"),
    ("replay", "リプレイバッファ開始/停止"),
    ("studio", "スタジオモード切替"),
];

/// Label of a hotkey action shown in Settings → Hotkeys (OBS' wording).
fn hotkey_label(action: &str) -> String {
    if let Some((_, l)) = HOTKEY_ACTIONS.iter().find(|(a, _)| *a == action) {
        return crate::locale::tr(l).to_string();
    }
    let (kind, rest) = action.split_once(':').unwrap_or((action, ""));
    match kind {
        "scene" => format!("{rest}: {}", crate::locale::tr("Basic.Hotkeys.SelectScene")),
        "script" => scripts::SCRIPT_HOTKEYS
            .lock()
            .ok()
            .and_then(|v| v.iter().find(|h| h.0 == rest).map(|h| h.1.clone()))
            .unwrap_or_else(|| rest.to_string()),
        "mute" => format!("{rest}: ミュート"),
        "unmute" => format!("{rest}: ミュート解除"),
        "ptm" => format!("{rest}: プッシュ・トゥ・ミュート"),
        "ptt" => format!("{rest}: プッシュ・トゥ・トーク"),
        "show" | "hide" => {
            let (scene, src) = rest.split_once('/').unwrap_or((rest, ""));
            format!(
                "{scene}: '{src}' を{}",
                if kind == "show" {
                    "表示"
                } else {
                    "非表示"
                }
            )
        }
        _ => action.to_string(),
    }
}

struct Drag {
    item: i64,
    start_pos: Vec2,
    start_canvas: Vec2,
    mode: DragMode,
    /// The item when the drag began (handles work from this state).
    start: Option<obsr_core::SceneItem>,
}

/// What a preview drag does (OBSBasicPreview: move / stretch / crop / rotate).
#[derive(Clone, Copy, PartialEq)]
enum DragMode {
    Move,
    /// Handle position in box units (0, 0.5, 1).
    Stretch(f32, f32),
    Crop(f32, f32),
    Rotate,
}

const HANDLES: [(f32, f32); 8] = [
    (0.0, 0.0),
    (0.5, 0.0),
    (1.0, 0.0),
    (1.0, 0.5),
    (1.0, 1.0),
    (0.5, 1.0),
    (0.0, 1.0),
    (0.0, 0.5),
];

/// Port of OBSBasicPreview::StretchItem / CropItem / RotateItem, computed
/// from the item as it was when the drag started.
fn handle_drag(
    start: &obsr_core::SceneItem,
    mode: DragMode,
    cp: Vec2,
    start_cp: Vec2,
    shift: bool,
) -> obsr_core::SceneItem {
    let mut it = start.clone();
    let (w, h) = (start.last_width, start.last_height);
    let Some(inv) = start.box_transform.inverse() else {
        return it;
    };
    let uv = inv.apply(cp);
    let anchor_of = |hx: f32, hy: f32| {
        Vec2::new(
            if hx == 0.5 { 0.5 } else { 1.0 - hx },
            if hy == 0.5 { 0.5 } else { 1.0 - hy },
        )
    };
    match mode {
        DragMode::Move => {}
        DragMode::Stretch(hx, hy) => {
            let mut fx = if hx == 1.0 {
                uv.x
            } else if hx == 0.0 {
                1.0 - uv.x
            } else {
                1.0
            };
            let mut fy = if hy == 1.0 {
                uv.y
            } else if hy == 0.0 {
                1.0 - uv.y
            } else {
                1.0
            };
            if hx != 0.5 && hy != 0.5 && !shift {
                // corners keep the aspect ratio (Shift frees it), like OBS
                let f = if (fx - 1.0).abs() > (fy - 1.0).abs() {
                    fx
                } else {
                    fy
                };
                fx = f;
                fy = f;
            }
            if fx.abs() < 0.001 {
                fx = 0.001;
            }
            if fy.abs() < 0.001 {
                fy = 0.001;
            }
            if it.bounds_type == BoundsType::None {
                it.scale = Vec2::new(it.scale.x * fx, it.scale.y * fy);
            } else {
                it.bounds = Vec2::new(
                    (it.bounds.x * fx).abs().max(1.0),
                    (it.bounds.y * fy).abs().max(1.0),
                );
            }
            let a = anchor_of(hx, hy);
            let before = start.box_transform.apply(a);
            it.update_transform(w, h);
            let after = it.box_transform.apply(a);
            it.pos = Vec2::new(it.pos.x + before.x - after.x, it.pos.y + before.y - after.y);
        }
        DragMode::Crop(hx, hy) => {
            let cw = w.saturating_sub(start.crop.left + start.crop.right) as f32;
            let ch = h.saturating_sub(start.crop.top + start.crop.bottom) as f32;
            let clampc = |v: f32, max: f32| v.round().clamp(0.0, max.max(0.0)) as u32;
            if hx == 0.0 {
                it.crop.left = clampc(
                    start.crop.left as f32 + uv.x * cw,
                    (w - start.crop.right) as f32 - 1.0,
                );
            } else if hx == 1.0 {
                it.crop.right = clampc(
                    start.crop.right as f32 + (1.0 - uv.x) * cw,
                    (w - start.crop.left) as f32 - 1.0,
                );
            }
            if hy == 0.0 {
                it.crop.top = clampc(
                    start.crop.top as f32 + uv.y * ch,
                    (h - start.crop.bottom) as f32 - 1.0,
                );
            } else if hy == 1.0 {
                it.crop.bottom = clampc(
                    start.crop.bottom as f32 + (1.0 - uv.y) * ch,
                    (h - start.crop.top) as f32 - 1.0,
                );
            }
            let a = anchor_of(hx, hy);
            let before = start.box_transform.apply(a);
            it.update_transform(w, h);
            let after = it.box_transform.apply(a);
            it.pos = Vec2::new(it.pos.x + before.x - after.x, it.pos.y + before.y - after.y);
        }
        DragMode::Rotate => {
            let c = start.box_transform.apply(Vec2::new(0.5, 0.5));
            let a0 = (start_cp.y - c.y).atan2(start_cp.x - c.x);
            let a1 = (cp.y - c.y).atan2(cp.x - c.x);
            let mut rot = start.rot + (a1 - a0).to_degrees();
            if shift {
                rot = (rot / 15.0).round() * 15.0;
            } else {
                // snap near multiples of 45 degrees
                let r45 = (rot / 45.0).round() * 45.0;
                if (rot - r45).abs() < 2.0 {
                    rot = r45;
                }
            }
            it.rot = rot.rem_euclid(360.0);
            it.update_transform(w, h);
            let after = it.box_transform.apply(Vec2::new(0.5, 0.5));
            it.pos = Vec2::new(it.pos.x + c.x - after.x, it.pos.y + c.y - after.y);
        }
    }
    it
}

struct SettingsDraft {
    profile: Profile,
    /// basic.ini as loaded (switching output modes re-reads that mode's keys)
    ini: Option<obsr_core::profile::Ini>,
    /// Settings → Audio devices: DesktopAudioDevice1/2, AuxAudioDevice1..4 ("disabled" / id)
    global_audio: [String; 6],
    /// meter decay rate index (fast/medium/slow), peak meter type
    meters: (i32, i32),
    out_tab: u8,
    adapter: i32,
    adapters: Vec<String>,
    local_ips: Vec<String>,
    monitoring: String,
    hotkeys: Vec<(String, String)>,
    websocket: crate::paths::WebSocketConfig,
    general: crate::paths::GeneralSettings,
    hotkey_filter: String,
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
    /// Ctrl+click multi-selection in the sources list (for grouping).
    multi_sel: Vec<i64>,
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
    // ---- OBS main window state
    dock_widths: [f32; 5],
    dock_height: f32,
    left_width: f32,
    /// Preview zoom (None = scale to window).
    preview_zoom: Option<f32>,
    preview_scale: f32,
    dock_visible: [bool; 5],
    docks_locked: bool,
    show_dock_toolbars: bool,
    show_context_bar: bool,
    show_source_icons: bool,
    show_status_bar: bool,
    always_on_top: bool,
    preview_locked: bool,
    about: bool,
    adv_audio: bool,
    stats_window: bool,
    multiview: bool,
    clipboard: Option<String>,
    /// the copied item (paste keeps its transform)
    clip_item: Option<obsr_core::SceneItem>,
    transform_clip: Option<obsr_core::SceneItem>,
    /// "出力サイズ変更 (ソースサイズ)" waiting for confirmation
    resize_output_to: Option<(u32, u32)>,
    /// browser source being interacted with, and its view texture
    interact: Option<String>,
    /// restart requested: Some(true) = into safe mode
    restart_safe: Option<bool>,
    missing_files: Option<Vec<(String, String, String)>>,
    interact_tex: Option<(Option<TextureHandle>, u64)>,
    filter_clipboard: Option<Vec<Filter>>,
    ctx_item: Option<i64>,
    mixer_menu: Option<String>,
    popup_pos: Pos2,
    cpu: docks::CpuMeter,
    target_fps: f64,
    title: String,
    ws: Option<obsr_core::websocket::WebSocketServer>,
    program_projector: bool,
    /// scene / source / preview projectors
    projs: Vec<projector::Proj>,
    next_proj: u64,
    thumbs: std::collections::HashMap<String, (TextureHandle, u64)>,
    opened_dialogs: std::collections::HashSet<String>,
    tools: tools::Tools,
    scripts_open: bool,
    scripts: scripts::Scripts,
    wizard: wizard::Wizard,
    undo: undo::Undo,
    remux: remux::Remux,
    /// ヘルプ → ログ → 現在のログを表示 (text, last read)
    log_viewer: Option<(String, Option<Instant>)>,
    /// open custom browser docks by uuid
    browser_docks: std::collections::HashMap<String, obsr_win::browser::BrowserWindow>,
    /// カスタムブラウザドック dialog: (title, url) rows being edited
    browser_docks_edit: Option<Vec<(String, String, String)>>,
    update_result: Arc<std::sync::Mutex<Option<String>>>,
    update_found: Arc<std::sync::Mutex<Option<wizard::UpdateInfo>>>,
    profile_name: String,
    transform_dialog: bool,
    prompt: Option<(collections::Prompt, String)>,
    /// (is profile, name) awaiting "削除の確認".
    remove_confirm: Option<(bool, String)>,
    general: crate::paths::GeneralSettings,
    /// Pending confirmation (OBS' "配信開始？" etc.): (output, starting).
    confirm: Option<(OutputKind, bool)>,
    exit_confirm: bool,
    exit_confirmed: bool,
    /// mixer meters: per source/channel (shown dB, held peak, hold start)
    meter_state: std::collections::HashMap<String, Vec<(f32, f32, Instant)>>,
    meter_time: Option<Instant>,
    /// HDR preview child window and the main window handle
    hdr_child: isize,
    main_hwnd: isize,
    page_state: Option<PageState>,
    page_active: std::collections::HashSet<String>,
    page_visible: std::collections::HashSet<String>,
    hidden_from_capture: Option<bool>,
    /// Settings → General → System tray
    tray: Option<obsr_win::tray::Tray>,
    tray_menu_at: Option<Instant>,
    tray_first_frame: bool,
    /// Outputs started automatically with the stream.
    auto_started: Vec<OutputKind>,
    /// Source as it was when its properties opened (キャンセル restores it).
    props_orig: Option<Source>,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        crate::theme::apply(&cc.egui_ctx);
        egui_extras::install_image_loaders(&cc.egui_ctx);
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
        obsr_win::d3d::ADAPTER_IDX.store(paths.load_adapter(), Ordering::Relaxed);
        {
            let g = paths.load_general();
            obsr_win::engine::LOW_LATENCY_AUDIO.store(g.low_latency_audio, Ordering::Relaxed);
            obsr_win::wasapi::DISABLE_DUCKING.store(g.disable_ducking, Ordering::Relaxed);
            obsr_win::browser::HW_ACCEL.store(g.browser_hwaccel, Ordering::Relaxed);
            obsr_win::vst::DISABLED.store(safe_mode(), Ordering::Relaxed);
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
            multi_sel: Vec::new(),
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
            dock_widths: docks::DEFAULT_DOCK_WIDTHS,
            dock_height: docks::DEFAULT_DOCK_HEIGHT,
            left_width: docks::DEFAULT_LEFT_WIDTH,
            preview_zoom: None,
            preview_scale: 1.0,
            dock_visible: [true; 5],
            docks_locked: false,
            show_dock_toolbars: true,
            show_context_bar: true,
            show_source_icons: true,
            show_status_bar: true,
            always_on_top: false,
            preview_locked: false,
            about: false,
            adv_audio: false,
            stats_window: false,
            multiview: false,
            clipboard: None,
            clip_item: None,
            transform_clip: None,
            resize_output_to: None,
            interact: None,
            restart_safe: None,
            missing_files: None,
            interact_tex: None,
            filter_clipboard: None,
            ctx_item: None,
            mixer_menu: None,
            popup_pos: Pos2::ZERO,
            cpu: docks::CpuMeter::new(),
            target_fps: 0.0,
            title: String::new(),
            ws: None,
            program_projector: false,
            projs: Vec::new(),
            next_proj: 1,
            thumbs: Default::default(),
            opened_dialogs: Default::default(),
            tools: Default::default(),
            scripts_open: false,
            scripts: Default::default(),
            wizard: Default::default(),
            undo: Default::default(),
            remux: Default::default(),
            log_viewer: None,
            browser_docks: Default::default(),
            browser_docks_edit: None,
            update_result: Default::default(),
            update_found: Default::default(),
            profile_name: String::new(),
            transform_dialog: false,
            prompt: None,
            remove_confirm: None,
            general: Default::default(),
            confirm: None,
            hidden_from_capture: None,
            exit_confirm: false,
            exit_confirmed: false,
            meter_state: std::collections::HashMap::new(),
            meter_time: None,
            hdr_child: 0,
            main_hwnd: 0,
            page_state: None,
            page_active: Default::default(),
            page_visible: Default::default(),
            tray: None,
            tray_menu_at: None,
            tray_first_frame: true,
            auto_started: Vec::new(),
            props_orig: None,
        };
        app.profile_name = app.paths.profile_name();
        app.general = app.paths.load_general();
        crate::theme::set_appearance(app.general.font_scale, app.general.density);
        app.open_saved_projectors();
        if app.general.auto_updates {
            app.check_updates_with(false);
        }
        app.whats_new(false);
        app.install_browser_api();
        app.check_missing_files(false);
        crate::theme::request(&app.general.theme);
        if app.general.priority != "Normal" {
            obsr_win::engine::set_process_priority(&app.general.priority);
        }
        if app.general.open_stats_on_startup {
            app.stats_window = true;
        }
        let wsc = app.paths.load_websocket();
        app.apply_websocket(&wsc);
        // used by the UI screenshot CI job
        if std::env::args().any(|a| a == "--open-settings") {
            app.open_settings();
        }
        {
            let p = app.engine.shared.profile.lock();
            app.target_fps = p.fps_num as f64 / p.fps_den.max(1) as f64;
        }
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
        let hold: Vec<bool> = binds
            .iter()
            .map(|(a, _)| a.starts_with("ptt:") || a.starts_with("ptm:"))
            .collect();
        // push-to-talk sources are silent until their key is held
        {
            let mut fm = self.engine.shared.forced_mute.lock();
            fm.clear();
            for (a, _) in &binds {
                if let Some(src) = a.strip_prefix("ptt:") {
                    fm.insert(src.to_string());
                }
            }
        }
        let mut hk = Hotkeys::start(binds.iter().map(|(_, c)| c.clone()).collect(), hold);
        if !hk.failed.is_empty() {
            self.msg(format!(
                "登録できなかったホットキー: {}",
                hk.failed.join(", ")
            ));
        }
        let rx = std::mem::replace(&mut hk.events, std::sync::mpsc::channel().1);
        let weak: Weak<Engine> = Arc::downgrade(&self.engine);
        let actions: Vec<String> = binds.iter().map(|(a, _)| a.clone()).collect();
        let focus_mode = self.general.hotkey_focus.clone();
        std::thread::spawn(move || {
            while let Ok((i, pressed)) = rx.recv() {
                let Some(engine) = weak.upgrade() else { break };
                // Advanced → hotkey focus behaviour
                if focus_mode != "NeverDisableHotkeys" {
                    let focused = app_focused();
                    if (focus_mode == "DisableHotkeysInFocus") == focused {
                        continue;
                    }
                }
                let Some(action) = actions.get(i) else {
                    continue;
                };
                if let Some(src) = action.strip_prefix("ptt:") {
                    let mut fm = engine.shared.forced_mute.lock();
                    if pressed {
                        fm.remove(src);
                    } else {
                        fm.insert(src.to_string());
                    }
                } else if let Some(src) = action.strip_prefix("ptm:") {
                    let mut fm = engine.shared.forced_mute.lock();
                    if pressed {
                        fm.insert(src.to_string());
                    } else {
                        fm.remove(src);
                    }
                } else if let Some(n) = action.strip_prefix("script:") {
                    engine
                        .shared
                        .script_hotkey_events
                        .lock()
                        .push((n.to_string(), pressed));
                } else if pressed {
                    run_action(&engine, action);
                }
            }
        });
        self._hotkeys = Some(hk);
    }

    /// "OBS_Rust 0.1.0 - プロファイル: X - シーン: Y" like OBS' title bar.
    fn update_title(&mut self, ctx: &egui::Context) {
        use crate::locale::tr;
        let coll = self.engine.shared.collection.lock().name.clone();
        let t = format!(
            "OBS_Rust {} - {}: {} - {}: {}",
            env!("CARGO_PKG_VERSION"),
            tr("TitleBar.Profile"),
            self.profile_name,
            tr("TitleBar.Scenes"),
            coll
        );
        if t != self.title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(t.clone()));
            self.title = t;
        }
    }

    /// (Re)start the obs-websocket server with the given settings.
    fn apply_websocket(&mut self, cfg: &crate::paths::WebSocketConfig) {
        self.ws = None;
        if !cfg.enabled || safe_mode() {
            return;
        }
        let backend = Arc::new(obsr_win::engine::WebSocketBackend::new(self.engine.clone()));
        match obsr_core::websocket::WebSocketServer::start(
            backend,
            obsr_core::websocket::ServerConfig {
                port: cfg.port,
                password: (cfg.auth && !cfg.password.is_empty()).then(|| cfg.password.clone()),
            },
        ) {
            Ok(s) => self.ws = Some(s),
            Err(e) => self.msg(format!(
                "WebSocket サーバーを開始できません（ポート {}）: {e}",
                cfg.port
            )),
        }
    }

    fn msg(&mut self, m: impl Into<String>) {
        self.message = Some((m.into(), Instant::now()));
    }

    fn with_coll<R>(&mut self, f: impl FnOnce(&mut SceneCollection) -> R) -> R {
        self.dirty = true;
        let mut c = self.engine.shared.collection.lock();
        self.undo.before_change(&c);
        f(&mut c)
    }

    pub(super) fn undo_redo(&mut self, redo: bool) {
        let mut c = self.engine.shared.collection.lock();
        let ok = if redo {
            self.undo.redo(&mut c)
        } else {
            self.undo.undo(&mut c)
        };
        drop(c);
        if ok {
            self.dirty = true;
            self.selected_item = None;
            self.multi_sel.clear();
        }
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

    /// Start/stop button: asks first when the General settings say so.
    fn toggle_output(&mut self, kind: OutputKind) {
        let active = self.engine.is_active(kind);
        let warn = match (kind, active) {
            (OutputKind::Streaming, false) => self.general.warn_start_stream,
            (OutputKind::Streaming, true) => self.general.warn_stop_stream,
            (OutputKind::Recording, true) => self.general.warn_stop_record,
            _ => false,
        };
        if warn {
            self.confirm = Some((kind, !active));
        } else {
            self.toggle_output_now(kind);
        }
    }

    fn toggle_output_now(&mut self, kind: OutputKind) {
        let was = self.engine.is_active(kind);
        self.toggle_output_inner(kind);
        if kind != OutputKind::Streaming {
            return;
        }
        let g = self.general.clone();
        let now = self.engine.is_active(kind);
        if !was && now {
            // 配信時に自動的に録画する / リプレイバッファを開始する
            self.auto_started.clear();
            if g.record_when_streaming && !self.engine.is_active(OutputKind::Recording) {
                self.toggle_output_inner(OutputKind::Recording);
                self.auto_started.push(OutputKind::Recording);
            }
            let rb = self.engine.shared.profile.lock().replay_buffer_enabled;
            if rb && g.replay_when_streaming && !self.engine.is_active(OutputKind::ReplayBuffer) {
                self.toggle_output_inner(OutputKind::ReplayBuffer);
                self.auto_started.push(OutputKind::ReplayBuffer);
            }
        } else if was && !now {
            for k in std::mem::take(&mut self.auto_started) {
                let keep = match k {
                    OutputKind::Recording => g.keep_recording,
                    _ => g.keep_replay,
                };
                if !keep && self.engine.is_active(k) {
                    self.toggle_output_inner(k);
                }
            }
        }
    }

    fn toggle_output_inner(&mut self, kind: OutputKind) {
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

    fn import_collection(&mut self) {
        if let Some(f) = rfd::FileDialog::new()
            .set_directory(crate::paths::obs_root().join("basic").join("scenes"))
            .add_filter("JSON", &["json"])
            .pick_file()
        {
            match SceneCollection::load(&f) {
                Ok(c) => {
                    // imported as its own collection (OBS' Import), then switched to
                    let name = if c.name.is_empty() {
                        f.file_stem()
                            .map(|s| s.to_string_lossy().into_owned())
                            .unwrap_or_default()
                    } else {
                        c.name.clone()
                    };
                    let stem = self.paths.new_collection_stem(&name);
                    if let Err(e) = c.save(&self.paths.collection_path(&stem)) {
                        self.msg(e.to_string());
                        return;
                    }
                    self.switch_collection(&stem, &name);
                    self.msg(format!("読み込みました: {}", f.display()));
                }
                Err(e) => self.msg(format!("読み込み失敗: {e}")),
            }
        }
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
        let mut keys: Vec<String> = Vec::new();
        {
            let c = self.engine.shared.collection.lock();
            for s in &c.scene_order {
                keys.push(format!("scene:{s}"));
            }
            // per-source hotkeys (obs_source hotkeys): audio sources and scene items
            let audio: Vec<String> = c
                .global_audio
                .iter()
                .map(|(_, s)| s.name.clone())
                .chain(
                    c.sources
                        .iter()
                        .filter(|s| s.has_audio())
                        .map(|s| s.name.clone()),
                )
                .collect();
            for a in audio {
                for k in ["mute", "unmute", "ptm", "ptt"] {
                    keys.push(format!("{k}:{a}"));
                }
            }
            if let Ok(v) = scripts::SCRIPT_HOTKEYS.lock() {
                for (n, _) in v.iter() {
                    keys.push(format!("script:{n}"));
                }
            }
            for sc in &c.scene_order {
                if let Some(scene) = c.scene(sc) {
                    for it in &scene.items {
                        for k in ["show", "hide"] {
                            let key = format!("{k}:{sc}/{}", it.source);
                            if !keys.contains(&key) {
                                keys.push(key);
                            }
                        }
                    }
                }
            }
        }
        for k in keys {
            let v = find(&k);
            hotkeys.push((k, v));
        }
        let profile = self.engine.shared.profile.lock().clone();
        let global_audio: [String; 6] = {
            let c = self.engine.shared.collection.lock();
            std::array::from_fn(|i| {
                let key = obsr_core::collection::GLOBAL_AUDIO_KEYS[i];
                c.global_audio
                    .iter()
                    .find(|(k, _)| k == key)
                    .map(|(_, s)| {
                        s.settings
                            .get("device_id")
                            .and_then(|v| v.as_str())
                            .unwrap_or("default")
                            .to_string()
                    })
                    .unwrap_or_else(|| "disabled".into())
            })
        };
        let meters = (
            if profile.meter_decay < 10.0 {
                2
            } else if profile.meter_decay < 20.0 {
                1
            } else {
                0
            },
            profile.peak_meter as i32,
        );
        self.settings = Some(SettingsDraft {
            ini: obsr_core::profile::Ini::load(&self.paths.profile_dir.join("basic.ini")).ok(),
            global_audio,
            meters,
            out_tab: 0,
            adapter: obsr_win::d3d::ADAPTER_IDX.load(Ordering::Relaxed) as i32,
            adapters: obsr_win::d3d::adapters(),
            local_ips: local_ips(),
            profile,
            monitoring: self.engine.shared.monitoring_device.lock().clone(),
            hotkeys,
            websocket: self.paths.load_websocket(),
            general: self.general.clone(),
            hotkey_filter: String::new(),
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
            use crate::locale::tr;
            let w = ui.available_width();
            let h = ui.available_height();
            let labels = self.general.studio_labels;
            if self.general.portrait_layout {
                // Settings → General → Studio mode → portrait (vertical) layout
                ui.vertical(|ui| {
                    ui.allocate_ui(EVec2::new(w, h / 2.0 - 40.0), |ui| {
                        if labels {
                            ui.vertical_centered(|ui| ui.strong(tr("StudioMode.Preview")));
                        }
                        let t = self.studio_tex.clone();
                        self.canvas_view(ui, t.as_ref(), true);
                    });
                    ui.allocate_ui(EVec2::new(w, 80.0), |ui| {
                        ui.horizontal_centered(|ui| self.studio_controls(ui));
                    });
                    ui.allocate_ui(EVec2::new(w, ui.available_height()), |ui| {
                        if labels {
                            ui.vertical_centered(|ui| ui.strong(tr("StudioMode.Program")));
                        }
                        let t = self.preview.clone();
                        self.canvas_view(ui, t.as_ref(), false);
                    });
                });
                return;
            }
            ui.horizontal(|ui| {
                ui.allocate_ui(EVec2::new(w / 2.0 - 45.0, h), |ui| {
                    if labels {
                        ui.vertical_centered(|ui| ui.strong(tr("StudioMode.Preview")));
                    }
                    let t = self.studio_tex.clone();
                    self.canvas_view(ui, t.as_ref(), true);
                });
                ui.vertical(|ui| {
                    ui.set_width(90.0);
                    ui.add_space((h / 2.0 - 120.0).max(0.0));
                    self.studio_controls(ui);
                });
                ui.allocate_ui(EVec2::new(ui.available_width(), h), |ui| {
                    if labels {
                        ui.vertical_centered(|ui| ui.strong(tr("StudioMode.Program")));
                    }
                    let t = self.preview.clone();
                    self.canvas_view(ui, t.as_ref(), false);
                });
            });
        } else {
            let t = self.preview.clone();
            let area = ui.available_rect_before_wrap();
            let layer = ui.layer_id();
            let start = ui
                .ctx()
                .graphics(|g| g.get(layer).map(|l| l.next_idx().0).unwrap_or(0));
            self.canvas_view(ui, t.as_ref(), true);
            self.update_hdr_preview(ui.ctx(), area, layer, start);
            return;
        }
        self.hide_hdr_preview();
    }

    fn hide_hdr_preview(&mut self) {
        if self.hdr_child != 0 {
            *self.engine.shared.hdr_preview.lock() = None;
            crate::hdrwin::show(self.hdr_child, None);
        }
    }

    /// HDR preview: a child window with an scRGB swap chain over the preview,
    /// drawn by the graphics thread together with the selection overlay.
    /// Hidden while menus or dialogs could be covered by it.
    fn update_hdr_preview(
        &mut self,
        ctx: &egui::Context,
        area: Rect,
        layer: egui::LayerId,
        start: usize,
    ) {
        let use_hdr = self.engine.shared.hdr_active.load(Ordering::Relaxed)
            && self.general.hdr_preview
            && self.engine.shared.preview_enabled.load(Ordering::Relaxed);
        let covered = egui::Popup::is_any_open(ctx)
            || ctx.memory(|m| {
                m.areas().visible_layer_ids().iter().any(|l| {
                    matches!(
                        l.order,
                        egui::Order::Middle | egui::Order::Foreground | egui::Order::Tooltip
                    )
                })
            });
        if !use_hdr || covered || self.main_hwnd == 0 {
            self.hide_hdr_preview();
            return;
        }
        if self.hdr_child == 0 {
            self.hdr_child = crate::hdrwin::create(self.main_hwnd);
            if self.hdr_child == 0 {
                return;
            }
        }
        let ppp = ctx.pixels_per_point();
        let px = |v: f32| v * ppp;
        let (w, h) = (
            px(area.width()).round() as u32,
            px(area.height()).round() as u32,
        );
        let to = |p: Pos2| [px(p.x - area.min.x), px(p.y - area.min.y)];
        let mut img = [0.0f32; 4];
        let mut shapes: Vec<([f32; 4], [f32; 4])> = Vec::new();
        let shapes_src: Vec<egui::Shape> = ctx.graphics(|g| {
            g.get(layer)
                .map(|l| {
                    l.all_entries()
                        .skip(start)
                        .map(|c| c.shape.clone())
                        .collect()
                })
                .unwrap_or_default()
        });
        fn col(c: Color32) -> [f32; 4] {
            [
                c.r() as f32 / 255.0,
                c.g() as f32 / 255.0,
                c.b() as f32 / 255.0,
                1.0,
            ]
        }
        let line = |a: [f32; 2],
                    b: [f32; 2],
                    wdt: f32,
                    c: [f32; 4],
                    out: &mut Vec<([f32; 4], [f32; 4])>| {
            let wdt = wdt.max(1.0);
            if (a[0] - b[0]).abs() < 0.5 || (a[1] - b[1]).abs() < 0.5 {
                let x0 = a[0].min(b[0]) - wdt / 2.0;
                let y0 = a[1].min(b[1]) - wdt / 2.0;
                out.push((
                    [x0, y0, (a[0] - b[0]).abs() + wdt, (a[1] - b[1]).abs() + wdt],
                    c,
                ));
            } else {
                let len = ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt();
                let n = (len / 1.5).ceil() as usize;
                for i in 0..=n {
                    let t = i as f32 / n.max(1) as f32;
                    let x = a[0] + (b[0] - a[0]) * t - wdt / 2.0;
                    let y = a[1] + (b[1] - a[1]) * t - wdt / 2.0;
                    out.push(([x, y, wdt, wdt], c));
                }
            }
        };
        let mut stack = shapes_src;
        while let Some(sh) = stack.pop() {
            match sh {
                egui::Shape::Vec(v) => stack.extend(v),
                egui::Shape::Mesh(m) => {
                    let r = m.calc_bounds();
                    if r.width() > 20.0 {
                        let a = to(r.min);
                        img = [a[0], a[1], px(r.width()), px(r.height())];
                    }
                }
                egui::Shape::LineSegment { points, stroke } => line(
                    to(points[0]),
                    to(points[1]),
                    px(stroke.width),
                    col(stroke.color),
                    &mut shapes,
                ),
                egui::Shape::Path(p) => {
                    let pts = &p.points;
                    for i in 1..pts.len() {
                        line(
                            to(pts[i - 1]),
                            to(pts[i]),
                            px(p.stroke.width),
                            col(match p.stroke.color {
                                egui::epaint::ColorMode::Solid(c) => c,
                                _ => Color32::WHITE,
                            }),
                            &mut shapes,
                        );
                    }
                }
                egui::Shape::Rect(r) => {
                    let rr = r.rect;
                    if r.fill.a() > 200 && rr.width() < 16.0 && rr.height() < 16.0 {
                        let a = to(rr.min);
                        shapes.push(([a[0], a[1], px(rr.width()), px(rr.height())], col(r.fill)));
                    }
                    if r.stroke.width > 0.0 && r.stroke.color.a() > 0 {
                        let c = col(r.stroke.color);
                        let (a, b) = (to(rr.min), to(rr.max));
                        let wd = px(r.stroke.width);
                        line([a[0], a[1]], [b[0], a[1]], wd, c, &mut shapes);
                        line([a[0], b[1]], [b[0], b[1]], wd, c, &mut shapes);
                        line([a[0], a[1]], [a[0], b[1]], wd, c, &mut shapes);
                        line([b[0], a[1]], [b[0], b[1]], wd, c, &mut shapes);
                    }
                }
                egui::Shape::Circle(c) => {
                    let a = to(c.center);
                    let rr = px(c.radius);
                    shapes.push((
                        [a[0] - rr, a[1] - rr, rr * 2.0, rr * 2.0],
                        col(if c.fill.a() > 0 {
                            c.fill
                        } else {
                            c.stroke.color
                        }),
                    ));
                }
                egui::Shape::Text(t) => {
                    // spacing / size labels: drawn with a 3x5 pixel font
                    let r = t.galley.rect.translate(t.pos.to_vec2());
                    let c = col(t.override_text_color.unwrap_or_else(|| {
                        t.galley
                            .job
                            .sections
                            .first()
                            .map(|s| s.format.color)
                            .filter(|c| c.a() > 0)
                            .unwrap_or(t.fallback_color)
                    }));
                    let cell = (px(r.height()) / 7.0).max(1.0).floor();
                    let mut x = to(r.min)[0];
                    let y = to(r.min)[1] + cell;
                    for ch in t.galley.job.text.chars() {
                        if let Some(rows) = tiny_glyph(ch) {
                            for (ry, bits) in rows.iter().enumerate() {
                                for cx in 0..3 {
                                    if bits & (4 >> cx) != 0 {
                                        shapes.push((
                                            [x + cx as f32 * cell, y + ry as f32 * cell, cell, cell],
                                            c,
                                        ));
                                    }
                                }
                            }
                        }
                        x += cell * 4.0;
                    }
                }
                _ => {}
            }
        }
        let rect = (px(area.min.x) as i32, px(area.min.y) as i32, w, h);
        crate::hdrwin::show(self.hdr_child, Some(rect));
        *self.engine.shared.hdr_preview.lock() = Some((self.hdr_child, w, h, img, shapes));
    }

    /// ドック → カスタムブラウザドック (OBSExtraBrowsers)
    fn browser_docks_dialog(&mut self, ctx: &egui::Context) {
        use crate::locale::tr;
        let Some(rows) = &mut self.browser_docks_edit else {
            return;
        };
        let mut opened = std::mem::take(&mut self.opened_dialogs);
        let (closed, ok, cancel) = dialog(
            ctx,
            "extra-browsers",
            tr("ExtraBrowsers"),
            [720.0, 380.0],
            &mut opened,
            true,
            |ui| {
                ui.label(
                    egui::RichText::new(tr("ExtraBrowsers.Info")).color(crate::theme::TEXT_MUTED()),
                );
                ui.add_space(6.0);
                let mut remove = None;
                egui::Grid::new("xb")
                    .num_columns(3)
                    .spacing([8.0, 6.0])
                    .show(ui, |ui| {
                        ui.strong(tr("ExtraBrowsers.DockName"));
                        ui.strong("URL");
                        ui.label("");
                        ui.end_row();
                        for (i, (t, u, _)) in rows.iter_mut().enumerate() {
                            ui.add(egui::TextEdit::singleline(t).desired_width(180.0));
                            ui.add(egui::TextEdit::singleline(u).desired_width(380.0));
                            if ui.button("✖").clicked() {
                                remove = Some(i);
                            }
                            ui.end_row();
                        }
                    });
                if let Some(i) = remove {
                    rows.remove(i);
                }
                if ui.button("+").clicked() {
                    let n = rows.len() as u64;
                    let uuid = format!(
                        "{:016x}-{n}",
                        std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_nanos() as u64)
                            .unwrap_or(n)
                    );
                    rows.push((String::new(), String::new(), uuid));
                }
            },
        );
        self.opened_dialogs = opened;
        if ok {
            let rows: Vec<_> = rows
                .iter()
                .filter(|r| !r.0.trim().is_empty() && !r.1.trim().is_empty())
                .cloned()
                .collect();
            // newly added docks open right away (like OBS)
            for (t, u, id) in &rows {
                let changed = !self
                    .general
                    .browser_docks
                    .iter()
                    .any(|x| &x.2 == id && &x.1 == u && &x.0 == t);
                if changed {
                    self.browser_docks
                        .insert(id.clone(), obsr_win::browser::BrowserWindow::open(t, u));
                }
            }
            self.browser_docks
                .retain(|id, _| rows.iter().any(|r| &r.2 == id));
            self.general.browser_docks = rows;
            self.paths.save_general(&self.general);
        }
        if closed || ok || cancel {
            self.browser_docks_edit = None;
        }
    }

    /// OBSLogViewer: the current log, refreshed every second.
    fn log_viewer_dialog(&mut self, ctx: &egui::Context) {
        let Some((text, last)) = &mut self.log_viewer else {
            return;
        };
        if last.is_none_or(|l| l.elapsed() > Duration::from_secs(1)) {
            *last = Some(Instant::now());
            let t = std::fs::read_to_string(log_dir().join("obs-rust.log")).unwrap_or_default();
            // keep the window light: last 3000 lines
            let lines: Vec<&str> = t.lines().collect();
            *text = lines[lines.len().saturating_sub(3000)..].join("\n");
        }
        let text = text.clone();
        let mut opened = std::mem::take(&mut self.opened_dialogs);
        let (closed, _, _) = dialog(
            ctx,
            "logviewer",
            "ログビューア",
            [900.0, 560.0],
            &mut opened,
            false,
            |ui| {
                ui.horizontal(|ui| {
                    if ui.button("ログファイルの場所を開く").clicked() {
                        let _ = std::process::Command::new("explorer")
                            .arg(log_dir())
                            .spawn();
                    }
                });
                egui::ScrollArea::both()
                    .stick_to_bottom(true)
                    .auto_shrink(false)
                    .show(ui, |ui| {
                        let mut t = text.as_str();
                        ui.add(
                            egui::TextEdit::multiline(&mut t)
                                .code_editor()
                                .desired_width(f32::INFINITY),
                        );
                    });
            },
        );
        self.opened_dialogs = opened;
        if closed {
            self.log_viewer = None;
        }
    }

    /// Studio mode middle column (OBSBasic programOptions): transition
    /// button, quick transitions, T-bar.
    fn studio_controls(&mut self, ui: &mut egui::Ui) {
        use crate::locale::tr;
        let (preview, program, mut quick, transitions) = {
            let c = self.engine.shared.collection.lock();
            (
                c.current_scene.clone(),
                c.current_program_scene.clone(),
                quick_transitions(&c),
                c.transitions
                    .iter()
                    .map(|t| t.name.clone())
                    .collect::<Vec<_>>(),
            )
        };
        let do_transition = |app: &mut App, name: Option<&str>, dur: Option<u32>| {
            app.engine.transition_with(&preview, name, dur);
            if app.general.swap_scenes && preview != program {
                let p = program.clone();
                app.with_coll(|c| {
                    if c.scene(&p).is_some() {
                        c.current_scene = p;
                    }
                });
            }
        };
        if ui
            .add_sized([86.0, 32.0], egui::Button::new(tr("Transition")))
            .clicked()
        {
            do_transition(self, None, None);
        }
        ui.horizontal(|ui| {
            ui.menu_button("⚙", |ui| {
                if ui
                    .checkbox(
                        &mut self.general.swap_scenes,
                        tr("QuickTransitions.SwapScenes"),
                    )
                    .changed()
                {
                    self.paths.save_general(&self.general);
                }
            });
            ui.menu_button("+", |ui| {
                for n in &transitions {
                    if ui.button(n).clicked() {
                        let id = quick.iter().map(|q| q.2).max().unwrap_or(0) + 1;
                        quick.push((n.clone(), 300, id));
                        let q = quick.clone();
                        self.with_coll(|c| store_quick_transitions(c, &q));
                        ui.close();
                    }
                }
            });
        });
        ui.label(egui::RichText::new(tr("QuickTransitions")).small());
        let mut remove = None;
        for (i, (name, dur, _)) in quick.iter_mut().enumerate() {
            let label = if name == "Cut" || name == "カット" {
                name.clone()
            } else {
                format!("{name} ({dur}ms)")
            };
            let r = ui.add_sized([86.0, 24.0], egui::Button::new(label));
            if r.clicked() {
                do_transition(self, Some(name.as_str()), Some(*dur));
            }
            let mut changed = false;
            r.context_menu(|ui| {
                ui.horizontal(|ui| {
                    ui.label(tr("Basic.TransitionDuration"));
                    changed |= ui
                        .add(egui::DragValue::new(dur).range(50..=20000).suffix(" ms"))
                        .changed();
                });
                if ui.button(tr("Remove")).clicked() {
                    remove = Some(i);
                    ui.close();
                }
            });
            if changed {
                let q = quick.clone();
                self.with_coll(|c| store_quick_transitions(c, &q));
                break;
            }
        }
        if let Some(i) = remove {
            quick.remove(i);
            self.with_coll(|c| store_quick_transitions(c, &quick));
        }
        // T-bar (OBS 27+): drag to the end to finish, back to the start to cancel
        ui.add_space(8.0);
        let mut v = self.engine.tbar().unwrap_or(0.0);
        let r = ui.add(
            egui::Slider::new(&mut v, 0.0..=1.0)
                .show_value(false)
                .vertical(),
        );
        if r.dragged() || r.changed() {
            self.engine.set_tbar(Some(v));
        }
        if r.drag_stopped()
            || (!r.dragged()
                && self.engine.tbar().is_some()
                && !ui.ctx().input(|i| i.pointer.any_down()))
        {
            self.engine.set_tbar(None);
        }
    }

    fn canvas_view(&mut self, ui: &mut egui::Ui, tex: Option<&TextureHandle>, editable: bool) {
        let (cw, ch) = {
            let p = self.engine.shared.profile.lock();
            (p.base_width as f32, p.base_height as f32)
        };
        let avail = ui.available_size();
        // OBS keeps a margin around the canvas when scaled to the window
        let fit = ((avail.x - 48.0) / cw).min((avail.y - 20.0) / ch).max(0.01);
        let scale = if editable || !self.studio() {
            self.preview_zoom.unwrap_or(fit)
        } else {
            fit
        };
        if editable {
            self.preview_scale = scale;
        }
        let size = EVec2::new(cw * scale, ch * scale);
        let (outer, _) = ui.allocate_exact_size(avail, Sense::hover());
        let rect = Rect::from_center_size(outer.center(), size);
        let resp = ui.interact(
            rect,
            ui.scope_id().with(("canvas", editable)),
            Sense::click_and_drag(),
        );
        let painter = ui.painter_at(outer);
        painter.rect_filled(outer, 0.0, crate::theme::BG_PREVIEW());
        let preview_on = self.engine.shared.preview_enabled.load(Ordering::Relaxed);
        if editable && !preview_on {
            // OBS: "プレビューは現在無効です" (enable it from the context menu)
            painter.text(
                outer.center(),
                egui::Align2::CENTER_CENTER,
                crate::locale::tr("Basic.Main.PreviewDisabled"),
                egui::FontId::proportional(crate::theme::FONT_BASE()),
                crate::theme::TEXT(),
            );
            resp.context_menu(|ui| {
                if ui
                    .button(crate::locale::tr("Basic.Main.PreviewConextMenu.Enable"))
                    .clicked()
                {
                    self.engine
                        .shared
                        .preview_enabled
                        .store(true, Ordering::Relaxed);
                    ui.close();
                }
            });
            return;
        }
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
        // accessibility colour overrides: selection (red), crop (green), hover/bounds (blue)
        let (sel_red, sel_green, sel_blue) = {
            let g = &self.general;
            let c = |i: usize, d: Color32| {
                if g.a11y_override {
                    let v = g.a11y_colors[i];
                    Color32::from_rgb(
                        (v & 0xff) as u8,
                        (v >> 8 & 0xff) as u8,
                        (v >> 16 & 0xff) as u8,
                    )
                } else {
                    d
                }
            };
            (
                c(0, Color32::from_rgb(255, 64, 64)),
                c(1, Color32::from_rgb(0, 200, 0)),
                c(2, Color32::from_rgb(0, 127, 255)),
            )
        };
        // safe areas (EBU R 95: action safe 3.5 %, graphics safe 5 %, 4:3 safe, centre marks)
        if self.general.safe_areas {
            let st = Stroke::new(1.0, Color32::from_gray(200));
            let inset = |fx: f32, fy: f32| {
                Rect::from_min_max(
                    to_screen(Vec2::new(cw * fx, ch * fy)),
                    to_screen(Vec2::new(cw * (1.0 - fx), ch * (1.0 - fy))),
                )
            };
            painter.rect_stroke(inset(0.035, 0.035), 0.0, st, egui::StrokeKind::Inside);
            painter.rect_stroke(inset(0.05, 0.05), 0.0, st, egui::StrokeKind::Inside);
            let w43 = ch * 4.0 / 3.0 * 0.9;
            let x0 = (cw - w43) / 2.0;
            painter.rect_stroke(
                Rect::from_min_max(
                    to_screen(Vec2::new(x0, ch * 0.05)),
                    to_screen(Vec2::new(x0 + w43, ch * 0.95)),
                ),
                0.0,
                st,
                egui::StrokeKind::Inside,
            );
            let c = to_screen(Vec2::new(cw / 2.0, ch / 2.0));
            let l = 0.02 * ch * scale;
            for (a, b) in [
                (
                    to_screen(Vec2::new(0.0, ch / 2.0)),
                    to_screen(Vec2::new(cw * 0.035, ch / 2.0)),
                ),
                (
                    to_screen(Vec2::new(cw * 0.965, ch / 2.0)),
                    to_screen(Vec2::new(cw, ch / 2.0)),
                ),
                (
                    to_screen(Vec2::new(cw / 2.0, 0.0)),
                    to_screen(Vec2::new(cw / 2.0, ch * 0.035)),
                ),
                (
                    to_screen(Vec2::new(cw / 2.0, ch * 0.965)),
                    to_screen(Vec2::new(cw / 2.0, ch)),
                ),
                (c - EVec2::new(l, 0.0), c + EVec2::new(l, 0.0)),
                (c - EVec2::new(0.0, l), c + EVec2::new(0.0, l)),
            ] {
                painter.line_segment([a, b], st);
            }
        }
        // overflow: outline the parts of items outside the canvas (OverflowAlwaysVisible,
        // or the selected item unless OverflowSelectionHidden), never with OverflowHidden
        if !self.general.overflow_hidden {
            let c = self.engine.shared.collection.lock();
            if let Some(sc) = c.scene(&c.current_scene) {
                for it in sc.items.iter().filter(|i| i.visible) {
                    let sel = Some(it.id) == self.selected_item;
                    if !(self.general.overflow_always
                        || (sel && !self.general.overflow_selection_hidden))
                    {
                        continue;
                    }
                    let (lo, hi) = item_box(it);
                    if lo.x >= 0.0 && lo.y >= 0.0 && hi.x <= cw && hi.y <= ch {
                        continue;
                    }
                    let r = Rect::from_min_max(to_screen(lo), to_screen(hi));
                    painter.rect_filled(r, 0.0, Color32::from_rgba_unmultiplied(128, 128, 128, 24));
                    painter.rect_stroke(
                        r,
                        0.0,
                        Stroke::new(1.0, Color32::from_gray(140)),
                        egui::StrokeKind::Inside,
                    );
                }
            }
        }
        // hover box (blue) like OBS
        if let Some(hp) = resp.hover_pos().filter(|_| self.drag.is_none()) {
            let cp = to_canvas(hp);
            let c = self.engine.shared.collection.lock();
            if let Some(it) = c
                .scene(&c.current_scene)
                .and_then(|s| s.items.iter().rev().find(|i| i.visible && i.contains(cp)))
            {
                if Some(it.id) != self.selected_item {
                    let pts: Vec<Pos2> = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)]
                        .iter()
                        .map(|&(x, y)| to_screen(it.box_transform.apply(Vec2::new(x, y))))
                        .collect();
                    for i in 0..4 {
                        painter
                            .line_segment([pts[i], pts[(i + 1) % 4]], Stroke::new(1.0, sel_blue));
                    }
                }
            }
        }

        // handle under the pointer (selected item only)
        let handle_at = |app: &Self, p: Pos2| -> Option<DragMode> {
            let id = app.selected_item?;
            let c = app.engine.shared.collection.lock();
            let it = c
                .scene(&c.current_scene)?
                .items
                .iter()
                .find(|i| i.id == id)?;
            if it.locked {
                return None;
            }
            let top = to_screen(it.box_transform.apply(Vec2::new(0.5, 0.0)));
            let ctr = to_screen(it.box_transform.apply(Vec2::new(0.5, 0.5)));
            let dir = (top - ctr).normalized();
            if (top + dir * 20.0 - p).length() < 7.0 {
                return Some(DragMode::Rotate);
            }
            for (hx, hy) in HANDLES {
                let q = to_screen(it.box_transform.apply(Vec2::new(hx, hy)));
                if (q - p).length() < 7.0 {
                    return Some(DragMode::Stretch(hx, hy));
                }
            }
            None
        };
        if let Some(p) = ui.ctx().pointer_hover_pos() {
            if resp.hovered() && self.drag.is_none() {
                match handle_at(self, p) {
                    Some(DragMode::Rotate) => ui.ctx().set_cursor_icon(egui::CursorIcon::Grab),
                    Some(DragMode::Stretch(hx, hy)) => ui.ctx().set_cursor_icon(if hx == 0.5 {
                        egui::CursorIcon::ResizeVertical
                    } else if hy == 0.5 {
                        egui::CursorIcon::ResizeHorizontal
                    } else if (hx == 0.0) == (hy == 0.0) {
                        egui::CursorIcon::ResizeNwSe
                    } else {
                        egui::CursorIcon::ResizeNeSw
                    }),
                    _ => {}
                }
            }
        }
        let handle_hit = if resp.drag_started() && !self.preview_locked {
            resp.interact_pointer_pos().and_then(|p| handle_at(self, p))
        } else {
            None
        };
        if let (Some(mode), Some(id), Some(p)) =
            (handle_hit, self.selected_item, resp.interact_pointer_pos())
        {
            let start = {
                let c = self.engine.shared.collection.lock();
                c.scene(&c.current_scene)
                    .and_then(|s| s.items.iter().find(|i| i.id == id))
                    .cloned()
            };
            let alt = ui.input(|i| i.modifiers.alt);
            let mode = match mode {
                DragMode::Stretch(hx, hy) if alt => DragMode::Crop(hx, hy),
                m => m,
            };
            if let Some(st) = start.filter(|s| s.last_width > 0 && s.last_width < 1 << 20) {
                self.drag = Some(Drag {
                    item: id,
                    start_pos: st.pos,
                    start_canvas: to_canvas(p),
                    mode,
                    start: Some(st),
                });
            }
        } else if resp.drag_started() || resp.clicked() {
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
                if resp.drag_started() && !self.preview_locked {
                    self.drag = hit.map(|(id, pos)| Drag {
                        item: id,
                        start_pos: pos,
                        start_canvas: cp,
                        mode: DragMode::Move,
                        start: None,
                    });
                }
            }
        }
        let ctrl = ui.input(|i| i.modifiers.ctrl);
        let shift = ui.input(|i| i.modifiers.shift);
        if let (true, Some(d), Some(p)) = (resp.dragged(), &self.drag, resp.interact_pointer_pos())
        {
            if let (Some(st), m) = (&d.start, d.mode) {
                if m != DragMode::Move {
                    let new = handle_drag(st, m, to_canvas(p), d.start_canvas, shift);
                    let id = d.item;
                    self.with_coll(|c| {
                        let cur = c.current_scene.clone();
                        if let Some(it) = c.scene_mut(&cur).and_then(|s| s.item_mut(id)) {
                            it.pos = new.pos;
                            it.scale = new.scale;
                            it.bounds = new.bounds;
                            it.rot = new.rot;
                            it.crop = new.crop;
                            it.last_width = u32::MAX;
                        }
                    });
                }
            }
        }
        if resp.dragged()
            && self
                .drag
                .as_ref()
                .map(|d| d.mode == DragMode::Move)
                .unwrap_or(false)
        {
            if let (Some(d), Some(p)) = (&self.drag, resp.interact_pointer_pos()) {
                let cp = to_canvas(p);
                let (id, sp, sc) = (d.item, d.start_pos, d.start_canvas);
                let g = self.general.clone();
                let snap_px = g.snap_distance / scale.max(0.01);
                let (cw, ch) = (cw, ch);
                self.with_coll(|c| {
                    let cur = c.current_scene.clone();
                    // other items' boxes for source snapping
                    let others: Vec<(Vec2, Vec2)> = c
                        .scene(&cur)
                        .map(|s| {
                            s.items
                                .iter()
                                .filter(|i| i.id != id && i.visible)
                                .map(|i| item_box(i))
                                .collect()
                        })
                        .unwrap_or_default();
                    if let Some(it) = c.scene_mut(&cur).and_then(|s| s.item_mut(id)) {
                        let mut pos = Vec2::new(sp.x + cp.x - sc.x, sp.y + cp.y - sc.y);
                        if g.snapping && !ctrl {
                            // box of the item at the new position
                            let (bmin, bmax) = item_box(it);
                            let off = Vec2::new(pos.x - it.pos.x, pos.y - it.pos.y);
                            let (lo, hi) = (
                                Vec2::new(bmin.x + off.x, bmin.y + off.y),
                                Vec2::new(bmax.x + off.x, bmax.y + off.y),
                            );
                            let mut xs: Vec<f32> = Vec::new();
                            let mut ys: Vec<f32> = Vec::new();
                            if g.screen_snapping {
                                xs.extend([0.0, cw]);
                                ys.extend([0.0, ch]);
                            }
                            if g.center_snapping {
                                xs.push(cw / 2.0);
                                ys.push(ch / 2.0);
                            }
                            if g.source_snapping {
                                for (a, b) in &others {
                                    xs.extend([a.x, b.x]);
                                    ys.extend([a.y, b.y]);
                                }
                            }
                            let best = |edges: [f32; 3], targets: &[f32]| -> Option<f32> {
                                let mut best: Option<f32> = None;
                                for e in edges {
                                    for t in targets {
                                        let d = t - e;
                                        if d.abs() <= snap_px
                                            && best.map(|b| d.abs() < b.abs()).unwrap_or(true)
                                        {
                                            best = Some(d);
                                        }
                                    }
                                }
                                best
                            };
                            let mid = Vec2::new((lo.x + hi.x) / 2.0, (lo.y + hi.y) / 2.0);
                            let cx = if g.center_snapping { mid.x } else { lo.x };
                            let cy = if g.center_snapping { mid.y } else { lo.y };
                            if let Some(d) = best([lo.x, hi.x, cx], &xs) {
                                pos.x += d;
                            }
                            if let Some(d) = best([lo.y, hi.y, cy], &ys) {
                                pos.y += d;
                            }
                        }
                        it.pos = Vec2::new(pos.x.round(), pos.y.round());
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
                    let red = sel_red;
                    // spacing helpers: distance from the box to the canvas edges
                    if self.general.spacing_helpers && it.rot == 0.0 {
                        let (lo, hi) = item_box(it);
                        let mid = Vec2::new((lo.x + hi.x) / 2.0, (lo.y + hi.y) / 2.0);
                        let col = sel_red.gamma_multiply(0.8);
                        let font = egui::FontId::proportional(crate::theme::FONT_SMALL());
                        let mut guide = |a: Vec2, b: Vec2, d: f32| {
                            if d <= 0.0 {
                                return;
                            }
                            let (pa, pb) = (to_screen(a), to_screen(b));
                            painter.line_segment([pa, pb], Stroke::new(1.0, col));
                            painter.text(
                                pa + (pb - pa) / 2.0 + EVec2::new(4.0, -4.0),
                                egui::Align2::LEFT_BOTTOM,
                                format!("{}px", d.round()),
                                font.clone(),
                                col,
                            );
                        };
                        guide(Vec2::new(0.0, mid.y), Vec2::new(lo.x, mid.y), lo.x);
                        guide(Vec2::new(hi.x, mid.y), Vec2::new(cw, mid.y), cw - hi.x);
                        guide(Vec2::new(mid.x, 0.0), Vec2::new(mid.x, lo.y), lo.y);
                        guide(Vec2::new(mid.x, hi.y), Vec2::new(mid.x, ch), ch - hi.y);
                    }
                    for i in 0..4 {
                        painter.line_segment([pts[i], pts[(i + 1) % 4]], Stroke::new(1.5, red));
                    }
                    if !it.locked {
                        for (hx, hy) in HANDLES {
                            let q = to_screen(it.box_transform.apply(Vec2::new(hx, hy)));
                            painter.rect_filled(
                                Rect::from_center_size(q, EVec2::splat(8.0)),
                                0.0,
                                red,
                            );
                        }
                        // rotation handle above the top edge
                        let top = to_screen(it.box_transform.apply(Vec2::new(0.5, 0.0)));
                        let ctr = to_screen(it.box_transform.apply(Vec2::new(0.5, 0.5)));
                        let dir = (top - ctr).normalized();
                        let rh = top + dir * 20.0;
                        painter.line_segment([top, rh], Stroke::new(1.5, red));
                        painter.circle_filled(rh, 5.0, red);
                    }
                    // crop edges are drawn green, like OBS
                    if it.crop != Crop::default() {
                        let g = sel_green;
                        let sides = [
                            (it.crop.top > 0, 0, 1),
                            (it.crop.right > 0, 1, 2),
                            (it.crop.bottom > 0, 2, 3),
                            (it.crop.left > 0, 3, 0),
                        ];
                        for (on, a, b) in sides {
                            if on {
                                painter.line_segment([pts[a], pts[b]], Stroke::new(1.5, g));
                            }
                        }
                    }
                }
            }
            resp.context_menu(|ui| self.item_menu(ui, id));
        } else {
            // OBS' preview context menu without a selected item
            resp.context_menu(|ui| {
                use crate::locale::tr;
                let scene = self.engine.shared.collection.lock().current_scene.clone();
                ui.menu_button(tr("Add"), |ui| self.add_source_menu(ui, &scene));
                ui.separator();
                if ui.button(tr("Basic.Main.Preview.Disable")).clicked() {
                    self.engine
                        .shared
                        .preview_enabled
                        .store(false, Ordering::Relaxed);
                    ui.close();
                }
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
                if ui.button(tr("Projector.Open.Preview")).clicked() {
                    self.open_projector(obsr_win::ViewTarget::Preview);
                    ui.close();
                }
                if ui.button(tr("Projector.Open.Program")).clicked() {
                    self.program_projector = true;
                    ui.close();
                }
                if ui.button(tr("Projector.Open.Multiview")).clicked() {
                    self.multiview = true;
                    ui.close();
                }
                ui.separator();
                if ui.button(tr("Screenshot.Preview")).clicked() {
                    self.engine.screenshot(obsr_win::ViewTarget::Preview);
                    ui.close();
                }
            });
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

    fn edit_item(&mut self, id: i64, f: &dyn Fn(&mut obsr_core::SceneItem)) {
        self.with_coll(|c| {
            let cur = c.current_scene.clone();
            if let Some(it) = c.scene_mut(&cur).and_then(|s| s.item_mut(id)) {
                f(it);
                it.last_width = u32::MAX;
            }
        });
    }

    /// OBSBasic::CreateSourcePopupMenu for a scene item.
    fn item_menu(&mut self, ui: &mut egui::Ui, id: i64) {
        use crate::locale::tr;
        let scene = self.engine.shared.collection.lock().current_scene.clone();
        ui.menu_button(tr("Add"), |ui| self.add_source_menu(ui, &scene));
        ui.separator();
        if ui.button(tr("Copy")).clicked() {
            self.copy_item(id);
            ui.close();
        }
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
        if ui.button(tr("Copy.Filters")).clicked() {
            self.filter_clipboard = self
                .selected_source_name()
                .and_then(|n| self.find_source(&n))
                .map(|s| s.filters);
            ui.close();
        }
        if ui
            .add_enabled(
                self.filter_clipboard.is_some(),
                egui::Button::new(tr("Paste.Filters")),
            )
            .clicked()
        {
            if let (Some(n), Some(f)) = (self.selected_source_name(), self.filter_clipboard.clone())
            {
                self.with_coll(|c| {
                    if let Some(x) = source_any_mut(c, &n) {
                        x.filters.extend(f);
                    }
                });
            }
            ui.close();
        }
        ui.separator();
        if ui.button(tr("Rename")).clicked() {
            if let Some(n) = self.selected_source_name() {
                self.rename = Some((n.clone(), n));
            }
            ui.close();
        }
        if ui.button(tr("Remove")).clicked() {
            self.with_coll(|c| {
                if let Some(s) = c.scene_mut(&scene) {
                    s.remove(id);
                }
            });
            self.selected_item = None;
            ui.close();
        }
        ui.separator();
        if self.multi_sel.len() >= 2 && ui.button(tr("Basic.Main.GroupItems")).clicked() {
            let ids = self.multi_sel.clone();
            let name = self.unique_name("グループ");
            let gid = self.with_coll(|c| c.group_items(&scene, &ids, &name));
            self.selected_item = gid;
            self.multi_sel.clear();
            ui.close();
        }
        let is_group = {
            let c = self.engine.shared.collection.lock();
            c.scene(&scene)
                .and_then(|s| s.items.iter().find(|i| i.id == id))
                .and_then(|i| c.source(&i.source))
                .map(|s| s.id == "group")
                .unwrap_or(false)
        };
        if is_group && ui.button(tr("Basic.Main.Ungroup")).clicked() {
            self.with_coll(|c| c.ungroup(&scene, id));
            self.selected_item = None;
            ui.close();
        }
        for (show, key, label) in [
            (true, "show_transition", tr("ShowTransition")),
            (false, "hide_transition", tr("HideTransition")),
        ] {
            let _ = show;
            let cur = {
                let c = self.engine.shared.collection.lock();
                c.scene(&scene)
                    .and_then(|s| s.items.iter().find(|i| i.id == id))
                    .and_then(|i| i.extra.get(key).cloned())
                    .unwrap_or_default()
            };
            let cur_id = cur
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let mut dur = cur
                .get("duration")
                .and_then(|v| v.as_u64())
                .unwrap_or(300)
                .max(1) as u32;
            let mut pick: Option<&str> = None;
            let mut dur_changed = false;
            ui.menu_button(label, |ui| {
                for (tid, l) in [
                    ("", "なし"),
                    ("cut_transition", "カット"),
                    ("fade_transition", "フェード"),
                    ("swipe_transition", "スワイプ"),
                    ("slide_transition", "スライド"),
                ] {
                    if ui.radio(cur_id == tid, l).clicked() {
                        pick = Some(tid);
                        ui.close();
                    }
                }
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label(tr("Basic.TransitionDuration"));
                    dur_changed = ui
                        .add(
                            egui::DragValue::new(&mut dur)
                                .range(50..=20000)
                                .suffix(" ms"),
                        )
                        .changed();
                });
            });
            if pick.is_some() || dur_changed {
                let tid = pick.map(String::from).unwrap_or(cur_id);
                let sc = scene.clone();
                self.with_coll(|c| {
                    if let Some(it) = c.scene_mut(&sc).and_then(|s| s.items.iter_mut().find(|i| i.id == id)) {
                        let v = if tid.is_empty() {
                            serde_json::json!({"duration": dur})
                        } else {
                            serde_json::json!({"id": tid, "versioned_id": tid, "name": tid, "transition": {}, "duration": dur})
                        };
                        it.extra.insert(key.into(), v);
                    }
                });
            }
        }
        ui.separator();
        self.item_extra_menu(ui, id);
        if let Some(n) = self.selected_source_name() {
            if ui.button(tr("Screenshot.Source")).clicked() {
                self.engine.screenshot(obsr_win::ViewTarget::Source(n));
                ui.close();
            }
            ui.separator();
        }
        ui.menu_button(tr("Basic.MainMenu.Edit.Order"), |ui| {
            self.order_menu(ui, id)
        });
        ui.menu_button(tr("Basic.MainMenu.Edit.Transform"), |ui| {
            self.transform_menu(ui, id)
        });
        ui.separator();
        let (filter, blend) = {
            let c = self.engine.shared.collection.lock();
            c.scene(&scene)
                .and_then(|s| s.items.iter().find(|i| i.id == id))
                .map(|i| (i.scale_filter, i.blend))
                .unwrap_or_default()
        };
        ui.menu_button(tr("ScaleFiltering"), |ui| {
            use obsr_core::scene::ScaleFilter as F;
            for (f, k) in [
                (F::Disable, "Disable"),
                (F::Point, "ScaleFiltering.Point"),
                (F::Bilinear, "ScaleFiltering.Bilinear"),
                (F::Bicubic, "ScaleFiltering.Bicubic"),
                (F::Lanczos, "ScaleFiltering.Lanczos"),
                (F::Area, "ScaleFiltering.Area"),
            ] {
                if ui.radio(filter == f, tr(k)).clicked() {
                    self.edit_item(id, &move |it| it.scale_filter = f);
                    ui.close();
                }
            }
        });
        // asynchronous video sources get OBS' deinterlacing menu
        let async_src = self
            .selected_source_name()
            .and_then(|n| self.find_source(&n))
            .filter(|s| matches!(s.id.as_str(), "dshow_input" | "ffmpeg_source"));
        if let Some(src) = async_src {
            let mode = src
                .extra
                .get("deinterlace_mode")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let order = src
                .extra
                .get("deinterlace_field_order")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let name = src.name.clone();
            ui.menu_button(tr("Deinterlacing"), |ui| {
                let modes = [
                    (0u64, tr("Disable")),
                    (1, tr("Deinterlacing.Discard")),
                    (2, "Retro"),
                    (3, "Blend"),
                    (4, "Blend 2x"),
                    (5, "Linear"),
                    (6, "Linear 2x"),
                    (7, "Yadif"),
                    (8, "Yadif 2x"),
                ];
                for (m, l) in modes {
                    if ui.radio(mode == m, l).clicked() {
                        let n = name.clone();
                        self.with_coll(|c| {
                            if let Some(x) = source_any_mut(c, &n) {
                                x.extra.insert("deinterlace_mode".into(), m.into());
                            }
                        });
                        ui.close();
                    }
                }
                ui.separator();
                for (o, k) in [
                    (0u64, "Deinterlacing.TopFieldFirst"),
                    (1, "Deinterlacing.BottomFieldFirst"),
                ] {
                    if ui.radio(order == o, tr(k)).clicked() {
                        let n = name.clone();
                        self.with_coll(|c| {
                            if let Some(x) = source_any_mut(c, &n) {
                                x.extra.insert("deinterlace_field_order".into(), o.into());
                            }
                        });
                        ui.close();
                    }
                }
            });
        }
        ui.menu_button(tr("BlendingMode"), |ui| {
            use obsr_core::scene::BlendType as B;
            for (b, k) in [
                (B::Normal, "BlendingMode.Normal"),
                (B::Additive, "BlendingMode.Additive"),
                (B::Subtract, "BlendingMode.Subtract"),
                (B::Screen, "BlendingMode.Screen"),
                (B::Multiply, "BlendingMode.Multiply"),
                (B::Lighten, "BlendingMode.Lighten"),
                (B::Darken, "BlendingMode.Darken"),
            ] {
                if ui.radio(blend == b, tr(k)).clicked() {
                    self.edit_item(id, &move |it| it.blend = b);
                    ui.close();
                }
            }
        });
        // ブレンド方法 (blend_method: default / srgb_off)
        let method = {
            let c = self.engine.shared.collection.lock();
            c.scene(&c.current_scene)
                .and_then(|s| s.items.iter().find(|i| i.id == id))
                .and_then(|i| {
                    i.extra
                        .get("blend_method")
                        .and_then(|v| v.as_str())
                        .map(String::from)
                })
                .unwrap_or_else(|| "default".into())
        };
        ui.menu_button(tr("BlendingMethod"), |ui| {
            for (v, k) in [
                ("default", "BlendingMethod.Default"),
                ("srgb_off", "BlendingMethod.SrgbOff"),
            ] {
                if ui.radio(method == v, tr(k)).clicked() {
                    self.edit_item(id, &move |it| {
                        it.extra.insert("blend_method".into(), v.into());
                    });
                    ui.close();
                }
            }
        });
        ui.separator();
        if ui.button(tr("Filters")).clicked() {
            if let Some(n) = self.selected_source_name() {
                self.filters = Some((n, None));
            }
            ui.close();
        }
        if ui.button(tr("Properties")).clicked() {
            if let Some(n) = self.selected_source_name() {
                self.open_props(&n);
            }
            ui.close();
        }
    }

    fn order_menu(&mut self, ui: &mut egui::Ui, id: i64) {
        use crate::locale::tr;
        let n = {
            let c = self.engine.shared.collection.lock();
            c.scene(&c.current_scene)
                .map(|s| s.items.len() as i32)
                .unwrap_or(0)
        };
        for (k, d) in [
            ("Basic.MainMenu.Edit.Order.MoveUp", 1),
            ("Basic.MainMenu.Edit.Order.MoveDown", -1),
            ("Basic.MainMenu.Edit.Order.MoveToTop", n),
            ("Basic.MainMenu.Edit.Order.MoveToBottom", -n),
        ] {
            if ui.button(tr(k)).clicked() {
                self.with_coll(|c| {
                    let cur = c.current_scene.clone();
                    c.scene_mut(&cur).map(|s| s.reorder(id, d))
                });
                ui.close();
            }
        }
    }

    fn transform_menu(&mut self, ui: &mut egui::Ui, id: i64) {
        use crate::locale::tr;
        let canvas = {
            let p = self.engine.shared.profile.lock();
            Vec2::new(p.base_width as f32, p.base_height as f32)
        };
        let item = |app: &mut Self,
                    ui: &mut egui::Ui,
                    key: &str,
                    f: &dyn Fn(&mut obsr_core::SceneItem)| {
            if ui.button(tr(key)).clicked() {
                app.edit_item(id, f);
                ui.close();
            }
        };
        if ui
            .button(tr("Basic.MainMenu.Edit.Transform.EditTransform"))
            .clicked()
        {
            self.selected_item = Some(id);
            self.transform_dialog = true;
            ui.close();
        }
        self.transform_clip_menu(ui, id);
        item(
            self,
            ui,
            "Basic.MainMenu.Edit.Transform.ResetTransform",
            &|it| {
                it.pos = Vec2::ZERO;
                it.scale = Vec2::ONE;
                it.rot = 0.0;
                it.crop = Crop::default();
                it.bounds_type = BoundsType::None;
                it.align = Align::TOP_LEFT;
            },
        );
        ui.separator();
        item(
            self,
            ui,
            "Basic.MainMenu.Edit.Transform.Rotate90CW",
            &|it| it.rot = (it.rot + 90.0) % 360.0,
        );
        item(
            self,
            ui,
            "Basic.MainMenu.Edit.Transform.Rotate90CCW",
            &|it| it.rot = (it.rot + 270.0) % 360.0,
        );
        item(self, ui, "Basic.MainMenu.Edit.Transform.Rotate180", &|it| {
            it.rot = (it.rot + 180.0) % 360.0
        });
        ui.separator();
        item(
            self,
            ui,
            "Basic.MainMenu.Edit.Transform.FlipHorizontal",
            &|it| it.scale.x = -it.scale.x,
        );
        item(
            self,
            ui,
            "Basic.MainMenu.Edit.Transform.FlipVertical",
            &|it| it.scale.y = -it.scale.y,
        );
        ui.separator();
        item(
            self,
            ui,
            "Basic.MainMenu.Edit.Transform.FitToScreen",
            &move |it| {
                it.bounds_type = BoundsType::ScaleInner;
                it.bounds_align = Align(Align::CENTER);
                it.bounds = canvas;
                it.pos = Vec2::ZERO;
                it.align = Align::TOP_LEFT;
                it.rot = 0.0;
            },
        );
        item(
            self,
            ui,
            "Basic.MainMenu.Edit.Transform.StretchToScreen",
            &move |it| {
                it.bounds_type = BoundsType::Stretch;
                it.bounds = canvas;
                it.pos = Vec2::ZERO;
                it.align = Align::TOP_LEFT;
                it.rot = 0.0;
            },
        );
        let center = |it: &mut obsr_core::SceneItem, h: bool, v: bool| {
            let c = it.box_transform.apply(Vec2::new(0.5, 0.5));
            if h {
                it.pos.x += canvas.x / 2.0 - c.x;
            }
            if v {
                it.pos.y += canvas.y / 2.0 - c.y;
            }
        };
        item(
            self,
            ui,
            "Basic.MainMenu.Edit.Transform.CenterToScreen",
            &move |it| center(it, true, true),
        );
        item(
            self,
            ui,
            "Basic.MainMenu.Edit.Transform.VerticalCenter",
            &move |it| center(it, false, true),
        );
        item(
            self,
            ui,
            "Basic.MainMenu.Edit.Transform.HorizontalCenter",
            &move |it| center(it, true, false),
        );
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
        if let Some((kind, start)) = self.confirm {
            use crate::locale::tr;
            let (t, x) = match (kind, start) {
                (OutputKind::Streaming, true) => ("ConfirmStart.Title", "ConfirmStart.Text"),
                (OutputKind::Streaming, false) => ("ConfirmStop.Title", "ConfirmStop.Text"),
                _ => ("ConfirmStopRecord.Title", "ConfirmStopRecord.Text"),
            };
            let mut answer = None;
            egui::Modal::new(egui::Id::unique("obs-confirm")).show(ctx, |ui| {
                ui.set_width(320.0);
                ui.label(egui::RichText::new(tr(t)).strong());
                ui.add_space(6.0);
                ui.label(tr(x));
                ui.add_space(10.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(egui::Button::new(tr("No")).min_size(EVec2::new(80.0, 26.0)))
                        .clicked()
                    {
                        answer = Some(false);
                    }
                    if ui
                        .add(egui::Button::new(tr("Yes")).min_size(EVec2::new(80.0, 26.0)))
                        .clicked()
                    {
                        answer = Some(true);
                    }
                });
            });
            if let Some(a) = answer {
                self.confirm = None;
                if a {
                    self.toggle_output_now(kind);
                }
            }
        }
        // Advanced → "終了時に確認する" while outputs are active (ConfirmExit)
        if ctx.input(|i| i.viewport().close_requested()) && !self.exit_confirmed {
            let active = [
                OutputKind::Streaming,
                OutputKind::Recording,
                OutputKind::ReplayBuffer,
            ]
            .iter()
            .any(|k| self.engine.is_active(*k))
                || self.engine.virtualcam_active();
            if active && self.general.confirm_exit {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.exit_confirm = true;
                obsr_win::tray::set_main_visible(true);
            }
        }
        if self.exit_confirm {
            use crate::locale::tr;
            let mut answer = None;
            egui::Modal::new(egui::Id::new("obs-confirm-exit")).show(ctx, |ui| {
                ui.set_width(340.0);
                ui.label(egui::RichText::new(tr("ConfirmExit.Title")).strong());
                ui.add_space(6.0);
                ui.label(tr("ConfirmExit.Text"));
                ui.add_space(10.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(egui::Button::new(tr("No")).min_size(EVec2::new(80.0, 26.0)))
                        .clicked()
                    {
                        answer = Some(false);
                    }
                    if ui
                        .add(egui::Button::new(tr("Yes")).min_size(EVec2::new(80.0, 26.0)))
                        .clicked()
                    {
                        answer = Some(true);
                    }
                });
            });
            if let Some(a) = answer {
                self.exit_confirm = false;
                if a {
                    self.exit_confirmed = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
        self.collection_dialogs(ctx);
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
        if self
            .props_orig
            .as_ref()
            .map(|o| o.name != name)
            .unwrap_or(true)
        {
            self.props_orig = Some(src.clone());
        }
        let title = crate::locale::trf("Basic.PropertiesWindow", &[&name]);
        let mut opened = std::mem::take(&mut self.opened_dialogs);
        let (closed, ok, cancel) = dialog(
            ctx,
            "props",
            &title,
            [720.0, 620.0],
            &mut opened,
            true,
            |ui| {
                match src.id.as_str() {
                    "monitor_capture" => {
                        capture_method(
                            ui,
                            &mut s,
                            &["自動", "DXGI 画面複製", "Windows 10 (1903以降)"],
                        );
                        let cur = s
                            .get("monitor_id")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let cur_label = self
                            .monitors
                            .iter()
                            .find(|m| m.device == cur)
                            .map(|m| format!("{} ({}x{})", m.device, m.width, m.height))
                            .unwrap_or_else(|| "（既定のモニター）".into());
                        egui::ComboBox::from_label("ディスプレイ")
                            .selected_text(cur_label)
                            .show_ui(ui, |ui| {
                                for (i, m) in self.monitors.iter().enumerate() {
                                    let l = format!(
                                        "{} ({}x{}){}",
                                        m.device,
                                        m.width,
                                        m.height,
                                        if m.primary { " [プライマリ]" } else { "" }
                                    );
                                    if ui.selectable_label(m.device == cur, l).clicked() {
                                        s.insert("monitor_id".into(), m.device.clone().into());
                                        s.insert("monitor".into(), (i as i64).into());
                                    }
                                }
                            });
                        let mut cursor = s
                            .get("capture_cursor")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(true);
                        if ui.checkbox(&mut cursor, "カーソルをキャプチャ").changed() {
                            s.insert("capture_cursor".into(), cursor.into());
                        }
                    }
                    "window_capture" | "game_capture" => {
                        if src.id == "window_capture" {
                            capture_method(
                                ui,
                                &mut s,
                                &["自動", "BitBlt (Windows 7以降)", "Windows 10 (1903以降)"],
                            );
                        }
                        if src.id == "game_capture" {
                            let mode = s
                                .get("capture_mode")
                                .and_then(|v| v.as_str())
                                .unwrap_or("any_fullscreen")
                                .to_string();
                            egui::ComboBox::from_label("モード")
                                .width(300.0)
                                .selected_text(if mode == "window" {
                                    "特定のウィンドウをキャプチャ"
                                } else {
                                    "フルスクリーンアプリケーションをキャプチャ"
                                })
                                .show_ui(ui, |ui| {
                                    for (v, l) in [
                                        (
                                            "any_fullscreen",
                                            "フルスクリーンアプリケーションをキャプチャ",
                                        ),
                                        ("window", "特定のウィンドウをキャプチャ"),
                                    ] {
                                        if ui.selectable_label(mode == v, l).clicked() {
                                            s.insert("capture_mode".into(), v.into());
                                        }
                                    }
                                });
                            for (k, l, d) in [
                                ("capture_cursor", "カーソルをキャプチャする", true),
                                ("allow_transparency", "透過を許可", false),
                                (
                                    "limit_framerate",
                                    "キャプチャのフレームレートを制限する",
                                    false,
                                ),
                                (
                                    "capture_overlays",
                                    "サードパーティ製のオーバーレイ (Steamなど) をキャプチャする",
                                    false,
                                ),
                                (
                                    "anti_cheat_hook",
                                    "アンチチート互換性フックを使用する",
                                    true,
                                ),
                                (
                                    "sli_compatibility",
                                    "SLI/Crossfire キャプチャモード (遅い)",
                                    false,
                                ),
                            ] {
                                let mut b = s.get(k).and_then(|v| v.as_bool()).unwrap_or(d);
                                if ui.checkbox(&mut b, l).changed() {
                                    s.insert(k.into(), b.into());
                                }
                            }
                            if obsr_win::game_capture::hook_dir().is_none() {
                                ui.colored_label(Color32::YELLOW, "OBS Studio のゲームキャプチャフックが見つからないため、ウィンドウキャプチャ（WGC）で取り込みます。フック方式を使うには OBS Studio をインストールしてください。");
                            }
                        }
                        let cur = s
                            .get("window")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let cur_label = cur
                            .split(':')
                            .next()
                            .map(|t| t.replace("#3A", ":"))
                            .filter(|t| !t.is_empty())
                            .unwrap_or_else(|| "（未選択）".into());
                        egui::ComboBox::from_label("ウィンドウ")
                            .selected_text(cur_label)
                            .width(300.0)
                            .show_ui(ui, |ui| {
                                for w in &self.windows {
                                    let id = w.obs_id();
                                    if ui
                                        .selectable_label(
                                            id == cur,
                                            format!("[{}]: {}", w.exe, w.title),
                                        )
                                        .clicked()
                                    {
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
                        // audio of the capture device (dshow "音声出力モード" / custom audio device)
                        {
                            let mut custom = s
                                .get("use_custom_audio_device")
                                .and_then(|v| v.as_bool())
                                .unwrap_or(false);
                            if ui
                                .checkbox(&mut custom, "カスタム音声デバイスを使用する")
                                .changed()
                            {
                                s.insert("use_custom_audio_device".into(), custom.into());
                            }
                            if custom {
                                if self.in_devices.is_empty() {
                                    self.in_devices = wasapi::devices(false);
                                }
                                let cur = s
                                    .get("audio_device_id")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("")
                                    .to_string();
                                let label = self
                                    .in_devices
                                    .iter()
                                    .find(|d| d.id == cur)
                                    .map(|d| d.name.clone())
                                    .unwrap_or_else(|| "（未選択）".into());
                                egui::ComboBox::from_label("音声デバイス")
                                    .selected_text(label)
                                    .width(320.0)
                                    .show_ui(ui, |ui| {
                                        for d in &self.in_devices {
                                            if ui.selectable_label(d.id == cur, &d.name).clicked() {
                                                s.insert(
                                                    "audio_device_id".into(),
                                                    d.id.clone().into(),
                                                );
                                            }
                                        }
                                    });
                            } else {
                                ui.label(egui::RichText::new("音声は、映像デバイスと同じ名前の録音デバイスから自動で取り込みます").color(crate::theme::TEXT_MUTED()));
                            }
                        }
                        let cur = s
                            .get("video_device_id")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let cur_label = cur
                            .split(':')
                            .next()
                            .map(|t| t.replace("#3A", ":"))
                            .filter(|t| !t.is_empty())
                            .unwrap_or_else(|| "（未選択）".into());
                        let mut picked = None;
                        egui::ComboBox::from_label("デバイス")
                            .selected_text(cur_label)
                            .width(300.0)
                            .show_ui(ui, |ui| {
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
                        let mut custom =
                            s.get("res_type").and_then(|v| v.as_i64()).unwrap_or(0) == 1;
                        if ui.checkbox(&mut custom, "解像度を指定する").changed() {
                            s.insert("res_type".into(), (custom as i64).into());
                        }
                        if custom {
                            let cur_res = s
                                .get("resolution")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string();
                            egui::ComboBox::from_label("解像度")
                                .selected_text(cur_res.clone())
                                .show_ui(ui, |ui| {
                                    for (w, h) in &self.camera_modes {
                                        let r = format!("{w}x{h}");
                                        if ui.selectable_label(r == cur_res, &r).clicked() {
                                            s.insert("resolution".into(), r.into());
                                        }
                                    }
                                });
                        }
                        ui.label(
                            "キャプチャボードの音声は「音声入力キャプチャ」で追加してください。",
                        );
                    }
                    "wasapi_input_capture" | "wasapi_output_capture" => {
                        let devs = if src.id == "wasapi_input_capture" {
                            &self.in_devices
                        } else {
                            &self.out_devices
                        };
                        let cur = s
                            .get("device_id")
                            .and_then(|v| v.as_str())
                            .unwrap_or("default")
                            .to_string();
                        let cur_label = if cur == "default" {
                            "既定".to_string()
                        } else {
                            devs.iter()
                                .find(|d| d.id == cur)
                                .map(|d| d.name.clone())
                                .unwrap_or(cur.clone())
                        };
                        egui::ComboBox::from_label("デバイス")
                            .selected_text(cur_label)
                            .width(300.0)
                            .show_ui(ui, |ui| {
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
                        props::edit(
                            ui,
                            "img",
                            &[props::Param {
                                key: "file",
                                label: "画像ファイル",
                                kind: props::Kind::File,
                            }],
                            &mut s,
                        );
                    }
                    "ffmpeg_source" => media_props(ui, &mut s),
                    "browser_source" => browser_props(ui, &mut s),
                    "decklink-input" => {
                        let devs = obsr_win::decklink::devices();
                        let cur = s
                            .get("device_name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        egui::ComboBox::from_label("デバイス")
                            .width(300.0)
                            .selected_text(if cur.is_empty() { "（未選択）".to_string() } else { cur.clone() })
                            .show_ui(ui, |ui| {
                                if devs.is_empty() {
                                    ui.label("DeckLink デバイスが見つかりません（Desktop Video ドライバが必要です）");
                                }
                                for d in &devs {
                                    if ui.selectable_label(&cur == d, d).clicked() {
                                        s.insert("device_name".into(), d.clone().into());
                                        s.insert("device_hash".into(), d.clone().into());
                                        s.insert("mode_id".into(), (-1i64).into());
                                    }
                                }
                            });
                        ui.label(
                            egui::RichText::new(
                                "解像度とフレームレートは入力信号から自動検出します",
                            )
                            .color(crate::theme::TEXT_MUTED()),
                        );
                    }
                    "asio_input_capture" => {
                        let drivers = obsr_win::asio::drivers();
                        let cur = s
                            .get("device_id")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        egui::ComboBox::from_label("デバイス")
                            .width(300.0)
                            .selected_text(if cur.is_empty() {
                                "（未選択）".to_string()
                            } else {
                                cur.clone()
                            })
                            .show_ui(ui, |ui| {
                                if drivers.is_empty() {
                                    ui.label("ASIO ドライバが見つかりません");
                                }
                                for (n, _) in &drivers {
                                    if ui.selectable_label(&cur == n, n).clicked() {
                                        s.insert("device_id".into(), n.clone().into());
                                    }
                                }
                            });
                        if !cur.is_empty() {
                            let names = obsr_win::asio::input_names(&cur);
                            let chans = self.engine.shared.profile.lock().channels.max(1);
                            for ch in 0..chans {
                                let key = format!("route {ch}");
                                let r = s.get(&key).and_then(|v| v.as_i64()).unwrap_or(ch as i64);
                                let label = |r: i64| {
                                    if r < 0 {
                                        "なし".to_string()
                                    } else {
                                        names
                                            .get(r as usize)
                                            .cloned()
                                            .unwrap_or_else(|| format!("入力 {}", r + 1))
                                    }
                                };
                                egui::ComboBox::from_label(format!("チャンネル {}", ch + 1))
                                    .selected_text(label(r))
                                    .show_ui(ui, |ui| {
                                        for v in
                                            std::iter::once(-1).chain(0..names.len().max(2) as i64)
                                        {
                                            if ui.selectable_label(r == v, label(v)).clicked() {
                                                s.insert(key.clone(), v.into());
                                            }
                                        }
                                    });
                            }
                        }
                    }
                    "wasapi_process_output_capture" => {
                        let cur = s
                            .get("window")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let cur_label = cur
                            .split(':')
                            .next()
                            .map(|t| t.replace("#3A", ":"))
                            .filter(|t| !t.is_empty())
                            .unwrap_or_else(|| "（未選択）".into());
                        egui::ComboBox::from_label("ウィンドウ")
                            .selected_text(cur_label)
                            .width(360.0)
                            .show_ui(ui, |ui| {
                                for w in &self.windows {
                                    let id = w.obs_id();
                                    if ui
                                        .selectable_label(
                                            id == cur,
                                            format!("[{}]: {}", w.exe, w.title),
                                        )
                                        .clicked()
                                    {
                                        s.insert("window".into(), id.into());
                                    }
                                }
                            });
                        if ui.button("ウィンドウ一覧を更新").clicked() {
                            self.windows = capture::windows();
                        }
                        ui.label(egui::RichText::new("選んだウィンドウのアプリ（子プロセスを含む）の音声だけを取り込みます。Windows 10 2004 以降が必要です。").color(crate::theme::TEXT_MUTED()));
                    }
                    "slideshow" | "slideshow_v2" => slideshow_props(ui, &mut s),
                    id if id.starts_with("text_gdiplus") || id.starts_with("text_ft2") => {
                        text_props(ui, &mut s);
                    }
                    id if id.starts_with("color_source") => {
                        use props::{Kind, Param};
                        props::edit(
                            ui,
                            "color",
                            &[
                                Param {
                                    key: "color",
                                    label: "色",
                                    kind: Kind::Color(0xFFD1D1D1, true),
                                },
                                Param {
                                    key: "width",
                                    label: "幅",
                                    kind: Kind::Int(1, 16384, 1920),
                                },
                                Param {
                                    key: "height",
                                    label: "高さ",
                                    kind: Kind::Int(1, 16384, 1080),
                                },
                            ],
                            &mut s,
                        );
                    }
                    other => {
                        ui.colored_label(Color32::YELLOW, format!("ソース種類 '{other}' はまだ移植されていません。設定は保持されます。"));
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(
                                    serde_json::to_string_pretty(&s).unwrap_or_default(),
                                )
                                .monospace(),
                            )
                            .wrap(),
                        );
                    }
                }
                if src.has_audio() {
                    ui.separator();
                    ui.strong("詳細オーディオプロパティ");
                    ui.horizontal(|ui| {
                        ui.label("同期オフセット");
                        ui.add(
                            egui::DragValue::new(&mut sync_ms)
                                .range(-950..=20000)
                                .suffix(" ms"),
                        );
                    });
                    let names = [
                        "モニターオフ",
                        "モニターのみ（出力はミュート）",
                        "モニターと出力",
                    ];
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
            },
        );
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
        self.opened_dialogs = opened;
        if cancel {
            if let Some(o) = self.props_orig.take() {
                self.with_coll(|c| {
                    if let Some(x) = source_any_mut(c, &o.name) {
                        x.settings = o.settings;
                        x.monitoring_type = o.monitoring_type;
                        x.sync = o.sync;
                    }
                });
            }
        }
        if closed || ok || cancel {
            self.props = None;
            self.props_orig = None;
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
        let audio_names: Vec<String> = {
            let c = self.engine.shared.collection.lock();
            c.global_audio
                .iter()
                .map(|g| &g.1)
                .chain(c.sources.iter().filter(|s| {
                    s.id.starts_with("wasapi") || s.id == "dshow_input" || s.id == "ffmpeg_source"
                }))
                .map(|s| s.name.clone())
                .filter(|n| *n != name)
                .collect()
        };
        let title = crate::locale::trf("Basic.Filters.Title", &[&name]);
        let mut opened = std::mem::take(&mut self.opened_dialogs);
        let (closed, _, _) = dialog(
            ctx,
            "filters",
            &title,
            [860.0, 560.0],
            &mut opened,
            false,
            |ui| {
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
                        if f.id == "vst_filter" {
                            vst_props(ui, &format!("{}/{}", name, f.name), &mut f.settings);
                        } else if params.is_empty() {
                            ui.label(match f.id.as_str() {
                                "noise_suppress_filter" | "noise_suppress_filter_v2" => "RNNoise（高品質）でノイズを抑制します。",
                                "invert_polarity_filter" => "音声の極性を反転します。",
                                _ => "このフィルタはまだ移植されていません（設定は保持されます）。",
                            });
                        } else {
                            let salt = format!("f{}", f.name);
                            props::edit(ui, &salt, &params, &mut f.settings);
                            if f.id == "nv_greenscreen_filter" {
                                if let Err(e) = obsr_win::nvfx::available() {
                                    ui.colored_label(Color32::YELLOW, e);
                                }
                            }
                            if f.id == "compressor_filter" {
                                let cur = f
                                    .settings
                                    .get("sidechain_source")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("none")
                                    .to_string();
                                ui.horizontal(|ui| {
                                    ui.label("サイドチェーン/ダッキングソース");
                                    egui::ComboBox::from_id_salt(("side", &f.name))
                                        .selected_text(if cur == "none" { "なし".to_string() } else { cur.clone() })
                                        .show_ui(ui, |ui| {
                                            if ui.selectable_label(cur == "none", "なし").clicked() {
                                                f.settings.insert("sidechain_source".into(), "none".into());
                                            }
                                            for n in &audio_names {
                                                if ui.selectable_label(&cur == n, n).clicked() {
                                                    f.settings.insert("sidechain_source".into(), n.clone().into());
                                                }
                                            }
                                        });
                                });
                            }
                        }
                    } else {
                        ui.label("フィルタを選択するか、＋で追加してください。");
                    }
                });
            });
            },
        );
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
        self.opened_dialogs = opened;
        self.filters = (!closed).then_some((name, sel));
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
        let title = crate::locale::trf("Basic.PropertiesWindow", &[&name]);
        let mut opened = std::mem::take(&mut self.opened_dialogs);
        let (closed, ok, cancel) = dialog(
            ctx,
            "transition",
            &title,
            [560.0, 360.0],
            &mut opened,
            true,
            |ui| {
                let params = props::params(&tr.id);
                if params.is_empty() {
                    ui.label("設定項目はありません。");
                } else {
                    props::edit(ui, "tr", &params, &mut s);
                }
            },
        );
        self.opened_dialogs = opened;
        let open = !(closed || ok || cancel);
        if s != tr.settings {
            self.with_coll(|c| {
                if let Some(t) = c.transitions.iter_mut().find(|t| t.name == name) {
                    t.settings = s;
                }
            });
        }
        self.transition_props = open;
    }
}

/// "キャプチャ方法" combo (win-capture "method": 0 auto, 1 legacy, 2 WGC).
fn capture_method(
    ui: &mut egui::Ui,
    s: &mut serde_json::Map<String, serde_json::Value>,
    labels: &[&str; 3],
) {
    let cur = s
        .get("method")
        .and_then(|v| v.as_i64())
        .unwrap_or(0)
        .clamp(0, 2) as usize;
    egui::ComboBox::from_label("キャプチャ方法")
        .selected_text(labels[cur])
        .width(260.0)
        .show_ui(ui, |ui| {
            for (i, l) in labels.iter().enumerate() {
                if ui.selectable_label(cur == i, *l).clicked() {
                    s.insert("method".into(), (i as i64).into());
                }
            }
        });
}

/// ffmpeg_source properties (plugins/obs-ffmpeg/obs-ffmpeg-source.c keys).
fn media_props(ui: &mut egui::Ui, s: &mut serde_json::Map<String, serde_json::Value>) {
    use serde_json::Value;
    let b = |s: &serde_json::Map<String, Value>, k: &str, d: bool| {
        s.get(k).and_then(|v| v.as_bool()).unwrap_or(d)
    };
    let mut local = b(s, "is_local_file", true);
    if ui.checkbox(&mut local, "ローカルファイル").changed() {
        s.insert("is_local_file".into(), local.into());
    }
    if local {
        let mut f = s
            .get("local_file")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        ui.horizontal(|ui| {
            ui.label("ローカルファイル");
            if ui
                .add(egui::TextEdit::singleline(&mut f).desired_width(300.0))
                .changed()
            {
                s.insert("local_file".into(), f.clone().into());
            }
            if ui.button(crate::locale::tr("Browse")).clicked() {
                if let Some(p) = rfd::FileDialog::new()
                    .add_filter(
                        "メディアファイル",
                        &[
                            "mp4", "mkv", "mov", "webm", "avi", "flv", "ts", "m4v", "mp3", "aac",
                            "ogg", "wav", "flac", "gif",
                        ],
                    )
                    .add_filter("すべてのファイル", &["*"])
                    .pick_file()
                {
                    s.insert("local_file".into(), p.display().to_string().into());
                }
            }
        });
    } else {
        let mut f = s
            .get("input")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        ui.horizontal(|ui| {
            ui.label("入力");
            if ui
                .add(egui::TextEdit::singleline(&mut f).desired_width(340.0))
                .changed()
            {
                s.insert("input".into(), f.into());
            }
        });
    }
    for (k, label, d) in [
        ("looping", "ループ", false),
        (
            "restart_on_activate",
            "ソースがアクティブになったときに再生を再開する",
            true,
        ),
        ("hw_decode", "可能な場合はハードウェアデコードを使用", false),
        ("clear_on_media_end", "再生終了時に何も表示しない", true),
        (
            "close_when_inactive",
            "非アクティブのときにファイルを閉じる",
            false,
        ),
    ] {
        let mut v = b(s, k, d);
        if ui.checkbox(&mut v, label).changed() {
            s.insert(k.into(), v.into());
        }
    }
    let mut speed = s
        .get("speed_percent")
        .and_then(|v| v.as_i64())
        .unwrap_or(100);
    ui.horizontal(|ui| {
        ui.label("速度");
        if ui
            .add(egui::Slider::new(&mut speed, 1..=200).suffix("%"))
            .changed()
        {
            s.insert("speed_percent".into(), speed.into());
        }
    });
}

/// slideshow_v2 properties (plugins/image-source/obs-slideshow-mk2.c keys).
fn slideshow_props(ui: &mut egui::Ui, s: &mut serde_json::Map<String, serde_json::Value>) {
    use serde_json::{json, Value};
    let tr_list = [
        ("cut", "カット"),
        ("fade", "フェード"),
        ("swipe", "スワイプ"),
        ("slide", "スライド"),
    ];
    let cur = s
        .get("transition")
        .and_then(|v| v.as_str())
        .unwrap_or("fade")
        .to_string();
    ui.horizontal(|ui| {
        ui.label("トランジション");
        egui::ComboBox::from_id_salt("ss-tr")
            .selected_text(
                tr_list
                    .iter()
                    .find(|x| x.0 == cur)
                    .map(|x| x.1)
                    .unwrap_or("フェード"),
            )
            .show_ui(ui, |ui| {
                for (k, l) in tr_list {
                    if ui.selectable_label(cur == k, l).clicked() {
                        s.insert("transition".into(), k.into());
                    }
                }
            });
    });
    for (k, label, d) in [
        ("slide_time", "スライド間の時間", 8000i64),
        ("transition_speed", "トランジション速度", 700),
    ] {
        let mut v = s.get(k).and_then(|v| v.as_i64()).unwrap_or(d);
        ui.horizontal(|ui| {
            ui.label(label);
            if ui
                .add(
                    egui::DragValue::new(&mut v)
                        .range(0..=3_600_000)
                        .suffix(" ms")
                        .speed(50),
                )
                .changed()
            {
                s.insert(k.into(), v.into());
            }
        });
    }
    for (k, label, d) in [
        ("loop", "ループ", true),
        ("randomize", "ランダム再生", false),
    ] {
        let mut v = s.get(k).and_then(|v| v.as_bool()).unwrap_or(d);
        if ui.checkbox(&mut v, label).changed() {
            s.insert(k.into(), v.into());
        }
    }
    ui.separator();
    ui.label("画像ファイル");
    let mut files: Vec<Value> = s
        .get("files")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let mut remove = None;
    egui::Frame::new()
        .fill(crate::theme::BG_BASE())
        .corner_radius(4)
        .inner_margin(4)
        .show(ui, |ui| {
            ui.set_min_height(80.0);
            for (i, f) in files.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.label(f.get("value").and_then(|v| v.as_str()).unwrap_or(""));
                    if ui.small_button("－").clicked() {
                        remove = Some(i);
                    }
                });
            }
        });
    if let Some(i) = remove {
        files.remove(i);
    }
    let mut add = Vec::new();
    ui.horizontal(|ui| {
        if ui.button("ファイルを追加").clicked() {
            if let Some(ps) = rfd::FileDialog::new()
                .add_filter("画像", &["png", "jpg", "jpeg", "bmp", "gif", "webp", "tga"])
                .pick_files()
            {
                add.extend(ps);
            }
        }
        if ui.button("ディレクトリを追加").clicked() {
            if let Some(p) = rfd::FileDialog::new().pick_folder() {
                add.push(p);
            }
        }
    });
    let changed = remove.is_some() || !add.is_empty();
    for p in add {
        files.push(json!({"value": p.display().to_string(), "hidden": false, "selected": false}));
    }
    if changed {
        s.insert("files".into(), Value::Array(files));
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

/// OBS' "quick_transitions" (name, duration ms, id) from the collection;
/// defaults like a new OBS collection (Cut, Fade 300 ms).
fn quick_transitions(c: &SceneCollection) -> Vec<(String, u32, i64)> {
    match c.extra.get("quick_transitions").and_then(|v| v.as_array()) {
        Some(a) => a
            .iter()
            .filter(|q| {
                !q.get("fade_to_black")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
            })
            .filter_map(|q| {
                Some((
                    q.get("name")?.as_str()?.to_string(),
                    q.get("duration").and_then(|v| v.as_u64()).unwrap_or(300) as u32,
                    q.get("id").and_then(|v| v.as_i64()).unwrap_or(0),
                ))
            })
            .collect(),
        None => {
            let name = |id: &str, d: &str| {
                c.transitions
                    .iter()
                    .find(|t| t.id == id)
                    .map(|t| t.name.clone())
                    .unwrap_or_else(|| d.into())
            };
            vec![
                (name("cut_transition", "Cut"), 300, 1),
                (name("fade_transition", "Fade"), 300, 2),
            ]
        }
    }
}

fn store_quick_transitions(c: &mut SceneCollection, q: &[(String, u32, i64)]) {
    // keep OBS' fade-to-black entries untouched
    let mut arr: Vec<serde_json::Value> = c
        .extra
        .get("quick_transitions")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter(|x| {
                    x.get("fade_to_black")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false)
                })
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    for (n, d, id) in q {
        arr.push(serde_json::json!({"name": n, "duration": d, "hotkeys": [], "id": id, "fade_to_black": false}));
    }
    c.extra
        .insert("quick_transitions".into(), serde_json::Value::Array(arr));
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
        "screenshot" => engine.screenshot(obsr_win::ViewTarget::Program),
        "stream_start" | "record_start" | "replay_start" => {
            let k = match action {
                "stream_start" => OutputKind::Streaming,
                "record_start" => OutputKind::Recording,
                _ => OutputKind::ReplayBuffer,
            };
            if !engine.is_active(k) {
                if let Err(e) = engine.start_output(k) {
                    engine.shared.messages.lock().push(e);
                }
            }
        }
        "stream_stop" | "stream_force_stop" => {
            engine.stop_output(OutputKind::Streaming);
        }
        "record_stop" => {
            engine.stop_output(OutputKind::Recording);
        }
        "replay_stop" => {
            engine.stop_output(OutputKind::ReplayBuffer);
        }
        "split_file" => {
            if let Err(e) = engine.split_recording() {
                engine.shared.messages.lock().push(e);
            }
        }
        "vcam_start" => {
            if let Err(e) = engine.start_virtualcam() {
                engine.shared.messages.lock().push(e);
            }
        }
        "vcam_stop" => engine.stop_virtualcam(),
        "preview_enable" | "preview_disable" => engine
            .shared
            .preview_enabled
            .store(action == "preview_enable", Ordering::Relaxed),
        "studio_enable" | "studio_disable" => {
            let on = action == "studio_enable";
            engine.shared.studio_mode.store(on, Ordering::Relaxed);
            if !on {
                let mut c = engine.shared.collection.lock();
                c.current_scene = c.current_program_scene.clone();
            }
        }
        "reset_stats" => engine.reset_stats(),
        "screenshot_source" => {
            let sel = engine.shared.selected_source.lock().clone();
            if let Some(n) = sel {
                engine.screenshot(obsr_win::ViewTarget::Source(n));
            }
        }
        "pause" => engine.set_recording_paused(true),
        "unpause" => engine.set_recording_paused(false),
        "studio" => {
            let on = !engine.shared.studio_mode.load(Ordering::Relaxed);
            engine.shared.studio_mode.store(on, Ordering::Relaxed);
            if !on {
                let mut c = engine.shared.collection.lock();
                c.current_scene = c.current_program_scene.clone();
            }
        }
        a if a.starts_with("mute:") || a.starts_with("unmute:") => {
            let mute = a.starts_with("mute:");
            let name = a.split_once(':').map(|x| x.1).unwrap_or("");
            let mut c = engine.shared.collection.lock();
            if let Some(s) = source_any_mut(&mut c, name) {
                s.muted = mute;
            }
            engine.shared.dirty.store(true, Ordering::Relaxed);
        }
        a if a.starts_with("show:") || a.starts_with("hide:") => {
            let show = a.starts_with("show:");
            let rest = a.split_once(':').map(|x| x.1).unwrap_or("");
            if let Some((scene, src)) = rest.split_once('/') {
                let mut c = engine.shared.collection.lock();
                if let Some(sc) = c.scene_mut(scene) {
                    for it in sc.items.iter_mut().filter(|i| i.source == src) {
                        it.visible = show;
                    }
                }
                engine.shared.dirty.store(true, Ordering::Relaxed);
            }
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

/// Bounding box of a scene item on the canvas (min, max).
fn item_box(it: &obsr_core::SceneItem) -> (Vec2, Vec2) {
    let pts = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)]
        .map(|(x, y)| it.box_transform.apply(Vec2::new(x, y)));
    let mut lo = pts[0];
    let mut hi = pts[0];
    for p in &pts[1..] {
        lo = Vec2::new(lo.x.min(p.x), lo.y.min(p.y));
        hi = Vec2::new(hi.x.max(p.x), hi.y.max(p.y));
    }
    (lo, hi)
}

/// "スクリーンキャプチャからOBSウィンドウを非表示にする":
/// SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE), as OBS does.
/// Is one of this process' windows in the foreground?
fn app_focused() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    unsafe {
        let fg = GetForegroundWindow();
        let mut pid = 0u32;
        GetWindowThreadProcessId(fg, Some(&mut pid));
        pid == std::process::id()
    }
}

impl App {
    fn bottom_docks_panel(&mut self, ui: &mut egui::Ui, plain: egui::Frame) {
        let docks = egui::Panel::bottom("docks")
            .resizable(!self.docks_locked)
            .default_size(self.dock_height)
            .min_size(150.0)
            .frame(plain.inner_margin(egui::Margin {
                left: 4,
                right: 0,
                top: 4,
                bottom: 0,
            }))
            .show_separator_line(false)
            .show(ui, |ui| self.dock_area(ui));
        self.dock_height = docks.response.rect.height();
    }
}

/// Output/scene state as seen by browser pages (obs-browser events).
#[derive(Clone, Default, PartialEq)]
struct PageState {
    streaming: bool,
    recording: bool,
    paused: bool,
    replay: bool,
    vcam: bool,
    scene: String,
    transition: String,
}

impl App {
    /// window.obsstudio for browser sources (obs-browser's JS API).
    fn install_browser_api(&mut self) {
        let weak = Arc::downgrade(&self.engine);
        obsr_win::browser::set_api(Arc::new(move |f, args| {
            use serde_json::json;
            let Some(e) = weak.upgrade() else {
                return serde_json::Value::Null;
            };
            let arg0 = args
                .get(0)
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            match f {
                "getStatus" => json!({
                    "recording": e.is_active(OutputKind::Recording),
                    "recordingPaused": e.recording_paused(),
                    "replaybuffer": e.is_active(OutputKind::ReplayBuffer),
                    "streaming": e.is_active(OutputKind::Streaming),
                    "virtualcam": e.virtualcam_active(),
                }),
                "getScenes" => json!(e.shared.collection.lock().scene_order.clone()),
                "getCurrentScene" => {
                    let name = e.shared.collection.lock().current_program_scene.clone();
                    let p = e.shared.profile.lock();
                    json!({"name": name, "width": p.base_width, "height": p.base_height})
                }
                "getTransitions" => json!(e
                    .shared
                    .collection
                    .lock()
                    .transitions
                    .iter()
                    .map(|t| t.name.clone())
                    .collect::<Vec<_>>()),
                "getCurrentTransition" => {
                    json!(e.shared.collection.lock().current_transition.clone())
                }
                "saveReplayBuffer" => {
                    run_action(&e, "replay_save");
                    serde_json::Value::Null
                }
                "startReplayBuffer" => {
                    run_action(&e, "replay_start");
                    serde_json::Value::Null
                }
                "stopReplayBuffer" => {
                    run_action(&e, "replay_stop");
                    serde_json::Value::Null
                }
                "startStreaming" => {
                    run_action(&e, "stream_start");
                    serde_json::Value::Null
                }
                "stopStreaming" => {
                    run_action(&e, "stream_stop");
                    serde_json::Value::Null
                }
                "startRecording" => {
                    run_action(&e, "record_start");
                    serde_json::Value::Null
                }
                "stopRecording" => {
                    run_action(&e, "record_stop");
                    serde_json::Value::Null
                }
                "pauseRecording" => {
                    run_action(&e, "pause");
                    serde_json::Value::Null
                }
                "unpauseRecording" => {
                    run_action(&e, "unpause");
                    serde_json::Value::Null
                }
                "startVirtualcam" => {
                    run_action(&e, "vcam_start");
                    serde_json::Value::Null
                }
                "stopVirtualcam" => {
                    run_action(&e, "vcam_stop");
                    serde_json::Value::Null
                }
                "setCurrentScene" => {
                    if e.shared.collection.lock().scene(&arg0).is_some() {
                        run_action(&e, &format!("scene:{arg0}"));
                    }
                    serde_json::Value::Null
                }
                "setCurrentTransition" => {
                    let mut c = e.shared.collection.lock();
                    if c.transitions.iter().any(|t| t.name == arg0) {
                        c.current_transition = arg0;
                    }
                    serde_json::Value::Null
                }
                _ => serde_json::Value::Null,
            }
        }));
    }

    /// Fire obs-browser's page events when outputs / the scene change.
    fn browser_events(&mut self) {
        use serde_json::json;
        let e = &self.engine;
        let (scene, transition) = {
            let c = e.shared.collection.lock();
            (
                c.current_program_scene.clone(),
                c.current_transition.clone(),
            )
        };
        let now = PageState {
            streaming: e.is_active(OutputKind::Streaming),
            recording: e.is_active(OutputKind::Recording),
            paused: e.recording_paused(),
            replay: e.is_active(OutputKind::ReplayBuffer),
            vcam: e.virtualcam_active(),
            scene,
            transition,
        };
        // per-page visibility (program or preview) / active (program) like obs-browser
        {
            let c = e.shared.collection.lock();
            let mut active = std::collections::HashSet::new();
            let mut visible = std::collections::HashSet::new();
            fn walk(
                c: &obsr_core::SceneCollection,
                scene: &str,
                out: &mut std::collections::HashSet<String>,
                depth: u32,
            ) {
                let Some(s) = c.scene(scene) else { return };
                for it in s.items.iter().filter(|i| i.visible) {
                    if depth < 8 && c.scene(&it.source).is_some() {
                        walk(c, &it.source, out, depth + 1);
                    } else if let Some(src) = c.source(&it.source) {
                        if src.id == "browser_source" {
                            out.insert(src.name.clone());
                        }
                    }
                }
            }
            walk(&c, &c.current_program_scene, &mut active, 0);
            visible.extend(active.iter().cloned());
            walk(&c, &c.current_scene, &mut visible, 0);
            drop(c);
            for n in active.symmetric_difference(&self.page_active) {
                obsr_win::browser::dispatch_event_to(
                    n,
                    "obsSourceActiveChanged",
                    json!({"active": active.contains(n)}),
                );
            }
            for n in visible.symmetric_difference(&self.page_visible) {
                obsr_win::browser::dispatch_event_to(
                    n,
                    "obsSourceVisibleChanged",
                    json!({"visible": visible.contains(n)}),
                );
            }
            self.page_active = active;
            self.page_visible = visible;
        }
        let Some(prev) = self.page_state.replace(now.clone()) else {
            return;
        };
        if prev == now {
            return;
        }
        let ev = |name: &str, d: serde_json::Value| obsr_win::browser::dispatch_event(name, d);
        let onoff = |a: bool, b: bool, on: &str, off: &str| {
            if !a && b {
                ev(on, serde_json::Value::Null);
            } else if a && !b {
                ev(off, serde_json::Value::Null);
            }
        };
        onoff(
            prev.streaming,
            now.streaming,
            "obsStreamingStarted",
            "obsStreamingStopped",
        );
        onoff(
            prev.recording,
            now.recording,
            "obsRecordingStarted",
            "obsRecordingStopped",
        );
        onoff(
            prev.paused,
            now.paused,
            "obsRecordingPaused",
            "obsRecordingUnpaused",
        );
        onoff(
            prev.replay,
            now.replay,
            "obsReplaybufferStarted",
            "obsReplaybufferStopped",
        );
        onoff(
            prev.vcam,
            now.vcam,
            "obsVirtualcamStarted",
            "obsVirtualcamStopped",
        );
        if prev.scene != now.scene {
            let p = e.shared.profile.lock();
            ev(
                "obsSceneChanged",
                json!({"name": now.scene, "width": p.base_width, "height": p.base_height}),
            );
        }
        if prev.transition != now.transition {
            ev("obsTransitionChanged", json!({"name": now.transition}));
        }
    }
}

fn main_hwnd(frame: &eframe::Frame) -> isize {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match frame.window_handle().map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(w)) => w.hwnd.get() as isize,
        _ => 0,
    }
}

impl App {
    /// OBSBasic::SystemTray: icon, menu, minimize to tray, start minimized.
    fn update_tray(&mut self, frame: &eframe::Frame, ctx: &egui::Context) {
        use crate::locale::tr;
        use obsr_win::tray::{MenuItem, Tray};
        if !self.general.sys_tray {
            if self.tray.take().is_some() {
                self.tray_menu_at = None;
            }
            self.tray_first_frame = false;
            return;
        }
        if self.tray.is_none() {
            let weak = Arc::downgrade(&self.engine);
            let on_cmd: Arc<dyn Fn(u32) + Send + Sync> = Arc::new(move |id| {
                let Some(e) = weak.upgrade() else { return };
                match id {
                    2 => run_action(&e, "stream"),
                    3 => run_action(&e, "record"),
                    4 => run_action(&e, "replay"),
                    5 => {
                        if e.virtualcam_active() {
                            e.stop_virtualcam();
                        } else if let Err(m) = e.start_virtualcam() {
                            e.shared.messages.lock().push(m);
                        }
                    }
                    _ => {}
                }
            });
            self.tray = Some(Tray::start("OBS_Rust", main_hwnd(frame), on_cmd));
        }
        let Some(tray) = &self.tray else { return };
        if self
            .tray_menu_at
            .map(|t| t.elapsed().as_millis() > 500)
            .unwrap_or(true)
        {
            self.tray_menu_at = Some(Instant::now());
            let e = &self.engine;
            let item = |id: u32, label: &str| MenuItem {
                id,
                label: label.to_string(),
                checked: false,
                enabled: true,
            };
            let sep = MenuItem {
                id: 0,
                label: String::new(),
                checked: false,
                enabled: true,
            };
            let visible = obsr_win::tray::main_visible();
            let streaming = e.is_active(OutputKind::Streaming);
            let recording = e.is_active(OutputKind::Recording);
            let replay = e.is_active(OutputKind::ReplayBuffer);
            let mut menu = vec![
                item(
                    obsr_win::tray::SHOW_HIDE,
                    tr(if visible {
                        "Basic.SystemTray.Hide"
                    } else {
                        "Basic.SystemTray.Show"
                    }),
                ),
                sep.clone(),
                item(
                    2,
                    tr(if streaming {
                        "Basic.Main.StopStreaming"
                    } else {
                        "Basic.Main.StartStreaming"
                    }),
                ),
                item(
                    3,
                    tr(if recording {
                        "Basic.Main.StopRecording"
                    } else {
                        "Basic.Main.StartRecording"
                    }),
                ),
            ];
            if self.engine.shared.profile.lock().replay_buffer_enabled {
                menu.push(item(
                    4,
                    tr(if replay {
                        "Basic.Main.StopReplayBuffer"
                    } else {
                        "Basic.Main.StartReplayBuffer"
                    }),
                ));
            }
            menu.push(item(
                5,
                tr(if e.virtualcam_active() {
                    "Basic.Main.StopVirtualCam"
                } else {
                    "Basic.Main.StartVirtualCam"
                }),
            ));
            menu.push(sep);
            menu.push(item(obsr_win::tray::EXIT, tr("Exit")));
            tray.set_menu(menu);
            let tip = if streaming || recording {
                format!(
                    "OBS_Rust - {}",
                    [
                        streaming.then(|| tr("Basic.Main.StopStreaming").replace("終了", "中")),
                        recording.then(|| tr("Basic.Main.StopRecording").replace("終了", "中")),
                    ]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>()
                    .join(" / ")
                )
            } else {
                "OBS_Rust".to_string()
            };
            tray.set_tip(&tip);
        }
        while tray.events.try_recv().is_ok() {
            ctx.request_repaint();
        }
        if self.tray_first_frame {
            self.tray_first_frame = false;
            if self.general.sys_tray_when_started {
                obsr_win::tray::set_main_visible(false);
            }
        }
        // minimize to tray instead of the task bar
        if self.general.sys_tray_minimize && ctx.input(|i| i.viewport().minimized) == Some(true) {
            obsr_win::tray::set_main_visible(false);
        }
    }
}

fn set_capture_exclusion(frame: &eframe::Frame, hide: bool) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows::Win32::UI::WindowsAndMessaging::{
        SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE, WDA_NONE,
    };
    let Ok(h) = frame.window_handle() else { return };
    if let RawWindowHandle::Win32(w) = h.as_raw() {
        let hwnd = windows::Win32::Foundation::HWND(w.hwnd.get() as _);
        unsafe {
            let _ = SetWindowDisplayAffinity(
                hwnd,
                if hide {
                    WDA_EXCLUDEFROMCAPTURE
                } else {
                    WDA_NONE
                },
            );
        }
    }
}

/// A dialog in its own OS window (like OBS' Qt dialogs), centred over the
/// main window and brought to the front when it opens. Returns
/// (close requested, OK, cancel) when `buttons` is set.
fn dialog(
    ctx: &egui::Context,
    key: &str,
    title: &str,
    size: [f32; 2],
    opened: &mut std::collections::HashSet<String>,
    buttons: bool,
    mut body: impl FnMut(&mut egui::Ui),
) -> (bool, bool, bool) {
    use crate::locale::tr;
    let id = egui::ViewportId::from_hash_of(("obs-dialog", key));
    let main = ctx.input(|i| i.viewport().outer_rect);
    let mut b = egui::ViewportBuilder::default()
        .with_title(title)
        .with_inner_size(size)
        .with_min_inner_size([size[0] * 0.6, size[1] * 0.5])
        .with_minimize_button(false)
        .with_maximize_button(false)
        .with_taskbar(false)
        .with_active(true);
    if let Some(m) = main {
        b = b.with_position(Pos2::new(
            m.center().x - size[0] / 2.0,
            (m.center().y - size[1] / 2.0).max(m.min.y),
        ));
    }
    if opened.insert(key.to_string()) {
        ctx.send_viewport_cmd_to(id, egui::ViewportCommand::Focus);
    }
    let (mut ok, mut cancel) = (false, false);
    let closed = ctx.show_viewport_immediate(id, b, |ui, _| {
        let vctx = ui.ctx().clone();
        if buttons {
            egui::Panel::bottom(("dlg-buttons", key))
                .frame(
                    egui::Frame::new()
                        .fill(crate::theme::BG_WINDOW())
                        .inner_margin(8),
                )
                .show_separator_line(false)
                .show(ui, |ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add(egui::Button::new(tr("Cancel")).min_size(EVec2::new(90.0, 26.0)))
                            .clicked()
                        {
                            cancel = true;
                        }
                        if ui
                            .add(egui::Button::new(tr("OK")).min_size(EVec2::new(90.0, 26.0)))
                            .clicked()
                        {
                            ok = true;
                        }
                    });
                });
        }
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(crate::theme::BG_WINDOW())
                    .inner_margin(10),
            )
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink(false)
                    .show(ui, |ui| body(ui));
            });
        vctx.input(|i| i.viewport().close_requested())
    });
    if closed || ok || cancel {
        opened.remove(key);
    }
    (closed, ok, cancel)
}

/// obs-browser's properties (same keys and defaults).
fn browser_props(ui: &mut egui::Ui, s: &mut serde_json::Map<String, serde_json::Value>) {
    let mut local = s
        .get("is_local_file")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if ui.checkbox(&mut local, "ローカルファイル").changed() {
        s.insert("is_local_file".into(), local.into());
    }
    if local {
        props::edit(
            ui,
            "brf",
            &[props::Param {
                key: "local_file",
                label: "ローカルファイル",
                kind: props::Kind::File,
            }],
            s,
        );
    } else {
        let mut url = s
            .get("url")
            .and_then(|v| v.as_str())
            .unwrap_or("https://obsproject.com/browser-source")
            .to_string();
        ui.horizontal(|ui| {
            ui.label("URL");
            if ui
                .add(egui::TextEdit::singleline(&mut url).desired_width(420.0))
                .changed()
            {
                s.insert("url".into(), url.into());
            }
        });
    }
    for (k, l, d, max) in [
        ("width", "幅", 800i64, 8192i64),
        ("height", "高さ", 600, 8192),
    ] {
        let mut v = s.get(k).and_then(|v| v.as_i64()).unwrap_or(d);
        ui.horizontal(|ui| {
            ui.label(l);
            if ui
                .add(egui::DragValue::new(&mut v).range(1..=max))
                .changed()
            {
                s.insert(k.into(), v.into());
            }
        });
    }
    let mut reroute = s
        .get("reroute_audio")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if ui.checkbox(&mut reroute, "OBS経由で音声を制御").changed() {
        s.insert("reroute_audio".into(), reroute.into());
    }
    // obs-browser "ページの権限" (webpage_control_level, window.obsstudio)
    let mut level = s
        .get("webpage_control_level")
        .and_then(|v| v.as_i64())
        .unwrap_or(1);
    let levels = [
        "OBSへのアクセス権なし",
        "OBSのステータス情報への読み取りアクセス",
        "ユーザー情報への読み取りアクセス (シーンコレクション、トランジション)",
        "OBSへの基本アクセス (リプレイバッファの保存など)",
        "OBSへの高度なアクセス (シーン切替、リプレイバッファの開始/停止など)",
        "OBSへのフルアクセス (警告なしの配信開始/停止など)",
    ];
    ui.horizontal(|ui| {
        ui.label("ページの権限");
        egui::ComboBox::from_id_salt("webpage_control_level")
            .width(380.0)
            .selected_text(levels[level.clamp(0, 5) as usize])
            .show_ui(ui, |ui| {
                for (i, l) in levels.iter().enumerate() {
                    if ui.selectable_value(&mut level, i as i64, *l).changed() {
                        s.insert("webpage_control_level".into(), level.into());
                    }
                }
            });
    });
    ui.label("カスタム CSS");
    let mut css = s
        .get("css")
        .and_then(|v| v.as_str())
        .unwrap_or(obsr_win::browser::DEFAULT_CSS)
        .to_string();
    if ui
        .add(
            egui::TextEdit::multiline(&mut css)
                .desired_width(480.0)
                .desired_rows(4)
                .code_editor(),
        )
        .changed()
    {
        s.insert("css".into(), css.into());
    }
    if ui.button("現在のページを更新").clicked() {
        // any settings change recreates the page
        let n = s.get("refresh_nonce").and_then(|v| v.as_i64()).unwrap_or(0) + 1;
        s.insert("refresh_nonce".into(), n.into());
    }
    ui.label(
        egui::RichText::new("Microsoft Edge WebView2 ランタイムで表示します（Windows 10/11 には標準で入っています）")
            .color(crate::theme::TEXT_MUTED()),
    );
}

/// obs-vst's properties: plug-in list, open/close interface, open when active.
fn vst_props(ui: &mut egui::Ui, key: &str, s: &mut serde_json::Map<String, serde_json::Value>) {
    use crate::locale::tr;
    static PLUGINS: std::sync::OnceLock<Vec<(String, std::path::PathBuf)>> =
        std::sync::OnceLock::new();
    let plugins = PLUGINS.get_or_init(obsr_win::vst::scan);
    let cur = s
        .get("plugin_path")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let cur_name = plugins
        .iter()
        .find(|p| p.1.to_string_lossy() == cur)
        .map(|p| p.0.clone())
        .unwrap_or_else(|| {
            std::path::Path::new(&cur)
                .file_stem()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        });
    ui.horizontal(|ui| {
        ui.label(tr("VstPlugin"));
        egui::ComboBox::from_id_salt(("vst", key))
            .width(300.0)
            .selected_text(cur_name)
            .show_ui(ui, |ui| {
                if plugins.is_empty() {
                    ui.label("VST フォルダにプラグインが見つかりません");
                }
                for (n, p) in plugins {
                    let ps = p.to_string_lossy().into_owned();
                    if ui.selectable_label(ps == cur, n).clicked() {
                        s.insert("plugin_path".into(), ps.into());
                        s.remove("chunk_data");
                        s.remove("chunk_hash");
                    }
                }
            });
        if ui.button(tr("Browse")).clicked() {
            if let Some(p) = rfd::FileDialog::new()
                .add_filter("VST 2.x", &["dll"])
                .pick_file()
            {
                s.insert(
                    "plugin_path".into(),
                    p.to_string_lossy().into_owned().into(),
                );
                s.remove("chunk_data");
                s.remove("chunk_hash");
            }
        }
    });
    if obsr_win::vst::editor_open(key) {
        if ui.button(tr("ClosePluginInterface")).clicked() {
            obsr_win::vst::close_editor(key);
        }
    } else if ui.button(tr("OpenPluginInterface")).clicked() {
        if let Err(e) = obsr_win::vst::open_editor(key) {
            ui.ctx()
                .data_mut(|d| d.insert_temp(egui::Id::unique(("vst-err", key)), e));
        }
    }
    if let Some(e) = ui
        .ctx()
        .data(|d| d.get_temp::<String>(egui::Id::unique(("vst-err", key))))
    {
        ui.label(egui::RichText::new(e).color(crate::theme::RED2));
    }
    let mut b = s
        .get("open_when_active_vst_settings")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if ui.checkbox(&mut b, tr("OpenInterfaceWhenActive")).changed() {
        s.insert("open_when_active_vst_settings".into(), b.into());
    }
}

fn move_in(v: &mut [String], name: &str, delta: i32) {
    if let Some(i) = v.iter().position(|x| x == name) {
        let j = (i as i32 + delta).clamp(0, v.len() as i32 - 1) as usize;
        v.swap(i, j);
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        if self.hidden_from_capture != Some(self.general.hide_from_capture) {
            self.hidden_from_capture = Some(self.general.hide_from_capture);
            set_capture_exclusion(frame, self.general.hide_from_capture);
        }
        use crate::theme::{BG_WINDOW, BORDER};
        let ctx = ui.ctx().clone();
        if self.main_hwnd == 0 {
            self.main_hwnd = main_hwnd(frame);
        }
        self.update_tray(frame, &ctx);
        self.browser_events();
        let msgs: Vec<String> = std::mem::take(&mut *self.engine.shared.messages.lock());
        if let Some(m) = msgs.into_iter().last() {
            self.msg(m);
        }
        self.update_textures(&ctx);
        self.update_title(&ctx);
        {
            let sel = self.selected_source_name();
            let mut cur = self.engine.shared.selected_source.lock();
            if *cur != sel {
                *cur = sel;
            }
        }
        if self.engine.shared.dirty.swap(false, Ordering::Relaxed) {
            self.dirty = true;
        }
        crate::theme::poll(ui.ctx());
        // undo: one step per gesture (committed when the mouse is released)
        if !ui.ctx().input(|i| i.pointer.any_down()) {
            let c = self.engine.shared.collection.lock();
            self.undo.commit(&c);
        }
        if !ui.ctx().egui_wants_keyboard_input() {
            let (z, y) = ui.ctx().input_mut(|i| {
                (
                    i.consume_key(egui::Modifiers::COMMAND, egui::Key::Z),
                    i.consume_key(egui::Modifiers::COMMAND, egui::Key::Y)
                        || i.consume_key(
                            egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
                            egui::Key::Z,
                        ),
                )
            });
            if z || y {
                self.undo_redo(y);
            }
        }
        let plain = egui::Frame::new().fill(BG_WINDOW());
        egui::Panel::top("menu")
            .frame(plain.inner_margin(egui::Margin::symmetric(0, 0)))
            .show_separator_line(false)
            .show(ui, |ui| self.menu_bar(ui));
        if self.show_status_bar {
            egui::Panel::bottom("status")
                .exact_size(26.0)
                .frame(plain.inner_margin(egui::Margin::symmetric(2, 0)))
                .show_separator_line(false)
                .show(ui, |ui| {
                    let r = ui.max_rect();
                    ui.painter()
                        .line_segment([r.left_top(), r.right_top()], Stroke::new(1.0, BORDER()));
                    self.status_bar(ui)
                });
        }
        // OBS' "フルハイト ドック": left docks span the full height; otherwise
        // the bottom dock row spans the full width
        let side = self.general.side_docks;
        if !side {
            self.bottom_docks_panel(ui, plain);
        }
        let left = egui::Panel::left("left-docks")
            .resizable(!self.docks_locked)
            .default_size(self.left_width)
            .min_size(160.0)
            .frame(plain.inner_margin(egui::Margin {
                left: 0,
                right: 0,
                top: 1,
                bottom: 0,
            }))
            .show_separator_line(false)
            .show(ui, |ui| self.left_docks(ui));
        self.left_width = left.response.rect.width();
        if side {
            self.bottom_docks_panel(ui, plain);
        }
        egui::CentralPanel::default()
            .frame(plain.inner_margin(egui::Margin {
                left: 5,
                right: 5,
                top: 1,
                bottom: 0,
            }))
            .show(ui, |ui| {
                let full = ui.available_rect_before_wrap();
                ui.allocate_rect(full, Sense::hover());
                let bar_h = if self.show_context_bar { 44.0 } else { 0.0 };
                let zoom_h = 20.0;
                // preview frame (with OBS' preview scroll bars on the right / bottom)
                let frame = Rect::from_min_max(
                    Pos2::new(full.min.x + 4.0, full.min.y),
                    Pos2::new(full.max.x - 16.0, full.max.y - bar_h - zoom_h - 6.0),
                );
                let p = ui.painter();
                p.rect_filled(frame, 0.0, crate::theme::BG_PREVIEW());
                let vbar = Rect::from_min_max(
                    Pos2::new(frame.max.x + 1.0, frame.min.y),
                    Pos2::new(full.max.x, frame.max.y),
                );
                p.rect_stroke(
                    vbar,
                    0.0,
                    Stroke::new(1.0, crate::theme::BG_BASE()),
                    egui::StrokeKind::Inside,
                );
                p.line_segment(
                    [
                        Pos2::new(frame.min.x, frame.max.y + 0.5),
                        Pos2::new(frame.max.x, frame.max.y + 0.5),
                    ],
                    Stroke::new(1.0, crate::theme::BG_BASE()),
                );
                let mut pui =
                    ui.new_child(egui::UiBuilder::new().max_rect(frame).id_salt("preview"));
                self.preview_panel(&mut pui);
                let zoom = Rect::from_min_max(
                    Pos2::new(full.min.x, frame.max.y + 1.0),
                    Pos2::new(full.max.x, frame.max.y + 1.0 + zoom_h),
                );
                self.zoom_bar(ui, zoom);
                if self.show_context_bar {
                    let bar =
                        Rect::from_min_max(Pos2::new(full.min.x, full.max.y - bar_h), full.max);
                    ui.painter()
                        .rect_filled(bar, crate::theme::RADIUS, crate::theme::BG_BASE());
                    let mut bui = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(bar.shrink2(EVec2::new(4.0, 6.0)))
                            .layout(egui::Layout::left_to_right(egui::Align::Center))
                            .id_salt("ctxbar"),
                    );
                    self.context_bar(&mut bui);
                }
            });
        self.engine.poll_reconnect();
        self.tools_tick();
        // VST editors closed: store the plug-in state like obs-vst's vst_save
        for (key, path, chunk) in obsr_win::vst::take_chunk_updates() {
            if let Some((src, filter)) = key.split_once('/') {
                let (src, filter) = (src.to_string(), filter.to_string());
                self.with_coll(|c| {
                    if let Some(f) = source_any_mut(c, &src)
                        .and_then(|s| s.filters.iter_mut().find(|f| f.name == filter))
                    {
                        f.settings
                            .insert("plugin_path".into(), path.replace('\\', "/").into());
                        f.settings.insert("chunk_data".into(), chunk.into());
                        f.settings.insert("chunk_hash".into(), "".into());
                    }
                });
            }
        }
        self.tools_dialogs(&ctx);
        self.scripts_tick();
        self.scripts_dialog(&ctx);
        self.wizard_dialog(&ctx);
        self.update_dialog(&ctx);
        self.interact_window(&ctx);
        self.missing_files_dialog(&ctx);
        if let Some(safe) = self.restart_safe {
            use crate::locale::tr;
            let mut ans = None;
            egui::Modal::new(egui::Id::new("obs-safe-restart")).show(&ctx, |ui| {
                ui.label(tr(if safe {
                    "SafeMode.Restart"
                } else {
                    "SafeMode.RestartNormal"
                }));
                ui.horizontal(|ui| {
                    if ui.button(tr("Yes")).clicked() {
                        ans = Some(true);
                    }
                    if ui.button(tr("No")).clicked() {
                        ans = Some(false);
                    }
                });
            });
            if let Some(a) = ans {
                self.restart_safe = None;
                if a {
                    if let Ok(exe) = std::env::current_exe() {
                        let mut c = std::process::Command::new(exe);
                        if safe {
                            c.arg("--safe-mode");
                        }
                        if c.spawn().is_ok() {
                            self.exit_confirmed = true;
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                    }
                }
            }
        }
        if let Some((w, h)) = self.resize_output_to {
            use crate::locale::tr;
            let mut ans = None;
            egui::Modal::new(egui::Id::new("obs-resize-output")).show(&ctx, |ui| {
                ui.label(tr("ResizeOutputSizeOfSource.Text"));
                ui.label(tr("ResizeOutputSizeOfSource.Continue"));
                ui.horizontal(|ui| {
                    if ui.button(tr("Yes")).clicked() {
                        ans = Some(true);
                    }
                    if ui.button(tr("No")).clicked() {
                        ans = Some(false);
                    }
                });
            });
            if let Some(a) = ans {
                self.resize_output_to = None;
                if a {
                    let mut p = self.engine.shared.profile.lock().clone();
                    p.base_width = w;
                    p.base_height = h;
                    p.output_width = w;
                    p.output_height = h;
                    let _ = self.paths.save_profile(&p);
                    self.msg("解像度を変更しました。適用するには再起動してください".to_string());
                }
            }
        }
        self.remux_dialog(&ctx);
        self.log_viewer_dialog(&ctx);
        self.browser_docks_dialog(&ctx);
        self.browser_docks.retain(|_, w| w.is_open());
        let upd = self.update_result.lock().unwrap().take();
        if let Some(m) = upd {
            self.msg(m);
        }
        self.dialogs(&ctx);
        self.projectors(&ctx);
        self.transform_window(&ctx);
        self.stats_dialog(&ctx);
        self.adv_audio_dialog(&ctx);
        if self.dirty && self.last_save.elapsed() > Duration::from_secs(2) {
            self.save_now();
        }
        ctx.request_repaint_after(Duration::from_millis(33));
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.ws = None;
        self.engine.stop_virtualcam();
        self.store_saved_projectors();
        if !self.scripts.is_empty() {
            self.store_scripts_now();
            self.unload_scripts();
        }
        self.save_now();
    }
}

/// 3x5 bitmap glyphs for the HDR preview's labels (digits, "px", ".", "-", "x").
fn tiny_glyph(c: char) -> Option<[u8; 5]> {
    Some(match c {
        '0' => [7, 5, 5, 5, 7],
        '1' => [2, 6, 2, 2, 7],
        '2' => [7, 1, 7, 4, 7],
        '3' => [7, 1, 7, 1, 7],
        '4' => [5, 5, 7, 1, 1],
        '5' => [7, 4, 7, 1, 7],
        '6' => [7, 4, 7, 5, 7],
        '7' => [7, 1, 1, 1, 1],
        '8' => [7, 5, 7, 5, 7],
        '9' => [7, 5, 7, 1, 7],
        'p' => [0, 7, 5, 7, 4],
        'x' | '×' => [0, 5, 2, 5, 0],
        '.' => [0, 0, 0, 0, 2],
        ',' => [0, 0, 0, 2, 4],
        '-' => [0, 0, 7, 0, 0],
        '%' => [5, 1, 2, 4, 5],
        _ => return None,
    })
}
