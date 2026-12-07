//! Every golden frame of ygg-animation, drawn by ygg-core + ygg-software, must match within the
//! TS player's own rule (see examples/golden.rs for the per-frame report).
use tiny_skia::Pixmap;
use ygg_core::{evaluate, Frame};

#[test]
fn golden_frames_match() {
    let repo = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../ygg-animation");
    if !repo.join("golden").exists() {
        eprintln!("ygg-animation checkout not found next to this repo; skipping");
        return;
    }
    let mut failures = Vec::new();
    let mut checked = 0;
    for entry in std::fs::read_dir(repo.join("golden")).unwrap().flatten() {
        let file = entry.file_name().to_string_lossy().to_string();
        let Some(name) = file.strip_suffix("-0.png") else { continue };
        let anim = match ygg_format::decode(&std::fs::read(repo.join("samples").join(format!("{name}.yggab"))).unwrap()) {
            Ok(anim) => anim,
            // Features this runtime says it cannot draw.
            Err(ygg_format::DecodeError::NeedsFeature(_)) => continue,
            Err(e) => panic!("{name}: {e}"),
        };
        let images = ygg_software::Images::from_animation(&anim);
        let frame = Frame::fitted(&anim, anim.width as u32, anim.height as u32);
        for (k, t) in [0.05f64, 0.5, 0.95].iter().enumerate() {
            let (ip, op) = (anim.in_point as f64, anim.out_point as f64);
            let f = ((ip + (op - 1.0 - ip) * t) * 100.0).round() / 100.0;
            let out = ygg_software::render(&evaluate(&frame, f), &images);
            let golden = Pixmap::load_png(repo.join("golden").join(format!("{name}-{k}.png"))).unwrap();
            assert_eq!((out.width(), out.height()), (golden.width(), golden.height()), "{name}-{k} size");
            let over = |p: &[u8], c: usize| p[c] as f32 + 128.0 * (255.0 - p[3] as f32) / 255.0;
            let bad = out.data().chunks_exact(4).zip(golden.data().chunks_exact(4)).filter(|(a, b)| (0..3).any(|c| (over(a, c) - over(b, c)).abs() > 48.0)).count();
            let pct = bad as f64 / (out.width() * out.height()) as f64 * 100.0;
            checked += 1;
            if pct > 0.3 {
                failures.push(format!("{name}-{k}: {pct:.3}%"));
            }
        }
    }
    assert!(checked >= 99, "only {checked} golden frames found");
    assert!(failures.is_empty(), "frames over 0.3%: {failures:?}");
}
