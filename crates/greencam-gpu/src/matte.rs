//! Multi-resolution matte mask upload, `LetterboxUv` un-padding & `MatteEdge`
//! feather blur (spec §5.4 & §6.3; `04` §7-§8; AM-3, AM-28, AM-29).
//!
//! [`MattePipeline`] pre-allocates:
//! * `raw_mask` (`COPY_DST | TEXTURE_BINDING`, `R8Unorm`): resized only off the
//!   hot path via [`MattePipeline::ensure_raw_mask_size`] to match the active
//!   model's mask dimensions (e.g. `192²`, `256²`, `512²`, `1024²`).
//! * `blur_tmp` and `feathered_mask` (`RENDER_ATTACHMENT | TEXTURE_BINDING`,
//!   `R8Unorm`): output-aligned channel resolution (default `256²`,
//!   configurable to `512²` off the hot path via [`Self::set_channel_size`]).
//! * Two 32-byte uniform buffers (`MatteEdgeUniforms` with `uv_rect`) and one
//!   pre-built render pipeline shared by all blur and un-pad passes.
//!
//! Per frame [`MattePipeline::apply`]:
//! * `feather_px == 0 && uv_rect == IDENTITY`: skips both passes (0 GPU cost,
//!   returns `raw_mask_view`).
//! * `feather_px == 0 && uv_rect != IDENTITY`: encodes one single un-pad pass
//!   (`raw_mask -> feathered_mask`) so downstream `mask_tex` is always
//!   pixel-aligned in `[0, 1]^2`.
//! * `feather_px > 0`: encodes H-blur (+ un-pad) `raw_mask -> blur_tmp`, then
//!   V-blur `blur_tmp -> feathered_mask`.
//!
//! `R8Unorm` is never storage-bound (AM-29): masks arrive via
//! [`Queue::write_texture`][wgpu::Queue::write_texture] and results are render
//! attachments. Changing [`MatteEdge`] writes uniforms only — zero pipelines
//! created, zero ONNX reload (AM-31).

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};

use greencam_core::{LetterboxUv, MaskFormat, MatteChannelFrame, MatteEdge, MatteEdgeBand};

/// Default matte mask resolution (FROZEN, AM-3): `256x256` `R8Unorm` = 65,536 B.
pub const MASK_SIZE: u32 = 256;

/// Bytes in one default `256x256` matte mask texture.
const MASK_BYTES: usize = (MASK_SIZE * MASK_SIZE) as usize;

/// Maximum box blur taps per side (spec §5.4); mirrors `MAX_TAPS_PER_SIDE`
/// in `matte_edge.wgsl`.
const MAX_TAPS_PER_SIDE: u32 = 16;

/// Output height assumed until the first [`MattePipeline::set_matte_edge`]
/// call, so `apply` is well-defined on a freshly built pipeline (default
/// [`MatteEdge`] is a 2 px feather, radius 1 at 1080p).
const DEFAULT_OUTPUT_HEIGHT: u32 = 1080;

/// Box blur radius in mask texels for a [`MatteEdge`] feather at the current
/// output resolution (spec §5.4): `max(1, round(feather_px * 256 /
/// output_height))`, clamped to `<= 16` taps per side.
pub fn mask_blur_radius(feather_px: u32, output_height: u32) -> u32 {
    mask_blur_radius_for_size(feather_px, output_height, MASK_SIZE)
}

fn mask_blur_radius_for_size(feather_px: u32, output_height: u32, mask_size: u32) -> u32 {
    debug_assert!(output_height > 0);
    let scaled = feather_px as f32 * (mask_size as f32 / output_height as f32);
    scaled.round().max(1.0).min(MAX_TAPS_PER_SIDE as f32) as u32
}

/// GPU mirror of `matte_edge.wgsl`'s `MatteEdgeUniforms` (48 bytes).
#[repr(C)]
struct MatteEdgeUniforms {
    radius: u32,
    dir_x: f32,
    dir_y: f32,
    texel_step: f32,
    uv_rect: [f32; 4],
    smooth_amt: f32,
    _pad0: f32,
    _pad1: f32,
    _pad2: f32,
}

const _: () = assert!(std::mem::size_of::<MatteEdgeUniforms>() == 48);

/// Serializes [`MatteEdgeUniforms`] as little-endian bytes for
/// `Queue::write_buffer` (no `bytemuck` dependency in this crate).
fn uniform_bytes(u: &MatteEdgeUniforms) -> [u8; 48] {
    let mut bytes = [0u8; 48];
    bytes[0..4].copy_from_slice(&u.radius.to_le_bytes());
    bytes[4..8].copy_from_slice(&u.dir_x.to_le_bytes());
    bytes[8..12].copy_from_slice(&u.dir_y.to_le_bytes());
    bytes[12..16].copy_from_slice(&u.texel_step.to_le_bytes());
    for (i, v) in u.uv_rect.iter().enumerate() {
        bytes[16 + i * 4..20 + i * 4].copy_from_slice(&v.to_le_bytes());
    }
    bytes[32..36].copy_from_slice(&u.smooth_amt.to_le_bytes());
    bytes
}

const fn band_to_u8(band: MatteEdgeBand) -> u8 {
    match band {
        MatteEdgeBand::None => 0,
        MatteEdgeBand::Small => 1,
        MatteEdgeBand::Medium => 2,
        MatteEdgeBand::Wide => 3,
    }
}

fn is_identity_uv(uv: LetterboxUv) -> bool {
    uv == LetterboxUv::IDENTITY
}

/// Pre-allocated matte mask pipeline with variable `raw_mask` dimensions and
/// `LetterboxUv` un-padding into an output-aligned channel mask (spec §5.4 & §6.3).
pub struct MattePipeline {
    /// Un-blurred uploaded mask (`COPY_DST | TEXTURE_BINDING`, AM-29: never
    /// `STORAGE_BINDING`).
    raw_mask: wgpu::Texture,
    raw_mask_view: wgpu::TextureView,
    raw_size: (u32, u32),
    /// Horizontal-pass output / vertical-pass input (`RENDER_ATTACHMENT |
    /// TEXTURE_BINDING`).
    blur_tmp_view: wgpu::TextureView,
    /// Un-padded and/or doubly-blurred output-aligned mask
    /// (`RENDER_ATTACHMENT | TEXTURE_BINDING`).
    feathered_mask_view: wgpu::TextureView,
    channel_size: u32,
    uniforms_h: wgpu::Buffer,
    uniforms_v: wgpu::Buffer,
    sampler: wgpu::Sampler,
    bind_group_layout: wgpu::BindGroupLayout,
    bind_group_h: wgpu::BindGroup,
    bind_group_v: wgpu::BindGroup,
    pipeline: wgpu::RenderPipeline,
    band: AtomicU8,
    needs_unpad: AtomicBool,
    uv_bits: [AtomicU32; 4],
    last_radius: AtomicU32,
    smooth_bits: AtomicU32,
    alpha_scratch: Vec<u8>,
    pipelines_created: u32,
}

impl MattePipeline {
    /// Allocates the default `256x256` `R8Unorm` matte textures, 32-byte
    /// direction uniform buffers, nearest/ClampToEdge sampler, pre-built bind
    /// groups, and single render pipeline.
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Self {
        let raw_mask = create_raw_mask_texture(device, queue, MASK_SIZE, MASK_SIZE);
        let raw_mask_view = raw_mask.create_view(&wgpu::TextureViewDescriptor::default());
        let blur_tmp = create_channel_texture(device, "greencam-matte-blur-tmp", MASK_SIZE);
        let feathered_mask =
            create_channel_texture(device, "greencam-matte-feathered-mask", MASK_SIZE);
        let blur_tmp_view = blur_tmp.create_view(&wgpu::TextureViewDescriptor::default());
        let feathered_mask_view =
            feathered_mask.create_view(&wgpu::TextureViewDescriptor::default());

        let uniforms_h = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("greencam-matte-uniforms-h"),
            size: 48,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let uniforms_v = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("greencam-matte-uniforms-v"),
            size: 48,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("greencam-matte-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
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
                        min_binding_size: std::num::NonZeroU64::new(48),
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

        let bind_group_h = make_bind_group(
            device,
            &bind_group_layout,
            &uniforms_h,
            &raw_mask_view,
            &sampler,
            "greencam-matte-bg-h",
        );
        let bind_group_v = make_bind_group(
            device,
            &bind_group_layout,
            &uniforms_v,
            &blur_tmp_view,
            &sampler,
            "greencam-matte-bg-v",
        );

        let default_edge = MatteEdge::default();
        let default_radius =
            mask_blur_radius_for_size(default_edge.feather_px, DEFAULT_OUTPUT_HEIGHT, MASK_SIZE);
        let id = LetterboxUv::IDENTITY;
        let this = Self {
            raw_mask,
            raw_mask_view,
            raw_size: (MASK_SIZE, MASK_SIZE),
            blur_tmp_view,
            feathered_mask_view,
            channel_size: MASK_SIZE,
            uniforms_h,
            uniforms_v,
            sampler,
            bind_group_layout,
            bind_group_h,
            bind_group_v,
            pipeline,
            band: AtomicU8::new(band_to_u8(default_edge.band())),
            needs_unpad: AtomicBool::new(false),
            uv_bits: [
                AtomicU32::new(id.u0.to_bits()),
                AtomicU32::new(id.v0.to_bits()),
                AtomicU32::new(id.du.to_bits()),
                AtomicU32::new(id.dv.to_bits()),
            ],
            last_radius: AtomicU32::new(default_radius),
            smooth_bits: AtomicU32::new(0.0_f32.to_bits()),
            alpha_scratch: vec![0u8; MASK_BYTES],
            pipelines_created: 1,
        };
        this.write_uniforms(queue, default_radius);
        this
    }

    /// Resizes `raw_mask` off the hot path when the model's mask dimensions
    /// change (e.g. `192²`, `256²`, `512²`, `1024²`). No-op if dimensions match.
    /// Never creates a render pipeline.
    pub fn ensure_raw_mask_size(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        w: u32,
        h: u32,
    ) {
        if w == 0 || h == 0 || self.raw_size == (w, h) {
            return;
        }
        let raw_mask = create_raw_mask_texture(device, queue, w, h);
        let raw_mask_view = raw_mask.create_view(&wgpu::TextureViewDescriptor::default());
        self.bind_group_h = make_bind_group(
            device,
            &self.bind_group_layout,
            &self.uniforms_h,
            &raw_mask_view,
            &self.sampler,
            "greencam-matte-bg-h",
        );
        self.raw_mask = raw_mask;
        self.raw_mask_view = raw_mask_view;
        self.raw_size = (w, h);
    }

    /// Configures the output-aligned `channel_mask` resolution (`blur_tmp` and
    /// `feathered_mask`, default `256`, optional `512`) off the hot path. No-op
    /// if unchanged. Never creates a render pipeline.
    pub fn set_channel_size(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, size: u32) {
        if size == 0 || self.channel_size == size {
            return;
        }
        let blur_tmp = create_channel_texture(device, "greencam-matte-blur-tmp", size);
        let feathered_mask = create_channel_texture(device, "greencam-matte-feathered-mask", size);
        self.blur_tmp_view = blur_tmp.create_view(&wgpu::TextureViewDescriptor::default());
        self.feathered_mask_view =
            feathered_mask.create_view(&wgpu::TextureViewDescriptor::default());
        self.bind_group_v = make_bind_group(
            device,
            &self.bind_group_layout,
            &self.uniforms_v,
            &self.blur_tmp_view,
            &self.sampler,
            "greencam-matte-bg-v",
        );
        self.channel_size = size;
        let radius = self.last_radius.load(Ordering::Acquire);
        self.write_uniforms(queue, radius);
    }

    /// Current `(width, height)` of `raw_mask`.
    #[must_use]
    pub fn raw_mask_size(&self) -> (u32, u32) {
        self.raw_size
    }

    /// Current square side length of the output-aligned `channel_mask`.
    #[must_use]
    pub fn channel_size(&self) -> u32 {
        self.channel_size
    }

    /// Current active-image [`LetterboxUv`] applied during un-padding.
    #[must_use]
    pub fn uv_rect(&self) -> LetterboxUv {
        LetterboxUv {
            u0: f32::from_bits(self.uv_bits[0].load(Ordering::Acquire)),
            v0: f32::from_bits(self.uv_bits[1].load(Ordering::Acquire)),
            du: f32::from_bits(self.uv_bits[2].load(Ordering::Acquire)),
            dv: f32::from_bits(self.uv_bits[3].load(Ordering::Acquire)),
        }
    }

    /// `true` when `uv_rect` differs from [`LetterboxUv::IDENTITY`].
    #[must_use]
    pub fn needs_unpad(&self) -> bool {
        self.needs_unpad.load(Ordering::Acquire)
    }

    /// Uploads an `R8Unorm` mask matching [`Self::raw_mask_size`] into
    /// `raw_mask` via [`Queue::write_texture`][wgpu::Queue::write_texture].
    pub fn upload_mask_r8(&self, queue: &wgpu::Queue, mask: &[u8]) {
        let (w, h) = self.raw_size;
        let expected = (w * h) as usize;
        assert_eq!(
            mask.len(),
            expected,
            "matte mask must be exactly {expected} bytes ({w}x{h} R8Unorm)"
        );
        queue.write_texture(
            self.raw_mask.as_image_copy(),
            mask,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(w),
                rows_per_image: Some(h),
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
    }

    /// Uploads a [`MatteChannelFrame`] into `raw_mask`, resizing off the hot
    /// path only if dimensions changed and updating `uv_rect` uniforms when
    /// changed. Handles both [`MaskFormat::AlphaR8`] and
    /// [`MaskFormat::FgrAlphaRgba8`] (extracting alpha into a reused scratch
    /// buffer with zero steady-state allocation).
    pub fn upload_mask_from_frame(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        frame: &MatteChannelFrame,
    ) {
        if frame.width == 0 || frame.height == 0 {
            return;
        }
        self.ensure_raw_mask_size(device, queue, frame.width, frame.height);
        if self.uv_rect() != frame.uv_rect {
            self.set_uv_rect(queue, frame.uv_rect);
        }

        let px_count = (frame.width as usize) * (frame.height as usize);
        let expected = px_count * frame.format.bytes_per_pixel();
        assert_eq!(
            frame.data.len(),
            expected,
            "matte frame must be exactly {expected} bytes ({}x{} {:?})",
            frame.width,
            frame.height,
            frame.format
        );

        match frame.format {
            MaskFormat::AlphaR8 => self.upload_mask_r8(queue, &frame.data),
            MaskFormat::FgrAlphaRgba8 => {
                if self.alpha_scratch.len() != px_count {
                    self.alpha_scratch.resize(px_count, 0);
                }
                let (pixels, _) = frame.data.as_chunks::<4>();
                for (dst, rgba) in self.alpha_scratch.iter_mut().zip(pixels) {
                    *dst = rgba[3];
                }
                self.upload_mask_r8(queue, &self.alpha_scratch);
            }
        }
    }

    /// Updates the active-image [`LetterboxUv`] un-pad rectangle. Uniform write
    /// only — zero pipeline creation and zero ONNX reload.
    pub fn set_uv_rect(&self, queue: &wgpu::Queue, uv_rect: LetterboxUv) {
        self.uv_bits[0].store(uv_rect.u0.to_bits(), Ordering::Release);
        self.uv_bits[1].store(uv_rect.v0.to_bits(), Ordering::Release);
        self.uv_bits[2].store(uv_rect.du.to_bits(), Ordering::Release);
        self.uv_bits[3].store(uv_rect.dv.to_bits(), Ordering::Release);
        self.needs_unpad
            .store(!is_identity_uv(uv_rect), Ordering::Release);
        let radius = self.last_radius.load(Ordering::Acquire);
        self.write_uniforms(queue, radius);
    }

    /// Updates the feather parameters and writes both direction uniform
    /// buffers. Zero pipeline creation, zero ONNX reload (AM-31).
    pub fn set_matte_edge(&self, queue: &wgpu::Queue, edge: MatteEdge, output_height: u32) {
        let edge = MatteEdge::clamped(edge.feather_px, edge.threshold);
        let band = edge.band();
        let radius = mask_blur_radius_for_size(edge.feather_px, output_height, self.channel_size);
        self.band.store(band_to_u8(band), Ordering::Release);
        self.last_radius.store(radius, Ordering::Release);
        self.write_uniforms(queue, radius);
    }

    /// Updates contour anti-aliasing / smoothing strength (`0.0..=1.0`, `NaN` -> `0.0`).
    /// Uniform write only — zero pipeline creation and zero ONNX reload.
    pub fn set_matte_smooth(&self, queue: &wgpu::Queue, smooth: f32) {
        let clamped = if smooth.is_nan() {
            0.0
        } else {
            smooth.clamp(0.0, 1.0)
        };
        if clamped.to_bits() == self.smooth_bits.load(Ordering::Acquire) {
            return;
        }
        self.smooth_bits.store(clamped.to_bits(), Ordering::Release);
        let radius = self.last_radius.load(Ordering::Acquire);
        self.write_uniforms(queue, radius);
    }

    /// Returns the current contour smoothing strength in `0.0..=1.0`.
    #[must_use]
    pub fn matte_smooth(&self) -> f32 {
        f32::from_bits(self.smooth_bits.load(Ordering::Acquire))
    }

    fn write_uniforms(&self, queue: &wgpu::Queue, feather_radius: u32) {
        let uv = self.uv_rect();
        let texel_step = 1.0 / self.channel_size as f32;
        let smooth = self.matte_smooth();
        let smooth_radius = if smooth > 0.0 {
            (smooth * 6.0).ceil().clamp(1.0, MAX_TAPS_PER_SIDE as f32) as u32
        } else {
            0
        };
        let none_band = self.band.load(Ordering::Acquire) == band_to_u8(MatteEdgeBand::None);
        let radius = if none_band {
            smooth_radius
        } else {
            feather_radius.max(smooth_radius)
        };
        let single_unpad = radius == 0 && self.needs_unpad.load(Ordering::Acquire);
        let h = MatteEdgeUniforms {
            radius: if single_unpad { 0 } else { radius },
            dir_x: if single_unpad { 0.0 } else { 1.0 },
            dir_y: 0.0,
            texel_step,
            uv_rect: [uv.u0, uv.v0, uv.du, uv.dv],
            smooth_amt: smooth,
            _pad0: 0.0,
            _pad1: 0.0,
            _pad2: 0.0,
        };
        let v = MatteEdgeUniforms {
            radius,
            dir_x: 0.0,
            dir_y: 1.0,
            texel_step,
            uv_rect: [0.0, 0.0, 1.0, 1.0],
            smooth_amt: smooth,
            _pad0: 0.0,
            _pad1: 0.0,
            _pad2: 0.0,
        };
        queue.write_buffer(&self.uniforms_h, 0, &uniform_bytes(&h));
        queue.write_buffer(&self.uniforms_v, 0, &uniform_bytes(&v));
    }

    /// Encodes this frame's matte edge and un-pad processing into `encoder` and
    /// returns the view downstream compositing should sample:
    ///
    /// * `feather_px == 0 && smooth == 0 && uv_rect == IDENTITY`: skips both passes (0 GPU
    ///   cost), returns `raw_mask_view`.
    /// * `feather_px == 0 && smooth == 0 && uv_rect != IDENTITY`: encodes one single un-pad
    ///   pass (`raw_mask -> feathered_mask`), returns `feathered_mask_view`.
    /// * `feather_px > 0 || smooth > 0`: encodes H-blur (+ un-pad) `raw_mask -> blur_tmp`,
    ///   then V-blur (+ contour AA when `smooth > 0`) `blur_tmp -> feathered_mask`, returns
    ///   `feathered_mask_view`.
    pub fn apply(&self, encoder: &mut wgpu::CommandEncoder) -> &wgpu::TextureView {
        let none_band = self.band.load(Ordering::Acquire) == band_to_u8(MatteEdgeBand::None)
            && self.matte_smooth() <= 0.0;
        let unpad = self.needs_unpad.load(Ordering::Acquire);

        if none_band && !unpad {
            return &self.raw_mask_view;
        }

        if none_band {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("greencam-matte-pass-unpad"),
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
            pass.set_bind_group(0, &self.bind_group_h, &[]);
            pass.draw(0..3, 0..1);
            return &self.feathered_mask_view;
        }

        {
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

    /// Returns the view downstream compositing should bind as `mask_tex` for
    /// the current band and `uv_rect`.
    #[must_use]
    pub fn output_mask_view(&self) -> &wgpu::TextureView {
        if self.band.load(Ordering::Acquire) == band_to_u8(MatteEdgeBand::None)
            && self.matte_smooth() <= 0.0
            && !self.needs_unpad.load(Ordering::Acquire)
        {
            &self.raw_mask_view
        } else {
            &self.feathered_mask_view
        }
    }

    /// The `raw_mask` view.
    pub fn raw_mask_view(&self) -> &wgpu::TextureView {
        &self.raw_mask_view
    }

    /// The `feathered_mask` view (un-padded and/or doubly-blurred mask).
    pub fn feathered_mask_view(&self) -> &wgpu::TextureView {
        &self.feathered_mask_view
    }

    /// The `blur_tmp` intermediate view.
    pub fn blur_tmp_view(&self) -> &wgpu::TextureView {
        &self.blur_tmp_view
    }

    /// Number of render pipelines this object has ever created. Always `1`.
    pub fn pipelines_created(&self) -> u32 {
        self.pipelines_created
    }
}

fn create_raw_mask_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    width: u32,
    height: u32,
) -> wgpu::Texture {
    let extent = wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    };
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("greencam-matte-raw-mask"),
        size: extent,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::R8Unorm,
        usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    queue.write_texture(
        tex.as_image_copy(),
        &vec![0u8; (width * height) as usize],
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width),
            rows_per_image: Some(height),
        },
        extent,
    );
    tex
}

fn create_channel_texture(device: &wgpu::Device, label: &str, size: u32) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::R8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
}

fn make_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    uniforms: &wgpu::Buffer,
    view: &wgpu::TextureView,
    sampler: &wgpu::Sampler,
    label: &str,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some(label),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: uniforms.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ingest::GpuContext;
    use greencam_core::{EpName, FrameSeq};

    fn step_edge_mask() -> [u8; MASK_BYTES] {
        let mut mask = [0u8; MASK_BYTES];
        for row in mask.chunks_mut(MASK_SIZE as usize) {
            row[..128].fill(255);
        }
        mask
    }

    fn inverted_step_mask() -> [u8; MASK_BYTES] {
        let mut mask = step_edge_mask();
        for byte in mask.iter_mut() {
            *byte = 255 - *byte;
        }
        mask
    }

    fn cpu_blur_h(src: &[u8], radius: u32) -> Vec<u8> {
        let sigma = (radius as f32 * 0.5).max(0.5);
        let inv_two_sigma2 = 0.5 / (sigma * sigma);
        let mut out = vec![0u8; src.len()];
        for (y, row) in out.chunks_mut(MASK_SIZE as usize).enumerate() {
            let src_row = &src[y * MASK_SIZE as usize..(y + 1) * MASK_SIZE as usize];
            for (x, slot) in row.iter_mut().enumerate() {
                let mut sum = 0.0f32;
                let mut wsum = 0.0f32;
                for o in -(radius as i32)..=(radius as i32) {
                    let fo = o as f32;
                    let w = (-(fo * fo) * inv_two_sigma2).exp();
                    let xx = (x as i32 + o).clamp(0, MASK_SIZE as i32 - 1) as usize;
                    sum += src_row[xx] as f32 * w;
                    wsum += w;
                }
                *slot = (sum / wsum).round() as u8;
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

    #[test]
    fn mask_blur_radius_scales_to_mask_resolution_and_clamps() {
        assert_eq!(mask_blur_radius(0, 1080), 1);
        assert_eq!(mask_blur_radius(2, 1080), 1);
        assert_eq!(mask_blur_radius(8, 1080), 2);
        assert_eq!(mask_blur_radius(24, 1080), 6);
        assert_eq!(mask_blur_radius(32, 1080), 8);
        assert_eq!(mask_blur_radius(32, 256), 16);
        assert_eq!(mask_blur_radius(1000, 256), 16);
    }

    #[test]
    fn matte_edge_uniforms_layout_is_48_bytes_little_endian() {
        assert_eq!(std::mem::size_of::<MatteEdgeUniforms>(), 48);
        let bytes = uniform_bytes(&MatteEdgeUniforms {
            radius: 0x0102_0304,
            dir_x: 1.0,
            dir_y: 0.0,
            texel_step: 0.25,
            uv_rect: [0.0, 0.25, 1.0, 0.5],
            smooth_amt: 0.75,
            _pad0: 0.0,
            _pad1: 0.0,
            _pad2: 0.0,
        });
        assert_eq!(&bytes[0..4], &0x0102_0304u32.to_le_bytes());
        assert_eq!(&bytes[4..8], &1.0f32.to_le_bytes());
        assert_eq!(&bytes[8..12], &0.0f32.to_le_bytes());
        assert_eq!(&bytes[12..16], &0.25f32.to_le_bytes());
        assert_eq!(&bytes[16..20], &0.0f32.to_le_bytes());
        assert_eq!(&bytes[20..24], &0.25f32.to_le_bytes());
        assert_eq!(&bytes[24..28], &1.0f32.to_le_bytes());
        assert_eq!(&bytes[28..32], &0.5f32.to_le_bytes());
        assert_eq!(&bytes[32..36], &0.75f32.to_le_bytes());
    }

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
                pixels[y * MASK_SIZE as usize + x] = row[x * 4];
            }
        }
        drop(mapped);
        readback.unmap();
        pixels
    }

    #[test]
    fn none_band_skips_both_passes_and_returns_raw_mask_directly() {
        let rig = probe_rig();
        let device = rig.ctx.device();
        let queue = rig.ctx.queue();
        let pipeline = MattePipeline::new(device, queue);
        pipeline.upload_mask_r8(queue, &step_edge_mask());

        pipeline.set_matte_edge(queue, MatteEdge::clamped(8, 0.5), 1080);
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("greencam-matte-test-encoder-blur"),
        });
        let blurred = pipeline.apply(&mut encoder);
        assert!(std::ptr::eq(blurred, pipeline.feathered_mask_view()));
        queue.submit([encoder.finish()]);
        let feathered_before = probe_readback(&rig, pipeline.feathered_mask_view());
        assert!(
            feathered_before.iter().any(|&v| (8..247).contains(&v)),
            "blur sanity: step edge must soften"
        );

        pipeline.upload_mask_r8(queue, &inverted_step_mask());
        let edge = MatteEdge::clamped(0, 0.5);
        assert_eq!(edge.band(), MatteEdgeBand::None);
        pipeline.set_matte_edge(queue, edge, 1080);
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("greencam-matte-test-encoder-none"),
        });
        let out = pipeline.apply(&mut encoder);
        queue.submit([encoder.finish()]);

        assert!(std::ptr::eq(out, pipeline.raw_mask_view()));
        let raw = probe_readback(&rig, out);
        assert_bytes_close(&raw, &inverted_step_mask(), 0, "None band passthrough");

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

    #[test]
    fn bands_soften_step_edge_symmetrically_with_increasing_width() {
        let rig = probe_rig();
        let device = rig.ctx.device();
        let queue = rig.ctx.queue();
        let pipeline = MattePipeline::new(device, queue);
        pipeline.upload_mask_r8(queue, &step_edge_mask());

        let bands = [
            (MatteEdgeBand::Small, 2u32, 1u32),
            (MatteEdgeBand::Medium, 8u32, 2u32),
            (MatteEdgeBand::Wide, 24u32, 6u32),
        ];

        let mut widths = Vec::new();
        for &(band, feather_px, radius) in &bands {
            assert_eq!(MatteEdge::clamped(feather_px, 0.5).band(), band);
            pipeline.set_matte_edge(queue, MatteEdge::clamped(feather_px, 0.5), 1080);
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("greencam-matte-test-encoder-band"),
            });
            let out = pipeline.apply(&mut encoder);
            assert!(std::ptr::eq(out, pipeline.feathered_mask_view()));
            queue.submit([encoder.finish()]);

            let img = probe_readback(&rig, pipeline.feathered_mask_view());
            let row = &img[128 * MASK_SIZE as usize..129 * MASK_SIZE as usize];

            let softened = row.iter().filter(|&&v| (8..247).contains(&v)).count();
            assert!(softened > 0, "{band:?}: step edge must be softened");
            assert_eq!(row[10], 255, "{band:?}: left interior stays 255");
            assert_eq!(row[240], 0, "{band:?}: right interior stays 0");

            let first = row.iter().position(|&v| (8..247).contains(&v)).unwrap();
            let last = row.iter().rposition(|&v| (8..247).contains(&v)).unwrap();
            assert!(
                last - first < 2 * radius as usize,
                "{band:?}: Gaussian tail ({}) exceeded 2*radius ({})",
                last - first + 1,
                2 * radius
            );
            assert_eq!(first + last, 255);
            for k in 1..=radius as usize {
                let lo = u16::from(row[128 - k]);
                let hi = u16::from(row[127 + k]);
                assert!(lo + hi == 255 || lo + hi == 254 || lo + hi == 256);
            }
            widths.push(softened);
        }

        assert!(widths[0] < widths[1] && widths[1] < widths[2]);
    }

    #[test]
    fn changing_matte_edge_across_all_bands_creates_zero_pipelines() {
        let rig = probe_rig();
        let device = rig.ctx.device();
        let queue = rig.ctx.queue();
        let pipeline = MattePipeline::new(device, queue);
        pipeline.upload_mask_r8(queue, &step_edge_mask());

        let before = pipeline.pipelines_created();
        assert_eq!(before, 1);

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
            pipeline.set_matte_edge(queue, edge, 1080);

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

        assert_eq!(pipeline.pipelines_created(), before);
    }

    #[test]
    fn smooth_rounds_jagged_bump_and_creates_zero_pipelines() {
        let rig = probe_rig();
        let device = rig.ctx.device();
        let queue = rig.ctx.queue();
        let pipeline = MattePipeline::new(device, queue);
        let mut mask = step_edge_mask();
        // Add a small 2x2 bump protruding into the background along the vertical edge.
        for y in 127..129 {
            for x in 128..130 {
                mask[y * MASK_SIZE as usize + x] = 255;
            }
        }
        pipeline.upload_mask_r8(queue, &mask);

        // feather=0, smooth=0 skips both passes.
        let before = pipeline.pipelines_created();
        pipeline.set_matte_edge(queue, MatteEdge::clamped(0, 0.5), 1080);
        pipeline.set_matte_smooth(queue, 0.0);
        let mut enc0 = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("test-smooth-off"),
        });
        let out0 = pipeline.apply(&mut enc0);
        assert!(std::ptr::eq(out0, pipeline.raw_mask_view()));
        queue.submit([enc0.finish()]);

        // feather=0, smooth=0.75 activates Gaussian + centered smoothstep AA.
        pipeline.set_matte_smooth(queue, 0.75);
        let mut enc1 = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("test-smooth-on"),
        });
        let out1 = pipeline.apply(&mut enc1);
        assert!(std::ptr::eq(out1, pipeline.feathered_mask_view()));
        queue.submit([enc1.finish()]);

        let img = probe_readback(&rig, out1);
        let bump_tip = img[127 * MASK_SIZE as usize + 129];
        assert!(
            bump_tip < 180,
            "expected bump tip rounded down, got {bump_tip}"
        );
        assert_eq!(img[127 * MASK_SIZE as usize + 10], 255);
        assert_eq!(img[127 * MASK_SIZE as usize + 240], 0);
        assert_eq!(pipeline.pipelines_created(), before);
    }

    #[test]
    fn unpad_single_pass_and_two_pass_align_asymmetric_letterbox() {
        let rig = probe_rig();
        let device = rig.ctx.device();
        let queue = rig.ctx.queue();
        let mut pipeline = MattePipeline::new(device, queue);

        // Asymmetric active rect inside 256x256: top half of active rect = 220,
        // bottom half = 60, outside active rect = 0.
        let uv_rect = LetterboxUv {
            u0: 0.0,
            v0: 0.25,
            du: 1.0,
            dv: 0.5,
        };
        let mut raw = vec![0u8; MASK_BYTES];
        for y in 0..256 {
            let v = if (64..128).contains(&y) {
                220
            } else if (128..192).contains(&y) {
                60
            } else {
                0
            };
            raw[y * 256..(y + 1) * 256].fill(v);
        }

        pipeline.upload_mask_from_frame(
            device,
            queue,
            &MatteChannelFrame {
                data: raw,
                width: 256,
                height: 256,
                format: MaskFormat::AlphaR8,
                uv_rect,
                seq: FrameSeq(1),
                pts_ns: 10,
                provider: EpName::Cpu,
            },
        );
        assert!(pipeline.needs_unpad());

        // Single-pass un-pad (feather_px == 0 && uv_rect != IDENTITY).
        pipeline.set_matte_edge(queue, MatteEdge::clamped(0, 0.5), 1080);
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("test-unpad-single"),
        });
        let out = pipeline.apply(&mut encoder);
        assert!(std::ptr::eq(out, pipeline.feathered_mask_view()));
        assert!(std::ptr::eq(
            pipeline.output_mask_view(),
            pipeline.feathered_mask_view()
        ));
        queue.submit([encoder.finish()]);

        let single = probe_readback(&rig, out);
        assert_eq!(single[16 * 256 + 128], 220, "top active row un-padded");
        assert_eq!(single[240 * 256 + 128], 60, "bottom active row un-padded");

        // Two-pass blur + un-pad (feather_px > 0 && uv_rect != IDENTITY).
        pipeline.set_matte_edge(queue, MatteEdge::clamped(4, 0.5), 1080);
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("test-unpad-two-pass"),
        });
        let out2 = pipeline.apply(&mut encoder);
        assert!(std::ptr::eq(out2, pipeline.feathered_mask_view()));
        queue.submit([encoder.finish()]);

        let blurred = probe_readback(&rig, out2);
        assert_eq!(blurred[16 * 256 + 128], 220, "top interior after 2-pass");
        assert_eq!(blurred[240 * 256 + 128], 60, "bottom interior after 2-pass");
    }

    #[test]
    fn upload_mask_from_frame_extracts_fgr_alpha_and_resizes_raw() {
        let rig = probe_rig();
        let device = rig.ctx.device();
        let queue = rig.ctx.queue();
        let mut pipeline = MattePipeline::new(device, queue);

        let w = 192u32;
        let h = 192u32;
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        for y in 0..h as usize {
            for x in 0..w as usize {
                let idx = (y * w as usize + x) * 4;
                rgba[idx] = 10;
                rgba[idx + 1] = 20;
                rgba[idx + 2] = 30;
                rgba[idx + 3] = if x < (w as usize / 2) { 240 } else { 15 };
            }
        }

        let before_pipelines = pipeline.pipelines_created();
        pipeline.upload_mask_from_frame(
            device,
            queue,
            &MatteChannelFrame {
                data: rgba,
                width: w,
                height: h,
                format: MaskFormat::FgrAlphaRgba8,
                uv_rect: LetterboxUv::IDENTITY,
                seq: FrameSeq(2),
                pts_ns: 20,
                provider: EpName::Cpu,
            },
        );
        assert_eq!(pipeline.raw_mask_size(), (192, 192));
        assert_eq!(pipeline.pipelines_created(), before_pipelines);

        let raw = probe_readback(&rig, pipeline.raw_mask_view());
        assert_eq!(raw[128 * 256 + 32], 240, "left half alpha extracted");
        assert_eq!(raw[128 * 256 + 220], 15, "right half alpha extracted");
    }

    #[test]
    fn r8_mask_textures_never_use_storage_binding() {
        let ctx = GpuContext::new_headless().expect("headless wgpu context");
        let pipeline = MattePipeline::new(ctx.device(), ctx.queue());

        assert_eq!(
            pipeline.raw_mask.usage(),
            wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
            "raw_mask usage must be exactly COPY_DST | TEXTURE_BINDING"
        );

        let needle = concat!("TextureUsages::STORAGE", "_BINDING");
        let source = std::fs::read_to_string("src/matte.rs").expect("read src/matte.rs");
        assert!(
            !source.contains(needle),
            "AM-29: matte.rs must never request a storage binding on any R8Unorm texture"
        );
    }
}
