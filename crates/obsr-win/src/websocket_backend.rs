//! obs-websocket requests implemented on the engine (port of the request
//! handlers in obs-websocket/src/requesthandler/*.cpp, subset).

use crate::engine::{EngineHandle, OutputKind};
use crate::websocket::{status, Backend, ReqResult};
use obsr_core::source::SourceKind;
use obsr_core::SceneCollection;
use serde_json::{json, Map, Value};
use std::sync::atomic::Ordering;

fn need<'a>(d: &'a Value, k: &str) -> Result<&'a Value, (u16, String)> {
    d.get(k)
        .ok_or((status::MISSING_REQUEST_FIELD, format!("Missing field: {k}")))
}
fn need_str<'a>(d: &'a Value, k: &str) -> Result<&'a str, (u16, String)> {
    need(d, k)?.as_str().ok_or((
        status::INVALID_REQUEST_FIELD,
        format!("{k} must be a string"),
    ))
}
fn not_found(what: &str) -> (u16, String) {
    (status::RESOURCE_NOT_FOUND, format!("{what} not found"))
}

/// Input lookup over scene sources and global audio devices.
fn with_input<R>(
    c: &mut SceneCollection,
    name: &str,
    f: impl FnOnce(&mut obsr_core::Source) -> R,
) -> Option<R> {
    if let Some(s) = c
        .sources
        .iter_mut()
        .find(|s| s.name == name && s.kind == SourceKind::Input)
    {
        return Some(f(s));
    }
    c.global_audio
        .iter_mut()
        .find(|(_, s)| s.name == name)
        .map(|(_, s)| f(s))
}

impl EngineHandle {
    fn studio(&self) -> bool {
        self.shared.studio_mode.load(Ordering::Relaxed)
    }
    fn output_status(&self, kind: OutputKind) -> Value {
        let st = self.shared.stats.lock().clone();
        let since = match kind {
            OutputKind::Recording => st.recording_since,
            OutputKind::Streaming => st.streaming_since,
            OutputKind::ReplayBuffer => st.replay_since,
        };
        let ms = since
            .map(|s| (crate::clock::now_ns() - s) / 1_000_000)
            .unwrap_or(0);
        let tc = format!(
            "{:02}:{:02}:{:02}.{:03}",
            ms / 3_600_000,
            ms / 60_000 % 60,
            ms / 1000 % 60,
            ms % 1000
        );
        json!({
            "outputActive": since.is_some(),
            "outputPaused": kind == OutputKind::Recording && st.recording_paused,
            "outputTimecode": tc,
            "outputDuration": ms,
            "outputBytes": self.output_stats(kind).map(|x| x.0).unwrap_or(0),
            "outputSkippedFrames": st.skipped_frames,
            "outputTotalFrames": st.total_frames,
        })
    }
    fn start(&self, k: OutputKind) -> ReqResult {
        if self.is_active(k) {
            return Err((status::OUTPUT_RUNNING, "Output already running".into()));
        }
        self.start_output(k)
            .map(|_| Value::Null)
            .map_err(|e| (status::REQUEST_PROCESSING_FAILED, e))
    }
    fn stop(&self, k: OutputKind) -> ReqResult {
        if !self.is_active(k) {
            return Err((status::OUTPUT_NOT_RUNNING, "Output not running".into()));
        }
        let p = self.stop_output(k);
        Ok(match p {
            Some(p) => json!({"outputPath": p.display().to_string()}),
            None => Value::Null,
        })
    }
    fn toggle(&self, k: OutputKind) -> ReqResult {
        if self.is_active(k) {
            self.stop(k)?;
            Ok(json!({"outputActive": false}))
        } else {
            self.start(k)?;
            Ok(json!({"outputActive": true}))
        }
    }
}

impl Backend for EngineHandle {
    fn snapshot(&self) -> Value {
        let c = self.shared.collection.lock();
        let mut mutes = Map::new();
        for s in c
            .sources
            .iter()
            .filter(|s| s.has_audio())
            .chain(c.global_audio.iter().map(|(_, s)| s))
        {
            mutes.insert(s.name.clone(), json!(s.muted));
        }
        json!({
            "program": c.current_program_scene,
            "preview": c.current_scene,
            "studio": self.studio(),
            "record": self.is_active(OutputKind::Recording),
            "stream": self.is_active(OutputKind::Streaming),
            "replay": self.is_active(OutputKind::ReplayBuffer),
            "mutes": mutes,
            "scenes": c.scene_order,
        })
    }

    fn request(&self, rt: &str, d: &Value) -> ReqResult {
        use OutputKind::*;
        match rt {
            "GetStats" => {
                let st = self.shared.stats.lock().clone();
                Ok(json!({
                    "cpuUsage": 0.0,
                    "memoryUsage": crate::engine::process_memory_bytes() as f64 / 1048576.0,
                    "activeFps": st.fps,
                    "averageFrameRenderTime": st.render_ms,
                    "renderSkippedFrames": st.skipped_frames,
                    "renderTotalFrames": st.total_frames,
                    "outputSkippedFrames": st.skipped_frames,
                    "outputTotalFrames": st.total_frames,
                }))
            }
            "GetSceneList" => {
                let c = self.shared.collection.lock();
                let n = c.scene_order.len();
                let scenes: Vec<Value> = c
                    .scene_order
                    .iter()
                    .enumerate()
                    .rev()
                    .map(|(i, s)| json!({"sceneName": s, "sceneIndex": n - 1 - i, "sceneUuid": c.source(s).map(|x| x.uuid.clone())}))
                    .collect();
                Ok(json!({
                    "currentProgramSceneName": c.current_program_scene,
                    "currentPreviewSceneName": if self.studio() { json!(c.current_scene) } else { Value::Null },
                    "scenes": scenes,
                }))
            }
            "GetCurrentProgramScene" => {
                let c = self.shared.collection.lock();
                Ok(
                    json!({"sceneName": c.current_program_scene, "currentProgramSceneName": c.current_program_scene}),
                )
            }
            "SetCurrentProgramScene" => {
                let name = need_str(d, "sceneName")?;
                if self.shared.collection.lock().scene(name).is_none() {
                    return Err(not_found("Scene"));
                }
                if !self.studio() {
                    self.shared.collection.lock().current_scene = name.to_string();
                }
                self.transition_to(name);
                Ok(Value::Null)
            }
            "GetCurrentPreviewScene" => {
                if !self.studio() {
                    return Err((
                        status::STUDIO_MODE_NOT_ACTIVE,
                        "Studio mode is not active".into(),
                    ));
                }
                let c = self.shared.collection.lock();
                Ok(
                    json!({"sceneName": c.current_scene, "currentPreviewSceneName": c.current_scene}),
                )
            }
            "SetCurrentPreviewScene" => {
                if !self.studio() {
                    return Err((
                        status::STUDIO_MODE_NOT_ACTIVE,
                        "Studio mode is not active".into(),
                    ));
                }
                let name = need_str(d, "sceneName")?;
                let mut c = self.shared.collection.lock();
                if c.scene(name).is_none() {
                    return Err(not_found("Scene"));
                }
                c.current_scene = name.to_string();
                Ok(Value::Null)
            }
            "TriggerStudioModeTransition" => {
                if !self.studio() {
                    return Err((
                        status::STUDIO_MODE_NOT_ACTIVE,
                        "Studio mode is not active".into(),
                    ));
                }
                let ps = self.shared.collection.lock().current_scene.clone();
                self.transition_to(&ps);
                Ok(Value::Null)
            }
            "GetStudioModeEnabled" => Ok(json!({"studioModeEnabled": self.studio()})),
            "SetStudioModeEnabled" => {
                let on = need(d, "studioModeEnabled")?.as_bool().unwrap_or(false);
                self.shared.studio_mode.store(on, Ordering::Relaxed);
                if !on {
                    let mut c = self.shared.collection.lock();
                    c.current_scene = c.current_program_scene.clone();
                }
                Ok(Value::Null)
            }
            "CreateScene" => {
                let name = need_str(d, "sceneName")?;
                let mut c = self.shared.collection.lock();
                if c.source(name).is_some() {
                    return Err((status::RESOURCE_ALREADY_EXISTS, "Name in use".into()));
                }
                c.add_scene(name);
                Ok(json!({"sceneUuid": c.source(name).map(|s| s.uuid.clone())}))
            }
            "RemoveScene" => {
                let name = need_str(d, "sceneName")?;
                let mut c = self.shared.collection.lock();
                if c.scene(name).is_none() {
                    return Err(not_found("Scene"));
                }
                if c.scenes.len() <= 1 {
                    return Err((
                        status::REQUEST_PROCESSING_FAILED,
                        "Cannot remove last scene".into(),
                    ));
                }
                c.remove_scene(name);
                Ok(Value::Null)
            }
            "GetInputList" => {
                let kind = d.get("inputKind").and_then(|x| x.as_str());
                let c = self.shared.collection.lock();
                let inputs: Vec<Value> = c
                    .global_audio
                    .iter()
                    .map(|(_, s)| s)
                    .chain(c.sources.iter().filter(|s| s.kind == SourceKind::Input))
                    .filter(|s| kind.map(|k| k == s.versioned_id || k == s.id).unwrap_or(true))
                    .map(|s| json!({"inputName": s.name, "inputUuid": s.uuid, "inputKind": s.versioned_id, "unversionedInputKind": s.id}))
                    .collect();
                Ok(json!({"inputs": inputs}))
            }
            "GetMediaInputStatus"
            | "SetMediaInputCursor"
            | "OffsetMediaInputCursor"
            | "TriggerMediaInputAction" => {
                let name = need_str(d, "inputName")?;
                let exists = {
                    let mut c = self.shared.collection.lock();
                    with_input(&mut c, name, |s| s.id == "ffmpeg_source")
                };
                match exists {
                    None => return Err(not_found("Input")),
                    Some(false) => {
                        return Err((
                            status::INVALID_INPUT_KIND,
                            "The specified input does not support media.".into(),
                        ))
                    }
                    Some(true) => {}
                }
                let ctl = self.shared.media(name);
                match rt {
                    "GetMediaInputStatus" => Ok(match ctl {
                        Some(c) => {
                            let st = c.state();
                            let playing = !matches!(
                                st,
                                crate::mf_media::state::NONE | crate::mf_media::state::ERROR
                            );
                            json!({
                                "mediaState": crate::mf_media::state::ws_name(st),
                                "mediaDuration": playing.then(|| c.duration_ms.load(Ordering::Relaxed)),
                                "mediaCursor": playing.then(|| c.cursor_ms.load(Ordering::Relaxed)),
                            })
                        }
                        None => {
                            json!({"mediaState": "OBS_MEDIA_STATE_NONE", "mediaDuration": null, "mediaCursor": null})
                        }
                    }),
                    "SetMediaInputCursor" | "OffsetMediaInputCursor" => {
                        let c = ctl.ok_or((
                            status::INVALID_RESOURCE_STATE,
                            "The media input must be playing or paused.".into(),
                        ))?;
                        let ms = if rt == "SetMediaInputCursor" {
                            need(d, "mediaCursor")?.as_f64().unwrap_or(0.0) as i64
                        } else {
                            c.cursor_ms.load(Ordering::Relaxed)
                                + need(d, "mediaCursorOffset")?.as_f64().unwrap_or(0.0) as i64
                        };
                        c.seek(ms);
                        Ok(Value::Null)
                    }
                    _ => {
                        let a = need_str(d, "mediaAction")?;
                        let c = ctl.ok_or((
                            status::INVALID_RESOURCE_STATE,
                            "The media input is not active.".into(),
                        ))?;
                        if !c.action(a) {
                            return Err((
                                status::INVALID_REQUEST_FIELD,
                                "Unknown mediaAction".into(),
                            ));
                        }
                        Ok(Value::Null)
                    }
                }
            }
            "GetInputMute" | "SetInputMute" | "ToggleInputMute" | "GetInputVolume"
            | "SetInputVolume" | "GetInputSettings" | "SetInputSettings" => {
                let name = need_str(d, "inputName")?.to_string();
                let mut c = self.shared.collection.lock();
                let rt = rt.to_string();
                let d = d.clone();
                with_input(&mut c, &name, move |s| -> ReqResult {
                    match rt.as_str() {
                        "GetInputMute" => Ok(json!({"inputMuted": s.muted})),
                        "SetInputMute" => {
                            s.muted = need(&d, "inputMuted")?.as_bool().unwrap_or(false);
                            Ok(Value::Null)
                        }
                        "ToggleInputMute" => {
                            s.muted = !s.muted;
                            Ok(json!({"inputMuted": s.muted}))
                        }
                        "GetInputVolume" => Ok(json!({
                            "inputVolumeMul": s.volume,
                            "inputVolumeDb": obsr_core::audio::mul_to_db(s.volume).max(-100.0),
                        })),
                        "SetInputVolume" => {
                            if let Some(m) = d.get("inputVolumeMul").and_then(|x| x.as_f64()) {
                                s.volume = m.clamp(0.0, 20.0) as f32;
                            } else if let Some(db) = d.get("inputVolumeDb").and_then(|x| x.as_f64())
                            {
                                s.volume =
                                    obsr_core::audio::db_to_mul(db.clamp(-100.0, 26.0) as f32);
                            } else {
                                return Err((
                                    status::MISSING_REQUEST_FIELD,
                                    "inputVolumeMul or inputVolumeDb".into(),
                                ));
                            }
                            Ok(Value::Null)
                        }
                        "GetInputSettings" => {
                            Ok(json!({"inputSettings": s.settings, "inputKind": s.versioned_id}))
                        }
                        _ => {
                            let new = need(&d, "inputSettings")?
                                .as_object()
                                .cloned()
                                .unwrap_or_default();
                            if d.get("overlay").and_then(|x| x.as_bool()).unwrap_or(true) {
                                for (k, v) in new {
                                    s.settings.insert(k, v);
                                }
                            } else {
                                s.settings = new;
                            }
                            Ok(Value::Null)
                        }
                    }
                })
                .unwrap_or_else(|| Err(not_found("Input")))
            }
            "GetSceneItemList"
            | "GetSceneItemId"
            | "GetSceneItemEnabled"
            | "SetSceneItemEnabled" => {
                let scene = need_str(d, "sceneName")?;
                let mut c = self.shared.collection.lock();
                let kinds: std::collections::HashMap<String, String> = c
                    .sources
                    .iter()
                    .map(|s| (s.name.clone(), s.versioned_id.clone()))
                    .collect();
                let sc = c.scene_mut(scene).ok_or_else(|| not_found("Scene"))?;
                match rt {
                    "GetSceneItemList" => {
                        let items: Vec<Value> = sc
                            .items
                            .iter()
                            .enumerate()
                            .map(|(i, it)| json!({
                                "sceneItemId": it.id, "sceneItemIndex": i, "sourceName": it.source,
                                "sceneItemEnabled": it.visible, "sceneItemLocked": it.locked,
                                "inputKind": kinds.get(&it.source),
                            }))
                            .collect();
                        Ok(json!({"sceneItems": items}))
                    }
                    "GetSceneItemId" => {
                        let src = need_str(d, "sourceName")?;
                        sc.items
                            .iter()
                            .find(|i| i.source == src)
                            .map(|i| json!({"sceneItemId": i.id}))
                            .ok_or_else(|| not_found("Scene item"))
                    }
                    _ => {
                        let id = need(d, "sceneItemId")?.as_i64().unwrap_or(-1);
                        let it = sc.item_mut(id).ok_or_else(|| not_found("Scene item"))?;
                        if rt == "GetSceneItemEnabled" {
                            Ok(json!({"sceneItemEnabled": it.visible}))
                        } else {
                            it.visible = need(d, "sceneItemEnabled")?.as_bool().unwrap_or(true);
                            Ok(Value::Null)
                        }
                    }
                }
            }
            "GetSourceFilterList" | "SetSourceFilterEnabled" => {
                let name = need_str(d, "sourceName")?.to_string();
                let mut g = self.shared.collection.lock();
                let c = &mut *g;
                let rt = rt.to_string();
                let d = d.clone();
                let r = c
                    .sources
                    .iter_mut()
                    .chain(c.global_audio.iter_mut().map(|(_, s)| s))
                    .find(|s| s.name == name)
                    .map(|s| -> ReqResult {
                        if rt == "GetSourceFilterList" {
                            Ok(
                                json!({"filters": s.filters.iter().enumerate().map(|(i, f)| json!({
                                "filterName": f.name, "filterKind": f.id, "filterIndex": i,
                                "filterEnabled": f.enabled, "filterSettings": f.settings,
                            })).collect::<Vec<_>>()}),
                            )
                        } else {
                            let fname = need_str(&d, "filterName")?;
                            let f = s
                                .filters
                                .iter_mut()
                                .find(|f| f.name == fname)
                                .ok_or_else(|| not_found("Filter"))?;
                            f.enabled = need(&d, "filterEnabled")?.as_bool().unwrap_or(true);
                            Ok(Value::Null)
                        }
                    });
                r.unwrap_or_else(|| Err(not_found("Source")))
            }
            "GetCurrentSceneTransition" => {
                let c = self.shared.collection.lock();
                Ok(json!({
                    "transitionName": c.current_transition,
                    "transitionKind": c.transitions.iter().find(|t| t.name == c.current_transition).map(|t| t.id.clone()).unwrap_or_else(|| if c.current_transition == "Cut" { "cut_transition".into() } else { "fade_transition".into() }),
                    "transitionFixed": c.current_transition == "Cut",
                    "transitionDuration": c.transition_duration_ms,
                    "transitionConfigurable": false,
                }))
            }
            "SetCurrentSceneTransitionDuration" => {
                let ms = need(d, "transitionDuration")?
                    .as_u64()
                    .unwrap_or(300)
                    .clamp(50, 20000);
                self.shared.collection.lock().transition_duration_ms = ms as u32;
                Ok(Value::Null)
            }
            "GetRecordStatus" => Ok(self.output_status(Recording)),
            "GetStreamStatus" => Ok(self.output_status(Streaming)),
            "GetReplayBufferStatus" => Ok(json!({"outputActive": self.is_active(ReplayBuffer)})),
            "StartRecord" => self.start(Recording),
            "StopRecord" => self.stop(Recording),
            "ToggleRecord" => self.toggle(Recording),
            "StartStream" => self.start(Streaming),
            "StopStream" => self.stop(Streaming),
            "ToggleStream" => self.toggle(Streaming),
            "StartReplayBuffer" => self.start(ReplayBuffer),
            "StopReplayBuffer" => self.stop(ReplayBuffer),
            "ToggleReplayBuffer" => self.toggle(ReplayBuffer),
            "SaveReplayBuffer" => self
                .save_replay()
                .map(|_| Value::Null)
                .map_err(|e| (status::OUTPUT_NOT_RUNNING, e)),
            "PauseRecord" | "ResumeRecord" | "ToggleRecordPause" => {
                if !self.is_active(Recording) {
                    return Err((status::OUTPUT_NOT_RUNNING, "Not recording".into()));
                }
                let cur = self.shared.stats.lock().recording_paused;
                let want = match rt {
                    "PauseRecord" => true,
                    "ResumeRecord" => false,
                    _ => !cur,
                };
                self.set_recording_paused(want);
                Ok(if rt == "ToggleRecordPause" {
                    json!({"outputPaused": want})
                } else {
                    Value::Null
                })
            }
            "SplitRecordFile" => self
                .split_recording()
                .map(|_| Value::Null)
                .map_err(|e| (status::REQUEST_PROCESSING_FAILED, e)),
            "GetHotkeyList" => {
                let mut v: Vec<&str> = obsr_core::hotkey::FRONTEND_HOTKEYS
                    .iter()
                    .map(|(n, _)| *n)
                    .collect();
                v.extend(
                    obsr_core::hotkey::SOURCE_HOTKEYS_AUDIO
                        .iter()
                        .map(|(n, _)| *n),
                );
                Ok(json!({"hotkeys": v}))
            }
            "TriggerHotkeyByName" => {
                let n = need_str(d, "hotkeyName")?;
                self.shared.hotkey_events.lock().push(n.to_string());
                Ok(Value::Null)
            }
            "GetSceneCollectionList" | "GetProfileList" => {
                // answered by the frontend's file layout; current name from the collection
                let c = self.shared.collection.lock();
                Ok(if rt == "GetSceneCollectionList" {
                    json!({"currentSceneCollectionName": c.name, "sceneCollections": [c.name]})
                } else {
                    json!({"currentProfileName": "", "profiles": []})
                })
            }
            _ => self.request_ext(rt, d),
        }
    }
}
