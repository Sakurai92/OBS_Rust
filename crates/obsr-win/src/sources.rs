//! Video inputs other than WGC capture: image source, text (GDI+) source.
//! Ports (by behaviour) of plugins/image-source/image-source.c and
//! plugins/obs-text/gdiplus/obs-text.cpp. Text is drawn with DirectWrite +
//! Direct2D instead of GDI+ (same settings keys).

use crate::capture::WgcCapture;
use crate::compositor::{load_image_texture, texture_from_rgba, AlphaMode};
use crate::d3d::Device;
use obsr_core::video_filters::rgba_from_obs;
use serde_json::{Map, Value};
use windows::core::{Interface, Result, HSTRING, PCWSTR};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Texture2D, D3D11_BIND_FLAG, D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE,
};
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::IDXGISurface;

/// Anything that produces a texture for a scene item.
pub trait VideoInput {
    /// (texture, width, height, premultiplied alpha)
    fn frame(&mut self) -> Option<(ID3D11Texture2D, u32, u32, AlphaMode)>;
}

/// Media source: frames from a `media::Player` uploaded to a texture.
pub struct MediaSource {
    pub player: std::sync::Arc<crate::media::Player>,
    dev: Device,
    tex: Option<(ID3D11Texture2D, u32, u32)>,
    uploaded: u64,
}

impl MediaSource {
    pub fn new(dev: &Device, name: &str, settings: &Map<String, Value>) -> Self {
        Self {
            player: crate::media::Player::open(name, settings),
            dev: dev.clone(),
            tex: None,
            uploaded: 0,
        }
    }
}

impl VideoInput for MediaSource {
    fn frame(&mut self) -> Option<(ID3D11Texture2D, u32, u32, AlphaMode)> {
        let f = self.player.frame.lock();
        if f.serial != self.uploaded {
            self.uploaded = f.serial;
            if f.width == 0 || f.data.len() != (f.width * f.height * 4) as usize {
                self.tex = None;
            } else {
                if self
                    .tex
                    .as_ref()
                    .map(|t| (t.1, t.2) != (f.width, f.height))
                    .unwrap_or(true)
                {
                    self.tex = self
                        .dev
                        .texture(
                            f.width,
                            f.height,
                            DXGI_FORMAT_B8G8R8A8_UNORM,
                            D3D11_BIND_SHADER_RESOURCE,
                        )
                        .ok()
                        .map(|t| (t, f.width, f.height));
                }
                if let Some((t, w, _)) = &self.tex {
                    unsafe {
                        self.dev.context.UpdateSubresource(
                            t,
                            0,
                            None,
                            f.data.as_ptr() as _,
                            w * 4,
                            0,
                        )
                    };
                }
            }
        }
        self.tex
            .as_ref()
            .map(|(t, w, h)| (t.clone(), *w, *h, AlphaMode::Straight))
    }
}

/// Image slide show (port of plugins/image-source/obs-slideshow-mk2.c):
/// same settings keys; cut / fade / slide / swipe transitions drawn with
/// Direct2D. MEMORY: only the current and the next image are decoded (OBS
/// keeps every image of the list loaded).
pub struct Slideshow {
    files: Vec<std::path::PathBuf>,
    index: usize,
    slide_ms: u64,
    trans_ms: u64,
    transition: String,
    looping: bool,
    randomize: bool,
    size: (u32, u32),
    rt: Option<(ID3D11Texture2D, ID2D1RenderTarget)>,
    cur: Option<ID2D1Bitmap>,
    prev: Option<ID2D1Bitmap>,
    changed_at: std::time::Instant,
    drawn: Option<f32>,
    dev: Device,
    rng: u64,
}

const IMAGE_EXTS: &[&str] = &["png", "jpg", "jpeg", "bmp", "gif", "webp", "tga", "psd"];

impl Slideshow {
    pub fn new(dev: &Device, s: &Map<String, Value>) -> Self {
        let mut files = Vec::new();
        for f in s
            .get("files")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default()
        {
            if f.get("hidden").and_then(|v| v.as_bool()).unwrap_or(false) {
                continue;
            }
            let Some(p) = f.get("value").and_then(|v| v.as_str()) else {
                continue;
            };
            let p = std::path::PathBuf::from(p);
            if p.is_dir() {
                let mut v: Vec<_> = std::fs::read_dir(&p)
                    .map(|rd| rd.flatten().map(|e| e.path()).collect())
                    .unwrap_or_default();
                v.retain(|x| {
                    x.extension()
                        .and_then(|e| e.to_str())
                        .map(|e| IMAGE_EXTS.contains(&e.to_ascii_lowercase().as_str()))
                        .unwrap_or(false)
                });
                v.sort();
                files.extend(v);
            } else {
                files.push(p);
            }
        }
        let size = s
            .get("use_custom_size")
            .and_then(|v| v.as_str())
            .and_then(|v| v.split_once('x'))
            .and_then(|(w, h)| Some((w.trim().parse().ok()?, h.trim().parse().ok()?)))
            .unwrap_or((0, 0));
        let mut me = Self {
            files,
            index: 0,
            slide_ms: s
                .get("slide_time")
                .and_then(|v| v.as_u64())
                .unwrap_or(8000)
                .max(50),
            trans_ms: s
                .get("transition_speed")
                .and_then(|v| v.as_u64())
                .unwrap_or(700),
            transition: s
                .get("transition")
                .and_then(|v| v.as_str())
                .unwrap_or("fade")
                .to_string(),
            looping: s.get("loop").and_then(|v| v.as_bool()).unwrap_or(true),
            randomize: s
                .get("randomize")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            size,
            rt: None,
            cur: None,
            prev: None,
            changed_at: std::time::Instant::now(),
            drawn: None,
            dev: dev.clone(),
            rng: crate::clock::now_ns() | 1,
        };
        if me.size == (0, 0) {
            // OBS: automatic size = the largest image
            for f in &me.files {
                if let Ok((w, h)) = image::image_dimensions(f) {
                    me.size = (me.size.0.max(w), me.size.1.max(h));
                }
            }
        }
        if me.size.0 > 0 {
            me.rt = slideshow_target(dev, me.size.0, me.size.1).ok();
        }
        me.cur = me.load(0);
        me
    }

    fn load(&self, i: usize) -> Option<ID2D1Bitmap> {
        let (_, rt) = self.rt.as_ref()?;
        let img = image::open(self.files.get(i)?).ok()?.to_rgba8();
        let (w, h) = img.dimensions();
        let mut px = img.into_raw();
        for p in px.chunks_exact_mut(4) {
            let a = p[3] as u32;
            let (r, g, b) = (
                p[0] as u32 * a / 255,
                p[1] as u32 * a / 255,
                p[2] as u32 * a / 255,
            );
            p[0] = b as u8;
            p[1] = g as u8;
            p[2] = r as u8;
        }
        let props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        unsafe {
            rt.CreateBitmap(
                D2D_SIZE_U {
                    width: w,
                    height: h,
                },
                Some(px.as_ptr() as _),
                w * 4,
                &props,
            )
            .ok()
        }
    }

    fn next_index(&mut self) -> Option<usize> {
        let n = self.files.len();
        if n < 2 {
            return None;
        }
        if self.randomize {
            self.rng ^= self.rng << 13;
            self.rng ^= self.rng >> 7;
            self.rng ^= self.rng << 17;
            let mut i = (self.rng % n as u64) as usize;
            if i == self.index {
                i = (i + 1) % n;
            }
            return Some(i);
        }
        if self.index + 1 < n {
            Some(self.index + 1)
        } else if self.looping {
            Some(0)
        } else {
            None
        }
    }

    fn draw(&mut self, t: f32) -> Option<()> {
        let (_, rt) = self.rt.as_ref()?;
        let (w, h) = (self.size.0 as f32, self.size.1 as f32);
        let fit = |b: &ID2D1Bitmap, dx: f32| -> D2D_RECT_F {
            let s = unsafe { b.GetSize() };
            let k = (w / s.width).min(h / s.height);
            let (bw, bh) = (s.width * k, s.height * k);
            let x = (w - bw) / 2.0 + dx;
            let y = (h - bh) / 2.0;
            D2D_RECT_F {
                left: x,
                top: y,
                right: x + bw,
                bottom: y + bh,
            }
        };
        unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));
            let mode = D2D1_BITMAP_INTERPOLATION_MODE_LINEAR;
            match (&self.prev, &self.cur, self.transition.as_str()) {
                (Some(p), Some(c), "slide") if t < 1.0 => {
                    rt.DrawBitmap(p, Some(&fit(p, -t * w)), 1.0, mode, None);
                    rt.DrawBitmap(c, Some(&fit(c, (1.0 - t) * w)), 1.0, mode, None);
                }
                (Some(p), Some(c), "swipe") if t < 1.0 => {
                    rt.DrawBitmap(p, Some(&fit(p, 0.0)), 1.0, mode, None);
                    rt.DrawBitmap(c, Some(&fit(c, (1.0 - t) * w)), 1.0, mode, None);
                }
                (Some(p), Some(c), "fade") if t < 1.0 => {
                    rt.DrawBitmap(p, Some(&fit(p, 0.0)), 1.0 - t, mode, None);
                    rt.DrawBitmap(c, Some(&fit(c, 0.0)), t, mode, None);
                }
                (_, Some(c), _) => rt.DrawBitmap(c, Some(&fit(c, 0.0)), 1.0, mode, None),
                _ => {}
            }
            rt.EndDraw(None, None).ok()?;
        }
        Some(())
    }
}

fn slideshow_target(dev: &Device, w: u32, h: u32) -> Result<(ID3D11Texture2D, ID2D1RenderTarget)> {
    let tex = dev.texture(
        w,
        h,
        DXGI_FORMAT_B8G8R8A8_UNORM,
        D3D11_BIND_FLAG(D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0),
    )?;
    let surface: IDXGISurface = tex.cast()?;
    let factory: ID2D1Factory =
        unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)? };
    let props = D2D1_RENDER_TARGET_PROPERTIES {
        r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        usage: D2D1_RENDER_TARGET_USAGE_NONE,
        minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
    };
    let rt = unsafe { factory.CreateDxgiSurfaceRenderTarget(&surface, &props)? };
    Ok((tex, rt))
}

impl VideoInput for Slideshow {
    fn frame(&mut self) -> Option<(ID3D11Texture2D, u32, u32, AlphaMode)> {
        let el = self.changed_at.elapsed().as_millis() as u64;
        if el >= self.slide_ms {
            if let Some(i) = self.next_index() {
                self.index = i;
                self.prev = self.cur.take();
                self.cur = self.load(i);
                self.changed_at = std::time::Instant::now();
                self.drawn = None;
            }
        }
        let el = self.changed_at.elapsed().as_millis() as u64;
        let t = if self.prev.is_none() || self.transition == "cut" || self.trans_ms == 0 {
            1.0
        } else {
            (el as f32 / self.trans_ms as f32).min(1.0)
        };
        if self.drawn != Some(t) {
            self.draw(t);
            self.drawn = Some(t);
            if t >= 1.0 {
                self.prev = None; // MEMORY
            }
        }
        let _ = &self.dev;
        self.rt.as_ref().map(|(tex, _)| {
            (
                tex.clone(),
                self.size.0,
                self.size.1,
                AlphaMode::Premultiplied,
            )
        })
    }
}

impl VideoInput for WgcCapture {
    fn frame(&mut self) -> Option<(ID3D11Texture2D, u32, u32, AlphaMode)> {
        WgcCapture::frame(self).map(|(t, w, h)| (t, w, h, AlphaMode::Opaque))
    }
}

pub struct ImageSource {
    tex: Option<(ID3D11Texture2D, u32, u32)>,
    dev: Device,
    /// animated GIF: frames (RGBA) and their durations; MEMORY: frames are
    /// kept as compact CPU buffers and uploaded into one texture.
    anim: Vec<(Vec<u8>, std::time::Duration)>,
    cur: usize,
    next_at: Option<std::time::Instant>,
}

fn load_gif(path: &std::path::Path) -> Option<(u32, u32, Vec<(Vec<u8>, std::time::Duration)>)> {
    use image::AnimationDecoder;
    let f = std::io::BufReader::new(std::fs::File::open(path).ok()?);
    let dec = image::codecs::gif::GifDecoder::new(f).ok()?;
    let frames = dec.into_frames().collect_frames().ok()?;
    if frames.len() < 2 {
        return None;
    }
    let (w, h) = frames[0].buffer().dimensions();
    let out = frames
        .into_iter()
        .map(|fr| {
            let (n, d) = fr.delay().numer_denom_ms();
            // browsers/OBS treat very short delays as 100 ms
            let ms = if d == 0 { 100 } else { (n / d).max(20) };
            let ms = if ms <= 10 { 100 } else { ms };
            (
                fr.into_buffer().into_raw(),
                std::time::Duration::from_millis(ms as u64),
            )
        })
        .collect();
    Some((w, h, out))
}

impl ImageSource {
    pub fn new(dev: &Device, settings: &Map<String, Value>) -> Self {
        let path = settings.get("file").and_then(|v| v.as_str()).unwrap_or("");
        let p = std::path::Path::new(path);
        let is_gif = p.extension().is_some_and(|e| e.eq_ignore_ascii_case("gif"));
        let mut anim = Vec::new();
        let tex = if path.is_empty() {
            None
        } else if let Some((w, h, frames)) = is_gif.then(|| load_gif(p)).flatten() {
            let t = texture_from_rgba(dev, w, h, &frames[0].0);
            anim = frames;
            t
        } else {
            load_image_texture(dev, p)
        };
        if tex.is_none() && !path.is_empty() {
            log::warn!("image source: cannot load {path}");
        }
        Self {
            tex,
            dev: dev.clone(),
            anim,
            cur: 0,
            next_at: None,
        }
    }
}

impl VideoInput for ImageSource {
    fn frame(&mut self) -> Option<(ID3D11Texture2D, u32, u32, AlphaMode)> {
        if self.anim.len() > 1 {
            let now = std::time::Instant::now();
            let due = self.next_at.is_none_or(|t| now >= t);
            if due {
                if self.next_at.is_some() {
                    self.cur = (self.cur + 1) % self.anim.len();
                }
                self.next_at = Some(now + self.anim[self.cur].1);
                if let Some((t, w, _)) = &self.tex {
                    unsafe {
                        self.dev.context.UpdateSubresource(
                            t,
                            0,
                            None,
                            self.anim[self.cur].0.as_ptr() as _,
                            w * 4,
                            0,
                        )
                    };
                }
            }
        }
        self.tex
            .as_ref()
            .map(|(t, w, h)| (t.clone(), *w, *h, AlphaMode::Straight))
    }
}

/// text_gdiplus(_v2/_v3) settings, as stored by OBS.
#[derive(Clone, Debug)]
pub struct TextSettings {
    pub text: String,
    pub face: String,
    pub size: f32,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strikeout: bool,
    pub color: [f32; 4],
    pub bk_color: [f32; 4],
    pub outline: Option<(f32, [f32; 4])>,
    pub align: i32,  // 0 left, 1 center, 2 right
    pub valign: i32, // 0 top, 1 center, 2 bottom
    pub extents: Option<(u32, u32, bool)>,
    pub vertical: bool,
}

fn color_with_opacity(s: &Map<String, Value>, ck: &str, ok: &str, def: u32) -> [f32; 4] {
    let mut c = rgba_from_obs(s.get(ck).and_then(|v| v.as_i64()).unwrap_or(def as i64) as u32);
    let op = s.get(ok).and_then(|v| v.as_i64()).unwrap_or(100) as f32 / 100.0;
    if c[3] == 0.0 {
        c[3] = 1.0; // GDI+ text stores RGB only; alpha comes from the opacity key
    }
    c[3] *= op;
    c
}

impl TextSettings {
    pub fn from_obs(s: &Map<String, Value>) -> Self {
        let font = s
            .get("font")
            .and_then(|v| v.as_object())
            .cloned()
            .unwrap_or_default();
        let flags = font.get("flags").and_then(|v| v.as_i64()).unwrap_or(0);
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
        let num = |k: &str, d: i64| s.get(k).and_then(|v| v.as_i64()).unwrap_or(d);
        Self {
            text,
            face: font
                .get("face")
                .and_then(|v| v.as_str())
                .unwrap_or("Arial")
                .to_string(),
            size: font.get("size").and_then(|v| v.as_i64()).unwrap_or(36) as f32,
            bold: flags & 1 != 0,
            italic: flags & 2 != 0,
            underline: flags & 4 != 0,
            strikeout: flags & 8 != 0,
            color: color_with_opacity(s, "color", "opacity", 0xFFFFFFFF),
            bk_color: {
                let mut c = color_with_opacity(s, "bk_color", "bk_opacity", 0x0);
                if num("bk_opacity", 0) == 0 {
                    c[3] = 0.0;
                }
                c
            },
            outline: s
                .get("outline")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
                .then(|| {
                    (
                        num("outline_size", 2) as f32,
                        color_with_opacity(s, "outline_color", "outline_opacity", 0xFF000000),
                    )
                }),
            align: match s.get("align").and_then(|v| v.as_str()).unwrap_or("left") {
                "center" => 1,
                "right" => 2,
                _ => 0,
            },
            valign: match s.get("valign").and_then(|v| v.as_str()).unwrap_or("top") {
                "center" => 1,
                "bottom" => 2,
                _ => 0,
            },
            extents: s
                .get("extents")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
                .then(|| {
                    (
                        num("extents_cx", 100).max(1) as u32,
                        num("extents_cy", 100).max(1) as u32,
                        s.get("extents_wrap")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(true),
                    )
                }),
            vertical: s.get("vertical").and_then(|v| v.as_bool()).unwrap_or(false),
        }
    }
}

pub struct TextSource {
    tex: Option<(ID3D11Texture2D, u32, u32)>,
}

impl TextSource {
    pub fn new(dev: &Device, settings: &Map<String, Value>) -> Self {
        let ts = TextSettings::from_obs(settings);
        let tex = match render_text(dev, &ts) {
            Ok(t) => t,
            Err(e) => {
                log::warn!("text source: {e}");
                None
            }
        };
        Self { tex }
    }
}

impl VideoInput for TextSource {
    fn frame(&mut self) -> Option<(ID3D11Texture2D, u32, u32, AlphaMode)> {
        self.tex
            .as_ref()
            .map(|(t, w, h)| (t.clone(), *w, *h, AlphaMode::Premultiplied))
    }
}

fn d2d_color(c: [f32; 4]) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: c[0],
        g: c[1],
        b: c[2],
        a: c[3],
    }
}

/// unitsPerEm / (ascent + descent) of a system font: converts a GDI cell
/// height (what OBS' text source size means) to a DirectWrite em size.
unsafe fn gdi_cell_to_em(dw: &IDWriteFactory, face: &str, bold: bool, italic: bool) -> Option<f32> {
    let mut coll = None;
    dw.GetSystemFontCollection(&mut coll, false).ok()?;
    let coll = coll?;
    let (mut idx, mut exists) = (0u32, windows::Win32::Foundation::BOOL(0));
    coll.FindFamilyName(&HSTRING::from(face), &mut idx, &mut exists)
        .ok()?;
    if !exists.as_bool() {
        return None;
    }
    let fam = coll.GetFontFamily(idx).ok()?;
    let font = fam
        .GetFirstMatchingFont(
            if bold {
                DWRITE_FONT_WEIGHT_BOLD
            } else {
                DWRITE_FONT_WEIGHT_NORMAL
            },
            DWRITE_FONT_STRETCH_NORMAL,
            if italic {
                DWRITE_FONT_STYLE_ITALIC
            } else {
                DWRITE_FONT_STYLE_NORMAL
            },
        )
        .ok()?;
    let mut m = DWRITE_FONT_METRICS::default();
    font.GetMetrics(&mut m);
    let cell = m.ascent as f32 + m.descent as f32;
    (cell > 0.0).then(|| m.designUnitsPerEm as f32 / cell)
}

/// Lay out and draw the text into a new premultiplied BGRA texture.
pub fn render_text(dev: &Device, ts: &TextSettings) -> Result<Option<(ID3D11Texture2D, u32, u32)>> {
    let text = if ts.text.is_empty() {
        " ".to_string()
    } else {
        ts.text.replace("\r\n", "\n")
    };
    let wide: Vec<u16> = text.encode_utf16().collect();
    let dw: IDWriteFactory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)? };
    // OBS builds a GDI LOGFONT with lfHeight = size (cell height), so the em
    // size is smaller than `size` by unitsPerEm / (ascent + descent).
    let em_scale = unsafe { gdi_cell_to_em(&dw, &ts.face, ts.bold, ts.italic) }.unwrap_or(1.0);
    let format = unsafe {
        dw.CreateTextFormat(
            &HSTRING::from(ts.face.as_str()),
            None,
            if ts.bold {
                DWRITE_FONT_WEIGHT_BOLD
            } else {
                DWRITE_FONT_WEIGHT_NORMAL
            },
            if ts.italic {
                DWRITE_FONT_STYLE_ITALIC
            } else {
                DWRITE_FONT_STYLE_NORMAL
            },
            DWRITE_FONT_STRETCH_NORMAL,
            (ts.size * em_scale).max(1.0),
            &HSTRING::from("ja-jp"),
        )?
    };
    unsafe {
        let _ = format.SetTextAlignment(match ts.align {
            1 => DWRITE_TEXT_ALIGNMENT_CENTER,
            2 => DWRITE_TEXT_ALIGNMENT_TRAILING,
            _ => DWRITE_TEXT_ALIGNMENT_LEADING,
        });
        let _ = format.SetParagraphAlignment(match ts.valign {
            1 => DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            2 => DWRITE_PARAGRAPH_ALIGNMENT_FAR,
            _ => DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
        });
        if ts.vertical {
            let _ = format.SetReadingDirection(DWRITE_READING_DIRECTION_TOP_TO_BOTTOM);
            let _ = format.SetFlowDirection(DWRITE_FLOW_DIRECTION_RIGHT_TO_LEFT);
        }
        let wrap = ts.extents.map(|e| e.2).unwrap_or(false);
        let _ = format.SetWordWrapping(if wrap {
            DWRITE_WORD_WRAPPING_WRAP
        } else {
            DWRITE_WORD_WRAPPING_NO_WRAP
        });
    }
    let (max_w, max_h) = ts
        .extents
        .map(|(w, h, _)| (w as f32, h as f32))
        .unwrap_or((16384.0, 16384.0));
    let layout = unsafe { dw.CreateTextLayout(&wide, &format, max_w, max_h)? };
    let range = DWRITE_TEXT_RANGE {
        startPosition: 0,
        length: wide.len() as u32,
    };
    unsafe {
        if ts.underline {
            let _ = layout.SetUnderline(true, range);
        }
        if ts.strikeout {
            let _ = layout.SetStrikethrough(true, range);
        }
    }
    let mut m = DWRITE_TEXT_METRICS::default();
    unsafe { layout.GetMetrics(&mut m)? };
    let pad = ts.outline.map(|(s, _)| s.ceil()).unwrap_or(0.0);
    let (w, h) = match ts.extents {
        Some((w, h, _)) => (w, h),
        None => {
            unsafe {
                // auto-size: lay out in the measured box so alignment is relative to the text
                let _ = layout.SetMaxWidth(m.widthIncludingTrailingWhitespace.max(1.0));
                let _ = layout.SetMaxHeight(m.height.max(1.0));
            }
            (
                (m.widthIncludingTrailingWhitespace + pad * 2.0)
                    .ceil()
                    .max(1.0) as u32,
                (m.height + pad * 2.0).ceil().max(1.0) as u32,
            )
        }
    };
    let tex = dev.texture(
        w,
        h,
        DXGI_FORMAT_B8G8R8A8_UNORM,
        D3D11_BIND_FLAG(D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0),
    )?;
    let surface: IDXGISurface = tex.cast()?;
    let factory: ID2D1Factory =
        unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)? };
    let props = D2D1_RENDER_TARGET_PROPERTIES {
        r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        usage: D2D1_RENDER_TARGET_USAGE_NONE,
        minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
    };
    let rt = unsafe { factory.CreateDxgiSurfaceRenderTarget(&surface, &props)? };
    unsafe {
        rt.BeginDraw();
        rt.Clear(Some(&d2d_color(ts.bk_color)));
        let origin = |dx: f32, dy: f32| D2D_POINT_2F {
            x: pad + dx,
            y: pad + dy,
        };
        if let Some((size, col)) = ts.outline {
            let brush = rt.CreateSolidColorBrush(&d2d_color(col), None)?;
            // OBS draws an outline path; 16 offset copies give a close result
            let steps = 16;
            for k in 0..steps {
                let a = k as f32 / steps as f32 * std::f32::consts::TAU;
                rt.DrawTextLayout(
                    origin(a.cos() * size, a.sin() * size),
                    &layout,
                    &brush,
                    D2D1_DRAW_TEXT_OPTIONS_NONE,
                );
            }
        }
        let brush = rt.CreateSolidColorBrush(&d2d_color(ts.color), None)?;
        rt.DrawTextLayout(
            origin(0.0, 0.0),
            &layout,
            &brush,
            D2D1_DRAW_TEXT_OPTIONS_NONE,
        );
        rt.EndDraw(None, None)?;
    }
    let _ = PCWSTR::null();
    Ok(Some((tex, w, h)))
}
