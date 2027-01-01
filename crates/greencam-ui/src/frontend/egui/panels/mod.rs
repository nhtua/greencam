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
pub mod wifi_modal;

use crate::app::command::{PluginManagerTab, UiCommand};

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
    /// Output-side fit radio (`false` = Fit whole frame, `true` = Fill
    /// center-crop) — UX-09 (Task 10): labelled output-side in both the
    /// viewport toolbar and the io_bar popover.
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
    /// Start the system dependencies installer with an optional typed password.
    StartSystemSetup { password: String },
    /// Re-run system dependency diagnostics inside the setup modal.
    ReprobeSystemSetup,
    /// Close the guided system dependencies setup modal.
    CloseSystemSetup,
    /// Open the guided AI Model Manager modal, optionally selecting a catalog model ID.
    OpenModelManager(Option<String>),
    /// Close the guided AI Model Manager modal.
    CloseModelManager,
    /// Open the 3-tab Plugin Manager modal, optionally selecting a specific tab.
    OpenPluginManager(Option<PluginManagerTab>),
    /// Close the 3-tab Plugin Manager modal (never cancels in-flight downloads).
    ClosePluginManager,
    /// Instantiate a newly installed or listed plugin as a layer from the Plugin Manager modal.
    AddPluginLayer(String),
    /// Two-phase `GpuDeviceLost` banner `"Re-enable all"` (shell calls
    /// [`crate::app::controller::AppController::re_enable_all`]).
    ReEnableAll,
    /// Dismiss the one-time browser-cache advisory toast (shell persists
    /// `browser_advisory_seen = true`).
    DismissBrowserAdvisory,
    /// Undo-toast `"Undo"` button (shell calls `AppController::undo`).
    UndoLastEdit,
    /// Open an external HTTPS URL via `AppEffect::OpenExternalUrl`.
    OpenExternalUrl(String),
    /// Dismiss the inline update-available banner for `tag` (persists
    /// `dismissed_update_tag`).
    DismissUpdateBanner(String),
    /// Viewport toolbar `Guides` toggle (rule-of-thirds + title-safe).
    SetViewportGuides(bool),
    /// Viewport toolbar `Compare (\)` hold-to-compare (press = `true`,
    /// release = `false`).
    SetCompareHold(bool),
    /// Close the GIPHY GIF Search modal.
    CloseGifSearch,
    /// Fetch a GIPHY search page (`page == 0` starts a new query; `page >= 1` loads more).
    SubmitGifSearch {
        query: String,
        kind: crate::app::giphy::GiphyKind,
        page: u8,
    },
    /// Fetch and decode one preview thumbnail for the GIF search modal.
    RequestGifThumbnail {
        id: String,
        preview_url: String,
        fallback_url: String,
    },
    /// Download a selected GIF from GIPHY and assign it to the target layer `file` param.
    SelectGif {
        instance_id: u64,
        param_name: String,
        item: crate::app::giphy::GiphyItem,
    },
    /// Refresh the list of locally downloaded GIFs for the `Downloaded` tab.
    RefreshDownloadedGifs,
    /// Decode one locally downloaded GIF into a preview thumbnail.
    RequestLocalGifThumbnail {
        id: String,
        path: std::path::PathBuf,
    },
    /// Select an already-downloaded local GIF directly without network calls.
    SelectDownloadedGif {
        instance_id: u64,
        param_name: String,
        path: std::path::PathBuf,
    },
    /// Delete the ticked downloaded GIF IDs from GreenCam's local data directory.
    DeleteDownloadedGifs(Vec<String>),
}

/// Async GIPHY worker requests drained by the windowed runner after each shell dispatch.
#[derive(Clone, Debug)]
pub enum GifShellRequest {
    Search {
        generation: u64,
        query: String,
        kind: crate::app::giphy::GiphyKind,
        page: u8,
    },
    FetchThumbnail {
        id: String,
        preview_url: String,
        fallback_url: String,
    },
    DownloadAndSelect {
        instance_id: u64,
        param_name: String,
        item: crate::app::giphy::GiphyItem,
    },
    ListDownloaded,
    LoadLocalThumbnail {
        id: String,
        path: std::path::PathBuf,
    },
    SelectDownloaded {
        instance_id: u64,
        param_name: String,
        path: std::path::PathBuf,
    },
    DeleteDownloaded(Vec<String>),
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
        fn poll_ai_telemetry(&self) -> crate::app::port::AiTelemetryView {
            self.0.lock().expect("mock poisoned").ai_telemetry.clone()
        }
        fn model_manager_action(&mut self, action: crate::app::port::ModelManagerAction) {
            self.0
                .lock()
                .expect("mock poisoned")
                .model_actions
                .push(action);
        }
    }

    /// An [`AppController`] over a status-drivable [`SharedMock`] with the
    /// given initial sink status, for the panel tests.
    pub fn controller(status: SinkState) -> (TempDir, AppController, SharedMock) {
        controller_for_platform(status, HostPlatform::Linux)
    }

    /// Same fixture with an explicit OS-blind host platform for M10 tests.
    pub fn controller_for_platform(
        status: SinkState,
        platform: HostPlatform,
    ) -> (TempDir, AppController, SharedMock) {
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
        let controller = AppController::new(Box::new(shared.clone()), store, platform);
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

    /// One pass on an existing context WITHOUT the CentralPanel frame: the
    /// root ui's `max_rect` is exactly the logical screen rect, so tier
    /// thresholds key on the passed width exactly (Task 6's boundary-test
    /// pattern — `headless_in`'s 8 px panel margin would shift 1024 → 1008).
    pub fn headless_root(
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
                draw(ui);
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

/// Returns `true` when an error message indicates a missing ONNX Runtime,
/// Python 3, venv, or `onnxsim` dependency that the Dependencies Installer fixes.
#[must_use]
pub(crate) fn is_dependency_error(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    lower.contains("onnx runtime")
        || lower.contains("onnxruntime")
        || lower.contains("python")
        || lower.contains("venv")
        || lower.contains("ensurepip")
        || lower.contains("onnxsim")
        || lower.contains("dependencies installer")
        || lower.contains("system dependencies")
}

/// High-visibility light-orange `[Install System Dependencies…]` button with
/// dark foreground text (WCAG AA+).
pub(crate) fn install_deps_button(ui: &mut egui::Ui, strings: &StringTable) -> bool {
    use crate::frontend::egui::theme;
    ui.add(
        egui::Button::new(
            egui::RichText::new(strings.get(StrKey::ActionInstallSystemDeps))
                .color(theme::STATE_WARN_ON),
        )
        .fill(theme::STATE_WARN_TEXT)
        .small(),
    )
    .clicked()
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
use crate::app::preview_window::uses_preview_window_output;
use crate::app::view_model::UiViewModel;
use crate::app::AppEffect;
use egui::{Rect, UiBuilder, Vec2};
use greencam_core::{
    CaptureReq, FrameFormat, FrameLayout, HostPlatform, MatteEdge, OutputOrientation, OutputPreset,
    SinkState,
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
    /// UX-09 (Task 10): the WHOLE available stage rect the video well was
    /// laid out into this pass — `bg.viewport` is painted across it and the
    /// fitted output rect centers inside (test seam: letterbox balance in
    /// the wide/compact tiers).
    pub viewport_stage_rect: Option<Rect>,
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
    /// UX-07: Layers pane rect this pass — the rect the Layers content is
    /// laid out into (`None` when the narrow drawer is closed).
    pub layer_pane_rect: Option<Rect>,
    /// UX-07: Inspector pane rect this pass (`None` when the narrow drawer
    /// is closed).
    pub inspector_pane_rect: Option<Rect>,
    /// UX-07: viewport pane rect this pass (every tier; excludes the narrow
    /// gutter).
    pub viewport_pane_rect: Option<Rect>,
    /// UX-07: the compact splitter band's rect (every other tier: `None`).
    pub compact_split_band_rect: Option<Rect>,
    /// UX-07: the rect the F6/Cmd+digit focus ring was painted around this
    /// pass (test seam: the ring must land on the real pane rect).
    pub focus_ring_rect: Option<Rect>,
    /// UX-07: Layers ScrollArea vertical offset — `> 0` proves the pane has
    /// scrollable content (egui clamps the offset to the content overflow).
    pub layers_scroll_offset: f32,
    /// UX-07: Inspector ScrollArea vertical offset.
    pub inspector_scroll_offset: f32,
    /// UX-07: persist this compact-split ratio when a splitter drag stopped
    /// (dispatch applies it off-cadence; `None` otherwise).
    pub compact_split_persist: Option<f32>,
    /// `Cmd/Ctrl+Z` request (dispatch calls `AppController::undo`).
    pub want_undo: bool,
    /// Redo request (`Cmd/Ctrl+Shift+Z` / `Ctrl+Y`).
    pub want_redo: bool,
    /// Viewport `WaitingForPhone` clicked the reopen-QR button.
    pub reopen_wifi_setup: bool,
}

/// UI-scale ladder (`1.0 / 1.25 / 1.5 / 2.0`, ui-ux §1, WCAG SC 1.4.4).
const UI_SCALE_STEPS: [f32; 4] = [1.0, 1.25, 1.5, 2.0];

/// Top I/O Bar height (48 px fixed, ui-ux §2).
const IO_BAR_HEIGHT: f32 = 48.0;

/// Narrow-tier drawer-toggle gutter width (ui-ux §2: `28 px` vertical
/// drawer toggle; UX-06 — reserved beside the viewport, never painted
/// over toolbar content).
const NARROW_GUTTER_WIDTH: f32 = 28.0;

/// UX-07: compact-splitter band height (ui-ux §4 hit-target floor: 28 px).
const SPLIT_BAND_H: f32 = 28.0;

/// UX-07: clamp for the compact Layers/Inspector split ratio (persisted or
/// defaulted) — both panes always keep a usable share of the column.
const SPLIT_RATIO_MIN: f32 = 0.2;
const SPLIT_RATIO_MAX: f32 = 0.8;

/// UX-07: minimum pane height for the narrow drawer's two stacked panes.
const DRAWER_MIN_PANE_H: f32 = 120.0;

// UX-07: calibrated Layers-content model — headless measurement at 300 px
// rail width, scale 1.0. Re-measured after the M5b rail cleanup removed the
// Plugin Picker card (the count row gained the `+ Add Layer` button; the
// unchanged-camera caption is now a plain line): chrome 233→151 px, empty
// 181→122 px, ≈ 55 px per layer row. Drives the content-aware default split
// so a 1-layer rail never claims half the column (UX-07 blank-area finding).
const LAYERS_CHROME_H: f32 = 151.0;
const LAYER_ROW_H: f32 = 55.0;
const LAYERS_EMPTY_H: f32 = 122.0;

// UX-07: stable ScrollArea ids — the Layers/Inspector panes keep scroll
// position across tiers and window resizes (same logical pane everywhere).
const LAYERS_SCROLL_SALT: &str = "ux07.layers_scroll";
const INSP_SCROLL_SALT: &str = "ux07.inspector_scroll";

/// UX-05: the 8 px outer rail padding (ui-ux.md §1 spacing scale), applied
/// INSIDE the scroll content of both rails — the rails are bare child UIs
/// today, so headings touch and rows stick to the rail boundary (the UX-05
/// clipped-heading finding). Every tier (wide/compact/narrow drawer) shares
/// the `layers_content`/`inspector_content` closures, so one constant covers
/// them all; the pane rects (and the ux07 ring geometry) are untouched.
const RAIL_PADDING: egui::Margin =
    egui::Margin::same(crate::frontend::egui::theme::spacing::SM as i8);

/// UX-09 (Task 12): shell-side measurements for the one-shot window-fit
/// request armed by the viewport toolbar. The windowed frontend combines
/// these with the window's physical facts (inner size, OS scale, monitor
/// bound) and the controller's
/// [`crate::app::controller::AppController::plan_window_fit`] geometry, then
/// requests the resize ONCE (never retried).
#[derive(Clone, Copy, Debug)]
pub struct WindowFitRequest {
    /// Visible rails / drawer gutter width, egui points, for the CURRENT
    /// tier (Wide/Standard: both rails; Compact: right rail only; Narrow:
    /// the 28 px gutter) — never a tier switch.
    pub chrome_w_pts: f32,
    /// I/O bar + persistent banner + diagnostics strip/drawer + viewport
    /// toolbar, egui points.
    pub chrome_h_pts: f32,
    /// ACTUAL output aspect (width, height pixels — the ratio only): the
    /// negotiated capture dims the compositor target shares.
    pub output_aspect_px: (u32, u32),
}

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
    /// UX-07: live compact-split drag override — the ratio while the
    /// splitter band is dragged; `None` = persisted/content-aware default.
    /// Dispatch clears it after persisting a stopped drag.
    compact_split_drag: Option<f32>,
    /// `✓ Copied` feedback deadline (2 s, ui-ux §4.2).
    pub copied_until: Option<std::time::Instant>,
    /// A1 (Task 14): the last live-region announcement text — RETAINED across
    /// frames so churn frames produce no change (the platform announces on
    /// name CHANGE only). Shell-owned; fed from `layer_stack.last_announcement`
    /// (take-and-clear, the T12 `take_reprobe` precedent).
    status_text: Option<String>,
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
    /// UX-10 (Task 11): what held focus when the transient toast overlay
    /// first appeared — restored when the overlay lapses (Task 4 modal
    /// pattern; every dismissal path — expiry, Escape, Cross — converges
    /// on the overlay going away).
    toast_focus_capture: Option<egui::Id>,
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
    /// UX-09 (Task 12): layout tier measured in the last render pass — the
    /// window-fit chrome depends on it (never a tier switch). `None` before
    /// the first pass (the toolbar button cannot exist yet).
    last_layout: Option<ShellLayout>,
    /// UX-09 (Task 12): measured persistent-banner height (points) from the
    /// last render pass — banner chrome for the window-fit math (toasts are
    /// out-of-flow, Task 11: they are NOT chrome).
    last_banner_height: f32,
    /// VL (viewport window-lock, Task 2): one-shot window re-lock request
    /// armed when the locked geometry changes after the initial lock — the
    /// stats-drawer toggle (vertical chrome) and a capture-dims change (new
    /// output aspect). The windowed frontend drains it via
    /// [`Self::take_window_lock`]; Task 3 wires it to the controller's
    /// window-lock plan.
    pending_window_lock: Option<WindowFitRequest>,
    /// UX-09 (Task 12): expiry of the "fit limited" explanation toast (4 s,
    /// same pattern as [`Self::notice_until`]); rendered through the Task 11
    /// overlay via the notice slot — zero new chrome.
    fit_explained_until: Option<std::time::Instant>,
    /// System dependencies setup helper result toast + expiry.
    setup_notice: Option<String>,
    setup_notice_until: Option<std::time::Instant>,
    /// Guided system dependencies setup modal state.
    pub setup_modal: modals::SystemSetupModalState,
    /// Guided AI Model Manager modal state.
    pub model_manager_modal: modals::ModelManagerModalState,
    /// 3-tab Plugin Manager modal state.
    pub plugin_manager_modal: modals::PluginManagerModalState,
    /// GIPHY GIF Search modal state.
    pub gif_search_modal: modals::GifSearchModalState,
    /// Queued `(StartSystemSetup, ReprobeSystemSetup)` requests for the window shell.
    pending_setup_password: Option<String>,
    want_setup_reprobe: bool,
    /// Queued GIPHY search / thumbnail / download requests for the window shell.
    pending_gif_requests: Vec<GifShellRequest>,
    /// Available newer GitHub release shown in the inline banner under `io_bar`.
    available_update: Option<crate::app::update_check::AvailableUpdate>,
    /// Last release tag announced through the AccessKit live region.
    update_announced_tag: Option<String>,
    /// Whether the 3-step Wi-Fi phone camera pairing modal is open.
    pub wifi_modal_open: bool,
    /// Latest companion pairing/streaming state displayed by `wifi_setup_modal`.
    pub wifi_modal_state: Option<greencam_companion::CompanionSessionState>,
    /// Previous non-Wi-Fi camera id saved for `WifiModalAction::Cancel` revert.
    pub previous_camera_id: Option<String>,
    /// Queued user action from `wifi_setup_modal` drained by the window shell.
    pending_wifi_action: Option<wifi_modal::WifiModalAction>,
    /// Pending request to reopen the Wi-Fi setup modal from the viewport button.
    pending_reopen_wifi_setup: bool,
    /// Pending request to clear `Studio::first_frame` when switching cameras.
    pending_reset_first_frame: bool,
    /// Shows [`StrKey::WifiPortraitVcamFallback`] notice when a virtual camera rejects portrait.
    pub wifi_portrait_fallback_notice: bool,
}

impl Default for StudioShell {
    fn default() -> Self {
        Self::new()
    }
}

/// A1 (Task 14): the stable Id of the shell-owned live-region status node.
/// The node is visual-widget-free (no bounds, no geometry) — a stable Id
/// across frames and contexts is all the platform-output seam needs; a fresh
/// Id per frame would churn the tree and re-fire announcements.
pub(crate) fn status_node_id() -> egui::Id {
    egui::Id::new("greencam-shell-status")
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
            compact_split_drag: None,
            copied_until: None,
            status_text: None,
            add_failed_plugin: None,
            notice_until: None,
            undo_toast_name: None,
            undo_toast_until: None,
            prev_sink_state: None,
            settings_notified: false,
            settings_notice_until: None,
            browser_advisory: false,
            toast_focus_capture: None,
            close_requested: false,
            want_reprobe: false,
            capture_dims: (1920, 1080),
            output_live: false,
            sink_ids: Vec::new(),
            aggregator: DiagnosticsAggregator::new(),
            last_gate: None,
            start: std::time::Instant::now(),
            last_pass: None,
            last_layout: None,
            last_banner_height: 0.0,
            pending_window_lock: None,
            fit_explained_until: None,
            setup_notice: None,
            setup_notice_until: None,
            setup_modal: modals::SystemSetupModalState::default(),
            model_manager_modal: modals::ModelManagerModalState::default(),
            plugin_manager_modal: modals::PluginManagerModalState::default(),
            gif_search_modal: modals::GifSearchModalState::default(),
            pending_setup_password: None,
            want_setup_reprobe: false,
            pending_gif_requests: Vec::new(),
            available_update: None,
            update_announced_tag: None,
            wifi_modal_open: false,
            wifi_modal_state: None,
            previous_camera_id: None,
            pending_wifi_action: None,
            pending_reopen_wifi_setup: false,
            pending_reset_first_frame: false,
            wifi_portrait_fallback_notice: false,
        }
    }

    /// Drain a queued action from [`wifi_modal::wifi_setup_modal`].
    pub fn take_wifi_action(&mut self) -> Option<wifi_modal::WifiModalAction> {
        self.pending_wifi_action.take()
    }

    /// Drain a queued viewport request to reopen the Wi-Fi setup modal.
    pub fn take_reopen_wifi_setup(&mut self) -> bool {
        std::mem::take(&mut self.pending_reopen_wifi_setup)
    }

    /// Drain a queued request to clear the stale first-frame flag on camera switch.
    pub fn take_reset_first_frame(&mut self) -> bool {
        std::mem::take(&mut self.pending_reset_first_frame)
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

    /// Drain the one-shot window re-lock request (VL / Task 2): armed when
    /// the stats drawer toggles or the capture dims change. The windowed
    /// frontend combines it with the window's physical facts and requests
    /// the resize ONCE.
    pub fn take_window_lock(&mut self) -> Option<WindowFitRequest> {
        self.pending_window_lock.take()
    }

    /// The CURRENT shell chrome geometry as a window-fit request: rails per
    /// tier (never a tier switch) + I/O bar + measured banner + diagnostics
    /// bar/drawer + viewport toolbar, with the negotiated capture aspect.
    /// `None` before the first layout pass. VL (Task 2): extracted verbatim
    /// from the `FitWindowToPreview` intent (the guard is `self.last_layout?`)
    /// so the toolbar button and the re-lock triggers share one math.
    #[must_use]
    pub(crate) fn current_window_fit(&self, ctrl: &AppController) -> Option<WindowFitRequest> {
        let layout = self.last_layout?;
        let prefs = ctrl.prefs();
        let (left_w, right_w) = Self::rail_widths(prefs);
        let chrome_w_pts = match layout {
            ShellLayout::Wide | ShellLayout::Standard => left_w + right_w,
            ShellLayout::Compact => right_w,
            ShellLayout::Narrow => NARROW_GUTTER_WIDTH,
        };
        let diag_h = if prefs.diagnostics_open {
            diagnostics::drawer_height(self.diagnostics.log_view_open)
        } else {
            diagnostics::BAR_HEIGHT
        };
        let chrome_h_pts =
            IO_BAR_HEIGHT + self.last_banner_height + diag_h + viewport::VIEWPORT_TOOLBAR_HEIGHT;
        Some(WindowFitRequest {
            chrome_w_pts,
            chrome_h_pts,
            output_aspect_px: self.capture_dims,
        })
    }

    /// Arm the non-blocking "fit limited" explanation (UX-09 / Task 12, 4 s —
    /// same lifetime as [`Self::notice_until`]): the work-area clamp or the
    /// WM outcome made an exact fit impossible; center-fit (Task 10) remains
    /// the fallback. Routed through the notice slot of the Task 11 overlay.
    pub fn arm_window_fit_explained(&mut self) {
        self.fit_explained_until =
            Some(std::time::Instant::now() + std::time::Duration::from_secs(4));
    }

    /// Show a non-blocking toast reporting the system dependencies helper status.
    pub fn set_setup_notice(&mut self, message: String) {
        self.setup_notice = Some(message);
        self.setup_notice_until =
            Some(std::time::Instant::now() + std::time::Duration::from_secs(8));
    }

    /// Show (or clear) the inline update-available banner beneath the Top I/O Bar.
    pub fn set_available_update(
        &mut self,
        update: Option<crate::app::update_check::AvailableUpdate>,
    ) {
        self.available_update = update;
    }

    /// Open the guided System Dependencies Setup modal with a fresh diagnosis snapshot.
    pub fn open_system_setup(&mut self, report: greencam_io::SystemDepsReport) {
        self.setup_modal.open_with_report(report);
    }

    /// Refresh diagnosis inside the setup modal.
    pub fn update_system_setup_report(&mut self, report: greencam_io::SystemDepsReport) {
        self.setup_modal.update_report(report);
    }

    /// Mark an install run as started.
    pub fn begin_system_setup_run(&mut self) {
        self.setup_modal.begin_run();
    }

    /// Apply one streaming [`greencam_io::SetupEvent`] to the modal.
    pub fn apply_system_setup_event(&mut self, event: greencam_io::SetupEvent) {
        self.setup_modal.apply_event(event);
    }

    /// Drain a queued `StartSystemSetup` password request from the modal.
    pub fn take_setup_start(&mut self) -> Option<String> {
        self.pending_setup_password.take()
    }

    /// Drain a queued `ReprobeSystemSetup` request from the modal.
    pub fn take_setup_reprobe(&mut self) -> bool {
        std::mem::take(&mut self.want_setup_reprobe)
    }

    /// Drain queued GIPHY search/thumbnail/download requests for background workers.
    pub fn take_gif_requests(&mut self) -> Vec<GifShellRequest> {
        std::mem::take(&mut self.pending_gif_requests)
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
        // VL (window-lock, Task 2): a negotiated capture-dims change alters
        // the locked window's content aspect — arm ONE re-lock only when the
        // dims actually change; an unchanged run arms nothing. No arm for
        // rail drags: rail widths have no production drag widget.
        if self.capture_dims != data.capture_dims {
            self.capture_dims = data.capture_dims;
            self.pending_window_lock = self.current_window_fit(ctrl);
        }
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
        // UX-10 (Task 11): the transient toast texts are computed here and
        // feed BOTH the inline banner child and the bottom-right overlay —
        // the toasts themselves render out of the banner flow (overlay
        // block at the end of this pass), so their appearance and
        // dismissal never resize the viewport (Review Focus #2).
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
        // UX-09 (Task 12): the window-fit explanation rides the notice slot —
        // the same 4 s overlay, zero new chrome. It appears when the work-area
        // clamp or the WM outcome made an exact fit impossible; the preview
        // stays centered (Task 10 center-fit fallback).
        let notice_text = notice_text.or_else(|| {
            if self
                .fit_explained_until
                .is_some_and(|until| std::time::Instant::now() < until)
            {
                Some(strings.get(StrKey::WindowFitLimited).to_owned())
            } else {
                None
            }
        });
        let notice_text = notice_text.or_else(|| {
            if self
                .setup_notice_until
                .is_some_and(|until| std::time::Instant::now() < until)
            {
                self.setup_notice.clone()
            } else {
                None
            }
        });
        let notice_text = notice_text.or_else(|| {
            self.wifi_portrait_fallback_notice
                .then(|| strings.get(StrKey::WifiPortraitVcamFallback).to_owned())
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
            available_update: self.available_update.as_ref(),
            now_ms: data.now_ms,
        };
        let banner_height = {
            let mut banner_ui = ui.new_child(UiBuilder::new().max_rect(Rect::from_min_size(
                egui::pos2(screen.min.x, io_rect.max.y),
                Vec2::new(screen.width(), (screen.height() - IO_BAR_HEIGHT).max(0.0)),
            )));
            // Inline part only: remediation rows + GPU banner. The
            // transient toasts render in the overlay below, not here —
            // with nothing persistent active this child measures zero,
            // leaving no empty band (UX-10 acceptance).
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
        // UX-09 (Task 12): persist the tier + measured banner height so
        // `dispatch_intent` can compute the window-fit chrome without
        // re-measuring (the button only exists after a rendered pass).
        self.last_layout = Some(layout);
        self.last_banner_height = banner_height;

        // --- [5] Diagnostics bar / drawer (full width, bottom) ---
        let diag_open = ctrl.prefs().diagnostics_open;
        let requested_diag_height = if diag_open {
            diagnostics::drawer_height(diagnostics.log_view_open)
        } else {
            diagnostics::BAR_HEIGHT
        };
        let max_diag_height =
            (screen.height() - IO_BAR_HEIGHT - banner_height - 120.0).max(diagnostics::BAR_HEIGHT);
        let diag_height = requested_diag_height.min(max_diag_height);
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
            folded,
            mid,
            layout,
            pass,
            rails_open,
            &mut self.compact_split_drag,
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

        // Region-focus highlight (1 px ring: F6 / Cmd+digit feedback). The
        // ring rects come from the pass (UX-07: same geometry the renderer
        // laid out, not a hardcoded duplicate).
        Self::paint_region_focus(ui, pass, io_rect, banner_height, diag_rect, layout, *region);

        // --- Quit modal (top-modal layer; renders nothing when clean) ---
        if *close_requested {
            modals::quit_modal(ui, ctrl, strings, &mut pass.out);
        }
        // --- Guided AI Model Manager modal ---
        if self.model_manager_modal.open {
            modals::model_manager_modal(
                ui,
                vm,
                strings,
                ctrl,
                &mut self.model_manager_modal,
                &mut pass.out,
            );
        }
        // --- 3-tab Plugin Manager modal (always sync unread status & cache) ---
        self.plugin_manager_modal
            .sync_view(&ctx, &vm.plugin_manager, strings);
        if self.plugin_manager_modal.open {
            modals::plugin_manager_modal(
                ui,
                vm,
                strings,
                ctrl,
                manifests,
                &mut self.plugin_manager_modal,
                &mut pass.out,
            );
        }
        // --- GIPHY GIF Search modal ---
        if self.gif_search_modal.open {
            modals::gif_search_modal(ui, strings, &mut self.gif_search_modal, &mut pass.out);
        }
        // --- Guided system dependencies setup modal (drawn last so Doctor /
        // Install Dependencies stays on top when opened from Model/Plugin Manager) ---
        if self.setup_modal.open {
            modals::system_setup_modal(ui, strings, &mut self.setup_modal, &mut pass.out);
        }
        // --- 3-step Wi-Fi phone camera setup modal ---
        if self.wifi_modal_open {
            if let Some(state) = self.wifi_modal_state.as_ref() {
                let action = wifi_modal::wifi_setup_modal(ui, strings, state);
                if action != wifi_modal::WifiModalAction::None {
                    self.pending_wifi_action = Some(action);
                }
            }
        }

        // --- [6] Transient toast overlay (UX-10 / Task 11): bottom-right,
        // OUT of the banner flow — appearance and dismissal never resize
        // the viewport (Review Focus #2). Foreground order paints above
        // every pane; the anchor sits above the diagnostics strip. ---
        let toasts_active = *browser_advisory || undo_text.is_some() || notice_text.is_some();
        if toasts_active {
            // Task 4 pattern: remember what held focus when the overlay
            // appears; every dismissal path (expiry, Escape, Cross)
            // converges on the overlay going away, which restores it.
            if self.toast_focus_capture.is_none() {
                self.toast_focus_capture = ctx.memory(|m| m.focused());
            }
            egui::Area::new(egui::Id::new("greencam.toast_overlay"))
                .anchor(
                    egui::Align2::RIGHT_BOTTOM,
                    Vec2::new(
                        -crate::frontend::egui::theme::spacing::LG,
                        -(diag_height + crate::frontend::egui::theme::spacing::LG),
                    ),
                )
                .order(egui::Order::Foreground)
                .show(&ctx, |ui| {
                    host_banner::toast_overlay(ui, strings, &banner_ctx, &mut pass.out);
                });
        } else if let Some(focus) = self.toast_focus_capture.take() {
            ctx.memory_mut(|m| m.request_focus(focus));
        }

        // --- A1 (Task 14): the live-region status node — shell-owned
        // consumer of the layer panel's reorder announcement. Take-and-clear
        // (the T12 `take_reprobe` precedent); the text is RETAINED so churn
        // frames produce no change — the platform announces on name CHANGE
        // only, so "transitions only" is free and the per-second retry
        // countdown (which never writes the producer field) stays silent.
        // BOTH label and value are set: egui's Label text rides in value,
        // Linux/Windows announce on label change, macOS on value change. The
        // bare Id is rebuilt every frame (the tree rebuilds from scratch), so
        // the node persists across frames without churning. ---
        if let Some(text) = layer_stack.last_announcement.take() {
            self.status_text = Some(text);
        }
        if let Some((text, _assertive)) = self.plugin_manager_modal.take_announcement() {
            self.status_text = Some(text);
        }
        if let Some(update) = &self.available_update {
            if self.update_announced_tag.as_deref() != Some(update.tag.as_str()) {
                self.update_announced_tag = Some(update.tag.clone());
                self.status_text = Some(strings.update_available_announcement(&update.version));
            }
        }
        ctx.accesskit_node_builder(status_node_id(), |node| {
            node.set_role(egui::accesskit::Role::Status);
            // Polite: the only in-scope producer is the informational layer
            // reorder; Assertive arrives with the SinkState producers (§4.1
            // matrix) — recorded residual.
            node.set_live(egui::accesskit::Live::Polite);
            if let Some(text) = &self.status_text {
                node.set_label(text.as_str());
                node.set_value(text.as_str());
            }
        });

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
        folded: &FoldedDiagnostics,
        mid: Rect,
        layout: ShellLayout,
        pass: &mut ShellPass,
        rails_open: &mut bool,
        split_drag: &mut Option<f32>,
        mirror_output: bool,
        compare_hold: bool,
        stack: &mut layer_stack::LayerStackState,
        inspector_state: &mut inspector::InspectorState,
    ) {
        let prefs = ctrl.prefs();
        // UX-07: the ONE width source — the F6 ring reads the same rects the
        // renderer records into `pass` (no hardcoded duplicate).
        let (left_w, right_w) = Self::rail_widths(prefs);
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
                pass.viewport_pane_rect = Some(center);
                Self::render_layers(ui, ctrl, vm, strings, folded, left, stack, pass);
                Self::render_viewport(
                    ui,
                    ctrl,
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
                // (top) + Inspector (bottom); the viewport grows. UX-07: the
                // split is ratio-driven — live drag → persisted → content-
                // aware default — with a 28 px splitter band tiling the
                // column (never an overlay).
                let right = Rect::from_min_size(
                    egui::pos2(mid.max.x - right_w, mid.min.y),
                    Vec2::new(right_w, mid.height()),
                );
                let center = Rect::from_min_size(
                    mid.min,
                    Vec2::new((right.min.x - mid.min.x).max(0.0), mid.height()),
                );
                pass.viewport_pane_rect = Some(center);
                Self::render_viewport(
                    ui,
                    ctrl,
                    vm,
                    strings,
                    data,
                    mirror_preview,
                    mirror_output,
                    compare_hold,
                    center,
                    pass,
                );
                let avail = (right.height() - SPLIT_BAND_H).max(1.0);
                let default_ratio = (Self::layers_content_estimate(vm.layers.len()) / avail)
                    .clamp(SPLIT_RATIO_MIN, SPLIT_RATIO_MAX);
                let start_ratio = prefs
                    .compact_split_ratio
                    .unwrap_or(default_ratio)
                    .clamp(SPLIT_RATIO_MIN, SPLIT_RATIO_MAX);
                let live_ratio = split_drag.unwrap_or(start_ratio);
                let (layers_rect, band_rect, inspector_rect) =
                    Self::compact_split(right, live_ratio);
                Self::render_layers(ui, ctrl, vm, strings, folded, layers_rect, stack, pass);
                Self::render_split_band(
                    ui,
                    band_rect,
                    right.height(),
                    start_ratio,
                    split_drag,
                    strings,
                    pass,
                );
                Self::render_inspector(
                    ui,
                    ctrl,
                    vm,
                    strings,
                    inspector_rect,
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
                // UX-07 (Task 6 carryover): the viewport pane rect excludes
                // the 28 px gutter — the F6 ring lands here when the drawer
                // is closed (the old `rail_rect` returned `mid`, ringing the
                // gutter too).
                pass.viewport_pane_rect = Some(viewport_rect);
                Self::render_viewport(
                    ui,
                    ctrl,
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
                    // Opaque drawer surface + right-edge divider so the
                    // floating panes stay readable over the live preview, and
                    // consume clicks so empty drawer space never hits gizmos.
                    let drawer_painter = ui.painter_at(drawer);
                    drawer_painter.rect_filled(
                        drawer,
                        0.0,
                        crate::frontend::egui::theme::BG_CHROME,
                    );
                    drawer_painter.line_segment(
                        [egui::pos2(drawer.max.x, drawer.min.y), drawer.max],
                        egui::Stroke::new(1.0, crate::frontend::egui::theme::BORDER_SUBTLE),
                    );
                    let _ = ui.interact(
                        drawer,
                        egui::Id::new("greencam.narrow_drawer.bg"),
                        egui::Sense::click(),
                    );
                    // UX-07: TWO independent stacked scroll panes (content-
                    // aware split, no splitter widget in the drawer).
                    let layers_h = Self::layers_content_estimate(vm.layers.len()).clamp(
                        DRAWER_MIN_PANE_H,
                        (drawer.height() - DRAWER_MIN_PANE_H).max(DRAWER_MIN_PANE_H),
                    );
                    let layers_rect =
                        Rect::from_min_size(drawer.min, Vec2::new(drawer.width(), layers_h));
                    let inspector_rect = Rect::from_min_size(
                        egui::pos2(drawer.min.x, drawer.min.y + layers_h),
                        Vec2::new(drawer.width(), (drawer.height() - layers_h).max(1.0)),
                    );
                    pass.layer_pane_rect = Some(layers_rect);
                    pass.inspector_pane_rect = Some(inspector_rect);
                    let mut layers_ui = ui.new_child(UiBuilder::new().max_rect(layers_rect));
                    let layers_out = egui::ScrollArea::vertical()
                        .id_salt(LAYERS_SCROLL_SALT)
                        .auto_shrink([false, false])
                        .show(&mut layers_ui, |content| {
                            Self::layers_content(content, ctrl, vm, strings, folded, stack, pass);
                        });
                    pass.layers_scroll_offset = layers_out.state.offset.y;
                    let mut inspector_ui = ui.new_child(UiBuilder::new().max_rect(inspector_rect));
                    let inspector_out = egui::ScrollArea::vertical()
                        .id_salt(INSP_SCROLL_SALT)
                        .auto_shrink([false, false])
                        .show(&mut inspector_ui, |content| {
                            Self::inspector_content(
                                content,
                                ctrl,
                                vm,
                                strings,
                                inspector_state,
                                pass,
                            );
                        });
                    pass.inspector_scroll_offset = inspector_out.state.offset.y;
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
        folded: &FoldedDiagnostics,
        rect: Rect,
        stack: &mut layer_stack::LayerStackState,
        pass: &mut ShellPass,
    ) {
        // UX-07: record the pane rect for the F6 ring; scroll the content
        // independently of the sibling pane (auto-shrink off so the pane
        // tiles its rect exactly — clipped content scrolls, never panics).
        pass.layer_pane_rect = Some(rect);
        let mut rail = ui.new_child(UiBuilder::new().max_rect(rect));
        let out = egui::ScrollArea::vertical()
            .id_salt(LAYERS_SCROLL_SALT)
            .auto_shrink([false, false])
            .show(&mut rail, |content| {
                Self::layers_content(content, ctrl, vm, strings, folded, stack, pass);
            });
        pass.layers_scroll_offset = out.state.offset.y;
    }

    #[allow(clippy::too_many_arguments)]
    fn layers_content(
        ui: &mut egui::Ui,
        ctrl: &AppController,
        vm: &UiViewModel,
        strings: &StringTable,
        folded: &FoldedDiagnostics,
        stack: &mut layer_stack::LayerStackState,
        pass: &mut ShellPass,
    ) {
        // UX-05: the invisible frame carries the 8 px outer rail padding
        // inside the scroll content (no fill, no stroke — not a card).
        egui::Frame::new()
            .inner_margin(RAIL_PADDING)
            .show(ui, |ui| {
                layer_stack::render(
                    ui,
                    vm,
                    strings,
                    ctrl,
                    folded,
                    stack,
                    &mut pass.layer_commands,
                    &mut pass.layer_actions,
                );
            });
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
        // UX-07: independent vertical scrolling for the Inspector pane.
        pass.inspector_pane_rect = Some(rect);
        let mut rail = ui.new_child(UiBuilder::new().max_rect(rect));
        let out = egui::ScrollArea::vertical()
            .id_salt(INSP_SCROLL_SALT)
            .auto_shrink([false, false])
            .show(&mut rail, |content| {
                Self::inspector_content(content, ctrl, vm, strings, state, pass);
            });
        pass.inspector_scroll_offset = out.state.offset.y;
    }

    /// UX-07: persisted rail widths clamped to the ui-ux tier bounds — the
    /// ONE source both `render_middle` and the recorded pane rects use.
    fn rail_widths(prefs: &crate::app::persistence::DeviceViewPrefs) -> (f32, f32) {
        let left = prefs.rail_widths[0].clamp(240, 360) as f32;
        let right = prefs.rail_widths[1].clamp(260, 400) as f32;
        (left, right)
    }

    /// UX-07: content-aware estimate of the Layers rail's natural rendered
    /// height (calibration in the constants block; measured headless at
    /// 300 px rail width, scale 1.0).
    fn layers_content_estimate(layer_count: usize) -> f32 {
        if layer_count == 0 {
            LAYERS_EMPTY_H
        } else {
            LAYERS_CHROME_H + LAYER_ROW_H * layer_count as f32
        }
    }

    /// UX-07: exact-tiling compact split — Layers | 28 px band | Inspector
    /// tile the column with no gaps or overlaps; the Inspector takes the
    /// remainder, so the tiling is exact for any ratio.
    fn compact_split(col: Rect, ratio: f32) -> (Rect, Rect, Rect) {
        let ratio = ratio.clamp(SPLIT_RATIO_MIN, SPLIT_RATIO_MAX);
        let avail = (col.height() - SPLIT_BAND_H).max(1.0);
        let layers_h = (avail * ratio).max(1.0);
        let layers = Rect::from_min_size(col.min, Vec2::new(col.width(), layers_h));
        let band = Rect::from_min_size(
            egui::pos2(col.min.x, layers.max.y),
            Vec2::new(col.width(), SPLIT_BAND_H),
        );
        let inspector = Rect::from_min_size(
            egui::pos2(col.min.x, band.max.y),
            Vec2::new(col.width(), (col.max.y - band.max.y).max(1.0)),
        );
        (layers, band, inspector)
    }

    /// UX-07: the compact splitter band — a 28 px LAYOUT band (tiles the
    /// column, never an overlay), hairline + centered grip, frozen
    /// `A11yResize` tooltip + AccessKit name (the gizmo-handle pattern).
    /// Dragging accumulates `drag_delta` into the live ratio; a stopped drag
    /// asks dispatch to persist it (off-cadence, never dirty).
    fn render_split_band(
        ui: &egui::Ui,
        band: Rect,
        col_height: f32,
        start_ratio: f32,
        split_drag: &mut Option<f32>,
        strings: &StringTable,
        pass: &mut ShellPass,
    ) {
        pass.compact_split_band_rect = Some(band);
        let response = ui.interact(
            band,
            egui::Id::new("ux07.compact_splitter"),
            egui::Sense::drag(),
        );
        {
            let painter = ui.painter();
            let mid_y = band.center().y;
            painter.line_segment(
                [egui::pos2(band.min.x, mid_y), egui::pos2(band.max.x, mid_y)],
                egui::Stroke::new(1.0, crate::frontend::egui::theme::BORDER_SUBTLE),
            );
            let grip =
                Rect::from_center_size(egui::pos2(band.center().x, mid_y), Vec2::new(24.0, 4.0));
            painter.rect_filled(grip, 2.0, crate::frontend::egui::theme::BG_SURFACE_HOVER);
        }
        let resize_name = strings.get(StrKey::A11yResize);
        let response = response.on_hover_text(resize_name);
        let enabled = response.enabled();
        response.widget_info(|| egui::WidgetInfo {
            typ: egui::WidgetType::Other,
            enabled,
            label: Some(resize_name.to_owned()),
            current_text_value: None,
            prev_text_value: None,
            selected: None,
            value: None,
            text_selection: None,
            hint_text: None,
        });
        if response.dragged() {
            let base = split_drag.unwrap_or(start_ratio);
            *split_drag = Some(
                (base + response.drag_delta().y / col_height.max(1.0))
                    .clamp(SPLIT_RATIO_MIN, SPLIT_RATIO_MAX),
            );
        }
        if response.drag_stopped() {
            if let Some(ratio) = *split_drag {
                pass.compact_split_persist = Some(ratio);
            }
        }
    }

    fn inspector_content(
        ui: &mut egui::Ui,
        ctrl: &AppController,
        vm: &UiViewModel,
        strings: &StringTable,
        state: &mut inspector::InspectorState,
        pass: &mut ShellPass,
    ) {
        // UX-05: the invisible frame carries the 8 px outer rail padding
        // inside the scroll content (no fill, no stroke — not a card).
        egui::Frame::new()
            .inner_margin(RAIL_PADDING)
            .show(ui, |ui| {
                inspector::render(
                    ui,
                    vm,
                    strings,
                    ctrl,
                    state,
                    &mut pass.inspector_commands,
                    &mut pass.inspector_actions,
                );
            });
    }

    #[allow(clippy::too_many_arguments)]
    fn render_viewport(
        ui: &mut egui::Ui,
        ctrl: &AppController,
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
        let is_wifi_camera =
            ctrl.prefs().camera_id.as_deref() == Some(greencam_companion::WIFI_CAMERA_DEVICE_ID);
        let source = match data.preview {
            Some(preview) => viewport::ViewportSource::Live(preview),
            None if is_wifi_camera => viewport::ViewportSource::WaitingForPhone,
            None if data.camera_selected => viewport::ViewportSource::Connecting,
            None => viewport::ViewportSource::NoCamera,
        };
        let ctx = viewport::ViewportCtx {
            source: &source,
            mirror_preview,
            mirror_output,
            compare_hold,
            cadence: data.cadence,
            output_orientation: ctrl.output_orientation(),
            output_resolution: ctrl.prefs().output_resolution,
        };
        let out = viewport::viewport(&mut vp, strings, vm, &ctx, &mut pass.out);
        pass.video_well = out.video_well;
        pass.viewport_stage_rect = Some(out.stage);
        if out.reopen_wifi_setup {
            pass.reopen_wifi_setup = true;
        }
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

    /// UX-07: the region-focus ring, derived from the rects `render_middle`
    /// recorded into `pass` this frame — the ring lands on the REAL pane rect
    /// at every tier/scale (persisted widths, live split ratio, narrow gutter
    /// exclusion). The painted rect is recorded for headless tests.
    #[allow(clippy::too_many_arguments)]
    fn paint_region_focus(
        ui: &egui::Ui,
        pass: &mut ShellPass,
        io_rect: Rect,
        banner_height: f32,
        diag_rect: Rect,
        layout: ShellLayout,
        region: StudioRegion,
    ) {
        let stroke = egui::Stroke::new(1.0, crate::frontend::egui::theme::FOCUS_RING);
        let ring = match region {
            StudioRegion::IoBar => Some(Rect::from_min_size(
                io_rect.min,
                Vec2::new(io_rect.width(), io_rect.height() + banner_height),
            )),
            StudioRegion::Diagnostics => Some(diag_rect),
            StudioRegion::Layers | StudioRegion::Inspector | StudioRegion::Viewport => {
                let pane = match region {
                    StudioRegion::Layers => pass.layer_pane_rect,
                    StudioRegion::Inspector => pass.inspector_pane_rect,
                    _ => pass.viewport_pane_rect,
                };
                // UX-07 (Task 6 carryover): the narrow tier's collapsed state
                // has no rail rects — the ring lands on the viewport rect,
                // which excludes the 28 px gutter (the old `rail_rect`
                // returned `mid`, ringing the gutter too).
                let narrow_collapsed =
                    layout == ShellLayout::Narrow && pass.narrow_drawer_rect.is_none();
                pane.or(if narrow_collapsed {
                    pass.viewport_pane_rect
                } else {
                    None
                })
            }
        };
        if let Some(rect) = ring {
            let (draw_rect, radius) = if region == StudioRegion::Viewport {
                (
                    rect.shrink(viewport::VIEWPORT_CONTAINER_MARGIN),
                    viewport::VIEWPORT_CORNER_RADIUS,
                )
            } else {
                (rect, 0.0)
            };
            ui.painter()
                .rect_stroke(draw_rect, radius, stroke, egui::StrokeKind::Inside);
            pass.focus_ring_rect = Some(rect);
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
        if (self.close_requested && ctrl.is_dirty()) || self.plugin_manager_modal.open {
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
                // UX-10 (Task 11): Escape also dismisses the transient
                // toast overlay — the advisory goes through the frozen
                // intent so `browser_advisory_seen` persists like the
                // painted Cross button (the other toasts lapse in
                // `dismiss_popovers`, and the overlay's focus capture is
                // restored on this same pass).
                if self.browser_advisory {
                    self.browser_advisory = false;
                    pass.out.intent(PanelIntent::DismissBrowserAdvisory);
                }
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
        self.layer_stack.context_menu_row = None;
        self.layer_stack.look_edit = None;
        self.layer_stack.pending_look_delete = None;
        self.compare_hold = false;
        // UX-10 (Task 11): Escape also lapses the transient toast overlay
        // (the browser advisory dismisses separately through the frozen
        // intent so its seen flag persists).
        self.undo_toast_name = None;
        self.undo_toast_until = None;
        self.add_failed_plugin = None;
        self.notice_until = None;
        self.settings_notice_until = None;
        self.setup_notice = None;
        self.setup_notice_until = None;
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
        // UX-07: a stopped compact-splitter drag persists the ratio
        // off-cadence (device prefs are never dirty-tracked) and clears the
        // live drag override so the next frame reads the persisted value.
        if let Some(ratio) = std::mem::take(&mut pass.compact_split_persist) {
            let mut prefs = ctrl.prefs().clone();
            prefs.compact_split_ratio = Some(ratio);
            let _ = ctrl.apply_device_prefs(prefs);
            self.compact_split_drag = None;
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
        if std::mem::take(&mut pass.reopen_wifi_setup) {
            self.wifi_modal_open = true;
            self.pending_reopen_wifi_setup = true;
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
                let prev_camera_id = ctrl.prefs().camera_id.clone();
                let was_wifi =
                    prev_camera_id.as_deref() == Some(greencam_companion::WIFI_CAMERA_DEVICE_ID);
                let is_wifi = id.as_deref() == Some(greencam_companion::WIFI_CAMERA_DEVICE_ID);
                if is_wifi && !was_wifi {
                    self.previous_camera_id = prev_camera_id;
                    self.wifi_modal_open = true;
                    self.wifi_portrait_fallback_notice = false;
                    self.pending_reset_first_frame = true;
                } else if !is_wifi && was_wifi {
                    self.wifi_modal_open = false;
                    self.wifi_modal_state = None;
                    self.previous_camera_id = None;
                    self.wifi_portrait_fallback_notice = false;
                    self.pending_reset_first_frame = true;
                    ctrl.set_output_orientation(OutputOrientation::Landscape);
                }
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
                if ctrl.preview_window_live() {
                    // Popup mode is not a real output sink. Close it before
                    // starting a selected real virtual camera; selecting
                    // Preview only closes the popup and sends no fake Stop.
                    ctrl.set_preview_window_live(false);
                    effects.push(AppEffect::ClosePreviewWindow);
                    if let Some(sink_id) = id
                        .as_deref()
                        .filter(|id| *id != greencam_io::host::PREVIEW_SINK_ID)
                    {
                        effects.push(AppEffect::SendOutputCmd(OutputCmd::Start {
                            sink_id: sink_id.to_owned(),
                            layout: Self::output_preset_layout(
                                ctrl.prefs().output_resolution,
                                ctrl.output_orientation(),
                            ),
                        }));
                    }
                } else if self.output_live {
                    // Finding 17: a sink change while a virtual camera is live
                    // reconfigures the REAL output — never just the preference.
                    // Preview (or no sink) tears down; a virtual camera re-Starts
                    // on its OutputPreset geometry.
                    match id.as_deref() {
                        Some(sink_id) if sink_id != greencam_io::host::PREVIEW_SINK_ID => {
                            effects.push(AppEffect::SendOutputCmd(OutputCmd::Start {
                                sink_id: sink_id.to_owned(),
                                layout: Self::output_preset_layout(
                                    ctrl.prefs().output_resolution,
                                    ctrl.output_orientation(),
                                ),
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
                        layout: Self::output_preset_layout(height, ctrl.output_orientation()),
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
                if self.preview_window_output(ctrl) {
                    // M10 popup mode is presentation only: no output command,
                    // no persisted sink switch, and no real activation pending.
                    effects.push(AppEffect::OpenPreviewWindow);
                    ctrl.set_preview_window_live(true);
                } else {
                    // Switch Preview-only selection to the first virtual-camera
                    // sink and start it (ui-ux §4.1).
                    let vcam = self
                        .sink_ids
                        .iter()
                        .find(|id| id.as_str() != greencam_io::host::PREVIEW_SINK_ID)
                        .cloned();
                    let sink_id =
                        vcam.unwrap_or_else(|| greencam_io::host::PREVIEW_SINK_ID.to_owned());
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
                        layout: Self::output_preset_layout(resolution, ctrl.output_orientation()),
                    }));
                    // M5 UX remediation Task 2 (UX-01): note the activation request
                    // so the CTA shows the transient "Starting…" until the sink is
                    // confirmed live (cleared in the controller's status poll).
                    ctrl.note_activation_requested();
                }
            }
            PanelIntent::CtaStop => {
                if ctrl.preview_window_live() {
                    ctrl.set_preview_window_live(false);
                    effects.push(AppEffect::ClosePreviewWindow);
                } else {
                    effects.push(AppEffect::SendOutputCmd(OutputCmd::Stop));
                }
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
                effects.push(AppEffect::LaunchVcamSetupHelper);
            }
            PanelIntent::StartSystemSetup { password } => {
                self.pending_setup_password = Some(password);
            }
            PanelIntent::ReprobeSystemSetup => {
                self.want_setup_reprobe = true;
            }
            PanelIntent::CloseSystemSetup => {
                self.setup_modal.close();
            }
            PanelIntent::OpenModelManager(id) => {
                self.model_manager_modal.open_for(id);
            }
            PanelIntent::CloseModelManager => {
                self.model_manager_modal.close();
            }
            PanelIntent::OpenPluginManager(tab) => {
                self.plugin_manager_modal.open_on(tab);
            }
            PanelIntent::ClosePluginManager => {
                self.plugin_manager_modal.close();
            }
            PanelIntent::AddPluginLayer(plugin_id) => {
                self.dispatch_layer_action(
                    ctrl,
                    layer_stack::LayerStackAction::AddLayer { plugin_id },
                    effects,
                );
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
            PanelIntent::OpenExternalUrl(url) => {
                effects.push(AppEffect::OpenExternalUrl(url));
            }
            PanelIntent::DismissUpdateBanner(tag) => {
                self.available_update = None;
                let mut prefs = ctrl.prefs().clone();
                prefs.dismissed_update_tag = Some(tag);
                let _ = ctrl.apply_device_prefs(prefs);
            }
            PanelIntent::SetViewportGuides(guides) => {
                self.viewport_guides = guides;
            }
            PanelIntent::SetCompareHold(hold) => {
                self.compare_hold = hold;
            }
            PanelIntent::CloseGifSearch => {
                self.gif_search_modal.close();
            }
            PanelIntent::SubmitGifSearch { query, kind, page } => {
                let generation = if page == 0 {
                    self.gif_search_modal.begin_search(query.clone(), kind)
                } else {
                    self.gif_search_modal.begin_load_more()
                };
                self.pending_gif_requests.push(GifShellRequest::Search {
                    generation,
                    query,
                    kind,
                    page,
                });
            }
            PanelIntent::RequestGifThumbnail {
                id,
                preview_url,
                fallback_url,
            } => {
                self.pending_gif_requests
                    .push(GifShellRequest::FetchThumbnail {
                        id,
                        preview_url,
                        fallback_url,
                    });
            }
            PanelIntent::SelectGif {
                instance_id,
                param_name,
                item,
            } => {
                self.gif_search_modal.begin_download(&item.id);
                self.pending_gif_requests
                    .push(GifShellRequest::DownloadAndSelect {
                        instance_id,
                        param_name,
                        item,
                    });
            }
            PanelIntent::RefreshDownloadedGifs => {
                self.pending_gif_requests
                    .push(GifShellRequest::ListDownloaded);
            }
            PanelIntent::RequestLocalGifThumbnail { id, path } => {
                self.pending_gif_requests
                    .push(GifShellRequest::LoadLocalThumbnail { id, path });
            }
            PanelIntent::SelectDownloadedGif {
                instance_id,
                param_name,
                path,
            } => {
                self.pending_gif_requests
                    .push(GifShellRequest::SelectDownloaded {
                        instance_id,
                        param_name,
                        path,
                    });
            }
            PanelIntent::DeleteDownloadedGifs(ids) => {
                self.pending_gif_requests
                    .push(GifShellRequest::DeleteDownloaded(ids));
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
            layer_stack::LayerStackAction::AddBuiltinPersonCutout => {
                let _ = ctrl.instantiate_builtin_person_cutout();
            }
            layer_stack::LayerStackAction::AddBuiltinBackgroundBlur => {
                let _ = ctrl.instantiate_builtin_background_blur();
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
            layer_stack::LayerStackAction::OpenPluginManager => {
                self.plugin_manager_modal
                    .open_on(Some(PluginManagerTab::Installed));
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
            inspector::InspectorAction::SetMatteSmooth(smooth) => {
                ctrl.set_matte_smooth(smooth);
            }
            inspector::InspectorAction::ApplyDevicePrefs(prefs) => {
                let _ = ctrl.apply_device_prefs(*prefs);
            }
            inspector::InspectorAction::ChooseRvmFolder => {
                effects.push(AppEffect::OpenRvmDirPicker);
            }
            inspector::InspectorAction::OpenModelManager(id) => {
                self.model_manager_modal.open_for(id);
            }
            inspector::InspectorAction::OpenGifSearch {
                instance_id,
                param_name,
            } => {
                self.gif_search_modal.open_for(instance_id, param_name);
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
                // VL (window-lock, Task 2): the drawer changes the vertical
                // chrome — arm ONE re-lock AFTER `apply_device_prefs` so the
                // geometry reads the NEW drawer state. No arm for the compact
                // split: that splitter is vertical, never horizontal chrome.
                self.pending_window_lock = self.current_window_fit(ctrl);
            }
            diagnostics::DiagnosticsAction::OpenPluginManager => {
                self.plugin_manager_modal
                    .open_on(Some(PluginManagerTab::Installed));
            }
            diagnostics::DiagnosticsAction::SetLogEnabled { enabled } => {
                self.diagnostics.log_view_open = enabled;
                greencam_core::logging::set_enabled(enabled);
                greencam_ai::ep::sync_ort_log_level();
                self.pending_window_lock = self.current_window_fit(ctrl);
            }
            diagnostics::DiagnosticsAction::SetLogLevel { level, enabled } => {
                greencam_core::logging::set_level_enabled(level, enabled);
                greencam_ai::ep::sync_ort_log_level();
            }
            diagnostics::DiagnosticsAction::SetLogChannel { channel, enabled } => {
                greencam_core::logging::set_channel_enabled(channel, enabled);
                if channel == greencam_core::LogChannel::Ort {
                    greencam_ai::ep::sync_ort_log_level();
                }
            }
            diagnostics::DiagnosticsAction::ClearLogs => {
                greencam_core::logging::clear();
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
    pub(crate) fn output_preset_layout(height: u32, orientation: OutputOrientation) -> FrameLayout {
        let (width, out_height) = match height {
            360 => OutputPreset::P360,
            720 => OutputPreset::P720,
            _ => OutputPreset::P1080,
        }
        .dimensions_for(orientation);
        let format = greencam_io::host::default_output_format();
        let stride_bytes = match format {
            FrameFormat::Nv12 => width,
            _ => width.saturating_mul(2), // YUYV: 2 bytes/px
        };
        FrameLayout {
            width,
            height: out_height,
            stride_bytes,
            format,
        }
    }

    /// The host enumerator currently lists Preview plus real virtual-camera
    /// sinks, so a non-preview ID is the shell's `has_vcam_sink` signal.
    fn preview_window_output(&self, ctrl: &AppController) -> bool {
        let has_vcam_sink = self
            .sink_ids
            .iter()
            .any(|id| id.as_str() != greencam_io::host::PREVIEW_SINK_ID);
        uses_preview_window_output(ctrl.platform(), has_vcam_sink)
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
    use crate::app::controller::Cta;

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

    /// UX-09 (Task 10) acceptance: in the REAL shell layout the fitted output
    /// rect centers inside the painted stage — the opposing letterbox areas
    /// balance within 1 physical pixel (T6 pattern: pt = phys ÷ scale) — and
    /// the well keeps the source aspect and stays inside the stage, across the
    /// acceptance size × scale matrix. Source aspect: the 16:9 fallback (no
    /// preview in `shell_data`).
    #[test]
    fn ux10_shell_centers_the_well_in_the_painted_stage() {
        for (width, height) in testutil::SIZES {
            for scale in testutil::SCALES {
                let (_dir, mut ctrl, _shared) = testutil::controller(SinkState::Ready);
                let vm = ctrl.build_view_model(0);
                let data = shell_data();
                let ctx = egui::Context::default();
                crate::frontend::egui::theme::apply(&ctx);
                let mut shell = StudioShell::new();
                let mut pass = ShellPass::default();
                let _ = testutil::headless_root(&ctx, width, height, scale, Vec::new(), |ui| {
                    shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &[], &mut pass);
                });
                let note = format!("{width}×{height} @ {scale}");
                let stage = pass
                    .viewport_stage_rect
                    .unwrap_or_else(|| panic!("the stage rect is recorded at {note}"));
                let well = pass
                    .video_well
                    .unwrap_or_else(|| panic!("the well rect at {note}"));
                assert!(
                    stage.contains_rect(well),
                    "the well {well:?} stays inside the stage {stage:?} at {note}"
                );
                let aspect = well.width() / well.height();
                assert!(
                    (aspect - 16.0 / 9.0).abs() < 0.01,
                    "the well keeps the 16:9 source aspect ({aspect:.4}) at {note}"
                );
                let dx = ((well.min.x - stage.min.x) - (stage.max.x - well.max.x)).abs();
                let dy = ((well.min.y - stage.min.y) - (stage.max.y - well.max.y)).abs();
                assert!(
                    dx * scale <= 1.0 && dy * scale <= 1.0,
                    "opposing letterbox areas balance within 1 physical px \
                     (dx={dx:.3} pt, dy={dy:.3} pt @ scale {scale}) at {note}"
                );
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

    #[test]
    fn output_preset_layout_respects_orientation() {
        let landscape = StudioShell::output_preset_layout(720, OutputOrientation::Landscape);
        assert_eq!((landscape.width, landscape.height), (1280, 720));
        let portrait = StudioShell::output_preset_layout(720, OutputOrientation::Portrait);
        assert_eq!((portrait.width, portrait.height), (720, 1280));
        let p1080 = StudioShell::output_preset_layout(1080, OutputOrientation::Portrait);
        assert_eq!((p1080.width, p1080.height), (1080, 1920));
    }

    /// VL (window-lock, Task 2): toggling the stats drawer changes the
    /// vertical chrome — each toggle arms exactly ONE window re-lock that
    /// reads the NEW drawer state (the arm runs AFTER `apply_device_prefs`):
    /// open adds the stats pane height, close restores BAR_HEIGHT. The
    /// request drains once — stale geometry never applies.
    #[test]
    fn vl_t2_stats_drawer_toggle_arms_window_relock() {
        let (_dir, mut ctrl, _shared) = testutil::controller(SinkState::Ready);
        let mut prefs = ctrl.prefs().clone();
        prefs.rail_widths = [300, 350];
        let _ = ctrl.apply_device_prefs(prefs);
        let mut shell = StudioShell::new();
        shell.last_layout = Some(ShellLayout::Wide);
        shell.last_banner_height = 0.0;
        let base = IO_BAR_HEIGHT + viewport::VIEWPORT_TOOLBAR_HEIGHT;

        let mut effects = Vec::new();
        shell.dispatch_diag_action(
            &mut ctrl,
            diagnostics::DiagnosticsAction::SetDrawerOpen { open: true },
            &mut effects,
        );
        assert!(
            effects.is_empty(),
            "drawer toggle emits no effects: {effects:?}"
        );
        assert!(
            ctrl.prefs().diagnostics_open,
            "the new drawer state is applied"
        );
        let req = shell
            .take_window_lock()
            .expect("opening the stats drawer arms a re-lock");
        assert_eq!(
            req.chrome_h_pts,
            base + diagnostics::DRAWER_HEIGHT,
            "open adds the stats pane height"
        );
        assert_eq!(
            req.chrome_w_pts,
            300.0 + 350.0,
            "Wide tier keeps both rails"
        );
        assert_eq!(req.output_aspect_px, (1920, 1080), "aspect = capture dims");
        assert!(
            shell.take_window_lock().is_none(),
            "the re-lock request drains exactly once"
        );

        shell.dispatch_diag_action(
            &mut ctrl,
            diagnostics::DiagnosticsAction::SetDrawerOpen { open: false },
            &mut effects,
        );
        assert!(
            !ctrl.prefs().diagnostics_open,
            "the close is applied before the arm reads it"
        );
        let req = shell
            .take_window_lock()
            .expect("closing the stats drawer arms a re-lock");
        assert_eq!(
            req.chrome_h_pts,
            base + diagnostics::BAR_HEIGHT,
            "close restores the bar height — stale drawer geometry never applies"
        );
        assert!(shell.take_window_lock().is_none());
    }

    /// VL (window-lock, Task 2): a negotiated capture-dims change through a
    /// shell run ((1280,720) → (1920,1080)) arms ONE pending re-lock carrying
    /// the new aspect; an unchanged dims run arms nothing.
    #[test]
    fn vl_t2_capture_dims_change_arms_relock_through_run() {
        let (_dir, mut ctrl, _shared) = testutil::controller(SinkState::Ready);
        let mut shell = StudioShell::new();
        shell.capture_dims = (1280, 720);
        shell.last_layout = Some(ShellLayout::Wide);
        let vm = ctrl.build_view_model(0);
        let mut data = shell_data();
        data.capture_dims = (1920, 1080);
        let mut pass = ShellPass::default();
        let ctx = egui::Context::default();
        crate::frontend::egui::theme::apply(&ctx);
        let _ = testutil::headless_root(&ctx, 1600.0, 900.0, 1.0, Vec::new(), |ui| {
            shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &[], &mut pass);
        });
        let req = shell
            .take_window_lock()
            .expect("the capture-dims change arms a re-lock");
        assert_eq!(
            req.output_aspect_px,
            (1920, 1080),
            "the lock carries the new aspect"
        );

        // An unchanged dims run arms nothing.
        let _ = testutil::headless_root(&ctx, 1600.0, 900.0, 1.0, Vec::new(), |ui| {
            shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &[], &mut pass);
        });
        assert!(
            shell.take_window_lock().is_none(),
            "an unchanged dims run arms nothing"
        );
    }

    /// VL (window-lock, Task 2): `current_window_fit` computes the chrome per
    /// tier — Wide/Standard both rails, Compact the right rail, Narrow the
    /// 28 px gutter — and yields `None` before the first layout pass.
    #[test]
    fn vl_t2_current_window_fit_tier_parity_with_button() {
        let (_dir, mut ctrl, _shared) = testutil::controller(SinkState::Ready);
        let mut prefs = ctrl.prefs().clone();
        prefs.rail_widths = [300, 350];
        let _ = ctrl.apply_device_prefs(prefs);
        let (left, right) = (300.0, 350.0);

        let mut shell = StudioShell::new();
        assert!(
            shell.current_window_fit(&ctrl).is_none(),
            "no layout measured yet — no geometry"
        );

        for (tier, expected_w) in [
            (ShellLayout::Wide, left + right),
            (ShellLayout::Standard, left + right),
            (ShellLayout::Compact, right),
            (ShellLayout::Narrow, NARROW_GUTTER_WIDTH),
        ] {
            shell.last_layout = Some(tier);
            shell.last_banner_height = 12.0;
            let fit = shell
                .current_window_fit(&ctrl)
                .expect("measured layout yields geometry");
            assert_eq!(fit.chrome_w_pts, expected_w, "{tier:?} tier chrome width");
            assert_eq!(
                fit.chrome_h_pts,
                IO_BAR_HEIGHT + 12.0 + diagnostics::BAR_HEIGHT + viewport::VIEWPORT_TOOLBAR_HEIGHT,
                "{tier:?} tier chrome height (closed drawer)"
            );
            assert_eq!(fit.output_aspect_px, (1920, 1080));
        }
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
        let open_frame = testutil::headless_in(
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
        let has_drawer_bg = open_frame.shapes.iter().any(|s| match &s.shape {
            egui::Shape::Rect(r) => {
                r.rect == drawer && r.fill == crate::frontend::egui::theme::BG_CHROME
            }
            _ => false,
        });
        assert!(
            has_drawer_bg,
            "the floating drawer must paint an opaque BG_CHROME background"
        );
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

    #[test]
    fn preview_window_start_stop_and_close_never_publish_a_sink() {
        let (_dir, mut ctrl, _shared) =
            testutil::controller_for_platform(SinkState::Ready, HostPlatform::MacOs);
        let mut shell = StudioShell::new();
        shell.sink_ids = vec![greencam_io::host::PREVIEW_SINK_ID.to_owned()];

        let mut effects = Vec::new();
        shell.dispatch_intent(&mut ctrl, PanelIntent::CtaStart, &mut effects);
        assert!(matches!(effects.as_slice(), [AppEffect::OpenPreviewWindow]));
        assert!(ctrl.preview_window_live());
        assert_eq!(ctrl.cta(), Cta::Stop);
        assert!(ctrl.active_sink().is_none());

        effects.clear();
        shell.dispatch_intent(&mut ctrl, PanelIntent::CtaStop, &mut effects);
        assert!(matches!(
            effects.as_slice(),
            [AppEffect::ClosePreviewWindow]
        ));
        assert!(!ctrl.preview_window_live());
        assert_eq!(ctrl.cta(), Cta::Start);
        assert!(ctrl.active_sink().is_none());

        // A popup Close follows the same state-only transition; Task 4 will
        // connect the OS close event to this shell setter and effect.
        ctrl.set_preview_window_live(true);
        ctrl.set_preview_window_live(false);
        assert_eq!(ctrl.cta(), Cta::Start);
        assert!(ctrl.active_sink().is_none());
    }

    #[test]
    fn preview_window_activation_yields_to_real_vcam_and_other_platforms() {
        for platform in [HostPlatform::Linux, HostPlatform::Windows] {
            let (_dir, mut ctrl, _shared) =
                testutil::controller_for_platform(SinkState::Ready, platform);
            let mut shell = StudioShell::new();
            let mut effects = Vec::new();
            shell.dispatch_intent(&mut ctrl, PanelIntent::CtaStart, &mut effects);
            assert!(
                matches!(
                    effects.as_slice(),
                    [AppEffect::SendOutputCmd(OutputCmd::Start { .. })]
                ),
                "{platform:?} must retain real output behavior: {effects:?}"
            );
            assert!(!ctrl.preview_window_live());
            assert_eq!(ctrl.cta(), Cta::Starting);
        }

        let (_dir, mut ctrl, _shared) =
            testutil::controller_for_platform(SinkState::Ready, HostPlatform::MacOs);
        let mut shell = StudioShell::new();
        shell.sink_ids = vec![
            greencam_io::host::PREVIEW_SINK_ID.to_owned(),
            "vcam-0".to_owned(),
        ];
        let mut effects = Vec::new();
        shell.dispatch_intent(&mut ctrl, PanelIntent::CtaStart, &mut effects);
        assert!(
            matches!(
                effects.as_slice(),
                [AppEffect::SendOutputCmd(OutputCmd::Start { sink_id, .. })] if sink_id == "vcam-0"
            ),
            "a real vcam sink must disable popup mode: {effects:?}"
        );
        assert!(!ctrl.preview_window_live());
        assert_eq!(ctrl.cta(), Cta::Starting);
    }

    #[test]
    fn selecting_a_real_sink_closes_the_preview_window_first() {
        let (_dir, mut ctrl, _shared) =
            testutil::controller_for_platform(SinkState::Ready, HostPlatform::MacOs);
        let mut shell = StudioShell::new();
        shell.sink_ids = vec![greencam_io::host::PREVIEW_SINK_ID.to_owned()];
        ctrl.set_preview_window_live(true);

        let mut effects = Vec::new();
        shell.dispatch_intent(
            &mut ctrl,
            PanelIntent::SelectSink(Some("vcam-0".to_owned())),
            &mut effects,
        );
        assert!(
            matches!(
                effects.as_slice(),
                [AppEffect::ClosePreviewWindow, AppEffect::SendOutputCmd(OutputCmd::Start { sink_id, .. })]
                    if sink_id == "vcam-0"
            ),
            "Close must precede the real Start: {effects:?}"
        );
        assert!(!ctrl.preview_window_live());

        ctrl.set_preview_window_live(true);
        effects.clear();
        shell.dispatch_intent(
            &mut ctrl,
            PanelIntent::SelectSink(Some(greencam_io::host::PREVIEW_SINK_ID.to_owned())),
            &mut effects,
        );
        assert!(matches!(
            effects.as_slice(),
            [AppEffect::ClosePreviewWindow]
        ));
        assert!(!ctrl.preview_window_live());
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
        let expected_format = greencam_io::host::default_output_format();
        let expected_stride = match expected_format {
            FrameFormat::Nv12 => 1280,
            _ => 1280 * 2,
        };
        assert_eq!(layout.format, expected_format);
        assert_eq!(layout.stride_bytes, expected_stride);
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
        pass.out.intent(PanelIntent::SetMirrorOutput(false));
        let effects = shell.dispatch(&mut ctrl, &mut pass);
        assert!(effects.is_empty());
        assert!(!ctrl.mirror_output());
        assert!(!ctrl.is_dirty());
        assert!(!ctrl.can_undo());
        let cfg = ctrl.flush_frame_boundary().expect("mirror publishes");
        assert!(!cfg.mirror_output);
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

    // ---- UX-07 (Task 7): compact split / scroll / focus geometry ----

    /// Wheel-down events over a point (Point unit, sub-8 px delta = egui's
    /// single-frame smooth path — deterministic headless scrolling).
    fn wheel_down_at(pos: egui::Pos2) -> Vec<egui::Event> {
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, -6.0),
                phase: egui::TouchPhase::Move,
                modifiers: egui::Modifiers::default(),
            },
        ]
    }

    /// UX-07: the content-aware estimate tracks the REAL rendered Layers
    /// content height (calibration guard — the constants block documents the
    /// headless measurement; this fails if the rail's chrome/row height
    /// drifts and the default split goes stale).
    #[test]
    fn ux07_layers_content_estimate_matches_rendered_height() {
        for n in [0usize, 1, 8, 32] {
            let (_dir, mut ctrl) = controller_with_manifests();
            for i in 0..n {
                let id = if i % 2 == 0 {
                    "tint-color"
                } else {
                    "image-sticker"
                };
                ctrl.instantiate_layer(id).expect("instantiate");
            }
            let vm = ctrl.build_view_model(0);
            let ctx = egui::Context::default();
            crate::frontend::egui::theme::apply(&ctx);
            let mut agg = crate::app::diagnostics::DiagnosticsAggregator::new();
            let folded = agg.fold(
                std::time::Instant::now(),
                crate::app::diagnostics::CaptureClass::RawYuv,
            );
            let mut shell = StudioShell::new();
            let mut pass = ShellPass::default();
            let mut h = 0.0f32;
            let _ = ctx.run_ui(egui::RawInput::default(), |ui| {
                let mut rail = ui.new_child(UiBuilder::new().max_rect(Rect::from_min_size(
                    egui::pos2(0.0, 0.0),
                    Vec2::new(300.0, 4000.0),
                )));
                StudioShell::layers_content(
                    &mut rail,
                    &ctrl,
                    &vm,
                    ctrl.strings(),
                    folded,
                    &mut shell.layer_stack,
                    &mut pass,
                );
                h = rail.min_rect().height();
            });
            let est = StudioShell::layers_content_estimate(n);
            assert!(
                (h - est).abs() < 4.0,
                "n={n}: rendered {h:.1} px vs estimate {est:.1} px"
            );
        }
    }

    /// UX-07 (blank-area + clipped findings): 32 layers in the compact tier —
    /// the Layers pane SCROLLS (wheel → offset > 0) instead of clipping.
    #[test]
    fn ux07_compact_layers_pane_scrolls_with_32_layers() {
        let manifests = [
            fixture_manifest("tint-color"),
            fixture_manifest("image-sticker"),
        ];
        let (_dir, mut ctrl) = controller_with_manifests();
        for i in 0..32 {
            let id = if i % 2 == 0 {
                "tint-color"
            } else {
                "image-sticker"
            };
            ctrl.instantiate_layer(id).expect("instantiate");
        }
        let vm = ctrl.build_view_model(0);
        let data = shell_data();
        let ctx = egui::Context::default();
        crate::frontend::egui::theme::apply(&ctx);
        let mut shell = StudioShell::new();

        // Frame 1: lay out the compact column, record the Layers pane rect.
        let mut pass = ShellPass::default();
        let mut layers_rect = Rect::ZERO;
        let _ = testutil::headless_root(&ctx, 1024.0, 768.0, 1.0, Vec::new(), |ui| {
            shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &manifests, &mut pass);
            layers_rect = pass
                .layer_pane_rect
                .expect("compact tier records the Layers pane");
        });

        // Frame 2: wheel down over the pane → the offset grows.
        let mut pass = ShellPass::default();
        let _ = testutil::headless_root(
            &ctx,
            1024.0,
            768.0,
            1.0,
            wheel_down_at(layers_rect.center()),
            |ui| {
                shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &manifests, &mut pass);
            },
        );
        assert!(
            pass.layers_scroll_offset > 0.0,
            "32 layers must scroll the Layers pane (offset {})",
            pass.layers_scroll_offset
        );
    }

    /// VL-T4: layer count must not drive the shell geometry at the compact
    /// boundary. The window screen, viewport, and Layers pane stay identical;
    /// overflowing Layers content scrolls inside its existing `ScrollArea`.
    /// The persisted 0.62 split is pinned because UX-07's content-aware default
    /// intentionally changes with layer count; splitter behavior is out of scope.
    #[test]
    fn vl_t4_layer_count_does_not_change_shell_geometry() {
        fn geometry(n: usize) -> (Rect, Rect, Rect) {
            let manifests = [
                fixture_manifest("tint-color"),
                fixture_manifest("image-sticker"),
            ];
            let (_dir, mut ctrl) = controller_with_manifests();
            let mut prefs = ctrl.prefs().clone();
            prefs.compact_split_ratio = Some(0.62);
            let _ = ctrl.apply_device_prefs(prefs);
            for i in 0..n {
                let id = if i % 2 == 0 {
                    "tint-color"
                } else {
                    "image-sticker"
                };
                ctrl.instantiate_layer(id).expect("instantiate");
            }
            let vm = ctrl.build_view_model(0);
            let data = shell_data();
            let ctx = egui::Context::default();
            crate::frontend::egui::theme::apply(&ctx);
            let mut shell = StudioShell::new();
            let mut pass = ShellPass::default();
            let mut screen = Rect::ZERO;
            let _ = testutil::headless_root(&ctx, 1024.0, 768.0, 1.0, Vec::new(), |ui| {
                screen = ui.max_rect();
                shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &manifests, &mut pass);
            });
            (
                pass.layer_pane_rect.expect("Layers pane"),
                pass.viewport_pane_rect.expect("viewport pane"),
                screen,
            )
        }

        let empty = geometry(0);
        let full = geometry(32);
        assert_eq!(empty.0, full.0, "Layers pane rect is content-invariant");
        assert_eq!(empty.1, full.1, "viewport pane rect is content-invariant");
        assert_eq!(empty.2, full.2, "window screen rect is content-invariant");
    }

    /// UX-07: the Inspector pane scrolls INDEPENDENTLY — wheeling it leaves
    /// the Layers pane's offset untouched (and vice versa). 32 image-sticker
    /// layers with one selected keep the Inspector pane content-overflowing
    /// (the sticker parameter view is ~400 px; the pane is ratio-clamped to
    /// ~130 px at 1024×768).
    #[test]
    fn ux07_compact_inspector_pane_scrolls_independently() {
        let (_dir, mut ctrl) = controller_with_manifests();
        let mut selected = None;
        for _ in 0..32 {
            let id = ctrl
                .instantiate_layer("image-sticker")
                .expect("instantiate");
            if selected.is_none() {
                selected = Some(id);
            }
        }
        ctrl.apply(UiCommand::SelectLayer(selected));
        let vm = ctrl.build_view_model(0);
        let data = shell_data();
        let ctx = egui::Context::default();
        crate::frontend::egui::theme::apply(&ctx);
        let mut shell = StudioShell::new();

        // Frame 1: record both pane rects.
        let mut pass = ShellPass::default();
        let mut layers_rect = Rect::ZERO;
        let mut inspector_rect = Rect::ZERO;
        let _ = testutil::headless_root(&ctx, 1024.0, 768.0, 1.0, Vec::new(), |ui| {
            shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &[], &mut pass);
            layers_rect = pass.layer_pane_rect.expect("Layers pane");
            inspector_rect = pass.inspector_pane_rect.expect("Inspector pane");
        });

        // Frame 2: wheel over the INSPECTOR pane only.
        let mut pass = ShellPass::default();
        let _ = testutil::headless_root(
            &ctx,
            1024.0,
            768.0,
            1.0,
            wheel_down_at(inspector_rect.center()),
            |ui| {
                shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &[], &mut pass);
            },
        );
        assert!(
            pass.inspector_scroll_offset > 0.0,
            "the Inspector pane must scroll (offset {})",
            pass.inspector_scroll_offset
        );
        assert_eq!(
            pass.layers_scroll_offset, 0.0,
            "the Layers pane stays put while the Inspector scrolls (independence)"
        );
        assert!(
            layers_rect.height() > 0.0 && inspector_rect.height() > 0.0,
            "both panes keep real area (sanity: {} / {})",
            layers_rect.height(),
            inspector_rect.height()
        );
        // Independence: the wheel was consumed by the hovered pane; the
        // Layers pane (not hovered) did not move.
        let mut pass = ShellPass::default();
        let _ = testutil::headless_root(
            &ctx,
            1024.0,
            768.0,
            1.0,
            wheel_down_at(layers_rect.center()),
            |ui| {
                shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &[], &mut pass);
            },
        );
        assert!(
            pass.layers_scroll_offset > 0.0,
            "the Layers pane scrolls under its own wheel (offset {})",
            pass.layers_scroll_offset
        );
    }

    /// UX-07 (blank-area finding): ONE layer in the compact tier — the
    /// content-aware default gives the Layers pane only what its content
    /// needs (never half the column), and the panes + band tile exactly.
    #[test]
    fn ux07_compact_default_split_is_content_aware() {
        let (_dir, mut ctrl) = controller_with_manifests();
        ctrl.instantiate_layer("tint-color").expect("instantiate");
        let vm = ctrl.build_view_model(0);
        let data = shell_data();
        let ctx = egui::Context::default();
        crate::frontend::egui::theme::apply(&ctx);
        let mut shell = StudioShell::new();

        let mut pass = ShellPass::default();
        let _ = testutil::headless_root(&ctx, 1024.0, 768.0, 1.0, Vec::new(), |ui| {
            shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &[], &mut pass);
        });
        let layers = pass.layer_pane_rect.expect("Layers pane");
        let inspector = pass.inspector_pane_rect.expect("Inspector pane");
        let band = pass.compact_split_band_rect.expect("splitter band");
        assert!(
            layers.height() < 0.5 * (layers.height() + inspector.height()),
            "1 layer must not claim half the column (layers {} vs inspector {})",
            layers.height(),
            inspector.height()
        );
        // The pane fits its content — no large blank area below the rows.
        let est = StudioShell::layers_content_estimate(vm.layers.len());
        assert!(
            layers.height() <= est + 2.0,
            "the pane must not overshoot the 1-layer content (pane {} vs estimate {est:.1})",
            layers.height()
        );
        // Exact tiling: Layers | band | Inspector, no gaps or overlaps. The
        // band's DERIVED height carries f32 rounding (its min.y comes from the
        // content-aware split, which UX-05 recalibrated), so it gets an
        // epsilon; the tiling coordinates themselves stay exact.
        assert!(
            (band.height() - SPLIT_BAND_H).abs() < 0.01,
            "the band is 28 px (got {:.6})",
            band.height()
        );
        assert_eq!(
            layers.max.y, band.min.y,
            "no gap between Layers and the band"
        );
        assert_eq!(
            band.max.y, inspector.min.y,
            "no gap between the band and Inspector"
        );
    }

    /// UX-07: a persisted split ratio drives the render exactly, the panes
    /// tile the column, and the F6 ring lands on the Layers pane.
    #[test]
    fn ux07_persisted_split_ratio_tiles_and_rings() {
        let (_dir, mut ctrl) = controller_with_manifests();
        let mut prefs = ctrl.prefs().clone();
        prefs.compact_split_ratio = Some(0.62);
        let _ = ctrl.apply_device_prefs(prefs);
        let vm = ctrl.build_view_model(0);
        let data = shell_data();
        let ctx = egui::Context::default();
        crate::frontend::egui::theme::apply(&ctx);
        let mut shell = StudioShell::new();
        shell.region = StudioRegion::Layers;

        let mut pass = ShellPass::default();
        let _ = testutil::headless_root(&ctx, 1024.0, 768.0, 1.0, Vec::new(), |ui| {
            shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &[], &mut pass);
        });
        let layers = pass.layer_pane_rect.expect("Layers pane");
        let inspector = pass.inspector_pane_rect.expect("Inspector pane");
        let band = pass.compact_split_band_rect.expect("splitter band");
        let ratio = layers.height() / (layers.height() + inspector.height());
        assert!(
            (ratio - 0.62).abs() < 0.001,
            "persisted 0.62 must drive the split (got {ratio:.4})"
        );
        assert_eq!(band.height(), SPLIT_BAND_H);
        assert_eq!(layers.max.y, band.min.y);
        assert_eq!(band.max.y, inspector.min.y);
        assert_eq!(
            pass.focus_ring_rect,
            Some(layers),
            "the F6 ring lands on the rendered Layers pane"
        );
    }

    /// UX-07 (F6 mismatch finding): the ring follows the PERSISTED rail
    /// widths — [320, 340] in the wide tier, not the hardcoded 280/300.
    #[test]
    fn ux07_focus_ring_tracks_persisted_rail_widths() {
        let (_dir, mut ctrl, _shared) = testutil::controller(SinkState::Ready);
        let mut prefs = ctrl.prefs().clone();
        prefs.rail_widths = [320, 340];
        let _ = ctrl.apply_device_prefs(prefs);
        let vm = ctrl.build_view_model(0);
        let data = shell_data();
        let ctx = egui::Context::default();
        crate::frontend::egui::theme::apply(&ctx);

        for (region, expected_w) in [
            (StudioRegion::Layers, 320.0f32),
            (StudioRegion::Inspector, 340.0f32),
        ] {
            let mut shell = StudioShell::new();
            shell.region = region;
            let mut pass = ShellPass::default();
            let _ = testutil::headless_root(&ctx, 1475.0, 900.0, 1.0, Vec::new(), |ui| {
                shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &[], &mut pass);
            });
            let pane = match region {
                StudioRegion::Layers => pass.layer_pane_rect,
                _ => pass.inspector_pane_rect,
            }
            .expect("the wide tier records both pane rects");
            assert_eq!(
                pane.width(),
                expected_w.clamp(240.0, 400.0),
                "the rendered pane width follows the persisted rail width"
            );
            assert_eq!(
                pass.focus_ring_rect,
                Some(pane),
                "the {region:?} ring lands on the rendered pane, not a hardcoded rect"
            );
        }
    }

    /// UX-07 (F6 mismatch + Task 6 carryover): the ring lands on the real
    /// pane rect at EVERY tier × scale — including 2.0 (every capture is
    /// narrow there) — and the narrow ring excludes the 28 px gutter. With
    /// the drawer open, the ring lands on the drawer's Layers pane.
    #[test]
    fn ux07_focus_ring_matches_pane_at_every_tier_and_scale() {
        let sizes = [
            (1475.0, 900.0), // Wide @1.0
            (1300.0, 768.0), // Standard @1.0
            (1100.0, 700.0), // Compact @1.0
            (1024.0, 768.0), // Compact boundary @1.0
            (1023.0, 768.0), // Narrow boundary @1.0
            (932.0, 618.0),  // Narrow @1.0
        ];
        for (phys_w, phys_h) in sizes {
            for scale in [1.0, 1.5, 2.0] {
                let (w, h) = (phys_w / scale, phys_h / scale);
                let (_dir, mut ctrl, _shared) = testutil::controller(SinkState::Ready);
                let vm = ctrl.build_view_model(0);
                let data = shell_data();
                let ctx = egui::Context::default();
                crate::frontend::egui::theme::apply(&ctx);
                let note = format!("{phys_w}×{phys_h} @{scale} ({w:.0}×{h:.0} pts)");

                // Frame 1: drawer closed (default).
                let mut shell = StudioShell::new();
                shell.region = StudioRegion::Layers;
                let mut screen = Rect::ZERO;
                let mut pass = ShellPass::default();
                // Logical size + scale (Task 6 pattern): the renderer's tier
                // keys on `w` exactly.
                let _ = testutil::headless_root(&ctx, w, h, scale, Vec::new(), |ui| {
                    screen = ui.max_rect();
                    shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &[], &mut pass);
                });
                let ring = pass
                    .focus_ring_rect
                    .unwrap_or_else(|| panic!("every tier paints the ring at {note}"));
                match ShellLayout::from_width(w) {
                    ShellLayout::Narrow => {
                        assert_eq!(
                            ring,
                            pass.narrow_viewport_rect.expect("narrow viewport rect"),
                            "narrow closed: the ring is the viewport rect at {note}"
                        );
                        assert!(
                            ring.min.x >= screen.min.x + NARROW_GUTTER_WIDTH - 0.5,
                            "narrow ring must exclude the 28 px gutter at {note} (ring min.x {:?})",
                            ring.min.x
                        );
                    }
                    _ => {
                        assert_eq!(
                            ring,
                            pass.layer_pane_rect.expect("pane rect"),
                            "the ring is the rendered Layers pane at {note}"
                        );
                    }
                }

                // Frame 2 (narrow only): open the drawer → ring on its pane.
                if ShellLayout::from_width(w) == ShellLayout::Narrow {
                    let toggle = pass.narrow_toggle_rect.expect("narrow toggle");
                    let mut pass = ShellPass::default();
                    let _ = testutil::headless_root(
                        &ctx,
                        w,
                        h,
                        scale,
                        testutil::pointer_click(toggle.center()),
                        |ui| {
                            shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &[], &mut pass);
                        },
                    );
                    assert!(shell.rails_open, "the drawer opens at {note}");
                    assert_eq!(
                        pass.focus_ring_rect,
                        Some(pass.layer_pane_rect.expect("drawer Layers pane")),
                        "narrow open: the ring lands on the drawer's Layers pane at {note}"
                    );
                }
            }
        }
    }

    /// UX-07: the wide tier's Layers pane scrolls too (scrolling is for
    /// EVERY tier, not just compact).
    #[test]
    fn ux07_wide_layers_pane_scrolls() {
        let manifests = [
            fixture_manifest("tint-color"),
            fixture_manifest("image-sticker"),
        ];
        let (_dir, mut ctrl) = controller_with_manifests();
        for i in 0..32 {
            let id = if i % 2 == 0 {
                "tint-color"
            } else {
                "image-sticker"
            };
            ctrl.instantiate_layer(id).expect("instantiate");
        }
        let vm = ctrl.build_view_model(0);
        let data = shell_data();
        let ctx = egui::Context::default();
        crate::frontend::egui::theme::apply(&ctx);
        let mut shell = StudioShell::new();

        let mut pass = ShellPass::default();
        let mut layers_rect = Rect::ZERO;
        let _ = testutil::headless_root(&ctx, 1475.0, 900.0, 1.0, Vec::new(), |ui| {
            shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &manifests, &mut pass);
            layers_rect = pass
                .layer_pane_rect
                .expect("wide tier records the Layers pane");
        });
        let mut pass = ShellPass::default();
        let _ = testutil::headless_root(
            &ctx,
            1475.0,
            900.0,
            1.0,
            wheel_down_at(layers_rect.center()),
            |ui| {
                shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &manifests, &mut pass);
            },
        );
        assert!(
            pass.layers_scroll_offset > 0.0,
            "the wide Layers pane scrolls (offset {})",
            pass.layers_scroll_offset
        );
    }

    /// UX-07: the narrow drawer's two panes scroll independently.
    #[test]
    fn ux07_narrow_drawer_panes_scroll_independently() {
        let (_dir, mut ctrl) = controller_with_manifests();
        for _ in 0..32 {
            ctrl.instantiate_layer("tint-color").expect("instantiate");
        }
        let vm = ctrl.build_view_model(0);
        let data = shell_data();
        let ctx = egui::Context::default();
        crate::frontend::egui::theme::apply(&ctx);
        let mut shell = StudioShell::new();

        // Frame 1: closed → record the toggle rect.
        let mut pass = ShellPass::default();
        let mut toggle = Rect::ZERO;
        let _ = testutil::headless_root(&ctx, 932.0, 618.0, 1.0, Vec::new(), |ui| {
            shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &[], &mut pass);
            toggle = pass.narrow_toggle_rect.expect("narrow toggle");
        });

        // Frame 2: open the drawer → record the pane rects.
        let mut pass = ShellPass::default();
        let mut layers_rect = Rect::ZERO;
        let mut inspector_rect = Rect::ZERO;
        let _ = testutil::headless_root(
            &ctx,
            932.0,
            618.0,
            1.0,
            testutil::pointer_click(toggle.center()),
            |ui| {
                shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &[], &mut pass);
                layers_rect = pass.layer_pane_rect.expect("drawer Layers pane");
                inspector_rect = pass.inspector_pane_rect.expect("drawer Inspector pane");
            },
        );
        assert!(shell.rails_open);

        // Frame 3: wheel over the drawer's Layers pane only.
        let mut pass = ShellPass::default();
        let _ = testutil::headless_root(
            &ctx,
            932.0,
            618.0,
            1.0,
            wheel_down_at(layers_rect.center()),
            |ui| {
                shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &[], &mut pass);
            },
        );
        assert!(
            pass.layers_scroll_offset > 0.0,
            "the drawer Layers pane scrolls (offset {})",
            pass.layers_scroll_offset
        );
        assert_eq!(
            pass.inspector_scroll_offset, 0.0,
            "the drawer Inspector pane is untouched (independence)"
        );
        assert!(
            inspector_rect.height() > 0.0,
            "the drawer Inspector pane keeps real area"
        );
    }

    /// UX-07: dragging the compact splitter persists the ratio to disk
    /// (off-cadence) and never dirties the Look draft.
    #[test]
    fn ux07_splitter_drag_persists_ratio() {
        let (dir, mut ctrl) = controller_with_manifests();
        let mut prefs = ctrl.prefs().clone();
        prefs.compact_split_ratio = Some(0.5);
        let _ = ctrl.apply_device_prefs(prefs);
        let vm = ctrl.build_view_model(0);
        let data = shell_data();
        let ctx = egui::Context::default();
        crate::frontend::egui::theme::apply(&ctx);
        let mut shell = StudioShell::new();

        // Frame 1: lay out the compact column, record the band rect.
        let mut pass = ShellPass::default();
        let mut band = Rect::ZERO;
        let _ = testutil::headless_root(&ctx, 1024.0, 768.0, 1.0, Vec::new(), |ui| {
            shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &[], &mut pass);
            band = pass
                .compact_split_band_rect
                .expect("compact tier paints the splitter band");
        });
        let center = band.center();

        // Frame 2: press on the band.
        let mut pass = ShellPass::default();
        let _ = testutil::headless_root(
            &ctx,
            1024.0,
            768.0,
            1.0,
            vec![
                egui::Event::PointerMoved(center),
                egui::Event::PointerButton {
                    pos: center,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::default(),
                },
            ],
            |ui| {
                shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &[], &mut pass);
            },
        );

        // Frame 3: drag down 60 px → the live ratio grows.
        let dragged = center + egui::vec2(0.0, 60.0);
        let mut pass = ShellPass::default();
        let _ = testutil::headless_root(
            &ctx,
            1024.0,
            768.0,
            1.0,
            vec![egui::Event::PointerMoved(dragged)],
            |ui| {
                shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &[], &mut pass);
            },
        );
        assert!(
            shell.compact_split_drag.is_some(),
            "the drag drives the live split override"
        );

        // Frame 4: release → the stopped drag asks dispatch to persist.
        let mut pass = ShellPass::default();
        let _ = testutil::headless_root(
            &ctx,
            1024.0,
            768.0,
            1.0,
            vec![
                egui::Event::PointerMoved(dragged),
                egui::Event::PointerButton {
                    pos: dragged,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::default(),
                },
            ],
            |ui| {
                shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &[], &mut pass);
            },
        );
        let persisted = pass
            .compact_split_persist
            .expect("the stopped drag persists the ratio");
        assert!(
            persisted > 0.5 && persisted <= SPLIT_RATIO_MAX,
            "dragging down grows the ratio from 0.5 (got {persisted:.3})"
        );

        shell.dispatch(&mut ctrl, &mut pass);
        assert_eq!(
            ctrl.prefs().compact_split_ratio,
            Some(persisted),
            "dispatch applies the persisted ratio"
        );
        assert!(!ctrl.is_dirty(), "device prefs never dirty the Look draft");
        assert!(
            shell.compact_split_drag.is_none(),
            "dispatch clears the live drag override"
        );

        // The ratio really is on disk.
        let raw = std::fs::read_to_string(dir.path().join("config").join("settings.toml"))
            .expect("settings.toml exists");
        let file: toml::Value = toml::from_str(&raw).expect("settings parse");
        let on_disk = file["prefs"]["compact_split_ratio"]
            .as_float()
            .expect("compact_split_ratio on disk");
        assert!(
            (on_disk - f64::from(persisted)).abs() < 1e-6,
            "settings.toml carries the dragged ratio ({on_disk} vs {persisted:.6})"
        );
    }

    // ---- UX-05 (Task 9): rail spacing & alignment system ----

    /// Every AccessKit node whose bounds centre falls inside `rect` — the
    /// headless seam for "assert aligned rect edges": bounds live in the same
    /// logical points the pane rects use.
    fn nodes_centred_in(out: &egui::FullOutput, rect: Rect) -> Vec<(String, Rect)> {
        let update = out
            .platform_output
            .accesskit_update
            .as_ref()
            .expect("accesskit tree");
        update
            .nodes
            .iter()
            .filter_map(|(_, node)| {
                // Plain `Role::Label` nodes carry their text in `value`
                // (accesskit: label-role text goes via value, not label);
                // controls carry it in `label`.
                let text = node.label().or(node.value())?.to_owned();
                let b = node.bounds()?;
                let r = Rect::from_two_pos(
                    egui::pos2(b.x0 as f32, b.y0 as f32),
                    egui::pos2(b.x1 as f32, b.y1 as f32),
                );
                (r.center().x >= rect.min.x
                    && r.center().x <= rect.max.x
                    && r.center().y >= rect.min.y
                    && r.center().y <= rect.max.y)
                    .then_some((text, r))
            })
            .collect()
    }

    /// UX-05 acceptance: at the MINIMUM rail widths (240 / 260 px) and at
    /// 200 % scale, no heading or control touches or clips at the rail edge —
    /// every node sits inside the 8 px padded content rect — and the related
    /// labels/controls share the padded left/right edges (rect edges asserted
    /// headless via AccessKit bounds).
    #[test]
    fn ux09_rails_pad_content_and_share_edges() {
        let manifests = [fixture_manifest("tint-color")];
        let (_dir, mut ctrl) = controller_with_manifests();
        let layer = ctrl.instantiate_layer("tint-color").expect("layer");
        ctrl.apply(UiCommand::SelectLayer(Some(layer)));
        let vm = ctrl.build_view_model(0);
        let data = shell_data();
        let pad = crate::frontend::egui::theme::spacing::SM;
        let eps = 0.5;

        for scale in [1.0, 2.0] {
            let ctx = egui::Context::default();
            crate::frontend::egui::theme::apply(&ctx);
            ctx.enable_accesskit();
            let mut prefs = ctrl.prefs().clone();
            prefs.rail_widths = [240, 260];
            let _ = ctrl.apply_device_prefs(prefs);

            let mut shell = StudioShell::new();
            let mut pass = ShellPass::default();
            let out = testutil::headless_root(&ctx, 1475.0, 900.0, scale, Vec::new(), |ui| {
                shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &manifests, &mut pass);
            });
            let note = format!("wide tier, rails 240/260, scale {scale}");
            let layers = pass
                .layer_pane_rect
                .expect("wide tier records the Layers pane");
            let inspector = pass
                .inspector_pane_rect
                .expect("wide tier records the Inspector pane");
            assert_eq!(layers.width(), 240.0, "{note}: min Layers rail width");
            assert_eq!(inspector.width(), 260.0, "{note}: min Inspector rail width");

            // Layers rail: section titles share the padded left edge (UX-05:
            // headings touch/clip at the bare edge today). The anchor rows'
            // painted triangles lead their labels, so only the titles are in
            // the shared-edge group; the sweep below still covers the anchors.
            let nodes = nodes_centred_in(&out, layers);
            for label in [
                ctrl.strings()
                    .get(crate::app::keys::StrKey::LookLabel)
                    .to_owned(),
                ctrl.strings().layer_count(1, 1),
            ] {
                let (_, r) = nodes.iter().find(|(l, _)| *l == label).unwrap_or_else(|| {
                    panic!("{note}: no node labelled {label:?} in the Layers rail")
                });
                assert!(
                    (r.min.x - (layers.min.x + pad)).abs() < eps,
                    "{note}: {label:?} left edge {:.1} must sit on the padded edge {:.1} (UX-05 clipped-heading finding)",
                    r.min.x,
                    layers.min.x + pad
                );
            }
            // Right-aligned action shares the padded right edge.
            {
                let label = ctrl
                    .strings()
                    .get(crate::app::keys::StrKey::A11yLookMenu)
                    .to_owned();
                let (_, r) = nodes.iter().find(|(l, _)| *l == label).unwrap_or_else(|| {
                    panic!("{note}: no node labelled {label:?} in the Layers rail")
                });
                assert!(
                    (r.max.x - (layers.max.x - pad)).abs() < eps,
                    "{note}: {label:?} right edge {:.1} must sit on the padded edge {:.1}",
                    r.max.x,
                    layers.max.x - pad
                );
            }
            // Nothing touches or crosses the rail boundary at this scale.
            for (label, r) in &nodes {
                assert!(
                    r.min.x >= layers.min.x + pad - eps,
                    "{note}: {label:?} touches the Layers rail's left edge ({:.1} < {:.1})",
                    r.min.x,
                    layers.min.x + pad
                );
                assert!(
                    r.max.x <= layers.max.x - pad + eps,
                    "{note}: {label:?} crosses the Layers rail's right edge ({:.1} > {:.1})",
                    r.max.x,
                    layers.max.x - pad
                );
            }

            // Inspector rail: section title + field labels share the padded
            // left edge; nothing crosses either padded edge.
            let nodes = nodes_centred_in(&out, inspector);
            for key in [
                crate::app::keys::StrKey::SectionLayer,
                crate::app::keys::StrKey::ControlMaskScope,
            ] {
                let label = ctrl.strings().get(key).to_owned();
                let (_, r) = nodes.iter().find(|(l, _)| *l == label).unwrap_or_else(|| {
                    panic!("{note}: no node labelled {label:?} in the Inspector rail")
                });
                assert!(
                    (r.min.x - (inspector.min.x + pad)).abs() < eps,
                    "{note}: {label:?} left edge {:.1} must sit on the padded edge {:.1}",
                    r.min.x,
                    inspector.min.x + pad
                );
            }
            for (label, r) in &nodes {
                assert!(
                    r.min.x >= inspector.min.x + pad - eps,
                    "{note}: {label:?} touches the Inspector rail's left edge ({:.1} < {:.1})",
                    r.min.x,
                    inspector.min.x + pad
                );
                assert!(
                    r.max.x <= inspector.max.x - pad + eps,
                    "{note}: {label:?} crosses the Inspector rail's right edge ({:.1} > {:.1})",
                    r.max.x,
                    inspector.max.x - pad
                );
            }
        }
    }

    /// UX-05 acceptance (regression guard): at 1024×768 the viewport stays
    /// dominant — wider than the rail column and taller than the stacked
    /// Layers + Inspector panes — after the rail padding lands (no card
    /// wrapping, no uniform large padding: `ui-ux.md` rejected pattern).
    #[test]
    fn ux09_viewport_stays_dominant_at_1024x768() {
        let (_dir, mut ctrl) = controller_with_manifests();
        let vm = ctrl.build_view_model(0);
        let data = shell_data();
        let ctx = egui::Context::default();
        crate::frontend::egui::theme::apply(&ctx);
        let mut shell = StudioShell::new();
        let mut pass = ShellPass::default();
        let _ = testutil::headless_root(&ctx, 1024.0, 768.0, 1.0, Vec::new(), |ui| {
            shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &[], &mut pass);
        });
        let viewport = pass.viewport_pane_rect.expect("viewport pane");
        let right_w = ctrl.prefs().rail_widths[1].clamp(260, 400) as f32;
        assert_eq!(
            viewport.width(),
            1024.0 - right_w,
            "compact tier: the viewport takes the whole remainder beside the rail column"
        );
        assert!(
            viewport.width() > right_w,
            "the viewport stays dominant over the {right_w} px rail column at 1024×768 ({:.0} vs {right_w})",
            viewport.width()
        );
        let panes = pass.layer_pane_rect.expect("Layers pane").height()
            + pass.inspector_pane_rect.expect("Inspector pane").height();
        assert!(
            viewport.height() >= panes,
            "the viewport is at least as tall as the stacked rail panes ({:.0} vs {panes:.0})",
            viewport.height()
        );
    }

    // ---- UX-10 (Task 11): zero-height banner child, toast overlay ----

    /// UX-10 acceptance: the banner child occupies exactly zero height when
    /// no persistent remediation or GPU banner is active — no empty band
    /// between the I/O bar and the middle band (the middle band starts
    /// directly at the 48 px I/O bar's bottom edge). Persistent remediation
    /// stays INLINE: an active row pushes the middle band down.
    #[test]
    fn ux10_banner_child_is_zero_height_when_no_banner() {
        let (_dir, mut ctrl, _shared) = testutil::controller(SinkState::Ready);
        let vm = ctrl.build_view_model(0);
        let ctx = egui::Context::default();
        crate::frontend::egui::theme::apply(&ctx);
        let mut shell = StudioShell::new();

        // Ready, nothing armed: no empty band.
        let mut data = shell_data();
        let mut pass = ShellPass::default();
        let _ = testutil::headless_root(&ctx, 1440.0, 900.0, 1.0, Vec::new(), |ui| {
            shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &[], &mut pass);
        });
        let quiet = pass
            .viewport_pane_rect
            .expect("wide tier records the viewport pane");
        assert_eq!(
            quiet.min.y, IO_BAR_HEIGHT,
            "no empty band: the middle band starts exactly at the I/O bar's bottom edge"
        );

        // Persistent remediation stays inline: the active row pushes the
        // middle band down (the banner child is not zero here).
        data.sink_state = SinkState::DeviceBusy;
        let mut pass = ShellPass::default();
        let _ = testutil::headless_root(&ctx, 1440.0, 900.0, 1.0, Vec::new(), |ui| {
            shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &[], &mut pass);
        });
        let busy = pass
            .viewport_pane_rect
            .expect("wide tier records the viewport pane");
        assert!(
            busy.min.y > IO_BAR_HEIGHT,
            "persistent remediation renders inline below the I/O bar ({:.0} vs {IO_BAR_HEIGHT})",
            busy.min.y
        );
    }

    #[test]
    fn update_banner_pushes_viewport_and_dismiss_persists_tag() {
        let (_dir, mut ctrl, _shared) = testutil::controller(SinkState::Ready);
        let vm = ctrl.build_view_model(0);
        let data = shell_data();
        let ctx = egui::Context::default();
        crate::frontend::egui::theme::apply(&ctx);
        let mut shell = StudioShell::new();
        shell.set_available_update(Some(crate::app::update_check::AvailableUpdate {
            version: "9.9.9".to_owned(),
            tag: "v9.9.9".to_owned(),
            url: "https://github.com/nhtua/greencam/releases/tag/v9.9.9".to_owned(),
        }));

        let mut pass = ShellPass::default();
        let _ = testutil::headless_root(&ctx, 1440.0, 900.0, 1.0, Vec::new(), |ui| {
            shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &[], &mut pass);
        });
        let shown = pass
            .viewport_pane_rect
            .expect("wide tier records the viewport pane");
        assert!(
            shown.min.y > IO_BAR_HEIGHT,
            "update banner should sit inline below io_bar"
        );

        let mut dismiss_pass = ShellPass::default();
        dismiss_pass
            .out
            .intent(PanelIntent::DismissUpdateBanner("v9.9.9".to_owned()));
        let _ = shell.dispatch(&mut ctrl, &mut dismiss_pass);
        assert_eq!(ctrl.prefs().dismissed_update_tag.as_deref(), Some("v9.9.9"));
        assert!(shell.available_update.is_none());

        let mut after_pass = ShellPass::default();
        let _ = testutil::headless_root(&ctx, 1440.0, 900.0, 1.0, Vec::new(), |ui| {
            shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &[], &mut after_pass);
        });
        let hidden = after_pass
            .viewport_pane_rect
            .expect("wide tier records the viewport pane");
        assert_eq!(hidden.min.y, IO_BAR_HEIGHT);
    }

    /// UX-10 acceptance (Review Focus #2): transient notices/advisories
    /// (browser advisory, undo toast, one-shot notice) render in the
    /// dismissible bottom-right overlay — their appearance and dismissal
    /// leave the viewport pane rect UNCHANGED (no layout shift), and the
    /// toast actually rendered.
    #[test]
    fn ux10_transient_toasts_never_resize_the_viewport() {
        let (_dir, mut ctrl, _shared) = testutil::controller(SinkState::Ready);
        let vm = ctrl.build_view_model(0);
        let data = shell_data();
        let ctx = egui::Context::default();
        crate::frontend::egui::theme::apply(&ctx);
        ctx.enable_accesskit();
        let advisory_text = ctrl.strings().get(StrKey::BrowserCacheAdvisory);
        let mut shell = StudioShell::new();

        // Frame 1: quiet baseline.
        let mut pass = ShellPass::default();
        let _ = testutil::headless_root(&ctx, 1440.0, 900.0, 1.0, Vec::new(), |ui| {
            shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &[], &mut pass);
        });
        let baseline = pass
            .viewport_pane_rect
            .expect("wide tier records the viewport pane");

        // Frame 2: the browser advisory arms — it renders without moving
        // the viewport.
        shell.browser_advisory = true;
        let mut pass = ShellPass::default();
        let out = testutil::headless_root(&ctx, 1440.0, 900.0, 1.0, Vec::new(), |ui| {
            shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &[], &mut pass);
        });
        assert_eq!(
            pass.viewport_pane_rect,
            Some(baseline),
            "the browser advisory must not resize the viewport"
        );
        assert!(
            node_has_text(&out, advisory_text),
            "the advisory toast actually rendered"
        );

        // Frame 3: the undo toast (advisory dismissed).
        shell.browser_advisory = false;
        shell.undo_toast_name = Some("Studio".to_owned());
        shell.undo_toast_until =
            Some(std::time::Instant::now() + std::time::Duration::from_secs(4));
        let mut pass = ShellPass::default();
        let _ = testutil::headless_root(&ctx, 1440.0, 900.0, 1.0, Vec::new(), |ui| {
            shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &[], &mut pass);
        });
        assert_eq!(
            pass.viewport_pane_rect,
            Some(baseline),
            "the undo toast must not resize the viewport"
        );

        // Frame 4: a one-shot notice (undo lapsed).
        shell.undo_toast_name = None;
        shell.undo_toast_until = None;
        shell.add_failed_plugin = Some("no-such-plugin".to_owned());
        shell.notice_until = Some(std::time::Instant::now() + std::time::Duration::from_secs(4));
        let mut pass = ShellPass::default();
        let _ = testutil::headless_root(&ctx, 1440.0, 900.0, 1.0, Vec::new(), |ui| {
            shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &[], &mut pass);
        });
        assert_eq!(
            pass.viewport_pane_rect,
            Some(baseline),
            "the notice toast must not resize the viewport"
        );
    }

    /// UX-10 acceptance: Escape dismisses the transient toast overlay and
    /// restores trigger focus (Task 4 quit-modal pattern: the overlay
    /// captures whatever held focus when it appears and restores it when it
    /// lapses). The dismissal persists `browser_advisory_seen` through the
    /// frozen intent, like the painted Cross button.
    #[test]
    fn ux10_escape_dismisses_toast_overlay_and_restores_focus() {
        let (_dir, mut ctrl, _shared) = testutil::controller(SinkState::Ready);
        let vm = ctrl.build_view_model(0);
        let data = shell_data();
        let ctx = egui::Context::default();
        crate::frontend::egui::theme::apply(&ctx);
        let mut shell = StudioShell::new();
        let trigger = toast_focus_trigger_id();

        // Frame 1: quiet — the trigger widget holds focus.
        let mut pass = ShellPass::default();
        let _ = testutil::headless_root(&ctx, 1440.0, 900.0, 1.0, Vec::new(), |ui| {
            focus_trigger(ui, trigger);
            shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &[], &mut pass);
        });
        ctx.memory_mut(|m| m.request_focus(trigger));

        // Frame 2: the advisory appears — the overlay captures the trigger.
        shell.browser_advisory = true;
        let mut pass = ShellPass::default();
        let _ = testutil::headless_root(&ctx, 1440.0, 900.0, 1.0, Vec::new(), |ui| {
            focus_trigger(ui, trigger);
            shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &[], &mut pass);
        });
        assert!(shell.browser_advisory, "the advisory is showing");

        // Frame 3: Escape — the advisory dismisses, focus returns to the
        // trigger on the same frame (the shell dismisses before the overlay
        // renders), and dispatch persists the seen flag.
        let mut pass = ShellPass::default();
        let _ = testutil::headless_root(
            &ctx,
            1440.0,
            900.0,
            1.0,
            testutil::key_press(egui::Key::Escape),
            |ui| {
                focus_trigger(ui, trigger);
                shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &[], &mut pass);
            },
        );
        assert!(!shell.browser_advisory, "Escape dismisses the advisory");
        assert_eq!(
            ctx.memory(|m| m.focused()),
            Some(trigger),
            "focus returns to the trigger when the overlay lapses"
        );
        shell.dispatch(&mut ctrl, &mut pass);
        assert!(
            ctrl.prefs().browser_advisory_seen,
            "Escape dismissal persists the seen flag like the Cross button"
        );
    }

    /// The stable-id fixture widget that holds focus around the toast
    /// overlay (Task 4 `behind_widget` pattern).
    fn focus_trigger(ui: &mut egui::Ui, id: egui::Id) {
        let rect = egui::Rect::from_min_size(egui::pos2(4.0, 4.0), egui::vec2(28.0, 28.0));
        ui.interact(rect, id, egui::Sense::click());
    }

    fn toast_focus_trigger_id() -> egui::Id {
        egui::Id::new("greencam.toast_focus_trigger")
    }

    /// UX-10: whether any AccessKit node carries `text` (label or value) —
    /// the headless proof that a toast actually rendered.
    fn node_has_text(out: &egui::FullOutput, text: &str) -> bool {
        let update = out
            .platform_output
            .accesskit_update
            .as_ref()
            .expect("accesskit tree");
        update.nodes.iter().any(|(_, node)| {
            node.label()
                .or(node.value())
                .is_some_and(|t| t.contains(text))
        })
    }

    // -------------------------------------------------------------------------
    // A1 (Task 14): live-region announcements on the shell-owned status node
    // -------------------------------------------------------------------------

    /// The shell status node in a rendered frame — looked up by the stable
    /// Id (the node is visual-widget-free: no bounds, no geometry; only the
    /// platform-output seam carries it).
    fn status_node(out: &egui::FullOutput) -> Option<&egui::accesskit::Node> {
        let update = out
            .platform_output
            .accesskit_update
            .as_ref()
            .expect("accesskit tree");
        update
            .nodes
            .iter()
            .find_map(|(id, node)| (*id == status_node_id().accesskit_id()).then_some(node))
    }

    /// Alt+ArrowUp (the layer-rail keyboard reorder modifier pair).
    fn alt_arrow_up() -> Vec<egui::Event> {
        vec![egui::Event::Key {
            key: egui::Key::ArrowUp,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers {
                alt: true,
                ..egui::Modifiers::default()
            },
        }]
    }

    /// Alt+ArrowDown (reorder back down — the second transition).
    fn alt_arrow_down() -> Vec<egui::Event> {
        vec![egui::Event::Key {
            key: egui::Key::ArrowDown,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers {
                alt: true,
                ..egui::Modifiers::default()
            },
        }]
    }

    /// A1 acceptance: the announcement fires ONCE per transition on the
    /// persistent status node, and state churn — including the per-second
    /// retry countdown — fires ZERO. The node carries BOTH label and value
    /// (egui's Label text rides in value; Linux/Windows announce on label
    /// change, macOS on value change — setting only one leaves a platform
    /// silent), and the text is retained between transitions so a churn
    /// frame produces no change and therefore no event ("transitions only").
    #[test]
    fn ux14_status_node_announces_reorder_once_and_churn_is_silent() {
        let (_dir, mut ctrl) = controller_with_manifests();
        let first = ctrl.instantiate_layer("tint-color").expect("layer");
        let second = ctrl.instantiate_layer("image-sticker").expect("layer");
        let vm = ctrl.build_view_model(0);
        let ctx = egui::Context::default();
        crate::frontend::egui::theme::apply(&ctx);
        ctx.enable_accesskit();
        let mut shell = StudioShell::new();
        let mut data = shell_data();

        // Frame 1: baseline — the node exists from the first frame, silent
        // (no label/value), polite (the only in-scope producer class: the
        // informational layer reorder; Assertive arrives with the SinkState
        // producers — recorded residual).
        let mut pass = ShellPass::default();
        let out = testutil::headless_root(&ctx, 1475.0, 900.0, 1.0, Vec::new(), |ui| {
            shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &[], &mut pass);
        });
        let node = status_node(&out).expect("the status node exists from the first frame");
        assert_eq!(node.live(), Some(egui::accesskit::Live::Polite));
        assert_eq!(node.label(), None, "the node must start silent");
        assert_eq!(node.value(), None, "the node must start silent");

        // Frames 2–4: state churn — the NeedsSystemInstall retry countdown
        // ticks (advancing `now_ms`) while the node stays untouched: zero
        // announcements (the countdown never writes the producer field).
        for now_ms in [1_000, 2_000, 3_000] {
            data.sink_state = SinkState::NeedsSystemInstall {
                remediation: std::borrow::Cow::Borrowed(""),
            };
            data.now_ms = now_ms;
            let mut pass = ShellPass::default();
            let out = testutil::headless_root(&ctx, 1475.0, 900.0, 1.0, Vec::new(), |ui| {
                shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &[], &mut pass);
            });
            let node = status_node(&out).expect("the status node persists");
            assert_eq!(node.label(), None, "countdown churn must not announce");
            assert_eq!(node.value(), None, "countdown churn must not announce");
        }
        data.sink_state = SinkState::Ready;
        data.now_ms = 0;

        // Frame 5: keyboard reorder of the bottom row (Alt+↑) — the
        // transition announces ONCE: label AND value both carry the frozen
        // producer text.
        let bottom = &vm.layers[1];
        let bottom_name = layer_stack::humanize(&bottom.plugin_id);
        shell.layer_stack.roving_index = Some(1);
        ctx.memory_mut(|m| m.request_focus(egui::Id::new(("layer_row", first))));
        let mut pass = ShellPass::default();
        let out = testutil::headless_root(&ctx, 1475.0, 900.0, 1.0, alt_arrow_up(), |ui| {
            shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &[], &mut pass);
        });
        let expected = ctrl
            .strings()
            .moved_to_position(&bottom_name, 1, vm.layers.len());
        let node = status_node(&out).expect("the status node persists");
        assert_eq!(
            node.label(),
            Some(expected.as_str()),
            "the reorder transition must announce on the node's label"
        );
        assert_eq!(
            node.value(),
            Some(expected.as_str()),
            "the node's value must carry the same text (macOS announces on value change)"
        );
        assert_eq!(node.live(), Some(egui::accesskit::Live::Polite));
        // The producer field was taken-and-cleared (the take_reprobe
        // precedent): it never accumulates a stale announcement.
        assert_eq!(shell.layer_stack.last_announcement, None);

        // Frame 6: churn after the announcement — the retained text means no
        // change, so no re-announcement (transitions only).
        let mut pass = ShellPass::default();
        let out = testutil::headless_root(&ctx, 1475.0, 900.0, 1.0, Vec::new(), |ui| {
            shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &[], &mut pass);
        });
        let node = status_node(&out).expect("the status node persists");
        assert_eq!(
            node.label(),
            Some(expected.as_str()),
            "a churn frame must not clear or re-fire the announcement"
        );

        // Frame 7: a second transition (Alt+↓ back) announces the new text
        // once — the node flips to the new transition, never accumulates.
        let top = &vm.layers[0];
        let top_name = layer_stack::humanize(&top.plugin_id);
        shell.layer_stack.roving_index = Some(0);
        ctx.memory_mut(|m| m.request_focus(egui::Id::new(("layer_row", second))));
        let mut pass = ShellPass::default();
        let out = testutil::headless_root(&ctx, 1475.0, 900.0, 1.0, alt_arrow_down(), |ui| {
            shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &[], &mut pass);
        });
        let expected2 = ctrl
            .strings()
            .moved_to_position(&top_name, 2, vm.layers.len());
        let node = status_node(&out).expect("the status node persists");
        assert_eq!(
            node.label(),
            Some(expected2.as_str()),
            "the second transition must flip the node to its own text"
        );
        assert_eq!(node.value(), Some(expected2.as_str()));
    }

    /// A1 acceptance: a REAL screen-reader check. Manual — no screen reader
    /// exists on the headless host, and source-only tree review is NOT
    /// evidence (plan Task 14). Exact steps:
    ///
    /// 1. Build and run the real app:
    ///    `cargo run -p greencam-ui --features frontend-egui`
    /// 2. Linux: ensure the AT-SPI stack is up and Orca is running —
    ///    `gsettings set org.gnome.desktop.interface toolkit-accessibility true`
    ///    (GNOME) or start your session's a11y bus, then launch `orca`.
    /// 3. Focus a layer row in the Layers & Look rail and press `Alt+↑`.
    ///    Orca MUST speak "Moved <Layer> to position <n> of <total>" EXACTLY
    ///    ONCE (AT-SPI fires the announcement on the status node's label
    ///    change; the node carries label+value so Linux/Windows/macOS all
    ///    announce).
    /// 4. Let the app idle with a `NeedsSystemInstall` retry countdown
    ///    ticking: Orca MUST stay silent (the countdown never touches the
    ///    node — no per-second spam).
    /// 5. Where available, repeat on macOS (VoiceOver: value change) and
    ///    Windows (Narrator: name change).
    #[ignore = "manual screen-reader check — no screen reader on the headless host"]
    #[test]
    fn ux14_screen_reader_announcement_manual_check() {
        // Pre-flight: the mechanism is alive in the tree (node + polite +
        // silent). The listening itself cannot be automated here.
        let (_dir, mut ctrl) = controller_with_manifests();
        ctrl.instantiate_layer("tint-color");
        let vm = ctrl.build_view_model(0);
        let ctx = egui::Context::default();
        crate::frontend::egui::theme::apply(&ctx);
        ctx.enable_accesskit();
        let mut shell = StudioShell::new();
        let data = shell_data();
        let mut pass = ShellPass::default();
        let out = testutil::headless_root(&ctx, 1475.0, 900.0, 1.0, Vec::new(), |ui| {
            shell.run(ui, &ctrl, &vm, ctrl.strings(), &data, &[], &mut pass);
        });
        let node = status_node(&out).expect("the status node exists");
        assert_eq!(node.live(), Some(egui::accesskit::Live::Polite));
        eprintln!(
            "manual check: run the app under Orca (steps in the test doc \
             comment) and listen for the reorder announcement — fired once, \
             silent on countdown churn."
        );
    }
}
