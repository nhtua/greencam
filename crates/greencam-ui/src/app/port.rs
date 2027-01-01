//! [`PipelinePort`] — the seam between the app core and the render/output
//! machinery (M5 spec §6.3/§6.5), plus the frozen status/outcome types.
//! Implemented by `PipelineSession` (live, Task 7) and by [`MockPipeline`]
//! (deterministic headless tests).

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use greencam_core::{CaptureReq, EpName, FrameLayout, PipelineConfig, SinkKind, SinkState};
use greencam_io::RawCaptureFormat;
use greencam_plugin::catalog::PluginListing;
use greencam_plugin::manifest::PluginManifest;
use greencam_plugin::state::PluginDiagnostics;

/// Output-sink commands handled by the Output Thread off the UI thread
/// (spec §6.5).
#[derive(Clone, Debug)]
pub enum OutputCmd {
    /// Start the given sink with the given frame layout; builds a fresh
    /// `create_output_sink` + `OutputRouter` and attaches the readback ring.
    Start {
        sink_id: String,
        layout: FrameLayout,
    },
    /// Stop the active sink and detach the readback ring, so Preview-only
    /// mode pays zero GPU pack + PCIe readback cost (spec §6.5).
    Stop,
    /// Rebuild a degraded sink after a backoff step (`DeviceBusy`/
    /// `DeviceLost`).
    Retry,
}

/// Inline per-layer asset warning (spec §6.5): a custom-file overlay whose
/// file is missing, oversized, or of an unsupported extension falls back to
/// the bundled asset and reports here — never traps the layer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LayerAssetWarning {
    pub instance_id: u64,
    pub detail: String,
}

/// Lock-free status mailbox payload polled by the UI (spec §6.5).
#[derive(Clone, Debug)]
pub struct StatusSnapshot {
    /// Current UI-facing sink state (frozen `greencam_core::SinkState`).
    pub sink_state: SinkState,
    /// Pending inline asset warnings (spec §6.5).
    pub asset_warnings: Vec<LayerAssetWarning>,
}

/// The output sink actually live right now (finding 12). Published through
/// [`PipelinePort::active_sink`] — liveness is the pipeline's real sink
/// identity, never inferred from a preference plus a `Ready` state (a fresh
/// session is inactive but `Ready`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ActiveSink {
    /// The started sink's id (e.g. `"preview"` or a virtual-camera id).
    pub id: String,
    /// What the sink is.
    pub kind: SinkKind,
    /// Sink-instance generation: bumps on every (re)start, so a stale
    /// liveness can never masquerade as the current one.
    pub generation: u64,
}

impl Default for StatusSnapshot {
    fn default() -> Self {
        Self {
            sink_state: SinkState::Ready,
            asset_warnings: Vec::new(),
        }
    }
}

/// Owned result of one render tick (spec §6.5): returned by value so
/// `AppRuntime` never holds a `&mut` borrow across a tick (zero borrow
/// locks).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RenderTickOutcome {
    /// Preview slot id, mapping 1:1 onto `greencam-gpu`'s `PreviewSlot`
    /// (lands with Task 3a): 0 = `CameraBase`, 1 = `TargetA`, 2 = `TargetB`.
    /// Typed `u32` here so this frozen Task 1 contract compiles before the
    /// gpu-side enum exists.
    pub preview_slot: u32,
    pub width: u32,
    pub height: u32,
    /// `true` when zero layers are enabled (AM-28 zero-pass passthrough).
    pub passthrough: bool,
    pub render_passes_executed: u32,
    pub ping_pong_swaps: u32,
    /// `GpuContext` device generation; a change signals a TDR rebuild
    /// (spec §6.6).
    pub device_generation: u64,
    /// Render-target generation; bumps on startup/reconfigure/preset changes
    /// (spec §6.2).
    pub target_generation: u64,
}

/// Render-tick failure. `Err(RenderError::DeviceLost(_))` (or a changed
/// `device_generation`) triggers `AppRuntime`'s TDR recovery path
/// (spec §6.6).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RenderError {
    /// The wgpu device was lost (TDR); carries a diagnostic.
    DeviceLost(String),
}

impl fmt::Display for RenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DeviceLost(detail) => write!(f, "gpu device lost: {detail}"),
        }
    }
}

impl std::error::Error for RenderError {}

/// Per-model download status projected to the Model Manager UI.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum ModelDownloadState {
    #[default]
    NotInstalled,
    Downloading {
        downloaded_bytes: u64,
        total_bytes: u64,
    },
    Converting {
        percent: u8,
        stage: String,
    },
    Verifying,
    Installed,
    Failed(String),
}

/// Live AI engine and Model Manager telemetry snapshot polled by the UI.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AiTelemetryView {
    pub active_ep: Option<EpName>,
    pub gpu_provider_available: bool,
    pub cpu_ep_clamped: bool,
    pub active_capabilities: u32,
    pub active_model_id: Option<String>,
    pub active_model_input_size: Option<(u32, u32)>,
    pub active_model_sha256_prefix: Option<String>,
    pub model_loading: bool,
    pub warmup_ms: Option<f32>,
    pub mask_seq_lag: u64,
    pub decoupled_30hz: bool,
    pub last_error: Option<String>,
    pub installed_models: Vec<String>,
    pub download_states: BTreeMap<String, ModelDownloadState>,
    pub download_logs: BTreeMap<String, Vec<String>>,
    pub preprocess_ns: u64,
    pub inference_ns: u64,
    pub postprocess_ns: u64,
}

/// Actions sent to the Model Manager via [`PipelinePort::model_manager_action`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ModelManagerAction {
    Download(String),
    Cancel(String),
    Delete(String),
    ImportAndConvert {
        model_id: String,
        source_path: PathBuf,
        input_side: u32,
        export_fp16: bool,
    },
    Select {
        model_id: String,
        user_path: Option<PathBuf>,
    },
}

/// Actions sent to the Plugin Manager via [`PipelinePort::plugin_manager_action`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PluginManagerAction {
    StartInstall {
        url: String,
        target_subpath: Option<String>,
    },
    ConfirmRepoSelection {
        job_id: u64,
        selected_ids: Vec<String>,
    },
    DiscardRepoSelection {
        job_id: u64,
    },
    CancelInstall {
        job_id: u64,
    },
    Uninstall {
        plugin_id: String,
    },
    CheckUpdates,
    CancelUpdateCheck,
}

/// UI-framework-blind projection of a staged multi-plugin repository candidate.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RepoPluginCandidateView {
    pub id: String,
    pub subpath: String,
    pub result: Result<PluginListing, String>,
    pub previous_version: Option<String>,
}

/// UI-framework-blind summary of a completed plugin install or upgrade item.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InstalledPluginSummaryView {
    pub listing: PluginListing,
    pub previous_version: Option<String>,
}

/// Active install-job phase displayed by the Plugin Manager modal (`ui-ux.md` §4).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum PluginInstallPhase {
    #[default]
    Idle,
    Downloading {
        job_id: u64,
        downloaded_bytes: u64,
        total_bytes: u64,
    },
    Validating {
        job_id: u64,
    },
    SelectingPlugins {
        job_id: u64,
        repo: String,
        resolved_ref: String,
        candidates: Vec<RepoPluginCandidateView>,
    },
    Installing {
        job_id: u64,
    },
    Installed {
        items: Vec<InstalledPluginSummaryView>,
    },
    Cancelled,
    Failed {
        error: String,
    },
}

/// Per-plugin update check state displayed on the `Installed` tab.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum PluginUpdateView {
    #[default]
    Idle,
    Checking,
    UpToDate,
    UpdateAvailable {
        latest_commit: Option<String>,
    },
    Failed(String),
}

/// Live Plugin Manager snapshot polled by the UI (`spec.md` §6.5).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PluginManagerView {
    pub revision: u64,
    pub install_phase: PluginInstallPhase,
    pub logs: Vec<String>,
    pub installed_listings: Vec<PluginListing>,
    pub update_states: BTreeMap<String, PluginUpdateView>,
    pub update_check_in_flight: Option<(usize, usize)>,
    pub update_rate_limited: bool,
    pub user_plugins_dir: PathBuf,
    pub marketplace_enabled: bool,
    pub bundled_ids: Vec<String>,
}

/// The app-core ↔ render/output seam (exact frozen method set, spec §6.3,
/// plus M6 AI telemetry & Model Manager default no-op methods).
pub trait PipelinePort {
    /// Publish an immutable pipeline config snapshot (`Arc`, AM-6/AM-35).
    fn publish_config(&mut self, cfg: Arc<PipelineConfig>);
    /// Rebuild capture ingest for a new capture request.
    fn reconfigure_capture(&mut self, req: CaptureReq);
    /// Forward an output-sink command to the Output Thread.
    fn send_output_cmd(&mut self, cmd: OutputCmd);
    /// Restore a shader quarantined after a TDR trap.
    fn unquarantine_shader(&mut self, plugin_id: &str);
    /// Poll the latest lock-free status snapshot.
    fn poll_status(&mut self) -> StatusSnapshot;
    /// Run one render tick and return the owned outcome (zero borrow lock).
    fn tick_render(&mut self) -> Result<RenderTickOutcome, RenderError>;
    /// The output sink actually live right now, if any (finding 12). The
    /// default `None` keeps every existing implementer source-compatible;
    /// the live `PipelineSession` overrides it from its Output Thread state
    /// so the controller derives the Stop CTA from real liveness.
    fn active_sink(&self) -> Option<ActiveSink> {
        None
    }
    /// The wire codec the capture device ACTUALLY negotiated (finding 17:
    /// the "negotiated/requested format & rate" display source). Default
    /// `None` keeps every existing implementer source-compatible; the live
    /// `PipelineSession` overrides it from the open/reopen negotiation.
    fn negotiated_wire_format(&self) -> Option<RawCaptureFormat> {
        None
    }
    /// Poll the latest AI inference & Model Manager telemetry snapshot.
    fn poll_ai_telemetry(&self) -> AiTelemetryView {
        AiTelemetryView::default()
    }
    /// Forward a Model Manager action to the runtime.
    fn model_manager_action(&mut self, _action: ModelManagerAction) {}
    /// Retry loading the active AI model (e.g. after installing `libonnxruntime.so`).
    fn retry_ai_model(&mut self) {}
    /// Poll the latest Plugin Manager view snapshot.
    fn poll_plugin_manager_view(&mut self) -> PluginManagerView {
        PluginManagerView::default()
    }
    /// Forward a Plugin Manager action to the runtime.
    fn plugin_manager_action(&mut self, _action: PluginManagerAction) {}
    /// Snapshot of currently loaded plugin manifests (for live UI sync).
    fn manifests(&self) -> Vec<PluginManifest> {
        Vec::new()
    }
    /// Discard a trapped Tier-2 plugin's `wasmi::Store` and re-enable it.
    fn reset_trapped_plugin(&mut self, _plugin_id: &str) {}
    /// Poll per-plugin lifecycle and trap diagnostics.
    fn poll_plugin_diagnostics(&self) -> Vec<PluginDiagnostics> {
        Vec::new()
    }
    /// Poll the most recent frame's Tier-2 control-plane duration in ns.
    fn poll_control_timing_ns(&self) -> u32 {
        0
    }
    /// Set shared matte contour smoothing / anti-aliasing strength (`0.0..=1.0`).
    fn set_matte_smooth(&mut self, _smooth: f32) {}
    /// Live state of the Wi-Fi phone camera companion session, if active.
    fn companion_state(&self) -> Option<greencam_companion::CompanionSessionState> {
        None
    }
    /// Select the LAN IPv4 address used by the active companion pairing URL / ICE candidate.
    fn select_companion_ip(&mut self, _ip: std::net::Ipv4Addr) {}
    /// Regenerate the pairing PIN (invalidating the previous PIN and bearer token).
    fn regenerate_companion_pin(&mut self) {}
}

/// Deterministic headless [`PipelinePort`] (spec §6.3): records every call
/// for assertions and returns canned outcomes — zero GPU, zero threads.
/// Public fields keep tests able to drive statuses, generations, and TDR
/// simulation without extra API surface.
#[derive(Debug)]
pub struct MockPipeline {
    /// Status returned by `poll_status`.
    pub status: StatusSnapshot,
    /// Result returned by `tick_render`; set
    /// `Err(RenderError::DeviceLost(..))` to simulate a TDR (spec §6.6).
    pub tick_outcome: Result<RenderTickOutcome, RenderError>,
    /// Recorded `publish_config` calls.
    pub published_configs: Vec<Arc<PipelineConfig>>,
    /// Recorded `reconfigure_capture` requests.
    pub reconfigure_requests: Vec<CaptureReq>,
    /// Recorded `send_output_cmd` commands.
    pub output_commands: Vec<OutputCmd>,
    /// Recorded `unquarantine_shader` plugin ids.
    pub unquarantine_calls: Vec<String>,
    /// `tick_render` call count.
    pub ticks: u64,
    /// The [`ActiveSink`] returned by [`PipelinePort::active_sink`] (finding
    /// 12); set it to drive the Stop CTA / tally in headless tests.
    pub active_sink: Option<ActiveSink>,
    /// The [`PipelinePort::negotiated_wire_format`] value (finding 17); set
    /// it to drive the negotiated-mode display in headless tests.
    pub negotiated_codec: Option<RawCaptureFormat>,
    /// Canned AI telemetry returned by [`PipelinePort::poll_ai_telemetry`].
    pub ai_telemetry: AiTelemetryView,
    /// Recorded [`PipelinePort::model_manager_action`] calls.
    pub model_actions: Vec<ModelManagerAction>,
    /// Canned Plugin Manager view returned by [`PipelinePort::poll_plugin_manager_view`].
    pub plugin_manager_view: PluginManagerView,
    /// Recorded [`PipelinePort::plugin_manager_action`] calls.
    pub plugin_manager_actions: Vec<PluginManagerAction>,
    /// Canned manifests returned by [`PipelinePort::manifests`].
    pub manifests: Vec<PluginManifest>,
    /// Recorded [`PipelinePort::reset_trapped_plugin`] plugin ids.
    pub reset_trapped_calls: Vec<String>,
    /// Canned diagnostics returned by [`PipelinePort::poll_plugin_diagnostics`].
    pub plugin_diagnostics: Vec<PluginDiagnostics>,
    /// Canned control timing (ns) returned by [`PipelinePort::poll_control_timing_ns`].
    pub control_timing_ns: u32,
    /// Canned companion state returned by [`PipelinePort::companion_state`].
    pub companion_state: Option<greencam_companion::CompanionSessionState>,
    /// Recorded [`PipelinePort::select_companion_ip`] calls.
    pub companion_selected_ips: Vec<std::net::Ipv4Addr>,
    /// Recorded [`PipelinePort::regenerate_companion_pin`] call count.
    pub companion_regenerate_pin_calls: u64,
}

impl Default for MockPipeline {
    fn default() -> Self {
        Self {
            status: StatusSnapshot::default(),
            tick_outcome: Ok(RenderTickOutcome {
                preview_slot: 0,
                width: 640,
                height: 360,
                passthrough: true,
                render_passes_executed: 0,
                ping_pong_swaps: 0,
                device_generation: 1,
                target_generation: 1,
            }),
            published_configs: Vec::new(),
            reconfigure_requests: Vec::new(),
            output_commands: Vec::new(),
            unquarantine_calls: Vec::new(),
            ticks: 0,
            active_sink: None,
            negotiated_codec: None,
            ai_telemetry: AiTelemetryView::default(),
            model_actions: Vec::new(),
            plugin_manager_view: PluginManagerView::default(),
            plugin_manager_actions: Vec::new(),
            manifests: Vec::new(),
            reset_trapped_calls: Vec::new(),
            plugin_diagnostics: Vec::new(),
            control_timing_ns: 0,
            companion_state: None,
            companion_selected_ips: Vec::new(),
            companion_regenerate_pin_calls: 0,
        }
    }
}

impl PipelinePort for MockPipeline {
    fn publish_config(&mut self, cfg: Arc<PipelineConfig>) {
        self.published_configs.push(cfg);
    }

    fn reconfigure_capture(&mut self, req: CaptureReq) {
        self.reconfigure_requests.push(req);
    }

    fn send_output_cmd(&mut self, cmd: OutputCmd) {
        self.output_commands.push(cmd);
    }

    fn unquarantine_shader(&mut self, plugin_id: &str) {
        self.unquarantine_calls.push(plugin_id.to_owned());
    }

    fn poll_status(&mut self) -> StatusSnapshot {
        self.status.clone()
    }

    fn tick_render(&mut self) -> Result<RenderTickOutcome, RenderError> {
        self.ticks += 1;
        self.tick_outcome.clone()
    }

    fn active_sink(&self) -> Option<ActiveSink> {
        self.active_sink.clone()
    }

    fn negotiated_wire_format(&self) -> Option<RawCaptureFormat> {
        self.negotiated_codec
    }

    fn poll_ai_telemetry(&self) -> AiTelemetryView {
        self.ai_telemetry.clone()
    }

    fn model_manager_action(&mut self, action: ModelManagerAction) {
        self.model_actions.push(action);
    }

    fn poll_plugin_manager_view(&mut self) -> PluginManagerView {
        self.plugin_manager_view.clone()
    }

    fn plugin_manager_action(&mut self, action: PluginManagerAction) {
        self.plugin_manager_actions.push(action);
    }

    fn manifests(&self) -> Vec<PluginManifest> {
        self.manifests.clone()
    }

    fn reset_trapped_plugin(&mut self, plugin_id: &str) {
        self.reset_trapped_calls.push(plugin_id.to_owned());
    }

    fn poll_plugin_diagnostics(&self) -> Vec<PluginDiagnostics> {
        self.plugin_diagnostics.clone()
    }

    fn poll_control_timing_ns(&self) -> u32 {
        self.control_timing_ns
    }

    fn companion_state(&self) -> Option<greencam_companion::CompanionSessionState> {
        self.companion_state.clone()
    }

    fn select_companion_ip(&mut self, ip: std::net::Ipv4Addr) {
        self.companion_selected_ips.push(ip);
    }

    fn regenerate_companion_pin(&mut self) {
        self.companion_regenerate_pin_calls += 1;
    }
}
