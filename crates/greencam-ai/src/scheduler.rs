//! Demand-driven `CapabilityScheduler` and independent cadence controller (`AM-28`, `AM-31`).

use std::time::{Duration, Instant};

use greencam_core::{
    CapabilityId, EpName, FrameFormat, FrameLayout, MaskFormat, ModelInputFrame, ModelInputPreset,
    ModelOutput, PipelineError, VisionModel,
};

use crate::channel::{capability_mask_contains, AiChannelProducers};
use crate::ep::is_cpu_ep;
use crate::silhouette::SilhouetteExtractor;

/// GPU-EP decouple threshold (`02` §5, §7: `> 8.0 ms` decouples to `<= 30 Hz`).
pub const GPU_DECOUPLE_THRESHOLD_NS: u64 = 8_000_000;
/// Decoupled GPU-EP cadence interval (`30 Hz`).
pub const GPU_DECOUPLE_INTERVAL: Duration = Duration::from_nanos(33_333_333);
/// Target CPU-EP cadence ceiling (`20 Hz` / `50 ms`, `M-C1`).
pub const CPU_TARGET_INTERVAL: Duration = Duration::from_nanos(50_000_000);

/// Timing and metadata emitted by one [`CapabilityRunner::run_frame`] execution.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InferenceSample {
    pub capability: CapabilityId,
    pub ep: EpName,
    pub preprocess_ns: u64,
    pub inference_ns: u64,
    pub postprocess_ns: u64,
    pub is_warmup: bool,
    pub mask_seq: u64,
}

/// Internal per-capability runner abstraction registered with [`CapabilityScheduler`].
pub trait CapabilityRunner: Send {
    fn capability(&self) -> CapabilityId;
    fn active_ep(&self) -> EpName;
    /// Returns the model's native `(width, height)` input resolution when known.
    fn input_size(&self) -> Option<(u32, u32)> {
        None
    }
    fn run_frame(
        &mut self,
        frame: &ModelInputFrame,
        out: &mut AiChannelProducers,
    ) -> Result<InferenceSample, PipelineError>;
    fn reset_state(&mut self);
}

/// [`CapabilityRunner`] implementation for `CapabilityId::Matting`.
///
/// Reuses a pre-allocated [`ModelOutput::Mask`] scratch buffer via [`VisionModel::infer_into`]
/// so steady-state inference performs zero heap allocations.
pub struct MattingRunner {
    model: Box<dyn VisionModel>,
    active_ep: EpName,
    scratch_out: ModelOutput,
    silhouette: SilhouetteExtractor,
    warmup_done: bool,
}

impl MattingRunner {
    /// Creates a matting runner pre-sizing its output scratch buffer to `max_mask_bytes`.
    pub fn new(model: Box<dyn VisionModel>, active_ep: EpName, max_mask_bytes: usize) -> Self {
        let spec = model.input_spec();
        Self {
            model,
            active_ep,
            scratch_out: ModelOutput::Mask {
                data: Vec::with_capacity(max_mask_bytes),
                layout: FrameLayout {
                    width: spec.width,
                    height: spec.height,
                    stride_bytes: spec.width,
                    format: FrameFormat::Rgba8Unorm,
                },
                pts_ns: 0,
            },
            silhouette: SilhouetteExtractor::new(),
            warmup_done: false,
        }
    }

    /// Returns a reference to the underlying model's identifier.
    pub fn model_id(&self) -> &str {
        self.model.id()
    }
}

impl CapabilityRunner for MattingRunner {
    fn capability(&self) -> CapabilityId {
        CapabilityId::Matting
    }

    fn active_ep(&self) -> EpName {
        self.active_ep
    }

    fn input_size(&self) -> Option<(u32, u32)> {
        let spec = self.model.input_spec();
        (spec.width > 0 && spec.height > 0).then_some((spec.width, spec.height))
    }

    fn run_frame(
        &mut self,
        frame: &ModelInputFrame,
        out: &mut AiChannelProducers,
    ) -> Result<InferenceSample, PipelineError> {
        let layout = FrameLayout {
            width: frame.width,
            height: frame.height,
            stride_bytes: frame.width.saturating_mul(3),
            format: FrameFormat::Rgba8Unorm,
        };

        let t0 = Instant::now();
        self.model
            .infer_into(&frame.rgb8, layout, frame.pts_ns, &mut self.scratch_out)?;
        let t1 = Instant::now();

        let (mask_bytes, out_layout) = match &self.scratch_out {
            ModelOutput::Mask { data, layout, .. } => (data.as_slice(), *layout),
            ModelOutput::Hands { .. } => {
                return Err(PipelineError::ModelRunFailed(self.active_ep));
            }
        };

        let pixels = out_layout.width as usize * out_layout.height as usize;
        let format = if mask_bytes.len() == pixels.saturating_mul(4) {
            MaskFormat::FgrAlphaRgba8
        } else {
            MaskFormat::AlphaR8
        };

        out.matting.write_with(|slot| {
            slot.data.clear();
            slot.data.extend_from_slice(mask_bytes);
            slot.width = out_layout.width;
            slot.height = out_layout.height;
            slot.format = format;
            slot.uv_rect = frame.uv_rect;
            slot.seq = frame.seq;
            slot.pts_ns = frame.pts_ns;
            slot.provider = self.active_ep;
        });
        out.matting.publish();

        out.silhouette.write_with(|slot| {
            self.silhouette.extract_into(
                mask_bytes,
                out_layout.width,
                out_layout.height,
                format,
                frame.uv_rect,
                frame.pts_ns,
                slot,
            );
        });
        out.silhouette.publish();

        let t2 = Instant::now();
        let inference_ns = saturating_duration_ns(t1.duration_since(t0));
        let postprocess_ns = saturating_duration_ns(t2.duration_since(t1));
        let is_warmup = !self.warmup_done;
        self.warmup_done = true;

        if !is_warmup {
            out.stages
                .inference
                .push(u32::try_from(inference_ns).unwrap_or(u32::MAX));
            out.stages
                .postprocess
                .push(u32::try_from(postprocess_ns).unwrap_or(u32::MAX));
        }

        Ok(InferenceSample {
            capability: CapabilityId::Matting,
            ep: self.active_ep,
            preprocess_ns: 0,
            inference_ns,
            postprocess_ns,
            is_warmup,
            mask_seq: frame.seq.raw(),
        })
    }

    fn reset_state(&mut self) {
        self.model.reset_state();
        self.silhouette.reset();
    }
}

#[inline]
fn saturating_duration_ns(d: Duration) -> u64 {
    u64::try_from(d.as_nanos()).unwrap_or(u64::MAX)
}

const CAPABILITY_ORDER: [CapabilityId; 4] = [
    CapabilityId::Matting,
    CapabilityId::Hands,
    CapabilityId::Face,
    CapabilityId::Pose,
];

/// Schedules independent capability runners (`Matting` live in M6; `Hands`/`Face`/`Pose` ready).
pub struct CapabilityScheduler {
    slots: [Option<Box<dyn CapabilityRunner>>; 4],
    last_run: [Option<Instant>; 4],
    decoupled_30hz: [bool; 4],
    cpu_clamped: [bool; 4],
}

impl Default for CapabilityScheduler {
    fn default() -> Self {
        Self::new()
    }
}

impl CapabilityScheduler {
    /// Creates an empty scheduler with all four capability slots vacant.
    pub fn new() -> Self {
        Self {
            slots: [None, None, None, None],
            last_run: [None; 4],
            decoupled_30hz: [false; 4],
            cpu_clamped: [false; 4],
        }
    }

    /// Installs or replaces the runner for `runner.capability()`.
    pub fn install_runner(&mut self, runner: Box<dyn CapabilityRunner>) {
        let idx = runner.capability() as usize;
        self.cpu_clamped[idx] = is_cpu_ep(runner.active_ep());
        self.decoupled_30hz[idx] = false;
        self.last_run[idx] = None;
        self.slots[idx] = Some(runner);
    }

    /// Removes and returns the runner currently bound to `cap`.
    pub fn remove_runner(&mut self, cap: CapabilityId) -> Option<Box<dyn CapabilityRunner>> {
        let idx = cap as usize;
        self.last_run[idx] = None;
        self.decoupled_30hz[idx] = false;
        self.cpu_clamped[idx] = false;
        self.slots[idx].take()
    }

    /// Returns a shared reference to the runner bound to `cap`, if any.
    pub fn runner(&self, cap: CapabilityId) -> Option<&dyn CapabilityRunner> {
        self.slots[cap as usize].as_deref()
    }

    /// Resets internal temporal/recurrent state on every installed runner.
    pub fn reset_all(&mut self) {
        for slot in self.slots.iter_mut().flatten() {
            slot.reset_state();
        }
    }

    /// Returns `true` when `cap` is automatically decoupled to `<= 30 Hz` (`> 8 ms` GPU-EP).
    pub fn is_decoupled(&self, cap: CapabilityId) -> bool {
        self.decoupled_30hz[cap as usize]
    }

    /// Returns `true` when `cap` runs on a CPU EP (`Xnnpack`/`Cpu`) and clamps input to `M256`.
    pub fn is_cpu_clamped(&self, cap: CapabilityId) -> bool {
        self.cpu_clamped[cap as usize]
    }

    /// Clamps `requested` to [`ModelInputPreset::M256`] whenever `cap` is on a CPU EP (`M-C1`).
    pub fn effective_input_preset(
        &self,
        requested: ModelInputPreset,
        cap: CapabilityId,
    ) -> ModelInputPreset {
        if self.cpu_clamped[cap as usize] {
            ModelInputPreset::M256
        } else {
            requested
        }
    }

    /// Determines whether `cap` is eligible to run at `now` under current cadence policy.
    pub fn should_run(&self, cap: CapabilityId, now: Instant) -> bool {
        let idx = cap as usize;
        if self.slots[idx].is_none() {
            return false;
        }
        let Some(last) = self.last_run[idx] else {
            return true;
        };
        if !self.cpu_clamped[idx] && self.decoupled_30hz[idx] {
            now.duration_since(last) >= GPU_DECOUPLE_INTERVAL
        } else {
            true
        }
    }

    /// Runs every active, installed, and cadence-eligible capability without allocating.
    pub fn run_active_with(
        &mut self,
        active_mask: u32,
        frame: &ModelInputFrame,
        out: &mut AiChannelProducers,
        now: Instant,
        mut on_result: impl FnMut(CapabilityId, Result<InferenceSample, PipelineError>),
    ) {
        if active_mask == 0 {
            return;
        }
        for cap in CAPABILITY_ORDER {
            if !capability_mask_contains(active_mask, cap) {
                continue;
            }
            if !self.should_run(cap, now) {
                continue;
            }
            let idx = cap as usize;
            let Some(runner) = self.slots[idx].as_mut() else {
                continue;
            };
            let result = runner.run_frame(frame, out);
            self.last_run[idx] = Some(now);
            if let Ok(sample) = result {
                let on_cpu = is_cpu_ep(sample.ep);
                self.cpu_clamped[idx] = on_cpu;
                if !sample.is_warmup && !on_cpu {
                    self.decoupled_30hz[idx] = sample.inference_ns > GPU_DECOUPLE_THRESHOLD_NS;
                }
            }
            on_result(cap, result);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::MockMattingModel;
    use crate::channel::{ai_channel_bus, capability_bit};

    #[test]
    fn cpu_ep_clamps_input_preset_to_m256() {
        let mut scheduler = CapabilityScheduler::new();
        let runner = MattingRunner::new(
            Box::new(MockMattingModel::new(256, 256)),
            EpName::Cpu,
            65_536,
        );
        scheduler.install_runner(Box::new(runner));
        assert!(scheduler.is_cpu_clamped(CapabilityId::Matting));
        assert_eq!(
            scheduler.effective_input_preset(ModelInputPreset::M512, CapabilityId::Matting),
            ModelInputPreset::M256
        );
    }

    #[test]
    fn gpu_ep_preserves_m512_and_skips_inactive_capabilities() {
        let mut scheduler = CapabilityScheduler::new();
        let runner = MattingRunner::new(Box::new(MockMattingModel::new(4, 4)), EpName::Cuda, 64);
        scheduler.install_runner(Box::new(runner));
        assert!(!scheduler.is_cpu_clamped(CapabilityId::Matting));
        assert_eq!(
            scheduler.effective_input_preset(ModelInputPreset::M512, CapabilityId::Matting),
            ModelInputPreset::M512
        );

        let (mut tx, mut rx) = ai_channel_bus(64);
        let frame = ModelInputFrame {
            rgb8: vec![0u8; 4 * 4 * 3],
            width: 4,
            height: 4,
            ..ModelInputFrame::default()
        };
        let mut ran = 0;
        scheduler.run_active_with(0, &frame, &mut tx, Instant::now(), |_, _| ran += 1);
        assert_eq!(ran, 0);
        assert_eq!(rx.silhouette.try_read_with(|_| ()), None);

        scheduler.run_active_with(
            capability_bit(CapabilityId::Matting),
            &frame,
            &mut tx,
            Instant::now(),
            |_, res| {
                assert!(res.is_ok());
                ran += 1;
            },
        );
        assert_eq!(ran, 1);
        assert_eq!(rx.silhouette.try_read_with(|s| s.summary.valid), Some(1));
    }

    #[test]
    fn saturating_duration_ns_does_not_clip_at_u32_max() {
        assert_eq!(
            saturating_duration_ns(Duration::from_secs(10)),
            10_000_000_000u64
        );
    }
}
