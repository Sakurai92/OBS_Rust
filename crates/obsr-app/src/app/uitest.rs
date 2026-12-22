//! Self-driving UI run used by CI (`OBSR_UI_TEST=<dir>`): opens every window
//! of the real program one after another, saves a screenshot of each and
//! exercises recording / replay buffer. Does nothing without the variable.

use super::{App, ADDABLE};
use eframe::egui;
use obsr_win::OutputKind;
use std::io::Write;
use std::path::PathBuf;
use std::time::{Duration, Instant};

type Act = Box<dyn FnMut(&mut App) -> Result<(), String>>;

struct Step {
    name: String,
    act: Act,
    wait: Duration,
    shot: bool,
}

pub struct UiTest {
    dir: PathBuf,
    steps: Vec<Step>,
    at: usize,
    since: Option<Instant>,
    asked: bool,
    img: std::sync::Arc<parking_lot::Mutex<Option<std::sync::Arc<egui::ColorImage>>>>,
    report: std::fs::File,
}

fn step(name: &str, f: impl FnMut(&mut App) -> Result<(), String> + 'static) -> Step {
    Step { name: name.into(), act: Box::new(f), wait: Duration::from_millis(500), shot: true }
}

fn quiet(name: &str, ms: u64, f: impl FnMut(&mut App) -> Result<(), String> + 'static) -> Step {
    Step { name: name.into(), act: Box::new(f), wait: Duration::from_millis(ms), shot: false }
}

impl UiTest {
    pub fn from_env() -> Option<Self> {
        let dir = PathBuf::from(std::env::var_os("OBSR_UI_TEST")?);
        std::fs::create_dir_all(&dir).ok()?;
        let report = std::fs::File::create(dir.join("report.txt")).ok()?;
        #[cfg(feature = "lockcheck")]
        std::thread::spawn(|| loop {
            std::thread::sleep(Duration::from_secs(5));
            for (i, threads) in parking_lot::deadlock::check_deadlock().iter().enumerate() {
                for t in threads {
                    eprintln!("DEADLOCK {i} thread {:?}\n{:?}", t.thread_id(), t.backtrace());
                }
            }
        });
        Some(Self { dir, steps: plan(), at: 0, since: None, asked: false, img: Default::default(), report })
    }
}

impl App {
    fn close_everything(&mut self) {
        self.settings = None;
        self.props = None;
        self.filters_for = None;
        self.about_open = false;
        self.remux.open = false;
        self.missing.open = false;
        self.captions.open = false;
        self.tools.switcher_open = false;
        self.tools.timer_open = false;
        self.tools.log_open = false;
        self.scripts.open = false;
        self.stats.open = false;
        self.ws_dialog = false;
        self.docks.editor_open = false;
        self.edit.audio_open = false;
        self.wizard = None;
        self.update_window = false;
        self.source_select.open = false;
        self.transform_edit = false;
    }

    pub(super) fn uitest_tick(&mut self, ctx: &egui::Context) {
        let Some(mut t) = self.uitest.take() else { return };
        ctx.request_repaint();
        let n = t.at;
        if n >= t.steps.len() {
            let _ = writeln!(t.report, "DONE {n} steps");
            let _ = t.report.flush();
            self.exit_confirmed = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        match t.since {
            None => {
                self.close_everything();
                let r = (t.steps[n].act)(self);
                let _ = match &r {
                    Ok(()) => writeln!(t.report, "ok   {}", t.steps[n].name),
                    Err(e) => writeln!(t.report, "FAIL {}: {e}", t.steps[n].name),
                };
                let _ = t.report.flush();
                t.since = Some(Instant::now());
                t.asked = false;
                *t.img.lock() = None;
            }
            Some(s) if s.elapsed() >= t.steps[n].wait => {
                if !t.steps[n].shot {
                    t.at += 1;
                    t.since = None;
                } else if let Some(img) = t.img.lock().take() {
                    let rgba: Vec<u8> = img.pixels.iter().flat_map(|p| p.to_array()).collect();
                    let file = t.dir.join(format!("{:03}_{}.png", n, t.steps[n].name));
                    match obsr_win::shot::encode(&rgba, img.width() as u32, img.height() as u32, "png", -1) {
                        Ok(b) => {
                            let _ = std::fs::write(file, b);
                        }
                        Err(e) => {
                            let _ = writeln!(t.report, "FAIL shot {}: {e}", t.steps[n].name);
                        }
                    }
                    t.at += 1;
                    t.since = None;
                } else if !t.asked {
                    t.asked = true;
                    let slot = t.img.clone();
                    ctx.request_screenshot(move |i| *slot.lock() = Some(i));
                } else if s.elapsed() > Duration::from_secs(20) {
                    let _ = writeln!(t.report, "FAIL {}: no screenshot", t.steps[n].name);
                    t.at += 1;
                    t.since = None;
                }
            }
            _ => {}
        }
        self.uitest = Some(t);
    }
}

fn plan() -> Vec<Step> {
    let mut v = vec![quiet("startup", 3000, |_| Ok(())), step("main_empty", |_| Ok(()))];
    // every source type and its property page
    for (id, label) in ADDABLE {
        if *id == "scene" || *id == "group" {
            continue;
        }
        v.push(step(&format!("props_{id}"), move |a| {
            a.add_source(id, label);
            Ok(())
        }));
    }
    v.push(step("main_sources", |_| Ok(())));
    v.push(step("source_select", |a| {
        a.open_source_select();
        Ok(())
    }));
    v.push(step("source_select_type", |a| {
        a.open_source_select();
        a.source_select.kind = "color_source_v3".into();
        Ok(())
    }));
    for tab in 0..=8u8 {
        v.push(step(&format!("settings_{tab}"), move |a| {
            a.open_settings();
            a.settings.as_mut().ok_or("no settings")?.tab = tab;
            Ok(())
        }));
    }
    v.push(step("settings_output_advanced", |a| {
        a.open_settings();
        let d = a.settings.as_mut().ok_or("no settings")?;
        d.profile.output_mode = "Advanced".into();
        d.tab = 1;
        Ok(())
    }));
    for s in super::filters_ui::SPECS {
        let (id, label) = (s.id, s.label);
        v.push(step(&format!("filter_{id}"), move |a| {
            let name = a.with_coll(|c| {
                let s = c
                    .sources
                    .iter_mut()
                    .find(|s| s.id == "color_source_v3")
                    .ok_or("no color source")?;
                s.filters.clear();
                s.filters.push(obsr_core::source::Filter {
                    id: id.into(),
                    name: label.into(),
                    enabled: true,
                    settings: Default::default(),
                });
                Ok::<_, String>(s.name.clone())
            })?;
            a.filters_for = Some((name, 0));
            Ok(())
        }));
    }
    v.push(quiet("clear_filters", 100, |a| {
        a.with_coll(|c| c.sources.iter_mut().for_each(|s| s.filters.clear()));
        Ok(())
    }));
    v.push(step("transform", |a| {
        a.transform_edit = true;
        Ok(())
    }));
    v.push(step("about", |a| {
        a.about_open = true;
        Ok(())
    }));
    v.push(step("remux", |a| {
        a.remux.open = true;
        Ok(())
    }));
    v.push(step("captions", |a| {
        a.captions.open = true;
        Ok(())
    }));
    v.push(step("switcher", |a| {
        a.tools.switcher_open = true;
        Ok(())
    }));
    v.push(step("output_timer", |a| {
        a.tools.timer_open = true;
        Ok(())
    }));
    v.push(step("log_viewer", |a| {
        a.tools.log_open = true;
        Ok(())
    }));
    v.push(step("scripts", |a| {
        a.scripts.open = true;
        Ok(())
    }));
    v.push(step("stats", |a| {
        a.stats.open = true;
        Ok(())
    }));
    v.push(step("websocket", |a| {
        a.ws_dialog = true;
        Ok(())
    }));
    v.push(step("custom_docks", |a| {
        a.docks.editor_open = true;
        Ok(())
    }));
    v.push(step("adv_audio", |a| {
        a.edit.audio_open = true;
        Ok(())
    }));
    v.push(step("wizard", |a| {
        a.wizard = Some(super::wizard::Wizard::new((1920, 1080)));
        Ok(())
    }));
    v.push(step("studio_mode", |a| {
        a.set_studio(true);
        Ok(())
    }));
    v.push(quiet("studio_off", 200, |a| {
        a.set_studio(false);
        Ok(())
    }));
    // outputs with the real engine
    v.push(quiet("rec_start", 5000, |a| {
        let dir = std::env::var("OBSR_UI_TEST").map(PathBuf::from).unwrap_or_default().join("rec");
        let _ = std::fs::create_dir_all(&dir);
        a.engine.shared.profile.lock().rec_path = dir.display().to_string();
        a.engine.start_output(OutputKind::Recording)
    }));
    v.push(step("recording", |a| {
        a.engine.is_active(OutputKind::Recording).then_some(()).ok_or_else(|| "録画が止まっています".into())
    }));
    v.push(quiet("rec_stop", 4000, |a| {
        a.engine.stop_output(OutputKind::Recording);
        Ok(())
    }));
    v.push(quiet("replay_start", 4000, |a| a.engine.start_output(OutputKind::ReplayBuffer)));
    v.push(quiet("replay_save", 4000, |a| {
        a.save_replay();
        Ok(())
    }));
    v.push(quiet("replay_stop", 1000, |a| {
        a.engine.stop_output(OutputKind::ReplayBuffer);
        Ok(())
    }));
    v.push(quiet("recorded_files", 100, |_| {
        let dir = std::env::var("OBSR_UI_TEST").map(PathBuf::from).unwrap_or_default().join("rec");
        let l: Vec<String> = std::fs::read_dir(dir)
            .map_err(|e| e.to_string())?
            .flatten()
            .map(|e| format!("{} {}", e.file_name().to_string_lossy(), e.metadata().map(|m| m.len()).unwrap_or(0)))
            .collect();
        if l.len() < 2 { Err(format!("files: {l:?}")) } else { Ok(()) }
    }));
    v.push(step("main_final", |_| Ok(())));
    v
}
