// The last pass: the frame (Studio's encoding of light units, `tone.wgsl`)
// with Bloom and the SunRays added (or Blur's picture of all three) through
// the place's tone curve, ColorCorrection after it, onto the screen, with
// Highlights and then the GUI over it (docs/behavior/lighting/post-processing.md).

import package::tone::{FRAME_LIGHT, linear_to_srgb, srgb_to_linear, studio_light3};

struct Tone {
    // x: the curve (0 Default, 1 Retro); y: 1 when the mask holds
    // Highlights; z: 1 when the GUI layer holds GUI.
    curve: vec4<f32>,
    // x: Bloom's intensity (0 for none); y: 1 with SunRays; z: 1 when
    // Blur's picture stands in for the frame; w: 1 with ColorCorrection.
    post: vec4<f32>,
    // ColorCorrection's Brightness, Contrast and Saturation, and TintColor.
    correction: vec4<f32>,
    tint: vec4<f32>,
    // Each Highlight's fill and outline (sRGB, and their opacity), by its
    // number - 1 (`renderer/passes/highlights.rs`).
    looks: array<vec4<f32>, 62>,
};

@group(0) @binding(0) var frame_texture: texture_2d<f32>;
@group(0) @binding(1) var<uniform> tone: Tone;
// Each pixel's Highlight number, 0 for none.
@group(0) @binding(2) var mask: texture_2d<u32>;
// The GUI, premultiplied sRGB (`gui.wgsl`).
@group(0) @binding(3) var gui_layer: texture_2d<f32>;
// Bloom's glow and the SunRays in light units, and Blur's picture in the
// frame's encoding (`renderer/passes/post.rs`), each smaller than the
// frame.
@group(0) @binding(4) var bloom: texture_2d<f32>;
@group(0) @binding(5) var rays: texture_2d<f32>;
@group(0) @binding(6) var blurred: texture_2d<f32>;
@group(0) @binding(7) var between: sampler;

@vertex
fn vs_tonemap(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let xy = vec2(f32((i << 1u) & 2u), f32(i & 2u)) * 2.0 - 1.0;
    return vec4(xy, 0.0, 1.0);
}

@fragment
fn fs_tonemap(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let p = vec2<i32>(at.xy);
    let uv = at.xy / vec2<f32>(textureDimensions(frame_texture));
    var units: vec3<f32>;
    if tone.post.z == 1.0 {
        let v = textureSampleLevel(blurred, between, uv, 0.0).rgb;
        units = v * v * FRAME_LIGHT;
    } else {
        let v = textureLoad(frame_texture, p, 0).rgb;
        units = v * v * FRAME_LIGHT;
        // Added in light units before the curve, as Studio's composite
        // adds them (`shaders_glsl3.pack`).
        if tone.post.x > 0.0 {
            units += tone.post.x * textureSampleLevel(bloom, between, uv, 0.0).rgb;
        }
        if tone.post.y == 1.0 {
            units += textureSampleLevel(rays, between, uv, 0.0).rgb;
        }
    }
    var out: vec3<f32>;
    // Retro shows the light's square root as the pixel, with no curve
    // (measured: black Decals over white Neon draw 510 x Transparency).
    if tone.curve.x == 1.0 {
        out = srgb_to_linear(min(sqrt(units), vec3(1.0)));
    } else {
        out = studio_light3(units);
    }
    if tone.post.w == 1.0 {
        out = corrected(out);
    }
    if tone.curve.y == 1.0 {
        out = highlighted(p, out);
    }
    if tone.curve.z == 1.0 {
        // Over the screen's sRGB pixels, as Roblox blends GUI.
        let g = textureLoad(gui_layer, p, 0);
        out = srgb_to_linear(g.rgb + linear_to_srgb(out) * (1.0 - g.a));
    }
    return vec4(out, 1.0);
}

// ColorCorrection on the screen's sRGB pixel (measured in Studio 0.749):
// Saturation mixes from a gray weighted (0.34, 0.55, 0.11), Contrast
// scales about the middle, Brightness adds, then TintColor multiplies.
fn corrected(linear: vec3<f32>) -> vec3<f32> {
    var c = linear_to_srgb(linear);
    let gray = dot(c, vec3(0.34, 0.55, 0.11));
    c = gray + (c - gray) * (1.0 + tone.correction.z);
    c = (c - 0.5) * (1.0 + tone.correction.y) + 0.5;
    c = (c + tone.correction.x) * tone.tint.rgb;
    return srgb_to_linear(clamp(c, vec3(0.0), vec3(1.0)));
}

fn mask_at(p: vec2<i32>) -> u32 {
    let last = vec2<i32>(textureDimensions(mask)) - 1;
    return textureLoad(mask, clamp(p, vec2(0), last), 0).r;
}

// The finished pixel `linear` at `p` with Highlights over it (measured in
// Studio 0.742, docs/behavior/rendering/highlight.md): the fill over what its parts
// cover, and a 2-pixel outline centered on the edge of what they cover,
// both mixed in over the screen's sRGB pixels.
fn highlighted(p: vec2<i32>, linear: vec3<f32>) -> vec3<f32> {
    let own = mask_at(p);
    let around = array<u32, 4>(
        mask_at(p + vec2(1, 0)),
        mask_at(p - vec2(1, 0)),
        mask_at(p + vec2(0, 1)),
        mask_at(p - vec2(0, 1)),
    );
    // Inside, the edge is where a neighbor isn't ours; outside, it's
    // the first Highlight next to us.
    var edge = 0u;
    for (var i = 0; i < 4; i++) {
        let n = around[i];
        if own != 0u && n != own {
            edge = own;
        }
        if own == 0u && edge == 0u && n != 0u {
            edge = n;
        }
    }
    var c = linear_to_srgb(linear);
    if own != 0u {
        let fill = tone.looks[(own - 1u) * 2u];
        c = mix(c, fill.rgb, fill.a);
    }
    if edge != 0u {
        let outline = tone.looks[(edge - 1u) * 2u + 1u];
        c = mix(c, outline.rgb, outline.a);
    }
    return srgb_to_linear(c);
}
