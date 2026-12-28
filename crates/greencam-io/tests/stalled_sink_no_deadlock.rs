//! M3 Task 7 (plan §4 Task 7, spec §5.2): the stalled-sink non-deadlock exit
//! test — the `stalled_sink_no_deadlock` guarantee.
//!
//! A real Output Thread consumes from [`OutputReadbackReader`] and holds its
//! first `Acquired` slot indefinitely (its `try_consume` closure blocks while
//! the scoped `BufferView` stays mapped), while the Render side cycles 1,500
//! frames across the remaining 3 slots of the 4-slot ring. The test asserts:
//!
//! 1. **Zero deadlock**: every Render-side call (`encode_pack_and_copy`,
//!    `queue.submit`, `poll_and_publish`) is non-blocking; completing the
//!    1,500-frame cycle and joining the Output Thread is the proof.
//! 2. **Skip-on-full**: with 1 `Acquired` slot stalled, a burst of 3
//!    submitted-but-unpublished copies claims the remaining 3 slots; the next
//!    frame must skip cleanly (`skipped_readbacks` increments, never blocks).
//! 3. **Monotonic `FrameSeq`**: every frame the Output Thread consumes carries
//!    a strictly increasing sequence (latest-frame-wins never regresses).
//! 4. **Zero torn frames**: the static source packs byte-identical frames; any
//!    divergence between consumed frames means a recycled/mapped race.
//! 5. **Clean release recovery**: when the stalled slot is finally released,
//!    the ring keeps publishing, the Output Thread drains and exits, and the
//!    released slot recycles (`unmap` on the Render side) without panicking.
//!
//! Headless (no `/dev/video*`, no hardware): the ring is exercised over a
//! static `camera_base` texture, so the test runs under `cargo test --workspace`.

#![deny(unsafe_code)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use greencam_core::budget::FRAME_PERIOD_60HZ_NS;
use greencam_core::{FrameFormat, FrameLayout, FrameSeq, YuvColorSpace};
use greencam_gpu::{
    create_camera_base_texture,
    ingest::GpuContext,
    output::{OutputReadbackRing, RingConfig},
};

/// P360 headless dimensions: keeps the 1,500-frame cycle modest.
const W: u32 = 640;
const H: u32 = 360;

/// Frames cycled by the Render side while the Output Thread is stalled.
const FRAMES: usize = 1_500;

/// Safety bound for the stalled Output Thread: the Render side releases it
/// deterministically after the cycle; the bound only fails the test loudly if
/// the Render side ever died (never a sleep-based timeout on the happy path).
const STALL_DEADLINE: Duration = Duration::from_secs(120);

#[test]
fn stalled_sink_no_deadlock() {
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
    let (mut ring, reader) =
        OutputReadbackRing::configure(&device, &RingConfig::new(layout, color))
            .expect("readback ring configure should succeed");
    let source = create_camera_base_texture(&device, W, H);

    let stalled = Arc::new(AtomicBool::new(false));
    let resume = Arc::new(AtomicBool::new(false));
    let done = Arc::new(AtomicBool::new(false));

    // The Output Thread: a real consumer. Its first `try_consume` acquires one
    // slot and blocks inside the closure, holding that `Acquired` slot (with
    // its mapped view) indefinitely — exactly the spec §5.2 guarantee case.
    let stalled_c = Arc::clone(&stalled);
    let resume_c = Arc::clone(&resume);
    let done_c = Arc::clone(&done);
    let output = std::thread::spawn(move || {
        let mut last_seq: u64 = 0;
        let mut consumed: u64 = 0;
        let mut reference: Option<Vec<u8>> = None;
        let mut first = true;
        loop {
            let result = reader.try_consume(|frame| {
                if first {
                    // Hold this Acquired slot indefinitely until released.
                    stalled_c.store(true, Ordering::Release);
                    let deadline = Instant::now() + STALL_DEADLINE;
                    while !resume_c.load(Ordering::Acquire) {
                        assert!(
                            Instant::now() < deadline,
                            "stalled slot was never released (render side died?)"
                        );
                        std::thread::yield_now();
                    }
                    first = false;
                }
                assert!(
                    frame.seq.raw() > last_seq,
                    "FrameSeq regressed: {} <= {last_seq}",
                    frame.seq.raw()
                );
                last_seq = frame.seq.raw();
                // Zero torn frames: the static source packs byte-identical
                // frames; a divergent frame means a recycled/mapped race.
                let reference = reference.get_or_insert_with(|| frame.bytes.to_vec());
                assert_eq!(
                    frame.bytes,
                    reference.as_slice(),
                    "torn readback frame (seq {})",
                    frame.seq.raw()
                );
                consumed += 1;
            });
            if result.is_none() && done_c.load(Ordering::Acquire) {
                break;
            }
            if result.is_none() {
                std::thread::yield_now();
            }
        }
        consumed
    });

    // Phase A — establish the stall: publish frame 1 and let the Output Thread
    // acquire and hold it.
    let mut encoder = device.create_command_encoder(&Default::default());
    let first_slot = ring
        .encode_pack_and_copy(
            &device,
            &queue,
            &mut encoder,
            &source,
            FrameSeq(1),
            FRAME_PERIOD_60HZ_NS,
        )
        .expect("frame 1 must claim a free slot");
    queue.submit([encoder.finish()]);
    ring.mark_copy_submitted(first_slot);
    let stall_wait_deadline = Instant::now() + Duration::from_secs(10);
    while !stalled.load(Ordering::Acquire) && Instant::now() < stall_wait_deadline {
        ring.poll_and_publish(&device);
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(
        stalled.load(Ordering::Acquire),
        "output thread never acquired the stalled slot (mailbox stall)"
    );

    // Phase B — force the mailbox full. The Output Thread holds 1 slot; a burst
    // of 3 submitted-but-unpublished copies (no pump, no displacement) claims
    // the remaining 3. The next frame must skip cleanly instead of blocking.
    for frame_idx in 2..=4 {
        let mut encoder = device.create_command_encoder(&Default::default());
        let slot = ring
            .encode_pack_and_copy(
                &device,
                &queue,
                &mut encoder,
                &source,
                FrameSeq(frame_idx as u64),
                frame_idx as u64 * FRAME_PERIOD_60HZ_NS,
            )
            .expect("the 3 non-stalled slots must stay claimable");
        queue.submit([encoder.finish()]);
        ring.mark_copy_submitted(slot);
    }
    let skipped_before = ring.skipped_readbacks();
    assert_eq!(skipped_before, 0, "no skips before the mailbox is full");
    let mut encoder = device.create_command_encoder(&Default::default());
    assert!(
        ring.encode_pack_and_copy(
            &device,
            &queue,
            &mut encoder,
            &source,
            FrameSeq(5),
            5 * FRAME_PERIOD_60HZ_NS,
        )
        .is_none(),
        "full ring must skip cleanly, never block"
    );
    assert_eq!(
        ring.skipped_readbacks(),
        1,
        "skip-on-full must increment skipped_readbacks"
    );

    // Phase C — the steady cycle: 1,495 more frames across the 3 remaining
    // slots (1,500 total). Every call is non-blocking; loop completion is the
    // zero-deadlock proof. Occasional transient skips are expected while maps
    // lag; the forced skip above is the deterministic evidence.
    let mut cycled = 5;
    for frame_idx in 6..=FRAMES {
        let mut encoder = device.create_command_encoder(&Default::default());
        let claimed = ring.encode_pack_and_copy(
            &device,
            &queue,
            &mut encoder,
            &source,
            FrameSeq(frame_idx as u64),
            frame_idx as u64 * FRAME_PERIOD_60HZ_NS,
        );
        queue.submit([encoder.finish()]);
        if let Some(slot) = claimed {
            ring.mark_copy_submitted(slot);
        }
        ring.poll_and_publish(&device);
        cycled += 1;
    }
    assert_eq!(cycled, FRAMES, "render side cycled exactly 1,500 frames");

    // Drain: let the last submitted copies complete and publish so the
    // post-release consumption below has at least one frame waiting.
    for attempt in 0..5_000u32 {
        ring.poll_and_publish(&device);
        if attempt % 32 == 0 {
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    // Release the stalled slot and let the Output Thread drain and exit.
    done.store(true, Ordering::Release);
    resume.store(true, Ordering::Release);
    let consumed = output
        .join()
        .expect("output thread must never panic or deadlock");
    assert!(
        consumed >= 2,
        "release recovery: expected the stalled frame plus >= 1 post-release frame, got {consumed}"
    );

    // Clean release recovery: the released slot drains back to Free and its
    // `unmap` (Render-Thread exclusive) must not panic once the reader dropped
    // its scoped view.
    ring.poll_and_publish(&device);

    assert!(
        ring.skipped_readbacks() >= 1,
        "skip-on-full counter must survive the cycle"
    );
    eprintln!(
        "stalled_sink_no_deadlock: cycled {FRAMES} frames with 1 slot stalled; skipped_readbacks={}; output consumed {consumed} frames (monotonic, untorn); released slot recycled cleanly",
        ring.skipped_readbacks()
    );
}
