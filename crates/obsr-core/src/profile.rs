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

    // ---- the rest of OBS' output keys (Simple + Advanced modes)
    /// [Video] FPSType 0 common / 1 integer / 2 fraction, FPSCommon text
    pub fps_type: u32,
    pub fps_common: String,
    /// [Audio] ChannelSetup text ("Mono", "Stereo", "2.1", "4.0", "4.1", "5.1", "7.1")
    pub channel_setup: String,
    /// [AdvOut] TrackIndex (0-based here): the streaming audio track
    pub stream_track: usize,
    /// recording tracks bit mask ([AdvOut]/[SimpleOutput] RecTracks)
    pub rec_tracks: u32,
    /// [AdvOut] Track{n}Bitrate / Track{n}Name
    pub track_bitrates: [u32; 6],
    pub track_names: [String; 6],
    /// streaming / recording audio encoder: "aac" | "opus" (simple ids;
    /// advanced ffmpeg_aac / ffmpeg_opus are mapped)
    pub stream_aencoder: String,
    pub rec_aencoder: String,
    /// [SimpleOutput] RecQuality: Stream / Small / HQ / Lossless
    pub simple_rec_quality: String,
    /// [SimpleOutput] UseAdvanced + x264Settings (custom x264 options)
    pub simple_use_advanced: bool,
    pub x264_custom: String,
    /// Advanced recording encoder (recordEncoder.json); encoder "none" = use the stream encoder
    pub rec: EncSettings,
    /// [AdvOut] Rescale / RescaleRes, RecRescale / RecRescaleRes
    pub stream_rescale: Option<(u32, u32)>,
    pub rec_rescale: Option<(u32, u32)>,
    /// [AdvOut] RecType: "Standard" or "FFmpeg" (custom output)
    pub rec_type: String,
    pub ff: FfCustom,
    /// muxer settings ([SimpleOutput] MuxerCustom / [AdvOut] RecMuxerCustom)
    pub mux_custom: String,
    /// replay buffer file name prefix / suffix, max memory (MB)
    pub rb_prefix: String,
    pub rb_suffix: String,
    pub rb_max_mb: u32,
    /// [Output] DelayPreserve
    pub delay_preserve: bool,
    /// network: [Output] BindIP, IPFamily, DynamicBitrate, LowLatencyEnable, NewSocketLoopEnable
    pub bind_ip: String,
    pub ip_family: String,
    pub dyn_bitrate: bool,
    pub low_latency: bool,
    pub new_socket_loop: bool,
    /// custom server authentication (service.json use_auth / username / password)
    pub use_auth: bool,
    pub auth_user: String,
    pub auth_pass: String,
    /// [Stream1] IgnoreRecommended
    pub ignore_recommended: bool,
    /// service.json bwtest (Twitch bandwidth test mode)
    pub bwtest: bool,
    /// [SimpleOutput] FileNameWithoutSpace / [AdvOut] RecFileNameWithoutSpace
    pub no_space: bool,
    /// [AdvOut] RecSplitFileType "Manual": split only by hotkey
    pub split_manual: bool,
    /// [Audio] MeterDecayRate (dB/s: 23.53 fast, 11.76 medium, 8.57 slow) / PeakMeterType (0 sample, 1 true peak)
    pub meter_decay: f64,
    pub peak_meter: u32,
    /// [Video] ColorFormat (NV12 / P010), SdrWhiteLevel, HdrNominalPeakLevel
    pub color_format: String,
    pub sdr_white: u32,
    pub hdr_peak: u32,
}

/// Encoder settings (OBS' streamEncoder.json / recordEncoder.json).
#[derive(Clone, Debug, PartialEq)]
pub struct EncSettings {
    pub encoder: String,
    pub bitrate: u32,
    pub rate_control: String,
    pub cqp: u32,
    pub keyint_sec: u32,
    pub preset: String,
    pub profile: String,
    pub bframes: u32,
}

impl Default for EncSettings {
    fn default() -> Self {
        Self {
            encoder: "none".into(),
            bitrate: 2500,
            rate_control: "CBR".into(),
            cqp: 20,
            keyint_sec: 0,
            preset: "p5".into(),
            profile: "high".into(),
            bframes: 2,
        }
    }
}

impl EncSettings {
    pub fn read_json(&mut self, v: &serde_json::Value) {
        let st = |k: &str| v.get(k).and_then(|x| x.as_str()).map(String::from);
        let n = |k: &str| v.get(k).and_then(|x| x.as_u64()).map(|x| x as u32);
        if let Some(r) = st("rate_control") {
            self.rate_control = r;
        }
        if let Some(c) = n("cqp").or_else(|| n("crf")) {
            self.cqp = c;
        }
        if let Some(k) = n("keyint_sec") {
            self.keyint_sec = k;
        }
        if let Some(p) = st("preset2").or_else(|| st("preset")) {
            self.preset = p;
        }
        if let Some(p) = st("profile") {
            self.profile = p;
        }
        if let Some(b) = n("bf") {
            self.bframes = b.min(4);
        }
        if let Some(b) = n("bitrate") {
            self.bitrate = b;
        }
    }
    pub fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "rate_control": self.rate_control, "bitrate": self.bitrate,
            "cqp": self.cqp, "crf": self.cqp, "keyint_sec": self.keyint_sec,
            "preset2": self.preset, "profile": self.profile, "bf": self.bframes,
        })
    }
}

/// [AdvOut] FF* keys: the "Custom Output (FFmpeg)" recording type.
#[derive(Clone, Debug, PartialEq)]
pub struct FfCustom {
    pub to_file: bool,
    pub path: String,
    pub url: String,
    /// ffmpeg muxer name (FFFormat, e.g. "matroska"); empty = from the extension
    pub format: String,
    pub extension: String,
    pub mux_custom: String,
    pub vbitrate: u32,
    pub gop: u32,
    pub use_rescale: bool,
    pub rescale: (u32, u32),
    /// ffmpeg encoder name (FFVEncoder), empty = no video
    pub vencoder: String,
    pub vcustom: String,
    pub abitrate: u32,
    /// FFAudioMixes bit mask
    pub amixes: u32,
    pub aencoder: String,
    pub acustom: String,
    pub ignore_compat: bool,
}

impl Default for FfCustom {
    fn default() -> Self {
        Self {
            to_file: true,
            path: String::new(),
            url: String::new(),
            format: String::new(),
            extension: "mp4".into(),
            mux_custom: String::new(),
            vbitrate: 2500,
            gop: 250,
            use_rescale: false,
            rescale: (1280, 720),
            vencoder: "libx264".into(),
            vcustom: String::new(),
            abitrate: 160,
            amixes: 1,
            aencoder: "aac".into(),
            acustom: String::new(),
            ignore_compat: false,
        }
    }
}

/// Everything one output (stream / recording / replay buffer) needs from the
/// profile, resolved for the current output mode like OBS' Simple/AdvancedOutput.
#[derive(Clone, Debug, PartialEq)]
pub struct OutputPlan {
    /// encoder id (OBS simple or advanced id; mapped by the engine)
    pub encoder: String,
    pub bitrate: u32,
    pub rate_control: String,
    pub cqp: u32,
    pub keyint_sec: u32,
    pub preset: String,
    pub profile: String,
    pub bframes: u32,
    pub rescale: Option<(u32, u32)>,
    /// (track index, bitrate kbps, name)
    pub tracks: Vec<(usize, u32, String)>,
    /// "aac" | "opus" | "pcm_s16le"
    pub audio_codec: String,
    /// x264 custom options ("key=value key=value")
    pub x264_opts: String,
    /// muxer options ("key=value key=value")
    pub mux_custom: String,
    /// custom ffmpeg output (advanced recording type "FFmpeg")
    pub custom: Option<FfCustom>,
    /// Simple "Lossless": utvideo + PCM in AVI
    pub lossless: bool,
}

/// "1920x1080" → (1920, 1080)
impl Profile {
    /// HDR output: Rec. 2100 colour space with a 10-bit format (OBS' rule).
    pub fn is_hdr(&self) -> bool {
        matches!(self.color_space.as_str(), "2100PQ" | "2100HLG")
            && matches!(self.color_format.as_str(), "P010" | "I010")
    }
}

/// This app's defaults (differ from OBS): HDR (Rec. 2100 PQ, P010), HEVC, 50 Mbps.
pub const DEFAULT_VBITRATE: u32 = 50_000;
pub const DEFAULT_COLOR_SPACE: &str = "2100PQ";
pub const DEFAULT_COLOR_FORMAT: &str = "P010";

pub fn parse_res(s: &str) -> Option<(u32, u32)> {
    let (w, h) = s.trim().split_once(['x', 'X'])?;
    Some((w.trim().parse().ok()?, h.trim().parse().ok()?))
}

fn b(v: bool) -> &'static str {
    if v {
        "true"
    } else {
        "false"
    }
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
            rec_encoder: "nvenc_hevc".into(),
            stream_encoder: "nvenc_hevc".into(),
            video_bitrate_kbps: DEFAULT_VBITRATE,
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
            color_space: DEFAULT_COLOR_SPACE.into(),
            full_range: false,
            split_by_size: false,
            split_minutes: 15,
            split_mb: 2048,
            delay_secs: 20,
            stream_server: String::new(),
            stream_key: String::new(),
            stream_service: String::new(),
            fps_type: 0,
            fps_common: "60".into(),
            channel_setup: "Stereo".into(),
            stream_track: 0,
            rec_tracks: 1,
            track_bitrates: [160; 6],
            track_names: Default::default(),
            stream_aencoder: "aac".into(),
            rec_aencoder: "aac".into(),
            simple_rec_quality: "Stream".into(),
            simple_use_advanced: false,
            x264_custom: String::new(),
            rec: EncSettings::default(),
            stream_rescale: None,
            rec_rescale: None,
            rec_type: "Standard".into(),
            ff: FfCustom::default(),
            mux_custom: String::new(),
            rb_prefix: "Replay".into(),
            rb_suffix: String::new(),
            rb_max_mb: 512,
            delay_preserve: true,
            bind_ip: "default".into(),
            ip_family: "IPv4+IPv6".into(),
            dyn_bitrate: false,
            low_latency: false,
            new_socket_loop: false,
            use_auth: false,
            auth_user: String::new(),
            auth_pass: String::new(),
            ignore_recommended: false,
            bwtest: false,
            no_space: false,
            split_manual: false,
            meter_decay: 23.53,
            peak_meter: 0,
            color_format: DEFAULT_COLOR_FORMAT.into(),
            sdr_white: 300,
            hdr_peak: 1000,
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
        let g = |s: &str, k: &str| ini.get(s, k);
        let gs = |s: &str, k: &str, d: &str| ini.get(s, k).unwrap_or(d).to_string();
        let gb = |s: &str, k: &str, d: bool| match ini.get(s, k) {
            Some(v) => v == "true" || v == "1",
            None => d,
        };
        p.delay_enabled = gb("Output", "DelayEnable", false);
        p.delay_secs = ini.get_u32("Output", "DelaySec").unwrap_or(20);
        p.delay_preserve = gb("Output", "DelayPreserve", true);
        if let Some(f) = g("Output", "FilenameFormatting").filter(|f| !f.is_empty()) {
            p.filename_format = f.to_string();
        }
        p.overwrite = gb("Output", "OverwriteIfExists", false);
        p.auto_remux = gb("Video", "AutoRemux", true);
        p.reconnect = gb("Output", "Reconnect", true);
        p.retry_delay = ini.get_u32("Output", "RetryDelay").unwrap_or(2);
        p.max_retries = ini.get_u32("Output", "MaxRetries").unwrap_or(25);
        p.bind_ip = gs("Output", "BindIP", "default");
        p.ip_family = gs("Output", "IPFamily", "IPv4+IPv6");
        p.dyn_bitrate = gb("Output", "DynamicBitrate", false);
        p.low_latency = gb("Output", "LowLatencyEnable", false);
        p.new_socket_loop = gb("Output", "NewSocketLoopEnable", false);
        p.ignore_recommended = gb("Stream1", "IgnoreRecommended", false);
        if let Some(s) = g("Video", "ScaleType") {
            p.scale_type = s.to_string();
        }
        p.color_space = gs("Video", "ColorSpace", DEFAULT_COLOR_SPACE);
        p.full_range = g("Video", "ColorRange") == Some("Full");
        p.color_format = gs("Video", "ColorFormat", DEFAULT_COLOR_FORMAT);
        p.sdr_white = ini
            .get_u32("Video", "SdrWhiteLevel")
            .unwrap_or(300)
            .clamp(80, 480);
        p.hdr_peak = ini
            .get_u32("Video", "HdrNominalPeakLevel")
            .unwrap_or(1000)
            .clamp(400, 10000);
        p.split_file = gb("AdvOut", "RecSplitFile", false);
        p.split_by_size = g("AdvOut", "RecSplitFileType") == Some("Size");
        p.split_manual = g("AdvOut", "RecSplitFileType") == Some("Manual");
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
        p.fps_type = ini.get_u32(v, "FPSType").unwrap_or(0).min(2);
        p.fps_common = gs(v, "FPSCommon", "60");
        match p.fps_type {
            1 => {
                p.fps_num = ini.get_u32(v, "FPSInt").unwrap_or(30).max(1);
                p.fps_den = 1;
            }
            2 => {
                p.fps_num = ini.get_u32(v, "FPSNum").unwrap_or(30).max(1);
                p.fps_den = ini.get_u32(v, "FPSDen").unwrap_or(1).max(1);
            }
            _ => (p.fps_num, p.fps_den) = common_fps(&p.fps_common),
        }
        p.sample_rate = ini.get_u32("Audio", "SampleRate").unwrap_or(48_000);
        p.channel_setup = gs("Audio", "ChannelSetup", "Stereo");
        p.meter_decay = g("Audio", "MeterDecayRate")
            .and_then(|v| v.parse().ok())
            .unwrap_or(23.53);
        p.peak_meter = ini.get_u32("Audio", "PeakMeterType").unwrap_or(0);
        p.channels = channels_of(&p.channel_setup);
        p.output_mode = gs("Output", "Mode", "Simple");
        for i in 0..6 {
            p.track_bitrates[i] = ini
                .get_u32("AdvOut", &format!("Track{}Bitrate", i + 1))
                .unwrap_or(160);
            p.track_names[i] = gs("AdvOut", &format!("Track{}Name", i + 1), "");
        }
        // Simple mode keys
        let so = "SimpleOutput";
        let simple_enc = gs(so, "StreamEncoder", "nvenc_hevc");
        let simple_preset_key = simple_preset_key(&simple_enc);
        let simple_preset = gs(
            so,
            simple_preset_key,
            if simple_preset_key == "Preset" {
                "veryfast"
            } else {
                "p5"
            },
        );
        p.simple_rec_quality = gs(so, "RecQuality", "Stream");
        p.simple_use_advanced = gb(so, "UseAdvanced", false);
        p.x264_custom = gs(so, "x264Settings", "");
        let adv = p.output_mode == "Advanced";
        if !adv {
            p.rec_path = gs(so, "FilePath", "");
            p.no_space = gb(so, "FileNameWithoutSpace", false);
            p.rec_format = g(so, "RecFormat2")
                .or(g(so, "RecFormat"))
                .unwrap_or("mkv")
                .into();
            p.video_bitrate_kbps = ini.get_u32(so, "VBitrate").unwrap_or(p.video_bitrate_kbps);
            p.audio_bitrate_kbps = ini.get_u32(so, "ABitrate").unwrap_or(p.audio_bitrate_kbps);
            p.stream_encoder = simple_enc.clone();
            p.rec_encoder = gs(so, "RecEncoder", &simple_enc);
            p.preset = simple_preset;
            p.stream_aencoder = gs(so, "StreamAudioEncoder", "aac");
            p.rec_aencoder = gs(so, "RecAudioEncoder", "aac");
            p.rec_tracks = ini.get_u32(so, "RecTracks").unwrap_or(1);
            p.mux_custom = gs(so, "MuxerCustom", "");
            p.replay_buffer_seconds = ini.get_u32(so, "RecRBTime").unwrap_or(20);
            p.replay_buffer_enabled = gb(so, "RecRB", false);
            p.rb_prefix = gs(so, "RecRBPrefix", "Replay");
            p.rb_suffix = gs(so, "RecRBSuffix", "");
            p.rb_max_mb = ini.get_u32(so, "RecRBSize").unwrap_or(512);
            p.track_bitrates = [p.audio_bitrate_kbps; 6];
        } else {
            let ao = "AdvOut";
            p.rec_path = gs(ao, "RecFilePath", "");
            p.no_space = gb(ao, "RecFileNameWithoutSpace", false);
            p.rec_format = g(ao, "RecFormat2")
                .or(g(ao, "RecFormat"))
                .unwrap_or("mkv")
                .into();
            p.stream_encoder = gs(ao, "Encoder", "obs_nvenc_hevc_tex");
            p.rec_encoder = gs(ao, "RecEncoder", "none");
            p.rec.encoder = p.rec_encoder.clone();
            p.stream_track = (ini.get_u32(ao, "TrackIndex").unwrap_or(1).clamp(1, 6) - 1) as usize;
            p.rec_tracks = ini.get_u32(ao, "RecTracks").unwrap_or(1);
            p.audio_bitrate_kbps = p.track_bitrates[p.stream_track];
            p.stream_aencoder = adv_aenc(&gs(ao, "AudioEncoder", "ffmpeg_aac"));
            p.rec_aencoder = adv_aenc(&gs(ao, "RecAudioEncoder", "ffmpeg_aac"));
            p.stream_rescale = gb(ao, "Rescale", false)
                .then(|| g(ao, "RescaleRes").and_then(parse_res))
                .flatten();
            p.rec_rescale = gb(ao, "RecRescale", false)
                .then(|| g(ao, "RecRescaleRes").and_then(parse_res))
                .flatten();
            p.rec_type = gs(ao, "RecType", "Standard");
            p.mux_custom = gs(ao, "RecMuxerCustom", "");
            p.replay_buffer_seconds = ini.get_u32(ao, "RecRBTime").unwrap_or(20);
            p.replay_buffer_enabled = gb(ao, "RecRB", false);
            p.rb_prefix = gs(so, "RecRBPrefix", "Replay");
            p.rb_suffix = gs(so, "RecRBSuffix", "");
            p.rb_max_mb = ini.get_u32(ao, "RecRBSize").unwrap_or(512);
        }
        let ao = "AdvOut";
        let f = &mut p.ff;
        f.to_file = gb(ao, "FFOutputToFile", true);
        f.path = gs(ao, "FFFilePath", "");
        f.url = gs(ao, "FFURL", "");
        f.format = gs(ao, "FFFormat", "");
        f.extension = gs(ao, "FFExtension", "mp4");
        f.mux_custom = gs(ao, "FFMCustom", "");
        f.vbitrate = ini.get_u32(ao, "FFVBitrate").unwrap_or(2500);
        f.gop = ini.get_u32(ao, "FFVGOPSize").unwrap_or(250);
        f.use_rescale = gb(ao, "FFRescale", false);
        f.rescale = g(ao, "FFRescaleRes")
            .and_then(parse_res)
            .unwrap_or((1280, 720));
        f.vencoder = gs(ao, "FFVEncoder", "libx264");
        f.vcustom = gs(ao, "FFVCustom", "");
        f.abitrate = ini.get_u32(ao, "FFABitrate").unwrap_or(160);
        f.amixes = ini.get_u32(ao, "FFAudioMixes").unwrap_or(1);
        f.aencoder = gs(ao, "FFAEncoder", "aac");
        f.acustom = gs(ao, "FFACustom", "");
        f.ignore_compat = gb(ao, "FFIgnoreCompat", false);
        if let Some(svc) = service {
            let st = |k: &str| {
                svc.pointer(&format!("/settings/{k}"))
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string()
            };
            p.stream_server = st("server");
            p.stream_key = st("key");
            p.auth_user = st("username");
            p.auth_pass = st("password");
            p.use_auth = svc.pointer("/settings/use_auth").and_then(|x| x.as_bool()) == Some(true);
            p.bwtest = svc.pointer("/settings/bwtest").and_then(|x| x.as_bool()) == Some(true);
            if svc.get("type").and_then(|x| x.as_str()) == Some("rtmp_common") {
                p.stream_service = st("service");
            }
        }
        p
    }

    pub fn write_ini(&self, ini: &mut Ini) {
        ini.set("Video", "BaseCX", self.base_width);
        ini.set("Video", "BaseCY", self.base_height);
        ini.set("Video", "OutputCX", self.output_width);
        ini.set("Video", "OutputCY", self.output_height);
        ini.set("Video", "FPSType", self.fps_type);
        match self.fps_type {
            0 => ini.set("Video", "FPSCommon", &self.fps_common),
            1 => ini.set("Video", "FPSInt", self.fps_num),
            _ => {
                ini.set("Video", "FPSNum", self.fps_num);
                ini.set("Video", "FPSDen", self.fps_den);
            }
        }
        ini.set("Audio", "SampleRate", self.sample_rate);
        ini.set("Audio", "ChannelSetup", &self.channel_setup);
        ini.set("Audio", "MeterDecayRate", self.meter_decay);
        ini.set("Audio", "PeakMeterType", self.peak_meter);
        ini.set("Output", "Mode", &self.output_mode);
        ini.set("Output", "DelayEnable", b(self.delay_enabled));
        ini.set("Output", "DelaySec", self.delay_secs);
        ini.set("Output", "DelayPreserve", b(self.delay_preserve));
        ini.set("Output", "FilenameFormatting", &self.filename_format);
        ini.set("Output", "OverwriteIfExists", b(self.overwrite));
        ini.set("Video", "AutoRemux", b(self.auto_remux));
        ini.set("Output", "Reconnect", b(self.reconnect));
        ini.set("Output", "RetryDelay", self.retry_delay);
        ini.set("Output", "MaxRetries", self.max_retries);
        ini.set("Output", "BindIP", &self.bind_ip);
        ini.set("Output", "IPFamily", &self.ip_family);
        ini.set("Output", "DynamicBitrate", b(self.dyn_bitrate));
        ini.set("Output", "LowLatencyEnable", b(self.low_latency));
        ini.set("Output", "NewSocketLoopEnable", b(self.new_socket_loop));
        ini.set("Stream1", "IgnoreRecommended", b(self.ignore_recommended));
        ini.set("Video", "ScaleType", &self.scale_type);
        ini.set("Video", "ColorSpace", &self.color_space);
        ini.set(
            "Video",
            "ColorRange",
            if self.full_range { "Full" } else { "Partial" },
        );
        ini.set("Video", "ColorFormat", &self.color_format);
        ini.set("Video", "SdrWhiteLevel", self.sdr_white);
        ini.set("Video", "HdrNominalPeakLevel", self.hdr_peak);
        ini.set("AdvOut", "RecSplitFile", b(self.split_file));
        ini.set(
            "AdvOut",
            "RecSplitFileType",
            if self.split_by_size { "Size" } else { "Time" },
        );
        ini.set("AdvOut", "RecSplitFileTime", self.split_minutes);
        ini.set("AdvOut", "RecSplitFileSize", self.split_mb);
        let so = "SimpleOutput";
        ini.set(so, "RecRBPrefix", &self.rb_prefix);
        ini.set(so, "RecRBSuffix", &self.rb_suffix);
        for i in 0..6 {
            ini.set(
                "AdvOut",
                &format!("Track{}Name", i + 1),
                &self.track_names[i],
            );
        }
        if self.output_mode != "Advanced" {
            ini.set(so, "FilePath", &self.rec_path);
            ini.set(so, "FileNameWithoutSpace", b(self.no_space));
            ini.set(so, "RecFormat2", &self.rec_format);
            ini.set(so, "VBitrate", self.video_bitrate_kbps);
            ini.set(so, "ABitrate", self.audio_bitrate_kbps);
            ini.set(so, "StreamEncoder", &self.stream_encoder);
            ini.set(so, "RecEncoder", &self.rec_encoder);
            ini.set(so, simple_preset_key(&self.stream_encoder), &self.preset);
            ini.set(so, "StreamAudioEncoder", &self.stream_aencoder);
            ini.set(so, "RecAudioEncoder", &self.rec_aencoder);
            ini.set(so, "RecQuality", &self.simple_rec_quality);
            ini.set(so, "RecTracks", self.rec_tracks);
            ini.set(so, "UseAdvanced", b(self.simple_use_advanced));
            ini.set(so, "x264Settings", &self.x264_custom);
            ini.set(so, "MuxerCustom", &self.mux_custom);
            ini.set(so, "RecRBTime", self.replay_buffer_seconds);
            ini.set(so, "RecRB", b(self.replay_buffer_enabled));
            ini.set(so, "RecRBSize", self.rb_max_mb);
        } else {
            let ao = "AdvOut";
            ini.set(ao, "RecFilePath", &self.rec_path);
            ini.set(ao, "RecFileNameWithoutSpace", b(self.no_space));
            ini.set(ao, "RecFormat2", &self.rec_format);
            ini.set(ao, "Encoder", &self.stream_encoder);
            ini.set(ao, "RecEncoder", &self.rec.encoder);
            ini.set(ao, "TrackIndex", self.stream_track + 1);
            ini.set(ao, "RecTracks", self.rec_tracks);
            for i in 0..6 {
                ini.set(
                    ao,
                    &format!("Track{}Bitrate", i + 1),
                    self.track_bitrates[i],
                );
            }
            let aenc = |s: &str| {
                if s == "opus" {
                    "ffmpeg_opus"
                } else {
                    "ffmpeg_aac"
                }
            };
            ini.set(ao, "AudioEncoder", aenc(&self.stream_aencoder));
            ini.set(ao, "RecAudioEncoder", aenc(&self.rec_aencoder));
            ini.set(ao, "Rescale", b(self.stream_rescale.is_some()));
            if let Some((w, h)) = self.stream_rescale {
                ini.set(ao, "RescaleRes", format!("{w}x{h}"));
            }
            ini.set(ao, "RecRescale", b(self.rec_rescale.is_some()));
            if let Some((w, h)) = self.rec_rescale {
                ini.set(ao, "RecRescaleRes", format!("{w}x{h}"));
            }
            ini.set(ao, "RecType", &self.rec_type);
            ini.set(ao, "RecMuxerCustom", &self.mux_custom);
            ini.set(ao, "RecRBTime", self.replay_buffer_seconds);
            ini.set(ao, "RecRB", b(self.replay_buffer_enabled));
            ini.set(ao, "RecRBSize", self.rb_max_mb);
            let f = &self.ff;
            ini.set(ao, "FFOutputToFile", b(f.to_file));
            ini.set(ao, "FFFilePath", &f.path);
            ini.set(ao, "FFURL", &f.url);
            ini.set(ao, "FFFormat", &f.format);
            ini.set(ao, "FFExtension", &f.extension);
            ini.set(ao, "FFMCustom", &f.mux_custom);
            ini.set(ao, "FFVBitrate", f.vbitrate);
            ini.set(ao, "FFVGOPSize", f.gop);
            ini.set(ao, "FFRescale", b(f.use_rescale));
            ini.set(
                ao,
                "FFRescaleRes",
                format!("{}x{}", f.rescale.0, f.rescale.1),
            );
            ini.set(ao, "FFVEncoder", &f.vencoder);
            ini.set(ao, "FFVCustom", &f.vcustom);
            ini.set(ao, "FFABitrate", f.abitrate);
            ini.set(ao, "FFAudioMixes", f.amixes);
            ini.set(ao, "FFAEncoder", &f.aencoder);
            ini.set(ao, "FFACustom", &f.acustom);
            ini.set(ao, "FFIgnoreCompat", b(f.ignore_compat));
        }
    }

    fn tracks_of(&self, mask: u32, simple_bitrate: Option<u32>) -> Vec<(usize, u32, String)> {
        (0..6)
            .filter(|i| mask & (1 << i) != 0)
            .map(|i| {
                (
                    i,
                    simple_bitrate.unwrap_or(self.track_bitrates[i]),
                    self.track_names[i].clone(),
                )
            })
            .collect()
    }

    fn stream_enc(&self) -> EncSettings {
        EncSettings {
            encoder: self.stream_encoder.clone(),
            bitrate: self.video_bitrate_kbps,
            rate_control: self.rate_control.clone(),
            cqp: self.cqp,
            keyint_sec: self.keyint_sec,
            preset: self.preset.clone(),
            profile: self.h264_profile.clone(),
            bframes: self.bframes,
        }
    }

    fn plan_from(&self, e: EncSettings) -> OutputPlan {
        OutputPlan {
            encoder: e.encoder,
            bitrate: e.bitrate,
            rate_control: e.rate_control,
            cqp: e.cqp,
            keyint_sec: e.keyint_sec,
            preset: e.preset,
            profile: e.profile,
            bframes: e.bframes,
            rescale: None,
            tracks: Vec::new(),
            audio_codec: "aac".into(),
            x264_opts: String::new(),
            mux_custom: String::new(),
            custom: None,
            lossless: false,
        }
    }

    /// Streaming output (Simple: StreamEncoder/VBitrate/ABitrate on track 1;
    /// Advanced: streamEncoder.json, TrackIndex, Rescale).
    pub fn stream_plan(&self) -> OutputPlan {
        let mut pl = self.plan_from(self.stream_enc());
        pl.audio_codec = self.stream_aencoder.clone();
        if self.output_mode == "Advanced" {
            pl.rescale = self.stream_rescale;
            pl.tracks = self.tracks_of(1 << self.stream_track, None);
        } else {
            pl.rate_control = "CBR".into();
            pl.tracks = vec![(0, self.audio_bitrate_kbps, String::new())];
            if self.simple_use_advanced {
                pl.x264_opts = self.x264_custom.clone();
            }
        }
        pl
    }

    /// Recording output, like SimpleOutput::LoadRecordingPreset / AdvancedOutput.
    pub fn rec_plan(&self) -> OutputPlan {
        if self.output_mode == "Advanced" {
            if self.rec_type == "FFmpeg" {
                let mut pl = self.plan_from(self.stream_enc());
                pl.custom = Some(self.ff.clone());
                pl.tracks = self.tracks_of(self.ff.amixes.max(1), Some(self.ff.abitrate));
                return pl;
            }
            let mut pl = if self.rec.encoder == "none" || self.rec.encoder.is_empty() {
                self.plan_from(self.stream_enc())
            } else {
                self.plan_from(self.rec.clone())
            };
            pl.audio_codec = self.rec_aencoder.clone();
            pl.rescale = if self.rec.encoder == "none" {
                self.stream_rescale
            } else {
                self.rec_rescale
            };
            pl.tracks = self.tracks_of(self.rec_tracks.max(1), None);
            pl.mux_custom = self.mux_custom.clone();
            return pl;
        }
        let mut pl = match self.simple_rec_quality.as_str() {
            "Stream" => {
                let mut pl = self.stream_plan();
                pl.mux_custom = self.mux_custom.clone();
                return pl;
            }
            "Lossless" => {
                let mut pl = self.plan_from(self.stream_enc());
                pl.lossless = true;
                pl.audio_codec = "pcm_s16le".into();
                pl
            }
            q => {
                // SimpleOutput::CalcCRF: 23 (Small) / 16 (HQ), lowered for small outputs
                let low_cpu = self.rec_encoder == "x264_lowcpu";
                let mut crf: i32 = if q == "HQ" { 16 } else { 23 };
                if low_cpu {
                    crf -= 2;
                }
                let diag = ((self.output_width as f64).powi(2)
                    + (self.output_height as f64).powi(2))
                .sqrt();
                crf -= ((1.0 - diag.min(2000.0) / 2000.0) * 10.0) as i32;
                let mut pl = self.plan_from(EncSettings {
                    encoder: self.rec_encoder.clone(),
                    rate_control: "CQP".into(),
                    cqp: crf.max(0) as u32,
                    preset: if self.rec_encoder.starts_with("x264") {
                        if low_cpu { "ultrafast" } else { "veryfast" }.into()
                    } else {
                        "p5".into()
                    },
                    profile: if matches!(self.rec_encoder.as_str(), "nvenc_hevc" | "nvenc_av1") {
                        "main".into()
                    } else {
                        "high".into()
                    },
                    ..self.stream_enc()
                });
                pl.audio_codec = self.rec_aencoder.clone();
                pl
            }
        };
        pl.tracks = self.tracks_of(self.rec_tracks.max(1), Some(self.audio_bitrate_kbps));
        pl.mux_custom = self.mux_custom.clone();
        pl
    }
}

/// OBS' FPSCommon values
pub const COMMON_FPS: [&str; 10] = [
    "10", "20", "24 NTSC", "25 PAL", "29.97", "30", "48", "50 PAL", "59.94", "60",
];

pub fn common_fps(s: &str) -> (u32, u32) {
    match s {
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
    }
}

pub const CHANNEL_SETUPS: [&str; 7] = ["Mono", "Stereo", "2.1", "4.0", "4.1", "5.1", "7.1"];

pub fn channels_of(setup: &str) -> usize {
    match setup {
        "Mono" => 1,
        "2.1" => 3,
        "4.0" => 4,
        "4.1" => 5,
        "5.1" => 6,
        "7.1" => 8,
        _ => 2,
    }
}

/// SimpleOutput preset key for an encoder (QSVPreset, AMDPreset, NVENCPreset2, Preset)
pub fn simple_preset_key(enc: &str) -> &'static str {
    match enc {
        "qsv" | "qsv_av1" => "QSVPreset",
        "amd" | "amd_hevc" => "AMDPreset",
        "amd_av1" => "AMDAV1Preset",
        "nvenc" | "nvenc_hevc" | "nvenc_av1" => "NVENCPreset2",
        _ => "Preset",
    }
}

fn adv_aenc(id: &str) -> String {
    if id.contains("opus") { "opus" } else { "aac" }.into()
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

    #[test]
    fn plans_follow_output_mode() {
        let ini = Ini::parse(
            "[Output]\nMode=Advanced\n[AdvOut]\nTrackIndex=2\nRecTracks=5\nTrack1Bitrate=192\nTrack2Bitrate=128\nTrack3Bitrate=96\nRecEncoder=obs_x264\nRecRescale=true\nRecRescaleRes=1280x720\nTrack3Name=Mic\n",
        );
        let p = Profile::from_ini(&ini, None);
        let s = p.stream_plan();
        assert_eq!(s.tracks, vec![(1, 128, String::new())]);
        let r = p.rec_plan();
        assert_eq!(r.encoder, "obs_x264");
        assert_eq!(r.rescale, Some((1280, 720)));
        assert_eq!(
            r.tracks,
            vec![(0, 192, String::new()), (2, 96, "Mic".to_string())]
        );
        // round trip
        let mut out = Ini::default();
        p.write_ini(&mut out);
        let q = Profile::from_ini(&out, None);
        assert_eq!(q.rec_plan(), r);

        let simple = Profile::from_ini(
            &Ini::parse(
                "[SimpleOutput]\nRecQuality=HQ\nRecEncoder=x264\nRecTracks=3\nABitrate=128\n",
            ),
            None,
        );
        let r = simple.rec_plan();
        assert_eq!((r.rate_control.as_str(), r.cqp), ("CQP", 16));
        assert_eq!(r.tracks.len(), 2);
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
