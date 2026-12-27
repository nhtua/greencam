//! Pure, stride-aware plane copies for capture ingest (M8 spec §5.1).
//!
//! The AVFoundation backend copies a locked `CVPixelBuffer` into the
//! Render-owned staging slot honoring each plane's `bytesPerRowOfPlane`. No
//! `target_os` cfg and no allocation: the unit tests run on every OS
//! (spec §4.1), and the calls are safe in `Capture::poll`.

/// Why a plane copy was refused. Nothing is written when an error is returned.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PlaneCopyError {
    /// `row_bytes` is wider than the source or destination stride.
    RowExceedsStride,
    /// The source slice is shorter than `needed` bytes.
    SrcTooShort { needed: usize, len: usize },
    /// The destination slice is shorter than `needed` bytes.
    DstTooShort { needed: usize, len: usize },
}

/// Bytes a plane of `rows` rows spans at `stride`; the last row needs only
/// `row_bytes` (drivers may omit its padding). `None` on overflow.
pub(crate) fn plane_span(stride: usize, row_bytes: usize, rows: usize) -> Option<usize> {
    match rows {
        0 => Some(0),
        _ => (rows - 1).checked_mul(stride)?.checked_add(row_bytes),
    }
}

/// Copies `rows` rows of `row_bytes` each from `src` (row pitch `src_stride`)
/// into `dst` (row pitch `dst_stride`). Padding bytes in `dst` are left as is.
pub(crate) fn copy_plane(
    src: &[u8],
    src_stride: usize,
    dst: &mut [u8],
    dst_stride: usize,
    row_bytes: usize,
    rows: usize,
) -> Result<(), PlaneCopyError> {
    if row_bytes > src_stride || row_bytes > dst_stride {
        return Err(PlaneCopyError::RowExceedsStride);
    }
    let overflow = PlaneCopyError::RowExceedsStride;
    let src_needed = plane_span(src_stride, row_bytes, rows).ok_or(overflow)?;
    let dst_needed = plane_span(dst_stride, row_bytes, rows).ok_or(overflow)?;
    if src.len() < src_needed {
        return Err(PlaneCopyError::SrcTooShort {
            needed: src_needed,
            len: src.len(),
        });
    }
    if dst.len() < dst_needed {
        return Err(PlaneCopyError::DstTooShort {
            needed: dst_needed,
            len: dst.len(),
        });
    }
    if src_stride == row_bytes && dst_stride == row_bytes {
        dst[..src_needed].copy_from_slice(&src[..src_needed]);
        return Ok(());
    }
    for row in 0..rows {
        let s = row * src_stride;
        let d = row * dst_stride;
        dst[d..d + row_bytes].copy_from_slice(&src[s..s + row_bytes]);
    }
    Ok(())
}

/// Copies an NV12 frame (`width` × `height`) from separate Y and interleaved
/// UV source planes into one contiguous NV12 `dst` laid out as
/// `FrameLayout { format: Nv12, stride_bytes: dst_stride }`: Y rows at
/// `0..height * dst_stride`, UV rows right after. The UV plane has
/// `height.div_ceil(2)` rows of `2 * width.div_ceil(2)` bytes, so odd
/// heights (and widths) keep their last chroma row.
///
/// Both planes are checked before anything is written.
#[allow(clippy::too_many_arguments)]
pub(crate) fn copy_nv12(
    y: &[u8],
    y_stride: usize,
    uv: &[u8],
    uv_stride: usize,
    width: usize,
    height: usize,
    dst: &mut [u8],
    dst_stride: usize,
) -> Result<(), PlaneCopyError> {
    let uv_rows = height.div_ceil(2);
    let uv_row_bytes = width.div_ceil(2) * 2;
    let overflow = PlaneCopyError::RowExceedsStride;
    let uv_offset = height.checked_mul(dst_stride).ok_or(overflow)?;
    let uv_dst_span = plane_span(dst_stride, uv_row_bytes, uv_rows).ok_or(overflow)?;
    let needed = uv_offset.checked_add(uv_dst_span).ok_or(overflow)?;
    if uv_row_bytes > uv_stride || uv_row_bytes > dst_stride || width > y_stride {
        return Err(PlaneCopyError::RowExceedsStride);
    }
    let uv_src_needed = plane_span(uv_stride, uv_row_bytes, uv_rows).ok_or(overflow)?;
    if uv.len() < uv_src_needed {
        return Err(PlaneCopyError::SrcTooShort {
            needed: uv_src_needed,
            len: uv.len(),
        });
    }
    if dst.len() < needed {
        return Err(PlaneCopyError::DstTooShort {
            needed,
            len: dst.len(),
        });
    }
    let (dst_y, dst_uv) = dst.split_at_mut(uv_offset);
    copy_plane(y, y_stride, dst_y, dst_stride, width, height)?;
    copy_plane(uv, uv_stride, dst_uv, dst_stride, uv_row_bytes, uv_rows)
}

#[cfg(test)]
mod tests {
    use greencam_core::{FrameFormat, FrameLayout};

    use super::*;

    fn pattern(len: usize, seed: u8) -> Vec<u8> {
        (0..len)
            .map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed))
            .collect()
    }

    #[test]
    fn copy_plane_honors_padded_source_stride() {
        // 4 px rows padded to 8 in the source, packed in dst.
        let src = pattern(8 * 3, 1);
        let mut dst = vec![0_u8; 4 * 3];
        copy_plane(&src, 8, &mut dst, 4, 4, 3).expect("copy");
        for row in 0..3 {
            assert_eq!(&dst[row * 4..row * 4 + 4], &src[row * 8..row * 8 + 4]);
        }
    }

    #[test]
    fn copy_plane_keeps_destination_padding_untouched() {
        let src = pattern(4 * 2, 7);
        let mut dst = vec![0xAA_u8; 6 * 2];
        copy_plane(&src, 4, &mut dst, 6, 4, 2).expect("copy");
        assert_eq!(&dst[0..4], &src[0..4]);
        assert_eq!(&dst[4..6], &[0xAA, 0xAA]);
        assert_eq!(&dst[6..10], &src[4..8]);
    }

    #[test]
    fn copy_plane_accepts_unpadded_last_row() {
        // 2 rows at stride 8, but the slice ends right after the last row's pixels.
        let src = pattern(8 + 4, 3);
        let mut dst = vec![0_u8; 8];
        copy_plane(&src, 8, &mut dst, 4, 4, 2).expect("copy");
        assert_eq!(&dst[4..8], &src[8..12]);
    }

    #[test]
    fn copy_plane_rejects_short_src() {
        let src = vec![0_u8; 8 + 3];
        let mut dst = vec![0_u8; 8];
        assert_eq!(
            copy_plane(&src, 8, &mut dst, 4, 4, 2),
            Err(PlaneCopyError::SrcTooShort {
                needed: 12,
                len: 11
            })
        );
    }

    #[test]
    fn copy_plane_rejects_short_dst_without_writing() {
        let src = pattern(8, 5);
        let mut dst = vec![0xEE_u8; 7];
        assert_eq!(
            copy_plane(&src, 4, &mut dst, 4, 4, 2),
            Err(PlaneCopyError::DstTooShort { needed: 8, len: 7 })
        );
        assert!(dst.iter().all(|&b| b == 0xEE));
    }

    #[test]
    fn copy_plane_rejects_row_wider_than_stride() {
        let src = vec![0_u8; 16];
        let mut dst = vec![0_u8; 16];
        assert_eq!(
            copy_plane(&src, 3, &mut dst, 4, 4, 2),
            Err(PlaneCopyError::RowExceedsStride)
        );
    }

    #[test]
    fn copy_nv12_fills_a_frame_layout_with_odd_height() {
        let (width, height) = (4_usize, 3_usize);
        let (y_stride, uv_stride, dst_stride) = (8, 16, 4);
        let y = pattern(y_stride * height, 10);
        let uv = pattern(uv_stride * height.div_ceil(2), 90);
        let layout = FrameLayout {
            width: width as u32,
            height: height as u32,
            stride_bytes: dst_stride as u32,
            format: FrameFormat::Nv12,
        };
        let mut dst = vec![0_u8; layout.byte_len()];
        copy_nv12(
            &y, y_stride, &uv, uv_stride, width, height, &mut dst, dst_stride,
        )
        .expect("copy");
        for row in 0..height {
            assert_eq!(
                &dst[row * dst_stride..row * dst_stride + width],
                &y[row * y_stride..row * y_stride + width]
            );
        }
        let uv_base = height * dst_stride;
        // Odd height: 2 chroma rows, the last one included.
        for row in 0..2 {
            assert_eq!(
                &dst[uv_base + row * dst_stride..uv_base + row * dst_stride + width],
                &uv[row * uv_stride..row * uv_stride + width]
            );
        }
        assert_eq!(dst.len(), uv_base + 2 * dst_stride);
    }

    #[test]
    fn copy_nv12_rejects_short_uv_and_short_dst_without_writing() {
        let y = vec![1_u8; 4 * 2];
        let short_uv = vec![2_u8; 3];
        let mut dst = vec![0_u8; 4 * 2 + 4];
        assert_eq!(
            copy_nv12(&y, 4, &short_uv, 4, 4, 2, &mut dst, 4),
            Err(PlaneCopyError::SrcTooShort { needed: 4, len: 3 })
        );
        assert!(dst.iter().all(|&b| b == 0));

        let uv = vec![2_u8; 4];
        let mut short_dst = vec![0_u8; 4 * 2 + 3];
        assert_eq!(
            copy_nv12(&y, 4, &uv, 4, 4, 2, &mut short_dst, 4),
            Err(PlaneCopyError::DstTooShort {
                needed: 12,
                len: 11
            })
        );
        assert!(short_dst.iter().all(|&b| b == 0));
    }

    #[test]
    fn copy_nv12_rejects_short_y_before_writing_uv() {
        let short_y = vec![1_u8; 4 * 2 - 1];
        let uv = vec![2_u8; 4];
        let mut dst = vec![0_u8; 12];
        assert_eq!(
            copy_nv12(&short_y, 4, &uv, 4, 4, 2, &mut dst, 4),
            Err(PlaneCopyError::SrcTooShort { needed: 8, len: 7 })
        );
        assert!(dst.iter().all(|&b| b == 0));
    }
}
