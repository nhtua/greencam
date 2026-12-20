// GreenCam M5 Task 8b — egui 0.35 mesh + preview-slot UI shader (wgpu 31.0.1).
//
// Adapted from `egui-wgpu 0.35.0` `egui.wgsl` (MIT OR Apache-2.0, © Emil
// Engler and the egui contributors), trimmed to GreenCam's contract:
//
//   * The render target is a NON-sRGB `Rgba8Unorm`/`Bgra8Unorm` surface
//     (spec §6.6): `greencam-gpu` composites sRGB-encoded bytes and egui
//     blends in gamma space, so the fragment stage samples raw texels and
//     writes them straight out — no gamma conversion in either direction
//     (double-encoding guard, golden-pixel test in `renderer.rs`).
//   * No dithering: dithering assumes an sRGB-aware target and would add
//     noise to the bit-exact preview path.
//   * `vs_main_mirrored` flips the U coordinate — the per-draw horizontal
//     UV mirror used by the preview quad when `Mirror Preview` is on
//     (plan Task 8b requirement 2; selection is per draw, zero allocation).
//
// Vertex format (matches `epaint::Vertex`, 20 bytes):
//   location 0: pos  vec2f  (logical points, top-left origin)
//   location 1: uv   vec2f  (normalized texture coordinates)
//   location 2: color u32   (0xAABBGGRR little-endian bytes of `epaint::Color32`)

struct UiLocals {
    screen_size: vec2<f32>, // physical pixels of the render target
};

@group(0) @binding(0) var<uniform> ui_locals: UiLocals;

struct VertexOutput {
    @location(0) tex_coord: vec2<f32>,
    @location(1) color: vec4<f32>, // gamma 0..1, premultiplied-alpha source
    @builtin(position) position: vec4<f32>,
};

// [u8; 4] sRGB-as-u32 -> [r, g, b, a] in 0..1 (little-endian byte order).
fn unpack_color(color: u32) -> vec4<f32> {
    return vec4<f32>(
        f32(color & 255u),
        f32((color >> 8u) & 255u),
        f32((color >> 16u) & 255u),
        f32((color >> 24u) & 255u),
    ) / 255.0;
}

fn position_from_screen(screen_pos: vec2<f32>) -> vec4<f32> {
    return vec4<f32>(
        2.0 * screen_pos.x / ui_locals.screen_size.x - 1.0,
        1.0 - 2.0 * screen_pos.y / ui_locals.screen_size.y,
        0.0,
        1.0,
    );
}

@vertex
fn vs_main(
    @location(0) a_pos: vec2<f32>,
    @location(1) a_tex_coord: vec2<f32>,
    @location(2) a_color: u32,
) -> VertexOutput {
    var out: VertexOutput;
    out.tex_coord = a_tex_coord;
    out.color = unpack_color(a_color);
    out.position = position_from_screen(a_pos);
    return out;
}

// Per-draw horizontal UV mirror for the preview quad (OPEN preview flip).
// Same layout, same fragment stage; only U is reflected.
@vertex
fn vs_main_mirrored(
    @location(0) a_pos: vec2<f32>,
    @location(1) a_tex_coord: vec2<f32>,
    @location(2) a_color: u32,
) -> VertexOutput {
    var out: VertexOutput;
    out.tex_coord = vec2<f32>(1.0 - a_tex_coord.x, a_tex_coord.y);
    out.color = unpack_color(a_color);
    out.position = position_from_screen(a_pos);
    return out;
}

// Fragment shader bindings — group 1 is the texture/sampler bind group.
// Managed egui textures and the 3 pre-bound `PreviewSlot` views share this
// layout, so one pipeline pair covers every draw.
@group(1) @binding(0) var ui_texture: texture_2d<f32>;
@group(1) @binding(1) var ui_sampler: sampler;

// Non-sRGB (gamma) framebuffer path: texels are already sRGB-encoded bytes;
// blend straight through so a known preview pixel round-trips bit-identical.
@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    let tex_gamma = textureSample(ui_texture, ui_sampler, in.tex_coord);
    return in.color * tex_gamma;
}