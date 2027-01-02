//! [`AppEffect`] — typed side effects returned by `AppController::apply`
//! (M5 spec §6.3). The shell/runtime executes them outside the frame tick;
//! the app core never touches the clipboard, dialogs, GPUs, or threads
//! directly.

use std::path::PathBuf;

use greencam_core::CaptureReq;

use crate::app::command::ModelPickerTarget;
use crate::app::port::OutputCmd;

/// One side effect for the shell/runtime to execute (exact frozen variant
/// set, spec §6.3, plus M6 Model Manager additive variants).
#[derive(Clone, Debug)]
pub enum AppEffect {
    /// Copy a remediation command to the clipboard
    /// (`extract_copyable_command` output).
    CopyToClipboard(String),
    /// Open the native out-of-tree RVM weights directory picker (`05` §3).
    OpenRvmDirPicker,
    /// Open the native file picker for a layer `file` param. Frontends
    /// execute this off the frame-tick and feed the result back as
    /// `UiCommand::SetLayerParam { value: ParamValue::File(Some(path)) }`
    /// (spec §6.3).
    OpenPluginFilePicker {
        instance_id: u64,
        param_name: String,
        extensions: Vec<String>,
    },
    /// Terminate the process (after any unsaved-Look confirmation).
    QuitNow,
    /// Launch the virtual-camera setup helper (M5:
    /// `vcam_setup_helper_available() == false`, so this is a reserved hook).
    LaunchVcamSetupHelper,
    /// Rebuild capture ingest for a new capture request (Capture Thread
    /// handoff, spec §6.5).
    ReconfigureCapture(CaptureReq),
    /// Forward an output-sink command to the Output Thread (spec §6.5).
    SendOutputCmd(OutputCmd),
    /// Open or focus the M10 macOS preview window (executed by Task 4).
    OpenPreviewWindow,
    /// Close the M10 preview window without stopping a real output sink.
    ClosePreviewWindow,
    /// Restore a shader quarantined after a TDR trap (spec §6.6).
    UnquarantineShader(String),
    // ---- M6 Model Manager side effects (additive) ----
    /// Open an external HTTPS URL in the user's system browser off the frame tick.
    OpenExternalUrl(String),
    /// Open the native file picker filtered strictly to `.onnx`.
    OpenModelFilePicker { target: ModelPickerTarget },
    /// Trigger a background HTTPS download for a catalog model ID.
    StartModelDownload(String),
    /// Cancel an in-flight model download by catalog ID.
    CancelModelDownload(String),
    /// Delete an installed model by catalog ID (drains active session first).
    DeleteModel(String),
    /// Notify the inference runtime to select/reload a model.
    SelectAiModel {
        model_id: String,
        user_path: Option<PathBuf>,
    },
    // ---- M5b Plugin Manager side effects (additive) ----
    /// Start a background plugin install from a public GitHub repository URL.
    StartPluginInstall {
        url: String,
        target_subpath: Option<String>,
    },
    /// Confirm selected plugin IDs from a staged multi-plugin repository.
    ConfirmRepoPluginSelection {
        job_id: u64,
        selected_ids: Vec<String>,
    },
    /// Discard a staged multi-plugin repository selection.
    DiscardRepoPluginSelection { job_id: u64 },
    /// Cancel an in-flight plugin install job.
    CancelPluginInstall { job_id: u64 },
    /// Finalize safe 1-frame-drain hot-uninstall for a plugin ID.
    UninstallPlugin { plugin_id: String },
    /// Start on-demand update checks for installed remote plugins.
    CheckPluginUpdates,
    /// Cancel an in-flight plugin update-check run.
    CancelPluginUpdateCheck,
    // ---- M7 Tier-2 Interactive Plugins (additive) ----
    /// Discard a trapped Tier-2 plugin's `wasmi::Store` and re-enable it.
    ResetTrappedPlugin(String),
    // ---- 2027 Quiet Broadcast Desk redesign (additive) ----
    /// Begin a native window drag from empty toolbar dead-space.
    DragWindow,
    /// Toggle native window zoom/maximize on toolbar double-click.
    ToggleWindowZoom,
}
