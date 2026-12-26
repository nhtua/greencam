// M2 Task 7 built-in `PersonCutout` pass (spec §5.7 step 4, AM-30 movable layer).
// Reads the active ping-pong source (background composite), the read-only sRGB
// `camera_base`, and the 256×256 `R8Unorm` mask (feathered when `MatteEdge`
// ran, raw otherwise), and writes the opposite ping-pong target:
//
//     alpha = smoothstep(threshold, 1.0, m)   (pass-through when threshold <= 0)
//     out   = mix(bg_linear, cam_linear, alpha * opacity)
//
// Color space (AM-33, spec §5.3): `bg_tex`/`cam_tex` hold sRGB-encoded
// `Rgba8Unorm` bytes and are decoded with `srgb_to_linear`; all mixing happens
// in linear space; the result is encoded back with `linear_to_srgb` on write.
// The mask is sampled bilinearly through the shared `linear_sampler`
// (`FilterMode::Linear`, `AddressMode::ClampToEdge`, created once at startup).
//
// Bindings (group 0):
//   0: `CutoutUniforms`      uniform, 16 B
//   1: `bg_tex`              texture_2d<f32>   (ping-pong source, sRGB)
//   2: `cam_tex`             texture_2d<f32>   (camera_base, sRGB)
//   3: `mask_tex`            texture_2d<f32>   (256² R8Unorm, sample type Float)
//   4: `linear_sampler`      sampler           (filtering, ClampToEdge)

struct CutoutUniforms {
    opacity: f32,
    threshold: f32,
    _pad0: f32,
    _pad1: f32,
}

@group(0) @binding(0) var<uniform> uniforms: CutoutUniforms;
@group(0) @binding(1) var bg_tex: texture_2d<f32>;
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

// Fullscreen triangle covering the whole destination (same convention as
// `blit_aspect.wgsl`: visible NDC [-1,1]² maps to xy in [0,1]², uv = xy).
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

// Smoothstep edge gate over [threshold, 1.0] to suppress low-alpha bleed
// while preserving solid foreground cores and soft hair transitions. When
// `threshold <= 0.0`, passes the raw mask value through unmodified.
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
    // Framebuffer row 0 is the top of the image while texture row 0 is sampled
    // at uv.y = 0, so flip v (same as `blit_aspect.wgsl`). bg, camera, and mask
    // are all sampled at the same uv, so the person silhouette, the composite,
    // and the camera frame stay pixel-aligned.
    let uv = vec2<f32>(in.uv.x, 1.0 - in.uv.y);
    let bg = textureSample(bg_tex, linear_sampler, uv);
    let cam = textureSample(cam_tex, linear_sampler, uv);
    // Bilinear 256² mask fetch: the linear sampler interpolates the feather.
    let m = textureSample(mask_tex, linear_sampler, uv).r;
    let t = matte_gate(m, uniforms.threshold) * uniforms.opacity;
    let bg_lin = vec4<f32>(srgb_to_linear(bg.rgb), bg.a);
    let cam_lin = vec4<f32>(srgb_to_linear(cam.rgb), cam.a);
    let out = mix(bg_lin, cam_lin, t);
    return vec4<f32>(linear_to_srgb(out.rgb), out.a);
}
