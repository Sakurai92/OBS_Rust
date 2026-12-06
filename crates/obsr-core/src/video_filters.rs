//! Video effect filters: port of plugins/obs-filters video filters whose
//! effect is per-pixel (color-correction-filter.c, chroma-key-filter.c,
//! color-key-filter.c, luma-key-filter.c, sharpness-filter.c,
//! scroll-filter.c, crop-filter.c), folded into one parameter block that the
//! compositor's item shader applies in a single pass.
//!
//! MEMORY: libobs renders every filter into its own texture (one per filter
//! per source). Here a whole chain of supported filters costs no textures.
//!
//! Filters that need extra textures (mask_filter, clut_filter, luma wipe),
//! temporal state (gpu_delay) or HDR (hdr_tonemap) are reported by
//! [`unsupported_video_filters`] and skipped.

use crate::scene::Crop;
use crate::source::Filter;
use serde_json::{Map, Value};

fn num(s: &Map<String, Value>, k: &str, d: f64) -> f32 {
    s.get(k).and_then(|v| v.as_f64()).unwrap_or(d) as f32
}
fn int(s: &Map<String, Value>, k: &str, d: i64) -> i64 {
    s.get(k).and_then(|v| v.as_i64()).unwrap_or(d)
}
fn boolean(s: &Map<String, Value>, k: &str, d: bool) -> bool {
    s.get(k).and_then(|v| v.as_bool()).unwrap_or(d)
}
/// 0xAABBGGRR -> rgba
fn color(v: i64) -> [f32; 4] {
    let v = v as u32;
    [
        (v & 0xff) as f32 / 255.0,
        ((v >> 8) & 0xff) as f32 / 255.0,
        ((v >> 16) & 0xff) as f32 / 255.0,
        ((v >> 24) & 0xff) as f32 / 255.0,
    ]
}

pub type Mat4 = [[f32; 4]; 4];
const IDENT: Mat4 = [
    [1.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 1.0, 0.0],
    [0.0, 0.0, 0.0, 1.0],
];

fn mul(a: &Mat4, b: &Mat4) -> Mat4 {
    let mut r = [[0.0; 4]; 4];
    for i in 0..4 {
        for j in 0..4 {
            r[i][j] = (0..4).map(|k| a[i][k] * b[k][j]).sum();
        }
    }
    r
}

/// Key mode, matches the shader's `key.w` switch.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum KeyMode {
    #[default]
    None,
    Chroma,
    Color,
    Luma,
}

/// Everything the item shader needs. Default = no effect.
#[derive(Clone, Debug, PartialEq)]
pub struct VideoEffect {
    /// gamma exponent applied before the color matrix (1 = none)
    pub gamma: f32,
    /// row-major rgba matrix, applied as `m * (r,g,b,1)`; translation in column 3
    pub matrix: Mat4,
    pub key: KeyMode,
    /// chroma: key color CbCr in xy; color: key rgb
    pub key_color: [f32; 4],
    pub similarity: f32,
    pub smoothness: f32,
    pub spill: f32,
    /// luma key: [min, max, min_smooth, max_smooth]
    pub luma: [f32; 4],
    /// post-key opacity / contrast / brightness / gamma of the key filters
    pub key_opacity: f32,
    pub sharpness: f32,
    /// uv scroll per second (texture widths per second)
    pub scroll: [f32; 2],
    pub scroll_limit: bool,
    /// scroll_filter "loop" (false: no wrap, the image moves out)
    pub scroll_loop: bool,
    pub extra_crop: Crop,
    /// mask_filter(_v2): (image path, 0 alpha mask / 1 color mask / 2 multiply /
    /// 3 add / 4 subtract, color rgba)
    pub mask: Option<(String, u8, [f32; 4])>,
    /// clut_filter: (LUT image path, amount)
    pub clut: Option<(String, f32)>,
    /// scale_filter: output size of the source
    pub scale_to: Option<(u32, u32)>,
    /// scale_filter options resolved by the renderer (`resolve_scale`)
    pub scale: ScaleOpts,
    /// bicubic/lanczos undistort_factor applied when drawing (0 = off)
    pub undistort: f32,
    /// ffmpeg_source "linear_alpha": alpha applied in linear light
    pub linear_alpha: bool,
    /// gpu_delay (Render Delay) in milliseconds
    pub delay_ms: u32,
    /// Ignore the texture's alpha (game capture without "allow transparency").
    pub opaque: bool,
    /// hdr_tonemap_filter: (transform 0 = SDR Reinhard / 1 = HDR maxRGB,
    /// SDR white nits, HDR input max nits, HDR output max nits). Acts on
    /// HDR sources only, like OBS.
    pub tonemap: Option<(u8, f32, f32, f32)>,
}

/// scale-filter.c settings that depend on the target and canvas size.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScaleOpts {
    pub active: bool,
    /// "W:H" (aspect only) rather than "WxH"
    pub aspect_only: bool,
    /// "Base (Canvas) Resolution"
    pub base: bool,
    /// 0 point / 1 bilinear / 2 bicubic / 3 lanczos / 4 area
    pub sampling: u8,
    pub undistort: bool,
}

/// scale_filter_tick: (output size, undistort factor). None when the filter
/// leaves the source as it is.
pub fn resolve_scale(o: &ScaleOpts, inp: Option<(u32, u32)>, cx: u32, cy: u32, canvas: (u32, u32)) -> Option<((u32, u32), f32)> {
    if !o.active || cx == 0 || cy == 0 {
        return None;
    }
    let (ix, iy) = if o.base { canvas } else { inp? };
    if ix == 0 || iy == 0 {
        return None;
    }
    let old = cx as f64 / cy as f64;
    let new = ix as f64 / iy as f64;
    let (mut ox, mut oy) = (cx, cy);
    if o.aspect_only {
        if (old - new).abs() <= 0.0001 {
            return None;
        }
        if new > old {
            ox = (cy as f64 * new) as u32;
        } else {
            oy = (cx as f64 / new) as u32;
        }
    } else {
        ox = ix;
        oy = iy;
    }
    let lower = ox < cx / 2 || oy < cy / 2;
    let und = o.undistort && !(lower && o.sampling != 0) && matches!(o.sampling, 2 | 3);
    Some(((ox, oy), if und { (new / old) as f32 } else { 0.0 }))
}

impl Default for VideoEffect {
    fn default() -> Self {
        Self {
            gamma: 1.0,
            matrix: IDENT,
            key: KeyMode::None,
            key_color: [0.0; 4],
            similarity: 0.0,
            smoothness: 0.0,
            spill: 0.0,
            luma: [0.0, 1.0, 0.0, 0.0],
            key_opacity: 1.0,
            sharpness: 0.0,
            scroll: [0.0; 2],
            scroll_limit: false,
            scroll_loop: true,
            extra_crop: Crop::default(),
            mask: None,
            clut: None,
            scale_to: None,
            scale: ScaleOpts::default(),
            undistort: 0.0,
            linear_alpha: false,
            delay_ms: 0,
            opaque: false,
            tonemap: None,
        }
    }
}

impl VideoEffect {
    pub fn is_identity(&self) -> bool {
        self == &VideoEffect::default()
    }
    pub fn has_shader_work(&self) -> bool {
        let mut e = self.clone();
        e.extra_crop = Crop::default();
        e.scale_to = None;
        e.scale = ScaleOpts::default();
        e.delay_ms = 0;
        !e.is_identity()
    }
}

/// One render pass per enabled filter, in order (OBS renders every filter
/// into its own texture: obs_source_process_filter_begin/end). Geometry
/// (crop / scale / render delay) is left to `build_effect`.
pub fn build_passes(filters: &[Filter], src_w: u32, src_h: u32) -> Vec<VideoEffect> {
    filters
        .iter()
        .filter(|f| f.enabled)
        .map(|f| {
            let mut e = build_effect(std::slice::from_ref(f), src_w, src_h);
            e.extra_crop = Crop::default();
            e.scale_to = None;
            e.scale = ScaleOpts::default();
            e.undistort = 0.0;
            e.delay_ms = 0;
            e
        })
        .filter(|e| e.has_shader_work())
        .collect()
}

/// Supported per-pixel filter ids.
pub fn is_supported_video_filter(id: &str) -> bool {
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
            | "sharpness_filter"
            | "sharpness_filter_v2"
            | "scroll_filter"
            | "mask_filter"
            | "mask_filter_v2"
            | "clut_filter"
            | "scale_filter"
            | "gpu_delay"
            | "hdr_tonemap_filter"
            | "crop_filter"
    )
}

pub fn unsupported_video_filters(filters: &[Filter]) -> Vec<&str> {
    filters
        .iter()
        .filter(|f| f.enabled && !is_supported_video_filter(&f.id))
        .filter(|f| !crate::audio_filters::is_audio_filter(&f.id))
        .map(|f| f.id.as_str())
        .collect()
}

/// BT.601 weights as used by OBS' color correction shader.
const LUMA: [f32; 3] = [0.299, 0.587, 0.114];

/// color_correction_filter.c (v2): gamma, contrast, brightness, saturation,
/// hue shift, opacity, color multiply / add.
fn color_correction(s: &Map<String, Value>) -> (f32, Mat4) {
    let g = num(s, "gamma", 0.0);
    let gamma = if g < 0.0 { -g + 1.0 } else { 1.0 / (g + 1.0) };
    let contrast = num(s, "contrast", 0.0) + 1.0;
    let brightness = num(s, "brightness", 0.0);
    let saturation = num(s, "saturation", 0.0) + 1.0;
    let hue = num(s, "hue_shift", 0.0).to_radians();
    let opacity = num(s, "opacity", 1.0);
    let mulc = color(int(s, "color_multiply", 0x00FFFFFF));
    let addc = color(int(s, "color_add", 0x00000000));

    let con: Mat4 = [
        [contrast, 0.0, 0.0, (1.0 - contrast) * 0.5],
        [0.0, contrast, 0.0, (1.0 - contrast) * 0.5],
        [0.0, 0.0, contrast, (1.0 - contrast) * 0.5],
        [0.0, 0.0, 0.0, 1.0],
    ];
    let bri: Mat4 = [
        [1.0, 0.0, 0.0, brightness],
        [0.0, 1.0, 0.0, brightness],
        [0.0, 0.0, 1.0, brightness],
        [0.0, 0.0, 0.0, 1.0],
    ];
    let (r, gw, b) = (
        LUMA[0] * (1.0 - saturation),
        LUMA[1] * (1.0 - saturation),
        LUMA[2] * (1.0 - saturation),
    );
    let sat: Mat4 = [
        [r + saturation, gw, b, 0.0],
        [r, gw + saturation, b, 0.0],
        [r, gw, b + saturation, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ];
    // rotation around the grey axis (1,1,1)/sqrt(3)
    let (cs, sn) = (hue.cos(), hue.sin());
    let k = (1.0 - cs) / 3.0;
    let sq = sn / 3f32.sqrt();
    let hue_m: Mat4 = [
        [cs + k, k - sq, k + sq, 0.0],
        [k + sq, cs + k, k - sq, 0.0],
        [k - sq, k + sq, cs + k, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ];
    let mulm: Mat4 = [
        [mulc[0], 0.0, 0.0, 0.0],
        [0.0, mulc[1], 0.0, 0.0],
        [0.0, 0.0, mulc[2], 0.0],
        [0.0, 0.0, 0.0, opacity],
    ];
    let addm: Mat4 = [
        [1.0, 0.0, 0.0, addc[0]],
        [0.0, 1.0, 0.0, addc[1]],
        [0.0, 0.0, 1.0, addc[2]],
        [0.0, 0.0, 0.0, 1.0],
    ];
    // applied in OBS order: contrast, brightness, saturation, hue, multiply, add
    let m = mul(
        &addm,
        &mul(&mulm, &mul(&hue_m, &mul(&sat, &mul(&bri, &con)))),
    );
    (gamma, m)
}

fn rgb_to_cbcr(c: [f32; 4]) -> [f32; 2] {
    // BT.601 as in chroma_key_filter.c's cb_v4 / cr_v4
    [
        -0.100_644 * c[0] - 0.338_572 * c[1] + 0.439_216 * c[2] + 0.501_961,
        0.439_216 * c[0] - 0.398_942 * c[1] - 0.040_274 * c[2] + 0.501_961,
    ]
}

fn key_color(s: &Map<String, Value>, default_type: &str) -> [f32; 4] {
    let t = s
        .get("key_color_type")
        .and_then(|v| v.as_str())
        .unwrap_or(default_type);
    match t {
        "green" => [0.0, 1.0, 0.0, 1.0],
        "blue" => [0.0, 0.0, 1.0, 1.0],
        "red" => [1.0, 0.0, 0.0, 1.0],
        "magenta" => [1.0, 0.0, 1.0, 1.0],
        _ => color(int(s, "key_color", 0x00FF00)),
    }
}

/// Build the effect for a source's filter chain (enabled filters, in order).
pub fn build_effect(filters: &[Filter], src_w: u32, src_h: u32) -> VideoEffect {
    let mut e = VideoEffect::default();
    for f in filters.iter().filter(|f| f.enabled) {
        let s = &f.settings;
        match f.id.as_str() {
            "color_filter" | "color_filter_v2" => {
                let (g, m) = color_correction(s);
                e.gamma *= g;
                e.matrix = mul(&m, &e.matrix);
            }
            "chroma_key_filter" | "chroma_key_filter_v2" => {
                let kc = key_color(s, "green");
                let cbcr = rgb_to_cbcr(kc);
                e.key = KeyMode::Chroma;
                e.key_color = [cbcr[0], cbcr[1], 0.0, 0.0];
                e.similarity = num(s, "similarity", 400.0) / 1000.0;
                e.smoothness = num(s, "smoothness", 80.0) / 1000.0;
                e.spill = num(s, "spill", 100.0) / 1000.0;
                e.key_opacity *= num(s, "opacity", 1.0);
            }
            "color_key_filter" | "color_key_filter_v2" => {
                e.key = KeyMode::Color;
                e.key_color = key_color(s, "green");
                e.similarity = num(s, "similarity", 80.0) / 1000.0;
                e.smoothness = num(s, "smoothness", 50.0) / 1000.0;
                e.key_opacity *= num(s, "opacity", 1.0);
            }
            "luma_key_filter" | "luma_key_filter_v2" => {
                e.key = KeyMode::Luma;
                e.luma = [
                    num(s, "luma_min", 0.0),
                    num(s, "luma_max", 1.0),
                    num(s, "luma_min_smooth", 0.0),
                    num(s, "luma_max_smooth", 0.0),
                ];
            }
            "sharpness_filter" | "sharpness_filter_v2" => {
                e.sharpness += num(s, "sharpness", 0.08);
            }
            "scroll_filter" => {
                let w = src_w.max(1) as f32;
                let h = src_h.max(1) as f32;
                e.scroll = [num(s, "speed_x", 0.0) / w, num(s, "speed_y", 0.0) / h];
                // limit_cx / limit_cy: a cx x cy window of the scrolled image
                // (shown by cropping; a window larger than the source is not tiled)
                e.scroll_limit = boolean(s, "limit_cx", false) || boolean(s, "limit_cy", false);
                if boolean(s, "limit_cx", false) {
                    let cx = int(s, "cx", 100).clamp(1, 8192) as u32;
                    e.extra_crop.right += src_w.saturating_sub(cx);
                }
                if boolean(s, "limit_cy", false) {
                    let cy = int(s, "cy", 100).clamp(1, 8192) as u32;
                    e.extra_crop.bottom += src_h.saturating_sub(cy);
                }
                e.scroll_loop = boolean(s, "loop", true);
            }
            "mask_filter" | "mask_filter_v2" => {
                let path = s.get("image_path").and_then(|v| v.as_str()).unwrap_or("");
                if !path.is_empty() {
                    let ty = s
                        .get("type")
                        .and_then(|v| v.as_str())
                        .unwrap_or("mask_color_filter.effect");
                    let mut c = color(int(s, "color", 0x00FFFFFF));
                    c[3] = num(s, "opacity", 1.0).min(1.0);
                    if f.id == "mask_filter" {
                        // v1 opacity is 0..100
                        c[3] = (num(s, "opacity", 100.0) / 100.0).min(1.0);
                    }
                    let kind = match ty {
                        t if t.contains("mask_alpha") => 0,
                        t if t.contains("blend_mul") => 2,
                        t if t.contains("blend_add") => 3,
                        t if t.contains("blend_sub") => 4,
                        _ => 1,
                    };
                    // stretch off keeps the image aspect (flag 8)
                    let lock = !boolean(s, "stretch", false);
                    e.mask = Some((path.to_string(), kind | if lock { 8 } else { 0 }, c));
                }
            }
            "clut_filter" => {
                let path = s.get("image_path").and_then(|v| v.as_str()).unwrap_or("");
                if !path.is_empty() {
                    e.clut = Some((path.to_string(), num(s, "clut_amount", 1.0)));
                }
            }
            "scale_filter" => {
                // scale_filter_update
                let res = s.get("resolution").and_then(|v| v.as_str()).unwrap_or("");
                let pair = |sep: char| {
                    let (w, h) = res.split_once(sep)?;
                    Some((w.trim().parse::<u32>().ok()?, h.trim().parse::<u32>().ok()?))
                };
                let samp = s.get("sampling").and_then(|v| v.as_str()).unwrap_or("bicubic").to_ascii_lowercase();
                e.scale.sampling = match samp.as_str() {
                    "point" => 0,
                    "bilinear" => 1,
                    "lanczos" => 3,
                    "area" => 4,
                    _ => 2,
                };
                e.scale.undistort = boolean(s, "undistort", false);
                if res == "基本 (キャンバス) 解像度" || res == "Base (Canvas) Resolution" {
                    e.scale.active = true;
                    e.scale.base = true;
                } else if let Some((w, h)) = pair('x').filter(|p| p.0 > 0 && p.1 > 0) {
                    e.scale.active = true;
                    e.scale_to = Some((w, h));
                } else if let Some((w, h)) = pair(':').filter(|p| p.0 > 0 && p.1 > 0) {
                    e.scale.active = true;
                    e.scale.aspect_only = true;
                    e.scale_to = Some((w, h));
                }
            }
            "hdr_tonemap_filter" => {
                // hdr-tonemap-filter.c: 0 SDR Reinhard / 1 HDR maxRGB /
                // 2 SDR maxRGB (sdr_input/output_maximum_nits)
                let t = int(s, "transform", 0).clamp(0, 2) as u8;
                let (inm, outm) = if t == 2 {
                    (
                        num(s, "sdr_input_maximum_nits", 1000.0),
                        num(s, "sdr_output_maximum_nits", 300.0),
                    )
                } else {
                    (
                        num(s, "hdr_input_maximum_nits", 4000.0),
                        num(s, "hdr_output_maximum_nits", 1000.0),
                    )
                };
                e.tonemap = Some((t, num(s, "sdr_white_level_nits", 300.0), inm, outm));
            }
            "gpu_delay" => {
                e.delay_ms = int(s, "delay_ms", 0).clamp(0, 500) as u32;
            }
            "crop_filter" => {
                let rel = boolean(s, "relative", true);
                let (l, t) = (
                    int(s, "left", 0).max(0) as u32,
                    int(s, "top", 0).max(0) as u32,
                );
                if rel {
                    let r = int(s, "right", 0).max(0) as u32;
                    let b = int(s, "bottom", 0).max(0) as u32;
                    e.extra_crop.left += l;
                    e.extra_crop.top += t;
                    e.extra_crop.right += r;
                    e.extra_crop.bottom += b;
                } else {
                    let cx = int(s, "cx", src_w as i64).max(0) as u32;
                    let cy = int(s, "cy", src_h as i64).max(0) as u32;
                    e.extra_crop.left += l;
                    e.extra_crop.top += t;
                    e.extra_crop.right += src_w.saturating_sub(l + cx);
                    e.extra_crop.bottom += src_h.saturating_sub(t + cy);
                }
            }
            _ => {}
        }
    }
    e
}

/// Apply the effect to one linear rgba pixel on the CPU. Mirrors the HLSL in
/// obsr-win's compositor; used for tests and for software paths.
pub fn apply_pixel(e: &VideoEffect, px: [f32; 4]) -> [f32; 4] {
    let mut c = px;
    for v in c.iter_mut().take(3) {
        *v = v.max(0.0).powf(e.gamma);
    }
    let m = &e.matrix;
    let mut o = [0.0f32; 4];
    for (i, row) in m.iter().enumerate() {
        o[i] = row[0] * c[0]
            + row[1] * c[1]
            + row[2] * c[2]
            + row[3] * if i == 3 { c[3] } else { 1.0 };
    }
    // alpha row multiplies alpha only
    o[3] = m[3][3] * c[3];
    let mut c = o;
    match e.key {
        KeyMode::None => {}
        KeyMode::Chroma => {
            let cbcr = rgb_to_cbcr(c);
            let d =
                ((cbcr[0] - e.key_color[0]).powi(2) + (cbcr[1] - e.key_color[1]).powi(2)).sqrt();
            let base = d - e.similarity;
            let full = (base / e.smoothness.max(1e-4)).clamp(0.0, 1.0).powf(1.5);
            let spill = (base / e.spill.max(1e-4)).clamp(0.0, 1.0).powf(1.5);
            c[3] *= full * e.key_opacity;
            let grey = c[0] * 0.2126 + c[1] * 0.7152 + c[2] * 0.0722;
            for v in c.iter_mut().take(3) {
                *v = grey + (*v - grey) * spill;
            }
        }
        KeyMode::Color => {
            let d = ((c[0] - e.key_color[0]).powi(2)
                + (c[1] - e.key_color[1]).powi(2)
                + (c[2] - e.key_color[2]).powi(2))
            .sqrt();
            c[3] *= ((d - e.similarity) / e.smoothness.max(1e-4)).clamp(0.0, 1.0) * e.key_opacity;
        }
        KeyMode::Luma => {
            let l = c[0] * 0.2126 + c[1] * 0.7152 + c[2] * 0.0722;
            let [lmin, lmax, smin, smax] = e.luma;
            let lo = smoothstep(lmin - smin, lmin, l);
            let hi = 1.0 - smoothstep(lmax, lmax + smax, l);
            let lo = if smin == 0.0 {
                (l >= lmin) as i32 as f32
            } else {
                lo
            };
            let hi = if smax == 0.0 {
                (l <= lmax) as i32 as f32
            } else {
                hi
            };
            c[3] *= lo * hi;
        }
    }
    c
}

fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn f(id: &str, s: Value) -> Filter {
        Filter {
            id: id.into(),
            name: id.into(),
            enabled: true,
            settings: s.as_object().unwrap().clone(),
        }
    }

    #[test]
    fn default_color_correction_is_identity() {
        let e = build_effect(&[f("color_filter_v2", json!({}))], 10, 10);
        let p = apply_pixel(&e, [0.3, 0.5, 0.7, 1.0]);
        for (a, b) in p.iter().zip([0.3, 0.5, 0.7, 1.0]) {
            assert!((a - b).abs() < 1e-5, "{p:?}");
        }
    }

    #[test]
    fn saturation_minus_one_is_grey() {
        let e = build_effect(&[f("color_filter_v2", json!({"saturation": -1.0}))], 1, 1);
        let p = apply_pixel(&e, [1.0, 0.0, 0.0, 1.0]);
        assert!((p[0] - p[1]).abs() < 1e-5 && (p[1] - p[2]).abs() < 1e-5);
        assert!((p[0] - 0.299).abs() < 1e-4);
    }

    #[test]
    fn hue_shift_keeps_grey() {
        let e = build_effect(&[f("color_filter_v2", json!({"hue_shift": 90.0}))], 1, 1);
        let p = apply_pixel(&e, [0.5, 0.5, 0.5, 1.0]);
        assert!((p[0] - 0.5).abs() < 1e-5 && (p[2] - 0.5).abs() < 1e-5);
    }

    #[test]
    fn chroma_key_removes_green_keeps_skin() {
        let e = build_effect(&[f("chroma_key_filter_v2", json!({}))], 1, 1);
        assert!(apply_pixel(&e, [0.0, 1.0, 0.0, 1.0])[3] < 0.01);
        assert!(apply_pixel(&e, [0.9, 0.7, 0.6, 1.0])[3] > 0.99);
    }

    #[test]
    fn color_key_and_luma_key() {
        let e = build_effect(
            &[f("color_key_filter_v2", json!({"key_color_type": "blue"}))],
            1,
            1,
        );
        assert_eq!(apply_pixel(&e, [0.0, 0.0, 1.0, 1.0])[3], 0.0);
        let l = build_effect(&[f("luma_key_filter_v2", json!({"luma_max": 0.5}))], 1, 1);
        assert_eq!(apply_pixel(&l, [1.0, 1.0, 1.0, 1.0])[3], 0.0);
        assert_eq!(apply_pixel(&l, [0.1, 0.1, 0.1, 1.0])[3], 1.0);
    }

    #[test]
    fn crop_filter_absolute() {
        let e = build_effect(
            &[f(
                "crop_filter",
                json!({"relative": false, "left": 10, "top": 20, "cx": 100, "cy": 50}),
            )],
            200,
            100,
        );
        assert_eq!(
            (
                e.extra_crop.left,
                e.extra_crop.top,
                e.extra_crop.right,
                e.extra_crop.bottom
            ),
            (10, 20, 90, 30)
        );
        assert!(!e.has_shader_work());
    }

    #[test]
    fn scale_aspect_base_undistort() {
        let e = build_effect(&[f("scale_filter", json!({"resolution": "4:3", "undistort": true}))], 1920, 1080);
        // wider source to 4:3: height grows (scale-filter.c aspect_ratio_only)
        let r = resolve_scale(&e.scale, e.scale_to, 1920, 1080, (1280, 720)).unwrap();
        assert_eq!(r.0, (1920, 1440));
        assert!(r.1 > 0.0);
        let e = build_effect(&[f("scale_filter", json!({"resolution": "基本 (キャンバス) 解像度", "sampling": "point"}))], 1920, 1080);
        assert_eq!(resolve_scale(&e.scale, e.scale_to, 1920, 1080, (1280, 720)), Some(((1280, 720), 0.0)));
        let e = build_effect(&[f("scale_filter", json!({"resolution": "未設定"}))], 1, 1);
        assert_eq!(resolve_scale(&e.scale, e.scale_to, 1, 1, (1, 1)), None);
    }

    #[test]
    fn mask_clut_scale_parse() {
        let e = build_effect(
            &[
                f(
                    "mask_filter_v2",
                    json!({"image_path": "m.png", "type": "mask_alpha_filter.effect"}),
                ),
                f(
                    "clut_filter",
                    json!({"image_path": "lut.png", "clut_amount": 0.5}),
                ),
                f("scale_filter", json!({"resolution": "1280x720"})),
            ],
            1920,
            1080,
        );
        assert_eq!(e.mask.as_ref().unwrap().1, 8);
        assert_eq!(e.clut, Some(("lut.png".into(), 0.5)));
        assert_eq!(e.scale_to, Some((1280, 720)));
        assert!(e.has_shader_work());
        let s = build_effect(&[f("scale_filter", json!({"resolution": "640x360"}))], 1, 1);
        assert!(!s.has_shader_work());
    }

    #[test]
    fn disabled_filters_ignored() {
        let mut x = f("color_filter_v2", json!({"brightness": 0.5}));
        x.enabled = false;
        assert!(build_effect(&[x], 1, 1).is_identity());
    }
}
