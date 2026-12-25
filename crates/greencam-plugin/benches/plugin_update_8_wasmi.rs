//! Criterion benchmark for M7 Tier-2 `wasmi` 8-plugin update timing (`03` OPEN-3).
//!
//! Runs 8 active Tier-2 `wasmi` instances (`4 x golden-aura` + `4 x soap-bubble-play`)
//! executing `PluginHost::prepare_frame_with_ai` with a live `SilhouetteFrame`
//! (`bbox_uv` + soft alpha person silhouette). Also prints explicit median & p95
//! (in ms) over 1000 iterations against the `<= 0.5 ms` gate.

use std::hint::black_box;
use std::path::Path;
use std::time::{Duration, Instant};

use criterion::{criterion_group, criterion_main, Criterion};
use greencam_core::{
    abi::{
        SilhouetteFrame, SilhouetteSummary, SILHOUETTE_GRID_H, SILHOUETTE_GRID_LEN,
        SILHOUETTE_GRID_W,
    },
    inference::CapabilityId,
    layer::{
        BlendMode, LayerInstance, LayerKind, LayerScope, OutputPreset, PassScale, PipelineConfig,
    },
    FrameContext,
};
use greencam_plugin::{PluginHost, PluginRegistry, PreparedLayer};

const PLUGINS_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../plugins");
const SAMPLE_ITERS: usize = 1000;

fn live_silhouette() -> SilhouetteFrame {
    let mut grid = [0u8; SILHOUETTE_GRID_LEN];
    let cx = 0.5_f32;
    let cy = 0.55_f32;
    let rx = 0.16_f32;
    let ry = 0.30_f32;
    let mut active_cells = 0usize;
    let mut min_u = 1.0_f32;
    let mut min_v = 1.0_f32;
    let mut max_u = 0.0_f32;
    let mut max_v = 0.0_f32;
    let mut w_sum = 0.0_f32;
    let mut u_sum = 0.0_f32;
    let mut v_sum = 0.0_f32;

    for gy in 0..SILHOUETTE_GRID_H {
        let v = (gy as f32 + 0.5) / SILHOUETTE_GRID_H as f32;
        for gx in 0..SILHOUETTE_GRID_W {
            let u = (gx as f32 + 0.5) / SILHOUETTE_GRID_W as f32;
            let dx = (u - cx) / rx;
            let dy = (v - cy) / ry;
            let d = (dx * dx + dy * dy).sqrt();
            let alpha = if d <= 0.85 {
                255u8
            } else if d <= 1.05 {
                ((1.05 - d) / 0.20 * 255.0).round() as u8
            } else {
                0u8
            };
            grid[gy * SILHOUETTE_GRID_W + gx] = alpha;
            if alpha > 0 {
                let w = alpha as f32 / 255.0;
                w_sum += w;
                u_sum += u * w;
                v_sum += v * w;
            }
            if alpha >= 128 {
                active_cells += 1;
                min_u = min_u.min(u);
                min_v = min_v.min(v);
                max_u = max_u.max(u);
                max_v = max_v.max(v);
            }
        }
    }

    SilhouetteFrame {
        summary: SilhouetteSummary {
            valid: 1,
            coverage: active_cells as f32 / SILHOUETTE_GRID_LEN as f32,
            bbox_uv: [min_u, min_v, max_u, max_v],
            centroid_uv: [u_sum / w_sum, v_sum / w_sum],
            motion_energy: 0.22,
            grid_width: SILHOUETTE_GRID_W as u32,
            grid_height: SILHOUETTE_GRID_H as u32,
            _pad: 0,
            pts_ns: 1_000_000_000,
        },
        grid,
    }
}

fn build_harness() -> (PluginRegistry, PluginHost, PipelineConfig, SilhouetteFrame) {
    let mut reg = PluginRegistry::discover_from_dirs(&[Path::new(PLUGINS_DIR)]);
    let mut host = PluginHost::new(16);

    let mut layers = Vec::with_capacity(8);
    for i in 0..4u64 {
        layers.push(LayerInstance {
            instance_id: 1 + i,
            plugin_id: "golden-aura".to_owned(),
            kind: LayerKind::Interactive,
            enabled: true,
            scope: LayerScope::All,
            opacity: 1.0,
            blend: BlendMode::Additive,
            scale: PassScale::Full,
            requires: vec![CapabilityId::Matting],
            params: Vec::new(),
        });
    }
    for i in 0..4u64 {
        layers.push(LayerInstance {
            instance_id: 101 + i,
            plugin_id: "soap-bubble-play".to_owned(),
            kind: LayerKind::Interactive,
            enabled: true,
            scope: LayerScope::All,
            opacity: 1.0,
            blend: BlendMode::SrcOver,
            scale: PassScale::Full,
            requires: vec![CapabilityId::Matting],
            params: Vec::new(),
        });
    }

    let cfg = PipelineConfig {
        layers,
        output_preset: OutputPreset::P360,
        ..Default::default()
    };
    host.sync_tier2_instances(&mut reg, &cfg);
    assert_eq!(
        host.wasm_instance_count(),
        8,
        "expected 8 active Tier-2 wasmi instances"
    );

    (reg, host, cfg, live_silhouette())
}

fn bench_plugin_update_8_wasmi(c: &mut Criterion) {
    let (reg, mut host, cfg, mut sil) = build_harness();
    let mut prepared = vec![PreparedLayer::default(); 8];

    // Warm up all 8 instances so aura energy and bubbles are live.
    for seq in 1..=20u64 {
        let fctx = FrameContext {
            dt_sec: 1.0 / 60.0,
            time_sec: seq as f32 / 60.0,
            pts_ns: seq * (1_000_000_000 / 60),
            width: 640,
            height: 360,
        };
        sil.summary.pts_ns = fctx.pts_ns;
        let written =
            host.prepare_frame_with_ai(&reg, &fctx, &cfg, Some(&sil), None, &mut prepared);
        assert_eq!(written, 8);
    }

    // Explicit 1000-iteration median & p95 summary against the <= 0.5 ms OPEN-3 gate.
    let mut samples: Vec<Duration> = Vec::with_capacity(SAMPLE_ITERS);
    for i in 0..SAMPLE_ITERS {
        let seq = 100 + i as u64;
        let fctx = FrameContext {
            dt_sec: 1.0 / 60.0,
            time_sec: seq as f32 / 60.0,
            pts_ns: seq * (1_000_000_000 / 60),
            width: 640,
            height: 360,
        };
        sil.summary.pts_ns = fctx.pts_ns;
        let t0 = Instant::now();
        let written = host.prepare_frame_with_ai(
            black_box(&reg),
            black_box(&fctx),
            black_box(&cfg),
            Some(black_box(&sil)),
            None,
            black_box(&mut prepared),
        );
        let dt = t0.elapsed();
        black_box(written);
        samples.push(dt);
    }
    samples.sort_unstable();
    let median_ms = samples[SAMPLE_ITERS / 2].as_secs_f64() * 1_000.0;
    let p95_ms = samples[(SAMPLE_ITERS * 95) / 100].as_secs_f64() * 1_000.0;
    let active_count = prepared.iter().filter(|p| p.active).count();
    println!(
        "plugin_update_8_wasmi ({SAMPLE_ITERS} iters, {active_count}/8 active): median = {median_ms:.4} ms, p95 = {p95_ms:.4} ms (gate <= 0.5 ms)"
    );

    let mut seq = 2_000u64;
    c.bench_function("plugin_update_8_wasmi", |b| {
        b.iter(|| {
            seq += 1;
            let fctx = FrameContext {
                dt_sec: 1.0 / 60.0,
                time_sec: seq as f32 / 60.0,
                pts_ns: seq * (1_000_000_000 / 60),
                width: 640,
                height: 360,
            };
            sil.summary.pts_ns = fctx.pts_ns;
            let written = host.prepare_frame_with_ai(
                black_box(&reg),
                black_box(&fctx),
                black_box(&cfg),
                Some(black_box(&sil)),
                None,
                black_box(&mut prepared),
            );
            black_box(written);
        });
    });
}

criterion_group!(benches, bench_plugin_update_8_wasmi);
criterion_main!(benches);
