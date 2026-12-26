// First-party matting filter shader (`plugins/virtual-background.gcplug`, M6 spec.md §6.5).
//
// Asset-backed Tier-1 filter replacing the background behind the matted person
// with a bundled or user-picked PNG/JPEG/GIF (`@group(1) asset_tex`). Supports
// aspect-correct `Fill` (center-crop) and `Fit` (letterbox with black bars)
// mapping directly from `textureDimensions(asset_tex)` vs `(width, height)`,
// linear-space background dimming (`1.0 - dim * 0.75`), and animated GIF
// slice selection via `uniforms.asset_slice`. Zero loops.
//
// Uniform layout mirrors `Tier1UniformHeader` (32 B, uniform.rs) followed by
// the non-`file` manifest params in index order under WGSL std140 rules
// (`custom_background` is `kind = "file"` and occupies 0 uniform bytes):
//   0..32:  Tier1UniformHeader (asset_slice at 28..32)
//   32..36: asset (i32)
//   36..40: fit_mode (i32)
//   40..44: strength (f32)
//   44..48: dim (f32)
// Total struct size is exactly 48 B.
//
// Bindings — asset-backed Tier-1 filter contract (lint.rs Stage C, M6 §6.4):
//   @group(0) @binding(0): `uniforms`        uniform, 48 B
//   @group(0) @binding(1): `src_tex`         texture_2d<f32> (ping-pong source, sRGB)
//   @group(0) @binding(2): `cam_tex`         texture_2d<f32> (read-only camera_base;
//                                            declared for the binding contract)
//   @group(0) @binding(3): `mask_tex`        texture_2d<f32> (output-aligned matting mask)
//   @group(0) @binding(4): `linear_sampler`  sampler (filtering; non-comparison)
//   @group(1) @binding(0): `asset_tex`       texture_2d_array<f32> (Rgba8UnormSrgb,
//                                            premultiplied; hardware decodes to linear)
//   @group(1) @binding(1): `asset_sampler`   sampler (filtering; non-comparison)

struct VirtualBackgroundUniforms {
    // Tier1UniformHeader (32 B) — see greencam-plugin::uniform.
    dt_sec: f32,
    time_sec: f32,
    width: f32,
    height: f32,
    opacity: f32,
    scope: u32,
    matte_threshold: f32,
    asset_slice: u32,
    // Manifest params, index order, std140 (48 B total; `file` param is 0 B).
    asset: i32,
    fit_mode: i32,
    strength: f32,
    dim: f32,
}

@group(0) @binding(0) var<uniform> uniforms: VirtualBackgroundUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var cam_tex: texture_2d<f32>;
@group(0) @binding(3) var mask_tex: texture_2d<f32>;
@group(0) @binding(4) var linear_sampler: sampler;

@group(1) @binding(0) var asset_tex: texture_2d_array<f32>;
@group(1) @binding(1) var asset_sampler: sampler;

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
    // Same `1.0 - uv.y` v-flip convention as every built-in pass; uv.y = 0.0
    // is the top row for `src_tex`, `mask_tex`, and `asset_tex` alike.
    let uv = vec2<f32>(in.uv.x, 1.0 - in.uv.y);
    let src = textureSample(src_tex, linear_sampler, uv);
    let src_lin = srgb_to_linear(src.rgb);

    // Aspect-correct UV mapping for Fill (0: center-crop) vs Fit (1: letterbox).
    let tex_dim = max(vec2<f32>(textureDimensions(asset_tex)), vec2<f32>(1.0));
    let frame_dim = max(vec2<f32>(uniforms.width, uniforms.height), vec2<f32>(1.0));
    let src_aspect = tex_dim.x / tex_dim.y;
    let dst_aspect = frame_dim.x / frame_dim.y;

    let fill_scale = select(
        vec2<f32>(1.0, src_aspect / dst_aspect),
        vec2<f32>(dst_aspect / src_aspect, 1.0),
        src_aspect > dst_aspect,
    );
    let fit_scale = select(
        vec2<f32>(dst_aspect / src_aspect, 1.0),
        vec2<f32>(1.0, src_aspect / dst_aspect),
        src_aspect > dst_aspect,
    );
    let uv_scale = select(fit_scale, fill_scale, uniforms.fit_mode == 0);
    let bg_uv = (uv - vec2<f32>(0.5)) * uv_scale + vec2<f32>(0.5);
    let in_bounds = bg_uv.x >= 0.0 && bg_uv.x <= 1.0 && bg_uv.y >= 0.0 && bg_uv.y <= 1.0;

    // Sample in uniform control flow; `asset_tex` is `Rgba8UnormSrgb`
    // (premultiplied), so hardware sRGB sampling already yields linear RGB.
    let safe_uv = clamp(bg_uv, vec2<f32>(0.0), vec2<f32>(1.0));
    let sampled = textureSample(asset_tex, asset_sampler, safe_uv, uniforms.asset_slice);
    let bg_raw_lin = select(vec3<f32>(0.0), sampled.rgb, in_bounds || uniforms.fit_mode == 0);

    // Dim the background in linear space: 0.0 = full brightness, 1.0 = 25% brightness.
    let bg_lin = bg_raw_lin * (1.0 - clamp(uniforms.dim, 0.0, 1.0) * 0.75);

    // Output-aligned matting silhouette with smoothstep threshold gate.
    let m = textureSample(mask_tex, linear_sampler, uv).r;
    let person = matte_gate(m, uniforms.matte_threshold);

    // Composite background behind the person scaled by strength and layer opacity.
    let amount = clamp((1.0 - person) * uniforms.strength * uniforms.opacity, 0.0, 1.0);
    let out_lin = mix(src_lin, bg_lin, amount);
    return vec4<f32>(linear_to_srgb(out_lin), src.a);
}
