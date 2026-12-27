//! `EguiWgpu31Renderer` — the in-house, zero-`unsafe` egui 0.35 ↔ wgpu 31.0.1
//! renderer (M5 plan Task 8b; spec §2 dependency ruling, §6.6 surface
//! contract).
//!
//! Why in-house: `egui-wgpu 0.35` pins `wgpu 29` and `0.36+` pins `wgpu 30`
//! with MSRV 1.95 — both violate the workspace's single locked `wgpu 31.0.1`
//! and MSRV 1.92 (spec §2). This module is structured after `egui-wgpu 0.35.0`
//! `renderer.rs` (MIT OR Apache-2.0, © Emil Engler and the egui
//! contributors) but written from scratch against the `wgpu 31.0.1` API; the
//! WGSL is adapted from `egui-wgpu 0.35.0` `egui.wgsl` under the same dual
//! license (attribution in `shaders/egui_ui.wgsl`).
//!
//! Hard requirements from plan Task 8b:
//!
//! 1. **Non-sRGB target** (spec §6.6): the surface format is
//!    `Rgba8Unorm`/`Bgra8Unorm`; texels are sRGB-encoded bytes blended in
//!    gamma space and written straight out — the golden-pixel test proves a
//!    known preview pixel round-trips bit-identical (no double gamma
//!    encoding).
//! 2. **Incremental `TexturesDelta`**: partial *and* full `ImageDelta`s are
//!    applied with `queue.write_texture` at the delta origin.
//! 3. **CPU atlas shadow**: every live managed `egui` texture is mirrored
//!    into a CPU-side RGBA8 buffer; [`EguiWgpu31Renderer::rebuild_on_device_lost`]
//!    re-uploads *all* of them onto the new `wgpu::Device` (TDR survival).
//! 4. **3 pre-bound `PreviewSlot` bind groups**
//!    ([`greencam_gpu::compositor::PreviewSlot`], discriminants frozen
//!    0/1/2): [`EguiWgpu31Renderer::bind_external_texture`] creates bind
//!    groups only on (re)bind — the present path calls `create_bind_group`
//!    zero times. Per-draw horizontal UV mirror selects the
//!    `vs_main_mirrored` pipeline variant; preview slots are addressable
//!    from `egui` as `TextureId::User(slot as u64)`.
//! 5. **Wayland fractional-scale scissor clamp** (OPEN-UI-5, spec §6.6):
//!    [`clamp_scissor`] applies `floor(min)` / `ceil(max)` in physical
//!    pixels, clamps strictly to the surface, and skips zero-area rects.
//!
//! Allocation discipline: the present path (`prepare` + `encode`) performs no
//! heap allocation beyond egui's own tessellation output. The tessellated
//! geometry rides an in-house mapped staging ring ([`StagingRing`]): slots
//! are created on demand, recycled once the GPU has read them, and the ring
//! stabilizes at a couple of slots in steady state — F13 replaced
//! `Queue::write_buffer_with`, which allocated a fresh staging buffer on
//! every call (grown-once scratch buffers; bind groups only on
//! bind/rebind).

use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt;
use std::num::NonZeroU64;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use egui::epaint::{
    emath::Rect,
    textures::{TextureOptions, TexturesDelta},
    ClippedPrimitive, ImageData, Primitive, TextureId, Vertex,
};
use greencam_gpu::compositor::PreviewSlot;
use wgpu::util::{BufferInitDescriptor, DeviceExt as _};

/// The three frozen preview slots (spec §6.2 item 2).
pub const PREVIEW_SLOT_COUNT: usize = 3;

/// `TextureId` under which preview slot `slot` is addressable from `egui`
/// meshes (`TextureId::User(slot as u64)`): `User(0..=2)` are reserved for
/// the slots; [`EguiWgpu31Renderer::register_user_texture`] hands out ids
/// from 3 up.
pub fn preview_texture_id(slot: PreviewSlot) -> TextureId {
    TextureId::User(slot as u64)
}

// The port contract (Task 3a): preview slot discriminants cross the crate
// boundary as plain u32 and are frozen.
const _: () = {
    assert!(PreviewSlot::CameraBase as u32 == 0);
    assert!(PreviewSlot::TargetA as u32 == 1);
    assert!(PreviewSlot::TargetB as u32 == 2);
    assert!(PREVIEW_SLOT_COUNT == 3);
};

const INITIAL_VERTEX_CAPACITY: u64 = 1024 * std::mem::size_of::<Vertex>() as u64;
const INITIAL_INDEX_CAPACITY: u64 = 3072 * std::mem::size_of::<u32>() as u64;

/// Errors surfaced by [`EguiWgpu31Renderer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RendererError {
    /// A mapped staging slot refused the geometry write (mapping unavailable)
    /// — a capacity/mapping bookkeeping bug; never expected in production.
    StagingWriteFailed(&'static str),
    /// A partial `ImageDelta` arrived for a texture id never fully allocated
    /// (egui always allocates before patching; this means a dropped delta).
    PartialUpdateBeforeAllocation(TextureId),
    /// A full `ImageDelta` had zero width or height.
    ZeroSizedTexture(TextureId),
}

impl fmt::Display for RendererError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::StagingWriteFailed(what) => {
                write!(f, "egui renderer: staging write failed for {what}")
            }
            Self::PartialUpdateBeforeAllocation(id) => {
                write!(
                    f,
                    "egui renderer: partial update before allocation for {id:?}"
                )
            }
            Self::ZeroSizedTexture(id) => {
                write!(f, "egui renderer: zero-sized texture delta for {id:?}")
            }
        }
    }
}

impl std::error::Error for RendererError {}

/// Physical-pixel target size + logical-points scale of the render target
/// (same shape as `egui_wgpu::ScreenDescriptor`, reimplemented for wgpu 31).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScreenDescriptor {
    /// Size of the window/target in physical pixels.
    pub size_in_pixels: [u32; 2],
    /// High-DPI scale factor (physical pixels per logical point), including
    /// the Wayland fractional scale and the user UI scale.
    pub pixels_per_point: f32,
}

impl ScreenDescriptor {
    fn screen_size_in_points(&self) -> [f32; 2] {
        let ppp = self.pixels_per_point;
        [
            self.size_in_pixels[0] as f32 / ppp,
            self.size_in_pixels[1] as f32 / ppp,
        ]
    }
}

/// OPEN-UI-5 (spec §6.6): Wayland fractional-scale scissor clamp.
///
/// Converts a logical-points clip rect to a physical-pixel scissor with
/// `min = floor(logical_min * scale)` / `max = ceil(logical_max * scale)`,
/// clamped strictly to `0..surface`. Returns `None` for zero-area results —
/// callers must **skip** the draw (never bind a zero width/height scissor).
///
/// `pixels_per_point` must be finite and > 0; NaN/inf inputs saturate into
/// the clamps below via Rust's saturating float→int casts.
pub fn clamp_scissor(
    clip_rect: &Rect,
    pixels_per_point: f32,
    surface_size: [u32; 2],
) -> Option<[u32; 4]> {
    // Saturating f32→i64 casts map NaN→0 and ±inf→±i64::MAX/MIN, so every
    // pathological rect lands inside the clamps below.
    let min_x = (clip_rect.min.x * pixels_per_point).floor() as i64;
    let min_y = (clip_rect.min.y * pixels_per_point).floor() as i64;
    let max_x = (clip_rect.max.x * pixels_per_point).ceil() as i64;
    let max_y = (clip_rect.max.y * pixels_per_point).ceil() as i64;

    let surface_w = i64::from(surface_size[0]);
    let surface_h = i64::from(surface_size[1]);
    let x0 = min_x.clamp(0, surface_w);
    let y0 = min_y.clamp(0, surface_h);
    let x1 = max_x.clamp(x0, surface_w);
    let y1 = max_y.clamp(y0, surface_h);

    if x1 <= x0 || y1 <= y0 {
        None // zero-area: skip the draw call
    } else {
        Some([x0 as u32, y0 as u32, (x1 - x0) as u32, (y1 - y0) as u32])
    }
}

/// Vertex-stage uniform: target size in logical points (16 bytes, padded).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct Uniforms {
    screen_size: [f32; 2],
    _pad: [f32; 2],
}

impl Uniforms {
    fn bytes(&self) -> [u8; 16] {
        let mut out = [0u8; 16];
        out[0..4].copy_from_slice(&self.screen_size[0].to_le_bytes());
        out[4..8].copy_from_slice(&self.screen_size[1].to_le_bytes());
        out
    }
}

/// A managed (`TextureId::Managed`) egui texture on the GPU.
struct GpuTexture {
    texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
    options: TextureOptions,
    size: [u32; 2],
}

/// The CPU-side survival copy of one managed egui texture (TDR shadow).
#[derive(Clone)]
struct ShadowedTexture {
    size: [u32; 2],
    /// Full current contents, RGBA8 (`Color32` bytes), row-major.
    pixels: Vec<u8>,
    options: TextureOptions,
}

/// All device-bound resources of the renderer. Recreated wholesale by
/// [`GpuState::create`] on construction and after device loss; the CPU-resident
/// state on [`EguiWgpu31Renderer`] (shadow map, mirror flags, capacities) is
/// what survives.
struct GpuState {
    pipeline: wgpu::RenderPipeline,
    pipeline_mirrored: wgpu::RenderPipeline,
    texture_bind_group_layout: wgpu::BindGroupLayout,
    uniform_buffer: wgpu::Buffer,
    uniform_bind_group: wgpu::BindGroup,
    vertex_buffer: wgpu::Buffer,
    index_buffer: wgpu::Buffer,
    preview_sampler: wgpu::Sampler,
}

impl GpuState {
    fn create(
        device: &wgpu::Device,
        uniforms: &Uniforms,
        vertex_capacity: u64,
        index_capacity: u64,
        target_format: wgpu::TextureFormat,
    ) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("egui_ui"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(include_str!("shaders/egui_ui.wgsl"))),
        });

        let uniform_buffer = device.create_buffer_init(&BufferInitDescriptor {
            label: Some("egui_uniforms"),
            contents: &uniforms.bytes(),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });

        let uniform_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("egui_uniform_bind_group_layout"),
                entries: &[wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        has_dynamic_offset: false,
                        min_binding_size: NonZeroU64::new(std::mem::size_of::<Uniforms>() as u64),
                        ty: wgpu::BufferBindingType::Uniform,
                    },
                    count: None,
                }],
            });

        let uniform_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("egui_uniform_bind_group"),
            layout: &uniform_bind_group_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &uniform_buffer,
                    offset: 0,
                    size: None,
                }),
            }],
        });

        // Shared by managed egui textures AND the 3 preview-slot views, so
        // one pipeline pair covers every draw.
        let texture_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("egui_texture_bind_group_layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            multisampled: false,
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                ],
            });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("egui_pipeline_layout"),
            bind_group_layouts: &[
                Some(&uniform_bind_group_layout),
                Some(&texture_bind_group_layout),
            ],
            immediate_size: 0,
        });

        let vertex_buffers = [Some(wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Vertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            // 0: vec2 position (points), 1: vec2 uv, 2: u32 Color32 bytes.
            attributes: &wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2, 2 => Uint32],
        })];

        // Premultiplied-alpha over (egui convention; the WGSL fragment stage
        // outputs premultiplied gamma-space color).
        let blend = Some(wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::OneMinusDstAlpha,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
        });

        let create_pipeline = |label: &'static str, vertex_entry: &'static str| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some(vertex_entry),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: &vertex_buffers,
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    // egui is NOT consistent about winding; culling stays off.
                    cull_mode: None,
                    front_face: wgpu::FrontFace::default(),
                    polygon_mode: wgpu::PolygonMode::default(),
                    strip_index_format: None,
                    unclipped_depth: false,
                    conservative: false,
                },
                depth_stencil: None,
                multisample: wgpu::MultisampleState {
                    count: 1,
                    mask: !0,
                    alpha_to_coverage_enabled: false,
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_main"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: target_format,
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };

        let pipeline = create_pipeline("egui_pipeline", "vs_main");
        // Per-draw horizontal UV mirror variant for preview quads: same
        // layout, same fragment stage, U reflected in the vertex stage.
        let pipeline_mirrored = create_pipeline("egui_pipeline_mirrored", "vs_main_mirrored");

        let vertex_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("egui_vertex_buffer"),
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            size: vertex_capacity,
            mapped_at_creation: false,
        });
        let index_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("egui_index_buffer"),
            usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
            size: index_capacity,
            mapped_at_creation: false,
        });

        // Preview quads sample with linear filtering + clamp-to-edge (video).
        let preview_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("egui_preview_sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });

        Self {
            pipeline,
            pipeline_mirrored,
            texture_bind_group_layout,
            uniform_buffer,
            uniform_bind_group,
            vertex_buffer,
            index_buffer,
            preview_sampler,
        }
    }
}

/// One mapped staging slot of a [`StagingRing`]: created on demand and mapped
/// at creation (`MAP_WRITE | COPY_SRC`), written on CPU, copied into the
/// destination buffer, then re-mapped asynchronously — the slot re-enters the
/// free pool only once the GPU has finished every operation recorded against
/// it (F13).
struct StagingSlot {
    buffer: wgpu::Buffer,
    /// Allocated size, a multiple of [`wgpu::COPY_BUFFER_ALIGNMENT`]; a slot
    /// serves any request `<= size`.
    size: u64,
    /// Flipped to `true` by the re-map callback once the GPU is done.
    available: Arc<AtomicBool>,
}

/// Pool of staging slots for one destination buffer (vertex or index).
///
/// Slots recycle across frames: in steady state the pool stabilizes at a
/// couple of slots (bounded by frames in flight), so the present path
/// allocates no staging buffer per frame — the F13 regression test watches
/// [`Self::allocations`] stop growing.
struct StagingRing {
    slots: Vec<StagingSlot>,
    /// Lifetime total of buffers created — steady-state frames must not grow
    /// this (F13 regression seam). Survives device loss: after a rebuild the
    /// ring is empty and new slots count again.
    allocations: u64,
}

impl StagingRing {
    const fn new() -> Self {
        Self {
            slots: Vec::new(),
            allocations: 0,
        }
    }

    /// Acquire a slot able to carry `size` bytes, marked busy, with its
    /// buffer mapped for writing. Reuses the first free slot big enough,
    /// else creates one (counted in [`Self::allocations`]). Returns a clone
    /// of the slot handle — `wgpu::Buffer` is a reference-counted handle, so
    /// this does not allocate.
    fn acquire(&mut self, device: &wgpu::Device, size: u64) -> (wgpu::Buffer, Arc<AtomicBool>) {
        let size = size.next_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT);
        if let Some(slot) = self
            .slots
            .iter()
            .find(|slot| slot.available.load(Ordering::Relaxed) && slot.size >= size)
        {
            slot.available.store(false, Ordering::Relaxed);
            return (slot.buffer.clone(), Arc::clone(&slot.available));
        }
        self.allocations += 1;
        self.slots.push(StagingSlot {
            buffer: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("egui_geometry_staging"),
                usage: wgpu::BufferUsages::MAP_WRITE | wgpu::BufferUsages::COPY_SRC,
                size,
                mapped_at_creation: true,
            }),
            size,
            available: Arc::new(AtomicBool::new(false)),
        });
        let slot = self.slots.last().expect("slot just pushed");
        (slot.buffer.clone(), Arc::clone(&slot.available))
    }

    /// Schedule the slot's return to the free pool: unmap it (the buffer must
    /// be Idle at submit time — wgpu rejects mapped/waiting buffers in
    /// submitted commands) and record a deferred re-map on `encoder`, which
    /// runs once this encoder's submission completes; the `available` flag
    /// flips then. The deferred action needs a `device.poll` to run —
    /// [`crate::surface::presenter::PreviewPresenter`] polls after each
    /// submit. A failed re-map (buffer destroyed mid-flight, e.g. device
    /// loss) leaves the slot out of the pool: bounded, and the rings are
    /// cleared on device loss anyway.
    fn release(encoder: &wgpu::CommandEncoder, buffer: &wgpu::Buffer, available: Arc<AtomicBool>) {
        buffer.unmap();
        encoder.map_buffer_on_submit(buffer, wgpu::MapMode::Write, .., move |res| {
            if res.is_ok() {
                available.store(true, Ordering::Relaxed);
            }
        });
    }
}

/// In-house egui 0.35 → wgpu 31.0.1 renderer for the GreenCam studio shell.
///
/// Lifecycle: [`Self::new`] on the shared `greencam-gpu` device/queue, then
/// per frame [`Self::prepare`] + [`Self::encode`] with the tessellated
/// `ClippedPrimitive`s. On device loss the owner calls
/// [`Self::rebuild_on_device_lost`] (which re-uploads the entire CPU shadow)
/// and rebinds all three preview slots via [`Self::bind_external_texture`].
pub struct EguiWgpu31Renderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    target_format: wgpu::TextureFormat,
    state: GpuState,

    /// Last uniform content pushed to the GPU (skip redundant writes).
    previous_uniforms: Uniforms,

    // --- CPU-resident state (survives device loss) ---
    /// Per-frame geometry slices into the vertex/index buffers.
    vertex_slices: Vec<Range<usize>>,
    index_slices: Vec<Range<usize>>,
    /// Grown-once scratch for packing tessellated vertices/indices.
    vertex_scratch: Vec<u8>,
    index_scratch: Vec<u8>,
    vertex_capacity: u64,
    index_capacity: u64,
    /// Mapped staging rings carrying the tessellated geometry (F13): slots
    /// recycle across frames instead of a fresh staging buffer per call.
    vertex_staging: StagingRing,
    index_staging: StagingRing,
    /// Managed egui textures, GPU side (cleared on device loss; the shadow
    /// below is the source of truth and is re-uploaded).
    textures: HashMap<TextureId, GpuTexture>,
    /// CPU shadow map of every live managed egui texture.
    shadow: HashMap<TextureId, ShadowedTexture>,
    samplers: HashMap<TextureOptions, wgpu::Sampler>,

    /// External textures: preview slots (`User(0..=2)`) + registered native
    /// textures. Bind groups only; cleared on device loss (owner rebinds).
    user_bind_groups: HashMap<TextureId, wgpu::BindGroup>,
    next_user_texture_id: u64,
    /// Per-draw horizontal UV mirror state for the preview quads.
    preview_mirror: [bool; PREVIEW_SLOT_COUNT],
}

impl EguiWgpu31Renderer {
    /// Creates the renderer on a shared `greencam-gpu` device/queue.
    ///
    /// `target_format` must be a **non-sRGB** format (`Rgba8Unorm` or
    /// `Bgra8Unorm`, spec §6.6): the renderer blends sRGB-encoded egui bytes
    /// in gamma space and writes them straight through.
    ///
    /// Infallible: every wgpu resource created here is itself infallible
    /// (matching `UiRendererBackend`'s error-free contract).
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target_format: wgpu::TextureFormat,
    ) -> Self {
        Self {
            device: device.clone(),
            queue: queue.clone(),
            target_format,
            previous_uniforms: Uniforms {
                screen_size: [0.0; 2],
                _pad: [0.0; 2],
            },
            state: GpuState::create(
                device,
                &Uniforms {
                    screen_size: [0.0; 2],
                    _pad: [0.0; 2],
                },
                INITIAL_VERTEX_CAPACITY,
                INITIAL_INDEX_CAPACITY,
                target_format,
            ),
            vertex_slices: Vec::new(),
            index_slices: Vec::new(),
            vertex_scratch: Vec::new(),
            index_scratch: Vec::new(),
            vertex_capacity: INITIAL_VERTEX_CAPACITY,
            index_capacity: INITIAL_INDEX_CAPACITY,
            vertex_staging: StagingRing::new(),
            index_staging: StagingRing::new(),
            textures: HashMap::new(),
            shadow: HashMap::new(),
            samplers: HashMap::new(),
            user_bind_groups: HashMap::new(),
            next_user_texture_id: PREVIEW_SLOT_COUNT as u64,
            preview_mirror: [false; PREVIEW_SLOT_COUNT],
        }
    }

    // ------------------------------------------------------------------
    // Texture management (incremental deltas + CPU shadow)
    // ------------------------------------------------------------------

    /// Applies one frame's [`TexturesDelta`] (partial **and** full updates)
    /// to the GPU textures and keeps the CPU shadow in sync. Call before
    /// [`Self::encode`]. Freed ids drop both the GPU texture and the shadow
    /// entry.
    pub fn prepare(&mut self, textures_delta: &TexturesDelta) -> Result<(), RendererError> {
        for (id, delta) in &textures_delta.set {
            // egui's TextureManager only deltas Managed ids; User ids are
            // bound explicitly (preview slots / registered natives).
            if matches!(id, TextureId::Managed(_)) {
                self.update_managed_texture(*id, delta)?;
            }
        }
        for id in &textures_delta.free {
            self.free_texture(*id);
        }
        Ok(())
    }

    fn update_managed_texture(
        &mut self,
        id: TextureId,
        delta: &egui::epaint::ImageDelta,
    ) -> Result<(), RendererError> {
        let width = delta.image.width() as u32;
        let height = delta.image.height() as u32;
        if width == 0 || height == 0 {
            return Err(RendererError::ZeroSizedTexture(id));
        }
        let bytes = image_to_rgba8(&delta.image);
        let extent = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let data_layout = || wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(4 * width),
            rows_per_image: Some(height),
        };

        match delta.pos {
            Some(pos) => {
                // Partial update: patch the existing texture + shadow.
                let options_changed = self
                    .textures
                    .get(&id)
                    .is_some_and(|entry| entry.options != delta.options);
                if options_changed {
                    let sampler = self.sampler_for(delta.options);
                    let view = self.textures.get(&id).map(|entry| {
                        entry
                            .texture
                            .create_view(&wgpu::TextureViewDescriptor::default())
                    });
                    if let Some(view) = view {
                        let bind_group = self.make_texture_bind_group(&view, &sampler);
                        if let Some(entry) = self.textures.get_mut(&id) {
                            entry.bind_group = bind_group;
                            entry.options = delta.options;
                        }
                    }
                }
                let entry = self
                    .textures
                    .get_mut(&id)
                    .ok_or(RendererError::PartialUpdateBeforeAllocation(id))?;
                self.queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &entry.texture,
                        mip_level: 0,
                        origin: wgpu::Origin3d {
                            x: pos[0] as u32,
                            y: pos[1] as u32,
                            z: 0,
                        },
                        aspect: wgpu::TextureAspect::All,
                    },
                    &bytes,
                    data_layout(),
                    extent,
                );
                if let Some(shadow) = self.shadow.get_mut(&id) {
                    patch_shadow(shadow, pos, &bytes, width);
                    // F34: the shadow must carry the delta's options too —
                    // `rebuild_on_device_lost` builds its sampler from
                    // `shadowed.options`, so a stale shadow would silently
                    // revert the options change across a TDR rebuild.
                    shadow.options = delta.options;
                }
            }
            None => {
                // Full update: allocate/reallocate at exactly the delta size
                // (glyph UVs are normalized by the CPU atlas size).
                let recreate = self
                    .textures
                    .get(&id)
                    .is_none_or(|entry| entry.size != [width, height]);
                if recreate {
                    if let Some(old) = self.textures.remove(&id) {
                        old.texture.destroy();
                    }
                    let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                        label: Some(&format!("egui_texid_{id:?}")),
                        size: extent,
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        texture_binding_view_dimension: None,
                        format: wgpu::TextureFormat::Rgba8Unorm,
                        // COPY_SRC keeps the atlas readback-verifiable in the
                        // TDR re-upload test (same pattern as greencam-gpu).
                        usage: wgpu::TextureUsages::TEXTURE_BINDING
                            | wgpu::TextureUsages::COPY_DST
                            | wgpu::TextureUsages::COPY_SRC,
                        view_formats: &[wgpu::TextureFormat::Rgba8Unorm],
                    });
                    let sampler = self.sampler_for(delta.options);
                    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
                    let bind_group = self.make_texture_bind_group(&view, &sampler);
                    self.queue.write_texture(
                        wgpu::TexelCopyTextureInfo {
                            texture: &texture,
                            mip_level: 0,
                            origin: wgpu::Origin3d::ZERO,
                            aspect: wgpu::TextureAspect::All,
                        },
                        &bytes,
                        data_layout(),
                        extent,
                    );
                    self.textures.insert(
                        id,
                        GpuTexture {
                            texture,
                            bind_group,
                            options: delta.options,
                            size: [width, height],
                        },
                    );
                    self.shadow.insert(
                        id,
                        ShadowedTexture {
                            size: [width, height],
                            pixels: bytes,
                            options: delta.options,
                        },
                    );
                } else {
                    if self
                        .textures
                        .get(&id)
                        .is_some_and(|entry| entry.options != delta.options)
                    {
                        let sampler = self.sampler_for(delta.options);
                        let view = self.textures.get(&id).map(|entry| {
                            entry
                                .texture
                                .create_view(&wgpu::TextureViewDescriptor::default())
                        });
                        if let Some(view) = view {
                            let bind_group = self.make_texture_bind_group(&view, &sampler);
                            if let Some(entry) = self.textures.get_mut(&id) {
                                entry.bind_group = bind_group;
                                entry.options = delta.options;
                            }
                        }
                    }
                    let entry = self
                        .textures
                        .get_mut(&id)
                        .expect("recreate=false implies presence");
                    self.queue.write_texture(
                        wgpu::TexelCopyTextureInfo {
                            texture: &entry.texture,
                            mip_level: 0,
                            origin: wgpu::Origin3d::ZERO,
                            aspect: wgpu::TextureAspect::All,
                        },
                        &bytes,
                        data_layout(),
                        extent,
                    );
                    if let Some(shadow) = self.shadow.get_mut(&id) {
                        shadow.pixels = bytes;
                        shadow.options = delta.options;
                    }
                }
            }
        }
        Ok(())
    }

    /// Drops a managed texture from both the GPU map and the CPU shadow.
    pub fn free_texture(&mut self, id: TextureId) {
        if let Some(entry) = self.textures.remove(&id) {
            entry.texture.destroy();
        }
        self.shadow.remove(&id);
        self.user_bind_groups.remove(&id);
    }

    fn sampler_for(&mut self, options: TextureOptions) -> wgpu::Sampler {
        if let Some(sampler) = self.samplers.get(&options) {
            return sampler.clone();
        }
        let sampler = self.device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("egui_sampler"),
            mag_filter: filter_mode(options.magnification),
            min_filter: filter_mode(options.minification),
            address_mode_u: address_mode(options.wrap_mode),
            address_mode_v: address_mode(options.wrap_mode),
            ..Default::default()
        });
        self.samplers.insert(options, sampler.clone());
        sampler
    }

    fn make_texture_bind_group(
        &self,
        view: &wgpu::TextureView,
        sampler: &wgpu::Sampler,
    ) -> wgpu::BindGroup {
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("egui_texture_bind_group"),
            layout: &self.state.texture_bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
            ],
        })
    }

    // ------------------------------------------------------------------
    // Preview slots (pre-bound; zero per-frame create_bind_group)
    // ------------------------------------------------------------------

    /// Binds an external preview texture to `slot` (re)created by
    /// `greencam-gpu`. Creates the slot's bind group **now** — the present
    /// path never calls `create_bind_group`. The slot becomes addressable
    /// from egui meshes as [`preview_texture_id(slot)`].
    ///
    /// Signature matches `greencam_ui::surface::UiRendererBackend::
    /// bind_external_texture` so the Task-11 wrapper delegates directly.
    pub fn bind_external_texture(&mut self, slot: PreviewSlot, view: &wgpu::TextureView) {
        let bind_group = self.make_texture_bind_group(view, &self.state.preview_sampler);
        self.user_bind_groups
            .insert(preview_texture_id(slot), bind_group);
    }

    /// Registers an arbitrary native `Rgba8Unorm` texture view (stickers,
    /// plugin previews) as an egui-drawable `TextureId::User`. Ids `0..=2`
    /// are reserved for the preview slots, so this hands out ids from 3 up.
    pub fn register_user_texture(
        &mut self,
        view: &wgpu::TextureView,
        filter: wgpu::FilterMode,
    ) -> TextureId {
        let sampler = self.device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("egui_user_sampler"),
            mag_filter: filter,
            min_filter: filter,
            ..Default::default()
        });
        let bind_group = self.make_texture_bind_group(view, &sampler);
        let id = TextureId::User(self.next_user_texture_id);
        self.next_user_texture_id = self.next_user_texture_id.saturating_add(1);
        self.user_bind_groups.insert(id, bind_group);
        id
    }

    /// Sets the per-draw horizontal UV mirror state for a preview quad
    /// (`Mirror Preview`). Pure CPU state: the draw picks the
    /// `vs_main_mirrored` pipeline variant — no GPU resources touched.
    pub fn set_preview_mirror(&mut self, slot: PreviewSlot, mirrored: bool) {
        self.preview_mirror[slot as usize] = mirrored;
    }

    /// Current mirror state for `slot`.
    pub fn preview_mirror(&self, slot: PreviewSlot) -> bool {
        self.preview_mirror[slot as usize]
    }

    // ------------------------------------------------------------------
    // Device loss / TDR
    // ------------------------------------------------------------------

    /// Rebuilds all GPU state onto a fresh `wgpu::Device` after device loss
    /// and **re-uploads every CPU-shadowed egui texture** (font atlas and
    /// loaded images) from the shadow map. External textures (the 3 preview
    /// slots + registered natives) belonged to the lost device: they are
    /// dropped here and the owner must rebind them — spec §6.6 TDR sync
    /// calls [`Self::bind_external_texture`] for all three slots right after
    /// this returns. Mirror flags and the shadow survive untouched.
    ///
    /// Infallible (matching `UiRendererBackend::rebuild_on_device_lost`):
    /// every wgpu call on this path is itself infallible.
    pub fn rebuild_on_device_lost(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target_format: wgpu::TextureFormat,
    ) {
        self.device = device.clone();
        self.queue = queue.clone();
        self.target_format = target_format;

        // Everything below belonged to the lost device.
        self.textures.clear();
        self.user_bind_groups.clear();
        self.samplers.clear();
        self.vertex_slices.clear();
        self.index_slices.clear();
        // Staging slots belonged to the lost device too; the rings refill on
        // the new device (the allocation counter keeps counting).
        self.vertex_staging.slots.clear();
        self.index_staging.slots.clear();
        self.state = GpuState::create(
            &self.device,
            &self.previous_uniforms,
            self.vertex_capacity,
            self.index_capacity,
            target_format,
        );

        // Re-upload the full CPU shadow onto the new device. The shadow is
        // the source of truth; cloning the entries keeps the borrow checker
        // happy and costs one memcpy per texture per (rare) TDR event.
        let shadows: Vec<(TextureId, ShadowedTexture)> = self
            .shadow
            .iter()
            .map(|(id, shadowed)| (*id, shadowed.clone()))
            .collect();
        for (id, shadowed) in shadows {
            let sampler = self.sampler_for(shadowed.options);
            let extent = wgpu::Extent3d {
                width: shadowed.size[0],
                height: shadowed.size[1],
                depth_or_array_layers: 1,
            };
            let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some(&format!("egui_texid_{id:?}_tdr")),
                size: extent,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                texture_binding_view_dimension: None,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_DST
                    | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[wgpu::TextureFormat::Rgba8Unorm],
            });
            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &shadowed.pixels,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(4 * shadowed.size[0]),
                    rows_per_image: Some(shadowed.size[1]),
                },
                extent,
            );
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            let bind_group = self.make_texture_bind_group(&view, &sampler);
            self.textures.insert(
                id,
                GpuTexture {
                    texture,
                    bind_group,
                    options: shadowed.options,
                    size: shadowed.size,
                },
            );
        }
    }

    // ------------------------------------------------------------------
    // Present path
    // ------------------------------------------------------------------

    /// Encodes the egui pass onto `encoder` against `target_view`.
    ///
    /// `paint_jobs` are the [`ClippedPrimitive`]s from
    /// `egui::Context::tessellate`. Per primitive the scissor is clamped via
    /// [`clamp_scissor`] (OPEN-UI-5) and zero-area rects are skipped; the
    /// pipeline/bind groups are the pre-created ones — the only GPU resources
    /// created here are first-time [`StagingRing`] slots (F13: recycled
    /// across frames, none per frame in steady state).
    pub fn encode(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        target_view: &wgpu::TextureView,
        paint_jobs: &[ClippedPrimitive],
        screen: &ScreenDescriptor,
        clear_color: wgpu::Color,
    ) -> Result<(), RendererError> {
        self.update_uniforms(screen);
        self.upload_geometry(encoder, paint_jobs)?;

        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("egui_ui_pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(clear_color),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_viewport(
            0.0,
            0.0,
            screen.size_in_pixels[0] as f32,
            screen.size_in_pixels[1] as f32,
            0.0,
            1.0,
        );
        // Bound scissors to the actual render target as well as the caller's
        // screen descriptor so a lagging swapchain texture during resize can
        // never violate wgpu's set_scissor_rect validation.
        let target_size = target_view.texture().size();
        let scissor_bounds = [
            screen.size_in_pixels[0].min(target_size.width),
            screen.size_in_pixels[1].min(target_size.height),
        ];

        let mut index_slices = self.index_slices.iter();
        let mut vertex_slices = self.vertex_slices.iter();

        for ClippedPrimitive {
            clip_rect,
            primitive,
        } in paint_jobs
        {
            // This renderer has no paint-callback support: callbacks push no
            // geometry slices, so skipping them keeps the iterators aligned.
            let Primitive::Mesh(mesh) = primitive else {
                continue;
            };
            // Slices exist for every mesh (even skipped draws) — consume.
            let index_slice = index_slices
                .next()
                .expect("upload_geometry must precede encode");
            let vertex_slice = vertex_slices
                .next()
                .expect("upload_geometry must precede encode");

            let Some([x, y, width, height]) =
                clamp_scissor(clip_rect, screen.pixels_per_point, scissor_bounds)
            else {
                continue; // zero-area after clamp: skip (OPEN-UI-5)
            };
            pass.set_scissor_rect(x, y, width, height);

            let Some(bind_group) = self.resolve_bind_group(mesh.texture_id) else {
                continue; // missing texture: skip draw, slices already consumed
            };
            let pipeline = if self.is_mirrored(mesh.texture_id) {
                &self.state.pipeline_mirrored
            } else {
                &self.state.pipeline
            };
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &self.state.uniform_bind_group, &[]);
            pass.set_bind_group(1, bind_group, &[]);
            pass.set_index_buffer(
                self.state
                    .index_buffer
                    .slice(index_slice.start as u64..index_slice.end as u64),
                wgpu::IndexFormat::Uint32,
            );
            pass.set_vertex_buffer(
                0,
                self.state
                    .vertex_buffer
                    .slice(vertex_slice.start as u64..vertex_slice.end as u64),
            );
            pass.draw_indexed(0..mesh.indices.len() as u32, 0, 0..1);
        }
        Ok(())
    }

    fn update_uniforms(&mut self, screen: &ScreenDescriptor) {
        let uniforms = Uniforms {
            screen_size: screen.screen_size_in_points(),
            _pad: [0.0; 2],
        };
        if uniforms != self.previous_uniforms {
            self.queue
                .write_buffer(&self.state.uniform_buffer, 0, &uniforms.bytes());
            self.previous_uniforms = uniforms;
        }
    }

    /// Packs the tessellated geometry into the (grown-once) vertex/index
    /// buffers through the mapped staging rings ([`StagingRing`]), recording
    /// per-mesh slices for `encode`. No staging buffer is allocated per call:
    /// slots recycle once the GPU has read them (F13).
    fn upload_geometry(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        paint_jobs: &[ClippedPrimitive],
    ) -> Result<(), RendererError> {
        self.vertex_slices.clear();
        self.index_slices.clear();

        let vertex_count = paint_jobs
            .iter()
            .fold(0usize, |acc, cp| match &cp.primitive {
                Primitive::Mesh(mesh) => acc + mesh.vertices.len(),
                Primitive::Callback(_) => acc,
            });
        let index_count = paint_jobs
            .iter()
            .fold(0usize, |acc, cp| match &cp.primitive {
                Primitive::Mesh(mesh) => acc + mesh.indices.len(),
                Primitive::Callback(_) => acc,
            });

        if vertex_count > 0 {
            let vertex_stride = std::mem::size_of::<Vertex>();
            self.vertex_scratch.clear();
            self.vertex_scratch
                .reserve(vertex_count.saturating_mul(vertex_stride));
            for cp in paint_jobs {
                if let Primitive::Mesh(mesh) = &cp.primitive {
                    let base = self.vertex_scratch.len();
                    self.vertex_scratch
                        .resize(base + mesh.vertices.len() * vertex_stride, 0);
                    for (i, vertex) in mesh.vertices.iter().enumerate() {
                        write_vertex(&mut self.vertex_scratch, base + i * vertex_stride, vertex);
                    }
                    self.vertex_slices
                        .push(base..base + mesh.vertices.len() * vertex_stride);
                }
            }
            let required = self.vertex_scratch.len() as u64;
            debug_assert!(required.is_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT));
            if self.vertex_capacity < required {
                self.vertex_capacity = (self.vertex_capacity * 2).max(required);
                self.state.vertex_buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("egui_vertex_buffer"),
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    size: self.vertex_capacity,
                    mapped_at_creation: false,
                });
            }
            let (staging, available) = self.vertex_staging.acquire(&self.device, required);
            {
                // Map only the `required` prefix: a recycled slot can be
                // LARGER than `required` (ring contract — "a slot serves any
                // request <= size"), and `BufferViewMut::copy_from_slice`
                // demands an exact-length match. The copy below reads exactly
                // `required` bytes, so the slot's stale tail is never read.
                let mut dst = staging
                    .get_mapped_range_mut(..required)
                    .map_err(|_| RendererError::StagingWriteFailed("vertices"))?;
                dst.copy_from_slice(&self.vertex_scratch);
            }
            encoder.copy_buffer_to_buffer(&staging, 0, &self.state.vertex_buffer, 0, required);
            StagingRing::release(encoder, &staging, available);
        }

        if index_count > 0 {
            let index_stride = std::mem::size_of::<u32>();
            self.index_scratch.clear();
            self.index_scratch
                .reserve(index_count.saturating_mul(index_stride));
            for cp in paint_jobs {
                if let Primitive::Mesh(mesh) = &cp.primitive {
                    let base = self.index_scratch.len();
                    self.index_scratch
                        .resize(base + mesh.indices.len() * index_stride, 0);
                    for (i, index) in mesh.indices.iter().enumerate() {
                        self.index_scratch[base + i * index_stride..base + (i + 1) * index_stride]
                            .copy_from_slice(&index.to_le_bytes());
                    }
                    self.index_slices
                        .push(base..base + mesh.indices.len() * index_stride);
                }
            }
            let required = self.index_scratch.len() as u64;
            debug_assert!(required.is_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT));
            if self.index_capacity < required {
                self.index_capacity = (self.index_capacity * 2).max(required);
                self.state.index_buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("egui_index_buffer"),
                    usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
                    size: self.index_capacity,
                    mapped_at_creation: false,
                });
            }
            let (staging, available) = self.index_staging.acquire(&self.device, required);
            {
                // Map only the `required` prefix — a recycled slot can be
                // larger than `required` (same contract as the vertex ring).
                let mut dst = staging
                    .get_mapped_range_mut(..required)
                    .map_err(|_| RendererError::StagingWriteFailed("indices"))?;
                dst.copy_from_slice(&self.index_scratch);
            }
            encoder.copy_buffer_to_buffer(&staging, 0, &self.state.index_buffer, 0, required);
            StagingRing::release(encoder, &staging, available);
        }
        Ok(())
    }

    fn resolve_bind_group(&self, id: TextureId) -> Option<&wgpu::BindGroup> {
        self.textures
            .get(&id)
            .map(|entry| &entry.bind_group)
            .or_else(|| self.user_bind_groups.get(&id))
    }

    fn is_mirrored(&self, id: TextureId) -> bool {
        match id {
            TextureId::User(n) if n < PREVIEW_SLOT_COUNT as u64 => self.preview_mirror[n as usize],
            _ => false,
        }
    }

    // ------------------------------------------------------------------
    // Diagnostics / test seams
    // ------------------------------------------------------------------

    /// Sorted ids of every CPU-shadowed managed texture (the TDR contract:
    /// all of them are re-uploaded by [`Self::rebuild_on_device_lost`]).
    pub fn shadowed_texture_ids(&self) -> Vec<TextureId> {
        let mut ids: Vec<TextureId> = self.shadow.keys().copied().collect();
        ids.sort_unstable();
        ids
    }

    /// CPU-shadow RGBA8 bytes of a managed texture (`None` if not shadowed).
    pub fn shadow_pixels(&self, id: TextureId) -> Option<&[u8]> {
        self.shadow.get(&id).map(|s| s.pixels.as_slice())
    }

    /// Test seam (F34): the CPU shadow's `TextureOptions` for a managed id —
    /// the source [`Self::rebuild_on_device_lost`] re-uploads with.
    pub fn shadowed_texture_options(&self, id: TextureId) -> Option<TextureOptions> {
        self.shadow.get(&id).map(|s| s.options)
    }

    /// GPU texture of a managed id on the *current* device (test seam for
    /// the TDR re-upload assertion).
    pub fn gpu_texture(&self, id: TextureId) -> Option<&wgpu::Texture> {
        self.textures.get(&id).map(|entry| &entry.texture)
    }

    /// `[width, height]` of a managed GPU texture on the current device.
    pub fn gpu_texture_size(&self, id: TextureId) -> Option<[u32; 2]> {
        self.textures.get(&id).map(|entry| entry.size)
    }

    /// Lifetime total of staging buffers created for the geometry rings (F13
    /// regression seam: steady-state frames must not grow this).
    pub fn staging_allocations(&self) -> u64 {
        self.vertex_staging.allocations + self.index_staging.allocations
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Packs `ColorImage` pixels into RGBA8 bytes. Safe, no `unsafe`: `Color32`
/// exposes its four bytes via accessors; `bytemuck` is not a dependency of
/// this crate (egui's optional `bytemuck` feature stays off), so the packing
/// is an explicit byte loop.
fn image_to_rgba8(image: &ImageData) -> Vec<u8> {
    // `ImageData` has exactly one variant — the pattern is irrefutable.
    let ImageData::Color(color) = image;
    let mut bytes = Vec::with_capacity(color.pixels.len() * 4);
    for pixel in &color.pixels {
        bytes.push(pixel.r());
        bytes.push(pixel.g());
        bytes.push(pixel.b());
        bytes.push(pixel.a());
    }
    bytes
}

/// Copies a partial-delta patch into the shadow's full-size buffer.
fn patch_shadow(shadow: &mut ShadowedTexture, pos: [usize; 2], bytes: &[u8], width: u32) {
    let stride = 4 * shadow.size[0] as usize; // bytes per full-texture row
    let row_bytes = 4 * width as usize;
    if row_bytes == 0 || bytes.is_empty() {
        return;
    }
    let rows = bytes.len() / row_bytes;
    for row in 0..rows {
        let src = row * row_bytes;
        let dst = (pos[1] + row) * stride + 4 * pos[0];
        if dst + row_bytes <= shadow.pixels.len() && src + row_bytes <= bytes.len() {
            shadow.pixels[dst..dst + row_bytes].copy_from_slice(&bytes[src..src + row_bytes]);
        }
    }
}

fn write_vertex(dst: &mut [u8], offset: usize, vertex: &Vertex) {
    dst[offset..offset + 4].copy_from_slice(&vertex.pos.x.to_le_bytes());
    dst[offset + 4..offset + 8].copy_from_slice(&vertex.pos.y.to_le_bytes());
    dst[offset + 8..offset + 12].copy_from_slice(&vertex.uv.x.to_le_bytes());
    dst[offset + 12..offset + 16].copy_from_slice(&vertex.uv.y.to_le_bytes());
    dst[offset + 16] = vertex.color.r();
    dst[offset + 17] = vertex.color.g();
    dst[offset + 18] = vertex.color.b();
    dst[offset + 19] = vertex.color.a();
}

fn filter_mode(filter: egui::epaint::textures::TextureFilter) -> wgpu::FilterMode {
    match filter {
        egui::epaint::textures::TextureFilter::Nearest => wgpu::FilterMode::Nearest,
        egui::epaint::textures::TextureFilter::Linear => wgpu::FilterMode::Linear,
    }
}

fn address_mode(wrap: egui::epaint::textures::TextureWrapMode) -> wgpu::AddressMode {
    match wrap {
        egui::epaint::textures::TextureWrapMode::ClampToEdge => wgpu::AddressMode::ClampToEdge,
        egui::epaint::textures::TextureWrapMode::Repeat => wgpu::AddressMode::Repeat,
        egui::epaint::textures::TextureWrapMode::MirroredRepeat => wgpu::AddressMode::MirrorRepeat,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::emath::{pos2, vec2};
    use egui::epaint::{Color32, ColorImage, ImageDelta, Mesh};
    use greencam_gpu::GpuContext;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::task::{Context, Poll, Waker};

    // ------------------------------------------------------------------
    // Helpers
    // ------------------------------------------------------------------

    fn make_image_data(width: usize, height: usize, color: Color32) -> ImageData {
        ImageData::Color(Arc::new(ColorImage::filled([width, height], color)))
    }

    fn rgba8_of(pixels: &[Color32]) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(pixels.len() * 4);
        for p in pixels {
            bytes.extend_from_slice(&[p.r(), p.g(), p.b(), p.a()]);
        }
        bytes
    }

    /// A full-target quad whose UVs span exactly 0..1: with the quad covering
    /// the whole target at 1:1 scale, every target pixel center samples
    /// exactly one source texel center, so the round-trip is bit-exact.
    fn preview_quad_jobs(texture_id: TextureId, size_px: [u32; 2]) -> Vec<ClippedPrimitive> {
        let [w, h] = size_px;
        let white = Color32::from_rgba_unmultiplied(255, 255, 255, 255);
        vec![ClippedPrimitive {
            clip_rect: Rect::from_min_max(pos2(0.0, 0.0), pos2(w as f32, h as f32)),
            primitive: Primitive::Mesh(Mesh {
                indices: vec![0, 1, 2, 2, 1, 3],
                vertices: vec![
                    Vertex {
                        pos: pos2(0.0, 0.0),
                        uv: pos2(0.0, 0.0),
                        color: white,
                    },
                    Vertex {
                        pos: pos2(w as f32, 0.0),
                        uv: pos2(1.0, 0.0),
                        color: white,
                    },
                    Vertex {
                        pos: pos2(0.0, h as f32),
                        uv: pos2(0.0, 1.0),
                        color: white,
                    },
                    Vertex {
                        pos: pos2(w as f32, h as f32),
                        uv: pos2(1.0, 1.0),
                        color: white,
                    },
                ],
                texture_id,
            }),
        }]
    }

    /// Reads a `Rgba8Unorm` texture back to CPU bytes (same poll/map pattern
    /// as `greencam-gpu`'s texture readback tests).
    fn readback_rgba8(ctx: &GpuContext, texture: &wgpu::Texture, size: [u32; 2]) -> Vec<u8> {
        let [width, height] = size;
        let device = ctx.device();
        let queue = ctx.queue();
        let stride =
            (width as usize * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize);
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("egui-test-readback"),
            size: (stride * height as usize) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("egui-test-readback-encoder"),
        });
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(stride as u32),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        queue.submit([encoder.finish()]);

        let ready = Arc::new(AtomicBool::new(false));
        let ready_cb = Arc::clone(&ready);
        let (tx, rx) = std::sync::mpsc::channel();
        readback
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |res| {
                ready_cb.store(true, Ordering::Release);
                let _ = tx.send(res);
            });
        while !ready.load(Ordering::Acquire) {
            let _ = device.poll(wgpu::PollType::Poll);
        }
        rx.recv().expect("map callback").expect("map ok");

        let mapped = readback.slice(..).get_mapped_range().expect("mapped");
        let mut pixels = Vec::with_capacity(width as usize * height as usize * 4);
        for y in 0..height as usize {
            pixels.extend_from_slice(&mapped[y * stride..y * stride + width as usize * 4]);
        }
        drop(mapped);
        readback.unmap();
        pixels
    }

    /// Resolves a popped wgpu error-scope future synchronously (bounded).
    fn pop_validation_error(
        device: &wgpu::Device,
        scope: wgpu::ErrorScopeGuard,
    ) -> Option<wgpu::Error> {
        use std::future::Future as _;
        let waker = Waker::noop();
        let mut cx = Context::from_waker(waker);
        let mut future = std::pin::pin!(scope.pop());
        for _ in 0..1000 {
            if let Poll::Ready(err) = future.as_mut().poll(&mut cx) {
                return err;
            }
            let _ = device.poll(wgpu::PollType::Poll);
        }
        panic!("wgpu error-scope future never resolved");
    }

    fn offscreen_target(ctx: &GpuContext, size: [u32; 2]) -> wgpu::Texture {
        ctx.device().create_texture(&wgpu::TextureDescriptor {
            label: Some("egui-test-target"),
            size: wgpu::Extent3d {
                width: size[0],
                height: size[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            texture_binding_view_dimension: None,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::COPY_DST,
            view_formats: &[wgpu::TextureFormat::Rgba8Unorm],
        })
    }

    // ------------------------------------------------------------------
    // (a) egui_ui.wgsl compiles cleanly
    // ------------------------------------------------------------------

    #[test]
    fn egui_ui_wgsl_compiles_cleanly() {
        let ctx = GpuContext::new_headless().expect("headless wgpu context");
        let device = ctx.device();
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let _renderer =
            EguiWgpu31Renderer::new(device, ctx.queue(), wgpu::TextureFormat::Rgba8Unorm);
        // Shader module + both pipeline variants (vs_main / vs_main_mirrored /
        // fs_main) compile inside the scope; any naga/wgpu validation error
        // surfaces here.
        let error = pop_validation_error(device, scope);
        assert!(error.is_none(), "egui_ui.wgsl validation error: {error:?}");
    }

    // ------------------------------------------------------------------
    // (b) golden color round-trip: bit-identical preview pixel + UV mirror
    // ------------------------------------------------------------------

    #[test]
    fn golden_preview_pixel_roundtrips_bit_identical() {
        let ctx = GpuContext::new_headless().expect("headless wgpu context");
        // Non-sRGB target (spec §6.6). wgpu 31 has no `is_srgb()`; the
        // Rgba8Unorm/Bgra8Unorm variants are the gamma-space formats by
        // definition.
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let mut renderer = EguiWgpu31Renderer::new(ctx.device(), ctx.queue(), format);

        // Asymmetric 4×4 sRGB-encoded preview: cols 0-1 accent green,
        // cols 2-3 state warn amber (both from theme.rs tokens).
        let green = Color32::from_rgb(0x16, 0xA3, 0x66);
        let amber = Color32::from_rgb(0xD9, 0x77, 0x06);
        let mut pixels = Vec::new();
        for _ in 0..4 {
            pixels.extend_from_slice(&[green; 2]);
            pixels.extend_from_slice(&[amber; 2]);
        }
        let preview_bytes = rgba8_of(&pixels);
        let preview = ctx.device().create_texture_with_data(
            ctx.queue(),
            &wgpu::TextureDescriptor {
                label: Some("golden-preview"),
                size: wgpu::Extent3d {
                    width: 4,
                    height: 4,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                texture_binding_view_dimension: None,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[wgpu::TextureFormat::Rgba8Unorm],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            &preview_bytes,
        );
        renderer.bind_external_texture(
            PreviewSlot::CameraBase,
            &preview.create_view(&wgpu::TextureViewDescriptor::default()),
        );

        let target = offscreen_target(&ctx, [4, 4]);
        let screen = ScreenDescriptor {
            size_in_pixels: [4, 4],
            pixels_per_point: 1.0,
        };
        let jobs = preview_quad_jobs(preview_texture_id(PreviewSlot::CameraBase), [4, 4]);

        let green_bytes = [0x16u8, 0xA3, 0x66, 0xFF];
        let amber_bytes = [0xD9u8, 0x77, 0x06, 0xFF];

        // Unmirrored: target cols 0-1 green, cols 2-3 amber — BIT-identical
        // (no double gamma encoding anywhere on the path).
        let mut encoder = ctx
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("golden-encode"),
            });
        renderer
            .encode(
                &mut encoder,
                &target.create_view(&wgpu::TextureViewDescriptor::default()),
                &jobs,
                &screen,
                wgpu::Color::BLACK,
            )
            .expect("encode");
        ctx.queue().submit([encoder.finish()]);
        let got = readback_rgba8(&ctx, &target, [4, 4]);
        for row in 0..4 {
            for col in 0..4 {
                let px = &got[(row * 4 + col) * 4..(row * 4 + col) * 4 + 4];
                let expected = if col < 2 { &green_bytes } else { &amber_bytes };
                assert_eq!(px, expected, "unmirrored row {row} col {col}");
            }
        }

        // Per-draw horizontal UV mirror: the same pre-bound slot flips U.
        renderer.set_preview_mirror(PreviewSlot::CameraBase, true);
        assert!(renderer.preview_mirror(PreviewSlot::CameraBase));
        let mut encoder = ctx
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("golden-encode-mirrored"),
            });
        renderer
            .encode(
                &mut encoder,
                &target.create_view(&wgpu::TextureViewDescriptor::default()),
                &jobs,
                &screen,
                wgpu::Color::BLACK,
            )
            .expect("encode mirrored");
        ctx.queue().submit([encoder.finish()]);
        let got = readback_rgba8(&ctx, &target, [4, 4]);
        for row in 0..4 {
            for col in 0..4 {
                let px = &got[(row * 4 + col) * 4..(row * 4 + col) * 4 + 4];
                let expected = if col < 2 { &amber_bytes } else { &green_bytes };
                assert_eq!(px, expected, "mirrored row {row} col {col}");
            }
        }
    }

    // ------------------------------------------------------------------
    // (b2) F13: the staging ring recycles slots — steady-state frames
    //      allocate no staging buffers. The pre-F13 path called
    //      `Queue::write_buffer_with` twice per frame, which allocated a
    //      fresh staging buffer on EVERY call.
    // ------------------------------------------------------------------

    /// One frame through the renderer: encode → submit → pace → poll. The
    /// poll is what fires the ring's re-map callbacks, exactly like
    /// `PreviewPresenter::present_payload` does in production.
    ///
    /// Pacing: production never runs more than one frame ahead of the GPU —
    /// the surface is configured with `desired_maximum_frame_latency: 1`, so
    /// `get_current_texture` blocks on the previous frame. A headless target
    /// has no such throttle: without it, a GPU slowed by other processes
    /// (e.g. the rest of `cargo test --workspace`) leaves every frame in
    /// flight, each one legitimately takes fresh slots, and the ring grows
    /// with GPU contention instead of with the code under test. Waiting on
    /// the previous submission (`in_flight`) restores the production bound.
    fn present_frame(
        renderer: &mut EguiWgpu31Renderer,
        ctx: &GpuContext,
        target: &wgpu::Texture,
        jobs: &[ClippedPrimitive],
        screen: &ScreenDescriptor,
        in_flight: &mut Option<wgpu::SubmissionIndex>,
    ) {
        let mut encoder = ctx
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("f13-frame"),
            });
        renderer
            .encode(
                &mut encoder,
                &target.create_view(&wgpu::TextureViewDescriptor::default()),
                jobs,
                screen,
                wgpu::Color::BLACK,
            )
            .expect("encode");
        let submitted = ctx.queue().submit([encoder.finish()]);
        if let Some(previous) = std::mem::replace(in_flight, submitted) {
            ctx.device()
                .poll(wgpu::PollType::Wait {
                    submission_index: Some(previous),
                    timeout: None,
                })
                .expect("previous frame completes");
        }
        let _ = ctx.device().poll(wgpu::PollType::Poll);
    }

    /// `count` identical full-target quads (overdraw) — grows the
    /// tessellated vertex/index payload without needing distinct textures.
    fn repeated_quad_jobs(
        texture_id: TextureId,
        count: usize,
        size_px: [u32; 2],
    ) -> Vec<ClippedPrimitive> {
        let one = preview_quad_jobs(texture_id, size_px);
        one.iter()
            .cycle()
            .take(count)
            .map(|cp| ClippedPrimitive {
                clip_rect: cp.clip_rect,
                primitive: match &cp.primitive {
                    Primitive::Mesh(mesh) => Primitive::Mesh(mesh.clone()),
                    Primitive::Callback(_) => unreachable!("preview_quad_jobs emits meshes"),
                },
            })
            .collect()
    }

    /// Solid-green 4×4 preview: every covered pixel must read back exactly
    /// the green texel (opaque premultiplied blend keeps overdraw exact).
    fn solid_preview(ctx: &GpuContext, label: &'static str) -> wgpu::Texture {
        let green = Color32::from_rgb(0x16, 0xA3, 0x66);
        let mut pixels = Vec::new();
        for _ in 0..16 {
            pixels.extend_from_slice(&[green; 4]);
        }
        ctx.device().create_texture_with_data(
            ctx.queue(),
            &wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: 4,
                    height: 4,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                texture_binding_view_dimension: None,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[wgpu::TextureFormat::Rgba8Unorm],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            &rgba8_of(&pixels),
        )
    }

    #[test]
    fn staging_ring_recycles_slots_in_steady_state() {
        let ctx = GpuContext::new_headless().expect("headless wgpu context");
        let mut renderer =
            EguiWgpu31Renderer::new(ctx.device(), ctx.queue(), wgpu::TextureFormat::Rgba8Unorm);
        let preview = solid_preview(&ctx, "f13-preview");
        renderer.bind_external_texture(
            PreviewSlot::CameraBase,
            &preview.create_view(&wgpu::TextureViewDescriptor::default()),
        );
        let target = offscreen_target(&ctx, [4, 4]);
        let screen = ScreenDescriptor {
            size_in_pixels: [4, 4],
            pixels_per_point: 1.0,
        };
        let jobs = preview_quad_jobs(preview_texture_id(PreviewSlot::CameraBase), [4, 4]);

        let mut in_flight = None;
        // Warm-up: the first frame allocates one slot per ring (vertex +
        // index); a few frames let both rings reach steady state.
        for _ in 0..8 {
            present_frame(&mut renderer, &ctx, &target, &jobs, &screen, &mut in_flight);
        }
        // Drain: block until every in-flight copy finished, so every slot is
        // back in the free pool before the steady-state measurement.
        let _ = ctx.device().poll(wgpu::PollType::wait_indefinitely());
        let settled = renderer.staging_allocations();
        assert!(
            settled >= 2,
            "vertex+index rings each allocate at least one slot, got {settled}"
        );

        // Steady state: 30 identical frames must not grow the counter.
        // Tolerance +4 absorbs a re-map callback whose GPU work has not
        // finished by the next frame's poll; the F13 defect grew the counter
        // by 2 PER FRAME (+60 here), so the bound still catches it.
        for _ in 0..30 {
            present_frame(&mut renderer, &ctx, &target, &jobs, &screen, &mut in_flight);
        }
        assert!(
            renderer.staging_allocations() <= settled + 4,
            "steady-state frames grew staging allocations: {settled} -> {}",
            renderer.staging_allocations()
        );

        // Correctness: the ring path lands real geometry — every target
        // pixel is the solid green texel, bit-exact (golden-test pattern).
        let got = readback_rgba8(&ctx, &target, [4, 4]);
        let green_bytes = [0x16u8, 0xA3, 0x66, 0xFF];
        for i in 0..16 {
            assert_eq!(&got[i * 4..i * 4 + 4], &green_bytes, "pixel {i}");
        }
    }

    #[test]
    fn staging_ring_grows_with_geometry_then_stabilizes() {
        let ctx = GpuContext::new_headless().expect("headless wgpu context");
        let mut renderer =
            EguiWgpu31Renderer::new(ctx.device(), ctx.queue(), wgpu::TextureFormat::Rgba8Unorm);
        let preview = solid_preview(&ctx, "f13-growth-preview");
        renderer.bind_external_texture(
            PreviewSlot::CameraBase,
            &preview.create_view(&wgpu::TextureViewDescriptor::default()),
        );
        let target = offscreen_target(&ctx, [4, 4]);
        let screen = ScreenDescriptor {
            size_in_pixels: [4, 4],
            pixels_per_point: 1.0,
        };

        // Growing geometry: quad counts double each frame, so every frame's
        // required staging size exceeds every older slot — the rings must
        // allocate new slots while growing.
        let mut quads = 1;
        let mut jobs = Vec::new();
        let mut in_flight = None;
        for _ in 0..8 {
            jobs = repeated_quad_jobs(preview_texture_id(PreviewSlot::CameraBase), quads, [4, 4]);
            present_frame(&mut renderer, &ctx, &target, &jobs, &screen, &mut in_flight);
            quads *= 2;
        }
        let _ = ctx.device().poll(wgpu::PollType::wait_indefinitely());
        let grown = renderer.staging_allocations();
        assert!(
            grown >= 4,
            "doubling geometry must allocate new slots, got {grown}"
        );

        // Steady state at the largest payload: reuse, no per-frame growth.
        for _ in 0..30 {
            present_frame(&mut renderer, &ctx, &target, &jobs, &screen, &mut in_flight);
        }
        assert!(
            renderer.staging_allocations() <= grown + 4,
            "steady-state frames grew staging allocations: {grown} -> {}",
            renderer.staging_allocations()
        );

        // Geometry landed: the quad covers the whole target, so pixel 0 is
        // the green texel exactly (opaque blend keeps overdraw exact).
        let got = readback_rgba8(&ctx, &target, [4, 4]);
        assert_eq!(&got[0..4], &[0x16u8, 0xA3, 0x66, 0xFF], "pixel 0");
    }

    /// Regression (M5 desktop-UI startup panic): when a frame's tessellated
    /// geometry SHRINKS relative to the previous frame, the ring hands back
    /// the LARGER recycled slot. `upload_geometry` mapped the WHOLE slot, so
    /// wgpu 31's `BufferViewMut::copy_from_slice` saw dst = slot size vs
    /// src = scratch length and panicked ("source slice length (64520) does
    /// not match destination slice length (65240)"). The F13 tests only grew
    /// geometry or held it constant, so the shrink path was never exercised.
    #[test]
    fn staging_ring_reuse_survives_geometry_shrink() {
        let ctx = GpuContext::new_headless().expect("headless wgpu context");
        let mut renderer =
            EguiWgpu31Renderer::new(ctx.device(), ctx.queue(), wgpu::TextureFormat::Rgba8Unorm);
        let preview = solid_preview(&ctx, "f13-shrink-preview");
        renderer.bind_external_texture(
            PreviewSlot::CameraBase,
            &preview.create_view(&wgpu::TextureViewDescriptor::default()),
        );
        let target = offscreen_target(&ctx, [4, 4]);
        let screen = ScreenDescriptor {
            size_in_pixels: [4, 4],
            pixels_per_point: 1.0,
        };

        // Frame 1: 8 quads — both slots are created at THIS size. Drain so
        // the re-map callbacks fire and the slots return to the free pool.
        let big = repeated_quad_jobs(preview_texture_id(PreviewSlot::CameraBase), 8, [4, 4]);
        present_frame(&mut renderer, &ctx, &target, &big, &screen, &mut None);
        let _ = ctx.device().poll(wgpu::PollType::wait_indefinitely());

        // Frame 2: 1 quad — SMALLER geometry. The ring must reuse the larger
        // slot (zero new allocations), write only the prefix, and the draw
        // must still land bit-exact.
        let before = renderer.staging_allocations();
        let small = repeated_quad_jobs(preview_texture_id(PreviewSlot::CameraBase), 1, [4, 4]);
        present_frame(&mut renderer, &ctx, &target, &small, &screen, &mut None);
        assert_eq!(
            renderer.staging_allocations(),
            before,
            "a shrink must reuse the larger slot instead of allocating a new one"
        );
        let _ = ctx.device().poll(wgpu::PollType::wait_indefinitely());

        let got = readback_rgba8(&ctx, &target, [4, 4]);
        let green_bytes = [0x16u8, 0xA3, 0x66, 0xFF];
        for i in 0..16 {
            assert_eq!(&got[i * 4..i * 4 + 4], &green_bytes, "pixel {i}");
        }
    }

    // ------------------------------------------------------------------
    // (c) TDR: device rebuild re-uploads ALL CPU-shadowed textures
    // ------------------------------------------------------------------

    #[test]
    fn tdr_device_lost_reuploads_all_cpu_shadowed_textures() {
        let mut ctx = GpuContext::new_headless().expect("headless wgpu context");
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let mut renderer = EguiWgpu31Renderer::new(ctx.device(), ctx.queue(), format);

        // Two managed textures: a font-atlas-like and a sticker-like image,
        // both full deltas, then an incremental partial patch (glyph style).
        renderer
            .prepare(&TexturesDelta {
                set: vec![
                    (
                        TextureId::Managed(0),
                        ImageDelta::full(
                            make_image_data(8, 8, Color32::from_gray(0x33)),
                            TextureOptions::default(),
                        ),
                    ),
                    (
                        TextureId::Managed(1),
                        ImageDelta::full(
                            make_image_data(8, 8, Color32::from_gray(0x77)),
                            TextureOptions::default(),
                        ),
                    ),
                ],
                free: vec![],
            })
            .expect("prepare full deltas");
        renderer
            .prepare(&TexturesDelta {
                set: vec![(
                    TextureId::Managed(1),
                    ImageDelta::partial(
                        [2, 2],
                        make_image_data(4, 4, Color32::from_gray(0xEE)),
                        TextureOptions::default(),
                    ),
                )],
                free: vec![],
            })
            .expect("prepare partial delta");

        let shadowed = renderer.shadowed_texture_ids();
        assert_eq!(shadowed, vec![TextureId::Managed(0), TextureId::Managed(1)]);
        let atlas_shadow = renderer
            .shadow_pixels(TextureId::Managed(1))
            .expect("shadow")
            .to_vec();
        // The partial patch landed in the shadow at (2,2).
        let idx = (2 * 8 + 2) * 4;
        assert_eq!(&atlas_shadow[idx..idx + 4], &[0xEE, 0xEE, 0xEE, 0xFF]);

        // Simulate TDR: brand-new device + queue + generation bump.
        let generation_before = ctx.generation();
        ctx.rebuild_headless().expect("rebuild_headless");
        assert!(ctx.generation() > generation_before);

        renderer.rebuild_on_device_lost(ctx.device(), ctx.queue(), format);

        // EVERY CPU-shadowed texture is back on the new device, byte-exact.
        for id in renderer.shadowed_texture_ids() {
            let expected = renderer.shadow_pixels(id).expect("shadow").to_vec();
            let size = renderer.gpu_texture_size(id).expect("gpu texture size");
            let texture = renderer.gpu_texture(id).expect("gpu texture");
            let got = readback_rgba8(&ctx, texture, size);
            assert_eq!(got, expected, "TDR re-upload mismatch for {id:?}");
        }
    }

    // ------------------------------------------------------------------
    // (b3) F34: a partial delta's options change must land in the shadow,
    //      and the shadow is what the TDR rebuild re-uploads from.
    // ------------------------------------------------------------------

    #[test]
    fn partial_options_change_survives_tdr_rebuild() {
        let mut ctx = GpuContext::new_headless().expect("headless wgpu context");
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let mut renderer = EguiWgpu31Renderer::new(ctx.device(), ctx.queue(), format);

        // Full allocation with the default (LINEAR) options.
        renderer
            .prepare(&TexturesDelta {
                set: vec![(
                    TextureId::Managed(0),
                    ImageDelta::full(
                        make_image_data(8, 8, Color32::from_gray(0x33)),
                        TextureOptions::default(),
                    ),
                )],
                free: vec![],
            })
            .expect("full delta");
        assert_eq!(
            renderer.shadowed_texture_options(TextureId::Managed(0)),
            Some(TextureOptions::default())
        );

        // Partial patch carrying NEW options (NEAREST): the shadow must take
        // the new options too (F34: it patched only pixels before).
        renderer
            .prepare(&TexturesDelta {
                set: vec![(
                    TextureId::Managed(0),
                    ImageDelta::partial(
                        [1, 1],
                        make_image_data(4, 4, Color32::from_gray(0xEE)),
                        TextureOptions::NEAREST,
                    ),
                )],
                free: vec![],
            })
            .expect("partial delta with new options");
        assert_eq!(
            renderer.shadowed_texture_options(TextureId::Managed(0)),
            Some(TextureOptions::NEAREST),
            "partial options change must update the shadow"
        );

        // TDR rebuild re-uploads FROM the shadow: the new options must
        // survive — rebuild builds its sampler from `shadowed.options`.
        ctx.rebuild_headless().expect("rebuild_headless");
        renderer.rebuild_on_device_lost(ctx.device(), ctx.queue(), format);
        assert_eq!(
            renderer.shadowed_texture_options(TextureId::Managed(0)),
            Some(TextureOptions::NEAREST),
            "options must survive the TDR rebuild"
        );
        // And the patched pixels are byte-exact on the new device.
        let expected = renderer
            .shadow_pixels(TextureId::Managed(0))
            .expect("shadow")
            .to_vec();
        let size = renderer
            .gpu_texture_size(TextureId::Managed(0))
            .expect("gpu texture size");
        let texture = renderer
            .gpu_texture(TextureId::Managed(0))
            .expect("gpu texture");
        let got = readback_rgba8(&ctx, texture, size);
        assert_eq!(got, expected, "TDR re-upload mismatch after options change");
    }

    /// Incremental delta semantics without GPU readback: full alloc, partial
    /// patch into shadow, error on partial-before-allocation and zero size,
    /// free drops both sides.
    #[test]
    fn prepare_applies_full_partial_and_free_deltas() {
        let ctx = GpuContext::new_headless().expect("headless wgpu context");
        let mut renderer =
            EguiWgpu31Renderer::new(ctx.device(), ctx.queue(), wgpu::TextureFormat::Rgba8Unorm);

        renderer
            .prepare(&TexturesDelta {
                set: vec![(
                    TextureId::Managed(0),
                    ImageDelta::full(
                        make_image_data(4, 4, Color32::from_gray(0x11)),
                        TextureOptions::default(),
                    ),
                )],
                free: vec![],
            })
            .expect("full delta");
        assert_eq!(renderer.shadowed_texture_ids(), vec![TextureId::Managed(0)]);
        assert_eq!(
            renderer.gpu_texture_size(TextureId::Managed(0)),
            Some([4, 4])
        );

        renderer
            .prepare(&TexturesDelta {
                set: vec![(
                    TextureId::Managed(0),
                    ImageDelta::partial(
                        [1, 1],
                        make_image_data(2, 2, Color32::from_gray(0x99)),
                        TextureOptions::default(),
                    ),
                )],
                free: vec![],
            })
            .expect("partial delta");
        let shadow = renderer
            .shadow_pixels(TextureId::Managed(0))
            .expect("shadow");
        // Patched pixel (row 1, col 1) of the 4×4 image: (1*4 + 1) * 4 = 20.
        assert_eq!(&shadow[20..24], &[0x99, 0x99, 0x99, 0xFF]);
        // Untouched pixel keeps the original fill.
        assert_eq!(&shadow[0..4], &[0x11, 0x11, 0x11, 0xFF]);

        let err = renderer
            .prepare(&TexturesDelta {
                set: vec![(
                    TextureId::Managed(7),
                    ImageDelta::partial(
                        [0, 0],
                        make_image_data(1, 1, Color32::WHITE),
                        TextureOptions::default(),
                    ),
                )],
                free: vec![],
            })
            .expect_err("partial before allocation must error");
        assert_eq!(
            err,
            RendererError::PartialUpdateBeforeAllocation(TextureId::Managed(7))
        );

        let err = renderer
            .prepare(&TexturesDelta {
                set: vec![(
                    TextureId::Managed(8),
                    ImageDelta::full(
                        make_image_data(0, 0, Color32::WHITE),
                        TextureOptions::default(),
                    ),
                )],
                free: vec![],
            })
            .expect_err("zero-sized delta must error");
        assert_eq!(err, RendererError::ZeroSizedTexture(TextureId::Managed(8)));

        renderer
            .prepare(&TexturesDelta {
                set: vec![],
                free: vec![TextureId::Managed(0)],
            })
            .expect("free delta");
        assert!(renderer.shadowed_texture_ids().is_empty());
        assert!(renderer.gpu_texture(TextureId::Managed(0)).is_none());
    }

    // ------------------------------------------------------------------
    // (d) OPEN-UI-5 scissor clamp at fractional scales & odd sizes
    // ------------------------------------------------------------------

    #[test]
    fn scissor_clamp_fractional_scales_and_odd_sizes() {
        let sizes = [[1281u32, 721], [1024, 768]];
        let scales = [1.0f32, 1.25, 1.5, 2.0];
        let interior = Rect::from_min_max(pos2(10.2, 20.7), pos2(110.5, 70.2));
        let overflowing = Rect::from_min_max(pos2(-5.0, -5.0), pos2(5000.0, 5000.0));
        let subpixel = Rect::from_min_max(pos2(0.3, 0.3), pos2(0.7, 0.7));
        let degenerate = Rect::from_min_max(pos2(5.0, 5.0), pos2(5.0, 5.0));
        let offscreen = Rect::from_min_max(pos2(2000.0, 2000.0), pos2(2010.0, 2010.0));
        let right_edge = Rect::from_min_max(pos2(1279.5, 0.0), pos2(1290.5, 10.0));

        // Invariant over every combination: in-bounds and non-zero, or None.
        for scale in scales {
            for size in sizes {
                for rect in [
                    &interior,
                    &overflowing,
                    &subpixel,
                    &degenerate,
                    &offscreen,
                    &right_edge,
                ] {
                    if let Some([x, y, w, h]) = clamp_scissor(rect, scale, size) {
                        assert!(w > 0 && h > 0, "zero-area rect at scale {scale}");
                        assert!(
                            u64::from(x) + u64::from(w) <= u64::from(size[0]),
                            "x out of bounds at scale {scale}"
                        );
                        assert!(
                            u64::from(y) + u64::from(h) <= u64::from(size[1]),
                            "y out of bounds at scale {scale}"
                        );
                    }
                }
            }
        }

        // Exact floor(min)/ceil(max) semantics.
        assert_eq!(
            clamp_scissor(&subpixel, 1.0, [1024, 768]),
            Some([0, 0, 1, 1])
        );
        assert_eq!(
            clamp_scissor(&subpixel, 1.25, [1024, 768]),
            Some([0, 0, 1, 1])
        );
        assert_eq!(
            clamp_scissor(&subpixel, 2.0, [1024, 768]),
            Some([0, 0, 2, 2])
        );
        assert_eq!(
            clamp_scissor(&interior, 1.0, [1281, 721]),
            Some([10, 20, 101, 51])
        );
        assert_eq!(
            clamp_scissor(&interior, 1.5, [1281, 721]),
            Some([15, 31, 151, 75])
        );
        assert_eq!(
            clamp_scissor(&interior, 2.0, [1024, 768]),
            Some([20, 41, 201, 100])
        );
        // Overflow clamps to the full surface at every scale.
        for scale in scales {
            for size in sizes {
                assert_eq!(
                    clamp_scissor(&overflowing, scale, size),
                    Some([0, 0, size[0], size[1]])
                );
                assert_eq!(clamp_scissor(&offscreen, scale, size), None);
            }
        }
        // A zero-area LOGICAL rect is not necessarily zero-area in physical
        // pixels: floor/ceil expand it to 1px at fractional scales (and it
        // collapses back to None when 5*scale lands on an integer).
        assert_eq!(clamp_scissor(&degenerate, 1.0, [1024, 768]), None);
        assert_eq!(
            clamp_scissor(&degenerate, 1.25, [1024, 768]),
            Some([6, 6, 1, 1])
        );
        assert_eq!(
            clamp_scissor(&degenerate, 1.5, [1024, 768]),
            Some([7, 7, 1, 1])
        );
        assert_eq!(clamp_scissor(&degenerate, 2.0, [1024, 768]), None);
        // Partial right-edge overflow clamps to the surface edge.
        assert_eq!(
            clamp_scissor(&right_edge, 1.0, [1281, 721]),
            Some([1279, 0, 2, 10])
        );
    }

    #[test]
    fn encode_clamps_scissor_to_smaller_render_target() {
        let ctx = GpuContext::new_headless().expect("headless wgpu context");
        let device = ctx.device();
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let mut renderer = EguiWgpu31Renderer::new(device, ctx.queue(), format);
        let tex = ctx.device().create_texture_with_data(
            ctx.queue(),
            &wgpu::TextureDescriptor {
                label: Some("scissor-mismatch-preview"),
                size: wgpu::Extent3d {
                    width: 2,
                    height: 2,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                texture_binding_view_dimension: None,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[format],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            &[255u8; 2 * 2 * 4],
        );
        renderer.bind_external_texture(
            PreviewSlot::CameraBase,
            &tex.create_view(&wgpu::TextureViewDescriptor::default()),
        );

        // Screen descriptor is taller than the acquired target (resize lag /
        // immediate Wayland resize before the next UI pass).
        let target = offscreen_target(&ctx, [126, 54]);
        let screen = ScreenDescriptor {
            size_in_pixels: [126, 65],
            pixels_per_point: 1.0,
        };
        let jobs = preview_quad_jobs(preview_texture_id(PreviewSlot::CameraBase), [126, 65]);

        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("greencam-preview-ui"),
        });
        renderer
            .encode(
                &mut encoder,
                &target.create_view(&wgpu::TextureViewDescriptor::default()),
                &jobs,
                &screen,
                wgpu::Color::BLACK,
            )
            .expect("encode");
        let _cmd = encoder.finish();
        let error = pop_validation_error(device, scope);
        assert!(
            error.is_none(),
            "encode must clamp scissor to the render target, got: {error:?}"
        );
    }

    // ------------------------------------------------------------------
    // Contract sanity (compile-time constants + mirror bookkeeping)
    // ------------------------------------------------------------------

    #[test]
    fn preview_slot_contract() {
        assert_eq!(
            preview_texture_id(PreviewSlot::CameraBase),
            TextureId::User(0)
        );
        assert_eq!(preview_texture_id(PreviewSlot::TargetA), TextureId::User(1));
        assert_eq!(preview_texture_id(PreviewSlot::TargetB), TextureId::User(2));
        assert_eq!(PREVIEW_SLOT_COUNT, 3);
        // User texture ids never collide with the reserved preview slots.
        let ctx = GpuContext::new_headless().expect("headless wgpu context");
        let mut renderer =
            EguiWgpu31Renderer::new(ctx.device(), ctx.queue(), wgpu::TextureFormat::Rgba8Unorm);
        let texture = ctx.device().create_texture(&wgpu::TextureDescriptor {
            label: Some("user-tex"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            texture_binding_view_dimension: None,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[wgpu::TextureFormat::Rgba8Unorm],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let id = renderer.register_user_texture(&view, wgpu::FilterMode::Linear);
        assert_eq!(id, TextureId::User(3));
        assert!(!renderer.preview_mirror(PreviewSlot::TargetA));
        renderer.set_preview_mirror(PreviewSlot::TargetA, true);
        assert!(renderer.preview_mirror(PreviewSlot::TargetA));
    }

    // Keep `vec2` referenced for the ColorImage helper shape above.
    const _: fn() = || {
        let _ = vec2(1.0, 1.0);
    };
}
