//! File → Remux recordings (OBSRemux): stream copy to MP4.

use super::{icons, App};
use eframe::egui;
use obsr_core::locale::tr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

const EXTS: [&str; 6] = ["mp4", "flv", "mov", "mkv", "ts", "m3u8"];

/// RemuxEntryState
#[derive(Clone, PartialEq)]
enum State {
    Ready,
    InProgress,
    Complete,
    Error(String),
}

struct Row {
    from: PathBuf,
    to: PathBuf,
    state: Arc<Mutex<State>>,
}

#[derive(Default)]
pub struct RemuxState {
    pub open: bool,
    rows: Vec<Row>,
    running: bool,
    stop: Arc<AtomicBool>,
    child: Arc<Mutex<Option<std::process::Child>>>,
    /// targets that exist already
    overwrite: Vec<PathBuf>,
    ask_exit: bool,
    done: Option<bool>,
    nothing: bool,
}

/// The target OBS proposes: .mp4, or ".remuxed" added for MP4 / MOV.
fn target(from: &Path) -> PathBuf {
    let ext = from.extension().unwrap_or_default().to_string_lossy().to_string();
    let l = ext.to_lowercase();
    from.with_extension(if l.contains("mov") || l.contains("mp4") { format!("remuxed.{ext}") } else { "mp4".into() })
}

fn is_video(p: &Path) -> bool {
    p.extension().is_some_and(|e| EXTS.contains(&e.to_string_lossy().to_lowercase().as_str()))
}

/// Dropped files, and the recordings inside dropped folders.
fn videos(p: &Path) -> Vec<PathBuf> {
    if p.is_dir() {
        let mut v: Vec<_> = std::fs::read_dir(p).map(|d| d.flatten().map(|e| e.path()).filter(|p| is_video(p)).collect()).unwrap_or_default();
        v.sort();
        v
    } else if is_video(p) {
        vec![p.to_path_buf()]
    } else {
        Vec::new()
    }
}

fn run(from: &Path, to: &Path, child: &Mutex<Option<std::process::Child>>) -> State {
    let mut c = std::process::Command::new(obsr_win::ffmpeg_in::ffmpeg_path());
    c.args(["-hide_banner", "-loglevel", "error", "-y", "-i"]).arg(from).args(["-map", "0", "-c", "copy", "-movflags", "+faststart"]).arg(to);
    c.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::piped());
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut p = match c.spawn() {
        Ok(p) => p,
        Err(e) => return State::Error(e.to_string()),
    };
    let err = p.stderr.take();
    *child.lock().unwrap() = Some(p);
    let mut text = String::new();
    if let Some(mut e) = err {
        let _ = std::io::Read::read_to_string(&mut e, &mut text);
    }
    let ok = child.lock().unwrap().take().and_then(|mut p| p.wait().ok()).is_some_and(|s| s.success());
    if ok {
        State::Complete
    } else {
        State::Error(text.lines().next().unwrap_or("").to_string())
    }
}

/// A message box; the index of the pressed button.
fn ask(ctx: &egui::Context, title: &str, text: &str, buttons: &[&str]) -> Option<usize> {
    let mut r = None;
    egui::Modal::new(egui::Id::unique(title)).show(ctx, |ui| {
        ui.set_width(440.0);
        ui.strong(title);
        ui.label(super::outputs::plain(text));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
            for (i, b) in buttons.iter().enumerate().rev() {
                if ui.button(*b).clicked() {
                    r = Some(i);
                }
            }
        });
    });
    r
}

impl App {
    fn remux_start(&mut self) {
        let r = &mut self.remux;
        r.running = true;
        r.stop.store(false, Ordering::Relaxed);
        let jobs: Vec<_> = r.rows.iter().filter(|x| *x.state.lock().unwrap() == State::Ready).map(|x| (x.from.clone(), x.to.clone(), x.state.clone())).collect();
        let (stop, child) = (r.stop.clone(), r.child.clone());
        std::thread::spawn(move || {
            for (from, to, st) in jobs {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                *st.lock().unwrap() = State::InProgress;
                let s = run(&from, &to, &child);
                *st.lock().unwrap() = s;
            }
        });
    }

    fn remux_stop(&mut self) {
        self.remux.stop.store(true, Ordering::Relaxed);
        if let Some(c) = self.remux.child.lock().unwrap().as_mut() {
            let _ = c.kill();
        }
    }

    pub(super) fn remux_window(&mut self, ctx: &egui::Context) {
        if !self.remux.open {
            return;
        }
        let states: Vec<State> = self.remux.rows.iter().map(|r| r.state.lock().unwrap().clone()).collect();
        if self.remux.running {
            let stopped = self.remux.stop.load(Ordering::Relaxed);
            let busy = states.iter().any(|s| *s == State::InProgress || !stopped && *s == State::Ready);
            if !busy {
                self.remux.running = false;
                self.remux.done = Some(states.iter().all(|s| !matches!(s, State::Error(_))));
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }
        let running = self.remux.running;
        // files dropped on the window
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        if !running && !dropped.is_empty() {
            let v: Vec<PathBuf> = dropped.iter().flat_map(|p| videos(p)).collect();
            self.remux.nothing = v.is_empty();
            self.remux_add(v);
        }
        let mut open = true;
        let mut start = false;
        egui::Window::new(tr("RemuxRecordings")).open(&mut open).collapsible(false).default_size([760.0, 360.0]).show(ctx, |ui| {
            ui.label(super::outputs::plain(tr("Remux.HelpText")));
            egui::Panel::bottom("remux_buttons").show_separator_line(false).show(ui, |ui| {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let r = &mut self.remux;
                    let ready = states.contains(&State::Ready);
                    if running {
                        if ui.button(tr("Remux.Stop")).clicked() {
                            r.ask_exit = true;
                        }
                    } else if ui.add_enabled(ready, egui::Button::new(tr("Remux.Remux"))).clicked() {
                        start = true;
                    }
                    if ui.add_enabled(!running && states.contains(&State::Complete), egui::Button::new(tr("Remux.ClearFinished"))).clicked() {
                        r.rows.retain(|x| *x.state.lock().unwrap() != State::Complete);
                    }
                    if ui.add_enabled(!running && !states.is_empty(), egui::Button::new(tr("Remux.ClearAll"))).clicked() {
                        r.rows.clear();
                    }
                });
            });
            egui::CentralPanel::default().show(ui, |ui| {
                egui::ScrollArea::both().auto_shrink(false).show(ui, |ui| {
                    egui::Grid::new("remux").striped(true).num_columns(3).show(ui, |ui| {
                        ui.label("");
                        ui.strong(tr("Remux.SourceFile"));
                        ui.strong(tr("Remux.TargetFile"));
                        ui.end_row();
                        let mut remove = None;
                        for (i, r) in self.remux.rows.iter_mut().enumerate() {
                            let (icon, tip) = match states.get(i) {
                                Some(State::InProgress) => ("media_play", String::new()),
                                Some(State::Complete) => ("save", String::new()),
                                Some(State::Error(e)) => ("alert", e.clone()),
                                _ => ("help", String::new()),
                            };
                            ui.add(icons::image(ui.ctx(), icon, 16.0)).on_hover_text(tip);
                            ui.horizontal(|ui| {
                                if !running && icons::button(ui, "entry-clear", tr("Clear")).clicked() {
                                    remove = Some(i);
                                }
                                ui.label(r.from.display().to_string());
                            });
                            ui.horizontal(|ui| {
                                ui.label(r.to.display().to_string());
                                if !running && ui.small_button("...").clicked() {
                                    let d = rfd::FileDialog::new().set_title(tr("Remux.SelectTarget")).add_filter("MP4", &["mp4"]);
                                    let d = d.set_directory(r.to.parent().unwrap_or(Path::new("")));
                                    if let Some(f) = d.set_file_name(r.to.file_name().unwrap_or_default().to_string_lossy()).save_file() {
                                        r.to = f;
                                    }
                                }
                            });
                            ui.end_row();
                        }
                        if let Some(i) = remove {
                            self.remux.rows.remove(i);
                        }
                        // the empty row at the end adds a recording
                        ui.label("");
                        if ui.add_enabled(!running, egui::Button::new("...")).clicked() {
                            let dir = self.engine.shared.profile.lock().rec_path.clone();
                            let d = rfd::FileDialog::new().set_title(tr("Remux.SelectRecording")).set_directory(dir);
                            if let Some(f) = d.add_filter(tr("Remux.OBSRecording"), &EXTS).pick_files() {
                                self.remux_add(f);
                            }
                        }
                        ui.end_row();
                    });
                });
            });
        });
        if start {
            self.remux.overwrite = self.remux.rows.iter().filter(|r| *r.state.lock().unwrap() == State::Ready && r.to.exists()).map(|r| r.to.clone()).collect();
            if self.remux.overwrite.is_empty() {
                self.remux_start();
            }
        }
        if !self.remux.overwrite.is_empty() {
            let l: Vec<String> = self.remux.overwrite.iter().map(|p| p.display().to_string()).collect();
            let t = format!("{}\n\n{}", tr("Remux.FileExists"), l.join("\n"));
            if let Some(i) = ask(ctx, tr("Remux.FileExistsTitle"), &t, &[tr("Yes"), tr("No")]) {
                self.remux.overwrite.clear();
                if i == 0 {
                    self.remux_start();
                }
            }
        }
        if !open {
            if running {
                self.remux.ask_exit = true;
            } else {
                self.remux.open = false;
                self.remux.rows.clear();
            }
        }
        if self.remux.ask_exit {
            match ask(ctx, tr("Remux.ExitUnfinishedTitle"), tr("Remux.ExitUnfinished"), &[tr("Yes"), tr("No")]) {
                Some(0) => {
                    self.remux_stop();
                    self.remux.ask_exit = false;
                }
                Some(_) => self.remux.ask_exit = false,
                None => {}
            }
        }
        if let Some(ok) = self.remux.done {
            let t = tr(if ok { "Remux.Finished" } else { "Remux.FinishedError" });
            if ask(ctx, tr("Remux.FinishedTitle"), t, &[tr("OK")]).is_some() {
                self.remux.done = None;
            }
        }
        if self.remux.nothing && ask(ctx, tr("Remux.NoFilesAddedTitle"), tr("Remux.NoFilesAdded"), &[tr("OK")]).is_some() {
            self.remux.nothing = false;
        }
    }

    fn remux_add(&mut self, files: Vec<PathBuf>) {
        for from in files {
            if self.remux.rows.iter().all(|r| r.from != from) {
                self.remux.rows.push(Row { to: target(&from), from, state: Arc::new(Mutex::new(State::Ready)) });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_and_folders() {
        assert_eq!(target(Path::new("a/b.mkv")), PathBuf::from("a/b.mp4"));
        assert_eq!(target(Path::new("a/b.mp4")), PathBuf::from("a/b.remuxed.mp4"));
        let d = std::env::temp_dir().join(format!("obsr_remux_{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        for f in ["x.MKV", "y.txt", "z.flv"] {
            std::fs::write(d.join(f), "").unwrap();
        }
        assert_eq!(videos(&d).len(), 2);
        std::fs::remove_dir_all(&d).unwrap();
    }
}
