//! `m4_plugin_qa` — M4 Task 9 (plan §4 Task 9, spec §5.5/§5.7): the live
//! visual-QA runner for the two first-party Tier-1 declarative proof plugins
//! (`plugins/tint-color.gcplug` filter + `plugins/image-sticker.gcplug`
//! overlay), extending the M3 `m3_vcam_qa` pattern with `greencam-plugin`
//! discovery so a human can open OBS and Chrome and visually inspect the
//! plugin-composited virtual-camera stream.
//!
//! ## Wiring (design doc §3, §8; `greencam-plugin` host contract)
//!
//! ```text
//! capture (real V4L2 | --mock synthetic)
//!   └─► PluginRegistry::discover_from_dirs(plugins/)   (off the hot path)
//!        ├─ tint-color    → RenderEngine::register_filter_plugin_shader (lint-passed WGSL)
//!        └─ image-sticker → TextureManager::request_asset(png|jpeg|gif) → overlay slot
//!   └─► M2 RenderEngine  (PersonCutout + tint-color filter + image-sticker overlay)
//!        per frame: PluginHost::prepare_frame → LayerFrameInput[] (zero-copy
//!        uniform_slice views, evaluated OverlayEval quads)
//!        └─► M3 OutputReadbackRing  (RingConfig from the driver-negotiated layout, AM-33)
//!             └─► OutputReadbackReader  (Output-Thread drain)
//!                  └─► OutputRouter  (§9.3 ladder: v4l2loopback | pipewire → preview)
//! ```
//!
//! * **Plugins** — discovered from the workspace `plugins/` dir (resolved from
//!   `CARGO_MANIFEST_DIR`, never the process CWD). Both packages must load
//!   `Enabled`; rejected ones print their exact [`PluginState::Rejected`]
//!   reason and the run fails. Zero Wasm instances (AM-32): the per-frame
//!   [`PluginHost`] packs uniforms and evaluates the sticker quad only.
//! * **Capture** — real `V4l2Capture` under
//!   `#[cfg(all(target_os = "linux", feature = "backend-linux"))]`, with the
//!   always-available cross-platform `--mock` synthetic fallback.
//! * **Output** — `OutputRouter` (§9.3 degrade ladder): the primary
//!   `VirtualCamera` sink is `v4l2loopback` `/dev/video10` (or `--pipewire`),
//!   degrading gracefully to `PreviewSink` while the pipeline keeps running.
//! * **AM-33 negotiation order** — `sink.start(requested)` **first**, then
//!   `sink.negotiated_layout()` (driver-negotiated `bytesperline`), and only
//!   then is the `RingConfig` built from it.
//!
//! ## Delivery
//!
//! The measured loop drains the readback mailbox synchronously each frame
//! (`poll_and_publish` + one `try_consume` submit) — non-blocking Output-Thread
//! semantics, the same precedent as the M3 runner and the `system_gate_framework_p95`
//! gate. Latest-frame-wins: a stale frame is never blocked on, only dropped.
//!
//! ## Output
//!
//! Prints the plugin state table at startup and at the end, a 1 Hz
//! `StageHistogram` median & p95 for `Capture`, `Control`
//! (`PluginHost::prepare_frame`, reported as its own diagnostic stage and
//! excluded from the gated total — AM-25 totals stay comparable with the M3
//! baseline), `Composite`, `Output`, and `Total active`, then the negotiated
//! `bytesperline`, the `v4l2loopback` sysfs `max_buffers`, the `pw-v4l2`
//! diagnostic note (PipeWire sink only), and the §9.3 degrade-ladder rung with
//! its verbatim remediation.
//!
//! ## Usage
//!
//! ```sh
//! # Headless, no camera / no /dev/video* required (cross-platform):
//! cargo run -p greencam-io --example m4_plugin_qa -- --mock --frames 30
//!
//! # Pick the sticker asset (png = badge, jpeg = frame, gif = animated pulse):
//! cargo run -p greencam-io --example m4_plugin_qa -- --mock --sticker gif --tint-strength 0.8
//!
//! # Real capture + v4l2loopback virtual camera (needs a webcam + the module):
//! sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1
//! cargo run -p greencam-io --all-features --example m4_plugin_qa -- --frames 1800
//!
//! # PipeWire secondary sink instead of v4l2loopback:
//! cargo run -p greencam-io --all-features --example m4_plugin_qa -- --pipewire --frames 1800
//! ```

#![deny(unsafe_code)]

use std::path::Path;
use std::time::{Duration, Instant};

use greencam_core::{
    layer::{
        BlendMode, LayerInstance, LayerKind, LayerScope, OutputPreset, ParamValue, PassScale,
        PipelineConfig,
    },
    Capture, CaptureReq, FrameContext, FrameFormat, FrameLayout, MockCapture, SinkState,
    StageHistogram, YuvColorSpace,
};
// The `Output` seam is only named when a real virtual-camera sink is compiled
// (the `Box<dyn Output>` primary registration and the `sink.start` call).
#[cfg(all(
    target_os = "linux",
    any(feature = "backend-linux", feature = "sink-pipewire")
))]
use greencam_core::Output;
use greencam_gpu::{
    compositor::{FilterPluginShaderDesc, LayerFrameInput, OverlayInstanceInput},
    ingest::{CaptureIngestWriter, GpuContext, IngestPipeline},
    limits::GpuLimits,
    matte::MASK_SIZE,
    output::{OutputReadbackReader, RingConfig},
    recovery::{RenderEngine, RenderError},
    texture::{select_gif_slice, AssetSource, TextureHandle, TextureManager},
};
use greencam_io::OutputRouter;
use greencam_plugin::{PluginHost, PluginRegistry, PreparedLayer};

#[cfg(all(target_os = "linux", feature = "backend-linux"))]
use greencam_io::{read_max_buffers_sysfs, V4l2Capture, V4l2LoopbackOutput};

#[cfg(all(target_os = "linux", feature = "sink-pipewire"))]
use greencam_io::{PipeWireOutput, PIPEWIRE_V4L2_HINT};

/// The two first-party proof plugin ids (must match the bundle `manifest.toml`).
const TINT_PLUGIN_ID: &str = "tint-color";
const STICKER_PLUGIN_ID: &str = "image-sticker";

/// Upper bound on the layer stack (`PersonCutout` + tint filter + sticker
/// overlay = 3); the per-frame input array is stack-allocated at this size so
/// the measured loop never touches the heap.
const MAX_LAYERS: usize = 8;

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

/// Placeholder stack array for one frame's `LayerFrameInput`s. The `&[]`
/// carries an *inferred* lifetime, so each call site's array lives exactly as
/// long as its fill→render region — never `'static`, because the uniform
/// bytes borrow the host's flat pool per frame (`uniform_slice`).
fn empty_frame_inputs<'a>() -> [LayerFrameInput<'a>; MAX_LAYERS] {
    [LayerFrameInput {
        instance_id: 0,
        active: false,
        uniform_bytes: &[],
        overlay: None,
        filter_asset: None,
    }; MAX_LAYERS]
}

/// The `--sticker` selection: index into the manifest `assets[]` order
/// (badge / frame / pulse), which is also the `asset` Choice param value.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Sticker {
    Png,
    Jpeg,
    Gif,
}

impl Sticker {
    fn index(self) -> usize {
        match self {
            Sticker::Png => 0,
            Sticker::Jpeg => 1,
            Sticker::Gif => 2,
        }
    }

    fn parse(value: &str) -> Result<Self, String> {
        match value {
            "png" | "badge" => Ok(Sticker::Png),
            "jpeg" | "jpg" | "frame" => Ok(Sticker::Jpeg),
            "gif" | "pulse" => Ok(Sticker::Gif),
            other => Err(format!(
                "--sticker needs png|jpeg|gif (or badge|frame|pulse), got {other:?}"
            )),
        }
    }
}

/// Parsed command line.
struct Args {
    mock: bool,
    pipewire: bool,
    frames: usize,
    output_path: String,
    capture_hint: Option<String>,
    tint_strength: f32,
    tint_color: Option<[f32; 4]>,
    sticker: Sticker,
    no_plugins: bool,
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args {
        mock: false,
        pipewire: false,
        frames: DEFAULT_FRAMES,
        output_path: "/dev/video10".to_string(),
        capture_hint: None,
        tint_strength: 0.5,
        tint_color: None,
        sticker: Sticker::Png,
        no_plugins: false,
    };
    let mut iter = std::env::args().skip(1);
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--mock" => args.mock = true,
            "--pipewire" => args.pipewire = true,
            "--no-plugins" => args.no_plugins = true,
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
            "--tint-strength" => {
                let value = iter.next().ok_or("--tint-strength requires a number")?;
                let strength: f32 = value
                    .parse()
                    .map_err(|_| format!("--tint-strength needs a number, got {value:?}"))?;
                if !(0.0..=1.0).contains(&strength) {
                    return Err(format!("--tint-strength must be 0.0..=1.0, got {strength}"));
                }
                args.tint_strength = strength;
            }
            "--tint-color" => {
                let value = iter.next().ok_or("--tint-color requires R,G,B,A")?;
                let parts: Vec<&str> = value.split(',').collect();
                if parts.len() != 4 {
                    return Err(format!(
                        "--tint-color needs 4 comma-separated values 0.0..=1.0, got {value:?}"
                    ));
                }
                let mut rgba = [0.0f32; 4];
                for (i, part) in parts.iter().enumerate() {
                    let v: f32 = part.trim().parse().map_err(|_| {
                        format!(
                            "--tint-color component {} is not a number, got {part:?}",
                            i + 1
                        )
                    })?;
                    if !(0.0..=1.0).contains(&v) {
                        return Err(format!(
                            "--tint-color components must be 0.0..=1.0, got {v}"
                        ));
                    }
                    rgba[i] = v;
                }
                args.tint_color = Some(rgba);
            }
            "--sticker" => {
                let value = iter.next().ok_or("--sticker requires png|jpeg|gif")?;
                args.sticker = Sticker::parse(&value)?;
            }
            other => {
                return Err(format!(
                    "unknown argument {other:?} (try --mock, --pipewire, --no-plugins, --frames N, --output PATH, --capture BUS_INFO, --tint-strength F, --tint-color R,G,B,A, --sticker png|jpeg|gif)"
                ));
            }
        }
    }
    if args.frames == 0 {
        return Err("--frames must be >= 1".to_string());
    }
    Ok(args)
}

/// Workspace-root `plugins/` directory (this example lives at
/// `<root>/crates/greencam-io`; resolved from `CARGO_MANIFEST_DIR`, never the
/// process CWD, so `cargo run` from any directory finds the bundles).
fn plugins_dir() -> &'static Path {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../plugins"))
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

/// The built-in `PersonCutout` layer (empty `plugin_id` passes through
/// `PluginHost::prepare_frame` on `enabled`); masks come from the static mock.
fn builtin_cutout(id: u64) -> LayerInstance {
    LayerInstance {
        instance_id: id,
        plugin_id: String::new(),
        kind: LayerKind::PersonCutout,
        enabled: true,
        scope: LayerScope::default(),
        opacity: 1.0,
        blend: BlendMode::default(),
        scale: PassScale::default(),
        requires: Vec::new(),
        params: Vec::new(),
    }
}

/// Overrides one manifest default param on an instantiated layer.
fn set_param(layer: &mut LayerInstance, name: &str, value: ParamValue) {
    for (existing, slot) in layer.params.iter_mut() {
        if existing == name {
            *slot = value;
            return;
        }
    }
    layer.params.push((name.to_owned(), value));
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
    control: &StageHistogram,
    composite: &StageHistogram,
    output: &StageHistogram,
    total: &StageHistogram,
) {
    for (name, hist) in [
        ("Capture", capture),
        (
            "Control (PluginHost::prepare_frame, not in gated total)",
            control,
        ),
        ("Composite (incl. unpack + pack encode)", composite),
        ("Output", output),
        ("Total active (Capture + Composite + Output)", total),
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

/// Prints the full registry diagnostics table (accepted AND rejected packages
/// stay visible with their exact state — `03` §2/§5).
fn report_plugin_states(registry: &PluginRegistry) {
    for diagnostic in registry.plugins() {
        println!(
            "plugin: {} state={:?} tier={:?} trusted={} trapped={} uniform_overruns={}",
            diagnostic.plugin_id,
            diagnostic.state,
            diagnostic.tier,
            diagnostic.trusted,
            diagnostic.trapped_count,
            diagnostic.uniform_overrun_count,
        );
    }
}

/// One frame's CPU work: `PluginHost::prepare_frame` (timed as the `Control`
/// stage) then the input fill + `RenderEngine::render_frame` (timed as the
/// AM-25 `Composite` attribution — the monolithic-encoder precedent). The
/// caller-owned `inputs` slice is overwritten in place — zero per-frame heap
/// allocation; uniform bytes are zero-copy views into the host's flat pool
/// ([`PluginHost::uniform_slice`]), and the sticker quad comes from the
/// evaluated [`PreparedLayer`] `OverlayEval`.
///
/// Returns `(control_ns, composite_ns)`.
// The argument list is the frame's full input set, threaded through in one
// call so the measured loop stays allocation-free; splitting it would only
// move the bundling to a struct the caller rebuilds per frame.
#[allow(clippy::too_many_arguments)]
fn control_and_render<'a>(
    engine: &mut RenderEngine,
    host: &'a mut PluginHost,
    registry: &PluginRegistry,
    config: &PipelineConfig,
    prepared: &mut [PreparedLayer],
    inputs: &mut [LayerFrameInput<'a>],
    sticker_slot: u32,
    gif_delays: &[u32],
    sticker_animated: bool,
    ctx: FrameContext,
) -> Result<(u32, u32), RenderError> {
    let control_start = Instant::now();
    let written = host.prepare_frame(registry, &ctx, config, prepared);
    let control_ns = elapsed_ns(control_start);
    debug_assert!(
        written <= inputs.len(),
        "input array smaller than the layer stack"
    );

    // Animated GIFs advance their array slice from the clamped per-slice delays;
    // every other asset (and every still frame) samples slice 0.
    let array_slice = if sticker_animated && !gif_delays.is_empty() {
        select_gif_slice(ctx.pts_ns / 1_000_000, gif_delays)
    } else {
        0
    };

    let composite_start = Instant::now();
    for (index, input) in inputs.iter_mut().enumerate().take(written) {
        let layer = &prepared[index];
        let uniform_bytes = match layer.uniform_slot {
            Some(uniform_slot) => host.uniform_slice(uniform_slot, layer.uniform_len),
            None => &[],
        };
        *input = LayerFrameInput {
            instance_id: layer.instance_id,
            active: layer.active,
            uniform_bytes,
            overlay: layer.overlay.map(|eval| OverlayInstanceInput {
                asset: sticker_slot,
                array_slice,
                rect: eval.rect,
                uv_rect: eval.uv_rect,
                opacity: eval.opacity,
            }),
            filter_asset: None,
        };
    }
    engine.render_frame(config, &inputs[..written])?;
    let composite_ns = elapsed_ns(composite_start);
    Ok((control_ns, composite_ns))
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

    // 2 — plugin discovery (off the hot path): both proof bundles must load.
    let registry = PluginRegistry::discover_from_dirs(&[plugins_dir()]);
    report_plugin_states(&registry);
    if !args.no_plugins {
        for required in [TINT_PLUGIN_ID, STICKER_PLUGIN_ID] {
            if registry.get(required).is_none() {
                return Err(format!(
                    "plugin \"{required}\" failed to load from {} (see the state table above)",
                    plugins_dir().display()
                ));
            }
        }
    }

    // 3 — GPU plane: headless context, ingest pipeline sized to the negotiated
    // capture, engine over the plugin stack.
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

    // 4 — register the tint-color filter shader from the LOADED plugin's
    // lint-passed WGSL (never a retyped copy), and the selected sticker asset
    // from the package's own assets/ dir (png | jpeg | animated gif). Skipped
    // under --no-plugins (AM-28 zero-pass passthrough probe).
    if !args.no_plugins {
        let tint = registry
            .get(TINT_PLUGIN_ID)
            .expect("checked above — tint-color loaded");
        let entry = &tint.manifest.shaders[0];
        engine
            .register_filter_plugin_shader(FilterPluginShaderDesc {
                plugin_id: &tint.manifest.id,
                wgsl: tint.shaders[0].source(),
                vertex_entry: &entry.vertex_entry,
                fragment_entry: &entry.entry,
                has_asset_binding: false,
            })
            .map_err(|err| format!("tint-color shader registration failed: {err}"))?;
    }
    let sticker_asset_idx = args.sticker.index();
    let (sticker_slot, gif_delays, sticker_animated) = if args.no_plugins {
        (0, Vec::new(), false)
    } else {
        let sticker = registry
            .get(STICKER_PLUGIN_ID)
            .expect("checked above — image-sticker loaded");
        let asset_path = sticker
            .asset_paths
            .get(sticker_asset_idx)
            .ok_or_else(|| {
                format!(
                    "image-sticker has no asset #{} (manifest declares {})",
                    sticker_asset_idx,
                    sticker.asset_paths.len()
                )
            })?
            .clone();
        let source = match asset_path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("png") => AssetSource::PngFile(asset_path.clone()),
            Some("jpg") | Some("jpeg") => AssetSource::JpegFile(asset_path.clone()),
            Some("gif") => AssetSource::GifFile(asset_path.clone()),
            _ => {
                return Err(format!(
                    "asset {} has an unsupported extension",
                    asset_path.display()
                ))
            }
        };
        let handle = engine.textures_mut().request_asset(1, source);
        let ready = wait_asset_ready(&mut engine, &handle);
        let slot = engine
            .register_overlay_asset(&ready)
            .ok_or("sticker asset failed to register")?;
        // GIF slice timing comes from the decoded view's clamped delays (copied
        // once, off the hot path); PNG/JPEG have a single slice.
        let (delays, animated) = engine
            .textures()
            .resolve(&ready)
            .map(|view| (view.delays_ms.to_vec(), view.layers > 1))
            .unwrap_or_default();
        println!(
            "plugin: image-sticker asset {} slot={} animated={animated}",
            asset_path.display(),
            slot,
        );
        (slot, delays, animated)
    };

    let mut writer = engine.ingest_mut().writer();

    // 5 — output ladder (AM-33: the sink starts first, the ring is sized from the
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

    // 6 — config + host built once, outside the measured loop (zero per-frame
    // allocation): PersonCutout + tint-color filter + image-sticker overlay,
    // each plugin layer carrying its manifest defaults with the CLI overrides.
    let config = if args.no_plugins {
        // AM-28 zero-pass passthrough: no enabled layers, so the camera base
        // flows straight to the output ring — a pure source→output probe that
        // never touches a plugin shader or overlay (the ingest unpack still runs).
        PipelineConfig {
            layers: vec![],
            output_preset: preset,
            ..Default::default()
        }
    } else {
        let mut tint_layer = registry
            .instantiate_layer(TINT_PLUGIN_ID, 2)
            .ok_or("tint-color layer instantiation failed")?;
        set_param(
            &mut tint_layer,
            "strength",
            ParamValue::Slider(args.tint_strength),
        );
        if let Some(color) = args.tint_color {
            set_param(&mut tint_layer, "color", ParamValue::Color(color));
        }
        let mut sticker_layer = registry
            .instantiate_layer(STICKER_PLUGIN_ID, 3)
            .ok_or("image-sticker layer instantiation failed")?;
        set_param(
            &mut sticker_layer,
            "asset",
            ParamValue::Choice(sticker_asset_idx as i32),
        );
        PipelineConfig {
            layers: vec![builtin_cutout(1), tint_layer, sticker_layer],
            output_preset: preset,
            ..Default::default()
        }
    };
    assert!(
        config.layers.len() <= MAX_LAYERS,
        "layer stack exceeds MAX_LAYERS"
    );
    let mut host = PluginHost::new(MAX_LAYERS);
    let mut prepared = vec![PreparedLayer::default(); config.layers.len()];

    let frame_period_ns = 1_000_000_000u64 / u64::from(REAL_FPS);
    let frame_ctx = |pts_ns: u64| FrameContext {
        dt_sec: 1.0 / 60.0,
        time_sec: (pts_ns as f64 / 1_000_000_000.0) as f32,
        pts_ns,
        width: layout.width,
        height: layout.height,
    };

    // Warmup (delivered): first-config sync, pipeline compilation, first readbacks.
    for _ in 0..WARMUP {
        feed_with(&mut engine, &mut writer, capture.as_mut(), 5_000);
        let mut inputs = empty_frame_inputs();
        control_and_render(
            &mut engine,
            &mut host,
            &registry,
            &config,
            &mut prepared,
            &mut inputs,
            sticker_slot,
            &gif_delays,
            sticker_animated,
            frame_ctx(0),
        )
        .map_err(|err| format!("warmup frame failed: {err}"))?;
        if !deliver_frame(&mut engine, &reader, &mut setup.router) {
            eprintln!("warning: warmup frame was not delivered (readback stall)");
        }
    }

    // 7 — measured loop with 1 Hz reporting.
    let mut capture_hist = StageHistogram::new();
    let mut control_hist = StageHistogram::new();
    let mut composite_hist = StageHistogram::new();
    let mut output_hist = StageHistogram::new();
    let mut total_hist = StageHistogram::new();
    let mut last_report = Instant::now();

    for frame_idx in 0..args.frames {
        let cap_start = Instant::now();
        feed_with(&mut engine, &mut writer, capture.as_mut(), 5_000);
        let cap_ns = elapsed_ns(cap_start);

        let mut inputs = empty_frame_inputs();
        let (control_ns, composite_ns) = control_and_render(
            &mut engine,
            &mut host,
            &registry,
            &config,
            &mut prepared,
            &mut inputs,
            sticker_slot,
            &gif_delays,
            sticker_animated,
            frame_ctx(frame_idx as u64 * frame_period_ns),
        )
        .map_err(|err| format!("frame {frame_idx} failed: {err}"))?;

        let out_start = Instant::now();
        if !deliver_frame(&mut engine, &reader, &mut setup.router) {
            eprintln!("warning: frame {frame_idx} was not delivered (readback stall)");
        }
        let out_ns = elapsed_ns(out_start);

        capture_hist.record_ns(cap_ns);
        control_hist.record_ns(control_ns);
        composite_hist.record_ns(composite_ns);
        output_hist.record_ns(out_ns);
        // AM-25 total semantics (M3 precedent): Capture + Composite + Output;
        // Control is reported alongside but never silently folded into the gate.
        total_hist.record_ns(cap_ns.saturating_add(composite_ns).saturating_add(out_ns));

        if last_report.elapsed() >= Duration::from_secs(1) {
            println!("--- 1 Hz stage report (frame {frame_idx}) ---");
            report_histograms(
                &capture_hist,
                &control_hist,
                &composite_hist,
                &output_hist,
                &total_hist,
            );
            last_report = Instant::now();
        }
    }

    // 8 — final report: histograms, plugin table, negotiated layout, sysfs, pw note,
    // ladder rung.
    println!("--- final stage report ---");
    report_histograms(
        &capture_hist,
        &control_hist,
        &composite_hist,
        &output_hist,
        &total_hist,
    );
    println!("--- final plugin states ---");
    report_plugin_states(&registry);
    println!(
        "plugin: tint-color shader health={:?} | wasm instances={} (AM-32)",
        engine.shader_health(TINT_PLUGIN_ID),
        host.wasm_instance_count(),
    );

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
    println!("hint: open OBS/Chrome and select the virtual camera to inspect the plugin stream");
    Ok(())
}

fn main() {
    let args = match parse_args() {
        Ok(args) => args,
        Err(err) => {
            eprintln!("m4_plugin_qa: {err}");
            std::process::exit(2);
        }
    };
    if let Err(err) = run(&args) {
        eprintln!("m4_plugin_qa: {err}");
        std::process::exit(1);
    }
}
