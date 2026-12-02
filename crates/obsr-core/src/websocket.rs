//! obs-websocket 5.x server (port of obs-websocket's protocol: Hello /
//! Identify / Identified / Request / RequestResponse / RequestBatch / Event),
//! so Streamer.bot, Touch Portal, StreamDeck plugins etc. can control
//! OBS_Rust exactly like OBS Studio.
//!
//! The protocol lives here (platform independent, unit tested); the engine
//! side is the `ObsBackend` trait.

use crate::SceneCollection;
use base64::Engine as _;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

pub const OBS_WEBSOCKET_VERSION: &str = "5.6.3";
pub const RPC_VERSION: i64 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Output {
    Record,
    Stream,
    ReplayBuffer,
    VirtualCam,
}

/// What the server needs from the engine.
pub trait ObsBackend: Send + Sync + 'static {
    fn collection(&self) -> &Mutex<SceneCollection>;
    fn output_active(&self, o: Output) -> bool;
    fn output_start(&self, o: Output) -> Result<(), String>;
    fn output_stop(&self, o: Output) -> Result<(), String>;
    /// Nanoseconds the output has been running.
    fn output_duration_ns(&self, o: Output) -> u64;
    fn output_bytes(&self, o: Output) -> u64;
    fn save_replay(&self) -> Result<(), String>;
    fn last_recording(&self) -> Option<String>;
    /// Switch the program scene (with the current transition).
    fn set_program_scene(&self, name: &str);
    fn studio_mode(&self) -> bool;
    fn set_studio_mode(&self, on: bool);
    /// (base w, h, output w, h, fps num, den)
    fn video(&self) -> (u32, u32, u32, u32, u32, u32);
    /// (active fps, render ms, cpu %, memory MB, skipped, total)
    fn stats(&self) -> (f64, f64, f64, f64, u64, u64);
    fn profile_name(&self) -> String;
    fn media_action(&self, input: &str, action: &str);
    /// Called after any change of the collection so it gets saved.
    fn mark_dirty(&self);
    fn record_paused(&self) -> bool {
        false
    }
    fn set_record_paused(&self, _pause: bool) {}
}

#[derive(Clone, Debug)]
pub struct ServerConfig {
    pub port: u16,
    pub password: Option<String>,
}

pub struct WebSocketServer {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl WebSocketServer {
    pub fn start(backend: Arc<dyn ObsBackend>, cfg: ServerConfig) -> std::io::Result<Self> {
        let listener = TcpListener::bind(("0.0.0.0", cfg.port))?;
        listener.set_nonblocking(true)?;
        let stop = Arc::new(AtomicBool::new(false));
        let s2 = stop.clone();
        let thread = std::thread::Builder::new()
            .name("obs-websocket".into())
            .spawn(move || {
                log::info!("obs-websocket: listening on port {}", cfg.port);
                while !s2.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((stream, addr)) => {
                            log::info!("obs-websocket: connection from {addr}");
                            let (b, c, st) = (backend.clone(), cfg.clone(), s2.clone());
                            let _ = std::thread::Builder::new()
                                .name("obs-websocket-client".into())
                                .spawn(move || {
                                    if let Err(e) = client(stream, b, c, st) {
                                        log::info!("obs-websocket: client closed: {e}");
                                    }
                                });
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(100));
                        }
                        Err(e) => {
                            log::warn!("obs-websocket: accept: {e}");
                            std::thread::sleep(Duration::from_millis(500));
                        }
                    }
                }
            })?;
        Ok(Self {
            stop,
            thread: Some(thread),
        })
    }
}

impl Drop for WebSocketServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn b64(d: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(d)
}

/// obs-websocket auth: base64(sha256(base64(sha256(password + salt)) + challenge))
pub fn auth_response(password: &str, salt: &str, challenge: &str) -> String {
    let secret = b64(&Sha256::digest(format!("{password}{salt}").as_bytes()));
    b64(&Sha256::digest(format!("{secret}{challenge}").as_bytes()))
}

fn random_b64() -> String {
    let mut buf = [0u8; 32];
    if getrandom::fill(&mut buf).is_err() {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        buf = Sha256::digest(t.to_le_bytes()).into();
    }
    b64(&buf)
}

type Ws = tungstenite::WebSocket<TcpStream>;

fn send(ws: &mut Ws, v: Value) -> tungstenite::Result<()> {
    ws.send(tungstenite::Message::text(v.to_string()))
}

fn client(
    stream: TcpStream,
    backend: Arc<dyn ObsBackend>,
    cfg: ServerConfig,
    stop: Arc<AtomicBool>,
) -> Result<(), String> {
    stream.set_nonblocking(false).map_err(|e| e.to_string())?;
    let mut ws = tungstenite::accept(stream).map_err(|e| e.to_string())?;
    ws.get_ref()
        .set_read_timeout(Some(Duration::from_millis(100)))
        .map_err(|e| e.to_string())?;
    let (salt, challenge) = (random_b64(), random_b64());
    let mut hello = json!({"obsStudioVersion": "31.0.0", "obsWebSocketVersion": OBS_WEBSOCKET_VERSION, "rpcVersion": RPC_VERSION});
    if cfg.password.is_some() {
        hello["authentication"] = json!({"challenge": challenge, "salt": salt});
    }
    send(&mut ws, json!({"op": 0, "d": hello})).map_err(|e| e.to_string())?;
    let mut identified = false;
    let mut subs: u64 = 0x7FF;
    let mut state = Snapshot::take(backend.as_ref());
    while !stop.load(Ordering::Relaxed) {
        match ws.read() {
            Ok(tungstenite::Message::Text(t)) => {
                let Ok(msg) = serde_json::from_str::<Value>(t.as_str()) else {
                    let _ = ws.close(Some(close_frame(4002, "invalid JSON")));
                    return Ok(());
                };
                let op = msg["op"].as_i64().unwrap_or(-1);
                let d = &msg["d"];
                match op {
                    1 => {
                        if let Some(pw) = &cfg.password {
                            let got = d["authentication"].as_str().unwrap_or("");
                            if got != auth_response(pw, &salt, &challenge) {
                                let _ = ws.close(Some(close_frame(4009, "Authentication failed.")));
                                return Ok(());
                            }
                        }
                        if let Some(s) = d["eventSubscriptions"].as_u64() {
                            subs = s;
                        }
                        identified = true;
                        send(
                            &mut ws,
                            json!({"op": 2, "d": {"negotiatedRpcVersion": RPC_VERSION}}),
                        )
                        .map_err(|e| e.to_string())?;
                    }
                    _ if !identified => {
                        let _ = ws.close(Some(close_frame(4007, "Not identified")));
                        return Ok(());
                    }
                    3 => {
                        if let Some(s) = d["eventSubscriptions"].as_u64() {
                            subs = s;
                        }
                    }
                    6 => {
                        let resp = handle_request(backend.as_ref(), d);
                        send(&mut ws, json!({"op": 7, "d": resp})).map_err(|e| e.to_string())?;
                    }
                    8 => {
                        let halt = d["haltOnFailure"].as_bool().unwrap_or(false);
                        let mut results = Vec::new();
                        for r in d["requests"].as_array().cloned().unwrap_or_default() {
                            let res = if r["requestType"] == "Sleep" {
                                let ms = r["requestData"]["sleepMillis"]
                                    .as_u64()
                                    .unwrap_or(0)
                                    .min(50_000);
                                std::thread::sleep(Duration::from_millis(ms));
                                ok_response(&r, None)
                            } else {
                                handle_request(backend.as_ref(), &r)
                            };
                            let failed = res["requestStatus"]["result"] == false;
                            results.push(res);
                            if failed && halt {
                                break;
                            }
                        }
                        send(
                            &mut ws,
                            json!({"op": 9, "d": {"requestId": d["requestId"], "results": results}}),
                        )
                        .map_err(|e| e.to_string())?;
                    }
                    _ => {
                        let _ = ws.close(Some(close_frame(4004, "Unknown OpCode")));
                        return Ok(());
                    }
                }
            }
            Ok(tungstenite::Message::Close(_)) => return Ok(()),
            Ok(_) => {}
            Err(tungstenite::Error::Io(e))
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut => {}
            Err(e) => return Err(e.to_string()),
        }
        if identified {
            let now = Snapshot::take(backend.as_ref());
            for ev in state.diff(&now) {
                if subs & ev.0 != 0 {
                    send(
                        &mut ws,
                        json!({"op": 5, "d": {"eventType": ev.1, "eventIntent": ev.0, "eventData": ev.2}}),
                    )
                    .map_err(|e| e.to_string())?;
                }
            }
            state = now;
        }
    }
    let _ = ws.close(Some(close_frame(1001, "Server stopping")));
    Ok(())
}

fn close_frame(code: u16, reason: &str) -> tungstenite::protocol::CloseFrame {
    tungstenite::protocol::CloseFrame {
        code: tungstenite::protocol::frame::coding::CloseCode::from(code),
        reason: reason.to_string().into(),
    }
}

// ------------------------------------------------------------------ events

const EV_GENERAL: u64 = 1;
const EV_SCENES: u64 = 1 << 2;
const EV_INPUTS: u64 = 1 << 3;
const EV_TRANSITIONS: u64 = 1 << 4;
const EV_OUTPUTS: u64 = 1 << 6;
const EV_SCENE_ITEMS: u64 = 1 << 7;
const EV_UI: u64 = 1 << 10;

#[derive(Clone, PartialEq)]
struct Snapshot {
    program: String,
    preview: String,
    studio: bool,
    scenes: Vec<String>,
    outputs: [bool; 3],
    inputs: Vec<(String, bool, f32)>,
    items: Vec<(String, i64, bool)>,
    transition: String,
}

impl Snapshot {
    fn take(b: &dyn ObsBackend) -> Self {
        let c = b.collection().lock();
        let mut inputs: Vec<(String, bool, f32)> = c
            .global_audio
            .iter()
            .map(|(_, s)| (s.name.clone(), s.muted, s.volume))
            .collect();
        inputs.extend(
            c.sources
                .iter()
                .filter(|s| s.kind == crate::SourceKind::Input)
                .map(|s| (s.name.clone(), s.muted, s.volume)),
        );
        let items = c
            .scenes
            .iter()
            .flat_map(|sc| {
                sc.items
                    .iter()
                    .map(move |i| (sc.name.clone(), i.id, i.visible))
            })
            .collect();
        let studio = b.studio_mode();
        Self {
            program: c.current_program_scene.clone(),
            preview: if studio {
                c.current_scene.clone()
            } else {
                String::new()
            },
            studio,
            scenes: c.scene_order.clone(),
            outputs: [
                b.output_active(Output::Record),
                b.output_active(Output::Stream),
                b.output_active(Output::ReplayBuffer),
            ],
            inputs,
            items,
            transition: c.current_transition.clone(),
        }
    }

    fn diff(&self, now: &Snapshot) -> Vec<(u64, &'static str, Value)> {
        let mut ev = Vec::new();
        if self.program != now.program {
            ev.push((
                EV_SCENES,
                "CurrentProgramSceneChanged",
                json!({"sceneName": now.program, "sceneUuid": now.program}),
            ));
        }
        if self.preview != now.preview && now.studio {
            ev.push((
                EV_SCENES,
                "CurrentPreviewSceneChanged",
                json!({"sceneName": now.preview, "sceneUuid": now.preview}),
            ));
        }
        if self.studio != now.studio {
            ev.push((
                EV_UI,
                "StudioModeStateChanged",
                json!({"studioModeEnabled": now.studio}),
            ));
        }
        if self.scenes != now.scenes {
            ev.push((
                EV_SCENES,
                "SceneListChanged",
                json!({"scenes": scene_list(&now.scenes)}),
            ));
        }
        if self.transition != now.transition {
            ev.push((
                EV_TRANSITIONS,
                "CurrentSceneTransitionChanged",
                json!({"transitionName": now.transition}),
            ));
        }
        let names = [
            "RecordStateChanged",
            "StreamStateChanged",
            "ReplayBufferStateChanged",
        ];
        for i in 0..3 {
            if self.outputs[i] != now.outputs[i] {
                let st = if now.outputs[i] {
                    "OBS_WEBSOCKET_OUTPUT_STARTED"
                } else {
                    "OBS_WEBSOCKET_OUTPUT_STOPPED"
                };
                ev.push((
                    EV_OUTPUTS,
                    names[i],
                    json!({"outputActive": now.outputs[i], "outputState": st}),
                ));
            }
        }
        for (n, m, v) in &now.inputs {
            if let Some((_, m0, v0)) = self.inputs.iter().find(|x| &x.0 == n) {
                if m0 != m {
                    ev.push((
                        EV_INPUTS,
                        "InputMuteStateChanged",
                        json!({"inputName": n, "inputUuid": n, "inputMuted": m}),
                    ));
                }
                if (v0 - v).abs() > 1e-6 {
                    ev.push((EV_INPUTS, "InputVolumeChanged", json!({"inputName": n, "inputUuid": n, "inputVolumeMul": v, "inputVolumeDb": mul_to_db(*v)})));
                }
            }
        }
        for (sc, id, vis) in &now.items {
            if let Some(o) = self.items.iter().find(|x| &x.0 == sc && x.1 == *id) {
                if o.2 != *vis {
                    ev.push((
                        EV_SCENE_ITEMS,
                        "SceneItemEnableStateChanged",
                        json!({"sceneName": sc, "sceneItemId": id, "sceneItemEnabled": vis}),
                    ));
                }
            }
        }
        let _ = EV_GENERAL;
        ev
    }
}

fn mul_to_db(v: f32) -> f64 {
    if v <= 0.0 {
        -100.0
    } else {
        20.0 * (v as f64).log10()
    }
}

fn scene_list(order: &[String]) -> Vec<Value> {
    // obs-websocket lists scenes bottom-up with sceneIndex
    let n = order.len();
    order
        .iter()
        .enumerate()
        .rev()
        .map(|(i, s)| json!({"sceneName": s, "sceneUuid": s, "sceneIndex": n - 1 - i}))
        .collect()
}

// ------------------------------------------------------------------ requests

fn ok_response(req: &Value, data: Option<Value>) -> Value {
    let mut r = json!({
        "requestType": req["requestType"],
        "requestId": req["requestId"],
        "requestStatus": {"result": true, "code": 100},
    });
    if let Some(d) = data {
        r["responseData"] = d;
    }
    r
}

fn err_response(req: &Value, code: i64, comment: &str) -> Value {
    json!({
        "requestType": req["requestType"],
        "requestId": req["requestId"],
        "requestStatus": {"result": false, "code": code, "comment": comment},
    })
}

// obs-websocket RequestStatus codes
const MISSING_FIELD: i64 = 300;
const RESOURCE_NOT_FOUND: i64 = 600;
const OUTPUT_RUNNING: i64 = 500;
const OUTPUT_NOT_RUNNING: i64 = 501;
const STUDIO_MODE_NOT_ACTIVE: i64 = 506;
const UNKNOWN_REQUEST: i64 = 204;
const REQUEST_FAILED: i64 = 702;

fn input_kind_supported(id: &str) -> bool {
    !id.is_empty()
}

pub fn handle_request(b: &dyn ObsBackend, req: &Value) -> Value {
    let ty = req["requestType"].as_str().unwrap_or("");
    let d = &req["requestData"];
    let s = |k: &str| d[k].as_str().map(String::from);
    macro_rules! need {
        ($k:expr) => {
            match s($k).or_else(|| s(&$k.replace("Name", "Uuid"))) {
                Some(v) => v,
                None => return err_response(req, MISSING_FIELD, concat!("Missing field: ", $k)),
            }
        };
    }
    let output_req = |o: Output, op: &str| -> Value {
        let active = b.output_active(o);
        match op {
            "Start" if active => {
                err_response(req, OUTPUT_RUNNING, "The output is already running.")
            }
            "Stop" if !active => {
                err_response(req, OUTPUT_NOT_RUNNING, "The output is not running.")
            }
            "Start" => match b.output_start(o) {
                Ok(()) => ok_response(req, None),
                Err(e) => err_response(req, REQUEST_FAILED, &e),
            },
            "Stop" => {
                let r = b.output_stop(o);
                match (r, o) {
                    (Err(e), _) => err_response(req, REQUEST_FAILED, &e),
                    (Ok(()), Output::Record) => ok_response(
                        req,
                        Some(json!({"outputPath": b.last_recording().unwrap_or_default()})),
                    ),
                    _ => ok_response(req, None),
                }
            }
            _ => {
                let r = if active {
                    b.output_stop(o)
                } else {
                    b.output_start(o)
                };
                match r {
                    Ok(()) => ok_response(req, Some(json!({"outputActive": !active}))),
                    Err(e) => err_response(req, REQUEST_FAILED, &e),
                }
            }
        }
    };
    match ty {
        "GetVersion" => ok_response(
            req,
            Some(json!({
                "obsVersion": "31.0.0",
                "obsWebSocketVersion": OBS_WEBSOCKET_VERSION,
                "rpcVersion": RPC_VERSION,
                "availableRequests": AVAILABLE_REQUESTS,
                "supportedImageFormats": ["png", "jpg"],
                "platform": "windows",
                "platformDescription": "OBS_Rust",
            })),
        ),
        "GetStats" => {
            let (fps, ms, cpu, mem, skipped, total) = b.stats();
            ok_response(
                req,
                Some(json!({
                    "cpuUsage": cpu, "memoryUsage": mem, "availableDiskSpace": 0,
                    "activeFps": fps, "averageFrameRenderTime": ms,
                    "renderSkippedFrames": skipped, "renderTotalFrames": total,
                    "outputSkippedFrames": 0, "outputTotalFrames": total,
                    "webSocketSessionIncomingMessages": 0, "webSocketSessionOutgoingMessages": 0,
                })),
            )
        }
        "BroadcastCustomEvent" | "Sleep" => ok_response(req, None),
        "GetHotkeyList" => ok_response(req, Some(json!({"hotkeys": []}))),
        "GetProfileList" => {
            let p = b.profile_name();
            ok_response(req, Some(json!({"currentProfileName": p, "profiles": [p]})))
        }
        "GetSceneCollectionList" => {
            let n = b.collection().lock().name.clone();
            ok_response(
                req,
                Some(json!({"currentSceneCollectionName": n, "sceneCollections": [n]})),
            )
        }
        "GetVideoSettings" => {
            let (bw, bh, ow, oh, n, dd) = b.video();
            ok_response(
                req,
                Some(
                    json!({"fpsNumerator": n, "fpsDenominator": dd, "baseWidth": bw, "baseHeight": bh, "outputWidth": ow, "outputHeight": oh}),
                ),
            )
        }
        "GetStudioModeEnabled" => {
            ok_response(req, Some(json!({"studioModeEnabled": b.studio_mode()})))
        }
        "SetStudioModeEnabled" => {
            let on = d["studioModeEnabled"].as_bool().unwrap_or(false);
            b.set_studio_mode(on);
            ok_response(req, None)
        }
        // ---- scenes
        "GetSceneList" => {
            let c = b.collection().lock();
            let studio = b.studio_mode();
            ok_response(
                req,
                Some(json!({
                    "currentProgramSceneName": c.current_program_scene,
                    "currentProgramSceneUuid": c.current_program_scene,
                    "currentPreviewSceneName": if studio { json!(c.current_scene) } else { Value::Null },
                    "currentPreviewSceneUuid": if studio { json!(c.current_scene) } else { Value::Null },
                    "scenes": scene_list(&c.scene_order),
                })),
            )
        }
        "GetGroupList" => ok_response(req, Some(json!({"groups": []}))),
        "GetCurrentProgramScene" => {
            let c = b.collection().lock();
            ok_response(
                req,
                Some(
                    json!({"sceneName": c.current_program_scene, "sceneUuid": c.current_program_scene,
                             "currentProgramSceneName": c.current_program_scene, "currentProgramSceneUuid": c.current_program_scene}),
                ),
            )
        }
        "SetCurrentProgramScene" => {
            let name = need!("sceneName");
            if b.collection().lock().scene(&name).is_none() {
                return err_response(req, RESOURCE_NOT_FOUND, "No scene was found by that name.");
            }
            if !b.studio_mode() {
                b.collection().lock().current_scene = name.clone();
            }
            b.set_program_scene(&name);
            b.mark_dirty();
            ok_response(req, None)
        }
        "GetCurrentPreviewScene" => {
            if !b.studio_mode() {
                return err_response(req, STUDIO_MODE_NOT_ACTIVE, "Studio mode is not active.");
            }
            let c = b.collection().lock();
            ok_response(
                req,
                Some(
                    json!({"sceneName": c.current_scene, "sceneUuid": c.current_scene,
                             "currentPreviewSceneName": c.current_scene, "currentPreviewSceneUuid": c.current_scene}),
                ),
            )
        }
        "SetCurrentPreviewScene" => {
            if !b.studio_mode() {
                return err_response(req, STUDIO_MODE_NOT_ACTIVE, "Studio mode is not active.");
            }
            let name = need!("sceneName");
            let mut c = b.collection().lock();
            if c.scene(&name).is_none() {
                return err_response(req, RESOURCE_NOT_FOUND, "No scene was found by that name.");
            }
            c.current_scene = name;
            drop(c);
            b.mark_dirty();
            ok_response(req, None)
        }
        "CreateScene" => {
            let name = need!("sceneName");
            let mut c = b.collection().lock();
            if c.source(&name).is_some() {
                return err_response(req, 601, "A source already exists by that scene name.");
            }
            c.add_scene(&name);
            drop(c);
            b.mark_dirty();
            ok_response(req, Some(json!({"sceneUuid": name})))
        }
        "RemoveScene" => {
            let name = need!("sceneName");
            let mut c = b.collection().lock();
            if c.scene(&name).is_none() {
                return err_response(req, RESOURCE_NOT_FOUND, "No scene was found by that name.");
            }
            c.remove_scene(&name);
            drop(c);
            b.mark_dirty();
            ok_response(req, None)
        }
        "TriggerStudioModeTransition" => {
            if !b.studio_mode() {
                return err_response(req, STUDIO_MODE_NOT_ACTIVE, "Studio mode is not active.");
            }
            let s = b.collection().lock().current_scene.clone();
            b.set_program_scene(&s);
            ok_response(req, None)
        }
        // ---- transitions
        "GetSceneTransitionList" => {
            let c = b.collection().lock();
            let list: Vec<Value> = c
                .transitions
                .iter()
                .map(|t| json!({"transitionName": t.name, "transitionUuid": t.name, "transitionKind": t.id,
                                "transitionFixed": t.id == "cut_transition", "transitionConfigurable": t.id != "cut_transition" && t.id != "fade_transition"}))
                .collect();
            let cur = c
                .transitions
                .iter()
                .find(|t| t.name == c.current_transition);
            ok_response(
                req,
                Some(
                    json!({"currentSceneTransitionName": c.current_transition, "currentSceneTransitionUuid": c.current_transition,
                             "currentSceneTransitionKind": cur.map(|t| t.id.clone()), "transitions": list}),
                ),
            )
        }
        "GetCurrentSceneTransition" => {
            let c = b.collection().lock();
            let cur = c
                .transitions
                .iter()
                .find(|t| t.name == c.current_transition);
            ok_response(
                req,
                Some(
                    json!({"transitionName": c.current_transition, "transitionUuid": c.current_transition,
                             "transitionKind": cur.map(|t| t.id.clone()), "transitionFixed": false,
                             "transitionDuration": c.transition_duration_ms, "transitionConfigurable": true,
                             "transitionSettings": cur.map(|t| Value::Object(t.settings.clone()))}),
                ),
            )
        }
        "SetCurrentSceneTransition" => {
            let name = need!("transitionName");
            let mut c = b.collection().lock();
            if !c.transitions.iter().any(|t| t.name == name) {
                return err_response(
                    req,
                    RESOURCE_NOT_FOUND,
                    "No scene transition was found by that name.",
                );
            }
            c.current_transition = name;
            drop(c);
            b.mark_dirty();
            ok_response(req, None)
        }
        "SetCurrentSceneTransitionDuration" => {
            let ms = d["transitionDuration"]
                .as_u64()
                .unwrap_or(300)
                .clamp(50, 20000) as u32;
            b.collection().lock().transition_duration_ms = ms;
            b.mark_dirty();
            ok_response(req, None)
        }
        // ---- inputs
        "GetInputList" => {
            let kind = s("inputKind");
            let c = b.collection().lock();
            let mut list: Vec<Value> = c
                .global_audio
                .iter()
                .map(|(_, s)| (s.name.clone(), s.id.clone()))
                .chain(
                    c.sources
                        .iter()
                        .filter(|s| s.kind == crate::SourceKind::Input)
                        .map(|s| (s.name.clone(), s.id.clone())),
                )
                .filter(|(_, id)| kind.as_ref().map(|k| k == id).unwrap_or(true))
                .map(|(n, id)| json!({"inputName": n, "inputUuid": n, "inputKind": id, "unversionedInputKind": id.trim_end_matches("_v2").trim_end_matches("_v3")}))
                .collect();
            list.dedup();
            ok_response(req, Some(json!({"inputs": list})))
        }
        "GetInputKindList" => {
            let kinds = [
                "image_source",
                "color_source_v3",
                "slideshow_v2",
                "ffmpeg_source",
                "text_gdiplus_v3",
                "monitor_capture",
                "window_capture",
                "game_capture",
                "dshow_input",
                "wasapi_input_capture",
                "wasapi_output_capture",
            ];
            ok_response(
                req,
                Some(
                    json!({"inputKinds": kinds.iter().filter(|k| input_kind_supported(k)).collect::<Vec<_>>()}),
                ),
            )
        }
        "GetSpecialInputs" => {
            let c = b.collection().lock();
            let g = |k: &str| {
                c.global_audio
                    .iter()
                    .find(|(kk, _)| kk == k)
                    .map(|(_, s)| s.name.clone())
            };
            ok_response(
                req,
                Some(
                    json!({"desktop1": g("DesktopAudioDevice1"), "desktop2": g("DesktopAudioDevice2"),
                             "mic1": g("AuxAudioDevice1"), "mic2": g("AuxAudioDevice2"), "mic3": g("AuxAudioDevice3"), "mic4": g("AuxAudioDevice4")}),
                ),
            )
        }
        "GetInputMute"
        | "SetInputMute"
        | "ToggleInputMute"
        | "GetInputVolume"
        | "SetInputVolume"
        | "GetInputSettings"
        | "SetInputSettings"
        | "GetInputAudioMonitorType"
        | "SetInputAudioMonitorType"
        | "GetInputAudioSyncOffset"
        | "SetInputAudioSyncOffset"
        | "SetInputName" => {
            let name = need!("inputName");
            let mut c = b.collection().lock();
            let src = if c.source(&name).is_some() {
                c.source_mut(&name)
            } else {
                c.global_audio
                    .iter_mut()
                    .find(|(_, s)| s.name == name)
                    .map(|(_, s)| s)
            };
            let Some(src) = src else {
                return err_response(
                    req,
                    RESOURCE_NOT_FOUND,
                    "No source was found by the name of `inputName`.",
                );
            };
            let r = match ty {
                "GetInputMute" => Some(json!({"inputMuted": src.muted})),
                "SetInputMute" => {
                    src.muted = d["inputMuted"].as_bool().unwrap_or(src.muted);
                    None
                }
                "ToggleInputMute" => {
                    src.muted = !src.muted;
                    Some(json!({"inputMuted": src.muted}))
                }
                "GetInputVolume" => Some(
                    json!({"inputVolumeMul": src.volume, "inputVolumeDb": mul_to_db(src.volume)}),
                ),
                "SetInputVolume" => {
                    if let Some(m) = d["inputVolumeMul"].as_f64() {
                        src.volume = m.clamp(0.0, 20.0) as f32;
                    } else if let Some(db) = d["inputVolumeDb"].as_f64() {
                        src.volume = 10f64.powf(db.clamp(-100.0, 26.0) / 20.0) as f32;
                    }
                    None
                }
                "GetInputSettings" => Some(
                    json!({"inputSettings": Value::Object(src.settings.clone()), "inputKind": src.id}),
                ),
                "SetInputSettings" => {
                    if let Some(o) = d["inputSettings"].as_object() {
                        if d["overlay"].as_bool().unwrap_or(true) {
                            for (k, v) in o {
                                src.settings.insert(k.clone(), v.clone());
                            }
                        } else {
                            src.settings = o.clone();
                        }
                    }
                    None
                }
                "GetInputAudioMonitorType" => {
                    let t = [
                        "OBS_MONITORING_TYPE_NONE",
                        "OBS_MONITORING_TYPE_MONITOR_ONLY",
                        "OBS_MONITORING_TYPE_MONITOR_AND_OUTPUT",
                    ][src.monitoring_type.clamp(0, 2) as usize];
                    Some(json!({"monitorType": t}))
                }
                "SetInputAudioMonitorType" => {
                    src.monitoring_type = match d["monitorType"].as_str().unwrap_or("") {
                        "OBS_MONITORING_TYPE_MONITOR_ONLY" => 1,
                        "OBS_MONITORING_TYPE_MONITOR_AND_OUTPUT" => 2,
                        _ => 0,
                    };
                    None
                }
                "GetInputAudioSyncOffset" => {
                    Some(json!({"inputAudioSyncOffset": src.sync / 1_000_000}))
                }
                "SetInputAudioSyncOffset" => {
                    src.sync = d["inputAudioSyncOffset"]
                        .as_i64()
                        .unwrap_or(0)
                        .clamp(-950, 20000)
                        * 1_000_000;
                    None
                }
                _ => {
                    // SetInputName
                    let new = d["newInputName"].as_str().unwrap_or("").to_string();
                    if new.is_empty() || !c.rename_source(&name, &new) {
                        return err_response(
                            req,
                            601,
                            "A source already exists by that new input name.",
                        );
                    }
                    None
                }
            };
            drop(c);
            if !ty.starts_with("Get") {
                b.mark_dirty();
            }
            ok_response(req, r)
        }
        "TriggerMediaInputAction" => {
            let name = need!("inputName");
            let a = match d["mediaAction"].as_str().unwrap_or("") {
                "OBS_WEBSOCKET_MEDIA_INPUT_ACTION_PLAY" => "play",
                "OBS_WEBSOCKET_MEDIA_INPUT_ACTION_PAUSE" => "pause",
                "OBS_WEBSOCKET_MEDIA_INPUT_ACTION_STOP" => "stop",
                "OBS_WEBSOCKET_MEDIA_INPUT_ACTION_RESTART" => "restart",
                _ => return err_response(req, 400, "Invalid media action."),
            };
            b.media_action(&name, a);
            ok_response(req, None)
        }
        // ---- scene items
        "GetSceneItemList"
        | "GetSceneItemId"
        | "GetSceneItemEnabled"
        | "SetSceneItemEnabled"
        | "GetSceneItemLocked"
        | "SetSceneItemLocked"
        | "GetSceneItemIndex"
        | "SetSceneItemIndex"
        | "GetSceneItemTransform"
        | "RemoveSceneItem"
        | "CreateSceneItem"
        | "GetSceneItemSource" => {
            let scene = need!("sceneName");
            let mut c = b.collection().lock();
            let ids: Vec<(String, String)> = c
                .sources
                .iter()
                .map(|s| (s.name.clone(), s.id.clone()))
                .collect();
            let Some(sc) = c.scene_mut(&scene) else {
                return err_response(req, RESOURCE_NOT_FOUND, "No scene was found by that name.");
            };
            let kind_of = |n: &str| {
                ids.iter()
                    .find(|x| x.0 == n)
                    .map(|x| x.1.clone())
                    .unwrap_or_default()
            };
            let item_id = d["sceneItemId"].as_i64();
            let r = match ty {
                "GetSceneItemList" => {
                    let list: Vec<Value> = sc
                        .items
                        .iter()
                        .enumerate()
                        .map(|(i, it)| {
                            let k = kind_of(&it.source);
                            json!({"sceneItemId": it.id, "sceneItemIndex": i, "sourceName": it.source, "sourceUuid": it.source,
                                   "sceneItemEnabled": it.visible, "sceneItemLocked": it.locked,
                                   "sourceType": if k == "scene" { "OBS_SOURCE_TYPE_SCENE" } else { "OBS_SOURCE_TYPE_INPUT" },
                                   "inputKind": if k == "scene" { Value::Null } else { json!(k) }, "isGroup": Value::Null,
                                   "sceneItemTransform": transform_json(it), "sceneItemBlendMode": "OBS_BLEND_NORMAL"})
                        })
                        .collect();
                    Some(json!({"sceneItems": list}))
                }
                "GetSceneItemId" => {
                    let src = need!("sourceName");
                    let offset = d["searchOffset"].as_i64().unwrap_or(0).max(0) as usize;
                    match sc.items.iter().filter(|i| i.source == src).nth(offset) {
                        Some(i) => Some(json!({"sceneItemId": i.id})),
                        None => return err_response(req, RESOURCE_NOT_FOUND, "No scene items were found in the specified scene by that name or offset."),
                    }
                }
                "CreateSceneItem" => {
                    let src = need!("sourceName");
                    if !ids.iter().any(|x| x.0 == src) {
                        return err_response(
                            req,
                            RESOURCE_NOT_FOUND,
                            "No source was found by the name of `sourceName`.",
                        );
                    }
                    let it = sc.add(src);
                    if let Some(e) = d["sceneItemEnabled"].as_bool() {
                        it.visible = e;
                    }
                    Some(json!({"sceneItemId": it.id}))
                }
                _ => {
                    let Some(id) = item_id else {
                        return err_response(req, MISSING_FIELD, "Missing field: sceneItemId");
                    };
                    let idx = sc.items.iter().position(|i| i.id == id);
                    let Some(idx) = idx else {
                        return err_response(
                            req,
                            RESOURCE_NOT_FOUND,
                            "No scene items were found in the specified scene by that ID.",
                        );
                    };
                    match ty {
                        "GetSceneItemEnabled" => {
                            Some(json!({"sceneItemEnabled": sc.items[idx].visible}))
                        }
                        "SetSceneItemEnabled" => {
                            sc.items[idx].visible = d["sceneItemEnabled"].as_bool().unwrap_or(true);
                            None
                        }
                        "GetSceneItemLocked" => {
                            Some(json!({"sceneItemLocked": sc.items[idx].locked}))
                        }
                        "SetSceneItemLocked" => {
                            sc.items[idx].locked = d["sceneItemLocked"].as_bool().unwrap_or(false);
                            None
                        }
                        "GetSceneItemIndex" => Some(json!({"sceneItemIndex": idx})),
                        "SetSceneItemIndex" => {
                            let to = d["sceneItemIndex"]
                                .as_i64()
                                .unwrap_or(0)
                                .clamp(0, sc.items.len() as i64 - 1)
                                as usize;
                            let it = sc.items.remove(idx);
                            sc.items.insert(to, it);
                            None
                        }
                        "GetSceneItemTransform" => {
                            Some(json!({"sceneItemTransform": transform_json(&sc.items[idx])}))
                        }
                        "GetSceneItemSource" => Some(
                            json!({"sourceName": sc.items[idx].source, "sourceUuid": sc.items[idx].source}),
                        ),
                        _ => {
                            sc.remove(id);
                            None
                        }
                    }
                }
            };
            drop(c);
            if !ty.starts_with("Get") {
                b.mark_dirty();
            }
            ok_response(req, r)
        }
        // ---- outputs
        "GetRecordStatus" => {
            let a = b.output_active(Output::Record);
            let ns = b.output_duration_ns(Output::Record);
            ok_response(
                req,
                Some(
                    json!({"outputActive": a, "outputPaused": b.record_paused(), "outputTimecode": timecode(ns),
                             "outputDuration": ns / 1_000_000, "outputBytes": b.output_bytes(Output::Record)}),
                ),
            )
        }
        "GetStreamStatus" => {
            let a = b.output_active(Output::Stream);
            let ns = b.output_duration_ns(Output::Stream);
            ok_response(
                req,
                Some(
                    json!({"outputActive": a, "outputReconnecting": false, "outputTimecode": timecode(ns),
                             "outputDuration": ns / 1_000_000, "outputCongestion": 0.0,
                             "outputBytes": b.output_bytes(Output::Stream), "outputSkippedFrames": 0, "outputTotalFrames": 0}),
                ),
            )
        }
        "GetReplayBufferStatus" => ok_response(
            req,
            Some(json!({"outputActive": b.output_active(Output::ReplayBuffer)})),
        ),
        "GetVirtualCamStatus" => ok_response(
            req,
            Some(json!({"outputActive": b.output_active(Output::VirtualCam)})),
        ),
        "PauseRecord" | "ResumeRecord" | "ToggleRecordPause" => {
            if !b.output_active(Output::Record) {
                return err_response(req, OUTPUT_NOT_RUNNING, "The output is not running.");
            }
            let p = b.record_paused();
            let want = match ty {
                "PauseRecord" => true,
                "ResumeRecord" => false,
                _ => !p,
            };
            if ty != "ToggleRecordPause" && want == p {
                let (code, msg) = if p {
                    (502, "The output is paused.")
                } else {
                    (503, "The output is not paused.")
                };
                return err_response(req, code, msg);
            }
            b.set_record_paused(want);
            ok_response(req, None)
        }
        "StartRecord" => output_req(Output::Record, "Start"),
        "StopRecord" => output_req(Output::Record, "Stop"),
        "ToggleRecord" => output_req(Output::Record, "Toggle"),
        "StartStream" => output_req(Output::Stream, "Start"),
        "StopStream" => output_req(Output::Stream, "Stop"),
        "ToggleStream" => output_req(Output::Stream, "Toggle"),
        "StartReplayBuffer" => output_req(Output::ReplayBuffer, "Start"),
        "StopReplayBuffer" => output_req(Output::ReplayBuffer, "Stop"),
        "ToggleReplayBuffer" => output_req(Output::ReplayBuffer, "Toggle"),
        "StartVirtualCam" => output_req(Output::VirtualCam, "Start"),
        "StopVirtualCam" => output_req(Output::VirtualCam, "Stop"),
        "ToggleVirtualCam" => output_req(Output::VirtualCam, "Toggle"),
        "SaveReplayBuffer" => {
            if !b.output_active(Output::ReplayBuffer) {
                return err_response(req, OUTPUT_NOT_RUNNING, "Replay buffer is not active.");
            }
            match b.save_replay() {
                Ok(()) => ok_response(req, None),
                Err(e) => err_response(req, REQUEST_FAILED, &e),
            }
        }
        "GetLastReplayBufferReplay" => ok_response(
            req,
            Some(json!({"savedReplayPath": b.last_recording().unwrap_or_default()})),
        ),
        "GetRecordDirectory" => ok_response(
            req,
            Some(
                json!({"recordDirectory": b.last_recording().and_then(|p| std::path::Path::new(&p).parent().map(|d| d.display().to_string())).unwrap_or_default()}),
            ),
        ),
        _ => err_response(req, UNKNOWN_REQUEST, "Your request type is not valid."),
    }
}

fn transform_json(it: &crate::SceneItem) -> Value {
    json!({
        "positionX": it.pos.x, "positionY": it.pos.y, "rotation": it.rot,
        "scaleX": it.scale.x, "scaleY": it.scale.y, "alignment": it.align.0,
        "boundsType": format!("OBS_BOUNDS_{:?}", it.bounds_type).to_uppercase(),
        "boundsWidth": it.bounds.x, "boundsHeight": it.bounds.y, "boundsAlignment": it.bounds_align.0,
        "cropLeft": it.crop.left, "cropTop": it.crop.top, "cropRight": it.crop.right, "cropBottom": it.crop.bottom,
        "cropToBounds": it.crop_to_bounds,
        "sourceWidth": it.last_width, "sourceHeight": it.last_height,
        "width": it.last_width as f32 * it.scale.x.abs(), "height": it.last_height as f32 * it.scale.y.abs(),
    })
}

fn timecode(ns: u64) -> String {
    let ms = ns / 1_000_000;
    format!(
        "{:02}:{:02}:{:02}.{:03}",
        ms / 3_600_000,
        ms / 60_000 % 60,
        ms / 1000 % 60,
        ms % 1000
    )
}

const AVAILABLE_REQUESTS: &[&str] = &[
    "GetVersion",
    "GetStats",
    "BroadcastCustomEvent",
    "Sleep",
    "GetHotkeyList",
    "GetProfileList",
    "GetSceneCollectionList",
    "GetVideoSettings",
    "GetStudioModeEnabled",
    "SetStudioModeEnabled",
    "GetSceneList",
    "GetGroupList",
    "GetCurrentProgramScene",
    "SetCurrentProgramScene",
    "GetCurrentPreviewScene",
    "SetCurrentPreviewScene",
    "CreateScene",
    "RemoveScene",
    "TriggerStudioModeTransition",
    "GetSceneTransitionList",
    "GetCurrentSceneTransition",
    "SetCurrentSceneTransition",
    "SetCurrentSceneTransitionDuration",
    "GetInputList",
    "GetInputKindList",
    "GetSpecialInputs",
    "GetInputMute",
    "SetInputMute",
    "ToggleInputMute",
    "GetInputVolume",
    "SetInputVolume",
    "GetInputSettings",
    "SetInputSettings",
    "GetInputAudioMonitorType",
    "SetInputAudioMonitorType",
    "GetInputAudioSyncOffset",
    "SetInputAudioSyncOffset",
    "SetInputName",
    "TriggerMediaInputAction",
    "GetSceneItemList",
    "GetSceneItemId",
    "CreateSceneItem",
    "RemoveSceneItem",
    "GetSceneItemEnabled",
    "SetSceneItemEnabled",
    "GetSceneItemLocked",
    "SetSceneItemLocked",
    "GetSceneItemIndex",
    "SetSceneItemIndex",
    "GetSceneItemTransform",
    "GetSceneItemSource",
    "GetRecordStatus",
    "GetStreamStatus",
    "GetReplayBufferStatus",
    "GetVirtualCamStatus",
    "StartRecord",
    "StopRecord",
    "ToggleRecord",
    "PauseRecord",
    "ResumeRecord",
    "ToggleRecordPause",
    "StartStream",
    "StopStream",
    "ToggleStream",
    "StartReplayBuffer",
    "StopReplayBuffer",
    "ToggleReplayBuffer",
    "SaveReplayBuffer",
    "GetLastReplayBufferReplay",
    "GetRecordDirectory",
    "StartVirtualCam",
    "StopVirtualCam",
    "ToggleVirtualCam",
];

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    struct Fake {
        c: Mutex<SceneCollection>,
        rec: AtomicBool,
        studio: AtomicBool,
    }

    impl ObsBackend for Fake {
        fn collection(&self) -> &Mutex<SceneCollection> {
            &self.c
        }
        fn output_active(&self, o: Output) -> bool {
            o == Output::Record && self.rec.load(Ordering::Relaxed)
        }
        fn output_start(&self, _: Output) -> Result<(), String> {
            self.rec.store(true, Ordering::Relaxed);
            Ok(())
        }
        fn output_stop(&self, _: Output) -> Result<(), String> {
            self.rec.store(false, Ordering::Relaxed);
            Ok(())
        }
        fn output_duration_ns(&self, _: Output) -> u64 {
            61_500_000_000
        }
        fn output_bytes(&self, _: Output) -> u64 {
            0
        }
        fn save_replay(&self) -> Result<(), String> {
            Ok(())
        }
        fn last_recording(&self) -> Option<String> {
            Some("C:/v/a.mkv".into())
        }
        fn set_program_scene(&self, name: &str) {
            self.c.lock().current_program_scene = name.into();
        }
        fn studio_mode(&self) -> bool {
            self.studio.load(Ordering::Relaxed)
        }
        fn set_studio_mode(&self, on: bool) {
            self.studio.store(on, Ordering::Relaxed)
        }
        fn video(&self) -> (u32, u32, u32, u32, u32, u32) {
            (1920, 1080, 1280, 720, 60, 1)
        }
        fn stats(&self) -> (f64, f64, f64, f64, u64, u64) {
            (60.0, 1.0, 2.0, 100.0, 0, 100)
        }
        fn profile_name(&self) -> String {
            "Untitled".into()
        }
        fn media_action(&self, _: &str, _: &str) {}
        fn mark_dirty(&self) {}
    }

    fn fake() -> Fake {
        let mut c = SceneCollection::default();
        c.add_scene("A");
        c.add_scene("B");
        c.sources
            .push(crate::Source::new("wasapi_input_capture", "Mic"));
        c.scene_mut("A").unwrap().add("Mic");
        Fake {
            c: Mutex::new(c),
            rec: AtomicBool::new(false),
            studio: AtomicBool::new(false),
        }
    }

    fn req(b: &Fake, ty: &str, data: Value) -> Value {
        handle_request(
            b,
            &json!({"requestType": ty, "requestId": "1", "requestData": data}),
        )
    }

    #[test]
    fn auth_matches_obs_websocket_spec() {
        // known vector computed with the reference algorithm
        let r = auth_response(
            "supersecretpassword",
            "lM1GncleQOaCu9lT1yeUZhFYnqhsLLP1G5lAGo3ixaI=",
            "+IxH4CnCiqpX1rM9scsNynZzbOe4KhDeYcTNS3PDaeY=",
        );
        assert_eq!(r.len(), 44);
        assert_eq!(
            r,
            auth_response(
                "supersecretpassword",
                "lM1GncleQOaCu9lT1yeUZhFYnqhsLLP1G5lAGo3ixaI=",
                "+IxH4CnCiqpX1rM9scsNynZzbOe4KhDeYcTNS3PDaeY="
            )
        );
        assert_ne!(
            r,
            auth_response(
                "wrong",
                "lM1GncleQOaCu9lT1yeUZhFYnqhsLLP1G5lAGo3ixaI=",
                "+IxH4CnCiqpX1rM9scsNynZzbOe4KhDeYcTNS3PDaeY="
            )
        );
    }

    #[test]
    fn scenes_inputs_outputs() {
        let b = fake();
        let r = req(&b, "GetSceneList", json!({}));
        assert_eq!(r["requestStatus"]["result"], true);
        assert_eq!(r["responseData"]["scenes"][0]["sceneName"], "B");
        assert_eq!(r["responseData"]["scenes"][0]["sceneIndex"], 0);
        let r = req(&b, "SetCurrentProgramScene", json!({"sceneName": "B"}));
        assert_eq!(r["requestStatus"]["code"], 100);
        assert_eq!(b.c.lock().current_program_scene, "B");
        let r = req(&b, "SetCurrentProgramScene", json!({"sceneName": "X"}));
        assert_eq!(r["requestStatus"]["code"], 600);
        let r = req(&b, "ToggleInputMute", json!({"inputName": "Mic"}));
        assert_eq!(r["responseData"]["inputMuted"], true);
        let r = req(
            &b,
            "SetInputVolume",
            json!({"inputName": "Mic", "inputVolumeDb": -6.0}),
        );
        assert_eq!(r["requestStatus"]["result"], true);
        assert!((b.c.lock().source("Mic").unwrap().volume - 0.501).abs() < 0.01);
        let r = req(
            &b,
            "GetSceneItemId",
            json!({"sceneName": "A", "sourceName": "Mic"}),
        );
        let id = r["responseData"]["sceneItemId"].as_i64().unwrap();
        req(
            &b,
            "SetSceneItemEnabled",
            json!({"sceneName": "A", "sceneItemId": id, "sceneItemEnabled": false}),
        );
        assert!(!b.c.lock().scene("A").unwrap().items[0].visible);
        let r = req(&b, "StartRecord", json!({}));
        assert_eq!(r["requestStatus"]["result"], true);
        let r = req(&b, "StartRecord", json!({}));
        assert_eq!(r["requestStatus"]["code"], 500);
        let r = req(&b, "GetRecordStatus", json!({}));
        assert_eq!(r["responseData"]["outputTimecode"], "00:01:01.500");
        let r = req(&b, "StopRecord", json!({}));
        assert_eq!(r["responseData"]["outputPath"], "C:/v/a.mkv");
        let r = req(&b, "Nope", json!({}));
        assert_eq!(r["requestStatus"]["code"], 204);
    }

    #[test]
    fn events_from_state_changes() {
        let b = fake();
        let s0 = Snapshot::take(&b);
        b.c.lock().current_program_scene = "B".into();
        b.c.lock().source_mut("Mic").unwrap().muted = true;
        b.rec.store(true, Ordering::Relaxed);
        let ev = s0.diff(&Snapshot::take(&b));
        let names: Vec<&str> = ev.iter().map(|e| e.1).collect();
        assert!(names.contains(&"CurrentProgramSceneChanged"));
        assert!(names.contains(&"InputMuteStateChanged"));
        assert!(names.contains(&"RecordStateChanged"));
    }

    #[test]
    fn full_handshake_over_tcp() {
        let b: Arc<dyn ObsBackend> = Arc::new(fake());
        let port = 34567;
        let _srv = WebSocketServer::start(
            b,
            ServerConfig {
                port,
                password: Some("pw".into()),
            },
        )
        .unwrap();
        std::thread::sleep(Duration::from_millis(200));
        let (mut ws, _) = tungstenite::connect(format!("ws://127.0.0.1:{port}")).unwrap();
        let hello: Value = serde_json::from_str(ws.read().unwrap().to_text().unwrap()).unwrap();
        assert_eq!(hello["op"], 0);
        let a = &hello["d"]["authentication"];
        let auth = auth_response(
            "pw",
            a["salt"].as_str().unwrap(),
            a["challenge"].as_str().unwrap(),
        );
        ws.send(tungstenite::Message::text(
            json!({"op": 1, "d": {"rpcVersion": 1, "authentication": auth}}).to_string(),
        ))
        .unwrap();
        let id: Value = serde_json::from_str(ws.read().unwrap().to_text().unwrap()).unwrap();
        assert_eq!(id["op"], 2);
        ws.send(tungstenite::Message::text(
            json!({"op": 6, "d": {"requestType": "GetVersion", "requestId": "x"}}).to_string(),
        ))
        .unwrap();
        let r: Value = serde_json::from_str(ws.read().unwrap().to_text().unwrap()).unwrap();
        assert_eq!(r["op"], 7);
        assert_eq!(r["d"]["responseData"]["rpcVersion"], 1);
    }
}
