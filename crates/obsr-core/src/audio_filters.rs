//! Audio filters: port of plugins/obs-filters audio filters
//! (gain-filter.c, invert-audio-polarity.c, noise-gate-filter.c,
//! compressor-filter.c, expander-filter.c (expander / upward compressor),
//! limiter-filter.c, eq-filter.c, async-delay-filter.c).
//!
//! Setting keys and defaults are the same as OBS, so filters saved by OBS
//! in a scene collection work unchanged.
//!
//! noise_suppress_filter lives in noise_suppress.rs (RNNoise); VST comes
//! from the platform factory (obsr-win vst.rs).

use crate::audio::{db_to_mul, mul_to_db};
use crate::source::Filter;
use serde_json::{Map, Value};
use std::collections::VecDeque;

fn num(s: &Map<String, Value>, k: &str, d: f64) -> f64 {
    s.get(k).and_then(|v| v.as_f64()).unwrap_or(d)
}
fn string<'a>(s: &'a Map<String, Value>, k: &str, d: &'a str) -> &'a str {
    s.get(k).and_then(|v| v.as_str()).unwrap_or(d)
}

/// Time constant -> per-sample coefficient (gain_coefficient() in OBS).
fn gain_coefficient(sample_rate: u32, time_ms: f32) -> f32 {
    if time_ms <= 0.0 {
        return 0.0;
    }
    (-1.0 / (sample_rate as f32 * time_ms / 1000.0)).exp()
}

/// Envelope follower shared by compressor / limiter / expander
/// (analyze_envelope() in compressor-filter.c and expander-filter.c).
#[derive(Clone, Debug)]
struct Envelope {
    attack_gain: f32,
    release_gain: f32,
    rms: bool,
    value: Vec<f32>,
    /// running mean-square state per channel for RMS detection
    ms: Vec<f32>,
    rms_coef: f32,
}

impl Envelope {
    fn new(rate: u32, attack_ms: f32, release_ms: f32, rms: bool) -> Self {
        Self {
            attack_gain: gain_coefficient(rate, attack_ms),
            release_gain: gain_coefficient(rate, release_ms),
            rms,
            value: Vec::new(),
            ms: Vec::new(),
            // 10 ms RMS window like expander-filter.c's RMS_EST
            rms_coef: gain_coefficient(rate, 10.0),
        }
    }
    /// Returns the linear envelope for each sample (max over channels).
    fn analyze(&mut self, planes: &[&mut [f32]], out: &mut Vec<f32>) {
        let n = planes.first().map(|p| p.len()).unwrap_or(0);
        out.clear();
        out.resize(n, 0.0);
        self.value.resize(planes.len(), 0.0);
        self.ms.resize(planes.len(), 0.0);
        for (ch, p) in planes.iter().enumerate() {
            let mut env = self.value[ch];
            let mut ms = self.ms[ch];
            for (i, s) in p.iter().enumerate() {
                let x = if self.rms {
                    ms = self.rms_coef * ms + (1.0 - self.rms_coef) * s * s;
                    ms.sqrt()
                } else {
                    s.abs()
                };
                env = if x > env {
                    self.attack_gain * (env - x) + x
                } else {
                    self.release_gain * (env - x) + x
                };
                out[i] = out[i].max(env);
            }
            self.value[ch] = env;
            self.ms[ch] = ms;
        }
    }
}

#[derive(Clone, Debug)]
enum Kind {
    Gain(f32),
    Invert,
    NoiseGate {
        open: f32,
        close: f32,
        attack_rate: f32,
        release_rate: f32,
        hold: f32,
        is_open: bool,
        attenuation: f32,
        level: f32,
        held: f32,
    },
    /// compressor / limiter / expander / upward compressor share this.
    Dynamics {
        mode: DynMode,
        threshold: f32,
        ratio: f32,
        knee: f32,
        output_gain: f32,
        env: Envelope,
        buf: Vec<f32>,
        /// compressor sidechain source name
        sidechain: Option<String>,
    },
    Eq {
        low: f32,
        mid: f32,
        high: f32,
        lf: f32,
        hf: f32,
        state: Vec<[f32; 8]>,
        hist: Vec<[f32; 3]>,
    },
    Delay {
        frames: usize,
        lines: Vec<VecDeque<f32>>,
    },
    /// Platform filter (VST, noise suppression...) from the registered factory.
    External(External),
    Rnnoise(std::sync::Arc<parking_lot::Mutex<crate::noise_suppress::NoiseSuppress>>),
    Passthrough,
}

/// A filter implemented outside the core (obsr-win registers a factory).
pub trait ExternalFilter: Send {
    fn process(&mut self, planes: &mut [&mut [f32]]);
}

#[derive(Clone)]
pub struct External(std::sync::Arc<parking_lot::Mutex<Box<dyn ExternalFilter>>>);

impl std::fmt::Debug for External {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("External")
    }
}

/// (filter id, settings, sample rate) -> instance
pub type ExternalFactory = fn(&str, &Map<String, Value>, u32) -> Option<Box<dyn ExternalFilter>>;

static FACTORY: parking_lot::RwLock<Option<ExternalFactory>> = parking_lot::RwLock::new(None);

/// Register the platform's filter factory (vst_filter, noise_suppress_filter...).
pub fn set_external_factory(f: ExternalFactory) {
    *FACTORY.write() = Some(f);
}

/// Settings keys that change without re-creating the filter (VST plugin
/// state written back by the editor).
fn volatile_key(k: &str) -> bool {
    matches!(k, "chunk_data" | "chunk_hash")
}

fn same_settings(a: &Map<String, Value>, b: &Map<String, Value>) -> bool {
    let strip = |m: &Map<String, Value>| -> Map<String, Value> {
        m.iter()
            .filter(|(k, _)| !volatile_key(k))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    };
    strip(a) == strip(b)
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum DynMode {
    Compressor,
    Limiter,
    Expander,
    Upward,
}

/// One instantiated audio filter.
#[derive(Clone, Debug)]
pub struct AudioFilter {
    pub id: String,
    pub enabled: bool,
    settings: Map<String, Value>,
    kind: Kind,
}

/// Is this OBS filter id an audio filter?
pub fn is_audio_filter(id: &str) -> bool {
    matches!(
        id,
        "gain_filter"
            | "invert_polarity_filter"
            | "noise_gate_filter"
            | "compressor_filter"
            | "limiter_filter"
            | "expander_filter"
            | "upward_compressor_filter"
            | "basic_eq_filter"
            | "async_delay_filter"
            | "noise_suppress_filter"
            | "noise_suppress_filter_v2"
            | "vst_filter"
    )
}

impl AudioFilter {
    pub fn new(id: &str, settings: &Map<String, Value>, rate: u32) -> Self {
        let s = settings;
        let kind = match id {
            "gain_filter" => Kind::Gain(db_to_mul(num(s, "db", 0.0) as f32)),
            "invert_polarity_filter" => Kind::Invert,
            "noise_gate_filter" => {
                let attack = num(s, "attack_time", 25.0) as f32 / 1000.0;
                let release = num(s, "release_time", 150.0) as f32 / 1000.0;
                Kind::NoiseGate {
                    open: db_to_mul(num(s, "open_threshold", -26.0) as f32),
                    close: db_to_mul(num(s, "close_threshold", -32.0) as f32),
                    attack_rate: 1.0 / (attack * rate as f32).max(1.0),
                    release_rate: 1.0 / (release * rate as f32).max(1.0),
                    hold: num(s, "hold_time", 200.0) as f32 / 1000.0,
                    is_open: false,
                    attenuation: 0.0,
                    level: 0.0,
                    held: 0.0,
                }
            }
            "compressor_filter" => Kind::Dynamics {
                mode: DynMode::Compressor,
                threshold: num(s, "threshold", -18.0) as f32,
                ratio: num(s, "ratio", 10.0) as f32,
                knee: 0.0,
                output_gain: num(s, "output_gain", 0.0) as f32,
                env: Envelope::new(
                    rate,
                    num(s, "attack_time", 6.0) as f32,
                    num(s, "release_time", 60.0) as f32,
                    false,
                ),
                buf: Vec::new(),
                sidechain: Some(string(s, "sidechain_source", "none"))
                    .filter(|n| !n.is_empty() && *n != "none")
                    .map(String::from),
            },
            "limiter_filter" => Kind::Dynamics {
                mode: DynMode::Limiter,
                threshold: num(s, "threshold", -6.0) as f32,
                ratio: f32::INFINITY,
                knee: 0.0,
                output_gain: 0.0,
                // ATK_TIME 0.001 ms in limiter-filter.c
                env: Envelope::new(rate, 0.001, num(s, "release_time", 60.0) as f32, false),
                buf: Vec::new(),
                sidechain: None,
            },
            "expander_filter" | "upward_compressor_filter" => {
                let upward = id == "upward_compressor_filter";
                Kind::Dynamics {
                    mode: if upward {
                        DynMode::Upward
                    } else {
                        DynMode::Expander
                    },
                    threshold: num(s, "threshold", if upward { -20.0 } else { -40.0 }) as f32,
                    ratio: num(s, "ratio", if upward { 0.5 } else { 2.0 }) as f32,
                    knee: num(s, "knee_width", if upward { 10.0 } else { 0.0 }) as f32,
                    output_gain: num(s, "output_gain", 0.0) as f32,
                    env: Envelope::new(
                        rate,
                        num(s, "attack_time", 10.0) as f32,
                        num(s, "release_time", 50.0) as f32,
                        string(s, "detector", "RMS") == "RMS",
                    ),
                    buf: Vec::new(),
                    sidechain: None,
                }
            }
            "basic_eq_filter" => {
                // eq-filter.c: LOW_FREQ 800, HIGH_FREQ 5000
                let f = |hz: f32| 2.0 * (std::f32::consts::PI * hz / rate as f32).sin();
                Kind::Eq {
                    low: db_to_mul(num(s, "low", 0.0) as f32),
                    mid: db_to_mul(num(s, "mid", 0.0) as f32),
                    high: db_to_mul(num(s, "high", 0.0) as f32),
                    lf: f(800.0),
                    hf: f(5000.0),
                    state: Vec::new(),
                    hist: Vec::new(),
                }
            }
            "async_delay_filter" => Kind::Delay {
                frames: (num(s, "delay_ms", 0.0).max(0.0) * rate as f64 / 1000.0) as usize,
                lines: Vec::new(),
            },
            "noise_suppress_filter" | "noise_suppress_filter_v2" => {
                let method = if id == "noise_suppress_filter" {
                    "speex".to_string()
                } else {
                    string(s, "method", "rnnoise").to_string()
                };
                Kind::Rnnoise(std::sync::Arc::new(parking_lot::Mutex::new(
                    crate::noise_suppress::NoiseSuppress::with_intensity(
                        &method,
                        num(s, "suppress_level", -30.0),
                        num(s, "intensity", 1.0) as f32,
                        rate,
                    ),
                )))
            }
            other => FACTORY
                .read()
                .and_then(|f| f(other, s, rate))
                .map(|b| Kind::External(External(std::sync::Arc::new(parking_lot::Mutex::new(b)))))
                .unwrap_or(Kind::Passthrough),
        };
        Self {
            id: id.to_string(),
            enabled: true,
            settings: settings.clone(),
            kind,
        }
    }

    /// Process planar samples in place.
    pub fn process(&mut self, planes: &mut [&mut [f32]]) {
        if !self.enabled || planes.is_empty() {
            return;
        }
        let n = planes[0].len();
        match &mut self.kind {
            Kind::Passthrough => {}
            Kind::External(e) => e.0.lock().process(planes),
            Kind::Rnnoise(n) => n.lock().process(planes),
            Kind::Gain(g) => {
                for p in planes.iter_mut() {
                    p.iter_mut().for_each(|s| *s *= *g);
                }
            }
            Kind::Invert => {
                for p in planes.iter_mut() {
                    p.iter_mut().for_each(|s| *s = -*s);
                }
            }
            Kind::NoiseGate {
                open,
                close,
                attack_rate,
                release_rate,
                hold,
                is_open,
                attenuation,
                level,
                held,
            } => {
                // `held` counts samples; hold time is converted with the chain's rate
                for i in 0..n {
                    let cur = planes.iter().map(|p| p[i].abs()).fold(0.0f32, f32::max);
                    if cur > *open && !*is_open {
                        *is_open = true;
                    }
                    if *level < *close && *is_open {
                        *held = 0.0;
                        *is_open = false;
                    }
                    *level = level.max(cur) - *release_rate;
                    if *is_open {
                        *attenuation = (*attenuation + *attack_rate).min(1.0);
                    } else {
                        *held += 1.0;
                        if *held > *hold * NG_RATE.with(|r| r.get()) as f32 {
                            *attenuation = (*attenuation - *release_rate).max(0.0);
                        }
                    }
                    for p in planes.iter_mut() {
                        p[i] *= *attenuation;
                    }
                }
            }
            Kind::Dynamics {
                mode,
                threshold,
                ratio,
                knee,
                output_gain,
                env,
                buf,
                sidechain,
            } => {
                // compressor sidechain: the envelope follows another source
                let used = sidechain.as_ref().is_some_and(|name| {
                    SIDECHAIN.with(|sc| {
                        let sc = sc.borrow();
                        let Some(src) = sc.get(name) else {
                            return false;
                        };
                        let mut tmp: Vec<Vec<f32>> = src
                            .iter()
                            .map(|p| {
                                let mut v = p[p.len().saturating_sub(n)..].to_vec();
                                v.resize(n, 0.0);
                                v
                            })
                            .collect();
                        let mut refs: Vec<&mut [f32]> =
                            tmp.iter_mut().map(|v| v.as_mut_slice()).collect();
                        env.analyze(&mut refs, buf);
                        true
                    })
                });
                if !used {
                    env.analyze(planes, buf);
                }
                for i in 0..n {
                    let env_db = mul_to_db(buf[i]).max(-120.0);
                    let gain_db = dyn_gain(*mode, env_db, *threshold, *ratio, *knee);
                    let g = db_to_mul(gain_db + *output_gain);
                    for p in planes.iter_mut() {
                        p[i] *= g;
                    }
                }
            }
            Kind::Eq {
                low,
                mid,
                high,
                lf,
                hf,
                state,
                hist,
            } => {
                state.resize(planes.len(), [0.0; 8]);
                hist.resize(planes.len(), [0.0; 3]);
                for (ch, p) in planes.iter_mut().enumerate() {
                    let st = &mut state[ch];
                    let h = &mut hist[ch];
                    for s in p.iter_mut() {
                        let x = *s;
                        // 4-pole low pass (eq-filter.c)
                        st[0] += *lf * (x - st[0]);
                        st[1] += *lf * (st[0] - st[1]);
                        st[2] += *lf * (st[1] - st[2]);
                        st[3] += *lf * (st[2] - st[3]);
                        let l = st[3];
                        // 4-pole high pass
                        st[4] += *hf * (x - st[4]);
                        st[5] += *hf * (st[4] - st[5]);
                        st[6] += *hf * (st[5] - st[6]);
                        st[7] += *hf * (st[6] - st[7]);
                        let hp = h[2] - st[7];
                        let m = h[2] - (hp + l);
                        h[2] = h[1];
                        h[1] = h[0];
                        h[0] = x;
                        *s = l * *low + m * *mid + hp * *high;
                    }
                }
            }
            Kind::Delay { frames, lines } => {
                if *frames == 0 {
                    return;
                }
                lines.resize_with(planes.len(), VecDeque::new);
                for (ch, p) in planes.iter_mut().enumerate() {
                    let line = &mut lines[ch];
                    if line.len() < *frames {
                        line.extend(std::iter::repeat_n(0.0, *frames - line.len()));
                    }
                    for s in p.iter_mut() {
                        line.push_back(*s);
                        *s = line.pop_front().unwrap();
                    }
                }
            }
        }
    }
}

thread_local! {
    /// Latest output of every source on the audio thread, for compressor
    /// sidechains (OBS: obs_source_add_audio_capture_callback on the
    /// sidechain source). MEMORY: buffers are reused tick to tick.
    static SIDECHAIN: std::cell::RefCell<std::collections::HashMap<String, Vec<Vec<f32>>>> =
        Default::default();
}

/// Record a source's processed audio (planar, one tick) for sidechains.
pub fn store_sidechain(name: &str, planes: &[&[f32]]) {
    SIDECHAIN.with(|sc| {
        let mut sc = sc.borrow_mut();
        let e = sc.entry(name.to_string()).or_default();
        e.resize_with(planes.len(), Vec::new);
        for (d, s) in e.iter_mut().zip(planes) {
            d.clear();
            d.extend_from_slice(s);
        }
    });
}

/// Forget sources that no longer exist.
pub fn retain_sidechains(keep: &dyn Fn(&str) -> bool) {
    SIDECHAIN.with(|sc| sc.borrow_mut().retain(|k, _| keep(k)));
}

thread_local! {
    /// Sample rate used by the noise gate's hold timer (set by the chain).
    static NG_RATE: std::cell::Cell<u32> = const { std::cell::Cell::new(48_000) };
}

/// Gain reduction (dB, <= 0 for downward, >= 0 for upward) for one envelope value.
fn dyn_gain(mode: DynMode, env_db: f32, threshold: f32, ratio: f32, knee: f32) -> f32 {
    match mode {
        DynMode::Compressor | DynMode::Limiter => {
            let slope = if ratio.is_finite() {
                1.0 - 1.0 / ratio
            } else {
                1.0
            };
            (slope * (threshold - env_db)).min(0.0)
        }
        DynMode::Expander => {
            // below threshold: attenuate by (ratio - 1) per dB
            let diff = threshold - env_db;
            if diff > 0.0 {
                -(diff * (ratio - 1.0)).min(60.0)
            } else {
                0.0
            }
        }
        DynMode::Upward => {
            // upward compressor with soft knee: boost quiet parts up to threshold
            let slope = 1.0 - ratio;
            let diff = threshold - env_db;
            let g = if knee > 0.0 && diff.abs() < knee / 2.0 {
                slope * (diff + knee / 2.0).powi(2) / (2.0 * knee)
            } else if diff > 0.0 {
                slope * diff
            } else {
                0.0
            };
            g.clamp(0.0, 60.0)
        }
    }
}

/// The audio filter chain of one source. Rebuilt only when settings change,
/// so filter state (envelopes, delay lines) survives periodic syncs.
#[derive(Default, Debug)]
pub struct AudioFilterChain {
    rate: u32,
    filters: Vec<AudioFilter>,
}

impl AudioFilterChain {
    pub fn sync(&mut self, rate: u32, filters: &[Filter]) {
        let wanted: Vec<&Filter> = filters.iter().filter(|f| is_audio_filter(&f.id)).collect();
        let same = self.rate == rate
            && self.filters.len() == wanted.len()
            && self
                .filters
                .iter()
                .zip(&wanted)
                .all(|(a, b)| a.id == b.id && same_settings(&a.settings, &b.settings));
        if !same {
            self.rate = rate;
            self.filters = wanted
                .iter()
                .map(|f| AudioFilter::new(&f.id, &f.settings, rate))
                .collect();
        }
        for (a, b) in self.filters.iter_mut().zip(&wanted) {
            a.enabled = b.enabled;
        }
    }
    pub fn is_empty(&self) -> bool {
        self.filters.is_empty()
    }
    pub fn process(&mut self, planes: &mut [&mut [f32]]) {
        NG_RATE.with(|r| r.set(self.rate.max(1)));
        for f in &mut self.filters {
            f.process(planes);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn compressor_follows_sidechain() {
        let set = json!({"threshold": -20.0, "ratio": 10.0, "attack_time": 1, "release_time": 50, "sidechain_source": "Mic"});
        let mut f = AudioFilter::new("compressor_filter", set.as_object().unwrap(), 48_000);
        // quiet main signal, loud sidechain -> ducked
        let loud = vec![0.9f32; 1024];
        store_sidechain("Mic", &[&loud]);
        let mut a = vec![0.05f32; 1024];
        f.process(&mut [&mut a[..]]);
        assert!(a[1000] < 0.02, "ducked: {}", a[1000]);
        // silent sidechain -> untouched
        let quiet = vec![0.0f32; 1024];
        store_sidechain("Mic", &[&quiet]);
        let mut f = AudioFilter::new("compressor_filter", set.as_object().unwrap(), 48_000);
        let mut b = vec![0.05f32; 1024];
        f.process(&mut [&mut b[..]]);
        assert!((b[1000] - 0.05).abs() < 1e-4);
    }

    fn filt(id: &str, s: Value) -> AudioFilter {
        AudioFilter::new(id, s.as_object().unwrap(), 48_000)
    }
    fn run(f: &mut AudioFilter, input: &[f32]) -> Vec<f32> {
        let mut a = input.to_vec();
        f.process(&mut [a.as_mut_slice()]);
        a
    }

    #[test]
    fn gain_and_invert() {
        let mut g = filt("gain_filter", json!({"db": -6.0206}));
        assert!((run(&mut g, &[1.0])[0] - 0.5).abs() < 1e-3);
        let mut i = filt("invert_polarity_filter", json!({}));
        assert_eq!(run(&mut i, &[0.25]), vec![-0.25]);
    }

    #[test]
    fn noise_gate_closes_on_silence_and_opens_on_signal() {
        let mut g = filt("noise_gate_filter", json!({}));
        let quiet = vec![0.001f32; 48_000];
        let out = run(&mut g, &quiet);
        assert!(out[47_999].abs() < 1e-6);
        let loud = vec![0.5f32; 4_800];
        let out = run(&mut g, &loud);
        assert!((out[4_799] - 0.5).abs() < 1e-3, "{}", out[4_799]);
    }

    #[test]
    fn limiter_holds_threshold() {
        let mut l = filt("limiter_filter", json!({"threshold": -6.0}));
        let out = run(&mut l, &vec![1.0f32; 4_800]);
        assert!(mul_to_db(out[4_799]) <= -5.9, "{}", mul_to_db(out[4_799]));
    }

    #[test]
    fn compressor_reduces_loud() {
        let mut c = filt(
            "compressor_filter",
            json!({"ratio": 4.0, "threshold": -20.0}),
        );
        let out = run(&mut c, &vec![1.0f32; 9_600]);
        // 0 dB in, 20 dB over threshold at 4:1 -> -15 dB
        assert!(
            (mul_to_db(out[9_599]) + 15.0).abs() < 0.5,
            "{}",
            mul_to_db(out[9_599])
        );
    }

    #[test]
    fn expander_attenuates_below_threshold() {
        let mut e = filt("expander_filter", json!({"detector": "peak"}));
        let x = db_to_mul(-50.0);
        let out = run(&mut e, &vec![x; 9_600]);
        // 10 dB below -40 at 2:1 -> extra -10 dB
        assert!((mul_to_db(out[9_599]) + 60.0).abs() < 0.5);
    }

    #[test]
    fn eq_flat_is_identity_after_settle() {
        let mut e = filt("basic_eq_filter", json!({}));
        let input: Vec<f32> = (0..4800).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
        let out = run(&mut e, &input);
        // flat EQ reconstructs the input delayed by 3 samples
        for i in 100..4800 {
            assert!((out[i] - input[i - 3]).abs() < 1e-4);
        }
    }

    #[test]
    fn delay_shifts_samples() {
        let mut d = filt("async_delay_filter", json!({"delay_ms": 1}));
        let mut input = vec![0.0f32; 96];
        input[0] = 1.0;
        let out = run(&mut d, &input);
        assert_eq!(out[48], 1.0);
        assert_eq!(out[0], 0.0);
    }

    #[test]
    fn chain_keeps_state_when_unchanged() {
        let f = Filter {
            id: "async_delay_filter".into(),
            name: "d".into(),
            enabled: true,
            settings: json!({"delay_ms": 1}).as_object().unwrap().clone(),
        };
        let mut c = AudioFilterChain::default();
        c.sync(48_000, std::slice::from_ref(&f));
        let mut a = vec![1.0f32; 10];
        c.process(&mut [a.as_mut_slice()]);
        c.sync(48_000, std::slice::from_ref(&f));
        let mut b = vec![0.0f32; 48];
        c.process(&mut [b.as_mut_slice()]);
        assert_eq!(b[38], 1.0); // delayed samples from the first block survived
    }
}
