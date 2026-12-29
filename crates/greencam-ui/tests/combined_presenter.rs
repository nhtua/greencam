//! Headless combined-presenter submission tests.
//!
//! The engine's render tick remains outside this coordinator and owns its
//! existing submit/poll. These mocks count only the UI submission seam: a
//! main-only tick must add exactly one UI submit/poll pair, not another
//! independent presenter submission.

use greencam_gpu::GpuContext;
use greencam_ui::surface::{
    CombinedPresenter, PhasePresenter, SurfaceFrameOutcome, UiRendererBackend, UiSubmission,
};
use wgpu::{CommandBuffer, CommandEncoder, Device, Queue, TextureFormat, TextureView};

struct MockSubmission {
    device: Device,
    _queue: Queue,
    submits: usize,
    polls: usize,
}

impl MockSubmission {
    fn new((device, queue): (Device, Queue)) -> Self {
        Self {
            device,
            _queue: queue,
            submits: 0,
            polls: 0,
        }
    }
}

impl UiSubmission for MockSubmission {
    fn device(&self) -> &Device {
        &self.device
    }

    fn submit(&mut self, _commands: CommandBuffer) {
        self.submits += 1;
    }

    fn poll(&mut self) {
        self.polls += 1;
    }
}

#[derive(Default)]
struct NoopBackend;

impl UiRendererBackend for NoopBackend {
    fn bind_external_texture(
        &mut self,
        _slot: greencam_gpu::compositor::PreviewSlot,
        _view: &TextureView,
    ) {
    }

    fn prepare_and_encode(&mut self, _encoder: &mut CommandEncoder, _target: &TextureView) {}

    fn rebuild_on_device_lost(&mut self, _device: &Device, _queue: &Queue, _format: TextureFormat) {
    }
}

struct MockFrame {
    outcome: SurfaceFrameOutcome,
}

impl MockFrame {
    fn new(outcome: SurfaceFrameOutcome) -> Self {
        Self { outcome }
    }
}

struct MockPresenter {
    next: Option<Result<MockFrame, SurfaceFrameOutcome>>,
    encodes: usize,
    presents: usize,
}

impl MockPresenter {
    fn new(next: Result<MockFrame, SurfaceFrameOutcome>) -> Self {
        Self {
            next: Some(next),
            encodes: 0,
            presents: 0,
        }
    }
}

impl PhasePresenter for MockPresenter {
    type Frame = MockFrame;

    fn acquire_frame(&mut self) -> Result<Self::Frame, SurfaceFrameOutcome> {
        self.next.take().expect("one acquisition per presenter")
    }

    fn encode_frame(
        &mut self,
        _frame: &mut Self::Frame,
        _encoder: &mut CommandEncoder,
        _backend: &mut dyn UiRendererBackend,
    ) {
        self.encodes += 1;
    }

    fn present_frame(&mut self, frame: Self::Frame) -> SurfaceFrameOutcome {
        self.presents += 1;
        frame.outcome
    }
}

fn headless_handles() -> (Device, Queue) {
    let ctx = GpuContext::new_headless().expect("headless GPU adapter + device");
    (ctx.device().clone(), ctx.queue().clone())
}

#[test]
fn main_only_uses_one_ui_submit_and_poll() {
    let mut submission = MockSubmission::new(headless_handles());
    let mut coordinator = CombinedPresenter::new(&mut submission);
    let mut presenter = MockPresenter::new(Ok(MockFrame::new(SurfaceFrameOutcome::Presented)));
    let mut backend = NoopBackend;

    let outcome = coordinator.present_main(&mut presenter, &mut backend);

    assert_eq!(outcome, SurfaceFrameOutcome::Presented);
    assert_eq!(presenter.encodes, 1);
    assert_eq!(presenter.presents, 1);
    assert_eq!(submission.submits, 1);
    assert_eq!(submission.polls, 1);
}

#[test]
fn main_only_preserves_suboptimal_outcome() {
    let mut submission = MockSubmission::new(headless_handles());
    let mut coordinator = CombinedPresenter::new(&mut submission);
    let mut presenter =
        MockPresenter::new(Ok(MockFrame::new(SurfaceFrameOutcome::PresentedSuboptimal)));
    let mut backend = NoopBackend;

    let outcome = coordinator.present_main(&mut presenter, &mut backend);

    assert_eq!(outcome, SurfaceFrameOutcome::PresentedSuboptimal);
    assert_eq!(submission.submits, 1);
    assert_eq!(submission.polls, 1);
}

#[test]
fn acquisition_failure_skips_ui_submit_and_poll() {
    let mut submission = MockSubmission::new(headless_handles());
    let mut coordinator = CombinedPresenter::new(&mut submission);
    let mut presenter = MockPresenter::new(Err(SurfaceFrameOutcome::Dropped));
    let mut backend = NoopBackend;

    let outcome = coordinator.present_main(&mut presenter, &mut backend);

    assert_eq!(outcome, SurfaceFrameOutcome::Dropped);
    assert_eq!(presenter.encodes, 0);
    assert_eq!(presenter.presents, 0);
    assert_eq!(submission.submits, 0);
    assert_eq!(submission.polls, 0);
}
