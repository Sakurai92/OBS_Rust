//! ffmpeg.exe-backed inputs: media source (port of plugins/obs-ffmpeg/
//! obs-ffmpeg-source.c by behaviour) and video capture devices
//! (plugins/win-dshow, via ffmpeg's dshow demuxer).
//!
//! Video is decoded by ffmpeg to BGRA on stdout; the frame size is taken from
//! ffmpeg's "Output #0" stream line on stderr. Audio is a second ffmpeg
//! process writing f32le. MEMORY: only the latest video frame is kept.

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

fn no_window(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let _ = cmd;
}

/// Parse "..., 1920x1080 ..." from an ffmpeg stream description line.
pub fn parse_size(line: &str) -> Option<(u32, u32)> {
    for tok in line.split([',', ' ', '[']) {
        if let Some((a, b)) = tok.split_once('x') {
            if let (Ok(w), Ok(h)) = (a.parse::<u32>(), b.parse::<u32>()) {
                if w > 0 && h > 0 && w <= 16384 && h <= 16384 {
                    return Some((w, h));
                }
            }
        }
    }
    None
}

/// What `ffmpeg -i` says about a file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MediaInfo {
    pub duration_ms: u64,
    pub fps: f64,
    pub vcodec: String,
    /// VP8/VP9 with an alpha side channel (alpha_mode)
    pub alpha: bool,
    pub has_audio: bool,
}

impl MediaInfo {
    pub fn frames(&self) -> u64 {
        (self.duration_ms as f64 * self.fps / 1000.0).round() as u64
    }
    /// Decoder arguments: ffmpeg's native VP8/VP9 decoders drop the alpha
    /// plane (mp_decode_init picks libvpx for these files too).
    pub fn decoder_args(&self) -> Vec<String> {
        match (self.alpha, self.vcodec.as_str()) {
            (true, "vp9") => vec!["-c:v".into(), "libvpx-vp9".into()],
            (true, "vp8") => vec!["-c:v".into(), "libvpx".into()],
            _ => Vec::new(),
        }
    }
}

pub fn parse_media_info(stderr: &str) -> MediaInfo {
    let mut m = MediaInfo::default();
    for l in stderr.lines() {
        let t = l.trim();
        if let Some(d) = t.strip_prefix("Duration:") {
            let d = d.split(',').next().unwrap_or("").trim();
            let p: Vec<f64> = d.split(':').filter_map(|x| x.parse().ok()).collect();
            if let [h, mi, s] = p[..] {
                m.duration_ms = ((h * 3600.0 + mi * 60.0 + s) * 1000.0).round() as u64;
            }
        } else if t.starts_with("Stream #") && t.contains("Video:") && m.vcodec.is_empty() {
            let v = t.split("Video:").nth(1).unwrap_or("").trim();
            m.vcodec = v.split([' ', ',']).next().unwrap_or("").to_string();
            m.fps = v
                .split(',')
                .find_map(|x| x.trim().strip_suffix(" fps").and_then(|n| n.parse().ok()))
                .unwrap_or(0.0);
        } else if t.starts_with("Stream #") && t.contains("Audio:") {
            m.has_audio = true;
        } else if t.to_ascii_lowercase().starts_with("alpha_mode") && t.ends_with('1') {
            m.alpha = true;
        }
    }
    m
}

/// `parse_media_info` of a local file, cached until the file changes.
pub fn probe(path: &str) -> MediaInfo {
    use std::collections::HashMap;
    type Key = (String, Option<std::time::SystemTime>);
    static CACHE: parking_lot::Mutex<Option<HashMap<Key, MediaInfo>>> = parking_lot::Mutex::new(None);
    let key = (path.to_string(), std::fs::metadata(path).and_then(|m| m.modified()).ok());
    if key.1.is_none() {
        return MediaInfo::default();
    }
    if let Some(m) = CACHE.lock().as_ref().and_then(|c| c.get(&key)) {
        return m.clone();
    }
    let mut cmd = Command::new(ffmpeg_path());
    cmd.args(["-hide_banner", "-nostdin", "-i", path]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
    no_window(&mut cmd);
    let info = cmd.output().map(|o| parse_media_info(&String::from_utf8_lossy(&o.stderr))).unwrap_or_default();
    CACHE.lock().get_or_insert_with(HashMap::new).insert(key, info.clone());
    info
}

/// Local WebM / Matroska files may carry VP8/VP9 alpha.
pub fn may_have_alpha(path: &str) -> bool {
    let p = path.to_ascii_lowercase();
    p.ends_with(".webm") || p.ends_with(".mkv")
}

/// Parse `ffmpeg -list_devices true -f dshow -i dummy` output.
pub fn parse_dshow_devices(stderr: &str) -> (Vec<String>, Vec<String>) {
    let (mut video, mut audio) = (Vec::new(), Vec::new());
    for l in stderr.lines() {
        let Some(start) = l.find('"') else { continue };
        let rest = &l[start + 1..];
        let Some(end) = rest.find('"') else { continue };
        let name = rest[..end].to_string();
        if l.contains("Alternative name") {
            continue;
        }
        if l.contains("(video)") {
            video.push(name);
        } else if l.contains("(audio)") {
            audio.push(name);
        }
    }
    (video, audio)
}

pub struct VideoFrame {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

/// A running video decode. `latest()` returns the newest frame and its serial.
pub struct FfmpegVideoIn {
    child: Child,
    frame: Arc<parking_lot::Mutex<Option<VideoFrame>>>,
    serial: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
}

impl FfmpegVideoIn {
    pub fn start(ffmpeg: &Path, input: &[String]) -> std::io::Result<Self> {
        Self::start_vf(ffmpeg, input, None)
    }

    /// With an optional video filter (e.g. deinterlacing).
    pub fn start_vf(ffmpeg: &Path, input: &[String], vf: Option<&str>) -> std::io::Result<Self> {
        let (input, _, sub) = split_marks(input);
        // subtitles are burnt in after any other video filter
        let vf_all = match (vf, sub.as_deref()) {
            (Some(a), Some(b)) => Some(format!("{a},{b}")),
            (Some(a), None) => Some(a.to_string()),
            (None, Some(b)) => Some(b.to_string()),
            (None, None) => None,
        };
        let vf = vf_all.as_deref();
        let mut cmd = Command::new(ffmpeg);
        cmd.args(["-hide_banner", "-loglevel", "info", "-nostdin"])
            .args(&input)
            .args(["-map", "0:v:0"]);
        if let Some(vf) = vf {
            cmd.args(["-vf", vf]);
        }
        cmd.args(["-f", "rawvideo", "-pix_fmt", "bgra", "pipe:1"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        no_window(&mut cmd);
        let mut child = cmd.spawn()?;
        let frame = Arc::new(parking_lot::Mutex::new(None::<VideoFrame>));
        let serial = Arc::new(AtomicU64::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let size = Arc::new(parking_lot::Mutex::new(None::<(u32, u32)>));
        if let Some(err) = child.stderr.take() {
            let size = size.clone();
            std::thread::spawn(move || {
                let mut in_output = false;
                for l in BufReader::new(err).lines().map_while(Result::ok) {
                    if l.starts_with("Output #0") {
                        in_output = true;
                    }
                    if in_output && l.contains("Video:") {
                        if let Some(s) = parse_size(l.split("Video:").nth(1).unwrap_or("")) {
                            *size.lock() = Some(s);
                        }
                    }
                    if l.contains("rror") {
                        log::warn!("ffmpeg in: {l}");
                    }
                }
            });
        }
        if let Some(mut out) = child.stdout.take() {
            let (f2, s2, st2) = (frame.clone(), serial.clone(), stop.clone());
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                while !st2.load(Ordering::Relaxed) {
                    let Some((w, h)) = *size.lock() else {
                        std::thread::sleep(std::time::Duration::from_millis(5));
                        continue;
                    };
                    buf.resize((w * h * 4) as usize, 0);
                    if out.read_exact(&mut buf).is_err() {
                        break;
                    }
                    let mut g = f2.lock();
                    match g.as_mut() {
                        Some(f) if f.width == w && f.height == h => f.bgra.copy_from_slice(&buf),
                        _ => {
                            *g = Some(VideoFrame {
                                width: w,
                                height: h,
                                bgra: buf.clone(),
                            })
                        }
                    }
                    s2.fetch_add(1, Ordering::Relaxed);
                }
            });
        }
        Ok(Self {
            child,
            frame,
            serial,
            stop,
        })
    }

    pub fn serial(&self) -> u64 {
        self.serial.load(Ordering::Relaxed)
    }
    pub fn with_frame<R>(&self, f: impl FnOnce(&VideoFrame) -> R) -> Option<R> {
        self.frame.lock().as_ref().map(f)
    }
    pub fn finished(&mut self) -> bool {
        self.child.try_wait().ok().flatten().is_some()
    }
}

impl Drop for FfmpegVideoIn {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Marker carrying the audio stream index (vlc-video "Audio Track") among
/// the input arguments.
const TRACK_MARK: &str = "\u{2}atrack=";

/// Marker carrying a subtitle filter (vlc-video "Enable subtitles").
const SUB_MARK: &str = "\u{2}vsub=";

fn split_track(input: &[String]) -> (Vec<String>, u32) {
    let (v, t, _) = split_marks(input);
    (v, t)
}

fn split_marks(input: &[String]) -> (Vec<String>, u32, Option<String>) {
    let mut t = 0;
    let mut sub = None;
    let v = input
        .iter()
        .filter(|a| {
            if let Some(n) = a.strip_prefix(TRACK_MARK) {
                t = n.parse().unwrap_or(0);
                false
            } else if let Some(f) = a.strip_prefix(SUB_MARK) {
                sub = Some(f.to_string());
                false
            } else {
                true
            }
        })
        .cloned()
        .collect();
    (v, t, sub)
}

/// Audio decode: interleaved f32 at `rate`/`channels`, delivered as planar.
pub struct FfmpegAudioIn {
    child: Child,
    stop: Arc<AtomicBool>,
}

impl FfmpegAudioIn {
    pub fn start(
        ffmpeg: &Path,
        input: &[String],
        rate: u32,
        channels: usize,
        mut sink: Box<dyn FnMut(u64, &[&[f32]]) + Send>,
    ) -> std::io::Result<Self> {
        let (input, track) = split_track(input);
        let map = format!("0:a:{track}?");
        let mut cmd = Command::new(ffmpeg);
        cmd.args(["-hide_banner", "-loglevel", "error", "-nostdin"])
            .args(&input)
            .args(["-map", map.as_str(), "-vn", "-f", "f32le"])
            .args([
                "-ar",
                &rate.to_string(),
                "-ac",
                &channels.to_string(),
                "pipe:1",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        no_window(&mut cmd);
        let mut child = cmd.spawn()?;
        let stop = Arc::new(AtomicBool::new(false));
        if let Some(mut out) = child.stdout.take() {
            let st = stop.clone();
            std::thread::spawn(move || {
                let frames = 480usize;
                let mut raw = vec![0u8; frames * channels * 4];
                let mut planes = vec![vec![0f32; frames]; channels];
                while !st.load(Ordering::Relaxed) {
                    if out.read_exact(&mut raw).is_err() {
                        break;
                    }
                    for i in 0..frames {
                        for (ch, p) in planes.iter_mut().enumerate() {
                            let o = (i * channels + ch) * 4;
                            p[i] = f32::from_le_bytes([raw[o], raw[o + 1], raw[o + 2], raw[o + 3]]);
                        }
                    }
                    let ts = crate::clock::now_ns()
                        .saturating_sub(frames as u64 * 1_000_000_000 / rate as u64);
                    let refs: Vec<&[f32]> = planes.iter().map(|p| p.as_slice()).collect();
                    sink(ts, &refs);
                }
            });
        }
        Ok(Self { child, stop })
    }
}

impl Drop for FfmpegAudioIn {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// ffmpeg input arguments for an OBS source, or None if not configured.
pub fn input_args(id: &str, s: &serde_json::Map<String, serde_json::Value>) -> Option<Vec<String>> {
    let st = |k: &str| s.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let b = |k: &str, d: bool| s.get(k).and_then(|v| v.as_bool()).unwrap_or(d);
    match id {
        "ffmpeg_source" => {
            let local = b("is_local_file", true);
            let src = if local { st("local_file") } else { st("input") };
            if src.is_empty() {
                return None;
            }
            let mut a = vec!["-re".to_string()];
            if local && b("looping", false) {
                a.extend(["-stream_loop".into(), "-1".into()]);
            }
            let speed = s
                .get("speed_percent")
                .and_then(|v| v.as_i64())
                .unwrap_or(100);
            if speed != 100 && speed > 0 {
                // -re reads at native rate; speed is approximated with setpts below
                a.extend(["-itsscale".into(), format!("{}", 100.0 / speed as f64)]);
            }
            let alpha = if local && may_have_alpha(&src) { probe(&src).decoder_args() } else { Vec::new() };
            if !alpha.is_empty() {
                a.extend(alpha);
            } else if b("hw_decode", false) {
                a.extend(["-hwaccel".into(), "auto".into()]);
            }
            if !local {
                // ffmpeg_source: input_format, reconnect_delay_sec, buffering_mb
                let fmt = st("input_format");
                if !fmt.trim().is_empty() {
                    a.extend(["-f".into(), fmt.trim().to_string()]);
                }
                if src.to_ascii_lowercase().starts_with("http") {
                    let d = s.get("reconnect_delay_sec").and_then(|v| v.as_i64()).unwrap_or(10);
                    a.extend(["-reconnect".into(), "1".into(), "-reconnect_delay_max".into(), d.to_string()]);
                }
            }
            // "FFmpeg Options": option=value pairs separated by spaces
            for kv in st("ffmpeg_options").split_whitespace() {
                if let Some((k, v)) = kv.split_once('=') {
                    a.extend([format!("-{k}"), v.to_string()]);
                }
            }
            a.extend(["-i".into(), src]);
            Some(a)
        }
        "vlc_source" => {
            // VLC video source playlist through the ffmpeg concat demuxer
            let files = vlc_playlist(s);
            if files.is_empty() {
                return None;
            }
            let mut body = String::from("ffconcat version 1.0\n");
            for f in &files {
                body.push_str(&format!("file '{}'\n", f.replace('\'', "'\\''")));
            }
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            body.hash(&mut h);
            let list = std::env::temp_dir().join(format!("obsr_vlc_{:016x}.txt", h.finish()));
            std::fs::write(&list, &body).ok()?;
            let mut a = vec!["-re".to_string()];
            if b("loop", true) {
                a.extend(["-stream_loop".into(), "-1".into()]);
            }
            if files.iter().any(|f| f.contains("://")) {
                // network items: "Network Caching" (ms) as the demuxer's
                // buffering delay; concat needs the protocols whitelisted
                let ms = s.get("network_caching").and_then(|v| v.as_i64()).unwrap_or(400).clamp(100, 60000);
                a.extend([
                    "-max_delay".into(),
                    (ms * 1000).to_string(),
                    "-protocol_whitelist".into(),
                    "file,http,https,tcp,tls,rtmp,rtsp,rtp,udp,crypto,data".into(),
                ]);
            }
            a.extend([
                "-f".into(),
                "concat".into(),
                "-safe".into(),
                "0".into(),
                "-i".into(),
                list.to_string_lossy().into_owned(),
            ]);
            let track = s.get("track").and_then(|v| v.as_i64()).unwrap_or(1).max(1) - 1;
            if track > 0 {
                a.push(format!("{TRACK_MARK}{track}"));
            }
            // "Enable subtitles" / "Subtitle Track": burn the selected stream
            // in with the subtitles filter (reads the current file)
            if b("subtitle_enable", false) {
                if let Some(f) = files.first().filter(|f| !f.contains("://")) {
                    let si = s.get("subtitle").and_then(|v| v.as_i64()).unwrap_or(1).max(1) - 1;
                    let esc = f.replace('\\', "/").replace(':', "\\:").replace('\'', "\\'");
                    a.push(format!("{SUB_MARK}subtitles='{esc}':si={si}"));
                }
            }
            Some(a)
        }
        "dshow_input" => {
            // OBS stores "Friendly Name:device path"
            let dev = st("video_device_id");
            let name = dev.split(':').next().unwrap_or("").to_string();
            if name.is_empty() {
                return None;
            }
            let mut a: Vec<String> = ["-f", "dshow", "-rtbufsize", "64M"]
                .iter()
                .map(|x| x.to_string())
                .collect();
            if let Some(res) = s
                .get("resolution")
                .and_then(|v| v.as_str())
                .filter(|r| !r.is_empty())
            {
                if s.get("res_type").and_then(|v| v.as_i64()).unwrap_or(0) == 1 {
                    a.extend(["-video_size".into(), res.to_string()]);
                }
            }
            a.extend(["-i".into(), format!("video={name}")]);
            Some(a)
        }
        _ => None,
    }
}

/// Port of obs-source-deinterlace.c modes (source "deinterlace_mode" /
/// "deinterlace_field_order") to ffmpeg filters.
pub fn deinterlace_filter(mode: i64, field_order: i64) -> Option<String> {
    let parity = if field_order == 1 { "bff" } else { "tff" };
    let f = match mode {
        0 => return None,
        1 => "field=type=top".to_string(),            // discard
        2 => format!("yadif=mode=0:parity={parity}"), // retro
        3 => "w3fdif".to_string(),                    // blend
        4 => format!("yadif=mode=1:parity={parity}"), // blend 2x
        5 => format!("yadif=mode=0:parity={parity}"), // linear
        6 => format!("yadif=mode=1:parity={parity}"), // linear 2x
        7 => format!("yadif=mode=0:parity={parity}"), // yadif
        8 => format!("yadif=mode=1:parity={parity}"), // yadif 2x
        _ => return None,
    };
    Some(f)
}

/// Audio input for a dshow device's paired audio (OBS "audio_device_id").
/// Audio device name of a dshow_input (win-dshow): none when the audio is
/// sent to the desktop instead of captured ("audio_output_mode" != 0), the
/// custom device when "use_custom_audio_device", else the video device's own.
pub fn dshow_audio_name(s: &serde_json::Map<String, serde_json::Value>) -> Option<String> {
    let st = |k: &str| s.get(k).and_then(|v| v.as_str()).unwrap_or("");
    if s.get("audio_output_mode")
        .and_then(|v| v.as_i64())
        .unwrap_or(0)
        != 0
    {
        return None;
    }
    // older settings without the flag but with a device chosen: custom
    let custom = s
        .get("use_custom_audio_device")
        .and_then(|v| v.as_bool())
        .unwrap_or(!st("audio_device_id").is_empty());
    let dev = if custom {
        st("audio_device_id")
    } else {
        st("video_device_id")
    };
    let name = dev.split(':').next().unwrap_or("").to_string();
    (!name.is_empty()).then_some(name)
}

#[cfg(test)]
#[test]
fn dshow_audio_choice() {
    let m = |v: serde_json::Value| v.as_object().unwrap().clone();
    let base = serde_json::json!({"video_device_id": "Cam:p", "audio_device_id": "Mic:"});
    assert_eq!(dshow_audio_name(&m(base.clone())).as_deref(), Some("Mic"));
    let mut b = base.clone();
    b["use_custom_audio_device"] = false.into();
    assert_eq!(dshow_audio_name(&m(b.clone())).as_deref(), Some("Cam"));
    b["audio_output_mode"] = 1.into();
    assert_eq!(dshow_audio_name(&m(b)), None);
}

pub fn dshow_audio_args(s: &serde_json::Map<String, serde_json::Value>) -> Option<Vec<String>> {
    let name = dshow_audio_name(s)?;
    Some(vec![
        "-f".into(),
        "dshow".into(),
        "-i".into(),
        format!("audio={name}"),
    ])
}

/// List DirectShow devices via ffmpeg (video, audio names).
pub fn dshow_devices(ffmpeg: &Path) -> (Vec<String>, Vec<String>) {
    let mut cmd = Command::new(ffmpeg);
    cmd.args([
        "-hide_banner",
        "-list_devices",
        "true",
        "-f",
        "dshow",
        "-i",
        "dummy",
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::piped());
    no_window(&mut cmd);
    match cmd.output() {
        Ok(o) => parse_dshow_devices(&String::from_utf8_lossy(&o.stderr)),
        Err(_) => (Vec::new(), Vec::new()),
    }
}

pub fn ffmpeg_path() -> PathBuf {
    crate::ffmpeg_out::find_ffmpeg()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sizes_and_devices() {
        assert_eq!(
            parse_size(" rawvideo (BGRA / 0x41524742), bgra(pc, gbr/unknown/unknown, progressive), 1280x720, q=2-31"),
            Some((1280, 720))
        );
        let (v, a) = parse_dshow_devices(
            "[dshow @ 0] \"HD Webcam\" (video)\n[dshow @ 0]   Alternative name \"@device_pnp\"\n[dshow @ 0] \"Mic (USB)\" (audio)\n",
        );
        assert_eq!(v, vec!["HD Webcam"]);
        assert_eq!(a, vec!["Mic (USB)"]);
    }
}

#[cfg(test)]
mod live_tests {
    use super::*;
    /// Decodes a lavfi test pattern when ffmpeg is available (CI installs it).
    #[test]
    fn decodes_test_pattern() {
        let ff = crate::ffmpeg_out::find_ffmpeg();
        if Command::new(&ff).arg("-version").output().is_err() {
            return;
        }
        let args: Vec<String> = ["-re", "-f", "lavfi", "-i", "testsrc=size=320x240:rate=30"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let v = FfmpegVideoIn::start(&ff, &args).unwrap();
        for _ in 0..100 {
            if v.serial() > 2 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(v.serial() > 2, "no frames");
        assert_eq!(
            v.with_frame(|f| (f.width, f.height, f.bgra.len())),
            Some((320, 240, 320 * 240 * 4))
        );
        let got = Arc::new(AtomicU64::new(0));
        let g2 = got.clone();
        let a_args: Vec<String> = ["-re", "-f", "lavfi", "-i", "sine=frequency=440"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let _a = FfmpegAudioIn::start(
            &ff,
            &a_args,
            48_000,
            2,
            Box::new(move |_, p| {
                assert_eq!(p.len(), 2);
                g2.fetch_add(p[0].len() as u64, Ordering::Relaxed);
            }),
        )
        .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(1500));
        assert!(got.load(Ordering::Relaxed) > 24_000);
    }
}

/// vlc_source "playlist" entries (files or folders) expanded to media files,
/// shuffled when "shuffle" is set (the order is fixed per settings so the
/// restart key stays stable).
pub fn vlc_playlist(s: &serde_json::Map<String, serde_json::Value>) -> Vec<String> {
    const EXT: &[&str] = &[
        "mp4", "mkv", "mov", "avi", "flv", "ts", "m4v", "webm", "wmv", "mpg", "mpeg", "mp3",
        "aac", "ogg", "wav", "flac", "m4a", "opus",
    ];
    let mut out = Vec::new();
    for e in s.get("playlist").and_then(|v| v.as_array()).into_iter().flatten() {
        if e.get("hidden").and_then(|v| v.as_bool()).unwrap_or(false) {
            continue;
        }
        let Some(v) = e.get("value").and_then(|v| v.as_str()) else { continue };
        let p = std::path::Path::new(v);
        if p.is_dir() {
            let mut d: Vec<String> = std::fs::read_dir(p)
                .into_iter()
                .flatten()
                .flatten()
                .map(|f| f.path())
                .filter(|f| {
                    f.extension()
                        .and_then(|x| x.to_str())
                        .is_some_and(|x| EXT.contains(&x.to_ascii_lowercase().as_str()))
                })
                .map(|f| f.to_string_lossy().into_owned())
                .collect();
            d.sort();
            out.extend(d);
        } else if !v.is_empty() {
            out.push(v.to_string());
        }
    }
    if s.get("shuffle").and_then(|v| v.as_bool()).unwrap_or(false) && out.len() > 1 {
        // deterministic shuffle seeded by the list itself
        let mut seed: u64 = out.iter().map(|x| x.len() as u64).sum::<u64>() ^ 0x9e37_79b9_7f4a_7c15;
        for i in (1..out.len()).rev() {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            out.swap(i, (seed % (i as u64 + 1)) as usize);
        }
    }
    out
}
