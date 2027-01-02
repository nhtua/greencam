//! [`StrKey`] — string keys for the `StringTable` (M5 spec §6.3/§6.4).
//!
//! Defined here (M5 Task 1) to break the `view_model.rs` ↔ `i18n.rs` DAG
//! circularity: both modules may depend on this leaf, never on each other.
//!
//! Task 4 (`app/i18n.rs`) completes the vocabulary with the 7 × 3
//! `(SinkState, DeniedBy, HostPlatform)` remediation keys and every
//! panel/widget label (byte-for-byte strings from `01` §6 / `05` §5). The
//! variants below are the ones already named verbatim in the M5 spec; keep
//! additions additive.

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum StrKey {
    /// Linux `"Command failed?"` troubleshooting disclosure (spec §6.4).
    CommandFailedTroubleshooting,
    /// One-time dismissible browser-cache advisory toast (spec §6.4).
    BrowserCacheAdvisory,

    // ---- M5 Task 4 (additive; never reorder/remove the variants above) ----
    //
    // The 7 × 3 `(SinkState, HostPlatform)` remediation matrix, byte-for-byte
    // verbatim from `05` §5 (which `ui-ux.md` §4.2 rules authoritative over
    // `01` §6 where the two differ). `PermissionDenied`'s `DeniedBy` detail
    // (`policy` / `portal` / `tcc` / `consent`) is printed beside the string
    // (`05` §5), not encoded in the key — so the matrix stays 7 × 3, not 7 ×
    // 3 × 4. `ProducerNotConnected` is never raised on Linux (`01` §6, `05`
    // §5); that one cell maps to the empty string so `get()` is total and
    // `StringTable::remediation` reports `None`.
    /// `Ready` — Linux.
    RemediationReadyLinux,
    /// `Ready` — macOS.
    RemediationReadyMacOs,
    /// `Ready` — Windows.
    RemediationReadyWindows,
    /// `PermissionDenied` — Linux.
    RemediationPermissionDeniedLinux,
    /// `PermissionDenied` — macOS.
    RemediationPermissionDeniedMacOs,
    /// `PermissionDenied` — Windows.
    RemediationPermissionDeniedWindows,
    /// `NeedsSystemInstall` — Linux.
    RemediationNeedsSystemInstallLinux,
    /// `NeedsSystemInstall` — macOS.
    RemediationNeedsSystemInstallMacOs,
    /// `NeedsSystemInstall` — Windows.
    RemediationNeedsSystemInstallWindows,
    /// `DeviceBusy` — Linux.
    RemediationDeviceBusyLinux,
    /// `DeviceBusy` — macOS.
    RemediationDeviceBusyMacOs,
    /// `DeviceBusy` — Windows.
    RemediationDeviceBusyWindows,
    /// `DeviceLost` — Linux.
    RemediationDeviceLostLinux,
    /// `DeviceLost` — macOS.
    RemediationDeviceLostMacOs,
    /// `DeviceLost` — Windows.
    RemediationDeviceLostWindows,
    /// `ProducerNotConnected` — Linux (never raised; empty placeholder).
    RemediationProducerNotConnectedLinux,
    /// `ProducerNotConnected` — macOS.
    RemediationProducerNotConnectedMacOs,
    /// `ProducerNotConnected` — Windows.
    RemediationProducerNotConnectedWindows,
    /// `GpuDeviceLost` — Linux.
    RemediationGpuDeviceLostLinux,
    /// `GpuDeviceLost` — macOS.
    RemediationGpuDeviceLostMacOs,
    /// `GpuDeviceLost` — Windows.
    RemediationGpuDeviceLostWindows,

    /// Unified I/O-bar CTA: `"Start"` (ui-ux §4.1).
    CtaStart,
    /// Unified I/O-bar CTA: `"Stop"` (ui-ux §4.1).
    CtaStop,
    /// Unified I/O-bar CTA: `"Stop retrying"` (ui-ux §4.1, `StopRetrying`).
    CtaStopRetrying,
    /// Status tally: `"Preview only"`.
    TallyPreviewOnly,
    /// Status tally: `"Virtual camera on"`.
    TallyVirtualCameraOn,
    /// Status tally: `"Needs System Install"`.
    TallyNeedsSystemInstall,
    /// Status tally: `"Permission Denied"` (the `DeniedBy` detail follows).
    TallyPermissionDenied,
    /// Status tally: `"Camera Busy"`.
    TallyCameraBusy,
    /// Status tally: `"Disconnected"`.
    TallyDisconnected,
    /// Status tally: `"Connecting"`.
    TallyConnecting,
    /// `GpuDeviceLost` banner phase 1: `"Recovering GPU…"`.
    BannerRecoveringGpu,
    /// `GpuDeviceLost` banner phase 2: `"GPU Recovered — third-party shaders paused"`.
    BannerGpuRecovered,
    /// Phase-2 banner button: `"Re-enable all"`.
    ActionReEnableAll,
    /// Re-enable button for a shader trapped ≥ 2 times.
    ActionReEnableMayCrashAgain,

    /// Remediation sub-row subject chip: `"Camera:"` (ui-ux §4.2).
    SubjectCamera,
    /// Remediation sub-row subject chip: `"Output:"` (ui-ux §4.2).
    SubjectOutput,
    /// Command chip Copy button: `"Copy"` (ui-ux §4.2).
    ActionCopy,
    /// 2 s Copy feedback: `"Copied"` (ui-ux §4.2).
    FeedbackCopied,
    /// Copy-button caption: `"GreenCam never runs privileged commands automatically."`.
    CopyCaption,
    /// Linux re-detection button: `"Check again"` (ui-ux §4.2).
    ActionCheckAgain,
    /// Reserved M5-hidden helper button: `"Set Up Virtual Camera…"` (ui-ux §4.2).
    ActionSetUpVirtualCamera,

    /// Look-rail header label: `"Look"` (ui-ux §4.3).
    LookLabel,
    /// Look action: `"Save"`.
    ActionSave,
    /// Look action: `"Save As…"`.
    ActionSaveAs,
    /// Look action: `"Revert"`.
    ActionRevert,
    /// Look action: `"Rename"`.
    ActionRename,
    /// Look action: `"Delete"`.
    ActionDelete,
    /// Layer-stack control: `"+ Add Layer"` (ui-ux §4.3).
    ActionAddLayer,
    /// `+ Add Layer` disabled at the 32-layer cap.
    MaxLayersReached,
    /// M6-disabled `Person Cutout` / `Background Blur` caption.
    RequiresAiMattingM6,
    /// Layer-order anchor: `"Foreground"` (glyph drawn by the panel).
    AnchorForeground,
    /// Layer-order anchor: `"Background"` (glyph drawn by the panel).
    AnchorBackground,
    /// Empty-state starter: `"+ Warm tint"`.
    StarterWarmTint,
    /// Empty-state starter: `"+ Add sticker"`.
    StarterAddSticker,
    /// Layer context menu: `"Duplicate"`.
    MenuDuplicate,
    /// Layer context menu: `"Move Up"`.
    MenuMoveUp,
    /// Layer context menu: `"Move Down"`.
    MenuMoveDown,
    /// Layer context menu: `"Move to Top"`.
    MenuMoveToTop,
    /// Layer context menu: `"Move to Bottom"`.
    MenuMoveToBottom,
    /// Layer context menu: `"Measure Δ"` (A/B cost toggle, OPEN-UI-10).
    MenuMeasureDelta,
    /// Layer context menu: `"Remove"`.
    MenuRemove,
    /// Plugin badge: `"Bundled"`.
    BadgeBundled,
    /// Plugin badge: `"Unverified"`.
    BadgeUnverified,
    /// Plugin metadata disclosure: `"Details"` (`▸` drawn by the panel).
    DetailsDisclosure,
    /// Row status pill: `"Trapped (TDR)"`.
    PillTrappedTdr,
    /// Row status pill: `"Missing plugin"` (absent-plugin placeholder).
    PillMissingPlugin,
    /// Row status pill: `"Defaults reset"`.
    PillDefaultsReset,

    /// Viewport toolbar toggle: `"Guides"` (ui-ux §4.4).
    ViewportGuides,
    /// Viewport toolbar hold-to-compare: `"Compare"` (`\` hint drawn by the panel).
    ViewportCompare,
    /// Divergent-mirror caption: `"Preview mirrored · Output normal"`.
    MirrorDivergentCaption,
    /// Video-well placeholder: `"Connecting camera…"`.
    PlaceholderConnecting,
    /// Video-well placeholder: `"No camera connected — open Camera selector"`.
    PlaceholderNoCamera,

    /// Inspector common section: `"Layer"`.
    SectionLayer,
    /// Inspector control: `"Enabled"`.
    ControlEnabled,
    /// Inspector control: `"Layer opacity"`.
    ControlLayerOpacity,
    /// Inspector control: `"Mask scope"`.
    ControlMaskScope,
    /// Mask-scope segment: `"All"`.
    ScopeAll,
    /// Mask-scope segment: `"BG"` (M5-disabled).
    ScopeBg,
    /// Mask-scope segment: `"FG"` (M5-disabled).
    ScopeFg,
    /// M5-disabled scope tooltip: `"Requires Person Cutout (M6)"`.
    ScopeM6Tooltip,
    /// Inspector disclosure: `"Advanced"` (`▸` drawn by the panel).
    AdvancedDisclosure,
    /// `file` param button: `"Choose File…"`.
    FileChoose,
    /// `file` param button: `"Clear"`.
    FileClear,
    /// `file` param empty-value placeholder: `"Using built-in asset"`.
    FileBuiltinPlaceholder,
    /// `file` param missing/oversized inline warning: `"File unavailable — using default"`.
    FileUnavailableWarning,
    /// Global-view undoable action: `"Reset All to Defaults"`.
    ActionResetAllDefaults,

    /// Diagnostics drawer tab: `"Timing"`.
    DiagTabTiming,
    /// Diagnostics drawer tab: `"Engine"`.
    DiagTabEngine,
    /// Diagnostics drawer tab: `"Plugins"`.
    DiagTabPlugins,
    /// Clickable gate pill: `"Over"` (selects the heaviest layer).
    GatePillOver,

    /// Quit-modal button: `"Save & Quit"` (ui-ux §5).
    QuitSaveAndQuit,
    /// Quit-modal button: `"Discard & Quit"` (ui-ux §5).
    QuitDiscardAndQuit,
    /// Quit-modal button: `"Cancel"` (ui-ux §5, `Escape`).
    QuitCancel,

    // ---- M5 Task 10 (additive; Layers/Inspector/Diagnostics panel labels
    // whose copy was not yet named in the frozen key set). Never reorder. ----
    /// Layer-stack footer prefix: `"Σ layers"` (ui-ux §4.3).
    SigmaLayers,
    /// M6-disabled built-in row in `+ Add Layer`: `"Person Cutout"`.
    BuiltinPersonCutout,
    /// M6-disabled built-in row in `+ Add Layer`: `"Background Blur"`.
    BuiltinBackgroundBlur,
    /// `Unverified` badge tooltip (community unsigned plugin).
    BadgeUnverifiedTooltip,
    /// Plugin details metadata: `"Tier 1 (WGSL)"` (ui-ux §4.3).
    Tier1Wgsl,
    /// Toggle param explicit state label: `"On"` (ui-ux §4.5).
    ToggleOn,
    /// Toggle param explicit state label: `"Off"`.
    ToggleOff,
    /// Unified rect placement control: `"Aspect Lock"` (ui-ux §4.5).
    AspectLock,
    /// Unified rect mini-preview caption (ui-ux §4.5, verbatim).
    RectPreviewCaption,
    /// Out-of-range clamp hint: `"Clamped to max"` (ui-ux §4.5).
    ClampHintMax,
    /// Out-of-range clamp hint: `"Clamped to min"`.
    ClampHintMin,
    /// Global-view AI model option: `"MODNet (Apache-2.0, default)"`.
    ModelModnet,
    /// Global-view section title: `"AI Model"`.
    AiModelSection,
    /// Global-view section title: `"Mask Quality"`.
    MaskQualitySection,
    /// Global-view RVM weights folder picker button: `"Choose Weights Folder…"`.
    ChooseRvmFolder,
    /// Global-view AI model option: `"RVM (User-loaded GPL-3.0)"`.
    ModelRvm,
    /// Global-view informational badge: `"AI inference activates in M6 — 0.0 ms active"`.
    ModelM6Badge,
    /// Global-view mask quality option: `"Fast 256"`.
    MaskQualityFast,
    /// Global-view mask quality option: `"Detailed 512"`.
    MaskQualityDetailed,
    /// Inspector section title for the shared cutout edge (`PersonCutout` only).
    MatteEdgeSection,
    /// MatteEdge shared caption: `"Shared cutout edge across all layers"`.
    MatteEdgeSharedCaption,
    /// MatteEdge control: `"Feather radius"`.
    MatteFeatherRadius,
    /// MatteEdge control: `"Threshold"`.
    MatteThreshold,
    /// MatteEdge control: `"Smooth"`.
    MatteSmooth,
    /// MatteEdge caption: `"Adjusts cutout edge softness in real time."`.
    MatteEdgeCaption,

    /// Timing row: `"Capture"`.
    StageCapture,
    /// Timing row: `"Unpack"`.
    StageUnpack,
    /// Timing row: `"Preprocess"`.
    StagePreprocess,
    /// Timing row: `"Inference"`.
    StageInference,
    /// Timing row: `"Control"`.
    StageControl,
    /// Timing row: `"Composite"`.
    StageComposite,
    /// Timing row: `"Pack"`.
    StagePack,
    /// Timing row: `"Output"`.
    StageOutput,
    /// Timing row: `"Total Active"` (separated from stage rows).
    TotalActiveLabel,
    /// Timing row: `"UI CPU Delta"` (strictly separate, `05` §9).
    UiCpuDeltaLabel,
    /// Timing row: `"Unattributed GPU"` (timestamps active).
    UnattributedGpuLabel,
    /// Timing pill: `"GPU TIMESTAMP_QUERY"`.
    TimestampGpuPill,
    /// Timing pill: `"CPU estimate (OPEN-UI-10)"`.
    TimestampCpuPill,

    /// Gate pill status: `"Performance OK"` (ui-ux §4.6).
    GateOkLabel,
    /// Gate pill status: `"Near budget"`.
    GateNearLabel,
    /// Gate pill status: `"Over budget"`.
    GateOverLabel,
    /// Bar cell label: `"UI Δ"` (strictly separate cell).
    UiDeltaLabel,
    /// Bar cell label: `"VRAM"`.
    VramLabel,
    /// Heaviest-layer detail button: `"Disable"`.
    ActionDisable,

    /// Engine row label: `"Model"`.
    EngineModel,
    /// Engine row label: `"Model input"`.
    EngineModelInput,
    /// Engine row label: `"EP chain"` (winning execution provider).
    EngineEpChain,
    /// Engine row label: `"AI capabilities"` (active AI features).
    EngineAiCaps,
    /// Engine row label: `"Resolution"`.
    EngineResolution,
    /// Engine row label: `"Mirror preview"`.
    EngineMirrorPreview,
    /// Engine row label: `"Mirror output"`.
    EngineMirrorOutput,
    /// Engine row value: `"none — M5"` (EP chain / winning EP).
    EpNoneM5,
    /// Engine row value: `"none (0 ms)"` (active AI capabilities).
    AiCapabilitiesNone,
    /// Model download status: `"Downloading…"` (no byte total yet).
    ModelDownloading,
    /// Engine row label: `"Pipeline cache"`.
    PipelineCacheLabel,
    /// Engine row label: `"Preview drops"`.
    PreviewDropsLabel,
    /// Engine row label: `"30 fps sheds"`.
    FpsShedsLabel,
    /// Engine inline warning: `"Asset budget exceeded"`.
    AssetBudgetExceededLabel,

    // ---- M5 Task 9 (additive; panel labels the Task 1/4 vocabulary missed) ----
    //
    // Kept strictly additive at the END of the enum — never reorder or remove
    // the variants above (Task 4 contract).
    /// I/O-bar popover button: `"Camera & Output"` (gear glyph drawn via
    /// [`StrKey::GlyphSettings`], ui-ux §4.1).
    IoBarCameraOutput,
    /// Popover section: `"Capture Mode & FPS"` (ui-ux §4.1).
    CaptureModeLabel,
    /// Popover section: `"Resolution"` (ui-ux §4.1).
    ResolutionLabel,
    /// Aspect segment: `"Fit"` (ui-ux §4.1).
    SegmentFit,
    /// Aspect segment: `"Fill"` (ui-ux §4.1).
    SegmentFill,
    /// Popover toggle: `"Mirror Preview (self-view only)"` (ui-ux §4.1).
    MirrorPreviewToggle,
    /// Popover toggle: `"Mirror Output (virtual camera)"` (ui-ux §4.1).
    MirrorOutputToggle,
    /// Popover section: `"UI Scale"` (ui-ux §4.1; percentages are numeric
    /// `format!` masks `100% | 125% | 150% | 200%`).
    UiScaleLabel,
    /// Capture codec label: `"Raw YUYV"` (ui-ux §4.1 mode examples).
    CaptureCodecRaw,
    /// Capture codec label: `"MJPG"` (ui-ux §4.1 mode examples).
    CaptureCodecMjpg,
    /// Popover section: `"Negotiated"` — the mode the device ACTUALLY
    /// negotiated (finding 17 / ui-ux §4.1 "negotiated/requested format &
    /// rate"); the dims and codec are numeric/codec masks, not literals.
    CaptureNegotiatedLabel,
    /// Linux troubleshooting disclosure header: `"Command failed?"`
    /// (`▸` drawn by the panel, ui-ux §4.2).
    CommandFailedHeader,
    /// Cadence pill shed suffix: `"shed"` (`ui-ux` §4.4 `30 fps (shed)`;
    /// the fps number is a `format!` mask).
    CadenceShedSuffix,
    /// Cadence pill idle suffix: `"idle"` (ui-ux §4.4 `1 fps (idle)`).
    CadenceIdleSuffix,
    /// AccessKit name base for the video well: `"Live camera preview"`
    /// (ui-ux §4.4; resolution + mirror suffix composed by the panel).
    A11yLivePreview,
    /// AccessKit mirror suffix: `"mirrored"` (ui-ux §4.4).
    A11yMirroredSuffix,
    /// Undo-toast button: `"Undo"`.
    ActionUndo,
    /// Divergent-mirror caption, preview-normal direction:
    /// `"Preview normal · Output mirrored"` (the mirror counterpart of the
    /// frozen [`StrKey::MirrorDivergentCaption`], ui-ux §4.4 "or vice versa").
    MirrorDivergentCaptionReversed,

    // ---- Glyphs (non-communicative symbols kept out of panel literals so
    // `string_table_lint` stays a clean pass; ui-ux §4.1/§4.2/§4.4 matrices) ----
    /// `"⚙"` — settings popover gear.
    GlyphSettings,
    /// `"▶"` — Start CTA.
    GlyphPlay,
    /// `"■"` — Stop CTA.
    GlyphStopSquare,
    /// `"×"` — Stop-retrying CTA / toast dismiss. UX-03 (Task 5, lead
    /// decision-2): was `"✕"` (U+2715), which no bundled font covers (the
    /// runtime has_glyph gate renders it as a box); `"×"` (U+00D7) is
    /// runtime-covered. Render sites paint a vector cross; the mod.rs
    /// narrow-rails toggle renders this value as text.
    GlyphCross,
    /// `"○"` — `Preview only` tally.
    GlyphCircle,
    /// `"●"` — `Virtual camera on` tally.
    GlyphDot,
    /// `"▲"` — warn tally (`Needs System Install` / `Camera Busy` /
    /// `Disconnected`, cadence shed).
    GlyphWarn,
    /// `"⊘"` — `Permission Denied` tally.
    GlyphDenied,
    /// `"↻"` — `Connecting` tally / `Recovering GPU…`.
    GlyphSpinner,
    /// `"⚠"` — `GPU Recovered` tally / banner.
    GlyphAlert,
    /// `"√"` — Copy feedback prefix. UX-03 (Task 5, lead decision-2): was
    /// `"✓"` (U+2713); U+2714 `"✔"` and U+2716 `"✖"` are banned (the former
    /// fails the runtime has_glyph gate, the latter is nondeterministic
    /// across runs). `"√"` (U+221A) is runtime-covered. host_banner paints a
    /// vector check for the Copy feedback.
    GlyphCheck,

    // ---- M5 Task 11 (additive; shell-supplied sink option labels) ----
    /// `"Preview (In-App)"` — the always-first output sink option (ui-ux §4.1).
    SinkPreviewName,
    /// `"Virtual Camera"` — platform virtual-camera sink option label
    /// (ui-ux §4.1; the `v4l2loopback` / `PipeWire` families).
    SinkVirtualCameraName,

    // ---- M5 final-review finding 5/26 (additive; end of the enum) ----
    /// Quit-modal save-failure copy (I/O): the draft stays open — nothing
    /// was discarded (finding 5).
    QuitSaveFailedIo,
    /// Quit-modal refusal copy: `"Default"` is read-only, Save & Quit needs
    /// a new name (finding 5).
    QuitSaveFailedDefault,
    /// Look-name field label inside the quit modal's Save As route
    /// (finding 5).
    QuitSaveAsNameLabel,

    // ---- M5 final-review finding 47 (additive; inspector.rs inline copy ----
    // ---- moved into the table so `string_table_lint` needs no exception) ----
    /// `"SrcOver"` — the manifest TOML blend identifier (technical label).
    BlendSrcOver,
    /// `"Additive"` — the manifest TOML blend identifier (technical label).
    BlendAdditive,
    /// `"Replace"` — the manifest TOML blend identifier (technical label).
    BlendReplace,
    /// `"X"` — Vec2Rect synchronized X field identifier (ui-ux.md naming).
    AxisFieldX,
    /// `"Y"` — Vec2Rect synchronized Y field identifier (ui-ux.md naming).
    AxisFieldY,
    /// `"W"` — Vec2Rect synchronized width field identifier (ui-ux.md naming).
    AxisFieldW,
    /// `"H"` — Vec2Rect synchronized height field identifier (ui-ux.md naming).
    AxisFieldH,
    /// Finding 26: one-time notice when `settings.toml` could not be read —
    /// defaults were applied and the file is left in place.
    SettingsLoadFailed,

    // ---- M5 UX remediation Task 1 (additive; frozen copy surface for
    // ---- Tasks 2–14 — plan item 4, exact strings the review pins). ----
    /// `"Starting…"` — CTA label while activation is in flight, before the
    /// sink reports live (UX-01; Task 2 adds the controller state).
    CtaStarting,
    /// `"Select camera"` — camera dropdown placeholder when nothing is
    /// selected (UX-01; review :120).
    SelectCamera,
    /// `"Select output"` — output dropdown placeholder when nothing is
    /// selected (UX-01; review :120).
    SelectOutput,
    /// `"Studio panels"` — label for the collapsed studio-panel disclosure
    /// (review :158).
    StudioPanels,
    /// `"Default is read-only. Enter a name to save a copy."` — replaces the
    /// undo-depth prompt on the read-only Default Look (review :202).
    DefaultReadOnlySaveCopy,
    /// `"AI matting arrives in M6"` — collapsed disclosure label where the
    /// AI matting controls will land (review :300).
    AiMattingM6Notice,
    /// `"Output fit"` — label beside Guides/Compare for the output-fit
    /// segment (review :242).
    OutputFitLabel,
    /// `"Fit (whole frame)"` — letterbox output-fit option (review :242).
    OutputFitContain,
    /// `"Fill (center-crop)"` — crop-to-fill output-fit option (review :242).
    OutputFitCover,
    /// `"Fit window to preview"` — explicit auto-fit action in the viewport
    /// toolbar/overflow menu (review :246).
    FitWindowToPreview,
    /// `"Drag"` — AccessKit name for the icon-only layer drag handle.
    A11yDrag,
    /// `"Layer menu"` — AccessKit name for the icon-only layer menu button.
    A11yLayerMenu,
    /// `"Expand"` — AccessKit name for the icon-only expand control.
    A11yExpand,
    /// `"Collapse"` — AccessKit name for the icon-only collapse control.
    A11yCollapse,
    /// `"Close"` — AccessKit name for the icon-only close control.
    A11yClose,
    // ---- M5 UX remediation Task 5 (UX-03; additive — lead-approved) ----
    /// `"Look menu"` — AccessKit name + tooltip for the icon-only Look-header
    /// menu button (inventory gap: the frozen set had row menus only).
    A11yLookMenu,
    /// `"Resize"` — visible tooltip + AccessKit name for the viewport gizmo
    /// corner handles (inventory gap: no resize affordance key existed).
    A11yResize,
    // ---- M5 UX remediation Task 12 (UX-09; additive — lead-approved) ----
    /// Non-blocking explanation when "Fit window to preview" cannot produce
    /// an exact fit (work-area clamp or the WM outcome); the preview stays
    /// centered (Task 10 center-fit fallback). Lead-approved additive key
    /// (T5 `A11yLookMenu`/`A11yResize` precedent).
    WindowFitLimited,
    /// Inline Look-name editor label: `"File name:"`.
    LookFileNameLabel,

    // ---- M6 Task 10 (additive; Model Manager, Right Rail tabs, RVM guided
    // ---- import, Cutout Edge & AI Diagnostics). Never reorder. ----
    /// Right rail tab: `"Inspector"`.
    RightRailInspector,
    /// Right rail tab: `"AI Models"`.
    RightRailAiModels,
    /// AI Models section header: `"AI Engine"`.
    AiEngineSection,
    /// AI Models list header: `"Matting Models"`.
    MattingModelsHeader,
    /// AI Models zero-bundled note: `"Stored in user data (0 bundled)"`.
    AiModelsZeroBundledNote,
    /// AI Engine idle status line.
    AiStatusIdle,
    /// AI Engine loading/compiling status line.
    AiStatusLoading,
    /// Inline compatibility notice shown on BiRefNet model card.
    BiRefNetAmdWarning,
    /// Inline Inspector notice when a matting plugin is selected without an active model.
    LayerRequiresMattingModelNotice,
    /// AI Engine CPU fallback label.
    AiStatusCpuFallback,
    /// CPU-EP automatic clamp badge: `"M256 clamp (CPU-EP)"`.
    M256ClampBadge,
    /// Missing-model notice title: `"AI Model Required"`.
    AiMissingModelTitle,
    /// Missing-model notice body.
    AiMissingModelBody,
    /// CTA switching right rail to AI Models: `"Open AI Models"`.
    ActionOpenAiModels,
    /// Compact setup button: `"Setup"`.
    ActionSetup,
    /// Layer rail footer idle label: `"AI idle (0.0 ms)"`.
    AiSharedFooterIdle,
    /// Tier badge: `"Best Quality"`.
    ModelTierBestQuality,
    /// Tier badge: `"Fast"`.
    ModelTierFast,
    /// Tier badge: `"Balanced"`.
    ModelTierBalanced,
    /// Tier badge: `"Low-Tier"`.
    ModelTierLowTier,
    /// Model card button: `"Download"`.
    ModelActionDownload,
    /// Model card button: `"Cancel"`.
    ModelActionCancel,
    /// Model card button: `"Activate"`.
    ModelActionUse,
    /// Model card button: `"Disable"`.
    ModelActionDisable,
    /// Model card button: `"Delete"`.
    ModelActionDelete,
    /// Model card inline confirm button: `"Confirm"`.
    ModelActionConfirm,
    /// Model card error retry button: `"Retry"`.
    ModelActionRetry,
    /// Model card active label: `"Active"`.
    ModelStateActive,
    /// Model card verifying status: `"Verifying SHA-256…"`.
    ModelStateVerifying,
    /// Suitability warning for dGPU model on CPU-EP.
    ModelSuitabilityDgpuWarning,
    /// Suitability warning for balanced model on CPU-EP.
    ModelSuitabilityBalancedWarning,
    /// RVM guided card title.
    RvmCardTitle,
    /// RVM attribution line.
    RvmAttribution,
    /// Verbatim GPL-3.0 notice from `docs/design/02-inference-plane.md` §3.2.
    RvmLicenseNotice,
    /// RVM recommended filenames hint.
    RvmRecommendedFiles,
    /// RVM external link button: `"Go to download ↗"`.
    RvmGoToDownload,
    /// RVM import button: `"Import .onnx file…"`.
    RvmImportOnnx,
    /// RVM replace file button: `"Change…"`.
    RvmChangeFile,
    /// `.pth` import rejection message.
    RvmPthRejected,
    /// RVM recurrent state badge: `"Recurrent (EMA off)"`.
    RvmRecurrentBadge,
    /// Custom `.onnx` disclosure header.
    CustomOnnxDisclosure,
    /// Custom `.onnx` browse button: `"Browse .onnx…"`.
    CustomOnnxBrowse,
    /// Custom `.onnx` empty path label.
    CustomOnnxNone,
    /// Inspector cutout edge section header: `"Cutout Edge"`.
    CutoutEdgeSection,
    /// Inspector cutout edge no-reload caption.
    CutoutEdgeNoReloadCaption,
    /// Diagnostics timing row: `"Postprocess"`.
    StagePostprocess,
    /// Diagnostics engine row: `"Active EP"`.
    DiagActiveEp,
    /// Diagnostics engine row: `"Capabilities"`.
    DiagCapabilities,
    /// Diagnostics engine row: `"Active Model"`.
    DiagActiveModel,
    /// Diagnostics engine row: `"Digest"`.
    DiagDigest,
    /// Diagnostics engine row: `"Mask Pipeline"`.
    DiagMaskPipeline,
    /// Diagnostics engine row: `"Mask Clamp"`.
    DiagMaskClamp,
    /// Diagnostics engine row: `"Last Warmup"`.
    DiagLastWarmup,
    /// Warmup suffix: `"excluded"`.
    DiagWarmupExcluded,
    /// No-GPU-provider fallback label.
    DiagNoGpuProvider,
    /// Decoupled inference badge: `"30 Hz decoupled"`.
    DiagDecoupled30Hz,
    /// Global reset button: `"Reset All Layers to Defaults"`.
    ActionResetAllLayers,
    /// One-click polkit system dependency installer: `"Install System Dependencies…"`.
    ActionInstallSystemDeps,
    /// Top I/O bar dropdown trigger: `"Menu"`.
    MenuTools,
    /// Top I/O bar menu item: `"Models"`.
    MenuModels,
    /// Top I/O bar menu item: `"Plugins"`.
    MenuPlugins,
    /// Top I/O bar menu item: `"Doctor"`.
    MenuDoctor,
    /// Top I/O bar menu item: `"Help"`.
    MenuHelp,
    /// Guided system setup modal title.
    SetupModalTitle,
    /// Guided system setup modal intro sentence.
    SetupModalIntro,
    /// Setup modal row: `"System"`.
    SetupModalOsLabel,
    /// Setup modal row: `"Kernel"`.
    SetupModalKernelLabel,
    /// Setup modal row: `"GPU"`.
    SetupModalGpuLabel,
    /// Setup modal row: `"Virtual Camera (v4l2loopback)"`.
    SetupModalVcamLabel,
    /// Setup modal row: `"AI Runtime"`; the modal appends the platform library
    /// name via [`crate::app::i18n::StringTable::setup_ort_label`].
    SetupModalOrtLabel,
    /// Setup modal row: `"Python 3 (venv)"`.
    SetupModalPythonLabel,
    /// Setup modal row: `"ONNX tools (onnx / onnxsim)"`.
    SetupModalPythonToolsLabel,
    /// Setup modal note when only user-space Python tools are missing.
    SetupModalNoPasswordNote,
    /// Setup modal status badge: `"Ready"`.
    SetupModalReady,
    /// Setup modal status badge: `"Missing"`.
    SetupModalMissing,
    /// Setup modal password label: `"Admin password"`.
    SetupModalPasswordLabel,
    /// Setup modal password hint.
    SetupModalPasswordHint,
    /// Setup modal planned commands header: `"Planned commands"`.
    SetupModalCommandLabel,
    /// Setup modal primary button: `"Install Now"`.
    SetupModalInstallNow,
    /// Setup modal re-check button: `"Re-check"`.
    SetupModalReprobe,
    /// Setup modal installing label: `"Installing…"`.
    SetupModalInstalling,
    /// Setup modal log header: `"Installation log"`.
    SetupModalLogsLabel,
    /// Setup modal close button: `"Close"`.
    SetupModalClose,
    /// Setup modal hint when Python 3 and Homebrew are both missing (macOS).
    SetupModalHomebrewMissing,
    /// The brew.sh install command shown with a Copy button; never run by the app.
    SetupModalHomebrewInstallCommand,
    /// Model Manager modal title: `"AI Model Manager"`.
    ModelModalTitle,
    /// Model Manager modal intro text.
    ModelModalIntro,
    /// Model Manager modal row: `"Tier"`.
    ModelModalTierLabel,
    /// Model Manager modal row: `"License"`.
    ModelModalLicenseLabel,
    /// Model Manager modal row: `"Input Resolution"`.
    ModelModalInputLabel,
    /// Model Manager modal row: `"Download Size"`.
    ModelModalSizeLabel,
    /// Model Manager modal row: `"Post-Download"`.
    ModelModalOptimizeLabel,
    /// Model Manager modal post-download value for onnxsim optimization.
    ModelModalOptimizeOnnxsim,
    /// Model Manager modal post-download value for direct ONNX.
    ModelModalOptimizeNone,
    /// Model Manager modal row: `"Status"`.
    ModelModalStatusLabel,
    /// Model Manager modal log header: `"Activity log"`.
    ModelModalLogsLabel,
    /// Model Manager modal primary button: `"Download & Optimize"`.
    ModelModalDownloadAndOptimize,
    /// Model Manager modal close button: `"Close"`.
    ModelModalClose,
    /// Action opening the Model Manager modal: `"Open Model Manager…"`.
    ModelActionOpenManager,
    /// Model card action: `"Setup…"`.
    ModelActionSetup,
    /// Model card action: `"Manage…"`.
    ModelActionManage,
    /// Model card action: `"View Progress…"`.
    ModelActionViewProgress,
    /// Model converting status: `"Optimizing (onnxsim)…"`.
    ModelStateConverting,
    /// Model Manager action: `"Convert"`.
    ModelActionConvert,
    /// Model Manager selector tab: `"Custom .onnx"`.
    ModelModalCustomTitle,
    /// Model Manager post-import value for local RVM/custom conversion.
    ModelModalOptimizeAutoImport,
    /// Model Manager license label for custom imported `.onnx` models: `"Custom"`.
    ModelModalCustomLicense,
    /// Model Manager RVM supported static presets label: `"256×256 · 512×512"`.
    ModelModalRvmInputResolutions,

    // ---- M5b Plugin Manager (additive; never reorder existing variants) ----
    /// Plugin Manager modal title: `"Plugin Manager"`.
    PluginModalTitle,
    /// Plugin Manager modal subtitle.
    PluginModalSubtitle,
    /// Layer Rail / Diagnostics trigger button: `"Manage Plugins"`.
    PluginActionManage,
    /// Plugin Manager modal close button: `"Close"`.
    PluginModalClose,
    /// Plugin Manager tab 1: `"Marketplace"`.
    PluginTabMarketplace,
    /// Plugin Manager tab 2: `"GitHub"`.
    PluginTabGitHub,
    /// Plugin Manager tab 3: `"Installed"`.
    PluginTabInstalled,
    /// Trust badge for Marketplace plugins: `"Verified"`.
    BadgeVerified,
    /// Tooltip for `Verified` badge.
    BadgeVerifiedTooltip,
    /// Source badge for GitHub plugins: `"GitHub"`.
    PluginSourceGitHub,
    /// Capability badge for matting plugins: `"AI: matting"`.
    PluginAiMattingBadge,
    /// Status badge for rejected plugins: `"Rejected"`.
    PluginBadgeRejected,
    /// Status badge for TDR-trapped plugins: `"Trapped"`.
    PluginBadgeTrapped,
    /// Marketplace Coming Soon card title.
    PluginMarketplaceComingSoonTitle,
    /// Marketplace Coming Soon card body (no pricing/monetary info).
    PluginMarketplaceComingSoonBody,
    /// Marketplace CTA switching to the GitHub tab.
    PluginMarketplaceInstallFromGitHub,
    /// GitHub tab section heading.
    PluginGitHubSectionTitle,
    /// GitHub URL input placeholder.
    PluginGitHubUrlPlaceholder,
    /// GitHub URL helper note (`main`/`master`).
    PluginGitHubUrlHint,
    /// GitHub tab install trigger: `"Install"`.
    PluginActionInstall,
    /// Inline URL hint for release/tag URLs.
    PluginInvalidUrlReleaseHint,
    /// Generic invalid GitHub URL hint.
    PluginInvalidUrlGeneric,
    /// Pre-download unverified warning title.
    PluginRiskWarningTitle,
    /// Verbatim pre-download unverified risk warning body.
    PluginRiskWarningBody,
    /// Sandbox capability note inside risk warning.
    PluginRiskWarningSandboxNote,
    /// Acknowledgment checkbox label inside risk warning.
    PluginRiskWarningAckCheckbox,
    /// Link button opening the target repository in browser.
    PluginActionOpenRepository,
    /// Primary CTA after acknowledging risk: `"Download & Install"`.
    PluginActionDownloadAndInstall,
    /// Generic Plugin Manager cancel button: `"Cancel"`.
    PluginActionCancel,
    /// State C progress card heading.
    PluginPhaseDownloadingTitle,
    /// State C validating status label.
    PluginPhaseValidating,
    /// State C installing status label.
    PluginPhaseInstalling,
    /// State C logs heading: `"Logs"`.
    PluginLogsLabel,
    /// Tooltip on disabled Cancel during final atomic install rename.
    PluginInstallCancelDisabledTooltip,
    /// State C2 multi-plugin selector heading.
    PluginSelectTitle,
    /// State C2 select-all button: `"Select All"`.
    PluginActionSelectAll,
    /// State C2 select-none button: `"Select None"`.
    PluginActionSelectNone,
    /// State C2 base label: `"Install Selected"`.
    PluginActionInstallSelected,
    /// State C2 row label when a candidate is already installed.
    PluginAlreadyInstalledWillUpdate,
    /// State C2 disabled row suffix: `"(disabled)"`.
    PluginDisabledRowSuffix,
    /// State D single-plugin completion heading.
    PluginInstalledReadyTitle,
    /// Completion / Installed card action: `"+ Add Layer"`.
    PluginActionAddLayer,
    /// Completion card action: `"View in Installed"`.
    PluginActionViewInInstalled,
    /// Completion card action: `"Install Another"`.
    PluginActionInstallAnother,
    /// Cancelled install notice.
    PluginCancelledNotice,
    /// Error recovery button: `"Try Again"`.
    PluginActionTryAgain,
    /// Error dismiss button: `"Dismiss"`.
    PluginActionDismiss,
    /// Installed tab search filter label.
    PluginFilterLabel,
    /// Installed tab search placeholder.
    PluginSearchPlaceholder,
    /// Installed tab clear search filter button.
    PluginActionClearFilter,
    /// Quiet footer caption when only bundled plugins exist.
    PluginNoCommunityPluginsCaption,
    /// Fallback when a manifest has no description.
    PluginNoDescription,
    /// Fallback when a manifest has no publisher and no GitHub owner.
    PluginUnknownDeveloper,
    /// Footer label before user plugins directory path.
    PluginUserPluginsDirLabel,
    /// Installed card link button: `"Open Repo"`.
    PluginActionOpenRepo,
    /// Details tier label for Tier-1 WGSL plugins.
    PluginTier1Wgsl,
    /// Details tier label for Tier-2 Wasm plugins.
    PluginTier2Wasm,
    /// Details metadata prefix: `"Installed"`.
    PluginDetailsInstalledOn,
    /// Details metadata prefix: `"Branch"`.
    PluginDetailsBranch,
    /// Details metadata prefix: `"SHA-256"`.
    PluginDetailsSha256,
    /// Installed tab update check button: `"Check Updates"`.
    PluginActionCheckUpdates,
    /// Update status: `"Checking…"`.
    PluginUpdateChecking,
    /// Update status: `"Up to date"`.
    PluginUpdateUpToDate,
    /// Update status: `"Update available"`.
    PluginUpdateAvailable,
    /// Update action button: `"Update"`.
    PluginActionUpdate,
    /// Update status: `"Check failed"`.
    PluginUpdateCheckFailed,
    /// Rate-limit notice when GitHub returns HTTP 429/403.
    PluginUpdateRateLimited,
    /// Installed card action: `"Uninstall"`.
    PluginActionUninstall,
    /// Inline uninstall confirmation button: `"Confirm Uninstall"`.
    PluginActionConfirmUninstall,
    /// Error card heading.
    PluginErrorTitle,
    /// Standalone bundled-ID collision error copy.
    PluginErrorBundledCollision,

    // ---- M7 Tier-2 Interactive Plugins (additive; never reorder) ----
    /// Tier-2 layer row badge: `"Wasm"`.
    Tier2WasmBadge,
    /// Tier-2 idle layer metadata: `"Idle (0 ms GPU)"`.
    Tier2IdleZeroGpu,
    /// Tier-2 trapped layer metadata: `"Trapped — Click to reset"`.
    Tier2TrappedClickReset,
    /// Inspector trapped-plugin banner title.
    PluginTrappedBannerTitle,
    /// Recovery button: `"Reset & Re-enable"`.
    PluginResetAndReenable,
    /// Diagnostics timing row label: `"Control (Wasm)"`.
    StageControlWasm,
    /// Diagnostics plugin table counter label: `"Traps"`.
    PluginDiagTraps,
    /// Diagnostics plugin table counter label: `"Overruns"`.
    PluginDiagOverruns,
    /// Read-only blend mode suffix for interactive shaders: `"fixed by shader"`.
    BlendFixedByShader,
    /// Model Manager warning shown before/during heavy local ONNX conversion and GPU compilation.
    ModelModalHeavyConvertWarning,

    // ---- Diagnostics Log View (additive; never reorder existing variants) ----
    /// Diagnostics log view heading: `"Logs"`.
    DiagLogsHeading,
    /// Diagnostics log view switch: `"Enable"`.
    DiagLogsEnable,
    /// Diagnostics log view switch: `"Disable"`.
    DiagLogsDisable,
    /// Diagnostics log view clear button: `"Clear"`.
    DiagLogsClear,
    /// Diagnostics log view levels filter label: `"Levels:"`.
    DiagLogsLevelsLabel,
    /// Diagnostics log view channels filter label: `"Channels:"`.
    DiagLogsChannelsLabel,
    /// Diagnostics log level chip: `"Error"`.
    DiagLogsLevelError,
    /// Diagnostics log level chip: `"Info"`.
    DiagLogsLevelInfo,
    /// Diagnostics log level chip: `"Debug"`.
    DiagLogsLevelDebug,
    /// Diagnostics log channel chip: `"AI"`.
    DiagLogsChannelAi,
    /// Diagnostics log channel chip: `"GPU"`.
    DiagLogsChannelGpu,
    /// Diagnostics log channel chip: `"I/O"`.
    DiagLogsChannelIo,
    /// Diagnostics log channel chip: `"Plugins"`.
    DiagLogsChannelPlugin,
    /// Diagnostics log channel chip: `"UI"`.
    DiagLogsChannelUi,
    /// Diagnostics log channel chip: `"ORT"`.
    DiagLogsChannelOrt,
    /// Diagnostics log channel chip: `"Plugin Guest"`.
    DiagLogsChannelPluginGuest,
    /// Diagnostics log view hint when disabled.
    DiagLogsDisabledHint,
    /// Diagnostics log view placeholder when enabled with zero collected lines.
    DiagLogsEmptyHint,

    // ---- M8 Windows Dependencies Installer (additive; never reorder) ----
    /// Setup modal hint when Python 3.12 and `winget` are both missing (Windows).
    SetupModalWingetMissing,
    /// Manual Python 3.12 download URL shown with a Copy button; never opened automatically.
    SetupModalWingetInstallCommand,

    // ---- Auto update check (additive; never reorder) ----
    /// Prefix label shown in the inline update-available banner.
    UpdateAvailableLabel,

    // ---- M10 macOS Preview Window (additive; never reorder) ----
    /// Popup OS window title: `"GreenCam Virtual Camera Preview"`.
    PreviewWindowTitle,
    /// Honest popup tally: `"Preview window on"` (not a virtual camera).
    TallyPreviewWindowOn,

    // ---- Diagnostics bar Help button (additive; never reorder) ----
    /// Compact Help button label in the diagnostics bar: `"? Help"`.
    HelpButtonLabel,
    /// Compact Help button tooltip in the diagnostics bar.
    HelpButtonTooltip,

    // ---- GIPHY GIF Search modal (additive; never reorder) ----
    /// Inspector file picker button beside `"Choose File…"`: `"Search GIF"`.
    FileSearchGif,
    /// GIPHY modal heading: `"Search GIF on GIPHY"`.
    GifModalTitle,
    /// Search box hint text: `"Search GIPHY…"`.
    GifModalSearchHint,
    /// Search submit button: `"Search"`.
    GifModalSearchButton,
    /// Catalog toggle for regular GIFs: `"GIFs"`.
    GifModalTabGifs,
    /// Catalog toggle for transparent stickers: `"Stickers"`.
    GifModalTabStickers,
    /// Catalog toggle for locally downloaded GIFs: `"Downloaded"`.
    GifModalTabDownloaded,
    /// Empty-state guidance when no downloaded GIFs exist yet.
    GifModalNoDownloaded,
    /// Downloaded tab delete mode trigger: `"Delete"`.
    GifModalDelete,
    /// Downloaded tab delete mode confirm button: `"OK"`.
    GifModalDeleteOk,
    /// Downloaded tab delete mode cancel button: `"Cancel"`.
    GifModalDeleteCancel,
    /// Downloaded tab delete mode prompt: `"Select images to delete:"`.
    GifModalDeleteHint,
    /// Empty-state guidance before the first query.
    GifModalPromptEmpty,
    /// Busy label while fetching search results: `"Searching GIPHY…"`.
    GifModalSearching,
    /// Empty results label: `"No GIFs found for that query."`.
    GifModalNoResults,
    /// Load-more fallback button: `"Load more"`.
    GifModalLoadMore,
    /// Busy label while fetching the next page: `"Loading more…"`.
    GifModalLoadingMore,
    /// Busy label while downloading a clicked GIF: `"Downloading GIF…"`.
    GifModalDownloading,
    /// GIPHY attribution footer: `"Powered by GIPHY"`.
    GifModalAttribution,
    /// Modal close button: `"Close"`.
    GifModalClose,

    // ---- Wi-Fi phone camera companion (additive; never reorder) ----
    /// Viewport placeholder while waiting for the phone to start streaming.
    PlaceholderWaitingForCamera,
    /// Wi-Fi setup modal title.
    WifiModalTitle,
    /// Wi-Fi setup step 1 heading.
    WifiStep1Title,
    /// Wi-Fi setup step 1 body copy.
    WifiStep1Body,
    /// Recommended mobile browser hint shown in the pairing modal.
    WifiBrowserRecommendation,
    /// Wi-Fi setup step 2 heading.
    WifiStep2Title,
    /// Wi-Fi setup step 2 plain-language TLS explanation.
    WifiStep2Explain,
    /// Wi-Fi setup step 2 iOS Safari tap instructions.
    WifiStep2IosSteps,
    /// Wi-Fi setup step 2 Android Chrome tap instructions.
    WifiStep2AndroidSteps,
    /// Wi-Fi setup step 3 heading.
    WifiStep3Title,
    /// Wi-Fi setup step 3 status while waiting for pairing.
    WifiStep3Waiting,
    /// Wi-Fi setup step 3 status once paired.
    WifiStep3Paired,
    /// Green button to disconnect current phone and show a fresh pairing QR.
    WifiPairAnotherSession,
    /// Copy pairing URL button label.
    WifiCopyUrl,
    /// Copy feedback label.
    WifiCopied,
    /// LAN network interface dropdown label.
    WifiNetworkInterface,
    /// Compact viewport button to reopen the QR pairing modal.
    WifiShowQrButton,
    /// Modal cancel/close button label.
    WifiCancelButton,
    /// Button to rotate the pairing PIN.
    WifiRegeneratePin,
    /// Banner shown when a virtual camera sink rejects portrait output.
    WifiPortraitVcamFallback,

    // ---- 2027 Quiet Broadcast Desk redesign (additive; never reorder) ----
    /// Appearance selector label: `"Appearance"`.
    AppearanceLabel,
    /// Appearance option: `"System"`.
    AppearanceSystem,
    /// Appearance option: `"Light"`.
    AppearanceLight,
    /// Appearance option: `"Dark"`.
    AppearanceDark,
    /// Toolbar quick pill: `"Models"`.
    ToolbarModels,
    /// Toolbar quick pill: `"Plugins"`.
    ToolbarPlugins,
    /// Toolbar overflow button tooltip/label: `"More tools"`.
    ToolbarMoreTools,
    /// Look bar primary button: `"Save"`.
    ToolbarSave,
    /// Compact diagnostics gate pill label: `"Performance OK"`.
    DiagPerformanceOkShort,
}
