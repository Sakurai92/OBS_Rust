//! Script-defined sources (obs_register_source from Lua / Python): their
//! video_render calls a subset of libobs' graphics API (gs_matrix_*,
//! gs_draw_sprite, obs_source_draw, the solid / default base effects,
//! gs_image_file). The calls are recorded as a draw list and rasterized here
//! on the CPU into a BGRA frame the engine uploads like any other source.

use serde_json::Value;
use std::collections::HashMap;

type Loader = fn(&str) -> Option<Image>;
static LOADER: parking_lot::Mutex<Option<Loader>> = parking_lot::Mutex::new(None);
/// Images loaded by scripts (gs_image_file_init), by id.
pub static IMAGES: parking_lot::Mutex<Option<HashMap<i64, Image>>> = parking_lot::Mutex::new(None);
static NEXT: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(1);

/// The platform image decoder (set by the frontend).
pub fn set_loader(l: Loader) {
    *LOADER.lock() = Some(l);
}

/// gs_image_file_init: decode and keep; returns (id, cx, cy).
pub fn load_image(path: &str) -> Option<(i64, u32, u32)> {
    let l = (*LOADER.lock())?;
    let img = l(path)?;
    let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let r = (id, img.w, img.h);
    IMAGES.lock().get_or_insert_with(HashMap::new).insert(id, img);
    Some(r)
}

pub fn free_image(id: i64) {
    if let Some(m) = IMAGES.lock().as_mut() {
        m.remove(&id);
    }
}

/// A decoded image (gs_image_file): RGBA8.
pub struct Image {
    pub w: u32,
    pub h: u32,
    pub rgba: Vec<u8>,
}

fn f(v: &Value) -> f32 {
    v.as_f64().unwrap_or(0.0) as f32
}

/// OBS colors for gs_effect_set_color are 0xAARRGGBB.
fn argb(v: u32) -> [f32; 4] {
    [
        (v >> 16 & 0xff) as f32 / 255.0,
        (v >> 8 & 0xff) as f32 / 255.0,
        (v & 0xff) as f32 / 255.0,
        (v >> 24 & 0xff) as f32 / 255.0,
    ]
}

/// Rasterize `ops` (from the Lua/Python recorder) into a w×h BGRA frame.
/// Each op: {m=[a,b,c,d,tx,ty], w, h, color, img (optional image id),
/// sx, sy, sw, sh (optional source sub-rectangle)}.
pub fn rasterize(w: u32, h: u32, ops: &[Value], images: &HashMap<i64, Image>) -> Vec<u8> {
    let mut px = vec![0u8; (w * h * 4) as usize];
    for op in ops {
        let m: Vec<f32> = op["m"]
            .as_array()
            .map(|a| a.iter().map(f).collect())
            .unwrap_or_else(|| vec![1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
        if m.len() < 6 {
            continue;
        }
        let img = op["img"].as_i64().and_then(|id| images.get(&id));
        let (qw, qh) = match (op["w"].as_f64(), op["h"].as_f64(), img) {
            (Some(a), Some(b), _) if a > 0.0 && b > 0.0 => (a as f32, b as f32),
            (_, _, Some(i)) => (i.w as f32, i.h as f32),
            _ => continue,
        };
        let col = argb(op["color"].as_u64().unwrap_or(0xffff_ffff) as u32);
        // map quad (0..qw, 0..qh) through m: x' = a*x + c*y + tx, y' = b*x + d*y + ty
        let (a, b, c, d, tx, ty) = (m[0], m[1], m[2], m[3], m[4], m[5]);
        let det = a * d - b * c;
        if det.abs() < 1e-6 {
            continue;
        }
        let corners = [(0.0, 0.0), (qw, 0.0), (0.0, qh), (qw, qh)].map(|(x, y)| (a * x + c * y + tx, b * x + d * y + ty));
        let minx = corners.iter().map(|p| p.0).fold(f32::MAX, f32::min).floor().max(0.0) as i64;
        let maxx = corners.iter().map(|p| p.0).fold(f32::MIN, f32::max).ceil().min(w as f32) as i64;
        let miny = corners.iter().map(|p| p.1).fold(f32::MAX, f32::min).floor().max(0.0) as i64;
        let maxy = corners.iter().map(|p| p.1).fold(f32::MIN, f32::max).ceil().min(h as f32) as i64;
        let (sx, sy) = (f(&op["sx"]), f(&op["sy"]));
        let sw = op["sw"].as_f64().map(|v| v as f32);
        let sh = op["sh"].as_f64().map(|v| v as f32);
        for y in miny..maxy {
            for x in minx..maxx {
                let (px_, py_) = (x as f32 + 0.5 - tx, y as f32 + 0.5 - ty);
                let u = (d * px_ - c * py_) / det;
                let v = (-b * px_ + a * py_) / det;
                if u < 0.0 || v < 0.0 || u >= qw || v >= qh {
                    continue;
                }
                let mut s = col;
                if let Some(i) = img {
                    let iw = sw.unwrap_or(i.w as f32);
                    let ih = sh.unwrap_or(i.h as f32);
                    let ix = ((sx + u / qw * iw) as i64).clamp(0, i.w as i64 - 1) as usize;
                    let iy = ((sy + v / qh * ih) as i64).clamp(0, i.h as i64 - 1) as usize;
                    let o = (iy * i.w as usize + ix) * 4;
                    for k in 0..4 {
                        s[k] *= i.rgba[o + k] as f32 / 255.0;
                    }
                }
                let o = ((y as u32 * w + x as u32) * 4) as usize;
                let al = s[3];
                // dst is BGRA, premultiplied-free "over"
                let dst = &mut px[o..o + 4];
                let da = dst[3] as f32 / 255.0;
                let oa = al + da * (1.0 - al);
                for (di, si) in [(0usize, 2usize), (1, 1), (2, 0)] {
                    let dc = dst[di] as f32 / 255.0;
                    let r = if oa > 0.0 { (s[si] * al + dc * da * (1.0 - al)) / oa } else { 0.0 };
                    dst[di] = (r * 255.0 + 0.5) as u8;
                }
                dst[3] = (oa * 255.0 + 0.5) as u8;
            }
        }
    }
    px
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn solid_and_translate() {
        let ops = vec![json!({"m":[1,0,0,1,2,1], "w":2, "h":2, "color": 0xffff0000u32})];
        let px = rasterize(4, 4, &ops, &HashMap::new());
        let at = |x: usize, y: usize| &px[(y * 4 + x) * 4..(y * 4 + x) * 4 + 4];
        assert_eq!(at(2, 1), &[0, 0, 255, 255]); // red in BGRA
        assert_eq!(at(0, 0), &[0, 0, 0, 0]);
        assert_eq!(at(3, 2), &[0, 0, 255, 255]);
    }
    #[test]
    fn image_scaled() {
        let mut imgs = HashMap::new();
        imgs.insert(1, Image { w: 1, h: 1, rgba: vec![0, 255, 0, 255] });
        let ops = vec![json!({"m":[2,0,0,2,0,0], "img":1})];
        let px = rasterize(2, 2, &ops, &imgs);
        assert_eq!(&px[12..16], &[0, 255, 0, 255]);
    }
}
