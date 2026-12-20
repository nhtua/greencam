//! M0 exit integration test: 300-frame headless pipeline loop and stalled-sink liveness.

use std::time::Instant;

use greencam_core::budget::{INGEST_RING_SLOTS, SINK_MAILBOX_SLOTS};
use greencam_core::frame::{FrameFormat, FrameSeq};
use greencam_core::inference::CapabilityId;
use greencam_core::layer::{
    BlendMode, LayerInstance, LayerKind, LayerScope, OutputPreset, PassScale, PipelineConfig,
};
use greencam_core::mailbox::{IngestRing, SinkMailbox};
use greencam_core::metrics::{StageHistogram, StageId, StageTimingRing};
use greencam_core::mock::{MockCapture, MockOutput};
use greencam_core::seam::{Capture, CaptureReq, CapturedMeta, Output, OutputFrame, SinkKind};

struct FramePacket {
    _count: countme::Count<Self>,
    meta: Option<CapturedMeta>,
    bytes: Vec<u8>,
}

impl FramePacket {
    fn new(byte_len: usize) -> Self {
        Self {
            _count: countme::Count::default(),
            meta: None,
            bytes: vec![0u8; byte_len],
        }
    }
}

fn elapsed_ns(start: Instant) -> u32 {
    u32::try_from(start.elapsed().as_nanos()).unwrap_or(u32::MAX)
}

fn test_pipeline_config() -> PipelineConfig {
    PipelineConfig {
        layers: vec![LayerInstance {
            instance_id: 1,
            plugin_id: "com.greencam.mock.passthru".to_owned(),
            kind: LayerKind::Filter,
            enabled: true,
            scope: LayerScope::All,
            opacity: 1.0,
            blend: BlendMode::SrcOver,
            scale: PassScale::Full,
            requires: vec![CapabilityId::Matting],
            params: Vec::new(),
        }],
        output_preset: OutputPreset::P360,
        ..PipelineConfig::default()
    }
}

fn open_mock_pair(
    width: u32,
    height: u32,
) -> (MockCapture, MockOutput, greencam_core::frame::FrameLayout) {
    let mut capture = MockCapture::fixed();
    let layout = capture
        .open(CaptureReq {
            device_id: None,
            width,
            height,
            fps: 60,
            preferred_formats: vec![FrameFormat::Rgba8Unorm],
            prefer_mjpg: false,
        })
        .expect("MockCapture::open");

    let mut output = MockOutput::new(SinkKind::Preview);
    output.start(layout).expect("MockOutput::start");
    (capture, output, layout)
}

#[test]
fn mock_loop_300_frames_zero_steady_state_allocations() {
    countme::enable(true);

    let config = test_pipeline_config();
    assert!(!config.is_passthrough());
    assert!(config.requires_capability(CapabilityId::Matting));

    let (width, height) = config.output_preset.dimensions();
    let (mut capture, mut output, layout) = open_mock_pair(width, height);
    let byte_len = layout.byte_len();

    let ingest_ring = IngestRing::new();
    let sink_mailbox = SinkMailbox::new();

    let mut ingest_slots: [FramePacket; INGEST_RING_SLOTS] =
        std::array::from_fn(|_| FramePacket::new(byte_len));
    let mut sink_slots: [FramePacket; SINK_MAILBOX_SLOTS] =
        std::array::from_fn(|_| FramePacket::new(byte_len));

    let ingest_caps: [(usize, *const u8); INGEST_RING_SLOTS] = std::array::from_fn(|i| {
        (
            ingest_slots[i].bytes.capacity(),
            ingest_slots[i].bytes.as_ptr(),
        )
    });
    let sink_caps: [(usize, *const u8); SINK_MAILBOX_SLOTS] =
        std::array::from_fn(|i| (sink_slots[i].bytes.capacity(), sink_slots[i].bytes.as_ptr()));

    let timing_rings: [StageTimingRing; StageId::COUNT] =
        std::array::from_fn(|_| StageTimingRing::new());
    let mut histograms: [StageHistogram; StageId::COUNT] =
        std::array::from_fn(|_| StageHistogram::new());

    // Warmup cycle (frame 1) before capturing steady-state countme baseline.
    let run_one_frame = |capture: &mut MockCapture,
                         output: &mut MockOutput,
                         ingest_ring: &IngestRing,
                         sink_mailbox: &SinkMailbox,
                         ingest_slots: &mut [FramePacket; INGEST_RING_SLOTS],
                         sink_slots: &mut [FramePacket; SINK_MAILBOX_SLOTS],
                         timing_rings: &[StageTimingRing; StageId::COUNT],
                         record_timing: bool| {
        let t_cap = Instant::now();
        while let Some(unmapped) = ingest_ring.claim_unmapped() {
            ingest_ring.mark_writable(unmapped);
        }
        let cap_slot = ingest_ring
            .acquire_writable()
            .expect("writable ingest slot");
        let meta = capture
            .poll(&mut ingest_slots[cap_slot].bytes)
            .expect("poll ok")
            .expect("fixed-image frame");
        ingest_slots[cap_slot].meta = Some(meta);
        let _recycled = ingest_ring.publish_filled(cap_slot);
        if record_timing {
            timing_rings[StageId::Capture.index()].push(elapsed_ns(t_cap));
        }

        let t_comp = Instant::now();
        while let Some(_released) = sink_mailbox.drain_released() {}
        let in_slot = ingest_ring
            .take_latest_filled()
            .expect("latest filled ingest slot");
        let out_slot = sink_mailbox.claim_free().expect("free sink slot");
        let dst = &mut sink_slots[out_slot].bytes;
        dst.copy_from_slice(&ingest_slots[in_slot].bytes);
        if !config.is_passthrough() {
            // Mock composite pass: zero-alloc in-place stamp representing active layer work.
            dst[3] = 255;
        }
        sink_slots[out_slot].meta = ingest_slots[in_slot].meta;
        ingest_ring.finish_consuming(in_slot);
        let _displaced = sink_mailbox.publish(out_slot);
        if record_timing {
            timing_rings[StageId::Composite.index()].push(elapsed_ns(t_comp));
        }

        let t_out = Instant::now();
        let acq_slot = sink_mailbox.try_acquire().expect("published sink slot");
        let out_meta = sink_slots[acq_slot].meta.expect("sink meta present");
        output
            .submit(OutputFrame {
                seq: out_meta.seq,
                pts_ns: out_meta.pts_ns,
                layout: out_meta.layout,
                bytes: &sink_slots[acq_slot].bytes,
            })
            .expect("submit ok");
        sink_mailbox.release(acq_slot);
        if record_timing {
            timing_rings[StageId::Output.index()].push(elapsed_ns(t_out));
        }
    };

    // 1 warmup frame before baseline.
    run_one_frame(
        &mut capture,
        &mut output,
        &ingest_ring,
        &sink_mailbox,
        &mut ingest_slots,
        &mut sink_slots,
        &timing_rings,
        false,
    );

    let baseline = countme::get::<FramePacket>();
    assert!(
        baseline.total > 0,
        "countme must be active (`features = [\"enable\"]`)"
    );
    assert_eq!(
        baseline.live,
        INGEST_RING_SLOTS + SINK_MAILBOX_SLOTS,
        "expected exactly 7 pre-allocated FramePackets"
    );

    // 300 steady-state frames.
    for frame_idx in 1..=300u64 {
        run_one_frame(
            &mut capture,
            &mut output,
            &ingest_ring,
            &sink_mailbox,
            &mut ingest_slots,
            &mut sink_slots,
            &timing_rings,
            true,
        );
        assert_eq!(output.last_seq(), Some(FrameSeq(frame_idx + 1)));
    }

    let after = countme::get::<FramePacket>();
    assert_eq!(
        after.total - baseline.total,
        0,
        "steady-state 300-frame loop must allocate zero FramePackets"
    );
    assert_eq!(after.live, baseline.live);

    for (i, &(cap, ptr)) in ingest_caps.iter().enumerate() {
        assert_eq!(
            ingest_slots[i].bytes.capacity(),
            cap,
            "ingest slot {i} capacity changed"
        );
        assert_eq!(
            ingest_slots[i].bytes.as_ptr(),
            ptr,
            "ingest slot {i} buffer reallocated"
        );
    }
    for (i, &(cap, ptr)) in sink_caps.iter().enumerate() {
        assert_eq!(
            sink_slots[i].bytes.capacity(),
            cap,
            "sink slot {i} capacity changed"
        );
        assert_eq!(
            sink_slots[i].bytes.as_ptr(),
            ptr,
            "sink slot {i} buffer reallocated"
        );
    }

    assert_eq!(output.received_count(), 301);

    for stage in [StageId::Capture, StageId::Composite, StageId::Output] {
        let idx = stage.index();
        let drained = timing_rings[idx].drain_into(&mut histograms[idx]);
        assert_eq!(drained, 300);
        let summary = histograms[idx].summary().expect("stage summary present");
        assert_eq!(summary.count, 300);
        println!(
            "non-gate (M0 synthetic) {stage:?}: count={} median_ns={} p95_ns={}",
            summary.count, summary.median_ns, summary.p95_ns
        );
    }
}

#[test]
fn stalled_sink_no_deadlock_300_frames() {
    let config = test_pipeline_config();
    let (width, height) = config.output_preset.dimensions();
    let (mut capture, mut output, layout) = open_mock_pair(width, height);
    let byte_len = layout.byte_len();

    let ingest_ring = IngestRing::new();
    let sink_mailbox = SinkMailbox::new();

    let mut ingest_buffers: [Vec<u8>; INGEST_RING_SLOTS] =
        std::array::from_fn(|_| vec![0u8; byte_len]);
    let mut ingest_meta: [Option<CapturedMeta>; INGEST_RING_SLOTS] = [None; INGEST_RING_SLOTS];

    let mut sink_buffers: [Vec<u8>; SINK_MAILBOX_SLOTS] =
        std::array::from_fn(|_| vec![0u8; byte_len]);
    let mut sink_meta: [Option<CapturedMeta>; SINK_MAILBOX_SLOTS] = [None; SINK_MAILBOX_SLOTS];

    // Prime 1 frame and let Output acquire + hold `stalled_slot` indefinitely.
    let s0 = ingest_ring.claim_unmapped().unwrap();
    ingest_ring.mark_writable(s0);
    let meta0 = capture.poll(&mut ingest_buffers[s0]).unwrap().unwrap();
    ingest_meta[s0] = Some(meta0);
    ingest_ring.publish_filled(s0);

    let in0 = ingest_ring.take_latest_filled().unwrap();
    let out0 = sink_mailbox.claim_free().unwrap();
    sink_buffers[out0].copy_from_slice(&ingest_buffers[in0]);
    sink_meta[out0] = ingest_meta[in0];
    ingest_ring.finish_consuming(in0);
    assert_eq!(sink_mailbox.publish(out0), None);

    let stalled_slot = sink_mailbox.try_acquire().expect("output acquires slot 0");
    assert_eq!(stalled_slot, out0);

    // Cycle 300 frames while `stalled_slot` remains Acquired and Output never drains.
    for frame_idx in 1..=300u64 {
        while let Some(unmapped) = ingest_ring.claim_unmapped() {
            ingest_ring.mark_writable(unmapped);
        }
        let cap_slot = ingest_ring
            .acquire_writable()
            .expect("ingest slot available");
        let meta = capture
            .poll(&mut ingest_buffers[cap_slot])
            .expect("poll ok")
            .expect("frame present");
        assert_eq!(meta.seq, FrameSeq(frame_idx + 1));
        ingest_meta[cap_slot] = Some(meta);
        let _ = ingest_ring.publish_filled(cap_slot);

        while let Some(_released) = sink_mailbox.drain_released() {}
        let in_slot = ingest_ring.take_latest_filled().expect("filled slot");
        let out_slot = sink_mailbox
            .claim_free()
            .expect("remaining 3 sink slots must never deadlock");
        assert_ne!(out_slot, stalled_slot);

        sink_buffers[out_slot].copy_from_slice(&ingest_buffers[in_slot]);
        sink_meta[out_slot] = ingest_meta[in_slot];
        ingest_ring.finish_consuming(in_slot);

        if let Some(displaced) = sink_mailbox.publish(out_slot) {
            assert_ne!(displaced, stalled_slot);
        }
    }

    // Output finally unblocks, submits the held frame, and releases `stalled_slot`.
    let held_meta = sink_meta[stalled_slot].expect("stalled meta intact");
    assert_eq!(held_meta.seq, FrameSeq(1));
    output
        .submit(OutputFrame {
            seq: held_meta.seq,
            pts_ns: held_meta.pts_ns,
            layout: held_meta.layout,
            bytes: &sink_buffers[stalled_slot],
        })
        .expect("submit held frame");
    sink_mailbox.release(stalled_slot);
    assert_eq!(sink_mailbox.drain_released(), Some(stalled_slot));
    assert_eq!(output.received_count(), 1);
}
