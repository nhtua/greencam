//! Demand-driven AI inference contracts (AM-3, AM-6, AM-18, AM-28, AM-31).

use std::borrow::Cow;
use std::error::Error;
use std::fmt;

use crate::frame::{FrameLayout, FrameSeq, LetterboxUv};

/// Vision capability identifier requested by active effects or host features.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
#[repr(u32)]
pub enum CapabilityId {
    Matting = 0,
    Hands = 1,
    Face = 2,
    Pose = 3,
}

/// ONNX Execution Provider names in preference-chain order (`AM-28`, extended with
/// AMD `MIGraphX`/`ROCm` and cross-vendor `WebGPU` EPs).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum EpName {
    TensorRt,
    Cuda,
    MiGraphX,
    Rocm,
    CoreMl,
    DirectMl,
    OpenVino,
    WebGpu,
    Xnnpack,
    Cpu,
}

impl EpName {
    /// Execution provider fallback chain in preference order.
    pub const PREFERENCE_CHAIN: [Self; 10] = [
        Self::TensorRt,
        Self::Cuda,
        Self::MiGraphX,
        Self::Rocm,
        Self::CoreMl,
        Self::DirectMl,
        Self::OpenVino,
        Self::WebGpu,
        Self::Xnnpack,
        Self::Cpu,
    ];
}

impl fmt::Display for EpName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            Self::TensorRt => "TensorRT",
            Self::Cuda => "CUDA",
            Self::MiGraphX => "MIGraphX",
            Self::Rocm => "ROCm",
            Self::CoreMl => "CoreML",
            Self::DirectMl => "DirectML",
            Self::OpenVino => "OpenVINO",
            Self::WebGpu => "WebGPU",
            Self::Xnnpack => "XNNPACK",
            Self::Cpu => "CPU",
        };
        f.write_str(name)
    }
}

/// `ModelLoadFailed` text when no model file exists at the default path:
/// shown alone, without the "model load failed" prefix.
pub const NO_MODEL_INSTALLED: &str =
    "No AI models available. Use the Model Manager to install one.";

/// Exact six pipeline-side errors (FROZEN, AM-3, AM-6, AM-18). Never a `SinkState`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PipelineError {
    ModelLoadFailed(Cow<'static, str>),
    ModelRunFailed(EpName),
    ShaderRejected(Cow<'static, str>),
    PluginTrapped(Cow<'static, str>),
    ProviderUnavailable(Cow<'static, str>),
    AssetBudgetExceeded(Cow<'static, str>),
}

impl fmt::Display for PipelineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ModelLoadFailed(msg) if msg == NO_MODEL_INSTALLED => f.write_str(msg),
            Self::ModelLoadFailed(msg) => write!(f, "model load failed: {msg}"),
            Self::ModelRunFailed(ep) => write!(f, "model run failed on provider {ep}"),
            Self::ShaderRejected(msg) => write!(f, "shader rejected: {msg}"),
            Self::PluginTrapped(msg) => write!(f, "plugin trapped: {msg}"),
            Self::ProviderUnavailable(msg) => write!(f, "provider unavailable: {msg}"),
            Self::AssetBudgetExceeded(msg) => write!(f, "asset budget exceeded: {msg}"),
        }
    }
}

impl Error for PipelineError {}

/// Element data layout expected by a [`VisionModel`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum DType {
    Rgb8,
    Rgba8,
    R8,
    F32,
}

/// Input tensor shape and element type required by a [`VisionModel`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TensorSpec {
    pub width: u32,
    pub height: u32,
    pub channels: u32,
    pub dtype: DType,
}

/// Hand chirality predicted alongside hand landmarks.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[repr(u32)]
pub enum Handedness {
    #[default]
    Left = 0,
    Right = 1,
}

/// Single normalized 3D keypoint (`#[repr(C)]`, ABI-ready).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct Landmark3D {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

/// 21 normalized 3D hand keypoints + confidence + handedness (`#[repr(C)]`, ABI-ready for Tier 2).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct HandLandmarks {
    pub points: [Landmark3D; 21],
    pub confidence: f32,
    pub handedness: Handedness,
}

/// Bitmask of host-classified gesture hints (AM-31).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
#[repr(transparent)]
pub struct GestureFlags(pub u32);

impl GestureFlags {
    /// No gesture flags set.
    pub const NONE: Self = Self(0);
    /// Open palm held steady.
    pub const PALM_HOLD: Self = Self(1 << 0);
    /// Open palm detected.
    pub const PALM_OPEN: Self = Self(1 << 1);
    /// Thumb-index pinch detected.
    pub const PINCH: Self = Self(1 << 2);
    /// Closed fist detected.
    pub const FIST: Self = Self(1 << 3);

    /// Returns `true` when no gesture bits are set.
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Returns `true` if all bits in `other` are set in `self`.
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    /// Sets all bits from `other` into `self`.
    pub const fn insert(&mut self, other: Self) {
        self.0 |= other.0;
    }

    /// Returns the bitwise union of `self` and `other`.
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

/// Typed output produced by running a [`VisionModel`].
// `[Option<HandLandmarks>; 2]` is kept inline by spec (no heap allocation on hand-tracking frames).
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq)]
pub enum ModelOutput {
    Mask {
        data: Vec<u8>,
        layout: FrameLayout,
        pts_ns: u64,
    },
    Hands {
        hands: [Option<HandLandmarks>; 2],
        gestures: GestureFlags,
        pts_ns: u64,
    },
}

/// Latest hand-tracking snapshot shared with effects and plugins.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TrackingFrame {
    pub hands: [Option<HandLandmarks>; 2],
    pub gestures: GestureFlags,
    pub pts_ns: u64,
    pub provider: EpName,
}

/// Pixel layout of a matting channel snapshot.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum MaskFormat {
    /// 1 byte/px alpha matte (BiRefNet-lite, PP-MattingV2, PP-HumanSegV2-Lite).
    #[default]
    AlphaR8,
    /// 4 bytes/px: RGB = RVM `fgr`, A = RVM `pha`.
    FgrAlphaRgba8,
}

impl MaskFormat {
    /// Bytes per pixel for this mask format.
    pub const fn bytes_per_pixel(self) -> usize {
        match self {
            Self::AlphaR8 => 1,
            Self::FgrAlphaRgba8 => 4,
        }
    }
}

/// Pre-allocated RGB8 model-input slot transferred via `TripleMailbox<ModelInputFrame>`.
#[derive(Clone, Debug, Default)]
pub struct ModelInputFrame {
    pub rgb8: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub uv_rect: LetterboxUv,
    pub seq: FrameSeq,
    pub pts_ns: u64,
}

/// Pre-allocated matting channel snapshot transferred via `TripleMailbox<MatteChannelFrame>`.
#[derive(Clone, Debug)]
pub struct MatteChannelFrame {
    pub data: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub format: MaskFormat,
    pub uv_rect: LetterboxUv,
    pub seq: FrameSeq,
    pub pts_ns: u64,
    pub provider: EpName,
}

impl Default for MatteChannelFrame {
    fn default() -> Self {
        Self {
            data: Vec::new(),
            width: 0,
            height: 0,
            format: MaskFormat::default(),
            uv_rect: LetterboxUv::IDENTITY,
            seq: FrameSeq::default(),
            pts_ns: 0,
            provider: EpName::Cpu,
        }
    }
}

/// Extensible structured-data channel contract for face detection (M7+ / v2.2+).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FaceChannelFrame {
    pub detected: bool,
    pub bbox_uv: [f32; 4],
    pub pts_ns: u64,
    pub provider: EpName,
}

impl Default for FaceChannelFrame {
    fn default() -> Self {
        Self {
            detected: false,
            bbox_uv: [0.0; 4],
            pts_ns: 0,
            provider: EpName::Cpu,
        }
    }
}

/// Extensible structured-data channel contract for pose detection (M7+ / v2.2+).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PoseChannelFrame {
    pub detected: bool,
    pub pts_ns: u64,
    pub provider: EpName,
}

impl Default for PoseChannelFrame {
    fn default() -> Self {
        Self {
            detected: false,
            pts_ns: 0,
            provider: EpName::Cpu,
        }
    }
}

/// Synchronous inference contract executed on the dedicated AI worker thread.
pub trait VisionModel: Send {
    fn id(&self) -> &str;
    fn capability(&self) -> CapabilityId;
    fn input_spec(&self) -> TensorSpec;
    fn infer(
        &mut self,
        input: &[u8],
        layout: FrameLayout,
        pts_ns: u64,
    ) -> Result<ModelOutput, PipelineError>;
    /// Zero-allocation inference reusing caller-owned `out` buffers (default delegates to `infer`).
    fn infer_into(
        &mut self,
        input: &[u8],
        layout: FrameLayout,
        pts_ns: u64,
        out: &mut ModelOutput,
    ) -> Result<(), PipelineError> {
        *out = self.infer(input, layout, pts_ns)?;
        Ok(())
    }
    fn reset_state(&mut self);
}

const _: () = assert!(core::mem::size_of::<Landmark3D>() == 12);
const _: () = assert!(core::mem::size_of::<HandLandmarks>() == 260);
const _: () = assert!(core::mem::size_of::<GestureFlags>() == 4);

#[cfg(test)]
mod tests {
    #[test]
    fn no_model_installed_shows_without_the_load_failed_prefix() {
        let err = super::PipelineError::ModelLoadFailed(super::NO_MODEL_INSTALLED.into());
        assert_eq!(err.to_string(), super::NO_MODEL_INSTALLED);
    }

    use super::*;
    use crate::frame::FrameFormat;

    #[test]
    fn ep_preference_chain_matches_am28_order() {
        assert_eq!(
            EpName::PREFERENCE_CHAIN,
            [
                EpName::TensorRt,
                EpName::Cuda,
                EpName::MiGraphX,
                EpName::Rocm,
                EpName::CoreMl,
                EpName::DirectMl,
                EpName::OpenVino,
                EpName::WebGpu,
                EpName::Xnnpack,
                EpName::Cpu,
            ]
        );
    }

    #[test]
    fn gesture_flags_bitmask_operations() {
        assert!(GestureFlags::NONE.is_empty());
        assert_eq!(GestureFlags::NONE.0, 0);
        assert_eq!(GestureFlags::PALM_HOLD.0, 1 << 0);
        assert_eq!(GestureFlags::PALM_OPEN.0, 1 << 1);
        assert_eq!(GestureFlags::PINCH.0, 1 << 2);
        assert_eq!(GestureFlags::FIST.0, 1 << 3);

        let mut flags = GestureFlags::NONE;
        assert!(flags.contains(GestureFlags::NONE));
        assert!(!flags.contains(GestureFlags::PINCH));

        flags.insert(GestureFlags::PALM_HOLD);
        assert!(!flags.is_empty());
        assert!(flags.contains(GestureFlags::PALM_HOLD));
        assert!(!flags.contains(GestureFlags::PINCH));

        let combined = flags.union(GestureFlags::PINCH).union(GestureFlags::FIST);
        assert!(combined.contains(GestureFlags::PALM_HOLD));
        assert!(combined.contains(GestureFlags::PINCH));
        assert!(combined.contains(GestureFlags::FIST));
        assert!(!combined.contains(GestureFlags::PALM_OPEN));
        assert!(combined.contains(GestureFlags::PALM_HOLD.union(GestureFlags::PINCH)));
    }

    #[test]
    fn pipeline_error_display_covers_all_six_variants() {
        let cases = [
            (
                PipelineError::ModelLoadFailed(Cow::Borrowed("missing model")),
                "model load failed: missing model",
            ),
            (
                PipelineError::ModelRunFailed(EpName::DirectMl),
                "model run failed on provider DirectML",
            ),
            (
                PipelineError::ShaderRejected(Cow::Borrowed("invalid wgsl")),
                "shader rejected: invalid wgsl",
            ),
            (
                PipelineError::PluginTrapped(Cow::Borrowed("oob memory")),
                "plugin trapped: oob memory",
            ),
            (
                PipelineError::ProviderUnavailable(Cow::Borrowed("no cuda runtime")),
                "provider unavailable: no cuda runtime",
            ),
            (
                PipelineError::AssetBudgetExceeded(Cow::Borrowed("over 64 KiB")),
                "asset budget exceeded: over 64 KiB",
            ),
        ];

        for (err, expected) in cases {
            assert_eq!(err.to_string(), expected);
            let dyn_err: &dyn Error = &err;
            assert!(dyn_err.source().is_none());
        }
    }

    struct MockVisionModel {
        spec: TensorSpec,
        reset_count: u32,
    }

    impl VisionModel for MockVisionModel {
        fn id(&self) -> &str {
            "mock-hands"
        }

        fn capability(&self) -> CapabilityId {
            CapabilityId::Hands
        }

        fn input_spec(&self) -> TensorSpec {
            self.spec
        }

        fn infer(
            &mut self,
            input: &[u8],
            _layout: FrameLayout,
            pts_ns: u64,
        ) -> Result<ModelOutput, PipelineError> {
            if input.is_empty() {
                return Err(PipelineError::ModelRunFailed(EpName::Cpu));
            }
            Ok(ModelOutput::Hands {
                hands: [Some(HandLandmarks::default()), None],
                gestures: GestureFlags::PALM_OPEN,
                pts_ns,
            })
        }

        fn reset_state(&mut self) {
            self.reset_count += 1;
        }
    }

    #[test]
    fn vision_model_trait_is_send_and_usable_across_threads() {
        fn assert_send<T: Send + ?Sized>() {}
        assert_send::<dyn VisionModel>();
        assert_send::<MockVisionModel>();

        let model: Box<dyn VisionModel> = Box::new(MockVisionModel {
            spec: TensorSpec {
                width: 256,
                height: 256,
                channels: 3,
                dtype: DType::Rgb8,
            },
            reset_count: 0,
        });

        let handle = std::thread::spawn(move || {
            let mut model = model;
            assert_eq!(model.id(), "mock-hands");
            assert_eq!(model.capability(), CapabilityId::Hands);
            let layout = FrameLayout {
                width: 256,
                height: 256,
                stride_bytes: 256 * 4,
                format: FrameFormat::Rgba8Unorm,
            };
            let out = model.infer(&[1, 2, 3], layout, 42).unwrap();
            model.reset_state();
            out
        });

        let out = handle.join().unwrap();
        assert_eq!(
            out,
            ModelOutput::Hands {
                hands: [Some(HandLandmarks::default()), None],
                gestures: GestureFlags::PALM_OPEN,
                pts_ns: 42,
            }
        );
    }

    #[test]
    fn infer_into_default_delegates_to_infer_and_propagates_errors() {
        let mut model = MockVisionModel {
            spec: TensorSpec {
                width: 256,
                height: 256,
                channels: 3,
                dtype: DType::Rgb8,
            },
            reset_count: 0,
        };
        let layout = FrameLayout {
            width: 256,
            height: 256,
            stride_bytes: 256 * 4,
            format: FrameFormat::Rgba8Unorm,
        };
        let mut out = ModelOutput::Mask {
            data: Vec::new(),
            layout,
            pts_ns: 0,
        };

        model.infer_into(&[1, 2, 3], layout, 99, &mut out).unwrap();
        assert_eq!(
            out,
            ModelOutput::Hands {
                hands: [Some(HandLandmarks::default()), None],
                gestures: GestureFlags::PALM_OPEN,
                pts_ns: 99,
            }
        );

        let err = model.infer_into(&[], layout, 100, &mut out).unwrap_err();
        assert_eq!(err, PipelineError::ModelRunFailed(EpName::Cpu));
    }

    #[test]
    fn channel_frame_defaults_and_mask_format_bpp() {
        assert_eq!(MaskFormat::default(), MaskFormat::AlphaR8);
        assert_eq!(MaskFormat::AlphaR8.bytes_per_pixel(), 1);
        assert_eq!(MaskFormat::FgrAlphaRgba8.bytes_per_pixel(), 4);

        let input = ModelInputFrame::default();
        assert!(input.rgb8.is_empty());
        assert_eq!(input.uv_rect, LetterboxUv::IDENTITY);
        assert_eq!(input.seq, FrameSeq(0));
        assert_eq!(input.pts_ns, 0);

        let matte = MatteChannelFrame::default();
        assert!(matte.data.is_empty());
        assert_eq!(matte.format, MaskFormat::AlphaR8);
        assert_eq!(matte.uv_rect, LetterboxUv::IDENTITY);
        assert_eq!(matte.provider, EpName::Cpu);

        let face = FaceChannelFrame::default();
        assert!(!face.detected);
        assert_eq!(face.bbox_uv, [0.0; 4]);
        assert_eq!(face.provider, EpName::Cpu);

        let pose = PoseChannelFrame::default();
        assert!(!pose.detected);
        assert_eq!(pose.pts_ns, 0);
        assert_eq!(pose.provider, EpName::Cpu);
    }
}
