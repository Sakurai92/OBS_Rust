//! Audio mixer dock (widgets/AudioMixer, components/VolumeControl and
//! components/VolumeMeter).

use super::{view, App};
use super::icons;
use eframe::egui::{self, Color32, Rect, Sense};
use obsr_core::audio::{db_to_mul, mul_to_db, Levels};
use obsr_core::locale::{tr, trf};
use obsr_core::Source;
use std::collections::HashMap;
use std::time::Instant;

const INDICATOR: f32 = 3.0;
const MIN_LEVEL: f32 = -60.0;
const WARNING_LEVEL: f32 = -20.0;
const ERROR_LEVEL: f32 = -9.0;
const NEG_INF: f32 = f32::NEG_INFINITY;

/// Display state of one channel (VolumeMeter::calculateBallisticsForChannel).
#[derive(Clone)]
struct Channel {
    peak: f32,
    hold: f32,
    hold_at: Instant,
    input: f32,
    input_at: Instant,
    magnitude: f32,
}

#[derive(Clone)]
pub struct Meter {
    ch: Vec<Channel>,
    at: Instant,
    clip_until: Option<Instant>,
}

impl Meter {
    fn new(now: Instant) -> Self {
        Meter { ch: Vec::new(), at: now, clip_until: None }
    }

    fn update(&mut self, l: &Levels, decay: f32, now: Instant) {
        let dt = now.duration_since(self.at).as_secs_f32();
        self.at = now;
        self.ch.resize(
            l.peak_db.len(),
            Channel { peak: NEG_INF, hold: NEG_INF, hold_at: now, input: NEG_INF, input_at: now, magnitude: NEG_INF },
        );
        for (i, c) in self.ch.iter_mut().enumerate() {
            let at = |v: &Vec<f32>| v.get(i).copied().unwrap_or(NEG_INF);
            let (peak, mag, input) = (at(&l.peak_db), at(&l.rms_db), at(&l.input_db));
            c.peak = if peak >= c.peak { peak } else { (c.peak - decay * dt).clamp(peak.min(0.0), 0.0) };
            if peak >= c.hold || !c.hold.is_finite() || now.duration_since(c.hold_at).as_secs_f32() > 20.0 {
                c.hold = peak;
                c.hold_at = now;
            }
            if input >= c.input || !c.input.is_finite() || now.duration_since(c.input_at).as_secs_f32() > 1.0 {
                c.input = input;
                c.input_at = now;
            }
            c.magnitude = if c.magnitude.is_finite() {
                (c.magnitude + (mag.max(-200.0) - c.magnitude) * (dt / 0.3) * 0.99).clamp(MIN_LEVEL, 0.0)
            } else {
                mag
            };
        }
    }
}

/// Meter colors: background nominal / warning / error, then foreground.
type Colors = [Color32; 6];

const DISABLED: Colors = [
    Color32::from_gray(90),
    Color32::from_gray(117),
    Color32::from_gray(65),
    Color32::from_gray(163),
    Color32::from_gray(217),
    Color32::from_gray(113),
];

fn thickness(channels: usize) -> f32 {
    (22.0 / channels.max(1) as f32).floor().clamp(3.0, 6.0)
}

/// Space the bars and the tick labels need across the meter.
fn meter_breadth(channels: usize, vertical: bool) -> f32 {
    channels.max(1) as f32 * (thickness(channels) + 1.0) + if vertical { 22.0 } else { 13.0 }
}

/// VolumeMeter::paintEvent.
fn paint_meter(ui: &egui::Ui, r: Rect, m: &mut Meter, colors: &Colors, disabled: bool, vertical: bool) {
    let p = ui.painter();
    let n = m.ch.len().max(1);
    let th = thickness(n);
    let len = if vertical { r.height() } else { r.width() } - (INDICATOR + 2.0);
    let c = if disabled { &DISABLED } else { colors };
    let pos = |db: f32| if db.is_finite() { (1.0 - db / MIN_LEVEL).clamp(0.0, 1.0) * len } else { 0.0 };
    let (warn, err) = (pos(WARNING_LEVEL), pos(ERROR_LEVEL));
    // a..b along the meter for channel k
    let bar = |k: usize, a: f32, b: f32| {
        let o = k as f32 * (th + 1.0);
        if vertical {
            Rect::from_min_max(egui::pos2(r.min.x + o, r.min.y + len - b), egui::pos2(r.min.x + o + th, r.min.y + len - a))
        } else {
            let x = r.min.x + INDICATOR + 2.0;
            Rect::from_min_max(egui::pos2(x + a, r.min.y + o), egui::pos2(x + b, r.min.y + o + th))
        }
    };
    let now = Instant::now();
    if m.ch.iter().any(|c| c.peak >= 0.0) && m.clip_until.is_none() {
        m.clip_until = Some(now + std::time::Duration::from_secs(1));
    }
    let clipping = m.clip_until.is_some_and(|t| t > now);
    if !clipping {
        m.clip_until = None;
    }
    let bg = |k: usize| {
        p.rect_filled(bar(k, 0.0, warn), 0.0, c[0]);
        p.rect_filled(bar(k, warn, err), 0.0, c[1]);
        p.rect_filled(bar(k, err, len), 0.0, c[2]);
    };
    if m.ch.is_empty() {
        bg(0);
    }
    for (k, ch) in m.ch.iter().enumerate() {
        bg(k);
        let peak = pos(ch.peak);
        if clipping {
            p.rect_filled(bar(k, 0.0, len), 0.0, c[5]);
        } else {
            p.rect_filled(bar(k, 0.0, peak.min(warn)), 0.0, c[3]);
            if peak > warn {
                p.rect_filled(bar(k, warn, peak.min(err)), 0.0, c[4]);
            }
            if peak > err {
                p.rect_filled(bar(k, err, peak), 0.0, c[5]);
            }
        }
        let hold = pos(ch.hold);
        if hold > 3.0 {
            let col = if hold >= err { c[5] } else if hold >= warn { c[4] } else { c[3] };
            p.rect_filled(bar(k, hold - 3.0, hold), 0.0, col);
        }
        let mag = pos(ch.magnitude);
        if mag >= 3.0 {
            p.rect_filled(bar(k, mag - 3.0, mag), 0.0, Color32::BLACK);
        }
        // input level indicator (not affected by the fader)
        let col = match ch.input {
            x if x < -50.0 || !x.is_finite() => colors[0],
            x if x < WARNING_LEVEL => colors[3],
            x if x < ERROR_LEVEL => colors[4],
            x if x < 0.0 => colors[5],
            _ => Color32::WHITE,
        };
        let o = k as f32 * (th + 1.0);
        let ind = if vertical {
            Rect::from_min_size(egui::pos2(r.min.x + o, r.max.y - INDICATOR), egui::vec2(th, INDICATOR))
        } else {
            Rect::from_min_size(egui::pos2(r.min.x, r.min.y + o), egui::vec2(INDICATOR, th))
        };
        p.rect_filled(ind, 0.0, col);
    }
    // ticks every 6 dB
    let tick = ui.visuals().weak_text_color();
    let font = egui::FontId::proportional(8.0);
    let edge = n as f32 * (th + 1.0) - 1.0;
    let mut last: Option<f32> = None;
    for i in 0..=10 {
        let db = -6 * i;
        let at = pos(db as f32);
        let (a, b, tp, al) = if vertical {
            let y = r.min.y + len - at;
            let x = r.min.x + edge;
            let al = if i == 0 { egui::Align2::LEFT_TOP } else { egui::Align2::LEFT_CENTER };
            (egui::pos2(x, y), egui::pos2(x + 2.0, y), egui::pos2(x + 5.0, y), al)
        } else {
            let x = r.min.x + INDICATOR + 2.0 + at - 1.0;
            let y = r.min.y + edge;
            let al = if i == 0 { egui::Align2::RIGHT_TOP } else if i == 10 { egui::Align2::LEFT_TOP } else { egui::Align2::CENTER_TOP };
            (egui::pos2(x, y), egui::pos2(x, y + 2.0), egui::pos2(x, y + 3.0), al)
        };
        p.line_segment([a, b], egui::Stroke::new(1.0, tick));
        // skip labels that would overlap the previous one
        if last.is_none_or(|l| (l - at).abs() >= if vertical { 9.0 } else { 17.0 }) {
            p.text(tp, al, db.to_string(), font.clone(), tick);
            last = Some(at);
        }
    }
}

/// VolumeControl::MixerStatus.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
struct Status {
    active: bool,
    preview: bool,
    global: bool,
    pinned: bool,
    hidden: bool,
    locked: bool,
    unassigned: bool,
}

impl Status {
    /// AudioMixer::getMixerVisibilityForControl
    fn visible(&self, v: &view::ViewPrefs) -> bool {
        self.pinned
            || self.hidden && v.mixer_show_hidden
            || !self.hidden && (self.active || v.mixer_show_inactive || self.preview)
    }

    /// AudioMixer::updateVolumeLayouts sorting weight
    fn weight(&self, v: &view::ViewPrefs) -> i32 {
        let mut w = if self.global { 0 } else if self.pinned { 20 } else { 40 };
        for on in [self.hidden && v.mixer_hidden_last, !self.active && v.mixer_inactive_last] {
            if on {
                w += if self.preview { 4 } else { 5 };
            }
        }
        w
    }

    fn category(&self) -> &'static str {
        if self.unassigned {
            "Basic.AudioMixer.Category.Unassigned"
        } else if self.global {
            "Basic.AudioMixer.Category.Global"
        } else if self.pinned {
            "Basic.AudioMixer.Category.Pinned"
        } else if self.hidden {
            "Basic.AudioMixer.Category.Hidden"
        } else if self.active {
            "Basic.AudioMixer.Category.Active"
        } else if self.preview {
            "Basic.AudioMixer.Category.Preview"
        } else {
            "Basic.AudioMixer.Category.Inactive"
        }
    }
}

fn private(s: &Source, k: &str) -> bool {
    s.extra
        .get("private_settings")
        .and_then(|p| p.get(k))
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

#[derive(Default)]
pub struct MixerUi {
    meters: HashMap<String, Meter>,
    /// VolControl.UnassignedWarning for this source, "do not show again"
    warn: Option<(String, bool)>,
}

impl App {
    fn mixer_edit(&mut self, name: &str, f: impl FnOnce(&mut Source)) {
        self.with_coll(|c| {
            let g = c.global_audio.iter().position(|(_, g)| g.name == name);
            let src = match g {
                Some(i) => Some(&mut c.global_audio[i].1),
                None => c.source_mut(name),
            };
            if let Some(s) = src {
                f(s);
            }
        });
    }

    pub(super) fn mixer_set_priv(&mut self, name: &str, k: &str, v: bool) {
        self.mixer_edit(name, |s| {
            let p = s.extra.entry("private_settings".to_string()).or_insert_with(|| serde_json::json!({}));
            if let Some(o) = p.as_object_mut() {
                o.insert(k.to_string(), v.into());
            }
        });
    }

    fn mixer_unhide_all(&mut self) {
        self.with_coll(|c| {
            for s in c.sources.iter_mut().chain(c.global_audio.iter_mut().map(|g| &mut g.1)) {
                if let Some(p) = s.extra.get_mut("private_settings").and_then(|p| p.as_object_mut()) {
                    p.remove("mixer_hidden");
                }
            }
        });
    }

    /// VolumeControl::showVolumeControlMenu
    fn volume_menu(&mut self, ui: &mut egui::Ui, s: &Source, st: Status) {
        let name = &s.name;
        if ui.button(tr("UnhideAll")).clicked() {
            self.mixer_unhide_all();
            ui.close();
        }
        ui.separator();
        let pin = tr(if st.pinned { "Basic.AudioMixer.Unpin" } else { "Basic.AudioMixer.Pin" });
        if ui.add_enabled(!st.global, egui::Button::new(pin)).clicked() {
            self.mixer_set_priv(name, "mixer_pinned", !st.pinned);
            ui.close();
        }
        let hide = tr(if st.hidden { "Basic.AudioMixer.Unhide" } else { "Basic.AudioMixer.Hide" });
        if ui.add_enabled(!st.global && !st.pinned, egui::Button::new(hide)).clicked() {
            self.mixer_set_priv(name, "mixer_hidden", !st.hidden);
            ui.close();
        }
        let mut l = st.locked;
        if ui.checkbox(&mut l, tr("LockVolume")).changed() {
            self.mixer_set_priv(name, "volume_locked", l);
            ui.close();
        }
        ui.separator();
        if ui.add_enabled(!s.filters.is_empty(), egui::Button::new(tr("Copy.Filters"))).clicked() {
            self.edit.copied_filters = Some(name.clone());
            ui.close();
        }
        if ui.add_enabled(self.edit.copied_filters.is_some(), egui::Button::new(tr("Paste.Filters"))).clicked() {
            self.paste_filters_to(name);
            ui.close();
        }
        ui.separator();
        if ui.button(tr("Rename")).clicked() {
            self.mixer_rename = Some((name.clone(), name.clone()));
            ui.close();
        }
        ui.separator();
        if ui.button(tr("Filters")).clicked() {
            self.filters_for = Some((name.clone(), 0));
            ui.close();
        }
        if ui.button(tr("Properties")).clicked() {
            self.open_props(name);
            ui.close();
        }
    }

    /// Mute and monitor buttons.
    fn volume_buttons(&mut self, ui: &mut egui::Ui, s: &Source, st: Status) {
        let icon = if !s.muted && st.unassigned { "unassigned" } else if s.muted { "mute" } else { "set_audio" };
        let mut b = egui::Button::image(icons::image(ui.ctx(), icon, 16.0)).min_size(egui::vec2(24.0, 20.0));
        if s.muted {
            b = b.fill(Color32::from_rgb(0x8e, 0x2b, 0x2b));
        }
        if ui.add(b).on_hover_text(tr(if s.muted { "Unmute" } else { "Mute" })).clicked() {
            let m = !s.muted;
            self.mixer_edit(&s.name, |x| x.muted = m);
            if !m && st.unassigned && !self.general.warned_unassigned {
                self.mixer_ui.warn = Some((s.name.clone(), false));
            }
        }
        let on = s.monitoring_type != 0;
        let b = egui::Button::image(icons::image(ui.ctx(), if on { "headphones" } else { "headphones-off" }, 16.0)).selected(on).min_size(egui::vec2(24.0, 20.0));
        let tip = tr(if on { "Basic.AudioMixer.Monitoring.Disable" } else { "Basic.AudioMixer.Monitoring.Enable" });
        if ui.add(b).on_hover_text(tip).clicked() {
            self.mixer_edit(&s.name, |x| x.monitoring_type = if on { 0 } else { 2 });
        }
    }

    fn volume_fader(&mut self, ui: &mut egui::Ui, s: &Source, st: Status, len: f32, vertical: bool) {
        let mut def = self.fader.db_to_def(mul_to_db(s.volume));
        ui.spacing_mut().slider_width = len;
        let sl = egui::Slider::new(&mut def, 0.0..=1.0).show_value(false);
        let r = ui.add_enabled(!st.locked, if vertical { sl.vertical() } else { sl });
        if r.changed() {
            let v = db_to_mul(self.fader.def_to_db(def));
            self.mixer_edit(&s.name, |x| x.volume = v);
        }
    }

    pub(super) fn mixer_dock(&mut self, ui: &mut egui::Ui) {
        let levels = self.engine.shared.meters.lock().clone();
        let studio = self.studio();
        let mut list: Vec<(Source, Status)> = {
            let c = self.engine.shared.collection.lock();
            // sources of the preview scene in studio mode (not nested ones)
            let preview: Vec<&str> = c
                .scene(&c.current_scene)
                .filter(|_| studio)
                .map(|s| s.items.iter().filter(|i| i.visible).map(|i| i.source.as_str()).collect())
                .unwrap_or_default();
            c.global_audio
                .iter()
                .map(|(_, s)| (s, true))
                .chain(c.sources.iter().filter(|s| s.has_audio()).map(|s| (s, false)))
                .map(|(s, global)| {
                    let st = Status {
                        active: global || levels.contains_key(&s.name),
                        preview: preview.contains(&s.name.as_str()),
                        global,
                        pinned: private(s, "mixer_pinned"),
                        hidden: private(s, "mixer_hidden"),
                        locked: private(s, "volume_locked"),
                        unassigned: s.mixers & 0x3f == 0,
                    };
                    (s.clone(), st)
                })
                .collect()
        };
        let hidden = list.iter().filter(|l| l.1.hidden).count();
        list.sort_by_cached_key(|(s, st)| (st.weight(&self.view), s.name.to_lowercase()));
        list.retain(|l| l.1.visible(&self.view));

        // meters keep their own ballistics between frames
        let now = Instant::now();
        let decay = self.engine.shared.profile.lock().meter_decay_rate as f32;
        self.mixer_ui.meters.retain(|k, _| levels.contains_key(k));
        for (k, l) in &levels {
            self.mixer_ui.meters.entry(k.clone()).or_insert_with(|| Meter::new(now)).update(l, decay, now);
        }
        let colors = self.general.mixer_colors();
        let vertical = self.view.mixer_vertical;
        let avail = (ui.available_height() - if self.view.listbox_toolbars { super::view::toolbar_height(ui) } else { 0.0 }).max(60.0);
        let db_text = |v: f32| {
            let db = mul_to_db(v);
            if db < -96.0 { "-inf dB".to_string() } else { format!("{db:.1} dB") }
        };
        let area = if vertical { egui::ScrollArea::horizontal() } else { egui::ScrollArea::vertical() };
        area.id_salt("mixer").max_height(avail).auto_shrink(false).show(ui, |ui| {
            if vertical {
                ui.horizontal_top(|ui| {
                    for (s, st) in &list {
                        ui.push_id(&s.name, |ui| {
                            ui.allocate_ui(egui::vec2(100.0, avail - 14.0), |ui| {
                                ui.vertical_centered(|ui| {
                                    ui.set_width(100.0);
                                    ui.label(egui::RichText::new(tr(st.category())).size(9.0).weak());
                                    let b = egui::Button::new(egui::RichText::new(&s.name).small()).frame(false).truncate();
                                    egui::containers::menu::MenuButton::from_button(b).ui(ui, |ui| self.volume_menu(ui, s, *st));
                                    ui.small(db_text(s.volume));
                                    let h = (avail - 104.0).max(60.0);
                                    ui.horizontal(|ui| {
                                        ui.add_space(14.0);
                                        self.volume_fader(ui, s, *st, h, true);
                                        let mut m = self.mixer_ui.meters.get(&s.name).cloned().unwrap_or_else(|| Meter::new(now));
                                        let w = meter_breadth(m.ch.len().max(2), true);
                                        let (r, _) = ui.allocate_exact_size(egui::vec2(w, h), Sense::hover());
                                        let gray = (s.muted || st.unassigned) && s.monitoring_type == 0 || s.muted || !st.active;
                                        paint_meter(ui, r, &mut m, &colors, gray, true);
                                        self.mixer_ui.meters.entry(s.name.clone()).and_modify(|x| x.clip_until = m.clip_until);
                                    });
                                    ui.horizontal(|ui| {
                                        ui.add_space(20.0);
                                        self.volume_buttons(ui, s, *st);
                                    });
                                });
                            });
                        });
                        ui.separator();
                    }
                });
            } else {
                for (s, st) in &list {
                    ui.push_id(&s.name, |ui| {
                        ui.horizontal(|ui| {
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.small(db_text(s.volume));
                                ui.label(egui::RichText::new(tr(st.category())).size(9.0).weak());
                                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                    let b = egui::Button::new(&s.name).frame(false).truncate();
                                    egui::containers::menu::MenuButton::from_button(b).ui(ui, |ui| self.volume_menu(ui, s, *st));
                                });
                            });
                        });
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 1.0;
                                self.volume_buttons(ui, s, *st);
                            });
                            ui.vertical(|ui| {
                                let w = (ui.available_width() - 6.0).max(60.0);
                                self.volume_fader(ui, s, *st, w, false);
                                let mut m = self.mixer_ui.meters.get(&s.name).cloned().unwrap_or_else(|| Meter::new(now));
                                let h = meter_breadth(m.ch.len().max(2), false);
                                let (r, _) = ui.allocate_exact_size(egui::vec2(w, h), Sense::hover());
                                let gray = (s.muted || st.unassigned) && s.monitoring_type == 0 || s.muted || !st.active;
                                paint_meter(ui, r, &mut m, &colors, gray, false);
                                self.mixer_ui.meters.entry(s.name.clone()).and_modify(|x| x.clip_until = m.clip_until);
                            });
                        });
                    });
                    ui.separator();
                }
            }
        });
        if self.view.listbox_toolbars {
            self.mixer_toolbar(ui, hidden);
        }
        self.unassigned_warning(ui.ctx());
    }

    /// Hidden counter, layout, advanced audio properties, options.
    fn mixer_toolbar(&mut self, ui: &mut egui::Ui, hidden: usize) {
        let mut v = self.view.clone();
        ui.horizontal(|ui| {
            let b = egui::Button::new(trf("Basic.AudioMixer.HiddenTotal", &[&hidden])).selected(v.mixer_show_hidden);
            let tip = tr(if v.mixer_show_hidden { "Basic.AudioMixer.HideHidden" } else { "Basic.AudioMixer.ShowHidden" });
            if ui.add_enabled(hidden > 0, b).on_hover_text(tip).clicked() {
                v.mixer_show_hidden ^= true;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.menu_button(tr("Basic.AudioMixer.Options"), |ui| {
                    if ui.button(tr("UnhideAll")).clicked() {
                        self.mixer_unhide_all();
                        ui.close();
                    }
                    ui.separator();
                    let (h, i) = if v.mixer_vertical {
                        ("Basic.AudioMixer.KeepHiddenRight", "Basic.AudioMixer.KeepInactiveRight")
                    } else {
                        ("Basic.AudioMixer.KeepHiddenBottom", "Basic.AudioMixer.KeepInactiveBottom")
                    };
                    ui.checkbox(&mut v.mixer_show_hidden, tr("Basic.AudioMixer.ShowHidden"));
                    ui.checkbox(&mut v.mixer_show_inactive, tr("Basic.AudioMixer.ShowInactive"));
                    ui.checkbox(&mut v.mixer_hidden_last, tr(h));
                    ui.checkbox(&mut v.mixer_inactive_last, tr(i));
                    ui.separator();
                    if ui.button(layout_text(v.mixer_vertical)).clicked() {
                        v.mixer_vertical ^= true;
                        ui.close();
                    }
                    ui.separator();
                    if ui.button(tr("Basic.AdvAudio")).clicked() {
                        self.edit.audio_open = true;
                        ui.close();
                    }
                });
                if icons::button(ui, "cogs", tr("Basic.AdvAudio")).clicked() {
                    self.edit.audio_open = true;
                }
                if icons::button(ui, if v.mixer_vertical { "layout-horizontal" } else { "layout-vertical" }, layout_text(v.mixer_vertical)).clicked() {
                    v.mixer_vertical ^= true;
                }
            });
        });
        if v != self.view {
            self.view = v;
            self.view.save();
        }
    }

    fn unassigned_warning(&mut self, ctx: &egui::Context) {
        let Some((name, mut again)) = self.mixer_ui.warn.take() else { return };
        let mut ok = false;
        egui::Window::new(tr("VolControl.UnassignedWarning.Title"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.set_max_width(460.0);
                ui.label(trf("VolControl.UnassignedWarning.Text", &[&name]).replace("\\n", "\n").replace("\\\"", "\""));
                ui.checkbox(&mut again, tr("DoNotShowAgain"));
                ok = ui.button("OK").clicked();
            });
        if !ok {
            self.mixer_ui.warn = Some((name, again));
        } else if again {
            self.general.warned_unassigned = true;
            self.general.save();
        }
    }
}

fn layout_text(vertical: bool) -> &'static str {
    tr(if vertical { "Basic.AudioMixer.Layout.Horizontal" } else { "Basic.AudioMixer.Layout.Vertical" })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visibility_and_order() {
        let mut v = view::ViewPrefs::default();
        let g = Status { global: true, active: true, ..Default::default() };
        let hid = Status { hidden: true, active: true, ..Default::default() };
        let off = Status::default();
        assert!(g.visible(&v) && !hid.visible(&v) && !off.visible(&v));
        assert!(Status { pinned: true, hidden: true, ..off }.visible(&v));
        v.mixer_show_hidden = true;
        v.mixer_show_inactive = true;
        assert!(hid.visible(&v) && off.visible(&v));
        assert_eq!(hid.weight(&v), 40);
        v.mixer_hidden_last = true;
        assert_eq!(hid.weight(&v), 45);
        assert_eq!(off.category(), "Basic.AudioMixer.Category.Inactive");
    }

    #[test]
    fn ballistics() {
        let t = Instant::now();
        let mut m = Meter::new(t);
        let l = |p: f32| Levels { peak_db: vec![p], rms_db: vec![p], input_db: vec![p] };
        m.update(&l(-6.0), 20.0, t);
        m.update(&l(-50.0), 20.0, t + std::time::Duration::from_secs(1));
        assert!((m.ch[0].peak + 26.0).abs() < 0.01);
        assert_eq!(m.ch[0].hold, -6.0);
    }
}
