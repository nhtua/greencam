//! `PipelineSession` (M5 plan Task 7): the live [`crate::app::port::PipelinePort`]
//! implementation driving `greencam-gpu` (render ticks), `greencam-io`
//! capture/output backends, and the status mailbox, per M5 spec §6.5.
//!
//! # Threading model (spec §6.5)
//!
//! * **Capture Thread** — owns the [`greencam_core::Capture`] and feeds captured
//!   frames into the Render-owned [`CaptureIngestWriter`] (latest-frame-wins,
//!   never blocks). [`PipelinePort::reconfigure_capture`] rebuilds ingest on the
//!   UI thread and hands the fresh writer to this thread over a channel; every
//!   arriving frame fires the injected wake closure (`EventLoopProxy` in
//!   windowed mode, no-op headless). Shutdown is an explicit command plus a join
//!   on drop: the OS-blind host facade does not expose the Linux-only
//!   `CancelHandle`, and `Capture::poll` never blocks by contract, so the
//!   `recv_timeout` loop observes shutdown within one poll interval.
//! * **UI/Render thread (main, single GPU submitter, AM-29)** —
//!   [`PipelinePort::tick_render`] runs `PluginHost::prepare_frame` into
//!   **stack-local** `[PreparedLayer; 32]` / `[LayerFrameInput<'_>; 32]` arrays
//!   (never stored as struct fields), resolves overlay assets strictly through
//!   the pre-built cache, and calls `RenderEngine::render_frame` once.
//! * **Output Thread** — handles [`OutputCmd`]::{Start, Stop, Retry} off the UI
//!   thread: builds a fresh `create_output_sink` + `OutputRouter` on Start/Retry,
//!   drains the readback ring into it, and publishes [`StatusSnapshot`] sink
//!   state over a channel (no mutex).
//!
//! # Preview-only readback skip (spec §6.5)
//!
//! While no output sink has been started, the engine **never** attaches the
//! `OutputReadbackRing`: Preview-only mode pays zero WGSL pack passes and zero
//! PCIe readback. Attach happens on the `OutputCmd::Start` transition — the
//! Output Thread requests it over a channel and the UI thread applies it at the
//! next `tick_render` boundary (the engine is UI-thread owned). `OutputCmd::Stop`
//! tears the session down to Preview-only: the Output Thread drops the sink and
//! router, stops draining, and requests an engine detach at the next tick
//! boundary — `RenderEngine::detach_output()` clears the ring, so Preview-only
//! mode literally pays zero GPU pack + PCIe readback cost.
//!
//! `RenderEngine::detach_output()` clears the ring, reader, and output config
//! (greencam-gpu `recovery.rs`), so a later `OutputCmd::Start` re-attach
//! rebuilds from the current preset; a device-loss rebuild re-attaches on the
//! next explicit Start. Stale reader handles consume gracefully (`None`).
//!
//! # Status mailbox
//!
//! The Output Thread publishes sink-state-only snapshots; asset warnings are
//! produced on the UI thread. [`PipelinePort::poll_status`] merges the latest of
//! both and **drains** pending warnings (inline, one-shot UI reporting).

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use greencam_ai::catalog::DOWNLOADABLE_CATALOG;
use greencam_ai::channel::{ai_channel_bus, capability_bit, AiChannelBus};
use greencam_ai::engine::{InferenceEngine, ModelReloadKey};
use greencam_ai::manager::{DownloadEvent, ModelManager};
use greencam_companion::{
    open_companion_capture, CompanionConfig, CompanionSessionHandle, CompanionSessionState,
    DEFAULT_COMPANION_PORT, WIFI_CAMERA_DEVICE_ID,
};
use greencam_core::{
    triple_mailbox_with, BlendMode, CapabilityId, Capture, CaptureReq, FrameContext, FrameLayout,
    HostError, LayerKind, ModelInputFrame, ModelInputPreset, ParamValue, PermissionState,
    PipelineConfig, PipelineError, SilhouetteFrame, SinkKind, SinkState, StageHistogram,
    YuvColorSpace,
};
use greencam_gpu::compositor::{
    CompositorError, InteractivePluginShaderDesc, LayerFrameInput, OverlayInstanceInput,
};
use greencam_gpu::limits::GpuLimits;
use greencam_gpu::output::{OutputReadbackReader, RingConfig};
use greencam_gpu::recovery::RenderEngine;
use greencam_gpu::texture::{
    select_gif_slice, AssetResizePolicy, AssetSource, TextureHandle, TextureManager,
};
use greencam_gpu::{
    CaptureIngestWriter, FilterPluginShaderDesc, GpuContext, GpuInitError, IngestError,
    IngestPipeline, UnpackInputFormat,
};
use greencam_io::host::OpenedCapture;
use greencam_io::preview::OutputRouter;
use greencam_io::{
    capture_open_may_prompt, create_output_sink, open_capture, probe_capture_permission,
    RawCaptureFormat, MOCK_DEVICE_ID, PREVIEW_SINK_ID,
};
use greencam_plugin::catalog::{
    PluginIconRef, PluginListing, PluginSource, UpdateStatus, VerificationBadge,
};
use greencam_plugin::host::{PluginHost, PluginRegistry, PreparedLayer};
use greencam_plugin::manager::{PluginManager, PluginManagerEvent};
use greencam_plugin::manifest::PluginManifest;
use greencam_plugin::state::PluginDiagnostics;
use greencam_plugin::uniform::{eval_overlay_layer, OverlayAssetRef, OverlayEval};

use crate::app::port::{
    ActiveSink, AiTelemetryView, InstalledPluginSummaryView, LayerAssetWarning, ModelDownloadState,
    ModelManagerAction, OutputCmd, PipelinePort, PluginInstallPhase, PluginManagerAction,
    PluginManagerView, PluginUpdateView, RenderError, RenderTickOutcome, RepoPluginCandidateView,
    StatusSnapshot,
};

/// Stack-local layer stack capacity — [`GpuLimits::max_layers`] (spec §6.5).
const MAX_LAYERS: usize = 32;

/// Maximum retained log lines in [`PluginManagerView::logs`].
const MAX_PLUGIN_LOGS: usize = 400;

/// Poll interval for both worker threads' command `recv_timeout` loops: short
/// enough to observe shutdown/commands within milliseconds, long enough to keep
/// idle CPU cost negligible.
const THREAD_POLL_INTERVAL: Duration = Duration::from_millis(5);

/// Construction failure for [`PipelineSession::new`] /
/// [`PipelineSession::new_headless_mock`] (spec §6.6 startup ladder).
#[derive(Debug)]
pub enum SessionError {
    /// `greencam_io::open_capture` failed (permission, busy device, …).
    Capture(HostError),
    /// Headless `wgpu` context creation failed.
    Gpu(GpuInitError),
    /// Ingest pipeline allocation failed.
    Ingest(IngestError),
    /// Compositor/engine allocation failed.
    Compositor(CompositorError),
    /// A worker thread could not be spawned.
    Spawn(std::io::Error),
    /// The named plugin is not loaded or ships no usable shader.
    Plugin(String),
}

impl fmt::Display for SessionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for SessionError {}

/// Minimum staging size for Wi-Fi companion frames (1920x1080 I420).
const WIFI_CAMERA_MAX_FRAME_BYTES: usize = 1920 * 1080 * 3 / 2;

/// UI thread → Capture Thread control messages.
enum CaptureThreadCmd {
    /// Hand off the fresh writer after [`PipelinePort::reconfigure_capture`] or geometry change.
    NewWriter {
        writer: CaptureIngestWriter,
        dims: (u32, u32),
    },
    /// Finding 9: reopen the device with this request. The Capture Thread owns
    /// the open (worker-side blocking I/O) and reports the negotiated layout or
    /// the failure back over [`CaptureStatus`]. `epoch` tags the request so a
    /// stale report (superseded by a newer reopen) is discarded by the UI.
    Reopen { epoch: u64, req: CaptureReq },
    /// User toggled camera off from the tray: drop the active capture handle
    /// and stop polling for power saving until a subsequent `Reopen`.
    Disconnect,
    /// Session drop: exit and join.
    Shutdown,
}

/// Capture Thread → UI thread reopen reports (finding 9). Consumed at the
/// `tick_render` boundary; the UI applies the fresh negotiated layout or the
/// named failure state, keyed by the request `epoch`.
enum CaptureStatus {
    /// The reopen succeeded; `layout` is the newly negotiated geometry and
    /// `wire_format` the codec the device actually negotiated (finding 17 —
    /// the negotiated-mode display source; `None` = backend reports none).
    Reopened {
        layout: FrameLayout,
        wire_format: Option<RawCaptureFormat>,
        companion_handle: Option<Arc<CompanionSessionHandle>>,
    },
    /// A live stream (e.g. Wi-Fi phone camera) changed frame dimensions mid-session.
    /// Capture writes are paused until the UI rebuilds ingest and replies `NewWriter`.
    GeometryChanged { layout: FrameLayout },
    /// The reopen's `open_capture` failed; the old device keeps running.
    OpenFailed { epoch: u64, err: HostError },
    /// Finding 18: the capture device disconnected/gone mid-stream. Polling
    /// has stopped (a dead device would error forever); the thread stays alive
    /// for [`CaptureThreadCmd::Reopen`]. The UI surfaces the named state for
    /// the backoff ladder.
    DeviceDisconnected { err: HostError },
    /// Capture was intentionally disconnected for power saving (tray toggle).
    Disconnected,
}

impl fmt::Debug for CaptureStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Reopened {
                layout,
                wire_format,
                companion_handle,
            } => f
                .debug_struct("Reopened")
                .field("layout", layout)
                .field("wire_format", wire_format)
                .field("has_companion", &companion_handle.is_some())
                .finish(),
            Self::GeometryChanged { layout } => f
                .debug_struct("GeometryChanged")
                .field("layout", layout)
                .finish(),
            Self::OpenFailed { epoch, err } => f
                .debug_struct("OpenFailed")
                .field("epoch", epoch)
                .field("err", err)
                .finish(),
            Self::DeviceDisconnected { err } => f
                .debug_struct("DeviceDisconnected")
                .field("err", err)
                .finish(),
            Self::Disconnected => write!(f, "Disconnected"),
        }
    }
}

/// Finding 18: house remediation for a PROBED (pre-open) camera permission
/// denial — the probe carries no errno-specific detail, so the UI shows the
/// generic grant-and-restart path (06 §6: the UI prompts deliberately).
const PERMISSION_REMEDIATION: &str = "Grant camera access to this application, then restart it.";

/// Hands the host's ONNX Runtime library
/// (`greencam_io::host::onnxruntime_library_path`) and bare-name fallback
/// policy (`greencam_io::host::allow_bare_onnxruntime_fallback`) to
/// `greencam-ai` (M8 spec §7.4, Windows §8.4). Call at startup before any ONNX
/// Runtime use, and after a successful Dependencies Installer run. Has no effect
/// once ONNX Runtime has loaded (one library per process).
pub fn apply_runtime_library_hint() {
    refresh_runtime_library_hint(greencam_io::host::onnxruntime_library_path);
}

/// Applies the bare-name fallback policy, preloads companion runtime libraries
/// when `lookup` returns `Some(path)`, sets the ONNX Runtime hint from
/// `lookup`, and returns what it set (`lookup` is injected for tests).
fn refresh_runtime_library_hint(lookup: impl FnOnce() -> Option<PathBuf>) -> Option<PathBuf> {
    greencam_ai::ep::set_allow_bare_runtime_name(
        greencam_io::host::allow_bare_onnxruntime_fallback(),
    );
    let path = lookup();
    if let Some(ref lib_path) = path {
        greencam_io::host::prepare_runtime_library_dir(lib_path);
    }
    greencam_ai::ep::set_runtime_library_hint(path.clone());
    path
}

fn is_wifi_camera_id(device_id: Option<&str>) -> bool {
    device_id == Some(WIFI_CAMERA_DEVICE_ID)
}

fn companion_data_dir() -> PathBuf {
    directories::ProjectDirs::from(
        greencam_core::APP_DIRS_ID.0,
        greencam_core::APP_DIRS_ID.1,
        greencam_core::APP_DIRS_ID.2,
    )
    .map(|dirs| dirs.data_local_dir().join("companion"))
    .unwrap_or_else(|| std::env::temp_dir().join("greencam-companion"))
}

fn open_capture_or_companion(
    req: CaptureReq,
    companion_dir_override: Option<&Path>,
) -> Result<(OpenedCapture, Option<Arc<CompanionSessionHandle>>), HostError> {
    if is_wifi_camera_id(req.device_id.as_deref()) {
        let data_dir = companion_dir_override
            .map(Path::to_path_buf)
            .unwrap_or_else(companion_data_dir);
        let config = CompanionConfig {
            logo_png: crate::LOGO_ICON_PNG,
            data_dir,
            preferred_port: DEFAULT_COMPANION_PORT,
            restrict_key_perms: Some(greencam_io::host::restrict_private_file_permissions),
        };
        let opened = open_companion_capture(config, req)?;
        return Ok((
            OpenedCapture {
                capture: opened.capture,
                layout: opened.layout,
                device_id: Some(WIFI_CAMERA_DEVICE_ID.to_owned()),
                wire_format: None,
            },
            Some(opened.handle),
        ));
    }
    open_capture(req).map(|opened| (opened, None))
}

/// Finding 18: probe camera permission BEFORE the first open (06 §6 / §9.1),
/// so a denial surfaces the named [`HostError::PermissionDenied`] state
/// instead of an open attempt that aborts startup. `None` = proceed;
/// `Some` = the named error to surface. The mock device and Wi-Fi companion
/// require no local OS camera permission step, so they never block.
fn permission_block(req: &CaptureReq) -> Option<HostError> {
    if matches!(
        req.device_id.as_deref(),
        Some(MOCK_DEVICE_ID) | Some(WIFI_CAMERA_DEVICE_ID)
    ) {
        return None;
    }
    if let PermissionState::Denied(denied_by) = probe_capture_permission() {
        return Some(HostError::PermissionDenied {
            denied_by,
            remediation: Cow::Borrowed(PERMISSION_REMEDIATION),
        });
    }
    None
}

/// The probed open every constructor runs: a probed denial (finding 18) or
/// the open's own error.
fn open_checked(req: CaptureReq) -> Result<OpenedCapture, HostError> {
    if let Some(err) = permission_block(&req) {
        return Err(err);
    }
    open_capture(req)
}

/// Like [`open_checked`], also opening `greencam-companion` for [`WIFI_CAMERA_DEVICE_ID`].
fn open_checked_with_companion(
    req: CaptureReq,
    companion_dir_override: Option<&Path>,
) -> Result<(OpenedCapture, Option<Arc<CompanionSessionHandle>>), HostError> {
    if let Some(err) = permission_block(&req) {
        return Err(err);
    }
    open_capture_or_companion(req, companion_dir_override)
}

/// Task 16b: the capture a windowed startup session is built on.
struct StartupCapture {
    opened: OpenedCapture,
    /// The real request to reopen on the Capture Thread once built.
    reopen: Option<CaptureReq>,
    /// The startup open failure to surface as a named state.
    surfaced: Option<HostError>,
}

/// Task 16b: startup never blocks the UI thread on a permission prompt and
/// never exits because the camera is unavailable. A real device whose open
/// may prompt starts on the mock and reopens on the Capture Thread; a real
/// device that fails to open starts on the mock and surfaces the error. The
/// mock request keeps the real request's geometry and rate. `open` is called
/// only for a direct open (never when a prompt is possible).
fn plan_startup_capture(
    req: CaptureReq,
    may_prompt: bool,
    open: impl FnOnce(CaptureReq) -> Result<OpenedCapture, HostError>,
) -> Result<StartupCapture, HostError> {
    let direct = |opened| StartupCapture {
        opened,
        reopen: None,
        surfaced: None,
    };
    if matches!(
        req.device_id.as_deref(),
        Some(MOCK_DEVICE_ID) | Some(WIFI_CAMERA_DEVICE_ID)
    ) {
        return open(req).map(direct);
    }
    let mock = CaptureReq {
        device_id: Some(MOCK_DEVICE_ID.to_owned()),
        ..req.clone()
    };
    if may_prompt {
        return Ok(StartupCapture {
            opened: open_capture(mock)?,
            reopen: Some(req),
            surfaced: None,
        });
    }
    match open(req) {
        Ok(opened) => Ok(direct(opened)),
        Err(err) => Ok(StartupCapture {
            opened: open_capture(mock)?,
            reopen: None,
            surfaced: Some(err),
        }),
    }
}

/// UI thread → Output Thread control messages.
enum OutputThreadCmd {
    /// A frozen [`OutputCmd`] from the UI.
    Cmd(OutputCmd),
    /// Session drop: exit and join.
    Shutdown,
}

/// Output Thread → UI thread render-plane control (the engine is UI-thread
/// owned; applied at the next `tick_render` boundary).
enum OutputCtl {
    /// Attach the readback ring for this config (`OutputCmd::Start`).
    Attach(RingConfig),
    /// Detach the readback ring (`OutputCmd::Stop`) — Preview-only skip.
    Detach,
}

/// One decoded + registered overlay asset, cached OFF the hot path (spec §6.5).
struct CachedAsset {
    /// Generation-tagged texture identity (finding 20): device recovery bumps
    /// generations, and [`PipelineSession::resolve_overlay`] re-validates this
    /// handle before use — a stale generation never renders.
    handle: TextureHandle,
    /// Compositor overlay slot from [`RenderEngine::register_overlay_asset`].
    slot: u32,
    /// Clamped per-slice GIF delays (empty for still assets).
    delays_ms: Vec<u32>,
    /// `true` for multi-layer GIFs; drives [`select_gif_slice`] animation.
    animated: bool,
    /// Decoded texture width in pixels (metadata aspect ratio source).
    width: u32,
    /// Decoded texture height in pixels (metadata aspect ratio source).
    height: u32,
}

#[derive(Clone, Copy)]
struct ResolvedOverlay {
    slot: u32,
    array_slice: u32,
    width: u32,
    height: u32,
}

/// A requested-but-not-yet-registered asset, keyed by its texture slot index.
/// The SOURCE identity rides with the entry (finding 20): an in-flight decode
/// is tagged with the asset index / file path it was requested for, so an
/// older pending decode can never populate a newer selection.
#[derive(Clone)]
enum PendingKind {
    /// The manifest's bundled asset for this layer instance.
    Bundled {
        instance_id: u64,
        asset_index: usize,
    },
    /// A user-picked custom file for this layer instance.
    Custom { instance_id: u64, path: PathBuf },
}

/// Consumer-side AI telemetry + Model Manager state polled via `&self` in
/// [`PipelinePort::poll_ai_telemetry`] without locking the render loop.
struct AiUiState {
    telemetry_rx: greencam_core::TripleConsumer<greencam_ai::channel::AiTelemetrySnapshot>,
    stages: greencam_ai::channel::AiStageRings,
    preprocess_hist: StageHistogram,
    inference_hist: StageHistogram,
    postprocess_hist: StageHistogram,
    view: AiTelemetryView,
    manager: ModelManager,
    selected_model_id: String,
    selected_user_path: Option<PathBuf>,
    pending_activate: Option<String>,
    last_input_preset: greencam_core::ModelInputPreset,
}

impl AiUiState {
    fn resolve_user_path(
        &self,
        model_id: &str,
        raw: Option<PathBuf>,
        preset: greencam_core::ModelInputPreset,
    ) -> Option<PathBuf> {
        if model_id == greencam_ai::catalog::RVM_GUIDED_DESCRIPTOR.id {
            let preset_path = greencam_ai::manager::rvm_preset_model_path(
                self.manager.models_dir(),
                model_id,
                preset.side_px(),
            );
            if preset_path.is_file() {
                return Some(preset_path);
            }
            let legacy = self.manager.models_dir().join(format!("{model_id}.onnx"));
            if legacy.is_file() {
                return Some(legacy);
            }
        } else if model_id == "custom" {
            let converted = self.manager.models_dir().join(format!("{model_id}.onnx"));
            if converted.is_file() {
                return Some(converted);
            }
        }
        raw
    }

    fn refresh_installed(&mut self) {
        if let Ok(lock) = self.manager.lockfile() {
            let mut ids: Vec<String> = lock.models.iter().map(|m| m.id.clone()).collect();
            ids.sort();
            self.view.installed_models = ids;
        }
    }

    fn poll(&mut self, ai_engine: Option<&InferenceEngine>) -> AiTelemetryView {
        let mut latest_inference_ns = None;
        self.telemetry_rx.try_read_with(|snap| {
            self.view.active_ep = Some(snap.active_ep);
            self.view.gpu_provider_available = snap.gpu_provider_available;
            self.view.cpu_ep_clamped = snap.cpu_ep_clamped;
            self.view.active_capabilities = snap.active_capabilities;
            self.view.active_model_id = if snap.active_model_id.is_empty() {
                None
            } else {
                Some(snap.active_model_id.clone())
            };
            self.view.active_model_input_size = snap.active_model_input_size;
            self.view.model_loading = snap.model_loading;
            self.view.warmup_ms = snap.warmup_ms;
            self.view.mask_seq_lag = snap.mask_seq_lag;
            self.view.decoupled_30hz = snap.decoupled_30hz;
            self.view.last_error.clone_from(&snap.last_error);
            latest_inference_ns = Some(snap.last_inference_ns);
        });

        self.stages.preprocess.drain_into(&mut self.preprocess_hist);
        self.stages.inference.drain_into(&mut self.inference_hist);
        self.stages
            .postprocess
            .drain_into(&mut self.postprocess_hist);
        if let Some(s) = self.preprocess_hist.summary() {
            self.view.preprocess_ns = u64::from(s.median_ns);
        }
        let inf_summary = self.inference_hist.summary();
        if let Some(last_ns) = latest_inference_ns {
            if last_ns > u64::from(u32::MAX) {
                self.view.inference_ns = last_ns;
            } else if let Some(s) = inf_summary {
                self.view.inference_ns = if s.median_ns == u32::MAX {
                    last_ns
                } else {
                    u64::from(s.median_ns)
                };
            }
        } else if let Some(s) = inf_summary {
            if s.median_ns != u32::MAX {
                self.view.inference_ns = u64::from(s.median_ns);
            }
        }
        if let Some(s) = self.postprocess_hist.summary() {
            self.view.postprocess_ns = u64::from(s.median_ns);
        }

        let mut completed_any = false;
        for event in self.manager.drain_events() {
            match event {
                DownloadEvent::Progress {
                    id,
                    downloaded_bytes,
                    total_bytes,
                } => {
                    self.view.download_states.insert(
                        id,
                        ModelDownloadState::Downloading {
                            downloaded_bytes,
                            total_bytes,
                        },
                    );
                }
                DownloadEvent::Converting {
                    id,
                    fraction,
                    stage,
                } => {
                    let percent = (fraction.clamp(0.0, 1.0) * 100.0).round() as u8;
                    self.view
                        .download_states
                        .insert(id, ModelDownloadState::Converting { percent, stage });
                }
                DownloadEvent::Log { id, line } => {
                    let logs = self.view.download_logs.entry(id).or_default();
                    if logs.len() >= 400 {
                        logs.remove(0);
                    }
                    logs.push(line);
                }
                DownloadEvent::Completed {
                    id, path, sha256, ..
                } => {
                    self.view
                        .download_states
                        .insert(id.clone(), ModelDownloadState::Installed);
                    let is_local_import =
                        id == greencam_ai::catalog::RVM_GUIDED_DESCRIPTOR.id || id == "custom";
                    let should_activate = self.pending_activate.as_deref() == Some(id.as_str())
                        || (is_local_import && self.selected_model_id == id);
                    if self.pending_activate.as_deref() == Some(id.as_str()) {
                        self.pending_activate = None;
                    }
                    if should_activate {
                        let user_path = if is_local_import {
                            self.resolve_user_path(&id, Some(path.clone()), self.last_input_preset)
                        } else {
                            None
                        };
                        self.selected_model_id.clone_from(&id);
                        self.selected_user_path.clone_from(&user_path);
                        self.view.active_model_sha256_prefix =
                            Some(sha256.chars().take(12).collect());
                        if let Some(eng) = ai_engine {
                            eng.set_model(ModelReloadKey {
                                model_id: id,
                                user_path,
                                input_preset: self.last_input_preset,
                                cpu_only: self.view.cpu_ep_clamped,
                            });
                        }
                    } else if self.view.active_model_id.as_deref() == Some(id.as_str()) {
                        self.view.active_model_sha256_prefix =
                            Some(sha256.chars().take(12).collect());
                    }
                    completed_any = true;
                }
                DownloadEvent::Cancelled { id } => {
                    if self.pending_activate.as_deref() == Some(id.as_str()) {
                        self.pending_activate = None;
                    }
                    self.view
                        .download_states
                        .insert(id, ModelDownloadState::NotInstalled);
                }
                DownloadEvent::Failed { id, error } => {
                    if self.pending_activate.as_deref() == Some(id.as_str()) {
                        self.pending_activate = None;
                    }
                    self.view
                        .download_states
                        .insert(id, ModelDownloadState::Failed(error));
                }
            }
        }
        if completed_any {
            self.refresh_installed();
        }
        self.view.clone()
    }
}

/// A user-uninstalled plugin awaiting at least one render frame boundary
/// without config references before GPU/asset/registry teardown and disk removal.
struct PendingUninstall {
    plugin_id: String,
    drain_frames_remaining: u8,
}

/// The live [`PipelinePort`]: Capture Thread, Output Thread, AI Inference
/// Thread, UI-thread render ticks, the off-hot-path overlay/filter asset cache,
/// and the Preview-only readback skip (M5 spec §6.5, M6 spec §6.6).
pub struct PipelineSession {
    // --- UI-thread-owned render plane (single GPU submitter, AM-29) ---
    engine: RenderEngine,
    host: PluginHost,
    registry: PluginRegistry,
    plugin_manager: PluginManager,
    bundled_ids: BTreeSet<String>,
    plugin_view: PluginManagerView,
    pending_batch_installed: Vec<InstalledPluginSummaryView>,
    pending_uninstalls: Vec<PendingUninstall>,
    /// Last-seen `instance_id -> plugin_id` mapping so uninstall/upgrade can
    /// locate and evict cached texture handles even after `publish_config`
    /// removes the layer from `self.config.layers`.
    instance_plugin: BTreeMap<u64, String>,
    /// Registered `TextureHandle`s recorded per `plugin_id` for safe eviction
    /// on upgrade and post-drain hot-uninstall.
    plugin_asset_handles: BTreeMap<String, Vec<TextureHandle>>,
    /// Latest published config snapshot (AM-6). `tick_render` reads it by ref.
    config: Arc<PipelineConfig>,
    /// Dedicated background AI inference engine (`0.0 ms` when idle).
    ai_engine: Option<Arc<InferenceEngine>>,
    /// AI telemetry consumer + Model Manager state.
    ai_ui: std::sync::Mutex<AiUiState>,
    /// Retained M7+ structured channel consumers (`hands`/`face`/`pose`).
    _ai_extra_channels: (
        greencam_core::TripleConsumer<greencam_core::TrackingFrame>,
        greencam_core::TripleConsumer<greencam_core::FaceChannelFrame>,
        greencam_core::TripleConsumer<greencam_core::PoseChannelFrame>,
    ),
    /// Lock-free silhouette field consumer from M6 matting output (M7 spec §6.6).
    ai_silhouette_rx: greencam_core::TripleConsumer<SilhouetteFrame>,
    /// Cached latest silhouette updated lock-free at `tick_render` start (0 alloc).
    latest_silhouette: SilhouetteFrame,
    /// Most recent frame's Tier-2 control-plane duration in nanoseconds (`0` when idle).
    last_control_ns: u32,
    /// Negotiated capture dimensions — `CompositorFrame` carries no size, so the
    /// outcome's `width`/`height` come from here (TDR rebuild preserves them).
    capture_dims: (u32, u32),
    /// The layout the capture device ACTUALLY negotiated at open time
    /// (finding 17): the data source for the negotiated-mode display. Tracked
    /// so the UI can show what the device negotiated rather than what was
    /// requested; refreshed from the reopened capture's negotiation on reopen.
    negotiated_layout: FrameLayout,
    /// Finding 17: the wire codec the device actually negotiated (`Mjpg` vs
    /// raw) — the negotiated-mode display source. `None` when the backend or
    /// mock does not report one; the display must never invent a codec.
    negotiated_wire_format: Option<RawCaptureFormat>,

    // --- Capture Thread ---
    capture_cmd_tx: Sender<CaptureThreadCmd>,
    capture_thread: Option<JoinHandle<()>>,
    /// Set `false` when the Capture Thread exits (test observability).
    capture_alive: Arc<AtomicBool>,
    /// Finding 9: Capture Thread → UI reopen reports (negotiated layout /
    /// open failure), drained at the `tick_render` boundary.
    capture_status_rx: Receiver<CaptureStatus>,
    /// Finding 9: latest requested reopen epoch. A report whose `epoch` is
    /// older was superseded by a newer reopen and is discarded.
    reopen_epoch: u64,
    /// `true` while capture was intentionally disconnected (power save):
    /// `tick_render` skips AI, plugin evaluation, and GPU submission.
    capture_paused: bool,
    /// Latest reopen outcome for the windowed shell (tray Turn-on feedback).
    last_capture_open_event: Option<Result<(), HostError>>,
    /// Active Wi-Fi phone camera companion handle (`None` for non-Wi-Fi devices).
    companion_handle: Option<Arc<CompanionSessionHandle>>,

    // --- Output Thread ---
    output_cmd_tx: Sender<OutputThreadCmd>,
    output_thread: Option<JoinHandle<()>>,
    /// Set `false` when the Output Thread exits (test observability).
    output_alive: Arc<AtomicBool>,
    /// `true` between a successful `OutputCmd::Start` and `Stop` (test
    /// observability for the attach/detach transition).
    output_active: Arc<AtomicBool>,
    /// Finding 12: the sink identity actually live right now, maintained by
    /// the Output Thread (id + kind + generation). Published through
    /// [`PipelinePort::active_sink`] — liveness is never inferred from a
    /// preference plus a `Ready` state.
    output_sink: Arc<std::sync::Mutex<Option<ActiveSink>>>,

    // --- Render <-> Output Thread channels (no mutex, spec §6.5) ---
    /// Output Thread → UI thread: ring attach/detach requests at the
    /// `OutputCmd::{Start,Stop}` transitions.
    output_ctl_rx: Receiver<OutputCtl>,
    /// UI thread → Output Thread: the fresh reader after each attach.
    reader_tx: Sender<OutputReadbackReader>,

    // --- Status mailbox (no mutex) ---
    status_rx: Receiver<StatusSnapshot>,
    /// Latest sink state reported by the Output Thread.
    sink_state: SinkState,
    /// Inline asset warnings, RETAINED until projected (finding 19): every
    /// `poll_status` returns the full set — a destructive drain could lose
    /// warnings before any component displays them. Invalidated on
    /// `publish_config` (stale selections no longer apply).
    pending_warnings: Vec<LayerAssetWarning>,
    /// Warning dedup keys: `(instance_id, path)` — one warning per file.
    /// Cleared with `pending_warnings` on publish so a re-published invalid
    /// file re-warns.
    warned: BTreeSet<(u64, String)>,
    /// Finding 19: monotonic counter of warning-set changes (new warning
    /// pushed, or stale set invalidated) — consumers force a VM rebuild when
    /// it changes, so a late-arriving warning is never masked by a cached VM.
    warnings_revision: u64,

    // --- Off-hot-path overlay asset cache (spec §6.5) ---
    /// `(instance_id, asset_index)` → registered BUNDLED asset slot (finding
    /// 20: keyed by source identity — switching the bundled asset never
    /// resolves through the old selection's entry, and stale entries are
    /// invalidated on publish).
    bundled_slot: BTreeMap<(u64, usize), CachedAsset>,
    /// `instance_id` → (custom file path → registered asset slot) (finding 20:
    /// keyed by the SELECTED source path — an A→B custom change never resolves
    /// through the old file).
    custom_slot: BTreeMap<u64, BTreeMap<PathBuf, CachedAsset>>,
    /// Finding 20: the custom file currently selected per instance. Rebuilt on
    /// every publish; `resolve_overlay` validates the cache against it.
    custom_selection: BTreeMap<u64, PathBuf>,
    /// Requested assets awaiting async decode (texture slot index + kind).
    pending_assets: Vec<(TextureHandle, PendingKind)>,
    /// Finding F14: latched once an asset decode exceeds a VRAM budget
    /// (`PipelineError::AssetBudgetExceeded`) — the diagnostics strip's
    /// budget-exceeded cell. Latched per session (a budget overrun is a
    /// warning the user should see, never silently retried away).
    asset_budget_exceeded: bool,

    // --- Frame timing (non-allocating `FrameContext` source) ---
    session_start: Instant,
    last_tick: Instant,
}

impl PipelineSession {
    /// Headless E2E constructor (plan Task 7): mock capture via
    /// [`greencam_io::open_capture`] with [`greencam_io::MOCK_DEVICE_ID`], a
    /// headless wgpu context, and a no-op wake closure. Plugin discovery runs
    /// over `plugin_dirs` (pass the repo `plugins/` dir in tests).
    pub fn new_headless_mock(plugin_dirs: &[&Path], req: CaptureReq) -> Result<Self, SessionError> {
        Self::new(plugin_dirs, req, None)
    }

    /// Headless mock constructor accepting an explicit `user_plugins_dir` and
    /// optional loopback `base_url_override` so offline tests never touch the
    /// OS user data directory (`spec.md` §6.5).
    pub fn new_headless_mock_with_user_plugins(
        plugin_dirs: &[&Path],
        req: CaptureReq,
        user_plugins_dir: PathBuf,
        base_url_override: Option<String>,
    ) -> Result<Self, SessionError> {
        let ctx = GpuContext::new_headless().map_err(SessionError::Gpu)?;
        Self::with_context_and_user_plugins(
            plugin_dirs,
            req,
            None,
            ctx,
            user_plugins_dir,
            base_url_override,
        )
    }

    /// Full constructor (spec §6.6): opens the capture, builds the headless GPU
    /// plane, discovers plugins, and spawns both worker threads. `wake` is the
    /// injected frame-arrival closure — `EventLoopProxy::send_event` in windowed
    /// mode, `None` headless.
    pub fn new(
        plugin_dirs: &[&Path],
        req: CaptureReq,
        wake: Option<Box<dyn Fn() + Send + Sync>>,
    ) -> Result<Self, SessionError> {
        let ctx = GpuContext::new_headless().map_err(SessionError::Gpu)?;
        Self::with_context(plugin_dirs, req, wake, ctx)
    }

    /// Constructor with an injected [`GpuContext`] (finding 6): the windowed
    /// path builds the context from its own instance + surface via
    /// [`GpuContext::new_with_instance_and_surface`], so the adapter is
    /// surface-compatible and ONE adapter serves capture-plane, compositor,
    /// and presentation (no second, disagreeing adapter request).
    pub fn with_context(
        plugin_dirs: &[&Path],
        req: CaptureReq,
        wake: Option<Box<dyn Fn() + Send + Sync>>,
        ctx: GpuContext,
    ) -> Result<Self, SessionError> {
        let user_plugins_dir = PluginManager::default_plugins_dir()
            .unwrap_or_else(|_| std::env::temp_dir().join("greencam-plugins"));
        Self::with_context_and_user_plugins(plugin_dirs, req, wake, ctx, user_plugins_dir, None)
    }

    /// Full constructor with an explicit `user_plugins_dir` and optional
    /// loopback HTTP `base_url_override` for offline installer tests.
    pub fn with_context_and_user_plugins(
        plugin_dirs: &[&Path],
        req: CaptureReq,
        wake: Option<Box<dyn Fn() + Send + Sync>>,
        ctx: GpuContext,
        user_plugins_dir: PathBuf,
        base_url_override: Option<String>,
    ) -> Result<Self, SessionError> {
        // Finding 18: probe permission BEFORE opening (06 §6 / §9.1) — a
        // denial surfaces the named PermissionDenied state instead of an open
        // attempt that aborts startup.
        let companion_dir_override = base_url_override
            .is_some()
            .then(|| user_plugins_dir.join(".companion"));
        let (opened, companion_handle) =
            open_checked_with_companion(req, companion_dir_override.as_deref())
                .map_err(SessionError::Capture)?;
        Self::from_opened(
            plugin_dirs,
            opened,
            companion_handle,
            wake,
            ctx,
            user_plugins_dir,
            base_url_override,
        )
    }

    /// Windowed startup constructor (Task 16b): like [`Self::with_context`],
    /// but a camera that may show a permission prompt is opened on the
    /// Capture Thread (finding-9 reopen) and a camera that fails to open
    /// falls back to the mock with the error surfaced as a named state. Only
    /// non-capture failures (GPU, ingest, compositor, spawn) return `Err`.
    pub fn with_context_for_startup(
        plugin_dirs: &[&Path],
        req: CaptureReq,
        wake: Option<Box<dyn Fn() + Send + Sync>>,
        ctx: GpuContext,
    ) -> Result<Self, SessionError> {
        let user_plugins_dir = PluginManager::default_plugins_dir()
            .unwrap_or_else(|_| std::env::temp_dir().join("greencam-plugins"));
        if is_wifi_camera_id(req.device_id.as_deref()) {
            match open_checked_with_companion(req.clone(), None) {
                Ok((opened, companion_handle)) => {
                    return Self::from_opened(
                        plugin_dirs,
                        opened,
                        companion_handle,
                        wake,
                        ctx,
                        user_plugins_dir,
                        None,
                    );
                }
                Err(err) => {
                    let mock = CaptureReq {
                        device_id: Some(MOCK_DEVICE_ID.to_owned()),
                        ..req
                    };
                    let opened = open_capture(mock).map_err(SessionError::Capture)?;
                    return Self::from_startup(
                        plugin_dirs,
                        StartupCapture {
                            opened,
                            reopen: None,
                            surfaced: Some(err),
                        },
                        wake,
                        ctx,
                        user_plugins_dir,
                    );
                }
            }
        }
        let startup = plan_startup_capture(req, capture_open_may_prompt(), open_checked)
            .map_err(SessionError::Capture)?;
        Self::from_startup(plugin_dirs, startup, wake, ctx, user_plugins_dir)
    }

    /// Builds on a planned startup capture, then queues its reopen or
    /// surfaces its error through the reopen-failure path (`sink_state`).
    fn from_startup(
        plugin_dirs: &[&Path],
        startup: StartupCapture,
        wake: Option<Box<dyn Fn() + Send + Sync>>,
        ctx: GpuContext,
        user_plugins_dir: PathBuf,
    ) -> Result<Self, SessionError> {
        let mut session = Self::from_opened(
            plugin_dirs,
            startup.opened,
            None,
            wake,
            ctx,
            user_plugins_dir,
            None,
        )?;
        if let Some(err) = startup.surfaced {
            greencam_core::gc_error!(
                greencam_core::LogChannel::Io,
                "capture open failed at startup ({err}); running on the mock device"
            );
            session.sink_state = SinkState::from(err);
        }
        if let Some(req) = startup.reopen {
            session.reconfigure_capture(req);
        }
        Ok(session)
    }

    /// Builds the session around an already-open capture.
    fn from_opened(
        plugin_dirs: &[&Path],
        opened: OpenedCapture,
        companion_handle: Option<Arc<CompanionSessionHandle>>,
        wake: Option<Box<dyn Fn() + Send + Sync>>,
        ctx: GpuContext,
        user_plugins_dir: PathBuf,
        base_url_override: Option<String>,
    ) -> Result<Self, SessionError> {
        let layout = opened.layout;
        let max_frame_bytes = if is_wifi_camera_id(opened.device_id.as_deref()) {
            layout.byte_len().max(WIFI_CAMERA_MAX_FRAME_BYTES)
        } else {
            layout.byte_len()
        };
        let ingest = IngestPipeline::new(&ctx, layout.width, layout.height, max_frame_bytes)
            .map_err(SessionError::Ingest)?;
        let limits = GpuLimits::default();
        let textures = TextureManager::new(ctx.device(), ctx.queue(), limits);
        let mut engine =
            RenderEngine::new(ctx, ingest, textures).map_err(SessionError::Compositor)?;
        let registry = PluginRegistry::discover_from_dirs(plugin_dirs);
        // Any loaded plugin outside `user_plugins_dir` is treated as read-only
        // bundled so community installs cannot shadow it and previously
        // user-installed plugins loaded on startup remain updatable/removable.
        let canonical_user_dir =
            std::fs::canonicalize(&user_plugins_dir).unwrap_or_else(|_| user_plugins_dir.clone());
        let bundled_ids: BTreeSet<String> = registry
            .plugins()
            .iter()
            .filter_map(|diag| {
                let pkg_dir = registry.package_dir(&diag.plugin_id)?;
                (!pkg_dir.starts_with(&canonical_user_dir)).then(|| diag.plugin_id.clone())
            })
            .collect();
        let offline_test = base_url_override.is_some();
        let plugin_manager = match base_url_override {
            Some(base_url) => PluginManager::new_for_test(
                user_plugins_dir.clone(),
                bundled_ids.iter().cloned(),
                base_url,
            ),
            None => PluginManager::new(user_plugins_dir.clone(), bundled_ids.iter().cloned()),
        };
        let initial_listings = build_installed_listings(&registry, &plugin_manager, &bundled_ids);
        let plugin_view = PluginManagerView {
            revision: 0,
            install_phase: PluginInstallPhase::Idle,
            logs: Vec::new(),
            installed_listings: initial_listings,
            update_states: BTreeMap::new(),
            update_check_in_flight: None,
            update_rate_limited: false,
            user_plugins_dir,
            marketplace_enabled: false,
            bundled_ids: bundled_ids.iter().cloned().collect(),
        };
        // Finding 2: register every discovered plugin's lint-passed filter
        // shader BEFORE any config publishes — the compositor skips filters
        // with no registered shader, so production wiring must not depend on
        // an explicit per-plugin call. Failures propagate (construction-time,
        // never the hot path).
        for diag in registry.plugins() {
            let Some(plugin) = registry.get(&diag.plugin_id) else {
                continue;
            };
            if plugin.manifest.shaders.is_empty() {
                // Overlay-only plugin (assets, no filter shader): nothing to
                // register — not an error (finding 2 covers filter shaders).
                continue;
            }
            register_plugin_shader(&mut engine, &registry, &diag.plugin_id)?;
        }
        let host = PluginHost::new(limits.max_layers);
        let capture_dims = (layout.width, layout.height);

        // M6: spawn dedicated background AI InferenceEngine (0 ms when idle)
        // and attach its mailbox channels to the single-submitter RenderEngine.
        // Offline test sessions (`base_url_override.is_some()`) isolate `models_dir`
        // under their temp `user_plugins_dir` so they never load real host models
        // from the OS user data directory during parallel test runs.
        let models_dir = if offline_test {
            plugin_view.user_plugins_dir.join(".models")
        } else {
            ModelManager::default_models_dir()
                .unwrap_or_else(|_| std::env::temp_dir().join("greencam-models"))
        };
        let (input_tx, input_rx) = triple_mailbox_with(|_| ModelInputFrame {
            rgb8: Vec::with_capacity(ModelInputPreset::M512.rgb8_byte_len()),
            ..ModelInputFrame::default()
        });
        let (ai_producers, ai_bus): (_, AiChannelBus) =
            ai_channel_bus(ModelInputPreset::M512.rgb8_byte_len() * 4);
        let ai_engine = Arc::new(InferenceEngine::spawn(
            input_rx,
            ai_producers,
            models_dir.clone(),
        ));
        let wake_ai = Arc::downgrade(&ai_engine);
        let reset_ai = Arc::downgrade(&ai_engine);
        engine.attach_ai_channels(
            input_tx,
            ai_bus.matting,
            ModelInputPreset::M256,
            Box::new(move || {
                if let Some(eng) = wake_ai.upgrade() {
                    eng.notify_input_ready();
                }
            }),
            Box::new(move || {
                if let Some(eng) = reset_ai.upgrade() {
                    eng.reset_state();
                }
            }),
        );
        let mut ai_ui = AiUiState {
            telemetry_rx: ai_bus.telemetry,
            stages: ai_bus.stages,
            preprocess_hist: StageHistogram::new(),
            inference_hist: StageHistogram::new(),
            postprocess_hist: StageHistogram::new(),
            view: AiTelemetryView::default(),
            // Python is resolved per job on the worker thread (spec §7.4).
            manager: ModelManager::new(models_dir)
                .with_python_resolver(Arc::new(greencam_io::python3_path))
                .with_command_configurator(Arc::new(
                    greencam_io::host::configure_background_command,
                )),
            selected_model_id: String::new(),
            selected_user_path: None,
            pending_activate: None,
            last_input_preset: greencam_core::ModelInputPreset::M256,
        };
        ai_ui.refresh_installed();

        let (capture_cmd_tx, capture_cmd_rx) = mpsc::channel();
        let (capture_status_tx, capture_status_rx) = mpsc::channel();
        let (output_cmd_tx, output_cmd_rx) = mpsc::channel();
        let (output_ctl_tx, output_ctl_rx) = mpsc::channel();
        let (reader_tx, reader_rx) = mpsc::channel();
        let (status_tx, status_rx) = mpsc::channel();

        let writer = engine.ingest_mut().writer();
        let capture_alive = Arc::new(AtomicBool::new(true));
        let capture_thread = spawn_capture(SpawnCaptureArgs {
            cmd_rx: capture_cmd_rx,
            status_tx: capture_status_tx,
            writer,
            writer_dims: (layout.width, layout.height),
            capture: opened.capture,
            initial_device_id: opened.device_id,
            wake,
            alive: Arc::clone(&capture_alive),
        })?;
        let output_alive = Arc::new(AtomicBool::new(true));
        let output_active = Arc::new(AtomicBool::new(false));
        let output_sink = Arc::new(std::sync::Mutex::new(None));
        let output_thread = match spawn_output(
            output_cmd_rx,
            output_ctl_tx,
            reader_rx,
            status_tx.clone(),
            Arc::clone(&output_alive),
            Arc::clone(&output_active),
            Arc::clone(&output_sink),
        ) {
            Ok(handle) => handle,
            Err(err) => {
                // Finding 18: guard partial construction — the Capture Thread
                // is already spawned; shut it down and join before failing so
                // no detached worker outlives the failed session.
                let _ = capture_cmd_tx.send(CaptureThreadCmd::Shutdown);
                let _ = capture_thread.join();
                return Err(err);
            }
        };

        Ok(Self {
            engine,
            host,
            registry,
            plugin_manager,
            bundled_ids,
            plugin_view,
            pending_batch_installed: Vec::new(),
            pending_uninstalls: Vec::new(),
            instance_plugin: BTreeMap::new(),
            plugin_asset_handles: BTreeMap::new(),
            config: Arc::new(PipelineConfig::default()),
            ai_engine: Some(ai_engine),
            ai_ui: std::sync::Mutex::new(ai_ui),
            _ai_extra_channels: (ai_bus.hands, ai_bus.face, ai_bus.pose),
            ai_silhouette_rx: ai_bus.silhouette,
            latest_silhouette: SilhouetteFrame::default(),
            last_control_ns: 0,
            capture_dims,
            negotiated_layout: layout,
            negotiated_wire_format: opened.wire_format,
            capture_cmd_tx,
            capture_thread: Some(capture_thread),
            capture_alive,
            capture_status_rx,
            reopen_epoch: 0,
            capture_paused: false,
            last_capture_open_event: None,
            companion_handle,
            output_cmd_tx,
            output_thread: Some(output_thread),
            output_alive,
            output_active,
            output_sink,
            output_ctl_rx,
            reader_tx,
            status_rx,
            sink_state: SinkState::Ready,
            pending_warnings: Vec::new(),
            warned: BTreeSet::new(),
            warnings_revision: 0,
            bundled_slot: BTreeMap::new(),
            custom_slot: BTreeMap::new(),
            custom_selection: BTreeMap::new(),
            pending_assets: Vec::new(),
            asset_budget_exceeded: false,
            session_start: Instant::now(),
            last_tick: Instant::now(),
        })
    }
}

/// Reopens capture for `req`, releasing the active device first only when
/// `req` targets that same resolved device (so exclusive backends like V4L2,
/// AVFoundation, and Media Foundation do not fail with `DeviceBusy`).
fn reopen_capture_device(
    capture: &mut Option<Box<dyn Capture>>,
    active_device_id: &mut Option<String>,
    req: CaptureReq,
    open: impl FnOnce(CaptureReq) -> Result<OpenedCapture, HostError>,
) -> Result<(FrameLayout, Option<RawCaptureFormat>), HostError> {
    let same_device = matches!(
        (active_device_id.as_deref(), req.device_id.as_deref()),
        (Some(active), Some(requested)) if active == requested
    );
    if same_device {
        *capture = None;
        *active_device_id = None;
    }
    match open(req) {
        Ok(fresh) => {
            *capture = Some(fresh.capture);
            *active_device_id = fresh.device_id;
            Ok((fresh.layout, fresh.wire_format))
        }
        Err(err) => Err(err),
    }
}

struct SpawnCaptureArgs {
    cmd_rx: Receiver<CaptureThreadCmd>,
    status_tx: Sender<CaptureStatus>,
    writer: CaptureIngestWriter,
    writer_dims: (u32, u32),
    capture: Box<dyn Capture>,
    initial_device_id: Option<String>,
    wake: Option<Box<dyn Fn() + Send + Sync>>,
    alive: Arc<AtomicBool>,
}

/// Spawns the Capture Thread: polls `capture` into the writer's cached-RAM
/// scratch, fires `wake` on every arriving frame, and swaps in fresh writers on
/// `reconfigure_capture`.
fn spawn_capture(args: SpawnCaptureArgs) -> Result<JoinHandle<()>, SessionError> {
    let SpawnCaptureArgs {
        cmd_rx,
        status_tx,
        mut writer,
        mut writer_dims,
        capture,
        initial_device_id,
        wake,
        alive,
    } = args;
    thread::Builder::new()
        .name("greencam-capture".to_owned())
        .spawn(move || {
            let mut capture = Some(capture);
            let mut active_device_id = initial_device_id;
            // Finding 9: between a successful device reopen (or dynamic
            // geometry change) and the UI handing back a writer sized for the
            // new layout, writing is paused (the old writer's geometry no
            // longer matches the device).
            let mut reopen_pending = false;
            // Finding 18: a disconnected/gone device errors on every poll —
            // stop polling it (it would run forever) and stay alive for Reopen.
            let mut polling = true;
            loop {
                if polling && !reopen_pending {
                    if let Some(active) = capture.as_deref_mut() {
                        let mut geometry_changed: Option<FrameLayout> = None;
                        let poll_res = writer.try_fill_writable(|scratch| {
                            let Some(meta) = active.poll(scratch)? else {
                                return Ok(None);
                            };
                            if (meta.layout.width, meta.layout.height) != writer_dims {
                                geometry_changed = Some(meta.layout);
                                return Ok(None);
                            }
                            let copy_bytes = meta.layout.byte_len();
                            let input_format = UnpackInputFormat::from(meta.layout.format);
                            Ok(Some((meta, input_format, copy_bytes)))
                        });
                        if let Some(layout) = geometry_changed {
                            reopen_pending = true;
                            let _ = status_tx.send(CaptureStatus::GeometryChanged { layout });
                            if let Some(wake) = &wake {
                                wake();
                            }
                        } else {
                            match poll_res {
                                Ok(Some(_)) => {
                                    if let Some(wake) = &wake {
                                        wake();
                                    }
                                }
                                // `Ok(None)`: no writable slot or no frame ready —
                                // latest-frame-wins.
                                Ok(None) => {}
                                // Finding 18: the device is gone (disconnected). Report
                                // the named error once, stop polling, and stay alive —
                                // a later Reopen swaps in a fresh device.
                                Err(err)
                                    if matches!(
                                        err,
                                        HostError::DeviceLost | HostError::ProducerNotConnected
                                    ) =>
                                {
                                    polling = false;
                                    let _ =
                                        status_tx.send(CaptureStatus::DeviceDisconnected { err });
                                    if let Some(wake) = &wake {
                                        wake();
                                    }
                                }
                                // Any other error (stale writer mid-rebuild, transient
                                // capture error): keep polling — shutdown is still
                                // observed within one interval.
                                Err(_) => {}
                            }
                        }
                    }
                }
                match cmd_rx.recv_timeout(THREAD_POLL_INTERVAL) {
                    Ok(CaptureThreadCmd::NewWriter { writer: next, dims }) => {
                        writer = next;
                        writer_dims = dims;
                        reopen_pending = false;
                    }
                    Ok(CaptureThreadCmd::Reopen { epoch, req }) => {
                        // Worker-owned open: blocking device I/O stays off the
                        // UI thread. Reopening the same device drops the active
                        // handle first to avoid DeviceBusy; switching to a
                        // different device keeps the old one alive on failure.
                        reopen_pending = true;
                        let mut opened_companion: Option<Arc<CompanionSessionHandle>> = None;
                        let open_res =
                            reopen_capture_device(&mut capture, &mut active_device_id, req, |r| {
                                let (opened, handle) = open_capture_or_companion(r, None)?;
                                opened_companion = handle;
                                Ok(opened)
                            });
                        match open_res {
                            Ok((layout, wire_format)) => {
                                // A fresh device resumes polling (finding 18).
                                polling = true;
                                let _ = status_tx.send(CaptureStatus::Reopened {
                                    layout,
                                    wire_format,
                                    companion_handle: opened_companion,
                                });
                            }
                            Err(err) => {
                                polling = capture.is_some();
                                let _ = status_tx.send(CaptureStatus::OpenFailed { epoch, err });
                                reopen_pending = false;
                            }
                        }
                        // Wake the UI thread so `tick_render` drains the report
                        // and hands back `NewWriter` even while frame polling is paused.
                        if let Some(wake) = &wake {
                            wake();
                        }
                    }
                    Ok(CaptureThreadCmd::Disconnect) => {
                        capture = None;
                        active_device_id = None;
                        polling = false;
                        reopen_pending = false;
                        let _ = status_tx.send(CaptureStatus::Disconnected);
                        if let Some(wake) = &wake {
                            wake();
                        }
                    }
                    Ok(CaptureThreadCmd::Shutdown) => break,
                    // Timeout (or sender gone — Shutdown always precedes any
                    // sender drop, so breaking here is unreachable in practice).
                    Err(_) => {}
                }
            }
            alive.store(false, Ordering::Relaxed);
        })
        .map_err(SessionError::Spawn)
}

/// Spawns the Output Thread: builds `create_output_sink` + `OutputRouter` on
/// Start/Retry, requests the readback ring attach from the UI thread, drains the
/// reader into the router, and publishes sink-state changes.
fn spawn_output(
    cmd_rx: Receiver<OutputThreadCmd>,
    ctl_tx: Sender<OutputCtl>,
    reader_rx: Receiver<OutputReadbackReader>,
    status_tx: Sender<StatusSnapshot>,
    alive: Arc<AtomicBool>,
    active: Arc<AtomicBool>,
    output_sink: Arc<std::sync::Mutex<Option<ActiveSink>>>,
) -> Result<JoinHandle<()>, SessionError> {
    thread::Builder::new()
        .name("greencam-output".to_owned())
        .spawn(move || {
            let mut router: Option<OutputRouter> = None;
            let mut reader: Option<OutputReadbackReader> = None;
            let mut last_start: Option<(String, FrameLayout)> = None;
            let mut last_published: Option<SinkState> = None;
            // Finding 12: bumps on every (re)start so a stale liveness can
            // never masquerade as the current sink instance.
            let mut generation = 0u64;

            loop {
                // Pick up fresh readers produced by UI-thread attaches.
                while let Ok(next) = reader_rx.try_recv() {
                    reader = Some(next);
                }

                match cmd_rx.recv_timeout(THREAD_POLL_INTERVAL) {
                    Ok(OutputThreadCmd::Cmd(OutputCmd::Start { sink_id, layout })) => {
                        match create_output_sink(&sink_id) {
                            Ok(sink) => {
                                let mut fresh = OutputRouter::with_primary(sink, sink_id.clone());
                                // AM-33: the sink starts first; the ring is sized
                                // from the negotiated layout it echoes back.
                                fresh.start(layout);
                                // Finding 3: Preview selection stays DETACHED —
                                // zero readback, zero pack passes. Only a
                                // virtual-camera primary that actually reached
                                // `Ready` may request the readback-ring attach;
                                // a degraded/not-connected primary publishes its
                                // named state through the router drain below
                                // instead of attaching a ring nothing consumes.
                                let primary_ready = sink_id != PREVIEW_SINK_ID
                                    && fresh.primary_state() == Some(SinkState::Ready);
                                router = Some(fresh);
                                // Finding 12: record the live sink identity on
                                // every successful start (the published liveness
                                // is still gated on `active`, i.e. a Ready
                                // virtual-camera primary).
                                generation += 1;
                                if let Ok(mut slot) = output_sink.lock() {
                                    *slot = Some(ActiveSink {
                                        id: sink_id.clone(),
                                        kind: sink_kind_of(&sink_id),
                                        generation,
                                    });
                                }
                                last_start = Some((sink_id.clone(), layout));
                                reader = None;
                                if primary_ready {
                                    greencam_core::gc_info!(
                                        greencam_core::LogChannel::Io,
                                        "output started on '{sink_id}' ({}x{} {:?})",
                                        layout.width,
                                        layout.height,
                                        layout.format
                                    );
                                    let _ = ctl_tx.send(OutputCtl::Attach(RingConfig::new(
                                        layout,
                                        YuvColorSpace::for_raw_yuv(layout.height),
                                    )));
                                    active.store(true, Ordering::Relaxed);
                                }
                            }
                            Err(err) => {
                                greencam_core::gc_error!(
                                    greencam_core::LogChannel::Io,
                                    "output start failed on '{sink_id}': {err}"
                                );
                                let state = SinkState::from(err);
                                publish_status(&status_tx, state.clone());
                                last_published = Some(state);
                            }
                        }
                    }
                    Ok(OutputThreadCmd::Cmd(OutputCmd::Stop)) => {
                        greencam_core::gc_info!(greencam_core::LogChannel::Io, "output stopped");
                        // Preview-only teardown: drop the sink/router and
                        // request the engine detach at the next tick boundary
                        // (spec §6.5 literal readback skip).
                        router = None;
                        reader = None;
                        last_start = None;
                        let _ = ctl_tx.send(OutputCtl::Detach);
                        active.store(false, Ordering::Relaxed);
                        // Finding 12: the sink is no longer live.
                        if let Ok(mut slot) = output_sink.lock() {
                            *slot = None;
                        }
                        publish_status(&status_tx, SinkState::Ready);
                        last_published = Some(SinkState::Ready);
                    }
                    Ok(OutputThreadCmd::Cmd(OutputCmd::Retry)) => {
                        // Rebuild a degraded sink after a backoff step (05 §5);
                        // the attached ring and its reader are unchanged.
                        if let Some((sink_id, layout)) = last_start.clone() {
                            match create_output_sink(&sink_id) {
                                Ok(sink) => {
                                    let mut fresh =
                                        OutputRouter::with_primary(sink, sink_id.clone());
                                    fresh.start(layout);
                                    // Finding 3: a rebuilt virtual-camera primary
                                    // that reached Ready re-requests the attach
                                    // (the ring was detached while degraded);
                                    // Preview stays detached.
                                    let primary_ready = sink_id != PREVIEW_SINK_ID
                                        && fresh.primary_state() == Some(SinkState::Ready);
                                    router = Some(fresh);
                                    // Finding 12: a rebuilt sink is a NEW
                                    // generation of the same identity.
                                    generation += 1;
                                    if let Ok(mut slot) = output_sink.lock() {
                                        *slot = Some(ActiveSink {
                                            id: sink_id.clone(),
                                            kind: sink_kind_of(&sink_id),
                                            generation,
                                        });
                                    }
                                    if primary_ready {
                                        let _ = ctl_tx.send(OutputCtl::Attach(RingConfig::new(
                                            layout,
                                            YuvColorSpace::for_raw_yuv(layout.height),
                                        )));
                                        active.store(true, Ordering::Relaxed);
                                    }
                                }
                                Err(err) => publish_status(&status_tx, SinkState::from(err)),
                            }
                        }
                    }
                    Ok(OutputThreadCmd::Shutdown) => break,
                    Err(_) => {}
                }

                // Drain the readback ring into the router (Output Thread only).
                if let Some(reader_ref) = reader.as_mut() {
                    reader_ref.try_consume(|frame| {
                        if let Some(rt) = router.as_mut() {
                            let _ = rt.submit(*frame);
                        }
                    });
                }
                if let Some(rt) = router.as_ref() {
                    let current = router_state(rt);
                    if Some(current.clone()) != last_published {
                        last_published = Some(current.clone());
                        publish_status(&status_tx, current);
                    }
                }
            }
            active.store(false, Ordering::Relaxed);
            // Finding 12: thread teardown clears the live identity.
            if let Ok(mut slot) = output_sink.lock() {
                *slot = None;
            }
            alive.store(false, Ordering::Relaxed);
        })
        .map_err(SessionError::Spawn)
}

/// Finding 12: classify a started sink id into its [`SinkKind`]. The preview
/// sink id is the only non-virtual-camera identity the output thread starts.
fn sink_kind_of(sink_id: &str) -> SinkKind {
    if sink_id == PREVIEW_SINK_ID {
        SinkKind::Preview
    } else {
        SinkKind::VirtualCamera
    }
}

impl PipelinePort for PipelineSession {
    fn publish_config(&mut self, cfg: Arc<PipelineConfig>) {
        self.config = Arc::clone(&cfg);
        self.host.sync_tier2_instances(&mut self.registry, &cfg);
        // M6: push demand-driven capability mask & input preset to AI plane.
        // 0 enabled AI subscribers parks the Inference Thread at 0.0 ms.
        let mut active_mask = 0u32;
        for cap in [
            CapabilityId::Matting,
            CapabilityId::Hands,
            CapabilityId::Face,
            CapabilityId::Pose,
        ] {
            if cfg.effective_requires_capability(cap) {
                active_mask |= capability_bit(cap);
            }
        }
        self.engine.set_ai_input_preset(cfg.model_input);
        if let Some(ai_engine) = self.ai_engine.as_ref() {
            ai_engine.update_active_capabilities(active_mask);
            if !cfg.model_id.is_empty() {
                let (user_path, cpu_only, is_converting) = self
                    .ai_ui
                    .lock()
                    .map(|mut state| {
                        state.last_input_preset = cfg.model_input;
                        let converting = matches!(
                            state.view.download_states.get(&cfg.model_id),
                            Some(ModelDownloadState::Converting { .. })
                        );
                        let resolved = state.resolve_user_path(
                            &cfg.model_id,
                            state.selected_user_path.clone(),
                            cfg.model_input,
                        );
                        (resolved, state.view.cpu_ep_clamped, converting)
                    })
                    .unwrap_or((None, false, false));
                if !is_converting {
                    ai_engine.set_model(ModelReloadKey {
                        model_id: cfg.model_id.clone(),
                        user_path,
                        input_preset: cfg.model_input,
                        cpu_only,
                    });
                }
            }
        }
        // Finding 19: invalidate stale warnings — the new config re-evaluates
        // every asset request below, so a warning about the previous selection
        // (removed layer, changed file) no longer applies. Clearing `warned`
        // too lets a re-published invalid file warn again (the dedup set would
        // otherwise suppress it forever). Bump the revision so consumers drop
        // a stale projection.
        if !self.pending_warnings.is_empty() {
            self.pending_warnings.clear();
            self.warned.clear();
            self.warnings_revision = self.warnings_revision.wrapping_add(1);
        }
        // Off-hot-path asset requests (spec §6.5, M6 spec §6.6): compute the
        // new selection first, evict stale textures/slots to reclaim VRAM BEFORE
        // requesting replacements (preventing A+B from double-counting against the
        // 32 MiB per-plugin budget), then enqueue any newly needed decodes.
        self.custom_selection.clear();
        let mut wanted_bundled: BTreeSet<(u64, usize)> = BTreeSet::new();
        let mut pending_bundled_reqs: Vec<(u64, usize, Option<PathBuf>)> = Vec::new();
        let mut pending_custom_reqs: Vec<(u64, PathBuf)> = Vec::new();
        for layer in &cfg.layers {
            self.instance_plugin
                .insert(layer.instance_id, layer.plugin_id.clone());
        }
        for layer in cfg.layers.iter().filter(|layer| layer.enabled) {
            let (asset_index, bundled_path, needs_assets) = match layer.kind {
                LayerKind::Overlay => self
                    .registry
                    .get(&layer.plugin_id)
                    .map(|plugin| {
                        let index = eval_overlay_layer(&plugin.manifest, layer)
                            .map_or(0, |eval| eval.asset_index);
                        (index, plugin.asset_paths.get(index).cloned(), true)
                    })
                    .unwrap_or((0, None, true)),
                LayerKind::Filter => self
                    .registry
                    .get(&layer.plugin_id)
                    .filter(|plugin| !plugin.manifest.assets.is_empty())
                    .map(|plugin| {
                        let index =
                            greencam_plugin::uniform::eval_filter_asset(&plugin.manifest, layer)
                                .map_or(0, |(idx, _)| idx);
                        (index, plugin.asset_paths.get(index).cloned(), true)
                    })
                    .unwrap_or((0, None, false)),
                _ => (0, None, false),
            };
            if !needs_assets {
                continue;
            }
            wanted_bundled.insert((layer.instance_id, asset_index));
            pending_bundled_reqs.push((layer.instance_id, asset_index, bundled_path));
            for (_, value) in &layer.params {
                if let ParamValue::File(Some(path)) = value {
                    // First file param wins (mirrors the evaluator's resolution
                    // order); later ones are not selected and get pruned below.
                    self.custom_selection
                        .entry(layer.instance_id)
                        .or_insert_with(|| path.clone());
                    pending_custom_reqs.push((layer.instance_id, path.clone()));
                }
            }
        }
        // Invalidate and evict stale entries (finding 20): drop cached assets,
        // compositor bind groups, recovery refs, and in-flight decodes that no
        // longer match the current selection (A→B switch, removed layer, cleared
        // file param) so TextureManager frees VRAM immediately.
        let mut stale_handles: Vec<TextureHandle> = Vec::new();
        for (instance_id, inner) in self.custom_slot.iter_mut() {
            let selected = self.custom_selection.get(instance_id);
            inner.retain(|cached_path, asset| {
                let keep = selected.is_some_and(|path| cached_path == path);
                if !keep {
                    stale_handles.push(asset.handle);
                }
                keep
            });
        }
        self.custom_slot.retain(|_, inner| !inner.is_empty());
        self.bundled_slot.retain(|key, asset| {
            let keep = wanted_bundled.contains(key);
            if !keep {
                stale_handles.push(asset.handle);
            }
            keep
        });
        self.pending_assets.retain(|(handle, kind)| {
            let keep = match kind {
                PendingKind::Bundled {
                    instance_id,
                    asset_index,
                } => wanted_bundled.contains(&(*instance_id, *asset_index)),
                PendingKind::Custom { instance_id, path } => self
                    .custom_selection
                    .get(instance_id)
                    .is_some_and(|selected| selected == path),
            };
            if !keep {
                stale_handles.push(*handle);
            }
            keep
        });
        for handle in stale_handles {
            self.evict_asset_handle(handle);
        }
        for (instance_id, asset_index, bundled_path) in pending_bundled_reqs {
            self.request_bundled(instance_id, asset_index, bundled_path.as_deref());
        }
        for (instance_id, path) in pending_custom_reqs {
            self.request_custom(instance_id, &path);
        }
    }

    fn reconfigure_capture(&mut self, req: CaptureReq) {
        if !is_wifi_camera_id(req.device_id.as_deref()) {
            self.companion_handle = None;
        }
        // Finding 9: reopen the device on the Capture Thread with the new
        // request (worker-owned open). The ingest rebuild + fresh writer happen
        // when the thread reports the freshly negotiated layout back (the
        // writer must be sized for what the device ACTUALLY negotiates, which
        // can differ from the request). The old device keeps running until the
        // reopen succeeds; an open failure surfaces as a named state for the
        // backoff ladder.
        self.reopen_epoch = self.reopen_epoch.wrapping_add(1);
        let _ = self.capture_cmd_tx.send(CaptureThreadCmd::Reopen {
            epoch: self.reopen_epoch,
            req,
        });
    }

    fn send_output_cmd(&mut self, cmd: OutputCmd) {
        let _ = self.output_cmd_tx.send(OutputThreadCmd::Cmd(cmd));
    }

    fn unquarantine_shader(&mut self, plugin_id: &str) {
        // Best-effort: an unknown or quarantine-free shader is a no-op (05 §4).
        let _ = self.engine.unquarantine_shader(plugin_id);
    }

    fn poll_status(&mut self) -> StatusSnapshot {
        while let Ok(update) = self.status_rx.try_recv() {
            self.sink_state = update.sink_state;
        }
        StatusSnapshot {
            sink_state: self.sink_state.clone(),
            // Finding 19: warnings are RETAINED, not drained — polling is
            // idempotent, so multiple pollers (window tick + controller VM
            // build) see the same set and no warning vanishes before it is
            // projected. Stale warnings are invalidated on `publish_config`.
            asset_warnings: self.pending_warnings.clone(),
        }
    }

    /// Finding 12: publish the Output Thread's real sink identity. Only a
    /// live (active) sink reports — a fresh session, Preview, or a degraded
    /// primary all return `None`, so liveness is never inferred from a
    /// preference plus a `Ready` state.
    fn active_sink(&self) -> Option<ActiveSink> {
        if !self.output_active.load(Ordering::Relaxed) {
            return None;
        }
        self.output_sink.lock().ok()?.clone()
    }

    /// Finding 17: the wire codec the capture device actually negotiated —
    /// the negotiated-mode display source; `None` when the backend reports
    /// none (mock or a backend without codec visibility).
    fn negotiated_wire_format(&self) -> Option<RawCaptureFormat> {
        self.negotiated_wire_format
    }

    fn set_matte_smooth(&mut self, smooth: f32) {
        self.engine.set_matte_smooth(smooth);
    }

    fn poll_ai_telemetry(&self) -> AiTelemetryView {
        self.ai_ui
            .lock()
            .map(|mut state| state.poll(self.ai_engine.as_deref()))
            .unwrap_or_default()
    }

    fn model_manager_action(&mut self, action: ModelManagerAction) {
        let Ok(mut state) = self.ai_ui.lock() else {
            return;
        };
        match action {
            ModelManagerAction::Download(id) => {
                state.view.download_logs.remove(&id);
                if let Some(entry) = DOWNLOADABLE_CATALOG.iter().find(|e| e.id == id) {
                    match state.manager.start_download(*entry) {
                        Ok(_) => {
                            state.view.download_states.insert(
                                id,
                                ModelDownloadState::Downloading {
                                    downloaded_bytes: 0,
                                    total_bytes: entry.expected_size_bytes,
                                },
                            );
                        }
                        Err(err) => {
                            state
                                .view
                                .download_states
                                .insert(id, ModelDownloadState::Failed(err.to_string()));
                        }
                    }
                }
            }
            ModelManagerAction::Cancel(id) => {
                let _ = state.manager.cancel_download(&id);
            }
            ModelManagerAction::Delete(id) => {
                let ai_engine = self.ai_engine.clone();
                let res = state.manager.uninstall_model(&id, |model_id| {
                    if let Some(eng) = ai_engine.as_ref() {
                        eng.unload_model(model_id);
                    }
                    Ok(())
                });
                if let Err(err) = res {
                    state.view.last_error = Some(err.to_string());
                } else {
                    state
                        .view
                        .download_states
                        .insert(id, ModelDownloadState::NotInstalled);
                    state.refresh_installed();
                }
            }
            ModelManagerAction::ImportAndConvert {
                model_id,
                source_path,
                input_side,
                export_fp16,
            } => {
                state.view.download_logs.remove(&model_id);
                state.last_input_preset = self.config.model_input;
                match state.manager.start_import_and_convert(
                    &model_id,
                    source_path,
                    input_side,
                    export_fp16,
                ) {
                    Ok(_) => {
                        state.view.download_states.insert(
                            model_id,
                            ModelDownloadState::Converting {
                                percent: 0,
                                stage: "Starting onnxsim optimization…".to_owned(),
                            },
                        );
                    }
                    Err(err) => {
                        state
                            .view
                            .download_states
                            .insert(model_id, ModelDownloadState::Failed(err.to_string()));
                    }
                }
            }
            ModelManagerAction::Select {
                model_id,
                user_path,
            } => {
                state.last_input_preset = self.config.model_input;
                if model_id.is_empty() {
                    state.selected_model_id.clear();
                    state.selected_user_path = None;
                    state.pending_activate = None;
                    state.view.active_model_id = None;
                    state.view.active_model_input_size = None;
                    state.view.active_model_sha256_prefix = None;
                    state.view.last_error = None;
                    let cpu_only = state.view.cpu_ep_clamped;
                    if let Some(eng) = self.ai_engine.as_ref() {
                        eng.set_model(ModelReloadKey {
                            model_id,
                            user_path: None,
                            input_preset: self.config.model_input,
                            cpu_only,
                        });
                    }
                    return;
                }
                if matches!(
                    state.view.download_states.get(&model_id),
                    Some(ModelDownloadState::Converting { .. })
                ) {
                    state.selected_model_id.clone_from(&model_id);
                    state.pending_activate = Some(model_id);
                    return;
                }
                let resolved_user_path =
                    state.resolve_user_path(&model_id, user_path, self.config.model_input);
                state.selected_model_id.clone_from(&model_id);
                state.selected_user_path.clone_from(&resolved_user_path);
                let cpu_only = state.view.cpu_ep_clamped;
                if let Some(eng) = self.ai_engine.as_ref() {
                    eng.set_model(ModelReloadKey {
                        model_id,
                        user_path: resolved_user_path,
                        input_preset: self.config.model_input,
                        cpu_only,
                    });
                }
            }
        }
    }

    fn retry_ai_model(&mut self) {
        self.refresh_runtime_lookups();
        if let Some(eng) = self.ai_engine.as_ref() {
            eng.retry_model();
        }
    }

    fn poll_plugin_manager_view(&mut self) -> PluginManagerView {
        let events = self.plugin_manager.drain_events();
        if !events.is_empty() {
            let mut listings_dirty = false;
            for event in events {
                match event {
                    PluginManagerEvent::Progress {
                        job_id,
                        downloaded_bytes,
                        total_bytes,
                    } => {
                        self.plugin_view.install_phase = PluginInstallPhase::Downloading {
                            job_id,
                            downloaded_bytes,
                            total_bytes,
                        };
                    }
                    PluginManagerEvent::Validating { job_id } => {
                        self.plugin_view.install_phase = PluginInstallPhase::Validating { job_id };
                    }
                    PluginManagerEvent::SelectRepoPlugins {
                        job_id,
                        repo,
                        resolved_ref,
                        candidates,
                        ..
                    } => {
                        let mapped = candidates
                            .into_iter()
                            .map(|c| RepoPluginCandidateView {
                                id: c.id,
                                subpath: c.subpath,
                                result: c.result,
                                previous_version: c.previous_version,
                            })
                            .collect();
                        self.plugin_view.install_phase = PluginInstallPhase::SelectingPlugins {
                            job_id,
                            repo,
                            resolved_ref,
                            candidates: mapped,
                        };
                    }
                    PluginManagerEvent::Installing { job_id } => {
                        self.plugin_view.install_phase = PluginInstallPhase::Installing { job_id };
                    }
                    PluginManagerEvent::Log { line, .. } => {
                        self.push_plugin_log(line);
                    }
                    PluginManagerEvent::Installed {
                        record,
                        listing,
                        package_dir,
                        previous_version,
                        remaining_in_batch,
                        ..
                    } => {
                        let id = record.id;
                        let is_upgrade = self.registry.get(&id).is_some();
                        if is_upgrade {
                            // Drop live Tier-2 Wasm stores, old GPU shader, and cached
                            // overlay/filter handles FIRST so upgraded modules, WGSL
                            // shaders, and uniform layouts take effect cleanly.
                            self.host.drop_plugin_instances(&id);
                            self.engine.unregister_plugin_shader(&id);
                            self.evict_plugin_assets(&id);
                        }
                        match self.registry.insert_package(&package_dir) {
                            Ok(loaded) => {
                                let has_shaders = !loaded.manifest.shaders.is_empty();
                                let shader_res = if has_shaders {
                                    // Call free helper directly so duplicate-id errors on upgrade
                                    // are never silently swallowed.
                                    register_plugin_shader(&mut self.engine, &self.registry, &id)
                                } else {
                                    Ok(())
                                };
                                match shader_res {
                                    Ok(()) => {
                                        self.host
                                            .sync_tier2_instances(&mut self.registry, &self.config);
                                        self.pending_batch_installed.push(
                                            InstalledPluginSummaryView {
                                                listing,
                                                previous_version,
                                            },
                                        );
                                        listings_dirty = true;
                                        if remaining_in_batch == 0 {
                                            let items =
                                                std::mem::take(&mut self.pending_batch_installed);
                                            self.plugin_view.install_phase =
                                                PluginInstallPhase::Installed { items };
                                        }
                                    }
                                    Err(err) => {
                                        let msg =
                                            format!("failed to register shader for '{id}': {err}");
                                        self.push_plugin_log(msg.clone());
                                        self.pending_batch_installed.clear();
                                        self.plugin_view.install_phase =
                                            PluginInstallPhase::Failed { error: msg };
                                    }
                                }
                            }
                            Err(reason) => {
                                let msg = format!("failed to hot-load '{id}': {reason}");
                                self.push_plugin_log(msg.clone());
                                self.pending_batch_installed.clear();
                                self.plugin_view.install_phase =
                                    PluginInstallPhase::Failed { error: msg };
                            }
                        }
                    }
                    PluginManagerEvent::Cancelled { .. } => {
                        self.pending_batch_installed.clear();
                        self.plugin_view.install_phase = PluginInstallPhase::Cancelled;
                    }
                    PluginManagerEvent::Failed { error, .. } => {
                        self.pending_batch_installed.clear();
                        self.plugin_view.install_phase = PluginInstallPhase::Failed { error };
                    }
                    PluginManagerEvent::UpdateCheckProgress { completed, total } => {
                        self.plugin_view.update_check_in_flight = Some((completed, total));
                    }
                    PluginManagerEvent::UpdateCheckItem { plugin_id, result } => {
                        let status = match result {
                            Ok(UpdateStatus::UpToDate) => PluginUpdateView::UpToDate,
                            Ok(UpdateStatus::UpdateAvailable { latest_commit, .. }) => {
                                PluginUpdateView::UpdateAvailable { latest_commit }
                            }
                            Err(msg) => PluginUpdateView::Failed(msg),
                        };
                        self.plugin_view.update_states.insert(plugin_id, status);
                    }
                    PluginManagerEvent::UpdateCheckFinished { rate_limited } => {
                        self.plugin_view.update_check_in_flight = None;
                        self.plugin_view.update_rate_limited = rate_limited;
                    }
                }
            }
            if listings_dirty {
                self.refresh_plugin_listings();
            }
            self.plugin_view.revision = self.plugin_view.revision.wrapping_add(1);
        }
        self.plugin_view.clone()
    }

    fn plugin_manager_action(&mut self, action: PluginManagerAction) {
        match action {
            PluginManagerAction::StartInstall {
                url,
                target_subpath,
            } => {
                self.plugin_view.logs.clear();
                self.pending_batch_installed.clear();
                match self
                    .plugin_manager
                    .start_install_from_url(url, target_subpath)
                {
                    Ok(job_id) => {
                        self.plugin_view.install_phase = PluginInstallPhase::Downloading {
                            job_id,
                            downloaded_bytes: 0,
                            total_bytes: 0,
                        };
                    }
                    Err(err) => {
                        self.plugin_view.install_phase = PluginInstallPhase::Failed {
                            error: err.to_string(),
                        };
                    }
                }
            }
            PluginManagerAction::ConfirmRepoSelection {
                job_id,
                selected_ids,
            } => {
                self.pending_batch_installed.clear();
                if let Err(err) = self
                    .plugin_manager
                    .confirm_repo_selection(job_id, selected_ids)
                {
                    self.plugin_view.install_phase = PluginInstallPhase::Failed {
                        error: err.to_string(),
                    };
                }
            }
            PluginManagerAction::DiscardRepoSelection { job_id } => {
                self.pending_batch_installed.clear();
                self.plugin_manager.discard_repo_selection(job_id);
            }
            PluginManagerAction::CancelInstall { job_id } => {
                self.plugin_manager.cancel_install(job_id);
            }
            PluginManagerAction::Uninstall { plugin_id } => {
                if self.bundled_ids.contains(&plugin_id) {
                    return;
                }
                if !self
                    .pending_uninstalls
                    .iter()
                    .any(|p| p.plugin_id == plugin_id)
                {
                    self.pending_uninstalls.push(PendingUninstall {
                        plugin_id,
                        drain_frames_remaining: 1,
                    });
                }
            }
            PluginManagerAction::CheckUpdates => {
                self.plugin_view.update_rate_limited = false;
                match self.plugin_manager.start_check_updates() {
                    Ok(0) => {
                        self.plugin_view.update_check_in_flight = None;
                    }
                    Ok(total) => {
                        self.plugin_view.update_check_in_flight = Some((0, total));
                        for rec in &self.plugin_manager.lockfile().plugins {
                            if !self.bundled_ids.contains(&rec.id)
                                && matches!(rec.source, PluginSource::GitHost { .. })
                            {
                                self.plugin_view
                                    .update_states
                                    .insert(rec.id.clone(), PluginUpdateView::Checking);
                            }
                        }
                    }
                    Err(err) => {
                        self.plugin_view.update_check_in_flight = None;
                        self.push_plugin_log(err.to_string());
                    }
                }
            }
            PluginManagerAction::CancelUpdateCheck => {
                self.plugin_manager.cancel_check_updates();
                self.plugin_view.update_check_in_flight = None;
            }
        }
        self.plugin_view.revision = self.plugin_view.revision.wrapping_add(1);
    }

    fn manifests(&self) -> Vec<PluginManifest> {
        self.manifests()
    }

    fn reset_trapped_plugin(&mut self, plugin_id: &str) {
        if self.registry.reset_trapped(plugin_id) {
            self.host.drop_plugin_instances(plugin_id);
            self.host
                .sync_tier2_instances(&mut self.registry, &self.config);
        }
    }

    fn poll_plugin_diagnostics(&self) -> Vec<PluginDiagnostics> {
        self.registry.plugins().to_vec()
    }

    fn poll_control_timing_ns(&self) -> u32 {
        self.last_control_ns
    }

    fn companion_state(&self) -> Option<CompanionSessionState> {
        self.companion_handle.as_ref().map(|h| h.state())
    }

    fn select_companion_ip(&mut self, ip: std::net::Ipv4Addr) {
        if let Some(h) = self.companion_handle.as_ref() {
            h.select_ip(ip);
        }
    }

    fn regenerate_companion_pin(&mut self) {
        if let Some(h) = self.companion_handle.as_ref() {
            h.regenerate_pin();
        }
    }

    fn tick_render(&mut self) -> Result<RenderTickOutcome, RenderError> {
        // 1 — apply Output Thread attach/detach requests at the tick boundary
        // (the engine is UI-thread owned; single GPU submitter, AM-29).
        while let Ok(ctl) = self.output_ctl_rx.try_recv() {
            match ctl {
                OutputCtl::Attach(config) => match self.engine.attach_output(&config) {
                    Ok(reader) => {
                        let _ = self.reader_tx.send(reader);
                    }
                    // Finding 3: attach failures propagate. The frozen
                    // StatusSnapshot carries no ring-config state, so surface
                    // the backoff-retrying named `DeviceLost` state + a
                    // one-shot log (the retry ladder re-Starts the sink).
                    Err(err) => {
                        greencam_core::gc_error!(
                            greencam_core::LogChannel::Gpu,
                            "readback ring attach failed ({err}); output detached"
                        );
                        self.sink_state = SinkState::DeviceLost;
                    }
                },
                OutputCtl::Detach => self.engine.detach_output(),
            }
        }
        // 1b — apply Capture Thread reopen reports at the tick boundary
        // (finding 9): adopt the freshly negotiated layout, rebuild ingest +
        // writer for it, or surface the open failure as a named state.
        // Coalesce `Reopened` across the FIFO drain without discarding older
        // epochs: the Capture Thread already swapped `capture`, so a newer
        // `OpenFailed` still leaves that reopened device live.
        let mut latest_reopened = None;
        let mut latest_geometry_changed = None;
        while let Ok(status) = self.capture_status_rx.try_recv() {
            match status {
                CaptureStatus::Reopened {
                    layout,
                    wire_format,
                    companion_handle,
                } => {
                    latest_reopened = Some((layout, wire_format, companion_handle));
                    latest_geometry_changed = None;
                }
                CaptureStatus::GeometryChanged { layout } => {
                    if latest_reopened.is_none() {
                        latest_geometry_changed = Some(layout);
                    }
                }
                CaptureStatus::OpenFailed { epoch, err } => {
                    if epoch != self.reopen_epoch {
                        continue;
                    }
                    // The frozen StatusSnapshot carries no capture-side state,
                    // so the named failure rides the sink state (backoff-ladder
                    // input); the old device keeps running meanwhile.
                    greencam_core::gc_error!(
                        greencam_core::LogChannel::Io,
                        "capture reopen failed ({err}); keeping previous device"
                    );
                    self.sink_state = SinkState::from(err.clone());
                    self.last_capture_open_event = Some(Err(err));
                }
                CaptureStatus::Disconnected => {
                    self.capture_paused = true;
                    self.companion_handle = None;
                }
                CaptureStatus::DeviceDisconnected { err } => {
                    // Finding 18: the capture device is gone — surface the named
                    // state for the backoff ladder. The Capture Thread stopped
                    // polling (a dead device would error forever) and stays
                    // alive; a later reopen resumes it.
                    greencam_core::gc_error!(
                        greencam_core::LogChannel::Io,
                        "capture device disconnected ({err}); frames paused until reopen"
                    );
                    self.sink_state = SinkState::from(err);
                }
            }
        }
        if let Some((layout, wire_format, companion_handle)) = latest_reopened {
            self.capture_paused = false;
            self.last_capture_open_event = Some(Ok(()));
            self.companion_handle = companion_handle;
            self.negotiated_layout = layout;
            // Finding 17: the negotiated-mode display follows the fresh codec,
            // not the requested one.
            self.negotiated_wire_format = wire_format;
            self.capture_dims = (layout.width, layout.height);
            greencam_core::gc_info!(
                greencam_core::LogChannel::Io,
                "capture reopened: {}x{} {:?} (wire={wire_format:?})",
                layout.width,
                layout.height,
                layout.format
            );
            // RGBA worst case (4 B/px) bounds any YUYV/NV12 frame at the
            // negotiated geometry. For Wi-Fi companion streams, keep staging
            // slots sized for at least 1080p I420 so dynamic 720p<->1080p and
            // 16:9<->9:16 transitions never overflow.
            let max_frame_bytes = usize::try_from(layout.width)
                .ok()
                .and_then(|width| {
                    usize::try_from(layout.height)
                        .ok()
                        .and_then(|height| width.checked_mul(height))
                })
                .and_then(|pixels| pixels.checked_mul(4))
                .map(|bytes| {
                    if self.companion_handle.is_some() {
                        bytes.max(WIFI_CAMERA_MAX_FRAME_BYTES)
                    } else {
                        bytes
                    }
                });
            if let Some(max_frame_bytes) = max_frame_bytes {
                if let Ok(writer) =
                    self.engine
                        .reconfigure_capture(layout.width, layout.height, max_frame_bytes)
                {
                    let _ = self.capture_cmd_tx.send(CaptureThreadCmd::NewWriter {
                        writer,
                        dims: (layout.width, layout.height),
                    });
                }
            }
        } else if let Some(layout) = latest_geometry_changed {
            self.negotiated_layout = layout;
            self.capture_dims = (layout.width, layout.height);
            greencam_core::gc_info!(
                greencam_core::LogChannel::Io,
                "capture geometry changed: {}x{} {:?}",
                layout.width,
                layout.height,
                layout.format
            );
            let max_frame_bytes = layout.byte_len().max(WIFI_CAMERA_MAX_FRAME_BYTES);
            if let Ok(writer) =
                self.engine
                    .reconfigure_capture(layout.width, layout.height, max_frame_bytes)
            {
                let _ = self.capture_cmd_tx.send(CaptureThreadCmd::NewWriter {
                    writer,
                    dims: (layout.width, layout.height),
                });
            }
        }
        if self.capture_paused {
            return Ok(RenderTickOutcome {
                preview_slot: 0,
                width: self.capture_dims.0,
                height: self.capture_dims.1,
                passthrough: true,
                render_passes_executed: 0,
                ping_pong_swaps: 0,
                device_generation: self.engine.ctx().generation(),
                target_generation: self.engine.target_generation(),
            });
        }
        // 2 — promote decoded assets into the cache (off the steady-state path).
        self.refresh_assets();

        // 3 — refresh latest silhouette lock-free and prepare the layer stack
        // into STACK-LOCAL arrays (spec §6.5, M7 spec §6.6: zero heap on loop).
        self.ai_silhouette_rx.try_read_with(|frame| {
            self.latest_silhouette = *frame;
        });
        let silhouette_opt =
            (self.latest_silhouette.summary.valid != 0).then_some(&self.latest_silhouette);
        let ctx = self.frame_context();
        let mut prepared = [PreparedLayer::default(); MAX_LAYERS];
        let control_start = (self.host.wasm_instance_count() > 0).then(Instant::now);
        let written = self.host.prepare_frame_with_ai(
            &self.registry,
            &ctx,
            &self.config,
            silhouette_opt,
            None,
            &mut prepared,
        );
        self.last_control_ns = control_start
            .map(|start| u32::try_from(start.elapsed().as_nanos()).unwrap_or(u32::MAX))
            .unwrap_or(0);
        self.host
            .apply_traps_to_registry(&mut self.registry, &self.config);
        debug_assert!(written <= MAX_LAYERS);

        let mut inputs = empty_inputs();
        let elapsed_ms =
            u64::try_from(self.session_start.elapsed().as_millis()).unwrap_or(u64::MAX);
        // Overlays resolve FIRST, collected into stack-local slots: finding 20
        // lets `resolve_overlay` re-register a stale texture after device
        // recovery (a `&mut self` step), which must finish before the
        // `&self.host` uniform borrows below — and before `inputs` holds
        // references into `self.host` from earlier iterations.
        let mut overlays: [Option<OverlayInstanceInput>; MAX_LAYERS] = [None; MAX_LAYERS];
        let mut filter_assets: [Option<u32>; MAX_LAYERS] = [None; MAX_LAYERS];
        let (out_w, out_h) = self.config.output_dimensions();
        for (index, layer) in prepared.iter().enumerate().take(written) {
            if let Some(eval) = layer.overlay {
                overlays[index] = self
                    .resolve_overlay(layer.instance_id, eval, elapsed_ms)
                    .map(|resolved| OverlayInstanceInput {
                        asset: resolved.slot,
                        array_slice: resolved.array_slice,
                        rect: crate::app::viewport_math::fit_rect_to_asset_aspect(
                            eval.rect,
                            resolved.width,
                            resolved.height,
                            out_w,
                            out_h,
                        ),
                        uv_rect: eval.uv_rect,
                        opacity: eval.opacity,
                    });
            }
            if let Some((asset_index, asset_source)) = layer.filter_asset {
                let synth_eval = OverlayEval {
                    asset_index,
                    asset_source,
                    rect: [0.0, 0.0, 1.0, 1.0],
                    uv_rect: [0.0, 0.0, 1.0, 1.0],
                    opacity: 1.0,
                    active: layer.active,
                };
                filter_assets[index] = self
                    .resolve_overlay(layer.instance_id, synth_eval, elapsed_ms)
                    .map(|resolved| {
                        if let Some(uniform_slot) = layer.uniform_slot {
                            self.host.set_filter_asset_slice(
                                uniform_slot,
                                layer.uniform_len,
                                resolved.array_slice,
                            );
                        }
                        resolved.slot
                    });
            }
        }

        for (index, layer) in prepared.iter().enumerate().take(written) {
            let uniform_bytes = match layer.uniform_slot {
                Some(slot) => self.host.uniform_slice(slot, layer.uniform_len),
                None => &[],
            };
            let overlay = overlays[index];
            let filter_asset = filter_assets[index];
            let active = match (layer.overlay, layer.filter_asset) {
                // An overlay or asset-backed filter whose asset is not decoded
                // yet skips its GPU pass (AM-32) instead of trapping the layer.
                (Some(_), _) => layer.active && overlay.is_some(),
                (None, Some(_)) => layer.active && filter_asset.is_some(),
                (None, None) => layer.active,
            };
            inputs[index] = LayerFrameInput {
                instance_id: layer.instance_id,
                active,
                uniform_bytes,
                overlay,
                filter_asset,
            };
        }

        // 4 — one encoder, one submit (AM-29). Finding 8: sample generations
        // AFTER the frame borrow ends — `render_frame` can replace preview
        // views inside the render (first install / structure change bumps the
        // epoch there), and a pre-render sample would report the stale epoch
        // to the presenter, leaving the preview blank or stale.
        let frame = self
            .engine
            .render_frame(&self.config, &inputs[..written])
            .map_err(|err| {
                // The frozen port carries ONE error variant: engine Ingest/Asset
                // failures surface as DeviceLost diagnostics too (residual risk —
                // AppRuntime's TDR path rebuilds and recovers either way).
                RenderError::DeviceLost(err.to_string())
            })?;
        // Copy the Copy scalars out of the frame; the last field access ends
        // the borrow so the generation reads below are disjoint borrows.
        let preview_slot = frame.preview_slot;
        let passthrough = frame.passthrough;
        let render_passes_executed = frame.render_passes_executed;
        let ping_pong_swaps = frame.ping_pong_swaps;
        let device_generation = self.engine.ctx().generation();
        let target_generation = self.engine.target_generation();
        let (out_width, out_height) = if passthrough {
            self.capture_dims
        } else {
            self.config.output_dimensions()
        };
        let outcome = RenderTickOutcome {
            preview_slot: preview_slot as u32,
            width: out_width,
            height: out_height,
            passthrough,
            render_passes_executed,
            ping_pong_swaps,
            device_generation,
            target_generation,
        };
        self.last_tick = Instant::now();
        if !self.pending_uninstalls.is_empty() {
            self.process_pending_uninstalls();
        }
        Ok(outcome)
    }
}

impl PipelineSession {
    /// Disconnect the active camera and pause pipeline processing (power save)
    /// until the next [`PipelinePort::reconfigure_capture`].
    pub fn disconnect_capture(&mut self) {
        self.capture_paused = true;
        self.last_capture_open_event = None;
        self.reopen_epoch = self.reopen_epoch.wrapping_add(1);
        let _ = self.capture_cmd_tx.send(CaptureThreadCmd::Disconnect);
    }

    /// Take the latest reopen outcome emitted at the `tick_render` boundary.
    pub fn take_capture_open_event(&mut self) -> Option<Result<(), HostError>> {
        self.last_capture_open_event.take()
    }

    /// `true` while capture is intentionally disconnected for power saving.
    #[must_use]
    pub fn capture_paused(&self) -> bool {
        self.capture_paused
    }

    /// Re-resolves the ONNX Runtime hint (M8 spec §7.3, §7.4) so a library
    /// installed while the app runs is used by the next model load. Called by
    /// `retry_ai_model`, the post-install path. Python needs no refresh: the
    /// Model Manager resolves it per job.
    pub fn refresh_runtime_lookups(&self) {
        apply_runtime_library_hint();
    }

    /// Read-only engine access for the surface presenter (Task 8a): preview
    /// views, timing rings, and counters.
    #[must_use]
    pub fn engine(&self) -> &RenderEngine {
        &self.engine
    }

    /// Mutable engine access (Task 8a TDR wiring).
    pub fn engine_mut(&mut self) -> &mut RenderEngine {
        &mut self.engine
    }

    /// The layout the capture device actually negotiated at open time
    /// (finding 17): the data source for the negotiated-mode display. Clone at
    /// startup / off the frame path — never called per-frame.
    #[must_use]
    pub fn negotiated_layout(&self) -> FrameLayout {
        self.negotiated_layout
    }

    /// Finding 19: monotonic revision of the retained warning set — bumped on
    /// every new warning and on stale-set invalidation (publish). Consumers
    /// force a VM rebuild when it changes, so a warning that arrives after a
    /// cached VM was built is never masked. Read at startup / off the frame
    /// path — never called per-frame.
    #[must_use]
    pub const fn warnings_revision(&self) -> u64 {
        self.warnings_revision
    }

    /// Finding F14: `true` once an asset decode exceeded a VRAM budget this
    /// session (latched). Read off the frame path by the diagnostics strip.
    #[must_use]
    pub const fn asset_budget_exceeded(&self) -> bool {
        self.asset_budget_exceeded
    }

    /// `true` while an `OutputReadbackRing` is attached (spec §6.5 Preview-only
    /// skip: `false` before the first `OutputCmd::Start` and again after
    /// `Stop` detaches it).
    #[must_use]
    pub fn has_output_ring(&self) -> bool {
        self.engine.output_reader().is_some()
    }

    /// `true` while both worker threads are alive (diagnostics / test gate).
    #[must_use]
    pub fn workers_alive(&self) -> bool {
        self.capture_alive.load(Ordering::Relaxed) && self.output_alive.load(Ordering::Relaxed)
    }

    /// Finding 29: re-hand the fresh render-plane handles to the workers after
    /// engine recovery succeeds. The Capture Thread keeps its OLD writer (it
    /// points at the dropped ring and drains gracefully), and the Output
    /// Thread only receives a reader on explicit `Attach` — without this
    /// re-hand both workers stall after an otherwise successful rebuild.
    ///
    /// Re-hand: the Capture Thread gets a writer for the rebuilt ingest ring;
    /// the Output Thread gets the fresh reader when a readback ring is
    /// attached (Preview-only: no ring, nothing to re-hand). Each worker swaps
    /// on its next command poll (bounded by `THREAD_POLL_INTERVAL`). Recovery
    /// stays pending engine-side until every render resource succeeds
    /// (`recover_from_device_lost` retries); this re-hand runs only after that
    /// (the shell calls it on recovery completion).
    pub fn renew_worker_handles(&mut self) {
        let writer = self.engine.ingest_mut().writer();
        let _ = self.capture_cmd_tx.send(CaptureThreadCmd::NewWriter {
            writer,
            dims: self.capture_dims,
        });
        if let Some(reader) = self.engine.output_reader() {
            let _ = self.reader_tx.send(reader);
        }
    }

    /// `true` between a successful `OutputCmd::Start` and `Stop` — the Output
    /// Thread's attach/detach transition state (test observability).
    #[must_use]
    pub fn output_active(&self) -> bool {
        self.output_active.load(Ordering::Relaxed)
    }

    /// Number of decoded + registered overlay assets (bundled + custom) — lets
    /// tests wait for the async decode without poking engine internals.
    #[must_use]
    pub fn overlay_cache_len(&self) -> usize {
        self.bundled_slot.len()
            + self
                .custom_slot
                .values()
                .map(|inner| inner.len())
                .sum::<usize>()
    }

    /// Cached compositor overlay slot for an active layer instance's bundled
    /// asset (test observability for tombstone slot preservation across
    /// hot-uninstall and TDR rebuild).
    #[must_use]
    pub fn overlay_slot(&self, instance_id: u64, asset_index: usize) -> Option<u32> {
        self.bundled_slot
            .get(&(instance_id, asset_index))
            .map(|asset| asset.slot)
    }

    /// Registers a loaded plugin's lint-passed WGSL as a Tier-1 filter shader
    /// (spec §5.6B). The source comes from the registry's loaded plugin — never
    /// a retyped copy (m4 QA pattern). Construction registers every discovered
    /// plugin automatically (finding 2), so an explicit re-register of an
    /// already-present plugin is a no-op, not an error.
    pub fn register_filter_shader(&mut self, plugin_id: &str) -> Result<(), SessionError> {
        match register_plugin_shader(&mut self.engine, &self.registry, plugin_id) {
            Err(SessionError::Compositor(CompositorError::ShaderRejected(msg)))
                if msg == "duplicate plugin_id" =>
            {
                Ok(())
            }
            other => other,
        }
    }

    /// The discovered plugin manifests (finding 2): the window registers each
    /// with the controller so Add Layer can instantiate layers. Clone at
    /// startup — never called on the frame path.
    #[must_use]
    pub fn manifests(&self) -> Vec<PluginManifest> {
        self.registry
            .plugins()
            .iter()
            .filter_map(|diag| self.registry.get(&diag.plugin_id))
            .map(|plugin| plugin.manifest.clone())
            .collect()
    }

    /// Completes guarded 1-frame-drain hot-uninstalls once the published config
    /// no longer references `plugin_id` and at least one render frame boundary
    /// has drained (`spec.md` §6.5). Retries on the next tick on transient
    /// filesystem errors (e.g. Windows sharing violation).
    fn process_pending_uninstalls(&mut self) {
        let mut completed_any = false;
        let mut i = 0;
        while i < self.pending_uninstalls.len() {
            let still_referenced = {
                let id = &self.pending_uninstalls[i].plugin_id;
                self.config.layers.iter().any(|l| l.plugin_id == *id)
            };
            if still_referenced {
                i += 1;
                continue;
            }
            if self.pending_uninstalls[i].drain_frames_remaining > 0 {
                self.pending_uninstalls[i].drain_frames_remaining -= 1;
                i += 1;
                continue;
            }
            let id = self.pending_uninstalls[i].plugin_id.clone();
            self.host.drop_plugin_instances(&id);
            self.engine.unregister_plugin_shader(&id);
            self.evict_plugin_assets(&id);
            self.registry.remove(&id);
            match self.plugin_manager.finalize_uninstall(&id) {
                Ok(()) => {
                    self.pending_uninstalls.swap_remove(i);
                    self.plugin_view.update_states.remove(&id);
                    completed_any = true;
                }
                Err(err) => {
                    let msg = format!("uninstall retry pending for '{id}': {err}");
                    if self.plugin_view.logs.last().map(String::as_str) != Some(&msg) {
                        self.push_plugin_log(msg);
                        self.plugin_view.revision = self.plugin_view.revision.wrapping_add(1);
                    }
                    i += 1;
                }
            }
        }
        if completed_any {
            self.refresh_plugin_listings();
            self.plugin_view.revision = self.plugin_view.revision.wrapping_add(1);
        }
    }

    fn record_plugin_asset_handle(&mut self, instance_id: u64, handle: TextureHandle) {
        let plugin_id = self.instance_plugin.get(&instance_id).cloned().or_else(|| {
            self.config
                .layers
                .iter()
                .find(|l| l.instance_id == instance_id)
                .map(|l| l.plugin_id.clone())
        });
        let Some(plugin_id) = plugin_id else {
            return;
        };
        let handles = self.plugin_asset_handles.entry(plugin_id).or_default();
        if !handles.contains(&handle) {
            handles.push(handle);
        }
    }

    fn evict_asset_handle(&mut self, handle: TextureHandle) {
        self.engine.evict_overlay_asset(&handle);
        for handles in self.plugin_asset_handles.values_mut() {
            handles.retain(|h| *h != handle);
        }
        self.plugin_asset_handles
            .retain(|_, handles| !handles.is_empty());
    }

    fn evict_plugin_assets(&mut self, plugin_id: &str) {
        let mut handles = self
            .plugin_asset_handles
            .remove(plugin_id)
            .unwrap_or_default();
        let instance_ids: BTreeSet<u64> = self
            .instance_plugin
            .iter()
            .filter_map(|(&inst, pid)| (pid == plugin_id).then_some(inst))
            .collect();
        self.bundled_slot.retain(|(inst, _), asset| {
            if instance_ids.contains(inst) {
                if !handles.contains(&asset.handle) {
                    handles.push(asset.handle);
                }
                false
            } else {
                true
            }
        });
        self.custom_slot.retain(|inst, inner| {
            if instance_ids.contains(inst) {
                for asset in inner.values() {
                    if !handles.contains(&asset.handle) {
                        handles.push(asset.handle);
                    }
                }
                false
            } else {
                true
            }
        });
        self.custom_selection
            .retain(|inst, _| !instance_ids.contains(inst));
        self.pending_assets.retain(|(handle, kind)| match kind {
            PendingKind::Bundled { instance_id, .. } | PendingKind::Custom { instance_id, .. } => {
                let keep = !instance_ids.contains(instance_id);
                if !keep && !handles.contains(handle) {
                    handles.push(*handle);
                }
                keep
            }
        });
        for inst in &instance_ids {
            if !self.config.layers.iter().any(|l| l.instance_id == *inst) {
                self.instance_plugin.remove(inst);
            }
        }
        for handle in handles {
            self.engine.evict_overlay_asset(&handle);
        }
    }

    fn push_plugin_log(&mut self, line: String) {
        if self.plugin_view.logs.len() >= MAX_PLUGIN_LOGS {
            self.plugin_view.logs.remove(0);
        }
        self.plugin_view.logs.push(line);
    }

    fn refresh_plugin_listings(&mut self) {
        self.plugin_view.installed_listings =
            build_installed_listings(&self.registry, &self.plugin_manager, &self.bundled_ids);
    }

    /// Requests the bundled manifest asset for one overlay layer instance.
    /// Finding 20: dedup is keyed by the FULL source identity (instance +
    /// asset index) — a different bundled asset for the same instance is a
    /// new request, never skipped by an old selection's entry.
    fn request_bundled(&mut self, instance_id: u64, asset_index: usize, path: Option<&Path>) {
        let cached = self.bundled_slot.contains_key(&(instance_id, asset_index));
        let pending = self.pending_assets.iter().any(|(_, kind)| {
            matches!(kind, PendingKind::Bundled { instance_id: id, asset_index: idx }
                if *id == instance_id && *idx == asset_index)
        });
        if cached || pending {
            return;
        }
        let Some(source) = path.and_then(asset_source_for) else {
            return;
        };
        let handle = self
            .engine
            .textures_mut()
            .request_asset(instance_hint(instance_id), source);
        self.pending_assets.push((
            handle,
            PendingKind::Bundled {
                instance_id,
                asset_index,
            },
        ));
    }

    /// Validates + requests a user-picked custom file (spec §6.5). Missing or
    /// unsupported files warn inline and fall back to the bundled asset.
    /// Finding 20: dedup is keyed by the FULL source identity (instance +
    /// file path) — a different custom file for the same instance is a new
    /// request, never skipped by an old selection's entry.
    fn request_custom(&mut self, instance_id: u64, path: &Path) {
        let cached = self
            .custom_slot
            .get(&instance_id)
            .is_some_and(|inner| inner.contains_key(path));
        let pending = self.pending_assets.iter().any(|(_, kind)| {
            matches!(kind, PendingKind::Custom { instance_id: id, path: p }
                if *id == instance_id && p == path)
        });
        if cached || pending {
            return;
        }
        if !path.is_file() {
            self.warn_asset(instance_id, path, "file not found");
            return;
        }
        let Some(source) = asset_source_for(path) else {
            self.warn_asset(instance_id, path, "unsupported extension");
            return;
        };
        let handle = self.engine.textures_mut().request_asset_with_policy(
            instance_hint(instance_id),
            source,
            AssetResizePolicy::Fit1080p,
        );
        self.pending_assets.push((
            handle,
            PendingKind::Custom {
                instance_id,
                path: path.to_path_buf(),
            },
        ));
    }

    /// Queues one deduplicated inline warning (spec §6.5).
    fn warn_asset(&mut self, instance_id: u64, path: &Path, reason: &str) {
        let key = (instance_id, path.to_string_lossy().into_owned());
        if !self.warned.insert(key) {
            return; // one inline warning per (instance, file)
        }
        self.pending_warnings.push(LayerAssetWarning {
            instance_id,
            detail: format!(
                "custom sticker {reason}: {}; falling back to the bundled asset",
                path.display()
            ),
        });
        // Finding 19: a new warning is a set change — consumers force a VM
        // rebuild so the late-arriving warning is never masked by a cached VM.
        self.warnings_revision = self.warnings_revision.wrapping_add(1);
    }

    /// Promotes assets whose async decode finished into the cache (zero disk I/O
    /// and zero allocations on the steady-state hot path).
    fn refresh_assets(&mut self) {
        if self.pending_assets.is_empty() {
            return;
        }
        if let Err(err) = self.engine.textures_mut().poll_decoded() {
            // Finding F14: a VRAM budget overrun latches the diagnostics
            // strip's budget-exceeded cell (a decode failure does not).
            if matches!(err, PipelineError::AssetBudgetExceeded(_)) {
                self.asset_budget_exceeded = true;
            }
            // M5-UX-T3 / Review Focus #5: a custom decode failure (oversized
            // file past the compressed cap, oversized decode, ...) gets the
            // SAME inline amber warning as the request-time validation path —
            // the budget-strip cell alone is not the per-file notice spec
            // §6.5 promises. The error does not name the failing slot, so
            // every in-flight custom selection is treated as fallen back (and
            // dropped below — the next `publish_config` re-requests).
            let reason = match &err {
                PipelineError::AssetBudgetExceeded(_) => "file too large",
                _ => "file unreadable",
            };
            let failed_customs: Vec<(u64, PathBuf)> = self
                .pending_assets
                .iter()
                .filter_map(|(_, kind)| {
                    if let PendingKind::Custom { instance_id, path } = kind {
                        Some((*instance_id, path.clone()))
                    } else {
                        None
                    }
                })
                .collect();
            for (instance_id, path) in &failed_customs {
                self.warn_asset(*instance_id, path, reason);
            }
            // Budget/decode failure: assets stay inactive; drop the custom
            // pendings so the next `publish_config` re-requests (spec §6.5
            // warn path) but KEEP bundled pendings — clearing those too (the
            // old behavior) left the bundled fallback unregistered until the
            // next publish, so "falls back to the bundled asset" only became
            // true on a re-publish. Bundled fixtures are repo-committed and
            // cannot hit the budget caps, so a retained bundled pending is
            // never a dead entry in practice.
            self.pending_assets
                .retain(|(_, kind)| matches!(kind, PendingKind::Bundled { .. }));
            return;
        }
        let mut ready: Vec<(TextureHandle, PendingKind)> = Vec::new();
        self.pending_assets.retain(|entry| {
            if self.engine.textures().current_handle(entry.0.index) == Some(entry.0) {
                ready.push((entry.0, entry.1.clone()));
                false
            } else {
                true
            }
        });
        for (pending_handle, kind) in ready {
            let Some(handle) = self.engine.textures().current_handle(pending_handle.index) else {
                continue;
            };
            if handle != pending_handle {
                continue;
            }
            let Some(slot) = self.engine.register_overlay_asset(&handle) else {
                continue;
            };
            let (delays_ms, animated, width, height) = self
                .engine
                .textures()
                .resolve(&handle)
                .map(|view| {
                    (
                        view.delays_ms.to_vec(),
                        view.layers > 1,
                        view.width,
                        view.height,
                    )
                })
                .unwrap_or_default();
            let asset = CachedAsset {
                handle,
                slot,
                delays_ms,
                animated,
                width,
                height,
            };
            // Finding 20: promotion is keyed by the entry's SOURCE identity —
            // an older pending decode lands under its own old key and can
            // never populate a newer selection's lookup.
            match kind {
                PendingKind::Bundled {
                    instance_id,
                    asset_index,
                } => {
                    self.record_plugin_asset_handle(instance_id, handle);
                    self.bundled_slot.insert((instance_id, asset_index), asset);
                }
                PendingKind::Custom { instance_id, path } => {
                    self.record_plugin_asset_handle(instance_id, handle);
                    self.custom_slot
                        .entry(instance_id)
                        .or_default()
                        .insert(path, asset);
                }
            }
        }
    }

    /// Resolves one overlay layer's registered slot + GIF slice off the cache.
    /// Finding 20: the lookup is keyed by the CURRENT source identity — the
    /// bundled asset index or the selected custom file path — so a changed
    /// asset/file never resolves through the old selection's entry. The cached
    /// texture handle is generation-validated: after device recovery the
    /// generation bumps and the stale entry is re-registered from the texture
    /// manager's fresh handle (a stale generation never renders). Custom files
    /// fall back to the bundled asset while unavailable (spec §6.5).
    fn resolve_overlay(
        &mut self,
        instance_id: u64,
        eval: OverlayEval,
        elapsed_ms: u64,
    ) -> Option<ResolvedOverlay> {
        // 1 — the cache entry for the current selection.
        let asset = match eval.asset_source {
            OverlayAssetRef::Bundled(index) => self.bundled_slot.get_mut(&(instance_id, index)),
            OverlayAssetRef::CustomFileParam(_) => {
                let selected = self.custom_selection.get(&instance_id);
                let custom =
                    selected.and_then(|path| self.custom_slot.get_mut(&instance_id)?.get_mut(path));
                // Fall back to the bundled asset while the custom file is
                // unavailable (AM-32: never traps the layer).
                match custom {
                    Some(custom) => Some(custom),
                    None => self.bundled_slot.get_mut(&(instance_id, eval.asset_index)),
                }
            }
        }?;
        // 2 — generation validation (finding 20). A device recovery bumps the
        // texture generation; the cached handle is stale until re-registered.
        let current = self.engine.textures().current_handle(asset.handle.index);
        let refreshed_handle = if current != Some(asset.handle) {
            // Slot gone or still re-decoding: skip the GPU pass (AM-32).
            let handle = current?;
            let slot = self.engine.register_overlay_asset(&handle)?;
            asset.handle = handle;
            asset.slot = slot;
            let (delays_ms, animated, width, height) = self
                .engine
                .textures()
                .resolve(&handle)
                .map(|view| {
                    (
                        view.delays_ms.to_vec(),
                        view.layers > 1,
                        view.width,
                        view.height,
                    )
                })
                .unwrap_or_default();
            asset.delays_ms = delays_ms;
            asset.animated = animated;
            asset.width = width;
            asset.height = height;
            Some(handle)
        } else {
            None
        };
        // 3 — GIF slice selection.
        let array_slice = if asset.animated && !asset.delays_ms.is_empty() {
            select_gif_slice(elapsed_ms, &asset.delays_ms)
        } else {
            0
        };
        let resolved = ResolvedOverlay {
            slot: asset.slot,
            array_slice,
            width: asset.width,
            height: asset.height,
        };
        if let Some(handle) = refreshed_handle {
            self.record_plugin_asset_handle(instance_id, handle);
        }
        Some(resolved)
    }

    fn frame_context(&self) -> FrameContext {
        let elapsed = self.session_start.elapsed();
        let (width, height) = self.config.output_dimensions();
        FrameContext {
            dt_sec: self.last_tick.elapsed().as_secs_f32(),
            time_sec: elapsed.as_secs_f32(),
            pts_ns: u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX),
            width,
            height,
        }
    }
}

impl Drop for PipelineSession {
    fn drop(&mut self) {
        // Detach AI channels first so RenderEngine drops its Weak engine refs.
        self.engine.detach_ai_channels();
        if let Ok(mut state) = self.ai_ui.lock() {
            state.manager.wait_for_idle();
        }
        if let Some(ai_engine) = self.ai_engine.take() {
            if let Ok(engine) = Arc::try_unwrap(ai_engine) {
                engine.shutdown();
            }
        }
        // Both workers poll their command channel within THREAD_POLL_INTERVAL,
        // so shutdown + join are bounded (acceptance: clean join on drop).
        let _ = self.output_cmd_tx.send(OutputThreadCmd::Shutdown);
        let _ = self.capture_cmd_tx.send(CaptureThreadCmd::Shutdown);
        if let Some(handle) = self.capture_thread.take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.output_thread.take() {
            let _ = handle.join();
        }
    }
}

/// Registers one loaded plugin's first lint-passed WGSL on the engine,
/// dispatching by `plugin.kind` (`Interactive` → zero-swap/replace interactive
/// pipeline, `Filter` → 5-binding Tier-1 filter pipeline). Shared by
/// construction-time bulk registration (finding 2), M5b hot-install /
/// hot-upgrade, and [`PipelineSession::register_filter_shader`].
fn register_plugin_shader(
    engine: &mut RenderEngine,
    registry: &PluginRegistry,
    plugin_id: &str,
) -> Result<(), SessionError> {
    let plugin = registry
        .get(plugin_id)
        .ok_or_else(|| SessionError::Plugin(format!("{plugin_id} is not loaded")))?;
    let entry = plugin
        .manifest
        .shaders
        .first()
        .ok_or_else(|| SessionError::Plugin(format!("{plugin_id} declares no shader")))?;
    let source = plugin
        .shaders
        .first()
        .ok_or_else(|| SessionError::Plugin(format!("{plugin_id} has no lint-passed WGSL")))?;
    let res = match plugin.kind {
        LayerKind::Interactive => engine
            .register_interactive_plugin_shader(InteractivePluginShaderDesc {
                plugin_id: &plugin.manifest.id,
                wgsl: source.source(),
                vertex_entry: &entry.vertex_entry,
                fragment_entry: &entry.entry,
                blend: entry.blend.unwrap_or(BlendMode::SrcOver),
            })
            .map_err(SessionError::Compositor),
        LayerKind::Filter => engine
            .register_filter_plugin_shader(FilterPluginShaderDesc {
                plugin_id: &plugin.manifest.id,
                wgsl: source.source(),
                vertex_entry: &entry.vertex_entry,
                fragment_entry: &entry.entry,
                has_asset_binding: !plugin.manifest.assets.is_empty(),
            })
            .map_err(SessionError::Compositor),
        LayerKind::Background | LayerKind::Overlay | LayerKind::PersonCutout => Ok(()),
    };
    if let Err(ref err) = res {
        greencam_core::gc_error!(
            greencam_core::LogChannel::Gpu,
            "plugin shader '{}' registration failed: {err}",
            plugin.manifest.id
        );
    }
    res
}

fn instance_hint(instance_id: u64) -> u32 {
    u32::try_from(instance_id).unwrap_or(0)
}

fn asset_source_for(path: &Path) -> Option<AssetSource> {
    let extension = path.extension()?.to_str()?;
    if extension.eq_ignore_ascii_case("png") {
        Some(AssetSource::PngFile(path.to_path_buf()))
    } else if extension.eq_ignore_ascii_case("jpg") || extension.eq_ignore_ascii_case("jpeg") {
        Some(AssetSource::JpegFile(path.to_path_buf()))
    } else if extension.eq_ignore_ascii_case("gif") {
        Some(AssetSource::GifFile(path.to_path_buf()))
    } else {
        None
    }
}

fn empty_inputs<'a>() -> [LayerFrameInput<'a>; MAX_LAYERS] {
    [LayerFrameInput {
        instance_id: 0,
        active: false,
        uniform_bytes: &[],
        overlay: None,
        filter_asset: None,
    }; MAX_LAYERS]
}

fn router_state(router: &OutputRouter) -> SinkState {
    router
        .degraded_state()
        .cloned()
        .or_else(|| router.primary_state())
        .unwrap_or(SinkState::Ready)
}

fn publish_status(status_tx: &Sender<StatusSnapshot>, sink_state: SinkState) {
    // Asset warnings are UI-thread-owned; the mailbox carries sink state only.
    let _ = status_tx.send(StatusSnapshot {
        sink_state,
        asset_warnings: Vec::new(),
    });
}

fn build_installed_listings(
    registry: &PluginRegistry,
    manager: &PluginManager,
    bundled_ids: &BTreeSet<String>,
) -> Vec<PluginListing> {
    let lock = manager.lockfile();
    let mut listings = Vec::new();
    for diag in registry.plugins() {
        let Some(plugin) = registry.get(&diag.plugin_id) else {
            continue;
        };
        let manifest = &plugin.manifest;
        let pkg_dir = registry
            .package_dir(&diag.plugin_id)
            .map(Path::to_path_buf)
            .unwrap_or_default();
        let is_bundled = bundled_ids.contains(&diag.plugin_id);
        let record = (!is_bundled).then(|| lock.get(&diag.plugin_id)).flatten();
        let (source, verification, sha256_prefix, default_publisher, default_homepage) =
            if is_bundled {
                (
                    PluginSource::LocalPath {
                        path: pkg_dir.clone(),
                    },
                    VerificationBadge::Bundled,
                    None,
                    "GreenCam".to_owned(),
                    None,
                )
            } else if let Some(rec) = record {
                let verification = match &rec.source {
                    PluginSource::Marketplace { .. } => VerificationBadge::VerifiedMarketplace,
                    PluginSource::GitHost { .. } => VerificationBadge::UnverifiedCommunity,
                    PluginSource::LocalPath { .. } => VerificationBadge::Bundled,
                };
                let (owner, homepage) = match &rec.source {
                    PluginSource::GitHost { repo, .. } => (
                        repo.split('/').next().unwrap_or("Community").to_owned(),
                        Some(format!("https://github.com/{repo}")),
                    ),
                    _ => ("Community".to_owned(), None),
                };
                let prefix = rec
                    .sha256()
                    .filter(|s| s.len() >= 8)
                    .map(|s| s[..8].to_owned());
                (rec.source.clone(), verification, prefix, owner, homepage)
            } else {
                (
                    PluginSource::LocalPath {
                        path: pkg_dir.clone(),
                    },
                    VerificationBadge::UnverifiedCommunity,
                    None,
                    "Community".to_owned(),
                    None,
                )
            };
        let icon = manifest
            .icon
            .as_deref()
            .map(|rel| PluginIconRef::LocalFile(pkg_dir.join(rel)));
        listings.push(PluginListing {
            id: manifest.id.clone(),
            name: manifest
                .name
                .clone()
                .unwrap_or_else(|| humanize_plugin_id(&manifest.id)),
            publisher: manifest.publisher.clone().unwrap_or(default_publisher),
            version: manifest.version.clone(),
            released_at: manifest.released_at.clone(),
            description: manifest.description.clone().unwrap_or_default(),
            icon,
            homepage_url: manifest.homepage.clone().or(default_homepage),
            source,
            requires: manifest.requires.clone(),
            tier: diag.tier,
            verification,
            sha256_prefix,
        });
    }
    listings.sort_by_key(|a| a.name.to_lowercase());
    listings
}

fn humanize_plugin_id(id: &str) -> String {
    let mut out = String::with_capacity(id.len());
    for (idx, word) in id.split(['-', '_', '.']).enumerate() {
        if word.is_empty() {
            continue;
        }
        if idx > 0 && !out.is_empty() {
            out.push(' ');
        }
        let mut chars = word.chars();
        if let Some(first) = chars.next() {
            for ch in first.to_uppercase() {
                out.push(ch);
            }
            out.push_str(chars.as_str());
        }
    }
    if out.is_empty() {
        id.to_owned()
    } else {
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use greencam_core::FrameFormat;
    use greencam_io::MOCK_DEVICE_ID;
    use std::path::PathBuf;

    /// M8 spec §7.4: a library that appears after startup (the Dependencies
    /// Installer finished) is handed to `greencam-ai` by the next refresh,
    /// which `retry_ai_model` runs. The lookup is injected; the real one
    /// reads `ORT_DYLIB_PATH` and `HOME`.
    #[test]
    fn refresh_sets_the_runtime_hint_when_a_library_appears() {
        let dir = std::env::temp_dir().join(format!("greencam_ort_hint_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let lib = dir.join("libonnxruntime.dylib");
        let lookup = || Some(lib.clone()).filter(|p| p.is_file());

        assert_eq!(refresh_runtime_library_hint(lookup), None);
        assert_eq!(
            greencam_ai::ep::allow_bare_runtime_name(),
            greencam_io::host::allow_bare_onnxruntime_fallback()
        );
        assert_eq!(greencam_ai::ep::runtime_library_hint(), None);

        std::fs::write(&lib, b"").expect("install library");
        assert_eq!(refresh_runtime_library_hint(lookup), Some(lib.clone()));
        assert_eq!(greencam_ai::ep::runtime_library_hint(), Some(lib));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Repo `plugins/` dir (first-party tint-color + image-sticker fixtures).
    fn plugins_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins")
    }

    /// Task 16b: a possible prompt starts on the mock and queues the real
    /// reopen without opening the real device on this thread.
    #[test]
    fn startup_plan_defers_a_prompting_open_to_the_reopen() {
        let real = CaptureReq {
            device_id: Some("real-cam".to_owned()),
            ..mock_req(640, 360, 30)
        };
        let plan = plan_startup_capture(real, true, |_| panic!("opened on the UI thread"))
            .expect("mock opens");
        assert_eq!(
            plan.reopen.and_then(|r| r.device_id).as_deref(),
            Some("real-cam")
        );
        assert!(plan.surfaced.is_none());
    }

    /// Task 16b: a failed real open falls back to the mock and surfaces it.
    #[test]
    fn startup_plan_falls_back_to_the_mock_on_open_failure() {
        let real = CaptureReq {
            device_id: Some("real-cam".to_owned()),
            ..mock_req(640, 360, 30)
        };
        let plan =
            plan_startup_capture(real, false, |_| Err(HostError::DeviceLost)).expect("mock opens");
        assert!(plan.reopen.is_none());
        assert!(matches!(plan.surfaced, Some(HostError::DeviceLost)));
    }

    #[test]
    fn wifi_camera_is_exempt_from_permission_block_and_startup_mock_fallback() {
        let wifi = CaptureReq {
            device_id: Some(WIFI_CAMERA_DEVICE_ID.to_owned()),
            ..mock_req(1280, 720, 30)
        };
        assert_eq!(permission_block(&wifi), None);
        let plan = plan_startup_capture(wifi, true, open_capture_wifi_stub)
            .expect("wifi opens directly even when may_prompt is true");
        assert!(plan.reopen.is_none());
        assert!(plan.surfaced.is_none());
        assert_eq!(
            plan.opened.device_id.as_deref(),
            Some(WIFI_CAMERA_DEVICE_ID)
        );
    }

    fn open_capture_wifi_stub(req: CaptureReq) -> Result<OpenedCapture, HostError> {
        let mock = CaptureReq {
            device_id: Some(MOCK_DEVICE_ID.to_owned()),
            ..req
        };
        let mut opened = open_capture(mock)?;
        opened.device_id = Some(WIFI_CAMERA_DEVICE_ID.to_owned());
        Ok(opened)
    }

    fn mock_req(width: u32, height: u32, fps: u32) -> CaptureReq {
        CaptureReq {
            device_id: Some(MOCK_DEVICE_ID.to_owned()),
            width,
            height,
            fps,
            preferred_formats: vec![FrameFormat::Rgba8Unorm],
            prefer_mjpg: false,
        }
    }

    fn mock_session() -> PipelineSession {
        let dir = plugins_dir();
        // Finding 2: construction registers every discovered plugin's filter
        // shader (tint-color) automatically — no explicit call needed.
        PipelineSession::new_headless_mock(&[dir.as_path()], mock_req(160, 120, 60))
            .expect("headless mock session builds")
    }

    fn registry() -> PluginRegistry {
        let dir = plugins_dir();
        PluginRegistry::discover_from_dirs(&[dir.as_path()])
    }

    /// tint-color filter (instance 1) + image-sticker overlay (instance 2),
    /// manifest defaults, optionally with a picked custom file.
    fn layered_config(custom_file: Option<PathBuf>) -> Arc<PipelineConfig> {
        let registry = registry();
        let mut tint = registry
            .instantiate_layer("tint-color", 1)
            .expect("tint-color layer");
        let mut sticker = registry
            .instantiate_layer("image-sticker", 2)
            .expect("image-sticker layer");
        tint.enabled = true;
        sticker.enabled = true;
        if let Some(path) = custom_file {
            for (_, value) in sticker.params.iter_mut() {
                if matches!(value, ParamValue::File(_)) {
                    *value = ParamValue::File(Some(path.clone()));
                }
            }
        }
        Arc::new(PipelineConfig {
            layers: vec![tint, sticker],
            output_preset: greencam_core::OutputPreset::P360,
            ..PipelineConfig::default()
        })
    }

    fn output_layout() -> FrameLayout {
        FrameLayout {
            width: 160,
            height: 120,
            stride_bytes: 320,
            format: FrameFormat::Yuyv,
        }
    }

    fn start_output(session: &mut PipelineSession) {
        session.send_output_cmd(OutputCmd::Start {
            sink_id: "preview".to_owned(),
            layout: output_layout(),
        });
    }

    fn tick_n(session: &mut PipelineSession, count: usize) {
        for _ in 0..count {
            session.tick_render().expect("tick_render");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Ticks until the bundled sticker asset decodes + registers (async worker).
    fn wait_overlay_ready(session: &mut PipelineSession) {
        for _ in 0..400 {
            session.tick_render().expect("tick_render");
            if session.overlay_cache_len() >= 1 {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("bundled sticker asset never became Ready");
    }

    #[test]
    fn preview_only_attaches_zero_readback_ring() {
        let mut session = mock_session();
        session.publish_config(layered_config(None));
        tick_n(&mut session, 5);

        // Spec §6.5: no sink started → the engine never attaches the ring.
        assert!(!session.has_output_ring());
        assert!(!session.output_active());
        assert!(session.engine().counters().frames_rendered >= 5);
        // Finding 12: no sink live → no published identity.
        assert!(session.active_sink().is_none());
    }

    /// Finding 12 (hermetic half): Preview never publishes a live identity —
    /// it stays detached, so the CTA/tally must keep showing Start. The
    /// virtual-camera `Some` path needs a real node and lives in the ignored
    /// hardware test `tests/vcam_attach_after_ready.rs`.
    #[test]
    fn preview_start_never_publishes_an_active_sink() {
        let mut session = mock_session();
        session.publish_config(layered_config(None));
        tick_n(&mut session, 3);
        start_output(&mut session);
        tick_n(&mut session, 20);
        assert!(!session.output_active());
        assert!(session.active_sink().is_none());
    }

    /// Finding 6: the injection seam — a caller-built [`GpuContext`] (the
    /// windowed path builds one from its instance + surface via
    /// `new_with_instance_and_surface`) drives the session, and the engine
    /// renders through the injected context.
    #[test]
    fn with_context_injects_the_caller_built_gpu_context() {
        let dir = plugins_dir();
        let ctx = GpuContext::new_headless().expect("headless context");
        let generation = ctx.generation();
        let mut session =
            PipelineSession::with_context(&[dir.as_path()], mock_req(160, 120, 60), None, ctx)
                .expect("injected-context session builds");
        session.publish_config(layered_config(None));
        tick_n(&mut session, 5);
        assert!(session.engine().counters().frames_rendered >= 5);
        assert_eq!(session.engine().ctx().generation(), generation);
    }

    /// Finding 8: the outcome samples generations AFTER `render_frame`, so a
    /// view-replacement bump inside the render is never reported stale. The
    /// first install bumps the target epoch, hence the first tick must already
    /// report it (a pre-render sample would report the old value).
    #[test]
    fn outcome_generations_are_sampled_after_render() {
        let mut session = mock_session();
        session.publish_config(layered_config(None));

        let first = session.tick_render().expect("first tick_render");
        // The first render installs the preview targets and bumps the epoch
        // (engine-side fix: bump on EVERY view replacement including the
        // first); sampling after the render must surface it.
        assert!(
            first.target_generation >= 2,
            "first render must bump the target epoch, got {}",
            first.target_generation
        );
        assert_eq!(
            first.target_generation,
            session.engine().target_generation()
        );
        assert_eq!(first.device_generation, session.engine().ctx().generation());

        // Steady-state ticks keep reporting the engine's live generations.
        let second = session.tick_render().expect("second tick_render");
        assert_eq!(
            second.target_generation,
            session.engine().target_generation()
        );
        assert_eq!(
            second.device_generation,
            session.engine().ctx().generation()
        );
    }

    /// Finding 17: the session exposes the layout the capture device actually
    /// negotiated at open (the negotiated-mode display data source). The mock
    /// device negotiates the requested geometry.
    #[test]
    fn negotiated_layout_is_exposed_from_open() {
        let mut session = mock_session();
        let negotiated = session.negotiated_layout();
        assert_eq!(negotiated.width, 160);
        assert_eq!(negotiated.height, 120);
        // The negotiated layout is the live stream geometry, not a zeroed stub.
        assert!(negotiated.byte_len() > 0);
        let _ = session.tick_render().expect("tick_render");
    }

    /// Finding 9: `reconfigure_capture` reopens the device on the Capture
    /// Thread and adopts the freshly negotiated layout. A distinct geometry is a
    /// distinct negotiated mode — the old device/mode must not persist.
    #[test]
    fn reconfigure_reopens_device_and_adopts_negotiated_layout() {
        let mut session = mock_session(); // 160x120
        session.publish_config(layered_config(None));
        tick_n(&mut session, 3);
        assert_eq!(session.negotiated_layout().width, 160);

        // Reopen at a distinct geometry (a different negotiated mode).
        session.reconfigure_capture(mock_req(320, 240, 30));

        // Tick until the worker-owned reopen round-trip lands: device open on
        // the capture thread, negotiated layout back over the status channel,
        // ingest + writer rebuilt for it at the tick boundary.
        let mut reopened = false;
        for _ in 0..200 {
            session.tick_render().expect("tick_render");
            if session.negotiated_layout().width == 320 {
                reopened = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(reopened, "reopen must adopt the freshly negotiated layout");
        assert_eq!(session.negotiated_layout().width, 320);
        assert_eq!(session.negotiated_layout().height, 240);
        assert_eq!(session.capture_dims, (320, 240));
    }

    /// Finding 9: a reopen whose `open_capture` fails surfaces a named state
    /// (backoff-ladder input) instead of failing silently; the previous device
    /// keeps running. Uses an invalid mock geometry so the reopen fails
    /// deterministically on every OS without hitting real camera backends or
    /// macOS TCC permission prompts.
    #[test]
    fn reconfigure_open_failure_publishes_named_state() {
        let mut session = mock_session();
        session.publish_config(layered_config(None));
        tick_n(&mut session, 3);

        session.reconfigure_capture(mock_req(0, 0, 60));

        // Tick until the failed reopen reports a named (non-Ready) state.
        let mut named = false;
        for _ in 0..200 {
            session.tick_render().expect("tick_render");
            if session.sink_state != SinkState::Ready {
                named = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(
            named,
            "a failed reopen must publish a named state, got {:?}",
            session.sink_state
        );
    }

    /// Finding 18: the pre-open permission probe never blocks the mock device
    /// (open_capture contract: no permission step). A denied probe on a real
    /// device surfaces the named PermissionDenied state instead of an open
    /// attempt that aborts startup — the errno-specific denial mapping is
    /// greencam-io's tested territory.
    #[test]
    fn permission_probe_never_blocks_the_mock_device() {
        assert!(permission_block(&mock_req(160, 120, 60)).is_none());
    }

    /// Finding 18: a disconnected/gone capture device must not spin forever.
    /// The Capture Thread stops polling it, reports the named error once,
    /// stays ALIVE (it did not break out of the loop), and a later reopen
    /// swaps in a fresh device and resumes polling. Shutdown still works.
    #[test]
    fn capture_disconnect_stops_polling_and_stays_alive_for_reopen() {
        let ctx = GpuContext::new_headless().expect("headless wgpu context");
        let ingest = IngestPipeline::new(&ctx, 160, 120, 160 * 120 * 4).expect("ingest pipeline");
        let writer = ingest.writer();

        let mut capture = greencam_core::MockCapture::fixed();
        capture.open(mock_req(160, 120, 60)).expect("mock open");
        // The device "disconnects": every poll errors.
        capture.set_poll_error(Some(HostError::DeviceLost));

        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (status_tx, status_rx) = mpsc::channel();
        let alive = Arc::new(AtomicBool::new(true));
        let handle = spawn_capture(SpawnCaptureArgs {
            cmd_rx,
            status_tx,
            writer,
            writer_dims: (160, 120),
            capture: Box::new(capture),
            initial_device_id: Some(MOCK_DEVICE_ID.to_owned()),
            wake: None,
            alive: Arc::clone(&alive),
        })
        .expect("spawn capture thread");

        // The dead device reports its disconnect…
        let status = status_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("disconnect report");
        assert!(
            matches!(status, CaptureStatus::DeviceDisconnected { .. }),
            "expected DeviceDisconnected, got {status:?}"
        );

        // …the thread stays ALIVE (no infinite error spin, no exit)…
        assert!(
            alive.load(Ordering::Relaxed),
            "thread must stay alive for reopen"
        );

        // …and still services a reopen: a fresh mock device resumes polling.
        cmd_tx
            .send(CaptureThreadCmd::Reopen {
                epoch: 1,
                req: mock_req(160, 120, 60),
            })
            .expect("send reopen");
        let status = status_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("reopen report");
        assert!(
            matches!(status, CaptureStatus::Reopened { .. }),
            "expected Reopened after disconnect, got {status:?}"
        );
        assert!(alive.load(Ordering::Relaxed));

        // Shutdown still works after the disconnect/reopen cycle.
        cmd_tx.send(CaptureThreadCmd::Shutdown).expect("shutdown");
        handle.join().expect("join");
        assert!(!alive.load(Ordering::Relaxed));
    }

    /// Reopen pauses frame polling until the UI sends `NewWriter`. Without a
    /// wake after `CaptureStatus::Reopened`, a windowed UI never runs
    /// `tick_render` to drain the report and send `NewWriter`, freezing forever.
    #[test]
    fn capture_reopen_wakes_ui_while_polling_is_paused() {
        let ctx = GpuContext::new_headless().expect("headless wgpu context");
        let ingest = IngestPipeline::new(&ctx, 160, 120, 160 * 120 * 4).expect("ingest pipeline");
        let writer = ingest.writer();

        let mut capture = greencam_core::MockCapture::queued();
        capture.open(mock_req(160, 120, 60)).expect("mock open");

        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (status_tx, status_rx) = mpsc::channel();
        let (wake_tx, wake_rx) = mpsc::channel();
        let wake: Box<dyn Fn() + Send + Sync> = Box::new(move || {
            let _ = wake_tx.send(());
        });
        let alive = Arc::new(AtomicBool::new(true));
        let handle = spawn_capture(SpawnCaptureArgs {
            cmd_rx,
            status_tx,
            writer,
            writer_dims: (160, 120),
            capture: Box::new(capture),
            initial_device_id: Some(MOCK_DEVICE_ID.to_owned()),
            wake: Some(wake),
            alive: Arc::clone(&alive),
        })
        .expect("spawn capture thread");

        // No frames pushed, so no wake fires before Reopen.
        assert!(wake_rx.recv_timeout(Duration::from_millis(30)).is_err());

        cmd_tx
            .send(CaptureThreadCmd::Reopen {
                epoch: 1,
                req: mock_req(320, 240, 30),
            })
            .expect("send reopen");
        let status = status_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("reopen report");
        assert!(
            matches!(status, CaptureStatus::Reopened { .. }),
            "expected Reopened, got {status:?}"
        );
        assert!(
            wake_rx.recv_timeout(Duration::from_millis(200)).is_ok(),
            "spawn_capture must wake the UI after sending Reopened while polling is paused"
        );

        cmd_tx.send(CaptureThreadCmd::Shutdown).expect("shutdown");
        handle.join().expect("join");
    }

    /// If epoch 1 succeeds (swapping the live capture device) and epoch 2 fails
    /// before `tick_render` drains the channel, discarding epoch 1's `Reopened`
    /// desyncs the writer geometry from the live capture device.
    #[test]
    fn tick_render_adopts_reopened_before_newer_open_failed() {
        let mut session = mock_session(); // 160x120
        session.publish_config(layered_config(None));
        tick_n(&mut session, 2);

        // Stop the live 160x120 capture thread so it does not push a 160x120
        // frame into the synthetic 320x240 writer created during this test.
        let _ = session.capture_cmd_tx.send(CaptureThreadCmd::Shutdown);
        if let Some(handle) = session.capture_thread.take() {
            handle.join().expect("join capture thread");
        }

        let (status_tx, status_rx) = mpsc::channel();
        session.capture_status_rx = status_rx;
        session.reopen_epoch = 2;
        let layout_320 = FrameLayout {
            width: 320,
            height: 240,
            stride_bytes: 320 * 4,
            format: greencam_core::FrameFormat::Rgba8Unorm,
        };
        status_tx
            .send(CaptureStatus::Reopened {
                layout: layout_320,
                wire_format: None,
                companion_handle: None,
            })
            .expect("send reopened");
        status_tx
            .send(CaptureStatus::OpenFailed {
                epoch: 2,
                err: HostError::DeviceBusy,
            })
            .expect("send open failed");

        session.tick_render().expect("tick_render");
        assert_eq!(session.negotiated_layout(), layout_320);
        assert_eq!(session.capture_dims, (320, 240));
        assert_eq!(session.sink_state, SinkState::DeviceBusy);
    }

    #[test]
    fn spawn_capture_emits_geometry_changed_and_pauses_until_new_writer() {
        let ctx = GpuContext::new_headless().expect("headless wgpu context");
        let ingest = IngestPipeline::new(&ctx, 160, 120, WIFI_CAMERA_MAX_FRAME_BYTES)
            .expect("ingest pipeline");
        let writer = ingest.writer();

        let mut capture = greencam_core::MockCapture::fixed();
        capture.open(mock_req(320, 240, 30)).expect("mock open");

        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (status_tx, status_rx) = mpsc::channel();
        let alive = Arc::new(AtomicBool::new(true));
        let handle = spawn_capture(SpawnCaptureArgs {
            cmd_rx,
            status_tx,
            writer,
            writer_dims: (160, 120),
            capture: Box::new(capture),
            initial_device_id: Some(WIFI_CAMERA_DEVICE_ID.to_owned()),
            wake: None,
            alive: Arc::clone(&alive),
        })
        .expect("spawn capture thread");

        let status = status_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("geometry changed report");
        match status {
            CaptureStatus::GeometryChanged { layout } => {
                assert_eq!((layout.width, layout.height), (320, 240));
            }
            other => panic!("expected GeometryChanged, got {other:?}"),
        }
        assert!(alive.load(Ordering::Relaxed));

        cmd_tx.send(CaptureThreadCmd::Shutdown).expect("shutdown");
        handle.join().expect("join");
    }

    #[test]
    fn reopen_drops_same_device_before_open_and_keeps_other_device() {
        struct DropTracker(Arc<AtomicBool>);
        impl Drop for DropTracker {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }
        impl Capture for DropTracker {
            fn open(&mut self, _req: CaptureReq) -> Result<FrameLayout, HostError> {
                unreachable!()
            }
            fn poll(
                &mut self,
                _dst: &mut [u8],
            ) -> Result<Option<greencam_core::CapturedMeta>, HostError> {
                Ok(None)
            }
            fn permission(&self) -> PermissionState {
                PermissionState::NotRequired
            }
        }

        // Switching to a different device keeps the old handle open if the new
        // open fails.
        let other_dropped = Arc::new(AtomicBool::new(false));
        let mut capture: Option<Box<dyn Capture>> =
            Some(Box::new(DropTracker(Arc::clone(&other_dropped))));
        let mut active_id = Some("cam-a".to_owned());
        let mut saw_dropped_on_other = None;
        let err = reopen_capture_device(
            &mut capture,
            &mut active_id,
            CaptureReq {
                device_id: Some("cam-b".to_owned()),
                ..mock_req(160, 120, 30)
            },
            |_req| {
                saw_dropped_on_other = Some(other_dropped.load(Ordering::SeqCst));
                Err(HostError::DeviceBusy)
            },
        );
        assert_eq!(err, Err(HostError::DeviceBusy));
        assert_eq!(saw_dropped_on_other, Some(false));
        assert!(capture.is_some());
        assert_eq!(active_id.as_deref(), Some("cam-a"));

        // Reopening the same device drops the active handle BEFORE calling open
        // so exclusive backends do not return DeviceBusy.
        let same_dropped = Arc::new(AtomicBool::new(false));
        let mut capture: Option<Box<dyn Capture>> =
            Some(Box::new(DropTracker(Arc::clone(&same_dropped))));
        let mut active_id = Some("cam-a".to_owned());
        let mut saw_dropped_on_same = None;
        let res = reopen_capture_device(
            &mut capture,
            &mut active_id,
            CaptureReq {
                device_id: Some("cam-a".to_owned()),
                ..mock_req(320, 240, 30)
            },
            |req| {
                saw_dropped_on_same = Some(same_dropped.load(Ordering::SeqCst));
                let mut next = greencam_core::MockCapture::fixed();
                let layout = next.open(req)?;
                Ok(OpenedCapture {
                    capture: Box::new(next),
                    layout,
                    wire_format: None,
                    device_id: Some("cam-a".to_owned()),
                })
            },
        );
        assert!(res.is_ok());
        assert_eq!(saw_dropped_on_same, Some(true));
        assert!(capture.is_some());
        assert_eq!(active_id.as_deref(), Some("cam-a"));
    }

    #[test]
    fn disconnect_capture_pauses_pipeline_and_reopen_resumes_it() {
        let mut session = mock_session();
        session.publish_config(layered_config(None));
        tick_n(&mut session, 2);
        assert!(!session.capture_paused());

        session.disconnect_capture();
        assert!(session.capture_paused());
        let paused_outcome = session.tick_render().expect("paused tick");
        assert!(paused_outcome.passthrough);
        assert_eq!(paused_outcome.render_passes_executed, 0);

        session.reconfigure_capture(mock_req(320, 240, 30));
        let mut resumed = None;
        for _ in 0..200 {
            session.tick_render().expect("tick_render");
            if let Some(ev) = session.take_capture_open_event() {
                resumed = Some(ev);
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(resumed, Some(Ok(())));
        assert!(!session.capture_paused());
        assert_eq!(session.negotiated_layout().width, 320);
    }

    #[test]
    fn preview_start_stays_detached_and_unknown_sink_publishes_named_state() {
        let mut session = mock_session();
        session.publish_config(layered_config(None));
        tick_n(&mut session, 3);
        assert!(!session.has_output_ring());

        // Finding 3: Preview selection must remain DETACHED — no ring, no
        // readback, zero pack passes — even after an explicit Start.
        start_output(&mut session);
        tick_n(&mut session, 8);
        assert!(!session.has_output_ring());
        assert!(!session.output_active());
        assert_eq!(session.poll_status().sink_state, SinkState::Ready);

        // Stop tears the preview router down (router = None), so the next
        // Start's named failure state is not overwritten by a router drain.
        session.send_output_cmd(OutputCmd::Stop);
        std::thread::sleep(Duration::from_millis(20));
        tick_n(&mut session, 3);
        assert!(!session.output_active());
        assert!(!session.has_output_ring());
        assert_eq!(session.poll_status().sink_state, SinkState::Ready);

        // A stale/vanished sink id publishes its named state (the retry
        // ladder's backoff input), never a silent Ready.
        session.send_output_cmd(OutputCmd::Start {
            sink_id: "no-such-sink".to_owned(),
            layout: output_layout(),
        });
        tick_n(&mut session, 4);
        assert_eq!(session.poll_status().sink_state, SinkState::DeviceLost);
        assert!(!session.has_output_ring());
    }

    #[test]
    fn reconfigure_and_layer_reorder_reuse_cached_pipelines() {
        let mut session = mock_session();
        session.publish_config(layered_config(None));
        wait_overlay_ready(&mut session);
        tick_n(&mut session, 5);

        let misses_before = session.engine().counters().pipeline_cache_misses;

        session.reconfigure_capture(mock_req(160, 120, 60));
        tick_n(&mut session, 5);

        // Structural reorder (sticker first): `sync_pipelines` re-runs, but the
        // per-layer pipeline cache must hit — zero new misses (acceptance gate).
        let registry = registry();
        let mut tint = registry
            .instantiate_layer("tint-color", 1)
            .expect("tint layer");
        let mut sticker = registry
            .instantiate_layer("image-sticker", 2)
            .expect("sticker layer");
        tint.enabled = true;
        sticker.enabled = true;
        session.publish_config(Arc::new(PipelineConfig {
            layers: vec![sticker, tint],
            output_preset: greencam_core::OutputPreset::P360,
            ..PipelineConfig::default()
        }));
        tick_n(&mut session, 8);

        assert_eq!(
            session.engine().counters().pipeline_cache_misses,
            misses_before,
            "reconfigure + layer reorder must reuse cached pipelines"
        );
    }

    #[test]
    fn capture_and_output_threads_join_cleanly_on_drop() {
        let mut session = mock_session();
        let capture_alive = Arc::clone(&session.capture_alive);
        let output_alive = Arc::clone(&session.output_alive);
        session.publish_config(layered_config(None));
        tick_n(&mut session, 3);

        // Drop must signal + join both workers within milliseconds.
        drop(session);
        assert!(!capture_alive.load(Ordering::Relaxed));
        assert!(!output_alive.load(Ordering::Relaxed));
    }

    #[test]
    fn missing_custom_file_warns_and_falls_back_to_bundled() {
        let mut session = mock_session();
        let missing = std::env::temp_dir().join("greencam-t7-missing-sticker.png");
        let _ = std::fs::remove_file(&missing);

        session.publish_config(layered_config(Some(missing.clone())));
        tick_n(&mut session, 2);

        let status = session.poll_status();
        assert_eq!(status.asset_warnings.len(), 1);
        assert_eq!(status.asset_warnings[0].instance_id, 2);
        assert!(status.asset_warnings[0].detail.contains("falling back"));

        // The layer stays renderable: the bundled badge decodes and the ticks
        // keep succeeding through the fallback (AM-32, never traps).
        wait_overlay_ready(&mut session);
        tick_n(&mut session, 3);
        assert!(session.engine().counters().frames_rendered >= 5);
    }

    /// Finding 19: warnings are RETAINED across polls (the destructive drain
    /// could lose them before any component displays them), re-warn on a
    /// re-published invalid file, and are invalidated when the config changes.
    /// The revision counter tracks both so consumers can force a VM rebuild.
    #[test]
    fn asset_warnings_are_retained_and_invalidated_on_publish() {
        let mut session = mock_session();
        let missing = std::env::temp_dir().join("greencam-t19-missing-sticker.png");
        let _ = std::fs::remove_file(&missing);

        session.publish_config(layered_config(Some(missing.clone())));
        tick_n(&mut session, 2);

        assert!(
            session.warnings_revision() > 0,
            "a new warning bumps the revision"
        );

        // Repeated polls return the SAME warning — retention, not a drain.
        let first = session.poll_status();
        assert_eq!(first.asset_warnings.len(), 1);
        let second = session.poll_status();
        assert_eq!(
            second.asset_warnings.len(),
            1,
            "the warning must survive repeated polls until projected"
        );
        assert_eq!(second.asset_warnings, first.asset_warnings);

        // Re-publishing the SAME invalid file re-warns: the dedup set is
        // cleared with the stale set, otherwise the warning would vanish
        // permanently after the first publish.
        let rev_before = session.warnings_revision();
        session.publish_config(layered_config(Some(missing.clone())));
        assert!(
            session.warnings_revision() > rev_before,
            "invalidation + re-warning bump the revision"
        );
        assert_eq!(
            session.poll_status().asset_warnings.len(),
            1,
            "a re-published invalid file must warn again"
        );

        // Publishing a config without the invalid file invalidates the stale
        // warning and bumps the revision (consumers drop the stale projection).
        let rev_before = session.warnings_revision();
        session.publish_config(layered_config(None));
        assert!(
            session.warnings_revision() > rev_before,
            "invalidation bumps the revision"
        );
        assert!(session.poll_status().asset_warnings.is_empty());
    }

    /// Sticker layer eval for the CURRENT config (finding 20 tests).
    fn sticker_eval(session: &PipelineSession) -> OverlayEval {
        let layer = session
            .config
            .layers
            .iter()
            .find(|layer| layer.instance_id == 2)
            .expect("sticker layer");
        let plugin = session
            .registry
            .get("image-sticker")
            .expect("image-sticker plugin");
        eval_overlay_layer(&plugin.manifest, layer).expect("sticker eval")
    }

    /// Sticker-only config with the bundled `asset` choice pinned — the
    /// bundled A→B fixture (finding 20).
    fn sticker_choice_config(choice: i32) -> Arc<PipelineConfig> {
        let registry = registry();
        let mut sticker = registry
            .instantiate_layer("image-sticker", 2)
            .expect("image-sticker layer");
        for (name, value) in sticker.params.iter_mut() {
            if name == "asset" {
                *value = ParamValue::Choice(choice);
            }
        }
        Arc::new(PipelineConfig {
            layers: vec![sticker],
            output_preset: greencam_core::OutputPreset::P360,
            ..PipelineConfig::default()
        })
    }

    /// Ticks until the custom file for one instance decodes + registers.
    fn wait_custom_ready(session: &mut PipelineSession, instance_id: u64, path: &Path) {
        for _ in 0..400 {
            session.tick_render().expect("tick_render");
            if session
                .custom_slot
                .get(&instance_id)
                .is_some_and(|inner| inner.contains_key(path))
            {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("custom sticker {} never became Ready", path.display());
    }

    /// Ticks until the bundled asset (instance, index) decodes + registers.
    fn wait_bundled_ready(session: &mut PipelineSession, instance_id: u64, asset_index: usize) {
        for _ in 0..400 {
            session.tick_render().expect("tick_render");
            if session
                .bundled_slot
                .contains_key(&(instance_id, asset_index))
            {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("bundled asset ({instance_id}, {asset_index}) never became Ready");
    }

    /// Finding 20: switching the custom sticker file A→B must resolve the NEW
    /// file — never the stale texture — and the stale entry is invalidated on
    /// publish. While B decodes, resolution falls back to the bundled asset.
    #[test]
    fn custom_asset_change_a_to_b_resolves_the_new_file() {
        let mut session = mock_session();
        let asset_a = plugins_dir().join("image-sticker.gcplug/assets/badge.png");
        let asset_b = plugins_dir().join("image-sticker.gcplug/assets/frame.jpg");
        assert!(
            asset_a.is_file() && asset_b.is_file(),
            "test fixtures must exist"
        );

        session.publish_config(layered_config(Some(asset_a.clone())));
        wait_custom_ready(&mut session, 2, &asset_a);
        let handle_a = session
            .custom_slot
            .get(&2)
            .and_then(|inner| inner.get(&asset_a))
            .expect("custom A cached")
            .handle;

        // Switch to B: the stale A entry is invalidated and evicted from GPU/VRAM at publish.
        let vram_with_a = session.engine.textures().total_vram_bytes();
        session.publish_config(layered_config(Some(asset_b.clone())));
        assert!(
            session.engine.textures().resolve(&handle_a).is_none(),
            "stale A texture must be evicted from TextureManager on publish"
        );
        assert!(
            session.engine.textures().total_vram_bytes() < vram_with_a,
            "VRAM accounting must drop immediately when A is replaced by B"
        );
        assert!(
            !session
                .custom_slot
                .get(&2)
                .is_some_and(|inner| inner.contains_key(&asset_a)),
            "the stale A entry must be invalidated on publish"
        );
        // Before B finishes decoding, resolution falls back to the bundled
        // asset — it must NOT render the stale A texture.
        let eval = sticker_eval(&session);
        let fallback_slot = session
            .resolve_overlay(2, eval, 0)
            .expect("bundled fallback")
            .slot;
        assert_eq!(
            fallback_slot,
            session
                .bundled_slot
                .get(&(2, eval.asset_index))
                .expect("bundled cached")
                .slot,
            "the fallback must be the bundled asset, never the stale custom texture"
        );

        wait_custom_ready(&mut session, 2, &asset_b);
        let handle_b = session
            .custom_slot
            .get(&2)
            .and_then(|inner| inner.get(&asset_b))
            .expect("custom B cached")
            .handle;
        assert_ne!(handle_b, handle_a, "B must be a fresh texture, not A's");
        let slot_b = session
            .resolve_overlay(2, sticker_eval(&session), 0)
            .expect("B resolves")
            .slot;
        // Only B remains cached for the instance, and resolve returns B's slot.
        let inner = session.custom_slot.get(&2).expect("instance 2 cached");
        assert_eq!(inner.len(), 1);
        assert!(inner.contains_key(&asset_b));
        assert_eq!(
            slot_b,
            inner.get(&asset_b).expect("B cached").slot,
            "resolve returns B's registered slot"
        );
    }

    /// Finding 20: switching the bundled asset choice A→B must resolve the NEW
    /// bundled asset — never the stale one — and the stale entry is invalidated
    /// on publish.
    #[test]
    fn bundled_asset_change_a_to_b_resolves_the_new_asset() {
        let mut session = mock_session();
        // A = badge (choice 0), the manifest default.
        session.publish_config(sticker_choice_config(0));
        wait_bundled_ready(&mut session, 2, 0);
        let handle_a = session
            .bundled_slot
            .get(&(2, 0))
            .expect("bundled A cached")
            .handle;

        // Switch to B = frame (choice 1): the stale badge entry is invalidated.
        session.publish_config(sticker_choice_config(1));
        assert!(
            !session.bundled_slot.contains_key(&(2, 0)),
            "the stale bundled entry must be invalidated on publish"
        );
        // Before B finishes decoding, the layer must NOT resolve through the
        // stale badge texture.
        let eval = sticker_eval(&session);
        assert_eq!(eval.asset_index, 1, "eval must track the new choice");
        assert!(
            session.resolve_overlay(2, eval, 0).is_none(),
            "the stale asset must never render while B decodes"
        );

        wait_bundled_ready(&mut session, 2, 1);
        let handle_b = session
            .bundled_slot
            .get(&(2, 1))
            .expect("bundled B cached")
            .handle;
        assert_ne!(handle_b, handle_a, "B must be a fresh texture, not A's");
        assert!(session.resolve_overlay(2, eval, 0).is_some(), "B resolves");
        assert_eq!(session.bundled_slot.len(), 1, "only B remains cached");
    }

    /// Finding 20: an older pending decode (old selection) must never populate
    /// the NEW selection — publish invalidates it, and promotion is keyed by
    /// source identity.
    #[test]
    fn stale_pending_decode_cannot_fill_the_new_selection() {
        let mut session = mock_session();
        let asset_a = plugins_dir().join("image-sticker.gcplug/assets/badge.png");
        let asset_b = plugins_dir().join("image-sticker.gcplug/assets/frame.jpg");
        assert!(
            asset_a.is_file() && asset_b.is_file(),
            "test fixtures must exist"
        );

        // Publish A, then immediately switch to B — A's decode is still in
        // flight (no tick between the publishes).
        session.publish_config(layered_config(Some(asset_a.clone())));
        session.publish_config(layered_config(Some(asset_b.clone())));
        assert!(
            !session.pending_assets.iter().any(|(_, kind)| {
                matches!(kind, PendingKind::Custom { path, .. } if path == &asset_a)
            }),
            "the stale pending decode must be invalidated on publish"
        );

        wait_custom_ready(&mut session, 2, &asset_b);
        assert!(
            !session
                .custom_slot
                .get(&2)
                .is_some_and(|inner| inner.contains_key(&asset_a)),
            "A must never be cached, even if its decode finished later"
        );
        assert!(session
            .resolve_overlay(2, sticker_eval(&session), 0)
            .is_some());
    }

    /// Finding 20: after a device recovery bumps the texture generation, the
    /// cached handle is stale — `resolve_overlay` must re-register from the
    /// fresh handle, never render the stale generation.
    #[test]
    fn resolve_overlay_reregisters_after_device_lost_generation_bump() {
        let mut session = mock_session();
        session.publish_config(layered_config(None));
        wait_overlay_ready(&mut session);
        let old_handle = session
            .bundled_slot
            .get(&(2, 0))
            .expect("bundled cached")
            .handle;

        // Simulated texture-level device loss: generation bump + disk re-decode.
        {
            let textures = session.engine.textures_mut();
            textures.on_device_lost();
            textures.redecode_all_from_disk();
        }
        for _ in 0..400 {
            if let Err(err) = session.engine.textures_mut().poll_decoded() {
                panic!("poll_decoded failed: {err}");
            }
            if session
                .engine
                .textures()
                .current_handle(old_handle.index)
                .is_some()
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        let current = session
            .engine
            .textures()
            .current_handle(old_handle.index)
            .expect("re-uploaded after recovery");
        assert_ne!(
            current.generation, old_handle.generation,
            "generation must bump"
        );

        // The stale cache entry must re-register — never render the old
        // generation.
        let eval = sticker_eval(&session);
        let slot = session
            .resolve_overlay(2, eval, 0)
            .expect("resolve re-registers after recovery")
            .slot;
        let cached = session.bundled_slot.get(&(2, 0)).expect("cache updated");
        assert_eq!(
            cached.handle, current,
            "the cache entry adopts the fresh generation"
        );
        assert_eq!(slot, cached.slot);
    }

    /// Finding 29: after engine recovery succeeds the fresh render handles are
    /// re-handed to the workers — otherwise the Capture Thread keeps the old
    /// writer (dropped ring) and output re-hands only on explicit Attach, so
    /// both stall after an otherwise successful rebuild.
    #[test]
    fn renew_worker_handles_after_recovery_keeps_the_pipeline_flow() {
        let mut session = mock_session();
        session.publish_config(layered_config(None));
        tick_n(&mut session, 3);
        let before = session.engine().counters().frames_rendered;
        assert!(before > 0, "precondition: frames render");

        // Simulated TDR: the next tick detects the loss, auto-recovers, and
        // reports DeviceLost; the retry call completes recovery.
        session.engine_mut().ctx().simulate_device_lost();
        let err = session
            .tick_render()
            .expect_err("the device loss must surface");
        assert!(matches!(err, RenderError::DeviceLost(_)), "{err:?}");
        session
            .engine_mut()
            .recover_from_device_lost()
            .expect("recovery completes");
        assert_eq!(
            session.engine().ctx().generation(),
            2,
            "recovery rebuilt the device"
        );

        // Re-hand the fresh handles, then keep ticking: workers survive,
        // rendering resumes, and the sink state stays Ready.
        session.renew_worker_handles();
        tick_n(&mut session, 5);
        assert!(
            session.workers_alive(),
            "workers must survive recovery + re-hand"
        );
        assert!(
            session.engine().counters().frames_rendered > before,
            "rendering must resume after recovery"
        );
        assert_eq!(session.poll_status().sink_state, SinkState::Ready);
    }

    #[test]
    fn headless_mock_runs_sixty_frames_preview_then_output() {
        let mut session = mock_session();

        // Preview-only: zero readback ring before any Start (acceptance gate).
        assert!(!session.has_output_ring());
        session.publish_config(layered_config(None));

        // Finding 3: an explicit Preview Start stays detached — the ring is
        // only ever attached for a Ready virtual-camera primary (covered by
        // the ignored `vcam_start_attaches_after_ready` hardware test).
        start_output(&mut session);

        let mut last: Option<RenderTickOutcome> = None;
        for _ in 0..60 {
            last = Some(session.tick_render().expect("tick_render"));
            std::thread::sleep(Duration::from_millis(2));
        }
        let outcome = last.expect("60 ticks ran");

        assert!(!outcome.passthrough, "tint + sticker layers must composite");
        assert_ne!(
            outcome.preview_slot, 0,
            "composited frames land on a target"
        );
        assert!(outcome.render_passes_executed >= 1);
        assert!(session.engine().counters().frames_rendered >= 60);
        assert!(
            !session.has_output_ring(),
            "preview stays readback-detached"
        );
        assert_eq!(session.poll_status().sink_state, SinkState::Ready);
        // Drop joins both threads cleanly (covered by the join test above).
    }

    #[test]
    fn ai_engine_parks_on_passthrough_and_loads_matting_plugins() {
        let mut session = mock_session();
        let registry = registry();

        // Passthrough keeps AI parked (0 active capabilities).
        session.publish_config(Arc::new(PipelineConfig::default()));
        tick_n(&mut session, 3);
        let tel_idle = session.poll_ai_telemetry();
        assert_eq!(tel_idle.active_capabilities, 0);

        // Enabling green-backdrop + virtual-background wakes Matting demand and
        // loads virtual-background's bundled asset asynchronously.
        let mut green = registry
            .instantiate_layer("green-backdrop", 10)
            .expect("green-backdrop layer");
        let mut vbg = registry
            .instantiate_layer("virtual-background", 11)
            .expect("virtual-background layer");
        green.enabled = true;
        vbg.enabled = true;
        session.publish_config(Arc::new(PipelineConfig {
            layers: vec![green, vbg],
            output_preset: greencam_core::OutputPreset::P360,
            ..PipelineConfig::default()
        }));

        for _ in 0..400 {
            let outcome = session.tick_render().expect("tick_render");
            assert!(!outcome.passthrough);
            if session.overlay_cache_len() >= 1
                && session.poll_ai_telemetry().active_capabilities
                    == capability_bit(CapabilityId::Matting)
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }

        let tel_active = session.poll_ai_telemetry();
        assert_eq!(
            tel_active.active_capabilities,
            capability_bit(CapabilityId::Matting)
        );
        assert!(
            session.overlay_cache_len() >= 1,
            "virtual-background bundled asset must decode into cache"
        );
        // Drop cleanly detaches AI channels and joins AI + capture + output threads.
    }

    #[test]
    fn ai_end_to_end_green_backdrop_produces_cutout_and_warmup() {
        use greencam_ai::adapters::{MockMaskPattern, MockMattingModel};
        use greencam_ai::scheduler::MattingRunner;
        use greencam_core::EpName;

        let mut session = mock_session();
        let registry = registry();

        let side = ModelInputPreset::M512.side_px();
        let mock_model = MockMattingModel::new(side, side)
            .with_ep(EpName::Cuda)
            .with_pattern(MockMaskPattern::StepEdge { split_x: side / 2 });
        let runner = MattingRunner::new(
            Box::new(mock_model),
            EpName::Cuda,
            (side * side * 4) as usize,
        );
        session
            .ai_engine
            .as_ref()
            .expect("ai_engine spawned")
            .install_runner(Box::new(runner));

        let mut green = registry
            .instantiate_layer("green-backdrop", 1)
            .expect("green-backdrop layer");
        green.enabled = true;
        session.publish_config(Arc::new(PipelineConfig {
            layers: vec![green],
            output_preset: greencam_core::OutputPreset::P360,
            model_input: ModelInputPreset::M512,
            ..PipelineConfig::default()
        }));

        let mut warmup_seen = false;
        for _ in 0..400 {
            let _ = session.tick_render().expect("tick_render");
            if session.poll_ai_telemetry().warmup_ms.is_some() {
                warmup_seen = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            warmup_seen,
            "expected inference warmup_ms to populate after downscale -> AI -> matte"
        );

        // Render one more frame so the published mask is uploaded and composited.
        let outcome = session.tick_render().expect("post-mask tick_render");
        assert!(!outcome.passthrough);

        let dev = session.engine().ctx().device().clone();
        let queue = session.engine().ctx().queue().clone();
        let (pw, ph) = session.config.output_preset.dimensions();
        let slot = match outcome.preview_slot {
            1 => greencam_gpu::compositor::PreviewSlot::TargetA,
            _ => greencam_gpu::compositor::PreviewSlot::TargetB,
        };
        let _ = (slot, pw, ph);
        // Copy left (x=100, background -> green) and right (x=pw-100, foreground -> camera)
        // directly from the final composited texture via `render_frame`.
        let mut prepared = [PreparedLayer::default(); MAX_LAYERS];
        let written = session.host.prepare_frame(
            &session.registry,
            &session.frame_context(),
            &session.config,
            &mut prepared,
        );
        let mut inputs = empty_inputs();
        for (i, layer) in prepared.iter().enumerate().take(written) {
            let uniform_bytes = match layer.uniform_slot {
                Some(s) => session.host.uniform_slice(s, layer.uniform_len),
                None => &[],
            };
            inputs[i] = LayerFrameInput {
                instance_id: layer.instance_id,
                active: layer.active,
                uniform_bytes,
                overlay: None,
                filter_asset: None,
            };
        }
        let frame = session
            .engine
            .render_frame(&session.config, &inputs[..written])
            .expect("readback frame");
        let stride = 256u32;
        let rb = dev.create_buffer(&wgpu::BufferDescriptor {
            label: Some("test-green-cutout-rb"),
            size: u64::from(stride * 2),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = dev.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
        for (x, off) in [(pw / 4, 0u64), (pw * 3 / 4, u64::from(stride))] {
            enc.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture: frame.texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d { x, y: ph / 2, z: 0 },
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: &rb,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: off,
                        bytes_per_row: Some(stride),
                        rows_per_image: Some(1),
                    },
                },
                wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
            );
        }
        queue.submit([enc.finish()]);
        let done = Arc::new(AtomicBool::new(false));
        let done_cb = Arc::clone(&done);
        rb.slice(..).map_async(wgpu::MapMode::Read, move |r| {
            assert!(r.is_ok());
            done_cb.store(true, Ordering::Release);
        });
        while !done.load(Ordering::Acquire) {
            let _ = dev.poll(wgpu::PollType::Poll);
        }
        let mapped = rb.slice(..).get_mapped_range().expect("mapped");
        let left = [mapped[0], mapped[1], mapped[2]];
        let right = [
            mapped[stride as usize],
            mapped[stride as usize + 1],
            mapped[stride as usize + 2],
        ];
        drop(mapped);
        rb.unmap();
        assert_ne!(
            left, right,
            "green-backdrop cutout must differ between masked bg ({left:?}) and fg ({right:?})"
        );
    }

    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = 0xffff_ffffu32;
        for &b in bytes {
            crc ^= u32::from(b);
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xedb8_8320 & mask);
            }
        }
        !crc
    }

    fn build_stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for &(name, data) in entries {
            let offset = out.len() as u32;
            let crc = crc32(data);
            let len = data.len() as u32;
            let name_bytes = name.as_bytes();
            let name_len = name_bytes.len() as u16;
            out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&name_len.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name_bytes);
            out.extend_from_slice(data);

            central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&crc.to_le_bytes());
            central.extend_from_slice(&len.to_le_bytes());
            central.extend_from_slice(&len.to_le_bytes());
            central.extend_from_slice(&name_len.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u32.to_le_bytes());
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(name_bytes);
        }
        let cd_offset = out.len() as u32;
        let cd_size = central.len() as u32;
        out.extend_from_slice(&central);
        let count = entries.len() as u16;
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    fn spawn_zip_server(archive: Arc<std::sync::Mutex<Vec<u8>>>) -> (String, Arc<AtomicBool>) {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock server");
        listener.set_nonblocking(true).expect("nonblocking");
        let addr = listener.local_addr().expect("local addr");
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);
        thread::spawn(move || {
            while !stop_flag.load(Ordering::Acquire) {
                let Ok((mut stream, _)) = listener.accept() else {
                    thread::sleep(Duration::from_millis(5));
                    continue;
                };
                let _ = stream.set_nonblocking(false);
                let mut buf = [0u8; 2048];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                if req.contains("info/refs") {
                    let pkt = "0000";
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{pkt}",
                        pkt.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                } else {
                    let body = archive.lock().expect("archive lock").clone();
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/zip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(header.as_bytes());
                    let _ = stream.write_all(&body);
                }
            }
        });
        (format!("http://{addr}"), stop)
    }

    fn filter_plugin_zip(version: &str, tint_g: f32) -> Vec<u8> {
        let manifest = format!(
            "api_version = 1\n\
             id = \"hot-demo\"\n\
             version = \"{version}\"\n\
             name = \"Hot Demo\"\n\
             publisher = \"Test\"\n\
             description = \"Hot-load test filter\"\n\
             kind = \"filter\"\n\
             requires = []\n\
             [[shaders]]\n\
             name = \"demo\"\n\
             path = \"shaders/filter.wgsl\"\n\
             entry = \"fs_main\"\n\
             vertex_entry = \"vs_main\"\n\
             scale = 1.0\n\
             scope = \"All\"\n\
             blend = \"Replace\"\n\
             [[params]]\n\
             name = \"amount\"\n\
             kind = \"slider\"\n\
             index = 0\n\
             default = 1.0\n\
             min = 0.0\n\
             max = 1.0\n"
        );
        let wgsl = format!(
            "struct Uniforms {{\n\
                 dt_sec: f32,\n\
                 time_sec: f32,\n\
                 width: f32,\n\
                 height: f32,\n\
                 opacity: f32,\n\
                 scope: u32,\n\
                 matte_threshold: f32,\n\
                 _pad: u32,\n\
                 amount: f32,\n\
             }}\n\
             @group(0) @binding(0) var<uniform> uniforms: Uniforms;\n\
             @group(0) @binding(1) var src_tex: texture_2d<f32>;\n\
             @group(0) @binding(2) var cam_tex: texture_2d<f32>;\n\
             @group(0) @binding(3) var mask_tex: texture_2d<f32>;\n\
             @group(0) @binding(4) var linear_sampler: sampler;\n\
             struct VertexOut {{\n\
                 @builtin(position) position: vec4<f32>,\n\
                 @location(0) uv: vec2<f32>,\n\
             }}\n\
             const TRI: array<vec2<f32>, 3> = array<vec2<f32>, 3>(\n\
                 vec2<f32>(0.0, 0.0), vec2<f32>(2.0, 0.0), vec2<f32>(0.0, 2.0));\n\
             @vertex fn vs_main(@builtin(vertex_index) idx: u32) -> VertexOut {{\n\
                 let xy = TRI[idx];\n\
                 var out: VertexOut;\n\
                 out.position = vec4<f32>(xy * 2.0 - 1.0, 0.0, 1.0);\n\
                 out.uv = xy;\n\
                 return out;\n\
             }}\n\
             @fragment fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {{\n\
                 let uv = vec2<f32>(in.uv.x, 1.0 - in.uv.y);\n\
                 let c = textureSample(src_tex, linear_sampler, uv);\n\
                 return vec4<f32>(c.r, {tint_g:.2} * uniforms.amount, c.b, c.a);\n\
             }}\n"
        );
        build_stored_zip(&[
            ("demo-main/manifest.toml", manifest.as_bytes()),
            ("demo-main/shaders/filter.wgsl", wgsl.as_bytes()),
        ])
    }

    fn wait_installed_version(session: &mut PipelineSession, expected: &str) -> PluginManagerView {
        for _ in 0..400 {
            let view = session.poll_plugin_manager_view();
            if let PluginInstallPhase::Installed { items } = &view.install_phase {
                if items.iter().any(|i| i.listing.version == expected) {
                    return view;
                }
            }
            if let PluginInstallPhase::Failed { error } = &view.install_phase {
                panic!("install failed unexpectedly: {error}");
            }
            thread::sleep(Duration::from_millis(5));
        }
        panic!("plugin install for version {expected} timed out");
    }

    #[test]
    fn hot_load_upgrade_and_guarded_uninstall_filter_plugin() {
        let user_dir =
            std::env::temp_dir().join(format!("greencam-pipeline-m5b-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&user_dir);
        std::fs::create_dir_all(&user_dir).expect("create user plugins dir");

        let archive = Arc::new(std::sync::Mutex::new(filter_plugin_zip("1.0.0", 0.25)));
        let (base_url, stop) = spawn_zip_server(Arc::clone(&archive));
        let dir = plugins_dir();

        let mut session = PipelineSession::new_headless_mock_with_user_plugins(
            &[dir.as_path()],
            mock_req(160, 120, 60),
            user_dir.clone(),
            Some(base_url),
        )
        .expect("headless session with temp user plugins dir");

        // 1. Bundled plugins are classified as bundled; user dir starts empty.
        assert!(session.bundled_ids.contains("tint-color"));
        assert!(!session.bundled_ids.contains("acme-demo-hot-demo"));

        // 2. Install v1.0.0 -> hot-loads into registry + manifests without restart.
        session.plugin_manager_action(PluginManagerAction::StartInstall {
            url: "https://github.com/acme/demo".to_owned(),
            target_subpath: None,
        });
        let view_v1 = wait_installed_version(&mut session, "1.0.0");
        assert!(view_v1
            .installed_listings
            .iter()
            .any(|l| l.id == "acme-demo-hot-demo"));
        assert_eq!(
            session
                .registry
                .get("acme-demo-hot-demo")
                .unwrap()
                .manifest
                .version,
            "1.0.0"
        );
        assert!(session
            .manifests()
            .iter()
            .any(|m| m.id == "acme-demo-hot-demo"));

        // Activate layer and render frames.
        let mut layer = session
            .registry
            .instantiate_layer("acme-demo-hot-demo", 99)
            .expect("instantiate hot-demo");
        layer.enabled = true;
        session.publish_config(Arc::new(PipelineConfig {
            layers: vec![layer],
            output_preset: greencam_core::OutputPreset::P360,
            ..PipelineConfig::default()
        }));
        tick_n(&mut session, 2);

        // 3. Upgrade to v2.0.0 -> unregisters old shader + reloads + replaces shader.
        *archive.lock().expect("archive lock") = filter_plugin_zip("2.0.0", 0.9);
        session.plugin_manager_action(PluginManagerAction::StartInstall {
            url: "https://github.com/acme/demo".to_owned(),
            target_subpath: None,
        });
        let _view_v2 = wait_installed_version(&mut session, "2.0.0");
        assert_eq!(
            session
                .registry
                .get("acme-demo-hot-demo")
                .unwrap()
                .manifest
                .version,
            "2.0.0"
        );
        tick_n(&mut session, 2);

        // 4. Guarded uninstall: stays queued while config still references hot-demo.
        let pkg_dir = user_dir.join("acme-demo-hot-demo.gcplug");
        assert!(pkg_dir.is_dir());
        session.plugin_manager_action(PluginManagerAction::Uninstall {
            plugin_id: "acme-demo-hot-demo".to_owned(),
        });
        session.tick_render().expect("tick while referenced");
        assert!(pkg_dir.is_dir(), "must not uninstall while layer is active");
        assert!(session.registry.get("acme-demo-hot-demo").is_some());

        // Publish config without hot-demo: tick 1 drains 1->0, tick 2 finalizes.
        session.publish_config(Arc::new(PipelineConfig::default()));
        session.tick_render().expect("drain tick 1");
        assert!(
            pkg_dir.is_dir(),
            "must wait 1 full frame boundary before delete"
        );
        session.tick_render().expect("drain tick 2");
        assert!(
            !pkg_dir.exists(),
            "plugin directory must be removed after drain"
        );
        assert!(session.registry.get("acme-demo-hot-demo").is_none());
        let final_view = session.poll_plugin_manager_view();
        assert!(!final_view
            .installed_listings
            .iter()
            .any(|l| l.id == "acme-demo-hot-demo"));

        stop.store(true, Ordering::Release);
        let _ = std::fs::remove_dir_all(&user_dir);
    }

    fn push_uleb128(out: &mut Vec<u8>, mut val: u32) {
        loop {
            let mut byte = (val & 0x7f) as u8;
            val >>= 7;
            if val != 0 {
                byte |= 0x80;
            }
            out.push(byte);
            if val == 0 {
                break;
            }
        }
    }

    fn push_sleb128(out: &mut Vec<u8>, mut val: i32) {
        loop {
            let mut byte = (val & 0x7f) as u8;
            val >>= 7;
            let done = (val == 0 && (byte & 0x40) == 0) || (val == -1 && (byte & 0x40) != 0);
            if !done {
                byte |= 0x80;
            }
            out.push(byte);
            if done {
                break;
            }
        }
    }

    fn push_wasm_section(out: &mut Vec<u8>, id: u8, payload: &[u8]) {
        out.push(id);
        push_uleb128(out, payload.len() as u32);
        out.extend_from_slice(payload);
    }

    fn push_wasm_name(out: &mut Vec<u8>, name: &str) {
        push_uleb128(out, name.len() as u32);
        out.extend_from_slice(name.as_bytes());
    }

    fn tier2_const_wasm(red: f32) -> Vec<u8> {
        let mut wasm = Vec::from(*b"\0asm\x01\0\0\0");

        // Type section (id 1):
        //   0: () -> i32
        //   1: (i32) -> i32
        let mut types = Vec::new();
        push_uleb128(&mut types, 2);
        types.extend_from_slice(&[0x60, 0x00, 0x01, 0x7f]);
        types.extend_from_slice(&[0x60, 0x01, 0x7f, 0x01, 0x7f]);
        push_wasm_section(&mut wasm, 1, &types);

        // Function section (id 3): 6 functions.
        //   0: gc_input_ptr  (type 0)
        //   1: gc_input_cap  (type 0)
        //   2: gc_output_ptr (type 0)
        //   3: gc_output_cap (type 0)
        //   4: gc_init       (type 0)
        //   5: gc_update     (type 1)
        let mut funcs = Vec::new();
        push_uleb128(&mut funcs, 6);
        funcs.extend_from_slice(&[0, 0, 0, 0, 0, 1]);
        push_wasm_section(&mut wasm, 3, &funcs);

        // Memory section (id 5): 1 memory (min=1, max=4 pages).
        let mut mem = Vec::new();
        push_uleb128(&mut mem, 1);
        mem.push(0x01); // has_max
        push_uleb128(&mut mem, 1);
        push_uleb128(&mut mem, 4);
        push_wasm_section(&mut wasm, 5, &mem);

        // Export section (id 7): memory + 6 ABI functions.
        let mut exports = Vec::new();
        push_uleb128(&mut exports, 7);
        push_wasm_name(&mut exports, "memory");
        exports.extend_from_slice(&[0x02, 0x00]);
        for (idx, name) in [
            "gc_input_ptr",
            "gc_input_cap",
            "gc_output_ptr",
            "gc_output_cap",
            "gc_init",
            "gc_update",
        ]
        .into_iter()
        .enumerate()
        {
            push_wasm_name(&mut exports, name);
            exports.push(0x00);
            push_uleb128(&mut exports, idx as u32);
        }
        push_wasm_section(&mut wasm, 7, &exports);

        // Code section (id 10): constant return bodies.
        let mut code = Vec::new();
        push_uleb128(&mut code, 6);
        for ret_val in [0i32, 4096, 4096, 1024, 0, 0] {
            let mut body = vec![0x00, 0x41]; // 0 locals, i32.const
            push_sleb128(&mut body, ret_val);
            body.push(0x0b); // end
            push_uleb128(&mut code, body.len() as u32);
            code.extend_from_slice(&body);
        }
        push_wasm_section(&mut wasm, 10, &code);

        // Data section (id 11): initialize UpdateResult + 16 B uniform at offset 4096.
        let mut payload = Vec::with_capacity(32);
        payload.extend_from_slice(&greencam_core::UPDATE_RESULT_MAGIC.to_le_bytes());
        payload.extend_from_slice(&greencam_core::HOST_API_VERSION.to_le_bytes());
        payload.extend_from_slice(&1u32.to_le_bytes()); // active = 1
        payload.extend_from_slice(&16u32.to_le_bytes()); // uniform_len = 16
        payload.extend_from_slice(&0u32.to_le_bytes()); // header pad
        payload.extend_from_slice(&red.to_le_bytes());
        payload.extend_from_slice(&0.5f32.to_le_bytes());
        payload.extend_from_slice(&0.2f32.to_le_bytes());
        payload.extend_from_slice(&1.0f32.to_le_bytes());

        let mut data = Vec::new();
        push_uleb128(&mut data, 1); // 1 segment
        data.push(0x00); // active segment, memory 0
        data.push(0x41); // i32.const 4096
        push_sleb128(&mut data, 4096);
        data.push(0x0b); // end expr
        push_uleb128(&mut data, payload.len() as u32);
        data.extend_from_slice(&payload);
        push_wasm_section(&mut wasm, 11, &data);

        wasm
    }

    fn tier2_interactive_files(id: &str, version: &str, red: f32) -> (String, String, Vec<u8>) {
        let manifest = format!(
            "id = \"{id}\"\n\
             api_version = 1\n\
             name = \"Tier2 Demo\"\n\
             version = \"{version}\"\n\
             publisher = \"Test\"\n\
             description = \"Tier-2 hot-load test\"\n\
             kind = \"interactive\"\n\
             wasm = \"plugin.wasm\"\n\
             requires = []\n\
             [[shaders]]\n\
             name = \"glow\"\n\
             path = \"shaders/glow.wgsl\"\n\
             entry = \"fs_main\"\n\
             vertex_entry = \"vs_main\"\n\
             scale = 1.0\n\
             scope = \"All\"\n\
             blend = \"Additive\"\n\
             [[params]]\n\
             name = \"intensity\"\n\
             kind = \"slider\"\n\
             index = 0\n\
             default = 1.0\n\
             min = 0.0\n\
             max = 1.0\n"
        );
        let wgsl = "\
struct GlowUniforms {
    color: vec4<f32>,
}
@group(0) @binding(0) var<uniform> uniforms: GlowUniforms;
@group(0) @binding(2) var mask_tex: texture_2d<f32>;
@group(0) @binding(3) var linear_sampler: sampler;
struct VertexOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
}
const TRI: array<vec2<f32>, 3> = array<vec2<f32>, 3>(
    vec2<f32>(0.0, 0.0), vec2<f32>(2.0, 0.0), vec2<f32>(0.0, 2.0));
@vertex fn vs_main(@builtin(vertex_index) idx: u32) -> VertexOut {
    let xy = TRI[idx];
    var out: VertexOut;
    out.position = vec4<f32>(xy * 2.0 - 1.0, 0.0, 1.0);
    out.uv = xy;
    return out;
}
@fragment fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    let uv = vec2<f32>(in.uv.x, 1.0 - in.uv.y);
    let _m = textureSample(mask_tex, linear_sampler, uv).r;
    return vec4<f32>(uniforms.color.rgb * 0.1, 0.0);
}
"
        .to_owned();
        let wasm = tier2_const_wasm(red);
        (manifest, wgsl, wasm)
    }

    #[test]
    fn tier2_interactive_startup_timing_hot_upgrade_and_uninstall() {
        use greencam_plugin::state::PluginTier;

        let base_dir =
            std::env::temp_dir().join(format!("greencam-pipeline-m7-tier2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base_dir);
        let bundled_dir = base_dir.join("bundled");
        let startup_pkg_dir = bundled_dir.join("startup-tier2.gcplug");
        let user_dir = base_dir.join("user");
        std::fs::create_dir_all(startup_pkg_dir.join("shaders")).expect("startup shaders dir");
        std::fs::create_dir_all(&user_dir).expect("user plugins dir");

        let (startup_manifest, startup_wgsl, startup_wasm) =
            tier2_interactive_files("startup-tier2", "1.0.0", 0.3);
        std::fs::write(startup_pkg_dir.join("manifest.toml"), startup_manifest)
            .expect("write startup manifest");
        std::fs::write(startup_pkg_dir.join("shaders/glow.wgsl"), startup_wgsl)
            .expect("write startup wgsl");
        std::fs::write(startup_pkg_dir.join("plugin.wasm"), startup_wasm)
            .expect("write startup wasm");

        let (v1_manifest, v1_wgsl, v1_wasm) =
            tier2_interactive_files("acme-tier2-glow", "1.0.0", 0.25);
        let (v2_manifest, v2_wgsl, v2_wasm) =
            tier2_interactive_files("acme-tier2-glow", "2.0.0", 0.85);
        let archive = Arc::new(std::sync::Mutex::new(build_stored_zip(&[
            ("tier2-main/manifest.toml", v1_manifest.as_bytes()),
            ("tier2-main/shaders/glow.wgsl", v1_wgsl.as_bytes()),
            ("tier2-main/plugin.wasm", &v1_wasm),
        ])));
        let (base_url, stop) = spawn_zip_server(Arc::clone(&archive));

        let mut session = PipelineSession::new_headless_mock_with_user_plugins(
            &[bundled_dir.as_path()],
            mock_req(160, 120, 60),
            user_dir.clone(),
            Some(base_url),
        )
        .expect("headless session with startup tier-2 plugin");

        // 1. Startup discovery registered Tier-2 shader and propagates PluginTier::Tier2Wasm.
        let view = session.poll_plugin_manager_view();
        let diags = session.poll_plugin_diagnostics();
        let startup_listing = view
            .installed_listings
            .iter()
            .find(|l| l.id == "startup-tier2")
            .unwrap_or_else(|| panic!("startup tier-2 listing missing; diags={diags:?}"));
        assert_eq!(startup_listing.tier, PluginTier::Tier2Wasm);
        assert!(diags
            .iter()
            .any(|d| d.plugin_id == "startup-tier2" && d.tier == PluginTier::Tier2Wasm));
        assert_eq!(session.host.wasm_instance_count(), 0);

        // Enable startup Tier-2 layer -> instantiates store and records control timing.
        let mut startup_layer = session
            .registry
            .instantiate_layer("startup-tier2", 10)
            .expect("instantiate startup-tier2");
        startup_layer.enabled = true;
        session.publish_config(Arc::new(PipelineConfig {
            layers: vec![startup_layer],
            output_preset: greencam_core::OutputPreset::P360,
            ..PipelineConfig::default()
        }));
        assert_eq!(session.host.wasm_instance_count(), 1);
        let outcome = session.tick_render().expect("tick startup tier-2");
        assert_eq!(outcome.ping_pong_swaps, 0);
        assert!(session.poll_control_timing_ns() > 0);

        // Disable -> drops store and resets control timing to 0.
        session.publish_config(Arc::new(PipelineConfig::default()));
        assert_eq!(session.host.wasm_instance_count(), 0);
        session.tick_render().expect("tick idle");
        assert_eq!(session.poll_control_timing_ns(), 0);

        // 2. Hot-install v1.0.0 Tier-2 plugin and activate layer.
        session.plugin_manager_action(PluginManagerAction::StartInstall {
            url: "https://github.com/acme/tier2".to_owned(),
            target_subpath: None,
        });
        let view_v1 = wait_installed_version(&mut session, "1.0.0");
        let hot_listing = view_v1
            .installed_listings
            .iter()
            .find(|l| l.id == "acme-tier2-glow")
            .expect("hot-installed tier-2 listing");
        assert_eq!(hot_listing.tier, PluginTier::Tier2Wasm);

        let mut hot_layer = session
            .registry
            .instantiate_layer("acme-tier2-glow", 20)
            .expect("instantiate hot tier-2");
        hot_layer.enabled = true;
        session.publish_config(Arc::new(PipelineConfig {
            layers: vec![hot_layer],
            output_preset: greencam_core::OutputPreset::P360,
            ..PipelineConfig::default()
        }));
        assert_eq!(session.host.wasm_instance_count(), 1);
        tick_n(&mut session, 2);

        // 3. Hot-upgrade to v2.0.0 -> drops old store, reloads module, re-syncs fresh store.
        *archive.lock().expect("archive lock") = build_stored_zip(&[
            ("tier2-main/manifest.toml", v2_manifest.as_bytes()),
            ("tier2-main/shaders/glow.wgsl", v2_wgsl.as_bytes()),
            ("tier2-main/plugin.wasm", &v2_wasm),
        ]);
        session.plugin_manager_action(PluginManagerAction::StartInstall {
            url: "https://github.com/acme/tier2".to_owned(),
            target_subpath: None,
        });
        let _view_v2 = wait_installed_version(&mut session, "2.0.0");
        assert_eq!(
            session
                .registry
                .get("acme-tier2-glow")
                .unwrap()
                .manifest
                .version,
            "2.0.0"
        );
        assert_eq!(session.host.wasm_instance_count(), 1);
        tick_n(&mut session, 2);
        assert!(session.poll_control_timing_ns() > 0);

        // 4. Guarded 1-frame-drain hot-uninstall drops store and removes directory.
        let pkg_dir = user_dir.join("acme-tier2-glow.gcplug");
        assert!(pkg_dir.is_dir());
        session.plugin_manager_action(PluginManagerAction::Uninstall {
            plugin_id: "acme-tier2-glow".to_owned(),
        });
        session.tick_render().expect("tick while still active");
        assert!(pkg_dir.is_dir());
        assert_eq!(session.host.wasm_instance_count(), 1);

        session.publish_config(Arc::new(PipelineConfig::default()));
        session.tick_render().expect("drain tick 1");
        assert!(pkg_dir.is_dir(), "must wait 1 full frame boundary");
        session.tick_render().expect("drain tick 2");
        assert!(!pkg_dir.exists(), "must delete after drain");
        assert_eq!(session.host.wasm_instance_count(), 0);
        assert!(session.registry.get("acme-tier2-glow").is_none());

        stop.store(true, Ordering::Release);
        let _ = std::fs::remove_dir_all(&base_dir);
    }
}
