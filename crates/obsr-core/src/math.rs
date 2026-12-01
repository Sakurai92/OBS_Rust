//! 2D math used by the scene system (port of the subset of libobs/graphics
//! vec2/matrix4 that scene items use).
//!
//! libobs builds item transforms with `matrix4_*` calls on row vectors, where
//! each call post-multiplies (the operations apply in call order). Scene items
//! only ever use scale / translate / rotate-around-Z, so a 2D affine matrix is
//! enough and avoids carrying a full 4x4 per item.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Vec2 {
    pub x: f32,
    pub y: f32,
}

impl Vec2 {
    pub const ZERO: Vec2 = Vec2 { x: 0.0, y: 0.0 };
    pub const ONE: Vec2 = Vec2 { x: 1.0, y: 1.0 };
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
    pub fn mul_f(self, f: f32) -> Self {
        Self::new(self.x * f, self.y * f)
    }
}

/// Row-vector 2D affine transform: `p' = [x y 1] * M`.
///
/// ```text
/// | a  b  0 |
/// | c  d  0 |
/// | tx ty 1 |
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Affine2 {
    pub a: f32,
    pub b: f32,
    pub c: f32,
    pub d: f32,
    pub tx: f32,
    pub ty: f32,
}

impl Default for Affine2 {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Affine2 {
    pub const IDENTITY: Affine2 = Affine2 {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: 1.0,
        tx: 0.0,
        ty: 0.0,
    };

    /// `self * other` (apply self first, then other).
    pub fn then(self, o: Affine2) -> Affine2 {
        Affine2 {
            a: self.a * o.a + self.b * o.c,
            b: self.a * o.b + self.b * o.d,
            c: self.c * o.a + self.d * o.c,
            d: self.c * o.b + self.d * o.d,
            tx: self.tx * o.a + self.ty * o.c + o.tx,
            ty: self.tx * o.b + self.ty * o.d + o.ty,
        }
    }
    /// matrix4_scale3f
    pub fn scale(self, x: f32, y: f32) -> Affine2 {
        self.then(Affine2 {
            a: x,
            b: 0.0,
            c: 0.0,
            d: y,
            tx: 0.0,
            ty: 0.0,
        })
    }
    /// matrix4_translate3f
    pub fn translate(self, x: f32, y: f32) -> Affine2 {
        self.then(Affine2 {
            tx: x,
            ty: y,
            ..Affine2::IDENTITY
        })
    }
    /// matrix4_rotate_aa4f around +Z, angle in radians (same sign convention as libobs).
    pub fn rotate(self, rad: f32) -> Affine2 {
        let (s, c) = rad.sin_cos();
        self.then(Affine2 {
            a: c,
            b: s,
            c: -s,
            d: c,
            tx: 0.0,
            ty: 0.0,
        })
    }
    pub fn apply(&self, p: Vec2) -> Vec2 {
        Vec2::new(
            p.x * self.a + p.y * self.c + self.tx,
            p.x * self.b + p.y * self.d + self.ty,
        )
    }
    pub fn inverse(&self) -> Option<Affine2> {
        let det = self.a * self.d - self.b * self.c;
        if det.abs() < 1e-12 {
            return None;
        }
        let inv = 1.0 / det;
        let a = self.d * inv;
        let b = -self.b * inv;
        let c = -self.c * inv;
        let d = self.a * inv;
        Some(Affine2 {
            a,
            b,
            c,
            d,
            tx: -(self.tx * a + self.ty * c),
            ty: -(self.tx * b + self.ty * d),
        })
    }
    /// Column-major 4x4 for HLSL `mul(float4(pos,0,1), m)` with `row_major` disabled.
    /// Returned as row-major rows matching libobs' `struct matrix4 {x,y,z,t}`.
    pub fn to_mat4_rows(&self) -> [[f32; 4]; 4] {
        [
            [self.a, self.b, 0.0, 0.0],
            [self.c, self.d, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [self.tx, self.ty, 0.0, 1.0],
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn order_matches_libobs() {
        // scale 2, then translate 10 => (1,1) -> (12,12)
        let m = Affine2::IDENTITY.scale(2.0, 2.0).translate(10.0, 10.0);
        assert_eq!(m.apply(Vec2::new(1.0, 1.0)), Vec2::new(12.0, 12.0));
        let r = Affine2::IDENTITY.rotate(std::f32::consts::FRAC_PI_2);
        let p = r.apply(Vec2::new(1.0, 0.0));
        assert!((p.x).abs() < 1e-6 && (p.y - 1.0).abs() < 1e-6);
        let inv = m.inverse().unwrap();
        let q = inv.apply(Vec2::new(12.0, 12.0));
        assert!((q.x - 1.0).abs() < 1e-5);
    }
}
