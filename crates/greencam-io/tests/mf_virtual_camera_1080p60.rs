//! M9 Task 20 / Spike 9.7-2 hardware test for the Windows Media Foundation
//! virtual-camera output sink (`MfVirtualCameraOutput`, spec §6.1–§6.3, §11).
//!
//! Setup:
//! - Windows 11 build >= 22000
//! - `greencam_media_source.dll` registered via `.msi` or dev `regsvr32`
//! - Smart App Control (SAC) off (`VerifiedAndReputablePolicyState == 0`)
//! - Camera consent enabled (Settings › Privacy & security › Camera › Let desktop apps access your camera)
//!
//! Run:
//! `cargo test -p greencam-io --features sink-mf-vcam --test mf_virtual_camera_1080p60 -- --ignored --nocapture --test-threads=1`

#![deny(unsafe_code)]

#[cfg(all(target_os = "windows", feature = "sink-mf-vcam"))]
mod windows_tests {
    use std::time::{Duration, Instant};

    use greencam_core::{
        FrameFormat, FrameLayout, FrameSeq, OutputFrame, SinkKind, SinkState, StageHistogram,
        StageTimingRing,
    };
    use greencam_io::{create_output_sink, enumerate_output_sinks, MF_VIRTUAL_CAMERA_SINK_ID};

    const W: u32 = 1920;
    const H: u32 = 1080;
    const FPS: u32 = 60;
    const FRAMES: usize = 300;
    const FRAME_PERIOD: Duration = Duration::from_nanos(1_000_000_000 / (FPS as u64));
    const OUTPUT_GATE_P95_MS: f64 = 1.0;

    /// Refills a pre-allocated 1080p NV12 buffer in place with a scrolling
    /// luma ramp (neutral chroma `UV = 128`) so live consumers visibly animate
    /// with zero per-frame heap allocations.
    fn fill_scrolling_nv12(buf: &mut [u8], layout: FrameLayout, scroll: usize) {
        let stride = layout.stride_bytes as usize;
        let width = layout.width as usize;
        let height = layout.height as usize;
        let luma = (16 + (scroll * 4) % 220) as u8;
        for row in 0..height {
            let start = row * stride;
            buf[start..start + width].fill(luma);
        }
        let y_bytes = stride * height;
        let uv_rows = height.div_ceil(2);
        for row in 0..uv_rows {
            let start = y_bytes + row * stride;
            buf[start..start + width].fill(0x80);
        }
    }

    // Setup: Windows 11 build >= 22000, greencam_media_source.dll registered via
    // .msi or dev regsvr32, SAC off, camera consent on.
    #[ignore]
    #[test]
    fn mf_virtual_camera_1080p60() {
        let sinks = enumerate_output_sinks();
        let mf_sink = sinks
            .get(1)
            .expect("mf-virtual-camera should be listed at index 1 on Windows");
        assert_eq!(mf_sink.sink_id, MF_VIRTUAL_CAMERA_SINK_ID);
        assert_eq!(mf_sink.kind, SinkKind::VirtualCamera);
        assert_eq!(
            mf_sink.state,
            SinkState::Ready,
            "virtual camera sink not ready: {:?}",
            mf_sink.state
        );

        let mut sink =
            create_output_sink(MF_VIRTUAL_CAMERA_SINK_ID).expect("create MF virtual camera sink");
        assert_eq!(sink.kind(), SinkKind::VirtualCamera);
        assert_eq!(sink.state(), SinkState::ProducerNotConnected);

        let layout = FrameLayout {
            width: W,
            height: H,
            stride_bytes: W,
            format: FrameFormat::Nv12,
        };
        sink.start(layout)
            .expect("MFCreateVirtualCamera + Start(None) should succeed");
        assert_eq!(sink.state(), SinkState::Ready);

        let mut buf = vec![0_u8; layout.byte_len()];
        fill_scrolling_nv12(&mut buf, layout, 0);

        let ring = StageTimingRing::new();
        let mut next_tick = Instant::now();
        for idx in 0..FRAMES {
            fill_scrolling_nv12(&mut buf, layout, idx);
            let frame = OutputFrame {
                seq: FrameSeq((idx + 1) as u64),
                pts_ns: (idx as u64) * 16_666_667,
                layout,
                bytes: &buf,
            };
            let t0 = Instant::now();
            sink.submit(frame)
                .expect("submit must not fail on live sink");
            let elapsed_ns = u32::try_from(t0.elapsed().as_nanos()).unwrap_or(u32::MAX);
            ring.push(elapsed_ns);

            next_tick += FRAME_PERIOD;
            if let Some(wait) = next_tick.checked_duration_since(Instant::now()) {
                std::thread::sleep(wait);
            }
        }

        let mut hist = StageHistogram::new();
        assert_eq!(ring.drain_into(&mut hist), FRAMES);
        let summary = hist.summary().expect("output timing summary");
        let median_ms = f64::from(summary.median_ns) / 1e6;
        let p95_ms = f64::from(summary.p95_ns) / 1e6;
        eprintln!(
            "mf_virtual_camera_1080p60 (n={}): median={median_ms:.3} ms p95={p95_ms:.3} ms (gate p95 <= {OUTPUT_GATE_P95_MS:.1} ms)",
            summary.count
        );

        let stop_start = Instant::now();
        drop(sink);
        let stop_elapsed = stop_start.elapsed();
        eprintln!("mf_virtual_camera stop/remove/shutdown: {stop_elapsed:?}");
        assert!(
            stop_elapsed < Duration::from_secs(2),
            "teardown took {stop_elapsed:?}"
        );
    }
}
