//! Config locations and first-run import from OBS Studio.
//! Mirrors OBS' layout: <config>/basic/scenes/*.json, <config>/basic/profiles/<name>/basic.ini.

use obsr_core::profile::{Ini, Profile};
use obsr_core::SceneCollection;
use std::path::{Path, PathBuf};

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
        let profile = paths.load_profile();
        (paths, collection, profile, note)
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
        if !p.stream_service.is_empty() && (p.stream_server == "auto" || p.stream_server.is_empty())
        {
            p.stream_server = crate::services::resolve_url(&p.stream_service, &p.stream_server);
        }
        p
    }

    pub fn save_profile(&self, p: &Profile, encoder_id: &str) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.profile_dir)?;
        let path = self.profile_dir.join("basic.ini");
        let mut ini = Ini::load(&path).unwrap_or_default();
        p.write_ini(&mut ini);
        ini.set("SimpleOutput", "StreamEncoder", encoder_id);
        ini.set("SimpleOutput", "RecEncoder", encoder_id);
        std::fs::write(&path, ini.to_string())?;
        std::fs::write(
            self.profile_dir.join("streamEncoder.json"),
            serde_json::to_string_pretty(&p.encoder_json()).unwrap(),
        )?;
        let svc = if p.stream_service.is_empty() {
            serde_json::json!({
                "type": "rtmp_custom",
                "settings": {"server": p.stream_server, "key": p.stream_key, "use_auth": false}
            })
        } else {
            serde_json::json!({
                "type": "rtmp_common",
                "settings": {"service": p.stream_service, "server": p.stream_server, "key": p.stream_key}
            })
        };
        std::fs::write(
            self.profile_dir.join("service.json"),
            serde_json::to_string_pretty(&svc).unwrap(),
        )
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

    fn profiles_dir(&self) -> PathBuf {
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
}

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
        }
    }
}
