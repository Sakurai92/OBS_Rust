//! Media source ("ffmpeg_source") local files decoded in-process with the
//! Media Foundation source reader, paced in real time (OBS: media-playback
//! inside obs-ffmpeg; files MF cannot open still go to ffmpeg.exe).

use crate::ffmpeg_in::VideoFrame;
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows::core::{GUID, HSTRING, PROPVARIANT};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

/// Marker arg for the engine's restart key.
pub const MEDIA_MARK: &str = "\u{3}mfmedia";

/// MF settings for a media source, or None when ffmpeg must handle it
/// (network input, speed change, deinterlacing).
pub fn media_args(s: &serde_json::Map<String, serde_json::Value>) -> Option<(String, bool)> {
    if !s
        .get("is_local_file")
        .and_then(|v| v.as_bool())
        .unwrap_or(true)
    {
        return None;
    }
    let speed = s
        .get("speed_percent")
        .and_then(|v| v.as_i64())
        .unwrap_or(100);
    if speed != 100 {
        return None;
    }
    let path = s.get("local_file").and_then(|v| v.as_str()).unwrap_or("");
    if path.is_empty() || std::env::var_os("OBSR_FFMPEG_DECODE").is_some() {
        return None;
    }
    let looping = s.get("looping").and_then(|v| v.as_bool()).unwrap_or(false);
    Some((path.to_string(), looping))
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

fn rewind(r: &IMFSourceReader) -> windows::core::Result<()> {
    unsafe { r.SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from(0i64)) }
}

/// Real-time pacing shared by video and audio: sample time (100 ns, with
/// loop offset) -> wall clock.
struct Pace {
    start: Instant,
    offset: i64,
    last_end: i64,
}

impl Pace {
    fn new() -> Self {
        Self {
            start: Instant::now(),
            offset: 0,
            last_end: 0,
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
    fn wait(&self, t: i64, stop: &AtomicBool) {
        let due = self.start + Duration::from_nanos(t.max(0) as u64 * 100);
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
            .saturating_add(t.max(0) as u64 * 100)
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
    match rx.recv_timeout(Duration::from_secs(5)) {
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
    pub fn start(path: &str, looping: bool) -> Result<Self, String> {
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
                    out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                    out.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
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
            if let Err(e) = video_loop(&r, looping, &f2, &s2, &st2) {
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
    frame: &Mutex<Option<VideoFrame>>,
    serial: &AtomicU64,
    stop: &AtomicBool,
) -> windows::core::Result<()> {
    let stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
    let mut cur = unsafe { r.GetCurrentMediaType(stream)? };
    let mut pace = Pace::new();
    while !stop.load(Ordering::Relaxed) {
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
            *frame.lock() = Some(VideoFrame {
                width: w,
                height: h,
                bgra,
            });
            serial.fetch_add(1, Ordering::Relaxed);
        }
        if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
            if !looping {
                break;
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
        rate: u32,
        channels: usize,
        mut sink: Box<dyn FnMut(u64, &[&[f32]]) + Send>,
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
            let mut planes: Vec<Vec<f32>> = vec![Vec::new(); channels];
            while !st.load(Ordering::Relaxed) {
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
                    let refs: Vec<&[f32]> = planes.iter().map(|p| p.as_slice()).collect();
                    sink(pace.wall_ns(t), &refs);
                }
                if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                    if !looping || rewind(&r).is_err() {
                        break;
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
        let a = MfMediaAudio::start(
            path.to_str().unwrap(),
            false,
            48000,
            2,
            Box::new(move |_, planes| {
                let mut g = g2.lock();
                g.0 += planes[0].len();
                g.1 = planes[1].iter().fold(g.1, |m, v| m.max(v.abs()));
            }),
        )
        .expect("mf wav open");
        std::thread::sleep(Duration::from_millis(900));
        drop(a);
        let (frames, peak) = *got.lock();
        println!("mf wav: {frames} frames, peak {peak}, {:?}", t0.elapsed());
        assert!((20000..=26000).contains(&frames), "frames {frames}");
        assert!(peak > 0.2, "peak {peak}");
    }

    #[test]
    fn rejects_missing_file() {
        assert!(MfMediaVideo::start("C:\\nope\\missing.mp4", false).is_err());
    }
}
