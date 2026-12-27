//! M6 `#[ignore]` system gate tests (`06-roadmap.md` §3, `spec.md` §8; M8
//! spec §11): full active pipeline p95 with live AI matting +
//! `green-backdrop` against frozen §5 gates:
//! - raw YUV capture: total active p95 <= 11.5 ms (`SYSTEM_GATE_RAW_YUV_P95_NS`)
//! - MJPG 30 Hz capture: total active p95 <= 22.0 ms (`SYSTEM_GATE_MJPG_30HZ_P95_NS`)
//!
//! * `system_gate_total_active_p95` — the M6 gate: default device, busy
//!   capture fill + render total over real camera frames; asserts the AI
//!   worker produced inference samples.
//! * `host_capture_total_active_p95` — the OS-blind M8 row: first real device
//!   from `enumerate_capture_devices()` through `open_capture`, pack / readback
//!   ring → `MockOutput`, with `Capture`, `Composite`, `Output`, and
//!   `Inference` (AI worker, its own row) median and p95. Its `Capture` row
//!   times busy fill time only — the successful staging fill, excluding the
//!   idle wait for the next camera frame (design doc §5 busy-time
//!   definition) — unlike the v4l2 gate in `system_gate_framework_p95.rs`,
//!   which times the whole fill wait.
//!
//! Setup before running:
//!   model downloaded via Model Manager or ORT_DYLIB_PATH + GREENCAM_MODEL_PATH set;
//!   macOS: connect or enable a camera and grant the terminal camera access in
//!          System Settings › Privacy & Security › Camera;
//!   Linux: plug a UVC camera; user in video group
//!          (`system_gate_total_active_p95` also: sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1)
//!
//! Run:
//!   cargo test -p greencam-io --all-features --test system_gate_total_active_p95 -- --ignored --nocapture

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use greencam_ai::channel::{ai_channel_bus, capability_bit};
use greencam_ai::engine::{InferenceEngine, ModelReloadKey};
use greencam_core::budget::{SYSTEM_GATE_MJPG_30HZ_P95_NS, SYSTEM_GATE_RAW_YUV_P95_NS};
use greencam_core::{
    triple_mailbox_with, CapabilityId, Capture, CaptureReq, FrameFormat, FrameLayout, MockOutput,
    ModelInputFrame, ModelInputPreset, Output, OutputPreset, PipelineConfig, SinkKind,
    StageHistogram, StageSummary, StageTimingRing, YuvColorSpace,
};
use greencam_gpu::{
    compositor::FilterPluginShaderDesc,
    ingest::{CaptureIngestWriter, GpuContext, IngestPipeline},
    limits::GpuLimits,
    output::{OutputReadbackReader, RingConfig},
    recovery::RenderEngine,
    texture::TextureManager,
};
use greencam_io::{enumerate_capture_devices, open_capture, RawCaptureFormat};
use greencam_plugin::PluginRegistry;

const PLUGINS_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../plugins");

/// Measured frames per gate run.
const FRAMES: usize = 300;
/// Upper bound on warmup frames spent waiting for the first inference.
const MAX_WARMUP: usize = 900;

/// AM-25 capture class: MJPG wire → 30 Hz MJPG gate; any other or unreported
/// wire format (raw YUYV/NV12/RGBA and platform raw variants) → raw-YUV gate.
fn gate_for_wire(wire: Option<RawCaptureFormat>) -> u64 {
    if matches!(wire, Some(RawCaptureFormat::Mjpg)) {
        SYSTEM_GATE_MJPG_30HZ_P95_NS
    } else {
        SYSTEM_GATE_RAW_YUV_P95_NS
    }
}

fn elapsed_ns(start: Instant) -> u32 {
    u32::try_from(start.elapsed().as_nanos()).unwrap_or(u32::MAX)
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

/// The live-matting render plane both gates share: engine with
/// `green-backdrop` registered, AI channels attached, model loaded, and the
/// AI worker's inference timing ring.
struct LiveMatting {
    engine: RenderEngine,
    ai_engine: Arc<InferenceEngine>,
    cfg: PipelineConfig,
    inference_ring: Arc<StageTimingRing>,
}

/// Reads the model env vars. Called before `open_capture` so a missing
/// model fails before the camera opens.
fn model_env() -> (String, String) {
    let model_path = std::env::var("GREENCAM_MODEL_PATH")
        .expect("set GREENCAM_MODEL_PATH to a downloaded/imported .onnx matting model");
    let model_id = std::env::var("GREENCAM_MODEL_ID")
        .unwrap_or_else(|_| "matting.pp_humansegv2_lite.v1".to_owned());
    (model_path, model_id)
}

fn setup_live_matting(
    layout: FrameLayout,
    (model_path, model_id): (String, String),
) -> LiveMatting {
    let ctx = GpuContext::new_headless().expect("headless gpu");
    let ingest =
        IngestPipeline::new(&ctx, layout.width, layout.height, layout.byte_len()).expect("ingest");
    let textures = TextureManager::new(ctx.device(), ctx.queue(), GpuLimits::default());
    let mut engine = RenderEngine::new(ctx, ingest, textures).expect("render engine");

    let registry = PluginRegistry::discover_from_dirs(&[Path::new(PLUGINS_DIR)]);
    let green_plugin = registry.get("green-backdrop").expect("green-backdrop");
    engine
        .register_filter_plugin_shader(FilterPluginShaderDesc {
            plugin_id: &green_plugin.manifest.id,
            wgsl: green_plugin.shaders[0].source(),
            vertex_entry: &green_plugin.manifest.shaders[0].vertex_entry,
            fragment_entry: &green_plugin.manifest.shaders[0].entry,
            has_asset_binding: false,
        })
        .expect("register green-backdrop");

    let (input_tx, input_rx) = triple_mailbox_with(|_| ModelInputFrame {
        rgb8: Vec::with_capacity(ModelInputPreset::M512.rgb8_byte_len()),
        ..ModelInputFrame::default()
    });
    let (producers, bus) = ai_channel_bus(ModelInputPreset::M512.rgb8_byte_len() * 4);
    let inference_ring = Arc::clone(&bus.stages.inference);
    let models_dir = Path::new(&model_path)
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();
    let ai_engine = Arc::new(InferenceEngine::spawn(input_rx, producers, models_dir));
    // Wake the worker per model-input frame, as the app does
    // (`greencam-ui` `pipeline.rs`); a no-op hook leaves it asleep after the
    // first command-triggered inference.
    let wake_ai = Arc::downgrade(&ai_engine);
    engine.attach_ai_channels(
        input_tx,
        bus.matting,
        ModelInputPreset::M256,
        Box::new(move || {
            if let Some(eng) = wake_ai.upgrade() {
                eng.notify_input_ready();
            }
        }),
        Box::new(|| {}),
    );
    ai_engine.set_model(ModelReloadKey {
        model_id,
        user_path: Some(model_path.into()),
        input_preset: ModelInputPreset::M256,
        cpu_only: false,
    });
    ai_engine.update_active_capabilities(capability_bit(CapabilityId::Matting));

    let mut green = registry
        .instantiate_layer("green-backdrop", 1)
        .expect("green-backdrop layer");
    green.enabled = true;
    let cfg = PipelineConfig {
        layers: vec![green],
        output_preset: OutputPreset::P1080,
        ..PipelineConfig::default()
    };
    LiveMatting {
        engine,
        ai_engine,
        cfg,
        inference_ring,
    }
}

#[test]
#[ignore = "requires camera, video group, sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1, and downloaded .onnx model"]
fn system_gate_total_active_p95() {
    let model = model_env();
    let opened = open_capture(CaptureReq {
        device_id: None,
        width: 1920,
        height: 1080,
        fps: 30,
        preferred_formats: vec![FrameFormat::Nv12, FrameFormat::Yuyv],
        prefer_mjpg: true,
    })
    .expect("open camera");
    let is_mjpg = matches!(opened.wire_format, Some(RawCaptureFormat::Mjpg));
    let gate_ns = gate_for_wire(opened.wire_format);

    let mut capture = opened.capture;
    let LiveMatting {
        mut engine,
        ai_engine,
        cfg,
        inference_ring,
    } = setup_live_matting(opened.layout, model);

    let mut writer = engine.ingest_mut().writer();
    let mut total_hist = StageHistogram::new();
    let mut inference_hist = StageHistogram::new();

    // Each iteration waits for a real camera frame; only the busy fill +
    // render time counts (design doc §5 busy-time definition).
    for _ in 0..FRAMES {
        let cap_ns = fill_timed(&mut engine, &mut writer, &mut *capture);
        let t0 = Instant::now();
        engine
            .render_frame(&cfg, &[])
            .expect("real-capture frame should render");
        total_hist.record_ns(cap_ns.saturating_add(elapsed_ns(t0)));
        inference_ring.drain_into(&mut inference_hist);
    }
    inference_ring.drain_into(&mut inference_hist);

    let summary = total_hist.summary().expect("300 samples");
    let inference = inference_hist
        .summary()
        .expect("no inference samples during the measured loop");
    report_stage("StageId::Inference (AI worker)", inference);
    println!(
        "system_gate_total_active_p95 (mjpg={is_mjpg}, gate={:.2} ms): median={:.2} ms, p95={:.2} ms",
        gate_ns as f64 / 1_000_000.0,
        summary.median_ns as f64 / 1_000_000.0,
        summary.p95_ns as f64 / 1_000_000.0
    );
    assert!(
        u64::from(summary.p95_ns) <= gate_ns,
        "total active p95 ({} ns) exceeded gate ({gate_ns} ns)",
        summary.p95_ns
    );

    engine.detach_ai_channels();
    Arc::into_inner(ai_engine)
        .expect("wake hook released on detach")
        .shutdown();
}

/// Fills one real-capture frame and returns the cost of the successful fill
/// only (the idle wait for the camera's next frame is excluded).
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
/// most one published frame (latest-frame-wins; AM-26, AM-29).
fn deliver_one(engine: &mut RenderEngine, reader: &OutputReadbackReader, sink: &mut MockOutput) {
    let device = engine.ctx().device().clone();
    if let Some(ring) = engine.output_ring_mut() {
        ring.poll_and_publish(&device);
    }
    if let Some(result) = reader.try_consume(|frame| sink.submit(*frame)) {
        result.expect("mock output submit should succeed");
    }
}

// Setup (per OS): set GREENCAM_MODEL_PATH (and ORT_DYLIB_PATH if the runtime
// is not on the default path), then
//   macOS: connect or enable a camera and grant the terminal camera access in
//          System Settings › Privacy & Security › Camera.
//   Linux: plug a UVC camera; the user must be in the `video` group.
// Run:
//   cargo test -p greencam-io --all-features --test system_gate_total_active_p95 host_capture_total_active_p95 -- --ignored --nocapture
#[test]
#[ignore = "requires a real camera (macOS: terminal camera access in System Settings › Privacy & Security › Camera; Linux: a plugged UVC camera) and GREENCAM_MODEL_PATH"]
fn host_capture_total_active_p95() {
    let model = model_env();
    // 1 — first real device through the OS-blind host facade.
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
    let wire = opened.wire_format;
    let gate_ns = gate_for_wire(wire);
    let gate_ms = gate_ns as f64 / 1_000_000.0;
    let layout = opened.layout;
    let mut capture = opened.capture;
    eprintln!(
        "capture: id={} label={} wire={wire:?} layout={}x{}@{:?}",
        device.device_id, device.label, layout.width, layout.height, layout.format
    );

    // 2 — live-matting plane + pack ring → MockOutput at 1080p YUYV.
    let LiveMatting {
        mut engine,
        ai_engine,
        cfg,
        inference_ring,
    } = setup_live_matting(layout, model);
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
    let mut writer = engine.ingest_mut().writer();

    // 3 — warm up until the model has produced at least one matte (load +
    // EP warmup are not steady state), then discard warmup samples.
    let mut warm_hist = StageHistogram::new();
    for _ in 0..MAX_WARMUP {
        fill_timed(&mut engine, &mut writer, &mut *capture);
        engine.render_frame(&cfg, &[]).expect("warmup frame");
        deliver_one(&mut engine, &reader, &mut sink);
        inference_ring.drain_into(&mut warm_hist);
        if warm_hist.summary().is_some() {
            break;
        }
    }
    assert!(
        warm_hist.summary().is_some(),
        "no inference completed within {MAX_WARMUP} warmup frames (model path / runtime?)"
    );
    inference_ring.drain_into(&mut warm_hist);

    // 4 — measured loop (histograms are fixed arrays: no allocation).
    let mut capture_hist = StageHistogram::new();
    let mut composite_hist = StageHistogram::new();
    let mut output_hist = StageHistogram::new();
    let mut inference_hist = StageHistogram::new();
    let mut total_hist = StageHistogram::new();
    for _ in 0..FRAMES {
        let cap_ns = fill_timed(&mut engine, &mut writer, &mut *capture);

        let comp_start = Instant::now();
        engine
            .render_frame(&cfg, &[])
            .expect("real-capture frame should render");
        let comp_ns = elapsed_ns(comp_start);

        let out_start = Instant::now();
        deliver_one(&mut engine, &reader, &mut sink);
        let out_ns = elapsed_ns(out_start);

        inference_ring.drain_into(&mut inference_hist);
        capture_hist.record_ns(cap_ns);
        composite_hist.record_ns(comp_ns);
        output_hist.record_ns(out_ns);
        total_hist.record_ns(cap_ns.saturating_add(comp_ns).saturating_add(out_ns));
    }
    inference_ring.drain_into(&mut inference_hist);

    // 5 — report and gate. Inference runs on the AI worker, decoupled from
    // the frame (AM-28), so it is reported on its own row, not in the total.
    let total = total_hist.summary().expect("total summary");
    report_stage("StageId::Capture", capture_hist.summary().expect("capture"));
    report_stage(
        "StageId::Composite (incl. unpack+pack encode)",
        composite_hist.summary().expect("composite"),
    );
    report_stage("StageId::Output", output_hist.summary().expect("output"));
    report_stage(
        "StageId::Inference (AI worker)",
        inference_hist
            .summary()
            .expect("no inference samples during the measured loop"),
    );
    report_stage("Total active", total);
    eprintln!(
        "sink: frames_received={} | AM-25 gate <= {gate_ms:.1} ms: {}",
        sink.received_count(),
        if u64::from(total.p95_ns) <= gate_ns {
            "PASS"
        } else {
            "OVER"
        },
    );

    engine.detach_ai_channels();
    Arc::into_inner(ai_engine)
        .expect("wake hook released on detach")
        .shutdown();

    assert_eq!(total.count, FRAMES as u64);
    assert!(
        sink.received_count() > 0,
        "no frame reached the mock output"
    );
    assert!(
        u64::from(total.p95_ns) <= gate_ns,
        "AM-25 system gate: total active p95 {} ns exceeds the {gate_ms:.1} ms gate (wire={wire:?})",
        total.p95_ns
    );
}
