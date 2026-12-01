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
    pub const ALL: [VideoEncoder; 6] = [
        Self::NvencH264,
        Self::NvencHevc,
        Self::NvencAv1,
        Self::QsvH264,
        Self::AmfH264,
        Self::X264,
    ];
}

#[derive(Clone, Debug)]
pub enum Target {
    /// Recording file. `format` uses OBS' RecFormat2 names: mkv, mp4, hybrid_mp4, mov, flv, ts, fragmented_mp4.
    File { path: PathBuf, format: String },
    /// rtmp://, rtmps:// or srt:// URL (key already appended for RTMP).
    Stream { url: String },
    /// Replay buffer: rolling MPEG-TS segments on disk (see `save_replay`).
    /// MEMORY: libobs keeps the replay in RAM (up to the configured MB);
    /// here it lives in a temp folder, so RAM use does not grow with length.
    Segments {
        dir: PathBuf,
        segment_secs: u32,
        wrap: u32,
    },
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
    /// `Some("h264" | "hevc" | "obu")`: video arrives already encoded (NVENC
    /// texture encoder) and ffmpeg only muxes it (`-c:v copy`).
    pub encoded: Option<String>,
}

impl OutputConfig {
    pub fn args(&self, audio_port: u16) -> Vec<String> {
        let fps = format!("{}/{}", self.fps_num, self.fps_den);
        let gop = (2 * self.fps_num / self.fps_den.max(1)).max(1).to_string();
        let vb = format!("{}k", self.video_bitrate_kbps);
        let mut a: Vec<String> = vec!["-hide_banner", "-loglevel", "warning", "-y"]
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
            ]
            .iter()
            .map(|s| s.to_string()),
        );
        if let Some(fmt) = &self.encoded {
            // pre-encoded elementary stream from NVENC: ffmpeg only muxes
            a.extend(
                [
                    "-probesize",
                    "1000000",
                    "-analyzeduration",
                    "0",
                    "-f",
                    fmt,
                    "-framerate",
                    &fps,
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
                    "nv12",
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
            self.encoder_args(&mut a, &vb, &gop);
        }
        a.extend(
            [
                "-c:a",
                "aac",
                "-b:a",
                &format!("{}k", self.audio_bitrate_kbps),
            ]
            .iter()
            .map(|s| s.to_string()),
        );
        self.target_args(&mut a);
        a
    }

    fn encoder_args(&self, a: &mut Vec<String>, vb: &str, gop: &str) {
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
            VideoEncoder::X264 => vec![
                "-c:v", "libx264", "-preset", "veryfast", "-pix_fmt", "yuv420p",
            ],
        };
        a.extend(enc.iter().map(|s| s.to_string()));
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

    fn target_args(&self, a: &mut Vec<String>) {
        match &self.target {
            Target::File { path, format } => {
                let (fmt, extra): (&str, &[&str]) = match format.as_str() {
                    "mp4" => ("mp4", &["-movflags", "+faststart"]),
                    "hybrid_mp4" | "fragmented_mp4" => (
                        "mp4",
                        &["-movflags", "+frag_keyframe+empty_moov+default_base_moof"],
                    ),
                    "mov" => ("mov", &[]),
                    "flv" => ("flv", &[]),
                    "ts" | "mpegts" => ("mpegts", &[]),
                    _ => ("matroska", &[]),
                };
                a.extend(extra.iter().map(|s| s.to_string()));
                a.extend([
                    "-f".to_string(),
                    fmt.to_string(),
                    path.display().to_string(),
                ]);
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
    child: Child,
    stdin: parking_lot::Mutex<Option<ChildStdin>>,
    audio: parking_lot::Mutex<Option<BufWriter<TcpStream>>>,
    interleave: parking_lot::Mutex<Vec<u8>>,
    channels: usize,
    failed: AtomicBool,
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
            .stdout(Stdio::null())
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
        Ok(Arc::new(Self {
            child,
            stdin: parking_lot::Mutex::new(stdin),
            audio: parking_lot::Mutex::new(Some(BufWriter::with_capacity(64 * 1024, stream))),
            interleave: parking_lot::Mutex::new(Vec::new()),
            channels: cfg.channels,
            failed: AtomicBool::new(false),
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

    /// Write one NV12 frame (planes tightly packed).
    pub fn write_video(&self, planes: &[Vec<u8>]) {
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

    /// Write one encoded access unit (NVENC texture path).
    pub fn write_encoded(&self, data: &[u8]) {
        let mut g = self.stdin.lock();
        let Some(w) = g.as_mut() else { return };
        if w.write_all(data).is_err() {
            self.failed.store(true, Ordering::Relaxed);
            *g = None;
            return;
        }
        self.bytes_written
            .fetch_add(data.len() as u64, Ordering::Relaxed);
        self.frames_written.fetch_add(1, Ordering::Relaxed);
    }

    /// Write one mixer tick (planar f32, `channels * AUDIO_OUTPUT_FRAMES`).
    pub fn write_audio(&self, planar: &[f32]) {
        let mut buf = self.interleave.lock();
        buf.clear();
        buf.reserve(planar.len() * 4);
        for i in 0..AUDIO_OUTPUT_FRAMES {
            for ch in 0..self.channels {
                buf.extend_from_slice(&planar[ch * AUDIO_OUTPUT_FRAMES + i].to_le_bytes());
            }
        }
        let mut g = self.audio.lock();
        if let Some(w) = g.as_mut() {
            if w.write_all(&buf).is_err() {
                self.failed.store(true, Ordering::Relaxed);
                *g = None;
            }
        }
    }

    /// Close inputs and wait for ffmpeg to finalize the file (up to 15 s).
    pub fn stop(mut self: Arc<Self>) {
        *self.stdin.lock() = None;
        if let Some(mut w) = self.audio.lock().take() {
            let _ = w.flush();
            if let Ok(s) = w.into_inner() {
                let _ = s.shutdown(std::net::Shutdown::Both);
            }
        }
        // wait for other Arc holders (video/audio callbacks) to drop
        for _ in 0..200 {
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
    }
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
    .args(["-c", "copy"])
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
            encoded: Some("h264".into()),
        };
        let out = FfmpegOutput::start(&cfg).unwrap();
        let o2 = out.clone();
        let a = std::thread::spawn(move || {
            for _ in 0..94 {
                o2.write_audio(&vec![0.0f32; 2 * AUDIO_OUTPUT_FRAMES]);
            }
        });
        for chunk in bytes.chunks(4096) {
            out.write_encoded(chunk);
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
        let _ = std::fs::remove_dir_all(dir);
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
        for _ in 0..(30 * 4) {
            out.write_video(&[y.clone(), uv.clone()]);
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
