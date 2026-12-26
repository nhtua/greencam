// M2 Task 7 built-in `Filter` passes (spec §5.7 step 4, AM-28, AM-30, AM-33).
// One module, one binding set, two fragment entry points:
//
// * `fs_main` — fused pixel-local color grading (AM-28): consecutive built-in
//   color filters (exposure / contrast / saturation / tint) merge into a single
//   pass. The grade runs in linear space on the active ping-pong source and is
//   mixed back by a mask-derived scope weight:
//
//       weight(All)            = 1
//       weight(BackgroundOnly) = 1 - person
//       weight(ForegroundOnly) = person
//       person = smoothstep(threshold, 1.0, m)  (pass-through when threshold <= 0)
//
//   with `m` the bilinear 256² mask fetch (feathered or raw, same convention
//   as `person_cutout.wgsl`). When the matte never ran the mask is all-zero:
//   `BackgroundOnly` then grades everything and `ForegroundOnly` is a no-op.
//   Ops and neutral values (linear space, in order):
//       exposure:   rgb *= 2^exposure                      (neutral 0)
//       contrast:   rgb = (rgb - 0.5) * contrast + 0.5     (neutral 1)
//       saturation: rgb = mix(luma709, rgb, saturation)    (neutral 1)
//       tint:       rgb *= tint.rgb                        (neutral (1,1,1))
//
// * `fs_blur` — quarter-res separable box blur for `LayerKind::Background`
//   (AM-28): the compositor downsamples to the 0.25× scratch, runs this entry
//   point twice (H then V, `dir`/`texel_step`/`radius` in the uniforms, radius
//   pre-clamped on the CPU to <= 16 taps per side), then upsamples into the
//   target. Same constant-bound loop shape as `matte_edge.wgsl`, but RGB and
//   sRGB-decoded: taps are averaged in linear space, the result is encoded on
//   write, and the center tap's alpha passes through. Sampling uses the same
//   `1.0 - uv.y` v-flip as `fs_main` — the one convention every built-in pass
//   shares — so each pass is row-preserving and the chains they compose into
//   (downsample/blur/upsample, scaled-`Filter` upsample) stay aligned.
//
// Color space (AM-33, spec §5.3): `src_tex` holds sRGB-encoded `Rgba8Unorm`
// bytes (ping-pong source, or a quarter-res scratch inside the blur chain);
// every sample is decoded with `srgb_to_linear`, all arithmetic is linear, and
// writes are encoded with `linear_to_srgb`.
//
// Bindings (group 0) — shared by both entry points, so one bind group layout
// serves both pipelines:
//   0: `FilterUniforms`  uniform, 64 B (layout below; `fs_blur` reads only
//                        `radius`/`dir_x`/`dir_y`/`texel_step`)
//   1: `src_tex`         texture_2d<f32> (ping-pong source / blur-chain input, sRGB)
//   2: `cam_tex`         texture_2d<f32> (read-only camera_base, sRGB; part of the
//                        spec §5.7 Filter read set — declared for the binding
//                        contract, not sampled by the fused built-in ops)
//   3: `mask_tex`        texture_2d<f32> (256² R8Unorm, Float sample type)
//   4: `linear_sampler`        sampler (filtering, ClampToEdge; `fs_blur` taps exact
//                        texel centers at level 0, so Linear filtering is exact)

struct FilterUniforms {
    // Pixel-local grade (fs_main). Neutral values documented in the header.
    exposure: f32,
    contrast: f32,
    saturation: f32,
    tint: vec4<f32>,
    // Mask scoping (fs_main). scope: 0 = All, 1 = BackgroundOnly, 2 = ForegroundOnly.
    threshold: f32,
    scope: u32,
    // Separable blur (fs_blur). radius: taps per side, CPU-clamped to <= 16.
    radius: u32,
    dir_x: f32,
    dir_y: f32,
    texel_step: f32,
}

@group(0) @binding(0) var<uniform> uniforms: FilterUniforms;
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

// Fullscreen triangle covering the whole target at whatever scale the pass runs
// (full, 0.5×, or 0.25× scratch): uv spans [0,1]² over the destination, and the
// normalized source uv maps to the source at any resolution.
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

// Maximum taps per side; matches the CPU-side clamp for the blur radius.
const MAX_TAPS_PER_SIDE: u32 = 16u;

// Rec.709 luma weights for the saturation op.
const LUMA_709: vec3<f32> = vec3<f32>(0.2126, 0.7152, 0.0722);

// Smoothstep edge gate matching `person_cutout.wgsl`.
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
    // Same v-flip convention as `blit_aspect.wgsl` / `person_cutout.wgsl`.
    let uv = vec2<f32>(in.uv.x, 1.0 - in.uv.y);
    let src = textureSample(src_tex, linear_sampler, uv);
    let src_lin = srgb_to_linear(src.rgb);

    // Scope weight from the mask (uniform branch: `All` skips the fetch).
    var weight = 1.0;
    if (uniforms.scope != 0u) {
        let m = textureSample(mask_tex, linear_sampler, uv).r;
        let person = matte_gate(m, uniforms.threshold);
        // select(false_val, true_val, cond): scope 2 -> person, else 1 - person.
        weight = select(1.0 - person, person, uniforms.scope == 2u);
    }

    // Fused grade, linear space, in documented order.
    var graded = src_lin;
    graded *= exp2(uniforms.exposure);
    graded = (graded - vec3<f32>(0.5)) * uniforms.contrast + vec3<f32>(0.5);
    let luma = dot(graded, LUMA_709);
    graded = mix(vec3<f32>(luma), graded, uniforms.saturation);
    graded *= uniforms.tint.rgb;

    let out = mix(src_lin, graded, weight);
    return vec4<f32>(linear_to_srgb(out), src.a);
}

@fragment
fn fs_blur(in: VertexOut) -> @location(0) vec4<f32> {
    // Same v-flip convention as `fs_main` (audit DEFECT 1): sampling identity
    // uv here mirrors the frame vertically on every blur pass, which flips
    // scaled-`Filter` output and only cancels by accident in even-pass chains.
    let base = vec2<f32>(in.uv.x, 1.0 - in.uv.y);
    // Clamp defensively even though the CPU already bounds radius to 0..=16.
    let r = min(uniforms.radius, MAX_TAPS_PER_SIDE);
    let dir = vec2<f32>(uniforms.dir_x, uniforms.dir_y);
    var sum = vec3<f32>(0.0);
    var count = 0.0;
    // Constant-bound loop (at most 2 * 16 + 1 iterations), same shape as
    // `matte_edge.wgsl`: taps run -r..+r along `dir` and break past +r.
    // Linear + ClampToEdge sampling at pixel-center uv makes every tap an
    // exact texel fetch, so the result is a true box blur in linear space.
    for (var i: u32 = 0u; i < 2u * MAX_TAPS_PER_SIDE + 1u; i++) {
        let o = i32(i) - i32(r); // tap offset in -r .. +r
        if (o > i32(r)) {
            break;
        }
        let uv = base + dir * (uniforms.texel_step * f32(o));
        sum += srgb_to_linear(textureSampleLevel(src_tex, linear_sampler, uv, 0.0).rgb);
        count += 1.0;
    }
    let blurred = sum / count;
    // Alpha passes through from the exact center texel.
    let a = textureSampleLevel(src_tex, linear_sampler, base, 0.0).a;
    return vec4<f32>(linear_to_srgb(blurred), a);
}
