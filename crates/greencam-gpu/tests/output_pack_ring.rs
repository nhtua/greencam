//! M3 Task 2 headless pixel gate (spec §5.1, plan Task 2): the WGSL pack
//! pipelines (`pack_yuyv`, `pack_nv12_y`, `pack_nv12_uv`) must round-trip
//! through M1's `unpack_yuyv` / `unpack_nv12` within ±1 LSB across
//! `Limited`+`Bt709`, `Limited`+`Bt601`, `Full`+`Bt709`, and driver-padded
//! `bytesperline` (> `min_row_bytes`); the test-mode row-0 frame-stamp
//! watermark (AM-15) must encode and recover an exact `FrameSeq` at P360 and
//! P1080 and stay off by default (`flags & 4 == 0`).
//!
//! M3 Task 6 gate (spec §5.2, plan Task 6): the 4-slot `OutputReadbackRing` +
//! `OutputReadbackReader` wired into `RenderEngine` must, across 300
//! steady-state frames, produce exact YUYV/NV12 bytes with zero `countme`
//! growth; keep the zero-copy `GpuFrame` preview texture valid
//! simultaneously; rebuild the ring cleanly on `GpuDeviceLost` without
//! panicking on mapped `BufferView`s; and honor the test-only 2-slot stretch
//! depth (AM-15).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use greencam_core::{
    Capture, CaptureReq, FrameFormat, FrameLayout, FrameSeq, HostError, MockCapture,
    PipelineConfig, YuvColorSpace, YuvMatrix, YuvRange,
};
use greencam_gpu::create_camera_base_texture;
use greencam_gpu::ingest::{
    CaptureIngestWriter, GpuContext, UnpackInputFormat, UnpackPass, UnpackPipelines, UnpackUniforms,
};
use greencam_gpu::limits::{GpuFrame, GpuLimits};
use greencam_gpu::output::{
    decode_watermark_seq_yuyv, OutputReadbackReader, OutputReadbackRing, PackError, PackPass,
    PackPipelines, PackUniforms, RingConfig,
};
use greencam_gpu::recovery::{RenderEngine, RenderError};

const TEST_SEQ: FrameSeq = FrameSeq(0x0123_4567_89AB_CDEF);

/// Deterministic LCG — fixed seeds keep every pixel assertion reproducible.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0
    }

    fn between(&mut self, lo: u32, hi: u32) -> u32 {
        lo + (self.next_u64() % u64::from(hi - lo + 1)) as u32
    }
}

fn luma_range(range: YuvRange) -> (u32, u32) {
    match range {
        YuvRange::Limited => (16, 235),
        YuvRange::Full => (0, 255),
    }
}

fn chroma_range(range: YuvRange) -> (u32, u32) {
    match range {
        YuvRange::Limited => (16, 240),
        YuvRange::Full => (0, 255),
    }
}

/// Forward YUV→RGBA in f64, mirroring M1 `unpack.wgsl::yuv_to_rgb`. Returns
/// `None` for out-of-gamut triplets (their clamped RGB cannot round-trip
/// through 8-bit pack), so test data stays strictly inside the gamut.
fn rgb_from_yuv(y8: u32, cb: u32, cr: u32, color: YuvColorSpace) -> Option<[u8; 4]> {
    let (y, cbn, crn) = match color.range {
        YuvRange::Limited => (
            (f64::from(y8) - 16.0) / 219.0,
            (f64::from(cb) - 128.0) / 224.0,
            (f64::from(cr) - 128.0) / 224.0,
        ),
        YuvRange::Full => (
            f64::from(y8) / 255.0,
            (f64::from(cb) - 128.0) / 255.0,
            (f64::from(cr) - 128.0) / 255.0,
        ),
    };
    let (r, g, b) = match color.matrix {
        YuvMatrix::Bt709 => (
            y + 1.5748 * crn,
            y - 0.187324 * cbn - 0.468124 * crn,
            y + 1.8556 * cbn,
        ),
        YuvMatrix::Bt601 => (
            y + 1.402 * crn,
            y - 0.344136 * cbn - 0.714136 * crn,
            y + 1.772 * cbn,
        ),
    };
    if !(0.0..=1.0).contains(&r) || !(0.0..=1.0).contains(&g) || !(0.0..=1.0).contains(&b) {
        return None;
    }
    let to_u8 = |v: f64| -> u8 { (v * 255.0).round() as u8 };
    Some([to_u8(r), to_u8(g), to_u8(b), 255])
}

/// One YUYV pair: luma varies per pixel, chroma is constant across the pair
/// (what `pack_yuyv` averages). Rejection-sampled into the gamut; the neutral
/// fallback always exists, so the loop terminates.
fn draw_gamut_pair(rng: &mut Rng, color: YuvColorSpace) -> ([u8; 4], [u8; 4]) {
    let (y_lo, y_hi) = luma_range(color.range);
    let (c_lo, c_hi) = chroma_range(color.range);
    for _ in 0..500 {
        let cb = rng.between(c_lo, c_hi);
        let cr = rng.between(c_lo, c_hi);
        let y0 = rng.between(y_lo, y_hi);
        let y1 = rng.between(y_lo, y_hi);
        if let (Some(a), Some(b)) = (
            rgb_from_yuv(y0, cb, cr, color),
            rgb_from_yuv(y1, cb, cr, color),
        ) {
            return (a, b);
        }
    }
    let y = rng.between(y_lo, y_hi);
    let neutral = rgb_from_yuv(y, 128, 128, color).expect("neutral YUV is always in gamut");
    (neutral, neutral)
}

/// One NV12 2×2 chroma block: luma varies per pixel, chroma is constant
/// across the block (what `pack_nv12_uv` averages).
fn draw_gamut_block(rng: &mut Rng, color: YuvColorSpace) -> [[u8; 4]; 4] {
    let (y_lo, y_hi) = luma_range(color.range);
    let (c_lo, c_hi) = chroma_range(color.range);
    for _ in 0..500 {
        let cb = rng.between(c_lo, c_hi);
        let cr = rng.between(c_lo, c_hi);
        let lumas = [
            rng.between(y_lo, y_hi),
            rng.between(y_lo, y_hi),
            rng.between(y_lo, y_hi),
            rng.between(y_lo, y_hi),
        ];
        let mut block = [[0u8; 4]; 4];
        let mut all = true;
        for (i, &y8) in lumas.iter().enumerate() {
            match rgb_from_yuv(y8, cb, cr, color) {
                Some(rgba) => block[i] = rgba,
                None => {
                    all = false;
                    break;
                }
            }
        }
        if all {
            return block;
        }
    }
    let y = rng.between(y_lo, y_hi);
    let neutral = rgb_from_yuv(y, 128, 128, color).expect("neutral YUV is always in gamut");
    [neutral, neutral, neutral, neutral]
}

fn gen_yuyv_source(width: u32, height: u32, color: YuvColorSpace) -> Vec<[u8; 4]> {
    let mut rng = Rng::new(0x0123_4567_89AB_CDEF);
    let mut pixels = Vec::with_capacity((width * height) as usize);
    for _ in 0..height {
        let mut x = 0u32;
        while x < width {
            let (a, b) = draw_gamut_pair(&mut rng, color);
            pixels.push(a);
            if x + 1 < width {
                pixels.push(b);
            }
            x += 2;
        }
    }
    pixels
}

fn gen_nv12_source(width: u32, height: u32, color: YuvColorSpace) -> Vec<[u8; 4]> {
    let mut rng = Rng::new(0x89AB_CDEF_0123_4567);
    let mut pixels = vec![[0u8; 4]; (width * height) as usize];
    let uv_w = width.div_ceil(2);
    for cy in 0..height.div_ceil(2) {
        for cx in 0..uv_w {
            let block = draw_gamut_block(&mut rng, color);
            for dy in 0..2u32 {
                for dx in 0..2u32 {
                    let x = cx * 2 + dx;
                    let y = cy * 2 + dy;
                    if x < width && y < height {
                        pixels[(y * width + x) as usize] = block[(dy * 2 + dx) as usize];
                    }
                }
            }
        }
    }
    pixels
}
// ---------------------------------------------------------------------------
// GPU helpers: pack RGBA → scratch → readback, then unpack back to RGBA.
// ---------------------------------------------------------------------------

fn map_readback(device: &wgpu::Device, buffer: &wgpu::Buffer) -> Vec<u8> {
    let ready = Arc::new(AtomicBool::new(false));
    let ready_cb = Arc::clone(&ready);
    let (tx, rx) = std::sync::mpsc::channel();
    buffer.slice(..).map_async(wgpu::MapMode::Read, move |res| {
        ready_cb.store(true, Ordering::Release);
        let _ = tx.send(res);
    });
    while !ready.load(Ordering::Acquire) {
        let _ = device.poll(wgpu::PollType::Poll);
    }
    rx.recv().unwrap().unwrap();
    let mapped = buffer.slice(..).get_mapped_range().unwrap();
    let out = mapped.to_vec();
    drop(mapped);
    buffer.unmap();
    out
}

/// Packs `source` (row-major RGBA) into `layout` and unpacks it back through
/// M1 `unpack_yuyv` / `unpack_nv12`. Returns the packed bytes and the
/// recovered RGBA pixels.
fn pack_and_unpack(
    ctx: &GpuContext,
    pack: &PackPipelines,
    unpack: &UnpackPipelines,
    source: &[[u8; 4]],
    layout: FrameLayout,
    color: YuvColorSpace,
    watermark: Option<FrameSeq>,
) -> (Vec<u8>, Vec<[u8; 4]>) {
    let device = ctx.device();
    let queue = ctx.queue();
    let width = layout.width as usize;
    let height = layout.height as usize;

    let src_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("test-pack-src"),
        size: wgpu::Extent3d {
            width: layout.width,
            height: layout.height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let row_bytes = width * 4;
    let padded_row = row_bytes.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize);
    let mut upload = vec![0u8; padded_row * height];
    for y in 0..height {
        for x in 0..width {
            let dst = &mut upload[y * padded_row + x * 4..][..4];
            dst.copy_from_slice(&source[y * width + x]);
        }
    }
    queue.write_texture(
        src_tex.as_image_copy(),
        &upload,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(padded_row as u32),
            rows_per_image: Some(layout.height),
        },
        wgpu::Extent3d {
            width: layout.width,
            height: layout.height,
            depth_or_array_layers: 1,
        },
    );

    let scratch_len = layout
        .byte_len()
        .next_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT as usize);
    let scratch = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("test-pack-scratch"),
        size: scratch_len as u64,
        usage: wgpu::BufferUsages::STORAGE
            | wgpu::BufferUsages::COPY_DST
            | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let pack_pass = PackPass::new(device, pack, &src_tex, &scratch);
    let pack_uniforms = PackUniforms::for_format(layout, color, watermark)
        .expect("test layouts have 4-byte-aligned strides");

    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("test-pack-encoder"),
    });
    pack_pass.encode(queue, &mut encoder, pack, layout, &pack_uniforms);

    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("test-pack-readback"),
        size: scratch_len as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    encoder.copy_buffer_to_buffer(&scratch, 0, &readback, 0, scratch_len as u64);
    queue.submit([encoder.finish()]);
    let packed = map_readback(device, &readback);
    readback.destroy();

    // Unpack the packed bytes through M1 pipelines.
    let input = match layout.format {
        FrameFormat::Yuyv => UnpackInputFormat::Yuyv,
        FrameFormat::Nv12 => UnpackInputFormat::Nv12,
        other => panic!("pack output format must be YUV, got {other:?}"),
    };
    let ingest_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("test-unpack-ingest"),
        size: scratch_len as u64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&ingest_buf, 0, &packed);

    let camera_base = create_camera_base_texture(device, layout.width, layout.height);
    let unpack_pass = UnpackPass::new(device, unpack, &ingest_buf, &camera_base);
    let unpack_uniforms = UnpackUniforms::for_format(layout, input, color);

    let padded_row_out = row_bytes.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize);
    let rgba_len = padded_row_out * height;
    let rgba_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("test-unpack-readback"),
        size: rgba_len as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("test-unpack-encoder"),
    });
    unpack_pass.encode(queue, &mut encoder, unpack, input, &unpack_uniforms);
    encoder.copy_texture_to_buffer(
        camera_base.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &rgba_buf,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded_row_out as u32),
                rows_per_image: Some(layout.height),
            },
        },
        wgpu::Extent3d {
            width: layout.width,
            height: layout.height,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([encoder.finish()]);
    let mapped = map_readback(device, &rgba_buf);
    rgba_buf.destroy();

    let mut pixels = Vec::with_capacity(width * height);
    for y in 0..height {
        for x in 0..width {
            let base = y * padded_row_out + x * 4;
            pixels.push([
                mapped[base],
                mapped[base + 1],
                mapped[base + 2],
                mapped[base + 3],
            ]);
        }
    }
    (packed, pixels)
}

fn assert_within_1_lsb(actual: &[[u8; 4]], expected: &[[u8; 4]], context: &str) {
    assert_eq!(actual.len(), expected.len(), "{context}: pixel count");
    for (idx, (a, e)) in actual.iter().zip(expected.iter()).enumerate() {
        for ch in 0..4 {
            let diff = a[ch].abs_diff(e[ch]);
            assert!(
                diff <= 1,
                "{context}: pixel {idx} channel {ch} differed by {diff}: actual={a:?}, expected={e:?}"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Uniform, watermark-decode, and shader-lint unit tests (no GPU).
// ---------------------------------------------------------------------------

#[test]
fn pack_uniforms_to_le_bytes_layout() {
    let u = PackUniforms {
        width: 0x0102_0304,
        height: 0x0506_0708,
        y_stride: 16,
        uv_stride: 16,
        uv_offset: 64,
        flags: 0b101,
        watermark_seq_lo: 0x89AB_CDEF,
        watermark_seq_hi: 0x0123_4567,
    };
    let bytes = u.to_le_bytes();
    assert_eq!(bytes.len(), 32);
    let words = [
        0x0102_0304u32,
        0x0506_0708,
        16,
        16,
        64,
        0b101,
        0x89AB_CDEF,
        0x0123_4567,
    ];
    for (i, word) in words.iter().enumerate() {
        assert_eq!(&bytes[i * 4..(i + 1) * 4], &word.to_le_bytes(), "word {i}");
    }
}

#[test]
fn pack_uniforms_validate_stride_watermark_and_format() {
    let color = YuvColorSpace::default();

    // YUYV: y_stride must be 4-byte aligned for word-aligned row writes.
    let bad_stride = FrameLayout {
        width: 6,
        height: 4,
        stride_bytes: 13,
        format: FrameFormat::Yuyv,
    };
    assert_eq!(
        PackUniforms::for_format(bad_stride, color, None),
        Err(PackError::UnsupportedStride)
    );

    // NV12: the shared driver stride covers luma and UV planes.
    let bad_nv12 = FrameLayout {
        width: 8,
        height: 4,
        stride_bytes: 13,
        format: FrameFormat::Nv12,
    };
    assert_eq!(
        PackUniforms::for_format(bad_nv12, color, None),
        Err(PackError::UnsupportedStride)
    );

    // Only YUV output layouts are packable.
    let rgba = FrameLayout {
        width: 8,
        height: 4,
        stride_bytes: 32,
        format: FrameFormat::Rgba8Unorm,
    };
    assert_eq!(
        PackUniforms::for_format(rgba, color, None),
        Err(PackError::UnsupportedFormat)
    );

    // Watermark flag + 64-bit seq split into hi/lo words; off by default.
    let yuyv = FrameLayout {
        width: 8,
        height: 4,
        stride_bytes: 16,
        format: FrameFormat::Yuyv,
    };
    let on = PackUniforms::for_format(yuyv, color, Some(TEST_SEQ)).unwrap();
    assert_ne!(on.flags & PackUniforms::FLAG_WATERMARK, 0);
    assert_eq!(on.watermark_seq_hi, 0x0123_4567);
    assert_eq!(on.watermark_seq_lo, 0x89AB_CDEF);

    let off = PackUniforms::for_format(yuyv, color, None).unwrap();
    assert_eq!(off.flags & PackUniforms::FLAG_WATERMARK, 0);
    assert_eq!(off.watermark_seq_hi, 0);
    assert_eq!(off.watermark_seq_lo, 0);

    // NV12 carries the chroma-plane offset and stride.
    let nv12 = FrameLayout {
        width: 8,
        height: 4,
        stride_bytes: 16,
        format: FrameFormat::Nv12,
    };
    let u = PackUniforms::for_format(nv12, color, None).unwrap();
    assert_eq!(u.y_stride, 16);
    assert_eq!(u.uv_stride, 16);
    assert_eq!(u.uv_offset, 64);
    assert_eq!(u.flags & PackUniforms::FLAG_MIRROR_X, 0);
    let mirrored = u.with_mirror_x(true);
    assert_ne!(mirrored.flags & PackUniforms::FLAG_MIRROR_X, 0);
    assert_eq!(
        mirrored.with_mirror_x(false).flags & PackUniforms::FLAG_MIRROR_X,
        0
    );
}

#[test]
fn pack_mirror_x_flips_yuyv_and_nv12_horizontally() {
    let ctx = GpuContext::new_headless().expect("headless wgpu context");
    let pack = PackPipelines::new(ctx.device());
    let unpack = UnpackPipelines::new(ctx.device());
    let color = limited_bt709();
    let width = 8u32;
    let height = 4u32;

    // Left half red, right half blue.
    let mut source = vec![[0u8; 4]; (width * height) as usize];
    for y in 0..height {
        for x in 0..width {
            source[(y * width + x) as usize] = if x < width / 2 {
                [220, 20, 20, 255]
            } else {
                [20, 20, 220, 255]
            };
        }
    }

    for format in [FrameFormat::Yuyv, FrameFormat::Nv12] {
        let stride_bytes = match format {
            FrameFormat::Yuyv => width * 2,
            FrameFormat::Nv12 => width,
            _ => unreachable!(),
        };
        let layout = FrameLayout {
            width,
            height,
            stride_bytes,
            format,
        };
        let device = ctx.device();
        let queue = ctx.queue();
        let src_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("test-pack-mirror-src"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let row_bytes = width as usize * 4;
        let padded_row = row_bytes.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize);
        let mut upload = vec![0u8; padded_row * height as usize];
        for y in 0..height as usize {
            for x in 0..width as usize {
                upload[y * padded_row + x * 4..][..4]
                    .copy_from_slice(&source[y * width as usize + x]);
            }
        }
        queue.write_texture(
            src_tex.as_image_copy(),
            &upload,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded_row as u32),
                rows_per_image: Some(height),
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        let scratch_len = layout
            .byte_len()
            .next_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT as usize);
        let scratch = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("test-pack-mirror-scratch"),
            size: scratch_len as u64,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_DST
                | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let pass = PackPass::new(device, &pack, &src_tex, &scratch);
        let uniforms = PackUniforms::for_format(layout, color, None)
            .expect("aligned layout")
            .with_mirror_x(true);
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("test-pack-mirror-enc"),
        });
        pass.encode(queue, &mut encoder, &pack, layout, &uniforms);
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("test-pack-mirror-readback"),
            size: scratch_len as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_buffer_to_buffer(&scratch, 0, &readback, 0, scratch_len as u64);
        queue.submit([encoder.finish()]);
        let packed = map_readback(device, &readback);
        readback.destroy();

        let ingest_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("test-unpack-mirror-ingest"),
            size: scratch_len as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&ingest_buf, 0, &packed);
        let camera_base = create_camera_base_texture(device, width, height);
        let unpack_pass = UnpackPass::new(device, &unpack, &ingest_buf, &camera_base);
        let input = match format {
            FrameFormat::Yuyv => UnpackInputFormat::Yuyv,
            FrameFormat::Nv12 => UnpackInputFormat::Nv12,
            _ => unreachable!(),
        };
        let unpack_uniforms = UnpackUniforms::for_format(layout, input, color);
        let rgba_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("test-unpack-mirror-readback"),
            size: (padded_row * height as usize) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("test-unpack-mirror-enc"),
        });
        unpack_pass.encode(queue, &mut encoder, &unpack, input, &unpack_uniforms);
        encoder.copy_texture_to_buffer(
            camera_base.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &rgba_buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_row as u32),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        queue.submit([encoder.finish()]);
        let mapped = map_readback(device, &rgba_buf);
        rgba_buf.destroy();

        // After horizontal mirror, left pixel (x=0) is blue and right pixel (x=7) is red.
        let left = &mapped[0..3];
        let right = &mapped[(width as usize - 1) * 4..][..3];
        assert!(
            left[2] > left[0] + 100,
            "{format:?}: left should be blue, got {left:?}"
        );
        assert!(
            right[0] > right[2] + 100,
            "{format:?}: right should be red, got {right:?}"
        );
    }
}

/// Builds a watermark row-0 the way `pack_yuyv` writes it: 4 px per bit,
/// MSB-first 32-bit magic then 64-bit `FrameSeq`, luma 235/16 at even bytes.
fn encode_watermark_row(width: u32, seq: FrameSeq) -> Vec<u8> {
    let mut row = vec![0xAAu8; (width * 2) as usize];
    for i in 0..96u32 {
        let bit = if i < 32u32 {
            (PackUniforms::WATERMARK_MAGIC >> (31u32 - i)) & 1u32
        } else {
            ((seq.raw() >> (63u32 - (i - 32u32))) & 1u64) as u32
        };
        row[8 * i as usize] = if bit == 1 { 235 } else { 16 };
    }
    row
}

#[test]
fn decode_watermark_seq_yuyv_round_trips_and_rejects() {
    let row = encode_watermark_row(640, TEST_SEQ);
    assert_eq!(decode_watermark_seq_yuyv(&row, 640), Some(TEST_SEQ));

    // A different seq round-trips too.
    let other = FrameSeq(0xFFFF_FFFF_FFFF_FFFF);
    assert_eq!(
        decode_watermark_seq_yuyv(&encode_watermark_row(1920, other), 1920),
        Some(other)
    );

    // Bad magic preamble → None.
    let mut broken = encode_watermark_row(640, TEST_SEQ);
    broken[0] = 235; // forces the magic's first bit to 1
    assert_eq!(decode_watermark_seq_yuyv(&broken, 640), None);

    // Too-short row or too-narrow frame → None.
    assert_eq!(decode_watermark_seq_yuyv(&row[..767], 640), None);
    assert_eq!(decode_watermark_seq_yuyv(&row, 383), None);
}

/// `pack.wgsl` is a built-in shader, not plugin WGSL: it must bind the
/// runtime-sized `array<u32>` scratch of spec §5.1 (the same shape as M1
/// `unpack.wgsl`), which the plugin lint (`UNIFORM_BOUND`) deliberately
/// rejects. The gate here is the shader_compile.rs discipline: naga parse +
/// validate, all three compute entry points present, and no `while` or
/// runtime-bounded loop (pack is loop-free by construction).
#[test]
fn pack_shader_parses_validates_and_exposes_entry_points() {
    let source = include_str!("../src/output/shaders/pack.wgsl");
    let module = naga::front::wgsl::parse_str(source)
        .unwrap_or_else(|e| panic!("naga parse pack.wgsl: {e}"));
    let mut validator = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    );
    validator
        .validate(&module)
        .unwrap_or_else(|e| panic!("naga validate pack.wgsl: {e}"));
    for entry in ["pack_yuyv", "pack_nv12_y", "pack_nv12_uv"] {
        assert!(
            module
                .entry_points
                .iter()
                .any(|e| e.name == entry && e.stage == naga::ShaderStage::Compute),
            "pack.wgsl is missing compute entry point {entry}"
        );
    }
    // Loop discipline (AM-21): no `while` token, no `Statement::Loop` at all
    // (pack is loop-free by construction — every entry point is straight-line).
    assert!(
        !source.contains("while"),
        "pack.wgsl must not contain a `while` loop"
    );
    for (_, function) in module.functions.iter() {
        assert!(
            !contains_loop(&function.body),
            "pack.wgsl function {:?} contains an unlintable loop",
            function.name
        );
    }
}

/// Recursive `Statement::Loop` scan mirroring `lint.rs::check_block`.
fn contains_loop(block: &naga::Block) -> bool {
    block.iter().any(|stmt| match stmt {
        naga::Statement::Loop {
            body, continuing, ..
        } => contains_loop(body) || contains_loop(continuing),
        naga::Statement::If { accept, reject, .. } => {
            contains_loop(accept) || contains_loop(reject)
        }
        naga::Statement::Block(inner) => contains_loop(inner),
        naga::Statement::Switch { cases, .. } => cases.iter().any(|case| contains_loop(&case.body)),
        _ => false,
    })
}

// ---------------------------------------------------------------------------
// Headless GPU round-trip tests: pack → M1 unpack within ±1 LSB.
// ---------------------------------------------------------------------------

fn limited_bt709() -> YuvColorSpace {
    YuvColorSpace {
        range: YuvRange::Limited,
        matrix: YuvMatrix::Bt709,
    }
}

fn limited_bt601() -> YuvColorSpace {
    YuvColorSpace {
        range: YuvRange::Limited,
        matrix: YuvMatrix::Bt601,
    }
}

fn full_bt709() -> YuvColorSpace {
    YuvColorSpace {
        range: YuvRange::Full,
        matrix: YuvMatrix::Bt709,
    }
}

fn assert_round_trip(
    format: FrameFormat,
    width: u32,
    height: u32,
    stride: u32,
    color: YuvColorSpace,
) {
    let ctx = GpuContext::new_headless().expect("headless wgpu adapter");
    let pack = PackPipelines::new(ctx.device());
    let unpack = UnpackPipelines::new(ctx.device());
    let layout = FrameLayout {
        width,
        height,
        stride_bytes: stride,
        format,
    };
    assert!(
        layout.stride_is_valid() && stride.is_multiple_of(4),
        "test layout stride {stride} must be valid and 4-aligned"
    );
    let source = match format {
        FrameFormat::Yuyv => gen_yuyv_source(width, height, color),
        FrameFormat::Nv12 => gen_nv12_source(width, height, color),
        other => panic!("pack output format must be YUV, got {other:?}"),
    };
    let (_, recovered) = pack_and_unpack(&ctx, &pack, &unpack, &source, layout, color, None);
    assert_within_1_lsb(
        &recovered,
        &source,
        &format!("round-trip {format:?} {width}x{height} stride {stride}"),
    );
}

#[test]
fn pack_yuyv_round_trip_limited_bt709_padded_stride() {
    // 6 px wide → min_row_bytes 12; driver bytesperline 16 is 4-aligned and padded.
    assert_round_trip(FrameFormat::Yuyv, 6, 4, 16, limited_bt709());
}

#[test]
fn pack_yuyv_round_trip_limited_bt601() {
    assert_round_trip(FrameFormat::Yuyv, 8, 4, 16, limited_bt601());
}

#[test]
fn pack_yuyv_round_trip_full_bt709_padded_stride() {
    // 8 px wide → min_row_bytes 16; padded driver bytesperline 20.
    assert_round_trip(FrameFormat::Yuyv, 8, 4, 20, full_bt709());
}

#[test]
fn pack_nv12_round_trip_limited_bt709_padded_stride() {
    // 8 px wide → min_row_bytes 8; padded driver bytesperline 12 for both planes.
    assert_round_trip(FrameFormat::Nv12, 8, 4, 12, limited_bt709());
}

#[test]
fn pack_nv12_round_trip_limited_bt601() {
    assert_round_trip(FrameFormat::Nv12, 8, 4, 16, limited_bt601());
}

#[test]
fn pack_nv12_round_trip_full_bt709() {
    assert_round_trip(FrameFormat::Nv12, 8, 4, 16, full_bt709());
}

// ---------------------------------------------------------------------------
// Test-mode frame-stamp watermark (AM-15): encode at P360 / P1080, decode.
// ---------------------------------------------------------------------------

#[test]
fn watermark_yuyv_p360_encodes_and_decodes_exact_seq() {
    let ctx = GpuContext::new_headless().expect("headless wgpu adapter");
    let pack = PackPipelines::new(ctx.device());
    let unpack = UnpackPipelines::new(ctx.device());
    let layout = FrameLayout {
        width: 640,
        height: 360,
        stride_bytes: 1280,
        format: FrameFormat::Yuyv,
    };
    let color = YuvColorSpace::for_raw_yuv(layout.height); // P360 → Bt601
    let source = vec![[100u8, 100, 100, 255]; (layout.width * layout.height) as usize];

    let (packed, _) = pack_and_unpack(&ctx, &pack, &unpack, &source, layout, color, Some(TEST_SEQ));
    assert_eq!(
        decode_watermark_seq_yuyv(&packed, layout.width),
        Some(TEST_SEQ),
        "P360 watermark must recover the exact FrameSeq"
    );
}

#[test]
fn watermark_yuyv_p1080_encodes_and_decodes_exact_seq() {
    let ctx = GpuContext::new_headless().expect("headless wgpu adapter");
    let pack = PackPipelines::new(ctx.device());
    let unpack = UnpackPipelines::new(ctx.device());
    let layout = FrameLayout {
        width: 1920,
        height: 1080,
        stride_bytes: 3840,
        format: FrameFormat::Yuyv,
    };
    let color = YuvColorSpace::for_raw_yuv(layout.height); // P1080 → Bt709
    let source = vec![[100u8, 100, 100, 255]; (layout.width * layout.height) as usize];

    let (packed, _) = pack_and_unpack(&ctx, &pack, &unpack, &source, layout, color, Some(TEST_SEQ));
    assert_eq!(
        decode_watermark_seq_yuyv(&packed, layout.width),
        Some(TEST_SEQ),
        "P1080 watermark must recover the exact FrameSeq"
    );
}

#[test]
fn watermark_disabled_leaves_row0_unaltered() {
    let ctx = GpuContext::new_headless().expect("headless wgpu adapter");
    let pack = PackPipelines::new(ctx.device());
    let unpack = UnpackPipelines::new(ctx.device());
    let layout = FrameLayout {
        width: 640,
        height: 360,
        stride_bytes: 1280,
        format: FrameFormat::Yuyv,
    };
    let color = YuvColorSpace::for_raw_yuv(layout.height);
    let source = vec![[100u8, 100, 100, 255]; (layout.width * layout.height) as usize];

    let (off, _) = pack_and_unpack(&ctx, &pack, &unpack, &source, layout, color, None);
    let (on, _) = pack_and_unpack(&ctx, &pack, &unpack, &source, layout, color, Some(TEST_SEQ));

    // Disabled: no watermark is decodable, and row 0 is the plain gray pack.
    assert_eq!(decode_watermark_seq_yuyv(&off, layout.width), None);
    // Gray 100 → y_n = 100/255 → Y = round(16 + 219·100/255) = 102; Cb = Cr = 128.
    let expected_word: u32 = 102 | (128 << 8) | (102 << 16) | (128 << 24);
    for w in 0..(layout.width / 2) {
        let start = (w * 4) as usize;
        let got = u32::from_le_bytes(off[start..start + 4].try_into().unwrap());
        assert_eq!(got, expected_word, "row-0 word {w} with watermark disabled");
    }

    // The watermark is confined to the first 384 px (768 bytes) of row 0.
    assert_eq!(
        &on[768..],
        &off[768..],
        "bytes past the watermark must be unaltered"
    );
}

// ---------------------------------------------------------------------------
// M3 Task 6 (spec §5.2, plan Task 6): 4-slot output readback ring wired into
// `RenderEngine` — single-submit pack + readback, exact bytes, zero alloc,
// simultaneous `GpuFrame` preview, device-loss rebuild, 2-slot stretch (AM-15).
// ---------------------------------------------------------------------------

/// P360 headless dimensions: capture and output preset match 1:1 so the
/// passthrough path keeps `camera_base` (the MockCapture color bars) as the
/// composited texture the ring packs from.
const OUT_W: u32 = 640;
const OUT_H: u32 = 360;

/// The 8-column color-bar pattern `MockCapture::fixed()` fills (mock.rs).
const BAR_RGBA: [[u8; 4]; 8] = [
    [255, 255, 255, 255],
    [255, 255, 0, 255],
    [0, 255, 255, 255],
    [0, 255, 0, 255],
    [255, 0, 255, 255],
    [255, 0, 0, 255],
    [0, 0, 255, 255],
    [16, 16, 16, 255],
];

fn bar_index(x: u32, width: u32) -> usize {
    ((u64::from(x) * 8) / u64::from(width)).min(7) as usize
}

/// f32 mirror of `pack.wgsl::rgb_to_yuv` (same operation order, same IEEE-754
/// binary32 arithmetic, `round`-half-away-from-zero, spec clamps).
fn mirror_rgb_to_yuv(px: [u8; 4], color: YuvColorSpace) -> (u32, u32, u32) {
    let r = f32::from(px[0]) / 255.0;
    let g = f32::from(px[1]) / 255.0;
    let b = f32::from(px[2]) / 255.0;
    let (y_n, cb_n, cr_n) = match color.matrix {
        YuvMatrix::Bt601 => {
            let y_n = 0.2990 * r + 0.5870 * g + 0.1140 * b;
            (y_n, (b - y_n) / 1.7720, (r - y_n) / 1.4020)
        }
        YuvMatrix::Bt709 => {
            let y_n = 0.2126 * r + 0.7152 * g + 0.0722 * b;
            (y_n, (b - y_n) / 1.8556, (r - y_n) / 1.5748)
        }
    };
    let quantize = |v: f32, lo: f32, hi: f32| -> u32 { v.round().clamp(lo, hi) as u32 };
    match color.range {
        YuvRange::Limited => (
            quantize(16.0 + y_n * 219.0, 16.0, 235.0),
            quantize(128.0 + cb_n * 224.0, 16.0, 240.0),
            quantize(128.0 + cr_n * 224.0, 16.0, 240.0),
        ),
        YuvRange::Full => (
            quantize(y_n * 255.0, 0.0, 255.0),
            quantize(128.0 + cb_n * 255.0, 0.0, 255.0),
            quantize(128.0 + cr_n * 255.0, 0.0, 255.0),
        ),
    }
}

/// Exact expected packed bytes for the MockCapture color-bar image in `layout`.
fn expected_bars(layout: FrameLayout, color: YuvColorSpace) -> Vec<u8> {
    let width = layout.width;
    let height = layout.height;
    let stride = layout.stride_bytes as usize;
    let px_at = |x: u32, _: u32| -> [u8; 4] { BAR_RGBA[bar_index(x.min(width - 1), width)] };

    match layout.format {
        FrameFormat::Yuyv => {
            let mut out = vec![0u8; stride * height as usize];
            for y in 0..height {
                let mut x0 = 0u32;
                while x0 < width {
                    let (y0, cb0, cr0) = mirror_rgb_to_yuv(px_at(x0, y), color);
                    let (y1, cb1, cr1) = mirror_rgb_to_yuv(px_at(x0 + 1, y), color);
                    let word =
                        y0 | (((cb0 + cb1) / 2) << 8) | (y1 << 16) | (((cr0 + cr1) / 2) << 24);
                    let at = y as usize * stride + x0 as usize * 2;
                    out[at..at + 4].copy_from_slice(&word.to_le_bytes());
                    x0 += 2;
                }
            }
            out
        }
        FrameFormat::Nv12 => {
            let mut out = vec![0u8; layout.byte_len()];
            for y in 0..height {
                let mut x0 = 0u32;
                while x0 < width {
                    let mut word = 0u32;
                    for k in 0..4u32 {
                        let (yv, _, _) = mirror_rgb_to_yuv(px_at(x0 + k, y), color);
                        word |= yv << (8 * k);
                    }
                    let at = ((y as usize * stride + x0 as usize) >> 2) * 4;
                    out[at..at + 4].copy_from_slice(&word.to_le_bytes());
                    x0 += 4;
                }
            }
            let uv_offset = stride * height as usize;
            for cy in 0..height.div_ceil(2) {
                let mut x0 = 0u32;
                while x0 < width {
                    let mut u0 = 0u32;
                    let mut v0 = 0u32;
                    for k in 0..2u32 {
                        for dy in 0..2u32 {
                            let (_, cb, cr) = mirror_rgb_to_yuv(px_at(x0 + k, cy * 2 + dy), color);
                            u0 += cb;
                            v0 += cr;
                        }
                    }
                    u0 /= 4;
                    v0 /= 4;
                    let mut u1 = 0u32;
                    let mut v1 = 0u32;
                    for k in 2..4u32 {
                        for dy in 0..2u32 {
                            let (_, cb, cr) = mirror_rgb_to_yuv(px_at(x0 + k, cy * 2 + dy), color);
                            u1 += cb;
                            v1 += cr;
                        }
                    }
                    u1 /= 4;
                    v1 /= 4;
                    let word = u0 | (v0 << 8) | (u1 << 16) | (v1 << 24);
                    let at = ((uv_offset + cy as usize * stride + (x0 as usize / 2) * 2) >> 2) * 4;
                    out[at..at + 4].copy_from_slice(&word.to_le_bytes());
                    x0 += 4;
                }
            }
            out
        }
        other => panic!("output ring layout must be YUV, got {other:?}"),
    }
}

/// Test-local countme marker for the steady-state loop (same convention as
/// `render_loop_alloc.rs`: `countme` only tracks types carrying a `Count<T>`).
struct LoopRecord {
    _count: countme::Count<Self>,
}

impl LoopRecord {
    fn new() -> Self {
        Self {
            _count: countme::Count::default(),
        }
    }
}

/// Builds a `RenderEngine` over a 640x360 `MockCapture` (fixed color bars).
fn build_output_engine() -> (RenderEngine, MockCapture) {
    let ctx = GpuContext::new_headless().expect("headless wgpu context");
    let mut capture = MockCapture::fixed();
    let layout = capture
        .open(CaptureReq {
            device_id: None,
            width: OUT_W,
            height: OUT_H,
            fps: 60,
            preferred_formats: vec![FrameFormat::Rgba8Unorm],
            prefer_mjpg: false,
        })
        .expect("MockCapture::open");
    let ingest = greencam_gpu::ingest::IngestPipeline::new(
        &ctx,
        layout.width,
        layout.height,
        layout.byte_len(),
    )
    .expect("IngestPipeline::new");
    let textures =
        greencam_gpu::texture::TextureManager::new(ctx.device(), ctx.queue(), GpuLimits::default());
    let engine = RenderEngine::new(ctx, ingest, textures).expect("RenderEngine::new");
    (engine, capture)
}

/// Fills one capture frame into the engine's ingest writer (M1 retry pattern).
fn feed_with(
    engine: &mut RenderEngine,
    writer: &mut CaptureIngestWriter,
    capture: &mut MockCapture,
) {
    for _ in 0..1000 {
        if writer
            .fill_from_capture(capture)
            .expect("fill_from_capture")
            .is_some()
        {
            return;
        }
        let device = engine.ctx().device().clone();
        engine
            .ingest_mut()
            .ring_mut()
            .render_prepare_slots(&device)
            .expect("render_prepare_slots");
        std::thread::sleep(Duration::from_millis(2));
    }
    panic!("no writable ingest slot (ring stall)");
}

fn passthrough_config() -> PipelineConfig {
    PipelineConfig {
        layers: vec![],
        output_preset: greencam_core::layer::OutputPreset::P360,
        ..Default::default()
    }
}

/// Pumps the ring (publishing completed maps) until `target_seq` is consumed
/// with exact bytes. Bounded by wall-clock time so slow software adapters
/// (WARP / lavapipe under parallel test load) never time out prematurely.
fn pump_consume(
    engine: &mut RenderEngine,
    reader: &OutputReadbackReader,
    layout: FrameLayout,
    expected: &[u8],
    target_seq: u64,
) {
    const READBACK_TIMEOUT: Duration = Duration::from_secs(10);
    let device = engine.ctx().device().clone();
    let deadline = Instant::now() + READBACK_TIMEOUT;
    loop {
        if let Some(ring) = engine.output_ring_mut() {
            ring.poll_and_publish(&device);
        }
        if let Some((seq, pts)) = reader.try_consume(|frame| {
            assert_eq!(frame.layout, layout, "consumed layout");
            assert_eq!(frame.bytes.len(), layout.byte_len(), "consumed byte length");
            assert_eq!(
                frame.bytes,
                &expected[..layout.byte_len()],
                "seq {} exact bytes",
                frame.seq.raw()
            );
            (frame.seq.raw(), frame.pts_ns)
        }) {
            assert_eq!(seq, target_seq, "consumed sequence");
            // MockCapture stamps pts = seq * (1e9 / fps); the ring must carry
            // the capture pts through untouched.
            assert_eq!(
                pts,
                target_seq * (1_000_000_000 / 60),
                "consumed pts follows the 60 Hz capture period"
            );
            return;
        }
        if Instant::now() >= deadline {
            panic!("readback for seq {target_seq} never published within {READBACK_TIMEOUT:?}");
        }
        std::thread::yield_now();
    }
}

fn steady_frame_count(engine: &RenderEngine) -> usize {
    if engine.ctx().adapter_info().device_type != wgpu::DeviceType::Cpu
        || std::env::var_os("GREENCAM_TEST_FULL").is_some()
    {
        300
    } else {
        30
    }
}

/// (a) 300 steady-state frames through `RenderEngine` + ring + reader produce
/// exact YUYV/NV12 bytes with zero `countme` growth (both formats, sequential).
#[test]
fn steady_300_frames_exact_bytes_zero_alloc() {
    countme::enable(true);

    for format in [FrameFormat::Yuyv, FrameFormat::Nv12] {
        let stride = match format {
            FrameFormat::Yuyv => OUT_W * 2,
            FrameFormat::Nv12 => OUT_W,
            other => panic!("output ring format must be YUV, got {other:?}"),
        };
        let layout = FrameLayout {
            width: OUT_W,
            height: OUT_H,
            stride_bytes: stride,
            format,
        };
        let color = YuvColorSpace::for_raw_yuv(OUT_H); // 360 rows -> Bt601 Limited
        let expected = expected_bars(layout, color);

        let (mut engine, mut capture) = build_output_engine();
        let mut writer = engine.ingest_mut().writer();
        let reader = engine
            .attach_output(&RingConfig::new(layout, color))
            .expect("attach_output");
        let config = passthrough_config();

        // Warmup: first-config sync + pipeline compilation + first readbacks.
        for seq in 1..=3u64 {
            feed_with(&mut engine, &mut writer, &mut capture);
            {
                let frame = engine.render_frame(&config, &[]).expect("warmup frame");
                assert!(frame.passthrough, "P360 passthrough keeps camera_base");
            }
            pump_consume(&mut engine, &reader, layout, &expected, seq);
        }

        let record = LoopRecord::new();
        let baseline = countme::get::<LoopRecord>();
        assert!(baseline.total > 0, "countme must be active");
        assert_eq!(baseline.live, 1, "exactly one pre-allocated LoopRecord");

        // 300 steady-state frames (30 on CPU software adapters), consumed
        // synchronously per frame.
        let steady = steady_frame_count(&engine);
        if steady < 300 {
            eprintln!("output_pack_ring: CPU software adapter detected; running {steady} steady frames for {format:?} (set GREENCAM_TEST_FULL=1 for 300)");
        }
        for next_seq in (4u64..).take(steady) {
            feed_with(&mut engine, &mut writer, &mut capture);
            {
                let _frame = engine.render_frame(&config, &[]).expect("steady frame");
            }
            pump_consume(&mut engine, &reader, layout, &expected, next_seq);
        }

        let after = countme::get::<LoopRecord>();
        assert_eq!(
            after.total - baseline.total,
            0,
            "{format:?} steady-state loop must allocate zero tracked records"
        );
        assert_eq!(after.live, baseline.live);
        let _ = &record; // keep the tracked record alive across the loop
    }
}

/// (b) The zero-copy `GpuFrame` preview texture stays valid while the ring
/// packs + reads back from the same composited frame simultaneously.
#[test]
fn gpuframe_preview_texture_valid_while_readback_active() {
    let layout = FrameLayout {
        width: OUT_W,
        height: OUT_H,
        stride_bytes: OUT_W * 2,
        format: FrameFormat::Yuyv,
    };
    let color = YuvColorSpace::for_raw_yuv(OUT_H);
    let expected = expected_bars(layout, color);

    let (mut engine, mut capture) = build_output_engine();
    let mut writer = engine.ingest_mut().writer();
    let reader = engine
        .attach_output(&RingConfig::new(layout, color))
        .expect("attach_output");
    let device = engine.ctx().device().clone();
    let queue = engine.ctx().queue().clone();
    let config = passthrough_config();

    feed_with(&mut engine, &mut writer, &mut capture);
    let frame = engine
        .render_frame(&config, &[])
        .expect("passthrough frame");
    assert!(frame.passthrough);

    // Clone the handles (Arc-backed wgpu handles) so the preview outlives the
    // engine borrow — it still points at the very texture the ring packs from.
    let preview_texture = frame.texture.clone();
    let preview_view = frame.view.clone();
    let preview = GpuFrame {
        texture: &preview_texture,
        view: &preview_view,
        layout: FrameLayout {
            width: OUT_W,
            height: OUT_H,
            stride_bytes: OUT_W * 4,
            format: FrameFormat::Rgba8Unorm,
        },
        seq: FrameSeq(1),
        pts_ns: 0,
        passthrough: frame.passthrough,
    };

    // Readback consumes the same frame while the preview handle is live.
    pump_consume(&mut engine, &reader, layout, &expected, 1);

    // Probe the preview texture: bar 0 white at x=4, bar 1 yellow at x=84.
    let rgba_len = (OUT_W * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * OUT_H;
    let probe = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("test-preview-probe"),
        size: rgba_len as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("test-preview-probe-encoder"),
    });
    encoder.copy_texture_to_buffer(
        preview.texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &probe,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(OUT_W * 4),
                rows_per_image: Some(OUT_H),
            },
        },
        wgpu::Extent3d {
            width: OUT_W,
            height: OUT_H,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([encoder.finish()]);
    let mapped = map_readback(&device, &probe);
    probe.destroy();

    let at = |x: u32, y: u32| -> [u8; 4] {
        let base = y as usize * (OUT_W * 4) as usize + x as usize * 4;
        [
            mapped[base],
            mapped[base + 1],
            mapped[base + 2],
            mapped[base + 3],
        ]
    };
    assert_eq!(
        at(4, 4),
        BAR_RGBA[0],
        "preview bar 0 (white) survives readback"
    );
    assert_eq!(
        at(84, 4),
        BAR_RGBA[1],
        "preview bar 1 (yellow) survives readback"
    );
    // The preview view is still bindable/valid after the full readback cycle.
    let _ = preview.view;
}

/// (c) `GpuDeviceLost` drops the old ring (never `buffer.destroy()`), rebuilds
/// a fresh one on the new device, and stale readers never panic on mapped
/// `BufferView`s.
#[test]
fn device_lost_rebuilds_readback_ring_without_panicking() {
    let layout = FrameLayout {
        width: OUT_W,
        height: OUT_H,
        stride_bytes: OUT_W * 2,
        format: FrameFormat::Yuyv,
    };
    let color = YuvColorSpace::for_raw_yuv(OUT_H);
    let expected = expected_bars(layout, color);

    let (mut engine, mut capture) = build_output_engine();
    let mut writer = engine.ingest_mut().writer();
    let stale_reader = engine
        .attach_output(&RingConfig::new(layout, color))
        .expect("attach_output");
    let config = passthrough_config();

    // Render 5 frames; consume the first two so later slots stay Published/Mapped.
    for seq in 1..=2u64 {
        feed_with(&mut engine, &mut writer, &mut capture);
        {
            engine.render_frame(&config, &[]).expect("pre-loss frame");
        }
        pump_consume(&mut engine, &stale_reader, layout, &expected, seq);
    }
    for _ in 3..=5u64 {
        feed_with(&mut engine, &mut writer, &mut capture);
        {
            engine.render_frame(&config, &[]).expect("pre-loss frame");
        }
    }

    // Simulated TDR: the frame boundary reports the loss and recovery runs.
    engine.ctx().simulate_device_lost();
    let err = engine.render_frame(&config, &[]).unwrap_err();
    assert!(
        matches!(err, RenderError::DeviceLost(HostError::GpuDeviceLost)),
        "expected DeviceLost(GpuDeviceLost), got {err:?}"
    );
    assert_eq!(engine.counters().device_lost_count, 1);

    // The ring was rebuilt on the new device: a fresh reader flows again.
    // The rebuilt `camera_base` starts empty, so feed a capture frame first.
    let fresh_reader = engine.output_reader().expect("rebuilt ring reader");
    let mut fresh_writer = engine.ingest_mut().writer();
    feed_with(&mut engine, &mut fresh_writer, &mut capture);
    {
        engine
            .render_frame(&config, &[])
            .expect("post-recovery frame");
    }
    pump_consume(&mut engine, &fresh_reader, layout, &expected, 6);

    // The stale reader points at the dropped ring's shared state: it must not
    // panic on mapped/stale BufferViews (None or stale bytes are both fine).
    let _ = stale_reader.try_consume(|frame| frame.seq.raw());

    // Steady rendering continues after recovery with the rebuilt ring.
    feed_with(&mut engine, &mut fresh_writer, &mut capture);
    {
        engine
            .render_frame(&config, &[])
            .expect("post-recovery frame");
    }
    pump_consume(&mut engine, &fresh_reader, layout, &expected, 7);
}

/// (d) Test-only 2-slot stretch depth (AM-15): the ring caps in-flight slots
/// and skips cleanly at depth, and the engine honors the configured depth.
#[test]
fn stretch_two_slot_mode_caps_in_flight_and_engine_honors_depth() {
    let layout = FrameLayout {
        width: OUT_W,
        height: OUT_H,
        stride_bytes: OUT_W * 2,
        format: FrameFormat::Yuyv,
    };
    let color = YuvColorSpace::for_raw_yuv(OUT_H);

    // Ring-level: with depth 2, two unpublished claims saturate the ring and
    // the third claim is skipped (never blocks).
    let ctx = GpuContext::new_headless().expect("headless wgpu context");
    let (mut ring, reader) = OutputReadbackRing::configure_stretch(ctx.device(), layout, color, 2)
        .expect("configure_stretch depth 2");
    let src = ctx.device().create_texture(&wgpu::TextureDescriptor {
        label: Some("test-stretch-src"),
        size: wgpu::Extent3d {
            width: OUT_W,
            height: OUT_H,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });

    let mut encoder = ctx
        .device()
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("test-stretch-encoder"),
        });
    let slot1 = ring
        .encode_pack_and_copy(
            ctx.device(),
            ctx.queue(),
            &mut encoder,
            &src,
            FrameSeq(1),
            0,
        )
        .expect("first claim under depth 2");
    ring.mark_copy_submitted(slot1);
    let slot2 = ring
        .encode_pack_and_copy(
            ctx.device(),
            ctx.queue(),
            &mut encoder,
            &src,
            FrameSeq(2),
            1,
        )
        .expect("second claim under depth 2");
    ring.mark_copy_submitted(slot2);
    assert_ne!(slot1, slot2, "the two claims must use distinct slots");

    // Depth gate: a third claim is skipped cleanly.
    assert!(
        ring.encode_pack_and_copy(
            ctx.device(),
            ctx.queue(),
            &mut encoder,
            &src,
            FrameSeq(3),
            2
        )
        .is_none(),
        "depth 2 must skip the third in-flight frame"
    );
    assert_eq!(ring.skipped_readbacks(), 1);

    // Submit the two copies, then pump: latest-frame-wins must deliver seq 2.
    // seq 1 may publish and be consumed first; keep pumping until seq 2 lands.
    ctx.queue().submit([encoder.finish()]);
    let device = ctx.device().clone();
    let mut latest_seq = 0u64;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        ring.poll_and_publish(&device);
        if let Some((seq, _)) = reader.try_consume(|frame| {
            assert_eq!(frame.layout, layout);
            (frame.seq.raw(), frame.pts_ns)
        }) {
            latest_seq = seq;
            if seq == 2 {
                break;
            }
        }
        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(latest_seq, 2, "latest-frame-wins delivers seq 2");
    ring.poll_and_publish(&device);

    // Releasing the slots reopens the depth gate: the third claim succeeds.
    let mut encoder2 = ctx
        .device()
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("test-stretch-encoder-2"),
        });
    assert!(
        ring.encode_pack_and_copy(
            ctx.device(),
            ctx.queue(),
            &mut encoder2,
            &src,
            FrameSeq(3),
            2
        )
        .is_some(),
        "released slots must reopen the depth gate"
    );
    ctx.queue().submit([encoder2.finish()]);

    // Engine-level: a depth-2 `RingConfig` flows 10 frames end to end.
    let expected = expected_bars(layout, color);
    let (mut engine, mut capture) = build_output_engine();
    let mut writer = engine.ingest_mut().writer();
    let stretch = RingConfig {
        max_in_flight_slots: 2,
        ..RingConfig::new(layout, color)
    };
    let engine_reader = engine.attach_output(&stretch).expect("attach depth-2 ring");
    let config = passthrough_config();
    for seq in 1..=10u64 {
        feed_with(&mut engine, &mut writer, &mut capture);
        {
            engine.render_frame(&config, &[]).expect("stretch frame");
        }
        pump_consume(&mut engine, &engine_reader, layout, &expected, seq);
    }
}
