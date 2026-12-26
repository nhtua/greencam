// Separable Gaussian blur + contour anti-aliasing + LetterboxUv un-pad for
// the R8Unorm matte mask (M2 Task 4, M6 Task 4, spec §5.4 & §6.3; AM-3, AM-28, AM-29).
//
// `raw_mask` holds the raw model mask at the model's exact resolution
// (192², 256², 512², 1024²). `blur_tmp` and `feathered_mask` run at the
// output-aligned channel resolution (default 256², configurable to 512²).
//
// Three modes driven by one pre-built pipeline:
// 1. `feather_px == 0 && smooth == 0 && uv_rect == IDENTITY`: CPU skips both passes (0 GPU cost).
// 2. `feather_px == 0 && smooth == 0 && uv_rect != IDENTITY`: single un-pad pass
//    (`dir == (0, 0)`, `radius == 0`) flips V directly so `feathered_mask` row 0
//    matches `raw_mask` at `uv_rect.y`.
// 3. `feather_px > 0 || smooth > 0`: horizontal Gaussian pass (`dir == (1, 0)`,
//    applies `uv_rect` un-pad) then vertical Gaussian pass (`dir == (0, 1)`,
//    `uv_rect == IDENTITY`, cancels Pass 1's V inversion) with optional centered
//    `smoothstep` contour anti-aliasing when `smooth_amt > 0.0`.
//
// R8Unorm is never storage-bound (AM-29): masks arrive via `Queue::write_texture`
// and results are render attachments sampled through a linear ClampToEdge sampler.

struct MatteEdgeUniforms {
    radius: u32,
    dir_x: f32,
    dir_y: f32,
    texel_step: f32,
    uv_rect: vec4<f32>,
    smooth_amt: f32,
    _pad0: f32,
    _pad1: f32,
    _pad2: f32,
}

@group(0) @binding(0) var<uniform> uniforms: MatteEdgeUniforms;
@group(0) @binding(1) var mask_tex: texture_2d<f32>;
@group(0) @binding(2) var mask_sampler: sampler;

struct VertexOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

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
    // Single-pass un-pad mode sets dir == (0, 0) and must flip V once so
    // framebuffer row 0 maps to the top edge of `uv_rect` (`uv_rect.y`).
    let single_pass = uniforms.dir_x == 0.0 && uniforms.dir_y == 0.0;
    let base_uv = select(in.uv, vec2<f32>(in.uv.x, 1.0 - in.uv.y), single_pass);

    // Clamp defensively even though the CPU already bounds radius to 0..=16.
    let r = min(uniforms.radius, MAX_TAPS_PER_SIDE);
    let sigma = max(f32(r) * 0.5, 0.5);
    let inv_two_sigma2 = 0.5 / (sigma * sigma);
    let dir = vec2<f32>(uniforms.dir_x, uniforms.dir_y);
    var sum = 0.0;
    var wsum = 0.0;
    for (var i: u32 = 0u; i < 2u * MAX_TAPS_PER_SIDE + 1u; i++) {
        let o = i32(i) - i32(r);
        if (o > i32(r)) {
            break;
        }
        let fo = f32(o);
        let w = exp(-(fo * fo) * inv_two_sigma2);
        let out_uv = base_uv + dir * (uniforms.texel_step * fo);
        let raw_uv = out_uv * uniforms.uv_rect.zw + uniforms.uv_rect.xy;
        sum += textureSampleLevel(mask_tex, mask_sampler, raw_uv, 0.0).r * w;
        wsum += w;
    }
    var alpha = sum / wsum;
    // On the final vertical pass, restore a crisp anti-aliased contour after
    // Gaussian curvature smoothing so small bumps round out without softening
    // the whole edge.
    let s = clamp(uniforms.smooth_amt, 0.0, 1.0);
    if (uniforms.dir_y > 0.0 && s > 0.0) {
        let half_w = mix(0.5, 0.14, s);
        alpha = smoothstep(0.5 - half_w, 0.5 + half_w, alpha);
    }
    return alpha;
}
