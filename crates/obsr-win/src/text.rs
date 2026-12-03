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
}

fn n(s: &Map<String, Value>, k: &str, d: i64) -> i64 {
    s.get(k).and_then(|v| v.as_i64()).unwrap_or(d)
}

impl TextStyle {
    pub fn from_settings(s: &Map<String, Value>) -> Self {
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
        let ext = s.get("extents").and_then(|v| v.as_bool()).unwrap_or(false);
        Self {
            text,
            face: fs("face")
                .and_then(|v| v.as_str())
                .unwrap_or("Arial")
                .to_string(),
            size: fs("size").and_then(|v| v.as_i64()).unwrap_or(36) as i32,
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
            ANTIALIASED_QUALITY.0 as u32,
            0,
            PCWSTR(face.as_ptr()),
        );
        let old = SelectObject(hdc, font);
        let text = if st.text.is_empty() {
            " ".to_string()
        } else {
            st.text.replace("\r\n", "\n")
        };
        let mut wtext: Vec<u16> = text.encode_utf16().collect();
        let fmt = match st.align.as_str() {
            "center" => DT_CENTER,
            "right" => DT_RIGHT,
            _ => DT_LEFT,
        } | DT_NOPREFIX
            | DT_EXPANDTABS;
        let mut rc = RECT::default();
        DrawTextW(hdc, &mut wtext, &mut rc, fmt | DT_CALCRECT);
        let pad = if st.outline {
            st.outline_size.max(0)
        } else {
            0
        };
        let (mut w, mut h) = (
            (rc.right + pad * 2).max(1) as u32,
            (rc.bottom + pad * 2).max(1) as u32,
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
        let mut draw = RECT {
            left: pad,
            top: pad,
            right: w as i32 - pad,
            bottom: h as i32 - pad,
        };
        DrawTextW(hdc, &mut wtext, &mut draw, fmt | DT_WORDBREAK);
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
        if !outline.is_empty() {
            over(
                rgb(st.outline_color),
                outline[i] as f32 / 255.0 * st.outline_opacity as f32 / 100.0,
            );
        }
        over(
            rgb(st.color),
            cov[i] as f32 / 255.0 * st.opacity as f32 / 100.0,
        );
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
