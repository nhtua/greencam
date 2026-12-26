//! [`UiCommand`] — the single input channel into the app core (M5 spec
//! §6.3). Frontends translate user intent into these commands;
//! `AppController::apply` (Task 6) translates commands into
//! [`crate::app::effect::AppEffect`]s.

use std::path::PathBuf;

use greencam_core::{ModelInputPreset, ParamValue};

/// Right studio rail active tab (`ui-ux.md` §2–§3).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum RightRailTab {
    #[default]
    Inspector,
    AiModels,
}

/// Target for the native `.onnx` model file picker (`spec.md` §6.6).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ModelPickerTarget {
    Rvm,
    CustomOnnx,
}

/// Active tab inside the Plugin Manager modal (`ui-ux.md` §3).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum PluginManagerTab {
    #[default]
    Marketplace,
    GitHub,
    Installed,
}

/// One user action or intent flowing frontend → app core.
#[derive(Clone, Debug)]
pub enum UiCommand {
    /// Select (or deselect with `None`) the edited layer; emitted by the
    /// foreground-first gizmo hit-test (spec §6.3).
    SelectLayer(Option<u64>),
    /// Set one layer param. File params carry `ParamValue::File(Some(path))`
    /// after the frontend resolved an `AppEffect::OpenPluginFilePicker`
    /// (spec §6.3).
    SetLayerParam {
        instance_id: u64,
        name: String,
        value: ParamValue,
    },
    /// Ask the controller to open the native file picker for a layer `file`
    /// param; answered with `AppEffect::OpenPluginFilePicker`.
    RequestLayerFilePick {
        instance_id: u64,
        param_name: String,
    },
    /// Move/resize a gizmo rect for a layer with paired `position` + `size`
    /// `vec2` params. Drags coalesce to ≤ 1 snapshot per frame boundary and
    /// 1 Undo step on `dragging == false` (spec §6.3, OPEN-UI-2).
    UpdateLayerRect {
        instance_id: u64,
        pos_param: String,
        pos: [f32; 2],
        size_param: String,
        size: [f32; 2],
        dragging: bool,
    },
    /// Toggle the aspect lock for a gizmo (a per-drag `Shift` unlocks
    /// transiently; this command is the persistent lock state).
    SetGizmoAspectLock { instance_id: u64, locked: bool },
    /// Look lifecycle action (load/save/save-as/revert/rename/delete).
    Look(LookAction),
    /// Reset one layer's params to their manifest defaults (undoable,
    /// emits an undo toast — spec §6.3).
    ResetLayerDefaults { instance_id: u64 },
    /// Reset every layer's params to their manifest defaults (undoable).
    ResetAllDefaults,
    /// Cancel any in-flight sink retry backoff (spec §6.4 `StopRetrying`).
    StopRetrying,
    /// Quit-flow answer from the unsaved-Look confirmation (spec §6.3).
    Quit(QuitChoice),
    // ---- M6 Model Manager & Right Rail commands (additive) ----
    /// Switch the Right Rail between `Inspector` and `AI Models`.
    SetRightRailTab(RightRailTab),
    /// Activate a downloaded or imported AI model (Device/View pref — never dirty).
    SelectModel(String),
    /// Start downloading a permissive catalog model on a background thread.
    DownloadModel(String),
    /// Cancel an in-flight model download or conversion.
    CancelModelDownload(String),
    /// Delete an installed model (drains active session first).
    DeleteModel(String),
    /// Re-run local `onnxsim` conversion on an already-imported `.onnx` model.
    ConvertModel(String),
    /// Re-export and convert the imported custom BEN3 checkpoint with explicit size and precision.
    ConvertCustom { input_side: u32, export_fp16: bool },
    /// Open the native `.onnx` file picker for RVM or custom models.
    RequestModelFilePick(ModelPickerTarget),
    /// Store or clear a validated RVM or custom `.onnx` path (never dirty).
    SetCustomModelPath {
        target: ModelPickerTarget,
        path: Option<PathBuf>,
    },
    /// Change the requested model-input preset (clamped to `M256` on CPU-EP).
    SetModelInputPreset(ModelInputPreset),
    /// Open an external HTTPS documentation/release URL in the system browser.
    OpenExternalUrl(String),
    /// Launch the user-initiated polkit system dependencies helper.
    LaunchSystemSetup,
    // ---- M5b Plugin Manager commands (additive) ----
    /// Start installing a plugin package from a public GitHub repository URL.
    StartPluginInstall {
        url: String,
        target_subpath: Option<String>,
    },
    /// Confirm selected plugin IDs from a staged multi-plugin repository.
    ConfirmRepoPluginSelection {
        job_id: u64,
        selected_ids: Vec<String>,
    },
    /// Discard a staged multi-plugin repository selection and clean `.staging/`.
    DiscardRepoPluginSelection { job_id: u64 },
    /// Cancel an in-flight plugin download or validation job.
    CancelPluginInstall { job_id: u64 },
    /// Hot-uninstall a user-installed plugin (strips active layers first).
    UninstallPlugin { plugin_id: String },
    /// Trigger on-demand update checks for installed remote plugins.
    CheckPluginUpdates,
    /// Cancel an in-flight update-check run.
    CancelPluginUpdateCheck,
    // ---- M7 Tier-2 Interactive Plugins (additive) ----
    /// Reset a trapped Tier-2 Wasm plugin and re-enable it.
    ResetTrappedPlugin(String),
}

/// Look lifecycle action carried by [`UiCommand::Look`].
#[derive(Clone, Debug)]
pub enum LookAction {
    /// Load a saved Look by slug (pushes Undo + undo toast, spec §6.3).
    Load { name: String },
    /// Save over an existing named Look; `"Default"` is read-only and
    /// redirects to [`LookAction::SaveAs`] (spec §6.3).
    Save { name: String },
    /// Save under a new name.
    SaveAs { name: String },
    /// Revert to the last saved state (pushes Undo + undo toast).
    Revert,
    /// Rename a saved Look.
    Rename { from: String, to: String },
    /// Delete a saved Look.
    Delete { name: String },
}

/// Answer to the unsaved-Look quit confirmation (spec §6.3 / ui-ux §5:
/// `"You have N unsaved changes in '<Look>'"` → Save & Quit | Discard & Quit
/// | Cancel).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QuitChoice {
    SaveAndQuit,
    DiscardAndQuit,
    Cancel,
}
