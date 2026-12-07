//! Draw .yggab files on both backends: how long a frame takes, and how far the GPU picture is
//! from the CPU one at the middle frame.
//!
//!   cargo run -p ygg-wgpu --release --example bench -- file.yggab ... [--size 960] [--frames 60]
use std::time::Instant;
use ygg_core::{evaluate, Frame};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let opt = |name: &str, default: u32| args.iter().position(|a| a == name).map_or(default, |i| args[i + 1].parse().unwrap());
    let (size, frames) = (opt("--size", 0), opt("--frames", 60));
    let files: Vec<&String> = args.iter().enumerate().filter(|(_, a)| a.ends_with(".yggab") || a.ends_with(".yggabz")).map(|(_, a)| a).collect();
    let mut gpu = ygg_wgpu::Renderer::new().expect("GPU");
    println!("adapter: {} · frames per measurement: {frames}", gpu.adapter_name);
    println!("{:<14} {:>9} {:>7} {:>10} {:>10} {:>10} {:>10} {:>9}", "file", "size", "nodes", "eval ms", "cpu ms", "gpu ms", "gpu draw", "gpu vs cpu");
    for file in files {
        let anim = ygg_format::decode(&std::fs::read(file).unwrap()).unwrap();
        let images = ygg_software::Images::from_animation(&anim);
        let (w, h) = if size > 0 {
            let s = size as f64 / anim.width.max(anim.height) as f64;
            ((anim.width as f64 * s).round() as u32, (anim.height as f64 * s).round() as u32)
        } else {
            (anim.width as u32, anim.height as u32)
        };
        let fr = Frame::fitted(&anim, w, h);
        let (ip, op) = (anim.in_point as f64, anim.out_point as f64);
        let at = |k: u32| ip + (op - 1.0 - ip) * (k as f64 / frames as f64);
        // Warm up (pipelines, caches).
        let warm = evaluate(&fr, at(frames / 2));
        let _ = gpu.render(&warm, &images);
        let nodes = warm.count();
        let t = Instant::now();
        let scenes: Vec<_> = (0..frames).map(|k| evaluate(&fr, at(k))).collect();
        let eval_ms = t.elapsed().as_secs_f64() * 1000.0 / frames as f64;
        let t = Instant::now();
        for s in &scenes {
            std::hint::black_box(ygg_software::render(s, &images));
        }
        let cpu_ms = t.elapsed().as_secs_f64() * 1000.0 / frames as f64;
        let t = Instant::now();
        for s in &scenes {
            std::hint::black_box(gpu.render(s, &images));
        }
        let gpu_ms = t.elapsed().as_secs_f64() * 1000.0 / frames as f64;
        let t = Instant::now();
        for s in &scenes {
            gpu.draw(s, &images);
        }
        let draw_ms = t.elapsed().as_secs_f64() * 1000.0 / frames as f64;
        let (a, b) = (ygg_software::render(&warm, &images), gpu.render(&warm, &images));
        let over = |p: &[u8], c: usize| p[c] as f32 + 128.0 * (255.0 - p[3] as f32) / 255.0;
        let bad = a.data().chunks_exact(4).zip(b.data().chunks_exact(4)).filter(|(x, y)| (0..3).any(|c| (over(x, c) - over(y, c)).abs() > 48.0)).count();
        let name = std::path::Path::new(file).file_stem().unwrap().to_string_lossy().to_string();
        println!("{name:<14} {:>9} {nodes:>7} {eval_ms:>10.2} {cpu_ms:>10.2} {gpu_ms:>10.2} {draw_ms:>10.2} {:>8.3}%", format!("{w}x{h}"), bad as f64 / (w * h) as f64 * 100.0);
    }
}
