//! Media source (port by behaviour of plugins/obs-ffmpeg/obs-ffmpeg-source.c
//! and media-playback): plays a file or URL with ffmpeg.exe.
//!
//! Two ffmpeg processes per playing source (video → BGRA frames on stdout,
//! audio → f32 PCM on stdout), both paced with `-re`. Play / pause / stop /
//! restart like OBS' media controls; pause restarts from the last position.
//!
//! MEMORY: only the latest decoded frame is kept (OBS' media-playback keeps
//! a frame queue); nothing is decoded while the source is not shown.

use crate::clock::now_ns;
use crate::ffmpeg_out::find_ffmpeg;
use parking_lot::Mutex;
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::io::Read;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, Weak};

/// Planar f32 samples, timestamp in `crate::clock` ns.
pub type MediaAudioSink = Box<dyn FnMut(u64, u32, &[&[f32]]) + Send>;

pub const AUDIO_RATE: u32 = 48_000;
pub const AUDIO_CHANNELS: usize = 2;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProbeInfo {
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub has_video: bool,
    pub has_audio: bool,
    pub duration_s: Option<f64>,
    /// VP8/VP9 with an alpha channel: needs the libvpx decoder for alpha.
    pub vpx_alpha: Option<&'static str>,
}

/// Parse `ffmpeg -i <input>` stderr (stream list).
pub fn parse_probe(text: &str) -> ProbeInfo {
    let mut p = ProbeInfo::default();
    let mut codec: Option<String> = None;
    for line in text.lines() {
        let l = line.trim();
        if let Some(rest) = l.strip_prefix("Duration: ") {
            let t = rest.split(',').next().unwrap_or("");
            let parts: Vec<f64> = t.split(':').filter_map(|x| x.trim().parse().ok()).collect();
            if parts.len() == 3 {
                p.duration_s = Some(parts[0] * 3600.0 + parts[1] * 60.0 + parts[2]);
            }
        }
        if l.starts_with("Stream #") && l.contains("Video:") && !p.has_video {
            if l.contains("(attached pic)") {
                continue;
            }
            p.has_video = true;
            let after = l.split("Video:").nth(1).unwrap_or("");
            codec = after
                .split_whitespace()
                .next()
                .map(|c| c.trim_end_matches(',').to_string());
            for tok in after.split([',', ' ']) {
                if let Some((w, h)) = tok.split_once('x') {
                    if let (Ok(w), Ok(h)) = (w.parse::<u32>(), h.parse::<u32>()) {
                        if w > 0 && h > 0 && p.width == 0 {
                            p.width = w;
                            p.height = h;
                        }
                    }
                }
            }
            for part in after.split(',') {
                let part = part.trim();
                if let Some(f) = part.strip_suffix(" fps") {
                    p.fps = f.trim().parse().unwrap_or(0.0);
                } else if let Some(f) = part.strip_suffix(" tbr") {
                    if p.fps == 0.0 {
                        p.fps = f.trim().trim_end_matches('k').parse().unwrap_or(0.0);
                    }
                }
            }
        }
        if l.starts_with("Stream #") && l.contains("Audio:") {
            p.has_audio = true;
        }
        if l.starts_with("alpha_mode") && l.ends_with(": 1") {
            p.vpx_alpha = match codec.as_deref() {
                Some("vp9") => Some("libvpx-vp9"),
                Some("vp8") => Some("libvpx"),
                _ => None,
            };
        }
    }
    if p.fps <= 0.0 || p.fps > 1000.0 {
        p.fps = 30.0;
    }
    p
}

/// ffmpeg_source settings (same keys as OBS).
#[derive(Clone, Debug, PartialEq)]
pub struct MediaSettings {
    pub input: String,
    pub local: bool,
    pub looping: bool,
    pub hw_decode: bool,
    pub clear_on_end: bool,
    pub speed_percent: i64,
}

impl MediaSettings {
    pub fn from_obs(s: &Map<String, Value>) -> Self {
        let b = |k: &str, d: bool| s.get(k).and_then(|v| v.as_bool()).unwrap_or(d);
        let local = b("is_local_file", true);
        let input = if local {
            s.get("local_file").and_then(|v| v.as_str()).unwrap_or("")
        } else {
            s.get("input").and_then(|v| v.as_str()).unwrap_or("")
        }
        .to_string();
        Self {
            input,
            local,
            looping: b("looping", false),
            hw_decode: b("hw_decode", false),
            clear_on_end: b("clear_on_media_end", true),
            speed_percent: s
                .get("speed_percent")
                .and_then(|v| v.as_i64())
                .unwrap_or(100)
                .clamp(1, 200),
        }
    }
}

/// atempo only accepts 0.5..2.0 per instance: chain them.
fn atempo(speed: f64) -> String {
    let mut s = speed;
    let mut parts = Vec::new();
    while s < 0.5 {
        parts.push("atempo=0.5".to_string());
        s /= 0.5;
    }
    while s > 2.0 {
        parts.push("atempo=2.0".to_string());
        s /= 2.0;
    }
    parts.push(format!("atempo={s:.4}"));
    parts.join(",")
}

/// ffmpeg arguments for one of the two decode processes.
pub fn decode_args(m: &MediaSettings, info: &ProbeInfo, video: bool, start_s: f64) -> Vec<String> {
    let mut a: Vec<String> = ["-hide_banner", "-loglevel", "error", "-nostdin"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    if start_s > 0.0 {
        a.extend(["-ss".into(), format!("{start_s:.3}")]);
    }
    if m.local {
        a.push("-re".into());
        if m.looping {
            a.extend(["-stream_loop".into(), "-1".into()]);
        }
    }
    if video {
        if let Some(dec) = info.vpx_alpha {
            a.extend(["-c:v".into(), dec.into()]);
        } else if m.hw_decode {
            a.extend(["-hwaccel".into(), "auto".into()]);
        }
    }
    a.extend(["-i".into(), m.input.clone()]);
    let speed = m.speed_percent as f64 / 100.0;
    if video {
        a.extend(["-an".into(), "-sn".into(), "-map".into(), "0:v:0".into()]);
        if (speed - 1.0).abs() > 1e-3 {
            a.extend(["-vf".into(), format!("setpts=PTS/{speed:.4}")]);
        }
        a.extend(
            ["-f", "rawvideo", "-pix_fmt", "bgra", "pipe:1"]
                .iter()
                .map(|s| s.to_string()),
        );
    } else {
        a.extend(["-vn".into(), "-sn".into(), "-map".into(), "0:a:0".into()]);
        if (speed - 1.0).abs() > 1e-3 {
            a.extend(["-af".into(), atempo(speed)]);
        }
        a.extend([
            "-f".into(),
            "f32le".into(),
            "-ac".into(),
            AUDIO_CHANNELS.to_string(),
            "-ar".into(),
            AUDIO_RATE.to_string(),
            "pipe:1".into(),
        ]);
    }
    a
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaState {
    Opening,
    Playing,
    Paused,
    Stopped,
    Ended,
    Error,
}

#[derive(Default)]
pub struct FrameBuf {
    pub data: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub serial: u64,
}

pub struct Player {
    pub name: String,
    ffmpeg: PathBuf,
    settings: MediaSettings,
    info: Mutex<Option<ProbeInfo>>,
    pub frame: Mutex<FrameBuf>,
    state: Mutex<MediaState>,
    /// Playback position in seconds (frames delivered / fps).
    position: Mutex<f64>,
    children: Mutex<Vec<Child>>,
    generation: AtomicU64,
    audio_sink: Mutex<Option<MediaAudioSink>>,
    /// Bumped whenever a new audio sink is needed (new playback session).
    pub audio_generation: AtomicU64,
}

fn registry() -> &'static Mutex<HashMap<String, Weak<Player>>> {
    static R: OnceLock<Mutex<HashMap<String, Weak<Player>>>> = OnceLock::new();
    R.get_or_init(Default::default)
}

/// The player of a media source currently being shown (for audio + controls).
pub fn player(name: &str) -> Option<Arc<Player>> {
    registry().lock().get(name).and_then(|w| w.upgrade())
}

impl Player {
    pub fn open(name: &str, settings: &Map<String, Value>) -> Arc<Self> {
        Self::open_with(name, MediaSettings::from_obs(settings), find_ffmpeg())
    }

    pub fn open_with(name: &str, settings: MediaSettings, ffmpeg: PathBuf) -> Arc<Self> {
        let p = Arc::new(Self {
            name: name.to_string(),
            ffmpeg,
            settings,
            info: Mutex::new(None),
            frame: Mutex::new(FrameBuf::default()),
            state: Mutex::new(MediaState::Opening),
            position: Mutex::new(0.0),
            children: Mutex::new(Vec::new()),
            generation: AtomicU64::new(0),
            audio_sink: Mutex::new(None),
            audio_generation: AtomicU64::new(0),
        });
        registry()
            .lock()
            .insert(name.to_string(), Arc::downgrade(&p));
        if p.settings.input.is_empty() {
            *p.state.lock() = MediaState::Stopped;
            return p;
        }
        let w = Arc::downgrade(&p);
        std::thread::Builder::new()
            .name("media: probe".into())
            .spawn(move || {
                let Some(p) = w.upgrade() else { return };
                let info = probe(&p.ffmpeg, &p.settings.input);
                log::info!("media '{}': {:?}", p.name, info);
                if !info.has_video && !info.has_audio {
                    *p.state.lock() = MediaState::Error;
                    return;
                }
                *p.info.lock() = Some(info);
                p.start_at(0.0);
            })
            .ok();
        p
    }

    pub fn state(&self) -> MediaState {
        *self.state.lock()
    }

    pub fn has_audio(&self) -> bool {
        self.info
            .lock()
            .as_ref()
            .map(|i| i.has_audio)
            .unwrap_or(false)
    }

    pub fn duration_s(&self) -> Option<f64> {
        self.info.lock().as_ref().and_then(|i| i.duration_s)
    }

    pub fn position_s(&self) -> f64 {
        *self.position.lock()
    }

    pub fn set_audio_sink(&self, sink: MediaAudioSink) {
        *self.audio_sink.lock() = Some(sink);
    }

    /// OBS media controls: "play", "pause", "stop", "restart".
    pub fn control(self: &Arc<Self>, action: &str) {
        if self.info.lock().is_none() {
            return;
        }
        match action {
            "play" => match self.state() {
                MediaState::Paused => self.start_at(self.position_s()),
                MediaState::Stopped | MediaState::Ended => self.start_at(0.0),
                _ => {}
            },
            "pause" => {
                if self.state() == MediaState::Playing {
                    self.kill();
                    *self.state.lock() = MediaState::Paused;
                }
            }
            "stop" => {
                self.kill();
                *self.position.lock() = 0.0;
                *self.state.lock() = MediaState::Stopped;
                let mut f = self.frame.lock();
                f.data = Vec::new();
                f.width = 0;
                f.serial += 1;
            }
            "restart" => self.start_at(0.0),
            a if a.starts_with("seek:") => {
                let t = a[5..].parse::<f64>().unwrap_or(0.0).max(0.0);
                if self.state() == MediaState::Playing {
                    self.start_at(t);
                } else {
                    *self.position.lock() = t;
                }
            }
            _ => {}
        }
    }

    fn kill(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        for mut c in self.children.lock().drain(..) {
            let _ = c.kill();
            let _ = c.wait();
        }
    }

    fn spawn(&self, args: &[String]) -> Option<Child> {
        let mut cmd = Command::new(&self.ffmpeg);
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        match cmd.spawn() {
            Ok(c) => Some(c),
            Err(e) => {
                log::warn!("media '{}': cannot start ffmpeg: {e}", self.name);
                None
            }
        }
    }

    fn start_at(self: &Arc<Self>, pos: f64) {
        self.kill();
        let Some(info) = self.info.lock().clone() else {
            return;
        };
        let gen = self.generation.load(Ordering::SeqCst);
        let duration = info.duration_s.unwrap_or(0.0);
        let pos = if duration > 0.0 && pos >= duration {
            0.0
        } else {
            pos
        };
        *self.position.lock() = pos;
        *self.state.lock() = MediaState::Playing;
        let mut readers = 0;
        if info.has_video && info.width > 0 {
            if let Some(mut child) = self.spawn(&decode_args(&self.settings, &info, true, pos)) {
                let out = child.stdout.take();
                self.children.lock().push(child);
                if let Some(mut out) = out {
                    readers += 1;
                    let w = Arc::downgrade(self);
                    let (fw, fh, fps) = (info.width, info.height, info.fps);
                    std::thread::Builder::new()
                        .name("media: video".into())
                        .spawn(move || {
                            let size = (fw * fh * 4) as usize;
                            let mut buf = vec![0u8; size];
                            loop {
                                if out.read_exact(&mut buf).is_err() {
                                    break;
                                }
                                let Some(p) = w.upgrade() else { return };
                                if p.generation.load(Ordering::SeqCst) != gen {
                                    return;
                                }
                                {
                                    let mut f = p.frame.lock();
                                    std::mem::swap(&mut f.data, &mut buf);
                                    f.width = fw;
                                    f.height = fh;
                                    f.serial += 1;
                                }
                                if buf.len() != size {
                                    buf = vec![0u8; size];
                                }
                                let mut pos = p.position.lock();
                                *pos += 1.0 / fps;
                                if p.settings.looping && duration > 0.0 && *pos >= duration {
                                    *pos -= duration;
                                }
                            }
                            if let Some(p) = w.upgrade() {
                                p.finished(gen);
                            }
                        })
                        .ok();
                }
            }
        }
        if info.has_audio {
            if let Some(mut child) = self.spawn(&decode_args(&self.settings, &info, false, pos)) {
                let out = child.stdout.take();
                self.children.lock().push(child);
                self.audio_generation.fetch_add(1, Ordering::SeqCst);
                if let Some(mut out) = out {
                    readers += 1;
                    let w = Arc::downgrade(self);
                    let only_audio = !(info.has_video && info.width > 0);
                    std::thread::Builder::new()
                        .name("media: audio".into())
                        .spawn(move || {
                            const FRAMES: usize = 1024;
                            let mut raw = vec![0u8; FRAMES * AUDIO_CHANNELS * 4];
                            let mut planes = vec![vec![0f32; FRAMES]; AUDIO_CHANNELS];
                            loop {
                                if out.read_exact(&mut raw).is_err() {
                                    break;
                                }
                                let Some(p) = w.upgrade() else { return };
                                if p.generation.load(Ordering::SeqCst) != gen {
                                    return;
                                }
                                for (i, s) in raw.chunks_exact(4).enumerate() {
                                    planes[i % AUDIO_CHANNELS][i / AUDIO_CHANNELS] =
                                        f32::from_le_bytes([s[0], s[1], s[2], s[3]]);
                                }
                                let refs: Vec<&[f32]> =
                                    planes.iter().map(|v| v.as_slice()).collect();
                                let ts = now_ns().saturating_sub(
                                    FRAMES as u64 * 1_000_000_000 / AUDIO_RATE as u64,
                                );
                                if let Some(sink) = p.audio_sink.lock().as_mut() {
                                    sink(ts, AUDIO_RATE, &refs);
                                }
                                if only_audio {
                                    *p.position.lock() += FRAMES as f64 / AUDIO_RATE as f64;
                                }
                            }
                            if only_audio {
                                if let Some(p) = w.upgrade() {
                                    p.finished(gen);
                                }
                            }
                        })
                        .ok();
                }
            }
        }
        if readers == 0 {
            *self.state.lock() = MediaState::Error;
        }
    }

    /// End of stream of the session `gen`.
    fn finished(&self, gen: u64) {
        if self.generation.load(Ordering::SeqCst) != gen {
            return;
        }
        let mut st = self.state.lock();
        if *st == MediaState::Playing {
            *st = MediaState::Ended;
            if self.settings.clear_on_end {
                let mut f = self.frame.lock();
                f.data = Vec::new();
                f.width = 0;
                f.serial += 1;
            }
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.kill();
        let mut r = registry().lock();
        if r.get(&self.name)
            .map(|w| w.strong_count() == 0)
            .unwrap_or(false)
        {
            r.remove(&self.name);
        }
    }
}

/// `probe` with a cache (stingers are probed when a transition starts).
pub fn probe_cached(input: &str) -> ProbeInfo {
    static CACHE: OnceLock<Mutex<HashMap<String, ProbeInfo>>> = OnceLock::new();
    let c = CACHE.get_or_init(Default::default);
    if let Some(p) = c.lock().get(input) {
        return p.clone();
    }
    let p = probe(&find_ffmpeg(), input);
    c.lock().insert(input.to_string(), p.clone());
    p
}

/// Run `ffmpeg -i input` and parse the stream list.
pub fn probe(ffmpeg: &std::path::Path, input: &str) -> ProbeInfo {
    let mut cmd = Command::new(ffmpeg);
    cmd.args(["-hide_banner", "-nostdin", "-i", input])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    match cmd.output() {
        Ok(o) => parse_probe(&String::from_utf8_lossy(&o.stderr)),
        Err(e) => {
            log::warn!("media: ffmpeg probe failed: {e}");
            ProbeInfo::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROBE: &str = r#"Input #0, mov,mp4,m4a,3gp,3g2,mj2, from 'a.mp4':
  Duration: 00:01:02.50, start: 0.000000, bitrate: 1205 kb/s
  Stream #0:0[0x1](und): Video: h264 (High) (avc1 / 0x31637661), yuv420p(progressive), 1920x1080 [SAR 1:1 DAR 16:9], 1072 kb/s, 29.97 fps, 29.97 tbr, 30k tbn (default)
  Stream #0:1[0x2](und): Audio: aac (LC) (mp4a / 0x6134706D), 48000 Hz, stereo, fltp, 128 kb/s (default)
At least one output file must be specified"#;

    #[test]
    fn parses_ffmpeg_stream_info() {
        let p = parse_probe(PROBE);
        assert_eq!((p.width, p.height), (1920, 1080));
        assert!((p.fps - 29.97).abs() < 1e-6);
        assert!(p.has_video && p.has_audio);
        assert_eq!(p.duration_s, Some(62.5));
        let webm = "  Stream #0:0: Video: vp9 (Profile 0), yuv420p(tv), 1280x720, SAR 1:1 DAR 16:9, 60 fps, 60 tbr, 1k tbn (default)\n      Metadata:\n        alpha_mode      : 1\n";
        assert_eq!(parse_probe(webm).vpx_alpha, Some("libvpx-vp9"));
    }

    #[test]
    fn args_like_obs_settings() {
        let mut s = Map::new();
        s.insert("local_file".into(), "C:/v/a.mp4".into());
        s.insert("looping".into(), true.into());
        s.insert("speed_percent".into(), 50.into());
        let m = MediaSettings::from_obs(&s);
        let info = parse_probe(PROBE);
        let v = decode_args(&m, &info, true, 0.0).join(" ");
        assert!(v.contains("-re -stream_loop -1 -i C:/v/a.mp4"), "{v}");
        assert!(
            v.contains("setpts=PTS/0.5000") && v.ends_with("-pix_fmt bgra pipe:1"),
            "{v}"
        );
        let a = decode_args(&m, &info, false, 12.5).join(" ");
        assert!(
            a.starts_with("-hide_banner -loglevel error -nostdin -ss 12.500"),
            "{a}"
        );
        assert!(
            a.contains("atempo=0.5000") && a.contains("-f f32le -ac 2 -ar 48000"),
            "{a}"
        );
        assert_eq!(atempo(0.25), "atempo=0.5,atempo=0.5000");
    }

    /// Real decode with the ffmpeg on PATH (skipped if there is none).
    #[test]
    fn plays_a_generated_clip() {
        let ff = find_ffmpeg();
        let dir = std::env::temp_dir().join(format!("obsr-media-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let clip = dir.join("clip.mkv");
        let ok = Command::new(&ff)
            .args([
                "-y",
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=64x48:rate=30:duration=1",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=1",
                "-c:v",
                "ffv1",
                "-c:a",
                "pcm_s16le",
            ])
            .arg(&clip)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !ok {
            eprintln!("ffmpeg not available, skipping");
            return;
        }
        let mut s = Map::new();
        s.insert("local_file".into(), clip.display().to_string().into());
        let samples = Arc::new(AtomicU64::new(0));
        let p = Player::open("clip", &s);
        assert!(player("clip").is_some());
        let t0 = std::time::Instant::now();
        while p.state() == MediaState::Opening && t0.elapsed().as_secs() < 5 {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let s2 = samples.clone();
        p.set_audio_sink(Box::new(move |_, rate, planes| {
            assert_eq!(rate, AUDIO_RATE);
            s2.fetch_add(planes[0].len() as u64, Ordering::Relaxed);
        }));
        while p.state() == MediaState::Playing && t0.elapsed().as_secs() < 8 {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(p.state(), MediaState::Ended);
        // cleared at the end (clear_on_media_end default) after showing ~30 frames
        let f = p.frame.lock();
        assert!(f.serial >= 25, "frames: {}", f.serial);
        assert_eq!(f.width, 0);
        drop(f);
        assert!(
            samples.load(Ordering::Relaxed) > 30_000,
            "{}",
            samples.load(Ordering::Relaxed)
        );
        drop(p);
        assert!(player("clip").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
