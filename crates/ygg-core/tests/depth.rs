//! Slots seen through a camera land where the TypeScript player puts them (the numbers are its `openFrame`
//! placements for the same file at twice size). `depth.yggab` is built from `depth.ygga` with `ygga`.
use ygg_core::{evaluate, Frame};
use ygg_scene::{Mat3, Node};

fn at(m: &Mat3, x: f64, y: f64) -> [f64; 2] {
    let w = m[6] * x + m[7] * y + m[8];
    [(m[0] * x + m[1] * y + m[2]) / w, (m[3] * x + m[4] * y + m[5]) / w]
}

#[test]
fn slots_in_3d_are_placed_as_the_web_player_places_them() {
    let anim = ygg_format::decode(include_bytes!("depth.yggab")).expect("a 3D file is not refused");
    let scene = evaluate(&Frame::fitted(&anim, 400, 300), 0.0);
    let slots = scene.slots();
    let slot = |path: &str| *slots.iter().find(|s| s.path == path).unwrap();
    for (path, corner, far) in [("tilted", [86.9186, 56.4374], [130.0592, 160.0821]), ("deck/deep", [241.7944, 147.0400], [292.2181, 247.5627])] {
        let s = slot(path);
        for (got, want) in [(at(&s.matrix, 0.0, 0.0), corner), (at(&s.matrix, s.width, s.height), far)] {
            assert!((got[0] - want[0]).abs() < 1e-3 && (got[1] - want[1]).abs() < 1e-3, "{path}: {got:?} is not {want:?}");
        }
        assert!(s.camera.is_some(), "{path} is seen by the camera");
        // A painter's clip matrix takes the box's corner to the same place on its target.
        let c = s.clip_matrix(400, 300).map(f64::from);
        let clip = |x: f64, y: f64| {
            let w = c[3] * x + c[7] * y + c[15];
            [((c[0] * x + c[4] * y + c[12]) / w + 1.0) * 200.0, (1.0 - (c[1] * x + c[5] * y + c[13]) / w) * 150.0]
        };
        let (a, b) = (clip(s.width, s.height), at(&s.target_matrix, s.width, s.height));
        assert!((a[0] - b[0]).abs() < 1e-2 && (a[1] - b[1]).abs() < 1e-2, "{path}: clip {a:?}, target {b:?}");
    }
    // The one inside the tilted precomp is drawn flat there and warped with it.
    assert_ne!(slot("deck/deep").matrix, slot("deck/deep").target_matrix);
    assert_eq!(slot("tilted").matrix, slot("tilted").target_matrix);
    assert!(scene.nodes.iter().any(|n| matches!(n, Node::Plane(_))), "the tilted precomp is a plane");
}
