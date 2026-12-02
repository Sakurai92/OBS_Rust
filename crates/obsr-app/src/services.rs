//! Streaming services list (plugins/rtmp-services/data/services.json from OBS).

use serde_json::Value;
use std::sync::OnceLock;

pub struct Service {
    pub name: String,
    pub common: bool,
    pub servers: Vec<(String, String)>,
    pub stream_key_link: Option<String>,
    /// recommended "max video bitrate" (kbps)
    pub max_video_bitrate: Option<u32>,
}

pub fn all() -> &'static [Service] {
    static S: OnceLock<Vec<Service>> = OnceLock::new();
    S.get_or_init(|| {
        let v: Value =
            serde_json::from_str(include_str!("../assets/services.json")).unwrap_or_default();
        v["services"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|s| {
                        let servers: Vec<(String, String)> = s["servers"]
                            .as_array()?
                            .iter()
                            .filter_map(|x| {
                                Some((
                                    x["name"].as_str()?.to_string(),
                                    x["url"].as_str()?.to_string(),
                                ))
                            })
                            .filter(|(_, u)| {
                                u.starts_with("rtmp")
                                    || u.starts_with("srt")
                                    || u.starts_with("http")
                            })
                            .collect();
                        if servers.is_empty() {
                            return None;
                        }
                        Some(Service {
                            name: s["name"].as_str()?.to_string(),
                            common: s["common"].as_bool().unwrap_or(false),
                            servers,
                            stream_key_link: s["stream_key_link"].as_str().map(String::from),
                            max_video_bitrate: s["recommended"]["max video bitrate"]
                                .as_u64()
                                .map(|v| v as u32),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default()
    })
}

pub fn find(name: &str) -> Option<&'static Service> {
    all().iter().find(|s| s.name == name)
}

/// The URL ffmpeg should publish to (Twitch' "auto" picks the first ingest).
pub fn resolve_url(service: &str, server: &str) -> String {
    match find(service) {
        Some(s) if server == "auto" || server.is_empty() => s
            .servers
            .iter()
            .find(|(_, u)| u != "auto")
            .map(|(_, u)| u.clone())
            .unwrap_or_default(),
        _ => server.to_string(),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn has_twitch_and_youtube() {
        let tw = super::find("Twitch").expect("Twitch");
        assert!(tw.common && !tw.servers.is_empty());
        assert!(super::find("YouTube - RTMPS").is_some());
        assert!(super::resolve_url("Twitch", "auto").starts_with("rtmp"));
    }
}
