//! 3D layers and cameras: `space.ts`, which follows lottie-web's `TransformProperty` and `HCameraElement`. The
//! file's z runs away from the viewer, so z values are negated on the way in.

use crate::properties::{resolve_scalar, resolve_vector};
use ygg_format::*;
use ygg_scene::space::{mul4, Camera, Mat3, Mat4, IDENTITY4};
use ygg_scene::Affine;

const DEG: f64 = std::f64::consts::PI / 180.0;

fn chain(m: &[Mat4]) -> Mat4 {
    m.iter().fold(IDENTITY4, |a, b| mul4(&a, b))
}
fn translate(x: f64, y: f64, z: f64) -> Mat4 {
    [1.0, 0.0, 0.0, x, 0.0, 1.0, 0.0, y, 0.0, 0.0, 1.0, z, 0.0, 0.0, 0.0, 1.0]
}
fn scale(x: f64, y: f64, z: f64) -> Mat4 {
    [x, 0.0, 0.0, 0.0, 0.0, y, 0.0, 0.0, 0.0, 0.0, z, 0.0, 0.0, 0.0, 0.0, 1.0]
}
// lottie-web's rotateX / rotateY / rotateZ, for column vectors.
fn rx(a: f64) -> Mat4 {
    let (s, c) = a.sin_cos();
    [1.0, 0.0, 0.0, 0.0, 0.0, c, s, 0.0, 0.0, -s, c, 0.0, 0.0, 0.0, 0.0, 1.0]
}
fn ry(a: f64) -> Mat4 {
    let (s, c) = a.sin_cos();
    [c, 0.0, -s, 0.0, 0.0, 1.0, 0.0, 0.0, s, 0.0, c, 0.0, 0.0, 0.0, 0.0, 1.0]
}
fn rz(a: f64) -> Mat4 {
    let (s, c) = a.sin_cos();
    [c, s, 0.0, 0.0, -s, c, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0]
}

/// A 2D affine matrix as a 4x4 that leaves z alone.
pub fn from_2d(m: &Affine) -> Mat4 {
    [m.a, m.c, 0.0, m.e, m.b, m.d, 0.0, m.f, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0]
}

/// What a transform says, in the file's own terms (+z away, radians, factors).
struct Read {
    a: [f64; 3],
    p: [f64; 3],
    s: [f64; 3],
    r: [f64; 3],
    o: [f64; 3],
    skew: f64,
    skew_axis: f64,
}

fn read(t: Option<&TransformT>, frame: f64) -> Read {
    let Some(t) = t else { return Read { a: [0.0; 3], p: [0.0; 3], s: [1.0; 3], r: [0.0; 3], o: [0.0; 3], skew: 0.0, skew_axis: 0.0 } };
    let scalar = |v: &ScalarValueT, d: f64| resolve_scalar(v, frame, d);
    let a = resolve_vector(&t.anchor, frame, [0.0, 0.0]);
    let p = if t.split_position { [scalar(&t.position_x, 0.0), scalar(&t.position_y, 0.0)] } else { resolve_vector(&t.position, frame, [0.0, 0.0]) };
    let s = resolve_vector(&t.scale, frame, [100.0, 100.0]);
    Read {
        a: [a[0], a[1], scalar(&t.anchor_z, 0.0)],
        p: [p[0], p[1], scalar(&t.position_z, 0.0)],
        s: [s[0] / 100.0, s[1] / 100.0, scalar(&t.scale_z, 100.0) / 100.0],
        r: [scalar(&t.rotation_x, 0.0) * DEG, scalar(&t.rotation_y, 0.0) * DEG, scalar(&t.rotation, 0.0) * DEG],
        o: [scalar(&t.orientation_x, 0.0) * DEG, scalar(&t.orientation_y, 0.0) * DEG, scalar(&t.orientation_z, 0.0) * DEG],
        skew: scalar(&t.skew, 0.0) * DEG,
        skew_axis: scalar(&t.skew_axis, 0.0) * DEG,
    }
}

/// A 3D layer's own transform: layer space to its parent's.
pub fn local_matrix(t: Option<&TransformT>, frame: f64, extra_rotation: f64) -> Mat4 {
    let v = read(t, frame);
    chain(&[
        translate(v.p[0], v.p[1], -v.p[2]),
        rx(v.o[0]),
        ry(v.o[1]),
        rz(-v.o[2]),
        rx(v.r[0]),
        ry(v.r[1]),
        rz(-(v.r[2] + extra_rotation)),
        from_2d(&Affine::IDENTITY.skew_from_axis(v.skew, v.skew_axis)),
        scale(v.s[0], v.s[1], v.s[2]),
        translate(-v.a[0], -v.a[1], v.a[2]),
    ])
}

/// The anchor point in layer space: what a 3D layer's depth is measured at.
pub fn anchor_of(t: Option<&TransformT>, frame: f64) -> [f64; 3] {
    let v = read(t, frame);
    [v.a[0], v.a[1], -v.a[2]]
}

/// `parents` lists the camera's parent transforms, the nearest first.
pub fn camera_at(camera: &CameraLayerT, transform: Option<&TransformT>, parents: &[Option<&TransformT>], frame: f64, width: f64, height: f64) -> Camera {
    let c = read(transform, frame);
    let zoom = resolve_scalar(&camera.zoom, frame, width * 50.0 / 36.0).max(1e-3);
    let mut look = IDENTITY4;
    if !matches!(camera.look_at, VectorValueT::NONE) {
        let at = resolve_vector(&camera.look_at, frame, [0.0, 0.0]);
        let d = [c.p[0] - at[0], c.p[1] - at[1], c.p[2] - resolve_scalar(&camera.look_at_z, frame, 0.0)];
        let mag = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        let mag = if mag == 0.0 { 1.0 } else { mag };
        let [dx, dy, dz] = d.map(|v| v / mag);
        look = chain(&[rx(-dy.atan2(dx.hypot(dz))), ry(dx.atan2(-dz))]);
    }
    let inv = |v: f64| 1.0 / if v == 0.0 { 1.0 } else { v };
    let mut m = vec![translate(width / 2.0, height / 2.0, zoom), rz(c.o[2]), ry(-c.o[1]), rx(-c.o[0]), rz(c.r[2]), ry(-c.r[1]), rx(-c.r[0]), look, translate(-c.p[0], -c.p[1], c.p[2])];
    for parent in parents {
        let p = read(*parent, frame);
        m.extend([
            translate(p.a[0], p.a[1], p.a[2]),
            scale(inv(p.s[0]), inv(p.s[1]), inv(p.s[2])),
            rz(p.r[2]),
            ry(-p.r[1]),
            rx(-p.r[0]),
            rz(p.o[2]),
            ry(-p.o[1]),
            rx(-p.o[0]),
            translate(-p.p[0], -p.p[1], p.p[2]),
        ]);
    }
    Camera { view: chain(&m), zoom, cx: width / 2.0, cy: height / 2.0 }
}

/// What looks at a composition with no camera layer: straight on, its diagonal away.
pub fn default_camera(width: f64, height: f64) -> Camera {
    Camera { view: IDENTITY4, zoom: width.hypot(height), cx: width / 2.0, cy: height / 2.0 }
}

/// Where a layer placed by `model` lands: its points through the camera, then through `base`.
pub fn plane_matrix(base: &Affine, camera: &Camera, model: &Mat4) -> Mat3 {
    let Camera { zoom, cx, cy, view } = camera;
    let perspective = [1.0, 0.0, -cx / zoom, 0.0, 0.0, 1.0, -cy / zoom, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, -1.0 / zoom, 1.0];
    let m = chain(&[perspective, *view, *model]);
    let w = [m[12], m[13], m[15]];
    let x = [m[0], m[1], m[3]];
    let y = [m[4], m[5], m[7]];
    let row = |p: f64, q: f64, r: f64| [p * x[0] + q * y[0] + r * w[0], p * x[1] + q * y[1] + r * w[1], p * x[2] + q * y[2] + r * w[2]];
    let a = row(base.a, base.c, base.e);
    let b = row(base.b, base.d, base.f);
    [a[0], a[1], a[2], b[0], b[1], b[2], w[0], w[1], w[2]]
}

/// How near the viewer a point of a layer is (greater is nearer).
pub fn depth_of(camera: &Camera, model: &Mat4, [x, y, z]: [f64; 3]) -> f64 {
    let m = mul4(&camera.view, model);
    m[8] * x + m[9] * y + m[10] * z + m[11]
}
