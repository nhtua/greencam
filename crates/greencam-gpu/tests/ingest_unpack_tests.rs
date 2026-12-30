//! Integration tests for 3-slot `IngestStagingRing` and `IngestPipeline` (§5.4).

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use greencam_core::budget::INGEST_RING_SLOTS;
use greencam_core::frame::{
    FrameFormat, FrameLayout, FrameSeq, YuvColorSpace, YuvMatrix, YuvRange,
};
use greencam_core::mock::MockCapture;
use greencam_core::seam::{Capture, CaptureReq, CapturedMeta, HostError, PermissionState};
use greencam_gpu::{
    align_copy_bytes, GpuContext, IngestPipeline, IngestStagingRing, UnpackInputFormat,
};

struct FramePacket {
    _count: countme::Count<Self>,
    meta: Option<CapturedMeta>,
}

impl FramePacket {
    fn new() -> Self {
        Self {
            _count: countme::Count::default(),
            meta: None,
        }
    }
}

fn cpu_yuv_to_rgba(y8: u8, u8_val: u8, v8: u8, color: YuvColorSpace) -> [u8; 4] {
    let (y, cb, cr) = match color.range {
        YuvRange::Limited => (
            ((f64::from(y8) - 16.0) / 219.0).clamp(0.0, 1.0),
            (f64::from(u8_val) - 128.0) / 224.0,
            (f64::from(v8) - 128.0) / 224.0,
        ),
        YuvRange::Full => (
            f64::from(y8) / 255.0,
            (f64::from(u8_val) - 128.0) / 255.0,
            (f64::from(v8) - 128.0) / 255.0,
        ),
    };

    let (r, g, b) = match color.matrix {
        YuvMatrix::Bt709 => (
            y + 1.5748 * cr,
            y - 0.187324 * cb - 0.468124 * cr,
            y + 1.8556 * cb,
        ),
        YuvMatrix::Bt601 => (
            y + 1.402 * cr,
            y - 0.344136 * cb - 0.714136 * cr,
            y + 1.772 * cb,
        ),
    };

    let to_u8 = |v: f64| -> u8 { (v.clamp(0.0, 1.0) * 255.0).round() as u8 };
    [to_u8(r), to_u8(g), to_u8(b), 255]
}

fn assert_pixels_within_1_lsb(actual: &[[u8; 4]], expected: &[[u8; 4]]) {
    assert_eq!(actual.len(), expected.len());
    for (idx, (a, e)) in actual.iter().zip(expected.iter()).enumerate() {
        for ch in 0..4 {
            let diff = a[ch].abs_diff(e[ch]);
            assert!(
                diff <= 1,
                "pixel {idx} channel {ch} differed by {diff}: actual={a:?}, expected={e:?}"
            );
        }
    }
}

#[test]
fn steady_state_300_frames_zero_alloc_and_zero_capacity_changes() {
    countme::enable(true);

    let ctx = GpuContext::new_headless().expect("headless wgpu context");
    let mut capture = MockCapture::fixed();
    let layout = capture
        .open(CaptureReq {
            device_id: None,
            width: 320,
            height: 240,
            fps: 60,
            preferred_formats: vec![FrameFormat::Rgba8Unorm],
            prefer_mjpg: false,
        })
        .expect("MockCapture::open");

    let mut pipeline = IngestPipeline::new(&ctx, layout.width, layout.height, layout.byte_len())
        .expect("IngestPipeline::new");
    let mut writer = pipeline.writer();

    let init_scratch_cap = writer.scratch_capacity();
    let init_scratch_ptr = writer.scratch_as_ptr();
    let init_gpu_buf_size = pipeline.gpu_ingest_buffer_size();
    let init_staging_sizes = pipeline.staging_buffer_sizes();
    assert_eq!(
        init_gpu_buf_size,
        align_copy_bytes(layout.byte_len()) as u64
    );
    assert_eq!(init_staging_sizes, [init_gpu_buf_size; INGEST_RING_SLOTS]);

    // Pre-allocate wrapper outside the steady-state loop.
    let mut packet = FramePacket::new();

    // Frame 1 warmup before capturing countme baseline.
    let warmup_cap = writer
        .fill_from_capture(&mut capture)
        .expect("warmup fill")
        .expect("warmup frame");
    let warmup_gpu = pipeline
        .ingest_latest(&ctx)
        .expect("warmup ingest")
        .expect("warmup ingested frame");
    assert_eq!(warmup_gpu.seq, warmup_cap.seq);
    assert_eq!(warmup_gpu.seq, FrameSeq(1));
    packet.meta = Some(warmup_gpu);

    let baseline = countme::get::<FramePacket>();
    assert!(
        baseline.total > 0,
        "countme must be active (`features = [\"enable\"]`)"
    );

    // 300 steady-state frames (30 on CPU software adapters; still wraps the
    // 3-slot ingest ring 10x).
    let steady_frames: u64 = if ctx.adapter_info().device_type != wgpu::DeviceType::Cpu
        || std::env::var_os("GREENCAM_TEST_FULL").is_some()
    {
        300
    } else {
        30
    };
    let last_seq = 1 + steady_frames;
    for frame_idx in 2..=last_seq {
        let cap_meta = loop {
            if let Some(meta) = writer.fill_from_capture(&mut capture).expect("steady fill") {
                break meta;
            }
            let _ = pipeline
                .ring_mut()
                .render_prepare_slots(ctx.device())
                .expect("prepare slots");
        };
        let gpu_meta = pipeline
            .ingest_latest(&ctx)
            .expect("steady ingest")
            .expect("steady ingested frame");
        assert_eq!(gpu_meta.seq, cap_meta.seq);
        assert_eq!(gpu_meta.seq, FrameSeq(frame_idx));
        packet.meta = Some(gpu_meta);
    }

    let after = countme::get::<FramePacket>();
    assert_eq!(
        after.total - baseline.total,
        0,
        "steady-state loop must allocate zero FramePackets"
    );
    assert_eq!(after.live, baseline.live);
    assert_eq!(packet.meta.map(|m| m.seq), Some(FrameSeq(last_seq)));

    assert_eq!(writer.scratch_capacity(), init_scratch_cap);
    assert_eq!(writer.scratch_as_ptr(), init_scratch_ptr);
    assert_eq!(pipeline.gpu_ingest_buffer_size(), init_gpu_buf_size);
    assert_eq!(pipeline.staging_buffer_sizes(), init_staging_sizes);
    assert_eq!(pipeline.dimensions(), (layout.width, layout.height));

    // Verify camera_base matches MockCapture::fixed() pixel data.
    let mut expected_bytes = vec![0u8; layout.byte_len()];
    let _ = capture
        .poll(&mut expected_bytes)
        .expect("reference poll")
        .expect("reference frame");
    let expected_pixels: Vec<[u8; 4]> = expected_bytes.as_chunks::<4>().0.to_vec();
    let actual_pixels = pipeline
        .readback_camera_base_rgba8(&ctx)
        .expect("readback camera_base");
    assert_eq!(actual_pixels, expected_pixels);
}

#[test]
fn multithread_capture_render_latest_frame_wins_stress() {
    let ctx = GpuContext::new_headless().expect("headless wgpu context");
    let mut capture = MockCapture::fixed();
    let layout = capture
        .open(CaptureReq {
            device_id: None,
            width: 160,
            height: 120,
            fps: 60,
            preferred_formats: vec![FrameFormat::Rgba8Unorm],
            prefer_mjpg: false,
        })
        .expect("MockCapture::open");

    let mut pipeline = IngestPipeline::new(&ctx, layout.width, layout.height, layout.byte_len())
        .expect("IngestPipeline::new");

    // 1. Deterministic burst: push 5 frames before Render consumes -> latest-frame-wins yields #5.
    {
        let mut burst_writer = pipeline.writer();
        for seq in 1..=5u64 {
            let meta = burst_writer
                .fill_from_capture(&mut capture)
                .expect("burst fill")
                .expect("burst frame");
            assert_eq!(meta.seq, FrameSeq(seq));
        }
        let consumed = pipeline
            .ingest_latest(&ctx)
            .expect("burst ingest")
            .expect("latest frame");
        assert_eq!(consumed.seq, FrameSeq(5));
        assert!(
            pipeline
                .ingest_latest(&ctx)
                .expect("empty ingest")
                .is_none(),
            "stale overwritten frames must not remain pending"
        );
    }

    // 2. Multi-thread Capture-producer / Render-consumer stress across 3 slots.
    let mut writer = pipeline.writer();
    let capture_done = Arc::new(AtomicBool::new(false));
    let capture_done_tx = Arc::clone(&capture_done);
    let last_published = Arc::new(AtomicU64::new(0));
    let last_published_tx = Arc::clone(&last_published);

    const BURST_FRAMES: u64 = 400;
    let producer = thread::spawn(move || {
        let mut produced = 0u64;
        let deadline = Instant::now() + Duration::from_secs(20);
        while produced < BURST_FRAMES {
            assert!(
                Instant::now() < deadline,
                "capture producer timed out at produced={produced}"
            );
            if let Some(meta) = writer
                .fill_from_capture(&mut capture)
                .expect("producer fill")
            {
                produced += 1;
                last_published_tx.store(meta.seq.raw(), Ordering::Release);
            } else {
                thread::yield_now();
            }
        }
        capture_done_tx.store(true, Ordering::Release);
    });

    let mut consumed_count = 0u64;
    let mut last_seq = FrameSeq(0);
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        assert!(
            Instant::now() < deadline,
            "render consumer timed out at last_seq={last_seq:?}, consumed={consumed_count}"
        );
        if let Some(meta) = pipeline.ingest_latest(&ctx).expect("consumer ingest") {
            assert!(
                meta.seq > last_seq,
                "frame sequence must increase monotonically: prev={last_seq:?}, curr={:?}",
                meta.seq
            );
            last_seq = meta.seq;
            consumed_count += 1;
        } else if capture_done.load(Ordering::Acquire)
            && last_seq.raw() >= last_published.load(Ordering::Acquire)
        {
            break;
        } else {
            thread::yield_now();
        }
    }

    producer.join().expect("producer thread join");
    assert_eq!(last_seq, FrameSeq(5 + BURST_FRAMES));
    assert!(consumed_count > 0);
}

#[test]
fn ingest_pipeline_pixel_verification_yuv_formats_and_odd_alignment() {
    let ctx = GpuContext::new_headless().expect("headless wgpu context");
    // Max frame size among the test cases: Nv12 5x5 stride 7 = 56 bytes (aligned to 56).
    let mut pipeline = IngestPipeline::new(&ctx, 5, 5, 60).expect("IngestPipeline::new");
    let mut writer = pipeline.writer();

    // Case 1: YUYV odd width=5, height=3, non-4-byte-aligned stride=13 (39 bytes -> 40 aligned).
    {
        let width = 5u32;
        let height = 3u32;
        let stride = 13u32;
        let layout = FrameLayout {
            width,
            height,
            stride_bytes: stride,
            format: FrameFormat::Yuyv,
        };
        let color = YuvColorSpace {
            range: YuvRange::Limited,
            matrix: YuvMatrix::Bt709,
        };
        let byte_len = layout.byte_len();
        assert_eq!(byte_len, 39);
        assert_eq!(align_copy_bytes(byte_len), 40);

        // Before resizing from 5x5 to 5x3, ingest_latest must reject with DimensionMismatch
        // without allocating on the hot path.
        writer
            .try_fill_writable(|dst| {
                dst[..byte_len].fill(0);
                Ok(Some((
                    CapturedMeta {
                        seq: FrameSeq(0),
                        pts_ns: 0,
                        layout,
                        color,
                    },
                    UnpackInputFormat::Yuyv,
                    byte_len,
                )))
            })
            .expect("mismatch fill")
            .expect("mismatch published");
        let mismatch = pipeline.ingest_latest(&ctx);
        assert!(
            matches!(
                mismatch,
                Err(greencam_gpu::IngestError::DimensionMismatch {
                    expected: (5, 5),
                    got: (5, 3),
                })
            ),
            "expected DimensionMismatch, got {mismatch:?}"
        );
        assert_eq!(pipeline.dimensions(), (5, 5));

        pipeline.resize(&ctx, width, height);
        assert_eq!(pipeline.dimensions(), (width, height));

        let mut expected = Vec::with_capacity((width * height) as usize);
        writer
            .try_fill_writable(|dst| {
                dst[..byte_len].fill(0xAA);
                for y in 0..height {
                    let row = (y * stride) as usize;
                    for pair in 0..width.div_ceil(2) {
                        let y0 = 20 + ((y * 23 + pair * 31) % 210) as u8;
                        let u = 80 + ((y * 17 + pair * 29) % 100) as u8;
                        let y1 = 30 + ((y * 19 + pair * 37) % 200) as u8;
                        let v = 90 + ((y * 13 + pair * 41) % 100) as u8;
                        let base = row + (pair as usize) * 4;
                        dst[base] = y0;
                        dst[base + 1] = u;
                        dst[base + 2] = y1;
                        dst[base + 3] = v;
                        expected.push(cpu_yuv_to_rgba(y0, u, v, color));
                        if pair * 2 + 1 < width {
                            expected.push(cpu_yuv_to_rgba(y1, u, v, color));
                        }
                    }
                }
                Ok(Some((
                    CapturedMeta {
                        seq: FrameSeq(1),
                        pts_ns: 1,
                        layout,
                        color,
                    },
                    UnpackInputFormat::Yuyv,
                    byte_len,
                )))
            })
            .expect("yuyv fill")
            .expect("yuyv published");

        let meta = pipeline
            .ingest_latest(&ctx)
            .expect("yuyv ingest")
            .expect("yuyv frame");
        assert_eq!(meta.seq, FrameSeq(1));
        assert_eq!(pipeline.dimensions(), (width, height));
        let actual = pipeline
            .readback_camera_base_rgba8(&ctx)
            .expect("readback camera_base");
        assert_pixels_within_1_lsb(&actual, &expected);
    }

    // Case 2: NV12 odd width=5, height=3, non-4-byte-aligned stride=7 (35 bytes -> 36 aligned).
    {
        let width = 5u32;
        let height = 3u32;
        let stride = 7u32;
        let layout = FrameLayout {
            width,
            height,
            stride_bytes: stride,
            format: FrameFormat::Nv12,
        };
        let color = YuvColorSpace {
            range: YuvRange::Limited,
            matrix: YuvMatrix::Bt601,
        };
        let byte_len = layout.byte_len();
        assert_eq!(byte_len, 35);
        assert_eq!(align_copy_bytes(byte_len), 36);

        let mut src = vec![0x55u8; byte_len];
        for y in 0..height {
            for x in 0..width {
                src[(y * stride + x) as usize] = 16 + ((y * 37 + x * 29) % 219) as u8;
            }
        }
        let u_offset = stride * height;
        for cy in 0..height.div_ceil(2) {
            for cx in 0..width.div_ceil(2) {
                let idx = (u_offset + cy * stride + cx * 2) as usize;
                src[idx] = 64 + ((cy * 41 + cx * 31) % 140) as u8;
                src[idx + 1] = 72 + ((cy * 23 + cx * 47) % 140) as u8;
            }
        }

        let mut expected = Vec::with_capacity((width * height) as usize);
        for y in 0..height {
            for x in 0..width {
                let y8 = src[(y * stride + x) as usize];
                let uv_idx = (u_offset + (y / 2) * stride + (x / 2) * 2) as usize;
                expected.push(cpu_yuv_to_rgba(y8, src[uv_idx], src[uv_idx + 1], color));
            }
        }

        writer
            .try_fill_writable(|dst| {
                dst[..byte_len].copy_from_slice(&src);
                Ok(Some((
                    CapturedMeta {
                        seq: FrameSeq(2),
                        pts_ns: 2,
                        layout,
                        color,
                    },
                    UnpackInputFormat::Nv12,
                    byte_len,
                )))
            })
            .expect("nv12 fill")
            .expect("nv12 published");

        let meta = pipeline
            .ingest_latest(&ctx)
            .expect("nv12 ingest")
            .expect("nv12 frame");
        assert_eq!(meta.seq, FrameSeq(2));
        let actual = pipeline
            .readback_camera_base_rgba8(&ctx)
            .expect("readback camera_base");
        assert_pixels_within_1_lsb(&actual, &expected);
    }

    // Case 3: PlanarYuv420 odd width=5, height=5 (43 bytes -> 44 aligned), Full + Bt709.
    {
        let width = 5u32;
        let height = 5u32;
        let layout = FrameLayout {
            width,
            height,
            stride_bytes: width,
            format: FrameFormat::Yuyv,
        };
        let color = YuvColorSpace {
            range: YuvRange::Full,
            matrix: YuvMatrix::Bt709,
        };
        let cw = width.div_ceil(2);
        let ch = height.div_ceil(2);
        let u_offset = (width * height) as usize;
        let v_offset = u_offset + (cw * ch) as usize;
        let byte_len = v_offset + (cw * ch) as usize;
        assert_eq!(byte_len, 43);
        assert_eq!(align_copy_bytes(byte_len), 44);

        let mut src = vec![0u8; byte_len];
        for y in 0..height {
            for x in 0..width {
                src[(y * width + x) as usize] = ((y * 43 + x * 31) % 256) as u8;
            }
        }
        for cy in 0..ch {
            for cx in 0..cw {
                let c_idx = (cy * cw + cx) as usize;
                src[u_offset + c_idx] = 60 + ((cy * 29 + cx * 19) % 130) as u8;
                src[v_offset + c_idx] = 70 + ((cy * 37 + cx * 23) % 130) as u8;
            }
        }

        let mut expected = Vec::with_capacity((width * height) as usize);
        for y in 0..height {
            for x in 0..width {
                let y8 = src[(y * width + x) as usize];
                let c_idx = ((y / 2) * cw + (x / 2)) as usize;
                expected.push(cpu_yuv_to_rgba(
                    y8,
                    src[u_offset + c_idx],
                    src[v_offset + c_idx],
                    color,
                ));
            }
        }

        writer
            .try_fill_writable(|dst| {
                dst[..byte_len].copy_from_slice(&src);
                Ok(Some((
                    CapturedMeta {
                        seq: FrameSeq(3),
                        pts_ns: 3,
                        layout,
                        color,
                    },
                    UnpackInputFormat::PlanarYuv420,
                    byte_len,
                )))
            })
            .expect("p420 fill")
            .expect("p420 published");

        pipeline.resize(&ctx, width, height);
        let meta = pipeline
            .ingest_latest(&ctx)
            .expect("p420 ingest")
            .expect("p420 frame");
        assert_eq!(meta.seq, FrameSeq(3));
        assert_eq!(pipeline.dimensions(), (width, height));
        let actual = pipeline
            .readback_camera_base_rgba8(&ctx)
            .expect("readback camera_base");
        assert_pixels_within_1_lsb(&actual, &expected);
    }

    // Case 4: PlanarYuv422 odd width=5, height=5 (55 bytes -> 56 aligned), Limited + Bt601.
    {
        let width = 5u32;
        let height = 5u32;
        let layout = FrameLayout {
            width,
            height,
            stride_bytes: width,
            format: FrameFormat::Yuyv,
        };
        let color = YuvColorSpace {
            range: YuvRange::Limited,
            matrix: YuvMatrix::Bt601,
        };
        let cw = width.div_ceil(2);
        let u_offset = (width * height) as usize;
        let v_offset = u_offset + (cw * height) as usize;
        let byte_len = v_offset + (cw * height) as usize;
        assert_eq!(byte_len, 55);
        assert_eq!(align_copy_bytes(byte_len), 56);

        let mut src = vec![0u8; byte_len];
        for y in 0..height {
            for x in 0..width {
                src[(y * width + x) as usize] = 16 + ((y * 33 + x * 41) % 219) as u8;
            }
        }
        for cy in 0..height {
            for cx in 0..cw {
                let c_idx = (cy * cw + cx) as usize;
                src[u_offset + c_idx] = 50 + ((cy * 17 + cx * 43) % 150) as u8;
                src[v_offset + c_idx] = 80 + ((cy * 29 + cx * 31) % 150) as u8;
            }
        }

        let mut expected = Vec::with_capacity((width * height) as usize);
        for y in 0..height {
            for x in 0..width {
                let y8 = src[(y * width + x) as usize];
                let c_idx = (y * cw + (x / 2)) as usize;
                expected.push(cpu_yuv_to_rgba(
                    y8,
                    src[u_offset + c_idx],
                    src[v_offset + c_idx],
                    color,
                ));
            }
        }

        writer
            .try_fill_writable(|dst| {
                dst[..byte_len].copy_from_slice(&src);
                Ok(Some((
                    CapturedMeta {
                        seq: FrameSeq(4),
                        pts_ns: 4,
                        layout,
                        color,
                    },
                    UnpackInputFormat::PlanarYuv422,
                    byte_len,
                )))
            })
            .expect("p422 fill")
            .expect("p422 published");

        let meta = pipeline
            .ingest_latest(&ctx)
            .expect("p422 ingest")
            .expect("p422 frame");
        assert_eq!(meta.seq, FrameSeq(4));
        let actual = pipeline
            .readback_camera_base_rgba8(&ctx)
            .expect("readback camera_base");
        assert_pixels_within_1_lsb(&actual, &expected);
    }
}

#[test]
fn render_prepare_slots_unprimed_and_idempotent() {
    let ctx = GpuContext::new_headless().expect("headless wgpu context");
    let mut ring = IngestStagingRing::new_unprimed(ctx.device(), 13);
    assert_eq!(ring.slot_buffer_size(), 16);
    assert_eq!(ring.slot_buffer_sizes(), [16; INGEST_RING_SLOTS]);

    let mut writer = ring.writer();
    assert_eq!(writer.scratch_len(), 16);

    // No slot is Writable before priming.
    let res = writer
        .try_fill_writable(|_| panic!("callback must not run without a writable slot"))
        .expect("try_fill_writable");
    assert!(res.is_none());

    // Repeated calls to render_prepare_slots must not double-issue map_async.
    let _ = ring.render_prepare_slots(ctx.device()).expect("prepare 1");
    let _ = ring.render_prepare_slots(ctx.device()).expect("prepare 2");
    ring.prime_all(ctx.device()).expect("prime_all");

    let layout = FrameLayout {
        width: 2,
        height: 2,
        stride_bytes: 8,
        format: FrameFormat::Rgba8Unorm,
    };
    let filled = writer
        .try_fill_writable(|dst| {
            dst[..16].fill(0x7F);
            Ok(Some((
                CapturedMeta {
                    seq: FrameSeq(1),
                    pts_ns: 0,
                    layout,
                    color: YuvColorSpace::default(),
                },
                UnpackInputFormat::Rgba8Unorm,
                16,
            )))
        })
        .expect("fill after prime");
    assert!(filled.is_some());
}

/// A capture that delivers planar I420 bytes and reports the planar layout —
/// the shape the real MJPG decoder produces (`tjDecompressToYUV2` → separate
/// Y/U/V planes). Reproduces the M4 glitch: `fill_from_capture` must derive the
/// unpack format from the planar layout, not mislabel it as YUYV.
struct PlanarI420Capture {
    layout: FrameLayout,
    src: Vec<u8>,
    seq: FrameSeq,
    color: YuvColorSpace,
}

impl Capture for PlanarI420Capture {
    fn open(&mut self, _req: CaptureReq) -> Result<FrameLayout, HostError> {
        Ok(self.layout)
    }

    fn poll(&mut self, dst: &mut [u8]) -> Result<Option<CapturedMeta>, HostError> {
        let n = self.src.len();
        if dst.len() < n {
            return Err(HostError::DeviceLost);
        }
        dst[..n].copy_from_slice(&self.src[..n]);
        self.seq = self.seq.next();
        Ok(Some(CapturedMeta {
            seq: self.seq,
            pts_ns: self.seq.raw() * 1_000,
            layout: self.layout,
            color: self.color,
        }))
    }

    fn permission(&self) -> PermissionState {
        PermissionState::NotRequired
    }
}

#[test]
fn fill_from_capture_planar_i420_preserves_chroma() {
    let ctx = GpuContext::new_headless().expect("headless wgpu context");
    let width = 8u32;
    let height = 8u32;
    let color = YuvColorSpace {
        range: YuvRange::Limited,
        matrix: YuvMatrix::Bt709,
    };
    let layout = FrameLayout {
        width,
        height,
        stride_bytes: width,
        format: FrameFormat::PlanarYuv420,
    };
    let byte_len = layout.byte_len();
    // 8*8 luma + two 4*4 chroma planes = 96.
    assert_eq!(byte_len, 96);

    let cw = (width / 2) as usize;
    let ch = (height / 2) as usize;
    let u_offset = (width * height) as usize;
    let v_offset = u_offset + cw * ch;

    let mut src = vec![0u8; byte_len];
    for y in 0..height {
        for x in 0..width {
            src[(y * width + x) as usize] = ((y * 43 + x * 31) % 256) as u8;
        }
    }
    for cy in 0..ch {
        for cx in 0..cw {
            let c_idx = cy * cw + cx;
            src[u_offset + c_idx] = 60 + ((cy * 29 + cx * 19) % 130) as u8;
            src[v_offset + c_idx] = 70 + ((cy * 37 + cx * 23) % 130) as u8;
        }
    }

    let mut expected = Vec::with_capacity((width * height) as usize);
    for y in 0..height {
        for x in 0..width {
            let y8 = src[(y * width + x) as usize];
            let c_idx = (y / 2) as usize * cw + (x / 2) as usize;
            expected.push(cpu_yuv_to_rgba(
                y8,
                src[u_offset + c_idx],
                src[v_offset + c_idx],
                color,
            ));
        }
    }

    let mut capture = PlanarI420Capture {
        layout,
        src,
        seq: FrameSeq(0),
        color,
    };
    let mut pipeline = IngestPipeline::new(&ctx, width, height, byte_len).expect("ingest pipeline");
    let mut writer = pipeline.writer();

    let meta = writer
        .fill_from_capture(&mut capture)
        .expect("fill_from_capture")
        .expect("planar frame published");
    assert_eq!(meta.seq, FrameSeq(1));

    let gpu_meta = pipeline
        .ingest_latest(&ctx)
        .expect("ingest_latest")
        .expect("ingested frame");
    assert_eq!(gpu_meta.seq, FrameSeq(1));
    let actual = pipeline
        .readback_camera_base_rgba8(&ctx)
        .expect("readback camera_base");
    assert_pixels_within_1_lsb(&actual, &expected);
}
