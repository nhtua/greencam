//! Combined UI acquisition, encoding, submission, and presentation.
//!
//! The engine keeps its existing render-frame submit/poll. This coordinator
//! owns only the UI side: acquire a due surface, encode it into one
//! `CommandEncoder`, submit/poll once, then present it. Task 2 implements the
//! main-window path; Task 4 extends the same coordinator to dual windows.

use wgpu::{CommandBuffer, CommandEncoderDescriptor, Device, PollType, Queue};

use super::presenter::PhasePresenter;
use super::{SurfaceFrameOutcome, UiRendererBackend};

/// The UI-side submission seam. Production uses [`WgpuUiSubmission`]; tests
/// can count submissions without executing GPU work.
pub trait UiSubmission {
    fn device(&self) -> &Device;
    fn submit(&mut self, commands: CommandBuffer);
    fn poll(&mut self);
}

/// Production UI submission on the session engine's shared device and queue.
pub struct WgpuUiSubmission {
    device: Device,
    queue: Queue,
}

impl WgpuUiSubmission {
    #[must_use]
    pub fn new(device: Device, queue: Queue) -> Self {
        Self { device, queue }
    }
}

impl UiSubmission for WgpuUiSubmission {
    fn device(&self) -> &Device {
        &self.device
    }

    fn submit(&mut self, commands: CommandBuffer) {
        self.queue.submit(std::iter::once(commands));
    }

    fn poll(&mut self) {
        // Non-blocking: fire completed map_async callbacks, including the
        // egui staging ring's recycling callbacks.
        let _ = self.device.poll(PollType::Poll);
    }
}

/// One shared UI submission for a due surface.
pub struct CombinedPresenter<'a> {
    submission: &'a mut dyn UiSubmission,
}

impl<'a> CombinedPresenter<'a> {
    pub fn new(submission: &'a mut dyn UiSubmission) -> Self {
        Self { submission }
    }

    /// Main-only presentation, preserving the existing runtime contract.
    /// Acquisition failures return immediately without a UI submit or poll.
    pub fn present_main<P: PhasePresenter>(
        &mut self,
        presenter: &mut P,
        backend: &mut dyn UiRendererBackend,
    ) -> SurfaceFrameOutcome {
        let mut frame = match presenter.acquire_frame() {
            Ok(frame) => frame,
            Err(outcome) => return outcome,
        };
        let mut encoder =
            self.submission
                .device()
                .create_command_encoder(&CommandEncoderDescriptor {
                    label: Some("greencam-combined-ui"),
                });
        presenter.encode_frame(&mut frame, &mut encoder, backend);
        self.submission.submit(encoder.finish());
        self.submission.poll();
        presenter.present_frame(frame)
    }
}
