//! Cross-crate capture-to-GPU-unpack integration tests and M1 1080p60 hardware exit test.

#![deny(unsafe_code)]

use std::time::Instant;

use greencam_core::{Capture, CaptureReq, FrameFormat, StageHistogram, StageId, StageTimingRing};
use greencam_gpu::{GpuContext, IngestPipeline};
use greencam_io::mock::MockCapture;

const MOCK_COLOR_BARS: [[u8; 4]; 8] = [
    [255, 255, 255, 255],
    [255, 255, 0, 255],
    [0, 255, 255, 255],
    [0, 255, 0, 255],
    [255, 0, 255, 255],
    [255, 0, 0, 255],
    [0, 0, 255, 255],
    [16, 16, 16, 255],
];

fn elapsed_ns(start: Instant) -> u32 {
    u32::try_from(start.elapsed().as_nanos()).unwrap_or(u32::MAX)
}

#[test]
fn mock_capture_to_gpu_unpack_end_to_end() {
    const WIDTH: u32 = 32;
    const HEIGHT: u32 = 16;
    const FRAMES: usize = 8;

    let mut capture = MockCapture::fixed();
    let layout = capture
        .open(CaptureReq {
            device_id: None,
            width: WIDTH,
            height: HEIGHT,
            fps: 60,
            preferred_formats: vec![FrameFormat::Rgba8Unorm],
            prefer_mjpg: false,
        })
        .expect("MockCapture::open should succeed");

    let ctx = GpuContext::new_headless().expect("headless wgpu context should initialize");
    let mut pipeline = IngestPipeline::new(&ctx, layout.width, layout.height, layout.byte_len())
        .expect("IngestPipeline::new should succeed");
    let mut writer = pipeline.writer();

    let scratch_ptr = writer.scratch_as_ptr();
    let scratch_cap = writer.scratch_capacity();

    let capture_ring = StageTimingRing::new();
    let unpack_ring = StageTimingRing::new();

    for frame_idx in 0..FRAMES {
        let cap_meta = loop {
            let cap_start = Instant::now();
            if let Some(meta) = writer
                .fill_from_capture(&mut capture)
                .expect("fill_from_capture should not error")
            {
                capture_ring.push(elapsed_ns(cap_start));
                break meta;
            }
            let _ = pipeline
                .ring_mut()
                .render_prepare_slots(ctx.device())
                .expect("render_prepare_slots should not fail");
        };

        let unpack_start = Instant::now();
        let gpu_meta = pipeline
            .ingest_latest(&ctx)
            .expect("ingest_latest should succeed")
            .expect("staged frame should be consumed");
        unpack_ring.push(elapsed_ns(unpack_start));

        assert_eq!(gpu_meta, cap_meta);
        assert_eq!(gpu_meta.seq.raw(), (frame_idx + 1) as u64);
        assert_eq!(writer.scratch_as_ptr(), scratch_ptr);
        assert_eq!(writer.scratch_capacity(), scratch_cap);
    }

    let mut histograms = [const { StageHistogram::new() }; StageId::COUNT];
    assert_eq!(
        capture_ring.drain_into(&mut histograms[StageId::Capture.index()]),
        FRAMES
    );
    assert_eq!(
        unpack_ring.drain_into(&mut histograms[StageId::Unpack.index()]),
        FRAMES
    );

    let cap_summary = histograms[StageId::Capture.index()]
        .summary()
        .expect("capture histogram summary");
    let unpack_summary = histograms[StageId::Unpack.index()]
        .summary()
        .expect("unpack histogram summary");
    assert_eq!(cap_summary.count, FRAMES as u64);
    assert_eq!(unpack_summary.count, FRAMES as u64);
    assert!(cap_summary.p95_ns >= cap_summary.median_ns);
    assert!(unpack_summary.p95_ns >= unpack_summary.median_ns);

    let pixels = pipeline
        .readback_camera_base_rgba8(&ctx)
        .expect("camera_base readback should succeed");
    assert_eq!(pixels.len(), (WIDTH * HEIGHT) as usize);

    for y in 0..HEIGHT as usize {
        for x in 0..WIDTH as usize {
            let bar = ((x * MOCK_COLOR_BARS.len()) / WIDTH as usize).min(MOCK_COLOR_BARS.len() - 1);
            let actual = pixels[y * WIDTH as usize + x];
            assert_eq!(
                actual, MOCK_COLOR_BARS[bar],
                "pixel ({x}, {y}) mismatch against MockCapture color bar {bar}"
            );
        }
    }
}

#[cfg(all(target_os = "linux", feature = "backend-linux"))]
mod linux_tests {
    use std::time::Instant;

    use greencam_core::{
        Capture, CaptureReq, CapturedMeta, FrameFormat, FrameLayout, FrameSeq, StageHistogram,
        StageId, StageTimingRing, YuvColorSpace,
    };
    use greencam_gpu::{GpuContext, IngestPipeline, UnpackInputFormat};
    use greencam_io::linux::enumerate_devices;
    use greencam_io::{
        CancelHandle, IngestEncoding, MjpgDecoder, RawCaptureFormat, V4l2Capture, WaitOutcome,
    };
    use turbojpeg::{Compressor, Image, PixelFormat, Subsamp};

    use super::elapsed_ns;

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

    fn ingest_encoding_format_and_bytes(
        encoding: IngestEncoding,
        layout: FrameLayout,
    ) -> (UnpackInputFormat, usize) {
        let w = layout.width as usize;
        let h = layout.height as usize;
        match encoding {
            IngestEncoding::Rgba8 => (UnpackInputFormat::Rgba8Unorm, layout.byte_len()),
            IngestEncoding::Yuyv => (UnpackInputFormat::Yuyv, layout.byte_len()),
            IngestEncoding::Nv12 => (UnpackInputFormat::Nv12, layout.byte_len()),
            IngestEncoding::PlanarYuv420 => {
                let uv_w = w.div_ceil(2);
                let uv_h = h.div_ceil(2);
                (UnpackInputFormat::PlanarYuv420, w * h + 2 * uv_w * uv_h)
            }
            IngestEncoding::PlanarYuv422 => {
                let uv_w = w.div_ceil(2);
                (UnpackInputFormat::PlanarYuv422, w * h + 2 * uv_w * h)
            }
            IngestEncoding::PlanarYuv444 => (UnpackInputFormat::PlanarYuv444, w * h * 3),
        }
    }

    fn encode_quadrants_jpeg(width: u32, height: u32, subsamp: Subsamp) -> (Vec<u8>, Vec<[u8; 3]>) {
        let w = width as usize;
        let h = height as usize;
        let mut expected_rgb = Vec::with_capacity(w * h);
        let mut raw_rgb = Vec::with_capacity(w * h * 3);

        for y in 0..h {
            for x in 0..w {
                let rgb = match (x < w / 2, y < h / 2) {
                    (true, true) => [220, 40, 40],
                    (false, true) => [40, 220, 40],
                    (true, false) => [40, 40, 220],
                    (false, false) => [230, 230, 230],
                };
                expected_rgb.push(rgb);
                raw_rgb.extend_from_slice(&rgb);
            }
        }

        let image = Image {
            pixels: raw_rgb.as_slice(),
            width: w,
            pitch: w * 3,
            height: h,
            format: PixelFormat::RGB,
        };
        let mut compressor = Compressor::new().expect("turbojpeg compressor should initialize");
        compressor
            .set_subsamp(subsamp)
            .expect("subsamp should be valid");
        compressor.set_quality(95).expect("quality should be valid");
        let jpeg = compressor
            .compress_to_vec(image)
            .expect("synthetic JPEG encoding should succeed");

        (jpeg, expected_rgb)
    }

    fn decode_and_ingest_mjpg_frame(
        ctx: &GpuContext,
        pipeline: &mut IngestPipeline,
        writer: &mut greencam_gpu::CaptureIngestWriter,
        decoder: &mut MjpgDecoder,
        jpeg: &[u8],
        meta: CapturedMeta,
    ) -> CapturedMeta {
        let layout = meta.layout;
        loop {
            if writer
                .try_fill_writable(|scratch| {
                    let (subsamp, written) = decoder
                        .decode_to_yuv_planes(jpeg, layout.width, layout.height, scratch)
                        .expect("MJPG decode should succeed");
                    let (input_format, expected_len) =
                        ingest_encoding_format_and_bytes(subsamp.to_ingest_encoding(), layout);
                    assert_eq!(written, expected_len);
                    Ok(Some((meta, input_format, written)))
                })
                .expect("try_fill_writable should succeed")
                .is_some()
            {
                break;
            }
            let _ = pipeline
                .ring_mut()
                .render_prepare_slots(ctx.device())
                .expect("render_prepare_slots should not fail");
        }

        let gpu_meta = pipeline
            .ingest_latest(ctx)
            .expect("ingest_latest should succeed")
            .expect("staged MJPG frame should be consumed");
        assert_eq!(gpu_meta, meta);
        gpu_meta
    }

    #[test]
    fn mjpg_decode_to_gpu_unpack_end_to_end() {
        countme::enable(true);

        const WIDTH: u32 = 32;
        const HEIGHT: u32 = 16;
        const WARMUP_FRAMES: usize = 2;
        const STEADY_FRAMES: usize = 20;

        let (jpeg, expected_rgb) = encode_quadrants_jpeg(WIDTH, HEIGHT, Subsamp::Sub2x2);
        let mut decoder = MjpgDecoder::new().expect("MjpgDecoder::new should succeed");

        let ctx = GpuContext::new_headless().expect("headless wgpu context should initialize");
        let layout = FrameLayout {
            width: WIDTH,
            height: HEIGHT,
            stride_bytes: WIDTH * 2,
            format: FrameFormat::Yuyv,
        };
        let color = YuvColorSpace::for_mjpeg_jfif(HEIGHT);
        let max_staging_bytes = (WIDTH * HEIGHT * 3) as usize;

        let mut pipeline = IngestPipeline::new(&ctx, WIDTH, HEIGHT, max_staging_bytes)
            .expect("IngestPipeline::new should succeed");
        let mut writer = pipeline.writer();
        let mut packet = FramePacket::new();

        let make_meta = |seq_num: u64| CapturedMeta {
            seq: FrameSeq(seq_num),
            pts_ns: seq_num * 16_666_666,
            layout,
            color,
        };

        for i in 0..WARMUP_FRAMES {
            packet.meta = Some(decode_and_ingest_mjpg_frame(
                &ctx,
                &mut pipeline,
                &mut writer,
                &mut decoder,
                &jpeg,
                make_meta((i + 1) as u64),
            ));
        }

        let before = countme::get::<FramePacket>();
        assert!(
            before.total > 0,
            "countme must be active (`features = [\"enable\"]`)"
        );
        let scratch_ptr = writer.scratch_as_ptr();
        let scratch_cap = writer.scratch_capacity();

        for i in 0..STEADY_FRAMES {
            packet.meta = Some(decode_and_ingest_mjpg_frame(
                &ctx,
                &mut pipeline,
                &mut writer,
                &mut decoder,
                &jpeg,
                make_meta((WARMUP_FRAMES + i + 1) as u64),
            ));
            assert_eq!(writer.scratch_as_ptr(), scratch_ptr);
            assert_eq!(writer.scratch_capacity(), scratch_cap);
        }

        let after = countme::get::<FramePacket>();
        assert_eq!(before.live, after.live);
        assert_eq!(before.total, after.total);

        let pixels = pipeline
            .readback_camera_base_rgba8(&ctx)
            .expect("camera_base readback should succeed");
        assert_eq!(pixels.len(), (WIDTH * HEIGHT) as usize);

        let mid_x = (WIDTH / 2) as usize;
        let mid_y = (HEIGHT / 2) as usize;
        let mut checked_interior = 0usize;
        for y in 0..HEIGHT as usize {
            for x in 0..WIDTH as usize {
                // Skip 2px around quadrant boundaries where 4:2:0 chroma + 8x8 DCT smooth edges.
                if x.abs_diff(mid_x) < 2 || y.abs_diff(mid_y) < 2 {
                    continue;
                }
                let idx = y * WIDTH as usize + x;
                let actual = pixels[idx];
                let expected = expected_rgb[idx];
                assert_eq!(actual[3], 255, "alpha at ({x}, {y}) should be 255");
                for ch in 0..3 {
                    let diff = actual[ch].abs_diff(expected[ch]);
                    assert!(
                        diff <= 14,
                        "pixel ({x}, {y}) channel {ch} diff {diff} exceeded tolerance: actual={actual:?}, expected={expected:?}"
                    );
                }
                checked_interior += 1;
            }
        }
        assert!(checked_interior > 0);
    }

    // Setup: attach a 1080p60 USB/UVC webcam on /dev/videoN with user in the `video` group, then run:
    // cargo test -p greencam-io --all-features --test capture_v4l2_1080p60 -- --ignored --nocapture
    #[ignore]
    #[test]
    fn capture_v4l2_1080p60() {
        const TARGET_FRAMES: usize = 300;

        let devices = enumerate_devices();
        assert!(
            !devices.is_empty(),
            "no V4L2 video capture device found under /dev/video*"
        );
        let selected_bus_info = devices[0].bus_info.clone();

        let mut cap = V4l2Capture::new().with_device_hint(Some(selected_bus_info.clone()));
        let layout = cap
            .open(CaptureReq {
                device_id: Some(selected_bus_info),
                width: 1920,
                height: 1080,
                fps: 60,
                preferred_formats: vec![FrameFormat::Nv12, FrameFormat::Yuyv],
                prefer_mjpg: false,
            })
            .expect("V4l2Capture::open should negotiate 1080p stream");

        let diag = cap
            .diagnostics()
            .expect("CaptureDiagnostics should be populated after open")
            .clone();
        eprintln!(
            "CaptureDiagnostics: bus_info={} card={} raw_format={:?} layout={}x{}@{:?} negotiated_fps={} decode_mode={}",
            diag.device_id,
            diag.card_name,
            diag.raw_format,
            diag.negotiated_layout.width,
            diag.negotiated_layout.height,
            diag.negotiated_layout.format,
            diag.negotiated_fps,
            diag.decode_mode
        );

        let ctx = GpuContext::new_headless().expect("headless wgpu context should initialize");
        let mut pipeline =
            IngestPipeline::new(&ctx, layout.width, layout.height, cap.max_staging_bytes())
                .expect("IngestPipeline::new should succeed");
        let mut writer = pipeline.writer();
        let cancel = CancelHandle::new().expect("CancelHandle::new should succeed");

        let capture_ring = StageTimingRing::new();
        let unpack_ring = StageTimingRing::new();
        let combined_ring = StageTimingRing::new();

        let mut ingested_frames = 0usize;
        while ingested_frames < TARGET_FRAMES {
            match cap
                .wait_for_frame(&cancel, 5_000)
                .expect("wait_for_frame should not fail")
            {
                WaitOutcome::Ready => {}
                WaitOutcome::Timeout => panic!("timed out waiting for V4L2 frame"),
                WaitOutcome::Cancelled => panic!("unexpected cancellation during capture loop"),
            }

            let mut frame_cap_ns: Option<u32> = None;
            let filled = writer
                .try_fill_writable(|scratch| {
                    let cap_start = Instant::now();
                    let Some(meta) = cap.poll(scratch)? else {
                        return Ok(None);
                    };
                    let cap_ns = elapsed_ns(cap_start);
                    frame_cap_ns = Some(cap_ns);
                    capture_ring.push(cap_ns);

                    let encoding = cap
                        .active_ingest_encoding()
                        .expect("active ingest encoding should exist");
                    let (input_format, copy_bytes) =
                        ingest_encoding_format_and_bytes(encoding, meta.layout);
                    Ok(Some((meta, input_format, copy_bytes)))
                })
                .expect("capture poll / staging write should succeed");

            if filled.is_some() {
                let unpack_start = Instant::now();
                let ingested = pipeline
                    .ingest_latest(&ctx)
                    .expect("ingest_latest should succeed");
                let unpack_ns = elapsed_ns(unpack_start);
                unpack_ring.push(unpack_ns);
                if let Some(cap_ns) = frame_cap_ns {
                    combined_ring.push(cap_ns.saturating_add(unpack_ns));
                }
                if ingested.is_some() {
                    ingested_frames += 1;
                }
            } else {
                let _ = pipeline
                    .ring_mut()
                    .render_prepare_slots(ctx.device())
                    .expect("render_prepare_slots should not fail");
            }
        }

        let mut histograms = [const { StageHistogram::new() }; StageId::COUNT];
        capture_ring.drain_into(&mut histograms[StageId::Capture.index()]);
        unpack_ring.drain_into(&mut histograms[StageId::Unpack.index()]);
        let mut combined_hist = StageHistogram::new();
        combined_ring.drain_into(&mut combined_hist);

        let cap_summary = histograms[StageId::Capture.index()]
            .summary()
            .expect("capture histogram summary");
        let unpack_summary = histograms[StageId::Unpack.index()]
            .summary()
            .expect("unpack histogram summary");
        let combined_summary = combined_hist
            .summary()
            .expect("combined capture+ingest histogram summary");
        assert_eq!(cap_summary.count, TARGET_FRAMES as u64);
        assert_eq!(unpack_summary.count, TARGET_FRAMES as u64);
        assert_eq!(combined_summary.count, TARGET_FRAMES as u64);

        let gate_ms = match diag.raw_format {
            RawCaptureFormat::Mjpg => 5.0_f64,
            RawCaptureFormat::Yuyv
            | RawCaptureFormat::Nv12
            | RawCaptureFormat::Rgba8
            | RawCaptureFormat::Rgb32
            | RawCaptureFormat::Fmt420v
            | RawCaptureFormat::Fmt420y => 1.5_f64,
        };
        let cap_median_ms = f64::from(cap_summary.median_ns) / 1_000_000.0;
        let cap_p95_ms = f64::from(cap_summary.p95_ns) / 1_000_000.0;
        let unpack_median_ms = f64::from(unpack_summary.median_ns) / 1_000_000.0;
        let unpack_p95_ms = f64::from(unpack_summary.p95_ns) / 1_000_000.0;
        let combined_median_ms = f64::from(combined_summary.median_ns) / 1_000_000.0;
        let combined_p95_ms = f64::from(combined_summary.p95_ns) / 1_000_000.0;

        eprintln!(
            "StageId::Capture (n={}): median={} ns ({:.3} ms), p95={} ns ({:.3} ms)",
            cap_summary.count, cap_summary.median_ns, cap_median_ms, cap_summary.p95_ns, cap_p95_ms,
        );
        eprintln!(
            "StageId::Unpack  (n={}): median={} ns ({:.3} ms), p95={} ns ({:.3} ms)",
            unpack_summary.count,
            unpack_summary.median_ns,
            unpack_median_ms,
            unpack_summary.p95_ns,
            unpack_p95_ms,
        );
        eprintln!(
            "Capture + Ingest (n={}): median={} ns ({:.3} ms), p95={} ns ({:.3} ms) [§5 gate <= {:.1} ms: {}]",
            combined_summary.count,
            combined_summary.median_ns,
            combined_median_ms,
            combined_summary.p95_ns,
            combined_p95_ms,
            gate_ms,
            if combined_p95_ms <= gate_ms { "PASS" } else { "OVER" }
        );

        cancel.trigger();
        let outcome = cap
            .wait_for_frame(&cancel, 2_000)
            .expect("cancelled wait_for_frame should not error");
        assert_eq!(outcome, WaitOutcome::Cancelled);

        cap.close();
    }
}
