//! UI CPU delta benchmark (05 §9, 06 §3) — M5 Task 13. Two measurements,
//! each printing **median & p95 on its own line**:
//!
//! 1. **Headless UI CPU delta** (`frontend-egui` gated): one frame boundary =
//!    `AppController::build_view_model` + `egui::Context::run` + tessellation.
//!    Reported outside the system gate (05 §9) — the pipeline's p95 ≤ 11.5 ms
//!    budget stays a separate number.
//! 2. **60 Hz slider-drag render-sync cost**: a real headless `RenderEngine`
//!    (greencam-gpu) churning non-structural fields (`params`, `opacity`,
//!    `mirror_preview`, `model_id`, `model_input`) at 60 Hz. Structural sync
//!    guard proof: **0 re-syncs** — observable as the pipeline cache never
//!    moving (a zero-pass frame performs no frame-time cache lookups, and any
//!    `sync_pipelines` warms at least one).
//!
//! The egui group is cfg-gated so `cargo test --no-default-features` (which
//! compiles bench targets) stays green without UI-framework linkage.

use std::path::Path;
use std::time::Instant;

use criterion::{criterion_group, criterion_main, Criterion};

/// Nearest-rank percentile of a sorted sample slice (`q` in 0.0..=1.0).
fn percentile(sorted_ms: &[f64], q: f64) -> f64 {
    let idx = ((sorted_ms.len() - 1) as f64 * q).round() as usize;
    sorted_ms[idx.min(sorted_ms.len() - 1)]
}

// ---------------------------------------------------------------------------
// 1. Headless UI CPU delta (frontend-egui)
// ---------------------------------------------------------------------------

#[cfg(feature = "frontend-egui")]
fn ui_cpu_delta(c: &mut Criterion) {
    use egui::{Context, RawInput, Rect};
    use greencam_core::HostPlatform;
    use greencam_ui::app::controller::AppController;
    use greencam_ui::app::persistence::SettingsStore;
    use greencam_ui::app::port::MockPipeline;
    use greencam_ui::app::view_model::{UiViewModel, WidgetSpec};
    use greencam_ui::frontend::egui::theme;

    const SAMPLES: usize = 100;

    // One representative frame boundary: view-model rebuild + egui pass that
    // consumes the view model + tessellation. Returns (CPU ms, jobs drawn).
    fn one_frame(ctrl: &mut AppController, ctx: &Context, now_ms: u64) -> (f64, usize) {
        let t0 = Instant::now();
        let vm: UiViewModel = ctrl.build_view_model(now_ms);
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(1440.0, 900.0),
            )),
            ..Default::default()
        };
        let output = ctx.run_ui(input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                // Layer rail (scroll area — egui 0.35 has no SidePanel).
                egui::ScrollArea::vertical()
                    .id_salt("layers_rail")
                    .show(ui, |ui| {
                        for row in &vm.layers {
                            ui.label(&row.plugin_id);
                        }
                    });
                for gizmo in &vm.viewport.gizmos {
                    ui.label(&gizmo.label);
                }
                for widget in &vm.inspector {
                    match widget {
                        WidgetSpec::Slider {
                            param_name,
                            min,
                            max,
                            value,
                            ..
                        } => {
                            ui.label(param_name.as_str());
                            let mut v = *value;
                            ui.add(egui::Slider::new(&mut v, *min..=*max));
                        }
                        WidgetSpec::Toggle {
                            param_name, value, ..
                        } => {
                            let mut v = *value;
                            ui.checkbox(&mut v, param_name.as_str());
                        }
                        WidgetSpec::Choice {
                            param_name: _param_name,
                            options,
                            value,
                            ..
                        } => {
                            let mut idx = *value;
                            for (i, option) in options.iter().enumerate() {
                                ui.radio_value(&mut idx, i as i32, option.as_str());
                            }
                        }
                        WidgetSpec::Color { value, .. } => {
                            let mut channels = [value[0], value[1], value[2], value[3]];
                            for channel in &mut channels {
                                ui.add(egui::DragValue::new(channel).range(0.0..=1.0));
                            }
                        }
                        WidgetSpec::Vec2Rect { pos, size, .. } => {
                            let mut fields = [pos[0], pos[1], size[0], size[1]];
                            for field in &mut fields {
                                ui.add(egui::DragValue::new(field));
                            }
                        }
                        WidgetSpec::FilePicker { param_name, .. } => {
                            let _ = ui.button(param_name.as_str());
                        }
                    }
                }
            });
        });
        let jobs = ctx.tessellate(output.shapes, output.pixels_per_point);
        (t0.elapsed().as_secs_f64() * 1_000.0, jobs.len())
    }

    fn build_controller(store_root: &Path, manifest_dir: &Path) -> AppController {
        let mut ctrl = AppController::new(
            Box::new(MockPipeline::default()),
            SettingsStore::with_root(store_root.to_path_buf()),
            HostPlatform::Linux,
        );
        for id in ["tint-color", "image-sticker"] {
            let path = manifest_dir
                .join("../../plugins")
                .join(format!("{id}.gcplug"));
            ctrl.register_manifest(
                greencam_plugin::manifest::load_plugin_manifest(&path).expect("fixture manifest"),
            );
        }
        let tint = ctrl
            .instantiate_layer("tint-color")
            .expect("tint-color layer");
        ctrl.instantiate_layer("image-sticker")
            .expect("image-sticker layer");
        ctrl.apply(greencam_ui::app::UiCommand::SelectLayer(Some(tint)));
        ctrl
    }

    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let store_root = std::env::temp_dir().join(format!(
        "greencam-ui-bench-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&store_root).expect("bench tempdir");

    let ctx = Context::default();
    theme::apply(&ctx);

    let store_root_ref = &store_root;
    c.bench_function("ui_delta/frame_boundary", move |b| {
        let mut ctrl = build_controller(store_root_ref, manifest_dir);
        // One-off median/p95 report line (printed once, not part of criterion's
        // measurement — the criterion `iter` below measures the same frame).
        static REPORTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if !REPORTED.swap(true, std::sync::atomic::Ordering::Relaxed) {
            let mut samples: Vec<f64> = Vec::with_capacity(SAMPLES);
            let mut jobs = 0usize;
            for i in 0..SAMPLES {
                let (ms, drawn) = one_frame(&mut ctrl, &ctx, u64::try_from(i * 16).expect("ms"));
                samples.push(ms);
                jobs = drawn;
            }
            assert!(jobs > 0, "the UI pass tessellated zero primitives");
            samples.sort_by(f64::total_cmp);
            let median = percentile(&samples, 0.5);
            let p95 = percentile(&samples, 0.95);
            println!(
                "UI CPU delta: median {median:.3} ms · p95 {p95:.3} ms \
                 (headless egui::Context::run + tessellation + AppController::build_view_model, \
                 {SAMPLES} samples — outside the system gate, 05 §9)"
            );
        }
        let mut now_ms = 0u64;
        b.iter(|| {
            let (ms, _) = one_frame(&mut ctrl, &ctx, now_ms);
            now_ms = now_ms.wrapping_add(16);
            std::hint::black_box(ms)
        });
    });

    let _ = std::fs::remove_dir_all(&store_root);
}

#[cfg(not(feature = "frontend-egui"))]
fn ui_cpu_delta(c: &mut Criterion) {
    // `--no-default-features` proves framework independence; the egui delta is
    // measured under the default `frontend-egui` feature only.
    let _ = c;
}

// ---------------------------------------------------------------------------
// 2. 60 Hz slider-drag render-sync cost (0 re-syncs)
// ---------------------------------------------------------------------------

fn slider_drag_render_sync(c: &mut Criterion) {
    use greencam_core::{
        layer::{
            BlendMode, LayerInstance, LayerKind, LayerScope, ModelInputPreset, OutputPreset,
            ParamValue, PassScale, PipelineConfig,
        },
        Capture, CaptureReq, FrameFormat, MockCapture,
    };
    use greencam_gpu::{
        ingest::{GpuContext, IngestPipeline},
        limits::GpuLimits,
        recovery::RenderEngine,
        texture::TextureManager,
    };

    const W: u32 = 640;
    const H: u32 = 360;
    const DRAG_STEPS: usize = 60;

    // Churn the NON-structural fields at 60 Hz (spec §6.2 item 2): none of
    // these may re-run `sync_pipelines`.
    fn churn(cfg: &mut PipelineConfig, step: u32) {
        cfg.layers[0].params = vec![(
            "exposure".to_owned(),
            ParamValue::Slider(1.0 + step as f32 * 0.1),
        )];
        cfg.layers[0].opacity = 0.5;
        cfg.mirror_preview = step.is_multiple_of(2);
        cfg.model_id = format!("model-{step}");
        cfg.model_input = if step.is_multiple_of(2) {
            ModelInputPreset::M256
        } else {
            ModelInputPreset::M512
        };
    }

    // Same harness as greencam-gpu's structural sync guard gate: one DISABLED
    // tint-color layer keeps the stack passthrough (AM-28) so frame-time cache
    // lookups stay at zero — any `sync_pipelines` would warm the cache and
    // move `cache_stats`, which the assertions below observe.
    let ctx = GpuContext::new_headless().expect("headless wgpu context");
    let mut capture = MockCapture::fixed();
    let layout = capture
        .open(CaptureReq {
            device_id: None,
            width: W,
            height: H,
            fps: 60,
            preferred_formats: vec![FrameFormat::Rgba8Unorm],
        })
        .expect("MockCapture::open");
    let ingest = IngestPipeline::new(&ctx, layout.width, layout.height, layout.byte_len())
        .expect("IngestPipeline::new");
    let textures = TextureManager::new(ctx.device(), ctx.queue(), GpuLimits::default());
    let mut engine = RenderEngine::new(ctx, ingest, textures).expect("RenderEngine::new");

    let mut cfg = PipelineConfig {
        output_preset: OutputPreset::P360,
        layers: vec![LayerInstance {
            instance_id: 1,
            plugin_id: "tint-color".to_owned(),
            kind: LayerKind::Filter,
            enabled: false,
            scope: LayerScope::default(),
            opacity: 1.0,
            blend: BlendMode::default(),
            scale: PassScale::default(),
            requires: Vec::new(),
            params: vec![("exposure".to_owned(), ParamValue::Slider(1.0))],
        }],
        ..Default::default()
    };

    // Startup frame: the single structural sync.
    engine.render_frame(&cfg, &[]).expect("first frame");
    let baseline = engine.cache_stats().expect("cache stats");

    c.bench_function("ui_delta/slider_drag_frame_60hz", move |b| {
        // One-off median/p95 + 0-re-sync proof (printed once; criterion's own
        // `iter` below measures the same drag frame).
        static REPORTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if !REPORTED.swap(true, std::sync::atomic::Ordering::Relaxed) {
            let mut samples: Vec<f64> = Vec::with_capacity(DRAG_STEPS);
            for step in 0..DRAG_STEPS as u32 {
                churn(&mut cfg, step);
                let t0 = Instant::now();
                engine.render_frame(&cfg, &[]).expect("drag frame");
                samples.push(t0.elapsed().as_secs_f64() * 1_000.0);
                assert_eq!(
                    engine.cache_stats().expect("cache stats"),
                    baseline,
                    "drag frame {step} re-synced the pipeline (0 re-syncs required)"
                );
            }
            samples.sort_by(f64::total_cmp);
            let median = percentile(&samples, 0.5);
            let p95 = percentile(&samples, 0.95);
            println!(
                "slider-drag render-sync cost: median {median:.3} ms · p95 {p95:.3} ms \
                 — 0 re-syncs across {DRAG_STEPS} 60 Hz drag frames (pipeline cache unchanged)"
            );
        }
        let mut step = 0u32;
        b.iter(|| {
            churn(&mut cfg, step);
            step = step.wrapping_add(1);
            engine.render_frame(&cfg, &[]).expect("drag frame");
            std::hint::black_box(&cfg);
        });
    });
}

fn benches(c: &mut Criterion) {
    ui_cpu_delta(c);
    slider_drag_render_sync(c);
}

criterion_group!(ui_delta, benches);
criterion_main!(ui_delta);
