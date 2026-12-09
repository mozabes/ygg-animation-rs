//! `Scene` is the seam between evaluating an animation and drawing it. The evaluator (ygg-core)
//! resolves keyframes, parenting, modifiers and repeaters into a tree of draw operations in
//! device pixels; backends (ygg-software, ygg-wgpu) only draw it. A scene holds no keyframes, no
//! expressions and no schema types.
//!
//! The semantics are the ones in ygg-animation's docs/spec-rendering.md, which follow lottie-web
//! (and After Effects where lottie-web is wrong). Structure mirrors how the Canvas 2D player draws:
//!
//! * [`Node::Draw`]: one fill, stroke, solid rectangle or image, with its own alpha and blend mode.
//!   A layer that does not need isolating is just a run of these (the blend mode applies per paint,
//!   as the TypeScript player does).
//! * [`Node::Clip`]: draw `body` clipped to a path (a precomp's rectangle, a lone mask).
//! * [`Node::Isolated`]: draw `body` into a surface of its own, apply masks, then the matte, then
//!   composite the result once with `opacity` and `blend`.
//! * [`Node::Slot`]: where a slot layer sits in the stack, for a host that puts its own content there.
//!   The backends draw nothing for it unless a host does (ygg-wgpu's slot painter, for GPU slots).
//! * [`Node::Plane`]: draw `body` flat, then warp it into place with a 3x3 perspective matrix (a tilted 3D
//!   layer).

mod affine;
pub mod space;
pub use affine::Affine;
pub use space::{Camera, Mat3, Mat4};

/// One cubic contour. `i[k]` / `o[k]` are the absolute in / out control points of vertex `k`
/// (lottie-web's internal model); a closed contour joins the last vertex back to the first.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Contour {
    pub v: Vec<[f64; 2]>,
    pub i: Vec<[f64; 2]>,
    pub o: Vec<[f64; 2]>,
    pub closed: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Blend {
    #[default]
    Normal,
    Multiply,
    Screen,
    Overlay,
    Darken,
    Lighten,
    ColorDodge,
    ColorBurn,
    HardLight,
    SoftLight,
    Difference,
    Exclusion,
    Hue,
    Saturation,
    Color,
    Luminosity,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FillRule {
    #[default]
    NonZero,
    EvenOdd,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Cap {
    #[default]
    Butt,
    Round,
    Square,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Join {
    #[default]
    Miter,
    Round,
    Bevel,
}

/// A gradient stop with colour channels and alpha in 0..1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stop {
    pub position: f32,
    pub rgba: [f32; 4],
}

#[derive(Clone, Debug, PartialEq)]
pub enum Paint {
    /// 8-bit channels (the player floors fills and rounds gradient stops, as Canvas 2D strings do).
    Solid([u8; 3]),
    Linear { from: [f64; 2], to: [f64; 2], stops: Vec<Stop> },
    /// Two-point conical with a zero-radius focal circle: from `focal` out to the circle at `center`.
    Radial { focal: [f64; 2], center: [f64; 2], radius: f64, stops: Vec<Stop> },
}

#[derive(Clone, Debug, PartialEq)]
pub struct StrokeStyle {
    pub width: f64,
    pub cap: Cap,
    pub join: Join,
    /// `None` leaves the canvas default (10).
    pub miter_limit: Option<f64>,
    /// Dash lengths and phase, in the stroke's (local) units.
    pub dash: Option<(Vec<f64>, f64)>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Shape {
    /// Contours are filled together (one path).
    Fill { contours: Vec<Contour>, rule: FillRule },
    /// Contours are stroked as one path (a shape's contours do not double up; separate shapes are separate draws).
    Stroke { contours: Vec<Contour>, style: StrokeStyle },
    /// `0 0 w h` in local space (a solid layer).
    Rect { w: f64, h: f64 },
    /// The picture of `Animation.images[index]`, drawn at `0 0 w h` in local space, bilinear.
    Image { index: usize, w: f64, h: f64 },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Draw {
    pub shape: Shape,
    /// Local space to device pixels. Contours and rectangles are in local space.
    pub transform: Affine,
    pub paint: Paint,
    pub alpha: f32,
    pub blend: Blend,
}

/// Draw `body` only where `contours` (in `transform` space, non-zero rule) cover.
#[derive(Clone, Debug, PartialEq)]
pub struct Clip {
    pub transform: Affine,
    pub contours: Vec<Contour>,
    pub body: Vec<Node>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MaskMode {
    Add,
    Subtract,
    Intersect,
    Difference,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Mask {
    pub mode: MaskMode,
    pub inverted: bool,
    /// 0..1.
    pub opacity: f32,
    /// Pixels in local space; grows (or, negative, shrinks) coverage by stroking the outline.
    pub expansion: f64,
    /// `None`: an open or empty outline, which covers nothing.
    pub contour: Option<Contour>,
    pub transform: Affine,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MatteKind {
    Alpha,
    InvertedAlpha,
    Luma,
    InvertedLuma,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Matte {
    pub kind: MatteKind,
    /// The matte source drawn on its own at full opacity; empty if there is none (nothing shows
    /// through a plain matte, everything does through an inverted alpha one).
    pub source: Vec<Node>,
}

/// Move `nodes` by `dx`, `dy` device pixels, for drawing them onto a surface bigger than the picture (a
/// filtered layer, whose blur takes in what lies just outside). False, with nothing changed, if they hold a
/// 3D plane or a slot, which are placed by projective matrices and are drawn in place.
pub fn translate(nodes: &mut [Node], dx: f64, dy: f64) -> bool {
    fn movable(nodes: &[Node]) -> bool {
        nodes.iter().all(|n| match n {
            Node::Draw(_) => true,
            Node::Clip(c) => movable(&c.body),
            Node::Isolated(i) => movable(&i.body) && i.matte.as_ref().is_none_or(|m| movable(&m.source)),
            Node::Slot(_) | Node::Plane(_) => false,
        })
    }
    fn shift(m: &mut Affine, dx: f64, dy: f64) {
        m.e += dx;
        m.f += dy;
    }
    fn apply(nodes: &mut [Node], dx: f64, dy: f64) {
        for n in nodes {
            match n {
                Node::Draw(d) => shift(&mut d.transform, dx, dy),
                Node::Clip(c) => {
                    shift(&mut c.transform, dx, dy);
                    apply(&mut c.body, dx, dy);
                }
                Node::Isolated(i) => {
                    apply(&mut i.body, dx, dy);
                    for m in &mut i.masks {
                        shift(&mut m.transform, dx, dy);
                    }
                    if let Some(m) = &mut i.matte {
                        apply(&mut m.source, dx, dy);
                    }
                }
                Node::Slot(_) | Node::Plane(_) => {}
            }
        }
    }
    if !movable(nodes) {
        return false;
    }
    apply(nodes, dx, dy);
    true
}

impl Filter {
    /// How far the filter can spread pixels (src/player/filters.ts `filterReach`).
    pub fn reach(&self) -> f32 {
        match *self {
            Filter::Blur { sx, sy } => 3.0 * sx.max(sy),
            Filter::Shadow { sigma, dx, dy, .. } => 3.0 * sigma + dx.hypot(dy),
        }
    }
}

/// A layer filter in device pixels, applied after the masks and before the matte (src/player/filters.ts).
#[derive(Clone, Debug, PartialEq)]
pub enum Filter {
    /// Gaussian blur, sigma per axis.
    Blur { sx: f32, sy: f32 },
    /// The layer's alpha blurred by `sigma`, in `rgba` (straight colour; alpha holds the opacity), moved by
    /// `dx`, `dy` and drawn under the layer.
    Shadow { rgba: [f32; 4], sigma: f32, dx: f32, dy: f32 },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Isolated {
    pub opacity: f32,
    pub blend: Blend,
    pub body: Vec<Node>,
    pub masks: Vec<Mask>,
    pub filters: Vec<Filter>,
    pub matte: Option<Matte>,
}

/// What a host puts in a slot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SlotKind {
    /// Its own UI, in the box.
    #[default]
    Element,
    /// Its own GPU drawing, over the whole picture: the box places it but does not clip it.
    Gpu,
}

/// A slot layer's box, `0 0 width height` in local space. The nodes around it (clips, isolated
/// groups) apply to what the host puts there, as they would to anything drawn at this point.
#[derive(Clone, Debug, PartialEq)]
pub struct Slot {
    pub kind: SlotKind,
    /// The time of the composition the slot is in, in seconds.
    pub time: f64,
    /// The layer's `id`, or its `name` when that is empty.
    pub name: String,
    /// `name`, prefixed by the precomp layers it is inside ("left/card").
    pub path: String,
    pub width: f64,
    pub height: f64,
    /// Local space to device pixels of the finished picture, as a perspective matrix (affine unless the
    /// layer is tilted in 3D).
    pub matrix: Mat3,
    /// Local space to the surface the slot is drawn on: the same as `matrix` unless it is inside a
    /// [`Node::Plane`], which is warped into place afterwards.
    pub target_matrix: Mat3,
    /// Local space to the root composition's space (z toward the viewer).
    pub model: Mat4,
    /// The root camera, when it is looking at this layer.
    pub camera: Option<Camera>,
    /// Within the enclosing nodes.
    pub opacity: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Node {
    Draw(Draw),
    Clip(Clip),
    Isolated(Isolated),
    Slot(Slot),
    Plane(Plane),
}

/// `body`, drawn into the top left `width` x `height` pixels of a transparent surface the size of the picture,
/// then placed by `matrix` (that surface's pixels to the target's).
#[derive(Clone, Debug, PartialEq)]
pub struct Plane {
    pub width: u32,
    pub height: u32,
    pub matrix: Mat3,
    pub body: Vec<Node>,
}

impl Slot {
    /// Layer space to clip space for a painter's target of `width` x `height` pixels, as a column-major 4x4:
    /// `matrix * vec4(x, y, 0, 1)`, so `(0, 0)` to `(self.width, self.height)` is the box.
    pub fn clip_matrix(&self, width: u32, height: u32) -> [f32; 16] {
        let (m, w, h) = (&self.target_matrix, width as f64, height as f64);
        // A column of the matrix (X, Y, W) in clip space.
        let column = |i: usize| [(2.0 * m[i] / w - m[6 + i]) as f32, (m[6 + i] - 2.0 * m[3 + i] / h) as f32, 0.0, m[6 + i] as f32];
        let (x, y, o) = (column(0), column(1), column(2));
        [x[0], x[1], x[2], x[3], y[0], y[1], y[2], y[3], 0.0, 0.0, 1.0, 0.0, o[0], o[1], o[2], o[3]]
    }
}

impl Scene {
    /// The scene's slots, bottom first.
    pub fn slots(&self) -> Vec<&Slot> {
        fn go<'a>(nodes: &'a [Node], out: &mut Vec<&'a Slot>) {
            for n in nodes {
                match n {
                    Node::Slot(s) => out.push(s),
                    Node::Clip(c) => go(&c.body, out),
                    Node::Isolated(i) => go(&i.body, out),
                    Node::Plane(p) => go(&p.body, out),
                    Node::Draw(_) => {}
                }
            }
        }
        let mut out = Vec::new();
        go(&self.nodes, &mut out);
        out
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Scene {
    /// Target size in device pixels.
    pub width: u32,
    pub height: u32,
    pub nodes: Vec<Node>,
}

impl Scene {
    /// Number of nodes, counting nested ones.
    pub fn count(&self) -> usize {
        fn go(nodes: &[Node]) -> usize {
            nodes
                .iter()
                .map(|n| match n {
                    Node::Draw(_) | Node::Slot(_) => 1,
                    Node::Clip(c) => 1 + go(&c.body),
                    Node::Plane(p) => 1 + go(&p.body),
                    Node::Isolated(i) => 1 + go(&i.body) + i.matte.as_ref().map_or(0, |m| go(&m.source)),
                })
                .sum()
        }
        go(&self.nodes)
    }
}
