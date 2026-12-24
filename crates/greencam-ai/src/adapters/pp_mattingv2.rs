//! `PP-MattingV2-STDC1` (`matting.pp_mattingv2.v1`, Apache-2.0) adapter: `512x512` `NCHW`,
//! `[-1, 1]` normalization, stateless with motion-adaptive temporal EMA.

use greencam_core::{
    CapabilityId, EpName, FrameLayout, ModelOutput, PipelineError, TensorSpec, VisionModel,
};
use ort::environment::Environment;

use super::{ModelAdapter, ModelConfig, StatelessMattingAdapter};
use crate::preprocess::NormSpec;

/// Registry identifier for `PP-MattingV2-STDC1` (Apache-2.0).
pub const PP_MATTINGV2_MODEL_ID: &str = "matting.pp_mattingv2.v1";
/// Default square input dimension for `PP-MattingV2-STDC1`.
pub const PP_MATTINGV2_DEFAULT_SIDE: u32 = 512;

/// `PP-MattingV2-STDC1` matting adapter backed by [`StatelessMattingAdapter`].
pub struct PpMattingV2Adapter(StatelessMattingAdapter);

impl ModelAdapter for PpMattingV2Adapter {
    fn load(env: &Environment, cfg: &ModelConfig) -> Result<Self, PipelineError> {
        StatelessMattingAdapter::load_with_spec(
            env,
            cfg,
            PP_MATTINGV2_DEFAULT_SIDE,
            true,
            NormSpec::MinusOneToOne,
            false,
        )
        .map(Self)
    }

    fn active_ep(&self) -> EpName {
        self.0.active_ep()
    }
}

impl VisionModel for PpMattingV2Adapter {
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
