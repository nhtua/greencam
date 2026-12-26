//! Matting model adapters (`BiRefNet-lite`, `RVM`, `PP-MattingV2`, `PP-HumanSegV2-Lite`),
//! custom `.onnx` loader, and deterministic [`MockMattingModel`].

pub mod birefnet;
pub mod pp_humansegv2;
pub mod pp_mattingv2;
pub mod rvm;

use std::borrow::Cow;
use std::path::PathBuf;

use greencam_core::{
    CapabilityId, DType, EpName, FrameFormat, FrameLayout, ModelInputPreset, ModelOutput,
    PipelineError, TensorSpec, VisionModel,
};
use ort::environment::Environment;
use ort::session::Session;
use ort::value::TensorRef;

use crate::ema::{LargestComponentFilter, TemporalMaskEma};
use crate::ep::{build_session, EpChainConfig};
use crate::preprocess::{normalize_rgb8_resized_into, NormSpec, TensorLayout};

pub use crate::catalog::BEN3_MODEL_ID;
pub use birefnet::{BiRefNetAdapter, BIREFNET_MODEL_ID};
pub use pp_humansegv2::{PpHumanSegV2Adapter, PP_HUMANSEGV2_MODEL_ID};
pub use pp_mattingv2::{PpMattingV2Adapter, PP_MATTINGV2_MODEL_ID};
pub use rvm::{
    default_rvm_ratio, validate_rvm_downsample_ratio, RvmAdapter, MIN_BACKBONE_SIDE_PX,
    RVM_MODEL_ID,
};

/// Configuration passed to [`ModelAdapter::load`] and [`create_matting_adapter`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ModelConfig {
    pub model_id: String,
    pub model_path: PathBuf,
    pub input_preset: ModelInputPreset,
    pub ep_config: EpChainConfig,
}

/// Extension of [`VisionModel`] implemented by all ONNX and mock matting adapters.
pub trait ModelAdapter: VisionModel {
    /// Loads the model from disk using `env` and `cfg`.
    fn load(env: &Environment, cfg: &ModelConfig) -> Result<Self, PipelineError>
    where
        Self: Sized;

    /// Returns the execution provider selected for this adapter session.
    fn active_ep(&self) -> EpName;
}

/// Validates that `cfg.model_path` points to an existing regular `.onnx` file.
pub(crate) fn validate_model_path(cfg: &ModelConfig) -> Result<(), PipelineError> {
    if !cfg.model_path.exists() {
        return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
            "model file not found: {} — download or import it in AI Models",
            cfg.model_path.display()
        ))));
    }
    if !cfg.model_path.is_file() {
        return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
            "model path is not a regular file: {}",
            cfg.model_path.display()
        ))));
    }
    let is_onnx = cfg
        .model_path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("onnx"));
    if !is_onnx {
        return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
            "unsupported model file extension for {} (expected .onnx)",
            cfg.model_path.display()
        ))));
    }
    Ok(())
}

/// Attempts to read static `(height, width)` from an `NCHW` primary input outlet.
pub(crate) fn inspect_nchw_input_hw(session: &Session) -> Option<(u32, u32)> {
    let input = session.inputs().first()?;
    let shape = input.dtype().tensor_shape()?;
    if shape.len() != 4 {
        return None;
    }
    let h = u32::try_from(shape[2]).ok()?;
    let w = u32::try_from(shape[3]).ok()?;
    if h == 0 || w == 0 {
        return None;
    }
    Some((h, w))
}

/// Ensures `out` is a `ModelOutput::Mask` with a pre-sized `Vec<u8>` buffer of length `byte_len`.
/// Reuses existing capacity with zero heap allocations on steady-state calls.
pub(crate) fn prepare_mask_output(
    out: &mut ModelOutput,
    width: u32,
    height: u32,
    bytes_per_pixel: u32,
    format: FrameFormat,
    pts_ns: u64,
) -> &mut Vec<u8> {
    let byte_len = width as usize * height as usize * bytes_per_pixel as usize;
    let layout = FrameLayout {
        width,
        height,
        stride_bytes: width * bytes_per_pixel,
        format,
    };

    if !matches!(out, ModelOutput::Mask { .. }) {
        *out = ModelOutput::Mask {
            data: Vec::with_capacity(byte_len),
            layout,
            pts_ns,
        };
    }

    match out {
        ModelOutput::Mask {
            data,
            layout: out_layout,
            pts_ns: out_pts,
        } => {
            if data.len() != byte_len {
                data.resize(byte_len, 0);
            }
            *out_layout = layout;
            *out_pts = pts_ns;
            data
        }
        ModelOutput::Hands { .. } => unreachable!("converted to Mask above"),
    }
}

/// Numerically stable logistic sigmoid mapping raw logits to `[0.0, 1.0]`.
#[inline]
pub(crate) fn sigmoid(value: f32) -> f32 {
    if value.is_nan() {
        0.0
    } else {
        1.0 / (1.0 + (-value.clamp(-88.0, 88.0)).exp())
    }
}

/// Quantizes a float alpha sample in `[0.0, 1.0]` to `u8` (`0..=255`).
#[inline]
pub(crate) fn quantize_alpha(value: f32) -> u8 {
    if value.is_nan() {
        0
    } else {
        (value.clamp(0.0, 1.0) * 255.0).round() as u8
    }
}

/// Shared execution kernel for stateless 1-input `NCHW` matting models (`BiRefNet-lite`,
/// `PP-MattingV2-STDC1`, `PP-HumanSegV2-Lite`, and custom single-input `.onnx` models).
pub struct StatelessMattingAdapter {
    id: String,
    session: Session,
    active_ep: EpName,
    input_name: String,
    output_name: String,
    width: u32,
    height: u32,
    norm: NormSpec,
    apply_sigmoid: bool,
    input_buf: Vec<f32>,
    component_filter: LargestComponentFilter,
    ema: TemporalMaskEma,
    logged_run_error: bool,
    logged_first_output_stats: bool,
}

impl StatelessMattingAdapter {
    /// Loads a stateless single-input `NCHW` matting session with explicit normalization.
    pub(crate) fn load_with_spec(
        env: &Environment,
        cfg: &ModelConfig,
        default_side: u32,
        detect_hw_from_model: bool,
        norm: NormSpec,
        apply_sigmoid: bool,
    ) -> Result<Self, PipelineError> {
        validate_model_path(cfg)?;
        let (session, active_ep) = build_session(env, &cfg.model_path, &cfg.ep_config)?;
        Self::from_session(
            session,
            active_ep,
            cfg,
            default_side,
            detect_hw_from_model,
            norm,
            apply_sigmoid,
        )
    }

    pub(crate) fn from_session(
        session: Session,
        active_ep: EpName,
        cfg: &ModelConfig,
        default_side: u32,
        detect_hw_from_model: bool,
        norm: NormSpec,
        apply_sigmoid: bool,
    ) -> Result<Self, PipelineError> {
        let input_name = session
            .inputs()
            .first()
            .map(|inp| inp.name().to_owned())
            .ok_or(PipelineError::ModelLoadFailed(Cow::Borrowed(
                "ONNX model declares zero inputs",
            )))?;
        let output_name = session
            .outputs()
            .first()
            .map(|out| out.name().to_owned())
            .ok_or(PipelineError::ModelLoadFailed(Cow::Borrowed(
                "ONNX model declares zero outputs",
            )))?;

        let (height, width) = if detect_hw_from_model {
            inspect_nchw_input_hw(&session).unwrap_or((default_side, default_side))
        } else {
            (default_side, default_side)
        };

        let pixels = width as usize * height as usize;
        Ok(Self {
            id: cfg.model_id.clone(),
            session,
            active_ep,
            input_name,
            output_name,
            width,
            height,
            norm,
            apply_sigmoid,
            input_buf: vec![0.0f32; pixels * 3],
            component_filter: LargestComponentFilter::new(pixels),
            ema: TemporalMaskEma::new(pixels),
            logged_run_error: false,
            logged_first_output_stats: false,
        })
    }

    pub(crate) fn active_ep(&self) -> EpName {
        self.active_ep
    }

    pub(crate) fn id(&self) -> &str {
        &self.id
    }

    pub(crate) fn input_spec(&self) -> TensorSpec {
        TensorSpec {
            width: self.width,
            height: self.height,
            channels: 3,
            dtype: DType::Rgb8,
        }
    }

    pub(crate) fn reset_state(&mut self) {
        self.ema.reset();
    }

    fn fail_run(&mut self, context: &str, detail: impl std::fmt::Display) -> PipelineError {
        if !self.logged_run_error {
            self.logged_run_error = true;
            greencam_core::gc_error!(
                greencam_core::LogChannel::Ai,
                "model '{}' {context} failed on provider {}: {detail}",
                self.id,
                self.active_ep
            );
        }
        PipelineError::ModelRunFailed(self.active_ep)
    }

    pub(crate) fn infer_into_mask(
        &mut self,
        input: &[u8],
        layout: FrameLayout,
        pts_ns: u64,
        out: &mut ModelOutput,
    ) -> Result<(), PipelineError> {
        normalize_rgb8_resized_into(
            input,
            layout.width,
            layout.height,
            self.width,
            self.height,
            TensorLayout::Nchw,
            self.norm,
            &mut self.input_buf,
        )?;

        let input_tensor = match TensorRef::from_array_view((
            [1usize, 3, self.height as usize, self.width as usize],
            self.input_buf.as_slice(),
        )) {
            Ok(t) => t,
            Err(err) => return Err(self.fail_run("create input tensor", err)),
        };

        let active_ep = self.active_ep;
        let width = self.width;
        let height = self.height;
        let output_name = &self.output_name;
        let apply_sigmoid = self.apply_sigmoid;
        let run_err: Option<(String, String)> = match self
            .session
            .run(ort::inputs![self.input_name.as_str() => input_tensor])
        {
            Ok(outputs) => {
                let res: Result<(), (String, String)> = (|| {
                    let output_val = outputs.get(output_name.as_str()).ok_or_else(|| {
                        (
                            "get output".to_owned(),
                            format!("missing output '{output_name}'"),
                        )
                    })?;
                    let (shape, raw_data) = output_val
                        .try_extract_tensor::<f32>()
                        .map_err(|err| ("extract f32 output".to_owned(), err.to_string()))?;

                    let pixels = width as usize * height as usize;
                    let channels = if shape.len() == 4 {
                        usize::try_from(shape[1]).unwrap_or(1)
                    } else {
                        1
                    };
                    let mask_bytes =
                        prepare_mask_output(out, width, height, 1, FrameFormat::Rgba8Unorm, pts_ns);

                    if channels == 2 && raw_data.len() >= pixels * 2 {
                        // Two-class softmax segmentation output `[1, 2, H, W]`: foreground is channel 1.
                        let bg = &raw_data[..pixels];
                        let fg = &raw_data[pixels..pixels * 2];
                        for (dst, (&b, &f)) in mask_bytes[..pixels]
                            .iter_mut()
                            .zip(bg.iter().zip(fg.iter()))
                        {
                            let alpha = if (0.0..=1.0).contains(&f) && (0.0..=1.0).contains(&b) {
                                f
                            } else {
                                let max_v = b.max(f);
                                let ef = (f - max_v).exp();
                                let eb = (b - max_v).exp();
                                ef / (ef + eb)
                            };
                            *dst = quantize_alpha(alpha);
                        }
                    } else if raw_data.len() >= pixels {
                        if apply_sigmoid {
                            for (dst, &val) in
                                mask_bytes[..pixels].iter_mut().zip(&raw_data[..pixels])
                            {
                                *dst = quantize_alpha(sigmoid(val));
                            }
                        } else {
                            for (dst, &val) in
                                mask_bytes[..pixels].iter_mut().zip(&raw_data[..pixels])
                            {
                                *dst = quantize_alpha(val);
                            }
                        }
                    } else {
                        return Err((
                            "output shape".to_owned(),
                            format!(
                                "output len {} < {pixels} (channels={channels})",
                                raw_data.len()
                            ),
                        ));
                    }

                    let id = &self.id;
                    let logged_stats = &mut self.logged_first_output_stats;
                    if !*logged_stats && !raw_data.is_empty() {
                        *logged_stats = true;
                        let mut nan_count = 0usize;
                        let mut min_v = f32::INFINITY;
                        let mut max_v = f32::NEG_INFINITY;
                        for &v in raw_data.iter().take(pixels) {
                            if v.is_nan() {
                                nan_count += 1;
                            } else {
                                if v < min_v {
                                    min_v = v;
                                }
                                if v > max_v {
                                    max_v = v;
                                }
                            }
                        }
                        if nan_count > 0 || (min_v == max_v) {
                            greencam_core::gc_error!(
                                greencam_core::LogChannel::Ai,
                                "model '{id}' degenerate first output (shape={shape:?}, min={min_v:.4}, max={max_v:.4}, nan={nan_count}/{pixels})"
                            );
                        } else {
                            greencam_core::gc_debug!(
                                greencam_core::LogChannel::Ai,
                                "model '{id}' first output range=[{min_v:.4}, {max_v:.4}] (shape={shape:?}, nan=0)"
                            );
                        }
                    }

                    self.component_filter.apply_in_place(
                        &mut mask_bytes[..pixels],
                        width as usize,
                        height as usize,
                    );
                    self.ema.apply_in_place(mask_bytes);
                    Ok(())
                })();
                res.err()
            }
            Err(err) => Some(("session.run".to_owned(), err.to_string())),
        };

        if let Some((ctx, detail)) = run_err {
            return Err(self.fail_run(&ctx, detail));
        }

        let _ = active_ep;
        Ok(())
    }
}

impl VisionModel for StatelessMattingAdapter {
    fn id(&self) -> &str {
        self.id()
    }

    fn capability(&self) -> CapabilityId {
        CapabilityId::Matting
    }

    fn input_spec(&self) -> TensorSpec {
        self.input_spec()
    }

    fn infer(
        &mut self,
        input: &[u8],
        layout: FrameLayout,
        pts_ns: u64,
    ) -> Result<ModelOutput, PipelineError> {
        let pixels = self.width as usize * self.height as usize;
        let mut out = ModelOutput::Mask {
            data: Vec::with_capacity(pixels),
            layout: FrameLayout {
                width: self.width,
                height: self.height,
                stride_bytes: self.width,
                format: FrameFormat::Rgba8Unorm,
            },
            pts_ns,
        };
        self.infer_into_mask(input, layout, pts_ns, &mut out)?;
        Ok(out)
    }

    fn infer_into(
        &mut self,
        input: &[u8],
        layout: FrameLayout,
        pts_ns: u64,
        out: &mut ModelOutput,
    ) -> Result<(), PipelineError> {
        self.infer_into_mask(input, layout, pts_ns, out)
    }

    fn reset_state(&mut self) {
        self.reset_state();
    }
}

impl ModelAdapter for StatelessMattingAdapter {
    fn load(env: &Environment, cfg: &ModelConfig) -> Result<Self, PipelineError> {
        Self::load_with_spec(
            env,
            cfg,
            cfg.input_preset.side_px(),
            true,
            NormSpec::ZeroToOne,
            false,
        )
    }

    fn active_ep(&self) -> EpName {
        self.active_ep
    }
}

/// Dispatches a matting adapter by catalog ID, or inspects metadata for custom `.onnx` files.
pub fn create_matting_adapter(
    env: &Environment,
    cfg: &ModelConfig,
) -> Result<Box<dyn ModelAdapter>, PipelineError> {
    validate_model_path(cfg)?;
    match cfg.model_id.as_str() {
        BEN3_MODEL_ID => Ok(Box::new(StatelessMattingAdapter::load_with_spec(
            env,
            cfg,
            512,
            true,
            NormSpec::ZeroToOne,
            false,
        )?)),
        BIREFNET_MODEL_ID => Ok(Box::new(BiRefNetAdapter::load(env, cfg)?)),
        RVM_MODEL_ID => Ok(Box::new(RvmAdapter::load(env, cfg)?)),
        PP_MATTINGV2_MODEL_ID => Ok(Box::new(PpMattingV2Adapter::load(env, cfg)?)),
        PP_HUMANSEGV2_MODEL_ID => Ok(Box::new(PpHumanSegV2Adapter::load(env, cfg)?)),
        _ => {
            let (session, active_ep) = build_session(env, &cfg.model_path, &cfg.ep_config)?;
            let is_rvm =
                session.inputs().len() == 6 || session.inputs().iter().any(|i| i.name() == "r1i");
            if is_rvm {
                Ok(Box::new(RvmAdapter::from_session(session, active_ep, cfg)?))
            } else {
                Ok(Box::new(StatelessMattingAdapter::from_session(
                    session,
                    active_ep,
                    cfg,
                    cfg.input_preset.side_px(),
                    true,
                    NormSpec::ZeroToOne,
                    false,
                )?))
            }
        }
    }
}

/// Deterministic mask pattern produced by [`MockMattingModel`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MockMaskPattern {
    /// Foreground (`255`) for `x >= split_x`, background (`0`) otherwise.
    StepEdge { split_x: u32 },
    /// Constant alpha byte across the entire mask.
    Constant(u8),
    /// Alternates between `a` and `b` on each inference call (for flicker/EMA tests).
    Alternating { a: u8, b: u8 },
}

/// Deterministic headless [`VisionModel`] used by unit tests and mock benchmarks.
///
/// Reuses the caller's `ModelOutput::Mask` buffer with zero steady-state heap allocations.
#[derive(Clone, Debug)]
pub struct MockMattingModel {
    id: String,
    width: u32,
    height: u32,
    active_ep: EpName,
    pattern: MockMaskPattern,
    infer_count: u64,
    reset_count: u64,
    fail_next_with: Option<EpName>,
}

impl MockMattingModel {
    /// Creates a mock matting model outputting `width x height` single-channel masks.
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            id: "mock.matting.v1".to_owned(),
            width,
            height,
            active_ep: EpName::Cpu,
            pattern: MockMaskPattern::StepEdge { split_x: width / 2 },
            infer_count: 0,
            reset_count: 0,
            fail_next_with: None,
        }
    }

    pub fn with_id(mut self, id: impl Into<String>) -> Self {
        self.id = id.into();
        self
    }

    pub fn with_ep(mut self, ep: EpName) -> Self {
        self.active_ep = ep;
        self
    }

    pub fn with_pattern(mut self, pattern: MockMaskPattern) -> Self {
        self.pattern = pattern;
        self
    }

    /// Injects a one-shot [`PipelineError::ModelRunFailed`] on the next inference call.
    pub fn inject_run_failure(&mut self, ep: EpName) {
        self.fail_next_with = Some(ep);
    }

    pub const fn infer_count(&self) -> u64 {
        self.infer_count
    }

    pub const fn reset_count(&self) -> u64 {
        self.reset_count
    }

    pub const fn active_ep(&self) -> EpName {
        self.active_ep
    }
}

impl VisionModel for MockMattingModel {
    fn id(&self) -> &str {
        &self.id
    }

    fn capability(&self) -> CapabilityId {
        CapabilityId::Matting
    }

    fn input_spec(&self) -> TensorSpec {
        TensorSpec {
            width: self.width,
            height: self.height,
            channels: 3,
            dtype: DType::Rgb8,
        }
    }

    fn infer(
        &mut self,
        input: &[u8],
        layout: FrameLayout,
        pts_ns: u64,
    ) -> Result<ModelOutput, PipelineError> {
        let pixels = self.width as usize * self.height as usize;
        let mut out = ModelOutput::Mask {
            data: Vec::with_capacity(pixels),
            layout: FrameLayout {
                width: self.width,
                height: self.height,
                stride_bytes: self.width,
                format: FrameFormat::Rgba8Unorm,
            },
            pts_ns,
        };
        self.infer_into(input, layout, pts_ns, &mut out)?;
        Ok(out)
    }

    fn infer_into(
        &mut self,
        input: &[u8],
        _layout: FrameLayout,
        pts_ns: u64,
        out: &mut ModelOutput,
    ) -> Result<(), PipelineError> {
        if let Some(ep) = self.fail_next_with.take() {
            return Err(PipelineError::ModelRunFailed(ep));
        }
        let expected = self.width as usize * self.height as usize * 3;
        if input.len() != expected {
            return Err(PipelineError::ModelRunFailed(self.active_ep));
        }

        let pixels = self.width as usize * self.height as usize;
        if !matches!(out, ModelOutput::Mask { .. }) {
            *out = ModelOutput::Mask {
                data: Vec::with_capacity(pixels),
                layout: FrameLayout {
                    width: self.width,
                    height: self.height,
                    stride_bytes: self.width,
                    format: FrameFormat::Rgba8Unorm,
                },
                pts_ns,
            };
        }

        let ModelOutput::Mask {
            data,
            layout,
            pts_ns: out_pts,
        } = out
        else {
            unreachable!()
        };

        if data.len() != pixels {
            data.resize(pixels, 0);
        }
        *layout = FrameLayout {
            width: self.width,
            height: self.height,
            stride_bytes: self.width,
            format: FrameFormat::Rgba8Unorm,
        };
        *out_pts = pts_ns;

        match self.pattern {
            MockMaskPattern::StepEdge { split_x } => {
                let w = self.width as usize;
                let split = split_x.min(self.width) as usize;
                for row in data.chunks_exact_mut(w) {
                    row[..split].fill(0);
                    row[split..].fill(255);
                }
            }
            MockMaskPattern::Constant(v) => {
                data.fill(v);
            }
            MockMaskPattern::Alternating { a, b } => {
                let v = if self.infer_count.is_multiple_of(2) {
                    a
                } else {
                    b
                };
                data.fill(v);
            }
        }

        self.infer_count += 1;
        Ok(())
    }

    fn reset_state(&mut self) {
        self.reset_count += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mock_matting_model_reuses_buffer_and_injects_failures() {
        let mut model = MockMattingModel::new(16, 8)
            .with_ep(EpName::Xnnpack)
            .with_pattern(MockMaskPattern::StepEdge { split_x: 6 });

        let input = vec![128u8; 16 * 8 * 3];
        let layout = FrameLayout {
            width: 16,
            height: 8,
            stride_bytes: 16 * 3,
            format: FrameFormat::Rgba8Unorm,
        };
        let mut out = ModelOutput::Mask {
            data: Vec::with_capacity(16 * 8),
            layout,
            pts_ns: 0,
        };
        let initial_cap = match &out {
            ModelOutput::Mask { data, .. } => data.capacity(),
            ModelOutput::Hands { .. } => unreachable!(),
        };

        for frame in 0..50u64 {
            model
                .infer_into(&input, layout, frame * 16, &mut out)
                .unwrap();
        }
        assert_eq!(model.infer_count(), 50);

        match &out {
            ModelOutput::Mask { data, pts_ns, .. } => {
                assert_eq!(data.capacity(), initial_cap);
                assert_eq!(data.len(), 16 * 8);
                assert_eq!(*pts_ns, 49 * 16);
                assert_eq!(data[0], 0);
                assert_eq!(data[5], 0);
                assert_eq!(data[6], 255);
                assert_eq!(data[15], 255);
            }
            ModelOutput::Hands { .. } => unreachable!(),
        }

        model.inject_run_failure(EpName::Cuda);
        let err = model.infer_into(&input, layout, 999, &mut out).unwrap_err();
        assert_eq!(err, PipelineError::ModelRunFailed(EpName::Cuda));
        model.infer_into(&input, layout, 1000, &mut out).unwrap();

        model.reset_state();
        assert_eq!(model.reset_count(), 1);
    }

    #[test]
    fn validate_model_path_rejects_missing_and_non_onnx() {
        let missing = ModelConfig {
            model_id: BIREFNET_MODEL_ID.to_owned(),
            model_path: PathBuf::from("/nonexistent/model.onnx"),
            input_preset: ModelInputPreset::M512,
            ep_config: EpChainConfig::cpu_fallback(),
        };
        let err = validate_model_path(&missing).unwrap_err();
        assert!(matches!(err, PipelineError::ModelLoadFailed(_)));
        assert!(err.to_string().contains("AI Models"));

        let temp = std::env::temp_dir().join("greencam_adapter_test.pth");
        std::fs::write(&temp, b"not-onnx").unwrap();
        let bad_ext = ModelConfig {
            model_id: RVM_MODEL_ID.to_owned(),
            model_path: temp.clone(),
            input_preset: ModelInputPreset::M512,
            ep_config: EpChainConfig::cpu_fallback(),
        };
        let err = validate_model_path(&bad_ext).unwrap_err();
        let _ = std::fs::remove_file(&temp);
        assert!(matches!(err, PipelineError::ModelLoadFailed(_)));
        assert!(err.to_string().contains(".onnx"));
    }

    #[test]
    fn sigmoid_maps_logits_and_clamps_extremes() {
        assert_eq!(sigmoid(0.0), 0.5);
        assert!(sigmoid(-10.0) < 1e-4);
        assert!(sigmoid(10.0) > 1.0 - 1e-4);
        assert_eq!(sigmoid(-1000.0), sigmoid(-88.0));
        assert_eq!(sigmoid(1000.0), sigmoid(88.0));
        assert_eq!(sigmoid(f32::NAN), 0.0);
        assert_eq!(quantize_alpha(sigmoid(-20.0)), 0);
        assert_eq!(quantize_alpha(sigmoid(0.0)), 128);
        assert_eq!(quantize_alpha(sigmoid(20.0)), 255);
    }

    #[test]
    fn quantize_alpha_clamps_and_handles_nan() {
        assert_eq!(quantize_alpha(-0.5), 0);
        assert_eq!(quantize_alpha(0.0), 0);
        assert_eq!(quantize_alpha(0.5), 128);
        assert_eq!(quantize_alpha(1.0), 255);
        assert_eq!(quantize_alpha(1.5), 255);
        assert_eq!(quantize_alpha(f32::NAN), 0);
    }
}
