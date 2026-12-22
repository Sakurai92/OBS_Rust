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
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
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
            "amd" | "h264_texture_amf" => Self::AmfH264,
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
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::NvencH264 => "NVIDIA NVENC H.264",
            Self::NvencHevc => "NVIDIA NVENC HEVC",
            Self::NvencAv1 => "NVIDIA NVENC AV1",
            Self::QsvH264 => "Intel QSV H.264",
            Self::AmfH264 => "AMD AMF H.264",
            Self::X264 => "x264 (ソフトウェア)",
        }
    }
    pub fn ffmpeg_codec(self) -> &'static str {
        match self {
            Self::NvencH264 => "h264_nvenc",
            Self::NvencHevc => "hevc_nvenc",
            Self::NvencAv1 => "av1_nvenc",
            Self::QsvH264 => "h264_qsv",
            Self::AmfH264 => "h264_amf",
            Self::X264 => "libx264",
        }
    }

    /// Encode one tiny frame to see whether the encoder works on this machine
    /// (the wizard's hardware check).
    pub fn probe(self, ffmpeg: &std::path::Path) -> bool {
        let mut cmd = std::process::Command::new(ffmpeg);
        cmd.args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=black:s=256x256:r=30",
            "-frames:v",
            "1",
            "-c:v",
            self.ffmpeg_codec(),
            "-f",
            "null",
            "-",
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        cmd.status().map(|s| s.success()).unwrap_or(false)
    }

    pub const ALL: [VideoEncoder; 6] = [
        Self::NvencH264,
        Self::NvencHevc,
        Self::NvencAv1,
        Self::QsvH264,
        Self::AmfH264,
        Self::X264,
    ];
}

/// DelayPreserve: (retry delay s, max retries) while the stream delay keeps
/// its buffer across RTMP reconnects; None = OBS' default restart.
pub static DELAY_PRESERVE: parking_lot::Mutex<Option<(u32, u32)>> = parking_lot::Mutex::new(None);

#[derive(Clone, Debug)]
pub enum Target {
    /// Recording file. `format` uses OBS' RecFormat2 names: mkv, mp4, hybrid_mp4, mov, flv, ts, fragmented_mp4.
    File { path: PathBuf, format: String },
    /// rtmp://, rtmps:// or srt:// URL (key already appended for RTMP).
    Stream { url: String },
    /// Replay buffer: encoded packets kept in memory for `seconds` /
    /// `max_mb` (RecRBTime / RecRBSize), saved on request (replay_buffer).
    Replay { seconds: u32, max_mb: u32 },
    /// Stream with delay (port of obs-output-delay.c): encoded MPEG-TS is
    /// held for `delay_sec` before a relay ffmpeg sends it to `url`.
    DelayedStream { url: String, delay_sec: u32 },
    /// WebRTC-HTTP ingestion (port of obs-webrtc's whip-output.c) through
    /// ffmpeg's `whip` muxer (ffmpeg 8+). Audio is Opus, no B-frames.
    Whip { url: String, token: String },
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
    /// Raw frame format and color description (obs_video_info).
    pub color: obsr_core::color::VideoColor,
    /// Constant quality instead of CBR (simple mode recording quality):
    /// CRF / CQP value, 0 = lossless.
    pub quality: Option<u32>,
    /// Advanced output encoder settings (keyint / preset / profile / bf /
    /// VBR); bitrate and constant quality are already in the fields above.
    pub tuning: Option<obsr_core::profile::EncoderTuning>,
    /// mixer tracks to encode (index, kbps); empty = track 1 at
    /// `audio_bitrate_kbps` (advanced output: TrackIndex / RecTracks)
    pub audio_tracks: Vec<(usize, u32)>,
    /// advanced recording "Custom Output (FFmpeg)": encoders and muxer are
    /// taken from these settings; the output goes to `Target::File` path
    pub custom: Option<obsr_core::profile::FfOutput>,
    /// advanced output "Rescale Output" (encoder-side scaling)
    pub rescale: Option<(u32, u32)>,
    /// Enhanced Broadcasting: video tracks (track 0 first), encoded from
    /// the output frames and sent as Enhanced RTMP multitrack.
    pub multitrack: Vec<MultitrackVideo>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MultitrackVideo {
    pub width: u32,
    pub height: u32,
    pub kbps: u32,
    pub keyint_sec: u32,
    /// obs_encoder_set_frame_rate_divisor
    pub fps_div: u32,
}

impl OutputConfig {
    /// Keyframe interval in seconds (encoder keyint_sec, 0 = 2 s).
    pub fn keyint_sec(&self) -> u32 {
        self.tuning.as_ref().map(|t| t.keyint_sec).filter(|&k| k > 0).unwrap_or(2)
    }

    /// Encoder / format checks done by OBS before starting an output
    /// (obs-x264 and the H.264 NVENC/QSV/AMF encoders reject 10-bit and
    /// Rec. 2100 video).
    pub fn validate(&self) -> Result<(), String> {
        let h264 = matches!(
            self.encoder,
            VideoEncoder::NvencH264
                | VideoEncoder::QsvH264
                | VideoEncoder::AmfH264
                | VideoEncoder::X264
        );
        if h264 && (self.color.format.bits() > 8 || self.color.hdr()) {
            return Err(
                "選択されたエンコーダーは 10 bit / HDR に対応していません。HEVC か AV1 のエンコーダーを使用してください。"
                    .into(),
            );
        }
        Ok(())
    }

    /// Mixer tracks this output encodes, with their bitrates.
    pub fn tracks(&self) -> Vec<(usize, u32)> {
        if self.audio_tracks.is_empty() {
            vec![(0, self.audio_bitrate_kbps)]
        } else {
            self.audio_tracks.clone()
        }
    }

    /// ffmpeg arguments with one audio socket per track (inputs 0..n are
    /// audio, input n is the raw video).
    pub fn args_multi(&self, ports: &[u16]) -> Vec<String> {
        let mut a = self.args(ports[0]);
        let tracks = self.tracks();
        if ports.len() < 2 {
            return a;
        }
        let first = format!("tcp://127.0.0.1:{}", ports[0]);
        let Some(i) = a.iter().position(|x| *x == first) else { return a };
        // the audio input block: from "-probesize" (10 args before -i) to the url
        let block: Vec<String> = a[i - 11..=i].to_vec();
        let mut ins = Vec::new();
        for p in &ports[1..] {
            let mut b = block.clone();
            *b.last_mut().unwrap() = format!("tcp://127.0.0.1:{p}");
            ins.extend(b);
        }
        a.splice(i + 1..i + 1, ins);
        // the generic audio bitrate would override the per-track ones
        if let Some(b) = a.iter().position(|x| x == "-b:a") {
            a.drain(b..b + 2);
        }
        // maps and per-track bitrates right after the video input (options
        // after the output url would be ignored)
        if let Some(v) = a.iter().position(|x| x == "pipe:0") {
            let n = ports.len();
            let mut m = vec!["-map".to_string(), format!("{n}:v")];
            for k in 0..n {
                m.extend(["-map".to_string(), format!("{k}:a")]);
            }
            for (k, (_, kbps)) in tracks.iter().enumerate() {
                m.extend([format!("-b:a:{k}"), format!("{kbps}k")]);
            }
            a.splice(v + 1..v + 1, m);
        }
        a
    }

    pub fn args(&self, audio_port: u16) -> Vec<String> {
        let mut a = self.args_std(audio_port);
        if let (Some(f), Some(v)) = (&self.custom, a.iter().position(|x| x == "pipe:0")) {
            a.truncate(v + 1);
            a.extend(custom_ff_args(f, &self.target));
        }
        if let (Some((w, h)), Some(v)) = (self.rescale, a.iter().position(|x| x == "pipe:0")) {
            a.splice(v + 1..v + 1, ["-vf".to_string(), format!("scale={w}:{h}:flags=bicubic")]);
        }
        a
    }

    fn args_std(&self, audio_port: u16) -> Vec<String> {
        let fps = format!("{}/{}", self.fps_num, self.fps_den);
        let gop = (self.keyint_sec() * self.fps_num / self.fps_den.max(1)).max(1).to_string();
        let vb = format!("{}k", self.video_bitrate_kbps);
        let mut a: Vec<String> = vec![
            "-hide_banner",
            "-loglevel",
            "warning",
            "-y",
            "-stats_period",
            "1",
            "-progress",
            "pipe:2",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        a.extend(
            [
                // audio first: ffmpeg probes inputs in order, and the audio
                // socket must be connected before video is fed through stdin.
                "-probesize",
                "32",
                "-analyzeduration",
                "0",
                "-f",
                "f32le",
                "-ar",
                &self.sample_rate.to_string(),
                "-ac",
                &self.channels.to_string(),
                "-i",
                &format!("tcp://127.0.0.1:{audio_port}"),
                "-probesize",
                "32",
                "-analyzeduration",
                "0",
                "-f",
                "rawvideo",
                "-pix_fmt",
                self.color.format.ffmpeg_pix_fmt(),
                "-color_range",
                if self.color.full_range { "pc" } else { "tv" },
                "-color_primaries",
                self.color.space.ffmpeg_tags().0,
                "-color_trc",
                self.color.space.ffmpeg_tags().1,
                "-colorspace",
                self.color.space.ffmpeg_tags().2,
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
        let enc: Vec<&str> = match self.encoder {
            VideoEncoder::NvencH264 => vec![
                "-c:v",
                "h264_nvenc",
                "-preset",
                "p5",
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
                "p5",
                "-tune",
                "hq",
                "-rc",
                "cbr",
            ],
            VideoEncoder::NvencAv1 => vec![
                "-c:v",
                "av1_nvenc",
                "-preset",
                "p5",
                "-tune",
                "hq",
                "-rc",
                "cbr",
            ],
            VideoEncoder::QsvH264 => vec!["-c:v", "h264_qsv", "-preset", "medium"],
            VideoEncoder::AmfH264 => vec!["-c:v", "h264_amf", "-quality", "balanced", "-rc", "cbr"],
            VideoEncoder::X264 => vec!["-c:v", "libx264", "-preset", "veryfast"],
        };
        a.extend(enc.iter().map(|s| s.to_string()));
        if let Some(t) = &self.tuning {
            let set = |a: &mut Vec<String>, k: &str, v: &str| {
                if let Some(i) = a.iter().position(|x| x == k) {
                    a[i + 1] = v.to_string();
                } else {
                    a.extend([k.to_string(), v.to_string()]);
                }
            };
            if !t.preset.is_empty() {
                let key = if self.encoder == VideoEncoder::AmfH264 { "-quality" } else { "-preset" };
                set(&mut a, key, &t.preset);
            }
            if !t.profile.is_empty() {
                set(&mut a, "-profile:v", &t.profile);
            }
            if t.bframes >= 0 {
                set(&mut a, "-bf", &t.bframes.to_string());
            }
            if self.encoder == VideoEncoder::X264 && !t.opts.trim().is_empty() {
                let p: Vec<&str> = t.opts.split_whitespace().filter(|x| x.contains('=')).collect();
                if !p.is_empty() {
                    set(&mut a, "-x264-params", &p.join(":"));
                }
            }
            if t.rate_control == "VBR" && a.iter().any(|x| x == "-rc") {
                set(&mut a, "-rc", "vbr");
            }
        }
        {
            use obsr_core::video_io::VideoFormat as F;
            let f = self.color.format;
            // encoder input format: 4:4:4 stays 4:4:4, RGB goes to 4:2:0
            let pix = match (self.encoder, f) {
                (_, F::Bgra) => Some("yuv420p"),
                (VideoEncoder::X264, F::Nv12 | F::I420) => Some("yuv420p"),
                (VideoEncoder::X264, F::I444) => Some("yuv444p"),
                (VideoEncoder::NvencHevc | VideoEncoder::NvencAv1, F::I010) => Some("p010le"),
                _ => None,
            };
            if let Some(px) = pix {
                a.extend(["-pix_fmt".to_string(), px.to_string()]);
            }
            if f.bits() > 8 && self.encoder == VideoEncoder::NvencHevc {
                a.extend(["-profile:v".to_string(), "main10".to_string()]);
            }
            let (pri, trc, spc) = self.color.space.ffmpeg_tags();
            a.extend(
                [
                    "-color_range",
                    if self.color.full_range { "pc" } else { "tv" },
                    "-color_primaries",
                    pri,
                    "-color_trc",
                    trc,
                    "-colorspace",
                    spc,
                ]
                .iter()
                .map(|s| s.to_string()),
            );
        }
        if let Some(q) = self.quality {
            // obs-ffmpeg / obs-x264 constant quality (CRF / CQP); drop CBR
            if let Some(i) = a.iter().position(|v| v == "-rc") {
                a.drain(i..i + 2);
            }
            let q = q.to_string();
            let rc: Vec<&str> = match self.encoder {
                VideoEncoder::X264 => vec!["-crf", &q],
                VideoEncoder::QsvH264 => vec!["-global_quality", &q],
                VideoEncoder::AmfH264 => vec!["-rc", "cqp", "-qp_i", &q, "-qp_p", &q, "-qp_b", &q],
                _ if q == "0" => vec!["-tune", "lossless"],
                _ => vec!["-rc", "constqp", "-qp", &q],
            };
            if q == "0" {
                if let Some(i) = a.iter().position(|v| v == "-tune") {
                    a.drain(i..i + 2);
                }
            }
            a.extend(rc.iter().map(|s| s.to_string()));
            a.extend(["-g".to_string(), gop.clone()]);
        } else {
            a.extend(
                [
                    "-b:v",
                    &vb,
                    "-maxrate",
                    &vb,
                    "-bufsize",
                    &format!("{}k", self.video_bitrate_kbps * 2),
                    "-g",
                    &gop,
                ]
                .iter()
                .map(|s| s.to_string()),
            );
        }
        if let Some(t) = self.tuning.as_ref().filter(|t| t.rate_control == "VBR") {
            if let Some(i) = a.iter().position(|x| x == "-maxrate") {
                let mx = if t.max_bitrate > 0 { t.max_bitrate } else { self.video_bitrate_kbps * 3 / 2 };
                a[i + 1] = format!("{mx}k");
            }
        }
        a.extend(
            [
                "-c:a",
                "aac",
                "-b:a",
                &format!("{}k", self.tracks()[0].1),
            ]
            .iter()
            .map(|s| s.to_string()),
        );
        if let Target::Whip { .. } = self.target {
            // WebRTC: Opus audio, no B-frames
            for v in a.iter_mut() {
                if v == "aac" {
                    *v = "libopus".into();
                }
            }
            if let Some(i) = a.iter().position(|v| v == "-bf") {
                a[i + 1] = "0".into();
            } else {
                a.extend(["-bf".to_string(), "0".to_string()]);
            }
        }
        match &self.target {
            Target::File { path, format } => {
                a.extend(file_mux_args(path, format));
            }
            Target::Replay { .. } => {
                a.extend(
                    ["-f", "flv", "-flvflags", "no_duration_filesize", "pipe:1"]
                        .iter()
                        .map(|s| s.to_string()),
                );
            }
            Target::DelayedStream { url, .. } if is_rtmp(url) => {
                // packets held in memory, then our RTMP client (obs-output-delay)
                a.extend(
                    ["-f", "flv", "-flvflags", "no_duration_filesize", "pipe:1"]
                        .iter()
                        .map(|s| s.to_string()),
                );
            }
            Target::DelayedStream { .. } => {
                a.extend(["-f", "mpegts", "pipe:1"].iter().map(|s| s.to_string()));
            }
            Target::Whip { url, token } => {
                a.extend(["-f".to_string(), "whip".to_string()]);
                if !token.is_empty() {
                    a.extend(["-authorization".to_string(), token.clone()]);
                }
                a.push(url.clone());
            }
            Target::Stream { url } if url.starts_with("rtmp://") || url.starts_with("rtmps://") => {
                // FLV to our RTMP client (rtmp-stream.c: send queue + frame drops)
                a.extend(
                    ["-f", "flv", "-flvflags", "no_duration_filesize", "pipe:1"]
                        .iter()
                        .map(|s| s.to_string()),
                );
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
        a
    }

    pub fn file_extension(format: &str) -> &'static str {
        match format {
            "mp4" | "hybrid_mp4" | "fragmented_mp4" => "mp4",
            "mov" | "hybrid_mov" | "fragmented_mov" => "mov",
            "hls" => "m3u8",
            "flv" => "flv",
            "ts" | "mpegts" => "ts",
            _ => "mkv",
        }
    }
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
pub struct FfmpegOutput {
    child: Option<Child>,
    /// in-process encoders (Media Foundation) when available
    #[cfg(windows)]
    native: Option<Arc<parking_lot::Mutex<crate::native_out::Native>>>,
    /// texture encoding: frames come from the renderer, not write_video
    #[cfg(windows)]
    pub gpu_feed: Option<Arc<crate::native_out::GpuFeed>>,
    stdin: parking_lot::Mutex<Option<ChildStdin>>,
    audio: parking_lot::Mutex<Vec<Option<BufWriter<TcpStream>>>>,
    /// mixer track per audio socket
    pub tracks: Vec<usize>,
    interleave: parking_lot::Mutex<Vec<u8>>,
    channels: usize,
    failed: AtomicBool,
    /// the in-process encoder reported the error
    native_failed: AtomicBool,
    /// ffmpeg's error output (newest last)
    log_lines: Arc<parking_lot::Mutex<Vec<String>>>,
    gpu_failed: Arc<AtomicBool>,
    /// Recording pause (obs_output_pause): data is dropped while paused, so
    /// the file continues seamlessly after resume.
    paused: AtomicBool,
    pub frames_written: AtomicU64,
    pub bytes_written: AtomicU64,
    /// ffmpeg -progress values (output side)
    pub progress: Arc<Progress>,
    /// own RTMP client (rtmp:// streams): bytes sent, dropped frames
    pub rtmp: Option<Arc<obsr_core::rtmp::Stats>>,
    /// replay buffer packets (Target::Replay)
    pub replay: Option<Arc<parking_lot::Mutex<obsr_core::replay::ReplayBuffer>>>,
    /// stream delay: drop the held packets instead of sending them on stop
    pub delay_cancel: Option<Arc<AtomicBool>>,
}

/// Output statistics reported by ffmpeg (-progress).
#[derive(Default)]
pub struct Progress {
    pub total_size: AtomicU64,
    pub drop_frames: AtomicU64,
    pub dup_frames: AtomicU64,
    pub out_time_us: AtomicU64,
}

impl Progress {
    /// Parse one `key=value` progress line; returns false for other lines.
    pub fn parse(&self, line: &str) -> bool {
        let Some((k, v)) = line.split_once('=') else {
            return false;
        };
        let n = || v.trim().parse::<u64>().ok();
        let slot = match k {
            "total_size" => &self.total_size,
            "drop_frames" => &self.drop_frames,
            "dup_frames" => &self.dup_frames,
            "out_time_us" => &self.out_time_us,
            "frame" | "fps" | "bitrate" | "out_time_ms" | "out_time" | "speed" | "progress" => {
                return true
            }
            _ if k.starts_with("stream_") => return true,
            _ => return false,
        };
        if let Some(x) = n() {
            slot.store(x, Ordering::Relaxed);
        }
        true
    }
}

impl FfmpegOutput {
    pub fn start(cfg: &OutputConfig) -> Result<Arc<Self>, OutputError> {
        Self::start_with(cfg, None)
    }

    /// `gpu`: renderer device for texture encoding (in-process encoders).
    pub fn start_with(
        cfg: &OutputConfig,
        #[cfg(windows)] gpu: Option<&crate::d3d::Device>,
        #[cfg(not(windows))] gpu: Option<&()>,
    ) -> Result<Arc<Self>, OutputError> {
        #[cfg(not(windows))]
        let _ = gpu;
        #[cfg(windows)]
        if crate::native_out::eligible(cfg) {
            match Self::start_native(cfg, gpu) {
                Ok(o) => return Ok(o),
                Err(e) => log::warn!("native encode unavailable, using ffmpeg: {e}"),
            }
        }
        let tracks = cfg.tracks();
        let listeners: Vec<TcpListener> = (0..tracks.len())
            .map(|_| TcpListener::bind("127.0.0.1:0"))
            .collect::<Result<_, _>>()?;
        let ports: Vec<u16> = listeners
            .iter()
            .map(|l| l.local_addr().map(|a| a.port()))
            .collect::<Result<_, _>>()?;
        let mut cmd = Command::new(&cfg.ffmpeg);
        let delayed = match &cfg.target {
            Target::DelayedStream { url, delay_sec } if !is_rtmp(url) => {
                Some((url.clone(), *delay_sec))
            }
            _ => None,
        };
        let flv_out = matches!(&cfg.target,
            Target::Stream { url } | Target::DelayedStream { url, .. } if is_rtmp(url))
            || matches!(cfg.target, Target::Replay { .. });
        cmd.args(cfg.args_multi(&ports))
            .stdin(Stdio::piped())
            .stdout(if delayed.is_some() || flv_out {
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
        let progress = Arc::new(Progress::default());
        if let Some(stderr) = child.stderr.take() {
            let ll = log_lines.clone();
            let pr = progress.clone();
            std::thread::spawn(move || {
                use std::io::BufRead;
                for line in std::io::BufReader::new(stderr)
                    .lines()
                    .map_while(Result::ok)
                {
                    if pr.parse(&line) {
                        continue;
                    }
                    log::warn!("ffmpeg: {line}");
                    let mut l = ll.lock();
                    if l.len() >= 20 {
                        l.remove(0);
                    }
                    l.push(line);
                }
            });
        }
        if let Some((url, delay)) = delayed {
            if let Some(out) = child.stdout.take() {
                spawn_delay_relay(&cfg.ffmpeg, url, delay, out)?;
            }
        }
        let route = match (flv_out, child.stdout.take()) {
            (true, Some(out)) => route_flv(&cfg.target, out)?,
            _ => None,
        };
        let (rtmp, replay, delay_cancel) = match route {
            Some(r) => (r.rtmp, r.replay, r.cancel),
            None => (None, None, None),
        };
        let stdin = child.stdin.take();
        // ffmpeg connects to the audio sockets as its first inputs, in order.
        let mut streams = Vec::new();
        for listener in &listeners {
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
            streams.push(Some(BufWriter::with_capacity(64 * 1024, stream)));
        }
        Ok(Arc::new(Self {
            child: Some(child),
            #[cfg(windows)]
            native: None,
            #[cfg(windows)]
            gpu_feed: None,
            gpu_failed: Arc::new(AtomicBool::new(false)),
            stdin: parking_lot::Mutex::new(stdin),
            audio: parking_lot::Mutex::new(streams),
            tracks: tracks.iter().map(|t| t.0).collect(),
            interleave: parking_lot::Mutex::new(Vec::new()),
            channels: cfg.channels,
            native_failed: AtomicBool::new(false),
            log_lines,
            failed: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            frames_written: AtomicU64::new(0),
            bytes_written: AtomicU64::new(0),
            rtmp,
            replay,
            delay_cancel,
            progress,
        }))
    }

    /// In-process encoders; files go through an ffmpeg copy muxer
    /// (obs-ffmpeg-mux), rtmp(s) through the own RTMP client.
    #[cfg(windows)]
    fn start_native(
        cfg: &OutputConfig,
        gpu: Option<&crate::d3d::Device>,
    ) -> Result<Arc<Self>, String> {
        let progress = Arc::new(Progress::default());
        let mut replay = None;
        let mut delay_cancel = None;
        let (sink, child, rtmp): (Box<dyn Write + Send>, Option<Child>, _) = match &cfg.target {
            Target::File { path, format } => {
                let mut cmd = Command::new(&cfg.ffmpeg);
                cmd.args([
                    "-hide_banner",
                    "-loglevel",
                    "error",
                    "-y",
                    "-f",
                    "flv",
                    "-i",
                    "pipe:0",
                    "-c",
                    "copy",
                ])
                .args(file_mux_args(path, format))
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::piped());
                {
                    use std::os::windows::process::CommandExt;
                    cmd.creation_flags(0x0800_0000);
                }
                let mut child = cmd.spawn().map_err(|e| e.to_string())?;
                if let Some(err) = child.stderr.take() {
                    std::thread::spawn(move || {
                        use std::io::BufRead;
                        for l in std::io::BufReader::new(err).lines().map_while(Result::ok) {
                            log::warn!("ffmpeg-mux: {l}");
                        }
                    });
                }
                let stdin = child.stdin.take().ok_or("no stdin")?;
                (
                    Box::new(BufWriter::with_capacity(256 * 1024, stdin)),
                    Some(child),
                    None,
                )
            }
            t => {
                let (r, w) = std::io::pipe().map_err(|e| e.to_string())?;
                let route = route_flv(t, r)
                    .map_err(|e| e.to_string())?
                    .ok_or("target")?;
                replay = route.replay;
                delay_cancel = route.cancel;
                (
                    Box::new(BufWriter::with_capacity(256 * 1024, w)),
                    None,
                    route.rtmp,
                )
            }
        };
        let native = match crate::native_out::Native::new(cfg, sink, gpu) {
            Ok(n) => n,
            Err(e) => {
                if let Some(mut c) = child {
                    let _ = c.kill();
                }
                return Err(e);
            }
        };
        log::info!(
            "output: in-process encoder '{}' ({})",
            native.encoder_name(),
            if native.texture {
                "texture"
            } else {
                "system memory"
            }
        );
        let texture = native.texture;
        let native = Arc::new(parking_lot::Mutex::new(native));
        let failed = Arc::new(AtomicBool::new(false));
        let gpu_feed = texture.then(|| {
            let f = failed.clone();
            crate::native_out::GpuFeed::start(
                native.clone(),
                cfg.width,
                cfg.height,
                cfg.color.format == obsr_core::video_io::VideoFormat::P010,
                Box::new(move |e| {
                    log::warn!("gpu encode: {e}");
                    f.store(true, Ordering::Relaxed);
                }),
            )
        });
        Ok(Arc::new(Self {
            child,
            gpu_feed,
            gpu_failed: failed,
            native: Some(native),
            stdin: parking_lot::Mutex::new(None),
            audio: parking_lot::Mutex::new(Vec::new()),
            tracks: vec![cfg.tracks()[0].0],
            interleave: parking_lot::Mutex::new(Vec::new()),
            channels: cfg.channels,
            native_failed: AtomicBool::new(false),
            log_lines: Default::default(),
            failed: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            frames_written: AtomicU64::new(0),
            bytes_written: AtomicU64::new(0),
            rtmp,
            replay,
            delay_cancel,
            progress,
        }))
    }

    pub fn set_paused(&self, p: bool) {
        self.paused.store(p, Ordering::Relaxed);
        #[cfg(windows)]
        if let Some(f) = &self.gpu_feed {
            f.paused.store(p, Ordering::Relaxed);
        }
    }
    pub fn paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }

    /// Frames handed to the encoder.
    pub fn frames(&self) -> u64 {
        #[cfg(windows)]
        if let Some(f) = &self.gpu_feed {
            return f.frames.load(Ordering::Relaxed);
        }
        self.frames_written.load(Ordering::Relaxed)
    }

    /// Why the output failed: stop code and the last error text.
    pub fn stop_reason(&self) -> (obsr_core::StopCode, String) {
        use obsr_core::StopCode as C;
        if let Some(e) = self.rtmp.as_ref().and_then(|r| r.error.lock().clone()) {
            return e;
        }
        let err = self.log_lines.lock().last().cloned().unwrap_or_default();
        if self.gpu_failed.load(Ordering::Relaxed) || self.native_failed.load(Ordering::Relaxed) {
            return (C::EncodeError, err);
        }
        let low = err.to_lowercase();
        let code = if low.contains("no space left") {
            C::NoSpace
        } else if low.contains("error while opening encoder") || low.contains("error initializing output") {
            C::EncodeError
        } else if low.contains("could not find tag for codec") || low.contains("not currently supported in container") {
            C::Unsupported
        } else if low.contains("connection refused") || low.contains("failed to resolve") || low.contains("timed out") {
            C::ConnectFailed
        } else if self.progress.total_size.load(Ordering::Relaxed) > 0 {
            C::Disconnected
        } else {
            C::Error
        };
        (code, err)
    }

    pub fn failed(&self) -> bool {
        self.gpu_failed.load(Ordering::Relaxed)
            || self.failed.load(Ordering::Relaxed)
            || self
                .rtmp
                .as_ref()
                .map(|r| r.failed.load(Ordering::Relaxed))
                .unwrap_or(false)
    }

    /// Write one NV12 frame (planes tightly packed).
    pub fn write_video(&self, planes: &[Vec<u8>]) {
        if self.paused() {
            return;
        }
        #[cfg(windows)]
        if let Some(n) = &self.native {
            let mut n = n.lock();
            if let Err(e) = n.video(planes) {
                log::warn!("native video: {e}");
                self.log_lines.lock().push(e.to_string());
                self.native_failed.store(true, Ordering::Relaxed);
                self.failed.store(true, Ordering::Relaxed);
            }
            self.progress.total_size.store(n.bytes, Ordering::Relaxed);
            self.frames_written.fetch_add(1, Ordering::Relaxed);
            return;
        }
        let mut g = self.stdin.lock();
        let Some(w) = g.as_mut() else { return };
        for p in planes {
            if w.write_all(p).is_err() {
                self.failed.store(true, Ordering::Relaxed);
                *g = None;
                return;
            }
            self.bytes_written
                .fetch_add(p.len() as u64, Ordering::Relaxed);
        }
        self.frames_written.fetch_add(1, Ordering::Relaxed);
    }

    /// Write one mixer tick (planar f32, `channels * AUDIO_OUTPUT_FRAMES`).
    /// Single-track feed (track of the first socket).
    pub fn write_audio(&self, planar: &[f32]) {
        let mut t: [Option<&[f32]>; obsr_core::audio::MAX_AUDIO_MIXES] = Default::default();
        t[self.tracks.first().copied().unwrap_or(0)] = Some(planar);
        self.write_mix(&t);
    }

    /// One mixer tick: every encoded track (silence for an empty mix).
    pub fn write_mix(&self, mixes: &[Option<&[f32]>; obsr_core::audio::MAX_AUDIO_MIXES]) {
        if self.paused() {
            return;
        }
        #[cfg(windows)]
        if let Some(n) = &self.native {
            let Some(planar) = mixes[self.tracks.first().copied().unwrap_or(0)] else { return };
            let mut n = n.lock();
            if let Err(e) = n.audio(planar) {
                log::warn!("native audio: {e}");
                self.log_lines.lock().push(e.to_string());
                self.native_failed.store(true, Ordering::Relaxed);
                self.failed.store(true, Ordering::Relaxed);
            }
            self.progress.total_size.store(n.bytes, Ordering::Relaxed);
            return;
        }
        let mut buf = self.interleave.lock();
        let mut g = self.audio.lock();
        for (k, w) in g.iter_mut().enumerate() {
            let Some(wr) = w.as_mut() else { continue };
            let planar = mixes[self.tracks.get(k).copied().unwrap_or(0)];
            buf.clear();
            buf.reserve(AUDIO_OUTPUT_FRAMES * self.channels * 4);
            for i in 0..AUDIO_OUTPUT_FRAMES {
                for ch in 0..self.channels {
                    let v = planar.map(|p| p[ch * AUDIO_OUTPUT_FRAMES + i]).unwrap_or(0.0);
                    buf.extend_from_slice(&v.to_le_bytes());
                }
            }
            if wr.write_all(&buf).is_err() {
                self.failed.store(true, Ordering::Relaxed);
                *w = None;
            }
        }
    }

    /// Close inputs and wait for ffmpeg to finalize the file (up to 15 s).
    pub fn stop(mut self: Arc<Self>) {
        #[cfg(windows)]
        if let Some(f) = &self.gpu_feed {
            f.close();
        }
        #[cfg(windows)]
        if let Some(n) = &self.native {
            n.lock().finish();
        }
        *self.stdin.lock() = None;
        for mut w in std::mem::take(&mut *self.audio.lock()).into_iter().flatten() {
            let _ = w.flush();
            if let Ok(s) = w.into_inner() {
                let _ = s.shutdown(std::net::Shutdown::Both);
            }
        }
        // wait for other Arc holders (video/audio callbacks) to drop
        for _ in 0..200 {
            if let Some(me) = Arc::get_mut(&mut self) {
                let Some(child) = me.child.as_mut() else {
                    // native stream: give the RTMP thread time to send the tail
                    if let Some(r) = &me.rtmp {
                        let deadline = std::time::Instant::now()
                            + Duration::from_secs(if me.delay_cancel.is_some() { 3600 } else { 5 });
                        while !r.finished.load(Ordering::Relaxed)
                            && std::time::Instant::now() < deadline
                        {
                            std::thread::sleep(Duration::from_millis(20));
                        }
                    }
                    return;
                };
                let deadline = std::time::Instant::now() + Duration::from_secs(15);
                loop {
                    match child.try_wait() {
                        Ok(Some(_)) => return,
                        Ok(None) if std::time::Instant::now() < deadline => {
                            std::thread::sleep(Duration::from_millis(50))
                        }
                        _ => {
                            let _ = child.kill();
                            return;
                        }
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

pub fn is_rtmp(url: &str) -> bool {
    url.starts_with("rtmp://") || url.starts_with("rtmps://")
}

/// Where an encoded FLV stream goes (shared by the ffmpeg and in-process
/// encoders): replay memory buffer, delayed RTMP, or RTMP.
struct FlvRoute {
    rtmp: Option<Arc<obsr_core::rtmp::Stats>>,
    replay: Option<Arc<parking_lot::Mutex<obsr_core::replay::ReplayBuffer>>>,
    cancel: Option<Arc<AtomicBool>>,
}

/// Spawns the consumers for `target` reading FLV from `src`; None when the
/// target does not take FLV here.
fn route_flv(
    target: &Target,
    src: impl std::io::Read + Send + 'static,
) -> std::io::Result<Option<FlvRoute>> {
    let publish = |url: String,
                   r: Box<dyn std::io::Read + Send>|
     -> std::io::Result<Arc<obsr_core::rtmp::Stats>> {
        let st = Arc::new(obsr_core::rtmp::Stats::default());
        let st2 = st.clone();
        std::thread::Builder::new()
            .name("rtmp-stream".into())
            .spawn(move || {
                if let Err(e) = obsr_core::rtmp::Publisher::run(&url, r, st2) {
                    log::warn!("rtmp: {e}");
                }
            })?;
        Ok(st)
    };
    Ok(Some(match target {
        Target::Stream { url } if is_rtmp(url) => FlvRoute {
            rtmp: Some(publish(url.clone(), Box::new(src))?),
            replay: None,
            cancel: None,
        },
        Target::DelayedStream { url, delay_sec } if is_rtmp(url) && DELAY_PRESERVE.lock().is_some() => {
            let (retry, max) = DELAY_PRESERVE.lock().unwrap_or((2, 25));
            let route = Arc::new(obsr_core::rtmp::Stats::default());
            let cancel = Arc::new(AtomicBool::new(false));
            let (c2, d) = (cancel.clone(), Duration::from_secs(*delay_sec as u64));
            let (url, r2) = (url.clone(), route.clone());
            std::thread::Builder::new()
                .name("stream delay".into())
                .spawn(move || {
                    let base = Arc::new(std::sync::atomic::AtomicU64::new(0));
                    let mut attempt = 0u32;
                    let c3 = c2.clone();
                    let open = || -> std::io::Result<std::io::PipeWriter> {
                        if attempt > 0 {
                            if attempt > max {
                                return Err(std::io::Error::other("reconnect retries exhausted"));
                            }
                            log::warn!("stream delay: reconnecting ({attempt}/{max}), cutoff preserved");
                            r2.connected.store(false, Ordering::Relaxed);
                            let until = std::time::Instant::now() + Duration::from_secs(retry as u64);
                            while std::time::Instant::now() < until {
                                if c3.load(Ordering::Relaxed) {
                                    return Err(std::io::Error::other("cancelled"));
                                }
                                std::thread::sleep(Duration::from_millis(50));
                            }
                        }
                        attempt += 1;
                        let (r, w) = std::io::pipe()?;
                        let st = publish(url.clone(), Box::new(r))?;
                        let (r3, b2) = (r2.clone(), base.clone());
                        std::thread::spawn(move || loop {
                            let sent = st.bytes_sent.load(Ordering::Relaxed);
                            r3.bytes_sent.store(b2.load(Ordering::Relaxed) + sent, Ordering::Relaxed);
                            r3.dropped_frames.store(st.dropped_frames.load(Ordering::Relaxed), Ordering::Relaxed);
                            if st.connected.load(Ordering::Relaxed) {
                                r3.connected.store(true, Ordering::Relaxed);
                            }
                            if st.finished.load(Ordering::Relaxed) {
                                b2.fetch_add(sent, Ordering::Relaxed);
                                break;
                            }
                            std::thread::sleep(Duration::from_millis(100));
                        });
                        Ok(w)
                    };
                    if let Err(e) = obsr_core::replay::delay_flv_reconnect(src, d, c2.clone(), open) {
                        log::warn!("stream delay: {e}");
                        if !c2.load(Ordering::Relaxed) {
                            r2.failed.store(true, Ordering::Relaxed);
                        }
                    }
                    r2.finished.store(true, Ordering::Relaxed);
                })?;
            FlvRoute {
                rtmp: Some(route),
                replay: None,
                cancel: Some(cancel),
            }
        }
        Target::DelayedStream { url, delay_sec } if is_rtmp(url) => {
            let (r, w) = std::io::pipe()?;
            let cancel = Arc::new(AtomicBool::new(false));
            let (c2, d) = (cancel.clone(), Duration::from_secs(*delay_sec as u64));
            std::thread::Builder::new()
                .name("stream delay".into())
                .spawn(move || {
                    if let Err(e) = obsr_core::replay::delay_flv(src, w, d, c2) {
                        log::warn!("stream delay: {e}");
                    }
                })?;
            FlvRoute {
                rtmp: Some(publish(url.clone(), Box::new(r))?),
                replay: None,
                cancel: Some(cancel),
            }
        }
        Target::Replay { seconds, max_mb } => {
            let buf = Arc::new(parking_lot::Mutex::new(
                obsr_core::replay::ReplayBuffer::new(*seconds, *max_mb),
            ));
            let b2 = buf.clone();
            std::thread::Builder::new()
                .name("replay buffer".into())
                .spawn(move || {
                    let mut r = obsr_core::rtmp::FlvReader::new(src);
                    while let Ok(t) = r.next_tag() {
                        b2.lock().push(t);
                    }
                })?;
            FlvRoute {
                rtmp: None,
                replay: Some(buf),
                cancel: None,
            }
        }
        _ => return Ok(None),
    }))
}

/// Writes a replay snapshot to `out` through an ffmpeg copy muxer
/// (obs-ffmpeg-mux). Blocking.
pub fn save_flv(
    ffmpeg: &std::path::Path,
    flv: &[u8],
    out: &std::path::Path,
    format: &str,
) -> Result<(), String> {
    let mut cmd = Command::new(ffmpeg);
    cmd.args([
        "-hide_banner",
        "-loglevel",
        "error",
        "-y",
        "-f",
        "flv",
        "-i",
        "pipe:0",
        "-c",
        "copy",
    ])
    .args(file_mux_args(out, format))
    .stdin(Stdio::piped())
    .stdout(Stdio::null())
    .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    if let Some(mut i) = child.stdin.take() {
        i.write_all(flv).map_err(|e| e.to_string())?;
    }
    let o = child.wait_with_output().map_err(|e| e.to_string())?;
    if o.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&o.stderr).trim().to_string())
    }
}

/// FFMETADATA1 chapter list; each chapter runs until the next one.
pub fn chapter_metadata(chapters: &[(u64, String)]) -> String {
    let esc = |s: &str| {
        s.chars()
            .flat_map(|c| match c {
                '=' | ';' | '#' | '\\' | '\n' => vec!['\\', c],
                c => vec![c],
            })
            .collect::<String>()
    };
    let mut m = String::from(";FFMETADATA1\n");
    for (i, (start, name)) in chapters.iter().enumerate() {
        let end = chapters.get(i + 1).map(|c| c.0).unwrap_or(u64::MAX / 2);
        m.push_str(&format!(
            "[CHAPTER]\nTIMEBASE=1/1000000000\nSTART={start}\nEND={end}\ntitle={}\n",
            esc(name)
        ));
    }
    m
}

/// AutoRemux (OBSBasic::AutoRemux): copy a finished recording into an
/// .mp4 next to it; the original file is kept. Returns the new path.
pub fn remux_to_mp4(
    ffmpeg: &std::path::Path,
    file: &std::path::Path,
) -> Result<std::path::PathBuf, String> {
    let ext = file
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if matches!(ext.as_str(), "mp4" | "mov" | "m4v") {
        return Ok(file.to_path_buf());
    }
    let out = file.with_extension("mp4");
    let mut cmd = Command::new(ffmpeg);
    cmd.args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
        .arg(file)
        .args(["-map", "0", "-c", "copy", "-movflags", "+faststart"])
        .arg(&out);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let o = cmd.output().map_err(|e| e.to_string())?;
    if !o.status.success() {
        let _ = std::fs::remove_file(&out);
        return Err(String::from_utf8_lossy(&o.stderr).trim().to_string());
    }
    Ok(out)
}

/// Write chapter markers into a finished recording (stream copy remux).
pub fn add_chapters(
    ffmpeg: &std::path::Path,
    file: &std::path::Path,
    chapters: &[(u64, String)],
) -> Result<(), String> {
    let meta = file.with_extension("chapters.txt");
    let tmp = file.with_extension("chapters.mp4");
    std::fs::write(&meta, chapter_metadata(chapters)).map_err(|e| e.to_string())?;
    let mut cmd = Command::new(ffmpeg);
    cmd.args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
        .arg(file)
        .arg("-i")
        .arg(&meta)
        .args([
            "-map",
            "0",
            "-map_metadata",
            "0",
            "-map_chapters",
            "1",
            "-c",
            "copy",
        ])
        .arg(&tmp);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let o = cmd.output().map_err(|e| e.to_string());
    let _ = std::fs::remove_file(&meta);
    let o = o?;
    if !o.status.success() {
        let _ = std::fs::remove_file(&tmp);
        return Err(String::from_utf8_lossy(&o.stderr).trim().to_string());
    }
    std::fs::rename(&tmp, file).map_err(|e| e.to_string())
}

/// Muxer arguments for a recording file (RecFormat2 names).
/// OBS custom ffmpeg output options are "key=value" pairs separated by
/// spaces (obs-ffmpeg-output.c parse_params) → "-key value".
fn kv_args(s: &str) -> Vec<String> {
    s.split_whitespace()
        .filter_map(|p| p.split_once('='))
        .flat_map(|(k, v)| [format!("-{k}"), v.to_string()])
        .collect()
}

/// Encoder / muxer arguments of a custom FFmpeg output.
pub fn custom_ff_args(f: &obsr_core::profile::FfOutput, target: &Target) -> Vec<String> {
    let mut a: Vec<String> = Vec::new();
    if !f.vencoder.is_empty() {
        a.extend(["-c:v".into(), f.vencoder.clone()]);
        if f.vbitrate > 0 {
            a.extend(["-b:v".into(), format!("{}k", f.vbitrate)]);
        }
        if f.gop > 0 {
            a.extend(["-g".into(), f.gop.to_string()]);
        }
        a.extend(kv_args(&f.vcustom));
    } else {
        a.push("-vn".into());
    }
    if !f.aencoder.is_empty() {
        a.extend(["-c:a".into(), f.aencoder.clone(), "-b:a".into(), format!("{}k", f.abitrate)]);
        a.extend(kv_args(&f.acustom));
    } else {
        a.push("-an".into());
    }
    a.extend(kv_args(&f.mux_custom));
    if !f.format.is_empty() {
        a.extend(["-f".into(), f.format.clone()]);
    }
    if let Target::File { path, .. } = target {
        a.push(path.to_string_lossy().into_owned());
    }
    a
}

/// Recording muxer options (MuxerCustom / RecMuxerCustom), `key=value ...`.
pub static MUXER_CUSTOM: parking_lot::Mutex<String> = parking_lot::Mutex::new(String::new());

pub fn file_mux_args(path: &std::path::Path, format: &str) -> Vec<String> {
    let (fmt, extra): (&str, &[&str]) = match format {
        "mp4" => ("mp4", &["-movflags", "+faststart"]),
        "hybrid_mp4" | "fragmented_mp4" => (
            "mp4",
            &["-movflags", "+frag_keyframe+empty_moov+default_base_moof"],
        ),
        "mov" => ("mov", &[]),
        "hybrid_mov" | "fragmented_mov" => ("mov", &["-movflags", "+frag_keyframe+empty_moov+delay_moov"]),
        "hls" => ("hls", &["-hls_list_size", "0", "-hls_playlist_type", "event"]),
        "flv" => ("flv", &[]),
        "ts" | "mpegts" => ("mpegts", &[]),
        _ => ("matroska", &[]),
    };
    let mut a: Vec<String> = extra.iter().map(|s| s.to_string()).collect();
    a.extend(kv_args(&MUXER_CUSTOM.lock()));
    a.extend([
        "-f".to_string(),
        fmt.to_string(),
        path.display().to_string(),
    ]);
    a
}

/// Holds encoded MPEG-TS for `delay` seconds, then forwards it to a relay
/// ffmpeg that remuxes to the stream URL. On end of input the remaining data
/// is still sent after its delay (OBS: "preserve stream cutoff point").
fn spawn_delay_relay(
    ffmpeg: &std::path::Path,
    url: String,
    delay: u32,
    mut src: std::process::ChildStdout,
) -> std::io::Result<()> {
    use std::io::Read;
    let fmt = if url.starts_with("srt://") || url.starts_with("udp://") {
        "mpegts"
    } else {
        "flv"
    };
    let mut cmd = Command::new(ffmpeg);
    cmd.args([
        "-hide_banner",
        "-loglevel",
        "warning",
        "-f",
        "mpegts",
        "-i",
        "pipe:0",
        "-c",
        "copy",
        "-f",
        fmt,
        &url,
    ])
    .stdin(Stdio::piped())
    .stdout(Stdio::null())
    .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut relay = cmd.spawn()?;
    let mut sink = relay.stdin.take();
    let queue = Arc::new(parking_lot::Mutex::new(std::collections::VecDeque::<(
        std::time::Instant,
        Vec<u8>,
    )>::new()));
    let done = Arc::new(AtomicBool::new(false));
    let (q2, d2) = (queue.clone(), done.clone());
    std::thread::spawn(move || {
        let mut buf = vec![0u8; 64 * 1024];
        while let Ok(n) = src.read(&mut buf) {
            if n == 0 {
                break;
            }
            q2.lock()
                .push_back((std::time::Instant::now(), buf[..n].to_vec()));
        }
        d2.store(true, Ordering::Relaxed);
    });
    std::thread::spawn(move || {
        let delay = Duration::from_secs(delay as u64);
        loop {
            let next = {
                let mut q = queue.lock();
                match q.front() {
                    Some((t, _)) if t.elapsed() >= delay => q.pop_front(),
                    _ => None,
                }
            };
            match next {
                Some((_, data)) => {
                    if let Some(w) = sink.as_mut() {
                        if w.write_all(&data).is_err() {
                            sink = None;
                        }
                    }
                }
                None => {
                    if done.load(Ordering::Relaxed) && queue.lock().is_empty() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        }
        drop(sink);
        let _ = relay.wait();
    });
    Ok(())
}

/// Find ffmpeg: next to the executable, then PATH.
pub fn find_ffmpeg() -> PathBuf {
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
    #[test]
    fn probe_software_encoder() {
        let ff = super::find_ffmpeg();
        if std::process::Command::new(&ff)
            .arg("-version")
            .output()
            .is_err()
        {
            return; // no ffmpeg here
        }
        assert!(super::VideoEncoder::X264.probe(&ff));
    }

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
            color: Default::default(),
            quality: None,
            tuning: None,
            audio_tracks: Vec::new(),
            custom: None,
            rescale: None,
            multitrack: Vec::new(),
        };
        let a = cfg.args(5000).join(" ");
        assert!(a.contains("-c:v h264_nvenc"));
        assert!(a.contains("-g 120"));
        // rtmp:// goes through the built-in RTMP client as FLV on stdout
        assert!(a.ends_with("-f flv -flvflags no_duration_filesize pipe:1"));
        assert_eq!(
            VideoEncoder::from_obs_id("obs_nvenc_hevc_tex"),
            VideoEncoder::NvencHevc
        );
    }

    #[test]
    fn multi_track_args() {
        let cfg = OutputConfig {
            ffmpeg: "ffmpeg".into(),
            target: Target::File { path: "x.mkv".into(), format: "mkv".into() },
            width: 1280,
            height: 720,
            fps_num: 30,
            fps_den: 1,
            sample_rate: 48000,
            channels: 2,
            encoder: VideoEncoder::X264,
            video_bitrate_kbps: 4000,
            audio_bitrate_kbps: 160,
            color: Default::default(),
            quality: None,
            tuning: Some(obsr_core::profile::EncoderTuning {
                keyint_sec: 4,
                preset: "fast".into(),
                ..Default::default()
            }),
            audio_tracks: vec![(0, 160), (2, 96)],
            custom: None,
            rescale: None,
            multitrack: Vec::new(),
        };
        let a = cfg.args_multi(&[1, 2]).join(" ");
        assert!(a.contains("-i tcp://127.0.0.1:1 -probesize 32 -analyzeduration 0 -f f32le -ar 48000 -ac 2 -i tcp://127.0.0.1:2"), "{a}");
        assert!(a.contains("-i pipe:0 -map 2:v -map 0:a -map 1:a -b:a:0 160k -b:a:1 96k"), "{a}");
        assert!(!a.contains("-b:a 160k"), "{a}");
        assert!(a.ends_with("x.mkv"), "{a}");
        assert!(a.contains("-b:a:1 96k"), "{a}");
        assert!(a.contains("-g 120"), "{a}");
        assert!(a.contains("-preset fast"), "{a}");
    }

    #[test]
    fn custom_ffmpeg_args() {
        let f = obsr_core::profile::FfOutput {
            enabled: true,
            format: "matroska".into(),
            vencoder: "libx265".into(),
            vcustom: "preset=slow crf=20".into(),
            mux_custom: "cluster_time_limit=500".into(),
            ..Default::default()
        };
        let t = Target::File { path: "out.mkv".into(), format: "custom".into() };
        let a = custom_ff_args(&f, &t).join(" ");
        assert_eq!(
            a,
            "-c:v libx265 -b:v 2500k -g 250 -preset slow -crf 20 -c:a aac -b:a 160k -cluster_time_limit 500 -f matroska out.mkv"
        );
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
            color: Default::default(),
            quality: None,
            tuning: None,
            audio_tracks: Vec::new(),
            custom: None,
            rescale: None,
            multitrack: Vec::new(),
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

#[cfg(test)]
mod delay_tests {
    use super::*;
    /// Stream delay + replay segments end-to-end with real ffmpeg (skipped if missing).
    #[test]
    fn delayed_stream_and_replay() {
        if Command::new("ffmpeg").arg("-version").output().is_err() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("obsr-delay-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let run = |target: Target| {
            let cfg = OutputConfig {
                ffmpeg: "ffmpeg".into(),
                target,
                width: 160,
                height: 120,
                fps_num: 30,
                fps_den: 1,
                sample_rate: 48000,
                channels: 2,
                encoder: VideoEncoder::X264,
                video_bitrate_kbps: 300,
                audio_bitrate_kbps: 96,
                color: Default::default(),
                quality: None,
                tuning: None,
                audio_tracks: Vec::new(),
                custom: None,
                rescale: None,
                multitrack: Vec::new(),
            };
            let out = FfmpegOutput::start(&cfg).unwrap();
            let y = vec![100u8; 160 * 120];
            let uv = vec![128u8; 160 * 60];
            let tone = vec![0.1f32; 2 * AUDIO_OUTPUT_FRAMES];
            let o2 = out.clone();
            let a = std::thread::spawn(move || {
                for _ in 0..141 {
                    o2.write_audio(&tone);
                }
            });
            for _ in 0..90 {
                out.write_video(&[y.clone(), uv.clone()]);
            }
            a.join().unwrap();
            let rb = out.replay.clone();
            out.stop();
            std::thread::sleep(Duration::from_millis(500));
            rb.and_then(|r| r.lock().snapshot())
        };
        let flv = dir.join("delayed.flv");
        let t0 = std::time::Instant::now();
        run(Target::DelayedStream {
            url: flv.display().to_string(),
            delay_sec: 1,
        });
        // replay buffer: packets in memory, saved through the copy muxer
        std::thread::sleep(Duration::from_millis(200));
        let snap = run(Target::Replay {
            seconds: 2,
            max_mb: 64,
        })
        .expect("replay snapshot");
        let replay = dir.join("replay.mkv");
        save_flv(std::path::Path::new("ffmpeg"), &snap, &replay, "mkv").unwrap();
        assert!(std::fs::metadata(&replay).unwrap().len() > 1000);
        // relay finishes after the delay
        for _ in 0..100 {
            if std::fs::metadata(&flv)
                .map(|m| m.len() > 1000)
                .unwrap_or(false)
                && t0.elapsed().as_secs() >= 1
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        std::thread::sleep(Duration::from_millis(1500));
        assert!(std::fs::metadata(&flv).unwrap().len() > 1000);
    }

    #[test]
    fn chapters_written_to_mp4() {
        let ff = find_ffmpeg();
        if Command::new(&ff).arg("-version").output().is_err() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("obsr-chap-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("a.mp4");
        let ok = Command::new(&ff)
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "testsrc=d=3:s=64x64:r=10",
                "-c:v",
                "mpeg4",
            ])
            .arg(&f)
            .status()
            .unwrap();
        assert!(ok.success());
        add_chapters(
            &ff,
            &f,
            &[(0, "Start".into()), (1_500_000_000, "A=b".into())],
        )
        .unwrap();
        let o = Command::new(ff.with_file_name(if cfg!(windows) {
            "ffprobe.exe"
        } else {
            "ffprobe"
        }))
        .args(["-v", "error", "-show_chapters", "-of", "json"])
        .arg(&f)
        .output();
        if let Ok(o) = o {
            let t = String::from_utf8_lossy(&o.stdout);
            assert!(t.contains("\"Start\"") && t.contains("A=b"), "{t}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn remux_mkv_to_mp4() {
        let ff = find_ffmpeg();
        if Command::new(&ff).arg("-version").output().is_err() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("obsr-remux-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("a.mkv");
        let ok = Command::new(&ff)
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "testsrc=d=1:s=64x64:r=10",
                "-c:v",
                "mpeg4",
            ])
            .arg(&f)
            .status()
            .unwrap();
        assert!(ok.success());
        let out = remux_to_mp4(&ff, &f).unwrap();
        assert_eq!(out, dir.join("a.mp4"));
        assert!(out.exists() && f.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
