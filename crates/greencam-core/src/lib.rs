//! Shared types and lock-free contracts for the GreenCam v2 pipeline.
//!
//! This crate links zero runtime dependencies: no `wgpu`, no ONNX runtime, no Wasm,
//! no camera framework, and no display server. Platform crates implement against these
//! contracts, and dependencies stay one-way (`greencam-ui` -> platform crates -> `greencam-core`).

pub mod abi;
pub mod budget;
pub mod frame;
pub mod inference;
pub mod layer;
pub mod mailbox;
pub mod metrics;
pub mod mock;
pub mod seam;

pub use abi::{
    FrameContext, UpdateResult, HOST_API_VERSION, MAX_UNIFORM_BYTES, UPDATE_RESULT_MAGIC,
};
pub use frame::{
    FrameFormat, FrameLayout, FrameSeq, LetterboxUv, YuvColorSpace, YuvMatrix, YuvRange,
};
pub use inference::{
    CapabilityId, DType, EpName, FaceChannelFrame, GestureFlags, HandLandmarks, Handedness,
    Landmark3D, MaskFormat, MatteChannelFrame, ModelInputFrame, ModelOutput, PipelineError,
    PoseChannelFrame, TensorSpec, TrackingFrame, VisionModel,
};
pub use layer::{
    AspectMode, BlendMode, LayerInstance, LayerKind, LayerScope, MatteEdge, MatteEdgeBand,
    ModelInputPreset, OutputPreset, ParamValue, PassScale, PipelineConfig,
};
pub use mailbox::{
    triple_mailbox, triple_mailbox_with, IngestRing, ModelInputRing, SinkMailbox, TripleConsumer,
    TripleMailbox, TripleProducer,
};
pub use metrics::{StageHistogram, StageId, StageSummary, StageTimingRing, STAGE_RING_CAPACITY};
pub use mock::{MockCapture, MockCaptureMode, MockOutput};
pub use seam::{
    Capture, CaptureReq, CapturedMeta, DeniedBy, HostError, HostPlatform, Output, OutputFrame,
    PermissionState, SinkKind, SinkState,
};
