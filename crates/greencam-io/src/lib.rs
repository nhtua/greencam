//! GreenCam v2 platform capture and virtual-camera output backends.

#![deny(unsafe_code)]

use std::path::PathBuf;

use greencam_core::{FrameFormat, FrameLayout, YuvColorSpace};

pub mod frame_slot;
pub mod host;
pub mod mf_map;
pub mod mock;
pub mod negotiate;
// Pure AVFoundation mapping tables (M8 Task 13). Called only by the macOS
// capture backend; unit tests run on every OS (spec §4.1).
#[cfg_attr(
    not(all(target_os = "macos", feature = "backend-macos")),
    allow(dead_code)
)]
mod avfoundation_map;
// Pure stride-aware plane copies used by macOS (`copy_nv12`) and Windows
// (`copy_nv12`, `copy_plane_lock`, `copy_plane_lock2d`). Only the Windows
// backend exercises every helper; unit tests run on every OS (M8 spec §4.1).
#[cfg_attr(
    not(all(target_os = "windows", feature = "backend-windows")),
    allow(dead_code)
)]
mod plane_copy;
pub mod preview;
mod python_tools;
pub mod setup_helper;
#[cfg(feature = "desktop-shell")]
pub mod shell;
pub mod vcam_shm;

#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(all(target_os = "macos", feature = "backend-macos"))]
mod macos;
#[cfg(all(target_os = "windows", feature = "backend-windows"))]
mod windows;

/// M5 Task 2 (spec §6.1B): the OS-blind host facade `greencam-ui` uses to
/// enumerate/open devices and sinks without any `target_os` cfg of its own.
pub use host::{
    allow_bare_onnxruntime_fallback, capture_open_may_prompt, configure_background_command,
    create_output_sink, current_platform, default_output_format, diagnose_system_deps,
    enumerate_capture_devices, enumerate_output_sinks, onnxruntime_library_path, open_capture,
    prepare_runtime_library_dir, probe_capture_permission, python3_path,
    restrict_private_file_permissions, run_system_deps_setup, run_system_deps_setup_streaming,
    vcam_setup_helper_available, CaptureDeviceInfo, OutputSinkDescriptor,
    MF_VIRTUAL_CAMERA_SINK_ID, MOCK_DEVICE_ID, PIPEWIRE_SINK_ID, PREVIEW_SINK_ID,
    V4L2LOOPBACK_SINK_ID,
};
pub use setup_helper::{
    linux_os_label, linux_recipe_available, preview_install_command, DistroFamily, GpuVendor,
    SetupEvent, SetupResult, SystemDepsReport,
};

#[cfg(all(target_os = "linux", feature = "backend-linux"))]
pub use linux::{
    read_max_buffers_sysfs, CancelHandle, MjpgDecodeError, MjpgDecoder, V4l2Capture,
    V4l2LoopbackOutput, WaitOutcome, V4L2LOOPBACK_REMEDIATION,
};
#[cfg(all(target_os = "linux", feature = "sink-pipewire"))]
pub use linux::{PipeWireOutput, PIPEWIRE_DAEMON_REMEDIATION, PIPEWIRE_V4L2_HINT};
pub use preview::{OutputDiagnostics, OutputRouter, PreviewSink};

/// OS-native ingest pixel formats (owned by `greencam-io`, AM-1, 01 §4).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum RawCaptureFormat {
    Yuyv,
    Nv12,
    Mjpg,
    Rgba8,
    /// Windows Media Foundation `RGB32` / `ARGB32` (BGRA byte order in
    /// memory; 01 §4, M8/M9 Windows spec §5.3).
    Rgb32,
    /// macOS `420v` (`kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange`): NV12
    /// bytes, limited range (01 §4, M8 spec §5.3).
    Fmt420v,
    /// macOS `420f` (`kCVPixelFormatType_420YpCbCr8BiPlanarFullRange`): NV12
    /// bytes, full range (01 §4 name, M8 spec §5.3).
    Fmt420y,
}

impl RawCaptureFormat {
    /// Maps a pipeline `FrameFormat` to its corresponding raw capture format, if one exists.
    pub const fn from_frame_format(format: FrameFormat) -> Option<Self> {
        match format {
            FrameFormat::Yuyv => Some(Self::Yuyv),
            FrameFormat::Nv12 => Some(Self::Nv12),
            FrameFormat::Rgba8Unorm => Some(Self::Rgba8),
            FrameFormat::Bgra8Unorm => Some(Self::Rgb32),
            // Planar YUV is produced by MJPG decode, never requested from the device.
            FrameFormat::PlanarYuv420 | FrameFormat::PlanarYuv422 | FrameFormat::PlanarYuv444 => {
                None
            }
        }
    }

    /// Staging encoding of formats copied as-is (no decode). `None` for
    /// `Mjpg`: its decoded subsampling decides ([`MjpgSubsampling`]).
    pub const fn ingest_encoding(self) -> Option<IngestEncoding> {
        match self {
            Self::Yuyv => Some(IngestEncoding::Yuyv),
            Self::Nv12 | Self::Fmt420v | Self::Fmt420y => Some(IngestEncoding::Nv12),
            Self::Rgba8 | Self::Rgb32 => Some(IngestEncoding::Rgba8),
            Self::Mjpg => None,
        }
    }
}

/// Planar YUV subsampling produced by `tjDecompressToYUV2` (AM-29).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum MjpgSubsampling {
    Yuv420,
    Yuv422,
    Yuv444,
}

impl MjpgSubsampling {
    /// Converts decoded MJPEG subsampling into the staging buffer encoding contract.
    pub const fn to_ingest_encoding(self) -> IngestEncoding {
        match self {
            Self::Yuv420 => IngestEncoding::PlanarYuv420,
            Self::Yuv422 => IngestEncoding::PlanarYuv422,
            Self::Yuv444 => IngestEncoding::PlanarYuv444,
        }
    }

    /// Maps decoded MJPEG subsampling to the planar `FrameFormat` the staging
    /// buffer actually holds, so `CapturedMeta.layout` describes the real bytes
    /// (not the negotiate-time YUYV label) and the ingest unpack picks the right shader.
    pub const fn to_frame_format(self) -> FrameFormat {
        match self {
            Self::Yuv420 => FrameFormat::PlanarYuv420,
            Self::Yuv422 => FrameFormat::PlanarYuv422,
            Self::Yuv444 => FrameFormat::PlanarYuv444,
        }
    }
}

/// Exact decoded buffer encoding written into the Render-owned staging slot.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum IngestEncoding {
    Rgba8,
    Yuyv,
    Nv12,
    PlanarYuv420,
    PlanarYuv422,
    PlanarYuv444,
}

/// Discovered Linux V4L2 capture device metadata.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LinuxCaptureDevice {
    pub bus_info: String,
    pub card: String,
    pub driver: String,
    pub path: PathBuf,
}

/// Active capture decode/format visibility for diagnostics (AM-2, AM-14, 05 §4).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CaptureDiagnostics {
    pub device_id: String,
    pub card_name: String,
    pub raw_format: RawCaptureFormat,
    pub negotiated_layout: FrameLayout,
    pub negotiated_fps: u32,
    pub color: YuvColorSpace,
    pub decode_mode: &'static str,
}

#[cfg(test)]
mod tests {
    use greencam_core::FrameFormat;

    use super::{mock, IngestEncoding, MjpgSubsampling, RawCaptureFormat};

    #[test]
    fn mock_capture_smoke() {
        let _capture = mock::MockCapture::new();
    }

    #[test]
    fn mjpg_subsampling_maps_to_ingest_encoding() {
        assert_eq!(
            MjpgSubsampling::Yuv420.to_ingest_encoding(),
            IngestEncoding::PlanarYuv420
        );
        assert_eq!(
            MjpgSubsampling::Yuv422.to_ingest_encoding(),
            IngestEncoding::PlanarYuv422
        );
        assert_eq!(
            MjpgSubsampling::Yuv444.to_ingest_encoding(),
            IngestEncoding::PlanarYuv444
        );
    }

    #[test]
    fn raw_capture_format_from_frame_format_maps_supported_variants() {
        assert_eq!(
            RawCaptureFormat::from_frame_format(FrameFormat::Yuyv),
            Some(RawCaptureFormat::Yuyv)
        );
        assert_eq!(
            RawCaptureFormat::from_frame_format(FrameFormat::Nv12),
            Some(RawCaptureFormat::Nv12)
        );
        assert_eq!(
            RawCaptureFormat::from_frame_format(FrameFormat::Rgba8Unorm),
            Some(RawCaptureFormat::Rgba8)
        );
        assert_eq!(
            RawCaptureFormat::from_frame_format(FrameFormat::Bgra8Unorm),
            Some(RawCaptureFormat::Rgb32)
        );
        assert_eq!(
            RawCaptureFormat::from_frame_format(FrameFormat::PlanarYuv420),
            None
        );
    }

    #[test]
    fn raw_capture_format_ingest_encoding_maps_macos_420_to_nv12() {
        assert_eq!(
            RawCaptureFormat::Fmt420v.ingest_encoding(),
            Some(IngestEncoding::Nv12)
        );
        assert_eq!(
            RawCaptureFormat::Fmt420y.ingest_encoding(),
            Some(IngestEncoding::Nv12)
        );
        assert_eq!(
            RawCaptureFormat::Nv12.ingest_encoding(),
            Some(IngestEncoding::Nv12)
        );
        assert_eq!(
            RawCaptureFormat::Yuyv.ingest_encoding(),
            Some(IngestEncoding::Yuyv)
        );
        assert_eq!(
            RawCaptureFormat::Rgba8.ingest_encoding(),
            Some(IngestEncoding::Rgba8)
        );
        assert_eq!(
            RawCaptureFormat::Rgb32.ingest_encoding(),
            Some(IngestEncoding::Rgba8)
        );
        assert_eq!(RawCaptureFormat::Mjpg.ingest_encoding(), None);
    }
}
