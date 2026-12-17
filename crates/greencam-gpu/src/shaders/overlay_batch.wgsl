// M2 Task 7 built-in `Overlay` batch pass (spec §5.3, §5.7 step 4, AM-28, AM-33).
// Instanced quad batching for PNG/GIF stickers: one `RenderPass` per contiguous
// run of same-blend-mode overlays (`LoadOp::Load`, drawing directly onto the
// active target — zero ping-pong swaps per sticker). `Replace` never merges
// into a batch and runs as its own pass.
//
// Instance buffer (spec §5.7 `OverlayQuadInstance`, 48 B stride, instance step;
// the compositor pre-sizes it for `max_layers = 32`):
//   @location(0) rect:       vec4<f32> @ byte 0  — normalized [x, y, w, h] in
//                          target space, y-down (y = 0 is the top row)
//   @location(1) uv_rect:    vec4<f32> @ byte 16 — normalized [u0, v0, du, dv]
//                          in overlay texture space (sub-rect / atlas region)
//   @location(2) opacity:    f32      @ byte 32 — scales premultiplied rgb AND a
//   @location(3) array_slice: u32     @ byte 36 — GIF layer from `select_gif_slice`
//   blend_mode (byte 40) and pad (byte 44) are NOT shader attributes: the blend
//   equation is pipeline state, so the compositor groups instances by mode and
//   builds one pipeline per batch.
//
// Draw: 6 vertices (triangle list, `QUAD_CORNER_XY`), no index buffer,
// `instance_count` = number of quads in the batch.
//
// Texture binding: `texture_2d_array<f32>` over the `Rgba8UnormSrgb` asset
// (TextureManager stores premultiplied-alpha sRGB bytes), so hardware sRGB
// sampling yields exact premultiplied LINEAR rgb with full 8-bit shadow
// precision and zero dark-edge fringing (AM-33) — no manual `srgb_to_linear`
// here. Single-layer PNGs must be viewed as `D2Array` with `array_layer_count`
// = 1 so both asset kinds share this one binding.
//
// Color space & blending (AM-33, spec §5.3): the fragment outputs linear
// premultiplied color; the color attachment MUST be an `Rgba8UnormSrgb` view of
// the active target so hardware blends in linear space and re-encodes the
// linear output to sRGB bytes on write. Blend state per batch:
//   SrcOver:  ONE / ONE_MINUS_SRC_ALPHA → dst*(1 - src.a*o) + src*o
//   Additive: ONE / ONE                 → dst + src*o
//   Replace:  own pass, no blending (dst is overwritten by src*o)
//
// Bindings (group 0):
//   0: `overlay_tex`     texture_2d_array<f32> (Rgba8UnormSrgb, premultiplied)
//   1: `overlay_sampler` sampler (filtering, ClampToEdge; the shared
//                         `linear_sampler` created once at startup)

const QUAD_CORNER_XY: array<vec2<f32>, 6> = array<vec2<f32>, 6>(
    vec2<f32>(0.0, 0.0),
    vec2<f32>(1.0, 0.0),
    vec2<f32>(0.0, 1.0),
    vec2<f32>(0.0, 1.0),
    vec2<f32>(1.0, 0.0),
    vec2<f32>(1.0, 1.0),
);

@group(0) @binding(0) var overlay_tex: texture_2d_array<f32>;
@group(0) @binding(1) var overlay_sampler: sampler;

struct VertexOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) @interpolate(flat) opacity: f32,
    @location(2) @interpolate(flat) array_slice: u32,
}

@vertex
fn vs_main(
    @location(0) rect: vec4<f32>,
    @location(1) uv_rect: vec4<f32>,
    @location(2) opacity: f32,
    @location(3) array_slice: u32,
    @builtin(vertex_index) vertex_index: u32,
) -> VertexOut {
    let corner = QUAD_CORNER_XY[vertex_index];
    // rect is y-down normalized target space; NDC y = +1 is the top row.
    let screen = rect.xy + corner * rect.zw;
    var out: VertexOut;
    out.position = vec4<f32>(screen.x * 2.0 - 1.0, 1.0 - screen.y * 2.0, 0.0, 1.0);
    // uv needs no v-flip: corner.y = 0 (screen top) maps to uv_rect v0 (texture
    // top), so the sticker stays upright against the y-down rect convention.
    out.uv = uv_rect.xy + corner * uv_rect.zw;
    out.opacity = opacity;
    out.array_slice = array_slice;
    return out;
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    // Hardware sRGB decode of premultiplied bytes: src is already premultiplied
    // LINEAR rgb (AM-33). Opacity scales rgb and a uniformly for every blend
    // mode; the per-batch pipeline blend state does the dst combination.
    let src = textureSample(overlay_tex, overlay_sampler, in.uv, in.array_slice);
    return vec4<f32>(src.rgb * in.opacity, src.a * in.opacity);
}
