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

/// Requested mode, from win-dshow's settings.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Mode {
    pub size: Option<(u32, u32)>,
    /// frame interval in 100 ns; None = highest
    pub interval_100ns: Option<i64>,
    /// win-dshow VideoFormat (0 = any)
    pub format: i64,
    pub flip: bool,
    /// "color_space": 0 default, 601, 709 (others as default)
    pub matrix: i64,
    /// "color_range": 0 default, 1 partial, 2 full
    pub range: i64,
}

/// win-dshow VideoFormat values and the matching Media Foundation subtypes.
pub const VIDEO_FORMATS: &[(i64, &str)] = &[
    (0, "Any"),
    (100, "ARGB"),
    (101, "XRGB"),
    (200, "I420"),
    (201, "NV12"),
    (202, "YV12"),
    (203, "Y800"),
    (204, "P010"),
    (300, "YVYU"),
    (301, "YUY2"),
    (302, "UYVY"),
    (303, "HDYC"),
    (400, "MJPEG"),
    (401, "H264"),
    (402, "HEVC"),
];

fn subtype_of(format: i64) -> Option<GUID> {
    Some(match format {
        100 => MFVideoFormat_ARGB32,
        101 => MFVideoFormat_RGB32,
        200 => MFVideoFormat_I420,
        201 => MFVideoFormat_NV12,
        202 => MFVideoFormat_YV12,
        203 => MFVideoFormat_L8,
        204 => MFVideoFormat_P010,
        300 => MFVideoFormat_YVYU,
        301 => MFVideoFormat_YUY2,
        302 | 303 => MFVideoFormat_UYVY,
        400 => MFVideoFormat_MJPG,
        401 => MFVideoFormat_H264,
        402 => MFVideoFormat_HEVC,
        _ => return None,
    })
}

fn format_of(sub: &GUID) -> i64 {
    VIDEO_FORMATS
        .iter()
        .map(|(f, _)| *f)
        .find(|f| subtype_of(*f).as_ref() == Some(sub))
        .unwrap_or(1)
}

impl Mode {
    /// OBS dshow settings: res_type 1 = custom, "resolution" "WxH",
    /// "frame_interval" (100 ns; -1 = match output FPS, 0 = highest),
    /// "video_format", "flip_vertically", "color_space", "color_range".
    /// `output_interval` is the canvas frame interval for FPS matching.
    pub fn from_settings(s: &serde_json::Map<String, serde_json::Value>) -> Self {
        Self::from_settings_fps(s, 333_333)
    }

    pub fn from_settings_fps(
        s: &serde_json::Map<String, serde_json::Value>,
        output_interval: i64,
    ) -> Self {
        let i = |k: &str| s.get(k).and_then(|v| v.as_i64());
        let mut m = Self {
            flip: s
                .get("flip_vertically")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            matrix: match s
                .get("color_space")
                .and_then(|v| v.as_str())
                .unwrap_or("default")
            {
                "601" => 601,
                "709" => 709,
                _ => 0,
            },
            range: match s
                .get("color_range")
                .and_then(|v| v.as_str())
                .unwrap_or("default")
            {
                "partial" => 1,
                "full" => 2,
                _ => 0,
            },
            ..Self::default()
        };
        if i("res_type").unwrap_or(0) != 1 {
            return m;
        }
        m.size = s
            .get("resolution")
            .and_then(|v| v.as_str())
            .and_then(|r| r.split_once('x'))
            .and_then(|(w, h)| Some((w.trim().parse().ok()?, h.trim().parse().ok()?)));
        m.interval_100ns = match i("frame_interval").unwrap_or(-1) {
            -1 => Some(output_interval),
            v if v > 0 => Some(v),
            _ => None,
        };
        m.format = i("video_format").unwrap_or(0);
        m
    }
}

/// A native mode a device offers: (width, height, interval 100 ns, format).
#[derive(Clone, Debug, PartialEq)]
pub struct DeviceMode {
    pub width: u32,
    pub height: u32,
    pub interval_100ns: i64,
    pub format: i64,
}

fn pick_activate(id: &str) -> windows::core::Result<IMFActivate> {
    let (name, path) = id.split_once(':').unwrap_or((id, ""));
    let list = activates()?;
    let i = list
        .iter()
        .position(|a| {
            !path.is_empty()
                && string(a, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK)
                    .eq_ignore_ascii_case(path)
        })
        .or_else(|| {
            list.iter()
                .position(|a| string(a, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME) == name)
        })
        .ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_INVALIDARG))?;
    Ok(list[i].clone())
}

fn native_modes(reader: &IMFSourceReader) -> Vec<(DeviceMode, IMFMediaType)> {
    let stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
    let mut out = Vec::new();
    let mut i = 0;
    unsafe {
        while let Ok(t) = reader.GetNativeMediaType(stream, i) {
            i += 1;
            let sz = t.GetUINT64(&MF_MT_FRAME_SIZE).unwrap_or(0);
            let fr = t.GetUINT64(&MF_MT_FRAME_RATE).unwrap_or(0);
            let (n, d) = ((fr >> 32) as i64, (fr as u32).max(1) as i64);
            let sub = t.GetGUID(&MF_MT_SUBTYPE).unwrap_or_default();
            out.push((
                DeviceMode {
                    width: (sz >> 32) as u32,
                    height: sz as u32,
                    interval_100ns: if n > 0 { 10_000_000 * d / n } else { 0 },
                    format: format_of(&sub),
                },
                t,
            ));
        }
    }
    out
}

/// Modes a device offers (for the Resolution / FPS / Video Format lists).
pub fn device_modes(id: &str) -> Vec<DeviceMode> {
    startup();
    (|| -> windows::core::Result<Vec<DeviceMode>> {
        let a = pick_activate(id)?;
        unsafe {
            let src: IMFMediaSource = a.ActivateObject()?;
            let reader = MFCreateSourceReaderFromMediaSource(&src, None)?;
            let m = native_modes(&reader).into_iter().map(|(m, _)| m).collect();
            let _ = src.Shutdown();
            Ok(m)
        }
    })()
    .unwrap_or_default()
}

/// Pick the native mode closest to the request (exact size and format when
/// given, then nearest frame interval / highest fps).
pub fn best_mode(modes: &[DeviceMode], mode: &Mode) -> Option<usize> {
    let mut best: Option<(i64, usize)> = None;
    for (i, m) in modes.iter().enumerate() {
        if let Some(s) = mode.size {
            if s != (m.width, m.height) {
                continue;
            }
        }
        if mode.format != 0 && mode.format != m.format {
            continue;
        }
        let interval = if m.interval_100ns > 0 {
            m.interval_100ns
        } else {
            i64::MAX / 4
        };
        let score = match mode.interval_100ns {
            Some(want) => (interval - want).abs(),
            None => interval,
        };
        if best.map(|(b, _)| score < b).unwrap_or(true) {
            best = Some((score, i));
        }
    }
    best.map(|(_, i)| i)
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
    let pick = pick_activate(id)?;
    unsafe {
        let src: IMFMediaSource = pick.ActivateObject()?;
        let mut attr = None;
        MFCreateAttributes(&mut attr, 2)?;
        let attr = attr.unwrap();
        attr.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)?;
        let reader = MFCreateSourceReaderFromMediaSource(&src, &attr)?;
        let stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
        // pick the native type matching the requested resolution / fps / format
        if mode.size.is_some() || mode.interval_100ns.is_some() || mode.format != 0 {
            let natives = native_modes(&reader);
            let list: Vec<DeviceMode> = natives.iter().map(|(m, _)| m.clone()).collect();
            if let Some(i) = best_mode(&list, &mode) {
                let t = &natives[i].1;
                // color space / range override (win-dshow color_space / color_range)
                match mode.matrix {
                    601 => {
                        let _ =
                            t.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT601.0 as u32);
                    }
                    709 => {
                        let _ =
                            t.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32);
                    }
                    _ => {}
                }
                match mode.range {
                    1 => {
                        let _ =
                            t.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32);
                    }
                    2 => {
                        let _ =
                            t.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_0_255.0 as u32);
                    }
                    _ => {}
                }
                let _ = reader.SetCurrentMediaType(stream, None, t);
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
    flip: bool,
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
        let mut bgra = sample_bgra(&sample, &cur, w, h)?;
        if flip {
            // win-dshow "Flip Vertically"
            let row = (w * 4) as usize;
            for y in 0..h as usize / 2 {
                let (a, b) = bgra.split_at_mut((h as usize - 1 - y) * row);
                a[y * row..y * row + row].swap_with_slice(&mut b[..row]);
            }
        }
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
                        if let Err(e) = read_loop(mode.flip, r, &f2, &s2, &st2) {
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

/// win-dshow "Configure Video": the device filter's own property pages
/// (ISpecifyPropertyPages + OleCreatePropertyFrame). Runs on its own STA
/// thread; the dialog is modal to that thread only.
pub fn configure_dialog(device_id: &str) {
    let id = device_id.to_string();
    let _ = std::thread::Builder::new()
        .name("dshow: configure".into())
        .spawn(move || {
            use windows::core::BSTR;
            use windows::core::VARIANT;
            use windows::Win32::Media::DirectShow::*;
            use windows::Win32::System::Com::StructuredStorage::IPropertyBag;
            use windows::Win32::System::Com::*;
            use windows::Win32::System::Ole::ISpecifyPropertyPages;
            use windows::Win32::System::Ole::OleCreatePropertyFrame;
            let (name, path) = id.split_once(':').unwrap_or((&id, ""));
            unsafe {
                let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
                let r = (|| -> windows::core::Result<()> {
                    let de: ICreateDevEnum =
                        CoCreateInstance(&CLSID_SystemDeviceEnum, None, CLSCTX_INPROC_SERVER)?;
                    let mut en = None;
                    de.CreateClassEnumerator(&CLSID_VideoInputDeviceCategory, &mut en, 0)?;
                    let Some(en) = en else { return Ok(()) };
                    let read = |bag: &IPropertyBag, k: &str| -> String {
                        let mut v = VARIANT::default();
                        let key = windows::core::HSTRING::from(k);
                        if bag.Read(&key, &mut v, None).is_ok() {
                            if let Ok(b) = BSTR::try_from(&v) {
                                return b.to_string();
                            }
                        }
                        String::new()
                    };
                    let mut found: Option<IMoniker> = None;
                    let mut first_by_name: Option<IMoniker> = None;
                    loop {
                        let mut m = [None];
                        if en.Next(&mut m, None).is_err() {
                            break;
                        }
                        let Some(m) = m[0].take() else { break };
                        let Ok(bag) = m.BindToStorage::<_, _, IPropertyBag>(None, None) else {
                            continue;
                        };
                        let fname = read(&bag, "FriendlyName");
                        let dpath = read(&bag, "DevicePath");
                        if !path.is_empty() && dpath.eq_ignore_ascii_case(path) {
                            found = Some(m);
                            break;
                        }
                        if fname == name && first_by_name.is_none() {
                            first_by_name = Some(m);
                        }
                    }
                    let Some(m) = found.or(first_by_name) else {
                        return Ok(());
                    };
                    let filter: IBaseFilter = m.BindToObject(None, None)?;
                    let pages: ISpecifyPropertyPages = filter.cast()?;
                    let cauuid = pages.GetPages()?;
                    let unk: windows::core::IUnknown = filter.cast()?;
                    let title = windows::core::HSTRING::from(name);
                    let r = OleCreatePropertyFrame(
                        windows::Win32::Foundation::HWND::default(),
                        0,
                        0,
                        &title,
                        1,
                        &Some(unk),
                        cauuid.cElems,
                        cauuid.pElems,
                        0,
                        0,
                        None,
                    );
                    CoTaskMemFree(Some(cauuid.pElems as _));
                    r
                })();
                if let Err(e) = r {
                    log::warn!("dshow configure '{id}': {e}");
                }
                CoUninitialize();
            }
        });
}
