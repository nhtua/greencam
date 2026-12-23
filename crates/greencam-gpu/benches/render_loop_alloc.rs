//! M2 steady-state render-loop criterion bench (plan §4 Task 11,
//! `06-roadmap.md` §4): measures the 300-frame steady-state single-submitter
//! `RenderEngine` loop on 1920x1080 frames — per-frame time (`StageHistogram`
//! median and p95) plus the `countme` allocation delta — for 5-layer and
//! 10-layer stacks, then criterion output per stack.
//!
//! This is the production loop methodology: one `CommandEncoder` + one
//! `Queue::submit` + one non-blocking `device.poll(PollType::Poll)` per frame
//! (AM-29), so the per-frame number is what the Render Thread actually pays
//! (ingest unpack + matte + composite). The composite benches additionally
//! wait for GPU completion; this bench measures the loop as shipped.
//!
//! Also prints the OPEN-UI-4 texture-budget numbers (resident VRAM of the
//! registered overlay asset vs the per-plugin / process ceilings, and the
//! AM-29 zero-resident-decoded-CPU-bytes invariant) and the CH-10 engine-level
//! pipeline-cache-miss delta across the steady-state window.
//!
//! Runs on `GpuContext::new_headless()` with a headless `MockCapture`;
//! software-adapter numbers are non-gate per `06-roadmap.md` §4.

use std::sync::Arc;
use std::time::{Duration, Instant};

use criterion::{criterion_group, criterion_main, Criterion};
use greencam_core::{
    layer::{
        BlendMode, LayerInstance, LayerKind, LayerScope, OutputPreset, ParamValue, PassScale,
        PipelineConfig,
    },
    Capture, CaptureReq, FrameFormat, MockCapture, StageHistogram,
};
use greencam_gpu::{
    compositor::{LayerFrameInput, OverlayInstanceInput},
    ingest::{CaptureIngestWriter, GpuContext, IngestPipeline},
    limits::GpuLimits,
    matte::MASK_SIZE,
    recovery::RenderEngine,
    texture::{AssetSource, TextureHandle, TextureManager},
};

const WIDTH: u32 = 1920;
const HEIGHT: u32 = 1080;
/// Steady-state frames per stack (M0 `mock_loop_300_frames` convention).
const STEADY_FRAMES: u64 = 300;
/// Warmup frames per stack: absorbs first-config sync + pipeline compilation
/// before the countme baseline and histogram window.
const WARMUP_FRAMES: u64 = 3;

/// Compositor structure of each stack (Task 8 `PASSES_5/10`, `SWAPS_5/10`).
const PASSES_5: u32 = 5;
const SWAPS_5: u32 = 3;
const PASSES_10: u32 = 6;
const SWAPS_10: u32 = 4;

const GREEN: [u8; 4] = [0, 255, 0, 255];

/// Bench-local countme marker: the zero-growth assertion covers every heap
/// allocation this loop performs in bench-owned state (M1 `FramePacket`
/// convention).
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

fn elapsed_ns(start: Instant) -> u32 {
    start.elapsed().as_nanos().min(u128::from(u32::MAX)) as u32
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

/// Polls the asset worker until `handle`'s slot is Ready, returning the
/// current (possibly regenerated) handle. Bounded: panics after ~10 s.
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

/// Fills one capture frame, retrying until a frame is queued and a writable
/// staging slot is free (M1 ingest pattern: re-arm slot mapping, then retry).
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

/// 5-layer stack at P1080: PersonCutout + two scoped filters + two batched
/// `SrcOver` overlays (Task 8 `PASSES_5` / `SWAPS_5`).
fn stack_5(overlay_slot: u32) -> (PipelineConfig, Vec<LayerFrameInput<'static>>) {
    let config = PipelineConfig {
        layers: vec![
            layer(1, LayerKind::PersonCutout),
            filter_layer(2, LayerScope::All, 0.1),
            filter_layer(3, LayerScope::BackgroundOnly, 0.1),
            overlay_layer(4),
            overlay_layer(5),
        ],
        output_preset: OutputPreset::P1080,
        ..Default::default()
    };
    let inputs = vec![
        rt(1),
        rt(2),
        rt(3),
        rt_overlay(4, overlay_slot),
        rt_overlay(5, overlay_slot),
    ];
    (config, inputs)
}

/// 10-layer stack at P1080: PersonCutout + three scoped filters + six
/// consecutive batched `SrcOver` overlays (Task 8 `PASSES_10` / `SWAPS_10`).
fn stack_10(overlay_slot: u32) -> (PipelineConfig, Vec<LayerFrameInput<'static>>) {
    let config = PipelineConfig {
        layers: vec![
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
        ],
        output_preset: OutputPreset::P1080,
        ..Default::default()
    };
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

fn bench_render_loop_alloc(c: &mut Criterion) {
    countme::enable(true);

    let ctx = GpuContext::new_headless().expect("headless wgpu adapter");
    let info = ctx.adapter_info();
    println!(
        "[render_loop_alloc] adapter: {} ({:?})",
        info.name, info.backend
    );

    let mut capture = MockCapture::fixed();
    let layout = capture
        .open(CaptureReq {
            device_id: None,
            width: WIDTH,
            height: HEIGHT,
            fps: 60,
            preferred_formats: vec![FrameFormat::Rgba8Unorm],
            prefer_mjpg: false,
        })
        .expect("MockCapture::open");
    let ingest = IngestPipeline::new(&ctx, layout.width, layout.height, layout.byte_len())
        .expect("IngestPipeline::new");
    let textures = TextureManager::new(ctx.device(), ctx.queue(), GpuLimits::default());
    let mut engine = RenderEngine::new(ctx, ingest, textures).expect("RenderEngine::new");

    engine.upload_matte_mask(&half_mask(255));
    let png = solid_png(GREEN);
    let handle = engine
        .textures_mut()
        .request_asset(0, AssetSource::EncodedPngBytes(Arc::from(png.as_slice())));
    let ready = wait_asset_ready(&mut engine, &handle);
    let slot = engine
        .register_overlay_asset(&ready)
        .expect("overlay asset registered");

    // OPEN-UI-4 texture-budget numbers (printed once, off the hot path).
    let limits = GpuLimits::default();
    let vram = engine.textures().total_vram_bytes();
    println!(
        "[render_loop_alloc] OPEN-UI-4 texture budgets: resident_vram={} B (overlay 64x64 RGBA8) vs per-plugin ceiling {} B ({} MiB) and process ceiling {} B ({} MiB); max_uniform_bytes={}; max_layers={}; max_pipelines={}",
        vram,
        limits.max_texture_bytes_per_plugin,
        limits.max_texture_bytes_per_plugin / (1024 * 1024),
        limits.max_texture_bytes_process,
        limits.max_texture_bytes_process / (1024 * 1024),
        limits.max_uniform_bytes,
        limits.max_layers,
        limits.max_pipelines,
    );
    // AM-29: decoded CPU buffers drop immediately after upload — zero RAM shadow.
    assert_eq!(
        engine.textures().resident_decoded_bytes(),
        0,
        "decoded CPU buffers must be dropped after upload (AM-29)"
    );
    println!(
        "[render_loop_alloc] AM-29 resident_decoded_cpu_bytes={} (zero CPU shadow)",
        engine.textures().resident_decoded_bytes()
    );

    let (cfg5, inputs5) = stack_5(slot);
    let (cfg10, inputs10) = stack_10(slot);

    // Pre-allocate every CPU-side structure the loop touches (M1 convention):
    // the ingest writer's scratch buffer is the only per-frame CPU write target
    // and must never reallocate.
    let mut writer = engine.ingest_mut().writer();
    let scratch_ptr = writer.scratch_as_ptr();
    let scratch_cap = writer.scratch_capacity();
    let gpu_buf_size = engine.ingest_mut().gpu_ingest_buffer_size();
    let camera_dims = engine.ingest_mut().dimensions();
    let mut record5 = LoopRecord::new();
    let mut record10 = LoopRecord::new();

    // Warmup: first-config sync + pipeline compilation happen here, never in
    // the measured window.
    for _ in 0..WARMUP_FRAMES {
        feed_with(&mut engine, &mut writer, &mut capture, 1000);
        let frame = engine
            .render_frame(&cfg5, &inputs5)
            .expect("5-layer warmup frame");
        assert_eq!(frame.render_passes_executed, PASSES_5);
    }
    for _ in 0..WARMUP_FRAMES {
        feed_with(&mut engine, &mut writer, &mut capture, 1000);
        let frame = engine
            .render_frame(&cfg10, &inputs10)
            .expect("10-layer warmup frame");
        assert_eq!(frame.render_passes_executed, PASSES_10);
    }

    let baseline = countme::get::<LoopRecord>();
    assert!(baseline.total > 0, "countme must be active");
    assert_eq!(baseline.live, 2, "exactly two pre-allocated LoopRecords");
    let misses_before = engine.counters().pipeline_cache_misses;

    // 300 steady-state frames, 5-layer stack: per-frame time + allocation delta.
    let mut hist5 = StageHistogram::new();
    for _ in 0..STEADY_FRAMES {
        feed_with(&mut engine, &mut writer, &mut capture, 1000);
        let start = Instant::now();
        let frame = engine
            .render_frame(&cfg5, &inputs5)
            .expect("5-layer steady frame");
        hist5.record_ns(elapsed_ns(start));
        assert_eq!(frame.render_passes_executed, PASSES_5);
        assert_eq!(frame.ping_pong_swaps, SWAPS_5);
        assert!(!frame.passthrough);
        record5.frames_rendered += 1;
    }
    let after5 = countme::get::<LoopRecord>();
    assert_eq!(
        after5.total - baseline.total,
        0,
        "5-layer steady-state loop must allocate zero LoopRecords"
    );
    assert_eq!(record5.frames_rendered, STEADY_FRAMES);
    let sum5 = hist5.summary().expect("5-layer histogram summary");
    println!(
        "[render_loop_alloc] 5-layer steady loop ({} frames): median_ns={} ({:.3} ms), p95_ns={} ({:.3} ms), alloc_delta={}",
        sum5.count,
        sum5.median_ns,
        f64::from(sum5.median_ns) / 1_000_000.0,
        sum5.p95_ns,
        f64::from(sum5.p95_ns) / 1_000_000.0,
        after5.total - baseline.total,
    );

    // 300 steady-state frames, 10-layer stack.
    let mut hist10 = StageHistogram::new();
    for _ in 0..STEADY_FRAMES {
        feed_with(&mut engine, &mut writer, &mut capture, 1000);
        let start = Instant::now();
        let frame = engine
            .render_frame(&cfg10, &inputs10)
            .expect("10-layer steady frame");
        hist10.record_ns(elapsed_ns(start));
        assert_eq!(frame.render_passes_executed, PASSES_10);
        assert_eq!(frame.ping_pong_swaps, SWAPS_10);
        assert!(!frame.passthrough);
        record10.frames_rendered += 1;
    }
    let after10 = countme::get::<LoopRecord>();
    assert_eq!(
        after10.total - baseline.total,
        0,
        "10-layer steady-state loop must allocate zero LoopRecords"
    );
    assert_eq!(record10.frames_rendered, STEADY_FRAMES);
    let sum10 = hist10.summary().expect("10-layer histogram summary");
    println!(
        "[render_loop_alloc] 10-layer steady loop ({} frames): median_ns={} ({:.3} ms), p95_ns={} ({:.3} ms), alloc_delta={}",
        sum10.count,
        sum10.median_ns,
        f64::from(sum10.median_ns) / 1_000_000.0,
        sum10.p95_ns,
        f64::from(sum10.p95_ns) / 1_000_000.0,
        after10.total - baseline.total,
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
    assert_eq!(
        engine.counters().pipeline_cache_misses,
        misses_before,
        "steady-state loop must not build pipelines (cache-only)"
    );
    println!(
        "[render_loop_alloc] invariants: scratch ptr/capacity stable, gpu ingest buffer stable ({} B), camera {}x{} stable, pipeline_cache_misses delta={} (CH-10), frames_rendered={}",
        gpu_buf_size,
        camera_dims.0,
        camera_dims.1,
        engine.counters().pipeline_cache_misses - misses_before,
        engine.counters().frames_rendered,
    );

    // Criterion: steady-state per-frame loop iteration for both stacks.
    let mut group = c.benchmark_group("render_loop_alloc");
    group.bench_function("steady_frame_5layers_1080p", |b| {
        b.iter(|| {
            feed_with(&mut engine, &mut writer, &mut capture, 1000);
            engine
                .render_frame(&cfg5, &inputs5)
                .expect("criterion frame");
        });
    });
    group.bench_function("steady_frame_10layers_1080p", |b| {
        b.iter(|| {
            feed_with(&mut engine, &mut writer, &mut capture, 1000);
            engine
                .render_frame(&cfg10, &inputs10)
                .expect("criterion frame");
        });
    });
    group.finish();
}

criterion_group!(benches, bench_render_loop_alloc);
criterion_main!(benches);
