//! M3 Task 7 (plan §4 Task 7, spec §5.1/§7, AM-15): glass-to-glass latency
//! echo tests.
//!
//! 1. `watermark_echo_round_trip_headless` — NON-ignored headless test under
//!    `cargo test --workspace`: encodes `FrameSeq` stamps through the real
//!    `pack_yuyv` shader (`RingConfig { watermark: true }`, i.e.
//!    `PackUniforms::FLAG_WATERMARK`), recovers them from the mapped readback
//!    bytes via `decode_watermark_seq_yuyv`, and asserts the round trip plus
//!    frame-period accounting (pts stamps are exact multiples of the 60 Hz
//!    frame period). A watermark-off control ring proves the production
//!    default leaves row 0 undecodable (`flags & 4 == 0`).
//!
//! 2. `v4l2_glass_to_glass_echo` — `#[ignore]` real-hardware test (Linux +
//!    `backend-linux`): writes watermarked YUYV frames to `/dev/video10`
//!    (`v4l2loopback`) while reading them back from the loopback capture side;
//!    measures the stamp-to-observe latency in frame periods and reports
//!    median AND p95 against the AM-15 gates (`GLASS_TO_GLASS_MEDIAN_MAX_PERIODS`
//!    ≤ 3, `GLASS_TO_GLASS_P95_MAX_PERIODS` ≤ 4), plus the 2-period stretch
//!    variant (readback ring depth 2, consumer `max_buffers = 2` pairing).
//!
//! Hardware gap: the dev host has no `/dev/video10` and no sudo (no v4l2loopback),
//! so the `#[ignore]` test compiles but never executes here; the unrun hardware
//! measurement is reported as an explicit gap in the Task 7 report (`AGENTS.md`).

#![deny(unsafe_code)]

use std::time::{Duration, Instant};

use greencam_core::budget::{FRAME_PERIOD_60HZ_NS, SINK_MAILBOX_SLOTS};
use greencam_core::{FrameFormat, FrameLayout, FrameSeq, YuvColorSpace};
use greencam_gpu::{
    create_camera_base_texture, decode_watermark_seq_yuyv,
    ingest::GpuContext,
    output::{OutputReadbackReader, OutputReadbackRing, RingConfig},
};

/// P1080 headless dimensions: the watermark footprint (384 px) and the
/// hardware variant share one geometry.
const W: u32 = 1920;
const H: u32 = 1080;

/// Watermark echo frames in the headless round-trip test.
const ECHO_FRAMES: usize = 60;

/// One echoed readback frame: the ring's `FrameSeq` metadata, its `pts_ns`
/// stamp, and the `FrameSeq` recovered from the row-0 watermark bytes.
type Echo = (FrameSeq, u64, Option<FrameSeq>);

/// Pumps the ring until one published frame is consumed (bounded ~150 ms of
/// sleeps; headless map completion is fast), decodes the row-0 watermark, and
/// returns the metadata/decode triple. Panics if nothing ever publishes.
/// `greencam-io` stays wgpu-free (00 §3): the device reference travels through
/// [`GpuContext`], never a named `wgpu` type.
fn pump_one_echo(
    ring: &mut OutputReadbackRing,
    reader: &OutputReadbackReader,
    ctx: &GpuContext,
) -> Echo {
    const READBACK_TIMEOUT: Duration = Duration::from_secs(10);
    let deadline = Instant::now() + READBACK_TIMEOUT;
    loop {
        ring.poll_and_publish(ctx.device());
        if let Some(echo) = reader.try_consume(|frame| {
            assert_eq!(frame.layout.width, W, "echo layout width");
            assert_eq!(frame.layout.height, H, "echo layout height");
            assert_eq!(
                frame.bytes.len(),
                frame.layout.byte_len(),
                "echo byte length"
            );
            let row0 = &frame.bytes[..frame.layout.stride_bytes as usize];
            let decoded = decode_watermark_seq_yuyv(row0, frame.layout.width);
            (frame.seq, frame.pts_ns, decoded)
        }) {
            return echo;
        }
        if Instant::now() >= deadline {
            panic!("readback never published within {READBACK_TIMEOUT:?} (headless stall)");
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// The NON-ignored headless watermark echo test (AM-15 round trip): the
/// shader-encoded `FrameSeq` stamp survives pack → readback → decode exactly,
/// and pts stamps account for frame periods.
#[test]
fn watermark_echo_round_trip_headless() {
    let ctx = GpuContext::new_headless().expect("headless wgpu context should initialize");
    let device = ctx.device().clone();
    let queue = ctx.queue().clone();
    let layout = FrameLayout {
        width: W,
        height: H,
        stride_bytes: W * 2,
        format: FrameFormat::Yuyv,
    };
    let color = YuvColorSpace::for_raw_yuv(H);
    let (mut ring, reader) = OutputReadbackRing::configure(
        &device,
        &RingConfig {
            layout,
            color,
            watermark: true,
            max_in_flight_slots: SINK_MAILBOX_SLOTS,
        },
    )
    .expect("watermark ring configure should succeed");
    let source = create_camera_base_texture(&device, W, H);

    let mut consumed = 0usize;
    let mut last_seq: u64 = 0;
    let mut last_pts_ns: u64 = 0;
    for frame_idx in 1..=ECHO_FRAMES {
        let seq = FrameSeq(frame_idx as u64);
        let pts_ns = frame_idx as u64 * FRAME_PERIOD_60HZ_NS;
        let mut encoder = device.create_command_encoder(&Default::default());
        if let Some(slot) =
            ring.encode_pack_and_copy(&device, &queue, &mut encoder, &source, seq, pts_ns)
        {
            queue.submit([encoder.finish()]);
            ring.mark_copy_submitted(slot);
        }
        let (meta_seq, meta_pts_ns, decoded) = pump_one_echo(&mut ring, &reader, &ctx);
        consumed += 1;

        // Round trip: the row-0 stamp recovers the exact FrameSeq the shader
        // was given (FLAG_WATERMARK encoding is lossless).
        assert_eq!(
            decoded,
            Some(meta_seq),
            "watermark echo lost FrameSeq {}",
            meta_seq.raw()
        );
        // Frame-period accounting: pts stamps encode the sequence index times
        // the 60 Hz frame period, exactly.
        assert_eq!(
            meta_pts_ns,
            meta_seq.raw() * FRAME_PERIOD_60HZ_NS,
            "pts stamp does not account for the frame period"
        );
        // Monotonic sequence and frame-period-aligned gaps under displacement.
        if consumed > 1 {
            assert!(
                meta_seq.raw() > last_seq,
                "echoed FrameSeq regressed: {} <= {last_seq}",
                meta_seq.raw()
            );
            let gap = meta_pts_ns - last_pts_ns;
            assert!(
                gap >= FRAME_PERIOD_60HZ_NS && gap.is_multiple_of(FRAME_PERIOD_60HZ_NS),
                "echoed pts gap {gap} is not a positive frame-period multiple"
            );
        }
        last_seq = meta_seq.raw();
        last_pts_ns = meta_pts_ns;
    }

    assert!(
        last_seq >= (ECHO_FRAMES / 4) as u64,
        "echo coverage too low: last echoed seq {last_seq} of {ECHO_FRAMES}"
    );

    // Production default: watermark off leaves row 0 undecodable (AM-15 test
    // mode only — `flags & 4 == 0` in production).
    let (mut off_ring, off_reader) = OutputReadbackRing::configure(
        &device,
        &RingConfig {
            layout,
            color,
            watermark: false,
            max_in_flight_slots: SINK_MAILBOX_SLOTS,
        },
    )
    .expect("watermark-off ring configure should succeed");
    let mut encoder = device.create_command_encoder(&Default::default());
    let slot = off_ring
        .encode_pack_and_copy(
            &device,
            &queue,
            &mut encoder,
            &source,
            FrameSeq(999),
            999 * FRAME_PERIOD_60HZ_NS,
        )
        .expect("control frame must claim a slot");
    queue.submit([encoder.finish()]);
    off_ring.mark_copy_submitted(slot);
    let (_, _, decoded) = pump_one_echo(&mut off_ring, &off_reader, &ctx);
    assert_eq!(
        decoded, None,
        "watermark off must leave row 0 undecodable (production default)"
    );

    eprintln!(
        "watermark_echo_round_trip_headless: {ECHO_FRAMES} frames packed with FLAG_WATERMARK, {consumed} echoed; FrameSeq round trip exact; pts gaps frame-period aligned; watermark-off control undecodable"
    );
}

#[cfg(all(target_os = "linux", feature = "backend-linux"))]
mod linux_glass_to_glass {
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    use greencam_core::budget::{
        FRAME_PERIOD_60HZ_NS, GLASS_TO_GLASS_MEDIAN_MAX_PERIODS, GLASS_TO_GLASS_P95_MAX_PERIODS,
        SINK_MAILBOX_SLOTS,
    };
    use greencam_core::{
        Capture, CaptureReq, FrameFormat, FrameLayout, FrameSeq, Output, OutputFrame,
        StageHistogram, YuvColorSpace,
    };
    use greencam_gpu::{
        create_camera_base_texture, decode_watermark_seq_yuyv,
        ingest::GpuContext,
        output::{OutputReadbackRing, RingConfig},
    };
    use greencam_io::linux::enumerate_devices;
    use greencam_io::{
        read_max_buffers_sysfs, V4l2Capture, V4l2LoopbackOutput, V4L2LOOPBACK_REMEDIATION,
    };

    const LOOPBACK: &str = "/dev/video10";
    const W: u32 = 1920;
    const H: u32 = 1080;
    const TARGET_FRAMES: usize = 300;
    /// Minimum echoed samples for a meaningful AM-15 gate measurement.
    const MIN_SAMPLES: u64 = 30;

    fn elapsed_ns(start: Instant) -> u32 {
        u32::try_from(start.elapsed().as_nanos()).unwrap_or(u32::MAX)
    }

    /// Polls the loopback capture side once (non-blocking, latest-frame-wins)
    /// and records the stamp-to-observe latency of any watermarked frame.
    fn observe_one(
        cap: &mut V4l2Capture,
        dst: &mut [u8],
        write_times: &[Instant],
        hist: &mut StageHistogram,
    ) {
        if let Some(meta) = cap.poll(dst).expect("loopback capture poll should succeed") {
            let row0 = &dst[..meta.layout.stride_bytes as usize];
            if let Some(seq) = decode_watermark_seq_yuyv(row0, meta.layout.width) {
                let raw = seq.raw();
                if (1..=TARGET_FRAMES as u64).contains(&raw) {
                    hist.record_ns(elapsed_ns(write_times[raw as usize - 1]));
                }
            }
        }
    }

    /// Runs one echo variant: writes watermarked YUYV frames to `/dev/video10`
    /// (`V4l2LoopbackOutput`) while reading them back from the loopback capture
    /// side (`V4l2Capture`), then reports median & p95 frame periods against
    /// the AM-15 gates. `max_in_flight_slots` is the readback ring depth knob
    /// (spec §5.2): 4 = standard, 2 = the AM-15 stretch variant.
    fn run_echo_variant(label: &str, max_in_flight_slots: usize) {
        // Sink: the output half of /dev/video10, started before the ring so the
        // ring packs the driver-negotiated layout (AM-33 bytesperline).
        let mut sink = V4l2LoopbackOutput::new(Some(PathBuf::from(LOOPBACK)));
        let requested = FrameLayout {
            width: W,
            height: H,
            stride_bytes: W * 2,
            format: FrameFormat::Yuyv,
        };
        if let Err(err) = sink.start(requested) {
            panic!("v4l2loopback sink start failed: {err:?}\nsetup: {V4L2LOOPBACK_REMEDIATION}");
        }
        let out_layout = sink
            .negotiated_layout()
            .expect("negotiated layout after start");

        // exclusive_caps=1 flip (hardware observation 2026-12-18): the node
        // reports the CAPTURE capability only while the producer is streaming,
        // and `start` alone never STREAMONs (plan §2 decision 2). Queue one
        // warmup frame to flip the node before enumerating the capture side —
        // otherwise the loopback node is invisible to `enumerate_devices` and
        // the echo can never start. The frame carries no watermark and seq 0,
        // so `observe_one` never counts it toward the AM-15 gate.
        let warmup = vec![16u8; out_layout.byte_len()];
        sink.submit(OutputFrame {
            seq: FrameSeq(0),
            pts_ns: 0,
            layout: out_layout,
            bytes: &warmup,
        })
        .expect("warmup frame should queue (flips exclusive_caps to capture)");

        // Capture side: the loopback node's capture half (exclusive_caps=1).
        let devices = enumerate_devices();
        let loopback = devices
            .iter()
            .find(|dev| dev.path.as_path() == Path::new(LOOPBACK))
            .unwrap_or_else(|| {
                panic!("no capture device at {LOOPBACK}; setup: {V4L2LOOPBACK_REMEDIATION}")
            });
        let mut cap = V4l2Capture::new().with_device_hint(Some(loopback.bus_info.clone()));
        let cap_layout = cap
            .open(CaptureReq {
                device_id: Some(loopback.bus_info.clone()),
                width: W,
                height: H,
                fps: 60,
                preferred_formats: vec![FrameFormat::Yuyv],
                prefer_mjpg: false,
            })
            .expect("loopback capture side should open at 1080p60 YUYV");

        // Ring: watermark on (the echo identifier), variant depth. Note:
        // `configure_stretch` pins watermark off, but the AM-15 echo needs the
        // stamp — the stretch depth is set through the spec §5.2 knob
        // `max_in_flight_slots` directly.
        let ctx = GpuContext::new_headless().expect("headless wgpu context should initialize");
        let device = ctx.device().clone();
        let queue = ctx.queue().clone();
        let color = YuvColorSpace::for_raw_yuv(out_layout.height);
        let (mut ring, reader) = OutputReadbackRing::configure(
            &device,
            &RingConfig {
                layout: out_layout,
                color,
                watermark: true,
                max_in_flight_slots,
            },
        )
        .expect("echo ring configure should succeed");
        let source = create_camera_base_texture(&device, out_layout.width, out_layout.height);

        // Pre-allocated outside the loop: per-seq write instants + capture dst.
        let mut write_times = vec![Instant::now(); TARGET_FRAMES];
        let mut dst = vec![0u8; cap_layout.byte_len()];
        let mut hist = StageHistogram::new();

        // Pace at 60 Hz: production's Output thread is driven by capture rate,
        // and map completion on this host takes milliseconds of wall time
        // (diagnostic 2026-12-18: up to ~3000 strict polls for a 4 MB copy —
        // never a dropped callback). An unpaced loop arms every in-flight slot
        // within microseconds — faster than any copy completes — saturating
        // the ring; pacing keeps it flowing exactly like production.
        let mut next_write = Instant::now();
        for frame_idx in 1..=TARGET_FRAMES {
            let now = Instant::now();
            if next_write > now {
                std::thread::sleep(next_write - now);
            }
            next_write += Duration::from_nanos(FRAME_PERIOD_60HZ_NS);
            write_times[frame_idx - 1] = Instant::now();
            let pts_ns = frame_idx as u64 * FRAME_PERIOD_60HZ_NS;
            let mut encoder = device.create_command_encoder(&Default::default());
            if let Some(slot) = ring.encode_pack_and_copy(
                &device,
                &queue,
                &mut encoder,
                &source,
                FrameSeq(frame_idx as u64),
                pts_ns,
            ) {
                queue.submit([encoder.finish()]);
                ring.mark_copy_submitted(slot);
            }
            // Non-blocking Output-Thread semantics: pump once, deliver at most
            // one frame; the sink drops cleanly when its queue is full.
            ring.poll_and_publish(&device);
            if let Some(result) = reader.try_consume(|frame| sink.submit(*frame)) {
                result.expect("v4l2loopback submit should succeed");
            }
            for _ in 0..4 {
                observe_one(&mut cap, &mut dst, &write_times, &mut hist);
            }
        }

        // Bounded drain: catch late loopback observations (latest-frame-wins
        // drops stale frames; never blocks past the deadline).
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            ring.poll_and_publish(&device);
            if let Some(result) = reader.try_consume(|frame| sink.submit(*frame)) {
                result.expect("v4l2loopback submit should succeed");
            }
            for _ in 0..4 {
                observe_one(&mut cap, &mut dst, &write_times, &mut hist);
            }
            std::thread::sleep(Duration::from_millis(1));
        }

        // Report median AND p95 frame periods first (diagnostics precede the
        // gate asserts so a failing variant still prints its counters), then
        // assert the AM-15 gates (integer ns arithmetic — no float in asserts).
        let summary = hist.summary().expect("echo histogram summary");
        let period_f64 =
            f64::from(u32::try_from(FRAME_PERIOD_60HZ_NS).expect("60 Hz frame period fits u32"));
        let median_periods = f64::from(summary.median_ns) / period_f64;
        let p95_periods = f64::from(summary.p95_ns) / period_f64;
        eprintln!(
            "{label}: n={} median={} ns ({:.2} frame periods), p95={} ns ({:.2} frame periods) | sink submitted={} dropped={} | ring skipped={} | sysfs max_buffers={:?}",
            summary.count,
            summary.median_ns,
            median_periods,
            summary.p95_ns,
            p95_periods,
            sink.frames_submitted(),
            sink.dropped_frames(),
            ring.skipped_readbacks(),
            read_max_buffers_sysfs(),
        );
        assert!(
            summary.count >= MIN_SAMPLES,
            "too few echoed samples for the AM-15 gate: {} < {MIN_SAMPLES}",
            summary.count
        );
        assert!(
            u64::from(summary.median_ns)
                <= u64::from(GLASS_TO_GLASS_MEDIAN_MAX_PERIODS) * FRAME_PERIOD_60HZ_NS,
            "AM-15: median glass-to-glass {median_periods:.2} periods exceeds {} periods ({} ns)",
            GLASS_TO_GLASS_MEDIAN_MAX_PERIODS,
            summary.median_ns
        );
        assert!(
            u64::from(summary.p95_ns)
                <= u64::from(GLASS_TO_GLASS_P95_MAX_PERIODS) * FRAME_PERIOD_60HZ_NS,
            "AM-15: p95 glass-to-glass {p95_periods:.2} periods exceeds {} periods ({} ns)",
            GLASS_TO_GLASS_P95_MAX_PERIODS,
            summary.p95_ns
        );

        cap.close();
    }

    // Setup:
    //   sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1
    // then run:
    //   cargo test -p greencam-io --all-features --test latency_glass_to_glass -- --ignored --nocapture
    //
    // AM-15: median <= 3 and p95 <= 4 frame periods (60 Hz), measured from the
    // `FrameSeq` watermark stamp written to `/dev/video10` until the loopback
    // capture side observes that frame. The 2-period stretch variant lowers
    // the readback ring depth to 2 (consumer `max_buffers = 2` pairing, sysfs
    // value reported) and must satisfy the same gates.
    #[ignore]
    #[test]
    fn v4l2_glass_to_glass_echo() {
        // Standard depth: 4-slot ring (SINK_MAILBOX_SLOTS).
        run_echo_variant("standard (ring depth 4)", SINK_MAILBOX_SLOTS);
        // 2-period stretch variant: ring depth 2 via the spec §5.2 knob.
        run_echo_variant("2-period stretch (ring depth 2, max_buffers = 2)", 2);
    }
}
