//! UI CPU delta benchmark (05 §9, 06 §3) — M5 Task 13, reworked for finding
//! F44. Two measurements, each printing **median & p95 on its own line**.
//!
//! The headless UI CPU delta (`frontend-egui` gated) drives the REAL
//! `StudioShell` pass — layer stack, dynamic inspector, viewport and I/O bar
//! over a real `AppController` with two ACTIVE fixture layers — plus
//! `egui::Context` tessellation. The old private widget sampler is gone:
//! this measures the shipped application's UI cost, not synthetic widgets.
//! Reported outside the system gate (05 §9); the pipeline's p95 ≤ 11.5 ms
//! budget stays a separate number.
//!
//! The 60 Hz slider-drag bench runs a real headless `RenderEngine`
//! (greencam-gpu) with an ACTIVE tint-color filter layer (real fixture WGSL,
//! manifest `strength` param churned in place). Structural sync guard proof:
//! **0 re-syncs**, observed through `RenderCounters::sync_runs` (the
//! documented seam: steady 60 Hz frames never bump it). That seam is what
//! works for an active layer — the old cache-equality proof does not, since
//! an active layer performs warm cache lookups every frame.
//!
//! The egui group is cfg-gated so `cargo test --no-default-features` (which
//! compiles bench targets) stays green without UI-framework linkage.

use std::path::{Path, PathBuf};
use std::time::Instant;

use criterion::{criterion_group, criterion_main, Criterion};

/// Nearest-rank percentile of a sorted sample slice (`q` in 0.0..=1.0).
fn percentile(sorted_ms: &[f64], q: f64) -> f64 {
    let idx = ((sorted_ms.len() - 1) as f64 * q).round() as usize;
    sorted_ms[idx.min(sorted_ms.len() - 1)]
}

/// Repo `plugins/` dir (first-party tint-color + image-sticker fixtures).
fn plugins_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins")
}

// ---------------------------------------------------------------------------
// 1. Headless UI CPU delta over the REAL shell (frontend-egui)
// ---------------------------------------------------------------------------

#[cfg(feature = "frontend-egui")]
fn ui_cpu_delta(c: &mut Criterion) {
    use egui::{pos2, vec2, Context, RawInput, Rect};
    use greencam_core::HostPlatform;
    use greencam_plugin::manifest::load_plugin_manifest;
    use greencam_ui::app::controller::AppController;
    use greencam_ui::app::i18n::StringTable;
    use greencam_ui::app::persistence::SettingsStore;
    use greencam_ui::app::port::MockPipeline;
    use greencam_ui::app::UiCommand;
    use greencam_ui::frontend::egui::panels::io_bar::{
        CameraOption, CaptureModeOption, SinkOption,
    };
    use greencam_ui::frontend::egui::panels::viewport::CadencePill;
    use greencam_ui::frontend::egui::panels::{ShellData, ShellPass, StudioShell};
    use greencam_ui::frontend::egui::theme;

    const SAMPLES: usize = 100;
    const WIDTH: f32 = 1440.0;
    const HEIGHT: f32 = 900.0;

    /// The shipped frame boundary: view-model rebuild + REAL shell pass +
    /// tessellation. Returns (CPU ms, jobs drawn). All setup (controller,
    /// shell, shell data, manifests) lives OUTSIDE the timed region — the
    /// iteration only measures per-frame work, exactly like the windowed
    /// handler.
    fn one_frame(
        ctrl: &mut AppController,
        shell: &mut StudioShell,
        ctx: &Context,
        data: &ShellData,
        manifests: &[greencam_plugin::manifest::PluginManifest],
        now_ms: u64,
    ) -> (f64, usize) {
        let t0 = Instant::now();
        // Finding 38: the handle is an `Arc` — the cached reuse path clones
        // the handle only (mirrors the windowed handler exactly).
        let vm = ctrl.build_view_model(now_ms);
        let strings = StringTable::new();
        let mut pass = ShellPass::default();
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(WIDTH, HEIGHT))),
            ..Default::default()
        };
        let output = ctx.run_ui(input, |ui| {
            shell.run(ui, ctrl, &vm, &strings, data, manifests, &mut pass)
        });
        let jobs = ctx.tessellate(output.shapes, output.pixels_per_point);
        (t0.elapsed().as_secs_f64() * 1_000.0, jobs.len())
    }

    let dir = plugins_dir();
    let store_root = std::env::temp_dir().join(format!(
        "greencam-ui-bench-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&store_root).expect("bench tempdir");

    // --- Setup (outside every timed region) ---
    let mut ctrl = AppController::new(
        Box::new(MockPipeline::default()),
        SettingsStore::with_root(store_root.to_path_buf()),
        HostPlatform::Linux,
    );
    let manifests: Vec<greencam_plugin::manifest::PluginManifest> = ["tint-color", "image-sticker"]
        .iter()
        .map(|id| load_plugin_manifest(&dir.join(format!("{id}.gcplug"))))
        .map(|m| m.expect("fixture manifest"))
        .collect();
    for manifest in &manifests {
        ctrl.register_manifest(manifest.clone());
    }
    // Two ACTIVE layers: the tint filter is selected so the dynamic inspector
    // projects its real params (color + strength) into widgets.
    let tint = ctrl
        .instantiate_layer("tint-color")
        .expect("tint-color layer");
    ctrl.instantiate_layer("image-sticker")
        .expect("image-sticker layer");
    ctrl.apply(UiCommand::SelectLayer(Some(tint)));

    let mut shell = StudioShell::new();
    let data = ShellData {
        cameras: vec![CameraOption {
            id: "cam-0".to_owned(),
            name: "Webcam".to_owned(),
        }],
        capture_modes: [(60, false), (30, false), (60, true), (30, true)]
            .into_iter()
            .map(|(fps, mjpg)| CaptureModeOption { fps, mjpg })
            .collect(),
        sinks: vec![SinkOption {
            id: "preview".to_owned(),
            name: "Preview".to_owned(),
        }],
        platform: HostPlatform::Linux,
        vcam_helper_available: false,
        camera_state: None,
        sink_state: greencam_core::SinkState::ProducerNotConnected,
        virtual_camera_live: false,
        preview: None,
        camera_selected: true,
        capture_dims: (1920, 1080),
        negotiated_codec: None,
        cadence: CadencePill::Idle,
        now_ms: 0,
        diag_data: Default::default(),
    };

    let ctx = Context::default();
    theme::apply(&ctx);

    c.bench_function("ui_delta/frame_boundary", move |b| {
        // One-off median/p95 report line (printed once; the criterion `iter`
        // below measures the same real-shell frame boundary).
        static REPORTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if !REPORTED.swap(true, std::sync::atomic::Ordering::Relaxed) {
            let mut samples: Vec<f64> = Vec::with_capacity(SAMPLES);
            let mut jobs = 0usize;
            for i in 0..SAMPLES {
                let (ms, drawn) = one_frame(
                    &mut ctrl,
                    &mut shell,
                    &ctx,
                    &data,
                    &manifests,
                    u64::try_from(i * 16).expect("ms"),
                );
                samples.push(ms);
                jobs = drawn;
            }
            assert!(jobs > 0, "the real shell pass tessellated zero primitives");
            samples.sort_by(f64::total_cmp);
            let median = percentile(&samples, 0.5);
            let p95 = percentile(&samples, 0.95);
            println!(
                "UI CPU delta: median {median:.3} ms · p95 {p95:.3} ms \
                 (real StudioShell pass over 2 active layers + AppController::build_view_model \
                 + tessellation, {SAMPLES} samples — outside the system gate, 05 §9)"
            );
        }
        let mut now_ms = 0u64;
        b.iter(|| {
            let (ms, _) = one_frame(&mut ctrl, &mut shell, &ctx, &data, &manifests, now_ms);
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
// 2. 60 Hz slider-drag render-sync cost over an ACTIVE filter layer
// ---------------------------------------------------------------------------

fn slider_drag_render_sync(c: &mut Criterion) {
    use greencam_core::{
        layer::{ParamValue, PipelineConfig},
        Capture, CaptureReq, FrameFormat, MockCapture,
    };
    use greencam_gpu::compositor::FilterPluginShaderDesc;
    use greencam_gpu::ingest::{GpuContext, IngestPipeline};
    use greencam_gpu::limits::GpuLimits;
    use greencam_gpu::recovery::RenderEngine;
    use greencam_gpu::texture::TextureManager;
    use greencam_plugin::host::PluginRegistry;

    const W: u32 = 640;
    const H: u32 = 360;
    const DRAG_STEPS: usize = 60;

    // Allocation-free 60 Hz churn of the NON-structural fields (spec §6.2
    // item 2): none of these may re-run `sync_pipelines`. The slider param is
    // mutated IN PLACE (no new params vector) and the model id is cloned from
    // a pre-built pool (no per-iteration String allocation).
    fn churn(cfg: &mut PipelineConfig, pool: &[String], step: u32) {
        for (name, value) in cfg.layers[0].params.iter_mut() {
            if name == "strength" {
                if let ParamValue::Slider(slider) = value {
                    // Drag across the manifest's declared 0.0..=1.0 range.
                    *slider = (step % DRAG_STEPS as u32) as f32 / (DRAG_STEPS as f32 - 1.0);
                }
            }
        }
        cfg.layers[0].opacity = 0.5;
        cfg.mirror_preview = step.is_multiple_of(2);
        cfg.model_id.clone_from(&pool[step as usize % pool.len()]);
        cfg.model_input = if step.is_multiple_of(2) {
            greencam_core::layer::ModelInputPreset::M256
        } else {
            greencam_core::layer::ModelInputPreset::M512
        };
    }

    let ctx = GpuContext::new_headless().expect("headless wgpu context");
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
    let mut engine = RenderEngine::new(ctx, ingest, textures).expect("RenderEngine::new");

    // An ACTIVE tint-color filter layer over the REAL fixture WGSL — the
    // drag measures actual filter work, not passthrough (finding F44).
    let registry = PluginRegistry::discover_from_dirs(&[plugins_dir().as_path()]);
    let mut tint = registry
        .instantiate_layer("tint-color", 1)
        .expect("tint-color layer");
    tint.enabled = true;
    let plugin = registry.get("tint-color").expect("tint-color loaded");
    let shader_entry = &plugin.manifest.shaders[0];
    engine
        .register_filter_plugin_shader(FilterPluginShaderDesc {
            plugin_id: &plugin.manifest.id,
            wgsl: plugin.shaders.first().expect("lint-passed WGSL").source(),
            vertex_entry: &shader_entry.vertex_entry,
            fragment_entry: &shader_entry.entry,
            has_asset_binding: false,
        })
        .expect("tint-color filter shader");

    let mut cfg = PipelineConfig {
        layers: vec![tint],
        ..Default::default()
    };
    let pool: Vec<String> = (0..DRAG_STEPS)
        .map(|step| format!("model-{step}"))
        .collect();

    // Startup frame: the single structural sync (sync_runs = 1).
    engine.render_frame(&cfg, &[]).expect("first frame");
    let sync_runs_after_startup = engine.counters().sync_runs;
    assert_eq!(
        sync_runs_after_startup, 1,
        "startup frame syncs exactly once"
    );

    c.bench_function("ui_delta/slider_drag_frame_60hz", move |b| {
        // One-off median/p95 + 0-re-sync proof (printed once; criterion's own
        // `iter` below measures the same drag frame).
        static REPORTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if !REPORTED.swap(true, std::sync::atomic::Ordering::Relaxed) {
            let mut samples: Vec<f64> = Vec::with_capacity(DRAG_STEPS);
            for step in 0..DRAG_STEPS as u32 {
                churn(&mut cfg, &pool, step);
                let t0 = Instant::now();
                engine.render_frame(&cfg, &[]).expect("drag frame");
                samples.push(t0.elapsed().as_secs_f64() * 1_000.0);
                assert_eq!(
                    engine.counters().sync_runs,
                    sync_runs_after_startup,
                    "drag frame {step} re-synced the pipeline (0 re-syncs required)"
                );
            }
            samples.sort_by(f64::total_cmp);
            let median = percentile(&samples, 0.5);
            let p95 = percentile(&samples, 0.95);
            println!(
                "slider-drag render-sync cost: median {median:.3} ms · p95 {p95:.3} ms \
                 — 0 re-syncs across {DRAG_STEPS} 60 Hz drag frames of an ACTIVE filter layer \
                 (sync_runs steady)"
            );
        }
        let mut step = 0u32;
        b.iter(|| {
            churn(&mut cfg, &pool, step);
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
