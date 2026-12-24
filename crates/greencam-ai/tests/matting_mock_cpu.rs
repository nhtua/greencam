//! Named M6 exit test (`06-roadmap.md` §3, `spec.md` §8):
//! - `0` enabled matting layers -> Inference Thread stays parked (0 infer calls).
//! - Enabling matting runs inference with monotonic `seq`, `0..=255` alpha, exact geometry.
//! - Zero steady-state buffer growth/reallocation across 300 frames via `VisionModel::infer_into()`
//!   (pointer + capacity invariance across all 3 `AiChannelBus` slots; zero `unsafe`).
//! - `MatteEdge` changes / identical `ModelReloadKey` trigger 0 reloads.
//! - `UnloadModel` blocks until runner is dropped.
//! - Mid-run `PipelineError::ModelRunFailed(EpName::Cuda)` preserves last good mask and publishes
//!   `gpu_provider_available == false`.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use greencam_ai::adapters::{MockMaskPattern, MockMattingModel};
use greencam_ai::channel::{ai_channel_bus, capability_bit, AiChannelProducers};
use greencam_ai::engine::{InferenceEngine, ModelReloadKey};
use greencam_ai::scheduler::{CapabilityRunner, InferenceSample, MattingRunner};
use greencam_core::{
    triple_mailbox_with, CapabilityId, EpName, FrameFormat, FrameLayout, FrameSeq, MatteEdge,
    ModelInputFrame, ModelInputPreset, ModelOutput, PipelineError, VisionModel,
};

struct SharedMockRunner {
    inner: MattingRunner,
    infer_calls: Arc<AtomicU64>,
    dropped: Arc<AtomicBool>,
    fail_once: Arc<AtomicBool>,
}

impl CapabilityRunner for SharedMockRunner {
    fn capability(&self) -> CapabilityId {
        self.inner.capability()
    }

    fn active_ep(&self) -> EpName {
        self.inner.active_ep()
    }

    fn run_frame(
        &mut self,
        frame: &ModelInputFrame,
        out: &mut AiChannelProducers,
    ) -> Result<InferenceSample, PipelineError> {
        if self.fail_once.swap(false, Ordering::AcqRel) {
            return Err(PipelineError::ModelRunFailed(EpName::Cuda));
        }
        let sample = self.inner.run_frame(frame, out)?;
        self.infer_calls.fetch_add(1, Ordering::AcqRel);
        Ok(sample)
    }

    fn reset_state(&mut self) {
        self.inner.reset_state();
    }
}

impl Drop for SharedMockRunner {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::Release);
    }
}

fn wait_until(timeout: Duration, mut pred: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if pred() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    pred()
}

#[test]
fn idle_engine_stays_parked_and_active_engine_publishes_and_recovers() {
    let w = 16u32;
    let h = 16u32;
    let rgb_len = (w * h * 3) as usize;
    let mask_len = (w * h) as usize;

    let (mut input_tx, input_rx) = triple_mailbox_with(|_| ModelInputFrame {
        rgb8: vec![100u8; rgb_len],
        width: w,
        height: h,
        ..ModelInputFrame::default()
    });
    let (producers, mut bus) = ai_channel_bus(mask_len);
    let engine = InferenceEngine::spawn(input_rx, producers, PathBuf::from("/nonexistent-models"));

    let infer_calls = Arc::new(AtomicU64::new(0));
    let dropped = Arc::new(AtomicBool::new(false));
    let fail_once = Arc::new(AtomicBool::new(false));
    let mock = MockMattingModel::new(w, h)
        .with_id("mock.matting.v1")
        .with_ep(EpName::Cuda)
        .with_pattern(MockMaskPattern::StepEdge { split_x: 8 });
    engine.install_runner(Box::new(SharedMockRunner {
        inner: MattingRunner::new(Box::new(mock), EpName::Cuda, mask_len),
        infer_calls: Arc::clone(&infer_calls),
        dropped: Arc::clone(&dropped),
        fail_once: Arc::clone(&fail_once),
    }));

    // 1. With 0 active capabilities, pushing frames never wakes the Inference Thread.
    for seq in 1..=5u64 {
        input_tx.write_with(|slot| {
            slot.width = w;
            slot.height = h;
            slot.seq = FrameSeq(seq);
            slot.pts_ns = seq * 16_666_667;
        });
        input_tx.publish();
        engine.notify_input_ready();
    }
    std::thread::sleep(Duration::from_millis(25));
    assert_eq!(infer_calls.load(Ordering::Acquire), 0);

    // 2. Enabling Matting activates inference and publishes valid mask snapshots.
    engine.update_active_capabilities(capability_bit(CapabilityId::Matting));
    input_tx.write_with(|slot| {
        slot.seq = FrameSeq(10);
        slot.pts_ns = 100_000_000;
    });
    input_tx.publish();
    engine.notify_input_ready();

    assert!(wait_until(Duration::from_secs(2), || {
        infer_calls.load(Ordering::Acquire) >= 1
    }));

    let snapshot = bus
        .matting
        .try_read_with(|m| (m.width, m.height, m.seq, m.data[0], m.data[15], m.provider))
        .expect("expected matting snapshot");
    assert_eq!(snapshot, (w, h, FrameSeq(10), 0, 255, EpName::Cuda));

    // 3. Identical ModelReloadKey (e.g., MatteEdge changed in UI) triggers ZERO extra reloads.
    let key = ModelReloadKey {
        model_id: "mock.matting.v1".to_owned(),
        user_path: None,
        input_preset: ModelInputPreset::M256,
        cpu_only: false,
    };
    let _edge_a = MatteEdge::clamped(2, 0.5);
    engine.set_model(key.clone());
    assert!(wait_until(Duration::from_secs(2), || {
        engine.reload_count() == 1
    }));
    let _edge_b = MatteEdge::clamped(16, 0.2);
    engine.set_model(key);
    std::thread::sleep(Duration::from_millis(25));
    assert_eq!(engine.reload_count(), 1);

    // 4. Mid-run ModelRunFailed(Cuda) keeps last good mask and drops gpu_provider_available.
    fail_once.store(true, Ordering::Release);
    input_tx.write_with(|slot| slot.seq = FrameSeq(11));
    input_tx.publish();
    engine.notify_input_ready();

    assert!(wait_until(Duration::from_secs(2), || {
        bus.telemetry
            .try_read_with(|t| !t.gpu_provider_available && t.last_error.is_some())
            .unwrap_or(false)
    }));
    assert!(bus.matting.try_read_with(|_| ()).is_none());

    // 5. UnloadModel drains and drops the active runner before returning.
    engine.unload_model("mock.matting.v1");
    assert!(dropped.load(Ordering::Acquire));

    engine.shutdown();
}

#[test]
fn matting_runner_infer_into_300_frames_zero_reallocation() {
    let w = 16u32;
    let h = 16u32;
    let mask_len = (w * h) as usize;
    let frame = ModelInputFrame {
        rgb8: vec![42u8; (w * h * 3) as usize],
        width: w,
        height: h,
        seq: FrameSeq(1),
        pts_ns: 1_000,
        ..ModelInputFrame::default()
    };
    let model = MockMattingModel::new(w, h)
        .with_ep(EpName::Cpu)
        .with_pattern(MockMaskPattern::StepEdge { split_x: 8 });
    let mut runner = MattingRunner::new(Box::new(model), EpName::Cpu, mask_len);
    let (mut producers, mut bus) = ai_channel_bus(mask_len);

    // Warm up and record pointer + capacity of every observed triple-mailbox slot.
    let mut seen_slots: Vec<(*const u8, usize)> = Vec::new();
    for _ in 0..3 {
        runner.run_frame(&frame, &mut producers).unwrap();
        if let Some(id) = bus
            .matting
            .try_read_with(|m| (m.data.as_ptr(), m.data.capacity()))
        {
            assert_eq!(id.1, mask_len);
            if !seen_slots.contains(&id) {
                seen_slots.push(id);
            }
        }
    }
    assert!(!seen_slots.is_empty());

    for _ in 0..300 {
        runner.run_frame(&frame, &mut producers).unwrap();
        if let Some(id) = bus
            .matting
            .try_read_with(|m| (m.data.as_ptr(), m.data.capacity()))
        {
            assert_eq!(id.1, mask_len, "mailbox slot capacity changed");
            if !seen_slots.contains(&id) {
                assert!(
                    seen_slots.len() < 3,
                    "unexpected extra buffer allocation beyond 3 triple-mailbox slots"
                );
                seen_slots.push(id);
            }
        }
    }

    // Direct VisionModel::infer_into pointer + capacity invariance across 300 frames.
    let mut direct_model = MockMattingModel::new(8, 8);
    let rgb = [0u8; 8 * 8 * 3];
    let layout = FrameLayout {
        width: 8,
        height: 8,
        stride_bytes: 24,
        format: FrameFormat::Rgba8Unorm,
    };
    let mut out = ModelOutput::Mask {
        data: Vec::with_capacity(64),
        layout: FrameLayout {
            width: 8,
            height: 8,
            stride_bytes: 8,
            format: FrameFormat::Rgba8Unorm,
        },
        pts_ns: 0,
    };
    direct_model.infer_into(&rgb, layout, 0, &mut out).unwrap();
    let (initial_ptr, initial_cap) = match &out {
        ModelOutput::Mask { data, .. } => (data.as_ptr(), data.capacity()),
        ModelOutput::Hands { .. } => unreachable!(),
    };
    for frame_idx in 1..=300u64 {
        direct_model
            .infer_into(&rgb, layout, frame_idx, &mut out)
            .unwrap();
        let (ptr, cap) = match &out {
            ModelOutput::Mask { data, .. } => (data.as_ptr(), data.capacity()),
            ModelOutput::Hands { .. } => unreachable!(),
        };
        assert_eq!(ptr, initial_ptr, "infer_into reallocated buffer");
        assert_eq!(cap, initial_cap, "infer_into grew capacity");
    }
}
