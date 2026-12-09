//! Draw one frame of a file to a PNG, on the GPU or (`--cpu`) with tiny-skia.
//!
//!   cargo run -p ygg-wgpu --release --example frame -- file.yggab 110 out.png [--cpu]
use ygg_core::{evaluate, Frame};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [file, frame, out] = [&args[0], &args[1], &args[2]];
    let anim = ygg_format::decode(&std::fs::read(file).unwrap()).unwrap_or_else(|e| panic!("{file}: {e}"));
    let images = ygg_software::Images::from_animation(&anim);
    let scene = evaluate(&Frame::fitted(&anim, anim.width as u32, anim.height as u32), frame.parse().unwrap());
    let pixmap = if args.iter().any(|a| a == "--cpu") {
        ygg_software::render(&scene, &images)
    } else {
        ygg_wgpu::Renderer::new().unwrap().render(&scene, &images)
    };
    pixmap.save_png(out).unwrap();
}
