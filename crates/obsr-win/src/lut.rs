//! .cube 3D LUT → the 512x512 tiled PNG layout used by OBS' LUT filter.

/// Parse an Adobe/Resolve .cube file and resample it to a 64³ LUT laid
/// out as 8x8 tiles of 64x64 (x = red, y = green, tile index = blue).
pub fn cube_to_png_tiles(text: &str) -> Option<image::RgbaImage> {
    let mut size = 0usize;
    let mut data: Vec<[f32; 3]> = Vec::new();
    let (mut dmin, mut dmax) = ([0.0f32; 3], [1.0f32; 3]);
    for line in text.lines() {
        let l = line.trim();
        if l.is_empty() || l.starts_with('#') {
            continue;
        }
        let mut it = l.split_whitespace();
        match it.next()? {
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
            "TITLE" | "LUT_1D_SIZE" | "LUT_1D_INPUT_RANGE" | "LUT_3D_INPUT_RANGE" => {}
            first => {
                if let Ok(r) = first.parse::<f32>() {
                    let g: f32 = it.next()?.parse().ok()?;
                    let b: f32 = it.next()?.parse().ok()?;
                    data.push([r, g, b]);
                }
            }
        }
    }
    if size < 2 || data.len() < size * size * size {
        return None;
    }
    let n = size as f32 - 1.0;
    let at = |r: usize, g: usize, b: usize| data[r + g * size + b * size * size];
    let sample = |c: [f32; 3]| -> [f32; 3] {
        let p: Vec<f32> = (0..3)
            .map(|k| ((c[k] - dmin[k]) / (dmax[k] - dmin[k]).max(1e-6)).clamp(0.0, 1.0) * n)
            .collect();
        let i0: Vec<usize> = p.iter().map(|v| v.floor() as usize).collect();
        let i1: Vec<usize> = i0.iter().map(|v| (v + 1).min(size - 1)).collect();
        let f: Vec<f32> = p.iter().zip(&i0).map(|(v, i)| v - *i as f32).collect();
        let mut out = [0.0f32; 3];
        for (dr, wr) in [(i0[0], 1.0 - f[0]), (i1[0], f[0])] {
            for (dg, wg) in [(i0[1], 1.0 - f[1]), (i1[1], f[1])] {
                for (db, wb) in [(i0[2], 1.0 - f[2]), (i1[2], f[2])] {
                    let v = at(dr, dg, db);
                    let w = wr * wg * wb;
                    for k in 0..3 {
                        out[k] += v[k] * w;
                    }
                }
            }
        }
        out
    };
    let mut img = image::RgbaImage::new(512, 512);
    for b in 0..64u32 {
        let (tx, ty) = (b % 8, b / 8);
        for g in 0..64u32 {
            for r in 0..64u32 {
                let c = [r as f32 / 63.0, g as f32 / 63.0, b as f32 / 63.0];
                let c = [
                    dmin[0] + c[0] * (dmax[0] - dmin[0]),
                    dmin[1] + c[1] * (dmax[1] - dmin[1]),
                    dmin[2] + c[2] * (dmax[2] - dmin[2]),
                ];
                let o = sample(c);
                let px = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                img.put_pixel(
                    tx * 64 + r,
                    ty * 64 + g,
                    image::Rgba([px(o[0]), px(o[1]), px(o[2]), 255]),
                );
            }
        }
    }
    Some(img)
}

#[cfg(test)]
mod tests {
    #[test]
    fn identity_and_invert_cube() {
        // 2x2x2 identity
        let id = "LUT_3D_SIZE 2\n0 0 0\n1 0 0\n0 1 0\n1 1 0\n0 0 1\n1 0 1\n0 1 1\n1 1 1\n";
        let img = super::cube_to_png_tiles(id).unwrap();
        assert_eq!(img.get_pixel(63, 0).0, [255, 0, 0, 255]); // r=1,g=0,b=0
        assert_eq!(img.get_pixel(7 * 64, 7 * 64 + 63).0, [0, 255, 255, 255]); // b=63 tile, g=1
        let p = img.get_pixel(32, 32).0; // r=g≈0.5, b=0
        assert!((p[0] as i32 - 130).abs() < 3 && p[2] == 0, "{p:?}");
        // inverted
        let inv = "LUT_3D_SIZE 2\n1 1 1\n0 1 1\n1 0 1\n0 0 1\n1 1 0\n0 1 0\n1 0 0\n0 0 0\n";
        let img = super::cube_to_png_tiles(inv).unwrap();
        assert_eq!(img.get_pixel(0, 0).0, [255, 255, 255, 255]);
        assert!(super::cube_to_png_tiles("garbage").is_none());
    }
}
