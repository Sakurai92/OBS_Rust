//! Starting, stopping and watching the outputs, with OBS' questions and
//! error messages (OBSBasic_Streaming / _Recording / _ReplayBuffer,
//! UIValidation) and the status bar (OBSBasicStatusBar).

use super::{icons, now_ns, App};
use eframe::egui;
use obsr_core::locale::{tr, trf};
use obsr_core::{SourceKind, StopCode};
use obsr_win::engine::OutputKind;
use std::time::{Duration, Instant};

/// What a message box button does.
#[derive(Clone, Debug)]
pub enum Act {
    None,
    /// go on with the start checks of an output from this step
    Start(OutputKind, u8),
    Stop(OutputKind),
    Exit,
    Settings(u8),
    /// start without Enhanced Broadcasting
    StartSingle,
    /// start and accept the service's warning
    StartWarned,
    RemoveItems,
    RemoveScene(String),
}

/// OBSMessageBox
pub struct MsgBox {
    title: String,
    text: String,
    buttons: Vec<(String, Act)>,
}

/// Locale text as plain text (it may hold rich text and escapes).
pub fn plain(s: &str) -> String {
    let s = s.replace("\\n", "\n").replace("\\\"", "\"").replace("<br>", "\n");
    let mut out = String::new();
    let mut tag = false;
    for c in s.chars() {
        match c {
            '<' => tag = true,
            '>' if tag => tag = false,
            _ if !tag => out.push(c),
            _ => {}
        }
    }
    out.replace("&amp;", "&").replace("&lt;", "<").replace("&gt;", ">")
}

#[derive(Default)]
pub struct StatusBar {
    sample: Option<(Instant, u64)>,
    cpu: f64,
    /// (time, bytes) of the last bandwidth update, kbps
    net: Option<(Instant, u64)>,
    kbps: f64,
    congestion: Vec<f32>,
    last_congestion: f32,
    icon: Option<&'static str>,
    /// skipped/total frames when the first output started, last skipped
    frames: Option<(u64, u64, u64)>,
    blink: bool,
}

const MIN_DISK: u64 = 50 * 1024 * 1024;

impl App {
    /// OBSMessageBox::information / warning / critical. In the tray it
    /// becomes a notification.
    pub(super) fn info(&mut self, title: impl AsRef<str>, text: impl AsRef<str>) {
        let (title, text) = (plain(title.as_ref()), plain(text.as_ref()));
        if self.hidden_to_tray {
            self.tray_notify(&text);
        } else {
            self.boxes.push_back(MsgBox { title, text, buttons: vec![(tr("OK").into(), Act::None)] });
        }
    }

    pub(super) fn ask(&mut self, title: &str, text: &str, buttons: Vec<(&str, Act)>) {
        self.boxes.push_back(MsgBox {
            title: plain(title),
            text: plain(text),
            buttons: buttons.into_iter().map(|(t, a)| (t.to_string(), a)).collect(),
        });
    }

    pub(super) fn message_boxes(&mut self, ctx: &egui::Context) {
        let Some(b) = self.boxes.front() else { return };
        let mut pick = None;
        egui::Modal::new(egui::Id::unique("msgbox")).show(ctx, |ui| {
            ui.set_width(430.0);
            ui.heading(&b.title);
            ui.add_space(6.0);
            egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| ui.label(&b.text));
            ui.add_space(8.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                for (i, (t, _)) in b.buttons.iter().enumerate().rev() {
                    if ui.button(t).clicked() {
                        pick = Some(i);
                    }
                }
            });
            ui.input(|i| {
                if i.key_pressed(egui::Key::Escape) {
                    pick = Some(b.buttons.len() - 1);
                }
            });
        });
        let Some(i) = pick else { return };
        let act = self.boxes.pop_front().map(|b| b.buttons[i].1.clone());
        match act {
            Some(Act::Start(k, step)) => self.start_checked(k, step),
            Some(Act::Stop(k)) => self.toggle_output(k),
            Some(Act::Exit) => {
                self.exit_confirmed = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Some(Act::Settings(t)) => {
                self.open_settings();
                if let Some(s) = &mut self.settings {
                    s.tab = t;
                }
            }
            Some(Act::RemoveItems) => self.remove_items_now(),
            Some(Act::RemoveScene(n)) => self.remove_scene_now(&n),
            Some(Act::StartSingle) => {
                obsr_win::multitrack::SKIP_ONCE.store(true, std::sync::atomic::Ordering::Relaxed);
                self.toggle_output(OutputKind::Streaming);
            }
            Some(Act::StartWarned) => {
                obsr_win::multitrack::ACCEPT_WARNING.store(true, std::sync::atomic::Ordering::Relaxed);
                self.toggle_output(OutputKind::Streaming);
            }
            _ => {}
        }
    }

    /// Streaming counts as running while it waits to reconnect.
    pub(super) fn streaming(&self) -> bool {
        self.engine.is_active(OutputKind::Streaming) || self.engine.shared.stats.lock().reconnect.is_some()
    }

    pub(super) fn output_running(&self, k: OutputKind) -> bool {
        if k == OutputKind::Streaming { self.streaming() } else { self.engine.is_active(k) }
    }

    /// Start/stop buttons and the tray (StreamActionTriggered,
    /// RecordActionTriggered, ReplayBufferActionTriggered).
    pub(super) fn request_toggle(&mut self, kind: OutputKind) {
        if !self.output_running(kind) {
            return self.start_checked(kind, 0);
        }
        let g = &self.general;
        let q = match kind {
            OutputKind::Streaming if g.warn_before_stop_stream => Some(("ConfirmStop.Title", "ConfirmStop.Text")),
            OutputKind::Recording if g.warn_before_stop_record => {
                Some(("ConfirmStopRecord.Title", "ConfirmStopRecord.Text"))
            }
            _ => None,
        };
        match q {
            Some((t, x)) if !self.hidden_to_tray => {
                self.ask(tr(t), tr(x), vec![(tr("Yes"), Act::Stop(kind)), (tr("No"), Act::None)])
            }
            _ => self.toggle_output(kind),
        }
    }

    fn has_video_source(&self) -> bool {
        let c = self.engine.shared.collection.lock();
        c.sources.iter().any(|s| s.kind == SourceKind::Input && !s.id.starts_with("wasapi_"))
    }

    /// The questions before an output starts; `step` is where to go on.
    fn start_checked(&mut self, kind: OutputKind, step: u8) {
        let shown = !self.hidden_to_tray;
        if step < 1 && shown && !self.has_video_source() {
            let text = format!("{}\n\n{}", tr("NoSources.Text"), tr("NoSources.Text.AddSource"));
            return self.ask(
                tr("NoSources.Title"),
                &text,
                vec![(tr("Yes"), Act::Start(kind, 1)), (tr("No"), Act::None)],
            );
        }
        let p = self.engine.shared.profile.lock().clone();
        if kind == OutputKind::Streaming {
            if step < 2 {
                if self.youtube_intercept_start() {
                    return;
                }
                let custom = p.stream_service_type != "rtmp_common";
                let (no_url, no_key) = (p.stream_server.is_empty(), p.stream_key.is_empty());
                if no_url || (!custom && no_key) {
                    let k = match (custom, no_url, no_key) {
                        (false, true, true) => "Basic.Settings.Stream.MissingUrlAndApiKey",
                        (false, false, true) => "Basic.Settings.Stream.MissingStreamKey",
                        _ => "Basic.Settings.Stream.MissingUrl",
                    };
                    return self.ask(
                        tr("Basic.Settings.Stream.MissingSettingAlert"),
                        tr(k),
                        vec![
                            (tr("Basic.Settings.Stream.StreamSettingsWarning"), Act::Settings(super::TAB_STREAM)),
                            (tr("Cancel"), Act::None),
                        ],
                    );
                }
            }
            if step < 3 && shown {
                let q = if p.stream_key.contains("?bandwidthtest=true") {
                    Some(("ConfirmBWTest.Title", "ConfirmBWTest.Text"))
                } else if self.general.warn_before_start_stream {
                    Some(("ConfirmStart.Title", "ConfirmStart.Text"))
                } else {
                    None
                };
                if let Some((t, x)) = q {
                    return self.ask(tr(t), tr(x), vec![(tr("Yes"), Act::Start(kind, 3)), (tr("No"), Act::None)]);
                }
            }
        } else {
            let to_url = kind == OutputKind::Recording && p.output_mode == "Advanced" && p.ff.enabled && !p.ff.to_file;
            if !to_url {
                let dir = self.rec_dir();
                if !dir.exists() {
                    return self.info(tr("Output.BadPath.Title"), tr("Output.BadPath.Text"));
                }
                if obsr_win::engine::disk_free_bytes(&dir).is_some_and(|b| b < MIN_DISK) {
                    return self.info(tr("Output.RecordNoSpace.Title"), tr("Output.RecordNoSpace.Msg"));
                }
            }
        }
        self.toggle_output(kind);
        if kind == OutputKind::ReplayBuffer && self.engine.is_active(kind) {
            self.replay_pause_warning();
        }
    }

    pub(super) fn rec_dir(&self) -> std::path::PathBuf {
        let p = self.engine.shared.profile.lock();
        if p.rec_path.is_empty() {
            obsr_win::engine::default_video_dir()
        } else {
            p.rec_path.clone().into()
        }
    }

    /// Replays cannot be saved while the recording is paused.
    pub(super) fn replay_pause_warning(&mut self) {
        let paused = self.engine.shared.stats.lock().recording_paused;
        if paused && self.engine.is_active(OutputKind::ReplayBuffer) {
            self.info(tr("Output.ReplayBuffer.PauseWarning.Title"), tr("Output.ReplayBuffer.PauseWarning.Text"));
        }
    }

    pub(super) fn toggle_output(&mut self, kind: OutputKind) {
        let was = self.output_running(kind);
        self.toggle_output_raw(kind);
        // RecordWhenStreaming / ReplayBufferWhileStreaming and their "keep" options
        if kind != OutputKind::Streaming {
            return;
        }
        let now = self.output_running(kind);
        let (rec, replay) = (OutputKind::Recording, OutputKind::ReplayBuffer);
        let g = (self.general.record_when_streaming, self.general.replay_when_streaming);
        if !was && now {
            if g.0 && !self.engine.is_active(rec) {
                self.toggle_output_raw(rec);
            }
            if g.1 && !self.engine.is_active(replay) {
                self.toggle_output_raw(replay);
            }
        } else if was && !now {
            self.after_stream();
        }
    }

    fn after_stream(&mut self) {
        let g = &self.general;
        let rec = g.record_when_streaming && !g.keep_recording_when_stream_stops;
        let replay = g.replay_when_streaming && !g.keep_replay_when_stream_stops;
        for (on, k) in [(rec, OutputKind::Recording), (replay, OutputKind::ReplayBuffer)] {
            if on && self.engine.is_active(k) {
                self.toggle_output_raw(k);
            }
        }
    }

    fn toggle_output_raw(&mut self, kind: OutputKind) {
        if self.output_running(kind) {
            if kind == OutputKind::Streaming {
                self.engine.shared.stats.lock().reconnect = None;
                self.message = None;
            }
            let p = self.engine.stop_output(kind);
            if let (OutputKind::Recording, Some(p)) = (kind, p) {
                self.msg(trf("Basic.StatusBar.RecordingSavedTo", &[&p.display().to_string()]));
                self.last_rec_path = Some(p);
            }
        } else if let Err(e) = self.engine.start_output(kind) {
            // Enhanced Broadcasting: continue without it, or despite a warning
            if let Some(w) = e.strip_prefix("\u{1}warning:") {
                let text = format!("{w}{}", tr("FailedToStartStream.WarningRetry"));
                return self.ask(
                    tr("Output.StartStreamFailed"),
                    &text,
                    vec![(tr("Yes"), Act::StartWarned), (tr("No"), Act::None)],
                );
            }
            if let Some(w) = e.strip_prefix("\u{1}multitrack:") {
                let name = tr("Basic.Settings.Stream.MultitrackVideoLabel");
                let text = format!("{w}{}", trf("FailedToStartStream.WarningRetryNonMultitrackVideo", &[&name]));
                return self.ask(
                    tr("Output.StartStreamFailed"),
                    &text,
                    vec![(tr("Yes"), Act::StartSingle), (tr("No"), Act::None)],
                );
            }
            let title = match kind {
                OutputKind::Streaming => "Output.StartStreamFailed",
                OutputKind::Recording => "Output.StartRecordingFailed",
                OutputKind::ReplayBuffer => "Output.StartReplayFailed",
            };
            let text = if e.is_empty() { tr("Output.StartFailedGeneric").to_string() } else { e };
            self.info(tr(title), text);
        }
    }

    /// Errors reported by the engine (StreamingStop, RecordingStop,
    /// ReplayBufferStop), disk space and the stream reconnect.
    pub(super) fn outputs_tick(&mut self) {
        if let Some(e) = obsr_win::engine::GFX_ERROR.lock().take() {
            self.info("OBS", format!("グラフィックスを初期化できません: {e}"));
        }
        let list = std::mem::take(&mut *self.engine.shared.stopped.lock());
        for (kind, code, err) in list {
            let with = |k: &'static str| if err.is_empty() { tr(k).to_string() } else { format!("{}\n\n{err}", tr(k)) };
            if kind == OutputKind::Streaming {
                self.message = None;
                if code == StopCode::EncodeError {
                    let t = if err.is_empty() {
                        tr("Output.StreamEncodeError.Msg").to_string()
                    } else {
                        trf("Output.StreamEncodeError.Msg.LastError", &[&err])
                    };
                    self.info(tr("Output.StreamEncodeError.Title"), t);
                } else {
                    let t = match code {
                        StopCode::BadPath => tr("Output.ConnectFail.BadPath").to_string(),
                        StopCode::InvalidStream => tr("Output.ConnectFail.InvalidStream").to_string(),
                        StopCode::ConnectFailed => with("Output.ConnectFail.ConnectFailed"),
                        StopCode::Disconnected => with("Output.ConnectFail.Disconnected"),
                        _ => with("Output.ConnectFail.Error"),
                    };
                    self.info(tr("Output.ConnectFail.Title"), t);
                }
                self.after_stream();
                continue;
            }
            let (t, x) = match code {
                StopCode::Unsupported => ("Output.RecordFail.Title", tr("Output.RecordFail.Unsupported").to_string()),
                StopCode::NoSpace => ("Output.RecordNoSpace.Title", tr("Output.RecordNoSpace.Msg").to_string()),
                StopCode::EncodeError if kind == OutputKind::Recording => (
                    "Output.RecordError.Title",
                    if err.is_empty() {
                        tr("Output.RecordError.EncodeErrorMsg").to_string()
                    } else {
                        trf("Output.RecordError.EncodeErrorMsg.LastError", &[&err])
                    },
                ),
                _ => ("Output.RecordError.Title", with("Output.RecordError.Msg")),
            };
            self.info(tr(t), x);
        }
        let msgs = std::mem::take(&mut *self.engine.shared.status_msgs.lock());
        for (key, arg) in msgs {
            self.msg(trf(key, &[&arg]));
        }
        // CheckDiskSpaceRemaining, once a second
        let writing = [OutputKind::Recording, OutputKind::ReplayBuffer].map(|k| self.engine.is_active(k));
        if writing.contains(&true) && self.disk_check.elapsed() > Duration::from_secs(1) {
            self.disk_check = Instant::now();
            if obsr_win::engine::disk_free_bytes(&self.rec_dir()).is_some_and(|b| b < MIN_DISK) {
                for (on, k) in [(writing[0], OutputKind::Recording), (writing[1], OutputKind::ReplayBuffer)] {
                    if on {
                        self.toggle_output_raw(k);
                    }
                }
                self.info(tr("Output.RecordNoSpace.Title"), tr("Output.RecordNoSpace.Msg"));
            }
        }
        self.reconnect_tick();
    }

    /// Stream reconnect (RetryDelay, growing 1.5x each time, MaxRetries).
    fn reconnect_tick(&mut self) {
        {
            use std::sync::atomic::Ordering::Relaxed;
            let p = self.engine.shared.profile.lock();
            *obsr_core::rtmp::NETWORK.lock() =
                (p.bind_ip.parse().ok(), p.low_latency, obsr_core::rtmp::ip_family_code(&p.ip_family));
            obsr_core::rtmp::NEW_SOCKET_LOOP.store(p.new_socket_loop, Relaxed);
            obsr_core::rtmp::dbr::ENABLED.store(p.dynamic_bitrate, Relaxed);
        }
        let Some((attempt, at)) = self.engine.shared.stats.lock().reconnect else {
            self.reconnect_seen = 0;
            return;
        };
        if self.reconnect_seen == 0 && attempt > 0 {
            self.tray_notify(tr("Basic.SystemTray.Message.Reconnecting"));
        }
        self.reconnect_seen = attempt;
        if self.engine.is_active(OutputKind::Streaming) {
            if self.engine.output_connected(OutputKind::Streaming) {
                self.engine.shared.stats.lock().reconnect = None;
                self.msg(tr("Basic.StatusBar.ReconnectSuccessful"));
                self.tray_notify(tr("Basic.StatusBar.ReconnectSuccessful"));
            } else {
                self.msg(trf("Basic.StatusBar.AttemptingReconnect", &[&attempt.to_string()]));
            }
            return;
        }
        let now = now_ns();
        if now < at {
            let left = (at - now).div_ceil(1_000_000_000);
            self.msg(trf("Basic.StatusBar.Reconnecting", &[&attempt.to_string(), &left.to_string()]));
            return;
        }
        let since = self.engine.shared.stats.lock().stream_began;
        if let Err(e) = self.engine.start_output(OutputKind::Streaming) {
            self.engine.stream_failed(StopCode::ConnectFailed, e);
        } else if since.is_some() {
            self.engine.shared.stats.lock().streaming_since = since;
        }
    }

    pub(super) fn tray_notify(&self, text: &str) {
        if let Some(t) = &self.tray {
            t.notify(text);
        }
    }

    /// OBSBasicStatusBar
    pub(super) fn status_bar(&mut self, ui: &mut egui::Ui) {
        use OutputKind::{Recording, Streaming};
        let st = self.engine.shared.stats.lock().clone();
        let time = |since: Option<u64>| {
            let s = since.map(|s| now_ns().saturating_sub(s) / 1_000_000_000).unwrap_or(0);
            format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
        };
        let (rec, streaming) = (self.engine.is_active(Recording), self.streaming());
        let waiting = st.reconnect.is_some();
        let (bytes, dropped, total) = self.engine.output_stats(Streaming).unwrap_or((0, 0, 0));
        let now = Instant::now();
        let cpu_t = obsr_win::engine::process_cpu_time();
        let tick = match self.status.sample {
            Some((t, _)) => now.duration_since(t).as_secs_f64() >= 1.0,
            None => true,
        };
        if tick {
            if let Some((t, c)) = self.status.sample {
                let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1) as f64;
                let dt = now.duration_since(t).as_secs_f64();
                self.status.cpu = cpu_t.saturating_sub(c) as f64 / 1e7 / dt / cores * 100.0;
            }
            self.status.sample = Some((now, cpu_t));
            self.status.blink ^= true;
            self.status_second(streaming, waiting, bytes, total, &st);
        }
        let msg = self.message.as_ref().filter(|m| m.1.elapsed() < Duration::from_secs(10)).map(|m| m.0.clone());
        let (delay_on, delay_sec, target) = {
            let p = self.engine.shared.profile.lock();
            (p.delay_enable && p.delay_sec > 0, p.delay_sec, p.fps_num as f64 / p.fps_den.max(1) as f64)
        };
        let s = &self.status;
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let icon = |ui: &mut egui::Ui, n: &str| {
                ui.add(icons::image(ui.ctx(), n, 16.0));
            };
            ui.label(format!("{:.2} / {target:.2} FPS", st.fps));
            ui.separator();
            ui.label(format!("CPU: {:.1}%", s.cpu));
            ui.separator();
            let paused = if st.recording_paused { " (PAUSED)" } else { "" };
            ui.add_enabled(rec, egui::Label::new(format!("{}{paused}", time(st.recording_since))));
            icon(ui, match (rec, st.recording_paused, s.blink) {
                (false, ..) => "recording-inactive",
                (_, false, _) => "recording-active",
                (_, _, true) => "recording-pause",
                _ => "recording-pause-inactive",
            });
            ui.separator();
            ui.add_enabled(streaming, egui::Label::new(time(if streaming { st.streaming_since.or(st.stream_began) } else { None })));
            icon(ui, if streaming { "streaming-active" } else { "streaming-inactive" });
            ui.separator();
            if streaming {
                ui.label(format!("{:.0} kbps", s.kbps));
            }
            icon(ui, match (streaming, waiting) {
                (false, _) => "network-inactive",
                (_, true) => "network-disconnected",
                _ => s.icon.unwrap_or("network-excellent"),
            });
            if streaming {
                ui.separator();
                let pct = if total > 0 { dropped as f64 * 100.0 / total as f64 } else { 0.0 };
                ui.label(trf("DroppedFrames", &[&dropped.to_string(), &format!("{pct:.1}")]));
            }
            if streaming && delay_on {
                ui.separator();
                let run = st.streaming_since.map(|x| now_ns().saturating_sub(x) / 1_000_000_000).unwrap_or(0);
                let left = (delay_sec as u64).saturating_sub(run);
                ui.label(if left > 0 {
                    trf("Basic.StatusBar.DelayStartingIn", &[&left.to_string()])
                } else {
                    trf("Basic.StatusBar.Delay", &[&delay_sec.to_string()])
                });
            }
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                if let Some(m) = msg {
                    ui.add(egui::Label::new(m).truncate());
                }
            });
        });
    }

    /// The parts of the status bar that change once a second.
    fn status_second(&mut self, streaming: bool, waiting: bool, bytes: u64, total: u64, st: &obsr_win::engine::EngineStats) {
        let now = Instant::now();
        let s = &mut self.status;
        if !streaming {
            (s.net, s.kbps, s.icon, s.last_congestion) = (None, 0.0, None, 0.0);
            s.congestion.clear();
        } else {
            // bitrate every 2 s, congestion colour every 4 s
            match s.net {
                Some((t, b)) if now.duration_since(t).as_secs_f64() >= 1.9 => {
                    s.kbps = bytes.saturating_sub(b) as f64 * 8.0 / 1000.0 / now.duration_since(t).as_secs_f64();
                    s.net = Some((now, bytes));
                }
                None => s.net = Some((now, bytes)),
                _ => {}
            }
            if waiting {
                s.congestion.clear();
                s.icon = None;
            } else if total > 0 {
                let c = self.engine.output_congestion();
                let avg = ((c + s.last_congestion) * 0.5).max(c).min(1.0);
                s.last_congestion = c;
                let first = s.icon.is_none();
                let mut over = avg;
                let full = s.congestion.len() >= 4;
                if full {
                    over = s.congestion.iter().sum::<f32>() / s.congestion.len() as f32;
                    s.congestion.clear();
                } else {
                    s.congestion.push(avg);
                }
                if first || full {
                    s.icon = Some(match over {
                        x if x <= 0.0001 => "network-excellent",
                        x if x <= 0.3333 => "network-good",
                        x if x <= 0.6667 => "network-mediocre",
                        _ => "network-bad",
                    });
                }
            }
        }
        // encoder overload (HighResourceUsage)
        let any = streaming || st.recording_since.is_some() || st.replay_since.is_some();
        if !any {
            s.frames = None;
            return;
        }
        let (s0, t0, last) = *s.frames.get_or_insert((st.skipped_frames, st.total_frames, 0));
        let (sk, tot) = (st.skipped_frames.saturating_sub(s0), st.total_frames.saturating_sub(t0));
        s.frames = Some((s0, t0, sk));
        if sk.saturating_sub(last) > 10 && sk as f64 * 100.0 / tot.max(1) as f64 >= 0.1 {
            self.msg(tr("HighResourceUsage"));
            if self.hidden_to_tray {
                self.tray_notify(tr("HighResourceUsage"));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn rich_text_becomes_plain() {
        assert_eq!(super::plain("a<br>b \\\"x\\\"\\n<a href='u'>c</a> &amp; d"), "a\nb \"x\"\nc & d");
    }
}
