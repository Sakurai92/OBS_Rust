//! Enhanced Broadcasting / multitrack video "Go Live" API
//! (frontend/utility/GoLiveAPI_*.cpp, models/multitrack-video.hpp,
//! MultitrackVideoOutput.cpp create_service).

use serde_json::{json, Value};

/// Host facts sent as "capabilities" (system-info.cpp).
#[derive(Clone, Debug, Default)]
pub struct SystemInfo {
    pub cpu_physical: i32,
    pub cpu_logical: i32,
    pub cpu_name: Option<String>,
    pub mem_total: u64,
    pub mem_free: u64,
    pub os_name: String,
    pub os_version: String,
    pub os_build: i32,
    pub os_release: String,
    pub os_revision: String,
    pub bits: i32,
    pub arm: bool,
    /// (model, vendor id, device id, dedicated memory, shared memory, driver)
    pub gpus: Vec<(String, u32, u32, u64, u64, Option<String>)>,
}

/// Inputs of constructGoLivePost.
#[derive(Clone, Debug)]
pub struct PostInput<'a> {
    pub stream_key: &'a str,
    pub version: &'a str,
    /// "h264", "h265", "av1"
    pub codecs: &'a [&'a str],
    pub max_aggregate_bitrate: Option<u64>,
    pub max_video_tracks: Option<u32>,
    pub vod_track: bool,
    pub output: (u32, u32),
    pub base: (u32, u32),
    pub fps: (u32, u32),
    pub sample_rate: u32,
    pub channels: u32,
}

/// MAX_OUTPUT_VIDEO_ENCODERS in libobs.
pub const MAX_VIDEO_TRACKS: u32 = 10;

pub fn post_data(i: &PostInput, sys: &SystemInfo) -> Value {
    let gpus: Vec<Value> = sys
        .gpus
        .iter()
        .map(|g| {
            json!({"model": g.0, "vendor_id": g.1, "device_id": g.2,
                   "dedicated_video_memory": g.3, "shared_system_memory": g.4,
                   "driver_version": g.5})
        })
        .collect();
    let mut pref = json!({
        "vod_track_audio": i.vod_track,
        "composition_gpu_index": 0,
        "audio_samples_per_sec": i.sample_rate,
        "audio_channels": i.channels,
        "audio_max_buffering_ms": 0,
        "audio_fixed_buffering": false,
        "canvases": [{
            "width": i.output.0, "height": i.output.1,
            "canvas_width": i.base.0, "canvas_height": i.base.1,
            "framerate": {"numerator": i.fps.0, "denominator": i.fps.1}
        }],
    });
    // optional<> members serialise as null when unset
    pref["maximum_aggregate_bitrate"] = i.max_aggregate_bitrate.map(Value::from).unwrap_or(Value::Null);
    pref["maximum_video_tracks"] =
        i.max_video_tracks.map(|t| Value::from(t.min(MAX_VIDEO_TRACKS))).unwrap_or(Value::Null);
    json!({
        "service": "IVS",
        "schema_version": "2025-01-25",
        "authentication": i.stream_key,
        "client": {"name": "obs-studio", "version": i.version, "supported_codecs": i.codecs},
        "capabilities": {
            "cpu": {"physical_cores": sys.cpu_physical, "logical_cores": sys.cpu_logical,
                    "speed": Value::Null, "name": sys.cpu_name},
            "memory": {"total": sys.mem_total, "free": sys.mem_free},
            "gaming_features": Value::Null,
            "system": {"version": sys.os_version, "name": sys.os_name, "build": sys.os_build,
                       "release": sys.os_release, "revision": sys.os_revision, "bits": sys.bits,
                       "arm": sys.arm, "armEmulation": false},
            "gpu": gpus,
        },
        "preferences": pref,
    })
}

/// GoLiveAPI_CensoredJson: the stream key never reaches the log.
pub fn censored(v: &Value) -> String {
    fn walk(v: &mut Value) {
        match v {
            Value::Object(m) => {
                for (k, x) in m.iter_mut() {
                    if k == "authentication" && x.is_string() {
                        *x = Value::from("CENSORED");
                    } else {
                        walk(x);
                    }
                }
            }
            Value::Array(a) => a.iter_mut().for_each(walk),
            _ => {}
        }
    }
    let mut c = v.clone();
    walk(&mut c);
    c.to_string()
}

#[derive(Clone, Debug, PartialEq)]
pub struct VideoTrack {
    /// encoder id, e.g. "obs_nvenc_h264_tex"
    pub kind: String,
    pub width: u32,
    pub height: u32,
    pub fps: Option<(u32, u32)>,
    pub bitrate_kbps: u32,
    pub keyint_sec: u32,
    pub settings: Value,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AudioTrack {
    pub codec: String,
    pub track_id: u32,
    pub channels: u32,
    pub bitrate_kbps: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    Success,
    /// html message; still streamable when tracks were supplied
    Warning(String),
    Error(String),
    Unknown,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub config_id: String,
    pub status: Option<Status>,
    /// (protocol, url template, authentication)
    pub ingest: Vec<(String, String, Option<String>)>,
    pub video: Vec<VideoTrack>,
    pub audio: Vec<AudioTrack>,
}

pub fn parse_config(text: &str) -> Result<Config, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let s = |v: &Value, k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
    let u = |v: &Value, k: &str| v.get(k).and_then(|x| x.as_u64()).unwrap_or(0) as u32;
    let status = v.get("status").filter(|x| !x.is_null()).map(|st| {
        let html = st.get("html_en_us").and_then(|x| x.as_str()).unwrap_or("").to_string();
        match st.get("result").and_then(|x| x.as_str()) {
            Some("success") => Status::Success,
            Some("warning") => Status::Warning(html),
            Some("error") => Status::Error(html),
            _ => Status::Unknown,
        }
    });
    let ingest = v
        .get("ingest_endpoints")
        .and_then(|x| x.as_array())
        .into_iter()
        .flatten()
        .map(|e| {
            (s(e, "protocol"), s(e, "url_template"), e.get("authentication").and_then(|x| x.as_str()).map(String::from))
        })
        .collect();
    let video: Vec<VideoTrack> = v
        .get("encoder_configurations")
        .and_then(|x| x.as_array())
        .into_iter()
        .flatten()
        .map(|e| {
            let st = e.get("settings").cloned().unwrap_or(Value::Null);
            let fps = e
                .get("framerate")
                .filter(|f| !f.is_null())
                .map(|f| (u(f, "numerator"), u(f, "denominator").max(1)));
            VideoTrack {
                kind: s(e, "type"),
                width: u(e, "width"),
                height: u(e, "height"),
                fps,
                bitrate_kbps: st.get("bitrate").and_then(|x| x.as_u64()).unwrap_or(0) as u32,
                keyint_sec: st.get("keyint_sec").and_then(|x| x.as_u64()).unwrap_or(2) as u32,
                settings: st,
            }
        })
        .collect();
    let audio = v
        .pointer("/audio_configurations/live")
        .and_then(|x| x.as_array())
        .into_iter()
        .flatten()
        .map(|a| AudioTrack {
            codec: s(a, "codec"),
            track_id: u(a, "track_id"),
            channels: u(a, "channels"),
            bitrate_kbps: a.pointer("/settings/bitrate").and_then(|x| x.as_u64()).unwrap_or(160) as u32,
        })
        .collect();
    Ok(Config {
        config_id: v.pointer("/meta/config_id").and_then(|x| x.as_str()).unwrap_or("").to_string(),
        status,
        ingest,
        video,
        audio,
    })
}

/// create_service: (server, key). `use_rtmps` None = first RTMP(S) endpoint.
pub fn ingest_target(
    cfg: &Config,
    custom_rtmp_url: Option<&str>,
    user_key: &str,
    use_rtmps: Option<bool>,
) -> Result<(String, String), String> {
    let mut url = None;
    let mut key = user_key.to_string();
    for (proto, tmpl, auth) in &cfg.ingest {
        if !proto.to_ascii_uppercase().starts_with("RTMP") {
            continue;
        }
        if let Some(r) = use_rtmps {
            if r != proto.eq_ignore_ascii_case("RTMPS") {
                continue;
            }
        }
        url = Some(tmpl.clone());
        if let Some(a) = auth.as_ref().filter(|a| !a.is_empty()) {
            key = a.clone();
        }
        break;
    }
    let mut url = match custom_rtmp_url {
        Some("") => return Err("カスタム RTMP URL が設定されていません".into()),
        Some(u) => u.to_string(),
        None => url.ok_or("設定に RTMP URL がありません")?,
    };
    if let Some(i) = url.find("/{stream_key}") {
        url.truncate(i);
    }
    // query items of the user's key ("bandwidthtest") and the config id
    let mut query: Vec<String> = Vec::new();
    if let Some((_, q)) = user_key.split_once('?') {
        query.extend(q.split('&').filter(|x| !x.is_empty()).map(String::from));
    }
    if !cfg.config_id.is_empty() {
        query.push(format!("clientConfigId={}", cfg.config_id));
    }
    let base = key.split_once('?').map(|(k, _)| k.to_string()).unwrap_or(key);
    let key = if query.is_empty() { base } else { format!("{base}?{}", query.join("&")) };
    Ok((url, key))
}

/// closest_divisor: frame rate divisor for a track's requested fps.
pub fn fps_divisor(canvas: (u32, u32), target: (u32, u32)) -> u32 {
    let t = target.0 as u64 * canvas.1 as u64;
    let s = canvas.0 as u64 * target.1 as u64;
    if t == 0 {
        return 1;
    }
    ((s / t) as u32).max(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RESP: &str = r#"{
      "meta": {"service": "IVS", "schema_version": "2025-01-25", "config_id": "abc"},
      "status": {"result": "success", "html_en_us": null},
      "ingest_endpoints": [
        {"protocol": "RTMP", "url_template": "rtmp://ingest.example/app/{stream_key}"},
        {"protocol": "RTMPS", "url_template": "rtmps://ingest.example:443/app/{stream_key}", "authentication": "live_x"}
      ],
      "encoder_configurations": [
        {"type": "obs_nvenc_h264_tex", "width": 1920, "height": 1080,
         "framerate": {"numerator": 60, "denominator": 1},
         "settings": {"bitrate": 6000, "keyint_sec": 2, "rate_control": "CBR"}, "canvas_index": 0},
        {"type": "obs_nvenc_h264_tex", "width": 852, "height": 480,
         "framerate": {"numerator": 30, "denominator": 1},
         "settings": {"bitrate": 1200}, "canvas_index": 0}
      ],
      "audio_configurations": {"live": [{"codec": "ffmpeg_aac", "track_id": 0, "channels": 2, "settings": {"bitrate": 160}}]}
    }"#;

    #[test]
    fn parses_config_and_builds_target() {
        let c = parse_config(RESP).unwrap();
        assert_eq!(c.status, Some(Status::Success));
        assert_eq!(c.video.len(), 2);
        assert_eq!(c.video[1].bitrate_kbps, 1200);
        assert_eq!(c.video[1].keyint_sec, 2);
        assert_eq!(fps_divisor((60, 1), c.video[1].fps.unwrap()), 2);
        let (u, k) = ingest_target(&c, None, "live_user?bandwidthtest=true", Some(false)).unwrap();
        assert_eq!(u, "rtmp://ingest.example/app");
        assert_eq!(k, "live_user?bandwidthtest=true&clientConfigId=abc");
        let (u, k) = ingest_target(&c, None, "live_user", Some(true)).unwrap();
        assert_eq!(u, "rtmps://ingest.example:443/app");
        assert_eq!(k, "live_x?clientConfigId=abc");
    }

    #[test]
    fn post_censors_key() {
        let i = PostInput {
            stream_key: "secret",
            version: "32.0.0",
            codecs: &["h264"],
            max_aggregate_bitrate: None,
            max_video_tracks: Some(99),
            vod_track: false,
            output: (1920, 1080),
            base: (1920, 1080),
            fps: (60, 1),
            sample_rate: 48000,
            channels: 2,
        };
        let p = post_data(&i, &SystemInfo::default());
        assert_eq!(p["preferences"]["maximum_video_tracks"], 10);
        assert!(p["preferences"]["maximum_aggregate_bitrate"].is_null());
        assert!(!censored(&p).contains("secret"));
    }
}
