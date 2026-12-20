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
//! 4. [`PipelineSession`] (own headless GPU context; the Capture/Output
//!    threads wake the loop through [`AppEvent::FrameReady`]),
//! 5. [`PreviewPresenter`] + [`EguiBackend`] on the session engine's
//!    `Device`/`Queue` (single submitter, AM-29),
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
//! arrivals, not UI repaints).
//!
//! # Residual risks (reported to the lead)
//!
//! * **GPU device wiring:** frozen [`PipelineSession::new`] builds its own
//!   headless `GpuContext` internally (no injection seam), so the surface
//!   comes from a display-handle `Instance` while `Device`/`Queue` come from
//!   the engine's headless context. On a multi-adapter system the two
//!   instances can pick different adapters and `surface.configure` would
//!   mismatch; single-GPU systems (the M5 target) are unaffected.
//! * **TDR recovery:** [`PipelineSession`] exposes no engine-recovery seam,
//!   so a `RenderError::DeviceLost` / generation bump skips the UI pass and
//!   logs once; the device stays lost until restart. `AppRuntime::recover_tdr`
//!   needs a fresh-handle handover this frozen session cannot provide.
//! * **Asset warnings:** `StatusSnapshot::asset_warnings` are drained each
//!   tick and discarded (Task 11 has no warning surface; T13 wires them).

use std::error::Error;
use std::fmt;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Wake, Waker};
use std::thread::{self, Thread};
use std::time::{Duration, Instant};

use egui::{epaint::textures::TexturesDelta, epaint::ClippedPrimitive, ViewportId};
use winit::{
    application::ApplicationHandler,
    error::EventLoopError,
    event::WindowEvent,
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy},
    window::{Window, WindowAttributes, WindowId},
};

use crate::app::command::UiCommand;
use crate::app::controller::AppController;
use crate::app::i18n::StringTable;
use crate::app::keys::StrKey;
use crate::app::persistence::{DeviceViewPrefs, SettingsStore};
use crate::app::pipeline::PipelineSession;
use crate::app::port::RenderError;
use crate::app::view_model::UiViewModel;
use crate::app::AppEffect;
use crate::app::PipelinePort;
use crate::frontend::egui::panels::diagnostics::DiagnosticsBarData;
use crate::frontend::egui::panels::io_bar::{CameraOption, CaptureModeOption, SinkOption};
use crate::frontend::egui::panels::viewport::{CadencePill, ViewportPreview};
use crate::frontend::egui::panels::{ShellData, ShellPass, StudioShell};
use crate::frontend::egui::renderer::{preview_texture_id, EguiWgpu31Renderer, ScreenDescriptor};
use crate::frontend::egui::theme;
use crate::surface::{
    FrameInput, PaintOutput, PortHandle, PresenterError, PresenterPort, PresenterSync,
    PreviewCadence, PreviewCadenceGovernor, PreviewPresenter, PreviewSource, SurfaceApi,
    SurfaceFactory, UiFrontend, UiRendererBackend, WgpuSurfaceApi, WindowAttention, PREVIEW_SLOTS,
};
use greencam_core::{CaptureReq, FrameFormat, HostPlatform, ParamValue, SinkKind, SinkState};
use greencam_gpu::compositor::PreviewSlot;
use greencam_io::host::{
    current_platform, enumerate_capture_devices, enumerate_output_sinks,
    vcam_setup_helper_available, MOCK_DEVICE_ID, PREVIEW_SINK_ID,
};
use greencam_plugin::host::PluginRegistry;
use greencam_plugin::manifest::PluginManifest;

/// Window title for a clean Look draft.
const TITLE_CLEAN: &str = "GreenCam Studio";
/// Window title for a dirty Look draft (ui-ux §4.6: dirty `*` in the title).
const TITLE_DIRTY: &str = "GreenCam Studio *";
/// AccessKit root label for a dirty draft (ui-ux §4.6, verbatim).
const A11Y_TITLE_DIRTY: &str = "Studio, unsaved changes";

/// Periodic output-sink / camera re-enumeration while the window is visible
/// (spec §6.6: focus regain re-probes `NeedsSystemInstall` too).
const REPROBE_INTERVAL: Duration = Duration::from_secs(2);

// ---------------------------------------------------------------------------
// User events
// ---------------------------------------------------------------------------

/// Events the winit loop reacts to: capture arrival, AccessKit activity, and
/// the two native-picker results ([`AppEffect::OpenRvmDirPicker`] /
/// [`AppEffect::OpenPluginFilePicker`] answered off the frame tick).
#[derive(Debug)]
pub enum AppEvent {
    /// A captured frame is ready (the Capture Thread woke this loop).
    FrameReady,
    /// An `accesskit_winit` adapter event for the studio window.
    AccessKit(egui_winit::accesskit_winit::Event),
    /// The RVM weights directory picker closed (`None` = cancelled).
    RvmDirPicked(Option<PathBuf>),
    /// The layer `file` param picker closed (`None` = cancelled).
    PluginFilePicked {
        instance_id: u64,
        param_name: String,
        path: Option<PathBuf>,
    },
}

impl From<egui_winit::accesskit_winit::Event> for AppEvent {
    fn from(event: egui_winit::accesskit_winit::Event) -> Self {
        Self::AccessKit(event)
    }
}

// ---------------------------------------------------------------------------
// block_on (wgpu 31 adapter enumeration is async; no runtime dependency)
// ---------------------------------------------------------------------------

struct ThreadWaker(Thread);

impl Wake for ThreadWaker {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

/// Polls a `Future` to completion on the current thread (mirrors
/// `greencam-gpu`'s `block_on`; wgpu 31 has no sync adapter enumeration).
fn block_on<F: Future>(fut: F) -> F::Output {
    let waker = Waker::from(Arc::new(ThreadWaker(thread::current())));
    let mut cx = Context::from_waker(&waker);
    let mut fut = pin!(fut);
    loop {
        match Future::poll(fut.as_mut(), &mut cx) {
            Poll::Ready(out) => return out,
            Poll::Pending => thread::park(),
        }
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
    textures_delta: Option<TexturesDelta>,
}

/// The [`UiRendererBackend`] over [`EguiWgpu31Renderer`]: drains the shared
/// [`PassState`] and encodes it onto the acquired surface texture.
pub struct EguiBackend {
    renderer: EguiWgpu31Renderer,
    pass: Arc<Mutex<PassState>>,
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
            error_logged: false,
        }
    }

    /// One-shot guard: the frozen backend contract is infallible, so any
    /// `RendererError` is logged once instead of spamming every frame.
    fn log_render_error(
        &mut self,
        result: Result<(), crate::frontend::egui::renderer::RendererError>,
    ) {
        if result.is_err() && !self.error_logged {
            self.error_logged = true;
            eprintln!("greencam: egui backend encode error (UI may be stale)");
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
        let (paint_jobs, screen, textures_delta) = {
            let mut st = self.pass.lock().expect("pass state mutex poisoned");
            (
                std::mem::take(&mut st.paint_jobs),
                st.screen,
                std::mem::take(&mut st.textures_delta),
            )
        };
        let Some(screen) = screen else {
            // No UI pass ran this tick (frontend declined) — encode nothing.
            return;
        };
        if let Some(delta) = textures_delta {
            // Infallible contract: a zero-sized texture is a skipped draw,
            // never a panic across the presenter.
            let prepared = self.renderer.prepare(&delta);
            self.log_render_error(prepared);
        }
        let encoded = self
            .renderer
            .encode(encoder, target, &paint_jobs, &screen, clear_color());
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

/// Viewport clear color: the Studio Dark viewport background (theme token),
/// shown behind the preview quad until the first frame lands.
fn clear_color() -> wgpu::Color {
    let c = theme::BG_VIEWPORT;
    wgpu::Color {
        r: f64::from(c.r()) / 255.0,
        g: f64::from(c.g()) / 255.0,
        b: f64::from(c.b()) / 255.0,
        a: f64::from(c.a()) / 255.0,
    }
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

/// The replaceable egui frontend (spec §6.6, plan Task 8b): owns the egui
/// context + egui-winit state, the [`StudioShell`], the plugin manifests, and
/// the [`AppController`] itself. The controller is owned (not shared): it
/// embeds a `Box<dyn PipelinePort>` with no `Send`/`Sync` bound, so it cannot
/// live in an `Arc<Mutex<..>>`; the studio reaches it only through
/// [`Self::with_controller`], strictly between frontend passes (never nested
/// inside [`UiFrontend::run`]).
pub struct EguiFrontend {
    ctx: egui::Context,
    winit: egui_winit::State,
    controller: AppController,
    window: Arc<Window>,
    shell: StudioShell,
    manifests: Vec<PluginManifest>,
    pass: Arc<Mutex<PassState>>,
    /// Effects the shell dispatch produced this tick; the studio drains them.
    pending_effects: Vec<AppEffect>,
    /// Platform output (AccessKit/clipboard/cursor) the studio finishes.
    pending_platform_output: Option<egui::PlatformOutput>,
    tick: TickContext,
    // Startup enumeration (re-probed every REPROBE_INTERVAL while visible).
    cameras: Vec<CameraOption>,
    sinks: Vec<SinkOption>,
    platform: HostPlatform,
    vcam_helper: bool,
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
            winit,
            controller,
            window,
            shell: StudioShell::new(),
            manifests,
            pass,
            pending_effects: Vec::new(),
            pending_platform_output: None,
            tick: TickContext::default(),
            cameras: Vec::new(),
            sinks: Vec::new(),
            platform,
            vcam_helper,
        }
    }

    /// Feed winit window events to egui-winit; returns `true` when egui wants
    /// a repaint (the studio then requests one).
    pub fn on_window_event(&mut self, window: &Window, event: &WindowEvent) -> bool {
        self.winit.on_window_event(window, event).repaint
    }

    /// Borrow the owned [`AppController`] for off-pass studio operations
    /// (frame boundary, view model, picker feedback, dirty check). Callers
    /// must not nest this inside a running [`UiFrontend::run`] pass.
    pub fn with_controller<R>(&mut self, f: impl FnOnce(&mut AppController) -> R) -> R {
        f(&mut self.controller)
    }

    /// An AccessKit `ActionRequest` for this window.
    pub fn on_accesskit_action(&mut self, request: egui::accesskit::ActionRequest) {
        self.winit.on_accesskit_action_request(request);
    }

    /// Raise the unsaved-Look quit modal (winit `CloseRequested` on dirty).
    pub fn request_close(&mut self) {
        self.shell.request_close();
    }

    /// Drain the shell's re-probe request (`CheckAgain` / focus regain).
    pub fn take_reprobe(&mut self) -> bool {
        self.shell.take_reprobe()
    }

    /// Drain the effects the shell dispatch produced this tick.
    pub fn take_effects(&mut self) -> Vec<AppEffect> {
        std::mem::take(&mut self.pending_effects)
    }

    /// Set this tick's context (studio → frontend, before [`Self::run`]).
    pub fn set_tick_context(&mut self, tick: TickContext) {
        self.tick = tick;
    }

    /// Refresh the device/sink enumeration (studio re-probe path).
    pub fn set_enumeration(
        &mut self,
        cameras: Vec<CameraOption>,
        sinks: Vec<SinkOption>,
        vcam_helper: bool,
    ) {
        self.cameras = cameras;
        self.sinks = sinks;
        self.vcam_helper = vcam_helper;
    }

    /// Apply the platform output (AccessKit tree, clipboard, cursor icon) —
    /// called by the studio after [`Self::run`] with the live event loop.
    pub fn finish_platform_output(&mut self, window: &Window, event_loop: &ActiveEventLoop) {
        if let Some(output) = self.pending_platform_output.take() {
            self.winit
                .handle_platform_output_with_event_loop(window, event_loop, output);
        }
    }

    /// Build this tick's [`ShellData`] from controller prefs and the studio's
    /// tick context.
    fn build_shell_data(&self, ctrl: &AppController, input: FrameInput) -> ShellData {
        let prefs = ctrl.prefs();
        let camera_selected = prefs.camera_id.is_some();
        let sink_selected_vcam = prefs
            .sink_id
            .as_deref()
            .is_some_and(|id| id != PREVIEW_SINK_ID);
        let virtual_camera_live = self.tick.sink_state == SinkState::Ready && sink_selected_vcam;
        let preview = (camera_selected && self.tick.first_frame).then(|| ViewportPreview {
            texture_id: preview_texture_id(self.tick.preview_slot),
            width: self.tick.capture_dims.0,
            height: self.tick.capture_dims.1,
        });
        ShellData {
            cameras: self.cameras.clone(),
            capture_modes: capture_mode_ladder(),
            sinks: self.sinks.clone(),
            platform: self.platform,
            vcam_helper_available: self.vcam_helper,
            // `StatusSnapshot` carries no capture-side state (Task 11).
            camera_state: None,
            sink_state: self.tick.sink_state.clone(),
            virtual_camera_live,
            preview,
            camera_selected,
            capture_dims: self.tick.capture_dims,
            cadence: cadence_pill(&self.tick),
            now_ms: input.now_ms,
            diag_data: DiagnosticsBarData {
                capture_summary: None,
                vram_used_mib: None,
                vram_total_mib: None,
                timestamp_source_gpu: false,
                pipeline_cache_used: None,
                pipeline_cache_total: None,
                preview_drops: Some(self.tick.preview_drops),
                fps_sheds: Some(self.tick.fps_sheds),
                asset_budget_exceeded: false,
            },
        }
    }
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
        let raw_input = self.winit.take_egui_input(&self.window);
        let data = self.build_shell_data(&self.controller, input);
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
                &data,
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
        let size = self.window.inner_size();
        let screen = ScreenDescriptor {
            size_in_pixels: [size.width, size.height],
            pixels_per_point: output.pixels_per_point,
        };
        let mut st = self.pass.lock().expect("pass state mutex poisoned");
        st.paint_jobs = paint_jobs;
        st.screen = Some(screen);
        st.textures_delta = Some(output.textures_delta);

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
    studio: Option<Studio>,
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
    window: Arc<Window>,
    proxy: EventLoopProxy<AppEvent>,
    port: PortHandle<PipelineSession>,
    presenter: PreviewPresenter,
    backend: EguiBackend,
    frontend: EguiFrontend,
    governor: PreviewCadenceGovernor,
    ctx: egui::Context,
    // Tick bookkeeping.
    frame_ready: bool,
    needs_first_paint: bool,
    focused: bool,
    occluded: bool,
    next_probe: Instant,
    last_sink_state: SinkState,
    preview_slot: PreviewSlot,
    capture_dims: (u32, u32),
    first_frame: bool,
    last_render_ms: f32,
    present_count: u32,
    present_fps: f32,
    fps_window_start: Instant,
    tdr_reported: bool,
}

impl EguiAppRunner {
    /// Build the event loop and run it. Startup errors inside `resumed` are
    /// stashed and returned as [`RunError::Startup`] after the loop ends.
    pub fn run(opts: RunOptions) -> Result<(), RunError> {
        let mut builder = EventLoop::<AppEvent>::with_user_event();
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

impl Studio {
    /// The full spec §6.6 startup sequence; `Err` aborts with a user-facing
    /// message (the handler surfaces it through [`EguiAppRunner::run`]).
    #[allow(clippy::too_many_lines)]
    fn startup(
        opts: RunOptions,
        event_loop: &ActiveEventLoop,
        proxy: EventLoopProxy<AppEvent>,
    ) -> Result<Self, String> {
        // Settings → initial capture request.
        let (prefs, _issue) = opts.store.load_settings();
        let req = initial_capture_req(&prefs, opts.mock);

        // 1. Hidden window.
        let attrs = WindowAttributes::default()
            .with_title(TITLE_CLEAN)
            .with_visible(false)
            .with_inner_size(winit::dpi::LogicalSize::new(1600.0, 1000.0));
        let window: Arc<Window> = Arc::new(
            event_loop
                .create_window(attrs)
                .map_err(|err| format!("window creation failed: {err}"))?,
        );

        // 2. Display-handle instance.
        let display = event_loop.owned_display_handle();
        let desc = wgpu::InstanceDescriptor::new_with_display_handle(Box::new(display));
        let instance = wgpu::Instance::new(desc);

        // 3. Surface over the window ('static via rwh Arc blankets).
        let surface = instance
            .create_surface(Arc::clone(&window))
            .map_err(|err| format!("surface creation failed: {err}"))?;

        // 4. Pipeline session: capture/output threads wake the loop.
        let dirs: Vec<&Path> = opts.plugins_dirs.iter().map(|p| p.as_path()).collect();
        let wake_proxy = proxy.clone();
        let wake: Option<Box<dyn Fn() + Send + Sync>> = Some(Box::new(move || {
            let _ = wake_proxy.send_event(AppEvent::FrameReady);
        }));
        let session = PipelineSession::new(&dirs, req, wake)
            .map_err(|err| format!("pipeline session failed: {err}"))?;
        let port = PortHandle::new(session);

        // The controller shares the same session handle (single submitter).
        // It is owned by the frontend (no `Arc<Mutex<..>>`: the embedded
        // `Box<dyn PipelinePort>` is not `Send`/`Sync`); the studio reaches
        // it only through `EguiFrontend::with_controller` between passes.
        let controller = AppController::new(Box::new(port.clone()), opts.store, current_platform());

        // 5. Presenter + backend on the engine's device/queue.
        let (device, queue) = port.with(|p| {
            let ctx = p.engine().ctx();
            (ctx.device().clone(), ctx.queue().clone())
        });

        // Pick the adapter exactly like `greencam-gpu`'s context bootstrap
        // (HighPerformance first, LowPower fallback) so this display instance
        // and the session's headless context agree on one adapter.
        let adapter = match block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            force_fallback_adapter: false,
            compatible_surface: Some(&surface),
            ..Default::default()
        })) {
            Ok(adapter) => adapter,
            Err(primary_err) => block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::LowPower,
                force_fallback_adapter: true,
                compatible_surface: Some(&surface),
                ..Default::default()
            }))
            .map_err(|_| format!("no GPU adapter found: {primary_err}"))?,
        };
        let caps = surface.get_capabilities(&adapter);
        let size = window.inner_size();

        let window_for_factory = Arc::clone(&window);
        let factory: SurfaceFactory = Box::new(move || {
            instance
                .create_surface(Arc::clone(&window_for_factory))
                .map(|s| Box::new(WgpuSurfaceApi::new(s)) as Box<dyn SurfaceApi>)
                .map_err(|err| PresenterError::SurfaceCreation(err.to_string()))
        });
        let mut presenter = PreviewPresenter::new(device.clone(), queue.clone(), Some(factory));
        presenter
            .attach_surface(
                Box::new(WgpuSurfaceApi::new(surface)),
                &caps,
                (size.width, size.height),
            )
            .map_err(|err| format!("surface configure failed: {err}"))?;

        let format = presenter.surface_format();
        let pass = Arc::new(Mutex::new(PassState::default()));
        let renderer = EguiWgpu31Renderer::new(&device, &queue, format);
        let backend = EguiBackend::new(renderer, Arc::clone(&pass));

        // 6. egui context + egui-winit state + AccessKit.
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let mut winit_state = egui_winit::State::new(
            ctx.clone(),
            ViewportId::ROOT,
            &window,
            Some(window.scale_factor() as f32),
            window.theme(),
            Some(device.limits().max_texture_dimension_2d as usize),
        );
        winit_state.init_accesskit(event_loop, &window, proxy.clone());

        // Plugin manifests for the layer rail (a second registry scan; the
        // session's own registry is private).
        let registry = PluginRegistry::discover_from_dirs(&dirs);
        let manifests: Vec<PluginManifest> = registry
            .plugins()
            .iter()
            .filter_map(|diag| registry.get(&diag.plugin_id))
            .map(|plugin| plugin.manifest.clone())
            .collect();

        let mut studio = Self {
            start: Instant::now(),
            window: Arc::clone(&window),
            proxy,
            port,
            presenter,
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
            focused: true,
            occluded: false,
            next_probe: Instant::now() + REPROBE_INTERVAL,
            last_sink_state: SinkState::Ready,
            preview_slot: PreviewSlot::TargetA,
            capture_dims: initial_capture_dims(&prefs),
            first_frame: false,
            last_render_ms: 0.0,
            present_count: 0,
            present_fps: 0.0,
            fps_window_start: Instant::now(),
            tdr_reported: false,
        };

        // Bind the preview slots up front (TDR/resize rebind them later),
        // enumerate devices/sinks, then show the window.
        studio.rebind_preview_slots();
        studio.reprobe();
        window.set_visible(true);
        Ok(studio)
    }

    /// Re-enumerate cameras + output sinks into the frontend.
    fn reprobe(&mut self) {
        let cameras = enumerate_capture_devices()
            .into_iter()
            .map(|dev| CameraOption {
                id: dev.device_id,
                name: dev.label,
            })
            .collect();
        let sinks = enumerate_output_sinks()
            .into_iter()
            .map(|sink| SinkOption {
                id: sink.sink_id.to_owned(),
                name: sink_name(sink.kind).to_owned(),
            })
            .collect();
        self.frontend
            .set_enumeration(cameras, sinks, vcam_setup_helper_available());
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        if self.window.id() != window_id {
            return;
        }
        let repaint = self.frontend.on_window_event(&self.window, &event);
        match event {
            WindowEvent::CloseRequested => {
                let dirty = self.frontend.with_controller(|ctrl| ctrl.is_dirty());
                if dirty {
                    // Unsaved-Look quit confirmation modal (the only M5 modal).
                    self.frontend.request_close();
                } else {
                    event_loop.exit();
                }
            }
            WindowEvent::Focused(focused) => {
                let regained = focused && !self.focused;
                self.focused = focused;
                if regained && matches!(self.last_sink_state, SinkState::NeedsSystemInstall { .. })
                {
                    self.reprobe();
                }
                self.update_attention();
            }
            WindowEvent::Occluded(occluded) => {
                self.occluded = occluded;
                self.update_attention();
            }
            _ => {}
        }
        if repaint {
            self.ctx.request_repaint();
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: AppEvent) {
        match event {
            AppEvent::FrameReady => {
                self.frame_ready = true;
                self.ctx.request_repaint();
            }
            AppEvent::AccessKit(ev) => {
                let ours = self.window.id() == ev.window_id;
                if ours {
                    match ev.window_event {
                        egui_winit::accesskit_winit::WindowEvent::InitialTreeRequested => {
                            // Force a pass that emits the AccessKit tree.
                            self.ctx.request_repaint();
                        }
                        egui_winit::accesskit_winit::WindowEvent::ActionRequested(request) => {
                            self.frontend.on_accesskit_action(request);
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
                    eprintln!("greencam: failed to persist RVM weights dir: {err}");
                }
            }
            AppEvent::RvmDirPicked(None) => {}
            AppEvent::PluginFilePicked {
                instance_id,
                param_name,
                path: Some(path),
            } => {
                self.apply_commands(
                    vec![UiCommand::SetLayerParam {
                        instance_id,
                        name: param_name,
                        value: ParamValue::File(Some(path)),
                    }],
                    event_loop,
                );
            }
            AppEvent::PluginFilePicked { path: None, .. } => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let now = Instant::now();
        if now >= self.next_probe {
            self.next_probe = now + REPROBE_INTERVAL;
            if !self.occluded {
                self.reprobe();
            }
        }
        let arrival = std::mem::take(&mut self.frame_ready);
        let ui_wake = self.needs_first_paint || self.ctx.has_requested_repaint();
        self.needs_first_paint = false;
        if !arrival && !ui_wake {
            self.set_wait_until(event_loop, now);
            return;
        }
        self.run_tick(event_loop, arrival);
    }

    /// One frame tick, mirroring [`crate::surface::AppRuntime::tick`]'s exact
    /// step order. `arrival` = a capture frame arrived since the last tick.
    #[allow(clippy::too_many_lines)]
    fn run_tick(&mut self, event_loop: &ActiveEventLoop, arrival: bool) {
        let now = Instant::now();
        let now_ms = u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX);

        // 1. Frame boundary: at most one coalesced config publish.
        self.frontend
            .with_controller(|ctrl| ctrl.flush_frame_boundary());

        // 2 + 3. Render tick + generation sync (capture arrivals only).
        let mut skip_ui = false;
        if arrival {
            let render_start = Instant::now();
            match self.port.with(|p| p.tick_render()) {
                Err(RenderError::DeviceLost(msg)) => {
                    // No TDR recovery seam on the frozen session: skip + log.
                    self.report_device_lost(&msg);
                    skip_ui = true;
                }
                Ok(outcome) => {
                    self.last_render_ms = render_start.elapsed().as_secs_f32() * 1000.0;
                    self.preview_slot = preview_slot_of(outcome.preview_slot);
                    self.capture_dims = (outcome.width.max(1), outcome.height.max(1));
                    self.first_frame = true;
                    match self
                        .presenter
                        .sync_generations(outcome.device_generation, outcome.target_generation)
                    {
                        PresenterSync::UpToDate => {}
                        PresenterSync::TargetRebind => self.rebind_preview_slots(),
                        PresenterSync::DeviceRebuild => {
                            self.report_device_lost("device generation bumped");
                            skip_ui = true;
                        }
                    }
                }
            }
        }
        if skip_ui {
            self.set_wait_until(event_loop, now);
            return;
        }

        // 4. Cadence governor (capture arrivals only — the governor counts
        //    capture frames, not UI repaints).
        if arrival && !self.governor.on_capture_frame(now) {
            self.set_wait_until(event_loop, now);
            return;
        }

        // 5. UI pass (frontend + present).
        let snapshot = self.port.with(|p| p.poll_status());
        self.last_sink_state = snapshot.sink_state.clone();
        let sink_state = snapshot.sink_state;
        let (vm, ui_scale) = self
            .frontend
            .with_controller(|ctrl| (ctrl.build_view_model(now_ms), ctrl.prefs().ui_scale));
        self.ctx.set_zoom_factor(ui_scale);
        self.frontend.set_tick_context(TickContext {
            sink_state,
            preview_slot: self.preview_slot,
            capture_dims: self.capture_dims,
            cadence: self.governor.cadence(),
            present_fps: self.present_fps,
            frame_ms: self.last_render_ms,
            preview_drops: self.governor.frames_dropped(),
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
        self.frontend
            .finish_platform_output(&self.window, event_loop);
        if self.frontend.take_reprobe() {
            self.reprobe();
        }

        // 6. Effects the shell/studio produced.
        let effects = self.frontend.take_effects();
        self.dispatch_effects(effects, event_loop);

        // 7. Present (tick 2 of the AM-29 submit model).
        if paint.painted {
            self.presenter.present(&mut self.backend);
            self.note_present(now);
        }
        self.update_window_title();
        self.set_wait_until(event_loop, now);
    }

    /// Execute effects outside the frame tick (mirrors
    /// `AppRuntime::dispatch_effects`).
    fn dispatch_effects(&mut self, effects: Vec<AppEffect>, event_loop: &ActiveEventLoop) {
        for effect in effects {
            match effect {
                AppEffect::UnquarantineShader(plugin_id) => {
                    self.port.with(|p| p.unquarantine_shader(&plugin_id));
                }
                AppEffect::ReconfigureCapture(req) => {
                    self.port.with(|p| p.reconfigure_capture(req));
                }
                AppEffect::SendOutputCmd(cmd) => {
                    self.port.with(|p| p.send_output_cmd(cmd));
                }
                AppEffect::QuitNow => event_loop.exit(),
                AppEffect::CopyToClipboard(text) => self.ctx.copy_text(text),
                AppEffect::OpenRvmDirPicker => self.spawn_rvm_picker(),
                AppEffect::OpenPluginFilePicker {
                    instance_id,
                    param_name,
                    extensions,
                } => self.spawn_file_picker(instance_id, param_name, extensions),
                // Reserved (M5: `vcam_setup_helper_available() == false`).
                AppEffect::LaunchVcamSetupHelper => {}
            }
        }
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
        if self.occluded {
            WindowAttention::Occluded
        } else if self.focused {
            WindowAttention::Focused
        } else {
            WindowAttention::Unfocused
        }
    }

    fn update_window_title(&mut self) {
        let dirty = self.frontend.with_controller(|ctrl| ctrl.is_dirty());
        self.window
            .set_title(if dirty { TITLE_DIRTY } else { TITLE_CLEAN });
    }

    fn rebind_preview_slots(&mut self) {
        for slot in PREVIEW_SLOTS {
            if let Some(view) = self.port.with(|p| p.preview_view(slot)) {
                self.backend.bind_external_texture(slot, &view);
            }
        }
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
            eprintln!("greencam: GPU device lost ({msg}); preview paused until restart");
        }
    }

    fn set_wait_until(&mut self, event_loop: &ActiveEventLoop, now: Instant) {
        let deadline = if self.ctx.has_requested_repaint() {
            now
        } else {
            now + self.governor.target_interval()
        };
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

    fn spawn_file_picker(&self, instance_id: u64, param_name: String, extensions: Vec<String>) {
        let proxy = self.proxy.clone();
        thread::spawn(move || {
            let mut dialog = rfd::FileDialog::new().set_title("Select layer asset file");
            if !extensions.is_empty() {
                dialog = dialog.add_filter("Layer assets", &extensions);
            }
            let path = dialog.pick_file();
            let _ = proxy.send_event(AppEvent::PluginFilePicked {
                instance_id,
                param_name,
                path,
            });
        });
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
