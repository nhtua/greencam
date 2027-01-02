//! Window state and the winit event loop (M5 plan Task 11).
//!
//! [`EguiAppRunner`] implements `ApplicationHandler<AppEvent>`. The windowed
//! wiring lives in an inner [`Studio`] built during `resumed`, in the exact
//! spec §6.6 startup order:
//!
//! 1. hidden `Arc<Window>`,
//! 2. `InstanceDescriptor::new_with_display_handle` → `wgpu::Instance`,
//! 3. `Surface<'static>` over `Arc<Window>` (rwh 0.6 Arc blankets make the
//!    window a valid `'static` surface target — infallibly safe, no `unsafe`
//!    anywhere in this crate),
//! 4. `GpuContext::new_with_instance_and_surface` on the SAME instance +
//!    surface (finding 6): one surface-compatible adapter; injected into
//!    [`PipelineSession::with_context`] (Capture/Output threads wake the
//!    loop through [`AppEvent::FrameReady`]),
//! 5. [`PreviewPresenter`] + [`EguiBackend`] on the session engine's
//!    `Device`/`Queue`/adapter (single submitter, AM-29),
//! 6. [`EguiFrontend`] (egui 0.35 + egui-winit + AccessKit), then
//!    `set_visible(true)`.
//!
//! # Tick driving (deviation, reported to the lead)
//!
//! [`crate::surface::AppRuntime::tick`] owns its controller by value with no
//! accessor, so the egui frontend's shell cannot be injected into it. Instead
//! [`Studio::run_tick`] mirrors the runtime's exact step order (flush frame
//! boundary → render tick → generation sync → cadence gate → UI pass →
//! effects → present). [`AppController`] is owned by value by [`EguiFrontend`]
//! — it embeds a `Box<dyn PipelinePort>` with no `Send`/`Sync` bound, so it
//! cannot live in an `Arc<Mutex<..>>` — and the studio reaches it only
//! through [`EguiFrontend::with_controller`], strictly between passes, never
//! nested inside [`UiFrontend::run`].
//!
//! UI-only ticks (no capture arrival) still render + present so menus, hover,
//! and the quit modal stay responsive when the capture stream is idle; they
//! skip the render tick and the cadence gate (the governor counts capture
//! arrivals, not UI repaints). Capture wakeups ([`AppEvent::FrameReady`]) set
//! the arrival flag only — never an egui repaint request (finding 11), so a
//! governor-shed arrival cannot resurface as a UI-only tick; egui's actual
//! repaint delay is recorded via the repaint callback and honored by
//! `set_wait_until` instead of collapsed to "now".
//!
//! # Residual risks (reported to the lead)
//!
//! * **Asset warnings:** `StatusSnapshot::asset_warnings` are RETAINED by
//!   `poll_status` (finding 19 — polling is idempotent, nothing is drained
//!   before projection) and invalidated on config publish; `warnings_revision()`
//!   lets consumers force a VM rebuild. The studio itself still projects only
//!   the sink state — the dedicated warning surface is T13/controller territory.

use std::error::Error;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use egui::{
    epaint::textures::TexturesDelta, epaint::ClippedPrimitive, RequestRepaintInfo, ViewportId,
};
use winit::{
    application::ApplicationHandler,
    error::EventLoopError,
    event::WindowEvent,
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy},
    window::{Window, WindowAttributes, WindowId, WindowLevel},
};

use crate::app::command::{ModelPickerTarget, UiCommand};
use crate::app::controller::{AppController, WindowFitInput};
use crate::app::diagnostics::{FrameTotals, GateEvaluation, LayerCostSample, TimingSourceKind};
use crate::app::i18n::StringTable;
use crate::app::keys::StrKey;
use crate::app::persistence::{DeviceViewPrefs, SettingsError, SettingsStore};
use crate::app::pipeline::PipelineSession;
use crate::app::port::{ActiveSink, OutputCmd, RenderError};
use crate::app::preview_window::{popup_presents_coalesced_arrival, popup_presents_repaint};
use crate::app::view_model::UiViewModel;
use crate::app::AppEffect;
use crate::app::PipelinePort;
use crate::frontend::egui::panels::diagnostics::DiagnosticsBarData;
use crate::frontend::egui::panels::io_bar::{CameraOption, CaptureModeOption, SinkOption};
use crate::frontend::egui::panels::viewport::{CadencePill, ViewportPreview};
use crate::frontend::egui::panels::{
    diagnostics, io_bar, viewport, ShellData, ShellLayout, ShellPass, StudioShell, WindowFitRequest,
};
use crate::frontend::egui::preview_window::PreviewWindow;
use crate::frontend::egui::renderer::{preview_texture_id, EguiWgpu31Renderer, ScreenDescriptor};
use crate::frontend::egui::theme;
use crate::surface::{
    combine_presenter_sync, CombinedPresenter, FrameInput, PaintOutput, PortHandle, PresenterError,
    PresenterPort, PresenterSync, PreviewCadence, PreviewCadenceGovernor, PreviewPresenter,
    SurfaceApi, SurfaceFactory, SurfaceFrameOutcome, UiFrontend, UiRendererBackend, WgpuSurfaceApi,
    WgpuUiSubmission, WindowAttention, PREVIEW_SLOTS,
};
use greencam_companion::{CompanionSessionState, WIFI_CAMERA_DEVICE_ID, WIFI_CAMERA_LABEL};
use greencam_core::{
    CaptureReq, FrameFormat, HostError, HostPlatform, OutputOrientation, ParamValue, SinkKind,
    SinkState,
};
use greencam_gpu::compositor::{PreviewSlot, TimingSource};
use greencam_gpu::ingest::GpuContext;
use greencam_gpu::limits::GpuLimits;
use greencam_io::host::{
    current_platform, diagnose_system_deps, enumerate_capture_devices, enumerate_output_sinks,
    run_system_deps_setup_streaming, vcam_setup_helper_available, MOCK_DEVICE_ID,
};
use greencam_io::{RawCaptureFormat, SetupEvent, SetupResult};
use greencam_plugin::manifest::PluginManifest;

/// Window title for a clean Look draft.
const TITLE_CLEAN: &str = "GreenCam OSS";
/// Window title for a dirty Look draft (ui-ux §4.6: dirty `*` in the title).
const TITLE_DIRTY: &str = "GreenCam OSS *";
/// AccessKit root label for a dirty draft (ui-ux §4.6, verbatim).
const A11Y_TITLE_DIRTY: &str = "Studio, unsaved changes";

/// Periodic output-sink / camera re-enumeration while the window is visible
/// (spec §6.6: focus regain re-probes `NeedsSystemInstall` too).
const REPROBE_INTERVAL: Duration = Duration::from_secs(2);
/// Floating notice shown when hiding the main window to the system tray.
const TRAY_TOAST_MESSAGE: &str = "GreenCam keeps running in the system tray";
const TRAY_TOAST_DURATION: Duration = Duration::from_millis(2300);
const TRAY_TOAST_FONT_SIZE: f32 = 12.0;
const TRAY_TOAST_SIZE: (f64, f64) = (360.0, 48.0);

// ---------------------------------------------------------------------------
// User events
// ---------------------------------------------------------------------------

/// Events the winit loop reacts to: capture arrival, AccessKit activity, and
/// the native-picker results ([`AppEffect::OpenRvmDirPicker`] /
/// [`AppEffect::OpenPluginFilePicker`] / [`AppEffect::OpenModelFilePicker`]
/// answered off the frame tick).
#[derive(Debug)]
pub enum AppEvent {
    /// A captured frame is ready (the Capture Thread woke this loop).
    FrameReady,
    /// An `accesskit_winit` adapter event for the studio window.
    AccessKit(egui_winit::accesskit_winit::Event),
    /// The RVM weights directory picker closed (`None` = cancelled).
    RvmDirPicked(Option<PathBuf>),
    /// The `.onnx` model file picker closed (`None` = cancelled).
    ModelFilePicked {
        target: ModelPickerTarget,
        path: Option<PathBuf>,
    },
    /// The layer `file` param picker closed (`None` = cancelled).
    PluginFilePicked {
        instance_id: u64,
        param_name: String,
        path: Option<PathBuf>,
        dimensions: Option<(u32, u32)>,
    },
    /// Streaming event emitted by the guided system dependencies installer.
    SystemSetupEvent(SetupEvent),
    /// A Dependencies diagnosis finished on its worker; applied only when
    /// `generation` is still the latest (see [`DepsCheck`]).
    SystemDepsDiagnosed {
        generation: u64,
        report: greencam_io::SystemDepsReport,
    },
    /// Background GitHub release check completed.
    UpdateCheckFinished(crate::app::update_check::UpdateCheckResult),
    /// Background GIPHY search page fetch completed.
    GifSearchFinished {
        generation: u64,
        slug: String,
        kind: crate::app::giphy::GiphyKind,
        page: u8,
        result: Result<Vec<crate::app::giphy::GiphyItem>, crate::app::giphy::GiphyError>,
    },
    /// Background GIPHY preview thumbnail fetch + decode completed.
    GifThumbnailDecoded {
        id: String,
        decoded: Option<crate::app::giphy::DecodedThumbnail>,
        rate_limited: Option<Option<u64>>,
    },
    /// Background GIPHY GIF download completed for the selected sticker/layer.
    GifDownloaded {
        instance_id: u64,
        param_name: String,
        result: Result<(PathBuf, Option<(u32, u32)>), crate::app::giphy::GiphyError>,
    },
    /// Background listing of locally downloaded GIFs completed.
    GifDownloadedListLoaded(Vec<crate::app::giphy::DownloadedGif>),
    /// User clicked an action on the OS system tray / menu bar icon.
    Tray(greencam_io::shell::TrayEvent),
    /// User activated a native Studio menu-bar command.
    ShellCommand(greencam_io::shell::ShellCommand),
}

impl From<egui_winit::accesskit_winit::Event> for AppEvent {
    fn from(event: egui_winit::accesskit_winit::Event) -> Self {
        Self::AccessKit(event)
    }
}

// ---------------------------------------------------------------------------
// Run options / errors
// ---------------------------------------------------------------------------

/// Everything [`EguiAppRunner::run`] needs before the event loop starts.
pub struct RunOptions {
    /// `--mock`: open the built-in mock camera instead of a real device.
    pub mock: bool,
    /// Directories scanned for `.gcplug` plugin packages (sorted order).
    pub plugins_dirs: Vec<PathBuf>,
    /// Settings + Looks store (OS default or `--config-dir`).
    pub store: SettingsStore,
}

/// Irrecoverable run failure. Startup errors inside `resumed` cannot
/// propagate through the handler trait, so [`EguiAppRunner`] stashes them and
/// [`EguiAppRunner::run`] returns [`RunError::Startup`] after the loop ends.
#[derive(Debug)]
pub enum RunError {
    /// Startup failed inside the event loop (window/GPU/pipeline init).
    Startup(String),
    /// The winit event loop could not be built or ran.
    EventLoop(EventLoopError),
}

impl fmt::Display for RunError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Startup(msg) => write!(f, "startup failed: {msg}"),
            Self::EventLoop(err) => write!(f, "event loop failed: {err}"),
        }
    }
}

impl Error for RunError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Startup(_) => None,
            Self::EventLoop(err) => Some(err),
        }
    }
}

// ---------------------------------------------------------------------------
// Frontend → backend pass handoff
// ---------------------------------------------------------------------------

/// One tick's tessellated UI, stashed by [`EguiFrontend::run`] and drained by
/// [`EguiBackend::prepare_and_encode`] (both sides live on the winit main
/// thread; the mutex is contention-free bookkeeping, not a hot-path lock).
#[derive(Default)]
pub struct PassState {
    paint_jobs: Vec<ClippedPrimitive>,
    screen: Option<ScreenDescriptor>,
    /// Texture deltas awaiting application (F34): the frontend APPENDS every
    /// tick's delta and the backend applies them in order at the next
    /// successful prepare. Deltas survive acquisition failures (Timeout /
    /// Outdated / Occluded / Lost / Validation skip `prepare_and_encode`)
    /// instead of being overwritten by the next frontend pass.
    pending_deltas: Vec<TexturesDelta>,
}

/// The [`UiRendererBackend`] over [`EguiWgpu31Renderer`]: drains the shared
/// [`PassState`] and encodes it onto the acquired surface texture.
pub struct EguiBackend {
    renderer: EguiWgpu31Renderer,
    pass: Arc<Mutex<PassState>>,
    clear_color: wgpu::Color,
    /// One-shot guard: the frozen backend contract is infallible, so any
    /// `RendererError` is logged once instead of spamming every frame.
    error_logged: bool,
}

impl EguiBackend {
    #[must_use]
    pub fn new(renderer: EguiWgpu31Renderer, pass: Arc<Mutex<PassState>>) -> Self {
        Self {
            renderer,
            pass,
            clear_color: clear_color(),
            error_logged: false,
        }
    }

    /// Update the swapchain clear color (transparent when translucent
    /// vibrancy compositing is active, opaque `bg_window` otherwise).
    pub fn set_clear_color(&mut self, color: wgpu::Color) {
        self.clear_color = color;
    }

    /// One-shot guard: the frozen backend contract is infallible, so any
    /// `RendererError` is logged once instead of spamming every frame.
    fn log_render_error(
        &mut self,
        result: Result<(), crate::frontend::egui::renderer::RendererError>,
    ) {
        if result.is_err() && !self.error_logged {
            self.error_logged = true;
            greencam_core::gc_error!(
                greencam_core::LogChannel::Ui,
                "egui backend encode error (UI may be stale)"
            );
        }
    }
}

impl UiRendererBackend for EguiBackend {
    fn bind_external_texture(&mut self, slot: PreviewSlot, view: &wgpu::TextureView) {
        self.renderer.bind_external_texture(slot, view);
    }

    fn prepare_and_encode(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
    ) {
        let (paint_jobs, screen, pending_deltas) = {
            let mut st = self.pass.lock().expect("pass state mutex poisoned");
            (
                std::mem::take(&mut st.paint_jobs),
                st.screen,
                std::mem::take(&mut st.pending_deltas),
            )
        };
        let Some(screen) = screen else {
            // No UI pass ran this tick (frontend declined) — encode nothing.
            return;
        };
        // F34: apply every queued delta in order (they survived ticks whose
        // acquisition failed). Stop encoding after a failed prepare: the GPU
        // texture state is out of sync, and encoding against it would tear.
        for delta in &pending_deltas {
            let result = self.renderer.prepare(delta);
            if result.is_err() {
                self.log_render_error(result);
                return;
            }
        }
        let encoded = self
            .renderer
            .encode(encoder, target, &paint_jobs, &screen, self.clear_color);
        self.log_render_error(encoded);
    }

    fn rebuild_on_device_lost(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        surface_format: wgpu::TextureFormat,
    ) {
        self.renderer
            .rebuild_on_device_lost(device, queue, surface_format);
    }
}

/// Convert an `egui::Color32` to a `wgpu::Color` for swapchain clears.
fn wgpu_color_from_color32(c: egui::Color32) -> wgpu::Color {
    wgpu::Color {
        r: f64::from(c.r()) / 255.0,
        g: f64::from(c.g()) / 255.0,
        b: f64::from(c.b()) / 255.0,
        a: f64::from(c.a()) / 255.0,
    }
}

/// Resolve the user's [`AppearanceMode`] preference against the OS polarity.
fn resolve_is_dark(
    mode: crate::app::AppearanceMode,
    os: greencam_io::shell::SystemAppearance,
) -> bool {
    match mode {
        crate::app::AppearanceMode::System => {
            matches!(os, greencam_io::shell::SystemAppearance::Dark)
        }
        crate::app::AppearanceMode::Light => false,
        crate::app::AppearanceMode::Dark => true,
    }
}

/// Viewport clear color: the Studio Dark viewport background (theme token),
/// shown behind the preview quad until the first frame lands.
fn clear_color() -> wgpu::Color {
    wgpu_color_from_color32(theme::BG_VIEWPORT)
}

// ---------------------------------------------------------------------------
// EguiFrontend
// ---------------------------------------------------------------------------

/// Per-tick context the studio hands the frontend before [`UiFrontend::run`]
/// (state the shell cannot derive from `UiViewModel` + `&AppController` alone).
pub struct TickContext {
    sink_state: SinkState,
    preview_slot: PreviewSlot,
    capture_dims: (u32, u32),
    cadence: PreviewCadence,
    present_fps: f32,
    frame_ms: f32,
    preview_drops: u64,
    fps_sheds: u64,
    first_frame: bool,
}

/// One rendered frame's production diagnostics (finding F14): real engine
/// state + UI measurements. Owned by [`Studio`] with reused buffers, so the
/// steady-state tick never allocates; copied into the frontend/shell per
/// arrival tick (the layer vec moves by reference, the capture summary string
/// is rebuilt only when the capture signature changes).
#[derive(Default)]
pub struct FrameDiag {
    /// Total active frame time for this frame — the render tick's CPU wall
    /// time. `greencam-gpu` exposes no per-stage samples to the UI thread,
    /// so this wall time is the honest total-active input to the system gate.
    pub total_active_ns: u32,
    /// UI-thread CPU delta for the PREVIOUS tick (view-model build + egui
    /// pass + tessellation, `05` §9); `None` until the first UI pass
    /// completes. One tick behind by design: the gate input (`total_active`)
    /// must land in the SAME pass's fold, the UI delta cannot.
    pub ui_cpu_delta_ns: Option<u32>,
    /// GPU time not attributable to a layer (GPU-timestamp mode only).
    pub unattributed_gpu_ns: u32,
    /// M7: Tier-2 `Control` (`wasmi`) stage duration (ns) for this frame.
    pub control_ns: u32,
    /// Per-layer GPU timing samples (GPU-timestamp mode only).
    pub layers: Vec<LayerCostSample>,
    /// `true` when layer timings come from GPU timestamp queries.
    pub timing_source_gpu: bool,
    /// Pipeline cache occupancy (entry count); `None` while the compositor
    /// is transiently absent.
    pub cache_used: Option<u32>,
    /// Pipeline cache cap (`GpuLimits::max_pipelines`).
    pub cache_total: Option<u32>,
    /// Texture VRAM in use (decoded asset bytes, MiB).
    pub vram_used_mib: Option<f32>,
    /// The process texture budget (`GpuLimits::max_texture_bytes_process`).
    pub vram_total_mib: Option<f32>,
    /// Capture summary cell (`"1080p60 YUYV"` shape), cached by the studio.
    pub capture_summary: Option<String>,
    /// `(width, height, fps, mjpg)` signature `capture_summary` was built
    /// from — the frontend rebuilds the string only when this changes.
    pub capture_key: (u32, u32, u32, bool),
    /// Latched asset VRAM budget overrun (diagnostics strip cell).
    pub asset_budget_exceeded: bool,
}

/// Engine-state cells for the diagnostics strip (finding F14), owned by
/// [`EguiFrontend`] and refreshed each arrival tick by
/// [`EguiFrontend::record_frame_diagnostics`]. The capture summary string is
/// rebuilt only when `capture_key` changes — no per-tick String allocation.
#[derive(Default)]
struct DiagCells {
    capture_key: (u32, u32, u32, bool),
    capture_summary: Option<String>,
    vram_used_mib: Option<f32>,
    vram_total_mib: Option<f32>,
    timestamp_source_gpu: bool,
    pipeline_cache_used: Option<u32>,
    pipeline_cache_total: Option<u32>,
    asset_budget_exceeded: bool,
}

/// The replaceable egui frontend (spec §6.6, plan Task 8b): owns the egui
/// context + egui-winit state, the [`StudioShell`], the plugin manifests, and
/// the [`AppController`] itself. The controller is owned (not shared): it
/// embeds a `Box<dyn PipelinePort>` with no `Send`/`Sync` bound, so it cannot
/// live in an `Arc<Mutex<..>>`; the studio reaches it only through
/// [`Self::with_controller`], strictly between frontend passes (never nested
/// inside [`UiFrontend::run`]).
pub struct EguiFrontend {
    ctx: egui::Context,
    winit: Option<egui_winit::State>,
    controller: AppController,
    window: Option<Arc<Window>>,
    shell: StudioShell,
    manifests: Vec<PluginManifest>,
    pass: Arc<Mutex<PassState>>,
    /// Effects the shell dispatch produced this tick; the studio drains them.
    pending_effects: Vec<AppEffect>,
    /// Platform output (AccessKit/clipboard/cursor) the studio finishes.
    pending_platform_output: Option<egui::PlatformOutput>,
    tick: TickContext,
    /// Persistent shell data (F38): the enumeration-backed fields
    /// (cameras/sinks/vcam helper) are rewritten ONLY when the re-probe
    /// invalidates them ([`Self::set_enumeration`]); [`refresh_shell_data`]
    /// updates the per-pass fields in place — no enumeration clone and no
    /// capture-ladder rebuild per pass.
    shell_data: ShellData,
    /// Engine-state diagnostics cells (finding F14), refreshed each arrival
    /// tick by [`Self::record_frame_diagnostics`].
    diag_cells: DiagCells,
}

impl EguiFrontend {
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        ctx: egui::Context,
        winit: egui_winit::State,
        controller: AppController,
        window: Arc<Window>,
        manifests: Vec<PluginManifest>,
        pass: Arc<Mutex<PassState>>,
        platform: HostPlatform,
        vcam_helper: bool,
    ) -> Self {
        Self {
            ctx,
            winit: Some(winit),
            controller,
            window: Some(window),
            shell: StudioShell::new(),
            manifests,
            pass,
            pending_effects: Vec::new(),
            pending_platform_output: None,
            tick: TickContext::default(),
            shell_data: ShellData {
                cameras: Vec::new(),
                capture_modes: capture_mode_ladder(),
                sinks: Vec::new(),
                platform,
                vcam_helper_available: vcam_helper,
                camera_state: None,
                sink_state: SinkState::Ready,
                virtual_camera_live: false,
                preview: None,
                camera_selected: false,
                capture_dims: TickContext::default().capture_dims,
                negotiated_codec: None,
                cadence: CadencePill::Idle,
                now_ms: 0,
                diag_data: DiagnosticsBarData::default(),
            },
            diag_cells: DiagCells::default(),
        }
    }

    /// Feed winit window events to egui-winit; returns `true` when egui wants
    /// a repaint (the studio then requests one).
    pub fn on_window_event(&mut self, window: &Window, event: &WindowEvent) -> bool {
        self.winit
            .as_mut()
            .is_some_and(|winit| winit.on_window_event(window, event).repaint)
    }

    /// Release the window and its `egui_winit::State` (including AccessKit
    /// adapter) so the OS window can be destroyed while hidden to tray on
    /// Wayland.
    pub fn detach_window(&mut self) {
        self.winit = None;
        self.window = None;
        self.pending_platform_output = None;
    }

    /// Bind a freshly created window and `egui_winit::State` when restoring
    /// from the tray on Wayland.
    pub fn attach_window(&mut self, window: Arc<Window>, winit: egui_winit::State) {
        self.window = Some(window);
        self.winit = Some(winit);
    }

    /// Borrow the owned [`AppController`] for off-pass studio operations
    /// (frame boundary, view model, picker feedback, dirty check). Callers
    /// must not nest this inside a running [`UiFrontend::run`] pass.
    pub fn with_controller<R>(&mut self, f: impl FnOnce(&mut AppController) -> R) -> R {
        f(&mut self.controller)
    }

    /// Replace the cached manifest list and synchronize [`AppController`]'s
    /// manifest map (unregistering removed plugins and registering new or
    /// upgraded manifests).
    pub fn sync_manifests(&mut self, manifests: Vec<PluginManifest>) {
        let next_ids: std::collections::BTreeSet<&str> =
            manifests.iter().map(|m| m.id.as_str()).collect();
        for old in &self.manifests {
            if !next_ids.contains(old.id.as_str()) {
                self.controller.unregister_manifest(&old.id);
            }
        }
        for manifest in &manifests {
            self.controller.register_manifest(manifest.clone());
        }
        self.manifests = manifests;
    }

    /// An AccessKit `ActionRequest` for this window.
    pub fn on_accesskit_action(&mut self, request: egui::accesskit::ActionRequest) {
        if let Some(winit) = self.winit.as_mut() {
            winit.on_accesskit_action_request(request);
        }
    }

    /// Raise the unsaved-Look quit modal (winit `CloseRequested` on dirty).
    pub fn request_close(&mut self) {
        self.shell.request_close();
    }

    /// Drain the shell's re-probe request (`CheckAgain` / focus regain).
    pub fn take_reprobe(&mut self) -> bool {
        self.shell.take_reprobe()
    }

    /// Drain the shell's one-shot window re-lock request (VL / Task 2).
    pub fn take_window_lock(&mut self) -> Option<WindowFitRequest> {
        self.shell.take_window_lock()
    }

    /// Read the current shell geometry with the controller's fresh preferences.
    /// The winit loop combines this with LIVE window and monitor facts. Before
    /// the first shell pass T2 has no `last_layout`; use the initial tier chrome
    /// so the first-map `Resized` can still lock the initial default window.
    pub fn window_lock_geometry(&self) -> Option<WindowFitRequest> {
        if let Some(req) = self.shell.current_window_fit(&self.controller) {
            return Some(req);
        }
        let window = self.window.as_ref()?;
        let prefs = self.controller.prefs();
        let logical_width =
            window.inner_size().width as f32 / (window.scale_factor() as f32 * prefs.ui_scale);
        Some(initial_window_lock_geometry(prefs, logical_width))
    }

    /// Arm the non-blocking "fit limited" explanation toast (UX-09 / Task 12:
    /// the work-area clamp or the WM outcome made an exact fit impossible).
    pub fn arm_window_fit_explained(&mut self) {
        self.shell.arm_window_fit_explained()
    }

    /// Show a non-blocking toast reporting the system dependencies helper status.
    pub fn set_setup_notice(&mut self, message: String) {
        self.shell.set_setup_notice(message);
    }

    /// Show (or clear) the inline update-available banner beneath the Top I/O Bar.
    pub fn set_available_update(
        &mut self,
        update: Option<crate::app::update_check::AvailableUpdate>,
    ) {
        self.shell.set_available_update(update);
    }

    /// Open the guided System Dependencies Setup modal with a fresh diagnosis snapshot.
    pub fn open_system_setup(&mut self, report: greencam_io::SystemDepsReport) {
        self.shell.open_system_setup(report);
    }

    /// Refresh diagnosis inside the setup modal.
    pub fn update_system_setup_report(&mut self, report: greencam_io::SystemDepsReport) {
        self.shell.update_system_setup_report(report);
    }

    /// Mark an install run as started in the setup modal.
    pub fn begin_system_setup_run(&mut self) {
        self.shell.begin_system_setup_run();
    }

    /// Apply one streaming [`SetupEvent`] to the setup modal.
    pub fn apply_system_setup_event(&mut self, event: SetupEvent) {
        self.shell.apply_system_setup_event(event);
    }

    /// Drain a queued setup start request from the modal.
    pub fn take_setup_start(&mut self) -> Option<String> {
        self.shell.take_setup_start()
    }

    /// Drain a queued setup reprobe request from the modal.
    pub fn take_setup_reprobe(&mut self) -> bool {
        self.shell.take_setup_reprobe()
    }

    /// Drain queued GIPHY search, thumbnail, and download requests.
    pub fn take_gif_requests(&mut self) -> Vec<crate::frontend::egui::panels::GifShellRequest> {
        self.shell.take_gif_requests()
    }

    /// Deliver one GIPHY search page result to the GIF search modal.
    pub fn apply_gif_search_result(
        &mut self,
        generation: u64,
        page: u8,
        result: Result<Vec<crate::app::giphy::GiphyItem>, String>,
    ) {
        self.shell
            .gif_search_modal
            .apply_search_result(generation, page, result);
    }

    /// Upload a decoded GIPHY thumbnail into the GIF search modal texture cache.
    pub fn apply_gif_thumbnail(
        &mut self,
        id: String,
        decoded: Option<crate::app::giphy::DecodedThumbnail>,
    ) {
        self.shell
            .gif_search_modal
            .apply_thumbnail(&self.ctx, id, decoded);
    }

    /// Deliver completion status for a clicked GIPHY GIF download.
    pub fn apply_gif_download_result(&mut self, result: Result<(), String>) {
        self.shell.gif_search_modal.apply_download_result(result);
    }

    /// Deliver the refreshed list of locally downloaded GIFs to the modal.
    pub fn apply_downloaded_gifs(&mut self, items: Vec<crate::app::giphy::DownloadedGif>) {
        self.shell.gif_search_modal.apply_downloaded_list(items);
    }

    /// Drain the effects the shell dispatch produced this tick.
    pub fn take_effects(&mut self) -> Vec<AppEffect> {
        std::mem::take(&mut self.pending_effects)
    }

    /// Finding F14: feed one rendered frame's REAL engine diagnostics into
    /// the shell's aggregator (record → fold → gate) and refresh the strip's
    /// engine-state cells. The studio calls this on arrival ticks BEFORE the
    /// UI pass, so this frame's total-active sample lands in this pass's
    /// fold (the gate never evaluates a stale window after a real frame).
    pub fn record_frame_diagnostics(&mut self, diag: &FrameDiag) {
        let source = if diag.timing_source_gpu {
            TimingSourceKind::GpuTimestampQuery
        } else {
            TimingSourceKind::CpuWallClockFallback
        };
        self.shell.record_frame_totals(FrameTotals {
            total_active_ns: diag.total_active_ns,
            ui_cpu_delta_ns: diag.ui_cpu_delta_ns,
            unattributed_gpu_ns: diag.unattributed_gpu_ns,
            layers: &diag.layers,
            timing_source: source,
        });
        if diag.control_ns > 0 {
            self.controller.record_control_stage(diag.control_ns);
        }
        // Finding 15: the running Measure Δ measurement consumes this
        // frame's REAL total-active time — BaselineComplete re-enables the
        // layer, Complete restores the pre-measurement state.
        self.controller.measure_delta_record(diag.total_active_ns);
        // Capture summary: rebuilt only when the capture signature changes
        // (no per-tick String allocation in steady state).
        if diag.capture_key != self.diag_cells.capture_key {
            self.diag_cells.capture_key = diag.capture_key;
            self.diag_cells.capture_summary = diag.capture_summary.clone();
        }
        self.diag_cells.vram_used_mib = diag.vram_used_mib;
        self.diag_cells.vram_total_mib = diag.vram_total_mib;
        self.diag_cells.timestamp_source_gpu = diag.timing_source_gpu;
        self.diag_cells.pipeline_cache_used = diag.cache_used;
        self.diag_cells.pipeline_cache_total = diag.cache_total;
        self.diag_cells.asset_budget_exceeded = diag.asset_budget_exceeded;
    }

    /// Finding F14: the shell's last folded gate evaluation — the studio
    /// feeds its p95/budget to [`PreviewCadenceGovernor::note_gate_sample`]
    /// so over-budget frames shed 60→30. `None` until the first fold.
    #[must_use]
    pub fn folded_gate(&self) -> Option<GateEvaluation> {
        self.shell.last_gate()
    }

    /// Set this tick's context (studio → frontend, before [`Self::run`]).
    pub fn set_tick_context(&mut self, tick: TickContext) {
        self.tick = tick;
    }

    /// Refresh the device/sink enumeration (studio re-probe path). F38: this
    /// is the ONLY write path for the enumeration fields — the per-pass
    /// refresh never clones them. Returns whether anything actually changed
    /// (F39): the re-probe path requests a repaint only on a real change, so
    /// an idle window does not repaint every [`REPROBE_INTERVAL`] but a
    /// hot-plugged device still reaches the screen.
    pub fn set_enumeration(
        &mut self,
        cameras: Vec<CameraOption>,
        sinks: Vec<SinkOption>,
        vcam_helper: bool,
    ) -> bool {
        let changed = enumeration_changed(
            &self.shell_data.cameras,
            &self.shell_data.sinks,
            self.shell_data.vcam_helper_available,
            &cameras,
            &sinks,
            vcam_helper,
        );
        self.shell_data.cameras = cameras;
        self.shell_data.sinks = sinks;
        self.shell_data.vcam_helper_available = vcam_helper;
        changed
    }

    /// Apply the platform output (AccessKit tree, clipboard, cursor icon) —
    /// called by the studio after [`Self::run`] with the live event loop.
    pub fn finish_platform_output(&mut self, window: &Window, event_loop: &ActiveEventLoop) {
        if let (Some(winit), Some(output)) =
            (self.winit.as_mut(), self.pending_platform_output.take())
        {
            winit.handle_platform_output_with_event_loop(window, event_loop, output);
        }
    }
}

/// Refresh the per-pass fields of the persistent [`ShellData`] (F38). The
/// enumeration-backed fields (cameras/sinks/vcam helper) are NOT touched
/// here — they change only on re-probe invalidation
/// ([`EguiFrontend::set_enumeration`]) — and the capture-mode ladder is
/// built once at construction, so a pass clones nothing and rebuilds no
/// enumeration. `camera_selected` is the pref the shell derives per pass;
/// `active_sink` is the pipeline's REAL live identity (finding 12) — liveness
/// is never inferred from a preference plus a `Ready` state (a fresh session
/// is inactive but Ready).
/// F39: compare two enumerations by identity (device/sink id) and display
/// label — a re-probe that produced the same list changed nothing, so no
/// repaint is needed. `CameraOption`/`SinkOption` live in `panels/**`
/// (frozen, no `PartialEq`), hence the field-wise compare here.
fn enumeration_changed(
    old_cameras: &[CameraOption],
    old_sinks: &[SinkOption],
    old_vcam: bool,
    new_cameras: &[CameraOption],
    new_sinks: &[SinkOption],
    new_vcam: bool,
) -> bool {
    if old_vcam != new_vcam {
        return true;
    }
    let cameras_same = old_cameras.len() == new_cameras.len()
        && old_cameras
            .iter()
            .zip(new_cameras)
            .all(|(x, y)| x.id == y.id && x.name == y.name);
    let sinks_same = old_sinks.len() == new_sinks.len()
        && old_sinks
            .iter()
            .zip(new_sinks)
            .all(|(x, y)| x.id == y.id && x.name == y.name);
    !(cameras_same && sinks_same)
}

// The shell-data refresh carries the per-pass state bundle (enumeration,
// liveness, negotiated codec, cadence, diagnostics cells) — same shape as
// `StudioShell::run`, which also carries the allow.
#[allow(clippy::too_many_arguments)]
fn refresh_shell_data(
    data: &mut ShellData,
    camera_selected: bool,
    active_sink: Option<&ActiveSink>,
    negotiated_codec: Option<RawCaptureFormat>,
    compare_hold: bool,
    tick: &TickContext,
    cells: &DiagCells,
    input: FrameInput,
) {
    data.sink_state = tick.sink_state.clone();
    // Finding 12: the live indicator follows the REAL active sink identity —
    // a virtual-camera primary that is actually started and Ready — never a
    // preference plus a bare `Ready` state.
    data.virtual_camera_live = active_sink.is_some_and(|sink| sink.kind == SinkKind::VirtualCamera);
    // Finding 17: the negotiated-mode row follows the codec the device
    // ACTUALLY negotiated — never the requested one.
    data.negotiated_codec = negotiated_codec;
    // Finding 35: Compare holds the well on the CameraBase slot (the raw
    // capture before compositing); otherwise the well follows the engine's
    // reported composite target (ping-pong A/B).
    let well_slot = if compare_hold {
        PreviewSlot::CameraBase
    } else {
        tick.preview_slot
    };
    // Finding 8: preview visibility follows ACTUAL capture state — a frame
    // has rendered — not whether a camera id is persisted. Default and
    // `--mock` open capture with `camera_id = None`, so gating on
    // `camera_selected` hid a live preview.
    data.preview = tick.first_frame.then(|| ViewportPreview {
        texture_id: preview_texture_id(well_slot),
        width: tick.capture_dims.0,
        height: tick.capture_dims.1,
    });
    data.camera_selected = camera_selected;
    data.capture_dims = tick.capture_dims;
    data.cadence = cadence_pill(tick);
    data.now_ms = input.now_ms;
    // Finding F14: engine-state cells from the REAL RenderEngine (refreshed
    // per arrival tick by `record_frame_diagnostics`). Field-wise update —
    // the capture summary string is copied only when it changed, so the
    // steady-state tick performs no String allocation here.
    if cells.capture_summary != data.diag_data.capture_summary {
        data.diag_data.capture_summary = cells.capture_summary.clone();
    }
    data.diag_data.vram_used_mib = cells.vram_used_mib;
    data.diag_data.vram_total_mib = cells.vram_total_mib;
    data.diag_data.timestamp_source_gpu = cells.timestamp_source_gpu;
    data.diag_data.pipeline_cache_used = cells.pipeline_cache_used;
    data.diag_data.pipeline_cache_total = cells.pipeline_cache_total;
    data.diag_data.asset_budget_exceeded = cells.asset_budget_exceeded;
    data.diag_data.preview_drops = Some(tick.preview_drops);
    data.diag_data.fps_sheds = Some(tick.fps_sheds);
}

impl Default for TickContext {
    fn default() -> Self {
        Self {
            sink_state: SinkState::Ready,
            preview_slot: PreviewSlot::TargetA,
            capture_dims: (1920, 1080),
            cadence: PreviewCadence::Hz60,
            present_fps: 0.0,
            frame_ms: 0.0,
            preview_drops: 0,
            fps_sheds: 0,
            first_frame: false,
        }
    }
}

impl UiFrontend for EguiFrontend {
    fn run(
        &mut self,
        vm: &UiViewModel,
        strings: &StringTable,
        input: FrameInput,
    ) -> (Vec<UiCommand>, PaintOutput) {
        let (Some(window), Some(winit)) = (self.window.as_ref(), self.winit.as_mut()) else {
            return (Vec::new(), PaintOutput { painted: false });
        };
        let raw_input = winit.take_egui_input(window);
        // F38: refresh the persistent shell data in place (disjoint field
        // borrows); the enumeration fields are rewritten only on re-probe
        // invalidation, never cloned per pass.
        let camera_selected = self.controller.prefs().camera_id.is_some();
        refresh_shell_data(
            &mut self.shell_data,
            camera_selected,
            self.controller.active_sink(),
            self.controller.negotiated_codec(),
            self.shell.compare_hold,
            &self.tick,
            &self.diag_cells,
            input,
        );
        let mut pass = ShellPass::default();

        // Render phase: the shell paints the whole studio into the root
        // viewport and collects intents/actions/commands into `pass`.
        let ctx = self.ctx.clone();
        let output = ctx.run_ui(raw_input, |ui| {
            self.shell.run(
                ui,
                &self.controller,
                vm,
                strings,
                &self.shell_data,
                &self.manifests,
                &mut pass,
            );
        });
        let dirty = self.controller.is_dirty();

        // Dispatch phase: apply the collected pass to the controller and
        // collect the effects the studio executes off the render.
        let effects = self.shell.dispatch(&mut self.controller, &mut pass);
        self.pending_effects.extend(effects);

        // AccessKit root label: the app title (dirty → verbatim spec string).
        let mut output = output;
        if let Some(mut update) = output.platform_output.accesskit_update.take() {
            let root = egui::accesskit_root_id().accesskit_id();
            for (id, node) in &mut update.nodes {
                if *id == root {
                    node.set_label(if dirty { A11Y_TITLE_DIRTY } else { TITLE_CLEAN });
                    break;
                }
            }
            output.platform_output.accesskit_update = Some(update);
        }
        self.pending_platform_output = Some(output.platform_output);

        // Tessellate + hand off to the backend over the shared pass state.
        let paint_jobs = self.ctx.tessellate(output.shapes, output.pixels_per_point);
        let size = self
            .window
            .as_ref()
            .map_or(winit::dpi::PhysicalSize::new(0, 0), |w| w.inner_size());
        let screen = ScreenDescriptor {
            size_in_pixels: [size.width, size.height],
            pixels_per_point: output.pixels_per_point,
        };
        let mut st = self.pass.lock().expect("pass state mutex poisoned");
        st.paint_jobs = paint_jobs;
        st.screen = Some(screen);
        // F34: append, never overwrite — an unapplied delta from a tick whose
        // acquisition failed must survive until the next successful prepare.
        st.pending_deltas.push(output.textures_delta);

        // Commands were applied inside `dispatch`; nothing flows back.
        (Vec::new(), PaintOutput { painted: true })
    }
}

/// The selectable capture-mode ladder (ui-ux §4.1: 1080p60 Raw YUYV vs
/// 1080p30 MJPG family). These are [`PanelIntent::SetCaptureMode`]s the shell
/// translates into device prefs + a capture reconfigure (no frozen `UiCommand`
/// exists for them).
fn capture_mode_ladder() -> Vec<CaptureModeOption> {
    [(60, false), (30, false), (60, true), (30, true)]
        .into_iter()
        .map(|(fps, mjpg)| CaptureModeOption { fps, mjpg })
        .collect()
}

/// Map the governor cadence + measured present rate onto the viewport pill.
fn cadence_pill(tick: &TickContext) -> CadencePill {
    match tick.cadence {
        PreviewCadence::Hz1 => CadencePill::Idle,
        PreviewCadence::Hz30 => CadencePill::Shed { fps: 30 },
        PreviewCadence::Hz60 => CadencePill::Live {
            fps: tick.present_fps,
            frame_ms: tick.frame_ms,
        },
    }
}

// ---------------------------------------------------------------------------
// EguiAppRunner (winit event loop)
// ---------------------------------------------------------------------------

/// The windowed shell: owns the run options until `resumed` builds the
/// [`Studio`], then delegates every loop event to it.
pub struct EguiAppRunner {
    opts: Option<RunOptions>,
    studio: Option<Box<Studio>>,
    startup_error: Option<String>,
    /// Created before `run_app` (winit 0.30 exposes `create_proxy` only on
    /// `EventLoop`, not `ActiveEventLoop`).
    proxy: Option<EventLoopProxy<AppEvent>>,
}

/// The fully-wired windowed application (created in `resumed`, owned by
/// [`EguiAppRunner`]). Drives the frame tick in `about_to_wait`, mirroring
/// [`crate::surface::AppRuntime::tick`].
#[allow(clippy::struct_excessive_bools)]
struct Studio {
    start: Instant,
    /// Main Studio window (`None` while hidden to tray on backends where
    /// `winit::Window::set_visible(false)` is a no-op, such as Wayland).
    window: Option<Arc<Window>>,
    /// Logical window size remembered before destroying the window on Wayland
    /// hide-to-tray so `[Show]` reopens at the same size and `[Exit]` preserves it.
    hidden_window_size: Option<[u32; 2]>,
    proxy: EventLoopProxy<AppEvent>,
    port: PortHandle<PipelineSession>,
    presenter: PreviewPresenter,
    preview_window: Option<PreviewWindow>,
    backend: EguiBackend,
    frontend: EguiFrontend,
    governor: PreviewCadenceGovernor,
    ctx: egui::Context,
    // Tick bookkeeping.
    frame_ready: bool,
    needs_first_paint: bool,
    popup_repaint: bool,
    popup_retry_used: bool,
    /// Engine recovery is pending until a fresh render installs all preview
    /// views and both presenters have been rebound.
    tdr_pending: bool,
    focused: bool,
    occluded: bool,
    /// `true` while the main Studio window is hidden to the OS tray / menu bar
    /// (the virtual-camera pipeline keeps running; main UI presents are skipped).
    hidden_to_tray: bool,
    /// Active OS tray / menu bar handle (`None` when the host has no tray).
    tray: Option<greencam_io::shell::TrayHandle>,
    /// Last OS accessibility display flags applied to the theme/chrome.
    a11y: greencam_io::shell::SystemAccessibility,
    /// Last native chrome metrics returned by `apply_window_chrome`.
    chrome_metrics: greencam_io::shell::WindowChromeMetrics,
    /// Last `AppearanceMode` preference applied to theme/chrome.
    last_appearance_mode: crate::app::AppearanceMode,
    /// Last tray menu snapshot sent to `TrayHandle::update_state`.
    last_tray_state: Option<greencam_io::shell::TrayQuickState>,
    /// Transient floating notice shown for tray actions (hide-to-tray / camera busy).
    tray_toast: Option<TrayToast>,
    /// Whether the app was launched with `--mock` (used when re-enabling camera from tray).
    mock: bool,
    /// Whether the camera + processing pipeline is currently enabled (`false` after tray Turn off).
    camera_enabled: bool,
    /// `true` while a tray "Turn on camera" reopen request is in flight.
    camera_turn_on_pending: bool,
    /// Friendly name of the camera being turned on (for the busy toast message).
    pending_camera_name: Option<String>,
    /// Virtual-camera sink paused when turning the camera off from the tray.
    paused_output_sink: Option<String>,
    next_probe: Instant,
    last_sink_state: SinkState,
    preview_slot: PreviewSlot,
    capture_dims: (u32, u32),
    /// VL (Task 3): physical target and imprecision of the last deferred
    /// window-lock request.
    pending_lock_target: Option<(u32, u32, bool)>,
    first_frame: bool,
    last_render_ms: f32,
    /// Finding F14: per-frame production diagnostics (reused buffers — the
    /// steady-state tick never allocates here).
    diag: FrameDiag,
    /// Cached capture-summary cell + the signature it was built from.
    capture_summary: Option<String>,
    capture_summary_key: (u32, u32, u32, bool),
    present_count: u32,
    present_fps: f32,
    fps_window_start: Instant,
    tdr_reported: bool,
    setup_in_flight: bool,
    /// Off-thread `diagnose_system_deps` state for the Dependencies modal.
    deps_check: DepsCheck,
    /// Client-side pacing and rate-limit cooldown state for GIPHY requests.
    giphy_limiter: crate::app::giphy::GiphyRateLimiter,
    /// In-memory session cache for parsed GIPHY search pages.
    giphy_cache: crate::app::giphy::GiphySearchCache,
    /// Last `PluginManagerView::revision` synchronized into `EguiFrontend.manifests`.
    last_plugin_revision: u64,
    /// Last polled companion pairing/streaming state for auto-hide and orientation transitions.
    last_companion_state: Option<CompanionSessionState>,
    /// Last companion-requested output resolution synced one-way into controller prefs.
    last_companion_resolution: Option<u32>,
    /// True after sending a portrait `OutputCmd::Start` to a virtual camera sink.
    portrait_vcam_start_pending: bool,
    /// Last observed virtual-camera liveness for portrait rejection fallback.
    last_vcam_live: bool,
    /// Finding 11: the deadline of the pending egui repaint, as ns since
    /// [`Self::start`] (0 = none). Written by the repaint callback, read by
    /// [`Self::set_wait_until`] so a delayed repaint request is honored
    /// instead of collapsed to "now".
    repaint_deadline_ns: Arc<AtomicU64>,
}

impl EguiAppRunner {
    /// Build the event loop and run it. Startup errors inside `resumed` are
    /// stashed and returned as [`RunError::Startup`] after the loop ends.
    pub fn run(opts: RunOptions) -> Result<(), RunError> {
        let mut builder = EventLoop::<AppEvent>::with_user_event();
        greencam_io::shell::configure_event_loop(&mut builder);
        let event_loop = builder.build().map_err(RunError::EventLoop)?;
        let proxy = event_loop.create_proxy();
        let mut runner = Self {
            opts: Some(opts),
            studio: None,
            startup_error: None,
            proxy: Some(proxy),
        };
        event_loop
            .run_app(&mut runner)
            .map_err(RunError::EventLoop)?;
        match runner.startup_error {
            Some(err) => Err(RunError::Startup(err)),
            None => Ok(()),
        }
    }
}

impl ApplicationHandler<AppEvent> for EguiAppRunner {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        let (Some(opts), Some(proxy)) = (self.opts.take(), self.proxy.take()) else {
            return;
        };
        // Once (`opts` is taken above), before startup so Cmd+Q works while it
        // runs: Quit -> `CloseRequested` -> unsaved-Look check (M8 spec §6.3).
        let menu_proxy = proxy.clone();
        greencam_io::shell::install_studio_menus("GreenCam OSS", move |cmd| {
            let _ = menu_proxy.send_event(AppEvent::ShellCommand(cmd));
        });
        match Studio::startup(opts, event_loop, proxy) {
            Ok(studio) => self.studio = Some(studio),
            Err(err) => {
                // Surface through `run`'s `Err` so the CLI exits nonzero.
                self.startup_error = Some(err);
                event_loop.exit();
            }
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        if let Some(studio) = self.studio.as_mut() {
            studio.window_event(event_loop, window_id, event);
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: AppEvent) {
        if let Some(studio) = self.studio.as_mut() {
            studio.user_event(event_loop, event);
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if let Some(studio) = self.studio.as_mut() {
            studio.about_to_wait(event_loop);
        }
    }
}

/// UI-2: the saved inner size is in logical points, so a window saved on a
/// Retina display opens at the same points on a scale-1 display. Usable only
/// when both dimensions are nonzero.
fn saved_initial_size(prefs: &DeviceViewPrefs) -> Option<winit::dpi::LogicalSize<f64>> {
    match prefs.window_size {
        Some([width, height]) if width > 0 && height > 0 => Some(winit::dpi::LogicalSize::new(
            f64::from(width),
            f64::from(height),
        )),
        _ => None,
    }
}

/// UI-2: the startup inner size. A saved size is clamped to the primary
/// monitor's logical size (an old physical Retina save read as points would
/// otherwise open doubled); `None` monitor means no clamp. No saved size
/// keeps the 1600x1000 default.
fn initial_window_size(
    saved: Option<winit::dpi::LogicalSize<f64>>,
    monitor: Option<winit::dpi::LogicalSize<f64>>,
) -> winit::dpi::LogicalSize<f64> {
    match (saved, monitor) {
        (Some(size), Some(screen)) => winit::dpi::LogicalSize::new(
            size.width.min(screen.width),
            size.height.min(screen.height),
        ),
        (Some(size), None) => size,
        (None, _) => winit::dpi::LogicalSize::new(1600.0, 1000.0),
    }
}

/// UI-2: convert the final physical inner size to whole logical points.
fn logical_window_size(physical: winit::dpi::PhysicalSize<u32>, scale: f64) -> [u32; 2] {
    let logical = physical.to_logical::<u32>(scale);
    [logical.width, logical.height]
}

/// Finish a normal exit, saving the logical size unless the window is
/// minimized or zero-sized. The exit is requested even when saving fails.
fn finish_exit_with_size_save(
    is_minimized: Option<bool>,
    size: [u32; 2],
    save: impl FnOnce([u32; 2]) -> Result<(), SettingsError>,
    exit: impl FnOnce(),
) -> Result<(), SettingsError> {
    let result = if is_minimized == Some(true) || size[0] == 0 || size[1] == 0 {
        Ok(())
    } else {
        save(size)
    };
    exit();
    result
}

/// Decodes the embedded 128×128 app icon once at startup for both the OS window
/// titlebar / taskbar and the system tray / menu bar icon.
fn load_app_icon() -> Option<(winit::window::Icon, greencam_io::shell::TrayIconData)> {
    const ICON_PNG: &[u8] = include_bytes!("../../../assets/icon-128x128.png");
    let source =
        greencam_gpu::texture::AssetSource::EncodedPngBytes(std::sync::Arc::from(ICON_PNG));
    let decoded =
        greencam_gpu::texture::decode_asset(&source, &greencam_gpu::limits::GpuLimits::default())
            .ok()?;
    let tray_icon = greencam_io::shell::TrayIconData {
        width: decoded.width,
        height: decoded.height,
        rgba: decoded.pixels.clone(),
        png_bytes: ICON_PNG,
    };
    let window_icon =
        winit::window::Icon::from_rgba(decoded.pixels, decoded.width, decoded.height).ok()?;
    Some((window_icon, tray_icon))
}

/// Decision when the user clicks the main Studio window's close button `[x]`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CloseDecision {
    HideToTray,
    PromptUnsaved,
    ExitNow,
}

fn decide_window_close(has_tray: bool, dirty: bool) -> CloseDecision {
    if has_tray {
        CloseDecision::HideToTray
    } else if dirty {
        CloseDecision::PromptUnsaved
    } else {
        CloseDecision::ExitNow
    }
}

/// Transient borderless notice shown centered on the primary monitor after
/// hiding the main Studio window to the system tray.
struct TrayToast {
    // Field order matters: drop `wgpu::Surface` (inside `presenter`) before `Arc<Window>`.
    presenter: PreviewPresenter,
    backend: EguiBackend,
    pass: Arc<Mutex<PassState>>,
    ctx: egui::Context,
    window: Arc<Window>,
    message: String,
    dismiss_at: Instant,
    needs_paint: bool,
}

impl TrayToast {
    fn create(
        event_loop: &ActiveEventLoop,
        instance: &wgpu::Instance,
        adapter: &wgpu::Adapter,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        message: &str,
        now: Instant,
    ) -> Result<Self, String> {
        let toast_size = tray_toast_size(message);
        let mut attrs = WindowAttributes::default()
            .with_title("GreenCam")
            .with_decorations(false)
            .with_resizable(false)
            .with_active(false)
            .with_window_level(WindowLevel::AlwaysOnTop)
            .with_inner_size(winit::dpi::LogicalSize::new(toast_size.0, toast_size.1))
            .with_visible(false);
        if let Some(monitor) = event_loop.primary_monitor() {
            let scale = monitor.scale_factor();
            let toast_px = (
                (toast_size.0 * scale).round().max(1.0) as u32,
                (toast_size.1 * scale).round().max(1.0) as u32,
            );
            let pos = monitor.position();
            let size = monitor.size();
            let (x, y) =
                centered_toast_position((pos.x, pos.y), (size.width, size.height), toast_px);
            attrs = attrs.with_position(winit::dpi::PhysicalPosition::new(x, y));
        }
        let window: Arc<Window> = Arc::new(
            event_loop
                .create_window(attrs)
                .map_err(|err| format!("tray toast window creation failed: {err}"))?,
        );
        let surface = instance
            .create_surface(Arc::clone(&window))
            .map_err(|err| format!("tray toast surface creation failed: {err}"))?;
        let caps = surface.get_capabilities(adapter);
        let size = window.inner_size();
        let mut presenter = PreviewPresenter::new(device.clone(), queue.clone(), None);
        presenter
            .attach_surface(
                Box::new(WgpuSurfaceApi::new(surface)),
                &caps,
                (size.width, size.height),
            )
            .map_err(|err| format!("tray toast surface configure failed: {err}"))?;
        let pass = Arc::new(Mutex::new(PassState::default()));
        let renderer = EguiWgpu31Renderer::new(device, queue, presenter.surface_format());
        let backend = EguiBackend::new(renderer, Arc::clone(&pass));
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        window.set_visible(true);
        let mut toast = Self {
            presenter,
            backend,
            pass,
            ctx,
            window,
            message: message.to_owned(),
            dismiss_at: now + TRAY_TOAST_DURATION,
            needs_paint: true,
        };
        toast.present();
        Ok(toast)
    }

    fn present(&mut self) {
        let size = self.window.inner_size();
        if size.width == 0 || size.height == 0 {
            self.needs_paint = true;
            return;
        }
        let ppp = (self.window.scale_factor() as f32).max(0.5);
        let mut raw_input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(size.width as f32 / ppp, size.height as f32 / ppp),
            )),
            ..Default::default()
        };
        // Apply display scale immediately on the first pass (`set_pixels_per_point`
        // defers to the next pass, leaving a single-frame toast at 1.0x on HiDPI).
        raw_input
            .viewports
            .entry(ViewportId::ROOT)
            .or_default()
            .native_pixels_per_point = Some(ppp);
        let message = &self.message;
        let output = self.ctx.run_ui(raw_input, |ui| {
            let frame = egui::Frame::new()
                .fill(theme::BG_SURFACE)
                .stroke(egui::Stroke::new(1.0, theme::BORDER_STRONG))
                .corner_radius(egui::CornerRadius::same(6))
                .inner_margin(egui::Margin::symmetric(16, 10));
            egui::CentralPanel::default().frame(frame).show(ui, |ui| {
                ui.centered_and_justified(|ui| {
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(message)
                                .size(TRAY_TOAST_FONT_SIZE)
                                .color(theme::TEXT_PRIMARY),
                        )
                        .wrap(),
                    );
                });
            });
        });
        let paint_jobs = self.ctx.tessellate(output.shapes, output.pixels_per_point);
        {
            let mut st = self.pass.lock().expect("pass state mutex poisoned");
            st.paint_jobs = paint_jobs;
            st.screen = Some(ScreenDescriptor {
                size_in_pixels: [size.width, size.height],
                pixels_per_point: output.pixels_per_point,
            });
            st.pending_deltas.push(output.textures_delta);
        }
        let outcome = self.presenter.present(&mut self.backend);
        self.needs_paint = matches!(
            outcome,
            SurfaceFrameOutcome::Reconfigured | SurfaceFrameOutcome::SurfaceRecreated
        );
    }
}

/// Physical top-left position centering `toast_size` inside a monitor rect.
fn centered_toast_position(
    monitor_pos: (i32, i32),
    monitor_size: (u32, u32),
    toast_size: (u32, u32),
) -> (i32, i32) {
    let dx = (monitor_size.0.saturating_sub(toast_size.0) / 2) as i32;
    let dy = (monitor_size.1.saturating_sub(toast_size.1) / 2) as i32;
    (
        monitor_pos.0.saturating_add(dx),
        monitor_pos.1.saturating_add(dy),
    )
}

fn tray_toast_size(message: &str) -> (f64, f64) {
    let est_width = (message.chars().count() as f64) * 7.2 + 48.0;
    let width = est_width.clamp(TRAY_TOAST_SIZE.0, 560.0);
    let height = if est_width > 560.0 {
        64.0
    } else {
        TRAY_TOAST_SIZE.1
    };
    (width, height)
}

fn camera_busy_toast_message(camera_name: &str) -> String {
    format!("{camera_name} is busy. Please close other applications using the camera.")
}

fn tray_toast_expired(dismiss_at: Instant, now: Instant) -> bool {
    now >= dismiss_at
}

/// Whether hiding to tray must destroy and recreate the OS window.
///
/// `winit::Window::is_visible()` returns `Some(bool)` on X11, Windows, and
/// macOS (where `set_visible(false)` hides the window in place), and `None` on
/// Wayland (where `set_visible(false)` is a no-op because `xdg-shell` has no
/// hide request).
fn hide_mode_destroys_window(is_visible: Option<bool>) -> bool {
    is_visible.is_none()
}

/// Decision when the user chooses Exit / Quit from the tray or macOS `Cmd+Q`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum TrayExitDecision {
    RestoreAndPromptUnsaved,
    PromptUnsaved,
    ExitNow,
}

fn decide_tray_exit(hidden_to_tray: bool, dirty: bool) -> TrayExitDecision {
    if !dirty {
        TrayExitDecision::ExitNow
    } else if hidden_to_tray {
        TrayExitDecision::RestoreAndPromptUnsaved
    } else {
        TrayExitDecision::PromptUnsaved
    }
}

fn should_resume_camera_on_tray_show(
    hidden_to_tray: bool,
    camera_enabled: bool,
    camera_turn_on_pending: bool,
) -> bool {
    !hidden_to_tray && !camera_enabled && !camera_turn_on_pending
}

impl Studio {
    /// The full spec §6.6 startup sequence; `Err` aborts with a user-facing
    /// message (the handler surfaces it through [`EguiAppRunner::run`]).
    #[allow(clippy::too_many_lines)]
    fn startup(
        opts: RunOptions,
        event_loop: &ActiveEventLoop,
        proxy: EventLoopProxy<AppEvent>,
    ) -> Result<Box<Self>, String> {
        // Settings → initial capture request. Finding 26: the load issue is
        // NOT dropped here — `AppController::new` (below) retains it from the
        // same store and the shell surfaces the one-time notice.
        let (prefs, _issue) = opts.store.load_settings();
        let req = initial_capture_req(&prefs, opts.mock);

        // 1. Hidden window.
        let a11y = greencam_io::shell::query_system_accessibility();
        let os_appearance = greencam_io::shell::query_system_appearance();
        let is_dark = resolve_is_dark(prefs.appearance, os_appearance);
        let chrome_appearance = if is_dark {
            greencam_io::shell::SystemAppearance::Dark
        } else {
            greencam_io::shell::SystemAppearance::Light
        };
        let mut attrs = WindowAttributes::default()
            .with_title(TITLE_CLEAN)
            .with_visible(false);
        let mut tray_icon_data = None;
        if let Some((icon, tray_icon)) = load_app_icon() {
            attrs = attrs.with_window_icon(Some(icon));
            tray_icon_data = Some(tray_icon);
        }
        let monitor = event_loop
            .primary_monitor()
            .map(|m| m.size().to_logical::<f64>(m.scale_factor()));
        let attrs = attrs.with_inner_size(initial_window_size(saved_initial_size(&prefs), monitor));
        let attrs =
            greencam_io::shell::configure_window_attributes(attrs, a11y.reduce_transparency);
        let window: Arc<Window> = Arc::new(
            event_loop
                .create_window(attrs)
                .map_err(|err| format!("window creation failed: {err}"))?,
        );
        let chrome_metrics = greencam_io::shell::apply_window_chrome(
            window.as_ref(),
            chrome_appearance,
            a11y.reduce_transparency,
        );

        // 2. Display-handle instance.
        let display = event_loop.owned_display_handle();
        let desc = wgpu::InstanceDescriptor::new_with_display_handle(Box::new(display));
        let instance = wgpu::Instance::new(desc);

        // 3. Surface over the window ('static via rwh Arc blankets).
        let surface = instance
            .create_surface(Arc::clone(&window))
            .map_err(|err| format!("surface creation failed: {err}"))?;

        // 4. GPU context on THIS instance + surface (finding 6): the adapter
        // is requested surface-compatible and the session consumes the SAME
        // context — one adapter for capture-plane, compositor, presentation,
        // and recovery (no second adapter request that can disagree).
        let ctx = GpuContext::new_with_instance_and_surface(instance.clone(), &surface)
            .map_err(|err| format!("gpu context failed: {err}"))?;

        // 5. Pipeline session: capture/output threads wake the loop.
        let dirs: Vec<&Path> = opts.plugins_dirs.iter().map(|p| p.as_path()).collect();
        let wake_proxy = proxy.clone();
        let wake: Option<Box<dyn Fn() + Send + Sync>> = Some(Box::new(move || {
            let _ = wake_proxy.send_event(AppEvent::FrameReady);
        }));
        // Task 16b: a camera permission prompt or an unavailable camera never
        // blocks or aborts startup (the session falls back to the mock).
        let session = PipelineSession::with_context_for_startup(&dirs, req, wake, ctx)
            .map_err(|err| format!("pipeline session failed: {err}"))?;
        let port = PortHandle::new(session);

        // Plugin manifests for the layer rail (finding 2): single source —
        // the session's own registry (no second discovery scan). Every
        // manifest is registered with the controller below so Add Layer can
        // instantiate it (`instantiate_layer` requires prior registration).
        let manifests = port.with(|p| p.manifests());
        if manifests.is_empty() {
            greencam_core::gc_info!(
                greencam_core::LogChannel::Plugin,
                "no plugins discovered in {:?} (pass --plugins-dir <DIR>)",
                opts.plugins_dirs
            );
        }

        // The controller shares the same session handle (single submitter).
        // It is owned by the frontend (no `Arc<Mutex<..>>`: the embedded
        // `Box<dyn PipelinePort>` is not `Send`/`Sync`); the studio reaches
        // it only through `EguiFrontend::with_controller` between passes.
        let mut controller =
            AppController::new(Box::new(port.clone()), opts.store, current_platform());
        for manifest in &manifests {
            controller.register_manifest(manifest.clone());
        }

        // 6. Presenter + backend on the engine's device/queue — and the
        // SAME surface-compatible adapter the context already holds (finding
        // 6): no independent adapter request, so capabilities and recovery
        // can never disagree with the session's context.
        let (device, queue, adapter) = port.with(|p| {
            let ctx = p.engine().ctx();
            (
                ctx.device().clone(),
                ctx.queue().clone(),
                ctx.adapter().clone(),
            )
        });
        let caps = surface.get_capabilities(&adapter);
        let size = window.inner_size();

        let window_for_factory = Arc::clone(&window);
        let factory: SurfaceFactory = Box::new(move || {
            instance
                .create_surface(Arc::clone(&window_for_factory))
                .map(|s| Box::new(WgpuSurfaceApi::new(s)) as Box<dyn SurfaceApi>)
                .map_err(|err| PresenterError::SurfaceCreation(err.to_string()))
        });
        let prefer_translucent = chrome_metrics.supports_vibrancy && !a11y.reduce_transparency;
        let mut presenter = PreviewPresenter::new(device.clone(), queue.clone(), Some(factory));
        presenter
            .attach_surface_with_alpha(
                Box::new(WgpuSurfaceApi::new(surface)),
                &caps,
                (size.width, size.height),
                prefer_translucent,
            )
            .map_err(|err| format!("surface configure failed: {err}"))?;

        let format = presenter.surface_format();
        let pass = Arc::new(Mutex::new(PassState::default()));
        let renderer = EguiWgpu31Renderer::new(&device, &queue, format);
        let mut backend = EguiBackend::new(renderer, Arc::clone(&pass));
        let init_palette = if is_dark {
            theme::ThemePalette::dark()
        } else {
            theme::ThemePalette::light()
        };
        let init_clear = if chrome_metrics.supports_vibrancy
            && !a11y.reduce_transparency
            && presenter.is_translucent()
        {
            wgpu::Color::TRANSPARENT
        } else {
            wgpu_color_from_color32(init_palette.bg_window)
        };
        backend.set_clear_color(init_clear);

        // 7. egui context + egui-winit state + AccessKit.
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        theme::apply_theme(&ctx, is_dark, a11y.reduce_transparency, a11y.reduce_motion);
        // Finding 11: record egui's ACTUAL repaint deadline so
        // [`Studio::set_wait_until`] honors it instead of collapsing every
        // pending repaint to "now" — an immediate request records `now` (the
        // loop still wakes at once), a delayed one records `now + delay`.
        // Single-viewport app: the viewport id needs no filtering. Absurd
        // delays (checked_add overflow / ns overflow) degrade to "immediate"
        // rather than freezing a pending repaint.
        let repaint_origin = Instant::now();
        let repaint_deadline_ns = Arc::new(AtomicU64::new(0));
        let deadline_cell = Arc::clone(&repaint_deadline_ns);
        ctx.set_request_repaint_callback(move |info: RequestRepaintInfo| {
            let deadline = repaint_origin
                .checked_add(info.delay)
                .unwrap_or(repaint_origin);
            let ns = deadline
                .saturating_duration_since(repaint_origin)
                .as_nanos();
            deadline_cell.store(u64::try_from(ns).unwrap_or(0), Ordering::Relaxed);
        });
        let mut winit_state = egui_winit::State::new(
            ctx.clone(),
            ViewportId::ROOT,
            &window,
            Some(window.scale_factor() as f32),
            window.theme(),
            Some(device.limits().max_texture_dimension_2d as usize),
        );
        winit_state.init_accesskit(event_loop, &window, proxy.clone());

        let mut studio = Box::new(Self {
            start: repaint_origin,
            window: Some(Arc::clone(&window)),
            hidden_window_size: None,
            proxy,
            port,
            presenter,
            preview_window: None,
            backend,
            frontend: EguiFrontend::new(
                ctx.clone(),
                winit_state,
                controller,
                Arc::clone(&window),
                manifests,
                pass,
                current_platform(),
                vcam_setup_helper_available(),
            ),
            governor: PreviewCadenceGovernor::new(),
            ctx,
            frame_ready: false,
            needs_first_paint: true,
            popup_repaint: false,
            popup_retry_used: false,
            tdr_pending: false,
            focused: true,
            occluded: false,
            hidden_to_tray: false,
            tray: None,
            a11y,
            chrome_metrics,
            last_appearance_mode: prefs.appearance,
            last_tray_state: None,
            tray_toast: None,
            mock: opts.mock,
            camera_enabled: true,
            camera_turn_on_pending: false,
            pending_camera_name: None,
            paused_output_sink: None,
            next_probe: Instant::now() + REPROBE_INTERVAL,
            last_sink_state: SinkState::Ready,
            preview_slot: PreviewSlot::TargetA,
            capture_dims: initial_capture_dims(&prefs),
            pending_lock_target: None,
            first_frame: false,
            last_render_ms: 0.0,
            diag: FrameDiag::default(),
            capture_summary: None,
            capture_summary_key: (0, 0, 0, false),
            present_count: 0,
            present_fps: 0.0,
            fps_window_start: Instant::now(),
            tdr_reported: false,
            setup_in_flight: false,
            deps_check: DepsCheck::default(),
            giphy_limiter: crate::app::giphy::GiphyRateLimiter::default(),
            giphy_cache: crate::app::giphy::GiphySearchCache::default(),
            last_plugin_revision: 0,
            last_companion_state: None,
            last_companion_resolution: None,
            portrait_vcam_start_pending: false,
            last_vcam_live: false,
            repaint_deadline_ns,
        });

        // Bind the preview slots up front (TDR/resize rebind them later),
        // enumerate devices/sinks, then show the window.
        studio.frontend.shell.titlebar_leading_inset_pts =
            chrome_metrics.titlebar_leading_inset_pts;
        let _ = studio.rebind_preview_slots();
        studio.reprobe();
        window.set_visible(true);
        studio.maybe_spawn_update_check();
        // Bind Cmd+Q to Studio, not to whichever popup happens to be key.
        greencam_io::shell::bind_quit_target(window.as_ref());
        // Install the OS tray / menu bar icon after the window and app menu
        // exist. On macOS this also upgrades Cmd+Q to emit `TrayEvent::Exit`
        // while `[x]` / `Cmd+W` hides to the menu bar.
        if let Some(icon_data) = tray_icon_data {
            let tray_proxy = studio.proxy.clone();
            studio.tray = greencam_io::shell::install_tray("GreenCam OSS", icon_data, move |ev| {
                let _ = tray_proxy.send_event(AppEvent::Tray(ev));
            });
            studio.sync_tray_state();
        }
        Ok(studio)
    }

    /// Re-enumerate cameras + output sinks into the frontend.
    fn reprobe(&mut self) {
        let mut cameras: Vec<CameraOption> = enumerate_capture_devices()
            .into_iter()
            .map(|dev| CameraOption {
                id: dev.device_id,
                name: dev.label,
            })
            .collect();
        cameras.push(CameraOption {
            id: WIFI_CAMERA_DEVICE_ID.to_owned(),
            name: WIFI_CAMERA_LABEL.to_owned(),
        });
        let sinks = enumerate_output_sinks()
            .into_iter()
            .map(|sink| SinkOption {
                id: sink.sink_id.to_owned(),
                name: sink_name(sink.kind).to_owned(),
            })
            .collect();
        let changed = self
            .frontend
            .set_enumeration(cameras, sinks, vcam_setup_helper_available());
        // F39: a changed enumeration must reach the screen even when idle —
        // request a repaint so `about_to_wait` schedules a UI pass that
        // publishes the new devices (an unchanged probe repaints nothing).
        if changed {
            self.ctx.request_repaint();
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        let defer_surface_reconfigure = self.device_handover_required();
        if self
            .tray_toast
            .as_ref()
            .is_some_and(|toast| toast.window.id() == window_id)
        {
            match event {
                WindowEvent::CloseRequested | WindowEvent::Destroyed => self.tray_toast = None,
                WindowEvent::Resized(size) => {
                    if !defer_surface_reconfigure {
                        if let Some(toast) = self.tray_toast.as_mut() {
                            toast
                                .presenter
                                .reconfigure_for_size((size.width, size.height));
                        }
                    }
                    if let Some(toast) = self.tray_toast.as_mut() {
                        toast.needs_paint = true;
                    }
                }
                WindowEvent::RedrawRequested | WindowEvent::ScaleFactorChanged { .. } => {
                    if let Some(toast) = self.tray_toast.as_mut() {
                        toast.needs_paint = true;
                    }
                }
                _ => {}
            }
            return;
        }
        if self
            .preview_window
            .as_ref()
            .is_some_and(|popup| popup.window.id() == window_id)
        {
            match event {
                WindowEvent::CloseRequested | WindowEvent::Destroyed => self.close_preview_window(),
                WindowEvent::Resized(size) => {
                    if !defer_surface_reconfigure {
                        if let Some(popup) = self.preview_window.as_mut() {
                            popup
                                .presenter
                                .reconfigure_for_size((size.width, size.height));
                        }
                    }
                    // Re-present the last composited slot after an expose or
                    // resize; no new capture arrival is required for this redraw.
                    self.request_popup_repaint();
                }
                WindowEvent::RedrawRequested
                | WindowEvent::Focused(_)
                | WindowEvent::Occluded(_)
                | WindowEvent::ScaleFactorChanged { .. } => {
                    // Popup attention never changes the main Studio governor.
                    // Re-present the last slot when AppKit exposes the surface.
                    self.request_popup_repaint();
                }
                _ => {}
            }
            return;
        }
        let Some(window) = self.window.as_ref().cloned() else {
            return;
        };
        if window.id() != window_id {
            return;
        }
        let repaint = self.frontend.on_window_event(&window, &event);
        match event {
            WindowEvent::CloseRequested => {
                let dirty = self.frontend.with_controller(|ctrl| ctrl.is_dirty());
                match decide_window_close(self.tray.is_some(), dirty) {
                    CloseDecision::HideToTray => self.hide_to_tray(event_loop),
                    CloseDecision::PromptUnsaved => self.frontend.request_close(),
                    CloseDecision::ExitNow => self.exit_with_remembered_size(event_loop),
                }
            }
            WindowEvent::Focused(focused) => {
                let regained = focused && !self.focused;
                self.focused = focused;
                if regained {
                    self.sync_appearance_and_chrome();
                    if matches!(self.last_sink_state, SinkState::NeedsSystemInstall { .. }) {
                        self.reprobe();
                    }
                }
                self.update_attention();
            }
            WindowEvent::ThemeChanged(_) => {
                self.sync_appearance_and_chrome();
                self.ctx.request_repaint();
            }
            WindowEvent::Occluded(occluded) => {
                self.occluded = occluded;
                self.update_attention();
            }
            WindowEvent::Resized(size) => {
                // F33: the swapchain must follow the window's physical size —
                // reconfigure before the next acquisition (zero-sized
                // minimized windows are skipped inside). On immediate-apply
                // platforms (including Wayland floating windows), applying the
                // lock updates `window.inner_size()` synchronously with no
                // follow-up `Resized`, so reconfigure once with the final size.
                let current = (size.width, size.height);
                let mut target_surface = current;
                // VL (Task 3): consume the next one-shot echo, lock first.
                // The pending slot is the single-shot contract: an echoed
                // event never falls through to another derivation. An
                // off-tolerance echo explains once and issues no request.
                let mut consumed_echo = false;
                if let Some((width, height, imprecise)) = self.pending_lock_target.take() {
                    consumed_echo = true;
                    let target = (width, height);
                    let action = window_lock_action(current, Some(current), Some(target));
                    if action == LockAction::ConsumeEcho
                        && window_lock_echo_needs_explanation(current, target, imprecise)
                    {
                        self.frontend.arm_window_fit_explained();
                    }
                }
                if !consumed_echo {
                    // A user-driven Resized (including the first-map lock of
                    // the initial default) reads CURRENT geometry and fresh
                    // preferences; it never reuses an armed payload or a
                    // previous pass's last_layout directly.
                    if let Some(req) = self.frontend.window_lock_geometry() {
                        if let Some(applied) = self.apply_window_lock(&req, event_loop) {
                            if applied.0 > 0 && applied.1 > 0 {
                                target_surface = applied;
                            }
                        }
                    }
                }
                if !defer_surface_reconfigure {
                    self.presenter.reconfigure_for_size(target_surface);
                }
            }
            WindowEvent::ScaleFactorChanged { .. } => {
                // F33/UI-4: no surface reconfigure here. winit 0.30.13 macOS
                // (`handle_scale_factor_changed`) always emits `Resized` with
                // the new physical size right after this event, and the
                // `Resized` arm reconfigures. Scale-dependent state is read
                // per pass by the frontend; egui-winit requested the repaint.
            }
            _ => {}
        }
        if repaint {
            self.ctx.request_repaint();
        }
    }

    /// VL (Task 3): derive and request ONE width-preserving window lock from
    /// live window facts. The target is remembered only for a deferred request;
    /// its echo is consumed by `Resized` without deriving another request.
    /// Returns the immediate size on synchronous platforms (including Wayland
    /// floating windows), where no follow-up `Resized` arrives.
    fn apply_window_lock(
        &mut self,
        req: &WindowFitRequest,
        event_loop: &ActiveEventLoop,
    ) -> Option<(u32, u32)> {
        let window = self.window.as_ref()?;
        let inner = window.inner_size();
        let current = (inner.width, inner.height);
        let os_scale = window.scale_factor() as f32;
        // winit 0.30 exposes the full primary-monitor size, not a work area;
        // Wayland may report no monitor, which means no clamp bound.
        let work_area = event_loop
            .primary_monitor()
            .map(|monitor| monitor.size())
            .map(|size| (size.width, size.height));
        let target = self.frontend.with_controller(|ctrl| {
            ctrl.plan_window_lock(&WindowFitInput {
                inner_px: current,
                os_scale,
                output_aspect_px: req.output_aspect_px,
                chrome_w_pts: req.chrome_w_pts,
                chrome_h_pts: req.chrome_h_pts,
                work_area_px: work_area,
            })
        });
        let target_px = (target.width_px, target.height_px);
        let (width, height) = match window_lock_action(current, None, Some(target_px)) {
            LockAction::Request(width, height) => (width, height),
            LockAction::Keep => {
                if target.imprecise {
                    self.frontend.arm_window_fit_explained();
                }
                return None;
            }
            LockAction::ConsumeEcho => return None,
        };

        let applied = self
            .window
            .as_ref()?
            .request_inner_size(winit::dpi::PhysicalSize::new(width, height))
            .map(|size| (size.width, size.height));
        if lock_request_has_deferred_echo(applied) {
            // Only `None` means the display system will deliver the echo.
            self.pending_lock_target = Some((target.width_px, target.height_px, target.imprecise));
            return None;
        }
        if let Some(applied) = applied {
            // `Some` is an immediate result, not proof of a later `Resized`;
            // in particular, native Wayland may return the current size when
            // the compositor refuses the request, or resize immediately on a
            // floating window. Never leave a stale echo slot.
            if window_lock_echo_needs_explanation(applied, target_px, target.imprecise) {
                self.frontend.arm_window_fit_explained();
            }
            return Some(applied);
        }
        None
    }

    /// Run `diagnose_system_deps` on a worker; the result returns as
    /// [`AppEvent::SystemDepsDiagnosed`] tagged with `generation`.
    fn spawn_deps_diagnose(&self, generation: u64) {
        let proxy = self.proxy.clone();
        thread::spawn(move || {
            let report = diagnose_system_deps();
            let _ = proxy.send_event(AppEvent::SystemDepsDiagnosed { generation, report });
        });
    }

    /// Spawns a single non-blocking GitHub release check when enabled and past
    /// the 24 h throttle interval.
    fn maybe_spawn_update_check(&mut self) {
        let (enabled, last_check) = self.frontend.with_controller(|ctrl| {
            let prefs = ctrl.prefs();
            (prefs.check_for_updates, prefs.last_update_check_unix)
        });
        let now = crate::app::update_check::now_unix_secs();
        if !crate::app::update_check::should_check(enabled, last_check, now) {
            return;
        }
        let proxy = self.proxy.clone();
        let cfg = crate::app::update_check::UpdateCheckConfig::default();
        thread::spawn(move || {
            let result = crate::app::update_check::check_for_update(&cfg);
            let _ = proxy.send_event(AppEvent::UpdateCheckFinished(result));
        });
    }

    /// Reconfigure the swapchain after a synchronous `request_inner_size`
    /// result. Returns `true` when the surface size actually changed so the
    /// current tick skips presenting a frame tessellated for the old size and
    /// schedules a repaint at the new size.
    fn apply_immediate_resize(&mut self, applied: (u32, u32)) -> bool {
        let before = self.presenter.surface_size();
        let Some(size) = immediate_resize_reconfigure(before, applied) else {
            return false;
        };
        self.presenter.reconfigure_for_size(size);
        if self.presenter.surface_size() == before {
            return false;
        }
        self.ctx.request_repaint();
        true
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: AppEvent) {
        match event {
            AppEvent::FrameReady => {
                // Finding 11: a capture wakeup must NOT become an egui repaint
                // request. The `frame_ready` flag alone drives the arrival tick
                // in `about_to_wait`; requesting a repaint here would leave a
                // pending repaint that the governor-shed arrival cannot clear
                // (the UI pass never runs), so the next tick would accept it as
                // a UI-only tick and present anyway — bypassing the cadence
                // governor. Capture-driven presents are gated solely by the
                // governor in `run_tick`.
                self.frame_ready = true;
            }
            AppEvent::AccessKit(ev) => {
                let ours = self.window.as_ref().is_some_and(|w| w.id() == ev.window_id);
                if ours {
                    match ev.window_event {
                        egui_winit::accesskit_winit::WindowEvent::InitialTreeRequested => {
                            // Force a pass that emits the AccessKit tree.
                            self.ctx.request_repaint();
                        }
                        egui_winit::accesskit_winit::WindowEvent::ActionRequested(request) => {
                            self.frontend.on_accesskit_action(request);
                            // F39: the action mutates UI state — schedule the
                            // pass that renders it (idle windows get none from
                            // capture wakeups).
                            self.ctx.request_repaint();
                        }
                        egui_winit::accesskit_winit::WindowEvent::AccessibilityDeactivated => {}
                    }
                }
            }
            AppEvent::RvmDirPicked(Some(path)) => {
                let dir = path.to_string_lossy().into_owned();
                let result = self.frontend.with_controller(|ctrl| {
                    let mut prefs = ctrl.prefs().clone();
                    prefs.rvm_weights_dir = Some(dir);
                    ctrl.apply_device_prefs(prefs)
                });
                if let Err(err) = result {
                    greencam_core::gc_error!(
                        greencam_core::LogChannel::Ui,
                        "failed to persist RVM weights dir: {err}"
                    );
                }
                // F39: the picked directory changed device prefs — schedule
                // the pass that shows the new state.
                self.ctx.request_repaint();
            }
            AppEvent::RvmDirPicked(None) => {}
            AppEvent::ModelFilePicked { target, path } => {
                self.apply_commands(
                    vec![UiCommand::SetCustomModelPath { target, path }],
                    event_loop,
                );
                self.ctx.request_repaint();
            }
            AppEvent::SystemSetupEvent(event) => {
                if let SetupEvent::Finished(ref result) = event {
                    self.setup_in_flight = false;
                    let summary = result.summary();
                    if matches!(
                        result,
                        SetupResult::Installed { .. } | SetupResult::AlreadyReady
                    ) {
                        self.reprobe();
                        self.port.with(|p| p.retry_ai_model());
                        self.frontend.set_setup_notice(summary);
                    } else if matches!(
                        result,
                        SetupResult::Failed { .. } | SetupResult::Unsupported { .. }
                    ) {
                        greencam_core::gc_error!(greencam_core::LogChannel::Io, "{summary}");
                    }
                    // Supersedes any Re-check still running.
                    let generation = self.deps_check.begin_forced();
                    self.spawn_deps_diagnose(generation);
                }
                self.frontend.apply_system_setup_event(event);
                self.ctx.request_repaint();
            }
            AppEvent::SystemDepsDiagnosed { generation, report } => {
                if self.deps_check.accept(generation) {
                    self.frontend.update_system_setup_report(report);
                    // M8 Task 16: refresh the runtime lookup here once its
                    // pub fn lands (after a post-install report is applied).
                    self.ctx.request_repaint();
                }
            }
            AppEvent::UpdateCheckFinished(result) => {
                use crate::app::update_check::{now_unix_secs, UpdateCheckResult};
                match result {
                    UpdateCheckResult::UpToDate => {
                        let now = now_unix_secs();
                        let _ = self.frontend.with_controller(|ctrl| {
                            let mut prefs = ctrl.prefs().clone();
                            prefs.last_update_check_unix = Some(now);
                            ctrl.apply_device_prefs(prefs)
                        });
                    }
                    UpdateCheckResult::UpdateAvailable(update) => {
                        let now = now_unix_secs();
                        let dismissed = self.frontend.with_controller(|ctrl| {
                            let mut prefs = ctrl.prefs().clone();
                            prefs.last_update_check_unix = Some(now);
                            let already_dismissed =
                                prefs.dismissed_update_tag.as_deref() == Some(update.tag.as_str());
                            let _ = ctrl.apply_device_prefs(prefs);
                            already_dismissed
                        });
                        if !dismissed {
                            self.frontend.set_available_update(Some(update));
                            self.ctx.request_repaint();
                        }
                    }
                    UpdateCheckResult::Failed(err) => {
                        greencam_core::gc_debug!(
                            greencam_core::LogChannel::Ui,
                            "update check skipped: {err}"
                        );
                    }
                }
            }
            AppEvent::PluginFilePicked {
                instance_id,
                param_name,
                path: Some(path),
                dimensions,
            } => {
                self.apply_picked_layer_file(instance_id, param_name, path, dimensions, event_loop);
            }
            AppEvent::PluginFilePicked { path: None, .. } => {}
            AppEvent::GifSearchFinished {
                generation,
                slug,
                kind,
                page,
                result,
            } => {
                match result {
                    Ok(items) => {
                        self.giphy_limiter.record_success();
                        self.giphy_cache.insert(slug, kind, page, items.clone());
                        self.frontend
                            .apply_gif_search_result(generation, page, Ok(items));
                    }
                    Err(crate::app::giphy::GiphyError::RateLimited { retry_after_secs }) => {
                        let secs = self
                            .giphy_limiter
                            .record_rate_limit(Instant::now(), retry_after_secs);
                        self.frontend.apply_gif_search_result(
                            generation,
                            page,
                            Err(crate::app::giphy::GiphyError::RateLimited {
                                retry_after_secs: Some(secs),
                            }
                            .to_string()),
                        );
                    }
                    Err(err) => {
                        self.frontend.apply_gif_search_result(
                            generation,
                            page,
                            Err(err.to_string()),
                        );
                    }
                }
                self.ctx.request_repaint();
            }
            AppEvent::GifThumbnailDecoded {
                id,
                decoded,
                rate_limited,
            } => {
                if let Some(retry_after) = rate_limited {
                    let _ = self
                        .giphy_limiter
                        .record_rate_limit(Instant::now(), retry_after);
                }
                self.frontend.apply_gif_thumbnail(id, decoded);
                self.ctx.request_repaint();
            }
            AppEvent::GifDownloaded {
                instance_id,
                param_name,
                result,
            } => match result {
                Ok((path, dimensions)) => {
                    self.frontend.apply_gif_download_result(Ok(()));
                    self.apply_picked_layer_file(
                        instance_id,
                        param_name,
                        path,
                        dimensions,
                        event_loop,
                    );
                }
                Err(crate::app::giphy::GiphyError::RateLimited { retry_after_secs }) => {
                    let secs = self
                        .giphy_limiter
                        .record_rate_limit(Instant::now(), retry_after_secs);
                    self.frontend.apply_gif_download_result(Err(
                        crate::app::giphy::GiphyError::RateLimited {
                            retry_after_secs: Some(secs),
                        }
                        .to_string(),
                    ));
                    self.ctx.request_repaint();
                }
                Err(err) => {
                    self.frontend
                        .apply_gif_download_result(Err(err.to_string()));
                    self.ctx.request_repaint();
                }
            },
            AppEvent::GifDownloadedListLoaded(items) => {
                self.frontend.apply_downloaded_gifs(items);
                self.ctx.request_repaint();
            }
            AppEvent::Tray(greencam_io::shell::TrayEvent::Show) => {
                self.show_from_tray(event_loop);
                if should_resume_camera_on_tray_show(
                    self.hidden_to_tray,
                    self.camera_enabled,
                    self.camera_turn_on_pending,
                ) {
                    self.enable_camera_from_tray();
                }
            }
            AppEvent::Tray(greencam_io::shell::TrayEvent::ToggleCamera) => {
                self.toggle_camera_from_tray();
            }
            AppEvent::Tray(greencam_io::shell::TrayEvent::Exit) => {
                let dirty = self.frontend.with_controller(|ctrl| ctrl.is_dirty());
                match decide_tray_exit(self.hidden_to_tray, dirty) {
                    TrayExitDecision::RestoreAndPromptUnsaved => {
                        self.show_from_tray(event_loop);
                        self.frontend.request_close();
                    }
                    TrayExitDecision::PromptUnsaved => {
                        self.frontend.request_close();
                        self.ctx.request_repaint();
                    }
                    TrayExitDecision::ExitNow => {
                        self.exit_with_remembered_size(event_loop);
                    }
                }
            }
            AppEvent::Tray(greencam_io::shell::TrayEvent::ToggleOutput) => {
                self.toggle_output_from_tray();
            }
            AppEvent::Tray(greencam_io::shell::TrayEvent::SelectLook(name)) => {
                self.apply_commands(
                    vec![UiCommand::Look(crate::app::command::LookAction::Load {
                        name,
                    })],
                    event_loop,
                );
                self.sync_tray_state();
                self.ctx.request_repaint();
            }
            AppEvent::ShellCommand(cmd) => {
                self.handle_shell_command(cmd, event_loop);
            }
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let now = Instant::now();
        if self
            .tray_toast
            .as_ref()
            .is_some_and(|toast| tray_toast_expired(toast.dismiss_at, now))
        {
            self.tray_toast = None;
        } else if let Some(toast) = self.tray_toast.as_mut() {
            if toast.needs_paint {
                toast.present();
            }
        }
        if now >= self.next_probe {
            self.next_probe = now + REPROBE_INTERVAL;
            if !self.occluded && !self.hidden_to_tray {
                self.reprobe();
            }
        }
        let arrival = std::mem::take(&mut self.frame_ready);
        let popup_repaint = std::mem::take(&mut self.popup_repaint);
        let needs_first_paint = self.needs_first_paint;
        self.needs_first_paint = false;
        // Finding 11: honor egui's ACTUAL repaint state — a pending repaint
        // schedules a tick only once its recorded deadline is due (immediate
        // requests record `now`; delayed ones record `now + delay`). Capture
        // wakeups never request a repaint, so a governor-shed arrival cannot
        // leave a pending repaint that the next UI-only tick would accept
        // and present anyway. Popup repaints are independent of egui.
        let repaint_pending = self.ctx.has_requested_repaint();
        if !repaint_pending {
            self.repaint_deadline_ns.store(0, Ordering::Relaxed);
        }
        let repaint_due = self.repaint_due(now);
        let main_repaint = needs_first_paint || (repaint_pending && repaint_due);
        if !wake_schedules_tick(needs_first_paint, arrival, repaint_pending, repaint_due)
            && !popup_repaint
            && !self.tdr_pending
        {
            self.set_wait_until(event_loop, now);
            return;
        }
        self.run_tick(event_loop, arrival, main_repaint, popup_repaint);
    }

    /// The pending egui repaint's recorded deadline (finding 11), relative
    /// to [`Self::start`]; `None` when no repaint is pending.
    fn repaint_deadline(&self) -> Option<Instant> {
        let ns = self.repaint_deadline_ns.load(Ordering::Relaxed);
        (ns != 0).then(|| self.start + Duration::from_nanos(ns))
    }

    /// True once the pending repaint's recorded delay has elapsed (`None`
    /// deadline = treat as due, so an unknown deadline never freezes a UI
    /// repaint).
    fn repaint_due(&self, now: Instant) -> bool {
        self.repaint_deadline()
            .is_none_or(|deadline| now >= deadline)
    }

    /// One frame tick, mirroring [`crate::surface::AppRuntime::tick`]'s exact
    /// step order. `arrival` = a capture frame arrived since the last tick;
    /// the two repaint flags are kept separate so a popup expose does not
    /// force a Studio egui pass.
    #[allow(clippy::too_many_lines)]
    fn run_tick(
        &mut self,
        event_loop: &ActiveEventLoop,
        arrival: bool,
        main_repaint: bool,
        popup_repaint: bool,
    ) {
        let now = Instant::now();
        let now_ms = u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX);

        // 1. Frame boundary: at most one coalesced config publish.
        self.frontend
            .with_controller(|ctrl| ctrl.flush_frame_boundary());

        // 2 + 3. Render tick + generation sync. A UI-only popup repaint must
        // not bypass a pending rebuild, a missing view, or a generation change.
        let sync_required = self.preview_sync_required();
        let render_due = recovery_render_due(arrival, self.tdr_pending, sync_required);
        let mut skip_ui = false;
        if render_due {
            let render_start = Instant::now();
            let was_tdr_pending = self.tdr_pending;
            match self.port.with(|p| p.tick_render()) {
                Err(RenderError::DeviceLost(msg)) => {
                    // render_frame retries recovery on the next forced render
                    // tick. Do not infer success from recover_from_device_lost:
                    // successful recovery also returns DeviceLost, and even
                    // then sync_pipelines has not installed CameraBase yet.
                    self.report_device_lost(&msg);
                    self.tdr_pending = true;
                    skip_ui = true;
                }
                Ok(outcome) => {
                    self.last_render_ms = render_start.elapsed().as_secs_f32() * 1000.0;
                    self.preview_slot = preview_slot_of(outcome.preview_slot);
                    self.capture_dims = (outcome.width.max(1), outcome.height.max(1));
                    let wifi_active = self.frontend.with_controller(|ctrl| {
                        ctrl.prefs().camera_id.as_deref() == Some(WIFI_CAMERA_DEVICE_ID)
                    });
                    if !wifi_active
                        || matches!(
                            self.port.with(|p| p.companion_state()),
                            Some(CompanionSessionState::Streaming { .. })
                        )
                    {
                        self.first_frame = true;
                    }
                    let main_sync = self
                        .presenter
                        .sync_generations(outcome.device_generation, outcome.target_generation);
                    let popup_sync = self.preview_window.as_mut().map(|popup| {
                        popup
                            .presenter
                            .sync_generations(outcome.device_generation, outcome.target_generation)
                    });
                    let sync = combine_presenter_sync(main_sync, popup_sync);
                    if !self.preview_views_ready() {
                        // A successful render normally installs every view. If
                        // it does not, keep both surfaces paused rather than
                        // submitting a partial or stale handover.
                        self.tdr_pending = true;
                        skip_ui = true;
                    } else if was_tdr_pending || sync == PresenterSync::DeviceRebuild {
                        // A pending recovery or DeviceRebuild requires the full
                        // presenter/backend handover, even if sync_generations
                        // already adopted the new epochs. Never hand over before
                        // the fresh CameraBase and both ping-pong views exist.
                        let handed_over = self.finish_tdr_recovery(
                            outcome.device_generation,
                            outcome.target_generation,
                        );
                        self.tdr_pending = !handed_over;
                        skip_ui = true;
                        if handed_over {
                            // The current tick was a recovery render only. Repaint
                            // both windows after the fresh handles and views are bound.
                            self.ctx.request_repaint();
                            if self.preview_window.is_some() {
                                self.request_popup_repaint();
                            }
                        }
                    } else if sync == PresenterSync::TargetRebind && !self.rebind_preview_slots() {
                        self.tdr_pending = true;
                        skip_ui = true;
                    }
                }
            }
        }
        self.handle_capture_open_event(event_loop);
        self.poll_companion_state();
        if skip_ui {
            self.set_wait_until(event_loop, now);
            return;
        }

        // 4. Cadence governor (finding 11: every main capture-driven present
        //    passes the governor). The popup has an independent arrival and
        //    repaint gate: a main-window shed must not suppress a presentable
        //    popup, and a popup expose must not run the Studio egui pass.
        let mut popup_due = self.popup_due(arrival, popup_repaint);
        let main_arrival_due = arrival_presents(arrival, &mut self.governor, now);
        if self.hidden_to_tray || !should_run_main_ui(arrival, main_repaint, main_arrival_due) {
            if popup_due {
                // The main UI is shed or this is only a popup redraw. Use one
                // shared UI submit/poll without running main effects.
                let (mirror_preview, mirror_output) = self
                    .frontend
                    .with_controller(|ctrl| (ctrl.prefs().mirror_preview, ctrl.mirror_output()));
                let (_, popup_outcome) =
                    self.present_with_popup(false, mirror_preview, mirror_output);
                self.note_popup_outcome(popup_outcome);
            }
            self.update_window_title();
            self.set_wait_until(event_loop, now);
            return;
        }

        // 5. UI pass (frontend + present).
        // Finding F14: record this frame's REAL engine diagnostics before the
        // pass so this tick's fold sees them; arrival ticks only (a render
        // happened this tick).
        if arrival {
            self.refresh_frame_diag();
            self.frontend.record_frame_diagnostics(&self.diag);
        }
        let snapshot = self.port.with(|p| p.poll_status());
        let sink_state = self.handle_portrait_vcam_rejection(snapshot.sink_state);
        self.last_sink_state = sink_state.clone();
        let pm_revision = self.port.with(|p| p.poll_plugin_manager_view().revision);
        if pm_revision != self.last_plugin_revision {
            self.last_plugin_revision = pm_revision;
            let manifests = self.port.with(|p| p.manifests());
            self.frontend.sync_manifests(manifests);
        }
        // Finding F14: UI CPU delta = view-model build + egui pass +
        // tessellation (`05` §9), measured around the UI boundary.
        let ui_start = Instant::now();
        let (vm, ui_scale, mirror_preview, mirror_output, appearance_mode) =
            self.frontend.with_controller(|ctrl| {
                (
                    ctrl.build_view_model(now_ms),
                    ctrl.prefs().ui_scale,
                    ctrl.prefs().mirror_preview,
                    ctrl.mirror_output(),
                    ctrl.prefs().appearance,
                )
            });
        if appearance_mode != self.last_appearance_mode {
            self.sync_appearance_and_chrome();
        }
        self.sync_tray_state();
        self.ctx.set_zoom_factor(ui_scale);
        // The compositor mirrors the source into TargetA/B whenever either
        // mirror flag is enabled so plugins and future AI operate on the
        // mirrored source. The renderer only adds a draw-time UV flip when
        // Compare holds raw CameraBase (applying `mirror_preview`), or when
        // only `mirror_output` is set (un-flipping the mirrored composite for
        // the unmirrored self-view).
        let well_slot = if self.frontend.shell.compare_hold {
            PreviewSlot::CameraBase
        } else {
            self.preview_slot
        };
        let preview_flip = if self.frontend.shell.compare_hold {
            mirror_preview
        } else {
            mirror_output && !mirror_preview
        };
        self.backend
            .renderer
            .set_preview_mirror(well_slot, preview_flip);
        self.frontend.set_tick_context(TickContext {
            sink_state,
            preview_slot: self.preview_slot,
            capture_dims: self.capture_dims,
            cadence: self.governor.cadence(),
            present_fps: self.present_fps,
            frame_ms: self.last_render_ms,
            // Finding 41: governor-shed drops PLUS presenter acquisition
            // drops (timeout/validation failures the presenter counted).
            preview_drops: preview_drop_count(&self.governor, self.presenter.frames_dropped()),
            fps_sheds: self.governor.shed_events(),
            first_frame: self.first_frame,
        });
        let strings = StringTable::new();
        let (width, height) = self.presenter.surface_size();
        let input = FrameInput {
            surface_width: width,
            surface_height: height,
            now_ms,
        };
        let (_commands, paint) = self.frontend.run(&vm, &strings, input);
        self.diag.ui_cpu_delta_ns =
            Some(u32::try_from(ui_start.elapsed().as_nanos()).unwrap_or(u32::MAX));
        if let Some(window) = self.window.as_ref() {
            self.frontend.finish_platform_output(window, event_loop);
        }
        // Finding F14: feed the folded gate to the cadence governor (arrival
        // ticks only — F11 keeps UI-only ticks ungated), so over-budget frames
        // shed 60→30 at the next arrival gate.
        if arrival {
            if let Some(gate) = self.frontend.folded_gate() {
                self.governor
                    .note_gate_sample(now, u64::from(gate.p95_ns), gate.budget_ns);
            }
        }
        if self.frontend.take_reprobe() {
            self.reprobe();
        }

        // 6. Effects the shell/studio produced.
        let effects = self.frontend.take_effects();
        self.dispatch_effects(effects, event_loop);
        self.handle_wifi_shell_actions();

        // 6a. Guided system setup modal intents (re-check / start streaming install).
        // The diagnosis runs child processes (on macOS: `uname`, `sw_vers`
        // and the Python import probes), so it runs on a worker and returns
        // through the proxy.
        if self.frontend.take_setup_reprobe() {
            self.reprobe();
            if let Some(generation) = self.deps_check.begin_recheck() {
                self.spawn_deps_diagnose(generation);
            }
        }
        if let Some(password) = self.frontend.take_setup_start() {
            if !self.setup_in_flight {
                self.setup_in_flight = true;
                self.frontend.begin_system_setup_run();
                let proxy = self.proxy.clone();
                let pw = (!password.is_empty()).then_some(password);
                thread::spawn(move || {
                    run_system_deps_setup_streaming(pw, |ev| {
                        let _ = proxy.send_event(AppEvent::SystemSetupEvent(ev));
                    });
                });
                self.ctx.request_repaint();
            }
        }

        // 6a-bis. GIPHY GIF search / thumbnail / download intents.
        let gif_requests = self.frontend.take_gif_requests();
        if !gif_requests.is_empty() {
            self.dispatch_gif_requests(gif_requests);
        }

        // 6b. VL (Task 2/3): drain the shell's re-lock request; skip presenting
        // a frame tessellated for the old size if the display backend applied
        // the resize synchronously (Wayland floating windows).
        let mut resized_in_tick = false;
        if let Some(req) = self.frontend.take_window_lock() {
            if let Some(applied) = self.apply_window_lock(&req, event_loop) {
                resized_in_tick = self.apply_immediate_resize(applied);
            }
        }

        // 7. Present (tick 2 of the AM-29 submit model). The main Studio UI
        // and a presentable popup share one UI encoder/submission/poll. The
        // main governor and FPS accounting remain main-window-only.
        let main_due = paint.painted && !resized_in_tick;
        // Effects may have opened or closed the popup during the main pass;
        // re-evaluate its lifecycle gate before acquiring either surface.
        popup_due = self.popup_due(arrival, popup_repaint);
        let (main_outcome, popup_outcome) = if popup_due {
            self.present_with_popup(main_due, mirror_preview, mirror_output)
        } else if main_due {
            (
                self.presenter.present(&mut self.backend),
                SurfaceFrameOutcome::NotPainted,
            )
        } else {
            (
                SurfaceFrameOutcome::NotPainted,
                SurfaceFrameOutcome::NotPainted,
            )
        };
        self.note_popup_outcome(popup_outcome);
        if main_due && present_counts(main_outcome) {
            self.note_present(now);
        }
        self.update_window_title();
        self.set_wait_until(event_loop, now);
    }

    /// Whether the popup should acquire and blit for this tick. Both an
    /// arrival and an expose/resize repaint use the same lifecycle gates;
    /// focus and occlusion do not consult the main Studio governor.
    fn popup_due(&mut self, arrival: bool, repaint: bool) -> bool {
        let popup_live = self
            .frontend
            .with_controller(|ctrl| ctrl.preview_window_live());
        self.preview_window.as_ref().is_some_and(|popup| {
            let minimized = popup.window.is_minimized() == Some(true);
            let presentable = popup.has_presentable_surface();
            popup_presents_coalesced_arrival(arrival, popup_live, minimized, presentable)
                || popup_presents_repaint(repaint, popup_live, minimized, presentable)
        })
    }

    /// An explicit expose/resize/focus request starts a new popup recovery
    /// cycle; automatic surface retries do not.
    fn request_popup_repaint(&mut self) {
        self.popup_retry_used = false;
        self.popup_repaint = true;
    }

    /// A reconfigured or recreated popup surface gets one immediate retry;
    /// other outcomes retain the existing surface recovery policy. A successful
    /// present starts a fresh recovery cycle.
    fn note_popup_outcome(&mut self, outcome: SurfaceFrameOutcome) {
        if popup_retry_requested(outcome, &mut self.popup_retry_used) {
            self.popup_repaint = true;
        }
    }

    /// Encode the main UI when due and the popup blit into one UI submission.
    /// The caller has already checked that the popup is a live, presentable
    /// arrival; `main_due == false` is the popup-only recovery/cadence path.
    fn present_with_popup(
        &mut self,
        main_due: bool,
        mirror_preview: bool,
        mirror_output: bool,
    ) -> (SurfaceFrameOutcome, SurfaceFrameOutcome) {
        let (device, queue) = self.port.with(|p| {
            let ctx = p.engine().ctx();
            (ctx.device().clone(), ctx.queue().clone())
        });
        let popup = self
            .preview_window
            .as_mut()
            .expect("popup presentation requires a popup");
        popup
            .backend
            .set_frame(self.preview_slot, mirror_preview, mirror_output);
        let mut submission = WgpuUiSubmission::new(device, queue);
        let mut coordinator = CombinedPresenter::new(&mut submission);
        coordinator.present_pair(
            &mut self.presenter,
            &mut self.backend,
            main_due,
            &mut popup.presenter,
            &mut popup.backend,
            true,
        )
    }

    /// Finding F14: refill `self.diag` from REAL engine state + this tick's
    /// measurements. Called on arrival ticks AFTER `tick_render` and BEFORE
    /// the UI pass, so the sample lands in this pass's fold. Split borrows:
    /// `port.with` immutably borrows the port handle; the closure mutates the
    /// (disjoint) `diag` buffers in place — zero steady-state allocation.
    fn refresh_frame_diag(&mut self) {
        let Self {
            port,
            diag,
            capture_dims,
            frontend,
            capture_summary,
            capture_summary_key,
            last_render_ms,
            ..
        } = self;

        // Total active = this tick's render wall time — the honest UI-side
        // measure of active frame time (`greencam-gpu` exposes no per-stage
        // samples to the UI thread).
        diag.total_active_ns =
            u32::try_from((*last_render_ms * 1_000_000.0) as u64).unwrap_or(u32::MAX);

        // Engine timing state (read-only access between frames).
        port.with(|p| {
            let engine = p.engine();
            diag.timing_source_gpu =
                matches!(engine.timing_source(), TimingSource::GpuTimestampQuery);
            diag.layers.clear();
            if let Some(timings) = engine.last_layer_timings() {
                diag.unattributed_gpu_ns = timings.unattributed_ns;
                for sample in &timings.layers {
                    diag.layers.push(LayerCostSample {
                        instance_id: sample.instance_id,
                        gpu_ns: sample.gpu_ns,
                        passes: sample.passes,
                    });
                }
            } else {
                diag.unattributed_gpu_ns = 0;
            }
            if let Some(stats) = engine.cache_stats() {
                diag.cache_used = Some(u32::try_from(stats.occupancy).unwrap_or(u32::MAX));
                diag.cache_total =
                    Some(u32::try_from(GpuLimits::default().max_pipelines).unwrap_or(u32::MAX));
            } else {
                diag.cache_used = None;
                diag.cache_total = None;
            }
            diag.vram_used_mib =
                Some(engine.textures().total_vram_bytes() as f32 / (1024.0 * 1024.0));
            diag.vram_total_mib =
                Some(GpuLimits::default().max_texture_bytes_process as f32 / (1024.0 * 1024.0));
        });
        diag.asset_budget_exceeded = port.with(|p| p.asset_budget_exceeded());
        diag.control_ns = port.with(|p| p.poll_control_timing_ns());

        // Capture summary cell — rebuilt only when dims/fps/codec change.
        // Finding 17: the codec half follows the device's ACTUAL negotiated
        // wire format when the backend reports one; the requested codec is
        // only the fallback (mock / codec-blind backend).
        let (fps, requested_mjpg, negotiated_codec) = frontend.with_controller(|ctrl| {
            let prefs = ctrl.prefs();
            (
                prefs.capture_fps,
                prefs.capture_mjpg,
                ctrl.negotiated_codec(),
            )
        });
        let mjpg = match negotiated_codec {
            Some(RawCaptureFormat::Mjpg) => true,
            Some(_) => false,
            None => requested_mjpg,
        };
        let key = (capture_dims.0, capture_dims.1, fps, mjpg);
        diag.capture_key = key;
        if key != *capture_summary_key {
            *capture_summary_key = key;
            *capture_summary = Some(format!(
                "{}p{} {}",
                capture_dims.1,
                fps,
                if mjpg { "MJPG" } else { "YUYV" }
            ));
            diag.capture_summary.clone_from(capture_summary);
        }
    }

    /// Hide the main Studio window to the OS tray / menu bar while keeping
    /// the capture + virtual-camera pipeline running in the background.
    ///
    /// On X11, Windows, and macOS (`window.is_visible().is_some()`), hiding is
    /// an in-place `set_visible(false)`. On Wayland (`is_visible() == None`),
    /// `winit::Window::set_visible(false)` is a no-op, so we detach the surface
    /// and drop the window cleanly, recreating it on [`Self::show_from_tray`].
    fn hide_to_tray(&mut self, event_loop: &ActiveEventLoop) {
        if let Some(window) = self.window.as_ref() {
            if hide_mode_destroys_window(window.is_visible()) {
                let size = logical_window_size(window.inner_size(), window.scale_factor());
                if size[0] > 0 && size[1] > 0 {
                    self.hidden_window_size = Some(size);
                }
                // Drop order matters: release the wgpu::Surface and its
                // SurfaceFactory closure BEFORE dropping the Arc<Window>.
                self.presenter.detach_surface();
                self.frontend.detach_window();
                self.window = None;
            } else {
                window.set_visible(false);
            }
        }
        self.hidden_to_tray = true;
        self.focused = false;
        self.update_attention();
        self.show_tray_toast(event_loop, TRAY_TOAST_MESSAGE);
    }

    fn toggle_camera_from_tray(&mut self) {
        if self.camera_enabled {
            self.camera_enabled = false;
            self.camera_turn_on_pending = false;
            self.pending_camera_name = None;
            if let Some(sink) = self.port.with(|p| p.active_sink()) {
                if sink.id != greencam_io::host::PREVIEW_SINK_ID {
                    self.paused_output_sink = Some(sink.id);
                    self.port.with(|p| p.send_output_cmd(OutputCmd::Stop));
                }
            }
            self.port.with(|p| p.disconnect_capture());
            if let Some(tray) = &self.tray {
                tray.set_camera_enabled(false);
            }
            if !self.hidden_to_tray {
                self.ctx.request_repaint();
            }
            return;
        }
        self.enable_camera_from_tray();
    }

    fn enable_camera_from_tray(&mut self) {
        if self.camera_enabled || self.camera_turn_on_pending {
            return;
        }
        let req = self.frontend.with_controller(|ctrl| {
            let prefs = ctrl.prefs();
            let device_id = prefs
                .camera_id
                .clone()
                .or_else(|| self.mock.then(|| MOCK_DEVICE_ID.to_owned()));
            CaptureReq {
                device_id,
                width: self.capture_dims.0.max(1),
                height: self.capture_dims.1.max(1),
                fps: prefs.capture_fps.max(1),
                preferred_formats: vec![FrameFormat::Yuyv, FrameFormat::Nv12],
                prefer_mjpg: prefs.capture_mjpg,
            }
        });
        let name = self.resolve_camera_name(req.device_id.as_deref());
        self.pending_camera_name = Some(name);
        self.camera_turn_on_pending = true;
        self.port.with(|p| p.reconfigure_capture(req));
    }

    fn resolve_camera_name(&self, device_id: Option<&str>) -> String {
        let Some(id) = device_id else {
            return "Selected camera".to_owned();
        };
        if id == WIFI_CAMERA_DEVICE_ID {
            return WIFI_CAMERA_LABEL.to_owned();
        }
        enumerate_capture_devices()
            .into_iter()
            .find(|dev| dev.device_id == id)
            .map_or_else(|| "Selected camera".to_owned(), |dev| dev.label)
    }

    fn poll_companion_state(&mut self) {
        let wifi_active = self.frontend.with_controller(|ctrl| {
            ctrl.prefs().camera_id.as_deref() == Some(WIFI_CAMERA_DEVICE_ID)
        });
        if !wifi_active {
            self.last_companion_state = None;
            self.last_companion_resolution = None;
            self.portrait_vcam_start_pending = false;
            self.frontend.shell.wifi_modal_state = None;
            return;
        }
        let state = self.port.with(|p| p.companion_state());
        let transitioned_paired = matches!(
            (&self.last_companion_state, &state),
            (
                Some(CompanionSessionState::AwaitingPairing { .. }),
                Some(CompanionSessionState::PairedWaitingForStream)
            )
        );
        if transitioned_paired {
            self.frontend.shell.wifi_modal_open = false;
        }
        match &state {
            None
            | Some(CompanionSessionState::AwaitingPairing { .. })
            | Some(CompanionSessionState::PairedWaitingForStream) => {
                self.first_frame = false;
                self.last_companion_resolution = None;
            }
            Some(CompanionSessionState::Streaming {
                orientation,
                requested_resolution,
                ..
            }) => {
                let orientation = *orientation;
                let requested_resolution = *requested_resolution;
                let last_res = &mut self.last_companion_resolution;
                let (prev_ori, applied_res_change, resolution, sink_pref) =
                    self.frontend.with_controller(|ctrl| {
                        apply_companion_streaming_sync(
                            ctrl,
                            last_res,
                            orientation,
                            requested_resolution,
                        )
                    });
                if prev_ori != orientation || applied_res_change {
                    if prev_ori != orientation && orientation == OutputOrientation::Landscape {
                        self.frontend.shell.wifi_portrait_fallback_notice = false;
                        self.portrait_vcam_start_pending = false;
                    }
                    let live_vcam = self
                        .port
                        .with(|p| p.active_sink())
                        .filter(|s| s.kind == SinkKind::VirtualCamera);
                    if let Some(sink) = live_vcam {
                        let sink_id = sink_pref
                            .filter(|id| id != greencam_io::host::PREVIEW_SINK_ID)
                            .unwrap_or(sink.id);
                        let layout = StudioShell::output_preset_layout(resolution, orientation);
                        if orientation == OutputOrientation::Portrait {
                            self.portrait_vcam_start_pending = true;
                        }
                        self.port
                            .with(|p| p.send_output_cmd(OutputCmd::Start { sink_id, layout }));
                    }
                }
            }
            Some(CompanionSessionState::Error(_)) => {}
        }
        self.frontend.shell.wifi_modal_state = state.clone();
        if state != self.last_companion_state {
            self.last_companion_state = state;
            self.ctx.request_repaint();
        }
    }

    fn handle_portrait_vcam_rejection(&mut self, sink_state: SinkState) -> SinkState {
        let (is_portrait, vcam_selected) = self.frontend.with_controller(|ctrl| {
            (
                ctrl.output_orientation() == OutputOrientation::Portrait,
                ctrl.prefs()
                    .sink_id
                    .as_deref()
                    .is_some_and(|id| id != greencam_io::host::PREVIEW_SINK_ID),
            )
        });
        let is_vcam_live = self
            .port
            .with(|p| p.active_sink())
            .is_some_and(|s| s.kind == SinkKind::VirtualCamera);
        if is_portrait
            && vcam_selected
            && (self.portrait_vcam_start_pending || self.last_vcam_live || is_vcam_live)
            && matches!(
                sink_state,
                SinkState::DeviceLost | SinkState::NeedsSystemInstall { .. }
            )
        {
            self.portrait_vcam_start_pending = false;
            self.last_vcam_live = false;
            self.port.with(|p| p.send_output_cmd(OutputCmd::Stop));
            self.frontend.with_controller(|ctrl| {
                let _ = ctrl.apply(UiCommand::StopRetrying);
                let mut prefs = ctrl.prefs().clone();
                prefs.sink_id = Some(greencam_io::host::PREVIEW_SINK_ID.to_owned());
                let _ = ctrl.apply_device_prefs(prefs);
            });
            self.frontend.shell.wifi_portrait_fallback_notice = true;
            self.ctx.request_repaint();
            return SinkState::Ready;
        }
        self.last_vcam_live = is_vcam_live;
        if is_vcam_live && matches!(sink_state, SinkState::Ready) {
            self.portrait_vcam_start_pending = false;
        }
        sink_state
    }

    fn handle_wifi_shell_actions(&mut self) {
        if self.frontend.shell.take_reset_first_frame() {
            self.first_frame = false;
        }
        if self.frontend.shell.take_reopen_wifi_setup() {
            self.frontend.shell.wifi_modal_open = true;
            self.ctx.request_repaint();
        }
        let Some(action) = self.frontend.shell.take_wifi_action() else {
            return;
        };
        use crate::frontend::egui::panels::wifi_modal::WifiModalAction;
        match action {
            WifiModalAction::None => {}
            WifiModalAction::Cancel => {
                let should_revert = matches!(
                    self.last_companion_state,
                    None | Some(CompanionSessionState::AwaitingPairing { .. })
                        | Some(CompanionSessionState::Error(_))
                );
                self.frontend.shell.wifi_modal_open = false;
                if should_revert {
                    let prev = self.frontend.shell.previous_camera_id.take();
                    self.frontend.shell.wifi_modal_state = None;
                    self.frontend.shell.wifi_portrait_fallback_notice = false;
                    self.last_companion_state = None;
                    self.last_companion_resolution = None;
                    self.portrait_vcam_start_pending = false;
                    self.first_frame = false;
                    let req = self.frontend.with_controller(|ctrl| {
                        ctrl.set_output_orientation(OutputOrientation::Landscape);
                        let mut prefs = ctrl.prefs().clone();
                        prefs.camera_id = prev.clone();
                        let _ = ctrl.apply_device_prefs(prefs.clone());
                        let target_id =
                            prev.or_else(|| self.mock.then(|| MOCK_DEVICE_ID.to_owned()));
                        target_id.map(|device_id| CaptureReq {
                            device_id: Some(device_id),
                            width: self.capture_dims.0.max(1),
                            height: self.capture_dims.1.max(1),
                            fps: prefs.capture_fps.max(1),
                            preferred_formats: vec![FrameFormat::Yuyv, FrameFormat::Nv12],
                            prefer_mjpg: prefs.capture_mjpg,
                        })
                    });
                    if let Some(req) = req {
                        self.port.with(|p| p.reconfigure_capture(req));
                    } else {
                        self.port.with(|p| p.disconnect_capture());
                    }
                }
                self.ctx.request_repaint();
            }
            WifiModalAction::SelectIp(ip_str) => {
                if let Ok(ip) = ip_str.parse::<std::net::Ipv4Addr>() {
                    self.port.with(|p| p.select_companion_ip(ip));
                    self.poll_companion_state();
                }
            }
            WifiModalAction::CopyUrl(url) => {
                self.ctx.copy_text(url);
            }
            WifiModalAction::RegeneratePin => {
                self.port.with(|p| p.regenerate_companion_pin());
                self.poll_companion_state();
            }
        }
    }

    fn handle_capture_open_event(&mut self, event_loop: &ActiveEventLoop) {
        let Some(event) = self.port.with(|p| p.take_capture_open_event()) else {
            return;
        };
        match event {
            Ok(()) => {
                self.camera_enabled = true;
                self.camera_turn_on_pending = false;
                self.pending_camera_name = None;
                if let Some(tray) = &self.tray {
                    tray.set_camera_enabled(true);
                }
                if let Some(sink_id) = self.paused_output_sink.take() {
                    let (resolution, orientation) = self.frontend.with_controller(|ctrl| {
                        (ctrl.prefs().output_resolution, ctrl.output_orientation())
                    });
                    let layout = crate::frontend::egui::panels::StudioShell::output_preset_layout(
                        resolution,
                        orientation,
                    );
                    self.port
                        .with(|p| p.send_output_cmd(OutputCmd::Start { sink_id, layout }));
                }
            }
            Err(err) => {
                if self.camera_turn_on_pending {
                    self.camera_enabled = false;
                    self.camera_turn_on_pending = false;
                    if let Some(tray) = &self.tray {
                        tray.set_camera_enabled(false);
                    }
                    let name = self
                        .pending_camera_name
                        .take()
                        .unwrap_or_else(|| "Selected camera".to_owned());
                    if matches!(err, HostError::DeviceBusy) {
                        let msg = camera_busy_toast_message(&name);
                        self.show_tray_toast(event_loop, &msg);
                    }
                }
            }
        }
    }

    fn show_tray_toast(&mut self, event_loop: &ActiveEventLoop, message: &str) {
        if self.device_handover_required() {
            return;
        }
        let (instance, adapter, device, queue) = self.port.with(|p| {
            let ctx = p.engine().ctx();
            (
                ctx.instance().clone(),
                ctx.adapter().clone(),
                ctx.device().clone(),
                ctx.queue().clone(),
            )
        });
        match TrayToast::create(
            event_loop,
            &instance,
            &adapter,
            &device,
            &queue,
            message,
            Instant::now(),
        ) {
            Ok(toast) => self.tray_toast = Some(toast),
            Err(err) => {
                greencam_core::gc_error!(
                    greencam_core::LogChannel::Ui,
                    "failed to display tray notice: {err}"
                );
            }
        }
    }

    /// Restore and focus the main Studio window from the OS tray / menu bar.
    fn show_from_tray(&mut self, event_loop: &ActiveEventLoop) {
        self.tray_toast = None;
        if self.window.is_none() {
            if let Err(err) = self.recreate_main_window(event_loop) {
                greencam_core::gc_error!(
                    greencam_core::LogChannel::Ui,
                    "failed to recreate Studio window from tray: {err}"
                );
                return;
            }
        }
        self.hidden_to_tray = false;
        if let Some(window) = self.window.as_ref() {
            window.set_visible(true);
            window.set_minimized(false);
            window.focus_window();
        }
        greencam_io::shell::activate_app();
        self.update_attention();
        self.ctx.request_repaint();
    }

    /// Rebuild the main Studio window, `wgpu::Surface`, and `egui_winit::State`
    /// after hiding to tray on Wayland (keeping the running pipeline, GPU
    /// device/queue, controller, and `egui::Context` intact).
    fn recreate_main_window(&mut self, event_loop: &ActiveEventLoop) -> Result<(), String> {
        let (dirty, appearance_mode) = self
            .frontend
            .with_controller(|ctrl| (ctrl.is_dirty(), ctrl.prefs().appearance));
        let a11y = greencam_io::shell::query_system_accessibility();
        let os_appearance = greencam_io::shell::query_system_appearance();
        let is_dark = resolve_is_dark(appearance_mode, os_appearance);
        let chrome_appearance = if is_dark {
            greencam_io::shell::SystemAppearance::Dark
        } else {
            greencam_io::shell::SystemAppearance::Light
        };
        let saved_size = self
            .hidden_window_size
            .filter(|s| s[0] > 0 && s[1] > 0)
            .map(|[w, h]| winit::dpi::LogicalSize::new(f64::from(w), f64::from(h)))
            .or_else(|| {
                self.frontend
                    .with_controller(|ctrl| saved_initial_size(ctrl.prefs()))
            });
        let monitor = event_loop
            .primary_monitor()
            .map(|m| m.size().to_logical::<f64>(m.scale_factor()));
        let mut attrs = WindowAttributes::default()
            .with_title(if dirty { TITLE_DIRTY } else { TITLE_CLEAN })
            .with_visible(false)
            .with_inner_size(initial_window_size(saved_size, monitor));
        if let Some((icon, _)) = load_app_icon() {
            attrs = attrs.with_window_icon(Some(icon));
        }
        let attrs =
            greencam_io::shell::configure_window_attributes(attrs, a11y.reduce_transparency);
        let window: Arc<Window> = Arc::new(
            event_loop
                .create_window(attrs)
                .map_err(|err| format!("window creation failed: {err}"))?,
        );
        let chrome_metrics = greencam_io::shell::apply_window_chrome(
            window.as_ref(),
            chrome_appearance,
            a11y.reduce_transparency,
        );

        let (instance, adapter, device, queue) = self.port.with(|p| {
            let ctx = p.engine().ctx();
            (
                ctx.instance().clone(),
                ctx.adapter().clone(),
                ctx.device().clone(),
                ctx.queue().clone(),
            )
        });
        let surface = instance
            .create_surface(Arc::clone(&window))
            .map_err(|err| format!("surface creation failed: {err}"))?;
        let caps = surface.get_capabilities(&adapter);
        let size = window.inner_size();

        let prev_format = self.presenter.surface_format();
        let window_for_factory = Arc::clone(&window);
        let factory: SurfaceFactory = Box::new(move || {
            instance
                .create_surface(Arc::clone(&window_for_factory))
                .map(|s| Box::new(WgpuSurfaceApi::new(s)) as Box<dyn SurfaceApi>)
                .map_err(|err| PresenterError::SurfaceCreation(err.to_string()))
        });
        let prefer_translucent = chrome_metrics.supports_vibrancy && !a11y.reduce_transparency;
        self.presenter.set_surface_factory(Some(factory));
        self.presenter
            .attach_surface_with_alpha(
                Box::new(WgpuSurfaceApi::new(surface)),
                &caps,
                (size.width, size.height),
                prefer_translucent,
            )
            .map_err(|err| format!("surface configure failed: {err}"))?;
        if self.presenter.surface_format() != prev_format {
            self.backend
                .rebuild_on_device_lost(&device, &queue, self.presenter.surface_format());
        }
        self.apply_resolved_chrome(appearance_mode, is_dark, a11y, chrome_metrics);

        let mut winit_state = egui_winit::State::new(
            self.ctx.clone(),
            ViewportId::ROOT,
            &window,
            Some(window.scale_factor() as f32),
            window.theme(),
            Some(device.limits().max_texture_dimension_2d as usize),
        );
        winit_state.init_accesskit(event_loop, &window, self.proxy.clone());
        self.frontend
            .attach_window(Arc::clone(&window), winit_state);
        self.window = Some(window);
        self.needs_first_paint = true;
        self.focused = true;
        self.occluded = false;
        let _ = self.rebind_preview_slots();
        Ok(())
    }

    /// Save the final inner size in logical points (UI-2), report a failure,
    /// then exit either way.
    fn exit_with_remembered_size(&mut self, event_loop: &ActiveEventLoop) {
        // Remove the tray icon and transient notice immediately before exiting.
        self.tray_toast = None;
        self.tray.take();
        if self.preview_window.is_some() {
            self.close_preview_window();
        }
        let (skip_size_save, size) = match self.window.as_ref() {
            Some(window) => {
                let size = logical_window_size(window.inner_size(), window.scale_factor());
                let skip = if self.hidden_to_tray {
                    Some(true)
                } else {
                    window.is_minimized()
                };
                (skip, size)
            }
            None => match self.hidden_window_size {
                Some(size) => (Some(false), size),
                None => (Some(true), [0, 0]),
            },
        };
        let result = finish_exit_with_size_save(
            skip_size_save,
            size,
            |size| {
                self.frontend
                    .with_controller(|ctrl| ctrl.remember_window_size(size))
            },
            || event_loop.exit(),
        );
        if let Err(err) = result {
            greencam_core::gc_error!(
                greencam_core::LogChannel::Ui,
                "failed to remember window size: {err}"
            );
        }
    }

    /// Open or focus the single M10 popup. Creation is attempted only after
    /// the typed effect has passed the OS-blind activation predicate.
    fn open_preview_window(&mut self, event_loop: &ActiveEventLoop) -> Result<(), String> {
        if let Some(popup) = self.preview_window.as_ref() {
            popup.window.focus_window();
            self.request_popup_repaint();
            self.frontend
                .with_controller(|ctrl| ctrl.set_preview_window_live(true));
            return Ok(());
        }
        if self.device_handover_required() {
            return Err(
                "GPU recovery is in progress; try Start again after preview resumes".to_owned(),
            );
        }
        let (preset, orientation) = self
            .frontend
            .with_controller(|ctrl| (ctrl.output_preset(), ctrl.output_orientation()));
        let (instance, adapter, device, queue) = self.port.with(|p| {
            let ctx = p.engine().ctx();
            (
                ctx.instance().clone(),
                ctx.adapter().clone(),
                ctx.device().clone(),
                ctx.queue().clone(),
            )
        });
        let popup = PreviewWindow::create(
            event_loop,
            &instance,
            &adapter,
            &device,
            &queue,
            preset,
            orientation,
        )?;
        self.preview_window = Some(popup);
        let _ = self.rebind_preview_slots();
        self.request_popup_repaint();
        self.frontend
            .with_controller(|ctrl| ctrl.set_preview_window_live(true));
        self.ctx.request_repaint();
        Ok(())
    }

    /// Drop the popup without sending an output-sink command.
    fn close_preview_window(&mut self) {
        self.preview_window.take();
        self.popup_retry_used = false;
        self.popup_repaint = false;
        self.frontend
            .with_controller(|ctrl| ctrl.set_preview_window_live(false));
        self.ctx.request_repaint();
    }

    /// Execute effects outside the frame tick (mirrors
    /// `AppRuntime::dispatch_effects`).
    fn dispatch_effects(&mut self, effects: Vec<AppEffect>, event_loop: &ActiveEventLoop) {
        for effect in effects {
            match effect {
                AppEffect::UnquarantineShader(plugin_id) => {
                    self.port.with(|p| p.unquarantine_shader(&plugin_id));
                }
                AppEffect::ResetTrappedPlugin(plugin_id) => {
                    self.port.with(|p| p.reset_trapped_plugin(&plugin_id));
                }
                AppEffect::ReconfigureCapture(req) => {
                    self.port.with(|p| p.reconfigure_capture(req));
                }
                AppEffect::SendOutputCmd(cmd) => {
                    match &cmd {
                        OutputCmd::Start { sink_id, layout }
                            if sink_id != greencam_io::host::PREVIEW_SINK_ID
                                && layout.height > layout.width =>
                        {
                            self.portrait_vcam_start_pending = true;
                        }
                        OutputCmd::Stop => {
                            self.portrait_vcam_start_pending = false;
                        }
                        _ => {}
                    }
                    self.port.with(|p| p.send_output_cmd(cmd));
                }
                AppEffect::OpenPreviewWindow => {
                    if let Err(err) = self.open_preview_window(event_loop) {
                        greencam_core::gc_error!(greencam_core::LogChannel::Ui, "{err}");
                        self.frontend
                            .with_controller(|ctrl| ctrl.set_preview_window_live(false));
                    }
                }
                AppEffect::ClosePreviewWindow => self.close_preview_window(),
                AppEffect::QuitNow => self.exit_with_remembered_size(event_loop),
                AppEffect::CopyToClipboard(text) => self.ctx.copy_text(text),
                AppEffect::OpenRvmDirPicker => self.spawn_rvm_picker(),
                AppEffect::OpenPluginFilePicker {
                    instance_id,
                    param_name,
                    extensions,
                } => self.spawn_file_picker(instance_id, param_name, extensions),
                AppEffect::OpenExternalUrl(url) => {
                    self.ctx.open_url(egui::OpenUrl::new_tab(url));
                }
                AppEffect::OpenModelFilePicker { target } => {
                    self.spawn_model_file_picker(target);
                }
                AppEffect::StartModelDownload(model_id) => {
                    self.port.with(|p| {
                        p.model_manager_action(crate::app::port::ModelManagerAction::Download(
                            model_id,
                        ));
                    });
                }
                AppEffect::CancelModelDownload(model_id) => {
                    self.port.with(|p| {
                        p.model_manager_action(crate::app::port::ModelManagerAction::Cancel(
                            model_id,
                        ));
                    });
                }
                AppEffect::DeleteModel(model_id) => {
                    self.port.with(|p| {
                        p.model_manager_action(crate::app::port::ModelManagerAction::Delete(
                            model_id,
                        ));
                    });
                }
                AppEffect::SelectAiModel {
                    model_id,
                    user_path,
                } => {
                    self.port.with(|p| {
                        p.model_manager_action(crate::app::port::ModelManagerAction::Select {
                            model_id,
                            user_path,
                        });
                    });
                }
                AppEffect::StartPluginInstall {
                    url,
                    target_subpath,
                } => {
                    self.port.with(|p| {
                        p.plugin_manager_action(
                            crate::app::port::PluginManagerAction::StartInstall {
                                url,
                                target_subpath,
                            },
                        );
                    });
                }
                AppEffect::ConfirmRepoPluginSelection {
                    job_id,
                    selected_ids,
                } => {
                    self.port.with(|p| {
                        p.plugin_manager_action(
                            crate::app::port::PluginManagerAction::ConfirmRepoSelection {
                                job_id,
                                selected_ids,
                            },
                        );
                    });
                }
                AppEffect::DiscardRepoPluginSelection { job_id } => {
                    self.port.with(|p| {
                        p.plugin_manager_action(
                            crate::app::port::PluginManagerAction::DiscardRepoSelection { job_id },
                        );
                    });
                }
                AppEffect::CancelPluginInstall { job_id } => {
                    self.port.with(|p| {
                        p.plugin_manager_action(
                            crate::app::port::PluginManagerAction::CancelInstall { job_id },
                        );
                    });
                }
                AppEffect::UninstallPlugin { plugin_id } => {
                    self.port.with(|p| {
                        p.plugin_manager_action(crate::app::port::PluginManagerAction::Uninstall {
                            plugin_id,
                        });
                    });
                }
                AppEffect::CheckPluginUpdates => {
                    self.port.with(|p| {
                        p.plugin_manager_action(
                            crate::app::port::PluginManagerAction::CheckUpdates,
                        );
                    });
                }
                AppEffect::CancelPluginUpdateCheck => {
                    self.port.with(|p| {
                        p.plugin_manager_action(
                            crate::app::port::PluginManagerAction::CancelUpdateCheck,
                        );
                    });
                }
                AppEffect::LaunchVcamSetupHelper => {
                    // Synchronous apply: any in-flight worker result is now stale.
                    self.deps_check.note_sync_apply();
                    self.frontend.open_system_setup(diagnose_system_deps());
                    self.ctx.request_repaint();
                }
                AppEffect::DragWindow => {
                    if let Some(window) = self.window.as_ref() {
                        let _ = window.drag_window();
                    }
                }
                AppEffect::ToggleWindowZoom => {
                    if let Some(window) = self.window.as_ref() {
                        window.set_maximized(!window.is_maximized());
                    }
                }
            }
        }
    }

    /// Re-query OS appearance and accessibility preferences, reapply native
    /// window chrome, resolve the dual-polarity theme, and update swapchain
    /// clear color (transparent only when vibrancy + PreMultiplied are active).
    fn sync_appearance_and_chrome(&mut self) {
        let mode = self
            .frontend
            .with_controller(|ctrl| ctrl.prefs().appearance);
        let os_appearance = greencam_io::shell::query_system_appearance();
        let a11y = greencam_io::shell::query_system_accessibility();
        let is_dark = resolve_is_dark(mode, os_appearance);
        let chrome_appearance = if is_dark {
            greencam_io::shell::SystemAppearance::Dark
        } else {
            greencam_io::shell::SystemAppearance::Light
        };
        let metrics = if let Some(window) = self.window.as_ref() {
            greencam_io::shell::apply_window_chrome(
                window.as_ref(),
                chrome_appearance,
                a11y.reduce_transparency,
            )
        } else {
            self.chrome_metrics
        };
        self.apply_resolved_chrome(mode, is_dark, a11y, metrics);
    }

    fn apply_resolved_chrome(
        &mut self,
        mode: crate::app::AppearanceMode,
        is_dark: bool,
        a11y: greencam_io::shell::SystemAccessibility,
        metrics: greencam_io::shell::WindowChromeMetrics,
    ) {
        self.last_appearance_mode = mode;
        self.a11y = a11y;
        self.chrome_metrics = metrics;
        self.frontend.shell.titlebar_leading_inset_pts = metrics.titlebar_leading_inset_pts;
        theme::apply_theme(
            &self.ctx,
            is_dark,
            a11y.reduce_transparency,
            a11y.reduce_motion,
        );
        let palette = if is_dark {
            theme::ThemePalette::dark()
        } else {
            theme::ThemePalette::light()
        };
        let translucent = metrics.supports_vibrancy
            && !a11y.reduce_transparency
            && self.presenter.is_translucent();
        let clear = if translucent {
            wgpu::Color::TRANSPARENT
        } else {
            wgpu_color_from_color32(palette.bg_window)
        };
        self.backend.set_clear_color(clear);
    }

    /// Push live state to the OS tray menu only when it changes.
    fn sync_tray_state(&mut self) {
        let Some(tray) = self.tray.as_ref() else {
            return;
        };
        let (active_look, saved_looks, output_active) = self.frontend.with_controller(|ctrl| {
            let active = ctrl.look_name().to_owned();
            let saved = ctrl.list_looks().unwrap_or_default();
            let live = ctrl.preview_window_live() || ctrl.active_sink().is_some();
            (active, saved, live)
        });
        let status_label = match &self.last_sink_state {
            SinkState::Ready if output_active => "Live".to_owned(),
            SinkState::Ready => "Ready".to_owned(),
            SinkState::NeedsSystemInstall { .. } => "Setup required".to_owned(),
            SinkState::PermissionDenied { .. } => "Permission denied".to_owned(),
            SinkState::DeviceBusy => "Busy".to_owned(),
            SinkState::DeviceLost => "Device lost".to_owned(),
            SinkState::ProducerNotConnected => "Not connected".to_owned(),
            SinkState::GpuDeviceLost => "GPU lost".to_owned(),
        };
        let state = greencam_io::shell::TrayQuickState {
            status_label,
            camera_enabled: self.camera_enabled,
            output_active,
            active_look,
            saved_looks,
        };
        if self.last_tray_state.as_ref() != Some(&state) {
            tray.update_state(&state);
            self.last_tray_state = Some(state);
        }
    }

    /// Toggle virtual-camera output (or preview popup) from tray / menu bar.
    fn toggle_output_from_tray(&mut self) {
        let is_live = self
            .frontend
            .with_controller(|ctrl| ctrl.preview_window_live() || ctrl.active_sink().is_some());
        if is_live {
            let preview_live = self
                .frontend
                .with_controller(|ctrl| ctrl.preview_window_live());
            if preview_live {
                self.frontend
                    .with_controller(|ctrl| ctrl.set_preview_window_live(false));
                self.close_preview_window();
            } else {
                self.port.with(|p| p.send_output_cmd(OutputCmd::Stop));
            }
        } else {
            let (sink_id, resolution, orientation) = self.frontend.with_controller(|ctrl| {
                (
                    ctrl.prefs().sink_id.clone(),
                    ctrl.prefs().output_resolution,
                    ctrl.output_orientation(),
                )
            });
            if let Some(sink_id) = sink_id
                .as_deref()
                .filter(|id| *id != greencam_io::host::PREVIEW_SINK_ID)
            {
                let layout = StudioShell::output_preset_layout(resolution, orientation);
                self.port.with(|p| {
                    p.send_output_cmd(OutputCmd::Start {
                        sink_id: sink_id.to_owned(),
                        layout,
                    });
                });
                self.frontend
                    .with_controller(|ctrl| ctrl.note_activation_requested());
            } else {
                self.frontend
                    .with_controller(|ctrl| ctrl.set_preview_window_live(true));
                self.ctx.request_repaint();
            }
        }
        self.sync_tray_state();
        self.ctx.request_repaint();
    }

    /// Handle native Studio menu-bar commands (`greencam_io::shell::ShellCommand`).
    fn handle_shell_command(
        &mut self,
        cmd: greencam_io::shell::ShellCommand,
        event_loop: &ActiveEventLoop,
    ) {
        use greencam_io::shell::ShellCommand;
        match cmd {
            ShellCommand::Settings => {
                self.frontend.shell.region = crate::frontend::egui::panels::StudioRegion::IoBar;
            }
            ShellCommand::SaveLook => {
                let name = self
                    .frontend
                    .with_controller(|ctrl| ctrl.look_name().to_owned());
                if name == crate::app::persistence::DEFAULT_LOOK {
                    self.frontend.shell.layer_stack.look_edit = Some(
                        crate::frontend::egui::panels::layer_stack::LookEdit::SaveAs {
                            buf: String::new(),
                        },
                    );
                } else {
                    self.apply_commands(
                        vec![UiCommand::Look(crate::app::command::LookAction::Save {
                            name,
                        })],
                        event_loop,
                    );
                }
            }
            ShellCommand::SaveLookAs => {
                self.frontend.shell.layer_stack.look_edit = Some(
                    crate::frontend::egui::panels::layer_stack::LookEdit::SaveAs {
                        buf: String::new(),
                    },
                );
            }
            ShellCommand::RevertLook => {
                self.apply_commands(
                    vec![UiCommand::Look(crate::app::command::LookAction::Revert)],
                    event_loop,
                );
            }
            ShellCommand::AddLayer | ShellCommand::OpenPluginManager => {
                self.frontend
                    .shell
                    .plugin_manager_modal
                    .open_on(Some(crate::app::command::PluginManagerTab::Installed));
            }
            ShellCommand::ToggleOutput => {
                self.toggle_output_from_tray();
            }
            ShellCommand::ToggleDiagnostics => {
                self.frontend.with_controller(|ctrl| {
                    let mut prefs = ctrl.prefs().clone();
                    prefs.diagnostics_open = !prefs.diagnostics_open;
                    let _ = ctrl.apply_device_prefs(prefs);
                });
            }
            ShellCommand::ToggleGuides => {
                self.frontend.shell.viewport_guides = !self.frontend.shell.viewport_guides;
            }
            ShellCommand::FitWindow => {
                if let Some(req) = self.frontend.window_lock_geometry() {
                    if let Some(applied) = self.apply_window_lock(&req, event_loop) {
                        let _ = self.apply_immediate_resize(applied);
                    }
                }
            }
            ShellCommand::OpenModelManager => {
                self.frontend.shell.model_manager_modal.open_for(None);
            }
            ShellCommand::OpenHelp => {
                self.ctx.open_url(egui::OpenUrl::new_tab(
                    "https://github.com/nhtua/greencam/issues",
                ));
            }
        }
        self.ctx.request_repaint();
    }

    /// Apply frozen commands directly (picker results fed back off-tick).
    fn apply_commands(&mut self, cmds: Vec<UiCommand>, event_loop: &ActiveEventLoop) {
        let effects = self.frontend.with_controller(|ctrl| {
            let mut effects = Vec::new();
            for cmd in cmds {
                effects.extend(ctrl.apply(cmd));
            }
            effects
        });
        self.dispatch_effects(effects, event_loop);
    }

    fn update_attention(&mut self) {
        self.governor.set_attention(self.attention());
    }

    fn attention(&self) -> WindowAttention {
        if self.occluded || self.hidden_to_tray {
            WindowAttention::Occluded
        } else if self.focused {
            WindowAttention::Focused
        } else {
            WindowAttention::Unfocused
        }
    }

    fn update_window_title(&mut self) {
        let Some(window) = self.window.as_ref() else {
            return;
        };
        let dirty = self.frontend.with_controller(|ctrl| ctrl.is_dirty());
        window.set_title(if dirty { TITLE_DIRTY } else { TITLE_CLEAN });
    }

    /// Whether a surface configure must wait for the device handover. The
    /// zero generation is the startup case: there is no old device to protect.
    fn device_handover_required(&self) -> bool {
        if self.tdr_pending {
            return true;
        }
        let main_generation = self.presenter.device_generation();
        let popup_generation = self
            .preview_window
            .as_ref()
            .map(|popup| popup.presenter.device_generation());
        self.port.with(|p| {
            let ctx = p.engine().ctx();
            ctx.is_device_lost()
                || (main_generation != 0 && ctx.generation() != main_generation)
                || popup_generation
                    .is_some_and(|generation| generation != 0 && ctx.generation() != generation)
        })
    }

    /// Whether any render-side state can invalidate the current preview
    /// bindings. This is checked on UI-only ticks too: device loss does not
    /// require a capture arrival, and a popup expose must not bypass it.
    fn preview_sync_required(&self) -> bool {
        let main = (
            self.presenter.device_generation(),
            self.presenter.target_generation(),
        );
        let popup = self.preview_window.as_ref().map(|popup| {
            (
                popup.presenter.device_generation(),
                popup.presenter.target_generation(),
            )
        });
        self.port.with(|p| {
            let engine = p.engine();
            let device_generation = engine.ctx().generation();
            let target_generation = engine.target_generation();
            let views_ready =
                complete_preview_views(PREVIEW_SLOTS.map(|slot| engine.preview_view(slot)))
                    .is_some();
            preview_sync_needed(
                engine.ctx().is_device_lost(),
                views_ready,
                (device_generation, target_generation),
                main,
                popup,
            )
        })
    }

    fn preview_views_ready(&self) -> bool {
        self.port.with(|p| {
            let engine = p.engine();
            complete_preview_views(PREVIEW_SLOTS.map(|slot| engine.preview_view(slot))).is_some()
        })
    }

    /// Rebind all three slots as one transaction. If any view is absent, bind
    /// nothing and report that the handover must be retried.
    fn rebind_preview_slots(&mut self) -> bool {
        let views = self.port.with(|p| {
            let engine = p.engine();
            PREVIEW_SLOTS.map(|slot| engine.preview_view(slot).cloned())
        });
        let Some(views) = complete_preview_views(views) else {
            return false;
        };
        for (slot, view) in PREVIEW_SLOTS.into_iter().zip(views) {
            self.backend.bind_external_texture(slot, &view);
            if let Some(popup) = self.preview_window.as_mut() {
                popup.backend.bind_external_texture(slot, &view);
            }
        }
        true
    }

    /// Finding 7: complete the TDR handover once the engine recovered —
    /// presenter reconfigure on the NEW device → backend atlas rebuild → all
    /// preview slot rebinds (strictly ordered, mirroring
    /// [`crate::surface::AppRuntime::recover_tdr`]). No cross-device command
    /// ever reaches the old handles. Returns false without changing anything
    /// when the fresh views are not ready.
    fn finish_tdr_recovery(&mut self, device_generation: u64, target_generation: u64) -> bool {
        self.tray_toast = None;
        if !self.preview_views_ready() {
            return false;
        }
        let (device, queue) = self.port.with(|p| {
            let ctx = p.engine().ctx();
            (ctx.device().clone(), ctx.queue().clone())
        });
        self.presenter.reconfigure_for_tdr(
            device.clone(),
            queue.clone(),
            device_generation,
            target_generation,
        );
        // A resize event during recovery deferred its configure. Apply the
        // latest size only after the presenter has adopted the new device.
        if let Some(window) = self.window.as_ref() {
            let main_size = window.inner_size();
            self.presenter
                .reconfigure_for_size((main_size.width, main_size.height));
        }
        self.backend
            .rebuild_on_device_lost(&device, &queue, self.presenter.surface_format());
        if let Some(popup) = self.preview_window.as_mut() {
            let popup_size = popup.window.inner_size();
            popup.presenter.reconfigure_for_tdr(
                device.clone(),
                queue.clone(),
                device_generation,
                target_generation,
            );
            popup
                .presenter
                .reconfigure_for_size((popup_size.width, popup_size.height));
            popup
                .backend
                .rebuild_on_device_lost(&device, &queue, popup.presenter.surface_format());
        }
        if !self.rebind_preview_slots() {
            return false;
        }
        // Finding 29: re-hand the fresh worker handles — the Capture Thread
        // still holds the old writer (dropped ring) and the Output Thread
        // only re-hands on explicit Attach; without this both stall after an
        // otherwise successful rebuild.
        self.port.with(|p| p.renew_worker_handles());
        // Re-arm the one-shot loss log for the next recovery cycle.
        self.tdr_reported = false;
        true
    }

    fn note_present(&mut self, now: Instant) {
        self.present_count = self.present_count.saturating_add(1);
        let elapsed = now.saturating_duration_since(self.fps_window_start);
        if elapsed >= Duration::from_secs(1) {
            self.present_fps = self.present_count as f32 / elapsed.as_secs_f32().max(0.001);
            self.present_count = 0;
            self.fps_window_start = now;
        }
    }

    fn report_device_lost(&mut self, msg: &str) {
        if !self.tdr_reported {
            self.tdr_reported = true;
            greencam_core::gc_error!(
                greencam_core::LogChannel::Gpu,
                "GPU device lost ({msg}); recovering — preview paused until recovery completes"
            );
        }
    }

    fn set_wait_until(&mut self, event_loop: &ActiveEventLoop, now: Instant) {
        // Finding 11: never collapse a pending egui repaint to "now" — wait
        // at most the cadence interval, and at the repaint's recorded
        // deadline when it is sooner (an immediate request records `now`, so
        // it still wakes at once; a delayed one is honored).
        let mut deadline = now + self.governor.target_interval();
        if !self.tdr_pending {
            if let Some(d) = self.repaint_deadline() {
                deadline = deadline.min(d);
            }
            if self.popup_repaint {
                // Popup expose/resize and surface retry are independent of the
                // main governor's idle interval. While recovery is pending,
                // however, immediate repaints must not become a busy loop.
                deadline = now;
            }
            if let Some(toast) = self.tray_toast.as_ref() {
                deadline = deadline.min(toast.dismiss_at);
                if toast.needs_paint {
                    deadline = now;
                }
            }
        }
        event_loop.set_control_flow(ControlFlow::WaitUntil(deadline));
    }

    // -- native pickers (non-blocking: rfd on a worker thread) --------------

    fn spawn_rvm_picker(&self) {
        let proxy = self.proxy.clone();
        thread::spawn(move || {
            let path = rfd::FileDialog::new()
                .set_title("Select RVM weights directory")
                .pick_folder();
            let _ = proxy.send_event(AppEvent::RvmDirPicked(path));
        });
    }

    fn spawn_model_file_picker(&self, target: ModelPickerTarget) {
        let proxy = self.proxy.clone();
        thread::spawn(move || {
            let dialog = match target {
                ModelPickerTarget::Rvm => rfd::FileDialog::new()
                    .set_title("Select RVM ONNX model file")
                    .add_filter("ONNX model", &["onnx"]),
                ModelPickerTarget::CustomOnnx => rfd::FileDialog::new()
                    .set_title("Select ONNX or BEN3 checkpoint file")
                    .add_filter("ONNX or BEN3 model", &["onnx", "pth", "safetensors"]),
            };
            let path = dialog.pick_file();
            let _ = proxy.send_event(AppEvent::ModelFilePicked { target, path });
        });
    }

    fn spawn_file_picker(&self, instance_id: u64, param_name: String, extensions: Vec<String>) {
        let proxy = self.proxy.clone();
        thread::spawn(move || {
            let mut dialog = rfd::FileDialog::new().set_title("Select layer asset file");
            if !extensions.is_empty() {
                dialog = dialog.add_filter("Layer assets", &extensions);
            }
            let path = dialog.pick_file();
            let dimensions = path
                .as_deref()
                .and_then(greencam_gpu::texture::probe_asset_dimensions);
            let _ = proxy.send_event(AppEvent::PluginFilePicked {
                instance_id,
                param_name,
                path,
                dimensions,
            });
        });
    }

    fn apply_picked_layer_file(
        &mut self,
        instance_id: u64,
        param_name: String,
        path: PathBuf,
        dimensions: Option<(u32, u32)>,
        event_loop: &ActiveEventLoop,
    ) {
        let mut commands = vec![UiCommand::SetLayerParam {
            instance_id,
            name: param_name,
            value: ParamValue::File(Some(path)),
        }];
        if let Some((img_w, img_h)) = dimensions {
            let rect_cmd = self.frontend.with_controller(|ctrl| {
                let (pos_param, size_param) = ctrl.rect_param_pair(instance_id)?;
                let (out_w, out_h) = match ctrl.prefs().output_resolution {
                    360 => greencam_core::OutputPreset::P360,
                    720 => greencam_core::OutputPreset::P720,
                    _ => greencam_core::OutputPreset::P1080,
                }
                .dimensions_for(ctrl.output_orientation());
                let [x, y, w, h] =
                    crate::app::viewport_math::centered_rect_for_image(img_w, img_h, out_w, out_h);
                Some(UiCommand::UpdateLayerRect {
                    instance_id,
                    pos_param,
                    pos: [x, y],
                    size_param,
                    size: [w, h],
                    dragging: false,
                })
            });
            if let Some(cmd) = rect_cmd {
                commands.push(cmd);
            }
        }
        self.apply_commands(commands, event_loop);
        // F39: the applied param changed layer state — schedule the pass that shows it.
        self.ctx.request_repaint();
    }

    fn dispatch_gif_requests(
        &mut self,
        requests: Vec<crate::frontend::egui::panels::GifShellRequest>,
    ) {
        use crate::app::giphy::{
            default_gif_download_dir, delete_downloaded_gifs, download_gif_to_dir,
            fetch_thumbnail_rgba, list_downloaded_gifs, load_local_thumbnail_rgba, search_giphy,
            slugify_query, GiphyClientConfig, GiphyError,
        };
        use crate::frontend::egui::panels::GifShellRequest;

        for req in requests {
            match req {
                GifShellRequest::Search {
                    generation,
                    query,
                    kind,
                    page,
                } => {
                    let Some(slug) = slugify_query(&query) else {
                        self.frontend.apply_gif_search_result(
                            generation,
                            page,
                            Err(GiphyError::EmptyQuery.to_string()),
                        );
                        self.ctx.request_repaint();
                        continue;
                    };
                    if let Some(cached) = self.giphy_cache.get(&slug, kind, page) {
                        self.frontend.apply_gif_search_result(
                            generation,
                            page,
                            Ok(cached.to_vec()),
                        );
                        self.ctx.request_repaint();
                        continue;
                    }
                    let now = Instant::now();
                    if let Some(secs) = self.giphy_limiter.blocked_remaining_secs(now) {
                        self.frontend.apply_gif_search_result(
                            generation,
                            page,
                            Err(GiphyError::RateLimited {
                                retry_after_secs: Some(secs),
                            }
                            .to_string()),
                        );
                        self.ctx.request_repaint();
                        continue;
                    }
                    let pace_wait = match self.giphy_limiter.check_allowed(now) {
                        Ok(()) => Duration::ZERO,
                        Err(wait) => wait,
                    };
                    self.giphy_limiter.record_request(now + pace_wait);
                    let proxy = self.proxy.clone();
                    thread::spawn(move || {
                        if !pace_wait.is_zero() {
                            thread::sleep(pace_wait);
                        }
                        let result =
                            search_giphy(&GiphyClientConfig::default(), &query, kind, page);
                        let _ = proxy.send_event(AppEvent::GifSearchFinished {
                            generation,
                            slug,
                            kind,
                            page,
                            result,
                        });
                    });
                }
                GifShellRequest::FetchThumbnail {
                    id,
                    preview_url,
                    fallback_url,
                } => {
                    if self
                        .giphy_limiter
                        .blocked_remaining_secs(Instant::now())
                        .is_some()
                    {
                        self.frontend.apply_gif_thumbnail(id, None);
                        continue;
                    }
                    let proxy = self.proxy.clone();
                    thread::spawn(move || {
                        let (decoded, rate_limited) =
                            match fetch_thumbnail_rgba(&preview_url, &fallback_url, false) {
                                Ok(thumb) => (Some(thumb), None),
                                Err(GiphyError::RateLimited { retry_after_secs }) => {
                                    (None, Some(retry_after_secs))
                                }
                                Err(_) => (None, None),
                            };
                        let _ = proxy.send_event(AppEvent::GifThumbnailDecoded {
                            id,
                            decoded,
                            rate_limited,
                        });
                    });
                }
                GifShellRequest::DownloadAndSelect {
                    instance_id,
                    param_name,
                    item,
                } => {
                    let proxy = self.proxy.clone();
                    let dest_dir = default_gif_download_dir();
                    thread::spawn(move || {
                        let result = download_gif_to_dir(&item, &dest_dir, false).map(|path| {
                            let dims = greencam_gpu::texture::probe_asset_dimensions(&path);
                            (path, dims)
                        });
                        let _ = proxy.send_event(AppEvent::GifDownloaded {
                            instance_id,
                            param_name,
                            result,
                        });
                    });
                }
                GifShellRequest::ListDownloaded => {
                    let proxy = self.proxy.clone();
                    let dest_dir = default_gif_download_dir();
                    thread::spawn(move || {
                        let items = list_downloaded_gifs(&dest_dir);
                        let _ = proxy.send_event(AppEvent::GifDownloadedListLoaded(items));
                    });
                }
                GifShellRequest::LoadLocalThumbnail { id, path } => {
                    let proxy = self.proxy.clone();
                    thread::spawn(move || {
                        let decoded = load_local_thumbnail_rgba(&path).ok();
                        let _ = proxy.send_event(AppEvent::GifThumbnailDecoded {
                            id,
                            decoded,
                            rate_limited: None,
                        });
                    });
                }
                GifShellRequest::SelectDownloaded {
                    instance_id,
                    param_name,
                    path,
                } => {
                    let proxy = self.proxy.clone();
                    thread::spawn(move || {
                        let dims = greencam_gpu::texture::probe_asset_dimensions(&path);
                        let _ = proxy.send_event(AppEvent::GifDownloaded {
                            instance_id,
                            param_name,
                            result: Ok((path, dims)),
                        });
                    });
                }
                GifShellRequest::DeleteDownloaded(ids) => {
                    let proxy = self.proxy.clone();
                    let dest_dir = default_gif_download_dir();
                    thread::spawn(move || {
                        let _ = delete_downloaded_gifs(&ids, &dest_dir);
                        let items = list_downloaded_gifs(&dest_dir);
                        let _ = proxy.send_event(AppEvent::GifDownloadedListLoaded(items));
                    });
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Startup helpers
// ---------------------------------------------------------------------------

/// Initial capture request from persisted prefs + the `--mock` flag.
fn initial_capture_req(prefs: &DeviceViewPrefs, mock: bool) -> CaptureReq {
    let (width, height) = initial_capture_dims(prefs);
    CaptureReq {
        device_id: if mock {
            Some(MOCK_DEVICE_ID.to_owned())
        } else {
            prefs.camera_id.clone()
        },
        width,
        height,
        fps: prefs.capture_fps.max(1),
        preferred_formats: vec![FrameFormat::Yuyv, FrameFormat::Nv12],
        // Finding 17: the capture-mode control's codec preference drives
        // negotiation — MJPG ranks ahead when the user picked MJPG.
        prefer_mjpg: prefs.capture_mjpg,
    }
}

/// Persisted output resolution → physical capture dimensions (16:9).
fn initial_capture_dims(prefs: &DeviceViewPrefs) -> (u32, u32) {
    match prefs.output_resolution {
        360 => (640, 360),
        720 => (1280, 720),
        _ => (1920, 1080),
    }
}

/// Sink option label: `Preview (In-App)` first, then `Virtual Camera`.
fn sink_name(kind: SinkKind) -> &'static str {
    match kind {
        SinkKind::Preview => StringTable::new().get(StrKey::SinkPreviewName),
        SinkKind::VirtualCamera | SinkKind::Bridge => {
            StringTable::new().get(StrKey::SinkVirtualCameraName)
        }
    }
}

/// Frozen `PreviewSlot` discriminants (`CameraBase = 0`, `TargetA = 1`,
/// `TargetB = 2`); unknown values clamp to `TargetB`.
fn preview_slot_of(value: u32) -> PreviewSlot {
    match value {
        0 => PreviewSlot::CameraBase,
        1 => PreviewSlot::TargetA,
        _ => PreviewSlot::TargetB,
    }
}

/// Finding 11: does this event-loop wakeup schedule a frame tick?
/// Framework-independent (no winit/egui) so tests drive the exact scheduling
/// the window uses. Capture wakeups ([`AppEvent::FrameReady`]) set `arrival`
/// only and never an egui repaint request; a pending repaint schedules a tick
/// only once its recorded deadline is due ([`Studio::repaint_due`]).
fn wake_schedules_tick(
    needs_first_paint: bool,
    arrival: bool,
    repaint_pending: bool,
    repaint_due: bool,
) -> bool {
    needs_first_paint || arrival || (repaint_pending && repaint_due)
}

/// Finding 11: does a capture arrival present? Only arrival-driven presents
/// consult the cadence governor (the governor counts capture frames, not UI
/// repaints); UI-only ticks skip the gate so menus/hover stay responsive.
fn arrival_presents(arrival: bool, governor: &mut PreviewCadenceGovernor, now: Instant) -> bool {
    !arrival || governor.on_capture_frame(now)
}

/// Whether this tick needs the main Studio pass. An arrival is gated by the
/// main governor; a UI-only tick needs an actual egui repaint. A popup-only
/// arrival/repaint therefore never falls through to the Studio frontend.
fn should_run_main_ui(arrival: bool, main_repaint: bool, main_arrival_due: bool) -> bool {
    (arrival && main_arrival_due) || (!arrival && main_repaint)
}

/// A preview handover is complete only when every slot has a view. The `?`
/// operators return `None` before any backend bind can happen.
fn complete_preview_views<T>(views: [Option<T>; 3]) -> Option<[T; 3]> {
    let [camera_base, target_a, target_b] = views;
    Some([camera_base?, target_a?, target_b?])
}

/// Whether a UI-only tick must render to synchronize both presenters. Device
/// loss and missing views are independent of capture arrival.
fn preview_sync_needed(
    device_lost: bool,
    views_ready: bool,
    engine: (u64, u64),
    main: (u64, u64),
    popup: Option<(u64, u64)>,
) -> bool {
    device_lost
        || !views_ready
        || engine != main
        || popup.is_some_and(|generations| generations != engine)
}

/// Recovery and generation changes force a render even without a capture
/// arrival; otherwise a popup-only repaint could present stale GPU handles.
fn recovery_render_due(arrival: bool, recovery_pending: bool, sync_required: bool) -> bool {
    arrival || recovery_pending || sync_required
}

/// Only a successfully reconfigured/recreated popup surface needs an
/// immediate second acquisition; occlusion and dropped frames stay idle.
fn popup_retry_needed(outcome: SurfaceFrameOutcome) -> bool {
    matches!(
        outcome,
        SurfaceFrameOutcome::Reconfigured | SurfaceFrameOutcome::SurfaceRecreated
    )
}

/// Request at most one immediate popup surface retry per recovery cycle.
/// A successful present (or an explicit window repaint) resets the cycle.
fn popup_retry_requested(outcome: SurfaceFrameOutcome, retry_used: &mut bool) -> bool {
    if present_counts(outcome) {
        *retry_used = false;
        return false;
    }
    if popup_retry_needed(outcome) && !*retry_used {
        *retry_used = true;
        return true;
    }
    false
}

/// Finding 41: does a present outcome count toward presented FPS? Only the
/// two successful outcomes — `Presented` and `PresentedSuboptimal` (the
/// presenter returns `PresentedSuboptimal` when the swapchain went suboptimal;
/// it reconfigures on the next tick). Every failed acquisition
/// (`Dropped`/`Reconfigured`/`Occluded`/…) is drop accounting, not a present.
fn present_counts(outcome: SurfaceFrameOutcome) -> bool {
    matches!(
        outcome,
        SurfaceFrameOutcome::Presented | SurfaceFrameOutcome::PresentedSuboptimal
    )
}

/// Finding 41: total preview drops = governor-shed frames (cap/shed/idle)
/// PLUS the presenter's own acquisition drops. Both feed the diagnostics
/// panel's drop count.
fn preview_drop_count(governor: &PreviewCadenceGovernor, presenter_drops: u64) -> u64 {
    governor.frames_dropped().saturating_add(presenter_drops)
}

/// First-pass chrome for the initial window lock. T2's `last_layout` is not
/// available yet; after the first pass, `current_window_fit` remains the sole
/// geometry source. The narrow gutter mirrors T2's private 28 px constant.
fn initial_window_lock_geometry(prefs: &DeviceViewPrefs, logical_width: f32) -> WindowFitRequest {
    const NARROW_GUTTER_PTS: f32 = 28.0;

    let layout = ShellLayout::from_width(logical_width);
    let (left_w, right_w) = StudioShell::rail_widths(layout, prefs);
    let chrome_w_pts = match layout {
        ShellLayout::Wide | ShellLayout::Standard => left_w + right_w,
        ShellLayout::Compact => right_w,
        ShellLayout::Narrow => NARROW_GUTTER_PTS,
    };
    let diag_h = if prefs.diagnostics_open {
        diagnostics::DRAWER_HEIGHT
    } else {
        diagnostics::BAR_HEIGHT
    };
    WindowFitRequest {
        chrome_w_pts,
        chrome_h_pts: io_bar::IO_BAR_HEIGHT + diag_h + viewport::VIEWPORT_TOOLBAR_HEIGHT,
        output_aspect_px: initial_capture_dims(prefs),
    }
}

/// The result of one window-lock resize decision.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum LockAction {
    Keep,
    ConsumeEcho,
    Request(u32, u32),
}

/// Largest per-axis difference, in physical pixels. The lock uses a ±2 px
/// rounding tolerance on each axis; an echo is consumed even when it is outside
/// that tolerance so the caller can explain the refused resize without retrying.
fn window_lock_offset(a: (u32, u32), b: (u32, u32)) -> u32 {
    a.0.abs_diff(b.0).max(a.1.abs_diff(b.1))
}

/// An exactly applied but imprecise lock still needs the explain-once notice.
fn window_lock_echo_needs_explanation(
    current: (u32, u32),
    target: (u32, u32),
    imprecise: bool,
) -> bool {
    imprecise || window_lock_offset(current, target) > 2
}

/// Decide whether a `Resized` is our lock echo or whether a new lock request is
/// needed. `echo` is present only for an event consumed against a pending target;
/// its payload is used by the caller to diagnose an off-tolerance echo.
fn window_lock_action(
    current: (u32, u32),
    echo: Option<(u32, u32)>,
    target: Option<(u32, u32)>,
) -> LockAction {
    if echo.is_some() {
        return LockAction::ConsumeEcho;
    }
    let Some((width, height)) = target else {
        return LockAction::Keep;
    };
    if window_lock_offset(current, (width, height)) <= 2 {
        LockAction::Keep
    } else {
        LockAction::Request(width, height)
    }
}

/// Off-thread Dependencies diagnosis. Every spawn and every synchronous
/// report apply bumps `deps_report_gen`; a worker result applies only when
/// its generation is still current, so a slow result never overwrites a
/// newer report.
#[derive(Debug, Default)]
struct DepsCheck {
    deps_report_gen: u64,
    in_flight: bool,
}

impl DepsCheck {
    /// Re-check: spawn unless a diagnosis is already running.
    fn begin_recheck(&mut self) -> Option<u64> {
        (!self.in_flight).then(|| self.begin_forced())
    }

    /// Spawn unconditionally (post-install); supersedes a running one.
    fn begin_forced(&mut self) -> u64 {
        self.in_flight = true;
        self.deps_report_gen += 1;
        self.deps_report_gen
    }

    /// A report was applied on the UI thread; in-flight results are stale.
    fn note_sync_apply(&mut self) {
        self.deps_report_gen += 1;
    }

    /// A worker result arrived: always clears in-flight; `true` = apply it.
    fn accept(&mut self, generation: u64) -> bool {
        self.in_flight = false;
        generation == self.deps_report_gen
    }
}

/// Only `None` defers an echo; an immediate `Some` must not leave a stale slot.
fn lock_request_has_deferred_echo(applied: Option<(u32, u32)>) -> bool {
    applied.is_none()
}

/// Immediate `request_inner_size` results (such as Wayland floating windows)
/// update `window.inner_size()` without emitting a follow-up `Resized`.
/// Returns the size to reconfigure the swapchain to when nonzero and changed.
fn immediate_resize_reconfigure(
    current_surface: (u32, u32),
    applied: (u32, u32),
) -> Option<(u32, u32)> {
    (applied.0 > 0 && applied.1 > 0 && applied != current_surface).then_some(applied)
}

/// Edge-triggered one-way sync from a streaming Wi-Fi companion into
/// `AppController`. Returns `(prev_orientation, resolution_changed, effective_resolution, sink_id)`.
fn apply_companion_streaming_sync(
    ctrl: &mut AppController,
    last_companion_resolution: &mut Option<u32>,
    orientation: OutputOrientation,
    requested_resolution: u32,
) -> (OutputOrientation, bool, u32, Option<String>) {
    let prev_ori = ctrl.output_orientation();
    ctrl.set_output_orientation(orientation);
    let mut applied_res_change = false;
    if *last_companion_resolution != Some(requested_resolution) {
        *last_companion_resolution = Some(requested_resolution);
        if ctrl.prefs().output_resolution != requested_resolution {
            let mut prefs = ctrl.prefs().clone();
            prefs.output_resolution = requested_resolution;
            let _ = ctrl.apply_device_prefs(prefs);
            applied_res_change = true;
        }
    }
    (
        prev_ori,
        applied_res_change,
        ctrl.prefs().output_resolution,
        ctrl.prefs().sink_id.clone(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_initial_size_returns_valid_logical_dimensions() {
        let prefs = DeviceViewPrefs {
            window_size: Some([1440, 900]),
            ..DeviceViewPrefs::default()
        };
        assert_eq!(
            saved_initial_size(&prefs),
            Some(winit::dpi::LogicalSize::new(1440.0, 900.0))
        );
    }

    #[test]
    fn deps_recheck_starts_once_until_its_result_arrives() {
        let mut check = DepsCheck::default();
        let first = check.begin_recheck().expect("first Re-check spawns");
        assert!(
            check.begin_recheck().is_none(),
            "a second click while running is dropped"
        );
        assert!(check.accept(first), "the current result applies");
        assert!(
            check.begin_recheck().is_some(),
            "the next Re-check spawns again"
        );
    }

    #[test]
    fn deps_stale_generation_is_dropped() {
        // A Re-check result that lands after a synchronous apply is stale.
        let mut check = DepsCheck::default();
        let recheck = check.begin_recheck().expect("spawn");
        check.note_sync_apply();
        assert!(!check.accept(recheck), "stale result after a sync apply");
        assert!(
            check.begin_recheck().is_some(),
            "in-flight is cleared even when dropped"
        );

        // A post-install diagnose supersedes a Re-check still running.
        let mut check = DepsCheck::default();
        let recheck = check.begin_recheck().expect("spawn");
        let post_install = check.begin_forced();
        assert!(!check.accept(recheck), "older Re-check result is dropped");
        assert!(check.accept(post_install), "post-install result applies");
    }

    #[test]
    fn initial_size_clamps_saved_size_to_the_monitor() {
        let monitor = Some(winit::dpi::LogicalSize::new(1512.0, 982.0));
        // An old physical Retina save read as points is clamped to the screen.
        assert_eq!(
            initial_window_size(Some(winit::dpi::LogicalSize::new(2880.0, 1800.0)), monitor),
            winit::dpi::LogicalSize::new(1512.0, 982.0)
        );
        // A size that fits is kept.
        assert_eq!(
            initial_window_size(Some(winit::dpi::LogicalSize::new(1440.0, 900.0)), monitor),
            winit::dpi::LogicalSize::new(1440.0, 900.0)
        );
        // No monitor reported (Wayland): no clamp.
        assert_eq!(
            initial_window_size(Some(winit::dpi::LogicalSize::new(2880.0, 1800.0)), None),
            winit::dpi::LogicalSize::new(2880.0, 1800.0)
        );
        // No saved size: the 1600x1000 default.
        assert_eq!(
            initial_window_size(None, monitor),
            winit::dpi::LogicalSize::new(1600.0, 1000.0)
        );
    }

    #[test]
    fn window_size_saves_and_restores_logical_points() {
        // UI-2: a Retina (2.0) save and a scale-1 save both store points and
        // restore to the same physical size on the same display.
        for (scale, physical, logical) in [
            (2.0, (2880, 1800), [1440, 900]),
            (1.0, (1440, 900), [1440, 900]),
        ] {
            let saved =
                logical_window_size(winit::dpi::PhysicalSize::new(physical.0, physical.1), scale);
            assert_eq!(saved, logical, "scale {scale}");
            let prefs = DeviceViewPrefs {
                window_size: Some(saved),
                ..DeviceViewPrefs::default()
            };
            let restored = saved_initial_size(&prefs).expect("valid saved size");
            assert_eq!(
                restored.to_physical::<u32>(scale),
                winit::dpi::PhysicalSize::new(physical.0, physical.1),
                "scale {scale}"
            );
        }
        // A Retina-saved size opens at the same points on a scale-1 display.
        let saved = logical_window_size(winit::dpi::PhysicalSize::new(2880, 1800), 2.0);
        let prefs = DeviceViewPrefs {
            window_size: Some(saved),
            ..DeviceViewPrefs::default()
        };
        assert_eq!(
            saved_initial_size(&prefs).map(|size| size.to_physical::<u32>(1.0)),
            Some(winit::dpi::PhysicalSize::new(1440, 900))
        );
    }

    #[test]
    fn saved_initial_size_defaults_for_missing_or_zero_dimensions() {
        for window_size in [None, Some([0, 900]), Some([1440, 0]), Some([0, 0])] {
            let prefs = DeviceViewPrefs {
                window_size,
                ..DeviceViewPrefs::default()
            };
            assert_eq!(saved_initial_size(&prefs), None);
        }
    }

    #[test]
    fn exit_save_uses_given_size_and_always_exits() {
        let mut saved = None;
        let mut exited = false;
        let result = finish_exit_with_size_save(
            None,
            [1440, 900],
            |size| {
                saved = Some(size);
                Ok(())
            },
            || exited = true,
        );
        assert!(result.is_ok());
        assert_eq!(saved, Some([1440, 900]));
        assert!(exited);
    }

    #[test]
    fn exit_save_skips_minimized_and_zero_sized_windows() {
        for (minimized, size) in [
            (Some(true), [1440, 900]),
            (None, [0, 900]),
            (Some(false), [1440, 0]),
        ] {
            let mut saves = 0;
            let mut exits = 0;
            let result = finish_exit_with_size_save(
                minimized,
                size,
                |_| {
                    saves += 1;
                    Ok(())
                },
                || exits += 1,
            );
            assert!(result.is_ok());
            assert_eq!(saves, 0, "the save must be skipped");
            assert_eq!(exits, 1, "the requested exit must still happen");
        }
    }

    #[test]
    fn exit_save_returns_failure_after_requesting_exit() {
        let mut exited = false;
        let result = finish_exit_with_size_save(
            Some(false),
            [1440, 900],
            |_| {
                Err(crate::app::persistence::SettingsError::Io(
                    std::io::Error::new(std::io::ErrorKind::PermissionDenied, "read-only settings"),
                ))
            },
            || exited = true,
        );
        assert!(result.is_err());
        assert!(exited, "a save failure must not block quit");
    }

    #[test]
    fn window_close_hides_to_tray_when_available_and_falls_back_when_absent() {
        assert_eq!(decide_window_close(true, false), CloseDecision::HideToTray);
        assert_eq!(decide_window_close(true, true), CloseDecision::HideToTray);
        assert_eq!(decide_window_close(false, false), CloseDecision::ExitNow);
        assert_eq!(
            decide_window_close(false, true),
            CloseDecision::PromptUnsaved
        );
    }

    #[test]
    fn tray_exit_restores_hidden_window_before_prompting_unsaved_look() {
        assert_eq!(decide_tray_exit(true, false), TrayExitDecision::ExitNow);
        assert_eq!(decide_tray_exit(false, false), TrayExitDecision::ExitNow);
        assert_eq!(
            decide_tray_exit(false, true),
            TrayExitDecision::PromptUnsaved
        );
        assert_eq!(
            decide_tray_exit(true, true),
            TrayExitDecision::RestoreAndPromptUnsaved
        );
    }

    #[test]
    fn tray_show_resumes_camera_only_when_visible_disabled_and_idle() {
        assert!(should_resume_camera_on_tray_show(false, false, false));
        assert!(!should_resume_camera_on_tray_show(true, false, false));
        assert!(!should_resume_camera_on_tray_show(false, true, false));
        assert!(!should_resume_camera_on_tray_show(false, false, true));
    }

    #[test]
    fn wayland_unknown_visibility_destroys_window_on_hide_while_other_backends_hide_in_place() {
        assert!(hide_mode_destroys_window(None));
        assert!(!hide_mode_destroys_window(Some(true)));
        assert!(!hide_mode_destroys_window(Some(false)));
    }

    #[test]
    fn tray_toast_positions_center_and_expires_after_duration() {
        assert_eq!(
            centered_toast_position((0, 0), (1920, 1080), (360, 48)),
            (780, 516)
        );
        // Offset secondary/primary monitor origin and oversized toast clamp cleanly.
        assert_eq!(
            centered_toast_position((1920, -100), (1280, 720), (360, 48)),
            (2380, 236)
        );
        assert_eq!(
            centered_toast_position((10, 20), (200, 30), (360, 48)),
            (10, 20)
        );

        let now = Instant::now();
        let dismiss_at = now + TRAY_TOAST_DURATION;
        assert!(!tray_toast_expired(dismiss_at, now));
        assert!(!tray_toast_expired(
            dismiss_at,
            now + Duration::from_millis(2299)
        ));
        assert!(tray_toast_expired(dismiss_at, dismiss_at));
        assert!(tray_toast_expired(
            dismiss_at,
            now + Duration::from_millis(2400)
        ));

        assert_eq!(
            camera_busy_toast_message("Elgato Facecam"),
            "Elgato Facecam is busy. Please close other applications using the camera."
        );
        let (wide_w, wide_h) = tray_toast_size(&camera_busy_toast_message("Elgato Facecam"));
        assert!((360.0..=560.0).contains(&wide_w));
        assert!(wide_h >= 48.0);
    }

    /// Finding 11: counts presents through the window's real wake decision
    /// ([`wake_schedules_tick`]) and the real cadence governor
    /// ([`arrival_presents`]) — the acceptance gate is the present count, not
    /// governor return values. Mirrors `about_to_wait` → `run_tick`'s gate
    /// order: wake decision → governor gate → UI pass (a scheduled tick
    /// paints and presents).
    struct PresentCounter {
        governor: PreviewCadenceGovernor,
        presents: u64,
    }

    impl PresentCounter {
        fn wake(&mut self, arrival: bool, repaint_pending: bool, repaint_due: bool, now: Instant) {
            if !wake_schedules_tick(false, arrival, repaint_pending, repaint_due) {
                return;
            }
            if !arrival_presents(arrival, &mut self.governor, now) {
                return;
            }
            self.presents = self.presents.saturating_add(1);
        }
    }

    /// The old bug chain: every `FrameReady` requested an egui repaint, so a
    /// governor-shed arrival left that repaint pending and the next UI-only
    /// tick accepted it and presented anyway — 60 presents/s while idle at
    /// 1 Hz. Capture wakeups now carry arrival only; presents come solely
    /// from governor-gated arrival ticks.
    #[test]
    fn capture_wakeups_present_only_at_the_cadence_rate() {
        let mut counter = PresentCounter {
            governor: PreviewCadenceGovernor::new(),
            presents: 0,
        };
        counter.governor.set_attention(WindowAttention::Unfocused); // idle 1 Hz
        let base = Instant::now();
        for i in 0..60u64 {
            let t = base
                .checked_add(Duration::from_millis(i * 16))
                .expect("instant");
            counter.wake(true, false, false, t);
        }
        assert!(
            counter.presents <= 2,
            "idle 1 Hz over 1 s of 60 fps capture must present ≤ 2 frames, got {}",
            counter.presents
        );
    }

    /// A shed capture arrival must not leave a pending repaint: the very next
    /// wakeup (no arrival, no repaint request) schedules no tick and presents
    /// nothing. This is the exact bypass the finding names.
    #[test]
    fn shed_arrival_leaves_no_pending_repaint_and_no_followup_present() {
        let mut counter = PresentCounter {
            governor: PreviewCadenceGovernor::new(),
            presents: 0,
        };
        counter.governor.set_attention(WindowAttention::Occluded); // idle 1 Hz
        let base = Instant::now();
        // First arrival presents (the first frame of a session always does).
        counter.wake(true, false, false, base);
        // Second arrival 16 ms later: shed (1 Hz) — and leaves NO repaint.
        let t1 = base
            .checked_add(Duration::from_millis(16))
            .expect("instant");
        counter.wake(true, false, false, t1);
        // Next wakeup: no arrival, no repaint request → no tick, no present.
        let t2 = base
            .checked_add(Duration::from_millis(32))
            .expect("instant");
        counter.wake(false, false, false, t2);
        assert_eq!(
            counter.presents, 1,
            "only the first frame may present while idle (shed arrival must not resurface)"
        );
    }

    #[test]
    fn popup_only_repaint_does_not_run_the_main_ui() {
        assert!(!should_run_main_ui(false, false, false));
        assert!(should_run_main_ui(false, true, false));
        assert!(should_run_main_ui(true, false, true));
        assert!(!should_run_main_ui(true, false, false));
    }

    #[test]
    fn popup_surface_retry_is_limited_to_recovered_surfaces() {
        assert!(popup_retry_needed(SurfaceFrameOutcome::Reconfigured));
        assert!(popup_retry_needed(SurfaceFrameOutcome::SurfaceRecreated));
        for outcome in [
            SurfaceFrameOutcome::Presented,
            SurfaceFrameOutcome::Dropped,
            SurfaceFrameOutcome::Occluded,
            SurfaceFrameOutcome::DeviceLost,
            SurfaceFrameOutcome::NotPainted,
        ] {
            assert!(!popup_retry_needed(outcome));
        }
    }

    #[test]
    fn preview_handover_requires_every_slot() {
        assert!(complete_preview_views([Some(1), None, Some(3)]).is_none());
        assert!(complete_preview_views([None, Some(2), Some(3)]).is_none());
        assert_eq!(
            complete_preview_views([Some(1), Some(2), Some(3)]),
            Some([1, 2, 3])
        );
    }

    #[test]
    fn popup_only_device_loss_and_generation_changes_require_sync() {
        assert!(preview_sync_needed(
            true,
            true,
            (1, 1),
            (1, 1),
            Some((1, 1))
        ));
        assert!(preview_sync_needed(
            false,
            false,
            (1, 1),
            (1, 1),
            Some((1, 1))
        ));
        assert!(preview_sync_needed(
            false,
            true,
            (2, 3),
            (1, 1),
            Some((1, 1))
        ));
        assert!(!preview_sync_needed(
            false,
            true,
            (1, 1),
            (1, 1),
            Some((1, 1))
        ));
    }

    #[test]
    fn popup_only_sync_and_pending_recovery_force_a_render() {
        assert!(
            recovery_render_due(false, false, true),
            "a popup-only generation/device change must synchronize before presentation"
        );
        assert!(
            recovery_render_due(false, true, false),
            "pending recovery must retry without waiting for an arrival"
        );
        assert!(recovery_render_due(true, false, false));
        assert!(!recovery_render_due(false, false, false));
    }

    #[test]
    fn popup_surface_retry_is_one_shot() {
        let mut retry_used = false;
        assert!(popup_retry_requested(
            SurfaceFrameOutcome::Reconfigured,
            &mut retry_used
        ));
        assert!(!popup_retry_requested(
            SurfaceFrameOutcome::Reconfigured,
            &mut retry_used
        ));
        assert!(!popup_retry_requested(
            SurfaceFrameOutcome::SurfaceRecreated,
            &mut retry_used
        ));
        assert!(!popup_retry_requested(
            SurfaceFrameOutcome::Presented,
            &mut retry_used
        ));
        assert!(!retry_used);
        assert!(popup_retry_requested(
            SurfaceFrameOutcome::SurfaceRecreated,
            &mut retry_used
        ));
    }

    #[test]
    fn main_shed_does_not_gate_a_presentable_popup_arrival() {
        let mut governor = PreviewCadenceGovernor::new();
        governor.set_attention(WindowAttention::Unfocused);
        let base = Instant::now();
        // The first arrival establishes the governor's last-present timestamp.
        assert!(arrival_presents(true, &mut governor, base));
        let next = base
            .checked_add(Duration::from_millis(16))
            .expect("instant");
        assert!(
            !arrival_presents(true, &mut governor, next),
            "the main 1 Hz governor must shed this arrival"
        );
        assert!(
            popup_presents_coalesced_arrival(true, true, false, true),
            "the popup is independent of the main governor"
        );
        assert!(
            !popup_presents_coalesced_arrival(true, true, true, true),
            "minimization still suppresses the popup"
        );
        assert!(
            !popup_presents_coalesced_arrival(true, true, false, false),
            "an unavailable surface still suppresses the popup"
        );
    }

    /// Focused 60 fps: the governor caps 120 fps arrival to 60 presents over
    /// 1 s — the wake decision never adds or removes presents.
    #[test]
    fn focused_capture_wakeups_present_at_the_60fps_cap() {
        let mut counter = PresentCounter {
            governor: PreviewCadenceGovernor::new(),
            presents: 0,
        };
        let base = Instant::now();
        // 120 fps arrival (8_333_334 ns spacing) over 1 s → 60 fps cap: 60.
        for i in 0..120u64 {
            let t = base
                .checked_add(Duration::from_nanos(i * 8_333_334))
                .expect("instant");
            counter.wake(true, false, false, t);
        }
        assert_eq!(
            counter.presents, 60,
            "60 fps cap over 1 s of 120 fps capture (cadence.rs parity)"
        );
    }

    /// A genuine UI repaint request still schedules its tick (immediate
    /// deadline due → tick); a delayed one waits for its deadline.
    #[test]
    fn ui_repaint_requests_schedule_ticks_at_their_deadline() {
        assert!(
            wake_schedules_tick(false, false, true, true),
            "an immediate (due) repaint must schedule a tick"
        );
        assert!(
            !wake_schedules_tick(false, false, true, false),
            "a not-yet-due delayed repaint must NOT schedule a tick"
        );
    }

    /// Finding 41: only the two successful outcomes count toward presented
    /// FPS; every failed acquisition (and every non-present outcome) is drop
    /// accounting, never a present. Enumerates ALL `SurfaceFrameOutcome`
    /// variants so a new variant cannot slip through uncounted.
    #[test]
    fn only_successful_presents_count_toward_fps() {
        assert!(present_counts(SurfaceFrameOutcome::Presented));
        assert!(
            present_counts(SurfaceFrameOutcome::PresentedSuboptimal),
            "suboptimal-but-presented still counts"
        );
        for outcome in [
            SurfaceFrameOutcome::Reconfigured,
            SurfaceFrameOutcome::Dropped,
            SurfaceFrameOutcome::Occluded,
            SurfaceFrameOutcome::SurfaceRecreated,
            SurfaceFrameOutcome::DeviceLost,
            SurfaceFrameOutcome::Shed,
            SurfaceFrameOutcome::NotPainted,
            SurfaceFrameOutcome::NoSurface,
        ] {
            assert!(
                !present_counts(outcome),
                "{outcome:?} is not a successful present and must not count"
            );
        }
    }

    /// Finding 41: the diagnostics drop count includes BOTH the governor's
    /// shed frames and the presenter's acquisition drops — not governor drops
    /// alone.
    #[test]
    fn preview_drop_count_includes_presenter_drops() {
        let mut governor = PreviewCadenceGovernor::new();
        let base = Instant::now();
        // 8 ms-spaced arrivals beat the 16.67 ms cadence minimum: the excess
        // is shed and counted by the governor.
        for i in 0..10u64 {
            let t = base
                .checked_add(Duration::from_millis(i * 8))
                .expect("instant");
            governor.on_capture_frame(t);
        }
        let governor_drops = governor.frames_dropped();
        assert!(governor_drops > 0, "test setup: arrivals must shed");
        assert_eq!(
            preview_drop_count(&governor, 0),
            governor_drops,
            "without presenter drops the count is the governor's"
        );
        assert_eq!(
            preview_drop_count(&governor, 7),
            governor_drops + 7,
            "presenter acquisition drops must be included"
        );
        // Saturating: no wraparound on absurd inputs.
        assert_eq!(preview_drop_count(&governor, u64::MAX), u64::MAX);
    }

    /// F34: deltas queued across ticks whose acquisition failed survive and
    /// are applied in order by the next successful prepare — the old code
    /// kept a single `textures_delta` slot that every frontend pass
    /// overwrote, so a Timeout/Outdated/Occluded/Lost/Validation tick lost
    /// the tick's allocations/patches/frees.
    #[test]
    fn queued_deltas_survive_acquisition_failures() {
        use egui::epaint::{
            textures::TextureOptions, Color32, ColorImage, ImageData, ImageDelta, TextureId,
        };

        let ctx = GpuContext::new_headless().expect("headless wgpu context");
        let renderer =
            EguiWgpu31Renderer::new(ctx.device(), ctx.queue(), wgpu::TextureFormat::Rgba8Unorm);
        let pass = Arc::new(Mutex::new(PassState::default()));
        let mut backend = EguiBackend::new(renderer, Arc::clone(&pass));

        // Two frontend passes with no presentation between them (tick 1's
        // acquisition failed): both deltas queue instead of overwriting.
        for (id, gray) in [
            (TextureId::Managed(0), 0x11u8),
            (TextureId::Managed(1), 0x77),
        ] {
            let image = ImageData::Color(Arc::new(ColorImage::filled(
                [4, 4],
                Color32::from_gray(gray),
            )));
            pass.lock()
                .expect("pass state")
                .pending_deltas
                .push(TexturesDelta {
                    set: vec![(id, ImageDelta::full(image, TextureOptions::default()))],
                    free: vec![],
                });
        }
        // The tick that finally presents: screen + empty paint jobs.
        pass.lock().expect("pass state").screen = Some(ScreenDescriptor {
            size_in_pixels: [4, 4],
            pixels_per_point: 1.0,
        });

        let target = ctx.device().create_texture(&wgpu::TextureDescriptor {
            label: Some("f34-target"),
            size: wgpu::Extent3d {
                width: 4,
                height: 4,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            texture_binding_view_dimension: None,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[wgpu::TextureFormat::Rgba8Unorm],
        });
        let mut encoder = ctx
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("f34-encode"),
            });
        backend.prepare_and_encode(
            &mut encoder,
            &target.create_view(&wgpu::TextureViewDescriptor::default()),
        );

        // Both queued deltas landed — nothing was overwritten.
        let mut ids = backend.renderer.shadowed_texture_ids();
        ids.sort();
        assert_eq!(ids, vec![TextureId::Managed(0), TextureId::Managed(1)]);
    }

    /// F38: the per-pass refresh touches ONLY the per-pass fields — the
    /// enumeration fields (cameras/sinks/vcam helper) and the capture-mode
    /// ladder are untouched (the old code cloned the camera/sink
    /// enumerations and rebuilt the ladder on every pass).
    #[test]
    fn refresh_shell_data_touches_only_per_pass_fields() {
        let ladder = capture_mode_ladder();
        let mut data = ShellData {
            cameras: vec![CameraOption {
                id: "cam-0".to_owned(),
                name: "Webcam".to_owned(),
            }],
            capture_modes: ladder.clone(),
            sinks: vec![SinkOption {
                id: "preview".to_owned(),
                name: "Preview".to_owned(),
            }],
            platform: HostPlatform::Linux,
            vcam_helper_available: true,
            camera_state: None,
            sink_state: SinkState::ProducerNotConnected,
            virtual_camera_live: false,
            preview: None,
            camera_selected: false,
            capture_dims: (1920, 1080),
            negotiated_codec: None,
            cadence: CadencePill::Idle,
            now_ms: 0,
            diag_data: DiagnosticsBarData::default(),
        };
        let tick = TickContext {
            capture_dims: (640, 480),
            first_frame: true,
            ..TickContext::default()
        };
        refresh_shell_data(
            &mut data,
            true,
            None,
            None,
            false,
            &tick,
            &DiagCells::default(),
            FrameInput {
                surface_width: 640,
                surface_height: 480,
                now_ms: 42,
            },
        );

        // Enumeration fields untouched — refresh never rewrites them.
        assert_eq!(data.cameras.len(), 1);
        assert_eq!(data.cameras[0].id, "cam-0");
        assert_eq!(data.sinks[0].id, "preview");
        assert!(data.vcam_helper_available);
        // The ladder is intact — refresh does not rebuild it.
        assert_eq!(data.capture_modes, ladder);
        // Per-pass fields DID update.
        assert_eq!(data.capture_dims, (640, 480));
        assert_eq!(data.now_ms, 42);
        assert!(data.camera_selected);
        assert!(data.preview.is_some());
        assert_eq!(data.sink_state, tick.sink_state);

        // Finding 12: liveness follows the REAL active sink identity —
        // no sink → not live; a virtual-camera primary → live; a preview
        // primary → not live — regardless of the `Ready` state or prefs.
        assert!(!data.virtual_camera_live);
        let vcam = ActiveSink {
            id: "vcam-0".to_owned(),
            kind: SinkKind::VirtualCamera,
            generation: 1,
        };
        refresh_shell_data(
            &mut data,
            true,
            Some(&vcam),
            Some(RawCaptureFormat::Mjpg),
            false,
            &tick,
            &DiagCells::default(),
            FrameInput {
                surface_width: 640,
                surface_height: 480,
                now_ms: 43,
            },
        );
        assert!(data.virtual_camera_live);
        assert_eq!(
            data.negotiated_codec,
            Some(RawCaptureFormat::Mjpg),
            "finding 17: the shell data carries the negotiated codec, not the requested one"
        );
        let preview = ActiveSink {
            id: "preview".to_owned(),
            kind: SinkKind::Preview,
            generation: 2,
        };
        refresh_shell_data(
            &mut data,
            true,
            Some(&preview),
            None,
            false,
            &tick,
            &DiagCells::default(),
            FrameInput {
                surface_width: 640,
                surface_height: 480,
                now_ms: 44,
            },
        );
        assert!(!data.virtual_camera_live);
    }

    /// Finding 35: Compare holds the well on the CameraBase slot; without it
    /// the well follows the engine-reported composite target (ping-pong).
    #[test]
    fn compare_hold_selects_the_camera_base_slot() {
        let mut data = ShellData {
            cameras: Vec::new(),
            capture_modes: capture_mode_ladder(),
            sinks: Vec::new(),
            platform: HostPlatform::Linux,
            vcam_helper_available: false,
            camera_state: None,
            sink_state: SinkState::ProducerNotConnected,
            virtual_camera_live: false,
            preview: None,
            camera_selected: false,
            capture_dims: (1920, 1080),
            negotiated_codec: None,
            cadence: CadencePill::Idle,
            now_ms: 0,
            diag_data: DiagnosticsBarData::default(),
        };
        let tick = TickContext {
            capture_dims: (640, 480),
            first_frame: true,
            preview_slot: PreviewSlot::TargetB,
            ..TickContext::default()
        };
        let input = FrameInput {
            surface_width: 640,
            surface_height: 480,
            now_ms: 0,
        };

        // No compare: the well follows the reported target.
        refresh_shell_data(
            &mut data,
            false,
            None,
            None,
            false,
            &tick,
            &DiagCells::default(),
            input,
        );
        assert_eq!(
            data.preview.map(|preview| preview.texture_id),
            Some(preview_texture_id(PreviewSlot::TargetB))
        );

        // Compare hold: the well switches to CameraBase (raw capture).
        refresh_shell_data(
            &mut data,
            false,
            None,
            None,
            true,
            &tick,
            &DiagCells::default(),
            input,
        );
        assert_eq!(
            data.preview.map(|preview| preview.texture_id),
            Some(preview_texture_id(PreviewSlot::CameraBase))
        );
    }

    /// F14: the engine-state diag cells land in `diag_data` — the strip shows
    /// REAL engine state, not the old hardcoded `None`/`false` placeholders.
    /// The capture summary is copied through; an unchanged cell reuses the
    /// existing string (no per-tick allocation).
    #[test]
    fn diag_cells_flow_into_shell_data() {
        let mut data = ShellData {
            cameras: Vec::new(),
            capture_modes: capture_mode_ladder(),
            sinks: Vec::new(),
            platform: HostPlatform::Linux,
            vcam_helper_available: false,
            camera_state: None,
            sink_state: SinkState::ProducerNotConnected,
            virtual_camera_live: false,
            preview: None,
            camera_selected: false,
            capture_dims: (1920, 1080),
            negotiated_codec: None,
            cadence: CadencePill::Idle,
            now_ms: 0,
            diag_data: DiagnosticsBarData::default(),
        };
        let tick = TickContext::default();
        let cells = DiagCells {
            capture_key: (1920, 1080, 60, false),
            capture_summary: Some("1080p60 YUYV".to_owned()),
            vram_used_mib: Some(1.2),
            vram_total_mib: Some(256.0),
            timestamp_source_gpu: true,
            pipeline_cache_used: Some(7),
            pipeline_cache_total: Some(192),
            asset_budget_exceeded: true,
        };
        refresh_shell_data(
            &mut data,
            false,
            None,
            None,
            false,
            &tick,
            &cells,
            FrameInput {
                surface_width: 1920,
                surface_height: 1080,
                now_ms: 0,
            },
        );
        assert_eq!(
            data.diag_data.capture_summary.as_deref(),
            Some("1080p60 YUYV")
        );
        assert_eq!(data.diag_data.vram_used_mib, Some(1.2));
        assert_eq!(data.diag_data.vram_total_mib, Some(256.0));
        assert!(data.diag_data.timestamp_source_gpu);
        assert_eq!(data.diag_data.pipeline_cache_used, Some(7));
        assert_eq!(data.diag_data.pipeline_cache_total, Some(192));
        assert!(data.diag_data.asset_budget_exceeded);
    }

    /// F39: re-probe change detection — an unchanged enumeration reports
    /// "unchanged" (an idle window does not repaint every REPROBE_INTERVAL),
    /// while a hot-plugged camera, a renamed camera, a sink change, or the
    /// vcam-helper flag reports "changed" (the re-probe requests a repaint).
    /// Composition with the wake decision (F11 pattern): a pending repaint
    /// whose deadline is due schedules a tick even with nothing arriving —
    /// the idle/no-capture case the finding describes.
    #[test]
    fn enumeration_change_detection_schedules_idle_ticks() {
        let cam = |id: &str, name: &str| CameraOption {
            id: id.to_owned(),
            name: name.to_owned(),
        };
        let sink = |id: &str, name: &str| SinkOption {
            id: id.to_owned(),
            name: name.to_owned(),
        };
        let base_cameras = vec![cam("cam-0", "Webcam")];
        let base_sinks = vec![sink("preview", "Preview (In-App)")];

        // Identical lists: unchanged — no repaint, no idle tick.
        assert!(!enumeration_changed(
            &base_cameras,
            &base_sinks,
            false,
            &base_cameras,
            &base_sinks,
            false
        ));
        assert!(!wake_schedules_tick(false, false, false, false));

        // A hot-plugged camera appears.
        let mut added = base_cameras.clone();
        added.push(cam("cam-1", "Capture card"));
        assert!(enumeration_changed(
            &base_cameras,
            &base_sinks,
            false,
            &added,
            &base_sinks,
            false
        ));

        // A camera disappears.
        assert!(enumeration_changed(
            &base_cameras,
            &base_sinks,
            false,
            &[],
            &base_sinks,
            false
        ));

        // A camera is renamed (same id, new label).
        let renamed = vec![cam("cam-0", "Webcam HD")];
        assert!(enumeration_changed(
            &base_cameras,
            &base_sinks,
            false,
            &renamed,
            &base_sinks,
            false
        ));

        // The sink list changes.
        assert!(enumeration_changed(
            &base_cameras,
            &base_sinks,
            false,
            &base_cameras,
            &[],
            false
        ));

        // The vcam-helper flag flips.
        assert!(enumeration_changed(
            &base_cameras,
            &base_sinks,
            false,
            &base_cameras,
            &base_sinks,
            true
        ));

        // A changed enumeration → repaint requested → immediate deadline due
        // → the wake decision schedules a tick with no capture flowing.
        assert!(wake_schedules_tick(false, false, true, true));
    }

    #[test]
    fn window_lock_consumes_matching_and_off_tolerance_echoes() {
        assert_eq!(
            window_lock_action((1600, 1000), Some((1600, 1000)), Some((1600, 1000))),
            LockAction::ConsumeEcho
        );
        assert_eq!(
            window_lock_action((1600, 1000), Some((1200, 900)), Some((1600, 1000))),
            LockAction::ConsumeEcho
        );
    }

    #[test]
    fn window_lock_requests_only_a_materially_different_target() {
        assert_eq!(
            window_lock_action((1600, 1000), None, Some((1603, 1000))),
            LockAction::Request(1603, 1000)
        );
        assert_eq!(
            window_lock_action((1600, 1000), None, Some((1602, 1002))),
            LockAction::Keep
        );
        assert_eq!(
            window_lock_action((1200, 900), Some((1200, 900)), Some((1600, 1000))),
            LockAction::ConsumeEcho
        );
    }

    #[test]
    fn window_lock_imprecise_echo_needs_explanation() {
        assert!(window_lock_echo_needs_explanation(
            (800, 600),
            (800, 600),
            true
        ));
        assert!(!window_lock_echo_needs_explanation(
            (800, 600),
            (800, 600),
            false
        ));
        assert!(window_lock_echo_needs_explanation(
            (803, 600),
            (800, 600),
            false
        ));
    }

    #[test]
    fn window_lock_only_defers_none_results() {
        assert!(!lock_request_has_deferred_echo(Some((1600, 1000))));
        assert!(lock_request_has_deferred_echo(None));
    }

    #[test]
    fn initial_window_lock_geometry_uses_fresh_preferences_before_first_layout() {
        let prefs = DeviceViewPrefs {
            diagnostics_open: true,
            rail_widths: [300, 350],
            ..DeviceViewPrefs::default()
        };
        let req = initial_window_lock_geometry(&prefs, 1600.0);
        assert_eq!(req.chrome_w_pts, 650.0);
        assert_eq!(req.chrome_h_pts, 370.0);
        assert_eq!(req.output_aspect_px, (1920, 1080));
    }

    #[test]
    fn initial_window_lock_geometry_uses_the_narrow_gutter_before_first_layout() {
        let prefs = DeviceViewPrefs::default();
        let req = initial_window_lock_geometry(&prefs, 800.0);
        assert_eq!(req.chrome_w_pts, 28.0);
        assert_eq!(req.chrome_h_pts, 114.0);
        assert_eq!(req.output_aspect_px, (1920, 1080));
    }

    #[test]
    fn initial_window_lock_geometry_uses_the_requested_output_aspect() {
        let prefs = DeviceViewPrefs {
            output_resolution: 720,
            ..DeviceViewPrefs::default()
        };
        let req = initial_window_lock_geometry(&prefs, 1600.0);
        assert_eq!(req.output_aspect_px, (1280, 720));
    }

    #[test]
    fn immediate_resize_reconfigure_tracks_changed_nonzero_sizes() {
        assert_eq!(
            immediate_resize_reconfigure((1264, 537), (1264, 646)),
            Some((1264, 646))
        );
        assert_eq!(immediate_resize_reconfigure((1264, 646), (1264, 646)), None);
        assert_eq!(immediate_resize_reconfigure((1264, 537), (0, 646)), None);
        assert_eq!(immediate_resize_reconfigure((1264, 537), (1264, 0)), None);
    }

    #[test]
    fn companion_resolution_sync_is_one_way_and_preserves_manual_override() {
        let (_dir, mut ctrl, _mock) =
            crate::frontend::egui::panels::testutil::controller(SinkState::Ready);
        let mut prefs = ctrl.prefs().clone();
        prefs.output_resolution = 1080;
        let _ = ctrl.apply_device_prefs(prefs);

        let mut last_res = None;

        // Initial edge sync: phone requests 720p -> GreenCam adopts 720p.
        let (_, changed, effective, _) = apply_companion_streaming_sync(
            &mut ctrl,
            &mut last_res,
            OutputOrientation::Landscape,
            720,
        );
        assert!(changed);
        assert_eq!(effective, 720);
        assert_eq!(ctrl.prefs().output_resolution, 720);
        assert_eq!(last_res, Some(720));

        // User manually overrides GreenCam back to 1080p while phone still reports 720p.
        let mut manual = ctrl.prefs().clone();
        manual.output_resolution = 1080;
        let _ = ctrl.apply_device_prefs(manual);

        // Next poll still sees requested_resolution=720 -> does NOT overwrite user override.
        let (_, changed, effective, _) = apply_companion_streaming_sync(
            &mut ctrl,
            &mut last_res,
            OutputOrientation::Landscape,
            720,
        );
        assert!(!changed);
        assert_eq!(effective, 1080);
        assert_eq!(ctrl.prefs().output_resolution, 1080);
        assert_eq!(last_res, Some(720));

        // User manually overrides to 360p, then phone actively toggles to 1080p -> edge sync fires.
        let mut manual = ctrl.prefs().clone();
        manual.output_resolution = 360;
        let _ = ctrl.apply_device_prefs(manual);

        let (_, changed, effective, _) = apply_companion_streaming_sync(
            &mut ctrl,
            &mut last_res,
            OutputOrientation::Portrait,
            1080,
        );
        assert!(changed);
        assert_eq!(effective, 1080);
        assert_eq!(ctrl.prefs().output_resolution, 1080);
        assert_eq!(ctrl.output_orientation(), OutputOrientation::Portrait);
        assert_eq!(last_res, Some(1080));
    }
}
