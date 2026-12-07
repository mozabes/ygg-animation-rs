// Fills: a polygon in device pixels is stencilled (even-odd or non-zero), then a covering quad
// draws the paint where the stencil is set. Paint is solid, a linear gradient, or a two-point
// radial gradient read from a ramp texture.

struct Draw {
    inv_ab: vec4<f32>,   // inverse transform a, b, c, d (device pixel -> paint space)
    inv_ef: vec4<f32>,   // e, f, kind (0 solid, 1 linear, 2 radial), ramp row
    color: vec4<f32>,    // premultiplied solid colour
    grad: vec4<f32>,     // linear: from.xy, to.xy; radial: focal.xy, centre.xy
    extra: vec4<f32>,    // radial radius, alpha, frame width, frame height
};

// One entry per shape of the batch; each vertex says which one it belongs to, so a run of shapes
// needs no rebinding and convex ones share a single draw call.
@group(0) @binding(0) var<storage, read> draws: array<Draw>;
@group(0) @binding(1) var ramp_sampler: sampler;
@group(0) @binding(2) var ramp: texture_2d<f32>;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) px: vec2<f32>,
    @location(1) @interpolate(flat) index: u32,
};

@vertex
fn vs(@location(0) p: vec2<f32>, @location(1) index: u32) -> VsOut {
    let draw = draws[index];
    var o: VsOut;
    o.index = index;
    o.pos = vec4<f32>(p.x / draw.extra.z * 2.0 - 1.0, 1.0 - p.y / draw.extra.w * 2.0, 0.0, 1.0);
    o.px = p;
    return o;
}

@fragment
fn fs(in: VsOut) -> @location(0) vec4<f32> {
    let draw = draws[in.index];
    let kind = draw.inv_ef.z;
    if (kind < 0.5) {
        return draw.color;
    }
    let p = vec2<f32>(
        draw.inv_ab.x * in.px.x + draw.inv_ab.z * in.px.y + draw.inv_ef.x,
        draw.inv_ab.y * in.px.x + draw.inv_ab.w * in.px.y + draw.inv_ef.y,
    );
    var t = 0.0;
    if (kind < 1.5) {
        let a = draw.grad.xy;
        let d = draw.grad.zw - a;
        let len2 = dot(d, d);
        if (len2 > 0.0) {
            t = dot(p - a, d) / len2;
        }
    } else {
        let f = draw.grad.xy;
        let d = draw.grad.zw - f;
        let e = p - f;
        let r = draw.extra.x;
        let a = dot(d, d) - r * r;
        let ed = dot(e, d);
        let disc = max(ed * ed - a * dot(e, e), 0.0);
        if (abs(a) > 1e-9) {
            t = (ed - sqrt(disc)) / a;
        }
    }
    t = clamp(t, 0.0, 1.0);
    let rows = f32(textureDimensions(ramp).y);
    let c = textureSampleLevel(ramp, ramp_sampler, vec2<f32>(t * (255.0 / 256.0) + 0.5 / 256.0, (draw.inv_ef.w + 0.5) / rows), 0.0);
    let a = c.a * draw.extra.y;
    return vec4<f32>(c.rgb * a, a);
}
