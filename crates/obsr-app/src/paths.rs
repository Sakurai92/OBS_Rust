//! Config locations and first-run import from OBS Studio.
//! Mirrors OBS' layout: <config>/basic/scenes/*.json, <config>/basic/profiles/<name>/basic.ini.

use obsr_core::profile::{Ini, Profile};
use obsr_core::SceneCollection;
use std::path::{Path, PathBuf};

pub struct Paths {
    pub collection_file: PathBuf,
    pub profile_dir: PathBuf,
}

pub fn rust_root() -> PathBuf {
    obsr_core::config_root().join("obs-rust")
}

fn set_global(key: &str, val: &str) {
    let gpath = rust_root().join("global.ini");
    let mut g = Ini::load(&gpath).unwrap_or_default();
    g.set("Basic", key, val);
    let _ = std::fs::write(&gpath, g.to_string());
}

/// Characters OBS replaces when turning a name into a file name.
pub fn safe_file_name(name: &str) -> String {
    name.chars()
        .map(|c| if "\\/:*?\"<>|".contains(c) { '_' } else { c })
        .collect()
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
    pub fn load_or_init() -> (Paths, SceneCollection, Profile, Option<String>) {
        let root = rust_root();
        let gpath = root.join("global.ini");
        let mut note = None;
        let mut g = Ini::load(&gpath).unwrap_or_default();
        if g.get("Basic", "SceneCollectionFile").is_none() {
            // first run: import the current OBS collection + profile if OBS is installed
            let _ = std::fs::create_dir_all(root.join("basic/scenes"));
            let obs = obs_root();
            // portable mode starts with its own, empty configuration
            let portable = obsr_core::config_root() != appdata();
            let (coll, prof) = if portable { (None, None) } else { obs_current(&obs) };
            let coll = coll.unwrap_or_else(|| "Untitled".into());
            let prof = prof.unwrap_or_else(|| "Untitled".into());
            let src = obs.join("basic/scenes").join(format!("{coll}.json"));
            let dst = root.join("basic/scenes").join(format!("{coll}.json"));
            if !portable && src.exists() && std::fs::copy(&src, &dst).is_ok() {
                note = Some(format!(
                    "OBS のシーンコレクション「{coll}」を読み込みました"
                ));
            }
            let pdst = root.join("basic/profiles").join(&prof);
            let _ = std::fs::create_dir_all(&pdst);
            for f in ["basic.ini", "service.json"] {
                let s = obs.join("basic/profiles").join(&prof).join(f);
                if !portable && s.exists() {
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
        // InitBasicConfigDefaults2: simple-mode encoders default to NVENC when
        // an NVIDIA encoder is present, x264 otherwise
        if p.output_mode != "Advanced" && ini.get("SimpleOutput", "StreamEncoder").is_none() {
            let nv = obsr_win::mf_encode::h264_encoders()
                .iter()
                .any(|(n, hw)| *hw && n.to_ascii_uppercase().contains("NVIDIA"));
            let d = if nv { "nvenc" } else { "x264" };
            p.stream_encoder = d.into();
            if ini.get("SimpleOutput", "RecEncoder").is_none() {
                p.rec_encoder = d.into();
            }
        }
        let enc = |f: &str| {
            std::fs::read_to_string(self.profile_dir.join(f))
                .ok()
                .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
                .map(|v| obsr_core::profile::EncoderTuning::from_json(&v))
        };
        p.stream_tuning = enc("streamEncoder.json").unwrap_or_else(|| obsr_core::profile::EncoderTuning {
            bitrate: p.video_bitrate_kbps,
            ..Default::default()
        });
        p.rec_tuning = enc("recordEncoder.json").unwrap_or_else(|| p.stream_tuning.clone());
        p
    }

    pub fn save_profile(&self, p: &Profile, encoder_id: &str) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.profile_dir)?;
        let path = self.profile_dir.join("basic.ini");
        let mut ini = Ini::load(&path).unwrap_or_default();
        p.write_ini(&mut ini);
        ini.set("SimpleOutput", "StreamEncoder", encoder_id);
        std::fs::write(&path, ini.to_string())?;
        for (f, t) in [("streamEncoder.json", &p.stream_tuning), ("recordEncoder.json", &p.rec_tuning)] {
            let fp = self.profile_dir.join(f);
            let mut m = std::fs::read_to_string(&fp)
                .ok()
                .and_then(|t| serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(&t).ok())
                .unwrap_or_default();
            t.write_json(&mut m);
            std::fs::write(&fp, serde_json::to_string_pretty(&m).unwrap_or_default())?;
        }
        let svc = if p.stream_service_type == "whip_custom" {
            serde_json::json!({
                "type": "whip_custom",
                "settings": {"server": p.stream_server, "bearer_token": p.stream_key}
            })
        } else if p.stream_service_type == "rtmp_common" {
            serde_json::json!({
                "type": "rtmp_common",
                "settings": {"service": p.stream_service_name, "server": p.stream_server, "key": p.stream_key}
            })
        } else {
            serde_json::json!({
                "type": "rtmp_custom",
                "settings": if p.stream_use_auth {
                    serde_json::json!({"server": p.stream_server, "key": p.stream_key, "use_auth": true,
                        "username": p.stream_username, "password": p.stream_password})
                } else {
                    serde_json::json!({"server": p.stream_server, "key": p.stream_key, "use_auth": false})
                }
            })
        };
        std::fs::write(
            self.profile_dir.join("service.json"),
            serde_json::to_string_pretty(&svc).unwrap(),
        )
    }

    pub fn collection_name(&self) -> String {
        self.collection_file
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default()
    }
    pub fn profile_name(&self) -> String {
        self.profile_dir
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    /// Scene collections (OBSBasic::RefreshSceneCollections).
    pub fn list_collections() -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(rust_root().join("basic/scenes"))
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().extension().map(|x| x == "json").unwrap_or(false))
            .filter_map(|e| {
                e.path()
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
            })
            .collect();
        v.sort();
        v
    }
    pub fn list_profiles() -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(rust_root().join("basic/profiles"))
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().is_dir())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }

    /// Switch to (and create if missing) a scene collection.
    pub fn use_collection(&mut self, name: &str) -> SceneCollection {
        let file = safe_file_name(name);
        self.collection_file = rust_root()
            .join("basic/scenes")
            .join(format!("{file}.json"));
        set_global("SceneCollectionFile", &file);
        SceneCollection::load(&self.collection_file).unwrap_or_else(|_| {
            let mut c = SceneCollection::new_default(name);
            c.name = name.to_string();
            c
        })
    }
    pub fn remove_collection(name: &str) {
        let _ = std::fs::remove_file(
            rust_root()
                .join("basic/scenes")
                .join(format!("{}.json", safe_file_name(name))),
        );
    }

    /// Switch to (and create if missing) a profile.
    pub fn use_profile(&mut self, name: &str) -> Profile {
        let dir = safe_file_name(name);
        self.profile_dir = rust_root().join("basic/profiles").join(&dir);
        let _ = std::fs::create_dir_all(&self.profile_dir);
        set_global("ProfileDir", &dir);
        self.load_profile()
    }
    pub fn copy_profile(&self, to: &str) {
        let dst = rust_root().join("basic/profiles").join(safe_file_name(to));
        let _ = std::fs::create_dir_all(&dst);
        for f in ["basic.ini", "service.json"] {
            let _ = std::fs::copy(self.profile_dir.join(f), dst.join(f));
        }
    }
    pub fn remove_profile(name: &str) {
        let _ = std::fs::remove_dir_all(
            rust_root()
                .join("basic/profiles")
                .join(safe_file_name(name)),
        );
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

/// services.json candidates: OBS' updated copy, then the installed one.
pub fn services_json_paths() -> Vec<PathBuf> {
    let mut v = vec![obs_root().join("plugin_config/rtmp-services/services.json")];
    for base in [
        std::env::var_os("ProgramFiles").map(PathBuf::from),
        Some(PathBuf::from("C:\\Program Files")),
    ]
    .into_iter()
    .flatten()
    {
        v.push(base.join("obs-studio/data/obs-plugins/rtmp-services/services.json"));
    }
    v
}

/// Theme folders: installed OBS themes, then the user's (OBS and obs-rust).
pub fn theme_dirs() -> Vec<PathBuf> {
    let mut v = Vec::new();
    for base in [
        std::env::var_os("ProgramFiles").map(PathBuf::from),
        Some(PathBuf::from("C:\\Program Files")),
    ]
    .into_iter()
    .flatten()
    {
        v.push(base.join("obs-studio/data/obs-studio/themes"));
    }
    v.push(obs_root().join("themes"));
    v.push(rust_root().join("themes"));
    v
}
