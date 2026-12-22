//! Process start (obs-main.cpp): command line, portable mode, the "already
//! running" question and the unclean-shutdown question.

use super::App;
use eframe::egui;
use obsr_core::locale::tr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::OnceLock;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Opts {
    pub multi: bool,
    pub portable: bool,
    pub verbose: bool,
    pub safe_mode: bool,
    pub always_on_top: bool,
    pub start_streaming: bool,
    pub start_recording: bool,
    pub start_replaybuffer: bool,
    pub start_virtualcam: bool,
    pub collection: String,
    pub profile: String,
    pub scene: String,
    pub minimize_tray: bool,
    pub studio_mode: bool,
    pub disable_updater: bool,
    pub disable_missing_files_check: bool,
    pub help: bool,
    pub version: bool,
}

const HELP: &str = "--help, -h: Get list of available commands.\n\n\
--startstreaming: Automatically start streaming.\n\
--startrecording: Automatically start recording.\n\
--startreplaybuffer: Start replay buffer.\n\
--startvirtualcam: Start virtual camera (if available).\n\n\
--collection <string>: Use specific scene collection.\n\
--profile <string>: Use specific profile.\n\
--scene <string>: Start with specific scene.\n\n\
--studio-mode: Enable studio mode.\n\
--minimize-to-tray: Minimize to system tray.\n\
--portable, -p: Use portable mode.\n\
--multi, -m: Don't warn when launching multiple instances.\n\n\
--safe-mode: Run in Safe Mode (disables third-party plugins, scripting, and WebSockets).\n\
--only-bundled-plugins: Only load included (first-party) plugins\n\
--verbose: Make log more verbose.\n\
--always-on-top: Start in 'always on top' mode.\n\n\
--unfiltered_log: Make log unfiltered.\n\n\
--disable-updater: Disable built-in updater (Windows/Mac only)\n\n\
--disable-missing-files-check: Disable the missing files dialog which can appear on startup.\n\n";

impl Opts {
    pub fn parse(args: impl IntoIterator<Item = String>) -> Self {
        let mut o = Opts::default();
        let mut it = args.into_iter();
        while let Some(a) = it.next() {
            match a.as_str() {
                "--multi" | "-m" => o.multi = true,
                "--portable" | "-p" => o.portable = true,
                "--verbose" | "--unfiltered_log" => o.verbose = true,
                "--safe-mode" => o.safe_mode = true,
                "--always-on-top" => o.always_on_top = true,
                "--startstreaming" => o.start_streaming = true,
                "--startrecording" => o.start_recording = true,
                "--startreplaybuffer" => o.start_replaybuffer = true,
                "--startvirtualcam" => o.start_virtualcam = true,
                "--collection" => o.collection = it.next().unwrap_or_default(),
                "--profile" => o.profile = it.next().unwrap_or_default(),
                "--scene" => o.scene = it.next().unwrap_or_default(),
                "--minimize-to-tray" => o.minimize_tray = true,
                "--studio-mode" => o.studio_mode = true,
                "--disable-updater" => o.disable_updater = true,
                "--disable-missing-files-check" => o.disable_missing_files_check = true,
                "--help" | "-h" => o.help = true,
                "--version" | "-V" => o.version = true,
                _ => {}
            }
        }
        o
    }
}

static OPTS: OnceLock<Opts> = OnceLock::new();
static SAFE: AtomicBool = AtomicBool::new(false);
static MUTEX: AtomicIsize = AtomicIsize::new(0);

pub fn opts() -> &'static Opts {
    OPTS.get_or_init(Opts::default)
}

/// `--safe-mode`, or chosen after a crash.
pub fn safe_mode() -> bool {
    SAFE.load(Ordering::Relaxed)
}

/// What has to be asked before the program starts.
#[derive(Clone, Copy, PartialEq)]
enum Ask {
    Running,
    Unclean,
}

pub struct Boot {
    ask: Vec<Ask>,
    app: Option<App>,
}

fn sentinel_dir() -> PathBuf {
    crate::paths::rust_root().join(".sentinel")
}

fn sentinel_file() -> PathBuf {
    sentinel_dir().join(format!("run_{}", std::process::id()))
}

/// CheckIfAlreadyRunning: true when another instance holds the mutex.
fn take_mutex() -> bool {
    use windows::core::HSTRING;
    use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows::Win32::System::Threading::CreateMutexW;
    let mut name = "OBSRustCore".to_string();
    if opts().portable {
        name = format!("OBSRustPortable{}", obsr_core::config_root().display());
    }
    let name: String = name.chars().map(|c| if c.is_alphanumeric() { c } else { '_' }).collect();
    unsafe {
        match CreateMutexW(None, false, &HSTRING::from(name)) {
            Ok(h) => {
                let running = GetLastError() == ERROR_ALREADY_EXISTS;
                MUTEX.store(h.0 as isize, Ordering::Relaxed);
                running
            }
            Err(_) => false,
        }
    }
}

/// Clean shutdown: before the process exits or restarts itself.
pub fn finish() {
    let _ = std::fs::remove_file(sentinel_file());
    let h = MUTEX.swap(0, Ordering::Relaxed);
    if h != 0 {
        use windows::Win32::Foundation::{CloseHandle, HANDLE};
        unsafe {
            let _ = CloseHandle(HANDLE(h as *mut _));
        }
    }
}

/// Arguments and portable mode; false = exit now (--help / --version).
pub fn init() -> bool {
    let mut o = Opts::parse(std::env::args().skip(1));
    if o.help {
        use windows::core::{w, HSTRING};
        use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONASTERISK, MB_OK};
        unsafe {
            MessageBoxW(None, &HSTRING::from(HELP), w!("Help"), MB_OK | MB_ICONASTERISK);
        }
        return false;
    }
    if o.version {
        println!("OBS_Rust - {}", env!("CARGO_PKG_VERSION"));
        return false;
    }
    let base = std::env::current_exe().ok().and_then(|e| e.parent().map(|p| p.to_path_buf())).unwrap_or_default();
    let has = |names: &[&str]| names.iter().any(|n| base.join(n).exists());
    o.portable |= has(&["portable_mode", "obs_portable_mode", "portable_mode.txt", "obs_portable_mode.txt"]);
    o.disable_updater |= has(&["disable_updater", "disable_updater.txt"]);
    o.disable_missing_files_check |= has(&["disable_missing_files_check", "disable_missing_files_check.txt"]);
    if o.portable {
        obsr_core::set_config_root(base.join("config"));
    }
    SAFE.store(o.safe_mode, Ordering::Relaxed);
    let _ = OPTS.set(o);
    true
}

impl Boot {
    pub fn new(ctx: &egui::Context) -> Self {
        let args: Vec<String> = std::env::args().skip(1).collect();
        if !args.is_empty() {
            log::info!("Command Line Arguments: {}", args.join(" "));
        }
        let running = take_mutex();
        let dir = sentinel_dir();
        let _ = std::fs::create_dir_all(&dir);
        let stale: Vec<PathBuf> = std::fs::read_dir(&dir)
            .map(|d| d.flatten().map(|e| e.path()).filter(|p| p.is_file()).collect())
            .unwrap_or_default();
        let mut ask = Vec::new();
        if running {
            // several instances share the folder: other sentinels are not a crash
            if !opts().multi {
                ask.push(Ask::Running);
            }
        } else {
            if !stale.is_empty() {
                log::warn!("Crash or unclean shutdown detected");
                if !safe_mode() {
                    ask.push(Ask::Unclean);
                }
            }
            for f in stale {
                let _ = std::fs::remove_file(f);
            }
        }
        // the CI run has nobody to answer
        if std::env::var_os("OBSR_UI_TEST").is_some() {
            ask.clear();
        }
        if !ask.is_empty() {
            super::fonts::install(ctx);
        }
        Boot { ask, app: None }
    }

    fn question(&mut self, ui: &mut egui::Ui, a: Ask) {
        let (title, text, yes, no) = match a {
            Ask::Running => ("AlreadyRunning.Title", "AlreadyRunning.Text", "AlreadyRunning.LaunchAnyway", "Cancel"),
            Ask::Unclean => (
                "CrashHandling.Dialog.Title",
                "CrashHandling.Labels.Text",
                "CrashHandling.Buttons.LaunchSafe",
                "CrashHandling.Buttons.LaunchNormal",
            ),
        };
        let ctx = ui.ctx().clone();
        egui::CentralPanel::default().show(ui, |_| {});
        egui::Window::new(tr(title))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .default_width(480.0)
            .show(&ctx, |ui| {
                ui.label(tr(text).replace("\\n", "\n"));
                ui.add_space(10.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    // the default button is the cautious one
                    let n = ui.button(tr(no)).clicked() || ui.input(|i| i.key_pressed(egui::Key::Enter));
                    let y = ui.button(tr(yes)).clicked();
                    match (a, y, n) {
                        (Ask::Running, true, _) => {
                            log::warn!("User is now running multiple instances of OBS!");
                            self.ask.remove(0);
                        }
                        (Ask::Running, _, true) => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                        (Ask::Unclean, true, _) => {
                            log::info!("[Safe Mode] Safe mode launch selected");
                            SAFE.store(true, Ordering::Relaxed);
                            self.ask.remove(0);
                        }
                        (Ask::Unclean, _, true) => {
                            self.ask.remove(0);
                        }
                        _ => {}
                    }
                });
            });
    }
}

impl eframe::App for Boot {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        if let Some(a) = self.app.as_mut() {
            return a.ui(ui, frame);
        }
        if let Some(a) = self.ask.first().copied() {
            return self.question(ui, a);
        }
        let _ = std::fs::write(sentinel_file(), "");
        let ctx = ui.ctx().clone();
        let mut app = App::new(&ctx);
        app.apply_startup(&ctx);
        self.app = Some(app);
        ctx.request_repaint();
    }

    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        if let Some(a) = self.app.as_mut() {
            a.on_exit(gl);
        }
        finish();
    }
}

impl App {
    /// The options that act once everything is loaded (OBSBasic::OnFirstLoad).
    fn apply_startup(&mut self, ctx: &egui::Context) {
        use obsr_win::engine::OutputKind;
        let o = opts();
        if o.studio_mode {
            self.general.preview_program_mode = true;
        }
        if o.always_on_top {
            self.always_on_top = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(egui::WindowLevel::AlwaysOnTop));
        }
        if o.disable_missing_files_check {
            self.missing.scan = false;
        }
        if safe_mode() {
            return;
        }
        if o.start_streaming && !self.engine.is_active(OutputKind::Streaming) {
            self.toggle_output(OutputKind::Streaming);
        }
        if o.start_recording && !self.engine.is_active(OutputKind::Recording) {
            self.toggle_output(OutputKind::Recording);
        }
        if o.start_replaybuffer && !self.engine.is_active(OutputKind::ReplayBuffer) {
            self.toggle_output(OutputKind::ReplayBuffer);
        }
        if o.start_virtualcam && !self.engine.virtualcam_active() {
            self.toggle_vcam();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_like_obs() {
        let o = Opts::parse(["-m", "--scene", "A B", "--startrecording", "--unknown", "--profile"].map(String::from));
        assert!(o.multi && o.start_recording && !o.start_streaming);
        assert_eq!(o.scene, "A B");
        assert_eq!(o.profile, "");
    }
}
