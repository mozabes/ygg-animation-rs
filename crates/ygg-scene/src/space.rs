//! Matrices for perspective. 4x4 and 3x3, row by row, taking column vectors; x right, y down and z toward the
//! viewer, as ygg-animation's `space.ts` works.

use crate::Affine;

pub type Mat4 = [f64; 16];
/// `(x, y, 1) -> (X, Y, W)`, the point being `(X / W, Y / W)`.
pub type Mat3 = [f64; 9];

pub const IDENTITY3: Mat3 = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
pub const IDENTITY4: Mat4 = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0];

/// A camera at one frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    /// Composition space to the camera's.
    pub view: Mat4,
    pub zoom: f64,
    /// The centre of the composition, which the camera projects around.
    pub cx: f64,
    pub cy: f64,
}

pub fn mul4(a: &Mat4, b: &Mat4) -> Mat4 {
    let mut out = [0.0; 16];
    for r in 0..4 {
        for c in 0..4 {
            out[r * 4 + c] = (0..4).map(|k| a[r * 4 + k] * b[k * 4 + c]).sum();
        }
    }
    out
}

pub fn mul3(a: &Mat3, b: &Mat3) -> Mat3 {
    let mut out = [0.0; 9];
    for r in 0..3 {
        for c in 0..3 {
            out[r * 3 + c] = (0..3).map(|k| a[r * 3 + k] * b[k * 3 + c]).sum();
        }
    }
    out
}

pub fn invert3(m: &Mat3) -> Option<Mat3> {
    let [a, b, c, d, e, f, g, h, i] = *m;
    let adj = [e * i - f * h, c * h - b * i, b * f - c * e, f * g - d * i, a * i - c * g, c * d - a * f, d * h - e * g, b * g - a * h, a * e - b * d];
    let det = a * adj[0] + b * adj[3] + c * adj[6];
    (det != 0.0 && det.is_finite()).then(|| adj.map(|v| v / det))
}

pub fn from_affine(m: &Affine) -> Mat3 {
    [m.a, m.c, m.e, m.b, m.d, m.f, 0.0, 0.0, 1.0]
}

/// The matrix as an affine one, if it has no perspective worth drawing (`reach` is how far from the layer's
/// origin its content might be). `None` when it does, or when the whole layer is behind the viewer.
pub fn affine_of(h: &Mat3, reach: f64) -> Option<Affine> {
    let w = h[8];
    if !(w > 1e-6) || (h[6].abs() + h[7].abs()) * reach > 1e-6 * w {
        return None;
    }
    Some(Affine::new(h[0] / w, h[3] / w, h[1] / w, h[4] / w, h[2] / w, h[5] / w))
}

/// Points with W below this are behind the viewer, or so close that they would be enormous.
pub const NEAR: f64 = 0.02;

/// A rectangle through `h`, as the polygon left after cutting off what is behind the viewer.
pub fn project_rect(h: &Mat3, x: f64, y: f64, width: f64, height: f64) -> Vec<[f64; 2]> {
    let corners = [[x, y], [x + width, y], [x + width, y + height], [x, y + height]]
        .map(|[u, v]| [h[0] * u + h[1] * v + h[2], h[3] * u + h[4] * v + h[5], h[6] * u + h[7] * v + h[8]]);
    let mut out = Vec::new();
    for i in 0..4 {
        let (a, b) = (corners[i], corners[(i + 1) % 4]);
        if a[2] >= NEAR {
            out.push([a[0] / a[2], a[1] / a[2]]);
        }
        if (a[2] >= NEAR) != (b[2] >= NEAR) {
            let t = (NEAR - a[2]) / (b[2] - a[2]);
            out.push([(a[0] + (b[0] - a[0]) * t) / NEAR, (a[1] + (b[1] - a[1]) * t) / NEAR]);
        }
    }
    out
}

/// The most pixels one layer unit covers anywhere in the rectangle.
pub fn magnification(h: &Mat3, x: f64, y: f64, width: f64, height: f64) -> f64 {
    let mut most: f64 = 0.0;
    for [fx, fy] in [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0], [0.5, 0.5]] {
        let (u, v) = (x + width * fx, y + height * fy);
        let w = h[6] * u + h[7] * v + h[8];
        if w < NEAR {
            continue;
        }
        let px = (h[0] * u + h[1] * v + h[2]) / w;
        let py = (h[3] * u + h[4] * v + h[5]) / w;
        let (a, c) = ((h[0] - px * h[6]) / w, (h[1] - px * h[7]) / w);
        let (b, d) = ((h[3] - py * h[6]) / w, (h[4] - py * h[7]) / w);
        most = most.max(a.hypot(b)).max(c.hypot(d));
    }
    most
}
