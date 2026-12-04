//! More obs-websocket v5 requests (inputs, filters, scene items,
//! transitions, outputs, config). Split from websocket_backend.rs.

use crate::engine::{EngineHandle, OutputKind};
use crate::websocket::{status, ReqResult};
use obsr_core::source::{Filter, Source, SourceKind};
use obsr_core::{SceneCollection, Vec2};
use serde_json::{json, Map, Value};

pub(crate) fn need<'a>(d: &'a Value, k: &str) -> Result<&'a Value, (u16, String)> {
    d.get(k)
        .ok_or((status::MISSING_REQUEST_FIELD, format!("Missing field: {k}")))
}
pub(crate) fn need_str<'a>(d: &'a Value, k: &str) -> Result<&'a str, (u16, String)> {
    need(d, k)?.as_str().ok_or((
        status::INVALID_REQUEST_FIELD,
        format!("{k} must be a string"),
    ))
}
pub(crate) fn need_obj(d: &Value, k: &str) -> Result<Map<String, Value>, (u16, String)> {
    need(d, k)?.as_object().cloned().ok_or((
        status::INVALID_REQUEST_FIELD,
        format!("{k} must be an object"),
    ))
}
pub(crate) fn nf(what: &str) -> (u16, String) {
    (status::RESOURCE_NOT_FOUND, format!("{what} not found"))
}
pub(crate) fn exists() -> (u16, String) {
    (
        status::RESOURCE_ALREADY_EXISTS,
        "Name already in use".into(),
    )
}

/// sourceName / sourceUuid / inputName / inputUuid / sceneName / sceneUuid
pub(crate) fn resolve(
    c: &SceneCollection,
    d: &Value,
    prefix: &str,
) -> Result<String, (u16, String)> {
    if let Some(n) = d.get(format!("{prefix}Name")).and_then(|v| v.as_str()) {
        return Ok(n.to_string());
    }
    if let Some(u) = d.get(format!("{prefix}Uuid")).and_then(|v| v.as_str()) {
        return c
            .sources
            .iter()
            .chain(c.global_audio.iter().map(|(_, s)| s))
            .find(|s| s.uuid == u)
            .map(|s| s.name.clone())
            .ok_or_else(|| nf("Source"));
    }
    Err((
        status::MISSING_REQUEST_FIELD,
        format!("Missing field: {prefix}Name"),
    ))
}

fn any_source<'a>(c: &'a mut SceneCollection, name: &str) -> Option<&'a mut Source> {
    if c.sources.iter().any(|s| s.name == name) {
        return c.sources.iter_mut().find(|s| s.name == name);
    }
    c.global_audio
        .iter_mut()
        .map(|(_, s)| s)
        .find(|s| s.name == name)
}

/// Input kinds this build can create (obs_enum_input_types subset).
pub const INPUT_KINDS: &[&str] = &[
    "image_source",
    "color_source_v3",
    "slideshow_v2",
    "browser_source",
    "ffmpeg_source",
    "text_gdiplus_v3",
    "monitor_capture",
    "window_capture",
    "game_capture",
    "dshow_input",
    "wasapi_input_capture",
    "wasapi_output_capture",
    "wasapi_process_output_capture",
];

pub const FILTER_KINDS: &[&str] = &[
    "crop_filter",
    "color_filter_v2",
    "color_key_filter_v2",
    "chroma_key_filter_v2",
    "luma_key_filter_v2",
    "sharpness_filter_v2",
    "scroll_filter",
    "mask_filter_v2",
    "clut_filter",
    "scale_filter",
    "gpu_delay",
    "hdr_tonemap_filter",
    "gain_filter",
    "noise_gate_filter",
    "noise_suppress_filter_v2",
    "compressor_filter",
    "limiter_filter",
    "expander_filter",
    "upward_compressor_filter",
    "invert_polarity_filter",
    "basic_eq_filter",
    "async_delay_filter",
    "vst_filter",
];

fn bounds_name(i: usize) -> String {
    let n = [
        "NONE",
        "STRETCH",
        "SCALE_INNER",
        "SCALE_OUTER",
        "SCALE_TO_WIDTH",
        "SCALE_TO_HEIGHT",
        "MAX_ONLY",
    ];
    format!("OBS_BOUNDS_{}", n.get(i).unwrap_or(&"NONE"))
}

fn transform_json(it: &obsr_core::SceneItem, sw: f32, sh: f32) -> Value {
    json!({
        "positionX": it.pos.x, "positionY": it.pos.y,
        "rotation": it.rot,
        "scaleX": it.scale.x, "scaleY": it.scale.y,
        "width": sw * it.scale.x, "height": sh * it.scale.y,
        "sourceWidth": sw, "sourceHeight": sh,
        "alignment": it.align.0,
        "boundsType": bounds_name(it.bounds_type as usize),
        "boundsAlignment": it.bounds_align.0,
        "boundsWidth": it.bounds.x, "boundsHeight": it.bounds.y,
        "cropLeft": it.crop.left, "cropTop": it.crop.top, "cropRight": it.crop.right, "cropBottom": it.crop.bottom,
        "cropToBounds": it.crop_to_bounds,
    })
}

fn apply_transform(it: &mut obsr_core::SceneItem, t: &Map<String, Value>) {
    let f = |k: &str| t.get(k).and_then(|v| v.as_f64()).map(|v| v as f32);
    let u = |k: &str| t.get(k).and_then(|v| v.as_u64()).map(|v| v as u32);
    if let Some(x) = f("positionX") {
        it.pos.x = x;
    }
    if let Some(y) = f("positionY") {
        it.pos.y = y;
    }
    if let Some(r) = f("rotation") {
        it.rot = r;
    }
    if let Some(x) = f("scaleX") {
        it.scale.x = x;
    }
    if let Some(y) = f("scaleY") {
        it.scale.y = y;
    }
    if let Some(a) = u("alignment") {
        it.align = obsr_core::Align(a);
    }
    if let Some(b) = t.get("boundsType").and_then(|v| v.as_str()) {
        let n = [
            "NONE",
            "STRETCH",
            "SCALE_INNER",
            "SCALE_OUTER",
            "SCALE_TO_WIDTH",
            "SCALE_TO_HEIGHT",
            "MAX_ONLY",
        ]
        .iter()
        .position(|x| b.ends_with(x))
        .unwrap_or(0);
        it.bounds_type = obsr_core::BoundsType::from_i64(n as i64);
    }
    if let Some(a) = u("boundsAlignment") {
        it.bounds_align = obsr_core::Align(a);
    }
    if let Some(x) = f("boundsWidth") {
        it.bounds.x = x;
    }
    if let Some(y) = f("boundsHeight") {
        it.bounds.y = y;
    }
    if let Some(v) = u("cropLeft") {
        it.crop.left = v;
    }
    if let Some(v) = u("cropTop") {
        it.crop.top = v;
    }
    if let Some(v) = u("cropRight") {
        it.crop.right = v;
    }
    if let Some(v) = u("cropBottom") {
        it.crop.bottom = v;
    }
    if let Some(b) = t.get("cropToBounds").and_then(|v| v.as_bool()) {
        it.crop_to_bounds = b;
    }
    it.last_width = u32::MAX;
}

fn output_kind(name: &str) -> Option<OutputKind> {
    match name {
        "adv_stream" | "simple_stream" | "stream" => Some(OutputKind::Streaming),
        "adv_file_output" | "simple_file_output" | "record" => Some(OutputKind::Recording),
        "Replay Buffer" | "replay_buffer" => Some(OutputKind::ReplayBuffer),
        _ => None,
    }
}

impl EngineHandle {
    pub(crate) fn request_ext(&self, rt: &str, d: &Value) -> ReqResult {
        match rt {
            // ------------------------------------------------ general / config
            "GetVideoSettings" => {
                let p = self.shared.profile.lock();
                Ok(json!({
                    "fpsNumerator": p.fps_num, "fpsDenominator": p.fps_den,
                    "baseWidth": p.base_width, "baseHeight": p.base_height,
                    "outputWidth": p.output_width, "outputHeight": p.output_height,
                }))
            }
            "SetVideoSettings" => {
                if self.is_active(OutputKind::Streaming) || self.is_active(OutputKind::Recording) {
                    return Err((status::OUTPUT_RUNNING, "Outputs are active".into()));
                }
                let mut p = self.shared.profile.lock();
                let u = |k: &str| d.get(k).and_then(|v| v.as_u64()).map(|v| v as u32);
                if let (Some(n), Some(dn)) = (u("fpsNumerator"), u("fpsDenominator")) {
                    // RequestHandler::SetVideoSettings: FPSType 2 (fraction)
                    p.fps_type = 2;
                    p.fps_num = n;
                    p.fps_den = dn.max(1);
                }
                if let (Some(w), Some(h)) = (u("baseWidth"), u("baseHeight")) {
                    p.base_width = w;
                    p.base_height = h;
                }
                if let (Some(w), Some(h)) = (u("outputWidth"), u("outputHeight")) {
                    p.output_width = w;
                    p.output_height = h;
                }
                self.shared
                    .profile_dirty
                    .store(true, std::sync::atomic::Ordering::Relaxed);
                Ok(Value::Null)
            }
            "GetStreamServiceSettings" => {
                let p = self.shared.profile.lock();
                Ok(json!({
                    "streamServiceType": p.stream_service_type,
                    "streamServiceSettings": {"server": p.stream_server, "key": p.stream_key, "service": p.stream_service_name},
                }))
            }
            "SetStreamServiceSettings" => {
                let ty = need_str(d, "streamServiceType")?.to_string();
                let s = need_obj(d, "streamServiceSettings")?;
                let mut p = self.shared.profile.lock();
                p.stream_service_type = ty;
                if let Some(v) = s.get("server").and_then(|v| v.as_str()) {
                    p.stream_server = v.into();
                }
                if let Some(v) = s.get("key").and_then(|v| v.as_str()) {
                    p.stream_key = v.into();
                }
                if let Some(v) = s.get("service").and_then(|v| v.as_str()) {
                    p.stream_service_name = v.into();
                }
                self.shared
                    .profile_dirty
                    .store(true, std::sync::atomic::Ordering::Relaxed);
                Ok(Value::Null)
            }
            "GetRecordDirectory" => {
                Ok(json!({"recordDirectory": self.shared.profile.lock().rec_path}))
            }
            "SetRecordDirectory" => {
                self.shared.profile.lock().rec_path = need_str(d, "recordDirectory")?.into();
                self.shared
                    .profile_dirty
                    .store(true, std::sync::atomic::Ordering::Relaxed);
                Ok(Value::Null)
            }
            // ------------------------------------------------ sources
            "GetSourceActive" => {
                let c = self.shared.collection.lock();
                let n = resolve(&c, d, "source")?;
                c.source(&n).ok_or_else(|| nf("Source"))?;
                let prog = &c.current_program_scene;
                let in_scene = |sc: &str| {
                    c.scene(sc)
                        .map(|s| s.items.iter().any(|i| i.source == n && i.visible))
                        .unwrap_or(false)
                };
                Ok(
                    json!({"videoActive": *prog == n || in_scene(prog), "videoShowing": in_scene(prog) || in_scene(&c.current_scene) || *prog == n}),
                )
            }
            // ------------------------------------------------ scenes
            "SetSceneName" => {
                let mut c = self.shared.collection.lock();
                let old = resolve(&c, d, "scene")?;
                let new = need_str(d, "newSceneName")?;
                if c.source(new).is_some() {
                    return Err(exists());
                }
                c.scene(&old).ok_or_else(|| nf("Scene"))?;
                c.rename_source(&old, new);
                Ok(Value::Null)
            }
            "GetGroupList" => {
                let c = self.shared.collection.lock();
                Ok(
                    json!({"groups": c.sources.iter().filter(|s| s.kind == SourceKind::Group).map(|s| s.name.clone()).collect::<Vec<_>>()}),
                )
            }
            // ------------------------------------------------ inputs
            "GetInputKindList" => Ok(json!({"inputKinds": INPUT_KINDS})),
            "GetSpecialInputs" => {
                let c = self.shared.collection.lock();
                let g = |k: &str| {
                    c.global_audio
                        .iter()
                        .find(|(key, _)| key == k)
                        .map(|(_, s)| s.name.clone())
                };
                Ok(json!({
                    "desktop1": g("DesktopAudioDevice1"), "desktop2": g("DesktopAudioDevice2"),
                    "mic1": g("AuxAudioDevice1"), "mic2": g("AuxAudioDevice2"),
                    "mic3": g("AuxAudioDevice3"), "mic4": g("AuxAudioDevice4"),
                }))
            }
            "GetInputDefaultSettings" => {
                need_str(d, "inputKind")?;
                Ok(json!({"defaultInputSettings": {}}))
            }
            "CreateInput" => {
                let kind = need_str(d, "inputKind")?;
                let name = need_str(d, "inputName")?;
                let mut c = self.shared.collection.lock();
                let scene = resolve(&c, d, "scene")?;
                if c.source(name).is_some() {
                    return Err(exists());
                }
                c.scene(&scene).ok_or_else(|| nf("Scene"))?;
                let mut s = Source::new(kind, name);
                if let Some(o) = d.get("inputSettings").and_then(|v| v.as_object()) {
                    s.settings = o.clone();
                }
                let uuid = s.uuid.clone();
                c.sources.push(s);
                let enabled = d
                    .get("sceneItemEnabled")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                let it = c.scene_mut(&scene).unwrap().add(name);
                it.visible = enabled;
                Ok(json!({"inputUuid": uuid, "sceneItemId": it.id}))
            }
            "RemoveInput" | "RemoveSource" => {
                let mut c = self.shared.collection.lock();
                let n = resolve(
                    &c,
                    d,
                    if rt == "RemoveInput" {
                        "input"
                    } else {
                        "source"
                    },
                )?;
                let before = c.sources.len();
                c.sources
                    .retain(|s| !(s.name == n && s.kind != SourceKind::Scene));
                if c.sources.len() == before {
                    return Err(nf("Input"));
                }
                for sc in c.scenes.iter_mut() {
                    sc.items.retain(|i| i.source != n);
                }
                Ok(Value::Null)
            }
            "SetInputName" => {
                let mut c = self.shared.collection.lock();
                let n = resolve(&c, d, "input")?;
                let new = need_str(d, "newInputName")?;
                if c.source(new).is_some() {
                    return Err(exists());
                }
                if !c.rename_source(&n, new) {
                    return Err(nf("Input"));
                }
                Ok(Value::Null)
            }
            "GetInputAudioBalance"
            | "SetInputAudioBalance"
            | "GetInputAudioSyncOffset"
            | "SetInputAudioSyncOffset"
            | "GetInputAudioMonitorType"
            | "SetInputAudioMonitorType"
            | "GetInputAudioTracks"
            | "SetInputAudioTracks" => {
                let mut c = self.shared.collection.lock();
                let n = resolve(&c, d, "input")?;
                let s = any_source(&mut c, &n).ok_or_else(|| nf("Input"))?;
                match rt {
                    "GetInputAudioBalance" => Ok(json!({"inputAudioBalance": s.balance})),
                    "SetInputAudioBalance" => {
                        s.balance = need(d, "inputAudioBalance")?
                            .as_f64()
                            .unwrap_or(0.5)
                            .clamp(0.0, 1.0) as f32;
                        Ok(Value::Null)
                    }
                    "GetInputAudioSyncOffset" => {
                        Ok(json!({"inputAudioSyncOffset": s.sync / 1_000_000}))
                    }
                    "SetInputAudioSyncOffset" => {
                        s.sync = need(d, "inputAudioSyncOffset")?
                            .as_i64()
                            .unwrap_or(0)
                            .clamp(-950, 20000)
                            * 1_000_000;
                        Ok(Value::Null)
                    }
                    "GetInputAudioMonitorType" => {
                        let t = [
                            "OBS_MONITORING_TYPE_NONE",
                            "OBS_MONITORING_TYPE_MONITOR_ONLY",
                            "OBS_MONITORING_TYPE_MONITOR_AND_OUTPUT",
                        ][s.monitoring_type.clamp(0, 2) as usize];
                        Ok(json!({"monitorType": t}))
                    }
                    "SetInputAudioMonitorType" => {
                        let t = need_str(d, "monitorType")?;
                        s.monitoring_type = if t.ends_with("MONITOR_ONLY") {
                            1
                        } else if t.ends_with("MONITOR_AND_OUTPUT") {
                            2
                        } else {
                            0
                        };
                        Ok(Value::Null)
                    }
                    "GetInputAudioTracks" => {
                        let m: Map<String, Value> = (1..=6)
                            .map(|i| (i.to_string(), json!(s.mixers & (1 << (i - 1)) != 0)))
                            .collect();
                        Ok(json!({"inputAudioTracks": m}))
                    }
                    _ => {
                        for (k, v) in need_obj(d, "inputAudioTracks")? {
                            if let (Ok(i), Some(on)) = (k.parse::<u32>(), v.as_bool()) {
                                if (1..=6).contains(&i) {
                                    if on {
                                        s.mixers |= 1 << (i - 1)
                                    } else {
                                        s.mixers &= !(1 << (i - 1))
                                    }
                                }
                            }
                        }
                        Ok(Value::Null)
                    }
                }
            }
            // ------------------------------------------------ transitions
            "GetTransitionKindList" => Ok(
                json!({"transitionKinds": ["cut_transition","fade_transition","swipe_transition","slide_transition","fade_to_color_transition","wipe_transition","obs_stinger_transition"]}),
            ),
            "GetSceneTransitionList" => {
                let c = self.shared.collection.lock();
                let mut list: Vec<Value> = vec![
                    json!({"transitionName": "Cut", "transitionKind": "cut_transition", "transitionFixed": true, "transitionConfigurable": false}),
                    json!({"transitionName": "Fade", "transitionKind": "fade_transition", "transitionFixed": false, "transitionConfigurable": false}),
                ];
                list.extend(c.transitions.iter().map(|t| json!({"transitionName": t.name, "transitionKind": t.id, "transitionFixed": false, "transitionConfigurable": true})));
                Ok(json!({"currentSceneTransitionName": c.current_transition, "transitions": list}))
            }
            "SetCurrentSceneTransition" => {
                let n = need_str(d, "transitionName")?;
                let mut c = self.shared.collection.lock();
                if !(n == "Cut" || n == "Fade" || c.transitions.iter().any(|t| t.name == n)) {
                    return Err(nf("Transition"));
                }
                c.current_transition = n.into();
                Ok(Value::Null)
            }
            "SetCurrentSceneTransitionSettings" => {
                let s = need_obj(d, "transitionSettings")?;
                let overlay = d.get("overlay").and_then(|v| v.as_bool()).unwrap_or(true);
                let mut c = self.shared.collection.lock();
                let cur = c.current_transition.clone();
                let t = c.transitions.iter_mut().find(|t| t.name == cur).ok_or((
                    status::REQUEST_PROCESSING_FAILED,
                    "Transition is not configurable".into(),
                ))?;
                if overlay {
                    t.settings.extend(s)
                } else {
                    t.settings = s
                }
                Ok(Value::Null)
            }
            "GetCurrentSceneTransitionCursor" => {
                Ok(json!({"transitionCursor": self.transition_progress().unwrap_or(1.0)}))
            }
            "SetTBarPosition" => {
                if !self
                    .shared
                    .studio_mode
                    .load(std::sync::atomic::Ordering::Relaxed)
                {
                    return Err((
                        status::STUDIO_MODE_NOT_ACTIVE,
                        "Studio mode is not active".into(),
                    ));
                }
                let pos = need(d, "position")?.as_f64().unwrap_or(0.0) as f32;
                self.set_tbar(pos);
                if d.get("release").and_then(|v| v.as_bool()).unwrap_or(true) {
                    self.release_tbar();
                }
                Ok(Value::Null)
            }
            // ------------------------------------------------ filters
            "GetSourceFilterKindList" => Ok(json!({"sourceFilterKinds": FILTER_KINDS})),
            "GetSourceFilterDefaultSettings" => {
                need_str(d, "filterKind")?;
                Ok(json!({"defaultFilterSettings": {}}))
            }
            "GetSourceFilter"
            | "CreateSourceFilter"
            | "RemoveSourceFilter"
            | "SetSourceFilterName"
            | "SetSourceFilterIndex"
            | "SetSourceFilterSettings" => {
                let mut c = self.shared.collection.lock();
                let n = resolve(&c, d, "source")?;
                let s = any_source(&mut c, &n).ok_or_else(|| nf("Source"))?;
                let fname = need_str(d, "filterName")?;
                let idx = s.filters.iter().position(|f| f.name == fname);
                match rt {
                    "CreateSourceFilter" => {
                        if idx.is_some() {
                            return Err(exists());
                        }
                        s.filters.push(Filter {
                            id: need_str(d, "filterKind")?.into(),
                            name: fname.into(),
                            enabled: true,
                            settings: d
                                .get("filterSettings")
                                .and_then(|v| v.as_object())
                                .cloned()
                                .unwrap_or_default(),
                        });
                        return Ok(Value::Null);
                    }
                    _ => {}
                }
                let i = idx.ok_or_else(|| nf("Filter"))?;
                match rt {
                    "GetSourceFilter" => {
                        let f = &s.filters[i];
                        Ok(
                            json!({"filterEnabled": f.enabled, "filterIndex": i, "filterKind": f.id, "filterSettings": f.settings}),
                        )
                    }
                    "RemoveSourceFilter" => {
                        s.filters.remove(i);
                        Ok(Value::Null)
                    }
                    "SetSourceFilterName" => {
                        let new = need_str(d, "newFilterName")?;
                        if s.filters.iter().any(|f| f.name == new) {
                            return Err(exists());
                        }
                        s.filters[i].name = new.into();
                        Ok(Value::Null)
                    }
                    "SetSourceFilterIndex" => {
                        let to = (need(d, "filterIndex")?.as_u64().unwrap_or(0) as usize)
                            .min(s.filters.len() - 1);
                        let f = s.filters.remove(i);
                        s.filters.insert(to, f);
                        Ok(Value::Null)
                    }
                    _ => {
                        let new = need_obj(d, "filterSettings")?;
                        let f = &mut s.filters[i];
                        if d.get("overlay").and_then(|v| v.as_bool()).unwrap_or(true) {
                            f.settings.extend(new)
                        } else {
                            f.settings = new
                        }
                        Ok(Value::Null)
                    }
                }
            }
            // ------------------------------------------------ scene items
            "GetGroupSceneItemList" => {
                let c = self.shared.collection.lock();
                let g = resolve(&c, d, "scene")?;
                let sc = c.scene(&g).ok_or_else(|| nf("Group"))?;
                Ok(
                    json!({"sceneItems": sc.items.iter().enumerate().map(|(i, it)| json!({"sceneItemId": it.id, "sceneItemIndex": i, "sourceName": it.source, "sceneItemEnabled": it.visible, "sceneItemLocked": it.locked})).collect::<Vec<_>>()}),
                )
            }
            "CreateSceneItem" => {
                let mut c = self.shared.collection.lock();
                let scene = resolve(&c, d, "scene")?;
                let src = resolve(&c, d, "source")?;
                c.source(&src).ok_or_else(|| nf("Source"))?;
                if src == scene {
                    return Err((
                        status::INVALID_REQUEST_FIELD,
                        "Cannot add a scene to itself".into(),
                    ));
                }
                let sc = c.scene_mut(&scene).ok_or_else(|| nf("Scene"))?;
                let it = sc.add(src);
                it.visible = d
                    .get("sceneItemEnabled")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                Ok(json!({"sceneItemId": it.id}))
            }
            "GetSceneItemSource"
            | "RemoveSceneItem"
            | "DuplicateSceneItem"
            | "GetSceneItemTransform"
            | "SetSceneItemTransform"
            | "GetSceneItemLocked"
            | "SetSceneItemLocked"
            | "GetSceneItemIndex"
            | "SetSceneItemIndex"
            | "GetSceneItemBlendMode"
            | "SetSceneItemBlendMode" => {
                let mut c = self.shared.collection.lock();
                let scene = resolve(&c, d, "scene")?;
                let id = need(d, "sceneItemId")?.as_i64().unwrap_or(-1);
                let uuids: std::collections::HashMap<String, String> = c
                    .sources
                    .iter()
                    .map(|s| (s.name.clone(), s.uuid.clone()))
                    .collect();
                let size = |src: &str| -> (f32, f32) {
                    let _ = src;
                    (0.0, 0.0)
                };
                let sc = c.scene_mut(&scene).ok_or_else(|| nf("Scene"))?;
                let idx = sc
                    .items
                    .iter()
                    .position(|i| i.id == id)
                    .ok_or_else(|| nf("Scene item"))?;
                match rt {
                    "GetSceneItemSource" => {
                        let s = &sc.items[idx].source;
                        Ok(json!({"sourceName": s, "sourceUuid": uuids.get(s)}))
                    }
                    "RemoveSceneItem" => {
                        sc.items.remove(idx);
                        Ok(Value::Null)
                    }
                    "DuplicateSceneItem" => {
                        let mut it = sc.items[idx].clone();
                        let dest = d
                            .get("destinationSceneName")
                            .and_then(|v| v.as_str())
                            .map(String::from);
                        let target = match dest {
                            Some(t) => c.scene_mut(&t).ok_or_else(|| nf("Destination scene"))?,
                            None => sc,
                        };
                        let new = target.add(it.source.clone());
                        it.id = new.id;
                        *new = it;
                        Ok(json!({"sceneItemId": new.id}))
                    }
                    "GetSceneItemTransform" => {
                        let it = &sc.items[idx];
                        let (w, h) = if it.last_width != u32::MAX {
                            (it.last_width as f32, it.last_height as f32)
                        } else {
                            size(&it.source)
                        };
                        Ok(json!({"sceneItemTransform": transform_json(it, w, h)}))
                    }
                    "SetSceneItemTransform" => {
                        apply_transform(&mut sc.items[idx], &need_obj(d, "sceneItemTransform")?);
                        Ok(Value::Null)
                    }
                    "GetSceneItemLocked" => Ok(json!({"sceneItemLocked": sc.items[idx].locked})),
                    "SetSceneItemLocked" => {
                        sc.items[idx].locked =
                            need(d, "sceneItemLocked")?.as_bool().unwrap_or(false);
                        Ok(Value::Null)
                    }
                    "GetSceneItemIndex" => Ok(json!({"sceneItemIndex": idx})),
                    "SetSceneItemIndex" => {
                        let to = (need(d, "sceneItemIndex")?.as_u64().unwrap_or(0) as usize)
                            .min(sc.items.len() - 1);
                        let it = sc.items.remove(idx);
                        sc.items.insert(to, it);
                        Ok(Value::Null)
                    }
                    "GetSceneItemBlendMode" => Ok(
                        json!({"sceneItemBlendMode": format!("OBS_BLEND_{}", obsr_core::collection::blend_str(sc.items[idx].blend).to_uppercase())}),
                    ),
                    _ => {
                        let m = need_str(d, "sceneItemBlendMode")?;
                        sc.items[idx].blend = obsr_core::collection::blend_from(
                            &m.trim_start_matches("OBS_BLEND_").to_lowercase(),
                        );
                        Ok(Value::Null)
                    }
                }
            }
            // ------------------------------------------------ outputs
            "GetVirtualCamStatus" => Ok(json!({"outputActive": self.virtualcam_active()})),
            "StartVirtualCam" => {
                if self.virtualcam_active() {
                    return Err((status::OUTPUT_RUNNING, "Output already running".into()));
                }
                self.start_virtualcam()
                    .map(|_| Value::Null)
                    .map_err(|e| (status::REQUEST_PROCESSING_FAILED, e))
            }
            "StopVirtualCam" => {
                if !self.virtualcam_active() {
                    return Err((status::OUTPUT_NOT_RUNNING, "Output not running".into()));
                }
                self.stop_virtualcam();
                Ok(Value::Null)
            }
            "ToggleVirtualCam" => {
                let on = !self.virtualcam_active();
                if on {
                    self.start_virtualcam()
                        .map_err(|e| (status::REQUEST_PROCESSING_FAILED, e))?;
                } else {
                    self.stop_virtualcam();
                }
                Ok(json!({"outputActive": on}))
            }
            "GetLastReplayBufferReplay" => match self.shared.last_replay.lock().clone() {
                Some(p) => Ok(json!({"savedReplayPath": p.display().to_string()})),
                None => Err((status::RESOURCE_NOT_FOUND, "No replay saved".into())),
            },
            "GetOutputList" => {
                let mk = |n: &str, k: &str, a: bool| json!({"outputName": n, "outputKind": k, "outputActive": a, "outputWidth": 0, "outputHeight": 0, "outputFlags": {}});
                Ok(json!({"outputs": [
                    mk("adv_stream", "ffmpeg_output", self.is_active(OutputKind::Streaming)),
                    mk("adv_file_output", "ffmpeg_muxer", self.is_active(OutputKind::Recording)),
                    mk("Replay Buffer", "replay_buffer", self.is_active(OutputKind::ReplayBuffer)),
                    mk("virtualcam_output", "virtualcam_output", self.virtualcam_active()),
                ]}))
            }
            "GetOutputStatus" | "StartOutput" | "StopOutput" | "ToggleOutput" => {
                let n = need_str(d, "outputName")?;
                if n == "virtualcam_output" {
                    let map = match rt {
                        "GetOutputStatus" => "GetVirtualCamStatus",
                        "StartOutput" => "StartVirtualCam",
                        "StopOutput" => "StopVirtualCam",
                        _ => "ToggleVirtualCam",
                    };
                    return self.request_ext(map, d);
                }
                let k = output_kind(n).ok_or_else(|| nf("Output"))?;
                let active = self.is_active(k);
                match rt {
                    "GetOutputStatus" => {
                        let (bytes, _, frames) = self.output_stats(k).unwrap_or_default();
                        Ok(
                            json!({"outputActive": active, "outputReconnecting": false, "outputBytes": bytes, "outputTotalFrames": frames, "outputSkippedFrames": 0}),
                        )
                    }
                    "StartOutput" if active => {
                        Err((status::OUTPUT_RUNNING, "Output already running".into()))
                    }
                    "StopOutput" if !active => {
                        Err((status::OUTPUT_NOT_RUNNING, "Output not running".into()))
                    }
                    "StartOutput" => self
                        .start_output(k)
                        .map(|_| Value::Null)
                        .map_err(|e| (status::REQUEST_PROCESSING_FAILED, e)),
                    "StopOutput" => {
                        self.stop_output(k);
                        Ok(Value::Null)
                    }
                    _ => {
                        if active {
                            self.stop_output(k);
                        } else {
                            self.start_output(k)
                                .map_err(|e| (status::REQUEST_PROCESSING_FAILED, e))?;
                        }
                        Ok(json!({"outputActive": !active}))
                    }
                }
            }
            _ => self.request_more(rt, d),
        }
    }
}

#[allow(dead_code)]
fn _v(_: Vec2) {}
