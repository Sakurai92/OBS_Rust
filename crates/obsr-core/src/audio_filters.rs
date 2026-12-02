//! Audio filters. Ports of plugins/obs-filters: gain-filter.c,
//! invert-audio-polarity.c, noise-gate-filter.c, compressor-filter.c (without
//! sidechain), limiter-filter.c, expander-filter.c (expander, gate preset and
//! upward compressor), eq-filter.c, noise-suppress-filter.c (RNNoise method,
//! via the pure-Rust `nnnoiseless` port).
//!
//! Settings keys and defaults are the same as OBS so filters saved by OBS load
//! with identical behaviour.

use crate::audio::{db_to_mul, mul_to_db};
use serde_json::{Map, Value};

pub trait AudioFilter: Send {
    /// Process planar samples in place. All planes have the same length.
    fn process(&mut self, planes: &mut [Vec<f32>]);
}

fn f(s: &Map<String, Value>, k: &str, d: f64) -> f32 {
    s.get(k).and_then(|v| v.as_f64()).unwrap_or(d) as f32
}
fn st<'a>(s: &'a Map<String, Value>, k: &str, d: &'a str) -> &'a str {
    s.get(k).and_then(|v| v.as_str()).unwrap_or(d)
}

/// Audio filter ids this port implements (for the UI's "add filter" menu).
pub const AUDIO_FILTERS: &[(&str, &str)] = &[
    ("gain_filter", "ゲイン"),
    ("noise_suppress_filter_v2", "ノイズ抑制"),
    ("noise_gate_filter", "ノイズゲート"),
    ("compressor_filter", "コンプレッサー"),
    ("limiter_filter", "リミッター"),
    ("expander_filter", "エキスパンダー"),
    ("upward_compressor_filter", "アップワードコンプレッサー"),
    ("basic_eq_filter", "3バンドイコライザー"),
    ("invert_polarity_filter", "極性反転"),
    ("vst_filter", "VST 2.x プラグイン"),
    ("nvidia_audiofx_filter", "NVIDIA オーディオ エフェクト"),
];

pub fn is_audio_filter(id: &str) -> bool {
    AUDIO_FILTERS.iter().any(|(i, _)| *i == id)
        || id == "noise_suppress_filter"
        || id == "vst_filter"
        || id == "nvidia_audiofx_filter"
}

/// Filters implemented outside obsr-core (VST 2.x on Windows).
pub type ExternalFactory =
    fn(&str, &Map<String, Value>, u32, usize) -> Option<Box<dyn AudioFilter>>;
static EXTERNAL: std::sync::OnceLock<ExternalFactory> = std::sync::OnceLock::new();

pub fn set_external_factory(f: ExternalFactory) {
    let _ = EXTERNAL.set(f);
}

/// Create a filter from its OBS id and settings. `None` for unknown ids.
pub fn create(
    id: &str,
    s: &Map<String, Value>,
    sample_rate: u32,
    channels: usize,
) -> Option<Box<dyn AudioFilter>> {
    let sr = sample_rate as f32;
    Some(match id {
        "gain_filter" => Box::new(Gain {
            mul: db_to_mul(f(s, "db", 0.0)),
        }),
        "invert_polarity_filter" => Box::new(Invert),
        "noise_gate_filter" => Box::new(NoiseGate::new(s, sr)),
        "compressor_filter" => {
            let mut c = Compressor::new(
                sr,
                f(s, "ratio", 10.0),
                f(s, "threshold", -18.0),
                f(s, "attack_time", 6.0),
                f(s, "release_time", 60.0),
                f(s, "output_gain", 0.0),
            );
            let side = st(s, "sidechain_source", "none");
            if !side.is_empty() && side != "none" {
                sidechains()
                    .lock()
                    .unwrap()
                    .entry(side.to_string())
                    .or_default();
                c.sidechain = Some(side.to_string());
            }
            Box::new(c)
        }
        // limiter = compressor with slope 1 and 1 µs attack (ATK_TIME 0.001 ms)
        "limiter_filter" => {
            let mut c = Compressor::new(
                sr,
                2.0,
                f(s, "threshold", -6.0),
                0.001,
                f(s, "release_time", 60.0),
                0.0,
            );
            c.slope = 1.0;
            Box::new(c)
        }
        "expander_filter" => Box::new(Expander::new(s, sr, channels, false)),
        "upward_compressor_filter" => Box::new(Expander::new(s, sr, channels, true)),
        "basic_eq_filter" => Box::new(Eq::new(s, sr, channels)),
        "noise_suppress_filter" | "noise_suppress_filter_v2"
            if matches!(
                st(s, "method", "rnnoise"),
                "denoiser" | "dereverb" | "dereverb_denoiser"
            ) =>
        {
            // older OBS kept the NVIDIA methods in the noise suppression filter
            let mut s2 = s.clone();
            s2.insert(
                "intensity".into(),
                s.get("intensity").cloned().unwrap_or(1.0.into()),
            );
            return EXTERNAL
                .get()
                .and_then(|f| f("nvidia_audiofx_filter", &s2, sample_rate, channels));
        }
        "noise_suppress_filter" | "noise_suppress_filter_v2" => {
            if st(s, "method", "rnnoise") == "speex" {
                // OBS' Speex method: spectral suppression down to suppress_level dB
                Box::new(SpectralSuppress::new(
                    sample_rate,
                    channels,
                    f(s, "suppress_level", -30.0),
                ))
            } else {
                Box::new(NoiseSuppress::new(sample_rate, channels))
            }
        }
        _ => return EXTERNAL.get().and_then(|f| f(id, s, sample_rate, channels)),
    })
}

struct Gain {
    mul: f32,
}
impl AudioFilter for Gain {
    fn process(&mut self, planes: &mut [Vec<f32>]) {
        for p in planes {
            for v in p.iter_mut() {
                *v *= self.mul;
            }
        }
    }
}

struct Invert;
impl AudioFilter for Invert {
    fn process(&mut self, planes: &mut [Vec<f32>]) {
        for p in planes {
            for v in p.iter_mut() {
                *v = -*v;
            }
        }
    }
}

struct NoiseGate {
    open: f32,
    close: f32,
    attack_rate: f32,
    release_rate: f32,
    decay_rate: f32,
    hold_time: f32,
    sr_i: f32,
    is_open: bool,
    attenuation: f32,
    level: f32,
    held_time: f32,
}
impl NoiseGate {
    fn new(s: &Map<String, Value>, sr: f32) -> Self {
        let open = db_to_mul(f(s, "open_threshold", -26.0));
        let close = db_to_mul(f(s, "close_threshold", -32.0));
        let ms = |k: &str, d: f64| f(s, k, d) / 1000.0;
        Self {
            open,
            close,
            attack_rate: 1.0 / (ms("attack_time", 25.0) * sr),
            release_rate: 1.0 / (ms("release_time", 150.0) * sr),
            decay_rate: (open - close) / ((1.0 / 75.0) * sr),
            hold_time: ms("hold_time", 200.0),
            sr_i: 1.0 / sr,
            is_open: false,
            attenuation: 0.0,
            level: 0.0,
            held_time: 0.0,
        }
    }
}
impl AudioFilter for NoiseGate {
    fn process(&mut self, planes: &mut [Vec<f32>]) {
        let n = planes.first().map(|p| p.len()).unwrap_or(0);
        for i in 0..n {
            let cur = planes.iter().fold(0f32, |m, p| m.max(p[i].abs()));
            if cur > self.open && !self.is_open {
                self.is_open = true;
            }
            if self.level < self.close && self.is_open {
                self.held_time = 0.0;
                self.is_open = false;
            }
            self.level = self.level.max(cur) - self.decay_rate;
            if self.is_open {
                self.attenuation = (self.attenuation + self.attack_rate).min(1.0);
            } else {
                self.held_time += self.sr_i;
                if self.held_time > self.hold_time {
                    self.attenuation = (self.attenuation - self.release_rate).max(0.0);
                }
            }
            for p in planes.iter_mut() {
                p[i] *= self.attenuation;
            }
        }
    }
}

fn gain_coefficient(sr: f32, time_s: f32) -> f32 {
    (-1.0 / (sr * time_s)).exp()
}

// ---- compressor sidechain (OBS "サイドチェーン/ダッキングソース")
fn sidechains() -> &'static std::sync::Mutex<std::collections::HashMap<String, Vec<f32>>> {
    static S: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, Vec<f32>>>> =
        std::sync::OnceLock::new();
    S.get_or_init(Default::default)
}

/// Called by the mixer with every source's filtered audio; only sources used
/// as a sidechain are kept (peak of all channels per sample, last block).
pub fn publish_sidechain(name: &str, planes: &[&[f32]]) {
    let mut s = sidechains().lock().unwrap();
    if let Some(buf) = s.get_mut(name) {
        let n = planes.first().map(|p| p.len()).unwrap_or(0);
        buf.clear();
        buf.resize(n, 0.0);
        for p in planes {
            for (d, x) in buf.iter_mut().zip(p.iter()) {
                *d = d.max(x.abs());
            }
        }
    }
}

struct Compressor {
    sidechain: Option<String>,
    threshold: f32,
    slope: f32,
    attack: f32,
    release: f32,
    output: f32,
    envelope: f32,
    env_buf: Vec<f32>,
}
impl Compressor {
    fn new(
        sr: f32,
        ratio: f32,
        threshold: f32,
        attack_ms: f32,
        release_ms: f32,
        out_db: f32,
    ) -> Self {
        Self {
            sidechain: None,
            threshold,
            slope: 1.0 - 1.0 / ratio.max(1.0),
            attack: gain_coefficient(sr, attack_ms / 1000.0),
            release: gain_coefficient(sr, release_ms / 1000.0),
            output: db_to_mul(out_db),
            envelope: 0.0,
            env_buf: Vec::new(),
        }
    }
}
impl AudioFilter for Compressor {
    fn process(&mut self, planes: &mut [Vec<f32>]) {
        let n = planes.first().map(|p| p.len()).unwrap_or(0);
        if n == 0 {
            return;
        }
        self.env_buf.clear();
        self.env_buf.resize(n, 0.0);
        // sidechain: the envelope follows the other source's audio
        let side: Option<Vec<f32>> = self.sidechain.as_ref().and_then(|s| {
            let m = sidechains().lock().unwrap();
            let b = m.get(s)?;
            (!b.is_empty()).then(|| (0..n).map(|i| b[i * b.len() / n]).collect())
        });
        let side_planes = side.map(|v| vec![v]);
        let det: &[Vec<f32>] = match &side_planes {
            Some(s) => s,
            None => planes,
        };
        for p in det.iter() {
            let mut env = self.envelope;
            for (i, &x) in p.iter().enumerate() {
                let e = x.abs();
                env = if env < e {
                    e + self.attack * (env - e)
                } else {
                    e + self.release * (env - e)
                };
                self.env_buf[i] = self.env_buf[i].max(env);
            }
        }
        self.envelope = self.env_buf[n - 1];
        for i in 0..n {
            let g =
                db_to_mul((self.slope * (self.threshold - mul_to_db(self.env_buf[i]))).min(0.0))
                    * self.output;
            for p in planes.iter_mut() {
                p[i] *= g;
            }
        }
    }
}

struct Expander {
    upward: bool,
    threshold: f32,
    slope: f32,
    knee: f32,
    attack: f32,
    release: f32,
    output: f32,
    rms: bool,
    rmscoef: f32,
    runave: Vec<f32>,
    gain_db: Vec<f32>,
}
impl Expander {
    fn new(s: &Map<String, Value>, sr: f32, channels: usize, upward: bool) -> Self {
        let gate = !upward && st(s, "presets", "expander") == "gate";
        let ratio = f(
            s,
            "ratio",
            if upward {
                0.5
            } else if gate {
                10.0
            } else {
                2.0
            },
        );
        let rel_def = if gate { 125.0 } else { 50.0 };
        Self {
            upward,
            threshold: f(s, "threshold", if upward { -20.0 } else { -40.0 }),
            slope: 1.0 - ratio,
            knee: if upward {
                f(s, "knee_width", 10.0)
            } else {
                0.0
            },
            attack: gain_coefficient(sr, f(s, "attack_time", 10.0) / 1000.0),
            release: gain_coefficient(sr, f(s, "release_time", rel_def) / 1000.0),
            output: db_to_mul(f(s, "output_gain", 0.0)),
            rms: st(s, "detector", "RMS") == "RMS",
            rmscoef: (-100.0 / sr).exp2(),
            runave: vec![0.0; channels],
            gain_db: vec![0.0; channels],
        }
    }
}
impl AudioFilter for Expander {
    fn process(&mut self, planes: &mut [Vec<f32>]) {
        if self.runave.len() < planes.len() {
            self.runave.resize(planes.len(), 0.0);
            self.gain_db.resize(planes.len(), 0.0);
        }
        for (ch, p) in planes.iter_mut().enumerate() {
            let mut ra = self.runave[ch];
            let mut prev = self.gain_db[ch];
            for x in p.iter_mut() {
                let env = if self.rms {
                    ra = self.rmscoef * ra + (1.0 - self.rmscoef) * *x * *x;
                    ra.max(0.0).sqrt()
                } else {
                    x.abs()
                };
                let env_db = mul_to_db(env);
                let mut diff = self.threshold - env_db;
                if self.upward && env_db <= (self.threshold - 60.0) / 2.0 {
                    diff = (env_db + 60.0).max(0.0);
                }
                let (gain, pg) = if self.upward {
                    let k = self.knee;
                    let g = if env_db >= self.threshold + k / 2.0 {
                        0.0
                    } else if self.threshold - k / 2.0 >= env_db {
                        self.slope * diff
                    } else {
                        self.slope * (diff + k / 2.0).powi(2) / (2.0 * k)
                    };
                    (g, prev.max(0.0))
                } else {
                    (
                        if diff > 0.0 {
                            (self.slope * diff).max(-60.0)
                        } else {
                            0.0
                        },
                        prev,
                    )
                };
                let gd = if gain > pg {
                    self.attack * pg + (1.0 - self.attack) * gain
                } else {
                    self.release * pg + (1.0 - self.release) * gain
                };
                prev = gd;
                let g = if self.upward {
                    db_to_mul(gd)
                } else {
                    db_to_mul(gd.min(0.0))
                };
                *x *= g * self.output;
            }
            self.runave[ch] = ra;
            self.gain_db[ch] = prev;
        }
    }
}

#[derive(Default, Clone, Copy)]
struct EqState {
    lf: [f32; 4],
    hf: [f32; 4],
    sd: [f32; 3],
}
struct Eq {
    lf: f32,
    hf: f32,
    low: f32,
    mid: f32,
    high: f32,
    st: Vec<EqState>,
}
impl Eq {
    fn new(s: &Map<String, Value>, sr: f32, channels: usize) -> Self {
        Self {
            lf: 2.0 * (std::f32::consts::PI * 800.0 / sr).sin(),
            hf: 2.0 * (std::f32::consts::PI * 5000.0 / sr).sin(),
            low: db_to_mul(f(s, "low", 0.0)),
            mid: db_to_mul(f(s, "mid", 0.0)),
            high: db_to_mul(f(s, "high", 0.0)),
            st: vec![EqState::default(); channels],
        }
    }
}
impl AudioFilter for Eq {
    fn process(&mut self, planes: &mut [Vec<f32>]) {
        const EPS: f32 = 1.0 / 4_294_967_295.0;
        if self.st.len() < planes.len() {
            self.st.resize(planes.len(), EqState::default());
        }
        for (ch, p) in planes.iter_mut().enumerate() {
            let c = &mut self.st[ch];
            for x in p.iter_mut() {
                let s = *x;
                c.lf[0] += self.lf * (s - c.lf[0]) + EPS;
                c.lf[1] += self.lf * (c.lf[0] - c.lf[1]);
                c.lf[2] += self.lf * (c.lf[1] - c.lf[2]);
                c.lf[3] += self.lf * (c.lf[2] - c.lf[3]);
                let l = c.lf[3];
                c.hf[0] += self.hf * (s - c.hf[0]) + EPS;
                c.hf[1] += self.hf * (c.hf[0] - c.hf[1]);
                c.hf[2] += self.hf * (c.hf[1] - c.hf[2]);
                c.hf[3] += self.hf * (c.hf[2] - c.hf[3]);
                let h = c.sd[2] - c.hf[3];
                let m = c.sd[2] - (h + l);
                c.sd[2] = c.sd[1];
                c.sd[1] = c.sd[0];
                c.sd[0] = s;
                *x = l * self.low + m * self.mid + h * self.high;
            }
        }
    }
}

/// RNNoise works on 480-sample frames at 48 kHz; samples are buffered so any
/// packet size works (adds 10 ms latency, like OBS).
/// Speex-style noise suppression (speex_preprocess: denoise with a maximum
/// attenuation): STFT with 50% overlapped sqrt-Hann windows, noise power
/// tracked by minimum statistics, Wiener gain floored at `suppress_level`.
struct SpectralSuppress {
    n: usize,
    fwd: std::sync::Arc<dyn realfft::RealToComplex<f32>>,
    inv: std::sync::Arc<dyn realfft::ComplexToReal<f32>>,
    win: Vec<f32>,
    floor: f32,
    ch: Vec<SpecState>,
}
struct SpecState {
    inq: std::collections::VecDeque<f32>,
    outq: std::collections::VecDeque<f32>,
    overlap: Vec<f32>,
    smooth: Vec<f32>,
    noise: Vec<f32>,
    min_cur: Vec<f32>,
    /// decision-directed a priori SNR state (|G|^2 * post SNR of the last frame)
    prev: Vec<f32>,
    frames: u32,
}
impl SpectralSuppress {
    fn new(sample_rate: u32, channels: usize, level_db: f32) -> Self {
        // ~20 ms frames like speex_preprocess at 48 kHz (power of two for the FFT)
        let n = if sample_rate >= 32000 { 1024 } else { 512 };
        let mut p = realfft::RealFftPlanner::<f32>::new();
        let win = (0..n)
            .map(|i| (std::f32::consts::PI * (i as f32 + 0.5) / n as f32).sin())
            .collect();
        let bins = n / 2 + 1;
        Self {
            n,
            fwd: p.plan_fft_forward(n),
            inv: p.plan_fft_inverse(n),
            win,
            floor: db_to_mul(level_db.min(0.0)),
            ch: (0..channels)
                .map(|_| SpecState {
                    inq: std::collections::VecDeque::new(),
                    // one hop of latency, like the RNNoise path
                    outq: std::iter::repeat_n(0.0, n / 2).collect(),
                    overlap: vec![0.0; n / 2],
                    smooth: vec![0.0; bins],
                    noise: vec![1e-9; bins],
                    min_cur: vec![f32::MAX; bins],
                    prev: vec![0.0; bins],
                    frames: 0,
                })
                .collect(),
        }
    }
}
impl AudioFilter for SpectralSuppress {
    fn process(&mut self, planes: &mut [Vec<f32>]) {
        let (n, hop) = (self.n, self.n / 2);
        let mut buf = vec![0.0f32; n];
        let mut spec = self.fwd.make_output_vec();
        for (p, st) in planes.iter_mut().zip(self.ch.iter_mut()) {
            st.inq.extend(p.iter().copied());
            while st.inq.len() >= n {
                for (i, b) in buf.iter_mut().enumerate() {
                    *b = st.inq[i] * self.win[i];
                }
                st.inq.drain(..hop);
                let _ = self.fwd.process(&mut buf, &mut spec);
                st.frames += 1;
                for (k, c) in spec.iter_mut().enumerate() {
                    let pw = c.norm_sqr();
                    st.smooth[k] = 0.7 * st.smooth[k] + 0.3 * pw;
                    st.min_cur[k] = st.min_cur[k].min(st.smooth[k]);
                    // minimum statistics over ~1.5 s windows
                    if st.frames < 8 {
                        st.noise[k] = st.smooth[k].max(1e-9);
                    }
                    let post = pw / st.noise[k].max(1e-12);
                    let xi = 0.98 * st.prev[k] + 0.02 * (post - 1.0).max(0.0);
                    let g = (xi / (1.0 + xi)).max(self.floor);
                    st.prev[k] = g * g * post;
                    *c *= g / n as f32;
                }
                if st.frames % 72 == 0 {
                    for k in 0..st.noise.len() {
                        st.noise[k] = (st.min_cur[k] * 2.0).max(1e-9);
                        st.min_cur[k] = f32::MAX;
                    }
                }
                let _ = self.inv.process(&mut spec, &mut buf);
                for i in 0..hop {
                    st.outq.push_back(st.overlap[i] + buf[i] * self.win[i]);
                    st.overlap[i] = buf[hop + i] * self.win[hop + i];
                }
            }
            for x in p.iter_mut() {
                *x = st.outq.pop_front().unwrap_or(0.0);
            }
        }
    }
}

struct NoiseSuppress {
    states: Vec<Box<nnnoiseless::DenoiseState<'static>>>,
    inbuf: Vec<Vec<f32>>,
    outbuf: Vec<std::collections::VecDeque<f32>>,
    frame_in: Vec<f32>,
    frame_out: Vec<f32>,
    active: bool,
}
impl NoiseSuppress {
    fn new(sample_rate: u32, channels: usize) -> Self {
        let n = nnnoiseless::DenoiseState::FRAME_SIZE;
        Self {
            states: (0..channels)
                .map(|_| nnnoiseless::DenoiseState::new())
                .collect(),
            inbuf: vec![Vec::with_capacity(n); channels],
            // pre-fill one frame of silence = fixed 10 ms latency
            outbuf: (0..channels)
                .map(|_| std::iter::repeat_n(0.0, n).collect())
                .collect(),
            frame_in: vec![0.0; n],
            frame_out: vec![0.0; n],
            active: sample_rate == 48_000,
        }
    }
}
impl AudioFilter for NoiseSuppress {
    fn process(&mut self, planes: &mut [Vec<f32>]) {
        if !self.active {
            return;
        }
        let n = nnnoiseless::DenoiseState::FRAME_SIZE;
        while self.states.len() < planes.len() {
            self.states.push(nnnoiseless::DenoiseState::new());
            self.inbuf.push(Vec::with_capacity(n));
            self.outbuf.push(std::iter::repeat_n(0.0, n).collect());
        }
        for (ch, p) in planes.iter_mut().enumerate() {
            for &x in p.iter() {
                self.inbuf[ch].push(x);
                if self.inbuf[ch].len() == n {
                    for (d, s) in self.frame_in.iter_mut().zip(&self.inbuf[ch]) {
                        *d = s * 32768.0;
                    }
                    self.states[ch].process_frame(&mut self.frame_out, &self.frame_in);
                    self.outbuf[ch].extend(self.frame_out.iter().map(|v| v / 32768.0));
                    self.inbuf[ch].clear();
                }
            }
            for x in p.iter_mut() {
                *x = self.outbuf[ch].pop_front().unwrap_or(0.0);
            }
        }
    }
}

/// A source's filter chain, rebuilt when its settings change.
#[derive(Default)]
pub struct FilterChain {
    key: String,
    filters: Vec<Box<dyn AudioFilter>>,
    scratch: Vec<Vec<f32>>,
}

impl FilterChain {
    /// `list` is (id, enabled, settings) in OBS order.
    pub fn sync(
        &mut self,
        list: &[(String, bool, Map<String, Value>)],
        sample_rate: u32,
        channels: usize,
    ) {
        let key =
            serde_json::to_string(&list.iter().map(|(i, e, s)| (i, e, s)).collect::<Vec<_>>())
                .unwrap_or_default();
        if key == self.key {
            return;
        }
        self.key = key;
        self.filters = list
            .iter()
            .filter(|(_, en, _)| *en)
            .filter_map(|(id, _, s)| create(id, s, sample_rate, channels))
            .collect();
    }
    pub fn is_empty(&self) -> bool {
        self.filters.is_empty()
    }
    /// Run the chain; returns planes to push.
    pub fn run(&mut self, planes: &[&[f32]]) -> &[Vec<f32>] {
        self.scratch.resize(planes.len(), Vec::new());
        for (d, s) in self.scratch.iter_mut().zip(planes) {
            d.clear();
            d.extend_from_slice(s);
        }
        for f in &mut self.filters {
            f.process(&mut self.scratch);
        }
        &self.scratch
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speex_method_attenuates_stationary_noise() {
        let mut f = SpectralSuppress::new(48000, 1, -30.0);
        let mut seed = 1u32;
        let mut noise = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            ((seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5) * 0.1
        };
        let mut in_e = 0.0;
        let mut out_e = 0.0;
        for blk in 0..300 {
            let mut p = vec![(0..480).map(|_| noise()).collect::<Vec<f32>>()];
            let e: f32 = p[0].iter().map(|x| x * x).sum();
            f.process(&mut p);
            if blk > 200 {
                in_e += e;
                out_e += p[0].iter().map(|x| x * x).sum::<f32>();
            }
        }
        // white noise only: strongly attenuated
        assert!(out_e < in_e * 0.1, "{out_e} vs {in_e}");
        // a tone well above the noise passes
        let (mut te, mut oe) = (0.0, 0.0);
        let mut ph = 0.0f32;
        for blk in 0..100 {
            let mut p = vec![(0..480)
                .map(|_| {
                    ph += 2.0 * std::f32::consts::PI * 440.0 / 48000.0;
                    0.3 * ph.sin() + noise()
                })
                .collect::<Vec<f32>>()];
            f.process(&mut p);
            if blk > 20 {
                te += 480.0 * 0.045;
                oe += p[0].iter().map(|x| x * x).sum::<f32>();
            }
        }
        assert!(oe > te * 0.7 && oe < te * 1.3, "{oe} vs {te}");
    }
    use serde_json::json;

    fn obj(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn gain_and_invert() {
        let mut g = create("gain_filter", &obj(json!({"db": -6.0206})), 48000, 1).unwrap();
        let mut p = vec![vec![1.0f32; 4]];
        g.process(&mut p);
        assert!((p[0][0] - 0.5).abs() < 1e-3);
        create("invert_polarity_filter", &Map::new(), 48000, 1)
            .unwrap()
            .process(&mut p);
        assert!(p[0][0] < 0.0);
    }

    #[test]
    fn gate_closes_on_quiet_and_opens_on_loud() {
        let mut g = create("noise_gate_filter", &Map::new(), 48000, 1).unwrap();
        let mut quiet = vec![vec![0.001f32; 4800]];
        g.process(&mut quiet);
        assert!(quiet[0][4799].abs() < 1e-6, "closed");
        let mut loud = vec![vec![0.5f32; 4800]];
        g.process(&mut loud);
        assert!(
            (loud[0][4799] - 0.5).abs() < 1e-3,
            "open after attack: {}",
            loud[0][4799]
        );
    }

    #[test]
    fn compressor_and_limiter_reduce_loud_signal() {
        let mut c = create("compressor_filter", &Map::new(), 48000, 1).unwrap();
        let mut p = vec![vec![0.9f32; 9600]];
        c.process(&mut p);
        // -0.9 dB in, threshold -18, ratio 10 => about -16.3 dB
        let db = mul_to_db(p[0][9599]);
        assert!((db + 16.3).abs() < 0.5, "{db}");
        let mut l = create("limiter_filter", &obj(json!({"threshold": -6.0})), 48000, 1).unwrap();
        let mut p = vec![vec![0.9f32; 4800]];
        l.process(&mut p);
        assert!(mul_to_db(p[0][4799]) <= -5.9, "{}", mul_to_db(p[0][4799]));
    }

    #[test]
    fn eq_flat_is_transparent_after_delay() {
        let mut e = create("basic_eq_filter", &Map::new(), 48000, 1).unwrap();
        let input: Vec<f32> = (0..4800).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
        let mut p = vec![input.clone()];
        e.process(&mut p);
        // output is the input delayed by 3 samples
        for i in 1000..1100 {
            assert!((p[0][i] - input[i - 3]).abs() < 1e-3, "{i}");
        }
    }

    #[test]
    fn expander_attenuates_below_threshold() {
        let mut e = create("expander_filter", &Map::new(), 48000, 1).unwrap();
        let mut p = vec![vec![0.001f32; 48000]]; // -60 dB, threshold -40, ratio 2
        e.process(&mut p);
        let db = mul_to_db(p[0][47999]);
        assert!((db + 80.0).abs() < 1.5, "{db}");
    }

    #[test]
    fn rnnoise_runs_with_fixed_latency() {
        let mut n = create("noise_suppress_filter_v2", &Map::new(), 48000, 2).unwrap();
        let mut p = vec![vec![0.1f32; 1024], vec![0.1f32; 1024]];
        n.process(&mut p);
        assert_eq!(p[0].len(), 1024);
        assert_eq!(p[0][0], 0.0); // first 480 samples are the latency pad
    }

    #[test]
    fn chain_skips_disabled_and_unknown() {
        let mut c = FilterChain::default();
        c.sync(
            &[
                ("gain_filter".into(), true, obj(json!({"db": 6.0206}))),
                ("gain_filter".into(), false, obj(json!({"db": 20.0}))),
                ("vst_filter".into(), true, Map::new()),
            ],
            48000,
            1,
        );
        let out = c.run(&[&[0.25f32; 4]]);
        assert!((out[0][0] - 0.5).abs() < 1e-3);
    }
}
