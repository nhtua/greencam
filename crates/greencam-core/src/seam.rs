//! OS-blind and GPU-blind host I/O seam contracts (AM-2, AM-5, AM-9, AM-29, AM-33).

use core::fmt;
use std::borrow::Cow;

use crate::frame::{FrameFormat, FrameLayout, FrameSeq, YuvColorSpace};

/// Stable hardware capture request. Internals are OPEN (AM-23) and refined at M1.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CaptureReq {
    /// Stable hardware identifier (`bus_info` on Linux, `uniqueID` on macOS,
    /// `SYMBOLIC_LINK` on Windows; `None` selects the default device). Never an integer index (AM-33).
    pub device_id: Option<String>,
    /// Requested frame width in pixels.
    pub width: u32,
    /// Requested frame height in pixels.
    pub height: u32,
    /// Requested frame rate in frames per second.
    pub fps: u32,
    /// Ordered preference list for deterministic fallback ranking (AM-33).
    pub preferred_formats: Vec<FrameFormat>,
    /// Finding 17 (AM-33): the codec preference the capture-mode control
    /// expresses. `true` ranks MJPG ahead of the raw YUV formats during
    /// negotiation (many cameras only expose MJPG at high resolution/fps);
    /// `false` keeps MJPG as the last-resort fallback.
    pub prefer_mjpg: bool,
}

/// Metadata returned with each captured frame (FROZEN, AM-29, AM-33).
/// Raw/YUV bytes live in the Render-owned 3-slot `MAP_WRITE | COPY_SRC` staging ring.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CapturedMeta {
    pub seq: FrameSeq,
    pub pts_ns: u64,
    pub layout: FrameLayout,
    pub color: YuvColorSpace,
}

/// Output payload over an acquired 4-slot readback mailbox slice (FROZEN, AM-29, AM-33).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OutputFrame<'a> {
    pub seq: FrameSeq,
    pub pts_ns: u64,
    pub layout: FrameLayout,
    pub bytes: &'a [u8],
}

/// Exact three output sink kinds (FROZEN, §9.1, §9.4).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum SinkKind {
    Preview,
    VirtualCamera,
    Bridge,
}

/// Machine-readable permission denial detail (FROZEN, AM-2, AM-9).
/// Reserved strictly for OS policy values; never used for shader lint.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum DeniedBy {
    Policy,
    Tcc,
    Consent,
    Portal,
}

/// Exact seven UI-facing host states (FROZEN, §9.5, AM-2, AM-9).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SinkState {
    Ready,
    PermissionDenied {
        denied_by: DeniedBy,
        remediation: Cow<'static, str>,
    },
    NeedsSystemInstall {
        remediation: Cow<'static, str>,
    },
    DeviceBusy,
    DeviceLost,
    ProducerNotConnected,
    GpuDeviceLost,
}

/// Exact seven seam-facing errors (FROZEN, AM-9). Never wraps raw `std::io::Error`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum HostError {
    PermissionDenied {
        denied_by: DeniedBy,
        remediation: Cow<'static, str>,
    },
    NeedsSystemInstall {
        remediation: Cow<'static, str>,
    },
    DeviceBusy,
    DeviceLost,
    ProducerNotConnected,
    /// Build/config HAL backend mismatch (§9.1 rule 3). Maps to `SinkState::NeedsSystemInstall` in UI.
    BackendMismatch {
        remediation: Cow<'static, str>,
    },
    GpuDeviceLost,
}

impl From<HostError> for SinkState {
    fn from(err: HostError) -> Self {
        match err {
            HostError::PermissionDenied {
                denied_by,
                remediation,
            } => Self::PermissionDenied {
                denied_by,
                remediation,
            },
            HostError::NeedsSystemInstall { remediation }
            | HostError::BackendMismatch { remediation } => {
                Self::NeedsSystemInstall { remediation }
            }
            HostError::DeviceBusy => Self::DeviceBusy,
            HostError::DeviceLost => Self::DeviceLost,
            HostError::ProducerNotConnected => Self::ProducerNotConnected,
            HostError::GpuDeviceLost => Self::GpuDeviceLost,
        }
    }
}

impl fmt::Display for HostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PermissionDenied {
                denied_by,
                remediation,
            } => write!(f, "permission denied ({denied_by:?}): {remediation}"),
            Self::NeedsSystemInstall { remediation } => {
                write!(f, "system install required: {remediation}")
            }
            Self::DeviceBusy => f.write_str("device is busy"),
            Self::DeviceLost => f.write_str("device was lost"),
            Self::ProducerNotConnected => f.write_str("producer is not connected"),
            Self::BackendMismatch { remediation } => {
                write!(f, "backend mismatch: {remediation}")
            }
            Self::GpuDeviceLost => f.write_str("GPU device was lost"),
        }
    }
}

impl std::error::Error for HostError {}

/// OS-blind platform discriminator returned by `greencam-io::current_platform()` so
/// downstream crates (`greencam-ui`) select OS-specific remediation keys without
/// carrying any `target_os` cfg (`9.7-4`).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum HostPlatform {
    Linux,
    MacOs,
    Windows,
    Unknown,
}

/// Camera permission state queryable before `Capture::open` (OPEN item settled at M0, 06 §6).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum PermissionState {
    /// OS does not expose permission status before first open (e.g. macOS before prompt or sandboxed portal).
    Unknown,
    /// Camera access is confirmed available to this process.
    Granted,
    /// Camera access is explicitly denied by OS policy, TCC, consent toggle, or portal.
    Denied(DeniedBy),
    /// Platform/backend requires no permission prompt (e.g. `MockCapture` or already-permitted non-sandboxed node).
    NotRequired,
}

/// OS-blind camera capture seam implemented by platform backends in `greencam-io`.
pub trait Capture: Send {
    /// Opens the requested capture device and returns the negotiated frame layout.
    fn open(&mut self, req: CaptureReq) -> Result<FrameLayout, HostError>;
    /// Latest-frame-wins, never blocks. Writes captured frame bytes into Render-owned `dst`.
    fn poll(&mut self, dst: &mut [u8]) -> Result<Option<CapturedMeta>, HostError>;
    /// Queryable before `open` so the UI prompts deliberately (§9.1).
    fn permission(&self) -> PermissionState;
}

/// OS-blind output sink seam implemented by preview, virtual-camera, and bridge sinks.
pub trait Output: Send {
    /// Returns the kind of sink this output represents.
    fn kind(&self) -> SinkKind;
    /// Returns the current UI-facing sink state.
    fn state(&self) -> SinkState;
    /// Configures and starts the sink for the given output frame layout.
    fn start(&mut self, layout: FrameLayout) -> Result<(), HostError>;
    /// Runs on the Output Thread over an acquired mailbox slice: zero alloc, non-blocking, drops if behind.
    fn submit(&mut self, frame: OutputFrame<'_>) -> Result<(), HostError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockCapture {
        permission: PermissionState,
        opened: Option<FrameLayout>,
    }

    impl Capture for MockCapture {
        fn open(&mut self, req: CaptureReq) -> Result<FrameLayout, HostError> {
            let format = req
                .preferred_formats
                .first()
                .copied()
                .unwrap_or(FrameFormat::Rgba8Unorm);
            let layout = FrameLayout {
                width: req.width,
                height: req.height,
                stride_bytes: u32::try_from(format.min_row_bytes(req.width))
                    .expect("row stride fits u32"),
                format,
            };
            self.opened = Some(layout);
            Ok(layout)
        }

        fn poll(&mut self, dst: &mut [u8]) -> Result<Option<CapturedMeta>, HostError> {
            let Some(layout) = self.opened else {
                return Err(HostError::DeviceLost);
            };
            if dst.len() < layout.byte_len() {
                return Ok(None);
            }
            Ok(Some(CapturedMeta {
                seq: FrameSeq(1),
                pts_ns: 1_000,
                layout,
                color: YuvColorSpace::for_raw_yuv(layout.height),
            }))
        }

        fn permission(&self) -> PermissionState {
            self.permission
        }
    }

    struct MockOutput {
        kind: SinkKind,
        state: SinkState,
        last_seq: Option<FrameSeq>,
    }

    impl Output for MockOutput {
        fn kind(&self) -> SinkKind {
            self.kind
        }

        fn state(&self) -> SinkState {
            self.state.clone()
        }

        fn start(&mut self, _layout: FrameLayout) -> Result<(), HostError> {
            self.state = SinkState::Ready;
            Ok(())
        }

        fn submit(&mut self, frame: OutputFrame<'_>) -> Result<(), HostError> {
            if frame.bytes.len() < frame.layout.byte_len() {
                return Err(HostError::ProducerNotConnected);
            }
            self.last_seq = Some(frame.seq);
            Ok(())
        }
    }

    #[test]
    fn host_error_maps_all_seven_variants_to_sink_state() {
        let cases = [
            (
                HostError::PermissionDenied {
                    denied_by: DeniedBy::Tcc,
                    remediation: Cow::Borrowed("grant camera access in System Settings"),
                },
                SinkState::PermissionDenied {
                    denied_by: DeniedBy::Tcc,
                    remediation: Cow::Borrowed("grant camera access in System Settings"),
                },
            ),
            (
                HostError::NeedsSystemInstall {
                    remediation: Cow::Borrowed("install v4l2loopback"),
                },
                SinkState::NeedsSystemInstall {
                    remediation: Cow::Borrowed("install v4l2loopback"),
                },
            ),
            (HostError::DeviceBusy, SinkState::DeviceBusy),
            (HostError::DeviceLost, SinkState::DeviceLost),
            (
                HostError::ProducerNotConnected,
                SinkState::ProducerNotConnected,
            ),
            (
                HostError::BackendMismatch {
                    remediation: Cow::Borrowed("reinstall matching camera extension"),
                },
                SinkState::NeedsSystemInstall {
                    remediation: Cow::Borrowed("reinstall matching camera extension"),
                },
            ),
            (HostError::GpuDeviceLost, SinkState::GpuDeviceLost),
        ];

        for (err, expected) in cases {
            assert_eq!(SinkState::from(err), expected);
        }
    }

    #[test]
    fn host_error_implements_display_and_std_error() {
        fn assert_std_error<E: std::error::Error>(err: &E) {
            assert!(err.source().is_none());
        }

        let errors = [
            HostError::PermissionDenied {
                denied_by: DeniedBy::Policy,
                remediation: Cow::Borrowed("enable camera policy"),
            },
            HostError::NeedsSystemInstall {
                remediation: Cow::Borrowed("install driver"),
            },
            HostError::DeviceBusy,
            HostError::DeviceLost,
            HostError::ProducerNotConnected,
            HostError::BackendMismatch {
                remediation: Cow::Borrowed("rebuild with matching HAL"),
            },
            HostError::GpuDeviceLost,
        ];

        for err in &errors {
            assert_std_error(err);
            let rendered = err.to_string();
            assert!(!rendered.is_empty());
        }

        assert!(errors[0].to_string().contains("enable camera policy"));
        assert!(errors[1].to_string().contains("install driver"));
        assert!(errors[5].to_string().contains("rebuild with matching HAL"));
    }

    #[test]
    fn capture_and_output_traits_require_send_and_work_across_threads() {
        fn assert_capture_send<T: Capture + ?Sized>() {}
        fn assert_output_send<T: Output + ?Sized>() {}

        assert_capture_send::<MockCapture>();
        assert_capture_send::<dyn Capture>();
        assert_output_send::<MockOutput>();
        assert_output_send::<dyn Output>();

        let mut capture: Box<dyn Capture> = Box::new(MockCapture {
            permission: PermissionState::NotRequired,
            opened: None,
        });
        let mut output: Box<dyn Output> = Box::new(MockOutput {
            kind: SinkKind::VirtualCamera,
            state: SinkState::ProducerNotConnected,
            last_seq: None,
        });

        let handle = std::thread::spawn(move || {
            assert_eq!(capture.permission(), PermissionState::NotRequired);
            let layout = capture
                .open(CaptureReq {
                    device_id: Some("usb-0000:00:14.0-1".to_owned()),
                    width: 4,
                    height: 2,
                    fps: 30,
                    preferred_formats: vec![FrameFormat::Rgba8Unorm],
                    prefer_mjpg: false,
                })
                .expect("mock capture open");

            let mut buf = vec![0u8; layout.byte_len()];
            let meta = capture
                .poll(&mut buf)
                .expect("mock capture poll")
                .expect("frame metadata");
            assert_eq!(meta.seq, FrameSeq(1));

            assert_eq!(output.kind(), SinkKind::VirtualCamera);
            assert_eq!(output.state(), SinkState::ProducerNotConnected);
            output.start(layout).expect("mock output start");
            assert_eq!(output.state(), SinkState::Ready);

            output
                .submit(OutputFrame {
                    seq: meta.seq,
                    pts_ns: meta.pts_ns,
                    layout: meta.layout,
                    bytes: &buf,
                })
                .expect("mock output submit");
        });

        handle.join().expect("thread join");
    }

    #[test]
    fn permission_state_carries_denied_by_variants() {
        assert_eq!(PermissionState::Unknown, PermissionState::Unknown);
        assert_eq!(PermissionState::Granted, PermissionState::Granted);
        assert_eq!(PermissionState::NotRequired, PermissionState::NotRequired);

        for denied_by in [
            DeniedBy::Policy,
            DeniedBy::Tcc,
            DeniedBy::Consent,
            DeniedBy::Portal,
        ] {
            let state = PermissionState::Denied(denied_by);
            assert!(matches!(state, PermissionState::Denied(source) if source == denied_by));
        }
    }
}
