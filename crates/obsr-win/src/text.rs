//! Text (GDI+) source: port of plugins/obs-text (obs-text.cpp) using plain GDI.
//! Text is drawn white-on-black into a DIB; the coverage becomes alpha and
//! the OBS color/opacity/background/outline settings are applied on the CPU.

use crate::d3d::Device;
use serde_json::{Map, Value};
use windows::core::{Result, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Gdi::*;

#[derive(Clone, Debug, PartialEq)]
pub struct TextStyle {
    pub text: String,
    pub face: String,
    pub size: i32,
    pub flags: i64,
    pub color: u32,
    pub opacity: u32,
    pub bk_color: u32,
    pub bk_opacity: u32,
    pub align: String,
    pub outline: bool,
    pub outline_size: i32,
    pub outline_color: u32,
    pub outline_opacity: u32,
    pub extents: Option<(u32, u32)>,
    /// gradient fill: (color, opacity, direction degrees)
    pub gradient: Option<(u32, u32, f32)>,
    /// "top", "center", "bottom" (with custom extents)
    pub valign: String,
    pub vertical: bool,
    /// extents_wrap: word wrap inside the custom text extents
    pub wrap: bool,
    pub antialiasing: bool,
    /// text_ft2: black copy 4 px right / down (draw_drop_shadow)
    pub shadow: bool,
    /// text_ft2 custom_width (>= 100): wrap at this width, height follows
    pub wrap_width: Option<u32>,
}

/// obs-text transform: 1 uppercase, 2 lowercase, 3 start case.
pub fn transform_text(t: &str, mode: i64) -> String {
    match mode {
        1 => t.to_uppercase(),
        2 => t.to_lowercase(),
        3 => {
            let mut out = String::new();
            let mut start = true;
            for c in t.chars() {
                if start && c.is_alphabetic() {
                    out.extend(c.to_uppercase());
                    start = false;
                } else {
                    out.extend(c.to_lowercase());
                }
                if c.is_whitespace() {
                    start = true;
                }
            }
            out
        }
        _ => t.to_string(),
    }
}

/// Chat log mode: only the last `lines` lines (obs-text chatlog_lines).
pub fn chatlog(t: &str, lines: usize) -> String {
    let v: Vec<&str> = t.lines().collect();
    v[v.len().saturating_sub(lines.max(1))..].join("\n")
}

fn n(s: &Map<String, Value>, k: &str, d: i64) -> i64 {
    s.get(k).and_then(|v| v.as_i64()).unwrap_or(d)
}

impl TextStyle {
    pub fn from_settings(s: &Map<String, Value>) -> Self {
        Self::from_source("text_gdiplus_v3", s)
    }
    pub fn from_source(id: &str, s: &Map<String, Value>) -> Self {
        if id.starts_with("text_ft2") {
            return Self::from_ft2(id, s);
        }
        let font = s.get("font").and_then(|v| v.as_object());
        let fs = |k: &str| font.and_then(|f| f.get(k));
        let mut text = s
            .get("text")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if s.get("read_from_file")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        {
            if let Some(p) = s.get("file").and_then(|v| v.as_str()) {
                text = std::fs::read_to_string(p).unwrap_or_default();
            }
        }
        if s.get("chatlog").and_then(|v| v.as_bool()).unwrap_or(false) {
            text = chatlog(&text, n(s, "chatlog_lines", 6).clamp(1, 1000) as usize);
        }
        text = transform_text(&text, n(s, "transform", 0));
        let ext = s.get("extents").and_then(|v| v.as_bool()).unwrap_or(false);
        let b = |k: &str, d: bool| s.get(k).and_then(|v| v.as_bool()).unwrap_or(d);
        Self {
            text,
            face: fs("face")
                .and_then(|v| v.as_str())
                .unwrap_or("Arial")
                .to_string(),
            size: fs("size").and_then(|v| v.as_i64()).unwrap_or(obsr_core::source::text_default_size(id)) as i32,
            flags: fs("flags").and_then(|v| v.as_i64()).unwrap_or(0),
            color: n(s, "color", 0xFFFFFF) as u32,
            opacity: n(s, "opacity", 100).clamp(0, 100) as u32,
            bk_color: n(s, "bk_color", 0) as u32,
            bk_opacity: n(s, "bk_opacity", 0).clamp(0, 100) as u32,
            align: s
                .get("align")
                .and_then(|v| v.as_str())
                .unwrap_or("left")
                .to_string(),
            outline: s.get("outline").and_then(|v| v.as_bool()).unwrap_or(false),
            outline_size: n(s, "outline_size", 2) as i32,
            outline_color: n(s, "outline_color", 0xFFFFFF) as u32,
            outline_opacity: n(s, "outline_opacity", 100).clamp(0, 100) as u32,
            extents: ext.then(|| {
                (
                    n(s, "extents_cx", 100).max(1) as u32,
                    n(s, "extents_cy", 100).max(1) as u32,
                )
            }),
            gradient: b("gradient", false).then(|| {
                (
                    n(s, "gradient_color", 0xFFFFFF) as u32,
                    n(s, "gradient_opacity", 100).clamp(0, 100) as u32,
                    s.get("gradient_dir")
                        .and_then(|v| v.as_f64())
                        .unwrap_or(90.0) as f32,
                )
            }),
            valign: s
                .get("valign")
                .and_then(|v| v.as_str())
                .unwrap_or("top")
                .to_string(),
            vertical: b("vertical", false),
            wrap: b("extents_wrap", true),
            antialiasing: b("antialiasing", true),
            shadow: false,
            wrap_width: None,
        }
    }

    /// text-freetype2 settings (ft2_source_update / ft2_source_defaults):
    /// color1 top / color2 bottom (0xAABBGGRR), black outline and drop
    /// shadow, custom_width wrapping, from_file / text_file, log_mode.
    fn from_ft2(id: &str, s: &Map<String, Value>) -> Self {
        let b = |k: &str, d: bool| s.get(k).and_then(|v| v.as_bool()).unwrap_or(d);
        let font = s.get("font").and_then(|v| v.as_object());
        let fs = |k: &str| font.and_then(|f| f.get(k));
        let mut text = if b("from_file", false) {
            s.get("text_file")
                .and_then(|v| v.as_str())
                .and_then(|p| std::fs::read_to_string(p).ok())
                .unwrap_or_default()
        } else {
            s.get("text").and_then(|v| v.as_str()).unwrap_or("").to_string()
        };
        if b("log_mode", false) {
            text = chatlog(&text, n(s, "log_lines", 6).clamp(1, 1000) as usize);
        }
        let c1 = n(s, "color1", 0xFFFF_FFFF) as u32;
        let c2 = n(s, "color2", 0xFFFF_FFFF) as u32;
        let op = |c: u32| ((c >> 24) * 100 + 127) / 255;
        let cw = n(s, "custom_width", 0).clamp(0, 4096) as u32;
        Self {
            text,
            face: fs("face").and_then(|v| v.as_str()).unwrap_or("Arial").to_string(),
            size: fs("size")
                .and_then(|v| v.as_i64())
                .unwrap_or(obsr_core::source::text_default_size(id)) as i32,
            flags: fs("flags").and_then(|v| v.as_i64()).unwrap_or(0),
            color: c1 & 0xFF_FFFF,
            opacity: op(c1),
            bk_color: 0,
            bk_opacity: 0,
            align: "left".into(),
            outline: b("outline", false),
            outline_size: 2,
            outline_color: 0,
            outline_opacity: 100,
            extents: None,
            gradient: (c1 != c2).then(|| (c2 & 0xFF_FFFF, op(c2), 90.0)),
            valign: "top".into(),
            vertical: false,
            wrap: b("word_wrap", false),
            antialiasing: b("antialiasing", true),
            shadow: b("drop_shadow", false),
            wrap_width: (cw >= 100).then_some(cw),
        }
    }
}

/// Render to BGRA (non-premultiplied). Returns (w, h, pixels).
pub fn render(st: &TextStyle) -> (u32, u32, Vec<u8>) {
    unsafe {
        let hdc = CreateCompatibleDC(None);
        let face: Vec<u16> = st.face.encode_utf16().chain([0]).collect();
        let font = CreateFontW(
            -st.size.max(1),
            0,
            0,
            0,
            if st.flags & 1 != 0 { 700 } else { 400 },
            (st.flags & 2 != 0) as u32,
            (st.flags & 4 != 0) as u32,
            (st.flags & 8 != 0) as u32,
            DEFAULT_CHARSET.0 as u32,
            OUT_DEFAULT_PRECIS.0 as u32,
            CLIP_DEFAULT_PRECIS.0 as u32,
            if st.antialiasing {
                ANTIALIASED_QUALITY.0 as u32
            } else {
                NONANTIALIASED_QUALITY.0 as u32
            },
            0,
            PCWSTR(face.as_ptr()),
        );
        let old = SelectObject(hdc, font);
        let text = if st.text.is_empty() {
            " ".to_string()
        } else {
            st.text.replace("\r\n", "\n")
        };
        // vertical text: one character per row, columns right to left
        let text = if st.vertical {
            let cols: Vec<Vec<char>> = text.lines().map(|l| l.chars().collect()).collect();
            let rows = cols.iter().map(|c| c.len()).max().unwrap_or(0);
            let mut out = Vec::new();
            for r in 0..rows {
                let line: String = cols
                    .iter()
                    .rev()
                    .map(|c| c.get(r).copied().unwrap_or('\u{3000}'))
                    .collect();
                out.push(line);
            }
            out.join("\n")
        } else {
            text
        };
        let mut wtext: Vec<u16> = text.encode_utf16().collect();
        let fmt = match st.align.as_str() {
            "center" => DT_CENTER,
            "right" => DT_RIGHT,
            _ => DT_LEFT,
        } | DT_NOPREFIX
            | DT_EXPANDTABS;
        let mut rc = RECT {
            right: st.wrap_width.map(|w| w as i32).unwrap_or(0),
            ..Default::default()
        };
        let ft2_wrap = if st.wrap_width.is_some() {
            DT_WORDBREAK | DT_EDITCONTROL
        } else {
            DRAW_TEXT_FORMAT(0)
        };
        DrawTextW(hdc, &mut wtext, &mut rc, fmt | ft2_wrap | DT_CALCRECT);
        if let Some(ww) = st.wrap_width {
            rc.right = ww as i32;
        }
        let sh = if st.shadow { 4 } else { 0 };
        let pad = if st.outline {
            st.outline_size.max(0)
        } else {
            0
        };
        let (mut w, mut h) = (
            (rc.right + pad * 2 + sh).max(1) as u32,
            (rc.bottom + pad * 2 + sh).max(1) as u32,
        );
        if let Some((ew, eh)) = st.extents {
            w = ew;
            h = eh;
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let dib =
            CreateDIBSection(hdc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0).unwrap_or_default();
        let oldbmp = SelectObject(hdc, dib);
        SetBkMode(hdc, TRANSPARENT);
        SetTextColor(hdc, COLORREF(0xFFFFFF));
        let wrap = if st.extents.is_some() && st.wrap {
            DT_WORDBREAK
        } else {
            ft2_wrap
        };
        // vertical alignment inside custom extents
        let mut measure = RECT {
            left: 0,
            top: 0,
            right: w as i32 - pad * 2 - sh,
            bottom: 0,
        };
        DrawTextW(hdc, &mut wtext, &mut measure, fmt | wrap | DT_CALCRECT);
        let free = (h as i32 - pad * 2 - measure.bottom).max(0);
        let top = pad
            + match st.valign.as_str() {
                "center" => free / 2,
                "bottom" => free,
                _ => 0,
            };
        let mut draw = RECT {
            left: pad,
            top,
            right: w as i32 - pad - sh,
            bottom: h as i32 - pad - sh,
        };
        DrawTextW(hdc, &mut wtext, &mut draw, fmt | wrap);
        let _ = GdiFlush();
        let n = (w * h) as usize;
        let cov: Vec<u8> = if bits.is_null() {
            vec![0; n]
        } else {
            std::slice::from_raw_parts(bits as *const u8, n * 4)
                .chunks(4)
                .map(|p| p[1])
                .collect()
        };
        SelectObject(hdc, oldbmp);
        SelectObject(hdc, old);
        let _ = DeleteObject(dib);
        let _ = DeleteObject(font);
        let _ = DeleteDC(hdc);
        (w, h, compose(st, w, h, &cov, pad))
    }
}

/// Colorize coverage: background, outline (dilated coverage), then text.
pub fn compose(st: &TextStyle, w: u32, h: u32, cov: &[u8], pad: i32) -> Vec<u8> {
    let (w, h) = (w as i32, h as i32);
    let outline: Vec<u8> = if st.outline && pad > 0 {
        let mut o = vec![0u8; cov.len()];
        for y in 0..h {
            for x in 0..w {
                let mut m = 0u8;
                for dy in -pad..=pad {
                    for dx in -pad..=pad {
                        if dx * dx + dy * dy > pad * pad {
                            continue;
                        }
                        let (xx, yy) = (x + dx, y + dy);
                        if xx >= 0 && yy >= 0 && xx < w && yy < h {
                            m = m.max(cov[(yy * w + xx) as usize]);
                        }
                    }
                }
                o[(y * w + x) as usize] = m;
            }
        }
        o
    } else {
        Vec::new()
    };
    let rgb = |c: u32| {
        [
            (c >> 16 & 0xff) as f32,
            (c >> 8 & 0xff) as f32,
            (c & 0xff) as f32,
        ]
    }; // -> b,g,r from 0xBBGGRR
    let layers = |i: usize| {
        let mut px = [0f32; 4]; // b g r a, premultiplied accumulation
        let mut over = |c: [f32; 3], a: f32| {
            for k in 0..3 {
                px[k] = c[k] * a + px[k] * (1.0 - a);
            }
            px[3] = a + px[3] * (1.0 - a);
        };
        if st.bk_opacity > 0 {
            over(rgb(st.bk_color), st.bk_opacity as f32 / 100.0);
        }
        if st.shadow {
            let (x, y) = (i as i32 % w - 4, i as i32 / w - 4);
            if x >= 0 && y >= 0 {
                let c = cov[(y * w + x) as usize] as f32 / 255.0;
                over([0.0; 3], c * st.opacity as f32 / 100.0);
            }
        }
        if !outline.is_empty() {
            over(
                rgb(st.outline_color),
                outline[i] as f32 / 255.0 * st.outline_opacity as f32 / 100.0,
            );
        }
        let (fill, op) = match st.gradient {
            Some((gc, gop, dir)) => {
                // position along the gradient direction, 0 at the start colour
                let (x, y) = ((i as i32 % w) as f32, (i as i32 / w) as f32);
                // GDI+ LinearGradientBrush angle: clockwise from the x axis
                let (dx, dy) = (dir.to_radians().cos(), dir.to_radians().sin());
                let span = (w as f32 * dx.abs() + h as f32 * dy.abs()).max(1.0);
                let ox = if dx >= 0.0 { 0.0 } else { w as f32 };
                let oy = if dy >= 0.0 { 0.0 } else { h as f32 };
                let t = (((x - ox) * dx + (y - oy) * dy) / span).clamp(0.0, 1.0);
                let (a, b) = (rgb(st.color), rgb(gc));
                (
                    [
                        a[0] + (b[0] - a[0]) * t,
                        a[1] + (b[1] - a[1]) * t,
                        a[2] + (b[2] - a[2]) * t,
                    ],
                    st.opacity as f32 + (gop as f32 - st.opacity as f32) * t,
                )
            }
            None => (rgb(st.color), st.opacity as f32),
        };
        over(fill, cov[i] as f32 / 255.0 * op / 100.0);
        px
    };
    let mut out = vec![0u8; cov.len() * 4];
    for i in 0..cov.len() {
        let p = layers(i);
        let a = p[3];
        for k in 0..3 {
            out[i * 4 + k] = if a > 0.0 {
                (p[k] / a).round().clamp(0.0, 255.0) as u8
            } else {
                0
            };
        }
        out[i * 4 + 3] = (a * 255.0).round() as u8;
    }
    out
}

pub fn upload(dev: &Device, w: u32, h: u32, px: &[u8]) -> Result<ID3D11Texture2D> {
    let tex = dev.texture(w, h, DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_BIND_SHADER_RESOURCE)?;
    unsafe {
        dev.context
            .UpdateSubresource(&tex, 0, None, px.as_ptr() as _, w * 4, 0)
    };
    Ok(tex)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transform_chatlog_gradient() {
        assert_eq!(transform_text("hello wORLD", 3), "Hello World");
        assert_eq!(transform_text("abc", 1), "ABC");
        assert_eq!(chatlog("a\nb\nc\nd", 2), "c\nd");
        let mut s = Map::new();
        s.insert("gradient".into(), true.into());
        s.insert("color".into(), 0x000000.into());
        s.insert("gradient_color".into(), 0xFFFFFF.into());
        s.insert("gradient_dir".into(), 90.0.into());
        let st = TextStyle::from_settings(&s);
        let cov = vec![255u8; 4 * 10];
        let px = compose(&st, 4, 10, &cov, 0);
        // top row black, bottom row near white (90 degrees = top to bottom)
        assert!(
            px[0] < 30 && px[(9 * 4) * 4] > 220,
            "{} {}",
            px[0],
            px[36 * 4]
        );
    }
}
