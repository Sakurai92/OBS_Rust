//! The rest of obs-websocket v5: config (profiles, collections,
//! persistent data), private settings, screenshots, UI dialogs and
//! projectors, deinterlacing, custom events. Split from websocket_ext.rs.

use crate::engine::{EngineHandle, FrontendCmd, OutputKind, ShotReq};
use crate::websocket::{status, ReqResult};
use crate::websocket_ext::{exists, need, need_obj, need_str, nf, resolve};
use obsr_core::profile::Ini;
use obsr_core::source::SourceKind;
use serde_json::{json, Map, Value};
use std::path::PathBuf;

const DEINT_MODES: [&str; 9] = [
    "OBS_DEINTERLACE_MODE_DISABLE",
    "OBS_DEINTERLACE_MODE_DISCARD",
    "OBS_DEINTERLACE_MODE_RETRO",
    "OBS_DEINTERLACE_MODE_BLEND",
    "OBS_DEINTERLACE_MODE_BLEND_2X",
    "OBS_DEINTERLACE_MODE_LINEAR",
    "OBS_DEINTERLACE_MODE_LINEAR_2X",
    "OBS_DEINTERLACE_MODE_YADIF",
    "OBS_DEINTERLACE_MODE_YADIF_2X",
];
const FIELD_ORDERS: [&str; 2] = [
    "OBS_DEINTERLACE_FIELD_ORDER_TOP",
    "OBS_DEINTERLACE_FIELD_ORDER_BOTTOM",
];

fn persistent_path() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("obs-rust")
        .join("plugin_config")
        .join("obs-websocket")
        .join("persistent_data.json")
}

fn load_json(p: &std::path::Path) -> Map<String, Value> {
    std::fs::read_to_string(p)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

fn fail(msg: impl Into<String>) -> (u16, String) {
    (status::REQUEST_PROCESSING_FAILED, msg.into())
}

/// OBS_KEY_* name + modifiers into a combo (TriggerHotkeyByKeySequence).
pub fn key_combo(d: &Value) -> obsr_core::hotkey::KeyCombo {
    let m = d.get("keyModifiers").cloned().unwrap_or(Value::Null);
    let b = |k: &str| m.get(k).and_then(|v| v.as_bool()).unwrap_or(false);
    obsr_core::hotkey::KeyCombo {
        key: d
            .get("keyId")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        shift: b("shift"),
        control: b("control"),
        alt: b("alt"),
        command: b("command"),
    }
}

impl EngineHandle {
    fn push_cmd(&self, c: FrontendCmd) {
        self.shared.frontend_cmds.lock().push(c);
    }

    /// Render a source on the graphics thread and wait for it.
    fn screenshot(&self, name: &str) -> Result<crate::engine::Shot, (u16, String)> {
        let (tx, rx) = std::sync::mpsc::channel();
        self.shared.shot_reqs.lock().push(ShotReq {
            source: name.to_string(),
            tx,
        });
        match rx.recv_timeout(std::time::Duration::from_secs(5)) {
            Ok(Some(s)) => Ok(s),
            Ok(None) => Err(fail("Failed to render screenshot.")),
            Err(_) => Err(fail("Timed out waiting for the graphics thread.")),
        }
    }

    fn shot_image(&self, d: &Value) -> Result<(Vec<u8>, String), (u16, String)> {
        let name = {
            let c = self.shared.collection.lock();
            let n = resolve(&c, d, "source")?;
            if c.source(&n).is_none() && !c.global_audio.iter().any(|(_, s)| s.name == n) {
                return Err(nf("Source"));
            }
            n
        };
        let format = need_str(d, "imageFormat")?.to_string();
        if !crate::shot::is_supported(&format) {
            return Err((
                status::INVALID_REQUEST_FIELD,
                "Your specified image format is invalid or not supported by this system.".into(),
            ));
        }
        let dim = |k: &str| -> Result<Option<u32>, (u16, String)> {
            match d.get(k).and_then(|v| v.as_i64()) {
                None => Ok(None),
                Some(v) if (8..=4096).contains(&v) => Ok(Some(v as u32)),
                Some(_) => Err((
                    status::REQUEST_FIELD_OUT_OF_RANGE,
                    format!("{k} is out of range (8..4096)"),
                )),
            }
        };
        let (iw, ih) = (dim("imageWidth")?, dim("imageHeight")?);
        let q = d
            .get("imageCompressionQuality")
            .and_then(|v| v.as_i64())
            .unwrap_or(-1);
        if !(-1..=100).contains(&q) {
            return Err((
                status::REQUEST_FIELD_OUT_OF_RANGE,
                "imageCompressionQuality is out of range (-1..100)".into(),
            ));
        }
        let (sw, sh, w, h, rgba) = self.screenshot(&name)?;
        let (tw, th) = crate::shot::target_size((sw, sh), iw, ih);
        let (w, h, rgba) = crate::shot::resize_rgba(&rgba, w, h, tw, th);
        let bytes = crate::shot::encode(&rgba, w, h, &format, q).map_err(fail)?;
        Ok((bytes, format))
    }

    pub(crate) fn request_more(&self, rt: &str, d: &Value) -> ReqResult {
        match rt {
            // ------------------------------------------------------- general
            "BroadcastCustomEvent" => {
                let data = need_obj(d, "eventData")?;
                let mut q = self.shared.ws_custom.lock();
                q.0 += 1;
                let seq = q.0;
                q.1.push((seq, Value::Object(data)));
                let n = q.1.len();
                if n > 64 {
                    q.1.drain(..n - 64);
                }
                Ok(Value::Null)
            }
            "CallVendorRequest" => {
                need_str(d, "vendorName")?;
                need_str(d, "requestType")?;
                // no third-party vendors are registered (no plugins)
                Err((
                    status::RESOURCE_NOT_FOUND,
                    "No vendor was found by that name.".into(),
                ))
            }
            "TriggerHotkeyByKeySequence" => {
                let combo = key_combo(d);
                if !combo.key.is_empty() {
                    self.shared.injected_keys.lock().push(combo);
                }
                Ok(Value::Null)
            }

            // -------------------------------------------------------- config
            "GetPersistentData" | "SetPersistentData" => {
                let realm = need_str(d, "realm")?;
                let slot = need_str(d, "slotName")?;
                let path = match realm {
                    "OBS_WEBSOCKET_DATA_REALM_GLOBAL" => persistent_path(),
                    "OBS_WEBSOCKET_DATA_REALM_PROFILE" => self
                        .shared
                        .frontend
                        .lock()
                        .profile_dir
                        .join("obsWebSocketPersistentData.json"),
                    _ => {
                        return Err((
                            status::INVALID_REQUEST_FIELD,
                            "You have specified an invalid persistent data realm.".into(),
                        ))
                    }
                };
                let mut m = load_json(&path);
                if rt == "GetPersistentData" {
                    return Ok(json!({"slotValue": m.get(slot).cloned().unwrap_or(Value::Null)}));
                }
                m.insert(slot.into(), need(d, "slotValue")?.clone());
                if let Some(p) = path.parent() {
                    let _ = std::fs::create_dir_all(p);
                }
                std::fs::write(
                    &path,
                    serde_json::to_string_pretty(&Value::Object(m)).unwrap(),
                )
                .map_err(|e| fail(e.to_string()))?;
                Ok(Value::Null)
            }
            "GetSceneCollectionList" => {
                let f = self.shared.frontend.lock();
                let cur = if f.current_collection.is_empty() {
                    self.shared.collection.lock().name.clone()
                } else {
                    f.current_collection.clone()
                };
                let list = if f.collections.is_empty() {
                    vec![cur.clone()]
                } else {
                    f.collections.clone()
                };
                Ok(json!({"currentSceneCollectionName": cur, "sceneCollections": list}))
            }
            "GetProfileList" => {
                let f = self.shared.frontend.lock();
                Ok(json!({"currentProfileName": f.current_profile, "profiles": f.profiles}))
            }
            "SetCurrentSceneCollection" | "CreateSceneCollection" => {
                let n = need_str(d, "sceneCollectionName")?.to_string();
                let has = self.shared.frontend.lock().collections.contains(&n);
                if rt == "SetCurrentSceneCollection" {
                    if !has {
                        return Err(nf("Scene collection"));
                    }
                    if self.shared.frontend.lock().current_collection != n {
                        self.push_cmd(FrontendCmd::SetCollection(n));
                    }
                } else {
                    if has {
                        return Err(exists());
                    }
                    self.push_cmd(FrontendCmd::CreateCollection(n));
                }
                Ok(Value::Null)
            }
            "SetCurrentProfile" | "CreateProfile" | "RemoveProfile" => {
                let n = need_str(d, "profileName")?.to_string();
                let f = self.shared.frontend.lock().clone();
                let has = f.profiles.contains(&n);
                match rt {
                    "SetCurrentProfile" => {
                        if !has {
                            return Err(nf("Profile"));
                        }
                        if f.current_profile != n {
                            self.push_cmd(FrontendCmd::SetProfile(n));
                        }
                    }
                    "CreateProfile" => {
                        if has {
                            return Err(exists());
                        }
                        self.push_cmd(FrontendCmd::CreateProfile(n));
                    }
                    _ => {
                        if !has {
                            return Err(nf("Profile"));
                        }
                        if f.profiles.len() < 2 {
                            return Err((
                                status::NOT_ENOUGH_RESOURCES,
                                "There are not enough profiles to remove one.".into(),
                            ));
                        }
                        self.push_cmd(FrontendCmd::RemoveProfile(n));
                    }
                }
                Ok(Value::Null)
            }
            "GetProfileParameter" | "SetProfileParameter" => {
                let cat = need_str(d, "parameterCategory")?;
                let name = need_str(d, "parameterName")?;
                let path = self.shared.frontend.lock().profile_dir.join("basic.ini");
                let mut ini = Ini::load(&path).unwrap_or_default();
                if rt == "GetProfileParameter" {
                    return Ok(json!({
                        "parameterValue": ini.get(cat, name),
                        "defaultParameterValue": Value::Null,
                    }));
                }
                match d.get("parameterValue") {
                    Some(Value::String(v)) => ini.set(cat, name, v),
                    Some(Value::Null) => {
                        if let Some(s) = ini.sections.get_mut(cat) {
                            s.remove(name);
                        }
                    }
                    Some(_) => {
                        return Err((
                            status::INVALID_REQUEST_FIELD,
                            "parameterValue must be a string or null".into(),
                        ))
                    }
                    None => {
                        return Err((
                            status::MISSING_REQUEST_FIELD,
                            "Missing field: parameterValue".into(),
                        ))
                    }
                }
                std::fs::write(&path, ini.to_string()).map_err(|e| fail(e.to_string()))?;
                self.shared
                    .profile_dirty
                    .store(true, std::sync::atomic::Ordering::Relaxed);
                Ok(Value::Null)
            }

            // ------------------------------------------- sources / private
            "GetSourcePrivateSettings" | "SetSourcePrivateSettings" => {
                let mut c = self.shared.collection.lock();
                let n = resolve(&c, d, "source")?;
                let src = match c.source_mut(&n) {
                    Some(s) => s,
                    None => c
                        .global_audio
                        .iter_mut()
                        .map(|(_, s)| s)
                        .find(|s| s.name == n)
                        .ok_or_else(|| nf("Source"))?,
                };
                private(&mut src.extra, rt.starts_with("Get"), d)
            }
            "GetSceneItemPrivateSettings" | "SetSceneItemPrivateSettings" => {
                let mut c = self.shared.collection.lock();
                let scene = resolve(&c, d, "scene")?;
                let id = need(d, "sceneItemId")?.as_i64().unwrap_or(-1);
                let sc = c.scene_mut(&scene).ok_or_else(|| nf("Scene"))?;
                let it = sc.item_mut(id).ok_or_else(|| nf("Scene item"))?;
                private(&mut it.extra, rt.starts_with("Get"), d)
            }
            "GetSourceScreenshot" => {
                let (bytes, fmt) = self.shot_image(d)?;
                Ok(json!({"imageData": crate::shot::data_uri(&bytes, &fmt)}))
            }
            "SaveSourceScreenshot" => {
                let path = PathBuf::from(need_str(d, "imageFilePath")?);
                match path.parent() {
                    Some(p) if p.as_os_str().is_empty() || p.is_dir() => {}
                    _ => {
                        return Err((
                            status::RESOURCE_NOT_FOUND,
                            "The directory for your file path does not exist.".into(),
                        ))
                    }
                }
                if !path.is_absolute() {
                    return Err((
                        status::INVALID_REQUEST_FIELD,
                        "The file path must be absolute.".into(),
                    ));
                }
                let (bytes, _) = self.shot_image(d)?;
                std::fs::write(&path, bytes).map_err(|e| fail(e.to_string()))?;
                Ok(Value::Null)
            }

            // --------------------------------------------------------- scenes
            "GetSceneSceneTransitionOverride" | "SetSceneSceneTransitionOverride" => {
                let mut c = self.shared.collection.lock();
                let n = resolve(&c, d, "scene")?;
                let known: Vec<String> = c.transitions.iter().map(|t| t.name.clone()).collect();
                let src = c
                    .source_mut(&n)
                    .filter(|s| matches!(s.kind, SourceKind::Scene))
                    .ok_or_else(|| nf("Scene"))?;
                let ps = src
                    .extra
                    .entry("private_settings")
                    .or_insert_with(|| json!({}));
                if !ps.is_object() {
                    *ps = json!({});
                }
                let ps = ps.as_object_mut().unwrap();
                if rt.starts_with("Get") {
                    let name = ps
                        .get("transition")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty());
                    return Ok(json!({
                        "transitionName": name,
                        "transitionDuration": if name.is_some() {
                            ps.get("transition_duration").cloned().unwrap_or(json!(300))
                        } else { Value::Null },
                    }));
                }
                if let Some(t) = d.get("transitionName") {
                    match t.as_str() {
                        None => {
                            ps.remove("transition");
                        }
                        Some(t) if t == "Fade" || t == "Cut" || known.iter().any(|k| k == t) => {
                            ps.insert("transition".into(), t.into());
                        }
                        Some(_) => return Err(nf("Transition")),
                    }
                }
                if let Some(v) = d.get("transitionDuration") {
                    match v.as_i64() {
                        None => {
                            ps.remove("transition_duration");
                        }
                        Some(ms) if (50..=20000).contains(&ms) => {
                            ps.insert("transition_duration".into(), ms.into());
                        }
                        Some(_) => {
                            return Err((
                                status::REQUEST_FIELD_OUT_OF_RANGE,
                                "transitionDuration is out of range (50..20000)".into(),
                            ))
                        }
                    }
                }
                Ok(Value::Null)
            }

            // --------------------------------------------------------- inputs
            "GetInputDeinterlaceMode"
            | "SetInputDeinterlaceMode"
            | "GetInputDeinterlaceFieldOrder"
            | "SetInputDeinterlaceFieldOrder" => {
                let mut c = self.shared.collection.lock();
                let n = resolve(&c, d, "input")?;
                let src = c.source_mut(&n).ok_or_else(|| nf("Input"))?;
                if !is_async_video(&src.id) {
                    return Err((
                        status::INVALID_RESOURCE_STATE,
                        "The specified input is not async.".into(),
                    ));
                }
                let mode = rt.contains("Mode");
                let (key, field, table): (&str, &str, &[&str]) = if mode {
                    ("deinterlace_mode", "inputDeinterlaceMode", &DEINT_MODES)
                } else {
                    (
                        "deinterlace_field_order",
                        "inputDeinterlaceFieldOrder",
                        &FIELD_ORDERS,
                    )
                };
                if rt.starts_with("Get") {
                    let i = src.extra.get(key).and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                    return Ok(json!({ field: table.get(i).copied().unwrap_or(table[0]) }));
                }
                let v = need_str(d, field)?;
                let i = table
                    .iter()
                    .position(|t| *t == v)
                    .ok_or((status::INVALID_REQUEST_FIELD, format!("Invalid {field}")))?;
                src.extra.insert(key.into(), (i as u64).into());
                Ok(Value::Null)
            }
            "GetInputPropertiesListPropertyItems" => {
                let (id, settings) = {
                    let c = self.shared.collection.lock();
                    let n = resolve(&c, d, "input")?;
                    let s = c.source(&n).ok_or_else(|| nf("Input"))?;
                    (s.id.clone(), s.settings.clone())
                };
                let prop = need_str(d, "propertyName")?;
                let items = list_items(&id, prop, &settings).ok_or_else(|| nf("Property"))?;
                Ok(json!({"propertyItems": items}))
            }
            "PressInputPropertiesButton" => {
                let (n, id) = {
                    let c = self.shared.collection.lock();
                    let n = resolve(&c, d, "input")?;
                    let s = c.source(&n).ok_or_else(|| nf("Input"))?;
                    (n, s.id.clone())
                };
                let prop = need_str(d, "propertyName")?;
                match (id.as_str(), prop) {
                    ("browser_source", "refreshnocache") => {
                        self.shared
                            .browser_input
                            .lock()
                            .push((n, crate::browser::Cmd::refresh_nocache()));
                    }
                    ("ffmpeg_source" | "vlc_source", "restart") => {
                        self.shared.media_ctl(&n).restart();
                    }
                    ("window_capture" | "game_capture" | "dshow_input", _)
                        if prop == "activate" || prop == "video_config" || prop == "refresh" =>
                    {
                        self.push_cmd(FrontendCmd::OpenProperties(n));
                    }
                    _ => {
                        return Err((
                            status::INVALID_RESOURCE_TYPE,
                            "The property found is not a button.".into(),
                        ))
                    }
                }
                Ok(Value::Null)
            }

            // -------------------------------------------------------- outputs
            "GetOutputSettings" | "SetOutputSettings" => {
                let n = need_str(d, "outputName")?.to_string();
                let base = self.output_base_settings(&n).ok_or_else(|| nf("Output"))?;
                let mut store = self.shared.output_settings.lock();
                if rt == "GetOutputSettings" {
                    let mut m = base;
                    if let Some(o) = store.get(&n) {
                        m.extend(o.clone());
                    }
                    return Ok(json!({"outputSettings": m}));
                }
                let new = need_obj(d, "outputSettings")?;
                store.entry(n).or_default().extend(new);
                Ok(Value::Null)
            }
            "SendStreamCaption" => {
                if !self.is_active(OutputKind::Streaming) {
                    return Err((status::OUTPUT_NOT_RUNNING, "Stream is not active.".into()));
                }
                let t = need_str(d, "captionText")?;
                self.shared.captions.lock().push(t.to_string());
                Ok(Value::Null)
            }
            "CreateRecordChapter" => {
                if !self.is_active(OutputKind::Recording) {
                    return Err((status::OUTPUT_NOT_RUNNING, "Record is not active.".into()));
                }
                let name = d
                    .get("chapterName")
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                if !self.add_chapter(name) {
                    return Err(fail(
                        "Chapters are only supported with the hybrid MP4 recording format.",
                    ));
                }
                Ok(Value::Null)
            }

            // ------------------------------------------------------------- UI
            "OpenInputPropertiesDialog" | "OpenInputFiltersDialog" | "OpenInputInteractDialog" => {
                let n = {
                    let c = self.shared.collection.lock();
                    let n = resolve(&c, d, "input")?;
                    let s = c.source(&n).ok_or_else(|| nf("Input"))?;
                    if rt == "OpenInputInteractDialog" && !s.id.starts_with("browser_source") {
                        return Err((
                            status::INVALID_RESOURCE_STATE,
                            "The specified input does not support interaction.".into(),
                        ));
                    }
                    n
                };
                self.push_cmd(match rt {
                    "OpenInputPropertiesDialog" => FrontendCmd::OpenProperties(n),
                    "OpenInputFiltersDialog" => FrontendCmd::OpenFilters(n),
                    _ => FrontendCmd::OpenInteract(n),
                });
                Ok(Value::Null)
            }
            "GetMonitorList" => Ok(json!({"monitors": monitor_list()})),
            "OpenVideoMixProjector" => {
                let t = need_str(d, "videoMixType")?;
                let k = match t {
                    "OBS_WEBSOCKET_VIDEO_MIX_TYPE_PREVIEW" => 0,
                    "OBS_WEBSOCKET_VIDEO_MIX_TYPE_PROGRAM" => 1,
                    "OBS_WEBSOCKET_VIDEO_MIX_TYPE_MULTIVIEW" => 2,
                    _ => {
                        return Err((
                            status::INVALID_REQUEST_FIELD,
                            "The specified videoMixType is invalid.".into(),
                        ))
                    }
                };
                self.push_cmd(FrontendCmd::OpenVideoMixProjector(k));
                Ok(Value::Null)
            }
            "OpenSourceProjector" => {
                let n = {
                    let c = self.shared.collection.lock();
                    let n = resolve(&c, d, "source")?;
                    c.source(&n).ok_or_else(|| nf("Source"))?;
                    n
                };
                self.push_cmd(FrontendCmd::OpenSourceProjector(n));
                Ok(Value::Null)
            }

            // ------------------------------------------------------- canvases
            "GetCanvasList" => {
                let p = self.shared.profile.lock();
                Ok(json!({"canvases": [{
                    "canvasName": "Main",
                    "canvasUuid": "6c69626f-6273-4c00-9d88-c5136d61696e",
                    "canvasFlags": {"MAIN": true, "ACTIVATE": true, "MIX_AUDIO": true,
                        "SCENE_REF": true, "EPHEMERAL": false},
                    "canvasVideoSettings": {
                        "fpsNumerator": p.fps_num, "fpsDenominator": p.fps_den,
                        "baseWidth": p.base_width, "baseHeight": p.base_height,
                        "outputWidth": p.output_width, "outputHeight": p.output_height,
                    },
                }]}))
            }
            _ => Err((
                status::UNKNOWN_REQUEST_TYPE,
                format!("Your request type is not valid: {rt}"),
            )),
        }
    }

    /// obs_output_get_settings for the frontend's outputs.
    fn output_base_settings(&self, name: &str) -> Option<Map<String, Value>> {
        let p = self.shared.profile.lock();
        let v = match name {
            "adv_stream" | "simple_stream" => json!({}),
            "adv_file_output" | "simple_file_output" => json!({
                "path": self.recording_path().map(|p| p.display().to_string()),
            }),
            "Replay Buffer" => json!({
                "max_time_sec": p.replay_buffer_seconds,
                "max_size_mb": p.replay_buffer_mb,
                "directory": p.rec_path,
                "extension": p.rec_format,
            }),
            "virtualcam_output" => json!({}),
            _ => return None,
        };
        v.as_object().cloned()
    }
}

/// OBS_SOURCE_ASYNC video inputs (frames pushed with obs_source_output_video).
fn is_async_video(id: &str) -> bool {
    [
        "dshow_input",
        "ffmpeg_source",
        "vlc_source",
        "mf_media_source",
    ]
    .iter()
    .any(|k| id.starts_with(k))
}

/// private_settings in a source's or scene item's extra map.
fn private(extra: &mut Map<String, Value>, get: bool, d: &Value) -> ReqResult {
    if get {
        let v = extra
            .get("private_settings")
            .cloned()
            .filter(|v| v.is_object())
            .unwrap_or_else(|| json!({}));
        let key = if d.get("sceneItemId").is_some() {
            "sceneItemSettings"
        } else {
            "sourceSettings"
        };
        return Ok(json!({ key: v }));
    }
    let key = if d.get("sceneItemId").is_some() {
        "sceneItemSettings"
    } else {
        "sourceSettings"
    };
    let new = need_obj(d, key)?;
    let e = extra.entry("private_settings").or_insert_with(|| json!({}));
    if !e.is_object() {
        *e = json!({});
    }
    e.as_object_mut().unwrap().extend(new);
    Ok(Value::Null)
}

/// obs_property_list items for the list properties of built-in inputs.
fn list_items(id: &str, prop: &str, settings: &Map<String, Value>) -> Option<Vec<Value>> {
    let item = |name: String, value: Value| json!({"itemName": name, "itemEnabled": true, "itemValue": value});
    let id = id.trim_end_matches(|c: char| c == '_' || c.is_ascii_digit() || c == 'v');
    let _ = settings;
    Some(match (id, prop) {
        ("monitor_capture", "monitor_id") => crate::capture::monitors()
            .iter()
            .enumerate()
            .map(|(i, m)| {
                item(
                    format!(
                        "Display {}: {}x{}{}",
                        i + 1,
                        m.width,
                        m.height,
                        if m.primary { " (Primary Monitor)" } else { "" }
                    ),
                    m.device.clone().into(),
                )
            })
            .collect(),
        ("monitor_capture", "monitor") => crate::capture::monitors()
            .iter()
            .enumerate()
            .map(|(i, m)| {
                item(
                    format!("Display {}: {}x{}", i + 1, m.width, m.height),
                    (i as i64).into(),
                )
            })
            .collect(),
        ("window_capture" | "game_capture", "window") => crate::capture::windows()
            .iter()
            .map(|w| item(format!("[{}]: {}", w.exe, w.title), w.obs_id().into()))
            .collect(),
        ("wasapi_input_capture" | "wasapi_output_capture", "device_id") => {
            let out = id == "wasapi_output_capture";
            let mut v = vec![item("Default".into(), "default".into())];
            v.extend(
                crate::wasapi::devices(out)
                    .into_iter()
                    .map(|d| item(d.name, d.id.into())),
            );
            v
        }
        ("dshow_input", "video_device_id") => crate::mf_capture::devices()
            .into_iter()
            .map(|d| item(d.name.clone(), format!("{}:{}", d.name, d.path).into()))
            .collect(),
        ("dshow_input", "audio_device_id") => crate::wasapi::devices(false)
            .into_iter()
            .map(|d| item(d.name.clone(), format!("{}:", d.name).into()))
            .collect(),
        ("game_capture", "capture_mode") => [
            ("Capture any fullscreen application", "any_fullscreen"),
            ("Capture specific window", "window"),
            ("Capture foreground window with hotkey", "hotkey"),
        ]
        .iter()
        .map(|(n, v)| item(n.to_string(), (*v).into()))
        .collect(),
        ("window_capture", "method") => [
            ("Automatic", 0),
            ("BitBlt (Windows 7 and up)", 1),
            ("Windows 10 (1903 and up)", 2),
        ]
        .iter()
        .map(|(n, v)| item(n.to_string(), (*v).into()))
        .collect(),
        ("monitor_capture", "method") => [
            ("Automatic", 0),
            ("DXGI Desktop Duplication", 1),
            ("Windows 10 (1903 and up)", 2),
        ]
        .iter()
        .map(|(n, v)| item(n.to_string(), (*v).into()))
        .collect(),
        _ => return None,
    })
}

/// GetMonitorList (QScreen list in obs-websocket).
fn monitor_list() -> Vec<Value> {
    crate::capture::monitors()
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let (x, y) = crate::capture::monitor_origin(m.handle);
            json!({
                "monitorName": format!("{}({})", m.device.trim_start_matches("\\\\.\\"), i),
                "monitorIndex": i,
                "monitorWidth": m.width,
                "monitorHeight": m.height,
                "monitorPositionX": x,
                "monitorPositionY": y,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use crate::websocket::{status, Backend};
    use serde_json::json;

    const COLL: &str = r#"{
      "name": "T", "current_scene": "Scene", "current_program_scene": "Scene",
      "scene_order": [{"name": "Scene"}], "current_transition": "Fade", "transition_duration": 300,
      "sources": [
        {"id": "scene", "versioned_id": "scene", "name": "Scene", "uuid": "u-scene",
         "settings": {"id_counter": 1, "items": [
            {"name": "Red", "source_uuid": "u-red", "id": 1, "visible": true, "locked": false,
             "rot": 0.0, "align": 5, "pos": {"x": 0.0, "y": 0.0}, "scale": {"x": 1.0, "y": 1.0},
             "bounds_type": 0, "bounds_align": 0, "bounds": {"x": 0.0, "y": 0.0}}
         ]}, "mixers": 0, "filters": []},
        {"id": "color_source_v3", "versioned_id": "color_source_v3", "name": "Red", "uuid": "u-red",
         "settings": {"color": 4278190335, "width": 320, "height": 180}}
      ],
      "transitions": []
    }"#;

    #[test]
    fn more_requests() {
        let c = obsr_core::SceneCollection::from_json(COLL).unwrap();
        let mut p = obsr_core::profile::Profile::default();
        p.base_width = 640;
        p.base_height = 360;
        p.output_width = 640;
        p.output_height = 360;
        let e = crate::engine::Engine::start(c, p);
        let h = e.handle();
        let code =
            |r: Result<serde_json::Value, (u16, String)>| r.err().map(|e| e.0).unwrap_or(100);

        // private settings round trip (source and scene item)
        h.request(
            "SetSourcePrivateSettings",
            &json!({"sourceName": "Red", "sourceSettings": {"a": 1}}),
        )
        .unwrap();
        let v = h
            .request("GetSourcePrivateSettings", &json!({"sourceName": "Red"}))
            .unwrap();
        assert_eq!(v["sourceSettings"]["a"], 1);
        h.request(
            "SetSceneItemPrivateSettings",
            &json!({"sceneName": "Scene", "sceneItemId": 1, "sceneItemSettings": {"b": 2}}),
        )
        .unwrap();
        let v = h
            .request(
                "GetSceneItemPrivateSettings",
                &json!({"sceneName": "Scene", "sceneItemId": 1}),
            )
            .unwrap();
        assert_eq!(v["sceneItemSettings"]["b"], 2);

        // transition override
        h.request(
            "SetSceneSceneTransitionOverride",
            &json!({"sceneName": "Scene", "transitionName": "Cut", "transitionDuration": 500}),
        )
        .unwrap();
        let v = h
            .request(
                "GetSceneSceneTransitionOverride",
                &json!({"sceneName": "Scene"}),
            )
            .unwrap();
        assert_eq!(
            v,
            json!({"transitionName": "Cut", "transitionDuration": 500})
        );
        assert_eq!(
            code(h.request(
                "SetSceneSceneTransitionOverride",
                &json!({"sceneName": "Scene", "transitionName": "Nope"})
            )),
            status::RESOURCE_NOT_FOUND
        );

        // color source is not async
        assert_eq!(
            code(h.request("GetInputDeinterlaceMode", &json!({"inputName": "Red"}))),
            status::INVALID_RESOURCE_STATE
        );
        assert_eq!(
            code(h.request(
                "CallVendorRequest",
                &json!({"vendorName": "x", "requestType": "y"})
            )),
            status::RESOURCE_NOT_FOUND
        );
        assert_eq!(
            code(h.request("NoSuchRequest", &json!({}))),
            status::UNKNOWN_REQUEST_TYPE
        );

        // custom events show up in the snapshot diff
        let before = h.snapshot();
        h.request(
            "BroadcastCustomEvent",
            &json!({"eventData": {"hello": "world"}}),
        )
        .unwrap();
        let ev = crate::websocket::diff_events(&before, &h.snapshot());
        assert!(ev
            .iter()
            .any(|e| e.0 == "CustomEvent" && e.2["hello"] == "world"));

        let v = h.request("GetCanvasList", &json!({})).unwrap();
        assert_eq!(v["canvases"][0]["canvasVideoSettings"]["baseWidth"], 640);
        h.request("GetMonitorList", &json!({})).unwrap();

        // screenshot of a 320x180 color source, scaled to width 64
        let v = h
            .request(
                "GetSourceScreenshot",
                &json!({"sourceName": "Red", "imageFormat": "png", "imageWidth": 64}),
            )
            .unwrap();
        let uri = v["imageData"].as_str().unwrap();
        let b64 = uri.strip_prefix("data:image/png;base64,").unwrap();
        use base64::Engine as _;
        let png = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .unwrap();
        let img = image::load_from_memory(&png).unwrap().to_rgba8();
        assert_eq!(img.dimensions(), (64, 36));
        let px = img.get_pixel(32, 18);
        assert!(px[0] > 200 && px[1] < 60 && px[2] < 60, "{px:?}");
        assert_eq!(
            code(h.request(
                "GetSourceScreenshot",
                &json!({"sourceName": "Red", "imageFormat": "xyz"})
            )),
            status::INVALID_REQUEST_FIELD
        );
        drop(e);
    }
}
