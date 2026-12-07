# ygg-animation-rs

Rust runtime for [ygg-animation](../ygg-animation) files (`.yggab`, `.yggabz`): read the
FlatBuffers binary, evaluate any frame into a scene, draw it on the CPU or on the GPU.

```
.yggab ──ygg-format──▶ Animation ──ygg-core (frame)──▶ Scene ──┬─ ygg-software (tiny-skia)  CPU
                                                                └─ ygg-wgpu     (wgpu)       GPU
```

| Crate | What it is |
|---|---|
| `ygg-format` | The reader. Types generated from `../ygg-animation/schema/animation.fbs` with `flatc --rust --gen-object-api` (`scripts/generate.sh`; `--check` fails when the schema changed), packed paths expanded to vertices, gzip (`.yggabz`) inflated, the same error message as the TypeScript reader for bytes that are not an animation. |
| `ygg-scene` | The seam between "what is on screen at this frame" and "how to draw it": a tree of draws (fill, stroke, rect, image with a transform, paint, alpha, blend), clips, and isolated layers (opacity, blend, masks, matte). Plain data, no GPU types. |
| `ygg-core` | The evaluator: keyframes and easing, motion paths, transforms and parenting, shape trees (rect, ellipse, path, polystar; trim, round corners, repeaters; fill, stroke and gradient stacking), masks, mattes, precomps with time remap, solids, images. A port of `src/player/{properties,geometry,render}.ts`. |
| `ygg-software` | Draws a scene with [tiny-skia](https://crates.io/crates/tiny-skia) (a port of Skia). The reference that needs no GPU. |
| `ygg-wgpu` | Draws a scene with [wgpu](https://wgpu.rs). Vulkan on Linux, the native API elsewhere. One WGSL shader set that WebGPU accepts too. |

```rust
let bytes = std::fs::read("loader.yggab")?;
let anim = ygg_format::decode(&bytes)?;                       // .yggab or .yggabz
let images = ygg_software::Images::from_animation(&anim);
let frame = ygg_core::Frame::fitted(&anim, 960, 960);          // contain-fit into 960x960
let scene = ygg_core::evaluate(&frame, 12.0);                  // frame number, in the file's own frames
let pixmap = ygg_software::render(&scene, &images);            // premultiplied RGBA8

let mut gpu = ygg_wgpu::Renderer::new()?;                      // reuse it between frames
let pixmap = gpu.render(&scene, &images);
```

## How it is checked

The TypeScript player is pixel-checked against lottie-web, and its output is stored as 99 golden PNGs
(33 samples at three frames each). This repo draws the same frames from the same `.yggab` files and
applies the same rule: composite over mid-grey, count the pixels whose worst channel differs by more than
48/255, fail above 0.3% of the picture.

```bash
cargo test --release                  # decode parity with the TS reader (49 files) + both golden tests
cargo run -p ygg-software --release --example golden     # per-frame report, CPU
cargo run -p ygg-wgpu --release --example golden         # per-frame report, GPU
cargo run -p ygg-wgpu --release --example bench -- ../ygg-animation/samples/showcase/*.yggab --size 960
```

The tests look for `../ygg-animation` next to this folder and skip when it is missing (and the GPU
test skips when there is no adapter).

Results at the time of writing: **CPU 99 of 99** frames within 0.3%. **GPU 95 of 99** within 0.3%; the other
four (`alpha-matte` ×3 at 0.34%, `gradients` frame 3 at 2.05%) differ only in edge coverage. WebGPU
offers 4x MSAA at most, Skia's coverage is analytic along x and 4 sub-scanlines along y, and on a large
axis-aligned shape at a sub-pixel position the two land a quarter pixel apart. Those frames are held to
their measured value plus a margin in `crates/ygg-wgpu/tests/golden.rs`. On the five showcase scenes the
two backends differ by at most 0.04% of pixels.

Two deliberate differences from the TS tests: there is no scene dump from TypeScript to compare scene
structure with (the picture is the oracle), and the golden frames were rendered by Chromium's Canvas 2D,
so a real regression can hide inside the tolerance the way edge noise does there.

## What is not done

Said plainly, so nobody finds it by surprise:

- **Text layers draw nothing.** Layout and animators are not ported.
- **No live expressions.** Bake the file first (`npx ygga --bake file.json` in ygg-animation); a property
  with an expression is evaluated from its keyframes only.
- **Mask feather, layer effects, merge paths, pucker & bloat, zig zag, offset path, twist and 3D** are not
  drawn. The TS player does not draw them either: its converter drops them and reports them, so a `.yggab`
  never contains them (see ygg-animation's `docs/spec-rendering.md`).
- **GPU: negative mask expansion** (shrinking a mask) is ignored; growing works. The CPU backend does both.
- **GPU: gradient ramps** are 8-bit with 2048 rows per frame; past that the last stop stands in.
- **GPU: a clip draws its body on its own layer**, so a blend mode set *inside* a clip blends against
  transparency, not against what is behind the clip.
- **GPU: blend modes read a resolved copy of the backdrop**, so the edge pixels of a blended layer see the
  backdrop without its sub-pixel samples.
- **Images**: PNG only (the CPU backend decodes with tiny-skia); pictures shown at under half size are
  drawn from box-filtered halved copies like the TS player does, not from mipmaps.
- **No layer cache** (the TS player's static-layer cache). The scene is rebuilt every frame; at the
  numbers below it has not mattered.
- **No browser build yet.** All five crates `cargo check` for `wasm32-unknown-unknown`, but there is no
  `wasm-bindgen` wrapper, no async renderer constructor and no canvas surface path. `Renderer::new()` blocks
  on the adapter, which a browser forbids. No windowed viewer either.
- **No schema changes.** If the Rust work finds one is needed it goes in `SCHEMA-ISSUES.md` (none yet).

## Speed

`cargo run -p ygg-wgpu --release --example bench`, 60 distinct frames per scene at 960 px on the long side,
AMD Ryzen 7 3800X, AMD Radeon RX 5700 XT (RADV, Vulkan), Linux. Milliseconds per frame, averaged;
`gpu ms` includes copying the picture back to the CPU and waiting for it, so it is a worst case for a
player that would present to a window instead.

| scene | size | scene nodes | evaluate | CPU draw | GPU draw (with readback) |
|---|---|---|---|---|---|
| aurora | 960×600 | 74 | 0.07 | 6.66 | 1.76 |
| loader | 960×960 | 11 | 0.01 | 0.88 | 0.88 |
| orbits | 960×960 | 10 | 0.01 | 2.09 | 0.97 |
| skyline | 960×540 | 574 | 0.56 | 14.71 | 4.95 |
| swarm | 960×960 | 361 | 0.28 | 4.22 | 2.88 |

These are not comparable with the TypeScript player's published numbers: different machine path
(Canvas 2D in a browser vs. native), different frame sizes, and the TS player has a layer cache. Do not put them
side by side. Only one machine was measured.

### Against the TypeScript player

Same machine (Ryzen 7 3800X, RX 5700 XT), same scenes at their native composition size, 1x. The TS side is `npm run bench:render` in `ygg-animation`: the Canvas 2D player in headless Chromium 158 (software raster), median of five passes of 36 frames, including a pixel read-back so the raster is inside the timing. The Rust side is `cargo run -p ygg-wgpu --release --example bench -- <files> --frames 120`, three runs (they agree within a few percent). Rust times include allocating the output pixmap; the GPU time includes reading the picture back to the CPU, which a real presenter would not do.

| scene (size) | TS ms/frame | Rust CPU | Rust GPU |
|---|---|---|---|
| loader 320x320 | 0.26 | 0.21 | 0.36 |
| orbits 400x400 | 0.29 | 0.68 | 0.48 |
| aurora 480x300 | 1.15 | 1.96 | 1.30 |
| swarm 520x520 | 1.96 | 2.30 | 2.50 |
| skyline 640x360 | 5.40 | 8.90 | 4.70 |

What this says, and does not say:
- **Per frame, Rust is not faster than the TS player at these sizes.** The Rust CPU backend (tiny-skia) is 1.2x to 2.3x slower than Chromium's Skia on four of five scenes; it is level only on the lightest one. The TS player's static-layer cache is not the reason: with it off the TS numbers barely move (aurora 1.13, orbits 0.30, skyline 5.60, swarm 2.13). The cause is not found; tiny-skia's pipeline and per-frame allocation are the first suspects, and nothing has been profiled.
- **The GPU backend only pays off as the picture grows.** At native size it is about level with TS and, on swarm, slower, because most of the time is CPU-side path flattening and draw setup, which grows with node count rather than pixels. At 960px it beats Rust's own CPU by 1.2x to 3.8x (table above), but there is no TS figure at 960px.
- **Evaluating a frame is cheap** (0.01 to 0.57 ms, skyline's 574 nodes the high end), so what is left is drawing.
- **Loading is where Rust is clearly ahead.** Bytes to decoded tree over the eleven files in `samples/real`, median of 25 runs:

| | total ms |
|---|---|
| TS `deserialize` of .yggab (node) | 23.6 |
| Rust `decode` of .yggab | 7.9 (8.4 with the first frame evaluated) |

  That is about 3x the TS reader on the same bytes. Node and native are different environments, so read it as the order of magnitude; `.yggabz` adds a gunzip on both sides and was not measured in Rust. Run it with `cargo run -p ygg-software --release --example load -- <files>`.
- **Not measured:** video-style sustained playback, battery or memory use, a browser build of the Rust runtime (the comparison there would be WebAssembly against JS), a real GPU present with no read-back, and any machine other than this one.

### Heavy scenes, against lottie-web and the TS player

`npx tsx bench/generate-heavy.ts <dir>` in `ygg-animation` writes four kinds of scene at 1280x720 and 1920x1080: `swarm` (moving shape layers), `morph` (animating bezier blobs), `gradient` (gradient fill plus stroke), `overlap` (large translucent circles, pixel fill). Browser side: `FLUSH=gpu node bench/render.mjs <dir>/720 --frames=24 --passes=3`, headless Chromium 158 with its canvas on the GPU. Rust side: the `gpu draw` column of the bench example (submit and wait, no read-back). Same machine and GPU for all three. One run each; treat differences under about 20% as noise. Milliseconds per frame:

| scene | lottie-web 720 | TS 720 | Rust GPU 720 | lottie-web 1080 | TS 1080 | Rust GPU 1080 |
|---|---|---|---|---|---|---|
| swarm 500 | 9.2 | 7.5 | 4.3 | 13.3 | 11.5 | 4.4 |
| swarm 2000 | 30.1 | 21.9 | 13.3 | 31.9 | 23.9 | 13.2 |
| swarm 8000 | 105.7 | 72.2 | 49.1 | 106.5 | 80.2 | 54.5 |
| morph 200 | 7.7 | 5.8 | 2.3 | 12.4 | 9.5 | 3.0 |
| morph 1000 | 23.9 | 13.7 | 7.9 | 34.6 | 19.2 | 10.0 |
| gradient 200 | 13.5 | 13.1 | 6.6 | 16.8 | 13.7 | 7.3 |
| gradient 1000 | 53.2 | 46.3 | 29.7 | 45.2 | 50.4 | 34.0 |
| overlap 100 | 6.0 | 4.3 | 1.7 | 8.8 | 8.5 | 2.4 |
| overlap 400 | 8.8 | 7.5 | 5.0 | 13.4 | 13.3 | 7.3 |

- Rust GPU is faster than lottie-web on all 18 (1.3x to 4.2x) and faster than the TS player on all 18.
- The TS player is ahead of lottie-web by 1.3x to 1.8x on moving layers and morphing paths, and mostly level on gradient and fill-bound scenes (0.9x to 1.4x).
- All three grow about linearly with node count. At 8000 layers evaluation alone is 9 ms, and the Rust GPU path spends most of its 50 ms preparing draws on the CPU (no batching or instancing across layers).
- **Rust CPU is not competitive when pixels dominate:** overlap 400 takes 88 ms at 720 and 183 ms at 1080, several times either browser player. It is ahead of CPU-canvas lottie-web only on `swarm`.
- **Time to first frame is a weak spot of the TS player on heavy flat scenes:** 0.6x to 0.9x of lottie-web's speed on swarm, gradient and overlap, faster only on morph. Not investigated. The Rust runtime was not timed this way.
- A browser bench that reads a pixel back from the canvas under test (`getImageData`, the default of `bench:render`) moves Chromium to its CPU canvas. The native-size table above was measured that way, so it compares Rust against CPU-canvas TS.

## Design notes

- **GPU fills are stencil-then-cover** on a 4x MSAA target: the polygon goes into the stencil as triangle
  fans (non-zero via increment/decrement wrap, even-odd via invert), then a covering quad draws the paint
  wherever the stencil is set and clears it again. Curves are flattened on the CPU to 0.04 px.
- **Strokes and dashes are expanded on the CPU** by tiny-skia's stroker, then filled non-zero, so caps,
  joins, miter limits and dashes match the CPU backend and Canvas 2D. A GPU stroker is a later optimisation.
- **Gradients** are a 256-texel ramp per gradient draw in a ramp texture; the fragment shader evaluates the
  linear or two-point radial geometry (the focal point inside the circle, as lottie-web does).
- **Layers** (isolated opacity, clips, masks, mattes, blend modes) render into pooled offscreen targets
  (MSAA colour + resolve + stencil) and are composited with fullscreen passes. Mask accumulation, matte
  application and normal compositing are fixed-function blends; the 16 blend modes are WGSL.
- **Limits.** Developed against WebGPU's default limits; nothing asks for more.
- **Faithfulness quirks kept on purpose** (from the TS player, so pictures agree): JS `Math.round` for
  rounding, f64 maths with f32 schema values, solids floor `channel*255` while gradient stops round, a
  directly drawn precomp layer ignores its own blend mode, a single plain mask on a single-paint layer is a
  clip.

## Layout

```
crates/ygg-format/    reader (generated types + decode); examples/summary.rs; tests/decode.rs
crates/ygg-scene/     scene tree, Affine
crates/ygg-core/      properties.rs (keyframes), geometry.rs (shapes, trim, round corners), eval.rs (layers, shapes)
crates/ygg-software/  tiny-skia backend; examples/golden.rs; tests/golden.rs
crates/ygg-wgpu/      wgpu backend: lib.rs, tess.rs, fill.wgsl, blit.wgsl, image.wgsl; examples/{golden,bench}.rs; tests/golden.rs
scripts/generate.sh   regenerate the flatc output (--check to verify it is current)
```

MIT.
