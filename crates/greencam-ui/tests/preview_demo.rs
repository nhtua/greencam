//! M8 spec §11 rows `preview_demo_macos` (+ `_linux`, `_windows`): the
//! production `PipelineSession` with real capture and the `preview` sink for
//! 600 frames, reporting delivery latency and delivery interval (median and
//! p95).
//!
//! * Delivery interval: time between consecutive delivered frames (the
//!   instant each measured `tick_render` returns).
//! * Capture cadence: time between consecutive capture-arrival wakes the
//!   session's Capture Thread fires (the same wake closure that drives the
//!   windowed app's `EventLoopProxy`).
//! * Delivery latency: capture-arrival wake → `tick_render` returned (the
//!   frame is ingested, composited, submitted, and sitting in the preview slot
//!   the presenter samples).
//!
//! The body is OS-blind: each hardware wrapper asserts
//! `greencam_io::current_platform()` first, then runs the same
//! `run_preview_demo`. `preview_demo_harness_mock_smoke` runs that body on
//! the mock camera (the constructor `new_headless_mock` uses, plus the wake)
//! so the harness is proven on every OS without hardware.
//!
//! Run a hardware wrapper:
//!   cargo test -p greencam-ui --test preview_demo preview_demo_macos -- --ignored --nocapture

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use greencam_core::{
    CaptureReq, FrameFormat, FrameLayout, HostPlatform, OutputPreset, PipelineConfig, SinkState,
    StageHistogram, StageSummary,
};
use greencam_io::{current_platform, enumerate_capture_devices, MOCK_DEVICE_ID, PREVIEW_SINK_ID};
use greencam_ui::app::pipeline::PipelineSession;
use greencam_ui::app::port::OutputCmd;
use greencam_ui::app::PipelinePort;

/// Measured frames for the hardware rows (spec §11).
const DEMO_FRAMES: usize = 600;
/// Measured frames for the hermetic smoke run.
const SMOKE_FRAMES: usize = 30;
/// Arrivals ticked but not measured (first-config sync, pipeline compile).
const WARMUP: usize = 10;
/// Upper bound on one arrival wait before the run fails loudly.
const ARRIVAL_TIMEOUT: Duration = Duration::from_secs(5);

/// Which camera the harness opens.
#[derive(Clone, Copy, Debug)]
enum PreviewSource {
    /// The built-in mock camera (`MOCK_DEVICE_ID`), every OS.
    Mock,
    /// The first non-mock device from `enumerate_capture_devices()`.
    RealCamera,
}

/// Result of one harness run.
#[derive(Debug)]
struct PreviewDemoReport {
    frames: u64,
    latency: StageSummary,
    interval: StageSummary,
    capture_cadence: StageSummary,
    /// Wakes dropped because the bounded arrival channel was full.
    dropped_wakes: u64,
    /// Arrivals the harness skipped because a newer one was already queued
    /// (latest-frame-wins, same as the windowed app).
    coalesced_arrivals: u64,
    layout: FrameLayout,
}

fn plugins_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins")
}

fn elapsed_ns(from: Instant, to: Instant) -> u32 {
    u32::try_from(to.saturating_duration_since(from).as_nanos()).unwrap_or(u32::MAX)
}

fn capture_req(source: PreviewSource) -> CaptureReq {
    match source {
        PreviewSource::Mock => CaptureReq {
            device_id: Some(MOCK_DEVICE_ID.to_owned()),
            width: 640,
            height: 360,
            fps: 60,
            preferred_formats: vec![FrameFormat::Rgba8Unorm],
            prefer_mjpg: false,
        },
        PreviewSource::RealCamera => {
            let device = enumerate_capture_devices()
                .into_iter()
                .find(|device| !device.is_mock)
                .expect("no real capture device enumerated (connect a camera)");
            eprintln!(
                "preview_demo: device id={} label={}",
                device.device_id, device.label
            );
            CaptureReq {
                device_id: Some(device.device_id),
                width: 1920,
                height: 1080,
                fps: 30,
                preferred_formats: vec![FrameFormat::Nv12, FrameFormat::Yuyv],
                prefer_mjpg: true,
            }
        }
    }
}

/// Waits for the next capture arrival and returns its instant, coalescing
/// any arrivals already queued behind it (latest-frame-wins). Only on real
/// starvation (no arrival within `idle`, four capture periods) does it run an
/// unmeasured tick, like the windowed event loop's `WaitUntil` cadence tick:
/// it pumps the device so mapped ingest slots return to the Capture Thread.
/// A shorter idle tick would consume frames before their arrival is
/// measured.
fn next_arrival(
    session: &mut PipelineSession,
    rx: &Receiver<Instant>,
    idle: Duration,
    coalesced: &mut u64,
) -> Instant {
    let deadline = Instant::now() + ARRIVAL_TIMEOUT;
    let mut at = loop {
        match rx.recv_timeout(idle) {
            Ok(at) => break at,
            Err(RecvTimeoutError::Timeout) => {
                assert!(
                    Instant::now() < deadline,
                    "no capture arrival within {ARRIVAL_TIMEOUT:?}"
                );
                session.tick_render().expect("idle tick_render");
                // Drain in-flight work before looping so slow software adapters
                // (WARP / lavapipe) return ingest slots instead of building an
                // unbounded queue backlog.
                let _ = session
                    .engine()
                    .ctx()
                    .device()
                    .poll(wgpu::PollType::wait_indefinitely());
            }
            Err(RecvTimeoutError::Disconnected) => panic!("capture thread wake channel closed"),
        }
    };
    while let Ok(newer) = rx.try_recv() {
        at = newer;
        *coalesced += 1;
    }
    at
}

/// The shared OS-blind harness body: production `PipelineSession`, `preview`
/// sink, `frames` measured arrivals after `WARMUP`.
fn run_preview_demo(source: PreviewSource, frames: usize) -> PreviewDemoReport {
    // Bounded channel: `try_send` from the Capture Thread never allocates and
    // never blocks it; a full channel drops the arrival, counted in
    // `dropped_wakes`.
    let (wake_tx, wake_rx) = sync_channel::<Instant>(8);
    let dropped_wakes = Arc::new(AtomicU64::new(0));
    let dropped_in_wake = Arc::clone(&dropped_wakes);
    let wake: Box<dyn Fn() + Send + Sync> = Box::new(move || {
        if wake_tx.try_send(Instant::now()).is_err() {
            dropped_in_wake.fetch_add(1, Ordering::Relaxed);
        }
    });

    let req = capture_req(source);
    let idle = Duration::from_secs(1) / req.fps.max(1) * 4;
    let dir = plugins_dir();
    let mut session = PipelineSession::new(&[dir.as_path()], req, Some(wake))
        .expect("PipelineSession should build");
    if matches!(source, PreviewSource::Mock) {
        session.publish_config(Arc::new(PipelineConfig {
            output_preset: OutputPreset::P360,
            ..PipelineConfig::default()
        }));
    }
    let layout = session.negotiated_layout();
    session.send_output_cmd(OutputCmd::Start {
        sink_id: PREVIEW_SINK_ID.to_owned(),
        layout,
    });

    let mut coalesced = 0u64;
    for _ in 0..WARMUP {
        next_arrival(&mut session, &wake_rx, idle, &mut coalesced);
        session.tick_render().expect("warmup tick_render");
    }
    assert_eq!(
        session.poll_status().sink_state,
        SinkState::Ready,
        "preview sink should be Ready"
    );
    assert!(
        !session.has_output_ring(),
        "preview stays detached: no readback ring"
    );
    coalesced = 0;
    dropped_wakes.store(0, Ordering::Relaxed);

    let mut latency_hist = StageHistogram::new();
    let mut interval_hist = StageHistogram::new();
    let mut cadence_hist = StageHistogram::new();
    let mut prev_arrival: Option<Instant> = None;
    let mut prev_delivered: Option<Instant> = None;
    for _ in 0..frames {
        let arrival = next_arrival(&mut session, &wake_rx, idle, &mut coalesced);
        session.tick_render().expect("tick_render");
        let delivered = Instant::now();
        latency_hist.record_ns(elapsed_ns(arrival, delivered));
        if let Some(prev) = prev_delivered {
            interval_hist.record_ns(elapsed_ns(prev, delivered));
        }
        if let Some(prev) = prev_arrival {
            cadence_hist.record_ns(elapsed_ns(prev, arrival));
        }
        prev_delivered = Some(delivered);
        prev_arrival = Some(arrival);
    }

    let latency = latency_hist.summary().expect("latency samples");
    let interval = interval_hist.summary().expect("interval samples");
    let capture_cadence = cadence_hist.summary().expect("cadence samples");
    assert_eq!(latency.count, frames as u64);
    assert_eq!(interval.count, frames as u64 - 1);
    assert_eq!(capture_cadence.count, frames as u64 - 1);
    PreviewDemoReport {
        frames: latency.count,
        latency,
        interval,
        capture_cadence,
        dropped_wakes: dropped_wakes.load(Ordering::Relaxed),
        coalesced_arrivals: coalesced,
        layout,
    }
}

fn print_report(name: &str, report: &PreviewDemoReport) {
    let ms = |ns: u32| f64::from(ns) / 1_000_000.0;
    eprintln!(
        "{name}: layout={}x{}@{:?} frames={} coalesced_arrivals={} dropped_wakes={}",
        report.layout.width,
        report.layout.height,
        report.layout.format,
        report.frames,
        report.coalesced_arrivals,
        report.dropped_wakes
    );
    eprintln!(
        "{name}: delivery latency median={:.3} ms p95={:.3} ms",
        ms(report.latency.median_ns),
        ms(report.latency.p95_ns)
    );
    eprintln!(
        "{name}: delivery interval median={:.3} ms p95={:.3} ms",
        ms(report.interval.median_ns),
        ms(report.interval.p95_ns)
    );
    eprintln!(
        "{name}: capture cadence median={:.3} ms p95={:.3} ms",
        ms(report.capture_cadence.median_ns),
        ms(report.capture_cadence.p95_ns)
    );
}

fn assert_platform(expected: HostPlatform, os: &str) {
    assert_eq!(current_platform(), expected, "run this on {os}");
}

/// Hermetic proof of the harness body (mock camera, no hardware).
#[test]
fn preview_demo_harness_mock_smoke() {
    let report = run_preview_demo(PreviewSource::Mock, SMOKE_FRAMES);
    print_report("preview_demo_harness_mock_smoke", &report);
    assert_eq!(report.frames, SMOKE_FRAMES as u64);
    assert!(report.latency.p95_ns >= report.latency.median_ns);
    assert!(report.interval.p95_ns >= report.interval.median_ns);
    assert!(report.capture_cadence.p95_ns >= report.capture_cadence.median_ns);
}

// Setup: connect or enable a camera, and grant the terminal camera access in
// System Settings › Privacy & Security › Camera.
// Run: cargo test -p greencam-ui --test preview_demo preview_demo_macos -- --ignored --nocapture
#[test]
#[ignore = "requires macOS, a camera, and terminal camera access (System Settings › Privacy & Security › Camera)"]
fn preview_demo_macos() {
    assert_platform(HostPlatform::MacOs, "macOS");
    let report = run_preview_demo(PreviewSource::RealCamera, DEMO_FRAMES);
    print_report("preview_demo_macos", &report);
}

// Setup: plug a UVC camera; the user must be in the `video` group.
// Run: cargo test -p greencam-ui --test preview_demo preview_demo_linux -- --ignored --nocapture
#[test]
#[ignore = "requires Linux and a plugged UVC camera"]
fn preview_demo_linux() {
    assert_platform(HostPlatform::Linux, "Linux");
    let report = run_preview_demo(PreviewSource::RealCamera, DEMO_FRAMES);
    print_report("preview_demo_linux", &report);
}

// Setup: plug a UVC camera and allow camera access in Settings › Privacy &
// security › Camera (desktop apps).
// Run: cargo test -p greencam-ui --test preview_demo preview_demo_windows -- --ignored --nocapture
#[test]
#[ignore = "requires Windows and a camera"]
fn preview_demo_windows() {
    assert_platform(HostPlatform::Windows, "Windows");
    let report = run_preview_demo(PreviewSource::RealCamera, DEMO_FRAMES);
    print_report("preview_demo_windows", &report);
}
