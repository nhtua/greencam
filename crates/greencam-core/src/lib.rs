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
pub mod logging;
pub mod mailbox;
pub mod metrics;
pub mod mock;
pub mod seam;

/// The one app-folder identity `(qualifier, organization, application)` passed to every
/// `directories::ProjectDirs::from` call (decision D7, spec §8.1).
///
/// * Linux: `directories` ignores qualifier and organization and lowercases the application,
///   so folders stay `~/.local/share/greencam`, `~/.config/greencam`, `~/.cache/greencam`.
/// * macOS: `~/Library/Application Support/com.greencam.GreenCam` and
///   `~/Library/Caches/com.greencam.GreenCam`, matching the bundle identifier.
pub const APP_DIRS_ID: (&str, &str, &str) = ("com", "greencam", "GreenCam");

pub use abi::{
    FrameContext, SilhouetteFrame, SilhouetteSummary, UpdateResult, WasmTrackingInput,
    WasmUpdateInputHeader, HOST_API_VERSION, MAX_UNIFORM_BYTES, SILHOUETTE_GRID_H,
    SILHOUETTE_GRID_LEN, SILHOUETTE_GRID_W, UPDATE_RESULT_MAGIC, WASM_INPUT_HEADER_BYTES,
    WASM_OUTPUT_HEADER_BYTES,
};
pub use frame::{
    FrameFormat, FrameLayout, FrameSeq, LetterboxUv, YuvColorSpace, YuvMatrix, YuvRange,
};
pub use inference::{
    CapabilityId, DType, EpName, FaceChannelFrame, GestureFlags, HandLandmarks, Handedness,
    Landmark3D, MaskFormat, MatteChannelFrame, ModelInputFrame, ModelOutput, PipelineError,
    PoseChannelFrame, TensorSpec, TrackingFrame, VisionModel, NO_MODEL_INSTALLED,
};
pub use layer::{
    AspectMode, BlendMode, LayerInstance, LayerKind, LayerScope, MatteEdge, MatteEdgeBand,
    ModelInputPreset, OutputOrientation, OutputPreset, ParamValue, PassScale, PipelineConfig,
};
pub use logging::{LogChannel, LogConfigSnapshot, LogEntry, LogLevel, MAX_LOG_ENTRIES};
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
