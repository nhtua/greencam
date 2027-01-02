//! [`PreviewPresenter`] — the wgpu 31 window surface + preview present path
//! (M5 spec §6.6, plan Task 8a). Owns the non-sRGB `SurfaceConfiguration`,
//! cloned `Device`/`Queue`, and the device/target generation counters.
//!
//! The exact 7-variant `CurrentSurfaceTexture` table is split so every branch
//! is testable headlessly:
//!
//! * [`SurfaceTextureCase::from_current_texture`] — the exhaustive wgpu match
//!   (compile-time proof all 7 variants are covered).
//! * [`classify`] — the case → action mapping, pure and fully unit-tested.
//! * [`PreviewPresenter::present`] — applies actions against the surface.
//!
//! A real `wgpu::Surface` cannot be created headlessly (every native
//! `SurfaceTarget` needs a live window/display handle — greencam-gpu documents
//! this), so the surface sits behind [`SurfaceApi`]: headless tests inject a
//! mock recording `configure` calls and returning canned
//! `CurrentSurfaceTexture`s; production wraps a real `wgpu::Surface<'static>`
//! via [`WgpuSurfaceApi`]. With no surface at all (headless pipeline),
//! [`PreviewPresenter::present`] returns [`SurfaceFrameOutcome::NoSurface`]
//! and touches nothing else.

use std::fmt;

use wgpu::{
    CommandEncoder, CommandEncoderDescriptor, CompositeAlphaMode, CurrentSurfaceTexture, Device,
    PollType, PresentMode, Queue, SurfaceCapabilities, SurfaceColorSpace, SurfaceConfiguration,
    SurfaceTexture, TextureFormat, TextureUsages, TextureViewDescriptor,
};

use crate::surface::{PresenterPort, PresenterSync, SurfaceFrameOutcome, UiRendererBackend};

/// One of the seven wgpu 31 `CurrentSurfaceTexture` variants, name-only so
/// every branch is constructible in headless tests (`SurfaceTexture` payloads
/// cannot be built without a live surface).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SurfaceTextureCase {
    /// Texture acquired — encode + submit + present.
    Success,
    /// Texture acquired, swapchain suboptimal — present, reconfigure next tick.
    Suboptimal,
    /// Surface size/config outdated — reconfigure, skip this tick.
    Outdated,
    /// Acquisition timed out — skip, count the drop.
    Timeout,
    /// Window fully occluded — skip, idle the governor to 1 Hz.
    Occluded,
    /// Surface lost — recreate + reconfigure, skip this tick.
    Lost,
    /// Acquisition failed validation — skip, count the drop.
    Validation,
}

impl SurfaceTextureCase {
    /// The exhaustive wgpu 31 mapping — the `match` is compile-time proof that
    /// all seven `CurrentSurfaceTexture` variants are covered (adding an
    /// upstream variant fails the build here).
    #[must_use]
    pub fn from_current_texture(tex: &CurrentSurfaceTexture) -> Self {
        match tex {
            CurrentSurfaceTexture::Success(_) => Self::Success,
            CurrentSurfaceTexture::Suboptimal(_) => Self::Suboptimal,
            CurrentSurfaceTexture::Outdated => Self::Outdated,
            CurrentSurfaceTexture::Timeout => Self::Timeout,
            CurrentSurfaceTexture::Occluded => Self::Occluded,
            CurrentSurfaceTexture::Lost => Self::Lost,
            CurrentSurfaceTexture::Validation => Self::Validation,
        }
    }
}

/// What the presenter does for one acquisition result (spec §6.6 table).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SurfaceTickAction {
    /// Encode UI pass, submit, present (normal preview).
    Present,
    /// Present, then mark `needs_reconfigure` for the next tick.
    PresentThenReconfigure,
    /// `surface.configure` again; skip the UI pass this tick.
    ReconfigureSurface,
    /// Skip the UI pass; the runtime idles the governor to 1 Hz.
    Idle1Hz,
    /// Recreate the surface via the injected factory + configure; skip.
    RecreateSurface,
    /// Skip the UI pass; count the frame as dropped.
    DropFrame,
}

/// An acquired surface texture waiting for a shared UI encoder and submission.
/// The original wgpu payload is moved through this type and is presented exactly
/// once; it is never cloned. wgpu 31's `SurfaceTexture::clone` copies
/// `presented: false`, so presenting a clone would discard the original.
pub struct PendingSurfaceFrame {
    texture: SurfaceTexture,
    suboptimal: bool,
}

/// Phase-separated presentation used by the combined-submit coordinator.
/// Acquisition handles all non-payload surface outcomes immediately; successful
/// acquisitions remain owned by the caller until encoding and presentation.
pub trait PhasePresenter {
    type Frame;

    fn acquire_frame(&mut self) -> Result<Self::Frame, SurfaceFrameOutcome>;
    fn encode_frame(
        &mut self,
        frame: &mut Self::Frame,
        encoder: &mut CommandEncoder,
        backend: &mut dyn UiRendererBackend,
    );
    fn present_frame(&mut self, frame: Self::Frame) -> SurfaceFrameOutcome;
}

fn pending_from_texture(
    tex: CurrentSurfaceTexture,
    suboptimal: bool,
) -> Result<PendingSurfaceFrame, SurfaceFrameOutcome> {
    match tex {
        CurrentSurfaceTexture::Success(texture) | CurrentSurfaceTexture::Suboptimal(texture) => {
            Ok(PendingSurfaceFrame {
                texture,
                suboptimal,
            })
        }
        CurrentSurfaceTexture::Outdated
        | CurrentSurfaceTexture::Timeout
        | CurrentSurfaceTexture::Occluded
        | CurrentSurfaceTexture::Lost
        | CurrentSurfaceTexture::Validation => Err(SurfaceFrameOutcome::Dropped),
    }
}

/// The pure case → action mapping — the headless-testable half of the
/// 7-variant table ([`SurfaceTextureCase::from_current_texture`] is the
/// compile-time-covered wgpu half; [`PreviewPresenter::present`] applies
/// these actions to the real surface).
#[must_use]
pub const fn classify(case: SurfaceTextureCase) -> SurfaceTickAction {
    match case {
        SurfaceTextureCase::Success => SurfaceTickAction::Present,
        SurfaceTextureCase::Suboptimal => SurfaceTickAction::PresentThenReconfigure,
        SurfaceTextureCase::Outdated => SurfaceTickAction::ReconfigureSurface,
        SurfaceTextureCase::Timeout => SurfaceTickAction::DropFrame,
        SurfaceTextureCase::Occluded => SurfaceTickAction::Idle1Hz,
        SurfaceTextureCase::Lost => SurfaceTickAction::RecreateSurface,
        SurfaceTextureCase::Validation => SurfaceTickAction::DropFrame,
    }
}

/// wgpu 31 has no `TextureFormat::is_srgb()`; this is the explicit sRGB
/// variant set from `wgpu-types` 31.0.1 (pinned major version — a new
/// upstream sRGB format fails the golden-color test, not silently passes).
#[must_use]
pub const fn is_srgb_surface_format(format: TextureFormat) -> bool {
    matches!(
        format,
        TextureFormat::Rgba8UnormSrgb
            | TextureFormat::Bgra8UnormSrgb
            | TextureFormat::Bc1RgbaUnormSrgb
            | TextureFormat::Bc2RgbaUnormSrgb
            | TextureFormat::Bc3RgbaUnormSrgb
            | TextureFormat::Bc7RgbaUnormSrgb
            | TextureFormat::Etc2Rgb8UnormSrgb
            | TextureFormat::Etc2Rgb8A1UnormSrgb
            | TextureFormat::Etc2Rgba8UnormSrgb
    )
}

/// First non-sRGB format in `capabilities.formats` (spec §6.6: `Bgra8Unorm`
/// or `Rgba8Unorm` in practice) — `None` when every offered format is sRGB.
#[must_use]
pub fn pick_surface_format(formats: &[TextureFormat]) -> Option<TextureFormat> {
    formats
        .iter()
        .copied()
        .find(|f| !is_srgb_surface_format(*f))
}

/// `PresentMode` preference Mailbox → AutoNoVsync → Fifo (spec §6.6), first
/// one the surface actually offers; `Fifo` is the guaranteed fallback (the
/// only mode every backend supports).
#[must_use]
pub fn pick_present_mode(modes: &[PresentMode]) -> PresentMode {
    for preferred in [
        PresentMode::Mailbox,
        PresentMode::AutoNoVsync,
        PresentMode::Fifo,
    ] {
        if modes.contains(&preferred) {
            return preferred;
        }
    }
    PresentMode::Fifo
}

/// Pick the surface composite alpha mode.
///
/// Only `PreMultiplied` is selected when `prefer_translucent` is `true` and
/// offered by the surface (never `PostMultiplied`, which would double-premultiply
/// `EguiWgpu31Renderer`'s premultiplied output). Falls back to `Opaque`.
#[must_use]
pub fn pick_alpha_mode(
    alpha_modes: &[CompositeAlphaMode],
    prefer_translucent: bool,
) -> CompositeAlphaMode {
    if prefer_translucent && alpha_modes.contains(&CompositeAlphaMode::PreMultiplied) {
        CompositeAlphaMode::PreMultiplied
    } else {
        CompositeAlphaMode::Opaque
    }
}

/// The non-sRGB preview surface configuration: physical pixels clamped to
/// ≥ 1 (OPEN-UI-5), opaque, latency-first (1 frame in flight — GUI-sized GPU
/// work per frame, spec §6.6 submit model).
#[must_use]
pub fn build_surface_config(
    format: TextureFormat,
    present_mode: PresentMode,
    width: u32,
    height: u32,
) -> SurfaceConfiguration {
    build_surface_config_with_alpha(
        format,
        present_mode,
        width,
        height,
        CompositeAlphaMode::Opaque,
    )
}

/// Same as [`build_surface_config`] with an explicit [`CompositeAlphaMode`].
#[must_use]
pub fn build_surface_config_with_alpha(
    format: TextureFormat,
    present_mode: PresentMode,
    width: u32,
    height: u32,
    alpha_mode: CompositeAlphaMode,
) -> SurfaceConfiguration {
    SurfaceConfiguration {
        usage: TextureUsages::RENDER_ATTACHMENT,
        format,
        color_space: SurfaceColorSpace::Auto,
        width: width.max(1),
        height: height.max(1),
        present_mode,
        desired_maximum_frame_latency: 1,
        alpha_mode,
        view_formats: Vec::new(),
    }
}

/// The presenter's seam over a surface object. `wgpu::Surface` needs a live
/// window, so headless tests inject a mock; production wraps the real surface
/// in [`WgpuSurfaceApi`].
pub trait SurfaceApi {
    /// `wgpu::Surface::configure` semantics — `&self`, re-callable on the new
    /// device after TDR and on size/config changes.
    fn configure(&self, device: &Device, config: &SurfaceConfiguration);
    /// `wgpu::Surface::get_current_texture` semantics — returns the variant
    /// directly (wgpu 31 is not fallible here).
    fn get_current_texture(&self) -> CurrentSurfaceTexture;
}

/// Production [`SurfaceApi`] over a real `wgpu::Surface<'static>` (created from
/// the window by the shell, spec §6.6 startup step 3).
pub struct WgpuSurfaceApi {
    surface: wgpu::Surface<'static>,
}

impl WgpuSurfaceApi {
    #[must_use]
    pub fn new(surface: wgpu::Surface<'static>) -> Self {
        Self { surface }
    }
}

impl SurfaceApi for WgpuSurfaceApi {
    fn configure(&self, device: &Device, config: &SurfaceConfiguration) {
        self.surface.configure(device, config);
    }

    fn get_current_texture(&self) -> CurrentSurfaceTexture {
        self.surface.get_current_texture()
    }
}

/// Surface (re)creation hook for the `Lost` branch (spec §6.6: recreate via
/// `instance.create_surface(Arc::clone(&window))` + `configure()`). `None`
/// means headless/no-window mode — `Lost` then counts as a dropped frame.
pub type SurfaceFactory = Box<dyn Fn() -> Result<Box<dyn SurfaceApi>, PresenterError>>;

/// Presenter construction/recreation failure.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PresenterError {
    /// The injected surface factory could not produce a surface.
    SurfaceCreation(String),
}

impl fmt::Display for PresenterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SurfaceCreation(detail) => write!(f, "surface creation failed: {detail}"),
        }
    }
}

impl std::error::Error for PresenterError {}

/// The window preview presenter (spec §6.6, plan Task 8a): owns the cloned
/// `Device`/`Queue`, the non-sRGB surface config, and both generation
/// counters. Headless-constructible (no surface): generations, format/mode
/// selection, and the 7-variant table all work without a window; only
/// [`Self::present`] needs one, and it degrades to `NoSurface` without.
pub struct PreviewPresenter {
    device: Device,
    queue: Queue,
    surface: Option<Box<dyn SurfaceApi>>,
    factory: Option<SurfaceFactory>,
    config: Option<SurfaceConfiguration>,
    /// Chosen non-sRGB surface format; `Bgra8Unorm` until
    /// [`Self::select_and_configure`] sees real capabilities.
    format: TextureFormat,
    /// `0` = unset (built before the first tick); first
    /// [`PresenterPort::sync_generations`] adopts the baseline.
    device_generation: u64,
    target_generation: u64,
    /// Set by `Suboptimal`; the next present tick reconfigures first.
    needs_reconfigure: bool,
    frames_dropped: u64,
}

impl PreviewPresenter {
    /// Headless-constructible presenter. `factory: None` = no-window mode
    /// (every present returns `NoSurface`); production passes the shell's
    /// surface-recreation closure (spec §6.6 startup step 5).
    pub fn new(device: Device, queue: Queue, factory: Option<SurfaceFactory>) -> Self {
        Self {
            device,
            queue,
            surface: None,
            factory,
            config: None,
            format: TextureFormat::Bgra8Unorm,
            device_generation: 0,
            target_generation: 0,
            needs_reconfigure: false,
            frames_dropped: 0,
        }
    }

    /// Attach a live surface (production startup or Wayland tray restore):
    /// pick the non-sRGB format and present mode from `capabilities`, then
    /// configure as opaque (`prefer_translucent = false`).
    pub fn attach_surface(
        &mut self,
        surface: Box<dyn SurfaceApi>,
        capabilities: &SurfaceCapabilities,
        size: (u32, u32),
    ) -> Result<(), PresenterError> {
        self.attach_surface_with_alpha(surface, capabilities, size, false)
    }

    /// Attach a live surface with optional premultiplied translucency.
    pub fn attach_surface_with_alpha(
        &mut self,
        surface: Box<dyn SurfaceApi>,
        capabilities: &SurfaceCapabilities,
        size: (u32, u32),
        prefer_translucent: bool,
    ) -> Result<(), PresenterError> {
        self.surface = Some(surface);
        self.select_and_configure_with_alpha(capabilities, size, prefer_translucent)
    }

    /// Whether the configured surface uses `CompositeAlphaMode::PreMultiplied`.
    #[must_use]
    pub fn is_translucent(&self) -> bool {
        self.config
            .as_ref()
            .is_some_and(|c| c.alpha_mode == CompositeAlphaMode::PreMultiplied)
    }

    /// Replace the surface-recreation factory (used when rebuilding the main
    /// window after hiding to tray on display backends where `set_visible(false)`
    /// is unsupported, such as Wayland).
    pub fn set_surface_factory(&mut self, factory: Option<SurfaceFactory>) {
        self.factory = factory;
    }

    /// Drop the attached surface and its recreation factory so the underlying
    /// OS window handle can be destroyed cleanly (for example, hiding to tray
    /// on Wayland where `winit::Window::set_visible(false)` is a no-op).
    pub fn detach_surface(&mut self) {
        self.surface = None;
        self.factory = None;
        self.needs_reconfigure = false;
    }

    /// Pick format + present mode from capabilities and (re)configure the
    /// attached surface as opaque. Works with no surface attached (records
    /// the config — that is what the headless selection tests assert).
    pub fn select_and_configure(
        &mut self,
        capabilities: &SurfaceCapabilities,
        size: (u32, u32),
    ) -> Result<(), PresenterError> {
        self.select_and_configure_with_alpha(capabilities, size, false)
    }

    /// Same as [`Self::select_and_configure`] with optional premultiplied
    /// translucency (never selects `PostMultiplied`; falls back to `Opaque`).
    pub fn select_and_configure_with_alpha(
        &mut self,
        capabilities: &SurfaceCapabilities,
        size: (u32, u32),
        prefer_translucent: bool,
    ) -> Result<(), PresenterError> {
        let format = pick_surface_format(&capabilities.formats).ok_or_else(|| {
            PresenterError::SurfaceCreation("no non-sRGB surface format offered".to_owned())
        })?;
        let present_mode = pick_present_mode(&capabilities.present_modes);
        let alpha_mode = pick_alpha_mode(&capabilities.alpha_modes, prefer_translucent);
        let config =
            build_surface_config_with_alpha(format, present_mode, size.0, size.1, alpha_mode);
        self.format = format;
        self.config = Some(config);
        self.configure_surface();
        self.needs_reconfigure = false;
        Ok(())
    }

    /// `surface.configure(&self.device, &self.config)` when both exist.
    fn configure_surface(&self) {
        if let (Some(surface), Some(config)) = (&self.surface, self.config.as_ref()) {
            surface.configure(&self.device, config);
        }
    }

    /// Resize reconfigure (F33): follow the window's new physical size —
    /// update the retained config's dimensions and reconfigure BEFORE the next
    /// acquisition (winit delivers `Resized` between ticks, so the next
    /// present always sees the new config; `Outdated` alone would reapply the
    /// stale one). Zero-sized (minimized) windows are skipped: the last valid
    /// config stays until the window is restored. No-op before the first
    /// `select_and_configure`.
    pub fn reconfigure_for_size(&mut self, size: (u32, u32)) {
        if size.0 == 0 || size.1 == 0 {
            return;
        }
        let Some(config) = self.config.as_mut() else {
            return;
        };
        if config.width == size.0.max(1) && config.height == size.1.max(1) {
            return;
        }
        config.width = size.0.max(1);
        config.height = size.1.max(1);
        self.configure_surface();
    }

    /// The `Lost` branch: recreate via the injected factory, reconfigure on
    /// the current device. `Err` when no factory is attached (headless).
    fn recreate_surface(&mut self) -> Result<(), PresenterError> {
        let factory = self
            .factory
            .as_ref()
            .ok_or_else(|| PresenterError::SurfaceCreation("no surface factory".to_owned()))?;
        let surface = factory()?;
        self.surface = Some(surface);
        self.configure_surface();
        self.needs_reconfigure = false;
        Ok(())
    }

    /// Acquire and classify one surface texture. Payload-free outcomes are
    /// applied immediately; successful payloads are returned for a shared
    /// encoder/submission phase.
    pub fn acquire_frame(&mut self) -> Result<PendingSurfaceFrame, SurfaceFrameOutcome> {
        if self.surface.is_none() {
            return Err(SurfaceFrameOutcome::NoSurface);
        }
        if self.needs_reconfigure {
            self.configure_surface();
            self.needs_reconfigure = false;
        }
        let tex = self
            .surface
            .as_ref()
            .expect("surface checked above")
            .get_current_texture();
        let action = classify(SurfaceTextureCase::from_current_texture(&tex));
        match action {
            SurfaceTickAction::Present => pending_from_texture(tex, false),
            SurfaceTickAction::PresentThenReconfigure => {
                let frame = pending_from_texture(tex, true)?;
                self.needs_reconfigure = true;
                Ok(frame)
            }
            SurfaceTickAction::ReconfigureSurface => {
                self.configure_surface();
                Err(SurfaceFrameOutcome::Reconfigured)
            }
            SurfaceTickAction::Idle1Hz => Err(SurfaceFrameOutcome::Occluded),
            SurfaceTickAction::RecreateSurface => match self.recreate_surface() {
                Ok(()) => Err(SurfaceFrameOutcome::SurfaceRecreated),
                Err(_) => {
                    self.frames_dropped = self.frames_dropped.saturating_add(1);
                    Err(SurfaceFrameOutcome::DeviceLost)
                }
            },
            SurfaceTickAction::DropFrame => {
                self.frames_dropped = self.frames_dropped.saturating_add(1);
                Err(SurfaceFrameOutcome::Dropped)
            }
        }
    }

    /// Encode this acquired frame into the caller's shared UI encoder.
    pub fn encode_frame(
        &mut self,
        frame: &mut PendingSurfaceFrame,
        encoder: &mut CommandEncoder,
        backend: &mut dyn UiRendererBackend,
    ) {
        // Swapchain textures rotate every tick; the view is per-pass (wgpu 31
        // has no cached-view path for SurfaceTexture). These are wgpu-side
        // handles, not Rust heap allocations in the frame loop.
        let view = frame
            .texture
            .texture
            .create_view(&TextureViewDescriptor::default());
        backend.prepare_and_encode(encoder, &view);
    }

    /// Present an acquired frame exactly once and report its acquisition class.
    pub fn present_frame(&mut self, frame: PendingSurfaceFrame) -> SurfaceFrameOutcome {
        let suboptimal = frame.suboptimal;
        self.queue.present(frame.texture);
        if suboptimal {
            SurfaceFrameOutcome::PresentedSuboptimal
        } else {
            SurfaceFrameOutcome::Presented
        }
    }
}

impl PhasePresenter for PreviewPresenter {
    type Frame = PendingSurfaceFrame;

    fn acquire_frame(&mut self) -> Result<Self::Frame, SurfaceFrameOutcome> {
        PreviewPresenter::acquire_frame(self)
    }

    fn encode_frame(
        &mut self,
        frame: &mut Self::Frame,
        encoder: &mut CommandEncoder,
        backend: &mut dyn UiRendererBackend,
    ) {
        PreviewPresenter::encode_frame(self, frame, encoder, backend);
    }

    fn present_frame(&mut self, frame: Self::Frame) -> SurfaceFrameOutcome {
        PreviewPresenter::present_frame(self, frame)
    }
}

impl PresenterPort for PreviewPresenter {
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
        if self.device_generation == 0 && self.target_generation == 0 {
            // First sync: adopt the engine baseline. Finding 8 — the engine
            // bumps the epoch on EVERY view replacement INCLUDING THE FIRST
            // install, so a baseline above 1 means the preview targets were
            // already replaced once: rebind before the UI pass reads them.
            // A plain (1, 1) startup baseline needs no rebind.
            self.device_generation = device_generation;
            self.target_generation = target_generation;
            if target_generation > 1 {
                return PresenterSync::TargetRebind;
            }
            return PresenterSync::UpToDate;
        }
        if device_generation != self.device_generation {
            // Finding 7: a device generation change means the engine rebuilt,
            // but THIS presenter still holds the OLD device/queue — do NOT
            // adopt the new epochs here (that would report `UpToDate` on the
            // next tick and present with stale handles). Keep reporting
            // `DeviceRebuild` until `reconfigure_for_tdr` installs the
            // post-recovery handles, which set both generations.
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
        device: Device,
        queue: Queue,
        device_generation: u64,
        target_generation: u64,
    ) {
        // Swap handles BEFORE any configure: the surface is reconfigured on
        // the NEW device only — no cross-device command ever reaches it.
        self.device = device;
        self.queue = queue;
        self.device_generation = device_generation;
        self.target_generation = target_generation;
        self.configure_surface();
        self.needs_reconfigure = false;
    }

    fn surface_size(&self) -> (u32, u32) {
        self.config
            .as_ref()
            .map_or((0, 0), |config| (config.width, config.height))
    }

    fn surface_format(&self) -> TextureFormat {
        self.format
    }

    fn present(&mut self, backend: &mut dyn UiRendererBackend) -> SurfaceFrameOutcome {
        let mut frame = match self.acquire_frame() {
            Ok(frame) => frame,
            Err(outcome) => return outcome,
        };
        // Preserve the legacy main-window path's single UI submit/poll while
        // sharing acquisition, encoding, and presentation with the coordinator.
        let mut encoder = self
            .device
            .create_command_encoder(&CommandEncoderDescriptor {
                label: Some("greencam-preview-ui"),
            });
        self.encode_frame(&mut frame, &mut encoder, backend);
        self.queue.submit(std::iter::once(encoder.finish()));
        // Drive completed map_async callbacks — the egui renderer's staging
        // ring (F13) recycles its mapped slots here. Non-blocking.
        let _ = self.device.poll(PollType::Poll);
        self.present_frame(frame)
    }

    fn frames_dropped(&self) -> u64 {
        self.frames_dropped
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::surface::combine_presenter_sync;
    use greencam_gpu::GpuContext;

    /// Headless GPU handles (no window needed — greencam-gpu's own headless
    /// path). Panics loudly without a GPU adapter, like greencam-gpu's tests.
    fn headless_gpu() -> (Device, Queue) {
        let ctx = GpuContext::new_headless().expect("headless GPU adapter + device");
        (ctx.device().clone(), ctx.queue().clone())
    }

    /// Mock surface: records every `configure`, returns canned acquisitions.
    /// `CurrentSurfaceTexture` is not `Clone` (wgpu 31), so the canned variant
    /// is a zero-capture fn pointer built fresh per call.
    struct MockSurface {
        configures: std::sync::Mutex<Vec<SurfaceConfiguration>>,
        next: fn() -> CurrentSurfaceTexture,
    }

    impl MockSurface {
        fn new(next: fn() -> CurrentSurfaceTexture) -> Self {
            Self {
                configures: std::sync::Mutex::new(Vec::new()),
                next,
            }
        }
    }

    impl SurfaceApi for MockSurface {
        fn configure(&self, _device: &Device, config: &SurfaceConfiguration) {
            self.configures
                .lock()
                .expect("mock mutex")
                .push(config.clone());
        }

        fn get_current_texture(&self) -> CurrentSurfaceTexture {
            (self.next)()
        }
    }

    /// Full `SurfaceCapabilities` literal (wgpu 31 has no `Default` for it).
    fn capabilities(formats: Vec<TextureFormat>) -> SurfaceCapabilities {
        SurfaceCapabilities {
            formats,
            format_capabilities: Vec::new(),
            present_modes: Vec::new(),
            alpha_modes: Vec::new(),
            usages: TextureUsages::RENDER_ATTACHMENT,
        }
    }

    /// Recording backend (bind/encode/rebuild are asserted in runtime tests;
    /// presenter present-path tests never reach payload branches headlessly).
    #[derive(Default)]
    struct UnusedBackend;

    impl UiRendererBackend for UnusedBackend {
        fn bind_external_texture(
            &mut self,
            _slot: greencam_gpu::compositor::PreviewSlot,
            _view: &wgpu::TextureView,
        ) {
        }
        fn prepare_and_encode(
            &mut self,
            _encoder: &mut wgpu::CommandEncoder,
            _target: &wgpu::TextureView,
        ) {
        }
        fn rebuild_on_device_lost(
            &mut self,
            _device: &Device,
            _queue: &Queue,
            _format: TextureFormat,
        ) {
        }
    }

    fn presenter_with(
        next: fn() -> CurrentSurfaceTexture,
    ) -> (PreviewPresenter, std::sync::Arc<MockSurface>) {
        let (device, queue) = headless_gpu();
        let surface = std::sync::Arc::new(MockSurface::new(next));
        // Clone-backed shim so the test keeps an Arc handle to the mock.
        struct Shim(std::sync::Arc<MockSurface>);
        impl SurfaceApi for Shim {
            fn configure(&self, device: &Device, config: &SurfaceConfiguration) {
                self.0.configure(device, config);
            }
            fn get_current_texture(&self) -> CurrentSurfaceTexture {
                self.0.get_current_texture()
            }
        }
        let mut presenter = PreviewPresenter::new(device, queue, None);
        presenter.surface = Some(Box::new(Shim(std::sync::Arc::clone(&surface))));
        (presenter, surface)
    }

    // ------------------------------------------------------------------
    // The 7-variant table (acceptance: all seven branch mappings)
    // ------------------------------------------------------------------

    #[test]
    fn classify_covers_all_seven_variants() {
        assert_eq!(
            classify(SurfaceTextureCase::Success),
            SurfaceTickAction::Present
        );
        assert_eq!(
            classify(SurfaceTextureCase::Suboptimal),
            SurfaceTickAction::PresentThenReconfigure
        );
        assert_eq!(
            classify(SurfaceTextureCase::Outdated),
            SurfaceTickAction::ReconfigureSurface
        );
        assert_eq!(
            classify(SurfaceTextureCase::Timeout),
            SurfaceTickAction::DropFrame
        );
        assert_eq!(
            classify(SurfaceTextureCase::Occluded),
            SurfaceTickAction::Idle1Hz
        );
        assert_eq!(
            classify(SurfaceTextureCase::Lost),
            SurfaceTickAction::RecreateSurface
        );
        assert_eq!(
            classify(SurfaceTextureCase::Validation),
            SurfaceTickAction::DropFrame
        );
    }

    #[test]
    fn from_current_texture_maps_constructible_variants() {
        // The five payload-free wgpu variants; Success/Suboptimal carry
        // unconstructible SurfaceTexture payloads and are covered by the
        // exhaustive match above (compile-time) + classify test.
        assert_eq!(
            SurfaceTextureCase::from_current_texture(&CurrentSurfaceTexture::Timeout),
            SurfaceTextureCase::Timeout
        );
        assert_eq!(
            SurfaceTextureCase::from_current_texture(&CurrentSurfaceTexture::Occluded),
            SurfaceTextureCase::Occluded
        );
        assert_eq!(
            SurfaceTextureCase::from_current_texture(&CurrentSurfaceTexture::Outdated),
            SurfaceTextureCase::Outdated
        );
        assert_eq!(
            SurfaceTextureCase::from_current_texture(&CurrentSurfaceTexture::Lost),
            SurfaceTextureCase::Lost
        );
        assert_eq!(
            SurfaceTextureCase::from_current_texture(&CurrentSurfaceTexture::Validation),
            SurfaceTextureCase::Validation
        );
    }

    #[test]
    fn present_applies_the_headless_reachable_branches() {
        // Timeout → drop + count.
        let (mut presenter, _surface) = presenter_with(|| CurrentSurfaceTexture::Timeout);
        let mut backend = UnusedBackend;
        assert_eq!(
            presenter.present(&mut backend),
            SurfaceFrameOutcome::Dropped
        );
        assert_eq!(presenter.frames_dropped(), 1);

        // Occluded → Idle1Hz outcome (runtime idles the governor).
        let (mut presenter, _surface) = presenter_with(|| CurrentSurfaceTexture::Occluded);
        assert_eq!(
            presenter.present(&mut backend),
            SurfaceFrameOutcome::Occluded
        );

        // Validation → drop + count.
        let (mut presenter, _surface) = presenter_with(|| CurrentSurfaceTexture::Validation);
        assert_eq!(
            presenter.present(&mut backend),
            SurfaceFrameOutcome::Dropped
        );
        assert_eq!(presenter.frames_dropped(), 1);

        // Outdated → reconfigure (mock records the configure call).
        let (mut presenter, surface) = presenter_with(|| CurrentSurfaceTexture::Outdated);
        presenter
            .select_and_configure(&capabilities(vec![TextureFormat::Bgra8Unorm]), (1280, 720))
            .expect("config");
        assert_eq!(
            presenter.present(&mut backend),
            SurfaceFrameOutcome::Reconfigured
        );
        assert_eq!(surface.configures.lock().expect("mock").len(), 2); // select + present
    }

    /// F33: a physical-size change reconfigures the swapchain immediately
    /// (before the next acquisition); minimized (zero-sized) windows and
    /// no-op sizes do not reconfigure.
    #[test]
    fn resize_reconfigures_the_swapchain() {
        let (mut presenter, surface) = presenter_with(|| CurrentSurfaceTexture::Timeout);
        presenter
            .select_and_configure(&capabilities(vec![TextureFormat::Bgra8Unorm]), (1280, 720))
            .expect("config");
        let configures = surface.configures.lock().expect("mock").len();
        assert_eq!(configures, 1);

        // New physical size: the retained config follows and the surface is
        // reconfigured at once.
        presenter.reconfigure_for_size((800, 600));
        let recorded = surface.configures.lock().expect("mock");
        assert_eq!(recorded.len(), 2);
        assert_eq!((recorded[1].width, recorded[1].height), (800, 600));
        drop(recorded);

        // Minimized (zero-sized): skipped — the last valid config stays.
        presenter.reconfigure_for_size((0, 0));
        assert_eq!(surface.configures.lock().expect("mock").len(), 2);

        // Same size: no redundant reconfigure.
        presenter.reconfigure_for_size((800, 600));
        assert_eq!(surface.configures.lock().expect("mock").len(), 2);
    }

    #[test]
    fn lost_without_factory_counts_as_dropped() {
        let (mut presenter, _surface) = presenter_with(|| CurrentSurfaceTexture::Lost);
        let mut backend = UnusedBackend;
        // No factory attached → recreate fails → drop (headless degradation).
        assert_eq!(
            presenter.present(&mut backend),
            SurfaceFrameOutcome::DeviceLost
        );
        assert_eq!(presenter.frames_dropped(), 1);
    }

    #[test]
    fn lost_with_factory_recreates_and_configures() {
        let (device, queue) = headless_gpu();
        let recreations = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = std::sync::Arc::clone(&recreations);
        let factory: SurfaceFactory = Box::new(move || {
            counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(Box::<MockSurface>::new(MockSurface::new(|| {
                CurrentSurfaceTexture::Occluded
            })))
        });
        let mut presenter = PreviewPresenter::new(device, queue, Some(factory));
        // Attach a surface that reports Lost; the factory must recreate it.
        presenter
            .attach_surface(
                Box::new(MockSurface::new(|| CurrentSurfaceTexture::Lost)),
                &capabilities(vec![TextureFormat::Rgba8Unorm]),
                (640, 360),
            )
            .expect("attach");
        let mut backend = UnusedBackend;
        assert_eq!(
            presenter.present(&mut backend),
            SurfaceFrameOutcome::SurfaceRecreated
        );
        assert_eq!(recreations.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn no_surface_presents_nothing() {
        let (device, queue) = headless_gpu();
        let mut presenter = PreviewPresenter::new(device, queue, None);
        let mut backend = UnusedBackend;
        assert_eq!(
            presenter.present(&mut backend),
            SurfaceFrameOutcome::NoSurface
        );
        assert_eq!(presenter.surface_size(), (0, 0));
    }

    // ------------------------------------------------------------------
    // Non-sRGB format + present-mode selection (pure, headless)
    // ------------------------------------------------------------------

    #[test]
    fn picks_first_non_srgb_format() {
        let formats = [
            TextureFormat::Bgra8UnormSrgb,
            TextureFormat::Rgba8UnormSrgb,
            TextureFormat::Bgra8Unorm,
            TextureFormat::Rgba8Unorm,
        ];
        assert_eq!(
            pick_surface_format(&formats),
            Some(TextureFormat::Bgra8Unorm)
        );
        let all_srgb = [TextureFormat::Bgra8UnormSrgb, TextureFormat::Rgba8UnormSrgb];
        assert_eq!(pick_surface_format(&all_srgb), None);
        assert!(is_srgb_surface_format(TextureFormat::Rgba8UnormSrgb));
        assert!(!is_srgb_surface_format(TextureFormat::Rgba8Unorm));
    }

    #[test]
    fn present_mode_preference_mailbox_auto_novsync_fifo() {
        assert_eq!(
            pick_present_mode(&[PresentMode::Fifo, PresentMode::Mailbox]),
            PresentMode::Mailbox
        );
        assert_eq!(
            pick_present_mode(&[PresentMode::AutoVsync, PresentMode::AutoNoVsync]),
            PresentMode::AutoNoVsync
        );
        assert_eq!(pick_present_mode(&[PresentMode::Fifo]), PresentMode::Fifo);
        // Guaranteed fallback even when nothing is offered.
        assert_eq!(pick_present_mode(&[]), PresentMode::Fifo);
    }

    #[test]
    fn surface_config_is_physical_pixels_clamped_and_non_srgb() {
        let config = build_surface_config(TextureFormat::Bgra8Unorm, PresentMode::Mailbox, 0, 1);
        assert_eq!(config.width, 1);
        assert_eq!(config.height, 1);
        assert!(!is_srgb_surface_format(config.format));
        assert_eq!(config.desired_maximum_frame_latency, 1);
    }

    // ------------------------------------------------------------------
    // TDR generation sync + reconfigure (acceptance)
    // ------------------------------------------------------------------

    #[test]
    fn tdr_generation_bump_triggers_surface_reconfigure() {
        let (device, queue) = headless_gpu();
        let surface = std::sync::Arc::new(MockSurface::new(|| CurrentSurfaceTexture::Occluded));
        struct Shim(std::sync::Arc<MockSurface>);
        impl SurfaceApi for Shim {
            fn configure(&self, device: &Device, config: &SurfaceConfiguration) {
                self.0.configure(device, config);
            }
            fn get_current_texture(&self) -> CurrentSurfaceTexture {
                self.0.get_current_texture()
            }
        }
        let mut presenter = PreviewPresenter::new(device, queue, None);
        presenter.surface = Some(Box::new(Shim(std::sync::Arc::clone(&surface))));
        presenter
            .select_and_configure(&capabilities(vec![TextureFormat::Bgra8Unorm]), (1280, 720))
            .expect("config");

        // Baseline adoption, then the bump.
        assert_eq!(
            presenter.sync_generations(1, 1),
            PresenterSync::UpToDate,
            "first sync adopts the baseline"
        );
        // Finding 7: the bump must NOT adopt the new epoch before the handles
        // exist — the presenter keeps the old one and keeps reporting
        // DeviceRebuild until reconfigure_for_tdr installs them.
        assert_eq!(
            presenter.sync_generations(2, 1),
            PresenterSync::DeviceRebuild
        );
        assert_eq!(
            presenter.device_generation(),
            1,
            "old epoch retained until the handles are installed"
        );
        assert_eq!(
            presenter.sync_generations(2, 1),
            PresenterSync::DeviceRebuild,
            "still DeviceRebuild while recovery is pending"
        );

        // Recovery hands over the post-recovery handles; the mock surface must
        // see a configure on the NEW device (one more call than baseline).
        let before = surface.configures.lock().expect("mock").len();
        let (device2, queue2) = headless_gpu();
        presenter.reconfigure_for_tdr(device2, queue2, 2, 1);
        let configures = surface.configures.lock().expect("mock");
        assert_eq!(configures.len(), before + 1);
        assert_eq!(configures.last().expect("configure").width, 1280);
        assert_eq!(presenter.device_generation(), 2);
        assert_eq!(
            presenter.sync_generations(2, 1),
            PresenterSync::UpToDate,
            "post-recovery sync is clean"
        );
    }

    #[test]
    fn target_generation_bump_is_a_rebind_not_a_rebuild() {
        let (device, queue) = headless_gpu();
        let mut presenter = PreviewPresenter::new(device, queue, None);
        assert_eq!(presenter.sync_generations(1, 1), PresenterSync::UpToDate);
        assert_eq!(
            presenter.sync_generations(1, 2),
            PresenterSync::TargetRebind
        );
        assert_eq!(presenter.target_generation(), 2);
        assert_eq!(presenter.sync_generations(1, 2), PresenterSync::UpToDate);
    }

    #[test]
    fn dual_presenter_sync_keeps_device_recovery_ahead_of_rebind() {
        let (device, queue) = headless_gpu();
        let mut main = PreviewPresenter::new(device.clone(), queue.clone(), None);
        let mut popup = PreviewPresenter::new(device, queue, None);
        assert_eq!(main.sync_generations(1, 1), PresenterSync::UpToDate);
        assert_eq!(popup.sync_generations(1, 1), PresenterSync::UpToDate);

        let main_target = main.sync_generations(1, 2);
        let popup_target = popup.sync_generations(1, 2);
        assert_eq!(main_target, PresenterSync::TargetRebind);
        assert_eq!(popup_target, PresenterSync::TargetRebind);
        assert_eq!(
            combine_presenter_sync(main_target, Some(popup_target)),
            PresenterSync::TargetRebind
        );

        let main_device = main.sync_generations(2, 2);
        let popup_device = popup.sync_generations(2, 2);
        assert_eq!(main_device, PresenterSync::DeviceRebuild);
        assert_eq!(popup_device, PresenterSync::DeviceRebuild);
        assert_eq!(
            combine_presenter_sync(main_device, Some(popup_device)),
            PresenterSync::DeviceRebuild
        );
    }

    /// Finding 8: a first-sync baseline above generation 1 means the engine
    /// already replaced the preview targets (every replacement — including
    /// the first install — bumps the epoch). The presenter must rebind before
    /// the UI pass reads them; a plain (1, 1) startup baseline does not.
    #[test]
    fn first_sync_baseline_above_one_rebinds() {
        let (device, queue) = headless_gpu();
        let mut presenter = PreviewPresenter::new(device, queue, None);
        assert_eq!(
            presenter.sync_generations(1, 2),
            PresenterSync::TargetRebind,
            "a replaced-target baseline rebinds on first sync"
        );
        assert_eq!(presenter.device_generation(), 1);
        assert_eq!(presenter.target_generation(), 2);

        let (device2, queue2) = headless_gpu();
        let mut fresh = PreviewPresenter::new(device2, queue2, None);
        assert_eq!(
            fresh.sync_generations(1, 1),
            PresenterSync::UpToDate,
            "a plain startup baseline needs no rebind"
        );
    }

    #[test]
    fn alpha_mode_selects_only_premultiplied_or_opaque() {
        assert_eq!(
            pick_alpha_mode(
                &[
                    CompositeAlphaMode::Opaque,
                    CompositeAlphaMode::PreMultiplied
                ],
                true
            ),
            CompositeAlphaMode::PreMultiplied
        );
        // Never pick PostMultiplied — fall back to Opaque.
        assert_eq!(
            pick_alpha_mode(
                &[
                    CompositeAlphaMode::Opaque,
                    CompositeAlphaMode::PostMultiplied
                ],
                true
            ),
            CompositeAlphaMode::Opaque
        );
        assert_eq!(
            pick_alpha_mode(&[CompositeAlphaMode::PostMultiplied], true),
            CompositeAlphaMode::Opaque
        );
        // Non-translucent callers stay Opaque even when PreMultiplied exists.
        assert_eq!(
            pick_alpha_mode(
                &[
                    CompositeAlphaMode::Opaque,
                    CompositeAlphaMode::PreMultiplied
                ],
                false
            ),
            CompositeAlphaMode::Opaque
        );

        let (device, queue) = headless_gpu();
        let mut presenter = PreviewPresenter::new(device, queue, None);
        let mut caps = capabilities(vec![TextureFormat::Bgra8Unorm]);
        caps.alpha_modes = vec![
            CompositeAlphaMode::Opaque,
            CompositeAlphaMode::PreMultiplied,
        ];
        presenter
            .select_and_configure_with_alpha(&caps, (800, 600), true)
            .expect("config translucent");
        assert!(presenter.is_translucent());
        presenter
            .select_and_configure(&caps, (800, 600))
            .expect("config opaque");
        assert!(!presenter.is_translucent());
    }
}
