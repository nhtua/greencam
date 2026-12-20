//! M5 named exit test (plan Task 13; `05` §9 "Preview drop policy" & UI CPU
//! delta, `06` §3): verifies [`PreviewCadenceGovernor`] end-to-end
//! (60 → 30 fps gate shed with 1 s / 90% hysteresis → 1 Hz unfocused/occluded,
//! pipeline never sheds) and **measures** the headless UI CPU delta
//! (`egui::Context::run` + tessellation + `AppController::build_view_model`)
//! on its own output line — outside the system gate (total active frame time
//! p95 ≤ 11.5 ms stays the pipeline's number; this is the UI's own cost).
//!
//! The egui measurement is gated behind `frontend-egui` so
//! `cargo test -p greencam-ui --no-default-features` still compiles this
//! target (the cadence + pipeline-never-sheds tests run under both).
//!
//! Run with visible numbers:
//! `cargo test -p greencam-ui --test ui_delta -- --nocapture`

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use greencam_core::HostPlatform;
use greencam_ui::app::controller::AppController;
use greencam_ui::app::persistence::SettingsStore;
use greencam_ui::app::port::MockPipeline;
use greencam_ui::app::UiCommand;
use greencam_ui::surface::{
    AppRuntime, FrameInput, PaintOutput, PortHandle, PresenterPort, PresenterSync, PreviewCadence,
    PreviewCadenceGovernor, PreviewSource, SurfaceFrameOutcome, UiFrontend, UiRendererBackend,
    WindowAttention,
};
use wgpu::{Device, Queue, TextureFormat};

/// Raw-YUV p95 gate (11.5 ms) — the same budget the diagnostics fold uses.
const BUDGET_NS: u64 = 11_500_000;

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Minimal tempdir (same pattern as the controller's own tests).
struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "greencam-ui-delta-{}-{}-{}-{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).expect("create tempdir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(feature = "frontend-egui")]
fn fixture_manifest(id: &str) -> greencam_plugin::manifest::PluginManifest {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../plugins")
        .join(format!("{id}.gcplug"));
    greencam_plugin::manifest::load_plugin_manifest(&path).expect("fixture manifest")
}

fn at(base: Instant, ms: u64) -> Instant {
    base.checked_add(Duration::from_millis(ms))
        .expect("instant arithmetic")
}

/// Percentile of a sorted sample slice (nearest-rank, `q` in 0.0..=1.0).
#[cfg(feature = "frontend-egui")]
fn percentile(sorted_ms: &[f64], q: f64) -> f64 {
    debug_assert!(sorted_ms.len() > 1);
    let idx = ((sorted_ms.len() - 1) as f64 * q).round() as usize;
    sorted_ms[idx.min(sorted_ms.len() - 1)]
}

// ---------------------------------------------------------------------------
// 1. Cadence governor, end-to-end: 60 → 30 shed w/ hysteresis → 1 Hz idle
// ---------------------------------------------------------------------------

#[test]
fn governor_sheds_60_to_30_with_hysteresis_then_idles_to_1hz() {
    let base = Instant::now();
    let mut gov = PreviewCadenceGovernor::new();

    // --- 60 fps steady state: every capture-arrival frame presents. ---
    assert_eq!(gov.cadence(), PreviewCadence::Hz60);
    for i in 0..60u64 {
        let t = base
            .checked_add(Duration::from_nanos(i * 16_666_667))
            .expect("instant");
        assert!(gov.on_capture_frame(t), "frame {i} dropped at full rate");
    }
    assert_eq!(gov.frames_dropped(), 0);
    assert_eq!(gov.shed_events(), 0);

    // --- Gate exceeded → shed to 30 fps immediately (one shed event). ---
    gov.note_gate_sample(base, BUDGET_NS + 1, BUDGET_NS);
    assert_eq!(gov.cadence(), PreviewCadence::Hz30);
    assert_eq!(gov.shed_events(), 1);

    // --- Shed mode throttles 60 fps arrivals to 30 presents per second. ---
    // Phase 1 ended with a present at base + 59 × 16_666_667 ns; start the
    // shed stream 50 ms later so the first arrival already clears the
    // 33_333_333 ns interval — every second arrival then presents.
    let shed_start = base + Duration::from_nanos(59 * 16_666_667 + 50_000_000);
    let mut presented = 0;
    for i in 0..60u64 {
        let t = shed_start
            .checked_add(Duration::from_nanos(i * 16_666_667))
            .expect("instant");
        if gov.on_capture_frame(t) {
            presented += 1;
        }
    }
    assert_eq!(presented, 30, "30 fps shed over 60 fps capture arrivals");
    assert_eq!(gov.frames_dropped(), 30);
    assert_eq!(
        gov.shed_events(),
        1,
        "re-asserting over budget does not re-count"
    );

    // --- 90–100% hysteresis band: hold the shed, no recovery accrues. ---
    let band = BUDGET_NS * 95 / 100;
    gov.note_gate_sample(at(base, 2_000), band, BUDGET_NS);
    assert_eq!(gov.cadence(), PreviewCadence::Hz30);

    // --- Under 90%: recovery hold starts; 1 s of samples is not enough. ---
    gov.note_gate_sample(at(base, 2_100), BUDGET_NS * 85 / 100, BUDGET_NS);
    gov.note_gate_sample(at(base, 2_600), BUDGET_NS * 85 / 100, BUDGET_NS);
    assert_eq!(
        gov.cadence(),
        PreviewCadence::Hz30,
        "0.5 s is not the 1 s hold"
    );
    // A spike back into the band resets the hold.
    gov.note_gate_sample(at(base, 2_700), band, BUDGET_NS);
    gov.note_gate_sample(at(base, 3_000), BUDGET_NS * 85 / 100, BUDGET_NS);
    gov.note_gate_sample(at(base, 3_900), BUDGET_NS * 85 / 100, BUDGET_NS);
    assert_eq!(
        gov.cadence(),
        PreviewCadence::Hz30,
        "hold restarted at 3.0 s"
    );

    // --- The hold started at 3.0 s: 999 ms is not yet the 1 s hold … ---
    gov.note_gate_sample(at(base, 3_999), BUDGET_NS * 85 / 100, BUDGET_NS);
    assert_eq!(
        gov.cadence(),
        PreviewCadence::Hz30,
        "999 ms is not the 1 s hold"
    );
    // --- … one more sample at the full second recovers to 60. ---
    gov.note_gate_sample(at(base, 4_000), BUDGET_NS * 85 / 100, BUDGET_NS);
    assert_eq!(gov.cadence(), PreviewCadence::Hz60);
    assert_eq!(gov.shed_events(), 1, "recovery does not count a shed event");

    // --- Unfocused / occluded → 1 Hz idle; the 60 fps stream almost stops. ---
    gov.set_attention(WindowAttention::Unfocused);
    assert_eq!(gov.cadence(), PreviewCadence::Hz1);
    let mut idle_presented = 0;
    for i in 0..60u64 {
        let t = base
            .checked_add(Duration::from_nanos(6_000_000_000 + i * 16_666_667))
            .expect("instant");
        if gov.on_capture_frame(t) {
            idle_presented += 1;
        }
    }
    assert!(
        idle_presented <= 2,
        "idle presented {idle_presented} frames in 1 s"
    );

    gov.set_attention(WindowAttention::Occluded);
    assert_eq!(gov.cadence(), PreviewCadence::Hz1);

    // --- Focus regained: derived straight from gate state (never exceeded). ---
    gov.set_attention(WindowAttention::Focused);
    assert_eq!(gov.cadence(), PreviewCadence::Hz60);
    assert!(gov.on_capture_frame(at(base, 7_000)));
}

// ---------------------------------------------------------------------------
// 2. The pipeline never sheds — only the preview UI pass idles
// ---------------------------------------------------------------------------

/// Presenter stub: headless, no surface, always `Presented`.
#[derive(Default)]
struct NullPresenter;

impl PresenterPort for NullPresenter {
    fn device_generation(&self) -> u64 {
        0
    }
    fn target_generation(&self) -> u64 {
        0
    }
    fn sync_generations(
        &mut self,
        _device_generation: u64,
        _target_generation: u64,
    ) -> PresenterSync {
        PresenterSync::UpToDate
    }
    fn reconfigure_for_tdr(&mut self, _device: Device, _queue: Queue, _dg: u64, _tg: u64) {}
    fn surface_size(&self) -> (u32, u32) {
        (0, 0)
    }
    fn surface_format(&self) -> TextureFormat {
        TextureFormat::Bgra8Unorm
    }
    fn present(&mut self, _backend: &mut dyn UiRendererBackend) -> SurfaceFrameOutcome {
        SurfaceFrameOutcome::Presented
    }
    fn frames_dropped(&self) -> u64 {
        0
    }
}

/// Backend stub: nothing to encode headlessly.
#[derive(Default)]
struct NullBackend;

impl UiRendererBackend for NullBackend {
    fn bind_external_texture(
        &mut self,
        _slot: greencam_gpu::compositor::PreviewSlot,
        _view: &wgpu::TextureView,
    ) {
    }
    fn prepare_and_encode(
        &mut self,
        _encoder: &mut wgpu::CommandEncoder,
        _target: &wgpu::TextureView,
    ) {
    }
    fn rebuild_on_device_lost(&mut self, _device: &Device, _queue: &Queue, _format: TextureFormat) {
    }
}

/// Preview source stub: no views headlessly.
#[derive(Default)]
struct NullSource;

impl PreviewSource for NullSource {
    fn preview_view(
        &mut self,
        _slot: greencam_gpu::compositor::PreviewSlot,
    ) -> Option<wgpu::TextureView> {
        None
    }
}

/// Frontend stub: counts UI passes and always paints.
#[derive(Default)]
struct CountingFrontend {
    runs: Arc<AtomicU64>,
}

impl CountingFrontend {
    fn new() -> (Self, Arc<AtomicU64>) {
        let runs = Arc::new(AtomicU64::new(0));
        (
            Self {
                runs: Arc::clone(&runs),
            },
            runs,
        )
    }
}

impl UiFrontend for CountingFrontend {
    fn run(
        &mut self,
        _vm: &greencam_ui::app::view_model::UiViewModel,
        _strings: &greencam_ui::app::i18n::StringTable,
        _input: FrameInput,
    ) -> (Vec<UiCommand>, PaintOutput) {
        self.runs.fetch_add(1, Ordering::Relaxed);
        (Vec::new(), PaintOutput { painted: true })
    }
}

#[test]
fn pipeline_ticks_never_shed_while_preview_idles() {
    let tmp = TempDir::new("pipeline-never-sheds");
    let port = PortHandle::new(MockPipeline::default());
    let (frontend, runs) = CountingFrontend::new();
    let mut runtime = AppRuntime::new(
        AppController::new(
            Box::new(port.clone()),
            SettingsStore::with_root(tmp.path().to_path_buf()),
            HostPlatform::Linux,
        ),
        port.clone(),
        Box::new(NullSource),
        Box::new(NullPresenter),
        Box::new(NullBackend),
        Some(Box::new(frontend)),
    );

    // Unfocused window: preview idles to 1 Hz immediately.
    runtime.set_window_attention(WindowAttention::Unfocused);
    assert_eq!(runtime.cadence(), PreviewCadence::Hz1);

    let mut sheds = 0;
    for _ in 0..20 {
        let report = runtime.tick();
        // The render tick is BEFORE the governor gate in the tick order:
        // it must run on every tick, focused or not.
        assert!(report.render_ticked, "the pipeline tick was shed");
        if report.outcome == SurfaceFrameOutcome::Shed {
            sheds += 1;
        }
    }

    // Pipeline: 20 ticks, zero shed. Preview UI pass: only the first frame.
    assert_eq!(port.with(|m| m.ticks), 20, "pipeline must tick every frame");
    assert_eq!(
        sheds, 19,
        "idle 1 Hz preview sheds every frame but the first"
    );
    assert_eq!(runs.load(Ordering::Relaxed), 1);
    assert_eq!(runtime.cadence(), PreviewCadence::Hz1);
}

// ---------------------------------------------------------------------------
// 3. Measured UI CPU delta (median & p95 on its own line, outside the gate)
// ---------------------------------------------------------------------------

#[cfg(feature = "frontend-egui")]
mod measured {
    use super::*;

    use egui::{epaint::ClippedPrimitive, Context, RawInput, Rect};
    use greencam_ui::app::view_model::{UiViewModel, WidgetSpec};
    use greencam_ui::frontend::egui::theme;

    /// Representative headless frame: view-model rebuild + egui pass that
    /// actually consumes the view model + tessellation. Returns the CPU delta
    /// in milliseconds for one frame boundary.
    fn one_frame(ctrl: &mut AppController, ctx: &Context, now_ms: u64) -> (f64, usize) {
        let t0 = Instant::now();
        let vm = ctrl.build_view_model(now_ms);
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(1440.0, 900.0),
            )),
            ..Default::default()
        };
        let output = ctx.run_ui(input, |ui| draw_view_model(ui, &vm));
        let jobs: Vec<ClippedPrimitive> = ctx.tessellate(output.shapes, output.pixels_per_point);
        (t0.elapsed().as_secs_f64() * 1_000.0, jobs.len())
    }

    /// Draw a representative studio frame from the frozen view model (one
    /// widget per variant — the measured cost is the real UI cost shape).
    fn draw_view_model(ui: &mut egui::Ui, vm: &UiViewModel) {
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
    }

    /// Named exit measurement: median & p95 of the headless UI CPU delta,
    /// printed on its own line (05 §9 — deliberately outside the system gate).
    #[test]
    fn ui_cpu_delta_median_and_p95_on_its_own_line() {
        const SAMPLES: usize = 200;

        let tmp = TempDir::new("ui-cpu-delta");
        let mut ctrl = AppController::new(
            Box::new(MockPipeline::default()),
            SettingsStore::with_root(tmp.path().to_path_buf()),
            HostPlatform::Linux,
        );
        ctrl.register_manifest(fixture_manifest("tint-color"));
        ctrl.register_manifest(fixture_manifest("image-sticker"));
        let tint = ctrl
            .instantiate_layer("tint-color")
            .expect("tint-color layer");
        ctrl.instantiate_layer("image-sticker")
            .expect("image-sticker layer");
        ctrl.apply(UiCommand::SelectLayer(Some(tint)));

        let ctx = Context::default();
        theme::apply(&ctx);

        let mut samples: Vec<f64> = Vec::with_capacity(SAMPLES);
        let mut last_jobs = 0usize;
        for i in 0..SAMPLES {
            let (ms, jobs) = one_frame(&mut ctrl, &ctx, u64::try_from(i * 16).expect("ms"));
            samples.push(ms);
            last_jobs = jobs;
        }
        samples.sort_by(f64::total_cmp);
        let median = percentile(&samples, 0.5);
        let p95 = percentile(&samples, 0.95);

        println!(
            "UI CPU delta: median {median:.3} ms · p95 {p95:.3} ms \
             (headless egui::Context::run + tessellation + AppController::build_view_model, \
             {SAMPLES} samples — outside the system gate, 05 §9)"
        );

        assert!(!samples.is_empty());
        assert!(median > 0.0, "measured median must be positive");
        assert!(p95 >= median, "p95 must be ≥ median");
        assert!(
            last_jobs > 0,
            "the UI pass tessellated zero primitives — nothing was drawn"
        );
    }
}
