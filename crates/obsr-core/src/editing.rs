//! Scene editing in the preview: port of OBSBasicPreview's hit tests, handles,
//! stretch / crop / rotate / move and snapping. Works on canvas pixels.

use crate::collection::SceneCollection;
use crate::math::{Affine2, Vec2};
use crate::scene::{Align, BoundsType, Crop, SceneItem};
use crate::source::SourceKind;

/// An item: name of the scene or group holding it, and its id there.
pub type Key = (String, i64);
/// Size of a source by name.
pub type SizeOf<'a> = &'a dyn Fn(&SceneCollection, &str) -> (u32, u32);
/// A snap guide from one point to another.
pub type Guide = (Vec2, Vec2);

pub const LEFT: u32 = 1;
pub const RIGHT: u32 = 2;
pub const TOP: u32 = 4;
pub const BOTTOM: u32 = 8;
pub const ROT: u32 = 16;

/// Handle radius in screen points (HANDLE_RADIUS).
pub const HANDLE_RADIUS: f32 = 4.0;

/// The eight stretch handles: position in the unit box, and flags.
pub const HANDLES: [(f32, f32, u32); 8] = [
    (0.0, 0.0, TOP | LEFT),
    (0.5, 0.0, TOP),
    (1.0, 0.0, TOP | RIGHT),
    (0.0, 0.5, LEFT),
    (1.0, 0.5, RIGHT),
    (0.0, 1.0, BOTTOM | LEFT),
    (0.5, 1.0, BOTTOM),
    (1.0, 1.0, BOTTOM | RIGHT),
];

const CORNERS: [Vec2; 4] = [Vec2::new(0.0, 0.0), Vec2::new(1.0, 0.0), Vec2::new(1.0, 1.0), Vec2::new(0.0, 1.0)];

fn rotate(p: Vec2, a: f32) -> Vec2 {
    let (s, c) = a.sin_cos();
    Vec2::new(p.x * c - p.y * s, p.x * s + p.y * c)
}

fn is_group(c: &SceneCollection, it: &SceneItem) -> bool {
    c.source(&it.source).is_some_and(|s| s.kind == SourceKind::Group)
}

/// What the preview needs to know about one item (children of groups come
/// right after their group).
#[derive(Clone, Debug)]
pub struct Node {
    pub key: Key,
    pub item: SceneItem,
    /// draw transform of the group the item is in
    pub parent: Option<Affine2>,
    pub parent_rot: f32,
    pub parent_locked: bool,
    pub group: bool,
    pub video: bool,
}

impl Node {
    /// Unit box -> canvas.
    pub fn world(&self) -> Affine2 {
        match self.parent {
            Some(p) => self.item.box_transform.then(p),
            None => self.item.box_transform,
        }
    }
    pub fn corners(&self) -> [Vec2; 4] {
        let w = self.world();
        CORNERS.map(|c| w.apply(c))
    }
    pub fn bounds(&self) -> (Vec2, Vec2) {
        minmax(&self.corners())
    }
    /// Top edge center and rotation handle, `scale` = screen points per pixel.
    pub fn rot_handle(&self, scale: f32) -> (Vec2, Vec2) {
        let t = self.item.box_transform;
        let none = self.item.bounds_type == BoundsType::None;
        let k = if self.item.scale.x < 0.0 && none { -1.0 } else { 1.0 };
        let radius = HANDLE_RADIUS * 1.5 / scale;
        let off = Vec2::new(0.0, HANDLE_RADIUS * radius * 1.5 - radius);
        let a = (t.b * k).atan2(t.a * k) + self.parent_rot.to_radians();
        let off = rotate(off, a);
        let edge = self.world().apply(Vec2::new(0.5, if self.item.scale.y < 0.0 && none { 1.0 } else { 0.0 }));
        (edge, Vec2::new(edge.x - off.x, edge.y - off.y))
    }
    fn hit(&self, p: Vec2) -> bool {
        self.world().inverse().is_some_and(|i| {
            let q = i.apply(p);
            (0.0..=1.0).contains(&q.x) && (0.0..=1.0).contains(&q.y)
        })
    }
}

fn minmax(p: &[Vec2]) -> (Vec2, Vec2) {
    let (mut a, mut b) = (p[0], p[0]);
    for v in p {
        a = Vec2::new(a.x.min(v.x), a.y.min(v.y));
        b = Vec2::new(b.x.max(v.x), b.y.max(v.y));
    }
    (a, b)
}

/// All items of a scene and its groups, bottom to top.
pub fn nodes(c: &SceneCollection, scene: &str) -> Vec<Node> {
    let mut out = Vec::new();
    let Some(sc) = c.scene(scene) else { return out };
    let video = |it: &SceneItem| c.source(&it.source).is_none_or(|s| s.has_video());
    for it in &sc.items {
        let group = is_group(c, it);
        out.push(Node {
            key: (scene.to_string(), it.id),
            item: it.clone(),
            parent: None,
            parent_rot: 0.0,
            parent_locked: false,
            group,
            video: video(it),
        });
        if group {
            for ch in c.scene(&it.source).map(|g| g.items.as_slice()).unwrap_or_default() {
                out.push(Node {
                    key: (it.source.clone(), ch.id),
                    item: ch.clone(),
                    parent: Some(it.draw_transform),
                    parent_rot: it.rot,
                    parent_locked: it.locked,
                    group: false,
                    video: video(ch),
                });
            }
        }
    }
    out
}

/// GetItemAtPos: the topmost item, or the one below the selected item when
/// `below` is set (a second click goes through).
pub fn item_at(nodes: &[Node], sel: &[Key], p: Vec2, mut below: bool) -> Option<Key> {
    let mut found = None;
    for n in nodes.iter().filter(|n| n.parent.is_none()) {
        if !n.video || n.item.locked || !n.item.visible || !n.hit(p) {
            continue;
        }
        if below && sel.contains(&n.key) {
            if found.is_some() {
                break;
            }
            below = false;
        }
        found = Some(n.key.clone());
    }
    found
}

/// SelectedAtPos: is a selected item under the point?
pub fn selected_at(nodes: &[Node], sel: &[Key], p: Vec2) -> bool {
    nodes.iter().any(|n| n.video && sel.contains(&n.key) && n.hit(p))
}

/// FindItemsInBox: items touched by the rubber band.
pub fn items_in_box(nodes: &[Node], a: Vec2, b: Vec2) -> Vec<Key> {
    let (lo, hi) = minmax(&[a, b]);
    let rect = [lo, Vec2::new(hi.x, lo.y), hi, Vec2::new(lo.x, hi.y)];
    let inside = |p: Vec2| p.x > lo.x && p.x < hi.x && p.y > lo.y && p.y < hi.y;
    let ccw = |a: Vec2, b: Vec2, c: Vec2| (c.y - a.y) * (b.x - a.x) > (b.y - a.y) * (c.x - a.x);
    let cross = |a: Vec2, b: Vec2, c: Vec2, d: Vec2| ccw(a, b, c) != ccw(a, b, d) && ccw(c, d, a) != ccw(c, d, b);
    nodes
        .iter()
        .filter(|n| n.parent.is_none() && n.video && !n.item.locked && n.item.visible)
        .filter(|n| {
            let q = n.corners();
            n.hit(b)
                || q.iter().any(|p| inside(*p))
                || (0..4).any(|i| (0..4).any(|j| cross(rect[i], rect[(i + 1) % 4], q[j], q[(j + 1) % 4])))
        })
        .map(|n| n.key.clone())
        .collect()
}

/// State of a drag on a handle (GetStretchHandleData).
#[derive(Clone, Debug)]
pub struct Grab {
    pub key: Key,
    pub handle: u32,
    pub locked: bool,
    /// canvas -> the item's scene, for items inside a group
    pub to_group: Option<Affine2>,
    size: Vec2,
    source: Vec2,
    to_screen: Affine2,
    to_item: Affine2,
    crop: Crop,
    angle: f32,
    center: Vec2,
    offset: Vec2,
}

/// The handle under a point; `scale` = screen points per canvas pixel.
pub fn grab(nodes: &[Node], sel: &[Key], p: Vec2, scale: f32, source_size: &dyn Fn(&SceneItem) -> (u32, u32)) -> Option<Grab> {
    let radius = HANDLE_RADIUS * 1.5 / scale;
    let dist = |a: Vec2| (a.x - p.x).hypot(a.y - p.y);
    let mut hit: Option<(&Node, u32)> = None;
    for n in nodes.iter().filter(|n| sel.contains(&n.key)) {
        let mut best = radius;
        let w = n.world();
        for (x, y, h) in HANDLES {
            let d = dist(w.apply(Vec2::new(x, y)));
            if d < best {
                best = d;
                hit = Some((n, h));
            }
        }
        if dist(n.rot_handle(scale).1) < best {
            hit = Some((n, ROT));
        }
    }
    let (n, handle) = hit?;
    let it = &n.item;
    let (w, h) = source_size(it);
    let source = Vec2::new(w as f32, h as f32);
    let size = if it.bounds_type != BoundsType::None {
        it.bounds
    } else {
        Vec2::new(
            (source.x - (it.crop.left + it.crop.right) as f32).max(0.0) * it.scale.x,
            (source.y - (it.crop.top + it.crop.bottom) as f32).max(0.0) * it.scale.y,
        )
    };
    let ul = it.box_transform.apply(Vec2::ZERO);
    let r = it.rot.to_radians();
    let center = it.box_transform.apply(Vec2::new(0.5, 0.5));
    Some(Grab {
        key: n.key.clone(),
        handle,
        locked: it.locked,
        to_group: n.parent.and_then(|p| p.inverse()),
        size,
        source,
        to_screen: Affine2::IDENTITY.rotate(r).translate(ul.x, ul.y),
        to_item: Affine2::IDENTITY.translate(-ul.x, -ul.y).rotate(-r),
        crop: it.crop,
        angle: it.rot,
        center,
        offset: rotate(Vec2::new(it.pos.x - center.x, it.pos.y - center.y), -r),
    })
}

/// Which snapping is on, and how near (in canvas pixels).
#[derive(Clone, Copy, Debug)]
pub struct Snap {
    pub on: bool,
    pub screen: bool,
    pub center: bool,
    pub sources: bool,
    pub dist: f32,
    pub canvas: Vec2,
}

fn edge(cur: f32, target: f32, dist: f32, off: &mut f32) -> bool {
    if (cur - target).abs() < dist {
        *off = target - cur;
        return true;
    }
    false
}

/// GetSnapOffset: snap a box to the canvas edges and center.
pub fn snap_screen(s: &Snap, tl: Vec2, br: Vec2, guides: &mut Vec<Guide>) -> Vec2 {
    let mut o = Vec2::ZERO;
    if !s.on {
        return o;
    }
    let sz = s.canvas;
    let v = |x: f32| (Vec2::new(x, 0.0), Vec2::new(x, sz.y));
    let h = |y: f32| (Vec2::new(0.0, y), Vec2::new(sz.x, y));
    if s.screen {
        if edge(tl.x, 0.0, s.dist, &mut o.x) {
            guides.push(v(0.0));
        }
        if edge(br.x, sz.x, s.dist, &mut o.x) {
            guides.push(v(sz.x));
        }
        if edge(tl.y, 0.0, s.dist, &mut o.y) {
            guides.push(h(0.0));
        }
        if edge(br.y, sz.y, s.dist, &mut o.y) {
            guides.push(h(sz.y));
        }
    }
    if s.center {
        let (cx, cy) = ((tl.x + br.x) / 2.0, (tl.y + br.y) / 2.0);
        if (sz.x - (br.x - tl.x)).abs() > s.dist && (sz.x / 2.0 - cx).abs() < s.dist {
            o.x = sz.x / 2.0 - cx;
            guides.push(v(sz.x / 2.0));
        }
        if (sz.y - (br.y - tl.y)).abs() > s.dist && (sz.y / 2.0 - cy).abs() < s.dist {
            o.y = sz.y / 2.0 - cy;
            guides.push(h(sz.y / 2.0));
        }
    }
    o
}

/// One axis of GetSourceSnapOffset: the edge to draw a guide at.
fn snap_axis(m: (f32, f32), i: (f32, f32), dist: f32, off: &mut f32) -> Option<f32> {
    let (mc, ic) = ((m.0 + m.1) / 2.0, (i.0 + i.1) / 2.0);
    let (mw, iw) = (m.1 - m.0, i.1 - i.0);
    let d = mc - ic;
    let mut ie = if d < 0.0 { i.0 } else { i.1 };
    let mut me = if d < 0.0 { m.0 } else { m.1 };
    if d.abs() > (mw + iw - dist * 2.0) / 2.0 {
        me = if d < 0.0 { m.1 } else { m.0 };
    } else if mw > iw {
        ie = if d > 0.0 { i.0 } else { i.1 };
        me = if d > 0.0 { m.0 } else { m.1 };
    }
    if edge(me, ie, dist, off) {
        Some(ie)
    } else if edge(mc, ic, dist, off) {
        Some(ic)
    } else {
        None
    }
}

/// SnapItemMovement: the offset to add when the selection moves by `by`.
pub fn snap_move(s: &Snap, nodes: &[Node], sel: &[Key], by: Vec2, guides: &mut Vec<Guide>) -> Vec2 {
    let pts: Vec<Vec2> = nodes.iter().filter(|n| sel.contains(&n.key)).flat_map(|n| n.corners()).collect();
    if pts.is_empty() || !s.on {
        return Vec2::ZERO;
    }
    let (a, b) = minmax(&pts);
    let (a, b) = (Vec2::new(a.x + by.x, a.y + by.y), Vec2::new(b.x + by.x, b.y + by.y));
    let mut o = snap_screen(s, a, b, guides);
    if s.sources {
        for n in nodes.iter().filter(|n| n.parent.is_none() && n.item.visible && !sel.contains(&n.key)) {
            let (ia, ib) = n.bounds();
            if let Some(x) = snap_axis((a.x, b.x), (ia.x, ib.x), s.dist, &mut o.x) {
                guides.push((Vec2::new(x, 0.0), Vec2::new(x, s.canvas.y)));
            }
            if let Some(y) = snap_axis((a.y, b.y), (ia.y, ib.y), s.dist, &mut o.y) {
                guides.push((Vec2::new(0.0, y), Vec2::new(s.canvas.x, y)));
            }
        }
    }
    o
}

/// Edit an item and refresh its transform at once.
fn edit(c: &mut SceneCollection, key: &Key, size_of: SizeOf, f: impl FnOnce(&mut SceneItem)) {
    let Some(src) = c.scene(&key.0).and_then(|s| s.items.iter().find(|i| i.id == key.1)).map(|i| i.source.clone()) else {
        return;
    };
    let (w, h) = size_of(c, &src);
    if let Some(it) = c.scene_mut(&key.0).and_then(|s| s.item_mut(key.1)) {
        f(it);
        it.update_transform(w, h);
        it.last_width = u32::MAX;
    }
}

/// move_items / nudge_callback: move the unlocked selected items by `by`
/// canvas pixels (items in groups in the group's own space).
pub fn move_items(c: &mut SceneCollection, scene: &str, sel: &[Key], by: Vec2, size_of: SizeOf) {
    for n in nodes(c, scene) {
        if n.item.locked || n.parent_locked || !sel.contains(&n.key) || sel.iter().any(|k| k.0 == scene && n.parent.is_some() && c.scene(scene).is_some_and(|s| s.items.iter().any(|i| i.id == k.1 && i.source == n.key.0))) {
            continue;
        }
        let d = match n.parent {
            Some(mut p) => {
                (p.tx, p.ty) = (0.0, 0.0);
                match p.inverse() {
                    Some(i) => i.apply(by),
                    None => continue,
                }
            }
            None => by,
        };
        edit(c, &n.key, size_of, |i| i.pos = Vec2::new(i.pos.x + d.x, i.pos.y + d.y));
    }
}

/// ClampAspect: keep the source's aspect ratio while stretching.
fn clamp_aspect(h: u32, tl: &mut Vec2, br: &mut Vec2, size: &mut Vec2, base: Vec2) {
    let ba = base.x / base.y;
    let same = (size.x >= 0.0 && size.y >= 0.0) || (size.x <= 0.0 && size.y <= 0.0);
    let k = if same { 1.0 } else { -1.0 };
    let (hx, hy) = (h & (LEFT | RIGHT) != 0, h & (TOP | BOTTOM) != 0);
    if hy && (!hx || size.x / size.y < ba) {
        size.x = size.y * ba * k;
    } else {
        size.y = size.x / ba * k;
    }
    *size = Vec2::new(size.x.round(), size.y.round());
    if h & LEFT != 0 {
        tl.x = br.x - size.x;
    } else if h & RIGHT != 0 {
        br.x = tl.x + size.x;
    }
    if h & TOP != 0 {
        tl.y = br.y - size.y;
    } else if h & BOTTOM != 0 {
        br.y = tl.y + size.y;
    }
}

impl Grab {
    /// StretchItem. `free` = Shift; `snap` is None while Ctrl is held.
    pub fn stretch(&self, c: &mut SceneCollection, p: Vec2, free: bool, snap: Option<&Snap>, guides: &mut Vec<Guide>, size_of: SizeOf) {
        let h = self.handle;
        let q = self.to_item.apply(p);
        let (mut tl, mut br) = (Vec2::ZERO, self.size);
        if h & LEFT != 0 {
            tl.x = q.x;
        } else if h & RIGHT != 0 {
            br.x = q.x;
        }
        if h & TOP != 0 {
            tl.y = q.y;
        } else if h & BOTTOM != 0 {
            br.y = q.y;
        }
        if let Some(s) = snap {
            let t = self.to_screen;
            let ntl = t.apply(tl);
            let (a, b) = minmax(&[ntl, t.apply(Vec2::new(br.x, tl.y)), t.apply(Vec2::new(tl.x, br.y)), t.apply(br)]);
            let o = snap_screen(s, a, b, guides);
            let o = self.to_item.apply(Vec2::new(o.x + ntl.x, o.y + ntl.y));
            let o = Vec2::new(o.x - tl.x, o.y - tl.y);
            if h & LEFT != 0 {
                tl.x += o.x;
            } else if h & RIGHT != 0 {
                br.x += o.x;
            }
            if h & TOP != 0 {
                tl.y += o.y;
            } else if h & BOTTOM != 0 {
                br.y += o.y;
            }
        }
        if self.source.x <= 0.0 || self.source.y <= 0.0 {
            return;
        }
        edit(c, &self.key, size_of, |it| {
            let mut size = Vec2::new(br.x - tl.x, br.y - tl.y);
            if it.bounds_type != BoundsType::None {
                if free {
                    clamp_aspect(h, &mut tl, &mut br, &mut size, self.source);
                }
                if tl.x > br.x {
                    std::mem::swap(&mut tl.x, &mut br.x);
                }
                if tl.y > br.y {
                    std::mem::swap(&mut tl.y, &mut br.y);
                }
                it.bounds = Vec2::new(size.x.abs(), size.y.abs());
            } else {
                let base = Vec2::new(
                    self.source.x - (it.crop.left + it.crop.right) as f32,
                    self.source.y - (it.crop.top + it.crop.bottom) as f32,
                );
                if !free {
                    clamp_aspect(h, &mut tl, &mut br, &mut size, base);
                }
                it.scale = Vec2::new(size.x / base.x, size.y / base.y);
            }
            let a = it.align.0;
            let at = |lo: u32, hi: u32, x: f32, y: f32| if a & lo != 0 { x } else if a & hi != 0 { y } else { (y - x) * 0.5 + x };
            let p = Vec2::new(at(Align::LEFT, Align::RIGHT, tl.x, br.x), at(Align::TOP, Align::BOTTOM, tl.y, br.y));
            let p = self.to_screen.apply(p);
            it.pos = Vec2::new(p.x.round(), p.y.round());
        });
    }

    /// CropItem (Alt + drag).
    pub fn crop(&self, c: &mut SceneCollection, p: Vec2, size_of: SizeOf) {
        let h = self.handle;
        let q = self.to_item.apply(p);
        edit(c, &self.key, size_of, |it| {
            let none = it.bounds_type == BoundsType::None;
            let k = if none { it.scale } else { Vec2::new(it.scale.x.abs(), it.scale.y.abs()) };
            // one axis: (near crop, far crop, new position on the axis)
            let axis = |q: f32, k: f32, size: f32, near: u32, far: u32, c0: u32, c1: u32, a: u32| -> (u32, u32, f32) {
                let (min, max): (fn(f32, f32) -> f32, fn(f32, f32) -> f32) =
                    if k < 0.0 && none { (f32::max, f32::min) } else { (f32::min, f32::max) };
                let mut q = max(min(q, size + c1 as f32 * k), -(c0 as f32) * k);
                let (mut n0, mut n1) = (c0 as i64, c1 as i64);
                if h & near != 0 {
                    q = min(q, size - 2.0 * k);
                    n0 += (q / k).round() as i64;
                } else if h & far != 0 {
                    q = max(q, 2.0 * k);
                    n1 += ((size - q) / k).round() as i64;
                }
                let pos = if a & (near | far) != 0 && a & (near | far) == h & (near | far) {
                    q
                } else if a & far != 0 {
                    size
                } else if a & near == 0 {
                    size * 0.5
                } else {
                    0.0
                };
                (n0.max(0) as u32, n1.max(0) as u32, pos)
            };
            let a = it.align.0;
            let ax = (if a & Align::LEFT != 0 { LEFT } else { 0 }) | (if a & Align::RIGHT != 0 { RIGHT } else { 0 });
            let ay = (if a & Align::TOP != 0 { TOP } else { 0 }) | (if a & Align::BOTTOM != 0 { BOTTOM } else { 0 });
            let (l, r, x) = axis(q.x, k.x, self.size.x, LEFT, RIGHT, self.crop.left, self.crop.right, ax);
            let (t, b, y) = axis(q.y, k.y, self.size.y, TOP, BOTTOM, self.crop.top, self.crop.bottom, ay);
            it.crop = Crop { left: l, top: t, right: r, bottom: b };
            if none {
                let p = self.to_screen.apply(Vec2::new(x, y));
                it.pos = Vec2::new(p.x.round(), p.y.round());
            }
        });
    }

    /// RotateItem. Shift = 15 degree steps, Ctrl = no snapping.
    pub fn rotate(&self, c: &mut SceneCollection, p: Vec2, shift: bool, ctrl: bool, size_of: SizeOf) {
        let mut a = (p.y - self.center.y).atan2(p.x - self.center.x).to_degrees() + 90.0;
        if shift {
            for i in 0..=24 {
                let r = i as f32 * 15.0 - 90.0;
                if (a - r).abs() < 7.5 {
                    a = r;
                }
            }
        } else if !ctrl {
            for r in std::iter::once(self.angle).chain((-2..=7).map(|i| i as f32 * 45.0)) {
                if (a - r).abs() < 5.0 {
                    a = r;
                }
            }
        }
        let o = rotate(self.offset, a.to_radians());
        edit(c, &self.key, size_of, |it| {
            it.rot = a;
            it.pos = Vec2::new(o.x + self.center.x, o.y + self.center.y);
        });
    }
}

/// UpdateCursor: 0 = \ , 1 = / , 2 = horizontal, 3 = vertical.
pub fn cursor(it: &SceneItem, handle: u32) -> u8 {
    let mut f = handle;
    let rot = if it.rot < 0.0 { it.rot + 360.0 } else { it.rot };
    let oct = (rot / 45.0).round() as i32;
    let corner = f & (f.wrapping_sub(1)) != 0;
    if it.scale.x < 0.0 && corner {
        f ^= LEFT | RIGHT;
    }
    if it.scale.y < 0.0 && corner {
        f ^= TOP | BOTTOM;
    }
    // direction of the handle in eighths of a turn, up = 0, clockwise
    let dir = [(TOP, 0), (TOP | RIGHT, 1), (RIGHT, 2), (BOTTOM | RIGHT, 3), (BOTTOM, 4), (BOTTOM | LEFT, 5), (LEFT, 6), (TOP | LEFT, 7)];
    let d = dir.iter().find(|x| x.0 == f & 15).map_or(0, |x| x.1);
    match (d + oct).rem_euclid(4) {
        0 => 3,
        1 => 1,
        2 => 2,
        _ => 0,
    }
}

/// DrawSpacingHelpers: lines from the item to the canvas edges with their
/// length in pixels (start, end, px, horizontal).
pub fn spacing(n: &Node, canvas: Vec2) -> Vec<(Vec2, Vec2, i32, bool)> {
    let w = n.world();
    let none = n.item.bounds_type == BoundsType::None;
    // left, top, right, bottom of the unit box
    let mut s = [Vec2::new(0.0, 0.5), Vec2::new(0.5, 0.0), Vec2::new(1.0, 0.5), Vec2::new(0.5, 1.0)];
    if n.item.scale.x < 0.0 && none {
        s.swap(0, 2);
    }
    if n.item.scale.y < 0.0 && none {
        s.swap(1, 3);
    }
    let rot = n.item.rot + n.parent_rot;
    let turns = if rot >= 45.0 {
        ((rot.min(360.0) - 45.0) / 90.0).floor() as usize + 1
    } else if rot <= -45.0 {
        4 - (((-rot).min(360.0) - 45.0) / 90.0).floor() as usize % 4 - 1
    } else {
        0
    };
    // turning clockwise the old left side comes to the top
    s.rotate_right(turns % 4);
    let [l, t, r, b] = s.map(|p| w.apply(p));
    let mut out = Vec::new();
    let mut add = |a: Vec2, b: Vec2, h: bool| {
        let px = if h { b.x - a.x } else { b.y - a.y };
        if px > 0.0 {
            out.push((a, b, px as i32, h));
        }
    };
    add(Vec2::new(t.x, 0.0), t, false);
    add(b, Vec2::new(b.x, canvas.y), false);
    add(Vec2::new(0.0, l.y), l, true);
    add(r, Vec2::new(canvas.x, r.y), true);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::Source;

    fn size(_: &SceneCollection, _: &str) -> (u32, u32) {
        (200, 100)
    }
    fn setup() -> (SceneCollection, String, Vec<Key>) {
        let mut c = SceneCollection::new_default("t");
        let sc = c.current_scene.clone();
        let mut keys = Vec::new();
        for (n, x) in [("a", 0.0), ("b", 400.0)] {
            c.sources.push(Source::new("color_source_v3", n));
            let it = c.scene_mut(&sc).unwrap().add(n);
            it.pos = Vec2::new(x, 100.0);
            it.update_transform(200, 100);
            keys.push((sc.clone(), it.id));
        }
        (c, sc, keys)
    }
    fn item(c: &SceneCollection, k: &Key) -> SceneItem {
        c.scene(&k.0).unwrap().items.iter().find(|i| i.id == k.1).unwrap().clone()
    }
    const V: fn(f32, f32) -> Vec2 = Vec2::new;

    #[test]
    fn clicking_and_boxing() {
        let (c, sc, k) = setup();
        let n = nodes(&c, &sc);
        assert_eq!(item_at(&n, &[], V(410.0, 150.0), true), Some(k[1].clone()));
        assert_eq!(item_at(&n, &[], V(300.0, 150.0), true), None);
        assert!(selected_at(&n, &k[..1], V(10.0, 110.0)));
        assert!(!selected_at(&n, &k[..1], V(410.0, 110.0)));
        assert_eq!(items_in_box(&n, V(150.0, 90.0), V(450.0, 120.0)).len(), 2);
        // a thin box through the middle crosses only the edges
        assert_eq!(items_in_box(&n, V(-5.0, 140.0), V(250.0, 145.0)), vec![k[0].clone()]);
    }

    #[test]
    fn second_click_selects_below() {
        let (mut c, sc, k) = setup();
        edit(&mut c, &k[1], &size, |i| i.pos.x = 10.0);
        let n = nodes(&c, &sc);
        let p = V(50.0, 150.0);
        assert_eq!(item_at(&n, &[], p, true), Some(k[1].clone()));
        assert_eq!(item_at(&n, &k[1..], p, true), Some(k[0].clone()));
        assert_eq!(item_at(&n, &k[..1], p, true), Some(k[1].clone()));
    }

    #[test]
    fn stretching_by_corner_side_and_flip() {
        let (mut c, sc, k) = setup();
        let g = grab(&nodes(&c, &sc), &k[1..], V(601.0, 201.0), 1.0, &|_| (200, 100)).unwrap();
        assert_eq!(g.handle, BOTTOM | RIGHT);
        g.stretch(&mut c, V(800.0, 220.0), false, None, &mut vec![], &size);
        let i = item(&c, &k[1]);
        assert_eq!((i.scale, i.pos), (V(2.0, 2.0), V(400.0, 100.0)));
        g.stretch(&mut c, V(800.0, 150.0), true, None, &mut vec![], &size);
        assert_eq!(item(&c, &k[1]).scale, V(2.0, 0.5));
        // over the opposite edge: mirrored, as in OBS
        g.stretch(&mut c, V(200.0, 150.0), true, None, &mut vec![], &size);
        assert_eq!(item(&c, &k[1]).scale, V(-1.0, 0.5));
    }

    #[test]
    fn side_handle_keeps_aspect_and_snaps() {
        let (mut c, sc, k) = setup();
        let g = grab(&nodes(&c, &sc), &k[1..], V(600.0, 150.0), 1.0, &|_| (200, 100)).unwrap();
        assert_eq!(g.handle, RIGHT);
        let s = Snap { on: true, screen: true, center: false, sources: false, dist: 10.0, canvas: V(1920.0, 1080.0) };
        let mut gd = vec![];
        g.stretch(&mut c, V(1914.0, 150.0), false, Some(&s), &mut gd, &size);
        assert_eq!(item(&c, &k[1]).scale, V(7.6, 7.6));
        assert_eq!(gd.len(), 1);
    }

    #[test]
    fn cropping_moves_the_near_edge() {
        let (mut c, sc, k) = setup();
        let g = grab(&nodes(&c, &sc), &k[1..], V(400.0, 150.0), 1.0, &|_| (200, 100)).unwrap();
        g.crop(&mut c, V(450.0, 150.0), &size);
        let i = item(&c, &k[1]);
        assert_eq!((i.crop.left, i.crop.right, i.pos), (50, 0, V(450.0, 100.0)));
        g.crop(&mut c, V(300.0, 150.0), &size);
        assert_eq!(item(&c, &k[1]).crop.left, 0);
        g.crop(&mut c, V(900.0, 150.0), &size);
        assert_eq!(item(&c, &k[1]).crop.left, 198);
    }

    #[test]
    fn rotation_snaps_and_keeps_the_center() {
        let (mut c, sc, k) = setup();
        let n = nodes(&c, &sc);
        let h = n[1].rot_handle(1.0).1;
        assert_eq!(h, V(500.0, 70.0));
        let g = grab(&n, &k[1..], h, 1.0, &|_| (200, 100)).unwrap();
        assert_eq!(g.handle, ROT);
        g.rotate(&mut c, V(600.0, 152.0), false, false, &size);
        let i = item(&c, &k[1]);
        assert_eq!(i.rot, 90.0);
        let m = i.box_transform.apply(V(0.5, 0.5));
        assert!((m.x - 500.0).abs() < 0.01 && (m.y - 150.0).abs() < 0.01);
        assert_eq!(cursor(&i, RIGHT), 3);
        assert_eq!(cursor(&i, TOP | LEFT), 1);
    }

    #[test]
    fn moving_snaps_to_sources_and_canvas() {
        let (mut c, sc, k) = setup();
        let s = Snap { on: true, screen: true, center: true, sources: true, dist: 10.0, canvas: V(1920.0, 1080.0) };
        let mut gd = vec![];
        let n = nodes(&c, &sc);
        // a's right edge next to b's left edge
        let o = snap_move(&s, &n, &k[..1], V(195.0, 30.0), &mut gd);
        assert_eq!(o.x, 5.0);
        move_items(&mut c, &sc, &k, V(5.0, 6.0), &size);
        assert_eq!(item(&c, &k[0]).pos, V(5.0, 106.0));
        assert_eq!(item(&c, &k[1]).pos, V(405.0, 106.0));
    }

    #[test]
    fn items_in_groups_move_in_group_space() {
        let (mut c, sc, k) = setup();
        let gid = c.group_items(&sc, &[k[1].1], "g").unwrap();
        for (n, v) in [("cx", 600), ("cy", 200)] {
            c.source_mut("g").unwrap().settings.insert(n.into(), v.into());
        }
        let g = c.scene_mut(&sc).unwrap().item_mut(gid).unwrap();
        g.scale = V(2.0, 2.0);
        g.update_transform(600, 200);
        let ch: Key = ("g".into(), c.scene("g").unwrap().items[0].id);
        move_items(&mut c, &sc, &[ch.clone()], V(20.0, 0.0), &size);
        assert_eq!(item(&c, &ch).pos, V(410.0, 100.0));
        // the group moves as a whole, its selected child not a second time
        move_items(&mut c, &sc, &[ch.clone(), (sc.clone(), gid)], V(20.0, 0.0), &size);
        assert_eq!(item(&c, &ch).pos, V(410.0, 100.0));
        assert_eq!(item(&c, &(sc, gid)).pos, V(20.0, 0.0));
    }

    #[test]
    fn spacing_lines() {
        let (mut c, sc, k) = setup();
        let s = spacing(&nodes(&c, &sc)[1], V(1920.0, 1080.0));
        assert_eq!(s.iter().map(|x| x.2).collect::<Vec<_>>(), vec![100, 880, 400, 1320]);
        edit(&mut c, &k[1], &size, |i| i.rot = 90.0);
        // rotated about its top left corner: x 300..400, y 100..300
        let s = spacing(&nodes(&c, &sc)[1], V(1920.0, 1080.0));
        assert_eq!(s.iter().map(|x| x.2).collect::<Vec<_>>(), vec![100, 780, 300, 1520]);
        edit(&mut c, &k[1], &size, |i| i.rot = -90.0);
        let s = spacing(&nodes(&c, &sc)[1], V(1920.0, 2080.0));
        // above the canvas: no line at the top
        assert_eq!(s.iter().map(|x| x.2).collect::<Vec<_>>(), vec![1980, 400, 1420]);
    }
}
