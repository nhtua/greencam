//! Free-order composable `LayerCompositor` (spec §5.7, plan Task 8).
//!
//! Every GPU resource the render framework needs is created **off the hot
//! path** here: ping-pong targets (plain + sRGB views), the dynamic built-in
//! uniform ring, the per-plugin uniform rings, the pre-sized overlay instance
//! buffers, every bind group, every pipeline (warmed into the read-only
//! [`PipelineCache`]), the linear sampler, and the optional timestamp query
//! set. The hot per-frame execution lives in [`frame_loop`] and only encodes
//! pre-built work: zero `create_*` calls and zero host allocations (Task 10
//! source-scan gate).
//!
//! # Color-space contract (AM-33)
//!
//! The ping-pong targets are `Rgba8Unorm` textures holding **sRGB-encoded**
//! bytes. The built-in pixel passes (`blit_aspect`, `person_cutout`,
//! `filter_builtin`) decode with `srgb_to_linear` on sample and re-encode on
//! write through the plain view. The instanced `Overlay` pass draws through an
//! `Rgba8UnormSrgb` **view** of the active target so hardware blends
//! premultiplied linear color and re-encodes to sRGB bytes on write
//! (`overlay_batch.wgsl`). Both views are created at allocation time.
//!
//! # Uniform rings (AM-27)
//!
//! Built-in cutout/filter uniforms live in a `max_layers`-slot dynamic-offset
//! ring addressed by layer position (`min_uniform_buffer_offset_alignment`-safe
//! stride). Plugin uniforms live in a per-plugin `max_layers` ×
//! `MAX_UNIFORM_BYTES` ring, so two instances of one plugin never clobber each
//! other. A layer whose `uniform_bytes.len() > MAX_UNIFORM_BYTES` drops the
//! write, skips the pass, and increments `uniform_overruns` (exact limit
//! accepted: `>` not `>=`).
//!
//! # M2 plugin shader contract
//!
//! A plugin WGSL must pass the house lint ([`crate::lint`]) and declare
//! exactly one uniform buffer at group 0 binding 0 plus the named vertex and
//! fragment entry points. Pipelines are keyed into the [`PipelineCache`] by
//! shader state, never by list position, so reordering the layer stack creates
//! zero pipelines (AM-30).

use std::borrow::Cow;
use std::cell::RefCell;
use std::fmt;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;

use greencam_core::{
    budget::MAX_UNIFORM_BYTES,
    inference::PipelineError,
    layer::{
        BlendMode, LayerInstance, LayerKind, LayerScope, MatteEdgeBand, OutputPreset, ParamValue,
        PassScale, PipelineConfig,
    },
    metrics::StageTimingRing,
};

use crate::cache::{PipelineCache, PipelineCacheKey, PipelineCacheStats};
use crate::ingest::GpuContext;
use crate::limits::{GpuLimits, RenderCounters};
use crate::lint::validate_plugin_wgsl;
use crate::matte::MattePipeline;

pub mod frame_loop;

/// Stable `PipelineCacheKey::shader_id` values for the built-in shaders.
/// Plugin pipelines are built at registration (never cached), so they need
/// no cache id; layers find them by their `plugin_id` string.
const SHADER_BLIT: u64 = 0;
const SHADER_CUTOUT: u64 = 1;
const SHADER_FILTER: u64 = 2;
const SHADER_OVERLAY_SRC_OVER: u64 = 3;
const SHADER_OVERLAY_ADDITIVE: u64 = 4;
const SHADER_OVERLAY_REPLACE: u64 = 5;
/// `filter_builtin.wgsl` `fs_blur` — the separable box-blur entry point shared
/// by the `Background` quarter-res chain (downsample / H / V / upsample, the
/// resample passes run with `radius = 0`) and the scaled-`Filter` upsample.
const SHADER_BLUR: u64 = 6;

/// Largest built-in uniform struct: `filter_builtin` `FilterUniforms` (64 B).
const BUILTIN_UNIFORM_BYTES: u64 = 64;
/// Overlay quad instance stride (`overlay_batch.wgsl` header): rect, uv_rect,
/// opacity, array_slice, blend_mode, pad.
const OVERLAY_INSTANCE_STRIDE: u64 = 48;
/// Overlay batch draws 6 triangle-list vertices per quad.
const OVERLAY_VERTICES_PER_QUAD: u32 = 6;

/// Construction / registration failure (spec §5.8: never construct on a lost
/// device, never load an unlinted plugin shader).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CompositorError {
    /// The `GpuContext` device is lost; rebuild it first.
    DeviceLost,
    /// A plugin shader was rejected by the house lint or the registration cap.
    ShaderRejected(Cow<'static, str>),
}

impl fmt::Display for CompositorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DeviceLost => {
                f.write_str("GPU device is lost; rebuild the GpuContext before compositing")
            }
            Self::ShaderRejected(msg) => write!(f, "plugin shader rejected: {msg}"),
        }
    }
}

impl std::error::Error for CompositorError {}

/// Third-party plugin shader registration request (spec §5.2, §5.8).
/// The WGSL must pass the house lint and declare exactly one uniform buffer at
/// group 0 binding 0 plus the named entry points.
#[derive(Clone, Copy, Debug)]
pub struct PluginShaderDesc<'a> {
    /// Plugin identifier matched against `LayerInstance::plugin_id`.
    pub plugin_id: &'a str,
    /// WGSL source, validated at registration (never on the hot path).
    pub wgsl: &'a str,
    /// Vertex entry point name.
    pub vertex_entry: &'a str,
    /// Fragment entry point name.
    pub fragment_entry: &'a str,
}

/// Tier-1 filter plugin registration request (spec §5.6B). M4 filter
/// pipelines always composite with `BlendMode::Replace` semantics: a plain
/// `Rgba8Unorm` target, `blend: None`, `LoadOp::Clear(Color::BLACK)`, and the
/// AM-33 manual sRGB round-trip inside the shader (matching
/// `filter_builtin.wgsl`).
#[derive(Clone, Copy, Debug)]
pub struct FilterPluginShaderDesc<'a> {
    /// Plugin identifier matched against `LayerInstance::plugin_id`.
    pub plugin_id: &'a str,
    /// WGSL source, validated at registration (never on the hot path).
    pub wgsl: &'a str,
    /// Vertex entry point name.
    pub vertex_entry: &'a str,
    /// Fragment entry point name.
    pub fragment_entry: &'a str,
    /// `true` when the shader declares `@group(1)` asset bindings
    /// (`texture_2d_array<f32>` at binding 0 + `sampler` at binding 1), reusing
    /// the compositor's overlay asset layout (M6 spec §6.3).
    pub has_asset_binding: bool,
}

/// Tier-2 interactive plugin shader registration request (M7 spec §6.4).
/// `Additive` and `SrcOver` blend in place onto `targets[*current].srgb_view`
/// (`LoadOp::Load`, 0 ping-pong swaps) using the 4-binding
/// `interactive_blend_bgl`. `Replace` reuses the 5-binding `filter_plugin_bgl`
/// and writes `targets[1 - *current].view` (`LoadOp::Clear`, 1 swap).
#[derive(Clone, Copy, Debug)]
pub struct InteractivePluginShaderDesc<'a> {
    /// Plugin identifier matched against `LayerInstance::plugin_id`.
    pub plugin_id: &'a str,
    /// WGSL source, validated at registration (never on the hot path).
    pub wgsl: &'a str,
    /// Vertex entry point name.
    pub vertex_entry: &'a str,
    /// Fragment entry point name.
    pub fragment_entry: &'a str,
    /// Registered hardware blend mode (`encode_interactive` dispatches on this
    /// baked mode, never on mutable `LayerInstance::blend`).
    pub blend: BlendMode,
}

/// Which dispatch a registered plugin shader serves (spec §5.6B):
/// `Interactive` plugins bind the single M2 uniform (group 0 binding 0 only);
/// `Filter` plugins bind the full 5-binding Tier-1 filter layout and run
/// through `encode_filter`'s external-plugin dispatch.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PluginShaderKind {
    Interactive,
    Filter,
}

/// One placed overlay quad for the frame (spec §5.7 `OverlayQuadInstance`).
#[derive(Clone, Copy, Debug)]
pub struct OverlayInstanceInput {
    /// Slot returned by [`LayerCompositor::register_overlay_asset`].
    pub asset: u32,
    /// Array layer of the registered asset texture (GIF slice / PNG layer).
    pub array_slice: u32,
    /// Normalized `[x, y, w, h]` in target space, y-down.
    pub rect: [f32; 4],
    /// Normalized `[u0, v0, du, dv]` sub-rect in asset texture space.
    pub uv_rect: [f32; 4],
    /// Opacity scaling premultiplied rgb and alpha.
    pub opacity: f32,
}

/// Transient per-frame per-layer runtime state (spec §5.7).
#[derive(Clone, Copy, Debug)]
pub struct LayerFrameInput<'a> {
    /// Matches `LayerInstance::instance_id`.
    pub instance_id: u64,
    /// `false` skips the GPU pass entirely (AM-32).
    pub active: bool,
    /// Validated uniform bytes for `Interactive` and Tier-1 `Filter` plugin
    /// layers (`<= MAX_UNIFORM_BYTES`, AM-27); ignored by built-in layers.
    pub uniform_bytes: &'a [u8],
    /// Overlay placement override for `Overlay` layers.
    pub overlay: Option<OverlayInstanceInput>,
    /// Optional registered overlay-asset slot for asset-backed Tier-1 `Filter`
    /// plugins (`@group(1)` binding; ignored by non-asset filters).
    pub filter_asset: Option<u32>,
}

/// Which texture a composited frame landed on, for the UI preview presenter
/// (spec §6.2 item 2). The explicit discriminants are part of the port
/// contract: `preview_slot` crosses the crate boundary as a plain `u32`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum PreviewSlot {
    /// Zero-pass passthrough: the frame IS the `camera_base` texture (AM-28).
    CameraBase = 0,
    /// Ping-pong target `targets[0]`.
    TargetA = 1,
    /// Ping-pong target `targets[1]`.
    TargetB = 2,
}

/// The composited frame handle returned by [`LayerCompositor::encode_frame`].
/// Mirrors [`crate::limits::GpuFrame`] plus the per-frame pass/swap counts.
#[derive(Clone, Copy, Debug)]
pub struct CompositorFrame<'a> {
    /// The final active texture: `camera_base` (zero-pass passthrough) or a
    /// ping-pong target.
    pub texture: &'a wgpu::Texture,
    /// A view of [`Self::texture`] for downstream sinks.
    pub view: &'a wgpu::TextureView,
    /// Which preview texture [`Self::texture`] is (spec §6.2 item 2).
    pub preview_slot: PreviewSlot,
    /// `true` when the config enabled zero layers (AM-28).
    pub passthrough: bool,
    /// Compositor render passes encoded this frame (matte passes excluded).
    pub render_passes_executed: u32,
    /// Full-frame ping-pong swaps this frame (overlay batches never swap).
    pub ping_pong_swaps: u32,
}

/// One ping-pong target: plain `Rgba8Unorm` view for the built-in pixel passes
/// plus an `Rgba8UnormSrgb` view for the hardware-blended overlay batch.
struct PingPongTarget {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    srgb_view: wgpu::TextureView,
}

/// A registered overlay asset: the pre-built bind group (asset `D2Array` view +
/// `linear_sampler`) every batch drawing it reuses. The bind group owns the
/// view/texture for its whole lifetime.
struct OverlayAsset {
    bind_group: wgpu::BindGroup,
}

/// A registered third-party plugin shader (spec §5.2, §5.6B, §5.8).
struct PluginEntry {
    plugin_id: String,
    pipeline: wgpu::RenderPipeline,
    /// `max_layers` × `MAX_UNIFORM_BYTES` dynamic-offset uniform ring.
    uniform_ring: wgpu::Buffer,
    /// `Interactive` plugins only: bind group over the ring at offset 0, sized
    /// one slot; the pass adds the position-based dynamic offset. `None` for
    /// `Filter` plugins, which bind the 5-entry filter layout instead.
    bind_group: Option<wgpu::BindGroup>,
    /// Which dispatch serves this plugin (spec §5.6B).
    kind: PluginShaderKind,
    /// Baked hardware blend mode (M7 spec §6.4). `encode_interactive` dispatches
    /// on this registered mode, never on mutable `LayerInstance::blend`.
    blend: BlendMode,
    /// `true` when this Tier-1 filter pipeline includes `@group(1)` asset
    /// bindings (reusing `overlay_bgl`).
    has_asset_binding: bool,
    /// Tier-2 `Interactive` plugins with `Additive`/`SrcOver` only: 4-binding
    /// bind group over this plugin's own uniform ring, `cam_tex`, `mask_tex`,
    /// and `linear_sampler`. `None` until [`Self::sync_pipelines`] builds it.
    interactive_blend_bg: Option<wgpu::BindGroup>,
    /// `Filter` plugins (and Tier-2 `Interactive` `Replace` plugins) only: the
    /// two ping-pong-state bind groups over the plugin's ring and the shared
    /// 5-binding filter layout (`src_tex` = the active target, `cam_tex`,
    /// `mask_tex`, `linear_sampler`). `None` until [`Self::sync_pipelines`]
    /// builds the pair; the frame loop skips cleanly while it is `None` (never
    /// a built-in fallback).
    filter_bind_groups: Option<[wgpu::BindGroup; 2]>,
}

/// Optional GPU timestamp plumbing (spec §5.7 step 5, gated on
/// `GpuContext::supports_timestamp_queries()`). Task 3b (spec §6.2 item 3)
/// extends it with the non-blocking 2-slot `MAP_READ | COPY_DST` readback
/// ring: the resolve staging copies into the frame's slot, and the render
/// loop's pump ([`LayerCompositor::poll_timestamp_readback`]) maps,
/// attributes, and unmaps completed slots without ever blocking.
struct TimestampState {
    query_set: wgpu::QuerySet,
    /// `QUERY_RESOLVE | COPY_SRC` resolve target, 8 B per query.
    staging: wgpu::Buffer,
    /// Timestamp queries per readback slot (2 per compositor pass). The
    /// query set holds `TIMESTAMP_READBACK_SLOTS` such ranges; slot `s` owns
    /// `s * query_count ..` (GPU-1: a range is resolved only after its frame
    /// completes, so the next frame must write a different one).
    query_count: u32,
    /// 2-slot `MAP_READ | COPY_DST` readback ring, one slot per in-flight
    /// frame: the staging resolve target copies into the frame's slot.
    readback: [wgpu::Buffer; TIMESTAMP_READBACK_SLOTS],
    /// Pre-allocated tri-state map signals (zero-alloc `map_async` arming,
    /// mirroring `output/ring.rs`): `MAP_PENDING` / `MAP_OK` / `MAP_ERR`.
    /// While a slot is `Fenced` the same signal carries the
    /// `on_submitted_work_done` completion (`MAP_OK` = done).
    /// Reset when re-armed so a stale completion never outranks the current
    /// copy; `MAP_ERR` recycles the slot instead of wedging it (finding 31).
    map_signals: [Arc<AtomicU8>; TIMESTAMP_READBACK_SLOTS],
    /// Render-private per-slot lifecycle; never shared across threads.
    phases: [TsSlotPhase; TIMESTAMP_READBACK_SLOTS],
    /// Per-slot pass-span tables + frame metadata.
    slots: [TimestampSlotData; TIMESTAMP_READBACK_SLOTS],
    /// Monotonic stamp counter (finding 31): `begin_timestamp_frame` assigns
    /// the next value to a slot; attribution compares it against
    /// `last_attributed_seq` so an older completion can never overwrite a
    /// newer frame's timings.
    next_frame_seq: u64,
    /// The highest `frame_seq` already attributed into `last` (finding 31):
    /// completions at or below it are stale — dropped, slot recycled.
    last_attributed_seq: u64,
    /// The most recent completed frame's per-layer timings. The `Vec`
    /// capacity is reserved at build; attribution `clear()`s + refills it,
    /// so steady state never reallocates. `last_valid` flips on the first
    /// completed attribution: until then `LayerCompositor::last_layer_timings()`
    /// reports `None` (no GPU sample has ever completed — the UI uses the CPU
    /// wall-clock ring, OPEN-UI-10).
    last: FrameGpuTimings,
    last_valid: bool,
}

/// Depth of the timestamp readback ring (spec §6.2 item 3): two slots keep
/// one frame's copy in flight while the next frame records.
const TIMESTAMP_READBACK_SLOTS: usize = 2;

/// Tri-state map signals, mirroring `output/ring.rs`'s `MAP_*` values
/// (finding 31): `MAP_PENDING` = in flight, `MAP_OK` = completed,
/// `MAP_ERR` = failed — a failed map RECYCLES the slot instead of wedging
/// it pending forever (the pre-fix boolean could not tell failed from
/// in-flight, so both slots could stay pending until a rebuild).
const MAP_PENDING: u8 = 0;
const MAP_OK: u8 = 1;
const MAP_ERR: u8 = 2;

/// One recorded timestamped pass (Task 3b): the query pair bracketing the
/// pass plus the layer it belongs to. `None` accrues to `unattributed_ns`
/// (base blit / `MatteEdge`); a batched `Overlay` pass records one entry per
/// batched `instance_id`, all sharing the pass's query pair.
#[derive(Clone, Copy)]
pub(super) struct PassSpan {
    pub(super) instance_id: Option<u64>,
    pub(super) start_q: u32,
    pub(super) end_q: u32,
}

/// Per-slot render-private readback lifecycle (mirrors `output/ring.rs`'s
/// `ReadbackSlotPhase`, minus the mailbox hand-off: attribution happens
/// Render-Thread-side and a slot never crosses a thread boundary).
#[derive(Debug, Default)]
enum TsSlotPhase {
    /// Slot free: unmapped, nothing in flight.
    #[default]
    Unmapped,
    /// This frame's passes wrote the slot's query range (submitted); the
    /// next pump registers the completion fence (GPU-1).
    Recorded,
    /// `on_submitted_work_done` registered; once its signal reads `MAP_OK`
    /// the frame's command buffer has completed and every end sample has
    /// landed, so the next `begin_timestamp_frame` resolves the range.
    Fenced,
    /// Resolve + staging -> slot copy encoded by a LATER frame's
    /// `begin_timestamp_frame` (submitted with that frame's single
    /// `Queue::submit`); the next pump arms the map.
    CopyPending,
    /// `map_async(Read)` in flight; the pre-allocated signal decides.
    MapPending,
}

/// One readback slot's frame metadata + pre-allocated span table.
struct TimestampSlotData {
    /// Pre-allocated span table sized `(query_count / 2)` at build — one
    /// entry per possible timestamped pass, never hardcoded (spec §6.2
    /// item 3). Sentinel-filled beyond `spans_written` (never read).
    /// `RefCell` keeps the frame-loop span writes `&self`-only (the pass
    /// encoders hold cache/bind-group borrows across them); borrows are
    /// strictly scoped and single-threaded, so the borrow can never panic.
    spans: RefCell<Vec<PassSpan>>,
    /// Spans recorded this frame (valid prefix of `spans`).
    spans_written: u32,
    /// Queries written this frame (from the slot's range start).
    queries_written: u32,
    /// The frame this slot carries (finding 31): stamped monotonically by
    /// `begin_timestamp_frame`, compared against `last_attributed_seq` at
    /// attribution so a stale completion never overwrites newer timings.
    frame_seq: u64,
}

/// Per-layer GPU timing sample (spec §6.2 item 3): one entry per
/// `instance_id` per frame — the sum of the layer's attributed pass
/// durations and the number of passes it drew.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LayerTimingSample {
    pub instance_id: u64,
    pub gpu_ns: u32,
    pub passes: u16,
}

/// One frame's per-layer GPU timings (spec §6.2 item 3): attributed layer
/// samples plus everything the base blit / `MatteEdge` passes accrued
/// without an `instance_id`. Pre-allocated once per compositor lifetime;
/// attribution refills it (`clear()` + push), so steady state never
/// reallocates.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FrameGpuTimings {
    pub layers: Vec<LayerTimingSample>,
    pub unattributed_ns: u32,
}

/// Where per-layer timing comes from (spec §6.2 item 3, OPEN-UI-10).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TimingSource {
    /// `TIMESTAMP_QUERY`-backed GPU timestamps (spec §5.7 step 5).
    GpuTimestampQuery,
    /// The adapter lacks `TIMESTAMP_QUERY`: the UI distributes the
    /// `StageId::Composite` CPU wall-clock median across enabled layers.
    CpuWallClockFallback,
}

/// How the compositor reaches the [`MattePipeline`]: [`LayerCompositor::new`]
/// borrows a caller-owned matte; [`LayerCompositor::new_owning`] owns it. The
/// owning variant is what `RenderEngine` builds with, so a TDR rebuild drops
/// the previous matte together with the old compositor instead of leaking it
/// (`Box::leak` per rebuild grew without bound, spec §5.8 / review DEFECT 4).
enum MatteSlot<'m> {
    Borrowed(&'m MattePipeline),
    Owned(MattePipeline),
}

impl MatteSlot<'_> {
    fn get(&self) -> &MattePipeline {
        match self {
            Self::Borrowed(matte) => matte,
            Self::Owned(matte) => matte,
        }
    }

    fn get_mut(&mut self) -> Option<&mut MattePipeline> {
        match self {
            Self::Borrowed(_) => None,
            Self::Owned(matte) => Some(matte),
        }
    }
}

/// One resolution-scaled scratch pair (0.5× or 0.25× of the output preset) for
/// the `Background` blur chain and scaled `Filter` passes (AM-28, design §4):
/// allocated once at startup / preset change / device rebuild, never in the
/// frame loop. `Rgba8Unorm` is never storage-bound (AM-29) — scratch is a
/// render attachment here and sampled with the linear ClampToEdge sampler.
// The `texture_*` fields are never read: they exist solely so the scratch
// textures outlive their views (dropping a texture invalidates its views).
#[allow(dead_code)]
struct ScratchTextures {
    dims: (u32, u32),
    texture_a: wgpu::Texture,
    view_a: wgpu::TextureView,
    texture_b: wgpu::Texture,
    view_b: wgpu::TextureView,
}

fn allocate_scratch(
    device: &wgpu::Device,
    width: u32,
    height: u32,
    label: &str,
) -> ScratchTextures {
    let texture = |name: &str| {
        device.create_texture(&wgpu::TextureDescriptor {
            label: Some(name),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
    };
    let texture_a = texture(&format!("{label}-a"));
    let texture_b = texture(&format!("{label}-b"));
    ScratchTextures {
        dims: (width, height),
        view_a: texture_a.create_view(&wgpu::TextureViewDescriptor::default()),
        texture_a,
        view_b: texture_b.create_view(&wgpu::TextureViewDescriptor::default()),
        texture_b,
    }
}

/// Pre-built bind groups for the blur-chain / scaled-`Filter` passes. All bind
/// the dedicated `blur_uniform_ring` (dynamic offset selects the layer's slot);
/// only the bound source view differs per pass.
struct BlurBindGroups {
    /// Source = full-res ping-pong target, per source state: the `Background`
    /// downsample and the scaled-`Filter` grade read the full-res source.
    down: [wgpu::BindGroup; 2],
    /// Source = quarter scratch A: the H-blur input and both upsamples' source.
    quarter_a: wgpu::BindGroup,
    /// Source = quarter scratch B: the V-blur input.
    quarter_b: wgpu::BindGroup,
    /// Source = half scratch A: the `scale = 0.5` filter upsample's source.
    half_a: wgpu::BindGroup,
}

/// The free-order composable layer stack renderer (spec §5.7).
/// `'m` ties the compositor to a borrowed [`MattePipeline`] (the `Owned`
/// [`MatteSlot`] variant borrows nothing, so `LayerCompositor<'static>` is
/// sound for engine-owned mattes).
pub struct LayerCompositor<'m> {
    matte: MatteSlot<'m>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    limits: GpuLimits,
    cache: PipelineCache,
    counters: RenderCounters,
    /// CPU wall-clock composite timing (spec §5.7 step 5 fallback): recorded
    /// by `encode_frame` only when the adapter lacks `TIMESTAMP_QUERY` (the
    /// GPU path attaches queries instead). One ring per compositor lifetime —
    /// never per frame; a device rebuild replaces it with the new compositor.
    /// Consumers drain it into a `StageHistogram` at `StageId::Composite`.
    timing: StageTimingRing,
    /// Shared linear/ClampToEdge sampler (spec §5.7).
    linear_sampler: wgpu::Sampler,

    // Built-in shader modules, bind group layouts + pipeline layouts (created
    // once in `new`; the BGLs are kept so `sync_pipelines` can (re)build bind
    // groups against them off the hot path).
    blit_module: wgpu::ShaderModule,
    cutout_module: wgpu::ShaderModule,
    filter_module: wgpu::ShaderModule,
    overlay_module: wgpu::ShaderModule,
    blit_bgl: wgpu::BindGroupLayout,
    cutout_bgl: wgpu::BindGroupLayout,
    filter_bgl: wgpu::BindGroupLayout,
    /// Shared Tier-1 filter plugin layout (spec §5.6B): uniform
    /// (`VERTEX | FRAGMENT`, dynamic offset) + `src_tex` + `cam_tex` +
    /// `mask_tex` + `linear_sampler`. Created once in `build`; every
    /// `Filter`-kind plugin (and Tier-2 `Interactive` `Replace` plugin) binds
    /// it (rebuilt per ping-pong state in `sync_pipelines`).
    filter_plugin_bgl: wgpu::BindGroupLayout,
    /// Shared Tier-2 interactive blend layout (M7 spec §6.4): dynamic uniform
    /// (`VERTEX | FRAGMENT`, `MAX_UNIFORM_BYTES`) + `cam_tex` + `mask_tex` +
    /// `linear_sampler`. Created once in `build`; every `Additive`/`SrcOver`
    /// interactive plugin builds its own per-`PluginEntry` bind group over its
    /// distinct `uniform_ring` in `sync_pipelines`.
    interactive_blend_bgl: wgpu::BindGroupLayout,
    overlay_bgl: wgpu::BindGroupLayout,
    blit_layout: wgpu::PipelineLayout,
    cutout_layout: wgpu::PipelineLayout,
    filter_layout: wgpu::PipelineLayout,
    overlay_layout: wgpu::PipelineLayout,

    // Ping-pong composite targets at the current output preset (recreated on
    // preset change in `sync_pipelines`, never in the frame loop).
    targets: [PingPongTarget; 2],
    target_dims: (u32, u32),
    /// 0.5× and 0.25× scratch pairs at the current preset (AM-28): the
    /// `Background` blur chain runs entirely inside `scratch_quarter`; a
    /// scaled `Filter` grades into `scratch_half` / `scratch_quarter`.
    scratch_half: ScratchTextures,
    scratch_quarter: ScratchTextures,

    // Pre-built frame-time bindings (rebuilt off the hot path in sync).
    camera_view: Option<wgpu::TextureView>,
    blit_bind_group: Option<wgpu::BindGroup>,
    /// Cutout bind groups indexed by ping-pong source state (bg = that target).
    cutout_bind_groups: Option<[wgpu::BindGroup; 2]>,
    filter_bind_groups: Option<[wgpu::BindGroup; 2]>,
    /// Blur-chain / scaled-filter bind groups (rebuilt with the targets).
    blur_bind_groups: Option<BlurBindGroups>,

    // Uniform rings (spec §5.7): built-in `max_layers`-slot ring addressed by
    // layer position; per-plugin `max_layers` × MAX_UNIFORM_BYTES rings.
    layer_uniform_ring: wgpu::Buffer,
    /// Dedicated ring for the blur-chain / scaled-`Filter` passes: four
    /// `ring_stride` slots per layer position (down / H / V / up), because
    /// `Queue::write_buffer` calls all land before the submit — every pass in
    /// one chain needs its own slot or the last write would win for all of
    /// them. Sized `max_layers * 4` slots.
    blur_uniform_ring: wgpu::Buffer,
    ring_stride: u64,
    aspect_uniform: wgpu::Buffer,
    /// One instance buffer per overlay pass (batch or Replace) so consecutive
    /// overlay passes never clobber each other before submit.
    instance_buffers: Vec<wgpu::Buffer>,

    overlay_assets: Vec<Option<OverlayAsset>>,
    plugins: Vec<PluginEntry>,
    timestamps: Option<TimestampState>,
}

impl<'m> LayerCompositor<'m> {
    /// Allocates every GPU resource off the hot path (spec §5.7): the linear
    /// sampler, the four built-in shader modules and layouts, the ping-pong
    /// targets (initially P1080; [`Self::sync_pipelines`] re-creates them at
    /// the config preset), the 0.5×/0.25× scratch pairs, the uniform rings,
    /// the instance buffers, and the optional timestamp query set. Fails only
    /// on a lost device. Borrows the caller-owned [`MattePipeline`].
    pub fn new(ctx: &GpuContext, matte: &'m MattePipeline) -> Result<Self, CompositorError> {
        Self::build(ctx, MatteSlot::Borrowed(matte))
    }

    /// Same as [`Self::new`], but the compositor **owns** its
    /// [`MattePipeline`]. `RenderEngine` uses this so a device-loss rebuild
    /// drops the previous matte with the old compositor instead of leaking it
    /// (review DEFECT 4): the owning variant borrows nothing, so the engine
    /// holds a `LayerCompositor<'static>` without `Box::leak`.
    pub fn new_owning(ctx: &GpuContext) -> Result<Self, CompositorError> {
        if ctx.is_device_lost() {
            return Err(CompositorError::DeviceLost);
        }
        let matte = MattePipeline::new(ctx.device(), ctx.queue());
        Self::build(ctx, MatteSlot::Owned(matte))
    }

    fn build(ctx: &GpuContext, matte: MatteSlot<'m>) -> Result<Self, CompositorError> {
        if ctx.is_device_lost() {
            return Err(CompositorError::DeviceLost);
        }
        let device = ctx.device().clone();
        let queue = ctx.queue().clone();
        let limits = GpuLimits::default();

        let linear_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("greencam-compositor-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        let blit_module =
            device.create_shader_module(wgpu::include_wgsl!("../shaders/blit_aspect.wgsl"));
        let cutout_module =
            device.create_shader_module(wgpu::include_wgsl!("../shaders/person_cutout.wgsl"));
        let filter_module =
            device.create_shader_module(wgpu::include_wgsl!("../shaders/filter_builtin.wgsl"));
        let overlay_module =
            device.create_shader_module(wgpu::include_wgsl!("../shaders/overlay_batch.wgsl"));

        let blit_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("greencam-compositor-blit-bgl"),
            entries: &[
                uniform_entry(0, std::num::NonZeroU64::new(16), false),
                texture_entry(1, wgpu::TextureViewDimension::D2),
                sampler_entry(2),
            ],
        });
        let cutout_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("greencam-compositor-cutout-bgl"),
            entries: &[
                uniform_entry(0, std::num::NonZeroU64::new(16), true),
                texture_entry(1, wgpu::TextureViewDimension::D2),
                texture_entry(2, wgpu::TextureViewDimension::D2),
                texture_entry(3, wgpu::TextureViewDimension::D2),
                sampler_entry(4),
            ],
        });
        let filter_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("greencam-compositor-filter-bgl"),
            entries: &[
                uniform_entry(0, std::num::NonZeroU64::new(BUILTIN_UNIFORM_BYTES), true),
                texture_entry(1, wgpu::TextureViewDimension::D2),
                texture_entry(2, wgpu::TextureViewDimension::D2),
                texture_entry(3, wgpu::TextureViewDimension::D2),
                sampler_entry(4),
            ],
        });
        // Tier-1 filter plugin layout (spec §5.6B): the same five bindings as
        // the built-in filter layout, but the uniform is visible to BOTH stages
        // (plugin vertex/fragment entry points come from third-party WGSL) and
        // carries no `min_binding_size` — the plugin declares its own uniform
        // struct; the frozen `MAX_UNIFORM_BYTES` ceiling is enforced by the
        // frame-loop overrun check (AM-27).
        let filter_plugin_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("greencam-compositor-filter-plugin-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: None,
                    },
                    count: None,
                },
                texture_entry(1, wgpu::TextureViewDimension::D2),
                texture_entry(2, wgpu::TextureViewDimension::D2),
                texture_entry(3, wgpu::TextureViewDimension::D2),
                sampler_entry(4),
            ],
        });
        // Tier-2 interactive blend layout (M7 spec §6.4): dynamic uniform
        // (visible to VERTEX | FRAGMENT), `cam_tex`, `mask_tex`, `linear_sampler`.
        let interactive_blend_bgl =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("greencam-compositor-interactive-blend-bgl"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: true,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    texture_entry(1, wgpu::TextureViewDimension::D2),
                    texture_entry(2, wgpu::TextureViewDimension::D2),
                    sampler_entry(3),
                ],
            });
        let overlay_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("greencam-compositor-overlay-bgl"),
            entries: &[
                texture_entry(0, wgpu::TextureViewDimension::D2Array),
                sampler_entry(1),
            ],
        });

        let blit_layout = pipeline_layout(&device, "greencam-compositor-blit-pl", &blit_bgl);
        let cutout_layout = pipeline_layout(&device, "greencam-compositor-cutout-pl", &cutout_bgl);
        let filter_layout = pipeline_layout(&device, "greencam-compositor-filter-pl", &filter_bgl);
        let overlay_layout =
            pipeline_layout(&device, "greencam-compositor-overlay-pl", &overlay_bgl);

        let (init_w, init_h) = OutputPreset::P1080.dimensions();
        let targets = [
            allocate_target(&device, init_w, init_h),
            allocate_target(&device, init_w, init_h),
        ];
        let scratch_half = allocate_scratch(
            &device,
            (init_w / 2).max(1),
            (init_h / 2).max(1),
            "greencam-compositor-scratch-half",
        );
        let scratch_quarter = allocate_scratch(
            &device,
            (init_w / 4).max(1),
            (init_h / 4).max(1),
            "greencam-compositor-scratch-quarter",
        );

        // Built-in uniform ring: one slot per layer position, stride aligned to
        // the device's uniform offset alignment and at least one FilterUniforms.
        let ring_stride = u64::from(device.limits().min_uniform_buffer_offset_alignment)
            .max(BUILTIN_UNIFORM_BYTES);
        let layer_uniform_ring = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("greencam-compositor-uniform-ring"),
            size: limits.max_layers as u64 * ring_stride,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // Blur-chain ring: four slots per layer position (see the field docs).
        let blur_uniform_ring = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("greencam-compositor-blur-uniform-ring"),
            size: limits.max_layers as u64 * 4 * ring_stride,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let aspect_uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("greencam-compositor-aspect-uniform"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        // One instance buffer per possible overlay pass; each holds up to
        // max_layers quads at the 48 B shader stride.
        let instance_buffers = (0..limits.max_layers)
            .map(|_| {
                device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("greencam-compositor-instances"),
                    size: limits.max_layers as u64 * OVERLAY_INSTANCE_STRIDE,
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                })
            })
            .collect();

        // Optional GPU timestamps (spec §5.7 step 5): two queries per possible
        // compositor pass, never inside passes. Finding 31: sized for the
        // WORST case — a `Background` layer encodes four passes (down/h/v/up),
        // so `4 * max_layers + 2` covers every possible span (the +2 margin
        // is the base blit plus headroom); the old `max_layers + 2` undercounted
        // and dropped tail spans. `MatteEdge` passes carry `timestamp_writes:
        // None` (matte.rs) and consume zero queries — explicitly accounted
        // for, not instrumented. Task 3b (spec §6.2 item 3): the 2-slot
        // `MAP_READ | COPY_DST` readback ring, its pre-allocated tri-state map
        // signals, and the per-slot pass-span tables sized `(query_count / 2)`
        // — never hardcoded — are all allocated here, off the hot path.
        let query_count =
            2 * u32::try_from(4 * limits.max_layers + 2).expect("pass count fits u32");
        let timestamps = ctx.supports_timestamp_queries().then(|| {
            let query_set = device.create_query_set(&wgpu::QuerySetDescriptor {
                label: Some("greencam-compositor-timestamps"),
                ty: wgpu::QueryType::Timestamp,
                count: query_count * TIMESTAMP_READBACK_SLOTS as u32,
            });
            let staging = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("greencam-compositor-timestamp-staging"),
                size: u64::from(query_count) * 8,
                usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            });
            let readback = std::array::from_fn(|i| {
                let label = format!("greencam-compositor-ts-readback-{i}");
                device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some(&label),
                    size: u64::from(query_count) * 8,
                    usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                })
            });
            let span_slots = (query_count / 2) as usize;
            TimestampState {
                query_set,
                staging,
                query_count,
                readback,
                map_signals: std::array::from_fn(|_| Arc::new(AtomicU8::new(MAP_PENDING))),
                phases: std::array::from_fn(|_| TsSlotPhase::Unmapped),
                slots: std::array::from_fn(|_| TimestampSlotData {
                    spans: RefCell::new(vec![
                        PassSpan {
                            instance_id: None,
                            start_q: 0,
                            end_q: 0,
                        };
                        span_slots
                    ]),
                    spans_written: 0,
                    queries_written: 0,
                    frame_seq: 0,
                }),
                next_frame_seq: 0,
                last_attributed_seq: 0,
                last: FrameGpuTimings {
                    layers: Vec::with_capacity(span_slots),
                    unattributed_ns: 0,
                },
                last_valid: false,
            }
        });

        Ok(Self {
            matte,
            device,
            queue,
            limits,
            cache: PipelineCache::new(limits),
            counters: RenderCounters::default(),
            timing: StageTimingRing::new(),
            linear_sampler,
            blit_module,
            cutout_module,
            filter_module,
            overlay_module,
            blit_bgl,
            cutout_bgl,
            filter_bgl,
            filter_plugin_bgl,
            interactive_blend_bgl,
            overlay_bgl,
            blit_layout,
            cutout_layout,
            filter_layout,
            overlay_layout,
            targets,
            target_dims: (init_w, init_h),
            scratch_half,
            scratch_quarter,
            camera_view: None,
            blit_bind_group: None,
            cutout_bind_groups: None,
            filter_bind_groups: None,
            blur_bind_groups: None,
            layer_uniform_ring,
            blur_uniform_ring,
            ring_stride,
            aspect_uniform,
            instance_buffers,
            overlay_assets: Vec::new(),
            plugins: Vec::new(),
            timestamps,
        })
    }
}

/// One ping-pong target: plain `Rgba8Unorm` view + `Rgba8UnormSrgb` view of the
/// same bytes (AM-33 overlay blending contract). `COPY_SRC` keeps the target
/// readable by downstream sinks and headless pixel probes; `COPY_DST` completes
/// the full-resolution pair's usage contract (spec §5.3). The scaled scratch
/// pair deliberately keeps the minimal `RENDER_ATTACHMENT | TEXTURE_BINDING`
/// set — it is never a copy destination.
fn allocate_target(device: &wgpu::Device, width: u32, height: u32) -> PingPongTarget {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("greencam-compositor-target"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::COPY_DST,
        view_formats: &[wgpu::TextureFormat::Rgba8UnormSrgb],
        texture_binding_view_dimension: None,
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let srgb_view = texture.create_view(&wgpu::TextureViewDescriptor {
        format: Some(wgpu::TextureFormat::Rgba8UnormSrgb),
        dimension: Some(wgpu::TextureViewDimension::D2),
        ..Default::default()
    });
    PingPongTarget {
        texture,
        view,
        srgb_view,
    }
}

fn pipeline_layout(
    device: &wgpu::Device,
    label: &str,
    bgl: &wgpu::BindGroupLayout,
) -> wgpu::PipelineLayout {
    device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(label),
        bind_group_layouts: &[Some(bgl)],
        immediate_size: 0,
    })
}

fn uniform_entry(
    binding: u32,
    min_binding_size: Option<std::num::NonZeroU64>,
    has_dynamic_offset: bool,
) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset,
            min_binding_size,
        },
        count: None,
    }
}

fn texture_entry(
    binding: u32,
    view_dimension: wgpu::TextureViewDimension,
) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension,
            multisampled: false,
        },
        count: None,
    }
}

fn sampler_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
        count: None,
    }
}

/// One Tier-1 filter plugin bind group (spec §5.6B): the plugin's own uniform
/// ring at offset 0 sized one `MAX_UNIFORM_BYTES` slot (the pass adds the
/// position-based dynamic offset), then `src_tex` (the ping-pong source for
/// this state), `cam_tex`, `mask_tex`, `linear_sampler` — the binding order of
/// the shared `filter_plugin_bgl`. A free function (not a `&self` method) so
/// `sync_pipelines` can build the pairs while mutably walking `self.plugins`.
#[allow(clippy::too_many_arguments)]
fn filter_plugin_bg(
    device: &wgpu::Device,
    bgl: &wgpu::BindGroupLayout,
    ring: &wgpu::Buffer,
    src_view: &wgpu::TextureView,
    cam_view: &wgpu::TextureView,
    mask_view: &wgpu::TextureView,
    sampler: &wgpu::Sampler,
    label: &str,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some(label),
        layout: bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: ring,
                    offset: 0,
                    size: std::num::NonZeroU64::new(MAX_UNIFORM_BYTES as u64),
                }),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(src_view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::TextureView(cam_view),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::TextureView(mask_view),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    })
}

/// One Tier-2 interactive blend bind group (M7 spec §6.4): the plugin's own
/// uniform ring at offset 0 sized one `MAX_UNIFORM_BYTES` slot (dynamic
/// offset), then `cam_tex`, `mask_tex`, `linear_sampler` — binding order of
/// the shared `interactive_blend_bgl`.
fn interactive_blend_plugin_bg(
    device: &wgpu::Device,
    bgl: &wgpu::BindGroupLayout,
    ring: &wgpu::Buffer,
    cam_view: &wgpu::TextureView,
    mask_view: &wgpu::TextureView,
    sampler: &wgpu::Sampler,
    label: &str,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some(label),
        layout: bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: ring,
                    offset: 0,
                    size: std::num::NonZeroU64::new(MAX_UNIFORM_BYTES as u64),
                }),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(cam_view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::TextureView(mask_view),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    })
}

/// Everything [`LayerCompositor::warm`] needs to compile one cached pipeline.
/// Built from cloned handles at sync time so the `&mut self` borrow of
/// [`Self::warm`] never conflicts with the field borrows.
struct PipelineSpec<'a> {
    layout: &'a wgpu::PipelineLayout,
    module: &'a wgpu::ShaderModule,
    vertex_entry: &'static str,
    buffers: &'a [Option<wgpu::VertexBufferLayout<'a>>],
    fragment_entry: &'static str,
    blend: Option<wgpu::BlendState>,
    /// Color-target format the pass attaches. Built-in passes attach the plain
    /// `Rgba8Unorm` view (AM-33 manual sRGB round-trip); overlay batches attach
    /// the `Rgba8UnormSrgb` view so hardware blends in linear space and
    /// re-encodes on write — wgpu requires the pipeline format to match the
    /// attachment, so overlay pipelines target `Rgba8UnormSrgb`.
    target_format: wgpu::TextureFormat,
}

/// Shader ids for the three `overlay_batch` blend pipelines (blend mode is
/// pipeline state, so one module + three pipelines, AM-28).
fn overlay_shader_id(blend: BlendMode) -> u64 {
    match blend {
        BlendMode::SrcOver => SHADER_OVERLAY_SRC_OVER,
        BlendMode::Additive => SHADER_OVERLAY_ADDITIVE,
        BlendMode::Replace => SHADER_OVERLAY_REPLACE,
    }
}

/// The `Background` blur radius in quarter-scratch texels (AM-28, design §4):
/// the layer's `radius` param is an output-pixel-equivalent, scaled to the
/// 0.25× chain and clamped to the shader's `MAX_TAPS_PER_SIDE` (16), matching
/// the matte's CPU-side radius clamp. Returns `None` when the layer declares
/// no positive radius — a bare `Background` stays a zero-pass no-op.
/// `pub(crate)` so the engine's structural sync key derives the same
/// `needs_blur` bit the blur prewarm keys on (finding 27).
pub(crate) fn background_blur_radius(layer: &LayerInstance) -> Option<u32> {
    let value = layer.params.iter().find_map(|(name, value)| {
        (name == "radius")
            .then_some(value)
            .and_then(|value| match value {
                ParamValue::Slider(value) => Some(*value),
                _ => None,
            })
    })?;
    // NaN-safe: rejects NaN, zero, and negatives alike.
    if value.is_nan() || value <= 0.0 {
        return None;
    }
    let texels = (value * 0.25).round().max(1.0) as u32;
    Some(texels.min(16))
}

/// The single [`PipelineCacheKey`] for the `fs_blur` pipeline: the entry point
/// is resolution- and scope-agnostic (the resample passes run `radius = 0`,
/// the blur passes read only `radius`/`dir`/`texel_step`), so every blur-chain
/// and scaled-filter upsample pass shares one cache entry per preset.
fn blur_cache_key(config: &PipelineConfig) -> PipelineCacheKey {
    PipelineCacheKey {
        shader_id: SHADER_BLUR,
        matte_band: MatteEdgeBand::None,
        src_format: wgpu::TextureFormat::Rgba8Unorm,
        dst_format: wgpu::TextureFormat::Rgba8Unorm,
        blend: BlendMode::SrcOver,
        scale: PassScale::Full,
        scope: LayerScope::All,
        preset: config.output_preset,
    }
}

impl<'m> LayerCompositor<'m> {
    /// Current render counters (CH-10 / AM-27 / AM-28 / AM-32 observability).
    pub fn counters(&self) -> &RenderCounters {
        &self.counters
    }

    /// CPU wall-clock composite-timing ring (spec §5.7 step 5 fallback). Holds
    /// samples only when the adapter lacks `TIMESTAMP_QUERY`; drain into a
    /// `StageHistogram` at `StageId::Composite` from the consumer thread. The
    /// ring itself is reused for the compositor's whole lifetime.
    pub fn timing_ring(&self) -> &StageTimingRing {
        &self.timing
    }

    /// The most recent completed frame's per-layer GPU timings (Task 3b,
    /// spec §6.2 item 3). `None` when the adapter lacks `TIMESTAMP_QUERY`
    /// (the CPU wall-clock fallback applies — OPEN-UI-10), or when no readback
    /// has completed yet.
    #[must_use]
    pub fn last_layer_timings(&self) -> Option<&FrameGpuTimings> {
        self.timestamps
            .as_ref()
            .filter(|ts| ts.last_valid)
            .map(|ts| &ts.last)
    }

    /// Non-blocking timestamp readback pump (Task 3b, spec §6.2 item 3):
    /// arms the map for submitted copies, strict-polls (`PollType::Poll` —
    /// never blocks), attributes completed frames into
    /// [`Self::last_layer_timings`], and unmaps. Render-Thread exclusive
    /// (`unmap`); no `BufferView` survives the call (the scoped view drops
    /// before `unmap`, mirroring `output/ring.rs`).
    ///
    /// Diagnostics are best-effort but never wedge (finding 31): a slot whose
    /// map is still in flight stays busy (the next frame may skip attribution
    /// when both slots are busy); a FAILED map recycles the slot to `Unmapped`
    /// (attribution drops for that frame — better than the pre-fix permanent
    /// pending wedge); a stale completion (older `frame_seq` than the last
    /// attributed) is dropped without overwriting newer timings. The frame
    /// loop never waits.
    pub fn poll_timestamp_readback(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        let Some(ts) = self.timestamps.as_mut() else {
            return;
        };
        let period = queue.get_timestamp_period();

        // 0 — GPU-1: fence each `Recorded` slot on the work submitted so far
        // (its frame's command buffer). The resolve waits for this signal:
        // Metal writes end-of-fragment samples only when the pass finishes.
        for slot in 0..TIMESTAMP_READBACK_SLOTS {
            if matches!(ts.phases[slot], TsSlotPhase::Recorded) {
                ts.map_signals[slot].store(MAP_PENDING, Ordering::Release);
                let signal_cb = Arc::clone(&ts.map_signals[slot]);
                queue.on_submitted_work_done(move || {
                    signal_cb.store(MAP_OK, Ordering::Release);
                });
                ts.phases[slot] = TsSlotPhase::Fenced;
            }
        }

        // 1 — arm the read map for submitted copies: the tri-state signal
        // resets to `MAP_PENDING` first (a stale completion must never outrank
        // this copy) and the callback captures only an `Arc` clone (wgpu still
        // boxes the callback internally, as for the step-0 fence).
        for slot in 0..TIMESTAMP_READBACK_SLOTS {
            if matches!(ts.phases[slot], TsSlotPhase::CopyPending) {
                ts.map_signals[slot].store(MAP_PENDING, Ordering::Release);
                let signal_cb = Arc::clone(&ts.map_signals[slot]);
                ts.readback[slot]
                    .slice(..)
                    .map_async(wgpu::MapMode::Read, move |res| {
                        signal_cb.store(
                            if res.is_ok() { MAP_OK } else { MAP_ERR },
                            Ordering::Release,
                        );
                    });
                ts.phases[slot] = TsSlotPhase::MapPending;
            }
        }

        let _ = device.poll(wgpu::PollType::Poll);

        // 2 — attribute completed frames (latest-frame-wins via `frame_seq`)
        // and recycle every slot, failed or stale included (finding 31).
        for slot in 0..TIMESTAMP_READBACK_SLOTS {
            if !matches!(ts.phases[slot], TsSlotPhase::MapPending) {
                continue;
            }
            match ts.map_signals[slot].load(Ordering::Acquire) {
                MAP_PENDING => continue, // still in flight: the strict poll did not complete it
                MAP_ERR => {
                    // Map failed (device-loss territory): recycle instead of
                    // wedging — attribution drops for this frame; a rebuild
                    // replaces the whole state. The buffer was never mapped,
                    // so no `unmap`.
                    ts.phases[slot] = TsSlotPhase::Unmapped;
                    continue;
                }
                _ => {} // MAP_OK
            }
            let data = &ts.slots[slot];
            if data.frame_seq <= ts.last_attributed_seq {
                // Finding 31: an OLDER frame's completion arrived after a
                // newer frame was already attributed — drop its timings
                // (`last` keeps the newer sample) and recycle. The buffer IS
                // mapped (MAP_OK), so `unmap` before releasing the slot.
                ts.readback[slot].unmap();
                ts.phases[slot] = TsSlotPhase::Unmapped;
                continue;
            }
            let Ok(view) = ts.readback[slot].slice(..).get_mapped_range() else {
                // Unreachable while `MAP_OK` (the buffer is mapped): recycle
                // defensively instead of wedging.
                ts.phases[slot] = TsSlotPhase::Unmapped;
                continue;
            };
            // Scoped `RefCell` borrow: attribution is a pure read of the
            // span table and never re-enters a span write, so the borrow
            // cannot conflict (frame loop is single-threaded).
            let spans = data.spans.borrow();
            attribute_spans(
                |q| {
                    let off = usize::try_from(q).ok()?.checked_mul(8)?;
                    let end = off.checked_add(8)?;
                    if end > view.len() {
                        return None;
                    }
                    let mut bytes = [0u8; 8];
                    bytes.copy_from_slice(&view[off..end]);
                    Some(u64::from_le_bytes(bytes))
                },
                &spans[..data.spans_written as usize],
                period,
                &mut ts.last,
            );
            drop(spans);
            drop(view);
            ts.last_attributed_seq = data.frame_seq;
            ts.last_valid = true;
            ts.readback[slot].unmap();
            ts.phases[slot] = TsSlotPhase::Unmapped;
        }
    }

    /// Resolves every `Fenced` slot whose frame completed, then picks this frame's
    /// timestamp readback slot (Task 3b): the first unmapped slot of the
    /// 2-slot ring. `None` when both slots are in flight — the frame writes
    /// no queries (attribution drops, the frame never blocks). Called once
    /// per `encode_frame` ([`frame_loop`]); no GPU construction, no
    /// allocation.
    ///
    /// GPU-1: the resolve runs only after the slot's frame completed on the
    /// GPU (`Fenced` + signal `MAP_OK`). On Metal (Apple M4 Max, wgpu 31) a
    /// resolve encoded before that — in the same command buffer, or in the
    /// next one while the earlier frame is still executing — read the
    /// end-of-fragment sample before the GPU wrote it: the end tick held an
    /// older frame's value (0 on the first frame), so most frames
    /// attributed 0 ns.
    fn begin_timestamp_frame(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        state: &mut frame_loop::FrameState,
    ) {
        let Some(ts) = self.timestamps.as_mut() else {
            return;
        };
        for slot in 0..TIMESTAMP_READBACK_SLOTS {
            if !matches!(ts.phases[slot], TsSlotPhase::Fenced)
                || ts.map_signals[slot].load(Ordering::Acquire) != MAP_OK
            {
                continue;
            }
            let base = slot as u32 * ts.query_count;
            let n = ts.slots[slot].queries_written;
            encoder.resolve_query_set(&ts.query_set, base..base + n, &ts.staging, 0);
            encoder.copy_buffer_to_buffer(&ts.staging, 0, &ts.readback[slot], 0, u64::from(n) * 8);
            ts.phases[slot] = TsSlotPhase::CopyPending;
        }
        if let Some(slot) = ts
            .phases
            .iter()
            .position(|phase| matches!(phase, TsSlotPhase::Unmapped))
        {
            // Finding 31: monotonic frame stamp — attribution compares it
            // against `last_attributed_seq` so an older completion can never
            // overwrite a newer frame's timings (latest-frame-wins).
            ts.next_frame_seq = ts.next_frame_seq.wrapping_add(1);
            ts.slots[slot].frame_seq = ts.next_frame_seq;
            state.ts_slot = Some(slot);
            state.spans_written = 0;
        }
    }

    /// Closes one timestamped single-instance pass: records its span (query
    /// pair + optional `instance_id`) into this frame's slot table and
    /// advances the query index. `None` accrues to `unattributed_ns` at
    /// attribution (base blit / `MatteEdge`). Called from [`frame_loop`] only
    /// when the pass carried timestamp writes. `&self`-only: the span table is
    /// a `RefCell`, so the pass encoders (which hold cache/bind-group borrows
    /// across the call) keep a shared borrow.
    fn end_timestamped_pass(&self, state: &mut frame_loop::FrameState, instance_id: Option<u64>) {
        self.push_pass_span(state, instance_id);
        state.query_idx += 2;
    }

    /// Closes one batched `Overlay` pass: records one span per batched
    /// `instance_id` — all sharing the pass's query pair, so attribution
    /// splits the measured duration evenly across the batch (spec §6.2
    /// item 3). Called from [`frame_loop`] only when the pass carried
    /// timestamp writes.
    fn record_batch_pass_spans(
        &self,
        state: &mut frame_loop::FrameState,
        layers: &[LayerInstance],
    ) {
        for layer in layers {
            self.push_pass_span(state, Some(layer.instance_id));
        }
        state.query_idx += 2;
    }

    /// Writes one span into this frame's slot table. Stack-only bookkeeping:
    /// the table was pre-sized `(query_count / 2)` at build, so a stack that
    /// would overflow it drops the tail spans (diagnostics are
    /// best-effort); no allocation, no GPU construction. The `RefCell` borrow
    /// is strictly scoped: the frame loop is single-threaded and never
    /// re-enters a span write while this borrow lives, so it can never panic.
    fn push_pass_span(&self, state: &mut frame_loop::FrameState, instance_id: Option<u64>) {
        let Some(slot) = state.ts_slot else {
            return;
        };
        let Some(ts) = self.timestamps.as_ref() else {
            return;
        };
        let idx = state.spans_written as usize;
        let mut spans = ts.slots[slot].spans.borrow_mut();
        if idx < spans.len() {
            let start_q = state.query_idx;
            spans[idx] = PassSpan {
                instance_id,
                start_q,
                end_q: start_q + 1,
            };
            state.spans_written += 1;
        }
    }

    /// CH-10 pipeline-cache churn snapshot.
    pub fn cache_stats(&self) -> PipelineCacheStats {
        self.cache.stats()
    }

    /// The preview view for `slot` (spec §6.2 item 2): `CameraBase` is the
    /// camera-bound view built by the last [`Self::sync_pipelines`] (hence
    /// `None` before the first sync), `TargetA`/`TargetB` are the ping-pong
    /// target views that exist from construction. `&self` only — the UI
    /// presenter reads it between frames without blocking the render loop.
    pub fn preview_view(&self, slot: PreviewSlot) -> Option<&wgpu::TextureView> {
        match slot {
            PreviewSlot::CameraBase => self.camera_view.as_ref(),
            PreviewSlot::TargetA => Some(&self.targets[0].view),
            PreviewSlot::TargetB => Some(&self.targets[1].view),
        }
    }

    /// The matte pipeline this compositor drives (borrowed or owned — the
    /// engine reaches it through here after `upload_matte_mask`-style calls).
    pub fn matte(&self) -> &MattePipeline {
        self.matte.get()
    }

    /// Mutable access to the owned matte pipeline (returns `None` when the
    /// compositor borrows an external matte via [`Self::new`]).
    pub fn matte_mut(&mut self) -> Option<&mut MattePipeline> {
        self.matte.get_mut()
    }

    /// Off-hot-path reconciliation (spec §5.7, AM-30): recreate the ping-pong
    /// targets when the output preset changed, rebuild the camera-bound and
    /// ping-pong-bound bind groups, push `config.matte_edge` into the matte
    /// pipeline, and warm every pipeline the frame may need into the
    /// [`PipelineCache`] keyed by shader state — never by list position, so
    /// reordering the layer stack is all cache hits and zero pipelines.
    pub fn sync_pipelines(&mut self, camera_base: &wgpu::Texture, config: &PipelineConfig) {
        let (pw, ph) = config.output_preset.dimensions();
        if self.target_dims != (pw, ph) {
            self.target_dims = (pw, ph);
            self.targets = [
                allocate_target(&self.device, pw, ph),
                allocate_target(&self.device, pw, ph),
            ];
            self.scratch_half = allocate_scratch(
                &self.device,
                (pw / 2).max(1),
                (ph / 2).max(1),
                "greencam-compositor-scratch-half",
            );
            self.scratch_quarter = allocate_scratch(
                &self.device,
                (pw / 4).max(1),
                (ph / 4).max(1),
                "greencam-compositor-scratch-quarter",
            );
        }

        // The config owns the matte edge: push it off the hot path so
        // `MattePipeline::apply` and our pre-built mask bindings agree on the
        // band (raw view when `None`, feathered otherwise).
        self.matte
            .get()
            .set_matte_edge(&self.queue, config.matte_edge, ph);
        let mask_view = self.matte.get().output_mask_view();

        // Camera view + blit bind group (the camera texture may have changed).
        let cam_view = camera_base.create_view(&wgpu::TextureViewDescriptor::default());
        self.blit_bind_group = Some(self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("greencam-compositor-blit-bg"),
            layout: &self.blit_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &self.aspect_uniform,
                        offset: 0,
                        size: std::num::NonZeroU64::new(16),
                    }),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&cam_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.linear_sampler),
                },
            ],
        }));

        // Cutout/filter bind groups for BOTH ping-pong source states (the pass
        // binds `bg_tex` = the active source; the target is a pass attachment,
        // never in the bind group).
        let cutout_a = self.built_in_bg(
            &self.cutout_bgl,
            &self.layer_uniform_ring,
            &self.targets[0].view,
            &cam_view,
            mask_view,
            "greencam-compositor-cutout-bg-a",
        );
        let cutout_b = self.built_in_bg(
            &self.cutout_bgl,
            &self.layer_uniform_ring,
            &self.targets[1].view,
            &cam_view,
            mask_view,
            "greencam-compositor-cutout-bg-b",
        );
        let filter_a = self.built_in_bg(
            &self.filter_bgl,
            &self.layer_uniform_ring,
            &self.targets[0].view,
            &cam_view,
            mask_view,
            "greencam-compositor-filter-bg-a",
        );
        let filter_b = self.built_in_bg(
            &self.filter_bgl,
            &self.layer_uniform_ring,
            &self.targets[1].view,
            &cam_view,
            mask_view,
            "greencam-compositor-filter-bg-b",
        );
        self.cutout_bind_groups = Some([cutout_a, cutout_b]);
        self.filter_bind_groups = Some([filter_a, filter_b]);

        // Tier-1 filter and Tier-2 interactive plugin bind groups (spec §5.6B,
        // M7 spec §6.4): rebuilt with the targets, camera view, and mask view
        // on every sync. Legacy M2 `PluginShaderDesc` entries carry
        // `bind_group: Some(_)` and keep their single uniform bind group.
        for entry in self.plugins.iter_mut() {
            match entry.kind {
                PluginShaderKind::Filter => {
                    entry.filter_bind_groups = Some([
                        filter_plugin_bg(
                            &self.device,
                            &self.filter_plugin_bgl,
                            &entry.uniform_ring,
                            &self.targets[0].view,
                            &cam_view,
                            mask_view,
                            &self.linear_sampler,
                            "greencam-compositor-filter-plugin-bg-a",
                        ),
                        filter_plugin_bg(
                            &self.device,
                            &self.filter_plugin_bgl,
                            &entry.uniform_ring,
                            &self.targets[1].view,
                            &cam_view,
                            mask_view,
                            &self.linear_sampler,
                            "greencam-compositor-filter-plugin-bg-b",
                        ),
                    ]);
                }
                PluginShaderKind::Interactive => {
                    if entry.bind_group.is_some() {
                        continue;
                    }
                    match entry.blend {
                        BlendMode::Additive | BlendMode::SrcOver => {
                            entry.interactive_blend_bg = Some(interactive_blend_plugin_bg(
                                &self.device,
                                &self.interactive_blend_bgl,
                                &entry.uniform_ring,
                                &cam_view,
                                mask_view,
                                &self.linear_sampler,
                                "greencam-compositor-interactive-blend-bg",
                            ));
                        }
                        BlendMode::Replace => {
                            entry.filter_bind_groups = Some([
                                filter_plugin_bg(
                                    &self.device,
                                    &self.filter_plugin_bgl,
                                    &entry.uniform_ring,
                                    &self.targets[0].view,
                                    &cam_view,
                                    mask_view,
                                    &self.linear_sampler,
                                    "greencam-compositor-interactive-replace-bg-a",
                                ),
                                filter_plugin_bg(
                                    &self.device,
                                    &self.filter_plugin_bgl,
                                    &entry.uniform_ring,
                                    &self.targets[1].view,
                                    &cam_view,
                                    mask_view,
                                    &self.linear_sampler,
                                    "greencam-compositor-interactive-replace-bg-b",
                                ),
                            ]);
                        }
                    }
                }
            }
        }

        // Blur-chain / scaled-filter bind groups (AM-28): same binding shape as
        // the built-in passes, but over the dedicated `blur_uniform_ring` and
        // the scratch sources. Rebuilt with the targets on every preset change.
        let blur_down = [
            self.built_in_bg(
                &self.filter_bgl,
                &self.blur_uniform_ring,
                &self.targets[0].view,
                &cam_view,
                mask_view,
                "greencam-compositor-blur-down-a",
            ),
            self.built_in_bg(
                &self.filter_bgl,
                &self.blur_uniform_ring,
                &self.targets[1].view,
                &cam_view,
                mask_view,
                "greencam-compositor-blur-down-b",
            ),
        ];
        let quarter_a = self.built_in_bg(
            &self.filter_bgl,
            &self.blur_uniform_ring,
            &self.scratch_quarter.view_a,
            &cam_view,
            mask_view,
            "greencam-compositor-blur-quarter-a",
        );
        let quarter_b = self.built_in_bg(
            &self.filter_bgl,
            &self.blur_uniform_ring,
            &self.scratch_quarter.view_b,
            &cam_view,
            mask_view,
            "greencam-compositor-blur-quarter-b",
        );
        let half_a = self.built_in_bg(
            &self.filter_bgl,
            &self.blur_uniform_ring,
            &self.scratch_half.view_a,
            &cam_view,
            mask_view,
            "greencam-compositor-blur-half-a",
        );
        self.blur_bind_groups = Some(BlurBindGroups {
            down: blur_down,
            quarter_a,
            quarter_b,
            half_a,
        });
        self.camera_view = Some(cam_view);

        self.warm_blit(config);
        for layer in &config.layers {
            if !layer.enabled {
                continue;
            }
            match layer.kind {
                LayerKind::Filter => {
                    // External Tier-1 filter plugins (spec §5.6B) build their
                    // pipeline at registration, never in the cache; only
                    // built-in filters warm `filter_builtin` here. Scaled
                    // filters of either kind add the identity-upsample blur
                    // pass (`fs_blur`, radius 0).
                    if layer.plugin_id.is_empty() {
                        self.warm_filter(layer, config);
                    }
                    if layer.scale != PassScale::Full {
                        self.warm_blur(config);
                    }
                }
                LayerKind::PersonCutout => self.warm_cutout(layer, config),
                LayerKind::Overlay => self.warm_overlay(layer, config),
                // A `Background` layer with a positive `radius` runs the
                // quarter-res blur chain (all `fs_blur` passes); a bare
                // Background stays a zero-pass no-op and warms nothing.
                // Interactive pipelines are built at plugin registration.
                LayerKind::Background => {
                    if background_blur_radius(layer).is_some() {
                        self.warm_blur(config);
                    }
                }
                LayerKind::Interactive => {}
            }
        }
    }

    /// The shared cutout/filter/blur bind group: dynamic uniform-ring slot 0
    /// (the caller picks which ring), `bg_tex`, `cam_tex`, `mask_tex`,
    /// `linear_sampler` (binding order per `person_cutout.wgsl` /
    /// `filter_builtin.wgsl`).
    fn built_in_bg(
        &self,
        layout: &wgpu::BindGroupLayout,
        ring: &wgpu::Buffer,
        bg_view: &wgpu::TextureView,
        cam_view: &wgpu::TextureView,
        mask_view: &wgpu::TextureView,
        label: &str,
    ) -> wgpu::BindGroup {
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(label),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: ring,
                        offset: 0,
                        size: std::num::NonZeroU64::new(self.ring_stride),
                    }),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(bg_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(cam_view),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(mask_view),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::Sampler(&self.linear_sampler),
                },
            ],
        })
    }

    /// One cache-warm cycle: `record_lookup` pairs with the `get`, a miss
    /// counts toward `RenderCounters::pipeline_cache_misses`, then the pipeline
    /// is created once and inserted (never mid-frame, AM-30 / CH-10).
    fn warm(&mut self, key: PipelineCacheKey, spec: PipelineSpec<'_>) {
        if self.cache.get(&key).is_some() {
            self.cache.record_lookup(true);
            return;
        }
        self.cache.record_lookup(false);
        self.counters.pipeline_cache_misses += 1;
        let pipeline = self
            .device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("greencam-compositor-pipeline"),
                layout: Some(spec.layout),
                vertex: wgpu::VertexState {
                    module: spec.module,
                    entry_point: Some(spec.vertex_entry),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: spec.buffers,
                },
                fragment: Some(wgpu::FragmentState {
                    module: spec.module,
                    entry_point: Some(spec.fragment_entry),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: spec.target_format,
                        blend: spec.blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    ..Default::default()
                },
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            });
        self.cache.insert(key, pipeline);
    }

    fn warm_blit(&mut self, config: &PipelineConfig) {
        let layout = self.blit_layout.clone();
        let module = self.blit_module.clone();
        let key = PipelineCacheKey {
            shader_id: SHADER_BLIT,
            matte_band: MatteEdgeBand::None,
            src_format: wgpu::TextureFormat::Rgba8Unorm,
            dst_format: wgpu::TextureFormat::Rgba8Unorm,
            blend: BlendMode::SrcOver,
            scale: PassScale::Full,
            scope: LayerScope::All,
            preset: config.output_preset,
        };
        self.warm(
            key,
            PipelineSpec {
                layout: &layout,
                module: &module,
                vertex_entry: "vs_main",
                buffers: &[],
                fragment_entry: "fs_main",
                blend: None,
                target_format: wgpu::TextureFormat::Rgba8Unorm,
            },
        );
    }

    fn warm_filter(&mut self, layer: &LayerInstance, config: &PipelineConfig) {
        let layout = self.filter_layout.clone();
        let module = self.filter_module.clone();
        let key = PipelineCacheKey {
            shader_id: SHADER_FILTER,
            matte_band: config.matte_edge.band(),
            src_format: wgpu::TextureFormat::Rgba8Unorm,
            dst_format: wgpu::TextureFormat::Rgba8Unorm,
            blend: BlendMode::SrcOver,
            scale: layer.scale,
            scope: layer.scope,
            preset: config.output_preset,
        };
        self.warm(
            key,
            PipelineSpec {
                layout: &layout,
                module: &module,
                vertex_entry: "vs_main",
                buffers: &[],
                fragment_entry: "fs_main",
                blend: None,
                target_format: wgpu::TextureFormat::Rgba8Unorm,
            },
        );
    }

    /// Warms the `fs_blur` pipeline (AM-28 blur chain / scaled-filter
    /// upsample): one entry point, one cache key per preset, shared by every
    /// blur-chain pass and every scaled filter's upsample pass.
    fn warm_blur(&mut self, config: &PipelineConfig) {
        let layout = self.filter_layout.clone();
        let module = self.filter_module.clone();
        let key = blur_cache_key(config);
        self.warm(
            key,
            PipelineSpec {
                layout: &layout,
                module: &module,
                vertex_entry: "vs_main",
                buffers: &[],
                fragment_entry: "fs_blur",
                blend: None,
                target_format: wgpu::TextureFormat::Rgba8Unorm,
            },
        );
    }

    fn warm_cutout(&mut self, layer: &LayerInstance, config: &PipelineConfig) {
        let layout = self.cutout_layout.clone();
        let module = self.cutout_module.clone();
        let key = PipelineCacheKey {
            shader_id: SHADER_CUTOUT,
            matte_band: config.matte_edge.band(),
            src_format: wgpu::TextureFormat::Rgba8Unorm,
            dst_format: wgpu::TextureFormat::Rgba8Unorm,
            blend: BlendMode::SrcOver,
            scale: layer.scale,
            scope: LayerScope::All,
            preset: config.output_preset,
        };
        self.warm(
            key,
            PipelineSpec {
                layout: &layout,
                module: &module,
                vertex_entry: "vs_main",
                buffers: &[],
                fragment_entry: "fs_main",
                blend: None,
                target_format: wgpu::TextureFormat::Rgba8Unorm,
            },
        );
    }

    fn warm_overlay(&mut self, layer: &LayerInstance, config: &PipelineConfig) {
        let layout = self.overlay_layout.clone();
        let module = self.overlay_module.clone();
        let blend = match layer.blend {
            BlendMode::SrcOver => Some(wgpu::BlendState {
                color: wgpu::BlendComponent::OVER,
                alpha: wgpu::BlendComponent::OVER,
            }),
            BlendMode::Additive => Some(wgpu::BlendState {
                color: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::One,
                    dst_factor: wgpu::BlendFactor::One,
                    operation: wgpu::BlendOperation::Add,
                },
                alpha: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::One,
                    dst_factor: wgpu::BlendFactor::One,
                    operation: wgpu::BlendOperation::Add,
                },
            }),
            BlendMode::Replace => None,
        };
        let key = PipelineCacheKey {
            shader_id: overlay_shader_id(layer.blend),
            matte_band: MatteEdgeBand::None,
            src_format: wgpu::TextureFormat::Rgba8Unorm,
            dst_format: wgpu::TextureFormat::Rgba8Unorm,
            blend: layer.blend,
            scale: PassScale::Full,
            scope: LayerScope::All,
            preset: config.output_preset,
        };
        self.warm(
            key,
            PipelineSpec {
                layout: &layout,
                module: &module,
                vertex_entry: "vs_main",
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: OVERLAY_INSTANCE_STRIDE,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &[
                        wgpu::VertexAttribute {
                            format: wgpu::VertexFormat::Float32x4,
                            offset: 0,
                            shader_location: 0,
                        },
                        wgpu::VertexAttribute {
                            format: wgpu::VertexFormat::Float32x4,
                            offset: 16,
                            shader_location: 1,
                        },
                        wgpu::VertexAttribute {
                            format: wgpu::VertexFormat::Float32,
                            offset: 32,
                            shader_location: 2,
                        },
                        wgpu::VertexAttribute {
                            format: wgpu::VertexFormat::Uint32,
                            offset: 36,
                            shader_location: 3,
                        },
                    ],
                })],
                fragment_entry: "fs_main",
                blend,
                // AM-33: the batch pass attaches the target's `Rgba8UnormSrgb`
                // view, so the pipeline must target the same format (wgpu
                // validates attachment formats against the pipeline).
                target_format: wgpu::TextureFormat::Rgba8UnormSrgb,
            },
        );
    }
}

impl<'m> LayerCompositor<'m> {
    /// Register one overlay asset (PNG / GIF slice array) and return its slot.
    /// Reuses tombstoned slots first so eviction never shifts live indices.
    /// The `D2Array` view + `linear_sampler` bind group is built once here;
    /// every batch drawing the asset reuses it (AM-28). Single-layer PNGs must
    /// be viewed as `D2Array` per `overlay_batch.wgsl`.
    pub fn register_overlay_asset(&mut self, view: &wgpu::TextureView) -> u32 {
        let bind_group = self.create_overlay_bind_group(view);
        if let Some(slot) = self.overlay_assets.iter().position(Option::is_none) {
            self.overlay_assets[slot] = Some(OverlayAsset { bind_group });
            return slot as u32;
        }
        self.overlay_assets.push(Some(OverlayAsset { bind_group }));
        (self.overlay_assets.len() - 1) as u32
    }

    /// Re-registers an overlay asset at an exact slot index (extending with
    /// `None` tombstones if needed) so surviving slot indices remain stable
    /// across TDR rebuilds.
    pub(crate) fn register_overlay_asset_at(&mut self, slot: usize, view: &wgpu::TextureView) {
        let bind_group = self.create_overlay_bind_group(view);
        if slot >= self.overlay_assets.len() {
            self.overlay_assets.resize_with(slot + 1, || None);
        }
        self.overlay_assets[slot] = Some(OverlayAsset { bind_group });
    }

    /// Clears the overlay asset at `slot` (leaving a tombstone so surviving
    /// `u32` slot indices never shift). Returns `true` if a live asset was
    /// removed.
    pub fn evict_overlay_asset_slot(&mut self, slot: u32) -> bool {
        let Some(entry) = self.overlay_assets.get_mut(slot as usize) else {
            return false;
        };
        entry.take().is_some()
    }

    fn create_overlay_bind_group(&self, view: &wgpu::TextureView) -> wgpu::BindGroup {
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("greencam-compositor-overlay-bg"),
            layout: &self.overlay_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.linear_sampler),
                },
            ],
        })
    }

    /// Removes a registered third-party plugin shader off the hot path
    /// (dropping its pipeline, uniform ring, and bind groups). Returns `true`
    /// if an entry matched `plugin_id`.
    pub fn unregister_plugin_shader(&mut self, plugin_id: &str) -> bool {
        let before = self.plugins.len();
        self.plugins.retain(|entry| entry.plugin_id != plugin_id);
        self.plugins.len() != before
    }

    /// Register one third-party plugin shader (spec §5.2, §5.8): the WGSL must
    /// pass the house lint ([`crate::lint::validate_plugin_wgsl`]) and declare
    /// the named entry points; the pipeline, its `max_layers` ×
    /// `MAX_UNIFORM_BYTES` dynamic-offset uniform ring, and the ring's bind
    /// group are all built here, never in the frame loop.
    pub fn register_plugin_shader(
        &mut self,
        desc: PluginShaderDesc<'_>,
    ) -> Result<(), CompositorError> {
        // Duplicate registration is rejected before the cap (same scan as
        // [`Self::register_filter_plugin_shader`]): a second entry under one
        // id — same or other kind — would make plugin lookup dispatch the
        // wrong pipeline, and a re-register is a contract error, not a cap
        // overflow.
        if self
            .plugins
            .iter()
            .any(|entry| entry.plugin_id == desc.plugin_id)
        {
            return Err(CompositorError::ShaderRejected(Cow::Borrowed(
                "duplicate plugin_id",
            )));
        }
        if self.plugins.len() >= self.limits.max_plugin_shaders {
            return Err(CompositorError::ShaderRejected(Cow::Borrowed(
                "plugin shader registration cap exceeded (GpuLimits::max_plugin_shaders)",
            )));
        }
        let validated = validate_plugin_wgsl(desc.wgsl, &self.limits).map_err(plugin_error)?;
        let has_vertex = validated
            .entry_points()
            .iter()
            .any(|ep| ep.name == desc.vertex_entry && ep.stage == naga::ShaderStage::Vertex);
        let has_fragment = validated
            .entry_points()
            .iter()
            .any(|ep| ep.name == desc.fragment_entry && ep.stage == naga::ShaderStage::Fragment);
        if !has_vertex || !has_fragment {
            return Err(CompositorError::ShaderRejected(Cow::Borrowed(
                "plugin WGSL is missing the declared vertex/fragment entry points",
            )));
        }

        let module = self
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("greencam-compositor-plugin"),
                source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(desc.wgsl)),
            });
        let bgl = self
            .device
            .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("greencam-compositor-plugin-bgl"),
                entries: &[uniform_entry(0, None, true)],
            });
        let layout = pipeline_layout(&self.device, "greencam-compositor-plugin-pl", &bgl);
        let pipeline = self
            .device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("greencam-compositor-plugin-pipeline"),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some(desc.vertex_entry),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(desc.fragment_entry),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: wgpu::TextureFormat::Rgba8Unorm,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    ..Default::default()
                },
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            });
        // Per-plugin ring: one full `MAX_UNIFORM_BYTES` slot per layer position,
        // so two instances of one plugin never clobber each other (AM-27).
        let uniform_ring = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("greencam-compositor-plugin-ring"),
            size: self.limits.max_layers as u64 * MAX_UNIFORM_BYTES as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("greencam-compositor-plugin-bg"),
            layout: &bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &uniform_ring,
                    offset: 0,
                    size: std::num::NonZeroU64::new(MAX_UNIFORM_BYTES as u64),
                }),
            }],
        });
        self.plugins.push(PluginEntry {
            plugin_id: desc.plugin_id.to_owned(),
            pipeline,
            uniform_ring,
            bind_group: Some(bind_group),
            kind: PluginShaderKind::Interactive,
            blend: BlendMode::Replace,
            has_asset_binding: false,
            interactive_blend_bg: None,
            filter_bind_groups: None,
        });
        Ok(())
    }

    /// Register one Tier-2 interactive plugin shader (M7 spec §6.4):
    /// `Additive` and `SrcOver` target `Rgba8UnormSrgb` with hardware blending
    /// over `interactive_blend_bgl` (0 ping-pong swaps). `Replace` targets
    /// `Rgba8Unorm` with `blend: None` over `filter_plugin_bgl` (1 swap).
    /// Bind groups are built in [`Self::sync_pipelines`], never here.
    pub fn register_interactive_plugin_shader(
        &mut self,
        desc: InteractivePluginShaderDesc<'_>,
    ) -> Result<(), CompositorError> {
        if self
            .plugins
            .iter()
            .any(|entry| entry.plugin_id == desc.plugin_id)
        {
            return Err(CompositorError::ShaderRejected(Cow::Borrowed(
                "duplicate plugin_id",
            )));
        }
        if self.plugins.len() >= self.limits.max_plugin_shaders {
            return Err(CompositorError::ShaderRejected(Cow::Borrowed(
                "plugin shader registration cap exceeded (GpuLimits::max_plugin_shaders)",
            )));
        }
        let validated = validate_plugin_wgsl(desc.wgsl, &self.limits).map_err(plugin_error)?;
        let has_vertex = validated
            .entry_points()
            .iter()
            .any(|ep| ep.name == desc.vertex_entry && ep.stage == naga::ShaderStage::Vertex);
        let has_fragment = validated
            .entry_points()
            .iter()
            .any(|ep| ep.name == desc.fragment_entry && ep.stage == naga::ShaderStage::Fragment);
        if !has_vertex || !has_fragment {
            return Err(CompositorError::ShaderRejected(Cow::Borrowed(
                "plugin WGSL is missing the declared vertex/fragment entry points",
            )));
        }

        let module = self
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("greencam-compositor-interactive-plugin"),
                source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(desc.wgsl)),
            });
        let (layout, target_format, blend_state) = match desc.blend {
            BlendMode::Additive => (
                pipeline_layout(
                    &self.device,
                    "greencam-compositor-interactive-blend-pl",
                    &self.interactive_blend_bgl,
                ),
                wgpu::TextureFormat::Rgba8UnormSrgb,
                Some(wgpu::BlendState {
                    color: wgpu::BlendComponent {
                        src_factor: wgpu::BlendFactor::One,
                        dst_factor: wgpu::BlendFactor::One,
                        operation: wgpu::BlendOperation::Add,
                    },
                    alpha: wgpu::BlendComponent {
                        src_factor: wgpu::BlendFactor::Zero,
                        dst_factor: wgpu::BlendFactor::One,
                        operation: wgpu::BlendOperation::Add,
                    },
                }),
            ),
            BlendMode::SrcOver => (
                pipeline_layout(
                    &self.device,
                    "greencam-compositor-interactive-blend-pl",
                    &self.interactive_blend_bgl,
                ),
                wgpu::TextureFormat::Rgba8UnormSrgb,
                Some(wgpu::BlendState {
                    color: wgpu::BlendComponent {
                        src_factor: wgpu::BlendFactor::One,
                        dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                        operation: wgpu::BlendOperation::Add,
                    },
                    alpha: wgpu::BlendComponent {
                        src_factor: wgpu::BlendFactor::One,
                        dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                        operation: wgpu::BlendOperation::Add,
                    },
                }),
            ),
            BlendMode::Replace => (
                pipeline_layout(
                    &self.device,
                    "greencam-compositor-interactive-replace-pl",
                    &self.filter_plugin_bgl,
                ),
                wgpu::TextureFormat::Rgba8Unorm,
                None,
            ),
        };
        let pipeline = self
            .device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("greencam-compositor-interactive-plugin-pipeline"),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some(desc.vertex_entry),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(desc.fragment_entry),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: target_format,
                        blend: blend_state,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    ..Default::default()
                },
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            });
        let uniform_ring = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("greencam-compositor-interactive-plugin-ring"),
            size: self.limits.max_layers as u64 * MAX_UNIFORM_BYTES as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.plugins.push(PluginEntry {
            plugin_id: desc.plugin_id.to_owned(),
            pipeline,
            uniform_ring,
            bind_group: None,
            kind: PluginShaderKind::Interactive,
            blend: desc.blend,
            has_asset_binding: false,
            interactive_blend_bg: None,
            filter_bind_groups: None,
        });
        Ok(())
    }

    /// Register one Tier-1 filter plugin shader (spec §5.6B): same lint +
    /// entry-point contract as [`Self::register_plugin_shader`], but the
    /// pipeline targets the shared 5-binding filter layout and the plugin
    /// serves `Filter` layers through `encode_filter`'s external dispatch.
    /// M4 filter pipelines always composite with `BlendMode::Replace`
    /// semantics: `Rgba8Unorm` target, `blend: None`, and the AM-33 manual
    /// sRGB round-trip inside the plugin shader. The per-ping-pong-state bind
    /// groups are built in [`Self::sync_pipelines`], never here.
    pub fn register_filter_plugin_shader(
        &mut self,
        desc: FilterPluginShaderDesc<'_>,
    ) -> Result<(), CompositorError> {
        // Duplicate registration is rejected before the cap: a re-register of
        // an already-present id (e.g. a wrong unquarantine path) is a contract
        // error, not a cap overflow.
        if self
            .plugins
            .iter()
            .any(|entry| entry.plugin_id == desc.plugin_id)
        {
            return Err(CompositorError::ShaderRejected(Cow::Borrowed(
                "duplicate plugin_id",
            )));
        }
        if self.plugins.len() >= self.limits.max_plugin_shaders {
            return Err(CompositorError::ShaderRejected(Cow::Borrowed(
                "plugin shader registration cap exceeded (GpuLimits::max_plugin_shaders)",
            )));
        }
        let validated = validate_plugin_wgsl(desc.wgsl, &self.limits).map_err(plugin_error)?;
        let has_vertex = validated
            .entry_points()
            .iter()
            .any(|ep| ep.name == desc.vertex_entry && ep.stage == naga::ShaderStage::Vertex);
        let has_fragment = validated
            .entry_points()
            .iter()
            .any(|ep| ep.name == desc.fragment_entry && ep.stage == naga::ShaderStage::Fragment);
        if !has_vertex || !has_fragment {
            return Err(CompositorError::ShaderRejected(Cow::Borrowed(
                "plugin WGSL is missing the declared vertex/fragment entry points",
            )));
        }

        let module = self
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("greencam-compositor-filter-plugin"),
                source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(desc.wgsl)),
            });
        let layout = if desc.has_asset_binding {
            self.device
                .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("greencam-compositor-filter-plugin-asset-pl"),
                    bind_group_layouts: &[Some(&self.filter_plugin_bgl), Some(&self.overlay_bgl)],
                    immediate_size: 0,
                })
        } else {
            pipeline_layout(
                &self.device,
                "greencam-compositor-filter-plugin-pl",
                &self.filter_plugin_bgl,
            )
        };
        let pipeline = self
            .device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("greencam-compositor-filter-plugin-pipeline"),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some(desc.vertex_entry),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(desc.fragment_entry),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: wgpu::TextureFormat::Rgba8Unorm,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    ..Default::default()
                },
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            });
        // Per-plugin ring: identical shape to the interactive ring — one full
        // `MAX_UNIFORM_BYTES` slot per layer position (AM-27).
        let uniform_ring = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("greencam-compositor-filter-plugin-ring"),
            size: self.limits.max_layers as u64 * MAX_UNIFORM_BYTES as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.plugins.push(PluginEntry {
            plugin_id: desc.plugin_id.to_owned(),
            pipeline,
            uniform_ring,
            bind_group: None,
            kind: PluginShaderKind::Filter,
            blend: BlendMode::Replace,
            has_asset_binding: desc.has_asset_binding,
            interactive_blend_bg: None,
            // Built in `sync_pipelines` (needs the camera/mask views); the
            // frame loop skips cleanly while `None`.
            filter_bind_groups: None,
        });
        Ok(())
    }
}

/// Map a lint failure onto the compositor's registration error.
fn plugin_error(err: PipelineError) -> CompositorError {
    match err {
        PipelineError::ShaderRejected(msg) => CompositorError::ShaderRejected(msg),
        other => CompositorError::ShaderRejected(Cow::Owned(other.to_string())),
    }
}

/// Attributes one frame's recorded spans + resolved ticks into `out`
/// (spec §6.2 item 3, Task 3b): `None`-instance spans (base blit /
/// `MatteEdge`) accrue to `unattributed_ns`; contiguous spans sharing a
/// query pair (one batched `Overlay` pass) split the measured duration
/// evenly across the batched `instance_id`s — the odd remainder is dropped,
/// never re-attributed; samples aggregate per `instance_id` (duration sum +
/// pass count). Resets `out` first (latest-frame-wins). `tick_at` reads the
/// resolved tick for a query index, `None` outside the resolved range; a
/// span whose pair is unresolved is skipped cleanly.
fn attribute_spans(
    tick_at: impl Fn(u32) -> Option<u64>,
    spans: &[PassSpan],
    period_ns: f32,
    out: &mut FrameGpuTimings,
) {
    out.layers.clear();
    out.unattributed_ns = 0;
    let mut i = 0;
    while i < spans.len() {
        // Batch group: contiguous spans sharing the pass's query pair.
        let mut j = i + 1;
        while j < spans.len()
            && spans[j].start_q == spans[i].start_q
            && spans[j].end_q == spans[i].end_q
        {
            j += 1;
        }
        if let (Some(start), Some(end)) = (tick_at(spans[i].start_q), tick_at(spans[i].end_q)) {
            let duration_ns = ticks_to_ns(end.saturating_sub(start), period_ns);
            let batch = u32::try_from(j - i).expect("batch size fits u32");
            let share = duration_ns / batch;
            for span in &spans[i..j] {
                match span.instance_id {
                    Some(id) => add_sample(out, id, share),
                    None => {
                        out.unattributed_ns = out.unattributed_ns.saturating_add(share);
                    }
                }
            }
        }
        i = j;
    }
}

/// Converts timestamp ticks to saturating nanoseconds via the adapter's
/// `Queue::get_timestamp_period()` (ns per tick; wgpu 31 applies it manually
/// on non-web backends). The product is computed in f64 (tick counts up to
/// 2^32 need the mantissa); anything past the u32 sample saturates.
fn ticks_to_ns(ticks: u64, period_ns: f32) -> u32 {
    let nanos = (ticks as f64) * f64::from(period_ns);
    if nanos >= f64::from(u32::MAX) {
        u32::MAX
    } else {
        // `nanos` is finite and in [0, u32::MAX): the cast truncates safely.
        nanos as u32
    }
}

/// Aggregates one attributed pass share into `out`'s per-instance sample.
fn add_sample(out: &mut FrameGpuTimings, instance_id: u64, gpu_ns: u32) {
    match out
        .layers
        .iter_mut()
        .find(|sample| sample.instance_id == instance_id)
    {
        Some(sample) => {
            sample.gpu_ns = sample.gpu_ns.saturating_add(gpu_ns);
            sample.passes = sample.passes.saturating_add(1);
        }
        None => out.layers.push(LayerTimingSample {
            instance_id,
            gpu_ns,
            passes: 1,
        }),
    }
}

#[cfg(test)]
mod tests {
    //! AM-28 chain-wiring gates (review fix B): the Background blur chain and
    //! the scaled-`Filter` scratch routing must encode the documented pass
    //! counts, keep the ping-pong bookkeeping intact, and submit cleanly to a
    //! real device (validation catches bind-group/attachment mismatches).

    use super::*;

    fn headless() -> GpuContext {
        GpuContext::new_headless().expect("headless wgpu context")
    }

    fn layer(id: u64, kind: LayerKind) -> LayerInstance {
        LayerInstance {
            instance_id: id,
            plugin_id: String::new(),
            kind,
            enabled: true,
            scope: LayerScope::default(),
            opacity: 1.0,
            blend: BlendMode::default(),
            scale: PassScale::default(),
            requires: Vec::new(),
            params: Vec::new(),
        }
    }

    fn input(id: u64) -> LayerFrameInput<'static> {
        LayerFrameInput {
            instance_id: id,
            active: true,
            uniform_bytes: &[],
            overlay: None,
            filter_asset: None,
        }
    }

    /// A `640x360 Rgba8Unorm` camera stand-in (the blit only samples it).
    fn camera_base(ctx: &GpuContext) -> wgpu::Texture {
        ctx.device().create_texture(&wgpu::TextureDescriptor {
            label: Some("test-camera-base"),
            size: wgpu::Extent3d {
                width: 640,
                height: 360,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
    }

    fn config(layers: Vec<LayerInstance>) -> PipelineConfig {
        PipelineConfig {
            layers,
            output_preset: OutputPreset::P360,
            ..Default::default()
        }
    }

    /// Encodes + submits one frame and returns `(passes, swaps)`.
    fn render(
        ctx: &GpuContext,
        compositor: &mut LayerCompositor<'_>,
        config: &PipelineConfig,
    ) -> (u32, u32) {
        let camera = camera_base(ctx);
        compositor.sync_pipelines(&camera, config);
        let inputs = config
            .layers
            .iter()
            .map(|layer| input(layer.instance_id))
            .collect::<Vec<_>>();
        let mut encoder = ctx
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("test-frame"),
            });
        let frame = compositor.encode_frame(&mut encoder, &camera, config, &inputs);
        ctx.queue().submit([encoder.finish()]);
        let _ = ctx.device().poll(wgpu::PollType::Poll);
        (frame.render_passes_executed, frame.ping_pong_swaps)
    }

    /// A `Background` with a positive `radius` runs the AM-28 chain: base
    /// blit + downsample + H + V + upsample = 5 passes, **zero swaps** (the
    /// chain overwrites the active target in place).
    #[test]
    fn background_blur_chain_is_four_blur_passes_zero_swaps() {
        let ctx = headless();
        let matte = MattePipeline::new(ctx.device(), ctx.queue());
        let mut compositor = LayerCompositor::new(&ctx, &matte).expect("compositor");
        let mut background = layer(0, LayerKind::Background);
        background.params = vec![("radius".to_owned(), ParamValue::Slider(16.0))];
        let (passes, swaps) = render(&ctx, &mut compositor, &config(vec![background]));
        assert_eq!(passes, 5, "blit + downsample + H + V + upsample");
        assert_eq!(swaps, 0, "the blur chain never swaps the ping-pong chain");
    }

    /// A bare `Background` (no `radius` param) stays the M2 Task 8 zero-pass
    /// no-op: base blit only.
    #[test]
    fn bare_background_remains_zero_pass() {
        let ctx = headless();
        let matte = MattePipeline::new(ctx.device(), ctx.queue());
        let mut compositor = LayerCompositor::new(&ctx, &matte).expect("compositor");
        let (passes, swaps) = render(
            &ctx,
            &mut compositor,
            &config(vec![layer(0, LayerKind::Background)]),
        );
        assert_eq!(passes, 1, "base blit only");
        assert_eq!(swaps, 0);
    }

    /// `scale != Full` filters grade into the scratch and upsample: base
    /// blit + grade + upsample = 3 passes, one swap (AM-28).
    #[test]
    fn scaled_filters_route_through_scratch() {
        for scale in [PassScale::Half, PassScale::Quarter] {
            let ctx = headless();
            let matte = MattePipeline::new(ctx.device(), ctx.queue());
            let mut compositor = LayerCompositor::new(&ctx, &matte).expect("compositor");
            let mut filter = layer(0, LayerKind::Filter);
            filter.scale = scale;
            filter.params = vec![("exposure".to_owned(), ParamValue::Slider(0.5))];
            let (passes, swaps) = render(&ctx, &mut compositor, &config(vec![filter]));
            assert_eq!(passes, 3, "blit + grade + upsample for {scale:?}");
            assert_eq!(swaps, 1, "one full-frame swap for {scale:?}");
        }
    }

    /// A full-scale filter keeps the single-pass path: base blit + grade.
    #[test]
    fn full_scale_filter_is_unchanged() {
        let ctx = headless();
        let matte = MattePipeline::new(ctx.device(), ctx.queue());
        let mut compositor = LayerCompositor::new(&ctx, &matte).expect("compositor");
        let mut filter = layer(0, LayerKind::Filter);
        filter.params = vec![("exposure".to_owned(), ParamValue::Slider(0.5))];
        let (passes, swaps) = render(&ctx, &mut compositor, &config(vec![filter]));
        assert_eq!(passes, 2, "blit + grade");
        assert_eq!(swaps, 1);
    }

    /// The owning constructor (DEFECT 4): the compositor drives its own
    /// matte — `LayerCompositor<'static>` with no borrow, no `Box::leak`.
    #[test]
    fn owning_compositor_renders_with_its_own_matte() {
        let ctx = headless();
        let mut compositor = LayerCompositor::new_owning(&ctx).expect("owning compositor");
        let cutout = layer(0, LayerKind::PersonCutout);
        let (passes, swaps) = render(&ctx, &mut compositor, &config(vec![cutout]));
        // PersonCutout needs matte + scope machinery: blit + matte passes are
        // internal, the compositor counts blit + cutout = 2, one swap.
        assert_eq!(passes, 2);
        assert_eq!(swaps, 1);
        // The matte is reachable through the accessor the engine uses.
        compositor.matte().upload_mask_r8(
            ctx.queue(),
            &vec![0u8; crate::matte::MASK_SIZE as usize * crate::matte::MASK_SIZE as usize],
        );
    }

    /// Syncs + encodes one frame against `camera` and returns the frame's
    /// `PreviewSlot`. The slot is CPU-side bookkeeping, so no submit is
    /// needed; the encoder is dropped unsubmitted.
    fn render_preview(
        ctx: &GpuContext,
        compositor: &mut LayerCompositor<'_>,
        camera: &wgpu::Texture,
        config: &PipelineConfig,
    ) -> PreviewSlot {
        compositor.sync_pipelines(camera, config);
        let inputs = config
            .layers
            .iter()
            .map(|layer| input(layer.instance_id))
            .collect::<Vec<_>>();
        let mut encoder = ctx
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("test-preview-frame"),
            });
        let frame = compositor.encode_frame(&mut encoder, camera, config, &inputs);
        frame.preview_slot
    }

    /// M5 Task 3a (spec §6.2 item 2): `PreviewSlot` tracks which texture
    /// holds the frame — zero-pass passthrough shows `CameraBase`, the
    /// aspect-blit passthrough lands on `targets[0]` (`TargetA`), and a
    /// one-swap layer stack ends on `targets[1]` (`TargetB`).
    #[test]
    fn preview_slot_tracks_passthrough_and_ping_pong_targets() {
        let ctx = headless();
        let matte = MattePipeline::new(ctx.device(), ctx.queue());
        let mut compositor = LayerCompositor::new(&ctx, &matte).expect("compositor");
        let camera = camera_base(&ctx); // 640x360

        // Before the first sync there is no camera view yet, but both
        // ping-pong targets exist from construction.
        assert!(compositor.preview_view(PreviewSlot::CameraBase).is_none());
        assert!(compositor.preview_view(PreviewSlot::TargetA).is_some());
        assert!(compositor.preview_view(PreviewSlot::TargetB).is_some());

        // Zero-pass passthrough at matching dims: the frame IS camera_base.
        let slot = render_preview(&ctx, &mut compositor, &camera, &config(Vec::new()));
        assert_eq!(slot, PreviewSlot::CameraBase);
        assert!(compositor.preview_view(PreviewSlot::CameraBase).is_some());

        // Passthrough with an aspect mismatch blits into targets[0].
        let mut wide = config(Vec::new());
        wide.output_preset = OutputPreset::P720;
        let slot = render_preview(&ctx, &mut compositor, &camera, &wide);
        assert_eq!(slot, PreviewSlot::TargetA);

        // One full-frame swap (PersonCutout) ends on targets[1].
        let cutout = config(vec![layer(0, LayerKind::PersonCutout)]);
        let slot = render_preview(&ctx, &mut compositor, &camera, &cutout);
        assert_eq!(slot, PreviewSlot::TargetB);
    }

    /// When only `mirror_preview` is enabled, the compositor still mirrors the
    /// source through the base blit into `TargetA` so plugins and future AI
    /// operate on the mirrored frame instead of taking zero-pass CameraBase.
    #[test]
    fn mirror_preview_only_blits_source_into_target_a() {
        let ctx = headless();
        let matte = MattePipeline::new(ctx.device(), ctx.queue());
        let mut compositor = LayerCompositor::new(&ctx, &matte).expect("compositor");
        let camera = camera_base(&ctx);

        let mut cfg = config(Vec::new());
        cfg.mirror_preview = true;
        cfg.mirror_output = false;
        let slot = render_preview(&ctx, &mut compositor, &camera, &cfg);
        assert_eq!(slot, PreviewSlot::TargetA);
    }

    /// The explicit discriminants are part of the UI port contract:
    /// `preview_slot` crosses the crate boundary as a plain integer.
    #[test]
    fn preview_slot_discriminants_are_frozen() {
        assert_eq!(PreviewSlot::CameraBase as u32, 0);
        assert_eq!(PreviewSlot::TargetA as u32, 1);
        assert_eq!(PreviewSlot::TargetB as u32, 2);
    }

    /// Task 3b attribution rules (spec §6.2 item 3): `None`-instance spans
    /// (base blit / `MatteEdge`) accrue to `unattributed_ns`; contiguous spans
    /// sharing one query pair (a batched `Overlay` pass) split the measured
    /// duration evenly across the batched `instance_id`s; samples aggregate
    /// per `instance_id` (duration sum + pass count).
    #[test]
    fn span_attribution_unattributes_blits_and_splits_overlay_batches() {
        let spans = [
            // Base blit: unattributed.
            PassSpan {
                instance_id: None,
                start_q: 0,
                end_q: 1,
            },
            // Single-instance cutout pass.
            PassSpan {
                instance_id: Some(7),
                start_q: 2,
                end_q: 3,
            },
            // One batched overlay pass: ids 8 and 9 share query pair (4, 5).
            PassSpan {
                instance_id: Some(8),
                start_q: 4,
                end_q: 5,
            },
            PassSpan {
                instance_id: Some(9),
                start_q: 4,
                end_q: 5,
            },
            // Id 9 draws again in its own pass — aggregates (2 passes).
            PassSpan {
                instance_id: Some(9),
                start_q: 6,
                end_q: 7,
            },
        ];
        // period = 1.0 ns/tick keeps the arithmetic exact.
        let ticks = [100u64, 400, 500, 600, 700, 900, 950, 1150];
        let mut out = FrameGpuTimings::default();
        attribute_spans(|q| ticks.get(q as usize).copied(), &spans, 1.0, &mut out);

        assert_eq!(
            out.unattributed_ns, 300,
            "blit 400-100 accrues unattributed"
        );
        assert_eq!(
            out.layers,
            vec![
                LayerTimingSample {
                    instance_id: 7,
                    gpu_ns: 100,
                    passes: 1
                },
                // Batch (4,5): 900-700 = 200 ns split evenly -> 100 each.
                LayerTimingSample {
                    instance_id: 8,
                    gpu_ns: 100,
                    passes: 1
                },
                // Id 9: 100 from the batch + 200 from its own pass.
                LayerTimingSample {
                    instance_id: 9,
                    gpu_ns: 300,
                    passes: 2
                },
            ],
            "batch split + per-instance aggregation"
        );
    }

    /// The even split drops the odd remainder (never re-attributed), and a
    /// span whose query pair is outside the resolved ticks is skipped cleanly
    /// (no panic, no sample).
    #[test]
    fn span_attribution_drops_remainder_and_skips_unresolved_spans() {
        let spans = [
            // One batched pass, three instances: 100 ns / 3 = 33 each.
            PassSpan {
                instance_id: Some(1),
                start_q: 0,
                end_q: 1,
            },
            PassSpan {
                instance_id: Some(2),
                start_q: 0,
                end_q: 1,
            },
            PassSpan {
                instance_id: Some(3),
                start_q: 0,
                end_q: 1,
            },
            // Beyond the tick table: skipped.
            PassSpan {
                instance_id: Some(4),
                start_q: 8,
                end_q: 9,
            },
        ];
        let ticks = [0u64, 100];
        let mut out = FrameGpuTimings::default();
        attribute_spans(|q| ticks.get(q as usize).copied(), &spans, 1.0, &mut out);

        assert_eq!(out.layers.len(), 3, "the unresolved span is skipped");
        assert!(
            out.layers.iter().all(|sample| sample.gpu_ns == 33),
            "even split drops the remainder: {:?}",
            out.layers
        );
        assert_eq!(out.unattributed_ns, 0);
    }

    /// Attribution resets the output on every frame (latest-frame-wins): a
    /// stale sample from a previous frame never survives.
    #[test]
    fn span_attribution_replaces_previous_frame_content() {
        let mut out = FrameGpuTimings {
            layers: vec![LayerTimingSample {
                instance_id: 99,
                gpu_ns: 5,
                passes: 1,
            }],
            unattributed_ns: 77,
        };
        attribute_spans(|_q| None, &[], 1.0, &mut out);
        assert!(out.layers.is_empty());
        assert_eq!(out.unattributed_ns, 0);
    }

    #[test]
    fn asset_backed_filter_plugin_binds_group1_and_skips_missing_asset() {
        const ASSET_FILTER_WGSL: &str = r#"
            struct Uniforms { header: vec4<f32>, }
            @group(0) @binding(0) var<uniform> u: Uniforms;
            @group(0) @binding(1) var src_tex: texture_2d<f32>;
            @group(0) @binding(2) var cam_tex: texture_2d<f32>;
            @group(0) @binding(3) var mask_tex: texture_2d<f32>;
            @group(0) @binding(4) var linear_sampler: sampler;
            @group(1) @binding(0) var asset_tex: texture_2d_array<f32>;
            @group(1) @binding(1) var asset_sampler: sampler;

            struct VOut { @builtin(position) pos: vec4<f32>, @location(0) uv: vec2<f32>, }
            @vertex
            fn vs_main(@builtin(vertex_index) idx: u32) -> VOut {
                let xy = array<vec2<f32>, 3>(vec2(0.0, 0.0), vec2(2.0, 0.0), vec2(0.0, 2.0))[idx];
                return VOut(vec4(xy * 2.0 - 1.0, 0.0, 1.0), xy);
            }
            @fragment
            fn fs_main(in: VOut) -> @location(0) vec4<f32> {
                let uv = vec2(in.uv.x, 1.0 - in.uv.y);
                let _s = textureSample(src_tex, linear_sampler, uv);
                let _m = textureSample(mask_tex, linear_sampler, uv);
                return textureSample(asset_tex, asset_sampler, uv, 0);
            }
        "#;

        let ctx = headless();
        let matte = MattePipeline::new(ctx.device(), ctx.queue());
        let mut comp = LayerCompositor::new(&ctx, &matte).expect("compositor");
        comp.register_filter_plugin_shader(FilterPluginShaderDesc {
            plugin_id: "test.asset_filter",
            wgsl: ASSET_FILTER_WGSL,
            vertex_entry: "vs_main",
            fragment_entry: "fs_main",
            has_asset_binding: true,
        })
        .expect("register asset filter");

        let asset_tex = ctx.device().create_texture(&wgpu::TextureDescriptor {
            label: Some("test-asset-filter-tex"),
            size: wgpu::Extent3d {
                width: 4,
                height: 4,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        ctx.queue().write_texture(
            asset_tex.as_image_copy(),
            &[0u8, 255, 128, 255].repeat(16),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(16),
                rows_per_image: Some(4),
            },
            wgpu::Extent3d {
                width: 4,
                height: 4,
                depth_or_array_layers: 1,
            },
        );
        let asset_view = asset_tex.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        let slot = comp.register_overlay_asset(&asset_view);

        let camera = camera_base(&ctx);
        let mut f = layer(7, LayerKind::Filter);
        f.plugin_id = "test.asset_filter".to_owned();
        let cfg = config(vec![f]);
        comp.sync_pipelines(&camera, &cfg);

        // Missing asset skips cleanly (base blit only, 0 swaps).
        let mut enc = ctx
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("test-asset-skip"),
            });
        let frame = comp.encode_frame(
            &mut enc,
            &camera,
            &cfg,
            &[LayerFrameInput {
                instance_id: 7,
                active: true,
                uniform_bytes: &[0u8; 16],
                overlay: None,
                filter_asset: None,
            }],
        );
        ctx.queue().submit([enc.finish()]);
        assert_eq!(frame.render_passes_executed, 1);
        assert_eq!(frame.ping_pong_swaps, 0);

        // Out-of-range slot also skips cleanly.
        let mut enc = ctx
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("test-asset-oob"),
            });
        let frame = comp.encode_frame(
            &mut enc,
            &camera,
            &cfg,
            &[LayerFrameInput {
                instance_id: 7,
                active: true,
                uniform_bytes: &[0u8; 16],
                overlay: None,
                filter_asset: Some(99),
            }],
        );
        ctx.queue().submit([enc.finish()]);
        assert_eq!(frame.render_passes_executed, 1);
        assert_eq!(frame.ping_pong_swaps, 0);

        // Valid asset slot binds @group(1) and executes the pass.
        let mut enc = ctx
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("test-asset-ok"),
            });
        let frame = comp.encode_frame(
            &mut enc,
            &camera,
            &cfg,
            &[LayerFrameInput {
                instance_id: 7,
                active: true,
                uniform_bytes: &[0u8; 16],
                overlay: None,
                filter_asset: Some(slot),
            }],
        );
        ctx.queue().submit([enc.finish()]);
        let _ = ctx.device().poll(wgpu::PollType::Poll);
        assert_eq!(frame.render_passes_executed, 2);
        assert_eq!(frame.ping_pong_swaps, 1);
    }

    #[test]
    fn effective_requires_capability_triggers_matte_apply_for_filter_plugin() {
        let ctx = headless();
        let matte = MattePipeline::new(ctx.device(), ctx.queue());
        let mut mask =
            vec![0u8; crate::matte::MASK_SIZE as usize * crate::matte::MASK_SIZE as usize];
        for row in mask.chunks_mut(crate::matte::MASK_SIZE as usize) {
            row[..128].fill(255);
        }
        matte.upload_mask_r8(ctx.queue(), &mask);
        let mut comp = LayerCompositor::new(&ctx, &matte).expect("compositor");

        let camera = camera_base(&ctx);
        let mut f = layer(1, LayerKind::Filter);
        f.scope = LayerScope::All;
        f.requires = vec![greencam_core::CapabilityId::Matting];
        let mut cfg = config(vec![f]);
        cfg.matte_edge = greencam_core::MatteEdge::clamped(8, 0.5);
        comp.sync_pipelines(&camera, &cfg);

        // Run one frame; because layer declares `requires: [Matting]`,
        // `frame_loop.rs` must call `matte.apply(encoder)` even though scope == All.
        let mut enc = ctx
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("test-effective-matting"),
            });
        let _ = comp.encode_frame(&mut enc, &camera, &cfg, &[input(1)]);
        ctx.queue().submit([enc.finish()]);
        let _ = ctx.device().poll(wgpu::PollType::Poll);

        // Read back feathered_mask_view to confirm matte blur ran (non-zero left half).
        let read_tex = ctx.device().create_texture(&wgpu::TextureDescriptor {
            label: Some("test-matte-check"),
            size: wgpu::Extent3d {
                width: 4,
                height: 4,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let probe_mod = ctx
            .device()
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("test-matte-check-wgsl"),
                source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(
                    r#"
                    @group(0) @binding(0) var t: texture_2d<f32>;
                    @group(0) @binding(1) var s: sampler;
                    @vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
                        let p = array<vec2<f32>, 3>(vec2(-1.0, -1.0), vec2(3.0, -1.0), vec2(-1.0, 3.0))[i];
                        return vec4(p, 0.0, 1.0);
                    }
                    @fragment fn fs() -> @location(0) vec4<f32> {
                        let r = textureSampleLevel(t, s, vec2(0.1, 0.5), 0.0).r;
                        return vec4(r, r, r, 1.0);
                    }
                    "#,
                )),
            });
        let bgl = ctx
            .device()
            .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: None,
                entries: &[
                    texture_entry(0, wgpu::TextureViewDimension::D2),
                    sampler_entry(1),
                ],
            });
        let pl = pipeline_layout(ctx.device(), "test-matte-check-pl", &bgl);
        let pipe = ctx
            .device()
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: None,
                layout: Some(&pl),
                vertex: wgpu::VertexState {
                    module: &probe_mod,
                    entry_point: Some("vs"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &probe_mod,
                    entry_point: Some("fs"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: wgpu::TextureFormat::Rgba8Unorm,
                        blend: Some(wgpu::BlendState::REPLACE),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            });
        let bg = ctx.device().create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(
                        comp.matte().feathered_mask_view(),
                    ),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&comp.linear_sampler),
                },
            ],
        });
        let read_view = read_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let rb = ctx.device().create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 256 * 4,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = ctx
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &read_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&pipe);
            pass.set_bind_group(0, &bg, &[]);
            pass.draw(0..3, 0..1);
        }
        enc.copy_texture_to_buffer(
            read_tex.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &rb,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(256),
                    rows_per_image: Some(4),
                },
            },
            wgpu::Extent3d {
                width: 4,
                height: 4,
                depth_or_array_layers: 1,
            },
        );
        ctx.queue().submit([enc.finish()]);
        let done = Arc::new(AtomicU8::new(0));
        let done_cb = Arc::clone(&done);
        rb.slice(..).map_async(wgpu::MapMode::Read, move |r| {
            done_cb.store(if r.is_ok() { 1 } else { 2 }, Ordering::Release);
        });
        while done.load(Ordering::Acquire) == 0 {
            let _ = ctx.device().poll(wgpu::PollType::Poll);
        }
        assert_eq!(done.load(Ordering::Acquire), 1);
        let mapped = rb.slice(..).get_mapped_range().unwrap();
        assert_eq!(
            mapped[0], 255,
            "matte.apply must run when enabled filter declares requires=[Matting]"
        );
    }

    #[test]
    fn unregister_plugin_shader_and_tombstone_overlay_eviction_are_safe() {
        const SIMPLE_PLUGIN_WGSL: &str = r#"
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
                return vec4(1.0, 0.0, 0.0, 1.0);
            }
        "#;

        let ctx = headless();
        let matte = MattePipeline::new(ctx.device(), ctx.queue());
        let mut comp = LayerCompositor::new(&ctx, &matte).expect("compositor");

        assert!(!comp.unregister_plugin_shader("missing"));
        comp.register_filter_plugin_shader(FilterPluginShaderDesc {
            plugin_id: "test.hot_fx",
            wgsl: SIMPLE_PLUGIN_WGSL,
            vertex_entry: "vs_main",
            fragment_entry: "fs_main",
            has_asset_binding: false,
        })
        .expect("register filter");

        let make_view = || {
            let tex = ctx.device().create_texture(&wgpu::TextureDescriptor {
                label: Some("test-tombstone-tex"),
                size: wgpu::Extent3d {
                    width: 2,
                    height: 2,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
                texture_binding_view_dimension: None,
            });
            tex.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D2Array),
                ..Default::default()
            })
        };

        let slot0 = comp.register_overlay_asset(&make_view());
        let slot1 = comp.register_overlay_asset(&make_view());
        assert_eq!((slot0, slot1), (0, 1));
        assert!(comp.evict_overlay_asset_slot(slot0));
        assert!(!comp.evict_overlay_asset_slot(slot0));
        assert!(comp.unregister_plugin_shader("test.hot_fx"));
        assert!(!comp.unregister_plugin_shader("test.hot_fx"));

        let camera = camera_base(&ctx);
        let mut f = layer(1, LayerKind::Filter);
        f.plugin_id = "test.hot_fx".to_owned();
        let o0 = layer(2, LayerKind::Overlay);
        let o1 = layer(3, LayerKind::Overlay);
        let cfg = config(vec![f, o0, o1]);
        comp.sync_pipelines(&camera, &cfg);

        // Encoding with the unregistered shader and evicted slot0 skips cleanly,
        // while surviving slot1 still draws at index 1.
        let inputs = [
            LayerFrameInput {
                instance_id: 1,
                active: true,
                uniform_bytes: &[0u8; 16],
                overlay: None,
                filter_asset: None,
            },
            LayerFrameInput {
                instance_id: 2,
                active: true,
                uniform_bytes: &[],
                overlay: Some(OverlayInstanceInput {
                    asset: slot0,
                    array_slice: 0,
                    rect: [0.0, 0.0, 1.0, 1.0],
                    uv_rect: [0.0, 0.0, 1.0, 1.0],
                    opacity: 1.0,
                }),
                filter_asset: None,
            },
            LayerFrameInput {
                instance_id: 3,
                active: true,
                uniform_bytes: &[],
                overlay: Some(OverlayInstanceInput {
                    asset: slot1,
                    array_slice: 0,
                    rect: [0.0, 0.0, 1.0, 1.0],
                    uv_rect: [0.0, 0.0, 1.0, 1.0],
                    opacity: 1.0,
                }),
                filter_asset: None,
            },
        ];
        let mut enc = ctx
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("test-after-evict"),
            });
        let frame = comp.encode_frame(&mut enc, &camera, &cfg, &inputs);
        ctx.queue().submit([enc.finish()]);
        let _ = ctx.device().poll(wgpu::PollType::Poll);
        assert_eq!(frame.render_passes_executed, 2, "blit + surviving slot1");

        // Re-registering reuses the tombstone at slot 0 without shifting slot 1.
        let reused = comp.register_overlay_asset(&make_view());
        assert_eq!(reused, 0);
    }
}
