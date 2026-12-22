//! System tray and Captions (Experimental) dialog.

use super::App;
use eframe::egui;
use obsr_win::engine::OutputKind;
use obsr_win::tray::{Tray, TrayCmd, TrayState};
use std::sync::Arc;

pub struct TrayHandle {
    tray: Tray,
    started: bool,
}

impl TrayHandle {
    pub fn notify(&self, text: &str) {
        self.tray.notify("OBS", text);
    }
}

#[derive(Default)]
pub struct CaptionsState {
    pub open: bool,
    pub enabled: bool,
    /// [Captions] Source (empty = default recording device)
    pub source: String,
    run: Option<obsr_win::captions::Captioner>,
    last: Arc<parking_lot::Mutex<String>>,
}

impl App {
    pub(super) fn tray_tick(&mut self, ctx: &egui::Context) {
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
        if first && (self.general.sys_tray_when_started || super::startup::opts().minimize_tray) {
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
            streaming: self.streaming(),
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
        egui::Window::new("字幕 (実験的)")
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
                    let names: Vec<String> = {
                        let c = self.engine.shared.collection.lock();
                        c.global_audio
                            .iter()
                            .map(|(_, s)| s.name.clone())
                            .chain(c.sources.iter().filter(|s| s.has_audio()).map(|s| s.name.clone()))
                            .collect()
                    };
                    let before = self.captions.source.clone();
                    egui::ComboBox::from_id_salt("capsrc")
                        .selected_text(if before.is_empty() { "既定の録音デバイス" } else { before.as_str() })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.captions.source, String::new(), "既定の録音デバイス");
                            for n in names {
                                ui.selectable_value(&mut self.captions.source, n.clone(), n);
                            }
                        });
                    if before != self.captions.source && self.captions.enabled {
                        toggle = Some(true);
                    }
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
            self.captions.run = None;
            let src = Some(self.captions.source.clone()).filter(|s| !s.is_empty());
            self.captions.run = e.then(|| {
                let l = self.captions.last.clone();
                let c = ctx.clone();
                obsr_win::captions::Captioner::start(src, move |t| {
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
