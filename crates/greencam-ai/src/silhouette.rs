//! Zero-allocation compact 64x36 silhouette extractor for Tier-2 interactive plugins.

use greencam_core::{
    LetterboxUv, MaskFormat, SilhouetteFrame, SilhouetteSummary, SILHOUETTE_GRID_H,
    SILHOUETTE_GRID_LEN, SILHOUETTE_GRID_W,
};

const ACTIVE_ALPHA_THRESHOLD: u8 = 128;

/// Downscales a live matting mask into a compact 64x36 [`SilhouetteFrame`] and tracks
/// frame-to-frame L1 motion energy without heap allocation.
pub struct SilhouetteExtractor {
    prev_grid: [u8; SILHOUETTE_GRID_LEN],
    has_prev: bool,
}

impl Default for SilhouetteExtractor {
    fn default() -> Self {
        Self::new()
    }
}

impl SilhouetteExtractor {
    /// Creates an extractor with cleared motion history.
    pub const fn new() -> Self {
        Self {
            prev_grid: [0u8; SILHOUETTE_GRID_LEN],
            has_prev: false,
        }
    }

    /// Clears previous-frame history so the next extracted frame reports `motion_energy == 0.0`.
    pub fn reset(&mut self) {
        self.prev_grid.fill(0);
        self.has_prev = false;
    }

    /// Downscales `mask_bytes` strictly inside `uv_rect` (un-padding letterbox into y-down
    /// normalized output-preset UV space, row 0 = top) into `out` via a 2x2 box average.
    ///
    /// Performs zero heap allocations. If the mask dimensions are zero, `uv_rect` is non-finite,
    /// or `mask_bytes` is shorter than required for `format`, writes an invalid zeroed frame
    /// without mutating previous-frame history.
    #[allow(clippy::too_many_arguments)]
    pub fn extract_into(
        &mut self,
        mask_bytes: &[u8],
        width: u32,
        height: u32,
        format: MaskFormat,
        uv_rect: LetterboxUv,
        pts_ns: u64,
        out: &mut SilhouetteFrame,
    ) {
        let stride = match format {
            MaskFormat::AlphaR8 => 1usize,
            MaskFormat::FgrAlphaRgba8 => 4usize,
        };
        let alpha_offset = match format {
            MaskFormat::AlphaR8 => 0usize,
            MaskFormat::FgrAlphaRgba8 => 3usize,
        };

        let Some(pixels) = (width as usize).checked_mul(height as usize) else {
            write_invalid(out, pts_ns);
            return;
        };
        let Some(required_bytes) = pixels.checked_mul(stride) else {
            write_invalid(out, pts_ns);
            return;
        };

        if width == 0
            || height == 0
            || mask_bytes.len() < required_bytes
            || !uv_rect.u0.is_finite()
            || !uv_rect.v0.is_finite()
            || !uv_rect.du.is_finite()
            || !uv_rect.dv.is_finite()
        {
            write_invalid(out, pts_ns);
            return;
        }

        let w_usize = width as usize;
        let w_f = width as f32;
        let h_f = height as f32;
        let max_w_idx = (width - 1) as isize;
        let max_h_idx = (height - 1) as isize;

        let (rect_min_x, rect_max_x) = axis_bounds(uv_rect.u0, uv_rect.du, w_f, max_w_idx);
        let (rect_min_y, rect_max_y) = axis_bounds(uv_rect.v0, uv_rect.dv, h_f, max_h_idx);

        let inv_gw = 1.0f32 / SILHOUETTE_GRID_W as f32;
        let inv_gh = 1.0f32 / SILHOUETTE_GRID_H as f32;

        let mut active_count: u32 = 0;
        let mut min_u = f32::INFINITY;
        let mut min_v = f32::INFINITY;
        let mut max_u = f32::NEG_INFINITY;
        let mut max_v = f32::NEG_INFINITY;
        let mut alpha_sum: f64 = 0.0;
        let mut weighted_u: f64 = 0.0;
        let mut weighted_v: f64 = 0.0;
        let mut l1_diff_sum: u64 = 0;

        for gy in 0..SILHOUETTE_GRID_H {
            let v = (gy as f32 + 0.5) * inv_gh;
            let mv = uv_rect.v0 + v * uv_rect.dv;
            let y0 = (mv * h_f - 0.5).floor() as isize;
            let y1 = y0 + 1;
            let cy0 = y0.clamp(rect_min_y, rect_max_y) as usize;
            let cy1 = y1.clamp(rect_min_y, rect_max_y) as usize;
            let row0 = cy0 * w_usize;
            let row1 = cy1 * w_usize;
            let grid_row = gy * SILHOUETTE_GRID_W;

            for gx in 0..SILHOUETTE_GRID_W {
                let u = (gx as f32 + 0.5) * inv_gw;
                let mu = uv_rect.u0 + u * uv_rect.du;
                let x0 = (mu * w_f - 0.5).floor() as isize;
                let x1 = x0 + 1;
                let cx0 = x0.clamp(rect_min_x, rect_max_x) as usize;
                let cx1 = x1.clamp(rect_min_x, rect_max_x) as usize;

                let s00 = mask_bytes[(row0 + cx0) * stride + alpha_offset] as u32;
                let s10 = mask_bytes[(row0 + cx1) * stride + alpha_offset] as u32;
                let s01 = mask_bytes[(row1 + cx0) * stride + alpha_offset] as u32;
                let s11 = mask_bytes[(row1 + cx1) * stride + alpha_offset] as u32;
                let avg = ((s00 + s10 + s01 + s11 + 2) >> 2) as u8;

                let idx = grid_row + gx;
                out.grid[idx] = avg;

                if avg >= ACTIVE_ALPHA_THRESHOLD {
                    active_count += 1;
                    if u < min_u {
                        min_u = u;
                    }
                    if v < min_v {
                        min_v = v;
                    }
                    if u > max_u {
                        max_u = u;
                    }
                    if v > max_v {
                        max_v = v;
                    }
                }

                let a = avg as f64;
                alpha_sum += a;
                weighted_u += a * u as f64;
                weighted_v += a * v as f64;

                if self.has_prev {
                    l1_diff_sum += u64::from(avg.abs_diff(self.prev_grid[idx]));
                }
            }
        }

        let coverage = active_count as f32 / SILHOUETTE_GRID_LEN as f32;
        let bbox_uv = if active_count > 0 {
            [min_u, min_v, max_u, max_v]
        } else {
            [0.0; 4]
        };
        let centroid_uv = if alpha_sum > 0.0 {
            [
                (weighted_u / alpha_sum) as f32,
                (weighted_v / alpha_sum) as f32,
            ]
        } else {
            [0.5, 0.5]
        };
        let motion_energy = if self.has_prev {
            l1_diff_sum as f32 / (SILHOUETTE_GRID_LEN as f32 * 255.0)
        } else {
            0.0
        };

        out.summary = SilhouetteSummary {
            valid: 1,
            coverage,
            bbox_uv,
            centroid_uv,
            motion_energy,
            grid_width: SILHOUETTE_GRID_W as u32,
            grid_height: SILHOUETTE_GRID_H as u32,
            _pad: 0,
            pts_ns,
        };

        self.prev_grid.copy_from_slice(&out.grid);
        self.has_prev = true;
    }
}

#[inline]
fn axis_bounds(origin: f32, span: f32, size_f: f32, max_idx: isize) -> (isize, isize) {
    let end = origin + span;
    let (lo, hi) = if origin <= end {
        (origin, end)
    } else {
        (end, origin)
    };
    let min_i = (lo * size_f).floor().clamp(0.0, max_idx as f32) as isize;
    let max_i = ((hi * size_f).ceil() - 1.0).clamp(0.0, max_idx as f32) as isize;
    (min_i, max_i.max(min_i))
}

#[inline]
fn write_invalid(out: &mut SilhouetteFrame, pts_ns: u64) {
    out.grid.fill(0);
    out.summary = SilhouetteSummary {
        valid: 0,
        pts_ns,
        ..SilhouetteSummary::default()
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    const FULL_UV: LetterboxUv = LetterboxUv {
        u0: 0.0,
        v0: 0.0,
        du: 1.0,
        dv: 1.0,
    };

    fn make_circle_r8(width: u32, height: u32, cx: f32, cy: f32, radius: f32) -> Vec<u8> {
        let mut buf = vec![0u8; (width * height) as usize];
        let r2 = radius * radius;
        for y in 0..height {
            for x in 0..width {
                let u = (x as f32 + 0.5) / width as f32;
                let v = (y as f32 + 0.5) / height as f32;
                let dx = u - cx;
                let dy = v - cy;
                if dx * dx + dy * dy <= r2 {
                    buf[(y * width + x) as usize] = 255;
                }
            }
        }
        buf
    }

    fn r8_to_fgr_rgba8(alpha: &[u8]) -> Vec<u8> {
        let mut rgba = Vec::with_capacity(alpha.len() * 4);
        for (i, &a) in alpha.iter().enumerate() {
            // Distinct non-alpha RGB noise verifies we only sample channel 3.
            rgba.push(((i * 37) % 255) as u8);
            rgba.push(((i * 73) % 255) as u8);
            rgba.push(((i * 113) % 255) as u8);
            rgba.push(a);
        }
        rgba
    }

    #[test]
    fn alpha_r8_and_fgr_alpha_rgba8_produce_identical_output() {
        let mask_r8 = make_circle_r8(128, 72, 0.35, 0.6, 0.18);
        let mask_rgba = r8_to_fgr_rgba8(&mask_r8);

        let mut ext_r8 = SilhouetteExtractor::new();
        let mut ext_rgba = SilhouetteExtractor::new();
        let mut out_r8 = SilhouetteFrame::default();
        let mut out_rgba = SilhouetteFrame::default();

        ext_r8.extract_into(
            &mask_r8,
            128,
            72,
            MaskFormat::AlphaR8,
            FULL_UV,
            42,
            &mut out_r8,
        );
        ext_rgba.extract_into(
            &mask_rgba,
            128,
            72,
            MaskFormat::FgrAlphaRgba8,
            FULL_UV,
            42,
            &mut out_rgba,
        );

        assert_eq!(out_r8, out_rgba);
        assert_eq!(out_r8.summary.valid, 1);
        assert_eq!(out_r8.summary.pts_ns, 42);
        assert_eq!(out_r8.summary.grid_width, SILHOUETTE_GRID_W as u32);
        assert_eq!(out_r8.summary.grid_height, SILHOUETTE_GRID_H as u32);
        assert_eq!(out_r8.summary.motion_energy, 0.0);
    }

    #[test]
    fn circle_geometry_matches_expected_coverage_bbox_and_centroid() {
        let (cx, cy, r) = (0.3, 0.7, 0.15);
        // Use square mask so circle area is pi * r^2 in normalized UV space.
        let mask = make_circle_r8(256, 256, cx, cy, r);
        let mut ext = SilhouetteExtractor::new();
        let mut out = SilhouetteFrame::default();

        ext.extract_into(&mask, 256, 256, MaskFormat::AlphaR8, FULL_UV, 100, &mut out);

        let expected_area = std::f32::consts::PI * r * r;
        assert!(
            (out.summary.coverage - expected_area).abs() < 0.01,
            "coverage {} vs expected {}",
            out.summary.coverage,
            expected_area
        );
        assert!((out.summary.centroid_uv[0] - cx).abs() < 0.02);
        assert!((out.summary.centroid_uv[1] - cy).abs() < 0.02);
        assert!((out.summary.bbox_uv[0] - (cx - r)).abs() < 0.025);
        assert!((out.summary.bbox_uv[1] - (cy - r)).abs() < 0.035);
        assert!((out.summary.bbox_uv[2] - (cx + r)).abs() < 0.025);
        assert!((out.summary.bbox_uv[3] - (cy + r)).abs() < 0.035);
    }

    #[test]
    fn letterbox_uv_unpads_and_ignores_outside_bars() {
        let width = 64u32;
        let height = 64u32;
        let mut mask = vec![0u8; (width * height) as usize];
        // Fill top and bottom letterbox bars (y < 16 and y >= 48) with 255.
        for y in 0..height {
            if !(16..48).contains(&y) {
                for x in 0..width {
                    mask[(y * width + x) as usize] = 255;
                }
            }
        }
        let uv_rect = LetterboxUv {
            u0: 0.0,
            v0: 0.25,
            du: 1.0,
            dv: 0.5,
        };

        let mut ext = SilhouetteExtractor::new();
        let mut out = SilhouetteFrame::default();
        ext.extract_into(
            &mask,
            width,
            height,
            MaskFormat::AlphaR8,
            uv_rect,
            1,
            &mut out,
        );

        assert_eq!(out.summary.valid, 1);
        assert_eq!(out.summary.coverage, 0.0);
        assert_eq!(out.summary.bbox_uv, [0.0; 4]);
        assert_eq!(out.summary.centroid_uv, [0.5, 0.5]);
        assert!(out.grid.iter().all(|&v| v == 0));

        // Now paint only the top-left quadrant inside the active letterbox region.
        for y in 16..32 {
            for x in 0..32 {
                mask[(y * width + x) as usize] = 255;
            }
        }
        ext.extract_into(
            &mask,
            width,
            height,
            MaskFormat::AlphaR8,
            uv_rect,
            2,
            &mut out,
        );

        assert!((out.summary.coverage - 0.25).abs() < 0.02);
        // Row 0 = top of output frame; active quadrant must be in top-left.
        assert!(out.grid[0] == 255);
        assert!(out.grid[SILHOUETTE_GRID_LEN - 1] == 0);
        assert!((out.summary.centroid_uv[0] - 0.25).abs() < 0.02);
        assert!((out.summary.centroid_uv[1] - 0.25).abs() < 0.02);
        assert!(out.summary.motion_energy > 0.2);
    }

    #[test]
    fn static_moving_and_reset_motion_energy() {
        let m1 = make_circle_r8(128, 72, 0.25, 0.5, 0.15);
        let m2 = make_circle_r8(128, 72, 0.75, 0.5, 0.15);
        let mut ext = SilhouetteExtractor::new();
        let mut out = SilhouetteFrame::default();

        // First frame has no history.
        ext.extract_into(&m1, 128, 72, MaskFormat::AlphaR8, FULL_UV, 1, &mut out);
        assert_eq!(out.summary.motion_energy, 0.0);

        // Identical second frame produces zero motion energy.
        ext.extract_into(&m1, 128, 72, MaskFormat::AlphaR8, FULL_UV, 2, &mut out);
        assert_eq!(out.summary.motion_energy, 0.0);

        // Moved circle produces positive motion energy.
        ext.extract_into(&m2, 128, 72, MaskFormat::AlphaR8, FULL_UV, 3, &mut out);
        assert!(out.summary.motion_energy > 0.05);

        // Reset clears history so the next frame (even different) reports 0.0.
        ext.reset();
        ext.extract_into(&m1, 128, 72, MaskFormat::AlphaR8, FULL_UV, 4, &mut out);
        assert_eq!(out.summary.motion_energy, 0.0);
    }

    #[test]
    fn empty_or_undersized_mask_outputs_invalid_frame_without_clobbering_history() {
        let m1 = vec![255u8; 64 * 36];
        let mut ext = SilhouetteExtractor::new();
        let mut out = SilhouetteFrame::default();

        ext.extract_into(&m1, 64, 36, MaskFormat::AlphaR8, FULL_UV, 10, &mut out);
        assert_eq!(out.summary.valid, 1);

        ext.extract_into(&[], 64, 36, MaskFormat::AlphaR8, FULL_UV, 20, &mut out);
        assert_eq!(out.summary.valid, 0);
        assert_eq!(out.summary.pts_ns, 20);
        assert_eq!(out.summary.coverage, 0.0);
        assert_eq!(out.summary.centroid_uv, [0.5, 0.5]);
        assert!(out.grid.iter().all(|&v| v == 0));

        // Previous history remained intact, so an identical mask still reports 0.0.
        ext.extract_into(&m1, 64, 36, MaskFormat::AlphaR8, FULL_UV, 30, &mut out);
        assert_eq!(out.summary.valid, 1);
        assert_eq!(out.summary.motion_energy, 0.0);
    }
}
