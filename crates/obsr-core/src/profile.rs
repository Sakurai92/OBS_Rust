//! Profile settings, compatible with OBS' `basic\profiles\<name>\basic.ini`
//! (port of the subset of util/config-file.c and the frontend's output keys).

use std::collections::BTreeMap;
use std::path::Path;

/// Minimal INI with section order preserved (config_t equivalent).
#[derive(Clone, Debug, Default)]
pub struct Ini {
    pub sections: BTreeMap<String, BTreeMap<String, String>>,
}

impl Ini {
    pub fn parse(text: &str) -> Self {
        let mut ini = Ini::default();
        let mut cur = String::new();
        for line in text.lines() {
            let line = line.trim_start_matches('\u{feff}').trim();
            if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
                continue;
            }
            if let Some(sec) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                cur = sec.to_string();
                ini.sections.entry(cur.clone()).or_default();
            } else if let Some((k, v)) = line.split_once('=') {
                ini.sections
                    .entry(cur.clone())
                    .or_default()
                    .insert(k.trim().to_string(), v.trim().to_string());
            }
        }
        ini
    }
    pub fn load(path: &Path) -> std::io::Result<Self> {
        Ok(Self::parse(&std::fs::read_to_string(path)?))
    }
    pub fn get(&self, sec: &str, key: &str) -> Option<&str> {
        self.sections.get(sec)?.get(key).map(|s| s.as_str())
    }
    pub fn get_u32(&self, sec: &str, key: &str) -> Option<u32> {
        self.get(sec, key)?.parse().ok()
    }
    pub fn set(&mut self, sec: &str, key: &str, val: impl ToString) {
        self.sections
            .entry(sec.into())
            .or_default()
            .insert(key.into(), val.to_string());
    }
    pub fn to_string(&self) -> String {
        let mut out = String::new();
        for (sec, kv) in &self.sections {
            out.push_str(&format!("[{sec}]\n"));
            for (k, v) in kv {
                out.push_str(&format!("{k}={v}\n"));
            }
            out.push('\n');
        }
        out
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Profile {
    pub base_width: u32,
    pub base_height: u32,
    pub output_width: u32,
    pub output_height: u32,
    pub fps_num: u32,
    pub fps_den: u32,
    pub sample_rate: u32,
    pub channels: usize,
    /// "Simple" or "Advanced"
    pub output_mode: String,
    pub rec_path: String,
    pub rec_format: String,
    pub rec_encoder: String,
    pub stream_encoder: String,
    pub video_bitrate_kbps: u32,
    pub audio_bitrate_kbps: u32,
    pub replay_buffer_seconds: u32,
    pub stream_server: String,
    pub stream_key: String,
    /// service.json "type": rtmp_common, rtmp_custom or whip_custom
    pub stream_service_type: String,
    /// basic.ini [Hotkeys]: frontend hotkey name -> JSON `{"bindings":[...]}`.
    pub hotkeys: BTreeMap<String, String>,
    /// [Output] DelayEnable / DelaySec (Settings > Advanced > Stream Delay)
    pub delay_enable: bool,
    pub delay_sec: u32,
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            base_width: 1920,
            base_height: 1080,
            output_width: 1920,
            output_height: 1080,
            fps_num: 60,
            fps_den: 1,
            sample_rate: 48_000,
            channels: 2,
            output_mode: "Simple".into(),
            rec_path: String::new(),
            rec_format: "mkv".into(),
            rec_encoder: "nvenc".into(),
            stream_encoder: "nvenc".into(),
            video_bitrate_kbps: 6000,
            audio_bitrate_kbps: 160,
            replay_buffer_seconds: 20,
            stream_server: String::new(),
            stream_key: String::new(),
            stream_service_type: "rtmp_custom".into(),
            hotkeys: BTreeMap::new(),
            delay_enable: false,
            delay_sec: 20,
        }
    }
}

impl Profile {
    /// Read the keys OBS writes to basic.ini. `service` is the profile's service.json if present.
    pub fn from_ini(ini: &Ini, service: Option<&serde_json::Value>) -> Self {
        let mut p = Profile::default();
        p.delay_enable = ini
            .get("Output", "DelayEnable")
            .map(|v| v == "true" || v == "1")
            .unwrap_or(false);
        p.delay_sec = ini.get_u32("Output", "DelaySec").unwrap_or(20);
        if let Some(h) = ini.sections.get("Hotkeys") {
            p.hotkeys = h.clone();
        }
        let v = "Video";
        p.base_width = ini.get_u32(v, "BaseCX").unwrap_or(p.base_width);
        p.base_height = ini.get_u32(v, "BaseCY").unwrap_or(p.base_height);
        p.output_width = ini.get_u32(v, "OutputCX").unwrap_or(p.base_width);
        p.output_height = ini.get_u32(v, "OutputCY").unwrap_or(p.base_height);
        match ini.get_u32(v, "FPSType").unwrap_or(0) {
            1 => {
                p.fps_num = ini.get_u32(v, "FPSInt").unwrap_or(30);
                p.fps_den = 1;
            }
            2 => {
                p.fps_num = ini.get_u32(v, "FPSNum").unwrap_or(30);
                p.fps_den = ini.get_u32(v, "FPSDen").unwrap_or(1).max(1);
            }
            _ => {
                let common = ini.get(v, "FPSCommon").unwrap_or("60");
                (p.fps_num, p.fps_den) = match common {
                    "10" => (10, 1),
                    "20" => (20, 1),
                    "24 NTSC" => (24000, 1001),
                    "25" | "25 PAL" => (25, 1),
                    "29.97" => (30000, 1001),
                    "48" => (48, 1),
                    "50" | "50 PAL" => (50, 1),
                    "59.94" => (60000, 1001),
                    "30" => (30, 1),
                    _ => (60, 1),
                };
            }
        }
        p.sample_rate = ini.get_u32("Audio", "SampleRate").unwrap_or(48_000);
        p.channels = match ini.get("Audio", "ChannelSetup").unwrap_or("Stereo") {
            "Mono" => 1,
            "2.1" => 3,
            "4.0" => 4,
            "4.1" => 5,
            "5.1" => 6,
            "7.1" => 8,
            _ => 2,
        };
        p.output_mode = ini.get("Output", "Mode").unwrap_or("Simple").to_string();
        let simple = p.output_mode != "Advanced";
        if simple {
            p.rec_path = ini
                .get("SimpleOutput", "FilePath")
                .unwrap_or("")
                .to_string();
            p.rec_format = ini
                .get("SimpleOutput", "RecFormat2")
                .or(ini.get("SimpleOutput", "RecFormat"))
                .unwrap_or("mkv")
                .to_string();
            p.video_bitrate_kbps = ini
                .get_u32("SimpleOutput", "VBitrate")
                .unwrap_or(p.video_bitrate_kbps);
            p.audio_bitrate_kbps = ini
                .get_u32("SimpleOutput", "ABitrate")
                .unwrap_or(p.audio_bitrate_kbps);
            p.stream_encoder = ini
                .get("SimpleOutput", "StreamEncoder")
                .unwrap_or("nvenc")
                .to_string();
            p.rec_encoder = ini
                .get("SimpleOutput", "RecEncoder")
                .unwrap_or(&p.stream_encoder)
                .to_string();
            p.replay_buffer_seconds = ini.get_u32("SimpleOutput", "RecRBTime").unwrap_or(20);
        } else {
            p.rec_path = ini.get("AdvOut", "RecFilePath").unwrap_or("").to_string();
            p.rec_format = ini
                .get("AdvOut", "RecFormat2")
                .or(ini.get("AdvOut", "RecFormat"))
                .unwrap_or("mkv")
                .to_string();
            p.stream_encoder = ini
                .get("AdvOut", "Encoder")
                .unwrap_or("obs_nvenc_h264_tex")
                .to_string();
            p.rec_encoder = ini
                .get("AdvOut", "RecEncoder")
                .unwrap_or("none")
                .to_string();
            p.replay_buffer_seconds = ini.get_u32("AdvOut", "RecRBTime").unwrap_or(20);
        }
        if let Some(svc) = service {
            p.stream_server = svc
                .pointer("/settings/server")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            p.stream_service_type = svc
                .get("type")
                .and_then(|x| x.as_str())
                .unwrap_or("rtmp_custom")
                .to_string();
            let key_ptr = if p.stream_service_type == "whip_custom" {
                "/settings/bearer_token"
            } else {
                "/settings/key"
            };
            p.stream_key = svc
                .pointer(key_ptr)
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
        }
        p
    }

    pub fn write_ini(&self, ini: &mut Ini) {
        ini.set("Video", "BaseCX", self.base_width);
        ini.set("Video", "BaseCY", self.base_height);
        ini.set("Video", "OutputCX", self.output_width);
        ini.set("Video", "OutputCY", self.output_height);
        ini.set("Video", "FPSType", 2);
        ini.set("Video", "FPSNum", self.fps_num);
        ini.set("Video", "FPSDen", self.fps_den);
        ini.set("Audio", "SampleRate", self.sample_rate);
        ini.set("Output", "Mode", &self.output_mode);
        ini.set("SimpleOutput", "FilePath", &self.rec_path);
        ini.set("SimpleOutput", "RecFormat2", &self.rec_format);
        ini.set("SimpleOutput", "VBitrate", self.video_bitrate_kbps);
        ini.set("SimpleOutput", "ABitrate", self.audio_bitrate_kbps);
        ini.set("SimpleOutput", "StreamEncoder", &self.stream_encoder);
        ini.set("SimpleOutput", "RecRBTime", self.replay_buffer_seconds);
        ini.set("Output", "DelayEnable", self.delay_enable);
        ini.set("Output", "DelaySec", self.delay_sec);
        for (k, v) in &self.hotkeys {
            ini.set("Hotkeys", k, v);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parse_basic_ini() {
        let ini = Ini::parse(
            "\u{feff}[General]\nName=Untitled\n\n[Video]\nBaseCX=2560\nBaseCY=1440\nOutputCX=1920\nOutputCY=1080\nFPSType=0\nFPSCommon=59.94\n[SimpleOutput]\nVBitrate=8000\nFilePath=C:\\\\Videos\n",
        );
        let svc = serde_json::json!({"type":"rtmp_common","settings":{"server":"rtmp://live.twitch.tv/app","key":"k"}});
        let p = Profile::from_ini(&ini, Some(&svc));
        assert_eq!((p.base_width, p.output_height), (2560, 1080));
        assert_eq!((p.fps_num, p.fps_den), (60000, 1001));
        assert_eq!(p.video_bitrate_kbps, 8000);
        assert_eq!(p.stream_key, "k");
        let w = serde_json::json!({"type":"whip_custom","settings":{"server":"https://x/whip","bearer_token":"t"}});
        let p = Profile::from_ini(&Ini::default(), Some(&w));
        assert_eq!(p.stream_service_type, "whip_custom");
        assert_eq!(p.stream_key, "t");
    }

    #[test]
    fn frontend_hotkeys() {
        let ini = Ini::parse(
            "[Hotkeys]\nOBSBasic.StartRecording={\"bindings\":[{\"key\":\"OBS_KEY_F9\"}]}\n",
        );
        let p = Profile::from_ini(&ini, None);
        let v: serde_json::Value =
            serde_json::from_str(&p.hotkeys["OBSBasic.StartRecording"]).unwrap();
        assert_eq!(crate::hotkey::parse_bindings(v.get("bindings")).len(), 1);
    }
}
