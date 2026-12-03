//! Recording / streaming output through an ffmpeg process.
//!
//! Phase-1 stand-in for libobs outputs (obs-ffmpeg-mux, rtmp-output,
//! obs-nvenc): raw NV12 video goes to ffmpeg's stdin, mixed f32 audio goes
//! over a loopback TCP socket, and ffmpeg encodes (h264_nvenc etc.) and muxes.
//! Frames are written straight from the video-io thread, so no extra frame
//! queue is allocated; if ffmpeg falls behind, frames are skipped exactly like
//! libobs' video-io does.

use obsr_core::audio::AUDIO_OUTPUT_FRAMES;
use std::io::{BufWriter, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, SyncSender, TrySendError};
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoEncoder {
    NvencH264,
    NvencHevc,
    NvencAv1,
    QsvH264,
    AmfH264,
    X264,
    QsvHevc,
    QsvAv1,
    AmfHevc,
    AmfAv1,
    SvtAv1,
    AomAv1,
    /// Simple output "Lossless" (utvideo in AVI)
    Utvideo,
}

impl VideoEncoder {
    /// Map OBS encoder ids (simple + advanced output) to ours.
    pub fn from_obs_id(id: &str) -> Self {
        match id {
            "nvenc"
            | "jim_nvenc"
            | "ffmpeg_nvenc"
            | "obs_nvenc_h264_tex"
            | "obs_nvenc_h264_cuda" => Self::NvencH264,
            "nvenc_hevc" | "jim_hevc_nvenc" | "obs_nvenc_hevc_tex" | "obs_nvenc_hevc_cuda" => {
                Self::NvencHevc
            }
            "nvenc_av1" | "jim_av1_nvenc" | "obs_nvenc_av1_tex" | "obs_nvenc_av1_cuda" => {
                Self::NvencAv1
            }
            "qsv" | "obs_qsv11" | "obs_qsv11_v2" => Self::QsvH264,
            "qsv_hevc" | "obs_qsv11_hevc" => Self::QsvHevc,
            "qsv_av1" | "obs_qsv11_av1" => Self::QsvAv1,
            "amd" | "h264_texture_amf" => Self::AmfH264,
            "amd_hevc" | "h265_texture_amf" => Self::AmfHevc,
            "amd_av1" | "av1_texture_amf" => Self::AmfAv1,
            "ffmpeg_svt_av1" => Self::SvtAv1,
            "ffmpeg_aom_av1" => Self::AomAv1,
            "utvideo" => Self::Utvideo,
            _ => Self::X264,
        }
    }
    /// OBS simple-output encoder id.
    pub fn obs_id(self) -> &'static str {
        match self {
            Self::NvencH264 => "nvenc",
            Self::NvencHevc => "nvenc_hevc",
            Self::NvencAv1 => "nvenc_av1",
            Self::QsvH264 => "qsv",
            Self::AmfH264 => "amd",
            Self::X264 => "x264",
            Self::QsvHevc => "qsv_hevc",
            Self::QsvAv1 => "qsv_av1",
            Self::AmfHevc => "amd_hevc",
            Self::AmfAv1 => "amd_av1",
            Self::SvtAv1 => "ffmpeg_svt_av1",
            Self::AomAv1 => "ffmpeg_aom_av1",
            Self::Utvideo => "utvideo",
        }
    }
    /// OBS advanced-output encoder id.
    pub fn adv_id(self) -> &'static str {
        match self {
            Self::NvencH264 => "obs_nvenc_h264_tex",
            Self::NvencHevc => "obs_nvenc_hevc_tex",
            Self::NvencAv1 => "obs_nvenc_av1_tex",
            Self::QsvH264 => "obs_qsv11_v2",
            Self::QsvHevc => "obs_qsv11_hevc",
            Self::QsvAv1 => "obs_qsv11_av1",
            Self::AmfH264 => "h264_texture_amf",
            Self::AmfHevc => "h265_texture_amf",
            Self::AmfAv1 => "av1_texture_amf",
            Self::SvtAv1 => "ffmpeg_svt_av1",
            Self::AomAv1 => "ffmpeg_aom_av1",
            Self::X264 => "obs_x264",
            Self::Utvideo => "utvideo",
        }
    }
    pub fn is_hardware(self) -> bool {
        !matches!(
            self,
            Self::X264 | Self::SvtAv1 | Self::AomAv1 | Self::Utvideo
        )
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::NvencH264 => "NVIDIA NVENC H.264",
            Self::NvencHevc => "NVIDIA NVENC HEVC",
            Self::NvencAv1 => "NVIDIA NVENC AV1",
            Self::QsvH264 => "Intel QSV H.264",
            Self::AmfH264 => "AMD HW H.264 (AVC)",
            Self::X264 => "x264",
            Self::QsvHevc => "QuickSync HEVC",
            Self::QsvAv1 => "QuickSync AV1",
            Self::AmfHevc => "AMD HW H.265 (HEVC)",
            Self::AmfAv1 => "AMD HW AV1",
            Self::SvtAv1 => "SVT-AV1",
            Self::AomAv1 => "AOM AV1",
            Self::Utvideo => "UtVideo",
        }
    }
    /// Advanced output's encoder list (OBS order).
    pub const ALL: [VideoEncoder; 12] = [
        Self::X264,
        Self::NvencH264,
        Self::NvencHevc,
        Self::NvencAv1,
        Self::QsvH264,
        Self::QsvHevc,
        Self::QsvAv1,
        Self::AmfH264,
        Self::AmfHevc,
        Self::AmfAv1,
        Self::SvtAv1,
        Self::AomAv1,
    ];
}

#[derive(Clone, Debug)]
pub enum Target {
    /// Recording file. `format` uses OBS' RecFormat2 names: mkv, mp4, hybrid_mp4, mov, flv, ts, fragmented_mp4.
    File { path: PathBuf, format: String },
    /// rtmp://, rtmps:// or srt:// URL (key already appended for RTMP).
    Stream { url: String },
    /// WHIP (WebRTC) endpoint, bearer token = stream key.
    Whip { url: String, token: String },
    /// Custom FFmpeg output: file path or URL with an ffmpeg muxer name (may be empty).
    Custom { dest: String, format: String },
    /// Replay buffer: rolling MPEG-TS segments on disk (see `save_replay`).
    /// MEMORY: libobs keeps the replay in RAM (up to the configured MB);
    /// here it lives in a temp folder, so RAM use does not grow with length.
    Segments {
        dir: PathBuf,
        segment_secs: u32,
        wrap: u32,
    },
}

/// OBS encoder settings (streamEncoder.json).
#[derive(Clone, Debug)]
pub struct EncOpts {
    /// "CBR", "VBR", "CQP"
    pub rate_control: String,
    pub cqp: u32,
    /// 0 = 2 s
    pub keyint_sec: u32,
    /// NVENC "p1".."p7" or an x264 preset
    pub preset: String,
    pub profile: String,
    /// B-frames in the pre-encoded (NVENC) stream
    pub bframes: u32,
    /// audio tracks: (mixer track index, bitrate kbps, name); empty = track 1
    pub tracks: Vec<(usize, u32, String)>,
    /// "aac" | "opus" | "pcm_s16le"
    pub audio_codec: String,
    /// x264 custom options ("key=value key=value")
    pub x264_opts: String,
    /// muxer options ("key=value key=value")
    pub mux_custom: String,
    /// scale the output before encoding (raw path only)
    pub rescale: Option<(u32, u32)>,
    /// advanced recording type "Custom Output (FFmpeg)"
    pub custom: Option<obsr_core::profile::FfCustom>,
    /// 10-bit P010 frames (HDR)
    pub hdr: bool,
    /// HDR nominal peak (nits) for the mastering display / content light SEI
    pub hdr_peak: u32,
}

impl Default for EncOpts {
    fn default() -> Self {
        Self {
            rate_control: "CBR".into(),
            cqp: 20,
            keyint_sec: 0,
            preset: "p5".into(),
            profile: "high".into(),
            bframes: 0,
            tracks: Vec::new(),
            audio_codec: "aac".into(),
            x264_opts: String::new(),
            mux_custom: String::new(),
            rescale: None,
            custom: None,
            hdr: false,
            hdr_peak: 1000,
        }
    }
}

#[derive(Clone, Debug)]
pub struct OutputConfig {
    pub ffmpeg: PathBuf,
    pub target: Target,
    pub width: u32,
    pub height: u32,
    pub fps_num: u32,
    pub fps_den: u32,
    pub sample_rate: u32,
    pub channels: usize,
    pub encoder: VideoEncoder,
    pub video_bitrate_kbps: u32,
    pub audio_bitrate_kbps: u32,
    /// `Some(fourcc)` ("H264" | "HEVC" | "AV01"): video arrives already encoded
    /// (NVENC texture encoder). Access units are wrapped in IVF so ffmpeg gets
    /// real timestamps (a raw elementary stream has none, and newer ffmpeg then
    /// stops reading the audio input after a few seconds), and ffmpeg only muxes.
    pub encoded: Option<String>,
    /// Stream delay in seconds (OBS [Output] DelaySec); 0 = off.
    pub delay_secs: u32,
    /// Recording: start a new file every N seconds (0 = one file).
    pub split_secs: u32,
    /// color space / full range (signalled in the stream's VUI / container)
    pub color: (crate::compositor::ColorSpace, bool),
    /// encoder options (rate control, keyframes, preset, profile)
    pub enc: EncOpts,
}

impl OutputConfig {
    /// Audio tracks to send (at least track 1).
    pub fn tracks(&self) -> Vec<(usize, u32, String)> {
        if self.enc.tracks.is_empty() {
            vec![(0, self.audio_bitrate_kbps, String::new())]
        } else {
            self.enc.tracks.clone()
        }
    }

    pub fn args(&self, audio_port: u16) -> Vec<String> {
        let fps = format!("{}/{}", self.fps_num, self.fps_den);
        let ks = if self.enc.keyint_sec == 0 {
            2
        } else {
            self.enc.keyint_sec
        };
        let gop = (ks * self.fps_num / self.fps_den.max(1)).max(1).to_string();
        let vb = format!("{}k", self.video_bitrate_kbps);
        let tracks = self.tracks();
        let total_ch = self.channels * tracks.len();
        let mut a: Vec<String> = vec!["-hide_banner", "-loglevel", "warning", "-y"]
            .into_iter()
            .map(String::from)
            .collect();
        a.extend(
            [
                // audio first: ffmpeg probes inputs in order, and the audio
                // socket must be connected before video is fed through stdin.
                // Several tracks arrive interleaved as one wide stream and are
                // split again with pan filters.
                "-probesize",
                "32",
                "-analyzeduration",
                "0",
                "-f",
                "f32le",
                "-ar",
                &self.sample_rate.to_string(),
                "-ac",
                &total_ch.to_string(),
                "-i",
                &format!("tcp://127.0.0.1:{audio_port}"),
            ]
            .iter()
            .map(|s| s.to_string()),
        );
        let custom = self.enc.custom.as_ref();
        if self.encoded.is_some() {
            // pre-encoded elementary stream from NVENC: ffmpeg only muxes
            a.extend(
                [
                    "-probesize",
                    if self.enc.bframes > 0 {
                        "5000000"
                    } else {
                        "1000000"
                    },
                    "-analyzeduration",
                    // with B-frames ffmpeg needs a few frames to learn the reorder delay
                    if self.enc.bframes > 0 { "500000" } else { "0" },
                    "-f",
                    "ivf",
                    "-i",
                    "pipe:0",
                    "-c:v",
                    "copy",
                ]
                .iter()
                .map(|s| s.to_string()),
            );
        } else {
            a.extend(
                [
                    "-probesize",
                    "32",
                    "-analyzeduration",
                    "0",
                    "-f",
                    "rawvideo",
                    "-pix_fmt",
                    if self.enc.hdr { "p010le" } else { "nv12" },
                    "-video_size",
                    &format!("{}x{}", self.width, self.height),
                    "-framerate",
                    &fps,
                    "-i",
                    "pipe:0",
                ]
                .iter()
                .map(|s| s.to_string()),
            );
            let rescale = match custom {
                Some(c) if c.use_rescale => Some(c.rescale),
                Some(_) => None,
                None => self.enc.rescale,
            };
            if let Some((w, h)) = rescale.filter(|r| *r != (self.width, self.height)) {
                a.extend(["-vf".to_string(), format!("scale={w}:{h}:flags=bicubic")]);
            }
            if let Some(c) = custom {
                if c.vencoder.is_empty() {
                    a.push("-vn".into());
                } else {
                    a.extend(["-c:v".to_string(), c.vencoder.clone()]);
                    if c.vbitrate > 0 {
                        a.extend(["-b:v".to_string(), format!("{}k", c.vbitrate)]);
                    }
                    a.extend(["-g".to_string(), c.gop.max(1).to_string()]);
                    a.extend(option_args(&c.vcustom));
                }
            } else {
                self.encoder_args(&mut a, &vb, &gop);
            }
        }
        if custom.is_none() {
            let (mtx, prim, trc) = self.color.0.ffmpeg_names();
            a.extend(
                [
                    "-color_range",
                    if self.color.1 { "pc" } else { "tv" },
                    "-colorspace",
                    mtx,
                    "-color_primaries",
                    prim,
                    "-color_trc",
                    trc,
                ]
                .iter()
                .map(|s| s.to_string()),
            );
        }
        // audio tracks
        if tracks.len() > 1 {
            let layout = match self.channels {
                1 => "mono",
                3 => "2.1",
                4 => "4.0",
                5 => "4.1",
                6 => "5.1",
                8 => "7.1",
                _ => "stereo",
            };
            let fc: Vec<String> = (0..tracks.len())
                .map(|k| {
                    let m: Vec<String> = (0..self.channels)
                        .map(|c| format!("c{c}=c{}", k * self.channels + c))
                        .collect();
                    format!("[0:a]pan={layout}|{}[a{k}]", m.join("|"))
                })
                .collect();
            a.extend(["-filter_complex".to_string(), fc.join(";")]);
            a.extend(["-map".to_string(), "1:v?".to_string()]);
            for k in 0..tracks.len() {
                a.extend(["-map".to_string(), format!("[a{k}]")]);
            }
        }
        let acodec = if let Some(c) = custom {
            c.aencoder.clone()
        } else if matches!(self.target, Target::Whip { .. }) {
            // WebRTC (WHIP) needs Opus
            "libopus".into()
        } else {
            match self.enc.audio_codec.as_str() {
                "opus" => "libopus".into(),
                "pcm_s16le" => "pcm_s16le".into(),
                _ => "aac".into(),
            }
        };
        a.extend(["-c:a".to_string(), acodec.clone()]);
        if !acodec.starts_with("pcm") {
            for (k, (_, kbps, _)) in tracks.iter().enumerate() {
                a.extend([format!("-b:a:{k}"), format!("{kbps}k")]);
            }
        }
        for (k, (_, _, name)) in tracks.iter().enumerate() {
            if !name.is_empty() {
                a.extend([format!("-metadata:s:a:{k}"), format!("title={name}")]);
            }
        }
        if let Some(c) = custom {
            a.extend(option_args(&c.acustom));
            a.extend(option_args(&c.mux_custom));
        } else {
            a.extend(option_args(&self.enc.mux_custom));
        }
        self.target_args(&mut a);
        a
    }

    fn encoder_args(&self, a: &mut Vec<String>, vb: &str, gop: &str) {
        let nv_preset = if self.enc.preset.starts_with('p') && self.enc.preset.len() == 2 {
            self.enc.preset.as_str()
        } else {
            "p5"
        };
        const X264: [&str; 10] = [
            "ultrafast",
            "superfast",
            "veryfast",
            "faster",
            "fast",
            "medium",
            "slow",
            "slower",
            "veryslow",
            "placebo",
        ];
        let x_preset = if X264.contains(&self.enc.preset.as_str()) {
            self.enc.preset.as_str()
        } else {
            "veryfast"
        };
        let enc: Vec<&str> = match self.encoder {
            VideoEncoder::NvencH264 => vec![
                "-c:v",
                "h264_nvenc",
                "-preset",
                nv_preset,
                "-tune",
                "hq",
                "-rc",
                "cbr",
                "-bf",
                "2",
            ],
            VideoEncoder::NvencHevc => vec![
                "-c:v",
                "hevc_nvenc",
                "-preset",
                nv_preset,
                "-tune",
                "hq",
                "-rc",
                "cbr",
            ],
            VideoEncoder::NvencAv1 => vec![
                "-c:v",
                "av1_nvenc",
                "-preset",
                nv_preset,
                "-tune",
                "hq",
                "-rc",
                "cbr",
            ],
            VideoEncoder::QsvH264 => vec!["-c:v", "h264_qsv", "-preset", "medium"],
            VideoEncoder::AmfH264 => vec!["-c:v", "h264_amf", "-quality", "balanced", "-rc", "cbr"],
            VideoEncoder::X264 => vec![
                "-c:v", "libx264", "-preset", x_preset, "-pix_fmt", "yuv420p",
            ],
            VideoEncoder::QsvHevc => vec!["-c:v", "hevc_qsv", "-preset", "medium"],
            VideoEncoder::QsvAv1 => vec!["-c:v", "av1_qsv", "-preset", "medium"],
            VideoEncoder::AmfHevc => vec!["-c:v", "hevc_amf", "-quality", "balanced", "-rc", "cbr"],
            VideoEncoder::AmfAv1 => vec!["-c:v", "av1_amf", "-quality", "balanced", "-rc", "cbr"],
            VideoEncoder::SvtAv1 => vec!["-c:v", "libsvtav1", "-preset", "8"],
            VideoEncoder::AomAv1 => vec!["-c:v", "libaom-av1", "-cpu-used", "8", "-row-mt", "1"],
            VideoEncoder::Utvideo => {
                a.extend(["-c:v".to_string(), "utvideo".to_string()]);
                return;
            }
        };
        let mut enc: Vec<String> = enc.iter().map(|s| s.to_string()).collect();
        if self.enc.hdr {
            // 10-bit output (HDR)
            if let Some(i) = enc.iter().position(|x| x == "yuv420p") {
                enc[i] = "yuv420p10le".into();
            } else {
                enc.extend(["-pix_fmt".to_string(), "p010le".to_string()]);
            }
            if matches!(
                self.encoder,
                VideoEncoder::NvencHevc | VideoEncoder::QsvHevc | VideoEncoder::AmfHevc
            ) {
                enc.extend(["-profile:v".to_string(), "main10".to_string()]);
            }
        }
        // rate control: the encoders' own -rc flags are replaced for VBR / CQP
        if let Some(i) = enc.iter().position(|x| x == "-rc") {
            enc[i + 1] = match self.enc.rate_control.as_str() {
                "VBR" => "vbr".into(),
                "CQP" => "constqp".into(),
                _ => enc[i + 1].clone(),
            };
        }
        a.extend(enc);
        if matches!(
            self.encoder,
            VideoEncoder::NvencH264
                | VideoEncoder::QsvH264
                | VideoEncoder::AmfH264
                | VideoEncoder::X264
        ) && !self.enc.profile.is_empty()
        {
            a.extend(["-profile:v".to_string(), self.enc.profile.clone()]);
        }
        match self.enc.rate_control.as_str() {
            "CQP" => {
                let q = self.enc.cqp.to_string();
                if self.encoder == VideoEncoder::X264 {
                    a.extend(["-qp".to_string(), q]);
                } else {
                    a.extend(["-qp".to_string(), q.clone(), "-cq".to_string(), q]);
                }
            }
            "VBR" => a.extend([
                "-b:v".to_string(),
                vb.to_string(),
                "-maxrate".to_string(),
                format!("{}k", self.video_bitrate_kbps * 3 / 2),
                "-bufsize".to_string(),
                format!("{}k", self.video_bitrate_kbps * 2),
            ]),
            _ => a.extend([
                "-b:v".to_string(),
                vb.to_string(),
                "-maxrate".to_string(),
                vb.to_string(),
                "-bufsize".to_string(),
                format!("{}k", self.video_bitrate_kbps * 2),
            ]),
        }
        a.extend(["-g".to_string(), gop.to_string()]);
        if self.encoder == VideoEncoder::X264 && !self.enc.x264_opts.trim().is_empty() {
            let opts: Vec<&str> = self.enc.x264_opts.split_whitespace().collect();
            a.extend(["-x264-params".to_string(), opts.join(":")]);
        }
    }

    /// Where the network output finally goes (args after `-c copy`).
    fn network_args(&self) -> Vec<String> {
        match &self.target {
            Target::Whip { url, token } => {
                let mut a = Vec::new();
                if !token.is_empty() {
                    a.extend(["-authorization".to_string(), token.clone()]);
                }
                a.extend(["-f".to_string(), "whip".to_string(), url.clone()]);
                a
            }
            Target::Stream { url } => {
                let fmt = if url.starts_with("srt://") || url.starts_with("udp://") {
                    "mpegts"
                } else {
                    "flv"
                };
                vec!["-f".to_string(), fmt.to_string(), url.clone()]
            }
            _ => Vec::new(),
        }
    }

    fn delayed(&self) -> bool {
        self.delay_secs > 0 && matches!(self.target, Target::Stream { .. } | Target::Whip { .. })
    }

    fn target_args(&self, a: &mut Vec<String>) {
        if self.delayed() {
            // encoded MPEG-TS comes back to us, is held for delay_secs, then relayed
            a.extend(["-f".to_string(), "mpegts".to_string(), "pipe:1".to_string()]);
            return;
        }
        match &self.target {
            Target::File { path, format } => {
                let (fmt, extra): (&str, &[&str]) = match format.as_str() {
                    "mp4" => ("mp4", &["-movflags", "+faststart"]),
                    "hybrid_mp4" | "fragmented_mp4" => (
                        "mp4",
                        &["-movflags", "+frag_keyframe+empty_moov+default_base_moof"],
                    ),
                    "mov" => ("mov", &[]),
                    "avi" => ("avi", &[]),
                    "flv" => ("flv", &[]),
                    "ts" | "mpegts" => ("mpegts", &[]),
                    _ => ("matroska", &[]),
                };
                if self.split_secs > 0 {
                    // OBS names every part with its own start time; the segment
                    // muxer's strftime pattern gives the same "%CCYY-%MM-%DD %hh-%mm-%ss" names.
                    let dir = path.parent().map(|d| d.to_path_buf()).unwrap_or_default();
                    let ext = path
                        .extension()
                        .map(|e| e.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "mkv".into());
                    let pattern = dir.join(format!("%Y-%m-%d %H-%M-%S.{ext}"));
                    let mut fmt_opts = Vec::new();
                    if fmt == "mp4" || fmt == "mov" {
                        fmt_opts.push("-segment_format_options".to_string());
                        fmt_opts.push("movflags=+faststart".to_string());
                    }
                    a.extend([
                        "-f".to_string(),
                        "segment".to_string(),
                        "-segment_time".to_string(),
                        self.split_secs.to_string(),
                        "-segment_format".to_string(),
                        fmt.to_string(),
                        "-reset_timestamps".to_string(),
                        "1".to_string(),
                        "-strftime".to_string(),
                        "1".to_string(),
                    ]);
                    a.extend(fmt_opts);
                    a.push(pattern.display().to_string());
                } else {
                    a.extend(extra.iter().map(|s| s.to_string()));
                    a.extend([
                        "-f".to_string(),
                        fmt.to_string(),
                        path.display().to_string(),
                    ]);
                }
            }
            Target::Segments {
                dir,
                segment_secs,
                wrap,
            } => {
                a.extend(
                    [
                        "-f",
                        "segment",
                        "-segment_time",
                        &segment_secs.to_string(),
                        "-segment_wrap",
                        &wrap.to_string(),
                        "-reset_timestamps",
                        "1",
                        "-segment_format",
                        "mpegts",
                    ]
                    .iter()
                    .map(|s| s.to_string()),
                );
                a.push(dir.join("rb%04d.ts").display().to_string());
            }
            Target::Custom { dest, format } => {
                if !format.is_empty() {
                    a.extend(["-f".to_string(), format.clone()]);
                }
                a.push(dest.clone());
            }
            Target::Whip { url, token } => {
                // ffmpeg 8's WHIP muxer (OBS' outputs/whip-output.cpp equivalent)
                if !token.is_empty() {
                    a.extend(["-authorization".to_string(), token.clone()]);
                }
                a.extend(["-f".to_string(), "whip".to_string(), url.clone()]);
            }
            Target::Stream { url } => {
                let fmt = if url.starts_with("srt://") || url.starts_with("udp://") {
                    "mpegts"
                } else {
                    "flv"
                };
                a.extend(["-f".to_string(), fmt.to_string(), url.clone()]);
            }
        }
    }

    pub fn file_extension(format: &str) -> &'static str {
        match format {
            "mp4" | "hybrid_mp4" | "fragmented_mp4" => "mp4",
            "mov" => "mov",
            "flv" => "flv",
            "ts" | "mpegts" => "ts",
            "avi" => "avi",
            _ => "mkv",
        }
    }
}

/// HEVC prefix SEI with mastering_display_colour_volume (BT.2020 primaries,
/// D65, peak = HDR nominal peak) and content_light_level_info, like OBS writes
/// for HDR (Annex B, with start code).
pub fn hevc_hdr_sei(peak: u32) -> Vec<u8> {
    let mut p = Vec::new();
    // payload 137: mastering display colour volume (24 bytes)
    p.extend([137u8, 24]);
    for v in [8500u16, 39850, 6550, 2300, 35400, 14600, 15635, 16450] {
        p.extend(v.to_be_bytes());
    }
    p.extend((peak.max(1) * 10000).to_be_bytes());
    p.extend(1u32.to_be_bytes()); // 0.0001 nits
    // payload 144: content light level (MaxCLL, MaxFALL)
    p.extend([144u8, 4]);
    let pk = peak.min(65535) as u16;
    p.extend(pk.to_be_bytes());
    p.extend(pk.to_be_bytes());
    p.push(0x80); // rbsp trailing bits
    let mut out = vec![0, 0, 0, 1, 39 << 1, 1];
    let mut zeros = 0;
    for b in p {
        if zeros >= 2 && b <= 3 {
            out.push(3);
            zeros = 0;
        }
        out.push(b);
        zeros = if b == 0 { zeros + 1 } else { 0 };
    }
    out
}

/// Put `sei` before the first slice of an HEVC keyframe (IDR / CRA) packet.
pub fn insert_before_keyframe_vcl(data: &[u8], sei: &[u8]) -> Option<Vec<u8>> {
    let mut i = 0;
    let mut key = false;
    let mut first_vcl: Option<usize> = None;
    while i + 4 < data.len() {
        let sc = if data[i..].starts_with(&[0, 0, 0, 1]) {
            4
        } else if data[i..].starts_with(&[0, 0, 1]) {
            3
        } else {
            i += 1;
            continue;
        };
        let t = (data[i + sc] >> 1) & 0x3f;
        if t < 32 && first_vcl.is_none() {
            first_vcl = Some(i);
        }
        if (16..=21).contains(&t) {
            key = true;
        }
        i += sc + 1;
    }
    let at = first_vcl.filter(|_| key)?;
    let mut out = Vec::with_capacity(data.len() + sei.len());
    out.extend_from_slice(&data[..at]);
    out.extend_from_slice(sei);
    out.extend_from_slice(&data[at..]);
    Some(out)
}

/// OBS-style "key=value key=value" option text → ffmpeg `-key value` arguments.
pub fn option_args(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for kv in text.split_whitespace() {
        if let Some((k, v)) = kv.split_once('=') {
            if !k.is_empty() {
                out.push(format!("-{}", k.trim_start_matches('-')));
                out.push(v.to_string());
            }
        }
    }
    out
}

#[derive(thiserror::Error, Debug)]
pub enum OutputError {
    #[error("ffmpeg を起動できません ({0}): {1}")]
    Spawn(String, std::io::Error),
    #[error("ffmpeg が音声入力に接続しませんでした: {0}")]
    AudioConnect(String),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

/// A running ffmpeg output. Feed it with `write_video` / `write_audio`.
/// Data is handed to ffmpeg by two writer threads through bounded queues, so
/// the video, audio and UI threads never block on a slow or stuck ffmpeg
/// (that blocking used to freeze the app when stopping a recording).
pub struct FfmpegOutput {
    child: Child,
    video_tx: parking_lot::Mutex<Option<SyncSender<Vec<u8>>>>,
    audio_tx: parking_lot::Mutex<Option<SyncSender<Vec<u8>>>>,
    writers: parking_lot::Mutex<Vec<std::thread::JoinHandle<()>>>,
    channels: usize,
    /// mixer tracks sent to ffmpeg, interleaved in this order
    pub tracks: Vec<usize>,
    failed: Arc<AtomicBool>,
    pub dropped_frames: AtomicU64,
    /// Recording pause: nothing is written, timestamps continue seamlessly
    /// (frames/samples are counted, not clocked), like OBS' pause.
    pub paused: std::sync::atomic::AtomicBool,
    pub dropped_audio: AtomicU64,
    /// IVF header (sent before the first encoded frame) and frame counter.
    ivf: parking_lot::Mutex<(Option<Vec<u8>>, u64)>,
    /// H.264 stream: captions are inserted as SEI
    captions: bool,
    /// HEVC HDR: mastering display + content light level SEI for keyframes
    hdr_sei: Option<Vec<u8>>,
    log_lines: Arc<parking_lot::Mutex<Vec<String>>>,
    pub frames_written: AtomicU64,
    pub bytes_written: AtomicU64,
}

impl FfmpegOutput {
    pub fn start(cfg: &OutputConfig) -> Result<Arc<Self>, OutputError> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        let mut cmd = Command::new(&cfg.ffmpeg);
        cmd.args(cfg.args(port))
            .stdin(Stdio::piped())
            .stdout(if cfg.delayed() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| OutputError::Spawn(cfg.ffmpeg.display().to_string(), e))?;
        let log_lines = Arc::new(parking_lot::Mutex::new(Vec::<String>::new()));
        if let Some(stderr) = child.stderr.take() {
            let ll = log_lines.clone();
            std::thread::spawn(move || {
                use std::io::BufRead;
                for line in std::io::BufReader::new(stderr)
                    .lines()
                    .map_while(Result::ok)
                {
                    log::warn!("ffmpeg: {line}");
                    let mut l = ll.lock();
                    l.push(line);
                    if l.len() > 20 {
                        l.remove(0);
                    }
                }
            });
        }
        let stdin = child.stdin.take();
        if cfg.delayed() {
            if let Some(out) = child.stdout.take() {
                start_delay_relay(cfg, out)?;
            }
        }
        // ffmpeg connects to the audio socket as its first input.
        listener.set_nonblocking(true)?;
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let stream = loop {
            match listener.accept() {
                Ok((s, _)) => break s,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    if std::time::Instant::now() > deadline
                        || child.try_wait().ok().flatten().is_some()
                    {
                        let _ = child.kill();
                        std::thread::sleep(Duration::from_millis(200));
                        return Err(OutputError::AudioConnect(log_lines.lock().join(" / ")));
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(e) => return Err(e.into()),
            }
        };
        stream.set_nonblocking(false)?;
        stream.set_nodelay(true)?;
        let failed = Arc::new(AtomicBool::new(false));
        // raw frames are large: keep only 2 queued; encoded packets are small
        let vcap = if cfg.encoded.is_some() { 240 } else { 2 };
        let (vtx, vrx) = sync_channel::<Vec<u8>>(vcap);
        let (atx, arx) = sync_channel::<Vec<u8>>(256);
        let mut writers = Vec::new();
        if let Some(mut stdin) = stdin {
            let f = failed.clone();
            writers.push(std::thread::spawn(move || {
                for buf in vrx {
                    if stdin.write_all(&buf).is_err() {
                        f.store(true, Ordering::Relaxed);
                        break;
                    }
                }
                // dropping stdin = EOF for ffmpeg
            }));
        }
        {
            let f = failed.clone();
            let mut w = BufWriter::with_capacity(64 * 1024, stream);
            writers.push(std::thread::spawn(move || {
                for buf in arx {
                    if w.write_all(&buf).is_err() {
                        f.store(true, Ordering::Relaxed);
                        break;
                    }
                }
                let _ = w.flush();
                if let Ok(s) = w.into_inner() {
                    let _ = s.shutdown(std::net::Shutdown::Both);
                }
            }));
        }
        Ok(Arc::new(Self {
            child,
            video_tx: parking_lot::Mutex::new(Some(vtx)),
            audio_tx: parking_lot::Mutex::new(Some(atx)),
            writers: parking_lot::Mutex::new(writers),
            channels: cfg.channels,
            tracks: cfg.tracks().iter().map(|t| t.0).collect(),
            failed,
            dropped_frames: AtomicU64::new(0),
            paused: std::sync::atomic::AtomicBool::new(false),
            dropped_audio: AtomicU64::new(0),
            captions: matches!(cfg.target, Target::Stream { .. })
                && cfg.encoded.as_deref() == Some("H264"),
            hdr_sei: (cfg.enc.hdr && cfg.encoded.as_deref() == Some("HEVC"))
                .then(|| hevc_hdr_sei(cfg.enc.hdr_peak)),
            ivf: parking_lot::Mutex::new((
                cfg.encoded.as_ref().map(|fourcc| ivf_header(fourcc, cfg)),
                0,
            )),
            log_lines: log_lines.clone(),
            frames_written: AtomicU64::new(0),
            bytes_written: AtomicU64::new(0),
        }))
    }

    /// Mark the output as failed with a message (e.g. NVENC errors).
    pub fn fail(&self, msg: &str) {
        log::error!("output failed: {msg}");
        self.log_lines.lock().push(msg.to_string());
        self.failed.store(true, Ordering::Relaxed);
    }

    /// Last lines ffmpeg printed (its error message when it failed).
    pub fn error_text(&self) -> String {
        let l = self.log_lines.lock();
        let tail: Vec<&String> = l.iter().rev().take(3).collect();
        tail.into_iter()
            .rev()
            .cloned()
            .collect::<Vec<_>>()
            .join(" / ")
    }

    pub fn failed(&self) -> bool {
        self.failed.load(Ordering::Relaxed)
    }

    /// Queue one raw NV12 frame (planes tightly packed). Never blocks: if
    /// ffmpeg falls behind the frame is dropped (counted in `dropped_frames`).
    pub fn write_video(&self, planes: &[Vec<u8>]) {
        if self.paused.load(Ordering::Relaxed) {
            return;
        }
        let Some(tx) = self.video_tx.lock().clone() else {
            return;
        };
        let mut buf = Vec::with_capacity(planes.iter().map(|p| p.len()).sum());
        for p in planes {
            buf.extend_from_slice(p);
        }
        let n = buf.len() as u64;
        match tx.try_send(buf) {
            Ok(()) => {
                self.bytes_written.fetch_add(n, Ordering::Relaxed);
                self.frames_written.fetch_add(1, Ordering::Relaxed);
            }
            Err(TrySendError::Full(_)) => {
                self.dropped_frames.fetch_add(1, Ordering::Relaxed);
            }
            Err(TrySendError::Disconnected(_)) => self.failed.store(true, Ordering::Relaxed),
        }
    }

    /// Queue one encoded access unit (NVENC texture path). Packets cannot be
    /// dropped without corrupting the stream, so a full queue fails the output.
    pub fn write_encoded(&self, data: &[u8]) {
        let pts = self.ivf.lock().1;
        self.write_encoded_pts(data, pts);
    }

    /// An encoded access unit with its presentation time (in frames). With
    /// B-frames units arrive in decode order; ffmpeg derives the DTS.
    pub fn write_encoded_pts(&self, data: &[u8], pts: u64) {
        if self.paused.load(Ordering::Relaxed) {
            return;
        }
        let Some(tx) = self.video_tx.lock().clone() else {
            return;
        };
        // captions (CEA-608 in SEI) go into H.264 streams, like OBS
        let with_cc = self
            .captions
            .then(|| crate::captions::insert_sei(data))
            .flatten();
        let data: &[u8] = with_cc.as_deref().unwrap_or(data);
        let with_hdr = self
            .hdr_sei
            .as_ref()
            .and_then(|sei| insert_before_keyframe_vcl(data, sei));
        let data: &[u8] = with_hdr.as_deref().unwrap_or(data);
        let mut buf = Vec::with_capacity(data.len() + 44);
        {
            let mut ivf = self.ivf.lock();
            if let Some(h) = ivf.0.take() {
                buf.extend_from_slice(&h);
            }
            buf.extend_from_slice(&(data.len() as u32).to_le_bytes());
            buf.extend_from_slice(&pts.to_le_bytes());
            ivf.1 = ivf.1.max(pts + 1);
        }
        buf.extend_from_slice(data);
        match tx.try_send(buf) {
            Ok(()) => {
                self.bytes_written
                    .fetch_add(data.len() as u64, Ordering::Relaxed);
                self.frames_written.fetch_add(1, Ordering::Relaxed);
            }
            Err(TrySendError::Full(_)) => {
                self.fail("ffmpeg の書き込みが追いつきません（ディスクが遅い/回線が細い可能性）")
            }
            Err(TrySendError::Disconnected(_)) => self.failed.store(true, Ordering::Relaxed),
        }
    }

    /// Queue one mixer tick (planar f32, `channels * AUDIO_OUTPUT_FRAMES`) of track 1.
    pub fn write_audio(&self, planar: &[f32]) {
        let mut t: [Option<&[f32]>; 6] = Default::default();
        for &i in &self.tracks {
            t[i] = Some(planar);
        }
        self.write_tracks(&t);
    }

    /// Queue one mixer tick of every track this output uses (missing = silence).
    pub fn write_tracks(&self, tracks: &[Option<&[f32]>]) {
        if self.paused.load(Ordering::Relaxed) {
            return;
        }
        let Some(tx) = self.audio_tx.lock().clone() else {
            return;
        };
        let mut buf =
            Vec::with_capacity(self.tracks.len() * self.channels * AUDIO_OUTPUT_FRAMES * 4);
        for i in 0..AUDIO_OUTPUT_FRAMES {
            for &t in &self.tracks {
                let planar = tracks.get(t).copied().flatten();
                for ch in 0..self.channels {
                    let v = planar
                        .and_then(|p| p.get(ch * AUDIO_OUTPUT_FRAMES + i))
                        .copied()
                        .unwrap_or(0.0);
                    buf.extend_from_slice(&v.to_le_bytes());
                }
            }
        }
        match tx.try_send(buf) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => {
                let n = self.dropped_audio.fetch_add(1, Ordering::Relaxed) + 1;
                if n == 1 || n % 100 == 0 {
                    log::warn!("audio to ffmpeg: queue full, {n} ticks dropped (ffmpeg is not reading audio)");
                }
            }
            Err(TrySendError::Disconnected(_)) => {
                log::warn!("audio to ffmpeg: writer stopped");
                self.failed.store(true, Ordering::Relaxed);
            }
        }
    }

    /// Close inputs and wait for ffmpeg to finalize the file (up to 15 s).
    /// Call from a background thread.
    pub fn stop(mut self: Arc<Self>) {
        self.video_tx.lock().take();
        self.audio_tx.lock().take();
        let writers: Vec<_> = std::mem::take(&mut *self.writers.lock());
        for w in writers {
            let _ = w.join();
        }
        // wait for other Arc holders (callbacks) to drop
        for _ in 0..500 {
            if let Some(me) = Arc::get_mut(&mut self) {
                let deadline = std::time::Instant::now() + Duration::from_secs(15);
                loop {
                    match me.child.try_wait() {
                        Ok(Some(_)) => return,
                        Ok(None) if std::time::Instant::now() < deadline => {
                            std::thread::sleep(Duration::from_millis(50))
                        }
                        _ => {
                            let _ = me.child.kill();
                            return;
                        }
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        log::warn!("ffmpeg output still referenced; not waiting for it");
    }
}

/// Stream delay (port of libobs' obs-output-delay.c idea): the encoded
/// MPEG-TS is held for `delay_secs` and then fed to a second ffmpeg that only
/// copies it to the server. MEMORY: only compressed data is buffered.
fn start_delay_relay(
    cfg: &OutputConfig,
    mut out: std::process::ChildStdout,
) -> Result<(), OutputError> {
    use std::collections::VecDeque;
    use std::io::Read;
    let mut cmd = Command::new(&cfg.ffmpeg);
    cmd.args([
        "-hide_banner",
        "-loglevel",
        "error",
        "-f",
        "mpegts",
        "-i",
        "pipe:0",
        "-c",
        "copy",
    ])
    .args(cfg.network_args())
    .stdin(Stdio::piped())
    .stdout(Stdio::null())
    .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut relay = cmd
        .spawn()
        .map_err(|e| OutputError::Spawn(cfg.ffmpeg.display().to_string(), e))?;
    if let Some(stderr) = relay.stderr.take() {
        std::thread::spawn(move || {
            use std::io::BufRead;
            for line in std::io::BufReader::new(stderr)
                .lines()
                .map_while(Result::ok)
            {
                log::warn!("ffmpeg (delay relay): {line}");
            }
        });
    }
    let mut stdin = relay.stdin.take();
    let delay = Duration::from_secs(cfg.delay_secs as u64);
    let queue = Arc::new((
        parking_lot::Mutex::new((VecDeque::<(std::time::Instant, Vec<u8>)>::new(), false)),
        parking_lot::Condvar::new(),
    ));
    let q2 = queue.clone();
    std::thread::Builder::new()
        .name("stream delay: read".into())
        .spawn(move || {
            let mut buf = vec![0u8; 188 * 64];
            loop {
                match out.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let (m, cv) = &*q2;
                        m.lock()
                            .0
                            .push_back((std::time::Instant::now(), buf[..n].to_vec()));
                        cv.notify_one();
                    }
                }
            }
            let (m, cv) = &*q2;
            m.lock().1 = true;
            cv.notify_one();
        })
        .map_err(OutputError::Io)?;
    std::thread::Builder::new()
        .name("stream delay: send".into())
        .spawn(move || {
            let (m, cv) = &*queue;
            loop {
                let mut g = m.lock();
                let Some((t, _)) = g.0.front() else {
                    if g.1 {
                        break; // input ended and everything was sent
                    }
                    cv.wait(&mut g);
                    continue;
                };
                let due = *t + delay;
                let now = std::time::Instant::now();
                if due > now {
                    cv.wait_for(&mut g, due - now);
                    continue;
                }
                let (_, data) = g.0.pop_front().unwrap();
                drop(g);
                if let Some(w) = stdin.as_mut() {
                    if w.write_all(&data).is_err() {
                        break;
                    }
                }
            }
            drop(stdin.take());
            let _ = relay.wait();
        })
        .map_err(OutputError::Io)?;
    Ok(())
}

/// IVF file header; time base = 1/fps so a frame's pts is its index.
fn ivf_header(fourcc: &str, cfg: &OutputConfig) -> Vec<u8> {
    let mut h = Vec::with_capacity(32);
    h.extend_from_slice(b"DKIF");
    h.extend_from_slice(&0u16.to_le_bytes());
    h.extend_from_slice(&32u16.to_le_bytes());
    let mut cc = [b' '; 4];
    for (d, s) in cc.iter_mut().zip(fourcc.bytes()) {
        *d = s;
    }
    h.extend_from_slice(&cc);
    h.extend_from_slice(&(cfg.width as u16).to_le_bytes());
    h.extend_from_slice(&(cfg.height as u16).to_le_bytes());
    h.extend_from_slice(&cfg.fps_num.to_le_bytes()); // rate
    h.extend_from_slice(&cfg.fps_den.max(1).to_le_bytes()); // scale
    h.extend_from_slice(&0u32.to_le_bytes()); // frame count (unknown)
    h.extend_from_slice(&0u32.to_le_bytes());
    h
}

/// Replay buffer save: concatenate the newest segments covering `seconds`
/// into `out` (stream copy, no re-encode). Blocks until ffmpeg finishes.
pub fn save_replay(
    ffmpeg: &std::path::Path,
    dir: &std::path::Path,
    segment_secs: u32,
    seconds: u32,
    out: &std::path::Path,
) -> Result<(), String> {
    let mut segs: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(dir)
        .map_err(|e| e.to_string())?
        .filter_map(|e| e.ok())
        .filter(|e| e.path().extension().map(|x| x == "ts").unwrap_or(false))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    if segs.is_empty() {
        return Err("リプレイバッファにまだデータがありません".into());
    }
    segs.sort();
    let n = (seconds.div_ceil(segment_secs.max(1)) + 1) as usize;
    let take = &segs[segs.len().saturating_sub(n)..];
    let list = dir.join("concat.txt");
    let body: String = take
        .iter()
        .map(|(_, p)| {
            format!(
                "file '{}'\n",
                p.display()
                    .to_string()
                    .replace('\\', "/")
                    .replace('\'', "'\\''")
            )
        })
        .collect();
    std::fs::write(&list, body).map_err(|e| e.to_string())?;
    let mut cmd = Command::new(ffmpeg);
    cmd.args([
        "-hide_banner",
        "-loglevel",
        "error",
        "-y",
        "-f",
        "concat",
        "-safe",
        "0",
        "-i",
    ])
    .arg(&list)
    .args(["-map", "0", "-c", "copy"])
    .arg(out)
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let o = cmd.output().map_err(|e| e.to_string())?;
    if !o.status.success() {
        return Err(String::from_utf8_lossy(&o.stderr).trim().to_string());
    }
    Ok(())
}

/// The ffmpeg.exe built into obs-rust.exe, extracted once to
/// %LOCALAPPDATA%\OBS_Rust\ffmpeg-<hash>.exe (reused by later runs).
#[cfg(embedded_ffmpeg)]
fn embedded_ffmpeg() -> Option<PathBuf> {
    static P: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    P.get_or_init(|| {
        static DATA: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/ffmpeg.exe.zst"));
        let len: u64 = env!("OBSR_FFMPEG_LEN").parse().unwrap_or(0);
        let base = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join("OBS_Rust");
        let path = base.join(concat!("ffmpeg-", env!("OBSR_FFMPEG_HASH"), ".exe"));
        if std::fs::metadata(&path)
            .map(|m| m.len() == len)
            .unwrap_or(false)
        {
            return Some(path);
        }
        let _ = std::fs::create_dir_all(&base);
        // remove copies from older builds
        if let Ok(rd) = std::fs::read_dir(&base) {
            for e in rd.flatten() {
                let n = e.file_name().to_string_lossy().into_owned();
                if n.starts_with("ffmpeg-") && n.ends_with(".exe") && e.path() != path {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }
        let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
        let r = (|| -> std::io::Result<()> {
            let mut src = DATA;
            let mut dec = ruzstd::decoding::StreamingDecoder::new(&mut src)
                .map_err(|e| std::io::Error::other(e.to_string()))?;
            let mut f = std::io::BufWriter::new(std::fs::File::create(&tmp)?);
            std::io::copy(&mut dec, &mut f)?;
            use std::io::Write;
            f.flush()?;
            drop(f);
            std::fs::rename(&tmp, &path).or_else(|e| {
                // another instance won the race
                if path.exists() {
                    let _ = std::fs::remove_file(&tmp);
                    Ok(())
                } else {
                    Err(e)
                }
            })
        })();
        match r {
            Ok(()) => {
                log::info!("ffmpeg: extracted built-in copy to {}", path.display());
                Some(path)
            }
            Err(e) => {
                log::warn!("ffmpeg: cannot extract the built-in copy: {e}");
                let _ = std::fs::remove_file(&tmp);
                None
            }
        }
    })
    .clone()
}

/// Find ffmpeg: built into the program, next to the executable, then PATH.
pub fn find_ffmpeg() -> PathBuf {
    #[cfg(embedded_ffmpeg)]
    if let Some(p) = embedded_ffmpeg() {
        return p;
    }
    let exe = if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    };
    if let Ok(me) = std::env::current_exe() {
        if let Some(dir) = me.parent() {
            let p = dir.join(exe);
            if p.exists() {
                return p;
            }
        }
    }
    PathBuf::from(exe)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nvenc_args() {
        let cfg = OutputConfig {
            ffmpeg: "ffmpeg".into(),
            target: Target::Stream {
                url: "rtmp://live.twitch.tv/app/KEY".into(),
            },
            width: 1920,
            height: 1080,
            fps_num: 60,
            fps_den: 1,
            sample_rate: 48000,
            channels: 2,
            encoder: VideoEncoder::NvencH264,
            video_bitrate_kbps: 6000,
            audio_bitrate_kbps: 160,
            encoded: None,
            delay_secs: 0,
            split_secs: 0,
            color: Default::default(),
            enc: Default::default(),
        };
        let a = cfg.args(5000).join(" ");
        assert!(a.contains("-c:v h264_nvenc"));
        assert!(a.contains("-g 120"));
        assert!(a.ends_with("-f flv rtmp://live.twitch.tv/app/KEY"));
        assert_eq!(
            VideoEncoder::from_obs_id("obs_nvenc_hevc_tex"),
            VideoEncoder::NvencHevc
        );
    }

    /// Pre-encoded H.264 elementary stream (as NVENC produces) muxed with copy.
    #[test]
    fn muxes_encoded_h264() {
        if Command::new("ffmpeg").arg("-version").output().is_err() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("obsr-enc-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let es = dir.join("in.h264");
        let ok = Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "testsrc=size=320x240:rate=30",
                "-frames:v",
                "60",
                "-c:v",
                "libx264",
                "-bf",
                "0",
                "-g",
                "60",
                "-x264-params",
                "aud=1",
                "-f",
                "h264",
            ])
            .arg(&es)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !ok {
            return; // ffmpeg without libx264
        }
        let bytes = std::fs::read(&es).unwrap();
        let path = dir.join("out.mkv");
        let cfg = OutputConfig {
            ffmpeg: "ffmpeg".into(),
            target: Target::File {
                path: path.clone(),
                format: "mkv".into(),
            },
            width: 320,
            height: 240,
            fps_num: 30,
            fps_den: 1,
            sample_rate: 48000,
            channels: 2,
            encoder: VideoEncoder::NvencH264,
            video_bitrate_kbps: 1000,
            audio_bitrate_kbps: 128,
            encoded: Some("H264".into()),
            delay_secs: 0,
            split_secs: 0,
            color: Default::default(),
            enc: Default::default(),
        };
        let out = FfmpegOutput::start(&cfg).unwrap();
        let o2 = out.clone();
        let a = std::thread::spawn(move || {
            for _ in 0..94 {
                o2.write_audio(&vec![0.0f32; 2 * AUDIO_OUTPUT_FRAMES]);
            }
        });
        // one access unit per write, split at the AUD NAL like NVENC delivers them
        let mut starts: Vec<usize> = bytes
            .windows(5)
            .enumerate()
            .filter(|(_, w)| w == &[0, 0, 0, 1, 9])
            .map(|(i, _)| i)
            .collect();
        starts.push(bytes.len());
        assert_eq!(starts.len() - 1, 60);
        for w in starts.windows(2) {
            out.write_encoded(&bytes[w[0]..w[1]]);
        }
        a.join().unwrap();
        assert!(!out.failed(), "{}", out.error_text());
        out.stop();
        let probe = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-show_entries",
                "format=duration:stream=codec_name",
                "-of",
                "csv=p=0",
            ])
            .arg(&path)
            .output()
            .unwrap();
        let txt = String::from_utf8_lossy(&probe.stdout).to_string();
        assert!(txt.contains("h264") && txt.contains("aac"), "{txt}");
        // real timestamps: duration matches 60 frames @ 30 fps
        let dur: f64 = txt
            .lines()
            .last()
            .unwrap_or("0")
            .trim()
            .parse()
            .unwrap_or(0.0);
        assert!((dur - 2.0).abs() < 0.2, "{txt}");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Stream delay: nothing reaches the "server" (a local file here) before
    /// the delay, everything does after it.
    #[test]
    fn stream_delay_relays_after_delay() {
        if Command::new("ffmpeg").arg("-version").output().is_err() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("obsr-delay-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let dest = dir.join("server.flv");
        let cfg = OutputConfig {
            ffmpeg: "ffmpeg".into(),
            target: Target::Stream {
                url: dest.display().to_string(),
            },
            width: 160,
            height: 120,
            fps_num: 30,
            fps_den: 1,
            sample_rate: 48000,
            channels: 2,
            encoder: VideoEncoder::X264,
            video_bitrate_kbps: 300,
            audio_bitrate_kbps: 96,
            encoded: None,
            delay_secs: 3,
            split_secs: 0,
            color: Default::default(),
            enc: Default::default(),
        };
        assert!(cfg.args(1).join(" ").ends_with("-f mpegts pipe:1"));
        let out = FfmpegOutput::start(&cfg).unwrap();
        let y = vec![100u8; 160 * 120];
        let uv = vec![128u8; 160 * 60];
        let tone = vec![0.0f32; 2 * AUDIO_OUTPUT_FRAMES];
        let o2 = out.clone();
        let a = std::thread::spawn(move || {
            for _ in 0..(47 * 2) {
                o2.write_audio(&tone);
            }
        });
        for _ in 0..60 {
            out.write_video(&[y.clone(), uv.clone()]);
            std::thread::sleep(Duration::from_millis(30));
        }
        a.join().unwrap();
        let size = |p: &std::path::Path| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
        // ~1.8 s in: still inside the 3 s delay
        assert!(size(&dest) < 2000, "sent too early: {}", size(&dest));
        out.stop();
        let t0 = std::time::Instant::now();
        while size(&dest) < 5000 && t0.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(200));
        }
        std::thread::sleep(Duration::from_millis(1500));
        assert!(size(&dest) > 5000, "relayed: {}", size(&dest));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn replay_buffer_segments_and_save() {
        if Command::new("ffmpeg").arg("-version").output().is_err() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("obsr-rb-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = OutputConfig {
            ffmpeg: "ffmpeg".into(),
            target: Target::Segments {
                dir: dir.clone(),
                segment_secs: 1,
                wrap: 5,
            },
            width: 160,
            height: 120,
            fps_num: 30,
            fps_den: 1,
            sample_rate: 48000,
            channels: 2,
            encoder: VideoEncoder::X264,
            video_bitrate_kbps: 300,
            audio_bitrate_kbps: 96,
            encoded: None,
            delay_secs: 0,
            split_secs: 0,
            color: Default::default(),
            enc: Default::default(),
        };
        let out = FfmpegOutput::start(&cfg).unwrap();
        let y = vec![100u8; 160 * 120];
        let uv = vec![128u8; 160 * 60];
        let tone = vec![0.0f32; 2 * AUDIO_OUTPUT_FRAMES];
        let o2 = out.clone();
        let a = std::thread::spawn(move || {
            for _ in 0..(47 * 4) {
                o2.write_audio(&tone);
            }
        });
        // real-time pacing: raw frames are dropped (not queued) when ffmpeg is behind
        for _ in 0..(30 * 4) {
            out.write_video(&[y.clone(), uv.clone()]);
            std::thread::sleep(Duration::from_millis(30));
        }
        a.join().unwrap();
        out.stop();
        let n = std::fs::read_dir(&dir)
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .path()
                    .extension()
                    .map(|x| x == "ts")
                    .unwrap_or(false)
            })
            .count();
        assert!(n >= 2, "segments: {n}");
        let saved = dir.join("replay.mkv");
        save_replay(std::path::Path::new("ffmpeg"), &dir, 1, 2, &saved).unwrap();
        let probe = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-show_entries",
                "format=duration",
                "-of",
                "csv=p=0",
            ])
            .arg(&saved)
            .output()
            .unwrap();
        let dur: f64 = String::from_utf8_lossy(&probe.stdout)
            .trim()
            .parse()
            .unwrap_or(0.0);
        assert!(dur > 1.5 && dur < 4.5, "duration {dur}");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// End-to-end with the real ffmpeg binary (x264), skipped if ffmpeg is missing.
    #[test]
    fn records_a_file() {
        if Command::new("ffmpeg").arg("-version").output().is_err() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("obsr-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("out.mkv");
        let cfg = OutputConfig {
            ffmpeg: "ffmpeg".into(),
            target: Target::File {
                path: path.clone(),
                format: "mkv".into(),
            },
            width: 320,
            height: 240,
            fps_num: 30,
            fps_den: 1,
            sample_rate: 48000,
            channels: 2,
            encoder: VideoEncoder::X264,
            video_bitrate_kbps: 500,
            audio_bitrate_kbps: 128,
            encoded: None,
            delay_secs: 0,
            split_secs: 0,
            color: Default::default(),
            enc: Default::default(),
        };
        let out = FfmpegOutput::start(&cfg).unwrap();
        let y = vec![128u8; 320 * 240];
        let uv = vec![128u8; 320 * 120];
        let tone: Vec<f32> = (0..2 * AUDIO_OUTPUT_FRAMES)
            .map(|i| ((i as f32) * 0.05).sin() * 0.2)
            .collect();
        // 1 s: 30 video frames, 47 audio ticks, from separate threads like the engine
        let o2 = out.clone();
        let a = std::thread::spawn(move || {
            for _ in 0..47 {
                o2.write_audio(&tone);
            }
        });
        for _ in 0..30 {
            out.write_video(&[y.clone(), uv.clone()]);
            std::thread::sleep(Duration::from_millis(20));
        }
        a.join().unwrap();
        assert!(!out.failed());
        out.stop();
        let probe = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-show_entries",
                "stream=codec_type",
                "-of",
                "csv=p=0",
            ])
            .arg(&path)
            .output()
            .unwrap();
        let s = String::from_utf8_lossy(&probe.stdout);
        assert!(s.contains("video") && s.contains("audio"), "{s}");
        let _ = std::fs::remove_dir_all(dir);
    }
}
