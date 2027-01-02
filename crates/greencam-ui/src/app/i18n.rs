//! `StringTable` + i18n vocabulary (M5 plan Task 4, spec §6.4): the
//! 7 × 3 `(SinkState, HostPlatform)` remediation matrix byte-for-byte verbatim
//! from [`05` §5](../../../../docs/design/05-ui-and-virtual-camera.md) — which
//! `ui-ux.md` §4.2 rules authoritative over `01` §6 where the two differ
//! (macOS `NeedsSystemInstall`) — plus [`extract_copyable_command`], the Linux
//! `"Command failed?"` troubleshooting copy, the browser-cache advisory toast,
//! and every panel/widget label.
//!
//! Keys live in [`crate::app::keys::StrKey`] (leaf module, breaks the
//! view_model ↔ i18n DAG circularity). Framework-blind: zero egui imports
//! (`tests/ui_boundary_scan.rs`).

use greencam_core::{DeniedBy, HostPlatform, SinkState};

use crate::app::diagnostics::{CaptureClass, GateStatus};
use crate::app::keys::StrKey;

/// The single user-facing string table. Currently locale-less (English,
/// `05` §8 keyed-localization contract: panels hold zero inline literals);
/// the struct exists so a locale map can land additively later.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct StringTable;

impl StringTable {
    /// The built-in (only) table.
    #[must_use]
    pub fn new() -> Self {
        Self
    }

    /// One string per [`StrKey`]. Total: every key maps to a `&'static str`.
    ///
    /// The one deliberate exception is
    /// [`StrKey::RemediationProducerNotConnectedLinux`], which maps to the
    /// empty string: `ProducerNotConnected` is never raised on Linux (`01`
    /// §6, `05` §5), and [`Self::remediation`] reports `None` for that pair.
    #[must_use]
    pub fn get(&self, key: StrKey) -> &'static str {
        match key {
            // ---- 7 × 3 remediation matrix (05 §5, verbatim) ----
            StrKey::RemediationReadyLinux | StrKey::RemediationReadyMacOs | StrKey::RemediationReadyWindows => {
                "Virtual camera is live."
            }
            StrKey::RemediationPermissionDeniedLinux => {
                "Add the camera device: run `sudo usermod -aG video $USER`, then sign out and back in."
            }
            StrKey::RemediationPermissionDeniedMacOs => "Camera access denied — approve GreenCam in System Settings › Privacy & Security › Camera (macOS 13+; macOS 12 and earlier: Security & Privacy › Privacy › Camera), then relaunch.",
            StrKey::RemediationPermissionDeniedWindows => {
                "Turn on Settings › Privacy & security › Camera › Let desktop apps access your camera."
            }
            StrKey::RemediationNeedsSystemInstallLinux => {
                "`sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1`"
            }
            StrKey::RemediationNeedsSystemInstallMacOs => "Click **Allow** on the camera-extension prompt in System Settings › Privacy & Security (admin password required; the app must be Developer ID-signed, notarized and in `/Applications`), then switch GreenCam on under General › Login Items & Extensions › Camera Extensions, and restart GreenCam.",
            StrKey::RemediationNeedsSystemInstallWindows => "Register the GreenCam media source (`regsvr32 greencam_media_source.dll`, writes HKLM) — the installer does this; or require Windows 11 build 22000 or newer.",
            StrKey::RemediationDeviceBusyLinux | StrKey::RemediationDeviceBusyMacOs | StrKey::RemediationDeviceBusyWindows => {
                "The camera is in use by another app. Close it, then Retry."
            }
            StrKey::RemediationDeviceLostLinux | StrKey::RemediationDeviceLostMacOs | StrKey::RemediationDeviceLostWindows => {
                "The camera disappeared. Reconnect it — GreenCam is retrying on a timer, not in a loop."
            }
            // Never raised on Linux (01 §6, 05 §5) — empty placeholder; see
            // `Self::remediation`, which returns `None` for this pair.
            StrKey::RemediationProducerNotConnectedLinux => "",
            StrKey::RemediationProducerNotConnectedMacOs => "The camera extension is not ready yet. Allow it in System Settings › Privacy & Security and switch it on under General › Login Items & Extensions › Camera Extensions; GreenCam retries every 2 s.",
            StrKey::RemediationProducerNotConnectedWindows => {
                "Click Start in the I/O bar to bring up the virtual camera."
            }
            StrKey::RemediationGpuDeviceLostLinux | StrKey::RemediationGpuDeviceLostMacOs | StrKey::RemediationGpuDeviceLostWindows => {
                "The graphics device was lost. GreenCam is rebuilding pipelines and dropping frames; preview stays live."
            }

            // ---- Task 1 keys ----
            StrKey::CommandFailedTroubleshooting => "Module not found -> install `v4l2loopback-dkms` + kernel headers\nRequired key not available -> Secure Boot MOK signing required\nTemporary until reboot — add `/etc/modules-load.d/v4l2loopback.conf` & `/etc/modprobe.d/v4l2loopback.conf`",
            StrKey::BrowserCacheAdvisory => {
                "Virtual camera is live. Browsers cache the camera list — restart your browser if GreenCam does not appear."
            }

            // ---- I/O bar CTA + tallies (ui-ux §4.1/§4.2) ----
            StrKey::CtaStart => "Start",
            StrKey::CtaStop => "Stop",
            StrKey::CtaStopRetrying => "Stop retrying",
            StrKey::TallyPreviewOnly => "Preview only",
            StrKey::TallyVirtualCameraOn => "Virtual camera on",
            StrKey::PreviewWindowTitle => crate::app::preview_window::PREVIEW_WINDOW_TITLE,
            StrKey::TallyPreviewWindowOn => crate::app::preview_window::PREVIEW_WINDOW_TALLY,
            StrKey::TallyNeedsSystemInstall => "Needs System Install",
            StrKey::TallyPermissionDenied => "Permission Denied",
            StrKey::TallyCameraBusy => "Camera Busy",
            StrKey::TallyDisconnected => "Disconnected",
            StrKey::TallyConnecting => "Connecting",
            StrKey::BannerRecoveringGpu => "Recovering GPU…",
            StrKey::BannerGpuRecovered => "GPU Recovered — third-party shaders paused",
            StrKey::ActionReEnableAll => "Re-enable all",
            StrKey::ActionReEnableMayCrashAgain => "Re-enable (may crash again)",
            StrKey::SubjectCamera => "Camera:",
            StrKey::SubjectOutput => "Output:",
            StrKey::ActionCopy => "Copy",
            StrKey::FeedbackCopied => "Copied",
            StrKey::CopyCaption => "GreenCam never runs privileged commands automatically.",
            StrKey::ActionCheckAgain => "Check again",
            StrKey::ActionSetUpVirtualCamera => "Set Up Virtual Camera…",

            // ---- Layers & Look rail (ui-ux §4.3) ----
            StrKey::LookLabel => "Look",
            StrKey::ActionSave => "Save",
            StrKey::ActionSaveAs => "Save As…",
            StrKey::ActionRevert => "Revert",
            StrKey::ActionRename => "Rename",
            StrKey::ActionDelete => "Delete",
            StrKey::ActionAddLayer => "+ Add Layer",
            StrKey::MaxLayersReached => "Maximum 32 layers reached",
            StrKey::RequiresAiMattingM6 => "Requires AI Matting — available in M6",
            StrKey::AnchorForeground => "Foreground",
            StrKey::AnchorBackground => "Background",
            StrKey::StarterWarmTint => "+ Warm tint",
            StrKey::StarterAddSticker => "+ Add sticker",
            StrKey::MenuDuplicate => "Duplicate",
            StrKey::MenuMoveUp => "Move Up",
            StrKey::MenuMoveDown => "Move Down",
            StrKey::MenuMoveToTop => "Move to Top",
            StrKey::MenuMoveToBottom => "Move to Bottom",
            StrKey::MenuMeasureDelta => "Measure Δ",
            StrKey::MenuRemove => "Remove",
            StrKey::BadgeBundled => "Bundled",
            StrKey::BadgeUnverified => "Unverified",
            StrKey::DetailsDisclosure => "Details",
            StrKey::PillTrappedTdr => "Trapped (TDR)",
            StrKey::PillMissingPlugin => "Missing plugin",
            StrKey::PillDefaultsReset => "Defaults reset",

            // ---- Viewport stage (ui-ux §4.4) ----
            StrKey::ViewportGuides => "Guides",
            StrKey::ViewportCompare => "Compare",
            StrKey::MirrorDivergentCaption => "Preview mirrored · Output normal",
            StrKey::PlaceholderConnecting => "Connecting camera…",
            StrKey::PlaceholderNoCamera => "No camera connected — open Camera selector",

            // ---- Dynamic inspector (ui-ux §4.5) ----
            StrKey::SectionLayer => "Layer",
            StrKey::ControlEnabled => "Enabled",
            StrKey::ControlLayerOpacity => "Layer opacity",
            StrKey::ControlMaskScope => "Mask scope",
            StrKey::ScopeAll => "All",
            StrKey::ScopeBg => "BG",
            StrKey::ScopeFg => "FG",
            StrKey::ScopeM6Tooltip => "Requires Person Cutout (M6)",
            StrKey::AdvancedDisclosure => "Advanced",
            StrKey::FileChoose => "Choose File…",
            StrKey::FileClear => "Clear",
            StrKey::FileBuiltinPlaceholder => "Using built-in asset",
            StrKey::FileUnavailableWarning => "File unavailable — using default",
            StrKey::ActionResetAllDefaults => "Reset All to Defaults",

            // ---- Diagnostics (ui-ux §4.6) ----
            StrKey::DiagTabTiming => "Timing",
            StrKey::DiagTabEngine => "Engine",
            StrKey::DiagTabPlugins => "Plugins",
            StrKey::GatePillOver => "Over",

            // ---- Quit modal (ui-ux §5) ----
            StrKey::QuitSaveAndQuit => "Save & Quit",
            StrKey::QuitDiscardAndQuit => "Discard & Quit",
            StrKey::QuitCancel => "Cancel",

            // ---- M5 Task 10: Layers / Inspector / Diagnostics panels ----
            StrKey::SigmaLayers => "Σ layers",
            StrKey::BuiltinPersonCutout => "Person Cutout",
            StrKey::BuiltinBackgroundBlur => "Background Blur",
            StrKey::BadgeUnverifiedTooltip => {
                "Community plugin — not bundled with GreenCam and unsigned"
            }
            StrKey::Tier1Wgsl => "Tier 1 (WGSL)",
            StrKey::ToggleOn => "On",
            StrKey::ToggleOff => "Off",
            StrKey::AspectLock => "Aspect Lock",
            StrKey::RectPreviewCaption => {
                "Output coordinates — top-left anchor; drag directly on live preview or edit here"
            }
            StrKey::ClampHintMax => "Clamped to max",
            StrKey::ClampHintMin => "Clamped to min",
            StrKey::ModelModnet => "MODNet (Apache-2.0, default)",
            StrKey::AiModelSection => "AI Model",
            StrKey::MaskQualitySection => "Mask Quality",
            StrKey::ChooseRvmFolder => "Choose Weights Folder…",
            StrKey::ModelRvm => "RVM (User-loaded GPL-3.0)",
            StrKey::ModelM6Badge => "AI inference activates in M6 — 0.0 ms active",
            StrKey::MaskQualityFast => "Fast 256",
            StrKey::MaskQualityDetailed => "Detailed 512",
            StrKey::MatteEdgeSection => "MatteEdge",
            StrKey::MatteEdgeSharedCaption => "Shared cutout edge across all layers",
            StrKey::MatteFeatherRadius => "Feather radius",
            StrKey::MatteThreshold => "Threshold",
            StrKey::MatteSmooth => "Smooth",
            StrKey::MatteEdgeCaption => "Adjusts cutout edge softness in real time.",
            StrKey::StageCapture => "Capture",
            StrKey::StageUnpack => "Unpack",
            StrKey::StagePreprocess => "Preprocess",
            StrKey::StageInference => "Inference",
            StrKey::StageControl => "Control",
            StrKey::StageComposite => "Composite",
            StrKey::StagePack => "Pack",
            StrKey::StageOutput => "Output",
            StrKey::TotalActiveLabel => "Total Active",
            StrKey::UiCpuDeltaLabel => "UI CPU Delta",
            StrKey::UnattributedGpuLabel => "Unattributed GPU",
            StrKey::TimestampGpuPill => "GPU TIMESTAMP_QUERY",
            StrKey::TimestampCpuPill => "CPU estimate (OPEN-UI-10)",
            StrKey::GateOkLabel => "Performance OK",
            StrKey::GateNearLabel => "Near budget",
            StrKey::GateOverLabel => "Over budget",
            StrKey::UiDeltaLabel => "UI Δ",
            StrKey::VramLabel => "VRAM",
            StrKey::ActionDisable => "Disable",
            StrKey::EngineModel => "Model",
            StrKey::EngineModelInput => "Model input",
            StrKey::EngineEpChain => "EP chain",
            StrKey::EngineAiCaps => "AI capabilities",
            StrKey::EngineResolution => "Resolution",
            StrKey::EngineMirrorPreview => "Mirror preview",
            StrKey::EngineMirrorOutput => "Mirror output",
            StrKey::EpNoneM5 => "none — M5",
            StrKey::AiCapabilitiesNone => "none (0 ms)",
            StrKey::ModelDownloading => "Downloading…",
            StrKey::PipelineCacheLabel => "Pipeline cache",
            StrKey::PreviewDropsLabel => "Preview drops",
            StrKey::FpsShedsLabel => "30 fps sheds",
            StrKey::AssetBudgetExceededLabel => "Asset budget exceeded",

            // ---- M5 Task 9 (additive; see keys.rs) ----
            StrKey::IoBarCameraOutput => "Camera & Output",
            StrKey::CaptureModeLabel => "Capture Mode & FPS",
            StrKey::ResolutionLabel => "Resolution",
            StrKey::SegmentFit => "Fit",
            StrKey::SegmentFill => "Fill",
            StrKey::MirrorPreviewToggle => "Mirror Preview (self-view only)",
            StrKey::MirrorOutputToggle => "Mirror Output (virtual camera)",
            StrKey::UiScaleLabel => "UI Scale",
            StrKey::CaptureCodecRaw => "Raw YUYV",
            StrKey::CaptureCodecMjpg => "MJPG",
            StrKey::CaptureNegotiatedLabel => "Negotiated",
            StrKey::CommandFailedHeader => "Command failed?",
            StrKey::CadenceShedSuffix => "shed",
            StrKey::CadenceIdleSuffix => "idle",
            StrKey::A11yLivePreview => "Live camera preview",
            StrKey::A11yMirroredSuffix => "mirrored",
            StrKey::ActionUndo => "Undo",
            StrKey::MirrorDivergentCaptionReversed => "Preview normal · Output mirrored",
            StrKey::GlyphSettings => "⚙",
            StrKey::GlyphPlay => "▶",
            StrKey::GlyphStopSquare => "■",
            // UX-03 (Task 5, lead decision-2): U+2715 ✕ has no glyph in any
            // bundled font (runtime has_glyph gate → fallback box). Swapped to
            // U+00D7 ×, which the runtime charmap covers. The mod.rs
            // narrow-rails toggle renders this key as text, so the value fix
            // clears its box without touching that Wave-B-owned file.
            StrKey::GlyphCross => "×",
            StrKey::GlyphCircle => "○",
            StrKey::GlyphDot => "●",
            StrKey::GlyphWarn => "▲",
            StrKey::GlyphDenied => "⊘",
            StrKey::GlyphSpinner => "↻",
            StrKey::GlyphAlert => "⚠",
            // UX-03 (Task 5, lead decision-2): U+2713 ✓ has no bundled-font
            // coverage; the runtime has_glyph gate also rejects U+2714 ✔
            // (banned) and U+2716 ✖ (nondeterministic across runs — banned).
            // Swapped to U+221A √, runtime-confirmed covered and reading as a
            // check mark. host_banner still paints Icon::Check for the Copy
            // feedback; this keeps the frozen table render-safe if ever used.
            StrKey::GlyphCheck => "√",
            StrKey::SinkPreviewName => "Preview (In-App)",
            StrKey::SinkVirtualCameraName => "Virtual Camera",
            StrKey::QuitSaveFailedIo => {
                "Could not save the Look — your changes are still open. Try again, or choose Discard & Quit."
            }
            StrKey::QuitSaveFailedDefault => {
                "The \"Default\" Look is read-only — enter a new name to Save & Quit."
            }
            StrKey::QuitSaveAsNameLabel => "Save as name",
            // Finding 47: blend-mode radio labels — manifest TOML technical
            // identifiers, not localized copy (byte-for-byte as written).
            StrKey::BlendSrcOver => "SrcOver",
            StrKey::BlendAdditive => "Additive",
            StrKey::BlendReplace => "Replace",
            // Finding 47: Vec2Rect synchronized field identifiers — the
            // former lint exception is gone; these mirror ui-ux.md naming.
            StrKey::AxisFieldX => "X",
            StrKey::AxisFieldY => "Y",
            StrKey::AxisFieldW => "W",
            StrKey::AxisFieldH => "H",
            StrKey::SettingsLoadFailed => {
                "Settings could not be read — defaults applied. Your settings file was left untouched."
            }

            // ---- M5 UX remediation Task 1 frozen copy (additive) ----
            StrKey::CtaStarting => "Starting…",
            StrKey::SelectCamera => "Select camera",
            StrKey::SelectOutput => "Select output",
            StrKey::StudioPanels => "Studio panels",
            StrKey::DefaultReadOnlySaveCopy => {
                "Default is read-only. Enter a name to save a copy."
            }
            StrKey::AiMattingM6Notice => "AI matting arrives in M6",
            StrKey::OutputFitLabel => "Output fit",
            StrKey::OutputFitContain => "Fit (whole frame)",
            StrKey::OutputFitCover => "Fill (center-crop)",
            StrKey::FitWindowToPreview => "Fit window to preview",
            StrKey::A11yDrag => "Drag",
            StrKey::A11yLayerMenu => "Layer menu",
            StrKey::A11yExpand => "Expand",
            StrKey::A11yCollapse => "Collapse",
            StrKey::A11yClose => "Close",
            StrKey::A11yLookMenu => "Look menu",
            StrKey::A11yResize => "Resize",
            // M5 UX remediation Task 12 (UX-09; lead-approved additive key).
            // The em-dash is verified against the runtime charmap by the
            // ux03 frozen-copy gate; the colon variant is the fallback.
            StrKey::WindowFitLimited => "Window fit limited — the preview stays centered.",
            StrKey::LookFileNameLabel => "File name:",
            // ---- M6 Task 10 (additive; see keys.rs) ----
            StrKey::RightRailInspector => "Inspector",
            StrKey::RightRailAiModels => "AI Models",
            StrKey::AiEngineSection => "AI Engine",
            StrKey::MattingModelsHeader => "Matting Models",
            StrKey::AiModelsZeroBundledNote => "Stored in user data (0 bundled)",
            StrKey::AiStatusIdle => "Idle · 0.0 ms — add a matting layer",
            StrKey::AiStatusLoading => "Loading / compiling model…",
            StrKey::BiRefNetAmdWarning => "not compatible with AMD GPU",
            StrKey::LayerRequiresMattingModelNotice => {
                "This plugin requires a matting model. Please go to the AI Models tab to activate one."
            }
            StrKey::AiStatusCpuFallback => "CPU fallback",
            StrKey::M256ClampBadge => "M256 clamp (CPU-EP)",
            StrKey::AiMissingModelTitle => "AI Model Required",
            StrKey::AiMissingModelBody => {
                "Matting needs a downloaded AI model (none are bundled)."
            }
            StrKey::ActionOpenAiModels => "Open AI Models",
            StrKey::ActionSetup => "Setup",
            StrKey::AiSharedFooterIdle => "AI idle (0.0 ms)",
            StrKey::ModelTierBestQuality => "Best Quality",
            StrKey::ModelTierFast => "Fast",
            StrKey::ModelTierBalanced => "Balanced",
            StrKey::ModelTierLowTier => "Low-Tier",
            StrKey::ModelActionDownload => "Download",
            StrKey::ModelActionCancel => "Cancel",
            StrKey::ModelActionUse => "Activate",
            StrKey::ModelActionDisable => "Disable",
            StrKey::ModelActionDelete => "Delete",
            StrKey::ModelActionConfirm => "Confirm",
            StrKey::ModelActionRetry => "Retry",
            StrKey::ModelStateActive => "Active",
            StrKey::ModelStateVerifying => "Verifying SHA-256…",
            StrKey::ModelSuitabilityDgpuWarning => {
                "dGPU required — expect slow updates on CPU; PP-HumanSegV2-Lite recommended."
            }
            StrKey::ModelSuitabilityBalancedWarning => {
                "Balanced model — PP-HumanSegV2-Lite recommended on CPU."
            }
            StrKey::RvmCardTitle => "RVM (Robust Video Matting)",
            StrKey::RvmAttribution => "PeterL1n/RobustVideoMatting · Manual .onnx import",
            StrKey::RvmLicenseNotice => greencam_ai::catalog::RVM_LICENSE_NOTICE,
            StrKey::RvmRecommendedFiles => {
                "Recommended: rvm_mobilenetv3_fp16.onnx / fp32.onnx"
            }
            StrKey::RvmGoToDownload => "Go to download",
            StrKey::RvmImportOnnx => "Import .onnx file…",
            StrKey::RvmChangeFile => "Change…",
            StrKey::RvmPthRejected => {
                "PyTorch .pth checkpoints are not supported — import an .onnx export instead."
            }
            StrKey::RvmRecurrentBadge => "Recurrent (EMA off)",
            StrKey::CustomOnnxDisclosure => "Custom .onnx model (advanced)",
            StrKey::CustomOnnxBrowse => "Browse .onnx…",
            StrKey::CustomOnnxNone => "Path: <none>",
            StrKey::CutoutEdgeSection => "Cutout Edge",
            StrKey::CutoutEdgeNoReloadCaption => {
                "Adjusts cutout edge live without reloading AI."
            }
            StrKey::StagePostprocess => "Postprocess",
            StrKey::DiagActiveEp => "Active EP",
            StrKey::DiagCapabilities => "Capabilities",
            StrKey::DiagActiveModel => "Active Model",
            StrKey::DiagDigest => "Digest",
            StrKey::DiagMaskPipeline => "Mask Pipeline",
            StrKey::DiagMaskClamp => "Mask Clamp",
            StrKey::DiagLastWarmup => "Last Warmup",
            StrKey::DiagWarmupExcluded => "excluded",
            StrKey::DiagNoGpuProvider => "GPU provider: none (CPU fallback)",
            StrKey::DiagDecoupled30Hz => "30 Hz decoupled",
            StrKey::ActionResetAllLayers => "Reset All Layers to Defaults",
            StrKey::ActionInstallSystemDeps => "Install System Dependencies…",
            StrKey::MenuTools => "Menu",
            StrKey::MenuModels => "Models",
            StrKey::MenuPlugins => "Plugins",
            StrKey::MenuDoctor => "Doctor",
            StrKey::MenuHelp => "Help",
            StrKey::SetupModalTitle => "System Dependencies Setup",
            StrKey::SetupModalIntro => {
                "GreenCam checks your system and installs only the missing packages."
            }
            StrKey::SetupModalOsLabel => "System",
            StrKey::SetupModalKernelLabel => "Kernel",
            StrKey::SetupModalGpuLabel => "GPU",
            StrKey::SetupModalVcamLabel => "Virtual Camera (v4l2loopback)",
            StrKey::SetupModalOrtLabel => "AI Runtime",
            StrKey::SetupModalPythonLabel => "Python 3 (venv)",
            StrKey::SetupModalPythonToolsLabel => "ONNX tools (onnx / onnxsim)",
            StrKey::SetupModalNoPasswordNote => {
                "Everything missing installs for your user only — no administrator password is required."
            }
            StrKey::SetupModalReady => "Ready",
            StrKey::SetupModalMissing => "Missing",
            StrKey::SetupModalPasswordLabel => "Admin password",
            StrKey::SetupModalPasswordHint => "Leave blank to try system popup (pkexec)",
            StrKey::SetupModalCommandLabel => "Planned commands",
            StrKey::SetupModalInstallNow => "Install Now",
            StrKey::SetupModalReprobe => "Re-check",
            StrKey::SetupModalInstalling => "Installing…",
            StrKey::SetupModalLogsLabel => "Installation log",
            StrKey::SetupModalClose => "Close",
            StrKey::SetupModalHomebrewMissing => {
                "Python 3 needs Homebrew, which is not installed. Install Homebrew from https://brew.sh with this command in Terminal, then click Re-check:"
            }
            StrKey::SetupModalHomebrewInstallCommand => {
                r#"/bin/bash -c "$(curl -fsSL https://raw.githubusercontent.com/Homebrew/install/HEAD/install.sh)""#
            }
            StrKey::SetupModalWingetMissing => {
                "Python 3.12 needs winget (App Installer), which was not found. Install Python 3.12 from python.org (check \"Add python.exe to PATH\"), then click Re-check:"
            }
            StrKey::SetupModalWingetInstallCommand => "https://www.python.org/downloads/windows/",
            StrKey::UpdateAvailableLabel => "Update available",
            StrKey::HelpButtonLabel => "? Help",
            StrKey::HelpButtonTooltip => "Help & Documentation (GitHub)",
            StrKey::FileSearchGif => "Search GIF",
            StrKey::GifModalTitle => "Search GIF on GIPHY",
            StrKey::GifModalSearchHint => "Search GIPHY…",
            StrKey::GifModalSearchButton => "Search",
            StrKey::GifModalTabGifs => "GIFs",
            StrKey::GifModalTabStickers => "Stickers",
            StrKey::GifModalTabDownloaded => "Downloaded",
            StrKey::GifModalNoDownloaded => {
                "No downloaded GIFs yet. Search GIPHY and click a GIF to save it here."
            }
            StrKey::GifModalDelete => "Delete",
            StrKey::GifModalDeleteOk => "OK",
            StrKey::GifModalDeleteCancel => "Cancel",
            StrKey::GifModalDeleteHint => "Select images to delete:",
            StrKey::GifModalPromptEmpty => "Enter a keyword and press Enter to search GIPHY.",
            StrKey::GifModalSearching => "Searching GIPHY…",
            StrKey::GifModalNoResults => "No GIFs found for that query.",
            StrKey::GifModalLoadMore => "Load more",
            StrKey::GifModalLoadingMore => "Loading more…",
            StrKey::GifModalDownloading => "Downloading GIF…",
            StrKey::GifModalAttribution => "Powered by GIPHY",
            StrKey::GifModalClose => "Close",
            // ---- Wi-Fi phone camera companion (additive; see keys.rs) ----
            StrKey::PlaceholderWaitingForCamera => "Waiting for camera to start",
            StrKey::WifiModalTitle => "Stream from Phone over Wi-Fi",
            StrKey::WifiStep1Title => "1. Scan QR Code",
            StrKey::WifiStep1Body => {
                "Scan with your phone camera or open the URL below on the same Wi-Fi network."
            }
            StrKey::WifiBrowserRecommendation => {
                "Recommended: Chrome (Android) or Safari (iOS). Firefox Mobile can lag on longer streams."
            }
            StrKey::WifiStep2Title => "2. Accept Certificate Warning",
            StrKey::WifiStep2Explain => {
                "Browsers require HTTPS for camera access. GreenCam generates a local self-signed certificate so video stays on your Wi-Fi network."
            }
            StrKey::WifiStep2IosSteps => "iOS Safari: Show Details > visit this website.",
            StrKey::WifiStep2AndroidSteps => "Android Chrome: Advanced > Proceed.",
            StrKey::WifiStep3Title => "3. Connected",
            StrKey::WifiStep3Waiting => "Waiting for phone…",
            StrKey::WifiStep3Paired => "Paired",
            StrKey::WifiPairAnotherSession => "Pair another session",
            StrKey::WifiCopyUrl => "Copy URL",
            StrKey::WifiCopied => "Copied",
            StrKey::WifiNetworkInterface => "Network interface",
            StrKey::WifiShowQrButton => "Show QR Code",
            StrKey::WifiCancelButton => "Cancel",
            StrKey::WifiRegeneratePin => "New PIN",
            StrKey::WifiPortraitVcamFallback => {
                "Virtual camera rejected portrait resolution — showing preview only."
            }
            StrKey::ModelModalTitle => "AI Model Manager",
            StrKey::ModelModalIntro => "Review model details, download weights, and run local ONNX optimization for GPU compatibility.",
            StrKey::ModelModalTierLabel => "Tier",
            StrKey::ModelModalLicenseLabel => "License",
            StrKey::ModelModalInputLabel => "Input Resolution",
            StrKey::ModelModalSizeLabel => "Download Size",
            StrKey::ModelModalOptimizeLabel => "Post-Download",
            StrKey::ModelModalOptimizeOnnxsim => {
                "Local onnxsim graph optimization (required for AMD MIGraphX)"
            }
            StrKey::ModelModalOptimizeNone => "Direct ONNX (no conversion needed)",
            StrKey::ModelModalStatusLabel => "Status",
            StrKey::ModelModalLogsLabel => "Activity log",
            StrKey::ModelModalDownloadAndOptimize => "Download & Optimize",
            StrKey::ModelModalClose => "Close",
            StrKey::ModelActionOpenManager => "Open Model Manager…",
            StrKey::ModelActionSetup => "Setup…",
            StrKey::ModelActionManage => "Manage…",
            StrKey::ModelActionViewProgress => "View Progress…",
            StrKey::ModelStateConverting => "Optimizing (onnxsim)…",
            StrKey::ModelActionConvert => "Convert",
            StrKey::ModelModalCustomTitle => "Custom .onnx",
            StrKey::ModelModalOptimizeAutoImport => {
                "Auto-runs local onnxsim optimization on import (static shapes for MIGraphX)"
            }
            StrKey::ModelModalCustomLicense => "Custom",
            StrKey::ModelModalRvmInputResolutions => "256×256 · 512×512",
            // ---- M5b Plugin Manager (additive; see keys.rs) ----
            StrKey::PluginModalTitle => "Plugin Manager",
            StrKey::PluginModalSubtitle => "Browse Verified plugins or install from GitHub.",
            StrKey::PluginActionManage => "Manage Plugins",
            StrKey::PluginModalClose => "Close",
            StrKey::PluginTabMarketplace => "Marketplace",
            StrKey::PluginTabGitHub => "GitHub",
            StrKey::PluginTabInstalled => "Installed",
            StrKey::BadgeVerified => "Verified",
            StrKey::BadgeVerifiedTooltip => "Verified plugin from the GreenCam Marketplace",
            StrKey::PluginSourceGitHub => "GitHub",
            StrKey::PluginAiMattingBadge => "AI: matting",
            StrKey::PluginBadgeRejected => "Rejected",
            StrKey::PluginBadgeTrapped => "Trapped",
            StrKey::PluginMarketplaceComingSoonTitle => "GreenCam Marketplace — Coming Soon",
            StrKey::PluginMarketplaceComingSoonBody => {
                "Verified plugins will be available to browse and install here soon."
            }
            StrKey::PluginMarketplaceInstallFromGitHub => "Install from GitHub URL",
            StrKey::PluginGitHubSectionTitle => "INSTALL FROM PUBLIC GITHUB REPOSITORY",
            StrKey::PluginGitHubUrlPlaceholder => "https://github.com/owner/repo",
            StrKey::PluginGitHubUrlHint => {
                "Public repositories only. Downloads from the repository's main or master branch. Plugins installed from GitHub are marked Unverified."
            }
            StrKey::PluginActionInstall => "Install",
            StrKey::PluginInvalidUrlReleaseHint => {
                "Release/tag URLs are not supported yet — paste the repository URL (main or master branch)."
            }
            StrKey::PluginInvalidUrlGeneric => {
                "Enter a public HTTPS GitHub repository URL (https://github.com/owner/repo)."
            }
            StrKey::PluginRiskWarningTitle => "UNVERIFIED THIRD-PARTY PLUGIN",
            StrKey::PluginRiskWarningBody => {
                "GreenCam has not reviewed or verified this plugin. It installs from the repository's live main or master branch, which can change at any time. Inspect the repository before downloading."
            }
            StrKey::PluginRiskWarningSandboxNote => {
                "Plugins have no filesystem or network access."
            }
            StrKey::PluginRiskWarningAckCheckbox => {
                "I understand this plugin is unverified and accept the risk."
            }
            StrKey::PluginActionOpenRepository => "Open repository",
            StrKey::PluginActionDownloadAndInstall => "Download & Install",
            StrKey::PluginActionCancel => "Cancel",
            StrKey::PluginPhaseDownloadingTitle => "DOWNLOADING & VALIDATING",
            StrKey::PluginPhaseValidating => "Extracting & verifying shaders…",
            StrKey::PluginPhaseInstalling => "Finishing install…",
            StrKey::PluginLogsLabel => "Logs",
            StrKey::PluginInstallCancelDisabledTooltip => "Finishing atomic install…",
            StrKey::PluginSelectTitle => "SELECT PLUGINS FROM REPOSITORY",
            StrKey::PluginActionSelectAll => "Select All",
            StrKey::PluginActionSelectNone => "Select None",
            StrKey::PluginActionInstallSelected => "Install Selected",
            StrKey::PluginAlreadyInstalledWillUpdate => "Already installed (will update)",
            StrKey::PluginDisabledRowSuffix => "(disabled)",
            StrKey::PluginInstalledReadyTitle => "INSTALLED & READY TO USE",
            StrKey::PluginActionAddLayer => "+ Add Layer",
            StrKey::PluginActionViewInInstalled => "View in Installed",
            StrKey::PluginActionInstallAnother => "Install Another",
            StrKey::PluginCancelledNotice => "Install cancelled.",
            StrKey::PluginActionTryAgain => "Try Again",
            StrKey::PluginActionDismiss => "Dismiss",
            StrKey::PluginFilterLabel => "Filter installed:",
            StrKey::PluginSearchPlaceholder => "Search by name, publisher, or id…",
            StrKey::PluginActionClearFilter => "Clear filter",
            StrKey::PluginNoCommunityPluginsCaption => {
                "No community plugins installed yet — switch to GitHub to install one."
            }
            StrKey::PluginNoDescription => "No description provided.",
            StrKey::PluginUnknownDeveloper => "Unknown developer",
            StrKey::PluginUserPluginsDirLabel => "User plugins dir:",
            StrKey::PluginActionOpenRepo => "Open Repo",
            StrKey::PluginTier1Wgsl => "Tier 1 WGSL",
            StrKey::PluginTier2Wasm => "Tier 2 Wasm",
            StrKey::PluginDetailsInstalledOn => "Installed",
            StrKey::PluginDetailsBranch => "Branch",
            StrKey::PluginDetailsSha256 => "SHA-256",
            StrKey::PluginActionCheckUpdates => "Check Updates",
            StrKey::PluginUpdateChecking => "Checking…",
            StrKey::PluginUpdateUpToDate => "Up to date",
            StrKey::PluginUpdateAvailable => "Update available",
            StrKey::PluginActionUpdate => "Update",
            StrKey::PluginUpdateCheckFailed => "Check failed",
            StrKey::PluginUpdateRateLimited => {
                "GitHub rate limit reached — remaining update checks were paused."
            }
            StrKey::PluginActionUninstall => "Uninstall",
            StrKey::PluginActionConfirmUninstall => "Confirm Uninstall",
            StrKey::PluginErrorTitle => "INSTALL FAILED",
            StrKey::PluginErrorBundledCollision => {
                "This plugin ID matches a bundled GreenCam plugin. The bundled plugin was left unchanged."
            }
            // ---- M7 Tier-2 Interactive Plugins (additive; see keys.rs) ----
            StrKey::Tier2WasmBadge => "Wasm",
            StrKey::Tier2IdleZeroGpu => "Idle (0 ms GPU)",
            StrKey::Tier2TrappedClickReset => "Trapped — Click to reset",
            StrKey::PluginTrappedBannerTitle => "Plugin paused after a runtime fault",
            StrKey::PluginResetAndReenable => "Reset & Re-enable",
            StrKey::StageControlWasm => "Control (Wasm)",
            StrKey::PluginDiagTraps => "Traps",
            StrKey::PluginDiagOverruns => "Overruns",
            StrKey::BlendFixedByShader => "fixed by shader",
            StrKey::ModelModalHeavyConvertWarning => "First-time setup runs heavy local conversion and GPU compilation (it can take several minutes). Your computer may feel slow or briefly unresponsive — keep this window open until it finishes.",
            // ---- Diagnostics Log View (additive; see keys.rs) ----
            StrKey::DiagLogsHeading => "Logs",
            StrKey::DiagLogsEnable => "Enable",
            StrKey::DiagLogsDisable => "Disable",
            StrKey::DiagLogsClear => "Clear",
            StrKey::DiagLogsLevelsLabel => "Levels:",
            StrKey::DiagLogsChannelsLabel => "Channels:",
            StrKey::DiagLogsLevelError => "Error",
            StrKey::DiagLogsLevelInfo => "Info",
            StrKey::DiagLogsLevelDebug => "Debug",
            StrKey::DiagLogsChannelAi => "AI",
            StrKey::DiagLogsChannelGpu => "GPU",
            StrKey::DiagLogsChannelIo => "I/O",
            StrKey::DiagLogsChannelPlugin => "Plugins",
            StrKey::DiagLogsChannelUi => "UI",
            StrKey::DiagLogsChannelOrt => "ORT",
            StrKey::DiagLogsChannelPluginGuest => "Plugin Guest",
            StrKey::DiagLogsDisabledHint => "Logging disabled (no logs collected).",
            StrKey::DiagLogsEmptyHint => "No logs collected yet.",
            // ---- 2027 Quiet Broadcast Desk redesign (additive; see keys.rs) ----
            StrKey::AppearanceLabel => "Appearance",
            StrKey::AppearanceSystem => "System",
            StrKey::AppearanceLight => "Light",
            StrKey::AppearanceDark => "Dark",
            StrKey::ToolbarModels => "Models",
            StrKey::ToolbarPlugins => "Plugins",
            StrKey::ToolbarMoreTools => "More tools",
            StrKey::ToolbarSave => "Save",
            StrKey::DiagPerformanceOkShort => "Performance OK",
        }
    }

    /// The verbatim remediation string for one `(SinkState, DeniedBy,
    /// HostPlatform)` tuple (`05` §5). `denied_by` is accepted but does not
    /// select the string: `PermissionDenied` prints its `DeniedBy` detail
    /// (`policy` / `portal` / `tcc` / `consent`) *beside* this string (`05`
    /// §5), it never changes it.
    ///
    /// Returns `None` exactly when no verbatim copy exists: Linux
    /// `ProducerNotConnected` (never raised) and `HostPlatform::Unknown`.
    #[must_use]
    pub fn remediation(
        &self,
        state: &SinkState,
        denied_by: Option<DeniedBy>,
        platform: HostPlatform,
    ) -> Option<&'static str> {
        // The DeniedBy detail is rendered beside the string by the panel;
        // the string itself is selected by (state, platform) only.
        let _ = denied_by;
        let keys = match state {
            SinkState::Ready => [
                StrKey::RemediationReadyLinux,
                StrKey::RemediationReadyMacOs,
                StrKey::RemediationReadyWindows,
            ],
            SinkState::PermissionDenied { .. } => [
                StrKey::RemediationPermissionDeniedLinux,
                StrKey::RemediationPermissionDeniedMacOs,
                StrKey::RemediationPermissionDeniedWindows,
            ],
            SinkState::NeedsSystemInstall { .. } => [
                StrKey::RemediationNeedsSystemInstallLinux,
                StrKey::RemediationNeedsSystemInstallMacOs,
                StrKey::RemediationNeedsSystemInstallWindows,
            ],
            SinkState::DeviceBusy => [
                StrKey::RemediationDeviceBusyLinux,
                StrKey::RemediationDeviceBusyMacOs,
                StrKey::RemediationDeviceBusyWindows,
            ],
            SinkState::DeviceLost => [
                StrKey::RemediationDeviceLostLinux,
                StrKey::RemediationDeviceLostMacOs,
                StrKey::RemediationDeviceLostWindows,
            ],
            SinkState::ProducerNotConnected => [
                // Never raised on Linux (01 §6, 05 §5) — the empty placeholder
                // key exists only to keep `get()` total; `None` below reports
                // the absence honestly.
                StrKey::RemediationProducerNotConnectedLinux,
                StrKey::RemediationProducerNotConnectedMacOs,
                StrKey::RemediationProducerNotConnectedWindows,
            ],
            SinkState::GpuDeviceLost => [
                StrKey::RemediationGpuDeviceLostLinux,
                StrKey::RemediationGpuDeviceLostMacOs,
                StrKey::RemediationGpuDeviceLostWindows,
            ],
        };
        let key = match platform {
            HostPlatform::Linux => keys[0],
            HostPlatform::MacOs => keys[1],
            HostPlatform::Windows => keys[2],
            // No verbatim copy exists for an unknown platform.
            HostPlatform::Unknown => return None,
        };
        if key == StrKey::RemediationProducerNotConnectedLinux {
            return None;
        }
        Some(self.get(key))
    }

    /// `"retrying in Ns"` countdown line (`05` §5; countdown ticks are never
    /// AccessKit-announced, ui-ux §5).
    #[must_use]
    pub fn retry_countdown(&self, seconds: u32) -> String {
        format!("retrying in {seconds}s")
    }

    /// Inspector: `"Model native: W×H"`.
    #[must_use]
    pub fn model_native(&self, w: u32, h: u32) -> String {
        format!("Model native: {w}×{h}")
    }

    /// Inspector: `"Model native: W×H (overrides N)"`.
    #[must_use]
    pub fn model_native_overrides(&self, w: u32, h: u32, input: u32) -> String {
        format!("Model native: {w}×{h} (overrides {input})")
    }

    /// Model card: `"Downloading… N%"`.
    #[must_use]
    pub fn model_downloading_pct(&self, pct: u32) -> String {
        format!("Downloading… {pct}%")
    }

    /// Diagnostics AI-capabilities value: `"matting (lag N)"`.
    #[must_use]
    pub fn matting_lag(&self, lag: impl std::fmt::Display) -> String {
        format!("matting (lag {lag})")
    }

    /// Inline undo toast after `LoadLook`/`Revert` (ui-ux §4.3: `"Loaded
    /// 'Studio' — Undo"`; the Undo affordance itself is the panel's).
    #[must_use]
    pub fn undo_loaded_toast(&self, look_name: &str) -> String {
        format!("Loaded '{look_name}' — Undo")
    }

    /// One-shot notice toast when Add Layer cannot instantiate the plugin
    /// (final-review finding 2: the failure surfaces, never vanishes).
    #[must_use]
    pub fn layer_add_failed(&self, plugin_id: &str) -> String {
        format!("Could not add layer '{plugin_id}' — plugin is not registered")
    }

    /// Unsaved-Look quit prompt (ui-ux §5: `"You have N unsaved changes in
    /// '<Look>'"`).
    #[must_use]
    pub fn unsaved_changes_prompt(&self, count: usize, look_name: &str) -> String {
        format!("You have {count} unsaved changes in '{look_name}'")
    }

    /// M5 UX remediation Task 1 frozen variant (plan item 4): the
    /// undo-depth prompt replaced by the review's preferred copy (review
    /// :200: `"Unsaved changes to '<Look>'."`). Masked at runtime, so it is
    /// a formatter — `get()` stays total over `&'static str`.
    #[must_use]
    pub fn unsaved_changes_to(&self, look_name: &str) -> String {
        format!("Unsaved changes to '{look_name}'")
    }

    /// M5 UX remediation Task 1 frozen tally variant (plan item 4 / review
    /// :55): `"Virtual camera on — <sink>"` shown only when that sink is
    /// actually live. Reuses [`StrKey::TallyVirtualCameraOn`] for the static
    /// prefix; the sink name is data, so this is a formatter.
    #[must_use]
    pub fn tally_virtual_camera_on_sink(&self, sink_name: &str) -> String {
        format!("{} — {sink_name}", self.get(StrKey::TallyVirtualCameraOn))
    }

    /// One-time Load notice for a corrupt / schema-drifted / unreadable
    /// saved Look (finding 26): the file was left untouched; loading it
    /// again is the explicit acknowledgment that replaces it.
    #[must_use]
    pub fn load_issue_notice(&self, look_name: &str, detail: &str) -> String {
        format!(
            "The saved Look \"{look_name}\" could not be loaded ({detail}). \
             It was left untouched — load it again to replace it with an empty Look."
        )
    }

    /// Short human detail for a [`crate::app::persistence::LoadIssue`]
    /// (finding 26 notice mask).
    #[must_use]
    pub fn load_issue_detail(&self, issue: crate::app::persistence::LoadIssue) -> &'static str {
        use crate::app::persistence::LoadIssue;
        match issue {
            LoadIssue::Corrupt => "the file is corrupt",
            LoadIssue::SchemaDrift => "its schema version differs",
            LoadIssue::Io => "the file could not be read",
        }
    }

    /// Empty-state caption (ui-ux §4.3: `"Showing your camera unchanged.
    /// Add plugins to layers below. (0.0 ms effects)"`).
    #[must_use]
    pub fn empty_state_card(&self, cost_ms: f32) -> String {
        format!(
            "Showing your camera unchanged. Add plugins to layers below. ({cost_ms:.1} ms effects)"
        )
    }

    /// Layer-count header (ui-ux §4.3: `"3 layers (2 on)"`).
    #[must_use]
    pub fn layer_count(&self, total: usize, enabled: usize) -> String {
        format!("{total} layers ({enabled} on)")
    }

    /// The full performance-gate pill line (ui-ux §4.6: `"Performance OK —
    /// 7.1 of 11.5 ms budget"` / `"Near budget — 19.8 of 22.0 ms (MJPG 30Hz)"`).
    /// The status glyph (●/▲/✕) is drawn by the panel; the capture-class
    /// annotation names the budget ruler (AM-25: a gate is never quoted
    /// without naming it).
    #[must_use]
    pub fn gate_pill(
        &self,
        status: GateStatus,
        used_ms: f32,
        budget_ms: f32,
        class: CaptureClass,
    ) -> String {
        let label = match status {
            GateStatus::Ok => self.get(StrKey::GateOkLabel),
            GateStatus::NearBudget => self.get(StrKey::GateNearLabel),
            GateStatus::OverBudget => self.get(StrKey::GateOverLabel),
        };
        match class {
            CaptureClass::RawYuv => {
                format!("{label} — {used_ms:.1} of {budget_ms:.1} ms budget")
            }
            CaptureClass::Mjpg30Hz => {
                format!("{label} — {used_ms:.1} of {budget_ms:.1} ms (MJPG 30Hz)")
            }
        }
    }

    /// The clickable-`Over` detail line (ui-ux §4.6: `"Heaviest: Tint Color
    /// (4.1 ms)"`; the `[Disable]` affordance is the panel's button).
    #[must_use]
    pub fn heaviest_label(&self, name: &str, ms: f32) -> String {
        format!("Heaviest: {name} ({ms:.1} ms)")
    }

    /// Keyboard-reorder announcement (ui-ux §4.3: `"Moved Tint Color to
    /// position 2 of 3"`).
    #[must_use]
    pub fn moved_to_position(&self, name: &str, pos: usize, total: usize) -> String {
        format!("Moved {name} to position {pos} of {total}")
    }

    /// Layers-rail footer total (ui-ux §4.3: `"Σ layers 0.6 ms"`).
    #[must_use]
    pub fn sigma_total(&self, total_ms: f32) -> String {
        format!("{} {total_ms:.1} ms", self.get(StrKey::SigmaLayers))
    }

    /// Per-layer live cost badge (ui-ux §4.3: solid `0.4 ms` for GPU
    /// timestamps, `~0.4 ms` for the CPU-fallback approximation).
    #[must_use]
    pub fn cost_badge(&self, ms: f32, approximate: bool) -> String {
        if approximate {
            format!("~{ms:.1} ms")
        } else {
            format!("{ms:.1} ms")
        }
    }

    /// Bar cell: `"UI Δ: 0.4 ms"` (strictly separate from the pipeline
    /// total, `05` §9).
    #[must_use]
    pub fn ui_delta_label(&self, ms: f32) -> String {
        format!("{}: {ms:.1} ms", self.get(StrKey::UiDeltaLabel))
    }

    /// Bar cell: `"VRAM 1.2 / 256 MiB"` mini-bar label.
    #[must_use]
    pub fn vram_label(&self, used_mib: f32, total_mib: f32) -> String {
        format!(
            "{} {:.1} / {:.0} MiB",
            self.get(StrKey::VramLabel),
            used_mib,
            total_mib
        )
    }

    /// Timing table cells: median / p95 pair, e.g. `"0.4 / 0.9 ms"`.
    #[must_use]
    pub fn timing_cells(&self, median_ms: f32, p95_ms: f32) -> String {
        format!("{median_ms:.1} / {p95_ms:.1} ms")
    }

    // ---- M5b Plugin Manager formatters ----

    #[must_use]
    pub fn plugin_tab_installed_count(&self, count: usize) -> String {
        format!("{} ({count})", self.get(StrKey::PluginTabInstalled))
    }

    #[must_use]
    pub fn plugin_view_installed_count(&self, count: usize) -> String {
        format!("View Installed ({count})")
    }

    #[must_use]
    pub fn plugin_risk_target(&self, url: &str) -> String {
        format!("Target:  {url} (main / master)")
    }

    #[must_use]
    pub fn plugin_downloading_progress(
        &self,
        branch: &str,
        downloaded_mb: f32,
        total_mb: f32,
        pct: u8,
    ) -> String {
        format!("Downloading {branch}.zip… {downloaded_mb:.1} / {total_mb:.1} MB {pct}%")
    }

    #[must_use]
    pub fn plugin_found_in_repo(&self, count: usize, repo: &str, branch: &str) -> String {
        format!("Found {count} plugins in {repo} ({branch})")
    }

    #[must_use]
    pub fn plugin_selected_of_valid(&self, selected: usize, valid: usize) -> String {
        format!("{selected} of {valid} valid sel.")
    }

    #[must_use]
    pub fn plugin_already_installed_update_version(&self, previous_version: &str) -> String {
        format!("Already installed (v{previous_version} — will update)")
    }

    #[must_use]
    pub fn plugin_install_selected_count(&self, count: usize) -> String {
        format!(
            "{} ({count})",
            self.get(StrKey::PluginActionInstallSelected)
        )
    }

    #[must_use]
    pub fn plugin_installed_batch_title(&self, count: usize, repo: &str) -> String {
        format!("Installed {count} plugins from {repo}")
    }

    #[must_use]
    pub fn plugin_updated_from_to(&self, prev: &str, next: &str) -> String {
        format!("Updated from v{prev} to v{next}")
    }

    #[must_use]
    pub fn plugin_checking_progress(&self, completed: usize, total: usize) -> String {
        format!("Checking ({completed}/{total})…")
    }

    #[must_use]
    pub fn plugin_no_search_matches(&self, query: &str) -> String {
        format!("No installed plugins match '{query}'.")
    }

    #[must_use]
    pub fn plugin_uninstall_confirm_with_layers(&self, name: &str, active_layers: usize) -> String {
        let noun = if active_layers == 1 {
            "layer"
        } else {
            "layers"
        };
        format!(
            "Uninstall \"{name}\"? {active_layers} active {noun} in your stack will be removed."
        )
    }

    #[must_use]
    pub fn plugin_uninstall_confirm_no_layers(&self, name: &str) -> String {
        format!("Uninstall \"{name}\" from your plugins folder?")
    }

    #[must_use]
    pub fn plugin_a11y_found_candidates(&self, count: usize) -> String {
        format!("{count} plugins found — select plugins to install")
    }

    #[must_use]
    pub fn plugin_a11y_installed_single(&self, name: &str) -> String {
        format!("Plugin {name} installed and ready")
    }

    #[must_use]
    pub fn plugin_a11y_installed_batch(&self, count: usize) -> String {
        format!("{count} plugins installed and ready")
    }

    #[must_use]
    pub fn plugin_a11y_uninstalled(&self, name: &str) -> String {
        format!("Plugin {name} uninstalled")
    }

    #[must_use]
    pub fn plugin_a11y_updates_available(&self, count: usize) -> String {
        format!("{count} plugin updates available")
    }

    #[must_use]
    pub fn plugin_a11y_all_up_to_date(&self) -> &'static str {
        "All installed plugins are up to date"
    }

    /// Bold prefix of the inline update banner: `"Update available: v2.4.0"`.
    #[must_use]
    pub fn update_available_heading(&self, new_version: &str) -> String {
        format!("{}: v{new_version}", self.get(StrKey::UpdateAvailableLabel))
    }

    /// Regular suffix of the inline update banner: `"(current: v2.3.0) —"`.
    #[must_use]
    pub fn update_available_current(&self, current_version: &str) -> String {
        format!("(current: v{current_version}) —")
    }

    /// AccessKit Polite announcement emitted once when a newer release is found.
    #[must_use]
    pub fn update_available_announcement(&self, new_version: &str) -> String {
        format!("{}: v{new_version}", self.get(StrKey::UpdateAvailableLabel))
    }

    /// Setup modal ONNX Runtime row: `"AI Runtime (libonnxruntime.dylib)"` on
    /// macOS, `.so` on Linux, `onnxruntime.dll` on Windows (M8 spec §7.3).
    #[must_use]
    pub fn setup_ort_label(&self) -> String {
        use std::env::consts::{DLL_PREFIX, DLL_SUFFIX};
        format!(
            "{} ({DLL_PREFIX}onnxruntime{DLL_SUFFIX})",
            self.get(StrKey::SetupModalOrtLabel)
        )
    }
}

/// The copyable command inside a remediation string, or `None` when the
/// string carries no command (`05` §5: the Copy button copies **only** the
/// command text — `sudo modprobe …`, `regsvr32 …` — never the whole string,
/// and the app never runs it).
///
/// Commands are the backtick-quoted spans of the verbatim copy. A span is
/// treated as a command only when it contains a space and does not start with
/// `/` — that excludes the macOS `NeedsSystemInstall` path span
/// `` `/Applications` `` (a location, not a command) while catching every
/// command span in the matrix.
#[must_use]
pub fn extract_copyable_command(remediation: &str) -> Option<String> {
    let mut rest = remediation;
    while let Some(start) = rest.find('`') {
        let after = &rest[start + 1..];
        let end = after.find('`')?;
        let span = &after[..end];
        if span.contains(' ') && !span.starts_with('/') {
            return Some(span.to_owned());
        }
        rest = &after[end + 1..];
    }
    None
}

/// Exhaustive-ish key list for the non-empty-label sweep (covers every
/// variant so a new empty label fails this test) — shared with the panels'
/// UX-03 glyph-coverage acceptance test.
#[cfg(test)]
pub(crate) fn all_keys() -> Vec<StrKey> {
    use StrKey::*;
    vec![
        CommandFailedTroubleshooting,
        BrowserCacheAdvisory,
        RemediationReadyLinux,
        RemediationReadyMacOs,
        RemediationReadyWindows,
        RemediationPermissionDeniedLinux,
        RemediationPermissionDeniedMacOs,
        RemediationPermissionDeniedWindows,
        RemediationNeedsSystemInstallLinux,
        RemediationNeedsSystemInstallMacOs,
        RemediationNeedsSystemInstallWindows,
        RemediationDeviceBusyLinux,
        RemediationDeviceBusyMacOs,
        RemediationDeviceBusyWindows,
        RemediationDeviceLostLinux,
        RemediationDeviceLostMacOs,
        RemediationDeviceLostWindows,
        RemediationProducerNotConnectedLinux,
        RemediationProducerNotConnectedMacOs,
        RemediationProducerNotConnectedWindows,
        RemediationGpuDeviceLostLinux,
        RemediationGpuDeviceLostMacOs,
        RemediationGpuDeviceLostWindows,
        CtaStart,
        CtaStop,
        CtaStopRetrying,
        TallyPreviewOnly,
        TallyVirtualCameraOn,
        TallyNeedsSystemInstall,
        TallyPermissionDenied,
        TallyCameraBusy,
        TallyDisconnected,
        TallyConnecting,
        BannerRecoveringGpu,
        BannerGpuRecovered,
        ActionReEnableAll,
        ActionReEnableMayCrashAgain,
        SubjectCamera,
        SubjectOutput,
        ActionCopy,
        FeedbackCopied,
        CopyCaption,
        ActionCheckAgain,
        ActionSetUpVirtualCamera,
        LookLabel,
        ActionSave,
        ActionSaveAs,
        ActionRevert,
        ActionRename,
        ActionDelete,
        ActionAddLayer,
        MaxLayersReached,
        RequiresAiMattingM6,
        AnchorForeground,
        AnchorBackground,
        StarterWarmTint,
        StarterAddSticker,
        MenuDuplicate,
        MenuMoveUp,
        MenuMoveDown,
        MenuMoveToTop,
        MenuMoveToBottom,
        MenuMeasureDelta,
        MenuRemove,
        BadgeBundled,
        BadgeUnverified,
        DetailsDisclosure,
        PillTrappedTdr,
        PillMissingPlugin,
        PillDefaultsReset,
        ViewportGuides,
        ViewportCompare,
        MirrorDivergentCaption,
        PlaceholderConnecting,
        PlaceholderNoCamera,
        SectionLayer,
        ControlEnabled,
        ControlLayerOpacity,
        ControlMaskScope,
        ScopeAll,
        ScopeBg,
        ScopeFg,
        ScopeM6Tooltip,
        AdvancedDisclosure,
        FileChoose,
        FileClear,
        FileBuiltinPlaceholder,
        FileUnavailableWarning,
        ActionResetAllDefaults,
        DiagTabTiming,
        DiagTabEngine,
        DiagTabPlugins,
        GatePillOver,
        QuitSaveAndQuit,
        QuitDiscardAndQuit,
        QuitCancel,
        // ---- M5 Task 10 additive ----
        SigmaLayers,
        BuiltinPersonCutout,
        BuiltinBackgroundBlur,
        BadgeUnverifiedTooltip,
        Tier1Wgsl,
        ToggleOn,
        ToggleOff,
        AspectLock,
        RectPreviewCaption,
        ClampHintMax,
        ClampHintMin,
        ModelModnet,
        AiModelSection,
        MaskQualitySection,
        ChooseRvmFolder,
        ModelRvm,
        ModelM6Badge,
        MaskQualityFast,
        MaskQualityDetailed,
        MatteEdgeSection,
        MatteEdgeSharedCaption,
        MatteFeatherRadius,
        MatteThreshold,
        MatteSmooth,
        MatteEdgeCaption,
        StageCapture,
        StageUnpack,
        StagePreprocess,
        StageInference,
        StageControl,
        StageComposite,
        StagePack,
        StageOutput,
        TotalActiveLabel,
        UiCpuDeltaLabel,
        UnattributedGpuLabel,
        TimestampGpuPill,
        TimestampCpuPill,
        GateOkLabel,
        GateNearLabel,
        GateOverLabel,
        UiDeltaLabel,
        VramLabel,
        ActionDisable,
        EngineModel,
        EngineModelInput,
        EngineEpChain,
        EngineAiCaps,
        EngineResolution,
        EngineMirrorPreview,
        EngineMirrorOutput,
        EpNoneM5,
        AiCapabilitiesNone,
        ModelDownloading,
        PipelineCacheLabel,
        PreviewDropsLabel,
        FpsShedsLabel,
        AssetBudgetExceededLabel,
        IoBarCameraOutput,
        CaptureModeLabel,
        ResolutionLabel,
        SegmentFit,
        SegmentFill,
        MirrorPreviewToggle,
        MirrorOutputToggle,
        UiScaleLabel,
        CaptureCodecRaw,
        CaptureCodecMjpg,
        CaptureNegotiatedLabel,
        CommandFailedHeader,
        CadenceShedSuffix,
        CadenceIdleSuffix,
        A11yLivePreview,
        A11yMirroredSuffix,
        ActionUndo,
        MirrorDivergentCaptionReversed,
        GlyphSettings,
        GlyphPlay,
        GlyphStopSquare,
        GlyphCross,
        GlyphCircle,
        GlyphDot,
        GlyphWarn,
        GlyphDenied,
        GlyphSpinner,
        GlyphAlert,
        GlyphCheck,
        SinkPreviewName,
        SinkVirtualCameraName,
        QuitSaveFailedIo,
        QuitSaveFailedDefault,
        QuitSaveAsNameLabel,
        BlendSrcOver,
        BlendAdditive,
        BlendReplace,
        AxisFieldX,
        AxisFieldY,
        AxisFieldW,
        AxisFieldH,
        SettingsLoadFailed,
        // ---- M5 UX remediation Task 1 frozen copy (additive) ----
        CtaStarting,
        SelectCamera,
        SelectOutput,
        StudioPanels,
        DefaultReadOnlySaveCopy,
        AiMattingM6Notice,
        OutputFitLabel,
        OutputFitContain,
        OutputFitCover,
        FitWindowToPreview,
        A11yDrag,
        A11yLayerMenu,
        A11yExpand,
        A11yCollapse,
        A11yClose,
        A11yLookMenu,
        A11yResize,
        WindowFitLimited,
        LookFileNameLabel,
        // ---- M6 Task 10 additive ----
        RightRailInspector,
        RightRailAiModels,
        AiEngineSection,
        MattingModelsHeader,
        AiModelsZeroBundledNote,
        AiStatusIdle,
        AiStatusLoading,
        BiRefNetAmdWarning,
        LayerRequiresMattingModelNotice,
        AiStatusCpuFallback,
        M256ClampBadge,
        AiMissingModelTitle,
        AiMissingModelBody,
        ActionOpenAiModels,
        ActionSetup,
        AiSharedFooterIdle,
        ModelTierBestQuality,
        ModelTierFast,
        ModelTierBalanced,
        ModelTierLowTier,
        ModelActionDownload,
        ModelActionCancel,
        ModelActionUse,
        ModelActionDisable,
        ModelActionDelete,
        ModelActionConfirm,
        ModelActionRetry,
        ModelStateActive,
        ModelStateVerifying,
        ModelSuitabilityDgpuWarning,
        ModelSuitabilityBalancedWarning,
        RvmCardTitle,
        RvmAttribution,
        RvmLicenseNotice,
        RvmRecommendedFiles,
        RvmGoToDownload,
        RvmImportOnnx,
        RvmChangeFile,
        RvmPthRejected,
        RvmRecurrentBadge,
        CustomOnnxDisclosure,
        CustomOnnxBrowse,
        CustomOnnxNone,
        CutoutEdgeSection,
        CutoutEdgeNoReloadCaption,
        StagePostprocess,
        DiagActiveEp,
        DiagCapabilities,
        DiagActiveModel,
        DiagDigest,
        DiagMaskPipeline,
        DiagMaskClamp,
        DiagLastWarmup,
        DiagWarmupExcluded,
        DiagNoGpuProvider,
        DiagDecoupled30Hz,
        ActionResetAllLayers,
        ActionInstallSystemDeps,
        MenuTools,
        MenuModels,
        MenuPlugins,
        MenuDoctor,
        MenuHelp,
        SetupModalTitle,
        SetupModalIntro,
        SetupModalOsLabel,
        SetupModalKernelLabel,
        SetupModalGpuLabel,
        SetupModalVcamLabel,
        SetupModalOrtLabel,
        SetupModalPythonLabel,
        SetupModalPythonToolsLabel,
        SetupModalNoPasswordNote,
        SetupModalReady,
        SetupModalMissing,
        SetupModalPasswordLabel,
        SetupModalPasswordHint,
        SetupModalCommandLabel,
        SetupModalInstallNow,
        SetupModalReprobe,
        SetupModalInstalling,
        SetupModalLogsLabel,
        SetupModalClose,
        SetupModalHomebrewMissing,
        SetupModalHomebrewInstallCommand,
        ModelModalTitle,
        ModelModalIntro,
        ModelModalTierLabel,
        ModelModalLicenseLabel,
        ModelModalInputLabel,
        ModelModalSizeLabel,
        ModelModalOptimizeLabel,
        ModelModalOptimizeOnnxsim,
        ModelModalOptimizeNone,
        ModelModalStatusLabel,
        ModelModalLogsLabel,
        ModelModalDownloadAndOptimize,
        ModelModalClose,
        ModelActionOpenManager,
        ModelActionSetup,
        ModelActionManage,
        ModelActionViewProgress,
        ModelStateConverting,
        // ---- M5b Plugin Manager additive ----
        PluginModalTitle,
        PluginModalSubtitle,
        PluginActionManage,
        PluginModalClose,
        PluginTabMarketplace,
        PluginTabGitHub,
        PluginTabInstalled,
        BadgeVerified,
        BadgeVerifiedTooltip,
        PluginSourceGitHub,
        PluginAiMattingBadge,
        PluginBadgeRejected,
        PluginBadgeTrapped,
        PluginMarketplaceComingSoonTitle,
        PluginMarketplaceComingSoonBody,
        PluginMarketplaceInstallFromGitHub,
        PluginGitHubSectionTitle,
        PluginGitHubUrlPlaceholder,
        PluginGitHubUrlHint,
        PluginActionInstall,
        PluginInvalidUrlReleaseHint,
        PluginInvalidUrlGeneric,
        PluginRiskWarningTitle,
        PluginRiskWarningBody,
        PluginRiskWarningSandboxNote,
        PluginRiskWarningAckCheckbox,
        PluginActionOpenRepository,
        PluginActionDownloadAndInstall,
        PluginActionCancel,
        PluginPhaseDownloadingTitle,
        PluginPhaseValidating,
        PluginPhaseInstalling,
        PluginLogsLabel,
        PluginInstallCancelDisabledTooltip,
        PluginSelectTitle,
        PluginActionSelectAll,
        PluginActionSelectNone,
        PluginActionInstallSelected,
        PluginAlreadyInstalledWillUpdate,
        PluginDisabledRowSuffix,
        PluginInstalledReadyTitle,
        PluginActionAddLayer,
        PluginActionViewInInstalled,
        PluginActionInstallAnother,
        PluginCancelledNotice,
        PluginActionTryAgain,
        PluginActionDismiss,
        PluginFilterLabel,
        PluginSearchPlaceholder,
        PluginActionClearFilter,
        PluginNoCommunityPluginsCaption,
        PluginNoDescription,
        PluginUnknownDeveloper,
        PluginUserPluginsDirLabel,
        PluginActionOpenRepo,
        PluginTier1Wgsl,
        PluginTier2Wasm,
        PluginDetailsInstalledOn,
        PluginDetailsBranch,
        PluginDetailsSha256,
        PluginActionCheckUpdates,
        PluginUpdateChecking,
        PluginUpdateUpToDate,
        PluginUpdateAvailable,
        PluginActionUpdate,
        PluginUpdateCheckFailed,
        PluginUpdateRateLimited,
        PluginActionUninstall,
        PluginActionConfirmUninstall,
        PluginErrorTitle,
        PluginErrorBundledCollision,
        ModelModalHeavyConvertWarning,
        DiagLogsHeading,
        DiagLogsEnable,
        DiagLogsDisable,
        DiagLogsClear,
        DiagLogsLevelsLabel,
        DiagLogsChannelsLabel,
        DiagLogsLevelError,
        DiagLogsLevelInfo,
        DiagLogsLevelDebug,
        DiagLogsChannelAi,
        DiagLogsChannelGpu,
        DiagLogsChannelIo,
        DiagLogsChannelPlugin,
        DiagLogsChannelUi,
        DiagLogsChannelOrt,
        DiagLogsChannelPluginGuest,
        DiagLogsDisabledHint,
        DiagLogsEmptyHint,
        SetupModalWingetMissing,
        SetupModalWingetInstallCommand,
        UpdateAvailableLabel,
        PreviewWindowTitle,
        TallyPreviewWindowOn,
        HelpButtonLabel,
        HelpButtonTooltip,
        FileSearchGif,
        GifModalTitle,
        GifModalSearchHint,
        GifModalSearchButton,
        GifModalTabGifs,
        GifModalTabStickers,
        GifModalTabDownloaded,
        GifModalNoDownloaded,
        GifModalDelete,
        GifModalDeleteOk,
        GifModalDeleteCancel,
        GifModalDeleteHint,
        GifModalPromptEmpty,
        GifModalSearching,
        GifModalNoResults,
        GifModalLoadMore,
        GifModalLoadingMore,
        GifModalDownloading,
        GifModalAttribution,
        GifModalClose,
        PlaceholderWaitingForCamera,
        WifiModalTitle,
        WifiStep1Title,
        WifiStep1Body,
        WifiBrowserRecommendation,
        WifiStep2Title,
        WifiStep2Explain,
        WifiStep2IosSteps,
        WifiStep2AndroidSteps,
        WifiStep3Title,
        WifiStep3Waiting,
        WifiStep3Paired,
        WifiPairAnotherSession,
        WifiCopyUrl,
        WifiCopied,
        WifiNetworkInterface,
        WifiShowQrButton,
        WifiCancelButton,
        WifiRegeneratePin,
        WifiPortraitVcamFallback,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The 7 × 3 `(SinkState, HostPlatform)` matrix as literal `(state,
    /// platform, expected)` rows. Every expected string below was extracted
    /// byte-for-byte from `docs/design/05-ui-and-virtual-camera.md` §5 (the
    /// copy `ui-ux.md` §4.2 rules authoritative). `None` = no verbatim copy.
    fn verbatim_matrix() -> Vec<(&'static str, HostPlatform, Option<&'static str>)> {
        use HostPlatform::{Linux, MacOs, Windows};
        let mut rows = Vec::new();
        for platform in [Linux, MacOs, Windows] {
            rows.push(("Ready", platform, Some("Virtual camera is live.")));
        }
        rows.push((
            "PermissionDenied",
            Linux,
            Some("Add the camera device: run `sudo usermod -aG video $USER`, then sign out and back in."),
        ));
        rows.push((
            "PermissionDenied",
            MacOs,
            Some("Camera access denied — approve GreenCam in System Settings › Privacy & Security › Camera (macOS 13+; macOS 12 and earlier: Security & Privacy › Privacy › Camera), then relaunch."),
        ));
        rows.push((
            "PermissionDenied",
            Windows,
            Some("Turn on Settings › Privacy & security › Camera › Let desktop apps access your camera."),
        ));
        rows.push((
            "NeedsSystemInstall",
            Linux,
            Some("`sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1`"),
        ));
        rows.push((
            "NeedsSystemInstall",
            MacOs,
            Some("Click **Allow** on the camera-extension prompt in System Settings › Privacy & Security (admin password required; the app must be Developer ID-signed, notarized and in `/Applications`), then switch GreenCam on under General › Login Items & Extensions › Camera Extensions, and restart GreenCam."),
        ));
        rows.push((
            "NeedsSystemInstall",
            Windows,
            Some("Register the GreenCam media source (`regsvr32 greencam_media_source.dll`, writes HKLM) — the installer does this; or require Windows 11 build 22000 or newer."),
        ));
        for platform in [Linux, MacOs, Windows] {
            rows.push((
                "DeviceBusy",
                platform,
                Some("The camera is in use by another app. Close it, then Retry."),
            ));
            rows.push((
                "DeviceLost",
                platform,
                Some("The camera disappeared. Reconnect it — GreenCam is retrying on a timer, not in a loop."),
            ));
            rows.push((
                "GpuDeviceLost",
                platform,
                Some("The graphics device was lost. GreenCam is rebuilding pipelines and dropping frames; preview stays live."),
            ));
        }
        rows.push((
            "ProducerNotConnected",
            Linux,
            None, // never raised on Linux (01 §6, 05 §5)
        ));
        rows.push((
            "ProducerNotConnected",
            MacOs,
            Some("The camera extension is not ready yet. Allow it in System Settings › Privacy & Security and switch it on under General › Login Items & Extensions › Camera Extensions; GreenCam retries every 2 s."),
        ));
        rows.push((
            "ProducerNotConnected",
            Windows,
            Some("Click Start in the I/O bar to bring up the virtual camera."),
        ));
        rows
    }

    fn state_named(name: &str) -> SinkState {
        match name {
            "Ready" => SinkState::Ready,
            "PermissionDenied" => SinkState::PermissionDenied {
                denied_by: DeniedBy::Policy,
                remediation: std::borrow::Cow::Borrowed(""),
            },
            "NeedsSystemInstall" => SinkState::NeedsSystemInstall {
                remediation: std::borrow::Cow::Borrowed(""),
            },
            "DeviceBusy" => SinkState::DeviceBusy,
            "DeviceLost" => SinkState::DeviceLost,
            "ProducerNotConnected" => SinkState::ProducerNotConnected,
            "GpuDeviceLost" => SinkState::GpuDeviceLost,
            other => panic!("unknown state {other}"),
        }
    }

    fn key_for(state: &str, platform: HostPlatform) -> StrKey {
        use HostPlatform::{Linux, MacOs, Windows};
        let (a, b, c) = match state {
            "Ready" => (
                StrKey::RemediationReadyLinux,
                StrKey::RemediationReadyMacOs,
                StrKey::RemediationReadyWindows,
            ),
            "PermissionDenied" => (
                StrKey::RemediationPermissionDeniedLinux,
                StrKey::RemediationPermissionDeniedMacOs,
                StrKey::RemediationPermissionDeniedWindows,
            ),
            "NeedsSystemInstall" => (
                StrKey::RemediationNeedsSystemInstallLinux,
                StrKey::RemediationNeedsSystemInstallMacOs,
                StrKey::RemediationNeedsSystemInstallWindows,
            ),
            "DeviceBusy" => (
                StrKey::RemediationDeviceBusyLinux,
                StrKey::RemediationDeviceBusyMacOs,
                StrKey::RemediationDeviceBusyWindows,
            ),
            "DeviceLost" => (
                StrKey::RemediationDeviceLostLinux,
                StrKey::RemediationDeviceLostMacOs,
                StrKey::RemediationDeviceLostWindows,
            ),
            "ProducerNotConnected" => (
                StrKey::RemediationProducerNotConnectedLinux,
                StrKey::RemediationProducerNotConnectedMacOs,
                StrKey::RemediationProducerNotConnectedWindows,
            ),
            "GpuDeviceLost" => (
                StrKey::RemediationGpuDeviceLostLinux,
                StrKey::RemediationGpuDeviceLostMacOs,
                StrKey::RemediationGpuDeviceLostWindows,
            ),
            other => panic!("unknown state {other}"),
        };
        match platform {
            Linux => a,
            MacOs => b,
            Windows => c,
            HostPlatform::Unknown => panic!("matrix is 7 × 3"),
        }
    }

    #[test]
    fn all_7x3_remediation_strings_are_verbatim() {
        let table = StringTable::new();
        let rows = verbatim_matrix();
        assert_eq!(rows.len(), 21, "7 SinkStates × 3 platforms");
        for (state, platform, expected) in &rows {
            // Lookup by tuple (with and without the DeniedBy detail).
            let got = table.remediation(&state_named(state), Some(DeniedBy::Policy), *platform);
            assert_eq!(got, *expected, "{state} × {platform:?}");
            // The same string is reachable directly by StrKey.
            let key = key_for(state, *platform);
            assert_eq!(
                table.get(key),
                expected.unwrap_or(""),
                "{state} × {platform:?}"
            );
        }
    }

    #[test]
    fn remediation_unknown_platform_and_linux_producer_are_none() {
        let table = StringTable::new();
        for state in [
            SinkState::Ready,
            SinkState::DeviceBusy,
            SinkState::DeviceLost,
            SinkState::GpuDeviceLost,
            SinkState::ProducerNotConnected,
        ] {
            assert_eq!(
                table.remediation(&state, None, HostPlatform::Unknown),
                None,
                "no verbatim copy for {state:?} × Unknown"
            );
        }
        assert_eq!(
            table.remediation(&SinkState::ProducerNotConnected, None, HostPlatform::Linux),
            None
        );
    }

    #[test]
    fn denied_by_detail_does_not_change_the_string() {
        let table = StringTable::new();
        for denied_by in [
            DeniedBy::Policy,
            DeniedBy::Tcc,
            DeniedBy::Consent,
            DeniedBy::Portal,
        ] {
            let state = SinkState::PermissionDenied {
                denied_by,
                remediation: std::borrow::Cow::Borrowed("ignored"),
            };
            assert_eq!(
                table.remediation(&state, Some(denied_by), HostPlatform::Linux),
                Some("Add the camera device: run `sudo usermod -aG video $USER`, then sign out and back in.")
            );
        }
    }

    #[test]
    fn extract_copyable_command_pulls_only_the_command() {
        let table = StringTable::new();
        assert_eq!(
            extract_copyable_command(table.get(StrKey::RemediationNeedsSystemInstallLinux)),
            Some("sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1".to_owned())
        );
        assert_eq!(
            extract_copyable_command(table.get(StrKey::RemediationPermissionDeniedLinux)),
            Some("sudo usermod -aG video $USER".to_owned())
        );
        assert_eq!(
            extract_copyable_command(table.get(StrKey::RemediationNeedsSystemInstallWindows)),
            Some("regsvr32 greencam_media_source.dll".to_owned())
        );
        // `/Applications` is a location, not a command — no Copy button.
        assert_eq!(
            extract_copyable_command(table.get(StrKey::RemediationNeedsSystemInstallMacOs)),
            None
        );
        // Command-free strings never offer Copy.
        assert_eq!(
            extract_copyable_command(table.get(StrKey::RemediationReadyLinux)),
            None
        );
        assert_eq!(
            extract_copyable_command(table.get(StrKey::RemediationDeviceBusyLinux)),
            None
        );
        assert_eq!(
            extract_copyable_command(table.get(StrKey::RemediationDeviceLostLinux)),
            None
        );
        assert_eq!(extract_copyable_command(""), None);
    }

    #[test]
    fn troubleshooting_and_toast_copy_are_verbatim() {
        let table = StringTable::new();
        let troubleshooting = table.get(StrKey::CommandFailedTroubleshooting);
        assert!(troubleshooting
            .contains("Module not found -> install `v4l2loopback-dkms` + kernel headers"));
        assert!(troubleshooting
            .contains("Required key not available -> Secure Boot MOK signing required"));
        assert!(troubleshooting.contains("Temporary until reboot — add `/etc/modules-load.d/v4l2loopback.conf` & `/etc/modprobe.d/v4l2loopback.conf`"));
        assert_eq!(
            table.get(StrKey::BrowserCacheAdvisory),
            "Virtual camera is live. Browsers cache the camera list — restart your browser if GreenCam does not appear."
        );
        assert_eq!(
            table.get(StrKey::CopyCaption),
            "GreenCam never runs privileged commands automatically."
        );
    }

    #[test]
    fn panel_labels_and_formatters() {
        let table = StringTable::new();
        assert_eq!(table.get(StrKey::CtaStart), "Start");
        assert_eq!(table.get(StrKey::CtaStop), "Stop");
        assert_eq!(table.get(StrKey::CtaStopRetrying), "Stop retrying");
        assert_eq!(
            table.get(StrKey::PreviewWindowTitle),
            "GreenCam Virtual Camera Preview"
        );
        assert_eq!(table.get(StrKey::TallyPreviewWindowOn), "Preview window on");
        assert_eq!(table.get(StrKey::ActionCheckAgain), "Check again");
        assert_eq!(table.get(StrKey::PillMissingPlugin), "Missing plugin");
        assert_eq!(
            table.get(StrKey::BannerGpuRecovered),
            "GPU Recovered — third-party shaders paused"
        );
        assert_eq!(table.retry_countdown(4), "retrying in 4s");
        assert_eq!(table.undo_loaded_toast("Studio"), "Loaded 'Studio' — Undo");
        assert_eq!(
            table.unsaved_changes_prompt(2, "Studio"),
            "You have 2 unsaved changes in 'Studio'"
        );
        assert_eq!(
            table.empty_state_card(0.0),
            "Showing your camera unchanged. Add plugins to layers below. (0.0 ms effects)"
        );
        assert_eq!(table.layer_count(3, 2), "3 layers (2 on)");
        // Every key must map to a non-empty label except the documented
        // never-raised Linux ProducerNotConnected cell.
        for key in all_keys() {
            assert!(
                !table.get(key).is_empty() || key == StrKey::RemediationProducerNotConnectedLinux,
                "empty label for {key:?}"
            );
        }
    }

    /// M5 UX remediation Task 1: the frozen copy surface for Tasks 2–14
    /// (plan Task 1 item 4 — exact strings the review pins).
    #[test]
    fn m5_ux_remediation_frozen_copy_surface() {
        let table = StringTable::new();
        assert_eq!(table.get(StrKey::CtaStarting), "Starting…");
        assert_eq!(table.get(StrKey::SelectCamera), "Select camera");
        assert_eq!(table.get(StrKey::SelectOutput), "Select output");
        assert_eq!(table.get(StrKey::StudioPanels), "Studio panels");
        assert_eq!(
            table.get(StrKey::DefaultReadOnlySaveCopy),
            "Default is read-only. Enter a name to save a copy."
        );
        assert_eq!(
            table.get(StrKey::AiMattingM6Notice),
            "AI matting arrives in M6"
        );
        assert_eq!(table.get(StrKey::OutputFitLabel), "Output fit");
        assert_eq!(table.get(StrKey::OutputFitContain), "Fit (whole frame)");
        assert_eq!(table.get(StrKey::OutputFitCover), "Fill (center-crop)");
        assert_eq!(
            table.get(StrKey::FitWindowToPreview),
            "Fit window to preview"
        );
        // Icon-only control AccessKit names (ui-ux review §accessibility).
        assert_eq!(table.get(StrKey::A11yDrag), "Drag");
        assert_eq!(table.get(StrKey::A11yLayerMenu), "Layer menu");
        assert_eq!(table.get(StrKey::A11yExpand), "Expand");
        assert_eq!(table.get(StrKey::A11yCollapse), "Collapse");
        assert_eq!(table.get(StrKey::A11yClose), "Close");
        assert_eq!(table.get(StrKey::A11yLookMenu), "Look menu");
        assert_eq!(table.get(StrKey::A11yResize), "Resize");
        // Masked strings are formatter methods — `get()` is total and returns
        // `&'static str`, so no key may carry a runtime mask.
        assert_eq!(
            table.tally_virtual_camera_on_sink("v4l2loopback"),
            "Virtual camera on — v4l2loopback"
        );
        assert_eq!(
            table.unsaved_changes_to("Default"),
            "Unsaved changes to 'Default'"
        );
    }

    #[test]
    fn m5b_plugin_manager_strings_and_formatters() {
        let table = StringTable::new();
        assert_eq!(table.get(StrKey::PluginModalTitle), "Plugin Manager");
        assert_eq!(table.get(StrKey::PluginTabMarketplace), "Marketplace");
        assert_eq!(table.get(StrKey::PluginTabGitHub), "GitHub");
        assert_eq!(table.get(StrKey::PluginTabInstalled), "Installed");
        assert_eq!(table.get(StrKey::BadgeVerified), "Verified");
        assert_eq!(table.get(StrKey::BadgeUnverified), "Unverified");
        assert_eq!(table.get(StrKey::BadgeBundled), "Bundled");
        assert_eq!(table.plugin_tab_installed_count(4), "Installed (4)");
        assert_eq!(
            table.plugin_install_selected_count(2),
            "Install Selected (2)"
        );
        assert_eq!(
            table.plugin_uninstall_confirm_with_layers("Neon Glow", 2),
            "Uninstall \"Neon Glow\"? 2 active layers in your stack will be removed."
        );
        assert_eq!(
            table.plugin_uninstall_confirm_with_layers("Neon Glow", 1),
            "Uninstall \"Neon Glow\"? 1 active layer in your stack will be removed."
        );
        assert_eq!(
            table.plugin_uninstall_confirm_no_layers("Neon Glow"),
            "Uninstall \"Neon Glow\" from your plugins folder?"
        );
        assert_eq!(
            table.plugin_updated_from_to("1.1.0", "1.2.0"),
            "Updated from v1.1.0 to v1.2.0"
        );
        assert_eq!(table.plugin_checking_progress(1, 3), "Checking (1/3)…");
        // Marketplace Coming Soon must contain zero monetary/pricing language.
        let mkt = format!(
            "{} {}",
            table.get(StrKey::PluginMarketplaceComingSoonTitle),
            table.get(StrKey::PluginMarketplaceComingSoonBody)
        )
        .to_ascii_lowercase();
        for banned in [
            "price",
            "pricing",
            "paid",
            "buy",
            "purchase",
            "subscription",
            "$",
            "fee",
        ] {
            assert!(
                !mkt.contains(banned),
                "unexpected monetary word {banned:?} in {mkt:?}"
            );
        }
    }

    #[test]
    fn setup_ort_label_names_the_platform_library() {
        use std::env::consts::{DLL_PREFIX, DLL_SUFFIX};
        let label = StringTable::new().setup_ort_label();
        assert_eq!(
            label,
            format!("AI Runtime ({DLL_PREFIX}onnxruntime{DLL_SUFFIX})")
        );
    }
}
