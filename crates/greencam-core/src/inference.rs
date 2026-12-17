//! Demand-driven AI inference contracts (AM-3, AM-6, AM-18, AM-28, AM-31).

use std::borrow::Cow;
use std::error::Error;
use std::fmt;

use crate::frame::FrameLayout;

/// Vision capability identifier requested by active effects or host features.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
#[repr(u32)]
pub enum CapabilityId {
    Matting = 0,
    Hands = 1,
    Face = 2,
    Pose = 3,
}

/// Exact seven ONNX Execution Provider names in preference-chain vocabulary (FROZEN, AM-18, AM-28).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum EpName {
    TensorRt,
    Cuda,
    CoreMl,
    DirectMl,
    OpenVino,
    Xnnpack,
    Cpu,
}

impl EpName {
    /// Execution provider fallback chain in exact AM-28 preference order.
    pub const PREFERENCE_CHAIN: [Self; 7] = [
        Self::TensorRt,
        Self::Cuda,
        Self::CoreMl,
        Self::DirectMl,
        Self::OpenVino,
        Self::Xnnpack,
        Self::Cpu,
    ];
}

impl fmt::Display for EpName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            Self::TensorRt => "TensorRT",
            Self::Cuda => "CUDA",
            Self::CoreMl => "CoreML",
            Self::DirectMl => "DirectML",
            Self::OpenVino => "OpenVINO",
            Self::Xnnpack => "XNNPACK",
            Self::Cpu => "CPU",
        };
        f.write_str(name)
    }
}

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
    fn reset_state(&mut self);
}

const _: () = assert!(core::mem::size_of::<Landmark3D>() == 12);
const _: () = assert!(core::mem::size_of::<HandLandmarks>() == 260);
const _: () = assert!(core::mem::size_of::<GestureFlags>() == 4);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::FrameFormat;

    #[test]
    fn ep_preference_chain_matches_am28_order() {
        assert_eq!(
            EpName::PREFERENCE_CHAIN,
            [
                EpName::TensorRt,
                EpName::Cuda,
                EpName::CoreMl,
                EpName::DirectMl,
                EpName::OpenVino,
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
}
