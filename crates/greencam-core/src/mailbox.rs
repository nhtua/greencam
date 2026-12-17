//! Lock-free slot rings and wait-free triple-buffer mailbox (`#![forbid(unsafe_code)]`).
//!
//! Because `greencam-core` is GPU-blind, slot state machines manage slot indices (`usize`)
//! packed into single `AtomicU32` words so downstream crates (`greencam-gpu`, `greencam-io`)
//! can pair them with pre-allocated buffer arrays without `unsafe` or runtime dependencies
//! (AM-13, AM-26, AM-29).

use std::sync::atomic::{AtomicU32, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};

use crate::budget::{INGEST_RING_SLOTS, MODEL_INPUT_RING_SLOTS, SINK_MAILBOX_SLOTS};

const _: () = assert!(SINK_MAILBOX_SLOTS == 4);
const _: () = assert!(INGEST_RING_SLOTS == 3);
const _: () = assert!(MODEL_INPUT_RING_SLOTS == 2);

/// Executes an atomic CAS update loop on a packed `AtomicU32` state word.
fn cas_u32<R>(word: &AtomicU32, mut transition: impl FnMut(u32) -> Option<(u32, R)>) -> Option<R> {
    let mut cur = word.load(Ordering::Acquire);
    loop {
        let (next, result) = transition(cur)?;
        match word.compare_exchange_weak(cur, next, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => return Some(result),
            Err(observed) => cur = observed,
        }
    }
}

// ============================================================================
// 1. SinkMailbox (4-slot readback mailbox: Render -> Output, AM-26, AM-29)
// ============================================================================

/// 4-slot lock-free readback mailbox state machine separating `Published` from
/// `Acquired` (AM-26, AM-29).
///
/// Bit layout inside `AtomicU32`:
/// - Bits `0..12`: 4 slots × 3-bit state (`Free=0`, `InFlight=1`, `Published=2`,
///   `Acquired=3`, `Released=4`).
/// - Bits `12..15`: `published_slot` (`0..=3`, or `7` for none).
/// - Bits `15..32`: 17-bit wrapping generation counter.
#[derive(Debug)]
pub struct SinkMailbox {
    state: AtomicU32,
}

impl SinkMailbox {
    const STATE_FREE: u32 = 0;
    const STATE_IN_FLIGHT: u32 = 1;
    const STATE_PUBLISHED: u32 = 2;
    const STATE_ACQUIRED: u32 = 3;
    const STATE_RELEASED: u32 = 4;

    const SLOT_BITS: usize = 3;
    const SLOT_MASK: u32 = 0b111;
    const PUBLISHED_SHIFT: u32 = 12;
    const PUBLISHED_MASK: u32 = 0b111 << Self::PUBLISHED_SHIFT;
    const NO_PUBLISHED: u32 = 0b111;
    const GEN_INC: u32 = 1 << 15;

    /// Creates a new 4-slot `SinkMailbox` with all slots `Free`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            state: AtomicU32::new(Self::NO_PUBLISHED << Self::PUBLISHED_SHIFT),
        }
    }

    #[inline]
    fn slot_state(word: u32, slot: usize) -> u32 {
        (word >> (slot * Self::SLOT_BITS)) & Self::SLOT_MASK
    }

    #[inline]
    fn with_slot_state(word: u32, slot: usize, s: u32) -> u32 {
        let shift = slot * Self::SLOT_BITS;
        (word & !(Self::SLOT_MASK << shift)) | ((s & Self::SLOT_MASK) << shift)
    }

    #[inline]
    fn published_slot(word: u32) -> u32 {
        (word >> Self::PUBLISHED_SHIFT) & Self::SLOT_MASK
    }

    #[inline]
    fn with_published_slot(word: u32, slot: u32) -> u32 {
        (word & !Self::PUBLISHED_MASK) | ((slot & Self::SLOT_MASK) << Self::PUBLISHED_SHIFT)
    }

    /// Render thread: claims a `Free` slot (`Free -> InFlight`) for GPU readback.
    /// Returns `None` if all 4 slots are busy.
    pub fn claim_free(&self) -> Option<usize> {
        cas_u32(&self.state, |cur| {
            let slot =
                (0..SINK_MAILBOX_SLOTS).find(|&i| Self::slot_state(cur, i) == Self::STATE_FREE)?;
            let next =
                Self::with_slot_state(cur, slot, Self::STATE_IN_FLIGHT).wrapping_add(Self::GEN_INC);
            Some((next, slot))
        })
    }

    /// Render thread: publishes a completed readback slot (`InFlight -> Published`).
    ///
    /// If an older unacquired slot was `Published`, it is displaced back to `Free`
    /// and returned as `Some(displaced_slot)` so Render can immediately `unmap()` it.
    pub fn publish(&self, slot: usize) -> Option<usize> {
        assert!(
            slot < SINK_MAILBOX_SLOTS,
            "SinkMailbox::publish slot out of range: {slot}"
        );
        cas_u32(&self.state, |cur| {
            assert_eq!(
                Self::slot_state(cur, slot),
                Self::STATE_IN_FLIGHT,
                "SinkMailbox::publish requires slot {slot} to be InFlight"
            );
            let old = Self::published_slot(cur);
            let mut next = Self::with_slot_state(cur, slot, Self::STATE_PUBLISHED);
            let displaced = if old != Self::NO_PUBLISHED {
                let old_idx = old as usize;
                assert_ne!(old_idx, slot);
                assert_eq!(
                    Self::slot_state(cur, old_idx),
                    Self::STATE_PUBLISHED,
                    "SinkMailbox displaced slot {old_idx} must be Published"
                );
                next = Self::with_slot_state(next, old_idx, Self::STATE_FREE);
                Some(old_idx)
            } else {
                None
            };
            next = Self::with_published_slot(next, slot as u32).wrapping_add(Self::GEN_INC);
            Some((next, displaced))
        })
        .flatten()
    }

    /// Output thread: atomically acquires the latest `Published` slot (`Published -> Acquired`).
    /// Never blocks; returns `None` when no unpublished frame is waiting.
    pub fn try_acquire(&self) -> Option<usize> {
        cas_u32(&self.state, |cur| {
            let pub_slot = Self::published_slot(cur);
            if pub_slot == Self::NO_PUBLISHED {
                return None;
            }
            let slot = pub_slot as usize;
            assert_eq!(
                Self::slot_state(cur, slot),
                Self::STATE_PUBLISHED,
                "SinkMailbox::try_acquire slot {slot} must be Published"
            );
            let mut next = Self::with_slot_state(cur, slot, Self::STATE_ACQUIRED);
            next = Self::with_published_slot(next, Self::NO_PUBLISHED).wrapping_add(Self::GEN_INC);
            Some((next, slot))
        })
    }

    /// Output thread: releases an `Acquired` slot (`Acquired -> Released`).
    /// Output never touches `wgpu::Buffer::unmap`; Render drains `Released` slots.
    pub fn release(&self, slot: usize) {
        assert!(
            slot < SINK_MAILBOX_SLOTS,
            "SinkMailbox::release slot out of range: {slot}"
        );
        let _ = cas_u32(&self.state, |cur| {
            assert_eq!(
                Self::slot_state(cur, slot),
                Self::STATE_ACQUIRED,
                "SinkMailbox::release requires slot {slot} to be Acquired"
            );
            let next =
                Self::with_slot_state(cur, slot, Self::STATE_RELEASED).wrapping_add(Self::GEN_INC);
            Some((next, ()))
        });
    }

    /// Render thread: pops one `Released` slot (`Released -> Free`) so Render can `unmap()` it.
    pub fn drain_released(&self) -> Option<usize> {
        cas_u32(&self.state, |cur| {
            let slot = (0..SINK_MAILBOX_SLOTS)
                .find(|&i| Self::slot_state(cur, i) == Self::STATE_RELEASED)?;
            let next =
                Self::with_slot_state(cur, slot, Self::STATE_FREE).wrapping_add(Self::GEN_INC);
            Some((next, slot))
        })
    }
}

impl Default for SinkMailbox {
    fn default() -> Self {
        Self::new()
    }
}

// ============================================================================
// 2. IngestRing (3-slot capture->render latest-frame-wins, AM-29)
// ============================================================================

/// 3-slot lock-free capture-to-render latest-frame-wins state machine (AM-29).
///
/// Bit layout inside `AtomicU32`:
/// - Bits `0..6`: 3 slots × 2-bit state (`Unmapped=0`, `Writable=1`, `Filled=2`,
///   `Consuming=3`).
/// - Bits `6..8`: `latest_filled` (`0..=2`, or `3` for none).
/// - Bits `8..32`: 24-bit wrapping generation counter.
#[derive(Debug)]
pub struct IngestRing {
    state: AtomicU32,
}

impl IngestRing {
    const STATE_UNMAPPED: u32 = 0;
    const STATE_WRITABLE: u32 = 1;
    const STATE_FILLED: u32 = 2;
    const STATE_CONSUMING: u32 = 3;

    const SLOT_BITS: usize = 2;
    const SLOT_MASK: u32 = 0b11;
    const LATEST_SHIFT: u32 = 6;
    const LATEST_MASK: u32 = 0b11 << Self::LATEST_SHIFT;
    const NO_FILLED: u32 = 0b11;
    const GEN_INC: u32 = 1 << 8;

    /// Creates a new 3-slot `IngestRing` with all slots `Unmapped`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            state: AtomicU32::new(Self::NO_FILLED << Self::LATEST_SHIFT),
        }
    }

    #[inline]
    fn slot_state(word: u32, slot: usize) -> u32 {
        (word >> (slot * Self::SLOT_BITS)) & Self::SLOT_MASK
    }

    #[inline]
    fn with_slot_state(word: u32, slot: usize, s: u32) -> u32 {
        let shift = slot * Self::SLOT_BITS;
        (word & !(Self::SLOT_MASK << shift)) | ((s & Self::SLOT_MASK) << shift)
    }

    #[inline]
    fn latest_filled(word: u32) -> u32 {
        (word >> Self::LATEST_SHIFT) & Self::SLOT_MASK
    }

    #[inline]
    fn with_latest_filled(word: u32, slot: u32) -> u32 {
        (word & !Self::LATEST_MASK) | ((slot & Self::SLOT_MASK) << Self::LATEST_SHIFT)
    }

    /// Render thread: returns an `Unmapped` slot index ready for `map_async(Write)`.
    pub fn claim_unmapped(&self) -> Option<usize> {
        let cur = self.state.load(Ordering::Acquire);
        (0..INGEST_RING_SLOTS).find(|&i| Self::slot_state(cur, i) == Self::STATE_UNMAPPED)
    }

    /// Render thread: marks a mapped `Unmapped` slot as `Writable` (`Unmapped -> Writable`).
    pub fn mark_writable(&self, slot: usize) {
        assert!(
            slot < INGEST_RING_SLOTS,
            "IngestRing::mark_writable slot out of range: {slot}"
        );
        let _ = cas_u32(&self.state, |cur| {
            assert_eq!(
                Self::slot_state(cur, slot),
                Self::STATE_UNMAPPED,
                "IngestRing::mark_writable requires slot {slot} to be Unmapped"
            );
            let next =
                Self::with_slot_state(cur, slot, Self::STATE_WRITABLE).wrapping_add(Self::GEN_INC);
            Some((next, ()))
        });
    }

    /// Capture thread: acquires a `Writable` slot to fill via `Capture::poll(&mut [u8])`.
    /// Returns `None` only if no slot is currently `Writable`.
    pub fn acquire_writable(&self) -> Option<usize> {
        let cur = self.state.load(Ordering::Acquire);
        (0..INGEST_RING_SLOTS).find(|&i| Self::slot_state(cur, i) == Self::STATE_WRITABLE)
    }

    /// Capture thread: publishes a filled slot (`Writable -> Filled`) as latest-frame-wins.
    ///
    /// If an older unconsumed `Filled` slot exists, it is automatically recycled back to
    /// `Writable` and returned as `Some(recycled_slot)` without blocking.
    pub fn publish_filled(&self, slot: usize) -> Option<usize> {
        assert!(
            slot < INGEST_RING_SLOTS,
            "IngestRing::publish_filled slot out of range: {slot}"
        );
        cas_u32(&self.state, |cur| {
            assert_eq!(
                Self::slot_state(cur, slot),
                Self::STATE_WRITABLE,
                "IngestRing::publish_filled requires slot {slot} to be Writable"
            );
            let old = Self::latest_filled(cur);
            let mut next = Self::with_slot_state(cur, slot, Self::STATE_FILLED);
            let recycled = if old != Self::NO_FILLED {
                let old_idx = old as usize;
                assert_ne!(old_idx, slot);
                assert_eq!(
                    Self::slot_state(cur, old_idx),
                    Self::STATE_FILLED,
                    "IngestRing recycled slot {old_idx} must be Filled"
                );
                next = Self::with_slot_state(next, old_idx, Self::STATE_WRITABLE);
                Some(old_idx)
            } else {
                None
            };
            next = Self::with_latest_filled(next, slot as u32).wrapping_add(Self::GEN_INC);
            Some((next, recycled))
        })
        .flatten()
    }

    /// Render thread: claims the newest `Filled` slot (`Filled -> Consuming`).
    /// Returns `None` if no new frame has been published.
    pub fn take_latest_filled(&self) -> Option<usize> {
        cas_u32(&self.state, |cur| {
            let latest = Self::latest_filled(cur);
            if latest == Self::NO_FILLED {
                return None;
            }
            let slot = latest as usize;
            assert_eq!(
                Self::slot_state(cur, slot),
                Self::STATE_FILLED,
                "IngestRing::take_latest_filled slot {slot} must be Filled"
            );
            let mut next = Self::with_slot_state(cur, slot, Self::STATE_CONSUMING);
            next = Self::with_latest_filled(next, Self::NO_FILLED).wrapping_add(Self::GEN_INC);
            Some((next, slot))
        })
    }

    /// Render thread: releases a consumed slot back to `Unmapped` (`Consuming -> Unmapped`).
    pub fn finish_consuming(&self, slot: usize) {
        assert!(
            slot < INGEST_RING_SLOTS,
            "IngestRing::finish_consuming slot out of range: {slot}"
        );
        let _ = cas_u32(&self.state, |cur| {
            assert_eq!(
                Self::slot_state(cur, slot),
                Self::STATE_CONSUMING,
                "IngestRing::finish_consuming requires slot {slot} to be Consuming"
            );
            let next =
                Self::with_slot_state(cur, slot, Self::STATE_UNMAPPED).wrapping_add(Self::GEN_INC);
            Some((next, ()))
        });
    }
}

impl Default for IngestRing {
    fn default() -> Self {
        Self::new()
    }
}

// ============================================================================
// 3. ModelInputRing (2-slot render->inference skip-on-full, AM-13, AM-29)
// ============================================================================

/// 2-slot lock-free render-to-inference skip-on-full state machine (AM-13, AM-29).
///
/// Bit layout inside `AtomicU32`:
/// - Bits `0..6`: 2 slots × 3-bit state (`Free=0`, `InFlight=1`, `Ready=2`,
///   `Reading=3`, `Released=4`).
/// - Bits `6..8`: `oldest_ready` (`0`, `1`, or `3` for none) preserving FIFO order.
/// - Bits `8..32`: 24-bit wrapping generation counter.
#[derive(Debug)]
pub struct ModelInputRing {
    state: AtomicU32,
}

impl ModelInputRing {
    const STATE_FREE: u32 = 0;
    const STATE_IN_FLIGHT: u32 = 1;
    const STATE_READY: u32 = 2;
    const STATE_READING: u32 = 3;
    const STATE_RELEASED: u32 = 4;

    const SLOT_BITS: usize = 3;
    const SLOT_MASK: u32 = 0b111;
    const OLDEST_SHIFT: u32 = 6;
    const OLDEST_MASK: u32 = 0b11 << Self::OLDEST_SHIFT;
    const NO_READY: u32 = 0b11;
    const GEN_INC: u32 = 1 << 8;

    /// Creates a new 2-slot `ModelInputRing` with both slots `Free`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            state: AtomicU32::new(Self::NO_READY << Self::OLDEST_SHIFT),
        }
    }

    #[inline]
    fn slot_state(word: u32, slot: usize) -> u32 {
        (word >> (slot * Self::SLOT_BITS)) & Self::SLOT_MASK
    }

    #[inline]
    fn with_slot_state(word: u32, slot: usize, s: u32) -> u32 {
        let shift = slot * Self::SLOT_BITS;
        (word & !(Self::SLOT_MASK << shift)) | ((s & Self::SLOT_MASK) << shift)
    }

    #[inline]
    fn oldest_ready(word: u32) -> u32 {
        (word >> Self::OLDEST_SHIFT) & 0b11
    }

    #[inline]
    fn with_oldest_ready(word: u32, slot: u32) -> u32 {
        (word & !Self::OLDEST_MASK) | ((slot & 0b11) << Self::OLDEST_SHIFT)
    }

    /// Render thread: tries to claim a `Free` slot (`Free -> InFlight`).
    /// Returns `None` when both slots are occupied so Render skips downscale + readback.
    pub fn try_claim_free(&self) -> Option<usize> {
        cas_u32(&self.state, |cur| {
            let slot = (0..MODEL_INPUT_RING_SLOTS)
                .find(|&i| Self::slot_state(cur, i) == Self::STATE_FREE)?;
            let next =
                Self::with_slot_state(cur, slot, Self::STATE_IN_FLIGHT).wrapping_add(Self::GEN_INC);
            Some((next, slot))
        })
    }

    /// Render thread: marks a completed model-input readback ready (`InFlight -> Ready`).
    pub fn publish_ready(&self, slot: usize) {
        assert!(
            slot < MODEL_INPUT_RING_SLOTS,
            "ModelInputRing::publish_ready slot out of range: {slot}"
        );
        let _ = cas_u32(&self.state, |cur| {
            assert_eq!(
                Self::slot_state(cur, slot),
                Self::STATE_IN_FLIGHT,
                "ModelInputRing::publish_ready requires slot {slot} to be InFlight"
            );
            let mut next = Self::with_slot_state(cur, slot, Self::STATE_READY);
            if Self::oldest_ready(cur) == Self::NO_READY {
                next = Self::with_oldest_ready(next, slot as u32);
            }
            next = next.wrapping_add(Self::GEN_INC);
            Some((next, ()))
        });
    }

    /// Inference thread: acquires the oldest `Ready` slot (`Ready -> Reading`).
    /// Returns `None` if no slot is ready.
    pub fn try_acquire_ready(&self) -> Option<usize> {
        cas_u32(&self.state, |cur| {
            let oldest = Self::oldest_ready(cur);
            if oldest == Self::NO_READY {
                return None;
            }
            let slot = oldest as usize;
            assert_eq!(
                Self::slot_state(cur, slot),
                Self::STATE_READY,
                "ModelInputRing::try_acquire_ready slot {slot} must be Ready"
            );
            let mut next = Self::with_slot_state(cur, slot, Self::STATE_READING);
            let other = 1 - slot;
            let next_oldest = if Self::slot_state(cur, other) == Self::STATE_READY {
                other as u32
            } else {
                Self::NO_READY
            };
            next = Self::with_oldest_ready(next, next_oldest).wrapping_add(Self::GEN_INC);
            Some((next, slot))
        })
    }

    /// Inference thread: releases a `Reading` slot (`Reading -> Released`) for Render to `unmap()`.
    pub fn release(&self, slot: usize) {
        assert!(
            slot < MODEL_INPUT_RING_SLOTS,
            "ModelInputRing::release slot out of range: {slot}"
        );
        let _ = cas_u32(&self.state, |cur| {
            assert_eq!(
                Self::slot_state(cur, slot),
                Self::STATE_READING,
                "ModelInputRing::release requires slot {slot} to be Reading"
            );
            let next =
                Self::with_slot_state(cur, slot, Self::STATE_RELEASED).wrapping_add(Self::GEN_INC);
            Some((next, ()))
        });
    }

    /// Render thread: pops one `Released` slot (`Released -> Free`) so Render can `unmap()` it.
    pub fn drain_released(&self) -> Option<usize> {
        cas_u32(&self.state, |cur| {
            let slot = (0..MODEL_INPUT_RING_SLOTS)
                .find(|&i| Self::slot_state(cur, i) == Self::STATE_RELEASED)?;
            let next =
                Self::with_slot_state(cur, slot, Self::STATE_FREE).wrapping_add(Self::GEN_INC);
            Some((next, slot))
        })
    }
}

impl Default for ModelInputRing {
    fn default() -> Self {
        Self::new()
    }
}

// ============================================================================
// 4. TripleMailbox<T> / TripleProducer<T> / TripleConsumer<T>
// ============================================================================

const TRIPLE_IDX_MASK: u8 = 0b11;
const TRIPLE_DIRTY_BIT: u8 = 0b100;

#[derive(Debug)]
struct TripleShared<T> {
    slots: [Mutex<T>; 3],
    /// Encodes `middle_idx` (`0..=2` in bits `0..2`) and `dirty_bit` (`0b100`).
    state: AtomicU8,
}

/// 3-slot wait-free triple-buffer container for zero-allocation SPSC snapshot transfer.
///
/// Producer (`write_idx`), consumer (`read_idx`), and shared (`middle_idx`) are strictly
/// disjoint at all times, so `try_lock()` on an endpoint's owned slot can never contend.
#[derive(Debug)]
pub struct TripleMailbox<T> {
    shared: Arc<TripleShared<T>>,
}

impl<T: Default> TripleMailbox<T> {
    /// Creates a new `TripleMailbox` with 3 `T::default()` slots.
    #[must_use]
    pub fn new() -> Self {
        Self::with_init(|_| T::default())
    }
}

impl<T: Default> Default for TripleMailbox<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> TripleMailbox<T> {
    /// Creates a new `TripleMailbox` initializing slots `0`, `1`, `2` via `init(index)`.
    #[must_use]
    pub fn with_init(mut init: impl FnMut(usize) -> T) -> Self {
        let slots = [
            Mutex::new(init(0)),
            Mutex::new(init(1)),
            Mutex::new(init(2)),
        ];
        Self {
            shared: Arc::new(TripleShared {
                slots,
                // Producer starts at 0, middle at 1 (clean), consumer at 2.
                state: AtomicU8::new(1),
            }),
        }
    }

    /// Splits the mailbox into paired single-producer and single-consumer endpoints.
    #[must_use]
    pub fn split(self) -> (TripleProducer<T>, TripleConsumer<T>) {
        (
            TripleProducer {
                shared: Arc::clone(&self.shared),
                write_idx: 0,
            },
            TripleConsumer {
                shared: self.shared,
                read_idx: 2,
            },
        )
    }
}

/// Creates a split `(TripleProducer<T>, TripleConsumer<T>)` with `T::default()` slots.
#[must_use]
pub fn triple_mailbox<T: Default>() -> (TripleProducer<T>, TripleConsumer<T>) {
    TripleMailbox::new().split()
}

/// Creates a split `(TripleProducer<T>, TripleConsumer<T>)` with custom per-slot initialization.
#[must_use]
pub fn triple_mailbox_with<T>(
    init: impl FnMut(usize) -> T,
) -> (TripleProducer<T>, TripleConsumer<T>) {
    TripleMailbox::with_init(init).split()
}

/// Single-producer endpoint of a [`TripleMailbox`].
#[derive(Debug)]
pub struct TripleProducer<T> {
    shared: Arc<TripleShared<T>>,
    write_idx: usize,
}

impl<T> TripleProducer<T> {
    /// Mutates the producer's currently owned back slot in place without allocation.
    pub fn write_with<R>(&mut self, f: impl FnOnce(&mut T) -> R) -> R {
        let mut guard = self.shared.slots[self.write_idx]
            .try_lock()
            .expect("triple-buffer producer slot cannot be contended");
        f(&mut *guard)
    }

    /// Wait-free publish: swaps the producer's back slot into the shared middle slot
    /// and sets the dirty bit so the consumer observes it on its next read.
    pub fn publish(&mut self) {
        let next_state = (self.write_idx as u8) | TRIPLE_DIRTY_BIT;
        let prev = self.shared.state.swap(next_state, Ordering::AcqRel);
        self.write_idx = (prev & TRIPLE_IDX_MASK) as usize;
    }
}

/// Single-consumer endpoint of a [`TripleMailbox`].
#[derive(Debug)]
pub struct TripleConsumer<T> {
    shared: Arc<TripleShared<T>>,
    read_idx: usize,
}

impl<T> TripleConsumer<T> {
    /// Attempts to swap `read_idx` with `middle_idx` when `dirty_bit` is set.
    /// Returns `true` if a newly published slot was acquired.
    fn try_acquire_latest(&mut self) -> bool {
        let mut cur = self.shared.state.load(Ordering::Acquire);
        loop {
            if (cur & TRIPLE_DIRTY_BIT) == 0 {
                return false;
            }
            let next = self.read_idx as u8;
            match self.shared.state.compare_exchange_weak(
                cur,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    self.read_idx = (cur & TRIPLE_IDX_MASK) as usize;
                    return true;
                }
                Err(observed) => cur = observed,
            }
        }
    }

    /// Returns `true` if the producer has published an unread snapshot.
    #[must_use]
    pub fn has_unread(&self) -> bool {
        (self.shared.state.load(Ordering::Acquire) & TRIPLE_DIRTY_BIT) != 0
    }

    /// Reads the newly published snapshot in place if one arrived since the last read.
    /// Returns `None` if no new snapshot has been published.
    pub fn try_read_with<R>(&mut self, f: impl FnOnce(&T) -> R) -> Option<R> {
        if !self.try_acquire_latest() {
            return None;
        }
        let guard = self.shared.slots[self.read_idx]
            .try_lock()
            .expect("triple-buffer consumer slot cannot be contended");
        Some(f(&*guard))
    }

    /// Acquires the newest published snapshot if available, then reads the consumer's
    /// current slot in place without allocation.
    pub fn read_with<R>(&mut self, f: impl FnOnce(&T) -> R) -> R {
        let _ = self.try_acquire_latest();
        let guard = self.shared.slots[self.read_idx]
            .try_lock()
            .expect("triple-buffer consumer slot cannot be contended");
        f(&*guard)
    }

    /// Acquires the newest published snapshot if available and returns a clone of it.
    pub fn read_latest(&mut self) -> T
    where
        T: Clone,
    {
        self.read_with(Clone::clone)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering as MemOrdering};
    use std::thread;

    // ---- SinkMailbox tests ----

    #[test]
    fn sink_mailbox_happy_path_and_displacement() {
        let mb = SinkMailbox::new();
        assert_eq!(mb.try_acquire(), None);
        assert_eq!(mb.drain_released(), None);

        let s0 = mb.claim_free().expect("slot 0 free");
        assert_eq!(mb.publish(s0), None);

        // Publishing a second frame while s0 is unacquired displaces s0 back to Free.
        let s1 = mb.claim_free().expect("slot 1 free");
        assert_ne!(s0, s1);
        assert_eq!(mb.publish(s1), Some(s0));

        // Output acquires s1 (the latest published frame).
        assert_eq!(mb.try_acquire(), Some(s1));
        assert_eq!(mb.try_acquire(), None);

        mb.release(s1);
        assert_eq!(mb.drain_released(), Some(s1));
        assert_eq!(mb.drain_released(), None);
    }

    #[test]
    fn sink_mailbox_stalled_consumer_non_deadlock() {
        let mb = SinkMailbox::new();

        // Output acquires 1 slot and stalls indefinitely.
        let first = mb.claim_free().unwrap();
        assert_eq!(mb.publish(first), None);
        let stalled_slot = mb.try_acquire().unwrap();
        assert_eq!(stalled_slot, first);

        // Render cycles 1,500 frames across the remaining 3 slots with zero deadlock
        // and never touches `stalled_slot`.
        for _ in 0..1_500 {
            let slot = mb
                .claim_free()
                .expect("remaining 3 slots must never deadlock");
            assert_ne!(slot, stalled_slot);
            if let Some(displaced) = mb.publish(slot) {
                assert_ne!(displaced, stalled_slot);
            }
            assert_eq!(mb.drain_released(), None);
        }

        // Output eventually wakes up and releases `stalled_slot`.
        mb.release(stalled_slot);
        assert_eq!(mb.drain_released(), Some(stalled_slot));
    }

    #[test]
    fn sink_mailbox_multithread_stress() {
        let mb = Arc::new(SinkMailbox::new());
        let slots: Arc<[Mutex<u64>; SINK_MAILBOX_SLOTS]> =
            Arc::new([Mutex::new(0), Mutex::new(0), Mutex::new(0), Mutex::new(0)]);
        let ready = Arc::new(AtomicBool::new(false));
        let done = Arc::new(AtomicBool::new(false));

        let mb_out = Arc::clone(&mb);
        let slots_out = Arc::clone(&slots);
        let ready_out = Arc::clone(&ready);
        let done_out = Arc::clone(&done);
        let output = thread::spawn(move || {
            let mut last_seq = 0u64;
            let mut acquired_count = 0usize;
            ready_out.store(true, MemOrdering::Release);
            loop {
                if let Some(slot) = mb_out.try_acquire() {
                    let seq = *slots_out[slot]
                        .try_lock()
                        .expect("acquired sink slot must not be contended");
                    assert!(
                        seq > last_seq,
                        "frame sequence regressed: {seq} <= {last_seq}"
                    );
                    last_seq = seq;
                    acquired_count += 1;
                    mb_out.release(slot);
                } else if done_out.load(MemOrdering::Acquire) {
                    break;
                } else {
                    thread::yield_now();
                }
            }
            acquired_count
        });

        while !ready.load(MemOrdering::Acquire) {
            thread::yield_now();
        }

        for seq in 1..=5_000u64 {
            while let Some(_released) = mb.drain_released() {}
            let slot = loop {
                if let Some(s) = mb.claim_free() {
                    break s;
                }
                while let Some(_released) = mb.drain_released() {}
                thread::yield_now();
            };
            {
                let mut guard = slots[slot]
                    .try_lock()
                    .expect("claimed sink slot must not be contended");
                *guard = seq;
            }
            let _displaced = mb.publish(slot);
            if seq.is_multiple_of(64) {
                thread::yield_now();
            }
        }

        done.store(true, MemOrdering::Release);
        let acquired = output.join().unwrap();
        assert!(acquired > 0);
        while mb.drain_released().is_some() {}
    }

    // ---- IngestRing tests ----

    #[test]
    fn ingest_ring_latest_frame_wins_push_10_take_latest() {
        let ring = IngestRing::new();
        let mut buffers = [0u64; INGEST_RING_SLOTS];

        assert_eq!(ring.take_latest_filled(), None);
        assert_eq!(ring.acquire_writable(), None);

        // Render maps all 3 slots at startup.
        while let Some(s) = ring.claim_unmapped() {
            ring.mark_writable(s);
        }
        assert_eq!(ring.claim_unmapped(), None);

        // Capture pushes 10 frames without Render polling; older Filled slots recycle.
        let mut recycled_count = 0usize;
        for frame_id in 1..=10u64 {
            let slot = ring
                .acquire_writable()
                .expect("capture always has a writable slot");
            buffers[slot] = frame_id;
            if ring.publish_filled(slot).is_some() {
                recycled_count += 1;
            }
        }
        assert_eq!(recycled_count, 9);

        // Render takes only the newest frame (10).
        let latest = ring.take_latest_filled().expect("latest frame present");
        assert_eq!(buffers[latest], 10);
        assert_eq!(ring.take_latest_filled(), None);

        ring.finish_consuming(latest);
        assert_eq!(ring.claim_unmapped(), Some(latest));
        ring.mark_writable(latest);
    }

    #[test]
    fn ingest_ring_multithread_stress() {
        let ring = Arc::new(IngestRing::new());
        let buffers: Arc<[Mutex<u64>; INGEST_RING_SLOTS]> =
            Arc::new([Mutex::new(0), Mutex::new(0), Mutex::new(0)]);
        while let Some(s) = ring.claim_unmapped() {
            ring.mark_writable(s);
        }

        let done = Arc::new(AtomicBool::new(false));
        let ring_cap = Arc::clone(&ring);
        let buf_cap = Arc::clone(&buffers);
        let done_cap = Arc::clone(&done);

        let capture = thread::spawn(move || {
            for seq in 1..=5_000u64 {
                let slot = loop {
                    if let Some(s) = ring_cap.acquire_writable() {
                        break s;
                    }
                    thread::yield_now();
                };
                *buf_cap[slot]
                    .try_lock()
                    .expect("writable ingest slot must not be contended") = seq;
                let _recycled = ring_cap.publish_filled(slot);
            }
            done_cap.store(true, MemOrdering::Release);
        });

        let mut last_seen = 0u64;
        while !done.load(MemOrdering::Acquire) {
            if let Some(slot) = ring.take_latest_filled() {
                let val = *buffers[slot]
                    .try_lock()
                    .expect("consuming ingest slot must not be contended");
                assert!(
                    val > last_seen,
                    "ingest seq regressed: {val} <= {last_seen}"
                );
                last_seen = val;
                ring.finish_consuming(slot);
                ring.mark_writable(slot);
            } else {
                thread::yield_now();
            }
        }
        capture.join().unwrap();

        if let Some(slot) = ring.take_latest_filled() {
            let val = *buffers[slot].try_lock().unwrap();
            assert!(val > last_seen);
            ring.finish_consuming(slot);
            ring.mark_writable(slot);
        }
    }

    // ---- ModelInputRing tests ----

    #[test]
    fn model_input_ring_skip_on_full_and_fifo() {
        let ring = ModelInputRing::new();
        assert_eq!(ring.try_acquire_ready(), None);
        assert_eq!(ring.drain_released(), None);

        let s0 = ring.try_claim_free().expect("slot 0 free");
        ring.publish_ready(s0);

        let s1 = ring.try_claim_free().expect("slot 1 free");
        assert_ne!(s0, s1);
        ring.publish_ready(s1);

        // Both slots occupied -> Render skips without blocking.
        assert_eq!(ring.try_claim_free(), None);

        // Inference acquires in FIFO order (s0 first).
        assert_eq!(ring.try_acquire_ready(), Some(s0));
        // Still full while s0 is Reading and s1 is Ready.
        assert_eq!(ring.try_claim_free(), None);

        ring.release(s0);
        // Still full until Render drains Released -> Free.
        assert_eq!(ring.try_claim_free(), None);
        assert_eq!(ring.drain_released(), Some(s0));
        assert_eq!(ring.drain_released(), None);

        // Now s0 is Free again while s1 remains Ready.
        assert_eq!(ring.try_claim_free(), Some(s0));
        assert_eq!(ring.try_acquire_ready(), Some(s1));
        ring.release(s1);
        assert_eq!(ring.drain_released(), Some(s1));
    }

    #[test]
    fn model_input_ring_multithread_stress() {
        let ring = Arc::new(ModelInputRing::new());
        let buffers: Arc<[Mutex<u64>; MODEL_INPUT_RING_SLOTS]> =
            Arc::new([Mutex::new(0), Mutex::new(0)]);
        let ready = Arc::new(AtomicBool::new(false));
        let done = Arc::new(AtomicBool::new(false));

        let ring_inf = Arc::clone(&ring);
        let buf_inf = Arc::clone(&buffers);
        let ready_inf = Arc::clone(&ready);
        let done_inf = Arc::clone(&done);
        let inference = thread::spawn(move || {
            let mut last_seq = 0u64;
            let mut processed = 0usize;
            ready_inf.store(true, MemOrdering::Release);
            loop {
                if let Some(slot) = ring_inf.try_acquire_ready() {
                    let seq = *buf_inf[slot]
                        .try_lock()
                        .expect("reading model-input slot must not be contended");
                    assert!(
                        seq > last_seq,
                        "model-input seq regressed: {seq} <= {last_seq}"
                    );
                    last_seq = seq;
                    processed += 1;
                    ring_inf.release(slot);
                } else if done_inf.load(MemOrdering::Acquire) {
                    break;
                } else {
                    thread::yield_now();
                }
            }
            processed
        });

        while !ready.load(MemOrdering::Acquire) {
            thread::yield_now();
        }

        let mut skipped = 0usize;
        for seq in 1..=5_000u64 {
            while let Some(_released) = ring.drain_released() {}
            if let Some(slot) = ring.try_claim_free() {
                *buffers[slot]
                    .try_lock()
                    .expect("claimed model-input slot must not be contended") = seq;
                ring.publish_ready(slot);
                if seq.is_multiple_of(64) {
                    thread::yield_now();
                }
            } else {
                skipped += 1;
                thread::yield_now();
            }
        }

        done.store(true, MemOrdering::Release);
        let processed = inference.join().unwrap();
        assert!(processed > 0);
        // Drain any remaining ready/released slots cleanly.
        while let Some(slot) = ring.try_acquire_ready() {
            ring.release(slot);
        }
        while ring.drain_released().is_some() {}
        let _ = skipped;
    }

    // ---- TripleMailbox tests ----

    #[test]
    fn triple_mailbox_latest_and_unread_semantics() {
        let (mut prod, mut cons) = triple_mailbox::<u64>();
        assert!(!cons.has_unread());
        assert_eq!(cons.try_read_with(|&v| v), None);
        assert_eq!(cons.read_latest(), 0);

        // Publish 3 times before consumer reads: consumer sees only the latest (30).
        for val in [10, 20, 30] {
            prod.write_with(|slot| *slot = val);
            prod.publish();
        }
        assert!(cons.has_unread());
        assert_eq!(cons.try_read_with(|&v| v), Some(30));
        assert!(!cons.has_unread());
        assert_eq!(cons.try_read_with(|&v| v), None);
        assert_eq!(cons.read_latest(), 30);
    }

    #[test]
    fn triple_mailbox_vec_u8_multithread_reuse_capacity_unchanged() {
        const CAP: usize = 256;
        let (mut prod, mut cons) = triple_mailbox_with(|_| Vec::<u8>::with_capacity(CAP));
        let ready = Arc::new(AtomicBool::new(false));
        let done = Arc::new(AtomicBool::new(false));
        let ready_cons = Arc::clone(&ready);
        let done_cons = Arc::clone(&done);

        let consumer = thread::spawn(move || {
            let mut last_seq = 0u64;
            let mut reads = 0usize;
            ready_cons.store(true, MemOrdering::Release);
            while !done_cons.load(MemOrdering::Acquire) {
                if let Some((seq, cap)) = cons.try_read_with(|buf| {
                    assert!(buf.len() >= 8);
                    let seq = u64::from_le_bytes(buf[..8].try_into().unwrap());
                    // Verify deterministic payload fill matches sequence byte.
                    let expected_fill = (seq & 0xff) as u8;
                    assert!(buf[8..].iter().all(|&b| b == expected_fill));
                    (seq, buf.capacity())
                }) {
                    assert_eq!(cap, CAP, "consumer buffer reallocated");
                    assert!(seq > last_seq, "triple seq regressed: {seq} <= {last_seq}");
                    last_seq = seq;
                    reads += 1;
                } else {
                    thread::yield_now();
                }
            }
            // Final read check after producer stops.
            if let Some((seq, cap)) = cons.try_read_with(|buf| {
                let seq = u64::from_le_bytes(buf[..8].try_into().unwrap());
                (seq, buf.capacity())
            }) {
                assert_eq!(cap, CAP);
                assert!(seq > last_seq);
                last_seq = seq;
                reads += 1;
            }
            (reads, last_seq, cons)
        });

        while !ready.load(MemOrdering::Acquire) {
            thread::yield_now();
        }

        for seq in 1..=5_000u64 {
            prod.write_with(|buf| {
                buf.clear();
                buf.extend_from_slice(&seq.to_le_bytes());
                let fill = (seq & 0xff) as u8;
                let extra_len = (seq as usize) % (CAP - 8);
                buf.resize(8 + extra_len, fill);
                assert_eq!(buf.capacity(), CAP, "producer buffer reallocated");
            });
            prod.publish();
            if seq.is_multiple_of(64) {
                thread::yield_now();
            }
        }
        done.store(true, MemOrdering::Release);

        let (reads, last_seq, cons) = consumer.join().unwrap();
        assert!(reads > 0);
        assert_eq!(last_seq, 5_000);

        // Verify all 3 backing slots preserved their exact capacity.
        for slot in &cons.shared.slots {
            assert_eq!(slot.try_lock().unwrap().capacity(), CAP);
        }
    }
}
