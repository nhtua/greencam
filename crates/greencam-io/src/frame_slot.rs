//! OS-blind one-slot newest-frame mailbox shared by macOS and Windows capture
//! backends (M8 spec §4.1, §5.1).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError, TryLockError};

/// One-slot newest-frame mailbox. The producer (`store`) replaces the held
/// frame and counts the replaced one as stale; the consumer (`try_take`) never
/// blocks. No allocation after `new`.
pub struct LatestFrameSlot<T> {
    slot: Mutex<Option<(T, u64)>>,
    dropped_stale_frames: AtomicU64,
}

impl<T> Default for LatestFrameSlot<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> LatestFrameSlot<T> {
    pub const fn new() -> Self {
        Self {
            slot: Mutex::new(None),
            dropped_stale_frames: AtomicU64::new(0),
        }
    }

    /// Stores the newest frame. The replaced frame is dropped after the
    /// lock is released and counted in `dropped_stale_frames`.
    pub fn store(&self, frame: T, pts_ns: u64) {
        let replaced = {
            let mut slot = self.slot.lock().unwrap_or_else(PoisonError::into_inner);
            slot.replace((frame, pts_ns))
        };
        if replaced.is_some() {
            self.dropped_stale_frames.fetch_add(1, Ordering::Relaxed);
        }
        drop(replaced);
    }

    /// Takes the held frame; `None` when empty or the producer holds the
    /// lock right now. Never blocks.
    pub fn try_take(&self) -> Option<(T, u64)> {
        match self.slot.try_lock() {
            Ok(mut slot) => slot.take(),
            Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner().take(),
            Err(TryLockError::WouldBlock) => None,
        }
    }

    /// Empties the slot (shutdown), waiting for the lock.
    pub fn clear(&self) {
        let held = self
            .slot
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        drop(held);
    }

    /// Frames replaced before a consumer took them.
    pub fn dropped_stale_frames(&self) -> u64 {
        self.dropped_stale_frames.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::LatestFrameSlot;

    #[test]
    fn latest_frame_slot_keeps_the_newest_and_counts_replaced() {
        let slot = LatestFrameSlot::new();
        assert_eq!(slot.try_take(), None);
        slot.store("a", 1);
        slot.store("b", 2);
        slot.store("c", 3);
        assert_eq!(slot.try_take(), Some(("c", 3)));
        assert_eq!(slot.try_take(), None);
        assert_eq!(slot.dropped_stale_frames(), 2);
        slot.store("d", 4);
        slot.clear();
        assert_eq!(slot.try_take(), None);
        assert_eq!(slot.dropped_stale_frames(), 2);
    }

    #[test]
    fn latest_frame_slot_try_take_never_blocks() {
        let slot = LatestFrameSlot::new();
        slot.store(1_u8, 1);
        let guard = slot.slot.lock().expect("lock");
        assert_eq!(slot.try_take(), None, "producer holds the lock");
        drop(guard);
        assert_eq!(slot.try_take(), Some((1, 1)));
    }

    #[test]
    fn latest_frame_slot_releases_replaced_frames() {
        use std::sync::Arc;
        let first = Arc::new(());
        let slot = LatestFrameSlot::new();
        slot.store(Arc::clone(&first), 1);
        slot.store(Arc::new(()), 2);
        assert_eq!(Arc::strong_count(&first), 1, "replaced frame released");
    }

    #[test]
    fn latest_frame_slot_default_is_empty() {
        let slot = LatestFrameSlot::<u8>::default();
        assert_eq!(slot.try_take(), None);
        assert_eq!(slot.dropped_stale_frames(), 0);
    }
}
