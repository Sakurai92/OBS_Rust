//! Source screenshots for obs-websocket (GetSourceScreenshot /
//! SaveSourceScreenshot): scaling and encoding like
//! RequestHandler_Sources.cpp TakeSourceScreenshot (QImage + QImageWriter).

use base64::Engine as _;
use image::{imageops::FilterType, ImageFormat, RgbaImage};

/// Formats QImageWriter offers on a stock Windows Qt build (subset we can write).
pub const FORMATS: &[&str] = &["bmp", "jpeg", "jpg", "png", "tif", "tiff", "webp"];

fn format_of(name: &str) -> Option<ImageFormat> {
    Some(match name.to_ascii_lowercase().as_str() {
        "png" => ImageFormat::Png,
        "jpg" | "jpeg" => ImageFormat::Jpeg,
        "bmp" => ImageFormat::Bmp,
        "tif" | "tiff" => ImageFormat::Tiff,
        "webp" => ImageFormat::WebP,
        _ => return None,
    })
}

pub fn is_supported(name: &str) -> bool {
    format_of(name).is_some()
}

/// Bilinear resize of an RGBA image.
pub fn resize_rgba(rgba: &[u8], w: u32, h: u32, nw: u32, nh: u32) -> (u32, u32, Vec<u8>) {
    if (w, h) == (nw, nh) {
        return (w, h, rgba.to_vec());
    }
    let Some(img) = RgbaImage::from_raw(w, h, rgba.to_vec()) else {
        return (w, h, rgba.to_vec());
    };
    let out = image::imageops::resize(&img, nw.max(1), nh.max(1), FilterType::Triangle);
    (nw.max(1), nh.max(1), out.into_raw())
}

/// Target size: the source size, or imageWidth/imageHeight with the
/// other side following the aspect ratio when only one is given
/// (obs-websocket keeps aspect: Qt::KeepAspectRatio inside the box).
pub fn target_size(src: (u32, u32), w: Option<u32>, h: Option<u32>) -> (u32, u32) {
    let (sw, sh) = (src.0.max(1) as f64, src.1.max(1) as f64);
    match (w, h) {
        (Some(w), Some(h)) => {
            let s = (w as f64 / sw).min(h as f64 / sh);
            (
                ((sw * s).round() as u32).max(1),
                ((sh * s).round() as u32).max(1),
            )
        }
        (Some(w), None) => (w.max(1), ((sh * w as f64 / sw).round() as u32).max(1)),
        (None, Some(h)) => (((sw * h as f64 / sh).round() as u32).max(1), h.max(1)),
        (None, None) => src,
    }
}

/// Encode; `quality` is compressionQuality (-1 = default, 0..=100).
pub fn encode(rgba: &[u8], w: u32, h: u32, format: &str, quality: i64) -> Result<Vec<u8>, String> {
    let fmt = format_of(format).ok_or_else(|| format!("Unsupported image format: {format}"))?;
    let img = RgbaImage::from_raw(w, h, rgba.to_vec()).ok_or("bad image size")?;
    let mut out = std::io::Cursor::new(Vec::new());
    if fmt == ImageFormat::Jpeg {
        let q = if quality < 0 {
            75
        } else {
            quality.clamp(1, 100) as u8
        };
        let rgb = image::DynamicImage::ImageRgba8(img).to_rgb8();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, q)
            .encode_image(&rgb)
            .map_err(|e| e.to_string())?;
    } else {
        img.write_to(&mut out, fmt).map_err(|e| e.to_string())?;
    }
    Ok(out.into_inner())
}

/// data:image/<fmt>;base64,... as GetSourceScreenshot returns.
pub fn data_uri(bytes: &[u8], format: &str) -> String {
    format!(
        "data:image/{};base64,{}",
        format.to_ascii_lowercase(),
        base64::engine::general_purpose::STANDARD.encode(bytes)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_and_encode() {
        assert_eq!(target_size((1920, 1080), Some(960), None), (960, 540));
        assert_eq!(target_size((1920, 1080), Some(100), Some(100)), (100, 56));
        let px = vec![255u8; 4 * 4 * 4];
        let (w, h, r) = resize_rgba(&px, 4, 4, 2, 2);
        assert_eq!((w, h, r.len()), (2, 2, 16));
        for f in ["png", "jpg", "bmp", "webp", "tiff"] {
            let b = encode(&r, 2, 2, f, -1).unwrap();
            assert!(!b.is_empty(), "{f}");
        }
        assert!(data_uri(b"x", "png").starts_with("data:image/png;base64,"));
        assert!(encode(&r, 2, 2, "xyz", -1).is_err());
    }
}
