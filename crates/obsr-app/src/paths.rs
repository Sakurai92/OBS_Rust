//! Config locations and first-run import from OBS Studio.
//! Mirrors OBS' layout: <config>/basic/scenes/*.json, <config>/basic/profiles/<name>/basic.ini.

use obsr_core::profile::{Ini, Profile};
use obsr_core::SceneCollection;
use std::path::{Path, PathBuf};

#[derive(Clone)]
pub struct Paths {
    pub global_ini: PathBuf,
    pub collection_file: PathBuf,
    pub profile_dir: PathBuf,
}

fn appdata() -> PathBuf {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn obs_root() -> PathBuf {
    appdata().join("obs-studio")
}

/// OBS 31+ keeps [Basic] in user.ini, older versions in global.ini.
fn obs_current(root: &Path) -> (Option<String>, Option<String>) {
    for f in ["user.ini", "global.ini"] {
        if let Ok(ini) = Ini::load(&root.join(f)) {
            let coll = ini.get("Basic", "SceneCollectionFile").map(String::from);
            let prof = ini.get("Basic", "ProfileDir").map(String::from);
            if coll.is_some() || prof.is_some() {
                return (coll, prof);
            }
        }
    }
    (None, None)
}

impl Paths {
    /// %APPDATA%\\obs-rust
    pub fn root(&self) -> PathBuf {
        self.global_ini
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default()
    }

    pub fn profile_dir(&self) -> PathBuf {
        self.profile_dir.clone()
    }

    /// The profile's display name (basic.ini [General] Name, as OBS shows it).
    pub fn profile_name(&self) -> String {
        if let Ok(ini) = Ini::load(&self.profile_dir.join("basic.ini")) {
            if let Some(n) = ini.get("General", "Name") {
                return n.to_string();
            }
        }
        self.profile_dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    pub fn load_or_init() -> (Paths, SceneCollection, Profile, Option<String>) {
        let root = appdata().join("obs-rust");
        let gpath = root.join("global.ini");
        let mut note = None;
        let mut g = Ini::load(&gpath).unwrap_or_default();
        if g.get("Basic", "SceneCollectionFile").is_none() {
            // first run: import the current OBS collection + profile if OBS is installed
            let _ = std::fs::create_dir_all(root.join("basic/scenes"));
            let obs = obs_root();
            let (coll, prof) = obs_current(&obs);
            let coll = coll.unwrap_or_else(|| "Untitled".into());
            let prof = prof.unwrap_or_else(|| "Untitled".into());
            let src = obs.join("basic/scenes").join(format!("{coll}.json"));
            let dst = root.join("basic/scenes").join(format!("{coll}.json"));
            if src.exists() && std::fs::copy(&src, &dst).is_ok() {
                note = Some(format!(
                    "OBS のシーンコレクション「{coll}」を読み込みました"
                ));
            }
            let pdst = root.join("basic/profiles").join(&prof);
            let _ = std::fs::create_dir_all(&pdst);
            for f in ["basic.ini", "service.json"] {
                let s = obs.join("basic/profiles").join(&prof).join(f);
                if s.exists() {
                    let _ = std::fs::copy(&s, pdst.join(f));
                }
            }
            g.set("Basic", "SceneCollectionFile", &coll);
            g.set("Basic", "ProfileDir", &prof);
            let _ = std::fs::create_dir_all(&root);
            let _ = std::fs::write(&gpath, g.to_string());
        }
        let coll = g
            .get("Basic", "SceneCollectionFile")
            .unwrap_or("Untitled")
            .to_string();
        let prof = g
            .get("Basic", "ProfileDir")
            .unwrap_or("Untitled")
            .to_string();
        let paths = Paths {
            collection_file: root.join("basic/scenes").join(format!("{coll}.json")),
            profile_dir: root.join("basic/profiles").join(&prof),
            global_ini: gpath.clone(),
        };
        let collection = match SceneCollection::load(&paths.collection_file) {
            Ok(c) => c,
            Err(e) => {
                if paths.collection_file.exists() {
                    note = Some(format!("シーンコレクションを読めませんでした: {e}"));
                }
                let mut c = SceneCollection::new_default(&coll);
                c.global_audio.push(("DesktopAudioDevice1".into(), {
                    let mut s = obsr_core::Source::new("wasapi_output_capture", "デスクトップ音声");
                    s.settings.insert("device_id".into(), "default".into());
                    s
                }));
                c.global_audio.push(("AuxAudioDevice1".into(), {
                    let mut s = obsr_core::Source::new("wasapi_input_capture", "マイク");
                    s.settings.insert("device_id".into(), "default".into());
                    s
                }));
                c
            }
        };
        let mut profile = paths.load_profile();
        paths.apply_new_defaults(&mut profile);
        (paths, collection, profile, note)
    }

    /// One-time update of an existing profile to this version's defaults:
    /// HDR (Rec. 2100 PQ, P010), HEVC, 50,000 kbps. Only with an NVIDIA GPU
    /// (HDR needs HEVC/AV1; NVENC is the encoder that does it on the GPU here).
    pub fn apply_new_defaults(&self, p: &mut Profile) {
        let mut g = Ini::load(&self.global_ini).unwrap_or_default();
        if g.get("OBS_Rust", "Defaults202612") == Some("true") {
            return;
        }
        g.set("OBS_Rust", "Defaults202612", "true");
        let _ = std::fs::write(&self.global_ini, g.to_string());
        p.video_bitrate_kbps = obsr_core::profile::DEFAULT_VBITRATE;
        if obsr_win::nvenc::available().is_ok() {
            p.color_space = obsr_core::profile::DEFAULT_COLOR_SPACE.into();
            p.color_format = obsr_core::profile::DEFAULT_COLOR_FORMAT.into();
            let hevc = |e: &str, adv: bool| -> String {
                match e {
                    "nvenc_av1" | "obs_nvenc_av1_tex" => e.into(),
                    _ if adv => "obs_nvenc_hevc_tex".into(),
                    _ => "nvenc_hevc".into(),
                }
            };
            let adv = p.output_mode == "Advanced";
            p.stream_encoder = hevc(&p.stream_encoder, adv);
            if p.rec_encoder != "none" {
                p.rec_encoder = hevc(&p.rec_encoder, adv);
            }
            if p.rec.encoder != "none" {
                p.rec.encoder = hevc(&p.rec.encoder, true);
            }
        } else {
            // no NVIDIA GPU: HDR needs a HEVC/AV1 encoder, stay SDR with x264
            p.color_space = "709".into();
            p.color_format = "NV12".into();
            for e in [&mut p.stream_encoder, &mut p.rec_encoder] {
                if e.starts_with("nvenc") {
                    *e = "x264".into();
                } else if e.starts_with("obs_nvenc") {
                    *e = "obs_x264".into();
                }
            }
        }
        let _ = self.save_profile(p);
    }

    pub fn load_profile(&self) -> Profile {
        let ini = Ini::load(&self.profile_dir.join("basic.ini")).unwrap_or_default();
        let svc = std::fs::read_to_string(self.profile_dir.join("service.json"))
            .ok()
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok());
        let mut p = Profile::from_ini(&ini, svc.as_ref());
        if let Some(v) = std::fs::read_to_string(self.profile_dir.join("streamEncoder.json"))
            .ok()
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        {
            p.read_encoder_json(&v);
        }
        if let Some(v) = std::fs::read_to_string(self.profile_dir.join("recordEncoder.json"))
            .ok()
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        {
            p.rec.read_json(&v);
        }
        if !p.stream_service.is_empty() && (p.stream_server == "auto" || p.stream_server.is_empty())
        {
            p.stream_server = crate::services::resolve_url(&p.stream_service, &p.stream_server);
        }
        p
    }

    pub fn save_profile(&self, p: &Profile) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.profile_dir)?;
        let path = self.profile_dir.join("basic.ini");
        let mut ini = Ini::load(&path).unwrap_or_default();
        p.write_ini(&mut ini);
        std::fs::write(&path, ini.to_string())?;
        std::fs::write(
            self.profile_dir.join("streamEncoder.json"),
            serde_json::to_string_pretty(&p.encoder_json()).unwrap(),
        )?;
        if p.output_mode == "Advanced" && p.rec.encoder != "none" {
            std::fs::write(
                self.profile_dir.join("recordEncoder.json"),
                serde_json::to_string_pretty(&p.rec.json()).unwrap(),
            )?;
        }
        let svc = if p.stream_service.is_empty() {
            serde_json::json!({
                "type": "rtmp_custom",
                "settings": {"server": p.stream_server, "key": p.stream_key,
                    "use_auth": p.use_auth, "username": p.auth_user, "password": p.auth_pass}
            })
        } else {
            serde_json::json!({
                "type": "rtmp_common",
                "settings": {"service": p.stream_service, "server": p.stream_server,
                    "key": p.stream_key, "bwtest": p.bwtest}
            })
        };
        std::fs::write(
            self.profile_dir.join("service.json"),
            serde_json::to_string_pretty(&svc).unwrap(),
        )
    }

    /// [General] LastVersion: the version that ran last (for "新機能")
    pub fn last_version(&self) -> Option<String> {
        Ini::load(&self.global_ini)
            .ok()
            .and_then(|i| i.get("General", "LastVersion").map(String::from))
    }

    pub fn set_last_version(&self, v: &str) {
        let mut ini = Ini::load(&self.global_ini).unwrap_or_default();
        ini.set("General", "LastVersion", v);
        let _ = std::fs::write(&self.global_ini, ini.to_string());
    }

    /// Updater: release tag the user chose to skip ([General] SkipUpdateVersion)
    pub fn skipped_update(&self) -> Option<String> {
        Ini::load(&self.global_ini)
            .ok()
            .and_then(|i| i.get("General", "SkipUpdateVersion").map(String::from))
            .filter(|s| !s.is_empty())
    }

    pub fn skip_update(&self, tag: &str) {
        let mut ini = Ini::load(&self.global_ini).unwrap_or_default();
        ini.set("General", "SkipUpdateVersion", tag);
        let _ = std::fs::write(&self.global_ini, ini.to_string());
    }

    /// [Video] AdapterIdx (user config in OBS 31+)
    pub fn load_adapter(&self) -> u32 {
        Ini::load(&self.global_ini)
            .ok()
            .and_then(|i| i.get_u32("Video", "AdapterIdx"))
            .unwrap_or(0)
    }

    pub fn save_adapter(&self, idx: u32) {
        let mut ini = Ini::load(&self.global_ini).unwrap_or_default();
        ini.set("Video", "AdapterIdx", idx);
        let _ = std::fs::write(&self.global_ini, ini.to_string());
    }

    /// Hotkey bindings (action id -> combo), stored in global.ini [Hotkeys].
    pub fn load_hotkeys(&self) -> Vec<(String, String)> {
        Ini::load(&self.global_ini)
            .ok()
            .and_then(|i| i.sections.get("Hotkeys").cloned())
            .map(|m| m.into_iter().collect())
            .unwrap_or_default()
    }

    pub fn save_hotkeys(&self, binds: &[(String, String)]) {
        let mut ini = Ini::load(&self.global_ini).unwrap_or_default();
        ini.sections.remove("Hotkeys");
        for (k, v) in binds {
            if !v.trim().is_empty() {
                ini.set("Hotkeys", k, v.trim());
            }
        }
        let _ = std::fs::write(&self.global_ini, ini.to_string());
    }

    // ---------------------------------------------------------- collections

    fn scenes_dir(&self) -> PathBuf {
        self.root().join("basic").join("scenes")
    }

    pub fn profiles_dir(&self) -> PathBuf {
        self.root().join("basic").join("profiles")
    }

    /// (display name, file stem) of every scene collection, sorted by name.
    pub fn list_collections(&self) -> Vec<(String, String)> {
        let mut v: Vec<(String, String)> = std::fs::read_dir(self.scenes_dir())
            .map(|rd| {
                rd.flatten()
                    .filter_map(|e| {
                        let p = e.path();
                        if p.extension().and_then(|x| x.to_str()) != Some("json") {
                            return None;
                        }
                        let stem = p.file_stem()?.to_string_lossy().into_owned();
                        let name = std::fs::read_to_string(&p)
                            .ok()
                            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
                            .and_then(|v| v.get("name").and_then(|n| n.as_str()).map(String::from))
                            .unwrap_or_else(|| stem.clone());
                        Some((name, stem))
                    })
                    .collect()
            })
            .unwrap_or_default();
        v.sort();
        v
    }

    pub fn collection_stem(&self) -> String {
        self.collection_file
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    /// Use another collection file (global.ini [Basic] SceneCollectionFile).
    pub fn set_collection(&mut self, stem: &str, name: &str) {
        self.collection_file = self.scenes_dir().join(format!("{stem}.json"));
        let mut g = Ini::load(&self.global_ini).unwrap_or_default();
        g.set("Basic", "SceneCollectionFile", stem);
        g.set("Basic", "SceneCollection", name);
        let _ = std::fs::write(&self.global_ini, g.to_string());
    }

    /// A free file stem for a new collection / profile (OBS GetUnusedSceneCollectionFile).
    pub fn unused_stem(dir: &Path, name: &str, ext: &str) -> String {
        let base: String = name
            .chars()
            .map(|c| if "\\/:*?\"<>|".contains(c) { '_' } else { c })
            .collect();
        let base = if base.trim().is_empty() {
            "Untitled".to_string()
        } else {
            base
        };
        let exists = |s: &str| dir.join(format!("{s}{ext}")).exists();
        if !exists(&base) {
            return base;
        }
        (2..)
            .map(|i| format!("{base} {i}"))
            .find(|s| !exists(s))
            .unwrap()
    }

    pub fn new_collection_stem(&self, name: &str) -> String {
        let _ = std::fs::create_dir_all(self.scenes_dir());
        Self::unused_stem(&self.scenes_dir(), name, ".json")
    }

    pub fn collection_path(&self, stem: &str) -> PathBuf {
        self.scenes_dir().join(format!("{stem}.json"))
    }

    pub fn remove_collection(&self, stem: &str) {
        let _ = std::fs::remove_file(self.collection_path(stem));
    }

    // ---------------------------------------------------------- profiles

    /// (display name, directory name) of every profile.
    pub fn list_profiles(&self) -> Vec<(String, String)> {
        let mut v: Vec<(String, String)> = std::fs::read_dir(self.profiles_dir())
            .map(|rd| {
                rd.flatten()
                    .filter(|e| e.path().is_dir())
                    .map(|e| {
                        let dir = e.file_name().to_string_lossy().into_owned();
                        let name = Ini::load(&e.path().join("basic.ini"))
                            .ok()
                            .and_then(|i| i.get("General", "Name").map(String::from))
                            .unwrap_or_else(|| dir.clone());
                        (name, dir)
                    })
                    .collect()
            })
            .unwrap_or_default();
        v.sort();
        v
    }

    pub fn set_profile(&mut self, dir: &str) {
        self.profile_dir = self.profiles_dir().join(dir);
        let mut g = Ini::load(&self.global_ini).unwrap_or_default();
        g.set("Basic", "ProfileDir", dir);
        g.set("Basic", "Profile", self.profile_name());
        let _ = std::fs::write(&self.global_ini, g.to_string());
    }

    /// Create a profile directory (copying `from` when duplicating) named `name`.
    pub fn create_profile(&self, name: &str, from: Option<&Path>) -> String {
        let _ = std::fs::create_dir_all(self.profiles_dir());
        let dir = Self::unused_stem(&self.profiles_dir(), name, "");
        let path = self.profiles_dir().join(&dir);
        let _ = std::fs::create_dir_all(&path);
        if let Some(src) = from {
            if let Ok(rd) = std::fs::read_dir(src) {
                for e in rd.flatten() {
                    if e.path().is_file() {
                        let _ = std::fs::copy(e.path(), path.join(e.file_name()));
                    }
                }
            }
        }
        let ini_path = path.join("basic.ini");
        let mut ini = Ini::load(&ini_path).unwrap_or_default();
        ini.set("General", "Name", name);
        let _ = std::fs::write(&ini_path, ini.to_string());
        dir
    }

    pub fn rename_profile(&self, dir: &str, name: &str) {
        let ini_path = self.profiles_dir().join(dir).join("basic.ini");
        let mut ini = Ini::load(&ini_path).unwrap_or_default();
        ini.set("General", "Name", name);
        let _ = std::fs::write(&ini_path, ini.to_string());
    }

    pub fn remove_profile(&self, dir: &str) {
        let _ = std::fs::remove_dir_all(self.profiles_dir().join(dir));
    }

    pub fn profile_dir_name(&self) -> String {
        self.profile_dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    /// obs-websocket server settings, stored in global.ini [OBSWebSocket]
    /// (OBS keeps them in plugin_config/obs-websocket/config.json).
    pub fn load_websocket(&self) -> WebSocketConfig {
        let ini = Ini::load(&self.global_ini).unwrap_or_default();
        let mut c = WebSocketConfig::default();
        if let Some(v) = ini.get("OBSWebSocket", "ServerEnabled") {
            c.enabled = v == "true";
        }
        if let Some(v) = ini
            .get("OBSWebSocket", "ServerPort")
            .and_then(|v| v.parse().ok())
        {
            c.port = v;
        }
        if let Some(v) = ini.get("OBSWebSocket", "AuthRequired") {
            c.auth = v == "true";
        }
        if let Some(v) = ini.get("OBSWebSocket", "ServerPassword") {
            c.password = v.to_string();
        }
        c
    }

    pub fn save_websocket(&self, c: &WebSocketConfig) {
        let mut ini = Ini::load(&self.global_ini).unwrap_or_default();
        ini.set("OBSWebSocket", "ServerEnabled", c.enabled);
        ini.set("OBSWebSocket", "ServerPort", c.port);
        ini.set("OBSWebSocket", "AuthRequired", c.auth);
        ini.set("OBSWebSocket", "ServerPassword", &c.password);
        let _ = std::fs::write(&self.global_ini, ini.to_string());
    }

    /// Settings → General, stored in global.ini [BasicWindow] with OBS' keys.
    pub fn load_general(&self) -> GeneralSettings {
        let ini = Ini::load(&self.global_ini).unwrap_or_default();
        let mut g = GeneralSettings::default();
        let b = |k: &str, d: bool| ini.get("BasicWindow", k).map(|v| v == "true").unwrap_or(d);
        g.open_stats_on_startup = b("OpenStatsOnStartup", g.open_stats_on_startup);
        g.hide_from_capture = b("HideOBSWindowsFromCapture", g.hide_from_capture);
        g.warn_start_stream = b("WarnBeforeStartingStream", g.warn_start_stream);
        g.warn_stop_stream = b("WarnBeforeStoppingStream", g.warn_stop_stream);
        g.warn_stop_record = b("WarnBeforeStoppingRecord", g.warn_stop_record);
        g.record_when_streaming = b("RecordWhenStreaming", g.record_when_streaming);
        g.keep_recording = b("KeepRecordingWhenStreamStops", g.keep_recording);
        g.replay_when_streaming = b("ReplayBufferWhileStreaming", g.replay_when_streaming);
        g.keep_replay = b("KeepReplayBufferStreamStops", g.keep_replay);
        g.snapping = b("SnappingEnabled", g.snapping);
        g.screen_snapping = b("ScreenSnapping", g.screen_snapping);
        g.source_snapping = b("SourceSnapping", g.source_snapping);
        g.center_snapping = b("CenterSnapping", g.center_snapping);
        if let Some(v) = ini
            .get("BasicWindow", "SnapDistance")
            .and_then(|v| v.parse().ok())
        {
            g.snap_distance = v;
        }
        g.projector_on_top = b("ProjectorAlwaysOnTop", g.projector_on_top);
        g.swap_scenes = b("SwapScenesMode", g.swap_scenes);
        g.python_path = ini.get("Python", "Path64bit").unwrap_or("").to_string();
        g.priority = ini
            .get("General", "ProcessPriority")
            .unwrap_or("Normal")
            .to_string();
        if let Some(v) = ini
            .get("BasicWindow", "ExtraBrowserDocks")
            .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok())
        {
            g.browser_docks = v
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|d| {
                            let s = |k: &str| {
                                d.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string()
                            };
                            (!s("url").is_empty()).then(|| (s("title"), s("url"), s("uuid")))
                        })
                        .collect()
                })
                .unwrap_or_default();
        }
        if let Some(t) = ini.get("Appearance", "Theme") {
            g.theme = t.to_string();
        }
        let gb = |sec: &str, k: &str, d: bool| {
            ini.get(sec, k)
                .map(|v| v == "true" || v == "1")
                .unwrap_or(d)
        };
        let gi =
            |sec: &str, k: &str, d: i32| ini.get(sec, k).and_then(|v| v.parse().ok()).unwrap_or(d);
        let gs = |sec: &str, k: &str, d: &str| ini.get(sec, k).unwrap_or(d).to_string();
        let bw = "BasicWindow";
        g.sys_tray = gb(bw, "SysTrayEnabled", g.sys_tray);
        g.sys_tray_when_started = gb(bw, "SysTrayWhenStarted", g.sys_tray_when_started);
        g.sys_tray_minimize = gb(bw, "SysTrayMinimizeToTray", g.sys_tray_minimize);
        g.overflow_always = gb(bw, "OverflowAlwaysVisible", g.overflow_always);
        g.overflow_hidden = gb(bw, "OverflowHidden", g.overflow_hidden);
        g.overflow_selection_hidden =
            gb(bw, "OverflowSelectionHidden", g.overflow_selection_hidden);
        g.safe_areas = gb(bw, "ShowSafeAreas", g.safe_areas);
        g.spacing_helpers = gb(bw, "SpacingHelpersEnabled", g.spacing_helpers);
        g.transition_on_dblclick = gb(bw, "TransitionOnDoubleClick", g.transition_on_dblclick);
        g.portrait_layout = gb(bw, "StudioPortraitLayout", g.portrait_layout);
        g.studio_labels = gb(bw, "StudioModeLabels", g.studio_labels);
        g.mv_mouse_switch = gb(bw, "MultiviewMouseSwitch", g.mv_mouse_switch);
        g.mv_draw_names = gb(bw, "MultiviewDrawNames", g.mv_draw_names);
        g.mv_draw_areas = gb(bw, "MultiviewDrawAreas", g.mv_draw_areas);
        g.mv_layout = gi(bw, "MultiviewLayout", 0);
        g.hide_projector_cursor = gb(bw, "HideProjectorCursor", false);
        g.save_projectors = gb(bw, "SaveProjectors", false);
        g.close_projectors = gb(bw, "CloseExistingProjectors", false);
        g.auto_collection_search = gb("General", "AutomaticCollectionSearch", true);
        g.auto_updates = gb("General", "EnableAutoUpdates", true);
        g.update_branch = gs("General", "UpdateBranch", "stable");
        g.font_scale = gi("Appearance", "FontScale", 10).clamp(5, 20);
        g.density = gi("Appearance", "Density", 1);
        g.disable_ducking = gb("Audio", "DisableAudioDucking", true);
        g.low_latency_audio = gb("Audio", "LowLatencyAudioBuffering", false);
        g.a11y_override = gb("Accessibility", "OverrideColors", false);
        g.a11y_preset = gi("Accessibility", "ColorPreset", 0);
        g.a11y_colors = match g.a11y_preset {
            1 => A11Y_COLORBLIND,
            99 => {
                let mut c = A11Y_DEFAULT;
                for (i, k) in A11Y_KEYS.iter().enumerate() {
                    c[i] = gi("Accessibility", k, c[i] as i32) as u32 & 0xFFFFFF;
                }
                c
            }
            _ => A11Y_DEFAULT,
        };
        g.confirm_exit = gb("General", "ConfirmOnExit", true);
        g.hotkey_focus = gs("General", "HotkeyFocusType", "NeverDisableHotkeys");
        g.browser_hwaccel = gb("General", "BrowserHWAccel", true);
        g.renderer = gs("Video", "Renderer", "Direct3D 11");
        g.scene_grid = gb(bw, "gridMode", false);
        g.side_docks = gb(bw, "SideDocks", false);
        g.hdr_preview = gb(bw, "HdrPreview", true);
        g
    }

    pub fn save_general(&self, g: &GeneralSettings) {
        let mut ini = Ini::load(&self.global_ini).unwrap_or_default();
        let mut set =
            |k: &str, v: bool| ini.set("BasicWindow", k, if v { "true" } else { "false" });
        set("OpenStatsOnStartup", g.open_stats_on_startup);
        set("HideOBSWindowsFromCapture", g.hide_from_capture);
        set("WarnBeforeStartingStream", g.warn_start_stream);
        set("WarnBeforeStoppingStream", g.warn_stop_stream);
        set("WarnBeforeStoppingRecord", g.warn_stop_record);
        set("RecordWhenStreaming", g.record_when_streaming);
        set("KeepRecordingWhenStreamStops", g.keep_recording);
        set("ReplayBufferWhileStreaming", g.replay_when_streaming);
        set("KeepReplayBufferStreamStops", g.keep_replay);
        set("SnappingEnabled", g.snapping);
        set("ScreenSnapping", g.screen_snapping);
        set("SourceSnapping", g.source_snapping);
        set("CenterSnapping", g.center_snapping);
        set("ProjectorAlwaysOnTop", g.projector_on_top);
        set("SwapScenesMode", g.swap_scenes);
        ini.set("Python", "Path64bit", &g.python_path);
        ini.set("General", "ProcessPriority", &g.priority);
        let docks: Vec<serde_json::Value> = g
            .browser_docks
            .iter()
            .map(|(t, u, id)| serde_json::json!({"title": t, "url": u, "uuid": id}))
            .collect();
        ini.set(
            "BasicWindow",
            "ExtraBrowserDocks",
            serde_json::Value::Array(docks).to_string(),
        );
        ini.set("BasicWindow", "SnapDistance", g.snap_distance);
        ini.set("Appearance", "Theme", &g.theme);
        let mut sb =
            |sec: &str, k: &str, v: bool| ini.set(sec, k, if v { "true" } else { "false" });
        let bw = "BasicWindow";
        sb(bw, "SysTrayEnabled", g.sys_tray);
        sb(bw, "SysTrayWhenStarted", g.sys_tray_when_started);
        sb(bw, "SysTrayMinimizeToTray", g.sys_tray_minimize);
        sb(bw, "OverflowAlwaysVisible", g.overflow_always);
        sb(bw, "OverflowHidden", g.overflow_hidden);
        sb(bw, "OverflowSelectionHidden", g.overflow_selection_hidden);
        sb(bw, "ShowSafeAreas", g.safe_areas);
        sb(bw, "SpacingHelpersEnabled", g.spacing_helpers);
        sb(bw, "TransitionOnDoubleClick", g.transition_on_dblclick);
        sb(bw, "StudioPortraitLayout", g.portrait_layout);
        sb(bw, "StudioModeLabels", g.studio_labels);
        sb(bw, "MultiviewMouseSwitch", g.mv_mouse_switch);
        sb(bw, "MultiviewDrawNames", g.mv_draw_names);
        sb(bw, "MultiviewDrawAreas", g.mv_draw_areas);
        sb(bw, "HideProjectorCursor", g.hide_projector_cursor);
        sb(bw, "SaveProjectors", g.save_projectors);
        sb(bw, "CloseExistingProjectors", g.close_projectors);
        sb(bw, "gridMode", g.scene_grid);
        sb(bw, "SideDocks", g.side_docks);
        sb(bw, "HdrPreview", g.hdr_preview);
        sb(
            "General",
            "AutomaticCollectionSearch",
            g.auto_collection_search,
        );
        sb("General", "EnableAutoUpdates", g.auto_updates);
        sb("Audio", "DisableAudioDucking", g.disable_ducking);
        sb("Audio", "LowLatencyAudioBuffering", g.low_latency_audio);
        sb("Accessibility", "OverrideColors", g.a11y_override);
        sb("General", "ConfirmOnExit", g.confirm_exit);
        sb("General", "BrowserHWAccel", g.browser_hwaccel);
        ini.set(bw, "MultiviewLayout", g.mv_layout);
        ini.set("General", "UpdateBranch", &g.update_branch);
        ini.set("Appearance", "FontScale", g.font_scale);
        ini.set("Appearance", "Density", g.density);
        ini.set("Accessibility", "ColorPreset", g.a11y_preset);
        for (i, k) in A11Y_KEYS.iter().enumerate() {
            ini.set("Accessibility", k, g.a11y_colors[i] | 0xFF00_0000);
        }
        ini.set("General", "HotkeyFocusType", &g.hotkey_focus);
        ini.set("Video", "Renderer", &g.renderer);
        let _ = std::fs::write(&self.global_ini, ini.to_string());
    }

    pub fn save_collection(&self, c: &SceneCollection) {
        if let Some(d) = self.collection_file.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        if let Err(e) = c.save(&self.collection_file) {
            log::error!("save collection: {e}");
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct WebSocketConfig {
    pub enabled: bool,
    pub port: u16,
    pub auth: bool,
    pub password: String,
}

impl Default for WebSocketConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            port: 4455,
            auth: true,
            password: String::new(),
        }
    }
}

/// OBS' Settings → General options (same defaults as OBS).
#[derive(Clone, Debug, PartialEq)]
pub struct GeneralSettings {
    pub open_stats_on_startup: bool,
    pub hide_from_capture: bool,
    pub warn_start_stream: bool,
    pub warn_stop_stream: bool,
    pub warn_stop_record: bool,
    pub record_when_streaming: bool,
    pub keep_recording: bool,
    pub replay_when_streaming: bool,
    pub keep_replay: bool,
    pub snapping: bool,
    pub snap_distance: f32,
    pub screen_snapping: bool,
    pub source_snapping: bool,
    pub center_snapping: bool,
    pub projector_on_top: bool,
    /// OBS theme id ([Appearance] Theme), e.g. com.obsproject.Yami.Grey
    pub theme: String,
    /// QuickTransitions.SwapScenes ([BasicWindow] SwapScenesMode)
    pub swap_scenes: bool,
    /// Custom browser docks ([BasicWindow] ExtraBrowserDocks): (title, url, uuid)
    pub browser_docks: Vec<(String, String, String)>,
    /// スクリプト → Python 設定 ([Python] Path64bit)
    pub python_path: String,
    /// [General] ProcessPriority: High / AboveNormal / Normal / BelowNormal / Idle
    pub priority: String,
    // ---- the rest of OBS' general/appearance/audio/accessibility/advanced options
    pub sys_tray: bool,
    pub sys_tray_when_started: bool,
    pub sys_tray_minimize: bool,
    pub overflow_always: bool,
    pub overflow_hidden: bool,
    pub overflow_selection_hidden: bool,
    pub safe_areas: bool,
    pub spacing_helpers: bool,
    pub transition_on_dblclick: bool,
    pub portrait_layout: bool,
    pub studio_labels: bool,
    pub mv_mouse_switch: bool,
    pub mv_draw_names: bool,
    pub mv_draw_areas: bool,
    /// MultiviewLayout (OBS enum: 0 horizontal top, 1 horizontal bottom, 2 vertical left,
    /// 3 vertical right, 4 18 scenes, 5 24 scenes, 6/7/8/9 4/9/16/25 scenes only)
    pub mv_layout: i32,
    pub hide_projector_cursor: bool,
    pub save_projectors: bool,
    pub close_projectors: bool,
    pub auto_collection_search: bool,
    pub auto_updates: bool,
    pub update_branch: String,
    /// [Appearance] FontScale (10 = 100%) / Density (OBS button id)
    pub font_scale: i32,
    pub density: i32,
    /// [Audio] DisableAudioDucking / LowLatencyAudioBuffering
    pub disable_ducking: bool,
    pub low_latency_audio: bool,
    /// [Accessibility] OverrideColors / ColorPreset (0 default, 1 colour blind, 99 custom)
    /// and the 9 colours (0xAABBGGRR like OBS)
    pub a11y_override: bool,
    pub a11y_preset: i32,
    pub a11y_colors: [u32; 9],
    /// [General] ConfirmOnExit / HotkeyFocusType / BrowserHWAccel, [Video] Renderer
    pub confirm_exit: bool,
    pub hotkey_focus: String,
    pub browser_hwaccel: bool,
    pub renderer: String,
    /// [BasicWindow] gridMode (scene list as a grid) / SideDocks (full-height docks)
    pub scene_grid: bool,
    pub side_docks: bool,
    /// HDR preview window on HDR canvases
    pub hdr_preview: bool,
}

/// OBS' accessibility colour keys in [Accessibility] (same order as `a11y_colors`).
pub const A11Y_KEYS: [&str; 9] = [
    "SelectRed",
    "SelectGreen",
    "SelectBlue",
    "MixerGreen",
    "MixerYellow",
    "MixerRed",
    "MixerGreenActive",
    "MixerYellowActive",
    "MixerRedActive",
];

/// Default and colour-blind presets (OBSBasicSettings_A11y.cpp), 0xBBGGRR.
pub const A11Y_DEFAULT: [u32; 9] = [
    0x0000FF, 0x00FF00, 0xFF7F00, 0x267f26, 0x267f7f, 0x26267f, 0x4cff4c, 0x4cffff, 0x4c4cff,
];
pub const A11Y_COLORBLIND: [u32; 9] = [
    0x3349F9, 0xFF56C9, 0xB09B44, 0x4A1A60, 0x1F2C97, 0x675B28, 0x742E94, 0x3349F9, 0xBEAC63,
];

impl Default for GeneralSettings {
    fn default() -> Self {
        Self {
            open_stats_on_startup: false,
            hide_from_capture: false,
            warn_start_stream: false,
            warn_stop_stream: false,
            warn_stop_record: false,
            record_when_streaming: false,
            keep_recording: false,
            replay_when_streaming: false,
            keep_replay: false,
            snapping: true,
            snap_distance: 5.0,
            screen_snapping: true,
            source_snapping: true,
            center_snapping: false,
            projector_on_top: false,
            theme: "com.obsproject.Yami.Original".into(),
            swap_scenes: true,
            browser_docks: Vec::new(),
            python_path: String::new(),
            priority: "Normal".into(),
            sys_tray: true,
            sys_tray_when_started: false,
            sys_tray_minimize: false,
            overflow_always: false,
            overflow_hidden: false,
            overflow_selection_hidden: false,
            safe_areas: false,
            spacing_helpers: true,
            transition_on_dblclick: true,
            portrait_layout: false,
            studio_labels: true,
            mv_mouse_switch: true,
            mv_draw_names: true,
            mv_draw_areas: true,
            mv_layout: 0,
            hide_projector_cursor: false,
            save_projectors: false,
            close_projectors: false,
            auto_collection_search: true,
            auto_updates: true,
            update_branch: "stable".into(),
            font_scale: 10,
            density: 1,
            disable_ducking: true,
            low_latency_audio: false,
            a11y_override: false,
            a11y_preset: 0,
            a11y_colors: A11Y_DEFAULT,
            confirm_exit: true,
            hotkey_focus: "NeverDisableHotkeys".into(),
            browser_hwaccel: true,
            renderer: "Direct3D 11".into(),
            scene_grid: false,
            side_docks: false,
            hdr_preview: true,
        }
    }
}
