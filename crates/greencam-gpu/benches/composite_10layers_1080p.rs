//! M2 composite criterion bench — 10-layer 1080p stack (plan §4 Task 11,
//! `06-roadmap.md` §4, `04` §11): measures the free-order composable stack on
//! 1920x1080 frames, prints `StageHistogram` median and p95 alongside the
//! criterion output, and verifies the zero-pass passthrough path (AM-28)
//! costs ~0 ms.
//!
//! Stack composition mirrors the Task 8/10 `composable_layers` /
//! `render_loop_alloc` stacks: M2 Task 8 defers the Background blur chain
//! (AM-28) and `Interactive` layers require a registered plugin shader, so the
//! plan's "bg, filters, cutout, batched overlays, interactive" sketch maps to
//! PersonCutout + three scoped filters + six consecutive batched `SrcOver`
//! overlays — base blit + cutout + 3 filters + 1 batched overlay pass = 6
//! passes, 4 ping-pong swaps.
//!
//! Methodology matches M1 `unpack_1080p`: warmup, then a `StageHistogram`
//! window over fully-completed frames (`Queue::submit` + `PollType::
//! wait_indefinitely`), then criterion. Runs on `GpuContext::new_headless()`;
//! software-adapter numbers are non-gate per `06-roadmap.md` §4.

use std::hint::black_box;
use std::time::Instant;

use criterion::{criterion_group, criterion_main, Criterion};
use greencam_core::{
    layer::{
        BlendMode, LayerInstance, LayerKind, LayerScope, OutputPreset, ParamValue, PassScale,
        PipelineConfig,
    },
    StageHistogram,
};
use greencam_gpu::{
    compositor::{CompositorFrame, LayerCompositor, LayerFrameInput, OverlayInstanceInput},
    create_camera_base_texture,
    ingest::GpuContext,
    matte::{MattePipeline, MASK_SIZE},
};

const WIDTH: u32 = 1920;
const HEIGHT: u32 = 1080;
const WARMUP_FRAMES: usize = 10;
const HIST_FRAMES: usize = 300;

/// Compositor structure of the 10-layer stack (Task 8 `PASSES_10` / `SWAPS_10`).
const PASSES_10: u32 = 6;
const SWAPS_10: u32 = 4;

fn elapsed_ns(start: Instant) -> u32 {
    start.elapsed().as_nanos().min(u128::from(u32::MAX)) as u32
}

/// Deterministic 256x256 person-shaped mask: a centered ellipse, 255 inside.
fn synthetic_mask() -> [u8; (MASK_SIZE * MASK_SIZE) as usize] {
    let mut mask = [0u8; (MASK_SIZE * MASK_SIZE) as usize];
    let cx = MASK_SIZE as f32 / 2.0;
    let cy = MASK_SIZE as f32 / 2.0;
    for y in 0..MASK_SIZE as usize {
        for x in 0..MASK_SIZE as usize {
            let dx = (x as f32 - cx) / (MASK_SIZE as f32 / 4.0);
            let dy = (y as f32 - cy) / (MASK_SIZE as f32 / 3.0);
            if dx * dx + dy * dy <= 1.0 {
                mask[y * MASK_SIZE as usize + x] = 255;
            }
        }
    }
    mask
}

/// Registers a deterministic solid-green 64x64 overlay asset and returns its
/// slot. The bind group owns the `D2Array` view (and the texture), so the
/// local handle may drop.
fn overlay_asset_slot(ctx: &GpuContext, compositor: &mut LayerCompositor<'_>) -> u32 {
    let texture = ctx.device().create_texture(&wgpu::TextureDescriptor {
        label: Some("bench-overlay-asset"),
        size: wgpu::Extent3d {
            width: 64,
            height: 64,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let mut pixels = [0u8; 64 * 64 * 4];
    for px in pixels.chunks_mut(4) {
        px.copy_from_slice(&[0, 255, 0, 255]);
    }
    ctx.queue().write_texture(
        texture.as_image_copy(),
        &pixels,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(256),
            rows_per_image: Some(64),
        },
        wgpu::Extent3d {
            width: 64,
            height: 64,
            depth_or_array_layers: 1,
        },
    );
    let view = texture.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        ..Default::default()
    });
    compositor.register_overlay_asset(&view)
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

/// 10-layer stack at P1080: PersonCutout + three scoped filters + six
/// consecutive `SrcOver` overlays (one batched overlay pass).
fn config_10layers(overlay_slot: u32) -> (PipelineConfig, Vec<LayerFrameInput<'static>>) {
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

/// Encodes one frame into a fresh encoder, submits, and waits for completion
/// (M1 `unpack_1080p` methodology) so the measurement includes GPU execution.
fn render_one<'a>(
    compositor: &'a mut LayerCompositor<'_>,
    ctx: &'a GpuContext,
    camera_base: &'a wgpu::Texture,
    config: &'a PipelineConfig,
    inputs: &[LayerFrameInput<'static>],
) -> CompositorFrame<'a> {
    // Same placement as `RenderEngine::render_frame`: pump the timestamp
    // readback at frame start so the measured loop includes timestamp work.
    compositor.poll_timestamp_readback(ctx.device(), ctx.queue());
    let mut encoder = ctx
        .device()
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("bench-composite-encoder"),
        });
    let frame = compositor.encode_frame(&mut encoder, camera_base, config, inputs);
    ctx.queue().submit([encoder.finish()]);
    let _ = ctx.device().poll(wgpu::PollType::wait_indefinitely());
    black_box(&frame);
    frame
}

fn bench_composite_10layers_1080p(c: &mut Criterion) {
    let ctx = GpuContext::new_headless().expect("headless wgpu adapter");
    let info = ctx.adapter_info();
    println!(
        "[composite_10layers_1080p] adapter: {} ({:?})",
        info.name, info.backend
    );

    let camera_base = create_camera_base_texture(ctx.device(), WIDTH, HEIGHT);
    let matte = MattePipeline::new(ctx.device(), ctx.queue());
    matte.upload_mask_r8(ctx.queue(), &synthetic_mask());
    matte.set_matte_edge(
        ctx.queue(),
        greencam_core::layer::MatteEdge::default(),
        HEIGHT,
    );
    let mut compositor = LayerCompositor::new(&ctx, &matte).expect("LayerCompositor::new");

    // --- Zero-pass passthrough verification (AM-28): ~0 ms at matching dims.
    let passthrough = PipelineConfig {
        layers: Vec::new(),
        output_preset: OutputPreset::P1080,
        ..Default::default()
    };
    compositor.sync_pipelines(&camera_base, &passthrough);
    let no_inputs: Vec<LayerFrameInput<'static>> = Vec::new();
    for _ in 0..WARMUP_FRAMES {
        let frame = render_one(
            &mut compositor,
            &ctx,
            &camera_base,
            &passthrough,
            &no_inputs,
        );
        assert!(frame.passthrough, "passthrough warmup frame");
        assert_eq!(frame.render_passes_executed, 0, "passthrough warmup passes");
    }
    let mut pass_hist = StageHistogram::new();
    for _ in 0..HIST_FRAMES {
        let start = Instant::now();
        let frame = render_one(
            &mut compositor,
            &ctx,
            &camera_base,
            &passthrough,
            &no_inputs,
        );
        pass_hist.record_ns(elapsed_ns(start));
        assert!(frame.passthrough, "0-layer config must be passthrough");
        assert_eq!(
            frame.render_passes_executed, 0,
            "passthrough must encode 0 passes"
        );
        assert_eq!(frame.ping_pong_swaps, 0, "passthrough must swap 0 targets");
    }
    let pass_summary = pass_hist.summary().expect("passthrough histogram summary");
    println!(
        "[composite_10layers_1080p] passthrough (0 layers, {} frames): median_ns={} ({:.3} ms), p95_ns={} ({:.3} ms)",
        pass_summary.count,
        pass_summary.median_ns,
        f64::from(pass_summary.median_ns) / 1_000_000.0,
        pass_summary.p95_ns,
        f64::from(pass_summary.p95_ns) / 1_000_000.0,
    );
    // "0 ms" verification: passthrough submits an empty encoder and stays far
    // below the 1.5 ms composite budget floor — the path does no GPU work.
    assert!(
        pass_summary.median_ns < 1_000_000,
        "passthrough must stay ~0 ms; measured median {} ns",
        pass_summary.median_ns
    );

    // --- 10-layer stack: warmup, StageHistogram window, CH-10/churn print.
    let (config, inputs) = config_10layers(overlay_asset_slot(&ctx, &mut compositor));
    compositor.sync_pipelines(&camera_base, &config);
    for _ in 0..WARMUP_FRAMES {
        let frame = render_one(&mut compositor, &ctx, &camera_base, &config, &inputs);
        assert_eq!(
            frame.render_passes_executed, PASSES_10,
            "10-layer warmup passes"
        );
        assert_eq!(frame.ping_pong_swaps, SWAPS_10, "10-layer warmup swaps");
    }
    let mut hist = StageHistogram::new();
    for _ in 0..HIST_FRAMES {
        let start = Instant::now();
        let frame = render_one(&mut compositor, &ctx, &camera_base, &config, &inputs);
        hist.record_ns(elapsed_ns(start));
        assert!(!frame.passthrough, "10-layer frame is not passthrough");
        assert_eq!(
            frame.render_passes_executed, PASSES_10,
            "10-layer frame passes"
        );
        assert_eq!(frame.ping_pong_swaps, SWAPS_10, "10-layer frame swaps");
    }
    let summary = hist.summary().expect("composite histogram summary");
    println!(
        "[composite_10layers_1080p] 10-layer stack ({} frames): median_ns={} ({:.3} ms), p95_ns={} ({:.3} ms)",
        summary.count,
        summary.median_ns,
        f64::from(summary.median_ns) / 1_000_000.0,
        summary.p95_ns,
        f64::from(summary.p95_ns) / 1_000_000.0,
    );
    let stats = compositor.cache_stats();
    println!(
        "[composite_10layers_1080p] CH-10 pipeline cache: hits={} misses={} evictions={} occupancy={}",
        stats.cache_hits, stats.cache_misses, stats.evictions, stats.occupancy
    );
    let counters = compositor.counters();
    println!(
        "[composite_10layers_1080p] counters: frames={} passthrough={} cache_misses={} skipped_inactive={} uniform_overruns={}",
        counters.frames_rendered,
        counters.passthrough_frames,
        counters.pipeline_cache_misses,
        counters.skipped_inactive_passes,
        counters.uniform_overruns,
    );

    let mut group = c.benchmark_group("composite_10layers_1080p");
    group.bench_function("composite_10layers_1080p", |b| {
        b.iter(|| {
            render_one(&mut compositor, &ctx, &camera_base, &config, &inputs);
        });
    });
    group.finish();
}

criterion_group!(benches, bench_composite_10layers_1080p);
criterion_main!(benches);
