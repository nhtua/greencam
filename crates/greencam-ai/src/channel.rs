//! `AiChannelBus` typed pipeline channels and `AiTelemetrySnapshot` (`AM-29`, `AM-31`).

use std::sync::Arc;

use greencam_core::{
    triple_mailbox, triple_mailbox_with, CapabilityId, EpName, FaceChannelFrame, GestureFlags,
    MatteChannelFrame, PoseChannelFrame, SilhouetteFrame, StageTimingRing, TrackingFrame,
    TripleConsumer, TripleProducer,
};

/// Returns the single-bit mask corresponding to `cap`.
#[inline]
pub const fn capability_bit(cap: CapabilityId) -> u32 {
    1u32 << (cap as u32)
}

/// Returns `true` if `cap`'s bit is set inside `mask`.
#[inline]
pub const fn capability_mask_contains(mask: u32, cap: CapabilityId) -> bool {
    (mask & capability_bit(cap)) != 0
}

/// Shared SPSC timing rings published by the Inference Thread and drained by UI diagnostics.
#[derive(Clone, Debug)]
pub struct AiStageRings {
    pub preprocess: Arc<StageTimingRing>,
    pub inference: Arc<StageTimingRing>,
    pub postprocess: Arc<StageTimingRing>,
}

impl Default for AiStageRings {
    fn default() -> Self {
        Self {
            preprocess: Arc::new(StageTimingRing::new()),
            inference: Arc::new(StageTimingRing::new()),
            postprocess: Arc::new(StageTimingRing::new()),
        }
    }
}

/// Latest telemetry snapshot published from `InferenceEngine` to UI diagnostics (`AM-28`).
#[derive(Clone, Debug, PartialEq)]
pub struct AiTelemetrySnapshot {
    pub active_ep: EpName,
    pub gpu_provider_available: bool,
    pub cpu_ep_clamped: bool,
    pub active_capabilities: u32,
    pub active_model_id: String,
    pub active_model_input_size: Option<(u32, u32)>,
    pub model_loading: bool,
    pub warmup_ms: Option<f32>,
    pub mask_seq_lag: u64,
    pub decoupled_30hz: bool,
    pub last_error: Option<String>,
    pub infer_count: u64,
    pub last_inference_ns: u64,
}

impl Default for AiTelemetrySnapshot {
    fn default() -> Self {
        Self {
            active_ep: EpName::Cpu,
            gpu_provider_available: false,
            cpu_ep_clamped: false,
            active_capabilities: 0,
            active_model_id: String::new(),
            active_model_input_size: None,
            model_loading: false,
            warmup_ms: None,
            mask_seq_lag: 0,
            decoupled_30hz: false,
            last_error: None,
            infer_count: 0,
            last_inference_ns: 0,
        }
    }
}

/// Producer-side endpoints owned by the dedicated `InferenceEngine` worker thread.
pub struct AiChannelProducers {
    pub matting: TripleProducer<MatteChannelFrame>,
    pub silhouette: TripleProducer<SilhouetteFrame>,
    pub hands: TripleProducer<TrackingFrame>,
    pub face: TripleProducer<FaceChannelFrame>,
    pub pose: TripleProducer<PoseChannelFrame>,
    pub telemetry: TripleProducer<AiTelemetrySnapshot>,
    pub stages: AiStageRings,
}

/// Consumer-side endpoints read lock-free by the Render Thread and Control Thread / `PluginHost`.
pub struct AiChannelBus {
    pub matting: TripleConsumer<MatteChannelFrame>,
    pub silhouette: TripleConsumer<SilhouetteFrame>,
    pub hands: TripleConsumer<TrackingFrame>,
    pub face: TripleConsumer<FaceChannelFrame>,
    pub pose: TripleConsumer<PoseChannelFrame>,
    pub telemetry: TripleConsumer<AiTelemetrySnapshot>,
    pub stages: AiStageRings,
}

/// Creates paired `(AiChannelProducers, AiChannelBus)` with all three `MatteChannelFrame` slots
/// pre-allocated to `max_mask_bytes` for zero-allocation steady-state publishing.
pub fn ai_channel_bus(max_mask_bytes: usize) -> (AiChannelProducers, AiChannelBus) {
    let (matting_tx, matting_rx) = triple_mailbox_with(|_| MatteChannelFrame {
        data: Vec::with_capacity(max_mask_bytes),
        ..MatteChannelFrame::default()
    });
    let (silhouette_tx, silhouette_rx) = triple_mailbox::<SilhouetteFrame>();
    let (hands_tx, hands_rx) = triple_mailbox_with(|_| TrackingFrame {
        hands: [None, None],
        gestures: GestureFlags::NONE,
        pts_ns: 0,
        provider: EpName::Cpu,
    });
    let (face_tx, face_rx) = triple_mailbox::<FaceChannelFrame>();
    let (pose_tx, pose_rx) = triple_mailbox::<PoseChannelFrame>();
    let (telemetry_tx, telemetry_rx) = triple_mailbox::<AiTelemetrySnapshot>();
    let stages = AiStageRings::default();

    (
        AiChannelProducers {
            matting: matting_tx,
            silhouette: silhouette_tx,
            hands: hands_tx,
            face: face_tx,
            pose: pose_tx,
            telemetry: telemetry_tx,
            stages: stages.clone(),
        },
        AiChannelBus {
            matting: matting_rx,
            silhouette: silhouette_rx,
            hands: hands_rx,
            face: face_rx,
            pose: pose_rx,
            telemetry: telemetry_rx,
            stages,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capability_bitmask_helpers_cover_all_four_capabilities() {
        let mask = capability_bit(CapabilityId::Matting) | capability_bit(CapabilityId::Pose);
        assert!(capability_mask_contains(mask, CapabilityId::Matting));
        assert!(!capability_mask_contains(mask, CapabilityId::Hands));
        assert!(!capability_mask_contains(mask, CapabilityId::Face));
        assert!(capability_mask_contains(mask, CapabilityId::Pose));
    }

    #[test]
    fn ai_channel_bus_preallocates_matting_slots_and_transfers_snapshots() {
        let (mut tx, mut rx) = ai_channel_bus(64);
        tx.matting.write_with(|slot| {
            assert_eq!(slot.data.capacity(), 64);
            slot.data.clear();
            slot.data.extend_from_slice(&[1, 2, 3, 4]);
            slot.width = 2;
            slot.height = 2;
            slot.provider = EpName::Xnnpack;
        });
        tx.matting.publish();

        let got = rx.matting.try_read_with(|slot| {
            (
                slot.data.clone(),
                slot.width,
                slot.height,
                slot.provider,
                slot.data.capacity(),
            )
        });
        assert_eq!(got, Some((vec![1, 2, 3, 4], 2, 2, EpName::Xnnpack, 64)));
    }
}
