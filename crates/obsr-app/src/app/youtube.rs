//! YouTube integration UI (OBSYoutubeActions / YoutubeAuth): account
//! connection in Settings > Stream, the "配信の管理" dialog, and creating
//! the broadcast before streaming starts.

use super::App;
use eframe::egui;
use obsr_core::youtube::{self, Auth, BroadcastSettings, Created};
use obsr_win::engine::OutputKind;
use parking_lot::Mutex;
use std::sync::Arc;

#[derive(Default)]
pub struct YtState {
    pub auth: Auth,
    pub busy: bool,
    pub error: String,
    pub dialog: bool,
    pub tab: usize,
    pub settings: BroadcastSettings,
    pub upcoming: Vec<(String, String, String)>,
    pub selected: usize,
    /// broadcast prepared for the next stream start
    pub prepared: Option<Created>,
    /// start streaming once the broadcast is created
    pub start_after: bool,
    pub ready_to_start: bool,
}

pub static YT: Mutex<Option<Arc<Mutex<YtState>>>> = Mutex::new(None);

fn path() -> std::path::PathBuf {
    crate::paths::rust_root().join("youtube.json")
}

pub fn state() -> Arc<Mutex<YtState>> {
    YT.lock()
        .get_or_insert_with(|| {
            let auth = std::fs::read(path())
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok())
                .unwrap_or_default();
            Arc::new(Mutex::new(YtState { auth, ..Default::default() }))
        })
        .clone()
}

fn save(a: &Auth) {
    if let Ok(s) = serde_json::to_vec_pretty(a) {
        let _ = std::fs::write(path(), s);
    }
}

pub fn is_youtube(service_name: &str) -> bool {
    service_name.starts_with("YouTube")
}

pub fn connected() -> bool {
    !state().lock().auth.refresh_token.is_empty()
}

pub(super) fn open_url(u: &str) {
    let _ = std::process::Command::new("rundll32")
        .args(["url.dll,FileProtocolHandler", u])
        .spawn();
}

/// Rows for Settings > Stream when the service is YouTube.
pub fn account_rows(ui: &mut egui::Ui) {
    let st = state();
    let mut s = st.lock();
    ui.label("アカウント");
    ui.vertical(|ui| {
        if s.auth.refresh_token.is_empty() {
            ui.horizontal(|ui| {
                ui.label("クライアント ID");
                ui.add(egui::TextEdit::singleline(&mut s.auth.client_id).desired_width(260.0));
            });
            ui.horizontal(|ui| {
                ui.label("クライアント シークレット");
                ui.add(egui::TextEdit::singleline(&mut s.auth.client_secret).password(true).desired_width(200.0));
            });
            let can = !s.busy && !s.auth.client_id.is_empty();
            if ui.add_enabled(can, egui::Button::new("アカウント接続 (推奨)")).clicked() {
                s.busy = true;
                s.error.clear();
                let mut a = s.auth.clone();
                let st2 = st.clone();
                let ctx = ui.ctx().clone();
                std::thread::spawn(move || {
                    let r = youtube::login(&mut a, &open_url);
                    let mut s = st2.lock();
                    s.busy = false;
                    match r {
                        Ok(()) => {
                            save(&a);
                            s.auth = a;
                        }
                        Err(e) => s.error = e.to_string(),
                    }
                    ctx.request_repaint();
                });
            }
            if s.busy {
                ui.label("ブラウザで認証しています…");
            }
        } else {
            ui.label(format!("接続済み: {}", s.auth.channel_title));
            if ui.button("アカウントを切断").clicked() {
                s.auth.refresh_token.clear();
                s.auth.access_token.clear();
                s.auth.channel_title.clear();
                s.prepared = None;
                save(&s.auth);
            }
        }
        if !s.error.is_empty() {
            ui.colored_label(egui::Color32::LIGHT_RED, &s.error);
        }
    });
    ui.end_row();
}

impl App {
    fn yt_active(&self) -> bool {
        let p = self.engine.shared.profile.lock();
        p.stream_service_type == "rtmp_common" && is_youtube(&p.stream_service_name) && connected()
    }

    /// OBS: starting a stream on a connected YouTube account without a
    /// prepared broadcast opens the Manage Broadcast dialog instead.
    pub(super) fn youtube_intercept_start(&mut self) -> bool {
        if !self.yt_active() || self.engine.is_active(OutputKind::Streaming) {
            return false;
        }
        let st = state();
        let mut s = st.lock();
        if s.prepared.is_some() {
            return false;
        }
        s.dialog = true;
        true
    }

    /// "配信の管理" button for the controls dock.
    pub(super) fn youtube_manage_button(&mut self, ui: &mut egui::Ui, w: f32) {
        if !self.yt_active() {
            return;
        }
        let streaming = self.engine.is_active(OutputKind::Streaming);
        if ui
            .add_enabled(!streaming, egui::Button::new("配信の管理").min_size([w, 26.0].into()))
            .clicked()
        {
            state().lock().dialog = true;
        }
    }

    pub(super) fn youtube_tick(&mut self, ctx: &egui::Context) {
        let st = state();
        // created -> apply server/key, maybe start
        let start = {
            let mut s = st.lock();
            if s.ready_to_start {
                s.ready_to_start = false;
                if let Some(c) = &s.prepared {
                    let mut p = self.engine.shared.profile.lock();
                    p.stream_server = c.server.clone();
                    p.stream_key = c.key.clone();
                }
                self.dirty = true;
                std::mem::take(&mut s.start_after)
            } else {
                false
            }
        };
        if start {
            self.toggle_output(OutputKind::Streaming);
        }
        // the broadcast is single use: forget it once streaming ends
        if !self.engine.is_active(OutputKind::Streaming) {
            let mut s = st.lock();
            if self.yt_was_streaming {
                if let Some(c) = s.prepared.take() {
                    if !s.settings.auto_stop {
                        let mut a = s.auth.clone();
                        std::thread::spawn(move || {
                            let _ = youtube::transition(&mut a, &c.broadcast_id, "complete");
                        });
                    }
                }
            }
        }
        self.yt_was_streaming = self.engine.is_active(OutputKind::Streaming);
        self.youtube_dialog(ctx, &st);
    }

    fn youtube_dialog(&mut self, ctx: &egui::Context, st: &Arc<Mutex<YtState>>) {
        if !st.lock().dialog {
            return;
        }
        let mut open = true;
        let mut action: Option<bool> = None; // Some(start_streaming)
        let mut refresh = false;
        egui::Window::new("YouTube 配信の設定")
            .open(&mut open)
            .collapsible(false)
            .default_width(520.0)
            .show(ctx, |ui| {
                let mut s = st.lock();
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut s.tab, 0, "新しい配信を作成");
                    if ui.selectable_value(&mut s.tab, 1, "既存の配信を選択").clicked() {
                        refresh = true;
                    }
                });
                ui.separator();
                if s.tab == 0 {
                    let b = &mut s.settings;
                    egui::Grid::new("yt").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
                        ui.label("タイトル*");
                        ui.add(egui::TextEdit::singleline(&mut b.title).desired_width(360.0));
                        ui.end_row();
                        ui.label("説明");
                        ui.add(egui::TextEdit::multiline(&mut b.description).desired_rows(3).desired_width(360.0));
                        ui.end_row();
                        ui.label("プライバシー*");
                        egui::ComboBox::from_id_salt("ytpriv")
                            .selected_text(match b.privacy.as_str() {
                                "public" => "公開",
                                "unlisted" => "限定公開",
                                _ => "非公開",
                            })
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut b.privacy, "public".into(), "公開");
                                ui.selectable_value(&mut b.privacy, "unlisted".into(), "限定公開");
                                ui.selectable_value(&mut b.privacy, "private".into(), "非公開");
                            });
                        ui.end_row();
                        ui.label("視聴者");
                        ui.vertical(|ui| {
                            ui.radio_value(&mut b.made_for_kids, true, "はい、子ども向けです");
                            ui.radio_value(&mut b.made_for_kids, false, "いいえ、子ども向けではありません");
                        });
                        ui.end_row();
                        ui.label("遅延");
                        egui::ComboBox::from_id_salt("ytlat")
                            .selected_text(match b.latency.as_str() {
                                "low" => "低遅延",
                                "ultraLow" => "超低遅延",
                                _ => "通常の遅延",
                            })
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut b.latency, "normal".into(), "通常の遅延");
                                ui.selectable_value(&mut b.latency, "low".into(), "低遅延");
                                ui.selectable_value(&mut b.latency, "ultraLow".into(), "超低遅延");
                            });
                        ui.end_row();
                        ui.label("");
                        ui.vertical(|ui| {
                            ui.checkbox(&mut b.dvr, "DVR を有効にする");
                            ui.checkbox(&mut b.auto_start, "自動スタートを有効にする");
                            ui.checkbox(&mut b.auto_stop, "自動ストップを有効にする");
                        });
                        ui.end_row();
                    });
                } else {
                    egui::ScrollArea::vertical().max_height(240.0).show(ui, |ui| {
                        if s.upcoming.is_empty() {
                            ui.label(if s.busy { "イベントリストを読み込み中..." } else { "予定されている配信はありません" });
                        }
                        let list = s.upcoming.clone();
                        for (i, (_, t, _)) in list.iter().enumerate() {
                            ui.selectable_value(&mut s.selected, i, t);
                        }
                    });
                }
                if !s.error.is_empty() {
                    ui.colored_label(egui::Color32::LIGHT_RED, &s.error);
                }
                ui.separator();
                ui.horizontal(|ui| {
                    let ok = !s.busy
                        && if s.tab == 0 { !s.settings.title.trim().is_empty() } else { s.selected < s.upcoming.len() };
                    let (a, b) = if s.tab == 0 {
                        ("配信を作成して配信開始", "配信を作成")
                    } else {
                        ("配信を選択して配信開始", "配信を選択")
                    };
                    if ui.add_enabled(ok, egui::Button::new(a)).clicked() {
                        action = Some(true);
                    }
                    if ui.add_enabled(ok, egui::Button::new(b)).clicked() {
                        action = Some(false);
                    }
                    if s.busy {
                        ui.spinner();
                    }
                });
            });
        let ctx2 = ctx.clone();
        if refresh {
            let mut s = st.lock();
            s.busy = true;
            s.error.clear();
            let mut a = s.auth.clone();
            let st2 = st.clone();
            std::thread::spawn(move || {
                let r = youtube::upcoming(&mut a);
                let mut s = st2.lock();
                s.busy = false;
                match r {
                    Ok(v) => {
                        s.upcoming = v;
                        s.selected = 0;
                    }
                    Err(e) => s.error = e.to_string(),
                }
                ctx2.request_repaint();
            });
        } else if let Some(start) = action {
            let mut s = st.lock();
            s.busy = true;
            s.error.clear();
            let mut a = s.auth.clone();
            let settings = s.settings.clone();
            let existing = (s.tab == 1).then(|| s.upcoming[s.selected].clone());
            let st2 = st.clone();
            std::thread::spawn(move || {
                let r = match existing {
                    Some((id, _, bound)) => youtube::use_existing(&mut a, &id, &bound),
                    None => youtube::create_broadcast(&mut a, &settings),
                };
                let mut s = st2.lock();
                s.busy = false;
                match r {
                    Ok(c) => {
                        s.prepared = Some(c);
                        s.start_after = start;
                        s.ready_to_start = true;
                        s.dialog = false;
                    }
                    Err(e) => s.error = e.to_string(),
                }
                ctx2.request_repaint();
            });
        }
        if !open {
            st.lock().dialog = false;
        }
    }
}
