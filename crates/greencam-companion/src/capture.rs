//! `CompanionCapture` implementing `greencam_core::Capture` over a
//! pre-allocated, ping-ponged one-slot newest-frame mailbox.

use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use greencam_core::{
    Capture, CaptureReq, CapturedMeta, FrameFormat, FrameLayout, FrameSeq, HostError,
    PermissionState, YuvColorSpace,
};
use tokio::sync::watch;

use crate::decode::MAX_VP8_DIMENSION;

/// Maximum tightly packed `PlanarYuv420` (I420) frame size accepted by
/// [`crate::decode::Vp8FrameDecoder`].
pub const MAX_I420_FRAME_BYTES: usize = {
    let w = MAX_VP8_DIMENSION as usize;
    let h = MAX_VP8_DIMENSION as usize;
    w * h + 2 * w.div_ceil(2) * h.div_ceil(2)
};

/// Pre-allocated single-slot latest-frame-wins mailbox shared between the VP8
/// decoder producer (owning a second pre-allocated `Vec<u8>`) and
/// [`CompanionCapture::poll`].
///
/// Publishing swaps buffer headers so neither side allocates once warmed.
pub struct FrameMailbox {
    buf: Vec<u8>,
    width: u32,
    height: u32,
    pts_ns: u64,
    ready: bool,
}

impl FrameMailbox {
    /// Creates a new mailbox with its frame buffer pre-allocated to
    /// [`MAX_I420_FRAME_BYTES`].
    pub fn new() -> Self {
        Self {
            buf: Vec::with_capacity(MAX_I420_FRAME_BYTES),
            width: 0,
            height: 0,
            pts_ns: 0,
            ready: false,
        }
    }

    /// Publishes a newly decoded `PlanarYuv420` frame by swapping `decoded`
    /// with the mailbox's internal buffer (zero copy, zero allocation).
    pub fn publish(&mut self, decoded: &mut Vec<u8>, width: u32, height: u32, pts_ns: u64) {
        std::mem::swap(&mut self.buf, decoded);
        self.width = width;
        self.height = height;
        self.pts_ns = pts_ns;
        self.ready = true;
    }

    /// Drops any pending frame without deallocating the backing buffer.
    pub fn clear(&mut self) {
        self.buf.clear();
        self.width = 0;
        self.height = 0;
        self.pts_ns = 0;
        self.ready = false;
    }
}

impl Default for FrameMailbox {
    fn default() -> Self {
        Self::new()
    }
}

/// Computes the initial tightly packed `PlanarYuv420` layout for a capture request.
pub fn initial_layout(req: &CaptureReq) -> FrameLayout {
    let width = if req.width == 0 { 1280 } else { req.width };
    let height = if req.height == 0 { 720 } else { req.height };
    FrameLayout {
        width,
        height,
        stride_bytes: width,
        format: FrameFormat::PlanarYuv420,
    }
}

/// Shutdown handle owned by [`CompanionCapture`] so dropping the capture closes
/// the HTTPS listener, active WebRTC session, and background server thread.
pub struct ServerShutdown {
    tx: watch::Sender<bool>,
    thread: Option<JoinHandle<()>>,
}

impl ServerShutdown {
    pub fn new(tx: watch::Sender<bool>, thread: JoinHandle<()>) -> Self {
        Self {
            tx,
            thread: Some(thread),
        }
    }
}

impl Drop for ServerShutdown {
    fn drop(&mut self) {
        let _ = self.tx.send(true);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

/// `greencam_core::Capture` implementation receiving decoded VP8 frames from the
/// companion WebRTC session.
pub struct CompanionCapture {
    mailbox: Arc<Mutex<FrameMailbox>>,
    layout: FrameLayout,
    seq: FrameSeq,
    last_pts_ns: Option<u64>,
    _shutdown: Option<ServerShutdown>,
}

impl CompanionCapture {
    pub fn new(
        mailbox: Arc<Mutex<FrameMailbox>>,
        layout: FrameLayout,
        shutdown: Option<ServerShutdown>,
    ) -> Self {
        Self {
            mailbox,
            layout,
            seq: FrameSeq(0),
            last_pts_ns: None,
            _shutdown: shutdown,
        }
    }
}

impl Capture for CompanionCapture {
    fn open(&mut self, req: CaptureReq) -> Result<FrameLayout, HostError> {
        self.layout = initial_layout(&req);
        Ok(self.layout)
    }

    fn poll(&mut self, dst: &mut [u8]) -> Result<Option<CapturedMeta>, HostError> {
        let Ok(mut guard) = self.mailbox.try_lock() else {
            return Ok(None);
        };
        if !guard.ready {
            return Ok(None);
        }

        let layout = FrameLayout {
            width: guard.width,
            height: guard.height,
            stride_bytes: guard.width,
            format: FrameFormat::PlanarYuv420,
        };
        let needed = layout.byte_len();
        if needed == 0 || guard.buf.len() < needed || dst.len() < needed {
            return Ok(None);
        }

        dst[..needed].copy_from_slice(&guard.buf[..needed]);
        guard.ready = false;
        let raw_pts_ns = guard.pts_ns;
        drop(guard);

        self.layout = layout;
        self.seq = self.seq.next();
        let pts_ns = match self.last_pts_ns {
            Some(prev) => raw_pts_ns.max(prev.saturating_add(1)),
            None => raw_pts_ns,
        };
        self.last_pts_ns = Some(pts_ns);

        Ok(Some(CapturedMeta {
            seq: self.seq,
            pts_ns,
            layout,
            color: YuvColorSpace::for_raw_yuv(layout.height),
        }))
    }

    fn permission(&self) -> PermissionState {
        PermissionState::NotRequired
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn poll_returns_none_before_first_frame_and_permission_is_not_required() {
        let mailbox = Arc::new(Mutex::new(FrameMailbox::new()));
        let layout = FrameLayout {
            width: 64,
            height: 48,
            stride_bytes: 64,
            format: FrameFormat::PlanarYuv420,
        };
        let mut capture = CompanionCapture::new(mailbox, layout, None);
        assert_eq!(capture.permission(), PermissionState::NotRequired);

        let mut dst = vec![0u8; layout.byte_len()];
        assert_eq!(capture.poll(&mut dst), Ok(None));
    }

    #[test]
    fn poll_copies_frame_safely_never_overflows_small_dst_and_keeps_monotonic_meta() {
        let mailbox = Arc::new(Mutex::new(FrameMailbox::new()));
        let layout = FrameLayout {
            width: 16,
            height: 16,
            stride_bytes: 16,
            format: FrameFormat::PlanarYuv420,
        };
        let needed = layout.byte_len();
        let mut capture = CompanionCapture::new(Arc::clone(&mailbox), layout, None);

        let mut producer = vec![0x5au8; needed];
        let prod_ptr = producer.as_ptr();
        let mb_ptr = mailbox.lock().expect("mailbox lock").buf.as_ptr();
        mailbox
            .lock()
            .expect("mailbox lock")
            .publish(&mut producer, 16, 16, 1_000);
        // Ping-pong swap hands the mailbox's pre-allocated buffer to the producer.
        assert_eq!(producer.as_ptr(), mb_ptr);
        assert_eq!(mailbox.lock().expect("mailbox lock").buf.as_ptr(), prod_ptr);

        // Undersized destination must return Ok(None) without panicking or writing.
        let mut small = vec![0xeeu8; needed - 1];
        assert_eq!(capture.poll(&mut small), Ok(None));
        assert!(small.iter().all(|&b| b == 0xee));

        // Properly sized destination receives exact frame and clears ready flag.
        let mut dst = vec![0u8; needed];
        let meta1 = capture
            .poll(&mut dst)
            .expect("poll ok")
            .expect("frame present");
        assert_eq!(meta1.seq, FrameSeq(1));
        assert_eq!(meta1.pts_ns, 1_000);
        assert_eq!(meta1.layout, layout);
        assert_eq!(meta1.color, YuvColorSpace::for_raw_yuv(16));
        assert!(dst.iter().all(|&b| b == 0x5a));
        assert_eq!(capture.poll(&mut dst), Ok(None));

        // Second publish with non-increasing pts stays strictly monotonic;
        // buffers ping-pong back without reallocating.
        producer.clear();
        producer.resize(needed, 0xa5u8);
        mailbox
            .lock()
            .expect("mailbox lock")
            .publish(&mut producer, 16, 16, 500);
        assert_eq!(producer.as_ptr(), prod_ptr);
        assert_eq!(mailbox.lock().expect("mailbox lock").buf.as_ptr(), mb_ptr);
        let meta2 = capture
            .poll(&mut dst)
            .expect("poll ok")
            .expect("second frame");
        assert_eq!(meta2.seq, FrameSeq(2));
        assert_eq!(meta2.pts_ns, 1_001);
        assert!(dst.iter().all(|&b| b == 0xa5));
    }
}
