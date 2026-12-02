//! Video filter parameters. Ports of the settings handling in
//! plugins/obs-filters (color-correction, chroma-key, color-key, luma-key,
//! sharpness, crop, scroll, scale, mask). The GPU side lives in
//! obsr-win/compositor.rs; shaders work on straight (non-premultiplied),
//! non-linear (sRGB-encoded) colour, so OBS' linear<->sRGB conversions are dropped.

use serde_json::{Map, Value};

fn f(s: &Map<String, Value>, k: &str, d: f64) -> f32 {
    s.get(k).and_then(|v| v.as_f64()).unwrap_or(d) as f32
}
fn i(s: &Map<String, Value>, k: &str, d: i64) -> i64 {
    s.get(k).and_then(|v| v.as_i64()).unwrap_or(d)
}
fn b(s: &Map<String, Value>, k: &str, d: bool) -> bool {
    s.get(k).and_then(|v| v.as_bool()).unwrap_or(d)
}
fn st<'a>(s: &'a Map<String, Value>, k: &str, d: &'a str) -> &'a str {
    s.get(k).and_then(|v| v.as_str()).unwrap_or(d)
}

/// OBS stores colours as 0xAABBGGRR; returns [r, g, b, a] in 0..1.
pub fn rgba_from_obs(v: u32) -> [f32; 4] {
    [
        (v & 0xff) as f32 / 255.0,
        ((v >> 8) & 0xff) as f32 / 255.0,
        ((v >> 16) & 0xff) as f32 / 255.0,
        ((v >> 24) & 0xff) as f32 / 255.0,
    ]
}

pub const VIDEO_FILTERS: &[(&str, &str)] = &[
    ("color_filter_v2", "色補正"),
    ("chroma_key_filter_v2", "クロマキー"),
    ("color_key_filter_v2", "カラーキー"),
    ("luma_key_filter_v2", "ルマキー"),
    ("crop_filter", "クロップ/パッド"),
    ("scale_filter", "スケーリング/アスペクト比"),
    ("scroll_filter", "スクロール"),
    ("sharpness_filter_v2", "シャープ"),
    ("mask_filter_v2", "イメージマスク/ブレンド"),
    ("clut_filter", "LUTを適用"),
    ("gpu_delay", "描画遅延"),
    ("async_delay_filter", "映像の遅延 (非同期)"),
    // hdr-tonemap-filter.c: only acts on HDR (scRGB / 709 extended) sources;
    // SDR sources are passed through, as in OBS. This pipeline is SDR.
    ("hdr_tonemap_filter", "HDR トーンマップ (上書き)"),
    ("nv_greenscreen_filter", "NVIDIA 背景除去"),
    ("nv_blur_filter", "NVIDIA ぼかしフィルタ"),
    ("nv_background_blur_filter", "NVIDIA 背景ぼかしフィルタ"),
];

pub fn is_video_filter(id: &str) -> bool {
    matches!(
        id,
        "color_filter"
            | "color_filter_v2"
            | "chroma_key_filter"
            | "chroma_key_filter_v2"
            | "color_key_filter"
            | "color_key_filter_v2"
            | "luma_key_filter"
            | "luma_key_filter_v2"
            | "crop_filter"
            | "scale_filter"
            | "scroll_filter"
            | "sharpness_filter"
            | "sharpness_filter_v2"
            | "mask_filter"
            | "mask_filter_v2"
            | "clut_filter"
            | "gpu_delay"
            | "async_delay_filter"
            | "hdr_tonemap_filter"
            | "nv_greenscreen_filter"
            | "nv_blur_filter"
            | "nv_background_blur_filter"
    )
}

/// Shared "colour adjustments" of the key filters (color_settings_update_v2).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KeyColor {
    pub opacity: f32,
    pub contrast: f32,
    pub brightness: f32,
    pub gamma: f32,
}

fn key_color(s: &Map<String, Value>, v1: bool) -> KeyColor {
    // v1 stored opacity as int percent, v2 as 0..1 double
    let opacity = if v1 {
        i(s, "opacity", 100) as f32 / 100.0
    } else {
        f(s, "opacity", 1.0)
    };
    let c = f(s, "contrast", 0.0);
    let g = f(s, "gamma", 0.0);
    KeyColor {
        opacity,
        contrast: if c < 0.0 { 1.0 / (-c + 1.0) } else { c + 1.0 },
        brightness: f(s, "brightness", 0.0),
        gamma: if g < 0.0 { -g + 1.0 } else { 1.0 / (g + 1.0) },
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MaskKind {
    Alpha,
    Color,
    Multiply,
    Add,
    Subtract,
}

#[derive(Clone, Debug, PartialEq)]
pub enum VideoFilter {
    /// Colour correction: out = pow(in, gamma) * matrix (row vector).
    ColorMatrix {
        gamma: f32,
        matrix: [[f32; 4]; 4],
    },
    ChromaKey {
        key: [f32; 2],
        similarity: f32,
        smoothness: f32,
        spill: f32,
        color: KeyColor,
    },
    ColorKey {
        key: [f32; 3],
        similarity: f32,
        smoothness: f32,
        color: KeyColor,
    },
    LumaKey {
        max: f32,
        min: f32,
        max_smooth: f32,
        min_smooth: f32,
    },
    Sharpness {
        amount: f32,
    },
    Crop {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
        relative: bool,
        cx: i32,
        cy: i32,
    },
    Scroll {
        speed_x: f32,
        speed_y: f32,
        limit: bool,
        cx: u32,
        cy: u32,
        wrap: bool,
    },
    Scale {
        width: u32,
        height: u32,
        point: bool,
    },
    Mask {
        kind: MaskKind,
        image: String,
        color: [f32; 4],
        stretch: bool,
    },
    /// "LUTを適用" (color-grade-filter.c): PNG (512x512, 8x8 tiles) or .cube.
    Lut {
        image: String,
        amount: f32,
    },
    /// "描画遅延" / "映像の遅延 (非同期)": show the frame from `ms` ago.
    Delay {
        ms: u32,
    },
    /// Source deinterlacing (obs-source-deinterlace.c). mode = OBS
    /// obs_deinterlace_mode: 1 discard, 2 retro, 3 blend, 4 blend 2x,
    /// 5 linear, 6 linear 2x, 7 yadif, 8 yadif 2x. `top` = top field first.
    Deinterlace {
        mode: u32,
        top: bool,
    },
    /// NVIDIA AI greenscreen (nv-filters): mode 0 quality / 1 performance,
    /// mask threshold, run every `interval` frames.
    NvGreenscreen {
        mode: u32,
        threshold: f32,
        interval: u32,
    },
    /// NVIDIA blur (whole image) / background blur ("intensity" 0..1).
    NvBlur {
        strength: f32,
        background: bool,
    },
}

type M4 = [[f32; 4]; 4];
const IDENT: M4 = [
    [1.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 1.0, 0.0],
    [0.0, 0.0, 0.0, 1.0],
];

/// matrix4_mul (row-major, row vectors): r = a * b.
pub fn m4_mul(a: &M4, b: &M4) -> M4 {
    let mut r = [[0.0; 4]; 4];
    for (row, out) in a.iter().zip(r.iter_mut()) {
        for (j, o) in out.iter_mut().enumerate() {
            *o = (0..4).map(|k| row[k] * b[k][j]).sum();
        }
    }
    r
}

/// Port of color_correction_filter_update_v2's matrix construction.
fn color_correction(s: &Map<String, Value>, v1: bool) -> VideoFilter {
    let g = f(s, "gamma", 0.0);
    let gamma = if g < 0.0 { -g + 1.0 } else { 1.0 / (g + 1.0) };
    let c = f(s, "contrast", 0.0);
    let contrast = if c < 0.0 { 1.0 / (-c + 1.0) } else { c + 1.0 };
    let con = [
        [contrast, 0.0, 0.0, 0.0],
        [0.0, contrast, 0.0, 0.0],
        [0.0, 0.0, contrast, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ];
    let br = f(s, "brightness", 0.0);
    let mut bright = IDENT;
    bright[3] = [br, br, br, 1.0];
    let sat = f(s, "saturation", 0.0) + 1.0;
    let (wr, wg, wb) = (0.299f32, 0.587f32, 0.114f32);
    let (r1, g1, b1) = ((1.0 - sat) * wr, (1.0 - sat) * wg, (1.0 - sat) * wb);
    let satm = [
        [r1 + sat, r1, r1, 0.0],
        [g1, g1 + sat, g1, 0.0],
        [b1, b1, b1 + sat, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ];
    let hue = f(s, "hue_shift", 0.0);
    let opacity = if v1 {
        i(s, "opacity", 100) as f32 / 100.0
    } else {
        f(s, "opacity", 1.0)
    };
    let half = 0.5 * hue.to_radians();
    let q = 0.57735f32 * half.sin();
    let w = half.cos();
    let cross = q * q; // vec3_mul(q, q): all components equal
    let square = 2.0 * q * q;
    let wimag = q * w;
    let diag = 0.5 - square;
    let a_line = cross + wimag;
    let b_line = cross - wimag;
    let hue_op = [
        [diag * 2.0, b_line * 2.0, a_line * 2.0, 0.0],
        [a_line * 2.0, diag * 2.0, b_line * 2.0, 0.0],
        [b_line * 2.0, a_line * 2.0, diag * 2.0, 0.0],
        [0.0, 0.0, 0.0, opacity],
    ];
    let mut colm = IDENT;
    let (mulc, addc) = if v1 {
        (i(s, "color", 0x00FF_FFFF) as u32, 0u32)
    } else {
        (
            i(s, "color_multiply", 0x00FF_FFFF) as u32,
            i(s, "color_add", 0) as u32,
        )
    };
    let m = rgba_from_obs(mulc);
    let a = rgba_from_obs(addc);
    colm[0][0] = m[0];
    colm[1][1] = m[1];
    colm[2][2] = m[2];
    colm[3][0] = a[0];
    colm[3][1] = a[1];
    colm[3][2] = a[2];
    let mut fin = m4_mul(&con, &bright);
    fin = m4_mul(&fin, &satm);
    fin = m4_mul(&fin, &hue_op);
    fin = m4_mul(&fin, &colm);
    VideoFilter::ColorMatrix { gamma, matrix: fin }
}

const CB: [f32; 4] = [-0.100644, -0.338572, 0.439216, 0.501961];
const CR: [f32; 4] = [0.439216, -0.398942, -0.040274, 0.501961];

impl VideoFilter {
    pub fn from_obs(id: &str, s: &Map<String, Value>) -> Option<Self> {
        let v1 = !id.ends_with("_v2");
        Some(match id {
            "color_filter" | "color_filter_v2" => color_correction(s, v1),
            "chroma_key_filter" | "chroma_key_filter_v2" => {
                let kc = match st(s, "key_color_type", "green") {
                    "green" => 0x00FF00,
                    "blue" => 0xFF9900,
                    "magenta" => 0xFF00FF,
                    _ => i(s, "key_color", 0x00FF00) as u32,
                };
                let rgb = rgba_from_obs(kc | 0xFF00_0000);
                let dot = |v: &[f32; 4]| rgb[0] * v[0] + rgb[1] * v[1] + rgb[2] * v[2] + v[3];
                VideoFilter::ChromaKey {
                    key: [dot(&CB), dot(&CR)],
                    similarity: i(s, "similarity", 400) as f32 / 1000.0,
                    smoothness: i(s, "smoothness", 80) as f32 / 1000.0,
                    spill: i(s, "spill", 100) as f32 / 1000.0,
                    color: key_color(s, v1),
                }
            }
            "color_key_filter" | "color_key_filter_v2" => {
                let kc = match st(s, "key_color_type", "green") {
                    "green" => 0x00FF00,
                    "blue" => 0xFF0000,
                    "red" => 0x0000FF,
                    "magenta" => 0xFF00FF,
                    _ => i(s, "key_color", 0x00FF00) as u32,
                };
                let c = rgba_from_obs(kc);
                VideoFilter::ColorKey {
                    key: [c[0], c[1], c[2]],
                    similarity: i(s, "similarity", 80) as f32 / 1000.0,
                    smoothness: i(s, "smoothness", 50) as f32 / 1000.0,
                    color: key_color(s, v1),
                }
            }
            "luma_key_filter" | "luma_key_filter_v2" => VideoFilter::LumaKey {
                max: f(s, "luma_max", 1.0),
                min: f(s, "luma_min", 0.0),
                max_smooth: f(s, "luma_max_smooth", 0.0),
                min_smooth: f(s, "luma_min_smooth", 0.0),
            },
            "sharpness_filter" | "sharpness_filter_v2" => VideoFilter::Sharpness {
                amount: f(s, "sharpness", 0.08),
            },
            "crop_filter" => VideoFilter::Crop {
                left: i(s, "left", 0) as i32,
                top: i(s, "top", 0) as i32,
                right: i(s, "right", 0) as i32,
                bottom: i(s, "bottom", 0) as i32,
                relative: b(s, "relative", true),
                cx: i(s, "cx", 0) as i32,
                cy: i(s, "cy", 0) as i32,
            },
            "scroll_filter" => VideoFilter::Scroll {
                speed_x: f(s, "speed_x", 0.0),
                speed_y: f(s, "speed_y", 0.0),
                limit: b(s, "limit_size", false),
                cx: i(s, "cx", 100).max(1) as u32,
                cy: i(s, "cy", 100).max(1) as u32,
                wrap: b(s, "loop", true),
            },
            "scale_filter" => {
                let res = st(s, "resolution", "None");
                let (w, h) = res
                    .split_once('x')
                    .and_then(|(a, b)| Some((a.trim().parse().ok()?, b.trim().parse().ok()?)))
                    .unwrap_or((0, 0));
                VideoFilter::Scale {
                    width: w,
                    height: h,
                    point: st(s, "sampling", "bicubic") == "point",
                }
            }
            "mask_filter" | "mask_filter_v2" => {
                let kind = match st(s, "type", "mask_color_filter.effect") {
                    "mask_alpha_filter.effect" => MaskKind::Alpha,
                    "blend_mul_filter.effect" => MaskKind::Multiply,
                    "blend_add_filter.effect" => MaskKind::Add,
                    "blend_sub_filter.effect" => MaskKind::Subtract,
                    _ => MaskKind::Color,
                };
                let mut color = rgba_from_obs(i(s, "color", 0xFFFFFF) as u32);
                let op = f(s, "opacity", if v1 { 100.0 } else { 1.0 });
                color[3] = if v1 || op > 1.0 { op / 100.0 } else { op };
                VideoFilter::Mask {
                    kind,
                    image: st(s, "image_path", "").to_string(),
                    color,
                    stretch: b(s, "stretch", false),
                }
            }
            "clut_filter" => VideoFilter::Lut {
                image: st(s, "image_path", "").to_string(),
                amount: f(s, "clut_amount", 1.0),
            },
            "nv_greenscreen_filter" => VideoFilter::NvGreenscreen {
                mode: i(s, "mode", 0).clamp(0, 3) as u32,
                threshold: f(s, "threshold", 1.0),
                interval: i(s, "processing_interval", 1).clamp(1, 4) as u32,
            },
            "nv_blur_filter" | "nv_background_blur_filter" => VideoFilter::NvBlur {
                strength: f(s, "intensity", 0.5).clamp(0.0, 1.0),
                background: id == "nv_background_blur_filter",
            },
            "gpu_delay" | "async_delay_filter" => VideoFilter::Delay {
                ms: i(s, "delay_ms", 0).clamp(0, 500_000) as u32,
            },
            _ => return None,
        })
    }

    /// Output size for an input of `w`x`h` (filters that change size).
    pub fn output_size(&self, w: u32, h: u32) -> (u32, u32) {
        match *self {
            VideoFilter::Crop {
                left,
                top,
                right,
                bottom,
                relative,
                cx,
                cy,
            } => {
                let (w2, h2) = if relative {
                    (w as i32 - left - right, h as i32 - top - bottom)
                } else {
                    (cx, cy)
                };
                (w2.max(1) as u32, h2.max(1) as u32)
            }
            VideoFilter::Scroll {
                limit: true,
                cx,
                cy,
                ..
            } => (cx, cy),
            VideoFilter::Scale { width, height, .. } if width > 0 && height > 0 => (width, height),
            _ => (w, h),
        }
    }

    /// UV transform (mul, add) for size-changing filters (calc_crop_dimensions).
    pub fn uv_transform(&self, w: u32, h: u32, time_s: f32) -> ([f32; 2], [f32; 2]) {
        match *self {
            VideoFilter::Crop { left, top, .. } => {
                let (ow, oh) = self.output_size(w, h);
                (
                    [ow as f32 / w as f32, oh as f32 / h as f32],
                    [left as f32 / w as f32, top as f32 / h as f32],
                )
            }
            VideoFilter::Scroll {
                speed_x, speed_y, ..
            } => {
                let (ow, oh) = self.output_size(w, h);
                let ox = -speed_x * time_s / w as f32;
                let oy = -speed_y * time_s / h as f32;
                (
                    [ow as f32 / w as f32, oh as f32 / h as f32],
                    [ox.rem_euclid(1.0), oy.rem_euclid(1.0)],
                )
            }
            _ => ([1.0, 1.0], [0.0, 0.0]),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn o(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    fn apply(m: &M4, c: [f32; 4]) -> [f32; 4] {
        let mut r = [0.0; 4];
        for (j, out) in r.iter_mut().enumerate() {
            *out = (0..4).map(|k| c[k] * m[k][j]).sum();
        }
        r
    }

    #[test]
    fn default_color_correction_is_identity() {
        let VideoFilter::ColorMatrix { gamma, matrix } =
            VideoFilter::from_obs("color_filter_v2", &Map::new()).unwrap()
        else {
            panic!()
        };
        assert!((gamma - 1.0).abs() < 1e-6);
        let c = apply(&matrix, [0.2, 0.5, 0.8, 1.0]);
        for (a, b) in c.iter().zip([0.2, 0.5, 0.8, 1.0]) {
            assert!((a - b).abs() < 1e-4, "{c:?}");
        }
    }

    #[test]
    fn saturation_minus_one_is_grayscale_and_brightness_adds() {
        let VideoFilter::ColorMatrix { matrix, .. } = VideoFilter::from_obs(
            "color_filter_v2",
            &o(json!({"saturation": -1.0, "brightness": 0.1})),
        )
        .unwrap() else {
            panic!()
        };
        let c = apply(&matrix, [1.0, 0.0, 0.0, 1.0]);
        assert!((c[0] - c[1]).abs() < 1e-5 && (c[1] - c[2]).abs() < 1e-5);
        assert!((c[0] - (0.299 + 0.1)).abs() < 1e-4, "{c:?}");
    }

    #[test]
    fn chroma_green_key_matches_obs_uniforms() {
        let VideoFilter::ChromaKey {
            key, similarity, ..
        } = VideoFilter::from_obs("chroma_key_filter_v2", &Map::new()).unwrap()
        else {
            panic!()
        };
        // green: cb = -0.338572 + 0.501961, cr = -0.398942 + 0.501961
        assert!((key[0] - 0.163389).abs() < 1e-5 && (key[1] - 0.103019).abs() < 1e-5);
        assert!((similarity - 0.4).abs() < 1e-6);
    }

    #[test]
    fn crop_size_and_uv() {
        let c = VideoFilter::from_obs(
            "crop_filter",
            &o(json!({"left": 100, "right": 20, "top": 10, "bottom": 0})),
        )
        .unwrap();
        assert_eq!(c.output_size(1920, 1080), (1800, 1070));
        let (m, a) = c.uv_transform(1920, 1080, 0.0);
        assert!((m[0] - 1800.0 / 1920.0).abs() < 1e-6 && (a[0] - 100.0 / 1920.0).abs() < 1e-6);
        let s =
            VideoFilter::from_obs("scale_filter", &o(json!({"resolution": "1280x720"}))).unwrap();
        assert_eq!(s.output_size(1920, 1080), (1280, 720));
    }
}
