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

The TypeScript player is pixel-checked against lottie-web, and its output is stored as golden PNGs, three frames per sample. This runtime draws 36 of the samples (108 frames; the rest need text
or shaping). It draws the same frames from the same `.yggab` files and
applies the same rule: composite over mid-grey, count the pixels whose worst channel differs by more than
48/255, fail above 0.3% of the picture.

```bash
cargo test --release                  # decode parity with the TS reader (every sample) + both golden tests
cargo run -p ygg-software --release --example golden     # per-frame report, CPU
cargo run -p ygg-wgpu --release --example golden         # per-frame report, GPU
cargo run -p ygg-wgpu --release --example frame -- f.yggab 30 out.png [--cpu]   # one frame to PNG
cargo run -p ygg-wgpu --release --example bench -- ../ygg-animation/samples/showcase/*.yggab --size 960
```

The tests look for `../ygg-animation` next to this folder and skip when it is missing (and the GPU
test skips when there is no adapter).

Results at the time of writing: **CPU 105 of 105** frames within 0.3%. **GPU 101 of 105** within 0.3%; the other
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
- **Mask feather, layer effects other than Gaussian blur and drop shadow, merge paths, pucker & bloat, zig zag, offset path and twist** are not
  drawn. The TS player does not draw them either: its converter drops them and reports them, so a `.yggab`
  never contains them (see ygg-animation's `docs/spec-rendering.md`).
- **Filters on a layer that holds a 3D layer or a slot** take in nothing from outside the picture (a filtered
  layer is otherwise drawn on a surface grown by the blur's reach, as in the TS player).
- **3D: a tilted layer is drawn flat on a surface the size of the picture**, so one much larger than the
  picture is softer than in the TS player.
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
- **No windowed viewer**, and the browser build is not published to npm (build it yourself, below).

## In the browser

The same evaluator and GPU renderer compiled to WebAssembly, drawing with WebGPU (`crates/ygg-web`).

**1. Tools (once)**

```bash
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.130   # must equal the wasm-bindgen version in Cargo.lock
```

**2. Build** into `web/pkg/` (an ES module and a `.wasm` file, about 1.3 MB, 400 kB gzipped):

```bash
scripts/build-web.sh
```

**3. Try the demo.** It must be served over HTTP (not opened as a file), and WebGPU needs `localhost` or HTTPS:

```bash
cp ../ygg-animation/samples/showcase/aurora.yggab web/demo.yggab
python3 -m http.server 8088 --bind 127.0.0.1 -d web
# open http://127.0.0.1:8088/          or  ?file=other.yggab for another file in web/
```

**4. Use it in your page.** Copy `web/pkg/` and `web/ygg-player.js` next to each other, and serve `.wasm` as `application/wasm`:

```html
<canvas id="stage" style="width: 480px; height: 300px"></canvas>
<script type="module">
  import { playYgg } from './ygg-player.js';
  const animation = await playYgg(document.getElementById('stage'), 'aurora.yggab', { loop: true });
  // animation.pause(); animation.play(); animation.seek(45); animation.stop();
</script>
```

Give the canvas a CSS size: the helper sizes its pixels from that and the device pixel ratio.

**Without the helper**, the wasm module only draws the frame you ask for:

```js
import init, { YggPlayer } from './pkg/ygg_web.js';
await init();
const bytes = new Uint8Array(await (await fetch('aurora.yggab')).arrayBuffer()); // .yggabz works too
const player = await YggPlayer.create(canvas, bytes);  // rejects without WebGPU
player.render(30);                                      // draws frame 30 at canvas.width x canvas.height
// player.width, height, frameRate, inPoint, outPoint
await player.finished();                                // resolves when the GPU is done (for timing)
player.free();
```

**3D layers and cameras** are drawn, as the TS player draws them: a tilted layer is a `Node::Plane`, warped into
place by either backend.

**Slot layers** (places for the host's own content) play with the slots empty. `Scene::slots` lists each one's path, size, opacity, perspective matrix, model matrix and camera, and its `Node::Slot` marks where it sits in the stack. In `ygg-wgpu`, `set_slot_painter` lets a host draw GPU slots, composited in place; element slots stay empty, and the CPU backend and browser build draw neither.

**Limits.** WebGPU only, with no fallback: where `navigator.gpu` is missing, use the TypeScript player. Same gaps as the native runtime (no text layers, no live expressions). Only tried in Chromium 158 on Linux with an AMD GPU; Safari, Firefox and mobile are untested. On Linux, Chromium may need `--enable-unsafe-webgpu --enable-features=Vulkan`.

**Check it** with `node scripts/web-check.mjs golden` (headless Chromium: 101 of 105 golden frames, the same four as native) or `node scripts/web-check.mjs bench <dir>`.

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

*Native-size run from before the GPU batching work, so the Rust GPU column is now pessimistic; not re-measured.*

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
- **Not measured:** video-style sustained playback, battery or memory use, a real GPU present with no read-back, and any machine other than this one.

### Heavy scenes, against lottie-web and the TS player

`npx tsx bench/generate-heavy.ts <dir>` in `ygg-animation` writes four kinds of scene at 1280x720 and 1920x1080: `swarm` (moving shape layers), `morph` (animating bezier blobs), `gradient` (gradient fill plus stroke), `overlap` (large translucent circles, pixel fill). Same machine and GPU for all four players, one run each; treat differences under about 20% as noise.
- lottie-web and TS: `FLUSH=gpu node bench/render.mjs <dir>/720 --frames=24 --passes=3` (headless Chromium 158, canvas on the GPU).
- Rust WASM: `node scripts/web-check.mjs bench <dir>/720` (same browser, WebGPU, waits for `onSubmittedWorkDone` each frame).
- Rust native: the `gpu draw` column of the bench example (submit and wait, no read-back).

Milliseconds per frame:

| 1280x720 | lottie-web | TS | Rust WASM | Rust native |
|---|---|---|---|---|
| swarm 500 | 9.7 | 7.7 | 7.8 | 1.8 |
| swarm 2000 | 28.0 | 19.2 | 14.3 | 7.0 |
| swarm 8000 | 110.6 | 77.9 | 56.3 | 31.5 |
| morph 200 | 6.8 | 5.0 | 6.2 | 1.8 |
| morph 1000 | 24.2 | 12.7 | 20.0 | 8.5 |
| gradient 200 | 11.3 | 9.4 | 11.0 | 4.5 |
| gradient 1000 | 42.5 | 30.7 | 37.1 | 21.6 |
| overlap 100 | 4.3 | 4.1 | 4.5 | 1.2 |
| overlap 400 | 9.5 | 8.2 | 9.7 | 4.7 |

- **Native** is ahead of every browser player on all nine, and again on 1080p (run separately: 1.6 to 46 ms).
- **WASM is not a clear win over the TS player.** It is ahead on 2000 and 8000 moving layers (1.3x to 1.4x), level on 500, and behind on morphing paths (up to 1.6x), gradients and large fills. It is ahead of lottie-web on the larger scenes and level or slightly behind on the small ones. The gap to native (1.6x to 4x) is not investigated; SIMD (on) changed little.
- All grow about linearly with node count.
- **Rust CPU is not competitive when pixels dominate:** overlap 400 takes about 90 ms at 720 and 180 ms at 1080. The browser build has no CPU path.
- **Time to first frame is a weak spot of the TS player on heavy flat scenes:** 0.3x to 0.7x of lottie-web's speed on several. Not investigated.
- A browser bench that reads a pixel back from the canvas under test (`getImageData`, the default of `bench:render`) moves Chromium to its CPU canvas. The native-size table above was measured that way.

## Design notes

- Runs of convex shapes are drawn in one call with no stencil step; each vertex names its paint in a storage buffer. Non-convex shapes and strokes are stencil-then-cover, one at a time.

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
crates/ygg-web/       wasm-bindgen wrapper (YggPlayer)
web/                  ygg-player.js (playback loop), demo page; pkg/ is built
scripts/build-web.sh  build web/pkg; web-check.mjs runs golden frames and benchmarks in Chromium
crates/ygg-wgpu/      wgpu backend: lib.rs, tess.rs, fill.wgsl, blit.wgsl, image.wgsl; examples/{golden,bench}.rs; tests/golden.rs
scripts/generate.sh   regenerate the flatc output (--check to verify it is current)
```

MIT.
