//! M3 Task 8 — Spike 9.7-3 visual QA (design doc §9.7 item 3): "Linux:
//! v4l2loopback mmap write, YUYV 1080p60, consumed by OBS **and** Chrome
//! (the `exclusive_caps=1` check)".
//!
//! `#[ignore]` hardware test (Linux + `backend-linux`): streams sustained
//! 1080p60 YUYV mmap frames to `/dev/video10` through the production
//! `V4l2LoopbackOutput` sink (real `V4L2_CAP_VIDEO_OUTPUT` ring: `S_FMT` →
//! `REQBUFS` → `QBUF` → `STREAMON` → per-frame mmap copy + `QBUF`), records
//! the driver-negotiated `bytesperline` (AM-33), the sysfs `max_buffers`
//! consumer ring depth, and the PCIe byte ratio `packed_bytes / rgba_bytes`
//! (YUYV = 50%, NV12 = 37.5% of RGBA → 50–62.5% PCIe reduction).
//!
//! Not a gate: no frame-time assertions (Task 10 owns perf). The assertions
//! here are sink mechanics — start negotiates YUYV, frames reach the driver
//! queue, the sink stays `Ready` (no errno failures), and queue-full frames
//! drop cleanly without blocking (AM-26, AM-29).
//!
//! Hardware gap: the dev host has no `/dev/video10` and no sudo, so this test
//! compiles but never executes here; OBS + Chrome visibility is the manual
//! step in the comment below, and the written Spike 9.7-3 conclusion lands in
//! `docs/greencam_architecture_design_document.md` §9 only after a real
//! hardware run (`AGENTS.md`).

#![deny(unsafe_code)]

#[cfg(all(target_os = "linux", feature = "backend-linux"))]
mod obs_chrome_spike {
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    use greencam_core::{FrameFormat, FrameLayout, FrameSeq, Output, OutputFrame, SinkState};
    use greencam_io::{read_max_buffers_sysfs, V4l2LoopbackOutput, V4L2LOOPBACK_REMEDIATION};

    const W: u32 = 1920;
    const H: u32 = 1080;
    const FPS: u32 = 60;
    /// ~5 s of sustained streaming at 60 fps.
    const FRAMES: usize = 300;
    const FRAME_PERIOD_NS: u64 = 1_000_000_000 / (FPS as u64);

    /// Eight SMPTE-style bars, limited-range YUV `(Y, Cb, Cr)` per bar.
    const BARS: [(u8, u8, u8); 8] = [
        (235, 128, 128), // white
        (210, 16, 146),  // yellow
        (170, 112, 54),  // cyan
        (145, 54, 34),   // green
        (106, 202, 165), // magenta
        (81, 90, 240),   // red
        (41, 240, 118),  // blue
        (16, 128, 128),  // black
    ];

    /// Refills the pre-allocated frame buffer in place with scrolling color
    /// bars — zero heap allocation per frame. The scroll makes "live" obvious
    /// to a human watcher: a frozen OBS/Chrome preview means a stale consumer.
    fn fill_scrolling_bars(buf: &mut [u8], layout: FrameLayout, scroll: usize) {
        let stride = layout.stride_bytes as usize;
        let width_pairs = layout.width as usize / 2;
        for y in 0..layout.height as usize {
            let row = &mut buf[y * stride..y * stride + stride];
            for pair in 0..width_pairs {
                let bar = (pair * 8 / width_pairs + scroll) % BARS.len();
                let (luma, cb, cr) = BARS[bar];
                let off = pair * 4;
                // YUYV 4-byte group: [Y0, Cb, Y1, Cr] for pixels 2p, 2p+1.
                row[off] = luma;
                row[off + 1] = cb;
                row[off + 2] = luma;
                row[off + 3] = cr;
            }
        }
    }

    // Setup: load the v4l2loopback module with the exclusive-caps flag:
    //   sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1
    // then run (with OBS and a Chrome tab ready for the manual check):
    //   cargo test -p greencam-io --all-features --test sink_v4l2loopback_obs_chrome -- --ignored --nocapture
    //
    // Manual visual QA while the test streams (~5 s, human-in-the-loop):
    //   OBS:    Sources → "+" → Video Capture Device → pick the v4l2loopback
    //           device → expect live 1080p60 scrolling color bars; the OBS
    //           preview must move (a frozen frame = stale consumer).
    //   Chrome: open a getUserMedia page (e.g.
    //           https://webrtc.github.io/samples/src/content/getusermedia/gum/)
    //           → the loopback device must appear in the camera picker →
    //           Start → expect live bars. With `exclusive_caps=1` the device
    //           is visible to Chrome only while this test streams — Chrome
    //           seeing it is the spike's exclusive_caps proof.
    //   After:  sudo rmmod v4l2loopback
    //
    // The Spike 9.7-3 written conclusion (measured numbers above + the manual
    // OBS/Chrome verdict) is appended to
    // `docs/greencam_architecture_design_document.md` §9 after a hardware run.
    #[ignore]
    #[test]
    fn v4l2loopback_obs_chrome_visibility() {
        let mut sink = V4l2LoopbackOutput::new(Some(PathBuf::from("/dev/video10")));
        let requested = FrameLayout {
            width: W,
            height: H,
            stride_bytes: W * 2,
            format: FrameFormat::Yuyv,
        };
        if let Err(err) = sink.start(requested) {
            panic!("v4l2loopback sink start failed: {err:?}\nsetup: {V4L2LOOPBACK_REMEDIATION}");
        }
        let negotiated = sink
            .negotiated_layout()
            .expect("negotiated layout after start");
        assert_eq!(
            negotiated.format,
            FrameFormat::Yuyv,
            "YUYV negotiates unconditionally (AM-24)"
        );
        eprintln!(
            "negotiated: bytesperline={} layout={}x{}@{:?} (requested stride={})",
            negotiated.stride_bytes,
            negotiated.width,
            negotiated.height,
            negotiated.format,
            requested.stride_bytes
        );

        let max_buffers = read_max_buffers_sysfs();
        eprintln!("sysfs max_buffers (consumer ring depth): {max_buffers:?}");

        let packed = negotiated.byte_len();
        let rgba = negotiated.width as usize * negotiated.height as usize * 4;
        let ratio = packed as f64 / rgba as f64;
        eprintln!(
            "PCIe byte ratio packed/rgba = {ratio:.4} ({:.1}% of RGBA, {:.1}% reduction; NV12 reference = 0.3750 / 62.5%)",
            ratio * 100.0,
            (1.0 - ratio) * 100.0
        );

        // Pre-allocated once; refilled in place per frame (zero per-frame alloc).
        let mut frame = vec![0u8; packed];
        let period = Duration::from_nanos(FRAME_PERIOD_NS);
        let start = Instant::now();
        for i in 0..FRAMES {
            let deadline = start + period * u32::try_from(i).expect("frame index fits u32");
            let now = Instant::now();
            if deadline > now {
                std::thread::sleep(deadline - now);
            }
            fill_scrolling_bars(&mut frame, negotiated, i);
            sink.submit(OutputFrame {
                seq: FrameSeq(u64::try_from(i).expect("frame index fits u64") + 1),
                pts_ns: u64::try_from(i).expect("frame index fits u64") * FRAME_PERIOD_NS,
                layout: negotiated,
                bytes: &frame,
            })
            .expect("submit should succeed or drop cleanly (never block)");
        }

        eprintln!(
            "streamed {} frames (~5 s at 60 fps): frames_submitted={} dropped_frames={} state={:?}",
            FRAMES,
            sink.frames_submitted(),
            sink.dropped_frames(),
            sink.state()
        );
        assert_eq!(
            sink.state(),
            SinkState::Ready,
            "sink stays Ready (no errno failures during the run)"
        );
        assert!(
            sink.frames_submitted() >= 1,
            "at least one frame reached the driver queue (watch OBS/Chrome for the manual verdict)"
        );
    }
}
