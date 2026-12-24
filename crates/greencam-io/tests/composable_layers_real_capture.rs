//! Task 10 real-capture integration gate (plan §4 Task 10, `06-roadmap.md` §3):
//! every M2 composable-layer scenario — `passthrough`, `PersonCutout`
//! above/below overlays, `BackgroundOnly`/`ForegroundOnly` filters, batched
//! `SrcOver` overlays — driven through the full capture → ingest → composite
//! path on a headless `MockCapture`, reporting `StageId::Composite` median and
//! p95 per scenario, plus an `#[ignore]` real V4L2 `/dev/videoN` variant
//! (gated `#[cfg(all(target_os = "linux", feature = "backend-linux"))]`) that
//! compiles cleanly under both `--no-default-features` and `--all-features`.
//!
//! Pixel-level ordering semantics were proven in `greencam-gpu` Task 8; this
//! gate proves the single-submitter `RenderEngine` drives every scenario
//! end-to-end with the expected pass/swap structure and timing visibility.

#![deny(unsafe_code)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use greencam_core::{
    layer::{
        BlendMode, LayerInstance, LayerKind, LayerScope, OutputPreset, ParamValue, PassScale,
        PipelineConfig,
    },
    Capture, CaptureReq, FrameFormat, StageHistogram, StageId, StageTimingRing,
};
use greencam_gpu::{
    compositor::{LayerFrameInput, OverlayInstanceInput},
    ingest::{CaptureIngestWriter, GpuContext, IngestPipeline},
    limits::GpuLimits,
    matte::MASK_SIZE,
    recovery::RenderEngine,
    texture::{AssetSource, TextureHandle, TextureManager},
};
use greencam_io::mock::MockCapture;

/// P360 output: 640x360 keeps headless work small and matches the capture
/// dimensions 1:1 (no aspect scaling in the scenario path).
const W: u32 = 640;
const H: u32 = 360;

/// Timed steady-state frames per scenario (median/p95 report window).
const FRAMES: usize = 12;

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

/// 5-layer V4L2 stack (real capture, P1080): PersonCutout + two scoped filters
/// + one batched overlay run.
///
/// Passes: base blit + cutout + 2 filters + 1 batched overlay = 5;
/// swaps: cutout + 2 filters = 3.
#[cfg(all(target_os = "linux", feature = "backend-linux"))]
const V4L2_PASSES: u32 = 5;
#[cfg(all(target_os = "linux", feature = "backend-linux"))]
const V4L2_SWAPS: u32 = 3;

fn elapsed_ns(start: Instant) -> u32 {
    u32::try_from(start.elapsed().as_nanos()).unwrap_or(u32::MAX)
}

fn headless() -> GpuContext {
    GpuContext::new_headless().expect("headless wgpu context should initialize")
}

/// Builds a `RenderEngine` over a 640x360 `MockCapture` with default limits.
fn build_engine() -> (RenderEngine, MockCapture) {
    let ctx = headless();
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

/// 256x256 mask: left half = 255 (person region), 0 elsewhere. Static mock
/// mask — real inference matting lands in M6.
fn half_mask(left: u8) -> [u8; (MASK_SIZE * MASK_SIZE) as usize] {
    let mut mask = [0u8; (MASK_SIZE * MASK_SIZE) as usize];
    for y in 0..MASK_SIZE as usize {
        for x in 0..(MASK_SIZE / 2) as usize {
            mask[y * MASK_SIZE as usize + x] = left;
        }
    }
    mask
}

/// Polls the asset worker until `handle`'s slot is Ready, returning the current
/// (possibly regenerated) handle. Bounded: panics after ~10 s.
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
/// staging slot is free (latest-frame-wins ring). When no slot is writable,
/// re-arms slot mapping (`render_prepare_slots`, which polls the device so
/// pending `map_async` callbacks dispatch) and retries — the M1 ingest
/// pattern; sleeping alone never completes the maps. `attempts` bounds the
/// wait so a stalled device fails loudly instead of hanging.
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

fn config(layers: Vec<LayerInstance>) -> PipelineConfig {
    PipelineConfig {
        layers,
        output_preset: OutputPreset::P360,
        ..Default::default()
    }
}

/// Runs one warmup frame (absorbing first-config sync + pipeline compilation),
/// then `FRAMES` timed frames, asserting the passthrough/pass/swap structure
/// and printing the `StageId::Composite` median & p95 report.
#[allow(clippy::too_many_arguments)]
fn run_scenario(
    engine: &mut RenderEngine,
    capture: &mut MockCapture,
    writer: &mut CaptureIngestWriter,
    name: &str,
    expect_passthrough: bool,
    expect_passes: u32,
    expect_swaps: u32,
    config: &PipelineConfig,
    inputs: &[LayerFrameInput<'static>],
) {
    feed_with(engine, writer, capture, 1000);
    {
        let warmup = engine
            .render_frame(config, inputs)
            .expect("warmup frame should render");
        assert_eq!(
            warmup.passthrough, expect_passthrough,
            "{name}: warmup passthrough"
        );
    }

    let ring = StageTimingRing::new();
    for _ in 0..FRAMES {
        feed_with(engine, writer, capture, 1000);
        let start = Instant::now();
        let frame = engine
            .render_frame(config, inputs)
            .expect("scenario frame should render");
        ring.push(elapsed_ns(start));
        assert_eq!(
            frame.passthrough, expect_passthrough,
            "{name}: passthrough flag"
        );
        assert_eq!(
            frame.render_passes_executed, expect_passes,
            "{name}: render passes executed"
        );
        assert_eq!(
            frame.ping_pong_swaps, expect_swaps,
            "{name}: ping-pong swaps"
        );
    }

    let mut histograms = [const { StageHistogram::new() }; StageId::COUNT];
    assert_eq!(
        ring.drain_into(&mut histograms[StageId::Composite.index()]),
        FRAMES
    );
    let summary = histograms[StageId::Composite.index()]
        .summary()
        .expect("composite histogram summary should exist");
    assert_eq!(summary.count, FRAMES as u64);
    assert!(
        summary.p95_ns >= summary.median_ns,
        "{name}: p95 must be >= median"
    );
    eprintln!(
        "{name} — StageId::Composite (n={}): median={} ns ({:.3} ms), p95={} ns ({:.3} ms)",
        summary.count,
        summary.median_ns,
        f64::from(summary.median_ns) / 1_000_000.0,
        summary.p95_ns,
        f64::from(summary.p95_ns) / 1_000_000.0,
    );
}

/// `passthrough`: zero enabled layers → zero-pass passthrough, still timed.
#[test]
fn headless_passthrough_is_zero_pass() {
    let (mut engine, mut capture) = build_engine();
    let mut writer = engine.ingest_mut().writer();
    let config = config(Vec::new());
    let inputs: Vec<LayerFrameInput<'static>> = Vec::new();
    run_scenario(
        &mut engine,
        &mut capture,
        &mut writer,
        "passthrough (0 layers)",
        true,
        0,
        0,
        &config,
        &inputs,
    );
}

/// `PersonCutout` above/below overlays: the overlay position in the free-order
/// stack changes the composite structure (below: overlay run before the cutout
/// swap; above: overlay batch after it), both exactly 3 passes / 1 swap.
#[test]
fn headless_person_cutout_overlay_below_and_above() {
    let (mut engine, mut capture) = build_engine();
    let mut writer = engine.ingest_mut().writer();
    engine.upload_matte_mask(&half_mask(255));
    let slot = register_png_overlay(&mut engine);

    let below = config(vec![overlay_layer(1), layer(2, LayerKind::PersonCutout)]);
    let below_inputs = vec![rt_overlay(1, slot), rt(2)];
    run_scenario(
        &mut engine,
        &mut capture,
        &mut writer,
        "overlay below PersonCutout",
        false,
        3,
        1,
        &below,
        &below_inputs,
    );

    let above = config(vec![layer(1, LayerKind::PersonCutout), overlay_layer(2)]);
    let above_inputs = vec![rt(1), rt_overlay(2, slot)];
    run_scenario(
        &mut engine,
        &mut capture,
        &mut writer,
        "overlay above PersonCutout",
        false,
        3,
        1,
        &above,
        &above_inputs,
    );
}

/// `BackgroundOnly` / `ForegroundOnly` filters: each scoped filter is one
/// pass + one swap; the scoped layers also force the demand-driven matte.
#[test]
fn headless_background_and_foreground_scope_filters() {
    let (mut engine, mut capture) = build_engine();
    let mut writer = engine.ingest_mut().writer();
    engine.upload_matte_mask(&half_mask(255));
    let config = config(vec![
        filter_layer(1, LayerScope::BackgroundOnly, 0.1),
        filter_layer(2, LayerScope::ForegroundOnly, 0.1),
    ]);
    let inputs = vec![rt(1), rt(2)];
    run_scenario(
        &mut engine,
        &mut capture,
        &mut writer,
        "BackgroundOnly + ForegroundOnly filters",
        false,
        3,
        2,
        &config,
        &inputs,
    );
}

/// Batched overlays: 4 consecutive `SrcOver` overlays on one asset execute in
/// a single batched pass on the active target — zero ping-pong swaps.
#[test]
fn headless_four_src_over_overlays_batch_into_one_pass() {
    let (mut engine, mut capture) = build_engine();
    let mut writer = engine.ingest_mut().writer();
    let slot = register_png_overlay(&mut engine);
    let config = config(vec![
        overlay_layer(1),
        overlay_layer(2),
        overlay_layer(3),
        overlay_layer(4),
    ]);
    let inputs = vec![
        rt_overlay(1, slot),
        rt_overlay(2, slot),
        rt_overlay(3, slot),
        rt_overlay(4, slot),
    ];
    run_scenario(
        &mut engine,
        &mut capture,
        &mut writer,
        "4 batched SrcOver overlays",
        false,
        2,
        0,
        &config,
        &inputs,
    );
}

#[cfg(all(target_os = "linux", feature = "backend-linux"))]
mod linux_real_capture {
    use std::time::Instant;

    use greencam_core::{
        layer::{
            BlendMode, LayerInstance, LayerKind, LayerScope, OutputPreset, ParamValue, PassScale,
            PipelineConfig,
        },
        Capture, CaptureReq, FrameFormat, StageHistogram, StageId, StageTimingRing,
    };
    use greencam_gpu::{
        compositor::{LayerFrameInput, OverlayInstanceInput},
        ingest::{GpuContext, IngestPipeline},
        limits::GpuLimits,
        recovery::RenderEngine,
        texture::TextureManager,
    };
    use greencam_io::linux::enumerate_devices;
    use greencam_io::V4l2Capture;

    use super::{elapsed_ns, feed_with, half_mask, register_png_overlay, V4L2_PASSES, V4L2_SWAPS};

    // Setup: attach a 1080p60 USB/UVC webcam on /dev/videoN with the user in
    // the `video` group, or create a virtual capture device first:
    //   sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1
    // then run:
    //   cargo test -p greencam-io --all-features --test composable_layers_real_capture -- --ignored --nocapture
    #[ignore]
    #[test]
    fn v4l2_real_capture_composite_median_and_p95() {
        const TARGET_FRAMES: usize = 300;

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
                width: 1920,
                height: 1080,
                fps: 60,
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

        let ctx = GpuContext::new_headless().expect("headless wgpu context should initialize");
        let ingest =
            IngestPipeline::new(&ctx, layout.width, layout.height, cap.max_staging_bytes())
                .expect("IngestPipeline::new should succeed");
        let textures = TextureManager::new(ctx.device(), ctx.queue(), GpuLimits::default());
        let mut engine =
            RenderEngine::new(ctx, ingest, textures).expect("RenderEngine::new should succeed");

        // Static mock matte mask until M6 (roadmap: "verified with static/mock
        // mask until M6"); embedded PNG overlay asset.
        engine.upload_matte_mask(&half_mask(255));
        let slot = register_png_overlay(&mut engine);

        // 5-layer stack at 1080p; P1080 matches the capture aspect 1:1.
        let config = PipelineConfig {
            layers: vec![
                LayerInstance {
                    instance_id: 1,
                    plugin_id: String::new(),
                    kind: LayerKind::PersonCutout,
                    enabled: true,
                    scope: LayerScope::default(),
                    opacity: 1.0,
                    blend: BlendMode::default(),
                    scale: PassScale::default(),
                    requires: Vec::new(),
                    params: Vec::new(),
                },
                LayerInstance {
                    instance_id: 2,
                    plugin_id: String::new(),
                    kind: LayerKind::Filter,
                    enabled: true,
                    scope: LayerScope::All,
                    opacity: 1.0,
                    blend: BlendMode::default(),
                    scale: PassScale::default(),
                    requires: Vec::new(),
                    params: vec![("exposure".to_owned(), ParamValue::Slider(0.1))],
                },
                LayerInstance {
                    instance_id: 3,
                    plugin_id: String::new(),
                    kind: LayerKind::Filter,
                    enabled: true,
                    scope: LayerScope::BackgroundOnly,
                    opacity: 1.0,
                    blend: BlendMode::default(),
                    scale: PassScale::default(),
                    requires: Vec::new(),
                    params: vec![("exposure".to_owned(), ParamValue::Slider(0.1))],
                },
                LayerInstance {
                    instance_id: 4,
                    plugin_id: String::new(),
                    kind: LayerKind::Overlay,
                    enabled: true,
                    scope: LayerScope::default(),
                    opacity: 1.0,
                    blend: BlendMode::SrcOver,
                    scale: PassScale::default(),
                    requires: Vec::new(),
                    params: Vec::new(),
                },
                LayerInstance {
                    instance_id: 5,
                    plugin_id: String::new(),
                    kind: LayerKind::Overlay,
                    enabled: true,
                    scope: LayerScope::default(),
                    opacity: 1.0,
                    blend: BlendMode::SrcOver,
                    scale: PassScale::default(),
                    requires: Vec::new(),
                    params: Vec::new(),
                },
            ],
            output_preset: OutputPreset::P1080,
            ..Default::default()
        };
        let inputs = vec![
            LayerFrameInput {
                instance_id: 1,
                active: true,
                uniform_bytes: &[],
                overlay: None,
                filter_asset: None,
            },
            LayerFrameInput {
                instance_id: 2,
                active: true,
                uniform_bytes: &[],
                overlay: None,
                filter_asset: None,
            },
            LayerFrameInput {
                instance_id: 3,
                active: true,
                uniform_bytes: &[],
                overlay: None,
                filter_asset: None,
            },
            LayerFrameInput {
                instance_id: 4,
                active: true,
                uniform_bytes: &[],
                overlay: Some(OverlayInstanceInput {
                    asset: slot,
                    array_slice: 0,
                    rect: [0.0, 0.0, 1.0, 1.0],
                    uv_rect: [0.0, 0.0, 1.0, 1.0],
                    opacity: 1.0,
                }),
                filter_asset: None,
            },
            LayerFrameInput {
                instance_id: 5,
                active: true,
                uniform_bytes: &[],
                overlay: Some(OverlayInstanceInput {
                    asset: slot,
                    array_slice: 0,
                    rect: [0.0, 0.0, 1.0, 1.0],
                    uv_rect: [0.0, 0.0, 1.0, 1.0],
                    opacity: 1.0,
                }),
                filter_asset: None,
            },
        ];

        let mut writer = engine.ingest_mut().writer();
        let ring = StageTimingRing::new();
        let mut rendered = 0usize;
        while rendered < TARGET_FRAMES {
            // Retry until a frame is queued and a writable staging slot is
            // free (latest-frame-wins; 60 fps → ~16 ms per frame).
            feed_with(&mut engine, &mut writer, &mut cap, 5000);

            let start = Instant::now();
            let frame = engine
                .render_frame(&config, &inputs)
                .expect("real-capture frame should render");
            ring.push(elapsed_ns(start));
            assert_eq!(
                frame.render_passes_executed, V4L2_PASSES,
                "real-capture frame pass count"
            );
            assert_eq!(
                frame.ping_pong_swaps, V4L2_SWAPS,
                "real-capture frame swaps"
            );
            assert!(
                !frame.passthrough,
                "real-capture 5-layer frame is not passthrough"
            );
            rendered += 1;
        }

        let mut histograms = [const { StageHistogram::new() }; StageId::COUNT];
        assert_eq!(
            ring.drain_into(&mut histograms[StageId::Composite.index()]),
            TARGET_FRAMES
        );
        let summary = histograms[StageId::Composite.index()]
            .summary()
            .expect("composite histogram summary should exist");
        assert_eq!(summary.count, TARGET_FRAMES as u64);
        assert!(summary.p95_ns >= summary.median_ns);
        eprintln!(
            "StageId::Composite (n={}): median={} ns ({:.3} ms), p95={} ns ({:.3} ms)",
            summary.count,
            summary.median_ns,
            f64::from(summary.median_ns) / 1_000_000.0,
            summary.p95_ns,
            f64::from(summary.p95_ns) / 1_000_000.0,
        );

        cap.close();
    }
}
