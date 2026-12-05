//! Image / slideshow sources: port of plugins/image-source (image-source.c,
//! obs-slideshow.c) using WIC for decoding instead of libobs' image-file.c
//! (ffmpeg/stb). Animated GIFs are composited on the CPU (with each
//! frame's offset and disposal) and kept as one texture per frame.
//!
//! MEMORY: decoded images are uploaded to the GPU and the CPU copy is freed
//! immediately; libobs keeps both while "unload when not showing" is off.

use crate::d3d::Device;
use std::path::{Path, PathBuf};
use windows::core::Result;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::*;

pub fn load(dev: &Device, path: &Path) -> Result<(ID3D11Texture2D, u32, u32)> {
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let wide: Vec<u16> = path
            .as_os_str()
            .to_string_lossy()
            .encode_utf16()
            .chain([0])
            .collect();
        let decoder = factory.CreateDecoderFromFilename(
            windows::core::PCWSTR(wide.as_ptr()),
            None,
            GENERIC_READ_ACCESS,
            WICDecodeMetadataCacheOnDemand,
        )?;
        let frame = decoder.GetFrame(0)?;
        let conv = factory.CreateFormatConverter()?;
        conv.Initialize(
            &frame,
            &GUID_WICPixelFormat32bppBGRA,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )?;
        let (mut w, mut h) = (0u32, 0u32);
        conv.GetSize(&mut w, &mut h)?;
        let stride = w * 4;
        let mut buf = vec![0u8; (stride * h) as usize];
        conv.CopyPixels(std::ptr::null(), stride, &mut buf)?;
        let tex = dev.texture(w, h, DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_BIND_SHADER_RESOURCE)?;
        dev.context
            .UpdateSubresource(&tex, 0, None, buf.as_ptr() as _, stride, 0);
        Ok((tex, w, h))
    }
}

/// Decode an encoded image (PNG/JPEG...) in memory to BGRA (CPU only, so
/// any thread can call it; the caller uploads on the graphics thread).
pub fn decode_bytes(bytes: &[u8]) -> Result<(Vec<u8>, u32, u32)> {
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let stream = factory.CreateStream()?;
        stream.InitializeFromMemory(bytes)?;
        let decoder = factory.CreateDecoderFromStream(
            &stream,
            std::ptr::null(),
            WICDecodeMetadataCacheOnDemand,
        )?;
        let frame = decoder.GetFrame(0)?;
        let conv = factory.CreateFormatConverter()?;
        conv.Initialize(
            &frame,
            &GUID_WICPixelFormat32bppBGRA,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )?;
        let (mut w, mut h) = (0u32, 0u32);
        conv.GetSize(&mut w, &mut h)?;
        let mut buf = vec![0u8; (w * h * 4) as usize];
        conv.CopyPixels(std::ptr::null(), w * 4, &mut buf)?;
        Ok((buf, w, h))
    }
}

/// One decoded animation frame: texture, size, delay in ms.
pub type AnimFrame = (ID3D11Texture2D, u32, u32, u32);

unsafe fn meta_u16(q: &IWICMetadataQueryReader, name: &str) -> Option<u32> {
    let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
    let mut pv = windows::core::PROPVARIANT::default();
    q.GetMetadataByName(windows::core::PCWSTR(wide.as_ptr()), &mut pv)
        .ok()?;
    u32::try_from(&pv).ok()
}

/// Decode an image; GIFs return every frame (port of image-source's
/// gs_image_file animation: frame offsets, disposal 2 = restore background,
/// 3 = restore previous; delays below 20 ms become 100 ms like browsers/OBS).
pub fn load_anim(dev: &Device, path: &Path) -> Result<Vec<AnimFrame>> {
    let is_gif = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("gif"))
        .unwrap_or(false);
    if !is_gif {
        return load(dev, path).map(|(t, w, h)| vec![(t, w, h, 0)]);
    }
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let wide: Vec<u16> = path
            .as_os_str()
            .to_string_lossy()
            .encode_utf16()
            .chain([0])
            .collect();
        let decoder = factory.CreateDecoderFromFilename(
            windows::core::PCWSTR(wide.as_ptr()),
            None,
            GENERIC_READ_ACCESS,
            WICDecodeMetadataCacheOnDemand,
        )?;
        let n = decoder.GetFrameCount()?;
        if n <= 1 {
            return load(dev, path).map(|(t, w, h)| vec![(t, w, h, 0)]);
        }
        let gq = decoder.GetMetadataQueryReader()?;
        let cw = meta_u16(&gq, "/logscrdesc/Width").unwrap_or(1).max(1);
        let ch = meta_u16(&gq, "/logscrdesc/Height").unwrap_or(1).max(1);
        let stride = (cw * 4) as usize;
        let mut canvas = vec![0u8; stride * ch as usize];
        let mut out = Vec::new();
        // MEMORY: cap very long GIFs (OBS also limits cached frames)
        let max_frames = (256 * 1024 * 1024 / (stride * ch as usize)).clamp(1, 1000) as u32;
        for i in 0..n.min(max_frames) {
            let frame = decoder.GetFrame(i)?;
            let q = frame.GetMetadataQueryReader()?;
            let left = meta_u16(&q, "/imgdesc/Left").unwrap_or(0);
            let top = meta_u16(&q, "/imgdesc/Top").unwrap_or(0);
            let delay = meta_u16(&q, "/grctlext/Delay").unwrap_or(10) * 10;
            let disposal = meta_u16(&q, "/grctlext/Disposal").unwrap_or(0);
            let conv = factory.CreateFormatConverter()?;
            conv.Initialize(
                &frame,
                &GUID_WICPixelFormat32bppBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )?;
            let (mut fw, mut fh) = (0u32, 0u32);
            conv.GetSize(&mut fw, &mut fh)?;
            let mut px = vec![0u8; (fw * fh * 4) as usize];
            conv.CopyPixels(std::ptr::null(), fw * 4, &mut px)?;
            let saved = if disposal == 3 {
                Some(canvas.clone())
            } else {
                None
            };
            for y in 0..fh {
                let cy = top + y;
                if cy >= ch {
                    break;
                }
                for x in 0..fw {
                    let cx = left + x;
                    if cx >= cw {
                        break;
                    }
                    let si = ((y * fw + x) * 4) as usize;
                    if px[si + 3] == 0 {
                        continue; // transparent pixel keeps what is below
                    }
                    let di = cy as usize * stride + cx as usize * 4;
                    canvas[di..di + 4].copy_from_slice(&px[si..si + 4]);
                }
            }
            let tex = dev.texture(
                cw,
                ch,
                DXGI_FORMAT_B8G8R8A8_UNORM,
                D3D11_BIND_SHADER_RESOURCE,
            )?;
            dev.context
                .UpdateSubresource(&tex, 0, None, canvas.as_ptr() as _, stride as u32, 0);
            out.push((tex, cw, ch, if delay < 20 { 100 } else { delay }));
            match disposal {
                2 => {
                    for y in top..(top + fh).min(ch) {
                        let a = y as usize * stride + left as usize * 4;
                        let b = y as usize * stride + ((left + fw).min(cw)) as usize * 4;
                        canvas[a..b].fill(0);
                    }
                }
                3 => canvas = saved.unwrap(),
                _ => {}
            }
        }
        Ok(out)
    }
}

/// Pick the frame to show `ms` after start (loops forever).
pub fn anim_frame(frames: &[AnimFrame], ms: u64) -> Option<(ID3D11Texture2D, u32, u32)> {
    let total: u64 = frames.iter().map(|f| f.3 as u64).sum();
    if frames.len() <= 1 || total == 0 {
        return frames.first().map(|f| (f.0.clone(), f.1, f.2));
    }
    let mut t = ms % total;
    for f in frames {
        if t < f.3 as u64 {
            return Some((f.0.clone(), f.1, f.2));
        }
        t -= f.3 as u64;
    }
    frames.last().map(|f| (f.0.clone(), f.1, f.2))
}

const GENERIC_READ_ACCESS: windows::Win32::Foundation::GENERIC_ACCESS_RIGHTS =
    windows::Win32::Foundation::GENERIC_READ;

const IMAGE_EXTS: &[&str] = &[
    "bmp", "tga", "png", "jpeg", "jpg", "gif", "psd", "webp", "jxr", "tif", "tiff",
];

fn is_image(p: &Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .map(|e| IMAGE_EXTS.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

/// Files of a slideshow ("files": [{"value": path-or-folder, "hidden": bool}]).
pub fn slideshow_files(settings: &serde_json::Map<String, serde_json::Value>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for v in settings
        .get("files")
        .and_then(|x| x.as_array())
        .into_iter()
        .flatten()
    {
        if v.get("hidden").and_then(|h| h.as_bool()).unwrap_or(false) {
            continue;
        }
        let Some(p) = v.get("value").and_then(|x| x.as_str()) else {
            continue;
        };
        let p = PathBuf::from(p);
        if p.is_dir() {
            if let Ok(rd) = std::fs::read_dir(&p) {
                let mut files: Vec<PathBuf> = rd
                    .flatten()
                    .map(|e| e.path())
                    .filter(|f| is_image(f))
                    .collect();
                files.sort();
                out.extend(files);
            }
        } else if is_image(&p) {
            out.push(p);
        }
    }
    out
}

/// Which file a source shows at time `now_ms` (image_source: "file";
/// slideshow: cycles every "slide_time" ms, "loop" default true).
/// Slideshow transition in progress (obs-slideshow.c): previous file,
/// progress 0..1 and kind (0 fade, 1 swipe, 2 slide). None = cut or idle.
pub fn slideshow_transition(
    settings: &serde_json::Map<String, serde_json::Value>,
    now_ms: u64,
) -> Option<(PathBuf, f32, u8)> {
    let files = slideshow_files(settings);
    if files.len() < 2 {
        return None;
    }
    let kind = match settings
        .get("transition")
        .and_then(|x| x.as_str())
        .unwrap_or("fade")
    {
        "cut" => return None,
        "swipe" => 1,
        "slide" => 2,
        _ => 0,
    };
    let slide = settings
        .get("slide_time")
        .and_then(|x| x.as_u64())
        .unwrap_or(2000)
        .max(50);
    let tr = settings
        .get("transition_speed")
        .and_then(|x| x.as_u64())
        .unwrap_or(700);
    if tr == 0 {
        return None;
    }
    let period = slide + tr;
    let idx = (now_ms / period) as usize;
    let t = now_ms % period;
    if idx == 0 || t >= tr {
        return None;
    }
    let looped = settings
        .get("loop")
        .and_then(|x| x.as_bool())
        .unwrap_or(true);
    if !looped && idx >= files.len() {
        return None;
    }
    let prev = files[(idx - 1) % files.len()].clone();
    Some((prev, t as f32 / tr as f32, kind))
}

pub fn current_file(
    id: &str,
    settings: &serde_json::Map<String, serde_json::Value>,
    now_ms: u64,
) -> Option<PathBuf> {
    if id == "image_source" {
        return settings
            .get("file")
            .and_then(|x| x.as_str())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
    }
    let files = slideshow_files(settings);
    if files.is_empty() {
        return None;
    }
    let slide = settings
        .get("slide_time")
        .and_then(|x| x.as_u64())
        .unwrap_or(2000)
        .max(50);
    let tr = settings
        .get("transition_speed")
        .and_then(|x| x.as_u64())
        .unwrap_or(700);
    let idx = (now_ms / (slide + tr)) as usize;
    let looped = settings
        .get("loop")
        .and_then(|x| x.as_bool())
        .unwrap_or(true);
    let i = if looped {
        idx % files.len()
    } else {
        idx.min(files.len() - 1)
    };
    Some(files[i].clone())
}
