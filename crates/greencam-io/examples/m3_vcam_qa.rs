//! `m3_vcam_qa` — M3 Task 9 (plan §4 Task 9, spec §5/§7, AM-33/AM-34): the live
//! visual-QA runner a human runs before M4/M5/M6 land so they can open OBS and
//! Chrome and visually inspect the live virtual-camera stream.
//!
//! ## Wiring (design doc §3, §8)
//!
//! ```text
//! capture (real V4L2 | --mock synthetic)
//!   └─► M2 RenderEngine  (five-layer composable stack: cutout + 2 filters + 2 overlays)
//!        └─► M3 OutputReadbackRing  (RingConfig from the driver-negotiated layout, AM-33)
//!             └─► OutputReadbackReader  (Output-Thread drain)
//!                  └─► OutputRouter  (§9.3 ladder: v4l2loopback | pipewire → preview)
//! ```
//!
//! * **Capture** — real `V4l2Capture` under
//!   `#[cfg(all(target_os = "linux", feature = "backend-linux"))]`, with the
//!   always-available cross-platform `--mock` synthetic fallback.
//! * **Output** — `OutputRouter` (§9.3 degrade ladder): the primary `VirtualCamera`
//!   sink is `v4l2loopback` `/dev/video10` (or `--pipewire`), degrading gracefully
//!   to `PreviewSink` while the pipeline keeps running. The first degrading failure
//!   preserves its exact [`SinkState`] — and its **verbatim** remediation string —
//!   which this runner prints unchanged (the constants are never retyped here; they
//!   flow through the sink error mapping).
//! * **AM-33 negotiation order** — `sink.start(requested)` **first**, then
//!   `sink.negotiated_layout()` (driver-negotiated `bytesperline`), and only then is
//!   the `RingConfig` built from it, so `PackUniforms::y_stride` and `Output::submit`
//!   match the driver `bytesperline` identically.
//!
//! ## Delivery
//!
//! The measured loop drains the readback mailbox synchronously each frame
//! (`poll_and_publish` + one `try_consume` submit) — non-blocking Output-Thread
//! semantics, the same precedent as the Task 8 `system_gate_framework_p95` gate.
//! Latest-frame-wins: a stale frame is never blocked on, only dropped.
//!
//! ## Output
//!
//! Prints a 1 Hz `StageHistogram` median & p95 for `Capture`, `Composite`, `Output`,
//! and `Total active`, then the negotiated `bytesperline`, the `v4l2loopback` sysfs
//! `max_buffers`, the `pw-v4l2` diagnostic note (PipeWire sink only), and the
//! §9.3 degrade-ladder rung with its verbatim remediation.
//!
//! ## Usage
//!
//! ```sh
//! # Headless, no camera / no /dev/video* required (cross-platform):
//! cargo run -p greencam-io --all-features --example m3_vcam_qa -- --mock --frames 30
//!
//! # Real capture + v4l2loopback virtual camera (needs a webcam + the module):
//! sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1
//! cargo run -p greencam-io --all-features --example m3_vcam_qa -- --frames 1800
//!
//! # PipeWire secondary sink instead of v4l2loopback:
//! cargo run -p greencam-io --all-features --example m3_vcam_qa -- --pipewire --frames 1800
//! ```

#![deny(unsafe_code)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use greencam_core::{
    layer::{
        BlendMode, LayerInstance, LayerKind, LayerScope, OutputPreset, ParamValue, PassScale,
        PipelineConfig,
    },
    Capture, CaptureReq, FrameFormat, FrameLayout, MockCapture, SinkState, StageHistogram,
    YuvColorSpace,
};
// The `Output` seam is only named when a real virtual-camera sink is compiled
// (the `Box<dyn Output>` primary registration and the `sink.start` call).
#[cfg(all(
    target_os = "linux",
    any(feature = "backend-linux", feature = "sink-pipewire")
))]
use greencam_core::Output;
use greencam_gpu::{
    compositor::{LayerFrameInput, OverlayInstanceInput},
    ingest::{CaptureIngestWriter, GpuContext, IngestPipeline},
    limits::GpuLimits,
    matte::MASK_SIZE,
    output::{OutputReadbackReader, RingConfig},
    recovery::RenderEngine,
    texture::{AssetSource, TextureHandle, TextureManager},
};
use greencam_io::OutputRouter;

#[cfg(all(target_os = "linux", feature = "backend-linux"))]
use greencam_io::{read_max_buffers_sysfs, V4l2Capture, V4l2LoopbackOutput};

#[cfg(all(target_os = "linux", feature = "sink-pipewire"))]
use greencam_io::{PipeWireOutput, PIPEWIRE_V4L2_HINT};

/// P360 headless dimensions for the `--mock` path (capture and output preset match
/// 1:1 — no aspect scaling in the scenario path).
const MOCK_W: u32 = 640;
const MOCK_H: u32 = 360;

/// Real-capture request: 1080p60, the Task 8 gate's negotiated stream class.
/// `REAL_W`/`REAL_H` are only read by the real-capture opener, which exists solely
/// under `backend-linux`; `REAL_FPS` is shared with the mock request.
#[cfg(all(target_os = "linux", feature = "backend-linux"))]
const REAL_W: u32 = 1920;
#[cfg(all(target_os = "linux", feature = "backend-linux"))]
const REAL_H: u32 = 1080;
const REAL_FPS: u32 = 60;

/// Measured-frame default; `--frames N` overrides.
const DEFAULT_FRAMES: usize = 300;

/// Warmup frames (first-config sync + pipeline compilation + first readbacks);
/// delivered like measured frames so the measured loop starts with an empty mailbox.
const WARMUP: usize = 3;

/// 4x4 solid-green RGBA8 PNG, hand-embedded because `greencam-io` has no `image`
/// dependency: IHDR 4x4, depth 8, colour type 6, one zlib IDAT, IEND. Decodes to
/// (0, 255, 0, 255) per texel — the visual marker the two overlay layers draw.
const OVERLAY_PNG: [u8; 72] = [
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x04, 0x08, 0x06, 0x00, 0x00, 0x00, 0xA9, 0xF1, 0x9E,
    0x7E, 0x00, 0x00, 0x00, 0x0F, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x60, 0xF8, 0x8F, 0x06,
    0x49, 0x17, 0x00, 0x00, 0x2C, 0x50, 0x1F, 0xE1, 0xFC, 0xD4, 0x8F, 0x57, 0x00, 0x00, 0x00, 0x00,
    0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
];

/// Parsed command line.
struct Args {
    mock: bool,
    pipewire: bool,
    frames: usize,
    output_path: String,
    capture_hint: Option<String>,
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args {
        mock: false,
        pipewire: false,
        frames: DEFAULT_FRAMES,
        output_path: "/dev/video10".to_string(),
        capture_hint: None,
    };
    let mut iter = std::env::args().skip(1);
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--mock" => args.mock = true,
            "--pipewire" => args.pipewire = true,
            "--frames" => {
                let value = iter.next().ok_or("--frames requires a number")?;
                args.frames = value
                    .parse()
                    .map_err(|_| format!("--frames needs a number, got {value:?}"))?;
            }
            "--output" => {
                args.output_path = iter.next().ok_or("--output requires a device path")?;
            }
            "--capture" => {
                args.capture_hint = Some(iter.next().ok_or("--capture requires a bus_info")?);
            }
            other => {
                return Err(format!(
                    "unknown argument {other:?} (try --mock, --pipewire, --frames N, --output PATH, --capture BUS_INFO)"
                ));
            }
        }
    }
    if args.frames == 0 {
        return Err("--frames must be >= 1".to_string());
    }
    Ok(args)
}

/// A capture source plus everything the GPU plane needs from it, opened once.
/// The capture itself is a `Box<dyn Capture>` so the measured loop is identical for
/// the mock and real backends; the backend-specific diagnostics and staging size are
/// read here, off the hot path, before the seam erases the concrete type.
struct CaptureSetup {
    capture: Box<dyn Capture>,
    layout: FrameLayout,
    staging_bytes: usize,
}

#[cfg(all(target_os = "linux", feature = "backend-linux"))]
fn open_real_capture(hint: Option<String>) -> Result<CaptureSetup, String> {
    let mut cap = V4l2Capture::new().with_device_hint(hint.clone());
    let layout = cap
        .open(CaptureReq {
            device_id: hint,
            width: REAL_W,
            height: REAL_H,
            fps: REAL_FPS,
            preferred_formats: vec![FrameFormat::Nv12, FrameFormat::Yuyv],
            prefer_mjpg: false,
        })
        .map_err(|err| format!("capture open failed: {err}"))?;
    if let Some(diag) = cap.diagnostics() {
        println!(
            "capture: device={} card={} raw_format={:?} {}x{}@{}fps decode_mode={}",
            diag.device_id,
            diag.card_name,
            diag.raw_format,
            diag.negotiated_layout.width,
            diag.negotiated_layout.height,
            diag.negotiated_fps,
            diag.decode_mode,
        );
    }
    let staging_bytes = cap.max_staging_bytes();
    Ok(CaptureSetup {
        capture: Box::new(cap),
        layout,
        staging_bytes,
    })
}

#[cfg(not(all(target_os = "linux", feature = "backend-linux")))]
fn open_real_capture(_hint: Option<String>) -> Result<CaptureSetup, String> {
    Err(
        "real capture requires Linux + the backend-linux feature (use --mock for headless frames)"
            .to_string(),
    )
}

fn open_mock_capture() -> CaptureSetup {
    let mut cap = MockCapture::fixed();
    let layout = cap
        .open(CaptureReq {
            device_id: None,
            width: MOCK_W,
            height: MOCK_H,
            fps: REAL_FPS,
            preferred_formats: vec![FrameFormat::Rgba8Unorm],
            prefer_mjpg: false,
        })
        .expect("MockCapture::open should succeed");
    println!(
        "capture: mock headless synthetic frames {}x{} (no camera opened)",
        layout.width, layout.height,
    );
    let staging_bytes = layout.byte_len();
    CaptureSetup {
        capture: Box::new(cap),
        layout,
        staging_bytes,
    }
}

/// The §9.3 output ladder, opened and started: the primary `VirtualCamera` sink
/// (v4l2loopback or pipewire) plus the always-present preview fallback, with the
/// AM-33 driver-negotiated ring layout and the diagnostics the runner prints.
struct OutputSetup {
    router: OutputRouter,
    ring_layout: FrameLayout,
    max_buffers: Option<u32>,
    pw_note: Option<&'static str>,
}

fn open_output(
    use_pipewire: bool,
    output_path: &str,
    requested: FrameLayout,
) -> Result<OutputSetup, String> {
    if use_pipewire {
        open_pipewire_or_err(requested)
    } else {
        open_v4l2_or_preview(output_path, requested)
    }
}

#[cfg(all(target_os = "linux", feature = "sink-pipewire"))]
fn open_pipewire_or_err(requested: FrameLayout) -> Result<OutputSetup, String> {
    Ok(open_pipewire(requested))
}

#[cfg(not(all(target_os = "linux", feature = "sink-pipewire")))]
fn open_pipewire_or_err(_requested: FrameLayout) -> Result<OutputSetup, String> {
    Err("--pipewire requires Linux + the sink-pipewire feature".to_string())
}

#[cfg(all(target_os = "linux", feature = "backend-linux"))]
fn open_v4l2_or_preview(output_path: &str, requested: FrameLayout) -> Result<OutputSetup, String> {
    Ok(open_v4l2loopback(output_path, requested))
}

#[cfg(not(all(target_os = "linux", feature = "backend-linux")))]
fn open_v4l2_or_preview(_output_path: &str, requested: FrameLayout) -> Result<OutputSetup, String> {
    Ok(preview_only(requested))
}

#[cfg(all(target_os = "linux", feature = "backend-linux"))]
fn open_v4l2loopback(output_path: &str, requested: FrameLayout) -> OutputSetup {
    let mut sink = V4l2LoopbackOutput::new(Some(std::path::PathBuf::from(output_path)));
    // AM-33: start the sink FIRST, read the driver-negotiated bytesperline, and only
    // then size the readback ring from it. A failed start (missing module / device)
    // leaves the ring on the requested layout; the router below records the exact
    // degrading state — and its verbatim remediation — when it retries the start.
    let ring_layout = match sink.start(requested) {
        Ok(()) => sink.negotiated_layout().unwrap_or(requested),
        Err(_) => requested,
    };
    // The sink's own state after negotiation: `Ready`, or the degrading state (with
    // its verbatim remediation) the router will preserve when it retries the start.
    let sink_state = sink.state();
    let max_buffers = read_max_buffers_sysfs();
    let mut router = OutputRouter::with_primary(Box::new(sink), "v4l2loopback");
    router.start(requested);
    println!(
        "sink: v4l2loopback {} ring {}x{} bytesperline={} state={}",
        output_path,
        ring_layout.width,
        ring_layout.height,
        ring_layout.stride_bytes,
        describe_sink_state(&sink_state),
    );
    OutputSetup {
        router,
        ring_layout,
        max_buffers,
        pw_note: None,
    }
}

#[cfg(all(target_os = "linux", feature = "sink-pipewire"))]
fn open_pipewire(requested: FrameLayout) -> OutputSetup {
    let mut sink = PipeWireOutput::new();
    // AM-33 negotiation order, identical to the v4l2loopback sink — and this
    // is the sole start of the sink: the router attaches a `Ready` primary
    // without re-starting it, because the PipeWire backend rejects a second
    // start (it would degrade the ladder to preview).
    let ring_layout = match sink.start(requested) {
        Ok(()) => sink.negotiated_layout().unwrap_or(requested),
        Err(_) => requested,
    };
    let sink_state = sink.state();
    let mut router = OutputRouter::with_primary(Box::new(sink), "pipewire");
    router.start(requested);
    println!(
        "sink: pipewire ring {}x{} bytesperline={} state={}",
        ring_layout.width,
        ring_layout.height,
        ring_layout.stride_bytes,
        describe_sink_state(&sink_state),
    );
    OutputSetup {
        router,
        ring_layout,
        max_buffers: None,
        pw_note: Some(PIPEWIRE_V4L2_HINT),
    }
}

// Only the non-`backend-linux` output path can sit on preview alone; gating it here
// keeps the `--all-features` build warning-free (the v4l2loopback path never calls it).
#[cfg(not(all(target_os = "linux", feature = "backend-linux")))]
fn preview_only(requested: FrameLayout) -> OutputSetup {
    // No primary sink is compiled on this platform: preview is the only rung (§9.1
    // rule 2), so the ladder sits on preview and never degrades.
    let mut router = OutputRouter::new();
    router.start(requested);
    println!("sink: preview-only build (no virtual-camera sink compiled on this platform)");
    OutputSetup {
        router,
        ring_layout: requested,
        max_buffers: None,
        pw_note: None,
    }
}

fn elapsed_ns(start: Instant) -> u32 {
    u32::try_from(start.elapsed().as_nanos()).unwrap_or(u32::MAX)
}

/// 256x256 matte mask: left half = `left`, 0 elsewhere. Static mock mask — real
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

/// Requests the embedded PNG overlay, waits for decode, registers it, and returns
/// the overlay slot index.
fn register_png_overlay(engine: &mut RenderEngine) -> u32 {
    let handle = engine
        .textures_mut()
        .request_asset(0, AssetSource::EncodedPngBytes(Arc::from(&OVERLAY_PNG[..])));
    let ready = wait_asset_ready(engine, &handle);
    engine
        .register_overlay_asset(&ready)
        .expect("overlay asset should register")
}

/// Fills one capture frame, retrying until a frame is queued and a writable staging
/// slot is free (latest-frame-wins). When no slot is writable, re-arms slot mapping
/// (`render_prepare_slots`, which polls the device so pending `map_async` callbacks
/// dispatch) and retries — the M1 ingest pattern.
fn feed_with(
    engine: &mut RenderEngine,
    writer: &mut CaptureIngestWriter,
    capture: &mut dyn Capture,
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

/// The five-layer sample stack (resolution-independent): base blit + cutout +
/// 2 filters + 1 batched overlay pass.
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

/// Non-blocking Output-Thread drain: pump the ring once and deliver at most one
/// published frame to the router (latest-frame-wins, never blocks). Returns `false`
/// if nothing published within the bounded retry (~2 s) — a stall the runner warns
/// about rather than panics on.
fn deliver_frame(
    engine: &mut RenderEngine,
    reader: &OutputReadbackReader,
    router: &mut OutputRouter,
) -> bool {
    let device = engine.ctx().device().clone();
    for attempt in 0..2_000u32 {
        if let Some(ring) = engine.output_ring_mut() {
            ring.poll_and_publish(&device);
        }
        if let Some(result) = reader.try_consume(|frame| router.submit(*frame)) {
            return result.is_ok();
        }
        if attempt % 32 == 0 {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    false
}

/// Formats a [`SinkState`] for the report. The remediation string is carried
/// verbatim inside the state (never retyped here); the wording mirrors the frozen
/// `HostError` display so the UI bar and this runner agree.
fn describe_sink_state(state: &SinkState) -> String {
    match state {
        SinkState::Ready => "ready".to_string(),
        SinkState::PermissionDenied {
            denied_by,
            remediation,
        } => format!("permission denied ({denied_by:?}): {remediation}"),
        SinkState::NeedsSystemInstall { remediation } => {
            format!("system install required: {remediation}")
        }
        SinkState::DeviceBusy => "device is busy".to_string(),
        SinkState::DeviceLost => "device was lost".to_string(),
        SinkState::ProducerNotConnected => "producer is not connected".to_string(),
        SinkState::GpuDeviceLost => "GPU device was lost".to_string(),
    }
}

fn report_histograms(
    capture: &StageHistogram,
    composite: &StageHistogram,
    output: &StageHistogram,
    total: &StageHistogram,
) {
    for (name, hist) in [
        ("Capture", capture),
        ("Composite (incl. unpack + pack encode)", composite),
        ("Output", output),
        ("Total active", total),
    ] {
        if let Some(summary) = hist.summary() {
            println!(
                "{name} (n={}): median={} ns ({:.3} ms), p95={} ns ({:.3} ms)",
                summary.count,
                summary.median_ns,
                f64::from(summary.median_ns) / 1_000_000.0,
                summary.p95_ns,
                f64::from(summary.p95_ns) / 1_000_000.0,
            );
        }
    }
}

fn run(args: &Args) -> Result<(), String> {
    // 1 — capture source (mock is always available; real needs Linux + backend-linux).
    let capture_setup = if args.mock {
        open_mock_capture()
    } else {
        open_real_capture(args.capture_hint.clone())?
    };
    let mut capture = capture_setup.capture;
    let layout = capture_setup.layout;

    // 2 — GPU plane: headless context, ingest pipeline sized to the negotiated
    // capture, engine over the five-layer sample stack.
    let ctx =
        GpuContext::new_headless().map_err(|err| format!("headless GPU context failed: {err}"))?;
    let ingest = IngestPipeline::new(
        &ctx,
        layout.width,
        layout.height,
        capture_setup.staging_bytes,
    )
    .map_err(|err| format!("ingest pipeline failed: {err}"))?;
    let textures = TextureManager::new(ctx.device(), ctx.queue(), GpuLimits::default());
    let mut engine = RenderEngine::new(ctx, ingest, textures)
        .map_err(|err| format!("render engine failed: {err}"))?;
    engine.upload_matte_mask(&half_mask(255));
    let overlay_slot = register_png_overlay(&mut engine);
    let mut writer = engine.ingest_mut().writer();

    // 3 — output ladder (AM-33: the sink starts first, the ring is sized from the
    // driver-negotiated layout it echoes back).
    let preset = if args.mock {
        OutputPreset::P360
    } else {
        OutputPreset::P1080
    };
    let (pw, ph) = preset.dimensions();
    let requested = FrameLayout {
        width: pw,
        height: ph,
        stride_bytes: pw * 2,
        format: FrameFormat::Yuyv,
    };
    let mut setup = open_output(args.pipewire, &args.output_path, requested)?;
    let color = YuvColorSpace::for_raw_yuv(setup.ring_layout.height);
    let reader = engine
        .attach_output(&RingConfig::new(setup.ring_layout, color))
        .map_err(|err| format!("attach output ring failed: {err}"))?;

    // 4 — config + inputs built once, outside the measured loop (zero per-frame
    // allocation).
    let config = five_layer_config(preset);
    let inputs = five_layer_inputs(overlay_slot);

    // Warmup (delivered): first-config sync, pipeline compilation, first readbacks.
    for _ in 0..WARMUP {
        feed_with(&mut engine, &mut writer, capture.as_mut(), 5_000);
        engine
            .render_frame(&config, &inputs)
            .map_err(|err| format!("warmup frame failed: {err}"))?;
        if !deliver_frame(&mut engine, &reader, &mut setup.router) {
            eprintln!("warning: warmup frame was not delivered (readback stall)");
        }
    }

    // 5 — measured loop with 1 Hz reporting.
    let mut capture_hist = StageHistogram::new();
    let mut composite_hist = StageHistogram::new();
    let mut output_hist = StageHistogram::new();
    let mut total_hist = StageHistogram::new();
    let mut last_report = Instant::now();

    for frame_idx in 0..args.frames {
        let cap_start = Instant::now();
        feed_with(&mut engine, &mut writer, capture.as_mut(), 5_000);
        let cap_ns = elapsed_ns(cap_start);

        let comp_start = Instant::now();
        engine
            .render_frame(&config, &inputs)
            .map_err(|err| format!("frame {frame_idx} failed: {err}"))?;
        let comp_ns = elapsed_ns(comp_start);

        let out_start = Instant::now();
        if !deliver_frame(&mut engine, &reader, &mut setup.router) {
            eprintln!("warning: frame {frame_idx} was not delivered (readback stall)");
        }
        let out_ns = elapsed_ns(out_start);

        capture_hist.record_ns(cap_ns);
        composite_hist.record_ns(comp_ns);
        output_hist.record_ns(out_ns);
        total_hist.record_ns(cap_ns.saturating_add(comp_ns).saturating_add(out_ns));

        if last_report.elapsed() >= Duration::from_secs(1) {
            println!("--- 1 Hz stage report (frame {frame_idx}) ---");
            report_histograms(&capture_hist, &composite_hist, &output_hist, &total_hist);
            last_report = Instant::now();
        }
    }

    // 6 — final report: histograms, negotiated layout, sysfs, pw note, ladder rung.
    println!("--- final stage report ---");
    report_histograms(&capture_hist, &composite_hist, &output_hist, &total_hist);

    // PCIe readback byte ratio `packed_bytes / rgba_bytes` of the negotiated layout
    // (0.5 for YUYV, 0.375 for NV12) — computed from the ring layout actually sent,
    // mirroring `OutputDiagnostics::pcie_byte_ratio`.
    let rgba_bytes = setup.ring_layout.width as usize * setup.ring_layout.height as usize * 4;
    let pcie_ratio = if rgba_bytes == 0 {
        "n/a".to_string()
    } else {
        format!(
            "{:.3}",
            setup.ring_layout.byte_len() as f64 / rgba_bytes as f64
        )
    };
    println!(
        "negotiated: ring {}x{} bytesperline={} format={:?} color={:?} pcie_ratio={}",
        setup.ring_layout.width,
        setup.ring_layout.height,
        setup.ring_layout.stride_bytes,
        setup.ring_layout.format,
        color,
        pcie_ratio,
    );

    match setup.max_buffers {
        Some(count) => println!("v4l2loopback sysfs max_buffers={count}"),
        None => {
            println!("v4l2loopback sysfs max_buffers: n/a (module absent or not the active sink)")
        }
    }

    if setup.router.active_sink() == Some("pipewire") {
        if let Some(note) = setup.pw_note {
            println!("pw-v4l2 note: {note}");
        }
    }

    let active = setup.router.active_sink().unwrap_or("none");
    println!("ladder: active_sink={active}");
    match setup.router.primary_state() {
        Some(state) => println!("ladder: primary state={}", describe_sink_state(&state)),
        None => println!("ladder: primary detached (no primary sink attached)"),
    }
    if let Some(degraded) = setup.router.degraded_state() {
        println!(
            "ladder: DEGRADED to preview — {}",
            describe_sink_state(degraded)
        );
    } else {
        println!("ladder: not degraded (primary carrying or preview-only)");
    }

    println!(
        "delivered to preview: {} frame(s) of {} attempted",
        setup.router.preview().frames_submitted(),
        args.frames + WARMUP,
    );
    println!("hint: open OBS/Chrome and select the virtual camera to inspect the live stream");
    Ok(())
}

fn main() {
    let args = match parse_args() {
        Ok(args) => args,
        Err(err) => {
            eprintln!("m3_vcam_qa: {err}");
            std::process::exit(2);
        }
    };
    if let Err(err) = run(&args) {
        eprintln!("m3_vcam_qa: {err}");
        std::process::exit(1);
    }
}
