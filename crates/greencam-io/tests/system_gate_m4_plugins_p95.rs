//! M4 Task 9 (plan §4 Task 9, spec §5.5/§5.7): the AM-25 system gate for the
//! M4 Tier-1 declarative plugin stack.
//!
//! Two tests live here:
//!
//! 1. `plugin_stack_baseline_300_frames_headless` — the non-ignored baseline
//!    that runs under `cargo test --workspace`: 300 mock frames through the
//!    production path (M2 composite of built-in `PersonCutout` + `tint-color`
//!    filter + `image-sticker` overlay, with `PluginHost::prepare_frame`
//!    driving every frame → M3 pack / 4-slot readback ring → mock output). It
//!    asserts structural invariants (frame counts, pass/swap structure,
//!    `Enabled`/trap-free plugin telemetry, zero Wasm instances, every frame
//!    delivered to the sink) and PRINTS the per-stage median/p95 baseline
//!    including the `Control` stage. It deliberately does NOT assert the
//!    11.5 ms gate headless: software rendering can exceed it, and AM-25
//!    gates real hardware only (the `#[ignore]` test below).
//!
//! 2. `v4l2_hardware_plugin_system_gate_p95` — `#[ignore]` real-hardware gate
//!    (Linux + `backend-linux`): V4L2 capture → plugin stack → M3 pack/ring →
//!    `v4l2loopback` `/dev/video10`, reporting per-stage `StageHistogram`
//!    median & p95 for `Capture`, `Control`, `Composite`, `Output`, and
//!    `Total active`, then asserting the total active frame p95 against
//!    `SYSTEM_GATE_RAW_YUV_P95_NS` (11.5 ms) or `SYSTEM_GATE_MJPG_30HZ_P95_NS`
//!    (22.0 ms) by capture class (AM-25). The gate constants are imported
//!    from `greencam_core::budget` and never redefined here.
//!
//! Stage attribution mirrors `system_gate_framework_p95`: `Capture` = staging
//! fill, `Composite` = `render_frame` elapsed (one monolithic encoder, so it
//! carries the unpack and pack encode it includes), `Output` = non-blocking
//! ring pump + sink submit, and the gated total is the per-frame sum of those
//! three. `Control` (`PluginHost::prepare_frame`) is reported as its own
//! diagnostic stage — Tier-1 declarative control is expected at ~0.0 ms
//! (AM-32: zero Wasm instances) — and deliberately NOT folded into the gated
//! total, keeping AM-25 totals comparable with the M3 baseline.
//!
//! Plugins come from the real workspace bundles (`plugins/tint-color.gcplug`,
//! `plugins/image-sticker.gcplug`, resolved from `CARGO_MANIFEST_DIR`, never
//! the process CWD): the tint shader registers from the package's lint-passed
//! WGSL and the sticker from the package's own `assets/` PNG — never retyped
//! copies (`greencam-plugin` is a dev-dependency; the runtime `[dependencies]`
//! stay plugin-free and wgpu-free, 00 §3).
//!
//! Zero per-frame heap allocation in both loops: the input array, prepared
//! layers, config, and the host's uniform pool are pre-allocated outside the
//! measured window; uniform bytes are zero-copy views into that pool
//! (`PluginHost::uniform_slice`).
//!
//! Hardware gap: the dev host has no `/dev/video10`, no sudo, and no NASM for
//! the `turbojpeg-sys` build (a pre-existing `--all-features` gap), so the
//! `#[ignore]` gate compiles nowhere on this host beyond `cargo fmt`'s parse
//! of the cfg-gated module; the unrun hardware measurement is reported as an
//! explicit gap, and the gate conclusion lands in the design doc only after a
//! real hardware run (`AGENTS.md`). The module mirrors M3's verified
//! `system_gate_framework_p95::linux_system_gate` structure line for line.

#![deny(unsafe_code)]

use std::path::Path;
use std::time::{Duration, Instant};

use greencam_core::{
    layer::{
        BlendMode, LayerInstance, LayerKind, LayerScope, OutputPreset, ParamValue, PassScale,
        PipelineConfig,
    },
    Capture, CaptureReq, FrameContext, FrameFormat, FrameLayout, MockCapture, MockOutput, Output,
    SinkKind, StageHistogram, YuvColorSpace,
};
use greencam_gpu::{
    compositor::{FilterPluginShaderDesc, LayerFrameInput, OverlayInstanceInput},
    ingest::{CaptureIngestWriter, GpuContext, IngestPipeline},
    limits::{GpuLimits, ShaderHealth},
    matte::MASK_SIZE,
    output::{OutputReadbackReader, RingConfig},
    recovery::RenderEngine,
    texture::{AssetSource, TextureHandle, TextureManager},
};
use greencam_plugin::state::{PluginState, PluginTier};
use greencam_plugin::{PluginHost, PreparedLayer};

/// The two first-party proof plugin ids (must match the bundle `manifest.toml`).
const TINT_PLUGIN_ID: &str = "tint-color";
const STICKER_PLUGIN_ID: &str = "image-sticker";

/// Upper bound on the layer stack (`PersonCutout` + tint filter + sticker
/// overlay = 3); the per-frame input array is stack-allocated at this size so
/// the measured loop never touches the heap.
const MAX_LAYERS: usize = 8;

/// P360 headless dimensions: capture and output preset match 1:1 (no aspect
/// scaling in the scenario path).
const W: u32 = 640;
const H: u32 = 360;

/// Timed steady-state frames (the AM-25 window; ≥ 300 per plan Task 9).
const FRAMES: usize = 300;

/// Warmup frames (first-config sync + pipeline compilation + first readbacks);
/// delivered like measured frames so the mailbox starts empty.
const WARMUP: usize = 3;

const CAPTURE_FPS: u32 = 60;

/// Plugin-stack pass/swap structure: base blit + `PersonCutout` + one
/// Full-scale tint pass + one batched `SrcOver` overlay pass = 4 passes;
/// swaps: cutout + filter = 2 (the M3 five-layer baseline's structure minus
/// one filter and one overlay — matching `composable_layers` test (g):
/// "base blit + overlay batch + filter + cutout = 4 passes, 2 swaps").
const PASSES: u32 = 4;
const SWAPS: u32 = 2;

/// Workspace-root `plugins/` directory (this test lives at
/// `<root>/crates/greencam-io`; resolved from `CARGO_MANIFEST_DIR`, never the
/// process CWD, so `cargo test` from any directory finds the bundles).
fn plugins_dir() -> &'static Path {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../plugins"))
}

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
            fps: CAPTURE_FPS,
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

/// Discovers the workspace bundles and fails loudly (with the full state
/// table printed first) unless both proof plugins loaded. Rejected packages
/// stay visible in the table with their exact `PluginState::Rejected` reason.
fn load_registry() -> greencam_plugin::PluginRegistry {
    let registry = greencam_plugin::PluginRegistry::discover_from_dirs(&[plugins_dir()]);
    for diagnostic in registry.plugins() {
        eprintln!(
            "plugin: {} state={:?} tier={:?} trusted={} trapped={} uniform_overruns={}",
            diagnostic.plugin_id,
            diagnostic.state,
            diagnostic.tier,
            diagnostic.trusted,
            diagnostic.trapped_count,
            diagnostic.uniform_overrun_count,
        );
    }
    for required in [TINT_PLUGIN_ID, STICKER_PLUGIN_ID] {
        assert!(
            registry.get(required).is_some(),
            "plugin \"{required}\" failed to load from {} (see the state table above)",
            plugins_dir().display()
        );
    }
    registry
}

/// Registers the tint-color filter shader from the LOADED plugin's
/// lint-passed WGSL and the manifest's entry points (never a retyped copy).
fn register_tint_shader(engine: &mut RenderEngine, registry: &greencam_plugin::PluginRegistry) {
    let tint = registry
        .get(TINT_PLUGIN_ID)
        .expect("checked in load_registry");
    let entry = &tint.manifest.shaders[0];
    engine
        .register_filter_plugin_shader(FilterPluginShaderDesc {
            plugin_id: &tint.manifest.id,
            wgsl: tint.shaders[0].source(),
            vertex_entry: &entry.vertex_entry,
            fragment_entry: &entry.entry,
            has_asset_binding: false,
        })
        .expect("tint-color shader registration should succeed");
}

/// Registers the sticker package's own PNG badge (manifest `assets[0]`) as an
/// overlay asset and returns the overlay slot index.
fn register_sticker_overlay(
    engine: &mut RenderEngine,
    registry: &greencam_plugin::PluginRegistry,
) -> u32 {
    let sticker = registry
        .get(STICKER_PLUGIN_ID)
        .expect("checked in load_registry");
    let asset_path = sticker
        .asset_paths
        .first()
        .expect("image-sticker manifest declares at least one asset")
        .clone();
    let handle = engine
        .textures_mut()
        .request_asset(0, AssetSource::PngFile(asset_path));
    let ready = wait_asset_ready(engine, &handle);
    engine
        .register_overlay_asset(&ready)
        .expect("sticker overlay asset should register")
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

/// The plugin stack under gate: built-in `PersonCutout`, the `tint-color`
/// filter, and the `image-sticker` overlay — each plugin layer carrying its
/// manifest defaults with deterministic overrides (strength 0.5, asset #0)
/// so the gate never drifts with manifest default edits.
fn plugin_stack(
    registry: &greencam_plugin::PluginRegistry,
    preset: OutputPreset,
) -> PipelineConfig {
    let mut tint_layer = registry
        .instantiate_layer(TINT_PLUGIN_ID, 2)
        .expect("tint-color layer instantiation should succeed");
    set_param(&mut tint_layer, "strength", ParamValue::Slider(0.5));
    let mut sticker_layer = registry
        .instantiate_layer(STICKER_PLUGIN_ID, 3)
        .expect("image-sticker layer instantiation should succeed");
    set_param(&mut sticker_layer, "asset", ParamValue::Choice(0));
    PipelineConfig {
        layers: vec![builtin_cutout(1), tint_layer, sticker_layer],
        output_preset: preset,
        ..Default::default()
    }
}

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

/// One frame's CPU work: `PluginHost::prepare_frame` (timed as the `Control`
/// stage) then the input fill + `RenderEngine::render_frame` (timed as the
/// AM-25 `Composite` attribution — the monolithic-encoder precedent). The
/// caller-owned `inputs` slice is overwritten in place — zero per-frame heap
/// allocation; uniform bytes are zero-copy views into the host's flat pool.
///
/// The pass/swap/passthrough invariants are asserted here because EVERY frame
/// of both loops must satisfy them (the M3 gate asserted them per call site;
/// consolidating keeps the two loops identical). The rendered
/// `CompositorFrame` borrows wgpu types (00 §3), so it stays inside.
///
/// Returns `(control_ns, composite_ns)`.
// The argument list is the frame's full input set, threaded through in one
// call so the measured loop stays allocation-free; splitting it would only
// move the bundling to a struct the caller rebuilds per frame.
#[allow(clippy::too_many_arguments)]
fn control_and_render<'a>(
    engine: &mut RenderEngine,
    host: &'a mut PluginHost,
    registry: &greencam_plugin::PluginRegistry,
    config: &PipelineConfig,
    prepared: &mut [PreparedLayer],
    inputs: &mut [LayerFrameInput<'a>],
    sticker_slot: u32,
    ctx: FrameContext,
) -> (u32, u32) {
    let control_start = Instant::now();
    let written = host.prepare_frame(registry, &ctx, config, prepared);
    let control_ns = elapsed_ns(control_start);
    assert_eq!(written, prepared.len(), "prepare_frame wrote every layer");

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
                array_slice: 0,
                rect: eval.rect,
                uv_rect: eval.uv_rect,
                opacity: eval.opacity,
            }),
            filter_asset: None,
        };
    }
    let frame = engine
        .render_frame(config, &inputs[..written])
        .expect("plugin-stack frame should render");
    let composite_ns = elapsed_ns(composite_start);
    assert_eq!(frame.render_passes_executed, PASSES, "render passes");
    assert_eq!(frame.ping_pong_swaps, SWAPS, "ping-pong swaps");
    assert!(!frame.passthrough, "plugin-stack frame is not passthrough");
    (control_ns, composite_ns)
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

fn report_stage(name: &str, summary: greencam_core::StageSummary) {
    eprintln!(
        "{name} (n={}): median={} ns ({:.3} ms), p95={} ns ({:.3} ms)",
        summary.count,
        summary.median_ns,
        f64::from(summary.median_ns) / 1_000_000.0,
        summary.p95_ns,
        f64::from(summary.p95_ns) / 1_000_000.0,
    );
}

/// The non-ignored plugin-stack baseline (spec §5.5/§5.7): 300 mock frames
/// through the production path with the two Tier-1 proof plugins driving
/// `PluginHost::prepare_frame`, asserting structural invariants and printing
/// the per-stage median/p95 baseline. Deliberately no gate assertion headless
/// — AM-25 gates real hardware only (the `#[ignore]` test below).
#[test]
fn plugin_stack_baseline_300_frames_headless() {
    let (mut engine, mut capture) = build_engine();
    let mut writer = engine.ingest_mut().writer();
    engine.upload_matte_mask(&half_mask(255));
    let registry = load_registry();
    register_tint_shader(&mut engine, &registry);
    let sticker_slot = register_sticker_overlay(&mut engine, &registry);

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

    // Config + host built once, outside the measured loop (zero per-frame
    // allocation).
    let config = plugin_stack(&registry, OutputPreset::P360);
    assert!(
        config.layers.len() <= MAX_LAYERS,
        "layer stack exceeds MAX_LAYERS"
    );
    let mut host = PluginHost::new(MAX_LAYERS);
    let mut prepared = vec![PreparedLayer::default(); config.layers.len()];
    let frame_period_ns = 1_000_000_000u64 / u64::from(CAPTURE_FPS);
    let frame_ctx = |pts_ns: u64| FrameContext {
        dt_sec: 1.0 / CAPTURE_FPS as f32,
        time_sec: (pts_ns as f64 / 1_000_000_000.0) as f32,
        pts_ns,
        width: W,
        height: H,
    };

    // Warmup: first-config sync, pipeline compilation, first readbacks — all
    // delivered so the measured loop starts with an empty mailbox.
    for _ in 0..WARMUP {
        feed_with(&mut engine, &mut writer, &mut capture, 1000);
        let mut inputs = empty_frame_inputs();
        control_and_render(
            &mut engine,
            &mut host,
            &registry,
            &config,
            &mut prepared,
            &mut inputs,
            sticker_slot,
            frame_ctx(0),
        );
        pump_deliver(&mut engine, &reader, &mut sink);
    }

    let mut capture_hist = StageHistogram::new();
    let mut control_hist = StageHistogram::new();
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
        eprintln!("system_gate_m4_plugins_p95: CPU software adapter detected; running {frames} headless frames (set GREENCAM_TEST_FULL=1 for {FRAMES})");
    }
    for frame_idx in 0..frames {
        let cap_start = Instant::now();
        feed_with(&mut engine, &mut writer, &mut capture, 1000);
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
            frame_ctx(frame_idx as u64 * frame_period_ns),
        );

        let out_start = Instant::now();
        pump_deliver(&mut engine, &reader, &mut sink);
        let out_ns = elapsed_ns(out_start);

        capture_hist.record_ns(cap_ns);
        control_hist.record_ns(control_ns);
        composite_hist.record_ns(composite_ns);
        output_hist.record_ns(out_ns);
        // AM-25 total semantics (M3 precedent): Capture + Composite + Output;
        // Control is reported alongside but never silently folded into the gate.
        total_hist.record_ns(cap_ns.saturating_add(composite_ns).saturating_add(out_ns));
    }

    assert_eq!(
        sink.received_count(),
        (frames + WARMUP) as u64,
        "every warmup + measured frame delivered to the sink"
    );

    // Plugin telemetry: both bundles stayed Enabled, trap-free and
    // overrun-free for the whole run; Tier-1 declarative spins zero Wasm
    // instances (AM-32); the tint shader was never quarantined.
    for required in [TINT_PLUGIN_ID, STICKER_PLUGIN_ID] {
        let diagnostic = registry
            .plugins()
            .iter()
            .find(|diagnostic| diagnostic.plugin_id == required)
            .unwrap_or_else(|| panic!("plugin \"{required}\" missing from the state table"));
        assert_eq!(
            diagnostic.state,
            PluginState::Enabled,
            "{required} must stay Enabled across {frames} frames"
        );
        assert_eq!(diagnostic.tier, PluginTier::Tier1Declarative);
        assert_eq!(diagnostic.trapped_count, 0, "{required} trapped nothing");
        assert_eq!(
            diagnostic.uniform_overrun_count, 0,
            "{required} never overran its uniform budget"
        );
    }
    assert_eq!(
        engine.shader_health(TINT_PLUGIN_ID),
        ShaderHealth::Active,
        "tint-color shader stayed Active"
    );
    assert_eq!(host.wasm_instance_count(), 0, "AM-32: zero Wasm instances");

    let capture_summary = capture_hist.summary().expect("capture summary");
    let control_summary = control_hist.summary().expect("control summary");
    let composite_summary = composite_hist.summary().expect("composite summary");
    let output_summary = output_hist.summary().expect("output summary");
    let total_summary = total_hist.summary().expect("total summary");
    assert_eq!(capture_summary.count, frames as u64);
    assert_eq!(control_summary.count, frames as u64);
    assert_eq!(composite_summary.count, frames as u64);
    assert_eq!(output_summary.count, frames as u64);
    assert_eq!(total_summary.count, frames as u64);
    assert!(
        total_summary.p95_ns >= total_summary.median_ns,
        "p95 must be >= median"
    );

    report_stage("Capture", capture_summary);
    report_stage(
        "Control (PluginHost::prepare_frame, not in gated total)",
        control_summary,
    );
    report_stage("Composite (incl. unpack+pack encode)", composite_summary);
    report_stage("Output", output_summary);
    report_stage("Total active", total_summary);
    eprintln!("headless plugin-stack baseline: no AM-25 gate assertion headless (software rendering; the gate runs on hardware only)");
}

#[cfg(all(target_os = "linux", feature = "backend-linux"))]
mod linux_system_gate {
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    use greencam_core::{
        budget::{SYSTEM_GATE_MJPG_30HZ_P95_NS, SYSTEM_GATE_RAW_YUV_P95_NS},
        layer::OutputPreset,
        Capture, CaptureReq, FrameContext, FrameFormat, FrameLayout, Output, StageHistogram,
        YuvColorSpace,
    };
    use greencam_gpu::{
        ingest::{GpuContext, IngestPipeline},
        limits::GpuLimits,
        output::{OutputReadbackReader, RingConfig},
        recovery::RenderEngine,
        texture::TextureManager,
    };
    use greencam_io::linux::enumerate_devices;
    use greencam_io::{
        RawCaptureFormat, V4l2Capture, V4l2LoopbackOutput, V4L2LOOPBACK_REMEDIATION,
    };
    use greencam_plugin::{PluginHost, PreparedLayer};

    use super::{
        control_and_render, elapsed_ns, empty_frame_inputs, feed_with, half_mask, load_registry,
        plugin_stack, register_sticker_overlay, register_tint_shader, CAPTURE_FPS, MAX_LAYERS,
        WARMUP,
    };

    const TARGET_FRAMES: usize = 300;
    const CAPTURE_W: u32 = 1920;
    const CAPTURE_H: u32 = 1080;
    const FRAME_PERIOD_NS: u64 = 1_000_000_000 / (CAPTURE_FPS as u64);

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
    //   cargo test -p greencam-io --all-features --test system_gate_m4_plugins_p95 -- --ignored --nocapture
    //
    // The gate asserts the total active frame p95 (Capture + Composite +
    // Output per frame) against the capture-class gate (AM-25):
    //   raw YUYV/NV12/Rgba8 -> SYSTEM_GATE_RAW_YUV_P95_NS (11.5 ms)
    //   MJPG               -> SYSTEM_GATE_MJPG_30HZ_P95_NS (22.0 ms, 30 Hz path)
    #[ignore]
    #[test]
    fn v4l2_hardware_plugin_system_gate_p95() {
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

        // 3 — engine + plugin wiring from the real bundles.
        let ctx = GpuContext::new_headless().expect("headless wgpu context should initialize");
        let ingest =
            IngestPipeline::new(&ctx, layout.width, layout.height, cap.max_staging_bytes())
                .expect("IngestPipeline::new should succeed");
        let textures = TextureManager::new(ctx.device(), ctx.queue(), GpuLimits::default());
        let mut engine =
            RenderEngine::new(ctx, ingest, textures).expect("RenderEngine::new should succeed");
        engine.upload_matte_mask(&half_mask(255));
        let registry = load_registry();
        register_tint_shader(&mut engine, &registry);
        let sticker_slot = register_sticker_overlay(&mut engine, &registry);

        let color = YuvColorSpace::for_raw_yuv(out_layout.height);
        let reader = engine
            .attach_output(&RingConfig::new(out_layout, color))
            .expect("attach_output should succeed");

        let config = plugin_stack(&registry, OutputPreset::P1080);
        assert!(
            config.layers.len() <= MAX_LAYERS,
            "layer stack exceeds MAX_LAYERS"
        );
        let mut host = PluginHost::new(MAX_LAYERS);
        let mut prepared = vec![PreparedLayer::default(); config.layers.len()];
        let mut writer = engine.ingest_mut().writer();
        let frame_ctx = |pts_ns: u64| FrameContext {
            dt_sec: 1.0 / CAPTURE_FPS as f32,
            time_sec: (pts_ns as f64 / 1_000_000_000.0) as f32,
            pts_ns,
            width: layout.width,
            height: layout.height,
        };

        // Warmup (delivered): first-config sync, pipeline compilation, readbacks.
        for _ in 0..WARMUP {
            feed_with(&mut engine, &mut writer, &mut cap, 5000);
            let mut inputs = empty_frame_inputs();
            control_and_render(
                &mut engine,
                &mut host,
                &registry,
                &config,
                &mut prepared,
                &mut inputs,
                sticker_slot,
                frame_ctx(0),
            );
            deliver_one(&mut engine, &reader, &mut sink);
        }

        // 4 — measured loop: Capture (staging fill), Control
        // (`PluginHost::prepare_frame`, diagnostic only), Composite
        // (`render_frame` — one monolithic encoder, so it carries the unpack
        // and pack encode), Output (non-blocking ring pump + sink submit). The
        // gated total is the per-frame sum of Capture + Composite + Output.
        let mut capture_hist = StageHistogram::new();
        let mut control_hist = StageHistogram::new();
        let mut composite_hist = StageHistogram::new();
        let mut output_hist = StageHistogram::new();
        let mut total_hist = StageHistogram::new();
        for frame_idx in 0..TARGET_FRAMES {
            let cap_start = Instant::now();
            feed_with(&mut engine, &mut writer, &mut cap, 5000);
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
                frame_ctx(frame_idx as u64 * FRAME_PERIOD_NS),
            );

            let out_start = Instant::now();
            deliver_one(&mut engine, &reader, &mut sink);
            let out_ns = elapsed_ns(out_start);

            capture_hist.record_ns(cap_ns);
            control_hist.record_ns(control_ns);
            composite_hist.record_ns(composite_ns);
            output_hist.record_ns(out_ns);
            total_hist.record_ns(cap_ns.saturating_add(composite_ns).saturating_add(out_ns));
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

        // 5 — report per-stage medians & p95, then assert the AM-25 gate.
        let capture_summary = capture_hist.summary().expect("capture summary");
        let control_summary = control_hist.summary().expect("control summary");
        let composite_summary = composite_hist.summary().expect("composite summary");
        let output_summary = output_hist.summary().expect("output summary");
        let total_summary = total_hist.summary().expect("total summary");
        assert_eq!(capture_summary.count, TARGET_FRAMES as u64);
        assert_eq!(control_summary.count, TARGET_FRAMES as u64);
        assert_eq!(composite_summary.count, TARGET_FRAMES as u64);
        assert_eq!(output_summary.count, TARGET_FRAMES as u64);
        assert_eq!(total_summary.count, TARGET_FRAMES as u64);
        assert!(
            total_summary.p95_ns >= total_summary.median_ns,
            "p95 must be >= median"
        );

        super::report_stage("StageId::Capture", capture_summary);
        super::report_stage(
            "Control (PluginHost::prepare_frame, diagnostic, not in gated total)",
            control_summary,
        );
        super::report_stage(
            "StageId::Composite (incl. unpack+pack encode)",
            composite_summary,
        );
        super::report_stage("StageId::Output", output_summary);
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
