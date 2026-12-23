//! Named M-C1 exit test (`06-roadmap.md` §3, `spec.md` §8):
//! - CPU-EP (`Xnnpack`/`Cpu`) clamps input preset to `M256` (`256x256`).
//! - 0 ms AI when matting capability is disabled.
//! - Reports CPU-EP cadence separately against the `<= 50 ms` (`>= 20 Hz`) ceiling.

use std::time::Instant;

use greencam_ai::adapters::MockMattingModel;
use greencam_ai::channel::{ai_channel_bus, capability_bit};
use greencam_ai::scheduler::{CapabilityScheduler, MattingRunner, CPU_TARGET_INTERVAL};
use greencam_core::{CapabilityId, EpName, FrameSeq, ModelInputFrame, ModelInputPreset};

#[test]
fn cpu_ep_clamps_m512_to_m256_and_meets_20hz_mock_cadence() {
    let side = ModelInputPreset::M256.side_px();
    let mask_bytes = (side * side) as usize;

    let mut scheduler = CapabilityScheduler::new();
    let mock = MockMattingModel::new(side, side).with_ep(EpName::Xnnpack);
    scheduler.install_runner(Box::new(MattingRunner::new(
        Box::new(mock),
        EpName::Xnnpack,
        mask_bytes,
    )));

    assert!(scheduler.is_cpu_clamped(CapabilityId::Matting));
    assert_eq!(
        scheduler.effective_input_preset(ModelInputPreset::M512, CapabilityId::Matting),
        ModelInputPreset::M256
    );

    let (mut producers, _bus) = ai_channel_bus(mask_bytes);
    let frame = ModelInputFrame {
        rgb8: vec![64u8; (side * side * 3) as usize],
        width: side,
        height: side,
        seq: FrameSeq(1),
        pts_ns: 0,
        ..ModelInputFrame::default()
    };

    // Disabled matting runs 0 frames.
    let mut executed = 0usize;
    scheduler.run_active_with(0, &frame, &mut producers, Instant::now(), |_, _| {
        executed += 1;
    });
    assert_eq!(executed, 0);

    // Active CPU-EP mock runs cleanly under the 50 ms/frame (20 Hz) ceiling.
    let start = Instant::now();
    let frames = 20u64;
    let mask = capability_bit(CapabilityId::Matting);
    for seq in 1..=frames {
        let now = Instant::now();
        scheduler.run_active_with(mask, &frame, &mut producers, now, |_, res| {
            let sample = res.expect("mock cpu inference failed");
            assert_eq!(sample.ep, EpName::Xnnpack);
            executed += 1;
        });
        assert!(seq >= 1);
    }
    let avg_frame = start.elapsed() / frames as u32;
    assert_eq!(executed, frames as usize);
    assert!(
        avg_frame <= CPU_TARGET_INTERVAL,
        "CPU-EP average frame {avg_frame:?} exceeded 50 ms ceiling"
    );
}
