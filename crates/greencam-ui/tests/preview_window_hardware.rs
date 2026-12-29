//! Ignored real-macOS GPU surface smoke test for the M10 popup blit.
//!
//! This test uses a real winit window, a surface-compatible `GpuContext`, and
//! the production `PreviewBlitBackend`; it does not use a mock surface. Run it
//! from a desktop session with a GPU:
//!
//! ```text
//! cargo test -p greencam-ui --test preview_window_hardware \
//!     -- --ignored --nocapture --test-threads=1
//! ```
//!
//! Manual Window Capture / Screen Sharing QA (the consumer matrix is not
//! automated by this smoke test):
//!
//! 1. Build and package `GreenCam.app`, then launch it from Finder (for
//!    example, open `/Applications/GreenCam.app` in Finder). Do not launch the
//!    bundled app from a terminal for the Window Capture checks.
//! 2. In System Settings › Privacy & Security › Screen Recording, enable
//!    GreenCam (or approve the prompt when the consumer requests capture).
//!    Camera permission is separately under Privacy & Security › Camera.
//! 3. In GreenCam, choose a real camera and click Start. Select
//!    **GreenCam Virtual Camera Preview** in each consumer's Window Capture /
//!    Share Window picker. Record the result separately for OBS, Zoom, Google
//!    Meet, Microsoft Teams, and Discord; do not infer universal support.
//! 4. Exercise focus/occlusion, minimization, resize/maximize, mirror/Compare,
//!    720p/1080p changes, TDR, Close/Cmd+W, and Cmd+Q with a dirty Look. The
//!    expected shell behavior is in `docs/modules/m10-macos-preview-window/spec.md`
//!    §5.5; record actual outcomes in `results.md`.
//!
//! The automated portion below proves real surface acquisition and direct GPU
//! blit presentation only. It does not prove Window Capture permissions,
//! consumer compatibility, popup event routing, TDR recovery, or performance.

#![cfg(feature = "frontend-egui")]
#![forbid(unsafe_code)]

use std::sync::Arc;
use std::time::Duration;

use greencam_core::HostPlatform;
use greencam_gpu::compositor::PreviewSlot;
use greencam_gpu::ingest::{create_camera_base_texture, GpuContext};
use greencam_ui::frontend::egui::preview_window::PreviewBlitBackend;
use greencam_ui::surface::{PresenterPort, PreviewPresenter, SurfaceFrameOutcome, WgpuSurfaceApi};
use winit::dpi::LogicalSize;
use winit::window::{Window, WindowAttributes};

#[allow(deprecated)]
#[test]
#[ignore]
fn real_macos_preview_blit_surface_smoke() {
    assert_eq!(
        greencam_io::current_platform(),
        HostPlatform::MacOs,
        "run this ignored smoke test only on macOS with a desktop session"
    );

    // winit 0.30: this pre-loop construction deliberately uses the deprecated
    // EventLoop::create_window entry point, as the existing hardware suites do.
    let event_loop = winit::event_loop::EventLoop::<()>::with_user_event()
        .build()
        .expect("event loop — requires a macOS desktop session");
    let window: Arc<Window> = Arc::new(
        event_loop
            .create_window(
                WindowAttributes::default()
                    .with_title("GreenCam Virtual Camera Preview — hardware smoke")
                    .with_visible(true)
                    .with_resizable(true)
                    .with_inner_size(LogicalSize::new(640.0, 360.0)),
            )
            .expect("real preview window"),
    );

    let display = event_loop.owned_display_handle();
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_with_display_handle(
        Box::new(display),
    ));
    let surface = instance
        .create_surface(Arc::clone(&window))
        .expect("real preview surface");
    let ctx = GpuContext::new_with_instance_and_surface(instance, &surface)
        .expect("surface-compatible GPU context");
    let capabilities = surface.get_capabilities(ctx.adapter());
    let size = window.inner_size();
    let mut presenter = PreviewPresenter::new(ctx.device().clone(), ctx.queue().clone(), None);
    presenter
        .attach_surface(
            Box::new(WgpuSurfaceApi::new(surface)),
            &capabilities,
            (size.width.max(1), size.height.max(1)),
        )
        .expect("configure real preview surface");

    let mut backend =
        PreviewBlitBackend::new(ctx.device(), ctx.queue(), presenter.surface_format());
    let source = create_camera_base_texture(ctx.device(), 640, 360);
    backend.bind_external_texture(
        PreviewSlot::TargetA,
        &source.create_view(&wgpu::TextureViewDescriptor::default()),
    );
    backend.set_frame(PreviewSlot::TargetA, false, false);

    let mut presented = 0usize;
    for _ in 0..120 {
        match presenter.present(&mut backend) {
            SurfaceFrameOutcome::Presented | SurfaceFrameOutcome::PresentedSuboptimal => {
                presented += 1;
            }
            SurfaceFrameOutcome::Reconfigured
            | SurfaceFrameOutcome::SurfaceRecreated
            | SurfaceFrameOutcome::Occluded
            | SurfaceFrameOutcome::Dropped => {}
            other => panic!("unexpected real-surface outcome: {other:?}"),
        }
        std::thread::sleep(Duration::from_millis(16));
    }
    assert!(
        presented > 0,
        "the real macOS surface never presented a blit frame"
    );
    ctx.device()
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("complete real preview blit commands");
    eprintln!("real macOS preview blit presents: {presented}/120");
}
