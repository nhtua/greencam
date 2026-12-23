//! Real window-manager round-trip for the continuous viewport window lock
//! (VL Task 4): ONE `Window::request_inner_size` is issued on the first
//! `Resized`, and the next `Resized` must apply the locked size within ±2 px.
//! A refusal, clamp, or silent WM exits 1; an applied lock exits 0. The request
//! is never retried.
//!
//! The lock geometry itself is unit-tested in-crate
//! (`AppController::plan_window_lock`); this example inlines the same math with
//! UI scale 1.0 and a chosen 1400×900 starting window.
//!
//! Run on the user's Hyprland (native Wayland) or X11 session (needs a display):
//!
//! ```sh
//! cargo run -p greencam-ui --features frontend-egui --example real_window_lock
//! ```
//!
//! This host has no WM, so native Wayland/X11 verification remains a manual
//! gap. winit 0.30.13 does not support `WINIT_UNIX_BACKEND`; no backend override
//! is attempted here.

use std::process::ExitCode;
use std::time::{Duration, Instant};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalSize};
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::window::{Window, WindowAttributes, WindowId};

/// Chrome in points, matching the shell's current-tier measurements (580 wide:
/// rails + gutter; 104 tall: io bar + toolbar + diagnostics bar).
const CHROME_W_PTS: f32 = 580.0;
const CHROME_H_PTS: f32 = 104.0;
/// Output aspect the locked stage must match (1920x1080 default).
const ASPECT: f32 = 1920.0 / 1080.0;
/// Narrowest locked window width in egui points, before OS scale.
const MIN_WINDOW_WIDTH_PTS: f32 = 800.0;
const UI_SCALE: f32 = 1.0;
/// Pump deadline: a WM that silently declines never fires `Resized`.
const DEADLINE: Duration = Duration::from_secs(5);

fn main() -> ExitCode {
    let event_loop = EventLoop::new().expect("event loop (needs a display)");
    let mut probe = LockProbe {
        deadline: Instant::now() + DEADLINE,
        window: None,
        work_area: None,
        target: None,
        imprecise: false,
        requested: false,
        exit_code: 0,
    };
    event_loop
        .run_app(&mut probe)
        .expect("event loop run (needs a display)");
    let exit_code = probe.exit_code;
    println!("exit code: {exit_code}");
    ExitCode::from(exit_code)
}

/// Creates the window, computes the locked target, requests the resize ONCE on
/// the first `Resized`, and reports the size the WM actually applied.
struct LockProbe {
    deadline: Instant,
    window: Option<Window>,
    work_area: Option<(u32, u32)>,
    target: Option<PhysicalSize<u32>>,
    imprecise: bool,
    requested: bool,
    exit_code: u8,
}

impl ApplicationHandler for LockProbe {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        self.window = Some(
            event_loop
                .create_window(
                    WindowAttributes::default()
                        .with_inner_size(LogicalSize::new(1400.0_f64, 900.0_f64)),
                )
                .expect("window creation (needs a display)"),
        );

        // winit 0.30 exposes the primary monitor's FULL physical size; Wayland
        // can report no monitor, in which case no work-area clamp is available.
        self.work_area = event_loop
            .primary_monitor()
            .map(|monitor| monitor.size())
            .map(|size| (size.width, size.height));

        let window = self.window.as_ref().expect("window just created");
        let inner = window.inner_size();
        let (target, imprecise) = lock_target(inner, window.scale_factor() as f32, self.work_area);
        self.target = Some(target);
        self.imprecise = imprecise;

        println!(
            "inner {}x{} px (os_scale {}), monitor bound {:?}, lock target {:?} (imprecise {imprecise}) — requesting ONCE on the first Resized",
            inner.width,
            inner.height,
            window.scale_factor(),
            self.work_area,
            self.target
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
                    // The initial map resize is the request point; the NEXT
                    // `Resized` is unambiguously the WM's outcome.
                    self.requested = true;
                    let target = self.target.expect("target computed");
                    let immediate = self
                        .window
                        .as_ref()
                        .expect("window created")
                        .request_inner_size(target);
                    if let Some(applied) = immediate {
                        self.exit_code = report(applied, target, self.imprecise, self.work_area);
                        event_loop.exit();
                    }
                    return;
                }
                self.exit_code = report(
                    size,
                    self.target.expect("target computed"),
                    self.imprecise,
                    self.work_area,
                );
                event_loop.exit();
            }
            WindowEvent::CloseRequested => {
                println!("verdict: closed before a WM resize verdict");
                self.exit_code = 1;
                event_loop.exit();
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if Instant::now() >= self.deadline {
            if self.requested {
                println!("verdict: no Resized within {DEADLINE:?} — WM refused or stayed silent");
            } else {
                println!("verdict: no initial Resized within {DEADLINE:?} — request never issued");
            }
            self.exit_code = 1;
            event_loop.exit();
        }
    }
}

/// Inline `AppController::plan_window_lock` math: preserve/floor width, derive
/// height from the output aspect, and shrink WIDTH to the work area without
/// breaking the aspect lock. The floor wins when the work area is too small.
fn lock_target(
    inner: PhysicalSize<u32>,
    os_scale: f32,
    work_area: Option<(u32, u32)>,
) -> (PhysicalSize<u32>, bool) {
    let scale = os_scale * UI_SCALE;
    let chrome_w = CHROME_W_PTS * scale;
    let chrome_h = CHROME_H_PTS * scale;
    let inner_w = inner.width as f32;
    let stage_w = inner_w - chrome_w;
    if stage_w <= 0.0 {
        return (
            PhysicalSize::new(inner.width.max(1), inner.height.max(1)),
            true,
        );
    }

    let floor_w = MIN_WINDOW_WIDTH_PTS * scale;
    let mut width = inner_w.max(floor_w);
    let mut height = (width - chrome_w) / ASPECT + chrome_h;
    let mut imprecise = false;
    if let Some((work_w, work_h)) = work_area {
        let allowed = (work_w as f32).min((work_h as f32 - chrome_h) * ASPECT + chrome_w);
        if width > allowed {
            if allowed >= floor_w {
                width = allowed;
                height = (width - chrome_w) / ASPECT + chrome_h;
            } else {
                width = floor_w;
                height = (floor_w - chrome_w) / ASPECT + chrome_h;
                imprecise = true;
            }
        }
    }
    (
        PhysicalSize::new(
            width.round().max(1.0) as u32,
            height.round().max(1.0) as u32,
        ),
        imprecise,
    )
}

/// Print the WM verdict and return the process exit code. Rounding drift beyond
/// ±2 px, an imprecise plan, or a size outside the monitor bound is a refusal.
fn report(
    applied: PhysicalSize<u32>,
    requested: PhysicalSize<u32>,
    imprecise: bool,
    work_area: Option<(u32, u32)>,
) -> u8 {
    println!("WM applied {applied:?}; requested {requested:?}");
    let off = applied
        .width
        .abs_diff(requested.width)
        .max(applied.height.abs_diff(requested.height));
    let outside = work_area.is_some_and(|(bw, bh)| applied.width > bw || applied.height > bh);
    if off > 2 || imprecise || outside {
        println!("verdict: WM refused/clamped the lock (drift {off} px) — no retry");
        1
    } else {
        println!("verdict: lock applied within ±2 px — one-shot contract holds");
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_uses_per_axis_lock_tolerance() {
        assert_eq!(
            report(
                PhysicalSize::new(1402, 1002),
                PhysicalSize::new(1400, 1000),
                false,
                None,
            ),
            0
        );
        assert_eq!(
            report(
                PhysicalSize::new(1403, 1000),
                PhysicalSize::new(1400, 1000),
                false,
                None,
            ),
            1
        );
    }
}
