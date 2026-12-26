// First-party matting filter shader (`plugins/green-backdrop.gcplug`, M6 spec.md §6.5).
//
// Linear-space IEC 61966-2-1 chroma/solid backdrop replacement driven by the
// shared `mask_tex` channel: resolves the backdrop sRGB color from
// `preset_color` (0 = #00B140 Chroma Green, 1 = #0047BB Chroma Blue,
// 2 = #FFFFFF Studio White, 3 = custom `uniforms.color.rgb`), applies optional
// mask inversion, attenuates edge spill toward Rec.709 luma on semi-transparent
// boundary pixels, and mixes toward the backdrop by
// `(1.0 - person) * strength * opacity`. Zero loops.
//
// Uniform layout mirrors `Tier1UniformHeader` (32 B, uniform.rs) followed by
// the manifest params in index order under WGSL std140 rules:
//   0..32:  Tier1UniformHeader (asset_slice at 28..32)
//   32..36: preset_color (i32)
//   36..48: implicit std140 padding before vec4<f32>
//   48..64: color (vec4<f32>, align 16)
//   64..68: strength (f32)
//   68..72: spill (f32)
//   72..76: invert (u32)
// Total struct size rounds up to 80 B.
//
// Bindings — the frozen Tier-1 filter contract (lint.rs Stage C):
//   0: `uniforms`        uniform, 80 B
//   1: `src_tex`         texture_2d<f32> (ping-pong source, sRGB)
//   2: `cam_tex`         texture_2d<f32> (read-only camera_base; declared for
//                        the binding contract, not sampled by this filter)
//   3: `mask_tex`        texture_2d<f32> (output-aligned matting mask)
//   4: `linear_sampler`  sampler (filtering; non-comparison)

struct GreenBackdropUniforms {
    // Tier1UniformHeader (32 B) — see greencam-plugin::uniform.
    dt_sec: f32,
    time_sec: f32,
    width: f32,
    height: f32,
    opacity: f32,
    scope: u32,
    matte_threshold: f32,
    asset_slice: u32,
    // Manifest params, index order, std140 (rounds to 80 B total).
    preset_color: i32,
    color: vec4<f32>,
    strength: f32,
    spill: f32,
    invert: u32,
}

@group(0) @binding(0) var<uniform> uniforms: GreenBackdropUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var cam_tex: texture_2d<f32>;
@group(0) @binding(3) var mask_tex: texture_2d<f32>;
@group(0) @binding(4) var linear_sampler: sampler;

// Calibrated backdrop preset colors (sRGB).
const CHROMA_GREEN: vec3<f32> = vec3<f32>(0.0, 177.0 / 255.0, 64.0 / 255.0);  // #00B140
const CHROMA_BLUE: vec3<f32> = vec3<f32>(0.0, 71.0 / 255.0, 187.0 / 255.0);   // #0047BB
const STUDIO_WHITE: vec3<f32> = vec3<f32>(1.0, 1.0, 1.0);                     // #FFFFFF

// Exact IEC 61966-2-1 sRGB EOTF (piecewise, linear-segment threshold 0.04045).
fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

// Exact IEC 61966-2-1 inverse sRGB EOTF (piecewise, threshold 0.0031308).
fn linear_to_srgb(c: vec3<f32>) -> vec3<f32> {
    let hi = pow(max(c, vec3<f32>(0.0)), vec3<f32>(1.0 / 2.4)) * 1.055 - 0.055;
    let lo = c * 12.92;
    return select(hi, lo, c <= vec3<f32>(0.0031308));
}

fn resolve_backdrop_srgb(preset: i32, custom: vec3<f32>) -> vec3<f32> {
    var rgb = custom;
    if (preset == 0) {
        rgb = CHROMA_GREEN;
    } else if (preset == 1) {
        rgb = CHROMA_BLUE;
    } else if (preset == 2) {
        rgb = STUDIO_WHITE;
    }
    return clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0));
}

struct VertexOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

// Fullscreen triangle covering the whole target at whatever scale the pass
// runs (full / 0.5× / 0.25× scratch) — same convention as `filter_builtin.wgsl`.
const TRIANGLE_XY: array<vec2<f32>, 3> = array<vec2<f32>, 3>(
    vec2<f32>(0.0, 0.0),
    vec2<f32>(2.0, 0.0),
    vec2<f32>(0.0, 2.0),
);

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> VertexOut {
    let xy = TRIANGLE_XY[index];
    var out: VertexOut;
    out.position = vec4<f32>(xy * 2.0 - 1.0, 0.0, 1.0);
    out.uv = xy;
    return out;
}

// Smoothstep edge gate over [threshold, 1.0] matching `person_cutout.wgsl`:
// suppresses low-alpha bleed while preserving solid cores and soft hair edges.
fn matte_gate(m: f32, threshold: f32) -> f32 {
    if (threshold <= 0.0) {
        return clamp(m, 0.0, 1.0);
    }
    if (threshold >= 1.0) {
        return 0.0;
    }
    return smoothstep(clamp(threshold, 0.0, 1.0 - 1e-3), 1.0, m);
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    // Same `1.0 - uv.y` v-flip convention as every built-in pass.
    let uv = vec2<f32>(in.uv.x, 1.0 - in.uv.y);
    let src = textureSample(src_tex, linear_sampler, uv);
    let src_lin = srgb_to_linear(src.rgb);

    // Output-aligned matting silhouette with smoothstep threshold gate and optional invert.
    let m = textureSample(mask_tex, linear_sampler, uv).r;
    let raw_person = matte_gate(m, uniforms.matte_threshold);
    let person = select(raw_person, 1.0 - raw_person, uniforms.invert != 0u);

    // Resolve preset or custom backdrop color and decode to linear space.
    let backdrop_lin = srgb_to_linear(resolve_backdrop_srgb(uniforms.preset_color, uniforms.color.rgb));

    // Subtle edge spill attenuation toward Rec.709 luma on semi-transparent borders.
    let edge = person * (1.0 - person) * 4.0;
    let luma = dot(src_lin, vec3<f32>(0.2126, 0.7152, 0.0722));
    let spill_amount = clamp(uniforms.spill * edge, 0.0, 1.0);
    let fg_lin = mix(src_lin, vec3<f32>(luma), spill_amount);

    // Replace background in linear space scaled by strength and layer opacity.
    let amount = clamp((1.0 - person) * uniforms.strength * uniforms.opacity, 0.0, 1.0);
    let out_lin = mix(fg_lin, backdrop_lin, amount);
    return vec4<f32>(linear_to_srgb(out_lin), src.a);
}
