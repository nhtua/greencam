//! M3 Task 8 (plan §4 Task 8, spec §7): the AM-25 framework system gate.
//!
//! Two tests live here:
//!
//! 1. `framework_baseline_300_frames_headless` — the non-ignored framework
//!    baseline that runs under `cargo test --workspace`: 300 mock frames
//!    through the production path (M2 five-layer composite → M3 pack /
//!    4-slot readback ring → mock output, no AI, no plugins). It asserts
//!    structural invariants (frame counts, pass/swap structure, every frame
//!    delivered to the sink) and PRINTS the per-stage median/p95 baseline.
//!    It deliberately does NOT assert the 11.5 ms gate headless: software
//!    rendering can exceed it, and AM-25 gates real hardware only.
//!
//! 2. `v4l2_hardware_system_gate_p95` — `#[ignore]` real-hardware gate
//!    (Linux + `backend-linux`): V4L2 capture → M2 five-layer composite →
//!    M3 pack/ring → `v4l2loopback` `/dev/video10`, reporting per-stage
//!    `StageHistogram` median & p95 for `Capture`, `Unpack`, `Composite`,
//!    `Pack`, `Output`, and asserting the total active frame p95 against
//!    `SYSTEM_GATE_RAW_YUV_P95_NS` (11.5 ms) or `SYSTEM_GATE_MJPG_30HZ_P95_NS`
//!    (22.0 ms) by capture class (AM-25). The gate constants are imported
//!    from `greencam_core::budget` and never redefined here.
//!
//! 3. `host_capture_system_gate_p95` — `#[ignore]` OS-blind real-hardware
//!    gate (M8 spec §11): the first real device from
//!    `greencam_io::enumerate_capture_devices()`, opened through the host
//!    facade `greencam_io::open_capture` → the same five-layer composite →
//!    pack / readback ring → `MockOutput`. Same stage rows and the same
//!    capture-class gate as test 2, with no platform `cfg`, so it runs on
//!    every OS whose capture backend has landed. Its `Capture` row differs
//!    from test 2: it times busy fill time only — the successful staging
//!    fill, excluding the idle wait for the next camera frame (design doc §5
//!    busy-time definition) — while test 2 times the whole `feed_with` wait.
//!
//! Stage attribution (design doc §5): `RenderEngine::render_frame` is one
//! monolithic encoder (ingest-unpack + composite + pack encode + submit +
//! poll in a single submit per frame), so the gated loop times `Capture`
//! (staging fill), `Composite` (`render_frame` elapsed — same precedent as
//! `composable_layers_real_capture`, including the unpack and pack encode it
//! carries), and `Output` (non-blocking ring pump + sink submit — production
//! Output-Thread semantics), with the gated total the per-frame sum of the
//! three. `Unpack` and `Pack` get short isolated probe phases on the same
//! `GpuContext` (standalone ingest pipeline / standalone pack ring over a
//! static source) — labeled stage-cost diagnostics, not part of the gated
//! loop.
//!
//! Hardware gap: the dev host has no `/dev/video10` and no sudo, so the
//! `#[ignore]` gate compiles but never executes here; the unrun hardware
//! measurement is reported as an explicit gap in the Task 8 report, and the
//! Spike 9.7-3 / gate conclusion lands in the design doc only after a real
//! hardware run (`AGENTS.md`).
//!
//! Zero per-frame heap allocation in both loops: every buffer, config, and
//! input is pre-allocated outside the measured window. Production-loop
//! allocation stays enforced by greencam-gpu's `render_loop_alloc` source
//! scan and the `countme` steady-state tests (Task 6/10 own that evidence).

#![deny(unsafe_code)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use greencam_core::{
    budget::{SYSTEM_GATE_MJPG_30HZ_P95_NS, SYSTEM_GATE_RAW_YUV_P95_NS},
    layer::{
        BlendMode, LayerInstance, LayerKind, LayerScope, OutputPreset, ParamValue, PassScale,
        PipelineConfig,
    },
    Capture, CaptureReq, FrameFormat, FrameLayout, MockCapture, MockOutput, Output, SinkKind,
    StageHistogram, StageSummary, YuvColorSpace,
};
use greencam_gpu::{
    compositor::{LayerFrameInput, OverlayInstanceInput},
    ingest::{CaptureIngestWriter, GpuContext, IngestPipeline},
    limits::GpuLimits,
    matte::MASK_SIZE,
    output::{OutputReadbackReader, RingConfig},
    recovery::RenderEngine,
    texture::{AssetSource, TextureHandle, TextureManager},
};
use greencam_io::{enumerate_capture_devices, open_capture, RawCaptureFormat};

/// P360 headless dimensions: capture and output preset match 1:1 (no aspect
/// scaling in the scenario path).
const W: u32 = 640;
const H: u32 = 360;

/// Timed steady-state frames (the AM-25 window; ≥ 300 per plan Task 8).
const FRAMES: usize = 300;

/// Warmup frames (first-config sync + pipeline compilation + first readbacks);
/// delivered like measured frames so the mailbox starts empty.
const WARMUP: usize = 3;

/// Five-layer stack structure (resolution-independent): base blit + cutout +
/// 2 filters + 1 batched overlay pass; swaps: cutout + 2 filters.
const PASSES: u32 = 5;
const SWAPS: u32 = 3;

/// 4x4 solid-green RGBA8 PNG, hand-embedded because `greencam-io` has no
/// `image` dependency: IHDR 4x4, depth 8, colour type 6, one zlib IDAT, IEND.
/// CRCs verified against `zlib.crc32`; decodes to (0, 255, 0, 255) per texel.
const OVERLAY_PNG: [u8; 72] = [
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x04, 0x08, 0x06, 0x00, 0x00, 0x00, 0xA9, 0xF1, 0x9E,
    0x7E, 0x00, 0x00, 0x00, 0x0F, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x60, 0xF8, 0x8F, 0x06,
    0x49, 0x17, 0x00, 0x00, 0x2C, 0x50, 0x1F, 0xE1, 0xFC, 0xD4, 0x8F, 0x57, 0x00, 0x00, 0x00, 0x00,
    0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
];

fn elapsed_ns(start: Instant) -> u32 {
    u32::try_from(start.elapsed().as_nanos()).unwrap_or(u32::MAX)
}

/// Builds a `RenderEngine` over a 640x360 `MockCapture` (fixed color bars).
fn build_engine() -> (RenderEngine, MockCapture) {
    let ctx = GpuContext::new_headless().expect("headless wgpu context should initialize");
    let mut capture = MockCapture::fixed();
    let layout = capture
        .open(CaptureReq {
            device_id: None,
            width: W,
            height: H,
            fps: 60,
            preferred_formats: vec![FrameFormat::Rgba8Unorm],
            prefer_mjpg: false,
        })
        .expect("MockCapture::open should succeed");
    let ingest = IngestPipeline::new(&ctx, layout.width, layout.height, layout.byte_len())
        .expect("IngestPipeline::new should succeed");
    let textures = TextureManager::new(ctx.device(), ctx.queue(), GpuLimits::default());
    let engine =
        RenderEngine::new(ctx, ingest, textures).expect("RenderEngine::new should succeed");
    (engine, capture)
}

/// 256x256 mask: left half = `left`, 0 elsewhere. Static mock mask — real
/// inference matting lands in M6.
fn half_mask(left: u8) -> [u8; (MASK_SIZE * MASK_SIZE) as usize] {
    let mut mask = [0u8; (MASK_SIZE * MASK_SIZE) as usize];
    for y in 0..MASK_SIZE as usize {
        for x in 0..(MASK_SIZE / 2) as usize {
            mask[y * MASK_SIZE as usize + x] = left;
        }
    }
    mask
}

/// Polls the asset worker until `handle`'s slot is Ready (bounded ~10 s).
fn wait_asset_ready(engine: &mut RenderEngine, handle: &TextureHandle) -> TextureHandle {
    for _ in 0..2000 {
        engine
            .textures_mut()
            .poll_decoded()
            .expect("poll_decoded should succeed");
        if let Some(current) = engine.textures().current_handle(handle.index) {
            return current;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!(
        "asset slot {} never became Ready (decode stall)",
        handle.index
    );
}

/// Requests the embedded PNG overlay, waits for decode, registers it, and
/// returns the overlay slot index.
fn register_png_overlay(engine: &mut RenderEngine) -> u32 {
    let handle = engine
        .textures_mut()
        .request_asset(0, AssetSource::EncodedPngBytes(Arc::from(&OVERLAY_PNG[..])));
    let ready = wait_asset_ready(engine, &handle);
    engine
        .register_overlay_asset(&ready)
        .expect("overlay asset should register")
}

/// Fills one capture frame, retrying until a frame is queued and a writable
/// staging slot is free (latest-frame-wins). When no slot is writable,
/// re-arms slot mapping (`render_prepare_slots`, which polls the device so
/// pending `map_async` callbacks dispatch) and retries — the M1 ingest
/// pattern; `attempts` bounds the wait so a stalled device fails loudly.
fn feed_with<C: Capture + ?Sized>(
    engine: &mut RenderEngine,
    writer: &mut CaptureIngestWriter,
    capture: &mut C,
    attempts: u32,
) {
    for _ in 0..attempts {
        if writer
            .fill_from_capture(capture)
            .expect("fill_from_capture should succeed")
            .is_some()
        {
            return;
        }
        let device = engine.ctx().device().clone();
        engine
            .ingest_mut()
            .ring_mut()
            .render_prepare_slots(&device)
            .expect("render_prepare_slots should succeed");
        std::thread::sleep(Duration::from_millis(2));
    }
    panic!("no writable ingest slot (ring stall)");
}

fn layer(id: u64, kind: LayerKind) -> LayerInstance {
    LayerInstance {
        instance_id: id,
        plugin_id: String::new(),
        kind,
        enabled: true,
        scope: LayerScope::default(),
        opacity: 1.0,
        blend: BlendMode::default(),
        scale: PassScale::default(),
        requires: Vec::new(),
        params: Vec::new(),
    }
}

fn filter_layer(id: u64, scope: LayerScope, exposure: f32) -> LayerInstance {
    let mut f = layer(id, LayerKind::Filter);
    f.scope = scope;
    f.params = vec![("exposure".to_owned(), ParamValue::Slider(exposure))];
    f
}

fn overlay_layer(id: u64) -> LayerInstance {
    let mut o = layer(id, LayerKind::Overlay);
    o.blend = BlendMode::SrcOver;
    o
}

fn rt(id: u64) -> LayerFrameInput<'static> {
    LayerFrameInput {
        instance_id: id,
        active: true,
        uniform_bytes: &[],
        overlay: None,
        filter_asset: None,
    }
}

fn rt_overlay(id: u64, asset: u32) -> LayerFrameInput<'static> {
    LayerFrameInput {
        instance_id: id,
        active: true,
        uniform_bytes: &[],
        overlay: Some(OverlayInstanceInput {
            asset,
            array_slice: 0,
            rect: [0.0, 0.0, 1.0, 1.0],
            uv_rect: [0.0, 0.0, 1.0, 1.0],
            opacity: 1.0,
        }),
        filter_asset: None,
    }
}

/// The five-layer stack used by both tests: `PersonCutout` + two scoped
/// filters + two batched `SrcOver` overlays (one batched overlay pass).
fn five_layer_config(preset: OutputPreset) -> PipelineConfig {
    PipelineConfig {
        layers: vec![
            layer(1, LayerKind::PersonCutout),
            filter_layer(2, LayerScope::All, 0.1),
            filter_layer(3, LayerScope::BackgroundOnly, 0.1),
            overlay_layer(4),
            overlay_layer(5),
        ],
        output_preset: preset,
        ..Default::default()
    }
}

fn five_layer_inputs(overlay_slot: u32) -> Vec<LayerFrameInput<'static>> {
    vec![
        rt(1),
        rt(2),
        rt(3),
        rt_overlay(4, overlay_slot),
        rt_overlay(5, overlay_slot),
    ]
}

/// Pumps the attached ring until one published frame is delivered to `sink`
/// (headless determinism: every frame lands; bounded by wall-clock time so
/// slow software adapters never time out prematurely).
fn pump_deliver(engine: &mut RenderEngine, reader: &OutputReadbackReader, sink: &mut MockOutput) {
    const READBACK_TIMEOUT: Duration = Duration::from_secs(10);
    let device = engine.ctx().device().clone();
    let deadline = Instant::now() + READBACK_TIMEOUT;
    loop {
        if let Some(ring) = engine.output_ring_mut() {
            ring.poll_and_publish(&device);
        }
        match reader.try_consume(|frame| sink.submit(*frame)) {
            Some(Ok(())) => return,
            Some(Err(err)) => panic!("mock output submit failed: {err:?}"),
            None => {}
        }
        if Instant::now() >= deadline {
            panic!("readback never published within {READBACK_TIMEOUT:?} (headless stall)");
        }
        std::thread::yield_now();
    }
}

/// The non-ignored framework baseline (spec §7): 300 mock frames through the
/// production path, asserting structural invariants and printing the
/// per-stage median/p95 baseline. Deliberately no gate assertion headless —
/// AM-25 gates real hardware only (the `#[ignore]` test below).
#[test]
fn framework_baseline_300_frames_headless() {
    let (mut engine, mut capture) = build_engine();
    let mut writer = engine.ingest_mut().writer();
    engine.upload_matte_mask(&half_mask(255));
    let overlay_slot = register_png_overlay(&mut engine);

    // YUYV 640x360 output: capture and output presets match 1:1.
    let out_layout = FrameLayout {
        width: W,
        height: H,
        stride_bytes: W * 2,
        format: FrameFormat::Yuyv,
    };
    let color = YuvColorSpace::for_raw_yuv(H);
    let mut sink = MockOutput::new(SinkKind::VirtualCamera);
    sink.start(out_layout)
        .expect("MockOutput::start should succeed");
    let reader = engine
        .attach_output(&RingConfig::new(out_layout, color))
        .expect("attach_output should succeed");

    let config = five_layer_config(OutputPreset::P360);
    let inputs = five_layer_inputs(overlay_slot);

    // Warmup: first-config sync, pipeline compilation, first readbacks — all
    // delivered so the measured loop starts with an empty mailbox.
    for _ in 0..WARMUP {
        feed_with(&mut engine, &mut writer, &mut capture, 1000);
        let frame = engine
            .render_frame(&config, &inputs)
            .expect("warmup frame should render");
        assert_eq!(frame.render_passes_executed, PASSES, "warmup passes");
        assert_eq!(frame.ping_pong_swaps, SWAPS, "warmup swaps");
        pump_deliver(&mut engine, &reader, &mut sink);
    }

    let mut capture_hist = StageHistogram::new();
    let mut composite_hist = StageHistogram::new();
    let mut output_hist = StageHistogram::new();
    let mut total_hist = StageHistogram::new();

    let frames = if !engine.ctx().is_software_adapter()
        || std::env::var_os("GREENCAM_TEST_FULL").is_some()
    {
        FRAMES
    } else {
        30
    };
    if frames < FRAMES {
        eprintln!("system_gate_framework_p95: CPU software adapter detected; running {frames} headless frames (set GREENCAM_TEST_FULL=1 for {FRAMES})");
    }
    for _ in 0..frames {
        let cap_start = Instant::now();
        feed_with(&mut engine, &mut writer, &mut capture, 1000);
        let cap_ns = elapsed_ns(cap_start);

        let comp_start = Instant::now();
        let frame = engine
            .render_frame(&config, &inputs)
            .expect("frame should render");
        let comp_ns = elapsed_ns(comp_start);
        assert_eq!(frame.render_passes_executed, PASSES, "render passes");
        assert_eq!(frame.ping_pong_swaps, SWAPS, "ping-pong swaps");
        assert!(!frame.passthrough, "five-layer frame is not passthrough");

        let out_start = Instant::now();
        pump_deliver(&mut engine, &reader, &mut sink);
        let out_ns = elapsed_ns(out_start);

        capture_hist.record_ns(cap_ns);
        composite_hist.record_ns(comp_ns);
        output_hist.record_ns(out_ns);
        total_hist.record_ns(cap_ns.saturating_add(comp_ns).saturating_add(out_ns));
    }

    assert_eq!(
        sink.received_count(),
        (frames + WARMUP) as u64,
        "every warmup + measured frame delivered to the sink"
    );

    let capture_summary = capture_hist.summary().expect("capture summary");
    let composite_summary = composite_hist.summary().expect("composite summary");
    let output_summary = output_hist.summary().expect("output summary");
    let total_summary = total_hist.summary().expect("total summary");
    assert_eq!(capture_summary.count, frames as u64);
    assert_eq!(composite_summary.count, frames as u64);
    assert_eq!(output_summary.count, frames as u64);
    assert_eq!(total_summary.count, frames as u64);
    assert!(
        total_summary.p95_ns >= total_summary.median_ns,
        "p95 must be >= median"
    );

    for (name, summary) in [
        ("Capture", capture_summary),
        ("Composite (incl. unpack+pack encode)", composite_summary),
        ("Output", output_summary),
        ("Total active", total_summary),
    ] {
        eprintln!(
            "{name} (n={}): median={} ns ({:.3} ms), p95={} ns ({:.3} ms)",
            summary.count,
            summary.median_ns,
            f64::from(summary.median_ns) / 1_000_000.0,
            summary.p95_ns,
            f64::from(summary.p95_ns) / 1_000_000.0,
        );
    }
    eprintln!("headless framework baseline: no AM-25 gate assertion headless (software rendering; the gate runs on hardware only)");
}

/// AM-25 capture class: an MJPG wire format takes the 30 Hz MJPG gate; every
/// other wire format (raw YUYV/NV12/RGBA and any platform raw variant) or an
/// unreported one takes the stricter raw-YUV gate.
fn gate_for_wire(wire: Option<RawCaptureFormat>) -> (u64, &'static str) {
    if matches!(wire, Some(RawCaptureFormat::Mjpg)) {
        (SYSTEM_GATE_MJPG_30HZ_P95_NS, "MJPG 30 Hz")
    } else {
        (SYSTEM_GATE_RAW_YUV_P95_NS, "raw-YUV")
    }
}

fn report_stage(name: &str, summary: StageSummary) {
    eprintln!(
        "{name} (n={}): median={} ns ({:.3} ms), p95={} ns ({:.3} ms)",
        summary.count,
        summary.median_ns,
        f64::from(summary.median_ns) / 1_000_000.0,
        summary.p95_ns,
        f64::from(summary.p95_ns) / 1_000_000.0,
    );
}

/// Fills one real-capture frame and returns the cost of the successful fill
/// only: the idle wait for the camera's next frame (up to one frame period)
/// is excluded, so `Capture` reports staging-copy cost, not camera cadence.
fn fill_timed(
    engine: &mut RenderEngine,
    writer: &mut CaptureIngestWriter,
    capture: &mut dyn Capture,
) -> u32 {
    for _ in 0..20_000u32 {
        let start = Instant::now();
        if writer
            .fill_from_capture(capture)
            .expect("fill_from_capture should succeed")
            .is_some()
        {
            return elapsed_ns(start);
        }
        let device = engine.ctx().device().clone();
        engine
            .ingest_mut()
            .ring_mut()
            .render_prepare_slots(&device)
            .expect("render_prepare_slots should succeed");
        std::thread::sleep(Duration::from_micros(500));
    }
    panic!("no capture frame within ~10 s (camera stalled or ring stall)");
}

/// Non-blocking Output-Thread semantics: pump the ring once and deliver at
/// most one published frame (latest-frame-wins, never blocks; AM-26, AM-29).
fn deliver_one(engine: &mut RenderEngine, reader: &OutputReadbackReader, sink: &mut MockOutput) {
    let device = engine.ctx().device().clone();
    if let Some(ring) = engine.output_ring_mut() {
        ring.poll_and_publish(&device);
    }
    if let Some(result) = reader.try_consume(|frame| sink.submit(*frame)) {
        result.expect("mock output submit should succeed");
    }
}

// Setup (per OS):
//   macOS: connect or enable a camera and grant the terminal camera access in
//          System Settings › Privacy & Security › Camera.
//   Linux: plug a UVC camera; the user must be in the `video` group.
// Run:
//   cargo test -p greencam-io --all-features --test system_gate_framework_p95 host_capture_system_gate_p95 -- --ignored --nocapture
//
// Gate (AM-25): total active p95 (Capture + Composite + Output per frame)
// against SYSTEM_GATE_RAW_YUV_P95_NS (11.5 ms) or, for an MJPG wire format,
// SYSTEM_GATE_MJPG_30HZ_P95_NS (22.0 ms).
#[test]
#[ignore = "requires a real camera (macOS: terminal camera access in System Settings › Privacy & Security › Camera; Linux: a plugged UVC camera)"]
fn host_capture_system_gate_p95() {
    // 1 — capture through the OS-blind host facade.
    let device = enumerate_capture_devices()
        .into_iter()
        .find(|device| !device.is_mock)
        .expect("no real capture device enumerated (connect a camera)");
    let opened = open_capture(CaptureReq {
        device_id: Some(device.device_id.clone()),
        width: 1920,
        height: 1080,
        fps: 30,
        preferred_formats: vec![FrameFormat::Nv12, FrameFormat::Yuyv],
        prefer_mjpg: false,
    })
    .expect("open_capture should open the first real device");
    let (gate_ns, gate_label) = gate_for_wire(opened.wire_format);
    let gate_ms = gate_ns as f64 / 1_000_000.0;
    let layout = opened.layout;
    let mut capture = opened.capture;
    eprintln!(
        "capture: id={} label={} wire={:?} layout={}x{}@{:?}",
        device.device_id,
        device.label,
        opened.wire_format,
        layout.width,
        layout.height,
        layout.format
    );

    // 2 — engine, five-layer stack, pack ring → MockOutput at 1080p YUYV.
    let ctx = GpuContext::new_headless().expect("headless wgpu context should initialize");
    let ingest = IngestPipeline::new(&ctx, layout.width, layout.height, layout.byte_len())
        .expect("IngestPipeline::new should succeed");
    let textures = TextureManager::new(ctx.device(), ctx.queue(), GpuLimits::default());
    let mut engine =
        RenderEngine::new(ctx, ingest, textures).expect("RenderEngine::new should succeed");
    engine.upload_matte_mask(&half_mask(255));
    let overlay_slot = register_png_overlay(&mut engine);

    let out_layout = FrameLayout {
        width: 1920,
        height: 1080,
        stride_bytes: 1920 * 2,
        format: FrameFormat::Yuyv,
    };
    let mut sink = MockOutput::new(SinkKind::VirtualCamera);
    sink.start(out_layout)
        .expect("MockOutput::start should succeed");
    let color = YuvColorSpace::for_raw_yuv(out_layout.height);
    let reader = engine
        .attach_output(&RingConfig::new(out_layout, color))
        .expect("attach_output should succeed");

    let config = five_layer_config(OutputPreset::P1080);
    let inputs = five_layer_inputs(overlay_slot);
    let mut writer = engine.ingest_mut().writer();

    for _ in 0..WARMUP {
        fill_timed(&mut engine, &mut writer, &mut *capture);
        let frame = engine
            .render_frame(&config, &inputs)
            .expect("warmup frame should render");
        assert_eq!(frame.render_passes_executed, PASSES, "warmup passes");
        assert_eq!(frame.ping_pong_swaps, SWAPS, "warmup swaps");
        deliver_one(&mut engine, &reader, &mut sink);
    }

    // 3 — measured loop (no allocation: histograms are fixed arrays).
    let mut capture_hist = StageHistogram::new();
    let mut composite_hist = StageHistogram::new();
    let mut output_hist = StageHistogram::new();
    let mut total_hist = StageHistogram::new();
    for _ in 0..FRAMES {
        let cap_ns = fill_timed(&mut engine, &mut writer, &mut *capture);

        let comp_start = Instant::now();
        let frame = engine
            .render_frame(&config, &inputs)
            .expect("real-capture frame should render");
        let comp_ns = elapsed_ns(comp_start);
        assert_eq!(frame.render_passes_executed, PASSES, "real-capture passes");
        assert_eq!(frame.ping_pong_swaps, SWAPS, "real-capture swaps");
        assert!(
            !frame.passthrough,
            "real-capture five-layer frame is not passthrough"
        );

        let out_start = Instant::now();
        deliver_one(&mut engine, &reader, &mut sink);
        let out_ns = elapsed_ns(out_start);

        capture_hist.record_ns(cap_ns);
        composite_hist.record_ns(comp_ns);
        output_hist.record_ns(out_ns);
        total_hist.record_ns(cap_ns.saturating_add(comp_ns).saturating_add(out_ns));
    }

    // 4 — report and gate.
    let total = total_hist.summary().expect("total summary");
    report_stage("StageId::Capture", capture_hist.summary().expect("capture"));
    report_stage(
        "StageId::Composite (incl. unpack+pack encode)",
        composite_hist.summary().expect("composite"),
    );
    report_stage("StageId::Output", output_hist.summary().expect("output"));
    report_stage("Total active", total);
    eprintln!(
        "sink: frames_received={} | AM-25 {gate_label} gate <= {gate_ms:.1} ms: {}",
        sink.received_count(),
        if u64::from(total.p95_ns) <= gate_ns {
            "PASS"
        } else {
            "OVER"
        },
    );
    assert_eq!(total.count, FRAMES as u64);
    assert!(
        sink.received_count() > 0,
        "no frame reached the mock output"
    );
    assert!(
        u64::from(total.p95_ns) <= gate_ns,
        "AM-25 system gate: total active p95 {} ns exceeds the {gate_ms:.1} ms {gate_label} gate (wire={:?})",
        total.p95_ns,
        opened.wire_format
    );
}

#[cfg(all(target_os = "linux", feature = "backend-linux"))]
mod linux_system_gate {
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    use greencam_core::{
        budget::{SYSTEM_GATE_MJPG_30HZ_P95_NS, SYSTEM_GATE_RAW_YUV_P95_NS},
        layer::OutputPreset,
        Capture, CaptureReq, FrameFormat, FrameLayout, FrameSeq, Output, StageHistogram,
        StageSummary, YuvColorSpace,
    };
    use greencam_gpu::{
        create_camera_base_texture,
        ingest::{GpuContext, IngestPipeline},
        limits::GpuLimits,
        output::{OutputReadbackReader, OutputReadbackRing, RingConfig},
        recovery::RenderEngine,
        texture::TextureManager,
    };
    use greencam_io::linux::enumerate_devices;
    use greencam_io::{
        RawCaptureFormat, V4l2Capture, V4l2LoopbackOutput, V4L2LOOPBACK_REMEDIATION,
    };

    use super::{
        elapsed_ns, feed_with, five_layer_config, five_layer_inputs, half_mask,
        register_png_overlay, PASSES, SWAPS, WARMUP,
    };

    const TARGET_FRAMES: usize = 300;
    const PROBE_FRAMES: usize = 30;
    const CAPTURE_W: u32 = 1920;
    const CAPTURE_H: u32 = 1080;
    const CAPTURE_FPS: u32 = 60;
    const FRAME_PERIOD_NS: u64 = 1_000_000_000 / (CAPTURE_FPS as u64);

    fn report_stage(name: &str, summary: StageSummary) {
        eprintln!(
            "{name} (n={}): median={} ns ({:.3} ms), p95={} ns ({:.3} ms)",
            summary.count,
            summary.median_ns,
            f64::from(summary.median_ns) / 1_000_000.0,
            summary.p95_ns,
            f64::from(summary.p95_ns) / 1_000_000.0,
        );
    }

    /// Non-blocking Output-Thread semantics: pump the ring once and deliver at
    /// most one published frame. `None` (nothing published this tick) skips
    /// cleanly — latest-frame-wins, never blocks (AM-26, AM-29).
    fn deliver_one(
        engine: &mut RenderEngine,
        reader: &OutputReadbackReader,
        sink: &mut V4l2LoopbackOutput,
    ) {
        let device = engine.ctx().device().clone();
        if let Some(ring) = engine.output_ring_mut() {
            ring.poll_and_publish(&device);
        }
        if let Some(result) = reader.try_consume(|frame| sink.submit(*frame)) {
            result.expect("v4l2loopback submit should succeed");
        }
    }

    // Setup: load the v4l2loopback module and attach a 1080p60 USB/UVC webcam
    // (or create a virtual capture device first), with the user in the `video`
    // group:
    //   sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1
    // then run:
    //   cargo test -p greencam-io --all-features --test system_gate_framework_p95 -- --ignored --nocapture
    //
    // The gate asserts the total active frame p95 (Capture + Composite +
    // Output per frame) against the capture-class gate (AM-25):
    //   raw YUYV/NV12/Rgba8 -> SYSTEM_GATE_RAW_YUV_P95_NS (11.5 ms)
    //   MJPG               -> SYSTEM_GATE_MJPG_30HZ_P95_NS (22.0 ms, 30 Hz path)
    #[ignore]
    #[test]
    fn v4l2_hardware_system_gate_p95() {
        // 1 — capture: open, diagnostics, gate selection by capture class.
        let devices = enumerate_devices();
        assert!(
            !devices.is_empty(),
            "no V4L2 video capture device found under /dev/video*"
        );
        let bus_info = devices[0].bus_info.clone();

        let mut cap = V4l2Capture::new().with_device_hint(Some(bus_info.clone()));
        let layout = cap
            .open(CaptureReq {
                device_id: Some(bus_info),
                width: CAPTURE_W,
                height: CAPTURE_H,
                fps: CAPTURE_FPS,
                preferred_formats: vec![FrameFormat::Nv12, FrameFormat::Yuyv],
                prefer_mjpg: false,
            })
            .expect("V4l2Capture::open should negotiate a 1080p stream");

        let diag = cap
            .diagnostics()
            .expect("CaptureDiagnostics should be populated after open")
            .clone();
        eprintln!(
            "CaptureDiagnostics: bus_info={} card={} raw_format={:?} layout={}x{}@{:?} negotiated_fps={} decode_mode={}",
            diag.device_id,
            diag.card_name,
            diag.raw_format,
            diag.negotiated_layout.width,
            diag.negotiated_layout.height,
            diag.negotiated_layout.format,
            diag.negotiated_fps,
            diag.decode_mode
        );

        let (gate_ns, gate_label) = match diag.raw_format {
            RawCaptureFormat::Mjpg => (SYSTEM_GATE_MJPG_30HZ_P95_NS, "MJPG 30 Hz"),
            RawCaptureFormat::Yuyv
            | RawCaptureFormat::Nv12
            | RawCaptureFormat::Rgba8
            | RawCaptureFormat::Rgb32
            | RawCaptureFormat::Fmt420v
            | RawCaptureFormat::Fmt420y => (SYSTEM_GATE_RAW_YUV_P95_NS, "raw-YUV"),
        };
        let gate_ms = gate_ns as f64 / 1_000_000.0;

        // 2 — sink: start /dev/video10 before the ring so the ring packs the
        // driver-negotiated layout (AM-33 bytesperline).
        let mut sink = V4l2LoopbackOutput::new(Some(PathBuf::from("/dev/video10")));
        let requested = FrameLayout {
            width: CAPTURE_W,
            height: CAPTURE_H,
            stride_bytes: CAPTURE_W * 2,
            format: FrameFormat::Yuyv,
        };
        if let Err(err) = sink.start(requested) {
            panic!("v4l2loopback sink start failed: {err:?}\nsetup: {V4L2LOOPBACK_REMEDIATION}");
        }
        let out_layout = sink
            .negotiated_layout()
            .expect("negotiated layout after start");
        eprintln!(
            "sink: /dev/video10 bytesperline={} layout={}x{}@{:?} state={:?}",
            out_layout.stride_bytes,
            out_layout.width,
            out_layout.height,
            out_layout.format,
            sink.state()
        );

        // 3 — GPU context + isolated Unpack probe (before the engine consumes
        // `ctx`): a standalone ingest pipeline; `ingest_latest` is the unpack
        // dispatch (staging buffer -> camera_base). Diagnostic, not the gated
        // loop.
        let ctx = GpuContext::new_headless().expect("headless wgpu context should initialize");
        let mut probe =
            IngestPipeline::new(&ctx, layout.width, layout.height, cap.max_staging_bytes())
                .expect("probe IngestPipeline::new should succeed");
        let mut probe_writer = probe.writer();
        let mut unpack_hist = StageHistogram::new();
        for _ in 0..PROBE_FRAMES {
            let mut filled = false;
            for _ in 0..5_000u32 {
                if probe_writer
                    .fill_from_capture(&mut cap)
                    .expect("probe fill_from_capture should succeed")
                    .is_some()
                {
                    filled = true;
                    break;
                }
                probe
                    .ring_mut()
                    .render_prepare_slots(ctx.device())
                    .expect("probe render_prepare_slots should succeed");
                std::thread::sleep(Duration::from_millis(2));
            }
            assert!(filled, "probe fill stalled (no writable ingest slot)");
            let start = Instant::now();
            let meta = probe
                .ingest_latest(&ctx)
                .expect("probe ingest_latest should succeed");
            assert!(meta.is_some(), "probe frame should ingest");
            unpack_hist.record_ns(elapsed_ns(start));
        }

        // 4 — engine + output ring on the negotiated layout.
        let ingest =
            IngestPipeline::new(&ctx, layout.width, layout.height, cap.max_staging_bytes())
                .expect("IngestPipeline::new should succeed");
        let textures = TextureManager::new(ctx.device(), ctx.queue(), GpuLimits::default());
        let mut engine =
            RenderEngine::new(ctx, ingest, textures).expect("RenderEngine::new should succeed");
        engine.upload_matte_mask(&half_mask(255));
        let overlay_slot = register_png_overlay(&mut engine);

        let color = YuvColorSpace::for_raw_yuv(out_layout.height);
        let reader = engine
            .attach_output(&RingConfig::new(out_layout, color))
            .expect("attach_output should succeed");

        let config = five_layer_config(OutputPreset::P1080);
        let inputs = five_layer_inputs(overlay_slot);
        let mut writer = engine.ingest_mut().writer();

        // Warmup (delivered): first-config sync, pipeline compilation, readbacks.
        for _ in 0..WARMUP {
            feed_with(&mut engine, &mut writer, &mut cap, 5000);
            let frame = engine
                .render_frame(&config, &inputs)
                .expect("warmup frame should render");
            assert_eq!(frame.render_passes_executed, PASSES, "warmup passes");
            assert_eq!(frame.ping_pong_swaps, SWAPS, "warmup swaps");
            deliver_one(&mut engine, &reader, &mut sink);
        }

        // 5 — measured loop: Capture (staging fill), Composite (`render_frame`
        // — one monolithic encoder, so it carries the unpack and pack encode),
        // Output (non-blocking ring pump + sink submit). The gated total is the
        // per-frame sum of the three.
        let mut capture_hist = StageHistogram::new();
        let mut composite_hist = StageHistogram::new();
        let mut output_hist = StageHistogram::new();
        let mut total_hist = StageHistogram::new();
        for _ in 0..TARGET_FRAMES {
            let cap_start = Instant::now();
            feed_with(&mut engine, &mut writer, &mut cap, 5000);
            let cap_ns = elapsed_ns(cap_start);

            let comp_start = Instant::now();
            let frame = engine
                .render_frame(&config, &inputs)
                .expect("real-capture frame should render");
            let comp_ns = elapsed_ns(comp_start);
            assert_eq!(frame.render_passes_executed, PASSES, "real-capture passes");
            assert_eq!(frame.ping_pong_swaps, SWAPS, "real-capture swaps");
            assert!(
                !frame.passthrough,
                "real-capture five-layer frame is not passthrough"
            );

            let out_start = Instant::now();
            deliver_one(&mut engine, &reader, &mut sink);
            let out_ns = elapsed_ns(out_start);

            capture_hist.record_ns(cap_ns);
            composite_hist.record_ns(comp_ns);
            output_hist.record_ns(out_ns);
            total_hist.record_ns(cap_ns.saturating_add(comp_ns).saturating_add(out_ns));
        }

        // Drain in-flight readbacks (bounded; latest-frame-wins drops stale).
        let drain_device = engine.ctx().device().clone();
        let mut idle = 0u32;
        for _ in 0..5_000u32 {
            if let Some(ring) = engine.output_ring_mut() {
                ring.poll_and_publish(&drain_device);
            }
            match reader.try_consume(|frame| sink.submit(*frame)) {
                Some(Ok(())) => idle = 0,
                Some(Err(err)) => panic!("v4l2loopback submit failed: {err:?}"),
                None => {
                    idle += 1;
                    if idle >= 256 {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        }

        // 6 — isolated Pack probe (diagnostic, after the gate loop): a
        // standalone ring over a static camera_base source; timed per frame as
        // the full Pack stage — encode + copy + submit + map-complete.
        let device = engine.ctx().device().clone();
        let queue = engine.ctx().queue().clone();
        let source = create_camera_base_texture(&device, out_layout.width, out_layout.height);
        let (mut pack_ring, pack_reader) =
            OutputReadbackRing::configure(&device, &RingConfig::new(out_layout, color))
                .expect("pack probe ring configure should succeed");
        let mut pack_hist = StageHistogram::new();
        for frame_idx in 0..PROBE_FRAMES {
            let start = Instant::now();
            // `CommandEncoderDescriptor` without importing wgpu: greencam-io
            // stays wgpu-free (00 §3); the default label descriptor resolves
            // through type inference (`Label<'a> = Option<&'a str>` + the
            // `Default` impl for `CommandEncoderDescriptor<Option<T>>`).
            let mut encoder = device.create_command_encoder(&Default::default());
            let claimed = pack_ring.encode_pack_and_copy(
                &device,
                &queue,
                &mut encoder,
                &source,
                FrameSeq(frame_idx as u64 + 1),
                frame_idx as u64 * FRAME_PERIOD_NS,
            );
            queue.submit([encoder.finish()]);
            if let Some(slot) = claimed {
                pack_ring.mark_copy_submitted(slot);
            }
            let mut published = false;
            for attempt in 0..2_000u32 {
                pack_ring.poll_and_publish(&device);
                if pack_reader.try_consume(|_| ()).is_some() {
                    published = true;
                    break;
                }
                if attempt % 32 == 0 {
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
            assert!(
                published,
                "pack probe frame {} never published",
                frame_idx + 1
            );
            pack_hist.record_ns(elapsed_ns(start));
        }

        // 7 — report per-stage medians & p95, then assert the AM-25 gate.
        let capture_summary = capture_hist.summary().expect("capture summary");
        let composite_summary = composite_hist.summary().expect("composite summary");
        let output_summary = output_hist.summary().expect("output summary");
        let unpack_summary = unpack_hist.summary().expect("unpack probe summary");
        let pack_summary = pack_hist.summary().expect("pack probe summary");
        let total_summary = total_hist.summary().expect("total summary");
        assert_eq!(capture_summary.count, TARGET_FRAMES as u64);
        assert_eq!(composite_summary.count, TARGET_FRAMES as u64);
        assert_eq!(output_summary.count, TARGET_FRAMES as u64);
        assert_eq!(total_summary.count, TARGET_FRAMES as u64);
        assert_eq!(unpack_summary.count, PROBE_FRAMES as u64);
        assert_eq!(pack_summary.count, PROBE_FRAMES as u64);
        assert!(
            total_summary.p95_ns >= total_summary.median_ns,
            "p95 must be >= median"
        );

        report_stage("StageId::Capture", capture_summary);
        report_stage("StageId::Unpack (isolated probe)", unpack_summary);
        report_stage(
            "StageId::Composite (incl. unpack+pack encode)",
            composite_summary,
        );
        report_stage("StageId::Pack (isolated probe)", pack_summary);
        report_stage("StageId::Output", output_summary);
        eprintln!(
            "sink: frames_submitted={} dropped_frames={} state={:?} | ring skipped_readbacks={}",
            sink.frames_submitted(),
            sink.dropped_frames(),
            sink.state(),
            engine
                .output_ring_mut()
                .map_or(0, |ring| ring.skipped_readbacks()),
        );
        eprintln!(
            "Total active frame time (n={}): median={} ns ({:.3} ms), p95={} ns ({:.3} ms) [AM-25 {} gate <= {:.1} ms: {}]",
            total_summary.count,
            total_summary.median_ns,
            f64::from(total_summary.median_ns) / 1_000_000.0,
            total_summary.p95_ns,
            f64::from(total_summary.p95_ns) / 1_000_000.0,
            gate_label,
            gate_ms,
            if u64::from(total_summary.p95_ns) <= gate_ns { "PASS" } else { "OVER" },
        );
        assert!(
            u64::from(total_summary.p95_ns) <= gate_ns,
            "AM-25 system gate: total active frame p95 {} ns exceeds the {:.1} ms {} gate (raw_format={:?})",
            total_summary.p95_ns,
            gate_ms,
            gate_label,
            diag.raw_format
        );

        cap.close();
    }
}
