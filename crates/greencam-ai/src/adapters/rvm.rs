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
use half::f16;
use ort::environment::Environment;
use ort::session::Session;
use ort::value::{Outlet, Tensor, TensorElementType};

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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RvmDType {
    F32,
    F16,
}

impl RvmDType {
    fn from_tensor_type(name: &str, ty: TensorElementType) -> Result<Self, PipelineError> {
        match ty {
            TensorElementType::Float32 => Ok(Self::F32),
            TensorElementType::Float16 => Ok(Self::F16),
            other => Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
                "unsupported RVM tensor dtype for '{name}': {other:?} (expected Float32 or Float16)"
            )))),
        }
    }
}

fn inspect_io_dtype(outlets: &[Outlet], name: &str) -> Result<RvmDType, PipelineError> {
    let outlet = outlets.iter().find(|o| o.name() == name).ok_or_else(|| {
        PipelineError::ModelLoadFailed(Cow::Owned(format!(
            "RVM model is missing expected tensor '{name}'"
        )))
    })?;
    let ty = outlet.dtype().tensor_type().ok_or_else(|| {
        PipelineError::ModelLoadFailed(Cow::Owned(format!(
            "RVM tensor '{name}' is not a dense tensor"
        )))
    })?;
    RvmDType::from_tensor_type(name, ty)
}

fn initial_recurrent_shape(outlets: &[Outlet], name: &str) -> [usize; 4] {
    let Some(outlet) = outlets.iter().find(|o| o.name() == name) else {
        return [1, 1, 1, 1];
    };
    let Some(shape) = outlet.dtype().tensor_shape() else {
        return [1, 1, 1, 1];
    };
    if shape.len() != 4 {
        return [1, 1, 1, 1];
    }
    let mut dims = [1usize; 4];
    for (dst, &dim) in dims.iter_mut().zip(shape.iter()) {
        match usize::try_from(dim) {
            Ok(v) if v > 0 => *dst = v,
            _ => return [1, 1, 1, 1],
        }
    }
    if dims
        .iter()
        .try_fold(1usize, |acc, &d| acc.checked_mul(d))
        .is_none()
    {
        return [1, 1, 1, 1];
    }
    dims
}

fn inspect_optional_io_dtype(
    outlets: &[Outlet],
    name: &str,
) -> Result<Option<RvmDType>, PipelineError> {
    if !outlets.iter().any(|o| o.name() == name) {
        return Ok(None);
    }
    inspect_io_dtype(outlets, name).map(Some)
}

fn convert_f32_to_f16_into(src: &[f32], dst: &mut [f16]) {
    for (out, &val) in dst.iter_mut().zip(src.iter()) {
        *out = f16::from_f32(val);
    }
}

#[derive(Clone, Debug)]
enum RecurrentData {
    F32(Vec<f32>),
    F16(Vec<f16>),
}

#[derive(Clone, Debug)]
struct RecurrentTensor {
    init_shape: [usize; 4],
    shape: [usize; 4],
    data: RecurrentData,
}

impl RecurrentTensor {
    fn reset_zero_with_shape(dtype: RvmDType, init_shape: [usize; 4]) -> Self {
        let len = init_shape
            .iter()
            .try_fold(1usize, |acc, &d| acc.checked_mul(d))
            .unwrap_or(1);
        let data = match dtype {
            RvmDType::F32 => RecurrentData::F32(vec![0.0f32; len]),
            RvmDType::F16 => RecurrentData::F16(vec![f16::ZERO; len]),
        };
        Self {
            init_shape,
            shape: init_shape,
            data,
        }
    }

    #[cfg(test)]
    fn reset_zero(dtype: RvmDType) -> Self {
        Self::reset_zero_with_shape(dtype, [1, 1, 1, 1])
    }

    fn dtype(&self) -> RvmDType {
        match self.data {
            RecurrentData::F32(_) => RvmDType::F32,
            RecurrentData::F16(_) => RvmDType::F16,
        }
    }

    fn copy_from_f32(&mut self, shape: [usize; 4], src: &[f32]) {
        self.shape = shape;
        match &mut self.data {
            RecurrentData::F32(dst) => {
                if dst.len() != src.len() {
                    dst.resize(src.len(), 0.0);
                }
                dst.copy_from_slice(src);
            }
            RecurrentData::F16(dst) => {
                if dst.len() != src.len() {
                    dst.resize(src.len(), f16::ZERO);
                }
                convert_f32_to_f16_into(src, dst);
            }
        }
    }

    fn copy_from_f16(&mut self, shape: [usize; 4], src: &[f16]) {
        self.shape = shape;
        match &mut self.data {
            RecurrentData::F16(dst) => {
                if dst.len() != src.len() {
                    dst.resize(src.len(), f16::ZERO);
                }
                dst.copy_from_slice(src);
            }
            RecurrentData::F32(dst) => {
                if dst.len() != src.len() {
                    dst.resize(src.len(), 0.0);
                }
                for (out, &val) in dst.iter_mut().zip(src.iter()) {
                    *out = val.to_f32();
                }
            }
        }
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
    src_dtype: RvmDType,
    ratio_dtype: Option<RvmDType>,
    fgr_dtype: RvmDType,
    pha_dtype: RvmDType,
    src_buf: Vec<f32>,
    src_buf_f16: Vec<f16>,
    recurrent: [RecurrentTensor; 4],
    logged_run_error: bool,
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

    fn fail_run(&mut self, context: &str, detail: impl std::fmt::Display) -> PipelineError {
        if !self.logged_run_error {
            self.logged_run_error = true;
            greencam_core::gc_error!(
                greencam_core::LogChannel::Ai,
                "RVM {context} failed on provider {}: {detail}",
                self.active_ep
            );
        }
        PipelineError::ModelRunFailed(self.active_ep)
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

        let src_shape = [1usize, 3, self.height as usize, self.width as usize];
        let mut binding = match self.session.create_binding() {
            Ok(b) => b,
            Err(err) => return Err(self.fail_run("create_binding", err)),
        };

        // Owned tensors only: ort rc.15 `bind_input` copies a borrowed
        // `TensorRef` through its identity session, which re-binds while
        // holding its global lock and deadlocks the AI worker.
        let bind_src_res = match self.src_dtype {
            RvmDType::F32 => Tensor::from_array((src_shape, self.src_buf.to_vec()))
                .and_then(|tensor| binding.bind_input("src", &tensor)),
            RvmDType::F16 => {
                convert_f32_to_f16_into(&self.src_buf, &mut self.src_buf_f16);
                Tensor::from_array((src_shape, self.src_buf_f16.to_vec()))
                    .and_then(|tensor| binding.bind_input("src", &tensor))
            }
        };
        if let Err(err) = bind_src_res {
            return Err(self.fail_run("bind input 'src'", err));
        }

        if let Some(ratio_dtype) = self.ratio_dtype {
            let ratio_f32 = [self.downsample_ratio];
            let ratio_f16 = [f16::from_f32(self.downsample_ratio)];
            let bind_ratio_res = match ratio_dtype {
                RvmDType::F32 => Tensor::from_array(([1usize], ratio_f32.to_vec()))
                    .and_then(|tensor| binding.bind_input("downsample_ratio", &tensor)),
                RvmDType::F16 => Tensor::from_array(([1usize], ratio_f16.to_vec()))
                    .and_then(|tensor| binding.bind_input("downsample_ratio", &tensor)),
            };
            if let Err(err) = bind_ratio_res {
                return Err(self.fail_run("bind input 'downsample_ratio'", err));
            }
        }

        for (name, state) in RECURRENT_INPUT_NAMES.iter().zip(self.recurrent.iter()) {
            let res = match &state.data {
                RecurrentData::F32(data) => Tensor::from_array((state.shape, data.to_vec()))
                    .and_then(|tensor| binding.bind_input(*name, &tensor)),
                RecurrentData::F16(data) => Tensor::from_array((state.shape, data.to_vec()))
                    .and_then(|tensor| binding.bind_input(*name, &tensor)),
            };
            if let Err(err) = res {
                return Err(self.fail_run(&format!("bind input '{name}'"), err));
            }
        }

        let cpu_mem = ort::memory::MemoryInfo::default();
        if let Err(err) = binding.bind_output_to_device("fgr", &cpu_mem) {
            return Err(self.fail_run("bind output 'fgr'", err));
        }
        if let Err(err) = binding.bind_output_to_device("pha", &cpu_mem) {
            return Err(self.fail_run("bind output 'pha'", err));
        }
        for name in RECURRENT_OUTPUT_NAMES {
            if let Err(err) = binding.bind_output_to_device(name, &cpu_mem) {
                return Err(self.fail_run(&format!("bind output '{name}'"), err));
            }
        }

        let active_ep = self.active_ep;
        let run_err = match self.session.run_binding(&binding) {
            Ok(outputs) => {
                let pixels = self.width as usize * self.height as usize;
                let res: Result<(), String> = (|| {
                    let pha_val = outputs
                        .get("pha")
                        .ok_or_else(|| "missing output 'pha'".to_owned())?;

                    if self.emit_fgr_rgba {
                        let fgr_val = outputs
                            .get("fgr")
                            .ok_or_else(|| "missing output 'fgr'".to_owned())?;
                        let buf = prepare_mask_output(
                            out,
                            self.width,
                            self.height,
                            4,
                            FrameFormat::Rgba8Unorm,
                            pts_ns,
                        );
                        let (rgba_pixels, _) = buf.as_chunks_mut::<4>();
                        match self.fgr_dtype {
                            RvmDType::F32 => {
                                let (_, fgr_data) = fgr_val
                                    .try_extract_tensor::<f32>()
                                    .map_err(|e| format!("extract 'fgr' f32: {e}"))?;
                                if fgr_data.len() < pixels * 3 {
                                    return Err(format!(
                                        "'fgr' len {} < {}",
                                        fgr_data.len(),
                                        pixels * 3
                                    ));
                                }
                                let r_plane = &fgr_data[..pixels];
                                let g_plane = &fgr_data[pixels..pixels * 2];
                                let b_plane = &fgr_data[pixels * 2..pixels * 3];
                                for (idx, px) in rgba_pixels.iter_mut().enumerate() {
                                    px[0] = quantize_alpha(r_plane[idx]);
                                    px[1] = quantize_alpha(g_plane[idx]);
                                    px[2] = quantize_alpha(b_plane[idx]);
                                }
                            }
                            RvmDType::F16 => {
                                let (_, fgr_data) = fgr_val
                                    .try_extract_tensor::<f16>()
                                    .map_err(|e| format!("extract 'fgr' f16: {e}"))?;
                                if fgr_data.len() < pixels * 3 {
                                    return Err(format!(
                                        "'fgr' len {} < {}",
                                        fgr_data.len(),
                                        pixels * 3
                                    ));
                                }
                                let r_plane = &fgr_data[..pixels];
                                let g_plane = &fgr_data[pixels..pixels * 2];
                                let b_plane = &fgr_data[pixels * 2..pixels * 3];
                                for (idx, px) in rgba_pixels.iter_mut().enumerate() {
                                    px[0] = quantize_alpha(r_plane[idx].to_f32());
                                    px[1] = quantize_alpha(g_plane[idx].to_f32());
                                    px[2] = quantize_alpha(b_plane[idx].to_f32());
                                }
                            }
                        }
                        match self.pha_dtype {
                            RvmDType::F32 => {
                                let (_, pha_data) = pha_val
                                    .try_extract_tensor::<f32>()
                                    .map_err(|e| format!("extract 'pha' f32: {e}"))?;
                                if pha_data.len() < pixels {
                                    return Err(format!("'pha' len {} < {pixels}", pha_data.len()));
                                }
                                for (px, &a) in rgba_pixels.iter_mut().zip(pha_data.iter()) {
                                    px[3] = quantize_alpha(a);
                                }
                            }
                            RvmDType::F16 => {
                                let (_, pha_data) = pha_val
                                    .try_extract_tensor::<f16>()
                                    .map_err(|e| format!("extract 'pha' f16: {e}"))?;
                                if pha_data.len() < pixels {
                                    return Err(format!("'pha' len {} < {pixels}", pha_data.len()));
                                }
                                for (px, &a) in rgba_pixels.iter_mut().zip(pha_data.iter()) {
                                    px[3] = quantize_alpha(a.to_f32());
                                }
                            }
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
                        match self.pha_dtype {
                            RvmDType::F32 => {
                                let (_, pha_data) = pha_val
                                    .try_extract_tensor::<f32>()
                                    .map_err(|e| format!("extract 'pha' f32: {e}"))?;
                                if pha_data.len() < pixels {
                                    return Err(format!("'pha' len {} < {pixels}", pha_data.len()));
                                }
                                for (dst, &a) in buf.iter_mut().zip(pha_data.iter()) {
                                    *dst = quantize_alpha(a);
                                }
                            }
                            RvmDType::F16 => {
                                let (_, pha_data) = pha_val
                                    .try_extract_tensor::<f16>()
                                    .map_err(|e| format!("extract 'pha' f16: {e}"))?;
                                if pha_data.len() < pixels {
                                    return Err(format!("'pha' len {} < {pixels}", pha_data.len()));
                                }
                                for (dst, &a) in buf.iter_mut().zip(pha_data.iter()) {
                                    *dst = quantize_alpha(a.to_f32());
                                }
                            }
                        }
                    }

                    for (state, out_name) in
                        self.recurrent.iter_mut().zip(RECURRENT_OUTPUT_NAMES.iter())
                    {
                        let r_val = outputs
                            .get(out_name)
                            .ok_or_else(|| format!("missing output '{out_name}'"))?;
                        match state.dtype() {
                            RvmDType::F32 => {
                                let (shape, data) = r_val
                                    .try_extract_tensor::<f32>()
                                    .map_err(|e| format!("extract '{out_name}' f32: {e}"))?;
                                if shape.len() != 4 {
                                    return Err(format!("'{out_name}' rank {} != 4", shape.len()));
                                }
                                let dims = [
                                    usize::try_from(shape[0]).unwrap_or(1),
                                    usize::try_from(shape[1]).unwrap_or(1),
                                    usize::try_from(shape[2]).unwrap_or(1),
                                    usize::try_from(shape[3]).unwrap_or(1),
                                ];
                                state.copy_from_f32(dims, data);
                            }
                            RvmDType::F16 => {
                                let (shape, data) = r_val
                                    .try_extract_tensor::<f16>()
                                    .map_err(|e| format!("extract '{out_name}' f16: {e}"))?;
                                if shape.len() != 4 {
                                    return Err(format!("'{out_name}' rank {} != 4", shape.len()));
                                }
                                let dims = [
                                    usize::try_from(shape[0]).unwrap_or(1),
                                    usize::try_from(shape[1]).unwrap_or(1),
                                    usize::try_from(shape[2]).unwrap_or(1),
                                    usize::try_from(shape[3]).unwrap_or(1),
                                ];
                                state.copy_from_f16(dims, data);
                            }
                        }
                    }

                    Ok(())
                })();
                res.err()
            }
            Err(err) => Some(format!("run_binding: {err}")),
        };

        if let Some(msg) = run_err {
            if !self.logged_run_error {
                self.logged_run_error = true;
                greencam_core::gc_error!(
                    greencam_core::LogChannel::Ai,
                    "RVM {msg} on provider {active_ep}"
                );
            }
            return Err(PipelineError::ModelRunFailed(active_ep));
        }

        Ok(())
    }
}

impl RvmAdapter {
    pub(crate) fn from_session(
        session: Session,
        active_ep: EpName,
        cfg: &ModelConfig,
    ) -> Result<Self, PipelineError> {
        let side = cfg.input_preset.side_px();
        let ratio = default_rvm_ratio(cfg.input_preset);
        validate_rvm_downsample_ratio(side, side, ratio)?;
        if let Some((static_h, static_w)) = super::inspect_nchw_input_hw(&session) {
            if static_h != side || static_w != side {
                return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
                    "RVM model expects static {static_w}x{static_h}, but Mask Quality preset is {side}x{side} — re-import or click Convert in AI Model Manager"
                ))));
            }
        }
        let src_dtype = inspect_io_dtype(session.inputs(), "src")?;
        let ratio_dtype = inspect_optional_io_dtype(session.inputs(), "downsample_ratio")?;
        let fgr_dtype = inspect_io_dtype(session.outputs(), "fgr")?;
        let pha_dtype = inspect_io_dtype(session.outputs(), "pha")?;

        let mut rec_dtypes = [RvmDType::F32; 4];
        let mut rec_shapes = [[1usize; 4]; 4];
        for (idx, (&in_name, &out_name)) in RECURRENT_INPUT_NAMES
            .iter()
            .zip(RECURRENT_OUTPUT_NAMES.iter())
            .enumerate()
        {
            let in_ty = inspect_io_dtype(session.inputs(), in_name)?;
            let out_ty = inspect_io_dtype(session.outputs(), out_name)?;
            if in_ty != out_ty {
                return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
                    "RVM recurrent tensor dtype mismatch: '{in_name}' is {in_ty:?} but '{out_name}' is {out_ty:?}"
                ))));
            }
            rec_dtypes[idx] = in_ty;
            rec_shapes[idx] = initial_recurrent_shape(session.inputs(), in_name);
        }

        let pixels = side as usize * side as usize;
        let src_buf_f16 = if src_dtype == RvmDType::F16 {
            vec![f16::ZERO; pixels * 3]
        } else {
            Vec::new()
        };
        Ok(Self {
            id: cfg.model_id.clone(),
            session,
            active_ep,
            width: side,
            height: side,
            downsample_ratio: ratio,
            emit_fgr_rgba: false,
            src_dtype,
            ratio_dtype,
            fgr_dtype,
            pha_dtype,
            src_buf: vec![0.0f32; pixels * 3],
            src_buf_f16,
            recurrent: std::array::from_fn(|i| {
                RecurrentTensor::reset_zero_with_shape(rec_dtypes[i], rec_shapes[i])
            }),
            logged_run_error: false,
        })
    }
}

impl ModelAdapter for RvmAdapter {
    fn load(env: &Environment, cfg: &ModelConfig) -> Result<Self, PipelineError> {
        validate_model_path(cfg)?;
        let (session, active_ep) = build_session(env, &cfg.model_path, &cfg.ep_config)?;
        Self::from_session(session, active_ep, cfg)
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
        self.logged_run_error = false;
        for state in &mut self.recurrent {
            *state = RecurrentTensor::reset_zero_with_shape(state.dtype(), state.init_shape);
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
    fn recurrent_tensor_reset_zeroes_to_unit_shape_for_f32_and_f16() {
        let mut t32 = RecurrentTensor::reset_zero(RvmDType::F32);
        t32.copy_from_f32([1, 16, 8, 8], &[1.0; 1024]);
        assert_eq!(t32.shape, [1, 16, 8, 8]);
        assert!(matches!(t32.data, RecurrentData::F32(ref v) if v.len() == 1024));

        t32 = RecurrentTensor::reset_zero(t32.dtype());
        assert_eq!(t32.shape, [1, 1, 1, 1]);
        assert!(matches!(t32.data, RecurrentData::F32(ref v) if v == &[0.0]));

        let mut t16 = RecurrentTensor::reset_zero(RvmDType::F16);
        t16.copy_from_f16([1, 16, 4, 4], &[f16::ONE; 256]);
        assert_eq!(t16.shape, [1, 16, 4, 4]);
        assert!(matches!(t16.data, RecurrentData::F16(ref v) if v.len() == 256));

        t16 = RecurrentTensor::reset_zero(t16.dtype());
        assert_eq!(t16.shape, [1, 1, 1, 1]);
        assert!(matches!(t16.data, RecurrentData::F16(ref v) if v == &[f16::ZERO]));
    }

    #[test]
    fn rvm_dtype_accepts_f32_and_f16_and_rejects_other_types() {
        assert_eq!(
            RvmDType::from_tensor_type("src", TensorElementType::Float32).unwrap(),
            RvmDType::F32
        );
        assert_eq!(
            RvmDType::from_tensor_type("src", TensorElementType::Float16).unwrap(),
            RvmDType::F16
        );
        let err = RvmDType::from_tensor_type("src", TensorElementType::Int32).unwrap_err();
        assert!(matches!(err, PipelineError::ModelLoadFailed(_)));
        assert!(err.to_string().contains("Float32 or Float16"));
    }

    #[test]
    fn recurrent_tensor_preserves_static_init_shape_on_reset() {
        let mut t = RecurrentTensor::reset_zero_with_shape(RvmDType::F16, [1, 16, 4, 4]);
        assert_eq!(t.shape, [1, 16, 4, 4]);
        assert!(matches!(t.data, RecurrentData::F16(ref v) if v.len() == 256));

        t.copy_from_f16([1, 16, 4, 4], &[f16::ONE; 256]);
        t = RecurrentTensor::reset_zero_with_shape(t.dtype(), t.init_shape);
        assert_eq!(t.shape, [1, 16, 4, 4]);
        assert!(matches!(t.data, RecurrentData::F16(ref v) if v.iter().all(|&x| x == f16::ZERO)));
    }

    #[test]
    fn convert_f32_to_f16_preserves_normalized_endpoints_and_midpoint() {
        let src = [0.0f32, 0.5, 1.0];
        let mut dst = [f16::ZERO; 3];
        convert_f32_to_f16_into(&src, &mut dst);
        assert_eq!(dst, [f16::ZERO, f16::from_f32(0.5), f16::ONE]);
    }
}
