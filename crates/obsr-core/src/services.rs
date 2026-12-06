//! rtmp-services: the streaming service list (services.json shipped with
//! OBS in data/obs-plugins/rtmp-services, updated copy in
//! plugin_config/rtmp-services).

use serde_json::Value;

#[derive(Clone, Debug, PartialEq)]
pub struct Service {
    pub name: String,
    pub common: bool,
    /// (server name, url)
    pub servers: Vec<(String, String)>,
    /// recommended max video bitrate (kbps), if any
    pub max_video_bitrate: Option<u32>,
    pub max_audio_bitrate: Option<u32>,
    /// "rtmp", "whip", "srt", ...
    pub protocol: Option<String>,
    /// "stream_key_link": page where the user gets the stream key
    pub stream_key_link: Option<String>,
    /// Enhanced Broadcasting: "multitrack_video_configuration_url"
    pub multitrack_url: Option<String>,
    /// "multitrack_video_name" (rtmp-common.c default "Multitrack Video")
    pub multitrack_name: Option<String>,
    /// "multitrack_video_learn_more_link"
    pub multitrack_link: Option<String>,
}

pub fn parse(json: &str) -> Vec<Service> {
    let Ok(v) = serde_json::from_str::<Value>(json) else {
        return Vec::new();
    };
    v.get("services")
        .and_then(|s| s.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|s| {
                    let name = s.get("name")?.as_str()?.to_string();
                    let servers = s
                        .get("servers")
                        .and_then(|x| x.as_array())
                        .map(|a| {
                            a.iter()
                                .filter_map(|e| {
                                    Some((
                                        e.get("name")?.as_str()?.to_string(),
                                        e.get("url")?.as_str()?.to_string(),
                                    ))
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    let rec = s.get("recommended");
                    let num = |k: &str| {
                        rec.and_then(|r| r.get(k))
                            .and_then(|x| x.as_u64())
                            .map(|x| x as u32)
                    };
                    Some(Service {
                        name,
                        common: s.get("common").and_then(|x| x.as_bool()).unwrap_or(false),
                        servers,
                        max_video_bitrate: num("max video bitrate"),
                        max_audio_bitrate: num("max audio bitrate"),
                        protocol: s.get("protocol").and_then(|x| x.as_str()).map(String::from),
                        stream_key_link: s.get("stream_key_link").and_then(|x| x.as_str()).map(String::from),
                        multitrack_url: s.get("multitrack_video_configuration_url").and_then(|x| x.as_str()).map(String::from),
                        multitrack_name: s.get("multitrack_video_name").and_then(|x| x.as_str()).map(String::from),
                        multitrack_link: s.get("multitrack_video_learn_more_link").and_then(|x| x.as_str()).map(String::from),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Load the newest services.json among the given candidate paths
/// (the first one that parses wins; callers pass the updated copy first).
/// services.json locations, set by the frontend at startup so the engine
/// can look up a service (Enhanced Broadcasting configuration URL).
pub static PATHS: parking_lot::Mutex<Vec<std::path::PathBuf>> = parking_lot::Mutex::new(Vec::new());

pub fn find(name: &str) -> Option<Service> {
    let paths = PATHS.lock().clone();
    load(&paths).into_iter().find(|s| s.name == name)
}

pub fn load(paths: &[std::path::PathBuf]) -> Vec<Service> {
    for p in paths {
        if let Ok(s) = std::fs::read_to_string(p) {
            let v = parse(&s);
            if !v.is_empty() {
                return v;
            }
        }
    }
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_obs_services_json() {
        let j = r#"{"format_version":5,"services":[
            {"name":"Twitch","common":true,"servers":[{"name":"Auto","url":"rtmp://live.twitch.tv/app"}],
             "recommended":{"max video bitrate":6000,"max audio bitrate":320}},
            {"name":"Other","servers":[{"name":"Default","url":"rtmp://x/y"},{"name":"B","url":"rtmp://b"}],"protocol":"RTMP"},
            {"bad":1}
        ]}"#;
        let s = parse(j);
        assert_eq!(s.len(), 2);
        assert!(s[0].common);
        assert_eq!(s[0].max_video_bitrate, Some(6000));
        assert_eq!(s[1].servers.len(), 2);
        assert!(!s[1].common);
    }
}
