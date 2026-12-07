//! One line per file, the same fields and order as ygg-animation/scripts/summary.mts.
use std::path::Path;
use ygg_format::*;

#[derive(Default)]
struct Sum {
    layers: usize,
    shapes: usize,
    paths: usize,
    verts: usize,
    vsum: f64,
}

impl Sum {
    fn add_verts(&mut self, v: &[f32]) {
        self.verts += v.len();
        for x in v {
            self.vsum += *x as f64;
        }
    }
    fn path_value(&mut self, v: &PathValueT) {
        match v {
            PathValueT::StaticPath(p) => {
                self.paths += 1;
                self.add_verts(p.vertices.as_deref().unwrap_or(&[]));
            }
            PathValueT::AnimatedPath(a) => {
                for k in a.keyframes.iter().flatten() {
                    self.paths += 1;
                    self.add_verts(k.vertices.as_deref().unwrap_or(&[]));
                }
            }
            _ => {}
        }
    }
    fn shapes(&mut self, list: &[ShapeT]) {
        for s in list {
            self.shapes += 1;
            match &s.item {
                ShapeItemT::PathShape(p) => self.path_value(&p.path),
                ShapeItemT::GroupShape(g) => self.shapes(g.shapes.as_deref().unwrap_or(&[])),
                _ => {}
            }
        }
    }
    fn layers(&mut self, list: &[LayerT]) {
        for l in list {
            self.layers += 1;
            if let LayerContentT::ShapeLayer(sl) = &l.content {
                self.shapes(sl.shapes.as_deref().unwrap_or(&[]));
            }
            for m in l.masks.iter().flatten() {
                self.path_value(&m.path);
            }
        }
    }
}

fn main() {
    for file in std::env::args().skip(1) {
        let bytes = std::fs::read(&file).unwrap();
        let a = match decode(&bytes) {
            Ok(a) => a,
            Err(e) => {
                println!("{} ERROR {e}", Path::new(&file).file_name().unwrap().to_string_lossy());
                continue;
            }
        };
        let mut s = Sum::default();
        s.layers(a.layers.as_deref().unwrap_or(&[]));
        for p in a.precomps.iter().flatten() {
            s.layers(p.layers.as_deref().unwrap_or(&[]));
        }
        println!(
            "{} layers={} precomps={} images={} shapes={} paths={} verts={} vsum={}",
            Path::new(&file).file_name().unwrap().to_string_lossy(),
            s.layers,
            a.precomps.as_ref().map_or(0, |v| v.len()),
            a.images.as_ref().map_or(0, |v| v.len()),
            s.shapes,
            s.paths,
            s.verts,
            fmt_sum(s.vsum)
        );
    }
}

/// JS prints `Math.round(x*1000)/1000` with the shortest representation: 0 -> "0", 1.5 -> "1.5".
fn fmt_sum(x: f64) -> String {
    let r = (x * 1000.0).round() / 1000.0;
    if r == r.trunc() { format!("{}", r as i64) } else { format!("{r}") }
}
