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
    /// "Enable Replay Buffer" (SimpleOutput/AdvOut RecRB): shows the button.
    pub replay_buffer_enabled: bool,
    /// Advanced → Stream Delay ([Output] DelayEnable / DelaySec).
    pub delay_enabled: bool,
    /// Automatic file splitting ([AdvOut] RecSplitFile, RecSplitFileType
    /// "Time"/"Size", RecSplitFileTime minutes, RecSplitFileSize MB).
    pub split_file: bool,
    /// Encoder settings (OBS streamEncoder.json): rate_control CBR/VBR/CQP,
    /// cqp, keyint_sec (0 = auto), preset2 ("p1".."p7"), profile.
    pub rate_control: String,
    pub cqp: u32,
    pub keyint_sec: u32,
    pub preset: String,
    pub h264_profile: String,
    /// NVENC "bf" (B-frames, OBS default 2)
    pub bframes: u32,
    /// [Output] FilenameFormatting / OverwriteIfExists, [Video] AutoRemux
    pub filename_format: String,
    pub overwrite: bool,
    pub auto_remux: bool,
    /// [Output] Reconnect / RetryDelay / MaxRetries
    pub reconnect: bool,
    pub retry_delay: u32,
    pub max_retries: u32,
    /// [Video] ScaleType: bilinear / bicubic / lanczos / area
    pub scale_type: String,
    /// [Video] ColorSpace ("601", "709", "sRGB") and ColorRange ("Partial"/"Full")
    pub color_space: String,
    pub full_range: bool,
    pub split_by_size: bool,
    pub split_minutes: u32,
    pub split_mb: u32,
    pub delay_secs: u32,
    pub stream_server: String,
    pub stream_key: String,
    /// rtmp_common service name ("Twitch", "YouTube - RTMPS"...); empty = custom server.
    pub stream_service: String,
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
            replay_buffer_enabled: false,
            delay_enabled: false,
            split_file: false,
            rate_control: "CBR".into(),
            cqp: 20,
            keyint_sec: 0,
            preset: "p5".into(),
            h264_profile: "high".into(),
            bframes: 2,
            filename_format: "%CCYY-%MM-%DD %hh-%mm-%ss".into(),
            overwrite: false,
            auto_remux: true,
            reconnect: true,
            retry_delay: 2,
            max_retries: 25,
            scale_type: "bicubic".into(),
            color_space: "709".into(),
            full_range: false,
            split_by_size: false,
            split_minutes: 15,
            split_mb: 2048,
            delay_secs: 20,
            stream_server: String::new(),
            stream_key: String::new(),
            stream_service: String::new(),
        }
    }
}

impl Profile {
    /// Encoder settings from OBS' streamEncoder.json.
    pub fn read_encoder_json(&mut self, v: &serde_json::Value) {
        let st = |k: &str| v.get(k).and_then(|x| x.as_str()).map(String::from);
        let n = |k: &str| v.get(k).and_then(|x| x.as_u64()).map(|x| x as u32);
        if let Some(r) = st("rate_control") {
            self.rate_control = r;
        }
        if let Some(c) = n("cqp") {
            self.cqp = c;
        }
        if let Some(k) = n("keyint_sec") {
            self.keyint_sec = k;
        }
        if let Some(p) = st("preset2").or_else(|| st("preset")) {
            self.preset = p;
        }
        if let Some(p) = st("profile") {
            self.h264_profile = p;
        }
        if let Some(b) = n("bf") {
            self.bframes = b.min(4);
        }
        if let Some(b) = n("bitrate") {
            self.video_bitrate_kbps = b;
        }
    }

    pub fn encoder_json(&self) -> serde_json::Value {
        serde_json::json!({
            "rate_control": self.rate_control, "bitrate": self.video_bitrate_kbps,
            "cqp": self.cqp, "keyint_sec": self.keyint_sec, "preset2": self.preset,
            "profile": self.h264_profile, "bf": self.bframes,
        })
    }

    /// Read the keys OBS writes to basic.ini. `service` is the profile's service.json if present.
    pub fn from_ini(ini: &Ini, service: Option<&serde_json::Value>) -> Self {
        let mut p = Profile::default();
        p.delay_enabled = ini.get("Output", "DelayEnable") == Some("true");
        p.delay_secs = ini.get_u32("Output", "DelaySec").unwrap_or(20);
        p.split_file = ini.get("AdvOut", "RecSplitFile") == Some("true");
        if let Some(f) = ini
            .get("Output", "FilenameFormatting")
            .filter(|f| !f.is_empty())
        {
            p.filename_format = f.to_string();
        }
        p.overwrite = ini.get("Output", "OverwriteIfExists") == Some("true");
        p.auto_remux = ini.get("Video", "AutoRemux") != Some("false");
        p.reconnect = ini.get("Output", "Reconnect") != Some("false");
        p.retry_delay = ini.get_u32("Output", "RetryDelay").unwrap_or(2);
        p.max_retries = ini.get_u32("Output", "MaxRetries").unwrap_or(25);
        if let Some(s) = ini.get("Video", "ScaleType") {
            p.scale_type = s.to_string();
        }
        p.color_space = ini.get("Video", "ColorSpace").unwrap_or("709").to_string();
        p.full_range = ini.get("Video", "ColorRange") == Some("Full");
        p.split_by_size = ini.get("AdvOut", "RecSplitFileType") == Some("Size");
        p.split_minutes = ini
            .get_u32("AdvOut", "RecSplitFileTime")
            .unwrap_or(15)
            .max(1);
        p.split_mb = ini
            .get_u32("AdvOut", "RecSplitFileSize")
            .unwrap_or(2048)
            .max(20);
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
            p.replay_buffer_enabled = ini.get("SimpleOutput", "RecRB") == Some("true");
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
            p.replay_buffer_enabled = ini.get("AdvOut", "RecRB") == Some("true");
        }
        if let Some(svc) = service {
            p.stream_server = svc
                .pointer("/settings/server")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            p.stream_key = svc
                .pointer("/settings/key")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            if svc.get("type").and_then(|x| x.as_str()) == Some("rtmp_common") {
                p.stream_service = svc
                    .pointer("/settings/service")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();
            }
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
        ini.set(
            "Output",
            "DelayEnable",
            if self.delay_enabled { "true" } else { "false" },
        );
        ini.set("Output", "DelaySec", self.delay_secs);
        ini.set("Output", "FilenameFormatting", &self.filename_format);
        ini.set(
            "Output",
            "OverwriteIfExists",
            if self.overwrite { "true" } else { "false" },
        );
        ini.set(
            "Video",
            "AutoRemux",
            if self.auto_remux { "true" } else { "false" },
        );
        ini.set(
            "Output",
            "Reconnect",
            if self.reconnect { "true" } else { "false" },
        );
        ini.set("Output", "RetryDelay", self.retry_delay);
        ini.set("Output", "MaxRetries", self.max_retries);
        ini.set("Video", "ScaleType", &self.scale_type);
        ini.set("Video", "ColorSpace", &self.color_space);
        ini.set(
            "Video",
            "ColorRange",
            if self.full_range { "Full" } else { "Partial" },
        );
        ini.set("Video", "ColorFormat", "NV12");
        ini.set(
            "AdvOut",
            "RecSplitFile",
            if self.split_file { "true" } else { "false" },
        );
        ini.set(
            "AdvOut",
            "RecSplitFileType",
            if self.split_by_size { "Size" } else { "Time" },
        );
        ini.set("AdvOut", "RecSplitFileTime", self.split_minutes);
        ini.set("AdvOut", "RecSplitFileSize", self.split_mb);
        ini.set(
            "SimpleOutput",
            "RecRB",
            if self.replay_buffer_enabled {
                "true"
            } else {
                "false"
            },
        );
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
    }
}

/// Local time parts for [`format_filename`].
#[derive(Clone, Copy, Debug, Default)]
pub struct TimeParts {
    pub year: u32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    /// 0 = Sunday
    pub weekday: u32,
}

/// os_generate_formatted_filename: OBS' recording file name specifiers
/// (%CCYY %YY %MM %DD %hh %mm %ss, strftime-style %Y %m %d %H %M %S %y %a %A
/// %b %B %I %p, %FPS %CRES %ORES %VF, %%). Characters Windows doesn't allow
/// in file names are replaced by '_' like OBS.
pub fn format_filename(fmt: &str, t: TimeParts, p: &Profile) -> String {
    const WD: [&str; 7] = [
        "Sunday",
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
    ];
    const MO: [&str; 12] = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    let mo = MO[(t.month.clamp(1, 12) - 1) as usize];
    let wd = WD[(t.weekday % 7) as usize];
    let h12 = if t.hour % 12 == 0 { 12 } else { t.hour % 12 };
    let fps = if p.fps_den <= 1 {
        format!("{}", p.fps_num)
    } else {
        format!("{:.2}", p.fps_num as f64 / p.fps_den as f64)
    };
    let specs: [(&str, String); 26] = [
        ("%CCYY", format!("{:04}", t.year)),
        ("%YY", format!("{:02}", t.year % 100)),
        ("%MM", format!("{:02}", t.month)),
        ("%DD", format!("{:02}", t.day)),
        ("%hh", format!("{:02}", t.hour)),
        ("%mm", format!("{:02}", t.minute)),
        ("%ss", format!("{:02}", t.second)),
        ("%FPS", fps),
        ("%CRES", format!("{}x{}", p.base_width, p.base_height)),
        ("%ORES", format!("{}x{}", p.output_width, p.output_height)),
        ("%VF", "NV12".into()),
        ("%%", "%".into()),
        ("%a", wd[..3].to_string()),
        ("%A", wd.to_string()),
        ("%b", mo[..3].to_string()),
        ("%B", mo.to_string()),
        ("%d", format!("{:02}", t.day)),
        ("%H", format!("{:02}", t.hour)),
        ("%I", format!("{h12:02}")),
        ("%m", format!("{:02}", t.month)),
        ("%M", format!("{:02}", t.minute)),
        ("%p", if t.hour < 12 { "AM" } else { "PM" }.into()),
        ("%S", format!("{:02}", t.second)),
        ("%y", format!("{:02}", t.year % 100)),
        ("%Y", format!("{:04}", t.year)),
        ("%s", String::new()),
    ];
    let mut out = String::new();
    let mut i = 0;
    let b = fmt.as_bytes();
    'outer: while i < b.len() {
        if b[i] == b'%' {
            for (k, v) in &specs {
                if fmt[i..].starts_with(k) && !k.is_empty() && *k != "%s" {
                    out.push_str(v);
                    i += k.len();
                    continue 'outer;
                }
            }
        }
        let c = fmt[i..].chars().next().unwrap();
        out.push(if "<>:\"/\\|?*".contains(c) { '_' } else { c });
        i += c.len_utf8();
    }
    out
}

#[cfg(test)]
mod filename_tests {
    use super::*;

    #[test]
    fn obs_specifiers() {
        let t = TimeParts {
            year: 2026,
            month: 12,
            day: 2,
            hour: 15,
            minute: 4,
            second: 9,
            weekday: 3,
        };
        let p = Profile::default();
        assert_eq!(
            format_filename("%CCYY-%MM-%DD %hh-%mm-%ss", t, &p),
            "2026-12-02 15-04-09"
        );
        assert_eq!(
            format_filename("%Y%m%d_%I%p %a %%", t, &p),
            "20261202_03PM Wed %"
        );
        assert_eq!(
            format_filename("rec %CRES:%FPS", t, &p),
            format!("rec {}x{}_{}", p.base_width, p.base_height, p.fps_num)
        );
    }
}
