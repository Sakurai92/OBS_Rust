//! NVENC with D3D11 texture input — port (by behaviour) of plugins/obs-nvenc
//! (nvenc-d3d11.c / nvenc.c, the "texture" encoder).
//!
//! MEMORY: frames never leave the GPU. The compositor renders straight into an
//! NV12 texture that NVENC reads; only the compressed bitstream (a few KB per
//! frame) reaches the CPU. This removes the raw-frame cache, the staging
//! surfaces and the raw pipe used by the generic ffmpeg path.

use crate::nvenc_sys as sys;
use std::collections::HashMap;
use std::ffi::c_void;
use windows::core::{Interface, PCSTR};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_NV12, DXGI_FORMAT_P010, DXGI_SAMPLE_DESC,
};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryA};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    H264,
    Hevc,
    Av1,
}

impl Codec {
    /// IVF fourcc of the codec (ffmpeg's IVF demuxer maps it to the decoder).
    pub fn fourcc(self) -> &'static str {
        match self {
            Codec::H264 => "H264",
            Codec::Hevc => "HEVC",
            Codec::Av1 => "AV01",
        }
    }
    fn guid(self) -> sys::GUID {
        match self {
            Codec::H264 => guid(
                0x6bc82762,
                0x4e63,
                0x4ca4,
                [0xaa, 0x85, 0x1e, 0x50, 0xf3, 0x21, 0xf6, 0xbf],
            ),
            Codec::Hevc => guid(
                0x790cdc88,
                0x4522,
                0x4d7b,
                [0x94, 0x25, 0xbd, 0xa9, 0x97, 0x5f, 0x76, 0x03],
            ),
            Codec::Av1 => guid(
                0x0a352289,
                0x0aa7,
                0x4759,
                [0x86, 0x2d, 0x5d, 0x15, 0xcd, 0x16, 0xd2, 0x54],
            ),
        }
    }
    fn profile(self) -> sys::GUID {
        match self {
            Codec::H264 => guid(
                0xe7cbc309,
                0x4f7a,
                0x4b89,
                [0xaf, 0x2a, 0xd5, 0x37, 0xc9, 0x2b, 0xe3, 0x10],
            ),
            Codec::Hevc => guid(
                0xb514c39a,
                0xb55b,
                0x40fa,
                [0x87, 0x8f, 0xf1, 0x25, 0x3b, 0x4d, 0xfd, 0xec],
            ),
            Codec::Av1 => guid(
                0x5f2a39f5,
                0xf14e,
                0x4f95,
                [0x9a, 0x9e, 0xb7, 0x6d, 0x56, 0x8f, 0xcf, 0x97],
            ),
        }
    }
}

fn guid(d1: u32, d2: u16, d3: u16, d4: [u8; 8]) -> sys::GUID {
    sys::GUID {
        Data1: d1,
        Data2: d2,
        Data3: d3,
        Data4: d4,
    }
}

/// NV_ENC_PRESET_P1..P7_GUID (OBS default P5 "Slow (Good Quality)")
fn preset_guid(p: u32) -> sys::GUID {
    match p {
        1 => guid(
            0xfc0a8d3e,
            0x45f8,
            0x4cf8,
            [0x80, 0xc7, 0x29, 0x88, 0x71, 0x59, 0x0e, 0xbf],
        ),
        2 => guid(
            0xf581cfb8,
            0x88d6,
            0x4381,
            [0x93, 0xf0, 0xdf, 0x13, 0xf9, 0xc2, 0x7d, 0xab],
        ),
        3 => guid(
            0x36850110,
            0x3a07,
            0x441f,
            [0x94, 0xd5, 0x36, 0x70, 0x63, 0x1f, 0x91, 0xf6],
        ),
        4 => guid(
            0x90a7b826,
            0xdf06,
            0x4862,
            [0xb9, 0xd2, 0xcd, 0x6d, 0x73, 0xa0, 0x86, 0x81],
        ),
        6 => guid(
            0x8e75c279,
            0x6299,
            0x4ab6,
            [0x83, 0x02, 0x0b, 0x21, 0x5a, 0x33, 0x5c, 0xf5],
        ),
        7 => guid(
            0x84848c12,
            0x6f71,
            0x4c13,
            [0x93, 0x1b, 0x53, 0xe2, 0x83, 0xf5, 0x79, 0x74],
        ),
        _ => guid(
            0x21c6e6b4,
            0x297a,
            0x4cba,
            [0x99, 0x8f, 0xb6, 0xcb, 0xde, 0x72, 0xad, 0xe3],
        ),
    }
}

/// NV_ENC_H264_PROFILE_MAIN / BASELINE GUIDs (high comes from Codec::profile)
fn h264_profile_guid(p: &str) -> Option<sys::GUID> {
    match p {
        "main" => Some(guid(
            0x60b5c1d4,
            0x67fe,
            0x4790,
            [0x94, 0xd5, 0xc4, 0x72, 0x6d, 0x7b, 0x6e, 0x6d],
        )),
        "baseline" => Some(guid(
            0x0727bcaa,
            0x78c4,
            0x4c83,
            [0x8c, 0x2f, 0xef, 0x3d, 0xff, 0x26, 0x7c, 0x6a],
        )),
        _ => None,
    }
}

const API_VERSION: u32 = sys::NVENCAPI_MAJOR_VERSION | (sys::NVENCAPI_MINOR_VERSION << 24);
const fn struct_ver(v: u32) -> u32 {
    API_VERSION | (v << 16) | (0x7 << 28)
}

type MaxVersionFn = unsafe extern "system" fn(*mut u32) -> sys::NVENCSTATUS;
type CreateInstanceFn =
    unsafe extern "system" fn(*mut sys::NV_ENCODE_API_FUNCTION_LIST) -> sys::NVENCSTATUS;

struct Api {
    fns: sys::NV_ENCODE_API_FUNCTION_LIST,
}

fn load_api() -> Result<Api, String> {
    unsafe {
        let lib: HMODULE = LoadLibraryA(PCSTR(b"nvEncodeAPI64.dll\0".as_ptr())).map_err(|_| {
            "nvEncodeAPI64.dll が見つかりません（NVIDIA GPU とドライバが必要です）".to_string()
        })?;
        let maxv = GetProcAddress(lib, PCSTR(b"NvEncodeAPIGetMaxSupportedVersion\0".as_ptr()))
            .ok_or("NvEncodeAPIGetMaxSupportedVersion がありません")?;
        let create = GetProcAddress(lib, PCSTR(b"NvEncodeAPICreateInstance\0".as_ptr()))
            .ok_or("NvEncodeAPICreateInstance がありません")?;
        let maxv: MaxVersionFn = std::mem::transmute(maxv);
        let create: CreateInstanceFn = std::mem::transmute(create);
        let mut v = 0u32;
        if maxv(&mut v) != sys::_NVENCSTATUS_NV_ENC_SUCCESS {
            return Err("NVENC のバージョンを取得できません".into());
        }
        // v = (major << 4) | minor
        let need = (sys::NVENCAPI_MAJOR_VERSION << 4) | sys::NVENCAPI_MINOR_VERSION;
        if v < need {
            return Err(format!(
                "NVIDIA ドライバが古いため NVENC API {}.{} が使えません（対応: {}.{}）。ドライバを更新してください",
                sys::NVENCAPI_MAJOR_VERSION,
                sys::NVENCAPI_MINOR_VERSION,
                v >> 4,
                v & 0xf
            ));
        }
        let mut fns: sys::NV_ENCODE_API_FUNCTION_LIST = std::mem::zeroed();
        fns.version = struct_ver(2);
        let st = create(&mut fns);
        if st != sys::_NVENCSTATUS_NV_ENC_SUCCESS {
            return Err(format!("NvEncodeAPICreateInstance 失敗 ({st})"));
        }
        Ok(Api { fns })
    }
}

/// True when the NVIDIA encoder library is present and new enough.
pub fn available() -> Result<(), String> {
    load_api().map(|_| ())
}

pub struct EncoderSettings {
    pub codec: Codec,
    pub width: u32,
    pub height: u32,
    pub fps_num: u32,
    pub fps_den: u32,
    pub bitrate_kbps: u32,
    /// keyframe interval in frames
    pub gop: u32,
    /// "CBR" / "VBR" / "CQP"
    pub rate_control: String,
    pub cqp: u32,
    /// 1..=7 (P1 fastest .. P7 best quality)
    pub preset: u32,
    /// H.264 "high" / "main" / "baseline"
    pub profile: String,
    /// B-frames (OBS default 2; 0 for AV1 here)
    pub bframes: u32,
    /// HDR: Some(true) PQ / Some(false) HLG — 10-bit (P010) Rec. 2020 input
    pub hdr: Option<bool>,
}

pub struct NvencEncoder {
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    /// input copies + bitstream buffers, one per frame in flight (B-frames)
    pool: Vec<(ID3D11Texture2D, sys::NV_ENC_OUTPUT_PTR)>,
    slot: usize,
    /// frames submitted but not output yet: (pool slot, mapped input)
    pending: Vec<(usize, sys::NV_ENC_INPUT_PTR)>,
    /// Next frame is an IDR (after a recording pause).
    pub force_idr: bool,
    api: Api,
    enc: *mut c_void,
    bitstream: sys::NV_ENC_OUTPUT_PTR,
    registered: HashMap<usize, (sys::NV_ENC_REGISTERED_PTR, ID3D11Texture2D)>,
    width: u32,
    height: u32,
    frame: u64,
    pub codec: Codec,
    buffer_format: sys::_NV_ENC_BUFFER_FORMAT,
}

// The encoder is only used from the graphics thread; the raw pointers are NVENC handles.
unsafe impl Send for NvencEncoder {}

macro_rules! call {
    ($api:expr, $f:ident, $enc:expr $(, $arg:expr)*) => {{
        let f = $api.fns.$f.ok_or(concat!(stringify!($f), " がありません"))?;
        let st = f($enc $(, $arg)*);
        if st != sys::_NVENCSTATUS_NV_ENC_SUCCESS {
            return Err(format!("{} 失敗: {}", stringify!($f), last_error(&$api, $enc, st)));
        }
    }};
}

unsafe fn last_error(api: &Api, enc: *mut c_void, st: sys::NVENCSTATUS) -> String {
    let msg = api
        .fns
        .nvEncGetLastErrorString
        .map(|f| f(enc))
        .filter(|p| !p.is_null())
        .map(|p| std::ffi::CStr::from_ptr(p).to_string_lossy().to_string())
        .unwrap_or_default();
    format!("NVENCSTATUS {st} {msg}")
}

impl NvencEncoder {
    pub fn new(device: &ID3D11Device, s: &EncoderSettings) -> Result<Self, String> {
        let ctx = unsafe { device.GetImmediateContext().map_err(|e| e.to_string())? };
        let api = load_api()?;
        unsafe {
            // open session
            let mut open: sys::NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS = std::mem::zeroed();
            open.version = struct_ver(1);
            open.deviceType = sys::_NV_ENC_DEVICE_TYPE_NV_ENC_DEVICE_TYPE_DIRECTX;
            open.device = device.as_raw();
            open.apiVersion = API_VERSION;
            let mut enc: *mut c_void = std::ptr::null_mut();
            let f = api
                .fns
                .nvEncOpenEncodeSessionEx
                .ok_or("nvEncOpenEncodeSessionEx がありません")?;
            let st = f(&mut open, &mut enc);
            if st != sys::_NVENCSTATUS_NV_ENC_SUCCESS {
                return Err(format!(
                    "NVENC セッションを開けません ({st})。他のアプリが NVENC を使い切っている可能性があります"
                ));
            }
            let mut me = Self {
                device: device.clone(),
                ctx,
                pool: Vec::new(),
                slot: 0,
                pending: Vec::new(),
                api,
                enc,
                bitstream: std::ptr::null_mut(),
                registered: HashMap::new(),
                force_idr: false,
                width: s.width,
                height: s.height,
                frame: 0,
                codec: s.codec,
                buffer_format: sys::_NV_ENC_BUFFER_FORMAT_NV_ENC_BUFFER_FORMAT_NV12,
            };
            me.init(s)?;
            Ok(me)
        }
    }

    unsafe fn init(&mut self, s: &EncoderSettings) -> Result<(), String> {
        let enc = self.enc;
        let codec = s.codec.guid();
        let preset = preset_guid(s.preset);
        let mut pc: sys::NV_ENC_PRESET_CONFIG = std::mem::zeroed();
        pc.version = struct_ver(4) | (1 << 31);
        pc.presetCfg.version = struct_ver(8) | (1 << 31);
        call!(
            self.api,
            nvEncGetEncodePresetConfigEx,
            enc,
            codec,
            preset,
            sys::NV_ENC_TUNING_INFO_NV_ENC_TUNING_INFO_HIGH_QUALITY,
            &mut pc
        );
        let mut cfg = pc.presetCfg;
        cfg.version = struct_ver(8) | (1 << 31);
        self.buffer_format = if s.hdr.is_some() {
            sys::_NV_ENC_BUFFER_FORMAT_NV_ENC_BUFFER_FORMAT_YUV420_10BIT
        } else {
            sys::_NV_ENC_BUFFER_FORMAT_NV_ENC_BUFFER_FORMAT_NV12
        };
        cfg.profileGUID = match (s.codec, h264_profile_guid(&s.profile)) {
            (Codec::H264, Some(g)) => g,
            // HEVC Main10 for HDR
            (Codec::Hevc, _) if s.hdr.is_some() || s.profile == "main10" => guid(
                0xfa4d2b6c,
                0x3a5b,
                0x411a,
                [0x80, 0x18, 0x0a, 0x3f, 0x5e, 0x3c, 0x9b, 0xe5],
            ),
            _ => s.codec.profile(),
        };
        cfg.gopLength = s.gop.max(1);
        // B-frames: frames come out in decode order with their PTS, which is
        // passed to ffmpeg (IVF timestamps) so it can derive the DTS.
        let bf = if s.codec == Codec::Av1 {
            0
        } else {
            s.bframes.min(4)
        };
        cfg.frameIntervalP = bf as i32 + 1;
        if s.hdr.is_some() && s.codec == Codec::H264 {
            return Err(
                "HDR は H.264 では使えません。HEVC か AV1 を選んでください（OBS と同じ制限）"
                    .into(),
            );
        }
        let rc = &mut cfg.rcParams;
        rc.version = struct_ver(1);
        match s.rate_control.as_str() {
            "CQP" => {
                rc.rateControlMode = sys::_NV_ENC_PARAMS_RC_MODE_NV_ENC_PARAMS_RC_CONSTQP;
                rc.constQP.qpInterP = s.cqp;
                rc.constQP.qpInterB = s.cqp;
                rc.constQP.qpIntra = s.cqp;
            }
            "VBR" => {
                rc.rateControlMode = sys::_NV_ENC_PARAMS_RC_MODE_NV_ENC_PARAMS_RC_VBR;
            }
            _ => rc.rateControlMode = sys::_NV_ENC_PARAMS_RC_MODE_NV_ENC_PARAMS_RC_CBR,
        }
        rc.averageBitRate = s.bitrate_kbps * 1000;
        rc.maxBitRate = if s.rate_control == "VBR" {
            s.bitrate_kbps * 1500
        } else {
            s.bitrate_kbps * 1000
        };
        rc.vbvBufferSize = s.bitrate_kbps * 1000; // 1 s, like OBS' CBR
        rc.vbvInitialDelay = rc.vbvBufferSize;
        // OBS' NVENC defaults: two-pass (quarter resolution) and psycho-visual
        // (spatial) AQ — noticeably better detail at the same bitrate
        rc.multiPass = sys::_NV_ENC_MULTI_PASS_NV_ENC_TWO_PASS_QUARTER_RESOLUTION;
        rc.set_enableAQ(1);
        match s.codec {
            Codec::H264 => {
                let h = &mut cfg.encodeCodecConfig.h264Config;
                h.idrPeriod = cfg.gopLength;
                h.set_repeatSPSPPS(1);
            }
            Codec::Hevc => {
                let h = &mut cfg.encodeCodecConfig.hevcConfig;
                h.idrPeriod = cfg.gopLength;
                h.set_repeatSPSPPS(1);
                if let Some(pq) = s.hdr {
                    h.set_pixelBitDepthMinus8(2);
                    let v = &mut h.hevcVUIParameters;
                    v.videoSignalTypePresentFlag = 1;
                    v.videoFormat = 5;
                    v.videoFullRangeFlag = 0;
                    v.colourDescriptionPresentFlag = 1;
                    v.colourPrimaries = 9;
                    v.transferCharacteristics = if pq { 16 } else { 18 };
                    v.colourMatrix = 9;
                }
            }
            Codec::Av1 => {
                let a = &mut cfg.encodeCodecConfig.av1Config;
                a.idrPeriod = cfg.gopLength;
                a.set_repeatSeqHdr(1);
                if let Some(pq) = s.hdr {
                    a.set_inputPixelBitDepthMinus8(2);
                    a.set_pixelBitDepthMinus8(2);
                    a.colorPrimaries = 9;
                    a.transferCharacteristics = if pq { 16 } else { 18 };
                    a.matrixCoefficients = 9;
                    a.colorRange = 0;
                }
            }
        }
        let mut init: sys::NV_ENC_INITIALIZE_PARAMS = std::mem::zeroed();
        init.version = struct_ver(5) | (1 << 31);
        init.encodeGUID = codec;
        init.presetGUID = preset;
        init.encodeWidth = s.width;
        init.encodeHeight = s.height;
        init.darWidth = s.width;
        init.darHeight = s.height;
        init.frameRateNum = s.fps_num;
        init.frameRateDen = s.fps_den.max(1);
        init.enableEncodeAsync = 0;
        init.enablePTD = 1;
        init.encodeConfig = &mut cfg;
        init.maxEncodeWidth = s.width;
        init.maxEncodeHeight = s.height;
        init.tuningInfo = sys::NV_ENC_TUNING_INFO_NV_ENC_TUNING_INFO_HIGH_QUALITY;
        init.bufferFormat = self.buffer_format;
        call!(self.api, nvEncInitializeEncoder, enc, &mut init);

        // one input copy + output buffer per frame that can be in flight
        for _ in 0..(bf + 2) {
            let mut bs: sys::NV_ENC_CREATE_BITSTREAM_BUFFER = std::mem::zeroed();
            bs.version = struct_ver(1);
            call!(self.api, nvEncCreateBitstreamBuffer, enc, &mut bs);
            let desc = D3D11_TEXTURE2D_DESC {
                Width: s.width,
                Height: s.height,
                MipLevels: 1,
                ArraySize: 1,
                Format: if s.hdr.is_some() {
                    DXGI_FORMAT_P010
                } else {
                    DXGI_FORMAT_NV12
                },
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: 0,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let mut t = None;
            self.device
                .CreateTexture2D(&desc, None, Some(&mut t))
                .map_err(|e| format!("NVENC 入力テクスチャ: {e}"))?;
            self.pool.push((t.unwrap(), bs.bitstreamBuffer));
        }
        self.bitstream = self.pool[0].1;
        Ok(())
    }

    /// Encode one NV12 texture; finished access units (decode order) with
    /// their PTS (frame index) are appended to `out`.
    pub fn encode_frames(
        &mut self,
        tex: &ID3D11Texture2D,
        out: &mut Vec<(Vec<u8>, u64)>,
    ) -> Result<(), String> {
        let enc = self.enc;
        unsafe {
            let slot = self.slot;
            self.slot = (self.slot + 1) % self.pool.len();
            let (copy, bs) = self.pool[slot].clone();
            self.ctx.CopyResource(&copy, tex);
            let key = copy.as_raw() as usize;
            if !self.registered.contains_key(&key) {
                let mut r: sys::NV_ENC_REGISTER_RESOURCE = std::mem::zeroed();
                r.version = struct_ver(4);
                r.resourceType =
                    sys::_NV_ENC_INPUT_RESOURCE_TYPE_NV_ENC_INPUT_RESOURCE_TYPE_DIRECTX;
                r.width = self.width;
                r.height = self.height;
                r.resourceToRegister = copy.as_raw();
                r.bufferFormat = self.buffer_format;
                r.bufferUsage = sys::_NV_ENC_BUFFER_USAGE_NV_ENC_INPUT_IMAGE;
                call!(self.api, nvEncRegisterResource, enc, &mut r);
                self.registered
                    .insert(key, (r.registeredResource, copy.clone()));
            }
            let mut map: sys::NV_ENC_MAP_INPUT_RESOURCE = std::mem::zeroed();
            map.version = struct_ver(4);
            map.registeredResource = self.registered[&key].0;
            call!(self.api, nvEncMapInputResource, enc, &mut map);
            let mut pic: sys::NV_ENC_PIC_PARAMS = std::mem::zeroed();
            pic.version = struct_ver(6) | (1 << 31);
            pic.inputWidth = self.width;
            pic.inputHeight = self.height;
            pic.inputBuffer = map.mappedResource;
            pic.outputBitstream = bs;
            pic.bufferFmt = map.mappedBufferFmt;
            pic.pictureStruct = sys::_NV_ENC_PIC_STRUCT_NV_ENC_PIC_STRUCT_FRAME;
            pic.inputTimeStamp = self.frame;
            if self.frame == 0 || std::mem::take(&mut self.force_idr) {
                pic.encodePicFlags = (sys::_NV_ENC_PIC_FLAGS_NV_ENC_PIC_FLAG_FORCEIDR
                    | sys::_NV_ENC_PIC_FLAGS_NV_ENC_PIC_FLAG_OUTPUT_SPSPPS)
                    as u32;
            }
            self.frame += 1;
            self.pending.push((slot, map.mappedResource));
            let f = self
                .api
                .fns
                .nvEncEncodePicture
                .ok_or("nvEncEncodePicture がありません")?;
            let st = f(enc, &mut pic);
            if st == sys::_NVENCSTATUS_NV_ENC_ERR_NEED_MORE_INPUT {
                return Ok(());
            }
            if st != sys::_NVENCSTATUS_NV_ENC_SUCCESS {
                self.release_pending();
                return Err(format!(
                    "nvEncEncodePicture 失敗: {}",
                    last_error(&self.api, enc, st)
                ));
            }
            // every submitted frame is now ready, in decode order
            let pending = std::mem::take(&mut self.pending);
            let mut err = None;
            for (slot, mapped) in pending {
                let mut lock: sys::NV_ENC_LOCK_BITSTREAM = std::mem::zeroed();
                lock.version = struct_ver(2);
                lock.outputBitstream = self.pool[slot].1;
                let lf = self
                    .api
                    .fns
                    .nvEncLockBitstream
                    .ok_or("nvEncLockBitstream がありません")?;
                let ls = lf(enc, &mut lock);
                if ls == sys::_NVENCSTATUS_NV_ENC_SUCCESS {
                    let data = std::slice::from_raw_parts(
                        lock.bitstreamBufferPtr as *const u8,
                        lock.bitstreamSizeInBytes as usize,
                    );
                    out.push((data.to_vec(), lock.outputTimeStamp));
                    if let Some(uf) = self.api.fns.nvEncUnlockBitstream {
                        uf(enc, self.pool[slot].1);
                    }
                } else if err.is_none() {
                    err = Some(format!(
                        "nvEncLockBitstream 失敗: {}",
                        last_error(&self.api, enc, ls)
                    ));
                }
                if let Some(um) = self.api.fns.nvEncUnmapInputResource {
                    um(enc, mapped);
                }
            }
            err.map_or(Ok(()), Err)
        }
    }

    unsafe fn release_pending(&mut self) {
        for (_, mapped) in std::mem::take(&mut self.pending) {
            if let Some(um) = self.api.fns.nvEncUnmapInputResource {
                um(self.enc, mapped);
            }
        }
    }

    /// Encode one texture and concatenate what comes out (no B-frame PTS).
    pub fn encode(&mut self, tex: &ID3D11Texture2D, out: &mut Vec<u8>) -> Result<(), String> {
        out.clear();
        let mut frames = Vec::new();
        self.encode_frames(tex, &mut frames)?;
        for (d, _) in frames {
            out.extend_from_slice(&d);
        }
        Ok(())
    }
}

impl Drop for NvencEncoder {
    fn drop(&mut self) {
        unsafe {
            // flush (EOS) so the session ends cleanly
            if let Some(f) = self.api.fns.nvEncEncodePicture {
                let mut pic: sys::NV_ENC_PIC_PARAMS = std::mem::zeroed();
                pic.version = struct_ver(6) | (1 << 31);
                pic.encodePicFlags = sys::_NV_ENC_PIC_FLAGS_NV_ENC_PIC_FLAG_EOS as u32;
                f(self.enc, &mut pic);
            }
            if let Some(f) = self.api.fns.nvEncUnregisterResource {
                for (_, (r, _)) in self.registered.drain() {
                    f(self.enc, r);
                }
            }
            self.release_pending();
            if let Some(f) = self.api.fns.nvEncDestroyBitstreamBuffer {
                for (_, bs) in self.pool.drain(..) {
                    f(self.enc, bs);
                }
            }
            if let Some(f) = self.api.fns.nvEncDestroyEncoder {
                f(self.enc);
            }
        }
    }
}
