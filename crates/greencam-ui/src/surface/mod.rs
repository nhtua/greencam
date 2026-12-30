//! Layer 2: the wgpu 31 surface — shared `Surface`/`Device`/`Queue`, swapchain
//! cadence, and preview present (M5 spec §3, §6.6). Zero egui/egui_winit/winit/rfd
//! types here (enforced by `tests/ui_boundary_scan.rs` and the
//! `--no-default-features` compile).
//!
//! * [`cadence`] — Task 5 `PreviewCadenceGovernor` (consumed, not modified).
//! * [`presenter`] — Task 8a [`PreviewPresenter`]: the non-sRGB window surface,
//!   the exact 7-variant `CurrentSurfaceTexture` table, phase-separated frame
//!   handling, and TDR/resize sync.
//! * [`coordinator`] — Task 2 combined UI submit/poll foundation.
//! * [`runtime`] — Task 8a [`AppRuntime`]: the headless-testable tick order.
//!
//! This file owns the frontend-facing contracts Task 8b implements
//! ([`UiRendererBackend`], [`UiFrontend`]) and the runtime-facing contracts
//! ([`PresenterPort`], [`FrameInput`], [`PaintOutput`], [`SurfaceFrameOutcome`]).

pub mod cadence;
pub mod coordinator;
pub mod presenter;
pub mod runtime;

use wgpu::{CommandEncoder, Device, Queue, TextureFormat, TextureView};

use crate::app::i18n::StringTable;
use crate::app::{UiCommand, UiViewModel};
use greencam_gpu::compositor::PreviewSlot;

pub use cadence::{PreviewCadence, PreviewCadenceGovernor, WindowAttention};
pub use coordinator::{CombinedPresenter, UiSubmission, WgpuUiSubmission};
pub use presenter::{
    classify, is_srgb_surface_format, pick_present_mode, pick_surface_format, PendingSurfaceFrame,
    PhasePresenter, PresenterError, PreviewPresenter, SurfaceApi, SurfaceFactory,
    SurfaceTextureCase, SurfaceTickAction, WgpuSurfaceApi,
};
pub use runtime::{build_runtime, AppRuntime, PortHandle, PreviewSource, TickReport};

/// All three preview slots in rebind order (spec §6.2: frozen discriminants
/// `CameraBase = 0`, `TargetA = 1`, `TargetB = 2`). TDR/resize sync rebinds
/// every slot so no stale cross-device view survives.
pub const PREVIEW_SLOTS: [PreviewSlot; 3] = [
    PreviewSlot::CameraBase,
    PreviewSlot::TargetA,
    PreviewSlot::TargetB,
];

/// What [`PresenterPort::sync_generations`] decided for one tick (spec §6.6):
/// nothing to do, rebind the three preview slots (resize/reconfigure), or run
/// the full TDR sequence (device generation bumped — `AppRuntime` skips the UI
/// pass, then [`AppRuntime::recover_tdr`] executes reconfigure + rebuild +
/// rebind once the shell hands over the post-recovery handles).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PresenterSync {
    /// Generations unchanged — present normally.
    UpToDate,
    /// `target_generation` changed: rebind all 3 [`PreviewSlot`]s with fresh
    /// views before the next UI pass.
    TargetRebind,
    /// `device_generation` changed (or `tick_render` returned
    /// [`crate::app::port::RenderError::DeviceLost`]): skip the UI pass for
    /// this dropped frame and recover via [`AppRuntime::recover_tdr`].
    DeviceRebuild,
}

/// Combine the main and optional popup generation decisions. A device rebuild
/// always wins: neither surface may encode until both have fresh handles.
#[must_use]
pub fn combine_presenter_sync(main: PresenterSync, popup: Option<PresenterSync>) -> PresenterSync {
    let popup = popup.unwrap_or(PresenterSync::UpToDate);
    if main == PresenterSync::DeviceRebuild || popup == PresenterSync::DeviceRebuild {
        PresenterSync::DeviceRebuild
    } else if main == PresenterSync::TargetRebind || popup == PresenterSync::TargetRebind {
        PresenterSync::TargetRebind
    } else {
        PresenterSync::UpToDate
    }
}

/// Per-tick input the frontend renders from (spec §6.6). The surface size is
/// in **physical pixels** (OPEN-UI-5: the surface configures in physical
/// pixels; the frontend multiplies by its own window `scale_factor` and the
/// user `ui_scale` for chrome while the preview quad stays native-res).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FrameInput {
    /// Physical surface width in pixels (0 headless — no surface).
    pub surface_width: u32,
    /// Physical surface height in pixels (0 headless — no surface).
    pub surface_height: u32,
    /// Monotonic milliseconds since runtime start (telemetry/animation clock).
    pub now_ms: u64,
}

/// What [`UiFrontend::run`] painted this tick. `painted == false` skips the
/// encode/submit/present entirely (the frontend declines the repaint).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Default)]
pub struct PaintOutput {
    /// `true` → the presenter encodes + submits + presents this tick.
    pub painted: bool,
}

/// Result of one [`AppRuntime::tick`] present path (spec §6.6 table) plus the
/// runtime-level outcomes (TDR, shed, headless).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SurfaceFrameOutcome {
    /// UI pass encoded, submitted, presented (normal preview).
    Presented,
    /// Presented, but the swapchain went suboptimal: the presenter reconfigures
    /// on the next tick.
    PresentedSuboptimal,
    /// Acquisition outdated: surface reconfigured, UI pass skipped this tick.
    Reconfigured,
    /// Timeout/validation acquisition failure: UI pass skipped, frame counted
    /// dropped by the presenter.
    Dropped,
    /// Window occluded: UI pass skipped; the runtime idles the governor to
    /// `Idle1Hz`.
    Occluded,
    /// Surface lost: recreated via the injected factory + reconfigured.
    SurfaceRecreated,
    /// Render tick failed or `device_generation` bumped: TDR recovery ran
    /// (surface reconfigure + backend rebuild + 3-slot rebind), UI skipped.
    DeviceLost,
    /// The cadence governor shed this frame (cap/shed/idle): no UI pass.
    Shed,
    /// The frontend declined to paint: no encode/submit/present.
    NotPainted,
    /// No UI stack (headless): the pipeline tick still ran.
    NoSurface,
}

/// The UI rendering backend seam (spec §6.6, plan Task 8a). Task 8b's
/// `EguiWgpu31Renderer` implements it; [`PreviewPresenter::present`] drives it.
/// All methods are infallible — wgpu traps internally on real device errors.
pub trait UiRendererBackend {
    /// Bind one external preview texture for [`PreviewSlot`] (zero-copy preview
    /// quad). Called off the hot path only: at startup, on TDR rebuild, and on
    /// `target_generation` change (resize/reconfigure) — never per frame.
    fn bind_external_texture(&mut self, slot: PreviewSlot, view: &TextureView);

    /// Encode the UI pass onto `encoder`, drawing the preview texture from
    /// `target` (the acquired surface texture view). The second submit of a
    /// preview tick (≤ 2 submits/frame, AM-29). Zero per-frame bind-group
    /// creation: the backend's three `PreviewSlot` bind groups are pre-bound
    /// via [`Self::bind_external_texture`].
    fn prepare_and_encode(&mut self, encoder: &mut CommandEncoder, target: &TextureView);

    /// TDR recovery (spec §6.6): re-upload the CPU shadow of the font/image
    /// atlas and rebuild pipelines on the fresh `device`/`queue`. Called
    /// BEFORE any UI encode on the new device (no cross-device commands).
    fn rebuild_on_device_lost(
        &mut self,
        device: &Device,
        queue: &Queue,
        surface_format: TextureFormat,
    );
}

/// The replaceable UI frontend seam (spec §6.6, plan Task 8a). Task 8b's
/// `EguiFrontend` implements it. Panels read only `&UiViewModel` +
/// `&StringTable` and append [`UiCommand`]s; zero pipeline/std::fs calls.
pub trait UiFrontend {
    /// One frontend pass: render the view model, return the user's commands
    /// and what was painted.
    fn run(
        &mut self,
        vm: &UiViewModel,
        strings: &StringTable,
        input: FrameInput,
    ) -> (Vec<UiCommand>, PaintOutput);
}

/// The runtime's seam over the platform presenter (spec §6.6):
/// [`PreviewPresenter`] implements it; headless tests inject a recording mock.
/// Generation bookkeeping lets [`AppRuntime`] detect TDR (`device_generation`
/// change) and resize/reconfigure (`target_generation` change) from the owned
/// [`crate::app::port::RenderTickOutcome`].
pub trait PresenterPort {
    /// The device generation the presenter's cloned `Device`/`Queue` belong to.
    fn device_generation(&self) -> u64;
    /// The render-target generation last rebound.
    fn target_generation(&self) -> u64;
    /// Record one tick's generations; returns what the runtime must do.
    /// `0`/`0` means "unset" (presenter built before the first tick): the
    /// first sync adopts the baseline — and if the baseline's
    /// `target_generation` is above 1 the engine already replaced the
    /// preview targets (finding 8: every replacement, including the first
    /// install, bumps the epoch), so the sync returns `TargetRebind`.
    fn sync_generations(&mut self, device_generation: u64, target_generation: u64)
        -> PresenterSync;
    /// TDR (spec §6.6): swap the cloned `Device`/`Queue` to the post-recovery
    /// handles and reconfigure the surface on the NEW device — strictly before
    /// any UI encode (no cross-device panics).
    fn reconfigure_for_tdr(
        &mut self,
        device: Device,
        queue: Queue,
        device_generation: u64,
        target_generation: u64,
    );
    /// Physical surface size for [`FrameInput`] (OPEN-UI-5).
    fn surface_size(&self) -> (u32, u32);
    /// The non-sRGB surface format (backend rebuild target).
    fn surface_format(&self) -> TextureFormat;
    /// One present pass: acquire → encode UI (via `backend`) → submit →
    /// present, applying the exact 7-variant `CurrentSurfaceTexture` table.
    fn present(&mut self, backend: &mut dyn UiRendererBackend) -> SurfaceFrameOutcome;
    /// Monotonic preview frames dropped by acquisition failures
    /// (Timeout/Validation/Lost-recreate-failed).
    fn frames_dropped(&self) -> u64;
}
