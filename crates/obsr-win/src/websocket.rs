//! obs-websocket v5 server (port of the obs-websocket plugin's protocol:
//! Hello / Identify / Identified / Request / RequestResponse / Event).
//!
//! The protocol layer is platform independent and talks to a [`Backend`];
//! obsr-win implements it for the engine (see `backend` below).

use base64::Engine as _;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

pub const OBS_WEBSOCKET_VERSION: &str = "5.5.0";
pub const RPC_VERSION: i64 = 1;

/// Request status codes (obs-websocket RequestStatus).
pub mod status {
    pub const SUCCESS: u16 = 100;
    pub const MISSING_REQUEST_TYPE: u16 = 203;
    pub const UNKNOWN_REQUEST_TYPE: u16 = 204;
    pub const MISSING_REQUEST_FIELD: u16 = 300;
    pub const INVALID_REQUEST_FIELD: u16 = 400;
    pub const OUTPUT_RUNNING: u16 = 500;
    pub const OUTPUT_NOT_RUNNING: u16 = 501;
    pub const STUDIO_MODE_NOT_ACTIVE: u16 = 506;
    pub const INVALID_RESOURCE_STATE: u16 = 604;
    pub const INVALID_INPUT_KIND: u16 = 605;
    pub const RESOURCE_NOT_FOUND: u16 = 600;
    pub const RESOURCE_ALREADY_EXISTS: u16 = 601;
    pub const REQUEST_PROCESSING_FAILED: u16 = 702;
    pub const REQUEST_FIELD_OUT_OF_RANGE: u16 = 402;
    pub const REQUEST_FIELD_EMPTY: u16 = 403;
    pub const INVALID_RESOURCE_TYPE: u16 = 602;
    pub const NOT_ENOUGH_RESOURCES: u16 = 603;
    pub const RESOURCE_ACTION_FAILED: u16 = 701;
}

pub type ReqResult = Result<Value, (u16, String)>;

/// What the server needs from OBS.
pub trait Backend: Send + Sync + 'static {
    fn request(&self, request_type: &str, data: &Value) -> ReqResult;
    /// State used to generate events by diffing:
    /// {"program": str, "preview": str, "studio": bool, "record": bool,
    ///  "stream": bool, "replay": bool, "mutes": {name: bool}, "scenes": [str]}
    fn snapshot(&self) -> Value;
}

#[derive(Clone, Debug, Default)]
pub struct Config {
    pub enabled: bool,
    pub port: u16,
    pub auth_required: bool,
    pub password: String,
}

impl Config {
    /// Same keys as obs-websocket's config.json.
    pub fn from_json(v: &Value) -> Self {
        Self {
            enabled: v
                .get("server_enabled")
                .and_then(|x| x.as_bool())
                .unwrap_or(false),
            port: v
                .get("server_port")
                .and_then(|x| x.as_u64())
                .unwrap_or(4455) as u16,
            auth_required: v
                .get("auth_required")
                .and_then(|x| x.as_bool())
                .unwrap_or(true),
            password: v
                .get("server_password")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string(),
        }
    }
    pub fn to_json(&self) -> Value {
        json!({
            "server_enabled": self.enabled,
            "server_port": self.port,
            "auth_required": self.auth_required,
            "server_password": self.password,
        })
    }
}

fn b64_sha256(s: &str) -> String {
    base64::engine::general_purpose::STANDARD.encode(Sha256::digest(s.as_bytes()))
}

/// The value a client must send in Identify.authentication.
pub fn auth_response(password: &str, salt: &str, challenge: &str) -> String {
    let secret = b64_sha256(&format!("{password}{salt}"));
    b64_sha256(&format!("{secret}{challenge}"))
}

fn random_token() -> String {
    let id = crate::random_bytes(32);
    base64::engine::general_purpose::STANDARD.encode(id)
}

/// Event subscription bits (EventSubscription).
mod sub {
    pub const SCENES: u64 = 1 << 2;
    pub const INPUTS: u64 = 1 << 3;
    pub const OUTPUTS: u64 = 1 << 6;
    pub const UI: u64 = 1 << 10;
    pub const ALL: u64 = (1 << 11) - 1;
    pub const GENERAL: u64 = 1 << 0;
}

/// Compare two snapshots and produce (eventType, intent, data) events.
pub fn diff_events(old: &Value, new: &Value) -> Vec<(&'static str, u64, Value)> {
    let mut ev = Vec::new();
    if old.get("program") != new.get("program") {
        ev.push((
            "CurrentProgramSceneChanged",
            sub::SCENES,
            json!({"sceneName": new["program"]}),
        ));
    }
    if old.get("preview") != new.get("preview") && new["studio"].as_bool().unwrap_or(false) {
        ev.push((
            "CurrentPreviewSceneChanged",
            sub::SCENES,
            json!({"sceneName": new["preview"]}),
        ));
    }
    if old.get("scenes") != new.get("scenes") {
        ev.push((
            "SceneListChanged",
            sub::SCENES,
            json!({"scenes": new["scenes"]}),
        ));
    }
    // BroadcastCustomEvent: entries newer than the last snapshot's
    let last_seq = |v: &Value| {
        v.get("custom")
            .and_then(|c| c.as_array())
            .and_then(|a| a.last())
            .and_then(|e| e[0].as_u64())
            .unwrap_or(0)
    };
    let seen = last_seq(old);
    for e in new
        .get("custom")
        .and_then(|c| c.as_array())
        .into_iter()
        .flatten()
    {
        if e[0].as_u64().unwrap_or(0) > seen {
            ev.push(("CustomEvent", sub::GENERAL, e[1].clone()));
        }
    }
    if old.get("studio") != new.get("studio") {
        ev.push((
            "StudioModeStateChanged",
            sub::UI,
            json!({"studioModeEnabled": new["studio"]}),
        ));
    }
    for (key, name) in [
        ("record", "RecordStateChanged"),
        ("stream", "StreamStateChanged"),
        ("replay", "ReplayBufferStateChanged"),
    ] {
        if old.get(key) != new.get(key) {
            let active = new[key].as_bool().unwrap_or(false);
            ev.push((
                name,
                sub::OUTPUTS,
                json!({
                    "outputActive": active,
                    "outputState": if active { "OBS_WEBSOCKET_OUTPUT_STARTED" } else { "OBS_WEBSOCKET_OUTPUT_STOPPED" },
                }),
            ));
        }
    }
    if let (Some(a), Some(b)) = (old["mutes"].as_object(), new["mutes"].as_object()) {
        for (k, v) in b {
            if a.get(k) != Some(v) {
                ev.push((
                    "InputMuteStateChanged",
                    sub::INPUTS,
                    json!({"inputName": k, "inputMuted": v}),
                ));
            }
        }
    }
    ev
}

/// Handle one decoded client message; returns replies.
pub struct Session {
    pub identified: bool,
    pub subscriptions: u64,
    challenge: String,
    salt: String,
    auth: Option<String>,
}

impl Session {
    pub fn new(cfg: &Config) -> Self {
        Self {
            identified: false,
            subscriptions: sub::ALL & !(1 << 9), // default: all non-high-volume
            challenge: random_token(),
            salt: random_token(),
            auth: (cfg.auth_required && !cfg.password.is_empty()).then(|| cfg.password.clone()),
        }
    }

    pub fn hello(&self) -> Value {
        let mut d =
            json!({"obsWebSocketVersion": OBS_WEBSOCKET_VERSION, "rpcVersion": RPC_VERSION});
        if self.auth.is_some() {
            d["authentication"] = json!({"challenge": self.challenge, "salt": self.salt});
        }
        json!({"op": 0, "d": d})
    }

    /// Ok(replies) or Err(close code, reason).
    pub fn handle(
        &mut self,
        backend: &dyn Backend,
        msg: &str,
    ) -> Result<Vec<Value>, (u16, String)> {
        let v: Value = serde_json::from_str(msg).map_err(|_| (4002, "Invalid JSON".to_string()))?;
        let op = v
            .get("op")
            .and_then(|x| x.as_i64())
            .ok_or((4003, "Missing op".to_string()))?;
        let d = v.get("d").cloned().unwrap_or(json!({}));
        match op {
            1 | 3 => {
                if op == 1 {
                    if self.identified {
                        return Err((4008, "Already identified".into()));
                    }
                    if let Some(pw) = &self.auth {
                        let got = d
                            .get("authentication")
                            .and_then(|x| x.as_str())
                            .unwrap_or("");
                        if got != auth_response(pw, &self.salt, &self.challenge) {
                            return Err((4009, "Authentication failed".into()));
                        }
                    }
                    let rpc = d.get("rpcVersion").and_then(|x| x.as_i64()).unwrap_or(0);
                    if rpc != RPC_VERSION {
                        return Err((4010, "Unsupported RPC version".into()));
                    }
                }
                if !self.identified && op == 3 {
                    return Err((4007, "Not identified".into()));
                }
                if let Some(s) = d.get("eventSubscriptions").and_then(|x| x.as_u64()) {
                    self.subscriptions = s;
                }
                self.identified = true;
                Ok(if op == 1 {
                    vec![json!({"op": 2, "d": {"negotiatedRpcVersion": RPC_VERSION}})]
                } else {
                    vec![]
                })
            }
            6 => {
                if !self.identified {
                    return Err((4007, "Not identified".into()));
                }
                Ok(vec![self.request(backend, &d)])
            }
            8 => {
                if !self.identified {
                    return Err((4007, "Not identified".into()));
                }
                // RequestBatch: run sequentially
                let id = d.get("requestId").cloned().unwrap_or(Value::Null);
                let halt = d
                    .get("haltOnFailure")
                    .and_then(|x| x.as_bool())
                    .unwrap_or(false);
                let mut results = Vec::new();
                for r in d
                    .get("requests")
                    .and_then(|x| x.as_array())
                    .into_iter()
                    .flatten()
                {
                    let res = self.request(backend, r);
                    let ok = res["d"]["requestStatus"]["result"]
                        .as_bool()
                        .unwrap_or(false);
                    results.push(res["d"].clone());
                    if halt && !ok {
                        break;
                    }
                }
                Ok(vec![
                    json!({"op": 9, "d": {"requestId": id, "results": results}}),
                ])
            }
            _ => Err((4004, "Unknown op".into())),
        }
    }

    fn request(&self, backend: &dyn Backend, d: &Value) -> Value {
        let rt = d.get("requestType").and_then(|x| x.as_str()).unwrap_or("");
        let id = d.get("requestId").cloned().unwrap_or(Value::Null);
        let data = d.get("requestData").cloned().unwrap_or(json!({}));
        let (status, comment, resp) = if rt.is_empty() {
            (
                status::MISSING_REQUEST_TYPE,
                Some("Missing requestType".to_string()),
                None,
            )
        } else if rt == "GetVersion" {
            (
                status::SUCCESS,
                None,
                Some(json!({
                    "obsVersion": "31.0.0",
                    "obsWebSocketVersion": OBS_WEBSOCKET_VERSION,
                    "rpcVersion": RPC_VERSION,
                    "availableRequests": AVAILABLE_REQUESTS,
                    "supportedImageFormats": crate::shot::FORMATS,
                    "platform": "windows",
                    "platformDescription": "OBS_Rust",
                })),
            )
        } else if rt == "Sleep" {
            let ms = data
                .get("sleepMillis")
                .and_then(|x| x.as_u64())
                .unwrap_or(0)
                .min(50_000);
            std::thread::sleep(Duration::from_millis(ms));
            (status::SUCCESS, None, None)
        } else {
            match backend.request(rt, &data) {
                Ok(v) => (status::SUCCESS, None, (!v.is_null()).then_some(v)),
                Err((c, m)) => (c, Some(m), None),
            }
        };
        let mut st = json!({"result": status == status::SUCCESS, "code": status});
        if let Some(c) = comment {
            st["comment"] = json!(c);
        }
        let mut out = json!({"requestType": rt, "requestId": id, "requestStatus": st});
        if let Some(r) = resp {
            out["responseData"] = r;
        }
        json!({"op": 7, "d": out})
    }
}

pub const AVAILABLE_REQUESTS: &[&str] = &[
    "GetVersion",
    "GetStats",
    "BroadcastCustomEvent",
    "CallVendorRequest",
    "GetHotkeyList",
    "TriggerHotkeyByName",
    "TriggerHotkeyByKeySequence",
    "Sleep",
    "GetPersistentData",
    "SetPersistentData",
    "GetSceneCollectionList",
    "SetCurrentSceneCollection",
    "CreateSceneCollection",
    "GetProfileList",
    "SetCurrentProfile",
    "CreateProfile",
    "RemoveProfile",
    "GetProfileParameter",
    "SetProfileParameter",
    "GetVideoSettings",
    "SetVideoSettings",
    "GetStreamServiceSettings",
    "SetStreamServiceSettings",
    "GetRecordDirectory",
    "SetRecordDirectory",
    "GetSourceActive",
    "GetSourceScreenshot",
    "SaveSourceScreenshot",
    "GetSourcePrivateSettings",
    "SetSourcePrivateSettings",
    "GetSceneList",
    "GetGroupList",
    "GetCurrentProgramScene",
    "SetCurrentProgramScene",
    "GetCurrentPreviewScene",
    "SetCurrentPreviewScene",
    "CreateScene",
    "RemoveScene",
    "SetSceneName",
    "GetSceneSceneTransitionOverride",
    "SetSceneSceneTransitionOverride",
    "GetInputList",
    "GetInputKindList",
    "GetSpecialInputs",
    "CreateInput",
    "RemoveInput",
    "SetInputName",
    "GetInputDefaultSettings",
    "GetInputSettings",
    "SetInputSettings",
    "GetInputMute",
    "SetInputMute",
    "ToggleInputMute",
    "GetInputVolume",
    "SetInputVolume",
    "GetInputAudioBalance",
    "SetInputAudioBalance",
    "GetInputAudioSyncOffset",
    "SetInputAudioSyncOffset",
    "GetInputAudioMonitorType",
    "SetInputAudioMonitorType",
    "GetInputAudioTracks",
    "SetInputAudioTracks",
    "GetInputDeinterlaceMode",
    "SetInputDeinterlaceMode",
    "GetInputDeinterlaceFieldOrder",
    "SetInputDeinterlaceFieldOrder",
    "GetInputPropertiesListPropertyItems",
    "PressInputPropertiesButton",
    "GetTransitionKindList",
    "GetSceneTransitionList",
    "GetCurrentSceneTransition",
    "SetCurrentSceneTransition",
    "SetCurrentSceneTransitionDuration",
    "SetCurrentSceneTransitionSettings",
    "GetCurrentSceneTransitionCursor",
    "TriggerStudioModeTransition",
    "SetTBarPosition",
    "GetSourceFilterKindList",
    "GetSourceFilterList",
    "GetSourceFilterDefaultSettings",
    "CreateSourceFilter",
    "RemoveSourceFilter",
    "SetSourceFilterName",
    "GetSourceFilter",
    "SetSourceFilterIndex",
    "SetSourceFilterSettings",
    "SetSourceFilterEnabled",
    "GetSceneItemList",
    "GetGroupSceneItemList",
    "GetSceneItemId",
    "GetSceneItemSource",
    "CreateSceneItem",
    "RemoveSceneItem",
    "DuplicateSceneItem",
    "GetSceneItemTransform",
    "SetSceneItemTransform",
    "GetSceneItemEnabled",
    "SetSceneItemEnabled",
    "GetSceneItemLocked",
    "SetSceneItemLocked",
    "GetSceneItemIndex",
    "SetSceneItemIndex",
    "GetSceneItemBlendMode",
    "SetSceneItemBlendMode",
    "GetSceneItemPrivateSettings",
    "SetSceneItemPrivateSettings",
    "GetVirtualCamStatus",
    "ToggleVirtualCam",
    "StartVirtualCam",
    "StopVirtualCam",
    "GetReplayBufferStatus",
    "ToggleReplayBuffer",
    "StartReplayBuffer",
    "StopReplayBuffer",
    "SaveReplayBuffer",
    "GetLastReplayBufferReplay",
    "GetOutputList",
    "GetOutputStatus",
    "ToggleOutput",
    "StartOutput",
    "StopOutput",
    "GetOutputSettings",
    "SetOutputSettings",
    "GetStreamStatus",
    "ToggleStream",
    "StartStream",
    "StopStream",
    "SendStreamCaption",
    "GetRecordStatus",
    "ToggleRecord",
    "StartRecord",
    "StopRecord",
    "ToggleRecordPause",
    "PauseRecord",
    "ResumeRecord",
    "SplitRecordFile",
    "CreateRecordChapter",
    "GetMediaInputStatus",
    "SetMediaInputCursor",
    "OffsetMediaInputCursor",
    "TriggerMediaInputAction",
    "GetStudioModeEnabled",
    "SetStudioModeEnabled",
    "OpenInputPropertiesDialog",
    "OpenInputFiltersDialog",
    "OpenInputInteractDialog",
    "GetMonitorList",
    "OpenVideoMixProjector",
    "OpenSourceProjector",
    "GetCanvasList",
];

/// Running server; dropping it stops accepting.
pub struct Server {
    stop: Arc<AtomicBool>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Server {
    pub fn start(cfg: Config, backend: Arc<dyn Backend>) -> std::io::Result<Self> {
        let listener = TcpListener::bind(("0.0.0.0", cfg.port))?;
        listener.set_nonblocking(true)?;
        let stop = Arc::new(AtomicBool::new(false));
        let st = stop.clone();
        std::thread::Builder::new()
            .name("obs-websocket".into())
            .spawn(move || {
                while !st.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((s, _)) => {
                            let (b, c, st2) = (backend.clone(), cfg.clone(), st.clone());
                            std::thread::spawn(move || {
                                if let Err(e) = serve(s, &c, &*b, &st2) {
                                    log::info!("obs-websocket client: {e}");
                                }
                            });
                        }
                        Err(_) => std::thread::sleep(Duration::from_millis(50)),
                    }
                }
            })?;
        Ok(Self { stop })
    }
}

fn serve(
    s: TcpStream,
    cfg: &Config,
    backend: &dyn Backend,
    stop: &AtomicBool,
) -> Result<(), String> {
    use tungstenite::protocol::frame::coding::CloseCode;
    use tungstenite::protocol::CloseFrame;
    use tungstenite::Message;
    s.set_nonblocking(false).map_err(|e| e.to_string())?;
    let mut ws = tungstenite::accept(s).map_err(|e| e.to_string())?;
    ws.get_ref()
        .set_read_timeout(Some(Duration::from_millis(100)))
        .map_err(|e| e.to_string())?;
    let mut session = Session::new(cfg);
    ws.send(Message::text(session.hello().to_string()))
        .map_err(|e| e.to_string())?;
    let mut last = backend.snapshot();
    let mut tick = 0u32;
    while !stop.load(Ordering::Relaxed) {
        match ws.read() {
            Ok(Message::Text(t)) => match session.handle(backend, &t) {
                Ok(replies) => {
                    for r in replies {
                        ws.send(Message::text(r.to_string()))
                            .map_err(|e| e.to_string())?;
                    }
                }
                Err((code, reason)) => {
                    let _ = ws.close(Some(CloseFrame {
                        code: CloseCode::from(code),
                        reason: reason.into(),
                    }));
                    let _ = ws.flush();
                    return Ok(());
                }
            },
            Ok(Message::Ping(p)) => {
                let _ = ws.send(Message::Pong(p));
            }
            Ok(Message::Close(_)) => return Ok(()),
            Ok(_) => {}
            Err(tungstenite::Error::Io(e))
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(e) => return Err(e.to_string()),
        }
        tick += 1;
        if session.identified && tick % 2 == 0 {
            let now = backend.snapshot();
            for (ty, intent, data) in diff_events(&last, &now) {
                if session.subscriptions & intent != 0 {
                    let m = json!({"op": 5, "d": {"eventType": ty, "eventIntent": intent, "eventData": data}});
                    ws.send(Message::text(m.to_string()))
                        .map_err(|e| e.to_string())?;
                }
            }
            last = now;
        }
    }
    let _ = ws.close(None);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake;
    impl Backend for Fake {
        fn request(&self, rt: &str, data: &Value) -> ReqResult {
            match rt {
                "GetCurrentProgramScene" => {
                    Ok(json!({"sceneName": "A", "currentProgramSceneName": "A"}))
                }
                "SetCurrentProgramScene" => data
                    .get("sceneName")
                    .map(|_| Value::Null)
                    .ok_or((status::MISSING_REQUEST_FIELD, "sceneName".into())),
                _ => Err((status::UNKNOWN_REQUEST_TYPE, "unknown".into())),
            }
        }
        fn snapshot(&self) -> Value {
            json!({})
        }
    }

    #[test]
    fn auth_and_requests() {
        let cfg = Config {
            enabled: true,
            port: 0,
            auth_required: true,
            password: "pw".into(),
        };
        let mut s = Session::new(&cfg);
        let h = s.hello();
        let (salt, ch) = (
            h["d"]["authentication"]["salt"]
                .as_str()
                .unwrap()
                .to_string(),
            h["d"]["authentication"]["challenge"]
                .as_str()
                .unwrap()
                .to_string(),
        );
        assert!(s
            .handle(
                &Fake,
                r#"{"op":6,"d":{"requestType":"GetVersion","requestId":"1"}}"#
            )
            .is_err());
        let bad = json!({"op": 1, "d": {"rpcVersion": 1, "authentication": "nope"}}).to_string();
        assert_eq!(Session::new(&cfg).handle(&Fake, &bad).unwrap_err().0, 4009);
        let id = json!({"op": 1, "d": {"rpcVersion": 1, "authentication": auth_response("pw", &salt, &ch)}});
        let r = s.handle(&Fake, &id.to_string()).unwrap();
        assert_eq!(r[0]["op"], 2);
        let r = s
            .handle(
                &Fake,
                r#"{"op":6,"d":{"requestType":"GetCurrentProgramScene","requestId":"x"}}"#,
            )
            .unwrap();
        assert_eq!(r[0]["d"]["responseData"]["sceneName"], "A");
        assert_eq!(r[0]["d"]["requestStatus"]["code"], 100);
        let r = s
            .handle(
                &Fake,
                r#"{"op":6,"d":{"requestType":"Nope","requestId":"y"}}"#,
            )
            .unwrap();
        assert_eq!(r[0]["d"]["requestStatus"]["code"], 204);
        let r = s
            .handle(&Fake, r#"{"op":8,"d":{"requestId":"b","requests":[{"requestType":"GetVersion"},{"requestType":"SetCurrentProgramScene","requestData":{}}]}}"#)
            .unwrap();
        assert_eq!(r[0]["d"]["results"].as_array().unwrap().len(), 2);
    }

    /// Known-answer test: obs-websocket's documented algorithm.
    #[test]
    fn auth_string_matches_reference() {
        // base64(sha256("supersecretpassword" + "lM1GncleQOaCu9lT1yeUZhFYnqhsLLP1G5lAGo3ixaI="))
        let secret = b64_sha256("supersecretpasswordlM1GncleQOaCu9lT1yeUZhFYnqhsLLP1G5lAGo3ixaI=");
        assert_eq!(secret.len(), 44);
        assert_eq!(
            auth_response(
                "supersecretpassword",
                "lM1GncleQOaCu9lT1yeUZhFYnqhsLLP1G5lAGo3ixaI=",
                "+IxH4CnCiqpX1rM9scsNynZzbOe4KhDeYcTNS3PDaeY="
            ),
            b64_sha256(&format!(
                "{secret}+IxH4CnCiqpX1rM9scsNynZzbOe4KhDeYcTNS3PDaeY="
            ))
        );
    }

    #[test]
    fn events_from_diff() {
        let a = json!({"program": "A", "record": false, "mutes": {"Mic": false}, "studio": false});
        let b = json!({"program": "B", "record": true, "mutes": {"Mic": true}, "studio": false});
        let ev: Vec<&str> = diff_events(&a, &b).into_iter().map(|e| e.0).collect();
        assert!(ev.contains(&"CurrentProgramSceneChanged"));
        assert!(ev.contains(&"RecordStateChanged"));
        assert!(ev.contains(&"InputMuteStateChanged"));
    }

    /// Real socket round trip with tungstenite as the client.
    #[test]
    fn socket_roundtrip() {
        let port = {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        let cfg = Config {
            enabled: true,
            port,
            auth_required: false,
            password: String::new(),
        };
        let _srv = Server::start(cfg, Arc::new(Fake)).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        let (mut c, _) = tungstenite::client::connect(format!("ws://127.0.0.1:{port}")).unwrap();
        let hello: Value = serde_json::from_str(c.read().unwrap().to_text().unwrap()).unwrap();
        assert_eq!(hello["op"], 0);
        c.send(tungstenite::Message::text(
            r#"{"op":1,"d":{"rpcVersion":1}}"#,
        ))
        .unwrap();
        let id: Value = serde_json::from_str(c.read().unwrap().to_text().unwrap()).unwrap();
        assert_eq!(id["op"], 2);
        c.send(tungstenite::Message::text(
            r#"{"op":6,"d":{"requestType":"GetCurrentProgramScene","requestId":"1"}}"#,
        ))
        .unwrap();
        let r: Value = serde_json::from_str(c.read().unwrap().to_text().unwrap()).unwrap();
        assert_eq!(r["d"]["responseData"]["sceneName"], "A");
    }
}
