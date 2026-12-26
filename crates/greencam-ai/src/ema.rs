//! Zero-allocation motion-adaptive temporal EMA for stateless matting models (`02` #19).

/// Default base temporal smoothing weight for static pixels.
pub const BASE_BETA: f32 = 0.45;
/// Normalized alpha delta below which full [`BASE_BETA`] damping applies.
pub const MOTION_EDGE_LOW: f32 = 0.08;
/// Normalized alpha delta above which damping drops to zero (instant pass-through).
pub const MOTION_EDGE_HIGH: f32 = 0.35;

#[inline]
fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Motion-adaptive per-pixel exponential moving average for `u8` alpha masks.
///
/// For each pixel:
/// `diff = |raw - prev| / 255.0`
/// `beta = base_beta * (1.0 - smoothstep(0.08, 0.35, diff))`
/// `out = beta * prev + (1.0 - beta) * raw`
///
/// Stateless models (`BiRefNet-lite`, `PP-MattingV2`, `PP-HumanSegV2-Lite`) use this to
/// suppress static edge shimmer without introducing ghosting trails during fast motion.
#[derive(Clone, Debug)]
pub struct TemporalMaskEma {
    prev: Vec<u8>,
    has_prev: bool,
    base_beta: f32,
}

impl Default for TemporalMaskEma {
    fn default() -> Self {
        Self::new(0)
    }
}

impl TemporalMaskEma {
    /// Creates an EMA buffer pre-sized for `len` mask pixels using [`BASE_BETA`].
    pub fn new(len: usize) -> Self {
        Self {
            prev: vec![0u8; len],
            has_prev: false,
            base_beta: BASE_BETA,
        }
    }

    /// Creates an EMA buffer with a custom `base_beta` clamped to `0.0..=1.0`.
    pub fn with_base_beta(len: usize, base_beta: f32) -> Self {
        let clamped = if base_beta.is_nan() {
            BASE_BETA
        } else {
            base_beta.clamp(0.0, 1.0)
        };
        Self {
            prev: vec![0u8; len],
            has_prev: false,
            base_beta: clamped,
        }
    }

    /// Clears temporal history so the next frame passes through unblended.
    pub fn reset(&mut self) {
        self.has_prev = false;
    }

    /// Returns `true` if a previous frame is currently stored.
    pub const fn has_history(&self) -> bool {
        self.has_prev
    }

    /// Returns the number of pixels allocated in the internal history buffer.
    pub fn len(&self) -> usize {
        self.prev.len()
    }

    /// Returns `true` if the internal history buffer has zero length.
    pub fn is_empty(&self) -> bool {
        self.prev.is_empty()
    }

    /// Applies motion-adaptive EMA in place to `mask` with zero steady-state allocations.
    pub fn apply_in_place(&mut self, mask: &mut [u8]) {
        if self.prev.len() != mask.len() {
            self.prev.resize(mask.len(), 0);
            self.has_prev = false;
        }
        if !self.has_prev {
            self.prev.copy_from_slice(mask);
            self.has_prev = true;
            return;
        }

        for (raw_px, prev_px) in mask.iter_mut().zip(self.prev.iter_mut()) {
            let raw = f32::from(*raw_px);
            let prev = f32::from(*prev_px);
            let diff = (raw - prev).abs() / 255.0;
            let beta = self.base_beta * (1.0 - smoothstep(MOTION_EDGE_LOW, MOTION_EDGE_HIGH, diff));
            let blended = (beta * prev + (1.0 - beta) * raw).round().clamp(0.0, 255.0) as u8;
            *raw_px = blended;
            *prev_px = blended;
        }
    }
}

/// Default foreground alpha threshold (`~0.125`) used by [`LargestComponentFilter`].
/// Splits faint haze bridges (e.g. semi-transparent chair bleed) while keeping soft hair strands.
pub const COMPONENT_FG_THRESHOLD: u8 = 32;

/// Zero-allocation two-pass 4-connected largest-component filter for `u8` alpha masks.
///
/// Removes disconnected foreground islands (e.g. office chair headrests or floating blobs) while
/// preserving the single largest connected foreground component plus 1 px of adjacent sub-threshold
/// halo pixels (`1..fg_threshold`) so soft anti-aliased hair edges are not clipped.
#[derive(Clone, Debug)]
pub struct LargestComponentFilter {
    fg_threshold: u8,
    labels: Vec<u32>,
    parent: Vec<u32>,
    area: Vec<u32>,
}

impl Default for LargestComponentFilter {
    fn default() -> Self {
        Self::new(0)
    }
}

impl LargestComponentFilter {
    /// Creates a filter pre-sized for `len` mask pixels using [`COMPONENT_FG_THRESHOLD`].
    pub fn new(len: usize) -> Self {
        Self::with_threshold(len, COMPONENT_FG_THRESHOLD)
    }

    /// Creates a filter pre-sized for `len` mask pixels with an explicit foreground threshold.
    pub fn with_threshold(len: usize, fg_threshold: u8) -> Self {
        let max_labels = (len / 2).saturating_add(2);
        Self {
            fg_threshold: fg_threshold.max(1),
            labels: vec![0u32; len],
            parent: Vec::with_capacity(max_labels),
            area: Vec::with_capacity(max_labels),
        }
    }

    #[inline]
    fn find_root(parent: &mut [u32], mut x: u32) -> u32 {
        while parent[x as usize] != x {
            let grand = parent[parent[x as usize] as usize];
            parent[x as usize] = grand;
            x = grand;
        }
        x
    }

    #[inline]
    fn union_roots(parent: &mut [u32], a: u32, b: u32) -> u32 {
        let ra = Self::find_root(parent, a);
        let rb = Self::find_root(parent, b);
        if ra == rb {
            return ra;
        }
        if ra < rb {
            parent[rb as usize] = ra;
            ra
        } else {
            parent[ra as usize] = rb;
            rb
        }
    }

    /// Keeps only the largest 4-connected foreground component (and its 1 px soft halo) in place.
    /// Performs zero heap allocations once internal scratch buffers have been sized for `mask`.
    pub fn apply_in_place(&mut self, mask: &mut [u8], width: usize, height: usize) {
        let pixels = width.saturating_mul(height);
        if width == 0 || height == 0 || pixels != mask.len() {
            return;
        }
        if self.labels.len() != pixels {
            self.labels.resize(pixels, 0);
        }
        self.parent.clear();
        self.parent.push(0); // sentinel label 0 = background

        let thresh = self.fg_threshold;
        for y in 0..height {
            let row = y * width;
            for x in 0..width {
                let idx = row + x;
                if mask[idx] < thresh {
                    self.labels[idx] = 0;
                    continue;
                }
                let north = if y > 0 { self.labels[idx - width] } else { 0 };
                let west = if x > 0 { self.labels[idx - 1] } else { 0 };
                let label = match (north != 0, west != 0) {
                    (false, false) => {
                        let next = self.parent.len() as u32;
                        self.parent.push(next);
                        next
                    }
                    (true, false) => north,
                    (false, true) => west,
                    (true, true) if north == west => north,
                    (true, true) => Self::union_roots(&mut self.parent, north, west),
                };
                self.labels[idx] = label;
            }
        }

        let num_labels = self.parent.len();
        if num_labels <= 2 {
            // 0 foreground pixels (len == 1) or at most 1 provisional label (len == 2).
            return;
        }

        // Flatten parent pointers so every label maps directly to its canonical root.
        for l in 1..num_labels {
            let p = self.parent[l] as usize;
            self.parent[l] = self.parent[p];
        }

        self.area.clear();
        self.area.resize(num_labels, 0);
        let mut total_fg = 0u32;
        for label in &mut self.labels {
            if *label != 0 {
                let root = self.parent[*label as usize];
                *label = root;
                self.area[root as usize] += 1;
                total_fg += 1;
            }
        }

        let mut best_root = 0u32;
        let mut best_area = 0u32;
        for (l, &a) in self.area.iter().enumerate().skip(1) {
            if a > best_area {
                best_area = a;
                best_root = l as u32;
            }
        }
        if best_root == 0 || best_area == total_fg {
            return;
        }

        // Clear non-winning foreground components and isolated sub-threshold haze dust while
        // keeping sub-threshold halo pixels directly touching the winning component.
        for y in 0..height {
            let row = y * width;
            for x in 0..width {
                let idx = row + x;
                let lbl = self.labels[idx];
                if lbl == best_root {
                    continue;
                }
                if lbl != 0 {
                    mask[idx] = 0;
                    continue;
                }
                if mask[idx] == 0 {
                    continue;
                }
                let touches_best = (y > 0 && self.labels[idx - width] == best_root)
                    || (y + 1 < height && self.labels[idx + width] == best_root)
                    || (x > 0 && self.labels[idx - 1] == best_root)
                    || (x + 1 < width && self.labels[idx + 1] == best_root);
                if !touches_best {
                    mask[idx] = 0;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_frame_passes_through_and_sets_history() {
        let mut ema = TemporalMaskEma::new(4);
        assert!(!ema.has_history());
        assert_eq!(ema.len(), 4);
        assert!(!ema.is_empty());

        let mut frame = [0u8, 64, 128, 255];
        ema.apply_in_place(&mut frame);
        assert!(ema.has_history());
        assert_eq!(frame, [0, 64, 128, 255]);
    }

    #[test]
    fn small_flicker_is_damped_and_fast_motion_passes_through() {
        let mut ema = TemporalMaskEma::new(3);
        let mut first = [100u8, 100, 10];
        ema.apply_in_place(&mut first);

        // px 0: diff = 10/255 ≈ 0.039 < 0.08 -> beta = 0.45 -> 0.45*100 + 0.55*110 = 105.5 -> 106
        // px 1: diff = 55/255 ≈ 0.21569 (mid-range) -> partial blend strictly between 100 and 155
        // px 2: diff = 200/255 ≈ 0.784 > 0.35 -> beta = 0.0 -> instant pass-through 210
        let mut second = [110u8, 155, 210];
        ema.apply_in_place(&mut second);

        assert_eq!(second[0], 106);
        assert!(second[1] > 100 && second[1] < 155);
        assert_eq!(second[2], 210);
    }

    #[test]
    fn reset_and_resize_clear_history_without_stale_blending() {
        let mut ema = TemporalMaskEma::new(2);
        let mut f1 = [200u8, 200];
        ema.apply_in_place(&mut f1);

        ema.reset();
        assert!(!ema.has_history());
        let mut f2 = [20u8, 20];
        ema.apply_in_place(&mut f2);
        assert_eq!(f2, [20, 20]);

        let mut resized = [250u8, 100, 50];
        ema.apply_in_place(&mut resized);
        assert_eq!(ema.len(), 3);
        assert_eq!(resized, [250, 100, 50]);
    }

    #[test]
    fn steady_state_reuses_preallocated_buffer_capacity() {
        let mut ema = TemporalMaskEma::with_base_beta(64, BASE_BETA);
        let initial_cap = ema.prev.capacity();
        let mut frame = vec![128u8; 64];

        for i in 0..300u32 {
            frame.fill(((i * 3) % 255) as u8);
            ema.apply_in_place(&mut frame);
        }
        assert_eq!(ema.prev.capacity(), initial_cap);
    }

    #[test]
    fn with_base_beta_clamps_and_rejects_nan() {
        let nan_ema = TemporalMaskEma::with_base_beta(2, f32::NAN);
        assert_eq!(nan_ema.base_beta, BASE_BETA);

        let high = TemporalMaskEma::with_base_beta(2, 2.0);
        assert_eq!(high.base_beta, 1.0);

        let low = TemporalMaskEma::with_base_beta(2, -1.0);
        assert_eq!(low.base_beta, 0.0);
    }

    #[test]
    fn largest_component_removes_disconnected_island_and_keeps_adjacent_halo() {
        let w = 8;
        let h = 6;
        let mut mask = vec![0u8; w * h];
        // Main U-shaped component (tests union-find merging two provisional labels).
        for (x, y) in [(1, 1), (1, 2), (1, 3), (2, 3), (3, 3), (3, 2), (3, 1)] {
            mask[y * w + x] = 200;
        }
        // Adjacent soft halo pixel touching the main component (must stay).
        mask[1] = 16;
        // Detached chair island (must be cleared).
        mask[w + 6] = 180;
        mask[2 * w + 6] = 180;
        // Detached sub-threshold haze dust (must be cleared).
        mask[4 * w + 6] = 16;

        let mut filter = LargestComponentFilter::new(w * h);
        filter.apply_in_place(&mut mask, w, h);

        assert_eq!(mask[w + 1], 200);
        assert_eq!(mask[w + 3], 200);
        assert_eq!(mask[1], 16, "1 px soft halo adjacent to main stays");
        assert_eq!(mask[w + 6], 0, "disconnected island removed");
        assert_eq!(mask[2 * w + 6], 0, "disconnected island removed");
        assert_eq!(mask[4 * w + 6], 0, "isolated haze dust removed");
    }

    #[test]
    fn largest_component_handles_single_empty_and_zero_steady_state_alloc() {
        let w = 8;
        let h = 8;
        let mut filter = LargestComponentFilter::new(w * h);
        let caps = (
            filter.labels.capacity(),
            filter.parent.capacity(),
            filter.area.capacity(),
        );

        let mut empty = vec![0u8; w * h];
        filter.apply_in_place(&mut empty, w, h);
        assert!(empty.iter().all(|&v| v == 0));

        let mut single = vec![0u8; w * h];
        single[2 * w + 2] = 255;
        single[2 * w + 3] = 255;
        single[3 * w + 2] = 20;
        filter.apply_in_place(&mut single, w, h);
        assert_eq!(single[2 * w + 2], 255);
        assert_eq!(single[2 * w + 3], 255);
        assert_eq!(single[3 * w + 2], 20);

        let mut frame = vec![0u8; w * h];
        for i in 0..300u32 {
            frame.fill(0);
            frame[w + 1] = 255;
            frame[w + 2] = 255;
            frame[5 * w + 5] = if i % 2 == 0 { 180 } else { 0 };
            filter.apply_in_place(&mut frame, w, h);
        }
        assert_eq!(
            (
                filter.labels.capacity(),
                filter.parent.capacity(),
                filter.area.capacity()
            ),
            caps
        );
    }
}
