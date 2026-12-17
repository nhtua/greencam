//! 3-slot `MAP_WRITE | COPY_SRC` ingest staging ring and single-submitter unpack pipeline (§5.4).

use std::fmt;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex};

use greencam_core::budget::INGEST_RING_SLOTS;
use greencam_core::mailbox::IngestRing;
use greencam_core::seam::{Capture, CapturedMeta, HostError};

use super::{
    create_camera_base_texture, GpuContext, UnpackInputFormat, UnpackPass, UnpackPipelines,
    UnpackUniforms,
};

const MAP_PENDING: u8 = 0;
const MAP_OK: u8 = 1;
const MAP_ERR: u8 = 2;

/// Rounds `bytes` up to a non-zero multiple of `wgpu::COPY_BUFFER_ALIGNMENT` (4 bytes).
#[inline]
pub const fn align_copy_bytes(bytes: usize) -> usize {
    let align = wgpu::COPY_BUFFER_ALIGNMENT as usize;
    let rounded = bytes.next_multiple_of(align);
    if rounded < align {
        align
    } else {
        rounded
    }
}

/// Errors returned by [`IngestStagingRing`] and [`IngestPipeline`].
#[derive(Debug)]
pub enum IngestError {
    /// `wgpu` async buffer mapping failed when obtaining a `BufferViewMut`.
    BufferMap(wgpu::MapRangeError),
    /// `map_async` callback reported failure for `slot`.
    MapFailed { slot: usize },
    /// `map_async` callback reported failure during diagnostic texture readback.
    ReadbackMapFailed,
    /// Incoming frame byte count exceeds the pre-allocated slot/GPU ingest buffer capacity.
    FrameTooLarge { copy_bytes: usize, capacity: usize },
    /// Frame metadata was missing or slot state was inconsistent.
    MissingFrameMetadata { slot: usize },
    /// Internal slot mutex was poisoned.
    SlotPoisoned { slot: usize },
    /// Incoming frame dimensions do not match the pre-allocated `camera_base` texture.
    DimensionMismatch {
        expected: (u32, u32),
        got: (u32, u32),
    },
}

impl fmt::Display for IngestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BufferMap(err) => write!(f, "wgpu ingest buffer map error: {err}"),
            Self::MapFailed { slot } => write!(f, "wgpu map_async failed for ingest slot {slot}"),
            Self::ReadbackMapFailed => write!(f, "wgpu map_async failed for diagnostic readback"),
            Self::FrameTooLarge {
                copy_bytes,
                capacity,
            } => write!(
                f,
                "ingest frame size {copy_bytes} exceeds pre-allocated capacity {capacity}"
            ),
            Self::MissingFrameMetadata { slot } => {
                write!(f, "missing frame metadata for ingest slot {slot}")
            }
            Self::SlotPoisoned { slot } => write!(f, "ingest slot {slot} mutex poisoned"),
            Self::DimensionMismatch { expected, got } => write!(
                f,
                "ingest frame dimensions {}x{} do not match pipeline dimensions {}x{}",
                got.0, got.1, expected.0, expected.1
            ),
        }
    }
}

impl std::error::Error for IngestError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::BufferMap(err) => Some(err),
            _ => None,
        }
    }
}

/// Render-private tracking of each slot's `wgpu::Buffer` map lifecycle (`AM-29`).
#[derive(Debug, Default)]
enum SlotMapPhase {
    #[default]
    Unmapped,
    MapPending(Arc<AtomicU8>),
    Mapped,
}

struct IngestSlot {
    // Declared before `buffer` so `BufferViewMut` drops before `wgpu::Buffer`.
    view_mut: Option<wgpu::BufferViewMut>,
    buffer: wgpu::Buffer,
    meta: Option<CapturedMeta>,
    input_format: UnpackInputFormat,
    copy_bytes: usize,
}

impl Drop for IngestSlot {
    fn drop(&mut self) {
        if self.view_mut.take().is_some() {
            self.buffer.unmap();
        }
    }
}

struct IngestShared {
    ring: IngestRing,
    slots: [Mutex<IngestSlot>; INGEST_RING_SLOTS],
    slot_bytes: usize,
}

/// Capture-thread producer handle for writing into [`IngestStagingRing`] without touching `wgpu`.
///
/// Owns one pre-allocated cached-RAM `scratch` buffer so `Capture::poll(&mut scratch)` writes to
/// cached system memory and then streams linearly into the mapped `WriteOnly<[u8]>` staging view
/// with zero steady-state heap allocations.
pub struct CaptureIngestWriter {
    shared: Arc<IngestShared>,
    scratch: Vec<u8>,
}

impl CaptureIngestWriter {
    /// Returns the capacity of the pre-allocated cached-RAM capture scratch buffer.
    pub fn scratch_capacity(&self) -> usize {
        self.scratch.capacity()
    }

    /// Returns the length of the pre-allocated cached-RAM capture scratch buffer.
    pub fn scratch_len(&self) -> usize {
        self.scratch.len()
    }

    /// Returns the base pointer of the pre-allocated cached-RAM capture scratch buffer.
    pub fn scratch_as_ptr(&self) -> *const u8 {
        self.scratch.as_ptr()
    }

    /// Acquires a `Writable` slot if available, invokes `f(&mut scratch)`, linearly copies
    /// `copy_bytes` into the mapped `BufferViewMut`, and publishes the slot latest-frame-wins.
    ///
    /// Returns `Ok(None)` without calling `f` if no `Writable` slot is currently available, or if
    /// `f` returns `Ok(None)`.
    pub fn try_fill_writable(
        &mut self,
        f: impl FnOnce(&mut [u8]) -> Result<Option<(CapturedMeta, UnpackInputFormat, usize)>, HostError>,
    ) -> Result<Option<CapturedMeta>, HostError> {
        let Some(slot_idx) = self.shared.ring.acquire_writable() else {
            return Ok(None);
        };

        let Some((meta, input_format, copy_bytes)) = f(&mut self.scratch)? else {
            return Ok(None);
        };

        if copy_bytes > self.scratch.len() || copy_bytes > self.shared.slot_bytes {
            return Err(HostError::DeviceLost);
        }

        {
            let Ok(mut slot) = self.shared.slots[slot_idx].lock() else {
                return Err(HostError::DeviceLost);
            };
            let Some(view) = slot.view_mut.as_mut() else {
                return Err(HostError::DeviceLost);
            };
            if copy_bytes > 0 {
                view.slice(0..copy_bytes)
                    .copy_from_slice(&self.scratch[..copy_bytes]);
            }
            slot.meta = Some(meta);
            slot.input_format = input_format;
            slot.copy_bytes = copy_bytes;
        }

        let _recycled = self.shared.ring.publish_filled(slot_idx);
        Ok(Some(meta))
    }

    /// Polls `capture` into the pre-allocated scratch buffer and publishes the frame if ready.
    pub fn fill_from_capture<C: Capture + ?Sized>(
        &mut self,
        capture: &mut C,
    ) -> Result<Option<CapturedMeta>, HostError> {
        self.try_fill_writable(|scratch| {
            let Some(meta) = capture.poll(scratch)? else {
                return Ok(None);
            };
            let copy_bytes = meta.layout.byte_len();
            let input_format = UnpackInputFormat::from(meta.layout.format);
            Ok(Some((meta, input_format, copy_bytes)))
        })
    }
}

/// Render-owned 3-slot `MAP_WRITE | COPY_SRC` staging ring paired with [`IngestRing`].
pub struct IngestStagingRing {
    shared: Arc<IngestShared>,
    phases: [SlotMapPhase; INGEST_RING_SLOTS],
    map_signals: [Arc<AtomicU8>; INGEST_RING_SLOTS],
}

impl IngestStagingRing {
    /// Creates a 3-slot `MAP_WRITE | COPY_SRC` staging ring and primes all 3 slots to `Writable`.
    pub fn new(device: &wgpu::Device, max_frame_bytes: usize) -> Result<Self, IngestError> {
        let mut ring = Self::new_unprimed(device, max_frame_bytes);
        ring.prime_all(device)?;
        Ok(ring)
    }

    /// Creates a 3-slot `MAP_WRITE | COPY_SRC` staging ring with all slots initially `Unmapped`.
    pub fn new_unprimed(device: &wgpu::Device, max_frame_bytes: usize) -> Self {
        let slot_bytes = align_copy_bytes(max_frame_bytes);
        let slots = std::array::from_fn(|i| {
            let label = format!("greencam-ingest-staging-{i}");
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(&label),
                size: slot_bytes as u64,
                usage: wgpu::BufferUsages::MAP_WRITE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            });
            Mutex::new(IngestSlot {
                view_mut: None,
                buffer,
                meta: None,
                input_format: UnpackInputFormat::Rgba8Unorm,
                copy_bytes: 0,
            })
        });

        Self {
            shared: Arc::new(IngestShared {
                ring: IngestRing::new(),
                slots,
                slot_bytes,
            }),
            phases: std::array::from_fn(|_| SlotMapPhase::Unmapped),
            map_signals: std::array::from_fn(|_| Arc::new(AtomicU8::new(MAP_PENDING))),
        }
    }

    /// Creates a [`CaptureIngestWriter`] sharing this ring and owning 1 pre-allocated scratch buffer.
    pub fn writer(&self) -> CaptureIngestWriter {
        CaptureIngestWriter {
            shared: Arc::clone(&self.shared),
            scratch: vec![0u8; self.shared.slot_bytes],
        }
    }

    /// Returns the 4-byte-aligned byte capacity of each staging slot buffer.
    pub fn slot_buffer_size(&self) -> usize {
        self.shared.slot_bytes
    }

    /// Returns the byte sizes of all 3 staging slot `wgpu::Buffer`s.
    pub fn slot_buffer_sizes(&self) -> [u64; INGEST_RING_SLOTS] {
        std::array::from_fn(|i| {
            self.shared.slots[i]
                .lock()
                .map(|s| s.buffer.size())
                .unwrap_or(0)
        })
    }

    /// Returns the underlying lock-free [`IngestRing`] state machine.
    pub fn ingest_ring(&self) -> &IngestRing {
        &self.shared.ring
    }

    /// Issues `map_async(Write)` at most once per unmap cycle (`Unmapped -> MapPending`), polls the
    /// device non-blockingly (`PollType::Poll`), and promotes ready slots to `Mapped` + `Writable`.
    ///
    /// Returns the number of slots newly promoted to `Writable`.
    pub fn render_prepare_slots(&mut self, device: &wgpu::Device) -> Result<usize, IngestError> {
        for slot_idx in 0..INGEST_RING_SLOTS {
            if matches!(self.phases[slot_idx], SlotMapPhase::Unmapped) {
                let signal = Arc::clone(&self.map_signals[slot_idx]);
                signal.store(MAP_PENDING, Ordering::Release);
                let signal_cb = Arc::clone(&signal);
                {
                    let slot = self.shared.slots[slot_idx]
                        .lock()
                        .map_err(|_| IngestError::SlotPoisoned { slot: slot_idx })?;
                    slot.buffer
                        .slice(..)
                        .map_async(wgpu::MapMode::Write, move |res| {
                            let status = if res.is_ok() { MAP_OK } else { MAP_ERR };
                            signal_cb.store(status, Ordering::Release);
                        });
                }
                self.phases[slot_idx] = SlotMapPhase::MapPending(signal);
            }
        }

        let _ = device.poll(wgpu::PollType::Poll);

        let mut promoted = 0usize;
        for slot_idx in 0..INGEST_RING_SLOTS {
            let status = match &self.phases[slot_idx] {
                SlotMapPhase::MapPending(signal) => signal.load(Ordering::Acquire),
                SlotMapPhase::Unmapped | SlotMapPhase::Mapped => continue,
            };

            match status {
                MAP_PENDING => {}
                MAP_ERR => {
                    self.phases[slot_idx] = SlotMapPhase::Unmapped;
                    return Err(IngestError::MapFailed { slot: slot_idx });
                }
                _ => {
                    {
                        let mut slot = self.shared.slots[slot_idx]
                            .lock()
                            .map_err(|_| IngestError::SlotPoisoned { slot: slot_idx })?;
                        match slot.buffer.slice(..).get_mapped_range_mut() {
                            Ok(view) => {
                                slot.view_mut = Some(view);
                            }
                            Err(err) => {
                                drop(slot);
                                self.phases[slot_idx] = SlotMapPhase::Unmapped;
                                return Err(IngestError::BufferMap(err));
                            }
                        }
                    }
                    self.phases[slot_idx] = SlotMapPhase::Mapped;
                    self.shared.ring.mark_writable(slot_idx);
                    promoted += 1;
                }
            }
        }

        Ok(promoted)
    }

    /// Blocks via `device.poll(PollType::Poll)` until all 3 staging slots are `Mapped` and `Writable`.
    pub fn prime_all(&mut self, device: &wgpu::Device) -> Result<(), IngestError> {
        loop {
            self.render_prepare_slots(device)?;
            if self
                .phases
                .iter()
                .all(|phase| matches!(phase, SlotMapPhase::Mapped))
            {
                return Ok(());
            }
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
        }
    }
}

/// Render-Thread single-submitter ingest pipeline: 3-slot staging ring -> `gpu_ingest_buf` -> `camera_base`.
pub struct IngestPipeline {
    ring: IngestStagingRing,
    pipelines: UnpackPipelines,
    gpu_ingest_buf: wgpu::Buffer,
    camera_base: wgpu::Texture,
    unpack_pass: UnpackPass,
    width: u32,
    height: u32,
}

impl IngestPipeline {
    /// Allocates and primes the 3-slot staging ring, `gpu_ingest_buf`, `camera_base`, and `UnpackPass`.
    pub fn new(
        ctx: &GpuContext,
        width: u32,
        height: u32,
        max_frame_bytes: usize,
    ) -> Result<Self, IngestError> {
        let device = ctx.device();
        let ring = IngestStagingRing::new(device, max_frame_bytes)?;
        let aligned_bytes = align_copy_bytes(max_frame_bytes);

        let pipelines = UnpackPipelines::new(device);
        let gpu_ingest_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("greencam-gpu-ingest-buf"),
            size: aligned_bytes as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let camera_base = create_camera_base_texture(device, width, height);
        let unpack_pass = UnpackPass::new(device, &pipelines, &gpu_ingest_buf, &camera_base);

        Ok(Self {
            ring,
            pipelines,
            gpu_ingest_buf,
            camera_base,
            unpack_pass,
            width,
            height,
        })
    }

    /// Creates a [`CaptureIngestWriter`] producer handle paired with this pipeline's staging ring.
    pub fn writer(&self) -> CaptureIngestWriter {
        self.ring.writer()
    }

    /// Returns a reference to the `camera_base` `Rgba8Unorm` texture.
    pub fn camera_base(&self) -> &wgpu::Texture {
        &self.camera_base
    }

    /// Returns the current `(width, height)` of `camera_base`.
    pub fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Recreates `camera_base` and `unpack_pass` off the hot path when dimensions change.
    pub fn resize(&mut self, ctx: &GpuContext, width: u32, height: u32) {
        if width == self.width && height == self.height {
            return;
        }
        let device = ctx.device();
        self.camera_base = create_camera_base_texture(device, width, height);
        self.unpack_pass = UnpackPass::new(
            device,
            &self.pipelines,
            &self.gpu_ingest_buf,
            &self.camera_base,
        );
        self.width = width;
        self.height = height;
    }

    /// Returns the byte size of `gpu_ingest_buf`.
    pub fn gpu_ingest_buffer_size(&self) -> u64 {
        self.gpu_ingest_buf.size()
    }

    /// Returns the byte sizes of all 3 staging slot buffers.
    pub fn staging_buffer_sizes(&self) -> [u64; INGEST_RING_SLOTS] {
        self.ring.slot_buffer_sizes()
    }

    /// Returns a reference to the underlying [`IngestStagingRing`].
    pub fn ring(&self) -> &IngestStagingRing {
        &self.ring
    }

    /// Returns a mutable reference to the underlying [`IngestStagingRing`].
    pub fn ring_mut(&mut self) -> &mut IngestStagingRing {
        &mut self.ring
    }

    /// Consumes the latest `Filled` staging slot (if any), copies it to `gpu_ingest_buf`,
    /// dispatches the WGSL unpack compute pass into `camera_base`, submits on `ctx.queue()`,
    /// transitions the slot back to `Unmapped`, and immediately re-arms `map_async(Write)`.
    pub fn ingest_latest(&mut self, ctx: &GpuContext) -> Result<Option<CapturedMeta>, IngestError> {
        let device = ctx.device();
        let queue = ctx.queue();

        self.ring.render_prepare_slots(device)?;

        let Some(slot_idx) = self.ring.shared.ring.take_latest_filled() else {
            return Ok(None);
        };

        let consume_result: Result<(CapturedMeta, wgpu::CommandBuffer), IngestError> = (|| {
            let mut slot = self.ring.shared.slots[slot_idx]
                .lock()
                .map_err(|_| IngestError::SlotPoisoned { slot: slot_idx })?;

            let meta = slot
                .meta
                .take()
                .ok_or(IngestError::MissingFrameMetadata { slot: slot_idx })?;
            let input_format = slot.input_format;
            let copy_bytes = slot.copy_bytes;

            // Drop `BufferViewMut` before calling `unmap()`.
            drop(slot.view_mut.take());
            slot.buffer.unmap();

            let aligned_copy = if copy_bytes == 0 {
                0
            } else {
                align_copy_bytes(copy_bytes) as u64
            };
            let gpu_capacity = self.gpu_ingest_buf.size();
            if aligned_copy > slot.buffer.size() || aligned_copy > gpu_capacity {
                return Err(IngestError::FrameTooLarge {
                    copy_bytes,
                    capacity: gpu_capacity as usize,
                });
            }

            if meta.layout.width != self.width || meta.layout.height != self.height {
                return Err(IngestError::DimensionMismatch {
                    expected: (self.width, self.height),
                    got: (meta.layout.width, meta.layout.height),
                });
            }

            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("greencam-ingest-encoder"),
            });
            if aligned_copy > 0 {
                encoder.copy_buffer_to_buffer(
                    &slot.buffer,
                    0,
                    &self.gpu_ingest_buf,
                    0,
                    aligned_copy,
                );
            }
            let uniforms = UnpackUniforms::for_format(meta.layout, input_format, meta.color);
            self.unpack_pass.encode(
                queue,
                &mut encoder,
                &self.pipelines,
                input_format,
                &uniforms,
            );
            Ok((meta, encoder.finish()))
        })();

        match consume_result {
            Ok((meta, cmd_buf)) => {
                queue.submit([cmd_buf]);
                let _ = device.poll(wgpu::PollType::Poll);
                self.ring.phases[slot_idx] = SlotMapPhase::Unmapped;
                self.ring.shared.ring.finish_consuming(slot_idx);
                self.ring.render_prepare_slots(device)?;
                Ok(Some(meta))
            }
            Err(err) => {
                if let Ok(mut slot) = self.ring.shared.slots[slot_idx].lock() {
                    if slot.view_mut.take().is_some() {
                        slot.buffer.unmap();
                    }
                }
                self.ring.phases[slot_idx] = SlotMapPhase::Unmapped;
                self.ring.shared.ring.finish_consuming(slot_idx);
                let _ = self.ring.render_prepare_slots(device);
                Err(err)
            }
        }
    }

    /// Consumes the latest `Filled` staging slot (if any), copies it to `gpu_ingest_buf`, and
    /// encodes the WGSL unpack compute pass into the **caller's** `encoder` — the M2
    /// single-submitter hook (plan Task 1, spec §5.8). Unlike [`Self::ingest_latest`] this
    /// method creates no `CommandEncoder`, never calls `Queue::submit`, and never polls; the
    /// caller owns `encoder.finish()` + submit for the whole frame.
    ///
    /// The consumed slot is left `Unmapped` without re-arming `map_async`: re-arming here would
    /// issue a write-map for a buffer whose copy command is still unsubmitted inside the
    /// caller's encoder. The caller must `submit` this encoder before calling this method again
    /// (the same ordering guarantee [`Self::ingest_latest`] provides); the slot is then re-armed
    /// by the next call or an explicit [`IngestStagingRing::render_prepare_slots`].
    pub fn encode_latest_into(
        &mut self,
        ctx: &GpuContext,
        encoder: &mut wgpu::CommandEncoder,
    ) -> Result<Option<CapturedMeta>, IngestError> {
        let device = ctx.device();
        self.ring.render_prepare_slots(device)?;

        let Some(slot_idx) = self.ring.shared.ring.take_latest_filled() else {
            return Ok(None);
        };

        let result: Result<CapturedMeta, IngestError> = (|| {
            let mut slot = self.ring.shared.slots[slot_idx]
                .lock()
                .map_err(|_| IngestError::SlotPoisoned { slot: slot_idx })?;

            let meta = slot
                .meta
                .take()
                .ok_or(IngestError::MissingFrameMetadata { slot: slot_idx })?;
            let input_format = slot.input_format;
            let copy_bytes = slot.copy_bytes;

            // Drop `BufferViewMut` before calling `unmap()`.
            drop(slot.view_mut.take());
            slot.buffer.unmap();

            let aligned_copy = if copy_bytes == 0 {
                0
            } else {
                align_copy_bytes(copy_bytes) as u64
            };
            let gpu_capacity = self.gpu_ingest_buf.size();
            if aligned_copy > slot.buffer.size() || aligned_copy > gpu_capacity {
                return Err(IngestError::FrameTooLarge {
                    copy_bytes,
                    capacity: gpu_capacity as usize,
                });
            }

            if meta.layout.width != self.width || meta.layout.height != self.height {
                return Err(IngestError::DimensionMismatch {
                    expected: (self.width, self.height),
                    got: (meta.layout.width, meta.layout.height),
                });
            }

            if aligned_copy > 0 {
                encoder.copy_buffer_to_buffer(
                    &slot.buffer,
                    0,
                    &self.gpu_ingest_buf,
                    0,
                    aligned_copy,
                );
            }
            let uniforms = UnpackUniforms::for_format(meta.layout, input_format, meta.color);
            self.unpack_pass.encode(
                ctx.queue(),
                encoder,
                &self.pipelines,
                input_format,
                &uniforms,
            );
            Ok(meta)
        })();

        match result {
            Ok(meta) => {
                self.ring.phases[slot_idx] = SlotMapPhase::Unmapped;
                self.ring.shared.ring.finish_consuming(slot_idx);
                Ok(Some(meta))
            }
            Err(err) => {
                // Nothing was encoded for this slot on every error path, so re-arming is safe.
                if let Ok(mut slot) = self.ring.shared.slots[slot_idx].lock() {
                    if slot.view_mut.take().is_some() {
                        slot.buffer.unmap();
                    }
                }
                self.ring.phases[slot_idx] = SlotMapPhase::Unmapped;
                self.ring.shared.ring.finish_consuming(slot_idx);
                let _ = self.ring.render_prepare_slots(device);
                Err(err)
            }
        }
    }

    /// Reads back the current `camera_base` `Rgba8Unorm` texture pixels into CPU memory.
    ///
    /// **Test and diagnostic helper only — do NOT call in the steady-state render loop**
    /// (allocates a staging `MAP_READ` buffer and performs a blocking full-frame GPU-to-CPU copy).
    pub fn readback_camera_base_rgba8(
        &self,
        ctx: &GpuContext,
    ) -> Result<Vec<[u8; 4]>, IngestError> {
        let device = ctx.device();
        let queue = ctx.queue();
        let size = self.camera_base.size();
        let width = size.width;
        let height = size.height;

        let unpadded_row_bytes = width * 4;
        let padded_row_bytes =
            unpadded_row_bytes.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let readback_size = u64::from(padded_row_bytes) * u64::from(height);
        let readback_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("greencam-diagnostic-camera-base-readback"),
            size: readback_size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("greencam-diagnostic-camera-base-readback-encoder"),
        });
        encoder.copy_texture_to_buffer(
            self.camera_base.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &readback_buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_row_bytes),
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

        let status = Arc::new(AtomicU8::new(MAP_PENDING));
        let status_cb = Arc::clone(&status);
        readback_buf
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |res| {
                let state = if res.is_ok() { MAP_OK } else { MAP_ERR };
                status_cb.store(state, Ordering::Release);
            });
        while status.load(Ordering::Acquire) == MAP_PENDING {
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
        }
        if status.load(Ordering::Acquire) != MAP_OK {
            return Err(IngestError::ReadbackMapFailed);
        }

        let mapped = readback_buf
            .slice(..)
            .get_mapped_range()
            .map_err(IngestError::BufferMap)?;
        let mut pixels = Vec::with_capacity((width * height) as usize);
        for y in 0..height as usize {
            let row_start = y * padded_row_bytes as usize;
            for x in 0..width as usize {
                let px = row_start + x * 4;
                pixels.push([mapped[px], mapped[px + 1], mapped[px + 2], mapped[px + 3]]);
            }
        }
        drop(mapped);
        readback_buf.unmap();
        Ok(pixels)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use greencam_core::frame::{FrameFormat, FrameLayout, FrameSeq, YuvColorSpace};

    #[test]
    fn encode_latest_into_shares_caller_encoder_and_unpacks_latest_frame() {
        let ctx = GpuContext::new_headless().expect("headless wgpu context");
        let mut pipeline = IngestPipeline::new(&ctx, 4, 4, 64).expect("IngestPipeline::new");
        let mut writer = pipeline.writer();

        let layout = FrameLayout {
            width: 4,
            height: 4,
            stride_bytes: 16,
            format: FrameFormat::Rgba8Unorm,
        };
        let mut src = [0u8; 64];
        for (i, px) in src.chunks_mut(4).enumerate() {
            px.copy_from_slice(&[i as u8, 255 - i as u8, (i * 7) as u8, 128]);
        }
        writer
            .try_fill_writable(|dst| {
                dst[..64].copy_from_slice(&src);
                Ok(Some((
                    CapturedMeta {
                        seq: FrameSeq(1),
                        pts_ns: 0,
                        layout,
                        color: YuvColorSpace::default(),
                    },
                    UnpackInputFormat::Rgba8Unorm,
                    64,
                )))
            })
            .expect("fill")
            .expect("published");

        // One caller-owned encoder, exactly like the M2 single-submitter frame loop.
        let mut encoder = ctx
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("test-shared-ingest-encoder"),
            });
        let meta = pipeline
            .encode_latest_into(&ctx, &mut encoder)
            .expect("encode_latest_into")
            .expect("ingested frame");
        assert_eq!(meta.seq, FrameSeq(1));

        // The caller owns finish + submit, then (as in M1) submits before the next ingest call.
        ctx.queue().submit([encoder.finish()]);
        let _ = ctx.device().poll(wgpu::PollType::wait_indefinitely());

        // No frames pending: the second call must observe Ok(None) without touching buffers.
        let mut encoder2 = ctx
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("test-shared-ingest-encoder-2"),
            });
        assert!(
            pipeline
                .encode_latest_into(&ctx, &mut encoder2)
                .expect("empty encode")
                .is_none(),
            "no stale frames may remain pending"
        );
        ctx.queue().submit([encoder2.finish()]);

        let pixels = pipeline
            .readback_camera_base_rgba8(&ctx)
            .expect("readback camera_base");
        let expected: Vec<[u8; 4]> = src
            .as_chunks::<4>()
            .0
            .iter()
            .map(|px| [px[0], px[1], px[2], px[3]])
            .collect();
        assert_eq!(pixels, expected);
    }
}
