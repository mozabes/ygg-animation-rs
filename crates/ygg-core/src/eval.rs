//! Layers, shapes, masks, mattes and precomps resolved into scene nodes. The structure follows
//! `render.ts` function for function (`render_comp`, `render_layer`, `walk`, `draw_style`, ...) so
//! the two can be read side by side.

use crate::geometry::*;
use crate::properties::*;
use crate::space::*;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use ygg_format::*;
use ygg_scene as sc;
use ygg_scene::space::{affine_of, from_affine, magnification, mul3, mul4, project_rect, Camera, Mat3, Mat4, IDENTITY3};
use ygg_scene::{Affine, Contour, Node, Paint, Scene};

const DEG: f64 = std::f64::consts::PI / 180.0;

/// What to draw: the animation, the frame size in device pixels, and the matrix that maps
/// composition space to them.
pub struct Frame<'a> {
    pub anim: &'a AnimationT,
    pub width: u32,
    pub height: u32,
    pub base: Affine,
}

impl<'a> Frame<'a> {
    /// `contain`-style fit of the composition into `width` x `height`, centred.
    pub fn fitted(anim: &'a AnimationT, width: u32, height: u32) -> Self {
        let (aw, ah) = (anim.width as f64, anim.height as f64);
        let s = (width as f64 / aw).min(height as f64 / ah);
        let base = Affine::IDENTITY.translate((width as f64 - aw * s) / 2.0, (height as f64 - ah * s) / 2.0).scale(s, s);
        Frame { anim, width, height, base }
    }
}

/// Evaluate `frame` of the animation into a scene.
pub fn evaluate(f: &Frame<'_>, frame: f64) -> Scene {
    let ev = Eval { anim: f.anim, width: f.width, height: f.height };
    let mut nodes = Vec::new();
    let root = Inside { base: f.base, size: (f.anim.width as f64, f.anim.height as f64), path: String::new(), to_picture: IDENTITY3, outer: None, camera: None };
    ev.render_comp(&mut nodes, root, f.anim.layers.as_deref().unwrap_or(&[]), frame, 1.0);
    Scene { width: f.width, height: f.height, nodes }
}

struct Eval<'a> {
    anim: &'a AnimationT,
    /// The picture's size, which is also every surface's.
    width: u32,
    height: u32,
}

/// What a composition is drawn into.
struct Inside {
    base: Affine,
    /// The composition's own size, which its camera is centred on.
    size: (f64, f64),
    /// The precomp layers it is inside, as the start of a slot's path ("left/").
    path: String,
    /// The surface `base` leads to, to the finished picture.
    to_picture: Mat3,
    /// The precomp layers it is inside, as one model matrix. `None` for the root.
    outer: Option<Mat4>,
    camera: Option<Camera>,
}

// ─── Transforms ──────────────────────────────────────────────────────────

/// Transform matrix: translate(position) rotate skew scale translate(-anchor).
pub fn transform_matrix(t: Option<&TransformT>, frame: f64, extra_rotation: f64) -> Affine {
    let Some(t) = t else { return Affine::IDENTITY };
    let [ax, ay] = resolve_vector(&t.anchor, frame, [0.0, 0.0]);
    let (px, py) = if t.split_position {
        (resolve_scalar(&t.position_x, frame, 0.0), resolve_scalar(&t.position_y, frame, 0.0))
    } else {
        let p = resolve_vector(&t.position, frame, [0.0, 0.0]);
        (p[0], p[1])
    };
    let [sx, sy] = resolve_vector(&t.scale, frame, [100.0, 100.0]);
    let r = resolve_scalar(&t.rotation, frame, 0.0) * DEG + extra_rotation;
    let sk = resolve_scalar(&t.skew, frame, 0.0) * DEG;
    let sa = resolve_scalar(&t.skew_axis, frame, 0.0) * DEG;
    Affine::IDENTITY.translate(px, py).rotate(r).skew_from_axis(sk, sa).scale(sx / 100.0, sy / 100.0).translate(-ax, -ay)
}

fn opacity_of(t: Option<&TransformT>, frame: f64) -> f64 {
    match t {
        Some(t) => resolve_scalar(&t.opacity, frame, 100.0) / 100.0,
        None => 1.0,
    }
}

// ─── Compositions and layers ─────────────────────────────────────────────

struct Comp<'a> {
    layers: &'a [LayerT],
    by_index: HashMap<i32, &'a LayerT>,
    base: Affine,
    frame: f64,
    worlds: RefCell<HashMap<*const LayerT, Affine>>,
    inside: Inside,
    models: RefCell<HashMap<*const LayerT, Mat4>>,
    camera: OnceCell<Camera>,
    /// While a tilted layer is drawn flat: that flat surface to the finished picture.
    flat: Cell<Option<Mat3>>,
}

/// The turn "auto orient" adds along the motion path.
fn orient_angle(layer: &LayerT, frame: f64) -> f64 {
    match layer.transform.as_deref() {
        Some(t) if layer.auto_orient && !t.split_position => motion_angle(&t.position, frame).unwrap_or(0.0),
        _ => 0.0,
    }
}

fn layer_local(layer: &LayerT, frame: f64) -> Affine {
    transform_matrix(layer.transform.as_deref(), frame, orient_angle(layer, frame))
}

// ─── Depth ───────────────────────────────────────────────────────────────

fn parent_of<'a>(comp: &Comp<'a>, layer: &LayerT) -> Option<&'a LayerT> {
    if layer.parent_index < 0 {
        return None;
    }
    comp.by_index.get(&layer.parent_index).copied().filter(|p| !std::ptr::eq(*p, layer))
}

/// Layer space to composition space in three dimensions, including the parent chain.
fn model_of(comp: &Comp<'_>, layer: &LayerT, depth: u32) -> Mat4 {
    if let Some(m) = comp.models.borrow().get(&(layer as *const _)) {
        return *m;
    }
    let own = local_matrix(layer.transform.as_deref(), comp.frame, orient_angle(layer, comp.frame));
    let model = match parent_of(comp, layer) {
        Some(p) if depth < 64 => mul4(&model_of(comp, p, depth + 1), &own),
        _ => own,
    };
    comp.models.borrow_mut().insert(layer as *const _, model);
    model
}

fn showing(layer: &LayerT, frame: f64) -> bool {
    !layer.hidden && frame >= layer.in_point as f64 && frame < layer.out_point as f64
}

/// The first camera layer that is showing, else the default view.
fn comp_camera(comp: &Comp<'_>) -> Camera {
    *comp.camera.get_or_init(|| {
        let (width, height) = comp.inside.size;
        let found = comp.layers.iter().find(|l| matches!(l.content, LayerContentT::CameraLayer(_)) && showing(l, comp.frame));
        let Some(layer) = found else { return default_camera(width, height) };
        let LayerContentT::CameraLayer(camera) = &layer.content else { return default_camera(width, height) };
        let mut parents = Vec::new();
        let mut next = parent_of(comp, layer);
        while let Some(p) = next.filter(|_| parents.len() < 64) {
            parents.push(p.transform.as_deref());
            next = parent_of(comp, p);
        }
        camera_at(camera, layer.transform.as_deref(), &parents, comp.frame, width, height)
    })
}

/// Layers that neither paint nor stand between 3D layers.
fn ignored_by_depth(l: &LayerT) -> bool {
    l.hidden || l.is_matte_source || matches!(l.content, LayerContentT::NullLayer(_) | LayerContentT::CameraLayer(_))
}

/// The order the layers paint in: bottom of the list first, except that a run of neighbouring 3D layers
/// paints farthest first (ties keep list order).
fn paint_order<'a>(comp: &Comp<'a>) -> Vec<&'a LayerT> {
    fn flush<'a>(run: &mut Vec<(f64, &'a LayerT)>, out: &mut Vec<&'a LayerT>) {
        run.sort_by(|a, b| a.0.total_cmp(&b.0));
        out.extend(run.drain(..).map(|(_, l)| l));
    }
    let (mut out, mut run) = (Vec::new(), Vec::new());
    for layer in comp.layers.iter().rev() {
        if ignored_by_depth(layer) {
            continue;
        }
        if layer.three_d {
            run.push((depth_of(&comp_camera(comp), &model_of(comp, layer, 0), anchor_of(layer.transform.as_deref(), comp.frame)), layer));
        } else {
            flush(&mut run, &mut out);
            out.push(layer);
        }
    }
    flush(&mut run, &mut out);
    out
}

/// A 3D layer's space to the surface `comp` is drawn on.
fn plane_of(comp: &Comp<'_>, layer: &LayerT) -> Mat3 {
    plane_matrix(&comp.inside.base, &comp_camera(comp), &model_of(comp, layer, 0))
}

/// How far from a layer's origin its content might sit.
fn reach_of(comp: &Comp<'_>) -> f64 {
    4.0 * comp.inside.size.0.max(comp.inside.size.1)
}

/// Where a layer is: on this surface, on the finished picture, and in the root composition's space.
fn placement(comp: &Comp<'_>, layer: &LayerT) -> (Mat3, Mat3, Mat4, Option<Camera>) {
    let on_surface = if layer.three_d { plane_of(comp, layer) } else { from_affine(&layer_world(comp, layer, 0)) };
    let to_picture = comp.flat.get().unwrap_or(comp.inside.to_picture);
    let own = if layer.three_d {
        model_of(comp, layer, 0)
    } else {
        from_2d(&comp.inside.base.invert().map_or(Affine::IDENTITY, |u| u.mul(&layer_world(comp, layer, 0))))
    };
    let (model, camera) = match &comp.inside.outer {
        // What is inside a precomp lies on its plane.
        Some(outer) => {
            let mut flat = own;
            flat[8..12].copy_from_slice(&[0.0, 0.0, 1.0, 0.0]);
            (mul4(outer, &flat), comp.inside.camera)
        }
        None => (own, layer.three_d.then(|| comp_camera(comp))),
    };
    (on_surface, mul3(&to_picture, &on_surface), model, camera)
}

fn layer_world(comp: &Comp<'_>, layer: &LayerT, depth: u32) -> Affine {
    if let Some(w) = comp.worlds.borrow().get(&(layer as *const _)) {
        return *w;
    }
    let parent = if layer.parent_index >= 0 && depth < 64 { comp.by_index.get(&layer.parent_index).copied() } else { None };
    let outer = match parent {
        Some(p) if !std::ptr::eq(p, layer) => layer_world(comp, p, depth + 1),
        _ => comp.base,
    };
    let world = outer.mul(&layer_local(layer, comp.frame));
    comp.worlds.borrow_mut().insert(layer as *const _, world);
    world
}

fn blend_of(bm: BlendMode) -> sc::Blend {
    match bm {
        BlendMode::Multiply => sc::Blend::Multiply,
        BlendMode::Screen => sc::Blend::Screen,
        BlendMode::Overlay => sc::Blend::Overlay,
        BlendMode::Darken => sc::Blend::Darken,
        BlendMode::Lighten => sc::Blend::Lighten,
        BlendMode::ColorDodge => sc::Blend::ColorDodge,
        BlendMode::ColorBurn => sc::Blend::ColorBurn,
        BlendMode::HardLight => sc::Blend::HardLight,
        BlendMode::SoftLight => sc::Blend::SoftLight,
        BlendMode::Difference => sc::Blend::Difference,
        BlendMode::Exclusion => sc::Blend::Exclusion,
        BlendMode::Hue => sc::Blend::Hue,
        BlendMode::Saturation => sc::Blend::Saturation,
        BlendMode::Color => sc::Blend::Color,
        BlendMode::Luminosity => sc::Blend::Luminosity,
        _ => sc::Blend::Normal,
    }
}

/// A layer's `id`, or its `name` when that is empty (layers.ts `slotKey`).
fn slot_key(layer: &LayerT) -> &str {
    layer.id.as_deref().filter(|s| !s.is_empty()).or(layer.name.as_deref()).unwrap_or("")
}

fn drawn_masks(layer: &LayerT) -> Vec<&MaskT> {
    layer.masks.iter().flatten().filter(|m| m.mode != MaskMode::None).collect()
}

fn is_shape_layer(layer: &LayerT) -> bool {
    matches!(layer.content, LayerContentT::ShapeLayer(_))
}

fn shapes_of(layer: &LayerT) -> &[ShapeT] {
    match &layer.content {
        LayerContentT::ShapeLayer(s) => s.shapes.as_deref().unwrap_or(&[]),
        _ => &[],
    }
}

impl<'a> Eval<'a> {
    fn render_comp(&self, out: &mut Vec<Node>, inside: Inside, layers: &'a [LayerT], frame: f64, alpha: f64) {
        let comp = Comp {
            layers,
            by_index: layers.iter().map(|l| (l.index, l)).collect(),
            base: inside.base,
            frame,
            worlds: RefCell::new(HashMap::new()),
            inside,
            models: RefCell::new(HashMap::new()),
            camera: OnceCell::new(),
            flat: Cell::new(None),
        };
        for layer in paint_order(&comp) {
            self.render_layer(out, &comp, layer, alpha, false);
        }
    }

    fn render_layer(&self, out: &mut Vec<Node>, comp: &Comp<'a>, layer: &'a LayerT, alpha: f64, forced: bool) {
        let frame = comp.frame;
        if layer.hidden {
            return;
        }
        if frame < layer.in_point as f64 || frame >= layer.out_point as f64 {
            return;
        }
        if layer.is_matte_source && !forced {
            return;
        }
        if matches!(layer.content, LayerContentT::NullLayer(_) | LayerContentT::CameraLayer(_)) {
            return;
        }
        if let LayerContentT::SlotLayer(slot) = &layer.content {
            let opacity = (alpha * opacity_of(layer.transform.as_deref(), frame)).min(1.0);
            // A matte source is never shown, so neither is a slot reached through one.
            if !forced && opacity > 0.0 {
                let name = slot_key(layer).to_string();
                let (target_matrix, matrix, model, camera) = placement(comp, layer);
                out.push(Node::Slot(sc::Slot {
                    kind: if slot.kind == SlotKind::Gpu { sc::SlotKind::Gpu } else { sc::SlotKind::Element },
                    time: frame / self.anim.frame_rate as f64,
                    path: format!("{}{name}", comp.inside.path),
                    name,
                    width: slot.width as f64,
                    height: slot.height as f64,
                    matrix,
                    target_matrix,
                    model,
                    camera,
                    opacity: opacity as f32,
                }));
            }
            return;
        }
        // Text layers are not evaluated yet (see the crate docs): they draw nothing.
        if matches!(layer.content, LayerContentT::TextLayer(_)) {
            return;
        }
        let opacity = alpha * opacity_of(layer.transform.as_deref(), frame);
        if opacity <= 0.0 {
            return;
        }
        let world = if layer.three_d {
            let plane = plane_of(comp, layer);
            match affine_of(&plane, reach_of(comp)) {
                Some(world) => world,
                None => return self.render_plane(out, comp, layer, &plane, opacity.min(1.0)),
            }
        } else {
            layer_world(comp, layer, 0)
        };
        let masks = drawn_masks(layer);
        let has_masks = !masks.is_empty();
        let has_matte = layer.matte_type != MatteType::None;
        let filters = device_filters(layer, world, frame);
        let filtered = !filters.is_empty();
        let op = blend_of(layer.blend_mode);
        let shapes = if is_shape_layer(layer) { Some(build_shapes(shapes_of(layer), frame)) } else { None };

        // Partial opacity only needs the layer flattened first when two paints can overlap.
        if !has_masks && !has_matte && !filtered && (opacity >= 1.0 || paint_count(layer, shapes.as_ref()) <= 1) {
            self.draw_content(out, comp, layer, world, opacity.min(1.0), op, shapes.as_ref());
            return;
        }
        // One plain mask on a layer that makes a single paint: clip to the outline and draw.
        if has_masks && !has_matte && !filtered && masks.len() == 1 && paint_count(layer, shapes.as_ref()) <= 1 {
            match mask_outline(masks[0], frame) {
                MaskClip::Nothing => return,
                MaskClip::Outline(clip) => {
                    let mut body = Vec::new();
                    self.draw_content(&mut body, comp, layer, world, opacity.min(1.0), op, shapes.as_ref());
                    out.push(Node::Clip(sc::Clip { transform: world, contours: vec![clip], body }));
                    return;
                }
                MaskClip::NotApplicable => {}
            }
        }
        // Composite the layer on its own: content at full opacity, then masks, matte, opacity.
        let mut body = Vec::new();
        self.draw_content(&mut body, comp, layer, world, 1.0, sc::Blend::Normal, shapes.as_ref());
        let scene_masks = masks.iter().map(|m| scene_mask(m, world, frame)).collect();
        let matte = if has_matte { Some(self.scene_matte(comp, layer)) } else { None };
        out.push(Node::Isolated(sc::Isolated { opacity: opacity as f32, blend: op, body, masks: scene_masks, filters, matte }));
    }

    /// A tilted 3D layer: drawn flat with its masks, warped into place, then matted and composited.
    fn render_plane(&self, out: &mut Vec<Node>, comp: &Comp<'a>, layer: &'a LayerT, h: &Mat3, opacity: f64) {
        let frame = comp.frame;
        let shapes = if is_shape_layer(layer) { Some(build_shapes(shapes_of(layer), frame)) } else { None };
        let Some([x, y, w, hgt]) = self.local_bounds(comp, layer, shapes.as_ref()) else { return };
        if project_rect(h, x, y, w, hgt).is_empty() {
            return;
        }
        // Sharp where the warp enlarges it most, within a surface's size.
        let scale = magnification(h, x, y, w, hgt).clamp(1.0 / 16.0, 8.0).min(self.width as f64 / w).min(self.height as f64 / hgt);
        let flat = Affine::IDENTITY.scale(scale, scale).translate(-x, -y);
        let matrix = mul3(h, &[1.0 / scale, 0.0, x, 0.0, 1.0 / scale, y, 0.0, 0.0, 1.0]);
        comp.flat.set(Some(mul3(&comp.inside.to_picture, &matrix)));
        let mut body = Vec::new();
        self.draw_content(&mut body, comp, layer, flat, 1.0, sc::Blend::Normal, shapes.as_ref());
        comp.flat.set(None);
        let masks = drawn_masks(layer);
        if !masks.is_empty() {
            let masks = masks.iter().map(|m| scene_mask(m, flat, frame)).collect();
            body = vec![Node::Isolated(sc::Isolated { opacity: 1.0, blend: sc::Blend::Normal, body, masks, filters: Vec::new(), matte: None })];
        }
        let size = |v: f64, most: u32| ((v * scale).ceil() as u32).clamp(1, most);
        let plane = Node::Plane(sc::Plane { width: size(w, self.width), height: size(hgt, self.height), matrix, body });
        let blend = blend_of(layer.blend_mode);
        let matte = (layer.matte_type != MatteType::None).then(|| self.scene_matte(comp, layer));
        if opacity >= 1.0 && blend == sc::Blend::Normal && matte.is_none() {
            out.push(plane);
        } else {
            out.push(Node::Isolated(sc::Isolated { opacity: opacity as f32, blend, body: vec![plane], masks: Vec::new(), filters: Vec::new(), matte }));
        }
    }

    /// The size of the composition inside a precomp layer.
    fn comp_size(&self, pl: &PrecompLayerT) -> (f64, f64) {
        let or = |v: f32, whole: f32| if v > 0.0 { v as f64 } else { whole as f64 };
        (or(pl.clip_width, self.anim.width), or(pl.clip_height, self.anim.height))
    }

    /// Where a layer's content is in its own space, `[x, y, width, height]`.
    fn local_bounds(&self, comp: &Comp<'a>, layer: &LayerT, shapes: Option<&ShapeState>) -> Option<[f64; 4]> {
        let frame = comp.frame;
        let mut e = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
        let mut add = |m: &Affine, p: [f64; 2], pad: f64| {
            let [x, y] = m.apply(p[0], p[1]);
            e = [e[0].min(x - pad), e[1].min(y - pad), e[2].max(x + pad), e[3].max(y + pad)];
        };
        let (w, h) = match &layer.content {
            LayerContentT::SolidLayer(s) => (s.width as f64, s.height as f64),
            LayerContentT::ImageLayer(il) => {
                let asset = self.anim.images.as_deref().and_then(|v| usize::try_from(il.image).ok().and_then(|i| v.get(i)))?;
                (asset.width as f64, asset.height as f64)
            }
            LayerContentT::PrecompLayer(pl) => self.comp_size(pl),
            _ => (0.0, 0.0),
        };
        if w > 0.0 && h > 0.0 {
            add(&Affine::IDENTITY, [0.0, 0.0], 0.0);
            add(&Affine::IDENTITY, [w, h], 0.0);
        }
        for style in shapes.iter().flat_map(|s| &s.styles) {
            let pad = match &style.shape.item {
                ShapeItemT::StrokeShape(s) => stroke_reach(resolve_scalar(&s.width, frame, 1.0), s.line_join, s.miter_limit),
                ShapeItemT::GradientStrokeShape(s) => stroke_reach(resolve_scalar(&s.width, frame, 1.0), s.line_join, s.miter_limit),
                _ => Some(0.0),
            };
            let Some(pad) = pad else { continue };
            for element in &style.elements {
                let element = element.borrow();
                let m = &element.matrix;
                let pad = pad * m.a.hypot(m.b).max(m.c.hypot(m.d));
                for c in &element.paths {
                    for p in c.v.iter().chain(&c.i).chain(&c.o) {
                        add(m, *p, pad);
                    }
                }
            }
        }
        // One unit of room for anti-aliasing.
        (e[2] > e[0] && e[3] > e[1]).then(|| [e[0] - 1.0, e[1] - 1.0, e[2] - e[0] + 2.0, e[3] - e[1] + 2.0])
    }

    fn scene_matte(&self, comp: &Comp<'a>, layer: &'a LayerT) -> sc::Matte {
        let kind = match layer.matte_type {
            MatteType::InvertedAlpha => sc::MatteKind::InvertedAlpha,
            MatteType::Luma => sc::MatteKind::Luma,
            MatteType::InvertedLuma => sc::MatteKind::InvertedLuma,
            _ => sc::MatteKind::Alpha,
        };
        let mut source = Vec::new();
        if let Some(src) = matte_source(comp, layer) {
            self.render_layer(&mut source, comp, src, 1.0, true);
        }
        sc::Matte { kind, source }
    }

    fn draw_content(&self, out: &mut Vec<Node>, comp: &Comp<'a>, layer: &'a LayerT, world: Affine, alpha: f64, blend: sc::Blend, shapes: Option<&ShapeState>) {
        let frame = comp.frame;
        match &layer.content {
            LayerContentT::ShapeLayer(_) => {
                if let Some(st) = shapes {
                    for style in &st.styles {
                        draw_style(out, style, world, frame, alpha, blend);
                    }
                }
            }
            LayerContentT::SolidLayer(s) => {
                let c = s.color.as_ref();
                let rgb = c.map_or([0, 0, 0], |c| [js_round_u8(c.r), js_round_u8(c.g), js_round_u8(c.b)]);
                out.push(Node::Draw(sc::Draw {
                    shape: sc::Shape::Rect { w: s.width as f64, h: s.height as f64 },
                    transform: world,
                    paint: Paint::Solid(rgb),
                    alpha: alpha as f32,
                    blend,
                }));
            }
            LayerContentT::ImageLayer(il) => {
                let Some(asset) = self.anim.images.as_deref().and_then(|v| usize::try_from(il.image).ok().and_then(|i| v.get(i))) else { return };
                out.push(Node::Draw(sc::Draw {
                    shape: sc::Shape::Image { index: il.image as usize, w: asset.width as f64, h: asset.height as f64 },
                    transform: world,
                    paint: Paint::Solid([0, 0, 0]),
                    alpha: alpha as f32,
                    blend,
                }));
            }
            LayerContentT::PrecompLayer(pl) => {
                let Some(pc) = self.anim.precomps.as_deref().and_then(|v| usize::try_from(pl.precomp).ok().and_then(|i| v.get(i))) else { return };
                let inner = if !matches!(pl.time_remap, ScalarValueT::NONE) {
                    let mut t = resolve_scalar(&pl.time_remap, frame, 0.0) * self.anim.frame_rate as f64;
                    if t == layer.out_point as f64 {
                        t = layer.out_point as f64 - 1.0;
                    }
                    t
                } else {
                    let ts = layer.time_stretch as f64;
                    (frame - layer.start_time as f64) / if ts != 0.0 { ts } else { 1.0 }
                };
                let layers = pc.layers.as_deref().unwrap_or(&[]);
                let key = slot_key(layer);
                let path = if key.is_empty() { format!("{}#{}/", comp.inside.path, layer.index) } else { format!("{}{key}/", comp.inside.path) };
                let (_, _, model, camera) = placement(comp, layer);
                let inside = Inside { base: world, size: self.comp_size(pl), path, to_picture: comp.flat.get().unwrap_or(comp.inside.to_picture), outer: Some(model), camera };
                // The precomp's own blend mode never reaches its layers: each sets its own, as in render.ts.
                if pl.clip_width > 0.0 && pl.clip_height > 0.0 {
                    let mut body = Vec::new();
                    self.render_comp(&mut body, inside, layers, inner, alpha);
                    out.push(Node::Clip(sc::Clip { transform: world, contours: vec![rect_path(pl.clip_width as f64 / 2.0, pl.clip_height as f64 / 2.0, pl.clip_width as f64, pl.clip_height as f64, 0.0, 2)], body }));
                } else {
                    self.render_comp(out, inside, layers, inner, alpha);
                }
            }
            _ => {}
        }
    }
}

/// How far a stroke reaches past its path; `None` when it is not drawn.
fn stroke_reach(width: f64, join: LineJoin, miter_limit: f32) -> Option<f64> {
    if width <= 0.0 {
        return None;
    }
    let miter = if miter_limit > 0.0 { miter_limit as f64 } else { 10.0 };
    let reach = if join == LineJoin::Miter { miter.max(1.4143) } else { 1.4143 };
    Some(width / 2.0 * reach)
}

fn js_round_u8(v: f32) -> u8 {
    js_round(v as f64 * 255.0).clamp(0.0, 255.0) as u8
}

fn matte_source<'a>(comp: &Comp<'a>, layer: &LayerT) -> Option<&'a LayerT> {
    if layer.matte_parent >= 0 {
        return comp.by_index.get(&layer.matte_parent).copied();
    }
    if let Some(l) = comp.by_index.get(&(layer.index - 1)) {
        return Some(l);
    }
    let pos = comp.layers.iter().position(|l| std::ptr::eq(l, layer))?;
    pos.checked_sub(1).map(|p| &comp.layers[p])
}

// ─── Masks ───────────────────────────────────────────────────────────────

enum MaskClip {
    /// The lone mask keeps nothing (an open outline covers nothing).
    Nothing,
    Outline(Contour),
    NotApplicable,
}

/// The outline to clip to when a lone mask only keeps what is inside it, fully.
fn mask_outline(mask: &MaskT, frame: f64) -> MaskClip {
    if mask.inverted || mask.mode == MaskMode::Subtract {
        return MaskClip::NotApplicable;
    }
    if resolve_scalar(&mask.expansion, frame, 0.0) != 0.0 {
        return MaskClip::NotApplicable;
    }
    if resolve_scalar(&mask.opacity, frame, 100.0) < 100.0 {
        return MaskClip::NotApplicable;
    }
    match resolve_path(&mask.path, frame) {
        Some(p) if p.closed && p.v.len() > 1 => MaskClip::Outline(p),
        _ => MaskClip::Nothing,
    }
}

fn scene_mask(mask: &MaskT, world: Affine, frame: f64) -> sc::Mask {
    let contour = resolve_path(&mask.path, frame).filter(|p| p.closed && p.v.len() > 1);
    sc::Mask {
        mode: match mask.mode {
            MaskMode::Subtract => sc::MaskMode::Subtract,
            MaskMode::Intersect => sc::MaskMode::Intersect,
            MaskMode::Difference => sc::MaskMode::Difference,
            _ => sc::MaskMode::Add,
        },
        inverted: mask.inverted,
        opacity: (resolve_scalar(&mask.opacity, frame, 100.0) / 100.0) as f32,
        expansion: resolve_scalar(&mask.expansion, frame, 0.0),
        contour,
        transform: world,
    }
}

// ─── Shapes ──────────────────────────────────────────────────────────────

struct Elem {
    paths: ShapePaths,
    /// Layer-space matrix of the shape's group.
    matrix: Affine,
}
type ElemRef = Rc<RefCell<Elem>>;

struct Style<'a> {
    shape: &'a ShapeT,
    matrix: Affine,
    opacity: f64,
    elements: Vec<ElemRef>,
    closed: bool,
}

struct Modifier<'a> {
    shape: &'a ShapeT,
    shapes: Vec<ElemRef>,
    closed: bool,
}

struct ShapeState<'a> {
    styles: Vec<Style<'a>>,
    modifiers: Vec<Modifier<'a>>,
    frame: f64,
}

/// A repeater copy: the items above the repeater, under one more transform and opacity.
#[derive(Clone)]
struct Copy_<'a> {
    items: Rc<Vec<Item<'a>>>,
    matrix: Affine,
    opacity: f64,
}

#[derive(Clone)]
enum Item<'a> {
    Shape(&'a ShapeT),
    Copy(Copy_<'a>),
}

/// How many separate paint operations a layer makes: more than one means they can overlap.
fn paint_count(layer: &LayerT, shapes: Option<&ShapeState<'_>>) -> usize {
    match &layer.content {
        LayerContentT::SolidLayer(_) | LayerContentT::ImageLayer(_) => 1,
        LayerContentT::ShapeLayer(_) => {
            let Some(st) = shapes else { return 2 };
            let mut n = 0;
            for style in &st.styles {
                if style.elements.is_empty() {
                    continue;
                }
                // A fill is one operation however many contours it has; each contour is stroked on its own.
                n += match style.shape.item {
                    ShapeItemT::StrokeShape(_) | ShapeItemT::GradientStrokeShape(_) => style.elements.len(),
                    _ => 1,
                };
            }
            n
        }
        _ => 2,
    }
}

/// Collect a shape layer's styles and their contours (modifiers applied) for one frame.
fn build_shapes<'a>(shapes: &'a [ShapeT], frame: f64) -> ShapeState<'a> {
    let mut st = ShapeState { styles: Vec::new(), modifiers: Vec::new(), frame };
    let items: Vec<Item<'a>> = shapes.iter().map(Item::Shape).collect();
    walk(&items, Affine::IDENTITY, 1.0, &mut st);
    // Modifiers act on the paths of the shapes above them, nearest the shapes first.
    for i in (0..st.modifiers.len()).rev() {
        apply_modifier(&st.modifiers[i], frame);
    }
    st
}

fn walk<'a>(source: &[Item<'a>], matrix: Affine, opacity: f64, st: &mut ShapeState<'a>) {
    let visible: Vec<Item<'a>> = source.iter().filter(|x| !matches!(x, Item::Shape(s) if s.hidden)).cloned().collect();
    let items = expand_repeaters(visible, st.frame);
    let mut own_styles: Vec<usize> = Vec::new();
    let mut own_modifiers: Vec<usize> = Vec::new();
    for it in items.iter().rev() {
        let shape = match it {
            Item::Copy(c) => {
                walk(&c.items, matrix.mul(&c.matrix), opacity * c.opacity, st);
                continue;
            }
            Item::Shape(s) => *s,
        };
        match &shape.item {
            ShapeItemT::GroupShape(g) => {
                let gm = match g.transform.as_deref() {
                    Some(t) => matrix.mul(&transform_matrix(Some(t), st.frame, 0.0)),
                    None => matrix,
                };
                let inner: Vec<Item<'a>> = g.shapes.iter().flatten().map(Item::Shape).collect();
                walk(&inner, gm, opacity * opacity_of(g.transform.as_deref(), st.frame), st);
            }
            ShapeItemT::FillShape(_) | ShapeItemT::StrokeShape(_) | ShapeItemT::GradientFillShape(_) | ShapeItemT::GradientStrokeShape(_) => {
                st.styles.push(Style { shape, matrix, opacity, elements: Vec::new(), closed: false });
                own_styles.push(st.styles.len() - 1);
            }
            ShapeItemT::RectShape(_) | ShapeItemT::EllipseShape(_) | ShapeItemT::PathShape(_) | ShapeItemT::PolystarShape(_) => {
                let elem: ElemRef = Rc::new(RefCell::new(Elem { paths: geometry(shape, st.frame), matrix }));
                for s in st.styles.iter_mut().filter(|s| !s.closed) {
                    s.elements.push(elem.clone());
                }
                for m in st.modifiers.iter_mut().filter(|m| !m.closed) {
                    m.shapes.push(elem.clone());
                }
            }
            ShapeItemT::TrimShape(_) | ShapeItemT::RoundedCornersShape(_) => {
                st.modifiers.push(Modifier { shape, shapes: Vec::new(), closed: false });
                own_modifiers.push(st.modifiers.len() - 1);
            }
            _ => {}
        }
    }
    for i in own_styles {
        st.styles[i].closed = true;
    }
    for i in own_modifiers {
        st.modifiers[i].closed = true;
    }
}

fn geometry(s: &ShapeT, frame: f64) -> ShapePaths {
    match &s.item {
        ShapeItemT::RectShape(r) => {
            let [px, py] = resolve_vector(&r.position, frame, [0.0, 0.0]);
            let [w, h] = resolve_vector(&r.size, frame, [0.0, 0.0]);
            vec![rect_path(px, py, w, h, resolve_scalar(&r.roundness, frame, 0.0), r.direction.0 as i32)]
        }
        ShapeItemT::EllipseShape(e) => {
            let [px, py] = resolve_vector(&e.position, frame, [0.0, 0.0]);
            let [w, h] = resolve_vector(&e.size, frame, [0.0, 0.0]);
            vec![ellipse_path(px, py, w, h, e.direction.0 as i32)]
        }
        ShapeItemT::PathShape(p) => resolve_path(&p.path, frame).into_iter().collect(),
        ShapeItemT::PolystarShape(p) => {
            let [px, py] = resolve_vector(&p.position, frame, [0.0, 0.0]);
            vec![polystar_path(
                p.star_type != PolystarType::Polygon,
                px,
                py,
                resolve_scalar(&p.points, frame, 5.0),
                resolve_scalar(&p.rotation, frame, 0.0) * DEG,
                resolve_scalar(&p.outer_radius, frame, 0.0),
                resolve_scalar(&p.outer_roundness, frame, 0.0) / 100.0,
                resolve_scalar(&p.inner_radius, frame, 0.0),
                resolve_scalar(&p.inner_roundness, frame, 0.0) / 100.0,
                p.direction.0 as i32,
            )]
        }
        _ => Vec::new(),
    }
}

fn apply_modifier(m: &Modifier<'_>, frame: f64) {
    match &m.shape.item {
        ShapeItemT::TrimShape(t) => {
            let inputs: Vec<ShapePaths> = m.shapes.iter().map(|e| e.borrow().paths.clone()).collect();
            let trimmed = trim_shapes(
                &inputs,
                resolve_scalar(&t.start, frame, 0.0),
                resolve_scalar(&t.end, frame, 100.0),
                resolve_scalar(&t.offset, frame, 0.0),
                t.mode == TrimMode::Individually,
            );
            for (e, paths) in m.shapes.iter().zip(trimmed) {
                e.borrow_mut().paths = paths;
            }
        }
        ShapeItemT::RoundedCornersShape(r) => {
            let radius = resolve_scalar(&r.radius, frame, 0.0);
            if radius != 0.0 {
                for e in &m.shapes {
                    let mut e = e.borrow_mut();
                    e.paths = e.paths.iter().map(|p| round_corners(p, radius)).collect();
                }
            }
        }
        _ => {}
    }
}

// ─── Repeaters ───────────────────────────────────────────────────────────

/// Replace the last repeater in a list (and everything above it) with its copies, as lottie-web
/// does. Copies of items that themselves contain repeaters expand when they are walked.
fn expand_repeaters<'a>(items: Vec<Item<'a>>, frame: f64) -> Vec<Item<'a>> {
    let r = items.iter().rposition(|it| matches!(it, Item::Shape(s) if matches!(s.item, ShapeItemT::RepeaterShape(_))));
    let Some(r) = r else { return items };
    let Item::Shape(rs) = &items[r] else { unreachable!() };
    let ShapeItemT::RepeaterShape(rep) = &rs.item else { unreachable!() };
    let above: Vec<Item<'a>> = items[..r].to_vec();
    let mut out: Vec<Item<'a>> = repeater_copies(rep, above, frame).into_iter().map(Item::Copy).collect();
    out.extend_from_slice(&items[r + 1..]);
    out
}

/// lottie-web `RepeaterModifier.processShapes`, copy for copy. Index 0 is drawn on top.
fn repeater_copies<'a>(rep: &RepeaterShapeT, items: Vec<Item<'a>>, frame: f64) -> Vec<Copy_<'a>> {
    let n = resolve_scalar(&rep.copies, frame, 1.0).ceil();
    if !(n > 0.0) {
        return Vec::new();
    }
    let n = n as usize;
    let t = rep.transform.as_deref();
    let [ax, ay] = t.map_or([0.0, 0.0], |t| resolve_vector(&t.anchor, frame, [0.0, 0.0]));
    let [px, py] = t.map_or([0.0, 0.0], |t| resolve_vector(&t.position, frame, [0.0, 0.0]));
    let [sxp, syp] = t.map_or([100.0, 100.0], |t| resolve_vector(&t.scale, frame, [100.0, 100.0]));
    let rot = t.map_or(0.0, |t| resolve_scalar(&t.rotation, frame, 0.0) * DEG);
    let sx = sxp / 100.0;
    let sy = syp / 100.0;
    let so = resolve_scalar(&rep.start_opacity, frame, 100.0) / 100.0;
    let eo = resolve_scalar(&rep.end_opacity, frame, 100.0) / 100.0;

    // Accumulated repeat transform: translation, rotation and scale about the anchor.
    let (mut tx, mut ty, mut theta, mut ksx, mut ksy) = (0.0, 0.0, 0.0, 1.0, 1.0);
    let mut apply = |perc: f64, inv: bool| {
        let dir = if inv { -1.0 } else { 1.0 };
        let scale_x = sx + (1.0 - sx) * (1.0 - perc);
        let scale_y = sy + (1.0 - sy) * (1.0 - perc);
        tx += px * dir * perc;
        ty += py * dir * perc;
        theta += rot * dir * perc;
        ksx *= if inv { 1.0 / scale_x } else { scale_x };
        ksy *= if inv { 1.0 / scale_y } else { scale_y };
        (tx, ty, theta, ksx, ksy)
    };
    let mut cur = (0.0, 0.0, 0.0, 1.0, 1.0);

    let offset = resolve_scalar(&rep.offset, frame, 0.0);
    let frac = offset % 1.0;
    let whole = if offset > 0.0 { offset.floor() } else { offset.ceil() };
    let mut iteration = 0.0;
    if offset > 0.0 {
        while iteration < whole {
            cur = apply(1.0, false);
            iteration += 1.0;
        }
        if frac != 0.0 {
            cur = apply(frac, false);
            iteration += frac;
        }
    } else if offset < 0.0 {
        while iteration > whole {
            cur = apply(1.0, true);
            iteration -= 1.0;
        }
        if frac != 0.0 {
            cur = apply(-frac, true);
            iteration -= frac;
        }
    }

    let above = rep.composite != RepeaterComposite::Below;
    let shared = Rc::new(items);
    let mut copies: Vec<Option<Copy_<'a>>> = (0..n).map(|_| None).collect();
    let mut i: i64 = if above { 0 } else { n as i64 - 1 };
    let step: i64 = if above { 1 } else { -1 };
    for _ in 0..n {
        let mut matrix = Affine::IDENTITY;
        if iteration != 0.0 {
            if (i != 0 && step == 1) || (i != n as i64 - 1 && step == -1) {
                cur = apply(1.0, false);
            }
            let (tx, ty, theta, ksx, ksy) = cur;
            // Points: rotate about the anchor, then scale about it, then translate.
            matrix = Affine::IDENTITY.translate(tx, ty).translate(ax, ay).scale(ksx, ksy).translate(-ax, -ay).translate(ax, ay).rotate(theta).translate(-ax, -ay);
        }
        let idx = i as usize;
        copies[idx] = Some(Copy_ { items: shared.clone(), matrix, opacity: if n == 1 { so } else { so + (eo - so) * (idx as f64 / (n as f64 - 1.0)) } });
        iteration += 1.0;
        i += step;
    }
    copies.into_iter().flatten().collect()
}

// ─── Styles ──────────────────────────────────────────────────────────────

fn floor_u8(c: f64) -> u8 {
    (c * 255.0).floor().clamp(0.0, 255.0) as u8
}

fn draw_style(out: &mut Vec<Node>, style: &Style<'_>, world: Affine, frame: f64, alpha: f64, blend: sc::Blend) {
    if style.elements.is_empty() {
        return;
    }
    let Some(inv) = style.matrix.invert() else { return };
    let transform = world.mul(&style.matrix);
    // Elements' contours in the style's own space (the space the canvas strokes in).
    let relative = |e: &Elem| -> ShapePaths {
        let rel = inv.mul(&e.matrix);
        if rel.is_identity() {
            e.paths.clone()
        } else {
            e.paths.iter().map(|p| transform_path(p, &rel)).collect()
        }
    };
    let alpha_of = |op: &ScalarValueT| (alpha * style.opacity * (resolve_scalar(op, frame, 100.0) / 100.0)).clamp(0.0, 1.0) as f32;
    match &style.shape.item {
        ShapeItemT::FillShape(f) => {
            let c = resolve_color(&f.color, frame);
            let contours: Vec<Contour> = style.elements.iter().flat_map(|e| relative(&e.borrow())).collect();
            out.push(Node::Draw(sc::Draw {
                shape: sc::Shape::Fill { contours, rule: rule_of(f.rule) },
                transform,
                paint: Paint::Solid([floor_u8(c[0]), floor_u8(c[1]), floor_u8(c[2])]),
                alpha: alpha_of(&f.opacity),
                blend,
            }));
        }
        ShapeItemT::GradientFillShape(g) => {
            let contours: Vec<Contour> = style.elements.iter().flat_map(|e| relative(&e.borrow())).collect();
            out.push(Node::Draw(sc::Draw {
                shape: sc::Shape::Fill { contours, rule: rule_of(g.rule) },
                transform,
                paint: gradient(
                    g.gradient_type,
                    &g.start_point,
                    &g.end_point,
                    &g.highlight_length,
                    &g.highlight_angle,
                    &g.stops,
                    g.stops_keyframes.as_deref().unwrap_or(&[]),
                    frame,
                ),
                alpha: alpha_of(&g.opacity),
                blend,
            }));
        }
        ShapeItemT::StrokeShape(s) => {
            let width = resolve_scalar(&s.width, frame, 1.0);
            if width <= 0.0 {
                return;
            }
            let c = resolve_color(&s.color, frame);
            let paint = Paint::Solid([floor_u8(c[0]), floor_u8(c[1]), floor_u8(c[2])]);
            let stroke = stroke_style(width, s.line_cap, s.line_join, s.miter_limit, s.dashes.as_deref().unwrap_or(&[]), frame);
            let a = alpha_of(&s.opacity);
            // Each shape is stroked separately, so overlapping strokes build up like the reference.
            for e in &style.elements {
                out.push(Node::Draw(sc::Draw { shape: sc::Shape::Stroke { contours: relative(&e.borrow()), style: stroke.clone() }, transform, paint: paint.clone(), alpha: a, blend }));
            }
        }
        ShapeItemT::GradientStrokeShape(g) => {
            let width = resolve_scalar(&g.width, frame, 1.0);
            if width <= 0.0 {
                return;
            }
            let paint = gradient(g.gradient_type, &g.start_point, &g.end_point, &g.highlight_length, &g.highlight_angle, &g.stops, g.stops_keyframes.as_deref().unwrap_or(&[]), frame);
            let stroke = stroke_style(width, g.line_cap, g.line_join, g.miter_limit, g.dashes.as_deref().unwrap_or(&[]), frame);
            let a = alpha_of(&g.opacity);
            for e in &style.elements {
                out.push(Node::Draw(sc::Draw { shape: sc::Shape::Stroke { contours: relative(&e.borrow()), style: stroke.clone() }, transform, paint: paint.clone(), alpha: a, blend }));
            }
        }
        _ => {}
    }
}

fn rule_of(r: FillRule) -> sc::FillRule {
    if r == FillRule::EvenOdd {
        sc::FillRule::EvenOdd
    } else {
        sc::FillRule::NonZero
    }
}

fn stroke_style(width: f64, cap: LineCap, join: LineJoin, miter_limit: f32, dashes: &[DashT], frame: f64) -> sc::StrokeStyle {
    sc::StrokeStyle {
        width,
        cap: match cap {
            LineCap::Butt => sc::Cap::Butt,
            LineCap::Square => sc::Cap::Square,
            _ => sc::Cap::Round,
        },
        join: match join {
            LineJoin::Miter => sc::Join::Miter,
            LineJoin::Bevel => sc::Join::Bevel,
            _ => sc::Join::Round,
        },
        miter_limit: if join == LineJoin::Miter && miter_limit > 0.0 { Some(miter_limit as f64) } else { None },
        dash: dash_pattern(dashes, frame),
    }
}

fn dash_pattern(dashes: &[DashT], frame: f64) -> Option<(Vec<f64>, f64)> {
    if dashes.is_empty() {
        return None;
    }
    let mut array = Vec::new();
    let mut offset = 0.0;
    for d in dashes {
        let v = resolve_scalar(&d.value, frame, 0.0);
        if d.kind == DashKind::Offset {
            offset = v;
        } else {
            array.push(v.max(0.0));
        }
    }
    if !array.iter().any(|v| *v > 0.0) {
        return None;
    }
    Some((array, offset))
}

#[allow(clippy::too_many_arguments)]
fn gradient(
    kind: GradientType,
    start: &VectorValueT,
    end: &VectorValueT,
    highlight_length: &ScalarValueT,
    highlight_angle: &ScalarValueT,
    stops: &Option<Box<GradientStopsT>>,
    keyframes: &[GradientKeyframeT],
    frame: f64,
) -> Paint {
    let [sx, sy] = resolve_vector(start, frame, [0.0, 0.0]);
    let [ex, ey] = resolve_vector(end, frame, [0.0, 0.0]);
    let merged = resolve_gradient(stops, keyframes, frame);
    let stops: Vec<sc::Stop> = merged
        .iter()
        .map(|&[pos, r, g, b, a]| {
            let p = if pos.is_finite() { pos.clamp(0.0, 1.0) } else { 0.0 };
            let ch = |c: f64| js_round(c * 255.0).clamp(0.0, 255.0) as f32 / 255.0;
            sc::Stop { position: p as f32, rgba: [ch(r), ch(g), ch(b), if a.is_finite() { a as f32 } else { 1.0 }] }
        })
        .collect();
    if kind == GradientType::Radial {
        let rad = (ex - sx).hypot(ey - sy);
        let ang = (ey - sy).atan2(ex - sx);
        let mut h = resolve_scalar(highlight_length, frame, 0.0) / 100.0;
        if h >= 1.0 {
            h = 0.99;
        } else if h <= -1.0 {
            h = -0.99;
        }
        let a = resolve_scalar(highlight_angle, frame, 0.0) * DEG;
        let fx = (ang + a).cos() * rad * h + sx;
        let fy = (ang + a).sin() * rad * h + sy;
        Paint::Radial { focal: [fx, fy], center: [sx, sy], radius: rad, stops }
    } else {
        Paint::Linear { from: [sx, sy], to: [ex, ey], stops }
    }
}

/// The layer's filters at `frame` in device pixels, scaled by its world matrix (src/player/filters.ts
/// `deviceFilters`): blur sigma 0.3 x blurriness; shadow sigma softness / 4, moved `distance` towards
/// `direction` - 90 degrees. Filters that change nothing are left out.
fn device_filters(layer: &LayerT, world: sc::Affine, frame: f64) -> Vec<sc::Filter> {
    let kx = world.a.hypot(world.b);
    let ky = world.c.hypot(world.d);
    let k = (world.a * world.d - world.b * world.c).abs().sqrt();
    let mut out = Vec::new();
    for f in layer.filters.iter().flatten() {
        if f.hidden {
            continue;
        }
        match &f.item {
            FilterItemT::GaussianBlurFilter(b) => {
                let sigma = 0.3 * resolve_scalar(&b.blurriness, frame, 0.0).max(0.0);
                let sx = if b.dimensions == BlurDimensions::Vertical { 0.0 } else { sigma * kx };
                let sy = if b.dimensions == BlurDimensions::Horizontal { 0.0 } else { sigma * ky };
                if sx > 0.05 || sy > 0.05 {
                    out.push(sc::Filter::Blur { sx: sx as f32, sy: sy as f32 });
                }
            }
            FilterItemT::DropShadowFilter(s) => {
                let opacity = resolve_scalar(&s.opacity, frame, 50.0).clamp(0.0, 100.0) / 100.0;
                let [r, g, b, a] = if matches!(s.color, ColorValueT::NONE) { [0.0, 0.0, 0.0, 1.0] } else { resolve_color(&s.color, frame) };
                if opacity * a <= 0.0 {
                    continue;
                }
                let angle = (resolve_scalar(&s.direction, frame, 135.0) - 90.0).to_radians();
                let distance = resolve_scalar(&s.distance, frame, 5.0);
                let (lx, ly) = (distance * angle.cos(), distance * angle.sin());
                let sigma = resolve_scalar(&s.softness, frame, 0.0).max(0.0) / 4.0 * k;
                out.push(sc::Filter::Shadow {
                    rgba: [r as f32, g as f32, b as f32, (opacity * a) as f32],
                    sigma: sigma as f32,
                    dx: (world.a * lx + world.c * ly) as f32,
                    dy: (world.b * lx + world.d * ly) as f32,
                });
            }
            _ => {}
        }
    }
    out
}
