//! Demand-driven GPU model-input downscale scratch + 2-slot `MAP_READ` ring
//! (M6 Task 4, spec §6.3; AM-13, AM-29).
//!
//! [`ModelInputPipeline`] pre-allocates one GPU-only `STORAGE | COPY_SRC`
//! scratch buffer sized for [`ModelInputPreset::M256`] (196,608 B) or
//! [`ModelInputPreset::M512`] (786,432 B), two `MAP_READ | COPY_DST` staging
//! buffers (`MODEL_INPUT_RING_SLOTS = 2`), and pre-allocated tri-state
//! `Arc<AtomicU8>` map signals matching `output/ring.rs`.
//!
//! Per-frame Render-Thread sequence (zero allocations in steady state):
//! 1. [`Self::drain_completed`] copies the newest completed mapped slot into
//!    `TripleProducer<ModelInputFrame>`, drops the `BufferView`, calls
//!    `unmap()`, and resets the slot to `Free`.
//! 2. [`Self::encode_downscale`] encodes the letterboxed bilinear RGB8 compute
//!    pass + scratch→slot copy into the single `CommandEncoder` (skipping
//!    cleanly if both slots are occupied).
//! 3. Caller executes the single `Queue::submit`.
//! 4. [`Self::arm_pending_maps`] issues `map_async(Read)` for any submitted
//!    copy before the single `Device::poll(PollType::Poll)`.

use std::num::NonZeroU64;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;

use greencam_core::{FrameSeq, LetterboxUv, ModelInputFrame, ModelInputPreset, TripleProducer};

/// Depth of the model-input `MAP_READ` staging ring (AM-13, AM-29).
pub const MODEL_INPUT_RING_SLOTS: usize = greencam_core::budget::MODEL_INPUT_RING_SLOTS;

const MAP_PENDING: u8 = 0;
const MAP_OK: u8 = 1;
const MAP_ERR: u8 = 2;

/// Upper bound on cached source texture views (`TexA` / `TexB` / `camera_base`
/// plus margin). Reserved at construction so steady state never allocates.
const SOURCE_CACHE_CAPACITY: usize = 4;

/// GPU mirror of `downscale_rgb8.wgsl`'s `DownscaleUniforms` (32 bytes).
#[repr(C)]
struct DownscaleUniforms {
    side: u32,
    src_width: u32,
    src_height: u32,
    _pad: u32,
    uv_rect: [f32; 4],
}

const _: () = assert!(std::mem::size_of::<DownscaleUniforms>() == 32);

fn uniform_bytes(u: &DownscaleUniforms) -> [u8; 32] {
    let mut out = [0u8; 32];
    out[0..4].copy_from_slice(&u.side.to_le_bytes());
    out[4..8].copy_from_slice(&u.src_width.to_le_bytes());
    out[8..12].copy_from_slice(&u.src_height.to_le_bytes());
    out[12..16].copy_from_slice(&u._pad.to_le_bytes());
    for (i, v) in u.uv_rect.iter().enumerate() {
        out[16 + i * 4..20 + i * 4].copy_from_slice(&v.to_le_bytes());
    }
    out
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum SlotPhase {
    #[default]
    Free,
    /// Copy encoded into the current `CommandEncoder`, not yet submitted.
    CopyEncoded,
    /// `Queue::submit` completed; `map_async(Read)` in flight.
    MapPending,
}

#[derive(Clone, Copy, Debug, Default)]
struct SlotMeta {
    seq: FrameSeq,
    pts_ns: u64,
    uv_rect: LetterboxUv,
}

/// Render-Thread owner of the demand-driven model-input downscale compute
/// pass and 2-slot `MAP_READ` staging ring.
pub struct ModelInputPipeline {
    device: wgpu::Device,
    queue: wgpu::Queue,
    preset: ModelInputPreset,
    byte_len: usize,
    uniform_buf: wgpu::Buffer,
    scratch: wgpu::Buffer,
    staging: [wgpu::Buffer; MODEL_INPUT_RING_SLOTS],
    map_signals: [Arc<AtomicU8>; MODEL_INPUT_RING_SLOTS],
    phases: [SlotPhase; MODEL_INPUT_RING_SLOTS],
    meta: [SlotMeta; MODEL_INPUT_RING_SLOTS],
    sampler: wgpu::Sampler,
    bind_group_layout: wgpu::BindGroupLayout,
    pipeline: wgpu::ComputePipeline,
    /// Cached source-view bind groups (bounded by [`SOURCE_CACHE_CAPACITY`],
    /// reserved once in [`Self::new`]).
    source_cache: Vec<(wgpu::TextureView, wgpu::BindGroup)>,
    logged_map_error: bool,
}

impl ModelInputPipeline {
    /// Allocates the scratch buffer, 2 `MAP_READ` staging buffers, tri-state
    /// map signals, linear sampler, uniform buffer, and compute pipeline off
    /// the hot path.
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, preset: ModelInputPreset) -> Self {
        let byte_len = preset.rgb8_byte_len();
        debug_assert!(byte_len.is_multiple_of(4));
        debug_assert!(byte_len.is_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize));

        let uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("greencam-ai-input-uniforms"),
            size: 32,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let scratch = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("greencam-ai-input-scratch"),
            size: byte_len as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let staging = std::array::from_fn(|i| {
            let label = format!("greencam-ai-input-staging-{i}");
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(&label),
                size: byte_len as u64,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            })
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("greencam-ai-input-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        let module =
            device.create_shader_module(wgpu::include_wgsl!("shaders/downscale_rgb8.wgsl"));

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("greencam-ai-input-bgl"),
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
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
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
            label: Some("greencam-ai-input-pl"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });

        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("greencam-ai-input-downscale"),
            layout: Some(&pipeline_layout),
            module: &module,
            entry_point: Some("downscale_rgb8"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            cache: None,
        });

        Self {
            device: device.clone(),
            queue: queue.clone(),
            preset,
            byte_len,
            uniform_buf,
            scratch,
            staging,
            map_signals: std::array::from_fn(|_| Arc::new(AtomicU8::new(MAP_PENDING))),
            phases: [SlotPhase::Free; MODEL_INPUT_RING_SLOTS],
            meta: [SlotMeta::default(); MODEL_INPUT_RING_SLOTS],
            sampler,
            bind_group_layout,
            pipeline,
            source_cache: Vec::with_capacity(SOURCE_CACHE_CAPACITY),
            logged_map_error: false,
        }
    }

    /// Configured square model-input preset (`M256` or `M512`).
    #[must_use]
    pub fn preset(&self) -> ModelInputPreset {
        self.preset
    }

    /// Exact tightly-packed RGB8 byte length (`196_608` for `M256`, `786_432` for `M512`).
    #[must_use]
    pub fn byte_len(&self) -> usize {
        self.byte_len
    }

    /// Drops cached source bind groups off the hot path (e.g. after resize /
    /// preset change that replaces `TexA`).
    pub fn invalidate_sources(&mut self) {
        self.source_cache.clear();
    }

    /// Pre-builds the bind group for `src_view` off the hot path so steady-
    /// state [`Self::encode_downscale`] hits the cache without creating any
    /// GPU resources.
    pub fn prebind_source(&mut self, src_view: &wgpu::TextureView) {
        let _ = self.source_bg_index(src_view);
    }

    fn source_bg_index(&mut self, src_view: &wgpu::TextureView) -> usize {
        if let Some(idx) = self.source_cache.iter().position(|(v, _)| v == src_view) {
            return idx;
        }
        if self.source_cache.len() >= SOURCE_CACHE_CAPACITY {
            self.source_cache.remove(0);
        }
        let bg = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("greencam-ai-input-bg"),
            layout: &self.bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.uniform_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(src_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: self.scratch.as_entire_binding(),
                },
            ],
        });
        self.source_cache.push((src_view.clone(), bg));
        self.source_cache.len() - 1
    }

    /// Copies the newest completed `MAP_READ` slot into `producer`, drops its
    /// `BufferView`, calls `unmap()` on the Render Thread, and resets the slot
    /// to `Free`. Failed (`MAP_ERR`) slots are recycled without copying.
    /// Returns `true` if a new frame was published into `producer`.
    pub fn drain_completed(&mut self, producer: &mut TripleProducer<ModelInputFrame>) -> bool {
        let mut best_slot: Option<usize> = None;

        for slot in 0..MODEL_INPUT_RING_SLOTS {
            if self.phases[slot] != SlotPhase::MapPending {
                continue;
            }
            match self.map_signals[slot].load(Ordering::Acquire) {
                MAP_PENDING => {}
                MAP_ERR => {
                    // Failed map was never mapped: recycle cleanly (no unmap).
                    if !self.logged_map_error {
                        self.logged_map_error = true;
                        greencam_core::gc_error!(
                            greencam_core::LogChannel::Gpu,
                            "model-input staging slot {slot} map_async failed"
                        );
                    }
                    self.phases[slot] = SlotPhase::Free;
                }
                _ => {
                    best_slot = match best_slot {
                        None => Some(slot),
                        Some(prev) => {
                            if self.meta[slot].seq >= self.meta[prev].seq {
                                self.staging[prev].unmap();
                                self.phases[prev] = SlotPhase::Free;
                                Some(slot)
                            } else {
                                self.staging[slot].unmap();
                                self.phases[slot] = SlotPhase::Free;
                                Some(prev)
                            }
                        }
                    };
                }
            }
        }

        let Some(slot) = best_slot else {
            return false;
        };

        let Ok(view) = self.staging[slot].slice(..).get_mapped_range() else {
            if !self.logged_map_error {
                self.logged_map_error = true;
                greencam_core::gc_error!(
                    greencam_core::LogChannel::Gpu,
                    "model-input staging slot {slot} get_mapped_range failed"
                );
            }
            self.phases[slot] = SlotPhase::Free;
            return false;
        };

        let side = self.preset.side_px();
        let meta = self.meta[slot];
        let byte_len = self.byte_len;
        producer.write_with(|frame| {
            if frame.rgb8.len() != byte_len {
                frame.rgb8.resize(byte_len, 0);
            }
            frame.rgb8.copy_from_slice(&view[..byte_len]);
            frame.width = side;
            frame.height = side;
            frame.uv_rect = meta.uv_rect;
            frame.seq = meta.seq;
            frame.pts_ns = meta.pts_ns;
        });
        drop(view);
        self.staging[slot].unmap();
        self.phases[slot] = SlotPhase::Free;
        producer.publish();
        true
    }

    /// Encodes the letterboxed bilinear RGB8 downscale compute pass and copies
    /// the scratch buffer into a free `MAP_READ` slot. Returns `false` (skip
    /// cleanly, zero GPU work) if both ring slots are occupied or `src_dims`
    /// contains a zero dimension.
    pub fn encode_downscale(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        src_view: &wgpu::TextureView,
        src_dims: (u32, u32),
        seq: FrameSeq,
        pts_ns: u64,
    ) -> bool {
        if src_dims.0 == 0 || src_dims.1 == 0 {
            return false;
        }
        let Some(slot) = self.phases.iter().position(|&p| p == SlotPhase::Free) else {
            return false;
        };

        let side = self.preset.side_px();
        let uv_rect = LetterboxUv::fit(src_dims.0, src_dims.1, side, side);
        let uniforms = DownscaleUniforms {
            side,
            src_width: src_dims.0,
            src_height: src_dims.1,
            _pad: 0,
            uv_rect: [uv_rect.u0, uv_rect.v0, uv_rect.du, uv_rect.dv],
        };
        self.queue
            .write_buffer(&self.uniform_buf, 0, &uniform_bytes(&uniforms));

        let bg_idx = self.source_bg_index(src_view);
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("greencam-ai-input-downscale-pass"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &self.source_cache[bg_idx].1, &[]);
            let wg_x = (side / 4).div_ceil(8);
            let wg_y = side.div_ceil(8);
            pass.dispatch_workgroups(wg_x, wg_y, 1);
        }

        encoder.copy_buffer_to_buffer(
            &self.scratch,
            0,
            &self.staging[slot],
            0,
            self.byte_len as u64,
        );
        self.meta[slot] = SlotMeta {
            seq,
            pts_ns,
            uv_rect,
        };
        self.phases[slot] = SlotPhase::CopyEncoded;
        true
    }

    /// Arms `map_async(Read)` for every slot whose copy was encoded and just
    /// submitted via the single `Queue::submit`. Call strictly after submit.
    pub fn arm_pending_maps(&mut self) {
        for slot in 0..MODEL_INPUT_RING_SLOTS {
            if self.phases[slot] != SlotPhase::CopyEncoded {
                continue;
            }
            let signal = Arc::clone(&self.map_signals[slot]);
            signal.store(MAP_PENDING, Ordering::Release);
            let signal_cb = Arc::clone(&signal);
            self.staging[slot]
                .slice(..)
                .map_async(wgpu::MapMode::Read, move |res| {
                    let status = if res.is_ok() { MAP_OK } else { MAP_ERR };
                    signal_cb.store(status, Ordering::Release);
                });
            self.phases[slot] = SlotPhase::MapPending;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ingest::GpuContext;
    use greencam_core::triple_mailbox_with;

    fn solid_source_texture(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        width: u32,
        height: u32,
        rgba: [u8; 4],
    ) -> wgpu::Texture {
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("test-ai-src"),
            size: wgpu::Extent3d {
                width,
                height,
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
        let pixels: Vec<u8> = rgba
            .iter()
            .copied()
            .cycle()
            .take((width * height * 4) as usize)
            .collect();
        queue.write_texture(
            tex.as_image_copy(),
            &pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: Some(height),
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        tex
    }

    /// Polls until a mapped slot completes or `timeout` elapses. Uses a
    /// wall-clock deadline instead of a sleep-iteration count so software
    /// Vulkan (lavapipe) and Windows timer granularity (15.6 ms) behave
    /// consistently across OSes.
    fn wait_for_drain(
        pipe: &mut ModelInputPipeline,
        device: &wgpu::Device,
        producer: &mut TripleProducer<ModelInputFrame>,
        timeout: std::time::Duration,
    ) -> Result<(), String> {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            let _ = device.poll(wgpu::PollType::Poll);
            if pipe.drain_completed(producer) {
                return Ok(());
            }
            if std::time::Instant::now() >= deadline {
                let signals: Vec<u8> = pipe
                    .map_signals
                    .iter()
                    .map(|s| s.load(Ordering::Acquire))
                    .collect();
                return Err(format!(
                    "timed out after {timeout:?} (phases={:?}, map_signals={signals:?})",
                    pipe.phases
                ));
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    #[test]
    fn downscale_uniforms_layout_is_32_bytes_little_endian() {
        assert_eq!(std::mem::size_of::<DownscaleUniforms>(), 32);
        let bytes = uniform_bytes(&DownscaleUniforms {
            side: 256,
            src_width: 1920,
            src_height: 1080,
            _pad: 0,
            uv_rect: [0.0, 0.21875, 1.0, 0.5625],
        });
        assert_eq!(&bytes[0..4], &256u32.to_le_bytes());
        assert_eq!(&bytes[4..8], &1920u32.to_le_bytes());
        assert_eq!(&bytes[8..12], &1080u32.to_le_bytes());
        assert_eq!(&bytes[16..20], &0.0f32.to_le_bytes());
        assert_eq!(&bytes[20..24], &0.21875f32.to_le_bytes());
        assert_eq!(&bytes[24..28], &1.0f32.to_le_bytes());
        assert_eq!(&bytes[28..32], &0.5625f32.to_le_bytes());
    }

    #[test]
    fn downscale_m256_and_m512_exact_bytes_and_letterbox_bars() {
        let ctx = GpuContext::new_headless().expect("headless wgpu context");
        let device = ctx.device();
        let queue = ctx.queue();

        // 16:9 landscape frame: red top half, blue bottom half, green left edge.
        let src_w = 320u32;
        let src_h = 180u32;
        let src = solid_source_texture(device, queue, src_w, src_h, [20, 180, 90, 255]);
        let src_view = src.create_view(&wgpu::TextureViewDescriptor::default());

        for preset in [ModelInputPreset::M256, ModelInputPreset::M512] {
            let side = preset.side_px();
            let expected_bytes = preset.rgb8_byte_len();
            let mut pipe = ModelInputPipeline::new(device, queue, preset);
            assert_eq!(pipe.byte_len(), expected_bytes);

            let (mut producer, mut consumer) = triple_mailbox_with(|_| ModelInputFrame {
                rgb8: vec![0u8; expected_bytes],
                width: side,
                height: side,
                uv_rect: LetterboxUv::IDENTITY,
                seq: FrameSeq(0),
                pts_ns: 0,
            });

            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("test-ai-downscale"),
            });
            assert!(pipe.encode_downscale(
                &mut encoder,
                &src_view,
                (src_w, src_h),
                FrameSeq(7),
                42
            ));
            queue.submit([encoder.finish()]);
            pipe.arm_pending_maps();

            wait_for_drain(
                &mut pipe,
                device,
                &mut producer,
                std::time::Duration::from_secs(15),
            )
            .unwrap_or_else(|err| panic!("{preset:?}: expected mapped slot to complete: {err}"));

            let expected_uv = LetterboxUv::fit(src_w, src_h, side, side);
            consumer
                .try_read_with(|frame| {
                    assert_eq!(frame.rgb8.len(), expected_bytes);
                    assert_eq!(frame.width, side);
                    assert_eq!(frame.height, side);
                    assert_eq!(frame.seq, FrameSeq(7));
                    assert_eq!(frame.pts_ns, 42);
                    assert_eq!(frame.uv_rect, expected_uv);

                    // Row 0 is inside top black letterbox bar.
                    let top_idx = (side as usize / 2) * 3;
                    assert_eq!(&frame.rgb8[top_idx..top_idx + 3], &[0, 0, 0]);

                    // Last row is inside bottom black letterbox bar.
                    let bot_idx = ((side as usize - 1) * side as usize + side as usize / 2) * 3;
                    assert_eq!(&frame.rgb8[bot_idx..bot_idx + 3], &[0, 0, 0]);

                    // Center pixel is active image content matching source RGB.
                    let mid_idx = ((side as usize / 2) * side as usize + side as usize / 2) * 3;
                    assert_eq!(&frame.rgb8[mid_idx..mid_idx + 3], &[20, 180, 90]);
                })
                .expect("published frame in mailbox");
        }
    }

    #[test]
    fn downscale_skips_cleanly_when_both_slots_busy() {
        let ctx = GpuContext::new_headless().expect("headless wgpu context");
        let device = ctx.device();
        let queue = ctx.queue();

        let src = solid_source_texture(device, queue, 64, 64, [255, 0, 0, 255]);
        let src_view = src.create_view(&wgpu::TextureViewDescriptor::default());
        let mut pipe = ModelInputPipeline::new(device, queue, ModelInputPreset::M256);

        let mut enc1 = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("test-slot-0"),
        });
        assert!(pipe.encode_downscale(&mut enc1, &src_view, (64, 64), FrameSeq(1), 1));
        assert!(pipe.encode_downscale(&mut enc1, &src_view, (64, 64), FrameSeq(2), 2));
        assert!(
            !pipe.encode_downscale(&mut enc1, &src_view, (64, 64), FrameSeq(3), 3),
            "third encode must skip cleanly when both slots are busy"
        );
        queue.submit([enc1.finish()]);
        pipe.arm_pending_maps();

        let (mut producer, mut consumer) = triple_mailbox_with(|_| ModelInputFrame {
            rgb8: vec![0u8; ModelInputPreset::M256.rgb8_byte_len()],
            ..Default::default()
        });
        wait_for_drain(
            &mut pipe,
            device,
            &mut producer,
            std::time::Duration::from_secs(15),
        )
        .expect("expected mapped slot to complete");
        consumer
            .try_read_with(|frame| assert_eq!(frame.seq, FrameSeq(2)))
            .expect("newest frame published");
    }
}
