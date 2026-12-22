//! Audio: dB/fader math (port of obs-audio-controls.c) and the tick mixer
//! (port of the core of obs-audio.c / obs-source.c audio rendering).
//!
//! MEMORY: libobs allocates, for every audio source,
//! `MAX_AUDIO_MIXES(6) * MAX_AUDIO_CHANNELS(8) * 1024 * 4 B = 192 KiB` of output
//! buffers up front, even though for plain input sources every enabled mix
//! receives identical samples. obs-rs keeps ONE output buffer per source,
//! sized to the actual channel count (stereo: 8 KiB), and adds it into each
//! enabled track. Mix buffers are only allocated for tracks that have at
//! least one consumer (encoder / monitor).

use std::collections::VecDeque;

pub const AUDIO_OUTPUT_FRAMES: usize = 1024;
pub const MAX_AUDIO_MIXES: usize = 6;
pub const MAX_AUDIO_CHANNELS: usize = 8;

// ---------------------------------------------------------------- dB math

pub fn db_to_mul(db: f32) -> f32 {
    if db.is_finite() {
        10f32.powf(db / 20.0)
    } else {
        0.0
    }
}
pub fn mul_to_db(mul: f32) -> f32 {
    if mul == 0.0 {
        f32::NEG_INFINITY
    } else {
        20.0 * mul.log10()
    }
}

/// Fader curve types (enum obs_fader_type).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum FaderType {
    #[default]
    Cubic,
    Iec,
    Log,
}

const LOG_OFFSET_DB: f32 = 6.0;
const LOG_RANGE_DB: f32 = 96.0;
const LOG_OFFSET_VAL: f32 = -0.778_151_25;
const LOG_RANGE_VAL: f32 = -2.008_600_2;

impl FaderType {
    /// Slider position (0..1) -> dB.
    pub fn def_to_db(self, def: f32) -> f32 {
        match self {
            FaderType::Cubic => {
                if def == 1.0 {
                    0.0
                } else if def <= 0.0 {
                    f32::NEG_INFINITY
                } else {
                    mul_to_db(def * def * def)
                }
            }
            FaderType::Iec => {
                if def == 1.0 {
                    return 0.0;
                } else if def <= 0.0 {
                    return f32::NEG_INFINITY;
                }
                if def >= 0.75 {
                    (def - 1.0) / 0.25 * 9.0
                } else if def >= 0.5 {
                    (def - 0.75) / 0.25 * 11.0 - 9.0
                } else if def >= 0.3 {
                    (def - 0.5) / 0.2 * 10.0 - 20.0
                } else if def >= 0.15 {
                    (def - 0.3) / 0.15 * 10.0 - 30.0
                } else if def >= 0.075 {
                    (def - 0.15) / 0.075 * 10.0 - 40.0
                } else if def >= 0.025 {
                    (def - 0.075) / 0.05 * 10.0 - 50.0
                } else if def >= 0.001 {
                    (def - 0.025) / 0.025 * 90.0 - 60.0
                } else {
                    f32::NEG_INFINITY
                }
            }
            FaderType::Log => {
                if def >= 1.0 {
                    0.0
                } else if def <= 0.0 {
                    f32::NEG_INFINITY
                } else {
                    -(LOG_RANGE_DB + LOG_OFFSET_DB)
                        * ((LOG_RANGE_DB + LOG_OFFSET_DB) / LOG_OFFSET_DB).powf(-def)
                        + LOG_OFFSET_DB
                }
            }
        }
    }

    /// dB -> slider position (0..1).
    pub fn db_to_def(self, db: f32) -> f32 {
        match self {
            FaderType::Cubic => {
                if db == 0.0 {
                    1.0
                } else if db == f32::NEG_INFINITY {
                    0.0
                } else {
                    db_to_mul(db).cbrt()
                }
            }
            FaderType::Iec => {
                if db == 0.0 {
                    return 1.0;
                } else if db == f32::NEG_INFINITY {
                    return 0.0;
                }
                if db >= -9.0 {
                    (db + 9.0) / 9.0 * 0.25 + 0.75
                } else if db >= -20.0 {
                    (db + 20.0) / 11.0 * 0.25 + 0.5
                } else if db >= -30.0 {
                    (db + 30.0) / 10.0 * 0.2 + 0.3
                } else if db >= -40.0 {
                    (db + 40.0) / 10.0 * 0.15 + 0.15
                } else if db >= -50.0 {
                    (db + 50.0) / 10.0 * 0.075 + 0.075
                } else if db >= -60.0 {
                    (db + 60.0) / 10.0 * 0.05 + 0.025
                } else if db >= -114.0 {
                    (db + 150.0) / 90.0 * 0.025
                } else {
                    0.0
                }
            }
            FaderType::Log => {
                if db >= 0.0 {
                    1.0
                } else if db <= -96.0 {
                    0.0
                } else {
                    (-(-db + LOG_OFFSET_DB).log10() - LOG_RANGE_VAL)
                        / (LOG_OFFSET_VAL - LOG_RANGE_VAL)
                }
            }
        }
    }
}

// ---------------------------------------------------------------- per-source audio

pub fn frames_to_ns(sample_rate: u32, frames: usize) -> u64 {
    (frames as u128 * 1_000_000_000u128 / sample_rate as u128) as u64
}
pub fn ns_to_frames(sample_rate: u32, ns: u64) -> usize {
    ((ns as u128 * sample_rate as u128 + 500_000_000) / 1_000_000_000u128) as usize
}

/// Settings > Audio "Peak Meter Type": false = sample peak, true = true
/// peak (4x oversampled, like libobs volmeter get_true_peak).
pub static TRUE_PEAK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Inter-sample peak estimate: cubic (Catmull-Rom) interpolation at 1/4,
/// 2/4, 3/4 between samples.
pub fn true_peak(x: &[f32]) -> f32 {
    let mut peak = x.iter().fold(0f32, |m, v| m.max(v.abs()));
    if x.len() < 4 {
        return peak;
    }
    for w in x.windows(4) {
        let (p0, p1, p2, p3) = (w[0], w[1], w[2], w[3]);
        for t in [0.25f32, 0.5, 0.75] {
            let v = 0.5
                * (2.0 * p1
                    + (-p0 + p2) * t
                    + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * t * t
                    + (-p0 + 3.0 * p1 - 3.0 * p2 + p3) * t * t * t);
            peak = peak.max(v.abs());
        }
    }
    peak
}

/// Peak/magnitude meter values for one tick (per channel, in dB).
#[derive(Clone, Debug, Default)]
pub struct Levels {
    pub peak_db: Vec<f32>,
    pub rms_db: Vec<f32>,
    /// peak before the volume (input level indicator)
    pub input_db: Vec<f32>,
}

/// Captions audio tap (OBSBasic captions: audio of one chosen source, mono).
type CaptionSink = Box<dyn FnMut(u32, &[f32]) + Send>;
static CAPTION_TAP: parking_lot::Mutex<Option<(String, CaptionSink)>> =
    parking_lot::Mutex::new(None);

/// Route `source`'s processed audio (downmixed to mono) to `sink(rate, samples)`;
/// `None` removes the tap.
pub fn set_caption_tap(t: Option<(String, CaptionSink)>) {
    *CAPTION_TAP.lock() = t;
}

fn caption_tap(name: &str, rate: u32, planes: &[&[f32]]) {
    let mut g = CAPTION_TAP.lock();
    let Some((n, sink)) = g.as_mut() else { return };
    if n != name || planes.is_empty() {
        return;
    }
    let k = 1.0 / planes.len() as f32;
    let mono: Vec<f32> = (0..planes[0].len())
        .map(|i| planes.iter().map(|p| p[i]).sum::<f32>() * k)
        .collect();
    sink(rate, &mono);
}

/// Audio state of one source. Samples are planar f32 at the mixer's sample rate.
pub struct SourceAudio {
    pub name: String,
    pub channels: usize,
    /// Linear user volume (obs_source_set_volume).
    pub volume: f32,
    pub muted: bool,
    /// Bit mask of enabled tracks (obs_source_set_audio_mixers), default all.
    pub mixers: u32,
    /// Balance 0..1, 0.5 = center (stereo only).
    pub balance: f32,
    /// OBS_SOURCE_FLAG_FORCE_MONO (downmix_to_mono_planar).
    pub force_mono: bool,
    /// Sync offset in ns (may be negative).
    pub sync_offset: i64,
    /// Timestamp of the first sample in `input`.
    input_ts: Option<u64>,
    input: Vec<VecDeque<f32>>,
    /// MEMORY: single output buffer, `channels * AUDIO_OUTPUT_FRAMES`.
    output: Vec<f32>,
    out_valid: bool,
    out_start: usize,
    pub levels: Levels,
    /// Audio filters (obs-filters), applied before volume like libobs.
    pub filters: crate::audio_filters::AudioFilterChain,
    /// Push-to-talk / push-to-mute.
    pub push: crate::hotkey::PushToState,
    /// Not 0: monitored. The monitor hears the source even while it is muted
    /// (on_audio_playback ignores the mute flag).
    pub monitoring: i64,
    /// How far behind the mix clock this source's newest samples arrived
    /// in the last tick (ns); drives adaptive audio buffering.
    late_ns: u64,
    /// scene transition gain at the start and end of the next tick
    /// (obs_transition_audio_render mix_a / mix_b); monitoring is unaffected
    pub fade: (f32, f32),
    /// muted in the last tick: monitoring only
    out_silent: bool,
    /// tracks this source is silent in (clear_audio_output_buf: monitored
    /// audio that a desktop capture already picks up)
    pub silenced: u32,
}

/// Max samples kept per channel before dropping old audio (1 s @ 48k), mirrors MAX_BUF_SIZE intent.
const MAX_INPUT_FRAMES: usize = 48_000;

impl SourceAudio {
    pub fn new(name: impl Into<String>, channels: usize) -> Self {
        let channels = channels.clamp(1, MAX_AUDIO_CHANNELS);
        Self {
            name: name.into(),
            channels,
            volume: 1.0,
            muted: false,
            mixers: 0x3F,
            balance: 0.5,
            force_mono: false,
            sync_offset: 0,
            input_ts: None,
            input: (0..channels).map(|_| VecDeque::new()).collect(),
            output: Vec::new(), // allocated lazily on first render
            out_valid: false,
            out_start: 0,
            levels: Levels::default(),
            filters: Default::default(),
            push: Default::default(),
            monitoring: 0,
            late_ns: 0,
            fade: (1.0, 1.0),
            out_silent: false,
            silenced: 0,
        }
    }

    /// Push planar samples captured at `ts` (ns). Port of source_output_audio_data
    /// simplified: gaps are filled with silence, overlaps are trimmed.
    pub fn push(&mut self, sample_rate: u32, ts: u64, planes: &[&[f32]]) {
        let ts = (ts as i64 + self.sync_offset).max(0) as u64;
        let frames = planes.first().map(|p| p.len()).unwrap_or(0);
        if frames == 0 {
            return;
        }
        match self.input_ts {
            None => self.input_ts = Some(ts),
            Some(start) => {
                let buffered = self.input[0].len();
                let expected = start + frames_to_ns(sample_rate, buffered);
                let diff = ts as i64 - expected as i64;
                // > 70 ms jump (TS_SMOOTHING_THRESHOLD in libobs) -> resync
                if diff.unsigned_abs() > 70_000_000 {
                    if diff > 0 {
                        let gap = ns_to_frames(sample_rate, diff as u64).min(MAX_INPUT_FRAMES);
                        for ch in &mut self.input {
                            ch.extend(std::iter::repeat_n(0.0, gap));
                        }
                    } else {
                        for ch in &mut self.input {
                            ch.clear();
                        }
                        self.input_ts = Some(ts);
                    }
                }
            }
        }
        for (ch, buf) in self.input.iter_mut().enumerate() {
            let src = planes.get(ch).or(planes.first()).unwrap();
            buf.extend(src.iter().copied());
        }
        let over = self.input[0].len().saturating_sub(MAX_INPUT_FRAMES);
        if over > 0 {
            for ch in &mut self.input {
                ch.drain(..over);
            }
            self.input_ts = self.input_ts.map(|t| t + frames_to_ns(sample_rate, over));
        }
    }

    /// Pull this source's samples for the tick [start, end). Port of
    /// audio_render/mix_audio start_point handling.
    fn render(&mut self, sample_rate: u32, start: u64, end: u64) {
        self.out_valid = false;
        self.late_ns = 0;
        let Some(in_ts) = self.input_ts else { return };
        if in_ts >= end {
            return;
        }
        // drop samples older than the tick
        if in_ts < start {
            // samples for time already mixed: the source is behind the mix
            // clock (obs-audio.c add_audio_buffering)
            if !self.input[0].is_empty() {
                self.late_ns = start - in_ts;
            }
            let drop = ns_to_frames(sample_rate, start - in_ts).min(self.input[0].len());
            for ch in &mut self.input {
                ch.drain(..drop);
            }
            self.input_ts = Some(in_ts + frames_to_ns(sample_rate, drop));
        }
        let in_ts = self.input_ts.unwrap();
        let start_point = if in_ts > start {
            ns_to_frames(sample_rate, in_ts - start)
        } else {
            0
        };
        if start_point >= AUDIO_OUTPUT_FRAMES {
            return;
        }
        let want = AUDIO_OUTPUT_FRAMES - start_point;
        if self.input[0].len() < want {
            return; // audio_pending: not enough data yet
        }
        if self.output.len() != self.channels * AUDIO_OUTPUT_FRAMES {
            self.output = vec![0.0; self.channels * AUDIO_OUTPUT_FRAMES];
        }
        // raw samples -> filter chain -> volume/balance (libobs order)
        for ch in 0..self.channels {
            let out = &mut self.output[ch * AUDIO_OUTPUT_FRAMES..(ch + 1) * AUDIO_OUTPUT_FRAMES];
            out[..start_point].fill(0.0);
            for (o, s) in out[start_point..]
                .iter_mut()
                .zip(self.input[ch].drain(..want))
            {
                *o = s;
            }
        }
        if !self.filters.is_empty() {
            let mut planes: Vec<&mut [f32]> = self
                .output
                .chunks_mut(AUDIO_OUTPUT_FRAMES)
                .map(|c| &mut c[start_point..])
                .collect();
            self.filters.process(&mut planes);
        }
        if self.force_mono && self.channels > 1 {
            let n = self.channels;
            for i in start_point..AUDIO_OUTPUT_FRAMES {
                let avg = (0..n)
                    .map(|c| self.output[c * AUDIO_OUTPUT_FRAMES + i])
                    .sum::<f32>()
                    / n as f32;
                for c in 0..n {
                    self.output[c * AUDIO_OUTPUT_FRAMES + i] = avg;
                }
            }
        }
        let silenced = self.muted || self.push.muted(start);
        let vol = self.volume;
        self.out_silent = silenced;
        // push-to-talk / push-to-mute empties the meter, a plain mute does not
        let meter = if silenced && !self.muted { 0.0 } else { vol };
        let (bl, br) = balance_gains(self.balance);
        self.levels.peak_db.resize(self.channels, f32::NEG_INFINITY);
        self.levels.rms_db.resize(self.channels, f32::NEG_INFINITY);
        self.levels.input_db.resize(self.channels, f32::NEG_INFINITY);
        for ch in 0..self.channels {
            let g = vol
                * match (self.channels, ch) {
                    (2, 0) => bl,
                    (2, _) => br,
                    _ => 1.0,
                };
            let out = &mut self.output
                [ch * AUDIO_OUTPUT_FRAMES + start_point..(ch + 1) * AUDIO_OUTPUT_FRAMES];
            let (mut peak, mut sum) = (0f32, 0f64);
            for v in out.iter() {
                peak = peak.max(v.abs());
                sum += (v * v) as f64;
            }
            if TRUE_PEAK.load(std::sync::atomic::Ordering::Relaxed) {
                peak = true_peak(out);
            }
            for o in out.iter_mut() {
                *o *= g;
            }
            self.levels.input_db[ch] = mul_to_db(peak);
            self.levels.peak_db[ch] = mul_to_db(peak * meter);
            self.levels.rms_db[ch] = mul_to_db(((sum / want as f64).sqrt()) as f32 * meter);
        }
        self.input_ts = Some(in_ts + frames_to_ns(sample_rate, want));
        self.out_start = start_point;
        self.out_valid = true;
    }

    pub fn allocated_bytes(&self) -> usize {
        self.output.capacity() * 4 + self.input.iter().map(|c| c.capacity() * 4).sum::<usize>()
    }
}

/// Same pan law as libobs' default (OBS_BALANCE_TYPE_SINE_LAW).
fn balance_gains(bal: f32) -> (f32, f32) {
    if (bal - 0.5).abs() < f32::EPSILON {
        return (1.0, 1.0);
    }
    let l = (std::f32::consts::FRAC_PI_2 * (1.0 - bal)).sin() * std::f32::consts::SQRT_2;
    let r = (std::f32::consts::FRAC_PI_2 * bal).sin() * std::f32::consts::SQRT_2;
    (l.min(1.0), r.min(1.0))
}

/// Mixed output for one tick: planar, `channels * AUDIO_OUTPUT_FRAMES` per active track.
pub struct MixOutput<'a> {
    pub timestamp: u64,
    pub tracks: [Option<&'a [f32]>; MAX_AUDIO_MIXES],
}

/// Tick-based mixer (port of audio_callback in obs-audio.c, without the
/// adaptive buffering heuristics which are handled by the caller's clock).
pub struct AudioMixer {
    pub sample_rate: u32,
    pub channels: usize,
    pub sources: Vec<SourceAudio>,
    /// Bit mask of tracks that have consumers. Only these get buffers.
    active_tracks: u32,
    mixes: [Vec<f32>; MAX_AUDIO_MIXES],
    /// MEMORY: allocated only while some source is monitored.
    monitor: Vec<f32>,
    monitor_valid: bool,
    next_ts: u64,
    /// obs-audio.c total_buffering_ticks
    buffering_ticks: u32,
    /// [Audio] fixed buffering (OBS "LowLatencyAudioBuffering" off and
    /// fixed mode): buffering is set to the maximum up front.
    pub fixed_buffering: bool,
    /// Log of buffering changes: (added ms, total ms, source).
    pub buffering_log: Vec<(u64, u64, String)>,
}

/// obs-audio.c MAX_BUFFERING_TICKS (45 ticks of 1024 frames ~ 960 ms @ 48k).
pub const MAX_BUFFERING_TICKS: u32 = 45;

impl AudioMixer {
    pub fn new(sample_rate: u32, channels: usize) -> Self {
        Self {
            sample_rate,
            channels: channels.clamp(1, MAX_AUDIO_CHANNELS),
            sources: Vec::new(),
            active_tracks: 0,
            mixes: Default::default(),
            monitor: Vec::new(),
            monitor_valid: false,
            next_ts: 0,
            buffering_ticks: 1,
            fixed_buffering: false,
            buffering_log: Vec::new(),
        }
    }

    /// Current audio buffering (how far the mix runs behind real time).
    pub fn buffering_ns(&self) -> u64 {
        let t = if self.fixed_buffering {
            MAX_BUFFERING_TICKS
        } else {
            self.buffering_ticks
        };
        t as u64 * self.tick_duration_ns()
    }

    /// add_audio_buffering: grow the buffering by the ticks the latest
    /// source needs (never shrinks, like libobs), capped at the maximum.
    fn adapt_buffering(&mut self) {
        if self.fixed_buffering || self.buffering_ticks >= MAX_BUFFERING_TICKS {
            return;
        }
        let tick = self.tick_duration_ns();
        let Some(src) = self.sources.iter().max_by_key(|s| s.late_ns) else {
            return;
        };
        if src.late_ns == 0 {
            return;
        }
        let add = (src.late_ns.div_ceil(tick) as u32)
            .min(MAX_BUFFERING_TICKS - self.buffering_ticks)
            .max(1);
        self.buffering_ticks += add;
        let entry = (
            add as u64 * tick / 1_000_000,
            self.buffering_ticks as u64 * tick / 1_000_000,
            src.name.clone(),
        );
        log::info!(
            "adding {} milliseconds of audio buffering, total audio buffering is now {} milliseconds (source: {})",
            entry.0, entry.1, entry.2
        );
        self.buffering_log.push(entry);
    }

    pub fn tick_duration_ns(&self) -> u64 {
        frames_to_ns(self.sample_rate, AUDIO_OUTPUT_FRAMES)
    }

    /// Enable/disable a track (called when encoders connect/disconnect).
    pub fn set_track_active(&mut self, track: usize, active: bool) {
        if active {
            self.active_tracks |= 1 << track;
        } else {
            self.active_tracks &= !(1 << track);
            self.mixes[track] = Vec::new(); // MEMORY: free unused track
        }
    }

    pub fn source_mut(&mut self, name: &str) -> Option<&mut SourceAudio> {
        self.sources.iter_mut().find(|s| s.name == name)
    }

    /// Timestamp of the next tick (audio clock, ns).
    pub fn next_ts(&self) -> u64 {
        self.next_ts
    }

    pub fn set_start_time(&mut self, ts: u64) {
        self.next_ts = ts;
    }

    /// Mix one tick of AUDIO_OUTPUT_FRAMES starting at the internal clock.
    pub fn tick(&mut self) -> MixOutput<'_> {
        let start = self.next_ts;
        let end = start + self.tick_duration_ns();
        self.next_ts = end;
        let size = self.channels * AUDIO_OUTPUT_FRAMES;

        for t in 0..MAX_AUDIO_MIXES {
            if self.active_tracks & (1 << t) != 0 {
                if self.mixes[t].len() != size {
                    self.mixes[t] = vec![0.0; size];
                } else {
                    self.mixes[t].fill(0.0);
                }
            }
        }

        let any_monitor = self.sources.iter().any(|s| s.monitoring != 0);
        self.monitor_valid = any_monitor;
        if any_monitor {
            if self.monitor.len() != size {
                self.monitor = vec![0.0; size];
            } else {
                self.monitor.fill(0.0);
            }
        } else {
            self.monitor = Vec::new();
        }
        for src in &mut self.sources {
            src.render(self.sample_rate, start, end);
            if !src.out_valid {
                continue;
            }
            {
                let planes: Vec<&[f32]> = src.output.chunks(AUDIO_OUTPUT_FRAMES).collect();
                crate::audio_filters::store_sidechain(&src.name, &planes);
                caption_tap(&src.name, self.sample_rate, &planes);
            }
            if src.monitoring != 0 {
                for ch in 0..self.channels {
                    let sch = if src.channels == 1 {
                        0
                    } else if ch < src.channels {
                        ch
                    } else {
                        continue;
                    };
                    let a = &src.output[sch * AUDIO_OUTPUT_FRAMES..(sch + 1) * AUDIO_OUTPUT_FRAMES];
                    let m =
                        &mut self.monitor[ch * AUDIO_OUTPUT_FRAMES..(ch + 1) * AUDIO_OUTPUT_FRAMES];
                    for (o, s) in m[src.out_start..].iter_mut().zip(&a[src.out_start..]) {
                        *o += *s;
                    }
                }
            }
            if src.out_silent {
                continue;
            }
            for t in 0..MAX_AUDIO_MIXES {
                let bit = 1 << t;
                if self.active_tracks & bit == 0 || src.mixers & bit == 0 || src.silenced & bit != 0 {
                    continue;
                }
                let mix = &mut self.mixes[t];
                for ch in 0..self.channels {
                    // mono sources are upmixed to every output channel
                    let sch = if src.channels == 1 {
                        0
                    } else if ch < src.channels {
                        ch
                    } else {
                        continue;
                    };
                    let a = &src.output[sch * AUDIO_OUTPUT_FRAMES..(sch + 1) * AUDIO_OUTPUT_FRAMES];
                    let m = &mut mix[ch * AUDIO_OUTPUT_FRAMES..(ch + 1) * AUDIO_OUTPUT_FRAMES];
                    let (g0, g1) = src.fade;
                    if (g0, g1) == (1.0, 1.0) {
                        for (o, s) in m[src.out_start..].iter_mut().zip(&a[src.out_start..]) {
                            *o += *s;
                        }
                    } else {
                        let k = (g1 - g0) / AUDIO_OUTPUT_FRAMES as f32;
                        for i in src.out_start..AUDIO_OUTPUT_FRAMES {
                            m[i] += a[i] * (g0 + k * i as f32);
                        }
                    }
                }
            }
        }

        self.adapt_buffering();
        // clamp like audio-io's clamp_audio_output
        let mut tracks: [Option<&[f32]>; MAX_AUDIO_MIXES] = Default::default();
        for (t, m) in self.mixes.iter_mut().enumerate() {
            if self.active_tracks & (1 << t) != 0 {
                for v in m.iter_mut() {
                    *v = v.clamp(-1.0, 1.0);
                }
            }
        }
        for (t, m) in self.mixes.iter().enumerate() {
            if self.active_tracks & (1 << t) != 0 {
                tracks[t] = Some(m.as_slice());
            }
        }
        MixOutput {
            timestamp: start,
            tracks,
        }
    }

    /// Monitoring mix of the last tick (planar), if any source is monitored.
    pub fn monitor_mix(&self) -> Option<&[f32]> {
        self.monitor_valid.then_some(self.monitor.as_slice())
    }

    pub fn allocated_bytes(&self) -> usize {
        self.monitor.capacity() * 4
            + self.mixes.iter().map(|m| m.capacity() * 4).sum::<usize>()
            + self
                .sources
                .iter()
                .map(|s| s.allocated_bytes())
                .sum::<usize>()
    }
}

// ---------------------------------------------------------------- resampler

/// Linear resampler to the mixer rate (libobs uses swresample; this keeps
/// one tiny state per source instead of a full resampler context).
pub struct Resampler {
    from: u32,
    to: u32,
    /// Position in the virtual stream `[last, input[0], input[1], ...]`.
    pos: f64,
    last: Vec<f32>,
}

impl Resampler {
    pub fn new(from: u32, to: u32, channels: usize) -> Self {
        Self {
            from,
            to,
            pos: 1.0,
            last: vec![0.0; channels],
        }
    }
    pub fn rate(&self) -> u32 {
        self.from
    }
    pub fn process(&mut self, input: &[&[f32]], out: &mut Vec<Vec<f32>>) {
        let ch = input.len();
        out.resize(ch, Vec::new());
        for o in out.iter_mut() {
            o.clear();
        }
        if self.from == self.to {
            for (o, i) in out.iter_mut().zip(input) {
                o.extend_from_slice(i);
            }
            return;
        }
        if self.last.len() != ch {
            self.last = vec![0.0; ch];
        }
        let n = input.first().map(|p| p.len()).unwrap_or(0);
        let step = self.from as f64 / self.to as f64;
        let at = |c: usize, k: usize, last: &[f32]| if k == 0 { last[c] } else { input[c][k - 1] };
        while (self.pos.floor() as usize) < n {
            let i = self.pos.floor() as usize;
            let frac = (self.pos - i as f64) as f32;
            for c in 0..ch {
                let a = at(c, i, &self.last);
                let b = at(c, i + 1, &self.last);
                out[c].push(a + (b - a) * frac);
            }
            self.pos += step;
        }
        self.pos -= n as f64;
        if n > 0 {
            for c in 0..ch {
                self.last[c] = input[c][n - 1];
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn true_peak_exceeds_sample_peak() {
        // a sine sampled off its crest: samples at ±0.7071, true peak ~1
        let x: Vec<f32> = (0..64)
            .map(|n| (std::f32::consts::FRAC_PI_4 + n as f32 * std::f32::consts::FRAC_PI_2).sin())
            .collect();
        let sp = x.iter().fold(0f32, |m, v| m.max(v.abs()));
        let tp = super::true_peak(&x);
        assert!(sp < 0.71 && tp > 0.85, "{sp} {tp}");
    }

    use super::*;

    #[test]
    fn fader_roundtrip() {
        for f in [FaderType::Cubic, FaderType::Iec, FaderType::Log] {
            for db in [-50.0f32, -20.0, -6.0, -1.0] {
                let d = f.db_to_def(db);
                assert!((f.def_to_db(d) - db).abs() < 0.05, "{f:?} {db} {d}");
            }
        }
        assert!((db_to_mul(-6.0206) - 0.5).abs() < 1e-4);
    }

    #[test]
    fn mixes_two_sources_into_enabled_tracks() {
        let mut m = AudioMixer::new(48_000, 2);
        m.set_track_active(0, true);
        m.set_track_active(1, true);
        let mut a = SourceAudio::new("mic", 1);
        a.mixers = 0b01;
        let mut b = SourceAudio::new("desktop", 2);
        b.volume = 0.5;
        let ones = vec![0.25f32; 2048];
        a.push(48_000, 0, &[&ones]);
        b.push(48_000, 0, &[&ones, &ones]);
        m.sources.push(a);
        m.sources.push(b);
        let out = m.tick();
        let t0 = out.tracks[0].unwrap();
        let t1 = out.tracks[1].unwrap();
        assert!((t0[0] - 0.375).abs() < 1e-6); // 0.25 + 0.125
        assert!((t0[AUDIO_OUTPUT_FRAMES] - 0.375).abs() < 1e-6); // mono upmixed to R
        assert!((t1[0] - 0.125).abs() < 1e-6); // mic not on track 2
        assert!(out.tracks[2].is_none());
    }

    #[test]
    fn late_source_starts_mid_tick() {
        let mut m = AudioMixer::new(48_000, 1);
        m.set_track_active(0, true);
        let mut a = SourceAudio::new("a", 1);
        let half = frames_to_ns(48_000, 512);
        a.push(48_000, half, &[&vec![1.0f32; 4096]]);
        m.sources.push(a);
        let out = m.tick();
        let t = out.tracks[0].unwrap();
        assert_eq!(t[511], 0.0);
        assert_eq!(t[512], 1.0);
    }

    #[test]
    fn muted_source_is_still_monitored() {
        let mut m = AudioMixer::new(48_000, 1);
        m.set_track_active(0, true);
        let mut a = SourceAudio::new("a", 1);
        a.monitoring = 2;
        a.muted = true;
        m.sources.push(a);
        m.set_start_time(0);
        let samples = vec![0.5f32; 4096];
        m.source_mut("a").unwrap().push(48_000, 0, &[&samples]);
        let out = m.tick();
        assert_eq!(out.tracks[0].unwrap()[10], 0.0);
        assert_eq!(m.monitor_mix().unwrap()[10], 0.5);
    }

    #[test]
    fn resample_44k_to_48k() {
        let mut r = Resampler::new(44_100, 48_000, 1);
        let ramp: Vec<f32> = (0..44_100).map(|i| i as f32).collect();
        let mut out = Vec::new();
        let mut total = 0;
        let mut last = -1.0f32;
        for chunk in ramp.chunks(441) {
            r.process(&[chunk], &mut out);
            for &v in &out[0] {
                assert!(v >= last, "monotonic");
                last = v;
            }
            total += out[0].len();
        }
        assert!((total as i64 - 48_000).abs() <= 2, "{total}");
    }

    #[test]
    fn memory_is_small() {
        let mut m = AudioMixer::new(48_000, 2);
        m.set_track_active(0, true);
        for i in 0..10 {
            let mut s = SourceAudio::new(format!("s{i}"), 2);
            s.push(48_000, 0, &[&[0.0; 1024], &[0.0; 1024]]);
            m.sources.push(s);
        }
        m.tick();
        // libobs: 10 * 192 KiB output buffers alone = 1.9 MiB
        assert!(m.allocated_bytes() < 300 * 1024, "{}", m.allocated_bytes());
    }

    #[test]
    fn adaptive_buffering_grows_for_late_source() {
        let mut m = AudioMixer::new(48_000, 1);
        m.sources.push(SourceAudio::new("late", 1));
        let tick = m.tick_duration_ns();
        assert_eq!(m.buffering_ns(), tick);
        m.set_start_time(10 * tick);
        // data for a time 3 ticks before the mix clock
        let samples = vec![0.1f32; AUDIO_OUTPUT_FRAMES * 4];
        m.source_mut("late")
            .unwrap()
            .push(48_000, 7 * tick, &[&samples]);
        m.tick();
        assert_eq!(m.buffering_ns(), 4 * tick);
        assert_eq!(m.buffering_log.len(), 1);
        assert_eq!(m.buffering_log[0].2, "late");
        m.fixed_buffering = true;
        assert_eq!(m.buffering_ns(), MAX_BUFFERING_TICKS as u64 * tick);
    }
}
