//! Scene transitions: port of plugins/obs-transitions (transition-fade.c,
//! transition-cut.c, transition-swipe.c, transition-slide.c,
//! transition-fade-to-color.c) expressed as per-scene placement, so the
//! compositor can draw both scenes directly without intermediate textures
//! (MEMORY: libobs renders each side into its own canvas-sized texture).

use crate::math::Affine2;
use serde_json::{Map, Value};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

impl Direction {
    fn parse(s: &str) -> Self {
        match s {
            "right" => Direction::Right,
            "up" => Direction::Up,
            "down" => Direction::Down,
            _ => Direction::Left,
        }
    }
    /// Unit vector the content moves toward.
    fn vec(self) -> (f32, f32) {
        match self {
            Direction::Left => (-1.0, 0.0),
            Direction::Right => (1.0, 0.0),
            Direction::Up => (0.0, -1.0),
            Direction::Down => (0.0, 1.0),
        }
    }
}

/// Where the track matte is in the stinger file (enum matte_layout).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Matte {
    Horizontal,
    Vertical,
    /// the whole file is the matte, nothing drawn on top
    Mask,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Stinger {
    pub path: String,
    /// transition_point: ms, or a frame number with `point_is_frame`
    pub point: u64,
    pub point_is_frame: bool,
    pub hw_decode: bool,
    pub preload: bool,
    pub matte: Option<Matte>,
    pub invert_matte: bool,
    pub monitoring: bool,
    /// FADE_STYLE_CROSS_FADE instead of fade out / fade in
    pub cross_fade: bool,
}

impl Stinger {
    /// stinger_transition_start: (duration ns, transition point 0..1).
    pub fn timing(&self, media_ms: u64, media_frames: u64) -> (u64, f32) {
        let dur = media_ms * 1_000_000 + 250_000_000;
        let p = if self.point_is_frame {
            self.point as f64 / media_frames.max(1) as f64
        } else {
            self.point as f64 * 1e6 / dur as f64
        };
        (dur, (p as f32).clamp(0.001, 0.999))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum TransitionKind {
    Cut,
    Fade,
    Swipe {
        dir: Direction,
        swipe_in: bool,
    },
    Slide {
        dir: Direction,
    },
    FadeToColor {
        color: [f32; 4],
        switch_point: f32,
    },
    /// transition-luma-wipe.c: `image` is the OBS luma file name (e.g. "linear-h.png").
    LumaWipe {
        image: String,
        invert: bool,
        softness: f32,
    },
    /// transition-stinger.c: media played on top, scenes cut at the
    /// transition point (or mixed by the track matte).
    Stinger(Stinger),
    /// Unknown transition id: falls back to fade.
    Unsupported(String),
}

fn color_from_obs(v: i64) -> [f32; 4] {
    let v = v as u32;
    [
        (v & 0xff) as f32 / 255.0,
        ((v >> 8) & 0xff) as f32 / 255.0,
        ((v >> 16) & 0xff) as f32 / 255.0,
        1.0,
    ]
}

impl TransitionKind {
    pub fn from_obs(id: &str, s: &Map<String, Value>) -> Self {
        let st =
            |k: &str, d: &'static str| s.get(k).and_then(|v| v.as_str()).unwrap_or(d).to_string();
        match id {
            "cut_transition" => TransitionKind::Cut,
            "fade_transition" => TransitionKind::Fade,
            "swipe_transition" => TransitionKind::Swipe {
                dir: Direction::parse(&st("direction", "left")),
                swipe_in: s.get("swipe_in").and_then(|v| v.as_bool()).unwrap_or(false),
            },
            "slide_transition" => TransitionKind::Slide {
                dir: Direction::parse(&st("direction", "left")),
            },
            "fade_to_color_transition" => TransitionKind::FadeToColor {
                color: color_from_obs(
                    s.get("color")
                        .and_then(|v| v.as_i64())
                        .unwrap_or(0xFF000000),
                ),
                switch_point: s
                    .get("switch_point")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(50.0) as f32
                    / 100.0,
            },
            "wipe_transition" => TransitionKind::LumaWipe {
                image: st("luma_image", "linear-h.png"),
                invert: s
                    .get("luma_invert")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
                softness: s
                    .get("luma_softness")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.03) as f32,
            },
            "obs_stinger_transition" => {
                let b = |k: &str, d: bool| s.get(k).and_then(|v| v.as_bool()).unwrap_or(d);
                let i = |k: &str| s.get(k).and_then(|v| v.as_i64()).unwrap_or(0);
                TransitionKind::Stinger(Stinger {
                    path: st("path", ""),
                    point: i("transition_point").max(0) as u64,
                    point_is_frame: i("tp_type") == 1,
                    hw_decode: b("hw_decode", true),
                    preload: b("preload", false),
                    matte: b("track_matte_enabled", false).then(|| match i("track_matte_layout") {
                        1 => Matte::Vertical,
                        3 => Matte::Mask,
                        _ => Matte::Horizontal,
                    }),
                    invert_matte: b("invert_matte", false),
                    monitoring: b("enable_monitoring", false),
                    cross_fade: i("audio_fade_style") == 1,
                })
            }
            other => TransitionKind::Unsupported(other.to_string()),
        }
    }
    /// Frontend names "Cut"/"Fade" are the built-in transitions.
    pub fn from_name(name: &str, list: &[(String, String, Map<String, Value>)]) -> Self {
        if let Some((id, _, s)) = list.iter().find(|(_, n, _)| n == name) {
            return Self::from_obs(id, s);
        }
        match name {
            "Cut" | "カット" => TransitionKind::Cut,
            _ => TransitionKind::Fade,
        }
    }
}

/// How to draw one side of a transition.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    pub transform: Affine2,
    pub opacity: f32,
    /// Luma wipe: the wipe "time" (0..1+softness); pixels with luma < time
    /// show this layer (see luma_alpha).
    pub luma: Option<f32>,
}

/// One frame of a transition, in draw order (bottom first).
#[derive(Clone, Debug, PartialEq)]
pub struct TransitionFrame {
    /// `true` = scene "to", `false` = scene "from".
    pub layers: Vec<(bool, Placement)>,
    /// Full-canvas color drawn on top (fade to color).
    pub overlay: Option<[f32; 4]>,
}

/// cubic_ease_in_out() from libobs/util/easings.h
pub fn cubic_ease_in_out(t: f32) -> f32 {
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        let f = 2.0 * t - 2.0;
        0.5 * f * f * f + 1.0
    }
}

fn translate(x: f32, y: f32) -> Affine2 {
    Affine2 {
        tx: x,
        ty: y,
        ..Affine2::IDENTITY
    }
}

fn place(x: f32, y: f32, opacity: f32) -> Placement {
    Placement {
        transform: translate(x, y),
        opacity,
        luma: None,
    }
}

/// smoothstep() from the transition plugins.
pub fn smoothstep(min: f32, max: f32, x: f32) -> f32 {
    let x = ((x - min) / (max - min).max(1e-6)).clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

impl TransitionKind {
    /// Audio gain of the old and the new scene at `t` (mix_a / mix_b of each
    /// transition); `point` = the stinger's transition point.
    pub fn audio_mix(&self, t: f32, point: f32) -> (f32, f32) {
        let t = t.clamp(0.0, 1.0);
        match self {
            TransitionKind::Swipe { .. } | TransitionKind::Slide { .. } => {
                let e = cubic_ease_in_out(t);
                (1.0 - e, e)
            }
            TransitionKind::FadeToColor { switch_point: sp, .. } => {
                ((1.0 - t) * (1.0 - smoothstep(0.0, *sp, t)), t * smoothstep(*sp, 1.0, t))
            }
            TransitionKind::Stinger(s) if !s.cross_fade => (
                1.0 - (t / point).min(1.0),
                1.0 - ((1.0 - t) / (1.0 - point)).min(1.0),
            ),
            _ => (1.0 - t, t),
        }
    }

    pub fn is_instant(&self) -> bool {
        matches!(self, TransitionKind::Cut)
    }

    /// Layout at progress `t` (0..1) for a canvas of `cw` x `ch`.
    pub fn frame(&self, t: f32, cw: f32, ch: f32) -> TransitionFrame {
        let t = t.clamp(0.0, 1.0);
        match self {
            TransitionKind::Cut => TransitionFrame {
                layers: vec![(true, place(0.0, 0.0, 1.0))],
                overlay: None,
            },
            TransitionKind::LumaWipe { softness, .. } => {
                let mut to = place(0.0, 0.0, 1.0);
                to.luma = Some(t * (1.0 + softness));
                TransitionFrame {
                    layers: vec![(false, place(0.0, 0.0, 1.0)), (true, to)],
                    overlay: None,
                }
            }
            // track matte: B over A with the matte as its alpha
            TransitionKind::Stinger(Stinger { matte: Some(_), .. }) => {
                let mut to = place(0.0, 0.0, 1.0);
                to.luma = Some(0.0);
                TransitionFrame {
                    layers: vec![(false, place(0.0, 0.0, 1.0)), (true, to)],
                    overlay: None,
                }
            }
            TransitionKind::Stinger(_) => TransitionFrame {
                // the engine maps time so that 0.5 is the transition point
                layers: vec![(t >= 0.5, place(0.0, 0.0, 1.0))],
                overlay: None,
            },
            TransitionKind::Fade | TransitionKind::Unsupported(_) => TransitionFrame {
                layers: vec![(false, place(0.0, 0.0, 1.0)), (true, place(0.0, 0.0, t))],
                overlay: None,
            },
            TransitionKind::Slide { dir } => {
                // both scenes move together (transition-slide.c)
                let e = cubic_ease_in_out(t);
                let (dx, dy) = dir.vec();
                let (fx, fy) = (dx * cw * e, dy * ch * e);
                TransitionFrame {
                    layers: vec![
                        (false, place(fx, fy, 1.0)),
                        (true, place(fx - dx * cw, fy - dy * ch, 1.0)),
                    ],
                    overlay: None,
                }
            }
            TransitionKind::Swipe { dir, swipe_in } => {
                let e = cubic_ease_in_out(t);
                let (dx, dy) = dir.vec();
                if *swipe_in {
                    // new scene slides in over the old one
                    TransitionFrame {
                        layers: vec![
                            (false, place(0.0, 0.0, 1.0)),
                            (true, place(-dx * cw * (1.0 - e), -dy * ch * (1.0 - e), 1.0)),
                        ],
                        overlay: None,
                    }
                } else {
                    // old scene slides away revealing the new one
                    TransitionFrame {
                        layers: vec![
                            (true, place(0.0, 0.0, 1.0)),
                            (false, place(dx * cw * e, dy * ch * e, 1.0)),
                        ],
                        overlay: None,
                    }
                }
            }
            TransitionKind::FadeToColor {
                color,
                switch_point,
            } => {
                let sp = switch_point.clamp(0.01, 0.99);
                // transition-fade-to-color.c: alpha rises to 1 at the switch
                // point, then falls; the visible scene swaps at the switch point.
                let (to_side, a) = if t < sp {
                    (false, smoothstep(0.0, sp, t))
                } else {
                    (true, 1.0 - smoothstep(sp, 1.0, t))
                };
                let mut c = *color;
                c[3] = a;
                TransitionFrame {
                    layers: vec![(to_side, place(0.0, 0.0, 1.0))],
                    overlay: Some(c),
                }
            }
        }
    }
}

/// Alpha of the incoming scene for a luma value (luma_wipe_transition.effect).
pub fn luma_alpha(luma: f32, time: f32, softness: f32, invert: bool) -> f32 {
    let l = if invert { 1.0 - luma } else { luma };
    if l <= time - softness {
        1.0
    } else if l >= time {
        0.0
    } else {
        (time - l) / softness.max(1e-4)
    }
}

/// Procedural versions of OBS' bundled luma wipe images, used when the OBS
/// installation's data/obs-plugins/obs-transitions/luma_wipes is not found.
pub fn luma_pattern(name: &str, w: u32, h: u32) -> Vec<u8> {
    let stem = name.trim_end_matches(".png");
    let mut out = Vec::with_capacity((w * h) as usize);
    for y in 0..h {
        for x in 0..w {
            let (u, v) = (
                x as f32 / (w - 1).max(1) as f32,
                y as f32 / (h - 1).max(1) as f32,
            );
            let (cx, cy) = (u - 0.5, v - 0.5);
            let l = match stem {
                "linear-v" => v,
                "linear-topleft" => (u + v) / 2.0,
                "linear-topright" => (1.0 - u + v) / 2.0,
                "barndoor-h" => cx.abs() * 2.0,
                "barndoor-v" => cy.abs() * 2.0,
                "box" | "square" => cx.abs().max(cy.abs()) * 2.0,
                "radial" | "circle" | "spiral" => ((cx * cx + cy * cy).sqrt() / 0.7071).min(1.0),
                "clock" | "fan" => (cy.atan2(cx) / std::f32::consts::TAU + 0.75).fract(),
                "diamond" => (cx.abs() + cy.abs()).min(1.0),
                _ => u, // linear-h and unknown
            };
            out.push((l.clamp(0.0, 1.0) * 255.0) as u8);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn stinger_and_audio() {
        let k = TransitionKind::from_obs(
            "obs_stinger_transition",
            json!({"path": "a.webm", "tp_type": 1, "transition_point": 30, "track_matte_enabled": true}).as_object().unwrap(),
        );
        let TransitionKind::Stinger(s) = &k else { panic!() };
        assert_eq!(s.matte, Some(Matte::Horizontal));
        assert_eq!(s.timing(1000, 60), (1_250_000_000, 0.5));
        assert_eq!(k.audio_mix(0.0, 0.5), (1.0, 0.0));
        assert_eq!(k.audio_mix(0.5, 0.5), (0.0, 0.0));
        assert_eq!(k.audio_mix(1.0, 0.5), (0.0, 1.0));
        assert_eq!(TransitionKind::Fade.audio_mix(0.25, 0.0), (0.75, 0.25));
        assert_eq!(k.frame(0.3, 10.0, 10.0).layers.len(), 2);
    }

    #[test]
    fn slide_endpoints() {
        let k = TransitionKind::from_obs(
            "slide_transition",
            json!({"direction": "left"}).as_object().unwrap(),
        );
        let f0 = k.frame(0.0, 1920.0, 1080.0);
        assert_eq!(f0.layers[0].1.transform.tx, 0.0);
        assert_eq!(f0.layers[1].1.transform.tx, 1920.0);
        let f1 = k.frame(1.0, 1920.0, 1080.0);
        assert_eq!(f1.layers[0].1.transform.tx, -1920.0);
        assert_eq!(f1.layers[1].1.transform.tx, 0.0);
    }

    #[test]
    fn fade_to_color_switches_at_midpoint() {
        let k = TransitionKind::from_obs("fade_to_color_transition", &Map::new());
        let a = k.frame(0.49, 100.0, 100.0);
        let b = k.frame(0.51, 100.0, 100.0);
        assert!(!a.layers[0].0 && b.layers[0].0);
        assert!(a.overlay.unwrap()[3] > 0.9 && b.overlay.unwrap()[3] > 0.9);
        assert_eq!(k.frame(1.0, 1.0, 1.0).overlay.unwrap()[3], 0.0);
    }

    #[test]
    fn luma_wipe() {
        assert_eq!(luma_alpha(0.2, 0.5, 0.1, false), 1.0);
        assert_eq!(luma_alpha(0.8, 0.5, 0.1, false), 0.0);
        assert!((luma_alpha(0.45, 0.5, 0.1, false) - 0.5).abs() < 1e-5);
        let p = luma_pattern("linear-h.png", 3, 1);
        assert_eq!(p, vec![0, 127, 255]);
        let k = TransitionKind::from_obs("wipe_transition", &Map::new());
        let f = k.frame(1.0, 10.0, 10.0);
        assert!((f.layers[1].1.luma.unwrap() - 1.03).abs() < 1e-5);
    }

    #[test]
    fn swipe_in_starts_offscreen() {
        let k = TransitionKind::from_obs(
            "swipe_transition",
            json!({"direction": "up", "swipe_in": true})
                .as_object()
                .unwrap(),
        );
        let f = k.frame(0.0, 1920.0, 1080.0);
        assert_eq!(f.layers[1].1.transform.ty, 1080.0);
    }
}
