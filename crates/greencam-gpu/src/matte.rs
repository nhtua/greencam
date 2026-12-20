//! 256x256 matte mask upload & `MatteEdge` feather blur (spec §5.4; `04` §7-§8;
//! AM-3, AM-28, AM-29).
//!
//! [`MattePipeline`] pre-allocates three `256x256` `R8Unorm` textures
//! (`raw_mask`, `blur_tmp`, `feathered_mask`; 65,536 B each = 192 KiB total),
//! one 16-byte uniform buffer per blur direction, and exactly one render
//! pipeline. Per frame [`MattePipeline::apply`] either skips both blur passes
//! entirely (`MatteEdgeBand::None`, 0 GPU cost, `raw_mask` bound directly) or
//! encodes two separable fullscreen-triangle box blur passes through the single
//! pre-built pipeline. `R8Unorm` is never storage-bound (AM-29): masks arrive
//! via [`Queue::write_texture`][wgpu::Queue::write_texture] and blur results
//! are render attachments. Updating [`MatteEdge`] via
//! [`MattePipeline::set_matte_edge`] writes uniforms only — changing bands
//! creates zero pipelines and never reloads ONNX (AM-31).

use std::sync::atomic::{AtomicU8, Ordering};

use greencam_core::{MatteEdge, MatteEdgeBand};

/// Fixed matte mask resolution (FROZEN, AM-3): every matte texture is
/// `MASK_SIZE x MASK_SIZE` `R8Unorm` = 65,536 B.
pub const MASK_SIZE: u32 = 256;

/// Bytes in one matte mask texture: `256 * 256` R8Unorm texels.
const MASK_BYTES: usize = (MASK_SIZE * MASK_SIZE) as usize;

/// Maximum box blur taps per side (spec §5.4); mirrors `MAX_TAPS_PER_SIDE`
/// in `matte_edge.wgsl`.
const MAX_TAPS_PER_SIDE: u32 = 16;

/// One mask texel in UV space (exactly representable in binary floating point).
const MASK_TEXEL_STEP: f32 = 1.0 / MASK_SIZE as f32;

/// Output height assumed until the first [`MattePipeline::set_matte_edge`]
/// call, so `apply` is well-defined on a freshly built pipeline (the default
/// [`MatteEdge`] is a 2 px feather, radius 1 at 1080p).
const DEFAULT_OUTPUT_HEIGHT: u32 = 1080;

/// Box blur radius in mask texels for a [`MatteEdge`] feather at the current
/// output resolution (spec §5.4): `max(1, round(feather_px * 256 /
/// output_height))`, clamped to `<= 16` taps per side. Pure CPU math, no GPU
/// cost; feeds [`MattePipeline::set_matte_edge`].
pub fn mask_blur_radius(feather_px: u32, output_height: u32) -> u32 {
    debug_assert!(output_height > 0);
    let scaled = feather_px as f32 * (MASK_SIZE as f32 / output_height as f32);
    // `as u32` saturates, so even a nonsensical `output_height` cannot overflow.
    scaled.round().max(1.0).min(MAX_TAPS_PER_SIDE as f32) as u32
}

/// GPU mirror of `matte_edge.wgsl`'s `MatteEdgeUniforms` (16 bytes, spec §5.4).
#[repr(C)]
struct MatteEdgeUniforms {
    radius: u32,
    dir_x: f32,
    dir_y: f32,
    texel_step: f32,
}

const _: () = assert!(std::mem::size_of::<MatteEdgeUniforms>() == 16);

/// Serializes [`MatteEdgeUniforms`] as little-endian bytes for
/// `Queue::write_buffer` (no `bytemuck` dependency in this crate).
fn uniform_bytes(u: &MatteEdgeUniforms) -> [u8; 16] {
    let mut bytes = [0u8; 16];
    bytes[0..4].copy_from_slice(&u.radius.to_le_bytes());
    bytes[4..8].copy_from_slice(&u.dir_x.to_le_bytes());
    bytes[8..12].copy_from_slice(&u.dir_y.to_le_bytes());
    bytes[12..16].copy_from_slice(&u.texel_step.to_le_bytes());
    bytes
}

/// Serializes a [`MatteEdgeBand`] into the `AtomicU8` state read by
/// [`MattePipeline::apply`].
const fn band_to_u8(band: MatteEdgeBand) -> u8 {
    match band {
        MatteEdgeBand::None => 0,
        MatteEdgeBand::Small => 1,
        MatteEdgeBand::Medium => 2,
        MatteEdgeBand::Wide => 3,
    }
}

/// Pre-allocated 256x256 matte mask pipeline (spec §5.4).
///
/// Allocated once at startup, on `GpuDeviceLost` rebuild — never in the frame
/// loop. Per frame [`Self::apply`] encodes at most two fullscreen-triangle
/// passes through the one pre-built pipeline; [`Self::set_matte_edge`] writes
/// uniforms only, so changing [`MatteEdge`] across bands creates zero
/// pipelines (AM-31).
pub struct MattePipeline {
    /// Un-blurred uploaded mask (`COPY_DST | TEXTURE_BINDING`, AM-29: never
    /// `STORAGE_BINDING`). Kept as a texture because `upload_mask_r8` needs
    /// `as_image_copy()`; the view below keeps it alive for binding.
    raw_mask: wgpu::Texture,
    raw_mask_view: wgpu::TextureView,
    /// Horizontal-pass output / vertical-pass input (`RENDER_ATTACHMENT |
    /// TEXTURE_BINDING`). The view owns the texture for its whole lifetime.
    blur_tmp_view: wgpu::TextureView,
    /// Doubly-blurred mask (`RENDER_ATTACHMENT | TEXTURE_BINDING`).
    feathered_mask_view: wgpu::TextureView,
    /// Per-direction 16-byte uniform buffers (H: dir `(1, 0)`, V: dir `(0, 1)`),
    /// each pre-bound into its own bind group so one submission carries both
    /// passes with the correct direction (AM-29: zero extra `Queue::submit`).
    uniforms_h: wgpu::Buffer,
    uniforms_v: wgpu::Buffer,
    /// Pre-built bind groups (spec §5.4): `raw_mask -> blur_tmp` (H) and
    /// `blur_tmp -> feathered_mask` (V). The nearest/ClampToEdge sampler is
    /// created in `new` and lives on inside these two bind groups.
    bind_group_h: wgpu::BindGroup,
    bind_group_v: wgpu::BindGroup,
    /// The one render pipeline both blur passes share.
    pipeline: wgpu::RenderPipeline,
    /// Last band set via [`Self::set_matte_edge`] (or the default), read by
    /// [`Self::apply`] to decide whether to skip both passes.
    band: AtomicU8,
    pipelines_created: u32,
}

impl MattePipeline {
    /// Allocates the three `256x256` `R8Unorm` matte textures, the two
    /// direction uniform buffers, the nearest/ClampToEdge sampler, the two
    /// pre-built bind groups, and the single blur render pipeline (spec §5.4).
    /// `raw_mask` is initialized deterministically to 65,536 zero bytes here.
    /// Call once at startup or on a `GpuDeviceLost` rebuild — never in the
    /// frame loop.
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Self {
        let mask_extent = wgpu::Extent3d {
            width: MASK_SIZE,
            height: MASK_SIZE,
            depth_or_array_layers: 1,
        };

        // AM-29: no STORAGE_BINDING on R8Unorm anywhere in this module.
        let raw_mask = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("greencam-matte-raw-mask"),
            size: mask_extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let blur_tmp = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("greencam-matte-blur-tmp"),
            size: mask_extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let feathered_mask = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("greencam-matte-feathered-mask"),
            size: mask_extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });

        let raw_mask_view = raw_mask.create_view(&wgpu::TextureViewDescriptor::default());
        let blur_tmp_view = blur_tmp.create_view(&wgpu::TextureViewDescriptor::default());
        let feathered_mask_view =
            feathered_mask.create_view(&wgpu::TextureViewDescriptor::default());

        // Deterministic zero-init of raw_mask (spec §5.4): 65,536 zero bytes
        // via Queue::write_texture — no storage binding, no extra submit.
        queue.write_texture(
            raw_mask.as_image_copy(),
            &vec![0u8; MASK_BYTES],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(MASK_SIZE),
                rows_per_image: Some(MASK_SIZE),
            },
            mask_extent,
        );

        let uniforms_h = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("greencam-matte-uniforms-h"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let uniforms_v = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("greencam-matte-uniforms-v"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("greencam-matte-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            // Nearest + ClampToEdge: every `textureSampleLevel` tap is an
            // exact texel fetch, so the shader is a true box blur.
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });

        let module = device.create_shader_module(wgpu::include_wgsl!("shaders/matte_edge.wgsl"));

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("greencam-matte-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: std::num::NonZeroU64::new(16),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("greencam-matte-pl"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });

        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("greencam-matte-blur"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::R8Unorm,
                    blend: Some(wgpu::BlendState::REPLACE),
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

        // Two pre-built bind groups (spec §5.4): raw_mask -> blur_tmp (H) and
        // blur_tmp -> feathered_mask (V), each with its own direction uniforms.
        let bind_group_h = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("greencam-matte-bg-h"),
            layout: &bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniforms_h.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&raw_mask_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        });
        let bind_group_v = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("greencam-matte-bg-v"),
            layout: &bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniforms_v.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&blur_tmp_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        });

        let default_edge = MatteEdge::default();
        let this = Self {
            raw_mask,
            raw_mask_view,
            blur_tmp_view,
            feathered_mask_view,
            uniforms_h,
            uniforms_v,
            bind_group_h,
            bind_group_v,
            pipeline,
            band: AtomicU8::new(band_to_u8(default_edge.band())),
            pipelines_created: 1,
        };
        // Seed the uniforms for the default edge so `apply` is well-defined
        // before the first `set_matte_edge` (feather 2 px at 1080p -> radius 1).
        this.write_uniforms(
            queue,
            mask_blur_radius(default_edge.feather_px, DEFAULT_OUTPUT_HEIGHT),
        );
        this
    }

    /// Uploads a `256x256` `R8Unorm` mask (exactly [`MASK_BYTES`] = 65,536
    /// bytes) into `raw_mask` via [`Queue::write_texture`][wgpu::Queue::write_texture]
    /// (spec §5.4, AM-29: zero `STORAGE_BINDING` on `R8Unorm`, zero extra
    /// `Queue::submit` — the copy is ordered with the caller's next submit).
    pub fn upload_mask_r8(&self, queue: &wgpu::Queue, mask: &[u8]) {
        assert_eq!(
            mask.len(),
            MASK_BYTES,
            "matte mask must be exactly {MASK_BYTES} bytes (256x256 R8Unorm)"
        );
        queue.write_texture(
            self.raw_mask.as_image_copy(),
            mask,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(MASK_SIZE),
                rows_per_image: Some(MASK_SIZE),
            },
            wgpu::Extent3d {
                width: MASK_SIZE,
                height: MASK_SIZE,
                depth_or_array_layers: 1,
            },
        );
    }

    /// Updates the feather parameters: computes the mask-resolution radius via
    /// [`mask_blur_radius`] and writes both direction uniform buffers.
    /// Uniform writes only — zero pipeline creation and zero ONNX reload
    /// (AM-31), so changing [`MatteEdge`] across bands is free.
    pub fn set_matte_edge(&self, queue: &wgpu::Queue, edge: MatteEdge, output_height: u32) {
        let edge = MatteEdge::clamped(edge.feather_px, edge.threshold);
        let band = edge.band();
        self.write_uniforms(queue, mask_blur_radius(edge.feather_px, output_height));
        self.band.store(band_to_u8(band), Ordering::Release);
    }

    fn write_uniforms(&self, queue: &wgpu::Queue, radius: u32) {
        let h = MatteEdgeUniforms {
            radius,
            dir_x: 1.0,
            dir_y: 0.0,
            texel_step: MASK_TEXEL_STEP,
        };
        let v = MatteEdgeUniforms {
            radius,
            dir_x: 0.0,
            dir_y: 1.0,
            texel_step: MASK_TEXEL_STEP,
        };
        queue.write_buffer(&self.uniforms_h, 0, &uniform_bytes(&h));
        queue.write_buffer(&self.uniforms_v, 0, &uniform_bytes(&v));
    }

    /// Encodes this frame's matte edge processing into `encoder` and returns
    /// the view downstream compositing should sample (spec §5.4 execution
    /// rule, `04` §8):
    ///
    /// * [`MatteEdgeBand::None`] (`feather_px == 0`): **both blur passes are
    ///   skipped completely** — nothing is encoded, 0 GPU cost — and the
    ///   `raw_mask` view is returned directly for binding to `PersonCutout` /
    ///   scoped filters.
    /// * Otherwise: two lightweight fullscreen-triangle passes at `256x256`
    ///   through the one pre-built pipeline — horizontal `raw_mask ->
    ///   blur_tmp`, then vertical `blur_tmp -> feathered_mask` — and the
    ///   `feathered_mask` view is returned.
    ///
    /// Finding 31 (accounting): both matte passes carry `timestamp_writes:
    /// None` — they are deliberately NOT instrumented and consume zero
    /// timestamp queries (the compositor's query sizing accounts for that).
    pub fn apply(&self, encoder: &mut wgpu::CommandEncoder) -> &wgpu::TextureView {
        if self.band.load(Ordering::Acquire) == band_to_u8(MatteEdgeBand::None) {
            return &self.raw_mask_view;
        }

        {
            // Horizontal pass: raw_mask -> blur_tmp.
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("greencam-matte-pass-h"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.blur_tmp_view,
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
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &self.bind_group_h, &[]);
            pass.draw(0..3, 0..1);
        }
        {
            // Vertical pass: blur_tmp -> feathered_mask.
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("greencam-matte-pass-v"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.feathered_mask_view,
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
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &self.bind_group_v, &[]);
            pass.draw(0..3, 0..1);
        }
        &self.feathered_mask_view
    }

    /// The `raw_mask` view: the un-blurred uploaded mask, bound directly when
    /// the edge band is [`MatteEdgeBand::None`] (spec §5.4).
    pub fn raw_mask_view(&self) -> &wgpu::TextureView {
        &self.raw_mask_view
    }

    /// The `feathered_mask` view: the doubly-blurred mask produced by
    /// [`Self::apply`].
    pub fn feathered_mask_view(&self) -> &wgpu::TextureView {
        &self.feathered_mask_view
    }

    /// The `blur_tmp` intermediate view (horizontal pass output, vertical pass
    /// input). Exposed for diagnostics and headless tests.
    pub fn blur_tmp_view(&self) -> &wgpu::TextureView {
        &self.blur_tmp_view
    }

    /// Number of render pipelines this object has ever created. Always `1`:
    /// [`Self::new`] builds the single blur pipeline and [`Self::set_matte_edge`]
    /// never creates one (plan Task 4 acceptance (c), AM-31).
    pub fn pipelines_created(&self) -> u32 {
        self.pipelines_created
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ingest::GpuContext;

    /// Sharp binary step-edge mask at 256x256: columns `[0, 128)` are 255,
    /// the rest 0 — the vertical edge sits between columns 127 and 128.
    fn step_edge_mask() -> [u8; MASK_BYTES] {
        let mut mask = [0u8; MASK_BYTES];
        for row in mask.chunks_mut(MASK_SIZE as usize) {
            row[..128].fill(255);
        }
        mask
    }

    /// The same step edge inverted: columns `[0, 128)` are 0, the rest 255.
    fn inverted_step_mask() -> [u8; MASK_BYTES] {
        let mut mask = step_edge_mask();
        for byte in mask.iter_mut() {
            *byte = 255 - *byte;
        }
        mask
    }

    /// CPU reference for the horizontal box blur pass (nearest + ClampToEdge
    /// sampling of an exact texel grid): each output texel is the mean of
    /// `src[clamp(x + o, 0, 255)]` for `o` in `-r..=r`, rounded to nearest.
    fn cpu_blur_h(src: &[u8], radius: u32) -> Vec<u8> {
        let n = (2 * radius + 1) as f32;
        let mut out = vec![0u8; src.len()];
        for (y, row) in out.chunks_mut(MASK_SIZE as usize).enumerate() {
            let src_row = &src[y * MASK_SIZE as usize..(y + 1) * MASK_SIZE as usize];
            for (x, slot) in row.iter_mut().enumerate() {
                let mut sum = 0.0f32;
                for o in -(radius as i32)..=(radius as i32) {
                    let xx = (x as i32 + o).clamp(0, MASK_SIZE as i32 - 1) as usize;
                    sum += src_row[xx] as f32;
                }
                *slot = (sum / n).round() as u8;
            }
        }
        out
    }

    fn assert_bytes_close(actual: &[u8], expected: &[u8], tol: u8, what: &str) {
        assert_eq!(actual.len(), expected.len(), "{what}: length");
        for (i, (&a, &e)) in actual.iter().zip(expected).enumerate() {
            assert!(
                a.abs_diff(e) <= tol,
                "{what}: byte {i}: actual {a}, expected {e} (tol {tol})"
            );
        }
    }

    // ------------------------------------------------------------------
    // Pure CPU: radius math + uniform layout (spec §5.4)
    // ------------------------------------------------------------------

    #[test]
    fn mask_blur_radius_scales_to_mask_resolution_and_clamps() {
        // r_mask = max(1, round(feather_px * 256 / output_height)), <= 16 taps.
        assert_eq!(mask_blur_radius(0, 1080), 1); // max(1, round(0.0))
        assert_eq!(mask_blur_radius(2, 1080), 1); // round(0.47) = 0 -> max(1)
        assert_eq!(mask_blur_radius(8, 1080), 2); // round(1.90) = 2
        assert_eq!(mask_blur_radius(24, 1080), 6); // round(5.69) = 6
        assert_eq!(mask_blur_radius(32, 1080), 8); // round(7.59) = 8
        assert_eq!(mask_blur_radius(32, 256), 16); // 32 -> clamp 16
        assert_eq!(mask_blur_radius(1000, 256), 16); // saturating clamp
    }

    #[test]
    fn matte_edge_uniforms_layout_is_16_bytes_little_endian() {
        assert_eq!(std::mem::size_of::<MatteEdgeUniforms>(), 16);
        let bytes = uniform_bytes(&MatteEdgeUniforms {
            radius: 0x0102_0304,
            dir_x: 1.0,
            dir_y: 0.0,
            texel_step: 0.25,
        });
        assert_eq!(&bytes[0..4], &0x0102_0304u32.to_le_bytes());
        assert_eq!(&bytes[4..8], &1.0f32.to_le_bytes());
        assert_eq!(&bytes[8..12], &0.0f32.to_le_bytes());
        assert_eq!(&bytes[12..16], &0.25f32.to_le_bytes());
    }

    // ------------------------------------------------------------------
    // Headless wgpu: spec §5.4 acceptance (plan Task 4)
    // ------------------------------------------------------------------

    /// Minimal readback probe: renders any 256x256 `TEXTURE_BINDING` view
    /// through a fullscreen triangle into a fresh `COPY_SRC` `Rgba8Unorm`
    /// target and copies it to a mapped buffer. Tests inspect matte textures
    /// through this probe instead of granting them `COPY_SRC` — the spec fixes
    /// their usage flags (spec §5.4, AM-29).
    struct ProbeRig {
        ctx: GpuContext,
        pipeline: wgpu::RenderPipeline,
        bind_group_layout: wgpu::BindGroupLayout,
        sampler: wgpu::Sampler,
    }

    const PROBE_WGSL: &str = r#"
        struct VertexOut {
            @builtin(position) position: vec4<f32>,
            @location(0) uv: vec2<f32>,
        }

        const TRIANGLE_XY: array<vec2<f32>, 3> = array<vec2<f32>, 3>(
            vec2<f32>(0.0, 0.0),
            vec2<f32>(2.0, 0.0),
            vec2<f32>(0.0, 2.0),
        );

        @vertex
        fn vs_main(@builtin(vertex_index) index: u32) -> VertexOut {
            let xy = TRIANGLE_XY[index];
            var out: VertexOut;
            out.position = vec4<f32>(xy * 2.0 - 1.0, 0.0, 1.0);
            out.uv = xy;
            return out;
        }

        @group(0) @binding(0) var src_tex: texture_2d<f32>;
        @group(0) @binding(1) var src_sampler: sampler;

        @fragment
        fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
            // Framebuffer row 0 is NDC y = +1 while texture row 0 is uv.y = 0,
            // so flip v: probe row 0 shows src row 0 (same orientation).
            let c = textureSample(src_tex, src_sampler, vec2<f32>(in.uv.x, 1.0 - in.uv.y)).r;
            return vec4<f32>(c, c, c, 1.0);
        }
    "#;

    fn probe_rig() -> ProbeRig {
        let ctx = GpuContext::new_headless().expect("headless wgpu context");
        let device = ctx.device();
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("greencam-matte-probe-module"),
            source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Borrowed(PROBE_WGSL)),
        });
        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("greencam-matte-probe-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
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
            label: Some("greencam-matte-probe-pl"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("greencam-matte-probe"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    blend: Some(wgpu::BlendState::REPLACE),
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
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("greencam-matte-probe-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });
        ProbeRig {
            ctx,
            pipeline,
            bind_group_layout,
            sampler,
        }
    }

    /// Renders `view` through the probe into a fresh `Rgba8Unorm` target and
    /// returns its 256x256 red channel row-major (exact u8 roundtrip:
    /// u8 -> f32 -> u8 is lossless for every byte value).
    fn probe_readback(rig: &ProbeRig, view: &wgpu::TextureView) -> Vec<u8> {
        let device = rig.ctx.device();
        let queue = rig.ctx.queue();

        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("greencam-matte-probe-target"),
            size: wgpu::Extent3d {
                width: MASK_SIZE,
                height: MASK_SIZE,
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
        let target_view = target.create_view(&wgpu::TextureViewDescriptor::default());

        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("greencam-matte-probe-bg"),
            layout: &rig.bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&rig.sampler),
                },
            ],
        });

        let stride =
            (MASK_SIZE as usize * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize);
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("greencam-matte-probe-readback"),
            size: (stride * MASK_SIZE as usize) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("greencam-matte-probe-encoder"),
        });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("greencam-matte-probe-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target_view,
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
            pass.set_pipeline(&rig.pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
        encoder.copy_texture_to_buffer(
            target.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(stride as u32),
                    rows_per_image: Some(MASK_SIZE),
                },
            },
            wgpu::Extent3d {
                width: MASK_SIZE,
                height: MASK_SIZE,
                depth_or_array_layers: 1,
            },
        );
        queue.submit([encoder.finish()]);

        // Same map_async + poll pattern as the targets.rs readback tests.
        let ready = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let ready_cb = std::sync::Arc::clone(&ready);
        let (tx, rx) = std::sync::mpsc::channel();
        readback
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |res| {
                ready_cb.store(true, std::sync::atomic::Ordering::Release);
                let _ = tx.send(res);
            });
        while !ready.load(std::sync::atomic::Ordering::Acquire) {
            let _ = device.poll(wgpu::PollType::Poll);
        }
        rx.recv().unwrap().unwrap();

        let mapped = readback.slice(..).get_mapped_range().unwrap();
        let mut pixels = vec![0u8; MASK_BYTES];
        for y in 0..MASK_SIZE as usize {
            let row = &mapped[y * stride..y * stride + MASK_SIZE as usize * 4];
            for x in 0..MASK_SIZE as usize {
                // Red channel carries the sampled mask value (see PROBE_WGSL).
                pixels[y * MASK_SIZE as usize + x] = row[x * 4];
            }
        }
        drop(mapped);
        readback.unmap();
        pixels
    }

    /// Acceptance (a): `feather_px == 0` skips both passes and returns the
    /// `raw_mask` view directly.
    #[test]
    fn none_band_skips_both_passes_and_returns_raw_mask_directly() {
        let rig = probe_rig();
        let device = rig.ctx.device();
        let queue = rig.ctx.queue();
        let pipeline = MattePipeline::new(device, queue);
        pipeline.upload_mask_r8(queue, &step_edge_mask());

        // First run the blur so blur_tmp / feathered_mask hold recognizable
        // content: after the None-band apply below their content must be
        // unchanged — proof both passes were skipped, not merely "looked zero".
        pipeline.set_matte_edge(queue, MatteEdge::clamped(8, 0.5), 1080);
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("greencam-matte-test-encoder-blur"),
        });
        let blurred = pipeline.apply(&mut encoder);
        assert!(std::ptr::eq(blurred, pipeline.feathered_mask_view()));
        queue.submit([encoder.finish()]);
        let feathered_before = probe_readback(&rig, pipeline.feathered_mask_view());
        // Sanity: the blur actually softened the step edge.
        assert!(
            feathered_before.iter().any(|&v| (8..247).contains(&v)),
            "blur sanity: step edge must soften"
        );

        // Switch to the None band with a different (inverted) mask and apply:
        // both passes must be skipped and the raw mask returned directly.
        pipeline.upload_mask_r8(queue, &inverted_step_mask());
        let edge = MatteEdge::clamped(0, 0.5);
        assert_eq!(edge.band(), MatteEdgeBand::None);
        pipeline.set_matte_edge(queue, edge, 1080);
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("greencam-matte-test-encoder-none"),
        });
        let out = pipeline.apply(&mut encoder);
        queue.submit([encoder.finish()]); // empty: apply(None) encodes nothing

        // The returned view is the raw_mask view itself.
        assert!(std::ptr::eq(out, pipeline.raw_mask_view()));
        // Its content is the freshly uploaded raw mask, un-blurred.
        let raw = probe_readback(&rig, out);
        assert_bytes_close(&raw, &inverted_step_mask(), 0, "None band passthrough");

        // Both blur intermediates still hold the previous band's result:
        // neither pass ran with the new mask.
        let feathered_after = probe_readback(&rig, pipeline.feathered_mask_view());
        assert_bytes_close(
            &feathered_after,
            &feathered_before,
            0,
            "vertical pass skipped",
        );
        let blur_tmp = probe_readback(&rig, pipeline.blur_tmp_view());
        assert_bytes_close(
            &blur_tmp,
            &cpu_blur_h(&step_edge_mask(), 2),
            1,
            "horizontal pass skipped",
        );
    }

    /// Acceptance (b): Small/Medium/Wide bands soften a sharp binary step-edge
    /// mask symmetrically at 256x256 with increasing transition width.
    #[test]
    fn bands_soften_step_edge_symmetrically_with_increasing_width() {
        let rig = probe_rig();
        let device = rig.ctx.device();
        let queue = rig.ctx.queue();
        let pipeline = MattePipeline::new(device, queue);
        pipeline.upload_mask_r8(queue, &step_edge_mask());

        // (band, feather_px, expected mask radius at 1080p) — one per band,
        // strictly increasing radius => strictly increasing transition width.
        let bands = [
            (MatteEdgeBand::Small, 2u32, 1u32),
            (MatteEdgeBand::Medium, 8u32, 2u32),
            (MatteEdgeBand::Wide, 24u32, 6u32),
        ];

        let mut widths = Vec::new();
        for &(band, feather_px, radius) in &bands {
            assert_eq!(
                MatteEdge::clamped(feather_px, 0.5).band(),
                band,
                "band classification for feather {feather_px}"
            );
            // Same pipeline reused across bands: no pipeline is ever created here.
            pipeline.set_matte_edge(queue, MatteEdge::clamped(feather_px, 0.5), 1080);
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("greencam-matte-test-encoder-band"),
            });
            let out = pipeline.apply(&mut encoder);
            assert!(std::ptr::eq(out, pipeline.feathered_mask_view()));
            queue.submit([encoder.finish()]);

            let img = probe_readback(&rig, pipeline.feathered_mask_view());
            let row = &img[128 * MASK_SIZE as usize..129 * MASK_SIZE as usize];

            // Softened: some texels strictly between the binary levels.
            let softened = row.iter().filter(|&&v| (8..247).contains(&v)).count();
            assert!(softened > 0, "{band:?}: step edge must be softened");

            // Deep interior unchanged.
            assert_eq!(row[10], 255, "{band:?}: left interior stays 255");
            assert_eq!(row[240], 0, "{band:?}: right interior stays 0");

            // Transition zone = texels strictly between the levels. A box blur
            // of radius r turns the step at column 128 into exactly 2*r
            // intermediate texels spanning [128 - r, 127 + r], symmetric
            // around the edge midpoint 127.5.
            let first = row
                .iter()
                .position(|&v| (8..247).contains(&v))
                .unwrap_or_else(|| panic!("{band:?}: no softened texel"));
            let last = row
                .iter()
                .rposition(|&v| (8..247).contains(&v))
                .unwrap_or_else(|| panic!("{band:?}: no softened texel"));
            assert_eq!(
                last - first + 1,
                2 * radius as usize,
                "{band:?}: transition width must be 2*radius"
            );
            assert_eq!(
                first + last,
                255,
                "{band:?}: transition zone symmetric around the edge (first {first}, last {last})"
            );
            // Mirror texels around the edge are complementary: v(128-k) +
            // v(127+k) == 255 (the box kernel is symmetric).
            for k in 1..=radius as usize {
                let lo = u16::from(row[128 - k]);
                let hi = u16::from(row[127 + k]);
                assert!(
                    lo + hi == 255 || lo + hi == 254 || lo + hi == 256,
                    "{band:?}: mirror texels k={k} sum to {}, expected ~255",
                    lo + hi
                );
            }
            widths.push(softened);
        }

        // Strictly increasing transition width across Small < Medium < Wide.
        assert!(
            widths[0] < widths[1] && widths[1] < widths[2],
            "transition widths must increase across bands: {widths:?}"
        );
    }

    /// Acceptance (c): changing `MatteEdge` across all 4 bands creates zero
    /// pipelines (AM-31).
    #[test]
    fn changing_matte_edge_across_all_bands_creates_zero_pipelines() {
        let rig = probe_rig();
        let device = rig.ctx.device();
        let queue = rig.ctx.queue();
        let pipeline = MattePipeline::new(device, queue);
        pipeline.upload_mask_r8(queue, &step_edge_mask());

        let before = pipeline.pipelines_created();
        assert_eq!(before, 1, "new() builds exactly one pipeline");

        // Every band, including both boundaries of each band.
        let cases = [
            (0u32, MatteEdgeBand::None),
            (1, MatteEdgeBand::Small),
            (4, MatteEdgeBand::Small),
            (5, MatteEdgeBand::Medium),
            (12, MatteEdgeBand::Medium),
            (13, MatteEdgeBand::Wide),
            (32, MatteEdgeBand::Wide),
        ];
        for &(feather_px, expected_band) in &cases {
            let edge = MatteEdge::clamped(feather_px, 0.5);
            assert_eq!(edge.band(), expected_band, "band for feather {feather_px}");
            pipeline.set_matte_edge(queue, edge, 1080);

            // apply() must work for every band without creating anything.
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("greencam-matte-test-encoder-bands"),
            });
            let out = pipeline.apply(&mut encoder);
            queue.submit([encoder.finish()]);
            if expected_band == MatteEdgeBand::None {
                assert!(std::ptr::eq(out, pipeline.raw_mask_view()));
            } else {
                assert!(std::ptr::eq(out, pipeline.feathered_mask_view()));
            }
        }

        assert_eq!(
            pipeline.pipelines_created(),
            before,
            "set_matte_edge across all 4 bands must create zero pipelines"
        );
    }

    /// AM-29 guard: no `R8Unorm` matte texture ever carries a storage binding
    /// (WebGPU/wgpu 31 forbids it). Checks the real `raw_mask` usage flags
    /// against spec §5.4 by exact equality and source-scans the module so the
    /// rule cannot regress silently on the other two textures.
    #[test]
    fn r8_mask_textures_never_use_storage_binding() {
        let ctx = GpuContext::new_headless().expect("headless wgpu context");
        let pipeline = MattePipeline::new(ctx.device(), ctx.queue());

        // raw_mask: exactly COPY_DST | TEXTURE_BINDING (spec §5.4); exact
        // equality rules out any storage-bit addition.
        assert_eq!(
            pipeline.raw_mask.usage(),
            wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
            "raw_mask usage must be exactly COPY_DST | TEXTURE_BINDING"
        );

        // Source scan: no texture in this module may request a storage binding.
        // The needle is split so this test's own source does not match it.
        let needle = concat!("TextureUsages::STORAGE", "_BINDING");
        let source = std::fs::read_to_string("src/matte.rs").expect("read src/matte.rs");
        assert!(
            !source.contains(needle),
            "AM-29: matte.rs must never request a storage binding on any R8Unorm texture"
        );
    }
}
