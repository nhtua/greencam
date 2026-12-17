//! GreenCam v2 GPU ingest, unpack, and compositing pipeline.

pub mod ingest;

pub use ingest::{
    align_copy_bytes, create_camera_base_texture, CaptureIngestWriter, GpuContext, GpuInitError,
    IngestError, IngestPipeline, IngestStagingRing, UnpackInputFormat, UnpackPass, UnpackPipelines,
    UnpackUniforms,
};

#[cfg(test)]
mod tests {
    #[test]
    fn ingest_ring_slots_smoke() {
        const { assert!(greencam_core::budget::INGEST_RING_SLOTS > 0) };
    }
}
