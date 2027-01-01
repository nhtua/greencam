//! [`AppRuntime`] — the headless-testable tick order (M5 spec §6.6, plan
//! Task 8a): `flush_frame_boundary` → `tick_render` → TDR generation sync →
//! [`PreviewCadenceGovernor`] → optional [`UiFrontend::run`] +
//! [`PreviewPresenter::present`] → [`AppEffect`] dispatch.
//!
//! Every collaborator is a seam: the pipeline goes through the frozen
//! [`PipelinePort`] (wrapped in a shared [`PortHandle`] so controller and
//! runtime drive the SAME session from one UI thread), the presenter through
//! [`PresenterPort`], the backend through [`UiRendererBackend`], the preview
//! views through [`PreviewSource`], and the frontend is optional (headless
//! runs have none). Zero egui/winit here — boundary-scanned.

use std::sync::{Arc, Mutex};
use std::time::Instant;

use greencam_core::{CaptureReq, PipelineConfig};
use greencam_gpu::compositor::PreviewSlot;
use greencam_io::RawCaptureFormat;
use greencam_plugin::manifest::PluginManifest;
use greencam_plugin::state::PluginDiagnostics;
use wgpu::{Device, Queue, TextureView};

use crate::app::controller::AppController;
use crate::app::effect::AppEffect;
use crate::app::pipeline::PipelineSession;
use crate::app::port::{
    ActiveSink, AiTelemetryView, ModelManagerAction, OutputCmd, PipelinePort, PluginManagerAction,
    PluginManagerView, RenderError, RenderTickOutcome, StatusSnapshot,
};
use crate::app::UiCommand;
use crate::surface::{
    FrameInput, PresenterPort, PresenterSync, PreviewCadence, PreviewCadenceGovernor,
    SurfaceFrameOutcome, UiFrontend, UiRendererBackend, WindowAttention, PREVIEW_SLOTS,
};

/// Shared handle over one [`PipelinePort`] implementation (`Arc<Mutex<P>>`).
/// The controller holds a clone and the runtime holds another; both drive the
/// SAME [`PipelineSession`] (or [`crate::app::port::MockPipeline`] in tests)
/// from the single UI thread — sequential lock/unlock, zero borrow locks, no
/// contention (AM-29 single submitter).
pub struct PortHandle<P: PipelinePort> {
    inner: Arc<Mutex<P>>,
}

impl<P: PipelinePort> PortHandle<P> {
    #[must_use]
    pub fn new(pipeline: P) -> Self {
        Self {
            inner: Arc::new(Mutex::new(pipeline)),
        }
    }

    /// Share an already-wrapped pipeline (e.g. the preview-view source handle).
    #[must_use]
    pub fn from_arc(inner: Arc<Mutex<P>>) -> Self {
        Self { inner }
    }

    /// The shared inner state (source-handle sharing + test observation).
    #[must_use]
    pub fn arc(&self) -> Arc<Mutex<P>> {
        Arc::clone(&self.inner)
    }

    /// Borrow the shared pipeline for observation or direct calls.
    pub fn with<R>(&self, f: impl FnOnce(&mut P) -> R) -> R {
        f(&mut *self.inner.lock().expect("pipeline mutex poisoned"))
    }
}

impl<P: PipelinePort> Clone for PortHandle<P> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

impl<P: PipelinePort> PipelinePort for PortHandle<P> {
    fn publish_config(&mut self, cfg: Arc<PipelineConfig>) {
        self.with(|p| p.publish_config(cfg));
    }

    fn reconfigure_capture(&mut self, req: CaptureReq) {
        self.with(|p| p.reconfigure_capture(req));
    }

    fn send_output_cmd(&mut self, cmd: OutputCmd) {
        self.with(|p| p.send_output_cmd(cmd));
    }

    fn unquarantine_shader(&mut self, plugin_id: &str) {
        self.with(|p| p.unquarantine_shader(plugin_id));
    }

    fn poll_status(&mut self) -> StatusSnapshot {
        self.with(|p| p.poll_status())
    }

    fn tick_render(&mut self) -> Result<RenderTickOutcome, RenderError> {
        self.with(|p| p.tick_render())
    }

    // UX-01 root cause (M5 UX remediation Task 2): the wrapper used to omit
    // these two methods, so they fell through to the trait defaults `None` —
    // the controller could never see a live sink (the CTA stayed on the green
    // Start while the pipeline streamed) nor the negotiated codec (finding
    // 17's row always fell back). Every `PipelinePort` method forwards; the
    // frozen `UiFrontend::run` seam (F32) is untouched.
    fn active_sink(&self) -> Option<ActiveSink> {
        self.with(|p| p.active_sink())
    }

    fn negotiated_wire_format(&self) -> Option<RawCaptureFormat> {
        self.with(|p| p.negotiated_wire_format())
    }

    fn set_matte_smooth(&mut self, smooth: f32) {
        self.with(|p| p.set_matte_smooth(smooth));
    }

    fn poll_ai_telemetry(&self) -> AiTelemetryView {
        self.with(|p| p.poll_ai_telemetry())
    }

    fn model_manager_action(&mut self, action: ModelManagerAction) {
        self.with(|p| p.model_manager_action(action));
    }

    fn retry_ai_model(&mut self) {
        self.with(|p| p.retry_ai_model());
    }

    fn poll_plugin_manager_view(&mut self) -> PluginManagerView {
        self.with(|p| p.poll_plugin_manager_view())
    }

    fn plugin_manager_action(&mut self, action: PluginManagerAction) {
        self.with(|p| p.plugin_manager_action(action));
    }

    fn manifests(&self) -> Vec<PluginManifest> {
        self.with(|p| p.manifests())
    }

    fn reset_trapped_plugin(&mut self, plugin_id: &str) {
        self.with(|p| p.reset_trapped_plugin(plugin_id));
    }

    fn poll_plugin_diagnostics(&self) -> Vec<PluginDiagnostics> {
        self.with(|p| p.poll_plugin_diagnostics())
    }

    fn poll_control_timing_ns(&self) -> u32 {
        self.with(|p| p.poll_control_timing_ns())
    }

    fn companion_state(&self) -> Option<greencam_companion::CompanionSessionState> {
        self.with(|p| p.companion_state())
    }

    fn select_companion_ip(&mut self, ip: std::net::Ipv4Addr) {
        self.with(|p| p.select_companion_ip(ip));
    }

    fn regenerate_companion_pin(&mut self) {
        self.with(|p| p.regenerate_companion_pin());
    }
}

/// Preview texture supply for TDR/resize rebinds (spec §6.6): the runtime
/// hands fresh per-slot views to [`UiRendererBackend::bind_external_texture`]
/// so no stale cross-device view survives a rebuild.
pub trait PreviewSource {
    /// The current view for `slot`, if the render plane has one yet.
    fn preview_view(&mut self, slot: PreviewSlot) -> Option<TextureView>;
}

impl<P: PipelinePort + PreviewSource> PreviewSource for PortHandle<P> {
    fn preview_view(&mut self, slot: PreviewSlot) -> Option<TextureView> {
        self.with(|p| p.preview_view(slot))
    }
}

/// Production wiring: `PipelineSession` exposes the engine's preview views
/// (the frozen `PipelinePort` deliberately carries no GPU handles — only the
/// app core needs them off the hot path).
impl PreviewSource for PipelineSession {
    fn preview_view(&mut self, slot: PreviewSlot) -> Option<TextureView> {
        self.engine().preview_view(slot).cloned()
    }
}

/// One tick's observable result (runtime-level + present-path outcome).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TickReport {
    /// Present-path outcome (spec §6.6 table + runtime outcomes).
    pub outcome: SurfaceFrameOutcome,
    /// `tick_render` ran; `false` when the TDR gate skipped the whole tick
    /// (recovery pending — the pipeline device is gone or mid-rebuild).
    pub render_ticked: bool,
    /// The optional frontend pass ran.
    pub ui_ran: bool,
    /// Generations seen this tick (0 when the render tick failed).
    pub device_generation: u64,
    pub target_generation: u64,
}

/// The frame-tick orchestrator (spec §6.6). Owns the controller, the shared
/// pipeline handle, the presenter/backend/source/frontend seams, and the Task
/// 5 cadence governor. Headless: no surface, no frontend — the render tick
/// still runs end to end (`NoSurface` outcome).
pub struct AppRuntime<P: PipelinePort> {
    controller: AppController,
    port: PortHandle<P>,
    presenter: Box<dyn PresenterPort>,
    backend: Box<dyn UiRendererBackend>,
    source: Box<dyn PreviewSource>,
    frontend: Option<Box<dyn UiFrontend>>,
    governor: PreviewCadenceGovernor,
    start: Instant,
    /// Set when the render tick failed or `device_generation` bumped; the
    /// shell runs engine recovery, then calls [`Self::recover_tdr`]. While
    /// set, [`Self::tick`] is gated: the pipeline is never ticked and no UI
    /// pass runs (finding 7 — no tick against a gone/mid-rebuild device).
    tdr_pending: bool,
    /// The generations the last `DeviceRebuild` sync reported (finding 7):
    /// `recover_tdr` installs THESE, because the presenter deliberately still
    /// holds the old epochs. `Some((0, 0))` on the `RenderError::DeviceLost`
    /// path means "unset" — the next sync adopts the engine baseline per the
    /// [`PresenterPort`] 0/0 contract.
    pending_generations: Option<(u64, u64)>,
    /// Set by `AppEffect::QuitNow`; the shell drains it.
    quit_requested: bool,
    /// Effects the runtime cannot execute (clipboard, native pickers) — the
    /// Task 9 shell drains them off the frame tick.
    shell_effects: Vec<AppEffect>,
    /// Occlusion was detected via the surface; restored to `Focused` on the
    /// first successful present after it.
    was_occluded: bool,
    /// The last explicit winit attention event from the frontend (finding 41):
    /// `None` = no event yet. Tracked SEPARATELY from surface occlusion — an
    /// explicit `Unfocused` wins over occlusion; an explicit `Focused` does
    /// NOT override a surface-detected occlusion.
    explicit_attention: Option<WindowAttention>,
}

impl<P: PipelinePort> AppRuntime<P> {
    pub fn new(
        controller: AppController,
        port: PortHandle<P>,
        source: Box<dyn PreviewSource>,
        presenter: Box<dyn PresenterPort>,
        backend: Box<dyn UiRendererBackend>,
        frontend: Option<Box<dyn UiFrontend>>,
    ) -> Self {
        Self {
            controller,
            port,
            source,
            presenter,
            backend,
            frontend,
            governor: PreviewCadenceGovernor::new(),
            start: Instant::now(),
            tdr_pending: false,
            pending_generations: None,
            quit_requested: false,
            shell_effects: Vec::new(),
            was_occluded: false,
            explicit_attention: None,
        }
    }

    /// One frame tick, exact spec §6.6 order. The UI pass (frontend +
    /// present) runs only when the governor allows and the frontend exists;
    /// TDR skips it entirely.
    pub fn tick(&mut self) -> TickReport {
        let mut report = TickReport {
            outcome: SurfaceFrameOutcome::NoSurface,
            render_ticked: false,
            ui_ran: false,
            device_generation: 0,
            target_generation: 0,
        };

        // 0. TDR gate (finding 7): while recovery is pending the render device
        // is gone or mid-rebuild — touch neither the pipeline nor the UI.
        // Report DeviceLost until the shell runs engine recovery and calls
        // `recover_tdr` with the fresh handles.
        if self.tdr_pending {
            report.outcome = SurfaceFrameOutcome::DeviceLost;
            return report;
        }

        let now_instant = Instant::now();
        let now_ms = u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX);

        // 1. Frame boundary: at most one coalesced config publish (OPEN-UI-2).
        self.controller.flush_frame_boundary();

        // 2. Render tick (tick 1 of the AM-29 submit model).
        let outcome = match self.port.tick_render() {
            Err(RenderError::DeviceLost(_)) => {
                report.render_ticked = true;
                self.tdr_pending = true;
                // No fresh epochs exist (the tick failed): install "unset"
                // so the post-recovery sync adopts the engine baseline.
                self.pending_generations = Some((0, 0));
                report.outcome = SurfaceFrameOutcome::DeviceLost;
                return report;
            }
            Ok(outcome) => outcome,
        };
        report.render_ticked = true;
        report.device_generation = outcome.device_generation;
        report.target_generation = outcome.target_generation;

        // 3. TDR generation sync.
        match self
            .presenter
            .sync_generations(outcome.device_generation, outcome.target_generation)
        {
            // First-sync adoption (0/0 → engine baseline): a baseline above
            // generation 1 means the engine already replaced the preview
            // targets (finding 8 — every replacement including the first
            // install bumps the epoch), and the presenter reports
            // `TargetRebind` for it — the arm below rebinds. A plain startup
            // baseline reports `UpToDate` and needs nothing.
            PresenterSync::UpToDate => {}
            PresenterSync::TargetRebind => self.rebind_preview_slots(),
            PresenterSync::DeviceRebuild => {
                // Dropped frame: skip the UI pass; the shell recovers the
                // engine, then calls `recover_tdr` with the fresh handles.
                // Record the reported generations — the presenter still
                // holds the OLD epochs (finding 7).
                self.tdr_pending = true;
                self.pending_generations =
                    Some((outcome.device_generation, outcome.target_generation));
                report.outcome = SurfaceFrameOutcome::DeviceLost;
                return report;
            }
        }

        // 4. Cadence governor (Task 5): cap/shed/idle gate on the UI pass.
        if !self.governor.on_capture_frame(now_instant) {
            report.outcome = SurfaceFrameOutcome::Shed;
            return report;
        }

        // 5. Optional UI pass + present (tick 2, only when painted).
        let Some(frontend) = self.frontend.as_mut() else {
            report.outcome = SurfaceFrameOutcome::NoSurface;
            return report;
        };
        let (width, height) = self.presenter.surface_size();
        let input = FrameInput {
            surface_width: width,
            surface_height: height,
            now_ms,
        };
        let vm = self.controller.build_view_model(now_ms);
        let (commands, paint) = frontend.run(&vm, self.controller.strings(), input);
        report.ui_ran = true;
        self.apply_commands(commands);
        if !paint.painted {
            report.outcome = SurfaceFrameOutcome::NotPainted;
            return report;
        }

        let outcome = self.presenter.present(self.backend.as_mut());
        self.track_attention(outcome);
        report.outcome = outcome;
        report
    }

    /// Full TDR sequence (spec §6.6) once the shell's engine recovery hands
    /// over the post-recovery handles: presenter reconfigure on the NEW
    /// device → backend atlas rebuild → all 3 `PreviewSlot` rebinds. Strictly
    /// ordered — no cross-device command ever reaches the old handles.
    pub fn recover_tdr(&mut self, device: Device, queue: Queue) {
        // Finding 7: install the generations the failed sync reported — the
        // presenter deliberately still holds the OLD epochs until now. A
        // `RenderError::DeviceLost` path recorded `(0, 0)` ("unset"), so the
        // next sync adopts the engine baseline per the PresenterPort contract.
        // `None` (recover_tdr without a detected TDR) falls back to the
        // presenter's current generations.
        let (device_generation, target_generation) =
            self.pending_generations.unwrap_or_else(|| {
                (
                    self.presenter.device_generation(),
                    self.presenter.target_generation(),
                )
            });
        self.pending_generations = None;
        self.presenter.reconfigure_for_tdr(
            device.clone(),
            queue.clone(),
            device_generation,
            target_generation,
        );
        self.backend
            .rebuild_on_device_lost(&device, &queue, self.presenter.surface_format());
        self.rebind_preview_slots();
        self.tdr_pending = false;
    }

    /// Execute effects outside the frame tick. Port-shaped effects run
    /// inline; `QuitNow` raises the quit flag; clipboard/picker effects are
    /// queued for the shell ([`Self::take_shell_effects`]).
    pub fn dispatch_effects(&mut self, effects: Vec<AppEffect>) {
        for effect in effects {
            match effect {
                AppEffect::UnquarantineShader(plugin_id) => {
                    self.port.unquarantine_shader(&plugin_id);
                }
                AppEffect::ResetTrappedPlugin(plugin_id) => {
                    self.port.reset_trapped_plugin(&plugin_id);
                }
                AppEffect::ReconfigureCapture(req) => self.port.reconfigure_capture(req),
                AppEffect::SendOutputCmd(cmd) => self.port.send_output_cmd(cmd),
                AppEffect::QuitNow => self.quit_requested = true,
                other => self.shell_effects.push(other),
            }
        }
    }

    /// `true` between a detected TDR and [`Self::recover_tdr`].
    #[must_use]
    pub fn tdr_pending(&self) -> bool {
        self.tdr_pending
    }

    /// Drain the quit request raised by [`AppEffect::QuitNow`].
    pub fn take_quit_request(&mut self) -> bool {
        std::mem::take(&mut self.quit_requested)
    }

    /// Drain effects the shell must execute (clipboard, native pickers).
    pub fn take_shell_effects(&mut self) -> Vec<AppEffect> {
        std::mem::take(&mut self.shell_effects)
    }

    /// Window focus/occlusion update from the frontend event loop (spec
    /// §6.6: unfocused/occluded idle the preview to 1 Hz; the pipeline never
    /// idles). Recorded as the explicit attention source and reconciled with
    /// surface occlusion by [`Self::sync_attention`] (finding 41).
    pub fn set_window_attention(&mut self, attention: WindowAttention) {
        self.explicit_attention = Some(attention);
        self.sync_attention();
    }

    /// The cadence right now — the frontend uses it for
    /// `ControlFlow::WaitUntil(min(cadence, repaint_after))`.
    #[must_use]
    pub fn cadence(&self) -> PreviewCadence {
        self.governor.cadence()
    }

    /// Rebind all 3 preview slots with fresh views (resize/TDR, off hot path).
    fn rebind_preview_slots(&mut self) {
        for slot in PREVIEW_SLOTS {
            if let Some(view) = self.source.preview_view(slot) {
                self.backend.bind_external_texture(slot, &view);
            }
        }
    }

    fn apply_commands(&mut self, commands: Vec<UiCommand>) {
        if commands.is_empty() {
            return;
        }
        let mut effects = Vec::new();
        for cmd in commands {
            effects.extend(self.controller.apply(cmd));
        }
        self.dispatch_effects(effects);
    }

    /// Surface-derived attention tracking: `Occluded` idles the governor to
    /// 1 Hz; the first successful present after occlusion clears the flag
    /// (winit focus events still win via [`Self::set_window_attention`]).
    /// Both sources feed [`Self::sync_attention`], so a present outcome can
    /// never silently override an explicit `Unfocused` event (finding 41).
    fn track_attention(&mut self, outcome: SurfaceFrameOutcome) {
        if outcome == SurfaceFrameOutcome::Occluded {
            self.was_occluded = true;
        } else if self.was_occluded {
            self.was_occluded = false;
        }
        self.sync_attention();
    }

    /// Derive the governor attention from both sources (finding 41):
    ///
    /// * an explicit `Unfocused` window event wins over everything — a
    ///   successful present never restores `Focused` over it;
    /// * an explicit `Focused` (or no event at all) does NOT override a
    ///   surface-detected occlusion — `was_occluded` keeps the preview idled
    ///   until a successful present proves the window is visible again.
    fn sync_attention(&mut self) {
        let attention = match self.explicit_attention {
            Some(WindowAttention::Unfocused) => WindowAttention::Unfocused,
            Some(_) | None if self.was_occluded => WindowAttention::Occluded,
            Some(_) | None => WindowAttention::Focused,
        };
        self.governor.set_attention(attention);
    }
}

/// Convenience for the shell: build a runtime over a fresh controller.
#[must_use]
pub fn build_runtime<P: PipelinePort + PreviewSource + 'static>(
    pipeline: PortHandle<P>,
    presenter: Box<dyn PresenterPort>,
    backend: Box<dyn UiRendererBackend>,
    frontend: Option<Box<dyn UiFrontend>>,
    store: crate::app::persistence::SettingsStore,
) -> AppRuntime<P> {
    let source = PortHandle::from_arc(pipeline.arc());
    let controller = AppController::new(
        Box::new(pipeline.clone()),
        store,
        greencam_io::host::current_platform(),
    );
    AppRuntime::new(
        controller,
        pipeline,
        Box::new(source),
        presenter,
        backend,
        frontend,
    )
}

/// `HostPlatform` re-export anchor for the runtime tests (keeps the frozen
/// controller construction in one place).
#[cfg(test)]
pub(crate) fn test_platform() -> greencam_core::HostPlatform {
    greencam_core::HostPlatform::Linux
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::app::command::QuitChoice;
    use crate::app::persistence::SettingsStore;
    use crate::app::port::{ActiveSink, MockPipeline, RenderTickOutcome};
    use crate::app::UiViewModel;
    use crate::surface::PaintOutput;
    use greencam_gpu::{create_camera_base_texture, GpuContext};
    use std::sync::atomic::{AtomicUsize, Ordering};

    type Log<T> = Arc<Mutex<Vec<T>>>;

    /// Shared recording channel: every mock writes into Arc clones the test
    /// keeps, so assertions never need downcasts through `Box<dyn ...>`.
    #[derive(Clone, Default)]
    struct Recorder {
        syncs: Log<(u64, u64)>,
        reconfigures: Log<(u64, u64)>,
        presents: Log<u64>,
        binds: Log<PreviewSlot>,
        rebuilds: Log<u64>,
        ticks_at_run: Log<u64>,
    }

    struct RecordingPresenter {
        recorder: Recorder,
        device_generation: u64,
        target_generation: u64,
        present_outcome: SurfaceFrameOutcome,
    }

    impl Default for RecordingPresenter {
        fn default() -> Self {
            Self {
                recorder: Recorder::default(),
                device_generation: 0,
                target_generation: 0,
                present_outcome: SurfaceFrameOutcome::Presented,
            }
        }
    }

    impl PresenterPort for RecordingPresenter {
        fn device_generation(&self) -> u64 {
            self.device_generation
        }

        fn target_generation(&self) -> u64 {
            self.target_generation
        }

        fn sync_generations(
            &mut self,
            device_generation: u64,
            target_generation: u64,
        ) -> PresenterSync {
            self.recorder
                .syncs
                .lock()
                .expect("log")
                .push((device_generation, target_generation));
            if self.device_generation == 0 && self.target_generation == 0 {
                // Mirror PreviewPresenter (finding 8): adopt the baseline; a
                // target above 1 means the engine already replaced the
                // preview targets, so the first sync rebinds.
                self.device_generation = device_generation;
                self.target_generation = target_generation;
                return if target_generation > 1 {
                    PresenterSync::TargetRebind
                } else {
                    PresenterSync::UpToDate
                };
            }
            if device_generation != self.device_generation {
                // Mirror PreviewPresenter (finding 7): never adopt a changed
                // device epoch before the handles exist — keep reporting
                // DeviceRebuild until `reconfigure_for_tdr` installs them.
                return PresenterSync::DeviceRebuild;
            }
            if target_generation != self.target_generation {
                self.target_generation = target_generation;
                return PresenterSync::TargetRebind;
            }
            PresenterSync::UpToDate
        }

        fn reconfigure_for_tdr(
            &mut self,
            _device: Device,
            _queue: Queue,
            device_generation: u64,
            target_generation: u64,
        ) {
            self.recorder
                .reconfigures
                .lock()
                .expect("log")
                .push((device_generation, target_generation));
            self.device_generation = device_generation;
            self.target_generation = target_generation;
        }

        fn surface_size(&self) -> (u32, u32) {
            (1280, 720)
        }

        fn surface_format(&self) -> wgpu::TextureFormat {
            wgpu::TextureFormat::Bgra8Unorm
        }

        fn present(&mut self, _backend: &mut dyn UiRendererBackend) -> SurfaceFrameOutcome {
            self.recorder.presents.lock().expect("log").push(1);
            self.present_outcome
        }

        fn frames_dropped(&self) -> u64 {
            0
        }
    }

    #[derive(Default)]
    struct RecordingBackend {
        recorder: Recorder,
    }

    impl UiRendererBackend for RecordingBackend {
        fn bind_external_texture(&mut self, slot: PreviewSlot, _view: &TextureView) {
            self.recorder.binds.lock().expect("log").push(slot);
        }

        fn prepare_and_encode(
            &mut self,
            _encoder: &mut wgpu::CommandEncoder,
            _target: &TextureView,
        ) {
        }

        fn rebuild_on_device_lost(
            &mut self,
            _device: &Device,
            _queue: &Queue,
            _format: wgpu::TextureFormat,
        ) {
            self.recorder.rebuilds.lock().expect("log").push(1);
        }
    }

    #[derive(Default)]
    struct MockSource {
        views: Vec<Option<TextureView>>,
    }

    impl PreviewSource for MockSource {
        fn preview_view(&mut self, slot: PreviewSlot) -> Option<TextureView> {
            self.views.get(slot as usize).cloned().flatten()
        }
    }

    struct RecordingFrontend {
        port: PortHandle<MockPipeline>,
        recorder: Recorder,
        paint: PaintOutput,
        commands: Vec<UiCommand>,
    }

    impl UiFrontend for RecordingFrontend {
        fn run(
            &mut self,
            _vm: &UiViewModel,
            _strings: &crate::app::i18n::StringTable,
            _input: FrameInput,
        ) -> (Vec<UiCommand>, PaintOutput) {
            // Observation seam: the pipeline's tick count AT frontend-run time
            // proves render ran first (0 would mean UI preceded render).
            let ticks = self.port.with(|m| m.ticks);
            self.recorder.ticks_at_run.lock().expect("log").push(ticks);
            (std::mem::take(&mut self.commands), self.paint)
        }
    }

    struct Fixtures {
        runtime: AppRuntime<MockPipeline>,
        port: PortHandle<MockPipeline>,
        recorder: Recorder,
    }

    static TEST_DIR_SEQ: AtomicUsize = AtomicUsize::new(0);

    fn test_store() -> SettingsStore {
        let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        SettingsStore::with_root(
            std::env::temp_dir().join(format!("greencam-ui-runtime-{}-{seq}", std::process::id())),
        )
    }

    fn headless_gpu() -> (Device, Queue) {
        let ctx = GpuContext::new_headless().expect("headless GPU adapter + device");
        (ctx.device().clone(), ctx.queue().clone())
    }

    /// Three real 1×1 preview views (headless texture creation needs no
    /// window — only surfaces do).
    fn headless_views(device: &Device) -> Vec<TextureView> {
        (0..3)
            .map(|_| {
                create_camera_base_texture(device, 1, 1)
                    .create_view(&wgpu::TextureViewDescriptor::default())
            })
            .collect()
    }

    fn fixtures(
        port: PortHandle<MockPipeline>,
        frontend: Option<Box<dyn UiFrontend>>,
        views: Vec<TextureView>,
        present_outcome: SurfaceFrameOutcome,
        recorder: Recorder,
    ) -> Fixtures {
        let presenter = RecordingPresenter {
            recorder: recorder.clone(),
            present_outcome,
            ..Default::default()
        };
        let source = MockSource {
            views: views.into_iter().map(Some).collect(),
        };
        let runtime = AppRuntime::new(
            AppController::new(Box::new(port.clone()), test_store(), test_platform()),
            port.clone(),
            Box::new(source),
            Box::new(presenter),
            Box::new(RecordingBackend {
                recorder: recorder.clone(),
            }),
            frontend,
        );
        Fixtures {
            runtime,
            port,
            recorder,
        }
    }

    fn default_outcome() -> RenderTickOutcome {
        RenderTickOutcome {
            preview_slot: 0,
            width: 640,
            height: 360,
            passthrough: true,
            render_passes_executed: 0,
            ping_pong_swaps: 0,
            device_generation: 1,
            target_generation: 1,
        }
    }

    /// MockPipeline with a canned tick outcome (struct-update, not
    /// default-then-assign — clippy::field_reassign_with_default).
    fn mock_pipeline_with(outcome: Result<RenderTickOutcome, RenderError>) -> MockPipeline {
        MockPipeline {
            tick_outcome: outcome,
            ..MockPipeline::default()
        }
    }

    /// UX-01 root cause (M5 UX remediation Task 2): [`PortHandle`] forwards
    /// the liveness + negotiated-codec reads instead of letting them fall
    /// through to the trait defaults `None` — the production box is
    /// `PortHandle<PipelineSession>`; the forwarding semantics are identical
    /// for any [`PipelinePort`], proven here with a canned mock. The full
    /// cycle on a real `PipelineSession` lives in the ignored hardware test
    /// `tests/vcam_cta_full_cycle.rs`.
    #[test]
    fn port_handle_forwards_liveness_and_negotiated_codec() {
        let handle = PortHandle::new(MockPipeline {
            active_sink: Some(ActiveSink {
                id: "v4l2loopback".to_owned(),
                kind: greencam_core::SinkKind::VirtualCamera,
                generation: 3,
            }),
            negotiated_codec: Some(RawCaptureFormat::Nv12),
            ..MockPipeline::default()
        });
        assert_eq!(
            PipelinePort::active_sink(&handle).map(|s| s.generation),
            Some(3),
            "PortHandle must forward active_sink(), never the trait-default None"
        );
        assert_eq!(
            PipelinePort::negotiated_wire_format(&handle),
            Some(RawCaptureFormat::Nv12),
            "PortHandle must forward negotiated_wire_format() (finding 17)"
        );
    }

    #[test]
    fn port_handle_forwards_plugin_manager_and_manifests() {
        let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../plugins/tint-color.gcplug");
        let manifest = greencam_plugin::manifest::load_plugin_manifest(&manifest_dir)
            .expect("fixture manifest");
        let mut handle = PortHandle::new(MockPipeline {
            plugin_manager_view: PluginManagerView {
                revision: 7,
                ..PluginManagerView::default()
            },
            manifests: vec![manifest],
            ..MockPipeline::default()
        });
        assert_eq!(
            PipelinePort::poll_plugin_manager_view(&mut handle).revision,
            7
        );
        PipelinePort::plugin_manager_action(&mut handle, PluginManagerAction::CheckUpdates);
        assert_eq!(
            handle.with(|m| m.plugin_manager_actions.clone()),
            vec![PluginManagerAction::CheckUpdates]
        );
        let ids: Vec<String> = PipelinePort::manifests(&handle)
            .into_iter()
            .map(|m| m.id)
            .collect();
        assert_eq!(ids, vec!["tint-color"]);
    }

    // ------------------------------------------------------------------
    // Tick order (acceptance: render BEFORE the optional UI pass)
    // ------------------------------------------------------------------

    #[test]
    fn tick_runs_render_before_optional_ui_pass() {
        let port = PortHandle::new(MockPipeline::default());
        let recorder = Recorder::default();
        let frontend = RecordingFrontend {
            port: port.clone(),
            recorder: recorder.clone(),
            paint: PaintOutput { painted: true },
            commands: Vec::new(),
        };
        let mut fx = fixtures(
            port,
            Some(Box::new(frontend)),
            Vec::new(),
            SurfaceFrameOutcome::Presented,
            recorder.clone(),
        );
        let report = fx.runtime.tick();
        assert!(report.render_ticked);
        assert!(report.ui_ran);
        assert_eq!(report.outcome, SurfaceFrameOutcome::Presented);
        // Exactly one render tick had completed when the frontend ran.
        assert_eq!(*fx.recorder.ticks_at_run.lock().expect("log"), vec![1]);
        assert_eq!(*fx.recorder.presents.lock().expect("log"), vec![1]);
    }

    #[test]
    fn headless_tick_without_frontend_still_renders() {
        let port = PortHandle::new(MockPipeline::default());
        let mut fx = fixtures(
            port.clone(),
            None,
            Vec::new(),
            SurfaceFrameOutcome::Presented,
            Recorder::default(),
        );
        let report = fx.runtime.tick();
        assert!(report.render_ticked);
        assert_eq!(report.outcome, SurfaceFrameOutcome::NoSurface);
        assert_eq!(fx.port.with(|m| m.ticks), 1);
    }

    // ------------------------------------------------------------------
    // TDR (acceptance: generation bump → surface reconfigure + backend rebuild)
    // ------------------------------------------------------------------

    #[test]
    fn tdr_generation_bump_triggers_reconfigure_rebuild_and_three_slot_rebind() {
        let (device, queue) = headless_gpu();
        let views = headless_views(&device);
        let pipeline = MockPipeline::default();
        let port = PortHandle::new(pipeline);
        let mut fx = fixtures(
            port.clone(),
            None,
            views,
            SurfaceFrameOutcome::Presented,
            Recorder::default(),
        );

        // First tick establishes the (1, 1) baseline.
        let baseline = fx.runtime.tick();
        assert_eq!(baseline.outcome, SurfaceFrameOutcome::NoSurface);
        assert_eq!(baseline.device_generation, 1);
        assert!(
            fx.recorder.binds.lock().expect("log").is_empty(),
            "a plain (1, 1) startup baseline needs no rebind"
        );

        // Mid-session TDR: the engine recovers and bumps device_generation.
        port.with(|m| {
            m.tick_outcome = Ok(RenderTickOutcome {
                device_generation: 2,
                ..default_outcome()
            });
        });
        let report = fx.runtime.tick();
        assert_eq!(report.outcome, SurfaceFrameOutcome::DeviceLost);
        assert!(!report.ui_ran);
        assert!(fx.runtime.tdr_pending());
        assert_eq!(
            *fx.recorder.syncs.lock().expect("log"),
            vec![(1, 1), (2, 1)]
        );

        fx.runtime.recover_tdr(device, queue);
        assert_eq!(*fx.recorder.reconfigures.lock().expect("log"), vec![(2, 1)]);
        assert_eq!(fx.recorder.rebuilds.lock().expect("log").len(), 1);
        assert_eq!(
            *fx.recorder.binds.lock().expect("log"),
            vec![
                // TDR recovery rebind → 3 (the (1, 1) baseline tick never
                // rebinds: no replacement is reflected in the epochs).
                PreviewSlot::CameraBase,
                PreviewSlot::TargetA,
                PreviewSlot::TargetB,
            ]
        );
        assert!(!fx.runtime.tdr_pending());
    }

    /// Finding 8: a first-sync baseline above generation 1 — the engine's
    /// first install bumped the epoch — rebinds all 3 preview slots on tick 1,
    /// before the UI pass reads them.
    #[test]
    fn first_sync_replaced_baseline_rebinds_three_slots() {
        let (device, _queue) = headless_gpu();
        let views = headless_views(&device);
        let pipeline = MockPipeline::default();
        let port = PortHandle::new(pipeline);
        let mut fx = fixtures(
            port.clone(),
            None,
            views,
            SurfaceFrameOutcome::Presented,
            Recorder::default(),
        );
        // The engine's first install bumped the target epoch: 1 → 2.
        port.with(|m| {
            m.tick_outcome = Ok(RenderTickOutcome {
                target_generation: 2,
                ..default_outcome()
            });
        });

        let report = fx.runtime.tick();
        assert_eq!(report.outcome, SurfaceFrameOutcome::NoSurface);
        assert_eq!(report.target_generation, 2);
        assert_eq!(
            *fx.recorder.binds.lock().expect("log"),
            vec![
                PreviewSlot::CameraBase,
                PreviewSlot::TargetA,
                PreviewSlot::TargetB,
            ],
            "a replaced-target baseline rebinds on the first sync"
        );
        assert!(!fx.runtime.tdr_pending());
    }

    #[test]
    fn device_lost_tick_skips_ui_and_marks_pending() {
        let pipeline = mock_pipeline_with(Err(RenderError::DeviceLost("simulated TDR".to_owned())));
        let port = PortHandle::new(pipeline);
        let mut fx = fixtures(
            port.clone(),
            None,
            Vec::new(),
            SurfaceFrameOutcome::Presented,
            Recorder::default(),
        );
        let report = fx.runtime.tick();
        assert!(report.render_ticked);
        assert_eq!(report.outcome, SurfaceFrameOutcome::DeviceLost);
        assert!(!report.ui_ran);
        assert!(fx.runtime.tdr_pending());
    }

    /// Finding 7: while TDR recovery is pending, ticks are gated — the
    /// pipeline is never ticked again (the device is gone or mid-rebuild)
    /// and no UI pass runs.
    #[test]
    fn ticks_are_gated_while_tdr_recovery_is_pending() {
        let pipeline = mock_pipeline_with(Err(RenderError::DeviceLost("simulated TDR".to_owned())));
        let port = PortHandle::new(pipeline);
        let mut fx = fixtures(
            port.clone(),
            None,
            Vec::new(),
            SurfaceFrameOutcome::Presented,
            Recorder::default(),
        );
        let first = fx.runtime.tick();
        assert_eq!(first.outcome, SurfaceFrameOutcome::DeviceLost);
        assert!(first.render_ticked);
        assert!(fx.runtime.tdr_pending());

        let ticks_before = fx.port.with(|m| m.ticks);
        let second = fx.runtime.tick();
        assert_eq!(second.outcome, SurfaceFrameOutcome::DeviceLost);
        assert!(
            !second.render_ticked,
            "the gated tick must not touch the port"
        );
        assert!(!second.ui_ran);
        assert_eq!(fx.port.with(|m| m.ticks), ticks_before);
    }

    /// Finding 41: an explicit `Focused` window event must NOT override a
    /// surface-detected occlusion — the preview stays idled until a
    /// successful present proves the window is visible again.
    #[test]
    fn explicit_focus_does_not_override_surface_occlusion() {
        let port = PortHandle::new(MockPipeline::default());
        let frontend = RecordingFrontend {
            port: port.clone(),
            recorder: Recorder::default(),
            paint: PaintOutput { painted: true },
            commands: Vec::new(),
        };
        let mut fx = fixtures(
            port,
            Some(Box::new(frontend)),
            Vec::new(),
            SurfaceFrameOutcome::Occluded,
            Recorder::default(),
        );
        let report = fx.runtime.tick();
        assert_eq!(report.outcome, SurfaceFrameOutcome::Occluded);
        assert_eq!(fx.runtime.cadence(), PreviewCadence::Hz1);

        // Pre-fix this flipped the governor straight to Focused (60 Hz) while
        // the surface still reported the window occluded.
        fx.runtime.set_window_attention(WindowAttention::Focused);
        assert_eq!(
            fx.runtime.cadence(),
            PreviewCadence::Hz1,
            "surface occlusion outranks an explicit Focused event"
        );
    }

    // ------------------------------------------------------------------
    // Governor interaction
    // ------------------------------------------------------------------

    #[test]
    fn occluded_outcome_idles_governor_to_1hz() {
        let port = PortHandle::new(MockPipeline::default());
        let frontend = RecordingFrontend {
            port: port.clone(),
            recorder: Recorder::default(),
            paint: PaintOutput { painted: true },
            commands: Vec::new(),
        };
        let mut fx = fixtures(
            port,
            Some(Box::new(frontend)),
            Vec::new(),
            SurfaceFrameOutcome::Occluded,
            Recorder::default(),
        );
        let report = fx.runtime.tick();
        assert_eq!(report.outcome, SurfaceFrameOutcome::Occluded);
        assert!(report.ui_ran);
        // Spec §6.6: occluded → governor idles to 1 Hz (pipeline unaffected).
        assert_eq!(fx.runtime.cadence(), PreviewCadence::Hz1);
    }

    #[test]
    fn unfocused_window_sheds_the_second_tick() {
        let port = PortHandle::new(MockPipeline::default());
        let recorder = Recorder::default();
        let frontend = RecordingFrontend {
            port: port.clone(),
            recorder: recorder.clone(),
            paint: PaintOutput { painted: true },
            commands: Vec::new(),
        };
        let mut fx = fixtures(
            port,
            Some(Box::new(frontend)),
            Vec::new(),
            SurfaceFrameOutcome::Presented,
            recorder.clone(),
        );
        fx.runtime.set_window_attention(WindowAttention::Unfocused);
        let first = fx.runtime.tick();
        assert_eq!(
            first.outcome,
            SurfaceFrameOutcome::Presented,
            "first frame always presents"
        );
        let second = fx.runtime.tick();
        assert_eq!(second.outcome, SurfaceFrameOutcome::Shed);
        assert!(!second.ui_ran);
    }

    // ------------------------------------------------------------------
    // Effect dispatch
    // ------------------------------------------------------------------

    #[test]
    fn quit_command_raises_the_quit_request() {
        let port = PortHandle::new(MockPipeline::default());
        let recorder = Recorder::default();
        let frontend = RecordingFrontend {
            port: port.clone(),
            recorder: recorder.clone(),
            paint: PaintOutput { painted: false },
            commands: vec![UiCommand::Quit(QuitChoice::DiscardAndQuit)],
        };
        let mut fx = fixtures(
            port,
            Some(Box::new(frontend)),
            Vec::new(),
            SurfaceFrameOutcome::Presented,
            recorder.clone(),
        );
        let report = fx.runtime.tick();
        assert_eq!(report.outcome, SurfaceFrameOutcome::NotPainted);
        assert!(fx.runtime.take_quit_request());
        assert!(!fx.runtime.take_quit_request());
    }

    #[test]
    fn unquarantine_effect_reaches_the_pipeline() {
        let port = PortHandle::new(MockPipeline::default());
        let mut fx = fixtures(
            port.clone(),
            None,
            Vec::new(),
            SurfaceFrameOutcome::Presented,
            Recorder::default(),
        );
        fx.runtime
            .dispatch_effects(vec![AppEffect::UnquarantineShader("tint-color".to_owned())]);
        assert_eq!(
            fx.port.with(|m| m.unquarantine_calls.clone()),
            vec!["tint-color".to_owned()]
        );
    }

    #[test]
    fn shell_effects_are_queued_for_the_task9_shell() {
        let port = PortHandle::new(MockPipeline::default());
        let mut fx = fixtures(
            port.clone(),
            None,
            Vec::new(),
            SurfaceFrameOutcome::Presented,
            Recorder::default(),
        );
        fx.runtime.dispatch_effects(vec![AppEffect::CopyToClipboard(
            "cargo install greencam".to_owned(),
        )]);
        let drained = fx.runtime.take_shell_effects();
        assert_eq!(drained.len(), 1);
        assert!(fx.runtime.take_shell_effects().is_empty());
    }

    #[test]
    fn port_handle_and_runtime_forward_tier2_methods() {
        let diag = PluginDiagnostics {
            plugin_id: "golden-aura".to_owned(),
            state: greencam_plugin::state::PluginState::Trapped,
            tier: greencam_plugin::state::PluginTier::Tier2Wasm,
            trusted: false,
            trapped_count: 2,
            uniform_overrun_count: 1,
            last_trap_reason: Some("fuel limit exceeded".to_owned()),
        };
        let port = PortHandle::new(MockPipeline {
            plugin_diagnostics: vec![diag.clone()],
            control_timing_ns: 85_000,
            ..MockPipeline::default()
        });
        assert_eq!(PipelinePort::poll_plugin_diagnostics(&port), vec![diag]);
        assert_eq!(PipelinePort::poll_control_timing_ns(&port), 85_000);

        let mut fx = fixtures(
            port.clone(),
            None,
            Vec::new(),
            SurfaceFrameOutcome::Presented,
            Recorder::default(),
        );
        fx.runtime
            .dispatch_effects(vec![AppEffect::ResetTrappedPlugin(
                "golden-aura".to_owned(),
            )]);
        assert_eq!(
            fx.port.with(|m| m.reset_trapped_calls.clone()),
            vec!["golden-aura".to_owned()]
        );
    }
}
