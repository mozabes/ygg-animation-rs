//! A file with slots plays: the scene says where each one is, and nothing is drawn for it.
//! `slots.yggab` is built from `slots.ygga` with ygg-animation's `ygga`.
use ygg_core::{evaluate, Frame};
use ygg_scene::Affine;
use ygg_scene::space;

#[test]
fn slots_in_precomps_are_placed_in_stack_order() {
    let anim = ygg_format::decode(include_bytes!("slots.yggab")).expect("a file with slots is not refused");
    let scene = evaluate(&Frame::fitted(&anim, 400, 200), 0.0);
    let slots = scene.slots();
    assert_eq!(slots.iter().map(|s| s.path.as_str()).collect::<Vec<_>>(), ["right/card", "left/card"]);
    let left = slots[1];
    assert_eq!((left.name.as_str(), left.width, left.height), ("card", 40.0, 30.0));
    // Composition (15, 20), shown twice as large.
    assert_eq!(format!("{:?}", left.matrix), format!("{:?}", space::from_affine(&Affine::IDENTITY.scale(2.0, 2.0).translate(15.0, 20.0))));
    assert!((left.opacity - 0.8).abs() < 1e-6);
}
