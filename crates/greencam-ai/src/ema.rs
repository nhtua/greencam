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
}
