// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! A 4x4 transformation matrix (CSS Transforms 2 §12, in the row-vector convention of [`Matrix`]: a
//! point `(x, y, z, 1)` maps to `(x, y, z, 1) · M`), and what painting a flat plane through it takes:
//! projecting its points onto the screen (§4.2 "Processing of Perspective-Transformed Boxes"),
//! clipping away what is behind the viewer, mapping a screen point back onto the plane, and whether
//! the plane shows its back face (§10).

use crate::geom::{Matrix, Point, Rect};

/// Below this `w` a point is treated as behind the viewer (§4.2: `w <= 0` is not visible; the
/// margin keeps the projected coordinates finite).
const W_EPSILON: f64 = 1e-6;

/// A 4x4 matrix, rows first: `m[0..4]` is row 1 (`m11 m12 m13 m14`), `m[12..16]` row 4 (the
/// translation and `m44`). The layout matches `D2D1_MATRIX_4X4_F`.
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
pub struct Matrix3d {
    pub m: [f32; 16],
}

impl Default for Matrix3d {
    fn default() -> Matrix3d {
        Matrix3d::IDENTITY
    }
}

impl Matrix3d {
    pub const IDENTITY: Matrix3d = Matrix3d {
        m: [
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ],
    };

    /// The 2D affine matrix as a 4x4 one (z passes through unchanged).
    pub fn from_2d(a: &Matrix) -> Matrix3d {
        Matrix3d {
            m: [
                a.m11, a.m12, 0.0, 0.0, a.m21, a.m22, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, a.dx, a.dy,
                0.0, 1.0,
            ],
        }
    }

    pub fn translation(x: f32, y: f32, z: f32) -> Matrix3d {
        let mut m = Matrix3d::IDENTITY;
        m.m[12] = x;
        m.m[13] = y;
        m.m[14] = z;
        m
    }

    /// CSS `perspective(d)` (§12.2): `m34 = -1/d`, with `d` below 1px treated as 1px; infinite
    /// (`none`) is the identity.
    pub fn perspective(d: f32) -> Matrix3d {
        let mut m = Matrix3d::IDENTITY;
        if d.is_finite() {
            m.m[11] = -1.0 / d.max(1.0);
        }
        m
    }

    /// `self` followed by `next` (as [`Matrix::then`]: a transform pushed inside a parent is
    /// `local.then(&parent)`).
    pub fn then(&self, next: &Matrix3d) -> Matrix3d {
        let (a, b) = (&self.m, &next.m);
        let mut m = [0.0f32; 16];
        for r in 0..4 {
            for c in 0..4 {
                let mut s = 0.0f64;
                for k in 0..4 {
                    s += a[r * 4 + k] as f64 * b[k * 4 + c] as f64;
                }
                m[r * 4 + c] = s as f32;
            }
        }
        Matrix3d { m }
    }

    pub fn is_finite(&self) -> bool {
        self.m.iter().all(|v| v.is_finite())
    }

    /// The 2D matrix that maps the plane `z = 0` exactly as this one does, when it is affine there:
    /// no perspective (`m14 = m24 = 0`, `m44 = 1`). What it does to z, and what z does to x and y,
    /// do not matter to a flat plane drawn flat (§6: flattening drops z).
    pub fn to_2d(&self) -> Option<Matrix> {
        let m = &self.m;
        (m[3] == 0.0 && m[7] == 0.0 && m[15] == 1.0)
            .then(|| Matrix::new(m[0], m[1], m[4], m[5], m[12], m[13]))
    }

    /// The 2D part, perspective ignored: what a renderer without projective drawing shows.
    pub fn flattened(&self) -> Matrix {
        let m = &self.m;
        Matrix::new(m[0], m[1], m[4], m[5], m[12], m[13])
    }

    /// `(x, y, 0, 1) · M` before the division by w: `(x, y, z, w)`.
    pub fn map_homogeneous(&self, p: Point) -> [f64; 4] {
        let m = &self.m;
        let (x, y) = (p.x as f64, p.y as f64);
        let r = |c: usize| x * m[c] as f64 + y * m[4 + c] as f64 + m[12 + c] as f64;
        [r(0), r(1), r(2), r(3)]
    }

    /// The point of the plane `z = 0` projected onto the screen, `None` when it is behind the
    /// viewer (§4.2).
    pub fn project(&self, p: Point) -> Option<Point> {
        let [x, y, _, w] = self.map_homogeneous(p);
        (w > W_EPSILON).then(|| Point::new((x / w) as f32, (y / w) as f32))
    }

    /// The depth of the plane's point `p` (its z before the division by w): larger is nearer the
    /// viewer.
    pub fn depth(&self, p: Point) -> f32 {
        self.map_homogeneous(p)[2] as f32
    }

    /// The part of `r` (in the plane) in front of the viewer, as a polygon (§4.2: the parts with
    /// w < 0 are cut away), projected onto the screen. Empty when all of it is behind.
    pub fn project_polygon(&self, r: &Rect) -> Vec<Point> {
        let corners = [
            Point::new(r.x, r.y),
            Point::new(r.right(), r.y),
            Point::new(r.right(), r.bottom()),
            Point::new(r.x, r.bottom()),
        ];
        let h: Vec<[f64; 4]> = corners.iter().map(|&c| self.map_homogeneous(c)).collect();
        let mut out = Vec::with_capacity(8);
        for i in 0..4 {
            let (a, b) = (h[i], h[(i + 1) % 4]);
            let (ina, inb) = (a[3] > W_EPSILON, b[3] > W_EPSILON);
            if ina {
                out.push(Point::new((a[0] / a[3]) as f32, (a[1] / a[3]) as f32));
            }
            if ina != inb {
                // (the edge crosses w = epsilon: the point there)
                let t = (W_EPSILON - a[3]) / (b[3] - a[3]);
                let x = a[0] + (b[0] - a[0]) * t;
                let y = a[1] + (b[1] - a[1]) * t;
                out.push(Point::new((x / W_EPSILON) as f32, (y / W_EPSILON) as f32));
            }
        }
        out
    }

    /// The bounding box of `r` projected onto the screen ([`Matrix3d::project_polygon`]), empty
    /// when it is all behind the viewer.
    pub fn project_rect(&self, r: &Rect) -> Rect {
        if let Some(m) = self.to_2d() {
            return m.apply_rect(r);
        }
        let pts = self.project_polygon(r);
        if pts.is_empty() {
            return Rect::ZERO;
        }
        let (mut l, mut t, mut rr, mut b) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for p in pts {
            l = l.min(p.x);
            t = t.min(p.y);
            rr = rr.max(p.x);
            b = b.max(p.y);
        }
        Rect::from_ltrb(l, t, rr, b)
    }

    /// The point of the plane `z = 0` that projects to the screen point `p`, `None` when there is
    /// none in front of the viewer (the plane seen edge on, or `p` beyond its horizon). The plane's
    /// projection is the homography of rows and columns 1, 2 and 4, inverted.
    pub fn unproject(&self, p: Point) -> Option<Point> {
        let m = &self.m;
        let h = [
            [m[0] as f64, m[1] as f64, m[3] as f64],
            [m[4] as f64, m[5] as f64, m[7] as f64],
            [m[12] as f64, m[13] as f64, m[15] as f64],
        ];
        let inv = invert3(&h)?;
        let (x, y) = (p.x as f64, p.y as f64);
        let r = |c: usize| x * inv[0][c] + y * inv[1][c] + inv[2][c];
        let (u, v, w) = (r(0), r(1), r(2));
        if w.abs() < 1e-12 {
            return None;
        }
        let local = Point::new((u / w) as f32, (v / w) as f32);
        // (the solution must itself be in front of the viewer, not its mirror behind)
        let [.., lw] = self.map_homogeneous(local);
        (lw > W_EPSILON && local.x.is_finite() && local.y.is_finite()).then_some(local)
    }

    /// Whether the plane shows its back face (§10): the inverse's row 3, column 3 component is
    /// negative, which holds through perspective as well as for rotations (a plane turned more than
    /// a quarter about an axis in it). A singular matrix shows neither face.
    pub fn is_back_face_visible(&self) -> bool {
        // (m33 of the inverse is the 3,3 cofactor over the determinant)
        let m: Vec<f64> = self.m.iter().map(|&v| v as f64).collect();
        let minor = |rows: [usize; 3], cols: [usize; 3]| {
            let g = |r: usize, c: usize| m[rows[r] * 4 + cols[c]];
            g(0, 0) * (g(1, 1) * g(2, 2) - g(1, 2) * g(2, 1))
                - g(0, 1) * (g(1, 0) * g(2, 2) - g(1, 2) * g(2, 0))
                + g(0, 2) * (g(1, 0) * g(2, 1) - g(1, 1) * g(2, 0))
        };
        let cofactor33 = minor([0, 1, 3], [0, 1, 3]);
        let det = determinant4(&m);
        det != 0.0 && cofactor33 / det < 0.0
    }
}

fn invert3(a: &[[f64; 3]; 3]) -> Option<[[f64; 3]; 3]> {
    let c = |r: usize, k: usize| {
        let (r1, r2) = ((r + 1) % 3, (r + 2) % 3);
        let (k1, k2) = ((k + 1) % 3, (k + 2) % 3);
        a[r1][k1] * a[r2][k2] - a[r1][k2] * a[r2][k1]
    };
    let det = a[0][0] * c(0, 0) + a[0][1] * c(0, 1) + a[0][2] * c(0, 2);
    if det.abs() < 1e-12 || !det.is_finite() {
        return None;
    }
    let mut inv = [[0.0; 3]; 3];
    for (r, row) in inv.iter_mut().enumerate() {
        for (k, v) in row.iter_mut().enumerate() {
            *v = c(k, r) / det;
        }
    }
    Some(inv)
}

fn determinant4(m: &[f64]) -> f64 {
    let mut det = 0.0;
    for c in 0..4 {
        let cols: Vec<usize> = (0..4).filter(|&k| k != c).collect();
        let g = |r: usize, k: usize| m[r * 4 + cols[k]];
        let minor = g(1, 0) * (g(2, 1) * g(3, 2) - g(2, 2) * g(3, 1))
            - g(1, 1) * (g(2, 0) * g(3, 2) - g(2, 2) * g(3, 0))
            + g(1, 2) * (g(2, 0) * g(3, 1) - g(2, 1) * g(3, 0));
        let sign = if c % 2 == 0 { 1.0 } else { -1.0 };
        det += sign * m[c] * minor;
    }
    det
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rotate_y(deg: f32) -> Matrix3d {
        let (s, c) = deg.to_radians().sin_cos();
        // (CSS rotateY: x' = x cos + z sin, z' = -x sin + z cos, as rows)
        Matrix3d {
            m: [
                c, 0.0, -s, 0.0, 0.0, 1.0, 0.0, 0.0, s, 0.0, c, 0.0, 0.0, 0.0, 0.0, 1.0,
            ],
        }
    }

    #[test]
    fn perspective_shrinks_what_moves_away_and_grows_what_comes_near() {
        // perspective(100px) after translateZ(-100px): half the size; translateZ(50px): twice.
        let far = Matrix3d::translation(0.0, 0.0, -100.0).then(&Matrix3d::perspective(100.0));
        assert_eq!(
            far.project(Point::new(10.0, 20.0)),
            Some(Point::new(5.0, 10.0))
        );
        let near = Matrix3d::translation(0.0, 0.0, 50.0).then(&Matrix3d::perspective(100.0));
        assert_eq!(
            near.project(Point::new(10.0, 20.0)),
            Some(Point::new(20.0, 40.0))
        );
        assert!(far.to_2d().is_none());
        // (behind the viewer: not drawn)
        let behind = Matrix3d::translation(0.0, 0.0, 150.0).then(&Matrix3d::perspective(100.0));
        assert_eq!(behind.project(Point::new(1.0, 1.0)), None);
        assert!(behind
            .project_polygon(&Rect::new(0.0, 0.0, 10.0, 10.0))
            .is_empty());
    }

    #[test]
    fn unproject_inverts_project() {
        let m = rotate_y(40.0)
            .then(&Matrix3d::translation(30.0, 10.0, 0.0))
            .then(&Matrix3d::perspective(200.0));
        let p = Point::new(12.0, -7.0);
        let screen = m.project(p).unwrap();
        let back = m.unproject(screen).unwrap();
        assert!(
            (back.x - p.x).abs() < 1e-3 && (back.y - p.y).abs() < 1e-3,
            "{back:?}"
        );
    }

    #[test]
    fn back_face_follows_the_accumulated_rotation() {
        assert!(!rotate_y(60.0).is_back_face_visible());
        assert!(rotate_y(120.0).is_back_face_visible());
        // Two quarter turns and a bit in a row show the back; under perspective too.
        let two = rotate_y(50.0).then(&rotate_y(50.0));
        assert!(two.is_back_face_visible());
        assert!(two
            .then(&Matrix3d::perspective(500.0))
            .is_back_face_visible());
        assert!(!Matrix3d::IDENTITY.is_back_face_visible());
    }

    #[test]
    fn a_plane_partly_behind_the_viewer_is_cut_at_the_horizon() {
        // Tilted toward the viewer: the bottom edge comes nearer than the perspective distance.
        let (s, c) = 60f32.to_radians().sin_cos();
        let rotate_x = Matrix3d {
            m: [
                1.0, 0.0, 0.0, 0.0, 0.0, c, s, 0.0, 0.0, -s, c, 0.0, 0.0, 0.0, 0.0, 1.0,
            ],
        };
        let m = rotate_x.then(&Matrix3d::perspective(100.0));
        let r = Rect::new(-50.0, -200.0, 100.0, 400.0);
        let poly = m.project_polygon(&r);
        assert!(poly.len() >= 3);
        assert!(poly.iter().all(|p| p.x.is_finite() && p.y.is_finite()));
    }
}
