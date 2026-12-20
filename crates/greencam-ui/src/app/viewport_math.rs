//! Framework-blind on-preview gizmo geometry (M5 plan Task 5; spec §6.3).
//!
//! Pure functions over the frozen [`ViewportGizmo`] — no egui/winit types, so
//! `tests/ui_boundary_scan.rs` stays green and the math is unit-testable
//! headless. The frontend (Task 8) draws vector handles over the video rect,
//! converts pointer events with these helpers, and emits
//! [`UiCommand::UpdateLayerRect`] / `UiCommand::SelectLayer`
//! (`crate::app::command`).
//!
//! Coordinate conventions:
//! * gizmo `rect` is normalized `[x, y, w, h]` in **output space, y-down**;
//! * "preview space" is what the user sees in the video well — identical to
//!   output space unless the preview is mirrored, in which case X flips:
//!   `x_preview = 1 − x − w` (rect) / `1 − x` (point). Mirroring is an
//!   involution, so [`preview_rect_to_output`] is the same flip.

use crate::app::view_model::ViewportGizmo;

/// Which part of a gizmo the pointer grabbed: the body (move) or one of the
/// four corner handles (resize). Defined here because the frozen
/// [`ViewportGizmo`] predates it; the command layer only needs `instance_id`
/// + pos/size, never the handle itself.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GizmoHandle {
    /// Drag inside the rect → move the layer.
    Body,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl GizmoHandle {
    /// The four resize handles (body excluded), y-down output space.
    #[must_use]
    pub const fn corners() -> [Self; 4] {
        [
            Self::TopLeft,
            Self::TopRight,
            Self::BottomLeft,
            Self::BottomRight,
        ]
    }

    /// `[nx, ny]` offset of this handle from the rect origin (TopLeft =
    /// `[0, 0]`, BottomRight = `[1, 1]`, …); `None` for [`Self::Body`].
    #[must_use]
    pub const fn corner_uv(self) -> Option<[f32; 2]> {
        match self {
            Self::TopLeft => Some([0.0, 0.0]),
            Self::TopRight => Some([1.0, 0.0]),
            Self::BottomLeft => Some([0.0, 1.0]),
            Self::BottomRight => Some([1.0, 1.0]),
            Self::Body => None,
        }
    }
}

/// One hit result: which layer, and which part of it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GizmoHit {
    pub instance_id: u64,
    pub handle: GizmoHandle,
}

/// Default corner-handle hit radius in normalized output units (~10 px on a
/// 512-px-wide well). The frontend may pass its own (UI-scale aware) value.
#[must_use]
pub const fn default_handle_radius() -> f32 {
    0.02
}

/// Mirrors a rect's X when `mirrored` (`x → 1 − x − w`); identity otherwise.
/// Same flip back via [`preview_rect_to_output`] — mirroring is an involution.
#[must_use]
pub fn output_rect_to_preview(rect: [f32; 4], mirrored: bool) -> [f32; 4] {
    if mirrored {
        [1.0 - rect[0] - rect[2], rect[1], rect[2], rect[3]]
    } else {
        rect
    }
}

/// Inverse of [`output_rect_to_preview`]: preview-space rect → output-space.
#[must_use]
pub fn preview_rect_to_output(rect: [f32; 4], mirrored: bool) -> [f32; 4] {
    output_rect_to_preview(rect, mirrored)
}

/// Mirrors a point's X (`x → 1 − x`); identity otherwise.
#[must_use]
pub fn output_point_to_preview(point: [f32; 2], mirrored: bool) -> [f32; 2] {
    if mirrored {
        [1.0 - point[0], point[1]]
    } else {
        point
    }
}

/// Inverse of [`output_point_to_preview`]: preview-space point → output-space.
#[must_use]
pub fn preview_point_to_output(point: [f32; 2], mirrored: bool) -> [f32; 2] {
    output_point_to_preview(point, mirrored)
}

/// Foreground-first gizmo hit test for a pointer at `point_preview` (in the
/// preview widget's coordinates) on a `mirrored` well.
///
/// The compositor draws `config.layers` forward, so the **last** gizmo in
/// `gizmos` is frontmost: gizmos are scanned in reverse. Within one gizmo the
/// four corner handles (box test, `handle_radius` half-width in normalized
/// output units) beat the body. Returns the frontmost hit, if any.
#[must_use]
pub fn hit_test_gizmos(
    gizmos: &[ViewportGizmo],
    point_preview: [f32; 2],
    mirrored: bool,
    handle_radius: f32,
) -> Option<GizmoHit> {
    let p = preview_point_to_output(point_preview, mirrored);
    // Reverse = frontmost first (compositor draws forward).
    for gizmo in gizmos.iter().rev() {
        let [x, y, w, h] = gizmo.rect;
        for handle in GizmoHandle::corners() {
            let [nu, nv] = handle.corner_uv().expect("corner");
            let cx = x + nu * w;
            let cy = y + nv * h;
            if (p[0] - cx).abs() <= handle_radius && (p[1] - cy).abs() <= handle_radius {
                return Some(GizmoHit {
                    instance_id: gizmo.instance_id,
                    handle,
                });
            }
        }
        if (x..x + w).contains(&p[0]) && (y..y + h).contains(&p[1]) {
            return Some(GizmoHit {
                instance_id: gizmo.instance_id,
                handle: GizmoHandle::Body,
            });
        }
    }
    None
}

/// Applies one drag delta to `gizmo`, returning the new `[x, y, w, h]`
/// (output space) for [`crate::app::command::UiCommand::UpdateLayerRect`].
///
/// * [`GizmoHandle::Body`]: `pos += delta`, each axis clamped to
///   `[min_pos, max_pos]`; size untouched.
/// * Corner handles: the **opposite corner stays anchored**, the dragged edge
///   size clamps to `[min_size, max_size]` per axis. With
///   `aspect_locked == true && !unlock_aspect` the resize preserves the
///   rect's current aspect `a = w/h`: the dominant axis' clamped scale wins
///   and the other dimension is derived (`w = a·h` / `h = w / a`) inside the
///   aspect-compatible sub-interval of the size bounds. Since the current
///   rect itself satisfies the bounds, that interval is never empty and the
///   result always honors aspect + bounds simultaneously.
/// * A degenerate current rect (`w == 0` or `h == 0`) resizes freely (no
///   aspect to preserve) — no NaNs escape.
#[must_use]
pub fn apply_gizmo_drag(
    gizmo: &ViewportGizmo,
    handle: GizmoHandle,
    delta_output: [f32; 2],
    unlock_aspect: bool,
) -> [f32; 4] {
    let [x, y, w, h] = gizmo.rect;
    let Some([nu, nv]) = handle.corner_uv() else {
        // Body: translate, clamped per axis.
        return [
            clamp(x + delta_output[0], gizmo.min_pos[0], gizmo.max_pos[0]),
            clamp(y + delta_output[1], gizmo.min_pos[1], gizmo.max_pos[1]),
            w,
            h,
        ];
    };

    // Corner: raw per-axis size targets, then clamp.
    let dw = if nu == 0.0 {
        -delta_output[0]
    } else {
        delta_output[0]
    };
    let dh = if nv == 0.0 {
        -delta_output[1]
    } else {
        delta_output[1]
    };
    let mut new_w = clamp(w + dw, gizmo.min_size[0], gizmo.max_size[0]);
    let mut new_h = clamp(h + dh, gizmo.min_size[1], gizmo.max_size[1]);

    let locked = gizmo.aspect_locked && !unlock_aspect && w > 0.0 && h > 0.0;
    if locked {
        let a = w / h;
        // Dominant-axis scale from the (already clamped) raw targets.
        let scale = (new_w / w).max(new_h / h);
        // Aspect-compatible width interval: [max(wmin, a·hmin), min(wmax, a·hmax)].
        let w_lo = gizmo.min_size[0].max(a * gizmo.min_size[1]);
        let w_hi = gizmo.max_size[0].min(a * gizmo.max_size[1]);
        new_w = clamp(w * scale, w_lo, w_hi);
        new_h = new_w / a;
    }

    // Anchor = opposite corner; derive the new origin from the new size.
    let anchor_x = x + w; // right edge (anchored for left-corner drags)
    let anchor_y = y + h; // bottom edge (anchored for top-corner drags)
    let new_x = if nu == 0.0 { anchor_x - new_w } else { x };
    let new_y = if nv == 0.0 { anchor_y - new_h } else { y };
    [new_x, new_y, new_w, new_h]
}

fn clamp(v: f32, lo: f32, hi: f32) -> f32 {
    if lo > hi {
        // Degenerate bound (min > max): pin to `lo` so callers never NaN.
        lo
    } else {
        v.clamp(lo, hi)
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    fn gizmo(id: u64, rect: [f32; 4], locked: bool) -> ViewportGizmo {
        ViewportGizmo {
            instance_id: id,
            label: format!("layer {id}"),
            selected: false,
            rect,
            min_pos: [-0.5, -0.5],
            max_pos: [1.0, 1.0],
            min_size: [0.05, 0.05],
            max_size: [1.0, 1.0],
            aspect_locked: locked,
            pos_param_name: "position".into(),
            size_param_name: "size".into(),
        }
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    fn assert_rect_close(got: [f32; 4], want: [f32; 4]) {
        for (g, w) in got.iter().zip(want) {
            assert!(close(*g, w), "got {got:?}, want {want:?}");
        }
    }

    #[test]
    fn rect_conversions_flip_x_only_when_mirrored() {
        let rect = [0.25, 0.5, 0.2, 0.1];
        assert_rect_close(output_rect_to_preview(rect, false), rect);
        // x → 1 − x − w = 1 − 0.25 − 0.2 = 0.55.
        assert_rect_close(output_rect_to_preview(rect, true), [0.55, 0.5, 0.2, 0.1]);
        // Involution: flipping twice returns the original.
        let flipped = output_rect_to_preview(rect, true);
        assert_rect_close(preview_rect_to_output(flipped, true), rect);
        for (g, w) in preview_point_to_output([0.9, 0.1], true)
            .iter()
            .zip([0.1, 0.1])
        {
            assert!(close(*g, w));
        }
    }

    #[test]
    fn hit_test_is_foreground_first_and_mirror_aware() {
        // Back layer covers the whole well; front layer (drawn later by the
        // compositor) sits on top of its right half.
        let back = gizmo(7, [0.0, 0.0, 1.0, 1.0], false);
        let front = gizmo(9, [0.5, 0.25, 0.3, 0.3], false);
        let gizmos = [back, front];

        // Overlap region → frontmost (9), not back (7).
        let hit =
            hit_test_gizmos(&gizmos, [0.6, 0.4], false, default_handle_radius()).expect("hit");
        assert_eq!(hit.instance_id, 9);
        assert_eq!(hit.handle, GizmoHandle::Body);
        // Back-only region → 7.
        let hit =
            hit_test_gizmos(&gizmos, [0.2, 0.8], false, default_handle_radius()).expect("hit");
        assert_eq!(hit.instance_id, 7);
        // Mirrored well: preview x=0.4 maps to output x=0.6 → front layer.
        let hit = hit_test_gizmos(&gizmos, [0.4, 0.4], true, default_handle_radius()).expect("hit");
        assert_eq!(hit.instance_id, 9);
        // Outside everything → None.
        assert!(hit_test_gizmos(&[], [0.5, 0.5], false, default_handle_radius()).is_none());
    }

    #[test]
    fn corner_handles_beat_body_of_the_same_gizmo() {
        let g = gizmo(7, [0.2, 0.2, 0.4, 0.4], false);
        let gizmos = [g];
        let r = default_handle_radius();
        // TopLeft corner of the rect.
        let hit = hit_test_gizmos(&gizmos, [0.2, 0.2], false, r).expect("hit");
        assert_eq!(hit.handle, GizmoHandle::TopLeft);
        // BottomRight corner.
        let hit = hit_test_gizmos(&gizmos, [0.6, 0.6], false, r).expect("hit");
        assert_eq!(hit.handle, GizmoHandle::BottomRight);
        // Middle → body.
        let hit = hit_test_gizmos(&gizmos, [0.4, 0.4], false, r).expect("hit");
        assert_eq!(hit.handle, GizmoHandle::Body);
        // A front gizmo's corner beats a back gizmo's body (reverse scan).
        let back = gizmo(3, [0.0, 0.0, 1.0, 1.0], false);
        let front = gizmo(5, [0.3, 0.3, 0.2, 0.2], false);
        let pair = [back, front];
        let hit = hit_test_gizmos(&pair, [0.35, 0.4], false, r).expect("hit");
        assert_eq!(hit.instance_id, 5);
        assert_eq!(hit.handle, GizmoHandle::Body);
        // Front gizmo's BottomRight corner (0.5, 0.5) beats back's body.
        let hit = hit_test_gizmos(&pair, [0.5, 0.5], false, r).expect("hit");
        assert_eq!(hit.instance_id, 5);
        assert_eq!(hit.handle, GizmoHandle::BottomRight);
    }

    #[test]
    fn body_drag_clamps_position_to_gizmo_bounds() {
        let g = gizmo(7, [0.4, 0.4, 0.2, 0.2], false);
        // Huge positive delta → clamped to max_pos.
        let r = apply_gizmo_drag(&g, GizmoHandle::Body, [10.0, 10.0], false);
        assert_rect_close(r, [1.0, 1.0, 0.2, 0.2]);
        // Huge negative delta → clamped to min_pos (negative allowed).
        let r = apply_gizmo_drag(&g, GizmoHandle::Body, [-10.0, -10.0], false);
        assert_rect_close(r, [-0.5, -0.5, 0.2, 0.2]);
        // Small delta passes through, size untouched.
        let r = apply_gizmo_drag(&g, GizmoHandle::Body, [0.05, -0.1], false);
        assert_rect_close(r, [0.45, 0.3, 0.2, 0.2]);
    }

    #[test]
    fn unlocked_corner_resize_clamps_size_and_anchors_opposite_corner() {
        let g = gizmo(7, [0.2, 0.2, 0.4, 0.4], false);
        // Shrink via TopLeft: right/bottom edges anchor; w/h clamp at min_size.
        let r = apply_gizmo_drag(&g, GizmoHandle::TopLeft, [10.0, 10.0], false);
        assert_rect_close(r, [0.55, 0.55, 0.05, 0.05]);
        // Grow via BottomRight beyond max_size: origin stays put.
        let g2 = gizmo(7, [0.1, 0.1, 0.3, 0.3], false);
        let r = apply_gizmo_drag(&g2, GizmoHandle::BottomRight, [10.0, 10.0], false);
        assert_rect_close(r, [0.1, 0.1, 1.0, 1.0]);
        // TopRight with a gentle grow: left edge + bottom edge anchor.
        let r = apply_gizmo_drag(&g2, GizmoHandle::TopRight, [0.2, -0.1], false);
        assert_rect_close(r, [0.1, 0.0, 0.5, 0.4]);
    }

    #[test]
    fn aspect_locked_corner_resize_preserves_aspect_and_bounds() {
        // 2:1 rect with room to grow/shrink.
        let g = gizmo(7, [0.2, 0.2, 0.4, 0.2], true);
        // Uniform-ish shrink: aspect stays 2.0.
        let r = apply_gizmo_drag(&g, GizmoHandle::BottomRight, [-0.1, -0.1], false);
        assert!(close(r[2] / r[3], 2.0), "aspect broken: {r:?}");
        // Anisotropic delta: dominant axis wins, aspect still exact.
        let r = apply_gizmo_drag(&g, GizmoHandle::BottomRight, [0.3, 0.0], false);
        assert!(close(r[2] / r[3], 2.0), "aspect broken: {r:?}");
        // Extreme grow: clamped by max_size while aspect holds.
        let r = apply_gizmo_drag(&g, GizmoHandle::BottomRight, [10.0, 10.0], false);
        assert!(close(r[2] / r[3], 2.0), "aspect broken: {r:?}");
        assert!(
            r[2] <= 1.0 + 1e-4 && r[3] <= 1.0 + 1e-4,
            "max broken: {r:?}"
        );
        // Extreme shrink: min_size floor respected with aspect.
        let r = apply_gizmo_drag(&g, GizmoHandle::BottomRight, [-10.0, -10.0], false);
        assert!(close(r[2] / r[3], 2.0), "aspect broken: {r:?}");
        assert!(
            r[2] >= 0.05 - 1e-4 && r[3] >= 0.05 - 1e-4,
            "min broken: {r:?}"
        );
        // Aspect-compatible interval check: tall 1:4 rect, width-bound min.
        let tall = gizmo(8, [0.4, 0.1, 0.1, 0.4], true);
        let r = apply_gizmo_drag(&tall, GizmoHandle::BottomRight, [1.0, 0.0], false);
        assert!(close(r[2] / r[3], 0.25), "aspect broken: {r:?}");
        // unlock_aspect overrides the lock: free per-axis clamp.
        let r = apply_gizmo_drag(&g, GizmoHandle::BottomRight, [0.3, 0.0], true);
        assert!(!close(r[2] / r[3], 2.0), "unlock should free the axes");
        assert!(
            close(r[2], 0.7) && close(r[3], 0.2),
            "unlocked result {r:?}"
        );
    }

    #[test]
    fn degenerate_rect_resizes_without_nans() {
        let flat = gizmo(7, [0.2, 0.2, 0.4, 0.0], true);
        let r = apply_gizmo_drag(&flat, GizmoHandle::BottomRight, [0.1, 0.1], false);
        for v in r {
            assert!(v.is_finite(), "NaN escaped: {r:?}");
        }
        let zero = gizmo(7, [0.5, 0.5, 0.0, 0.0], true);
        let r = apply_gizmo_drag(&zero, GizmoHandle::TopLeft, [0.1, 0.1], false);
        for v in r {
            assert!(v.is_finite(), "NaN escaped: {r:?}");
        }
    }
}
