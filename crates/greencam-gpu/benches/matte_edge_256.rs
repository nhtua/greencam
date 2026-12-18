//! M2 `MatteEdge` criterion bench — 256x256 mask cost across every
//! `MatteEdgeBand` (plan §4 Task 11, `06-roadmap.md` §4, CH-6). Prints
//! `StageHistogram` median and p95 alongside the criterion output and records
//! the accepted `GpuLimits` ceilings for CH-6.
//!
//! Per band (`None` / `Small` / `Medium` / `Wide`): [`MattePipeline::apply`]
//! either skips both blur passes entirely (`feather_px == 0`, 0 GPU cost, raw
//! mask bound directly) or runs two separable fullscreen-triangle box-blur
//! passes at 256x256 through the one pre-built pipeline. The bench asserts the
//! bound mask view matches the band and that changing bands across all four
//! values creates **zero** additional pipelines (AM-31).
//!
//! Methodology matches M1 `unpack_1080p`: warmup, then a `StageHistogram`
//! window over fully-completed frames (`Queue::submit` + `PollType::
//! wait_indefinitely`), then criterion. Runs on `GpuContext::new_headless()`;
//! software-adapter numbers are non-gate per `06-roadmap.md` §4.

use std::hint::black_box;
use std::time::Instant;

use criterion::{criterion_group, criterion_main, BenchmarkId, Criterion};
use greencam_core::{layer::MatteEdge, StageHistogram};
use greencam_gpu::{
    ingest::GpuContext,
    matte::{mask_blur_radius, MattePipeline, MASK_SIZE},
};

/// Output height the feather radius scales against (P1080).
const OUTPUT_HEIGHT: u32 = 1080;
const WARMUP_FRAMES: usize = 10;
const HIST_FRAMES: usize = 300;

/// One `(band name, feather_px)` pair per `MatteEdgeBand`: `None` = 0,
/// `Small` = 1..=4, `Medium` = 5..=12, `Wide` = 13..=32.
const BANDS: [(&str, u32); 4] = [("none", 0), ("small", 2), ("medium", 8), ("wide", 24)];

fn elapsed_ns(start: Instant) -> u32 {
    start.elapsed().as_nanos().min(u128::from(u32::MAX)) as u32
}

/// Deterministic 256x256 mask with a sharp step edge (left half 255) so both
/// blur directions have real gradient work; blur cost is content-independent
/// (fixed tap count), this only makes the passes meaningful.
fn step_edge_mask() -> [u8; (MASK_SIZE * MASK_SIZE) as usize] {
    let mut mask = [0u8; (MASK_SIZE * MASK_SIZE) as usize];
    for y in 0..MASK_SIZE as usize {
        for x in 0..(MASK_SIZE as usize / 2) {
            mask[y * MASK_SIZE as usize + x] = 255;
        }
    }
    mask
}

/// Encodes one matte frame, submits, waits for completion, and reports whether
/// the bound view is the raw (un-blurred) mask — `true` only for the `None`
/// band, which skips both blur passes.
fn apply_frame(ctx: &GpuContext, matte: &MattePipeline) -> bool {
    let mut encoder = ctx
        .device()
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("bench-matte-encoder"),
        });
    let view = matte.apply(&mut encoder);
    ctx.queue().submit([encoder.finish()]);
    let _ = ctx.device().poll(wgpu::PollType::wait_indefinitely());
    black_box(view);
    std::ptr::eq(view, matte.raw_mask_view())
}

fn bench_matte_edge_256(c: &mut Criterion) {
    let ctx = GpuContext::new_headless().expect("headless wgpu adapter");
    let info = ctx.adapter_info();
    println!(
        "[matte_edge_256] adapter: {} ({:?})",
        info.name, info.backend
    );

    let matte = MattePipeline::new(ctx.device(), ctx.queue());
    matte.upload_mask_r8(ctx.queue(), &step_edge_mask());

    let mut group = c.benchmark_group("matte_edge_256");
    for (name, feather_px) in BANDS {
        matte.set_matte_edge(
            ctx.queue(),
            MatteEdge::clamped(feather_px, 0.5),
            OUTPUT_HEIGHT,
        );
        let radius = mask_blur_radius(feather_px, OUTPUT_HEIGHT);
        println!(
            "[matte_edge_256] band {name}: feather_px={feather_px}, mask-blur radius={radius} texels/side (clamped <= 16), raw-bound={}",
            feather_px == 0
        );

        for _ in 0..WARMUP_FRAMES {
            let raw = apply_frame(&ctx, &matte);
            assert_eq!(raw, feather_px == 0, "band {name} warmup mask binding");
        }
        let mut hist = StageHistogram::new();
        for _ in 0..HIST_FRAMES {
            let start = Instant::now();
            let raw = apply_frame(&ctx, &matte);
            hist.record_ns(elapsed_ns(start));
            assert_eq!(
                raw,
                feather_px == 0,
                "band {name} must bind {} mask",
                if feather_px == 0 {
                    "the raw"
                } else {
                    "the feathered"
                }
            );
        }
        let summary = hist.summary().expect("matte histogram summary");
        println!(
            "[matte_edge_256] band {name} ({} frames): median_ns={} ({:.3} ms), p95_ns={} ({:.3} ms)",
            summary.count,
            summary.median_ns,
            f64::from(summary.median_ns) / 1_000_000.0,
            summary.p95_ns,
            f64::from(summary.p95_ns) / 1_000_000.0,
        );

        group.bench_function(BenchmarkId::new("band", name), |b| {
            b.iter(|| apply_frame(&ctx, &matte));
        });
    }
    group.finish();

    // CH-6 / AM-31: walking all four bands writes uniforms only — exactly one
    // render pipeline exists for the whole bench.
    assert_eq!(
        matte.pipelines_created(),
        1,
        "changing MatteEdge across bands must create zero pipelines"
    );
}

criterion_group!(benches, bench_matte_edge_256);
criterion_main!(benches);
