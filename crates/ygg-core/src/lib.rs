//! ygg-core: evaluates an animation at a frame into a [`ygg_scene::Scene`].
//!
//! A port of ygg-animation's TypeScript player, minus drawing: `properties` is `properties.ts`,
//! `geometry` is `geometry.ts`, and `eval` is the layer and shape logic of `render.ts`. What the
//! scene must mean is written down in ygg-animation's `docs/spec-rendering.md`.
//!
//! Not evaluated (a layer that needs one draws without it, and the README says so): text layers,
//! live expressions (play a baked file), mask feather, layer effects.

pub mod eval;
pub mod geometry;
pub mod properties;
pub mod space;

pub use eval::{evaluate, Frame};
