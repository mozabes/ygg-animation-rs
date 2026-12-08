// A flat picture (the top left of a layer-sized texture) drawn through a 3x3 perspective matrix.
struct Warp {
    c0: vec4<f32>,   // the matrix's columns: picture pixels to target pixels (X, Y, W)
    c1: vec4<f32>,
    c2: vec4<f32>,
    size: vec4<f32>, // target (and texture) size, then the picture's
};
@group(0) @binding(0) var<uniform> warp: Warp;
@group(0) @binding(1) var samp: sampler;
@group(0) @binding(2) var src: texture_2d<f32>;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs(@builtin(vertex_index) i: u32) -> VsOut {
    var corners = array<vec2<f32>, 6>(vec2(0.0, 0.0), vec2(1.0, 0.0), vec2(1.0, 1.0), vec2(0.0, 0.0), vec2(1.0, 1.0), vec2(0.0, 1.0));
    let p = corners[i] * warp.size.zw;
    let q = warp.c0.xyz * p.x + warp.c1.xyz * p.y + warp.c2.xyz;
    var o: VsOut;
    o.pos = vec4<f32>(2.0 * q.x / warp.size.x - q.z, q.z - 2.0 * q.y / warp.size.y, 0.0, q.z);
    o.uv = p / warp.size.xy;
    return o;
}

// Four samples across the pixel, so a shrunk picture does not shimmer.
@fragment
fn fs(in: VsOut) -> @location(0) vec4<f32> {
    let dx = dpdx(in.uv);
    let dy = dpdy(in.uv);
    return 0.25 * (
        textureSampleLevel(src, samp, in.uv - 0.375 * dx - 0.125 * dy, 0.0) + textureSampleLevel(src, samp, in.uv + 0.125 * dx - 0.375 * dy, 0.0) +
        textureSampleLevel(src, samp, in.uv - 0.125 * dx + 0.375 * dy, 0.0) + textureSampleLevel(src, samp, in.uv + 0.375 * dx + 0.125 * dy, 0.0));
}
