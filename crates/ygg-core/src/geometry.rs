//! Path geometry: Lottie's shape outlines, exact bezier arc length and splitting, trim paths and
//! round corners. A port of ygg-animation's `src/player/geometry.ts`, which follows lottie-web
//! point for point; paths use absolute tangent points like lottie-web's internal model.

use std::f64::consts::PI;
use ygg_scene::{Affine, Contour};

pub type Pt = [f64; 2];
/// What one shape item produces: one or more contours.
pub type ShapePaths = Vec<Contour>;

/// Lottie's circle constant for cubic arcs (lottie-web's `roundCorner`).
pub const KAPPA: f64 = 0.5519;

/// JavaScript's `Math.round`: halves go up.
pub fn js_round(x: f64) -> f64 {
    (x + 0.5).floor()
}

// ─── Construction ────────────────────────────────────────────────────────

/// From the stored layout `[x, y, inX, inY, outX, outY]` (tangents relative to the vertex).
pub fn from_flat<T: Copy + Into<f64>>(vertices: &[T], closed: bool) -> Contour {
    let n = vertices.len() / 6;
    let at = |i: usize| -> f64 { vertices[i].into() };
    let mut c = Contour { closed, ..Default::default() };
    for k in 0..n {
        let x = at(k * 6);
        let y = at(k * 6 + 1);
        c.v.push([x, y]);
        c.i.push([x + at(k * 6 + 2), y + at(k * 6 + 3)]);
        c.o.push([x + at(k * 6 + 4), y + at(k * 6 + 5)]);
    }
    c
}

fn path(closed: bool) -> Contour {
    Contour { closed, ..Default::default() }
}

/// lottie-web's `setTripleAt(v, o, i)`.
fn triple(p: &mut Contour, vx: f64, vy: f64, ox: f64, oy: f64, ix: f64, iy: f64) {
    p.v.push([vx, vy]);
    p.o.push([ox, oy]);
    p.i.push([ix, iy]);
}

/// Lottie rectangle (`convertRectToPath`): starts top-right; direction 3 runs counter-clockwise.
pub fn rect_path(px: f64, py: f64, w: f64, h: f64, roundness: f64, direction: i32) -> Contour {
    let v0 = w / 2.0;
    let v1 = h / 2.0;
    let round = v0.min(v1).min(roundness);
    let cp = round * (1.0 - KAPPA);
    let mut p = path(true);
    if direction == 2 || direction == 1 {
        triple(&mut p, px + v0, py - v1 + round, px + v0, py - v1 + round, px + v0, py - v1 + cp);
        triple(&mut p, px + v0, py + v1 - round, px + v0, py + v1 - cp, px + v0, py + v1 - round);
        if round != 0.0 {
            triple(&mut p, px + v0 - round, py + v1, px + v0 - round, py + v1, px + v0 - cp, py + v1);
            triple(&mut p, px - v0 + round, py + v1, px - v0 + cp, py + v1, px - v0 + round, py + v1);
            triple(&mut p, px - v0, py + v1 - round, px - v0, py + v1 - round, px - v0, py + v1 - cp);
            triple(&mut p, px - v0, py - v1 + round, px - v0, py - v1 + cp, px - v0, py - v1 + round);
            triple(&mut p, px - v0 + round, py - v1, px - v0 + round, py - v1, px - v0 + cp, py - v1);
            triple(&mut p, px + v0 - round, py - v1, px + v0 - cp, py - v1, px + v0 - round, py - v1);
        } else {
            triple(&mut p, px - v0, py + v1, px - v0 + cp, py + v1, px - v0, py + v1);
            triple(&mut p, px - v0, py - v1, px - v0, py - v1 + cp, px - v0, py - v1);
        }
    } else {
        triple(&mut p, px + v0, py - v1 + round, px + v0, py - v1 + cp, px + v0, py - v1 + round);
        if round != 0.0 {
            triple(&mut p, px + v0 - round, py - v1, px + v0 - round, py - v1, px + v0 - cp, py - v1);
            triple(&mut p, px - v0 + round, py - v1, px - v0 + cp, py - v1, px - v0 + round, py - v1);
            triple(&mut p, px - v0, py - v1 + round, px - v0, py - v1 + round, px - v0, py - v1 + cp);
            triple(&mut p, px - v0, py + v1 - round, px - v0, py + v1 - cp, px - v0, py + v1 - round);
            triple(&mut p, px - v0 + round, py + v1, px - v0 + round, py + v1, px - v0 + cp, py + v1);
            triple(&mut p, px + v0 - round, py + v1, px + v0 - cp, py + v1, px + v0 - round, py + v1);
            triple(&mut p, px + v0, py + v1 - round, px + v0, py + v1 - round, px + v0, py + v1 - cp);
        } else {
            triple(&mut p, px - v0, py - v1, px - v0 + cp, py - v1, px - v0, py - v1);
            triple(&mut p, px - v0, py + v1, px - v0, py + v1 - cp, px - v0, py + v1);
            triple(&mut p, px + v0, py + v1, px + v0 - cp, py + v1, px + v0, py + v1);
        }
    }
    p
}

/// Lottie ellipse (`convertEllToPath`): four arcs starting at the top.
pub fn ellipse_path(px: f64, py: f64, w: f64, h: f64, direction: i32) -> Contour {
    let s0 = w / 2.0;
    let s1 = h / 2.0;
    let cw = direction != 3;
    let k = KAPPA;
    let sg = |a: f64| if cw { a } else { -a };
    Contour {
        closed: true,
        v: vec![[px, py - s1], [px + sg(s0), py], [px, py + s1], [px - sg(s0), py]],
        i: vec![
            [px - sg(s0 * k), py - s1],
            [px + sg(s0), py - s1 * k],
            [px + sg(s0 * k), py + s1],
            [px - sg(s0), py + s1 * k],
        ],
        o: vec![
            [px + sg(s0 * k), py - s1],
            [px + sg(s0), py + s1 * k],
            [px - sg(s0 * k), py + s1],
            [px - sg(s0), py - s1 * k],
        ],
    }
}

/// Lottie star / polygon (`convertStarToPath` / `convertPolygonToPath`). Angles in radians,
/// roundness as fractions (percent / 100).
#[allow(clippy::too_many_arguments)]
pub fn polystar_path(
    star: bool,
    px: f64,
    py: f64,
    points: f64,
    rotation: f64,
    outer_radius: f64,
    outer_roundness: f64,
    inner_radius: f64,
    inner_roundness: f64,
    direction: i32,
) -> Contour {
    let mut p = path(true);
    let dir = if direction == 3 { -1.0 } else { 1.0 };
    let mut ang = -PI / 2.0 + rotation;
    let add = |p: &mut Contour, ang: f64, rad: f64, roundness: f64, perim: f64| {
        let mut x = rad * ang.cos();
        let mut y = rad * ang.sin();
        let len = (x * x + y * y).sqrt();
        let ox = if len == 0.0 { 0.0 } else { y / len };
        let oy = if len == 0.0 { 0.0 } else { -x / len };
        x += px;
        y += py;
        let k = perim * roundness * dir;
        triple(p, x, y, x - ox * k, y - oy * k, x + ox * k, y + oy * k);
    };
    if star {
        let n = points.floor() as i64 * 2;
        if n <= 0 {
            return p;
        }
        let step = (PI * 2.0) / n as f64;
        let long_perim = (2.0 * PI * outer_radius) / (n as f64 * 2.0);
        let short_perim = (2.0 * PI * inner_radius) / (n as f64 * 2.0);
        for k in 0..n {
            let long = k % 2 == 0;
            add(
                &mut p,
                ang,
                if long { outer_radius } else { inner_radius },
                if long { outer_roundness } else { inner_roundness },
                if long { long_perim } else { short_perim },
            );
            ang += step * dir;
        }
    } else {
        let n = points.floor() as i64;
        if n <= 0 {
            return p;
        }
        let step = (PI * 2.0) / n as f64;
        let perim = (2.0 * PI * outer_radius) / (n as f64 * 4.0);
        for _ in 0..n {
            add(&mut p, ang, outer_radius, outer_roundness, perim);
            ang += step * dir;
        }
    }
    p
}

pub fn transform_path(p: &Contour, m: &Affine) -> Contour {
    let map = |q: &Pt| m.apply(q[0], q[1]);
    Contour { v: p.v.iter().map(map).collect(), i: p.i.iter().map(map).collect(), o: p.o.iter().map(map).collect(), closed: p.closed }
}

// ─── Cubic bezier math ───────────────────────────────────────────────────

/// A cubic as `[x0, y0, x1, y1, x2, y2, x3, y3]`.
pub type Cubic = [f64; 8];

/// The k-th segment of a contour (the closing segment is `k = n - 1` on closed paths).
pub fn segment_of(p: &Contour, k: usize) -> Cubic {
    let n = p.v.len();
    let j = (k + 1) % n;
    [p.v[k][0], p.v[k][1], p.o[k][0], p.o[k][1], p.i[j][0], p.i[j][1], p.v[j][0], p.v[j][1]]
}

pub fn segment_count(p: &Contour) -> usize {
    let n = p.v.len();
    if n == 0 {
        0
    } else if p.closed {
        n
    } else {
        n - 1
    }
}

pub fn cubic_point(c: &Cubic, t: f64) -> Pt {
    let mt = 1.0 - t;
    let a = mt * mt * mt;
    let b = 3.0 * mt * mt * t;
    let cc = 3.0 * mt * t * t;
    let d = t * t * t;
    [a * c[0] + b * c[2] + cc * c[4] + d * c[6], a * c[1] + b * c[3] + cc * c[5] + d * c[7]]
}

fn speed_at(c: &Cubic, t: f64) -> f64 {
    let mt = 1.0 - t;
    let dx = 3.0 * (mt * mt * (c[2] - c[0]) + 2.0 * mt * t * (c[4] - c[2]) + t * t * (c[6] - c[4]));
    let dy = 3.0 * (mt * mt * (c[3] - c[1]) + 2.0 * mt * t * (c[5] - c[3]) + t * t * (c[7] - c[5]));
    (dx * dx + dy * dy).sqrt()
}

// 8-point Gauss-Legendre on [0, 1].
const GL_X: [f64; 8] = [0.0198550717512319, 0.1016667612931866, 0.2372337950418355, 0.4082826787521751, 0.5917173212478249, 0.7627662049581645, 0.8983332387068134, 0.9801449282487681];
const GL_W: [f64; 8] = [0.0506142681451881, 0.1111905172266872, 0.1568533229389436, 0.1813418916891810, 0.1813418916891810, 0.1568533229389436, 0.1111905172266872, 0.0506142681451881];

fn gauss(c: &Cubic, t0: f64, t1: f64) -> f64 {
    let h = t1 - t0;
    let mut sum = 0.0;
    for k in 0..8 {
        sum += GL_W[k] * speed_at(c, t0 + h * GL_X[k]);
    }
    sum * h
}

/// Arc length of a cubic between `t0` and `t1`, adaptively refined to ~1e-7 relative.
pub fn cubic_length(c: &Cubic) -> f64 {
    let whole = gauss(c, 0.0, 1.0);
    refine(c, 0.0, 1.0, whole, 0)
}

fn refine(c: &Cubic, t0: f64, t1: f64, whole: f64, depth: u32) -> f64 {
    let mid = (t0 + t1) / 2.0;
    let left = gauss(c, t0, mid);
    let right = gauss(c, mid, t1);
    let both = left + right;
    if depth >= 12 || (both - whole).abs() <= 1e-7 * both.max(1.0) {
        return both;
    }
    refine(c, t0, mid, left, depth + 1) + refine(c, mid, t1, right, depth + 1)
}

/// The curve parameter at arc length `target` from `t = 0` (Newton with bisection fallback).
pub fn cubic_t_at_length(c: &Cubic, target: f64, total: f64) -> f64 {
    if target <= 0.0 {
        return 0.0;
    }
    if target >= total {
        return 1.0;
    }
    let mut lo = 0.0;
    let mut hi = 1.0;
    let mut t = target / total;
    for _ in 0..30 {
        let err = gauss(c, 0.0, t / 2.0) + gauss(c, t / 2.0, t) - target;
        if err.abs() < 1e-9 * total.max(1.0) {
            return t;
        }
        if err > 0.0 {
            hi = t;
        } else {
            lo = t;
        }
        let s = speed_at(c, t);
        let mut next = if s > 1e-12 { t - err / s } else { (lo + hi) / 2.0 };
        if !(next > lo && next < hi) {
            next = (lo + hi) / 2.0;
        }
        t = next;
    }
    t
}

/// The part of a cubic between parameters `t0` and `t1`.
pub fn cubic_sub(c: &Cubic, t0: f64, t1: f64) -> Cubic {
    let mut cur = *c;
    if t1 < 1.0 {
        cur = split_at(&cur, t1).0;
    }
    if t0 > 0.0 {
        cur = split_at(&cur, if t1 > 0.0 { t0 / t1 } else { 0.0 }).1;
    }
    cur
}

fn split_at(c: &Cubic, t: f64) -> (Cubic, Cubic) {
    let lerp = |a: f64, b: f64| a + (b - a) * t;
    let (x01, y01) = (lerp(c[0], c[2]), lerp(c[1], c[3]));
    let (x12, y12) = (lerp(c[2], c[4]), lerp(c[3], c[5]));
    let (x23, y23) = (lerp(c[4], c[6]), lerp(c[5], c[7]));
    let (x012, y012) = (x01 + (x12 - x01) * t, y01 + (y12 - y01) * t);
    let (x123, y123) = (x12 + (x23 - x12) * t, y12 + (y23 - y12) * t);
    let (x, y) = (x012 + (x123 - x012) * t, y012 + (y123 - y012) * t);
    ([c[0], c[1], x01, y01, x012, y012, x, y], [x, y, x123, y123, x23, y23, c[6], c[7]])
}

/// Segment lengths of a contour and their sum.
#[derive(Clone, Debug, Default)]
pub struct Lengths {
    pub lengths: Vec<f64>,
    pub total: f64,
}

pub fn contour_lengths(p: &Contour) -> Lengths {
    let n = segment_count(p);
    let mut lengths = Vec::with_capacity(n);
    let mut total = 0.0;
    for k in 0..n {
        let l = cubic_length(&segment_of(p, k));
        lengths.push(l);
        total += l;
    }
    Lengths { lengths, total }
}

// ─── Trim paths ──────────────────────────────────────────────────────────

/// Normalized trim window, as lottie-web's `TrimModifier.processShapes` computes it.
pub fn trim_window(start_pct: f64, end_pct: f64, offset_deg: f64) -> (f64, f64) {
    let mut o = (offset_deg % 360.0) / 360.0;
    if o < 0.0 {
        o += 1.0;
    }
    let clamp = |v: f64| v.clamp(0.0, 1.0);
    let mut s = clamp(start_pct / 100.0) + o;
    let mut e = clamp(end_pct / 100.0) + o;
    if s > e {
        std::mem::swap(&mut s, &mut e);
    }
    s = js_round(s * 10000.0) * 0.0001;
    e = js_round(e * 10000.0) * 0.0001;
    (s, e)
}

struct Measured<'a> {
    paths: &'a [Contour],
    data: Vec<Lengths>,
    total: f64,
}

fn measure(paths: &[Contour]) -> Measured<'_> {
    let data: Vec<Lengths> = paths.iter().map(contour_lengths).collect();
    let total = data.iter().map(|d| d.total).sum();
    Measured { paths, data, total }
}

/// Which part of one shape the window covers, when shapes are trimmed one after another.
fn shape_edges(s: f64, e: f64, shape_length: f64, before: f64, total: f64) -> Vec<(f64, f64)> {
    let windows: Vec<(f64, f64)> = if e <= 1.0 {
        vec![(s, e)]
    } else if s >= 1.0 {
        vec![(s - 1.0, e - 1.0)]
    } else {
        vec![(s, 1.0), (0.0, e - 1.0)]
    };
    let mut out = Vec::new();
    for (ws, we) in windows {
        if we * total < before || ws * total > before + shape_length {
            continue;
        }
        let a = if ws * total <= before { 0.0 } else { (ws * total - before) / shape_length };
        let b = if we * total >= before + shape_length { 1.0 } else { (we * total - before) / shape_length };
        out.push((a, b));
    }
    if out.is_empty() {
        vec![(0.0, 0.0)]
    } else {
        out
    }
}

fn uncached_total(p: &Contour) -> f64 {
    (0..segment_count(p)).map(|k| cubic_length(&segment_of(p, k))).sum()
}

/// Cut the contours of one shape to the length window `[from, to]` (absolute lengths along the
/// shape, contours in order). Pieces from different contours stay separate contours. If
/// `continue_from` is given, the first piece is appended to it (a window wrapping past the end of a
/// closed shape continues seamlessly into its start).
fn cut_shape(m: &Measured<'_>, from: f64, to: f64, continue_from: Option<Contour>) -> Vec<Contour> {
    let mut out: Vec<Contour> = Vec::new();
    // Index into `out` of the piece being extended, if any.
    let mut cur: Option<usize> = None;
    let had_continue = continue_from.is_some();
    if let Some(c) = continue_from {
        out.push(c);
        cur = Some(0);
    }
    let mut added = 0.0;
    for (pi, p) in m.paths.iter().enumerate() {
        let Lengths { lengths, total } = &m.data[pi];
        if added > to {
            break;
        }
        if added + total < from || *total == 0.0 {
            added += total;
            continue;
        }
        let mut piece: Option<usize> = if pi == 0 { cur } else { None };
        let mut whole = true;
        for (k, &len) in lengths.iter().enumerate() {
            let seg_start = added;
            let seg_end = added + len;
            added = seg_end;
            if seg_end < from {
                whole = false;
                continue;
            }
            if seg_start > to {
                whole = false;
                break;
            }
            let seg = segment_of(p, k);
            let mut cubic = seg;
            if from > seg_start || to < seg_end {
                whole = false;
                let t0 = if from > seg_start { cubic_t_at_length(&seg, from - seg_start, len) } else { 0.0 };
                let t1 = if to < seg_end { cubic_t_at_length(&seg, to - seg_start, len) } else { 1.0 };
                cubic = cubic_sub(&seg, t0, t1);
            }
            match piece {
                None => {
                    let mut np = path(false);
                    np.v.push([cubic[0], cubic[1]]);
                    np.i.push([cubic[0], cubic[1]]);
                    np.o.push([cubic[2], cubic[3]]);
                    out.push(np);
                    piece = Some(out.len() - 1);
                }
                Some(ix) => {
                    let last = out[ix].o.len() - 1;
                    out[ix].o[last] = [cubic[2], cubic[3]];
                }
            }
            let ix = piece.unwrap();
            out[ix].v.push([cubic[6], cubic[7]]);
            out[ix].i.push([cubic[4], cubic[5]]);
            out[ix].o.push([cubic[6], cubic[7]]);
        }
        if let Some(ix) = piece {
            let is_continue = had_continue && ix == 0;
            if whole && p.closed && !is_continue {
                // The whole contour survived: keep it closed, with its own vertices and tangents.
                out[ix] = p.clone();
            }
        }
        if added > to {
            break;
        }
    }
    // Drop zero-length pieces (a window ending exactly at a contour boundary would otherwise leave
    // a degenerate piece of the next contour, which round caps draw as a dot).
    let keep_first = had_continue;
    out.into_iter()
        .enumerate()
        .filter(|(i, q)| (keep_first && *i == 0) || (q.v.len() > 1 && uncached_total(q) > 1e-9))
        .map(|(_, q)| q)
        .collect()
}

/// Trim a group of shapes (lottie-web `TrimModifier` semantics). `shapes` must be in lottie-web's
/// order (the order a bottom-up traversal meets them); in "individually" mode the window runs
/// through them from the last entry to the first.
pub fn trim_shapes(shapes: &[ShapePaths], start_pct: f64, end_pct: f64, offset_deg: f64, individually: bool) -> Vec<ShapePaths> {
    let (s, e) = trim_window(start_pct, end_pct, offset_deg);
    if e == s {
        return shapes.iter().map(|_| Vec::new()).collect();
    }
    if (s == 0.0 && e == 1.0) || (s == 1.0 && e == 0.0) {
        return shapes.to_vec();
    }
    let measured: Vec<Measured<'_>> = shapes.iter().map(|p| measure(p)).collect();
    let total: f64 = measured.iter().map(|m| m.total).sum();
    let mut result: Vec<ShapePaths> = shapes.iter().map(|_| Vec::new()).collect();
    let mut before = 0.0;
    for idx in (0..measured.len()).rev() {
        let m = &measured[idx];
        let edges = if individually && measured.len() > 1 {
            let ed = shape_edges(s, e, m.total, before, total);
            before += m.total;
            ed
        } else {
            vec![(s, e)]
        };
        let mut out: Vec<Contour> = Vec::new();
        for (a, b) in edges {
            let windows: Vec<(f64, f64)> = if b <= 1.0 {
                vec![(m.total * a, m.total * b)]
            } else if a >= 1.0 {
                vec![(m.total * (a - 1.0), m.total * (b - 1.0))]
            } else {
                vec![(m.total * a, m.total), (0.0, m.total * (b - 1.0))]
            };
            let mut pieces = cut_shape(m, windows[0].0, windows[0].1, None);
            if windows[0].0 == windows[0].1 {
                continue;
            }
            if windows.len() > 1 {
                let last_closed = m.paths.last().is_some_and(|c| c.closed);
                if last_closed && !pieces.is_empty() {
                    let tail = pieces.pop().unwrap();
                    out.append(&mut pieces);
                    pieces = cut_shape(m, windows[1].0, windows[1].1, Some(tail));
                } else {
                    out.append(&mut pieces);
                    pieces = cut_shape(m, windows[1].0, windows[1].1, None);
                }
            }
            out.append(&mut pieces);
        }
        result[idx] = out;
    }
    result
}

// ─── Round corners ───────────────────────────────────────────────────────

/// lottie-web `RoundCornersModifier.processPath`: rounds every sharp vertex by `radius`.
pub fn round_corners(p: &Contour, radius: f64) -> Contour {
    let mut out = path(p.closed);
    let n = p.v.len();
    for k in 0..n {
        let v = p.v[k];
        let o = p.o[k];
        let ii = p.i[k];
        let sharp = v[0] == o[0] && v[1] == o[1] && v[0] == ii[0] && v[1] == ii[1];
        if !sharp {
            triple(&mut out, v[0], v[1], o[0], o[1], ii[0], ii[1]);
            continue;
        }
        if (k == 0 || k == n - 1) && !p.closed {
            triple(&mut out, v[0], v[1], o[0], o[1], ii[0], ii[1]);
            continue;
        }
        let mut closer = if k == 0 { p.v[n - 1] } else { p.v[k - 1] };
        let mut dist = (v[0] - closer[0]).hypot(v[1] - closer[1]);
        let mut perc = if dist != 0.0 { (dist / 2.0).min(radius) / dist } else { 0.0 };
        let mut vx = v[0] + (closer[0] - v[0]) * perc;
        let mut vy = v[1] - (v[1] - closer[1]) * perc;
        triple(&mut out, vx, vy, vx - (vx - v[0]) * KAPPA, vy - (vy - v[1]) * KAPPA, vx, vy);
        closer = if k == n - 1 { p.v[0] } else { p.v[k + 1] };
        dist = (v[0] - closer[0]).hypot(v[1] - closer[1]);
        perc = if dist != 0.0 { (dist / 2.0).min(radius) / dist } else { 0.0 };
        vx = v[0] + (closer[0] - v[0]) * perc;
        vy = v[1] + (closer[1] - v[1]) * perc;
        triple(&mut out, vx, vy, vx, vy, vx - (vx - v[0]) * KAPPA, vy - (vy - v[1]) * KAPPA);
    }
    out
}
