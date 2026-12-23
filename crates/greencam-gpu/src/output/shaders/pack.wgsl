// Shared WGSL YUV pack compute shaders (M3 spec §5.1, AM-15, AM-17, AM-29, AM-33).
//
// Exact inverse of M1 `ingest/shaders/unpack.wgsl`: gamma-encoded `Rgba8Unorm`
// is read directly (no `srgb_to_linear`), then re-quantized to the same
// `Limited` 16–235 / 16–240 (or `Full` 0–255) YUV that unpack expects, so a
// pack → unpack round-trip stays within ±1 LSB. Every entry point writes one
// GPU-only `STORAGE | COPY_SRC` `array<u32>` scratch buffer; the 4-byte stride
// precondition (`y_stride % 4 == 0`, `uv_stride % 4 == 0`) guarantees each
// word write is aligned and race-free. Loop-free by construction (AM-21).

struct PackUniforms {
    width: u32,
    height: u32,
    y_stride: u32,
    uv_stride: u32,
    uv_offset: u32,
    flags: u32,
    watermark_seq_lo: u32,
    watermark_seq_hi: u32,
}

@group(0) @binding(0) var<uniform> u: PackUniforms;
@group(0) @binding(1) var src: texture_2d<f32>;
@group(0) @binding(2) var<storage, read_write> dst: array<u32>;

const WATERMARK_MAGIC: u32 = 0x47434C54u; // "GCLT"
const WATERMARK_PX: u32 = 384u; // 96 bits × 4 px/bit (AM-15)

/// Texel load with edge clamp: coordinates outside the frame duplicate the
/// border pixel, so odd-width/height edge pairs average sanely and no load is
/// ever out of bounds.
fn read_rgba_edge(x: u32, y: u32) -> vec4<f32> {
    let cx = min(x, u.width - 1u);
    let sx = select(cx, (u.width - 1u) - cx, (u.flags & 8u) != 0u);
    let cy = min(y, u.height - 1u);
    return textureLoad(src, vec2<i32>(i32(sx), i32(cy)), 0u);
}

/// Watermark bit `bit_idx` (0..95), MSB-first: bits 0..31 are the `"GCLT"`
/// magic, bits 32..95 are the 64-bit `FrameSeq` (hi word first). Mirrors
/// `decode_watermark_seq_yuyv` in `output/mod.rs` bit for bit.
fn watermark_bit(bit_idx: u32) -> u32 {
    if (bit_idx < 32u) {
        return (WATERMARK_MAGIC >> (31u - bit_idx)) & 1u;
    }
    let s = bit_idx - 32u;
    if (s < 32u) {
        return (u.watermark_seq_hi >> (31u - s)) & 1u;
    }
    return (u.watermark_seq_lo >> (31u - (s - 32u))) & 1u;
}

/// High-contrast luma for one watermark bit: `Y = 235` for 1, `Y = 16` for 0
/// (spec §5.1, AM-15). `Cb = Cr = 128` is supplied by the callers.
fn watermark_luma(bit_idx: u32) -> u32 {
    return select(16u, 235u, watermark_bit(bit_idx) == 1u);
}

/// Exact inverse of M1 `unpack.wgsl::yuv_to_rgb` for one gamma-encoded texel:
/// normalized YUV via the selected matrix, then range quantization with the
/// spec's clamps (`Limited` Y 16..=235 / CbCr 16..=240, `Full` 0..=255).
fn rgb_to_yuv(px: vec4<f32>) -> vec3<u32> {
    let is_full = (u.flags & 1u) != 0u;
    let is_bt601 = (u.flags & 2u) != 0u;

    var y_n: f32;
    var cb_n: f32;
    var cr_n: f32;
    if (is_bt601) {
        y_n = 0.2990 * px.r + 0.5870 * px.g + 0.1140 * px.b;
        cb_n = (px.b - y_n) / 1.7720;
        cr_n = (px.r - y_n) / 1.4020;
    } else {
        y_n = 0.2126 * px.r + 0.7152 * px.g + 0.0722 * px.b;
        cb_n = (px.b - y_n) / 1.8556;
        cr_n = (px.r - y_n) / 1.5748;
    }

    var y_q: f32;
    var cb_q: f32;
    var cr_q: f32;
    if (is_full) {
        y_q = clamp(round(y_n * 255.0), 0.0, 255.0);
        cb_q = clamp(round(128.0 + cb_n * 255.0), 0.0, 255.0);
        cr_q = clamp(round(128.0 + cr_n * 255.0), 0.0, 255.0);
    } else {
        y_q = clamp(round(16.0 + y_n * 219.0), 16.0, 235.0);
        cb_q = clamp(round(128.0 + cb_n * 224.0), 16.0, 240.0);
        cr_q = clamp(round(128.0 + cr_n * 224.0), 16.0, 240.0);
    }
    return vec3<u32>(u32(y_q), u32(cb_q), u32(cr_q));
}

@compute @workgroup_size(8, 8, 1)
fn pack_yuyv(@builtin(global_invocation_id) gid: vec3<u32>) {
    let x0 = gid.x * 2u;
    let y = gid.y;
    if (x0 >= u.width || y >= u.height) {
        return;
    }

    // Test-mode frame-stamp echo (AM-15): row 0 only, off unless flag bit 2.
    // Pixels x0 and x0+1 share one bit (4 px/bit), so both carry it.
    if ((u.flags & 4u) != 0u && y == 0u && x0 < WATERMARK_PX) {
        let wm = watermark_luma(x0 >> 2u);
        dst[(y * u.y_stride + x0 * 2u) >> 2u] = wm | (128u << 8u) | (wm << 16u) | (128u << 24u);
        return;
    }

    let c0 = rgb_to_yuv(read_rgba_edge(x0, y));
    let c1 = rgb_to_yuv(read_rgba_edge(x0 + 1u, y));
    // Chroma is averaged across the pair (spec §5.1); luma stays per-pixel.
    let cb = (c0.y + c1.y) / 2u;
    let cr = (c0.z + c1.z) / 2u;
    dst[(y * u.y_stride + x0 * 2u) >> 2u] = c0.x | (cb << 8u) | (c1.x << 16u) | (cr << 24u);
}

@compute @workgroup_size(8, 8, 1)
fn pack_nv12_y(@builtin(global_invocation_id) gid: vec3<u32>) {
    let x0 = gid.x * 4u;
    let y = gid.y;
    if (x0 >= u.width || y >= u.height) {
        return;
    }

    // One watermark bit per thread: pixels x0..x0+3 all carry it (4 px/bit).
    if ((u.flags & 4u) != 0u && y == 0u && x0 < WATERMARK_PX) {
        let wm = watermark_luma(x0 >> 2u);
        dst[(y * u.y_stride + x0) >> 2u] = wm | (wm << 8u) | (wm << 16u) | (wm << 24u);
        return;
    }

    let y0 = rgb_to_yuv(read_rgba_edge(x0, y)).x;
    let y1 = rgb_to_yuv(read_rgba_edge(x0 + 1u, y)).x;
    let y2 = rgb_to_yuv(read_rgba_edge(x0 + 2u, y)).x;
    let y3 = rgb_to_yuv(read_rgba_edge(x0 + 3u, y)).x;
    dst[(y * u.y_stride + x0) >> 2u] = y0 | (y1 << 8u) | (y2 << 16u) | (y3 << 24u);
}

@compute @workgroup_size(8, 8, 1)
fn pack_nv12_uv(@builtin(global_invocation_id) gid: vec3<u32>) {
    let x0 = gid.x * 4u;
    let cy = gid.y;
    if (x0 >= u.width || cy * 2u >= u.height) {
        return;
    }

    // Two chroma pairs per thread: average each 2×2 RGB block's chroma, then
    // quantize (spec §5.1).
    let b00 = rgb_to_yuv(read_rgba_edge(x0, cy * 2u));
    let b01 = rgb_to_yuv(read_rgba_edge(x0 + 1u, cy * 2u));
    let b10 = rgb_to_yuv(read_rgba_edge(x0, cy * 2u + 1u));
    let b11 = rgb_to_yuv(read_rgba_edge(x0 + 1u, cy * 2u + 1u));
    let u0 = (b00.y + b01.y + b10.y + b11.y) / 4u;
    let v0 = (b00.z + b01.z + b10.z + b11.z) / 4u;

    let b20 = rgb_to_yuv(read_rgba_edge(x0 + 2u, cy * 2u));
    let b21 = rgb_to_yuv(read_rgba_edge(x0 + 3u, cy * 2u));
    let b30 = rgb_to_yuv(read_rgba_edge(x0 + 2u, cy * 2u + 1u));
    let b31 = rgb_to_yuv(read_rgba_edge(x0 + 3u, cy * 2u + 1u));
    let u1 = (b20.y + b21.y + b30.y + b31.y) / 4u;
    let v1 = (b20.z + b21.z + b30.z + b31.z) / 4u;

    dst[(u.uv_offset + cy * u.uv_stride + (x0 >> 1u) * 2u) >> 2u] =
        u0 | (v0 << 8u) | (u1 << 16u) | (v1 << 24u);
}