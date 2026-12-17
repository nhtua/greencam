// Shared WGSL unpack compute shaders (M1 §5.4, AM-17, AM-29, AM-33).

struct UnpackUniforms {
    width: u32,
    height: u32,
    y_stride: u32,
    uv_stride: u32,
    u_offset: u32,
    v_offset: u32,
    flags: u32,
    reserved: u32,
}

@group(0) @binding(0) var<uniform> u: UnpackUniforms;
@group(0) @binding(1) var<storage, read> src: array<u32>;
@group(0) @binding(2) var dst: texture_storage_2d<rgba8unorm, write>;

fn read_u8(byte_idx: u32) -> u32 {
    let word = src[byte_idx >> 2u];
    let shift = (byte_idx & 3u) * 8u;
    return (word >> shift) & 0xffu;
}

fn yuv_to_rgb(y8: u32, u8_val: u32, v8: u32) -> vec3<f32> {
    let is_full = (u.flags & 1u) != 0u;
    let is_bt601 = (u.flags & 2u) != 0u;

    var y: f32;
    var cb: f32;
    var cr: f32;
    if (is_full) {
        y = f32(y8) / 255.0;
        cb = (f32(u8_val) - 128.0) / 255.0;
        cr = (f32(v8) - 128.0) / 255.0;
    } else {
        y = clamp((f32(y8) - 16.0) / 219.0, 0.0, 1.0);
        cb = (f32(u8_val) - 128.0) / 224.0;
        cr = (f32(v8) - 128.0) / 224.0;
    }

    var r: f32;
    var g: f32;
    var b: f32;
    if (is_bt601) {
        r = y + 1.402 * cr;
        g = y - 0.344136 * cb - 0.714136 * cr;
        b = y + 1.772 * cb;
    } else {
        r = y + 1.5748 * cr;
        g = y - 0.187324 * cb - 0.468124 * cr;
        b = y + 1.8556 * cb;
    }

    return clamp(vec3<f32>(r, g, b), vec3<f32>(0.0), vec3<f32>(1.0));
}

@compute @workgroup_size(8, 8, 1)
fn unpack_yuyv(@builtin(global_invocation_id) gid: vec3<u32>) {
    let x0 = gid.x * 2u;
    let y = gid.y;
    if (x0 >= u.width || y >= u.height) {
        return;
    }

    let pair_base = y * u.y_stride + x0 * 2u;
    let y0 = read_u8(pair_base);
    let cb = read_u8(pair_base + 1u);
    let cr = read_u8(pair_base + 3u);
    textureStore(dst, vec2<i32>(i32(x0), i32(y)), vec4<f32>(yuv_to_rgb(y0, cb, cr), 1.0));

    if (x0 + 1u < u.width) {
        let y1 = read_u8(pair_base + 2u);
        textureStore(dst, vec2<i32>(i32(x0 + 1u), i32(y)), vec4<f32>(yuv_to_rgb(y1, cb, cr), 1.0));
    }
}

@compute @workgroup_size(8, 8, 1)
fn unpack_nv12(@builtin(global_invocation_id) gid: vec3<u32>) {
    let x = gid.x;
    let y = gid.y;
    if (x >= u.width || y >= u.height) {
        return;
    }

    let y8 = read_u8(y * u.y_stride + x);
    let uv_base = u.u_offset + (y >> 1u) * u.uv_stride + (x >> 1u) * 2u;
    let cb = read_u8(uv_base);
    let cr = read_u8(uv_base + 1u);
    textureStore(dst, vec2<i32>(i32(x), i32(y)), vec4<f32>(yuv_to_rgb(y8, cb, cr), 1.0));
}

@compute @workgroup_size(8, 8, 1)
fn unpack_planar_yuv(@builtin(global_invocation_id) gid: vec3<u32>) {
    let x = gid.x;
    let y = gid.y;
    if (x >= u.width || y >= u.height) {
        return;
    }

    let shift_x = (u.flags >> 2u) & 1u;
    let shift_y = (u.flags >> 3u) & 1u;

    let y8 = read_u8(y * u.y_stride + x);
    let c_idx = (y >> shift_y) * u.uv_stride + (x >> shift_x);
    let cb = read_u8(u.u_offset + c_idx);
    let cr = read_u8(u.v_offset + c_idx);
    textureStore(dst, vec2<i32>(i32(x), i32(y)), vec4<f32>(yuv_to_rgb(y8, cb, cr), 1.0));
}

@compute @workgroup_size(8, 8, 1)
fn swizzle_rgba(@builtin(global_invocation_id) gid: vec3<u32>) {
    let x = gid.x;
    let y = gid.y;
    if (x >= u.width || y >= u.height) {
        return;
    }

    let base = y * u.y_stride + x * 4u;
    let c0 = read_u8(base);
    let c1 = read_u8(base + 1u);
    let c2 = read_u8(base + 2u);
    let c3 = read_u8(base + 3u);

    let is_bgra = (u.flags & 16u) != 0u;
    var r = c0;
    var b = c2;
    if (is_bgra) {
        r = c2;
        b = c0;
    }

    let rgba = vec4<f32>(f32(r), f32(c1), f32(b), f32(c3)) / 255.0;
    textureStore(dst, vec2<i32>(i32(x), i32(y)), rgba);
}
