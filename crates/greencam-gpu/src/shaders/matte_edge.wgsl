// Separable box blur for the 256x256 R8Unorm matte mask (M2 Task 4, spec §5.4;
// `04` §7-§8; AM-3, AM-28, AM-29). One pre-built pipeline runs twice per frame:
// horizontal (raw_mask -> blur_tmp, dir = (1, 0)) then vertical (blur_tmp ->
// feathered_mask, dir = (0, 1)). The radius is precomputed on the CPU by
// `mask_blur_radius` (scaled to mask resolution, clamped to <= 16 taps per
// side), so the loop below has a constant trip bound. R8Unorm is never
// storage-bound (AM-29): the mask arrives via `Queue::write_texture` and blur
// results are render attachments sampled through a nearest ClampToEdge sampler.

struct MatteEdgeUniforms {
    radius: u32,
    dir_x: f32,
    dir_y: f32,
    texel_step: f32,
}

@group(0) @binding(0) var<uniform> uniforms: MatteEdgeUniforms;
@group(0) @binding(1) var mask_tex: texture_2d<f32>;
@group(0) @binding(2) var mask_sampler: sampler;

struct VertexOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

// Fullscreen triangle covering the whole 256x256 mask: visible NDC [-1,1]^2
// maps to xy in [0,1]^2, so uv spans exactly [0, 1]^2 across the target. Both
// blur passes use this same triangle and uv convention, so pass 2 samples
// exactly the texel pass 1 wrote (identity mapping, no row flip needed).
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

// Maximum taps per side; matches the CPU-side clamp in `mask_blur_radius`.
const MAX_TAPS_PER_SIDE: u32 = 16u;

@fragment
fn fs_main(in: VertexOut) -> @location(0) f32 {
    // Clamp defensively even though the CPU already bounds radius to 0..=16.
    let r = min(uniforms.radius, MAX_TAPS_PER_SIDE);
    let dir = vec2<f32>(uniforms.dir_x, uniforms.dir_y);
    var sum = 0.0;
    var count = 0.0;
    // Constant-bound loop (at most 2 * 16 + 1 iterations): taps run from -r to
    // +r along `dir` and the loop breaks once past +r. Nearest + ClampToEdge
    // sampling at pixel-center uv makes every tap an exact texel fetch, so the
    // result is a box blur; `count` is always >= 1 (the o = -r tap never breaks).
    for (var i: u32 = 0u; i < 2u * MAX_TAPS_PER_SIDE + 1u; i++) {
        let o = i32(i) - i32(r); // tap offset in -r .. +r
        if (o > i32(r)) {
            break;
        }
        let uv = in.uv + dir * (uniforms.texel_step * f32(o));
        sum += textureSampleLevel(mask_tex, mask_sampler, uv, 0.0).r;
        count += 1.0;
    }
    return sum / count;
}