// The post passes between the main pass and the tone pass
// (`renderer/passes/post.rs`, docs/behavior/lighting/post-processing.md):
// Bloom's mip chain, the SunRays, DepthOfField, and Blur. Each pass is a
// fullscreen triangle over its target; what `src`, `src2`, `src3` and
// `params` hold is the pass's own.

import package::tone::{FRAME_LIGHT, frame};

struct Params {
    a: vec4<f32>,
    b: vec4<f32>,
    c: vec4<f32>,
    d: vec4<f32>,
    m: mat4x4<f32>,
};

@group(0) @binding(0) var src: texture_2d<f32>;
@group(0) @binding(1) var src2: texture_2d<f32>;
@group(0) @binding(2) var src3: texture_2d<f32>;
// Linear, clamped to the edge.
@group(0) @binding(3) var bilinear: sampler;
@group(0) @binding(4) var<uniform> params: Params;
// The main pass's depth: reverse Z, the sky at 0.
@group(0) @binding(5) var depth: texture_depth_2d;

struct Full {
    @builtin(position) at: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_post(@builtin(vertex_index) i: u32) -> Full {
    let xy = vec2(f32((i << 1u) & 2u), f32(i & 2u));
    var out: Full;
    out.at = vec4(xy * 2.0 - 1.0, 0.0, 1.0);
    out.uv = vec2(xy.x, 1.0 - xy.y);
    return out;
}

fn units(v: vec3<f32>) -> vec3<f32> {
    return v * v * FRAME_LIGHT;
}

fn load_clamped(t: texture_2d<f32>, p: vec2<i32>) -> vec4<f32> {
    return textureLoad(t, clamp(p, vec2(0), vec2<i32>(textureDimensions(t)) - 1), 0);
}

// Bloom's first level, half the frame's size: the light of each 2x2
// block of the frame over the threshold, as Studio's bright pass keeps it
// (`shaders_glsl3.pack`): the color scaled by how far its brightest
// channel is over, so it keeps its hue. Thresholding the block rather than
// each pixel is why a line thinner than a pixel or two never blooms.
// params.a.x: the threshold in light units.
@fragment
fn fs_bright(in: Full) -> @location(0) vec4<f32> {
    let p = vec2<i32>(in.at.xy) * 2;
    let c = 0.25 * (units(load_clamped(src, p).rgb) + units(load_clamped(src, p + vec2(1, 0)).rgb)
        + units(load_clamped(src, p + vec2(0, 1)).rgb) + units(load_clamped(src, p + vec2(1, 1)).rgb));
    let m = max(c.r, max(c.g, c.b));
    return vec4(c * max(m - params.a.x, 0.0) / (m + 0.001), 1.0);
}

// Half the size of `src`: each 2x2 block's mean, in one bilinear tap.
@fragment
fn fs_down(in: Full) -> @location(0) vec4<f32> {
    return textureSampleLevel(src, bilinear, in.uv, 0.0);
}

// One direction of a separable Gaussian over `src`.
// params.a: xy the step between taps in uv, z sigma in taps, w taps either
// side.
@fragment
fn fs_blur(in: Full) -> @location(0) vec4<f32> {
    let sigma = params.a.z;
    let reach = i32(params.a.w);
    var sum = textureSampleLevel(src, bilinear, in.uv, 0.0);
    var weights = 1.0;
    // Taps in pairs, each pair one bilinear sample between them.
    for (var i = 1; i <= reach; i += 2) {
        let w0 = exp(-0.5 * f32(i * i) / (sigma * sigma));
        let w1 = exp(-0.5 * f32((i + 1) * (i + 1)) / (sigma * sigma));
        let w = w0 + w1;
        let offset = (f32(i) + w1 / w) * params.a.xy;
        sum += w * (textureSampleLevel(src, bilinear, in.uv + offset, 0.0)
            + textureSampleLevel(src, bilinear, in.uv - offset, 0.0));
        weights += 2.0 * w;
    }
    return sum / weights;
}

// A level of Bloom's chain on the way up: its blurred light times its
// weight, plus the smaller levels' sum (bilinear, a tap at a time).
// params.a: x the level's weight, y 1 when a smaller level is under it.
@fragment
fn fs_up(in: Full) -> @location(0) vec4<f32> {
    var sum = params.a.x * textureSampleLevel(src, bilinear, in.uv, 0.0);
    if params.a.y > 0.0 {
        sum += textureSampleLevel(src2, bilinear, in.uv, 0.0);
    }
    return sum;
}

// What Blur blurs: the frame with Bloom and the SunRays added, back in
// the frame's encoding (Studio's low-quality path keeps that too), at
// 1 / params.a.w of the frame's size (four bilinear taps cover a 4x4
// block). params.a: x Bloom's intensity (0 for none), y 1 with SunRays.
@fragment
fn fs_compose(in: Full) -> @location(0) vec4<f32> {
    let texel = params.a.w / vec2<f32>(textureDimensions(src));
    var sum = vec3(0.0);
    for (var i = 0; i < 4; i++) {
        let corner = vec2(f32(i & 1), f32(i >> 1u)) - 0.5;
        sum += units(textureSampleLevel(src, bilinear, in.uv + corner * 0.5 * texel, 0.0).rgb);
    }
    var light = sum * 0.25;
    if params.a.x > 0.0 {
        light += params.a.x * textureSampleLevel(src2, bilinear, in.uv, 0.0).rgb;
    }
    if params.a.y > 0.0 {
        light += textureSampleLevel(src3, bilinear, in.uv, 0.0).rgb;
    }
    return vec4(frame(light), 1.0);
}

// Where the sky shows, at an eighth of the frame's size: 1 where all of
// the block is sky, 0 where anything stands in it. Read between its texels,
// what stands in front of the sun reaches a block or so past its edges, as
// Studio's shafts do (beside a bar, they darken as if it were about 8
// pixels wider at a 744-pixel-high frame). params.a.xy: frame pixels per
// mask texel (8, or a little under where the size doesn't divide).
@fragment
fn fs_sky_mask(in: Full) -> @location(0) vec4<f32> {
    // The pixels under this texel's share of the screen.
    let first = vec2<i32>(floor((in.at.xy - 0.5) * params.a.xy));
    let end = vec2<i32>(ceil((in.at.xy + 0.5) * params.a.xy));
    let last = vec2<i32>(textureDimensions(depth)) - 1;
    var sky = 1.0;
    for (var y = first.y; y < end.y; y++) {
        for (var x = first.x; x < end.x; x++) {
            if textureLoad(depth, min(vec2(x, y), last), 0) > 0.0 {
                sky = 0.0;
            }
        }
    }
    return vec4(sky, 0.0, 0.0, 1.0);
}

// The sun's glow at `uv`: the share of the light at the sun scattered
// toward the camera at that angle from it.
fn sun_glow(uv: vec2<f32>) -> f32 {
    let ndc = vec2(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
    let p = params.m * vec4(ndc, 1.0, 1.0);
    let view = normalize(p.xyz / p.w);
    let angle = acos(clamp(dot(view, params.b.xyz), -1.0, 1.0));
    return pow(1.0 + (angle / params.b.w) * (angle / params.b.w), -1.75);
}

// The SunRays in light units: the sun's glow, held back by what stands in
// the way to the sun's place on the screen (`src`, the sky mask), the
// usual radial way: each step toward the sun counts by the glow there, so
// what blocks the sky near the sun casts the long dark shafts Studio's
// does, and open sky keeps the glow as measured.
// params.a: xy the sun on the screen (uv), z 1 when it's in front of the
// camera. params.b: xyz the way to the sun, w the angle (radians) the
// light falls to half by the power below. params.c.rgb: the rays' light
// at the sun. params.m: from clip space to directions from the camera.
@fragment
fn fs_rays(in: Full) -> @location(0) vec4<f32> {
    var open = 0.0;
    if params.a.z > 0.0 {
        let steps = 32;
        let toward = params.a.xy - in.uv;
        var weights = 0.0;
        for (var i = 0; i < steps; i++) {
            let at = in.uv + toward * ((f32(i) + 0.5) / f32(steps));
            let w = sun_glow(at);
            open += w * textureSampleLevel(src, bilinear, at, 0.0).r;
            weights += w;
        }
        open /= weights;
    } else {
        open = textureSampleLevel(src, bilinear, in.uv, 0.0).r;
    }
    return vec4(params.c.rgb * sun_glow(in.uv) * open, 1.0);
}

// How far each half-size block is from the camera (studs along the view),
// from the nearest of its four depths. Reverse Z with an infinite far
// plane: depth is near / distance.
fn block_distance(p: vec2<i32>) -> f32 {
    let last = vec2<i32>(textureDimensions(depth)) - 1;
    var nearest = 0.0;
    for (var i = 0; i < 4; i++) {
        nearest = max(nearest, textureLoad(depth, clamp(p + vec2(i & 1, i >> 1u), vec2(0), last), 0));
    }
    return select(params.d.x / nearest, 1e9, nearest <= 0.0);
}

// DepthOfField's blur amounts at half the frame's size: rgb the frame (in
// its encoding), a the far blur (0 to 1) less how much of the near blur
// shows. Both go by the inverse of the distance, as a lens's blur does.
// params.a: x FarIntensity, y 1 with a near blur, z where the far blur
// starts, w the near edge (studs). params.d: x the camera's near plane;
// y, z the near blur's ramp in the near edge over the distance.
@fragment
fn fs_focus(in: Full) -> @location(0) vec4<f32> {
    let p = vec2<i32>(in.at.xy) * 2;
    let color = 0.25 * (load_clamped(src, p) + load_clamped(src, p + vec2(1, 0))
        + load_clamped(src, p + vec2(0, 1)) + load_clamped(src, p + vec2(1, 1)));
    let d = block_distance(p);
    let far = params.a.x * clamp(1.0 - params.a.z / d, 0.0, 1.0);
    var near = 0.0;
    if params.a.y > 0.0 && params.a.w > 0.0 {
        near = clamp((params.a.w / d - params.d.y) / params.d.z, 0.0, 1.0);
    }
    return vec4(color.rgb, far - near);
}

const GOLDEN: f32 = 2.39996323;

// A Vogel disc's `i`th of `n` points, within the unit circle.
fn disc(i: i32, n: i32) -> vec2<f32> {
    let r = sqrt((f32(i) + 0.5) / f32(n));
    let a = f32(i) * GOLDEN;
    return r * vec2(cos(a), sin(a));
}

// DepthOfField at half size, premultiplied for blending over the frame:
// the far blur, each pixel gathering only the far field around it (what's
// in focus doesn't bleed into what's behind), and over it the near blur,
// one width mixed in by how much shows, spread past the edges of what's
// near. `src` is `fs_focus`'s output. params.b: x the far blur's sigma
// (half-size texels) at full blur, y its least, z the near blur's sigma.
@fragment
fn fs_defocus(in: Full) -> @location(0) vec4<f32> {
    let size = vec2<f32>(textureDimensions(src));
    let own = textureSampleLevel(src, bilinear, in.uv, 0.0);
    let taps = 32;
    // Near: the near blur around spreads over this pixel, fading with
    // the distance as the blur itself does.
    let near_sigma = max(params.b.z, 0.5);
    var near_most = max(-own.a, 0.0);
    for (var i = 0; i < taps; i++) {
        let o = disc(i, taps) * 2.5 * near_sigma;
        let fade = exp(-0.5 * dot(o, o) / (near_sigma * near_sigma));
        near_most = max(near_most, fade * -textureSampleLevel(src, bilinear, in.uv + o / size, 0.0).a);
    }
    var near = vec3(0.0);
    var near_cover = 0.0;
    if near_most > 0.0 {
        let sigma = near_sigma;
        var sum = vec3(0.0);
        var weights = 0.0;
        for (var i = 0; i < taps; i++) {
            let o = disc(i, taps) * 2.5 * sigma;
            let s = textureSampleLevel(src, bilinear, in.uv + o / size, 0.0);
            let w = exp(-0.5 * dot(o, o) / (sigma * sigma)) * (0.05 + max(-s.a, 0.0));
            sum += w * s.rgb;
            weights += w;
        }
        near = sum / max(weights, 1e-5);
        near_cover = near_most;
    }
    // Far: its own blur amount sets the reach.
    let far = max(own.a, 0.0);
    var far_color = own.rgb;
    let far_cover = clamp(far / 0.1, 0.0, 1.0);
    if far > 0.0 {
        let sigma = sqrt(params.b.y * params.b.y + params.b.x * params.b.x * far * far);
        var sum = vec3(0.0);
        var weights = 0.0;
        for (var i = 0; i < taps; i++) {
            let o = disc(i, taps) * 2.5 * sigma;
            let s = textureSampleLevel(src, bilinear, in.uv + o / size, 0.0);
            let w = exp(-0.5 * dot(o, o) / (sigma * sigma)) * clamp(s.a / 0.05, 0.0, 1.0);
            sum += w * s.rgb;
            weights += w;
        }
        // This pixel's own tap is always in the far field.
        far_color = select(own.rgb, sum / weights, weights > 1e-4);
    }
    let color = near * near_cover + far_color * far_cover * (1.0 - near_cover);
    let cover = 1.0 - (1.0 - far_cover) * (1.0 - near_cover);
    return vec4(color, cover);
}

// The defocused frame back at full size, blended over the sharp one.
@fragment
fn fs_refocus(in: Full) -> @location(0) vec4<f32> {
    return textureSampleLevel(src, bilinear, in.uv, 0.0);
}
