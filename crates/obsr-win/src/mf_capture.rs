//! Video capture devices in-process (win-dshow's "dshow_input" video),
//! read with Media Foundation's source reader instead of an ffmpeg.exe
//! process. Device ids keep OBS' "Friendly Name:device path" form.
//!
//! The source reader converts the camera's native format (NV12, YUY2,
//! MJPEG, ...) to RGB32; frames are handed to the graphics thread as BGRA,
//! the same as the other async sources.

use crate::ffmpeg_in::VideoFrame;
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use windows::core::{Interface, GUID, PWSTR};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED};

#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    pub name: String,
    pub path: String,
}

fn startup() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let _ = MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET);
    }
}

fn string(a: &IMFActivate, key: &GUID) -> String {
    unsafe {
        let mut p = PWSTR::null();
        let mut n = 0u32;
        if a.GetAllocatedString(key, &mut p, &mut n).is_ok() && !p.is_null() {
            let s = p.to_string().unwrap_or_default();
            CoTaskMemFree(Some(p.0 as _));
            return s;
        }
    }
    String::new()
}

fn activates() -> windows::core::Result<Vec<IMFActivate>> {
    startup();
    unsafe {
        let mut attr = None;
        MFCreateAttributes(&mut attr, 1)?;
        let attr = attr.unwrap();
        attr.SetGUID(
            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
        )?;
        let mut arr: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut n = 0u32;
        MFEnumDeviceSources(&attr, &mut arr, &mut n)?;
        let mut out = Vec::new();
        for i in 0..n as usize {
            if let Some(a) = (*arr.add(i)).take() {
                out.push(a);
            }
        }
        CoTaskMemFree(Some(arr as _));
        Ok(out)
    }
}

/// Video capture devices (name, symbolic link).
pub fn devices() -> Vec<Device> {
    activates()
        .unwrap_or_default()
        .iter()
        .map(|a| Device {
            name: string(a, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME),
            path: string(a, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK),
        })
        .collect()
}

/// Requested mode: (width, height, frame interval in 100 ns) or device default.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Mode {
    pub size: Option<(u32, u32)>,
    pub interval_100ns: Option<i64>,
}

impl Mode {
    /// OBS dshow settings: res_type 1 = custom, "resolution" "WxH",
    /// "frame_interval" (100 ns units, -1 = highest/any).
    pub fn from_settings(s: &serde_json::Map<String, serde_json::Value>) -> Self {
        if s.get("res_type").and_then(|v| v.as_i64()).unwrap_or(0) != 1 {
            return Self::default();
        }
        let size = s
            .get("resolution")
            .and_then(|v| v.as_str())
            .and_then(|r| r.split_once('x'))
            .and_then(|(w, h)| Some((w.trim().parse().ok()?, h.trim().parse().ok()?)));
        let interval_100ns = s
            .get("frame_interval")
            .and_then(|v| v.as_i64())
            .filter(|v| *v > 0);
        Self {
            size,
            interval_100ns,
        }
    }
}

pub struct MfVideoIn {
    frame: Arc<Mutex<Option<VideoFrame>>>,
    serial: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    done: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

fn open_reader(id: &str, mode: Mode) -> windows::core::Result<IMFSourceReader> {
    // "Friendly Name:path": match the path, then the name
    let (name, path) = id.split_once(':').unwrap_or((id, ""));
    let list = activates()?;
    let pick = list
        .iter()
        .find(|a| {
            !path.is_empty()
                && string(a, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK)
                    .eq_ignore_ascii_case(path)
        })
        .or_else(|| {
            list.iter()
                .find(|a| string(a, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME) == name)
        })
        .ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_INVALIDARG))?;
    unsafe {
        let src: IMFMediaSource = pick.ActivateObject()?;
        let mut attr = None;
        MFCreateAttributes(&mut attr, 2)?;
        let attr = attr.unwrap();
        attr.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)?;
        let reader = MFCreateSourceReaderFromMediaSource(&src, &attr)?;
        let stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
        // pick the native type matching the requested resolution / fps
        if mode.size.is_some() || mode.interval_100ns.is_some() {
            let mut best: Option<(i64, IMFMediaType)> = None;
            let mut i = 0;
            while let Ok(t) = reader.GetNativeMediaType(stream, i) {
                i += 1;
                let sz = t.GetUINT64(&MF_MT_FRAME_SIZE).unwrap_or(0);
                let (w, h) = ((sz >> 32) as u32, sz as u32);
                if let Some(s) = mode.size {
                    if s != (w, h) {
                        continue;
                    }
                }
                let fr = t.GetUINT64(&MF_MT_FRAME_RATE).unwrap_or(0);
                let (n, d) = ((fr >> 32) as i64, (fr as u32).max(1) as i64);
                let interval = if n > 0 { 10_000_000 * d / n } else { i64::MAX };
                let score = match mode.interval_100ns {
                    Some(want) => (interval - want).abs(),
                    None => interval, // highest fps
                };
                if best.as_ref().map(|(b, _)| score < *b).unwrap_or(true) {
                    best = Some((score, t));
                }
            }
            if let Some((_, t)) = best {
                let _ = reader.SetCurrentMediaType(stream, None, &t);
            }
        }
        let out = MFCreateMediaType()?;
        out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        out.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
        reader.SetCurrentMediaType(stream, None, &out)?;
        Ok(reader)
    }
}

/// RGB32 sample -> tightly packed BGRA (alpha forced to 255).
pub(crate) fn sample_bgra(
    sample: &IMFSample,
    cur: &IMFMediaType,
    w: u32,
    h: u32,
) -> windows::core::Result<Vec<u8>> {
    let buf = unsafe { sample.ConvertToContiguousBuffer()? };
    let row = (w * 4) as usize;
    let mut bgra = vec![0u8; row * h as usize];
    unsafe {
        if let Ok(b2) = buf.cast::<IMF2DBuffer>() {
            let mut p = std::ptr::null_mut();
            let mut pitch = 0i32;
            b2.Lock2D(&mut p, &mut pitch)?;
            for y in 0..h as usize {
                let src = p.offset(y as isize * pitch as isize);
                std::ptr::copy_nonoverlapping(src, bgra.as_mut_ptr().add(y * row), row);
            }
            b2.Unlock2D()?;
        } else {
            // plain buffer: RGB32 is bottom-up by default (MF_MT_DEFAULT_STRIDE < 0)
            let stride = cur
                .GetUINT32(&MF_MT_DEFAULT_STRIDE)
                .map(|s| s as i32)
                .unwrap_or(-(row as i32));
            let mut p = std::ptr::null_mut();
            let mut len = 0u32;
            buf.Lock(&mut p, None, Some(&mut len))?;
            for y in 0..h as usize {
                let sy = if stride < 0 { h as usize - 1 - y } else { y };
                let off = sy * row;
                if off + row <= len as usize {
                    std::ptr::copy_nonoverlapping(p.add(off), bgra.as_mut_ptr().add(y * row), row);
                }
            }
            buf.Unlock()?;
        }
    }
    for px in bgra.chunks_exact_mut(4) {
        px[3] = 255; // RGB32 'X' byte is undefined
    }
    Ok(bgra)
}

fn read_loop(
    reader: IMFSourceReader,
    frame: &Mutex<Option<VideoFrame>>,
    serial: &AtomicU64,
    stop: &AtomicBool,
) -> windows::core::Result<()> {
    let stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
    let cur = unsafe { reader.GetCurrentMediaType(stream)? };
    let sz = unsafe { cur.GetUINT64(&MF_MT_FRAME_SIZE)? };
    let (w, h) = ((sz >> 32) as u32, sz as u32);
    while !stop.load(Ordering::Relaxed) {
        let mut flags = 0u32;
        let mut sample = None;
        unsafe { reader.ReadSample(stream, 0, None, Some(&mut flags), None, Some(&mut sample))? };
        if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0
            || flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0
        {
            break;
        }
        let Some(sample) = sample else { continue };
        let bgra = sample_bgra(&sample, &cur, w, h)?;
        *frame.lock() = Some(VideoFrame {
            width: w,
            height: h,
            bgra,
        });
        serial.fetch_add(1, Ordering::Relaxed);
    }
    Ok(())
}

impl MfVideoIn {
    pub fn start(device_id: &str, mode: Mode) -> Self {
        let frame = Arc::new(Mutex::new(None));
        let serial = Arc::new(AtomicU64::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let done = Arc::new(AtomicBool::new(false));
        let (f2, s2, st2, d2) = (frame.clone(), serial.clone(), stop.clone(), done.clone());
        let id = device_id.to_string();
        let thread = std::thread::Builder::new()
            .name("dshow: video".into())
            .spawn(move || {
                startup();
                match open_reader(&id, mode) {
                    Ok(r) => {
                        if let Err(e) = read_loop(r, &f2, &s2, &st2) {
                            log::warn!("video capture device '{id}': {e}");
                        }
                    }
                    Err(e) => log::warn!("video capture device '{id}' could not be opened: {e}"),
                }
                d2.store(true, Ordering::Relaxed);
            })
            .ok();
        Self {
            frame,
            serial,
            stop,
            done,
            thread,
        }
    }
    pub fn serial(&self) -> u64 {
        self.serial.load(Ordering::Relaxed)
    }
    pub fn with_frame<R>(&self, f: impl FnOnce(&VideoFrame) -> R) -> Option<R> {
        self.frame.lock().as_ref().map(f)
    }
    pub fn finished(&mut self) -> bool {
        self.done.load(Ordering::Relaxed)
    }
}

impl Drop for MfVideoIn {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // ReadSample returns with the next frame; don't block the graphics
        // thread on a camera that stopped delivering
        if let Some(t) = self.thread.take() {
            std::thread::spawn(move || {
                let _ = t.join();
            });
        }
    }
}

/// An async video input: ffmpeg process (media files) or in-process
/// capture device.
pub enum VideoIn {
    Ff(crate::ffmpeg_in::FfmpegVideoIn),
    Mf(MfVideoIn),
    Media(crate::mf_media::MfMediaVideo),
}

impl VideoIn {
    pub fn serial(&self) -> u64 {
        match self {
            Self::Ff(v) => v.serial(),
            Self::Mf(v) => v.serial(),
            Self::Media(v) => v.serial(),
        }
    }
    pub fn with_frame<R>(&self, f: impl FnOnce(&VideoFrame) -> R) -> Option<R> {
        match self {
            Self::Ff(v) => v.with_frame(f),
            Self::Mf(v) => v.with_frame(f),
            Self::Media(v) => v.with_frame(f),
        }
    }
}

/// Marker arg for capture devices in the engine's restart key.
pub const MF_MARK: &str = "\u{3}mf";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_from_obs_settings() {
        let s: serde_json::Map<String, serde_json::Value> = serde_json::from_str(
            r#"{"res_type":1,"resolution":"1280x720","frame_interval":333333}"#,
        )
        .unwrap();
        let m = Mode::from_settings(&s);
        assert_eq!(m.size, Some((1280, 720)));
        assert_eq!(m.interval_100ns, Some(333333));
        assert_eq!(Mode::from_settings(&Default::default()), Mode::default());
    }

    /// Enumerates devices (CI machines have none; just must not fail).
    #[test]
    fn enumerates_without_error() {
        let d = devices();
        eprintln!("video capture devices: {d:?}");
    }
}
