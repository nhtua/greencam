//! `Robust Video Matting` (`matting.rvm.v1`, GPL-3.0 manual import) adapter.
//!
//! Uses `ort::session::IoBinding` for recurrent state tensors `r1i..r4i` <-> `r1o..r4o` and
//! bypasses stateless temporal EMA. Enforces `AM-13` / `02` #18 input caps (`M512` with
//! `downsample_ratio = 0.5`, `M256` with `downsample_ratio = 1.0`).

use std::borrow::Cow;

use greencam_core::{
    CapabilityId, DType, EpName, FrameFormat, FrameLayout, ModelInputPreset, ModelOutput,
    PipelineError, TensorSpec, VisionModel,
};
use ort::environment::Environment;
use ort::session::Session;
use ort::value::TensorRef;

use super::{prepare_mask_output, quantize_alpha, validate_model_path, ModelAdapter, ModelConfig};
use crate::ep::build_session;
use crate::preprocess::{normalize_rgb8_into, NormSpec, TensorLayout};

/// Registry identifier for `Robust Video Matting` (GPL-3.0 guided manual import only).
pub const RVM_MODEL_ID: &str = "matting.rvm.v1";
/// Minimum internal backbone edge length in pixels so RVM's Stage 2 refiner stays effective.
pub const MIN_BACKBONE_SIDE_PX: u32 = 256;

const RECURRENT_INPUT_NAMES: [&str; 4] = ["r1i", "r2i", "r3i", "r4i"];
const RECURRENT_OUTPUT_NAMES: [&str; 4] = ["r1o", "r2o", "r3o", "r4o"];

/// Returns the default `downsample_ratio` for a given [`ModelInputPreset`] (`02` #18).
pub const fn default_rvm_ratio(preset: ModelInputPreset) -> f32 {
    match preset {
        ModelInputPreset::M256 => 1.0,
        ModelInputPreset::M512 => 0.5,
    }
}

/// Validates RVM `(width, height, downsample_ratio)` combinations (`02` §4, §10, #18).
///
/// Rejects ratios outside `(0.0, 1.0]`, non-finite values, and combinations that collapse the
/// internal backbone below [`MIN_BACKBONE_SIDE_PX`] (e.g., `256x256 + 0.4` -> `102x102`).
pub fn validate_rvm_downsample_ratio(
    width: u32,
    height: u32,
    ratio: f32,
) -> Result<(), PipelineError> {
    if width == 0 || height == 0 {
        return Err(PipelineError::ModelLoadFailed(Cow::Borrowed(
            "RVM input dimensions must be non-zero",
        )));
    }
    if !ratio.is_finite() || ratio <= 0.0 || ratio > 1.0 {
        return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
            "RVM downsample_ratio must be in (0.0, 1.0], got {ratio}"
        ))));
    }
    let min_input = width.min(height);
    if min_input >= MIN_BACKBONE_SIDE_PX {
        let bw = (width as f32 * ratio).round();
        let bh = (height as f32 * ratio).round();
        if bw.max(bh) < MIN_BACKBONE_SIDE_PX as f32 {
            return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
                "invalid RVM downsample_ratio {ratio} for {width}x{height} (backbone {bw:.0}x{bh:.0} < {MIN_BACKBONE_SIDE_PX} px)"
            ))));
        }
    }
    Ok(())
}

#[derive(Clone, Debug)]
struct RecurrentTensor {
    shape: [usize; 4],
    data: Vec<f32>,
}

impl RecurrentTensor {
    fn reset_zero() -> Self {
        Self {
            shape: [1, 1, 1, 1],
            data: vec![0.0f32],
        }
    }

    fn copy_from_slice_and_shape(&mut self, shape: [usize; 4], src: &[f32]) {
        self.shape = shape;
        if self.data.len() != src.len() {
            self.data.resize(src.len(), 0.0);
        }
        self.data.copy_from_slice(src);
    }
}

/// Recurrent `Robust Video Matting` adapter using `IoBinding` for `r1..r4`.
pub struct RvmAdapter {
    id: String,
    session: Session,
    active_ep: EpName,
    width: u32,
    height: u32,
    downsample_ratio: f32,
    emit_fgr_rgba: bool,
    src_buf: Vec<f32>,
    recurrent: [RecurrentTensor; 4],
}

impl RvmAdapter {
    /// Returns the configured `downsample_ratio`.
    pub const fn downsample_ratio(&self) -> f32 {
        self.downsample_ratio
    }

    /// Configures whether outputs emit packed `FgrAlphaRgba8` (`fgr` + `pha`) or `AlphaR8` (`pha`).
    pub fn set_emit_fgr_rgba(&mut self, emit: bool) {
        self.emit_fgr_rgba = emit;
    }

    fn run_binding_into(
        &mut self,
        input: &[u8],
        pts_ns: u64,
        out: &mut ModelOutput,
    ) -> Result<(), PipelineError> {
        normalize_rgb8_into(
            input,
            self.width,
            self.height,
            TensorLayout::Nchw,
            NormSpec::ZeroToOne,
            &mut self.src_buf,
        )?;

        let mut binding = self
            .session
            .create_binding()
            .map_err(|_| PipelineError::ModelRunFailed(self.active_ep))?;

        let src_tensor = TensorRef::from_array_view((
            [1usize, 3, self.height as usize, self.width as usize],
            self.src_buf.as_slice(),
        ))
        .map_err(|_| PipelineError::ModelRunFailed(self.active_ep))?;
        binding
            .bind_input("src", &src_tensor)
            .map_err(|_| PipelineError::ModelRunFailed(self.active_ep))?;

        let ratio_data = [self.downsample_ratio];
        let ratio_tensor = TensorRef::from_array_view(([1usize], ratio_data.as_slice()))
            .map_err(|_| PipelineError::ModelRunFailed(self.active_ep))?;
        binding
            .bind_input("downsample_ratio", &ratio_tensor)
            .map_err(|_| PipelineError::ModelRunFailed(self.active_ep))?;

        for (name, state) in RECURRENT_INPUT_NAMES.iter().zip(self.recurrent.iter()) {
            let tensor = TensorRef::from_array_view((state.shape, state.data.as_slice()))
                .map_err(|_| PipelineError::ModelRunFailed(self.active_ep))?;
            binding
                .bind_input(*name, &tensor)
                .map_err(|_| PipelineError::ModelRunFailed(self.active_ep))?;
        }

        let cpu_mem = ort::memory::MemoryInfo::default();
        binding
            .bind_output_to_device("fgr", &cpu_mem)
            .map_err(|_| PipelineError::ModelRunFailed(self.active_ep))?;
        binding
            .bind_output_to_device("pha", &cpu_mem)
            .map_err(|_| PipelineError::ModelRunFailed(self.active_ep))?;
        for name in RECURRENT_OUTPUT_NAMES {
            binding
                .bind_output_to_device(name, &cpu_mem)
                .map_err(|_| PipelineError::ModelRunFailed(self.active_ep))?;
        }

        let outputs = self
            .session
            .run_binding(&binding)
            .map_err(|_| PipelineError::ModelRunFailed(self.active_ep))?;

        let pixels = self.width as usize * self.height as usize;
        let pha_val = outputs
            .get("pha")
            .ok_or(PipelineError::ModelRunFailed(self.active_ep))?;
        let (_, pha_data) = pha_val
            .try_extract_tensor::<f32>()
            .map_err(|_| PipelineError::ModelRunFailed(self.active_ep))?;
        if pha_data.len() < pixels {
            return Err(PipelineError::ModelRunFailed(self.active_ep));
        }

        if self.emit_fgr_rgba {
            let fgr_val = outputs
                .get("fgr")
                .ok_or(PipelineError::ModelRunFailed(self.active_ep))?;
            let (_, fgr_data) = fgr_val
                .try_extract_tensor::<f32>()
                .map_err(|_| PipelineError::ModelRunFailed(self.active_ep))?;
            if fgr_data.len() < pixels * 3 {
                return Err(PipelineError::ModelRunFailed(self.active_ep));
            }
            let buf = prepare_mask_output(
                out,
                self.width,
                self.height,
                4,
                FrameFormat::Rgba8Unorm,
                pts_ns,
            );
            let r_plane = &fgr_data[..pixels];
            let g_plane = &fgr_data[pixels..pixels * 2];
            let b_plane = &fgr_data[pixels * 2..pixels * 3];
            let (rgba_pixels, _) = buf.as_chunks_mut::<4>();
            for (idx, px) in rgba_pixels.iter_mut().enumerate() {
                px[0] = quantize_alpha(r_plane[idx]);
                px[1] = quantize_alpha(g_plane[idx]);
                px[2] = quantize_alpha(b_plane[idx]);
                px[3] = quantize_alpha(pha_data[idx]);
            }
        } else {
            let buf = prepare_mask_output(
                out,
                self.width,
                self.height,
                1,
                FrameFormat::Rgba8Unorm,
                pts_ns,
            );
            for (dst, &a) in buf.iter_mut().zip(pha_data.iter()) {
                *dst = quantize_alpha(a);
            }
        }

        for (state, out_name) in self.recurrent.iter_mut().zip(RECURRENT_OUTPUT_NAMES.iter()) {
            let r_val = outputs
                .get(out_name)
                .ok_or(PipelineError::ModelRunFailed(self.active_ep))?;
            let (shape, data) = r_val
                .try_extract_tensor::<f32>()
                .map_err(|_| PipelineError::ModelRunFailed(self.active_ep))?;
            if shape.len() != 4 {
                return Err(PipelineError::ModelRunFailed(self.active_ep));
            }
            let dims = [
                usize::try_from(shape[0]).unwrap_or(1),
                usize::try_from(shape[1]).unwrap_or(1),
                usize::try_from(shape[2]).unwrap_or(1),
                usize::try_from(shape[3]).unwrap_or(1),
            ];
            state.copy_from_slice_and_shape(dims, data);
        }

        Ok(())
    }
}

impl ModelAdapter for RvmAdapter {
    fn load(env: &Environment, cfg: &ModelConfig) -> Result<Self, PipelineError> {
        validate_model_path(cfg)?;
        let side = cfg.input_preset.side_px();
        let ratio = default_rvm_ratio(cfg.input_preset);
        validate_rvm_downsample_ratio(side, side, ratio)?;

        let (session, active_ep) = build_session(env, &cfg.model_path, &cfg.ep_config)?;
        let pixels = side as usize * side as usize;
        Ok(Self {
            id: cfg.model_id.clone(),
            session,
            active_ep,
            width: side,
            height: side,
            downsample_ratio: ratio,
            emit_fgr_rgba: false,
            src_buf: vec![0.0f32; pixels * 3],
            recurrent: [
                RecurrentTensor::reset_zero(),
                RecurrentTensor::reset_zero(),
                RecurrentTensor::reset_zero(),
                RecurrentTensor::reset_zero(),
            ],
        })
    }

    fn active_ep(&self) -> EpName {
        self.active_ep
    }
}

impl VisionModel for RvmAdapter {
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
        self.run_binding_into(input, pts_ns, out)
    }

    fn reset_state(&mut self) {
        for state in &mut self.recurrent {
            *state = RecurrentTensor::reset_zero();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rvm_ratio_validator_rejects_256_plus_0_4_and_accepts_valid_presets() {
        assert_eq!(default_rvm_ratio(ModelInputPreset::M256), 1.0);
        assert_eq!(default_rvm_ratio(ModelInputPreset::M512), 0.5);

        assert!(validate_rvm_downsample_ratio(256, 256, 1.0).is_ok());
        assert!(validate_rvm_downsample_ratio(512, 512, 0.5).is_ok());
        assert!(validate_rvm_downsample_ratio(640, 480, 0.4).is_ok());

        let err = validate_rvm_downsample_ratio(256, 256, 0.4).unwrap_err();
        assert!(matches!(err, PipelineError::ModelLoadFailed(_)));
        assert!(err.to_string().contains("102x102"));

        assert!(validate_rvm_downsample_ratio(256, 256, 0.0).is_err());
        assert!(validate_rvm_downsample_ratio(256, 256, 1.2).is_err());
        assert!(validate_rvm_downsample_ratio(256, 256, f32::NAN).is_err());
        assert!(validate_rvm_downsample_ratio(0, 256, 1.0).is_err());
    }

    #[test]
    fn recurrent_tensor_reset_zeroes_to_unit_shape() {
        let mut t = RecurrentTensor::reset_zero();
        t.copy_from_slice_and_shape([1, 16, 8, 8], &[1.0; 1024]);
        assert_eq!(t.shape, [1, 16, 8, 8]);
        assert_eq!(t.data.len(), 1024);

        t = RecurrentTensor::reset_zero();
        assert_eq!(t.shape, [1, 1, 1, 1]);
        assert_eq!(t.data, vec![0.0]);
    }
}
