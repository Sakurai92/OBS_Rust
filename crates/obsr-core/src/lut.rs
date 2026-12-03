//! .cube LUT files for the Apply LUT filter (clut_filter also takes .cube).
//! The LUT is resampled into the same 512x512 tiled layout as OBS' PNG LUTs
//! (64 levels, 8x8 tiles of 64x64, blue selects the tile) so one shader
//! path handles both.

/// Parse an Adobe/Resolve .cube 3D LUT: (size, rgb entries, red fastest).
pub fn parse_cube(text: &str) -> Option<(usize, Vec<[f32; 3]>)> {
    let mut size = 0usize;
    let (mut dmin, mut dmax) = ([0.0f32; 3], [1.0f32; 3]);
    let mut data = Vec::new();
    for line in text.lines() {
        let l = line.trim();
        if l.is_empty() || l.starts_with('#') {
            continue;
        }
        let mut it = l.split_whitespace();
        let first = it.next()?;
        match first {
            "LUT_3D_SIZE" => size = it.next()?.parse().ok()?,
            "DOMAIN_MIN" => {
                for v in dmin.iter_mut() {
                    *v = it.next()?.parse().ok()?;
                }
            }
            "DOMAIN_MAX" => {
                for v in dmax.iter_mut() {
                    *v = it.next()?.parse().ok()?;
                }
            }
            "TITLE" | "LUT_1D_SIZE" | "LUT_1D_INPUT_RANGE" | "LUT_3D_INPUT_RANGE" => {
                if first == "LUT_1D_SIZE" {
                    return None; // 1D LUTs are not supported here
                }
            }
            _ => {
                let r: f32 = first.parse().ok()?;
                let g: f32 = it.next()?.parse().ok()?;
                let b: f32 = it.next()?.parse().ok()?;
                let n = |v: f32, i: usize| {
                    ((v - dmin[i]) / (dmax[i] - dmin[i]).max(1e-6)).clamp(0.0, 1.0)
                };
                data.push([n(r, 0), n(g, 1), n(b, 2)]);
            }
        }
    }
    (size >= 2 && data.len() == size * size * size).then_some((size, data))
}

/// Trilinear lookup into a cube LUT.
fn sample(size: usize, d: &[[f32; 3]], r: f32, g: f32, b: f32) -> [f32; 3] {
    let m = (size - 1) as f32;
    let (fr, fg, fb) = (r * m, g * m, b * m);
    let (r0, g0, b0) = (
        fr.floor() as usize,
        fg.floor() as usize,
        fb.floor() as usize,
    );
    let (r1, g1, b1) = (
        (r0 + 1).min(size - 1),
        (g0 + 1).min(size - 1),
        (b0 + 1).min(size - 1),
    );
    let (tr, tg, tb) = (fr - r0 as f32, fg - g0 as f32, fb - b0 as f32);
    let at = |r: usize, g: usize, b: usize| d[r + g * size + b * size * size];
    let lerp = |a: [f32; 3], c: [f32; 3], t: f32| {
        [
            a[0] + (c[0] - a[0]) * t,
            a[1] + (c[1] - a[1]) * t,
            a[2] + (c[2] - a[2]) * t,
        ]
    };
    let c00 = lerp(at(r0, g0, b0), at(r1, g0, b0), tr);
    let c10 = lerp(at(r0, g1, b0), at(r1, g1, b0), tr);
    let c01 = lerp(at(r0, g0, b1), at(r1, g0, b1), tr);
    let c11 = lerp(at(r0, g1, b1), at(r1, g1, b1), tr);
    lerp(lerp(c00, c10, tg), lerp(c01, c11, tg), tb)
}

/// Resample to the 512x512 BGRA tile image.
pub fn cube_to_tiles(size: usize, d: &[[f32; 3]]) -> Vec<u8> {
    let mut out = vec![0u8; 512 * 512 * 4];
    for b in 0..64 {
        let (tx, ty) = ((b % 8) * 64, (b / 8) * 64);
        for g in 0..64 {
            for r in 0..64 {
                let c = sample(size, d, r as f32 / 63.0, g as f32 / 63.0, b as f32 / 63.0);
                let i = ((ty + g) * 512 + tx + r) * 4;
                out[i] = (c[2] * 255.0).round() as u8;
                out[i + 1] = (c[1] * 255.0).round() as u8;
                out[i + 2] = (c[0] * 255.0).round() as u8;
                out[i + 3] = 255;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_cube_maps_to_identity_tiles() {
        let mut s = String::from("TITLE \"id\"\nLUT_3D_SIZE 2\n");
        for b in 0..2 {
            for g in 0..2 {
                for r in 0..2 {
                    s += &format!("{r} {g} {b}\n");
                }
            }
        }
        let (n, d) = parse_cube(&s).unwrap();
        assert_eq!(n, 2);
        let t = cube_to_tiles(n, &d);
        // tile for blue=63 (bottom right), pixel r=63,g=0 -> (255,0,255)
        let i = ((7 * 64) * 512 + 7 * 64 + 63) * 4;
        assert_eq!(&t[i..i + 4], &[255, 0, 255, 255]);
        // mid gray stays mid gray
        let b = 32;
        let i = (((b / 8) * 64 + 32) * 512 + (b % 8) * 64 + 32) * 4;
        assert!((t[i] as i32 - 130).abs() <= 1 && t[i] == t[i + 1] && t[i + 1] == t[i + 2]);
        assert!(parse_cube("LUT_3D_SIZE 2\n0 0 0\n").is_none());
    }
}
