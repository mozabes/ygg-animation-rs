//! Reader for the ygg-animation binary formats: `.yggab` (FlatBuffers) and `.yggabz` (gzip around it).
//!
//! The tables come from `schema/animation.fbs` through `flatc --rust --gen-object-api`
//! (`scripts/generate.sh`); concept names are the schema's, the same as the TypeScript player's.
//! Decoding returns the owned object tree (`AnimationT`). Path coordinates the file stores as 16-bit
//! steps in 1/64 units (`packed`) are expanded to plain `vertices`, as the TypeScript reader does.

#[allow(dead_code, unused_imports, clippy::all, mismatched_lifetime_syntaxes)]
mod animation_generated;
pub use animation_generated::ygg_animation::*;

use std::io::Read;

/// Steps per unit of a packed path coordinate (src/pathcodec.ts `STEPS`).
const STEPS: f32 = 64.0;

#[derive(Debug)]
pub enum DecodeError {
    /// Bytes do not start with the `YGGA` file identifier (same wording as the TypeScript reader).
    NotAnAnimation,
    Gzip(std::io::Error),
    Invalid(flatbuffers::InvalidFlatbuffer),
    /// The file lists a feature this runtime cannot draw (`Animation.required_features`).
    NeedsFeature(&'static str),
}

impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DecodeError::NotAnAnimation => f.write_str(
                "These bytes are not a ygg-animation file (.yggab): they do not start with the YGGA tag. Is the URL right, and is it served as a binary file?",
            ),
            DecodeError::Gzip(e) => write!(f, "could not inflate the .yggabz bytes: {e}"),
            DecodeError::Invalid(e) => write!(f, "the file is damaged: {e}"),
            DecodeError::NeedsFeature(name) => write!(f, "This file needs a feature this player does not have ({name}); update ygg-animation"),
        }
    }
}

impl std::error::Error for DecodeError {}

pub fn is_gzip(data: &[u8]) -> bool {
    data.len() > 2 && data[0] == 0x1f && data[1] == 0x8b
}

/// Decode `.yggab` or `.yggabz` bytes into something this runtime can draw.
pub fn decode(data: &[u8]) -> Result<AnimationT, DecodeError> {
    check_supported(parse(data)?)
}

/// Decode without asking whether it can be drawn: for tools that only read the file.
pub fn parse(data: &[u8]) -> Result<AnimationT, DecodeError> {
    if is_gzip(data) {
        let mut out = Vec::new();
        flate2::read::GzDecoder::new(data).read_to_end(&mut out).map_err(DecodeError::Gzip)?;
        read(&out)
    } else {
        read(data)
    }
}

/// Shaping (path modifiers, merge paths, mask feather, box text, text on a path) and layer filters (blur,
/// drop shadow) are not drawn here yet: refuse rather than draw the file wrong. (Slot layers are fine:
/// they draw nothing here, and the scene says where they are.)
fn check_supported(anim: AnimationT) -> Result<AnimationT, DecodeError> {
    let needs = |want: Feature| anim.required_features.iter().flatten().any(|f| *f == want);
    if needs(Feature::Shaping) {
        return Err(DecodeError::NeedsFeature("shaping"));
    }
    if needs(Feature::Filters) {
        return Err(DecodeError::NeedsFeature("filters"));
    }
    Ok(anim)
}

/// Decode plain `.yggab` bytes.
pub fn deserialize(data: &[u8]) -> Result<AnimationT, DecodeError> {
    check_supported(read(data)?)
}

fn read(data: &[u8]) -> Result<AnimationT, DecodeError> {
    if data.len() < 8 || !animation_buffer_has_identifier(data) {
        return Err(DecodeError::NotAnAnimation);
    }
    let root = flatbuffers::root::<Animation>(data).map_err(DecodeError::Invalid)?;
    let mut anim = root.unpack();
    expand_animation(&mut anim);
    Ok(anim)
}

/// `packed` steps to float `vertices` (src/pathcodec.ts `unpackVertices`).
pub fn unpack_vertices(packed: &[i16], origin_x: i32, origin_y: i32) -> Vec<f32> {
    let mut out = vec![0f32; packed.len()];
    let (mut px, mut py) = (origin_x, origin_y);
    for (k, chunk) in packed.chunks_exact(6).enumerate() {
        px += chunk[0] as i32;
        py += chunk[1] as i32;
        let i = k * 6;
        out[i] = px as f32 / STEPS;
        out[i + 1] = py as f32 / STEPS;
        for j in 2..6 {
            out[i + j] = chunk[j] as f32 / STEPS;
        }
    }
    out
}

fn expand_static(p: &mut StaticPathT) {
    if let Some(packed) = p.packed.take().filter(|v| !v.is_empty()) {
        p.vertices = Some(unpack_vertices(&packed, p.origin_x, p.origin_y));
        p.origin_x = 0;
        p.origin_y = 0;
    }
}

fn expand_path_value(v: &mut PathValueT) {
    match v {
        PathValueT::StaticPath(p) => expand_static(p),
        PathValueT::AnimatedPath(a) => {
            for k in a.keyframes.iter_mut().flatten() {
                if let Some(packed) = k.packed.take().filter(|v| !v.is_empty()) {
                    k.vertices = Some(unpack_vertices(&packed, k.origin_x, k.origin_y));
                    k.origin_x = 0;
                    k.origin_y = 0;
                }
            }
        }
        PathValueT::NONE => {}
    }
}

fn expand_shapes(shapes: &mut [ShapeT]) {
    for s in shapes {
        match &mut s.item {
            ShapeItemT::PathShape(p) => expand_path_value(&mut p.path),
            ShapeItemT::GroupShape(g) => {
                if let Some(inner) = g.shapes.as_mut() {
                    expand_shapes(inner);
                }
            }
            _ => {}
        }
    }
}

fn expand_layers(layers: &mut [LayerT]) {
    for l in layers {
        if let LayerContentT::ShapeLayer(sl) = &mut l.content {
            if let Some(shapes) = sl.shapes.as_mut() {
                expand_shapes(shapes);
            }
        }
        for m in l.masks.iter_mut().flatten() {
            expand_path_value(&mut m.path);
        }
    }
}

fn expand_animation(a: &mut AnimationT) {
    if let Some(layers) = a.layers.as_mut() {
        expand_layers(layers);
    }
    for pc in a.precomps.iter_mut().flatten() {
        if let Some(layers) = pc.layers.as_mut() {
            expand_layers(layers);
        }
    }
    for g in a.glyphs.iter_mut().flatten() {
        for p in g.paths.iter_mut().flatten() {
            expand_static(p);
        }
    }
}
