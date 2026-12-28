//! OS-blind seqlock shared-memory ring contract for the Windows virtual camera.
//!
//! Shared verbatim between `greencam-io` (producer) and
//! `crates/greencam-io/windows-vcam` (Frame Server COM media source consumer,
//! included via `#[path = "../../src/vcam_shm.rs"]`).
//!
//! Contains zero platform `cfg`s, zero `unsafe`, and zero heap allocations on
//! hot paths.

use std::mem::{align_of, offset_of, size_of};
use std::sync::atomic::fence;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// Fixed CLSID string of GreenCam's COM virtual camera media source.
pub const GREENCAM_VCAM_CLSID_STR: &str = "{7E3F6B4A-9C21-4D88-B5A2-3F1D6E9C4B20}";

/// Fixed CLSID fields `(data1, data2, data3, data4)` matching [`GREENCAM_VCAM_CLSID_STR`].
pub const GREENCAM_VCAM_CLSID_PARTS: (u32, u16, u16, [u8; 8]) = (
    0x7E3F_6B4A_u32,
    0x9C21_u16,
    0x4D88_u16,
    [0xB5_u8, 0xA2, 0x3F, 0x1D, 0x6E, 0x9C, 0x4B, 0x20],
);

/// User-visible virtual camera name.
pub const GREENCAM_VCAM_FRIENDLY_NAME: &str = "GreenCam";

/// Named shared-memory object holding [`VcamShmLayout`].
pub const VCAM_SHM_NAME: &str = "Global\\GreenCamVCam_v1";

/// Named control page object holding [`VcamCtrlPage`].
pub const VCAM_CTRL_NAME: &str = "Global\\GreenCamVCamCtrl_v1";

/// Number of frame slots in the seqlock ring.
pub const VCAM_RING_SLOTS: usize = 3;

/// Maximum NV12 frame width supported by a ring slot.
pub const VCAM_MAX_WIDTH: u32 = 1920;

/// Maximum NV12 frame height supported by a ring slot.
pub const VCAM_MAX_HEIGHT: u32 = 1080;

/// Fixed NV12 payload byte capacity per ring slot (`1920 * 1080 * 3 / 2`).
pub const VCAM_SLOT_BYTES: usize = 1920 * 1080 * 3 / 2;

/// Number of `AtomicU64` words spanning [`VCAM_SLOT_BYTES`].
pub const VCAM_SLOT_WORDS: usize = VCAM_SLOT_BYTES / 8;

/// Producer heartbeat staleness threshold in milliseconds.
pub const VCAM_STALE_MS: u64 = 250;

/// Magic identifier for [`VcamRingHeader`] (`"GCVM"`).
pub const VCAM_SHM_MAGIC: u32 = 0x4743_564D;

/// Magic identifier for [`VcamCtrlPage`] (`"GCVC"`).
pub const VCAM_CTRL_MAGIC: u32 = 0x4743_5643;

/// Shared-memory wire format version.
pub const VCAM_SHM_VERSION: u32 = 1;

/// Neutral dark-slate NV12 luma byte for placeholder frames.
const PLACEHOLDER_Y: u8 = 0x24;

/// Neutral NV12 chroma byte (U/V = 128) for placeholder frames.
const PLACEHOLDER_UV: u8 = 0x80;

/// Separate consumer-status control page (read-only to producer, writable by
/// Frame Server consumer).
#[repr(C, align(64))]
pub struct VcamCtrlPage {
    pub magic: u32,
    pub version: u32,
    pub consumer_attached: AtomicU32,
    pub reserved: [u32; 13],
}

impl VcamCtrlPage {
    /// Returns a zero-initialized control page.
    pub const fn zeroed() -> Self {
        Self {
            magic: 0,
            version: 0,
            consumer_attached: AtomicU32::new(0),
            reserved: [0; 13],
        }
    }
}

/// Cache-line-aligned header at the start of [`VcamShmLayout`].
#[repr(C, align(64))]
pub struct VcamRingHeader {
    pub magic: AtomicU32,
    pub version: AtomicU32,
    pub generation: AtomicU32,
    pub _pad0: u32,
    pub producer_heartbeat_qpc: AtomicU64,
    pub qpc_freq: AtomicU64,
    pub width: AtomicU32,
    pub height: AtomicU32,
    pub stride_bytes: AtomicU32,
    pub fps: AtomicU32,
    pub color_flags: AtomicU32,
    pub _pad1: [u32; 3],
}

impl VcamRingHeader {
    /// Returns a zero-initialized ring header.
    pub const fn zeroed() -> Self {
        Self {
            magic: AtomicU32::new(0),
            version: AtomicU32::new(0),
            generation: AtomicU32::new(0),
            _pad0: 0,
            producer_heartbeat_qpc: AtomicU64::new(0),
            qpc_freq: AtomicU64::new(0),
            width: AtomicU32::new(0),
            height: AtomicU32::new(0),
            stride_bytes: AtomicU32::new(0),
            fps: AtomicU32::new(0),
            color_flags: AtomicU32::new(0),
            _pad1: [0; 3],
        }
    }
}

/// Single seqlock-protected NV12 frame slot.
///
/// `data` is stored as `[AtomicU64; VCAM_SLOT_WORDS]` (identical `#[repr(C)]`
/// size and offset `64` as `[u8; VCAM_SLOT_BYTES]`) so producer writes and
/// consumer reads through `&self` stay 100% `unsafe`-free and race-free under
/// the Rust memory model.
#[repr(C, align(64))]
pub struct VcamSlot {
    /// Per-slot seqlock counter: `0` = unused, odd = writing, even = published.
    pub seq: AtomicU64,
    pub pts_ns: AtomicU64,
    pub width: AtomicU32,
    pub height: AtomicU32,
    pub stride_bytes: AtomicU32,
    pub payload_len: AtomicU32,
    pub _pad: [u32; 8],
    pub data: [AtomicU64; VCAM_SLOT_WORDS],
}

/// Complete shared-memory frame ring mapped between producer and consumer.
#[repr(C)]
pub struct VcamShmLayout {
    pub header: VcamRingHeader,
    pub slots: [VcamSlot; VCAM_RING_SLOTS],
}

const _: () = assert!(VCAM_SLOT_BYTES == 3_110_400);
const _: () = assert!(VCAM_SLOT_BYTES.is_multiple_of(8));
const _: () = assert!(size_of::<VcamCtrlPage>() == 64);
const _: () = assert!(align_of::<VcamCtrlPage>() == 64);
const _: () = assert!(offset_of!(VcamCtrlPage, consumer_attached) == 8);
const _: () = assert!(size_of::<VcamRingHeader>() == 64);
const _: () = assert!(align_of::<VcamRingHeader>() == 64);
const _: () = assert!(offset_of!(VcamRingHeader, producer_heartbeat_qpc) == 16);
const _: () = assert!(offset_of!(VcamRingHeader, qpc_freq) == 24);
const _: () = assert!(size_of::<VcamSlot>() == 64 + VCAM_SLOT_BYTES);
const _: () = assert!(align_of::<VcamSlot>() == 64);
const _: () = assert!(offset_of!(VcamSlot, data) == 64);
const _: () = assert!(
    size_of::<VcamShmLayout>()
        == size_of::<VcamRingHeader>() + VCAM_RING_SLOTS * size_of::<VcamSlot>()
);
const _: () = assert!(align_of::<VcamShmLayout>() == 64);
const _: () = assert!(offset_of!(VcamShmLayout, slots) == 64);

/// Outcome of reading the newest stable frame from [`VcamShmLayout`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReadFrameResult {
    /// Successfully copied a complete, tear-free frame into `dst`.
    Frame {
        pts_ns: u64,
        width: u32,
        height: u32,
        stride_bytes: u32,
        payload_len: usize,
        seq: u64,
    },
    /// Producer heartbeat is missing or older than [`VCAM_STALE_MS`].
    Stale,
    /// Ring is uninitialized, has no published even slot, or every candidate
    /// slot tore during the copy attempt.
    Empty,
}

impl VcamShmLayout {
    /// Initializes ring header metadata and bumps `generation`.
    pub fn init_header(
        &self,
        width: u32,
        height: u32,
        stride_bytes: u32,
        fps: u32,
        color_flags: u32,
        qpc_freq: u64,
    ) {
        self.header.magic.store(VCAM_SHM_MAGIC, Ordering::Release);
        self.header
            .version
            .store(VCAM_SHM_VERSION, Ordering::Release);
        self.header.width.store(width, Ordering::Release);
        self.header.height.store(height, Ordering::Release);
        self.header
            .stride_bytes
            .store(stride_bytes, Ordering::Release);
        self.header.fps.store(fps, Ordering::Release);
        self.header
            .color_flags
            .store(color_flags, Ordering::Release);
        self.header.qpc_freq.store(qpc_freq, Ordering::Release);
        self.header.generation.fetch_add(1, Ordering::AcqRel);
    }

    /// Returns `true` when no valid heartbeat exists or elapsed QPC ticks
    /// strictly exceed `stale_ms`.
    pub fn is_producer_stale(&self, now_qpc: u64, stale_ms: u64) -> bool {
        let freq = self.header.qpc_freq.load(Ordering::Acquire);
        let last = self.header.producer_heartbeat_qpc.load(Ordering::Acquire);
        if freq == 0 || last == 0 {
            return true;
        }
        let elapsed = now_qpc.saturating_sub(last);
        let threshold = (freq as u128).saturating_mul(stale_ms as u128) / 1000;
        (elapsed as u128) > threshold
    }

    /// Publishes an NV12 frame into a slot not holding the highest even `seq`.
    ///
    /// Returns `false` (leaving the ring and heartbeat untouched) when the
    /// dimensions, stride, or source buffer length are invalid or exceed slot
    /// capacity.
    #[allow(clippy::too_many_arguments)]
    pub fn publish_nv12(
        &self,
        src_nv12: &[u8],
        width: u32,
        height: u32,
        stride_bytes: u32,
        pts_ns: u64,
        now_qpc: u64,
        qpc_freq: u64,
    ) -> bool {
        let Some(payload_len) = nv12_payload_len(width, height, stride_bytes) else {
            return false;
        };
        if width > VCAM_MAX_WIDTH
            || height > VCAM_MAX_HEIGHT
            || payload_len > VCAM_SLOT_BYTES
            || src_nv12.len() < payload_len
        {
            return false;
        }

        // Find the current highest even published slot so we never overwrite it,
        // and track the oldest slot among the remaining slots.
        let mut best_even_seq: u64 = 0;
        let mut best_even_idx: Option<usize> = None;
        let mut max_seq_seen: u64 = 0;
        let mut slot_seqs = [0u64; VCAM_RING_SLOTS];

        for (idx, slot) in self.slots.iter().enumerate() {
            let seq = slot.seq.load(Ordering::Acquire);
            slot_seqs[idx] = seq;
            if seq > max_seq_seen {
                max_seq_seen = seq;
            }
            if seq > 0 && (seq & 1) == 0 && seq > best_even_seq {
                best_even_seq = seq;
                best_even_idx = Some(idx);
            }
        }

        let mut target_idx = 0usize;
        let mut target_seq = u64::MAX;
        for (idx, &seq) in slot_seqs.iter().enumerate() {
            if best_even_idx == Some(idx) {
                continue;
            }
            if seq < target_seq {
                target_seq = seq;
                target_idx = idx;
            }
        }

        let (writing_seq, published_seq) = if max_seq_seen >= u64::MAX - 3 {
            (1, 2)
        } else {
            let base = (max_seq_seen + 1) & !1;
            (base + 1, base + 2)
        };

        let slot = &self.slots[target_idx];
        // Mark slot as odd (writing) before updating metadata and payload.
        slot.seq.store(writing_seq, Ordering::SeqCst);

        store_bytes_to_words(&slot.data, &src_nv12[..payload_len]);
        slot.pts_ns.store(pts_ns, Ordering::Relaxed);
        slot.width.store(width, Ordering::Relaxed);
        slot.height.store(height, Ordering::Relaxed);
        slot.stride_bytes.store(stride_bytes, Ordering::Relaxed);
        slot.payload_len
            .store(payload_len as u32, Ordering::Relaxed);

        // Ensure all metadata and payload writes become visible before the
        // matching even sequence number is published.
        fence(Ordering::Release);
        slot.seq.store(published_seq, Ordering::Release);

        self.header.qpc_freq.store(qpc_freq, Ordering::Release);
        self.header
            .producer_heartbeat_qpc
            .store(now_qpc, Ordering::Release);
        true
    }

    /// Reads the newest stable NV12 frame into `dst` without writing to shared
    /// memory. Retries older even slots if the newest slot tears mid-copy.
    pub fn read_latest_nv12(&self, dst: &mut [u8], now_qpc: u64) -> ReadFrameResult {
        if self.header.magic.load(Ordering::Acquire) != VCAM_SHM_MAGIC
            || self.header.version.load(Ordering::Acquire) != VCAM_SHM_VERSION
        {
            return ReadFrameResult::Empty;
        }
        if self.is_producer_stale(now_qpc, VCAM_STALE_MS) {
            return ReadFrameResult::Stale;
        }

        // Collect even published slots sorted by descending `seq`.
        let mut candidates = [(0usize, 0u64); VCAM_RING_SLOTS];
        let mut count = 0usize;
        for (idx, slot) in self.slots.iter().enumerate() {
            let seq = slot.seq.load(Ordering::Acquire);
            if seq > 0 && (seq & 1) == 0 {
                candidates[count] = (idx, seq);
                count += 1;
            }
        }
        if count == 0 {
            return ReadFrameResult::Empty;
        }
        candidates[..count].sort_unstable_by_key(|a| std::cmp::Reverse(a.1));

        for &(idx, _) in &candidates[..count] {
            let slot = &self.slots[idx];
            let seq1 = slot.seq.load(Ordering::Acquire);
            if seq1 == 0 || (seq1 & 1) != 0 {
                continue;
            }

            let pts_ns = slot.pts_ns.load(Ordering::Relaxed);
            let width = slot.width.load(Ordering::Relaxed);
            let height = slot.height.load(Ordering::Relaxed);
            let stride_bytes = slot.stride_bytes.load(Ordering::Relaxed);
            let payload_len = slot.payload_len.load(Ordering::Relaxed) as usize;

            if payload_len == 0 || payload_len > VCAM_SLOT_BYTES || payload_len > dst.len() {
                fence(Ordering::Acquire);
                let seq2 = slot.seq.load(Ordering::Acquire);
                if seq1 == seq2 {
                    return ReadFrameResult::Empty;
                }
                continue;
            }

            load_words_to_bytes(&slot.data, &mut dst[..payload_len]);
            fence(Ordering::Acquire);
            let seq2 = slot.seq.load(Ordering::Acquire);
            if seq1 == seq2 {
                return ReadFrameResult::Frame {
                    pts_ns,
                    width,
                    height,
                    stride_bytes,
                    payload_len,
                    seq: seq1,
                };
            }
        }

        ReadFrameResult::Empty
    }
}

/// Fills `dst` with a neutral dark-slate NV12 placeholder (`Y = 0x24`,
/// `UV = 0x80`). Truncates safely if `dst` is smaller than the full frame.
pub fn fill_placeholder_nv12(dst: &mut [u8], width: u32, height: u32, stride_bytes: u32) {
    let Some(total) = nv12_payload_len(width, height, stride_bytes) else {
        return;
    };
    let y_bytes = (stride_bytes as usize) * (height as usize);
    let fill_len = dst.len().min(total);
    let y_end = fill_len.min(y_bytes);
    dst[..y_end].fill(PLACEHOLDER_Y);
    if fill_len > y_bytes {
        dst[y_bytes..fill_len].fill(PLACEHOLDER_UV);
    }
}

fn nv12_payload_len(width: u32, height: u32, stride_bytes: u32) -> Option<usize> {
    if width == 0 || height == 0 || stride_bytes < width {
        return None;
    }
    let stride = stride_bytes as usize;
    let y_bytes = stride.checked_mul(height as usize)?;
    let uv_rows = (height as usize).div_ceil(2);
    let uv_bytes = stride.checked_mul(uv_rows)?;
    y_bytes.checked_add(uv_bytes)
}

fn store_bytes_to_words(dst: &[AtomicU64; VCAM_SLOT_WORDS], src: &[u8]) {
    let full_words = src.len() / 8;
    let (chunks, tail) = src.split_at(full_words * 8);
    for (word, chunk) in dst[..full_words]
        .iter()
        .zip(chunks.as_chunks::<8>().0.iter())
    {
        word.store(u64::from_ne_bytes(*chunk), Ordering::Relaxed);
    }
    if !tail.is_empty() {
        let mut buf = [0u8; 8];
        buf[..tail.len()].copy_from_slice(tail);
        dst[full_words].store(u64::from_ne_bytes(buf), Ordering::Relaxed);
    }
}

fn load_words_to_bytes(src: &[AtomicU64; VCAM_SLOT_WORDS], dst: &mut [u8]) {
    let full_words = dst.len() / 8;
    let (chunks, tail) = dst.split_at_mut(full_words * 8);
    for (word, chunk) in src[..full_words]
        .iter()
        .zip(chunks.as_chunks_mut::<8>().0.iter_mut())
    {
        chunk.copy_from_slice(&word.load(Ordering::Relaxed).to_ne_bytes());
    }
    if !tail.is_empty() {
        let bytes = src[full_words].load(Ordering::Relaxed).to_ne_bytes();
        tail.copy_from_slice(&bytes[..tail.len()]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs `f` on a fresh zeroed [`VcamShmLayout`] allocated on a thread with
    /// enough stack for debug builds on Windows, keeping this module 100%
    /// `unsafe`-free.
    fn with_zeroed_layout<F: FnOnce(&VcamShmLayout) + Send>(f: F) {
        std::thread::scope(|scope| {
            let handle = std::thread::Builder::new()
                .name("vcam-shm-test".to_owned())
                .stack_size(64 * 1024 * 1024)
                .spawn_scoped(scope, || {
                    let make_slot = || VcamSlot {
                        seq: AtomicU64::new(0),
                        pts_ns: AtomicU64::new(0),
                        width: AtomicU32::new(0),
                        height: AtomicU32::new(0),
                        stride_bytes: AtomicU32::new(0),
                        payload_len: AtomicU32::new(0),
                        _pad: [0; 8],
                        data: [const { AtomicU64::new(0) }; VCAM_SLOT_WORDS],
                    };
                    let layout = Box::new(VcamShmLayout {
                        header: VcamRingHeader::zeroed(),
                        slots: [make_slot(), make_slot(), make_slot()],
                    });
                    f(&layout);
                })
                .expect("spawn vcam shm test thread");
            handle.join().expect("vcam shm test thread panicked");
        });
    }

    #[test]
    fn layout_sizes_and_alignments() {
        assert_eq!(size_of::<VcamCtrlPage>(), 64);
        assert_eq!(align_of::<VcamCtrlPage>(), 64);
        assert_eq!(size_of::<VcamRingHeader>(), 64);
        assert_eq!(align_of::<VcamRingHeader>(), 64);
        assert_eq!(size_of::<VcamSlot>(), 64 + VCAM_SLOT_BYTES);
        assert_eq!(align_of::<VcamSlot>(), 64);
        assert_eq!(offset_of!(VcamSlot, data), 64);
        assert_eq!(VCAM_SLOT_BYTES, 3_110_400);
        let ctrl = VcamCtrlPage::zeroed();
        assert_eq!(ctrl.magic, 0);
        assert_eq!(ctrl.consumer_attached.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn publish_and_read_round_trip() {
        with_zeroed_layout(|shm| {
            let freq = 10_000_000_u64;
            let t0 = 1_000_000_u64;
            let mut dst = vec![0_u8; 64];

            // Uninitialized ring reports Empty.
            assert_eq!(shm.read_latest_nv12(&mut dst, t0), ReadFrameResult::Empty);

            shm.init_header(8, 4, 8, 30, 1, freq);
            assert_eq!(shm.header.magic.load(Ordering::Acquire), VCAM_SHM_MAGIC);
            assert_eq!(shm.header.version.load(Ordering::Acquire), VCAM_SHM_VERSION);
            assert_eq!(shm.header.generation.load(Ordering::Acquire), 1);
            assert_eq!(shm.read_latest_nv12(&mut dst, t0), ReadFrameResult::Stale);

            // 8x4 NV12 = 48 bytes (exact multiple of 8).
            let frame1: Vec<u8> = (0_u8..48).collect();
            assert!(shm.publish_nv12(&frame1, 8, 4, 8, 123_456, t0, freq));
            assert_eq!(
                shm.read_latest_nv12(&mut dst, t0 + 10_000),
                ReadFrameResult::Frame {
                    pts_ns: 123_456,
                    width: 8,
                    height: 4,
                    stride_bytes: 8,
                    payload_len: 48,
                    seq: 2,
                }
            );
            assert_eq!(&dst[..48], &frame1[..]);

            // 2x2 NV12 = 6 bytes (tests partial tail word < 8 bytes).
            let frame2 = [0x11_u8, 0x22, 0x33, 0x44, 0x80, 0x81];
            dst.fill(0xAA);
            assert!(shm.publish_nv12(&frame2, 2, 2, 2, 999_000, t0 + 20_000, freq));
            assert_eq!(
                shm.read_latest_nv12(&mut dst, t0 + 30_000),
                ReadFrameResult::Frame {
                    pts_ns: 999_000,
                    width: 2,
                    height: 2,
                    stride_bytes: 2,
                    payload_len: 6,
                    seq: 4,
                }
            );
            assert_eq!(&dst[..6], &frame2);
            assert_eq!(dst[6], 0xAA);
        });
    }

    #[test]
    fn odd_seq_tear_reads_previous_stable_slot() {
        with_zeroed_layout(|shm| {
            let freq = 10_000_000_u64;
            let t0 = 5_000_000_u64;
            shm.init_header(4, 4, 4, 30, 0, freq);

            let frame_a = [0x21_u8; 24];
            let frame_b = [0x7E_u8; 24];
            assert!(shm.publish_nv12(&frame_a, 4, 4, 4, 100, t0, freq));
            assert!(shm.publish_nv12(&frame_b, 4, 4, 4, 200, t0 + 1_000, freq));

            // Identify the newest even slot (seq == 4) and force it odd to
            // simulate a concurrent producer mid-write.
            let latest_idx = shm
                .slots
                .iter()
                .position(|s| s.seq.load(Ordering::Acquire) == 4)
                .expect("slot with seq 4");
            shm.slots[latest_idx].seq.store(5, Ordering::Release);

            let mut dst = [0_u8; 24];
            assert_eq!(
                shm.read_latest_nv12(&mut dst, t0 + 2_000),
                ReadFrameResult::Frame {
                    pts_ns: 100,
                    width: 4,
                    height: 4,
                    stride_bytes: 4,
                    payload_len: 24,
                    seq: 2,
                }
            );
            assert_eq!(dst, frame_a);
        });
    }

    #[test]
    fn stale_qpc_heartbeat_returns_stale() {
        with_zeroed_layout(|shm| {
            let freq = 10_000_000_u64; // 10 MHz
            let t0 = 100_000_000_u64;
            let ticks_250ms = 2_500_000_u64;
            shm.init_header(4, 4, 4, 30, 0, freq);

            let frame = [0x33_u8; 24];
            assert!(shm.publish_nv12(&frame, 4, 4, 4, 55, t0, freq));

            let mut dst = [0_u8; 24];
            assert!(!shm.is_producer_stale(t0 + ticks_250ms, VCAM_STALE_MS));
            assert!(matches!(
                shm.read_latest_nv12(&mut dst, t0 + ticks_250ms),
                ReadFrameResult::Frame { .. }
            ));

            assert!(shm.is_producer_stale(t0 + ticks_250ms + 1, VCAM_STALE_MS));
            assert_eq!(
                shm.read_latest_nv12(&mut dst, t0 + ticks_250ms + 1),
                ReadFrameResult::Stale
            );
        });
    }

    #[test]
    fn oversized_and_truncated_frames_rejected() {
        with_zeroed_layout(|shm| {
            let freq = 10_000_000_u64;
            let t0 = 1_000_u64;
            shm.init_header(1920, 1080, 1920, 30, 0, freq);

            let small = [0_u8; 64];
            assert!(!shm.publish_nv12(&small, 0, 4, 4, 1, t0, freq));
            assert!(!shm.publish_nv12(&small, 4, 0, 4, 1, t0, freq));
            assert!(!shm.publish_nv12(&small, 8, 4, 4, 1, t0, freq));
            assert!(!shm.publish_nv12(&small, VCAM_MAX_WIDTH + 1, 1080, 2000, 1, t0, freq));
            assert!(!shm.publish_nv12(&small, 1920, VCAM_MAX_HEIGHT + 1, 1920, 1, t0, freq));
            // Oversized stride overflows VCAM_SLOT_BYTES.
            assert!(!shm.publish_nv12(&small, 1920, 1080, 1928, 1, t0, freq));
            // Truncated buffer for valid 4x4 NV12 (needs 24 bytes).
            assert!(!shm.publish_nv12(&small[..23], 4, 4, 4, 1, t0, freq));

            let mut dst = [0_u8; 64];
            assert_eq!(shm.read_latest_nv12(&mut dst, t0), ReadFrameResult::Stale);
        });
    }

    #[test]
    fn fill_placeholder_nv12_sets_dark_slate_planes() {
        let mut buf = [0_u8; 48]; // 8x4 NV12: 32 Y bytes + 16 UV bytes
        fill_placeholder_nv12(&mut buf, 8, 4, 8);
        assert!(buf[..32].iter().all(|&b| b == PLACEHOLDER_Y));
        assert!(buf[32..].iter().all(|&b| b == PLACEHOLDER_UV));

        // Short destination truncates cleanly without panicking.
        let mut short = [0_u8; 36];
        fill_placeholder_nv12(&mut short, 8, 4, 8);
        assert!(short[..32].iter().all(|&b| b == PLACEHOLDER_Y));
        assert!(short[32..].iter().all(|&b| b == PLACEHOLDER_UV));
    }
}
