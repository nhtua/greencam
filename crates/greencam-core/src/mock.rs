//! Headless mock capture and output backend (`01` §10, `06` §3).
//!
//! Pure-Rust synthetic implementations of [`Capture`] and [`Output`] with zero
//! steady-state heap allocations in `poll()` and `submit()`, enabling deterministic
//! integration tests and downstream UI/IO fault-path testing without hardware.

use std::borrow::Cow;

use crate::budget::FRAME_PERIOD_60HZ_NS;
use crate::frame::{FrameFormat, FrameLayout, FrameSeq, YuvColorSpace};
use crate::seam::{
    Capture, CaptureReq, CapturedMeta, HostError, Output, OutputFrame, PermissionState, SinkKind,
    SinkState,
};

/// Operating mode for [`MockCapture`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum MockCaptureMode {
    /// Pre-builds one deterministic synthetic `Rgba8Unorm` image in `open()` and copies
    /// it into `dst` on every `poll()` with zero heap allocation.
    #[default]
    FixedImage,
    /// Latest-frame-wins pushed queue: feeding `N` frames before `poll()` drops `N - 1`
    /// stale frames and yields only the newest pushed frame.
    Queued,
}

/// Headless synthetic [`Capture`] implementation over `FrameFormat::Rgba8Unorm` frames.
#[derive(Debug)]
pub struct MockCapture {
    mode: MockCaptureMode,
    permission: PermissionState,
    opened: Option<FrameLayout>,
    color: YuvColorSpace,
    frame_period_ns: u64,
    next_seq: FrameSeq,
    fixed_image: Vec<u8>,
    queued_buf: Vec<u8>,
    queued_meta: Option<CapturedMeta>,
    dropped_count: u64,
    open_error: Option<HostError>,
    poll_error: Option<HostError>,
}

impl MockCapture {
    /// Creates a new [`MockCapture`] in [`MockCaptureMode::FixedImage`] mode with
    /// [`PermissionState::NotRequired`].
    #[must_use]
    pub fn new() -> Self {
        Self::with_mode(MockCaptureMode::FixedImage)
    }

    /// Creates a new [`MockCapture`] in [`MockCaptureMode::FixedImage`] mode.
    #[must_use]
    pub fn fixed() -> Self {
        Self::with_mode(MockCaptureMode::FixedImage)
    }

    /// Creates a new [`MockCapture`] in [`MockCaptureMode::Queued`] latest-frame-wins mode.
    #[must_use]
    pub fn queued() -> Self {
        Self::with_mode(MockCaptureMode::Queued)
    }

    /// Creates a new [`MockCapture`] with the given [`MockCaptureMode`].
    #[must_use]
    pub fn with_mode(mode: MockCaptureMode) -> Self {
        Self {
            mode,
            permission: PermissionState::NotRequired,
            opened: None,
            color: YuvColorSpace::default(),
            frame_period_ns: FRAME_PERIOD_60HZ_NS,
            next_seq: FrameSeq(0),
            fixed_image: Vec::new(),
            queued_buf: Vec::new(),
            queued_meta: None,
            dropped_count: 0,
            open_error: None,
            poll_error: None,
        }
    }

    /// Configures the [`PermissionState`] reported before `open()`.
    #[must_use]
    pub fn with_permission(mut self, permission: PermissionState) -> Self {
        self.permission = permission;
        self
    }

    /// Updates the [`PermissionState`] reported by [`Capture::permission`].
    pub fn set_permission(&mut self, permission: PermissionState) {
        self.permission = permission;
    }

    /// Injects or clears a [`HostError`] returned by [`Capture::open`].
    pub fn set_open_error(&mut self, err: Option<HostError>) {
        self.open_error = err;
    }

    /// Injects or clears a [`HostError`] returned by [`Capture::poll`].
    pub fn set_poll_error(&mut self, err: Option<HostError>) {
        self.poll_error = err;
    }

    /// Returns the active capture mode.
    #[must_use]
    pub const fn mode(&self) -> MockCaptureMode {
        self.mode
    }

    /// Returns the negotiated [`FrameLayout`] if [`Capture::open`] has succeeded.
    #[must_use]
    pub const fn layout(&self) -> Option<FrameLayout> {
        self.opened
    }

    /// Returns the number of stale queued frames overwritten before being polled.
    #[must_use]
    pub const fn dropped_count(&self) -> u64 {
        self.dropped_count
    }

    /// Pushes a synthetic `Rgba8Unorm` frame into the latest-frame-wins slot.
    ///
    /// Switches the capture instance to [`MockCaptureMode::Queued`] if it was not already.
    /// Feeding `N` frames before calling [`Capture::poll`] drops `N - 1` stale frames
    /// without blocking. Returns `Err(HostError::DeviceLost)` if not opened or if
    /// `bytes.len()` does not match `layout.byte_len()`.
    pub fn push_frame(&mut self, bytes: &[u8]) -> Result<CapturedMeta, HostError> {
        let Some(layout) = self.opened else {
            return Err(HostError::DeviceLost);
        };
        let byte_len = layout.byte_len();
        if bytes.len() != byte_len {
            return Err(HostError::DeviceLost);
        }

        self.mode = MockCaptureMode::Queued;
        if self.queued_buf.len() != byte_len {
            self.queued_buf.resize(byte_len, 0);
        }
        if self.queued_meta.is_some() {
            self.dropped_count = self.dropped_count.saturating_add(1);
        }

        self.queued_buf.copy_from_slice(bytes);
        self.next_seq = self.next_seq.next();
        let pts_ns = self.next_seq.raw().saturating_mul(self.frame_period_ns);
        let meta = CapturedMeta {
            seq: self.next_seq,
            pts_ns,
            layout,
            color: self.color,
        };
        self.queued_meta = Some(meta);
        Ok(meta)
    }
}

impl Default for MockCapture {
    fn default() -> Self {
        Self::new()
    }
}

impl Capture for MockCapture {
    fn open(&mut self, req: CaptureReq) -> Result<FrameLayout, HostError> {
        if let Some(ref err) = self.open_error {
            return Err(err.clone());
        }
        if let PermissionState::Denied(denied_by) = self.permission {
            return Err(HostError::PermissionDenied {
                denied_by,
                remediation: Cow::Borrowed("mock camera permission denied"),
            });
        }

        if req.width == 0 || req.height == 0 {
            return Err(HostError::DeviceLost);
        }

        let format = FrameFormat::Rgba8Unorm;
        let stride_bytes =
            u32::try_from(format.min_row_bytes(req.width)).map_err(|_| HostError::DeviceLost)?;
        let layout = FrameLayout {
            width: req.width,
            height: req.height,
            stride_bytes,
            format,
        };
        let byte_len = layout.byte_len();

        self.frame_period_ns = if req.fps == 0 {
            FRAME_PERIOD_60HZ_NS
        } else {
            1_000_000_000 / u64::from(req.fps)
        };
        self.color = YuvColorSpace::for_raw_yuv(req.height);
        self.next_seq = FrameSeq(0);
        self.queued_meta = None;
        self.dropped_count = 0;

        match self.mode {
            MockCaptureMode::FixedImage => {
                self.fixed_image.resize(byte_len, 0);
                fill_color_bars(&mut self.fixed_image, layout);
            }
            MockCaptureMode::Queued => {
                self.queued_buf.resize(byte_len, 0);
            }
        }

        self.opened = Some(layout);
        Ok(layout)
    }

    fn poll(&mut self, dst: &mut [u8]) -> Result<Option<CapturedMeta>, HostError> {
        if let Some(ref err) = self.poll_error {
            return Err(err.clone());
        }
        let Some(layout) = self.opened else {
            return Err(HostError::DeviceLost);
        };
        let byte_len = layout.byte_len();
        if dst.len() < byte_len {
            return Err(HostError::DeviceLost);
        }

        match self.mode {
            MockCaptureMode::FixedImage => {
                dst[..byte_len].copy_from_slice(&self.fixed_image[..byte_len]);
                self.next_seq = self.next_seq.next();
                let pts_ns = self.next_seq.raw().saturating_mul(self.frame_period_ns);
                Ok(Some(CapturedMeta {
                    seq: self.next_seq,
                    pts_ns,
                    layout,
                    color: self.color,
                }))
            }
            MockCaptureMode::Queued => {
                let Some(meta) = self.queued_meta.take() else {
                    return Ok(None);
                };
                dst[..byte_len].copy_from_slice(&self.queued_buf[..byte_len]);
                Ok(Some(meta))
            }
        }
    }

    fn permission(&self) -> PermissionState {
        self.permission
    }
}

/// Fills `buf` with an 8-column deterministic RGBA8 color-bar pattern.
fn fill_color_bars(buf: &mut [u8], layout: FrameLayout) {
    const BARS: [[u8; 4]; 8] = [
        [255, 255, 255, 255],
        [255, 255, 0, 255],
        [0, 255, 255, 255],
        [0, 255, 0, 255],
        [255, 0, 255, 255],
        [255, 0, 0, 255],
        [0, 0, 255, 255],
        [16, 16, 16, 255],
    ];
    let w = layout.width as usize;
    let h = layout.height as usize;
    let stride = layout.stride_bytes as usize;
    if w == 0 || h == 0 {
        return;
    }
    for y in 0..h {
        let row_start = y * stride;
        for x in 0..w {
            let bar = ((x * BARS.len()) / w).min(BARS.len() - 1);
            let px = row_start + x * 4;
            buf[px..px + 4].copy_from_slice(&BARS[bar]);
        }
    }
}

/// Headless synthetic [`Output`] sink that records frame metadata with zero allocations
/// in [`Output::submit`].
#[derive(Debug)]
pub struct MockOutput {
    kind: SinkKind,
    state: SinkState,
    layout: Option<FrameLayout>,
    received_count: u64,
    dropped_count: u64,
    last_seq: Option<FrameSeq>,
    last_pts_ns: Option<u64>,
    last_byte_len: usize,
    stalled: bool,
    start_error: Option<HostError>,
    submit_error: Option<HostError>,
}

impl MockOutput {
    /// Creates a new [`MockOutput`] for `kind` in [`SinkState::ProducerNotConnected`].
    #[must_use]
    pub fn new(kind: SinkKind) -> Self {
        Self {
            kind,
            state: SinkState::ProducerNotConnected,
            layout: None,
            received_count: 0,
            dropped_count: 0,
            last_seq: None,
            last_pts_ns: None,
            last_byte_len: 0,
            stalled: false,
            start_error: None,
            submit_error: None,
        }
    }

    /// Configures the initial [`SinkState`].
    #[must_use]
    pub fn with_state(mut self, state: SinkState) -> Self {
        self.state = state;
        self
    }

    /// Configures whether [`Output::submit`] simulates a stalled sink by dropping frames.
    #[must_use]
    pub const fn with_stalled(mut self, stalled: bool) -> Self {
        self.stalled = stalled;
        self
    }

    /// Updates the current [`SinkState`].
    pub fn set_state(&mut self, state: SinkState) {
        self.state = state;
    }

    /// Enables or disables simulated stall (frames submitted while stalled increment `dropped_count`).
    pub fn set_stalled(&mut self, stalled: bool) {
        self.stalled = stalled;
    }

    /// Injects or clears a [`HostError`] returned by [`Output::start`].
    pub fn set_start_error(&mut self, err: Option<HostError>) {
        self.start_error = err;
    }

    /// Injects or clears a [`HostError`] returned by [`Output::submit`].
    pub fn set_submit_error(&mut self, err: Option<HostError>) {
        self.submit_error = err;
    }

    /// Returns the number of accepted frames passed to [`Output::submit`].
    #[must_use]
    pub const fn received_count(&self) -> u64 {
        self.received_count
    }

    /// Returns the number of frames dropped while stalled.
    #[must_use]
    pub const fn dropped_count(&self) -> u64 {
        self.dropped_count
    }

    /// Returns the sequence number of the most recently accepted frame.
    #[must_use]
    pub const fn last_seq(&self) -> Option<FrameSeq> {
        self.last_seq
    }

    /// Returns the presentation timestamp (ns) of the most recently accepted frame.
    #[must_use]
    pub const fn last_pts_ns(&self) -> Option<u64> {
        self.last_pts_ns
    }

    /// Returns the byte length of the most recently accepted frame.
    #[must_use]
    pub const fn last_byte_len(&self) -> usize {
        self.last_byte_len
    }

    /// Returns the configured [`FrameLayout`] once [`Output::start`] has succeeded.
    #[must_use]
    pub const fn layout(&self) -> Option<FrameLayout> {
        self.layout
    }
}

impl Output for MockOutput {
    fn kind(&self) -> SinkKind {
        self.kind
    }

    fn state(&self) -> SinkState {
        self.state.clone()
    }

    fn start(&mut self, layout: FrameLayout) -> Result<(), HostError> {
        if let Some(ref err) = self.start_error {
            self.state = SinkState::from(err.clone());
            return Err(err.clone());
        }
        self.layout = Some(layout);
        self.state = SinkState::Ready;
        self.received_count = 0;
        self.dropped_count = 0;
        self.last_seq = None;
        self.last_pts_ns = None;
        self.last_byte_len = 0;
        Ok(())
    }

    fn submit(&mut self, frame: OutputFrame<'_>) -> Result<(), HostError> {
        if let Some(ref err) = self.submit_error {
            self.state = SinkState::from(err.clone());
            return Err(err.clone());
        }
        let Some(expected) = self.layout else {
            return Err(HostError::ProducerNotConnected);
        };
        if frame.layout != expected || frame.bytes.len() < frame.layout.byte_len() {
            return Err(HostError::DeviceLost);
        }
        if self.stalled {
            self.dropped_count = self.dropped_count.saturating_add(1);
            return Ok(());
        }

        self.received_count = self.received_count.saturating_add(1);
        self.last_seq = Some(frame.seq);
        self.last_pts_ns = Some(frame.pts_ns);
        self.last_byte_len = frame.bytes.len();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::seam::DeniedBy;

    fn sample_req(width: u32, height: u32, fps: u32) -> CaptureReq {
        CaptureReq {
            device_id: None,
            width,
            height,
            fps,
            preferred_formats: vec![FrameFormat::Rgba8Unorm],
            prefer_mjpg: false,
        }
    }

    #[test]
    fn fixed_image_mode_produces_deterministic_frames_with_monotonic_seq() {
        let mut cap = MockCapture::fixed();
        assert_eq!(cap.permission(), PermissionState::NotRequired);
        assert_eq!(cap.mode(), MockCaptureMode::FixedImage);

        let layout = cap.open(sample_req(16, 4, 60)).expect("open succeeds");
        assert_eq!(layout.format, FrameFormat::Rgba8Unorm);
        assert_eq!(layout.byte_len(), 16 * 4 * 4);
        assert_eq!(cap.layout(), Some(layout));

        let mut buf_a = vec![0u8; layout.byte_len()];
        let mut buf_b = vec![0u8; layout.byte_len()];

        let m1 = cap
            .poll(&mut buf_a)
            .expect("poll 1 ok")
            .expect("frame 1 present");
        let m2 = cap
            .poll(&mut buf_b)
            .expect("poll 2 ok")
            .expect("frame 2 present");

        assert_eq!(m1.seq, FrameSeq(1));
        assert_eq!(m2.seq, FrameSeq(2));
        assert_eq!(m1.pts_ns, 16_666_666);
        assert_eq!(m2.pts_ns, 2 * 16_666_666);
        assert_eq!(m1.layout, layout);
        assert_eq!(m1.color, YuvColorSpace::for_raw_yuv(4));
        assert_eq!(buf_a, buf_b);
        // First pixel is white bar, last pixel is near-black bar.
        assert_eq!(&buf_a[0..4], &[255, 255, 255, 255]);
        assert_eq!(&buf_a[15 * 4..16 * 4], &[16, 16, 16, 255]);
    }

    #[test]
    fn queued_mode_is_non_blocking_and_latest_frame_wins() {
        let mut cap = MockCapture::queued();
        let layout = cap.open(sample_req(4, 2, 30)).expect("open queued");
        let len = layout.byte_len();
        let mut dst = vec![0u8; len];

        // Empty queue returns Ok(None) without blocking.
        assert_eq!(cap.poll(&mut dst), Ok(None));

        // Feed 4 frames before polling -> 3 stale frames dropped, only latest returned.
        for tag in 1u8..=4 {
            let frame = vec![tag; len];
            cap.push_frame(&frame).expect("push ok");
        }
        assert_eq!(cap.dropped_count(), 3);

        let meta = cap
            .poll(&mut dst)
            .expect("poll ok")
            .expect("latest frame present");
        assert_eq!(meta.seq, FrameSeq(4));
        assert_eq!(meta.pts_ns, 4 * 33_333_333);
        assert!(dst.iter().all(|&b| b == 4));

        // Subsequent poll returns None until another frame arrives.
        assert_eq!(cap.poll(&mut dst), Ok(None));
    }

    #[test]
    fn poll_validates_dst_length_and_open_state_without_panicking() {
        let mut cap = MockCapture::new();
        let mut buf = vec![0u8; 64];
        assert_eq!(cap.poll(&mut buf), Err(HostError::DeviceLost));

        let layout = cap.open(sample_req(8, 4, 60)).expect("open ok");
        let mut undersized = vec![0u8; layout.byte_len() - 1];
        assert_eq!(cap.poll(&mut undersized), Err(HostError::DeviceLost));

        let mut queued = MockCapture::queued();
        assert_eq!(queued.push_frame(&[1, 2, 3, 4]), Err(HostError::DeviceLost));
        queued.open(sample_req(4, 2, 30)).expect("open ok");
        assert_eq!(queued.push_frame(&[1, 2, 3, 4]), Err(HostError::DeviceLost));
    }

    #[test]
    fn permission_state_queryable_before_open_and_faults_are_injectable() {
        let mut cap = MockCapture::new().with_permission(PermissionState::Unknown);
        assert_eq!(cap.permission(), PermissionState::Unknown);

        cap.set_permission(PermissionState::Denied(DeniedBy::Tcc));
        assert_eq!(cap.permission(), PermissionState::Denied(DeniedBy::Tcc));
        assert!(matches!(
            cap.open(sample_req(4, 2, 30)),
            Err(HostError::PermissionDenied {
                denied_by: DeniedBy::Tcc,
                ..
            })
        ));

        cap.set_permission(PermissionState::Granted);
        cap.set_open_error(Some(HostError::DeviceBusy));
        assert_eq!(cap.open(sample_req(4, 2, 30)), Err(HostError::DeviceBusy));

        cap.set_open_error(None);
        let layout = cap.open(sample_req(4, 2, 30)).expect("open recovers");

        cap.set_poll_error(Some(HostError::GpuDeviceLost));
        let mut buf = vec![0u8; layout.byte_len()];
        assert_eq!(cap.poll(&mut buf), Err(HostError::GpuDeviceLost));

        cap.set_poll_error(None);
        assert!(cap.poll(&mut buf).expect("poll recovers").is_some());
    }

    #[test]
    fn mock_output_tracks_frames_stalls_and_errors() {
        let mut out = MockOutput::new(SinkKind::VirtualCamera);
        assert_eq!(out.kind(), SinkKind::VirtualCamera);
        assert_eq!(out.state(), SinkState::ProducerNotConnected);

        let layout = FrameLayout {
            width: 4,
            height: 2,
            stride_bytes: 16,
            format: FrameFormat::Rgba8Unorm,
        };
        let buf = vec![0xAAu8; layout.byte_len()];

        // Submitting before start fails without panicking.
        assert_eq!(
            out.submit(OutputFrame {
                seq: FrameSeq(1),
                pts_ns: 1_000,
                layout,
                bytes: &buf,
            }),
            Err(HostError::ProducerNotConnected)
        );

        // Start error updates SinkState.
        out.set_start_error(Some(HostError::BackendMismatch {
            remediation: Cow::Borrowed("reinstall extension"),
        }));
        assert!(matches!(
            out.start(layout),
            Err(HostError::BackendMismatch { .. })
        ));
        assert_eq!(
            out.state(),
            SinkState::NeedsSystemInstall {
                remediation: Cow::Borrowed("reinstall extension"),
            }
        );

        // Recover start and accept frames.
        out.set_start_error(None);
        out.start(layout).expect("start succeeds");
        assert_eq!(out.state(), SinkState::Ready);
        assert_eq!(out.layout(), Some(layout));

        out.submit(OutputFrame {
            seq: FrameSeq(10),
            pts_ns: 10_000,
            layout,
            bytes: &buf,
        })
        .expect("submit succeeds");
        assert_eq!(out.received_count(), 1);
        assert_eq!(out.dropped_count(), 0);
        assert_eq!(out.last_seq(), Some(FrameSeq(10)));
        assert_eq!(out.last_pts_ns(), Some(10_000));
        assert_eq!(out.last_byte_len(), buf.len());

        // Short slice is rejected safely.
        assert_eq!(
            out.submit(OutputFrame {
                seq: FrameSeq(11),
                pts_ns: 11_000,
                layout,
                bytes: &buf[..buf.len() - 1],
            }),
            Err(HostError::DeviceLost)
        );

        // Stalled sink drops without blocking or incrementing received_count.
        out.set_stalled(true);
        out.submit(OutputFrame {
            seq: FrameSeq(12),
            pts_ns: 12_000,
            layout,
            bytes: &buf,
        })
        .expect("stalled submit drops cleanly");
        assert_eq!(out.received_count(), 1);
        assert_eq!(out.dropped_count(), 1);
        assert_eq!(out.last_seq(), Some(FrameSeq(10)));

        // Submit error maps to SinkState.
        out.set_stalled(false);
        out.set_submit_error(Some(HostError::DeviceLost));
        assert_eq!(
            out.submit(OutputFrame {
                seq: FrameSeq(13),
                pts_ns: 13_000,
                layout,
                bytes: &buf,
            }),
            Err(HostError::DeviceLost)
        );
        assert_eq!(out.state(), SinkState::DeviceLost);
    }

    #[test]
    fn mock_capture_rejects_zero_dimensions() {
        let mut cap = MockCapture::fixed();
        for (width, height) in [(0, 120), (160, 0), (0, 0)] {
            assert_eq!(
                cap.open(CaptureReq {
                    device_id: None,
                    width,
                    height,
                    fps: 30,
                    preferred_formats: vec![FrameFormat::Rgba8Unorm],
                    prefer_mjpg: false,
                }),
                Err(HostError::DeviceLost)
            );
            assert!(cap.layout().is_none());
        }
    }
}
