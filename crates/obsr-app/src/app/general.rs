//! Settings → General (OBSBasicSettings general page). OBS keeps these in
//! user.ini ([BasicWindow] / [General]); same keys here, in obs-rust's user.ini.

use obsr_core::profile::Ini;

#[derive(Clone, Debug, PartialEq)]
pub struct GeneralSettings {
    pub warn_before_start_stream: bool,
    pub warn_before_stop_stream: bool,
    pub warn_before_stop_record: bool,
    pub record_when_streaming: bool,
    pub keep_recording_when_stream_stops: bool,
    pub replay_when_streaming: bool,
    pub keep_replay_when_stream_stops: bool,
    pub snapping_enabled: bool,
    pub screen_snapping: bool,
    pub center_snapping: bool,
    pub spacing_helpers: bool,
    pub source_snapping: bool,
    pub snap_distance: f32,
    pub confirm_on_exit: bool,
    /// [General] EnableAutoUpdates
    pub enable_auto_updates: bool,
    pub studio_portrait_layout: bool,
    pub transition_on_double_click: bool,
    pub projector_always_on_top: bool,
    /// [Audio] PeakMeterType 0 = sample peak, 1 = true peak; MeterDecayRate
    /// [Video] RenderDelay? (not OBS: OBS has none) -> General "ShowMultiviewMouseOver"
    pub multiview_layout: u32,
    pub multiview_draw_names: bool,
    pub multiview_draw_areas: bool,
    /// [Appearance] Theme (OBS theme id; "Light" in the id = light)
    pub theme: String,
    /// [Appearance] FontScale (8..=12, default 10)
    pub font_scale: i32,
    /// [Appearance] Density: QButtonGroup id (-2 classic .. -5 comfortable, default 1)
    pub density: i32,
    /// [Accessibility] colors as OBS stores them (0x00BBGGRR)
    pub override_colors: bool,
    pub select_red: u32,
    pub mixer_green: u32,
    pub mixer_yellow: u32,
    pub mixer_red: u32,
    /// [Accessibility] ColorPreset (0 default, 1 color blind, 99 custom),
    /// SelectGreen (crop), SelectBlue (hover), Mixer*Active
    pub color_preset: u32,
    pub select_green: u32,
    pub select_blue: u32,
    pub mixer_green_active: u32,
    pub mixer_yellow_active: u32,
    pub mixer_red_active: u32,
    /// [General] ProcessPriority: High, AboveNormal, Normal, BelowNormal, Idle
    pub process_priority: String,
    /// [BasicWindow] HideOBSWindowsFromCapture
    pub hide_from_capture: bool,
    /// [BasicWindow] SysTrayEnabled / SysTrayWhenStarted / SysTrayMinimizeToTray
    pub sys_tray_enabled: bool,
    pub sys_tray_when_started: bool,
    /// [General] WarnedAboutUnassignedSources
    pub warned_unassigned: bool,
    pub sys_tray_minimize: bool,
    /// [General] HotkeyFocusType
    pub hotkey_focus: String,
    /// [Audio] PeakMeterType (1 = true peak)
    /// [General] BrowserHWAccel
    pub browser_hw_accel: bool,
    pub overflow_hidden: bool,
    pub studio_labels: bool,
    pub projector_hide_cursor: bool,
    pub overflow_always_visible: bool,
    pub overflow_selection_hidden: bool,
    pub save_projectors: bool,
    pub multiview_mouse_switch: bool,
    pub swap_scenes_mode: bool,
    pub media_countdown: bool,
    pub preview_program_mode: bool,
    pub disable_audio_ducking: bool,
}

/// 0x00BBGGRR -> Color32
pub fn bgr(v: u32) -> eframe::egui::Color32 {
    eframe::egui::Color32::from_rgb(
        (v & 0xff) as u8,
        (v >> 8 & 0xff) as u8,
        (v >> 16 & 0xff) as u8,
    )
}

impl GeneralSettings {
    /// OBSBasic::GetSelectionColor / GetCropColor / GetHoverColor
    pub fn selection_color(&self) -> eframe::egui::Color32 {
        if self.override_colors {
            bgr(self.select_red)
        } else {
            eframe::egui::Color32::from_rgb(255, 0, 0)
        }
    }
    pub fn crop_color(&self) -> eframe::egui::Color32 {
        if self.override_colors {
            bgr(self.select_green)
        } else {
            eframe::egui::Color32::from_rgb(0, 255, 0)
        }
    }
    pub fn hover_color(&self) -> eframe::egui::Color32 {
        if self.override_colors {
            bgr(self.select_blue)
        } else {
            eframe::egui::Color32::from_rgb(0, 127, 255)
        }
    }
    /// OBSBasicSettings_A11y presets (LoadA11ySettings)
    pub fn apply_color_preset(&mut self, preset: u32) {
        self.color_preset = preset;
        let (sr, sg, sb, mg, my, mr, mga, mya, mra) = match preset {
            0 => (0x0000FF, 0x00FF00, 0xFF7F00, 0x267f26, 0x267f7f, 0x26267f, 0x4cff4c, 0x4cffff, 0x4c4cff),
            1 => (0x3349F9, 0xFF56C9, 0xB09B44, 0x4A1A60, 0x1F2C97, 0x675B28, 0x742E94, 0x3349F9, 0xBEAC63),
            _ => return,
        };
        self.select_red = sr;
        self.select_green = sg;
        self.select_blue = sb;
        self.mixer_green = mg;
        self.mixer_yellow = my;
        self.mixer_red = mr;
        self.mixer_green_active = mga;
        self.mixer_yellow_active = mya;
        self.mixer_red_active = mra;
    }
    /// Meter band colors: [background green, yellow, red, foreground
    /// (active) green, yellow, red] (VolumeMeter; Mixer* / Mixer*Active)
    pub fn mixer_colors(&self) -> [eframe::egui::Color32; 6] {
        let d = Self::default();
        let c = if self.override_colors { self } else { &d };
        [
            bgr(c.mixer_green),
            bgr(c.mixer_yellow),
            bgr(c.mixer_red),
            bgr(c.mixer_green_active),
            bgr(c.mixer_yellow_active),
            bgr(c.mixer_red_active),
        ]
    }
}

impl Default for GeneralSettings {
    fn default() -> Self {
        Self {
            warn_before_start_stream: false,
            warn_before_stop_stream: false,
            warn_before_stop_record: false,
            record_when_streaming: false,
            keep_recording_when_stream_stops: false,
            replay_when_streaming: false,
            keep_replay_when_stream_stops: false,
            snapping_enabled: true,
            screen_snapping: true,
            center_snapping: false,
            spacing_helpers: true,
            source_snapping: true,
            snap_distance: 5.0,
            confirm_on_exit: true,
            enable_auto_updates: true,
            studio_portrait_layout: false,
            transition_on_double_click: false,
            projector_always_on_top: false,
            multiview_layout: 0,
            multiview_draw_names: true,
            multiview_draw_areas: true,
            theme: "com.obsproject.Yami.Original".into(),
            font_scale: 10,
            density: 1,
            override_colors: false,
            select_red: 0x0000FF,
            mixer_green: 0x267f26,
            mixer_yellow: 0x267f7f,
            mixer_red: 0x26267f,
            color_preset: 0,
            select_green: 0x00FF00,
            select_blue: 0xFF7F00,
            mixer_green_active: 0x4cff4c,
            mixer_yellow_active: 0x4cffff,
            mixer_red_active: 0x4c4cff,
            process_priority: "Normal".into(),
            hide_from_capture: false,
            sys_tray_enabled: true,
            sys_tray_when_started: false,
            warned_unassigned: false,
            sys_tray_minimize: false,
            hotkey_focus: "NeverDisableHotkeys".into(),
            browser_hw_accel: true,
            overflow_hidden: false,
            studio_labels: true,
            projector_hide_cursor: false,
            overflow_always_visible: false,
            overflow_selection_hidden: false,
            save_projectors: false,
            multiview_mouse_switch: true,
            swap_scenes_mode: true,
            media_countdown: true,
            preview_program_mode: false,
            disable_audio_ducking: true,
        }
    }
}

fn path() -> std::path::PathBuf {
    crate::paths::rust_root().join("user.ini")
}

impl GeneralSettings {
    pub fn from_ini(ini: &Ini) -> Self {
        let d = Self::default();
        let b = |s: &str, k: &str, def: bool| {
            ini.get(s, k)
                .map(|v| v == "true" || v == "1")
                .unwrap_or(def)
        };
        let f =
            |s: &str, k: &str, def: f32| ini.get(s, k).and_then(|v| v.parse().ok()).unwrap_or(def);
        let w = "BasicWindow";
        Self {
            warn_before_start_stream: b(w, "WarnBeforeStartingStream", d.warn_before_start_stream),
            warn_before_stop_stream: b(w, "WarnBeforeStoppingStream", d.warn_before_stop_stream),
            warn_before_stop_record: b(w, "WarnBeforeStoppingRecord", d.warn_before_stop_record),
            record_when_streaming: b(w, "RecordWhenStreaming", d.record_when_streaming),
            keep_recording_when_stream_stops: b(
                w,
                "KeepRecordingWhenStreamStops",
                d.keep_recording_when_stream_stops,
            ),
            replay_when_streaming: b(w, "ReplayBufferWhileStreaming", d.replay_when_streaming),
            keep_replay_when_stream_stops: b(
                w,
                "KeepReplayBufferStreamStops",
                d.keep_replay_when_stream_stops,
            ),
            snapping_enabled: b(w, "SnappingEnabled", d.snapping_enabled),
            screen_snapping: b(w, "ScreenSnapping", d.screen_snapping),
            center_snapping: b(w, "CenterSnapping", d.center_snapping),
            spacing_helpers: b(w, "SpacingHelpersEnabled", d.spacing_helpers),
            source_snapping: b(w, "SourceSnapping", d.source_snapping),
            snap_distance: f(w, "SnapDistance", d.snap_distance),
            confirm_on_exit: b("General", "ConfirmOnExit", d.confirm_on_exit),
            enable_auto_updates: b("General", "EnableAutoUpdates", d.enable_auto_updates),
            studio_portrait_layout: b(w, "StudioPortraitLayout", d.studio_portrait_layout),
            transition_on_double_click: b(
                w,
                "TransitionOnDoubleClick",
                d.transition_on_double_click,
            ),
            projector_always_on_top: b(w, "ProjectorAlwaysOnTop", d.projector_always_on_top),
            multiview_layout: ini.get_u32(w, "MultiviewLayout").unwrap_or(0),
            multiview_draw_names: b(w, "MultiviewDrawNames", d.multiview_draw_names),
            multiview_draw_areas: b(w, "MultiviewDrawAreas", d.multiview_draw_areas),
            theme: ini
                .get("Appearance", "Theme")
                .unwrap_or(&d.theme)
                .to_string(),
            font_scale: ini
                .get("Appearance", "FontScale")
                .and_then(|v| v.trim().parse().ok())
                .unwrap_or(d.font_scale),
            density: ini
                .get("Appearance", "Density")
                .and_then(|v| v.trim().parse().ok())
                .unwrap_or(d.density),
            override_colors: b("Accessibility", "OverrideColors", false),
            select_red: ini
                .get_u32("Accessibility", "SelectRed")
                .unwrap_or(d.select_red),
            mixer_green: ini
                .get_u32("Accessibility", "MixerGreen")
                .unwrap_or(d.mixer_green),
            mixer_yellow: ini
                .get_u32("Accessibility", "MixerYellow")
                .unwrap_or(d.mixer_yellow),
            mixer_red: ini
                .get_u32("Accessibility", "MixerRed")
                .unwrap_or(d.mixer_red),
            color_preset: ini.get_u32("Accessibility", "ColorPreset").unwrap_or(d.color_preset),
            select_green: ini.get_u32("Accessibility", "SelectGreen").unwrap_or(d.select_green),
            select_blue: ini.get_u32("Accessibility", "SelectBlue").unwrap_or(d.select_blue),
            mixer_green_active: ini.get_u32("Accessibility", "MixerGreenActive").unwrap_or(d.mixer_green_active),
            mixer_yellow_active: ini.get_u32("Accessibility", "MixerYellowActive").unwrap_or(d.mixer_yellow_active),
            mixer_red_active: ini.get_u32("Accessibility", "MixerRedActive").unwrap_or(d.mixer_red_active),
            process_priority: ini
                .get("General", "ProcessPriority")
                .unwrap_or("Normal")
                .to_string(),
            hide_from_capture: b(w, "HideOBSWindowsFromCapture", false),
            sys_tray_enabled: b(w, "SysTrayEnabled", true),
            sys_tray_when_started: b(w, "SysTrayWhenStarted", false),
            warned_unassigned: b("General", "WarnedAboutUnassignedSources", false),
            sys_tray_minimize: b(w, "SysTrayMinimizeToTray", false),
            hotkey_focus: ini
                .get("General", "HotkeyFocusType")
                .unwrap_or("NeverDisableHotkeys")
                .to_string(),
            browser_hw_accel: b("General", "BrowserHWAccel", true),
            overflow_hidden: b(w, "OverflowHidden", false),
            studio_labels: b(w, "StudioModeLabels", true),
            projector_hide_cursor: b(w, "HideProjectorCursor", false),
            overflow_always_visible: b(w, "OverflowAlwaysVisible", false),
            overflow_selection_hidden: b(w, "OverflowSelectionHidden", false),
            save_projectors: b(w, "SaveProjectors", false),
            multiview_mouse_switch: b(w, "MultiviewMouseSwitch", true),
            swap_scenes_mode: b(w, "SwapScenesMode", true),
            media_countdown: b(w, "MediaControlsCountdownTimer", true),
            preview_program_mode: b(w, "PreviewProgramMode", false),
            disable_audio_ducking: b("Audio", "DisableAudioDucking", true),
        }
    }

    pub fn write_ini(&self, ini: &mut Ini) {
        let w = "BasicWindow";
        ini.set(w, "WarnBeforeStartingStream", self.warn_before_start_stream);
        ini.set(w, "WarnBeforeStoppingStream", self.warn_before_stop_stream);
        ini.set(w, "WarnBeforeStoppingRecord", self.warn_before_stop_record);
        ini.set(w, "RecordWhenStreaming", self.record_when_streaming);
        ini.set(
            w,
            "KeepRecordingWhenStreamStops",
            self.keep_recording_when_stream_stops,
        );
        ini.set(w, "ReplayBufferWhileStreaming", self.replay_when_streaming);
        ini.set(
            w,
            "KeepReplayBufferStreamStops",
            self.keep_replay_when_stream_stops,
        );
        ini.set(w, "SnappingEnabled", self.snapping_enabled);
        ini.set(w, "ScreenSnapping", self.screen_snapping);
        ini.set(w, "CenterSnapping", self.center_snapping);
        ini.set(w, "SpacingHelpersEnabled", self.spacing_helpers);
        ini.set(w, "SourceSnapping", self.source_snapping);
        ini.set(w, "SnapDistance", self.snap_distance);
        ini.set("General", "ConfirmOnExit", self.confirm_on_exit);
        ini.set("General", "EnableAutoUpdates", self.enable_auto_updates);
        ini.set(w, "StudioPortraitLayout", self.studio_portrait_layout);
        ini.set("Accessibility", "OverrideColors", self.override_colors);
        ini.set("Accessibility", "SelectRed", self.select_red);
        ini.set("Accessibility", "MixerGreen", self.mixer_green);
        ini.set("Accessibility", "MixerYellow", self.mixer_yellow);
        ini.set("Accessibility", "MixerRed", self.mixer_red);
        ini.set("Accessibility", "ColorPreset", self.color_preset);
        ini.set("Accessibility", "SelectGreen", self.select_green);
        ini.set("Accessibility", "SelectBlue", self.select_blue);
        ini.set("Accessibility", "MixerGreenActive", self.mixer_green_active);
        ini.set("Accessibility", "MixerYellowActive", self.mixer_yellow_active);
        ini.set("Accessibility", "MixerRedActive", self.mixer_red_active);
        ini.set(
            w,
            "TransitionOnDoubleClick",
            self.transition_on_double_click,
        );
        ini.set(w, "ProjectorAlwaysOnTop", self.projector_always_on_top);
        ini.set(w, "MultiviewLayout", self.multiview_layout);
        ini.set(w, "MultiviewDrawNames", self.multiview_draw_names);
        ini.set(w, "MultiviewDrawAreas", self.multiview_draw_areas);
        ini.set("Appearance", "Theme", &self.theme);
        ini.set("Appearance", "FontScale", self.font_scale);
        ini.set("Appearance", "Density", self.density);
        ini.set("General", "ProcessPriority", &self.process_priority);
        ini.set(w, "HideOBSWindowsFromCapture", self.hide_from_capture);
        ini.set(w, "SysTrayEnabled", self.sys_tray_enabled);
        ini.set(w, "SysTrayWhenStarted", self.sys_tray_when_started);
        ini.set("General", "WarnedAboutUnassignedSources", self.warned_unassigned);
        ini.set(w, "SysTrayMinimizeToTray", self.sys_tray_minimize);
        ini.set("General", "HotkeyFocusType", &self.hotkey_focus);
        ini.set("General", "BrowserHWAccel", self.browser_hw_accel);
        ini.set(w, "OverflowHidden", self.overflow_hidden);
        ini.set(w, "StudioModeLabels", self.studio_labels);
        ini.set(w, "HideProjectorCursor", self.projector_hide_cursor);
        ini.set(w, "OverflowAlwaysVisible", self.overflow_always_visible);
        ini.set(w, "OverflowSelectionHidden", self.overflow_selection_hidden);
        ini.set(w, "SaveProjectors", self.save_projectors);
        ini.set(w, "MultiviewMouseSwitch", self.multiview_mouse_switch);
        ini.set(w, "SwapScenesMode", self.swap_scenes_mode);
        ini.set(w, "MediaControlsCountdownTimer", self.media_countdown);
        ini.set(w, "PreviewProgramMode", self.preview_program_mode);
        ini.set("Audio", "DisableAudioDucking", self.disable_audio_ducking);
    }

    pub fn apply_audio_ducking(&self) {
        if let Err(e) = obsr_win::wasapi::set_audio_ducking_disabled(self.disable_audio_ducking) {
            log::warn!("audio ducking: {e}");
        }
    }

    pub fn apply_hotkey_focus(&self) {
        obsr_win::hotkeys::FOCUS_MODE.store(
            match self.hotkey_focus.as_str() {
                "DisableHotkeysInFocus" => 1,
                "DisableHotkeysOutOfFocus" => 2,
                _ => 0,
            },
            std::sync::atomic::Ordering::Relaxed,
        );
    }

    pub fn load() -> Self {
        Ini::load(&path())
            .map(|i| Self::from_ini(&i))
            .unwrap_or_default()
    }

    pub fn save(&self) {
        let p = path();
        let mut ini = Ini::load(&p).unwrap_or_default();
        self.write_ini(&mut ini);
        if let Some(d) = p.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let _ = std::fs::write(p, ini.to_string());
    }
}

/// One base theme and its variants ("Styles"), as OBSBasicSettings lists them.
pub struct ThemeBase {
    pub id: String,
    pub name: String,
    /// (variant id, name), sorted by name
    pub variants: Vec<(String, String)>,
}

/// Base themes (InitAppearancePage) with their variants (LoadThemeList):
/// the shipped Yami / System plus every .obt/.ovt found on disk.
pub fn theme_tree() -> Vec<ThemeBase> {
    let yami = |v: &[(&str, &str)]| v.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<Vec<_>>();
    let mut bases = vec![
        ThemeBase {
            id: "com.obsproject.Yami".into(),
            name: "Yami".into(),
            variants: yami(&[
                ("com.obsproject.Yami.Acri", "Acri"),
                ("com.obsproject.Yami.Classic", "Classic"),
                ("com.obsproject.Yami.Original", "Default"),
                ("com.obsproject.Yami.Grey", "Grey"),
                ("com.obsproject.Yami.Light", "Light"),
                ("com.obsproject.Yami.Rachni", "Rachni"),
            ]),
        },
        ThemeBase { id: "com.obsproject.System".into(), name: "System".into(), variants: Vec::new() },
    ];
    let found = obsr_core::theme::scan(&crate::paths::theme_dirs());
    for t in found.values().filter(|t| t.extends.is_none()) {
        if !bases.iter().any(|b| b.id == t.id) {
            bases.push(ThemeBase { id: t.id.clone(), name: if t.name.is_empty() { t.id.clone() } else { t.name.clone() }, variants: Vec::new() });
        }
    }
    for t in found.values() {
        if let Some(p) = &t.extends {
            if let Some(b) = bases.iter_mut().find(|b| &b.id == p) {
                if !b.variants.iter().any(|v| v.0 == t.id) {
                    b.variants.push((t.id.clone(), if t.name.is_empty() { t.id.clone() } else { t.name.clone() }));
                }
            }
        }
    }
    for b in &mut bases {
        b.variants.sort_by_key(|v| v.1.to_lowercase());
    }
    bases
}

/// Apply the theme: light/dark base plus the colors from the OBS theme
/// variables when the theme file is found.
pub fn apply_theme(ctx: &eframe::egui::Context, g: &GeneralSettings) {
    use eframe::egui::{Color32, Stroke, Visuals};
    ctx.set_theme(g.theme_preference());
    apply_font_density(ctx, g);
    let themes = obsr_core::theme::scan(&crate::paths::theme_dirs());
    if !themes.contains_key(&g.theme) {
        return;
    }
    let (vars, dark) = obsr_core::theme::resolved(&themes, &g.theme);
    let col = |n: &str| {
        obsr_core::theme::color(&vars, n)
            .map(|c| Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3]))
    };
    let mut v = if dark {
        Visuals::dark()
    } else {
        Visuals::light()
    };
    if let Some(c) = col("bg_window") {
        v.panel_fill = c;
        v.window_fill = c;
    }
    if let Some(c) = col("bg_base") {
        v.faint_bg_color = c;
    }
    if let Some(c) = col("input_bg").or_else(|| col("bg_preview")) {
        v.extreme_bg_color = c;
    }
    if let Some(c) = col("text") {
        v.override_text_color = Some(c);
    }
    let line = |n: &str| col(n).map(|c| Stroke::new(1.0, c));
    if let Some(c) = col("primary") {
        v.selection.bg_fill = c;
    }
    if let Some(l) = line("primary_light") {
        v.selection.stroke = l;
        v.hyperlink_color = l.color;
    }
    if let Some(c) = col("text_muted") {
        v.weak_text_color = Some(c);
    }
    v.text_edit_bg_color = col("input_bg");
    if let Some(c) = col("bg_preview") {
        v.code_bg_color = c;
    }
    v.window_corner_radius = 6.0.into();
    v.menu_corner_radius = 4.0.into();
    v.button_frame = true;
    v.slider_trailing_fill = true;
    // QPushButton / QComboBox / QLineEdit
    let w = &mut v.widgets;
    for (x, bg, border) in [
        (&mut w.inactive, "button_bg", "button_border"),
        (&mut w.hovered, "button_bg_hover", "button_border_hover"),
        (&mut w.active, "button_bg_down", "button_border"),
        (&mut w.open, "input_bg_focus", "input_border_focus"),
    ] {
        if let Some(c) = col(bg) {
            (x.weak_bg_fill, x.bg_fill) = (c, c);
        }
        if let Some(l) = line(border) {
            x.bg_stroke = l;
        }
        x.expansion = 0.0;
        x.corner_radius = 4.0.into();
    }
    if let Some(l) = line("border_color") {
        w.noninteractive.bg_stroke = l;
        v.window_stroke = l;
    }
    ctx.set_theme(if dark {
        eframe::egui::Theme::Dark
    } else {
        eframe::egui::Theme::Light
    });
    ctx.set_visuals_of(
        if dark {
            eframe::egui::Theme::Dark
        } else {
            eframe::egui::Theme::Light
        },
        v,
    );
}

/// OBSApp_Themes.cpp getPaddingForDensityId
pub fn padding_for_density(id: i32) -> f32 {
    match id {
        -2 => 0.25,
        -3 => 2.0,
        -5 => 6.0,
        _ => 4.0,
    }
}

/// Appearance FontScale / Density: Yami uses font_base = 1pt * obsFontScale
/// (10 = default) and padding_base = obsPadding, spacing = 2 + padding / 2.
fn apply_font_density(ctx: &eframe::egui::Context, g: &GeneralSettings) {
    use eframe::egui::{FontId, Style, TextStyle};
    let k = g.font_scale.clamp(8, 12) as f32 / 10.0;
    let pad = padding_for_density(g.density);
    let spacing = 2.0 + pad / 2.0;
    ctx.all_styles_mut(|st: &mut Style| {
        // 1 pt = 4/3 px; Qt sizes are em heights, as here
        let pt = |p: f32| p * 4.0 / 3.0;
        let base = Style::default();
        st.text_styles = base
            .text_styles
            .iter()
            .map(|(t, f)| {
                let size = match t {
                    TextStyle::Small => pt((8.0 * k).max(7.0)),
                    TextStyle::Heading => pt(15.0 * k),
                    _ => pt(10.0 * k),
                };
                (t.clone(), FontId::new(size, f.family.clone()))
            })
            .collect();
        st.spacing.item_spacing = eframe::egui::vec2(spacing * 2.0, spacing.clamp(2.0, 4.0));
        // input_height_base = max(font * 2.2 + padding * 2, 24)
        let height = (10.0 * k * 2.2 + pad * 2.0).max(24.0);
        st.spacing.button_padding = eframe::egui::vec2((6.0 + pad / 2.0).max(8.0), pad / 2.0 + 1.0);
        st.spacing.interact_size.y = height;
        st.spacing.icon_width = pad.max(2.0) + 12.0;
        st.spacing.combo_height = 400.0;
    });
}

impl GeneralSettings {
    pub fn theme_preference(&self) -> eframe::egui::ThemePreference {
        if self.theme.contains("System") {
            eframe::egui::ThemePreference::System
        } else if self.theme.contains("Light") {
            eframe::egui::ThemePreference::Light
        } else {
            eframe::egui::ThemePreference::Dark
        }
    }
}
