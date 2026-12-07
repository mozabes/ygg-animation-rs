//! Property evaluation at a frame, following lottie-web's `interpolateValue` / `interpolateShape`:
//! before the first keyframe the first value holds, after the last the last value holds, a hold
//! keyframe keeps its value until the next one, easing is a cubic bezier per segment (per axis when
//! the source has per-axis easing), and spatial keyframes travel along their motion path at
//! constant speed. A port of `src/player/properties.ts`.

use crate::geometry::{cubic_length, cubic_point, cubic_t_at_length, from_flat, Cubic};
use ygg_format::*;
use ygg_scene::Contour;

// ─── Cubic bezier easing ─────────────────────────────────────────────────

const EPSILON: f64 = 1e-7;

fn bezier_sample(t: f64, p1: f64, p2: f64) -> f64 {
    ((1.0 - 3.0 * p2 + 3.0 * p1) * t + (3.0 * p2 - 6.0 * p1)) * t * t + 3.0 * p1 * t
}

fn bezier_slope(t: f64, p1: f64, p2: f64) -> f64 {
    3.0 * (1.0 - 3.0 * p2 + 3.0 * p1) * t * t + 2.0 * (3.0 * p2 - 6.0 * p1) * t + 3.0 * p1
}

/// CSS-style cubic-bezier easing: the y for a given x on (0,0)-(x1,y1)-(x2,y2)-(1,1).
pub fn solve_cubic_bezier(x: f64, x1: f64, y1: f64, x2: f64, y2: f64) -> f64 {
    if x <= 0.0 {
        return 0.0;
    }
    if x >= 1.0 {
        return 1.0;
    }
    if x1 == y1 && x2 == y2 {
        return x;
    }
    let mut t = x;
    for _ in 0..8 {
        let err = bezier_sample(t, x1, x2) - x;
        if err.abs() < EPSILON {
            return bezier_sample(t, y1, y2);
        }
        let slope = bezier_slope(t, x1, x2);
        if slope.abs() < 1e-6 {
            break;
        }
        t -= err / slope;
    }
    let mut lo = 0.0;
    let mut hi = 1.0;
    t = x;
    for _ in 0..40 {
        let cx = bezier_sample(t, x1, x2);
        if (cx - x).abs() < EPSILON {
            break;
        }
        if cx < x {
            lo = t;
        } else {
            hi = t;
        }
        t = (lo + hi) / 2.0;
    }
    bezier_sample(t, y1, y2)
}

fn ease(p: f64, e: &Option<BezierHandleT>) -> f64 {
    match e {
        Some(e) => solve_cubic_bezier(p, e.out_x as f64, e.out_y as f64, e.in_x as f64, e.in_y as f64),
        None => p,
    }
}

// ─── Keyframe search ─────────────────────────────────────────────────────

pub trait Keyed {
    fn time(&self) -> f64;
    fn hold(&self) -> bool;
}

macro_rules! keyed {
    ($($t:ty),*) => {$(
        impl Keyed for $t {
            fn time(&self) -> f64 { self.time as f64 }
            fn hold(&self) -> bool { self.hold }
        }
    )*};
}
keyed!(ScalarKeyframeT, VectorKeyframeT, PathKeyframeT, ColorKeyframeT, GradientKeyframeT);

/// Where `frame` falls: the segment index and linear progress, or a clamp to the first / last
/// keyframe. A hold keyframe reports progress 0 for its whole segment.
fn locate<T: Keyed>(kfs: &[T], frame: f64) -> (usize, f64) {
    let n = kfs.len();
    if n == 1 || frame < kfs[0].time() {
        return (0, 0.0);
    }
    if frame >= kfs[n - 1].time() {
        return (n - 1, 0.0);
    }
    let mut lo = 0;
    let mut hi = n - 1;
    while lo < hi - 1 {
        let mid = (lo + hi) >> 1;
        if kfs[mid].time() <= frame {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let a = &kfs[lo];
    if a.hold() {
        return (lo, 0.0);
    }
    let span = kfs[hi].time() - a.time();
    (lo, if span > 0.0 { (frame - a.time()) / span } else { 0.0 })
}

// ─── Scalars ─────────────────────────────────────────────────────────────

pub fn resolve_scalar(value: &ScalarValueT, frame: f64, fallback: f64) -> f64 {
    match value {
        ScalarValueT::StaticScalar(s) => s.value as f64,
        ScalarValueT::AnimatedScalar(a) => {
            let kfs = a.keyframes.as_deref().unwrap_or(&[]);
            if kfs.is_empty() {
                return fallback;
            }
            let (i, p) = locate(kfs, frame);
            let a = &kfs[i];
            if p == 0.0 || i == kfs.len() - 1 {
                return a.value as f64;
            }
            let b = &kfs[i + 1];
            a.value as f64 + (b.value as f64 - a.value as f64) * ease(p, &a.easing)
        }
        _ => fallback,
    }
}

// ─── Vectors ─────────────────────────────────────────────────────────────

fn motion_cubic(a: &VectorKeyframeT, b: &VectorKeyframeT) -> Cubic {
    // Both tangents live on the segment's first keyframe (Lottie `to` / `ti`): control points are
    // start + to and end + ti.
    let (ax, ay, bx, by) = (a.x as f64, a.y as f64, b.x as f64, b.y as f64);
    [ax, ay, ax + a.out_tangent_x as f64, ay + a.out_tangent_y as f64, bx + a.in_tangent_x as f64, by + a.in_tangent_y as f64, bx, by]
}

pub fn resolve_vector(value: &VectorValueT, frame: f64, fallback: [f64; 2]) -> [f64; 2] {
    match value {
        VectorValueT::StaticVector(v) => [v.x as f64, v.y as f64],
        VectorValueT::AnimatedVector(a) => {
            let kfs = a.keyframes.as_deref().unwrap_or(&[]);
            if kfs.is_empty() {
                return fallback;
            }
            let (i, p) = locate(kfs, frame);
            let a = &kfs[i];
            if p == 0.0 || i == kfs.len() - 1 {
                return [a.x as f64, a.y as f64];
            }
            let b = &kfs[i + 1];
            if a.spatial && (a.out_tangent_x != 0.0 || a.out_tangent_y != 0.0 || a.in_tangent_x != 0.0 || a.in_tangent_y != 0.0) {
                // Constant speed along the motion path, eased by the keyframe's (x) easing.
                let cubic = motion_cubic(a, b);
                let length = cubic_length(&cubic);
                let d = ease(p, &a.easing) * length;
                return cubic_point(&cubic, cubic_t_at_length(&cubic, d, length));
            }
            let px = ease(p, &a.easing);
            let py = if a.easing_y.is_some() { ease(p, &a.easing_y) } else { px };
            let (ax, ay, bx, by) = (a.x as f64, a.y as f64, b.x as f64, b.y as f64);
            [ax + (bx - ax) * px, ay + (by - ay) * py]
        }
        _ => fallback,
    }
}

/// Direction of travel just before / after `frame`, for auto-orient (lottie-web samples 0.01
/// frames apart).
pub fn motion_angle(value: &VectorValueT, frame: f64) -> Option<f64> {
    let VectorValueT::AnimatedVector(a) = value else { return None };
    let kfs = a.keyframes.as_deref().unwrap_or(&[]);
    if kfs.len() < 2 {
        return None;
    }
    let first = kfs[0].time as f64;
    let last = kfs[kfs.len() - 1].time as f64;
    let (f1, f2) = if frame <= first {
        (first + 0.01, first)
    } else if frame >= last {
        (last, last - 0.05)
    } else {
        (frame, frame - 0.01)
    };
    let v1 = resolve_vector(value, f1, [0.0, 0.0]);
    let v2 = resolve_vector(value, f2, [0.0, 0.0]);
    if v1[0] == v2[0] && v1[1] == v2[1] {
        return None;
    }
    Some((v1[1] - v2[1]).atan2(v1[0] - v2[0]))
}

// ─── Colors ──────────────────────────────────────────────────────────────

pub fn resolve_color(value: &ColorValueT, frame: f64) -> [f64; 4] {
    match value {
        ColorValueT::StaticColor(c) => [c.r as f64, c.g as f64, c.b as f64, c.a as f64],
        ColorValueT::AnimatedColor(a) => {
            let kfs = a.keyframes.as_deref().unwrap_or(&[]);
            if kfs.is_empty() {
                return [0.0, 0.0, 0.0, 1.0];
            }
            let (i, p) = locate(kfs, frame);
            let a = &kfs[i];
            if p == 0.0 || i == kfs.len() - 1 {
                return [a.r as f64, a.g as f64, a.b as f64, a.a as f64];
            }
            let b = &kfs[i + 1];
            let t = ease(p, &a.easing);
            let mix = |x: f32, y: f32| x as f64 + (y as f64 - x as f64) * t;
            [mix(a.r, b.r), mix(a.g, b.g), mix(a.b, b.b), mix(a.a, b.a)]
        }
        _ => [0.0, 0.0, 0.0, 1.0],
    }
}

// ─── Paths ───────────────────────────────────────────────────────────────

/// The contour a path value has at `frame`; `None` when there is none.
pub fn resolve_path(value: &PathValueT, frame: f64) -> Option<Contour> {
    match value {
        PathValueT::StaticPath(sp) => Some(from_flat(sp.vertices.as_deref().unwrap_or(&[]), sp.closed)),
        PathValueT::AnimatedPath(a) => {
            let kfs = a.keyframes.as_deref().unwrap_or(&[]);
            if kfs.is_empty() {
                return None;
            }
            let (i, p) = locate(kfs, frame);
            let a = &kfs[i];
            let av = a.vertices.as_deref().unwrap_or(&[]);
            if p == 0.0 || i == kfs.len() - 1 {
                return Some(from_flat(av, a.closed));
            }
            let b = &kfs[i + 1];
            let bv = b.vertices.as_deref().unwrap_or(&[]);
            let t = ease(p, &a.easing);
            let n = av.len().min(bv.len());
            let out: Vec<f64> = (0..n).map(|k| av[k] as f64 + (bv[k] as f64 - av[k] as f64) * t).collect();
            Some(from_flat(&out, a.closed))
        }
        _ => None,
    }
}

// ─── Gradients ───────────────────────────────────────────────────────────

/// A gradient stop as the player draws it: `[position, r, g, b, a]`, colors and opacities merged.
pub type MergedStop = [f64; 5];

#[derive(Clone, Copy)]
struct ColorLike {
    position: f64,
    r: f64,
    g: f64,
    b: f64,
}
#[derive(Clone, Copy)]
struct AlphaLike {
    position: f64,
    alpha: f64,
}

/// The stops a gradient has at `frame`, colors and (independently positioned) opacities merged
/// into canvas stops.
pub fn resolve_gradient(stops: &Option<Box<GradientStopsT>>, keyframes: &[GradientKeyframeT], frame: f64) -> Vec<MergedStop> {
    let merged_of = |s: &GradientStopsT| {
        let colors: Vec<ColorLike> = s.colors.iter().flatten().map(|c| ColorLike { position: c.position as f64, r: c.r as f64, g: c.g as f64, b: c.b as f64 }).collect();
        let alphas: Vec<AlphaLike> = s.alphas.iter().flatten().map(|a| AlphaLike { position: a.position as f64, alpha: a.alpha as f64 }).collect();
        merge_stops(&colors, &alphas)
    };
    if keyframes.is_empty() {
        return stops.as_deref().map(merged_of).unwrap_or_default();
    }
    let (i, p) = locate(keyframes, frame);
    let a = &keyframes[i];
    if p == 0.0 || i == keyframes.len() - 1 {
        return a.stops.as_deref().map(merged_of).unwrap_or_default();
    }
    let b = &keyframes[i + 1];
    let (Some(sa), Some(sb)) = (a.stops.as_deref(), b.stops.as_deref()) else { return Vec::new() };
    let t = ease(p, &a.easing);
    let mix = |x: f64, y: f64| x + (y - x) * t;
    let (ac, bc) = (sa.colors.as_deref().unwrap_or(&[]), sb.colors.as_deref().unwrap_or(&[]));
    let colors: Vec<ColorLike> = ac
        .iter()
        .zip(bc)
        .map(|(u, v)| ColorLike {
            position: mix(u.position as f64, v.position as f64),
            r: mix(u.r as f64, v.r as f64),
            g: mix(u.g as f64, v.g as f64),
            b: mix(u.b as f64, v.b as f64),
        })
        .collect();
    let (aa, ba) = (sa.alphas.as_deref().unwrap_or(&[]), sb.alphas.as_deref().unwrap_or(&[]));
    let alphas: Vec<AlphaLike> = aa.iter().zip(ba).map(|(u, v)| AlphaLike { position: mix(u.position as f64, v.position as f64), alpha: mix(u.alpha as f64, v.alpha as f64) }).collect();
    merge_stops(&colors, &alphas)
}

/// Every position from either list, with the other channel interpolated there.
fn merge_stops(colors: &[ColorLike], alphas: &[AlphaLike]) -> Vec<MergedStop> {
    if colors.is_empty() {
        return Vec::new();
    }
    let color_at = |pos: f64| -> [f64; 3] {
        let first = colors[0];
        if pos <= first.position {
            return [first.r, first.g, first.b];
        }
        for k in 1..colors.len() {
            if pos <= colors[k].position {
                let (u, v) = (colors[k - 1], colors[k]);
                let t = if v.position > u.position { (pos - u.position) / (v.position - u.position) } else { 0.0 };
                return [u.r + (v.r - u.r) * t, u.g + (v.g - u.g) * t, u.b + (v.b - u.b) * t];
            }
        }
        let l = colors[colors.len() - 1];
        [l.r, l.g, l.b]
    };
    let alpha_at = |pos: f64| -> f64 {
        if alphas.is_empty() {
            return 1.0;
        }
        if pos <= alphas[0].position {
            return alphas[0].alpha;
        }
        for k in 1..alphas.len() {
            if pos <= alphas[k].position {
                let (u, v) = (alphas[k - 1], alphas[k]);
                let t = if v.position > u.position { (pos - u.position) / (v.position - u.position) } else { 0.0 };
                return u.alpha + (v.alpha - u.alpha) * t;
            }
        }
        alphas[alphas.len() - 1].alpha
    };
    // Unique positions, sorted (JS: [...new Set(...)].sort).
    let mut positions: Vec<f64> = colors.iter().map(|c| c.position).chain(alphas.iter().map(|a| a.position)).collect();
    positions.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    positions.dedup();
    positions
        .into_iter()
        .map(|pos| {
            let c = color_at(pos);
            [pos, c[0], c[1], c[2], alpha_at(pos)]
        })
        .collect()
}
