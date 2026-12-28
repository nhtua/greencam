//! M8 Task 9 hardware tests for the Media Foundation capture backend
//! (spec §5.1–§5.3, §11 row `capture_mf_1080p`).
//!
//! Setup: Windows 11 with a plugged USB webcam and camera privacy toggle enabled
//! (Settings › Privacy & security › Camera › Let desktop apps access your camera),
//! then run:
//! `cargo test -p greencam-io --features backend-windows --test capture_mf_1080p -- --ignored --nocapture --test-threads=1`
//! `GREENCAM_CAMERA_ID=<symbolic_link>` limits the run to one camera.

#![deny(unsafe_code)]

#[cfg(all(target_os = "windows", feature = "backend-windows"))]
mod windows_tests {
    use std::collections::HashSet;
    use std::time::{Duration, Instant};

    use greencam_core::{
        CaptureReq, CapturedMeta, FrameFormat, PermissionState, StageHistogram, StageTimingRing,
    };
    use greencam_io::host::OpenedCapture;
    use greencam_io::{
        enumerate_capture_devices, open_capture, probe_capture_permission, CaptureDeviceInfo,
        RawCaptureFormat,
    };

    const TARGET_FRAMES: usize = 300;
    const FRAME_WAIT: Duration = Duration::from_secs(5);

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

    fn req(device_id: &str) -> CaptureReq {
        CaptureReq {
            device_id: Some(device_id.to_owned()),
            width: 1920,
            height: 1080,
            fps: 30,
            preferred_formats: vec![FrameFormat::Nv12, FrameFormat::Yuyv],
            prefer_mjpg: false,
        }
    }

    fn cameras() -> Vec<CaptureDeviceInfo> {
        let only = std::env::var("GREENCAM_CAMERA_ID").ok();
        enumerate_capture_devices()
            .into_iter()
            .filter(|d| !d.is_mock)
            .filter(|d| only.as_deref().is_none_or(|id| id == d.device_id))
            .collect()
    }

    /// Polls (never blocks inside `poll`) until a frame arrives.
    fn next_frame(
        opened: &mut OpenedCapture,
        dst: &mut [u8],
        ring: Option<&StageTimingRing>,
    ) -> CapturedMeta {
        let deadline = Instant::now() + FRAME_WAIT;
        loop {
            let start = Instant::now();
            let polled = opened.capture.poll(dst).expect("poll should not fail");
            let elapsed = u32::try_from(start.elapsed().as_nanos()).unwrap_or(u32::MAX);
            if let Some(meta) = polled {
                if let Some(ring) = ring {
                    ring.push(elapsed);
                }
                return meta;
            }
            assert!(Instant::now() < deadline, "no frame within {FRAME_WAIT:?}");
            std::thread::sleep(Duration::from_micros(500));
        }
    }

    // Setup: Windows 11 with a plugged USB webcam and camera privacy toggle enabled.
    #[ignore]
    #[test]
    fn enumerate_lists_cameras_by_symbolic_link() {
        eprintln!("permission: {:?}", probe_capture_permission());
        let devices = cameras();
        for d in &devices {
            eprintln!("camera: id={} label={}", d.device_id, d.label);
        }
        assert!(!devices.is_empty(), "no Media Foundation camera found");
        let ids: HashSet<&str> = devices.iter().map(|d| d.device_id.as_str()).collect();
        assert_eq!(ids.len(), devices.len(), "symbolic links must be unique");
        assert!(
            devices.iter().all(|d| d.device_id.parse::<u32>().is_err()),
            "device ids must be symbolic links, never indices"
        );
    }

    // Setup: Windows 11 with a plugged USB webcam and camera privacy toggle enabled.
    #[ignore]
    #[test]
    fn capture_mf_1080p() {
        countme::enable(true);
        let devices = cameras();
        assert!(!devices.is_empty(), "no Media Foundation camera found");
        for device in devices {
            capture_one(&device);
        }
        assert_eq!(probe_capture_permission(), PermissionState::Granted);
    }

    fn capture_one(device: &CaptureDeviceInfo) {
        let mut opened = open_capture(req(&device.device_id)).expect("open_capture should succeed");
        let layout = opened.layout;
        assert!(matches!(
            layout.format,
            FrameFormat::Nv12 | FrameFormat::Yuyv | FrameFormat::Bgra8Unorm
        ));
        assert!(matches!(
            opened.wire_format,
            Some(
                RawCaptureFormat::Nv12
                    | RawCaptureFormat::Yuyv
                    | RawCaptureFormat::Mjpg
                    | RawCaptureFormat::Rgb32
            )
        ));
        eprintln!(
            "[{}] negotiated {}x{} stride={} format={:?} wire={:?}",
            device.label,
            layout.width,
            layout.height,
            layout.stride_bytes,
            layout.format,
            opened.wire_format
        );
        let mut dst = vec![0_u8; layout.byte_len()];
        let mut packet = FramePacket::new();

        // Warm-up, then latest-frame-wins: after a 250 ms stall the next
        // poll returns the newest frame (pts ≈ 250 ms later), not the
        // backlog's oldest (≈ one frame interval later).
        for _ in 0..5 {
            packet.meta = Some(next_frame(&mut opened, &mut dst, None));
        }
        let before = packet.meta.expect("warm-up frame").pts_ns;
        std::thread::sleep(Duration::from_millis(250));
        let after_stall = next_frame(&mut opened, &mut dst, None);
        let gap_ms = (after_stall.pts_ns - before) as f64 / 1e6;
        eprintln!(
            "[{}] pts gap across a 250 ms stall: {gap_ms:.1} ms",
            device.label
        );
        assert!(
            gap_ms >= 150.0,
            "poll returned a stale frame (gap {gap_ms:.1} ms)"
        );

        let ring = StageTimingRing::new();
        let dst_ptr = dst.as_ptr();
        let count_before = countme::get::<FramePacket>();
        assert!(count_before.total > 0, "countme must be active");
        let mut last = after_stall;
        let first_pts = last.pts_ns;
        for _ in 0..TARGET_FRAMES {
            let meta = next_frame(&mut opened, &mut dst, Some(&ring));
            assert!(meta.pts_ns > last.pts_ns, "pts_ns must increase");
            assert_eq!(
                meta.seq.raw(),
                last.seq.raw() + 1,
                "seq counts delivered frames"
            );
            assert_eq!(meta.layout, layout);
            last = meta;
            packet.meta = Some(meta);
        }
        let count_after = countme::get::<FramePacket>();
        assert_eq!(count_before.live, count_after.live);
        assert_eq!(count_before.total, count_after.total);
        assert_eq!(dst.as_ptr(), dst_ptr);

        let mut hist = StageHistogram::new();
        assert_eq!(ring.drain_into(&mut hist), TARGET_FRAMES);
        let s = hist.summary().expect("capture summary");
        let span_s = last.pts_ns.saturating_sub(first_pts) as f64 / 1e9;
        let stride = layout.stride_bytes as usize;
        let w = layout.width as usize;
        let h = layout.height as usize;
        assert!(w > 0 && h > 0, "frame dimensions must be non-zero");
        let mean_luma = match layout.format {
            FrameFormat::Nv12 => {
                let sum: u64 = (0..h)
                    .flat_map(|r| &dst[r * stride..r * stride + w])
                    .map(|&v| u64::from(v))
                    .sum();
                sum / (w * h) as u64
            }
            FrameFormat::Yuyv => {
                let sum: u64 = (0..h)
                    .flat_map(|r| dst[r * stride..r * stride + w * 2].iter().step_by(2))
                    .map(|&v| u64::from(v))
                    .sum();
                sum / (w * h) as u64
            }
            FrameFormat::Bgra8Unorm => {
                let sum: u64 = (0..h)
                    .flat_map(|r| {
                        dst[r * stride..r * stride + w * 4]
                            .as_chunks::<4>()
                            .0
                            .iter()
                    })
                    .map(|p| (u64::from(p[0]) + u64::from(p[1]) + u64::from(p[2])) / 3)
                    .sum();
                sum / (w * h) as u64
            }
            _ => 0,
        };
        eprintln!(
            "[{}] capture poll (n={}): median={:.3} ms p95={:.3} ms; delivered {:.1} fps; mean Y={mean_luma}; color={:?}",
            device.label,
            s.count,
            f64::from(s.median_ns) / 1e6,
            f64::from(s.p95_ns) / 1e6,
            TARGET_FRAMES as f64 / span_s,
            last.color,
        );
    }

    // Setup: Windows 11 with a plugged USB webcam and camera privacy toggle enabled.
    #[ignore]
    #[test]
    fn close_during_streaming_never_hangs() {
        let devices = cameras();
        assert!(!devices.is_empty(), "no Media Foundation camera found");
        for device in &devices {
            let mut worst = Duration::ZERO;
            for _ in 0..10 {
                let mut opened = open_capture(req(&device.device_id)).expect("open_capture");
                let mut dst = vec![0_u8; opened.layout.byte_len()];
                for _ in 0..3 {
                    next_frame(&mut opened, &mut dst, None);
                }
                let start = Instant::now();
                drop(opened);
                worst = worst.max(start.elapsed());
            }
            eprintln!("[{}] worst close of 10: {worst:?}", device.label);
            assert!(worst < Duration::from_secs(2), "close took {worst:?}");
        }
    }
}
