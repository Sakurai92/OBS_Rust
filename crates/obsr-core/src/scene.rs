//! Scenes and scene items. Port of libobs/obs-scene.c (transform logic).
//!
//! obs-rs always works in absolute (pixel) coordinates internally, i.e. the
//! equivalent of libobs' `absolute_coordinates == true`. Relative values from
//! newer scene collections (`pos_rel` / `scale_rel` / `bounds_rel`) are
//! converted when loading (see `collection.rs`).

use crate::math::{Affine2, Vec2};
use serde::{Deserialize, Serialize};

/// OBS_ALIGN_* bit flags.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Align(pub u32);
impl Align {
    pub const CENTER: u32 = 0;
    pub const LEFT: u32 = 1 << 0;
    pub const RIGHT: u32 = 1 << 1;
    pub const TOP: u32 = 1 << 2;
    pub const BOTTOM: u32 = 1 << 3;
    pub const TOP_LEFT: Align = Align(Self::TOP | Self::LEFT);
}

/// enum obs_bounds_type (same numeric values as libobs, for JSON compatibility).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BoundsType {
    #[default]
    None = 0,
    Stretch = 1,
    ScaleInner = 2,
    ScaleOuter = 3,
    ScaleToWidth = 4,
    ScaleToHeight = 5,
    MaxOnly = 6,
}
impl BoundsType {
    pub fn from_i64(v: i64) -> Self {
        match v {
            1 => Self::Stretch,
            2 => Self::ScaleInner,
            3 => Self::ScaleOuter,
            4 => Self::ScaleToWidth,
            5 => Self::ScaleToHeight,
            6 => Self::MaxOnly,
            _ => Self::None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Crop {
    pub left: u32,
    pub top: u32,
    pub right: u32,
    pub bottom: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScaleFilter {
    #[default]
    Disable,
    Point,
    Bilinear,
    Bicubic,
    Lanczos,
    Area,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BlendType {
    #[default]
    Normal,
    Additive,
    Subtract,
    Screen,
    Multiply,
    Lighten,
    Darken,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SceneItem {
    pub id: i64,
    /// Name of the referenced source (sources are owned by the collection).
    pub source: String,
    pub visible: bool,
    pub locked: bool,
    pub pos: Vec2,
    pub scale: Vec2,
    /// Rotation in degrees.
    pub rot: f32,
    pub align: Align,
    pub bounds_type: BoundsType,
    pub bounds_align: Align,
    pub bounds: Vec2,
    pub crop_to_bounds: bool,
    pub crop: Crop,
    pub scale_filter: ScaleFilter,
    pub blend: BlendType,

    // ---- derived state (update_transform) ----
    pub bounds_crop: Crop,
    pub draw_transform: Affine2,
    pub box_transform: Affine2,
    pub output_scale: Vec2,
    pub box_scale: Vec2,
    pub last_width: u32,
    pub last_height: u32,
    /// keys this port does not model (private_settings, show/hide
    /// transitions, ...), written back unchanged
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl SceneItem {
    pub fn new(id: i64, source: impl Into<String>) -> Self {
        Self {
            id,
            source: source.into(),
            visible: true,
            locked: false,
            pos: Vec2::ZERO,
            scale: Vec2::ONE,
            rot: 0.0,
            align: Align::TOP_LEFT,
            bounds_type: BoundsType::None,
            bounds_align: Align(Align::CENTER),
            bounds: Vec2::ZERO,
            crop_to_bounds: false,
            crop: Crop::default(),
            scale_filter: ScaleFilter::Disable,
            blend: BlendType::Normal,
            bounds_crop: Crop::default(),
            draw_transform: Affine2::IDENTITY,
            box_transform: Affine2::IDENTITY,
            output_scale: Vec2::ONE,
            box_scale: Vec2::ZERO,
            last_width: 0,
            last_height: 0,
            extra: Default::default(),
        }
    }

    fn crop_to_bounds_active(&self) -> bool {
        self.crop_to_bounds
            && matches!(
                self.bounds_type,
                BoundsType::ScaleOuter | BoundsType::ScaleToHeight | BoundsType::ScaleToWidth
            )
    }

    /// calc_cx: width after crop (crop + bounds_crop).
    pub fn calc_cx(&self, width: u32) -> u32 {
        let c = self.crop.left + self.crop.right + self.bounds_crop.left + self.bounds_crop.right;
        if c > width {
            2
        } else {
            width - c
        }
    }
    pub fn calc_cy(&self, height: u32) -> u32 {
        let c = self.crop.top + self.crop.bottom + self.bounds_crop.top + self.bounds_crop.bottom;
        if c > height {
            2
        } else {
            height - c
        }
    }

    /// Size of the texture actually drawn (after all cropping).
    pub fn render_size(&self, src_w: u32, src_h: u32) -> (u32, u32) {
        (self.calc_cx(src_w), self.calc_cy(src_h))
    }

    /// Total crop applied when sampling the source texture.
    pub fn total_crop(&self) -> Crop {
        Crop {
            left: self.crop.left + self.bounds_crop.left,
            top: self.crop.top + self.bounds_crop.top,
            right: self.crop.right + self.bounds_crop.right,
            bottom: self.crop.bottom + self.bounds_crop.bottom,
        }
    }

    /// OBS_BLEND_METHOD_SRGB_OFF: blend without going through linear light.
    pub fn srgb_off(&self) -> bool {
        self.extra.get("blend_method").and_then(|v| v.as_str()) == Some("srgb_off")
    }
    pub fn set_srgb_off(&mut self, off: bool) {
        self.extra.insert("blend_method".into(), if off { "srgb_off" } else { "default" }.into());
    }

    /// Port of update_item_transform() (absolute-coordinate mode).
    pub fn update_transform(&mut self, src_width: u32, src_height: u32) {
        self.bounds_crop = Crop::default();
        let mut cx = self.calc_cx(src_width);
        let mut cy = self.calc_cy(src_height);
        self.last_width = src_width;
        self.last_height = src_height;
        let width = cx;
        let height = cy;

        let mut origin = Vec2::ZERO;
        let mut base_origin = Vec2::ZERO;
        let mut scale = self.scale;
        let position = self.pos;

        if self.bounds_type != BoundsType::None {
            self.calculate_bounds_data(&mut origin, &mut scale, &mut cx, &mut cy);
        } else {
            cx = (cx as f32 * scale.x) as i64 as u32;
            cy = (cy as f32 * scale.y) as i64 as u32;
        }

        add_alignment(&mut origin, self.align.0, cx as i32, cy as i32);

        self.draw_transform = Affine2::IDENTITY
            .scale(scale.x, scale.y)
            .translate(-origin.x, -origin.y)
            .rotate(self.rot.to_radians())
            .translate(position.x, position.y);
        self.output_scale = scale;

        if self.bounds_type != BoundsType::None {
            scale = self.bounds;
        } else {
            scale.x *= width as f32;
            scale.y *= height as f32;
        }
        self.box_scale = scale;
        add_alignment(
            &mut base_origin,
            self.align.0,
            scale.x as i32,
            scale.y as i32,
        );

        self.box_transform = Affine2::IDENTITY
            .scale(scale.x, scale.y)
            .translate(-base_origin.x, -base_origin.y)
            .rotate(self.rot.to_radians())
            .translate(position.x, position.y);
    }

    pub fn needs_update(&self, w: u32, h: u32) -> bool {
        self.last_width != w || self.last_height != h
    }

    /// Port of calculate_bounds_data().
    fn calculate_bounds_data(
        &mut self,
        origin: &mut Vec2,
        scale: &mut Vec2,
        cx: &mut u32,
        cy: &mut u32,
    ) {
        let bounds = self.bounds;
        let mut width = *cx as f32 * scale.x.abs();
        let mut height = *cy as f32 * scale.y.abs();
        let item_aspect = width / height;
        let bounds_aspect = bounds.x / bounds.y;
        let mut bt = self.bounds_type;

        if self.bounds_type == BoundsType::MaxOnly && (width > bounds.x || height > bounds.y) {
            bt = BoundsType::ScaleInner;
        }

        match bt {
            BoundsType::ScaleInner | BoundsType::ScaleOuter => {
                let mut use_width = bounds_aspect < item_aspect;
                if self.bounds_type == BoundsType::ScaleOuter {
                    use_width = !use_width;
                }
                let mul = if use_width {
                    bounds.x / width
                } else {
                    bounds.y / height
                };
                *scale = scale.mul_f(mul);
            }
            BoundsType::ScaleToWidth => *scale = scale.mul_f(bounds.x / width),
            BoundsType::ScaleToHeight => *scale = scale.mul_f(bounds.y / height),
            BoundsType::Stretch => {
                scale.x = (bounds.x / *cx as f32).copysign(scale.x);
                scale.y = (bounds.y / *cy as f32).copysign(scale.y);
            }
            _ => {}
        }

        width = *cx as f32 * scale.x;
        height = *cy as f32 * scale.y;
        let width_diff = bounds.x - width.abs();
        let height_diff = bounds.y - height.abs();
        *cx = bounds.x as u32;
        *cy = bounds.y as u32;

        add_alignment(
            origin,
            self.bounds_align.0,
            -width_diff as i32,
            -height_diff as i32,
        );

        if self.crop_to_bounds_active() && (width_diff < -0.1 || height_diff < -0.1) {
            let crop_width = width_diff < -0.1;
            let crop_flipped = if crop_width {
                width < 0.0
            } else {
                height < 0.0
            };
            let crop_diff = if crop_width { width_diff } else { height_diff };
            let crop_scale = if crop_width { scale.x } else { scale.y };
            let mut crop_origin = if crop_width { origin.x } else { origin.y };
            let mask = if crop_width {
                Align::LEFT | Align::RIGHT
            } else {
                Align::TOP | Align::BOTTOM
            };
            let crop_align = self.bounds_align.0 & mask;
            let overdraw = (crop_diff / crop_scale).abs();
            let overdraw_tl = if crop_align & (Align::TOP | Align::LEFT) != 0 {
                0.0
            } else if crop_align & (Align::BOTTOM | Align::RIGHT) != 0 {
                overdraw
            } else {
                overdraw / 2.0
            };
            let overdraw_br = overdraw - overdraw_tl;
            let (crop_br, crop_tl);
            if crop_flipped {
                if crop_align == Align::CENTER {
                    crop_origin *= 2.0;
                } else if crop_align & (Align::TOP | Align::LEFT) != 0 {
                    crop_origin -= crop_diff;
                }
                crop_br = overdraw_tl.round() as u32;
                crop_tl = overdraw_br.round() as u32;
            } else {
                crop_origin = 0.0;
                crop_br = overdraw_br.round() as u32;
                crop_tl = overdraw_tl.round() as u32;
            }
            if crop_width {
                self.bounds_crop.right = crop_br;
                self.bounds_crop.left = crop_tl;
                origin.x = crop_origin;
            } else {
                self.bounds_crop.bottom = crop_br;
                self.bounds_crop.top = crop_tl;
                origin.y = crop_origin;
            }
        }

        origin.x += if width < 0.0 { width } else { 0.0 };
        origin.y += if height < 0.0 { height } else { 0.0 };
    }

    /// Hit test in canvas coordinates against the item's box.
    pub fn contains(&self, p: Vec2) -> bool {
        match self.box_transform.inverse() {
            Some(inv) => {
                let q = inv.apply(p);
                (0.0..=1.0).contains(&q.x) && (0.0..=1.0).contains(&q.y)
            }
            None => false,
        }
    }
}

/// Port of add_alignment().
fn add_alignment(v: &mut Vec2, align: u32, cx: i32, cy: i32) {
    if align & Align::RIGHT != 0 {
        v.x += cx as f32;
    } else if align & Align::LEFT == 0 {
        v.x += (cx / 2) as f32;
    }
    if align & Align::BOTTOM != 0 {
        v.y += cy as f32;
    } else if align & Align::TOP == 0 {
        v.y += (cy / 2) as f32;
    }
}

#[derive(Clone, Debug, Default)]
pub struct Scene {
    pub name: String,
    /// Bottom-to-top draw order (same as libobs' linked list order).
    pub items: Vec<SceneItem>,
    pub next_id: i64,
}

impl Scene {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            items: Vec::new(),
            next_id: 1,
        }
    }
    pub fn add(&mut self, source: impl Into<String>) -> &mut SceneItem {
        let id = self.next_id;
        self.next_id += 1;
        self.items.push(SceneItem::new(id, source));
        self.items.last_mut().unwrap()
    }
    pub fn item_mut(&mut self, id: i64) -> Option<&mut SceneItem> {
        self.items.iter_mut().find(|i| i.id == id)
    }
    pub fn remove(&mut self, id: i64) {
        self.items.retain(|i| i.id != id);
    }
    /// Move item up (towards top of the draw order) by `delta`.
    pub fn reorder(&mut self, id: i64, delta: i32) {
        if let Some(idx) = self.items.iter().position(|i| i.id == id) {
            let new = (idx as i64 + delta as i64).clamp(0, self.items.len() as i64 - 1) as usize;
            let it = self.items.remove(idx);
            self.items.insert(new, it);
        }
    }
    /// Topmost visible item under `p`.
    pub fn hit_test(&self, p: Vec2) -> Option<i64> {
        self.items
            .iter()
            .rev()
            .find(|i| i.visible && i.contains(p))
            .map(|i| i.id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_item() {
        let mut it = SceneItem::new(1, "a");
        it.pos = Vec2::new(100.0, 50.0);
        it.scale = Vec2::new(0.5, 0.5);
        it.update_transform(1920, 1080);
        let br = it.draw_transform.apply(Vec2::new(1920.0, 1080.0));
        assert_eq!(br, Vec2::new(100.0 + 960.0, 50.0 + 540.0));
    }

    #[test]
    fn bounds_scale_inner_centered() {
        let mut it = SceneItem::new(1, "a");
        it.bounds_type = BoundsType::ScaleInner;
        it.bounds = Vec2::new(1920.0, 1080.0);
        it.bounds_align = Align(Align::CENTER);
        it.update_transform(1000, 1000); // square into 16:9 -> height-limited, centered
        let tl = it.draw_transform.apply(Vec2::ZERO);
        let br = it.draw_transform.apply(Vec2::new(1000.0, 1000.0));
        assert!((tl.x - 420.0).abs() < 0.01 && tl.y.abs() < 0.01, "{tl:?}");
        assert!(
            (br.x - 1500.0).abs() < 0.01 && (br.y - 1080.0).abs() < 0.01,
            "{br:?}"
        );
    }

    #[test]
    fn crop_to_bounds_outer() {
        let mut it = SceneItem::new(1, "a");
        it.bounds_type = BoundsType::ScaleOuter;
        it.crop_to_bounds = true;
        it.bounds = Vec2::new(1000.0, 1000.0);
        it.update_transform(2000, 1000);
        // scale 1.0, overdraw 1000px split evenly
        assert_eq!(
            it.bounds_crop,
            Crop {
                left: 500,
                right: 500,
                top: 0,
                bottom: 0
            }
        );
        assert_eq!(it.render_size(2000, 1000), (1000, 1000));
    }

    #[test]
    fn hit_test_rotated() {
        let mut s = Scene::new("s");
        let it = s.add("a");
        it.pos = Vec2::new(500.0, 500.0);
        it.align = Align(Align::CENTER);
        it.rot = 45.0;
        it.update_transform(100, 100);
        assert_eq!(s.hit_test(Vec2::new(500.0, 500.0)), Some(1));
        assert_eq!(s.hit_test(Vec2::new(549.0, 549.0)), None); // corner rotated away
    }
}
