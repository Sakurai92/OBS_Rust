//! ファイル → 録画の再多重化 (OBSRemux): rewraps recordings (mkv, flv, ts,
//! mov ...) into mp4 without re-encoding (ffmpeg -c copy, like OBS'
//! media-remux.c), one file after another on a worker thread.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use eframe::egui::{self, RichText};

use super::{dialog, App};
use crate::locale::tr;

#[derive(Clone, PartialEq)]
enum State {
    Ready,
    Running,
    Done,
    Failed(String),
}

#[derive(Clone)]
struct Job {
    input: PathBuf,
    output: PathBuf,
    state: State,
}

#[derive(Default)]
pub(super) struct Remux {
    pub open: bool,
    jobs: Arc<Mutex<Vec<Job>>>,
    running: Arc<std::sync::atomic::AtomicBool>,
}

fn target_for(p: &std::path::Path) -> PathBuf {
    let mut out = p.with_extension("mp4");
    if out == p {
        out = p.with_file_name(format!(
            "{} (remux).mp4",
            p.file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default()
        ));
    }
    out
}

impl Remux {
    fn add(&self, p: PathBuf) {
        let mut j = self.jobs.lock().unwrap();
        if p.is_dir() {
            if let Ok(rd) = std::fs::read_dir(&p) {
                for e in rd.flatten() {
                    let f = e.path();
                    let ext = f
                        .extension()
                        .map(|x| x.to_string_lossy().to_lowercase())
                        .unwrap_or_default();
                    if ["mkv", "flv", "ts", "mov", "m3u8", "mp4", "fragmented"]
                        .contains(&ext.as_str())
                    {
                        j.push(Job {
                            output: target_for(&f),
                            input: f,
                            state: State::Ready,
                        });
                    }
                }
            }
        } else if !j.iter().any(|x| x.input == p) {
            j.push(Job {
                output: target_for(&p),
                input: p,
                state: State::Ready,
            });
        }
    }

    fn start(&self) {
        if self.running.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        let jobs = self.jobs.clone();
        let running = self.running.clone();
        std::thread::spawn(move || {
            loop {
                let next = {
                    let mut j = jobs.lock().unwrap();
                    let i = j.iter().position(|x| x.state == State::Ready);
                    if let Some(i) = i {
                        j[i].state = State::Running;
                        Some((i, j[i].input.clone(), j[i].output.clone()))
                    } else {
                        None
                    }
                };
                let Some((i, input, output)) = next else {
                    break;
                };
                let mut cmd = std::process::Command::new(obsr_win::ffmpeg_out::find_ffmpeg());
                cmd.args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
                    .arg(&input)
                    .args(["-map", "0", "-c", "copy", "-movflags", "+faststart"])
                    .arg(&output)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::piped());
                #[cfg(windows)]
                {
                    use std::os::windows::process::CommandExt;
                    cmd.creation_flags(0x0800_0000);
                }
                let st = match cmd.output() {
                    Ok(o) if o.status.success() => State::Done,
                    Ok(o) => State::Failed(
                        String::from_utf8_lossy(&o.stderr)
                            .lines()
                            .last()
                            .unwrap_or("")
                            .to_string(),
                    ),
                    Err(e) => State::Failed(e.to_string()),
                };
                if let Some(j) = jobs.lock().unwrap().get_mut(i) {
                    j.state = st;
                }
            }
            running.store(false, std::sync::atomic::Ordering::SeqCst);
        });
    }
}

impl App {
    pub(super) fn remux_dialog(&mut self, ctx: &egui::Context) {
        if !self.remux.open {
            return;
        }
        let mut opened = std::mem::take(&mut self.opened_dialogs);
        let rx = &self.remux;
        let running = rx.running.load(std::sync::atomic::Ordering::SeqCst);
        let mut add_file = false;
        let mut go = false;
        let (closed, _, _) = dialog(
            ctx,
            "remux",
            tr("Basic.MainMenu.File.Remux").trim_end_matches('.'),
            [820.0, 420.0],
            &mut opened,
            false,
            |ui| {
                let dropped: Vec<PathBuf> = ui.ctx().input(|i| {
                    i.raw
                        .dropped_files
                        .iter()
                        .map(|f| f.path().to_path_buf())
                        .filter(|p| !p.as_os_str().is_empty())
                        .collect()
                });
                for p in dropped {
                    rx.add(p);
                }
                ui.label(RichText::new(tr("Remux.HelpText")).color(crate::theme::TEXT_MUTED()));
                ui.add_space(6.0);
                egui::Grid::new("remux-grid")
                    .num_columns(3)
                    .striped(true)
                    .spacing([12.0, 6.0])
                    .show(ui, |ui| {
                        ui.strong(tr("Remux.SourceFile"));
                        ui.strong(tr("Remux.TargetFile"));
                        ui.strong("");
                        ui.end_row();
                        let mut jobs = rx.jobs.lock().unwrap();
                        for j in jobs.iter_mut() {
                            ui.label(j.input.to_string_lossy());
                            let mut out = j.output.to_string_lossy().into_owned();
                            if ui
                                .add_enabled(
                                    j.state == State::Ready,
                                    egui::TextEdit::singleline(&mut out).desired_width(300.0),
                                )
                                .changed()
                            {
                                j.output = PathBuf::from(out);
                            }
                            match &j.state {
                                State::Ready => ui.label(""),
                                State::Running => ui.spinner(),
                                State::Done => {
                                    ui.label(RichText::new("✔").color(crate::theme::GREEN2))
                                }
                                State::Failed(e) => ui
                                    .label(RichText::new("✖").color(crate::theme::RED2))
                                    .on_hover_text(e),
                            };
                            ui.end_row();
                        }
                        if ui.button(tr("Remux.SelectRecording")).clicked() {
                            add_file = true;
                        }
                        ui.end_row();
                    });
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(!running, egui::Button::new(tr("Remux.ClearFinished")))
                        .clicked()
                    {
                        rx.jobs
                            .lock()
                            .unwrap()
                            .retain(|j| !matches!(j.state, State::Done));
                    }
                    if ui
                        .add_enabled(!running, egui::Button::new(tr("Remux.ClearAll")))
                        .clicked()
                    {
                        rx.jobs.lock().unwrap().clear();
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let has = rx
                            .jobs
                            .lock()
                            .unwrap()
                            .iter()
                            .any(|j| j.state == State::Ready);
                        if ui
                            .add_enabled(has && !running, egui::Button::new(tr("Remux.Remux")))
                            .clicked()
                        {
                            go = true;
                        }
                        if running {
                            ui.spinner();
                        }
                    });
                });
            },
        );
        self.opened_dialogs = opened;
        if add_file {
            let mut d = rfd::FileDialog::new().add_filter(
                tr("Remux.OBSRecording"),
                &["mkv", "flv", "ts", "mov", "mp4", "m3u8"],
            );
            let rec = self.engine.shared.profile.lock().rec_path.clone();
            if !rec.is_empty() {
                d = d.set_directory(rec);
            }
            if let Some(files) = d.pick_files() {
                for f in files {
                    self.remux.add(f);
                }
            }
        }
        if go {
            self.remux.start();
        }
        if closed {
            // like OBS: a running remux keeps going in the background
            self.remux.open = false;
        }
    }
}
