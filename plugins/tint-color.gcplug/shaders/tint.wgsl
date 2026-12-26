// Tier-1 declarative proof shader (`plugins/tint-color.gcplug`, spec.md §5.7).
//
// Linear-space IEC 61966-2-1 sRGB round-trip tint: sample the sRGB-encoded
// source, decode with `srgb_to_linear`, multiply by the tint color in linear
// space, lerp back toward the untinted source by
// `strength * opacity * scope_weight`, encode with `linear_to_srgb`, and pass
// the source alpha through unchanged. Zero loops.
//
// Uniform layout mirrors the `Tier1UniformHeader` (32 B, uniform.rs) followed
// by the manifest params in index order under WGSL std140 rules:
// `color` (vec4<f32>, align 16) at 32..48, `strength` (f32) at 48..52; the
// struct rounds up to 64 B — the exact span `compile_param_layout` produces
// and `pack_tier1_uniforms` writes.
//
// Bindings — the frozen Tier-1 filter contract (lint.rs Stage C):
//   0: `uniforms`        uniform, 64 B
//   1: `src_tex`         texture_2d<f32> (ping-pong source, sRGB)
//   2: `cam_tex`         texture_2d<f32> (read-only camera_base; declared for
//                        the binding contract, not sampled by this filter)
//   3: `mask_tex`        texture_2d<f32> (256² matting mask)
//   4: `linear_sampler`  sampler (filtering; non-comparison)

struct TintUniforms {
    // Tier1UniformHeader (32 B) — see greencam-plugin::uniform.
    dt_sec: f32,
    time_sec: f32,
    width: f32,
    height: f32,
    opacity: f32,
    scope: u32,
    matte_threshold: f32,
    _pad: u32,
    // Manifest params, index order, std140.
    tint_color: vec4<f32>,
    strength: f32,
}

@group(0) @binding(0) var<uniform> uniforms: TintUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var cam_tex: texture_2d<f32>;
@group(0) @binding(3) var mask_tex: texture_2d<f32>;
@group(0) @binding(4) var linear_sampler: sampler;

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

// Smoothstep edge gate over [threshold, 1.0] matching `person_cutout.wgsl`.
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

    // Mask scoping exercises all three scope codes from the header:
    //   0 = All -> weight 1, 1 = BackgroundOnly -> 1 - person,
    //   2 = ForegroundOnly -> person, with person from mask_tex + matte_threshold.
    // The `All` default skips the mask fetch entirely (uniform branch).
    var weight = 1.0;
    if (uniforms.scope != 0u) {
        let m = textureSample(mask_tex, linear_sampler, uv).r;
        let person = matte_gate(m, uniforms.matte_threshold);
        weight = select(1.0 - person, person, uniforms.scope == 2u);
    }

    // Tint in linear space; lerp factor = strength * layer opacity * scope weight.
    let tinted = src_lin * uniforms.tint_color.rgb;
    let amount = clamp(uniforms.strength * uniforms.opacity * weight, 0.0, 1.0);
    let out = mix(src_lin, tinted, amount);
    return vec4<f32>(linear_to_srgb(out), src.a);
}
