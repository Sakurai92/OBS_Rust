//! Video color format / space / range (libobs video_format, video_colorspace,
//! video_range_type and the conversion constants of
//! libobs/media-io/video-matrices.c and data/format_conversion.effect).

use crate::video_io::VideoFormat;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorSpace {
    Rec601,
    Rec709,
    Srgb,
    /// Rec. 2100 PQ (HDR10)
    Pq,
    /// Rec. 2100 HLG
    Hlg,
}

impl ColorSpace {
    /// OBS basic.ini [Video] ColorSpace values.
    pub fn from_obs(s: &str) -> Self {
        match s {
            "601" => Self::Rec601,
            "sRGB" => Self::Srgb,
            "2100PQ" => Self::Pq,
            "2100HLG" => Self::Hlg,
            _ => Self::Rec709,
        }
    }
    pub fn is_hdr(self) -> bool {
        matches!(self, Self::Pq | Self::Hlg)
    }
    /// (Kr, Kb) luma coefficients.
    pub fn kr_kb(self) -> (f32, f32) {
        match self {
            Self::Rec601 => (0.299, 0.114),
            Self::Rec709 | Self::Srgb => (0.2126, 0.0722),
            Self::Pq | Self::Hlg => (0.2627, 0.0593),
        }
    }
    /// ffmpeg (color_primaries, color_trc, colorspace)
    pub fn ffmpeg_tags(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Rec601 => ("smpte170m", "smpte170m", "smpte170m"),
            Self::Rec709 => ("bt709", "bt709", "bt709"),
            Self::Srgb => ("bt709", "iec61966-2-1", "bt709"),
            Self::Pq => ("bt2020", "smpte2084", "bt2020nc"),
            Self::Hlg => ("bt2020", "arib-std-b67", "bt2020nc"),
        }
    }
}

/// OBS basic.ini [Video] ColorFormat values.
pub fn format_from_obs(s: &str) -> VideoFormat {
    match s {
        "I420" => VideoFormat::I420,
        "I444" => VideoFormat::I444,
        "P010" => VideoFormat::P010,
        "I010" => VideoFormat::I010,
        "P216" => VideoFormat::P216,
        "P416" => VideoFormat::P416,
        "RGB" | "BGRA" => VideoFormat::Bgra,
        _ => VideoFormat::Nv12,
    }
}

/// What a plane holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaneKind {
    Y,
    U,
    V,
    /// interleaved CbCr (NV12 / P010 / P216 / P416)
    Uv,
    /// packed BGRA
    Rgb,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Plane {
    pub kind: PlaneKind,
    pub width: u32,
    pub height: u32,
    /// 16-bit samples
    pub wide: bool,
}

impl VideoFormat {
    pub fn bits(self) -> u32 {
        match self {
            VideoFormat::P010 | VideoFormat::I010 => 10,
            VideoFormat::P216 | VideoFormat::P416 => 16,
            _ => 8,
        }
    }
    /// Samples stored MSB-aligned in 16-bit words (P010 etc.).
    pub fn msb_aligned(self) -> bool {
        matches!(self, VideoFormat::P010)
    }
    /// GPU planes in output order.
    pub fn gpu_planes(self, w: u32, h: u32) -> Vec<Plane> {
        let (w2, h2) = (w.div_ceil(2), h.div_ceil(2));
        let p = |kind, width, height, wide| Plane {
            kind,
            width,
            height,
            wide,
        };
        use PlaneKind::*;
        match self {
            VideoFormat::Nv12 => vec![p(Y, w, h, false), p(Uv, w2, h2, false)],
            VideoFormat::P010 => vec![p(Y, w, h, true), p(Uv, w2, h2, true)],
            VideoFormat::P216 => vec![p(Y, w, h, true), p(Uv, w2, h, true)],
            VideoFormat::P416 => vec![p(Y, w, h, true), p(Uv, w, h, true)],
            VideoFormat::I420 => vec![p(Y, w, h, false), p(U, w2, h2, false), p(V, w2, h2, false)],
            VideoFormat::I010 => vec![p(Y, w, h, true), p(U, w2, h2, true), p(V, w2, h2, true)],
            VideoFormat::I444 => vec![p(Y, w, h, false), p(U, w, h, false), p(V, w, h, false)],
            VideoFormat::Bgra => vec![p(Rgb, w, h, false)],
        }
    }
    /// ffmpeg rawvideo pix_fmt.
    pub fn ffmpeg_pix_fmt(self) -> &'static str {
        match self {
            VideoFormat::Nv12 => "nv12",
            VideoFormat::P010 => "p010le",
            VideoFormat::P216 => "p216le",
            VideoFormat::P416 => "p416le",
            VideoFormat::I420 => "yuv420p",
            VideoFormat::I010 => "yuv420p10le",
            VideoFormat::I444 => "yuv444p",
            VideoFormat::Bgra => "bgra",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VideoColor {
    pub format: VideoFormat,
    pub space: ColorSpace,
    pub full_range: bool,
    /// [Video] SdrWhiteLevel (nits)
    pub sdr_white: f32,
    /// [Video] HdrNominalPeakLevel (nits)
    pub hdr_peak: f32,
}

impl Default for VideoColor {
    fn default() -> Self {
        Self {
            format: VideoFormat::Nv12,
            space: ColorSpace::Rec709,
            full_range: false,
            sdr_white: 300.0,
            hdr_peak: 1000.0,
        }
    }
}

impl VideoColor {
    pub fn from_profile(p: &crate::profile::Profile) -> Self {
        Self {
            format: format_from_obs(&p.color_format),
            space: ColorSpace::from_obs(&p.color_space),
            full_range: p.color_range == "Full",
            sdr_white: p.sdr_white_level as f32,
            hdr_peak: p.hdr_nominal_peak as f32,
        }
    }
    /// The canvas is linear scRGB (1.0 = 80 nits) in half floats, as libobs
    /// does for Rec. 2100 output; otherwise 8-bit sRGB-encoded.
    pub fn hdr(&self) -> bool {
        self.space.is_hdr()
    }
    /// Rows (Y, Cb, Cr) mapping non-linear R'G'B' to the value stored in the
    /// UNORM texture of the output plane: dot(rgb, row.xyz) + row.w.
    /// Includes range scaling, bit depth and MSB/LSB alignment.
    pub fn yuv_rows(&self) -> [[f32; 4]; 3] {
        let (kr, kb) = self.space.kr_kb();
        let kg = 1.0 - kr - kb;
        let y = [kr, kg, kb];
        let cb = [-kr / (2.0 * (1.0 - kb)), -kg / (2.0 * (1.0 - kb)), 0.5];
        let cr = [0.5, -kg / (2.0 * (1.0 - kr)), -kb / (2.0 * (1.0 - kr))];
        let bits = self.format.bits();
        let shift = (1u32 << (bits - 8)) as f32;
        let max_code = ((1u64 << bits) - 1) as f32;
        // code values: partial = 16..235 / 16..240 (scaled), full = 0..max
        let (ys, yo, cs, co) = if self.full_range {
            (max_code, 0.0, max_code, (1u32 << (bits - 1)) as f32)
        } else {
            (219.0 * shift, 16.0 * shift, 224.0 * shift, 128.0 * shift)
        };
        // code -> stored UNORM value
        let store = match (bits, self.format.msb_aligned()) {
            (8, _) => 1.0 / 255.0,
            (_, true) => (1u32 << (16 - bits)) as f32 / 65535.0,
            _ => 1.0 / 65535.0,
        };
        let row = |c: [f32; 3], s: f32, o: f32| {
            [
                c[0] * s * store,
                c[1] * s * store,
                c[2] * s * store,
                o * store,
            ]
        };
        [row(y, ys, yo), row(cb, cs, co), row(cr, cs, co)]
    }
}

/// SMPTE ST 2084 inverse EOTF (nits -> signal).
pub fn pq_oetf(nits: f32) -> f32 {
    let (m1, m2) = (0.1593017578125f32, 78.84375f32);
    let (c1, c2, c3) = (0.8359375f32, 18.8515625f32, 18.6875f32);
    let y = (nits / 10000.0).clamp(0.0, 1.0).powf(m1);
    ((c1 + c2 * y) / (1.0 + c3 * y)).powf(m2)
}

/// ARIB STD-B67 OETF (scene linear 0..1 -> signal).
pub fn hlg_oetf(e: f32) -> f32 {
    let (a, b, c) = (0.17883277f32, 0.28466892f32, 0.55991073f32);
    if e <= 1.0 / 12.0 {
        (3.0 * e).max(0.0).sqrt()
    } else {
        a * (12.0 * e - b).ln() + c
    }
}

/// Convert a raw frame of any output format to 8-bit NV12 (for consumers
/// that only take NV12, like the virtual camera; libobs uses video_scaler).
/// High bit depth samples keep their top 8 bits; RGB uses BT.709 partial.
pub fn to_nv12(format: VideoFormat, w: u32, h: u32, planes: &[Vec<u8>]) -> Vec<Vec<u8>> {
    let (w, h) = (w as usize, h as usize);
    let (w2, h2) = (w.div_ceil(2), h.div_ceil(2));
    let mut y = vec![0u8; w * h];
    let mut uv = vec![0u8; w2 * 2 * h2];
    // sample readers: 8-bit or 16-bit little endian (top 8 bits)
    let rd16 = |p: &[u8], i: usize, msb: bool| -> u8 {
        let v = u16::from_le_bytes([p[i * 2], p[i * 2 + 1]]);
        if msb {
            (v >> 8) as u8
        } else {
            (v >> 2).min(255) as u8
        }
    };
    match format {
        VideoFormat::Nv12 => return planes.to_vec(),
        VideoFormat::Bgra => {
            let c = VideoColor::default().yuv_rows();
            let px = |x: usize, yy: usize| {
                let o = (yy * w + x) * 4;
                let p = &planes[0];
                [
                    p[o + 2] as f32 / 255.0,
                    p[o + 1] as f32 / 255.0,
                    p[o] as f32 / 255.0,
                ]
            };
            let f = |r: &[f32; 4], c: [f32; 3]| {
                ((r[0] * c[0] + r[1] * c[1] + r[2] * c[2] + r[3]) * 255.0)
                    .round()
                    .clamp(0.0, 255.0) as u8
            };
            for yy in 0..h {
                for x in 0..w {
                    y[yy * w + x] = f(&c[0], px(x, yy));
                }
            }
            for yy in 0..h2 {
                for x in 0..w2 {
                    let p = px((x * 2).min(w - 1), (yy * 2).min(h - 1));
                    uv[yy * w2 * 2 + x * 2] = f(&c[1], p);
                    uv[yy * w2 * 2 + x * 2 + 1] = f(&c[2], p);
                }
            }
        }
        _ => {
            let wide = format.bits() > 8;
            let msb = !matches!(format, VideoFormat::I010);
            let get = |p: &[u8], i: usize| if wide { rd16(p, i, msb) } else { p[i] };
            for i in 0..w * h {
                y[i] = get(&planes[0], i);
            }
            // chroma plane geometry (width, height) in samples
            let (cw, ch, interleaved) = match format {
                VideoFormat::I420 | VideoFormat::I010 => (w2, h2, false),
                VideoFormat::I444 => (w, h, false),
                VideoFormat::P010 => (w2, h2, true),
                VideoFormat::P216 => (w2, h, true),
                _ => (w, h, true), // P416
            };
            for yy in 0..h2 {
                for x in 0..w2 {
                    let sx = (x * cw / w2).min(cw - 1);
                    let sy = (yy * ch / h2).min(ch - 1);
                    let (u, v) = if interleaved {
                        let i = (sy * cw + sx) * 2;
                        (get(&planes[1], i), get(&planes[1], i + 1))
                    } else {
                        let i = sy * cw + sx;
                        (get(&planes[1], i), get(&planes[2], i))
                    };
                    uv[yy * w2 * 2 + x * 2] = u;
                    uv[yy * w2 * 2 + x * 2 + 1] = v;
                }
            }
        }
    }
    vec![y, uv]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nv12_709_partial_matches_classic_constants() {
        let c = VideoColor::default();
        let r = c.yuv_rows();
        // white -> Y 235, black -> 16
        let y = |rgb: [f32; 3]| {
            (r[0][0] * rgb[0] + r[0][1] * rgb[1] + r[0][2] * rgb[2] + r[0][3]) * 255.0
        };
        assert!((y([1.0, 1.0, 1.0]) - 235.0).abs() < 0.01);
        assert!((y([0.0; 3]) - 16.0).abs() < 0.01);
        // red Cr = 240
        let cr = (r[2][0] + r[2][3]) * 255.0;
        assert!((cr - 240.0).abs() < 0.01, "{cr}");
    }

    #[test]
    fn p010_is_msb_aligned_10bit() {
        let c = VideoColor {
            format: VideoFormat::P010,
            space: ColorSpace::Pq,
            ..Default::default()
        };
        let r = c.yuv_rows();
        // white Y = 940 (10-bit), stored << 6
        let v = (r[0][0] + r[0][1] + r[0][2] + r[0][3]) * 65535.0;
        assert!((v - 940.0 * 64.0).abs() < 1.0, "{v}");
        let i = VideoColor {
            format: VideoFormat::I010,
            ..c
        };
        let r = i.yuv_rows();
        assert!(((r[0][3]) * 65535.0 - 64.0).abs() < 0.01);
        assert!(c.hdr());
        assert_eq!(VideoFormat::P010.ffmpeg_pix_fmt(), "p010le");
    }

    #[test]
    fn converts_to_nv12() {
        // 4x2 P010: Y 940<<6, chroma 512<<6
        let y: Vec<u8> = std::iter::repeat((940u16 << 6).to_le_bytes())
            .take(8)
            .flatten()
            .collect();
        let uv: Vec<u8> = std::iter::repeat((512u16 << 6).to_le_bytes())
            .take(4)
            .flatten()
            .collect();
        let out = to_nv12(VideoFormat::P010, 4, 2, &[y, uv]);
        assert_eq!(out[0], vec![235; 8]);
        assert_eq!(out[1], vec![128; 4]);
        // BGRA white -> Y 235
        let out = to_nv12(VideoFormat::Bgra, 2, 2, &[vec![255; 16]]);
        assert_eq!(out[0], vec![235; 4]);
    }

    #[test]
    fn transfer_functions() {
        // PQ: 100 nits ~ 0.508, 1000 nits ~ 0.752, 10000 -> 1
        assert!((pq_oetf(100.0) - 0.508).abs() < 0.002);
        assert!((pq_oetf(1000.0) - 0.752).abs() < 0.002);
        assert!((pq_oetf(10000.0) - 1.0).abs() < 1e-4);
        assert!((hlg_oetf(1.0) - 1.0).abs() < 1e-3);
        assert!((hlg_oetf(1.0 / 12.0) - 0.5).abs() < 1e-4);
    }
}

/// Area-average resample of one plane with `ch` interleaved channels
/// (encoder-side scaling for multitrack video tracks).
fn scale_plane(src: &[u8], sw: usize, sh: usize, ch: usize, dw: usize, dh: usize) -> Vec<u8> {
    let mut out = vec![0u8; dw * dh * ch];
    if sw == 0 || sh == 0 || dw == 0 || dh == 0 {
        return out;
    }
    let span = |d: usize, dn: usize, sn: usize| {
        let a = d * sn / dn;
        let b = (((d + 1) * sn).div_ceil(dn)).clamp(a + 1, sn);
        (a, b)
    };
    for y in 0..dh {
        let (y0, y1) = span(y, dh, sh);
        for x in 0..dw {
            let (x0, x1) = span(x, dw, sw);
            let n = ((y1 - y0) * (x1 - x0)) as u32;
            for c in 0..ch {
                let mut acc = 0u32;
                for sy in y0..y1 {
                    let row = &src[sy * sw * ch..];
                    for sx in x0..x1 {
                        acc += row[sx * ch + c] as u32;
                    }
                }
                out[(y * dw + x) * ch + c] = ((acc + n / 2) / n) as u8;
            }
        }
    }
    out
}

/// Scale a tightly packed NV12 frame (Y plane then interleaved UV).
pub fn scale_nv12(src: &[u8], sw: u32, sh: u32, dw: u32, dh: u32) -> Vec<u8> {
    let (sw, sh, dw, dh) = (sw as usize, sh as usize, dw as usize, dh as usize);
    let ysz = sw * sh;
    let (y, uv) = src.split_at(ysz.min(src.len()));
    let mut out = scale_plane(y, sw, sh, 1, dw, dh);
    out.extend(scale_plane(uv, sw.div_ceil(2), sh.div_ceil(2), 2, dw.div_ceil(2), dh.div_ceil(2)));
    out
}

#[cfg(test)]
mod scale_tests {
    #[test]
    fn nv12_halves() {
        let (w, h) = (4u32, 4u32);
        let mut f = vec![0u8; 16];
        f[..8].fill(200);
        f.extend([10, 20, 30, 40, 50, 60, 70, 80]);
        let o = super::scale_nv12(&f, w, h, 2, 2);
        assert_eq!(o.len(), 4 + 2);
        assert_eq!(&o[..4], &[200, 200, 0, 0]);
        assert_eq!(&o[4..], &[40, 50]);
    }
}
