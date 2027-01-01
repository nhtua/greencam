//! Single-submitter [`RenderEngine`] and the exact seven-step TDR
//! `GpuDeviceLost` recovery + third-party shader quarantine (spec §5.8,
//! `04` §2, AM-29, CH-8).
//!
//! # Single-submitter frame loop (AM-29)
//!
//! [`RenderEngine::render_frame`] executes ingest + matte-mask bindings +
//! `MatteEdge` + the composable `Vec<LayerInstance>` stack in **one
//! `CommandEncoder`, one `Queue::submit`, and one `device.poll(PollType::Poll)`**
//! on the Render Thread. Nothing allocates in that path: the encoder is created
//! per frame (wgpu requirement) but every target, ring, bind group and pipeline
//! is pre-built off the hot path and only re-created on config change or device
//! rebuild.
//!
//! # The seven-step recovery (spec §5.8)
//!
//! 1. [`GpuContext::is_device_lost`] is detected at the frame boundary; the
//!    in-flight frame is dropped (never submitted).
//! 2. Every **active** third-party plugin shader referenced by an enabled layer
//!    transitions to [`ShaderHealth::Quarantined`]. Built-in shaders are never
//!    quarantined; a quarantined shader stays disabled until an explicit
//!    [`RenderEngine::unquarantine_shader`] call by user/UI (AM-29: never
//!    auto-re-enable).
//! 3. `TextureManager::on_device_lost` drops every GPU texture and bumps
//!    generations; the [`LayerCompositor`] (with its device/queue clones,
//!    ping-pong targets, built-in pipelines, plugin rings, overlay bind
//!    groups **and its owned [`crate::matte::MattePipeline`])** is dropped.
//! 4. `GpuContext::rebuild_headless` re-requests adapter + device + queue and
//!    re-registers the lost callback; `IngestPipeline`, `MattePipeline`, the
//!    `LayerCompositor` (built-in pipelines, uniform/instance rings) and the
//!    still-active plugin shaders are recreated on the new device.
//! 5. `TextureManager::redecode_all_from_disk` re-enqueues every compressed
//!    PNG/GIF source to the `AssetWorker` so decoded assets re-upload cleanly
//!    over subsequent ticks (AM-29).
//! 6. `counters.device_lost_count` and `counters.quarantined_shader_count` are
//!    incremented and [`HostError::GpuDeviceLost`] is returned so callers/UI
//!    transition to `SinkState::GpuDeviceLost`.
//! 7. Subsequent `render_frame` calls succeed immediately with built-in layers
//!    active and quarantined third-party shaders skipped (zero panics, zero
//!    infinite TDR loops).
//!
//! # Matte ownership note
//!
//! [`LayerCompositor`] can own its [`crate::matte::MattePipeline`]
//! ([`LayerCompositor::new_owning`]); [`RenderEngine`] builds it that way, so
//! the engine holds a `LayerCompositor<'static>` with **no `Box::leak`** and no
//! self-referential borrow. A device-loss rebuild drops the previous
//! compositor **together with its owned matte** — the rebuild path is bounded
//! by construction and leaks nothing per recovery (review DEFECT 4; the
//! previous implementation leaked one matte — three `256x256 R8Unorm` textures
//! plus buffers — per rebuild). The borrowing [`LayerCompositor::new`] remains
//! for callers that own the matte themselves.

use std::borrow::Cow;
use std::fmt;

use greencam_core::{
    layer::{
        AspectMode, BlendMode, LayerKind, LayerScope, ModelInputPreset, OutputOrientation,
        OutputPreset, PassScale,
    },
    HostError, MatteChannelFrame, ModelInputFrame, PipelineConfig, PipelineError, StageTimingRing,
    TripleConsumer, TripleProducer,
};

use crate::ai_input::ModelInputPipeline;
use crate::cache::PipelineCacheStats;
use crate::compositor::{
    background_blur_radius, CompositorError, CompositorFrame, FilterPluginShaderDesc,
    FrameGpuTimings, InteractivePluginShaderDesc, LayerCompositor, LayerFrameInput,
    PluginShaderDesc, PluginShaderKind, PreviewSlot, TimingSource,
};
use crate::ingest::{CaptureIngestWriter, GpuContext, IngestError, IngestPipeline};
use crate::limits::{RenderCounters, ShaderHealth};
use crate::output::{OutputReadbackReader, OutputReadbackRing, PackError, RingConfig};
use crate::texture::{TextureHandle, TextureManager};

/// Per-frame render failure surfaced to the single submitter.
///
/// [`RenderError::DeviceLost`] always carries [`HostError::GpuDeviceLost`] and
/// means the seven-step recovery already ran; callers/UI map it to
/// `SinkState::GpuDeviceLost`.
#[derive(Debug)]
pub enum RenderError {
    /// Device loss detected at the frame boundary; recovery completed and the
    /// frame was dropped. Wraps [`HostError::GpuDeviceLost`].
    DeviceLost(HostError),
    /// The ingest staging ring rejected or failed to consume a captured frame.
    Ingest(crate::ingest::IngestError),
    /// An asset decode/upload budget failure surfaced at frame start (§5.5).
    Asset(PipelineError),
}

impl fmt::Display for RenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DeviceLost(err) => write!(f, "GPU device lost: {err}"),
            Self::Ingest(err) => write!(f, "ingest failed: {err}"),
            Self::Asset(err) => write!(f, "asset failure: {err}"),
        }
    }
}

impl std::error::Error for RenderError {}

/// One registered third-party plugin shader: its kind (which dispatch serves
/// it), health, plus the owned source kept so the pipeline can be re-registered
/// after a device rebuild. Built-in shaders are never in this table and never
/// quarantine.
struct PluginState {
    plugin_id: String,
    wgsl: String,
    vertex_entry: String,
    fragment_entry: String,
    kind: PluginShaderKind,
    has_asset_binding: bool,
    blend: BlendMode,
    /// `true` for Tier-2 interactive shaders registered via
    /// [`RenderEngine::register_interactive_plugin_shader`].
    interactive_tier2: bool,
    health: ShaderHealth,
}

/// One registered overlay asset. The engine slot is the index in
/// `RenderEngine::overlays`; because re-registration always walks the table in
/// index order into a fresh compositor, the compositor slot equals the engine
/// slot, so caller-supplied `OverlayInstanceInput::asset` needs no translation.
struct OverlayReg {
    /// Latest resolved handle (generation advances across device-loss re-decodes).
    handle: TextureHandle,
}

/// The structural subset of a [`PipelineConfig`] that changes GPU pipeline
/// layout (spec §6.2 item 2, M5 Task 3a). `sync_pipelines` runs only when this
/// key changes, so 60 Hz drags of `params`, `opacity`, `mirror_preview`,
/// `model_id`, or `model_input` skip it with **zero allocations and zero
/// pipeline-cache misses** — the per-frame [`Self::matches`] compares field by
/// field (String-vs-String, no formatting, no cloning); the owned key is
/// rebuilt only on a structural change, off the hot path.
///
/// Finding 27: the key carries the state `sync_pipelines` actually consumes —
/// the FULL clamped matte feather (sync writes the real blur radius, so a
/// within-band change like 2→3 must re-sync; the discrete band alone ignored
/// it) and a derived `layers_need_blur` bit (a Background radius 0→positive
/// flips the frame from zero-pass to the blur chain, which needs the `fs_blur`
/// prewarm). `MatteEdge::threshold` stays OUT: it is a per-frame uniform
/// (frame_loop cuts it into every frame), never sync-consumed.
struct PipelineStructureKey {
    output_preset: OutputPreset,
    output_orientation: OutputOrientation,
    aspect_mode: AspectMode,
    mirror_output: bool,
    /// `config.matte_edge.feather_px` clamped to 0..=32 — the exact value the
    /// matte edge sync writes, not the discrete band.
    matte_feather_px: u32,
    /// `true` when any enabled `Background` layer declares a positive radius
    /// (same derivation `sync_pipelines` prewarms with).
    layers_need_blur: bool,
    layers: Vec<LayerStructKey>,
}

/// One layer's structural fields (FROZEN-shape subset of [`LayerInstance`]).
struct LayerStructKey {
    instance_id: u64,
    plugin_id: String,
    kind: LayerKind,
    enabled: bool,
    scope: LayerScope,
    blend: BlendMode,
    scale: PassScale,
}

impl PipelineStructureKey {
    /// Captures the structural fields of `config` (allocation allowed — this
    /// only runs when the key actually changed, off the hot path).
    fn from_config(config: &PipelineConfig) -> Self {
        Self {
            output_preset: config.output_preset,
            output_orientation: config.output_orientation,
            aspect_mode: config.aspect_mode,
            mirror_output: config.mirror_output,
            matte_feather_px: config.matte_edge.feather_px.min(32),
            layers_need_blur: layers_need_blur(config),
            layers: config
                .layers
                .iter()
                .map(|layer| LayerStructKey {
                    instance_id: layer.instance_id,
                    plugin_id: layer.plugin_id.clone(),
                    kind: layer.kind,
                    enabled: layer.enabled,
                    scope: layer.scope,
                    blend: layer.blend,
                    scale: layer.scale,
                })
                .collect(),
        }
    }

    /// Zero-allocation structural comparison against `config`, called on every
    /// frame: `true` means the compositor's pipelines are still valid and
    /// `sync_pipelines` must NOT run.
    fn matches(&self, config: &PipelineConfig) -> bool {
        self.output_preset == config.output_preset
            && self.output_orientation == config.output_orientation
            && self.aspect_mode == config.aspect_mode
            && self.mirror_output == config.mirror_output
            && self.matte_feather_px == config.matte_edge.feather_px.min(32)
            && self.layers_need_blur == layers_need_blur(config)
            && self.layers.len() == config.layers.len()
            && self
                .layers
                .iter()
                .zip(config.layers.iter())
                .all(|(stored, layer)| {
                    stored.instance_id == layer.instance_id
                        && stored.plugin_id == layer.plugin_id
                        && stored.kind == layer.kind
                        && stored.enabled == layer.enabled
                        && stored.scope == layer.scope
                        && stored.blend == layer.blend
                        && stored.scale == layer.scale
                })
    }
}

/// Derives the `layers_need_blur` bit (finding 27): `true` when any enabled
/// `Background` layer declares a positive blur radius — the same derivation
/// `sync_pipelines` warms `fs_blur` with, so the key and the prewarm can never
/// disagree. Zero-allocation (param scan only).
fn layers_need_blur(config: &PipelineConfig) -> bool {
    config.layers.iter().any(|layer| {
        layer.enabled
            && layer.kind == LayerKind::Background
            && background_blur_radius(layer).is_some()
    })
}

/// Optional attached AI channel plumbing (M6 Task 9, spec §6.3 item 4):
/// owns the GPU [`ModelInputPipeline`] downscale ring plus the mailbox
/// endpoints connecting the Render Thread to the AI Inference Thread.
struct AiChannels {
    pipeline: ModelInputPipeline,
    input_tx: TripleProducer<ModelInputFrame>,
    matte_rx: TripleConsumer<MatteChannelFrame>,
    input_preset: ModelInputPreset,
    /// Cached `TexA` view handle refreshed on `sync_pipelines` / recovery so
    /// the hot path never borrows from `compositor` while `frame` is live.
    tex_a_view: Option<wgpu::TextureView>,
    wake: Box<dyn Fn() + Send + Sync>,
    on_device_reset: Box<dyn Fn() + Send + Sync>,
    downscale_enqueued: u64,
}

/// The Render Thread's single GPU submitter: owns the context, ingest ring,
/// texture manager, matte pipeline, composable compositor, and the third-party
/// shader health table, and drives the one-encoder/one-submit/one-poll frame
/// loop plus the seven-step TDR recovery (spec §5.8).
pub struct RenderEngine {
    ctx: GpuContext,
    ingest: IngestPipeline,
    textures: TextureManager,
    /// `None` only transiently during a failed rebuild; `render_frame` then
    /// keeps reporting `DeviceLost` instead of panicking. The compositor
    /// **owns its [`crate::matte::MattePipeline`]** (built via
    /// `LayerCompositor::new_owning`), so dropping the compositor on a device
    /// rebuild drops the matte with it — no leak, no `Box::leak` (DEFECT 4).
    compositor: Option<LayerCompositor<'static>>,
    plugins: Vec<PluginState>,
    overlays: Vec<Option<OverlayReg>>,
    /// Set on rebuild: overlay assets must be re-registered (all-or-nothing) once
    /// every re-decoded asset is Ready on the new device.
    overlays_dirty: bool,
    counters: RenderCounters,
    /// Last synced config's structural key (spec §6.2 item 2) —
    /// `sync_pipelines` runs only when this key changes or the device was
    /// rebuilt, never per frame and never for non-structural drags.
    structure_key: Option<PipelineStructureKey>,
    need_sync: bool,
    /// Finding 29 — transactional recovery: set when a loss is detected,
    /// cleared ONLY on full success. A partial failure (fresh device up but
    /// ingest/compositor rebuild failed) leaves it set, so the next
    /// [`Self::render_frame`] retries recovery instead of rendering
    /// half-rebuilt state — the per-device loss flag alone cannot signal
    /// that, because a successful `rebuild_headless` already cleared it.
    recovery_pending: bool,
    /// Target-texture epoch (spec §6.2 item 2): 1 at construction, `+1`
    /// whenever `camera_base` or `targets[0..2]` are recreated — the first
    /// `sync_pipelines` install (finding 8: bump on EVERY view replacement
    /// including the first), `reconfigure_capture`, an `output_preset`
    /// change, or a TDR rebuild. The UI presenter keys its preview
    /// rebinding on it.
    target_generation: u64,
    /// The preview targets have been installed and their generation
    /// accounted for (finding 8): false until the first `sync_pipelines`
    /// install, or any replacement that bumps itself (`reconfigure_capture`,
    /// a TDR rebuild) sets it true. The first sync bumps `target_generation`
    /// for the FIRST view replacement; later syncs never do.
    targets_installed: bool,
    ingest_dims: (u32, u32),
    /// Aligned ingest capacity retained for the post-rebuild `IngestPipeline`.
    max_frame_bytes: usize,
    /// Optional 4-slot output readback ring (spec §5.2), Render-Thread owned.
    /// `None` until [`RenderEngine::attach_output`] and again transiently
    /// during a failed rebuild; rebuilt fresh on every successful recovery.
    output_ring: Option<OutputReadbackRing>,
    /// The current Output-thread reader handle for [`Self::output_ring`].
    output_reader: Option<OutputReadbackReader>,
    /// The attached ring's config, retained so a device-loss rebuild can
    /// recreate the ring on the new device with the same layout/color.
    /// [`Self::detach_output`] clears it so a detached session stays detached
    /// across rebuilds (spec §6.5 literal preview-only skip).
    output_config: Option<RingConfig>,
    /// Optional AI inference channel wiring (M6 Task 9).
    ai: Option<AiChannels>,
}

impl RenderEngine {
    /// Builds the engine over an already-open context, ingest pipeline and
    /// texture manager. Allocates the matte pipeline and the compositor off the
    /// hot path; fails only if the context device is already lost.
    pub fn new(
        ctx: GpuContext,
        ingest: IngestPipeline,
        textures: TextureManager,
    ) -> Result<Self, CompositorError> {
        // The compositor owns its matte pipeline (DEFECT 4): nothing is
        // leaked, and the rebuild path drops both together.
        let compositor = LayerCompositor::new_owning(&ctx)?;
        let ingest_dims = ingest.dimensions();
        Ok(Self {
            ctx,
            max_frame_bytes: ingest.gpu_ingest_buffer_size() as usize,
            ingest_dims,
            ingest,
            textures,
            compositor: Some(compositor),
            plugins: Vec::new(),
            overlays: Vec::new(),
            overlays_dirty: false,
            counters: RenderCounters::default(),
            structure_key: None,
            need_sync: true,
            recovery_pending: false,
            target_generation: 1,
            targets_installed: false,
            output_ring: None,
            output_reader: None,
            output_config: None,
            ai: None,
        })
    }

    pub fn ctx(&self) -> &GpuContext {
        &self.ctx
    }

    /// Mutable ingest access for the producer side (capturing a [`CaptureIngestWriter`]
    /// and feeding captured frames). Stale writers from before a device rebuild
    /// point at the old ring; take a fresh writer after recovery.
    pub fn ingest_mut(&mut self) -> &mut IngestPipeline {
        &mut self.ingest
    }

    /// Rebuilds the `IngestPipeline` on the active device at a new capture
    /// size (spec §6.2 item 2, M5 Task 3a): the Capture Thread's resolution
    /// changed. Sets `need_sync` (the compositor's camera view must rebind to
    /// the fresh `camera_base`), bumps `target_generation`, and returns the
    /// fresh [`CaptureIngestWriter`] for handoff to the Capture Thread — the
    /// old writer keeps pointing at the dropped ring and drains gracefully.
    pub fn reconfigure_capture(
        &mut self,
        width: u32,
        height: u32,
        max_frame_bytes: usize,
    ) -> Result<CaptureIngestWriter, IngestError> {
        let rebuilt = IngestPipeline::new(&self.ctx, width, height, max_frame_bytes)?;
        let writer = rebuilt.writer();
        self.ingest = rebuilt;
        self.ingest_dims = (width, height);
        self.max_frame_bytes = max_frame_bytes;
        self.need_sync = true;
        self.target_generation += 1;
        // The fresh `camera_base` IS a view replacement whose epoch is now
        // accounted for — the next first sync must not bump again.
        self.targets_installed = true;
        // Finding 28: the fresh `camera_base` replaces the old one — drop the
        // output ring's cached pack passes (releases the obsolete texture
        // instead of retaining it) and prebuild the replacement pass here,
        // OFF the render path, so the next frame binds a cached pass.
        if let Some(ring) = self.output_ring.as_mut() {
            ring.invalidate_sources();
            ring.prebuild_source(self.ctx.device(), self.ingest.camera_base());
        }
        Ok(writer)
    }

    /// Attaches the 4-slot output readback ring (spec §5.2) for `config`,
    /// replacing any previously attached ring. Every GPU resource (scratch,
    /// 4 `MAP_READ` slot buffers, pack pipelines, map signals) is allocated
    /// here — off the hot path. Returns the Output-thread reader handle; the
    /// config is retained so a device-loss rebuild recreates the ring.
    pub fn attach_output(
        &mut self,
        config: &RingConfig,
    ) -> Result<OutputReadbackReader, PackError> {
        let (ring, reader) = OutputReadbackRing::configure(self.ctx.device(), config)?;
        self.output_reader = Some(reader.clone());
        self.output_ring = Some(ring);
        self.output_config = Some(*config);
        Ok(reader)
    }

    /// Detaches the output readback ring (spec §6.5, M5 Task 7 follow-up):
    /// invalidates every retained reader, then clears the ring, the reader,
    /// and the retained config so Preview-only mode pays zero GPU pack +
    /// PCIe readback cost — and the detached state survives a device-loss
    /// rebuild (step 4 recreates the ring only from a retained config). A
    /// later [`Self::attach_output`] re-sets the config, so Starts are
    /// unaffected. A reader that outlives detach surfaces `None` immediately
    /// (finding 30: it can never consume a pre-detach frame), never panics.
    /// Adds no per-frame cost while detached.
    pub fn detach_output(&mut self) {
        // Invalidate BEFORE dropping the engine's handles: a reader that
        // outlives this call must see the detached state, not a waiting frame.
        if let Some(ring) = self.output_ring.as_ref() {
            ring.deactivate();
        }
        self.output_ring = None;
        self.output_reader = None;
        self.output_config = None;
    }

    /// A clone of the current output reader handle, or `None` when no ring is
    /// attached. After a device-loss rebuild this is the fresh reader for the
    /// rebuilt ring; stale readers keep pointing at the dropped ring's shared
    /// state and consume gracefully (`None`), never panicking.
    pub fn output_reader(&self) -> Option<OutputReadbackReader> {
        self.output_reader.clone()
    }

    /// Diagnostic (off the hot path): `true` when the attached ring has a
    /// published frame waiting in its mailbox. `false` when detached. Used by
    /// the detach-invalidation test to prove the mailbox held a frame when
    /// detach ran (finding 30).
    #[must_use]
    pub fn output_ring_has_published(&self) -> bool {
        self.output_ring
            .as_ref()
            .is_some_and(OutputReadbackRing::has_published_frame)
    }

    /// Attaches the demand-driven AI model-input downscale ring and matting
    /// channel endpoints off the hot path (M6 Task 9, spec §6.3 item 4).
    /// Replaces any previously attached AI channels.
    pub fn attach_ai_channels(
        &mut self,
        input_tx: TripleProducer<ModelInputFrame>,
        matte_rx: TripleConsumer<MatteChannelFrame>,
        input_preset: ModelInputPreset,
        wake: Box<dyn Fn() + Send + Sync>,
        on_device_reset: Box<dyn Fn() + Send + Sync>,
    ) {
        let mut pipeline =
            ModelInputPipeline::new(self.ctx.device(), self.ctx.queue(), input_preset);
        let tex_a_view = self
            .compositor
            .as_ref()
            .and_then(|c| c.preview_view(PreviewSlot::TargetA).cloned());
        if let Some(view) = tex_a_view.as_ref() {
            pipeline.prebind_source(view);
        }
        self.ai = Some(AiChannels {
            pipeline,
            input_tx,
            matte_rx,
            input_preset,
            tex_a_view,
            wake,
            on_device_reset,
            downscale_enqueued: 0,
        });
    }

    /// Rebuilds the attached [`ModelInputPipeline`] for `preset` off the hot
    /// path. No-op when detached or already at `preset`.
    pub fn set_ai_input_preset(&mut self, preset: ModelInputPreset) {
        let Some(ai) = self.ai.as_mut() else {
            return;
        };
        if ai.input_preset == preset {
            return;
        }
        let mut pipeline = ModelInputPipeline::new(self.ctx.device(), self.ctx.queue(), preset);
        if let Some(view) = ai.tex_a_view.as_ref() {
            pipeline.prebind_source(view);
        }
        ai.pipeline = pipeline;
        ai.input_preset = preset;
    }

    /// Detaches AI channels so zero downscale passes or mask uploads run.
    pub fn detach_ai_channels(&mut self) {
        self.ai = None;
    }

    /// Diagnostic count of model-input downscale passes enqueued since attach
    /// (or `None` when AI channels are detached).
    #[must_use]
    pub fn ai_downscale_enqueued(&self) -> Option<u64> {
        self.ai.as_ref().map(|ai| ai.downscale_enqueued)
    }

    /// Render-Thread pump access to the attached ring (test/diagnostic use):
    /// `poll_and_publish` is Render-Thread exclusive (`unmap` lives here).
    pub fn output_ring_mut(&mut self) -> Option<&mut OutputReadbackRing> {
        self.output_ring.as_mut()
    }

    pub fn textures(&self) -> &TextureManager {
        &self.textures
    }

    pub fn textures_mut(&mut self) -> &mut TextureManager {
        &mut self.textures
    }

    /// Render-plane diagnostic counters (`device_lost_count`,
    /// `quarantined_shader_count`, `frames_rendered`, …).
    pub fn counters(&self) -> &RenderCounters {
        &self.counters
    }

    /// The compositor's CH-10 pipeline-cache churn snapshot (spec §6.2
    /// item 2), or `None` while the compositor is transiently absent (failed
    /// rebuild).
    pub fn cache_stats(&self) -> Option<PipelineCacheStats> {
        self.compositor.as_ref().map(LayerCompositor::cache_stats)
    }

    /// A copy of the compositor's render counters (spec §6.2 item 2), or
    /// `None` while the compositor is transiently absent.
    pub fn compositor_counters(&self) -> Option<RenderCounters> {
        self.compositor.as_ref().map(|c| *c.counters())
    }

    /// The target-texture epoch (spec §6.2 item 2): bumped at construction
    /// (startup = 1), on [`Self::reconfigure_capture`], on an `output_preset`
    /// change, and on every TDR rebuild. The UI presenter compares it across
    /// ticks to decide when its `PreviewSlot` bind groups must rebind.
    pub fn target_generation(&self) -> u64 {
        self.target_generation
    }

    /// The preview view for `slot` (spec §6.2 item 2) — `&self` only, so the
    /// UI can read it between frames without holding `&mut self`. `None`
    /// while the compositor is transiently absent, or for `CameraBase` before
    /// the first `sync_pipelines`.
    pub fn preview_view(&self, slot: PreviewSlot) -> Option<&wgpu::TextureView> {
        self.compositor.as_ref()?.preview_view(slot)
    }

    /// CPU wall-clock composite-timing ring (spec §5.7 step 5 fallback): holds
    /// samples only when the adapter lacks `TIMESTAMP_QUERY`. `None` only
    /// transiently during a failed rebuild. The ring is reused for the whole
    /// compositor lifetime — drain into a `StageHistogram` at
    /// `StageId::Composite`; never allocate one per frame.
    pub fn timing_ring(&self) -> Option<&StageTimingRing> {
        self.compositor.as_ref().map(LayerCompositor::timing_ring)
    }

    /// Where per-layer timing comes from (spec §6.2 item 3, OPEN-UI-10):
    /// [`TimingSource::GpuTimestampQuery`] when the adapter supports
    /// `TIMESTAMP_QUERY`, [`TimingSource::CpuWallClockFallback`] otherwise —
    /// the UI then distributes the `StageId::Composite` CPU wall-clock median
    /// across enabled layers. Stable across a device rebuild (the flag is
    /// re-probed by the context).
    #[must_use]
    pub fn timing_source(&self) -> TimingSource {
        if self.ctx.supports_timestamp_queries() {
            TimingSource::GpuTimestampQuery
        } else {
            TimingSource::CpuWallClockFallback
        }
    }

    /// The most recent completed frame's per-layer GPU timings (Task 3b,
    /// spec §6.2 item 3). `None` when the adapter lacks `TIMESTAMP_QUERY`
    /// (use [`Self::timing_ring`] + [`Self::timing_source`] instead) or no
    /// readback has completed yet. `&self` only — the UI reads it between
    /// frames without blocking the render loop.
    #[must_use]
    pub fn last_layer_timings(&self) -> Option<&FrameGpuTimings> {
        self.compositor.as_ref()?.last_layer_timings()
    }

    /// Non-blocking timestamp readback pump (spec §6.2 item 3): arms the map
    /// for submitted copies, strict-polls (`PollType::Poll` — never blocks),
    /// attributes completed frames into [`Self::last_layer_timings`], and
    /// unmaps. [`Self::render_frame`] pumps automatically at frame start; call
    /// it directly only when pumping without rendering (tests). No-ops while
    /// the compositor is transiently absent or the adapter lacks
    /// `TIMESTAMP_QUERY`.
    pub fn poll_layer_timings(&mut self) {
        if let Some(compositor) = self.compositor.as_mut() {
            compositor.poll_timestamp_readback(self.ctx.device(), self.ctx.queue());
        }
    }

    /// Health of a registered third-party plugin shader. Unknown plugin ids are
    /// reported [`ShaderHealth::Active`] (never quarantined — they simply do not
    /// exist); built-in layers are not tracked here and never quarantine.
    pub fn shader_health(&self, plugin_id: &str) -> ShaderHealth {
        self.plugins
            .iter()
            .find(|plugin| plugin.plugin_id == plugin_id)
            .map_or(ShaderHealth::Active, |plugin| plugin.health)
    }

    /// Registers one third-party plugin shader (lint-validated at registration,
    /// never on the hot path) and marks it [`ShaderHealth::Active`].
    pub fn register_plugin_shader(
        &mut self,
        desc: PluginShaderDesc<'_>,
    ) -> Result<(), CompositorError> {
        let compositor = self
            .compositor
            .as_mut()
            .ok_or(CompositorError::DeviceLost)?;
        compositor.register_plugin_shader(desc)?;
        self.plugins.push(PluginState {
            plugin_id: desc.plugin_id.to_owned(),
            wgsl: desc.wgsl.to_owned(),
            vertex_entry: desc.vertex_entry.to_owned(),
            fragment_entry: desc.fragment_entry.to_owned(),
            kind: PluginShaderKind::Interactive,
            has_asset_binding: false,
            blend: BlendMode::Replace,
            interactive_tier2: false,
            health: ShaderHealth::Active,
        });
        Ok(())
    }

    /// Registers one Tier-2 interactive plugin shader (M7 spec §6.4) and marks
    /// it [`ShaderHealth::Active`]. Sets `need_sync = true` so `sync_pipelines`
    /// builds its per-plugin bind group(s) before the first rendered frame.
    pub fn register_interactive_plugin_shader(
        &mut self,
        desc: InteractivePluginShaderDesc<'_>,
    ) -> Result<(), CompositorError> {
        let compositor = self
            .compositor
            .as_mut()
            .ok_or(CompositorError::DeviceLost)?;
        compositor.register_interactive_plugin_shader(desc)?;
        self.plugins.push(PluginState {
            plugin_id: desc.plugin_id.to_owned(),
            wgsl: desc.wgsl.to_owned(),
            vertex_entry: desc.vertex_entry.to_owned(),
            fragment_entry: desc.fragment_entry.to_owned(),
            kind: PluginShaderKind::Interactive,
            has_asset_binding: false,
            blend: desc.blend,
            interactive_tier2: true,
            health: ShaderHealth::Active,
        });
        self.need_sync = true;
        Ok(())
    }

    /// Registers one Tier-1 filter plugin shader (spec §5.6B) and marks it
    /// [`ShaderHealth::Active`]. The compositor builds the plugin's pipeline and
    /// uniform ring here; its per-ping-pong-state bind groups are built by the
    /// next `sync_pipelines`, so `need_sync` is set to rebuild them before the
    /// first filtered frame.
    pub fn register_filter_plugin_shader(
        &mut self,
        desc: FilterPluginShaderDesc<'_>,
    ) -> Result<(), CompositorError> {
        let compositor = self
            .compositor
            .as_mut()
            .ok_or(CompositorError::DeviceLost)?;
        compositor.register_filter_plugin_shader(desc)?;
        self.plugins.push(PluginState {
            plugin_id: desc.plugin_id.to_owned(),
            wgsl: desc.wgsl.to_owned(),
            vertex_entry: desc.vertex_entry.to_owned(),
            fragment_entry: desc.fragment_entry.to_owned(),
            kind: PluginShaderKind::Filter,
            has_asset_binding: desc.has_asset_binding,
            blend: BlendMode::Replace,
            interactive_tier2: false,
            health: ShaderHealth::Active,
        });
        self.need_sync = true;
        Ok(())
    }

    /// Removes a third-party plugin shader from both the active compositor and
    /// the TDR recovery list off the hot path. Returns `true` if either table
    /// held an entry for `plugin_id`.
    pub fn unregister_plugin_shader(&mut self, plugin_id: &str) -> bool {
        let before = self.plugins.len();
        self.plugins.retain(|plugin| plugin.plugin_id != plugin_id);
        let removed_recovery = self.plugins.len() != before;
        let removed_compositor = self
            .compositor
            .as_mut()
            .is_some_and(|compositor| compositor.unregister_plugin_shader(plugin_id));
        removed_recovery || removed_compositor
    }

    /// Re-enables a quarantined third-party shader after an explicit user/UI
    /// action (AM-29: recovery never auto-re-enables). Re-registers its pipeline
    /// into the current compositor off the hot path and marks it Active ONLY
    /// after the registration succeeds: an absent compositor (transient failed
    /// rebuild → [`CompositorError::DeviceLost`]) or a failed registration
    /// (error propagated per the existing signature) leaves the shader
    /// Quarantined — never Active without a pipeline.
    pub fn unquarantine_shader(&mut self, plugin_id: &str) -> Result<(), CompositorError> {
        let plugin = self
            .plugins
            .iter_mut()
            .find(|plugin| plugin.plugin_id == plugin_id)
            .ok_or(CompositorError::ShaderRejected(Cow::Borrowed(
                "unknown plugin shader",
            )))?;
        let kind = plugin.kind;
        let compositor = self
            .compositor
            .as_mut()
            .ok_or(CompositorError::DeviceLost)?;
        match kind {
            PluginShaderKind::Interactive if plugin.interactive_tier2 => {
                compositor.register_interactive_plugin_shader(InteractivePluginShaderDesc {
                    plugin_id: &plugin.plugin_id,
                    wgsl: &plugin.wgsl,
                    vertex_entry: &plugin.vertex_entry,
                    fragment_entry: &plugin.fragment_entry,
                    blend: plugin.blend,
                })?;
            }
            PluginShaderKind::Interactive => {
                compositor.register_plugin_shader(PluginShaderDesc {
                    plugin_id: &plugin.plugin_id,
                    wgsl: &plugin.wgsl,
                    vertex_entry: &plugin.vertex_entry,
                    fragment_entry: &plugin.fragment_entry,
                })?;
            }
            PluginShaderKind::Filter => {
                compositor.register_filter_plugin_shader(FilterPluginShaderDesc {
                    plugin_id: &plugin.plugin_id,
                    wgsl: &plugin.wgsl,
                    vertex_entry: &plugin.vertex_entry,
                    fragment_entry: &plugin.fragment_entry,
                    has_asset_binding: plugin.has_asset_binding,
                })?;
            }
        }
        plugin.health = ShaderHealth::Active;
        greencam_core::gc_info!(
            greencam_core::LogChannel::Gpu,
            "unquarantined plugin shader '{}'",
            plugin.plugin_id
        );
        if matches!(
            kind,
            PluginShaderKind::Filter | PluginShaderKind::Interactive
        ) {
            // Re-registered filter and Tier-2 interactive pipelines need their
            // bind group(s) rebuilt from the next `sync_pipelines`.
            self.need_sync = true;
        }
        Ok(())
    }

    /// Registers a decoded overlay asset and returns its slot. The slot is an
    /// explicit `D2Array` view bind group built once off the hot path. Returns
    /// `None` while the asset is still decoding or the compositor is gone.
    pub fn register_overlay_asset(&mut self, handle: &TextureHandle) -> Option<u32> {
        let compositor = self.compositor.as_mut()?;
        let asset = self.textures.resolve(handle)?;
        let view = asset.texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        if let Some(existing_slot) = self
            .overlays
            .iter()
            .position(|entry| entry.as_ref().is_some_and(|reg| reg.handle == *handle))
        {
            compositor.register_overlay_asset_at(existing_slot, &view);
            return Some(existing_slot as u32);
        }
        let slot = compositor.register_overlay_asset(&view);
        let slot_idx = slot as usize;
        if slot_idx >= self.overlays.len() {
            self.overlays.resize_with(slot_idx + 1, || None);
        }
        self.overlays[slot_idx] = Some(OverlayReg { handle: *handle });
        Some(slot)
    }

    /// Off the hot path: evicts the overlay matching the full `TextureHandle`
    /// (`index` + `generation`) from the recovery table, clears its compositor
    /// tombstone slot without shifting surviving slots, and evicts its texture
    /// from [`TextureManager`]. Returns `true` if a matching overlay existed.
    pub fn evict_overlay_asset(&mut self, handle: &TextureHandle) -> bool {
        // Always evict from TextureManager first so pending/unregistered decodes
        // also release their slot and drop stale worker reports.
        let mut evicted = self.textures.evict(handle);
        if let Some(slot) = self
            .overlays
            .iter()
            .position(|entry| entry.as_ref().is_some_and(|reg| reg.handle == *handle))
        {
            self.overlays[slot] = None;
            if let Some(compositor) = self.compositor.as_mut() {
                compositor.evict_overlay_asset_slot(slot as u32);
            }
            evicted = true;
        }
        evicted
    }

    /// Uploads the `256x256 R8Unorm` matte mask via `Queue::write_texture`
    /// (ordered with the next submit — zero extra submit, AM-29). Off the hot
    /// path: called when inference publishes a new mask, and re-called after a
    /// device rebuild because the rebuilt matte pipeline starts zeroed. A
    /// transiently absent compositor (failed rebuild) has no matte to upload
    /// to; the mask is re-published on the next inference tick anyway.
    pub fn upload_matte_mask(&mut self, mask: &[u8]) {
        if let Some(compositor) = self.compositor.as_ref() {
            compositor.matte().upload_mask_r8(self.ctx.queue(), mask);
        }
    }

    /// Sets contour smoothing / anti-aliasing strength (`0.0..=1.0`) on the
    /// shared matte pipeline. Uniform write only — zero pipeline rebuilds.
    pub fn set_matte_smooth(&mut self, smooth: f32) {
        if let Some(compositor) = self.compositor.as_ref() {
            compositor
                .matte()
                .set_matte_smooth(self.ctx.queue(), smooth);
        }
    }

    /// Renders one frame in a single `CommandEncoder` / `Queue::submit` /
    /// `device.poll(PollType::Poll)` (AM-29). If the device is lost, runs the
    /// seven-step recovery and returns [`RenderError::DeviceLost`] without
    /// submitting; subsequent calls succeed with built-ins active and
    /// quarantined third-party shaders skipped.
    pub fn render_frame<'a>(
        &'a mut self,
        config: &'a PipelineConfig,
        inputs: &[LayerFrameInput<'a>],
    ) -> Result<CompositorFrame<'a>, RenderError> {
        // Step 1 — detect loss at the frame boundary; drop the in-flight frame.
        // Finding 29: ALSO trigger while recovery is pending — a partial
        // rebuild can leave the per-device flag cleared (the fresh device was
        // successfully requested) with ingest/compositor still missing; retry
        // recovery instead of rendering half-rebuilt state.
        if self.ctx.is_device_lost() || self.recovery_pending {
            return match self.recover_from_device_lost() {
                Err(host_err) => Err(RenderError::DeviceLost(host_err)),
                // Unreachable while the trigger held, but kept panic-free.
                Ok(()) => Err(RenderError::DeviceLost(HostError::GpuDeviceLost)),
            };
        }
        // Frame-start asset upload (spec §5.5): non-blocking, uploads any asset
        // the AssetWorker finished decoding onto the current device.
        self.textures.poll_decoded().map_err(RenderError::Asset)?;

        // Task 3b (spec §6.2 item 3): pump the timestamp readback — recorded
        // slots are fenced, submitted copies are armed, strict-polled,
        // attributed, and unmapped here (never blocks). Frame-start placement
        // keeps the pump disjoint from the live `CompositorFrame` borrow
        // below; per-layer attribution trails the frame by 2–3 frames plus GPU
        // completion (GPU-1; diagnostics only). A
        // no-op while the compositor is absent or the adapter lacks
        // `TIMESTAMP_QUERY` (OPEN-UI-10 fallback).
        self.poll_layer_timings();

        // M6 Task 9: drain any completed model-input readback slot into the
        // inference mailbox (Render-Thread exclusive unmap, zero alloc) and
        // wake the Inference Thread.
        if let Some(ai) = self.ai.as_mut() {
            if ai.pipeline.drain_completed(&mut ai.input_tx) {
                (ai.wake)();
            }
        }

        // From here on `compositor` holds a reborrow of `self.compositor` that
        // must stay live until the returned frame, so every other access below
        // is a disjoint field path — never a whole-`self` method call.
        let compositor = self
            .compositor
            .as_mut()
            .ok_or(RenderError::DeviceLost(HostError::GpuDeviceLost))?;

        // M6 Task 9: consume the latest matting channel snapshot (non-blocking)
        // and upload via Queue::write_texture before sync/encode so any mask
        // resize or uv_rect transition takes effect in this same frame.
        if let Some(ai) = self.ai.as_mut() {
            if let Some(matte) = compositor.matte_mut() {
                let prev_size = matte.raw_mask_size();
                let prev_unpad = matte.needs_unpad();
                let uploaded = ai
                    .matte_rx
                    .try_read_with(|frame| {
                        matte.upload_mask_from_frame(self.ctx.device(), self.ctx.queue(), frame);
                    })
                    .is_some();
                if uploaded
                    && (matte.raw_mask_size() != prev_size || matte.needs_unpad() != prev_unpad)
                {
                    self.need_sync = true;
                }
            }
        }

        // Off-hot-path reconciliation only when the config's STRUCTURE or the
        // device changed (spec §6.2 item 2): non-structural drags (params,
        // opacity, mirror_preview, model_id, model_input) skip
        // `sync_pipelines` with zero allocations — the per-frame `matches`
        // compares field by field and never clones the config.
        let structural_change = !self
            .structure_key
            .as_ref()
            .is_some_and(|key| key.matches(config));
        if self.need_sync || structural_change {
            self.need_sync = false;
            self.counters.sync_runs += 1;
            // Finding 8: bump on EVERY view replacement INCLUDING THE FIRST —
            // the startup sync installs `camera_base` and the ping-pong
            // targets for the first time, and the UI presenter keys its
            // preview rebind on this epoch. Replacements that bump themselves
            // (`reconfigure_capture`, a TDR rebuild) set `targets_installed`,
            // so this arm fires at most once per engine lifetime.
            if !self.targets_installed {
                self.targets_installed = true;
                self.target_generation += 1;
            }
            // An output_preset or output_orientation change recreates the
            // ping-pong targets inside `sync_pipelines` — bump the epoch the
            // UI presenter keys on.
            if self.structure_key.as_ref().is_some_and(|key| {
                key.output_preset != config.output_preset
                    || key.output_orientation != config.output_orientation
            }) {
                self.target_generation += 1;
                // Finding 28: the replaced targets' cached pack passes must
                // not be retained — invalidate, and prebuild the stable
                // `camera_base` pass off the render path. The fresh targets
                // are compositor-internal: their passes build on the first
                // config frame (bounded, never in steady state).
                if let Some(ring) = self.output_ring.as_mut() {
                    ring.invalidate_sources();
                    ring.prebuild_source(self.ctx.device(), self.ingest.camera_base());
                }
            }
            self.structure_key = Some(PipelineStructureKey::from_config(config));
            compositor.sync_pipelines(self.ingest.camera_base(), config);
            if let Some(ai) = self.ai.as_mut() {
                ai.pipeline.invalidate_sources();
                if let Some(tex_a_view) = compositor.preview_view(PreviewSlot::TargetA) {
                    ai.pipeline.prebind_source(tex_a_view);
                    ai.tex_a_view = Some(tex_a_view.clone());
                } else {
                    ai.tex_a_view = None;
                }
            }
        }

        // Re-register overlay assets after a rebuild once every asset is Ready.
        if self.overlays_dirty
            && !self.overlays.is_empty()
            && refresh_overlays(&mut self.textures, &self.overlays, compositor)
        {
            self.overlays_dirty = false;
        }

        // One encoder: ingest copy + unpack, then matte + composite stack.
        let mut encoder =
            self.ctx
                .device()
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("greencam-render-frame"),
                });
        let meta = self
            .ingest
            .encode_latest_into(&self.ctx, &mut encoder)
            .map_err(RenderError::Ingest)?;
        // M6 Task 9: encode demand-driven model-input downscale from the clean
        // pre-effects `TexA` view immediately after `encode_blit` inside the
        // single CommandEncoder (0 GPU work when no capability is active or both
        // ring slots are occupied).
        let ai_opt = self.ai.as_mut();
        let frame = compositor.encode_frame_with_base_hook(
            &mut encoder,
            self.ingest.camera_base(),
            config,
            inputs,
            |enc, tex_a_view| {
                if let (Some(ai), Some(meta)) = (ai_opt, meta) {
                    if config.effective_requires_any_capability() {
                        let output_dims = config.output_dimensions();
                        if ai.pipeline.encode_downscale(
                            enc,
                            tex_a_view,
                            output_dims,
                            meta.seq,
                            meta.pts_ns,
                        ) {
                            ai.downscale_enqueued += 1;
                        }
                    }
                }
            },
        );

        // spec §5.2: pump the output readback ring (recycle/map/publish), then
        // encode the pack dispatch + slot copy into the SAME encoder — one
        // submit per frame. No new capture frame this tick (`meta` is `None`)
        // or no ring attached → readback is skipped cleanly, never blocked.
        // Disjoint field borrows (`self.output_ring`, `self.ctx`) coexist with
        // the live compositor reborrow behind `frame`.
        let mut submitted: Option<usize> = None;
        if self.output_ring.is_some() {
            if let Some(ring) = self.output_ring.as_mut() {
                ring.poll_and_publish(self.ctx.device());
            }
            if let (Some(meta), Some(ring)) = (meta, self.output_ring.as_mut()) {
                // When only preview is mirrored, the compositor already mirrored
                // the source for plugins/AI; flip the packed output back so the
                // virtual camera stays unmirrored.
                let output_flip = config.mirror_preview && !config.mirror_output;
                submitted = ring.encode_pack_and_copy_mirrored(
                    self.ctx.device(),
                    self.ctx.queue(),
                    &mut encoder,
                    frame.texture,
                    meta.seq,
                    meta.pts_ns,
                    output_flip,
                );
            }
        }

        // One submit, one poll for the whole frame (spec §5.7 step 5 / §5.8).
        self.ctx.queue().submit([encoder.finish()]);
        if let Some(slot) = submitted {
            if let Some(ring) = self.output_ring.as_mut() {
                ring.mark_copy_submitted(slot);
            }
        }
        if let Some(ai) = self.ai.as_mut() {
            ai.pipeline.arm_pending_maps();
        }
        let _ = self.ctx.device().poll(wgpu::PollType::Poll);

        self.counters.frames_rendered += 1;
        Ok(frame)
    }

    /// Runs the exact seven-step TDR recovery (spec §5.8). Returns
    /// [`HostError::GpuDeviceLost`] after a successful rebuild so callers/UI
    /// transition to `SinkState::GpuDeviceLost`; returns `Ok(())` when the
    /// device is not lost and no recovery is pending. Idempotent: a second
    /// call after a successful recovery is a no-op and never double-counts.
    ///
    /// Finding 29 — transactional pending: `recovery_pending` is set at entry
    /// and cleared ONLY on full success. A partial failure (e.g. the fresh
    /// device is up but the ingest rebuild fails) leaves it set, so the next
    /// [`Self::render_frame`] retries instead of rendering half-rebuilt state
    /// or failing open — the fresh per-device loss flag alone cannot signal
    /// that, because the successful `rebuild_headless` already cleared it.
    ///
    /// HANDLE SEAM: recovery replaces every render-side GPU resource. Workers
    /// holding pre-rebuild handles must be re-handed the fresh ones — capture
    /// takes a writer via [`Self::ingest_mut`] (`.writer()`; the old writer
    /// keeps pointing at the dropped ring and drains gracefully), output takes
    /// the fresh reader via [`Self::output_reader`], and the UI presenter
    /// syncs through [`Self::ctx`] `.generation()` / [`Self::target_generation`].
    /// Re-handing those handles to the Capture/Output threads is app-side
    /// (shell) work; the engine only guarantees the fresh handles exist.
    pub fn recover_from_device_lost(&mut self) -> Result<(), HostError> {
        if !self.ctx.is_device_lost() && !self.recovery_pending {
            return Ok(());
        }
        // Finding 29: pending until every resource succeeds — the failure
        // returns below leave it set so the next frame retries.
        self.recovery_pending = true;

        // Step 2 — quarantine every active third-party shader referenced by an
        // enabled layer. Built-ins are never quarantined. Field-disjoint borrows
        // (`self.plugins` mutated, `self.structure_key` read) keep this borrow-safe.
        let mut quarantined = 0u64;
        for plugin in &mut self.plugins {
            let referenced = match &self.structure_key {
                Some(key) => key
                    .layers
                    .iter()
                    .any(|layer| layer.enabled && layer.plugin_id == plugin.plugin_id),
                // No frame ever rendered: conservatively treat every registered
                // shader as referenced on a catastrophic loss.
                None => true,
            };
            if plugin.health == ShaderHealth::Active && referenced {
                plugin.health = ShaderHealth::Quarantined;
                greencam_core::gc_error!(
                    greencam_core::LogChannel::Gpu,
                    "quarantined plugin shader '{}' after GPU device loss",
                    plugin.plugin_id
                );
                quarantined += 1;
            }
        }

        // Step 3 — drop GPU resources: textures (bump generations, re-enqueue
        // re-decodes) and the compositor (device clones, targets, pipelines,
        // plugin rings, overlay bind groups, **and its owned matte pipeline** —
        // dropped here with the compositor, so repeated recoveries leak
        // nothing; DEFECT 4).
        self.textures.on_device_lost();
        // Advance expected handles only for slots bumped by `on_device_lost`;
        // evicted or replaced slots become tombstones so surviving overlays
        // never deadlock refresh or alias a different asset.
        for entry in &mut self.overlays {
            if let Some(reg) = entry.as_mut() {
                match self.textures.pending_reload_handle(reg.handle.index) {
                    Some(next) if next.generation == reg.handle.generation + 1 => {
                        reg.handle = next;
                    }
                    _ => *entry = None,
                }
            }
        }
        self.compositor = None;
        if let Some(ai) = self.ai.as_mut() {
            ai.tex_a_view = None;
        }

        // Step 4 — rebuild the context, then every GPU resource on the new device.
        // A failed rebuild leaves the lost flag set (or the compositor `None`),
        // so `render_frame` keeps reporting DeviceLost instead of panicking.
        if self.ctx.rebuild_headless().is_err() {
            return Err(HostError::GpuDeviceLost);
        }
        let rebuilt = IngestPipeline::new(
            &self.ctx,
            self.ingest_dims.0,
            self.ingest_dims.1,
            self.max_frame_bytes,
        );
        let Ok(rebuilt) = rebuilt else {
            return Err(HostError::GpuDeviceLost);
        };
        self.ingest = rebuilt;

        // The fresh compositor owns a fresh matte on the new device (no
        // `Box::leak`: the previous one died with the old compositor in
        // step 3).
        let compositor = match LayerCompositor::new_owning(&self.ctx) {
            Ok(compositor) => compositor,
            Err(_) => return Err(HostError::GpuDeviceLost),
        };
        self.compositor = Some(compositor);

        // Step 4 (spec §5.2) — rebuild the output readback ring on the new
        // device: deactivate + drop the old ring first (never `buffer.destroy()`
        // — mapped `BufferView`s on a lost device are dropped, not touched;
        // retained readers are invalidated per finding 30, so they surface
        // `None` instead of consuming pre-rebuild state), then configure a
        // fresh ring with the retained config. A failed configure leaves the
        // ring `None`; `render_frame` skips readback until the next attach.
        if let Some(config) = self.output_config {
            if let Some(ring) = self.output_ring.as_ref() {
                ring.deactivate();
            }
            self.output_ring = None;
            self.output_reader = None;
            if let Ok((ring, reader)) = OutputReadbackRing::configure(self.ctx.device(), &config) {
                self.output_reader = Some(reader.clone());
                self.output_ring = Some(ring);
            }
        }

        // Step 4 (M6 Task 9) — recreate ModelInputPipeline on the fresh device
        // preserving attached mailbox endpoints, then notify InferenceEngine to
        // reset recurrent model state.
        if let Some(ai) = self.ai.as_mut() {
            let mut pipeline =
                ModelInputPipeline::new(self.ctx.device(), self.ctx.queue(), ai.input_preset);
            let tex_a_view = self
                .compositor
                .as_ref()
                .and_then(|c| c.preview_view(PreviewSlot::TargetA).cloned());
            if let Some(view) = tex_a_view.as_ref() {
                pipeline.prebind_source(view);
            }
            ai.pipeline = pipeline;
            ai.tex_a_view = tex_a_view;
            (ai.on_device_reset)();
        }

        // Recreate plugin pipelines for still-active shaders only (each kind
        // through its own registration path); quarantined shaders stay out
        // until an explicit unquarantine_shader.
        if let Some(compositor) = self.compositor.as_mut() {
            for plugin in &self.plugins {
                if plugin.health != ShaderHealth::Active {
                    continue;
                }
                match plugin.kind {
                    PluginShaderKind::Interactive if plugin.interactive_tier2 => {
                        let _ = compositor.register_interactive_plugin_shader(
                            InteractivePluginShaderDesc {
                                plugin_id: &plugin.plugin_id,
                                wgsl: &plugin.wgsl,
                                vertex_entry: &plugin.vertex_entry,
                                fragment_entry: &plugin.fragment_entry,
                                blend: plugin.blend,
                            },
                        );
                    }
                    PluginShaderKind::Interactive => {
                        let _ = compositor.register_plugin_shader(PluginShaderDesc {
                            plugin_id: &plugin.plugin_id,
                            wgsl: &plugin.wgsl,
                            vertex_entry: &plugin.vertex_entry,
                            fragment_entry: &plugin.fragment_entry,
                        });
                    }
                    PluginShaderKind::Filter => {
                        let _ = compositor.register_filter_plugin_shader(FilterPluginShaderDesc {
                            plugin_id: &plugin.plugin_id,
                            wgsl: &plugin.wgsl,
                            vertex_entry: &plugin.vertex_entry,
                            fragment_entry: &plugin.fragment_entry,
                            has_asset_binding: plugin.has_asset_binding,
                        });
                    }
                }
            }
        }

        // Step 5 — trigger disk re-decode so PNG/GIF assets re-upload cleanly
        // over subsequent ticks, rebound onto the rebuilt device.
        self.textures
            .rebind_device(self.ctx.device(), self.ctx.queue());
        self.textures.redecode_all_from_disk();
        self.overlays_dirty = true;
        self.need_sync = true;
        self.structure_key = None;
        // The rebuild recreated `camera_base` and both ping-pong targets on
        // the new device — bump the epoch the UI presenter keys on
        // (spec §6.2 item 2). The fresh targets are installed: the next sync
        // must not bump again (finding 8).
        self.target_generation += 1;
        self.targets_installed = true;

        // Step 6 — counters, then report the loss to callers/UI.
        self.counters.device_lost_count += 1;
        self.counters.quarantined_shader_count += quarantined;
        // Full success (finding 29): clear pending — every resource rebuilt,
        // and the rebuild installed a fresh per-device flag (`false`), so the
        // next frame renders on the fresh device without re-triggering.
        self.recovery_pending = false;
        Err(HostError::GpuDeviceLost)
    }
}

/// All-or-nothing overlay re-registration after a rebuild: validates each live
/// entry's full [`TextureHandle`] (`index` + `generation`) and re-registers it
/// at its exact tombstone slot index so surviving `u32` overlay slots never
/// shift across TDR recovery. Returns `true` once every live entry refreshed.
fn refresh_overlays(
    textures: &mut TextureManager,
    overlays: &[Option<OverlayReg>],
    compositor: &mut LayerCompositor<'static>,
) -> bool {
    // Pass 1 — every live registered asset must be Ready at its exact expected
    // handle (`index` + `generation`); otherwise retry on the next frame.
    let all_ready = overlays
        .iter()
        .filter_map(Option::as_ref)
        .all(|reg| textures.current_handle(reg.handle.index) == Some(reg.handle));
    if !all_ready {
        return false;
    }
    // Pass 2 — re-register all live entries at their exact slot indices.
    for (slot, entry) in overlays.iter().enumerate() {
        let Some(reg) = entry.as_ref() else {
            continue;
        };
        if let Some(asset) = textures.resolve(&reg.handle) {
            let view = asset.texture.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D2Array),
                ..Default::default()
            });
            compositor.register_overlay_asset_at(slot, &view);
        }
    }
    true
}

#[cfg(test)]
mod tests {
    //! M5 Task 3a gates (spec §6.2 item 2): `target_generation`,
    //! `reconfigure_capture`, `preview_view`, the cache/counter forwarding,
    //! and the structural sync guard — 60 Hz param drags must never re-run
    //! `sync_pipelines` (observable as zero pipeline-cache movement).

    use super::*;
    use greencam_core::{
        layer::{
            BlendMode, LayerInstance, LayerKind, LayerScope, MatteEdge, ModelInputPreset,
            OutputPreset, ParamValue, PassScale,
        },
        Capture, CaptureReq, FrameFormat, FrameLayout, MockCapture, YuvColorSpace,
    };
    use std::time::Duration;

    const W: u32 = 640;
    const H: u32 = 360;

    /// Builds a `RenderEngine` over a 640x360 `MockCapture` — the same
    /// harness the device-lost quarantine gate uses.
    fn build_engine() -> (RenderEngine, MockCapture) {
        let ctx = crate::ingest::GpuContext::new_headless().expect("headless wgpu context");
        let mut capture = MockCapture::fixed();
        let layout = capture
            .open(CaptureReq {
                device_id: None,
                width: W,
                height: H,
                fps: 60,
                preferred_formats: vec![FrameFormat::Rgba8Unorm],
                prefer_mjpg: false,
            })
            .expect("MockCapture::open");
        let ingest = crate::ingest::IngestPipeline::new(
            &ctx,
            layout.width,
            layout.height,
            layout.byte_len(),
        )
        .expect("IngestPipeline::new");
        let textures = crate::texture::TextureManager::new(
            ctx.device(),
            ctx.queue(),
            crate::limits::GpuLimits::default(),
        );
        let engine = RenderEngine::new(ctx, ingest, textures).expect("RenderEngine::new");
        (engine, capture)
    }

    fn passthrough_config() -> PipelineConfig {
        PipelineConfig {
            output_preset: OutputPreset::P360,
            ..Default::default()
        }
    }

    /// `target_generation` starts at 1 (startup allocation), bumps on the
    /// FIRST `sync_pipelines` install (finding 8 — every view replacement
    /// includes the first), on `reconfigure_capture`, and on a TDR rebuild,
    /// and never bumps on plain renders. The reconfigured pipeline still
    /// renders.
    #[test]
    fn target_generation_bumps_on_reconfigure_and_device_rebuild() {
        let (mut engine, _capture) = build_engine();
        assert_eq!(engine.target_generation(), 1, "startup is generation 1");

        // Reconfigure rebuilds the ingest on the active device and bumps.
        let (w, h) = (W * 2, H * 2);
        let _writer = engine
            .reconfigure_capture(w, h, w as usize * h as usize * 4)
            .expect("reconfigure_capture");
        assert_eq!(engine.target_generation(), 2);
        assert_eq!(engine.ingest_mut().dimensions(), (w, h));

        // Rendering never bumps the generation.
        engine
            .render_frame(&passthrough_config(), &[])
            .expect("frame after reconfigure");
        assert_eq!(engine.target_generation(), 2);

        // A simulated TDR rebuild bumps again (fresh ingest + compositor).
        engine.ctx().simulate_device_lost();
        let err = engine.render_frame(&passthrough_config(), &[]).unwrap_err();
        assert!(
            matches!(err, RenderError::DeviceLost(_)),
            "expected DeviceLost, got {err:?}"
        );
        assert_eq!(engine.ctx().generation(), 2);
        assert_eq!(
            engine.target_generation(),
            3,
            "TDR rebuild bumps target_generation"
        );

        // The engine still renders after recovery.
        engine
            .render_frame(&passthrough_config(), &[])
            .expect("post-recovery frame");
    }

    /// Finding 8: the FIRST view replacement bumps — the startup
    /// `sync_pipelines` install (camera_base appears for the first time)
    /// bumps `target_generation` 1 → 2, and later plain renders never bump.
    /// The UI presenter keys its first-sync rebind on this epoch.
    #[test]
    fn first_sync_install_bumps_generation_once() {
        let (mut engine, _capture) = build_engine();
        assert_eq!(engine.target_generation(), 1, "startup is generation 1");
        assert!(
            engine.preview_view(PreviewSlot::CameraBase).is_none(),
            "no camera view before the first sync"
        );

        // First render runs the startup sync: targets install, epoch bumps.
        engine
            .render_frame(&passthrough_config(), &[])
            .expect("first frame");
        assert_eq!(
            engine.target_generation(),
            2,
            "the first install bumps the epoch"
        );
        assert!(
            engine.preview_view(PreviewSlot::CameraBase).is_some(),
            "the first sync installed the camera view"
        );

        // Steady renders never bump again.
        for _ in 0..5 {
            engine
                .render_frame(&passthrough_config(), &[])
                .expect("steady frame");
        }
        assert_eq!(engine.target_generation(), 2, "steady renders never bump");
    }

    /// The structural sync guard: `params`, `opacity`, `mirror_preview`,
    /// `model_id`, and `model_input` are NOT structural — 10 drag frames run
    /// zero `sync_pipelines` calls (observable: the pipeline cache never
    /// moves, because a zero-pass passthrough frame performs no frame-time
    /// lookups and any sync warms at least one). A structural change
    /// (`output_preset`) does re-sync and bumps `target_generation`.
    #[test]
    fn param_drag_frames_never_resync_and_preset_change_bumps_generation() {
        let (mut engine, _capture) = build_engine();

        // One DISABLED filter layer: the stack still renders as passthrough
        // (AM-28), so frame-time cache lookups stay at zero.
        let mut cfg = passthrough_config();
        cfg.layers = vec![LayerInstance {
            instance_id: 1,
            plugin_id: "tint-color".to_owned(),
            kind: LayerKind::Filter,
            enabled: false,
            scope: LayerScope::default(),
            opacity: 1.0,
            blend: BlendMode::default(),
            scale: PassScale::default(),
            requires: Vec::new(),
            params: vec![("exposure".to_owned(), ParamValue::Slider(1.0))],
        }];

        // First frame runs the single startup sync.
        engine.render_frame(&cfg, &[]).expect("first frame");
        let baseline = engine.cache_stats().expect("cache stats");
        let syncs_before = engine.counters().sync_runs;
        let gen_before = engine.target_generation();

        // 60 Hz drag: non-structural fields churn for 10 frames. Toggling
        // `mirror_preview` may hit the pre-warmed `SHADER_BLIT` pipeline, but
        // must never trigger `sync_pipelines`, cache misses, or evictions.
        for step in 0..10u32 {
            cfg.layers[0].params = vec![(
                "exposure".to_owned(),
                ParamValue::Slider(1.0 + step as f32 * 0.1),
            )];
            cfg.layers[0].opacity = 0.5;
            cfg.mirror_preview = step % 2 == 0;
            cfg.model_id = format!("model-{step}");
            cfg.model_input = if step % 2 == 0 {
                ModelInputPreset::M256
            } else {
                ModelInputPreset::M512
            };
            engine.render_frame(&cfg, &[]).expect("drag frame");
            let stats = engine.cache_stats().expect("cache stats");
            assert_eq!(
                engine.counters().sync_runs,
                syncs_before,
                "drag frame {step} must run 0 sync_pipelines calls"
            );
            assert_eq!(
                stats.cache_misses, baseline.cache_misses,
                "drag frame {step} must incur 0 cache misses"
            );
            assert_eq!(stats.evictions, baseline.evictions);
            assert_eq!(stats.occupancy, baseline.occupancy);
        }
        assert_eq!(engine.target_generation(), gen_before);
        assert_eq!(engine.counters().frames_rendered, 11);

        // Control: a STRUCTURAL change re-syncs — the compositor recreates
        // its targets at the new preset, so target_generation bumps.
        cfg.output_preset = OutputPreset::P720;
        engine.render_frame(&cfg, &[]).expect("preset-change frame");
        assert_eq!(
            engine.target_generation(),
            gen_before + 1,
            "output_preset change recreates targets -> bump"
        );
    }

    /// OPEN-UI-10 (spec §6.2 item 3): `timing_source()` reports
    /// [`TimingSource::GpuTimestampQuery`] when the adapter supports
    /// `TIMESTAMP_QUERY` and [`TimingSource::CpuWallClockFallback`] otherwise.
    /// With GPU timestamps, a blit-only frame (aspect-mismatch passthrough at
    /// P720) attributes its whole pass to `unattributed_ns` and produces no
    /// layer samples; the fallback never produces GPU samples but still fills
    /// the CPU wall-clock ring.
    #[test]
    fn timing_source_and_unattributed_blit_readback() {
        let (mut engine, _capture) = build_engine();
        let supports = engine.ctx().supports_timestamp_queries();
        assert_eq!(
            engine.timing_source(),
            if supports {
                TimingSource::GpuTimestampQuery
            } else {
                TimingSource::CpuWallClockFallback
            },
            "timing_source must match adapter TIMESTAMP_QUERY support"
        );
        // No frame rendered yet: no GPU timings.
        assert!(engine.last_layer_timings().is_none());

        // P720 output over a 640x360 capture: aspect mismatch under
        // passthrough -> exactly one blit pass (unattributed, no layers).
        let mut cfg = passthrough_config();
        cfg.output_preset = OutputPreset::P720;

        if supports {
            // The readback is non-blocking: frame N's queries are resolved
            // only after its command buffer completes (GPU-1 fence), then
            // copied and mapped by later pumps. Wait between frames in the test
            // so slow software adapters (WARP / lavapipe) complete the fence
            // and map instead of saturating the queue across 50 rapid submits.
            for _ in 0..50 {
                engine.render_frame(&cfg, &[]).expect("blit frame");
                if engine.last_layer_timings().is_some() {
                    break;
                }
                let _ = engine
                    .ctx()
                    .device()
                    .poll(wgpu::PollType::wait_indefinitely());
            }
            let timings = engine
                .last_layer_timings()
                .expect("completed timestamp readback");
            assert!(timings.layers.is_empty(), "a blit-only frame has no layers");
            assert!(
                timings.unattributed_ns > 0,
                "the blit pass accrues to unattributed_ns"
            );
            // GPU-1: steady state must keep measuring. A resolve that reads
            // the end sample before it lands yields end <= start, i.e. 0 ns.
            for _ in 0..20 {
                engine.render_frame(&cfg, &[]).expect("blit frame");
                std::thread::sleep(Duration::from_millis(2));
            }
            let timings = engine
                .last_layer_timings()
                .expect("steady-state timestamp readback");
            assert!(
                timings.unattributed_ns > 0,
                "steady-state blit timing must be nonzero"
            );
        } else {
            // OPEN-UI-10 fallback: no GPU samples ever, CPU ring fills.
            for _ in 0..3 {
                engine.render_frame(&cfg, &[]).expect("fallback frame");
            }
            assert!(engine.last_layer_timings().is_none());
            assert!(
                !engine.timing_ring().expect("compositor present").is_empty(),
                "the CPU wall-clock fallback must record samples"
            );
        }
    }

    /// `preview_view` + the diagnostics forwarding: targets exist from
    /// construction, the camera view appears after the first sync, and
    /// `cache_stats`/`compositor_counters` forward while the compositor
    /// exists.
    #[test]
    fn preview_view_and_diagnostics_forwarding() {
        let (mut engine, _capture) = build_engine();

        assert!(engine.cache_stats().is_some());
        assert!(engine.compositor_counters().is_some());

        assert!(engine.preview_view(PreviewSlot::TargetA).is_some());
        assert!(engine.preview_view(PreviewSlot::TargetB).is_some());
        assert!(
            engine.preview_view(PreviewSlot::CameraBase).is_none(),
            "no camera view before the first sync_pipelines"
        );

        engine
            .render_frame(&passthrough_config(), &[])
            .expect("frame");
        assert!(engine.preview_view(PreviewSlot::CameraBase).is_some());
    }

    /// Fills one captured frame, retrying until a writable slot takes it
    /// (latest-frame-wins, M1 ingest pattern).
    fn feed_one(
        engine: &mut RenderEngine,
        writer: &mut CaptureIngestWriter,
        capture: &mut MockCapture,
    ) {
        for _ in 0..500 {
            if writer
                .fill_from_capture(capture)
                .expect("fill_from_capture should succeed")
                .is_some()
            {
                return;
            }
            // Recycle completed GPU readbacks back to writable slots so a tight
            // single-threaded test loop cannot starve itself waiting on poll().
            let dev = engine.ctx().device().clone();
            engine
                .ingest_mut()
                .ring_mut()
                .render_prepare_slots(&dev)
                .expect("render_prepare_slots should succeed");
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("no writable ingest slot within 500 ms");
    }

    /// `true` when the reader holds a published frame (and consumes it).
    fn consumed(reader: &OutputReadbackReader) -> bool {
        reader.try_consume(|_| ()).is_some()
    }

    /// M5 Task 7 follow-up (spec §6.5): `detach_output` stops pack+readback in
    /// Preview-only mode — steady detached frames publish nothing — the
    /// detached state survives a simulated TDR rebuild, and a later re-attach
    /// works on the same engine.
    #[test]
    fn detach_output_stops_readback_and_reattach_works() {
        let (mut engine, mut capture) = build_engine();
        let layout = FrameLayout {
            width: W,
            height: H,
            stride_bytes: W * 2,
            format: FrameFormat::Yuyv,
        };
        let config = passthrough_config();
        let color = YuvColorSpace::for_raw_yuv(layout.height);

        // Attach: a fed frame packs and publishes to the mailbox.
        let reader = engine
            .attach_output(&RingConfig::new(layout, color))
            .expect("attach_output");
        let stale = engine.output_reader().expect("reader handle");
        let mut writer = engine.ingest_mut().writer();
        feed_one(&mut engine, &mut writer, &mut capture);
        let mut published = false;
        for _ in 0..200 {
            engine
                .render_frame(&config, &[])
                .expect("render while attached");
            if consumed(&stale) {
                published = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(published, "attached ring must publish");
        drop(reader);

        // Detach: Preview-only — ring, reader, and retained config are gone.
        engine.detach_output();
        assert!(engine.output_reader().is_none());
        assert!(engine.output_ring_mut().is_none());

        // Steady detached frames: zero pack+readback work — the stale reader
        // never sees a new frame (the mailbox stays empty).
        for _ in 0..10 {
            feed_one(&mut engine, &mut writer, &mut capture);
            engine
                .render_frame(&config, &[])
                .expect("render while detached");
            assert!(
                !consumed(&stale),
                "detached ring must stay silent (zero pack+readback)"
            );
        }

        // TDR while detached: the rebuild must NOT resurrect the ring —
        // `detach_output` clears the retained config, so preview-only stays
        // literally preview-only across device loss (the UI's preview-only
        // badge never misreports).
        engine.ctx().simulate_device_lost();
        assert!(
            matches!(
                engine.render_frame(&config, &[]),
                Err(RenderError::DeviceLost(_))
            ),
            "the first post-loss frame drops while recovery runs"
        );
        assert!(
            engine.output_reader().is_none(),
            "detached ring must survive TDR rebuild"
        );
        assert!(engine.output_ring_mut().is_none());

        // A later Start re-attaches on the rebuilt device (fresh ingest
        // writer: recovery rebuilt the pipeline in step 4).
        let reader2 = engine
            .attach_output(&RingConfig::new(layout, color))
            .expect("re-attach after detach + TDR");
        let mut writer = engine.ingest_mut().writer();
        for _ in 0..200 {
            feed_one(&mut engine, &mut writer, &mut capture);
            engine
                .render_frame(&config, &[])
                .expect("render after re-attach");
            if consumed(&reader2) {
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("re-attached ring never published");
    }

    /// Finding 30: `detach_output` must invalidate RETAINED readers. A reader
    /// that outlives the engine's handle clear surfaces `None` — it must never
    /// consume a pre-detach published frame (which would keep the old ring's
    /// state alive against the `None` guarantee).
    #[test]
    fn detach_output_invalidates_retained_readers() {
        let (mut engine, mut capture) = build_engine();
        let layout = FrameLayout {
            width: W,
            height: H,
            stride_bytes: W * 2,
            format: FrameFormat::Yuyv,
        };
        let config = passthrough_config();
        let color = YuvColorSpace::for_raw_yuv(layout.height);

        let reader = engine
            .attach_output(&RingConfig::new(layout, color))
            .expect("attach_output");
        // A retained handle the test keeps across the detach.
        let retained = engine.output_reader().expect("reader handle");
        let mut writer = engine.ingest_mut().writer();
        feed_one(&mut engine, &mut writer, &mut capture);

        // Render until a frame is published into the mailbox — WITHOUT
        // consuming it (nothing calls try_consume before the detach).
        let mut published = false;
        for _ in 0..200 {
            engine
                .render_frame(&config, &[])
                .expect("render while attached");
            if engine.output_ring_has_published() {
                published = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(published, "the attached ring must publish before detach");
        drop(reader);

        // Detach with the frame still waiting in the mailbox.
        engine.detach_output();
        assert!(engine.output_reader().is_none());

        // The retained reader must surface nothing: pre-fix it would consume
        // the pre-detach frame (the mailbox hands out the mapped slot).
        assert!(
            retained.try_consume(|_| ()).is_none(),
            "a detached ring's retained reader must consume nothing"
        );
    }

    /// Finding 28: replaced composited sources must never accumulate cached
    /// pack passes. `reconfigure_capture` invalidates + prebuilds OFF the
    /// render path, and the cache is hard-bounded by `SOURCE_CACHE_CAPACITY`
    /// (4) even when an invalidation is missed.
    #[test]
    fn source_cache_never_accumulates_replaced_sources() {
        let (mut engine, mut capture) = build_engine();
        let layout = FrameLayout {
            width: W,
            height: H,
            stride_bytes: W * 2,
            format: FrameFormat::Yuyv,
        };
        let config = passthrough_config();
        engine
            .attach_output(&RingConfig::new(
                layout,
                YuvColorSpace::for_raw_yuv(layout.height),
            ))
            .expect("attach_output");
        let mut writer = engine.ingest_mut().writer();
        feed_one(&mut engine, &mut writer, &mut capture);

        // Steady passthrough packs `camera_base` directly: one cached pass.
        engine.render_frame(&config, &[]).expect("render");
        assert_eq!(
            engine
                .output_ring_mut()
                .expect("ring")
                .cached_source_count(),
            1
        );

        // Reconfigure replaces `camera_base`: invalidate + prebuild happen
        // here, OFF the render path — still one entry (the FRESH pass, not
        // the obsolete one).
        let mut writer = engine
            .reconfigure_capture(W, H, W as usize * H as usize * 4)
            .expect("reconfigure_capture");
        assert_eq!(
            engine
                .output_ring_mut()
                .expect("ring")
                .cached_source_count(),
            1,
            "the obsolete pass is dropped and the fresh one prebuilt"
        );
        feed_one(&mut engine, &mut writer, &mut capture);
        engine
            .render_frame(&config, &[])
            .expect("render after reconfigure");
        assert_eq!(
            engine
                .output_ring_mut()
                .expect("ring")
                .cached_source_count(),
            1,
            "the fresh pass binds as a cache hit — no per-frame build"
        );

        // Defensive bound: identities arriving WITHOUT an invalidation (a
        // missed sync) are FIFO-evicted at SOURCE_CACHE_CAPACITY — the cache
        // never grows past 4 distinct pack passes.
        let device = engine.ctx().device().clone();
        let fmt = engine.ingest_mut().camera_base().format();
        for i in 0..6 {
            let tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("evict-probe"),
                size: wgpu::Extent3d {
                    width: 2,
                    height: 2,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: fmt,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
                texture_binding_view_dimension: None,
            });
            let ring = engine.output_ring_mut().expect("ring");
            ring.prebuild_source(&device, &tex);
            assert!(
                ring.cached_source_count() <= 4,
                "cache exceeded the hard bound after inserting probe {i}"
            );
        }
        assert_eq!(
            engine
                .output_ring_mut()
                .expect("ring")
                .cached_source_count(),
            4,
            "the bound holds exactly at SOURCE_CACHE_CAPACITY"
        );
    }

    /// Finding 27: the sync key carries the FULL clamped feather, not the
    /// discrete band — a within-band change (2→3, both `MatteEdgeBand::Small`)
    /// must re-run `sync_pipelines` so the matte edge uniform tracks the
    /// requested feather. Steady frames never re-sync; threshold stays a
    /// per-frame uniform and never re-syncs.
    #[test]
    fn within_band_feather_change_re_syncs_and_steady_frames_do_not() {
        let (mut engine, _capture) = build_engine();
        let mut cfg = passthrough_config();

        // First frame runs the single startup sync.
        engine.render_frame(&cfg, &[]).expect("first frame");
        assert_eq!(engine.counters().sync_runs, 1);

        // Steady frames: same config → no sync.
        for _ in 0..5 {
            engine.render_frame(&cfg, &[]).expect("steady frame");
        }
        assert_eq!(
            engine.counters().sync_runs,
            1,
            "steady frames must not re-sync"
        );

        // Within-band feather drag 2 → 3 (both Small): the band alone would
        // ignore it; the full feather value must re-sync.
        cfg.matte_edge = MatteEdge::clamped(3, cfg.matte_edge.threshold);
        engine.render_frame(&cfg, &[]).expect("feather frame");
        assert_eq!(
            engine.counters().sync_runs,
            2,
            "within-band feather change must re-sync"
        );

        // Threshold is a per-frame uniform: changing it alone never re-syncs.
        cfg.matte_edge = MatteEdge::clamped(3, 0.7);
        engine.render_frame(&cfg, &[]).expect("threshold frame");
        assert_eq!(
            engine.counters().sync_runs,
            2,
            "threshold is not structural"
        );
    }

    /// Finding 27: a Background radius 0→positive flip is structural (the
    /// derived `layers_need_blur` bit): sync prewarms `fs_blur`, so the flip
    /// frame and every frame after it are cache HITS. Pre-fix the flip skipped
    /// sync, and the first blur frame took a mid-frame cache miss that
    /// skipped the layer entirely.
    #[test]
    fn background_radius_flip_pre_warms_blur_without_cache_miss() {
        let (mut engine, _capture) = build_engine();
        let mut cfg = passthrough_config();
        cfg.layers = vec![LayerInstance {
            instance_id: 1,
            plugin_id: String::new(),
            kind: LayerKind::Background,
            enabled: true,
            scope: LayerScope::default(),
            opacity: 1.0,
            blend: BlendMode::default(),
            scale: PassScale::default(),
            requires: Vec::new(),
            params: vec![("radius".to_owned(), ParamValue::Slider(0.0))],
        }];

        // Frame 1: bare Background (radius 0 → zero-pass no-op), startup sync.
        engine
            .render_frame(&cfg, &[])
            .expect("bare background frame");
        assert_eq!(engine.counters().sync_runs, 1);

        // Flip radius 0 → positive: needs_blur flips → sync prewarms fs_blur
        // and INSERTS it (occupancy +1). Pre-fix the flip skipped sync, and
        // the frame-time miss skips the layer without ever inserting.
        cfg.layers[0].params = vec![("radius".to_owned(), ParamValue::Slider(8.0))];
        let occ_before = engine.cache_stats().expect("cache stats").occupancy;
        engine.render_frame(&cfg, &[]).expect("flip frame");
        assert_eq!(engine.counters().sync_runs, 2, "radius flip must re-sync");
        assert_eq!(
            engine.cache_stats().expect("cache stats").occupancy,
            occ_before + 1,
            "sync prewarmed fs_blur into the cache"
        );

        // Steady blur frames are pure cache hits: no misses, no new entries.
        let misses_after_flip = engine
            .compositor_counters()
            .expect("compositor counters")
            .pipeline_cache_misses;
        engine.render_frame(&cfg, &[]).expect("steady blur frame 1");
        engine.render_frame(&cfg, &[]).expect("steady blur frame 2");
        assert_eq!(
            engine
                .compositor_counters()
                .expect("compositor counters")
                .pipeline_cache_misses,
            misses_after_flip,
            "prewarmed blur must not miss on steady frames"
        );
        assert_eq!(
            engine.cache_stats().expect("cache stats").occupancy,
            occ_before + 1,
            "steady blur frames add no cache entries"
        );
    }

    /// Finding 29 (success side): after a completed recovery the engine is
    /// clean — an explicit second `recover_from_device_lost` is a no-op
    /// (`Ok(())`, no double-count) and the next frame renders without
    /// re-triggering recovery. The partial-failure retry side
    /// (`recovery_pending` staying set while the per-device flag is already
    /// cleared) is only reachable via real device loss or fault injection;
    /// it is covered structurally by the pending guard and the doc'd seam.
    #[test]
    fn completed_recovery_is_clean_and_never_double_counts() {
        let (mut engine, _capture) = build_engine();
        engine.ctx().simulate_device_lost();

        let err = engine.render_frame(&passthrough_config(), &[]).unwrap_err();
        assert!(matches!(err, RenderError::DeviceLost(_)));
        assert_eq!(engine.counters().device_lost_count, 1);

        // Idempotent: nothing left to recover, nothing double-counted.
        assert!(engine.recover_from_device_lost().is_ok());
        assert_eq!(engine.counters().device_lost_count, 1);

        // The next frame renders — recovery does not re-trigger.
        engine
            .render_frame(&passthrough_config(), &[])
            .expect("post-recovery frame");
        assert_eq!(engine.counters().device_lost_count, 1);
        assert_eq!(engine.counters().frames_rendered, 1);
    }

    /// Finding 31: timestamp queries are sized for the WORST case — a
    /// `Background` layer encodes four timestamped passes (down/h/v/up), so
    /// `max_layers` Background layers need `4 * max_layers + 2` query pairs.
    /// The old `max_layers + 2` sizing silently undercounted: passes past the
    /// query bound got `timestamp_writes: None` and tail layers never
    /// appeared in attribution. With the fix every layer is present with all
    /// four of its passes.
    #[test]
    fn worst_case_background_stack_attributes_every_pass() {
        let (mut engine, _capture) = build_engine();
        if !engine.ctx().supports_timestamp_queries() {
            // OPEN-UI-10: the CPU fallback never produces GPU samples.
            assert!(engine.last_layer_timings().is_none());
            return;
        }

        let max_layers = crate::limits::GpuLimits::default().max_layers;
        let mut cfg = passthrough_config();
        // Non-Overlay layers skip without a runtime input (AM-32), so every
        // Background layer needs its own `LayerFrameInput`.
        let mut inputs: Vec<LayerFrameInput<'static>> = Vec::with_capacity(max_layers);
        cfg.layers = (0..max_layers)
            .map(|i| {
                let id = u64::try_from(i).expect("layer index fits u64") + 1;
                inputs.push(LayerFrameInput {
                    instance_id: id,
                    active: true,
                    uniform_bytes: &[],
                    overlay: None,
                    filter_asset: None,
                });
                LayerInstance {
                    instance_id: id,
                    plugin_id: String::new(),
                    kind: LayerKind::Background,
                    enabled: true,
                    scope: LayerScope::default(),
                    opacity: 1.0,
                    blend: BlendMode::default(),
                    scale: PassScale::default(),
                    requires: Vec::new(),
                    params: vec![("radius".to_owned(), ParamValue::Slider(4.0))],
                }
            })
            .collect();

        // Render until the 2-slot readback ring completes an attribution.
        // Wait between frames in the test so software adapters (WARP / lavapipe)
        // finish each fence/map before the next frame saturates the queue.
        for _ in 0..50 {
            engine.render_frame(&cfg, &inputs).expect("frame");
            if engine.last_layer_timings().is_some() {
                break;
            }
            let _ = engine
                .ctx()
                .device()
                .poll(wgpu::PollType::wait_indefinitely());
        }
        let timings = engine
            .last_layer_timings()
            .expect("the readback ring must attribute within 50 frames");

        // Every layer present, with all four blur passes attributed.
        for i in 0..max_layers {
            let id = u64::try_from(i).expect("layer index fits u64") + 1;
            let sample = timings
                .layers
                .iter()
                .find(|sample| sample.instance_id == id)
                .unwrap_or_else(|| panic!("layer {id} missing: {:?}", timings.layers));
            assert_eq!(
                sample.passes, 4,
                "Background layer {id} draws four blur passes"
            );
        }
    }

    #[test]
    fn ai_channels_skip_when_idle_and_apply_matte_and_reset_on_tdr() {
        use greencam_core::{triple_mailbox_with, EpName, FrameSeq, LetterboxUv, MaskFormat};
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        let (mut engine, mut capture) = build_engine();
        let (input_tx, mut input_rx) = triple_mailbox_with(|_| ModelInputFrame {
            rgb8: vec![0u8; ModelInputPreset::M256.rgb8_byte_len()],
            ..Default::default()
        });
        let (mut matte_tx, matte_rx) = triple_mailbox_with(|_| MatteChannelFrame {
            data: vec![0u8; 256 * 256],
            width: 256,
            height: 256,
            format: MaskFormat::AlphaR8,
            uv_rect: LetterboxUv::IDENTITY,
            seq: FrameSeq(0),
            pts_ns: 0,
            provider: EpName::Cpu,
        });

        let wakes = Arc::new(AtomicUsize::new(0));
        let resets = Arc::new(AtomicUsize::new(0));
        let wakes_cb = Arc::clone(&wakes);
        let resets_cb = Arc::clone(&resets);
        engine.attach_ai_channels(
            input_tx,
            matte_rx,
            ModelInputPreset::M256,
            Box::new(move || {
                wakes_cb.fetch_add(1, Ordering::Relaxed);
            }),
            Box::new(move || {
                resets_cb.fetch_add(1, Ordering::Relaxed);
            }),
        );

        let mut writer = engine.ingest_mut().writer();
        let feed_prep =
            |eng: &mut RenderEngine, w: &mut CaptureIngestWriter, cap: &mut MockCapture| {
                for _ in 0..500 {
                    if w.fill_from_capture(cap).expect("fill").is_some() {
                        return;
                    }
                    let dev = eng.ctx().device().clone();
                    eng.ingest_mut()
                        .ring_mut()
                        .render_prepare_slots(&dev)
                        .expect("prepare");
                    std::thread::sleep(Duration::from_millis(1));
                }
                panic!("no writable ingest slot");
            };

        // (a) With 0 active capabilities, zero downscale dispatches run.
        let idle_cfg = passthrough_config();
        assert!(!idle_cfg.effective_requires_any_capability());
        for _ in 0..3 {
            feed_prep(&mut engine, &mut writer, &mut capture);
            let _ = engine.render_frame(&idle_cfg, &[]).expect("idle frame");
        }
        assert_eq!(engine.ai_downscale_enqueued(), Some(0));
        assert_eq!(wakes.load(Ordering::Relaxed), 0);
        assert!(input_rx.try_read_with(|_| ()).is_none());

        // (b) Publish a MatteChannelFrame (left half = 255, right half = 0) and
        // render a PersonCutout + Exposure filter stack; cutout keeps camera on
        // the left and graded background on the right.
        matte_tx.write_with(|m| {
            m.width = 256;
            m.height = 256;
            m.format = MaskFormat::AlphaR8;
            m.uv_rect = LetterboxUv::IDENTITY;
            m.seq = FrameSeq(1);
            for y in 0..256 {
                for x in 0..256 {
                    m.data[y * 256 + x] = if x < 128 { 255 } else { 0 };
                }
            }
        });
        matte_tx.publish();

        let mut active_cfg = passthrough_config();
        active_cfg.matte_edge = MatteEdge::clamped(0, 0.5);
        active_cfg.layers = vec![
            LayerInstance {
                instance_id: 1,
                plugin_id: String::new(),
                kind: LayerKind::Filter,
                enabled: true,
                scope: LayerScope::All,
                opacity: 1.0,
                blend: BlendMode::SrcOver,
                scale: PassScale::Full,
                requires: Vec::new(),
                params: vec![("exposure".to_owned(), ParamValue::Slider(-2.0))],
            },
            LayerInstance {
                instance_id: 2,
                plugin_id: String::new(),
                kind: LayerKind::PersonCutout,
                enabled: true,
                scope: LayerScope::All,
                opacity: 1.0,
                blend: BlendMode::SrcOver,
                scale: PassScale::Full,
                requires: Vec::new(),
                params: Vec::new(),
            },
        ];
        assert!(active_cfg.effective_requires_any_capability());
        let active_inputs = [
            LayerFrameInput {
                instance_id: 1,
                active: true,
                uniform_bytes: &[],
                overlay: None,
                filter_asset: None,
            },
            LayerFrameInput {
                instance_id: 2,
                active: true,
                uniform_bytes: &[],
                overlay: None,
                filter_asset: None,
            },
        ];

        let dev = engine.ctx().device().clone();
        let queue = engine.ctx().queue().clone();
        feed_prep(&mut engine, &mut writer, &mut capture);
        let frame = engine
            .render_frame(&active_cfg, &active_inputs)
            .expect("active frame");

        let stride = 256u32;
        let rb = dev.create_buffer(&wgpu::BufferDescriptor {
            label: Some("test-ai-cutout-rb"),
            size: u64::from(stride * 2),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = dev.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
        let copy_px = |enc: &mut wgpu::CommandEncoder, x: u32, dst_off: u64| {
            enc.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture: frame.texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d { x, y: H / 2, z: 0 },
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: &rb,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: dst_off,
                        bytes_per_row: Some(stride),
                        rows_per_image: Some(1),
                    },
                },
                wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
            );
        };
        copy_px(&mut enc, 80, 0);
        copy_px(&mut enc, 560, u64::from(stride));
        queue.submit([enc.finish()]);
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let done_cb = Arc::clone(&done);
        rb.slice(..).map_async(wgpu::MapMode::Read, move |r| {
            assert!(r.is_ok());
            done_cb.store(true, Ordering::Release);
        });
        while !done.load(Ordering::Acquire) {
            let _ = dev.poll(wgpu::PollType::Poll);
        }
        assert!(engine.ai_downscale_enqueued().unwrap_or(0) >= 1);
        let mapped = rb.slice(..).get_mapped_range().unwrap();
        let left_lum = u32::from(mapped[0]) + u32::from(mapped[1]) + u32::from(mapped[2]);
        let right_lum = u32::from(mapped[stride as usize])
            + u32::from(mapped[stride as usize + 1])
            + u32::from(mapped[stride as usize + 2]);
        drop(mapped);
        rb.unmap();
        assert!(
            left_lum > right_lum,
            "matte mask must keep brighter camera on left ({left_lum}) vs darkened bg on right ({right_lum})"
        );

        // Drain the queued downscale slot on the next tick so wake fires.
        for _ in 0..200 {
            feed_prep(&mut engine, &mut writer, &mut capture);
            let _ = engine.render_frame(&active_cfg, &active_inputs);
            if wakes.load(Ordering::Relaxed) >= 1 {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(
            wakes.load(Ordering::Relaxed) >= 1,
            "wake must fire on completed downscale"
        );
        assert!(input_rx.try_read_with(|f| f.rgb8.len()).is_some());

        // (c) Simulated TDR invokes on_device_reset and preserves attached AI channels.
        engine.ctx().simulate_device_lost();
        assert!(matches!(
            engine.render_frame(&active_cfg, &active_inputs),
            Err(RenderError::DeviceLost(_))
        ));
        assert_eq!(resets.load(Ordering::Relaxed), 1);
        assert!(engine.ai_downscale_enqueued().is_some());
    }

    #[test]
    fn evict_overlay_asset_preserves_slot_across_tdr_and_unregister_removes_shader() {
        use image::{codecs::png::PngEncoder, ExtendedColorType, ImageEncoder};
        use std::sync::Arc;

        const TEST_WGSL: &str = r#"
            struct Uniforms { header: vec4<f32>, }
            @group(0) @binding(0) var<uniform> u: Uniforms;
            @group(0) @binding(1) var src_tex: texture_2d<f32>;
            @group(0) @binding(2) var cam_tex: texture_2d<f32>;
            @group(0) @binding(3) var mask_tex: texture_2d<f32>;
            @group(0) @binding(4) var linear_sampler: sampler;
            struct VOut { @builtin(position) pos: vec4<f32>, @location(0) uv: vec2<f32>, }
            @vertex
            fn vs_main(@builtin(vertex_index) idx: u32) -> VOut {
                let xy = array<vec2<f32>, 3>(vec2(0.0, 0.0), vec2(2.0, 0.0), vec2(0.0, 2.0))[idx];
                return VOut(vec4(xy * 2.0 - 1.0, 0.0, 1.0), xy);
            }
            @fragment
            fn fs_main(in: VOut) -> @location(0) vec4<f32> {
                let _s = textureSample(src_tex, linear_sampler, in.uv);
                let _m = textureSample(mask_tex, linear_sampler, in.uv);
                return vec4(0.0, 1.0, 0.0, 1.0);
            }
        "#;

        let make_png = |rgba: [u8; 4]| {
            let mut buf = Vec::new();
            PngEncoder::new(&mut buf)
                .write_image(&rgba.repeat(4), 2, 2, ExtendedColorType::Rgba8)
                .expect("png");
            buf
        };
        let wait_ready = |eng: &mut RenderEngine, idx: u32| {
            for _ in 0..2000 {
                eng.textures_mut().poll_decoded().expect("poll_decoded");
                if let Some(h) = eng.textures().current_handle(idx) {
                    return h;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            panic!("texture slot {idx} never ready");
        };

        let (mut engine, _capture) = build_engine();
        assert!(!engine.unregister_plugin_shader("missing"));
        engine
            .register_filter_plugin_shader(FilterPluginShaderDesc {
                plugin_id: "test.tdr_fx",
                wgsl: TEST_WGSL,
                vertex_entry: "vs_main",
                fragment_entry: "fs_main",
                has_asset_binding: false,
            })
            .expect("register");
        assert!(engine.unregister_plugin_shader("test.tdr_fx"));
        assert!(!engine.unregister_plugin_shader("test.tdr_fx"));

        let h0 = engine.textures_mut().request_asset(
            1,
            crate::texture::AssetSource::EncodedPngBytes(Arc::from(make_png([255, 0, 0, 255]))),
        );
        let h1 = engine.textures_mut().request_asset(
            2,
            crate::texture::AssetSource::EncodedPngBytes(Arc::from(make_png([0, 0, 255, 255]))),
        );
        let r0 = wait_ready(&mut engine, h0.index);
        let r1 = wait_ready(&mut engine, h1.index);
        assert_eq!(engine.textures().total_vram_bytes(), 32);

        let slot0 = engine.register_overlay_asset(&r0).expect("slot 0");
        let slot1 = engine.register_overlay_asset(&r1).expect("slot 1");
        assert_eq!((slot0, slot1), (0, 1));

        // Wrong generation fails cleanly without touching live overlays.
        let wrong_gen = TextureHandle {
            index: r0.index,
            generation: r0.generation + 1,
        };
        assert!(!engine.evict_overlay_asset(&wrong_gen));
        assert_eq!(engine.textures().total_vram_bytes(), 32);

        // Evicting slot 0 removes its texture and leaves slot 1 intact.
        assert!(engine.evict_overlay_asset(&r0));
        assert!(!engine.evict_overlay_asset(&r0));
        assert_eq!(engine.textures().total_vram_bytes(), 16);

        // Simulated TDR rebuild preserves slot 1 at exact index 1.
        engine.ctx().simulate_device_lost();
        assert!(matches!(
            engine.render_frame(&passthrough_config(), &[]),
            Err(RenderError::DeviceLost(_))
        ));
        let r1_after = wait_ready(&mut engine, h1.index);
        assert_eq!(r1_after.generation, r1.generation + 1);

        let mut cfg = passthrough_config();
        cfg.layers = vec![LayerInstance {
            instance_id: 10,
            plugin_id: String::new(),
            kind: LayerKind::Overlay,
            enabled: true,
            scope: LayerScope::All,
            opacity: 1.0,
            blend: BlendMode::SrcOver,
            scale: PassScale::Full,
            requires: Vec::new(),
            params: Vec::new(),
        }];
        let inputs = [LayerFrameInput {
            instance_id: 10,
            active: true,
            uniform_bytes: &[],
            overlay: Some(crate::compositor::OverlayInstanceInput {
                asset: slot1,
                array_slice: 0,
                rect: [0.0, 0.0, 1.0, 1.0],
                uv_rect: [0.0, 0.0, 1.0, 1.0],
                opacity: 1.0,
            }),
            filter_asset: None,
        }];
        let frame = engine
            .render_frame(&cfg, &inputs)
            .expect("post-TDR render with surviving slot 1");
        assert_eq!(
            frame.render_passes_executed, 2,
            "blit + surviving overlay at preserved slot 1"
        );
        assert!(engine.overlays[0].is_none());
        assert_eq!(
            engine.overlays[1].as_ref().map(|reg| reg.handle),
            Some(r1_after)
        );
    }

    #[test]
    fn pipeline_structure_key_detects_orientation_flip_at_same_preset() {
        let mut cfg = passthrough_config();
        let key = PipelineStructureKey::from_config(&cfg);
        assert!(key.matches(&cfg));

        cfg.output_orientation = OutputOrientation::Portrait;
        assert!(!key.matches(&cfg));

        let portrait_key = PipelineStructureKey::from_config(&cfg);
        assert!(portrait_key.matches(&cfg));
        assert_eq!(portrait_key.output_preset, key.output_preset);
        assert_ne!(portrait_key.output_orientation, key.output_orientation);
    }
}
