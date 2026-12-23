//! Hardware coverage of the presenter's payload-bearing present branches
//! (final-review findings 1 + 41).
//!
//! `CurrentSurfaceTexture::Success`/`Suboptimal` carry a `SurfaceTexture`
//! that cannot be constructed without a live surface, so the headless suite
//! only reaches the payload-free variants (the presenter's own tests document
//! that gap). This file drives real acquisitions against a real window
//! surface:
//!
//! * a **cloned** payload (the pre-fix behavior) panics/aborts instead of
//!   presenting: wgpu 31.0.1's `SurfaceTexture::clone` copies
//!   `presented: false`, `Queue::present` marks only the consumed clone, and
//!   dropping the original calls `texture_discard()` → `NothingToPresent`
//!   under the default fatal error handler;
//! * the `Suboptimal` arm must report `PresentedSuboptimal`, never plain
//!   `Presented` (finding 41).
//!
//! `#[ignore]`'d: needs a real desktop session (X11 or Wayland) with a GPU;
//! no headless substitute exists (surfaces need a window). SETUP: none beyond
//! a display session. RUN:
//!   cargo test -p greencam-ui --test presenter_payload_hardware \
//!       -- --ignored --nocapture
#![cfg(feature = "frontend-egui")]
#![forbid(unsafe_code)]

use std::sync::Arc;

use greencam_gpu::compositor::PreviewSlot;
use greencam_gpu::ingest::GpuContext;
use greencam_ui::surface::{
    PresenterPort, PreviewPresenter, SurfaceFrameOutcome, UiRendererBackend, WgpuSurfaceApi,
};
use winit::window::{Window, WindowAttributes};

/// Backend that encodes nothing — the test is about acquisition/presentation
/// mechanics, not UI pixels.
struct NullBackend;

impl UiRendererBackend for NullBackend {
    fn bind_external_texture(&mut self, _slot: PreviewSlot, _view: &wgpu::TextureView) {}
    fn prepare_and_encode(
        &mut self,
        _encoder: &mut wgpu::CommandEncoder,
        _target: &wgpu::TextureView,
    ) {
    }
    fn rebuild_on_device_lost(
        &mut self,
        _device: &wgpu::Device,
        _queue: &wgpu::Queue,
        _format: wgpu::TextureFormat,
    ) {
    }
}

/// The windowed stack, minimal: window + display-handle instance +
/// surface-compatible context + attached presenter (same pattern as
/// `gpu_device_lost_ui_recovery.rs`'s windowed `Stack`, minus egui).
struct WindowStack {
    window: Arc<Window>,
    ctx: GpuContext,
    presenter: PreviewPresenter,
}

impl WindowStack {
    // winit 0.30: `EventLoop::create_window` is deprecated in favour of
    // `ActiveEventLoop::create_window` (running loop only); this test builds
    // the stack before any loop runs, so the deprecated entry point is
    // deliberate (same allowance as the TDR hardware suite).
    #[allow(deprecated)]
    fn new() -> Self {
        let event_loop = winit::event_loop::EventLoop::<()>::with_user_event()
            .build()
            .expect("event loop — requires a display session");
        let window: Arc<Window> = Arc::new(
            event_loop
                .create_window(
                    WindowAttributes::default()
                        .with_title("greencam-presenter-payload")
                        .with_visible(true)
                        .with_inner_size(winit::dpi::LogicalSize::new(800.0, 600.0)),
                )
                .expect("window creation"),
        );

        let display = event_loop.owned_display_handle();
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_with_display_handle(
            Box::new(display),
        ));
        let surface = instance
            .create_surface(Arc::clone(&window))
            .expect("surface creation");
        let ctx = GpuContext::new_with_instance_and_surface(instance, &surface)
            .expect("surface-compatible GPU context");

        let caps = surface.get_capabilities(ctx.adapter());
        let size = window.inner_size();
        let mut presenter = PreviewPresenter::new(ctx.device().clone(), ctx.queue().clone(), None);
        presenter
            .attach_surface(
                Box::new(WgpuSurfaceApi::new(surface)),
                &caps,
                (size.width.max(1), size.height.max(1)),
            )
            .expect("surface configure");

        Self {
            window,
            ctx,
            presenter,
        }
    }
}

#[test]
#[ignore]
fn real_surface_payload_branches_present_and_report_correctly() {
    const FRAMES: usize = 60;
    let mut stack = WindowStack::new();
    let mut backend = NullBackend;
    let mut presented = 0usize;
    let mut suboptimal = 0usize;

    // Phase 1 — steady acquisition: every present must land in one of the two
    // payload branches. A cloned payload panics/aborts on drop instead, so
    // reaching this assert at all proves the move-through path.
    for _ in 0..FRAMES {
        match stack.presenter.present(&mut backend) {
            SurfaceFrameOutcome::Presented => presented += 1,
            SurfaceFrameOutcome::PresentedSuboptimal => suboptimal += 1,
            other => panic!("steady frame produced non-payload outcome {other:?}"),
        }
    }
    assert!(
        presented >= 1,
        "the display never delivered a plain Success acquisition"
    );

    // Phase 2 — best-effort Suboptimal/Outdated exercise: request a resize
    // mid-session (the WM applies it asynchronously; a session without a WM
    // declines). `Suboptimal` is near-impossible to force deterministically,
    // so this probe merely gives the branch a chance to occur. Every outcome
    // is absorbed: Outdated reconfigures immediately, Suboptimal reconfigures
    // on the next tick. The surface must stay healthy across the resize —
    // DeviceLost/NoSurface/SurfaceRecreated would mean it did not.
    let resize_accepted = stack
        .window
        .request_inner_size(winit::dpi::LogicalSize::new(640.0, 480.0))
        .is_some();
    if resize_accepted {
        for _ in 0..FRAMES {
            match stack.presenter.present(&mut backend) {
                SurfaceFrameOutcome::Presented
                | SurfaceFrameOutcome::PresentedSuboptimal
                | SurfaceFrameOutcome::Reconfigured
                | SurfaceFrameOutcome::Occluded
                | SurfaceFrameOutcome::Dropped => {}
                other => panic!("post-resize frame produced unexpected outcome {other:?}"),
            }
        }
    }

    stack
        .ctx
        .device()
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("device poll");
    eprintln!(
        "payload presents: {presented} Success, {suboptimal} Suboptimal; \
         post-resize probe: {}",
        if resize_accepted {
            "ran"
        } else {
            "declined by the session"
        }
    );
}
