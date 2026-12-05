//! In-process encoders through Media Foundation transforms: hardware H.264
//! MFTs (NVENC / QSV / AMF, async model) with the Microsoft software MFT as
//! fallback, and the Microsoft AAC encoder. Like libobs encoders, these run
//! inside the process; only the file mux goes to a helper (obs-ffmpeg-mux).

use windows::core::{Interface, GUID};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED};

pub type Result<T> = windows::core::Result<T>;

#[derive(Clone, Debug)]
pub struct Packet {
    pub data: Vec<u8>,
    /// 100 ns units
    pub pts: i64,
    pub dts: i64,
    pub key: bool,
}

fn startup() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let _ = MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET);
    }
}

fn enum_mft(
    cat: GUID,
    flags: MFT_ENUM_FLAG,
    input: GUID,
    output: GUID,
    major: GUID,
) -> Vec<IMFActivate> {
    let inp = MFT_REGISTER_TYPE_INFO {
        guidMajorType: major,
        guidSubtype: input,
    };
    let out = MFT_REGISTER_TYPE_INFO {
        guidMajorType: major,
        guidSubtype: output,
    };
    let mut pp: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut n = 0u32;
    let mut v = Vec::new();
    unsafe {
        if MFTEnumEx(cat, flags, Some(&inp), Some(&out), &mut pp, &mut n).is_ok() && !pp.is_null() {
            for i in 0..n as usize {
                if let Some(a) = (*pp.add(i)).take() {
                    v.push(a);
                }
            }
            CoTaskMemFree(Some(pp as _));
        }
    }
    v
}

/// Friendly names of the H.264 encoder MFTs (hardware first).
pub fn h264_encoders() -> Vec<(String, bool)> {
    startup();
    let mut out = Vec::new();
    for (flags, hw) in [
        (MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER, true),
        (MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER, false),
    ] {
        for a in enum_mft(
            MFT_CATEGORY_VIDEO_ENCODER,
            flags,
            MFVideoFormat_NV12,
            MFVideoFormat_H264,
            MFMediaType_Video,
        ) {
            let mut p = windows::core::PWSTR::null();
            let mut len = 0;
            let name = unsafe {
                if a.GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut p, &mut len)
                    .is_ok()
                {
                    let s = p.to_string().unwrap_or_default();
                    CoTaskMemFree(Some(p.0 as _));
                    s
                } else {
                    String::new()
                }
            };
            out.push((name, hw));
        }
    }
    out
}

fn set_size(t: &IMFMediaType, key: &GUID, a: u32, b: u32) -> Result<()> {
    unsafe { t.SetUINT64(key, ((a as u64) << 32) | b as u64) }
}

fn sample_from(data: &[u8], time: i64, dur: i64) -> Result<IMFSample> {
    unsafe {
        let buf = MFCreateMemoryBuffer(data.len() as u32)?;
        let mut p = std::ptr::null_mut();
        buf.Lock(&mut p, None, None)?;
        std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
        buf.Unlock()?;
        buf.SetCurrentLength(data.len() as u32)?;
        let s = MFCreateSample()?;
        s.AddBuffer(&buf)?;
        s.SetSampleTime(time)?;
        s.SetSampleDuration(dur)?;
        Ok(s)
    }
}

fn sample_bytes(s: &IMFSample) -> Result<Vec<u8>> {
    unsafe {
        let b = s.ConvertToContiguousBuffer()?;
        let mut p = std::ptr::null_mut();
        let mut len = 0u32;
        b.Lock(&mut p, None, Some(&mut len))?;
        let v = std::slice::from_raw_parts(p, len as usize).to_vec();
        b.Unlock()?;
        Ok(v)
    }
}

/// Shared ProcessInput/ProcessOutput driver for sync and async MFTs.
struct Mft {
    t: IMFTransform,
    events: Option<IMFMediaEventGenerator>,
    need_input: u32,
    out_size: u32,
    provides_samples: bool,
}

impl Mft {
    fn new(t: IMFTransform, is_async: bool) -> Result<Self> {
        let events = if is_async {
            unsafe {
                let attrs = t.GetAttributes()?;
                attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)?;
            }
            Some(t.cast::<IMFMediaEventGenerator>()?)
        } else {
            None
        };
        Ok(Self {
            t,
            events,
            need_input: 0,
            out_size: 0,
            provides_samples: false,
        })
    }

    fn start(&mut self) -> Result<()> {
        unsafe {
            let info = self.t.GetOutputStreamInfo(0)?;
            self.out_size = info.cbSize.max(1 << 20);
            self.provides_samples = info.dwFlags
                & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0)
                    as u32
                != 0;
            self.t
                .ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            self.t
                .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
        }
        Ok(())
    }

    /// Pulls every available output sample.
    fn drain_output(&mut self, out: &mut Vec<IMFSample>) -> Result<()> {
        loop {
            let own = if self.provides_samples {
                None
            } else {
                let buf = unsafe { MFCreateMemoryBuffer(self.out_size)? };
                let s = unsafe { MFCreateSample()? };
                unsafe { s.AddBuffer(&buf)? };
                Some(s)
            };
            let mut db = [MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: 0,
                pSample: std::mem::ManuallyDrop::new(own),
                dwStatus: 0,
                pEvents: std::mem::ManuallyDrop::new(None),
            }];
            let mut status = 0u32;
            let r = unsafe { self.t.ProcessOutput(0, &mut db, &mut status) };
            let sample = unsafe { std::mem::ManuallyDrop::take(&mut db[0].pSample) };
            unsafe { drop(std::mem::ManuallyDrop::take(&mut db[0].pEvents)) };
            match r {
                Ok(()) => {
                    if let Some(s) = sample {
                        out.push(s);
                    }
                    if self.events.is_some() {
                        return Ok(()); // one output per METransformHaveOutput
                    }
                }
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(()),
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => unsafe {
                    let t = self.t.GetOutputAvailableType(0, 0)?;
                    self.t.SetOutputType(0, &t, 0)?;
                },
                Err(e) => return Err(e),
            }
        }
    }

    /// Async: handle queued events; blocks for one event when `wait`.
    fn pump(&mut self, wait: bool, out: &mut Vec<IMFSample>) -> Result<bool> {
        let Some(ev) = self.events.clone() else {
            return Ok(false);
        };
        let flags = if wait {
            MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS(0)
        } else {
            MF_EVENT_FLAG_NO_WAIT
        };
        let e = match unsafe { ev.GetEvent(flags) } {
            Ok(e) => e,
            Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => return Ok(false),
            Err(e) => return Err(e),
        };
        let t = unsafe { e.GetType()? };
        if t == METransformNeedInput.0 as u32 {
            self.need_input += 1;
        } else if t == METransformHaveOutput.0 as u32 {
            self.drain_output(out)?;
        } else if t == METransformDrainComplete.0 as u32 {
            return Ok(false);
        }
        Ok(true)
    }

    fn input(&mut self, s: &IMFSample, out: &mut Vec<IMFSample>) -> Result<()> {
        if self.events.is_some() {
            while self.pump(false, out)? {}
            while self.need_input == 0 {
                self.pump(true, out)?;
            }
            self.need_input -= 1;
            unsafe { self.t.ProcessInput(0, s, 0)? };
            while self.pump(false, out)? {}
        } else {
            unsafe { self.t.ProcessInput(0, s, 0)? };
            self.drain_output(out)?;
        }
        Ok(())
    }

    fn flush(&mut self, out: &mut Vec<IMFSample>) -> Result<()> {
        unsafe {
            self.t.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0)?;
            self.t.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0)?;
        }
        if self.events.is_some() {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while std::time::Instant::now() < deadline {
                let Some(ev) = self.events.clone() else { break };
                let e = match unsafe { ev.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                    Ok(e) => e,
                    Err(_) => {
                        std::thread::sleep(std::time::Duration::from_millis(5));
                        continue;
                    }
                };
                let t = unsafe { e.GetType()? };
                if t == METransformHaveOutput.0 as u32 {
                    self.drain_output(out)?;
                } else if t == METransformDrainComplete.0 as u32 {
                    break;
                }
            }
        } else {
            self.drain_output(out)?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub struct H264Settings {
    pub width: u32,
    pub height: u32,
    pub fps_num: u32,
    pub fps_den: u32,
    pub kbps: u32,
    /// keyframe interval in seconds (0 = auto: 2 s like OBS services)
    pub keyint_sec: u32,
    pub hardware: bool,
    pub codec: obsr_core::flv::VideoCodec,
    /// P010 input, Main10 profile (HEVC only)
    pub ten_bit: bool,
    pub color: obsr_core::color::ColorSpace,
    pub full_range: bool,
    /// texture encoding: D3D11 device manager shared with the renderer
    pub d3d: Option<IMFDXGIDeviceManager>,
}

impl Default for H264Settings {
    fn default() -> Self {
        Self {
            width: 1280,
            height: 720,
            fps_num: 30,
            fps_den: 1,
            kbps: 2500,
            keyint_sec: 2,
            hardware: true,
            codec: obsr_core::flv::VideoCodec::H264,
            ten_bit: false,
            color: obsr_core::color::ColorSpace::Rec709,
            full_range: false,
            d3d: None,
        }
    }
}

/// DXGI device manager for a D3D11 device (MFCreateDXGIDeviceManager).
pub fn device_manager(
    dev: &windows::Win32::Graphics::Direct3D11::ID3D11Device,
) -> Result<IMFDXGIDeviceManager> {
    startup();
    unsafe {
        let mut token = 0u32;
        let mut mgr = None;
        MFCreateDXGIDeviceManager(&mut token, &mut mgr)?;
        let mgr = mgr.ok_or_else(|| windows::core::Error::from(MF_E_UNEXPECTED))?;
        mgr.ResetDevice(dev, token)?;
        Ok(mgr)
    }
}

fn subtypes(s: &H264Settings) -> (GUID, GUID) {
    let inp = if s.ten_bit {
        MFVideoFormat_P010
    } else {
        MFVideoFormat_NV12
    };
    let out = match s.codec {
        obsr_core::flv::VideoCodec::H264 => MFVideoFormat_H264,
        obsr_core::flv::VideoCodec::Hevc => MFVideoFormat_HEVC,
    };
    (inp, out)
}

/// VUI colour description (MF_MT_VIDEO_PRIMARIES etc.).
fn set_color(t: &IMFMediaType, s: &H264Settings) -> Result<()> {
    use obsr_core::color::ColorSpace::*;
    let (prim, tf, mat) = match s.color {
        Rec601 => (
            MFVideoPrimaries_SMPTE170M,
            MFVideoTransFunc_709,
            MFVideoTransferMatrix_BT601,
        ),
        Rec709 => (
            MFVideoPrimaries_BT709,
            MFVideoTransFunc_709,
            MFVideoTransferMatrix_BT709,
        ),
        Srgb => (
            MFVideoPrimaries_BT709,
            MFVideoTransFunc_sRGB,
            MFVideoTransferMatrix_BT709,
        ),
        Pq => (
            MFVideoPrimaries_BT2020,
            MFVideoTransFunc_2084,
            MFVideoTransferMatrix_BT2020_10,
        ),
        Hlg => (
            MFVideoPrimaries_BT2020,
            MFVideoTransFunc_HLG,
            MFVideoTransferMatrix_BT2020_10,
        ),
    };
    unsafe {
        t.SetUINT32(&MF_MT_VIDEO_PRIMARIES, prim.0 as u32)?;
        t.SetUINT32(&MF_MT_TRANSFER_FUNCTION, tf.0 as u32)?;
        t.SetUINT32(&MF_MT_YUV_MATRIX, mat.0 as u32)?;
        t.SetUINT32(
            &MF_MT_VIDEO_NOMINAL_RANGE,
            if s.full_range {
                MFNominalRange_0_255.0
            } else {
                MFNominalRange_16_235.0
            } as u32,
        )?;
    }
    Ok(())
}

pub struct H264Encoder {
    mft: Mft,
    seq_header: Vec<u8>,
    frame_dur: i64,
    pub name: String,
    pub hardware: bool,
    codec: obsr_core::flv::VideoCodec,
}

unsafe impl Send for H264Encoder {}

fn codec_api(t: &IMFTransform, s: &H264Settings) {
    let Ok(api) = t.cast::<ICodecAPI>() else {
        return;
    };
    let gop = s.keyint_sec.max(1).min(10) * s.fps_num / s.fps_den.max(1);
    let set = |g: &GUID, v: u32| unsafe {
        let var = windows::core::VARIANT::from(v);
        let _ = api.SetValue(g, &var);
    };
    set(
        &CODECAPI_AVEncCommonRateControlMode,
        eAVEncCommonRateControlMode_CBR.0 as u32,
    );
    set(&CODECAPI_AVEncCommonMeanBitRate, s.kbps * 1000);
    set(&CODECAPI_AVEncMPVGOPSize, gop.max(1));
    set(&CODECAPI_AVEncMPVDefaultBPictureCount, 0);
    set(&CODECAPI_AVLowLatencyMode, 1);
}

impl H264Encoder {
    pub fn new(s: &H264Settings) -> Result<Self> {
        startup();
        let mut s = s.clone();
        if s.keyint_sec == 0 {
            s.keyint_sec = 2;
        }
        let mut last_err = windows::core::Error::from(MF_E_TOPO_CODEC_NOT_FOUND);
        let tries: &[(MFT_ENUM_FLAG, bool)] = if s.hardware {
            &[
                (MFT_ENUM_FLAG_HARDWARE, true),
                (MFT_ENUM_FLAG_SYNCMFT, false),
            ]
        } else {
            &[(MFT_ENUM_FLAG_SYNCMFT, false)]
        };
        let (sub_in, sub_out) = subtypes(&s);
        for &(flags, hw) in tries {
            for a in enum_mft(
                MFT_CATEGORY_VIDEO_ENCODER,
                flags | MFT_ENUM_FLAG_SORTANDFILTER,
                sub_in,
                sub_out,
                MFMediaType_Video,
            ) {
                match Self::open(&a, &s, hw) {
                    Ok(e) => return Ok(e),
                    Err(e) => {
                        log::warn!("mf h264: {e}");
                        last_err = e;
                        unsafe {
                            let _ = a.ShutdownObject();
                        }
                    }
                }
            }
        }
        Err(last_err)
    }

    fn open(a: &IMFActivate, s: &H264Settings, hw: bool) -> Result<Self> {
        unsafe {
            let t: IMFTransform = a.ActivateObject()?;
            let mut name = String::new();
            let mut p = windows::core::PWSTR::null();
            let mut len = 0;
            if a.GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut p, &mut len)
                .is_ok()
            {
                name = p.to_string().unwrap_or_default();
                CoTaskMemFree(Some(p.0 as _));
            }
            let is_async = hw
                && t.GetAttributes()
                    .and_then(|at| at.GetUINT32(&MF_TRANSFORM_ASYNC))
                    .unwrap_or(0)
                    != 0;
            if let Some(m) = &s.d3d {
                let aware = t
                    .GetAttributes()
                    .and_then(|a| a.GetUINT32(&MF_SA_D3D11_AWARE))
                    .unwrap_or(0);
                if aware == 0 {
                    return Err(windows::core::Error::from(MF_E_UNSUPPORTED_D3D_TYPE));
                }
                t.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, m.as_raw() as usize)?;
            }
            let mut mft = Mft::new(t, is_async)?;
            codec_api(&mft.t, s);
            let (sub_in, sub_out) = subtypes(s);
            let out = MFCreateMediaType()?;
            out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            out.SetGUID(&MF_MT_SUBTYPE, &sub_out)?;
            set_color(&out, s)?;
            out.SetUINT32(&MF_MT_AVG_BITRATE, s.kbps * 1000)?;
            set_size(&out, &MF_MT_FRAME_SIZE, s.width, s.height)?;
            set_size(&out, &MF_MT_FRAME_RATE, s.fps_num, s.fps_den)?;
            set_size(&out, &MF_MT_PIXEL_ASPECT_RATIO, 1, 1)?;
            out.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            let profile = match (s.codec, s.ten_bit) {
                (obsr_core::flv::VideoCodec::H264, _) => eAVEncH264VProfile_High.0 as u32,
                (_, false) => eAVEncH265VProfile_Main_420_8.0 as u32,
                (_, true) => eAVEncH265VProfile_Main_420_10.0 as u32,
            };
            out.SetUINT32(&MF_MT_MPEG2_PROFILE, profile)?;
            mft.t.SetOutputType(0, &out, 0)?;
            let inp = MFCreateMediaType()?;
            inp.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            inp.SetGUID(&MF_MT_SUBTYPE, &sub_in)?;
            set_color(&inp, s)?;
            set_size(&inp, &MF_MT_FRAME_SIZE, s.width, s.height)?;
            set_size(&inp, &MF_MT_FRAME_RATE, s.fps_num, s.fps_den)?;
            set_size(&inp, &MF_MT_PIXEL_ASPECT_RATIO, 1, 1)?;
            inp.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            mft.t.SetInputType(0, &inp, 0)?;
            mft.start()?;
            let seq_header = mft
                .t
                .GetOutputCurrentType(0)
                .ok()
                .and_then(|t| {
                    let n = t.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER).ok()?;
                    let mut v = vec![0u8; n as usize];
                    t.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut v, None).ok()?;
                    Some(v)
                })
                .unwrap_or_default();
            log::info!(
                "mf {:?}: using '{name}' (hardware: {hw}, async: {is_async})",
                s.codec
            );
            Ok(Self {
                mft,
                seq_header,
                frame_dur: 10_000_000i64 * s.fps_den as i64 / s.fps_num.max(1) as i64,
                name,
                hardware: hw,
                codec: s.codec,
            })
        }
    }

    fn packets(&mut self, v: Vec<IMFSample>) -> Result<Vec<Packet>> {
        let mut out = Vec::new();
        for s in v {
            let mut data = sample_bytes(&s)?;
            let pts = unsafe { s.GetSampleTime().unwrap_or(0) };
            let dts = unsafe {
                s.GetUINT64(&MFSampleExtension_DecodeTimestamp)
                    .map(|d| d as i64)
                    .unwrap_or(pts)
            };
            let key = unsafe { s.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) != 0 };
            let has_sps = obsr_core::flv::annexb_nals(&data)
                .iter()
                .any(|n| self.codec.is_sps(n));
            if key && !has_sps && !self.seq_header.is_empty() {
                let mut d = self.seq_header.clone();
                d.extend(data);
                data = d;
            }
            out.push(Packet {
                data,
                pts,
                dts,
                key,
            });
        }
        Ok(out)
    }

    /// Encodes one NV12 / P010 frame (`pts` in 100 ns).
    /// Change the CBR bitrate while encoding (dynamic bitrate).
    pub fn set_bitrate(&mut self, kbps: u32) {
        if let Ok(api) = self.mft.t.cast::<ICodecAPI>() {
            let var = windows::core::VARIANT::from(kbps * 1000);
            unsafe {
                let _ = api.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &var);
            }
        }
    }

    pub fn encode(&mut self, nv12: &[u8], pts: i64, force_key: bool) -> Result<Vec<Packet>> {
        let s = sample_from(nv12, pts, self.frame_dur)?;
        if force_key {
            unsafe {
                let _ = s.SetUINT32(&MFSampleExtension_VideoEncodePictureType, 1);
            }
        }
        let mut v = Vec::new();
        self.mft.input(&s, &mut v)?;
        self.packets(v)
    }

    pub fn flush(&mut self) -> Result<Vec<Packet>> {
        let mut v = Vec::new();
        self.mft.flush(&mut v)?;
        self.packets(v)
    }

    /// Texture encoding (obs_encoder_encode_texture): the frame stays on the
    /// GPU; the encoder reads the NV12 / P010 texture directly.
    pub fn encode_texture(
        &mut self,
        tex: &windows::Win32::Graphics::Direct3D11::ID3D11Texture2D,
        pts: i64,
        force_key: bool,
    ) -> Result<Vec<Packet>> {
        let s = unsafe {
            let buf = MFCreateDXGISurfaceBuffer(
                &windows::Win32::Graphics::Direct3D11::ID3D11Texture2D::IID,
                tex,
                0,
                false,
            )?;
            if let Ok(b2) = buf.cast::<IMF2DBuffer>() {
                let len = b2.GetContiguousLength()?;
                buf.SetCurrentLength(len)?;
            }
            let s = MFCreateSample()?;
            s.AddBuffer(&buf)?;
            s.SetSampleTime(pts)?;
            s.SetSampleDuration(self.frame_dur)?;
            if force_key {
                let _ = s.SetUINT32(&MFSampleExtension_VideoEncodePictureType, 1);
            }
            s
        };
        let mut v = Vec::new();
        self.mft.input(&s, &mut v)?;
        self.packets(v)
    }
}

/// Microsoft AAC encoder MFT; input interleaved s16, output raw AAC frames.
pub struct AacEncoder {
    mft: Mft,
    rate: u32,
    channels: u32,
    samples_in: i64,
}

unsafe impl Send for AacEncoder {}

impl AacEncoder {
    /// `kbps` snaps to the MFT's 96/128/160/192.
    pub fn new(rate: u32, channels: u32, kbps: u32) -> Result<Self> {
        startup();
        let acts = enum_mft(
            MFT_CATEGORY_AUDIO_ENCODER,
            MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER,
            MFAudioFormat_PCM,
            MFAudioFormat_AAC,
            MFMediaType_Audio,
        );
        let a = acts
            .into_iter()
            .next()
            .ok_or_else(|| windows::core::Error::from(MF_E_TOPO_CODEC_NOT_FOUND))?;
        unsafe {
            let t: IMFTransform = a.ActivateObject()?;
            let mut mft = Mft::new(t, false)?;
            let bps = [96u32, 128, 160, 192]
                .into_iter()
                .min_by_key(|b| b.abs_diff(kbps))
                .unwrap()
                * 125;
            let out = MFCreateMediaType()?;
            out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            out.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)?;
            out.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
            out.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, rate)?;
            out.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, channels)?;
            out.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, bps)?;
            out.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0)?;
            let inp = MFCreateMediaType()?;
            inp.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            inp.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
            inp.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
            inp.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, rate)?;
            inp.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, channels)?;
            mft.t.SetInputType(0, &inp, 0)?;
            mft.t.SetOutputType(0, &out, 0)?;
            mft.start()?;
            Ok(Self {
                mft,
                rate,
                channels,
                samples_in: 0,
            })
        }
    }

    pub fn encode(&mut self, pcm: &[i16]) -> Result<Vec<Packet>> {
        let bytes = unsafe { std::slice::from_raw_parts(pcm.as_ptr() as *const u8, pcm.len() * 2) };
        let frames = (pcm.len() as u32 / self.channels) as i64;
        let t = self.samples_in * 10_000_000 / self.rate as i64;
        let dur = frames * 10_000_000 / self.rate as i64;
        self.samples_in += frames;
        let s = sample_from(bytes, t, dur)?;
        let mut v = Vec::new();
        self.mft.input(&s, &mut v)?;
        v.iter()
            .map(|s| {
                let pts = unsafe { s.GetSampleTime().unwrap_or(0) };
                Ok(Packet {
                    data: sample_bytes(s)?,
                    pts,
                    dts: pts,
                    key: true,
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use obsr_core::flv::{tag_bytes, FlvMeta, FlvMuxer};
    use obsr_core::rtmp::FlvReader;

    #[test]
    fn encodes_h264_and_aac_to_flv() {
        let (w, h) = (320u32, 240u32);
        let mut enc = H264Encoder::new(&H264Settings {
            width: w,
            height: h,
            fps_num: 30,
            fps_den: 1,
            kbps: 1000,
            keyint_sec: 1,
            hardware: false,
            ..Default::default()
        })
        .expect("software h264 mft");
        let mut aac = AacEncoder::new(48000, 2, 160).expect("aac mft");
        let mut mux = FlvMuxer::new(FlvMeta {
            codec: obsr_core::flv::VideoCodec::H264,
            bit_depth: 8,
            width: w,
            height: h,
            fps: 30.0,
            video_kbps: 1000,
            audio_kbps: 160,
            sample_rate: 48000,
            channels: 2,
        });
        let mut flv = FlvMuxer::file_header();
        flv.extend(tag_bytes(&mux.metadata()));
        let mut pkts = Vec::new();
        for i in 0..60i64 {
            let mut f = vec![0u8; (w * h * 3 / 2) as usize];
            for (k, p) in f[..(w * h) as usize].iter_mut().enumerate() {
                *p = ((k as i64 + i * 4) % 256) as u8;
            }
            pkts.extend(enc.encode(&f, i * 333_333, i == 0).unwrap());
        }
        pkts.extend(enc.flush().unwrap());
        assert!(!pkts.is_empty(), "no video output");
        assert!(pkts[0].key, "first packet not a keyframe");
        for p in &pkts {
            for t in mux.video(&p.data, p.key, p.dts / 10_000, p.pts / 10_000) {
                flv.extend(tag_bytes(&t));
            }
        }
        let mut apkts = Vec::new();
        for _ in 0..20 {
            let pcm: Vec<i16> = (0..1024 * 2)
                .map(|i| ((i as f32 * 0.05).sin() * 8000.0) as i16)
                .collect();
            apkts.extend(aac.encode(&pcm).unwrap());
        }
        assert!(!apkts.is_empty(), "no aac output");
        for p in &apkts {
            for t in mux.audio(&p.data, p.pts / 10_000) {
                flv.extend(tag_bytes(&t));
            }
        }
        let mut r = FlvReader::new(&flv[..]);
        let mut video = 0;
        let mut audio = 0;
        let mut configs = 0;
        while let Ok(t) = r.next_tag() {
            if t.is_config() && t.typ != 18 {
                configs += 1;
            } else if t.typ == 9 {
                video += 1;
            } else if t.typ == 8 {
                audio += 1;
            }
        }
        println!("mf: {} video {video} audio {audio}", enc.name);
        assert_eq!(configs, 2);
        assert!(video >= 50, "video tags {video}");
        assert!(audio >= 10, "audio tags {audio}");
    }

    #[test]
    fn hevc_main10_when_available() {
        let (w, h) = (320u32, 240u32);
        let Ok(mut enc) = H264Encoder::new(&H264Settings {
            width: w,
            height: h,
            kbps: 1000,
            hardware: false,
            codec: obsr_core::flv::VideoCodec::Hevc,
            ten_bit: true,
            color: obsr_core::color::ColorSpace::Pq,
            ..Default::default()
        }) else {
            println!("no HEVC Main10 encoder MFT on this machine: skipped");
            return;
        };
        let mut pkts = Vec::new();
        for i in 0..30i64 {
            let f = vec![(i * 7) as u8; (w * h * 3) as usize]; // P010: 2 bytes/sample
            pkts.extend(enc.encode(&f, i * 333_333, i == 0).unwrap());
        }
        pkts.extend(enc.flush().unwrap());
        let mut mux = FlvMuxer::new(FlvMeta {
            codec: obsr_core::flv::VideoCodec::Hevc,
            bit_depth: 10,
            width: w,
            height: h,
            fps: 30.0,
            video_kbps: 1000,
            audio_kbps: 160,
            sample_rate: 48000,
            channels: 2,
        });
        let tags: Vec<_> = pkts
            .iter()
            .flat_map(|p| mux.video(&p.data, p.key, p.dts / 10_000, p.pts / 10_000))
            .collect();
        println!(
            "hevc: {} packets, {} tags via {}",
            pkts.len(),
            tags.len(),
            enc.name
        );
        assert!(tags[0].is_config());
        assert!(tags.len() > 10);
    }
}
