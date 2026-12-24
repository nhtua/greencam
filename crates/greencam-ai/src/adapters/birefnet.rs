//! `BiRefNet-lite` (`matting.birefnet_lite.v1`, MIT) adapter: `512x512` `NCHW`, ImageNet norm,
//! stateless with motion-adaptive temporal EMA.

use greencam_core::{
    CapabilityId, EpName, FrameLayout, ModelOutput, PipelineError, TensorSpec, VisionModel,
};
use ort::environment::Environment;

use super::{ModelAdapter, ModelConfig, StatelessMattingAdapter};
use crate::preprocess::NormSpec;

/// Registry identifier for `BiRefNet-lite` (MIT).
pub const BIREFNET_MODEL_ID: &str = "matting.birefnet_lite.v1";
/// Default square input dimension for `BiRefNet-lite`.
pub const BIREFNET_DEFAULT_SIDE: u32 = 512;

/// `BiRefNet-lite` matting adapter backed by [`StatelessMattingAdapter`].
pub struct BiRefNetAdapter(StatelessMattingAdapter);

impl ModelAdapter for BiRefNetAdapter {
    fn load(env: &Environment, cfg: &ModelConfig) -> Result<Self, PipelineError> {
        let side = cfg.input_preset.side_px().max(BIREFNET_DEFAULT_SIDE);
        StatelessMattingAdapter::load_with_spec(env, cfg, side, true, NormSpec::ImageNet, true)
            .map(Self)
    }

    fn active_ep(&self) -> EpName {
        self.0.active_ep()
    }
}

impl VisionModel for BiRefNetAdapter {
    fn id(&self) -> &str {
        self.0.id()
    }

    fn capability(&self) -> CapabilityId {
        CapabilityId::Matting
    }

    fn input_spec(&self) -> TensorSpec {
        self.0.input_spec()
    }

    fn infer(
        &mut self,
        input: &[u8],
        layout: FrameLayout,
        pts_ns: u64,
    ) -> Result<ModelOutput, PipelineError> {
        self.0.infer(input, layout, pts_ns)
    }

    fn infer_into(
        &mut self,
        input: &[u8],
        layout: FrameLayout,
        pts_ns: u64,
        out: &mut ModelOutput,
    ) -> Result<(), PipelineError> {
        self.0.infer_into_mask(input, layout, pts_ns, out)
    }

    fn reset_state(&mut self) {
        self.0.reset_state();
    }
}
