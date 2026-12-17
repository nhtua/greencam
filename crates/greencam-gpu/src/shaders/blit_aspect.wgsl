// Aspect-correct blit from `camera_base` into an output-preset target (M2 Task 3, AM-33).
// Applies the Fit (letterbox) / Fill (center-crop) UV transform produced by
// `compute_aspect_uv_scale_offset` (horizontal mirror is folded into scale/offset),
// samples the sRGB-encoded source, and converts sRGB -> linear -> sRGB so downstream
// compositing starts from the AM-33 color-space contract. Out-of-bounds UVs (the Fit
// letterbox bars) output opaque black (0, 0, 0, 1).

struct AspectUniforms {
    scale: vec2<f32>,
    offset: vec2<f32>,
}

@group(0) @binding(0) var<uniform> aspect: AspectUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var src_sampler: sampler;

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

// Fullscreen triangle covering the whole destination. Visible NDC [-1,1]^2 maps to
// xy in [0,1]^2, and uv = xy there, so uv spans exactly [0, 1]^2 across the target.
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

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    // Framebuffer row 0 is the top of the image (NDC y = +1) while texture row 0 is
    // sampled at uv.y = 0, so flip v: dst row 0 shows src row 0.
    let src_uv = vec2<f32>(
        in.uv.x * aspect.scale.x + aspect.offset.x,
        (1.0 - in.uv.y) * aspect.scale.y + aspect.offset.y,
    );
    if (src_uv.x < 0.0 || src_uv.x > 1.0 || src_uv.y < 0.0 || src_uv.y > 1.0) {
        return vec4<f32>(0.0, 0.0, 0.0, 1.0);
    }
    let sampled = textureSample(src_tex, src_sampler, src_uv);
    return vec4<f32>(linear_to_srgb(srgb_to_linear(sampled.rgb)), sampled.a);
}