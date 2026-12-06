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

/// Enhanced Broadcasting settings ([Stream1] in basic.ini).
#[derive(Clone, Debug, PartialEq)]
pub struct MultitrackSettings {
    pub enabled: bool,
    pub bitrate_auto: bool,
    pub bitrate: u32,
    pub tracks_auto: bool,
    pub tracks: u32,
    pub dump: bool,
    pub override_enabled: bool,
    pub override_json: String,
}

impl Default for MultitrackSettings {
    /// OBSBasic::InitBasicConfigDefaults: both limits on "Auto"
    fn default() -> Self {
        Self {
            enabled: false,
            bitrate_auto: true,
            bitrate: 0,
            tracks_auto: true,
            tracks: 0,
            dump: false,
            override_enabled: false,
            override_json: String::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Profile {
    pub base_width: u32,
    pub base_height: u32,
    pub output_width: u32,
    pub output_height: u32,
    /// [Video] FPSType: 0 common, 1 integer, 2 fraction
    pub fps_type: u32,
    /// [Video] FPSCommon ("60", "59.94", "24 NTSC" ...)
    pub fps_common: String,
    pub fps_num: u32,
    pub fps_den: u32,
    pub sample_rate: u32,
    pub channels: usize,
    /// [Audio] MonitoringDeviceId ("default" = system default)
    pub monitoring_device: String,
    /// "Simple" or "Advanced"
    pub output_mode: String,
    pub rec_path: String,
    pub rec_format: String,
    /// MuxerCustom / RecMuxerCustom (ffmpeg muxer options, key=value)
    pub mux_custom: String,
    /// [SimpleOutput] UseAdvanced + Preset / NVENCPreset2 / QSVPreset /
    /// AMDPreset + x264Settings
    pub simple_use_advanced: bool,
    pub simple_preset_x264: String,
    pub simple_preset_nvenc: String,
    pub simple_preset_qsv: String,
    pub simple_preset_amd: String,
    pub simple_x264_opts: String,
    /// RecRB: replay buffer enabled (button shown)
    pub replay_enabled: bool,
    /// [General] OpenStatsOnStartup (profile basic.ini)
    pub open_stats_on_startup: bool,
    /// [Audio] MeterDecayRate (dB/s: 23.53 fast, 11.76 medium, 8.57 slow)
    pub meter_decay_rate: f64,
    /// [Audio] PeakMeterType 1 = true peak
    pub true_peak: bool,
    /// FileNameWithoutSpace / RecFileNameWithoutSpace
    pub no_space_filename: bool,
    pub rec_encoder: String,
    pub stream_encoder: String,
    pub video_bitrate_kbps: u32,
    pub audio_bitrate_kbps: u32,
    pub replay_buffer_seconds: u32,
    /// RecRBSize (MB)
    pub replay_buffer_mb: u32,
    pub stream_server: String,
    pub stream_key: String,
    /// service.json rtmp_custom "use_auth" / "username" / "password"
    pub stream_use_auth: bool,
    pub stream_username: String,
    pub stream_password: String,
    /// service.json "type": rtmp_common, rtmp_custom or whip_custom
    pub stream_service_type: String,
    /// rtmp_common: service name (settings.service)
    pub stream_service_name: String,
    /// basic.ini [Hotkeys]: frontend hotkey name -> JSON `{"bindings":[...]}`.
    pub hotkeys: BTreeMap<String, String>,
    /// [Output] DelayEnable / DelaySec (Settings > Advanced > Stream Delay)
    pub delay_enable: bool,
    pub delay_sec: u32,
    /// [Output] DelayPreserve
    pub delay_preserve: bool,
    /// [Output] FilenameFormatting
    pub filename_format: String,
    /// [Output] OverwriteIfExists
    pub overwrite_if_exists: bool,
    /// [SimpleOutput] RecRBPrefix / RecRBSuffix
    pub replay_prefix: String,
    pub replay_suffix: String,
    /// [Output] Reconnect / RetryDelay / MaxRetries
    pub reconnect: bool,
    pub retry_delay: u32,
    pub max_retries: u32,
    /// [Output] BindIP ("default" or an address) / LowLatencyEnable
    pub bind_ip: String,
    pub low_latency: bool,
    /// [Output] NewSocketLoopEnable
    pub new_socket_loop: bool,
    /// [Output] IPFamily: "IPv4+IPv6" / "IPv4 Only" / "IPv6 Only"
    pub ip_family: String,
    /// [Output] DynamicBitrate
    pub dynamic_bitrate: bool,
    /// [Video] ColorFormat / ColorSpace / ColorRange
    pub color_format: String,
    pub color_space: String,
    pub color_range: String,
    /// [Video] SdrWhiteLevel / HdrNominalPeakLevel (nits)
    pub sdr_white_level: u32,
    pub hdr_nominal_peak: u32,
    /// [Video] ScaleType (bicubic, bilinear, lanczos, area)
    pub scale_type: String,
    /// [Video] AutoRemux: remux finished recordings to mp4
    pub auto_remux: bool,
    /// [AdvOut] RecSplitFile / RecSplitFileType ("Time", "Size", "Manual")
    /// / RecSplitFileTime (minutes) / RecSplitFileSize (MB)
    pub rec_split: bool,
    pub rec_split_type: String,
    pub rec_split_time_min: u32,
    pub rec_split_size_mb: u32,
    /// [SimpleOutput] RecQuality: Stream, Small, HQ, Lossless
    pub rec_quality: String,
    /// Advanced output encoder settings (streamEncoder.json /
    /// recordEncoder.json in the profile folder)
    pub stream_tuning: EncoderTuning,
    pub rec_tuning: EncoderTuning,
    /// [AdvOut] TrackIndex (1-based streaming track) / RecTracks (bitmask)
    pub stream_track: u32,
    pub rec_tracks: u32,
    /// [AdvOut] Track1Bitrate.. / Track1Name..
    pub track_bitrates: [u32; 6],
    pub track_names: [String; 6],
    /// [AdvOut] RecType=FFmpeg "カスタム出力 (FFmpeg)"
    pub ff: FfOutput,
    /// [AdvOut] Rescale / RescaleRes and RecRescale / RecRescaleRes
    pub stream_rescale: Option<(u32, u32)>,
    /// [Stream1] IgnoreRecommended
    pub ignore_recommended: bool,
    /// [Stream1] EnableMultitrackVideo and its options
    pub multitrack: MultitrackSettings,
    pub rec_rescale: Option<(u32, u32)>,
}

/// Advanced recording "Custom Output (FFmpeg)" ([AdvOut] FF* keys).
#[derive(Clone, Debug, PartialEq)]
pub struct FfOutput {
    pub enabled: bool,
    /// FFOutputToFile: file in `path`, else `url`
    pub to_file: bool,
    pub path: String,
    pub url: String,
    /// ffmpeg muxer name (FFFormat), empty = from the extension
    pub format: String,
    pub extension: String,
    pub mux_custom: String,
    pub vbitrate: u32,
    pub gop: u32,
    pub vencoder: String,
    pub vcustom: String,
    pub abitrate: u32,
    pub aencoder: String,
    pub acustom: String,
}

impl Default for FfOutput {
    fn default() -> Self {
        Self {
            enabled: false,
            to_file: true,
            path: String::new(),
            url: String::new(),
            format: String::new(),
            extension: "mp4".into(),
            mux_custom: String::new(),
            vbitrate: 2500,
            gop: 250,
            vencoder: "libx264".into(),
            vcustom: String::new(),
            abitrate: 160,
            aencoder: "aac".into(),
            acustom: String::new(),
        }
    }
}

/// OBS encoder properties used by advanced output mode (obs-nvenc,
/// obs-x264, obs-qsv11, AMF): rate_control, bitrate, cqp/crf, keyint_sec,
/// preset2 / preset, profile, bf.
#[derive(Clone, Debug, PartialEq)]
pub struct EncoderTuning {
    /// "CBR", "VBR", "CQP" (NVENC/QSV/AMF) or "CRF" (x264)
    pub rate_control: String,
    pub bitrate: u32,
    pub max_bitrate: u32,
    /// CQ / CRF level
    pub cq: u32,
    /// 0 = auto (2 s)
    pub keyint_sec: u32,
    /// encoder preset ("p5", "veryfast", "quality" ...), empty = default
    pub preset: String,
    /// "high", "main", "baseline", empty = default
    pub profile: String,
    /// B-frames, -1 = encoder default
    pub bframes: i64,
    /// x264 custom settings (x264opts / x264Settings), `key=value ...`
    pub opts: String,
}

impl Default for EncoderTuning {
    fn default() -> Self {
        Self {
            rate_control: "CBR".into(),
            bitrate: 2500,
            max_bitrate: 0,
            cq: 20,
            keyint_sec: 0,
            preset: String::new(),
            profile: String::new(),
            bframes: -1,
            opts: String::new(),
        }
    }
}

impl EncoderTuning {
    pub fn from_json(v: &serde_json::Value) -> Self {
        let d = Self::default();
        let st = |k: &str| v.get(k).and_then(|x| x.as_str()).map(String::from);
        let n = |k: &str| v.get(k).and_then(|x| x.as_i64());
        Self {
            rate_control: st("rate_control").unwrap_or(d.rate_control),
            bitrate: n("bitrate").map(|x| x as u32).unwrap_or(d.bitrate),
            max_bitrate: n("max_bitrate").map(|x| x as u32).unwrap_or(0),
            cq: n("cqp").or(n("crf")).or(n("cq")).map(|x| x as u32).unwrap_or(d.cq),
            keyint_sec: n("keyint_sec").map(|x| x as u32).unwrap_or(0),
            preset: st("preset2").or(st("preset")).unwrap_or_default(),
            profile: st("profile").unwrap_or_default(),
            bframes: n("bf").unwrap_or(-1),
            opts: st("x264opts").unwrap_or_default(),
        }
    }
    /// Merge into an existing encoder json (unknown keys are kept).
    pub fn write_json(&self, v: &mut serde_json::Map<String, serde_json::Value>) {
        v.insert("rate_control".into(), self.rate_control.clone().into());
        v.insert("bitrate".into(), self.bitrate.into());
        if self.max_bitrate > 0 {
            v.insert("max_bitrate".into(), self.max_bitrate.into());
        }
        v.insert("cqp".into(), self.cq.into());
        v.insert("crf".into(), self.cq.into());
        v.insert("keyint_sec".into(), self.keyint_sec.into());
        if self.preset.starts_with('p') && self.preset.len() == 2 {
            v.insert("preset2".into(), self.preset.clone().into());
        } else if !self.preset.is_empty() {
            v.insert("preset".into(), self.preset.clone().into());
        }
        if !self.profile.is_empty() {
            v.insert("profile".into(), self.profile.clone().into());
        }
        if self.bframes >= 0 {
            v.insert("bf".into(), self.bframes.into());
        }
        if !self.opts.is_empty() {
            v.insert("x264opts".into(), self.opts.clone().into());
        }
    }
    pub fn constant_quality(&self) -> bool {
        matches!(self.rate_control.as_str(), "CQP" | "CRF" | "ICQ")
    }
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            base_width: 1920,
            base_height: 1080,
            output_width: 1920,
            output_height: 1080,
            fps_type: 0,
            fps_common: "30".into(),
            fps_num: 30,
            fps_den: 1,
            sample_rate: 48_000,
            monitoring_device: "default".into(),
            channels: 2,
            output_mode: "Simple".into(),
            rec_path: String::new(),
            rec_format: "hybrid_mp4".into(),
            mux_custom: String::new(),
            simple_use_advanced: false,
            simple_preset_x264: "veryfast".into(),
            simple_preset_nvenc: "p5".into(),
            simple_preset_qsv: "balanced".into(),
            simple_preset_amd: "balanced".into(),
            simple_x264_opts: String::new(),
            replay_enabled: false,
            open_stats_on_startup: false,
            meter_decay_rate: 23.53,
            true_peak: false,
            no_space_filename: false,
            rec_encoder: "nvenc".into(),
            stream_encoder: "nvenc".into(),
            video_bitrate_kbps: 6000,
            audio_bitrate_kbps: 160,
            replay_buffer_seconds: 20,
            replay_buffer_mb: 512,
            stream_server: String::new(),
            stream_key: String::new(),
            stream_use_auth: false,
            stream_username: String::new(),
            stream_password: String::new(),
            filename_format: DEFAULT_FILENAME_FORMAT.into(),
            overwrite_if_exists: false,
            replay_prefix: "Replay".into(),
            replay_suffix: String::new(),
            reconnect: true,
            retry_delay: 2,
            max_retries: 25,
            bind_ip: "default".into(),
            low_latency: false,
            new_socket_loop: false,
            ip_family: "IPv4+IPv6".into(),
            dynamic_bitrate: false,
            color_format: "NV12".into(),
            color_space: "709".into(),
            color_range: "Partial".into(),
            sdr_white_level: 300,
            hdr_nominal_peak: 1000,
            scale_type: "bicubic".into(),
            auto_remux: true,
            rec_split: false,
            rec_split_type: "Time".into(),
            rec_split_time_min: 15,
            rec_split_size_mb: 2048,
            stream_tuning: EncoderTuning::default(),
            rec_tuning: EncoderTuning::default(),
            stream_track: 1,
            rec_tracks: 1,
            track_bitrates: [160; 6],
            track_names: Default::default(),
            ff: FfOutput::default(),
            stream_rescale: None,
            ignore_recommended: false,
            multitrack: MultitrackSettings::default(),
            rec_rescale: None,
            rec_quality: "Stream".into(),
            stream_service_type: "rtmp_custom".into(),
            stream_service_name: String::new(),
            hotkeys: BTreeMap::new(),
            delay_enable: false,
            delay_sec: 20,
            delay_preserve: true,
        }
    }
}

pub const DEFAULT_FILENAME_FORMAT: &str = "%CCYY-%MM-%DD %hh-%mm-%ss";

/// Local date/time parts for [`format_filename`].
#[derive(Clone, Copy, Debug, Default)]
pub struct DateTime {
    pub year: u32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    /// 0 = Sunday
    pub weekday: u32,
}

/// Port of os_generate_formatted_filename (without the extension).
/// `space` = false replaces spaces with underscores like OBS' "no spaces" option.
pub fn format_filename(
    fmt: &str,
    t: DateTime,
    space: bool,
    fps: f64,
    cres: (u32, u32),
    ores: (u32, u32),
) -> String {
    const DAYS: [&str; 7] = [
        "Sunday",
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
    ];
    const MONTHS: [&str; 12] = [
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
    let subs: Vec<(&str, String)> = vec![
        ("%CCYY", format!("{:04}", t.year)),
        ("%YY", format!("{:02}", t.year % 100)),
        ("%MM", format!("{:02}", t.month)),
        ("%DD", format!("{:02}", t.day)),
        ("%hh", format!("{:02}", t.hour)),
        ("%mm", format!("{:02}", t.minute)),
        ("%ss", format!("{:02}", t.second)),
        ("%FPS", format!("{}", fps.round() as i64)),
        ("%CRES", format!("{}x{}", cres.0, cres.1)),
        ("%ORES", format!("{}x{}", ores.0, ores.1)),
        ("%VF", "nv12".into()),
        ("%%", "%".into()),
        ("%a", DAYS[t.weekday as usize % 7][..3].into()),
        ("%A", DAYS[t.weekday as usize % 7].into()),
        ("%b", MONTHS[(t.month.max(1) - 1) as usize % 12][..3].into()),
        ("%B", MONTHS[(t.month.max(1) - 1) as usize % 12].into()),
        ("%d", format!("{:02}", t.day)),
        ("%H", format!("{:02}", t.hour)),
        (
            "%I",
            format!("{:02}", if t.hour % 12 == 0 { 12 } else { t.hour % 12 }),
        ),
        ("%m", format!("{:02}", t.month)),
        ("%M", format!("{:02}", t.minute)),
        ("%p", (if t.hour < 12 { "AM" } else { "PM" }).into()),
        ("%S", format!("{:02}", t.second)),
        ("%y", format!("{:02}", t.year % 100)),
        ("%Y", format!("{:04}", t.year)),
    ];
    let mut out = String::new();
    let mut rest = fmt;
    'outer: while !rest.is_empty() {
        for (k, v) in &subs {
            if let Some(r) = rest.strip_prefix(k) {
                out.push_str(v);
                rest = r;
                continue 'outer;
            }
        }
        let c = rest.chars().next().unwrap();
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    let out: String = out
        .chars()
        .map(|c| if "\\/:*?\"<>|".contains(c) { '_' } else { c })
        .collect();
    if space {
        out
    } else {
        out.replace(' ', "_")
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
        p.delay_preserve = ini.get("Output", "DelayPreserve").map(|v| v == "true" || v == "1").unwrap_or(true);
        let o = "Output";
        p.filename_format = ini
            .get(o, "FilenameFormatting")
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_FILENAME_FORMAT)
            .to_string();
        let b =
            |s: &str, k: &str, d: bool| ini.get(s, k).map(|v| v == "true" || v == "1").unwrap_or(d);
        p.overwrite_if_exists = b(o, "OverwriteIfExists", false);
        p.reconnect = b(o, "Reconnect", true);
        p.retry_delay = ini.get_u32(o, "RetryDelay").unwrap_or(2);
        p.max_retries = ini.get_u32(o, "MaxRetries").unwrap_or(25);
        p.bind_ip = ini.get(o, "BindIP").unwrap_or("default").to_string();
        p.low_latency = b(o, "LowLatencyEnable", false);
        p.new_socket_loop = b(o, "NewSocketLoopEnable", false);
        p.ip_family = ini.get(o, "IPFamily").unwrap_or("IPv4+IPv6").to_string();
        p.dynamic_bitrate = b(o, "DynamicBitrate", false);
        p.stream_track = ini.get_u32("AdvOut", "TrackIndex").unwrap_or(1).clamp(1, 6);
        p.rec_tracks = ini.get_u32("AdvOut", "RecTracks").unwrap_or(1) & 0x3f;
        let res = |on: &str, r: &str| -> Option<(u32, u32)> {
            if !ini.get("AdvOut", on).map(|v| v == "true" || v == "1").unwrap_or(false) {
                return None;
            }
            let (w, h) = ini.get("AdvOut", r)?.split_once('x')?;
            Some((w.trim().parse().ok()?, h.trim().parse().ok()?))
        };
        p.stream_rescale = res("Rescale", "RescaleRes");
        p.ignore_recommended = ini
            .get("Stream1", "IgnoreRecommended")
            .map(|v| v == "true" || v == "1")
            .unwrap_or(false);
        p.rec_rescale = res("RecRescale", "RecRescaleRes");
        {
            let b = |k: &str, d: bool| ini.get("Stream1", k).map(|v| v == "true" || v == "1").unwrap_or(d);
            let n = |k: &str| ini.get("Stream1", k).and_then(|v| v.trim().parse::<u32>().ok());
            let m = &mut p.multitrack;
            m.enabled = b("EnableMultitrackVideo", false);
            m.bitrate_auto = b("MultitrackVideoMaximumAggregateBitrateAuto", true);
            m.bitrate = n("MultitrackVideoMaximumAggregateBitrate").unwrap_or(0);
            m.tracks_auto = b("MultitrackVideoMaximumVideoTracksAuto", true);
            m.tracks = n("MultitrackVideoMaximumVideoTracks").unwrap_or(0);
            m.dump = b("MultitrackVideoStreamDumpEnabled", false);
            m.override_enabled = b("MultitrackVideoConfigOverrideEnabled", false);
            // SerializeConfigText: {"text": "..."}
            m.override_json = ini
                .get("Stream1", "MultitrackVideoConfigOverride")
                .and_then(|v| serde_json::from_str::<serde_json::Value>(v).ok())
                .and_then(|v| v.get("text").and_then(|t| t.as_str()).map(String::from))
                .unwrap_or_default();
        }
        {
            let a = "AdvOut";
            let d = FfOutput::default();
            let g = |k: &str, d: &str| ini.get(a, k).unwrap_or(d).to_string();
            p.ff = FfOutput {
                enabled: ini.get(a, "RecType") == Some("FFmpeg"),
                to_file: ini.get(a, "FFOutputToFile").map(|v| v == "true" || v == "1").unwrap_or(true),
                path: g("FFFilePath", ""),
                url: g("FFURL", ""),
                format: g("FFFormat", ""),
                extension: g("FFExtension", &d.extension),
                mux_custom: g("FFMCustom", ""),
                vbitrate: ini.get_u32(a, "FFVBitrate").unwrap_or(d.vbitrate),
                gop: ini.get_u32(a, "FFVGOPSize").unwrap_or(d.gop),
                vencoder: g("FFVEncoder", &d.vencoder),
                vcustom: g("FFVCustom", ""),
                abitrate: ini.get_u32(a, "FFABitrate").unwrap_or(d.abitrate),
                aencoder: g("FFAEncoder", &d.aencoder),
                acustom: g("FFACustom", ""),
            };
        }
        for i in 0..6 {
            p.track_bitrates[i] = ini
                .get_u32("AdvOut", &format!("Track{}Bitrate", i + 1))
                .unwrap_or(160);
            p.track_names[i] = ini
                .get("AdvOut", &format!("Track{}Name", i + 1))
                .unwrap_or("")
                .to_string();
        }
        p.replay_prefix = ini
            .get("SimpleOutput", "RecRBPrefix")
            .unwrap_or("Replay")
            .to_string();
        p.replay_suffix = ini
            .get("SimpleOutput", "RecRBSuffix")
            .unwrap_or("")
            .to_string();
        p.color_format = ini
            .get("Video", "ColorFormat")
            .unwrap_or("NV12")
            .to_string();
        p.color_space = ini.get("Video", "ColorSpace").unwrap_or("709").to_string();
        p.color_range = ini
            .get("Video", "ColorRange")
            .unwrap_or("Partial")
            .to_string();
        p.sdr_white_level = ini
            .get_u32("Video", "SdrWhiteLevel")
            .unwrap_or(300)
            .clamp(80, 480);
        p.hdr_nominal_peak = ini
            .get_u32("Video", "HdrNominalPeakLevel")
            .unwrap_or(1000)
            .clamp(400, 10000);
        p.scale_type = ini
            .get("Video", "ScaleType")
            .unwrap_or("bicubic")
            .to_string();
        p.auto_remux = ini
            .get("Video", "AutoRemux")
            .map(|v| v == "true" || v == "1")
            .unwrap_or(true);
        p.rec_split = ini
            .get("AdvOut", "RecSplitFile")
            .map(|v| v == "true" || v == "1")
            .unwrap_or(false);
        p.rec_split_type = ini
            .get("AdvOut", "RecSplitFileType")
            .unwrap_or("Time")
            .to_string();
        p.rec_split_time_min = ini
            .get_u32("AdvOut", "RecSplitFileTime")
            .unwrap_or(15)
            .max(1);
        p.rec_split_size_mb = ini
            .get_u32("AdvOut", "RecSplitFileSize")
            .unwrap_or(2048)
            .max(1);
        p.rec_quality = ini
            .get("SimpleOutput", "RecQuality")
            .unwrap_or("Stream")
            .to_string();
        if let Some(h) = ini.sections.get("Hotkeys") {
            p.hotkeys = h.clone();
            migrate_hotkeys(&mut p.hotkeys);
        }
        let v = "Video";
        p.base_width = ini.get_u32(v, "BaseCX").unwrap_or(p.base_width);
        p.base_height = ini.get_u32(v, "BaseCY").unwrap_or(p.base_height);
        p.output_width = ini.get_u32(v, "OutputCX").unwrap_or(p.base_width);
        p.output_height = ini.get_u32(v, "OutputCY").unwrap_or(p.base_height);
        p.fps_type = ini.get_u32(v, "FPSType").unwrap_or(0).min(2);
        p.fps_common = ini.get(v, "FPSCommon").unwrap_or("30").to_string();
        match p.fps_type {
            1 => {
                p.fps_num = ini.get_u32(v, "FPSInt").unwrap_or(30);
                p.fps_den = 1;
            }
            2 => {
                p.fps_num = ini.get_u32(v, "FPSNum").unwrap_or(30);
                p.fps_den = ini.get_u32(v, "FPSDen").unwrap_or(1).max(1);
            }
            _ => {
                let common = ini.get(v, "FPSCommon").unwrap_or("30");
                (p.fps_num, p.fps_den) = match common {
                    "10" => (10, 1),
                    "20" => (20, 1),
                    "24 NTSC" => (24000, 1001),
                    "25" | "25 PAL" => (25, 1),
                    "29.97" => (30000, 1001),
                    "48" => (48, 1),
                    "50" | "50 PAL" => (50, 1),
                    "59.94" => (60000, 1001),
                    "60" => (60, 1),
                    // OBSBasic::GetFPSCommon: anything else is 30
                    _ => (30, 1),
                };
            }
        }
        p.sample_rate = ini.get_u32("Audio", "SampleRate").unwrap_or(48_000);
        p.meter_decay_rate = ini
            .get("Audio", "MeterDecayRate")
            .and_then(|v| v.parse().ok())
            .unwrap_or(23.53);
        p.true_peak = ini.get_u32("Audio", "PeakMeterType").unwrap_or(0) == 1;
        p.monitoring_device = ini
            .get("Audio", "MonitoringDeviceId")
            .unwrap_or("default")
            .to_string();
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
        {
            let s = |k: &str, d: &str| ini.get("SimpleOutput", k).unwrap_or(d).to_string();
            p.simple_use_advanced = b("SimpleOutput", "UseAdvanced", false);
            p.open_stats_on_startup = b("General", "OpenStatsOnStartup", false);
            p.simple_preset_x264 = s("Preset", "veryfast");
            p.simple_preset_nvenc = s("NVENCPreset2", "p5");
            p.simple_preset_qsv = s("QSVPreset", "balanced");
            p.simple_preset_amd = s("AMDPreset", "balanced");
            p.simple_x264_opts = s("x264Settings", "");
        }
        let simple = p.output_mode != "Advanced";
        if simple {
            p.rec_path = ini
                .get("SimpleOutput", "FilePath")
                .unwrap_or("")
                .to_string();
            p.rec_format = ini
                .get("SimpleOutput", "RecFormat2")
                .or(ini.get("SimpleOutput", "RecFormat"))
                .unwrap_or("hybrid_mp4")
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
            p.replay_buffer_mb = ini.get_u32("SimpleOutput", "RecRBSize").unwrap_or(512);
            p.mux_custom = ini.get("SimpleOutput", "MuxerCustom").unwrap_or("").to_string();
            p.replay_enabled = b("SimpleOutput", "RecRB", false);
            p.no_space_filename = b("SimpleOutput", "FileNameWithoutSpace", false);
        } else {
            p.rec_path = ini.get("AdvOut", "RecFilePath").unwrap_or("").to_string();
            p.rec_format = ini
                .get("AdvOut", "RecFormat2")
                .or(ini.get("AdvOut", "RecFormat"))
                .unwrap_or("hybrid_mp4")
                .to_string();
            p.stream_encoder = ini
                .get("AdvOut", "Encoder")
                .unwrap_or("obs_x264")
                .to_string();
            p.rec_encoder = ini
                .get("AdvOut", "RecEncoder")
                .unwrap_or("none")
                .to_string();
            p.replay_buffer_seconds = ini.get_u32("AdvOut", "RecRBTime").unwrap_or(20);
            p.replay_buffer_mb = ini.get_u32("AdvOut", "RecRBSize").unwrap_or(512);
            p.mux_custom = ini.get("AdvOut", "RecMuxerCustom").unwrap_or("").to_string();
            p.replay_enabled = b("AdvOut", "RecRB", false);
            p.no_space_filename = b("AdvOut", "RecFileNameWithoutSpace", false);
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
            p.stream_service_name = svc
                .pointer("/settings/service")
                .and_then(|x| x.as_str())
                .unwrap_or("")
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
            let sv = |k: &str| svc.pointer(&format!("/settings/{k}")).and_then(|x| x.as_str()).unwrap_or("").to_string();
            p.stream_use_auth = svc.pointer("/settings/use_auth").and_then(|x| x.as_bool()).unwrap_or(false);
            p.stream_username = sv("username");
            p.stream_password = sv("password");
        }
        p
    }

    pub fn write_ini(&self, ini: &mut Ini) {
        ini.set("Video", "BaseCX", self.base_width);
        ini.set("Video", "BaseCY", self.base_height);
        ini.set("Video", "OutputCX", self.output_width);
        ini.set("Video", "OutputCY", self.output_height);
        // OBSBasicSettings::SaveVideoSettings writes every FPS key
        ini.set("Video", "FPSType", self.fps_type);
        ini.set("Video", "FPSCommon", &self.fps_common);
        ini.set("Video", "FPSInt", (self.fps_num / self.fps_den.max(1)).max(1));
        ini.set("Video", "FPSNum", self.fps_num);
        ini.set("Video", "FPSDen", self.fps_den);
        ini.set("Audio", "SampleRate", self.sample_rate);
        ini.set("Audio", "MeterDecayRate", self.meter_decay_rate);
        ini.set("Audio", "PeakMeterType", self.true_peak as u32);
        ini.set("Audio", "MonitoringDeviceId", &self.monitoring_device);
        ini.set("Output", "Mode", &self.output_mode);
        ini.set("SimpleOutput", "FilePath", &self.rec_path);
        ini.set("SimpleOutput", "RecFormat2", &self.rec_format);
        ini.set("SimpleOutput", "VBitrate", self.video_bitrate_kbps);
        ini.set("SimpleOutput", "ABitrate", self.audio_bitrate_kbps);
        ini.set("SimpleOutput", "StreamEncoder", &self.stream_encoder);
        if self.output_mode == "Advanced" {
            ini.set("AdvOut", "RecEncoder", &self.rec_encoder);
        } else {
            ini.set("SimpleOutput", "RecEncoder", &self.rec_encoder);
        }
        ini.set("SimpleOutput", "RecRBTime", self.replay_buffer_seconds);
        ini.set("SimpleOutput", "RecRBSize", self.replay_buffer_mb);
        // the advanced-mode keys too, so switching modes keeps the values
        ini.set("AdvOut", "RecFilePath", &self.rec_path);
        ini.set("AdvOut", "RecFormat2", &self.rec_format);
        ini.set("AdvOut", "RecRBTime", self.replay_buffer_seconds);
        ini.set("AdvOut", "RecRBSize", self.replay_buffer_mb);
        ini.set("SimpleOutput", "MuxerCustom", &self.mux_custom);
        ini.set("SimpleOutput", "RecRB", self.replay_enabled);
        ini.set("General", "OpenStatsOnStartup", self.open_stats_on_startup);
        ini.set("AdvOut", "RecRB", self.replay_enabled);
        ini.set("SimpleOutput", "UseAdvanced", self.simple_use_advanced);
        ini.set("SimpleOutput", "Preset", &self.simple_preset_x264);
        ini.set("SimpleOutput", "NVENCPreset2", &self.simple_preset_nvenc);
        ini.set("SimpleOutput", "QSVPreset", &self.simple_preset_qsv);
        ini.set("SimpleOutput", "AMDPreset", &self.simple_preset_amd);
        ini.set("SimpleOutput", "x264Settings", &self.simple_x264_opts);
        ini.set("AdvOut", "RecMuxerCustom", &self.mux_custom);
        ini.set("SimpleOutput", "FileNameWithoutSpace", self.no_space_filename);
        ini.set("AdvOut", "RecFileNameWithoutSpace", self.no_space_filename);
        ini.set("Output", "DelayEnable", self.delay_enable);
        ini.set("Output", "FilenameFormatting", &self.filename_format);
        ini.set("Output", "OverwriteIfExists", self.overwrite_if_exists);
        ini.set("Output", "Reconnect", self.reconnect);
        ini.set("Output", "RetryDelay", self.retry_delay);
        ini.set("Output", "MaxRetries", self.max_retries);
        ini.set("Output", "BindIP", &self.bind_ip);
        ini.set("Output", "LowLatencyEnable", self.low_latency);
        ini.set("Output", "NewSocketLoopEnable", self.new_socket_loop);
        ini.set("Output", "IPFamily", &self.ip_family);
        ini.set("Output", "DynamicBitrate", self.dynamic_bitrate);
        ini.set("AdvOut", "TrackIndex", self.stream_track);
        ini.set("AdvOut", "RecTracks", self.rec_tracks);
        ini.set("Stream1", "IgnoreRecommended", self.ignore_recommended);
        {
            let m = &self.multitrack;
            ini.set("Stream1", "EnableMultitrackVideo", m.enabled);
            ini.set("Stream1", "MultitrackVideoMaximumAggregateBitrateAuto", m.bitrate_auto);
            ini.set("Stream1", "MultitrackVideoMaximumAggregateBitrate", m.bitrate);
            ini.set("Stream1", "MultitrackVideoMaximumVideoTracksAuto", m.tracks_auto);
            ini.set("Stream1", "MultitrackVideoMaximumVideoTracks", m.tracks);
            ini.set("Stream1", "MultitrackVideoStreamDumpEnabled", m.dump);
            ini.set("Stream1", "MultitrackVideoConfigOverrideEnabled", m.override_enabled);
            ini.set(
                "Stream1",
                "MultitrackVideoConfigOverride",
                serde_json::json!({ "text": m.override_json }).to_string(),
            );
        }
        for (on, r, v) in [("Rescale", "RescaleRes", self.stream_rescale), ("RecRescale", "RecRescaleRes", self.rec_rescale)] {
            ini.set("AdvOut", on, v.is_some());
            if let Some((w, h)) = v {
                ini.set("AdvOut", r, format!("{w}x{h}"));
            }
        }
        {
            let (a, f) = ("AdvOut", &self.ff);
            ini.set(a, "RecType", if f.enabled { "FFmpeg" } else { "Standard" });
            ini.set(a, "FFOutputToFile", f.to_file);
            ini.set(a, "FFFilePath", &f.path);
            ini.set(a, "FFURL", &f.url);
            ini.set(a, "FFFormat", &f.format);
            ini.set(a, "FFExtension", &f.extension);
            ini.set(a, "FFMCustom", &f.mux_custom);
            ini.set(a, "FFVBitrate", f.vbitrate);
            ini.set(a, "FFVGOPSize", f.gop);
            ini.set(a, "FFVEncoder", &f.vencoder);
            ini.set(a, "FFVCustom", &f.vcustom);
            ini.set(a, "FFABitrate", f.abitrate);
            ini.set(a, "FFAEncoder", &f.aencoder);
            ini.set(a, "FFACustom", &f.acustom);
        }
        for i in 0..6 {
            ini.set("AdvOut", &format!("Track{}Bitrate", i + 1), self.track_bitrates[i]);
            ini.set("AdvOut", &format!("Track{}Name", i + 1), &self.track_names[i]);
        }
        ini.set("SimpleOutput", "RecRBPrefix", &self.replay_prefix);
        ini.set("SimpleOutput", "RecRBSuffix", &self.replay_suffix);
        ini.set("Video", "ColorFormat", &self.color_format);
        ini.set("Video", "ColorSpace", &self.color_space);
        ini.set("Video", "ColorRange", &self.color_range);
        ini.set("Video", "SdrWhiteLevel", &self.sdr_white_level.to_string());
        ini.set(
            "Video",
            "HdrNominalPeakLevel",
            &self.hdr_nominal_peak.to_string(),
        );
        ini.set("Video", "ScaleType", &self.scale_type);
        ini.set("Video", "AutoRemux", self.auto_remux);
        ini.set("AdvOut", "RecSplitFile", self.rec_split);
        ini.set("AdvOut", "RecSplitFileType", &self.rec_split_type);
        ini.set("AdvOut", "RecSplitFileTime", self.rec_split_time_min);
        ini.set("AdvOut", "RecSplitFileSize", self.rec_split_size_mb);
        ini.set("SimpleOutput", "RecQuality", &self.rec_quality);
        ini.set(
            "Audio",
            "ChannelSetup",
            match self.channels {
                1 => "Mono",
                3 => "2.1",
                4 => "4.0",
                5 => "4.1",
                6 => "5.1",
                8 => "7.1",
                _ => "Stereo",
            },
        );
        ini.set("Output", "DelaySec", self.delay_sec);
        ini.set("Output", "DelayPreserve", self.delay_preserve);
        for (k, v) in &self.hotkeys {
            ini.set("Hotkeys", k, v);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn encoder_tuning_roundtrip() {
        let v = serde_json::json!({"rate_control": "CQP", "cqp": 18, "keyint_sec": 4, "preset2": "p6", "profile": "high", "bf": 2, "lookahead": true});
        let t = super::EncoderTuning::from_json(&v);
        assert_eq!((t.rate_control.as_str(), t.cq, t.keyint_sec, t.preset.as_str(), t.bframes), ("CQP", 18, 4, "p6", 2));
        assert!(t.constant_quality());
        let mut m = v.as_object().unwrap().clone();
        t.write_json(&mut m);
        assert_eq!(super::EncoderTuning::from_json(&serde_json::Value::Object(m.clone())), t);
        assert_eq!(m["lookahead"], true);
    }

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
        let t = DateTime {
            year: 2026,
            month: 12,
            day: 3,
            hour: 9,
            minute: 5,
            second: 7,
            weekday: 4,
        };
        assert_eq!(
            format_filename(
                DEFAULT_FILENAME_FORMAT,
                t,
                true,
                60.0,
                (1920, 1080),
                (1280, 720)
            ),
            "2026-12-03 09-05-07"
        );
        assert_eq!(
            format_filename(
                "%A %B %I%p %CRES/%FPS %%",
                t,
                false,
                59.94,
                (1920, 1080),
                (1, 1)
            ),
            "Thursday_December_09AM_1920x1080_60_%"
        );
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

/// OBSBasic::InitHotkeys migrations: "OBSBasic.TogglePreviewProgram" becomes the
/// Enable/DisablePreviewProgram pair, and the replay buffer output's
/// "ReplayBuffer" data ("ReplayBuffer.Save" array) becomes
/// "OBSBasic.SaveReplayBuffer" when that key has no user value.
pub fn migrate_hotkeys(h: &mut BTreeMap<String, String>) {
    if let Some(v) = h.remove("OBSBasic.TogglePreviewProgram") {
        h.insert("OBSBasic.EnablePreviewProgram".into(), v.clone());
        h.insert("OBSBasic.DisablePreviewProgram".into(), v);
    }
    let parse = |v: &str| serde_json::from_str::<serde_json::Value>(v).ok();
    let old = h.remove("ReplayBuffer.Save");
    if !h.contains_key("OBSBasic.SaveReplayBuffer") {
        let arr = old
            .as_deref()
            .and_then(parse)
            .and_then(|v| v.get("bindings").cloned())
            .or_else(|| {
                h.get("ReplayBuffer")
                    .and_then(|v| parse(v))
                    .and_then(|v| v.get("ReplayBuffer.Save").cloned())
            })
            .unwrap_or_else(|| serde_json::json!([]));
        h.insert(
            "OBSBasic.SaveReplayBuffer".into(),
            serde_json::json!({ "bindings": arr }).to_string(),
        );
    }
}

#[cfg(test)]
mod hotkey_migrate_tests {
    use super::*;
    #[test]
    fn migrates_old_hotkey_names() {
        let mut h = BTreeMap::new();
        h.insert("OBSBasic.TogglePreviewProgram".to_string(), "T".to_string());
        h.insert(
            "ReplayBuffer".to_string(),
            r#"{"ReplayBuffer.Save":[{"key":"OBS_KEY_F9"}]}"#.to_string(),
        );
        migrate_hotkeys(&mut h);
        assert_eq!(h["OBSBasic.EnablePreviewProgram"], "T");
        assert_eq!(h["OBSBasic.DisablePreviewProgram"], "T");
        assert!(!h.contains_key("OBSBasic.TogglePreviewProgram"));
        assert_eq!(
            h["OBSBasic.SaveReplayBuffer"],
            r#"{"bindings":[{"key":"OBS_KEY_F9"}]}"#
        );
    }
}
