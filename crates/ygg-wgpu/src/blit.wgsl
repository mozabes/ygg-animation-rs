// Whole-layer passes: copy a layer onto another (fixed-function blending picks add / subtract /
// intersect / difference / matte), optionally turning it into a luminance matte or inverting its
// coverage, or compute one of the 16 blend modes against a copy of the backdrop.

struct Params {
    opacity: f32,
    luma: f32,      // 0 none, 1 luminance
    invert: f32,    // 1 inverts the result
    mode: f32,      // blend mode index (fs_blend)
    offset: vec2<f32>, // read src this many pixels right of and below the target pixel (a grown layer)
    pad: vec2<f32>,
};
@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var samp: sampler;
@group(0) @binding(2) var src: texture_2d<f32>;
@group(0) @binding(3) var backdrop: texture_2d<f32>;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs(@builtin(vertex_index) i: u32) -> VsOut {
    var o: VsOut;
    let x = f32((i << 1u) & 2u);
    let y = f32(i & 2u);
    o.pos = vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
    o.uv = vec2<f32>(x, y);
    return o;
}

fn fetch(in: VsOut) -> vec4<f32> {
    var uv = in.uv;
    if (params.offset.x != 0.0 || params.offset.y != 0.0) {
        uv = (in.pos.xy + params.offset) / vec2<f32>(textureDimensions(src));
    }
    var c = textureSampleLevel(src, samp, uv, 0.0);
    if (params.luma > 0.5) {
        var rgb = vec3<f32>(0.0);
        if (c.a > 0.0) { rgb = c.rgb / c.a; }
        let l = (0.2125 * rgb.r + 0.7154 * rgb.g + 0.0721 * rgb.b) * c.a;
        c = vec4<f32>(l);
    }
    if (params.invert > 0.5) {
        c = vec4<f32>(1.0) - c;
    }
    return c * params.opacity;
}

@fragment
fn fs_plain(in: VsOut) -> @location(0) vec4<f32> {
    return fetch(in);
}

fn lum(c: vec3<f32>) -> f32 { return 0.3 * c.r + 0.59 * c.g + 0.11 * c.b; }
fn clip_color(c_in: vec3<f32>) -> vec3<f32> {
    var c = c_in;
    let l = lum(c);
    let n = min(c.r, min(c.g, c.b));
    let x = max(c.r, max(c.g, c.b));
    if (n < 0.0) { c = l + (c - l) * l / (l - n); }
    if (x > 1.0) { c = l + (c - l) * (1.0 - l) / (x - l); }
    return c;
}
fn set_lum(c: vec3<f32>, l: f32) -> vec3<f32> { return clip_color(c + (l - lum(c))); }
fn sat(c: vec3<f32>) -> f32 { return max(c.r, max(c.g, c.b)) - min(c.r, min(c.g, c.b)); }
fn set_sat(c: vec3<f32>, s: f32) -> vec3<f32> {
    let mx = max(c.r, max(c.g, c.b));
    let mn = min(c.r, min(c.g, c.b));
    if (mx > mn) { return (c - mn) * s / (mx - mn); }
    return vec3<f32>(0.0);
}

fn soft_light_ch(cb: f32, cs: f32) -> f32 {
    if (cs <= 0.5) {
        return cb - (1.0 - 2.0 * cs) * cb * (1.0 - cb);
    }
    var d = sqrt(cb);
    if (cb <= 0.25) { d = ((16.0 * cb - 12.0) * cb + 4.0) * cb; }
    return cb + (2.0 * cs - 1.0) * (d - cb);
}
fn dodge_ch(cb: f32, cs: f32) -> f32 {
    if (cb == 0.0) { return 0.0; }
    if (cs >= 1.0) { return 1.0; }
    return min(1.0, cb / (1.0 - cs));
}
fn burn_ch(cb: f32, cs: f32) -> f32 {
    if (cb >= 1.0) { return 1.0; }
    if (cs <= 0.0) { return 0.0; }
    return 1.0 - min(1.0, (1.0 - cb) / cs);
}
fn hard_light(cb: vec3<f32>, cs: vec3<f32>) -> vec3<f32> {
    let m = cb * 2.0 * cs;
    let s = 1.0 - (1.0 - cb) * (1.0 - (2.0 * cs - 1.0));
    return select(s, m, cs <= vec3<f32>(0.5));
}

// B(cb, cs) on straight colours; mode order is ygg_scene::Blend.
fn blend_fn(mode: i32, cb: vec3<f32>, cs: vec3<f32>) -> vec3<f32> {
    switch mode {
        case 1: { return cb * cs; }
        case 2: { return cb + cs - cb * cs; }
        case 3: { return hard_light(cs, cb); }
        case 4: { return min(cb, cs); }
        case 5: { return max(cb, cs); }
        case 6: { return vec3<f32>(dodge_ch(cb.r, cs.r), dodge_ch(cb.g, cs.g), dodge_ch(cb.b, cs.b)); }
        case 7: { return vec3<f32>(burn_ch(cb.r, cs.r), burn_ch(cb.g, cs.g), burn_ch(cb.b, cs.b)); }
        case 8: { return hard_light(cb, cs); }
        case 9: { return vec3<f32>(soft_light_ch(cb.r, cs.r), soft_light_ch(cb.g, cs.g), soft_light_ch(cb.b, cs.b)); }
        case 10: { return abs(cb - cs); }
        case 11: { return cb + cs - 2.0 * cb * cs; }
        case 12: { return set_lum(set_sat(cs, sat(cb)), lum(cb)); }
        case 13: { return set_lum(set_sat(cb, sat(cs)), lum(cb)); }
        case 14: { return set_lum(cs, lum(cb)); }
        case 15: { return set_lum(cb, lum(cs)); }
        default: { return cs; }
    }
}

@fragment
fn fs_blend(in: VsOut) -> @location(0) vec4<f32> {
    let s = fetch(in);
    let b = textureSampleLevel(backdrop, samp, in.uv, 0.0);
    var cs = vec3<f32>(0.0);
    if (s.a > 0.0) { cs = s.rgb / s.a; }
    var cb = vec3<f32>(0.0);
    if (b.a > 0.0) { cb = b.rgb / b.a; }
    let mixed = blend_fn(i32(params.mode), cb, cs);
    let rgb = (1.0 - b.a) * s.rgb + (1.0 - s.a) * b.rgb + s.a * b.a * mixed;
    let a = s.a + b.a * (1.0 - s.a);
    return vec4<f32>(rgb, a);
}
