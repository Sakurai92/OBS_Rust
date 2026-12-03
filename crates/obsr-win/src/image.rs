//! Image / slideshow sources: port of plugins/image-source (image-source.c,
//! obs-slideshow.c) using WIC for decoding instead of libobs' image-file.c
//! (ffmpeg/stb). Animated GIFs show their first frame.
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
        .unwrap_or(8000)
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
