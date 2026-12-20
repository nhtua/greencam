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
use wgpu::{Device, Queue, TextureView};

use crate::app::controller::AppController;
use crate::app::effect::AppEffect;
use crate::app::pipeline::PipelineSession;
use crate::app::port::{OutputCmd, PipelinePort, RenderError, RenderTickOutcome, StatusSnapshot};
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
    /// `tick_render` ran (false only if the tick was skipped — never today).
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
    /// shell runs engine recovery, then calls [`Self::recover_tdr`].
    tdr_pending: bool,
    /// Set by `AppEffect::QuitNow`; the shell drains it.
    quit_requested: bool,
    /// Effects the runtime cannot execute (clipboard, native pickers) — the
    /// Task 9 shell drains them off the frame tick.
    shell_effects: Vec<AppEffect>,
    /// Occlusion was detected via the surface; restored to `Focused` on the
    /// first successful present after it.
    was_occluded: bool,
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
            quit_requested: false,
            shell_effects: Vec::new(),
            was_occluded: false,
        }
    }

    /// One frame tick, exact spec §6.6 order. The UI pass (frontend +
    /// present) runs only when the governor allows and the frontend exists;
    /// TDR skips it entirely.
    pub fn tick(&mut self) -> TickReport {
        let now_instant = Instant::now();
        let now_ms = u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX);

        // 1. Frame boundary: at most one coalesced config publish (OPEN-UI-2).
        self.controller.flush_frame_boundary();

        // 2. Render tick (tick 1 of the AM-29 submit model).
        let mut report = TickReport {
            outcome: SurfaceFrameOutcome::NoSurface,
            render_ticked: false,
            ui_ran: false,
            device_generation: 0,
            target_generation: 0,
        };
        let outcome = match self.port.tick_render() {
            Err(RenderError::DeviceLost(_)) => {
                report.render_ticked = true;
                self.tdr_pending = true;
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
            PresenterSync::UpToDate => {}
            PresenterSync::TargetRebind => self.rebind_preview_slots(),
            PresenterSync::DeviceRebuild => {
                // Dropped frame: skip the UI pass; the shell recovers the
                // engine, then calls `recover_tdr` with the fresh handles.
                self.tdr_pending = true;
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
        let device_generation = self.presenter.device_generation();
        let target_generation = self.presenter.target_generation();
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
    /// idles).
    pub fn set_window_attention(&mut self, attention: WindowAttention) {
        self.governor.set_attention(attention);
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
    /// 1 Hz; the first successful present after occlusion restores `Focused`
    /// (winit focus events still win via [`Self::set_window_attention`]).
    fn track_attention(&mut self, outcome: SurfaceFrameOutcome) {
        if outcome == SurfaceFrameOutcome::Occluded {
            self.was_occluded = true;
            self.governor.set_attention(WindowAttention::Occluded);
        } else if self.was_occluded {
            self.was_occluded = false;
            self.governor.set_attention(WindowAttention::Focused);
        }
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
    use crate::app::port::{MockPipeline, RenderTickOutcome};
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
                self.device_generation = device_generation;
                self.target_generation = target_generation;
                return PresenterSync::UpToDate;
            }
            if device_generation != self.device_generation {
                self.device_generation = device_generation;
                self.target_generation = target_generation;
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
                PreviewSlot::CameraBase,
                PreviewSlot::TargetA,
                PreviewSlot::TargetB,
            ]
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
}
