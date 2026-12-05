//! Pixel conversion from the queue's NV12 frame to the negotiated format,
//! with nearest-neighbour scaling when the client asked for another size
//! (the module's own "scale" path).

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fmt {
    Nv12,
    I420,
    Yuy2,
}

impl Fmt {
    pub const ALL: [Fmt; 3] = [Fmt::Nv12, Fmt::I420, Fmt::Yuy2];
    pub fn fourcc(self) -> u32 {
        u32::from_le_bytes(match self {
            Fmt::Nv12 => *b"NV12",
            Fmt::I420 => *b"I420",
            Fmt::Yuy2 => *b"YUY2",
        })
    }
    pub fn bits(self) -> u16 {
        match self {
            Fmt::Yuy2 => 16,
            _ => 12,
        }
    }
    pub fn size(self, w: u32, h: u32) -> usize {
        w as usize * h as usize * self.bits() as usize / 8
    }
    pub fn from_fourcc(f: u32) -> Option<Fmt> {
        Self::ALL.into_iter().find(|x| x.fourcc() == f)
    }
}

/// Black frame (Y 16, UV 128).
pub fn black(fmt: Fmt, w: u32, h: u32, dst: &mut [u8]) {
    let ys = w as usize * h as usize;
    match fmt {
        Fmt::Yuy2 => {
            for p in dst.chunks_exact_mut(4) {
                p.copy_from_slice(&[16, 128, 16, 128]);
            }
        }
        _ => {
            let n = ys.min(dst.len());
            dst[..n].fill(16);
            dst[n..].fill(128);
        }
    }
}

/// NV12 (sw×sh, tightly packed) → `fmt` at w×h.
pub fn convert(src: &[u8], sw: u32, sh: u32, fmt: Fmt, w: u32, h: u32, dst: &mut [u8]) {
    let (sw, sh, w, h) = (sw as usize, sh as usize, w as usize, h as usize);
    if sw == 0 || sh == 0 || src.len() < sw * sh * 3 / 2 || dst.len() < fmt.size(w as u32, h as u32)
    {
        return;
    }
    let sx = |x: usize| (x * sw / w).min(sw - 1);
    let sy = |y: usize| (y * sh / h).min(sh - 1);
    let suv = &src[sw * sh..];
    let uv = |x: usize, y: usize| {
        let (cx, cy) = (sx(x) / 2, sy(y) / 2);
        let i = cy * sw + cx * 2;
        (suv[i], suv[i + 1])
    };
    match fmt {
        Fmt::Nv12 | Fmt::I420 => {
            for y in 0..h {
                let r = sy(y) * sw;
                for x in 0..w {
                    dst[y * w + x] = src[r + sx(x)];
                }
            }
            let (cw, ch) = (w / 2, h / 2);
            let base = w * h;
            for y in 0..ch {
                for x in 0..cw {
                    let (u, v) = uv(x * 2, y * 2);
                    if fmt == Fmt::Nv12 {
                        dst[base + y * w + x * 2] = u;
                        dst[base + y * w + x * 2 + 1] = v;
                    } else {
                        dst[base + y * cw + x] = u;
                        dst[base + cw * ch + y * cw + x] = v;
                    }
                }
            }
        }
        Fmt::Yuy2 => {
            for y in 0..h {
                let r = sy(y) * sw;
                for x in (0..w).step_by(2) {
                    let (u, v) = uv(x, y);
                    let o = (y * w + x) * 2;
                    dst[o] = src[r + sx(x)];
                    dst[o + 1] = u;
                    dst[o + 2] = src[r + sx((x + 1).min(w - 1))];
                    dst[o + 3] = v;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_nv12() {
        // 4x2 NV12: Y = 0..8, UV = (100,200),(101,201)
        let mut src: Vec<u8> = (0..8).collect();
        src.extend([100, 200, 101, 201]);
        let mut out = vec![0; Fmt::I420.size(4, 2)];
        convert(&src, 4, 2, Fmt::I420, 4, 2, &mut out);
        assert_eq!(out, [0, 1, 2, 3, 4, 5, 6, 7, 100, 101, 200, 201]);
        let mut out = vec![0; Fmt::Yuy2.size(4, 2)];
        convert(&src, 4, 2, Fmt::Yuy2, 4, 2, &mut out);
        assert_eq!(&out[..8], &[0, 100, 1, 200, 2, 101, 3, 201]);
        let mut out = vec![0; Fmt::Nv12.size(2, 2)];
        convert(&src, 4, 2, Fmt::Nv12, 2, 2, &mut out);
        assert_eq!(out, [0, 2, 4, 6, 100, 200]);
        assert_eq!(Fmt::from_fourcc(Fmt::Yuy2.fourcc()), Some(Fmt::Yuy2));
    }
}
