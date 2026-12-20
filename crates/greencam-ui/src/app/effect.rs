//! [`AppEffect`] — typed side effects returned by `AppController::apply`
//! (M5 spec §6.3). The shell/runtime executes them outside the frame tick;
//! the app core never touches the clipboard, dialogs, GPUs, or threads
//! directly.

use greencam_core::CaptureReq;

use crate::app::port::OutputCmd;

/// One side effect for the shell/runtime to execute (exact frozen variant
/// set, spec §6.3).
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
    /// Restore a shader quarantined after a TDR trap (spec §6.6).
    UnquarantineShader(String),
}
