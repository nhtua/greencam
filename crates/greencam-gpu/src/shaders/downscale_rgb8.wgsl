// Letterbox bilinear RGB8 downscale compute shader (M6 Task 4, spec §6.3).
//
// Reads the post-aspect-blit, post-mirror working frame (`TexA`, Rgba8Unorm)
// with bilinear filtering, applies `LetterboxUv` with constant black padding
// outside the active rectangle, and packs 4 consecutive RGB8 pixels tightly
// into 3 little-endian `u32` words:
//   - M256: 256*256*3 = 196,608 B = 49,152 u32 words
//   - M512: 512*512*3 = 786,432 B = 196,608 u32 words
//
// Loop-free by construction (AM-21). Each invocation owns 4 horizontal pixels
// (3 disjoint output words), so writes are race-free without atomics.

struct DownscaleUniforms {
    side: u32,
    src_width: u32,
    src_height: u32,
    _pad: u32,
    uv_rect: vec4<f32>,
}

@group(0) @binding(0) var<uniform> u: DownscaleUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var src_sampler: sampler;
@group(0) @binding(3) var<storage, read_write> dst: array<u32>;

fn sample_rgb8(x: u32, y: u32) -> vec3<u32> {
    let inv_side = 1.0 / f32(u.side);
    let dst_uv = vec2<f32>((f32(x) + 0.5) * inv_side, (f32(y) + 0.5) * inv_side);

    let min_uv = u.uv_rect.xy;
    let max_uv = min_uv + u.uv_rect.zw;
    if (dst_uv.x < min_uv.x || dst_uv.x > max_uv.x || dst_uv.y < min_uv.y || dst_uv.y > max_uv.y) {
        return vec3<u32>(0u, 0u, 0u);
    }

    let src_uv = clamp((dst_uv - min_uv) / u.uv_rect.zw, vec2<f32>(0.0), vec2<f32>(1.0));
    let rgb = textureSampleLevel(src_tex, src_sampler, src_uv, 0.0).rgb;
    let q = clamp(round(rgb * 255.0), vec3<f32>(0.0), vec3<f32>(255.0));
    return vec3<u32>(u32(q.r), u32(q.g), u32(q.b));
}

@compute @workgroup_size(8, 8, 1)
fn downscale_rgb8(@builtin(global_invocation_id) gid: vec3<u32>) {
    let x0 = gid.x * 4u;
    let y = gid.y;
    if (x0 >= u.side || y >= u.side) {
        return;
    }

    let p0 = sample_rgb8(x0, y);
    let p1 = sample_rgb8(x0 + 1u, y);
    let p2 = sample_rgb8(x0 + 2u, y);
    let p3 = sample_rgb8(x0 + 3u, y);

    let word_base = ((y * u.side + x0) / 4u) * 3u;
    dst[word_base] = p0.r | (p0.g << 8u) | (p0.b << 16u) | (p1.r << 24u);
    dst[word_base + 1u] = p1.g | (p1.b << 8u) | (p2.r << 16u) | (p2.g << 24u);
    dst[word_base + 2u] = p2.b | (p3.r << 8u) | (p3.g << 16u) | (p3.b << 24u);
}
