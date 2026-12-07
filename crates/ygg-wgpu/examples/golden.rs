//! Render every sample at the three golden frames and compare with ygg-animation/golden/*.png
//! the way scripts/golden.mjs does: composite over mid-grey, count pixels whose worst channel
//! differs by more than 48/255; a picture passes under 0.3%.
//!
//!   cargo run -p ygg-wgpu --release --example golden [-- name...] [--save DIR] [--threshold 0.3]
use std::path::PathBuf;
use tiny_skia::Pixmap;
use ygg_core::{evaluate, Frame};

fn over(p: &[u8], k: usize) -> f32 {
    // premultiplied channel + grey through the remaining alpha
    p[k] as f32 + 128.0 * (255.0 - p[3] as f32) / 255.0
}

pub fn diff(a: &Pixmap, b: &Pixmap) -> (f64, f64) {
    let mut bad = 0usize;
    let mut sum = 0f64;
    for (x, y) in a.data().chunks_exact(4).zip(b.data().chunks_exact(4)) {
        let mut m = 0f32;
        for k in 0..3 {
            m = m.max((over(x, k) - over(y, k)).abs());
        }
        sum += m as f64;
        if m > 48.0 {
            if std::env::var("WHY").is_ok() && bad < 6 {
                let i = (x.as_ptr() as usize - a.data().as_ptr() as usize) / 4;
                println!("  bad px ({}, {}): ours {:?} golden {:?}", i % a.width() as usize, i / a.width() as usize, x, y);
            }
            bad += 1;
        }
    }
    let px = (a.width() * a.height()) as f64;
    (bad as f64 / px * 100.0, sum / px)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let save = args.iter().position(|a| a == "--save").map(|i| PathBuf::from(&args[i + 1]));
    let limit: f64 = args.iter().position(|a| a == "--threshold").map_or(0.3, |i| args[i + 1].parse().unwrap());
    let only: Vec<&String> = args.iter().enumerate().filter(|(i, a)| !a.starts_with("--") && (*i == 0 || !args[*i - 1].starts_with("--"))).map(|(_, a)| a).collect();
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../ygg-animation");
    let mut names: Vec<String> = std::fs::read_dir(repo.join("golden"))
        .unwrap()
        .flatten()
        .filter_map(|e| e.file_name().to_string_lossy().strip_suffix("-0.png").map(String::from))
        .collect();
    names.sort();
    let mut gpu = ygg_wgpu::Renderer::new().expect("GPU"); println!("adapter: {}", gpu.adapter_name);
    let mut failed = 0;
    let mut total = 0;
    for name in names.iter().filter(|n| only.is_empty() || only.iter().any(|o| *o == *n)) {
        let bytes = std::fs::read(repo.join("samples").join(format!("{name}.yggab"))).unwrap();
        let Ok(anim) = ygg_format::decode(&bytes) else { continue };
        let images = ygg_software::Images::from_animation(&anim);
        let (w, h) = (anim.width as u32, anim.height as u32);
        let frame = Frame::fitted(&anim, w, h);
        for (k, t) in [0.05f64, 0.5, 0.95].iter().enumerate() {
            let (ip, op) = (anim.in_point as f64, anim.out_point as f64);
            // JS: +(ip + (op - 1 - ip) * t).toFixed(2)
            let f = ((ip + (op - 1.0 - ip) * t) * 100.0).round() / 100.0;
            let scene = evaluate(&frame, f);
            let out = gpu.render(&scene, &images);
            if let Some(dir) = &save {
                std::fs::create_dir_all(dir).unwrap();
                out.save_png(dir.join(format!("{name}-{k}.png"))).unwrap();
            }
            let golden = Pixmap::load_png(repo.join("golden").join(format!("{name}-{k}.png"))).unwrap();
            total += 1;
            if golden.width() != out.width() || golden.height() != out.height() {
                failed += 1;
                println!("SIZE {name}-{k}: {}x{} vs golden {}x{}", out.width(), out.height(), golden.width(), golden.height());
                continue;
            }
            let (bad, mean) = diff(&out, &golden);
            let flag = if bad > limit { failed += 1; "DIFF" } else { "ok  " };
            println!("{flag} {name}-{k} frame {f:<7} {bad:6.3}% bad, mean {mean:.3}");
        }
    }
    println!("{} of {} golden frames within {}%", total - failed, total, limit);
    std::process::exit(if failed > 0 { 1 } else { 0 });
}
