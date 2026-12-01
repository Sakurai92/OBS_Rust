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
        Profile::from_ini(&ini, svc.as_ref())
    }

    pub fn save_profile(&self, p: &Profile, encoder_id: &str) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.profile_dir)?;
        let path = self.profile_dir.join("basic.ini");
        let mut ini = Ini::load(&path).unwrap_or_default();
        p.write_ini(&mut ini);
        ini.set("SimpleOutput", "StreamEncoder", encoder_id);
        ini.set("SimpleOutput", "RecEncoder", encoder_id);
        std::fs::write(&path, ini.to_string())?;
        let svc = serde_json::json!({
            "type": "rtmp_custom",
            "settings": {"server": p.stream_server, "key": p.stream_key, "use_auth": false}
        });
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

    pub fn save_collection(&self, c: &SceneCollection) {
        if let Some(d) = self.collection_file.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        if let Err(e) = c.save(&self.collection_file) {
            log::error!("save collection: {e}");
        }
    }
}
