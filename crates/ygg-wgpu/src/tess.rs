//! CPU geometry for the GPU path: contours and strokes become polygons in device pixels. Fills
//! go to the stencil as triangle fans; strokes (and dashes) are expanded by tiny-skia's stroker
//! first and filled non-zero, so joins, caps, miter limits and dashes are the same as the CPU
//! backend's.

use tiny_skia as sk;
use ygg_scene::*;

/// Flattening tolerance in device pixels.
const TOLERANCE: f32 = 0.04;

pub type Polygon = Vec<[f32; 2]>;

fn cubic(out: &mut Polygon, p0: [f32; 2], p1: [f32; 2], p2: [f32; 2], p3: [f32; 2]) {
    let d1 = ((p0[0] - 2.0 * p1[0] + p2[0]).powi(2) + (p0[1] - 2.0 * p1[1] + p2[1]).powi(2)).sqrt();
    let d2 = ((p1[0] - 2.0 * p2[0] + p3[0]).powi(2) + (p1[1] - 2.0 * p2[1] + p3[1]).powi(2)).sqrt();
    let n = ((0.75 * d1.max(d2) / TOLERANCE).sqrt().ceil() as usize).clamp(1, 256);
    for k in 1..=n {
        let t = k as f32 / n as f32;
        let u = 1.0 - t;
        let (a, b, c, d) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
        out.push([a * p0[0] + b * p1[0] + c * p2[0] + d * p3[0], a * p0[1] + b * p1[1] + c * p2[1] + d * p3[1]]);
    }
}

/// Contours under `m`, flattened. Every contour is implicitly closed (a fill closes its subpaths).
pub fn flatten(contours: &[Contour], m: &Affine) -> Vec<Polygon> {
    let mut polys = Vec::new();
    for c in contours {
        let n = c.v.len();
        if n < 2 {
            continue;
        }
        let pt = |q: [f64; 2]| {
            let [x, y] = m.apply(q[0], q[1]);
            [x as f32, y as f32]
        };
        let mut poly = vec![pt(c.v[0])];
        let seg = |poly: &mut Polygon, a: usize, b: usize| cubic(poly, pt(c.v[a]), pt(c.o[a]), pt(c.i[b]), pt(c.v[b]));
        for k in 1..n {
            seg(&mut poly, k - 1, k);
        }
        if c.closed {
            seg(&mut poly, n - 1, 0);
        }
        polys.push(poly);
    }
    polys
}

fn sk_path(contours: &[Contour]) -> Option<sk::Path> {
    let mut pb = sk::PathBuilder::new();
    for c in contours {
        let n = c.v.len();
        if n == 0 {
            continue;
        }
        let p = |q: [f64; 2]| (q[0] as f32, q[1] as f32);
        let (x, y) = p(c.v[0]);
        pb.move_to(x, y);
        for k in 1..n {
            let (a, b) = p(c.o[k - 1]);
            let (cx, cy) = p(c.i[k]);
            let (vx, vy) = p(c.v[k]);
            pb.cubic_to(a, b, cx, cy, vx, vy);
        }
        if c.closed {
            let (a, b) = p(c.o[n - 1]);
            let (cx, cy) = p(c.i[0]);
            pb.cubic_to(a, b, cx, cy, x, y);
            pb.close();
        }
    }
    pb.finish()
}

fn flatten_sk(path: &sk::Path) -> Vec<Polygon> {
    let mut polys: Vec<Polygon> = Vec::new();
    let mut cur: Polygon = Vec::new();
    let mut last = [0.0f32; 2];
    let flush = |cur: &mut Polygon, polys: &mut Vec<Polygon>| {
        if cur.len() >= 2 {
            polys.push(std::mem::take(cur));
        } else {
            cur.clear();
        }
    };
    for seg in path.segments() {
        match seg {
            sk::PathSegment::MoveTo(p) => {
                flush(&mut cur, &mut polys);
                last = [p.x, p.y];
                cur.push(last);
            }
            sk::PathSegment::LineTo(p) => {
                last = [p.x, p.y];
                cur.push(last);
            }
            sk::PathSegment::QuadTo(c, p) => {
                // Elevate to a cubic.
                let c1 = [last[0] + 2.0 / 3.0 * (c.x - last[0]), last[1] + 2.0 / 3.0 * (c.y - last[1])];
                let c2 = [p.x + 2.0 / 3.0 * (c.x - p.x), p.y + 2.0 / 3.0 * (c.y - p.y)];
                cubic(&mut cur, last, c1, c2, [p.x, p.y]);
                last = [p.x, p.y];
            }
            sk::PathSegment::CubicTo(a, b, p) => {
                cubic(&mut cur, last, [a.x, a.y], [b.x, b.y], [p.x, p.y]);
                last = [p.x, p.y];
            }
            sk::PathSegment::Close => flush(&mut cur, &mut polys),
        }
    }
    flush(&mut cur, &mut polys);
    polys
}

/// A stroke's outline as polygons in device pixels, to be filled non-zero.
pub fn stroke(contours: &[Contour], style: &StrokeStyle, m: &Affine) -> Vec<Polygon> {
    let Some(path) = sk_path(contours) else { return Vec::new() };
    let res_scale = ((m.a * m.d - m.b * m.c).abs().sqrt() as f32).max(1e-3);
    let mut st = sk::Stroke {
        width: style.width as f32,
        miter_limit: style.miter_limit.unwrap_or(10.0) as f32,
        line_cap: match style.cap {
            Cap::Butt => sk::LineCap::Butt,
            Cap::Round => sk::LineCap::Round,
            Cap::Square => sk::LineCap::Square,
        },
        line_join: match style.join {
            Join::Miter => sk::LineJoin::Miter,
            Join::Round => sk::LineJoin::Round,
            Join::Bevel => sk::LineJoin::Bevel,
        },
        dash: None,
    };
    if let Some((array, offset)) = &style.dash {
        let mut a: Vec<f32> = array.iter().map(|v| *v as f32).collect();
        if a.len() % 2 == 1 {
            a.extend_from_within(..);
        }
        st.dash = sk::StrokeDash::new(a, *offset as f32);
    }
    // Dashing is a separate step in tiny-skia: split the path into dashes, then stroke those.
    let path = match st.dash.take() {
        Some(dash) => match path.dash(&dash, res_scale) {
            Some(p) => p,
            None => return Vec::new(),
        },
        None => path,
    };
    let Some(outline) = path.stroke(&st, res_scale) else { return Vec::new() };
    let ts = sk::Transform::from_row(m.a as f32, m.b as f32, m.c as f32, m.d as f32, m.e as f32, m.f as f32);
    match outline.transform(ts) {
        Some(p) => flatten_sk(&p),
        None => Vec::new(),
    }
}

pub fn rect(w: f64, h: f64, m: &Affine) -> Vec<Polygon> {
    let c = |x: f64, y: f64| {
        let [px, py] = m.apply(x, y);
        [px as f32, py as f32]
    };
    vec![vec![c(0.0, 0.0), c(w, 0.0), c(w, h), c(0.0, h)]]
}

/// A simple convex polygon: every turn goes the same way and the outline goes round once.
pub fn is_convex(p: &[[f32; 2]]) -> bool {
    // Points closer than this are the same point: flattened curves meet their neighbours with
    // slivers whose direction is only rounding noise.
    const NEAR: f32 = 0.01;
    let apart = |a: [f32; 2], b: [f32; 2]| (a[0] - b[0]).abs() + (a[1] - b[1]).abs() > NEAR;
    let mut pts: Vec<[f32; 2]> = Vec::with_capacity(p.len());
    for &q in p {
        if pts.last().is_none_or(|&l| apart(l, q)) {
            pts.push(q);
        }
    }
    while pts.len() > 1 && !apart(pts[0], pts[pts.len() - 1]) {
        pts.pop();
    }
    let n = pts.len();
    if n < 3 {
        return false;
    }
    let edge = |k: usize| [pts[(k + 1) % n][0] - pts[k % n][0], pts[(k + 1) % n][1] - pts[k % n][1]];
    let (mut sign, mut x_flips, mut last_x) = (0.0f32, 0, 0.0f32);
    for k in 0..n {
        let (e, f) = (edge(k), edge(k + 1));
        let cross = e[0] * f[1] - e[1] * f[0];
        // Near-straight joints have no reliable direction.
        if cross.abs() > 2e-3 * (e[0].hypot(e[1]) * f[0].hypot(f[1])) {
            if sign != 0.0 && cross.signum() != sign {
                return false;
            }
            sign = cross.signum();
        } else if e[0] * f[0] + e[1] * f[1] < 0.0 {
            return false; // doubles back on itself
        }
        if e[0].abs() > NEAR {
            if last_x != 0.0 && e[0].signum() != last_x {
                x_flips += 1;
            }
            last_x = e[0].signum();
        }
    }
    // A single loop reverses its x direction at most twice; a spiral or star reverses more.
    sign != 0.0 && x_flips <= 2
}

/// Triangle fans (one vertex triple per triangle) plus the bounding box of all polygons.
pub fn fan(polys: &[Polygon]) -> Option<(Vec<[f32; 2]>, [f32; 4])> {
    let mut tris = Vec::new();
    let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for p in polys {
        for q in p {
            if !q[0].is_finite() || !q[1].is_finite() {
                return None;
            }
            x0 = x0.min(q[0]);
            y0 = y0.min(q[1]);
            x1 = x1.max(q[0]);
            y1 = y1.max(q[1]);
        }
        for k in 1..p.len().saturating_sub(1) {
            tris.extend_from_slice(&[p[0], p[k], p[k + 1]]);
        }
    }
    if tris.is_empty() {
        return None;
    }
    Some((tris, [x0, y0, x1, y1]))
}

#[cfg(test)]
mod tests {
    use super::is_convex;

    fn ring(n: usize, turns: f32) -> Vec<[f32; 2]> {
        (0..n).map(|k| { let a = k as f32 / n as f32 * std::f32::consts::TAU * turns; [100.0 * a.cos(), 100.0 * a.sin()] }).collect()
    }

    #[test]
    fn convexity() {
        assert!(is_convex(&ring(64, 1.0)));
        assert!(is_convex(&[[0.0, 0.0], [10.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0], [0.0, 0.0]]));
        assert!(!is_convex(&[[0.0, 0.0], [10.0, 0.0], [5.0, 3.0], [10.0, 10.0], [0.0, 10.0]]));
        assert!(!is_convex(&[[0.0, 0.0], [10.0, 10.0], [10.0, 0.0], [0.0, 10.0]]), "bow tie");
        assert!(!is_convex(&ring(64, 2.0)), "goes round twice");
        let star: Vec<[f32; 2]> = [0usize, 2, 4, 1, 3].iter().map(|&k| ring(5, 1.0)[k]).collect();
        assert!(!is_convex(&star), "pentagram");
    }
}
