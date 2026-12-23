//! `PP-HumanSegV2-Lite` (`matting.pp_humansegv2_lite.v1`, Apache-2.0) adapter: `192x192` or
//! `256x256` `NCHW` (auto-detected from ONNX metadata), `[-1, 1]` normalization, stateless with
//! motion-adaptive temporal EMA (`M-C1` CPU-EP default).

use greencam_core::{
    CapabilityId, EpName, FrameLayout, ModelOutput, PipelineError, TensorSpec, VisionModel,
};
use ort::environment::Environment;

use super::{ModelAdapter, ModelConfig, StatelessMattingAdapter};
use crate::preprocess::NormSpec;

/// Registry identifier for `PP-HumanSegV2-Lite` (Apache-2.0).
pub const PP_HUMANSEGV2_MODEL_ID: &str = "matting.pp_humansegv2_lite.v1";
/// Fallback square input dimension when ONNX metadata uses dynamic shapes.
pub const PP_HUMANSEGV2_DEFAULT_SIDE: u32 = 256;

/// `PP-HumanSegV2-Lite` matting adapter backed by [`StatelessMattingAdapter`].
pub struct PpHumanSegV2Adapter(StatelessMattingAdapter);

impl ModelAdapter for PpHumanSegV2Adapter {
    fn load(env: &Environment, cfg: &ModelConfig) -> Result<Self, PipelineError> {
        StatelessMattingAdapter::load_with_spec(
            env,
            cfg,
            PP_HUMANSEGV2_DEFAULT_SIDE,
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

impl VisionModel for PpHumanSegV2Adapter {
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
