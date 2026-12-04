//! System tray, Captions (Experimental) dialog and UI language.

use super::App;
use eframe::egui;
use obsr_win::engine::OutputKind;
use obsr_win::tray::{Tray, TrayCmd, TrayState};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Languages offered in Settings > General (like OBS, applied on restart).
pub const LANGS: &[(&str, &str)] = &[("ja-JP", "日本語"), ("en-US", "English")];

static ENGLISH: AtomicBool = AtomicBool::new(false);

/// Translate a UI string to the selected language (Japanese is the source).
pub fn tr(s: &'static str) -> &'static str {
    if !ENGLISH.load(Ordering::Relaxed) {
        return s;
    }
    match s {
        "ファイル(F)" => "&File",
        "編集(E)" => "&Edit",
        "表示(V)" => "&View",
        "ドック(D)" => "&Docks",
        "プロファイル(P)" => "&Profile",
        "シーンコレクション(S)" => "&Scene Collection",
        "ツール(T)" => "&Tools",
        "ヘルプ(H)" => "&Help",
        "設定" => "Settings",
        "終了" => "Exit",
        "字幕 (実験的)" => "Captions (Experimental)",
        _ => s,
    }
    .trim_start_matches('&')
}

pub struct TrayHandle {
    tray: Tray,
    started: bool,
}

#[derive(Default)]
pub struct CaptionsState {
    pub open: bool,
    pub enabled: bool,
    run: Option<obsr_win::captions::Captioner>,
    last: Arc<parking_lot::Mutex<String>>,
}

impl App {
    pub(super) fn tray_tick(&mut self, ctx: &egui::Context) {
        if self.tray.is_none() {
            ENGLISH.store(self.general.language.starts_with("en"), Ordering::Relaxed);
        }
        if !self.general.sys_tray_enabled {
            self.tray = None;
            return;
        }
        if self.tray.is_none() {
            let c = ctx.clone();
            self.tray = Some(TrayHandle {
                tray: Tray::new(move || c.request_repaint()),
                started: false,
            });
        }
        let visible = !self.hidden_to_tray;
        // start minimized to tray (SysTrayWhenStarted)
        let first = {
            let t = self.tray.as_mut().unwrap();
            let f = !t.started;
            t.started = true;
            f
        };
        if first && self.general.sys_tray_when_started {
            self.set_tray_hidden(ctx, true);
        }
        // minimize -> tray (SysTrayMinimizeToTray)
        if self.general.sys_tray_minimize
            && visible
            && ctx.input(|i| i.viewport().minimized == Some(true))
        {
            self.set_tray_hidden(ctx, true);
        }
        let st = TrayState {
            visible: !self.hidden_to_tray,
            streaming: self.engine.is_active(OutputKind::Streaming),
            recording: self.engine.is_active(OutputKind::Recording),
            replay: self.engine.is_active(OutputKind::ReplayBuffer),
            vcam: self.engine.virtualcam_active(),
        };
        let t = &self.tray.as_ref().unwrap().tray;
        t.set_state(st);
        for c in t.take() {
            match c {
                TrayCmd::Toggle => {
                    let h = !self.hidden_to_tray;
                    self.set_tray_hidden(ctx, h);
                }
                TrayCmd::Stream => self.request_toggle(OutputKind::Streaming),
                TrayCmd::Record => self.request_toggle(OutputKind::Recording),
                TrayCmd::Replay => self.toggle_output(OutputKind::ReplayBuffer),
                TrayCmd::VirtualCam => self.toggle_vcam(),
                TrayCmd::Exit => {
                    self.set_tray_hidden(ctx, false);
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
    }

    fn set_tray_hidden(&mut self, ctx: &egui::Context, hide: bool) {
        self.hidden_to_tray = hide;
        if hide {
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        } else {
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
    }

    /// OBSBasicCaptions: enable + provider (Microsoft Speech API).
    pub(super) fn captions_window(&mut self, ctx: &egui::Context) {
        if !self.captions.open {
            return;
        }
        let mut open = true;
        let mut toggle = None;
        egui::Window::new(tr("字幕 (実験的)"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                egui::Grid::new("cap").num_columns(2).show(ui, |ui| {
                    ui.label("");
                    let mut e = self.captions.enabled;
                    if ui.checkbox(&mut e, "有効").changed() {
                        toggle = Some(e);
                    }
                    ui.end_row();
                    ui.label("音声ソース");
                    ui.label("既定の録音デバイス");
                    ui.end_row();
                    ui.label("字幕プロバイダー");
                    ui.label("Microsoft Speech API");
                    ui.end_row();
                    ui.label("言語");
                    ui.label("システムの音声認識言語");
                    ui.end_row();
                });
                let last = self.captions.last.lock().clone();
                if !last.is_empty() {
                    ui.separator();
                    ui.label(format!("最後の字幕: {last}"));
                }
            });
        if let Some(e) = toggle {
            self.captions.enabled = e;
            self.captions.run = e.then(|| {
                let l = self.captions.last.clone();
                let c = ctx.clone();
                obsr_win::captions::Captioner::start(move |t| {
                    *l.lock() = t;
                    c.request_repaint();
                })
            });
        }
        if !open {
            self.captions.open = false;
        }
    }
}
