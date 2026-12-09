// Layer filters (src/player/filters.ts): a one-axis Gaussian blur on premultiplied pixels (outside the layer is
// transparent), run once per axis; and a drop shadow's source, the layer's alpha in one colour, moved.

struct Params {
    dir: vec2<f32>,     // (1, 0) or (0, 1) for a blur
    sigma: f32,
    mode: f32,          // 0 blur, 1 shadow source
    color: vec4<f32>,   // shadow colour, premultiplied
    offset: vec2<f32>,  // shadow offset in pixels
    pad: vec2<f32>,
};
@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var src: texture_2d<f32>;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let x = f32((i << 1u) & 2u);
    let y = f32(i & 2u);
    return vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
}

fn load(p: vec2<i32>) -> vec4<f32> {
    let size = vec2<i32>(textureDimensions(src));
    if (p.x < 0 || p.y < 0 || p.x >= size.x || p.y >= size.y) { return vec4<f32>(0.0); }
    return textureLoad(src, p, 0);
}

@fragment
fn fs(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let p = vec2<i32>(floor(pos.xy));
    if (params.mode > 0.5) {
        return params.color * load(p - vec2<i32>(round(params.offset))).a;
    }
    let r = i32(ceil(3.0 * params.sigma));
    let d = vec2<i32>(params.dir);
    var sum = vec4<f32>(0.0);
    var total = 0.0;
    for (var k = -r; k <= r; k++) {
        let w = exp(-f32(k * k) / (2.0 * params.sigma * params.sigma));
        sum += w * load(p + d * k);
        total += w;
    }
    return sum / total;
}
