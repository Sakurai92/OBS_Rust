//! frontend-tools ports: Output Timer (output-timer.cpp), Automatic Scene
//! Switcher (auto-scene-switcher.cpp / -win.cpp) and the Log Viewer
//! (OBSLogViewer), plus the in-memory logger that feeds it.

use super::App;
use eframe::egui;
use obsr_win::engine::OutputKind;
use std::collections::VecDeque;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

// ------------------------------------------------------------- logger

static LOG: OnceLock<parking_lot::Mutex<VecDeque<String>>> = OnceLock::new();
/// logs/<date>.txt like OBS (base_get_log_handler -> log file)
static LOG_FILE: OnceLock<parking_lot::Mutex<Option<std::fs::File>>> = OnceLock::new();

fn stamp() -> String {
    let t = obsr_win::engine::local_datetime();
    format!(
        "{:04}-{:02}-{:02} {:02}-{:02}-{:02}",
        t.year, t.month, t.day, t.hour, t.minute, t.second
    )
}

/// OBS keeps the 10 newest files in logs/ and crashes/.
fn prune(dir: &std::path::Path, keep: usize) {
    if let Ok(rd) = std::fs::read_dir(dir) {
        let mut v: Vec<_> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "txt"))
            .collect();
        v.sort();
        while v.len() > keep {
            let _ = std::fs::remove_file(v.remove(0));
        }
    }
}

/// Crash handler (OBS: main_crash_handler): writes crashes/Crash <date>.txt
/// with the panic message, backtrace and the last log lines.
fn install_crash_handler() {
    std::panic::set_hook(Box::new(|info| {
        let dir = crate::paths::rust_root().join("crashes");
        let _ = std::fs::create_dir_all(&dir);
        prune(&dir, 9);
        let bt = std::backtrace::Backtrace::force_capture();
        let tail: Vec<String> = LOG
            .get()
            .map(|l| l.lock().iter().rev().take(200).rev().cloned().collect())
            .unwrap_or_default();
        let text = format!(
            "Unhandled exception: {info}\r\nDate/Time: {}\r\nVersion: obs-rust {}\r\nOS: Windows\r\n\r\nThread {:?}:\r\n{bt}\r\n\r\nLast log lines:\r\n{}",
            stamp(),
            env!("CARGO_PKG_VERSION"),
            std::thread::current().name().unwrap_or("?"),
            tail.join("\r\n")
        );
        let path = dir.join(format!("Crash {}.txt", stamp()));
        let _ = std::fs::write(&path, &text);
        eprintln!("{text}");
        if std::thread::current().name() == Some("main") {
            use windows::core::HSTRING;
            use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};
            unsafe {
                MessageBoxW(
                    None,
                    &HSTRING::from(format!(
                        "OBS_Rust がクラッシュしました。\n\nクラッシュログ: {}\n\n{info}",
                        path.display()
                    )),
                    &HSTRING::from("OBS_Rust クラッシュ"),
                    MB_OK | MB_ICONERROR,
                );
            }
        }
    }));
}

struct RingLogger;
impl log::Log for RingLogger {
    fn enabled(&self, m: &log::Metadata) -> bool {
        m.level() <= log::max_level()
    }
    fn log(&self, r: &log::Record) {
        if !self.enabled(r.metadata()) {
            return;
        }
        let line = format!("[{}] {}: {}", r.level(), r.target(), r.args());
        eprintln!("{line}");
        if let Some(f) = LOG_FILE.get_or_init(Default::default).lock().as_mut() {
            use std::io::Write;
            let t = obsr_win::engine::local_datetime();
            let _ = writeln!(f, "{:02}:{:02}:{:02}: {line}", t.hour, t.minute, t.second);
        }
        let mut q = LOG.get_or_init(Default::default).lock();
        if q.len() >= 2000 {
            q.pop_front(); // MEMORY: bounded
        }
        q.push_back(line);
    }
    fn flush(&self) {}
}

pub fn init_logger() {
    let dir = crate::paths::rust_root().join("logs");
    let _ = std::fs::create_dir_all(&dir);
    prune(&dir, 9);
    *LOG_FILE.get_or_init(Default::default).lock() =
        std::fs::File::create(dir.join(format!("{}.txt", stamp()))).ok();
    install_crash_handler();
    let level = if super::startup::opts().verbose { log::LevelFilter::Debug } else { log::LevelFilter::Info };
    static L: RingLogger = RingLogger;
    let _ = log::set_logger(&L).map(|_| log::set_max_level(level));
}

// ------------------------------------------------------------- tools state

#[derive(Default)]
pub struct Tools {
    pub timer_open: bool,
    pub stream_minutes: u32,
    pub record_minutes: u32,
    stream_deadline: Option<Instant>,
    record_deadline: Option<Instant>,
    pub switcher_open: bool,
    pub switcher_enabled: bool,
    /// (window title substring, scene)
    pub switches: Vec<(String, String)>,
    pub no_match_scene: Option<String>,
    new_title: String,
    new_scene: String,
    last_check: Option<Instant>,
    pub log_open: bool,
}

fn foreground_title() -> String {
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowTextW};
    unsafe {
        let h = GetForegroundWindow();
        let mut buf = [0u16; 512];
        let n = GetWindowTextW(h, &mut buf);
        String::from_utf16_lossy(&buf[..n.max(0) as usize])
    }
}

impl Tools {
    /// Load the switcher settings OBS' frontend-tools saves in the scene
    /// collection (modules → auto-scene-switcher).
    pub fn load_switcher(&mut self, c: &obsr_core::SceneCollection) {
        let Some(m) = c
            .extra
            .get("modules")
            .and_then(|m| m.get("auto-scene-switcher"))
        else {
            return;
        };
        self.switcher_enabled = m.get("active").and_then(|v| v.as_bool()).unwrap_or(false);
        let use_nm = m
            .get("switch_if_not_matching")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        self.no_match_scene = m
            .get("non_matching_scene")
            .and_then(|v| v.as_str())
            .filter(|s| use_nm && !s.is_empty())
            .map(String::from);
        self.switches = m
            .get("switches")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|e| {
                        Some((
                            e.get("window_title")?.as_str()?.to_string(),
                            e.get("scene")?.as_str()?.to_string(),
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default();
    }

    pub fn store_switcher(&self, c: &mut obsr_core::SceneCollection) {
        let modules = c
            .extra
            .entry("modules")
            .or_insert_with(|| serde_json::json!({}));
        if !modules.is_object() {
            *modules = serde_json::json!({});
        }
        let switches: Vec<_> = self
            .switches
            .iter()
            .map(|(t, s)| serde_json::json!({"window_title": t, "scene": s}))
            .collect();
        modules.as_object_mut().unwrap().insert(
            "auto-scene-switcher".into(),
            serde_json::json!({
                "interval": 300,
                "non_matching_scene": self.no_match_scene.clone().unwrap_or_default(),
                "switch_if_not_matching": self.no_match_scene.is_some(),
                "active": self.switcher_enabled,
                "switches": switches,
            }),
        );
    }
}

impl App {
    /// Called every frame: timers and the scene switcher.
    pub(super) fn tools_tick(&mut self) {
        let now = Instant::now();
        for (kind, dl) in [
            (OutputKind::Streaming, self.tools.stream_deadline),
            (OutputKind::Recording, self.tools.record_deadline),
        ] {
            if let Some(d) = dl {
                if !self.engine.is_active(kind) {
                    self.set_deadline(kind, None);
                } else if now >= d {
                    self.toggle_output(kind);
                    self.set_deadline(kind, None);
                }
            }
        }
        if self.tools.switcher_enabled
            && self
                .tools
                .last_check
                .map(|t| t.elapsed() > Duration::from_millis(300))
                .unwrap_or(true)
        {
            self.tools.last_check = Some(now);
            let title = foreground_title();
            let target = self
                .tools
                .switches
                .iter()
                .find(|(t, _)| !t.is_empty() && title.contains(t.as_str()))
                .map(|(_, s)| s.clone())
                .or_else(|| self.tools.no_match_scene.clone());
            if let Some(scene) = target {
                let cur = self
                    .engine
                    .shared
                    .collection
                    .lock()
                    .current_program_scene
                    .clone();
                if cur != scene && self.engine.shared.collection.lock().scene(&scene).is_some() {
                    self.with_coll(|c| c.current_scene = scene.clone());
                    self.engine.transition_to(&scene);
                }
            }
        }
    }

    fn set_deadline(&mut self, kind: OutputKind, d: Option<Instant>) {
        match kind {
            OutputKind::Streaming => self.tools.stream_deadline = d,
            _ => self.tools.record_deadline = d,
        }
    }

    pub(super) fn tools_windows(&mut self, ctx: &egui::Context) {
        if self.tools.timer_open {
            let mut open = true;
            egui::Window::new("出力タイマー")
                .open(&mut open)
                .show(ctx, |ui| {
                    for (kind, label) in [
                        (OutputKind::Streaming, "配信"),
                        (OutputKind::Recording, "録画"),
                    ] {
                        ui.horizontal(|ui| {
                            ui.label(format!("{label}を停止するまで"));
                            let m = if kind == OutputKind::Streaming {
                                &mut self.tools.stream_minutes
                            } else {
                                &mut self.tools.record_minutes
                            };
                            ui.add(egui::DragValue::new(m).range(1..=1440).suffix(" 分"));
                            let dl = if kind == OutputKind::Streaming {
                                self.tools.stream_deadline
                            } else {
                                self.tools.record_deadline
                            };
                            match dl {
                                Some(d) => {
                                    let left =
                                        d.saturating_duration_since(Instant::now()).as_secs();
                                    ui.label(format!(
                                        "残り {:02}:{:02}:{:02}",
                                        left / 3600,
                                        left / 60 % 60,
                                        left % 60
                                    ));
                                    if ui.button("停止").clicked() {
                                        self.set_deadline(kind, None);
                                    }
                                }
                                None => {
                                    if ui.button("開始").clicked() {
                                        let mins = *m;
                                        if !self.engine.is_active(kind) {
                                            self.toggle_output(kind);
                                        }
                                        self.set_deadline(
                                            kind,
                                            Some(
                                                Instant::now()
                                                    + Duration::from_secs(mins as u64 * 60),
                                            ),
                                        );
                                    }
                                }
                            }
                        });
                    }
                });
            self.tools.timer_open = open;
        }
        if self.tools.switcher_open {
            let mut open = true;
            let scenes = self.engine.shared.collection.lock().scene_order.clone();
            egui::Window::new("自動シーンスイッチャー")
                .open(&mut open)
                .show(ctx, |ui| {
                    ui.checkbox(&mut self.tools.switcher_enabled, "有効");
                    let mut remove = None;
                    for (i, (t, s)) in self.tools.switches.iter().enumerate() {
                        ui.horizontal(|ui| {
                            ui.label(format!("「{t}」 → {s}"));
                            if super::icons::button(ui, "trash", "").clicked() {
                                remove = Some(i);
                            }
                        });
                    }
                    if let Some(i) = remove {
                        self.tools.switches.remove(i);
                    }
                    ui.horizontal(|ui| {
                        ui.label("ウィンドウタイトル");
                        ui.text_edit_singleline(&mut self.tools.new_title);
                        egui::ComboBox::from_id_salt("sw_scene")
                            .selected_text(&self.tools.new_scene)
                            .show_ui(ui, |ui| {
                                for s in &scenes {
                                    ui.selectable_value(&mut self.tools.new_scene, s.clone(), s);
                                }
                            });
                        if super::icons::button(ui, "plus", "").clicked()
                            && !self.tools.new_title.is_empty()
                            && !self.tools.new_scene.is_empty()
                        {
                            self.tools
                                .switches
                                .push((self.tools.new_title.clone(), self.tools.new_scene.clone()));
                            self.tools.new_title.clear();
                        }
                    });
                    if ui.button("現在のウィンドウのタイトルを入力").clicked() {
                        self.tools.new_title = foreground_title();
                    }
                    let label = self
                        .tools
                        .no_match_scene
                        .clone()
                        .unwrap_or_else(|| "切り替えない".into());
                    egui::ComboBox::from_label("一致しない場合")
                        .selected_text(label)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut self.tools.no_match_scene,
                                None,
                                "切り替えない",
                            );
                            for s in &scenes {
                                ui.selectable_value(
                                    &mut self.tools.no_match_scene,
                                    Some(s.clone()),
                                    s,
                                );
                            }
                        });
                });
            self.tools.switcher_open = open;
        }
        if self.tools.log_open {
            let mut open = true;
            egui::Window::new("ログビューア")
                .open(&mut open)
                .default_size([720.0, 400.0])
                .show(ctx, |ui| {
                    let lines: Vec<String> = LOG
                        .get_or_init(Default::default)
                        .lock()
                        .iter()
                        .cloned()
                        .collect();
                    if ui.button("コピー").clicked() {
                        ui.ctx().copy_text(lines.join("\n"));
                    }
                    egui::ScrollArea::vertical()
                        .stick_to_bottom(true)
                        .show(ui, |ui| {
                            for l in &lines {
                                ui.monospace(l);
                            }
                        });
                });
            self.tools.log_open = open;
        }
    }
}
