//! "nvidia_audiofx_filter" (plugins/nv-filters/nvidia-audiofx-filter.c):
//! NVIDIA noise removal / room echo removal with the NVIDIA Audio Effects
//! SDK runtime (installed separately, like OBS: %NVAFX_SDK_DIR% or
//! "Program Files\NVIDIA Corporation\NVIDIA Audio Effects SDK"). Loaded at
//! run time. The effects run on 10 ms frames at 48 kHz, one instance per
//! channel, like OBS (so the filter adds 10 ms of latency).

use std::collections::VecDeque;
use std::ffi::{c_char, c_void, CString};
use std::sync::OnceLock;

use obsr_core::audio_filters::AudioFilter;
use serde_json::{Map, Value};
use windows::core::{HSTRING, PCSTR};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
    LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
};

type Status = i32;
type Handle = *mut c_void;
const FRAME: usize = 480;
const RATE: u32 = 48_000;

#[allow(non_snake_case)]
struct Api {
    NvAFX_CreateEffect: unsafe extern "C" fn(*const c_char, *mut Handle) -> Status,
    NvAFX_DestroyEffect: unsafe extern "C" fn(Handle) -> Status,
    NvAFX_SetU32: unsafe extern "C" fn(Handle, *const c_char, u32) -> Status,
    NvAFX_SetString: unsafe extern "C" fn(Handle, *const c_char, *const c_char) -> Status,
    NvAFX_SetFloat: unsafe extern "C" fn(Handle, *const c_char, f32) -> Status,
    NvAFX_Load: unsafe extern "C" fn(Handle) -> Status,
    NvAFX_Run: unsafe extern "C" fn(Handle, *const *const f32, *mut *mut f32, u32, u32) -> Status,
}

fn sdk_path() -> Option<String> {
    ["NVAFX_SDK_DIR", "AFX_SDK_DIR"]
        .iter()
        .find_map(|k| std::env::var(k).ok().filter(|p| !p.is_empty()))
        .or_else(|| {
            std::env::var("ProgramFiles")
                .ok()
                .map(|p| format!("{p}\\NVIDIA Corporation\\NVIDIA Audio Effects SDK"))
        })
}

fn api() -> Result<&'static Api, String> {
    static A: OnceLock<Result<Api, String>> = OnceLock::new();
    A.get_or_init(|| unsafe {
        let dir = sdk_path().ok_or("NVIDIA Audio Effects SDK のフォルダが見つかりません")?;
        let m: HMODULE = LoadLibraryExW(
            &HSTRING::from(format!("{dir}\\NVAudioEffects.dll")),
            None,
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
        )
        .map_err(|_| {
            "NVAudioEffects.dll を読み込めません。NVIDIA Audio Effects SDK のランタイム（RTX GPU 用）をインストールしてください".to_string()
        })?;
        macro_rules! sym {
            ($n:ident) => {{
                let p = GetProcAddress(m, PCSTR(concat!(stringify!($n), "\0").as_ptr()))
                    .ok_or(concat!("NVIDIA Audio Effects: ", stringify!($n), " がありません"))?;
                std::mem::transmute::<_, _>(p)
            }};
        }
        Ok(Api {
            NvAFX_CreateEffect: sym!(NvAFX_CreateEffect),
            NvAFX_DestroyEffect: sym!(NvAFX_DestroyEffect),
            NvAFX_SetU32: sym!(NvAFX_SetU32),
            NvAFX_SetString: sym!(NvAFX_SetString),
            NvAFX_SetFloat: sym!(NvAFX_SetFloat),
            NvAFX_Load: sym!(NvAFX_Load),
            NvAFX_Run: sym!(NvAFX_Run),
        })
    })
    .as_ref()
    .map_err(|e| e.clone())
}

pub fn available() -> Result<(), String> {
    api().map(|_| ())
}

fn c(s: &str) -> CString {
    CString::new(s).unwrap()
}

struct Chan {
    handle: Handle,
    input: Vec<f32>,
    output: VecDeque<f32>,
}

pub struct NvAudioFx {
    api: &'static Api,
    chans: Vec<Chan>,
}

unsafe impl Send for NvAudioFx {}

impl NvAudioFx {
    /// method: "denoiser" | "dereverb" | "dereverb_denoiser"; intensity 0..1.
    pub fn new(method: &str, intensity: f32, vad: bool, channels: usize) -> Result<Self, String> {
        let api = api()?;
        let dir = sdk_path().unwrap_or_default();
        let (fx, model) = match method {
            "dereverb" => ("dereverb", "dereverb_48k.trtpkg"),
            "dereverb_denoiser" => ("dereverb_denoiser", "dereverb_denoiser_48k.trtpkg"),
            _ => ("denoiser", "denoiser_48k.trtpkg"),
        };
        let model = c(&format!("{dir}\\models\\{model}"));
        let mut chans = Vec::new();
        for _ in 0..channels.max(1) {
            unsafe {
                let mut h: Handle = std::ptr::null_mut();
                let st = (api.NvAFX_CreateEffect)(c(fx).as_ptr(), &mut h);
                if st != 0 {
                    return Err(format!("NVIDIA Audio Effects: CreateEffect 失敗 ({st})"));
                }
                (api.NvAFX_SetU32)(h, c("input_sample_rate").as_ptr(), RATE);
                (api.NvAFX_SetFloat)(h, c("intensity_ratio").as_ptr(), intensity);
                if fx != "dereverb" {
                    (api.NvAFX_SetU32)(h, c("enable_vad").as_ptr(), vad as u32);
                }
                (api.NvAFX_SetString)(h, c("model_path").as_ptr(), model.as_ptr());
                let st = (api.NvAFX_Load)(h);
                if st != 0 {
                    (api.NvAFX_DestroyEffect)(h);
                    return Err(format!("NVIDIA Audio Effects: Load 失敗 ({st})"));
                }
                chans.push(Chan {
                    handle: h,
                    input: Vec::with_capacity(FRAME),
                    // one frame of latency so every call can be answered
                    output: std::iter::repeat_n(0.0, FRAME).collect(),
                });
            }
        }
        Ok(Self { api, chans })
    }
}

impl AudioFilter for NvAudioFx {
    fn process(&mut self, planes: &mut [Vec<f32>]) {
        let api = self.api;
        for (plane, ch) in planes.iter_mut().zip(self.chans.iter_mut()) {
            for s in plane.iter_mut() {
                ch.input.push(*s);
                if ch.input.len() == FRAME {
                    let mut out = [0f32; FRAME];
                    let ip = ch.input.as_ptr();
                    let mut op = out.as_mut_ptr();
                    let st = unsafe { (api.NvAFX_Run)(ch.handle, &ip, &mut op, FRAME as u32, 1) };
                    if st == 0 {
                        ch.output.extend(out);
                    } else {
                        ch.output.extend(ch.input.iter().copied());
                    }
                    ch.input.clear();
                }
                *s = ch.output.pop_front().unwrap_or(0.0);
            }
        }
    }
}

impl Drop for NvAudioFx {
    fn drop(&mut self) {
        for c in &self.chans {
            unsafe {
                (self.api.NvAFX_DestroyEffect)(c.handle);
            }
        }
    }
}

/// Filter factory entry: "nvidia_audiofx_filter" (and the old
/// noise_suppress_filter methods that used it).
pub fn create(
    s: &Map<String, Value>,
    sample_rate: u32,
    channels: usize,
) -> Option<Box<dyn AudioFilter>> {
    if sample_rate != RATE {
        log::warn!("NVIDIA Audio Effects: 48 kHz のみ対応 (現在 {sample_rate} Hz)");
        return None;
    }
    let method = s
        .get("method")
        .and_then(|v| v.as_str())
        .unwrap_or("denoiser");
    let intensity = s.get("intensity").and_then(|v| v.as_f64()).unwrap_or(1.0) as f32;
    let vad = s.get("vad").and_then(|v| v.as_bool()).unwrap_or(true);
    match NvAudioFx::new(method, intensity, vad, channels) {
        Ok(f) => Some(Box::new(f)),
        Err(e) => {
            log::warn!("{e}");
            None
        }
    }
}
