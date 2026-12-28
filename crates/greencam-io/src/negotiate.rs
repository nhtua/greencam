//! Pure, OS-free capture mode ranking and negotiated format validation
//! (V4L2 and AVFoundation share the AM-33 ranking; spec §5.1). No `target_os`
//! cfg: its unit tests run on every OS (spec §4.1).

use std::cmp::Reverse;

use greencam_core::{CaptureReq, FrameFormat, FrameLayout, HostError, YuvColorSpace, YuvRange};

use crate::RawCaptureFormat;

/// Candidate capture mode enumerated from V4L2 format/size/interval ioctls.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CaptureModeCandidate {
    pub format: RawCaptureFormat,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

fn preferred_format_order(preferred: &[FrameFormat], prefer_mjpg: bool) -> Vec<RawCaptureFormat> {
    let mut order: Vec<RawCaptureFormat> = preferred
        .iter()
        .copied()
        .filter_map(RawCaptureFormat::from_frame_format)
        .collect();
    // Finding 17 (AM-33): an explicit MJPG preference lifts MJPG ahead of the
    // raw formats — many cameras only expose MJPG at high resolution/fps. The
    // default (`prefer_mjpg == false`) keeps MJPG as the last-resort fallback.
    if prefer_mjpg {
        order.retain(|&fmt| fmt != RawCaptureFormat::Mjpg);
        order.insert(0, RawCaptureFormat::Mjpg);
        return order;
    }
    if order.is_empty() {
        order.extend([
            RawCaptureFormat::Nv12,
            RawCaptureFormat::Yuyv,
            RawCaptureFormat::Mjpg,
        ]);
    } else if !order.contains(&RawCaptureFormat::Mjpg) {
        order.push(RawCaptureFormat::Mjpg);
    }
    order
}

fn candidate_rank_key(
    req: &CaptureReq,
    format_order: &[RawCaptureFormat],
    candidate: &CaptureModeCandidate,
) -> (u8, u64, u8, Reverse<u32>, usize, u32, Reverse<u32>) {
    let (res_tier, area_delta) = if candidate.width == req.width && candidate.height == req.height {
        (0_u8, 0_u64)
    } else {
        let cand_area = u64::from(candidate.width) * u64::from(candidate.height);
        let req_area = u64::from(req.width) * u64::from(req.height);
        let delta = cand_area.abs_diff(req_area);
        let same_aspect = req.width > 0
            && req.height > 0
            && candidate.width > 0
            && candidate.height > 0
            && u64::from(candidate.width) * u64::from(req.height)
                == u64::from(candidate.height) * u64::from(req.width);
        if same_aspect {
            (1_u8, delta)
        } else {
            (2_u8, delta)
        }
    };

    let fps_tier = if candidate.fps >= req.fps {
        0_u8
    } else if req.fps >= 30 && candidate.fps >= 30 {
        1_u8
    } else {
        2_u8
    };
    let tier2_fps = if fps_tier == 2 {
        Reverse(candidate.fps)
    } else {
        Reverse(0)
    };

    let format_rank = format_order
        .iter()
        .position(|&fmt| fmt == candidate.format)
        .unwrap_or(usize::MAX);

    let fps_diff = candidate.fps.abs_diff(req.fps);
    (
        res_tier,
        area_delta,
        fps_tier,
        tier2_fps,
        format_rank,
        fps_diff,
        Reverse(candidate.fps),
    )
}

/// Deterministically ranks enumerated capture mode candidates against `req`.
pub fn rank_candidates(
    req: &CaptureReq,
    candidates: &[CaptureModeCandidate],
) -> Vec<CaptureModeCandidate> {
    let format_order = preferred_format_order(&req.preferred_formats, req.prefer_mjpg);
    let mut ranked = candidates.to_vec();
    ranked.sort_by_key(|candidate| candidate_rank_key(req, &format_order, candidate));
    ranked
}

/// Converts a V4L2 discrete frame interval (`numerator / denominator` seconds) to FPS.
/// Returns `None` when `numerator == 0` or the resulting FPS is `0`.
pub const fn discrete_interval_to_fps(numerator: u32, denominator: u32) -> Option<u32> {
    if numerator == 0 {
        return None;
    }
    let fps = denominator / numerator;
    if fps == 0 {
        None
    } else {
        Some(fps)
    }
}

/// Converts a V4L2 stepwise/continuous frame-interval range `[min_interval, max_interval]`
/// into an inclusive FPS range `(min_fps, max_fps)`.
///
/// Returns `None` if either numerator is `0` or the maximum FPS is `0`.
pub fn interval_to_fps_range(
    min_num: u32,
    min_den: u32,
    max_num: u32,
    max_den: u32,
) -> Option<(u32, u32)> {
    if min_num == 0 || max_num == 0 {
        return None;
    }
    let a = min_den / min_num;
    let b = max_den / max_num;
    let max_fps = a.max(b);
    if max_fps == 0 {
        return None;
    }
    let min_fps = a.min(b).max(1);
    Some((min_fps, max_fps))
}

/// Clamps `req_fps` into the inclusive `[min_fps, max_fps]` range.
pub fn clamp_fps_to_range(req_fps: u32, min_fps: u32, max_fps: u32) -> u32 {
    let (lo, hi) = if min_fps <= max_fps {
        (min_fps, max_fps)
    } else {
        (max_fps, min_fps)
    };
    req_fps.clamp(lo, hi)
}

fn validate_raw_layout(
    width: u32,
    height: u32,
    bytesperline: u32,
    format: FrameFormat,
) -> Result<FrameLayout, HostError> {
    let layout = FrameLayout {
        width,
        height,
        stride_bytes: bytesperline,
        format,
    };
    if !layout.stride_is_valid() {
        return Err(HostError::DeviceLost);
    }
    Ok(layout)
}

/// Validates driver-returned `VIDIOC_S_FMT` geometry and stride and maps color space.
pub fn validate_negotiated_format(
    format: RawCaptureFormat,
    width: u32,
    height: u32,
    bytesperline: u32,
    sizeimage: u32,
) -> Result<(FrameLayout, YuvColorSpace), HostError> {
    if width == 0 || height == 0 {
        return Err(HostError::DeviceLost);
    }

    match format {
        RawCaptureFormat::Mjpg => {
            if sizeimage == 0 {
                return Err(HostError::DeviceLost);
            }
            let stride_bytes = width.checked_mul(2).ok_or(HostError::DeviceLost)?;
            let layout = FrameLayout {
                width,
                height,
                stride_bytes,
                format: FrameFormat::Yuyv,
            };
            Ok((layout, YuvColorSpace::for_mjpeg_jfif(height)))
        }
        RawCaptureFormat::Yuyv => {
            let layout = validate_raw_layout(width, height, bytesperline, FrameFormat::Yuyv)?;
            Ok((layout, YuvColorSpace::for_raw_yuv(height)))
        }
        RawCaptureFormat::Nv12 => {
            let layout = validate_raw_layout(width, height, bytesperline, FrameFormat::Nv12)?;
            Ok((layout, YuvColorSpace::for_raw_yuv(height)))
        }
        RawCaptureFormat::Rgba8 => {
            let layout = validate_raw_layout(width, height, bytesperline, FrameFormat::Rgba8Unorm)?;
            Ok((layout, YuvColorSpace::default()))
        }
        RawCaptureFormat::Rgb32 => {
            let layout = validate_raw_layout(width, height, bytesperline, FrameFormat::Bgra8Unorm)?;
            Ok((layout, YuvColorSpace::default()))
        }
        // macOS `420v` / `420f` (spec §5.3): NV12 bytes, limited / full range.
        RawCaptureFormat::Fmt420v => {
            let layout = validate_raw_layout(width, height, bytesperline, FrameFormat::Nv12)?;
            Ok((layout, YuvColorSpace::for_raw_yuv(height)))
        }
        RawCaptureFormat::Fmt420y => {
            let layout = validate_raw_layout(width, height, bytesperline, FrameFormat::Nv12)?;
            let color = YuvColorSpace {
                range: YuvRange::Full,
                ..YuvColorSpace::for_raw_yuv(height)
            };
            Ok((layout, color))
        }
    }
}

#[cfg(test)]
mod tests {
    use greencam_core::{CaptureReq, FrameFormat, FrameLayout, HostError, YuvColorSpace, YuvRange};

    use super::*;

    fn base_req(
        width: u32,
        height: u32,
        fps: u32,
        preferred_formats: Vec<FrameFormat>,
    ) -> CaptureReq {
        CaptureReq {
            device_id: None,
            width,
            height,
            fps,
            preferred_formats,
            prefer_mjpg: false,
        }
    }

    fn cand(format: RawCaptureFormat, width: u32, height: u32, fps: u32) -> CaptureModeCandidate {
        CaptureModeCandidate {
            format,
            width,
            height,
            fps,
        }
    }

    #[test]
    fn rank_prefers_exact_then_aspect_then_smallest_area_delta() {
        let req = base_req(1920, 1080, 30, vec![]);
        let input = [
            cand(RawCaptureFormat::Nv12, 640, 480, 30),
            cand(RawCaptureFormat::Nv12, 1600, 1200, 30),
            cand(RawCaptureFormat::Nv12, 2560, 1440, 30),
            cand(RawCaptureFormat::Nv12, 1280, 720, 30),
            cand(RawCaptureFormat::Nv12, 1920, 1080, 30),
        ];

        let ranked = rank_candidates(&req, &input);
        assert_eq!(
            ranked,
            vec![
                cand(RawCaptureFormat::Nv12, 1920, 1080, 30),
                cand(RawCaptureFormat::Nv12, 1280, 720, 30),
                cand(RawCaptureFormat::Nv12, 2560, 1440, 30),
                cand(RawCaptureFormat::Nv12, 1600, 1200, 30),
                cand(RawCaptureFormat::Nv12, 640, 480, 30),
            ]
        );
    }

    #[test]
    fn rank_avoids_usb2_5fps_yuyv_trap_with_60fps_or_30fps_mjpg() {
        let req_30 = base_req(1920, 1080, 30, vec![FrameFormat::Nv12, FrameFormat::Yuyv]);
        let input = [
            cand(RawCaptureFormat::Yuyv, 1920, 1080, 5),
            cand(RawCaptureFormat::Mjpg, 1920, 1080, 60),
        ];
        let ranked = rank_candidates(&req_30, &input);
        assert_eq!(ranked[0], cand(RawCaptureFormat::Mjpg, 1920, 1080, 60));

        // When requesting 60 fps, 30 fps Mjpg (Tier 1: >= 30) still beats 5 fps raw Yuyv (Tier 2).
        let req_60 = base_req(1920, 1080, 60, vec![FrameFormat::Nv12, FrameFormat::Yuyv]);
        let input_60 = [
            cand(RawCaptureFormat::Yuyv, 1920, 1080, 5),
            cand(RawCaptureFormat::Mjpg, 1920, 1080, 30),
        ];
        let ranked_60 = rank_candidates(&req_60, &input_60);
        assert_eq!(ranked_60[0], cand(RawCaptureFormat::Mjpg, 1920, 1080, 30));
    }

    #[test]
    fn rank_fps_tier2_prefers_highest_below_request() {
        let req = base_req(1920, 1080, 30, vec![FrameFormat::Yuyv]);
        let input = [
            cand(RawCaptureFormat::Yuyv, 1920, 1080, 5),
            cand(RawCaptureFormat::Mjpg, 1920, 1080, 24),
            cand(RawCaptureFormat::Yuyv, 1920, 1080, 15),
        ];
        let ranked = rank_candidates(&req, &input);
        assert_eq!(
            ranked,
            vec![
                cand(RawCaptureFormat::Mjpg, 1920, 1080, 24),
                cand(RawCaptureFormat::Yuyv, 1920, 1080, 15),
                cand(RawCaptureFormat::Yuyv, 1920, 1080, 5),
            ]
        );
    }

    #[test]
    fn rank_respects_preferred_formats_default_and_custom_plus_mjpg_fallback() {
        // Empty preferred_formats defaults to [Nv12, Yuyv, Mjpg].
        let req_default = base_req(1280, 720, 30, vec![]);
        let input = [
            cand(RawCaptureFormat::Rgba8, 1280, 720, 30),
            cand(RawCaptureFormat::Mjpg, 1280, 720, 30),
            cand(RawCaptureFormat::Yuyv, 1280, 720, 30),
            cand(RawCaptureFormat::Nv12, 1280, 720, 30),
        ];
        assert_eq!(
            rank_candidates(&req_default, &input),
            vec![
                cand(RawCaptureFormat::Nv12, 1280, 720, 30),
                cand(RawCaptureFormat::Yuyv, 1280, 720, 30),
                cand(RawCaptureFormat::Mjpg, 1280, 720, 30),
                cand(RawCaptureFormat::Rgba8, 1280, 720, 30),
            ]
        );

        // Unmapped-only preferred_formats [PlanarYuv420] also falls back to default [Nv12, Yuyv, Mjpg].
        let req_unmapped = base_req(1280, 720, 30, vec![FrameFormat::PlanarYuv420]);
        assert_eq!(
            rank_candidates(&req_unmapped, &input),
            vec![
                cand(RawCaptureFormat::Nv12, 1280, 720, 30),
                cand(RawCaptureFormat::Yuyv, 1280, 720, 30),
                cand(RawCaptureFormat::Mjpg, 1280, 720, 30),
                cand(RawCaptureFormat::Rgba8, 1280, 720, 30),
            ]
        );

        // Custom preference [Rgba8Unorm, Yuyv] maps to [Rgba8, Yuyv, Mjpg].
        let req_custom = base_req(
            1280,
            720,
            30,
            vec![FrameFormat::Rgba8Unorm, FrameFormat::Yuyv],
        );
        assert_eq!(
            rank_candidates(&req_custom, &input),
            vec![
                cand(RawCaptureFormat::Rgba8, 1280, 720, 30),
                cand(RawCaptureFormat::Yuyv, 1280, 720, 30),
                cand(RawCaptureFormat::Mjpg, 1280, 720, 30),
                cand(RawCaptureFormat::Nv12, 1280, 720, 30),
            ]
        );
    }

    /// Finding 17 (MAJOR, AM-33): the capture-mode control's codec preference
    /// must reach negotiation. `prefer_mjpg` lifts MJPG ahead of the raw YUV
    /// formats at equal geometry/fps; `false` keeps MJPG as the last-resort
    /// fallback (existing tests cover that path).
    #[test]
    fn rank_prefer_mjpg_lifts_mjpg_above_raw_yuv_at_equal_geometry() {
        let mut req = base_req(1920, 1080, 30, vec![FrameFormat::Yuyv, FrameFormat::Nv12]);
        req.prefer_mjpg = true;
        let input = [
            cand(RawCaptureFormat::Yuyv, 1920, 1080, 30),
            cand(RawCaptureFormat::Nv12, 1920, 1080, 30),
            cand(RawCaptureFormat::Mjpg, 1920, 1080, 30),
        ];
        let ranked = rank_candidates(&req, &input);
        assert_eq!(
            ranked[0],
            cand(RawCaptureFormat::Mjpg, 1920, 1080, 30),
            "prefer_mjpg must rank MJPG first at equal geometry/fps"
        );
    }

    #[test]
    fn rank_uses_closest_fps_then_higher_fps_as_tiebreaker() {
        let req = base_req(1280, 720, 30, vec![FrameFormat::Nv12]);
        let input = [
            cand(RawCaptureFormat::Nv12, 1280, 720, 120),
            cand(RawCaptureFormat::Nv12, 1280, 720, 60),
            cand(RawCaptureFormat::Nv12, 1280, 720, 30),
        ];
        assert_eq!(
            rank_candidates(&req, &input),
            vec![
                cand(RawCaptureFormat::Nv12, 1280, 720, 30),
                cand(RawCaptureFormat::Nv12, 1280, 720, 60),
                cand(RawCaptureFormat::Nv12, 1280, 720, 120),
            ]
        );
    }

    #[test]
    fn discrete_interval_guards_zero_numerator_and_computes_fps() {
        assert_eq!(discrete_interval_to_fps(0, 30), None);
        assert_eq!(discrete_interval_to_fps(1, 0), None);
        assert_eq!(discrete_interval_to_fps(1, 30), Some(30));
        assert_eq!(discrete_interval_to_fps(2, 60), Some(30));
    }

    #[test]
    fn stepwise_interval_range_and_clamping() {
        // 1/60s (60 fps) to 1/5s (5 fps)
        assert_eq!(interval_to_fps_range(1, 60, 1, 5), Some((5, 60)));
        assert_eq!(interval_to_fps_range(0, 60, 1, 5), None);
        assert_eq!(interval_to_fps_range(1, 60, 0, 5), None);
        assert_eq!(interval_to_fps_range(2, 1, 4, 1), None);
        // Sub-1fps max interval clamps min_fps to 1 when max_fps > 0
        assert_eq!(interval_to_fps_range(1, 30, 2, 1), Some((1, 30)));

        assert_eq!(clamp_fps_to_range(30, 5, 60), 30);
        assert_eq!(clamp_fps_to_range(120, 5, 60), 60);
        assert_eq!(clamp_fps_to_range(1, 5, 60), 5);
    }

    #[test]
    fn validate_raw_yuv_and_rgba_check_geometry_stride_and_color_space() {
        // Valid 1080p YUYV with padded stride
        let (layout, color) =
            validate_negotiated_format(RawCaptureFormat::Yuyv, 1920, 1080, 4096, 4096 * 1080)
                .expect("valid padded YUYV should pass");
        assert_eq!(
            layout,
            FrameLayout {
                width: 1920,
                height: 1080,
                stride_bytes: 4096,
                format: FrameFormat::Yuyv,
            }
        );
        assert_eq!(color, YuvColorSpace::for_raw_yuv(1080));

        // Valid 480p NV12 -> BT.601 Limited
        let (layout_nv12, color_nv12) =
            validate_negotiated_format(RawCaptureFormat::Nv12, 640, 480, 640, 640 * 720)
                .expect("valid NV12 should pass");
        assert_eq!(layout_nv12.format, FrameFormat::Nv12);
        assert_eq!(color_nv12, YuvColorSpace::for_raw_yuv(480));

        // Valid 720p RGBA8
        let (layout_rgba, _) =
            validate_negotiated_format(RawCaptureFormat::Rgba8, 1280, 720, 5120, 5120 * 720)
                .expect("valid RGBA8 should pass");
        assert_eq!(layout_rgba.format, FrameFormat::Rgba8Unorm);

        // Valid 720p RGB32 (BGRA byte order)
        let (layout_rgb32, _) =
            validate_negotiated_format(RawCaptureFormat::Rgb32, 1280, 720, 5120, 5120 * 720)
                .expect("valid RGB32 should pass");
        assert_eq!(layout_rgb32.format, FrameFormat::Bgra8Unorm);

        // Short stride or zero bytesperline must fail with DeviceLost
        assert_eq!(
            validate_negotiated_format(RawCaptureFormat::Yuyv, 1920, 1080, 0, 0),
            Err(HostError::DeviceLost)
        );
        assert_eq!(
            validate_negotiated_format(RawCaptureFormat::Yuyv, 1920, 1080, 3839, 3839 * 1080),
            Err(HostError::DeviceLost)
        );
        assert_eq!(
            validate_negotiated_format(RawCaptureFormat::Nv12, 1920, 1080, 1919, 0),
            Err(HostError::DeviceLost)
        );
        assert_eq!(
            validate_negotiated_format(RawCaptureFormat::Rgba8, 1280, 720, 5119, 0),
            Err(HostError::DeviceLost)
        );
        // Zero dimensions rejected
        assert_eq!(
            validate_negotiated_format(RawCaptureFormat::Yuyv, 0, 1080, 3840, 0),
            Err(HostError::DeviceLost)
        );
        assert_eq!(
            validate_negotiated_format(RawCaptureFormat::Nv12, 1920, 0, 1920, 0),
            Err(HostError::DeviceLost)
        );
    }

    #[test]
    fn validate_mjpg_accepts_zero_bytesperline_requires_sizeimage_and_sets_jfif() {
        let (layout, color) =
            validate_negotiated_format(RawCaptureFormat::Mjpg, 1920, 1080, 0, 250_000)
                .expect("MJPG with bytesperline == 0 and sizeimage > 0 should pass");
        assert_eq!(
            layout,
            FrameLayout {
                width: 1920,
                height: 1080,
                stride_bytes: 3840,
                format: FrameFormat::Yuyv,
            }
        );
        assert_eq!(color, YuvColorSpace::for_mjpeg_jfif(1080));

        // SD MJPG -> JFIF Full BT.601
        let (_, sd_color) = validate_negotiated_format(RawCaptureFormat::Mjpg, 640, 480, 0, 50_000)
            .expect("SD MJPG should pass");
        assert_eq!(sd_color, YuvColorSpace::for_mjpeg_jfif(480));

        // MJPG with sizeimage == 0 or zero dimensions rejected
        assert_eq!(
            validate_negotiated_format(RawCaptureFormat::Mjpg, 1920, 1080, 0, 0),
            Err(HostError::DeviceLost)
        );
        assert_eq!(
            validate_negotiated_format(RawCaptureFormat::Mjpg, 0, 1080, 0, 1024),
            Err(HostError::DeviceLost)
        );
        assert_eq!(
            validate_negotiated_format(RawCaptureFormat::Mjpg, 1920, 0, 0, 1024),
            Err(HostError::DeviceLost)
        );
    }

    #[test]
    fn macos_420_formats_map_to_nv12_with_limited_and_full_range() {
        let expected_layout = FrameLayout {
            width: 1920,
            height: 1080,
            stride_bytes: 1984,
            format: FrameFormat::Nv12,
        };
        let (layout, color) =
            validate_negotiated_format(RawCaptureFormat::Fmt420v, 1920, 1080, 1984, 0)
                .expect("420v");
        assert_eq!(layout, expected_layout);
        assert_eq!(color, YuvColorSpace::for_raw_yuv(1080));
        assert_eq!(color.range, YuvRange::Limited);

        let (layout, color) =
            validate_negotiated_format(RawCaptureFormat::Fmt420y, 1920, 1080, 1984, 0)
                .expect("420f");
        assert_eq!(layout, expected_layout);
        assert_eq!(color.range, YuvRange::Full);
        assert_eq!(color.matrix, YuvColorSpace::for_raw_yuv(1080).matrix);

        let (_, sd) = validate_negotiated_format(RawCaptureFormat::Fmt420y, 640, 480, 640, 0)
            .expect("420f SD");
        assert_eq!(sd.matrix, YuvColorSpace::for_raw_yuv(480).matrix);
        assert_eq!(
            validate_negotiated_format(RawCaptureFormat::Fmt420v, 1920, 1080, 1919, 0),
            Err(HostError::DeviceLost)
        );
    }
}
