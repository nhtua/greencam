//! Finding F14 integration: the production diagnostics chain end to end —
//! engine-shaped frame totals → shell fold → gate → cadence governor shed.
//!
//! Before F14 nothing fed `DiagnosticsAggregator` from production: the shell
//! folded an empty window (p95 = 0 → `GateStatus::Ok`), so the governor could
//! never shed. These tests drive the REAL chain with the shapes the windowed
//! handler actually produces (`record_frame_totals` — no per-stage samples,
//! because `greencam-gpu` exposes none to the UI thread), and the real shell
//! fold that exposes the gate to [`PreviewCadenceGovernor::note_gate_sample`].

// The chain under test reaches StudioShell/egui, which the `frontend-egui`
// feature gates; without it the binary compiles to zero tests (the
// framework-blind proof stays in ui_boundary_scan.rs and the app-core tests).
#![cfg(feature = "frontend-egui")]
#![forbid(unsafe_code)]

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use egui::{pos2, vec2, RawInput, Rect};
use greencam_core::{budget::SYSTEM_GATE_RAW_YUV_P95_NS, HostPlatform, SinkState, StageId};
use greencam_plugin::manifest::PluginManifest;
use greencam_ui::app::controller::AppController;
use greencam_ui::app::diagnostics::{
    CaptureClass, DiagnosticsAggregator, FrameTotals, GateStatus, LayerCostSample, TimingSourceKind,
};
use greencam_ui::app::i18n::StringTable;
use greencam_ui::app::persistence::SettingsStore;
use greencam_ui::app::port::MockPipeline;
use greencam_ui::frontend::egui::panels::io_bar::{CameraOption, CaptureModeOption, SinkOption};
use greencam_ui::frontend::egui::panels::viewport::CadencePill;
use greencam_ui::frontend::egui::panels::{ShellData, ShellPass, StudioShell};
use greencam_ui::surface::{PreviewCadence, PreviewCadenceGovernor};

/// 12.4 ms p95 — over the 11.5 ms Raw-YUV system gate (the panel test's
/// canonical over-budget figure).
const OVER_BUDGET_NS: u32 = 12_400_000;

/// Minimal tempdir (same pattern as the other UI tests): unique under
/// `std::env::temp_dir()`, removed on drop (no `tempfile` dev-dep).
struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "greencam-gate-shed-{}-{}-{}-{}",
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
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Controller over a temp settings root + mock pipeline (the shape the
/// windowed handler runs against before any real camera attaches).
fn controller(tag: &str) -> (AppController, TempDir) {
    let tmp = TempDir::new(tag);
    let ctrl = AppController::new(
        Box::new(MockPipeline::default()),
        SettingsStore::with_root(&tmp.0),
        HostPlatform::Linux,
    );
    (ctrl, tmp)
}

/// The shell data shape the handler supplies each tick (enumerations filled,
/// no live preview yet).
fn shell_data() -> ShellData {
    ShellData {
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
        sink_state: SinkState::ProducerNotConnected,
        virtual_camera_live: false,
        preview: None,
        camera_selected: true,
        capture_dims: (1920, 1080),
        negotiated_codec: None,
        cadence: CadencePill::Idle,
        now_ms: 0,
        diag_data: Default::default(),
    }
}

/// One engine-shaped frame total (no per-stage samples — the production
/// shape, finding F14).
fn over_budget_totals<'a>(layers: &'a [LayerCostSample]) -> FrameTotals<'a> {
    FrameTotals {
        total_active_ns: OVER_BUDGET_NS,
        ui_cpu_delta_ns: Some(400_000),
        unattributed_gpu_ns: 100_000,
        layers,
        timing_source: TimingSourceKind::GpuTimestampQuery,
    }
}

/// The aggregator folds engine-shaped totals into an over-budget gate, and
/// the per-stage windows stay EMPTY (the drawer renders `—` rather than a
/// fabricated zero — `greencam-gpu` exposes no per-stage samples).
#[test]
fn engine_shape_totals_fold_to_over_budget_gate() {
    let mut agg = DiagnosticsAggregator::new();
    let layers: Vec<LayerCostSample> = Vec::new();
    for _ in 0..30 {
        agg.record_frame_totals(over_budget_totals(&layers));
    }
    let folded = agg.fold(Instant::now(), CaptureClass::RawYuv);
    assert_eq!(folded.gate().status, GateStatus::OverBudget);
    assert_eq!(folded.gate().p95_ns, OVER_BUDGET_NS);
    assert_eq!(folded.gate().budget_ns, SYSTEM_GATE_RAW_YUV_P95_NS);
    assert!(folded.total_active().is_some());
    assert!(folded.ui_cpu_delta().is_some());
    // Production path records no per-stage samples.
    assert!(folded.stage(StageId::Composite).is_none());
}

/// The folded gate fed to the governor sheds 60→30 (one shed event), the
/// shed throttles arrival to 30 presents/second, and a full second under
/// 90% of budget recovers to 60.
#[test]
fn gate_sample_sheds_then_recovers() {
    let mut gov = PreviewCadenceGovernor::new();
    let base = Instant::now();
    gov.note_gate_sample(base, u64::from(OVER_BUDGET_NS), SYSTEM_GATE_RAW_YUV_P95_NS);
    assert_eq!(gov.cadence(), PreviewCadence::Hz30);
    assert_eq!(gov.shed_events(), 1);

    // 60 fps arrival under the shed: every 2nd frame presents → 30 fps.
    let mut presented = 0;
    for i in 0..60u64 {
        let t = base
            .checked_add(Duration::from_nanos(i * 16_666_667))
            .expect("instant");
        if gov.on_capture_frame(t) {
            presented += 1;
        }
    }
    assert_eq!(presented, 30, "30 fps shed over 1 s of 60 fps capture");

    // Under 90% of budget for a full second → recover to 60.
    let under = SYSTEM_GATE_RAW_YUV_P95_NS * 50 / 100;
    gov.note_gate_sample(
        base.checked_add(Duration::from_secs(2)).expect("instant"),
        under,
        SYSTEM_GATE_RAW_YUV_P95_NS,
    );
    gov.note_gate_sample(
        base.checked_add(Duration::from_millis(3_001))
            .expect("instant"),
        under,
        SYSTEM_GATE_RAW_YUV_P95_NS,
    );
    assert_eq!(gov.cadence(), PreviewCadence::Hz60);
    assert_eq!(gov.shed_events(), 1, "recovery does not count a shed");
}

/// The REAL shell: `record_frame_totals` → one `run` pass folds →
/// `last_gate()` exposes the over-budget evaluation → the handler feeds it
/// to the governor → shed. This is the exact chain the windowed handler now
/// runs (finding F14).
#[test]
fn shell_fold_exposes_over_budget_gate_and_sheds() {
    let (mut ctrl, _tmp) = controller("shed");
    let vm = ctrl.build_view_model(0);
    let ctx = egui::Context::default();
    greencam_ui::frontend::egui::theme::install_fonts(&ctx);
    let strings = StringTable::new();
    let mut shell = StudioShell::new();

    let layers: Vec<LayerCostSample> = Vec::new();
    for _ in 0..5 {
        shell.record_frame_totals(over_budget_totals(&layers));
    }

    let data = shell_data();
    let mut pass = ShellPass::default();
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1600.0, 900.0))),
        ..RawInput::default()
    };
    let _ = ctx.run_ui(input, |ui| {
        shell.run(
            ui,
            &ctrl,
            &vm,
            &strings,
            &data,
            &[] as &[PluginManifest],
            &mut pass,
        );
    });

    let gate = shell.last_gate().expect("the pass folded");
    assert_eq!(gate.status, GateStatus::OverBudget);
    assert_eq!(gate.p95_ns, OVER_BUDGET_NS);
    assert_eq!(gate.budget_ns, SYSTEM_GATE_RAW_YUV_P95_NS);

    // The handler's feed (what `run_tick` does): shed 60→30.
    let mut gov = PreviewCadenceGovernor::new();
    gov.note_gate_sample(Instant::now(), u64::from(gate.p95_ns), gate.budget_ns);
    assert_eq!(gov.cadence(), PreviewCadence::Hz30);
    assert_eq!(gov.shed_events(), 1);
}

/// Under-budget totals keep the gate OK and the governor at 60 — the chain
/// does not shed on healthy frames (no false positives).
#[test]
fn under_budget_totals_never_shed() {
    let mut agg = DiagnosticsAggregator::new();
    let layers: Vec<LayerCostSample> = Vec::new();
    for _ in 0..30 {
        agg.record_frame_totals(FrameTotals {
            total_active_ns: 6_000_000,
            ui_cpu_delta_ns: Some(400_000),
            unattributed_gpu_ns: 0,
            layers: &layers,
            timing_source: TimingSourceKind::GpuTimestampQuery,
        });
    }
    let folded = agg.fold(Instant::now(), CaptureClass::RawYuv);
    assert_eq!(folded.gate().status, GateStatus::Ok);

    let mut gov = PreviewCadenceGovernor::new();
    gov.note_gate_sample(
        Instant::now(),
        u64::from(folded.gate().p95_ns),
        folded.gate().budget_ns,
    );
    assert_eq!(gov.cadence(), PreviewCadence::Hz60);
    assert_eq!(gov.shed_events(), 0);
}
