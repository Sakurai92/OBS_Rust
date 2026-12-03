//! noise_suppress_filter(_v2) port (obs-filters/noise-suppress-filter.c)
//! using nnnoiseless, a pure-Rust port of RNNoise with the same model OBS
//! bundles. Like OBS, audio is processed in 10 ms (480 frame) blocks at
//! 48 kHz, which adds one block of latency.
//!
//! method "speex" (and the v1 filter) uses the same network, with the
//! attenuation limited to `suppress_level` dB (Speex' noise floor knob).
//! NVIDIA AFX methods need the Broadcast SDK and also fall back to RNNoise.

use nnnoiseless::DenoiseState;
use std::collections::VecDeque;

const FRAME: usize = DenoiseState::FRAME_SIZE; // 480

pub struct NoiseSuppress {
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
        let floor = (method == "speex").then(|| 10f32.powf(suppress_level.min(0.0) as f32 / 20.0));
        Self {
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
