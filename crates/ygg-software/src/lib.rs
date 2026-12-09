//! The CPU backend: draws a [`ygg_scene::Scene`] with tiny-skia into an RGBA pixmap. It is the
//! reference that needs no GPU (CI, golden frames) and the second opinion the wgpu backend is
//! measured against. tiny-skia is a port of Skia, which is also what Chromium's Canvas 2D draws
//! with, so anti-aliasing and blending agree closely with the TypeScript player's pictures.

use tiny_skia as sk;
use ygg_scene::*;

/// Decoded picture assets, indexed like `Animation.images`.
#[derive(Default)]
pub struct Images(pub Vec<Option<sk::Pixmap>>, std::cell::RefCell<std::collections::HashMap<(usize, u32), std::rc::Rc<sk::Pixmap>>>);

impl Images {
    /// Decode the embedded PNG assets of an animation. Other formats and external files are left
    /// out (their layers draw nothing).
    pub fn from_animation(anim: &ygg_format::AnimationT) -> Images {
        Images(
            anim.images
                .iter()
                .flatten()
                .map(|a| a.data.as_deref().filter(|d| !d.is_empty()).and_then(|d| sk::Pixmap::decode_png(d).ok()))
                .collect(),
            Default::default(),
        )
    }

    /// How many times a picture of `natural_width` pixels drawn into a `w`-wide box under `m` is
    /// worth halving (the TS player's rule: only when shown at under half its size).
    pub fn level_for(m: &Affine, w: f64, natural_width: u32) -> u32 {
        let shown = (m.a * m.d - m.b * m.c).abs().sqrt() * w;
        let ratio = if shown > 0.0 { natural_width as f64 / shown } else { 1.0 };
        if ratio >= 2.0 { ratio.log2().floor() as u32 } else { 0 }
    }

    /// The picture at a shrink level (0 is the picture itself).
    pub fn picture(&self, index: usize, level: u32) -> Option<std::rc::Rc<sk::Pixmap>> {
        if level == 0 {
            return Some(std::rc::Rc::new(self.0.get(index)?.as_ref()?.clone()));
        }
        self.shrunk(index, level)
    }

    /// The picture halved `level` times (2x2 box average each time), made once and kept: a picture
    /// shown at under half its size is drawn from one of these instead of aliasing.
    pub fn shrunk(&self, index: usize, level: u32) -> Option<std::rc::Rc<sk::Pixmap>> {
        if let Some(p) = self.1.borrow().get(&(index, level)) {
            return Some(p.clone());
        }
        let prev: std::rc::Rc<sk::Pixmap> = if level == 1 {
            std::rc::Rc::new(self.0.get(index)?.as_ref()?.clone())
        } else {
            self.shrunk(index, level - 1)?
        };
        if prev.width() < 2 || prev.height() < 2 {
            return None;
        }
        let (w, h) = ((prev.width() as f32 / 2.0).round().max(1.0) as u32, (prev.height() as f32 / 2.0).round().max(1.0) as u32);
        let mut out = sk::Pixmap::new(w, h)?;
        let paint = sk::PixmapPaint { quality: sk::FilterQuality::Bilinear, ..Default::default() };
        out.draw_pixmap(0, 0, (*prev).as_ref(), &paint, sk::Transform::from_scale(w as f32 / prev.width() as f32, h as f32 / prev.height() as f32), None);
        let out = std::rc::Rc::new(out);
        self.1.borrow_mut().insert((index, level), out.clone());
        Some(out)
    }
}

/// Draw a scene. The result is premultiplied RGBA, transparent where nothing was drawn.
pub fn render(scene: &Scene, images: &Images) -> sk::Pixmap {
    let mut target = sk::Pixmap::new(scene.width.max(1), scene.height.max(1)).expect("pixmap size");
    draw_nodes(&mut target, &scene.nodes, images, None);
    target
}

fn blend_mode(b: Blend) -> sk::BlendMode {
    match b {
        Blend::Normal => sk::BlendMode::SourceOver,
        Blend::Multiply => sk::BlendMode::Multiply,
        Blend::Screen => sk::BlendMode::Screen,
        Blend::Overlay => sk::BlendMode::Overlay,
        Blend::Darken => sk::BlendMode::Darken,
        Blend::Lighten => sk::BlendMode::Lighten,
        Blend::ColorDodge => sk::BlendMode::ColorDodge,
        Blend::ColorBurn => sk::BlendMode::ColorBurn,
        Blend::HardLight => sk::BlendMode::HardLight,
        Blend::SoftLight => sk::BlendMode::SoftLight,
        Blend::Difference => sk::BlendMode::Difference,
        Blend::Exclusion => sk::BlendMode::Exclusion,
        Blend::Hue => sk::BlendMode::Hue,
        Blend::Saturation => sk::BlendMode::Saturation,
        Blend::Color => sk::BlendMode::Color,
        Blend::Luminosity => sk::BlendMode::Luminosity,
    }
}

fn ts(m: &Affine) -> sk::Transform {
    sk::Transform::from_row(m.a as f32, m.b as f32, m.c as f32, m.d as f32, m.e as f32, m.f as f32)
}

fn contour_path(pb: &mut sk::PathBuilder, c: &Contour) {
    let n = c.v.len();
    if n == 0 {
        return;
    }
    let p = |q: [f64; 2]| (q[0] as f32, q[1] as f32);
    let (x, y) = p(c.v[0]);
    pb.move_to(x, y);
    for k in 1..n {
        let (c1x, c1y) = p(c.o[k - 1]);
        let (c2x, c2y) = p(c.i[k]);
        let (vx, vy) = p(c.v[k]);
        pb.cubic_to(c1x, c1y, c2x, c2y, vx, vy);
    }
    if c.closed {
        let (c1x, c1y) = p(c.o[n - 1]);
        let (c2x, c2y) = p(c.i[0]);
        pb.cubic_to(c1x, c1y, c2x, c2y, x, y);
        pb.close();
    }
}

fn build_path(contours: &[Contour]) -> Option<sk::Path> {
    let mut pb = sk::PathBuilder::new();
    for c in contours {
        contour_path(&mut pb, c);
    }
    pb.finish()
}

fn gradient_stops(stops: &[Stop], alpha: f32) -> Vec<sk::GradientStop> {
    stops
        .iter()
        .map(|s| sk::GradientStop::new(s.position, sk::Color::from_rgba(s.rgba[0], s.rgba[1], s.rgba[2], (s.rgba[3] * alpha).clamp(0.0, 1.0)).unwrap_or(sk::Color::TRANSPARENT)))
        .collect()
}

fn make_paint<'a>(paint: &Paint, alpha: f32, blend: Blend) -> Option<sk::Paint<'a>> {
    let mut p = sk::Paint { anti_alias: true, blend_mode: blend_mode(blend), ..Default::default() };
    match paint {
        Paint::Solid([r, g, b]) => p.set_color_rgba8(*r, *g, *b, (alpha.clamp(0.0, 1.0) * 255.0).round() as u8),
        Paint::Linear { from, to, stops } => {
            p.shader = sk::LinearGradient::new(
                sk::Point::from_xy(from[0] as f32, from[1] as f32),
                sk::Point::from_xy(to[0] as f32, to[1] as f32),
                gradient_stops(stops, alpha),
                sk::SpreadMode::Pad,
                sk::Transform::identity(),
            )?;
        }
        Paint::Radial { focal, center, radius, stops } => {
            p.shader = sk::RadialGradient::new(
                sk::Point::from_xy(focal[0] as f32, focal[1] as f32),
                0.0,
                sk::Point::from_xy(center[0] as f32, center[1] as f32),
                *radius as f32,
                gradient_stops(stops, alpha),
                sk::SpreadMode::Pad,
                sk::Transform::identity(),
            )?;
        }
    }
    Some(p)
}

fn stroke_of(s: &StrokeStyle) -> sk::Stroke {
    let mut st = sk::Stroke {
        width: s.width as f32,
        // Canvas 2D's default miter limit is 10; tiny-skia's is 4.
        miter_limit: s.miter_limit.unwrap_or(10.0) as f32,
        line_cap: match s.cap {
            Cap::Butt => sk::LineCap::Butt,
            Cap::Round => sk::LineCap::Round,
            Cap::Square => sk::LineCap::Square,
        },
        line_join: match s.join {
            Join::Miter => sk::LineJoin::Miter,
            Join::Round => sk::LineJoin::Round,
            Join::Bevel => sk::LineJoin::Bevel,
        },
        dash: None,
    };
    if let Some((array, offset)) = &s.dash {
        // Canvas repeats an odd-length pattern to make it even.
        let mut a: Vec<f32> = array.iter().map(|v| *v as f32).collect();
        if a.len() % 2 == 1 {
            a.extend_from_within(..);
        }
        st.dash = sk::StrokeDash::new(a, *offset as f32);
    }
    st
}

/// Draw nodes onto `target`, restricted to `clip` when given.
fn draw_nodes(target: &mut sk::Pixmap, nodes: &[Node], images: &Images, clip: Option<&sk::Mask>) {
    for node in nodes {
        match node {
            Node::Draw(d) => draw(target, d, images, clip),
            Node::Clip(c) => {
                let (w, h) = (target.width(), target.height());
                let mut mask = match clip {
                    Some(m) => m.clone(),
                    None => {
                        let mut m = sk::Mask::new(w, h).unwrap();
                        m.data_mut().fill(255);
                        m
                    }
                };
                match build_path(&c.contours) {
                    Some(path) => {
                        // Intersect with the clip path (non-zero, anti-aliased), like ctx.clip().
                        mask.intersect_path(&path, sk::FillRule::Winding, true, ts(&c.transform));
                        draw_nodes(target, &c.body, images, Some(&mask));
                    }
                    None => {} // an empty clip shows nothing
                }
            }
            Node::Isolated(iso) => draw_isolated(target, iso, images, clip),
            Node::Slot(_) => {} // the host's to fill
            Node::Plane(p) => draw_plane(target, p, images, clip),
        }
    }
}

/// The body drawn flat, then warped: each target pixel averages four bilinear samples of the flat picture.
fn draw_plane(target: &mut sk::Pixmap, plane: &Plane, images: &Images, clip: Option<&sk::Mask>) {
    let mut flat = sk::Pixmap::new(target.width(), target.height()).expect("pixmap size");
    draw_nodes(&mut flat, &plane.body, images, None);
    let (w, h) = (plane.width.min(flat.width()) as f64, plane.height.min(flat.height()) as f64);
    let corners = space::project_rect(&plane.matrix, 0.0, 0.0, w, h);
    let Some(back) = space::invert3(&plane.matrix) else { return };
    if corners.is_empty() {
        return;
    }
    let (tw, th, fw) = (target.width() as usize, target.height() as usize, flat.width() as usize);
    let edge = |axis: usize, most: usize, f: fn(f64, f64) -> f64, start: f64| corners.iter().map(|c| c[axis]).fold(start, f).clamp(0.0, most as f64);
    let (x0, y0) = (edge(0, tw, f64::min, f64::INFINITY).floor() as usize, edge(1, th, f64::min, f64::INFINITY).floor() as usize);
    let (x1, y1) = (edge(0, tw, f64::max, f64::NEG_INFINITY).ceil() as usize, edge(1, th, f64::max, f64::NEG_INFINITY).ceil() as usize);
    let src = flat.data();
    let texel = |x: i64, y: i64, c: usize| -> f64 {
        if x < 0 || y < 0 || x >= w as i64 || y >= h as i64 { 0.0 } else { src[(y as usize * fw + x as usize) * 4 + c] as f64 }
    };
    let dst = target.data_mut();
    for y in y0..y1 {
        for x in x0..x1 {
            let cover = clip.map_or(1.0, |m| m.data()[y * tw + x] as f64 / 255.0);
            if cover == 0.0 {
                continue;
            }
            let mut sum = [0.0f64; 4];
            for [ox, oy] in [[0.125, 0.375], [0.625, 0.125], [0.375, 0.875], [0.875, 0.625]] {
                let (px, py) = (x as f64 + ox, y as f64 + oy);
                let q = [back[0] * px + back[1] * py + back[2], back[3] * px + back[4] * py + back[5], back[6] * px + back[7] * py + back[8]];
                // Behind the viewer.
                if q[2] <= 0.0 {
                    continue;
                }
                let (u, v) = (q[0] / q[2] - 0.5, q[1] / q[2] - 0.5);
                if u < -1.0 || v < -1.0 || u > w || v > h {
                    continue;
                }
                let (iu, iv) = (u.floor() as i64, v.floor() as i64);
                let (fu, fv) = (u - u.floor(), v - v.floor());
                for (c, total) in sum.iter_mut().enumerate() {
                    let top = texel(iu, iv, c) * (1.0 - fu) + texel(iu + 1, iv, c) * fu;
                    let bottom = texel(iu, iv + 1, c) * (1.0 - fu) + texel(iu + 1, iv + 1, c) * fu;
                    *total += top * (1.0 - fv) + bottom * fv;
                }
            }
            let source = sum.map(|v| v * 0.25 * cover);
            let at = (y * tw + x) * 4;
            let keep = 1.0 - source[3] / 255.0;
            for c in 0..4 {
                dst[at + c] = (source[c] + dst[at + c] as f64 * keep).round().min(255.0) as u8;
            }
        }
    }
}

fn draw(target: &mut sk::Pixmap, d: &Draw, images: &Images, clip: Option<&sk::Mask>) {
    let transform = ts(&d.transform);
    match &d.shape {
        Shape::Fill { contours, rule } => {
            let (Some(path), Some(paint)) = (build_path(contours), make_paint(&d.paint, d.alpha, d.blend)) else { return };
            let rule = if *rule == FillRule::EvenOdd { sk::FillRule::EvenOdd } else { sk::FillRule::Winding };
            target.fill_path(&path, &paint, rule, transform, clip);
        }
        Shape::Stroke { contours, style } => {
            let (Some(path), Some(paint)) = (build_path(contours), make_paint(&d.paint, d.alpha, d.blend)) else { return };
            target.stroke_path(&path, &paint, &stroke_of(style), transform, clip);
        }
        Shape::Rect { w, h } => {
            let Some(paint) = make_paint(&d.paint, d.alpha, d.blend) else { return };
            if let Some(r) = sk::Rect::from_xywh(0.0, 0.0, *w as f32, *h as f32) {
                target.fill_rect(r, &paint, transform, clip);
            }
        }
        Shape::Image { index, w, h } => {
            let Some(Some(full)) = images.0.get(*index) else { return };
            // Shown at under half the picture's own size: draw from a shrunk copy (as the TS player does).
            let m = &d.transform;
            let shown = (m.a * m.d - m.b * m.c).abs().sqrt() * *w;
            let ratio = if shown > 0.0 { full.width() as f64 / shown } else { 1.0 };
            let level = if ratio >= 2.0 { ratio.log2().floor() as u32 } else { 0 };
            let small = if level >= 1 { images.shrunk(*index, level) } else { None };
            let img: &sk::Pixmap = small.as_deref().unwrap_or(full);
            let Some(r) = sk::Rect::from_xywh(0.0, 0.0, *w as f32, *h as f32) else { return };
            let pattern_ts = sk::Transform::from_scale(*w as f32 / img.width() as f32, *h as f32 / img.height() as f32);
            let paint = sk::Paint {
                shader: sk::Pattern::new(img.as_ref(), sk::SpreadMode::Pad, sk::FilterQuality::Bilinear, d.alpha.clamp(0.0, 1.0), pattern_ts),
                blend_mode: blend_mode(d.blend),
                anti_alias: true,
                ..Default::default()
            };
            target.fill_rect(r, &paint, transform, clip);
        }
    }
}

/// A layer on its own: content at full opacity, then masks, then matte, then composited once.
fn draw_isolated(target: &mut sk::Pixmap, iso: &Isolated, images: &Images, clip: Option<&sk::Mask>) {
    if !iso.filters.is_empty() {
        // Filters take in what lies just outside the picture: draw on a surface grown by their reach.
        let pad = iso.filters.iter().map(Filter::reach).sum::<f32>().ceil() as u32;
        let mut node = Node::Isolated(iso.clone());
        if pad > 0 && translate(std::slice::from_mut(&mut node), pad as f64, pad as f64) {
            let Node::Isolated(moved) = node else { unreachable!() };
            let mut buf = sk::Pixmap::new(target.width() + 2 * pad, target.height() + 2 * pad).unwrap();
            filtered_layer(&mut buf, &moved, images);
            let paint = sk::PixmapPaint { opacity: iso.opacity.clamp(0.0, 1.0), blend_mode: blend_mode(iso.blend), quality: sk::FilterQuality::Nearest };
            target.draw_pixmap(-(pad as i32), -(pad as i32), buf.as_ref(), &paint, sk::Transform::identity(), clip);
            return;
        }
    }
    let (w, h) = (target.width(), target.height());
    let mut buf = sk::Pixmap::new(w, h).unwrap();
    filtered_layer(&mut buf, iso, images);
    let paint = sk::PixmapPaint { opacity: iso.opacity.clamp(0.0, 1.0), blend_mode: blend_mode(iso.blend), quality: sk::FilterQuality::Nearest };
    target.draw_pixmap(0, 0, buf.as_ref(), &paint, sk::Transform::identity(), clip);
}

/// The layer on its own: content, masks, filters, matte (src/player/render.ts `flatten`).
fn filtered_layer(buf: &mut sk::Pixmap, iso: &Isolated, images: &Images) {
    draw_nodes(buf, &iso.body, images, None);
    if !iso.masks.is_empty() {
        apply_masks(buf, &iso.masks);
    }
    for f in &iso.filters {
        apply_filter(buf, f);
    }
    if let Some(m) = &iso.matte {
        apply_matte(buf, m, images);
    }
}

fn white() -> sk::Paint<'static> {
    let mut p = sk::Paint { anti_alias: true, ..Default::default() };
    p.set_color_rgba8(255, 255, 255, 255);
    p
}

/// After Effects mask stack: start empty (or full when the first mask subtracts / intersects),
/// then add / subtract / intersect / difference each mask's coverage at its opacity.
fn apply_masks(buf: &mut sk::Pixmap, masks: &[Mask]) {
    let (w, h) = (buf.width(), buf.height());
    let mut acc = sk::Pixmap::new(w, h).unwrap();
    if matches!(masks[0].mode, MaskMode::Subtract | MaskMode::Intersect) {
        acc.fill(sk::Color::WHITE);
    }
    for m in masks {
        let mut cov = sk::Pixmap::new(w, h).unwrap();
        if let Some(c) = &m.contour {
            if let Some(path) = build_path(std::slice::from_ref(c)) {
                cov.fill_path(&path, &white(), sk::FillRule::Winding, ts(&m.transform), None);
                if m.expansion != 0.0 {
                    // Grow by stroking the outline 2x wide; shrink by erasing that stroke.
                    let mut p = white();
                    if m.expansion < 0.0 {
                        p.blend_mode = sk::BlendMode::DestinationOut;
                    }
                    let stroke = sk::Stroke { width: (m.expansion.abs() * 2.0) as f32, line_join: sk::LineJoin::Round, miter_limit: 10.0, ..Default::default() };
                    cov.stroke_path(&path, &p, &stroke, ts(&m.transform), None);
                }
            }
        }
        if m.inverted {
            let mut p = white();
            p.blend_mode = sk::BlendMode::Xor;
            cov.fill_rect(sk::Rect::from_xywh(0.0, 0.0, w as f32, h as f32).unwrap(), &p, sk::Transform::identity(), None);
        }
        let op = match m.mode {
            MaskMode::Subtract => sk::BlendMode::DestinationOut,
            MaskMode::Intersect => sk::BlendMode::DestinationIn,
            MaskMode::Difference => sk::BlendMode::Xor,
            MaskMode::Add => sk::BlendMode::SourceOver,
        };
        let paint = sk::PixmapPaint { opacity: m.opacity.clamp(0.0, 1.0), blend_mode: op, quality: sk::FilterQuality::Nearest };
        acc.draw_pixmap(0, 0, cov.as_ref(), &paint, sk::Transform::identity(), None);
    }
    let paint = sk::PixmapPaint { opacity: 1.0, blend_mode: sk::BlendMode::DestinationIn, quality: sk::FilterQuality::Nearest };
    buf.draw_pixmap(0, 0, acc.as_ref(), &paint, sk::Transform::identity(), None);
}

fn apply_matte(buf: &mut sk::Pixmap, matte: &Matte, images: &Images) {
    let (w, h) = (buf.width(), buf.height());
    let mut m = sk::Pixmap::new(w, h).unwrap();
    draw_nodes(&mut m, &matte.source, images, None);
    if matches!(matte.kind, MatteKind::Luma | MatteKind::InvertedLuma) {
        // Luminance (BT.709 as SVG luminance masks) times the matte's alpha, kept as alpha only.
        let invert = matte.kind == MatteKind::InvertedLuma;
        for px in m.data_mut().chunks_exact_mut(4) {
            let a = px[3] as f32 / 255.0;
            // Premultiplied channels already carry the alpha factor, so luminance * alpha
            // needs the straight colour: divide back out.
            let (r, g, b) = if px[3] == 0 { (0.0, 0.0, 0.0) } else { (px[0] as f32 / a, px[1] as f32 / a, px[2] as f32 / a) };
            let mut lum = ((0.2125 * r + 0.7154 * g + 0.0721 * b) / 255.0) * a;
            if invert {
                lum = 1.0 - lum;
            }
            let v = (lum.clamp(0.0, 1.0) * 255.0).round() as u8;
            px.copy_from_slice(&[v, v, v, v]);
        }
    }
    let op = if matte.kind == MatteKind::InvertedAlpha { sk::BlendMode::DestinationOut } else { sk::BlendMode::DestinationIn };
    let paint = sk::PixmapPaint { opacity: 1.0, blend_mode: op, quality: sk::FilterQuality::Nearest };
    buf.draw_pixmap(0, 0, m.as_ref(), &paint, sk::Transform::identity(), None);
}

// ─── Filters (src/player/filters.ts) ─────────────────────────────────────

fn apply_filter(buf: &mut sk::Pixmap, f: &Filter) {
    let (w, h) = (buf.width() as usize, buf.height() as usize);
    match *f {
        Filter::Blur { sx, sy } => {
            // tiny-skia keeps premultiplied pixels: blur them as they are.
            let mut ch: Vec<Vec<f32>> = (0..4).map(|c| buf.data().iter().skip(c).step_by(4).map(|&v| v as f32).collect()).collect();
            for c in ch.iter_mut() {
                blur(c, w, h, sx, sy);
            }
            for (i, px) in buf.data_mut().chunks_exact_mut(4).enumerate() {
                let a = ch[3][i].round().clamp(0.0, 255.0);
                px[3] = a as u8;
                for c in 0..3 {
                    px[c] = ch[c][i].round().clamp(0.0, a) as u8;
                }
            }
        }
        Filter::Shadow { rgba, sigma, dx, dy } => {
            let mut alpha: Vec<f32> = buf.data().iter().skip(3).step_by(4).map(|&v| v as f32 / 255.0).collect();
            blur(&mut alpha, w, h, sigma, sigma);
            let (ox, oy) = (dx.round() as isize, dy.round() as isize);
            let mut shadow = sk::Pixmap::new(w as u32, h as u32).unwrap();
            for (i, px) in shadow.data_mut().chunks_exact_mut(4).enumerate() {
                let (x, y) = ((i % w) as isize - ox, (i / w) as isize - oy);
                if x < 0 || y < 0 || x >= w as isize || y >= h as isize {
                    continue;
                }
                let a = alpha[y as usize * w + x as usize] * rgba[3];
                px[3] = (a * 255.0).round().clamp(0.0, 255.0) as u8;
                for c in 0..3 {
                    px[c] = (rgba[c] * a * 255.0).round().clamp(0.0, px[3] as f32) as u8;
                }
            }
            shadow.draw_pixmap(0, 0, buf.as_ref(), &sk::PixmapPaint::default(), sk::Transform::identity(), None);
            *buf = shadow;
        }
    }
}

/// Three box passes per axis (Kovesi's widths), a close Gaussian; outside the picture is transparent.
fn blur(c: &mut [f32], w: usize, h: usize, sx: f32, sy: f32) {
    let mut tmp = vec![0f32; w.max(h)];
    if sx > 0.05 {
        for b in boxes_for(sx) {
            for y in 0..h {
                box_pass(c, &mut tmp, w, (b - 1) / 2, y * w, 1);
            }
        }
    }
    if sy > 0.05 {
        for b in boxes_for(sy) {
            for x in 0..w {
                box_pass(c, &mut tmp, h, (b - 1) / 2, x, w);
            }
        }
    }
}

fn boxes_for(sigma: f32) -> [usize; 3] {
    let s = sigma as f64;
    let ideal = ((12.0 * s * s) / 3.0 + 1.0).sqrt();
    let mut wl = ideal.floor() as i64;
    if wl % 2 == 0 {
        wl -= 1;
    }
    let wu = wl + 2;
    let m = ((12.0 * s * s - 3.0 * (wl * wl) as f64 - 12.0 * wl as f64 - 9.0) / (-4.0 * wl as f64 - 4.0)).round() as i64;
    let pick = |i: i64| (if i < m { wl } else { wu }).max(1) as usize;
    [pick(0), pick(1), pick(2)]
}

fn box_pass(c: &mut [f32], tmp: &mut [f32], len: usize, r: usize, base: usize, step: usize) {
    if r == 0 {
        return;
    }
    let norm = 1.0 / (2 * r + 1) as f32;
    let mut sum = 0f32;
    for i in 0..=r.min(len - 1) {
        sum += c[base + i * step];
    }
    for i in 0..len {
        tmp[i] = sum * norm;
        if i + r + 1 < len {
            sum += c[base + (i + r + 1) * step];
        }
        if i >= r {
            sum -= c[base + (i - r) * step];
        }
    }
    for (i, &t) in tmp[..len].iter().enumerate() {
        c[base + i * step] = t;
    }
}
