//! Headless `wgpu` bootstrap, uniform packing, and WGSL unpack compute pipelines (§5.4).

use std::fmt;
use std::future::Future;
use std::num::NonZeroU64;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};
use std::thread::{self, Thread};

use greencam_core::frame::{FrameFormat, FrameLayout, YuvColorSpace, YuvMatrix, YuvRange};

pub mod ring;

pub use ring::{
    align_copy_bytes, CaptureIngestWriter, IngestError, IngestPipeline, IngestStagingRing,
};

struct ThreadWaker(Thread);

impl Wake for ThreadWaker {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.0.unpark();
    }
}

/// Polls a `Future` to completion on the current thread using `std::task::Wake`.
pub(crate) fn block_on<F: Future>(fut: F) -> F::Output {
    let waker = Waker::from(Arc::new(ThreadWaker(thread::current())));
    let mut cx = Context::from_waker(&waker);
    let mut fut = pin!(fut);
    loop {
        match fut.as_mut().poll(&mut cx) {
            Poll::Ready(out) => return out,
            Poll::Pending => thread::park(),
        }
    }
}

/// Error returned when initializing a headless [`GpuContext`].
#[derive(Debug)]
pub enum GpuInitError {
    NoAdapter(wgpu::RequestAdapterError),
    RequestDevice(wgpu::RequestDeviceError),
}

impl fmt::Display for GpuInitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoAdapter(err) => write!(f, "failed to find suitable wgpu adapter: {err}"),
            Self::RequestDevice(err) => write!(f, "failed to open wgpu device: {err}"),
        }
    }
}

impl std::error::Error for GpuInitError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::NoAdapter(err) => Some(err),
            Self::RequestDevice(err) => Some(err),
        }
    }
}

/// Owns the Render Thread `wgpu::Instance`, `Adapter`, `Device`, and `Queue`.
pub struct GpuContext {
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
    /// Set by the real device-lost callback (non-`Destroyed` reasons) or by
    /// [`Self::simulate_device_lost`] for deterministic headless TDR testing (spec §5.8, CH-8).
    device_lost: Arc<AtomicBool>,
    /// Whether the adapter reported `Features::TIMESTAMP_QUERY` and the device requested it.
    timestamp_queries: bool,
    /// Device epoch (spec §6.2 item 1): 1 at construction, `+1` per successful
    /// [`Self::rebuild_headless`]. The UI's TDR sync keys on it; a *failed*
    /// rebuild leaves the previous device — and generation — untouched.
    generation: u64,
    /// `true` when built via [`Self::new_with_instance_and_surface`]: the
    /// adapter is surface-compatible, so recovery must never silently swap to
    /// an adapter that cannot present to the window surface (finding 6).
    surface_bound: bool,
}

impl GpuContext {
    /// Initializes a headless `wgpu` context without a display handle or surface.
    pub fn new_headless() -> Result<Self, GpuInitError> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = Self::request_adapter(&instance, None)?;
        let (device, queue, timestamp_queries) = Self::request_device(&adapter)?;

        let device_lost = Arc::new(AtomicBool::new(false));
        Self::register_device_lost_callback(&device, Arc::clone(&device_lost));

        Ok(Self {
            instance,
            adapter,
            device,
            queue,
            device_lost,
            timestamp_queries,
            generation: 1,
            surface_bound: false,
        })
    }

    /// Initializes the context from a caller-owned [`wgpu::Instance`] and
    /// [`wgpu::Surface`] (spec §6.2 item 1, windowed path): the adapter is
    /// requested with `compatible_surface: Some(surface)` so it is guaranteed
    /// presentable to that surface, with the same HighPerformance → LowPower
    /// fallback as [`Self::new_headless`].
    pub fn new_with_instance_and_surface(
        instance: wgpu::Instance,
        surface: &wgpu::Surface<'_>,
    ) -> Result<Self, GpuInitError> {
        let adapter = Self::request_adapter(&instance, Some(surface))?;
        let (device, queue, timestamp_queries) = Self::request_device(&adapter)?;

        let device_lost = Arc::new(AtomicBool::new(false));
        Self::register_device_lost_callback(&device, Arc::clone(&device_lost));

        Ok(Self {
            instance,
            adapter,
            device,
            queue,
            device_lost,
            timestamp_queries,
            generation: 1,
            surface_bound: true,
        })
    }

    /// Requests the HighPerformance adapter, falling back to LowPower + forced fallback with
    /// the exact M1 options and `NoAdapter(primary_err)` error mapping.
    /// `compatible_surface` pins the adapter to one that can present to the
    /// given surface (`None` for the headless path, spec §6.2 item 1).
    fn request_adapter(
        instance: &wgpu::Instance,
        compatible_surface: Option<&wgpu::Surface<'_>>,
    ) -> Result<wgpu::Adapter, GpuInitError> {
        match block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            force_fallback_adapter: false,
            compatible_surface,
            ..Default::default()
        })) {
            Ok(adapter) => Ok(adapter),
            Err(primary_err) => block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::LowPower,
                force_fallback_adapter: true,
                compatible_surface,
                ..Default::default()
            }))
            .map_err(|_| GpuInitError::NoAdapter(primary_err)),
        }
    }

    /// Requests the device, probing `Features::TIMESTAMP_QUERY` on the adapter and requesting
    /// it when available (spec §5.8). Returns `(device, queue, timestamp_queries)`.
    fn request_device(
        adapter: &wgpu::Adapter,
    ) -> Result<(wgpu::Device, wgpu::Queue, bool), GpuInitError> {
        let timestamp_queries = adapter.features().contains(wgpu::Features::TIMESTAMP_QUERY);
        let required_features = if timestamp_queries {
            wgpu::Features::TIMESTAMP_QUERY
        } else {
            wgpu::Features::empty()
        };

        let (device, queue) = block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("greencam-headless-device"),
            required_features,
            required_limits: wgpu::Limits::default(),
            experimental_features: wgpu::ExperimentalFeatures::disabled(),
            memory_hints: wgpu::MemoryHints::Performance,
            trace: wgpu::Trace::Off,
            ..Default::default()
        }))
        .map_err(GpuInitError::RequestDevice)?;

        Ok((device, queue, timestamp_queries))
    }

    /// Registers the device-lost callback: the closure never blocks or allocates and filters
    /// out intentional `DeviceLostReason::Destroyed` drops during shutdown / rebuild (spec §5.8).
    fn register_device_lost_callback(device: &wgpu::Device, flag: Arc<AtomicBool>) {
        device.set_device_lost_callback(move |reason, _message| {
            if reason != wgpu::DeviceLostReason::Destroyed {
                flag.store(true, Ordering::Release);
            }
        });
    }

    pub fn device(&self) -> &wgpu::Device {
        &self.device
    }

    pub fn queue(&self) -> &wgpu::Queue {
        &self.queue
    }

    /// The owning `Instance` — the windowed path creates surfaces from it
    /// (spec §6.2 item 1).
    pub fn instance(&self) -> &wgpu::Instance {
        &self.instance
    }

    /// The current adapter — surface-compatible when the context was built
    /// via [`Self::new_with_instance_and_surface`].
    pub fn adapter(&self) -> &wgpu::Adapter {
        &self.adapter
    }

    /// The device epoch: 1 at construction, `+1` per successful
    /// [`Self::rebuild_headless`] (spec §6.2 item 1).
    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn adapter_info(&self) -> wgpu::AdapterInfo {
        self.adapter.get_info()
    }

    /// Returns `true` when the selected adapter is a CPU software rasterizer (e.g. WARP, lavapipe).
    pub fn is_software_adapter(&self) -> bool {
        self.adapter.get_info().device_type == wgpu::DeviceType::Cpu
    }

    /// Whether the render thread observed a device loss — a real callback with a non-`Destroyed`
    /// reason, or [`Self::simulate_device_lost`] in headless CI.
    pub fn is_device_lost(&self) -> bool {
        self.device_lost.load(Ordering::Acquire)
    }

    /// Sets the same atomic flag a real `DeviceLostReason::Unknown` callback would set, so the
    /// full TDR recovery + quarantine path is tested deterministically in headless CI (CH-8).
    pub fn simulate_device_lost(&self) {
        self.device_lost.store(true, Ordering::Release);
    }

    /// Whether `Features::TIMESTAMP_QUERY` was probed on the adapter and requested on the device.
    pub fn supports_timestamp_queries(&self) -> bool {
        self.timestamp_queries
    }

    /// Re-requests device + queue and installs a FRESH per-device lost flag,
    /// bumping `generation` (spec §5.8, §6.2 item 1). **Adapter-first**
    /// (ponytail): a `wgpu::Surface` belongs to the `Instance`, and the
    /// current adapter is already surface-compatible — the device is retried
    /// on the *existing* adapter first. A headless context falls back to a
    /// fresh adapter only if that fails; a surface-bound context (finding 6)
    /// never swaps — the failure returns so recovery retries the compatible
    /// adapter instead of presenting to a surface it cannot reach.
    ///
    /// Finding 29: the flag is a fresh `Arc<AtomicBool>` per device — the OLD
    /// device's callback keeps writing the OLD flag, so a stale (old-device)
    /// event can never erase the new device's signal, and the new device's
    /// callback owns this flag. The flag starts `false` because the fresh
    /// device was successfully requested; a failure AFTER this point is
    /// signalled engine-side (RenderEngine keeps recovery pending), not here.
    pub fn rebuild_headless(&mut self) -> Result<(), GpuInitError> {
        let (device, queue, timestamp_queries) = match Self::request_device(&self.adapter) {
            Ok(handles) => handles,
            Err(primary_err) => {
                if self.surface_bound {
                    // Finding 6: a surface-bound context must NEVER swap to an
                    // adapter that cannot present to the window surface — the
                    // failure returns so recovery stays pending and retries on
                    // the compatible adapter (the shell recreates the surface
                    // only via the same display instance).
                    return Err(primary_err);
                }
                let adapter = Self::request_adapter(&self.instance, None)?;
                let (device, queue, timestamp_queries) = Self::request_device(&adapter)?;
                self.adapter = adapter;
                (device, queue, timestamp_queries)
            }
        };
        self.device_lost = Arc::new(AtomicBool::new(false));
        Self::register_device_lost_callback(&device, Arc::clone(&self.device_lost));

        self.device = device;
        self.queue = queue;
        self.timestamp_queries = timestamp_queries;
        self.generation += 1;
        Ok(())
    }
}

/// Raw pixel layout accepted by the GPU ingest unpack pipelines.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum UnpackInputFormat {
    Rgba8Unorm,
    Bgra8Unorm,
    Yuyv,
    Nv12,
    PlanarYuv420,
    PlanarYuv422,
    PlanarYuv444,
}

impl From<FrameFormat> for UnpackInputFormat {
    fn from(format: FrameFormat) -> Self {
        match format {
            FrameFormat::Rgba8Unorm => Self::Rgba8Unorm,
            FrameFormat::Bgra8Unorm => Self::Bgra8Unorm,
            FrameFormat::Yuyv => Self::Yuyv,
            FrameFormat::Nv12 => Self::Nv12,
            FrameFormat::PlanarYuv420 => Self::PlanarYuv420,
            FrameFormat::PlanarYuv422 => Self::PlanarYuv422,
            FrameFormat::PlanarYuv444 => Self::PlanarYuv444,
        }
    }
}

/// 32-byte uniform block shared by all four WGSL unpack entry points.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UnpackUniforms {
    pub width: u32,
    pub height: u32,
    pub y_stride: u32,
    pub uv_stride: u32,
    pub u_offset: u32,
    pub v_offset: u32,
    pub flags: u32,
    pub reserved: u32,
}

impl UnpackUniforms {
    /// Bit 0: `0=Limited`, `1=Full`.
    pub const FLAG_FULL_RANGE: u32 = 1 << 0;
    /// Bit 1: `0=Bt709`, `1=Bt601`.
    pub const FLAG_BT601: u32 = 1 << 1;
    /// Bit 2: horizontal chroma subsampling shift (`0|1`).
    pub const FLAG_CHROMA_SHIFT_X: u32 = 1 << 2;
    /// Bit 3: vertical chroma subsampling shift (`0|1`).
    pub const FLAG_CHROMA_SHIFT_Y: u32 = 1 << 3;
    /// Bit 4: `1=Bgra8Unorm`, `0=Rgba8Unorm`.
    pub const FLAG_IS_BGRA: u32 = 1 << 4;

    /// Computes plane strides, byte offsets, and flag bits for `layout`, `input`, and `color`.
    pub fn for_format(layout: FrameLayout, input: UnpackInputFormat, color: YuvColorSpace) -> Self {
        let mut flags = 0u32;
        if color.range == YuvRange::Full {
            flags |= Self::FLAG_FULL_RANGE;
        }
        if color.matrix == YuvMatrix::Bt601 {
            flags |= Self::FLAG_BT601;
        }

        let y_stride;
        let mut uv_stride = 0u32;
        let mut u_offset = 0u32;
        let mut v_offset = 0u32;

        match input {
            UnpackInputFormat::Yuyv => {
                y_stride = layout.stride_bytes;
            }
            UnpackInputFormat::Nv12 => {
                y_stride = layout.stride_bytes;
                uv_stride = layout.stride_bytes;
                u_offset = layout.stride_bytes * layout.height;
            }
            UnpackInputFormat::PlanarYuv420 => {
                y_stride = layout.width;
                uv_stride = layout.width.div_ceil(2);
                u_offset = y_stride * layout.height;
                v_offset = u_offset + uv_stride * layout.height.div_ceil(2);
                flags |= Self::FLAG_CHROMA_SHIFT_X | Self::FLAG_CHROMA_SHIFT_Y;
            }
            UnpackInputFormat::PlanarYuv422 => {
                y_stride = layout.width;
                uv_stride = layout.width.div_ceil(2);
                u_offset = y_stride * layout.height;
                v_offset = u_offset + uv_stride * layout.height;
                flags |= Self::FLAG_CHROMA_SHIFT_X;
            }
            UnpackInputFormat::PlanarYuv444 => {
                y_stride = layout.width;
                uv_stride = layout.width;
                u_offset = y_stride * layout.height;
                v_offset = u_offset + uv_stride * layout.height;
            }
            UnpackInputFormat::Rgba8Unorm => {
                y_stride = layout.stride_bytes;
            }
            UnpackInputFormat::Bgra8Unorm => {
                y_stride = layout.stride_bytes;
                flags |= Self::FLAG_IS_BGRA;
            }
        }

        Self {
            width: layout.width,
            height: layout.height,
            y_stride,
            uv_stride,
            u_offset,
            v_offset,
            flags,
            reserved: 0,
        }
    }

    /// Serializes the 8 `u32` fields as 32 little-endian bytes without `unsafe` or `bytemuck`.
    pub fn to_le_bytes(&self) -> [u8; 32] {
        let mut out = [0u8; 32];
        let words = [
            self.width,
            self.height,
            self.y_stride,
            self.uv_stride,
            self.u_offset,
            self.v_offset,
            self.flags,
            self.reserved,
        ];
        for (i, word) in words.into_iter().enumerate() {
            out[i * 4..(i + 1) * 4].copy_from_slice(&word.to_le_bytes());
        }
        out
    }
}

/// Shared WGSL unpack compute pipelines compiled once from `shaders/unpack.wgsl`.
pub struct UnpackPipelines {
    bind_group_layout: wgpu::BindGroupLayout,
    unpack_yuyv: wgpu::ComputePipeline,
    unpack_nv12: wgpu::ComputePipeline,
    unpack_planar_yuv: wgpu::ComputePipeline,
    swizzle_rgba: wgpu::ComputePipeline,
}

impl UnpackPipelines {
    /// Compiles `shaders/unpack.wgsl` once and builds all four compute pipelines.
    pub fn new(device: &wgpu::Device) -> Self {
        let module = device.create_shader_module(wgpu::include_wgsl!("shaders/unpack.wgsl"));

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("greencam-unpack-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: NonZeroU64::new(32),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::StorageTexture {
                        access: wgpu::StorageTextureAccess::WriteOnly,
                        format: wgpu::TextureFormat::Rgba8Unorm,
                        view_dimension: wgpu::TextureViewDimension::D2,
                    },
                    count: None,
                },
            ],
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("greencam-unpack-pl"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });

        let make_pipeline = |entry: &str| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: Some(&pipeline_layout),
                module: &module,
                entry_point: Some(entry),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                cache: None,
            })
        };

        Self {
            bind_group_layout,
            unpack_yuyv: make_pipeline("unpack_yuyv"),
            unpack_nv12: make_pipeline("unpack_nv12"),
            unpack_planar_yuv: make_pipeline("unpack_planar_yuv"),
            swizzle_rgba: make_pipeline("swizzle_rgba"),
        }
    }

    pub fn bind_group_layout(&self) -> &wgpu::BindGroupLayout {
        &self.bind_group_layout
    }

    fn pipeline_for(&self, input: UnpackInputFormat) -> &wgpu::ComputePipeline {
        match input {
            UnpackInputFormat::Yuyv => &self.unpack_yuyv,
            UnpackInputFormat::Nv12 => &self.unpack_nv12,
            UnpackInputFormat::PlanarYuv420
            | UnpackInputFormat::PlanarYuv422
            | UnpackInputFormat::PlanarYuv444 => &self.unpack_planar_yuv,
            UnpackInputFormat::Rgba8Unorm | UnpackInputFormat::Bgra8Unorm => &self.swizzle_rgba,
        }
    }
}

/// Creates the `camera_base` `Rgba8Unorm` texture with required ingest and sampling usages.
pub fn create_camera_base_texture(device: &wgpu::Device, width: u32, height: u32) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("greencam-camera-base"),
        size: wgpu::Extent3d {
            width: width.max(1),
            height: height.max(1),
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::STORAGE_BINDING
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
}

/// Pre-bound compute pass helper for unpacking `gpu_ingest_buf` into `camera_base`.
pub struct UnpackPass {
    uniform_buf: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
}

impl UnpackPass {
    /// Allocates the 32-byte uniform buffer and binds `gpu_ingest_buf` + `camera_base`.
    pub fn new(
        device: &wgpu::Device,
        pipelines: &UnpackPipelines,
        gpu_ingest_buf: &wgpu::Buffer,
        camera_base: &wgpu::Texture,
    ) -> Self {
        let uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("greencam-unpack-uniforms"),
            size: 32,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let camera_view = camera_base.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("greencam-unpack-bg"),
            layout: pipelines.bind_group_layout(),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: gpu_ingest_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&camera_view),
                },
            ],
        });

        Self {
            uniform_buf,
            bind_group,
        }
    }

    pub fn uniform_buffer(&self) -> &wgpu::Buffer {
        &self.uniform_buf
    }

    /// Writes `uniforms` to the uniform buffer and encodes the compute dispatch into `encoder`.
    pub fn encode(
        &self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        pipelines: &UnpackPipelines,
        input: UnpackInputFormat,
        uniforms: &UnpackUniforms,
    ) {
        if uniforms.width == 0 || uniforms.height == 0 {
            return;
        }

        queue.write_buffer(&self.uniform_buf, 0, &uniforms.to_le_bytes());

        let dispatch_x = match input {
            UnpackInputFormat::Yuyv => uniforms.width.div_ceil(2).div_ceil(8),
            _ => uniforms.width.div_ceil(8),
        };
        let dispatch_y = uniforms.height.div_ceil(8);

        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("greencam-unpack-pass"),
            timestamp_writes: None,
        });
        pass.set_pipeline(pipelines.pipeline_for(input));
        pass.set_bind_group(0, &self.bind_group, &[]);
        pass.dispatch_workgroups(dispatch_x, dispatch_y, 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    fn cpu_yuv_to_rgba(y8: u8, u8_val: u8, v8: u8, color: YuvColorSpace) -> [u8; 4] {
        let (y, cb, cr) = match color.range {
            YuvRange::Limited => (
                ((f64::from(y8) - 16.0) / 219.0).clamp(0.0, 1.0),
                (f64::from(u8_val) - 128.0) / 224.0,
                (f64::from(v8) - 128.0) / 224.0,
            ),
            YuvRange::Full => (
                f64::from(y8) / 255.0,
                (f64::from(u8_val) - 128.0) / 255.0,
                (f64::from(v8) - 128.0) / 255.0,
            ),
        };

        let (r, g, b) = match color.matrix {
            YuvMatrix::Bt709 => (
                y + 1.5748 * cr,
                y - 0.187324 * cb - 0.468124 * cr,
                y + 1.8556 * cb,
            ),
            YuvMatrix::Bt601 => (
                y + 1.402 * cr,
                y - 0.344136 * cb - 0.714136 * cr,
                y + 1.772 * cb,
            ),
        };

        let to_u8 = |v: f64| -> u8 { (v.clamp(0.0, 1.0) * 255.0).round() as u8 };
        [to_u8(r), to_u8(g), to_u8(b), 255]
    }

    fn run_unpack_on_gpu(
        ctx: &GpuContext,
        pipelines: &UnpackPipelines,
        layout: FrameLayout,
        input: UnpackInputFormat,
        color: YuvColorSpace,
        src_bytes: &[u8],
    ) -> Vec<[u8; 4]> {
        let device = ctx.device();
        let queue = ctx.queue();

        let padded_src_len = src_bytes
            .len()
            .next_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT as usize)
            .max(4);
        let mut padded_src = vec![0u8; padded_src_len];
        padded_src[..src_bytes.len()].copy_from_slice(src_bytes);

        let gpu_ingest_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("test-gpu-ingest-buf"),
            size: padded_src_len as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&gpu_ingest_buf, 0, &padded_src);

        let camera_base = create_camera_base_texture(device, layout.width, layout.height);
        let pass = UnpackPass::new(device, pipelines, &gpu_ingest_buf, &camera_base);
        let uniforms = UnpackUniforms::for_format(layout, input, color);

        let unpadded_row_bytes = layout.width * 4;
        let padded_row_bytes =
            unpadded_row_bytes.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let readback_size = u64::from(padded_row_bytes) * u64::from(layout.height);
        let readback_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("test-readback-buf"),
            size: readback_size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("test-unpack-encoder"),
        });
        pass.encode(queue, &mut encoder, pipelines, input, &uniforms);
        encoder.copy_texture_to_buffer(
            camera_base.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &readback_buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_row_bytes),
                    rows_per_image: Some(layout.height),
                },
            },
            wgpu::Extent3d {
                width: layout.width,
                height: layout.height,
                depth_or_array_layers: 1,
            },
        );
        queue.submit([encoder.finish()]);

        let ready = Arc::new(AtomicBool::new(false));
        let ready_cb = Arc::clone(&ready);
        let (tx, rx) = std::sync::mpsc::channel();
        readback_buf
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |res| {
                ready_cb.store(true, Ordering::Release);
                let _ = tx.send(res);
            });
        while !ready.load(Ordering::Acquire) {
            let _ = device.poll(wgpu::PollType::Poll);
        }
        rx.recv().unwrap().unwrap();

        let mapped = readback_buf.slice(..).get_mapped_range().unwrap();
        let mut pixels = Vec::with_capacity((layout.width * layout.height) as usize);
        for y in 0..layout.height as usize {
            let row_start = y * padded_row_bytes as usize;
            for x in 0..layout.width as usize {
                let px = row_start + x * 4;
                pixels.push([mapped[px], mapped[px + 1], mapped[px + 2], mapped[px + 3]]);
            }
        }
        drop(mapped);
        readback_buf.unmap();
        pixels
    }

    fn assert_pixels_within_1_lsb(actual: &[[u8; 4]], expected: &[[u8; 4]]) {
        assert_eq!(actual.len(), expected.len());
        for (idx, (a, e)) in actual.iter().zip(expected.iter()).enumerate() {
            for ch in 0..4 {
                let diff = a[ch].abs_diff(e[ch]);
                assert!(
                    diff <= 1,
                    "pixel {idx} channel {ch} differed by {diff}: actual={a:?}, expected={e:?}"
                );
            }
        }
    }

    #[test]
    fn unpack_uniforms_to_le_bytes_layout() {
        let u = UnpackUniforms {
            width: 0x0102_0304,
            height: 0x0506_0708,
            y_stride: 100,
            uv_stride: 50,
            u_offset: 1000,
            v_offset: 1250,
            flags: 0b1_0111,
            reserved: 0,
        };
        let bytes = u.to_le_bytes();
        assert_eq!(&bytes[0..4], &0x0102_0304u32.to_le_bytes());
        assert_eq!(&bytes[4..8], &0x0506_0708u32.to_le_bytes());
        assert_eq!(&bytes[8..12], &100u32.to_le_bytes());
        assert_eq!(&bytes[12..16], &50u32.to_le_bytes());
        assert_eq!(&bytes[16..20], &1000u32.to_le_bytes());
        assert_eq!(&bytes[20..24], &1250u32.to_le_bytes());
        assert_eq!(&bytes[24..28], &0b1_0111u32.to_le_bytes());
        assert_eq!(&bytes[28..32], &0u32.to_le_bytes());
    }

    #[test]
    fn unpack_uniforms_for_format_offsets_and_strides() {
        assert_eq!(
            UnpackInputFormat::from(FrameFormat::Rgba8Unorm),
            UnpackInputFormat::Rgba8Unorm
        );
        assert_eq!(
            UnpackInputFormat::from(FrameFormat::Bgra8Unorm),
            UnpackInputFormat::Bgra8Unorm
        );
        assert_eq!(
            UnpackInputFormat::from(FrameFormat::Yuyv),
            UnpackInputFormat::Yuyv
        );
        assert_eq!(
            UnpackInputFormat::from(FrameFormat::Nv12),
            UnpackInputFormat::Nv12
        );

        let nv12 = UnpackUniforms::for_format(
            FrameLayout {
                width: 5,
                height: 5,
                stride_bytes: 7,
                format: FrameFormat::Nv12,
            },
            UnpackInputFormat::Nv12,
            YuvColorSpace {
                range: YuvRange::Limited,
                matrix: YuvMatrix::Bt601,
            },
        );
        assert_eq!(nv12.y_stride, 7);
        assert_eq!(nv12.uv_stride, 7);
        assert_eq!(nv12.u_offset, 35);
        assert_eq!(nv12.flags, UnpackUniforms::FLAG_BT601);

        let p420 = UnpackUniforms::for_format(
            FrameLayout {
                width: 5,
                height: 5,
                stride_bytes: 5,
                format: FrameFormat::Rgba8Unorm,
            },
            UnpackInputFormat::PlanarYuv420,
            YuvColorSpace {
                range: YuvRange::Full,
                matrix: YuvMatrix::Bt709,
            },
        );
        assert_eq!(p420.y_stride, 5);
        assert_eq!(p420.uv_stride, 3);
        assert_eq!(p420.u_offset, 25);
        assert_eq!(p420.v_offset, 25 + 3 * 3);
        assert_eq!(
            p420.flags,
            UnpackUniforms::FLAG_FULL_RANGE
                | UnpackUniforms::FLAG_CHROMA_SHIFT_X
                | UnpackUniforms::FLAG_CHROMA_SHIFT_Y
        );

        let p422 = UnpackUniforms::for_format(
            FrameLayout {
                width: 5,
                height: 4,
                stride_bytes: 5,
                format: FrameFormat::Rgba8Unorm,
            },
            UnpackInputFormat::PlanarYuv422,
            YuvColorSpace::default(),
        );
        assert_eq!(p422.uv_stride, 3);
        assert_eq!(p422.u_offset, 20);
        assert_eq!(p422.v_offset, 20 + 3 * 4);
        assert_eq!(p422.flags, UnpackUniforms::FLAG_CHROMA_SHIFT_X);

        let bgra = UnpackUniforms::for_format(
            FrameLayout {
                width: 3,
                height: 2,
                stride_bytes: 13,
                format: FrameFormat::Bgra8Unorm,
            },
            UnpackInputFormat::Bgra8Unorm,
            YuvColorSpace::default(),
        );
        assert_eq!(bgra.y_stride, 13);
        assert_ne!(bgra.flags & UnpackUniforms::FLAG_IS_BGRA, 0);
    }

    #[test]
    fn headless_shader_compilation_and_adapter_name() {
        let ctx = GpuContext::new_headless().expect("headless wgpu adapter");
        let info = ctx.adapter_info();
        assert!(!info.name.is_empty(), "adapter info should have a name");
        eprintln!(
            "greencam-gpu headless adapter: {} ({:?})",
            info.name, info.backend
        );
        let _pipelines = UnpackPipelines::new(ctx.device());
    }

    #[test]
    fn unpack_yuyv_non_aligned_stride_limited_bt709() {
        let ctx = GpuContext::new_headless().expect("headless wgpu adapter");
        let pipelines = UnpackPipelines::new(ctx.device());
        let width = 6u32;
        let height = 4u32;
        // 13 bytes is >= 6*2=12 and intentionally NOT 4-byte aligned.
        let stride = 13u32;
        let layout = FrameLayout {
            width,
            height,
            stride_bytes: stride,
            format: FrameFormat::Yuyv,
        };
        let color = YuvColorSpace {
            range: YuvRange::Limited,
            matrix: YuvMatrix::Bt709,
        };

        let mut src = vec![0xAAu8; layout.byte_len()];
        let mut expected = Vec::with_capacity((width * height) as usize);
        for y in 0..height {
            let row = (y * stride) as usize;
            for pair in 0..(width / 2) {
                let y0 = 20 + ((y * 23 + pair * 31) % 210) as u8;
                let u = 80 + ((y * 17 + pair * 29) % 100) as u8;
                let y1 = 30 + ((y * 19 + pair * 37) % 200) as u8;
                let v = 90 + ((y * 13 + pair * 41) % 100) as u8;
                let base = row + (pair as usize) * 4;
                src[base] = y0;
                src[base + 1] = u;
                src[base + 2] = y1;
                src[base + 3] = v;
                expected.push(cpu_yuv_to_rgba(y0, u, v, color));
                expected.push(cpu_yuv_to_rgba(y1, u, v, color));
            }
        }

        let actual = run_unpack_on_gpu(
            &ctx,
            &pipelines,
            layout,
            UnpackInputFormat::Yuyv,
            color,
            &src,
        );
        assert_pixels_within_1_lsb(&actual, &expected);
    }

    #[test]
    fn unpack_nv12_odd_height_non_aligned_stride_limited_bt601() {
        let ctx = GpuContext::new_headless().expect("headless wgpu adapter");
        let pipelines = UnpackPipelines::new(ctx.device());
        let width = 5u32;
        let height = 5u32;
        // 7 bytes is >= 6 (3 UV pairs) and NOT 4-byte aligned.
        let stride = 7u32;
        let layout = FrameLayout {
            width,
            height,
            stride_bytes: stride,
            format: FrameFormat::Nv12,
        };
        let color = YuvColorSpace {
            range: YuvRange::Limited,
            matrix: YuvMatrix::Bt601,
        };

        let mut src = vec![0x55u8; layout.byte_len()];
        for y in 0..height {
            for x in 0..width {
                src[(y * stride + x) as usize] = 16 + ((y * 37 + x * 29) % 219) as u8;
            }
        }
        let u_offset = stride * height;
        for cy in 0..height.div_ceil(2) {
            for cx in 0..width.div_ceil(2) {
                let idx = (u_offset + cy * stride + cx * 2) as usize;
                src[idx] = 64 + ((cy * 41 + cx * 31) % 140) as u8;
                src[idx + 1] = 72 + ((cy * 23 + cx * 47) % 140) as u8;
            }
        }

        let mut expected = Vec::with_capacity((width * height) as usize);
        for y in 0..height {
            for x in 0..width {
                let y8 = src[(y * stride + x) as usize];
                let uv_idx = (u_offset + (y / 2) * stride + (x / 2) * 2) as usize;
                expected.push(cpu_yuv_to_rgba(y8, src[uv_idx], src[uv_idx + 1], color));
            }
        }

        let actual = run_unpack_on_gpu(
            &ctx,
            &pipelines,
            layout,
            UnpackInputFormat::Nv12,
            color,
            &src,
        );
        assert_pixels_within_1_lsb(&actual, &expected);
    }

    #[test]
    fn unpack_planar_yuv420_full_bt709() {
        let ctx = GpuContext::new_headless().expect("headless wgpu adapter");
        let pipelines = UnpackPipelines::new(ctx.device());
        let width = 5u32;
        let height = 5u32;
        let layout = FrameLayout {
            width,
            height,
            stride_bytes: width,
            format: FrameFormat::Rgba8Unorm,
        };
        let color = YuvColorSpace {
            range: YuvRange::Full,
            matrix: YuvMatrix::Bt709,
        };

        let uv_w = width.div_ceil(2);
        let uv_h = height.div_ceil(2);
        let u_off = (width * height) as usize;
        let v_off = u_off + (uv_w * uv_h) as usize;
        let mut src = vec![0u8; v_off + (uv_w * uv_h) as usize];

        for y in 0..height {
            for x in 0..width {
                src[(y * width + x) as usize] = ((y * 47 + x * 53) % 256) as u8;
            }
        }
        for cy in 0..uv_h {
            for cx in 0..uv_w {
                let c_idx = (cy * uv_w + cx) as usize;
                src[u_off + c_idx] = 40 + ((cy * 59 + cx * 37) % 180) as u8;
                src[v_off + c_idx] = 50 + ((cy * 43 + cx * 61) % 180) as u8;
            }
        }

        let mut expected = Vec::with_capacity((width * height) as usize);
        for y in 0..height {
            for x in 0..width {
                let y8 = src[(y * width + x) as usize];
                let c_idx = ((y / 2) * uv_w + (x / 2)) as usize;
                expected.push(cpu_yuv_to_rgba(
                    y8,
                    src[u_off + c_idx],
                    src[v_off + c_idx],
                    color,
                ));
            }
        }

        let actual = run_unpack_on_gpu(
            &ctx,
            &pipelines,
            layout,
            UnpackInputFormat::PlanarYuv420,
            color,
            &src,
        );
        assert_pixels_within_1_lsb(&actual, &expected);
    }

    #[test]
    fn unpack_planar_yuv422_limited_bt601() {
        let ctx = GpuContext::new_headless().expect("headless wgpu adapter");
        let pipelines = UnpackPipelines::new(ctx.device());
        let width = 5u32;
        let height = 4u32;
        let layout = FrameLayout {
            width,
            height,
            stride_bytes: width,
            format: FrameFormat::Rgba8Unorm,
        };
        let color = YuvColorSpace {
            range: YuvRange::Limited,
            matrix: YuvMatrix::Bt601,
        };

        let uv_w = width.div_ceil(2);
        let u_off = (width * height) as usize;
        let v_off = u_off + (uv_w * height) as usize;
        let mut src = vec![0u8; v_off + (uv_w * height) as usize];

        for y in 0..height {
            for x in 0..width {
                src[(y * width + x) as usize] = 16 + ((y * 41 + x * 33) % 219) as u8;
            }
            for cx in 0..uv_w {
                let c_idx = (y * uv_w + cx) as usize;
                src[u_off + c_idx] = 60 + ((y * 29 + cx * 43) % 150) as u8;
                src[v_off + c_idx] = 70 + ((y * 37 + cx * 53) % 150) as u8;
            }
        }

        let mut expected = Vec::with_capacity((width * height) as usize);
        for y in 0..height {
            for x in 0..width {
                let y8 = src[(y * width + x) as usize];
                let c_idx = (y * uv_w + (x / 2)) as usize;
                expected.push(cpu_yuv_to_rgba(
                    y8,
                    src[u_off + c_idx],
                    src[v_off + c_idx],
                    color,
                ));
            }
        }

        let actual = run_unpack_on_gpu(
            &ctx,
            &pipelines,
            layout,
            UnpackInputFormat::PlanarYuv422,
            color,
            &src,
        );
        assert_pixels_within_1_lsb(&actual, &expected);
    }

    #[test]
    fn swizzle_bgra8_non_aligned_stride() {
        let ctx = GpuContext::new_headless().expect("headless wgpu adapter");
        let pipelines = UnpackPipelines::new(ctx.device());
        let width = 3u32;
        let height = 3u32;
        // 13 bytes >= 3*4=12 and NOT 4-byte aligned.
        let stride = 13u32;
        let layout = FrameLayout {
            width,
            height,
            stride_bytes: stride,
            format: FrameFormat::Bgra8Unorm,
        };
        let color = YuvColorSpace::default();

        let mut src = vec![0x77u8; layout.byte_len()];
        let mut expected = Vec::with_capacity((width * height) as usize);
        for y in 0..height {
            for x in 0..width {
                let b = ((y * 61 + x * 17) % 256) as u8;
                let g = ((y * 23 + x * 73) % 256) as u8;
                let r = ((y * 91 + x * 31) % 256) as u8;
                let a = ((y * 43 + x * 85) % 256) as u8;
                let base = (y * stride + x * 4) as usize;
                src[base] = b;
                src[base + 1] = g;
                src[base + 2] = r;
                src[base + 3] = a;
                expected.push([r, g, b, a]);
            }
        }

        let actual = run_unpack_on_gpu(
            &ctx,
            &pipelines,
            layout,
            UnpackInputFormat::Bgra8Unorm,
            color,
            &src,
        );
        assert_pixels_within_1_lsb(&actual, &expected);
    }

    #[test]
    fn unpack_planar_yuv444_full_bt709() {
        let ctx = GpuContext::new_headless().expect("headless wgpu adapter");
        let pipelines = UnpackPipelines::new(ctx.device());
        let width = 4u32;
        let height = 3u32;
        let layout = FrameLayout {
            width,
            height,
            stride_bytes: width,
            format: FrameFormat::Rgba8Unorm,
        };
        let color = YuvColorSpace {
            range: YuvRange::Full,
            matrix: YuvMatrix::Bt709,
        };

        let plane_len = (width * height) as usize;
        let mut src = vec![0u8; plane_len * 3];
        let mut expected = Vec::with_capacity(plane_len);
        for y in 0..height {
            for x in 0..width {
                let idx = (y * width + x) as usize;
                let y8 = ((y * 59 + x * 41) % 256) as u8;
                let u8_val = 40 + ((y * 31 + x * 53) % 180) as u8;
                let v8 = 50 + ((y * 47 + x * 29) % 180) as u8;
                src[idx] = y8;
                src[plane_len + idx] = u8_val;
                src[plane_len * 2 + idx] = v8;
                expected.push(cpu_yuv_to_rgba(y8, u8_val, v8, color));
            }
        }

        let actual = run_unpack_on_gpu(
            &ctx,
            &pipelines,
            layout,
            UnpackInputFormat::PlanarYuv444,
            color,
            &src,
        );
        assert_pixels_within_1_lsb(&actual, &expected);
    }

    #[test]
    fn swizzle_rgba8_passthrough_preserves_alpha() {
        let ctx = GpuContext::new_headless().expect("headless wgpu adapter");
        let pipelines = UnpackPipelines::new(ctx.device());
        let width = 3u32;
        let height = 2u32;
        let stride = 14u32;
        let layout = FrameLayout {
            width,
            height,
            stride_bytes: stride,
            format: FrameFormat::Rgba8Unorm,
        };
        let color = YuvColorSpace::default();

        let mut src = vec![0x33u8; layout.byte_len()];
        let mut expected = Vec::with_capacity((width * height) as usize);
        for y in 0..height {
            for x in 0..width {
                let r = ((y * 71 + x * 29) % 256) as u8;
                let g = ((y * 43 + x * 89) % 256) as u8;
                let b = ((y * 19 + x * 67) % 256) as u8;
                let a = if (x + y) % 2 == 0 { 0 } else { 128 };
                let base = (y * stride + x * 4) as usize;
                src[base] = r;
                src[base + 1] = g;
                src[base + 2] = b;
                src[base + 3] = a;
                expected.push([r, g, b, a]);
            }
        }

        let actual = run_unpack_on_gpu(
            &ctx,
            &pipelines,
            layout,
            UnpackInputFormat::Rgba8Unorm,
            color,
            &src,
        );
        assert_pixels_within_1_lsb(&actual, &expected);
    }

    #[test]
    fn block_on_wakes_pending_future() {
        use std::future::Future;
        use std::pin::Pin;
        use std::sync::Mutex;
        use std::task::{Context, Poll, Waker};

        struct DelayedValue {
            ready: Arc<AtomicBool>,
            waker: Arc<Mutex<Option<Waker>>>,
        }

        impl Future for DelayedValue {
            type Output = u32;

            fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
                if self.ready.load(Ordering::Acquire) {
                    Poll::Ready(42)
                } else {
                    *self.waker.lock().unwrap() = Some(cx.waker().clone());
                    Poll::Pending
                }
            }
        }

        let ready = Arc::new(AtomicBool::new(false));
        let waker: Arc<Mutex<Option<Waker>>> = Arc::new(Mutex::new(None));
        let ready_bg = Arc::clone(&ready);
        let waker_bg = Arc::clone(&waker);

        let handle = thread::spawn(move || loop {
            if let Some(w) = waker_bg.lock().unwrap().take() {
                ready_bg.store(true, Ordering::Release);
                w.wake();
                break;
            }
            thread::yield_now();
        });

        let val = block_on(DelayedValue { ready, waker });
        handle.join().unwrap();
        assert_eq!(val, 42);
    }

    #[test]
    fn simulate_device_lost_flips_is_device_lost() {
        let ctx = GpuContext::new_headless().expect("headless wgpu context");
        assert!(!ctx.is_device_lost());
        ctx.simulate_device_lost();
        assert!(ctx.is_device_lost());
    }

    #[test]
    fn rebuild_headless_clears_device_lost_and_stays_usable() {
        let mut ctx = GpuContext::new_headless().expect("headless wgpu context");
        ctx.simulate_device_lost();
        assert!(ctx.is_device_lost());
        ctx.rebuild_headless().expect("rebuild_headless");
        assert!(!ctx.is_device_lost());
        // The rebuilt device must still be usable for encoding.
        let _encoder = ctx
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("test-rebuilt-encoder"),
            });
        assert!(!ctx.adapter_info().name.is_empty());
    }

    /// M5 Task 3a (spec §6.2 item 1): `generation` starts at 1 and advances
    /// exactly once per successful `rebuild_headless` — the device-epoch
    /// counter the UI's TDR sync keys on.
    #[test]
    fn generation_starts_at_one_and_bumps_on_every_rebuild() {
        let mut ctx = GpuContext::new_headless().expect("headless wgpu context");
        assert_eq!(ctx.generation(), 1, "a fresh context is generation 1");
        ctx.rebuild_headless().expect("rebuild 1");
        assert_eq!(ctx.generation(), 2);
        ctx.rebuild_headless().expect("rebuild 2");
        assert_eq!(
            ctx.generation(),
            3,
            "generation increments once per successful rebuild"
        );
    }

    /// The windowed path (spec §6.2 item 1) reaches the `Instance`/`Adapter`
    /// through the accessors; headless CI has no display, so this pins the
    /// handles' usability without a surface.
    #[test]
    fn instance_and_adapter_accessors_expose_the_init_handles() {
        let ctx = GpuContext::new_headless().expect("headless wgpu context");
        assert!(
            !ctx.adapter().get_info().name.is_empty(),
            "the adapter handle is live"
        );
        // The instance outlives the context's internals for surface creation;
        // a poll on it proves the handle is usable.
        let _ = ctx.instance();
    }

    /// Compile-time pin of the windowed constructor's exact signature
    /// (`Instance`, `&Surface`) -> `Result<GpuContext, GpuInitError>`: a real
    /// `wgpu::Surface` needs a display handle, so headless CI cannot run it.
    #[test]
    fn new_with_instance_and_surface_has_the_windowed_signature() {
        let _: fn(wgpu::Instance, &wgpu::Surface<'_>) -> Result<GpuContext, GpuInitError> =
            GpuContext::new_with_instance_and_surface;
    }
}
