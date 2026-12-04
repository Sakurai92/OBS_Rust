//! Host side of obs-browser's `window.obsstudio` API and its events
//! (port of obs-browser browser-client.cpp OnProcessMessageReceived and the
//! frontend event → DispatchJSEvent mapping in obs-browser-plugin.cpp).

use crate::engine::{EngineHandle, OutputKind};
use crate::websocket::Backend;
use serde_json::{json, Value};

/// obs-browser ControlLevel required for each call.
pub fn level_for(m: &str) -> Option<u8> {
    Some(match m {
        "getStatus" => 1,
        "getCurrentScene" | "getScenes" | "getTransitions" | "getCurrentTransition" => 2,
        "saveReplayBuffer" => 3,
        "startReplayBuffer" | "stopReplayBuffer" | "setCurrentScene" | "setCurrentTransition" => 4,
        "startStreaming" | "stopStreaming" | "startRecording" | "stopRecording"
        | "pauseRecording" | "unpauseRecording" | "startVirtualcam" | "stopVirtualcam" => 5,
        _ => return None,
    })
}

fn scene_obj(h: &EngineHandle, name: &str) -> Value {
    let p = h.shared.profile.lock();
    json!({"name": name, "width": p.base_width, "height": p.base_height})
}

/// Answer one `obsstudio.*` call. Calls above the source's control level
/// are ignored (obs-browser does not run them either); the reply is null.
pub fn handle(h: &EngineHandle, level: u8, m: &str, a: &Value) -> Value {
    match level_for(m) {
        Some(l) if l <= level => {}
        _ => return Value::Null,
    }
    let req = |rt: &str, d: Value| h.request(rt, &d).is_ok();
    match m {
        "getStatus" => json!({
            "recording": h.is_active(OutputKind::Recording),
            "paused": h.shared.stats.lock().recording_paused,
            "replaybuffer": h.is_active(OutputKind::ReplayBuffer),
            "streaming": h.is_active(OutputKind::Streaming),
            "virtualcam": h.virtualcam_active(),
        }),
        "getCurrentScene" => {
            let n = h.shared.collection.lock().current_program_scene.clone();
            scene_obj(h, &n)
        }
        "getScenes" => json!(h.shared.collection.lock().scene_order),
        "getTransitions" => {
            let c = h.shared.collection.lock();
            let mut v = vec!["Cut".to_string(), "Fade".to_string()];
            v.extend(c.transitions.iter().map(|t| t.name.clone()));
            json!(v)
        }
        "getCurrentTransition" => json!(h.shared.collection.lock().current_transition),
        "setCurrentScene" => json!(req(
            "SetCurrentProgramScene",
            json!({"sceneName": a.as_str().unwrap_or("")})
        )),
        "setCurrentTransition" => json!(req(
            "SetCurrentSceneTransition",
            json!({"transitionName": a.as_str().unwrap_or("")})
        )),
        _ => {
            let rt = match m {
                "saveReplayBuffer" => "SaveReplayBuffer",
                "startReplayBuffer" => "StartReplayBuffer",
                "stopReplayBuffer" => "StopReplayBuffer",
                "startStreaming" => "StartStream",
                "stopStreaming" => "StopStream",
                "startRecording" => "StartRecord",
                "stopRecording" => "StopRecord",
                "pauseRecording" => "PauseRecord",
                "unpauseRecording" => "ResumeRecord",
                "startVirtualcam" => "StartVirtualCam",
                "stopVirtualcam" => "StopVirtualCam",
                _ => return Value::Null,
            };
            json!(req(rt, json!({})))
        }
    }
}

/// Frontend state diffed for events.
#[derive(Clone, Default, PartialEq)]
pub struct State {
    pub program: String,
    pub transition: String,
    pub scenes: Vec<String>,
    pub stream: bool,
    pub record: bool,
    pub paused: bool,
    pub replay: bool,
    pub vcam: bool,
    pub replay_saved: Option<std::path::PathBuf>,
}

impl State {
    pub fn read(h: &EngineHandle) -> Self {
        let (program, transition, scenes) = {
            let c = h.shared.collection.lock();
            (
                c.current_program_scene.clone(),
                c.current_transition.clone(),
                c.scene_order.clone(),
            )
        };
        Self {
            program,
            transition,
            scenes,
            stream: h.is_active(OutputKind::Streaming),
            record: h.is_active(OutputKind::Recording),
            paused: h.shared.stats.lock().recording_paused,
            replay: h.is_active(OutputKind::ReplayBuffer),
            vcam: h.virtualcam_active(),
            replay_saved: h.shared.last_replay.lock().clone(),
        }
    }
}

/// obs-browser events for a state change, (name, detail).
pub fn events(h: &EngineHandle, old: &State, new: &State) -> Vec<(&'static str, Value)> {
    let mut ev = Vec::new();
    if old.program != new.program {
        ev.push(("obsSceneChanged", scene_obj(h, &new.program)));
    }
    if old.scenes != new.scenes {
        ev.push(("obsSceneListChanged", json!(new.scenes)));
    }
    if old.transition != new.transition {
        ev.push(("obsTransitionChanged", json!({"name": new.transition})));
    }
    let mut onoff = |was: bool, is: bool, on: [&'static str; 2], off: [&'static str; 2]| {
        if !was && is {
            ev.push((on[0], Value::Null));
            ev.push((on[1], Value::Null));
        } else if was && !is {
            ev.push((off[0], Value::Null));
            ev.push((off[1], Value::Null));
        }
    };
    onoff(
        old.stream,
        new.stream,
        ["obsStreamingStarting", "obsStreamingStarted"],
        ["obsStreamingStopping", "obsStreamingStopped"],
    );
    onoff(
        old.record,
        new.record,
        ["obsRecordingStarting", "obsRecordingStarted"],
        ["obsRecordingStopping", "obsRecordingStopped"],
    );
    onoff(
        old.replay,
        new.replay,
        ["obsReplaybufferStarting", "obsReplaybufferStarted"],
        ["obsReplaybufferStopping", "obsReplaybufferStopped"],
    );
    if new.record && old.paused != new.paused {
        ev.push((
            if new.paused {
                "obsRecordingPaused"
            } else {
                "obsRecordingUnpaused"
            },
            Value::Null,
        ));
    }
    if old.vcam != new.vcam {
        ev.push((
            if new.vcam {
                "obsVirtualcamStarted"
            } else {
                "obsVirtualcamStopped"
            },
            Value::Null,
        ));
    }
    if new.replay_saved.is_some() && old.replay_saved != new.replay_saved {
        ev.push(("obsReplaybufferSaved", Value::Null));
    }
    ev
}
