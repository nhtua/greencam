//! Real window-manager round-trip for the one-shot window fit (UX-09 /
//! Task 12): a SINGLE `Window::request_inner_size` must land on the next
//! `Resized` (or be clamped by the WM) — the contract is never a retry. This
//! is the part that cannot be tested headless: libtest runs tests on spawned
//! threads, and winit refuses to create an event loop off the main thread,
//! so the check lives here as an example (its `main` runs on the OS main
//! thread; no platform-specific escape hatch needed).
//!
//! The fit geometry itself is unit-tested in-crate
//! (`AppController::plan_window_fit`); this example only inlines the aspect
//! projection to produce a target and verifies the WM round-trip.
//!
//! Run (needs a display):
//!
//! ```sh
//! cargo run -p greencam-ui --features frontend-egui --example real_window_fit
//! ```

use std::time::{Duration, Instant};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalSize};
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::window::{Window, WindowAttributes, WindowId};

/// Chrome in points, matching the shell's measurements (580 wide: rails +
/// gutter for the current tier; 104 tall: io bar + toolbar + diagnostics bar).
const CHROME_W_PTS: f32 = 580.0;
const CHROME_H_PTS: f32 = 104.0;
/// Output aspect the fitted stage must match (1920x1080 default).
const ASPECT: f32 = 1920.0 / 1080.0;
/// Pump deadline: a WM that silently declines never fires `Resized` —
/// undetectable by design, and the request is never retried.
const DEADLINE: Duration = Duration::from_secs(5);

fn main() {
    let event_loop = EventLoop::new().expect("event loop (needs a display)");
    let mut probe = FitProbe {
        deadline: Instant::now() + DEADLINE,
        window: None,
        work_area: None,
        target: None,
        requested: false,
    };
    event_loop
        .run_app(&mut probe)
        .expect("event loop run (needs a display)");
}

/// Creates the window, computes the fit target, requests the resize ONCE on
/// the first `Resized` (the initial map event — production arms its pending
/// target at request time, so the NEXT `Resized` is the outcome), and reports
/// the size the WM actually applied.
struct FitProbe {
    deadline: Instant,
    window: Option<Window>,
    work_area: Option<(u32, u32)>,
    target: Option<PhysicalSize<u32>>,
    requested: bool,
}

impl ApplicationHandler for FitProbe {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            // Redundant resume: the one-shot request already went out.
            return;
        }
        self.window = Some(
            event_loop
                .create_window(
                    WindowAttributes::default()
                        .with_inner_size(LogicalSize::new(800.0_f64, 600.0_f64)),
                )
                .expect("window creation (needs a display)"),
        );

        // The bound winit 0.30 exposes: the primary monitor's FULL physical
        // size (no work-area API exists; Wayland reports no monitor → no clamp).
        self.work_area = event_loop
            .primary_monitor()
            .map(|monitor| monitor.size())
            .map(|size| (size.width, size.height));

        // Nearest inner size whose viewport stage matches the output aspect:
        // project the current stage onto the aspect line, add chrome back, clamp.
        let window = self.window.as_ref().expect("window just created");
        let os_scale = window.scale_factor() as f32;
        let inner = window.inner_size();
        let chrome_w = CHROME_W_PTS * os_scale;
        let chrome_h = CHROME_H_PTS * os_scale;
        let stage_w = inner.width as f32 - chrome_w;
        let stage_h = inner.height as f32 - chrome_h;
        self.target = Some(if stage_w > 0.0 && stage_h > 0.0 {
            // Euclidean projection of (stage_w, stage_h) onto stage_w = ASPECT·stage_h.
            let t = (stage_w * ASPECT + stage_h) / (ASPECT * ASPECT + 1.0);
            let w = (t * ASPECT + chrome_w).round() as u32;
            let h = (t + chrome_h).round() as u32;
            let (w, h) = match self.work_area {
                Some((bw, bh)) => (w.min(bw), h.min(bh)),
                None => (w, h),
            };
            PhysicalSize::new(w.max(1), h.max(1))
        } else {
            // Degenerate window (smaller than its chrome): keep the size.
            inner
        });

        println!(
            "inner {}x{} px (os_scale {os_scale}), monitor bound {:?}, fit target {:?} — requesting ONCE on the first Resized",
            inner.width, inner.height, self.work_area, self.target
        );
        event_loop.set_control_flow(ControlFlow::WaitUntil(self.deadline));
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        match event {
            WindowEvent::Resized(size) => {
                if !self.requested {
                    // The initial map resize: this is where the one-shot
                    // request goes out — never before, so the NEXT `Resized`
                    // is unambiguously the outcome.
                    self.requested = true;
                    let window = self.window.as_ref().expect("window created");
                    let target = self.target.expect("target computed");
                    // Immediate-apply platforms answer synchronously;
                    // X11/Wayland answer on the next `Resized`.
                    if let Some(immediate) = window.request_inner_size(target) {
                        report(immediate, self.work_area, target);
                        event_loop.exit();
                    }
                    return;
                }
                report(size, self.work_area, self.target.expect("target computed"));
                event_loop.exit();
            }
            WindowEvent::CloseRequested => event_loop.exit(),
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if Instant::now() >= self.deadline {
            if self.requested {
                println!(
                    "no Resized within {DEADLINE:?} — WM silent denial (reported gap, never retried)"
                );
            } else {
                println!("no initial Resized within {DEADLINE:?} — request never issued");
            }
            event_loop.exit();
        }
    }
}

/// The applied size stays within the monitor bound (the clamp target) and the
/// single request sufficed; beyond rounding drift the WM clamped further —
/// the production path explains that once via the toast, never retries.
fn report(applied: PhysicalSize<u32>, work_area: Option<(u32, u32)>, requested: PhysicalSize<u32>) {
    println!("WM applied {applied:?}");
    if let Some((bw, bh)) = work_area {
        assert!(
            applied.width <= bw && applied.height <= bh,
            "applied {applied:?} escapes the monitor bound {bw}x{bh}"
        );
    }
    let off = i64::from(applied.width.abs_diff(requested.width))
        + i64::from(applied.height.abs_diff(requested.height));
    if off > 2 {
        println!("WM clamped the request (drift {off} px) — one-shot outcome, no retry");
    } else {
        println!("single request landed within rounding — one-shot contract holds");
    }
}
