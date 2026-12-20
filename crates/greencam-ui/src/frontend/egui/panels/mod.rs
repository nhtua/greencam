//! Egui panel modules (M5 plan Tasks 9 & 10).
//!
//! Append-only coordination: parallel workers add their own `pub mod` lines
//! at the END of this file; never restructure existing lines.

// M5 Task 10: Layers & Look Rail, Dynamic Inspector, Diagnostics Drawer.
pub mod diagnostics;
pub mod inspector;
pub mod layer_stack;

#[cfg(test)]
mod tests;

// M5 Task 9: Top I/O Bar, Inline Remediation Sub-Row, Live Viewport Stage,
// Quit Modal panels.
pub mod host_banner;
pub mod io_bar;
pub mod modals;
pub mod viewport;

use crate::app::command::UiCommand;

/// One user intent that the frozen [`UiCommand`] enum cannot express
/// (Task 1 froze its variant set before the panels landed). The Task 11
/// shell owns the translation into [`crate::app::controller::AppController`]
/// methods and runtime effects; panels stay pure presentation.
#[derive(Clone, Debug)]
pub enum PanelIntent {
    /// Camera dropdown selection (`None` = none selected).
    SelectCamera(Option<String>),
    /// Sink dropdown selection (`None` = none selected).
    SelectSink(Option<String>),
    /// Capture Mode & FPS popover radio (negotiated/requested format).
    SetCaptureMode { fps: u32, mjpg: bool },
    /// Output Resolution segmented control (`360` / `720` / `1080`).
    SetOutputResolution(u32),
    /// Aspect `Fit | Fill` segmented control (`true` = Fill).
    SetAspectFill(bool),
    /// `Mirror Preview (self-view only)` toggle.
    SetMirrorPreview(bool),
    /// `Mirror Output (virtual camera)` toggle (Look-draft state).
    SetMirrorOutput(bool),
    /// UI Scale radio (`1.0` / `1.25` / `1.5` / `2.0`).
    SetUiScale(f32),
    /// Unified CTA `"Start"` (switches Preview-only selection to the first
    /// virtual camera sink and starts it, ui-ux §4.1).
    CtaStart,
    /// Unified CTA `"Stop"`.
    CtaStop,
    /// Copy the extracted shell command to the OS clipboard (shell emits
    /// the `✓ Copied` feedback + 2 s timer, ui-ux §4.2).
    CopyCommand(String),
    /// Linux `NeedsSystemInstall` explicit re-probe (ui-ux §4.2).
    CheckAgain,
    /// Reserved `"Set Up Virtual Camera…"` helper launch (hidden in M5).
    LaunchVcamSetupHelper,
    /// Two-phase `GpuDeviceLost` banner `"Re-enable all"` (shell calls
    /// [`crate::app::controller::AppController::re_enable_all`]).
    ReEnableAll,
    /// Dismiss the one-time browser-cache advisory toast (shell persists
    /// `browser_advisory_seen = true`).
    DismissBrowserAdvisory,
    /// Undo-toast `"Undo"` button (shell calls `AppController::undo`).
    UndoLastEdit,
    /// Viewport toolbar `Guides` toggle (rule-of-thirds + title-safe).
    SetViewportGuides(bool),
    /// Viewport toolbar `Compare (\)` hold-to-compare (press = `true`,
    /// release = `false`).
    SetCompareHold(bool),
}

/// One panel pass's output: frozen [`UiCommand`]s plus the shell-translated
/// [`PanelIntent`]s. Default-constructible so shells can thread it through
/// layout code.
#[derive(Clone, Debug, Default)]
pub struct PanelOut {
    /// Frozen user commands (spec §6.3 single input channel).
    pub commands: Vec<UiCommand>,
    /// Intents the frozen command enum cannot express (see [`PanelIntent`]).
    pub intents: Vec<PanelIntent>,
}

impl PanelOut {
    /// Append one frozen [`UiCommand`].
    pub fn command(&mut self, cmd: UiCommand) {
        self.commands.push(cmd);
    }

    /// Append one [`PanelIntent`].
    pub fn intent(&mut self, intent: PanelIntent) {
        self.intents.push(intent);
    }
}

#[cfg(test)]
pub(crate) mod testutil {
    //! Shared headless `egui` + [`crate::app::controller::AppController`]
    //! fixtures for the panel tests (M5 plan Task 9 acceptance: every panel
    //! renders at `1024×768` and `1440×900` at scales `1.0`/`1.5`/`2.0`).

    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};

    use greencam_core::{CaptureReq, HostPlatform, PipelineConfig, SinkState};

    use crate::app::controller::AppController;
    use crate::app::persistence::SettingsStore;
    use crate::app::port::{
        MockPipeline, PipelinePort, RenderError, RenderTickOutcome, StatusSnapshot,
    };

    /// Tiny RAII temp dir for `SettingsStore::with_root` (tests only — panel
    /// code never touches `std::fs`).
    pub struct TempDir(PathBuf);

    impl TempDir {
        pub fn new(tag: &str) -> Self {
            let unique = {
                static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
                COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            };
            let path = std::env::temp_dir().join(format!(
                "greencam-panels-{}-{}-{}",
                tag,
                std::process::id(),
                unique
            ));
            std::fs::create_dir_all(&path).expect("create temp dir");
            Self(path)
        }

        pub fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Shared, status-drivable [`PipelinePort`] handle: the test mutates the
    /// canned [`StatusSnapshot`] (e.g. `GpuDeviceLost` → `Ready` to walk the
    /// two-phase GPU banner) while the controller holds the box.
    #[derive(Clone)]
    pub struct SharedMock(Arc<Mutex<MockPipeline>>);

    impl SharedMock {
        pub fn set_status(&self, state: SinkState) {
            self.0.lock().expect("mock poisoned").status.sink_state = state;
        }
    }

    impl PipelinePort for SharedMock {
        fn publish_config(&mut self, _cfg: Arc<PipelineConfig>) {}
        fn reconfigure_capture(&mut self, _req: CaptureReq) {}
        fn send_output_cmd(&mut self, _cmd: crate::app::port::OutputCmd) {}
        fn unquarantine_shader(&mut self, _plugin_id: &str) {}
        fn poll_status(&mut self) -> StatusSnapshot {
            self.0.lock().expect("mock poisoned").status.clone()
        }
        fn tick_render(&mut self) -> Result<RenderTickOutcome, RenderError> {
            Ok(RenderTickOutcome {
                preview_slot: 0,
                width: 640,
                height: 360,
                passthrough: true,
                render_passes_executed: 0,
                ping_pong_swaps: 0,
                device_generation: 1,
                target_generation: 1,
            })
        }
    }

    /// An [`AppController`] over a status-drivable [`SharedMock`] with the
    /// given initial sink status, for the panel tests.
    pub fn controller(status: SinkState) -> (TempDir, AppController, SharedMock) {
        let dir = TempDir::new("ctrl");
        let store = SettingsStore::with_root(dir.path().join("config"));
        let pipeline = MockPipeline {
            status: StatusSnapshot {
                sink_state: status,
                asset_warnings: Vec::new(),
            },
            ..Default::default()
        };
        let shared = SharedMock(Arc::new(Mutex::new(pipeline)));
        let controller = AppController::new(Box::new(shared.clone()), store, HostPlatform::Linux);
        (dir, controller, shared)
    }

    /// Same as [`controller`], but `settings.toml` on disk is corrupt — the
    /// controller retains [`LoadIssue::Corrupt`] (finding 26), so panel tests
    /// can drive the one-time settings notice.
    pub fn controller_with_corrupt_settings(
        status: SinkState,
    ) -> (TempDir, AppController, SharedMock) {
        let dir = TempDir::new("ctrl-corrupt");
        let config = dir.path().join("config");
        std::fs::create_dir_all(&config).expect("config dir");
        std::fs::write(config.join("settings.toml"), "not toml {{{").expect("corrupt settings");
        let store = SettingsStore::with_root(&config);
        let pipeline = MockPipeline {
            status: StatusSnapshot {
                sink_state: status,
                asset_warnings: Vec::new(),
            },
            ..Default::default()
        };
        let shared = SharedMock(Arc::new(Mutex::new(pipeline)));
        let controller = AppController::new(Box::new(shared.clone()), store, HostPlatform::Linux);
        (dir, controller, shared)
    }

    /// One headless `egui::Context` pass at the given logical size and
    /// scale; returns the [`egui::FullOutput`] for assertions.
    pub fn headless(
        width: f32,
        height: f32,
        scale: f32,
        events: Vec<egui::Event>,
        draw: impl FnOnce(&mut egui::Ui),
    ) -> egui::FullOutput {
        let ctx = egui::Context::default();
        // `theme::apply` installs the full studio ladder, including
        // `TextStyle::Button` (Task 11 fix — egui 0.35 resolves it for every
        // Button/ComboBox/collapsing header). No per-test patch needed.
        crate::frontend::egui::theme::apply(&ctx);
        headless_in(&ctx, width, height, scale, events, draw)
    }

    /// One pass on an existing [`egui::Context`] (tests that need memory
    /// carried across frames, e.g. the modal's top-modal layer).
    pub fn headless_in(
        ctx: &egui::Context,
        width: f32,
        height: f32,
        scale: f32,
        events: Vec<egui::Event>,
        draw: impl FnOnce(&mut egui::Ui),
    ) -> egui::FullOutput {
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(width, height),
            )),
            events,
            ..Default::default()
        };
        input
            .viewports
            .entry(ctx.viewport_id())
            .or_default()
            .native_pixels_per_point = Some(scale);
        let mut draw = Some(draw);
        ctx.run_ui(input, move |ui| {
            if let Some(draw) = draw.take() {
                egui::CentralPanel::default().show(ui, draw);
            }
        })
    }

    /// The acceptance matrix: both required window sizes × three scales.
    pub const SIZES: [(f32, f32); 2] = [(1024.0, 768.0), (1440.0, 900.0)];
    pub const SCALES: [f32; 3] = [1.0, 1.5, 2.0];

    /// Inject a full key press+release pair (headless keyboard driving).
    pub fn key_press(key: egui::Key) -> Vec<egui::Event> {
        vec![
            egui::Event::Key {
                key,
                physical_key: Some(key),
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::default(),
            },
            egui::Event::Key {
                key,
                physical_key: Some(key),
                pressed: false,
                repeat: false,
                modifiers: egui::Modifiers::default(),
            },
        ]
    }

    /// Inject a full primary-pointer click pair (move + press + release at
    /// one position) — headless button driving (one frame registers the
    /// click when the widget rect exists from a previous pass).
    pub fn pointer_click(pos: egui::Pos2) -> Vec<egui::Event> {
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::default(),
            },
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::default(),
            },
        ]
    }
}

// ---------------------------------------------------------------------------
// StudioShell (M5 plan Task 11)
// ---------------------------------------------------------------------------
//
// The responsive layout shell: region navigation (F6 / Cmd+1..5), keyboard
// shortcuts, breakpoint-driven layout (ui-ux §2), and the translation of
// [`PanelIntent`]s + panel actions into [`AppController`] mutators and
// [`AppEffect`]s. Panels stay pure presentation; the shell owns all mutation
// (the frozen `UiCommand`/`AppEffect` enums cannot express every intent — the
// shell is the designated translation layer, see the `super` contract note).

use crate::app::command::{LookAction, QuitChoice};
use crate::app::controller::AppController;
use crate::app::diagnostics::{
    CaptureClass, DiagnosticsAggregator, FoldedDiagnostics, FrameTotals, GateEvaluation,
};
use crate::app::i18n::StringTable;
use crate::app::keys::StrKey;
use crate::app::persistence::DEFAULT_LOOK;
use crate::app::port::OutputCmd;
use crate::app::view_model::UiViewModel;
use crate::app::AppEffect;
use egui::{Rect, UiBuilder, Vec2};
use greencam_core::{
    CaptureReq, FrameFormat, FrameLayout, HostPlatform, MatteEdge, OutputPreset, SinkState,
};
use greencam_io::RawCaptureFormat;
use greencam_plugin::manifest::PluginManifest;

/// The five navigable studio regions (ui-ux §2 region navigation), in F6
/// cycle order.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Default)]
pub enum StudioRegion {
    /// [1] Top I/O Bar (incl. the remediation sub-row).
    #[default]
    IoBar,
    /// [2] Layers & Look rail.
    Layers,
    /// [3] Live viewport stage (toolbar row).
    Viewport,
    /// [4] Dynamic inspector rail.
    Inspector,
    /// [5] Diagnostics bar / drawer.
    Diagnostics,
}

impl StudioRegion {
    /// All five regions in F6 cycle order.
    pub const ALL: [Self; 5] = [
        Self::IoBar,
        Self::Layers,
        Self::Viewport,
        Self::Inspector,
        Self::Diagnostics,
    ];

    /// The next (`forward`) or previous region in the cycle.
    #[must_use]
    pub fn cycle(self, forward: bool) -> Self {
        let pos = Self::ALL.iter().position(|r| *r == self).unwrap_or(0);
        let len = Self::ALL.len();
        Self::ALL[(pos + if forward { 1 } else { len - 1 }) % len]
    }
}

/// Responsive layout tier keyed on **effective logical width** (egui points:
/// physical pixels ÷ (OS scale × user UI scale)) — ui-ux §2 table.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ShellLayout {
    /// `≥ 1440 px`: three columns + 3-column diagnostics drawer.
    Wide,
    /// `1280 – 1439 px`: three columns + tabbed diagnostics drawer.
    Standard,
    /// `1024 – 1279 px`: single 300 px right column (Layers top / Inspector
    /// bottom, vertical splitter); the center viewport grows.
    Compact,
    /// `< 1024 px`: rails auto-collapse to a 28 px drawer toggle; panel
    /// interiors scroll — never clip or panic.
    Narrow,
}

impl ShellLayout {
    /// The tier for one effective logical width in points.
    #[must_use]
    pub fn from_width(width: f32) -> Self {
        if width >= 1440.0 {
            Self::Wide
        } else if width >= 1280.0 {
            Self::Standard
        } else if width >= 1024.0 {
            Self::Compact
        } else {
            Self::Narrow
        }
    }
}

/// Shell-supplied state the panels cannot derive from the view model alone
/// (device enumeration lives in `greencam-io`, the live preview/cadence in
/// the runtime, sink status in the pipeline — the handler fills this per
/// tick). Owned so the handler can rebuild it on re-probes.
#[derive(Clone, Debug)]
pub struct ShellData {
    /// Enumerated capture devices (loopback-filtered by the handler).
    pub cameras: Vec<io_bar::CameraOption>,
    /// Negotiated/requested capture formats.
    pub capture_modes: Vec<io_bar::CaptureModeOption>,
    /// Output sinks, `Preview (In-App)` first.
    pub sinks: Vec<io_bar::SinkOption>,
    /// Host platform.
    pub platform: HostPlatform,
    /// `vcam_setup_helper_available()` — hidden in M5 until packaging ships
    /// the polkit helper.
    pub vcam_helper_available: bool,
    /// Capture-side state; `Some(non-Ready)` renders a `Camera:` row.
    pub camera_state: Option<SinkState>,
    /// Selected-output state (drives the tally pill + `Output:` row).
    pub sink_state: SinkState,
    /// `true` while a virtual-camera sink is actually live.
    pub virtual_camera_live: bool,
    /// Live preview source; `None` → Connecting/NoCamera per
    /// [`ShellData::camera_selected`].
    pub preview: Option<viewport::ViewportPreview>,
    /// `true` when a camera is selected (decides Connecting vs NoCamera).
    pub camera_selected: bool,
    /// Negotiated capture dimensions (the capture-request builder reads
    /// these; `CtaStart` carries OutputPreset geometry instead).
    pub capture_dims: (u32, u32),
    /// Finding 17 (ui-ux §4.1 "negotiated/requested format & rate"): the wire
    /// codec the device ACTUALLY negotiated — the io_bar negotiated-mode row.
    /// `None` when the backend reports none (mock); the row is then hidden,
    /// never showing an invented codec.
    pub negotiated_codec: Option<RawCaptureFormat>,
    /// Cadence pill state for the viewport toolbar.
    pub cadence: viewport::CadencePill,
    /// Monotonic milliseconds since shell start.
    pub now_ms: u64,
    /// Diagnostics strip data — engine-state cells filled by the handler
    /// from the real `RenderEngine` each tick (finding F14), plus the
    /// governor drop/shed tallies.
    pub diag_data: diagnostics::DiagnosticsBarData,
}

/// One shell render pass's collected outputs: the render phase reads the
/// controller immutably and fills this; the dispatch phase applies it to a
/// `&mut AppController` and returns the [`AppEffect`]s the handler executes.
#[derive(Default)]
pub struct ShellPass {
    /// I/O bar + host banner + viewport + quit-modal commands/intents.
    pub out: PanelOut,
    /// Layer-rail frozen commands.
    pub layer_commands: Vec<UiCommand>,
    /// Layer-rail actions.
    pub layer_actions: Vec<layer_stack::LayerStackAction>,
    /// Inspector frozen commands.
    pub inspector_commands: Vec<UiCommand>,
    /// Inspector actions.
    pub inspector_actions: Vec<inspector::InspectorAction>,
    /// Diagnostics frozen commands.
    pub diag_commands: Vec<UiCommand>,
    /// Diagnostics actions.
    pub diag_actions: Vec<diagnostics::DiagnosticsAction>,
    /// Viewport video-well rect (the handler composites the preview quad
    /// there; `None` when the toolbar claimed the whole area).
    pub video_well: Option<Rect>,
    /// UX-06: narrow-tier drawer-toggle response rect (`None` in every other
    /// tier) — the toggle button's interactive rect; it must never overlap
    /// the viewport's toolbar content.
    pub narrow_toggle_rect: Option<Rect>,
    /// UX-06: narrow-tier viewport rect (`None` in every other tier) — the
    /// area the viewport panel is laid out into.
    pub narrow_viewport_rect: Option<Rect>,
    /// UX-06: narrow-tier open-drawer overlay rect (`None` when the rails
    /// are closed or in every other tier).
    pub narrow_drawer_rect: Option<Rect>,
    /// `Cmd/Ctrl+Z` request (dispatch calls `AppController::undo`).
    pub want_undo: bool,
    /// Redo request (`Cmd/Ctrl+Shift+Z` / `Ctrl+Y`).
    pub want_redo: bool,
}

/// UI-scale ladder (`1.0 / 1.25 / 1.5 / 2.0`, ui-ux §1, WCAG SC 1.4.4).
const UI_SCALE_STEPS: [f32; 4] = [1.0, 1.25, 1.5, 2.0];

/// Top I/O Bar height (48 px fixed, ui-ux §2).
const IO_BAR_HEIGHT: f32 = 48.0;

/// Narrow-tier drawer-toggle gutter width (ui-ux §2: `28 px` vertical
/// drawer toggle; UX-06 — reserved beside the viewport, never painted
/// over toolbar content).
const NARROW_GUTTER_WIDTH: f32 = 28.0;

/// Persistent shell state across frames (owned by the Task 11 frontend).
#[derive(Debug)]
pub struct StudioShell {
    /// Currently focused region (F6 / `Cmd/Ctrl+1..5`).
    pub region: StudioRegion,
    /// Layers & Look rail state (panel-owned contract).
    pub layer_stack: layer_stack::LayerStackState,
    /// Inspector rail state.
    pub inspector: inspector::InspectorState,
    /// Diagnostics panel state.
    pub diagnostics: diagnostics::DiagnosticsPanelState,
    /// Viewport toolbar `Guides` toggle (rule-of-thirds + title-safe).
    pub viewport_guides: bool,
    /// Hold-to-compare (`\` held).
    pub compare_hold: bool,
    /// Narrow-layout rail drawer visibility (the 28 px toggle).
    pub rails_open: bool,
    /// `✓ Copied` feedback deadline (2 s, ui-ux §4.2).
    pub copied_until: Option<std::time::Instant>,
    /// Plugin id whose Add Layer failed to instantiate (final-review
    /// finding 2: the failure surfaces as a notice toast, never vanishes).
    add_failed_plugin: Option<String>,
    /// Expiry deadline for the add-failed notice toast (4 s).
    notice_until: Option<std::time::Instant>,
    /// Finding 35: display name of the last successfully loaded/reverted
    /// Look (payload from [`AppController::take_look_toast`]).
    undo_toast_name: Option<String>,
    /// Finding 35: expiry deadline for the undo toast (4 s, same pattern as
    /// [`Self::notice_until`]).
    undo_toast_until: Option<std::time::Instant>,
    /// Finding 35: previous pass's sink state — the browser-cache advisory
    /// fires on the first transition INTO `Ready` with a live virtual camera.
    prev_sink_state: Option<SinkState>,
    /// Finding 26: the settings-load notice fired once (the controller owns
    /// the [`crate::app::persistence::LoadIssue`]; the shell owns this
    /// one-shot + deadline).
    settings_notified: bool,
    /// Finding 26: expiry deadline for the settings notice (8 s — startup
    /// notices outlive the 4 s action toasts).
    settings_notice_until: Option<std::time::Instant>,
    /// One-time browser-cache advisory currently shown.
    pub browser_advisory: bool,
    /// Close requested (winit `CloseRequested` on a dirty draft): the quit
    /// modal renders while this is set; a clean draft never gets here (the
    /// handler exits immediately).
    pub close_requested: bool,
    /// Handler drains this to re-enumerate output sinks (`CheckAgain`,
    /// focus regain, periodic 2 s probe).
    want_reprobe: bool,
    /// Negotiated capture dims from the last render pass (the
    /// capture-request builder reads them).
    capture_dims: (u32, u32),
    /// Finding 17: `true` while a virtual-camera sink is actually live (the
    /// last render pass's `ShellData::virtual_camera_live`). Sink/resolution
    /// changes reconfigure the REAL output only while this is set.
    output_live: bool,
    /// Sink ids from the last render pass (dispatch picks the first
    /// virtual-camera sink for `CtaStart`).
    sink_ids: Vec<String>,
    /// Diagnostics fold source — fed one [`FrameTotals`] per rendered frame
    /// by the handler from real engine state (finding F14).
    aggregator: DiagnosticsAggregator,
    /// The last folded gate evaluation (finding F14): the handler feeds this
    /// to [`crate::surface::PreviewCadenceGovernor::note_gate_sample`] so
    /// over-budget frames shed 60→30. `None` until the first fold.
    last_gate: Option<GateEvaluation>,
    /// Start instant for `now_ms`.
    start: std::time::Instant,
    /// Last rendered pass start (cadence-pill placeholder fps).
    last_pass: Option<std::time::Instant>,
}

impl Default for StudioShell {
    fn default() -> Self {
        Self::new()
    }
}

impl StudioShell {
    #[must_use]
    pub fn new() -> Self {
        Self {
            region: StudioRegion::default(),
            layer_stack: layer_stack::LayerStackState::default(),
            inspector: inspector::InspectorState::default(),
            diagnostics: diagnostics::DiagnosticsPanelState::default(),
            viewport_guides: false,
            compare_hold: false,
            rails_open: false,
            copied_until: None,
            add_failed_plugin: None,
            notice_until: None,
            undo_toast_name: None,
            undo_toast_until: None,
            prev_sink_state: None,
            settings_notified: false,
            settings_notice_until: None,
            browser_advisory: false,
            close_requested: false,
            want_reprobe: false,
            capture_dims: (1920, 1080),
            output_live: false,
            sink_ids: Vec::new(),
            aggregator: DiagnosticsAggregator::new(),
            last_gate: None,
            start: std::time::Instant::now(),
            last_pass: None,
        }
    }

    /// Monotonic milliseconds since shell start (the `now_ms` clock).
    #[must_use]
    pub fn now_ms(&self) -> u64 {
        u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    /// Drain the handler's re-probe request (`CheckAgain` / focus regain /
    /// periodic probe).
    pub fn take_reprobe(&mut self) -> bool {
        std::mem::take(&mut self.want_reprobe)
    }

    /// Record one rendered frame's production diagnostics (finding F14).
    /// The handler calls this once per rendered frame with real engine
    /// state; [`Self::run`] folds it at the ≤ 4 Hz telemetry cadence.
    pub fn record_frame_totals(&mut self, sample: FrameTotals<'_>) {
        self.aggregator.record_frame_totals(sample);
    }

    /// The last folded gate evaluation (finding F14): the handler feeds its
    /// p95/budget to the cadence governor so over-budget frames shed.
    /// `None` until the first fold.
    #[must_use]
    pub const fn last_gate(&self) -> Option<GateEvaluation> {
        self.last_gate
    }

    /// Raise the close request (winit `CloseRequested` on a dirty draft).
    pub fn request_close(&mut self) {
        self.close_requested = true;
    }

    // ------------------------------------------------------------------
    // Render phase (immutable controller)
    // ------------------------------------------------------------------

    /// Render one shell pass into `ui` (the root UI). Reads `ctrl`
    /// immutably, lays out the responsive regions, runs the panels, and
    /// collects commands/intents/actions into `pass`. The handler then calls
    /// [`Self::dispatch`] with `&mut AppController`.
    #[allow(clippy::too_many_lines)]
    #[allow(clippy::too_many_arguments)]
    pub fn run(
        &mut self,
        ui: &mut egui::Ui,
        ctrl: &AppController,
        vm: &UiViewModel,
        strings: &StringTable,
        data: &ShellData,
        manifests: &[PluginManifest],
        pass: &mut ShellPass,
    ) {
        self.capture_dims = data.capture_dims;
        // Finding 17: sink/resolution changes reconfigure the REAL output
        // only while a virtual camera is actually live.
        self.output_live = data.virtual_camera_live;
        self.sink_ids = data.sinks.iter().map(|s| s.id.clone()).collect();

        let ctx = ui.ctx().clone();
        self.handle_shortcuts(&ctx, ctrl, pass);

        let now = std::time::Instant::now();
        let class = if ctrl.prefs().capture_mjpg {
            CaptureClass::Mjpg30Hz
        } else {
            CaptureClass::RawYuv
        };

        // Split the borrow: `fold` mutably borrows `aggregator`; the panel
        // calls borrow the other fields (disjoint field borrows).
        let Self {
            region,
            layer_stack,
            inspector,
            diagnostics,
            rails_open,
            copied_until,
            browser_advisory,
            close_requested,
            aggregator,
            last_gate,
            last_pass,
            ..
        } = self;
        let folded = aggregator.fold(now, class);
        // Finding F14: expose the folded gate so the handler can feed the
        // cadence governor (`note_gate_sample`) — over-budget frames shed.
        *last_gate = Some(*folded.gate());

        let screen = ui.max_rect();
        let layout = ShellLayout::from_width(screen.width());

        // --- [1] Top I/O Bar (48 px fixed, full width, top) ---
        let io_rect = Rect::from_min_size(screen.min, Vec2::new(screen.width(), IO_BAR_HEIGHT));
        {
            let mut io_ui = ui.new_child(UiBuilder::new().max_rect(io_rect));
            let io_ctx = io_bar::IoBarCtx {
                cameras: &data.cameras,
                capture_modes: &data.capture_modes,
                sinks: &data.sinks,
                sink_state: &data.sink_state,
                virtual_camera_live: data.virtual_camera_live,
                mirror_output: ctrl.mirror_output(),
                now_ms: data.now_ms,
                capture_dims: data.capture_dims,
                negotiated_codec: data.negotiated_codec,
            };
            io_bar::io_bar(&mut io_ui, ctrl, strings, &io_ctx, &mut pass.out);
        }

        // --- [1b] Remediation sub-row (auto-height, directly beneath) ---
        let banner_height = {
            let mut banner_ui = ui.new_child(UiBuilder::new().max_rect(Rect::from_min_size(
                egui::pos2(screen.min.x, io_rect.max.y),
                Vec2::new(screen.width(), (screen.height() - IO_BAR_HEIGHT).max(0.0)),
            )));
            let copied = copied_until.is_some_and(|until| std::time::Instant::now() < until);
            let notice_text = match (self.add_failed_plugin.as_ref(), self.notice_until) {
                (Some(plugin), Some(until)) if std::time::Instant::now() < until => {
                    Some(strings.layer_add_failed(plugin))
                }
                _ => None,
            };
            // Finding 26: a settings-load issue becomes the one-time notice —
            // the controller retains the issue from `new()`; the shell arms
            // the 8 s deadline on the first pass that sees it.
            if !self.settings_notified && ctrl.settings_issue().is_some() {
                self.settings_notified = true;
                self.settings_notice_until =
                    Some(std::time::Instant::now() + std::time::Duration::from_secs(8));
            }
            let notice_text = notice_text.or_else(|| {
                if self
                    .settings_notice_until
                    .is_some_and(|until| std::time::Instant::now() < until)
                {
                    Some(strings.get(StrKey::SettingsLoadFailed).to_owned())
                } else {
                    None
                }
            });
            // Finding 35: the browser-cache advisory fires on the first
            // transition INTO `Ready` with a live virtual camera while the
            // user has not dismissed it yet (ui-ux §4.2; Dismiss persists
            // `browser_advisory_seen`, so it shows once per install).
            if data.sink_state == SinkState::Ready
                && self.prev_sink_state != Some(SinkState::Ready)
                && data.virtual_camera_live
                && !ctrl.prefs().browser_advisory_seen
            {
                *browser_advisory = true;
            }
            self.prev_sink_state = Some(data.sink_state.clone());
            // Finding 35: the undo toast ("Loaded 'X' — Undo") is armed by
            // a successful Load/Revert (dispatch arms it via the controller);
            // the shell owns the 4 s expiry, the Undo button routes through
            // [`PanelIntent::UndoLastEdit`].
            let undo_text = if self
                .undo_toast_until
                .is_some_and(|until| std::time::Instant::now() < until)
            {
                self.undo_toast_name
                    .as_deref()
                    .map(|name| strings.undo_loaded_toast(name))
            } else {
                None
            };
            let banner_ctx = host_banner::HostBannerCtx {
                camera_state: data.camera_state.as_ref(),
                sink_state: Some(&data.sink_state),
                platform: data.platform,
                vcam_helper_available: data.vcam_helper_available,
                browser_advisory: *browser_advisory,
                undo_toast: undo_text.as_deref(),
                notice: notice_text.as_deref(),
                copied_feedback: copied,
                now_ms: data.now_ms,
            };
            host_banner::host_banner(
                &mut banner_ui,
                ctrl,
                strings,
                vm,
                &banner_ctx,
                &mut pass.out,
            );
            banner_ui.min_rect().height()
        };

        // --- [5] Diagnostics bar / drawer (full width, bottom) ---
        let diag_open = ctrl.prefs().diagnostics_open;
        let diag_height = if diag_open {
            diagnostics::DRAWER_HEIGHT
        } else {
            diagnostics::BAR_HEIGHT
        };
        let diag_rect = Rect::from_min_size(
            egui::pos2(screen.min.x, screen.max.y - diag_height),
            Vec2::new(screen.width(), diag_height),
        );

        // --- Middle band: rails + viewport (tier-driven) ---
        let mid_top = io_rect.max.y + banner_height;
        let mid = Rect::from_min_size(
            egui::pos2(screen.min.x, mid_top),
            Vec2::new(screen.width(), (diag_rect.min.y - mid_top).max(0.0)),
        );
        Self::render_middle(
            ui,
            ctrl,
            vm,
            strings,
            data,
            manifests,
            folded,
            mid,
            layout,
            pass,
            rails_open,
            ctrl.mirror_output(),
            self.compare_hold,
            layer_stack,
            inspector,
        );

        // Diagnostics strip/drawer.
        Self::render_diagnostics(
            ui,
            ctrl,
            vm,
            strings,
            data,
            manifests,
            folded,
            diag_rect,
            diagnostics,
            pass,
        );

        // Region-focus highlight (1 px ring: F6 / Cmd+digit feedback).
        Self::paint_region_focus(ui, io_rect, banner_height, mid, diag_rect, layout, *region);

        // --- Quit modal (top-modal layer; renders nothing when clean) ---
        if *close_requested {
            modals::quit_modal(ui, ctrl, strings, &mut pass.out);
        }

        *last_pass = Some(now);
    }

    /// UX-06: narrow-tier middle-band geometry — the drawer toggle's
    /// reserved leading gutter (ui-ux §2: `28 px` vertical drawer toggle)
    /// and the viewport rect beside it. The viewport never starts at
    /// `mid.min`, so the toggle never paints over toolbar content.
    fn narrow_rects(mid: Rect) -> (Rect, Rect) {
        let gutter = Rect::from_min_size(mid.min, Vec2::new(NARROW_GUTTER_WIDTH, mid.height()));
        let viewport = Rect::from_min_size(
            egui::pos2(mid.min.x + NARROW_GUTTER_WIDTH, mid.min.y),
            Vec2::new((mid.width() - NARROW_GUTTER_WIDTH).max(0.0), mid.height()),
        );
        (gutter, viewport)
    }

    /// The middle band (rails + viewport) per layout tier.
    #[allow(clippy::too_many_arguments)]
    fn render_middle(
        ui: &mut egui::Ui,
        ctrl: &AppController,
        vm: &UiViewModel,
        strings: &StringTable,
        data: &ShellData,
        manifests: &[PluginManifest],
        folded: &FoldedDiagnostics,
        mid: Rect,
        layout: ShellLayout,
        pass: &mut ShellPass,
        rails_open: &mut bool,
        mirror_output: bool,
        compare_hold: bool,
        stack: &mut layer_stack::LayerStackState,
        inspector_state: &mut inspector::InspectorState,
    ) {
        let prefs = ctrl.prefs();
        let left_w = prefs.rail_widths[0].clamp(240, 360) as f32;
        let right_w = prefs.rail_widths[1].clamp(260, 400) as f32;
        let mirror_preview = prefs.mirror_preview;

        match layout {
            ShellLayout::Wide | ShellLayout::Standard => {
                let left = Rect::from_min_size(mid.min, Vec2::new(left_w, mid.height()));
                let right = Rect::from_min_size(
                    egui::pos2(mid.max.x - right_w, mid.min.y),
                    Vec2::new(right_w, mid.height()),
                );
                let center = Rect::from_min_size(
                    egui::pos2(left.max.x, mid.min.y),
                    Vec2::new((right.min.x - left.max.x).max(0.0), mid.height()),
                );
                Self::render_layers(ui, ctrl, vm, strings, manifests, folded, left, stack, pass);
                Self::render_viewport(
                    ui,
                    vm,
                    strings,
                    data,
                    mirror_preview,
                    mirror_output,
                    compare_hold,
                    center,
                    pass,
                );
                Self::render_inspector(ui, ctrl, vm, strings, right, inspector_state, pass);
            }
            ShellLayout::Compact => {
                // Single right-hand studio column split vertically: Layers
                // (top) + Inspector (bottom); the viewport grows.
                let right = Rect::from_min_size(
                    egui::pos2(mid.max.x - right_w, mid.min.y),
                    Vec2::new(right_w, mid.height()),
                );
                let center = Rect::from_min_size(
                    mid.min,
                    Vec2::new((right.min.x - mid.min.x).max(0.0), mid.height()),
                );
                let split = right.min.y + right.height() / 2.0;
                Self::render_viewport(
                    ui,
                    vm,
                    strings,
                    data,
                    mirror_preview,
                    mirror_output,
                    compare_hold,
                    center,
                    pass,
                );
                Self::render_layers(
                    ui,
                    ctrl,
                    vm,
                    strings,
                    manifests,
                    folded,
                    Rect::from_min_size(right.min, Vec2::new(right_w, split - right.min.y)),
                    stack,
                    pass,
                );
                Self::render_inspector(
                    ui,
                    ctrl,
                    vm,
                    strings,
                    Rect::from_min_size(
                        egui::pos2(right.min.x, split),
                        Vec2::new(right_w, right.max.y - split),
                    ),
                    inspector_state,
                    pass,
                );
            }
            ShellLayout::Narrow => {
                // UX-06: the toggle owns a real leading gutter — the viewport
                // is laid out BESIDE it, never under it, so the 28 px toggle
                // never paints over the toolbar's leading-edge cadence
                // readout. The toggle opens an overlay drawer with
                // scrolling interiors.
                let (gutter, viewport_rect) = Self::narrow_rects(mid);
                pass.narrow_viewport_rect = Some(viewport_rect);
                Self::render_viewport(
                    ui,
                    vm,
                    strings,
                    data,
                    mirror_preview,
                    mirror_output,
                    compare_hold,
                    viewport_rect,
                    pass,
                );
                {
                    let mut toggle_ui = ui.new_child(UiBuilder::new().max_rect(gutter));
                    let label = if *rails_open {
                        strings.get(StrKey::GlyphCross)
                    } else {
                        strings.get(StrKey::GlyphSettings)
                    };
                    let response = toggle_ui
                        .add(
                            egui::Button::new(label)
                                .min_size(Vec2::new(NARROW_GUTTER_WIDTH, NARROW_GUTTER_WIDTH)),
                        )
                        .on_hover_text(strings.get(StrKey::StudioPanels));
                    // UX-06: the icon-only toggle carries the frozen
                    // "Studio panels" label (tooltip above + AccessKit name);
                    // a 28 px vertical toggle cannot show the text visibly.
                    response.widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::WidgetType::Button,
                            response.enabled(),
                            strings.get(StrKey::StudioPanels),
                        )
                    });
                    pass.narrow_toggle_rect = Some(response.rect);
                    if response.clicked() {
                        *rails_open = !*rails_open;
                    }
                }
                if *rails_open {
                    let drawer = Rect::from_min_size(
                        viewport_rect.min,
                        Vec2::new(viewport_rect.width().clamp(0.0, 360.0), mid.height()),
                    );
                    pass.narrow_drawer_rect = Some(drawer);
                    let mut drawer_ui = ui.new_child(UiBuilder::new().max_rect(drawer));
                    egui::ScrollArea::vertical()
                        .id_salt("greencam.narrow_rails")
                        .max_height(drawer.height())
                        .show(&mut drawer_ui, |ui| {
                            Self::layers_content(
                                ui, ctrl, vm, strings, manifests, folded, stack, pass,
                            );
                            Self::inspector_content(ui, ctrl, vm, strings, inspector_state, pass);
                        });
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_layers(
        ui: &mut egui::Ui,
        ctrl: &AppController,
        vm: &UiViewModel,
        strings: &StringTable,
        manifests: &[PluginManifest],
        folded: &FoldedDiagnostics,
        rect: Rect,
        stack: &mut layer_stack::LayerStackState,
        pass: &mut ShellPass,
    ) {
        let mut rail = ui.new_child(UiBuilder::new().max_rect(rect));
        Self::layers_content(&mut rail, ctrl, vm, strings, manifests, folded, stack, pass);
    }

    #[allow(clippy::too_many_arguments)]
    fn layers_content(
        ui: &mut egui::Ui,
        ctrl: &AppController,
        vm: &UiViewModel,
        strings: &StringTable,
        manifests: &[PluginManifest],
        folded: &FoldedDiagnostics,
        stack: &mut layer_stack::LayerStackState,
        pass: &mut ShellPass,
    ) {
        layer_stack::render(
            ui,
            vm,
            strings,
            ctrl,
            manifests,
            folded,
            stack,
            &mut pass.layer_commands,
            &mut pass.layer_actions,
        );
    }

    fn render_inspector(
        ui: &mut egui::Ui,
        ctrl: &AppController,
        vm: &UiViewModel,
        strings: &StringTable,
        rect: Rect,
        state: &mut inspector::InspectorState,
        pass: &mut ShellPass,
    ) {
        let mut rail = ui.new_child(UiBuilder::new().max_rect(rect));
        Self::inspector_content(&mut rail, ctrl, vm, strings, state, pass);
    }

    fn inspector_content(
        ui: &mut egui::Ui,
        ctrl: &AppController,
        vm: &UiViewModel,
        strings: &StringTable,
        state: &mut inspector::InspectorState,
        pass: &mut ShellPass,
    ) {
        inspector::render(
            ui,
            vm,
            strings,
            ctrl,
            state,
            &mut pass.inspector_commands,
            &mut pass.inspector_actions,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn render_viewport(
        ui: &mut egui::Ui,
        vm: &UiViewModel,
        strings: &StringTable,
        data: &ShellData,
        mirror_preview: bool,
        mirror_output: bool,
        compare_hold: bool,
        rect: Rect,
        pass: &mut ShellPass,
    ) {
        let mut vp = ui.new_child(UiBuilder::new().max_rect(rect));
        let source = match data.preview {
            Some(preview) => viewport::ViewportSource::Live(preview),
            None if data.camera_selected => viewport::ViewportSource::Connecting,
            None => viewport::ViewportSource::NoCamera,
        };
        let ctx = viewport::ViewportCtx {
            source: &source,
            mirror_preview,
            mirror_output,
            compare_hold,
            cadence: data.cadence,
        };
        let out = viewport::viewport(&mut vp, strings, vm, &ctx, &mut pass.out);
        pass.video_well = out.video_well;
    }

    #[allow(clippy::too_many_arguments)]
    fn render_diagnostics(
        ui: &mut egui::Ui,
        ctrl: &AppController,
        vm: &UiViewModel,
        strings: &StringTable,
        data: &ShellData,
        manifests: &[PluginManifest],
        folded: &FoldedDiagnostics,
        rect: Rect,
        state: &mut diagnostics::DiagnosticsPanelState,
        pass: &mut ShellPass,
    ) {
        let mut diag = ui.new_child(UiBuilder::new().max_rect(rect));
        diagnostics::render(
            &mut diag,
            vm,
            strings,
            ctrl,
            manifests,
            folded,
            &data.diag_data,
            state,
            &mut pass.diag_commands,
            &mut pass.diag_actions,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_region_focus(
        ui: &egui::Ui,
        io_rect: Rect,
        banner_height: f32,
        mid: Rect,
        diag_rect: Rect,
        layout: ShellLayout,
        region: StudioRegion,
    ) {
        let stroke = egui::Stroke::new(1.0, crate::frontend::egui::theme::FOCUS_RING);
        match region {
            StudioRegion::IoBar => {
                let io = Rect::from_min_size(
                    io_rect.min,
                    Vec2::new(io_rect.width(), io_rect.height() + banner_height),
                );
                ui.painter()
                    .rect_stroke(io, 0.0, stroke, egui::StrokeKind::Middle);
            }
            StudioRegion::Diagnostics => {
                ui.painter()
                    .rect_stroke(diag_rect, 0.0, stroke, egui::StrokeKind::Middle);
            }
            StudioRegion::Layers | StudioRegion::Inspector | StudioRegion::Viewport => {
                if let Some(rect) = Self::rail_rect(mid, layout, region) {
                    ui.painter()
                        .rect_stroke(rect, 0.0, stroke, egui::StrokeKind::Middle);
                }
            }
        }
    }

    /// The focused rail/viewport rect for the current tier (matches the
    /// geometry `render_middle` lays out; the narrow collapsed state is the
    /// viewport — the toggle owns focus there).
    fn rail_rect(mid: Rect, layout: ShellLayout, region: StudioRegion) -> Option<Rect> {
        let left_w = 280.0;
        let right_w = 300.0;
        match layout {
            ShellLayout::Wide | ShellLayout::Standard => {
                let left = Rect::from_min_size(mid.min, Vec2::new(left_w, mid.height()));
                let right = Rect::from_min_size(
                    egui::pos2(mid.max.x - right_w, mid.min.y),
                    Vec2::new(right_w, mid.height()),
                );
                let center = Rect::from_min_size(
                    egui::pos2(left.max.x, mid.min.y),
                    Vec2::new((right.min.x - left.max.x).max(0.0), mid.height()),
                );
                Some(match region {
                    StudioRegion::Layers => left,
                    StudioRegion::Inspector => right,
                    _ => center,
                })
            }
            ShellLayout::Compact => {
                let right = Rect::from_min_size(
                    egui::pos2(mid.max.x - right_w, mid.min.y),
                    Vec2::new(right_w, mid.height()),
                );
                let center = Rect::from_min_size(
                    mid.min,
                    Vec2::new((right.min.x - mid.min.x).max(0.0), mid.height()),
                );
                let split = right.min.y + right.height() / 2.0;
                Some(match region {
                    StudioRegion::Layers => {
                        Rect::from_min_size(right.min, Vec2::new(right_w, split - right.min.y))
                    }
                    StudioRegion::Inspector => Rect::from_min_size(
                        egui::pos2(right.min.x, split),
                        Vec2::new(right_w, right.max.y - split),
                    ),
                    _ => center,
                })
            }
            ShellLayout::Narrow => Some(mid),
        }
    }

    // ------------------------------------------------------------------
    // Keyboard shortcuts (ui-ux §2)
    // ------------------------------------------------------------------

    fn handle_shortcuts(
        &mut self,
        ctx: &egui::Context,
        ctrl: &AppController,
        pass: &mut ShellPass,
    ) {
        // Finding 37: while the unsaved-Look quit modal is active the modal
        // owns the keyboard — global shortcuts (Save/Revert/Undo/region/
        // UI-scale) are suppressed so none can make the draft clean behind
        // the modal. A clean draft self-resolves: quit_modal emits exactly
        // one Quit(Cancel) and the shell clears `close_requested`.
        if self.close_requested && ctrl.is_dirty() {
            return;
        }
        let events = ctx.input(|i| i.events.clone());
        let text_focused = ctx.text_edit_focused();
        for event in events {
            let egui::Event::Key {
                key,
                pressed,
                repeat,
                modifiers,
                ..
            } = event
            else {
                continue;
            };
            if !pressed {
                if key == egui::Key::Backslash {
                    self.compare_hold = false;
                }
                continue;
            }
            if repeat || text_focused {
                // Key auto-repeat re-fires the same press; text editing owns
                // every shortcut while a text field has focus (egui's native
                // Escape-out-of-text-field still applies).
                continue;
            }
            // Hold-to-compare: plain `\` with no modifiers.
            if key == egui::Key::Backslash && !modifiers.command && !modifiers.ctrl {
                self.compare_hold = true;
                continue;
            }
            if key == egui::Key::Escape {
                self.dismiss_popovers();
                continue;
            }
            let cmd = modifiers.command || modifiers.ctrl;
            // F6 / Shift+F6 region cycling (no command modifier).
            if key == egui::Key::F6 && !cmd {
                self.region = self.region.cycle(!modifiers.shift);
                continue;
            }
            if !cmd {
                continue;
            }
            match key {
                egui::Key::Num1 => self.region = StudioRegion::IoBar,
                egui::Key::Num2 => self.region = StudioRegion::Layers,
                egui::Key::Num3 => self.region = StudioRegion::Viewport,
                egui::Key::Num4 => self.region = StudioRegion::Inspector,
                egui::Key::Num5 => {
                    self.region = StudioRegion::Diagnostics;
                    // Toggle & focus: flip the persisted drawer state.
                    pass.diag_actions
                        .push(diagnostics::DiagnosticsAction::SetDrawerOpen {
                            open: !ctrl.prefs().diagnostics_open,
                        });
                }
                egui::Key::Z if modifiers.shift => pass.want_redo = true,
                egui::Key::Z => pass.want_undo = true,
                egui::Key::Y => pass.want_redo = true,
                egui::Key::S if modifiers.shift => self.open_save_as(),
                egui::Key::S => {
                    let name = ctrl.look_name().to_owned();
                    if name == DEFAULT_LOOK {
                        // "Default" is read-only: Save redirects to Save As.
                        self.open_save_as();
                    } else {
                        pass.out.command(UiCommand::Look(LookAction::Save { name }));
                    }
                }
                egui::Key::R if modifiers.shift => {
                    pass.out.command(UiCommand::Look(LookAction::Revert));
                }
                egui::Key::Equals | egui::Key::Plus => self.step_ui_scale(ctrl, pass, 1),
                egui::Key::Minus => self.step_ui_scale(ctrl, pass, -1),
                egui::Key::Num0 => pass.out.intent(PanelIntent::SetUiScale(UI_SCALE_STEPS[0])),
                _ => {}
            }
        }
    }

    fn open_save_as(&mut self) {
        self.layer_stack.look_edit = Some(layer_stack::LookEdit::SaveAs { buf: String::new() });
    }

    fn step_ui_scale(&mut self, ctrl: &AppController, pass: &mut ShellPass, dir: i32) {
        let current = ctrl.prefs().ui_scale;
        let next = if dir > 0 {
            UI_SCALE_STEPS
                .iter()
                .find(|s| **s > current + 0.001)
                .copied()
                .unwrap_or(UI_SCALE_STEPS[UI_SCALE_STEPS.len() - 1])
        } else {
            UI_SCALE_STEPS
                .iter()
                .rev()
                .find(|s| **s < current - 0.001)
                .copied()
                .unwrap_or(UI_SCALE_STEPS[0])
        };
        pass.out.intent(PanelIntent::SetUiScale(next));
    }

    fn dismiss_popovers(&mut self) {
        self.layer_stack.add_popover_open = false;
        self.layer_stack.context_menu_row = None;
        self.layer_stack.look_edit = None;
        self.layer_stack.pending_look_delete = None;
        self.compare_hold = false;
    }

    // ------------------------------------------------------------------
    // Dispatch phase (mutable controller)
    // ------------------------------------------------------------------

    /// Apply one render pass: frozen commands through `AppController::apply`,
    /// intents/actions through the designated mutators, returning the
    /// [`AppEffect`]s the handler executes (clipboard, pickers, port commands).
    pub fn dispatch(&mut self, ctrl: &mut AppController, pass: &mut ShellPass) -> Vec<AppEffect> {
        let mut effects: Vec<AppEffect> = Vec::new();
        if pass.want_undo {
            ctrl.undo();
        }
        if pass.want_redo {
            ctrl.redo();
        }
        for cmd in std::mem::take(&mut pass.out.commands) {
            self.apply_cmd(ctrl, cmd, &mut effects);
        }
        for cmd in std::mem::take(&mut pass.layer_commands) {
            self.apply_cmd(ctrl, cmd, &mut effects);
        }
        for cmd in std::mem::take(&mut pass.inspector_commands) {
            self.apply_cmd(ctrl, cmd, &mut effects);
        }
        for cmd in std::mem::take(&mut pass.diag_commands) {
            self.apply_cmd(ctrl, cmd, &mut effects);
        }
        for intent in std::mem::take(&mut pass.out.intents) {
            self.dispatch_intent(ctrl, intent, &mut effects);
        }
        for action in std::mem::take(&mut pass.layer_actions) {
            self.dispatch_layer_action(ctrl, action, &mut effects);
        }
        for action in std::mem::take(&mut pass.inspector_actions) {
            self.dispatch_inspector_action(ctrl, action, &mut effects);
        }
        for action in std::mem::take(&mut pass.diag_actions) {
            self.dispatch_diag_action(ctrl, action, &mut effects);
        }
        effects
    }

    fn apply_cmd(
        &mut self,
        ctrl: &mut AppController,
        cmd: UiCommand,
        effects: &mut Vec<AppEffect>,
    ) {
        if let UiCommand::Quit(QuitChoice::Cancel) = cmd {
            // Escape/backdrop on the quit dialog: the close request is done.
            self.close_requested = false;
        }
        effects.extend(ctrl.apply(cmd));
        // Finding 35: a successful Load/Revert arms the undo toast — the
        // shell owns the 4 s lifetime, the controller owns the payload.
        if let Some(name) = ctrl.take_look_toast() {
            self.undo_toast_name = Some(name);
            self.undo_toast_until =
                Some(std::time::Instant::now() + std::time::Duration::from_secs(4));
        }
    }

    #[allow(clippy::too_many_lines)]
    fn dispatch_intent(
        &mut self,
        ctrl: &mut AppController,
        intent: PanelIntent,
        effects: &mut Vec<AppEffect>,
    ) {
        match intent {
            PanelIntent::SelectCamera(id) => {
                let mut prefs = ctrl.prefs().clone();
                prefs.camera_id = id.clone();
                let _ = ctrl.apply_device_prefs(prefs);
                if let Some(device_id) = id {
                    effects.push(AppEffect::ReconfigureCapture(
                        self.capture_req(ctrl, device_id),
                    ));
                }
            }
            PanelIntent::SelectSink(id) => {
                let mut prefs = ctrl.prefs().clone();
                prefs.sink_id = id.clone();
                let _ = ctrl.apply_device_prefs(prefs);
                // Finding 17: a sink change while a virtual camera is live
                // reconfigures the REAL output — never just the preference.
                // Preview (or no sink) tears down; a virtual camera re-Starts
                // on its OutputPreset geometry.
                if self.output_live {
                    match id.as_deref() {
                        Some(sink_id) if sink_id != greencam_io::host::PREVIEW_SINK_ID => {
                            effects.push(AppEffect::SendOutputCmd(OutputCmd::Start {
                                sink_id: sink_id.to_owned(),
                                layout: Self::output_preset_layout(ctrl.prefs().output_resolution),
                            }));
                        }
                        _ => effects.push(AppEffect::SendOutputCmd(OutputCmd::Stop)),
                    }
                }
            }
            PanelIntent::SetCaptureMode { fps, mjpg } => {
                let mut prefs = ctrl.prefs().clone();
                prefs.capture_fps = fps;
                prefs.capture_mjpg = mjpg;
                let _ = ctrl.apply_device_prefs(prefs);
                if let Some(device_id) = ctrl.prefs().camera_id.clone() {
                    effects.push(AppEffect::ReconfigureCapture(
                        self.capture_req(ctrl, device_id),
                    ));
                }
            }
            PanelIntent::SetOutputResolution(height) => {
                let mut prefs = ctrl.prefs().clone();
                prefs.output_resolution = height;
                let _ = ctrl.apply_device_prefs(prefs);
                // Finding 17: a resolution change while live re-Starts the
                // sink on the new OutputPreset geometry — the active
                // router/ring follows the selection, never the stale one.
                if self.output_live {
                    let sink_id = ctrl.prefs().sink_id.clone().unwrap_or_else(|| {
                        self.sink_ids
                            .iter()
                            .find(|id| id.as_str() != greencam_io::host::PREVIEW_SINK_ID)
                            .cloned()
                            .unwrap_or_else(|| greencam_io::host::PREVIEW_SINK_ID.to_owned())
                    });
                    effects.push(AppEffect::SendOutputCmd(OutputCmd::Start {
                        sink_id,
                        layout: Self::output_preset_layout(height),
                    }));
                }
            }
            PanelIntent::SetAspectFill(fill) => {
                let mut prefs = ctrl.prefs().clone();
                prefs.aspect_fill = fill;
                let _ = ctrl.apply_device_prefs(prefs);
            }
            PanelIntent::SetMirrorPreview(mirror) => {
                let mut prefs = ctrl.prefs().clone();
                prefs.mirror_preview = mirror;
                let _ = ctrl.apply_device_prefs(prefs);
            }
            PanelIntent::SetMirrorOutput(mirror) => {
                // Look-draft field with the device-prefs treatment (lead
                // ruling): immediate apply, never dirty, never undo.
                ctrl.set_mirror_output(mirror);
            }
            PanelIntent::SetUiScale(scale) => {
                let mut prefs = ctrl.prefs().clone();
                prefs.ui_scale = scale.clamp(1.0, 2.0);
                let _ = ctrl.apply_device_prefs(prefs);
            }
            PanelIntent::CtaStart => {
                // Switch Preview-only selection to the first virtual-camera
                // sink and start it (ui-ux §4.1).
                let vcam = self
                    .sink_ids
                    .iter()
                    .find(|id| id.as_str() != greencam_io::host::PREVIEW_SINK_ID)
                    .cloned();
                let sink_id = vcam.unwrap_or_else(|| greencam_io::host::PREVIEW_SINK_ID.to_owned());
                let mut prefs = ctrl.prefs().clone();
                prefs.sink_id = Some(sink_id.clone());
                let resolution = prefs.output_resolution;
                let _ = ctrl.apply_device_prefs(prefs);
                // Final-review finding 3: the output Start carries the
                // OutputPreset geometry in a packable format (V4L2 has no
                // Bgra8Unorm FourCC; the packer only packs YUYV/NV12) — never
                // capture-sized RGBA. Same geometry as the live
                // sink/resolution reconfiguration (finding 17).
                effects.push(AppEffect::SendOutputCmd(OutputCmd::Start {
                    sink_id,
                    layout: Self::output_preset_layout(resolution),
                }));
                // M5 UX remediation Task 2 (UX-01): note the activation request
                // so the CTA shows the transient "Starting…" until the sink is
                // confirmed live (cleared in the controller's status poll).
                ctrl.note_activation_requested();
            }
            PanelIntent::CtaStop => {
                effects.push(AppEffect::SendOutputCmd(OutputCmd::Stop));
            }
            PanelIntent::CopyCommand(command) => {
                self.copied_until =
                    Some(std::time::Instant::now() + std::time::Duration::from_secs(2));
                effects.push(AppEffect::CopyToClipboard(command));
            }
            PanelIntent::CheckAgain => {
                // The handler owns enumeration; drain it on the next tick.
                self.want_reprobe = true;
            }
            PanelIntent::LaunchVcamSetupHelper => {
                // Reserved hook — hidden in M5 until packaging ships the
                // polkit helper (`vcam_setup_helper_available() == false`).
                effects.push(AppEffect::LaunchVcamSetupHelper);
            }
            PanelIntent::ReEnableAll => {
                effects.extend(ctrl.re_enable_all());
            }
            PanelIntent::DismissBrowserAdvisory => {
                self.browser_advisory = false;
                let mut prefs = ctrl.prefs().clone();
                prefs.browser_advisory_seen = true;
                let _ = ctrl.apply_device_prefs(prefs);
            }
            PanelIntent::UndoLastEdit => {
                ctrl.undo();
            }
            PanelIntent::SetViewportGuides(guides) => {
                self.viewport_guides = guides;
            }
            PanelIntent::SetCompareHold(hold) => {
                self.compare_hold = hold;
            }
        }
    }

    fn dispatch_layer_action(
        &mut self,
        ctrl: &mut AppController,
        action: layer_stack::LayerStackAction,
        effects: &mut Vec<AppEffect>,
    ) {
        match action {
            layer_stack::LayerStackAction::AddLayer { plugin_id } => {
                // Final-review finding 2: a failed instantiation surfaces as
                // a notice toast instead of being silently discarded.
                if ctrl.instantiate_layer(&plugin_id).is_none() {
                    self.add_failed_plugin = Some(plugin_id);
                    self.notice_until =
                        Some(std::time::Instant::now() + std::time::Duration::from_secs(4));
                } else {
                    self.add_failed_plugin = None;
                    self.notice_until = None;
                }
            }
            layer_stack::LayerStackAction::RemoveLayer { instance_id } => {
                let _ = ctrl.remove_layer(instance_id);
            }
            layer_stack::LayerStackAction::SetLayerEnabled {
                instance_id,
                enabled,
            } => {
                let _ = ctrl.set_layer_enabled(instance_id, enabled);
            }
            layer_stack::LayerStackAction::SetLayerOpacity {
                instance_id,
                opacity,
            } => {
                let _ = ctrl.set_layer_opacity(instance_id, opacity);
            }
            layer_stack::LayerStackAction::MoveLayer {
                instance_id,
                target,
            } => {
                let _ = ctrl.move_layer(instance_id, target);
            }
            layer_stack::LayerStackAction::DuplicateLayer { instance_id } => {
                let _ = ctrl.duplicate_layer(instance_id);
            }
            layer_stack::LayerStackAction::RenameLayer { name } => {
                if let Some(instance_id) = self.row_action_target(ctrl) {
                    let _ = ctrl.rename_layer(instance_id, &name);
                }
            }
            layer_stack::LayerStackAction::MeasureDelta => {
                if let Some(instance_id) = self.row_action_target(ctrl) {
                    ctrl.measure_delta_start(instance_id);
                }
            }
            layer_stack::LayerStackAction::ReEnableShader { plugin_id } => {
                effects.extend(ctrl.re_enable_shader(&plugin_id));
            }
            layer_stack::LayerStackAction::FocusInspector => {
                self.region = StudioRegion::Inspector;
            }
        }
    }

    fn dispatch_inspector_action(
        &mut self,
        ctrl: &mut AppController,
        action: inspector::InspectorAction,
        effects: &mut Vec<AppEffect>,
    ) {
        match action {
            inspector::InspectorAction::SetLayerEnabled {
                instance_id,
                enabled,
            } => {
                let _ = ctrl.set_layer_enabled(instance_id, enabled);
            }
            inspector::InspectorAction::SetLayerOpacity {
                instance_id,
                opacity,
            } => {
                let _ = ctrl.set_layer_opacity(instance_id, opacity);
            }
            inspector::InspectorAction::SetMaskScope { instance_id, scope } => {
                let _ = ctrl.set_mask_scope(instance_id, scope);
            }
            inspector::InspectorAction::SetPassScale { instance_id, scale } => {
                let _ = ctrl.set_pass_scale(instance_id, scale);
            }
            inspector::InspectorAction::SetBlendMode { instance_id, blend } => {
                let _ = ctrl.set_blend_mode(instance_id, blend);
            }
            inspector::InspectorAction::SetMatteEdge {
                feather_px,
                threshold,
            } => {
                ctrl.set_matte_edge(MatteEdge::clamped(feather_px, threshold));
            }
            inspector::InspectorAction::ApplyDevicePrefs(prefs) => {
                let _ = ctrl.apply_device_prefs(prefs);
            }
            inspector::InspectorAction::ChooseRvmFolder => {
                effects.push(AppEffect::OpenRvmDirPicker);
            }
        }
    }

    fn dispatch_diag_action(
        &mut self,
        ctrl: &mut AppController,
        action: diagnostics::DiagnosticsAction,
        _effects: &mut Vec<AppEffect>,
    ) {
        match action {
            diagnostics::DiagnosticsAction::DisableLayer { instance_id } => {
                let _ = ctrl.set_layer_enabled(instance_id, false);
            }
            diagnostics::DiagnosticsAction::SetDrawerOpen { open } => {
                let mut prefs = ctrl.prefs().clone();
                prefs.diagnostics_open = open;
                let _ = ctrl.apply_device_prefs(prefs);
            }
        }
    }

    /// Target for row-scoped actions that carry no instance id (Rename,
    /// Measure Δ): the open context-menu row when there is one, otherwise
    /// the selected layer.
    fn row_action_target(&self, ctrl: &AppController) -> Option<u64> {
        self.layer_stack
            .context_menu_row
            .or_else(|| ctrl.selected_layer())
    }

    /// The OutputPreset geometry for an output-resolution height (finding 3 /
    /// 17): packable YUYV (V4L2 has no Bgra8Unorm FourCC; the packer only
    /// packs YUYV/NV12), never capture-sized RGBA. Shared by `CtaStart` and
    /// the live sink/resolution reconfiguration so every Start carries the
    /// same preset geometry.
    fn output_preset_layout(height: u32) -> FrameLayout {
        let (width, out_height) = match height {
            360 => OutputPreset::P360.dimensions(),
            720 => OutputPreset::P720.dimensions(),
            _ => OutputPreset::P1080.dimensions(),
        };
        FrameLayout {
            width,
            height: out_height,
            stride_bytes: width.saturating_mul(2), // YUYV: 2 bytes/px
            format: FrameFormat::Yuyv,
        }
    }

    /// Build the capture request for the current prefs + device.
    fn capture_req(&self, ctrl: &AppController, device_id: String) -> CaptureReq {
        let prefs = ctrl.prefs();
        CaptureReq {
            device_id: Some(device_id),
            width: self.capture_dims.0.max(1),
            height: self.capture_dims.1.max(1),
            fps: prefs.capture_fps.max(1),
            preferred_formats: vec![FrameFormat::Yuyv, FrameFormat::Nv12],
            // Finding 17: the capture-mode control's codec preference drives
            // negotiation — MJPG ranks ahead when the user picked MJPG.
            prefer_mjpg: prefs.capture_mjpg,
        }
    }
}

#[cfg(test)]
mod shell_tests {
    //! Headless smoke tests for the Task 11 layout shell (every breakpoint ×
    //! scale renders without panicking; dispatch consumes the collected pass).

    use super::testutil;
    use super::*;

    fn shell_data() -> ShellData {
        ShellData {
            cameras: Vec::new(),
            capture_modes: Vec::new(),
            sinks: Vec::new(),
            platform: HostPlatform::Linux,
            vcam_helper_available: false,
            camera_state: None,
            sink_state: SinkState::Ready,
            virtual_camera_live: false,
            preview: None,
            camera_selected: false,
            capture_dims: (1920, 1080),
            negotiated_codec: None,
            cadence: viewport::CadencePill::Idle,
            now_ms: 0,
            diag_data: diagnostics::DiagnosticsBarData::default(),
        }
    }

    /// The shell renders at every breakpoint width × scale and dispatch
    /// consumes the pass without panicking (empty controller → no effects).
    #[test]
    fn shell_renders_and_dispatches_at_every_breakpoint() {
        for width in [1600.0, 1300.0, 1100.0, 800.0] {
            for scale in [1.0, 1.5, 2.0] {
                let (_dir, mut ctrl, _shared) = testutil::controller(SinkState::Ready);
                let data = shell_data();
                let vm = ctrl.build_view_model(0);
                let ctx = egui::Context::default();
                crate::frontend::egui::theme::apply(&ctx);
                let mut input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(
                        egui::pos2(0.0, 0.0),
                        Vec2::new(width, 900.0),
                    )),
                    ..Default::default()
                };
                input
                    .viewports
                    .entry(ctx.viewport_id())
                    .or_default()
                    .native_pixels_per_point = Some(scale);
                let mut shell = StudioShell::new();
                let mut pass = ShellPass::default();
                // The test only cares about the collected `pass` outputs; the
                // FullOutput is discarded on purpose.
                let _ = ctx.run_ui(input, |ui| {
                    shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &[], &mut pass);
                });
                let effects = shell.dispatch(&mut ctrl, &mut pass);
                assert!(effects.is_empty(), "empty controller must emit no effects");
            }
        }
    }

    /// Finding 17 (MAJOR): sink/resolution changes while a virtual camera is
    /// live reconfigure the REAL output — a sink switch re-Starts (or Stops
    /// for Preview) on the OutputPreset geometry, a resolution change
    /// re-Starts on the new preset — never just the persisted preference.
    #[test]
    fn sink_and_resolution_changes_reconfigure_live_output() {
        let (_dir, mut ctrl, _shared) = testutil::controller(SinkState::Ready);
        let mut shell = StudioShell::new();
        shell.output_live = true;

        // Switch to a virtual-camera sink: re-Start on the preset geometry.
        let mut effects = Vec::new();
        shell.dispatch_intent(
            &mut ctrl,
            PanelIntent::SelectSink(Some("vcam-0".to_owned())),
            &mut effects,
        );
        assert!(
            matches!(
                effects.as_slice(),
                [AppEffect::SendOutputCmd(OutputCmd::Start { sink_id, .. })]
                    if sink_id == "vcam-0"
            ),
            "SelectSink(vcam) while live must re-Start the real output: {effects:?}"
        );

        // Switch to Preview: Stop — Preview stays detached (zero readback).
        let mut effects = Vec::new();
        shell.dispatch_intent(
            &mut ctrl,
            PanelIntent::SelectSink(Some(greencam_io::host::PREVIEW_SINK_ID.to_owned())),
            &mut effects,
        );
        assert!(
            matches!(
                effects.as_slice(),
                [AppEffect::SendOutputCmd(OutputCmd::Stop)]
            ),
            "SelectSink(Preview) while live must Stop the real output: {effects:?}"
        );

        // Resolution change while live: re-Start with the new preset geometry.
        let mut effects = Vec::new();
        shell.dispatch_intent(
            &mut ctrl,
            PanelIntent::SetOutputResolution(720),
            &mut effects,
        );
        match effects.as_slice() {
            [AppEffect::SendOutputCmd(OutputCmd::Start { layout, .. })] => {
                assert_eq!(layout.width, 1280, "720p re-Start width");
                assert_eq!(layout.height, 720, "720p re-Start height");
            }
            other => panic!(
                "SetOutputResolution while live must re-Start with the preset geometry: {other:?}"
            ),
        }
    }

    /// Finding 17: with NO live output, sink/resolution changes persist the
    /// preference only — no output command (the next Start applies it).
    #[test]
    fn sink_and_resolution_changes_stay_preferential_when_idle() {
        let (_dir, mut ctrl, _shared) = testutil::controller(SinkState::Ready);
        let mut shell = StudioShell::new();
        shell.output_live = false;

        let mut effects = Vec::new();
        shell.dispatch_intent(
            &mut ctrl,
            PanelIntent::SelectSink(Some("vcam-0".to_owned())),
            &mut effects,
        );
        shell.dispatch_intent(
            &mut ctrl,
            PanelIntent::SetOutputResolution(720),
            &mut effects,
        );
        assert!(
            effects.is_empty(),
            "idle sink/resolution changes must not touch the output thread: {effects:?}"
        );
    }

    /// F6 cycles the region focus forward and backward through all five.
    #[test]
    fn f6_cycles_regions() {
        let mut shell = StudioShell::new();
        assert_eq!(shell.region, StudioRegion::IoBar);
        shell.region = shell.region.cycle(true);
        assert_eq!(shell.region, StudioRegion::Layers);
        shell.region = shell.region.cycle(true);
        assert_eq!(shell.region, StudioRegion::Viewport);
        shell.region = shell.region.cycle(false);
        assert_eq!(shell.region, StudioRegion::Layers);
        shell.region = StudioRegion::Diagnostics;
        shell.region = shell.region.cycle(true);
        assert_eq!(shell.region, StudioRegion::IoBar);
    }

    /// Breakpoint mapping (ui-ux §2 table): logical-width boundaries.
    #[test]
    fn breakpoint_tiers() {
        assert_eq!(ShellLayout::from_width(1440.0), ShellLayout::Wide);
        assert_eq!(ShellLayout::from_width(1439.0), ShellLayout::Standard);
        assert_eq!(ShellLayout::from_width(1280.0), ShellLayout::Standard);
        assert_eq!(ShellLayout::from_width(1279.0), ShellLayout::Compact);
        assert_eq!(ShellLayout::from_width(1024.0), ShellLayout::Compact);
        assert_eq!(ShellLayout::from_width(1023.0), ShellLayout::Narrow);
    }

    /// UX-06 (Task 6): the narrow-tier drawer toggle never paints over
    /// toolbar content. Headless render at the captured 932×618 and around
    /// the 1024 px breakpoint at every UI scale. Production applies the UI
    /// scale as zoom (`set_zoom_factor`): logical points = physical px ÷
    /// scale, and the shell's tiers key on logical width — so the matrix
    /// shrinks the point space per scale. Asserts the toggle rect overlaps
    /// neither the viewport rect nor the toolbar's leading-edge band (the
    /// cadence readout zone), and stays on screen; above the narrow tier no
    /// toggle exists at all.
    #[test]
    fn narrow_drawer_toggle_never_covers_toolbar_content() {
        let sizes = [
            (932.0, 618.0),
            (1023.0, 768.0),
            (1024.0, 768.0),
            (1025.0, 768.0),
        ];
        for (phys_w, phys_h) in sizes {
            for scale in [1.0, 1.25, 1.5, 2.0] {
                let (w, h) = (phys_w / scale, phys_h / scale);
                let (_dir, mut ctrl, _shared) = testutil::controller(SinkState::Ready);
                let vm = ctrl.build_view_model(0);
                let data = shell_data();
                let ctx = egui::Context::default();
                crate::frontend::egui::theme::apply(&ctx);
                let mut input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::pos2(0.0, 0.0), Vec2::new(w, h))),
                    ..Default::default()
                };
                input
                    .viewports
                    .entry(ctx.viewport_id())
                    .or_default()
                    .native_pixels_per_point = Some(scale);
                let mut shell = StudioShell::new();
                let mut pass = ShellPass::default();
                let _ = ctx.run_ui(input, |ui| {
                    shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &[], &mut pass);
                });

                let size_note = format!("{phys_w}×{phys_h} @{scale} ({w:.0}×{h:.0} pts)");
                match ShellLayout::from_width(w) {
                    ShellLayout::Narrow => {
                        let toggle = pass
                            .narrow_toggle_rect
                            .expect("narrow tier paints the toggle");
                        let viewport = pass
                            .narrow_viewport_rect
                            .expect("narrow tier lays out the viewport");
                        assert!(
                            viewport.width() > 0.0,
                            "the viewport survives the gutter at {size_note}"
                        );
                        assert!(
                            !toggle.intersect(viewport).is_positive(),
                            "UX-06: the toggle {toggle:?} must not overlap the viewport \
                             {viewport:?} at {size_note}"
                        );
                        // The toolbar's leading-edge band — the cadence
                        // readout zone (viewport.rs lays it out at the
                        // leading edge of the viewport rect).
                        let toolbar_band = Rect::from_min_size(
                            viewport.min,
                            Vec2::new(viewport.width(), viewport::VIEWPORT_TOOLBAR_HEIGHT),
                        );
                        assert!(
                            !toggle.intersect(toolbar_band).is_positive(),
                            "UX-06: the toggle must not cover the toolbar cadence band at {size_note}"
                        );
                        let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), Vec2::new(w, h));
                        assert!(
                            screen.contains_rect(toggle),
                            "the toggle stays on screen at {size_note}"
                        );
                    }
                    ShellLayout::Compact | ShellLayout::Standard | ShellLayout::Wide => {
                        assert!(
                            pass.narrow_toggle_rect.is_none(),
                            "no drawer toggle above the narrow tier at {size_note}"
                        );
                    }
                }
            }
        }
    }

    /// UX-06 (Task 6): every panel remains reachable in narrow mode — the
    /// toggle click opens the drawer overlay (Layers + Inspector interiors
    /// with scrolling), the drawer never covers the toggle (it stays
    /// clickable to close), and a second click closes it again.
    #[test]
    fn narrow_drawer_toggle_opens_and_closes_reachable_panels() {
        let (_dir, mut ctrl, _shared) = testutil::controller(SinkState::Ready);
        let vm = ctrl.build_view_model(0);
        let data = shell_data();
        let ctx = egui::Context::default();
        crate::frontend::egui::theme::apply(&ctx);
        let mut shell = StudioShell::new();

        // Frame 1: closed — record the toggle rect.
        let mut pass = ShellPass::default();
        let _ = testutil::headless_in(&ctx, 932.0, 618.0, 1.0, Vec::new(), |ui| {
            shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &[], &mut pass);
        });
        let toggle = pass
            .narrow_toggle_rect
            .expect("narrow tier paints the toggle");
        assert!(!shell.rails_open, "the drawer starts closed");
        assert!(
            pass.narrow_drawer_rect.is_none(),
            "no drawer overlay when closed"
        );

        // Frame 2: click the toggle → the drawer opens beside the gutter.
        let center = toggle.center();
        let mut pass = ShellPass::default();
        let _ = testutil::headless_in(
            &ctx,
            932.0,
            618.0,
            1.0,
            testutil::pointer_click(center),
            |ui| {
                shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &[], &mut pass);
            },
        );
        assert!(
            shell.rails_open,
            "clicking the toggle opens the rails drawer"
        );
        let drawer = pass
            .narrow_drawer_rect
            .expect("the open drawer records its rect");
        assert!(
            drawer.width() > 0.0 && drawer.height() > 0.0,
            "the drawer has real interior area for the panels"
        );
        assert!(
            !drawer.intersect(toggle).is_positive(),
            "the drawer never covers the toggle — it stays clickable to close"
        );

        // Frame 3: click the toggle again → closes.
        let mut pass = ShellPass::default();
        let _ = testutil::headless_in(
            &ctx,
            932.0,
            618.0,
            1.0,
            testutil::pointer_click(center),
            |ui| {
                shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &[], &mut pass);
            },
        );
        assert!(!shell.rails_open, "a second click closes the drawer");
        assert!(pass.narrow_drawer_rect.is_none());
    }

    // ---- Task 11 residual: dispatch arms that were no-ops are now real ----

    fn fixture_manifest(id: &str) -> PluginManifest {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../plugins")
            .join(format!("{id}.gcplug"));
        greencam_plugin::manifest::load_plugin_manifest(&path).expect("fixture manifest")
    }

    /// Controller with the two fixture plugins registered over a temp
    /// settings root (the shell dispatch tests need real layers).
    fn controller_with_manifests() -> (testutil::TempDir, AppController) {
        let dir = testutil::TempDir::new("shell-dispatch");
        let mut ctrl = AppController::new(
            Box::new(crate::app::port::MockPipeline::default()),
            crate::app::persistence::SettingsStore::with_root(dir.path().join("config")),
            HostPlatform::Linux,
        );
        ctrl.register_manifest(fixture_manifest("tint-color"));
        ctrl.register_manifest(fixture_manifest("image-sticker"));
        (dir, ctrl)
    }

    /// Add Layer against an unregistered plugin surfaces a notice toast
    /// (final-review finding 2: the failure never vanishes); a successful
    /// add clears it.
    #[test]
    fn add_layer_failure_surfaces_a_notice() {
        use layer_stack::LayerStackAction;
        let (_dir, mut ctrl) = controller_with_manifests();
        let mut shell = StudioShell::new();

        let mut pass = ShellPass::default();
        pass.layer_actions.push(LayerStackAction::AddLayer {
            plugin_id: "no-such-plugin".to_owned(),
        });
        shell.dispatch(&mut ctrl, &mut pass);
        assert_eq!(shell.add_failed_plugin.as_deref(), Some("no-such-plugin"));
        assert!(shell.notice_until.is_some());

        let mut pass = ShellPass::default();
        pass.layer_actions.push(LayerStackAction::AddLayer {
            plugin_id: "tint-color".to_owned(),
        });
        shell.dispatch(&mut ctrl, &mut pass);
        assert_eq!(shell.add_failed_plugin, None);
        assert!(shell.notice_until.is_none());
        let cfg = ctrl.flush_frame_boundary().expect("add publishes");
        assert_eq!(cfg.layers.len(), 1);
    }

    /// `CtaStart` carries OutputPreset geometry in a packable format
    /// (final-review finding 3: never capture-sized Bgra8Unorm — V4L2 has
    /// no FourCC for it and the packer only packs YUYV/NV12).
    #[test]
    fn cta_start_uses_output_preset_geometry() {
        let (_dir, mut ctrl) = controller_with_manifests();
        let mut shell = StudioShell::new();
        shell.sink_ids = vec!["vcam-0".to_owned()];
        let mut prefs = ctrl.prefs().clone();
        prefs.output_resolution = 720;
        let _ = ctrl.apply_device_prefs(prefs);

        let mut pass = ShellPass::default();
        pass.out.intent(PanelIntent::CtaStart);
        let effects = shell.dispatch(&mut ctrl, &mut pass);
        let layout = effects
            .iter()
            .find_map(|e| match e {
                AppEffect::SendOutputCmd(OutputCmd::Start { layout, .. }) => Some(*layout),
                _ => None,
            })
            .expect("Start effect");
        assert_eq!((layout.width, layout.height), (1280, 720));
        assert_eq!(layout.format, FrameFormat::Yuyv);
        assert_eq!(layout.stride_bytes, 1280 * 2);
    }

    /// Move/Duplicate/Rename/Measure Δ from the layer rail reach the
    /// controller: reordered draft, fresh-id clone, stored label, and a
    /// started Measure Δ baseline — each observable after dispatch.
    #[test]
    fn dispatch_layer_actions_reach_the_controller() {
        use crate::app::diagnostics::MeasureDeltaPhase;
        use layer_stack::LayerStackAction;
        let (_dir, mut ctrl) = controller_with_manifests();
        let (a, b) = (
            ctrl.instantiate_layer("tint-color").expect("a"),
            ctrl.instantiate_layer("image-sticker").expect("b"),
        );
        ctrl.flush_frame_boundary();
        let mut shell = StudioShell::new();

        // MoveLayer reorders the draft; the frame boundary publishes it.
        // Rail position 0 = foreground (top); `a` (config 0) moves there.
        let mut pass = ShellPass::default();
        pass.layer_actions.push(LayerStackAction::MoveLayer {
            instance_id: a,
            target: 0,
        });
        let effects = shell.dispatch(&mut ctrl, &mut pass);
        assert!(effects.is_empty());
        let cfg = ctrl.flush_frame_boundary().expect("move publishes");
        assert_eq!(
            cfg.layers.iter().map(|l| l.instance_id).collect::<Vec<_>>(),
            vec![b, a]
        );

        // DuplicateLayer clones with a fresh id, adjacent to the source
        // (b sits at index 0 after the move → the copy lands at index 1).
        let mut pass = ShellPass::default();
        pass.layer_actions
            .push(LayerStackAction::DuplicateLayer { instance_id: b });
        shell.dispatch(&mut ctrl, &mut pass);
        let cfg = ctrl.flush_frame_boundary().expect("duplicate publishes");
        assert_eq!(cfg.layers.len(), 3);
        assert_eq!(cfg.layers[1].plugin_id, "image-sticker");
        assert_ne!(cfg.layers[1].instance_id, b);
        assert_eq!(cfg.layers[2].instance_id, a);

        // RenameLayer targets the context-menu row when one is open.
        shell.layer_stack.context_menu_row = Some(b);
        let mut pass = ShellPass::default();
        pass.layer_actions.push(LayerStackAction::RenameLayer {
            name: "Sticker Copy".to_owned(),
        });
        shell.dispatch(&mut ctrl, &mut pass);
        assert_eq!(ctrl.layer_label(b), Some("Sticker Copy"));

        // …and falls back to the selected layer otherwise.
        shell.layer_stack.context_menu_row = None;
        ctrl.apply(UiCommand::SelectLayer(Some(a)));
        let mut pass = ShellPass::default();
        pass.layer_actions.push(LayerStackAction::RenameLayer {
            name: "Warm Tint".to_owned(),
        });
        shell.dispatch(&mut ctrl, &mut pass);
        assert_eq!(ctrl.layer_label(a), Some("Warm Tint"));

        // MeasureDelta starts the 30-off/30-on flow on the target layer
        // (baseline phase, layer off).
        shell.layer_stack.context_menu_row = Some(a);
        let mut pass = ShellPass::default();
        pass.layer_actions.push(LayerStackAction::MeasureDelta);
        shell.dispatch(&mut ctrl, &mut pass);
        let state = ctrl.measure_delta_state();
        assert_eq!(state.instance_id, Some(a));
        assert_eq!(state.phase, MeasureDeltaPhase::Baseline);
    }

    /// The inspector Advanced Scale/Blend actions reach the controller and
    /// publish as undoable Look edits.
    #[test]
    fn dispatch_inspector_advanced_actions_reach_the_controller() {
        use greencam_core::{BlendMode, PassScale};
        let (_dir, mut ctrl) = controller_with_manifests();
        let a = ctrl.instantiate_layer("tint-color").expect("a");
        let mut shell = StudioShell::new();
        let mut pass = ShellPass::default();
        pass.inspector_actions
            .push(inspector::InspectorAction::SetPassScale {
                instance_id: a,
                scale: PassScale::Quarter,
            });
        pass.inspector_actions
            .push(inspector::InspectorAction::SetBlendMode {
                instance_id: a,
                blend: BlendMode::Additive,
            });
        let effects = shell.dispatch(&mut ctrl, &mut pass);
        assert!(effects.is_empty());
        let cfg = ctrl.flush_frame_boundary().expect("advanced edits publish");
        assert_eq!(cfg.layers[0].scale, PassScale::Quarter);
        assert_eq!(cfg.layers[0].blend, BlendMode::Additive);
        assert!(ctrl.can_undo(), "both are undoable Look edits");
    }

    /// `SetMirrorOutput` routes to the controller accessor/mutator with the
    /// device-prefs treatment (never dirty, never undo, publishes at the
    /// boundary) — the shell keeps no private duplicate.
    #[test]
    fn dispatch_set_mirror_output_routes_to_the_controller() {
        let (_dir, mut ctrl) = controller_with_manifests();
        let mut shell = StudioShell::new();
        let mut pass = ShellPass::default();
        pass.out.intent(PanelIntent::SetMirrorOutput(true));
        let effects = shell.dispatch(&mut ctrl, &mut pass);
        assert!(effects.is_empty());
        assert!(ctrl.mirror_output());
        assert!(!ctrl.is_dirty());
        assert!(!ctrl.can_undo());
        let cfg = ctrl.flush_frame_boundary().expect("mirror publishes");
        assert!(cfg.mirror_output);
    }

    /// Finding 37: while the quit modal is active (close requested on a
    /// dirty draft), global shortcuts are suppressed — F6 region cycling
    /// cannot move focus behind the modal. Without the close request the
    /// same key cycles normally.
    #[test]
    fn quit_modal_suppresses_global_shortcuts() {
        let (_dir, mut ctrl) = controller_with_manifests();
        ctrl.instantiate_layer("tint-color").expect("layer");
        assert!(ctrl.is_dirty());

        let ctx = egui::Context::default();
        crate::frontend::egui::theme::apply(&ctx);

        // Baseline: no close request → F6 cycles the region.
        let mut shell = StudioShell::new();
        let mut pass = ShellPass::default();
        let start = shell.region;
        testutil::headless_in(
            &ctx,
            1024.0,
            768.0,
            1.0,
            testutil::key_press(egui::Key::F6),
            |ui| {
                shell.handle_shortcuts(&ui.ctx().clone(), &ctrl, &mut pass);
            },
        );
        assert_ne!(shell.region, start, "F6 cycles regions when no modal is up");

        // Close requested on a dirty draft → the same key is suppressed.
        shell.request_close();
        let held = shell.region;
        testutil::headless_in(
            &ctx,
            1024.0,
            768.0,
            1.0,
            testutil::key_press(egui::Key::F6),
            |ui| {
                shell.handle_shortcuts(&ui.ctx().clone(), &ctrl, &mut pass);
            },
        );
        assert_eq!(shell.region, held, "F6 is suppressed behind the quit modal");
    }

    /// Finding 35: a successful Look Load arms the undo toast (name + 4 s
    /// deadline); an unknown-name load arms nothing; Revert arms with the
    /// current Look name.
    #[test]
    fn undo_toast_arms_on_successful_look_load_and_revert() {
        let (_dir, mut ctrl) = controller_with_manifests();
        let look = crate::app::persistence::LookFile {
            name: "Studio".to_owned(),
            ..Default::default()
        };
        ctrl.store().save_look(&look).expect("save look");

        let mut shell = StudioShell::new();
        let mut pass = ShellPass::default();
        pass.out.command(UiCommand::Look(LookAction::Load {
            name: "Studio".to_owned(),
        }));
        shell.dispatch(&mut ctrl, &mut pass);
        assert_eq!(shell.undo_toast_name.as_deref(), Some("Studio"));
        assert!(shell.undo_toast_until.is_some());

        // Unknown name → the load fails → no toast.
        let mut other = StudioShell::new();
        let mut pass = ShellPass::default();
        pass.out.command(UiCommand::Look(LookAction::Load {
            name: "Nope".to_owned(),
        }));
        other.dispatch(&mut ctrl, &mut pass);
        assert!(other.undo_toast_name.is_none());

        // Revert reloads the current Look — toast carries that name.
        let mut pass = ShellPass::default();
        pass.out.command(UiCommand::Look(LookAction::Revert));
        shell.dispatch(&mut ctrl, &mut pass);
        assert_eq!(shell.undo_toast_name.as_deref(), Some(ctrl.look_name()));
    }

    /// Finding 35: the browser-cache advisory fires on the first transition
    /// into `Ready` with a live virtual camera while unseen; once dismissed
    /// (`browser_advisory_seen` persisted) later transitions never refire.
    #[test]
    fn browser_advisory_fires_once_per_install() {
        let (_dir, mut ctrl, _shared) = testutil::controller(SinkState::DeviceBusy);
        let vm = ctrl.build_view_model(0);
        let ctx = egui::Context::default();
        crate::frontend::egui::theme::apply(&ctx);
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                Vec2::new(1440.0, 900.0),
            )),
            ..Default::default()
        };
        let mut data = shell_data();
        data.sink_state = SinkState::DeviceBusy;
        data.virtual_camera_live = false;
        let mut shell = StudioShell::new();

        // Pass 1: not Ready — no advisory.
        let mut pass = ShellPass::default();
        let _ = ctx.run_ui(input.clone(), |ui| {
            shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &[], &mut pass);
        });
        assert!(!shell.browser_advisory);

        // Pass 2: first Ready transition, live virtual camera, unseen → fires.
        data.sink_state = SinkState::Ready;
        data.virtual_camera_live = true;
        let mut pass = ShellPass::default();
        let _ = ctx.run_ui(input.clone(), |ui| {
            shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &[], &mut pass);
        });
        assert!(shell.browser_advisory);

        // Pass 3: dismissed (seen persisted) — a later transition never refires.
        shell.browser_advisory = false;
        let mut prefs = ctrl.prefs().clone();
        prefs.browser_advisory_seen = true;
        let _ = ctrl.apply_device_prefs(prefs);
        data.sink_state = SinkState::DeviceBusy;
        let mut pass = ShellPass::default();
        let _ = ctx.run_ui(input.clone(), |ui| {
            shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &[], &mut pass);
        });
        data.sink_state = SinkState::Ready;
        let mut pass = ShellPass::default();
        let _ = ctx.run_ui(input.clone(), |ui| {
            shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &[], &mut pass);
        });
        assert!(!shell.browser_advisory);
    }

    /// Finding 26: the retained settings-load issue arms the shell's
    /// one-time notice on the first pass (the controller owns the issue;
    /// the shell owns the one-shot + 8 s deadline). A clean controller
    /// never arms it.
    #[test]
    fn settings_load_issue_arms_the_one_time_notice() {
        let ctx = egui::Context::default();
        crate::frontend::egui::theme::apply(&ctx);
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                Vec2::new(1440.0, 900.0),
            )),
            ..Default::default()
        };
        let data = shell_data();

        // Clean controller → the notice never arms.
        let (_dir, mut clean, _shared) = testutil::controller(SinkState::Ready);
        let vm = clean.build_view_model(0);
        let mut shell = StudioShell::new();
        let mut pass = ShellPass::default();
        let _ = ctx.run_ui(input.clone(), |ui| {
            shell.run(ui, &clean, &vm, clean.strings(), &data, &[], &mut pass);
        });
        assert!(
            !shell.settings_notified,
            "a clean settings file arms nothing"
        );

        // Corrupt settings.toml → the first pass arms the one-shot notice.
        let (_dir, mut corrupt, _shared) =
            testutil::controller_with_corrupt_settings(SinkState::Ready);
        let vm = corrupt.build_view_model(0);
        let mut shell = StudioShell::new();
        let mut pass = ShellPass::default();
        let _ = ctx.run_ui(input.clone(), |ui| {
            shell.run(ui, &corrupt, &vm, corrupt.strings(), &data, &[], &mut pass);
        });
        assert!(
            shell.settings_notified,
            "the retained issue arms the one-shot"
        );
        assert!(
            shell.settings_notice_until.is_some(),
            "an 8 s deadline is set"
        );
    }
}
