//! M10 popup window and direct GPU presentation backend.
//!
//! The window lifecycle lives here as well as the blit implementation. The
//! backend owns only device-bound resources; frame data remains in the
//! compositor's preview-slot textures.

use std::borrow::Cow;
use std::num::NonZeroU64;

use greencam_core::{OutputOrientation, OutputPreset};
use greencam_gpu::compositor::PreviewSlot;
use wgpu::{CommandEncoder, Device, Queue, TextureFormat, TextureView};
use winit::dpi::LogicalSize;
use winit::event_loop::ActiveEventLoop;
use winit::window::{Window, WindowAttributes};

use crate::app::preview_window::{
    initial_window_size_or_preset_for, popup_fit_transform, PREVIEW_WINDOW_TITLE,
};
use crate::surface::{
    PresenterError, PresenterPort, PreviewPresenter, SurfaceApi, SurfaceFactory, UiRendererBackend,
    WgpuSurfaceApi,
};

/// One normal resizable popup window and its presentation resources.
pub struct PreviewWindow {
    pub(crate) window: std::sync::Arc<Window>,
    pub(crate) presenter: PreviewPresenter,
    pub(crate) backend: PreviewBlitBackend,
}

impl PreviewWindow {
    /// Whether the window and its configured surface can accept a blit.
    /// Minimization is handled separately by the arrival-cadence contract.
    pub fn has_presentable_surface(&self) -> bool {
        let window_size = self.window.inner_size();
        let surface_size = self.presenter.surface_size();
        window_size.width > 0 && window_size.height > 0 && surface_size.0 > 0 && surface_size.1 > 0
    }

    /// Create a popup at the approved output-preset size, clamped to 80% of
    /// the primary monitor. The caller binds compositor slots after creation.
    pub fn create(
        event_loop: &ActiveEventLoop,
        instance: &wgpu::Instance,
        adapter: &wgpu::Adapter,
        device: &Device,
        queue: &Queue,
        preset: OutputPreset,
        orientation: OutputOrientation,
    ) -> Result<Self, String> {
        let monitor = event_loop.primary_monitor().map(|monitor| {
            let size = monitor.size().to_logical::<u32>(monitor.scale_factor());
            (size.width, size.height)
        });
        let size = initial_window_size_or_preset_for(preset, orientation, monitor);
        let attrs = WindowAttributes::default()
            .with_title(PREVIEW_WINDOW_TITLE)
            .with_inner_size(LogicalSize::new(f64::from(size.0), f64::from(size.1)))
            .with_resizable(true)
            .with_visible(false);
        let window: std::sync::Arc<Window> = std::sync::Arc::new(
            event_loop
                .create_window(attrs)
                .map_err(|err| format!("preview window creation failed: {err}"))?,
        );
        let surface = instance
            .create_surface(std::sync::Arc::clone(&window))
            .map_err(|err| format!("preview surface creation failed: {err}"))?;
        let capabilities = surface.get_capabilities(adapter);
        let factory_window = std::sync::Arc::clone(&window);
        let factory_instance = instance.clone();
        let factory: SurfaceFactory = Box::new(move || {
            factory_instance
                .create_surface(std::sync::Arc::clone(&factory_window))
                .map(|surface| Box::new(WgpuSurfaceApi::new(surface)) as Box<dyn SurfaceApi>)
                .map_err(|err| PresenterError::SurfaceCreation(err.to_string()))
        });
        let mut presenter = PreviewPresenter::new(device.clone(), queue.clone(), Some(factory));
        let physical = window.inner_size();
        presenter
            .attach_surface(
                Box::new(WgpuSurfaceApi::new(surface)),
                &capabilities,
                (physical.width, physical.height),
            )
            .map_err(|err| format!("preview surface configure failed: {err}"))?;
        let backend = PreviewBlitBackend::new(device, queue, presenter.surface_format());
        window.set_visible(true);
        Ok(Self {
            window,
            presenter,
            backend,
        })
    }
}

struct PreviewBlitGpuState {
    pipeline: wgpu::RenderPipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    uniform_buffer: wgpu::Buffer,
    sampler: wgpu::Sampler,
}

impl PreviewBlitGpuState {
    fn create(device: &Device, target_format: TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("preview_blit"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(include_str!(
                "shaders/preview_blit.wgsl"
            ))),
        });
        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("preview_blit_bind_group_layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        has_dynamic_offset: false,
                        min_binding_size: NonZeroU64::new(16),
                        ty: wgpu::BufferBindingType::Uniform,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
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
            label: Some("preview_blit_pipeline_layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("preview_blit_pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("preview_blit_uniforms"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("preview_blit_sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });
        Self {
            pipeline,
            bind_group_layout,
            uniform_buffer,
            sampler,
        }
    }

    fn make_bind_group(&self, device: &Device, view: &TextureView) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("preview_blit_slot_bind_group"),
            layout: &self.bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &self.uniform_buffer,
                        offset: 0,
                        size: None,
                    }),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        })
    }
}

/// Direct fullscreen blit of the active compositor preview slot.
///
/// Pipelines, the uniform buffer, sampler, and slot bind groups are created at
/// construction/rebind time. Encoding creates no GPU resource and performs no
/// CPU frame copy.
pub struct PreviewBlitBackend {
    device: Device,
    queue: Queue,
    state: PreviewBlitGpuState,
    slot_bind_groups: [Option<wgpu::BindGroup>; 3],
    slot_sizes: [(u32, u32); 3],
    active_slot: PreviewSlot,
    mirror_preview: bool,
    mirror_output: bool,
    previous_transform: Option<[f32; 4]>,
}

impl PreviewBlitBackend {
    #[must_use]
    pub fn new(device: &Device, queue: &Queue, target_format: TextureFormat) -> Self {
        Self {
            device: device.clone(),
            queue: queue.clone(),
            state: PreviewBlitGpuState::create(device, target_format),
            slot_bind_groups: std::array::from_fn(|_| None),
            slot_sizes: [(0, 0); 3],
            active_slot: PreviewSlot::CameraBase,
            mirror_preview: false,
            mirror_output: false,
            previous_transform: None,
        }
    }

    /// Select the clean compositor result and the output orientation for the
    /// next popup encode. Compare is intentionally not an input here.
    pub fn set_frame(&mut self, slot: PreviewSlot, mirror_preview: bool, mirror_output: bool) {
        self.active_slot = slot;
        self.mirror_preview = mirror_preview;
        self.mirror_output = mirror_output;
    }

    pub fn bind_external_texture(&mut self, slot: PreviewSlot, view: &TextureView) {
        let size = view.texture().size();
        self.slot_sizes[slot as usize] = (size.width, size.height);
        let bind_group = self.state.make_bind_group(&self.device, view);
        self.slot_bind_groups[slot as usize] = Some(bind_group);
    }

    fn update_uniforms(&mut self, transform: Option<[f32; 4]>) {
        if self.previous_transform == transform {
            return;
        }
        if let Some(transform) = transform {
            let mut bytes = [0u8; 16];
            for (index, value) in transform.iter().enumerate() {
                bytes[index * 4..index * 4 + 4].copy_from_slice(&value.to_le_bytes());
            }
            self.queue
                .write_buffer(&self.state.uniform_buffer, 0, &bytes);
        }
        self.previous_transform = transform;
    }

    pub fn prepare_and_encode(&mut self, encoder: &mut CommandEncoder, target: &TextureView) {
        let target_size = target.texture().size();
        let destination = (target_size.width, target_size.height);
        if destination.0 == 0 || destination.1 == 0 {
            return;
        }
        let source = self.slot_sizes[self.active_slot as usize];
        let transform =
            popup_fit_transform(source, destination, self.mirror_preview, self.mirror_output);
        self.update_uniforms(transform);

        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("preview_blit_pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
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
        if transform.is_some() {
            if let Some(bind_group) = self.slot_bind_groups[self.active_slot as usize].as_ref() {
                pass.set_pipeline(&self.state.pipeline);
                pass.set_bind_group(0, bind_group, &[]);
                pass.draw(0..3, 0..1);
            }
        }
    }

    pub fn rebuild_on_device_lost(
        &mut self,
        device: &Device,
        queue: &Queue,
        surface_format: TextureFormat,
    ) {
        self.device = device.clone();
        self.queue = queue.clone();
        self.slot_bind_groups = std::array::from_fn(|_| None);
        self.slot_sizes = [(0, 0); 3];
        self.previous_transform = None;
        self.state = PreviewBlitGpuState::create(device, surface_format);
    }
}

impl UiRendererBackend for PreviewBlitBackend {
    fn bind_external_texture(&mut self, slot: PreviewSlot, view: &TextureView) {
        PreviewBlitBackend::bind_external_texture(self, slot, view);
    }

    fn prepare_and_encode(&mut self, encoder: &mut CommandEncoder, target: &TextureView) {
        PreviewBlitBackend::prepare_and_encode(self, encoder, target);
    }

    fn rebuild_on_device_lost(
        &mut self,
        device: &Device,
        queue: &Queue,
        surface_format: TextureFormat,
    ) {
        PreviewBlitBackend::rebuild_on_device_lost(self, device, queue, surface_format);
    }
}
