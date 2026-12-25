//! [`UiViewModel`] — the immutable snapshot frontends render from (M5 spec
//! §6.3). `AppController::build_view_model` (Task 6) rebuilds it only when
//! `vm_revision` advances or the ≤ 4 Hz diagnostics timer fires; panels read
//! `&UiViewModel` + `&StringTable` and never touch the pipeline.

use std::path::PathBuf;

use greencam_core::{BlendMode, LayerScope, PassScale, StageSummary};
use greencam_plugin::state::PluginDiagnostics;

use crate::app::command::RightRailTab;
use crate::app::persistence::LoadIssue;
use crate::app::port::{AiTelemetryView, PluginManagerView};

/// Immutable view-model snapshot; rebuilds gated by `vm_revision` (spec §6.3).
#[derive(Clone, Debug, Default)]
pub struct UiViewModel {
    /// Monotonic revision counter; consumers skip work while it is unchanged.
    pub vm_revision: u64,
    /// Composable layer rows for the Layers & Look rail.
    pub layers: Vec<LayerRowView>,
    /// Viewport stage state (gizmos etc.).
    pub viewport: ViewportView,
    /// Inspector widgets for the selected layer (or the global model/mask
    /// view when nothing is selected).
    pub inspector: Vec<WidgetSpec>,
    /// Diagnostics drawer state.
    pub diagnostics: DiagnosticsView,
    /// Host remediation banner state.
    pub host_banner: HostBannerView,
    /// Finding 26: the `(name, issue)` of a corrupt / drifted / unreadable
    /// Look awaiting explicit acknowledgment, if any. The shell renders this
    /// as a one-time notice and requires a second Load of `name` to replace
    /// the draft with the empty placeholder. `None` when there is no pending
    /// issue.
    pub load_issue: Option<(String, LoadIssue)>,
    /// M6: active Right Rail tab (`Inspector` | `AI Models`).
    pub right_rail_tab: RightRailTab,
    /// M6: amber dot indicator on `AI Models` tab when matting is required and no model is ready.
    pub ai_models_attention: bool,
    /// M6: recommended catalog model ID when matting lacks a ready model.
    pub missing_model_recommendation: Option<String>,
    /// M6: `true` when CPU-EP forces `ModelInputPreset::M256`.
    pub cpu_ep_clamped: bool,
    /// M6: latest AI engine & Model Manager telemetry snapshot.
    pub ai_telemetry: AiTelemetryView,
    /// M5b: latest Plugin Manager snapshot.
    pub plugin_manager: PluginManagerView,
}

/// One row of the Layers & Look rail (built by Task 6, rendered by Task 10).
#[derive(Clone, Debug)]
pub struct LayerRowView {
    pub instance_id: u64,
    pub plugin_id: String,
    pub enabled: bool,
    /// Finding 40: the layer's REAL state, projected from the live config so
    /// the inspector (and any other consumer) renders current values — Load /
    /// Undo / Redo can no longer leave stale controls behind. These mirror
    /// [`greencam_core::LayerInstance`] one-for-one.
    pub opacity: f32,
    pub scope: LayerScope,
    pub blend: BlendMode,
    pub scale: PassScale,
    /// M7: `true` when the backing plugin is in `PluginState::Trapped`.
    pub is_trapped: bool,
    /// M7: `true` when an enabled interactive layer ran with zero GPU passes.
    pub is_idle_zero_gpu: bool,
    /// M7: last recorded trap reason from `PluginDiagnostics`, if any.
    pub last_trap_reason: Option<String>,
}

/// Viewport stage state carried in [`UiViewModel::viewport`] (spec §6.3).
#[derive(Clone, Debug, Default)]
pub struct ViewportView {
    /// On-preview gizmos, one per enabled layer declaring paired `position` +
    /// `size` `vec2` params (zero `plugin_id` hardcoding, spec §6.3).
    pub gizmos: Vec<ViewportGizmo>,
}

/// Framework-blind on-preview manipulation handle for one layer — exact
/// frozen field set (spec §6.3). Geometry helpers (foreground-first hit
/// test, mirror-aware rect conversion, clamped aspect-locked drag) live in
/// [`crate::app::viewport_math`] (Task 5).
#[derive(Clone, Debug)]
pub struct ViewportGizmo {
    pub instance_id: u64,
    pub label: String,
    pub selected: bool,
    /// Normalized `[x, y, w, h]` in output space, y-down.
    pub rect: [f32; 4],
    pub min_pos: [f32; 2],
    pub max_pos: [f32; 2],
    pub min_size: [f32; 2],
    pub max_size: [f32; 2],
    pub aspect_locked: bool,
    pub pos_param_name: String,
    pub size_param_name: String,
}

/// One dynamic inspector widget built from a manifest param (spec §6.3;
/// Task 6 builds from `ParamDescriptor`, Task 10 renders). The six variants
/// mirror the frozen manifest param kinds — the Task 6 exit test
/// `inspector_builds_from_fixture_manifest` covers all six.
#[derive(Clone, Debug)]
pub enum WidgetSpec {
    Slider {
        instance_id: u64,
        param_name: String,
        min: f32,
        max: f32,
        value: f32,
    },
    Toggle {
        instance_id: u64,
        param_name: String,
        value: bool,
    },
    Choice {
        instance_id: u64,
        param_name: String,
        options: Vec<String>,
        value: i32,
    },
    Color {
        instance_id: u64,
        param_name: String,
        value: [f32; 4],
    },
    /// Unified rect for paired `position` + `size` `vec2` params:
    /// synchronized X/Y/W/H editing + aspect lock (spec §6.3).
    Vec2Rect {
        instance_id: u64,
        pos_param: String,
        pos: [f32; 2],
        size_param: String,
        size: [f32; 2],
        aspect_locked: bool,
    },
    /// File picker for a `file` param: filename display, `Choose File…`,
    /// `Clear`, and inline missing/budget warnings (spec §6.3/§6.5).
    FilePicker {
        instance_id: u64,
        param_name: String,
        extensions: Vec<String>,
        value: Option<PathBuf>,
        warning: Option<String>,
    },
}

/// Diagnostics drawer state (spec §6.2/§6.7). Populated with M6 AI stage
/// timings and CPU-EP gate separation (`AM-28`).
#[derive(Clone, Debug, Default)]
pub struct DiagnosticsView {
    pub ai_preprocess: Option<StageSummary>,
    pub ai_inference: Option<StageSummary>,
    pub ai_postprocess: Option<StageSummary>,
    pub ai_decoupled_30hz: bool,
    pub ai_cpu_ep_fallback: bool,
    pub gpu_gate_applicable: bool,
    /// M7: folded `StageId::Control` (`wasmi`) timing summary.
    pub control_stage: Option<StageSummary>,
    /// M7: latest per-plugin lifecycle and trap diagnostics.
    pub plugin_diagnostics: Vec<PluginDiagnostics>,
}

/// Host remediation banner state (spec §6.4, `01` §6). Task 6 fills this in
/// from `StatusSnapshot` + `HostPlatform`; Task 9 renders it. Placeholder
/// shape — Task 1 freezes the type only.
#[derive(Clone, Debug, Default)]
pub struct HostBannerView {}
