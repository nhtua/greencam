//! M3 YUV pack output module (spec §5.1, plan Task 2, AM-15, AM-17, AM-29, AM-33).
//!
//! The exact inverse of M1's ingest unpack: gamma-encoded `Rgba8Unorm` from
//! the compositor is re-quantized to the driver-negotiated YUV layout
//! (`pack_yuyv`, `pack_nv12_y`, `pack_nv12_uv` in `shaders/pack.wgsl`) into a
//! GPU-only `STORAGE | COPY_SRC` scratch buffer, plus the test-only row-0
//! frame-stamp echo watermark (AM-15, off by default) and its pure-Rust
//! decoder for the loopback capture side.
//!
//! Zero allocation in the frame loop: [`PackUniforms::to_le_bytes`] returns a
//! fixed `[u8; 32]`, [`PackPipelines`] compiles once, and [`PackPass`] binds
//! textures/buffers once — `encode` only writes uniforms and dispatches.
//!
//! The 4-slot [`ring::OutputReadbackRing`] + [`ring::OutputReadbackReader`]
//! (spec §5.2) pair the pack output with the core `SinkMailbox`: the Render
//! Thread owns the scratch + `MAP_READ` slots and pumps them in the single
//! submit; the Output Thread consumes scoped mapped views without touching
//! any device state.

pub mod ring;

pub use ring::{OutputReadbackReader, OutputReadbackRing, RingConfig};

use std::fmt;
use std::num::NonZeroU64;

use greencam_core::frame::{
    FrameFormat, FrameLayout, FrameSeq, YuvColorSpace, YuvMatrix, YuvRange,
};

/// Errors from [`PackUniforms::for_format`] when a layout cannot be packed.
#[derive(Debug, Eq, PartialEq)]
pub enum PackError {
    /// The frame format has no pack entry point (only `Yuyv` and `Nv12` pack).
    UnsupportedFormat,
    /// A plane stride is not 4-byte aligned, so word writes would be unaligned
    /// or race across threads (spec §5.1 4-byte stride precondition).
    UnsupportedStride,
}

impl fmt::Display for PackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedFormat => {
                f.write_str("pack format is not YUYV or NV12; only those formats pack")
            }
            Self::UnsupportedStride => {
                f.write_str("pack plane stride must be 4-byte aligned for word writes")
            }
        }
    }
}

impl std::error::Error for PackError {}

/// 32-byte uniform block mirroring `PackUniforms` in `shaders/pack.wgsl`
/// (spec §5.1): little-endian `[u8; 32]`, serialized without `unsafe`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PackUniforms {
    pub width: u32,
    pub height: u32,
    /// Driver-negotiated `bytesperline` for the luma plane (YUYV pairs / NV12 Y).
    pub y_stride: u32,
    /// NV12 chroma-plane stride (equals `y_stride`); unused for YUYV.
    pub uv_stride: u32,
    /// NV12 chroma-plane byte offset (`y_stride * height`); unused for YUYV.
    pub uv_offset: u32,
    pub flags: u32,
    /// Lower 32 bits of the watermarked `FrameSeq` (zero when watermark off).
    pub watermark_seq_lo: u32,
    /// Upper 32 bits of the watermarked `FrameSeq` (zero when watermark off).
    pub watermark_seq_hi: u32,
}

impl PackUniforms {
    /// Bit 0: `0=Limited`, `1=Full`.
    pub const FLAG_FULL_RANGE: u32 = 1 << 0;
    /// Bit 1: `0=Bt709`, `1=Bt601`.
    pub const FLAG_BT601: u32 = 1 << 1;
    /// Bit 2: test-only frame-stamp watermark enable (AM-15; off in production).
    pub const FLAG_WATERMARK: u32 = 1 << 2;
    /// Bit 3: flip the packed output horizontally (un-mirror a mirrored source
    /// when `mirror_preview && !mirror_output`).
    pub const FLAG_MIRROR_X: u32 = 1 << 3;

    /// 32-bit `"GCLT"` magic preamble of the row-0 watermark (spec §5.1).
    pub const WATERMARK_MAGIC: u32 = 0x4743_4C54;
    /// Watermark footprint on row 0: 96 bits × 4 px/bit.
    pub const WATERMARK_PX: u32 = 384;

    /// Computes strides, offsets, and flag bits for `layout` and `color`,
    /// optionally splitting `watermark` into the two seq words. Rejects
    /// non-YUV formats and strides that are not 4-byte aligned.
    pub fn for_format(
        layout: FrameLayout,
        color: YuvColorSpace,
        watermark: Option<FrameSeq>,
    ) -> Result<Self, PackError> {
        if !layout.stride_bytes.is_multiple_of(4) {
            return Err(PackError::UnsupportedStride);
        }

        let mut flags = 0u32;
        if color.range == YuvRange::Full {
            flags |= Self::FLAG_FULL_RANGE;
        }
        if color.matrix == YuvMatrix::Bt601 {
            flags |= Self::FLAG_BT601;
        }

        let mut watermark_seq_lo = 0u32;
        let mut watermark_seq_hi = 0u32;
        if let Some(seq) = watermark {
            flags |= Self::FLAG_WATERMARK;
            let raw = seq.raw();
            watermark_seq_hi = (raw >> 32) as u32;
            watermark_seq_lo = raw as u32;
        }

        let (y_stride, uv_stride, uv_offset) = match layout.format {
            FrameFormat::Yuyv => (layout.stride_bytes, 0u32, 0u32),
            FrameFormat::Nv12 => (
                layout.stride_bytes,
                layout.stride_bytes,
                layout.stride_bytes * layout.height,
            ),
            _ => return Err(PackError::UnsupportedFormat),
        };

        Ok(Self {
            width: layout.width,
            height: layout.height,
            y_stride,
            uv_stride,
            uv_offset,
            flags,
            watermark_seq_lo,
            watermark_seq_hi,
        })
    }

    /// Sets or clears [`Self::FLAG_MIRROR_X`] on these pack uniforms.
    #[must_use]
    pub const fn with_mirror_x(mut self, mirror_x: bool) -> Self {
        if mirror_x {
            self.flags |= Self::FLAG_MIRROR_X;
        } else {
            self.flags &= !Self::FLAG_MIRROR_X;
        }
        self
    }

    /// Serializes the 8 `u32` fields as 32 little-endian bytes without `unsafe`
    /// or `bytemuck` (mirrors the ingest unpack serializer).
    pub fn to_le_bytes(&self) -> [u8; 32] {
        let mut out = [0u8; 32];
        let words = [
            self.width,
            self.height,
            self.y_stride,
            self.uv_stride,
            self.uv_offset,
            self.flags,
            self.watermark_seq_lo,
            self.watermark_seq_hi,
        ];
        for (i, word) in words.into_iter().enumerate() {
            out[i * 4..(i + 1) * 4].copy_from_slice(&word.to_le_bytes());
        }
        out
    }
}

/// Shared WGSL pack compute pipelines compiled once from `shaders/pack.wgsl`.
pub struct PackPipelines {
    bind_group_layout: wgpu::BindGroupLayout,
    pack_yuyv: wgpu::ComputePipeline,
    pack_nv12_y: wgpu::ComputePipeline,
    pack_nv12_uv: wgpu::ComputePipeline,
}

impl PackPipelines {
    /// Compiles `shaders/pack.wgsl` once and builds all three compute pipelines.
    pub fn new(device: &wgpu::Device) -> Self {
        let module = device.create_shader_module(wgpu::include_wgsl!("shaders/pack.wgsl"));

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("greencam-pack-bgl"),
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
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("greencam-pack-pl"),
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
            pack_yuyv: make_pipeline("pack_yuyv"),
            pack_nv12_y: make_pipeline("pack_nv12_y"),
            pack_nv12_uv: make_pipeline("pack_nv12_uv"),
        }
    }

    pub fn bind_group_layout(&self) -> &wgpu::BindGroupLayout {
        &self.bind_group_layout
    }

    fn pack_yuyv_pipeline(&self) -> &wgpu::ComputePipeline {
        &self.pack_yuyv
    }

    fn pack_nv12_y_pipeline(&self) -> &wgpu::ComputePipeline {
        &self.pack_nv12_y
    }

    fn pack_nv12_uv_pipeline(&self) -> &wgpu::ComputePipeline {
        &self.pack_nv12_uv
    }
}

/// Pre-bound compute pass helper for packing one composited texture into the
/// YUV scratch buffer. Allocated once at startup / device rebuild, never in
/// the frame loop.
pub struct PackPass {
    uniform_buf: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
}

impl PackPass {
    /// Allocates the 32-byte uniform buffer and binds the source texture view
    /// plus the `STORAGE | COPY_SRC` scratch buffer.
    pub fn new(
        device: &wgpu::Device,
        pipelines: &PackPipelines,
        src_tex: &wgpu::Texture,
        scratch: &wgpu::Buffer,
    ) -> Self {
        let uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("greencam-pack-uniforms"),
            size: 32,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let src_view = src_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("greencam-pack-bg"),
            layout: pipelines.bind_group_layout(),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&src_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: scratch.as_entire_binding(),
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

    /// Writes `uniforms` and encodes the pack dispatch(es) into `encoder`.
    /// NV12 needs two dispatches (luma plane, then chroma plane); YUYV one.
    pub fn encode(
        &self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        pipelines: &PackPipelines,
        layout: FrameLayout,
        uniforms: &PackUniforms,
    ) {
        if layout.is_empty() {
            return;
        }

        queue.write_buffer(&self.uniform_buf, 0, &uniforms.to_le_bytes());

        match layout.format {
            FrameFormat::Yuyv => {
                let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("greencam-pack-yuyv"),
                    timestamp_writes: None,
                });
                pass.set_pipeline(pipelines.pack_yuyv_pipeline());
                pass.set_bind_group(0, &self.bind_group, &[]);
                pass.dispatch_workgroups(
                    layout.width.div_ceil(2).div_ceil(8),
                    layout.height.div_ceil(8),
                    1,
                );
            }
            FrameFormat::Nv12 => {
                {
                    let mut luma = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                        label: Some("greencam-pack-nv12-y"),
                        timestamp_writes: None,
                    });
                    luma.set_pipeline(pipelines.pack_nv12_y_pipeline());
                    luma.set_bind_group(0, &self.bind_group, &[]);
                    luma.dispatch_workgroups(
                        layout.width.div_ceil(4).div_ceil(8),
                        layout.height.div_ceil(8),
                        1,
                    );
                }

                let mut chroma = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("greencam-pack-nv12-uv"),
                    timestamp_writes: None,
                });
                chroma.set_pipeline(pipelines.pack_nv12_uv_pipeline());
                chroma.set_bind_group(0, &self.bind_group, &[]);
                chroma.dispatch_workgroups(
                    layout.width.div_ceil(4).div_ceil(8),
                    layout.height.div_ceil(2).div_ceil(8),
                    1,
                );
            }
            // Only YUYV/NV12 reach `encode`: other formats are rejected by
            // `PackUniforms::for_format` before a `PackPass` is built.
            _ => {}
        }
    }
}

/// Recovers the exact [`FrameSeq`] from a packed YUYV row 0 (loopback capture
/// side of the AM-15 latency echo). 96 bits × 4 px/bit on row 0: MSB-first
/// `"GCLT"` magic then the 64-bit sequence; each bit's luma is the even byte
/// of its first pixel (`Y = 235` for 1, `Y = 16` for 0, threshold 128).
/// Returns `None` when the row is too short, the frame too narrow, or the
/// magic preamble does not match (watermark off).
pub fn decode_watermark_seq_yuyv(row0: &[u8], width: u32) -> Option<FrameSeq> {
    let needed_px = PackUniforms::WATERMARK_PX as usize;
    if width < PackUniforms::WATERMARK_PX || row0.len() < needed_px * 2 {
        return None;
    }

    let mut magic: u32 = 0;
    let mut seq: u64 = 0;
    for bit in 0..96u32 {
        let pixel = bit * 4;
        let luma = row0[((pixel / 2) * 4 + (pixel % 2) * 2) as usize];
        let value = u32::from(luma >= 128);
        if bit < 32u32 {
            magic = (magic << 1) | value;
        } else {
            seq = (seq << 1) | u64::from(value);
        }
    }

    if magic != PackUniforms::WATERMARK_MAGIC {
        return None;
    }
    Some(FrameSeq(seq))
}
