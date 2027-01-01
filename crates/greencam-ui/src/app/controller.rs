//! [`AppController`] (M5 plan Task 6): the deterministic state machine that
//! applies [`UiCommand`]s, emits [`AppEffect`]s, rebuilds [`UiViewModel`]
//! behind `vm_revision` + the ≤ 4 Hz telemetry timer, and owns the Look vs
//! Device/View split, the ~50-step Undo/Redo ring, the `OPEN-UI-2`
//! frame-boundary coalescer, the `01` #7 pre-open camera permission gate,
//! the unified 7-state I/O-bar CTA, and the two-phase `GpuDeviceLost`
//! banner with TDR trap counts (M5 spec §6.3–§6.6, ui-ux §3–§4).
//!
//! Framework-blind: zero egui/egui_winit/winit/rfd imports
//! (`tests/ui_boundary_scan.rs`), fully testable under `--no-default-features`.
//!
//! # State ownership split (ui-ux §3)
//!
//! * **Look draft** (`layers` + `matte_edge` + `mirror_output` + look name)
//!   is the only dirty-tracked state; edits push ≤ 1 entry per interaction
//!   onto the ~50-step Undo ring and publish at most one
//!   `Arc<PipelineConfig>` per frame boundary
//!   ([`AppController::flush_frame_boundary`], OPEN-UI-2).
//! * **[`DeviceViewPrefs`]** apply immediately via
//!   [`AppController::apply_device_prefs`], persist off-cadence through
//!   [`SettingsStore`], and **never** mark the draft dirty and never push
//!   Undo.
//!
//! # Frozen-contract notes
//!
//! [`HostBannerView`]/[`DiagnosticsView`] are frozen empty placeholders
//! (Task 1 froze the type only), so the banner/CTA/trap/permission state
//! this task owns lives behind controller accessors
//! ([`AppController::gpu_banner_phase`], [`AppController::cta`], …) for
//! Tasks 9/10 to render. `ParamValue` ↔ `toml::Value` conversion is owned
//! here at the controller boundary — [`crate::app::persistence`] keeps raw
//! TOML and never learns the core param enums.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;

use greencam_ai::catalog::RVM_GUIDED_DESCRIPTOR;
use greencam_ai::manager::{import_custom_onnx, import_rvm_onnx};
use greencam_core::{
    AspectMode, BlendMode, CapabilityId, DeniedBy, HostPlatform, LayerInstance, LayerKind,
    LayerScope, MatteEdge, ModelInputPreset, OutputOrientation, OutputPreset, ParamValue,
    PassScale, PermissionState, PipelineConfig, SinkState,
};
use greencam_io::RawCaptureFormat;
use greencam_plugin::manifest::{ParamDescriptor, PluginManifest};
use greencam_plugin::state::{capability_from_name, PluginDiagnostics, PluginState};

use crate::app::command::{LookAction, ModelPickerTarget, QuitChoice, RightRailTab, UiCommand};
use crate::app::diagnostics::{AiStageSample, CaptureClass, DiagnosticsAggregator};
use crate::app::effect::AppEffect;
use crate::app::i18n::StringTable;
use crate::app::keys::StrKey;
use crate::app::persistence::{
    DeviceViewPrefs, LayerSnapshot, LoadIssue, LookFile, MatteEdgePrefs, SettingsStore,
};
use crate::app::port::{
    ActiveSink, AiTelemetryView, LayerAssetWarning, ModelManagerAction, OutputCmd, PipelinePort,
    PluginManagerView, StatusSnapshot,
};
use crate::app::retry::SinkRetryTimer;
use crate::app::view_model::{
    DiagnosticsView, LayerRowView, UiViewModel, ViewportGizmo, ViewportView, WidgetSpec,
};

/// Undo/Redo ring capacity (~50 steps, spec §6.3).
pub const UNDO_LIMIT: usize = 50;

/// Telemetry rebuild cadence: ≤ 4 Hz (spec §6.3) → every 250 ms.
pub const TELEMETRY_INTERVAL_MS: u64 = 250;

/// UX-10 (Task 11): the phase-2 recovered-GPU banner auto-dismisses this
/// many ms after the recovery transition (ui-ux §4.2). The deadline runs
/// on the injected monotonic `now_ms` — never a wall-clock timer.
const GPU_RECOVERED_BANNER_MS: u64 = 10_000;

/// Upper bound on the composited layer stack (ui-ux §4.3 `+ Add Layer`).
pub const MAX_LAYERS: usize = 32;

/// `01` #7 / design §9.1: what the runtime must do **before** opening a
/// capture device, given the last probed [`PermissionState`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PermissionGate {
    /// Permission confirmed (or not required): open immediately.
    Proceed,
    /// [`PermissionState::Unknown`]: probe said nothing — open only after a
    /// deliberate OS prompt (never a silent open).
    PromptBeforeOpen,
    /// [`DeniedBy::Consent`]: an in-app consent re-request flow (the app's
    /// own toggle), not an OS dialog.
    InAppConsent,
    /// Denied by OS policy / TCC / portal: blocked until the user fixes it
    /// outside the app (remediation copy only, never auto-retried).
    Blocked(DeniedBy),
}

/// The unified I/O-bar CTA across the seven frozen [`SinkState`]s
/// (ui-ux §4.1, spec §6.4): exactly one action shows at a time.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Cta {
    /// `"Start"` — nothing running and no retry armed.
    Start,
    /// `"Starting…"` — activation requested, sink not yet confirmed live
    /// (M5 UX remediation Task 2 / UX-01). A transient progress state: it
    /// resolves to [`Cta::Stop`] once [`PipelinePort::active_sink`] reports
    /// the sink live, or to the matrix state when activation fails. Never
    /// the healthy green [`Cta::Start`].
    Starting,
    /// `"Stop"` — capture/sink running normally.
    Stop,
    /// `"Stop retrying"` — a sink retry backoff is armed
    /// ([`SinkRetryTimer::is_active`]); `UiCommand::StopRetrying` cancels.
    StopRetrying,
    /// No CTA button: `PermissionDenied` / `GpuDeviceLost` are
    /// remediation-only states — the remediation row / GPU banner carries
    /// the labelled action instead. The bar renders NO button for this
    /// state (UX-01 dead end removed: never a blank disabled button).
    None,
}

impl Cta {
    /// The frozen string key for this CTA ([`StrKey::CtaStart`]/
    /// [`StrKey::CtaStarting`]/[`StrKey::CtaStop`]/
    /// [`StrKey::CtaStopRetrying`]); `None` for [`Cta::None`].
    #[must_use]
    pub const fn label_key(self) -> Option<StrKey> {
        match self {
            Self::Start => Some(StrKey::CtaStart),
            Self::Starting => Some(StrKey::CtaStarting),
            Self::Stop => Some(StrKey::CtaStop),
            Self::StopRetrying => Some(StrKey::CtaStopRetrying),
            Self::None => None,
        }
    }
}

/// Two-phase `GpuDeviceLost` banner state (spec §6.6, ui-ux §4.2):
/// phase 1 while the device rebuilds, phase 2 after recovery with
/// third-party shaders paused until re-enabled.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GpuBannerPhase {
    /// No GPU incident: banner hidden.
    Hidden,
    /// Phase 1 — `"Recovering GPU…"` ([`StrKey::BannerRecoveringGpu`]).
    Recovering,
    /// Phase 2 — `"GPU Recovered — third-party shaders paused"`
    /// ([`StrKey::BannerGpuRecovered`]) with the `"Re-enable all"` button.
    Recovered,
}

/// Why a `Save & Quit` refused to quit (finding 5). The quit modal keeps
/// itself open and shows the reason; the draft stays dirty for a retry.
/// [`Self::Io`] carries the store's error text (a display mask, not a
/// frozen string — the frontend pairs it with
/// [`StrKey::QuitSaveFailedIo`]).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum QuitSaveFailure {
    /// `"Default"` is read-only — the draft must be saved under a new name
    /// first (the modal routes Save As for exactly this case).
    DefaultReadOnly,
    /// The store rejected the write (I/O or otherwise); `String` is the
    /// [`crate::app::persistence::SettingsError`] display text.
    Io(String),
}

/// The deterministic app core. See the module docs for the state split.
pub struct AppController {
    pipeline: Box<dyn PipelinePort>,
    store: SettingsStore,
    platform: HostPlatform,
    tables: StringTable,
    /// Registered manifests keyed by plugin id (the inspector + gizmo
    /// projection read params from here — never by `plugin_id` literal).
    manifests: HashMap<String, PluginManifest>,
    /// Device & View prefs: immediate, off-cadence persisted, never dirty.
    prefs: DeviceViewPrefs,
    // ---- Look draft (the only dirty-tracked state) ----
    layers: Vec<LayerInstance>,
    selected: Option<u64>,
    output_orientation: OutputOrientation,
    mirror_output: bool,
    matte_edge: MatteEdge,
    look_name: String,
    next_instance_id: u64,
    /// Persistent per-gizmo aspect locks (default `true`, spec §6.3).
    aspect_locks: HashMap<u64, bool>,
    // ---- Undo/Redo ring of immutable config snapshots ----
    undo: VecDeque<Arc<PipelineConfig>>,
    redo: Vec<Arc<PipelineConfig>>,
    /// Config snapshot taken when a gizmo drag started; the whole drag
    /// coalesces into the single entry already pushed (OPEN-UI-2).
    drag_baseline: Option<Arc<PipelineConfig>>,
    // ---- Publication state (OPEN-UI-2) ----
    /// Look draft changed since the last publish (cleared by
    /// [`Self::flush_frame_boundary`] — publication alone, finding 4).
    publish_pending: bool,
    /// The Look draft differs from what is saved on disk (the unsaved-Look
    /// star + quit protection). Set by every Look edit; cleared only by a
    /// successful save, a Load, or a Revert — NEVER by a frame publish.
    look_unsaved: bool,
    /// Prefs changed since the last publish (prefs feed the published
    /// config but never mark the *Look* dirty).
    prefs_pending: bool,
    // ---- View-model gating ----
    vm_revision: u64,
    /// The last built view model (finding 38): shared via `Arc` so the
    /// cached reuse path is an O(1) handle clone, never a deep clone of
    /// layers/gizmos/strings inside the render loop.
    built: Option<Arc<UiViewModel>>,
    next_telemetry_ms: u64,
    // ---- Sink status reaction (spec §6.4–§6.6, `01` #7) ----
    retry: SinkRetryTimer,
    last_sink: Option<SinkState>,
    /// The output sink actually live (finding 12), cached from
    /// [`PipelinePort::active_sink`] on every status poll — the Stop CTA
    /// derives from this, never from prefs + `Ready`.
    active_sink: Option<ActiveSink>,
    /// M5 UX remediation Task 2 (UX-01): activation requested (the shell
    /// noted it when it handled the Start CTA) but the sink is not yet
    /// confirmed live. Drives the transient [`Cta::Starting`] presentation;
    /// cleared on the next status poll once [`PipelinePort::active_sink`]
    /// reports the sink live or the sink state degrades (activation failed).
    activation_pending: bool,
    /// M10 popup presentation is live independently of a real output sink.
    /// This is UI state only; it never publishes an `ActiveSink`.
    preview_window_live: bool,
    /// Finding 17: the wire codec the capture device ACTUALLY negotiated,
    /// cached from [`PipelinePort::negotiated_wire_format`] on every status
    /// poll — the negotiated-mode display source, never the requested codec.
    negotiated_codec: Option<RawCaptureFormat>,
    /// Finding 19: the asset warnings seen on the last status poll. The
    /// pipeline retains warnings (no destructive drain) and the window no
    /// longer steals them, so the controller must notice when a poll brings
    /// NEW warnings and bump the revision — otherwise a cached VM would keep
    /// serving a stale `FilePicker.warning` and the notice would never reach
    /// the user.
    last_warnings: Option<Vec<LayerAssetWarning>>,
    permission: PermissionState,
    gpu_phase: GpuBannerPhase,
    /// UX-10 (Task 11): the monotonic deadline at which the phase-2
    /// recovered banner auto-dismisses ([`GPU_RECOVERED_BANNER_MS`] after
    /// the recovery transition); `None` when no banner is due to lapse.
    gpu_recovered_deadline_ms: Option<u64>,
    /// Per-plugin TDR trap counts (spec §6.6: ≥ 2 → "may crash again" copy).
    gpu_traps: HashMap<String, u32>,
    /// Plugin ids paused by the phase-2 banner.
    gpu_paused: Vec<String>,
    /// Per-layer user labels (M5 Task 11 residual: `LayerInstance` carries no
    /// label field, so the rail's Rename stores one here — draft-private).
    layer_labels: HashMap<u64, String>,
    /// `Measure Δ` A/B tracker (ui-ux §4.3): the T6 `MeasureDeltaTracker`
    /// logic reused, not duplicated (M5 Task 11 residual).
    measure_tracker: crate::app::diagnostics::MeasureDeltaTracker,
    /// Finding 15: the measured layer's enabled state at measurement start —
    /// restored on Complete/Cancel so the flow never permanently changes the
    /// user's layer state. `None` when no measurement is running.
    measure_delta_pre_enabled: Option<bool>,
    /// Why the last `Save & Quit` refused to quit (finding 5); the quit
    /// modal shows it and stays open. Cleared by `Cancel` / a successful
    /// save / a clean `SaveAndQuit`.
    quit_save_failure: Option<QuitSaveFailure>,
    /// Finding 35: display name of the most recent successful Load/Revert —
    /// consumed by the shell via [`Self::take_look_toast`] to show the
    /// `"Loaded 'X' — Undo"` toast (ui-ux §4.3).
    look_toast: Option<String>,
    /// Layers dropped by [`Self::apply_look_file`] because a Look file
    /// exceeded [`MAX_LAYERS`] (finding 23 diagnostics): the explicit cap is
    /// applied here rather than letting excess layers silently vanish
    /// downstream. `0` after every non-truncating load.
    look_truncated_count: usize,
    /// Finding 26: the `(name, issue)` of a corrupt / drifted / unreadable
    /// Look whose FIRST load surfaced a notice but left the draft untouched.
    /// Loading that same name again is the explicit acknowledgment that
    /// replaces the draft with the empty placeholder. Cleared by a confirmed
    /// load, any clean load, or a successful save.
    pending_load_issue: Option<(String, LoadIssue)>,
    /// Finding 26: why `settings.toml` fell back to defaults at startup —
    /// retained (never dropped) so the shell can surface the one-time notice.
    /// `None` on a clean or absent settings file.
    settings_issue: Option<LoadIssue>,
    /// Shared matte contour smoothing / anti-aliasing (`0.0..=1.0`).
    matte_smooth: f32,
    // ---- M6 Model Manager & Right Rail state (Device/View scope — never dirty) ----
    right_rail_tab: RightRailTab,
    ai_telemetry: AiTelemetryView,
    diagnostics_agg: DiagnosticsAggregator,
    model_error: Option<String>,
    // ---- M5b Plugin Manager state (Device/View scope — never dirty) ----
    plugin_manager: PluginManagerView,
    // ---- M7 Tier-2 Interactive Plugin diagnostics ----
    plugin_diagnostics: Vec<PluginDiagnostics>,
}
impl AppController {
    /// A controller over `pipeline` + `store` for `platform`. Loads
    /// `settings.toml` prefs (defaults on absence), starts on the read-only
    /// `"Default"` Look (empty layer stack), and publishes the initial
    /// config so the pipeline is never config-less.
    pub fn new(
        pipeline: Box<dyn PipelinePort>,
        store: SettingsStore,
        platform: HostPlatform,
    ) -> Self {
        let (prefs, issue) = store.load_settings();
        let mut controller = Self {
            pipeline,
            store,
            platform,
            tables: StringTable::new(),
            manifests: HashMap::new(),
            prefs,
            layers: Vec::new(),
            selected: None,
            output_orientation: OutputOrientation::Landscape,
            mirror_output: true,
            matte_edge: MatteEdge::default(),
            matte_smooth: 0.0,
            look_name: crate::app::persistence::DEFAULT_LOOK.to_owned(),
            next_instance_id: 1,
            aspect_locks: HashMap::new(),
            undo: VecDeque::new(),
            redo: Vec::new(),
            drag_baseline: None,
            publish_pending: false,
            look_unsaved: false,
            prefs_pending: false,
            vm_revision: 0,
            built: None,
            next_telemetry_ms: 0,
            retry: SinkRetryTimer::new(),
            last_sink: None,
            active_sink: None,
            activation_pending: false,
            preview_window_live: false,
            negotiated_codec: None,
            last_warnings: None,
            permission: PermissionState::Unknown,
            gpu_phase: GpuBannerPhase::Hidden,
            gpu_recovered_deadline_ms: None,
            gpu_traps: HashMap::new(),
            gpu_paused: Vec::new(),
            layer_labels: HashMap::new(),
            measure_tracker: crate::app::diagnostics::MeasureDeltaTracker::new(),
            measure_delta_pre_enabled: None,
            quit_save_failure: None,
            look_truncated_count: 0,
            pending_load_issue: None,
            look_toast: None,
            settings_issue: issue,
            right_rail_tab: RightRailTab::Inspector,
            ai_telemetry: AiTelemetryView::default(),
            diagnostics_agg: DiagnosticsAggregator::new(),
            model_error: None,
            plugin_manager: PluginManagerView::default(),
            plugin_diagnostics: Vec::new(),
        };
        controller.publish();
        controller
    }

    // ------------------------------------------------------------------
    // Registration & instantiation
    // ------------------------------------------------------------------

    /// Register a plugin manifest (idempotent by `manifest.id`; a re-register
    /// replaces). The inspector, gizmo projection, defaults, and file-picker
    /// extensions all read from here — zero `plugin_id` literals anywhere.
    pub fn register_manifest(&mut self, manifest: PluginManifest) {
        self.manifests.insert(manifest.id.clone(), manifest);
    }

    /// The registered manifest for `plugin_id`, if any.
    #[must_use]
    pub fn manifest(&self, plugin_id: &str) -> Option<&PluginManifest> {
        self.manifests.get(plugin_id)
    }

    /// Remove a registered plugin manifest (returns `true` if it was present).
    pub fn unregister_manifest(&mut self, plugin_id: &str) -> bool {
        let removed = self.manifests.remove(plugin_id).is_some();
        if removed {
            self.bump_revision();
        }
        removed
    }

    /// Strip all active layer instances belonging to `plugin_id` (used prior to
    /// hot-uninstall drain). Clears `selected_layer` if it pointed at a removed
    /// instance, marks the Look `*` dirty only if layers were removed, and
    /// immediately publishes the updated [`PipelineConfig`] so the pipeline
    /// releases GPU/AI references on the next frame boundary.
    pub fn remove_layers_by_plugin(&mut self, plugin_id: &str) -> usize {
        let removed_ids: Vec<u64> = self
            .layers
            .iter()
            .filter(|l| l.plugin_id == plugin_id)
            .map(|l| l.instance_id)
            .collect();
        if removed_ids.is_empty() {
            return 0;
        }
        self.push_undo();
        self.layers.retain(|l| l.plugin_id != plugin_id);
        for id in &removed_ids {
            self.aspect_locks.remove(id);
            self.layer_labels.remove(id);
        }
        if self.selected.is_some_and(|sel| removed_ids.contains(&sel)) {
            self.selected = None;
        }
        self.mark_dirty();
        self.publish();
        self.publish_pending = false;
        self.prefs_pending = false;
        removed_ids.len()
    }

    /// Instantiate a layer from the registered manifest with manifest
    /// defaults (never-reused, monotonically increasing instance ids).
    /// `None` when the plugin has no registered manifest **or** the stack is
    /// already at [`MAX_LAYERS`] (finding 23: the cap is enforced here, not
    /// only in the UI — excess layers would silently not render).
    pub fn instantiate_layer(&mut self, plugin_id: &str) -> Option<u64> {
        let manifest = self.manifests.get(plugin_id)?;
        if self.layers.len() >= MAX_LAYERS {
            return None;
        }
        // Finding 25: checked allocation — id-space exhaustion (only reachable
        // from a corrupt state) refuses instead of wrapping or panicking.
        let next = self.next_instance_id.checked_add(1)?;
        let id = self.next_instance_id;
        self.next_instance_id = next;
        let params = manifest
            .params
            .iter()
            .map(|param| (param.name().to_owned(), default_param_value(param)))
            .collect();
        let (kind, scope, blend, scale) = layer_defaults(manifest);
        let requires = manifest
            .requires
            .iter()
            .filter_map(|name| capability_from_name(name))
            .collect::<Vec<CapabilityId>>();
        let layer = LayerInstance {
            instance_id: id,
            plugin_id: plugin_id.to_owned(),
            kind,
            enabled: true,
            scope,
            opacity: 1.0,
            blend,
            scale,
            requires,
            params,
        };
        self.push_undo();
        self.layers.push(layer);
        self.selected = Some(id);
        self.mark_dirty();
        Some(id)
    }

    /// Remove a layer (and its aspect lock); `false` when unknown.
    pub fn remove_layer(&mut self, instance_id: u64) -> bool {
        let Some(pos) = self
            .layers
            .iter()
            .position(|l| l.instance_id == instance_id)
        else {
            return false;
        };
        self.push_undo();
        self.layers.remove(pos);
        self.aspect_locks.remove(&instance_id);
        if self.selected == Some(instance_id) {
            self.selected = None;
        }
        self.mark_dirty();
        true
    }

    /// Toggle a layer's enabled flag (undoable Look edit).
    pub fn set_layer_enabled(&mut self, instance_id: u64, enabled: bool) -> bool {
        let Some(pos) = self
            .layers
            .iter()
            .position(|l| l.instance_id == instance_id)
        else {
            return false;
        };
        if self.layers[pos].enabled == enabled {
            return true;
        }
        self.push_undo();
        self.layers[pos].enabled = enabled;
        self.mark_dirty();
        true
    }

    /// Set a layer's opacity (undoable Look edit, clamped 0.0..=1.0).
    pub fn set_layer_opacity(&mut self, instance_id: u64, opacity: f32) -> bool {
        let Some(pos) = self
            .layers
            .iter()
            .position(|l| l.instance_id == instance_id)
        else {
            return false;
        };
        let opacity = opacity.clamp(0.0, 1.0);
        if opacity.to_bits() == self.layers[pos].opacity.to_bits() {
            return true;
        }
        self.push_undo();
        self.layers[pos].opacity = opacity;
        self.mark_dirty();
        true
    }

    /// Matte edge feather/threshold (undoable Look edit, clamped like the
    /// core: feather `0..=32`, threshold `0.0..=1.0`).
    pub fn set_matte_edge(&mut self, edge: MatteEdge) {
        let edge = MatteEdge {
            feather_px: edge.feather_px.min(32),
            threshold: edge.threshold.clamp(0.0, 1.0),
        };
        if edge.feather_px == self.matte_edge.feather_px
            && edge.threshold.to_bits() == self.matte_edge.threshold.to_bits()
        {
            return;
        }
        self.push_undo();
        self.matte_edge = edge;
        self.mark_dirty();
    }

    /// Finding 40: the CURRENT matte edge (feather px + threshold) — the
    /// read path the frozen contract lacked, so the inspector's MatteEdge
    /// sliders render real state and Load / Undo / Redo are reflected.
    #[must_use]
    pub fn matte_edge(&self) -> MatteEdge {
        self.matte_edge
    }

    /// Sets shared matte contour smoothing / anti-aliasing strength (`0.0..=1.0`).
    /// Uniform write only — never reloads the ONNX model.
    pub fn set_matte_smooth(&mut self, smooth: f32) {
        let clamped = if smooth.is_nan() {
            0.0
        } else {
            smooth.clamp(0.0, 1.0)
        };
        if clamped.to_bits() == self.matte_smooth.to_bits() {
            return;
        }
        self.matte_smooth = clamped;
        self.pipeline.set_matte_smooth(clamped);
        self.bump_revision();
    }

    /// Returns the current shared matte contour smoothing strength (`0.0..=1.0`).
    #[must_use]
    pub fn matte_smooth(&self) -> f32 {
        self.matte_smooth
    }

    // ------------------------------------------------------------------
    // Read accessors (Tasks 9/10 render from these)
    // ------------------------------------------------------------------

    /// The currently selected layer id, if any.
    #[must_use]
    pub fn selected_layer(&self) -> Option<u64> {
        self.selected
    }

    /// `true` while the Look draft has **unsaved** edits (the unsaved-Look
    /// star, the quit protection at the window Close, and the quit modal).
    /// Finding 4: publication ([`Self::flush_frame_boundary`]) never clears
    /// this — only a successful save, a Load, or a Revert does. Use
    /// [`Self::publish_pending`] for the frame-boundary publish flag.
    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.look_unsaved
    }

    /// `true` while the Look draft has edits not yet published to the
    /// pipeline at a frame boundary ([`Self::flush_frame_boundary`]).
    #[must_use]
    pub fn publish_pending(&self) -> bool {
        self.publish_pending
    }

    /// Why the last `Save & Quit` refused to quit (finding 5), if it did.
    /// The quit modal renders this and stays open; [`QuitChoice::Cancel`],
    /// a successful save, or a clean draft clears it.
    #[must_use]
    pub fn quit_save_failure(&self) -> Option<&QuitSaveFailure> {
        self.quit_save_failure.as_ref()
    }

    /// Whether `Save & Quit` can proceed for the given Save As name (M5 UX
    /// remediation Task 4, review UX-08 / D2): the read-only `"Default"`
    /// Look needs a non-empty trimmed name, any other Look saves under its
    /// own name and is always enabled. The quit modal disables the button
    /// on `false` and gates Enter-submit on it — the UI never permits a
    /// click that can only fail.
    #[must_use]
    pub fn quit_save_enabled(&self, new_name: &str) -> bool {
        if self.look_name == crate::app::persistence::DEFAULT_LOOK {
            !new_name.trim().is_empty()
        } else {
            true
        }
    }

    /// Layers the most recent Look load had to drop to respect
    /// [`MAX_LAYERS`] (finding 23 diagnostics). `0` when the loaded Look fit
    /// (or no Look was loaded); the frontend pairs a non-zero value with a
    /// visible "Look truncated" notice.
    #[must_use]
    pub fn look_truncated_count(&self) -> usize {
        self.look_truncated_count
    }

    /// The `(name, issue)` of a corrupt / drifted / unreadable Look awaiting
    /// explicit acknowledgment (finding 26), if any. The shell renders this
    /// as a one-time notice (via
    /// [`crate::app::i18n::StringTable::load_issue_notice`]); loading `name`
    /// again acknowledges it, applies the empty placeholder, and clears it.
    #[must_use]
    pub fn pending_load_issue(&self) -> Option<&(String, LoadIssue)> {
        self.pending_load_issue.as_ref()
    }

    /// The current Look display name (`"Default"` until a user Look loads
    /// or saves).
    #[must_use]
    pub fn look_name(&self) -> &str {
        &self.look_name
    }

    /// Finding 35: consume the pending undo-toast payload — the display name
    /// of the most recently successfully loaded/reverted Look. The shell
    /// renders `"Loaded 'X' — Undo"` and owns the toast lifetime; `None` when
    /// no Look event is pending.
    pub fn take_look_toast(&mut self) -> Option<String> {
        self.look_toast.take()
    }

    /// Finding 26: why `settings.toml` fell back to defaults at startup
    /// (`None` on a clean or absent file). The shell surfaces this as the
    /// one-time notice; the issue is never silently dropped.
    #[must_use]
    pub fn settings_issue(&self) -> Option<LoadIssue> {
        self.settings_issue
    }

    /// All saved Look display names (`"Default"` first).
    pub fn list_looks(&self) -> Result<Vec<String>, crate::app::persistence::SettingsError> {
        self.store.list_looks()
    }

    /// The backing config store (Look listing, `--config-dir` plumbing).
    #[must_use]
    pub fn store(&self) -> &SettingsStore {
        &self.store
    }

    /// The current Device/View prefs.
    #[must_use]
    pub fn prefs(&self) -> &DeviceViewPrefs {
        &self.prefs
    }

    /// The output preset used by the active pipeline configuration.
    #[must_use]
    pub fn output_preset(&self) -> OutputPreset {
        match self.prefs.output_resolution {
            360 => OutputPreset::P360,
            720 => OutputPreset::P720,
            _ => OutputPreset::P1080,
        }
    }

    /// The output orientation used by the active pipeline configuration.
    #[must_use]
    pub fn output_orientation(&self) -> OutputOrientation {
        self.output_orientation
    }

    /// Set the output orientation and schedule config publication at the next
    /// frame boundary (no-op when unchanged).
    ///
    /// Rescales aspect-locked overlay rects (paired `position` + `size` `vec2`
    /// params) so their rendered pixel size and aspect ratio stay invariant
    /// across landscape/portrait switches instead of stretching with the frame.
    pub fn set_output_orientation(&mut self, orientation: OutputOrientation) {
        if self.output_orientation == orientation {
            return;
        }
        let preset = self.output_preset();
        let old_dims = preset.dimensions_for(self.output_orientation);
        self.output_orientation = orientation;
        let new_dims = preset.dimensions_for(orientation);
        self.rescale_layer_rects_for_output(old_dims, new_dims);
        self.prefs_pending = true;
        self.bump_revision();
    }

    fn rescale_layer_rects_for_output(&mut self, old_dims: (u32, u32), new_dims: (u32, u32)) {
        let (old_w, old_h) = (old_dims.0.max(1) as f32, old_dims.1.max(1) as f32);
        let (new_w, new_h) = (new_dims.0.max(1) as f32, new_dims.1.max(1) as f32);
        if (old_w - new_w).abs() < f32::EPSILON && (old_h - new_h).abs() < f32::EPSILON {
            return;
        }
        for layer in &mut self.layers {
            let locked = self
                .aspect_locks
                .get(&layer.instance_id)
                .copied()
                .unwrap_or(true);
            if !locked {
                continue;
            }
            let Some(manifest) = self.manifests.get(&layer.plugin_id) else {
                continue;
            };
            if paired_vec2_params(manifest).is_none() {
                continue;
            }
            let (Some(old_pos), Some(old_size)) = (
                layer
                    .params
                    .iter()
                    .find(|(n, _)| n == "position")
                    .and_then(|(_, v)| as_vec2(v)),
                layer
                    .params
                    .iter()
                    .find(|(n, _)| n == "size")
                    .and_then(|(_, v)| as_vec2(v)),
            ) else {
                continue;
            };
            // Keep pixel size invariant; shrink uniformly only if larger than the new frame.
            let raw_w = (old_size[0] * old_w) / new_w;
            let raw_h = (old_size[1] * old_h) / new_h;
            let fit = (1.0 / raw_w.max(1e-6)).min(1.0 / raw_h.max(1e-6)).min(1.0);
            let size = [raw_w * fit, raw_h * fit];
            let cx = old_pos[0] + old_size[0] * 0.5;
            let cy = old_pos[1] + old_size[1] * 0.5;
            let pos = [
                (cx - size[0] * 0.5).clamp(0.0, (1.0 - size[0]).max(0.0)),
                (cy - size[1] * 0.5).clamp(0.0, (1.0 - size[1]).max(0.0)),
            ];
            let (pos, size) = clamp_vec2_pair(Some(manifest), "position", pos, "size", size);
            for (name, val) in [("position", pos), ("size", size)] {
                if let Some(slot) = layer.params.iter_mut().find(|(n, _)| n == name) {
                    slot.1 = ParamValue::Vec2(val);
                }
            }
        }
    }

    /// Current `vm_revision` (advances only on state that changes the view).
    #[must_use]
    pub fn vm_revision(&self) -> u64 {
        self.vm_revision
    }

    /// Undo/Redo availability.
    #[must_use]
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    #[must_use]
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Undo ring depth (≤ [`UNDO_LIMIT`]).
    #[must_use]
    pub fn undo_depth(&self) -> usize {
        self.undo.len()
    }

    /// The last probed camera permission state.
    #[must_use]
    pub fn permission_state(&self) -> PermissionState {
        self.permission
    }

    /// `01` #7 / design §9.1 gate: what must happen before an open.
    #[must_use]
    pub fn permission_gate(&self) -> PermissionGate {
        match self.permission {
            PermissionState::Granted | PermissionState::NotRequired => PermissionGate::Proceed,
            PermissionState::Unknown => PermissionGate::PromptBeforeOpen,
            PermissionState::Denied(DeniedBy::Consent) => PermissionGate::InAppConsent,
            PermissionState::Denied(by) => PermissionGate::Blocked(by),
        }
    }

    /// Feed the latest probed permission state (runtime probes via
    /// `greencam_io::probe_capture_permission`, OS-blind here).
    pub fn set_permission_state(&mut self, state: PermissionState) {
        if self.permission == state {
            return;
        }
        self.permission = state;
        self.bump_revision();
    }

    /// The unified I/O-bar CTA for the current sink state + retry timer
    /// (ui-ux §4.1): `StopRetrying` whenever a backoff is armed, `None` for
    /// the two remediation-only states, `Stop` while a real output sink is
    /// live (finding 12 — derived from [`PipelinePort::active_sink`], never
    /// from prefs + `Ready`), `Starting` while an activation is in flight
    /// (M5 UX remediation Task 2 / UX-01), otherwise [`Cta::Start`].
    #[must_use]
    pub fn cta(&self) -> Cta {
        match self.last_sink {
            Some(SinkState::PermissionDenied { .. }) | Some(SinkState::GpuDeviceLost) => Cta::None,
            _ if self.retry.is_active() => Cta::StopRetrying,
            _ if self.active_sink.is_some() || self.preview_window_live => Cta::Stop,
            _ if self.activation_pending => Cta::Starting,
            _ => Cta::Start,
        }
    }

    /// M5 UX remediation Task 2 (UX-01): note that sink activation has been
    /// requested (the shell calls this when it handles the Start CTA and
    /// pushes `OutputCmd::Start`). The CTA shows [`Cta::Starting`] until
    /// [`PipelinePort::active_sink`] reports the sink live or the sink state
    /// degrades (activation failed) — both cleared on the next status poll.
    /// Idempotent: a second request while one is in flight changes nothing.
    pub fn note_activation_requested(&mut self) {
        if self.activation_pending {
            return;
        }
        self.activation_pending = true;
        self.bump_revision();
    }

    /// The output sink actually live right now (finding 12), cached from the
    /// pipeline on the last status poll. `None` when nothing is running.
    #[must_use]
    pub fn active_sink(&self) -> Option<&ActiveSink> {
        self.active_sink.as_ref()
    }

    /// Host platform supplied by the shell, without a `target_os` predicate.
    #[must_use]
    pub const fn platform(&self) -> HostPlatform {
        self.platform
    }

    /// Whether the M10 preview-window presentation is live. This is separate
    /// from [`Self::active_sink`] and never fabricates a sink identity.
    #[must_use]
    pub const fn preview_window_live(&self) -> bool {
        self.preview_window_live
    }

    /// Update popup presentation state after the shell opens or closes it.
    /// The revision bump keeps the CTA and tally from serving stale state.
    pub fn set_preview_window_live(&mut self, live: bool) {
        if self.preview_window_live == live {
            return;
        }
        self.preview_window_live = live;
        self.bump_revision();
    }

    /// The wire codec the capture device ACTUALLY negotiated (finding 17),
    /// cached from the pipeline on the last status poll. `None` when the
    /// backend reports none (mock or codec-blind backend) — the display must
    /// treat `None` as "unknown", never as a raw-codec claim.
    #[must_use]
    pub const fn negotiated_codec(&self) -> Option<RawCaptureFormat> {
        self.negotiated_codec
    }

    /// Whole seconds until the armed sink retry fires (ceil), for the
    /// `"retrying in Ns"` countdown.
    #[must_use]
    pub fn retry_countdown(&self, now_ms: u64) -> Option<u32> {
        self.retry.seconds_until_retry(now_ms)
    }

    /// The two-phase `GpuDeviceLost` banner phase (spec §6.6).
    #[must_use]
    pub fn gpu_banner_phase(&self) -> GpuBannerPhase {
        self.gpu_phase
    }

    /// TDR trap count for one plugin (spec §6.6).
    #[must_use]
    pub fn gpu_trap_count(&self, plugin_id: &str) -> u32 {
        self.gpu_traps.get(plugin_id).copied().unwrap_or(0)
    }

    /// Which re-enable copy a trapped shader shows: `"Re-enable all"` below
    /// the trap threshold, `"Re-enable (may crash again)"` at ≥ 2 traps.
    #[must_use]
    pub fn re_enable_key(&self, plugin_id: &str) -> StrKey {
        if self.gpu_trap_count(plugin_id) >= 2 {
            StrKey::ActionReEnableMayCrashAgain
        } else {
            StrKey::ActionReEnableAll
        }
    }

    /// The verbatim remediation string for the current sink state on this
    /// platform (`None` when no copy exists, e.g. Linux
    /// `ProducerNotConnected`).
    #[must_use]
    pub fn remediation(&self, state: &SinkState) -> Option<&'static str> {
        let denied_by = match state {
            SinkState::PermissionDenied { denied_by, .. } => Some(*denied_by),
            _ => None,
        };
        self.tables.remediation(state, denied_by, self.platform)
    }

    /// The copyable shell command inside a remediation string, if any
    /// (`AppEffect::CopyToClipboard` payload).
    #[must_use]
    pub fn copyable_command(&self, remediation: &str) -> Option<String> {
        crate::app::i18n::extract_copyable_command(remediation)
    }

    /// The user-facing string table (frozen labels; panels read it directly).
    #[must_use]
    pub fn strings(&self) -> &StringTable {
        &self.tables
    }

    // ---- M6 Model Manager & Right Rail accessors ----

    /// Active Right Rail tab (`Inspector` | `AI Models`).
    #[must_use]
    pub const fn right_rail_tab(&self) -> RightRailTab {
        self.right_rail_tab
    }

    /// Latest polled AI telemetry snapshot.
    #[must_use]
    pub fn ai_telemetry(&self) -> &AiTelemetryView {
        &self.ai_telemetry
    }

    /// Latest polled Plugin Manager snapshot.
    #[must_use]
    pub fn plugin_manager(&self) -> &PluginManagerView {
        &self.plugin_manager
    }

    /// Latest polled per-plugin lifecycle and trap diagnostics.
    #[must_use]
    pub fn plugin_diagnostics(&self) -> &[PluginDiagnostics] {
        &self.plugin_diagnostics
    }

    /// Record one Tier-2 `Control` (`wasmi`) stage duration (ns).
    pub fn record_control_stage(&mut self, control_ns: u32) {
        self.diagnostics_agg.record_control_stage(control_ns);
    }

    /// Most recent model import/validation error (e.g., `.pth` rejection).
    #[must_use]
    pub fn model_error(&self) -> Option<&str> {
        self.model_error.as_deref()
    }

    /// `true` when CPU-EP forces `ModelInputPreset::M256` (`M-C1`).
    #[must_use]
    pub const fn cpu_ep_clamped(&self) -> bool {
        self.ai_telemetry.cpu_ep_clamped
    }

    /// `true` when any enabled layer requires `CapabilityId::Matting`
    /// (`PersonCutout`, `scope != All`, or `requires = [Matting]`).
    #[must_use]
    pub fn effective_requires_matting(&self) -> bool {
        self.layers.iter().any(|layer| {
            layer.enabled
                && (layer.kind == LayerKind::PersonCutout
                    || layer.scope != LayerScope::All
                    || layer.requires.contains(&CapabilityId::Matting))
        })
    }

    /// `true` when at least one model is downloaded or manually imported.
    #[must_use]
    pub fn has_ready_model(&self) -> bool {
        !self.ai_telemetry.installed_models.is_empty()
            || self.prefs.rvm_onnx_path.is_some()
            || self.prefs.custom_onnx_path.is_some()
    }

    /// `true` when the `AI Models` tab should show its amber attention dot.
    #[must_use]
    pub fn ai_models_attention(&self) -> bool {
        self.effective_requires_matting() && !self.has_ready_model()
    }

    /// Recommended catalog model ID for the current hardware when matting lacks a model.
    #[must_use]
    pub fn missing_model_recommendation(&self) -> Option<&'static str> {
        if !self.ai_models_attention() {
            return None;
        }
        if self.ai_telemetry.cpu_ep_clamped || !self.ai_telemetry.gpu_provider_available {
            Some("matting.pp_humansegv2_lite.v1")
        } else if matches!(
            self.ai_telemetry.active_ep,
            Some(
                greencam_core::EpName::TensorRt
                    | greencam_core::EpName::Cuda
                    | greencam_core::EpName::MiGraphX
                    | greencam_core::EpName::Rocm
            )
        ) {
            Some("matting.ben3.v1")
        } else {
            Some("matting.pp_mattingv2.v1")
        }
    }

    /// `true` when the Inspector should show the shared `Cutout Edge` (`MatteEdge`) section.
    #[must_use]
    pub fn layer_shows_matte_edge(&self, instance_id: u64) -> bool {
        self.layers.iter().any(|l| {
            l.instance_id == instance_id
                && (l.kind == LayerKind::PersonCutout
                    || l.scope != LayerScope::All
                    || l.requires.contains(&CapabilityId::Matting))
        })
    }

    /// Instantiate the built-in `Person Cutout` matting layer (unblocked in M6).
    pub fn instantiate_builtin_person_cutout(&mut self) -> Option<u64> {
        if self.layers.len() >= MAX_LAYERS {
            return None;
        }
        let next = self.next_instance_id.checked_add(1)?;
        let id = self.next_instance_id;
        self.next_instance_id = next;
        let layer = LayerInstance {
            instance_id: id,
            plugin_id: "person-cutout".to_owned(),
            kind: LayerKind::PersonCutout,
            enabled: true,
            scope: LayerScope::All,
            opacity: 1.0,
            blend: BlendMode::SrcOver,
            scale: PassScale::Full,
            requires: vec![CapabilityId::Matting],
            params: Vec::new(),
        };
        self.push_undo();
        self.layers.push(layer);
        self.selected = Some(id);
        self.mark_dirty();
        Some(id)
    }

    /// Instantiate the built-in `Background Blur` matting layer (unblocked in M6).
    pub fn instantiate_builtin_background_blur(&mut self) -> Option<u64> {
        if self.layers.len() >= MAX_LAYERS {
            return None;
        }
        let next = self.next_instance_id.checked_add(1)?;
        let id = self.next_instance_id;
        self.next_instance_id = next;
        let layer = LayerInstance {
            instance_id: id,
            plugin_id: "background-blur".to_owned(),
            kind: LayerKind::Filter,
            enabled: true,
            scope: LayerScope::BackgroundOnly,
            opacity: 1.0,
            blend: BlendMode::Replace,
            scale: PassScale::Half,
            requires: vec![CapabilityId::Matting],
            params: vec![("radius".to_owned(), ParamValue::Slider(12.0))],
        };
        self.push_undo();
        self.layers.push(layer);
        self.selected = Some(id);
        self.mark_dirty();
        Some(id)
    }
    // ------------------------------------------------------------------
    // Command application (the single input channel, spec §6.3)
    // ------------------------------------------------------------------

    /// Apply one [`UiCommand`], returning the side effects the shell/runtime
    /// must execute. State changes are coalesced: at most one config
    /// publishes per frame boundary ([`Self::flush_frame_boundary`],
    /// OPEN-UI-2).
    pub fn apply(&mut self, cmd: UiCommand) -> Vec<AppEffect> {
        match cmd {
            UiCommand::SelectLayer(id) => self.on_select(id),
            UiCommand::SetLayerParam {
                instance_id,
                name,
                value,
            } => self.on_set_param(instance_id, &name, value),
            UiCommand::RequestLayerFilePick {
                instance_id,
                param_name,
            } => self.on_file_pick(instance_id, &param_name),
            UiCommand::UpdateLayerRect {
                instance_id,
                pos_param,
                pos,
                size_param,
                size,
                dragging,
            } => self.on_rect(instance_id, &pos_param, pos, &size_param, size, dragging),
            UiCommand::SetGizmoAspectLock {
                instance_id,
                locked,
            } => {
                self.aspect_locks.insert(instance_id, locked);
                self.bump_revision();
                Vec::new()
            }
            UiCommand::Look(action) => self.on_look(action),
            UiCommand::ResetLayerDefaults { instance_id } => {
                self.on_reset_layer(instance_id);
                Vec::new()
            }
            UiCommand::ResetAllDefaults => {
                self.on_reset_all();
                Vec::new()
            }
            UiCommand::StopRetrying => {
                self.retry.stop();
                self.bump_revision();
                Vec::new()
            }
            UiCommand::Quit(choice) => self.on_quit(choice),
            UiCommand::SetRightRailTab(tab) => {
                if self.right_rail_tab != tab {
                    self.right_rail_tab = tab;
                    self.bump_revision();
                }
                Vec::new()
            }
            UiCommand::SelectModel(model_id) => self.on_select_model(model_id),
            UiCommand::DownloadModel(model_id) => {
                self.model_error = None;
                self.pipeline
                    .model_manager_action(ModelManagerAction::Download(model_id));
                self.bump_revision();
                Vec::new()
            }
            UiCommand::CancelModelDownload(model_id) => {
                self.pipeline
                    .model_manager_action(ModelManagerAction::Cancel(model_id));
                self.bump_revision();
                Vec::new()
            }
            UiCommand::DeleteModel(model_id) => {
                if model_id == RVM_GUIDED_DESCRIPTOR.id {
                    self.prefs.rvm_onnx_path = None;
                } else if model_id == "custom" {
                    self.prefs.custom_onnx_path = None;
                }
                if self.prefs.model_id == model_id {
                    self.prefs.model_id.clear();
                }
                let _ = self.store.save_settings(&self.prefs);
                self.prefs_pending = true;
                self.pipeline
                    .model_manager_action(ModelManagerAction::Delete(model_id));
                self.bump_revision();
                Vec::new()
            }
            UiCommand::ConvertModel(model_id) => {
                let source = if model_id == RVM_GUIDED_DESCRIPTOR.id {
                    self.prefs.rvm_onnx_path.clone()
                } else if model_id == "custom" {
                    self.prefs.custom_onnx_path.clone()
                } else {
                    None
                };
                if let Some(source_path) = source {
                    self.model_error = None;
                    self.pipeline
                        .model_manager_action(ModelManagerAction::ImportAndConvert {
                            model_id,
                            source_path,
                            input_side: self.prefs.model_input,
                            export_fp16: true,
                        });
                    self.bump_revision();
                }
                Vec::new()
            }
            UiCommand::ConvertCustom {
                input_side,
                export_fp16,
            } => {
                if let Some(source_path) = self.prefs.custom_onnx_path.clone() {
                    self.model_error = None;
                    self.pipeline
                        .model_manager_action(ModelManagerAction::ImportAndConvert {
                            model_id: "custom".to_owned(),
                            source_path,
                            input_side,
                            export_fp16,
                        });
                    self.bump_revision();
                }
                Vec::new()
            }
            UiCommand::RequestModelFilePick(target) => {
                vec![AppEffect::OpenModelFilePicker { target }]
            }
            UiCommand::SetCustomModelPath { target, path } => {
                self.on_set_custom_model_path(target, path)
            }
            UiCommand::SetModelInputPreset(preset) => {
                let requested = match preset {
                    ModelInputPreset::M512 if !self.ai_telemetry.cpu_ep_clamped => 512,
                    _ => 256,
                };
                if self.prefs.model_input != requested {
                    self.prefs.model_input = requested;
                    let _ = self.store.save_settings(&self.prefs);
                    self.prefs_pending = true;
                    self.bump_revision();
                }
                Vec::new()
            }
            UiCommand::OpenExternalUrl(url) => vec![AppEffect::OpenExternalUrl(url)],
            UiCommand::LaunchSystemSetup => vec![AppEffect::LaunchVcamSetupHelper],
            UiCommand::StartPluginInstall {
                url,
                target_subpath,
            } => vec![AppEffect::StartPluginInstall {
                url,
                target_subpath,
            }],
            UiCommand::ConfirmRepoPluginSelection {
                job_id,
                selected_ids,
            } => vec![AppEffect::ConfirmRepoPluginSelection {
                job_id,
                selected_ids,
            }],
            UiCommand::DiscardRepoPluginSelection { job_id } => {
                vec![AppEffect::DiscardRepoPluginSelection { job_id }]
            }
            UiCommand::CancelPluginInstall { job_id } => {
                vec![AppEffect::CancelPluginInstall { job_id }]
            }
            UiCommand::UninstallPlugin { plugin_id } => {
                self.remove_layers_by_plugin(&plugin_id);
                vec![AppEffect::UninstallPlugin { plugin_id }]
            }
            UiCommand::CheckPluginUpdates => vec![AppEffect::CheckPluginUpdates],
            UiCommand::CancelPluginUpdateCheck => vec![AppEffect::CancelPluginUpdateCheck],
            UiCommand::ResetTrappedPlugin(plugin_id) => {
                self.bump_revision();
                vec![AppEffect::ResetTrappedPlugin(plugin_id)]
            }
        }
    }

    fn on_select_model(&mut self, model_id: String) -> Vec<AppEffect> {
        let user_path = if model_id == RVM_GUIDED_DESCRIPTOR.id {
            self.prefs.rvm_onnx_path.clone()
        } else if model_id == "custom" {
            self.prefs.custom_onnx_path.clone()
        } else {
            None
        };
        self.model_error = None;
        self.prefs.model_id = model_id.clone();
        let _ = self.store.save_settings(&self.prefs);
        self.prefs_pending = true;
        self.pipeline
            .model_manager_action(ModelManagerAction::Select {
                model_id: model_id.clone(),
                user_path: user_path.clone(),
            });
        self.bump_revision();
        vec![AppEffect::SelectAiModel {
            model_id,
            user_path,
        }]
    }

    fn on_set_custom_model_path(
        &mut self,
        target: ModelPickerTarget,
        path: Option<PathBuf>,
    ) -> Vec<AppEffect> {
        let had_ready = self.has_ready_model();
        let validated_path = match path {
            Some(p) => {
                let res = match target {
                    ModelPickerTarget::Rvm => import_rvm_onnx(&p),
                    ModelPickerTarget::CustomOnnx => import_custom_onnx(&p),
                };
                match res {
                    Ok(imported) => {
                        self.model_error = None;
                        Some(imported.canonical_path)
                    }
                    Err(err) => {
                        self.model_error = Some(match err {
                            greencam_core::PipelineError::ModelLoadFailed(msg) => msg.into_owned(),
                            other => other.to_string(),
                        });
                        self.bump_revision();
                        return Vec::new();
                    }
                }
            }
            None => {
                self.model_error = None;
                None
            }
        };

        let target_model_id = match target {
            ModelPickerTarget::Rvm => {
                self.prefs.rvm_onnx_path = validated_path.clone();
                RVM_GUIDED_DESCRIPTOR.id
            }
            ModelPickerTarget::CustomOnnx => {
                self.prefs.custom_onnx_path = validated_path.clone();
                "custom"
            }
        };
        let _ = self.store.save_settings(&self.prefs);
        self.prefs_pending = true;

        // Start local onnxsim conversion in the background when a new .onnx is imported.
        if let Some(canonical) = validated_path.as_ref() {
            self.pipeline
                .model_manager_action(ModelManagerAction::ImportAndConvert {
                    model_id: target_model_id.to_owned(),
                    source_path: canonical.clone(),
                    input_side: self.prefs.model_input,
                    export_fp16: true,
                });
        }

        // First-model auto-activation (ui-ux.md §7): when a matting layer is waiting
        // and no model was previously ready, activate the newly imported model immediately.
        if let Some(canonical) = validated_path {
            if !had_ready && self.effective_requires_matting() {
                self.prefs.model_id = target_model_id.to_owned();
                let _ = self.store.save_settings(&self.prefs);
                self.pipeline
                    .model_manager_action(ModelManagerAction::Select {
                        model_id: target_model_id.to_owned(),
                        user_path: Some(canonical.clone()),
                    });
                self.bump_revision();
                return vec![AppEffect::SelectAiModel {
                    model_id: target_model_id.to_owned(),
                    user_path: Some(canonical),
                }];
            }
        }
        self.bump_revision();
        Vec::new()
    }

    fn on_select(&mut self, id: Option<u64>) -> Vec<AppEffect> {
        let id = id.filter(|id| self.layers.iter().any(|l| l.instance_id == *id));
        if self.selected == id {
            return Vec::new();
        }
        self.selected = id;
        self.bump_revision();
        Vec::new()
    }

    fn on_set_param(&mut self, instance_id: u64, name: &str, value: ParamValue) -> Vec<AppEffect> {
        let Some(idx) = self
            .layers
            .iter()
            .position(|l| l.instance_id == instance_id)
        else {
            return Vec::new();
        };
        let plugin_id = self.layers[idx].plugin_id.clone();
        let known = self
            .manifest(plugin_id.as_str())
            .is_some_and(|m| m.params.iter().any(|p| p.name() == name));
        // Generic `preset_color` + `color` pairing (ui-ux.md §7, zero plugin_id hardcoding):
        // editing `color` switches `preset_color` to its `"Custom"` option in the same undo step.
        let custom_preset_switch = if name == "color" && matches!(value, ParamValue::Color(_)) {
            self.manifest(plugin_id.as_str())
                .and_then(paired_preset_color_custom_index)
        } else {
            None
        };
        let param_pos = self.layers[idx].params.iter().position(|(n, _)| n == name);
        match param_pos {
            Some(pos) => {
                if values_eq(&self.layers[idx].params[pos].1, &value) {
                    return Vec::new();
                }
                self.push_undo();
                self.layers[idx].params[pos].1 = value;
            }
            None if known => {
                self.push_undo();
                self.layers[idx].params.push((name.to_owned(), value));
            }
            // Unknown param on an unknown manifest: nothing to validate
            // against — ignore rather than corrupt the config.
            None => return Vec::new(),
        }
        if let Some(custom_idx) = custom_preset_switch {
            let preset_val = ParamValue::Choice(custom_idx);
            if let Some(slot) = self.layers[idx]
                .params
                .iter_mut()
                .find(|(n, _)| n == "preset_color")
            {
                slot.1 = preset_val;
            } else {
                self.layers[idx]
                    .params
                    .push(("preset_color".to_owned(), preset_val));
            }
        }
        self.mark_dirty();
        Vec::new()
    }

    fn on_file_pick(&mut self, instance_id: u64, param_name: &str) -> Vec<AppEffect> {
        let Some(layer) = self.layers.iter().find(|l| l.instance_id == instance_id) else {
            return Vec::new();
        };
        let extensions = self.manifest(layer.plugin_id.as_str()).and_then(|m| {
            m.params.iter().find_map(|p| match p {
                ParamDescriptor::File {
                    name, extensions, ..
                } if name == param_name => Some(extensions.clone()),
                _ => None,
            })
        });
        let Some(extensions) = extensions else {
            return Vec::new();
        };
        vec![AppEffect::OpenPluginFilePicker {
            instance_id,
            param_name: param_name.to_owned(),
            extensions,
        }]
    }

    /// Gizmo move/resize. The whole drag coalesces (OPEN-UI-2): the first
    /// update pushes ONE undo entry (the pre-drag snapshot) and every
    /// intermediate `dragging == true` update only mutates the draft; the
    /// frame boundary publishes at most one config; `dragging == false`
    /// closes the session.
    fn on_rect(
        &mut self,
        instance_id: u64,
        pos_param: &str,
        pos: [f32; 2],
        size_param: &str,
        size: [f32; 2],
        dragging: bool,
    ) -> Vec<AppEffect> {
        let Some(plugin_id) = self
            .layers
            .iter()
            .find(|l| l.instance_id == instance_id)
            .map(|l| l.plugin_id.clone())
        else {
            return Vec::new();
        };
        // Clamp to the manifest's declared vec2 bounds (generic: bounds come
        // from the descriptors, never from plugin ids).
        let (pos, size) =
            clamp_vec2_pair(self.manifest(&plugin_id), pos_param, pos, size_param, size);
        // No-op guard: never push an undo entry for an unchanged rect.
        let changed = {
            let layer = self
                .layers
                .iter()
                .find(|l| l.instance_id == instance_id)
                .expect("instance checked above");
            [(pos_param, pos), (size_param, size)]
                .iter()
                .any(|(name, value)| {
                    layer
                        .params
                        .iter()
                        .find(|(n, _)| n == name)
                        .is_some_and(|(_, current)| !values_eq(current, &ParamValue::Vec2(*value)))
                })
        };
        if !changed {
            // Finding 21: a zero-delta release must still close the rect
            // session — otherwise `drag_baseline` survives and the NEXT edit
            // merges into the previous drag instead of starting its own undo
            // entry.
            if !dragging {
                self.drag_baseline = None;
            }
            return Vec::new();
        }
        if self.drag_baseline.is_none() {
            // Drag start (or one-shot edit): the pre-edit snapshot is the
            // single undo entry for this whole interaction.
            let baseline = self.current_config_arc();
            self.drag_baseline = Some(baseline.clone());
            self.push_undo_arc(baseline);
        }
        let layer = self
            .layers
            .iter_mut()
            .find(|l| l.instance_id == instance_id)
            .expect("instance checked above");
        for (name, value) in [(pos_param, pos), (size_param, size)] {
            if let Some(slot) = layer.params.iter_mut().find(|(n, _)| n == name) {
                slot.1 = ParamValue::Vec2(value);
            }
        }
        if !dragging {
            self.drag_baseline = None;
        }
        self.mark_dirty();
        Vec::new()
    }

    fn on_reset_layer(&mut self, instance_id: u64) {
        let Some(layer) = self.layers.iter().find(|l| l.instance_id == instance_id) else {
            return;
        };
        let Some(manifest) = self.manifest(layer.plugin_id.as_str()) else {
            return;
        };
        let defaults: Vec<(String, ParamValue)> = manifest
            .params
            .iter()
            .map(|p| (p.name().to_owned(), default_param_value(p)))
            .collect();
        if layer.params == defaults {
            return;
        }
        self.push_undo();
        if let Some(layer) = self
            .layers
            .iter_mut()
            .find(|l| l.instance_id == instance_id)
        {
            layer.params = defaults;
        }
        self.mark_dirty();
    }

    fn on_reset_all(&mut self) {
        let resets: Vec<(usize, Vec<(String, ParamValue)>)> = self
            .layers
            .iter()
            .enumerate()
            .filter_map(|(i, layer)| {
                let manifest = self.manifest(layer.plugin_id.as_str())?;
                let defaults: Vec<(String, ParamValue)> = manifest
                    .params
                    .iter()
                    .map(|p| (p.name().to_owned(), default_param_value(p)))
                    .collect();
                (layer.params != defaults).then_some((i, defaults))
            })
            .collect();
        if resets.is_empty() {
            return;
        }
        self.push_undo();
        for (i, defaults) in resets {
            self.layers[i].params = defaults;
        }
        self.mark_dirty();
    }

    fn on_quit(&mut self, choice: QuitChoice) -> Vec<AppEffect> {
        match choice {
            QuitChoice::Cancel => {
                // A dismissed modal clears any stale save-failure copy.
                self.quit_save_failure = None;
                Vec::new()
            }
            QuitChoice::DiscardAndQuit => vec![AppEffect::QuitNow],
            QuitChoice::SaveAndQuit => {
                // Finding 5: quit ONLY after the save actually succeeded —
                // a failed save keeps the modal open (no `QuitNow`) with a
                // visible [`Self::quit_save_failure`] reason.
                if !self.look_unsaved {
                    self.quit_save_failure = None;
                    return vec![AppEffect::QuitNow];
                }
                if self.look_name == crate::app::persistence::DEFAULT_LOOK {
                    // `"Default"` is read-only: the frontend routes a dirty
                    // Default through Save As (the quit modal renders the
                    // name field for exactly this case). Refuse to quit.
                    self.quit_save_failure = Some(QuitSaveFailure::DefaultReadOnly);
                    return Vec::new();
                }
                let name = self.look_name.clone();
                match self.save_current_look(&name) {
                    Ok(()) => vec![AppEffect::QuitNow],
                    Err(err) => {
                        self.quit_save_failure = Some(QuitSaveFailure::Io(err.to_string()));
                        Vec::new()
                    }
                }
            }
        }
    }
    // ------------------------------------------------------------------
    // Look lifecycle (spec §6.3, `05` §7)
    // ------------------------------------------------------------------

    fn on_look(&mut self, action: LookAction) -> Vec<AppEffect> {
        match action {
            LookAction::Load { name } => {
                if let Ok(Some((look, issue))) = self.store.load_look(&name) {
                    match issue {
                        // Finding 26: corrupt / drifted / unreadable Look. The
                        // FIRST load only surfaces a notice (draft + file left
                        // untouched); loading the SAME name again is the
                        // explicit acknowledgment that replaces the draft with
                        // the empty placeholder.
                        Some(issue) => {
                            let confirmed = self
                                .pending_load_issue
                                .as_ref()
                                .is_some_and(|(n, i)| *n == name && *i == issue);
                            if confirmed {
                                self.push_undo();
                                self.apply_look_file(&look);
                                self.look_name = look.name;
                                self.publish_pending = true;
                                self.look_unsaved = false;
                                self.pending_load_issue = None;
                                // Finding 35: the placeholder load is a real
                                // draft replacement — the undo toast fires.
                                self.look_toast = Some(name.clone());
                                self.bump_revision();
                            } else {
                                self.pending_load_issue = Some((name, issue));
                                self.bump_revision();
                            }
                        }
                        // Clean load: apply and clear any stale notice.
                        None => {
                            self.push_undo();
                            self.apply_look_file(&look);
                            self.look_name = look.name;
                            // The draft now mirrors the saved file: nothing
                            // left to save, but the loaded config publishes.
                            self.publish_pending = true;
                            self.look_unsaved = false;
                            self.pending_load_issue = None;
                            // Finding 35: undo-toast payload (ui-ux §4.3).
                            self.look_toast = Some(name.clone());
                            self.bump_revision();
                        }
                    }
                }
                Vec::new()
            }
            LookAction::Save { name } => {
                // `"Default"` is read-only: Save redirects to Save As — the
                // frontend offers Save As for the built-in Look, so a Save
                // addressed to it is a no-op here (the store would reject it
                // with `DefaultReadOnly` regardless).
                if name == crate::app::persistence::DEFAULT_LOOK {
                    return Vec::new();
                }
                let _ = self.save_current_look(&name);
                Vec::new()
            }
            LookAction::SaveAs { name } => {
                let _ = self.save_current_look(&name);
                Vec::new()
            }
            LookAction::Revert => {
                self.push_undo();
                let issue = self.revert_draft();
                // Revert restores the saved state: the draft must publish,
                // but nothing is left unsaved.
                self.publish_pending = true;
                self.look_unsaved = false;
                match issue {
                    // Finding 35: Revert reloaded the current Look — toast.
                    None => self.look_toast = Some(self.look_name.clone()),
                    // Finding 26: the file could NOT be reloaded — the draft
                    // stays a placeholder, so the undo toast would lie. The
                    // notice re-arms instead (nothing was loaded; the file is
                    // left in place for Delete/overwrite).
                    Some(issue) => {
                        self.pending_load_issue = Some((self.look_name.clone(), issue));
                    }
                }
                self.bump_revision();
                Vec::new()
            }
            LookAction::Rename { from, to } => {
                if let Ok(renamed) = self.store.rename_look(&from, &to) {
                    if self.look_name == from {
                        self.look_name = renamed.name;
                    }
                    self.bump_revision();
                }
                Vec::new()
            }
            LookAction::Delete { name } => {
                if self.store.delete_look(&name).is_ok() {
                    self.bump_revision();
                }
                Vec::new()
            }
        }
    }

    /// Save the draft under `name`, clearing the unsaved-Look flag on
    /// success. Errors (read-only Default, I/O) leave the draft dirty for a
    /// retry — the quit path surfaces them via [`Self::quit_save_failure`]
    /// (finding 5).
    fn save_current_look(
        &mut self,
        name: &str,
    ) -> Result<(), crate::app::persistence::SettingsError> {
        let file = self.draft_to_look_file(name);
        self.store.save_look(&file)?;
        self.look_name = name.to_owned();
        self.look_unsaved = false;
        self.quit_save_failure = None;
        // A successful save supersedes any pending corrupt-Look notice
        // (finding 26): the draft is now persisted under a known name.
        self.pending_load_issue = None;
        self.bump_revision();
        Ok(())
    }

    /// Revert the draft to the last saved state: reload the current Look's
    /// file when it exists, otherwise reset to the pristine `"Default"`
    /// draft. Undoable (the caller pushed already). Returns [`Some`] issue
    /// when the current file could not be reloaded cleanly (finding 26: the
    /// issue is surfaced by the caller, never silently dropped).
    fn revert_draft(&mut self) -> Option<LoadIssue> {
        let name = self.look_name.clone();
        if name == crate::app::persistence::DEFAULT_LOOK {
            self.layers.clear();
            self.selected = None;
            self.mirror_output = true;
            self.matte_edge = MatteEdge::default();
            self.next_instance_id = 1;
            return None;
        }
        match self.store.load_look(&name) {
            Ok(Some((look, issue))) => {
                self.apply_look_file(&look);
                issue
            }
            _ => None,
        }
    }

    /// Apply a [`LookFile`] onto the draft: layers rebuilt against their
    /// registered manifests (params through the TOML ↔ `ParamValue`
    /// adapters), matte edge + mirror from the file, instance-id cursor from
    /// the file's recomputed value.
    fn apply_look_file(&mut self, look: &LookFile) {
        // Finding 23: a Look file can never exceed the pipeline's
        // [`MAX_LAYERS`] output capacity. Excess layers are truncated HERE —
        // explicitly and counted for diagnostics — instead of being silently
        // dropped downstream (`PluginHost::prepare_frame` / the compositor).
        self.look_truncated_count = look.layers.len().saturating_sub(MAX_LAYERS);
        self.layers = look
            .layers
            .iter()
            .take(MAX_LAYERS)
            .map(|snapshot| self.snapshot_to_layer(snapshot))
            .collect();
        self.selected = None;
        self.mirror_output = look.mirror_output;
        self.matte_edge = MatteEdge {
            feather_px: look.matte_edge.feather_px.min(32),
            threshold: look.matte_edge.threshold.clamp(0.0, 1.0),
        };
        self.next_instance_id = look.next_instance_id;
        self.drag_baseline = None;
    }

    fn snapshot_to_layer(&self, snapshot: &LayerSnapshot) -> LayerInstance {
        let manifest = self.manifest(&snapshot.plugin_id);
        let (kind, scope, blend, scale) = manifest.map(layer_defaults).unwrap_or((
            LayerKind::Overlay,
            LayerScope::All,
            BlendMode::SrcOver,
            PassScale::Full,
        ));
        let requires = manifest.map_or_else(Vec::new, |m| {
            m.requires
                .iter()
                .filter_map(|name| capability_from_name(name))
                .collect()
        });
        // Manifest order first (stable inspector/stack order), then any
        // stored extras the manifest no longer describes.
        let mut params: Vec<(String, ParamValue)> = Vec::new();
        if let Some(manifest) = manifest {
            for descriptor in &manifest.params {
                let name = descriptor.name();
                if let Some(raw) = snapshot.params.get(name) {
                    if let Some(value) = toml_to_param(Some(descriptor), raw) {
                        params.push((name.to_owned(), value));
                    }
                }
            }
        }
        for (name, raw) in &snapshot.params {
            if !params.iter().any(|(n, _)| n == name) {
                if let Some(value) = toml_to_param(None, raw) {
                    params.push((name.clone(), value));
                }
            }
        }
        LayerInstance {
            instance_id: snapshot.instance_id,
            plugin_id: snapshot.plugin_id.clone(),
            kind,
            enabled: snapshot.enabled,
            // Finding 16: the stored Advanced state wins over the manifest
            // default; an unknown/missing name falls back to it.
            scope: snapshot
                .scope
                .as_deref()
                .and_then(scope_from_str)
                .unwrap_or(scope),
            opacity: snapshot.opacity.clamp(0.0, 1.0),
            blend: snapshot
                .blend
                .as_deref()
                .and_then(blend_from_str)
                .unwrap_or(blend),
            scale: snapshot
                .scale
                .as_deref()
                .and_then(scale_from_str)
                .unwrap_or(scale),
            requires,
            params,
        }
    }

    fn draft_to_look_file(&self, name: &str) -> LookFile {
        let layers: Vec<LayerSnapshot> = self
            .layers
            .iter()
            .map(|layer| LayerSnapshot {
                instance_id: layer.instance_id,
                plugin_id: layer.plugin_id.clone(),
                enabled: layer.enabled,
                opacity: layer.opacity,
                // Finding 16: the editable Advanced state persists with the
                // Look (variant names; the controller owns the conversion).
                scope: Some(scope_to_str(layer.scope).to_owned()),
                blend: Some(blend_to_str(layer.blend).to_owned()),
                scale: Some(scale_to_str(layer.scale).to_owned()),
                params: layer
                    .params
                    .iter()
                    .map(|(n, v)| (n.clone(), param_to_toml(v)))
                    .collect(),
            })
            .collect();
        LookFile {
            schema_version: crate::app::persistence::SCHEMA_VERSION,
            name: name.to_owned(),
            next_instance_id: LookFile::recomputed_next_instance_id(&layers),
            mirror_output: self.mirror_output,
            matte_edge: MatteEdgePrefs {
                feather_px: self.matte_edge.feather_px,
                threshold: self.matte_edge.threshold,
            },
            layers,
        }
    }

    // ------------------------------------------------------------------
    // Undo / Redo (~50-step ring of immutable snapshots, spec §6.3)
    // ------------------------------------------------------------------

    /// Undo one step: restores the previous draft snapshot (Look edits,
    /// loads, resets, and whole gizmo drags are each one step).
    pub fn undo(&mut self) {
        let Some(prev) = self.undo.pop_back() else {
            return;
        };
        self.redo.push(self.current_config_arc());
        self.restore_snapshot(&prev);
    }

    /// Redo one step (cleared by any new edit).
    pub fn redo(&mut self) {
        let Some(next) = self.redo.pop() else {
            return;
        };
        self.undo.push_back(self.current_config_arc());
        if self.undo.len() > UNDO_LIMIT {
            self.undo.pop_front();
        }
        self.restore_snapshot(&next);
    }

    fn restore_snapshot(&mut self, cfg: &Arc<PipelineConfig>) {
        self.layers = cfg.layers.clone();
        self.matte_edge = cfg.matte_edge;
        self.mirror_output = cfg.mirror_output;
        self.drag_baseline = None;
        if !self
            .layers
            .iter()
            .any(|l| Some(l.instance_id) == self.selected)
        {
            self.selected = None;
        }
        self.publish_pending = true;
        self.look_unsaved = true;
        self.bump_revision();
    }

    fn push_undo(&mut self) {
        self.push_undo_arc(self.current_config_arc());
    }

    fn push_undo_arc(&mut self, cfg: Arc<PipelineConfig>) {
        self.undo.push_back(cfg);
        if self.undo.len() > UNDO_LIMIT {
            self.undo.pop_front();
        }
        self.redo.clear();
    }

    // ------------------------------------------------------------------
    // Device/View prefs (ui-ux §3: immediate, off-cadence, never dirty)
    // ------------------------------------------------------------------

    /// Apply Device/View prefs: persisted off-cadence via the store and
    /// folded into the next published config — but **never** marks the Look
    /// draft dirty and never pushes Undo.
    pub fn apply_device_prefs(
        &mut self,
        prefs: DeviceViewPrefs,
    ) -> Result<(), crate::app::persistence::SettingsError> {
        self.prefs = prefs.clone();
        let result = self.store.save_settings(&prefs);
        self.prefs_pending = true;
        self.bump_revision();
        result
    }

    /// Remember the final logical inner window size without dirty-tracking
    /// the Look or advancing the view model. Zero-sized windows are ignored.
    pub fn remember_window_size(
        &mut self,
        size: [u32; 2],
    ) -> Result<(), crate::app::persistence::SettingsError> {
        if size[0] == 0 || size[1] == 0 {
            return Ok(());
        }
        let mut prefs = self.prefs.clone();
        prefs.window_size = Some(size);
        self.store.save_settings(&prefs)?;
        self.prefs = prefs;
        Ok(())
    }

    // ------------------------------------------------------------------
    // Publication (OPEN-UI-2: ≤ 1 config snapshot per frame boundary)
    // ------------------------------------------------------------------

    /// Frame boundary: publish at most one immutable `Arc<PipelineConfig>`
    /// (Look draft and/or pending prefs), `None` when nothing changed since
    /// the last publish.
    pub fn flush_frame_boundary(&mut self) -> Option<Arc<PipelineConfig>> {
        if !self.publish_pending && !self.prefs_pending {
            return None;
        }
        self.publish_pending = false;
        self.prefs_pending = false;
        let cfg = self.current_config_arc();
        self.pipeline.publish_config(Arc::clone(&cfg));
        Some(cfg)
    }

    fn publish(&mut self) {
        let cfg = self.current_config_arc();
        self.pipeline.publish_config(cfg);
    }

    /// Build the immutable config snapshot from the Look draft + prefs.
    fn build_config(&self) -> PipelineConfig {
        let output_preset = self.output_preset();
        let model_input = if self.ai_telemetry.cpu_ep_clamped {
            ModelInputPreset::M256
        } else if self.prefs.model_input >= 512 {
            ModelInputPreset::M512
        } else {
            ModelInputPreset::M256
        };
        let aspect_mode = if self.prefs.aspect_fill {
            AspectMode::Fill
        } else {
            AspectMode::Fit
        };
        PipelineConfig {
            layers: self.layers.clone(),
            output_preset,
            output_orientation: self.output_orientation,
            model_input,
            aspect_mode,
            matte_edge: self.matte_edge,
            mirror_preview: self.prefs.mirror_preview,
            mirror_output: self.mirror_output,
            model_id: self.prefs.model_id.clone(),
        }
    }

    fn current_config_arc(&self) -> Arc<PipelineConfig> {
        Arc::new(self.build_config())
    }

    fn mark_dirty(&mut self) {
        self.publish_pending = true;
        self.look_unsaved = true;
        self.bump_revision();
    }

    fn bump_revision(&mut self) {
        self.vm_revision = self.vm_revision.saturating_add(1);
    }
    // ------------------------------------------------------------------
    // View model (spec §6.3: rebuild gated by vm_revision + ≤ 4 Hz timer)
    // ------------------------------------------------------------------

    /// Poll the status mailbox, feed the retry timer, and react to sink
    /// state transitions (the two-phase `GpuDeviceLost` banner). Returns
    /// the fresh snapshot for the caller to project into widgets.
    fn poll_status(&mut self, now_ms: u64) -> StatusSnapshot {
        let snap = self.pipeline.poll_status();
        // Finding 19: warnings the pipeline RETAINS (no destructive drain)
        // must still force a VM rebuild — otherwise a cached VM keeps
        // serving the stale `FilePicker.warning` and the notice never shows.
        if self.last_warnings.as_ref() != Some(&snap.asset_warnings) {
            self.last_warnings = Some(snap.asset_warnings.clone());
            self.bump_revision();
        }
        let state = &snap.sink_state;
        let previous = self.last_sink.replace(state.clone());
        self.retry.on_sink_state(state, now_ms);
        // Finding 12: cache the pipeline's real active-sink identity (the
        // Stop CTA derives from it, never from prefs + `Ready`).
        let active = self.pipeline.active_sink();
        // M5 UX remediation Task 2 (UX-01): an in-flight activation resolves
        // either way — sink confirmed live (`Starting` → `Stop` + live tally)
        // or the sink state degraded (activation failed → the matrix state).
        // The pending flag never survives resolution, so a healthy green
        // `Start` is never retained over a failed activation. (Checked before
        // the cache move below — `active` is not `Copy`.)
        if self.activation_pending && (active.is_some() || !matches!(state, SinkState::Ready)) {
            self.activation_pending = false;
            self.bump_revision();
        }
        if active != self.active_sink {
            self.active_sink = active;
            self.bump_revision();
        }
        // Finding 17: cache the wire codec the device ACTUALLY negotiated —
        // the negotiated-mode display follows it, never the requested codec.
        let codec = self.pipeline.negotiated_wire_format();
        if codec != self.negotiated_codec {
            self.negotiated_codec = codec;
            self.bump_revision();
        }
        // M6: poll AI telemetry & check first-model auto-activation.
        let had_ready = self.has_ready_model();
        let ai_snap = self.pipeline.poll_ai_telemetry();
        if ai_snap != self.ai_telemetry {
            let preprocess_changed = ai_snap.preprocess_ns != self.ai_telemetry.preprocess_ns;
            let inference_changed = ai_snap.inference_ns != self.ai_telemetry.inference_ns;
            let postprocess_changed = ai_snap.postprocess_ns != self.ai_telemetry.postprocess_ns;
            if preprocess_changed
                || inference_changed
                || postprocess_changed
                || ai_snap.cpu_ep_clamped != self.ai_telemetry.cpu_ep_clamped
            {
                self.diagnostics_agg.record_ai_stages(AiStageSample {
                    preprocess_ns: u32::try_from(ai_snap.preprocess_ns).unwrap_or(u32::MAX),
                    inference_ns: u32::try_from(ai_snap.inference_ns).unwrap_or(u32::MAX),
                    postprocess_ns: u32::try_from(ai_snap.postprocess_ns).unwrap_or(u32::MAX),
                    cpu_ep_fallback: ai_snap.cpu_ep_clamped,
                });
            }
            let first_installed = ai_snap.installed_models.first().cloned();
            self.ai_telemetry = ai_snap;
            if !had_ready && self.effective_requires_matting() {
                if let Some(first_id) = first_installed {
                    self.prefs.model_id = first_id.clone();
                    let _ = self.store.save_settings(&self.prefs);
                    self.prefs_pending = true;
                    self.pipeline
                        .model_manager_action(ModelManagerAction::Select {
                            model_id: first_id,
                            user_path: None,
                        });
                }
            }
            self.bump_revision();
        }
        // M5b: poll Plugin Manager snapshot.
        let pm_snap = self.pipeline.poll_plugin_manager_view();
        if pm_snap != self.plugin_manager {
            self.plugin_manager = pm_snap;
            self.bump_revision();
        }
        // M7: poll per-plugin lifecycle & trap diagnostics.
        let plugin_diag = self.pipeline.poll_plugin_diagnostics();
        if plugin_diag != self.plugin_diagnostics {
            self.plugin_diagnostics = plugin_diag;
            self.bump_revision();
        }
        // Finding 12: dispatch due retries through the one cancelable path —
        // `StopRetrying` cancels the timer, so a stopped ladder never fires.
        // Only the backoff class (DeviceBusy/DeviceLost) rebuilds an output
        // sink; the fixed re-probe class (ProducerNotConnected/
        // NeedsSystemInstall) is host-side and has no output command.
        if self.retry.retry_due(now_ms)
            && matches!(state, SinkState::DeviceBusy | SinkState::DeviceLost)
        {
            self.pipeline.send_output_cmd(OutputCmd::Retry);
        }
        let changed = previous.as_ref() != Some(state);
        if changed {
            match (previous.as_ref(), state) {
                (_, SinkState::GpuDeviceLost) => {
                    // Phase 1: device lost, recovery starting.
                    self.gpu_phase = GpuBannerPhase::Recovering;
                    self.gpu_recovered_deadline_ms = None;
                }
                (Some(SinkState::GpuDeviceLost), _) => {
                    // Phase 2: recovered — third-party shaders stay paused
                    // until re-enabled (spec §6.6). UX-10 (Task 11): the
                    // banner auto-dismisses [`GPU_RECOVERED_BANNER_MS`]
                    // after this transition (ui-ux §4.2).
                    self.gpu_phase = GpuBannerPhase::Recovered;
                    self.gpu_recovered_deadline_ms =
                        Some(now_ms.saturating_add(GPU_RECOVERED_BANNER_MS));
                    self.gpu_paused = self
                        .layers
                        .iter()
                        .map(|l| l.plugin_id.clone())
                        .filter(|id| !id.is_empty())
                        .collect::<std::collections::BTreeSet<_>>()
                        .into_iter()
                        .collect();
                }
                _ => {}
            }
            self.bump_revision();
        }
        // UX-10 (Task 11): the phase-2 banner lapses on the injected
        // monotonic clock (no wall-clock timer): once the deadline passes,
        // the recovered banner hides itself.
        if self.gpu_phase == GpuBannerPhase::Recovered
            && self
                .gpu_recovered_deadline_ms
                .is_some_and(|deadline| now_ms >= deadline)
        {
            self.gpu_phase = GpuBannerPhase::Hidden;
            self.gpu_recovered_deadline_ms = None;
            self.bump_revision();
        }
        snap
    }

    /// Rebuild (or reuse) the [`UiViewModel`]. Rebuilds when `vm_revision`
    /// advanced since the last build **or** the ≤ 4 Hz telemetry timer
    /// fires; telemetry-only rebuilds keep the revision (nothing stateful
    /// changed — countdowns and the like are recomputed, consumers skip).
    ///
    /// Finding 38: the result is an [`Arc`] handle — the cached reuse path
    /// clones the handle (O(1)), so a pass with no state change allocates no
    /// view-model data in the render loop.
    pub fn build_view_model(&mut self, now_ms: u64) -> Arc<UiViewModel> {
        let snap = self.poll_status(now_ms);
        let telemetry_due = now_ms >= self.next_telemetry_ms;
        let revision_advanced = self
            .built
            .as_ref()
            .is_none_or(|vm| vm.vm_revision != self.vm_revision);
        if self.built.is_some() && !revision_advanced && !telemetry_due {
            return self.built.clone().expect("checked is_some above");
        }
        self.next_telemetry_ms = now_ms.saturating_add(TELEMETRY_INTERVAL_MS);
        let gizmos = self.build_gizmos();
        let inspector = self.build_inspector(&snap);
        let capture_class = if self.prefs.capture_mjpg {
            CaptureClass::Mjpg30Hz
        } else {
            CaptureClass::RawYuv
        };
        let folded = self
            .diagnostics_agg
            .fold(std::time::Instant::now(), capture_class);
        // Finding 22 (ui-ux §Layer Order Convention): the rail is
        // FOREGROUND-first — `vm.layers[0]` is the highest config index
        // (drawn last / frontmost), the last row is config index 0
        // (background). `self.layers` stays background-first (the order the
        // GPU walks forward and the gizmo hit-test scans in reverse); the
        // projection reverses it for display.
        let layers: Vec<LayerRowView> = self
            .layers
            .iter()
            .rev()
            .map(|layer| {
                let diag = self
                    .plugin_diagnostics
                    .iter()
                    .find(|d| d.plugin_id == layer.plugin_id);
                let is_trapped = diag.is_some_and(|d| matches!(d.state, PluginState::Trapped));
                let is_idle_zero_gpu = layer.enabled
                    && layer.kind == LayerKind::Interactive
                    && !is_trapped
                    && folded
                        .layer(layer.instance_id)
                        .is_some_and(|badge| badge.passes == 0);
                LayerRowView {
                    instance_id: layer.instance_id,
                    plugin_id: layer.plugin_id.clone(),
                    enabled: layer.enabled,
                    // Finding 40: project the real state so consumers never
                    // render stale panel-local values.
                    opacity: layer.opacity,
                    scope: layer.scope,
                    blend: layer.blend,
                    scale: layer.scale,
                    is_trapped,
                    is_idle_zero_gpu,
                    last_trap_reason: diag.and_then(|d| d.last_trap_reason.clone()),
                }
            })
            .collect();
        let diagnostics = DiagnosticsView {
            ai_preprocess: folded.stage(greencam_core::StageId::Preprocess),
            ai_inference: folded.stage(greencam_core::StageId::Inference),
            ai_postprocess: folded.postprocess(),
            ai_decoupled_30hz: self.ai_telemetry.decoupled_30hz,
            ai_cpu_ep_fallback: folded.ai_cpu_ep_fallback(),
            gpu_gate_applicable: folded.gpu_gate_applicable(),
            control_stage: folded.stage(greencam_core::StageId::Control),
            plugin_diagnostics: self.plugin_diagnostics.clone(),
        };
        let vm = Arc::new(UiViewModel {
            vm_revision: self.vm_revision,
            layers,
            viewport: ViewportView { gizmos },
            inspector,
            diagnostics,
            host_banner: Default::default(),
            load_issue: self.pending_load_issue.clone(),
            right_rail_tab: self.right_rail_tab,
            ai_models_attention: self.ai_models_attention(),
            missing_model_recommendation: self.missing_model_recommendation().map(str::to_owned),
            cpu_ep_clamped: self.ai_telemetry.cpu_ep_clamped,
            ai_telemetry: self.ai_telemetry.clone(),
            plugin_manager: self.plugin_manager.clone(),
        });
        self.built = Some(vm.clone());
        vm
    }

    /// One gizmo per **enabled** layer whose manifest declares paired
    /// `position` + `size` `vec2` params — name-based detection, zero
    /// `plugin_id` hardcoding (spec §6.3). Bounds come from the descriptors;
    /// the aspect lock is the persistent per-instance state (default locked).
    fn build_gizmos(&self) -> Vec<ViewportGizmo> {
        let mut gizmos = Vec::new();
        for layer in self.layers.iter().filter(|l| l.enabled) {
            let Some(manifest) = self.manifest(&layer.plugin_id) else {
                continue;
            };
            let Some((pos_desc, size_desc)) = paired_vec2_params(manifest) else {
                continue;
            };
            let ParamDescriptor::Vec2 {
                min: pos_min,
                max: pos_max,
                ..
            } = pos_desc
            else {
                continue;
            };
            let ParamDescriptor::Vec2 {
                min: size_min,
                max: size_max,
                ..
            } = size_desc
            else {
                continue;
            };
            let Some([px, py]) = param_value(layer, "position").and_then(as_vec2) else {
                continue;
            };
            let Some([sx, sy]) = param_value(layer, "size").and_then(as_vec2) else {
                continue;
            };
            gizmos.push(ViewportGizmo {
                instance_id: layer.instance_id,
                label: self.plugin_display_name(&layer.plugin_id),
                selected: self.selected == Some(layer.instance_id),
                rect: [px, py, sx, sy],
                min_pos: *pos_min,
                max_pos: *pos_max,
                min_size: *size_min,
                max_size: *size_max,
                aspect_locked: self
                    .aspect_locks
                    .get(&layer.instance_id)
                    .copied()
                    .unwrap_or(true),
                pos_param_name: "position".to_owned(),
                size_param_name: "size".to_owned(),
            });
        }
        gizmos
    }

    /// Inspector widgets for the selected layer (empty for the global view —
    /// the frontend renders the global model/mask controls from [`StrKey`]s
    /// directly). Widgets project one manifest param each; paired `vec2`
    /// params project a single [`WidgetSpec::Vec2Rect`].
    fn build_inspector(&self, snap: &StatusSnapshot) -> Vec<WidgetSpec> {
        let Some(layer) = self
            .layers
            .iter()
            .find(|l| Some(l.instance_id) == self.selected)
        else {
            return Vec::new();
        };
        let Some(manifest) = self.manifest(&layer.plugin_id) else {
            return Vec::new();
        };
        let mut widgets = Vec::new();
        for descriptor in &manifest.params {
            match descriptor {
                ParamDescriptor::Slider {
                    name,
                    min,
                    max,
                    default,
                    ..
                } => {
                    let value = param_value(layer, name)
                        .and_then(as_f32_param)
                        .unwrap_or(*default);
                    widgets.push(WidgetSpec::Slider {
                        instance_id: layer.instance_id,
                        param_name: name.clone(),
                        min: *min,
                        max: *max,
                        value,
                    });
                }
                ParamDescriptor::Toggle { name, default, .. } => {
                    let value = param_value(layer, name)
                        .and_then(as_bool_param)
                        .unwrap_or(*default);
                    widgets.push(WidgetSpec::Toggle {
                        instance_id: layer.instance_id,
                        param_name: name.clone(),
                        value,
                    });
                }
                ParamDescriptor::Choice {
                    name,
                    options,
                    default,
                    ..
                } => {
                    let value = param_value(layer, name)
                        .and_then(as_i32_param)
                        .unwrap_or(*default);
                    widgets.push(WidgetSpec::Choice {
                        instance_id: layer.instance_id,
                        param_name: name.clone(),
                        options: options.clone(),
                        value,
                    });
                }
                ParamDescriptor::Color { name, default, .. } => {
                    let value = param_value(layer, name)
                        .and_then(as_color_param)
                        .unwrap_or(*default);
                    widgets.push(WidgetSpec::Color {
                        instance_id: layer.instance_id,
                        param_name: name.clone(),
                        value,
                    });
                }
                // Paired vec2 → one unified rect widget; unpaired vec2 has
                // no frozen widget shape (spec §6.3 covers the pair only).
                ParamDescriptor::Vec2 { name, .. } if name == "position" => {
                    if paired_vec2_params(manifest).is_some() {
                        widgets.push(self.vec2_rect_widget(layer, name));
                    }
                }
                ParamDescriptor::Vec2 { .. } => {}
                ParamDescriptor::File {
                    name, extensions, ..
                } => {
                    let value = param_value(layer, name).and_then(as_file_param).flatten();
                    let warning = snap
                        .asset_warnings
                        .iter()
                        .find(|w| w.instance_id == layer.instance_id)
                        .map(|w| w.detail.clone());
                    widgets.push(WidgetSpec::FilePicker {
                        instance_id: layer.instance_id,
                        param_name: name.clone(),
                        extensions: extensions.clone(),
                        value,
                        warning,
                    });
                }
            }
        }
        widgets
    }

    fn vec2_rect_widget(&self, layer: &LayerInstance, pos_param: &str) -> WidgetSpec {
        let pos = param_value(layer, pos_param)
            .and_then(as_vec2)
            .unwrap_or([0.0; 2]);
        let size = param_value(layer, "size")
            .and_then(as_vec2)
            .unwrap_or([0.0; 2]);
        WidgetSpec::Vec2Rect {
            instance_id: layer.instance_id,
            pos_param: pos_param.to_owned(),
            pos,
            size_param: "size".to_owned(),
            size,
            aspect_locked: self
                .aspect_locks
                .get(&layer.instance_id)
                .copied()
                .unwrap_or(true),
        }
    }

    // ------------------------------------------------------------------
    // Mask scope / M6 gating (ui-ux §4.3: M6-disabled controls stay disabled)
    // ------------------------------------------------------------------

    /// `true` when `scope` is live: all three scopes (`All`, `BG`, `FG`) are
    /// enabled in M6.
    #[must_use]
    pub fn mask_scope_supported(&self, _scope: LayerScope) -> bool {
        true
    }

    /// Set a layer's mask scope. `false` (no state change) when the scope
    /// is M6-gated or the layer is unknown.
    pub fn set_mask_scope(&mut self, instance_id: u64, scope: LayerScope) -> bool {
        if !self.mask_scope_supported(scope) {
            return false;
        }
        let Some(layer) = self.layers.iter().find(|l| l.instance_id == instance_id) else {
            return false;
        };
        if layer.scope == scope {
            return true;
        }
        self.push_undo();
        if let Some(layer) = self
            .layers
            .iter_mut()
            .find(|l| l.instance_id == instance_id)
        {
            layer.scope = scope;
        }
        self.mark_dirty();
        true
    }

    /// `true` when the built-in matting starters (`PersonCutout` /
    /// `Background Blur`) may be offered. Enabled in M6.
    #[must_use]
    pub fn m6_starters_enabled(&self) -> bool {
        true
    }

    // ------------------------------------------------------------------
    // GpuDeviceLost banner + TDR trap counts (spec §6.6)
    // ------------------------------------------------------------------

    /// Record one TDR trap for `plugin_id`; returns the running count
    /// (≥ 2 → the "may crash again" re-enable copy, ui-ux §4.2).
    pub fn record_shader_trap(&mut self, plugin_id: &str) -> u32 {
        let count = self.gpu_traps.entry(plugin_id.to_owned()).or_insert(0);
        *count = count.saturating_add(1);
        *count
    }

    /// Re-enable every shader the phase-2 banner paused: one
    /// [`AppEffect::UnquarantineShader`] per paused plugin, banner hidden,
    /// trap counts cleared (they are incident-scoped).
    pub fn re_enable_all(&mut self) -> Vec<AppEffect> {
        let effects = self
            .gpu_paused
            .iter()
            .map(|id| AppEffect::UnquarantineShader(id.clone()))
            .collect();
        self.gpu_paused.clear();
        self.gpu_traps.clear();
        self.gpu_phase = GpuBannerPhase::Hidden;
        self.bump_revision();
        effects
    }

    /// Re-enable one trapped shader (the per-row "may crash again" button).
    pub fn re_enable_shader(&mut self, plugin_id: &str) -> Vec<AppEffect> {
        self.gpu_paused.retain(|id| id != plugin_id);
        self.gpu_traps.remove(plugin_id);
        if self.gpu_paused.is_empty() {
            self.gpu_phase = GpuBannerPhase::Hidden;
        }
        self.bump_revision();
        vec![AppEffect::UnquarantineShader(plugin_id.to_owned())]
    }
}

// ---------------------------------------------------------------------------
// Layer-rail lifecycle mutators (M5 Task 11 residual, ui-ux §4.3/§4.5)
// ---------------------------------------------------------------------------
//
// The Task 10 panels emit Duplicate/Rename/Move/Measure Δ (layer rail) and
// Scale/Blend (inspector Advanced) as `LayerStackAction`/`InspectorAction`s;
// the Task 11 shell dispatched them as no-ops. These mutators are the
// designated translations. Each Look edit follows the existing discipline:
// one undo-ring entry per interaction + a frame-boundary publish
// (`flush_frame_boundary`), so pipeline reorders reuse cached pipelines
// (T12 `reorder_through_saved_look_reuses_cached_pipelines`).

impl AppController {
    /// Reorder a layer to rail position `rail_index` (0 = top of the rail =
    /// foreground anchor, per the ui-ux §Layer Order Convention). The internal
    /// `layers` stay background-first (index 0 = background, drawn first by
    /// the GPU), so the rail position is mapped onto the config index:
    /// `config = len - 1 - rail`. The rail emits exactly one `MoveLayer` per
    /// pointer drag on release, so one drag = one undo step here, matching the
    /// gizmo-drag coalescer. Out-of-range rail positions clamp; moving onto the
    /// current position is a no-op success. `false` when the layer is unknown.
    pub fn move_layer(&mut self, instance_id: u64, rail_index: usize) -> bool {
        let Some(from) = self
            .layers
            .iter()
            .position(|l| l.instance_id == instance_id)
        else {
            return false;
        };
        let len = self.layers.len();
        let rail = rail_index.min(len - 1);
        let to = len - 1 - rail;
        if to == from {
            return true;
        }
        self.push_undo();
        let layer = self.layers.remove(from);
        self.layers.insert(to, layer);
        self.mark_dirty();
        true
    }

    /// Clone a layer instance: same plugin/params/kind under a fresh
    /// never-reused id (the existing `next_instance_id` discipline), inserted
    /// adjacent to the source and selected. Undoable. `None` when unknown.
    pub fn duplicate_layer(&mut self, instance_id: u64) -> Option<u64> {
        let pos = self
            .layers
            .iter()
            .position(|l| l.instance_id == instance_id)?;
        // Finding 23: duplication is capped exactly like instantiation.
        if self.layers.len() >= MAX_LAYERS {
            return None;
        }
        let mut clone = self.layers[pos].clone();
        // Finding 25: checked allocation (same discipline as instantiate).
        let next = self.next_instance_id.checked_add(1)?;
        let id = self.next_instance_id;
        self.next_instance_id = next;
        clone.instance_id = id;
        self.push_undo();
        self.layers.insert(pos + 1, clone);
        self.selected = Some(id);
        self.mark_dirty();
        Some(id)
    }

    /// Store a user label for a layer (the rail's Rename; `LayerInstance`
    /// carries no label field, so the label is draft-private state). Names
    /// trim and blank names are rejected, mirroring the Look naming rules.
    /// Undoable: the edit joins the undo ring like every Look edit, but the
    /// ring carries `PipelineConfig` snapshots — restoring one does not roll
    /// the label map back (needs a core `LayerInstance` label field).
    /// `false` for blank names or unknown layers.
    pub fn rename_layer(&mut self, instance_id: u64, name: &str) -> bool {
        let name = name.trim();
        if name.is_empty() {
            return false;
        }
        if !self.layers.iter().any(|l| l.instance_id == instance_id) {
            return false;
        }
        if self
            .layer_labels
            .get(&instance_id)
            .is_some_and(|current| current == name)
        {
            return true;
        }
        self.push_undo();
        self.layer_labels.insert(instance_id, name.to_owned());
        self.mark_dirty();
        true
    }

    /// The user label for a layer, if it was renamed (`None` until then —
    /// [`Self::plugin_display_name`] supplies the fallback).
    #[must_use]
    pub fn layer_label(&self, instance_id: u64) -> Option<&str> {
        self.layer_labels.get(&instance_id).map(String::as_str)
    }

    /// Display name for a plugin: the manifest's author-defined `name` when
    /// registered, else the humanized id as a last resort. Namespaced ids
    /// (`owner-repo-internal`) must never be humanized into display text —
    /// the author-defined name is the display contract.
    #[must_use]
    pub fn plugin_display_name(&self, plugin_id: &str) -> String {
        self.manifests
            .get(plugin_id)
            .and_then(|m| m.name.clone())
            .unwrap_or_else(|| humanize(plugin_id))
    }

    /// Kick off the 30-off/30-on `Measure Δ` flow (ui-ux §4.3) for a layer:
    /// starts the T6 [`crate::app::diagnostics::MeasureDeltaTracker`] on the
    /// layer-off baseline and disables the layer when needed (the baseline
    /// requires it — one undo step, same discipline as
    /// [`Self::set_layer_enabled`]). The runtime feeds each frame via the
    /// tracker; [`Self::measure_delta_state`] exposes progress. `false` when
    /// the layer is unknown.
    pub fn measure_delta_start(&mut self, instance_id: u64) -> bool {
        let Some(pos) = self
            .layers
            .iter()
            .position(|l| l.instance_id == instance_id)
        else {
            return false;
        };
        self.measure_tracker.start(instance_id);
        // Finding 15: remember the pre-measurement state so Complete/Cancel
        // can restore it.
        self.measure_delta_pre_enabled = Some(self.layers[pos].enabled);
        if self.layers[pos].enabled {
            self.push_undo();
            self.layers[pos].enabled = false;
            self.mark_dirty();
        } else {
            self.bump_revision();
        }
        true
    }

    /// Snapshot of the running (or completed) `Measure Δ` measurement.
    #[must_use]
    pub fn measure_delta_state(&self) -> crate::app::diagnostics::MeasureDeltaState {
        *self.measure_tracker.state()
    }

    /// Finding 15: feed one rendered frame's REAL total-active time to the
    /// running `Measure Δ` measurement and apply the flow's state
    /// transitions: `BaselineComplete` re-enables the layer (the on phase
    /// needs it), and `Complete` restores the layer's pre-measurement
    /// enabled state. Idle (no measurement) is a no-op; a layer removed
    /// mid-measurement cancels it. Flow-driven transitions are not undo
    /// steps — the start's disable is the measurement's single undo entry.
    pub fn measure_delta_record(&mut self, total_active_ns: u32) {
        use crate::app::diagnostics::MeasureDeltaEvent;
        let Some(instance_id) = self.measure_tracker.state().instance_id else {
            return;
        };
        let Some(pos) = self
            .layers
            .iter()
            .position(|l| l.instance_id == instance_id)
        else {
            self.measure_tracker.cancel();
            self.measure_delta_pre_enabled = None;
            return;
        };
        match self
            .measure_tracker
            .record(total_active_ns, self.layers[pos].enabled)
        {
            MeasureDeltaEvent::BaselineComplete => {
                if !self.layers[pos].enabled {
                    self.layers[pos].enabled = true;
                    self.mark_dirty();
                    self.bump_revision();
                }
            }
            MeasureDeltaEvent::Complete { .. } => {
                if let Some(pre) = self.measure_delta_pre_enabled {
                    if self.layers[pos].enabled != pre {
                        self.layers[pos].enabled = pre;
                        self.mark_dirty();
                        self.bump_revision();
                    }
                }
                self.measure_delta_pre_enabled = None;
            }
            MeasureDeltaEvent::Idle
            | MeasureDeltaEvent::NeedBaseline
            | MeasureDeltaEvent::NeedActive => {}
        }
    }

    /// Finding 15: abandon the running measurement and restore the layer's
    /// pre-measurement enabled state.
    pub fn measure_delta_cancel(&mut self) {
        if let Some(instance_id) = self.measure_tracker.state().instance_id {
            if let Some(pre) = self.measure_delta_pre_enabled {
                if let Some(pos) = self
                    .layers
                    .iter()
                    .position(|l| l.instance_id == instance_id)
                {
                    if self.layers[pos].enabled != pre {
                        self.layers[pos].enabled = pre;
                        self.mark_dirty();
                        self.bump_revision();
                    }
                }
            }
        }
        self.measure_tracker.cancel();
        self.measure_delta_pre_enabled = None;
    }

    /// Set a layer's Advanced render scale (ui-ux §4.5: `1.0× | 0.5× |
    /// 0.25×`). Undoable Look edit; unchanged values push nothing. `false`
    /// when the layer is unknown.
    pub fn set_pass_scale(&mut self, instance_id: u64, scale: PassScale) -> bool {
        let Some(pos) = self
            .layers
            .iter()
            .position(|l| l.instance_id == instance_id)
        else {
            return false;
        };
        if self.layers[pos].scale == scale {
            return true;
        }
        self.push_undo();
        self.layers[pos].scale = scale;
        self.mark_dirty();
        true
    }

    /// Set a layer's Advanced blend mode (ui-ux §4.5: `SrcOver | Additive |
    /// Replace`; the panel hides the control when a Tier-1 manifest locks
    /// it). Undoable Look edit; unchanged values push nothing. `false` when
    /// the layer is unknown.
    pub fn set_blend_mode(&mut self, instance_id: u64, blend: BlendMode) -> bool {
        let Some(pos) = self
            .layers
            .iter()
            .position(|l| l.instance_id == instance_id)
        else {
            return false;
        };
        if self.layers[pos].blend == blend {
            return true;
        }
        self.push_undo();
        self.layers[pos].blend = blend;
        self.mark_dirty();
        true
    }

    /// Returns `(pos_param, size_param)` when `instance_id`'s manifest
    /// declares the paired `vec2` rect parameters (`position` + `size`).
    #[must_use]
    pub fn rect_param_pair(&self, instance_id: u64) -> Option<(String, String)> {
        let layer = self.layers.iter().find(|l| l.instance_id == instance_id)?;
        let manifest = self.manifest(&layer.plugin_id)?;
        let (pos, size) = paired_vec2_params(manifest)?;
        Some((pos.name().to_owned(), size.name().to_owned()))
    }

    /// The Look-draft `mirror_output` flag (drives the divergent-mirror
    /// caption, ui-ux §4.4, and the I/O-bar toggle).
    #[must_use]
    pub fn mirror_output(&self) -> bool {
        self.mirror_output
    }

    /// Set `mirror_output` with the device-prefs treatment (lead ruling,
    /// M5 Task 11 residual): immediate apply published at the next frame
    /// boundary via `prefs_pending` — never marks the Look draft dirty and
    /// never pushes Undo. Setting the current value is a no-op.
    pub fn set_mirror_output(&mut self, mirror: bool) {
        if self.mirror_output == mirror {
            return;
        }
        self.mirror_output = mirror;
        self.prefs_pending = true;
        self.bump_revision();
    }
}
// ---------------------------------------------------------------------------
// Param adapters — `ParamValue` ↔ `toml::Value`, owned at the controller
// boundary so persistence never learns the core param enums (spec §6.4).
// ---------------------------------------------------------------------------

/// Manifest default → [`ParamValue`] (`file` params default to the bundled
/// asset: `File(None)`).
fn default_param_value(descriptor: &ParamDescriptor) -> ParamValue {
    match descriptor {
        ParamDescriptor::Slider { default, .. } => ParamValue::Slider(*default),
        ParamDescriptor::Toggle { default, .. } => ParamValue::Toggle(*default),
        ParamDescriptor::Choice { default, .. } => ParamValue::Choice(*default),
        ParamDescriptor::Color { default, .. } => ParamValue::Color(*default),
        ParamDescriptor::Vec2 { default, .. } => ParamValue::Vec2(*default),
        ParamDescriptor::File { .. } => ParamValue::File(None),
    }
}

/// [`ParamValue`] → raw TOML. `File(None)` (bundled asset) stores as the
/// empty string; a picked path stores as its display string.
fn param_to_toml(value: &ParamValue) -> toml::Value {
    match value {
        ParamValue::Slider(f) => toml::Value::Float(f64::from(*f)),
        ParamValue::Toggle(b) => toml::Value::Boolean(*b),
        ParamValue::Choice(i) => toml::Value::Integer(i64::from(*i)),
        ParamValue::Color(c) => toml::Value::Array(
            c.iter()
                .map(|f| toml::Value::Float(f64::from(*f)))
                .collect::<Vec<_>>(),
        ),
        ParamValue::Vec2(v) => toml::Value::Array(
            v.iter()
                .map(|f| toml::Value::Float(f64::from(*f)))
                .collect::<Vec<_>>(),
        ),
        ParamValue::File(None) => toml::Value::String(String::new()),
        ParamValue::File(Some(path)) => toml::Value::String(path.to_string_lossy().into_owned()),
    }
}

/// Raw TOML → [`ParamValue`]. With the manifest descriptor the mapping is
/// exact; without one (a missing plugin's stored Look) the shape decides:
/// bool → toggle, int → choice, float → slider, 4-array → color, 2-array →
/// vec2, string → file (empty = bundled asset).
fn toml_to_param(descriptor: Option<&ParamDescriptor>, value: &toml::Value) -> Option<ParamValue> {
    match (descriptor, value) {
        (_, toml::Value::String(s)) => Some(ParamValue::File(if s.is_empty() {
            None
        } else {
            Some(PathBuf::from(s.as_str()))
        })),
        (Some(ParamDescriptor::Toggle { .. }), toml::Value::Boolean(b)) => {
            Some(ParamValue::Toggle(*b))
        }
        (None, toml::Value::Boolean(b)) => Some(ParamValue::Toggle(*b)),
        (Some(ParamDescriptor::Slider { .. }), v) => toml_f32(v).map(ParamValue::Slider),
        (None, toml::Value::Float(f)) => Some(ParamValue::Slider(*f as f32)),
        (Some(ParamDescriptor::Choice { .. }), toml::Value::Integer(i)) => {
            Some(ParamValue::Choice(*i as i32))
        }
        (None, toml::Value::Integer(i)) => Some(ParamValue::Choice(*i as i32)),
        (Some(ParamDescriptor::Color { .. }), v) => {
            let f = toml_floats(v)?;
            (f.len() == 4).then_some(ParamValue::Color([f[0], f[1], f[2], f[3]]))
        }
        (Some(ParamDescriptor::Vec2 { .. }), v) => {
            let f = toml_floats(v)?;
            (f.len() == 2).then_some(ParamValue::Vec2([f[0], f[1]]))
        }
        (None, toml::Value::Array(_)) => {
            let f = toml_floats(value)?;
            match f.len() {
                4 => Some(ParamValue::Color([f[0], f[1], f[2], f[3]])),
                2 => Some(ParamValue::Vec2([f[0], f[1]])),
                _ => None,
            }
        }
        _ => None,
    }
}

/// TOML number → `f32` (integer literals coerce, so a hand-edited
/// `strength = 1` still loads as a slider).
fn toml_f32(value: &toml::Value) -> Option<f32> {
    match value {
        toml::Value::Float(f) => Some(*f as f32),
        toml::Value::Integer(i) => Some(*i as f32),
        _ => None,
    }
}

/// All-elements-float array → `Vec<f32>`; `None` when not an array or any
/// element is not a number.
fn toml_floats(value: &toml::Value) -> Option<Vec<f32>> {
    value
        .as_array()
        .map(|items| items.iter().map(toml_f32).collect::<Option<Vec<_>>>())?
}

// ---------------------------------------------------------------------------
// Advanced layer-state adapters (finding 16) — core enum ↔ stored name
// ---------------------------------------------------------------------------
//
// The Look file stores the editable Advanced state as the core enum variant
// names (the manifest TOML convention: `blend = "Replace"`). An unknown or
// missing name falls back to the manifest defaults at the controller
// boundary — persistence never learns the core enums.

/// [`LayerScope`] → stored variant name.
fn scope_to_str(scope: LayerScope) -> &'static str {
    match scope {
        LayerScope::All => "All",
        LayerScope::BackgroundOnly => "BackgroundOnly",
        LayerScope::ForegroundOnly => "ForegroundOnly",
    }
}

/// Stored variant name → [`LayerScope`] (`None` when unknown).
fn scope_from_str(name: &str) -> Option<LayerScope> {
    match name {
        "All" => Some(LayerScope::All),
        "BackgroundOnly" => Some(LayerScope::BackgroundOnly),
        "ForegroundOnly" => Some(LayerScope::ForegroundOnly),
        _ => None,
    }
}

/// [`BlendMode`] → stored variant name.
fn blend_to_str(blend: BlendMode) -> &'static str {
    match blend {
        BlendMode::SrcOver => "SrcOver",
        BlendMode::Additive => "Additive",
        BlendMode::Replace => "Replace",
    }
}

/// Stored variant name → [`BlendMode`] (`None` when unknown).
fn blend_from_str(name: &str) -> Option<BlendMode> {
    match name {
        "SrcOver" => Some(BlendMode::SrcOver),
        "Additive" => Some(BlendMode::Additive),
        "Replace" => Some(BlendMode::Replace),
        _ => None,
    }
}

/// [`PassScale`] → stored variant name.
fn scale_to_str(scale: PassScale) -> &'static str {
    match scale {
        PassScale::Full => "Full",
        PassScale::Half => "Half",
        PassScale::Quarter => "Quarter",
    }
}

/// Stored variant name → [`PassScale`] (`None` when unknown).
fn scale_from_str(name: &str) -> Option<PassScale> {
    match name {
        "Full" => Some(PassScale::Full),
        "Half" => Some(PassScale::Half),
        "Quarter" => Some(PassScale::Quarter),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Param-value accessors & comparison
// ---------------------------------------------------------------------------

fn param_value<'a>(layer: &'a LayerInstance, name: &str) -> Option<&'a ParamValue> {
    layer.params.iter().find(|(n, _)| n == name).map(|(_, v)| v)
}

fn as_vec2(value: &ParamValue) -> Option<[f32; 2]> {
    match value {
        ParamValue::Vec2(v) => Some(*v),
        _ => None,
    }
}

fn as_f32_param(value: &ParamValue) -> Option<f32> {
    match value {
        ParamValue::Slider(f) => Some(*f),
        _ => None,
    }
}

fn as_bool_param(value: &ParamValue) -> Option<bool> {
    match value {
        ParamValue::Toggle(b) => Some(*b),
        _ => None,
    }
}

fn as_i32_param(value: &ParamValue) -> Option<i32> {
    match value {
        ParamValue::Choice(i) => Some(*i),
        _ => None,
    }
}

fn as_color_param(value: &ParamValue) -> Option<[f32; 4]> {
    match value {
        ParamValue::Color(c) => Some(*c),
        _ => None,
    }
}

fn as_file_param(value: &ParamValue) -> Option<Option<PathBuf>> {
    match value {
        ParamValue::File(p) => Some(p.clone()),
        _ => None,
    }
}

/// NaN-safe param equality: `f32` compares by `to_bits` so a NaN draft
/// value never spuriously marks dirty (and never spuriously compares
/// equal to a *different* NaN payload — bits are the honest identity).
fn values_eq(a: &ParamValue, b: &ParamValue) -> bool {
    match (a, b) {
        (ParamValue::Slider(x), ParamValue::Slider(y)) => x.to_bits() == y.to_bits(),
        (ParamValue::Toggle(x), ParamValue::Toggle(y)) => x == y,
        (ParamValue::Choice(x), ParamValue::Choice(y)) => x == y,
        (ParamValue::Color(x), ParamValue::Color(y)) => {
            x.iter().zip(y).all(|(p, q)| p.to_bits() == q.to_bits())
        }
        (ParamValue::Vec2(x), ParamValue::Vec2(y)) => {
            x.iter().zip(y).all(|(p, q)| p.to_bits() == q.to_bits())
        }
        (ParamValue::File(x), ParamValue::File(y)) => x == y,
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// Manifest projection helpers (all name-based; zero plugin_id hardcoding)
// ---------------------------------------------------------------------------

/// The paired `position` + `size` `vec2` descriptors, when the manifest
/// declares both (the gizmo / [`WidgetSpec::Vec2Rect`] trigger).
fn paired_vec2_params(manifest: &PluginManifest) -> Option<(&ParamDescriptor, &ParamDescriptor)> {
    let find = |name: &str| {
        manifest
            .params
            .iter()
            .find(|p| matches!(p, ParamDescriptor::Vec2 { name: n, .. } if n == name))
    };
    Some((find("position")?, find("size")?))
}

/// Generic manifest-driven pairing (`ui-ux.md` §7, zero `plugin_id` hardcoding):
/// when a manifest declares both `preset_color` (`Choice` containing `"Custom"`)
/// and a `Color` param named `"color"`, returns the option index of `"Custom"`.
fn paired_preset_color_custom_index(manifest: &PluginManifest) -> Option<i32> {
    let has_color = manifest
        .params
        .iter()
        .any(|p| matches!(p, ParamDescriptor::Color { name, .. } if name == "color"));
    if !has_color {
        return None;
    }
    manifest.params.iter().find_map(|p| match p {
        ParamDescriptor::Choice { name, options, .. } if name == "preset_color" => options
            .iter()
            .position(|opt| opt == "Custom")
            .and_then(|idx| i32::try_from(idx).ok()),
        _ => None,
    })
}

/// Clamp a rect edit to the manifest's declared vec2 bounds (per axis);
/// unbounded params pass through.
fn clamp_vec2_pair(
    manifest: Option<&PluginManifest>,
    pos_param: &str,
    pos: [f32; 2],
    size_param: &str,
    size: [f32; 2],
) -> ([f32; 2], [f32; 2]) {
    let bounds = |name: &str| {
        manifest.and_then(|m| {
            m.params.iter().find_map(|p| match p {
                ParamDescriptor::Vec2 {
                    name: n, min, max, ..
                } if n == name => Some((*min, *max)),
                _ => None,
            })
        })
    };
    let clamp = |v: [f32; 2], name: &str| match bounds(name) {
        Some((min, max)) => [v[0].clamp(min[0], max[0]), v[1].clamp(min[1], max[1])],
        None => v,
    };
    (clamp(pos, pos_param), clamp(size, size_param))
}

/// Kind/scope/blend/scale defaults for a freshly instantiated layer
/// (mirrors `PluginRegistry`'s default-layer rules: explicit manifest kind,
/// inferred when omitted; filter scope/blend from `shaders[0]`).
fn layer_defaults(manifest: &PluginManifest) -> (LayerKind, LayerScope, BlendMode, PassScale) {
    let kind = manifest.kind.unwrap_or(if manifest.wasm.is_some() {
        LayerKind::Interactive
    } else if manifest.shaders.is_empty() {
        LayerKind::Overlay
    } else {
        LayerKind::Filter
    });
    if kind == LayerKind::Interactive {
        if let Some(entry) = manifest.shaders.first() {
            return (
                kind,
                entry.scope,
                entry.blend.unwrap_or(BlendMode::SrcOver),
                pass_scale_of(entry.scale),
            );
        }
    }
    if kind == LayerKind::Filter {
        if let Some(entry) = manifest.shaders.first() {
            return (
                kind,
                entry.scope,
                entry.blend.unwrap_or(BlendMode::Replace),
                pass_scale_of(entry.scale),
            );
        }
    }
    (kind, LayerScope::All, BlendMode::SrcOver, PassScale::Full)
}

fn pass_scale_of(scale: f32) -> PassScale {
    if (scale - 0.25).abs() < f32::EPSILON {
        PassScale::Quarter
    } else if (scale - 0.5).abs() < f32::EPSILON {
        PassScale::Half
    } else {
        PassScale::Full
    }
}

/// Plugin slug → display label ("image-sticker" → "Image Sticker").
fn humanize(plugin_id: &str) -> String {
    plugin_id
        .split(['-', '_', ' '])
        .filter(|word| !word.is_empty())
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

// ---------------------------------------------------------------------------
// UX-09 (Task 12): "Fit window to preview" window geometry
// ---------------------------------------------------------------------------

/// Inputs for the one-shot window-fit computation. Sizes are PHYSICAL
/// pixels except the chrome (egui points — the shell's layout constants) and
/// the UI scale (read from the controller's own [`DeviceViewPrefs`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindowFitInput {
    /// Current window inner size, physical pixels.
    pub inner_px: (u32, u32),
    /// OS display scale (`Window::scale_factor`).
    pub os_scale: f32,
    /// ACTUAL output aspect (width, height in pixels — the ratio only): the
    /// negotiated capture dims the compositor target shares.
    pub output_aspect_px: (u32, u32),
    /// Chrome subtracted from the window WIDTH, egui points: the current
    /// tier's visible rails (Wide/Standard: left+right; Compact: right only;
    /// Narrow: the 28 px drawer gutter) — never a tier switch.
    pub chrome_w_pts: f32,
    /// Chrome subtracted from the window HEIGHT, egui points: I/O bar +
    /// persistent banner + diagnostics strip/drawer + viewport toolbar.
    pub chrome_h_pts: f32,
    /// Monitor usable work area, physical pixels; `None` = no clamp bound
    /// (winit 0.30 reports no monitor on Wayland).
    pub work_area_px: Option<(u32, u32)>,
}

/// The computed one-shot target.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindowFitTarget {
    /// Target inner width, physical pixels (what `window.rs` requests once).
    pub width_px: u32,
    /// Target inner height, physical pixels.
    pub height_px: u32,
    /// `true` when an exact aspect fit is impossible — the work-area clamp
    /// applied, or the window has no usable stage. The shell shows the
    /// non-blocking explanation; center-fit (Task 10) remains the fallback.
    pub imprecise: bool,
}

/// Narrowest inner window width the viewport window-lock will target, in
/// egui points: below it the stage cannot hold a usable preview. The
/// controller converts it by os_scale × ui_scale like the chrome inputs.
pub const MIN_WINDOW_WIDTH_PTS: f32 = 800.0;

impl AppController {
    /// UX-09 (Task 12): plan the "Fit window to preview" target — the
    /// NEAREST inner size to the current window whose viewport stage matches
    /// the output aspect (no avoidable letterbox), clamped to the monitor
    /// work area. The math: the target stage lies on the line
    /// `{stage_w = aspect · stage_h}`; the nearest point to the current stage
    /// is its Euclidean projection (chrome offsets are a translation, so the
    /// window-space distance is identical, and uniform scale commutes with
    /// the projection — the whole computation runs in physical pixels).
    ///
    /// PURE: never mutates device prefs, the Look draft, the dirty state, or
    /// the undo ring, and never touches camera/output resolution or aspect
    /// mode (acceptance: "dirty state and output config untouched"). The UI
    /// scale comes from the controller's own prefs; the OS scale and work
    /// area are supplied by the windowed shell.
    pub fn plan_window_fit(&self, input: &WindowFitInput) -> WindowFitTarget {
        let scale = input.os_scale * self.prefs().ui_scale;
        let chrome_w = input.chrome_w_pts * scale;
        let chrome_h = input.chrome_h_pts * scale;
        let inner_w = input.inner_px.0 as f32;
        let inner_h = input.inner_px.1 as f32;
        let stage_w = inner_w - chrome_w;
        let stage_h = inner_h - chrome_h;
        if !(stage_w > 0.0 && stage_h > 0.0) {
            // No usable stage (window smaller than its own chrome): keep the
            // current size and report the exact fit impossible.
            return WindowFitTarget {
                width_px: input.inner_px.0.max(1),
                height_px: input.inner_px.1.max(1),
                imprecise: true,
            };
        }
        let aspect =
            (input.output_aspect_px.0.max(1) as f32) / (input.output_aspect_px.1.max(1) as f32);
        // Projection of the current stage onto the aspect line: the
        // residual (stage_w', stage_h') satisfies stage_w' = aspect·stage_h'
        // and is orthogonal to the line direction (aspect, 1).
        let target_h = (aspect * stage_w + stage_h) / (aspect * aspect + 1.0);
        let mut width = aspect * target_h + chrome_w;
        let mut height = target_h + chrome_h;
        let mut imprecise = false;
        if let Some((work_w, work_h)) = input.work_area_px {
            let work_w = work_w as f32;
            let work_h = work_h as f32;
            // Per-axis clamp: a clamped axis leaves unavoidable letterbox —
            // the honest WM fallback (Review Focus #4), never a retry.
            if width > work_w {
                width = work_w.max(1.0);
                imprecise = true;
            }
            if height > work_h {
                height = work_h.max(1.0);
                imprecise = true;
            }
        }
        WindowFitTarget {
            width_px: width.round().max(1.0) as u32,
            height_px: height.round().max(1.0) as u32,
            imprecise,
        }
    }

    /// VL (Task 1): plan the viewport window-lock target — PRESERVE the
    /// current inner width and derive the height that lands the viewport
    /// stage on the output aspect: `height = (width − chrome_w) / aspect +
    /// chrome_h`. Unlike the fit projection (which moves both axes), the
    /// lock only ever moves the HEIGHT, so every width clamp stays
    /// aspect-exact. The floor ([`MIN_WINDOW_WIDTH_PTS`]) and the work area
    /// shrink WIDTH, never height, and the floor outranks the work area —
    /// when the work area is smaller than the floor needs, the floor wins
    /// and the derived height may exceed it (`imprecise`).
    ///
    /// PURE: never mutates device prefs, the Look draft, the dirty state, or
    /// the undo ring, and never touches camera/output resolution or aspect
    /// mode. The UI scale comes from the controller's own prefs; the OS
    /// scale and work area are supplied by the windowed shell.
    pub fn plan_window_lock(&self, input: &WindowFitInput) -> WindowFitTarget {
        let scale = input.os_scale * self.prefs().ui_scale;
        let chrome_w = input.chrome_w_pts * scale;
        let chrome_h = input.chrome_h_pts * scale;
        let inner_w = input.inner_px.0 as f32;
        let stage_w = inner_w - chrome_w;
        if stage_w <= 0.0 {
            // No usable stage width (window narrower than its chrome): keep
            // the current size and report the exact lock impossible.
            return WindowFitTarget {
                width_px: input.inner_px.0.max(1),
                height_px: input.inner_px.1.max(1),
                imprecise: true,
            };
        }
        let aspect =
            (input.output_aspect_px.0.max(1) as f32) / (input.output_aspect_px.1.max(1) as f32);
        let floor_w = MIN_WINDOW_WIDTH_PTS * scale;
        // The width is preserved (floored); the height is derived from it,
        // so the stage lands exactly on the aspect.
        let mut width = inner_w.max(floor_w);
        let mut height = (width - chrome_w) / aspect + chrome_h;
        let mut imprecise = false;
        if let Some((work_w, work_h)) = input.work_area_px {
            let work_w = work_w as f32;
            let work_h = work_h as f32;
            // The work area shrinks WIDTH only — the widest window whose
            // derived height still fits is (work_h − chrome_h)·aspect +
            // chrome_w. The floor outranks the work area: when the allowed
            // width falls below the floor, the floor wins and the derived
            // height may exceed the work area.
            let allowed = work_w.min((work_h - chrome_h) * aspect + chrome_w);
            if width > allowed {
                if allowed >= floor_w {
                    width = allowed;
                    height = (width - chrome_w) / aspect + chrome_h;
                } else {
                    width = floor_w;
                    height = (floor_w - chrome_w) / aspect + chrome_h;
                    imprecise = true;
                }
            }
        }
        WindowFitTarget {
            width_px: width.round().max(1.0) as u32,
            height_px: height.round().max(1.0) as u32,
            imprecise,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::port::{ActiveSink, MockPipeline, OutputCmd};
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::Path;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// Minimal tempdir (same pattern as the persistence tests).
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "greencam-controller-{}-{}-{}-{}",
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

    fn fixture_manifest(id: &str) -> PluginManifest {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../plugins")
            .join(format!("{id}.gcplug"));
        greencam_plugin::manifest::load_plugin_manifest(&path).expect("fixture manifest")
    }

    fn controller(tag: &str) -> (AppController, TempDir) {
        let tmp = TempDir::new(tag);
        let mut controller = AppController::new(
            Box::new(MockPipeline::default()),
            SettingsStore::with_root(tmp.path()),
            HostPlatform::Linux,
        );
        controller.register_manifest(fixture_manifest("tint-color"));
        controller.register_manifest(fixture_manifest("image-sticker"));
        (controller, tmp)
    }

    fn param_of(controller: &AppController, id: u64, name: &str) -> Option<ParamValue> {
        controller
            .layers
            .iter()
            .find(|l| l.instance_id == id)?
            .params
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.clone())
    }

    // ---- Undo/Redo ring + coalesced drag undo (OPEN-UI-2, spec §6.3) ----

    #[test]
    fn undo_redo_ring_restores_and_caps_at_50() {
        let (mut c, _tmp) = controller("ring");
        let id = c.instantiate_layer("image-sticker").expect("layer");
        // Instantiation itself is one undo step (back to zero layers).
        assert_eq!(c.undo_depth(), 1);

        c.apply(UiCommand::SetLayerParam {
            instance_id: id,
            name: "opacity".to_owned(),
            value: ParamValue::Slider(0.25),
        });
        assert_eq!(c.undo_depth(), 2);
        assert!(c.is_dirty());

        c.undo();
        assert_eq!(param_of(&c, id, "opacity"), Some(ParamValue::Slider(1.0)));
        c.redo();
        assert_eq!(param_of(&c, id, "opacity"), Some(ParamValue::Slider(0.25)));

        // A new edit clears the redo stack.
        c.undo();
        c.apply(UiCommand::SetLayerParam {
            instance_id: id,
            name: "opacity".to_owned(),
            value: ParamValue::Slider(0.75),
        });
        assert!(!c.can_redo());

        // The ring never exceeds ~50 steps.
        for i in 0..(UNDO_LIMIT + 10) {
            c.apply(UiCommand::SetLayerParam {
                instance_id: id,
                name: "opacity".to_owned(),
                value: ParamValue::Slider(i as f32 / 1000.0),
            });
        }
        assert_eq!(c.undo_depth(), UNDO_LIMIT);
        // Undoing the whole ring walks back coherently.
        while c.can_undo() {
            c.undo();
        }
        assert!(!c.can_undo());
        assert!(c.can_redo());
    }

    #[test]
    fn gizmo_drag_coalesces_into_one_undo_step() {
        let (mut c, _tmp) = controller("drag");
        let id = c.instantiate_layer("image-sticker").expect("layer");
        let depth_before = c.undo_depth();

        // One drag: several intermediate frames + the release.
        for pos in [[0.74, 0.06], [0.72, 0.08], [0.70, 0.10], [0.68, 0.12]] {
            c.apply(UiCommand::UpdateLayerRect {
                instance_id: id,
                pos_param: "position".to_owned(),
                pos,
                size_param: "size".to_owned(),
                size: [0.20, 0.20],
                dragging: true,
            });
        }
        c.apply(UiCommand::UpdateLayerRect {
            instance_id: id,
            pos_param: "position".to_owned(),
            pos: [0.66, 0.14],
            size_param: "size".to_owned(),
            size: [0.25, 0.25],
            dragging: false,
        });
        assert_eq!(
            c.undo_depth(),
            depth_before + 1,
            "the whole drag is ONE undo step"
        );
        assert_eq!(
            param_of(&c, id, "position"),
            Some(ParamValue::Vec2([0.66, 0.14]))
        );

        c.undo();
        assert_eq!(
            param_of(&c, id, "position"),
            Some(ParamValue::Vec2([0.75, 0.05])),
            "undo restores the pre-drag rect"
        );
        c.redo();
        assert_eq!(
            param_of(&c, id, "position"),
            Some(ParamValue::Vec2([0.66, 0.14]))
        );

        // A one-shot rect edit is its own single step.
        let depth = c.undo_depth();
        c.apply(UiCommand::UpdateLayerRect {
            instance_id: id,
            pos_param: "position".to_owned(),
            pos: [0.50, 0.50],
            size_param: "size".to_owned(),
            size: [0.25, 0.25],
            dragging: false,
        });
        assert_eq!(c.undo_depth(), depth + 1);
        // Unchanged rect → no undo entry.
        let depth = c.undo_depth();
        c.apply(UiCommand::UpdateLayerRect {
            instance_id: id,
            pos_param: "position".to_owned(),
            pos: [0.50, 0.50],
            size_param: "size".to_owned(),
            size: [0.25, 0.25],
            dragging: false,
        });
        assert_eq!(c.undo_depth(), depth, "no-op edits push nothing");
    }

    /// Finding 21: a zero-delta rect release (`dragging == false`, value
    /// unchanged) still closes the drag session, so the NEXT edit starts its
    /// own undo entry instead of merging into the previous drag.
    #[test]
    fn zero_delta_rect_release_closes_the_undo_session() {
        let (mut c, _tmp) = controller("zerodelta");
        let id = c.instantiate_layer("image-sticker").expect("layer");
        let depth = c.undo_depth();

        // Drag start (a real move) → ONE undo entry for the session.
        c.apply(UiCommand::UpdateLayerRect {
            instance_id: id,
            pos_param: "position".to_owned(),
            pos: [0.60, 0.40],
            size_param: "size".to_owned(),
            size: [0.20, 0.20],
            dragging: true,
        });
        assert_eq!(c.undo_depth(), depth + 1);

        // Zero-delta release: the value did not move on the release frame,
        // but the session MUST close (nothing pushed).
        c.apply(UiCommand::UpdateLayerRect {
            instance_id: id,
            pos_param: "position".to_owned(),
            pos: [0.60, 0.40],
            size_param: "size".to_owned(),
            size: [0.20, 0.20],
            dragging: false,
        });
        assert_eq!(c.undo_depth(), depth + 1, "a no-op release pushes nothing");

        // The next edit is its own session — not merged into the closed one.
        c.apply(UiCommand::UpdateLayerRect {
            instance_id: id,
            pos_param: "position".to_owned(),
            pos: [0.30, 0.30],
            size_param: "size".to_owned(),
            size: [0.20, 0.20],
            dragging: false,
        });
        assert_eq!(
            c.undo_depth(),
            depth + 2,
            "the next drag is a new undo step"
        );

        // Undo returns to the previous session's end state, not further back.
        c.undo();
        assert_eq!(
            param_of(&c, id, "position"),
            Some(ParamValue::Vec2([0.60, 0.40]))
        );
    }

    // ---- Device/View prefs never mark dirty (ui-ux §3) ----

    #[test]
    fn device_view_prefs_never_dirty_or_undo() {
        let (mut c, _tmp) = controller("prefs");
        assert!(!c.is_dirty());
        assert!(!c.can_undo());

        let prefs = DeviceViewPrefs {
            output_resolution: 720,
            aspect_fill: true,
            model_input: 512,
            capture_fps: 60,
            ..DeviceViewPrefs::default()
        };
        let revision = c.vm_revision();
        c.apply_device_prefs(prefs).expect("save settings");
        assert!(!c.is_dirty(), "prefs NEVER mark the Look dirty");
        assert!(!c.can_undo(), "prefs NEVER push Undo");
        assert_eq!(c.vm_revision(), revision + 1, "but the view updates");

        // Prefs feed the published config (immediate apply).
        let cfg = c.flush_frame_boundary().expect("prefs pending");
        assert_eq!(cfg.output_preset, OutputPreset::P720);
        assert_eq!(cfg.aspect_mode, AspectMode::Fill);
        assert_eq!(cfg.model_input, ModelInputPreset::M512);
        assert!(c.flush_frame_boundary().is_none(), "nothing left pending");

        // Persisted off-cadence through the store.
        let (loaded, issue) = c.store().load_settings();
        assert_eq!(issue, None);
        assert_eq!(loaded.capture_fps, 60);

        // A Look edit still dirties normally.
        let id = c.instantiate_layer("tint-color").expect("layer");
        c.apply(UiCommand::SetLayerParam {
            instance_id: id,
            name: "strength".to_owned(),
            value: ParamValue::Slider(0.9),
        });
        assert!(c.is_dirty());
    }

    #[test]
    fn remember_window_size_preserves_prefs() {
        let (mut c, _tmp) = controller("remember-window-size");
        let prefs = DeviceViewPrefs {
            output_resolution: 720,
            rail_widths: [320, 240],
            ..DeviceViewPrefs::default()
        };
        c.apply_device_prefs(prefs).expect("apply prefs");
        let revision = c.vm_revision();
        let undo_depth = c.undo_depth();

        c.remember_window_size([1440, 900]).expect("remember size");

        assert_eq!(c.prefs().window_size, Some([1440, 900]));
        assert_eq!(c.prefs().output_resolution, 720);
        assert_eq!(c.prefs().rail_widths, [320, 240]);
        assert!(!c.is_dirty());
        assert_eq!(c.vm_revision(), revision);
        assert_eq!(c.undo_depth(), undo_depth);
        let (loaded, issue) = c.store().load_settings();
        assert_eq!(issue, None);
        assert_eq!(loaded.window_size, Some([1440, 900]));
        assert_eq!(loaded.output_resolution, 720);
        assert_eq!(loaded.rail_widths, [320, 240]);
    }

    #[test]
    fn remember_window_size_ignores_zero() {
        let (mut c, _tmp) = controller("zero-window-size");
        c.remember_window_size([1440, 900]).expect("remember size");
        let before = c.prefs().clone();

        c.remember_window_size([0, 900]).expect("ignore zero width");
        c.remember_window_size([1440, 0])
            .expect("ignore zero height");

        assert_eq!(c.prefs(), &before);
        let (loaded, issue) = c.store().load_settings();
        assert_eq!(issue, None);
        assert_eq!(loaded.window_size, Some([1440, 900]));
    }

    #[test]
    fn remember_window_size_save_failure_preserves_prefs() {
        let (mut c, tmp) = controller("failed-window-size-save");
        c.remember_window_size([1280, 720]).expect("remember size");
        let before = c.prefs().clone();
        fs::remove_file(tmp.path().join("settings.toml")).expect("remove settings");
        fs::create_dir(tmp.path().join("settings.toml")).expect("sabotage settings path");

        let result = c.remember_window_size([1440, 900]);

        assert!(result.is_err());
        assert_eq!(c.prefs(), &before, "a failed save must not update prefs");
    }

    #[test]
    fn quit_confirmation_controls_quit_effect() {
        let (mut c, _tmp) = controller("quit-confirmation");
        assert!(
            c.apply(UiCommand::Quit(QuitChoice::Cancel)).is_empty(),
            "cancellation must not exit"
        );
        assert!(matches!(
            c.apply(UiCommand::Quit(QuitChoice::DiscardAndQuit))
                .as_slice(),
            [AppEffect::QuitNow]
        ));
    }

    // ---- Finding 4: publish flag vs unsaved-Look flag stay split ----

    #[test]
    fn publishing_does_not_clear_the_unsaved_look_flag() {
        let (mut c, _tmp) = controller("split-flags");
        assert!(!c.is_dirty());
        assert!(!c.publish_pending());

        let id = c.instantiate_layer("tint-color").expect("layer");
        c.apply(UiCommand::SetLayerParam {
            instance_id: id,
            name: "strength".to_owned(),
            value: ParamValue::Slider(0.5),
        });
        assert!(c.is_dirty(), "a Look edit is unsaved");
        assert!(c.publish_pending(), "a Look edit awaits publication");

        // The frame boundary publishes — but publication is not saving.
        assert!(c.flush_frame_boundary().is_some());
        assert!(!c.publish_pending(), "publishing clears the pending flag");
        assert!(
            c.is_dirty(),
            "edit → flush → close still prompts (finding 4)"
        );

        // A successful save is the only edit-path that clears the star.
        c.apply(UiCommand::Look(LookAction::SaveAs {
            name: "Starred".to_owned(),
        }));
        assert!(!c.is_dirty(), "saving clears the unsaved-Look flag");

        // Loading mirrors the saved file (nothing left to save) but still
        // publishes the loaded config.
        c.apply(UiCommand::Look(LookAction::Load {
            name: "Starred".to_owned(),
        }));
        assert!(!c.is_dirty(), "a loaded draft mirrors its file");
        assert!(c.publish_pending(), "the loaded config must publish");
    }

    // ---- "Default" Look is read-only (spec §6.3, `05` §7) ----

    #[test]
    fn default_look_is_read_only_and_saves_redirect() {
        let (mut c, _tmp) = controller("readonly");
        assert_eq!(c.look_name(), crate::app::persistence::DEFAULT_LOOK);

        // Save addressed to "Default" is a no-op: no file, no state change.
        c.apply(UiCommand::SetLayerParam {
            instance_id: u64::MAX,
            name: "x".to_owned(),
            value: ParamValue::Toggle(true),
        });
        c.apply(UiCommand::Look(LookAction::Save {
            name: "Default".to_owned(),
        }));
        assert!(!c.store().preset_path("Default").exists());
        assert_eq!(c.look_name(), "Default");

        // Save As under a new name works and clears dirtiness.
        let id = c.instantiate_layer("tint-color").expect("layer");
        c.apply(UiCommand::SetLayerParam {
            instance_id: id,
            name: "strength".to_owned(),
            value: ParamValue::Slider(0.1),
        });
        assert!(c.is_dirty());
        c.apply(UiCommand::Look(LookAction::SaveAs {
            name: "My Look".to_owned(),
        }));
        assert!(c.store().preset_path("My Look").exists());
        assert!(!c.is_dirty());
        assert_eq!(c.look_name(), "My Look");

        // Loading "Default" always yields the pristine empty draft.
        c.apply(UiCommand::Look(LookAction::Load {
            name: "Default".to_owned(),
        }));
        assert!(c.layers.is_empty());
        assert_eq!(c.look_name(), "Default");

        // And the saved Look round-trips its params through the adapters.
        c.apply(UiCommand::Look(LookAction::Load {
            name: "My Look".to_owned(),
        }));
        assert_eq!(c.look_name(), "My Look");
        assert_eq!(c.layers.len(), 1);
        assert_eq!(param_of(&c, id, "strength"), Some(ParamValue::Slider(0.1)));
    }

    // ---- Finding 5: Save & Quit verifies the save before quitting ----

    #[test]
    fn save_and_quit_only_quits_after_a_successful_save() {
        let tmp = TempDir::new("quit5");
        let mut c = AppController::new(
            Box::new(MockPipeline::default()),
            SettingsStore::with_root(tmp.path()),
            HostPlatform::Linux,
        );
        c.register_manifest(fixture_manifest("tint-color"));
        let id = c.instantiate_layer("tint-color").expect("layer");

        // A dirty "Default" draft refuses to quit (read-only Look): no
        // QuitNow, the refusal is surfaced, the draft stays dirty.
        assert!(c.is_dirty());
        let effects = c.apply(UiCommand::Quit(QuitChoice::SaveAndQuit));
        assert!(
            effects.is_empty(),
            "a dirty Default must NOT quit: {effects:?}"
        );
        assert_eq!(
            c.quit_save_failure(),
            Some(&QuitSaveFailure::DefaultReadOnly)
        );
        assert!(c.is_dirty(), "the refused save leaves the draft open");

        // Cancel clears the stale failure.
        c.apply(UiCommand::Quit(QuitChoice::Cancel));
        assert_eq!(c.quit_save_failure(), None);

        // Save under a real name works; a later edit + a broken store then
        // refuses to quit with the I/O reason.
        c.apply(UiCommand::Look(LookAction::SaveAs {
            name: "Quittable".to_owned(),
        }));
        assert_eq!(c.look_name(), "Quittable");
        c.set_layer_opacity(id, 0.25);
        assert!(c.is_dirty());
        // Sabotage the store: `presets` becomes a regular file so every
        // write fails with a real I/O error.
        fs::remove_dir_all(tmp.path().join("presets")).expect("presets dir");
        fs::write(tmp.path().join("presets"), b"not a directory").expect("sabotage");
        let effects = c.apply(UiCommand::Quit(QuitChoice::SaveAndQuit));
        assert!(effects.is_empty(), "a failed save must NOT quit");
        assert!(matches!(
            c.quit_save_failure(),
            Some(QuitSaveFailure::Io(_))
        ));
        assert!(c.is_dirty(), "the failed save keeps the work");

        // Repair the store: the same answer now saves and quits.
        fs::remove_file(tmp.path().join("presets")).expect("remove sabotage");
        let effects = c.apply(UiCommand::Quit(QuitChoice::SaveAndQuit));
        assert!(matches!(effects.as_slice(), [AppEffect::QuitNow]));
        assert!(!c.is_dirty(), "the successful save cleared the draft");
        assert_eq!(c.quit_save_failure(), None);
    }

    #[test]
    fn save_and_quit_on_a_clean_draft_quits_without_saving() {
        let (mut c, _tmp) = controller("quit-clean");
        // Nothing unsaved: Save & Quit exits immediately, no failure.
        let effects = c.apply(UiCommand::Quit(QuitChoice::SaveAndQuit));
        assert!(matches!(effects.as_slice(), [AppEffect::QuitNow]));
        assert_eq!(c.quit_save_failure(), None);
    }

    /// M5 UX remediation Task 4 (review UX-08 / D2): the save-validation
    /// hook behind the quit dialog's Save & Quit button. A `"Default"`
    /// draft needs a non-empty trimmed Save As name (read-only Look); any
    /// other Look saves under its own name and is always enabled. The UI
    /// never permits a click that can only fail.
    #[test]
    fn quit_save_enabled_requires_a_trimmed_name_only_for_default() {
        let (mut c, _tmp) = controller("quit-enabled");
        assert_eq!(c.look_name(), crate::app::persistence::DEFAULT_LOOK);

        // Default: empty / whitespace names are invalid ...
        assert!(!c.quit_save_enabled(""));
        assert!(!c.quit_save_enabled("   "));
        assert!(!c.quit_save_enabled("\t\n "));
        // ... a real (trimmable) name is valid.
        assert!(c.quit_save_enabled(" Mine "));

        // A saved Look: the name comes from the Look itself, so the button
        // is always enabled.
        c.apply(UiCommand::Look(LookAction::SaveAs {
            name: "My Look".to_owned(),
        }));
        assert_eq!(c.look_name(), "My Look");
        assert!(c.quit_save_enabled(""));
        assert!(c.quit_save_enabled("anything"));
    }

    // ---- Finding 16: Advanced layer state round-trips through the Look ----

    #[test]
    fn advanced_layer_state_round_trips_through_save_and_load() {
        let (mut c, _tmp) = controller("adv16");
        let a = c.instantiate_layer("tint-color").expect("a");
        // Manifest-derived defaults, captured rather than assumed.
        let (def_blend, def_scale) = (c.layers[0].blend, c.layers[0].scale);

        assert!(c.set_blend_mode(a, BlendMode::Additive));
        assert!(c.set_pass_scale(a, PassScale::Half));
        assert!(c.set_mask_scope(a, LayerScope::All));
        c.apply(UiCommand::Look(LookAction::SaveAs {
            name: "Advanced".to_owned(),
        }));

        // Wipe the draft, then load it back: every Advanced control survives.
        c.remove_layer(a);
        assert!(c.layers.is_empty());
        c.apply(UiCommand::Look(LookAction::Load {
            name: "Advanced".to_owned(),
        }));
        assert_eq!(c.layers.len(), 1);
        assert_eq!(c.layers[0].blend, BlendMode::Additive);
        assert_eq!(c.layers[0].scale, PassScale::Half);
        assert_eq!(c.layers[0].scope, LayerScope::All);

        // A hand-edited file with an unknown Advanced name falls back to
        // the manifest defaults — never a corrupted draft.
        let mut file = c
            .store()
            .load_look("Advanced")
            .unwrap()
            .expect("saved look");
        file.0.layers[0].blend = Some("Chartreuse".to_owned());
        file.0.layers[0].scale = None;
        c.store().save_look(&file.0).expect("rewrite look");
        c.apply(UiCommand::Look(LookAction::Load {
            name: "Advanced".to_owned(),
        }));
        assert_eq!(c.layers[0].blend, def_blend, "unknown name → default");
        assert_eq!(c.layers[0].scale, def_scale, "missing name → default");
    }

    // ---- Finding 40: the VM projects the REAL layer state ----

    /// The inspector renders opacity/scope/blend/scale from
    /// [`LayerRowView`], not panel-local memory, so Load / Undo / Redo can
    /// never leave stale controls behind. This pins the projection: the VM
    /// carries the live `LayerInstance` values, and they track every
    /// controller mutation. Defaults are CAPTURED (manifest-derived, not
    /// assumed) exactly like the finding-16 round-trip test.
    #[test]
    fn view_model_projects_real_layer_state() {
        let (mut c, _tmp) = controller("vm40");
        let a = c.instantiate_layer("tint-color").expect("a");
        let (def_opacity, def_blend, def_scale) =
            (c.layers[0].opacity, c.layers[0].blend, c.layers[0].scale);

        // Fresh layer: the VM mirrors the manifest-derived defaults.
        let vm = c.build_view_model(1);
        let row = vm.layers.iter().find(|r| r.instance_id == a).expect("row");
        assert!((row.opacity - def_opacity).abs() < f32::EPSILON);
        assert_eq!(row.scope, c.layers[0].scope);
        assert_eq!(row.blend, def_blend);
        assert_eq!(row.scale, def_scale);

        // Mutate the draft to values guaranteed different from the defaults;
        // a rebuilt VM carries the NEW values.
        assert!(c.set_layer_opacity(a, 0.25));
        assert!(c.set_blend_mode(a, BlendMode::Additive));
        assert!(c.set_pass_scale(a, PassScale::Quarter));
        let vm = c.build_view_model(2);
        let row = vm.layers.iter().find(|r| r.instance_id == a).expect("row");
        assert!((row.opacity - 0.25).abs() < f32::EPSILON);
        assert_eq!(row.blend, BlendMode::Additive);
        assert_eq!(row.scale, PassScale::Quarter);

        // Undo rewinds every field; the VM follows (no stale panel state).
        c.undo();
        c.undo();
        c.undo();
        let vm = c.build_view_model(3);
        let row = vm.layers.iter().find(|r| r.instance_id == a).expect("row");
        assert!((row.opacity - def_opacity).abs() < f32::EPSILON);
        assert_eq!(row.blend, def_blend);
        assert_eq!(row.scale, def_scale);

        // The matte-edge read accessor reflects the live draft.
        assert_eq!(c.matte_edge(), MatteEdge::default());
        c.set_matte_edge(MatteEdge {
            feather_px: 9,
            threshold: 0.75,
        });
        assert_eq!(c.matte_edge().feather_px, 9);
        assert!((c.matte_edge().threshold - 0.75).abs() < f32::EPSILON);
    }

    // ---- M6 mask controls are unblocked (ui-ux §1, §3.2) ----

    #[test]
    fn m6_mask_controls_stay_disabled() {
        let (mut c, _tmp) = controller("m6");
        let id = c.instantiate_layer("image-sticker").expect("layer");

        assert!(c.mask_scope_supported(LayerScope::All));
        assert!(c.mask_scope_supported(LayerScope::BackgroundOnly));
        assert!(c.mask_scope_supported(LayerScope::ForegroundOnly));
        assert!(c.m6_starters_enabled(), "M6 starters are enabled");

        assert!(c.set_mask_scope(id, LayerScope::BackgroundOnly));
        assert_eq!(c.layers[0].scope, LayerScope::BackgroundOnly);
        assert!(c.set_mask_scope(id, LayerScope::ForegroundOnly));
        assert_eq!(c.layers[0].scope, LayerScope::ForegroundOnly);
        assert!(c.set_mask_scope(id, LayerScope::All));
        assert!(!c.set_mask_scope(u64::MAX, LayerScope::All));
    }

    #[test]
    fn m6_generic_preset_color_pairing_switches_to_custom() {
        let (mut c, _tmp) = controller("preset-color");
        c.register_manifest(PluginManifest {
            id: "test-backdrop".to_owned(),
            version: "1.0.0".to_owned(),
            api_version: greencam_core::HOST_API_VERSION,
            kind: Some(LayerKind::Filter),
            requires: vec!["matting".to_owned()],
            shaders: Vec::new(),
            params: vec![
                ParamDescriptor::Choice {
                    name: "preset_color".to_owned(),
                    index: 0,
                    default: 0,
                    options: vec![
                        "Chroma Green".to_owned(),
                        "Chroma Blue".to_owned(),
                        "Studio White".to_owned(),
                        "Custom".to_owned(),
                    ],
                },
                ParamDescriptor::Color {
                    name: "color".to_owned(),
                    index: 1,
                    default: [0.0, 0.694, 0.251, 1.0],
                },
            ],
            assets: Vec::new(),
            wasm: None,
            limits: None,
            name: None,
            publisher: None,
            description: None,
            released_at: None,
            icon: None,
            homepage: None,
            trusted: true,
        });
        let id = c.instantiate_layer("test-backdrop").expect("layer");
        assert!(c.layer_shows_matte_edge(id));
        c.apply(UiCommand::SetLayerParam {
            instance_id: id,
            name: "color".to_owned(),
            value: ParamValue::Color([1.0, 0.2, 0.3, 1.0]),
        });
        let preset = c.layers[0]
            .params
            .iter()
            .find(|(n, _)| n == "preset_color")
            .map(|(_, v)| v.clone());
        assert_eq!(preset, Some(ParamValue::Choice(3)));
    }

    #[test]
    fn m6_model_manager_auto_activates_and_rejects_pth_without_dirtying_look() {
        let (mock, handle) = SharedMock::new();
        let tmp = TempDir::new("m6-model-mgr");
        let store = SettingsStore::with_root(tmp.path());
        let mut c = AppController::new(Box::new(mock), store, HostPlatform::Linux);

        let _cutout_id = c
            .instantiate_builtin_person_cutout()
            .expect("person cutout");
        assert!(c.effective_requires_matting());
        assert!(c.ai_models_attention());
        assert_eq!(
            c.missing_model_recommendation(),
            Some("matting.pp_humansegv2_lite.v1")
        );

        // Save look state check baseline (clear dirty via flush/explicit marker check on prefs).
        let _ = c.apply(UiCommand::Look(LookAction::SaveAs {
            name: "MatteLook".to_owned(),
        }));
        assert!(!c.is_dirty());

        // Right rail tab switches cleanly without dirtying Look draft.
        c.apply(UiCommand::SetRightRailTab(RightRailTab::AiModels));
        assert_eq!(c.right_rail_tab(), RightRailTab::AiModels);
        assert!(!c.is_dirty());

        // .pth rejection surfaces error and never dirties Look draft.
        let bad_pth = tmp.path().join("rvm.pth");
        std::fs::write(&bad_pth, b"pickle").expect("write pth");
        let effects = c.apply(UiCommand::SetCustomModelPath {
            target: ModelPickerTarget::Rvm,
            path: Some(bad_pth),
        });
        assert!(effects.is_empty());
        assert!(c
            .model_error()
            .is_some_and(|e| e.contains("PyTorch .pth checkpoints are not supported")));
        assert!(!c.is_dirty());

        // Valid .onnx import auto-activates because matting layer is waiting & no model was ready.
        let good_onnx = tmp.path().join("rvm_mobilenetv3_fp16.onnx");
        std::fs::write(&good_onnx, b"onnx-bytes").expect("write onnx");
        let effects = c.apply(UiCommand::SetCustomModelPath {
            target: ModelPickerTarget::Rvm,
            path: Some(good_onnx),
        });
        assert!(!c.is_dirty());
        assert_eq!(c.prefs().model_id, RVM_GUIDED_DESCRIPTOR.id);
        assert!(effects.iter().any(|e| matches!(
            e,
            AppEffect::SelectAiModel { model_id, .. } if model_id == RVM_GUIDED_DESCRIPTOR.id
        )));
        assert!(!c.ai_models_attention());

        // CPU-EP clamp forces M256 even when M512 is requested.
        handle.lock().expect("mock").ai_telemetry.cpu_ep_clamped = true;
        let vm = c.build_view_model(500);
        assert!(vm.cpu_ep_clamped);
        assert!(!vm.diagnostics.gpu_gate_applicable);
        c.apply(UiCommand::SetModelInputPreset(ModelInputPreset::M512));
        assert_eq!(c.prefs().model_input, 256);

        // Selecting an empty model_id disables the active model and clears prefs.model_id.
        let disable_effects = c.apply(UiCommand::SelectModel(String::new()));
        assert!(c.prefs().model_id.is_empty());
        assert!(disable_effects.iter().any(|e| matches!(
            e,
            AppEffect::SelectAiModel { model_id, user_path: None } if model_id.is_empty()
        )));
    }

    // ---- MockPipeline integration through PipelinePort (spec §6.3/§6.5) ----

    /// Shared handle so a test can drive the [`MockPipeline`] (statuses,
    /// recorded calls) after the controller has boxed it: `PipelinePort`
    /// methods take `&mut self`, so the wrapper locks and forwards.
    #[derive(Clone)]
    struct SharedMock(std::sync::Arc<std::sync::Mutex<MockPipeline>>);

    impl SharedMock {
        fn new() -> (Self, std::sync::Arc<std::sync::Mutex<MockPipeline>>) {
            let mock = std::sync::Arc::new(std::sync::Mutex::new(MockPipeline::default()));
            (Self(std::sync::Arc::clone(&mock)), mock)
        }

        fn lock(&self) -> std::sync::MutexGuard<'_, MockPipeline> {
            self.0.lock().expect("mock not poisoned")
        }
    }

    impl PipelinePort for SharedMock {
        fn publish_config(&mut self, cfg: Arc<PipelineConfig>) {
            self.lock().publish_config(cfg);
        }
        fn reconfigure_capture(&mut self, req: greencam_core::CaptureReq) {
            self.lock().reconfigure_capture(req);
        }
        fn send_output_cmd(&mut self, cmd: OutputCmd) {
            self.lock().send_output_cmd(cmd);
        }
        fn unquarantine_shader(&mut self, plugin_id: &str) {
            self.lock().unquarantine_shader(plugin_id);
        }
        fn poll_status(&mut self) -> StatusSnapshot {
            self.lock().poll_status()
        }
        fn tick_render(
            &mut self,
        ) -> Result<crate::app::port::RenderTickOutcome, crate::app::port::RenderError> {
            self.lock().tick_render()
        }
        fn active_sink(&self) -> Option<crate::app::port::ActiveSink> {
            // `active_sink` takes `&self` on the port but the mock guards a
            // `Mutex<MockPipeline>`; lock briefly to read the canned sink.
            self.lock().active_sink.clone()
        }
        fn poll_ai_telemetry(&self) -> AiTelemetryView {
            self.lock().ai_telemetry.clone()
        }
        fn model_manager_action(&mut self, action: ModelManagerAction) {
            self.lock().model_manager_action(action);
        }
    }

    /// A minimal Overlay manifest with exactly one `file` param, so the
    /// inspector projects a `WidgetSpec::FilePicker` (the consumer of
    /// `StatusSnapshot::asset_warnings`).
    fn file_param_manifest() -> PluginManifest {
        PluginManifest {
            id: "test-file".to_owned(),
            version: "1.0.0".to_owned(),
            api_version: greencam_core::HOST_API_VERSION,
            kind: Some(LayerKind::Overlay),
            requires: Vec::new(),
            shaders: Vec::new(),
            params: vec![ParamDescriptor::File {
                name: "overlay".to_owned(),
                index: 0,
                extensions: vec!["png".to_owned()],
            }],
            assets: Vec::new(),
            wasm: None,
            limits: None,
            name: None,
            publisher: None,
            description: None,
            released_at: None,
            icon: None,
            homepage: None,
            trusted: false,
        }
    }

    /// Finding 19: the pipeline RETAINS asset warnings (no destructive
    /// drain) and the window no longer steals them, so the controller must
    /// force a VM rebuild when a poll brings NEW warnings — otherwise a
    /// cached VM keeps serving the stale `FilePicker.warning` and the notice
    /// never reaches the user. Unchanged warnings must NOT churn the VM.
    #[test]
    fn asset_warnings_force_a_view_model_rebuild() {
        let tmp = TempDir::new("warn19");
        let (shared, mock) = SharedMock::new();
        let mut c = AppController::new(
            Box::new(shared),
            SettingsStore::with_root(tmp.path()),
            HostPlatform::Linux,
        );
        c.register_manifest(file_param_manifest());
        let id = c.instantiate_layer("test-file").expect("layer");

        let picker_warning = |vm: &UiViewModel| {
            vm.inspector.iter().find_map(|spec| match spec {
                WidgetSpec::FilePicker { warning, .. } => warning.clone(),
                _ => None,
            })
        };

        // First build: no warnings yet → the FilePicker carries none.
        let vm = c.build_view_model(1);
        assert_eq!(picker_warning(&vm), None, "no warning before the report");
        let rev0 = vm.vm_revision;

        // The pipeline now reports a warning for THIS layer.
        mock.lock()
            .expect("mock not poisoned")
            .status
            .asset_warnings = vec![LayerAssetWarning {
            instance_id: id,
            detail: "custom file missing; using bundled asset".to_owned(),
        }];

        // Next build: poll_status notices the change, bumps the revision, and
        // the warning reaches the FilePicker.
        let vm = c.build_view_model(2);
        assert!(vm.vm_revision > rev0, "new warnings force a rebuild");
        assert_eq!(
            picker_warning(&vm).as_deref(),
            Some("custom file missing; using bundled asset")
        );

        // A poll with UNCHANGED warnings does not bump the revision (the
        // cached VM is reused — no spurious rebuild churn).
        let rev_stable = vm.vm_revision;
        let vm = c.build_view_model(3);
        assert_eq!(
            vm.vm_revision, rev_stable,
            "unchanged warnings → no rebuild"
        );
        assert_eq!(
            picker_warning(&vm).as_deref(),
            Some("custom file missing; using bundled asset")
        );
    }

    #[test]
    fn mock_pipeline_integration_publish_retry_and_gpu_banner() {
        let tmp = TempDir::new("mock");
        let (shared, mock) = SharedMock::new();
        let mut c = AppController::new(
            Box::new(shared),
            SettingsStore::with_root(tmp.path()),
            HostPlatform::Linux,
        );
        c.register_manifest(fixture_manifest("image-sticker"));

        // Construction publishes the initial config once.
        assert_eq!(
            mock.lock()
                .expect("mock not poisoned")
                .published_configs
                .len(),
            1
        );

        // Edits coalesce: no publish until the frame boundary (OPEN-UI-2).
        let id = c.instantiate_layer("image-sticker").expect("layer");
        c.apply(UiCommand::SetLayerParam {
            instance_id: id,
            name: "opacity".to_owned(),
            value: ParamValue::Slider(0.25),
        });
        assert_eq!(
            mock.lock()
                .expect("mock not poisoned")
                .published_configs
                .len(),
            1
        );
        let cfg = c.flush_frame_boundary().expect("dirty");
        assert_eq!(
            mock.lock()
                .expect("mock not poisoned")
                .published_configs
                .len(),
            2
        );
        let published = mock.lock().expect("mock not poisoned").published_configs[1].clone();
        assert!(
            Arc::ptr_eq(&cfg, &published),
            "returned config is the published one"
        );
        let opacity = published.layers[0]
            .params
            .iter()
            .find(|(n, _)| n == "opacity")
            .map(|(_, v)| v.clone());
        assert_eq!(opacity, Some(ParamValue::Slider(0.25)));
        assert!(c.flush_frame_boundary().is_none(), "boundary coalesces");

        // Retry CTA: DeviceBusy arms the backoff → "Stop retrying".
        mock.lock().expect("mock not poisoned").status.sink_state = SinkState::DeviceBusy;
        let _vm = c.build_view_model(0);
        assert_eq!(c.cta(), Cta::StopRetrying);
        assert_eq!(c.retry_countdown(0), Some(2));
        c.apply(UiCommand::StopRetrying);
        assert_eq!(c.cta(), Cta::Start);
        assert_eq!(c.retry_countdown(0), None);

        // Two-phase GpuDeviceLost banner (spec §6.6).
        mock.lock().expect("mock not poisoned").status.sink_state = SinkState::GpuDeviceLost;
        let _vm = c.build_view_model(1_000);
        assert_eq!(c.gpu_banner_phase(), GpuBannerPhase::Recovering);
        mock.lock().expect("mock not poisoned").status.sink_state = SinkState::Ready;
        let _vm = c.build_view_model(2_000);
        assert_eq!(c.gpu_banner_phase(), GpuBannerPhase::Recovered);

        // Trap counts drive the re-enable copy; re-enabling unquarantines.
        assert_eq!(c.record_shader_trap("image-sticker"), 1);
        assert_eq!(c.re_enable_key("image-sticker"), StrKey::ActionReEnableAll);
        assert_eq!(c.record_shader_trap("image-sticker"), 2);
        assert_eq!(
            c.re_enable_key("image-sticker"),
            StrKey::ActionReEnableMayCrashAgain
        );
        // The controller stays side-effect free: un-quarantining travels as
        // an `AppEffect` the host executes (real wiring is Task 7), so the
        // mock records no direct port call here.
        let effects = c.re_enable_all();
        match effects.as_slice() {
            [AppEffect::UnquarantineShader(id)] => assert_eq!(id, "image-sticker"),
            other => panic!("unexpected effects: {other:?}"),
        }
        assert!(mock
            .lock()
            .expect("mock not poisoned")
            .unquarantine_calls
            .is_empty());
        assert_eq!(c.gpu_banner_phase(), GpuBannerPhase::Hidden);
        assert_eq!(c.gpu_trap_count("image-sticker"), 0);
    }

    /// UX-10 (Task 11, previous S3): the phase-2 recovered-GPU banner
    /// auto-dismisses 10 s after the recovery transition (ui-ux §4.2). The
    /// deadline runs on the injected monotonic `now_ms` — NO wall-clock
    /// sleep: the clock is driven by argument values alone.
    #[test]
    fn gpu_recovered_banner_auto_dismisses_at_ten_seconds() {
        let tmp = TempDir::new("gpu11");
        let (shared, mock) = SharedMock::new();
        let mut c = AppController::new(
            Box::new(shared),
            SettingsStore::with_root(tmp.path()),
            HostPlatform::Linux,
        );

        // Phase 1: device lost at t=0 → recovering.
        mock.lock().expect("mock not poisoned").status.sink_state = SinkState::GpuDeviceLost;
        let _vm = c.build_view_model(0);
        assert_eq!(c.gpu_banner_phase(), GpuBannerPhase::Recovering);

        // Phase 2: recovery observed at t=1_000 → recovered; the 10 s
        // deadline arms at 11_000.
        mock.lock().expect("mock not poisoned").status.sink_state = SinkState::Ready;
        let _vm = c.build_view_model(1_000);
        assert_eq!(c.gpu_banner_phase(), GpuBannerPhase::Recovered);

        // One millisecond short of the deadline the banner is still up...
        let _vm = c.build_view_model(10_999);
        assert_eq!(c.gpu_banner_phase(), GpuBannerPhase::Recovered);

        // ...and at exactly 10 s it auto-dismisses.
        let _vm = c.build_view_model(11_000);
        assert_eq!(c.gpu_banner_phase(), GpuBannerPhase::Hidden);
    }

    // ---- Finding 12: Stop CTA + retry dispatch follow real output ----

    #[test]
    fn stop_cta_and_retry_dispatch_follow_real_output() {
        let tmp = TempDir::new("cta12");
        let (shared, mock) = SharedMock::new();
        let mut c = AppController::new(
            Box::new(shared),
            SettingsStore::with_root(tmp.path()),
            HostPlatform::Linux,
        );

        // No live sink: Start.
        let _ = c.build_view_model(0);
        assert_eq!(c.cta(), Cta::Start);
        assert_eq!(c.active_sink(), None);

        // A live virtual-camera sink → Stop (finding 12: liveness comes from
        // the pipeline's real sink identity, not prefs + `Ready`).
        mock.lock().expect("mock not poisoned").active_sink = Some(ActiveSink {
            id: "vcam-0".to_owned(),
            kind: greencam_core::SinkKind::VirtualCamera,
            generation: 1,
        });
        let _ = c.build_view_model(10);
        assert_eq!(c.cta(), Cta::Stop);
        assert_eq!(c.active_sink().map(|s| s.id.as_str()), Some("vcam-0"));

        // The sink stops → Start again.
        mock.lock().expect("mock not poisoned").active_sink = None;
        let _ = c.build_view_model(20);
        assert_eq!(c.cta(), Cta::Start);

        // Due retries dispatch `OutputCmd::Retry` through the one cancelable
        // path (the ladder arms at 100 + 2 s).
        mock.lock().expect("mock not poisoned").status.sink_state = SinkState::DeviceBusy;
        let _ = c.build_view_model(100);
        let _ = c.build_view_model(2_099);
        assert!(
            mock.lock()
                .expect("mock not poisoned")
                .output_commands
                .is_empty(),
            "not due yet"
        );
        let _ = c.build_view_model(2_100);
        assert!(
            matches!(
                mock.lock()
                    .expect("mock not poisoned")
                    .output_commands
                    .as_slice(),
                [OutputCmd::Retry]
            ),
            "the due retry reached the output thread"
        );

        // `StopRetrying` cancels the ladder: no further dispatch, ever.
        c.apply(UiCommand::StopRetrying);
        let _ = c.build_view_model(100_000);
        assert_eq!(
            mock.lock()
                .expect("mock not poisoned")
                .output_commands
                .len(),
            1,
            "a stopped ladder never dispatches"
        );
    }

    // ---- Param adapters round-trip ----

    #[test]
    fn param_toml_round_trip() {
        let manifest = fixture_manifest("image-sticker");
        let slider = manifest
            .params
            .iter()
            .find(|p| p.name() == "opacity")
            .expect("opacity");
        let raw = param_to_toml(&ParamValue::Slider(0.25));
        assert_eq!(raw, toml::Value::Float(0.25));
        assert_eq!(
            toml_to_param(Some(slider), &raw),
            Some(ParamValue::Slider(0.25))
        );

        // Integer literals coerce to sliders (hand-edited files).
        assert_eq!(
            toml_to_param(Some(slider), &toml::Value::Integer(1)),
            Some(ParamValue::Slider(1.0))
        );

        // File round-trips: None ↔ empty string, Some(path) ↔ string.
        assert_eq!(
            toml_to_param(None, &param_to_toml(&ParamValue::File(None))),
            Some(ParamValue::File(None))
        );
        let path = PathBuf::from("/tmp/opencode/sticker.png");
        assert_eq!(
            toml_to_param(None, &param_to_toml(&ParamValue::File(Some(path.clone())))),
            Some(ParamValue::File(Some(path)))
        );

        // Color/Vec2 arrays and choice/toggle shapes.
        assert_eq!(
            toml_to_param(
                None,
                &param_to_toml(&ParamValue::Color([0.0, 1.0, 0.0, 1.0]))
            ),
            Some(ParamValue::Color([0.0, 1.0, 0.0, 1.0]))
        );
        assert_eq!(
            toml_to_param(None, &param_to_toml(&ParamValue::Vec2([0.5, 0.25]))),
            Some(ParamValue::Vec2([0.5, 0.25]))
        );
        assert_eq!(
            toml_to_param(None, &param_to_toml(&ParamValue::Choice(2))),
            Some(ParamValue::Choice(2))
        );
        assert_eq!(
            toml_to_param(None, &param_to_toml(&ParamValue::Toggle(true))),
            Some(ParamValue::Toggle(true))
        );
    }

    #[test]
    fn humanize_plugin_slugs() {
        assert_eq!(humanize("image-sticker"), "Image Sticker");
        assert_eq!(humanize("tint-color"), "Tint Color");
        assert_eq!(humanize("warm_tint"), "Warm Tint");
    }

    #[test]
    fn nan_values_never_spuriously_dirty() {
        let (mut c, _tmp) = controller("nan");
        let id = c.instantiate_layer("tint-color").expect("layer");
        let revision = c.vm_revision();
        c.apply(UiCommand::SetLayerParam {
            instance_id: id,
            name: "strength".to_owned(),
            value: ParamValue::Slider(f32::NAN),
        });
        assert!(c.is_dirty(), "NaN is a real change from the default");
        let depth = c.undo_depth();
        // Setting the exact same NaN payload again is a no-op (bits equal).
        c.apply(UiCommand::SetLayerParam {
            instance_id: id,
            name: "strength".to_owned(),
            value: ParamValue::Slider(f32::NAN),
        });
        assert_eq!(c.undo_depth(), depth, "NaN-to-NaN pushes nothing");
        assert_eq!(c.vm_revision(), revision + 1);
    }

    #[test]
    fn permission_gate_follows_01_item_7() {
        let (mut c, _tmp) = controller("perm");
        // Unknown until probed: never a silent open.
        assert_eq!(c.permission_gate(), PermissionGate::PromptBeforeOpen);
        c.set_permission_state(PermissionState::Granted);
        assert_eq!(c.permission_gate(), PermissionGate::Proceed);
        c.set_permission_state(PermissionState::NotRequired);
        assert_eq!(c.permission_gate(), PermissionGate::Proceed);
        c.set_permission_state(PermissionState::Denied(DeniedBy::Consent));
        assert_eq!(c.permission_gate(), PermissionGate::InAppConsent);
        for by in [DeniedBy::Policy, DeniedBy::Tcc, DeniedBy::Portal] {
            c.set_permission_state(PermissionState::Denied(by));
            assert_eq!(c.permission_gate(), PermissionGate::Blocked(by));
        }
    }

    // ---- Layer-rail lifecycle mutators (M5 Task 11 residual, ui-ux §4.3/§4.5) ----

    fn instance_order(c: &AppController) -> Vec<u64> {
        c.layers.iter().map(|l| l.instance_id).collect()
    }

    /// Finding 22 (ui-ux §Layer Order Convention): the rail is FOREGROUND-
    /// first — `vm.layers[0]` is the highest config index (drawn last,
    /// frontmost) and `vm.layers[n-1]` is config index 0 (background, drawn
    /// first). Reorder actions address rail positions; the controller maps
    /// them back onto the background-first config order the GPU walks.
    #[test]
    fn layer_rows_are_foreground_first_and_reorder_maps_to_config() {
        let (mut c, _tmp) = controller("order22");
        let (a, b, cc) = (
            c.instantiate_layer("tint-color").expect("a"),
            c.instantiate_layer("image-sticker").expect("b"),
            c.instantiate_layer("tint-color").expect("cc"),
        );
        // Config (draft) order is background-first: a → b → cc.
        assert_eq!(instance_order(&c), vec![a, b, cc]);

        // Rail order is foreground-first: vm.layers[0] = cc (frontmost), the
        // last row = a (background).
        let vm = c.build_view_model(0);
        assert_eq!(
            vm.layers.iter().map(|r| r.instance_id).collect::<Vec<_>>(),
            vec![cc, b, a],
            "the rail shows the foreground layer first"
        );

        // Moving the bottom row (a, rail position 2) to the top (rail 0) puts
        // it at the highest config index — the composited foreground.
        assert!(c.move_layer(a, 0));
        assert_eq!(
            instance_order(&c),
            vec![b, cc, a],
            "a is now the config-foreground (highest index)"
        );
        let vm = c.build_view_model(0);
        assert_eq!(
            vm.layers.iter().map(|r| r.instance_id).collect::<Vec<_>>(),
            vec![a, cc, b],
            "the rail reflects the new foreground-first order"
        );
    }

    #[test]
    fn move_layer_reorders_one_undo_step_per_drag() {
        let (mut c, _tmp) = controller("move");
        let (a, b, cc) = (
            c.instantiate_layer("tint-color").expect("a"),
            c.instantiate_layer("image-sticker").expect("b"),
            c.instantiate_layer("tint-color").expect("cc"),
        );
        assert_eq!(instance_order(&c), vec![a, b, cc]);

        // One pointer drag = exactly one MoveLayer dispatch (the rail panel
        // emits on release) = exactly one undo step, matching the gizmo-drag
        // coalescer (OPEN-UI-2). `a` sits at the bottom of the rail (rail 2);
        // drag it to the top (rail 0 = foreground).
        let depth = c.undo_depth();
        assert!(c.move_layer(a, 0));
        assert_eq!(c.undo_depth(), depth + 1, "one drag = one undo step");
        assert_eq!(instance_order(&c), vec![b, cc, a]);
        assert!(c.is_dirty());

        // The reorder publishes through the frame boundary — the path T12's
        // `reorder_through_saved_look_reuses_cached_pipelines` proves.
        let cfg = c.flush_frame_boundary().expect("dirty publishes");
        assert_eq!(
            cfg.layers.iter().map(|l| l.instance_id).collect::<Vec<_>>(),
            vec![b, cc, a]
        );

        // Undo restores the pre-drag order in one step; redo re-applies.
        c.undo();
        assert_eq!(instance_order(&c), vec![a, b, cc]);
        c.redo();
        assert_eq!(instance_order(&c), vec![b, cc, a]);

        // Moving onto the layer's current rail position is a no-op: no undo
        // entry, no publish. `a` now sits at rail 0 (config 2).
        let depth = c.undo_depth();
        assert!(c.move_layer(a, 0), "known layer");
        assert_eq!(instance_order(&c), vec![b, cc, a]);
        assert_eq!(c.undo_depth(), depth, "a no-op move pushes nothing");

        // An out-of-range rail position clamps onto a valid slot (no panic).
        assert!(c.move_layer(a, usize::MAX), "clamps without panicking");

        // Unknown layers are rejected without touching state.
        assert!(!c.move_layer(u64::MAX, 0));
    }

    #[test]
    fn duplicate_layer_clones_with_fresh_instance_id() {
        let (mut c, _tmp) = controller("dup");
        let a = c.instantiate_layer("image-sticker").expect("a");
        c.apply(UiCommand::SetLayerParam {
            instance_id: a,
            name: "opacity".to_owned(),
            value: ParamValue::Slider(0.25),
        });
        let depth = c.undo_depth();

        let b = c.duplicate_layer(a).expect("duplicate");
        assert_ne!(b, a, "fresh never-reused instance id");
        assert_eq!(c.undo_depth(), depth + 1, "duplicate is undoable");
        assert!(c.is_dirty());
        assert_eq!(
            param_of(&c, b, "opacity"),
            Some(ParamValue::Slider(0.25)),
            "params cloned"
        );
        assert_eq!(c.selected_layer(), Some(b), "the copy becomes selected");
        assert_eq!(c.layers.len(), 2, "the copy sits adjacent to the source");

        // Undo removes the copy and keeps the source untouched.
        c.undo();
        assert_eq!(c.layers.len(), 1);
        assert_eq!(c.layers[0].instance_id, a);
        assert_eq!(param_of(&c, a, "opacity"), Some(ParamValue::Slider(0.25)));

        // Unknown layers are rejected.
        assert!(c.duplicate_layer(u64::MAX).is_none());
    }

    /// Finding 23: the 32-layer cap is enforced in EVERY creation path —
    /// instantiate and duplicate refuse at the cap, and freeing a slot frees
    /// exactly one.
    #[test]
    fn layer_cap_is_enforced_on_instantiate_and_duplicate() {
        let (mut c, _tmp) = controller("cap");

        // Fill to MAX_LAYERS through instantiate.
        for _ in 0..MAX_LAYERS {
            assert!(c.instantiate_layer("tint-color").is_some());
        }
        assert_eq!(c.layers.len(), MAX_LAYERS);

        // The 33rd instantiate is refused; the stack is untouched.
        assert!(c.instantiate_layer("tint-color").is_none());
        assert_eq!(c.layers.len(), MAX_LAYERS);

        // Duplicate at the cap is refused too.
        let first = c.layers[0].instance_id;
        assert!(c.duplicate_layer(first).is_none());
        assert_eq!(c.layers.len(), MAX_LAYERS);

        // Removing one layer frees exactly one slot.
        assert!(c.remove_layer(first));
        assert_eq!(c.layers.len(), MAX_LAYERS - 1);
        assert!(c.instantiate_layer("tint-color").is_some());
        assert_eq!(c.layers.len(), MAX_LAYERS);
    }

    /// Finding 23: an oversized Look file is truncated to [`MAX_LAYERS`] on
    /// load with an explicit diagnostic count — excess layers are never
    /// silently dropped downstream. A Look that fits resets the counter.
    #[test]
    fn oversized_look_is_truncated_with_a_diagnostic_count() {
        let (mut c, _tmp) = controller("capload");
        let total = MAX_LAYERS + 8;

        let layers = (0..total)
            .map(|i| LayerSnapshot {
                instance_id: i as u64 + 1,
                plugin_id: "tint-color".to_owned(),
                enabled: true,
                opacity: 1.0,
                scope: None,
                blend: None,
                scale: None,
                params: BTreeMap::new(),
            })
            .collect();
        let huge = LookFile {
            name: "Huge".to_owned(),
            layers,
            ..LookFile::default()
        };
        c.store().save_look(&huge).expect("save oversized look");

        // Load truncates to the cap and reports the dropped count.
        c.apply(UiCommand::Look(LookAction::Load {
            name: "Huge".to_owned(),
        }));
        assert_eq!(c.layers.len(), MAX_LAYERS, "truncated to the cap");
        assert_eq!(
            c.look_truncated_count(),
            total - MAX_LAYERS,
            "the excess is counted for diagnostics"
        );

        // A Look that fits loads whole and resets the counter to 0.
        let fits = LookFile {
            name: "Fits".to_owned(),
            layers: huge.layers[..3].to_vec(),
            ..LookFile::default()
        };
        c.store().save_look(&fits).expect("save fitting look");
        c.apply(UiCommand::Look(LookAction::Load {
            name: "Fits".to_owned(),
        }));
        assert_eq!(c.layers.len(), 3);
        assert_eq!(
            c.look_truncated_count(),
            0,
            "a fitting Look truncates nothing"
        );
    }

    /// Finding 26: a corrupt Look's FIRST load only surfaces a notice — the
    /// draft and the file stay untouched. Loading the SAME name again is the
    /// explicit acknowledgment that replaces the draft with the empty
    /// placeholder and clears the notice. A clean load of another Look (or a
    /// successful save) also clears a stale notice without acknowledging it.
    #[test]
    fn corrupt_look_requires_explicit_acknowledgment_before_replacing_draft() {
        let (mut c, _tmp) = controller("ackload");
        c.instantiate_layer("tint-color").expect("layer");
        let draft_len = c.layers.len();

        // Hand-write a Look file that cannot parse: the only pathology is
        // corrupt content (schema v1 would parse fine).
        let broken_path = c.store().preset_path("Broken");
        fs::create_dir_all(broken_path.parent().expect("presets dir")).expect("presets dir");
        fs::write(broken_path, "name = [unclosed\n").expect("write corrupt look");

        // First load: notice only — the draft is untouched.
        c.apply(UiCommand::Look(LookAction::Load {
            name: "Broken".to_owned(),
        }));
        assert_eq!(
            c.pending_load_issue(),
            Some(&("Broken".to_owned(), LoadIssue::Corrupt)),
            "the first load surfaces the notice"
        );
        assert_eq!(c.layers.len(), draft_len, "the draft is untouched");
        assert_eq!(c.look_name(), "Default", "the look name is untouched");

        // Loading a DIFFERENT name does not acknowledge the pending issue;
        // it loads cleanly and clears the stale notice.
        let fits = LookFile {
            name: "Fits".to_owned(),
            ..LookFile::default()
        };
        c.store().save_look(&fits).expect("save fits look");
        c.apply(UiCommand::Look(LookAction::Load {
            name: "Fits".to_owned(),
        }));
        assert_eq!(
            c.pending_load_issue(),
            None,
            "a clean load clears the stale notice"
        );

        // Re-arm the notice, then acknowledge it: the second Load of the same
        // name replaces the draft with the empty placeholder.
        c.apply(UiCommand::Look(LookAction::Load {
            name: "Broken".to_owned(),
        }));
        assert!(c.pending_load_issue().is_some());
        c.apply(UiCommand::Look(LookAction::Load {
            name: "Broken".to_owned(),
        }));
        assert_eq!(c.pending_load_issue(), None, "acknowledged → cleared");
        assert!(c.layers.is_empty(), "the draft became the placeholder");
        assert_eq!(c.look_name(), "Broken");
        assert!(c.undo_depth() >= 1, "the swap is undoable");
    }

    /// Finding 26 (revert side): Revert on a corrupt current Look surfaces
    /// the notice instead of silently leaving the placeholder — and the undo
    /// toast does not arm (nothing was loaded).
    #[test]
    fn revert_of_a_corrupt_look_surfaces_the_notice() {
        let (mut c, _tmp) = controller("revert-corrupt");
        // Acknowledged corrupt Load → the corrupt file becomes the current
        // Look with the empty placeholder draft.
        let broken_path = c.store().preset_path("Broken");
        fs::create_dir_all(broken_path.parent().expect("presets dir")).expect("presets dir");
        fs::write(broken_path, "name = [unclosed\n").expect("write corrupt look");
        c.apply(UiCommand::Look(LookAction::Load {
            name: "Broken".to_owned(),
        }));
        c.apply(UiCommand::Look(LookAction::Load {
            name: "Broken".to_owned(),
        }));
        assert_eq!(c.look_name(), "Broken");
        assert_eq!(c.pending_load_issue(), None, "acknowledged → cleared");
        // The acknowledged load's own toast drains first (the shell consumed
        // it on the pass after the swap — the draft WAS replaced).
        assert_eq!(c.take_look_toast().as_deref(), Some("Broken"));

        // Revert: the corrupt file cannot be reloaded → the notice re-arms,
        // and no NEW undo toast fires (the draft was NOT replaced by a Look).
        c.apply(UiCommand::Look(LookAction::Revert));
        assert_eq!(
            c.pending_load_issue(),
            Some(&("Broken".to_owned(), LoadIssue::Corrupt)),
            "the reload failure re-arms the notice"
        );
        assert!(
            c.take_look_toast().is_none(),
            "nothing was loaded — the undo toast stays clear"
        );
    }

    /// Finding 26: the settings-load issue is retained by the controller —
    /// never silently dropped at `new()`. A corrupt `settings.toml` surfaces
    /// [`LoadIssue::Corrupt`]; a clean or absent file surfaces `None`. The
    /// shell drains this via [`Self::settings_issue`] for the one-time notice.
    #[test]
    fn settings_load_issue_is_retained_not_dropped() {
        let tmp = TempDir::new("settings-issue");
        fs::write(tmp.path().join("settings.toml"), "not toml {{{").expect("corrupt settings");
        let c = AppController::new(
            Box::new(MockPipeline::default()),
            SettingsStore::with_root(tmp.path()),
            HostPlatform::Linux,
        );
        assert_eq!(c.settings_issue(), Some(LoadIssue::Corrupt));

        // Absent settings → no issue (defaults, nothing to report).
        let tmp = TempDir::new("settings-absent");
        let c = AppController::new(
            Box::new(MockPipeline::default()),
            SettingsStore::with_root(tmp.path()),
            HostPlatform::Linux,
        );
        assert_eq!(c.settings_issue(), None);
    }

    #[test]
    fn rename_layer_stores_a_label_and_rejects_blank_names() {
        let (mut c, _tmp) = controller("rename");
        let a = c.instantiate_layer("tint-color").expect("a");
        assert_eq!(c.layer_label(a), None, "no label until renamed");

        let depth = c.undo_depth();
        assert!(c.rename_layer(a, "  Warm Tint  "));
        assert_eq!(
            c.layer_label(a),
            Some("Warm Tint"),
            "names trim like the Look naming rules"
        );
        assert_eq!(c.undo_depth(), depth + 1, "a Look edit joins the undo ring");
        assert!(c.is_dirty());

        // Blank/whitespace names are rejected without touching state.
        assert!(!c.rename_layer(a, "   "));
        assert!(!c.rename_layer(a, ""));
        assert_eq!(c.undo_depth(), depth + 1);
        assert_eq!(c.layer_label(a), Some("Warm Tint"));

        // Renaming to the current label is a no-op success.
        assert!(c.rename_layer(a, "Warm Tint"));
        assert_eq!(c.undo_depth(), depth + 1);

        // Unknown layers are rejected.
        assert!(!c.rename_layer(u64::MAX, "x"));
    }

    #[test]
    fn measure_delta_start_kicks_off_the_30_off_30_on_flow() {
        use crate::app::diagnostics::MeasureDeltaPhase;
        let (mut c, _tmp) = controller("measure");
        let a = c.instantiate_layer("tint-color").expect("a");

        let depth = c.undo_depth();
        assert!(c.measure_delta_start(a));
        let state = c.measure_delta_state();
        assert_eq!(state.instance_id, Some(a));
        assert_eq!(
            state.phase,
            MeasureDeltaPhase::Baseline,
            "the layer-off baseline runs first"
        );
        assert!(!c.layers[0].enabled, "the baseline needs the layer off");
        assert_eq!(
            c.undo_depth(),
            depth + 1,
            "the disable is an undoable Look edit"
        );
        assert!(c.is_dirty());

        // An already-disabled layer starts the flow with no extra undo entry.
        c.set_layer_enabled(a, false);
        let depth = c.undo_depth();
        assert!(c.measure_delta_start(a));
        assert_eq!(c.measure_delta_state().phase, MeasureDeltaPhase::Baseline);
        assert_eq!(c.undo_depth(), depth, "nothing new to undo");

        // Unknown layers are rejected.
        assert!(!c.measure_delta_start(u64::MAX));
    }

    /// Finding 15: the full 30-off/30-on flow through the controller — 30
    /// layer-off frames fill the baseline, the 30th re-enables the layer, 30
    /// layer-on frames complete the measurement with the mean delta, and the
    /// layer ends in its pre-measurement state.
    #[test]
    fn measure_delta_record_drives_the_full_flow() {
        use crate::app::diagnostics::MeasureDeltaPhase;
        let (mut c, _tmp) = controller("measure-flow");
        let a = c.instantiate_layer("tint-color").expect("a");

        assert!(c.measure_delta_start(a));
        assert!(!c.layers[0].enabled);

        // 29 layer-off frames: the baseline accumulates, no transition.
        for _ in 0..29 {
            c.measure_delta_record(1_000_000);
        }
        assert_eq!(c.measure_delta_state().phase, MeasureDeltaPhase::Baseline);
        assert!(!c.layers[0].enabled);

        // The 30th layer-off frame is BaselineComplete → the layer is
        // re-enabled for the on phase.
        c.measure_delta_record(1_000_000);
        assert_eq!(c.measure_delta_state().baseline_frames, 30);
        assert!(c.layers[0].enabled, "BaselineComplete re-enables the layer");

        // 30 layer-on frames complete the measurement; the first on-frame
        // flips Baseline → Active. delta = mean(on) − mean(off).
        for _ in 0..30 {
            c.measure_delta_record(2_000_000);
        }
        let state = c.measure_delta_state();
        assert_eq!(state.phase, MeasureDeltaPhase::Complete);
        assert_eq!(state.active_frames, 30);
        assert_eq!(state.delta_ns, Some(1_000_000));
        assert!(c.layers[0].enabled, "pre-measurement state was enabled");
    }

    /// Finding 15: Complete restores a DISABLED pre-measurement state — the
    /// flow must not leave the layer on when the user had it off.
    #[test]
    fn measure_delta_complete_restores_a_disabled_pre_state() {
        use crate::app::diagnostics::MeasureDeltaPhase;
        let (mut c, _tmp) = controller("measure-restore");
        let a = c.instantiate_layer("tint-color").expect("a");
        c.set_layer_enabled(a, false);
        assert!(!c.layers[0].enabled);

        assert!(c.measure_delta_start(a));
        assert!(!c.layers[0].enabled, "already off: no extra undo entry");
        for _ in 0..30 {
            c.measure_delta_record(1_000_000);
        }
        assert!(
            c.layers[0].enabled,
            "the baseline re-enables for the on phase"
        );
        for _ in 0..30 {
            c.measure_delta_record(2_000_000);
        }
        assert_eq!(c.measure_delta_state().phase, MeasureDeltaPhase::Complete);
        assert!(
            !c.layers[0].enabled,
            "Complete restores the pre-measurement off state"
        );
    }

    /// Finding 15: cancel abandons the measurement and restores the
    /// pre-measurement state; a layer removed mid-measurement cancels the
    /// tracker instead of panicking.
    #[test]
    fn measure_delta_cancel_restores_and_a_removed_layer_cancels() {
        use crate::app::diagnostics::MeasureDeltaPhase;
        let (mut c, _tmp) = controller("measure-cancel");
        let a = c.instantiate_layer("tint-color").expect("a");

        assert!(c.measure_delta_start(a));
        assert!(!c.layers[0].enabled);
        c.measure_delta_record(1_000_000);
        c.measure_delta_cancel();
        assert_eq!(c.measure_delta_state().phase, MeasureDeltaPhase::Idle);
        assert!(
            c.layers[0].enabled,
            "cancel restores the pre-measurement state"
        );

        // A removed layer cancels rather than panicking.
        let b = c.instantiate_layer("image-sticker").expect("b");
        assert!(c.measure_delta_start(b));
        assert!(c.remove_layer(b));
        c.measure_delta_record(500_000);
        assert_eq!(c.measure_delta_state().phase, MeasureDeltaPhase::Idle);
    }

    #[test]
    fn advanced_scale_and_blend_are_undoable_param_edits() {
        let (mut c, _tmp) = controller("advanced");
        let a = c.instantiate_layer("tint-color").expect("a");
        // Manifest-derived defaults (a filter's blend comes from its shader
        // entry), captured rather than assumed.
        let (orig_scale, orig_blend) = (c.layers[0].scale, c.layers[0].blend);
        let depth = c.undo_depth();

        assert!(c.set_pass_scale(a, PassScale::Half));
        assert_eq!(c.layers[0].scale, PassScale::Half);
        assert_eq!(c.undo_depth(), depth + 1);
        assert!(c.is_dirty());

        // Same value → no new undo entry (enums compare exactly; the NaN-safe
        // bits discipline applies to the float params, not these).
        assert!(c.set_pass_scale(a, PassScale::Half));
        assert_eq!(c.undo_depth(), depth + 1);

        assert!(c.set_blend_mode(a, BlendMode::Additive));
        assert_eq!(c.layers[0].blend, BlendMode::Additive);
        assert_eq!(c.undo_depth(), depth + 2);

        // Undo walks both edits back in order.
        c.undo();
        assert_eq!(c.layers[0].blend, orig_blend);
        c.undo();
        assert_eq!(c.layers[0].scale, orig_scale);

        // Unknown layers are rejected.
        assert!(!c.set_pass_scale(u64::MAX, PassScale::Quarter));
        assert!(!c.set_blend_mode(u64::MAX, BlendMode::Replace));
    }

    #[test]
    fn mirror_output_setter_follows_device_prefs_treatment() {
        let (mut c, _tmp) = controller("mirror");
        assert!(c.mirror_output());
        let revision = c.vm_revision();

        c.set_mirror_output(false);
        assert!(!c.mirror_output());
        assert!(!c.is_dirty(), "mirror output NEVER marks the Look dirty");
        assert!(!c.can_undo(), "mirror output NEVER pushes Undo");
        assert_eq!(c.vm_revision(), revision + 1, "but the view updates");

        // Immediate apply: the frame boundary publishes the new config.
        let cfg = c.flush_frame_boundary().expect("pending publish");
        assert!(!cfg.mirror_output);
        assert!(c.flush_frame_boundary().is_none());

        // Setting the same value again is a no-op.
        let revision = c.vm_revision();
        c.set_mirror_output(false);
        assert_eq!(c.vm_revision(), revision);
    }

    // ---- UX-09 (Task 12): "Fit window to preview" window geometry ----
    //
    // The target-size math is headless here; the shell (panels/mod.rs)
    // supplies the per-tier chrome widths/heights (visible rails + gutter,
    // I/O bar + banner + diagnostics + viewport toolbar) and window.rs
    // supplies the OS scale + monitor work area. Every target must make the
    // viewport stage match the output aspect (no avoidable letterbox) while
    // staying the NEAREST inner size to the current window, and the action
    // must never touch device prefs, the Look draft, or the dirty state.

    /// Chrome heights for the closed-diagnostics case: I/O bar 48 + banner 0
    /// + diagnostics bar 28 + viewport toolbar 28 (the shell's constants).
    const FIT_CHROME_H: f32 = 104.0;

    fn fit_input(
        inner_px: (u32, u32),
        os_scale: f32,
        aspect: (u32, u32),
        chrome_w_pts: f32,
        chrome_h_pts: f32,
        work_area_px: Option<(u32, u32)>,
    ) -> WindowFitInput {
        WindowFitInput {
            inner_px,
            os_scale,
            output_aspect_px: aspect,
            chrome_w_pts,
            chrome_h_pts,
            work_area_px,
        }
    }

    /// The stage aspect a target produces: subtract the chrome (converted to
    /// physical px by OS × UI scale) and compare width:height against the
    /// output aspect.
    fn stage_aspect(target: &WindowFitTarget, input: &WindowFitInput, ui_scale: f32) -> f32 {
        let scale = input.os_scale * ui_scale;
        let w = target.width_px as f32 - input.chrome_w_pts * scale;
        let h = target.height_px as f32 - input.chrome_h_pts * scale;
        w / h
    }

    /// One physical window (1600×1000, OS scale 1.0); the UI scale moves the
    /// effective logical width across all four tiers, and the chrome follows
    /// each tier's currently visible rails (never a tier switch): Wide/
    /// Standard 280+300 rails, Compact right rail only, Narrow the 28 px
    /// drawer gutter. Every target must land the stage on the output aspect
    /// AND be the nearest inner size (window-space delta orthogonal to the
    /// aspect-constraint direction).
    #[test]
    fn ux12_fit_window_target_matches_output_aspect_at_every_scale_and_tier() {
        let cases: [(f32, f32); 4] = [
            (1.0, 580.0),  // 1600 pts → Wide
            (1.25, 580.0), // 1280 pts → Standard
            (1.5, 300.0),  // 1066 pts → Compact
            (2.0, 28.0),   // 800 pts  → Narrow
        ];
        let (mut c, _tmp) = controller("fit-scales");
        let a = 1920.0 / 1080.0;
        for (ui_scale, chrome_w) in cases {
            let mut prefs = c.prefs().clone();
            prefs.ui_scale = ui_scale;
            c.apply_device_prefs(prefs).expect("apply ui_scale");
            let input = fit_input(
                (1600, 1000),
                1.0,
                (1920, 1080),
                chrome_w,
                FIT_CHROME_H,
                None,
            );
            let target = c.plan_window_fit(&input);
            assert!(!target.imprecise, "scale {ui_scale}: exact fit is possible");
            let got = stage_aspect(&target, &input, ui_scale);
            assert!(
                (got - a).abs() < 5e-3,
                "scale {ui_scale}: stage aspect {got:.4} != output aspect {a:.4} (letterbox)"
            );
            // Nearest-target property: the projection residual is orthogonal
            // to the constraint direction (a, 1) in window space.
            let dot = (target.width_px as f32 - 1600.0) * a + (target.height_px as f32 - 1000.0);
            assert!(
                dot.abs() < 2.0,
                "scale {ui_scale}: target is not the nearest fit (dot {dot:.2})"
            );
        }
    }

    /// Custom (user-dragged) rail widths shift the target: the shell clamps
    /// them to 240..360 / 260..400, so both extremes give chrome 640 instead
    /// of the default 580 — the aspect still lands exactly, and the target
    /// matches the hand-computed Euclidean projection.
    #[test]
    fn ux12_fit_window_custom_rail_widths_shift_the_target() {
        let (mut c, _tmp) = controller("fit-rails");
        let mut prefs = c.prefs().clone();
        prefs.rail_widths = [240, 400];
        c.apply_device_prefs(prefs).expect("apply rails");
        let input = fit_input((1600, 1000), 1.0, (1920, 1080), 640.0, FIT_CHROME_H, None);
        let target = c.plan_window_fit(&input);
        assert!(!target.imprecise);
        let a = 1920.0 / 1080.0;
        let got = stage_aspect(&target, &input, 1.0);
        assert!(
            (got - a).abs() < 5e-3,
            "custom rails: stage aspect {got:.4}"
        );
        // Projection: stage (960, 896) → height 625.57 → (1752.1, 729.6).
        assert!(
            (target.width_px as f32 - 1752.1).abs() < 1.0
                && (target.height_px as f32 - 729.6).abs() < 1.0,
            "custom-rail target off the projection: {target:?}"
        );
    }

    /// Work-area clamping is per axis and flags the exact fit impossible
    /// (the shell explains via the toast overlay); a roomy work area leaves
    /// the exact target untouched.
    #[test]
    fn ux12_fit_window_clamps_to_the_work_area_and_reports_imprecise() {
        let (c, _tmp) = controller("fit-clamp");
        // Wide-tier projection target: (1737.7, 755.2) physical px.
        let exact = c.plan_window_fit(&fit_input(
            (1600, 1000),
            1.0,
            (1920, 1080),
            580.0,
            FIT_CHROME_H,
            None,
        ));
        assert!(!exact.imprecise);
        assert!((exact.width_px as f32 - 1737.7).abs() < 1.0, "{exact:?}");
        assert!((exact.height_px as f32 - 755.2).abs() < 1.0, "{exact:?}");

        // Width beyond the work area: clamped, imprecise.
        let clamped = c.plan_window_fit(&fit_input(
            (1600, 1000),
            1.0,
            (1920, 1080),
            580.0,
            FIT_CHROME_H,
            Some((1400, 900)),
        ));
        assert!(clamped.imprecise);
        assert_eq!(clamped.width_px, 1400);
        assert_eq!(clamped.height_px, 755);

        // Both axes beyond: both clamp.
        let clamped2 = c.plan_window_fit(&fit_input(
            (1600, 1000),
            1.0,
            (1920, 1080),
            580.0,
            FIT_CHROME_H,
            Some((1400, 700)),
        ));
        assert!(clamped2.imprecise);
        assert_eq!(clamped2.width_px, 1400);
        assert_eq!(clamped2.height_px, 700);

        // Roomy work area: unchanged, still exact.
        let free = c.plan_window_fit(&fit_input(
            (1600, 1000),
            1.0,
            (1920, 1080),
            580.0,
            FIT_CHROME_H,
            Some((2000, 1200)),
        ));
        assert!(!free.imprecise);
        assert_eq!(free.width_px, exact.width_px);
        assert_eq!(free.height_px, exact.height_px);
    }

    /// The action never mutates device prefs, the Look draft, the dirty
    /// state, or the output config (resolution / aspect mode) — a dirty
    /// draft with non-default prefs stays exactly as it was.
    #[test]
    fn ux12_fit_window_never_touches_prefs_dirty_or_output_config() {
        let (mut c, _tmp) = controller("fit-invariants");
        c.instantiate_layer("image-sticker").expect("layer");
        assert!(c.is_dirty());
        let mut prefs = c.prefs().clone();
        prefs.rail_widths = [300, 350];
        prefs.diagnostics_open = true;
        prefs.ui_scale = 1.5;
        prefs.output_resolution = 720;
        prefs.aspect_fill = true;
        c.apply_device_prefs(prefs).expect("apply prefs");
        let before_prefs = c.prefs().clone();
        let before_dirty = c.is_dirty();
        let before_revision = c.vm_revision();

        // Open diagnostics chrome: 48 + 0 + 188 + 28 = 264.
        c.plan_window_fit(&fit_input(
            (1600, 1000),
            1.0,
            (1920, 1080),
            650.0,
            FIT_CHROME_H + 160.0,
            None,
        ));

        assert_eq!(
            c.prefs(),
            &before_prefs,
            "device prefs untouched by the action"
        );
        assert_eq!(c.is_dirty(), before_dirty, "Look dirty state untouched");
        assert_eq!(
            c.vm_revision(),
            before_revision,
            "no view-model rebuild from the action"
        );
        assert_eq!(c.prefs().output_resolution, 720, "output config untouched");
        assert!(c.prefs().aspect_fill, "aspect mode untouched");
    }

    /// Re-fitting a window already AT the target is a fixed point (≤ 1
    /// physical px of rounding drift) — the single-shot request never walks.
    #[test]
    fn ux12_fit_window_is_idempotent_on_an_already_fitted_window() {
        let (c, _tmp) = controller("fit-idempotent");
        let first = c.plan_window_fit(&fit_input(
            (1600, 1000),
            1.0,
            (1920, 1080),
            580.0,
            FIT_CHROME_H,
            None,
        ));
        let second = c.plan_window_fit(&fit_input(
            (first.width_px, first.height_px),
            1.0,
            (1920, 1080),
            580.0,
            FIT_CHROME_H,
            None,
        ));
        assert!(!second.imprecise);
        assert!(
            second.width_px.abs_diff(first.width_px) <= 1
                && second.height_px.abs_diff(first.height_px) <= 1,
            "idempotence drift: {first:?} → {second:?}"
        );
    }

    /// A window smaller than its own chrome has no usable stage: keep the
    /// current size and flag the exact fit impossible (the shell explains).
    #[test]
    fn ux12_fit_window_keeps_size_when_the_window_is_smaller_than_its_chrome() {
        let (c, _tmp) = controller("fit-degenerate");
        let target = c.plan_window_fit(&fit_input(
            (100, 50),
            1.0,
            (1920, 1080),
            580.0,
            FIT_CHROME_H,
            None,
        ));
        assert_eq!(target.width_px, 100);
        assert_eq!(target.height_px, 50);
        assert!(target.imprecise);
    }

    /// UX-09's evidence case: a tall (portrait) capture. The nearest target
    /// grows the window's height instead of letterboxing the stage.
    #[test]
    fn ux12_fit_window_targets_tall_output_without_letterbox() {
        let (c, _tmp) = controller("fit-tall");
        let input = fit_input((1600, 1000), 1.0, (1080, 1920), 580.0, FIT_CHROME_H, None);
        let target = c.plan_window_fit(&input);
        assert!(!target.imprecise);
        let a = 1080.0 / 1920.0;
        let got = stage_aspect(&target, &input, 1.0);
        assert!(
            (got - a).abs() < 5e-3,
            "tall output: stage aspect {got:.4} != {a:.4}"
        );
        assert!(
            target.height_px > 1000,
            "a portrait stage needs a taller window: {target:?}"
        );
        // Projection: stage (1020, 896) → height 1116.5 → (1207.9, 1220.5).
        assert!((target.width_px as f32 - 1207.9).abs() < 1.5, "{target:?}");
        assert!((target.height_px as f32 - 1220.5).abs() < 1.5, "{target:?}");
    }

    // ---- VL (Task 1): viewport window-lock — width→height derivation ----
    //
    // The lock PRESERVES the current inner width and derives the height that
    // lands the viewport stage on the output aspect. Same PURE contract as
    // plan_window_fit: never mutates prefs/draft/dirty/undo. Chrome deltas in
    // these tests are literal numbers — the app layer never imports the
    // frontend's chrome constants.

    /// 16:9 at scale 1.0: the width is PRESERVED (1400) and the height is
    /// derived from it — stage_w = 1400 − 580 = 820, 820 / (16/9) + 104 =
    /// 565.25 (the brief's "≈ 566"). The stage lands exactly on the aspect.
    #[test]
    fn plan_window_lock_preserves_width_and_derives_the_locked_height() {
        let (c, _tmp) = controller("lock-basic");
        let input = fit_input((1400, 900), 1.0, (1920, 1080), 580.0, FIT_CHROME_H, None);
        let target = c.plan_window_lock(&input);
        assert_eq!(target.width_px, 1400, "width preserved");
        assert!(
            (target.height_px as f32 - 565.25).abs() < 1.0,
            "derived height: {target:?}"
        );
        assert!(!target.imprecise);
        let a = 1920.0 / 1080.0;
        let got = stage_aspect(&target, &input, 1.0);
        assert!((got - a).abs() < 5e-3, "stage aspect {got:.4} != {a:.4}");
    }

    /// Opening the diagnostics strip adds 34 pt of chrome (104 → 138): at
    /// scale 1.0 the target height rises by exactly 34.0 × scale. Width is
    /// untouched by the chrome change.
    #[test]
    fn plan_window_lock_chrome_delta_raises_the_height_exactly() {
        let (c, _tmp) = controller("lock-stats");
        let closed = c.plan_window_lock(&fit_input(
            (1400, 900),
            1.0,
            (1920, 1080),
            580.0,
            104.0,
            None,
        ));
        let open = c.plan_window_lock(&fit_input(
            (1400, 900),
            1.0,
            (1920, 1080),
            580.0,
            138.0,
            None,
        ));
        assert_eq!(
            open.height_px,
            closed.height_px + 34,
            "chrome_h 104 → 138 raises the target by 34.0 × scale"
        );
        assert_eq!(open.width_px, closed.width_px, "width untouched");
    }

    /// Below the 800 pt floor the width is clamped UP to round(800.0) and the
    /// height is RE-DERIVED at the floor width — the lock stays exact.
    #[test]
    fn plan_window_lock_clamps_to_the_min_width_and_rederives_height() {
        let (c, _tmp) = controller("lock-floor");
        let target = c.plan_window_lock(&fit_input(
            (700, 400),
            1.0,
            (1920, 1080),
            580.0,
            FIT_CHROME_H,
            None,
        ));
        assert_eq!(target.width_px, 800);
        // stage_w = 800 − 580 = 220 → 220/(16/9) + 104 = 227.75 → 228.
        assert!((target.height_px as f32 - 227.75).abs() < 1.0, "{target:?}");
        assert!(!target.imprecise);
    }

    /// A work area that cannot host the full width shrinks the WIDTH (never
    /// the height); the height is re-derived at the clamped width, so the
    /// lock survives exactly and stays precise.
    #[test]
    fn plan_window_lock_shrinks_width_to_fit_the_work_area_and_stays_exact() {
        let (c, _tmp) = controller("lock-work");
        let input = fit_input(
            (2000, 1500),
            1.0,
            (1920, 1080),
            580.0,
            FIT_CHROME_H,
            Some((1000, 600)),
        );
        let target = c.plan_window_lock(&input);
        assert!(!target.imprecise, "the lock survives the shrink exactly");
        assert_eq!(target.width_px, 1000);
        // stage_w = 1000 − 580 = 420 → 420/(16/9) + 104 = 340.25 ≤ 600.
        assert!((target.height_px as f32 - 340.25).abs() < 1.0, "{target:?}");
        assert!(target.height_px <= 600);
    }

    /// Work area smaller than the floor needs: the FLOOR wins — width = 800,
    /// the height stays derived (it may exceed the work area), imprecise.
    #[test]
    fn plan_window_lock_floor_wins_when_the_work_area_is_too_small() {
        let (c, _tmp) = controller("lock-conflict");
        let target = c.plan_window_lock(&fit_input(
            (2000, 1500),
            1.0,
            (1920, 1080),
            580.0,
            FIT_CHROME_H,
            Some((700, 300)),
        ));
        assert_eq!(target.width_px, 800, "floor wins over the work area");
        // stage_w = 800 − 580 = 220 → 227.75, derived even if > work_h.
        assert!((target.height_px as f32 - 227.75).abs() < 1.0, "{target:?}");
        assert!(target.imprecise);
    }

    /// A window narrower than its chrome has no usable stage: keep the
    /// current size and flag the exact lock impossible (the shell explains).
    #[test]
    fn plan_window_lock_keeps_size_when_the_window_is_narrower_than_chrome() {
        let (c, _tmp) = controller("lock-degenerate");
        let target = c.plan_window_lock(&fit_input(
            (300, 200),
            1.0,
            (1920, 1080),
            580.0,
            FIT_CHROME_H,
            None,
        ));
        assert_eq!(target.width_px, 300);
        assert_eq!(target.height_px, 200);
        assert!(target.imprecise);
    }

    /// A window already AT the lock target is a no-op (≤ 2 physical px of
    /// rounding drift) — the single-shot request never walks.
    #[test]
    fn plan_window_lock_is_a_noop_when_already_at_the_target() {
        let (c, _tmp) = controller("lock-noop");
        let first = c.plan_window_lock(&fit_input(
            (1400, 900),
            1.0,
            (1920, 1080),
            580.0,
            FIT_CHROME_H,
            None,
        ));
        let second = c.plan_window_lock(&fit_input(
            (first.width_px, first.height_px),
            1.0,
            (1920, 1080),
            580.0,
            FIT_CHROME_H,
            None,
        ));
        assert!(!second.imprecise);
        assert!(
            second.width_px.abs_diff(first.width_px) <= 2
                && second.height_px.abs_diff(first.height_px) <= 2,
            "no-op drift: {first:?} → {second:?}"
        );
    }

    // ---- M5b Plugin Manager controller tests ----

    #[test]
    fn unregister_manifest_removes_entry_and_bumps_revision() {
        let (mut c, _tmp) = controller("pm-unreg");
        assert!(c.manifest("tint-color").is_some());
        let rev0 = c.vm_revision();
        assert!(c.unregister_manifest("tint-color"));
        assert!(c.manifest("tint-color").is_none());
        assert!(c.vm_revision() > rev0);
        let rev1 = c.vm_revision();
        assert!(!c.unregister_manifest("tint-color"));
        assert_eq!(c.vm_revision(), rev1);
    }

    struct RecordingPort(std::sync::Arc<std::sync::Mutex<MockPipeline>>);

    impl RecordingPort {
        fn new() -> (Self, std::sync::Arc<std::sync::Mutex<MockPipeline>>) {
            let inner = std::sync::Arc::new(std::sync::Mutex::new(MockPipeline::default()));
            (Self(std::sync::Arc::clone(&inner)), inner)
        }
    }

    impl PipelinePort for RecordingPort {
        fn publish_config(&mut self, cfg: Arc<PipelineConfig>) {
            self.0.lock().unwrap().publish_config(cfg);
        }

        fn reconfigure_capture(&mut self, req: greencam_core::CaptureReq) {
            self.0.lock().unwrap().reconfigure_capture(req);
        }

        fn send_output_cmd(&mut self, cmd: OutputCmd) {
            self.0.lock().unwrap().send_output_cmd(cmd);
        }

        fn unquarantine_shader(&mut self, plugin_id: &str) {
            self.0.lock().unwrap().unquarantine_shader(plugin_id);
        }

        fn poll_status(&mut self) -> StatusSnapshot {
            self.0.lock().unwrap().poll_status()
        }

        fn tick_render(
            &mut self,
        ) -> Result<crate::app::port::RenderTickOutcome, crate::app::port::RenderError> {
            self.0.lock().unwrap().tick_render()
        }

        fn poll_plugin_manager_view(&mut self) -> PluginManagerView {
            self.0.lock().unwrap().poll_plugin_manager_view()
        }

        fn plugin_manager_action(&mut self, action: crate::app::port::PluginManagerAction) {
            self.0.lock().unwrap().plugin_manager_action(action);
        }

        fn manifests(&self) -> Vec<PluginManifest> {
            self.0.lock().unwrap().manifests()
        }

        fn reset_trapped_plugin(&mut self, plugin_id: &str) {
            self.0.lock().unwrap().reset_trapped_plugin(plugin_id);
        }

        fn poll_plugin_diagnostics(&self) -> Vec<PluginDiagnostics> {
            self.0.lock().unwrap().poll_plugin_diagnostics()
        }

        fn poll_control_timing_ns(&self) -> u32 {
            self.0.lock().unwrap().poll_control_timing_ns()
        }
    }

    #[test]
    fn remove_layers_by_plugin_strips_matching_clears_selected_and_publishes() {
        let tmp = TempDir::new("pm-strip");
        let (port, shared) = RecordingPort::new();
        let mut c = AppController::new(
            Box::new(port),
            SettingsStore::with_root(tmp.path()),
            HostPlatform::Linux,
        );
        c.register_manifest(fixture_manifest("tint-color"));
        c.register_manifest(fixture_manifest("image-sticker"));

        // No matching layers: no undo, no dirty, no extra publish.
        let publishes_before = shared.lock().unwrap().published_configs.len();
        assert_eq!(c.remove_layers_by_plugin("tint-color"), 0);
        assert!(!c.is_dirty());
        assert_eq!(c.undo_depth(), 0);
        assert_eq!(
            shared.lock().unwrap().published_configs.len(),
            publishes_before
        );

        let t1 = c.instantiate_layer("tint-color").expect("tint 1");
        let s1 = c.instantiate_layer("image-sticker").expect("sticker 1");
        let t2 = c.instantiate_layer("tint-color").expect("tint 2");
        assert_eq!(c.selected_layer(), Some(t2));
        c.apply(UiCommand::SetGizmoAspectLock {
            instance_id: t2,
            locked: false,
        });
        c.rename_layer(t1, "Warm Tint");

        let rev_before = c.vm_revision();
        let publishes_mid = shared.lock().unwrap().published_configs.len();
        let removed = c.remove_layers_by_plugin("tint-color");
        assert_eq!(removed, 2);
        assert_eq!(c.selected_layer(), None);
        assert!(c.is_dirty());
        assert!(!c.publish_pending());
        assert!(c.vm_revision() > rev_before);
        assert!(c.layer_label(t1).is_none());
        let published = shared.lock().unwrap().published_configs.clone();
        assert_eq!(published.len(), publishes_mid + 1);
        let last = published.last().expect("published config");
        assert_eq!(last.layers.len(), 1);
        assert_eq!(last.layers[0].instance_id, s1);
    }

    #[test]
    fn uninstall_plugin_command_strips_layers_before_emitting_effect() {
        let tmp = TempDir::new("pm-uninstall-cmd");
        let (port, shared) = RecordingPort::new();
        let mut c = AppController::new(
            Box::new(port),
            SettingsStore::with_root(tmp.path()),
            HostPlatform::Linux,
        );
        c.register_manifest(fixture_manifest("tint-color"));
        let _ = c.instantiate_layer("tint-color").expect("tint layer");

        let effects = c.apply(UiCommand::UninstallPlugin {
            plugin_id: "tint-color".to_owned(),
        });
        assert!(matches!(
            effects.as_slice(),
            [AppEffect::UninstallPlugin { plugin_id }] if plugin_id == "tint-color"
        ));
        let last = shared
            .lock()
            .unwrap()
            .published_configs
            .last()
            .cloned()
            .expect("published config");
        assert!(last.layers.is_empty());
        assert!(c.is_dirty());
    }

    #[test]
    fn plugin_manager_commands_emit_matching_effects_and_sync_vm() {
        let tmp = TempDir::new("pm-cmds");
        let (port, shared) = RecordingPort::new();
        let mut c = AppController::new(
            Box::new(port),
            SettingsStore::with_root(tmp.path()),
            HostPlatform::Linux,
        );

        let e = c.apply(UiCommand::StartPluginInstall {
            url: "https://github.com/alice/glow".into(),
            target_subpath: Some("plugins/glow.gcplug".into()),
        });
        assert!(matches!(
            e.as_slice(),
            [AppEffect::StartPluginInstall { url, target_subpath }]
                if url == "https://github.com/alice/glow"
                && target_subpath.as_deref() == Some("plugins/glow.gcplug")
        ));

        let e = c.apply(UiCommand::ConfirmRepoPluginSelection {
            job_id: 7,
            selected_ids: vec!["a".into(), "b".into()],
        });
        assert!(matches!(
            e.as_slice(),
            [AppEffect::ConfirmRepoPluginSelection { job_id: 7, selected_ids }]
                if selected_ids == &["a", "b"]
        ));

        assert!(matches!(
            c.apply(UiCommand::DiscardRepoPluginSelection { job_id: 7 })
                .as_slice(),
            [AppEffect::DiscardRepoPluginSelection { job_id: 7 }]
        ));
        assert!(matches!(
            c.apply(UiCommand::CancelPluginInstall { job_id: 7 })
                .as_slice(),
            [AppEffect::CancelPluginInstall { job_id: 7 }]
        ));
        assert!(matches!(
            c.apply(UiCommand::CheckPluginUpdates).as_slice(),
            [AppEffect::CheckPluginUpdates]
        ));
        assert!(matches!(
            c.apply(UiCommand::CancelPluginUpdateCheck).as_slice(),
            [AppEffect::CancelPluginUpdateCheck]
        ));

        let rev0 = c.vm_revision();
        {
            let mut guard = shared.lock().unwrap();
            guard.plugin_manager_view.revision = 3;
            guard.plugin_manager_view.update_rate_limited = true;
            guard.plugin_manager_view.marketplace_enabled = false;
        }
        let vm = c.build_view_model(100);
        assert!(c.vm_revision() > rev0);
        assert_eq!(vm.plugin_manager.revision, 3);
        assert!(vm.plugin_manager.update_rate_limited);
        assert!(!vm.plugin_manager.marketplace_enabled);
    }

    #[test]
    fn interactive_manifest_defaults_and_preset_round_trip() {
        let tmp = TempDir::new("tier2-defaults");
        let (port, shared) = RecordingPort::new();
        let mut c = AppController::new(
            Box::new(port),
            SettingsStore::with_root(tmp.path()),
            HostPlatform::Linux,
        );
        let mut aura = fixture_manifest("tint-color");
        aura.id = "golden-aura".to_owned();
        aura.kind = None;
        aura.wasm = Some("plugin.wasm".to_owned());
        aura.shaders = vec![greencam_plugin::manifest::ShaderEntry {
            name: "aura".to_owned(),
            path: "shaders/golden_aura.wgsl".to_owned(),
            entry: "fs_main".to_owned(),
            vertex_entry: "vs_main".to_owned(),
            scale: 1.0,
            scope: LayerScope::All,
            blend: Some(BlendMode::Additive),
        }];
        let mut bubbles = fixture_manifest("tint-color");
        bubbles.id = "soap-bubble-play".to_owned();
        bubbles.kind = None;
        bubbles.wasm = Some("plugin.wasm".to_owned());
        bubbles.shaders = vec![greencam_plugin::manifest::ShaderEntry {
            name: "bubbles".to_owned(),
            path: "shaders/soap_bubbles.wgsl".to_owned(),
            entry: "fs_main".to_owned(),
            vertex_entry: "vs_main".to_owned(),
            scale: 1.0,
            scope: LayerScope::All,
            blend: None,
        }];
        c.register_manifest(aura);
        c.register_manifest(bubbles);

        let aura_id = c.instantiate_layer("golden-aura").expect("aura layer");
        let bubble_id = c
            .instantiate_layer("soap-bubble-play")
            .expect("bubble layer");
        let cfg = c.current_config_arc();
        assert_eq!(cfg.layers[0].kind, LayerKind::Interactive);
        assert_eq!(cfg.layers[0].blend, BlendMode::Additive);
        assert_eq!(cfg.layers[1].kind, LayerKind::Interactive);
        assert_eq!(cfg.layers[1].blend, BlendMode::SrcOver);

        // Save and reload preset LookFile; layer_defaults preserves kind + blend.
        let _ = c.apply(UiCommand::Look(LookAction::SaveAs {
            name: "AuraLook".to_owned(),
        }));
        let _ = c.remove_layer(aura_id);
        let _ = c.remove_layer(bubble_id);
        assert!(c.current_config_arc().layers.is_empty());
        let _ = c.apply(UiCommand::Look(LookAction::Load {
            name: "AuraLook".to_owned(),
        }));
        let reloaded = c.current_config_arc();
        assert_eq!(reloaded.layers.len(), 2);
        assert_eq!(reloaded.layers[0].kind, LayerKind::Interactive);
        assert_eq!(reloaded.layers[0].blend, BlendMode::Additive);
        assert_eq!(reloaded.layers[1].kind, LayerKind::Interactive);
        assert_eq!(reloaded.layers[1].blend, BlendMode::SrcOver);

        // Diagnostics + trapped row projection + ResetTrappedPlugin command.
        shared.lock().unwrap().plugin_diagnostics = vec![PluginDiagnostics {
            plugin_id: "golden-aura".to_owned(),
            state: PluginState::Trapped,
            tier: greencam_plugin::state::PluginTier::Tier2Wasm,
            trusted: false,
            trapped_count: 1,
            uniform_overrun_count: 0,
            last_trap_reason: Some("fuel limit exceeded".to_owned()),
        }];
        c.record_control_stage(120_000);
        let vm = c.build_view_model(500);
        let aura_row = vm
            .layers
            .iter()
            .find(|r| r.plugin_id == "golden-aura")
            .expect("aura row");
        assert!(aura_row.is_trapped);
        assert_eq!(
            aura_row.last_trap_reason.as_deref(),
            Some("fuel limit exceeded")
        );
        assert_eq!(vm.diagnostics.plugin_diagnostics.len(), 1);
        assert_eq!(
            vm.diagnostics
                .control_stage
                .expect("control stage summary")
                .median_ns,
            120_000
        );

        let effects = c.apply(UiCommand::ResetTrappedPlugin("golden-aura".to_owned()));
        assert!(matches!(
            effects.as_slice(),
            [AppEffect::ResetTrappedPlugin(id)] if id == "golden-aura"
        ));
    }

    #[test]
    fn set_output_orientation_preserves_aspect_locked_overlay_pixel_size() {
        let (mut c, _tmp) = controller("orientation-sticker-aspect");
        let id = c.instantiate_layer("image-sticker").expect("sticker");
        // Set a 320x320 square sticker on 1920x1080 landscape.
        c.apply(UiCommand::UpdateLayerRect {
            instance_id: id,
            pos_param: "position".to_owned(),
            pos: [0.25, 0.25],
            size_param: "size".to_owned(),
            size: [320.0 / 1920.0, 320.0 / 1080.0],
            dragging: false,
        });
        c.set_output_orientation(OutputOrientation::Portrait);
        let layer = c.layers.iter().find(|l| l.instance_id == id).unwrap();
        let size = layer
            .params
            .iter()
            .find(|(n, _)| n == "size")
            .and_then(|(_, v)| as_vec2(v))
            .unwrap();
        let px_w = size[0] * 1080.0;
        let px_h = size[1] * 1920.0;
        assert!((px_w - 320.0).abs() < 1e-2, "px_w={px_w}");
        assert!((px_h - 320.0).abs() < 1e-2, "px_h={px_h}");

        // Wide banner (1600x400) shrinks uniformly to fit 1080 portrait width (1080x270).
        c.set_output_orientation(OutputOrientation::Landscape);
        c.apply(UiCommand::UpdateLayerRect {
            instance_id: id,
            pos_param: "position".to_owned(),
            pos: [0.05, 0.10],
            size_param: "size".to_owned(),
            size: [1600.0 / 1920.0, 400.0 / 1080.0],
            dragging: false,
        });
        c.set_output_orientation(OutputOrientation::Portrait);
        let layer = c.layers.iter().find(|l| l.instance_id == id).unwrap();
        let size = layer
            .params
            .iter()
            .find(|(n, _)| n == "size")
            .and_then(|(_, v)| as_vec2(v))
            .unwrap();
        let px_w = size[0] * 1080.0;
        let px_h = size[1] * 1920.0;
        assert!((px_w - 1080.0).abs() < 1e-1, "px_w={px_w}");
        assert!((px_h - 270.0).abs() < 1e-1, "px_h={px_h}");

        // Unlocked sticker keeps normalized size untouched across orientation flip.
        c.apply(UiCommand::SetGizmoAspectLock {
            instance_id: id,
            locked: false,
        });
        c.set_output_orientation(OutputOrientation::Landscape);
        let layer = c.layers.iter().find(|l| l.instance_id == id).unwrap();
        let after = layer
            .params
            .iter()
            .find(|(n, _)| n == "size")
            .and_then(|(_, v)| as_vec2(v))
            .unwrap();
        assert!((after[0] - size[0]).abs() < 1e-5);
        assert!((after[1] - size[1]).abs() < 1e-5);
    }
}
