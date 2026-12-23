//! 4-slot `MAP_READ` output readback ring + Output-thread reader (spec §5.2,
//! AM-15, AM-26, AM-29).
//!
//! The Render-Thread owner holds ONE GPU-only `STORAGE | COPY_SRC` scratch plus
//! 4 `MAP_READ | COPY_DST` slots paired with the core [`SinkMailbox`] and a
//! render-private `ReadbackSlotPhase`. No `BufferView` survives
//! `queue.submit()` / `device.poll()`: [`OutputReadbackReader::try_consume`]
//! maps a scoped view, drops it before `SinkMailbox::release()`, and touches
//! zero `Device`/`Queue`/`map_async`/`unmap` — `unmap()` is Render-Thread
//! exclusive. On `GpuDeviceLost` the ring is dropped (never `buffer.destroy()`);
//! a stale reader maps gracefully to `None` instead of panicking.
//!
//! Zero allocation in the frame loop: every buffer, pipeline, bind group, and
//! map signal is created at `configure` / device rebuild; the steady-state path
//! only writes atomics, encodes pre-built passes, and polls strictly. The pack
//! pass cache is keyed by composited source texture identity and rebuilt only
//! when the identity changes (config switch / device rebuild), never per
//! frame — the ping-pong targets and `camera_base` are stable frame-to-frame
//! under a fixed config.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::Arc;

use greencam_core::budget::SINK_MAILBOX_SLOTS;
use greencam_core::frame::{FrameLayout, FrameSeq, YuvColorSpace};
use greencam_core::mailbox::SinkMailbox;
use greencam_core::OutputFrame;

use crate::ingest::align_copy_bytes;

use super::{PackError, PackPass, PackPipelines, PackUniforms};

const MAP_PENDING: u8 = 0;
const MAP_OK: u8 = 1;
const MAP_ERR: u8 = 2;

/// Upper bound on distinct composited source textures the ring caches pack
/// passes for: `camera_base` + two ping-pong targets (+ margin). Capacity is
/// reserved at `configure`; steady state never grows the cache.
const SOURCE_CACHE_CAPACITY: usize = 4;

/// Negotiated output layout + color space plus the two test/production knobs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RingConfig {
    /// Driver-negotiated YUV output layout (YUYV or NV12, 4-byte-aligned stride).
    pub layout: FrameLayout,
    /// Quantization matrix/range for the pack shader.
    pub color: YuvColorSpace,
    /// AM-15 test-mode row-0 frame-stamp echo; off in production.
    pub watermark: bool,
    /// Maximum simultaneously in-flight (claimed but not yet recycled) slots.
    /// Defaults to [`SINK_MAILBOX_SLOTS`] (4); the test-only stretch mode
    /// lowers it to 2 (AM-15) to prove the skip-on-full path never blocks.
    pub max_in_flight_slots: usize,
}

impl RingConfig {
    /// Production defaults: watermark off, full 4-slot depth.
    #[must_use]
    pub fn new(layout: FrameLayout, color: YuvColorSpace) -> Self {
        Self {
            layout,
            color,
            watermark: false,
            max_in_flight_slots: SINK_MAILBOX_SLOTS,
        }
    }
}

/// Render-private per-slot map lifecycle (AM-29); never shared with the reader.
#[derive(Debug, Default)]
enum ReadbackSlotPhase {
    /// Buffer unmapped; mailbox slot `Free` and claimable.
    #[default]
    Unmapped,
    /// Copy submitted into the buffer; map not yet armed.
    CopyPending,
    /// `map_async(Read)` in flight; the signal fires via `device.poll`.
    MapPending(Arc<AtomicU8>),
    /// Mapped and published into the mailbox (or displaced/pending recycle).
    Mapped,
}

/// Shared ring state: the lock-free mailbox, the immutable output layout, and
/// the 4 slot buffers with their per-slot frame metadata (atomics — no mutex,
/// no poison path; the mailbox CAS provides the ordering).
struct ReadbackShared {
    mailbox: SinkMailbox,
    /// One layout per ring; every slot carries the same layout, so the reader
    /// needs no per-slot copy.
    layout: FrameLayout,
    buffers: [wgpu::Buffer; SINK_MAILBOX_SLOTS],
    seqs: [AtomicU64; SINK_MAILBOX_SLOTS],
    pts_ns: [AtomicU64; SINK_MAILBOX_SLOTS],
    /// `false` once the owning engine detaches this ring (detach or the TDR
    /// rebuild): retained readers must surface `None` instead of consuming a
    /// pre-detach frame (finding 30). Plain atomic inside the Arc-shared
    /// struct — no mutex; the engine's detach sites are the only writers.
    active: AtomicBool,
}

/// Output-thread consumer handle: acquires the latest `Published` slot, maps a
/// scoped `BufferView`, hands it to `f`, drops the view, and releases. Touches
/// zero `Device`/`Queue`/`map_async`/`unmap`; a stale handle after device loss
/// maps gracefully to `None` (never panics on stale/mapped `BufferView`s).
#[derive(Clone)]
pub struct OutputReadbackReader {
    shared: Arc<ReadbackShared>,
}

impl OutputReadbackReader {
    /// Acquires the latest published frame if one is waiting, invokes `f` with
    /// the scoped mapped bytes, then drops the view and releases the slot.
    /// Returns `None` when no frame is published or the scoped map fails
    /// (stale/device-lost state) — never blocks, never panics.
    pub fn try_consume<T>(&self, f: impl FnOnce(&OutputFrame<'_>) -> T) -> Option<T> {
        // Detached (finding 30): the engine cleared its ring handle — surface
        // nothing, never hand out a pre-detach frame. Checked before the
        // mailbox so a retained reader cannot keep the old ring state alive.
        if !self.shared.active.load(Ordering::Acquire) {
            return None;
        }
        let slot = self.shared.mailbox.try_acquire()?;
        let view = match self.shared.buffers[slot].slice(..).get_mapped_range() {
            Ok(view) => view,
            Err(_) => {
                // Not mapped (stale/device-lost): release and surface nothing.
                self.shared.mailbox.release(slot);
                return None;
            }
        };
        let frame = OutputFrame {
            seq: FrameSeq(self.shared.seqs[slot].load(Ordering::Acquire)),
            pts_ns: self.shared.pts_ns[slot].load(Ordering::Acquire),
            layout: self.shared.layout,
            bytes: &view[..self.shared.layout.byte_len()],
        };
        let result = f(&frame);
        // The scoped view drops before the release, so the Render Thread may
        // `unmap()` the slot as soon as it drains it.
        drop(view);
        self.shared.mailbox.release(slot);
        Some(result)
    }
}

/// Render-Thread owner of the 4-slot output readback ring (spec §5.2). Created
/// only at attach / configure / device rebuild; the steady-state path never
/// creates GPU resources or allocates.
pub struct OutputReadbackRing {
    shared: Arc<ReadbackShared>,
    pipelines: PackPipelines,
    /// ONE GPU-only `STORAGE | COPY_SRC` scratch; the pack dispatch writes it,
    /// the per-frame copy streams it into the claimed `MAP_READ` slot.
    scratch: wgpu::Buffer,
    /// Pack passes keyed by composited source texture identity (bounded by
    /// [`SOURCE_CACHE_CAPACITY`], reserved at configure). Rebuilt only when a
    /// new identity appears (config switch / device rebuild), never per frame.
    source_cache: Vec<(wgpu::Texture, PackPass)>,
    phases: [ReadbackSlotPhase; SINK_MAILBOX_SLOTS],
    /// Pre-allocated map signals; `Arc::clone` per `map_async` issue (no
    /// per-map heap allocation), mirroring the ingest ring.
    map_signals: [Arc<AtomicU8>; SINK_MAILBOX_SLOTS],
    /// Render-private in-flight depth gate (AM-15 stretch mode).
    in_flight: usize,
    max_in_flight: usize,
    skipped: u64,
    layout: FrameLayout,
    color: YuvColorSpace,
    watermark: bool,
}

impl OutputReadbackRing {
    /// Creates the ring for `config`: validates the layout (YUV + 4-byte
    /// aligned stride) before any GPU resource exists, then allocates the
    /// scratch, the 4 slot buffers, the pack pipelines, and the map signals.
    /// Returns the ring plus its Output-thread reader.
    pub fn configure(
        device: &wgpu::Device,
        config: &RingConfig,
    ) -> Result<(Self, OutputReadbackReader), PackError> {
        if !config.layout.stride_is_valid() {
            return Err(PackError::UnsupportedStride);
        }
        // Validate format + stride before creating anything; the per-frame
        // uniform recompute uses the same inputs and cannot fail here.
        PackUniforms::for_format(config.layout, config.color, None)?;

        let max_in_flight = config.max_in_flight_slots.clamp(1, SINK_MAILBOX_SLOTS);
        let slot_bytes = align_copy_bytes(config.layout.byte_len());
        let scratch = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("greencam-pack-scratch"),
            size: slot_bytes as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let buffers = std::array::from_fn(|i| {
            let label = format!("greencam-output-readback-{i}");
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(&label),
                size: slot_bytes as u64,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            })
        });
        let pipelines = PackPipelines::new(device);

        let ring = Self {
            shared: Arc::new(ReadbackShared {
                mailbox: SinkMailbox::new(),
                layout: config.layout,
                buffers,
                seqs: std::array::from_fn(|_| AtomicU64::new(0)),
                pts_ns: std::array::from_fn(|_| AtomicU64::new(0)),
                active: AtomicBool::new(true),
            }),
            pipelines,
            scratch,
            source_cache: Vec::with_capacity(SOURCE_CACHE_CAPACITY),
            phases: std::array::from_fn(|_| ReadbackSlotPhase::Unmapped),
            map_signals: std::array::from_fn(|_| Arc::new(AtomicU8::new(MAP_PENDING))),
            in_flight: 0,
            max_in_flight,
            skipped: 0,
            layout: config.layout,
            color: config.color,
            watermark: config.watermark,
        };
        let reader = OutputReadbackReader {
            shared: Arc::clone(&ring.shared),
        };
        Ok((ring, reader))
    }

    /// Test-only stretch constructor (AM-15): a ring capped at
    /// `max_in_flight_slots` (e.g. 2) that skips cleanly at depth instead of
    /// blocking.
    pub fn configure_stretch(
        device: &wgpu::Device,
        layout: FrameLayout,
        color: YuvColorSpace,
        max_in_flight_slots: usize,
    ) -> Result<(Self, OutputReadbackReader), PackError> {
        Self::configure(
            device,
            &RingConfig {
                layout,
                color,
                watermark: false,
                max_in_flight_slots,
            },
        )
    }

    /// Number of frames skipped because the depth gate or mailbox was full
    /// (never blocked). Diagnostic only.
    #[must_use]
    pub fn skipped_readbacks(&self) -> u64 {
        self.skipped
    }

    /// Marks this ring detached (finding 30): every retained reader's next
    /// `try_consume` surfaces `None` immediately, so a reader that outlives
    /// the engine's handle clear can never consume a pre-detach frame or keep
    /// the old ring state alive. Idempotent; the engine stops publishing once
    /// it drops the ring, so only mailbox slots already published are affected
    /// (a stale map on a lost device fails gracefully to `None` anyway).
    pub fn deactivate(&self) {
        self.shared.active.store(false, Ordering::Release);
    }

    /// Diagnostic (off the hot path): `true` when at least one slot is mapped
    /// and published into the mailbox — a retained reader could consume it.
    /// The detach-invalidation test uses it to prove the mailbox actually
    /// held a frame when detach ran.
    #[must_use]
    pub fn has_published_frame(&self) -> bool {
        self.phases
            .iter()
            .any(|phase| matches!(phase, ReadbackSlotPhase::Mapped))
    }

    /// Drops every cached pack pass (finding 28): call when the composited
    /// sources are replaced (capture reconfigure rebuilds `camera_base`; an
    /// `output_preset` change recreates the ping-pong targets) so obsolete
    /// GPU textures are released instead of retained. The next render
    /// repopulates the cache from the fresh sources. Off the hot path.
    pub fn invalidate_sources(&mut self) {
        self.source_cache.clear();
    }

    /// Pre-builds the pack pass for `src` off the steady-state path
    /// (finding 28): call with a fresh source right after a replacement so
    /// the next render binds a cached pass instead of constructing one
    /// inside `encode_pack_and_copy`. Idempotent per texture identity.
    pub fn prebuild_source(&mut self, device: &wgpu::Device, src: &wgpu::Texture) {
        self.record_source_bounded(device, src);
    }

    /// Lookup-or-insert under the hard bound (finding 28): returns the cache
    /// index for `src`, building its pack pass on a miss and FIFO-evicting
    /// the oldest entry at [`SOURCE_CACHE_CAPACITY`] — replaced sources can
    /// never accumulate past the bound even if an invalidation was missed.
    /// Cold path only: steady state always hits an existing identity.
    fn record_source_bounded(&mut self, device: &wgpu::Device, src: &wgpu::Texture) -> usize {
        if let Some(idx) = self.source_cache.iter().position(|(tex, _)| tex == src) {
            return idx;
        }
        if self.source_cache.len() >= SOURCE_CACHE_CAPACITY {
            self.source_cache.remove(0);
        }
        self.source_cache.push((
            src.clone(),
            PackPass::new(device, &self.pipelines, src, &self.scratch),
        ));
        self.source_cache.len() - 1
    }

    /// Diagnostic (off the hot path): number of cached pack passes — hard-
    /// bounded by [`SOURCE_CACHE_CAPACITY`].
    #[must_use]
    pub fn cached_source_count(&self) -> usize {
        self.source_cache.len()
    }

    /// Cold-path stall triage summary (never called in the render loop):
    /// per-slot phases, in-flight depth, skip count, and an `environmental`
    /// classification. `true` means the signature of environmental map-
    /// completion latency — a lone `MapPending` slot with a clean mailbox
    /// (`skipped == 0`) — i.e. a RADV completion tail outside the ring's
    /// control; `false` means mailbox saturation or multiple stuck slots (a
    /// genuine ring fault).
    #[must_use]
    pub fn stall_dump(&self) -> (String, bool) {
        let mut map_pending = 0usize;
        let phases: Vec<&str> = self
            .phases
            .iter()
            .map(|p| match p {
                ReadbackSlotPhase::Unmapped => "Unmapped",
                ReadbackSlotPhase::CopyPending => "CopyPending",
                ReadbackSlotPhase::MapPending(_) => {
                    map_pending += 1;
                    "MapPending"
                }
                ReadbackSlotPhase::Mapped => "Mapped",
            })
            .collect();
        let environmental = self.skipped == 0 && map_pending == 1 && self.in_flight <= 2;
        (
            format!(
                "phases={} in_flight={} skipped={} max_in_flight={}",
                phases.join(","),
                self.in_flight,
                self.skipped,
                self.max_in_flight
            ),
            environmental,
        )
    }

    /// Claims a `Free` slot (depth-gated), records the frame metadata, and
    /// encodes the pack dispatch + scratch→slot copy into the caller's single
    /// `CommandEncoder`. Never submits, never allocates in steady state.
    /// Returns the claimed slot index, or `None` when the ring skips cleanly
    /// (depth gate or mailbox full) — the frame is dropped, never blocked.
    pub fn encode_pack_and_copy(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        src: &wgpu::Texture,
        seq: FrameSeq,
        pts_ns: u64,
    ) -> Option<usize> {
        self.encode_pack_and_copy_mirrored(device, queue, encoder, src, seq, pts_ns, false)
    }

    /// Same as [`Self::encode_pack_and_copy`], optionally flipping the packed
    /// output horizontally (used when the compositor mirrored the source for
    /// preview-only mirroring while `mirror_output` is `false`).
    #[allow(clippy::too_many_arguments)]
    pub fn encode_pack_and_copy_mirrored(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        src: &wgpu::Texture,
        seq: FrameSeq,
        pts_ns: u64,
        mirror_x: bool,
    ) -> Option<usize> {
        if self.in_flight >= self.max_in_flight {
            self.skipped += 1;
            return None;
        }
        let watermark = self.watermark.then_some(seq);
        let Ok(uniforms) = PackUniforms::for_format(self.layout, self.color, watermark) else {
            // Unreachable after a successful `configure` (same layout/color).
            self.skipped += 1;
            return None;
        };
        let uniforms = uniforms.with_mirror_x(mirror_x);
        let Some(slot) = self.shared.mailbox.claim_free() else {
            self.skipped += 1;
            return None;
        };

        self.in_flight += 1;
        self.shared.seqs[slot].store(seq.raw(), Ordering::Release);
        self.shared.pts_ns[slot].store(pts_ns, Ordering::Release);

        // Bind the pack pass to the current composited source; cache by texture
        // identity so the ping-pong targets and `camera_base` each bind once
        // and steady state never rebuilds a pass.
        let idx = self.record_source_bounded(device, src);
        let (_, pack) = &self.source_cache[idx];
        pack.encode(queue, encoder, &self.pipelines, self.layout, &uniforms);

        let aligned = align_copy_bytes(self.layout.byte_len());
        if aligned > 0 {
            encoder.copy_buffer_to_buffer(
                &self.scratch,
                0,
                &self.shared.buffers[slot],
                0,
                aligned as u64,
            );
        }
        Some(slot)
    }

    /// Marks the claimed slot's copy as submitted (`CopyPending`); call exactly
    /// once after the caller's `queue.submit()` so the next pump arms the map.
    pub fn mark_copy_submitted(&mut self, slot: usize) {
        assert!(
            slot < SINK_MAILBOX_SLOTS,
            "readback slot out of range: {slot}"
        );
        self.phases[slot] = ReadbackSlotPhase::CopyPending;
    }

    /// Render-Thread pump (spec §5.2): recycles reader-released slots
    /// (`Released -> Free`, `unmap`), arms `map_async(Read)` for `CopyPending`
    /// slots, polls strictly (`PollType::Poll`), and publishes completed maps
    /// latest-frame-wins — a displaced `Published` slot is `unmap`ed
    /// immediately (it was never reader-acquired). Never blocks, never
    /// allocates; `unmap()` stays Render-Thread exclusive.
    pub fn poll_and_publish(&mut self, device: &wgpu::Device) {
        // 1 — recycle slots the reader released.
        while let Some(slot) = self.shared.mailbox.drain_released() {
            self.recycle(slot);
        }

        // 2 — arm the read map for submitted copies (one signal issue each).
        for slot in 0..SINK_MAILBOX_SLOTS {
            if matches!(self.phases[slot], ReadbackSlotPhase::CopyPending) {
                let signal = Arc::clone(&self.map_signals[slot]);
                signal.store(MAP_PENDING, Ordering::Release);
                let signal_cb = Arc::clone(&signal);
                self.shared.buffers[slot]
                    .slice(..)
                    .map_async(wgpu::MapMode::Read, move |res| {
                        let status = if res.is_ok() { MAP_OK } else { MAP_ERR };
                        signal_cb.store(status, Ordering::Release);
                    });
                self.phases[slot] = ReadbackSlotPhase::MapPending(signal);
            }
        }

        let _ = device.poll(wgpu::PollType::Poll);

        // 3 — promote completed maps and publish.
        for slot in 0..SINK_MAILBOX_SLOTS {
            let status = match &self.phases[slot] {
                ReadbackSlotPhase::MapPending(signal) => signal.load(Ordering::Acquire),
                ReadbackSlotPhase::Unmapped
                | ReadbackSlotPhase::CopyPending
                | ReadbackSlotPhase::Mapped => continue,
            };
            match status {
                MAP_PENDING => {}
                MAP_ERR => {
                    // Map failure is device-loss territory: publish anyway so
                    // the mailbox stays consistent; the reader's graceful
                    // `None` path recycles the slot without exposing bytes.
                    self.phases[slot] = ReadbackSlotPhase::Unmapped;
                    if let Some(displaced) = self.shared.mailbox.publish(slot) {
                        self.recycle(displaced);
                    }
                }
                _ => {
                    self.phases[slot] = ReadbackSlotPhase::Mapped;
                    if let Some(displaced) = self.shared.mailbox.publish(slot) {
                        // Latest-frame-wins: the displaced slot was Published
                        // (never acquired), so unmapping it is safe.
                        self.recycle(displaced);
                    }
                }
            }
        }
    }

    /// Drops a slot back to `Unmapped`/`Free`: `unmap`s a `Mapped` buffer
    /// (safe only once the reader dropped its view or never acquired it),
    /// then decrements the in-flight depth.
    fn recycle(&mut self, slot: usize) {
        if matches!(self.phases[slot], ReadbackSlotPhase::Mapped) {
            self.shared.buffers[slot].unmap();
        }
        self.phases[slot] = ReadbackSlotPhase::Unmapped;
        self.in_flight = self.in_flight.saturating_sub(1);
    }
}
