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
        crate::frontend::egui::theme::apply(&ctx);
        // Stopgap: `theme::studio_text_styles()` omits `TextStyle::Button`,
        // which egui 0.35 resolves for every button/ComboBox/collapsing
        // header (panic otherwise). theme.rs is outside Task 9's scope; the
        // Task 11 shell must add the entry (or drop this line once it does).
        ctx.style_mut_of(egui::Theme::Dark, |style| {
            style.text_styles.insert(
                egui::TextStyle::Button,
                crate::frontend::egui::theme::body_font(),
            );
        });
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
}
