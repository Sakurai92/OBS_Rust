//! noise_suppress_filter(_v2) port (obs-filters/noise-suppress-filter.c)
//! using nnnoiseless, a pure-Rust port of RNNoise with the same model OBS
//! bundles. Like OBS, audio is processed in 10 ms (480 frame) blocks at
//! 48 kHz, which adds one block of latency.
//!
//! method "speex" (and the v1 filter) uses the same network, with the
//! attenuation limited to `suppress_level` dB (Speex' noise floor knob).
//! NVIDIA methods ("denoiser", "dereverb", "dereverb_denoiser") load the
//! NVIDIA Audio Effects SDK runtime (NVAudioEffects.dll) at run time like
//! OBS' nvafx code; without it (or on non-RTX GPUs) they fall back to RNNoise.

use nnnoiseless::DenoiseState;
use std::collections::VecDeque;

const FRAME: usize = DenoiseState::FRAME_SIZE; // 480

/// NVIDIA Audio Effects (nvAudioEffects.h), loaded dynamically.
mod nvafx {
    use std::ffi::{c_char, c_void, CString};
    type Handle = *mut c_void;
    type Status = i32;
    pub struct Api {
        _lib: libloading::Library,
        create: unsafe extern "C" fn(*const c_char, *mut Handle) -> Status,
        destroy: unsafe extern "C" fn(Handle) -> Status,
        set_string: unsafe extern "C" fn(Handle, *const c_char, *const c_char) -> Status,
        set_u32: unsafe extern "C" fn(Handle, *const c_char, u32) -> Status,
        set_float: unsafe extern "C" fn(Handle, *const c_char, f32) -> Status,
        get_u32: unsafe extern "C" fn(Handle, *const c_char, *mut u32) -> Status,
        load: unsafe extern "C" fn(Handle) -> Status,
        run: unsafe extern "C" fn(Handle, *const *const f32, *mut *mut f32, u32, u32) -> Status,
    }

    /// SDK folder: NVAFX_SDK_DIR or the default install path (OBS does the same).
    pub fn sdk_dir() -> std::path::PathBuf {
        std::env::var_os("NVAFX_SDK_DIR")
            .map(Into::into)
            .unwrap_or_else(|| r"C:\Program Files\NVIDIA Corporation\NVIDIA Audio Effects SDK".into())
    }

    pub fn api() -> Option<&'static Api> {
        static API: std::sync::OnceLock<Option<Api>> = std::sync::OnceLock::new();
        API.get_or_init(|| unsafe {
            let lib = libloading::Library::new(sdk_dir().join("NVAudioEffects.dll")).ok()?;
            macro_rules! sym {
                ($n:literal) => {
                    *lib.get(concat!($n, "\0").as_bytes()).ok()?
                };
            }
            Some(Api {
                create: sym!("NvAFX_CreateEffect"),
                destroy: sym!("NvAFX_DestroyEffect"),
                set_string: sym!("NvAFX_SetString"),
                set_u32: sym!("NvAFX_SetU32"),
                set_float: sym!("NvAFX_SetFloat"),
                get_u32: sym!("NvAFX_GetU32"),
                load: sym!("NvAFX_Load"),
                run: sym!("NvAFX_Run"),
                _lib: lib,
            })
        })
        .as_ref()
    }

    pub struct Effect {
        api: &'static Api,
        h: Handle,
        pub frame: usize,
    }
    unsafe impl Send for Effect {}

    impl Effect {
        /// `kind`: denoiser / dereverb / dereverb_denoiser; 48 kHz mono.
        pub fn new(kind: &str, intensity: f32) -> Option<Effect> {
            let api = api()?;
            let c = |s: &str| CString::new(s).unwrap();
            unsafe {
                let mut h: Handle = std::ptr::null_mut();
                if (api.create)(c(kind).as_ptr(), &mut h) != 0 || h.is_null() {
                    return None;
                }
                let e = Effect { api, h, frame: 480 };
                let model = super::nvafx::sdk_dir().join("models").join(format!("{kind}_48k.trtpkg"));
                let ok = (api.set_string)(h, c("model_path").as_ptr(), c(&model.display().to_string()).as_ptr()) == 0
                    && (api.set_u32)(h, c("sample_rate").as_ptr(), 48000) == 0
                    && (api.set_u32)(h, c("num_streams").as_ptr(), 1) == 0
                    && (api.set_float)(h, c("intensity_ratio").as_ptr(), intensity) == 0
                    && (api.load)(h) == 0;
                if !ok {
                    return None;
                }
                let mut n = 0u32;
                let mut e = e;
                if (api.get_u32)(h, c("num_samples_per_input_frame").as_ptr(), &mut n) == 0 && n > 0 {
                    e.frame = n as usize;
                }
                Some(e)
            }
        }
        pub fn run(&mut self, input: &[f32], output: &mut [f32]) -> bool {
            let i = [input.as_ptr()];
            let mut o = [output.as_mut_ptr()];
            unsafe { (self.api.run)(self.h, i.as_ptr(), o.as_mut_ptr(), input.len() as u32, 1) == 0 }
        }
    }
    impl Drop for Effect {
        fn drop(&mut self) {
            unsafe {
                (self.api.destroy)(self.h);
            }
        }
    }
}

/// Whether the NVIDIA Audio Effects runtime is installed (shows the NVIDIA methods).
pub fn nvafx_available() -> bool {
    nvafx::api().is_some()
}

pub struct NoiseSuppress {
    /// NVIDIA effect per channel (method denoiser / dereverb ...)
    nv: Option<(String, f32, Vec<nvafx::Effect>)>,
    states: Vec<Box<DenoiseState<'static>>>,
    inq: Vec<VecDeque<f32>>,
    outq: Vec<VecDeque<f32>>,
    /// max attenuation as a linear floor (None = RNNoise unlimited)
    floor: Option<f32>,
    enabled: bool,
}

impl NoiseSuppress {
    /// `suppress_level` is negative dB (speex), `rate` must be 48000 for
    /// processing; other rates pass through like an unsupported device.
    pub fn new(method: &str, suppress_level: f64, rate: u32) -> Self {
        Self::with_intensity(method, suppress_level, 1.0, rate)
    }

    pub fn with_intensity(method: &str, suppress_level: f64, intensity: f32, rate: u32) -> Self {
        let floor = (method == "speex").then(|| 10f32.powf(suppress_level.min(0.0) as f32 / 20.0));
        let nv = matches!(method, "denoiser" | "dereverb" | "dereverb_denoiser")
            .then(|| (method.to_string(), intensity, Vec::new()));
        Self {
            nv,
            states: Vec::new(),
            inq: Vec::new(),
            outq: Vec::new(),
            floor,
            enabled: rate == 48000,
        }
    }

    pub fn process(&mut self, planes: &mut [&mut [f32]]) {
        if !self.enabled {
            return;
        }
        let ch = planes.len();
        if let Some((kind, intensity, fx)) = &mut self.nv {
            while fx.len() < ch {
                match nvafx::Effect::new(kind, *intensity) {
                    Some(e) => fx.push(e),
                    None => {
                        log::warn!("NVIDIA {kind} unavailable; using RNNoise");
                        self.nv = None;
                        break;
                    }
                }
            }
        }
        if let Some((_, _, fx)) = &mut self.nv {
            while self.inq.len() < ch {
                self.inq.push(VecDeque::new());
                let n = fx[self.inq.len() - 1].frame;
                self.outq.push(std::iter::repeat(0.0).take(n).collect());
            }
            for (c, p) in planes.iter_mut().enumerate() {
                let n = fx[c].frame;
                self.inq[c].extend(p.iter().copied());
                let mut inb = vec![0f32; n];
                let mut outb = vec![0f32; n];
                while self.inq[c].len() >= n {
                    for (d, s) in inb.iter_mut().zip(self.inq[c].drain(..n)) {
                        *d = s;
                    }
                    if !fx[c].run(&inb, &mut outb) {
                        outb.copy_from_slice(&inb);
                    }
                    self.outq[c].extend(outb.iter().copied());
                }
                for s in p.iter_mut() {
                    *s = self.outq[c].pop_front().unwrap_or(0.0);
                }
            }
            return;
        }
        while self.states.len() < ch {
            self.states.push(DenoiseState::new());
            self.inq.push(VecDeque::new());
            // one block of silence = OBS' fixed latency
            self.outq.push(std::iter::repeat(0.0).take(FRAME).collect());
        }
        let mut inb = [0f32; FRAME];
        let mut outb = [0f32; FRAME];
        for (c, p) in planes.iter_mut().enumerate() {
            self.inq[c].extend(p.iter().copied());
            while self.inq[c].len() >= FRAME {
                for (d, s) in inb.iter_mut().zip(self.inq[c].drain(..FRAME)) {
                    *d = s * 32768.0;
                }
                self.states[c].process_frame(&mut outb, &inb);
                match self.floor {
                    Some(fl) => {
                        // keep at least `fl` of the dry signal
                        for (o, i) in outb.iter().zip(inb.iter()) {
                            let wet = o / 32768.0;
                            let dry = i / 32768.0;
                            self.outq[c].push_back(wet + (dry - wet) * fl);
                        }
                    }
                    None => self.outq[c].extend(outb.iter().map(|s| s / 32768.0)),
                }
            }
            for s in p.iter_mut() {
                *s = self.outq[c].pop_front().unwrap_or(0.0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suppresses_white_noise() {
        let mut ns = NoiseSuppress::new("rnnoise", -30.0, 48000);
        let mut x: u32 = 12345;
        let mut rnd = || {
            x = x.wrapping_mul(1664525).wrapping_add(1013904223);
            (x >> 8) as f32 / (1u32 << 24) as f32 - 0.5
        };
        let mut e_in = 0.0;
        let mut e_out = 0.0;
        for blk in 0..100 {
            let mut buf: Vec<f32> = (0..1024).map(|_| rnd() * 0.1).collect();
            let ein: f32 = buf.iter().map(|s| s * s).sum();
            ns.process(&mut [&mut buf[..]]);
            if blk > 50 {
                e_in += ein;
                e_out += buf.iter().map(|s| s * s).sum::<f32>();
            }
        }
        assert!(e_out < e_in * 0.25, "in {e_in} out {e_out}");
    }

    #[test]
    fn other_rates_pass_through() {
        let mut ns = NoiseSuppress::new("rnnoise", -30.0, 44100);
        let mut b = vec![0.5f32; 64];
        ns.process(&mut [&mut b[..]]);
        assert!(b.iter().all(|s| *s == 0.5));
    }
}

impl std::fmt::Debug for NoiseSuppress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("NoiseSuppress")
    }
}
