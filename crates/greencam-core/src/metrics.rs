//! Per-stage SPSC timing ring and zero-allocation histogram (`06-roadmap.md` §4).

use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

/// Pipeline stages tracked by timing rings and histograms (`06-roadmap.md` §4).
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum StageId {
    Capture = 0,
    Unpack = 1,
    Preprocess = 2,
    Inference = 3,
    Control = 4,
    Composite = 5,
    Pack = 6,
    Output = 7,
}

impl StageId {
    /// Total number of pipeline stages.
    pub const COUNT: usize = 8;

    /// Canonical ordered list of all pipeline stages.
    pub const ALL: [StageId; Self::COUNT] = [
        StageId::Capture,
        StageId::Unpack,
        StageId::Preprocess,
        StageId::Inference,
        StageId::Control,
        StageId::Composite,
        StageId::Pack,
        StageId::Output,
    ];

    /// Zero-based index for fixed per-stage arrays.
    #[inline]
    pub const fn index(self) -> usize {
        self as usize
    }
}

/// Default power-of-two capacity for [`StageTimingRing`] (covers a ≥ 300-frame window).
pub const STAGE_RING_CAPACITY: usize = 512;

const RING_MASK: usize = STAGE_RING_CAPACITY - 1;

/// Lock-free, single-producer single-consumer timing sample ring (`06-roadmap.md` §4).
///
/// Producer writes only `head` (after storing the sample) with `Release` ordering and reads
/// `tail` with `Acquire` ordering. Consumer writes only `tail` (after reading samples) with
/// `Release` ordering and reads `head` with `Acquire` ordering. When full, `push` drops the
/// incoming sample cleanly without blocking or racing on `tail`.
#[derive(Debug)]
pub struct StageTimingRing {
    slots: [AtomicU32; STAGE_RING_CAPACITY],
    head: AtomicUsize,
    tail: AtomicUsize,
}

impl StageTimingRing {
    /// Number of samples the ring can buffer before dropping.
    pub const CAPACITY: usize = STAGE_RING_CAPACITY;

    /// Creates an empty `StageTimingRing` with zero heap allocation.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            slots: [const { AtomicU32::new(0) }; STAGE_RING_CAPACITY],
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
        }
    }

    /// Pushes one stage duration in nanoseconds (single-producer, non-blocking).
    ///
    /// Drops the sample if the ring is full so the producer never blocks or overwrites
    /// slots concurrently being drained by the consumer.
    #[inline]
    pub fn push(&self, duration_ns: u32) {
        let head = self.head.load(Ordering::Relaxed);
        let tail = self.tail.load(Ordering::Acquire);
        if head.wrapping_sub(tail) >= STAGE_RING_CAPACITY {
            return;
        }
        self.slots[head & RING_MASK].store(duration_ns, Ordering::Relaxed);
        self.head.store(head.wrapping_add(1), Ordering::Release);
    }

    /// Drains all currently available samples into `hist` (single-consumer, zero allocation).
    ///
    /// Returns the number of samples folded into `hist`.
    pub fn drain_into(&self, hist: &mut StageHistogram) -> usize {
        let tail = self.tail.load(Ordering::Relaxed);
        let head = self.head.load(Ordering::Acquire);
        let avail = head.wrapping_sub(tail).min(STAGE_RING_CAPACITY);
        for i in 0..avail {
            let sample = self.slots[tail.wrapping_add(i) & RING_MASK].load(Ordering::Relaxed);
            hist.record_ns(sample);
        }
        if avail > 0 {
            self.tail.store(tail.wrapping_add(avail), Ordering::Release);
        }
        avail
    }

    /// Returns the approximate number of queued samples currently in the ring.
    #[must_use]
    pub fn len(&self) -> usize {
        let tail = self.tail.load(Ordering::Acquire);
        let head = self.head.load(Ordering::Acquire);
        head.wrapping_sub(tail).min(STAGE_RING_CAPACITY)
    }

    /// Returns `true` when the ring contains no queued samples.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl Default for StageTimingRing {
    fn default() -> Self {
        Self::new()
    }
}

/// Summary statistics computed from a [`StageHistogram`] (`06-roadmap.md` §4).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StageSummary {
    pub count: u64,
    pub median_ns: u32,
    pub p95_ns: u32,
}

const LOW_BUCKETS: usize = 500;
const LOW_STEP_NS: u32 = 50_000; // 50 µs
const LOW_MAX_NS: u32 = (LOW_BUCKETS as u32) * LOW_STEP_NS; // 25_000_000 ns (25 ms)

const MID_BUCKETS: usize = 500;
const MID_STEP_NS: u32 = 200_000; // 200 µs
const MID_MAX_NS: u32 = LOW_MAX_NS + (MID_BUCKETS as u32) * MID_STEP_NS; // 125_000_000 ns (125 ms)

const OVERFLOW_BUCKETS: usize = 24;
const TOTAL_BUCKETS: usize = LOW_BUCKETS + MID_BUCKETS + OVERFLOW_BUCKETS; // 1024

/// Geometric exclusive upper bounds (clamped to `u32::MAX` at the final bucket) covering
/// `125 ms ..= u32::MAX` across 24 coarse overflow buckets.
const OVERFLOW_UPPER_BOUNDS: [u32; OVERFLOW_BUCKETS] = {
    let mut bounds = [0u32; OVERFLOW_BUCKETS];
    let mut cur = MID_MAX_NS as u64;
    let mut i = 0;
    while i < OVERFLOW_BUCKETS - 1 {
        cur = cur * 1159 / 1000;
        if cur > u32::MAX as u64 {
            cur = u32::MAX as u64;
        }
        bounds[i] = cur as u32;
        i += 1;
    }
    bounds[OVERFLOW_BUCKETS - 1] = u32::MAX;
    bounds
};

#[inline]
fn bucket_for_ns(duration_ns: u32) -> usize {
    if duration_ns < LOW_MAX_NS {
        (duration_ns / LOW_STEP_NS) as usize
    } else if duration_ns < MID_MAX_NS {
        LOW_BUCKETS + ((duration_ns - LOW_MAX_NS) / MID_STEP_NS) as usize
    } else {
        for (offset, &upper) in OVERFLOW_UPPER_BOUNDS.iter().enumerate() {
            if duration_ns < upper {
                return LOW_BUCKETS + MID_BUCKETS + offset;
            }
        }
        TOTAL_BUCKETS - 1
    }
}

#[inline]
const fn bucket_upper_ns(idx: usize) -> u32 {
    if idx < LOW_BUCKETS {
        (idx as u32 + 1) * LOW_STEP_NS
    } else if idx < LOW_BUCKETS + MID_BUCKETS {
        LOW_MAX_NS + ((idx - LOW_BUCKETS) as u32 + 1) * MID_STEP_NS
    } else {
        OVERFLOW_UPPER_BOUNDS[idx - (LOW_BUCKETS + MID_BUCKETS)]
    }
}

/// Fixed-size zero-allocation latency histogram (`06-roadmap.md` §4).
///
/// Uses 1,024 `u32` buckets (4 KiB):
/// - `0..500`: `0..25_000 µs` at 50 µs resolution
/// - `500..1000`: `25_000..125_000 µs` at 200 µs resolution
/// - `1000..1024`: geometric coarse overflow up to `u32::MAX` ns
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StageHistogram {
    buckets: [u32; TOTAL_BUCKETS],
    count: u64,
}

impl StageHistogram {
    /// Total number of histogram buckets.
    pub const BUCKET_COUNT: usize = TOTAL_BUCKETS;

    /// Creates an empty histogram with zero heap allocation.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            buckets: [0; TOTAL_BUCKETS],
            count: 0,
        }
    }

    /// Records a single sample duration in nanoseconds with zero allocation.
    #[inline]
    pub fn record_ns(&mut self, duration_ns: u32) {
        let idx = bucket_for_ns(duration_ns);
        self.buckets[idx] = self.buckets[idx].saturating_add(1);
        self.count = self.count.saturating_add(1);
    }

    /// Clears all recorded samples back to zero.
    pub fn reset(&mut self) {
        self.buckets.fill(0);
        self.count = 0;
    }

    /// Returns the total number of recorded samples.
    #[must_use]
    pub const fn count(&self) -> u64 {
        self.count
    }

    /// Computes the `pct`-th percentile upper bound in nanoseconds via single linear bucket scan.
    ///
    /// Returns `None` when the histogram is empty. Values of `pct > 100` are clamped to `100`.
    #[must_use]
    pub fn percentile_ns(&self, pct: u8) -> Option<u32> {
        if self.count == 0 {
            return None;
        }
        let clamped_pct = u128::from(pct.min(100));
        let target = ((u128::from(self.count) * clamped_pct).div_ceil(100)).max(1);
        let mut cumulative: u128 = 0;
        let mut last_non_empty = 0;

        for (idx, &freq) in self.buckets.iter().enumerate() {
            if freq == 0 {
                continue;
            }
            last_non_empty = bucket_upper_ns(idx);
            cumulative += u128::from(freq);
            if cumulative >= target {
                return Some(last_non_empty);
            }
        }
        Some(last_non_empty)
    }

    /// Computes `count`, `median_ns` (p50), and `p95_ns` in a single linear bucket scan.
    ///
    /// Returns `None` when the histogram is empty.
    #[must_use]
    pub fn summary(&self) -> Option<StageSummary> {
        if self.count == 0 {
            return None;
        }
        let total = u128::from(self.count);
        let p50_target = (total * 50).div_ceil(100).max(1);
        let p95_target = (total * 95).div_ceil(100).max(1);

        let mut cumulative: u128 = 0;
        let mut median_ns = None;
        let mut p95_ns = None;
        let mut last_non_empty = 0;

        for (idx, &freq) in self.buckets.iter().enumerate() {
            if freq == 0 {
                continue;
            }
            let val = bucket_upper_ns(idx);
            last_non_empty = val;
            cumulative += u128::from(freq);
            if median_ns.is_none() && cumulative >= p50_target {
                median_ns = Some(val);
            }
            if cumulative >= p95_target {
                p95_ns = Some(val);
                break;
            }
        }

        Some(StageSummary {
            count: self.count,
            median_ns: median_ns.unwrap_or(last_non_empty),
            p95_ns: p95_ns.unwrap_or(last_non_empty),
        })
    }
}

impl Default for StageHistogram {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
    use std::sync::Arc;
    use std::thread;

    #[test]
    fn stage_id_count_and_discriminants() {
        assert_eq!(StageId::COUNT, 8);
        assert_eq!(StageId::ALL.len(), StageId::COUNT);
        for (i, stage) in StageId::ALL.iter().enumerate() {
            assert_eq!(stage.index(), i);
        }
        assert_eq!(StageId::Capture as u8, 0);
        assert_eq!(StageId::Output as u8, 7);
    }

    #[test]
    fn empty_histogram_returns_none() {
        assert_eq!(StageHistogram::BUCKET_COUNT, 1024);
        let mut hist = StageHistogram::new();
        assert_eq!(hist.count(), 0);
        assert_eq!(hist.percentile_ns(0), None);
        assert_eq!(hist.percentile_ns(50), None);
        assert_eq!(hist.percentile_ns(95), None);
        assert_eq!(hist.percentile_ns(100), None);
        assert_eq!(hist.summary(), None);

        hist.record_ns(1_000_000);
        assert_eq!(hist.count(), 1);
        assert_eq!(hist.percentile_ns(0), Some(1_050_000));
        assert_eq!(hist.percentile_ns(200), Some(1_050_000));
        assert_eq!(
            hist.summary(),
            Some(StageSummary {
                count: 1,
                median_ns: 1_050_000,
                p95_ns: 1_050_000,
            })
        );

        hist.reset();
        assert_eq!(hist.count(), 0);
        assert_eq!(hist.percentile_ns(50), None);
        assert_eq!(hist.summary(), None);
    }

    #[test]
    fn uniform_distribution_buckets_and_percentiles() {
        let mut hist = StageHistogram::new();
        // 100 samples spanning 0..10_000 µs (0..10_000_000 ns) at 100 µs stride.
        for i in 0..100u32 {
            hist.record_ns(i * 100_000);
        }
        let summary = hist.summary().expect("non-empty summary");
        assert_eq!(summary.count, 100);
        // 50th sample is i=49 -> 4_900_000 ns -> bucket upper 4_950_000 ns
        assert_eq!(summary.median_ns, 4_950_000);
        // 95th sample is i=94 -> 9_400_000 ns -> bucket upper 9_450_000 ns
        assert_eq!(summary.p95_ns, 9_450_000);
        assert_eq!(hist.percentile_ns(50), Some(summary.median_ns));
        assert_eq!(hist.percentile_ns(95), Some(summary.p95_ns));
    }

    #[test]
    fn bimodal_and_outlier_heavy_p95() {
        let mut hist = StageHistogram::new();
        // 90 fast frames at 2 ms, 10 slow frames at 40 ms (mid bucket band: 200 µs step).
        for _ in 0..90 {
            hist.record_ns(2_000_000);
        }
        for _ in 0..10 {
            hist.record_ns(40_000_000);
        }
        let summary = hist.summary().expect("non-empty summary");
        assert_eq!(summary.count, 100);
        assert_eq!(summary.median_ns, 2_050_000);
        assert_eq!(summary.p95_ns, 40_200_000);

        // Outlier-heavy: 95% at 1 ms, 5% at 100 ms -> p95 stays in 1 ms band.
        hist.reset();
        for _ in 0..95 {
            hist.record_ns(1_000_000);
        }
        for _ in 0..5 {
            hist.record_ns(100_000_000);
        }
        let s2 = hist.summary().expect("non-empty summary");
        assert_eq!(s2.median_ns, 1_050_000);
        assert_eq!(s2.p95_ns, 1_050_000);
        assert_eq!(hist.percentile_ns(96), Some(100_200_000));
    }

    #[test]
    fn overflow_buckets_above_125_ms_and_u32_max() {
        let mut hist = StageHistogram::new();
        // Boundary of mid band (124_999_999 ns -> bucket 999 -> upper 125_000_000 ns)
        hist.record_ns(124_999_999);
        assert_eq!(hist.percentile_ns(100), Some(125_000_000));

        // 125 ms enters first overflow bucket (1000)
        hist.reset();
        hist.record_ns(125_000_000);
        let first_overflow = hist.percentile_ns(50).expect("overflow p50");
        assert!(first_overflow > 125_000_000);
        assert!(first_overflow < 150_000_000);

        // 500 ms and u32::MAX map to distinct increasing overflow buckets
        hist.reset();
        hist.record_ns(500_000_000);
        let mid_overflow = hist.percentile_ns(50).expect("500ms overflow");
        assert!(mid_overflow >= 500_000_000);
        assert!(mid_overflow < 700_000_000);

        hist.record_ns(u32::MAX);
        assert_eq!(hist.percentile_ns(100), Some(u32::MAX));
    }

    #[test]
    fn ring_drops_cleanly_when_full_without_blocking() {
        let ring = StageTimingRing::new();
        assert!(ring.is_empty());

        for i in 0..600u32 {
            ring.push((i + 1) * 1000);
        }
        assert_eq!(ring.len(), StageTimingRing::CAPACITY);

        let mut hist = StageHistogram::new();
        let drained = ring.drain_into(&mut hist);
        assert_eq!(drained, StageTimingRing::CAPACITY);
        assert_eq!(hist.count(), StageTimingRing::CAPACITY as u64);
        assert!(ring.is_empty());
        // Oldest 512 samples preserved (1_000 ns .. 512_000 ns)
        assert_eq!(hist.percentile_ns(100), Some(550_000));
    }

    #[test]
    fn spsc_multithread_2000_samples_into_histogram() {
        let ring = Arc::new(StageTimingRing::new());
        let done = Arc::new(AtomicBool::new(false));

        let prod_ring = Arc::clone(&ring);
        let prod_done = Arc::clone(&done);
        let producer = thread::spawn(move || {
            let mut pushed = 0usize;
            while pushed < 2_000 {
                // Spin-yield only if consumer has not drained yet so all 2,000 samples land.
                if prod_ring.len() < StageTimingRing::CAPACITY {
                    prod_ring.push(((pushed as u32 % 100) + 1) * 50_000);
                    pushed += 1;
                } else {
                    thread::yield_now();
                }
            }
            prod_done.store(true, AtomicOrdering::Release);
        });

        let mut hist = StageHistogram::new();
        loop {
            let n = ring.drain_into(&mut hist);
            if n == 0 && done.load(AtomicOrdering::Acquire) {
                // One final drain after observing producer completion.
                ring.drain_into(&mut hist);
                break;
            }
            if n == 0 {
                thread::yield_now();
            }
        }

        producer.join().expect("producer thread panicked");
        assert_eq!(hist.count(), 2_000);
        assert!(ring.is_empty());

        let summary = hist.summary().expect("summary present");
        assert_eq!(summary.count, 2_000);
        // Samples are uniform 50_000 ..= 5_000_000 ns (100 distinct values, 20 each).
        // 50th percentile is 2_500_000 ns -> bucket upper 2_550_000 ns.
        // 95th percentile is 4_750_000 ns -> bucket upper 4_800_000 ns.
        assert_eq!(summary.median_ns, 2_550_000);
        assert_eq!(summary.p95_ns, 4_800_000);
    }
}
