//! Zero-allocation RGB8 -> `NCHW`/`NHWC` `f32` normalization preprocessing.

use std::borrow::Cow;

use greencam_core::PipelineError;

/// Channel-ordering layout expected by a vision model's input tensor.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum TensorLayout {
    #[default]
    Nchw,
    Nhwc,
}

/// Per-channel RGB normalization formula applied when converting `u8` pixels to `f32`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum NormSpec {
    /// Scales `0..=255` to `[0.0, 1.0]` (`x / 255.0`). Used by RVM.
    #[default]
    ZeroToOne,
    /// Scales `0..=255` to `[-1.0, 1.0]` (`(x - 127.5) / 127.5`). Used by PP-MattingV2 & PP-HumanSegV2.
    MinusOneToOne,
    /// ImageNet normalization `(x / 255.0 - mean) / std`. Used by BiRefNet-lite.
    ImageNet,
}

/// Standard ImageNet per-channel RGB mean.
pub const IMAGENET_MEAN: [f32; 3] = [0.485, 0.456, 0.406];
/// Standard ImageNet per-channel RGB standard deviation.
pub const IMAGENET_STD: [f32; 3] = [0.229, 0.224, 0.225];

/// Precomputes per-channel `(scale, bias)` such that `normalize(x) = x * scale[c] + bias[c]`.
#[inline]
const fn norm_affine(norm: NormSpec) -> ([f32; 3], [f32; 3]) {
    match norm {
        NormSpec::ZeroToOne => ([1.0 / 255.0; 3], [0.0; 3]),
        NormSpec::MinusOneToOne => ([1.0 / 127.5; 3], [-1.0; 3]),
        NormSpec::ImageNet => (
            [
                1.0 / (255.0 * IMAGENET_STD[0]),
                1.0 / (255.0 * IMAGENET_STD[1]),
                1.0 / (255.0 * IMAGENET_STD[2]),
            ],
            [
                -IMAGENET_MEAN[0] / IMAGENET_STD[0],
                -IMAGENET_MEAN[1] / IMAGENET_STD[1],
                -IMAGENET_MEAN[2] / IMAGENET_STD[2],
            ],
        ),
    }
}

/// Converts packed RGB8 bytes into normalized `f32` tensor elements inside caller-owned `dst`.
///
/// Performs zero heap allocations on the steady-state path.
pub fn normalize_rgb8_into(
    rgb8: &[u8],
    width: u32,
    height: u32,
    layout: TensorLayout,
    norm: NormSpec,
    dst: &mut [f32],
) -> Result<(), PipelineError> {
    let pixels =
        (width as usize)
            .checked_mul(height as usize)
            .ok_or(PipelineError::ModelLoadFailed(Cow::Borrowed(
                "input dimensions overflow",
            )))?;
    let expected = pixels
        .checked_mul(3)
        .ok_or(PipelineError::ModelLoadFailed(Cow::Borrowed(
            "input byte length overflow",
        )))?;

    if rgb8.len() != expected {
        return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
            "rgb8 length {} does not match {}x{}x3 ({})",
            rgb8.len(),
            width,
            height,
            expected
        ))));
    }
    if dst.len() != expected {
        return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
            "destination tensor length {} does not match {}x{}x3 ({})",
            dst.len(),
            width,
            height,
            expected
        ))));
    }

    let (scale, bias) = norm_affine(norm);
    let (rgb_pixels, _) = rgb8.as_chunks::<3>();
    match layout {
        TensorLayout::Nchw => {
            let (r_plane, rest) = dst.split_at_mut(pixels);
            let (g_plane, b_plane) = rest.split_at_mut(pixels);
            for (idx, px) in rgb_pixels.iter().enumerate() {
                r_plane[idx] = f32::from(px[0]) * scale[0] + bias[0];
                g_plane[idx] = f32::from(px[1]) * scale[1] + bias[1];
                b_plane[idx] = f32::from(px[2]) * scale[2] + bias[2];
            }
        }
        TensorLayout::Nhwc => {
            let (dst_pixels, _) = dst.as_chunks_mut::<3>();
            for (src_px, dst_px) in rgb_pixels.iter().zip(dst_pixels.iter_mut()) {
                dst_px[0] = f32::from(src_px[0]) * scale[0] + bias[0];
                dst_px[1] = f32::from(src_px[1]) * scale[1] + bias[1];
                dst_px[2] = f32::from(src_px[2]) * scale[2] + bias[2];
            }
        }
    }

    Ok(())
}

/// Bilinearly resizes packed RGB8 pixels (`src_w x src_h`) while normalizing directly into
/// caller-owned `dst` (`dst_w x dst_h`, `NCHW` or `NHWC`) with zero heap allocations.
///
/// Fast-paths straight to [`normalize_rgb8_into`] when source and destination sizes match.
#[allow(clippy::too_many_arguments)]
pub fn normalize_rgb8_resized_into(
    rgb8: &[u8],
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
    layout: TensorLayout,
    norm: NormSpec,
    dst: &mut [f32],
) -> Result<(), PipelineError> {
    if src_w == dst_w && src_h == dst_h {
        return normalize_rgb8_into(rgb8, dst_w, dst_h, layout, norm, dst);
    }

    let src_expected = (src_w as usize)
        .checked_mul(src_h as usize)
        .and_then(|p| p.checked_mul(3))
        .ok_or(PipelineError::ModelLoadFailed(Cow::Borrowed(
            "source dimensions overflow",
        )))?;
    let dst_pixels =
        (dst_w as usize)
            .checked_mul(dst_h as usize)
            .ok_or(PipelineError::ModelLoadFailed(Cow::Borrowed(
                "destination dimensions overflow",
            )))?;
    let dst_expected = dst_pixels
        .checked_mul(3)
        .ok_or(PipelineError::ModelLoadFailed(Cow::Borrowed(
            "destination byte length overflow",
        )))?;

    if rgb8.len() != src_expected {
        return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
            "rgb8 length {} does not match {}x{}x3 ({})",
            rgb8.len(),
            src_w,
            src_h,
            src_expected
        ))));
    }
    if dst.len() != dst_expected {
        return Err(PipelineError::ModelLoadFailed(Cow::Owned(format!(
            "destination tensor length {} does not match {}x{}x3 ({})",
            dst.len(),
            dst_w,
            dst_h,
            dst_expected
        ))));
    }
    if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 {
        return Err(PipelineError::ModelLoadFailed(Cow::Borrowed(
            "resize dimensions must be non-zero",
        )));
    }

    let sw = src_w as usize;
    let sh = src_h as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;
    let scale_x = sw as f32 / dw as f32;
    let scale_y = sh as f32 / dh as f32;
    let max_x = (sw - 1) as f32;
    let max_y = (sh - 1) as f32;
    let (scale, bias) = norm_affine(norm);

    match layout {
        TensorLayout::Nchw => {
            let (r_plane, rest) = dst.split_at_mut(dst_pixels);
            let (g_plane, b_plane) = rest.split_at_mut(dst_pixels);
            for dy in 0..dh {
                let sy = ((dy as f32 + 0.5) * scale_y - 0.5).clamp(0.0, max_y);
                let y0 = sy.floor() as usize;
                let y1 = (y0 + 1).min(sh - 1);
                let fy = sy - y0 as f32;
                let inv_fy = 1.0 - fy;
                let row0 = y0 * sw;
                let row1 = y1 * sw;
                let row = dy * dw;
                for dx in 0..dw {
                    let sx = ((dx as f32 + 0.5) * scale_x - 0.5).clamp(0.0, max_x);
                    let x0 = sx.floor() as usize;
                    let x1 = (x0 + 1).min(sw - 1);
                    let fx = sx - x0 as f32;
                    let inv_fx = 1.0 - fx;
                    let w00 = inv_fx * inv_fy;
                    let w10 = fx * inv_fy;
                    let w01 = inv_fx * fy;
                    let w11 = fx * fy;
                    let i00 = (row0 + x0) * 3;
                    let i10 = (row0 + x1) * 3;
                    let i01 = (row1 + x0) * 3;
                    let i11 = (row1 + x1) * 3;
                    let idx = row + dx;

                    let r = (f32::from(rgb8[i00]) * w00
                        + f32::from(rgb8[i10]) * w10
                        + f32::from(rgb8[i01]) * w01
                        + f32::from(rgb8[i11]) * w11)
                        .clamp(0.0, 255.0);
                    let g = (f32::from(rgb8[i00 + 1]) * w00
                        + f32::from(rgb8[i10 + 1]) * w10
                        + f32::from(rgb8[i01 + 1]) * w01
                        + f32::from(rgb8[i11 + 1]) * w11)
                        .clamp(0.0, 255.0);
                    let b = (f32::from(rgb8[i00 + 2]) * w00
                        + f32::from(rgb8[i10 + 2]) * w10
                        + f32::from(rgb8[i01 + 2]) * w01
                        + f32::from(rgb8[i11 + 2]) * w11)
                        .clamp(0.0, 255.0);

                    r_plane[idx] = r * scale[0] + bias[0];
                    g_plane[idx] = g * scale[1] + bias[1];
                    b_plane[idx] = b * scale[2] + bias[2];
                }
            }
        }
        TensorLayout::Nhwc => {
            for dy in 0..dh {
                let sy = ((dy as f32 + 0.5) * scale_y - 0.5).clamp(0.0, max_y);
                let y0 = sy.floor() as usize;
                let y1 = (y0 + 1).min(sh - 1);
                let fy = sy - y0 as f32;
                let inv_fy = 1.0 - fy;
                let row0 = y0 * sw;
                let row1 = y1 * sw;
                let row = dy * dw;
                for dx in 0..dw {
                    let sx = ((dx as f32 + 0.5) * scale_x - 0.5).clamp(0.0, max_x);
                    let x0 = sx.floor() as usize;
                    let x1 = (x0 + 1).min(sw - 1);
                    let fx = sx - x0 as f32;
                    let inv_fx = 1.0 - fx;
                    let w00 = inv_fx * inv_fy;
                    let w10 = fx * inv_fy;
                    let w01 = inv_fx * fy;
                    let w11 = fx * fy;
                    let i00 = (row0 + x0) * 3;
                    let i10 = (row0 + x1) * 3;
                    let i01 = (row1 + x0) * 3;
                    let i11 = (row1 + x1) * 3;
                    let base = (row + dx) * 3;

                    let r = (f32::from(rgb8[i00]) * w00
                        + f32::from(rgb8[i10]) * w10
                        + f32::from(rgb8[i01]) * w01
                        + f32::from(rgb8[i11]) * w11)
                        .clamp(0.0, 255.0);
                    let g = (f32::from(rgb8[i00 + 1]) * w00
                        + f32::from(rgb8[i10 + 1]) * w10
                        + f32::from(rgb8[i01 + 1]) * w01
                        + f32::from(rgb8[i11 + 1]) * w11)
                        .clamp(0.0, 255.0);
                    let b = (f32::from(rgb8[i00 + 2]) * w00
                        + f32::from(rgb8[i10 + 2]) * w10
                        + f32::from(rgb8[i01 + 2]) * w01
                        + f32::from(rgb8[i11 + 2]) * w11)
                        .clamp(0.0, 255.0);

                    dst[base] = r * scale[0] + bias[0];
                    dst[base + 1] = g * scale[1] + bias[1];
                    dst[base + 2] = b * scale[2] + bias[2];
                }
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_close(actual: &[f32], expected: &[f32]) {
        assert_eq!(actual.len(), expected.len());
        for (idx, (a, e)) in actual.iter().zip(expected.iter()).enumerate() {
            assert!(
                (a - e).abs() < 1e-6,
                "mismatch at index {idx}: actual={a}, expected={e}"
            );
        }
    }

    #[test]
    fn zero_to_one_nchw_and_nhwc_match_exact_values() {
        let rgb8 = [0u8, 128, 255, 51, 102, 204];
        let mut dst = [0.0f32; 6];

        normalize_rgb8_into(
            &rgb8,
            2,
            1,
            TensorLayout::Nchw,
            NormSpec::ZeroToOne,
            &mut dst,
        )
        .unwrap();
        assert_close(
            &dst,
            &[
                0.0 / 255.0,
                51.0 / 255.0,
                128.0 / 255.0,
                102.0 / 255.0,
                255.0 / 255.0,
                204.0 / 255.0,
            ],
        );

        normalize_rgb8_into(
            &rgb8,
            2,
            1,
            TensorLayout::Nhwc,
            NormSpec::ZeroToOne,
            &mut dst,
        )
        .unwrap();
        assert_close(
            &dst,
            &[
                0.0 / 255.0,
                128.0 / 255.0,
                255.0 / 255.0,
                51.0 / 255.0,
                102.0 / 255.0,
                204.0 / 255.0,
            ],
        );
    }

    #[test]
    fn minus_one_to_one_nchw_and_nhwc_match_exact_values() {
        let rgb8 = [0u8, 127, 255, 128, 0, 255];
        let mut dst = [0.0f32; 6];

        normalize_rgb8_into(
            &rgb8,
            2,
            1,
            TensorLayout::Nchw,
            NormSpec::MinusOneToOne,
            &mut dst,
        )
        .unwrap();
        assert_close(
            &dst,
            &[
                -1.0,
                (128.0 - 127.5) / 127.5,
                (127.0 - 127.5) / 127.5,
                -1.0,
                1.0,
                1.0,
            ],
        );

        normalize_rgb8_into(
            &rgb8,
            2,
            1,
            TensorLayout::Nhwc,
            NormSpec::MinusOneToOne,
            &mut dst,
        )
        .unwrap();
        assert_close(
            &dst,
            &[
                -1.0,
                (127.0 - 127.5) / 127.5,
                1.0,
                (128.0 - 127.5) / 127.5,
                -1.0,
                1.0,
            ],
        );
    }

    #[test]
    fn imagenet_nchw_and_nhwc_match_exact_values() {
        let rgb8 = [255u8, 0, 128, 0, 255, 64];
        let mut dst = [0.0f32; 6];

        let r0 = (1.0 - 0.485) / 0.229;
        let g0 = (0.0 - 0.456) / 0.224;
        let b0 = (128.0 / 255.0 - 0.406) / 0.225;
        let r1 = (0.0 - 0.485) / 0.229;
        let g1 = (1.0 - 0.456) / 0.224;
        let b1 = (64.0 / 255.0 - 0.406) / 0.225;

        normalize_rgb8_into(
            &rgb8,
            2,
            1,
            TensorLayout::Nchw,
            NormSpec::ImageNet,
            &mut dst,
        )
        .unwrap();
        assert_close(&dst, &[r0, r1, g0, g1, b0, b1]);

        normalize_rgb8_into(
            &rgb8,
            2,
            1,
            TensorLayout::Nhwc,
            NormSpec::ImageNet,
            &mut dst,
        )
        .unwrap();
        assert_close(&dst, &[r0, g0, b0, r1, g1, b1]);
    }

    #[test]
    fn resized_normalize_upscales_and_downscales_nchw_and_nhwc() {
        // 2x2 solid red/green/blue/white corners upscaled to 4x4 (bilinear centers interpolate).
        let src = [
            255u8, 0, 0, 0, 255, 0, // row 0: red, green
            0, 0, 255, 255, 255, 255, // row 1: blue, white
        ];
        let mut dst_nchw = [0.0f32; 4 * 4 * 3];
        normalize_rgb8_resized_into(
            &src,
            2,
            2,
            4,
            4,
            TensorLayout::Nchw,
            NormSpec::ZeroToOne,
            &mut dst_nchw,
        )
        .unwrap();
        // Top-left corner maps cleanly to red (1, 0, 0); bottom-right maps to white (1, 1, 1).
        assert_close(&[dst_nchw[0], dst_nchw[16], dst_nchw[32]], &[1.0, 0.0, 0.0]);
        assert_close(
            &[dst_nchw[15], dst_nchw[31], dst_nchw[47]],
            &[1.0, 1.0, 1.0],
        );
        // (1, 1) samples at (0.25, 0.25): R = 0.75*0.75 + 0.25*0.25 = 0.625,
        // G = 0.75*0.25 + 0.25*0.25 = 0.25, B = 0.25*0.75 + 0.25*0.25 = 0.25.
        assert_close(
            &[dst_nchw[5], dst_nchw[21], dst_nchw[37]],
            &[0.625, 0.25, 0.25],
        );

        let mut dst_nhwc = [0.0f32; 2 * 2 * 3];
        normalize_rgb8_resized_into(
            &[255u8; 4 * 4 * 3],
            4,
            4,
            2,
            2,
            TensorLayout::Nhwc,
            NormSpec::ZeroToOne,
            &mut dst_nhwc,
        )
        .unwrap();
        assert_close(&dst_nhwc, &[1.0; 12]);

        // Mismatched source byte length returns explicit error.
        let err = normalize_rgb8_resized_into(
            &[0u8; 3],
            2,
            2,
            4,
            4,
            TensorLayout::Nchw,
            NormSpec::ZeroToOne,
            &mut dst_nchw,
        )
        .unwrap_err();
        assert!(matches!(err, PipelineError::ModelLoadFailed(_)));
    }

    #[test]
    fn rejects_mismatched_lengths_and_handles_empty() {
        let mut empty = [];
        normalize_rgb8_into(
            &[],
            0,
            0,
            TensorLayout::Nchw,
            NormSpec::ZeroToOne,
            &mut empty,
        )
        .unwrap();

        let mut dst = [0.0f32; 6];
        let err = normalize_rgb8_into(
            &[0; 3],
            2,
            1,
            TensorLayout::Nchw,
            NormSpec::ZeroToOne,
            &mut dst,
        )
        .unwrap_err();
        assert!(matches!(err, PipelineError::ModelLoadFailed(_)));

        let mut short_dst = [0.0f32; 3];
        let err = normalize_rgb8_into(
            &[0; 6],
            2,
            1,
            TensorLayout::Nhwc,
            NormSpec::ZeroToOne,
            &mut short_dst,
        )
        .unwrap_err();
        assert!(matches!(err, PipelineError::ModelLoadFailed(_)));

        let err = normalize_rgb8_into(
            &[],
            u32::MAX,
            u32::MAX,
            TensorLayout::Nchw,
            NormSpec::ZeroToOne,
            &mut empty,
        )
        .unwrap_err();
        assert!(matches!(err, PipelineError::ModelLoadFailed(_)));
    }
}
