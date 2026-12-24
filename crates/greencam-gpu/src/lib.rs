//! GreenCam v2 GPU ingest, unpack, and compositing pipeline.

// M2 render-framework modules (plan Task 1). Stubs are declared now so later parallel
// waves fill them without touching this file; each lands with its own task's commit.
pub mod ai_input;
pub mod cache;
pub mod compositor;
pub mod ingest;
pub mod limits;
pub mod lint;
pub mod matte;
pub mod output;
pub mod recovery;
pub mod targets;
pub mod texture;

pub use ai_input::{ModelInputPipeline, MODEL_INPUT_RING_SLOTS};

pub use compositor::{FilterPluginShaderDesc, PluginShaderDesc};
pub use ingest::{
    align_copy_bytes, create_camera_base_texture, CaptureIngestWriter, GpuContext, GpuInitError,
    IngestError, IngestPipeline, IngestStagingRing, UnpackInputFormat, UnpackPass, UnpackPipelines,
    UnpackUniforms,
};
pub use limits::{verify_uniform_limits, UniformLimitReport};
pub use output::{decode_watermark_seq_yuyv, PackError, PackPass, PackPipelines, PackUniforms};

#[cfg(test)]
mod tests {
    #[test]
    fn ingest_ring_slots_smoke() {
        const { assert!(greencam_core::budget::INGEST_RING_SLOTS > 0) };
    }
}
