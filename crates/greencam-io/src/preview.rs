//! Preview sink and the §9.3 output degrade ladder: **VirtualCamera → Preview →
//! "no output" with a remediation string** (design doc §9.3, `01` §2 & §5).
//!
//! Preview is never a special case in code (`SinkKind::Preview`, `01` §2): it is the
//! only sink with no install/signing/registration/permission step, so it is always
//! the degradation target (§9.1 rule 2). In production (M5) `SinkKind::Preview`
//! renders zero-copy from the composited `GpuFrame` via `egui-wgpu` without
//! triggering `PackPass` or the readback ring; here [`PreviewSink`] satisfies the
//! uniform [`Output`] seam so [`OutputRouter`] can exercise the ladder headlessly.

use greencam_core::{FrameLayout, FrameSeq, HostError, Output, OutputFrame, SinkKind, SinkState};

/// Crate-wide test serialization for the countme zero-alloc windows: countme
/// counters are process-global, so a test in one module creating a sink must
/// never overlap a measurement window in another module (a router test creates
/// a `PreviewSink` wherever it runs).
#[cfg(test)]
pub(crate) mod test_lock {
    use std::sync::{Mutex, MutexGuard};

    static LOCK: Mutex<()> = Mutex::new(());

    /// Acquires the crate-wide test serialization lock (poison-tolerant).
    pub(crate) fn lock_tests() -> MutexGuard<'static, ()> {
        LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// `SinkKind::Preview` output sink: immediately `Ready`, zero-alloc `submit`.
#[derive(Debug)]
pub struct PreviewSink {
    negotiated: Option<FrameLayout>,
    frames_submitted: u64,
    last_seq: Option<FrameSeq>,
    last_pts_ns: u64,
    #[cfg(test)]
    _instance_count: countme::Count<Self>,
}

impl PreviewSink {
    /// Creates a preview sink that is `Ready` immediately (zero install/permission
    /// step, §9.1 rule 2).
    pub fn new() -> Self {
        Self {
            negotiated: None,
            frames_submitted: 0,
            last_seq: None,
            last_pts_ns: 0,
            #[cfg(test)]
            _instance_count: countme::Count::default(),
        }
    }

    /// The layout recorded by the most recent `start`, or `None` before start.
    pub fn negotiated_layout(&self) -> Option<FrameLayout> {
        self.negotiated
    }

    /// Whether `start` has been called at least once.
    pub fn is_started(&self) -> bool {
        self.negotiated.is_some()
    }

    /// Total frames accepted by `submit` since construction.
    pub fn frames_submitted(&self) -> u64 {
        self.frames_submitted
    }

    /// Sequence number of the most recently submitted frame, if any.
    pub fn last_seq(&self) -> Option<FrameSeq> {
        self.last_seq
    }

    /// `pts_ns` of the most recently submitted frame (`0` before the first frame).
    pub fn last_pts_ns(&self) -> u64 {
        self.last_pts_ns
    }
}

impl Default for PreviewSink {
    fn default() -> Self {
        Self::new()
    }
}

impl Output for PreviewSink {
    fn kind(&self) -> SinkKind {
        SinkKind::Preview
    }

    fn state(&self) -> SinkState {
        // Immediately Ready: zero install/permission step (§9.1 rule 2).
        SinkState::Ready
    }

    fn start(&mut self, layout: FrameLayout) -> Result<(), HostError> {
        self.negotiated = Some(layout);
        Ok(())
    }

    fn submit(&mut self, frame: OutputFrame<'_>) -> Result<(), HostError> {
        // Zero allocation: scalar bookkeeping only (AM-29).
        if frame.bytes.len() < frame.layout.byte_len() {
            return Err(HostError::ProducerNotConnected);
        }
        self.frames_submitted = self.frames_submitted.wrapping_add(1);
        self.last_seq = Some(frame.seq);
        self.last_pts_ns = frame.pts_ns;
        Ok(())
    }
}

/// Output-side diagnostics snapshot for the I/O bar and QA runner (`01` §5, AM-2,
/// AM-33).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct OutputDiagnostics {
    /// Name of the sink currently carrying frames (`"v4l2loopback"`, `"pipewire"`,
    /// `"preview"`), or `None` on the §9.3 "no output" rung.
    pub active_sink: Option<String>,
    /// Layout the active sinks were started with; for a virtual-camera sink the
    /// driver-negotiated `bytesperline` refines this through that sink's own
    /// diagnostics (`stride_bytes` carries it, AM-33).
    pub negotiated_layout: Option<FrameLayout>,
    /// The `v4l2loopback` sysfs `max_buffers` parameter when readable (`01` §5).
    pub max_buffers: Option<u32>,
    /// The note naming `pw-v4l2` for V4L2-only apps when the PipeWire sink is active
    /// (design doc §8.2.2); the PipeWire sink's diagnostics set it.
    pub pw_v4l2_note: Option<&'static str>,
}

impl OutputDiagnostics {
    /// PCIe readback byte ratio `packed_bytes / rgba_bytes` of the negotiated layout
    /// (`01` §4–§5): `0.5` for YUYV, `0.375` for NV12. `None` when nothing is
    /// negotiated or the frame is empty.
    pub fn pcie_byte_ratio(&self) -> Option<f64> {
        let layout = self.negotiated_layout?;
        let rgba_bytes = layout.width as usize * layout.height as usize * 4;
        if rgba_bytes == 0 {
            None
        } else {
            Some(layout.byte_len() as f64 / rgba_bytes as f64)
        }
    }
}

/// Whether a primary sink state moves the §9.3 ladder from `VirtualCamera` to
/// `Preview`. `ProducerNotConnected` is deliberately absent — that state retries
/// (`01` §6), it does not degrade.
fn degrades_ladder(state: &SinkState) -> bool {
    matches!(
        state,
        SinkState::PermissionDenied { .. }
            | SinkState::NeedsSystemInstall { .. }
            | SinkState::DeviceBusy
            | SinkState::DeviceLost
            | SinkState::GpuDeviceLost
    )
}

/// The §9.3 degrade ladder: **VirtualCamera → Preview → "no output" with a
/// remediation string** (design doc §9.3, `01` §5).
///
/// Owns an optional primary `VirtualCamera` sink (through the frozen [`Output`]
/// seam — the Linux sinks land in Tasks 4–5) plus an always-present
/// [`PreviewSink`]. While the primary is `Ready` both sinks are active
/// simultaneously; the first degrading failure records its exact [`SinkState`]
/// (with the verbatim remediation string) and degrades automatically to preview
/// while the pipeline keeps running without panicking.
pub struct OutputRouter {
    primary: Option<Box<dyn Output>>,
    primary_name: Option<String>,
    degraded: Option<SinkState>,
    preview: PreviewSink,
}

impl OutputRouter {
    /// A router with no primary sink: preview is the only output.
    pub fn new() -> Self {
        Self {
            primary: None,
            primary_name: None,
            degraded: None,
            preview: PreviewSink::new(),
        }
    }

    /// A router with a primary `VirtualCamera` sink, registered under `name` for
    /// diagnostics (the frozen `Output` seam carries no name accessor).
    pub fn with_primary(primary: Box<dyn Output>, name: impl Into<String>) -> Self {
        Self {
            primary: Some(primary),
            primary_name: Some(name.into()),
            degraded: None,
            preview: PreviewSink::new(),
        }
    }

    /// Starts preview (never fails) and then the primary. A degrading primary
    /// failure moves the ladder to preview instead of failing the pipeline (§9.3,
    /// §9.1 rule 2); `ProducerNotConnected` keeps the primary attached for retry.
    /// A `Ready` primary is never re-started: the QA runner starts the sink
    /// first to read its driver-negotiated layout (AM-33), and backends that
    /// hold a session (PipeWire) reject a second start — re-starting would
    /// degrade a healthy sink to `DeviceLost`.
    pub fn start(&mut self, layout: FrameLayout) {
        let _ = self.preview.start(layout);
        if let Some(mut primary) = self.primary.take() {
            if primary.state() == SinkState::Ready {
                // Already started (AM-33): attach it, do not re-start it.
                self.primary = Some(primary);
                return;
            }
            match primary.start(layout) {
                Ok(()) => self.primary = Some(primary),
                Err(err) => {
                    let state = SinkState::from(err);
                    if degrades_ladder(&state) {
                        self.degraded = Some(state);
                    } else {
                        self.primary = Some(primary);
                    }
                }
            }
        }
    }

    /// Forwards one frame to every active sink (AM-29: never blocks, never panics).
    /// A primary that reports a degrading state or fails to submit is degraded with
    /// its exact state retained; preview keeps the pipeline running.
    pub fn submit(&mut self, frame: OutputFrame<'_>) -> Result<(), HostError> {
        if let Some(mut primary) = self.primary.take() {
            let outcome: Result<(), SinkState> = match primary.state() {
                SinkState::Ready => match primary.submit(frame) {
                    Ok(()) => Ok(()),
                    Err(err) => {
                        let state = SinkState::from(err);
                        if degrades_ladder(&state) {
                            Err(state)
                        } else {
                            Ok(())
                        }
                    }
                },
                state if degrades_ladder(&state) => Err(state),
                // `ProducerNotConnected` etc.: skip the primary this frame, keep it
                // attached for the next one (`01` §6 retry rule).
                _ => Ok(()),
            };
            match outcome {
                Ok(()) => self.primary = Some(primary),
                // Degrading: the primary is dropped — the ladder sits on preview.
                Err(degraded) => self.degraded = Some(degraded),
            }
        }
        self.preview.submit(frame)
    }

    /// The exact [`SinkState`] (with its verbatim remediation string) preserved from
    /// the primary's first degrading failure, or `None` while the ladder has not
    /// degraded.
    pub fn degraded_state(&self) -> Option<&SinkState> {
        self.degraded.as_ref()
    }

    /// Current state of the attached primary sink, or `None` when no primary is
    /// attached or the ladder has degraded away from it.
    pub fn primary_state(&self) -> Option<SinkState> {
        self.primary.as_ref().map(|primary| primary.state())
    }

    /// Name of the sink currently carrying output (§9.3): the primary's registered
    /// name while it is `Ready`, `"preview"` when preview is the fallback (or the
    /// only sink), and `None` — the "no output" rung — before any sink is started.
    pub fn active_sink(&self) -> Option<&str> {
        if self.primary_state() == Some(SinkState::Ready) {
            self.primary_name.as_deref()
        } else if self.preview.is_started() {
            Some("preview")
        } else {
            None
        }
    }

    /// Snapshot of the current ladder rung for the I/O bar and QA runner (`01` §5).
    /// `max_buffers` and `pw_v4l2_note` stay `None` here; the Linux sinks fill them
    /// from sysfs and PipeWire diagnostics (`01` §5, design doc §8.2.2).
    pub fn diagnostics(&self) -> OutputDiagnostics {
        OutputDiagnostics {
            active_sink: self.active_sink().map(str::to_owned),
            negotiated_layout: self.preview.negotiated_layout(),
            max_buffers: None,
            pw_v4l2_note: None,
        }
    }

    /// The always-present preview fallback (§9.1 rule 2).
    pub fn preview(&self) -> &PreviewSink {
        &self.preview
    }
}

impl Default for OutputRouter {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;

    use greencam_core::{
        DeniedBy, FrameFormat, FrameLayout, FrameSeq, HostError, Output, OutputFrame, SinkKind,
        SinkState,
    };

    use crate::preview::test_lock::lock_tests;
    use crate::preview::{OutputDiagnostics, OutputRouter, PreviewSink};

    /// Small layout for frame-path tests (64x32 RGBA at a 256 B stride).
    const LAYOUT: FrameLayout = FrameLayout {
        width: 64,
        height: 32,
        stride_bytes: 256,
        format: FrameFormat::Rgba8Unorm,
    };

    /// 1080p YUYV at the standard driver stride — the PCIe-ratio case.
    const YUYV_1080P: FrameLayout = FrameLayout {
        width: 1920,
        height: 1080,
        stride_bytes: 3840,
        format: FrameFormat::Yuyv,
    };

    /// Verbatim `01` §6 remediation strings the router must preserve unchanged.
    const MODPROBE: &str = "sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1";
    const USERMOD: &str =
        "Add the camera device: run `sudo usermod -aG video $USER`, then sign out and back in.";

    /// Mock primary `VirtualCamera` sink with a configured start/submit outcome and
    /// a shared delivery counter, so tests can observe which sink a frame reached.
    struct MockPrimary {
        delivered: Arc<AtomicU64>,
        start_result: Result<(), HostError>,
        submit_result: Result<(), HostError>,
        state: SinkState,
    }

    impl MockPrimary {
        fn new(
            delivered: Arc<AtomicU64>,
            start_result: Result<(), HostError>,
            submit_result: Result<(), HostError>,
        ) -> Self {
            Self {
                delivered,
                start_result,
                submit_result,
                state: SinkState::ProducerNotConnected,
            }
        }

        fn healthy(delivered: Arc<AtomicU64>) -> Self {
            Self::new(delivered, Ok(()), Ok(()))
        }

        fn start_failing(delivered: Arc<AtomicU64>, err: HostError) -> Self {
            Self::new(delivered, Err(err), Ok(()))
        }
    }

    impl Output for MockPrimary {
        fn kind(&self) -> SinkKind {
            SinkKind::VirtualCamera
        }

        fn state(&self) -> SinkState {
            self.state.clone()
        }

        fn start(&mut self, _layout: FrameLayout) -> Result<(), HostError> {
            match &self.start_result {
                Ok(()) => self.state = SinkState::Ready,
                Err(err) => self.state = SinkState::from(err.clone()),
            }
            self.start_result.clone()
        }

        fn submit(&mut self, _frame: OutputFrame<'_>) -> Result<(), HostError> {
            self.delivered.fetch_add(1, Ordering::Relaxed);
            match &self.submit_result {
                Ok(()) => {
                    self.state = SinkState::Ready;
                    Ok(())
                }
                Err(err) => {
                    self.state = SinkState::from(err.clone());
                    Err(err.clone())
                }
            }
        }
    }

    fn frame(seq: u64, pts_ns: u64, layout: FrameLayout, bytes: &[u8]) -> OutputFrame<'_> {
        OutputFrame {
            seq: FrameSeq(seq),
            pts_ns,
            layout,
            bytes,
        }
    }

    /// Criterion (c): `PreviewSink` is immediately `Ready` and its `submit` allocates
    /// zero bytes (repo convention: `countme` instance counters, like M1's
    /// `MjpgDecoder`).
    #[test]
    fn preview_sink_is_ready_immediately_and_submit_is_zero_alloc() {
        let _guard = lock_tests();
        countme::enable(true);

        let mut preview = PreviewSink::new();
        assert_eq!(preview.kind(), SinkKind::Preview);
        // Immediately Ready: zero install/permission step (§9.1 rule 2).
        assert_eq!(preview.state(), SinkState::Ready);
        assert!(!preview.is_started());

        preview.start(LAYOUT).expect("preview start never fails");
        assert!(preview.is_started());
        assert_eq!(preview.negotiated_layout(), Some(LAYOUT));

        let buf = vec![0u8; LAYOUT.byte_len()];
        // Warmup frame before the steady-state countme baseline.
        preview
            .submit(frame(0, 0, LAYOUT, &buf))
            .expect("preview submit");

        let baseline = countme::get::<PreviewSink>();
        assert!(baseline.total > 0, "countme must be active");
        assert_eq!(baseline.live, 1);

        for seq in 1..=300u64 {
            preview
                .submit(frame(seq, seq * 33, LAYOUT, &buf))
                .expect("preview submit");
        }

        let after = countme::get::<PreviewSink>();
        assert_eq!(
            after.total - baseline.total,
            0,
            "PreviewSink::submit must allocate zero bytes"
        );
        assert_eq!(after.live, baseline.live);
        assert_eq!(preview.frames_submitted(), 301);
        assert_eq!(preview.last_seq(), Some(FrameSeq(300)));
        assert_eq!(preview.last_pts_ns(), 300 * 33);

        // A short frame is rejected without disturbing the accounting.
        let err = preview
            .submit(frame(301, 0, LAYOUT, &buf[..buf.len() - 1]))
            .expect_err("short frame rejected");
        assert_eq!(err, HostError::ProducerNotConnected);
        assert_eq!(preview.frames_submitted(), 301);
        assert_eq!(preview.last_seq(), Some(FrameSeq(300)));
    }

    /// Criterion (a): a `Ready` primary `VirtualCamera` and `Preview` coexist — both
    /// sinks are started simultaneously and every frame reaches both.
    #[test]
    fn virtual_camera_and_preview_coexist_simultaneously() {
        let _guard = lock_tests();
        let delivered = Arc::new(AtomicU64::new(0));
        let mut router = OutputRouter::with_primary(
            Box::new(MockPrimary::healthy(Arc::clone(&delivered))),
            "v4l2loopback",
        );

        router.start(LAYOUT);
        assert_eq!(router.primary_state(), Some(SinkState::Ready));
        assert_eq!(router.active_sink(), Some("v4l2loopback"));
        assert!(router.preview().is_started());
        assert_eq!(router.preview().state(), SinkState::Ready);
        assert_eq!(router.degraded_state(), None);

        let buf = vec![0u8; LAYOUT.byte_len()];
        for seq in 0..3 {
            router
                .submit(frame(seq, seq * 33, LAYOUT, &buf))
                .expect("router submit");
        }

        // Both sinks received every frame simultaneously.
        assert_eq!(delivered.load(Ordering::Relaxed), 3);
        assert_eq!(router.preview().frames_submitted(), 3);
        assert_eq!(router.degraded_state(), None);
    }

    /// Criterion (b): every degrading primary failure — `NeedsSystemInstall`,
    /// `PermissionDenied`, `DeviceBusy`, `DeviceLost`, `GpuDeviceLost` (plus
    /// `BackendMismatch`, which surfaces as `NeedsSystemInstall`, `01` §6) —
    /// preserves its exact `SinkState`/remediation string while the ladder degrades
    /// cleanly to `PreviewSink` without panicking.
    #[test]
    fn degrade_ladder_preserves_exact_state_for_every_primary_failure() {
        let cases: Vec<(HostError, SinkState)> = vec![
            (
                HostError::NeedsSystemInstall {
                    remediation: Cow::Borrowed(MODPROBE),
                },
                SinkState::NeedsSystemInstall {
                    remediation: Cow::Borrowed(MODPROBE),
                },
            ),
            (
                HostError::PermissionDenied {
                    denied_by: DeniedBy::Policy,
                    remediation: Cow::Borrowed(USERMOD),
                },
                SinkState::PermissionDenied {
                    denied_by: DeniedBy::Policy,
                    remediation: Cow::Borrowed(USERMOD),
                },
            ),
            (HostError::DeviceBusy, SinkState::DeviceBusy),
            (HostError::DeviceLost, SinkState::DeviceLost),
            (HostError::GpuDeviceLost, SinkState::GpuDeviceLost),
            (
                HostError::BackendMismatch {
                    remediation: Cow::Borrowed("rebuild with matching HAL"),
                },
                SinkState::NeedsSystemInstall {
                    remediation: Cow::Borrowed("rebuild with matching HAL"),
                },
            ),
        ];

        for (err, expected) in cases {
            let _guard = lock_tests();
            let buf = vec![0u8; LAYOUT.byte_len()];

            // Failure at `start()`: the ladder degrades before the first frame.
            let delivered = Arc::new(AtomicU64::new(0));
            let mut router = OutputRouter::with_primary(
                Box::new(MockPrimary::start_failing(
                    Arc::clone(&delivered),
                    err.clone(),
                )),
                "v4l2loopback",
            );
            router.start(LAYOUT);
            assert_eq!(router.degraded_state(), Some(&expected));
            assert_eq!(router.active_sink(), Some("preview"));
            assert!(router.preview().is_started());
            // The pipeline keeps running on preview without panicking.
            router
                .submit(frame(1, 33, LAYOUT, &buf))
                .expect("degraded router submit");
            assert_eq!(delivered.load(Ordering::Relaxed), 0);
            assert_eq!(router.preview().frames_submitted(), 1);
            assert_eq!(router.degraded_state(), Some(&expected));

            // Failure at `submit()` time (primary was `Ready`): same preservation.
            let mut failing = MockPrimary::healthy(Arc::clone(&delivered));
            failing.submit_result = Err(err);
            let mut router = OutputRouter::with_primary(Box::new(failing), "v4l2loopback");
            router.start(LAYOUT);
            assert_eq!(router.degraded_state(), None);
            router
                .submit(frame(1, 33, LAYOUT, &buf))
                .expect("degraded router submit");
            assert_eq!(router.degraded_state(), Some(&expected));
            assert_eq!(router.active_sink(), Some("preview"));
            assert_eq!(router.preview().frames_submitted(), 1);
        }
    }

    /// `ProducerNotConnected` is a retry state (`01` §6: "GreenCam retries every
    /// 2 s"), never a degrade trigger: the primary stays attached and preview keeps
    /// carrying frames.
    #[test]
    fn producer_not_connected_primary_retries_instead_of_degrading() {
        let _guard = lock_tests();
        let delivered = Arc::new(AtomicU64::new(0));
        let mut router = OutputRouter::with_primary(
            Box::new(MockPrimary::start_failing(
                Arc::clone(&delivered),
                HostError::ProducerNotConnected,
            )),
            "pipewire",
        );

        router.start(LAYOUT);
        assert_eq!(router.degraded_state(), None);
        assert_eq!(
            router.primary_state(),
            Some(SinkState::ProducerNotConnected)
        );

        let buf = vec![0u8; LAYOUT.byte_len()];
        router
            .submit(frame(1, 33, LAYOUT, &buf))
            .expect("router submit");
        // The primary was skipped this frame; preview carried it.
        assert_eq!(delivered.load(Ordering::Relaxed), 0);
        assert_eq!(router.preview().frames_submitted(), 1);
        assert_eq!(
            router.primary_state(),
            Some(SinkState::ProducerNotConnected)
        );
        assert_eq!(router.active_sink(), Some("preview"));
    }

    /// §9.3 rung 3: before any sink starts there is no active output ("no output"),
    /// and `OutputDiagnostics` records the active sink name, the negotiated layout,
    /// and the PCIe byte ratio (`packed_bytes / rgba_bytes`).
    #[test]
    fn no_output_rung_and_diagnostics_snapshot() {
        let _guard = lock_tests();

        // No output before start: no sink is active yet.
        let router = OutputRouter::new();
        assert_eq!(router.active_sink(), None);
        assert_eq!(router.primary_state(), None);
        let diag = router.diagnostics();
        assert_eq!(diag.active_sink, None);
        assert_eq!(diag.negotiated_layout, None);
        assert_eq!(diag.max_buffers, None);
        assert_eq!(diag.pw_v4l2_note, None);
        assert_eq!(diag.pcie_byte_ratio(), None);

        // Healthy primary: diagnostics name it and carry the 1080p YUYV layout
        // (`stride_bytes` is the driver `bytesperline`, AM-33) at its 50% PCIe ratio.
        let delivered = Arc::new(AtomicU64::new(0));
        let mut router = OutputRouter::with_primary(
            Box::new(MockPrimary::healthy(Arc::clone(&delivered))),
            "v4l2loopback",
        );
        router.start(YUYV_1080P);
        let diag = router.diagnostics();
        assert_eq!(diag.active_sink.as_deref(), Some("v4l2loopback"));
        assert_eq!(diag.negotiated_layout, Some(YUYV_1080P));
        assert_eq!(diag.max_buffers, None);
        assert_eq!(diag.pw_v4l2_note, None);
        assert!((diag.pcie_byte_ratio().expect("ratio") - 0.5).abs() < 1e-9);

        // NV12 1080p is 37.5% of RGBA bytes (`01` §4–§5).
        let nv12 = OutputDiagnostics {
            negotiated_layout: Some(FrameLayout {
                width: 1920,
                height: 1080,
                stride_bytes: 1920,
                format: FrameFormat::Nv12,
            }),
            ..OutputDiagnostics::default()
        };
        assert!((nv12.pcie_byte_ratio().expect("ratio") - 0.375).abs() < 1e-9);

        // Degraded: diagnostics flip to the preview rung.
        let mut router = OutputRouter::with_primary(
            Box::new(MockPrimary::start_failing(
                delivered,
                HostError::NeedsSystemInstall {
                    remediation: Cow::Borrowed(MODPROBE),
                },
            )),
            "v4l2loopback",
        );
        router.start(LAYOUT);
        let diag = router.diagnostics();
        assert_eq!(diag.active_sink.as_deref(), Some("preview"));
        assert_eq!(diag.negotiated_layout, Some(LAYOUT));
    }
}
