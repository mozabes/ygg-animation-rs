//! Time from bytes in memory to a decoded animation (and to an evaluated first frame).
//!
//!   cargo run -p ygg-software --release --example load -- file.yggab ... [--runs 25]
use std::time::Instant;
use ygg_core::{evaluate, Frame};

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[v.len() / 2]
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let runs = args.iter().position(|a| a == "--runs").map_or(25, |i| args[i + 1].parse().unwrap());
    println!("{:<12} {:>10} {:>12} {:>14}", "file", "bytes", "decode ms", "+ eval f0 ms");
    let (mut td, mut te) = (0.0, 0.0);
    for file in args.iter().filter(|a| a.ends_with(".yggab")) {
        let bytes = std::fs::read(file).unwrap();
        let time = |f: &dyn Fn()| {
            for _ in 0..3 { f(); }
            median((0..runs).map(|_| { let t = Instant::now(); f(); t.elapsed().as_secs_f64() * 1000.0 }).collect())
        };
        let d = time(&|| { std::hint::black_box(ygg_format::decode(&bytes).unwrap()); });
        let e = time(&|| {
            let a = ygg_format::decode(&bytes).unwrap();
            let fr = Frame::fitted(&a, a.width as u32, a.height as u32);
            std::hint::black_box(evaluate(&fr, a.in_point as f64));
        });
        td += d; te += e;
        let name = std::path::Path::new(file).file_stem().unwrap().to_string_lossy().to_string();
        println!("{name:<12} {:>10} {d:>12.2} {e:>14.2}", bytes.len());
    }
    println!("{:<12} {:>10} {td:>12.2} {te:>14.2}", "TOTAL", "");
}
