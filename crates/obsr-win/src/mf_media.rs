//! Media source ("ffmpeg_source") local files decoded in-process with the
//! Media Foundation source reader, paced in real time (OBS: media-playback
//! inside obs-ffmpeg; files MF cannot open still go to ffmpeg.exe).

use crate::ffmpeg_in::VideoFrame;
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicU8, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows::core::{GUID, HSTRING, PROPVARIANT};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

/// obs_media_state values.
pub mod state {
    pub const NONE: u8 = 0;
    pub const PLAYING: u8 = 1;
    pub const OPENING: u8 = 2;
    pub const PAUSED: u8 = 4;
    pub const STOPPED: u8 = 5;
    pub const ENDED: u8 = 6;
    pub const ERROR: u8 = 7;
    pub fn ws_name(s: u8) -> &'static str {
        match s {
            PLAYING => "OBS_MEDIA_STATE_PLAYING",
            OPENING => "OBS_MEDIA_STATE_OPENING",
            PAUSED => "OBS_MEDIA_STATE_PAUSED",
            STOPPED => "OBS_MEDIA_STATE_STOPPED",
            ENDED => "OBS_MEDIA_STATE_ENDED",
            ERROR => "OBS_MEDIA_STATE_ERROR",
            _ => "OBS_MEDIA_STATE_NONE",
        }
    }
}

/// Media controls shared by a source's video and audio readers
/// (obs_source_media_play_pause / stop / restart / set_time).
#[derive(Default)]
pub struct MediaCtl {
    pub state: AtomicU8,
    seek_gen: AtomicU64,
    seek_ms: AtomicI64,
    pub cursor_ms: AtomicI64,
    pub duration_ms: AtomicI64,
    /// set by a slide show: control calls are queued for its state machine
    pub queue: AtomicBool,
    pub cmds: Mutex<Vec<u8>>,
    /// slide show "current_index" / "total_files"
    pub slide: AtomicI64,
    pub slide_total: AtomicI64,
}

/// Queued slide show commands.
pub mod cmd {
    pub const PLAY: u8 = 1;
    pub const PAUSE: u8 = 2;
    pub const STOP: u8 = 3;
    pub const RESTART: u8 = 4;
    pub const NEXT: u8 = 5;
    pub const PREVIOUS: u8 = 6;
}

impl MediaCtl {
    pub fn new() -> Arc<Self> {
        let c = Self::default();
        c.state.store(state::PLAYING, Ordering::Relaxed);
        Arc::new(c)
    }
    pub fn state(&self) -> u8 {
        self.state.load(Ordering::Relaxed)
    }
    pub fn seek(&self, ms: i64) {
        let d = self.duration_ms.load(Ordering::Relaxed);
        let ms = if d > 0 { ms.clamp(0, d) } else { ms.max(0) };
        self.seek_ms.store(ms, Ordering::Relaxed);
        self.cursor_ms.store(ms, Ordering::Relaxed);
        self.seek_gen.fetch_add(1, Ordering::Relaxed);
        if matches!(self.state(), state::ENDED | state::STOPPED) {
            self.state.store(state::PLAYING, Ordering::Relaxed);
        }
    }
    fn queued(&self, c: u8) -> bool {
        if self.queue.load(Ordering::Relaxed) {
            self.cmds.lock().push(c);
            true
        } else {
            false
        }
    }
    /// obs_source_media_next (playlist / slide show)
    pub fn next(&self) {
        self.queued(cmd::NEXT);
    }
    /// obs_source_media_previous
    pub fn previous(&self) {
        self.queued(cmd::PREVIOUS);
    }
    pub fn play_pause(&self, pause: bool) {
        if self.queued(if pause { cmd::PAUSE } else { cmd::PLAY }) {
            return;
        }
        match (self.state(), pause) {
            (state::ENDED | state::STOPPED, false) => self.restart(),
            (state::PLAYING, true) => self.state.store(state::PAUSED, Ordering::Relaxed),
            (state::PAUSED, false) => self.state.store(state::PLAYING, Ordering::Relaxed),
            _ => {}
        }
    }
    pub fn restart(&self) {
        if self.queued(cmd::RESTART) {
            return;
        }
        self.state.store(state::PLAYING, Ordering::Relaxed);
        self.seek(0);
    }
    pub fn stop(&self) {
        if self.queued(cmd::STOP) {
            return;
        }
        self.state.store(state::STOPPED, Ordering::Relaxed);
        self.seek_ms.store(0, Ordering::Relaxed);
        self.cursor_ms.store(0, Ordering::Relaxed);
        self.seek_gen.fetch_add(1, Ordering::Relaxed);
    }
    /// obs-websocket OBS_WEBSOCKET_MEDIA_INPUT_ACTION_*
    pub fn action(&self, a: &str) -> bool {
        match a.trim_start_matches("OBS_WEBSOCKET_MEDIA_INPUT_ACTION_") {
            "PLAY" => self.play_pause(false),
            "PAUSE" => self.play_pause(true),
            "STOP" => self.stop(),
            "RESTART" => self.restart(),
            "NEXT" => self.next(),
            "PREVIOUS" => self.previous(),
            "NONE" => {}
            _ => return false,
        }
        true
    }
}

/// Per-reader view of the controls: applies seeks and waits while paused.
struct Follow {
    ctl: Arc<MediaCtl>,
    gen: u64,
    /// a seek was applied by the last `sync`
    applied: bool,
}

impl Follow {
    fn new(ctl: Arc<MediaCtl>) -> Self {
        let gen = ctl.seek_gen.load(Ordering::Relaxed);
        Self {
            ctl,
            gen,
            applied: false,
        }
    }
    fn seeked(&self) -> bool {
        self.ctl.seek_gen.load(Ordering::Relaxed) != self.gen
    }
    /// Before each read. Returns false when the reader should exit.
    fn sync(&mut self, r: &IMFSourceReader, pace: &mut Pace, stop: &AtomicBool) -> bool {
        self.applied = false;
        loop {
            if stop.load(Ordering::Relaxed) {
                return false;
            }
            if self.seeked() {
                self.gen = self.ctl.seek_gen.load(Ordering::Relaxed);
                let ms = self.ctl.seek_ms.load(Ordering::Relaxed);
                if seek_to(r, ms * 10_000).is_err() {
                    return false;
                }
                pace.reset(ms * 10_000);
                self.applied = true;
            }
            match self.ctl.state() {
                state::PAUSED | state::STOPPED | state::ENDED => {
                    let t0 = Instant::now();
                    std::thread::sleep(Duration::from_millis(10));
                    pace.start += t0.elapsed();
                }
                _ => return true,
            }
        }
    }
}

/// Marker arg for the engine's restart key.
pub const MEDIA_MARK: &str = "\u{3}mfmedia";

/// MF settings for a media source: (path or URL, looping, speed percent),
/// or None when ffmpeg must handle it (protocols Media Foundation lacks).
pub fn media_args(s: &serde_json::Map<String, serde_json::Value>) -> Option<(String, bool, u32)> {
    if std::env::var_os("OBSR_FFMPEG_DECODE").is_some() {
        return None;
    }
    let local = s
        .get("is_local_file")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let speed = s
        .get("speed_percent")
        .and_then(|v| v.as_i64())
        .unwrap_or(100)
        .clamp(1, 200) as u32;
    let looping = s.get("looping").and_then(|v| v.as_bool()).unwrap_or(false);
    let path = if local {
        s.get("local_file").and_then(|v| v.as_str()).unwrap_or("")
    } else {
        let url = s.get("input").and_then(|v| v.as_str()).unwrap_or("");
        let l = url.to_ascii_lowercase();
        // MF scheme handlers: http(s) (progressive, HLS) and RTSP
        if !(l.starts_with("http://") || l.starts_with("https://") || l.starts_with("rtsp://")) {
            return None;
        }
        url
    };
    if path.is_empty() {
        return None;
    }
    // Media Foundation drops the alpha plane of transparent WebM files
    if local && crate::ffmpeg_in::may_have_alpha(path) && crate::ffmpeg_in::probe(path).alpha {
        return None;
    }
    Some((path.to_string(), looping && local, speed))
}

fn startup() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let _ = MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET);
    }
}

fn open(path: &str, video: bool) -> windows::core::Result<IMFSourceReader> {
    unsafe {
        let mut attr = None;
        MFCreateAttributes(&mut attr, 2)?;
        let attr = attr.unwrap();
        attr.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)?;
        let r = MFCreateSourceReaderFromURL(&HSTRING::from(path), &attr)?;
        r.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
        let stream = if video {
            MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32
        } else {
            MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32
        };
        r.SetStreamSelection(stream, true)?;
        Ok(r)
    }
}

fn seek_to(r: &IMFSourceReader, t100: i64) -> windows::core::Result<()> {
    unsafe { r.SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from(t100)) }
}

fn rewind(r: &IMFSourceReader) -> windows::core::Result<()> {
    seek_to(r, 0)
}

fn duration_ms(r: &IMFSourceReader) -> i64 {
    unsafe {
        r.GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)
            .ok()
            .and_then(|v| u64::try_from(&v).ok())
            .map(|d| (d / 10_000) as i64)
            .unwrap_or(0)
    }
}

/// Real-time pacing shared by video and audio: sample time (100 ns, with
/// loop offset) -> wall clock.
struct Pace {
    start: Instant,
    offset: i64,
    last_end: i64,
    /// playback speed, percent
    speed: u32,
}

impl Pace {
    fn new() -> Self {
        Self {
            start: Instant::now(),
            offset: 0,
            last_end: 0,
            speed: 100,
        }
    }
    fn at(&mut self, pts: i64, dur: i64) -> i64 {
        let t = pts + self.offset;
        self.last_end = self.last_end.max(t + dur);
        t
    }
    fn looped(&mut self) {
        self.offset = self.last_end;
    }
    /// After a seek to `pos` (100 ns): that position plays now.
    fn reset(&mut self, pos: i64) {
        self.start = Instant::now();
        self.offset = -pos;
        self.last_end = 0;
    }
    fn wait(&self, t: i64, stop: &AtomicBool) {
        let due =
            self.start + Duration::from_nanos(t.max(0) as u64 * 100 * 100 / self.speed as u64);
        while !stop.load(Ordering::Relaxed) {
            let now = Instant::now();
            if now >= due {
                break;
            }
            std::thread::sleep((due - now).min(Duration::from_millis(20)));
        }
    }
    fn wall_ns(&self, t: i64) -> u64 {
        crate::clock::now_ns()
            .saturating_sub(self.start.elapsed().as_nanos() as u64)
            .saturating_add(t.max(0) as u64 * 100 * 100 / self.speed as u64)
    }
}

/// Spawns the reader thread; waits for the open result so the caller can
/// fall back to ffmpeg.
fn spawn(
    name: &str,
    body: impl FnOnce(&mpsc::Sender<Result<(), String>>) + Send + 'static,
) -> Result<std::thread::JoinHandle<()>, String> {
    let (tx, rx) = mpsc::channel();
    let t = std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            startup();
            body(&tx);
        })
        .map_err(|e| e.to_string())?;
    match rx.recv_timeout(Duration::from_secs(15)) {
        Ok(Ok(())) => Ok(t),
        Ok(Err(e)) => Err(e),
        Err(_) => Err("open timed out".into()),
    }
}

pub struct MfMediaVideo {
    frame: Arc<Mutex<Option<VideoFrame>>>,
    serial: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    done: Arc<AtomicBool>,
}

impl MfMediaVideo {
    pub fn start(
        path: &str,
        looping: bool,
        speed: u32,
        range: i64,
        ctl: Arc<MediaCtl>,
    ) -> Result<Self, String> {
        let frame = Arc::new(Mutex::new(None));
        let serial = Arc::new(AtomicU64::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let done = Arc::new(AtomicBool::new(false));
        let (f2, s2, st2, d2) = (frame.clone(), serial.clone(), stop.clone(), done.clone());
        let p = path.to_string();
        spawn("media: video", move |tx| {
            let r = (|| -> windows::core::Result<_> {
                let r = open(&p, true)?;
                let stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
                let out = unsafe { MFCreateMediaType()? };
                unsafe {
                    // color_range 1 partial / 2 full: override the decoder's
                    // nominal range before RGB conversion
                    if range == 1 || range == 2 {
                        if let Ok(native) = r.GetNativeMediaType(stream, 0) {
                            let v = if range == 1 { MFNominalRange_16_235 } else { MFNominalRange_0_255 };
                            let _ = native.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, v.0 as u32);
                            let _ = r.SetCurrentMediaType(stream, None, &native);
                        }
                    }
                    out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                    out.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
                    if range == 1 || range == 2 {
                        let v = if range == 1 { MFNominalRange_16_235 } else { MFNominalRange_0_255 };
                        let _ = out.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, v.0 as u32);
                    }
                    r.SetCurrentMediaType(stream, None, &out)?;
                }
                Ok(r)
            })();
            let r = match r {
                Ok(r) => {
                    let _ = tx.send(Ok(()));
                    r
                }
                Err(e) => {
                    let _ = tx.send(Err(e.to_string()));
                    d2.store(true, Ordering::Relaxed);
                    return;
                }
            };
            ctl.duration_ms.store(duration_ms(&r), Ordering::Relaxed);
            if let Err(e) = video_loop(&r, looping, speed, &f2, &s2, &st2, Follow::new(ctl.clone()))
            {
                ctl.state.store(state::ERROR, Ordering::Relaxed);
                log::warn!("media '{p}': {e}");
            }
            d2.store(true, Ordering::Relaxed);
        })?;
        Ok(Self {
            frame,
            serial,
            stop,
            done,
        })
    }
    pub fn serial(&self) -> u64 {
        self.serial.load(Ordering::Relaxed)
    }
    pub fn with_frame<R>(&self, f: impl FnOnce(&VideoFrame) -> R) -> Option<R> {
        self.frame.lock().as_ref().map(f)
    }
    pub fn finished(&self) -> bool {
        self.done.load(Ordering::Relaxed)
    }
}

impl Drop for MfMediaVideo {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn video_loop(
    r: &IMFSourceReader,
    looping: bool,
    speed: u32,
    frame: &Mutex<Option<VideoFrame>>,
    serial: &AtomicU64,
    stop: &AtomicBool,
    mut follow: Follow,
) -> windows::core::Result<()> {
    let stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
    let mut cur = unsafe { r.GetCurrentMediaType(stream)? };
    let mut pace = Pace::new();
    pace.speed = speed.max(1);
    while follow.sync(r, &mut pace, stop) {
        let mut flags = 0u32;
        let mut sample = None;
        unsafe { r.ReadSample(stream, 0, None, Some(&mut flags), None, Some(&mut sample))? };
        if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0 {
            cur = unsafe { r.GetCurrentMediaType(stream)? };
        }
        if flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0 {
            break;
        }
        if let Some(s) = sample {
            let sz = unsafe { cur.GetUINT64(&MF_MT_FRAME_SIZE)? };
            let (w, h) = ((sz >> 32) as u32, sz as u32);
            let pts = unsafe { s.GetSampleTime().unwrap_or(0) };
            let dur = unsafe { s.GetSampleDuration().unwrap_or(0) };
            let t = pace.at(pts, dur);
            let bgra = crate::mf_capture::sample_bgra(&s, &cur, w, h)?;
            pace.wait(t, stop);
            if follow.seeked() {
                continue; // stale frame from before a seek
            }
            follow.ctl.cursor_ms.store(pts / 10_000, Ordering::Relaxed);
            *frame.lock() = Some(VideoFrame {
                width: w,
                height: h,
                bgra,
            });
            serial.fetch_add(1, Ordering::Relaxed);
        }
        if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
            if !looping {
                // keep the reader for restart / seek (OBS_MEDIA_STATE_ENDED)
                let _ = follow.ctl.state.compare_exchange(
                    state::PLAYING,
                    state::ENDED,
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                );
                continue;
            }
            rewind(r)?;
            pace.looped();
        }
    }
    Ok(())
}

pub struct MfMediaAudio {
    stop: Arc<AtomicBool>,
}

impl MfMediaAudio {
    pub fn start(
        path: &str,
        looping: bool,
        speed: u32,
        rate: u32,
        channels: usize,
        ctl: Arc<MediaCtl>,
        mut sink: Box<dyn FnMut(u32, u64, &[&[f32]]) + Send>,
    ) -> Result<Self, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let st = stop.clone();
        let p = path.to_string();
        spawn("media: audio", move |tx| {
            let stream = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;
            let r = (|| -> windows::core::Result<_> {
                let r = open(&p, false)?;
                unsafe {
                    let out = MFCreateMediaType()?;
                    out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
                    out.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_Float)?;
                    out.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, rate)?;
                    out.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, channels as u32)?;
                    out.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 32)?;
                    out.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, channels as u32 * 4)?;
                    out.SetUINT32(
                        &MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
                        rate * channels as u32 * 4,
                    )?;
                    r.SetCurrentMediaType(stream, None, &out)?;
                    let cur = r.GetCurrentMediaType(stream)?;
                    if cur.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)? != rate
                        || cur.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)? != channels as u32
                    {
                        return Err(windows::core::Error::from(MF_E_INVALIDMEDIATYPE));
                    }
                }
                Ok(r)
            })();
            let r = match r {
                Ok(r) => {
                    let _ = tx.send(Ok(()));
                    r
                }
                Err(e) => {
                    let _ = tx.send(Err(e.to_string()));
                    return;
                }
            };
            let mut pace = Pace::new();
            pace.speed = speed.max(1);
            // OBS plays faster/slower audio by declaring a scaled sample
            // rate (pitch follows the speed)
            let out_rate = (rate as u64 * pace.speed as u64 / 100) as u32;
            let mut follow = Follow::new(ctl);
            let mut planes: Vec<Vec<f32>> = vec![Vec::new(); channels];
            let mut at_end = false;
            while follow.sync(&r, &mut pace, &st) {
                if at_end {
                    if follow.applied {
                        at_end = false;
                    } else {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    continue;
                }
                let mut flags = 0u32;
                let mut sample = None;
                if unsafe {
                    r.ReadSample(stream, 0, None, Some(&mut flags), None, Some(&mut sample))
                }
                .is_err()
                    || flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0
                {
                    break;
                }
                if let Some(s) = sample {
                    let pts = unsafe { s.GetSampleTime().unwrap_or(0) };
                    let Ok(data) = (unsafe { sample_f32(&s) }) else {
                        break;
                    };
                    let frames = data.len() / channels;
                    let dur = frames as i64 * 10_000_000 / rate as i64;
                    let t = pace.at(pts, dur);
                    for (ch, p) in planes.iter_mut().enumerate() {
                        p.clear();
                        p.extend((0..frames).map(|i| data[i * channels + ch]));
                    }
                    // hand audio over shortly before it is due (like -re)
                    pace.wait(t - 200_000, &st);
                    if follow.seeked() || follow.ctl.state() != state::PLAYING {
                        continue;
                    }
                    let refs: Vec<&[f32]> = planes.iter().map(|p| p.as_slice()).collect();
                    sink(out_rate, pace.wall_ns(t), &refs);
                }
                if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                    if !looping || rewind(&r).is_err() {
                        at_end = true;
                        continue;
                    }
                    pace.looped();
                }
            }
        })?;
        Ok(Self { stop })
    }
}

impl Drop for MfMediaAudio {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

unsafe fn sample_f32(s: &IMFSample) -> windows::core::Result<Vec<f32>> {
    let b = s.ConvertToContiguousBuffer()?;
    let mut p = std::ptr::null_mut();
    let mut len = 0u32;
    b.Lock(&mut p, None, Some(&mut len))?;
    let v = std::slice::from_raw_parts(p as *const f32, len as usize / 4).to_vec();
    b.Unlock()?;
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Encodes a short clip with the MF encoders into MP4 via ffmpeg's copy
    /// mux is not available everywhere, so build a WAV + use the H.264 test
    /// clip only when present; WAV decoding always runs.
    #[test]
    fn decodes_wav_audio_in_realtime() {
        let dir = std::env::temp_dir().join("obsr_mf_media");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("tone.wav");
        let rate = 44100u32;
        let n = rate / 2; // 0.5 s mono s16
        let mut w = Vec::new();
        w.extend(b"RIFF");
        w.extend((36 + n * 2).to_le_bytes());
        w.extend(b"WAVEfmt ");
        w.extend(16u32.to_le_bytes());
        w.extend(1u16.to_le_bytes());
        w.extend(1u16.to_le_bytes());
        w.extend(rate.to_le_bytes());
        w.extend((rate * 2).to_le_bytes());
        w.extend(2u16.to_le_bytes());
        w.extend(16u16.to_le_bytes());
        w.extend(b"data");
        w.extend((n * 2).to_le_bytes());
        for i in 0..n {
            let v = ((i as f32 * 440.0 * 6.283 / rate as f32).sin() * 12000.0) as i16;
            w.extend(v.to_le_bytes());
        }
        std::fs::write(&path, w).unwrap();
        let got = Arc::new(Mutex::new((0usize, 0f32)));
        let g2 = got.clone();
        let t0 = Instant::now();
        let ctl = MediaCtl::new();
        // CI runners can be slow to bring up MF: retry the open
        let mut a = None;
        for _ in 0..3 {
            let g3 = g2.clone();
            match MfMediaAudio::start(
                path.to_str().unwrap(),
                false,
                100,
                48000,
                2,
                ctl.clone(),
                Box::new(move |_, _, planes| {
                    let mut g = g3.lock();
                    g.0 += planes[0].len();
                    g.1 = planes[1].iter().fold(g.1, |m, v| m.max(v.abs()));
                }),
            ) {
                Ok(x) => {
                    a = Some(x);
                    break;
                }
                Err(e) => eprintln!("mf wav open retry: {e:?}"),
            }
        }
        let a = a.expect("mf wav open");
        std::thread::sleep(Duration::from_millis(900));
        let (frames, peak) = *got.lock();
        // restart replays the file
        ctl.restart();
        std::thread::sleep(Duration::from_millis(300));
        let again = got.lock().0 - frames;
        assert!(again > 4800, "after restart {again}");
        ctl.play_pause(true);
        std::thread::sleep(Duration::from_millis(100));
        let p0 = got.lock().0;
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(got.lock().0, p0, "audio while paused");
        drop(a);
        println!("mf wav: {frames} frames, peak {peak}, {:?}", t0.elapsed());
        assert!((20000..=26000).contains(&frames), "frames {frames}");
        assert!(peak > 0.2, "peak {peak}");
    }

    #[test]
    fn media_actions() {
        let c = MediaCtl::new();
        c.duration_ms.store(10_000, Ordering::Relaxed);
        assert!(c.action("OBS_WEBSOCKET_MEDIA_INPUT_ACTION_PAUSE"));
        assert_eq!(c.state(), state::PAUSED);
        c.seek(20_000);
        assert_eq!(c.cursor_ms.load(Ordering::Relaxed), 10_000);
        c.stop();
        assert_eq!(c.state(), state::STOPPED);
        c.play_pause(false);
        assert_eq!(c.state(), state::PLAYING);
        assert!(!c.action("bogus"));
    }

    #[test]
    fn args_for_speed_and_network() {
        let m = |j: &str| media_args(&serde_json::from_str(j).unwrap());
        assert_eq!(
            m(r#"{"local_file":"a.mp4","speed_percent":50,"looping":true}"#),
            Some(("a.mp4".into(), true, 50))
        );
        assert_eq!(
            m(r#"{"is_local_file":false,"input":"https://x/a.m3u8","looping":true}"#),
            Some(("https://x/a.m3u8".into(), false, 100))
        );
        assert_eq!(m(r#"{"is_local_file":false,"input":"srt://x:1"}"#), None);
    }

    #[test]
    fn rejects_missing_file() {
        assert!(MfMediaVideo::start("C:\\nope\\missing.mp4", false, 100, 0, MediaCtl::new()).is_err());
    }
}
