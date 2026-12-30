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

    /// Present any due main and popup surfaces with one shared UI encoder,
    /// submission, and poll. A false `*_due` flag skips that surface entirely;
    /// its outcome is [`SurfaceFrameOutcome::NotPainted`]. Acquisition failures
    /// are returned independently and never prevent the other surface from
    /// being encoded and presented.
    pub fn present_pair<P: PhasePresenter, Q: PhasePresenter>(
        &mut self,
        main: &mut P,
        main_backend: &mut dyn UiRendererBackend,
        main_due: bool,
        popup: &mut Q,
        popup_backend: &mut dyn UiRendererBackend,
        popup_due: bool,
    ) -> (SurfaceFrameOutcome, SurfaceFrameOutcome) {
        let mut main_frame = None;
        let mut main_outcome = SurfaceFrameOutcome::NotPainted;
        if main_due {
            match main.acquire_frame() {
                Ok(frame) => main_frame = Some(frame),
                Err(outcome) => main_outcome = outcome,
            }
        }

        let mut popup_frame = None;
        let mut popup_outcome = SurfaceFrameOutcome::NotPainted;
        if popup_due {
            match popup.acquire_frame() {
                Ok(frame) => popup_frame = Some(frame),
                Err(outcome) => popup_outcome = outcome,
            }
        }

        if main_frame.is_none() && popup_frame.is_none() {
            return (main_outcome, popup_outcome);
        }

        let mut encoder =
            self.submission
                .device()
                .create_command_encoder(&CommandEncoderDescriptor {
                    label: Some("greencam-combined-ui"),
                });
        if let Some(frame) = main_frame.as_mut() {
            main.encode_frame(frame, &mut encoder, main_backend);
        }
        if let Some(frame) = popup_frame.as_mut() {
            popup.encode_frame(frame, &mut encoder, popup_backend);
        }
        self.submission.submit(encoder.finish());
        self.submission.poll();

        if let Some(frame) = main_frame {
            main_outcome = main.present_frame(frame);
        }
        if let Some(frame) = popup_frame {
            popup_outcome = popup.present_frame(frame);
        }
        (main_outcome, popup_outcome)
    }
}
