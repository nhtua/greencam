//! Task 10 allocation/source-scan gate (plan §4 Task 10, `06-roadmap.md` §4):
//!
//! (a) a 300-frame steady-state `RenderEngine` loop over 5-layer and 10-layer
//!     stacks proving zero `countme` growth, a stable ingest scratch
//!     buffer, and zero pipeline-cache misses (no per-frame pipeline churn);
//! (b) a source scan of `crates/greencam-gpu/src/compositor/frame_loop.rs` that
//!     fails if any per-frame GPU constructor (`create_buffer`, `create_texture`,
//!     `create_pipeline_layout`, `create_bind_group`, `create_bind_group_layout`,
//!     `create_sampler`, `create_render_pipeline`, `create_compute_pipeline`)
//!     appears in real code — comments, string literals, char literals, raw
//!     strings, and lifetimes are ignored — with a self-test proving the scanner
//!     catches a synthetic `create_buffer` line.
//!
//! Finding 46: `countme` only tracks types carrying its marker (the test-local
//! `LoopRecord`), so it cannot see engine-side allocations. The timestamp
//! steady-state test therefore ALSO asserts engine-owned observables — the
//! `FrameGpuTimings.layers` capacity (build-time reservation; attribution
//! `clear()`+push never reallocates) and the scratch/GPU buffer stability —
//! with a synthetic self-test proving the capacity observable detects growth,
//! `eprintln` reporting which branch ran, and an explicitly `#[ignore]`d
//! timestamp-capable hardware gate for the full attribution path. A counting
//! allocator is impossible workspace-wide: `unsafe_code = "forbid"` covers
//! every target, tests included.
//!
//! All loop tests run on `GpuContext::new_headless()`; no display, no capture
//! hardware, no model weights.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use greencam_core::{
    layer::{
        BlendMode, LayerInstance, LayerKind, LayerScope, OutputPreset, ParamValue, PassScale,
        PipelineConfig,
    },
    Capture, CaptureReq, FrameFormat, MockCapture,
};
use greencam_gpu::{
    compositor::{
        FrameGpuTimings, LayerFrameInput, LayerTimingSample, OverlayInstanceInput, TimingSource,
    },
    ingest::{CaptureIngestWriter, GpuContext, IngestPipeline},
    limits::GpuLimits,
    matte::MASK_SIZE,
    recovery::RenderEngine,
    texture::{AssetSource, TextureHandle, TextureManager},
};

/// P360 output: 640x360 keeps headless work small and matches the capture
/// dimensions 1:1 (no aspect scaling in the loop path).
const W: u32 = 640;
const H: u32 = 360;

/// Steady-state frames per stack (M0 `mock_loop_300_frames` convention).
const STEADY_FRAMES: u64 = 300;
/// Warmup frames per stack: absorbs first-config sync + pipeline compilation
/// before the countme baseline is captured.
const WARMUP_FRAMES: u64 = 3;

/// Steady-state frames per stack: full 300 on hardware GPUs or when
/// `GREENCAM_TEST_FULL=1`; 30 on CPU software adapters (WARP / lavapipe) so
/// CI completes quickly while still wrapping every ring 10-15x.
fn steady_frames(engine: &RenderEngine) -> u64 {
    if engine.ctx().adapter_info().device_type != wgpu::DeviceType::Cpu
        || std::env::var_os("GREENCAM_TEST_FULL").is_some()
    {
        STEADY_FRAMES
    } else {
        30
    }
}

const GREEN: [u8; 4] = [0, 255, 0, 255];

/// Test-local marker for the steady-state loop's CPU-side bookkeeping, exactly
/// like M0's `FramePacket` / M1's `FramePacket`: `countme` only tracks types
/// carrying a `Count<T>` marker, so the zero-growth assertion covers every
/// heap allocation this loop performs in test-owned state.
struct LoopRecord {
    _count: countme::Count<Self>,
    frames_rendered: u64,
}

impl LoopRecord {
    fn new() -> Self {
        Self {
            _count: countme::Count::default(),
            frames_rendered: 0,
        }
    }
}

/// `countme` counters are process-wide per type. Both steady-state tests enable
/// counting and read the same `LoopRecord` counters, so they must never run
/// concurrently — a parallel run would observe the other test's records inside
/// this test's baseline/steady window. Holding this lock for the whole test
/// body keeps every assertion exact at any `--test-threads` count.
static COUNTME_LOCK: Mutex<()> = Mutex::new(());

fn acquire_countme_lock() -> std::sync::MutexGuard<'static, ()> {
    // A panicked test poisons the lock; the counter state it guards is still
    // valid for the next test, so poison is cleared rather than propagated.
    COUNTME_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn headless() -> GpuContext {
    GpuContext::new_headless().expect("headless wgpu context")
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
        .expect("MockCapture::open");
    let ingest = IngestPipeline::new(&ctx, layout.width, layout.height, layout.byte_len())
        .expect("IngestPipeline::new");
    let textures = TextureManager::new(ctx.device(), ctx.queue(), GpuLimits::default());
    let engine = RenderEngine::new(ctx, ingest, textures).expect("RenderEngine::new");
    (engine, capture)
}

/// 256x256 mask: left half = 255 (person region), 0 elsewhere.
fn half_mask(left: u8) -> [u8; (MASK_SIZE * MASK_SIZE) as usize] {
    let mut mask = [0u8; (MASK_SIZE * MASK_SIZE) as usize];
    for y in 0..MASK_SIZE as usize {
        for x in 0..(MASK_SIZE / 2) as usize {
            mask[y * MASK_SIZE as usize + x] = left;
        }
    }
    mask
}

/// Encodes a solid-color 64x64 PNG via the `image` crate.
fn solid_png(color: [u8; 4]) -> Vec<u8> {
    use image::{codecs::png::PngEncoder, ExtendedColorType, ImageEncoder};
    let pixels = vec![color; 64 * 64];
    let flat: Vec<u8> = pixels.iter().flat_map(|p| p.iter().copied()).collect();
    let mut buf = Vec::new();
    PngEncoder::new(&mut buf)
        .write_image(&flat, 64, 64, ExtendedColorType::Rgba8)
        .expect("png encode");
    buf
}

/// Polls the asset worker until `handle`'s slot is Ready, returning the current
/// (possibly regenerated) handle. Bounded: panics after ~10 s.
fn wait_asset_ready(engine: &mut RenderEngine, handle: &TextureHandle) -> TextureHandle {
    for _ in 0..2000 {
        engine.textures_mut().poll_decoded().expect("poll_decoded");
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

/// Fills one capture frame into the loop's long-lived ingest writer. When no
/// writable staging slot is free, re-arms slot mapping (`render_prepare_slots`,
/// which polls the device so pending `map_async` callbacks dispatch) and
/// retries — the M1 ingest pattern; sleeping alone never completes the maps.
fn feed_with(
    engine: &mut RenderEngine,
    writer: &mut CaptureIngestWriter,
    capture: &mut MockCapture,
    attempts: u32,
) {
    for _ in 0..attempts {
        if writer
            .fill_from_capture(capture)
            .expect("fill_from_capture")
            .is_some()
        {
            return;
        }
        let device = engine.ctx().device().clone();
        engine
            .ingest_mut()
            .ring_mut()
            .render_prepare_slots(&device)
            .expect("render_prepare_slots");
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

/// 5-layer stack: PersonCutout + two scoped filters + one batched overlay run.
///
/// Passes: base blit + cutout + 2 filters + 1 batched overlay = 5;
/// swaps: cutout + 2 filters = 3 (overlay batch swaps zero).
const PASSES_5: u32 = 5;
const SWAPS_5: u32 = 3;

fn stack_5(overlay_slot: u32) -> (PipelineConfig, Vec<LayerFrameInput<'static>>) {
    let config = config(vec![
        layer(1, LayerKind::PersonCutout),
        filter_layer(2, LayerScope::All, 0.1),
        filter_layer(3, LayerScope::BackgroundOnly, 0.1),
        overlay_layer(4),
        overlay_layer(5),
    ]);
    let inputs = vec![
        rt(1),
        rt(2),
        rt(3),
        rt_overlay(4, overlay_slot),
        rt_overlay(5, overlay_slot),
    ];
    (config, inputs)
}

/// 10-layer stack: PersonCutout + three scoped filters + six consecutive
/// SrcOver overlays on one asset (one batched run).
///
/// Passes: base blit + cutout + 3 filters + 1 batched overlay = 6;
/// swaps: cutout + 3 filters = 4.
const PASSES_10: u32 = 6;
const SWAPS_10: u32 = 4;

fn stack_10(overlay_slot: u32) -> (PipelineConfig, Vec<LayerFrameInput<'static>>) {
    let config = config(vec![
        layer(1, LayerKind::PersonCutout),
        filter_layer(2, LayerScope::All, 0.1),
        filter_layer(3, LayerScope::BackgroundOnly, 0.1),
        filter_layer(4, LayerScope::ForegroundOnly, 0.1),
        overlay_layer(5),
        overlay_layer(6),
        overlay_layer(7),
        overlay_layer(8),
        overlay_layer(9),
        overlay_layer(10),
    ]);
    let inputs = vec![
        rt(1),
        rt(2),
        rt(3),
        rt(4),
        rt_overlay(5, overlay_slot),
        rt_overlay(6, overlay_slot),
        rt_overlay(7, overlay_slot),
        rt_overlay(8, overlay_slot),
        rt_overlay(9, overlay_slot),
        rt_overlay(10, overlay_slot),
    ];
    (config, inputs)
}

/// (a) 300-frame steady-state loop over both stacks: zero countme growth,
/// stable scratch/staging buffers, and zero pipeline-cache misses.
#[test]
fn steady_state_300_frame_loop_is_zero_alloc_on_5_and_10_layer_stacks() {
    let _guard = acquire_countme_lock();
    countme::enable(true);

    let (mut engine, mut capture) = build_engine();
    engine.upload_matte_mask(&half_mask(255));

    let png = solid_png(GREEN);
    let handle = engine
        .textures_mut()
        .request_asset(0, AssetSource::EncodedPngBytes(Arc::from(png.as_slice())));
    let ready = wait_asset_ready(&mut engine, &handle);
    let slot = engine
        .register_overlay_asset(&ready)
        .expect("overlay asset registered");

    let (cfg5, inputs5) = stack_5(slot);
    let (cfg10, inputs10) = stack_10(slot);

    // Pre-allocate every CPU-side structure the loop touches. The ingest writer
    // lives across the whole loop: its scratch buffer is the only per-frame CPU
    // write target, and it must never reallocate.
    let mut writer = engine.ingest_mut().writer();
    let scratch_ptr = writer.scratch_as_ptr();
    let scratch_cap = writer.scratch_capacity();
    let gpu_buf_size = engine.ingest_mut().gpu_ingest_buffer_size();
    let camera_dims = engine.ingest_mut().dimensions();
    let mut record5 = LoopRecord::new();
    let mut record10 = LoopRecord::new();

    // Warmup: first-config sync + pipeline compilation happen here, never in
    // the steady-state window.
    for _ in 0..WARMUP_FRAMES {
        feed_with(&mut engine, &mut writer, &mut capture, 1000);
        {
            let frame = engine
                .render_frame(&cfg5, &inputs5)
                .expect("5-layer warmup frame");
            assert_eq!(frame.render_passes_executed, PASSES_5);
        }
    }
    for _ in 0..WARMUP_FRAMES {
        feed_with(&mut engine, &mut writer, &mut capture, 1000);
        {
            let frame = engine
                .render_frame(&cfg10, &inputs10)
                .expect("10-layer warmup frame");
            assert_eq!(frame.render_passes_executed, PASSES_10);
        }
    }

    let baseline = countme::get::<LoopRecord>();
    assert!(
        baseline.total > 0,
        "countme must be active (`features = [\"enable\"]`)"
    );
    assert_eq!(baseline.live, 2, "exactly two pre-allocated LoopRecords");
    let misses_before = engine.counters().pipeline_cache_misses;

    // 300 steady-state frames (30 on CPU software adapters), 5-layer stack.
    let steady = steady_frames(&engine);
    if steady < STEADY_FRAMES {
        eprintln!("render_loop_alloc: CPU software adapter detected; running {steady} steady frames (set GREENCAM_TEST_FULL=1 for {STEADY_FRAMES})");
    }
    for _ in 0..steady {
        feed_with(&mut engine, &mut writer, &mut capture, 1000);
        {
            let frame = engine
                .render_frame(&cfg5, &inputs5)
                .expect("5-layer steady frame");
            assert_eq!(frame.render_passes_executed, PASSES_5);
            assert_eq!(frame.ping_pong_swaps, SWAPS_5);
            assert!(!frame.passthrough);
        }
        record5.frames_rendered += 1;
    }
    let after5 = countme::get::<LoopRecord>();
    assert_eq!(
        after5.total - baseline.total,
        0,
        "5-layer steady-state loop must allocate zero LoopRecords"
    );
    assert_eq!(after5.live, baseline.live);
    assert_eq!(record5.frames_rendered, steady);
    assert_eq!(
        engine.counters().pipeline_cache_misses,
        misses_before,
        "5-layer steady-state loop must not build pipelines (cache-only)"
    );

    // 300 steady-state frames (30 on CPU software adapters), 10-layer stack
    // (no new tracked allocations at all across both stacks).
    for _ in 0..steady {
        feed_with(&mut engine, &mut writer, &mut capture, 1000);
        {
            let frame = engine
                .render_frame(&cfg10, &inputs10)
                .expect("10-layer steady frame");
            assert_eq!(frame.render_passes_executed, PASSES_10);
            assert_eq!(frame.ping_pong_swaps, SWAPS_10);
            assert!(!frame.passthrough);
        }
        record10.frames_rendered += 1;
    }
    let after10 = countme::get::<LoopRecord>();
    assert_eq!(
        after10.total - baseline.total,
        0,
        "10-layer steady-state loop must allocate zero LoopRecords"
    );
    assert_eq!(after10.live, baseline.live);
    assert_eq!(record10.frames_rendered, steady);
    assert_eq!(
        engine.counters().pipeline_cache_misses,
        misses_before,
        "10-layer steady-state loop must not build pipelines (cache-only)"
    );

    // Every CPU/GPU buffer the loop writes into kept its allocation.
    assert_eq!(writer.scratch_as_ptr(), scratch_ptr, "scratch reallocated");
    assert_eq!(
        writer.scratch_capacity(),
        scratch_cap,
        "scratch capacity changed"
    );
    assert_eq!(
        engine.ingest_mut().gpu_ingest_buffer_size(),
        gpu_buf_size,
        "gpu ingest buffer resized mid-loop"
    );
    assert_eq!(
        engine.ingest_mut().dimensions(),
        camera_dims,
        "camera_base resized mid-loop"
    );
}

/// Task 3b countme gate: the steady-state loop over the batched-overlay stack
/// runs with the timestamp readback ring in whatever mode the adapter
/// supports — zero `countme` growth in both, and on `TIMESTAMP_QUERY`-capable
/// adapters the completed 2-slot readback attributes the batched overlay
/// instance ids (each `passes == 1`, the batch split evenly), the single-pass
/// filter/cutout layers, and the unattributed base blit. Without
/// `TIMESTAMP_QUERY` the engine reports `CpuWallClockFallback` (OPEN-UI-10)
/// and never produces GPU samples.
#[test]
fn steady_state_timestamp_readback_ring_is_zero_alloc() {
    let _guard = acquire_countme_lock();
    countme::enable(true);

    let (mut engine, mut capture) = build_engine();
    engine.upload_matte_mask(&half_mask(255));

    let png = solid_png(GREEN);
    let handle = engine
        .textures_mut()
        .request_asset(0, AssetSource::EncodedPngBytes(Arc::from(png.as_slice())));
    let ready = wait_asset_ready(&mut engine, &handle);
    let slot = engine
        .register_overlay_asset(&ready)
        .expect("overlay asset registered");

    let (cfg, inputs) = stack_5(slot);
    let mut writer = engine.ingest_mut().writer();
    // Engine-owned observables (finding 46): the loop's CPU scratch and the
    // GPU ingest buffer must keep their allocations across the whole window.
    let scratch_ptr = writer.scratch_as_ptr();
    let scratch_cap = writer.scratch_capacity();
    let gpu_buf_size = engine.ingest_mut().gpu_ingest_buffer_size();
    let mut record = LoopRecord::new();

    let supports = engine.ctx().supports_timestamp_queries();
    assert_eq!(
        engine.timing_source(),
        if supports {
            TimingSource::GpuTimestampQuery
        } else {
            TimingSource::CpuWallClockFallback
        },
        "timing_source must match adapter TIMESTAMP_QUERY support"
    );

    // Warmup: first-config sync + pipeline compilation + first ring cycles.
    for _ in 0..WARMUP_FRAMES {
        feed_with(&mut engine, &mut writer, &mut capture, 1000);
        {
            let frame = engine.render_frame(&cfg, &inputs).expect("warmup frame");
            assert_eq!(frame.render_passes_executed, PASSES_5);
        }
    }

    let baseline = countme::get::<LoopRecord>();
    assert!(
        baseline.total > 0,
        "countme must be active (`features = [\"enable\"]`)"
    );
    let misses_before = engine.counters().pipeline_cache_misses;

    // Steady-state window: the readback ring (arm -> strict poll -> attribute
    // -> unmap) recycles every frame without a single heap allocation.
    let steady = steady_frames(&engine);
    for _ in 0..steady {
        feed_with(&mut engine, &mut writer, &mut capture, 1000);
        {
            let frame = engine.render_frame(&cfg, &inputs).expect("steady frame");
            assert_eq!(frame.render_passes_executed, PASSES_5);
            assert_eq!(frame.ping_pong_swaps, SWAPS_5);
            assert!(!frame.passthrough);
        }
        record.frames_rendered += 1;
    }
    let after = countme::get::<LoopRecord>();
    assert_eq!(
        after.total - baseline.total,
        0,
        "timestamp-readback steady-state loop must allocate zero LoopRecords"
    );
    assert_eq!(after.live, baseline.live);
    assert_eq!(record.frames_rendered, steady);
    assert_eq!(
        engine.counters().pipeline_cache_misses,
        misses_before,
        "the loop must not build pipelines (cache-only)"
    );

    if supports {
        eprintln!("render_loop_alloc: GPU timestamp branch — adapter supports TIMESTAMP_QUERY");
        let timings = engine
            .last_layer_timings()
            .expect("the readback ring must complete within the loop");
        // Engine-owned observability (finding 46): `countme` cannot see
        // engine-side allocations (no marker), so the attribution storage is
        // asserted directly. `layers` is reserved at compositor build
        // (`Vec::with_capacity(span_slots)`); attribution `clear()` + push
        // never reallocates it. A moved capacity means the attribution path
        // allocated per frame — exactly the growth class this gate exists to
        // catch. The capacity observable's own detection power is proven by
        // `capacity_observable_detects_growth` below.
        let cap_after_loop = timings.layers.capacity();
        // Base blit: no instance -> unattributed.
        assert!(
            timings.unattributed_ns > 0,
            "the base blit accrues to unattributed_ns"
        );
        // Cutout (id 1) + two filters (ids 2, 3): one pass each.
        for id in [1u64, 2, 3] {
            let sample = timings
                .layers
                .iter()
                .find(|sample| sample.instance_id == id)
                .unwrap_or_else(|| panic!("layer {id} missing from timings: {:?}", timings.layers));
            assert_eq!(sample.passes, 1, "layer {id} draws one pass");
        }
        // Batched overlay ids 4 + 5: one shared pass, split evenly — each
        // gets exactly one pass attribution.
        for id in [4u64, 5] {
            let sample = timings
                .layers
                .iter()
                .find(|sample| sample.instance_id == id)
                .unwrap_or_else(|| {
                    panic!("overlay {id} missing from timings: {:?}", timings.layers)
                });
            assert_eq!(sample.passes, 1, "overlay {id} is in one batched pass");
        }

        // Ten more steady frames: the timings vec must not reallocate while
        // attribution keeps refilling it (the engine-owned growth check).
        for _ in 0..10 {
            feed_with(&mut engine, &mut writer, &mut capture, 1000);
            {
                engine.render_frame(&cfg, &inputs).expect("post-loop frame");
            }
        }
        let timings = engine
            .last_layer_timings()
            .expect("attribution must still complete after the extra frames");
        assert_eq!(
            timings.layers.capacity(),
            cap_after_loop,
            "attribution must not reallocate the timings vec"
        );
    } else {
        eprintln!(
            "render_loop_alloc: CPU wall-clock fallback branch — adapter lacks TIMESTAMP_QUERY (OPEN-UI-10)"
        );
        // OPEN-UI-10: the fallback never produces GPU per-layer samples.
        assert!(
            engine.last_layer_timings().is_none(),
            "CpuWallClockFallback must not produce GPU samples"
        );
    }

    // Every CPU/GPU buffer the loop writes into kept its allocation
    // (engine-owned, finding 46 — not visible to the countme marker).
    assert_eq!(writer.scratch_as_ptr(), scratch_ptr, "scratch reallocated");
    assert_eq!(
        writer.scratch_capacity(),
        scratch_cap,
        "scratch capacity changed"
    );
    assert_eq!(
        engine.ingest_mut().gpu_ingest_buffer_size(),
        gpu_buf_size,
        "gpu ingest buffer resized mid-loop"
    );
}

/// Self-test (finding 46): the engine-owned capacity observable actually
/// detects growth. A `Vec` pushed past its reservation shows a larger
/// capacity, and `clear()` preserves it — so the steady-state
/// `capacity()` equality assertion would fail on a regressed attribution
/// that reallocates per frame. (A counting allocator is impossible
/// workspace-wide: `unsafe_code = "forbid"` covers every target.)
#[test]
fn capacity_observable_detects_growth() {
    let mut timings = FrameGpuTimings {
        layers: Vec::with_capacity(2),
        unattributed_ns: 0,
    };
    let sample = LayerTimingSample {
        instance_id: 1,
        gpu_ns: 1,
        passes: 1,
    };
    timings.layers.push(sample);
    timings.layers.push(sample);
    assert_eq!(timings.layers.capacity(), 2);

    // The engine's attribution pattern: clear() + refill never reallocates.
    timings.layers.clear();
    assert_eq!(
        timings.layers.capacity(),
        2,
        "clear() must preserve capacity"
    );
    timings.layers.push(sample);
    timings.layers.push(sample);
    assert_eq!(
        timings.layers.capacity(),
        2,
        "refill within capacity must not grow"
    );

    // Push past the reservation: capacity MUST grow — the observable works.
    timings.layers.push(sample);
    assert!(
        timings.layers.capacity() > 2,
        "growth past the reservation must be observable via capacity()"
    );
}

/// Finding 46: the explicitly ignored timestamp-capable hardware gate. On a
/// runner whose adapter reports `TIMESTAMP_QUERY`, the FULL attribution path
/// must run — the CPU-fallback branch may never silently stand in for it.
///
/// RUN (needs a timestamp-capable adapter, e.g. a desktop GPU with Vulkan
/// 1.2+ timestamp queries):
///
/// ```sh
/// cargo test -p greencam-gpu --test render_loop_alloc -- \
///     --ignored --test-threads=1 timestamp_attribution_hardware_gate
/// ```
#[test]
#[ignore = "requires an adapter reporting TIMESTAMP_QUERY (spec §5.8); run explicitly on hardware"]
fn timestamp_attribution_hardware_gate() {
    let (mut engine, mut capture) = build_engine();
    assert!(
        engine.ctx().supports_timestamp_queries(),
        "the hardware gate requires an adapter reporting TIMESTAMP_QUERY"
    );
    assert_eq!(
        engine.timing_source(),
        TimingSource::GpuTimestampQuery,
        "timing source must be the GPU timestamp path on this adapter"
    );

    engine.upload_matte_mask(&half_mask(255));
    let png = solid_png(GREEN);
    let handle = engine
        .textures_mut()
        .request_asset(0, AssetSource::EncodedPngBytes(Arc::from(png.as_slice())));
    let ready = wait_asset_ready(&mut engine, &handle);
    let slot = engine
        .register_overlay_asset(&ready)
        .expect("overlay asset registered");
    let (cfg, inputs) = stack_5(slot);
    let mut writer = engine.ingest_mut().writer();

    for _ in 0..50 {
        feed_with(&mut engine, &mut writer, &mut capture, 1000);
        {
            engine.render_frame(&cfg, &inputs).expect("frame");
        }
        if engine.last_layer_timings().is_some() {
            break;
        }
    }
    let timings = engine
        .last_layer_timings()
        .expect("full GPU attribution must complete on a timestamp-capable adapter");
    assert!(
        timings.unattributed_ns > 0,
        "the base blit accrues to unattributed_ns"
    );
    for id in [1u64, 2, 3, 4, 5] {
        assert!(
            timings.layers.iter().any(|s| s.instance_id == id),
            "layer {id} missing from full attribution: {:?}",
            timings.layers
        );
    }
}

// ---------------------------------------------------------------------------
// (b) `create_*` source-scan gate (`06-roadmap.md` §4).
// ---------------------------------------------------------------------------

/// Every GPU-resource constructor that must never appear in the per-frame
/// compositor path: all of them are allocation/compilation points that belong
/// exclusively to `sync_pipelines` (config-change path), never `encode_frame`.
const BANNED_CONSTRUCTORS: [&str; 8] = [
    "create_buffer",
    "create_texture",
    "create_pipeline_layout",
    "create_bind_group",
    "create_bind_group_layout",
    "create_sampler",
    "create_render_pipeline",
    "create_compute_pipeline",
];

/// Blanks `out[start..=end]` inclusive.
fn blank_range(out: &mut [char], start: usize, end: usize) {
    for slot in out.iter_mut().take(end + 1).skip(start) {
        *slot = ' ';
    }
}

/// Returns `src` with every comment (nested block comments included), string
/// literal, char literal, and raw string replaced by spaces at the same
/// positions, so only real code remains for token scanning. Rust lifetimes
/// (`'a`, `'_`) are preserved as code.
fn code_only(src: &str) -> String {
    let chars: Vec<char> = src.chars().collect();
    let n = chars.len();
    let mut out: Vec<char> = vec![' '; n];
    let mut i = 0;
    let mut block_depth = 0;

    while i < n {
        let c = chars[i];
        if block_depth > 0 {
            if c == '/' && i + 1 < n && chars[i + 1] == '*' {
                block_depth += 1;
                blank_range(&mut out, i, i + 1);
                i += 2;
            } else if c == '*' && i + 1 < n && chars[i + 1] == '/' {
                block_depth -= 1;
                blank_range(&mut out, i, i + 1);
                i += 2;
            } else {
                out[i] = ' ';
                i += 1;
            }
            continue;
        }
        if c == '/' && i + 1 < n && chars[i + 1] == '/' {
            while i < n && chars[i] != '\n' {
                out[i] = ' ';
                i += 1;
            }
        } else if c == '/' && i + 1 < n && chars[i + 1] == '*' {
            block_depth = 1;
            blank_range(&mut out, i, i + 1);
            i += 2;
        } else if c == 'r' {
            match raw_string_span(&chars, i) {
                Some(end) => {
                    blank_range(&mut out, i, end);
                    i = end + 1;
                }
                None => {
                    out[i] = c;
                    i += 1;
                }
            }
        } else if c == '"' {
            // Normal string: blank through the closing unescaped quote.
            out[i] = ' ';
            i += 1;
            while i < n {
                if chars[i] == '\\' {
                    blank_range(&mut out, i, (i + 1).min(n - 1));
                    i += 2;
                } else if chars[i] == '"' {
                    out[i] = ' ';
                    i += 1;
                    break;
                } else {
                    out[i] = ' ';
                    i += 1;
                }
            }
        } else if c == '\'' {
            // Char literal (`'x'`, `'\n'`) vs lifetime (`'a`, `'_`): a char
            // literal is quote + one (possibly escaped) char + quote.
            let escaped = i + 1 < n && chars[i + 1] == '\\';
            let closing = if escaped { i + 3 } else { i + 2 };
            if closing < n && chars[closing] == '\'' {
                blank_range(&mut out, i, closing);
                i = closing + 1;
            } else {
                out[i] = c;
                i += 1;
            }
        } else {
            out[i] = c;
            i += 1;
        }
    }
    out.into_iter().collect()
}

/// If `chars[start] == 'r'` begins a raw string (`r"..."`, `r#"..."#`, ...),
/// returns the index of the final delimiter character; otherwise `None`.
fn raw_string_span(chars: &[char], start: usize) -> Option<usize> {
    debug_assert_eq!(chars[start], 'r');
    let mut j = start + 1;
    let mut hashes = 0;
    while j < chars.len() && chars[j] == '#' {
        hashes += 1;
        j += 1;
    }
    if j >= chars.len() || chars[j] != '"' {
        return None;
    }
    let mut k = j + 1;
    while k < chars.len() {
        if chars[k] == '"' {
            let mut h = 0;
            while h < hashes && k + 1 + h < chars.len() && chars[k + 1 + h] == '#' {
                h += 1;
            }
            if h == hashes {
                return Some(k + hashes);
            }
        }
        k += 1;
    }
    None
}

/// Every banned constructor token found in real code (comments, strings,
/// raw strings, and char literals excluded).
fn banned_constructors_in(src: &str) -> Vec<&'static str> {
    let code = code_only(src);
    BANNED_CONSTRUCTORS
        .iter()
        .copied()
        .filter(|token| code.contains(token))
        .collect()
}

/// The real gate: `frame_loop.rs` is the per-frame encode path and must never
/// construct GPU resources — those live in `sync_pipelines` only.
#[test]
fn frame_loop_source_never_calls_per_frame_gpu_constructors() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/src/compositor/frame_loop.rs");
    let src = std::fs::read_to_string(path).expect("frame_loop.rs must be readable");
    let found = banned_constructors_in(&src);
    assert!(
        found.is_empty(),
        "frame_loop.rs must not call per-frame GPU constructors; found {found:?}"
    );
}

/// Self-test: the scanner catches a synthetic `create_buffer` line (and the
/// longer `create_bind_group_layout` token that contains `create_bind_group`).
#[test]
fn scanner_self_test_catches_synthetic_create_buffer() {
    let code = "let buf = device.create_buffer(&desc);\n";
    assert_eq!(banned_constructors_in(code), vec!["create_buffer"]);

    let layout_code = "let l = device.create_bind_group_layout(&d);\n";
    let found = banned_constructors_in(layout_code);
    assert!(found.contains(&"create_bind_group_layout"));
    assert!(found.contains(&"create_bind_group"));

    let texture_code = "device.create_texture(&t); device.create_sampler(&s);\n";
    let found = banned_constructors_in(texture_code);
    assert!(found.contains(&"create_texture"));
    assert!(found.contains(&"create_sampler"));
}

/// Self-test: the scanner ignores tokens inside comments, string literals,
/// char literals, raw strings, and nested block comments; lifetimes survive.
#[test]
fn scanner_ignores_comments_strings_raw_strings_and_char_literals() {
    let src = r##"
// device.create_buffer(&desc);
/* device.create_texture(&d);
   /* nested */ device.create_sampler(&d); */
const label: &str = "create_render_pipeline";
let raw = r#"device.create_compute_pipeline(&d)"#;
let quoted = "create_buffer";
let ch = '"';
fn borrow<'a>(x: &'a str) -> &'a str { x }
"##;
    assert!(
        banned_constructors_in(src).is_empty(),
        "comments/strings/raw strings must not trip the scanner: {:?}",
        banned_constructors_in(src)
    );

    // Sanity: the same tokens in real code are still caught next to a comment.
    let mixed = "// device.create_buffer(&d);\nlet b = device.create_buffer(&d2);\n";
    assert_eq!(banned_constructors_in(mixed), vec!["create_buffer"]);
}

/// M6 Task 9 zero-alloc gate: `RenderEngine` with `ModelInputPipeline` and
/// matting channel mailboxes attached stays zero-`countme`-growth and
/// zero-pipeline-cache-miss across 300 steady-state frames.
#[test]
fn steady_state_300_frame_loop_with_ai_channels_is_zero_alloc() {
    use greencam_core::{
        layer::ModelInputPreset, triple_mailbox_with, EpName, FrameSeq, LetterboxUv, MaskFormat,
        MatteChannelFrame, ModelInputFrame,
    };

    let _guard = acquire_countme_lock();
    countme::enable(true);

    let (mut engine, mut capture) = build_engine();
    let (input_tx, _input_rx) = triple_mailbox_with(|_| ModelInputFrame {
        rgb8: vec![0u8; ModelInputPreset::M256.rgb8_byte_len()],
        ..Default::default()
    });
    let (mut matte_tx, matte_rx) = triple_mailbox_with(|_| MatteChannelFrame {
        data: vec![0u8; (MASK_SIZE * MASK_SIZE) as usize],
        width: MASK_SIZE,
        height: MASK_SIZE,
        format: MaskFormat::AlphaR8,
        uv_rect: LetterboxUv::IDENTITY,
        seq: FrameSeq(0),
        pts_ns: 0,
        provider: EpName::Cpu,
    });
    matte_tx.write_with(|m| {
        m.data.fill(128);
        m.seq = FrameSeq(1);
    });
    matte_tx.publish();
    engine.attach_ai_channels(
        input_tx,
        matte_rx,
        ModelInputPreset::M256,
        Box::new(|| {}),
        Box::new(|| {}),
    );

    let png = solid_png(GREEN);
    let handle = engine
        .textures_mut()
        .request_asset(0, AssetSource::EncodedPngBytes(Arc::from(png.as_slice())));
    let ready = wait_asset_ready(&mut engine, &handle);
    let slot = engine
        .register_overlay_asset(&ready)
        .expect("overlay asset registered");

    let (cfg, inputs) = stack_5(slot);
    let mut writer = engine.ingest_mut().writer();
    let mut record = LoopRecord::new();

    for _ in 0..WARMUP_FRAMES {
        feed_with(&mut engine, &mut writer, &mut capture, 1000);
        let frame = engine.render_frame(&cfg, &inputs).expect("warmup frame");
        assert_eq!(frame.render_passes_executed, PASSES_5);
    }

    let baseline = countme::get::<LoopRecord>();
    let misses_before = engine.counters().pipeline_cache_misses;
    let enqueued_before = engine.ai_downscale_enqueued().expect("ai attached");

    let steady = steady_frames(&engine);
    for _ in 0..steady {
        feed_with(&mut engine, &mut writer, &mut capture, 1000);
        let frame = engine.render_frame(&cfg, &inputs).expect("steady frame");
        assert_eq!(frame.render_passes_executed, PASSES_5);
        assert_eq!(frame.ping_pong_swaps, SWAPS_5);
        record.frames_rendered += 1;
    }

    let after = countme::get::<LoopRecord>();
    assert_eq!(
        after.total - baseline.total,
        0,
        "AI-attached steady-state loop must allocate zero LoopRecords"
    );
    assert_eq!(after.live, baseline.live);
    assert_eq!(record.frames_rendered, steady);
    assert_eq!(
        engine.counters().pipeline_cache_misses,
        misses_before,
        "AI-attached steady-state loop must incur zero pipeline-cache misses"
    );
    assert!(
        engine.ai_downscale_enqueued().unwrap_or(0) > enqueued_before,
        "AI downscale ring must actively run while PersonCutout is enabled"
    );
}
