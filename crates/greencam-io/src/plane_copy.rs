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
    /// `scanline0_offset` leaves fewer bytes before scanline 0 than a
    /// negative-stride plane needs.
    InvalidScanlineOffset { offset: usize, min: usize },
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

/// Copies a plane using the Media Foundation `IMFMediaBuffer::Lock` convention:
/// `src[0]` is the start of the buffer (lowest memory address).
///
/// When `src_stride >= 0`, rows are top-down and copied via [`copy_plane`].
/// When `src_stride < 0` (bottom-up `Rgb32`), memory row `0` is the last image
/// row (`rows - 1`), so rows are copied in reverse order into top-down `dst`.
/// Padding bytes in `dst` are left as is. Nothing is written on error.
pub(crate) fn copy_plane_lock(
    src: &[u8],
    src_stride: isize,
    dst: &mut [u8],
    dst_stride: usize,
    row_bytes: usize,
    rows: usize,
) -> Result<(), PlaneCopyError> {
    let abs_stride = src_stride.unsigned_abs();
    if src_stride >= 0 {
        return copy_plane(src, abs_stride, dst, dst_stride, row_bytes, rows);
    }
    if row_bytes > abs_stride || row_bytes > dst_stride {
        return Err(PlaneCopyError::RowExceedsStride);
    }
    let overflow = PlaneCopyError::RowExceedsStride;
    let src_needed = plane_span(abs_stride, row_bytes, rows).ok_or(overflow)?;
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
    for dst_row in 0..rows {
        let src_row = rows - 1 - dst_row;
        let s = src_row * abs_stride;
        let d = dst_row * dst_stride;
        dst[d..d + row_bytes].copy_from_slice(&src[s..s + row_bytes]);
    }
    Ok(())
}

/// Copies a plane using the Media Foundation `IMF2DBuffer::Lock2D` /
/// `IMF2DBuffer2::Lock2DSize` convention: `scanline0_offset` is the byte
/// offset of scanline 0 (image row 0) inside `src`.
///
/// When `src_stride >= 0`, rows walk forward from `scanline0_offset`.
/// When `src_stride < 0` (bottom-up `Rgb32`), scanline 0 is the bottom row in
/// memory (highest row address), so each row walks backwards by
/// `src_stride.unsigned_abs()` into top-down `dst`. Padding bytes in `dst` are
/// left as is. Nothing is written on error.
pub(crate) fn copy_plane_lock2d(
    src: &[u8],
    scanline0_offset: usize,
    src_stride: isize,
    dst: &mut [u8],
    dst_stride: usize,
    row_bytes: usize,
    rows: usize,
) -> Result<(), PlaneCopyError> {
    let abs_stride = src_stride.unsigned_abs();
    if row_bytes > abs_stride || row_bytes > dst_stride {
        return Err(PlaneCopyError::RowExceedsStride);
    }
    if rows == 0 {
        if src.len() < scanline0_offset {
            return Err(PlaneCopyError::SrcTooShort {
                needed: scanline0_offset,
                len: src.len(),
            });
        }
        return Ok(());
    }
    let overflow = PlaneCopyError::RowExceedsStride;
    if src_stride >= 0 {
        let span = plane_span(abs_stride, row_bytes, rows).ok_or(overflow)?;
        let src_end = scanline0_offset.checked_add(span).ok_or(overflow)?;
        if src.len() < src_end {
            return Err(PlaneCopyError::SrcTooShort {
                needed: src_end,
                len: src.len(),
            });
        }
        return copy_plane(
            &src[scanline0_offset..src_end],
            abs_stride,
            dst,
            dst_stride,
            row_bytes,
            rows,
        );
    }
    let back_span = (rows - 1).checked_mul(abs_stride).ok_or(overflow)?;
    if scanline0_offset < back_span {
        return Err(PlaneCopyError::InvalidScanlineOffset {
            offset: scanline0_offset,
            min: back_span,
        });
    }
    let src_end = scanline0_offset.checked_add(row_bytes).ok_or(overflow)?;
    let dst_needed = plane_span(dst_stride, row_bytes, rows).ok_or(overflow)?;
    if src.len() < src_end {
        return Err(PlaneCopyError::SrcTooShort {
            needed: src_end,
            len: src.len(),
        });
    }
    if dst.len() < dst_needed {
        return Err(PlaneCopyError::DstTooShort {
            needed: dst_needed,
            len: dst.len(),
        });
    }
    for dst_row in 0..rows {
        let s = scanline0_offset - dst_row * abs_stride;
        let d = dst_row * dst_stride;
        dst[d..d + row_bytes].copy_from_slice(&src[s..s + row_bytes]);
    }
    Ok(())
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

    #[test]
    fn copy_plane_lock_positive_stride_matches_copy_plane() {
        let src = pattern(8 * 3, 13);
        let mut dst = vec![0xAA_u8; 6 * 3];
        copy_plane_lock(&src, 8, &mut dst, 6, 4, 3).expect("lock positive copy");
        for row in 0..3 {
            assert_eq!(&dst[row * 6..row * 6 + 4], &src[row * 8..row * 8 + 4]);
            assert_eq!(&dst[row * 6 + 4..row * 6 + 6], &[0xAA, 0xAA]);
        }
    }

    #[test]
    fn copy_plane_lock_negative_stride_reverses_odd_height_padded_rows() {
        // Memory order (bottom-up): row 2, row 1, row 0 with 4-byte padding.
        let mut src = vec![0xCC_u8; 8 * 3];
        let row0 = [1, 2, 3, 4];
        let row1 = [5, 6, 7, 8];
        let row2 = [9, 10, 11, 12];
        src[0..4].copy_from_slice(&row2);
        src[8..12].copy_from_slice(&row1);
        src[16..20].copy_from_slice(&row0);

        let mut dst = vec![0xAA_u8; 6 * 3];
        copy_plane_lock(&src, -8, &mut dst, 6, 4, 3).expect("lock negative copy");
        assert_eq!(&dst[0..4], &row0);
        assert_eq!(&dst[4..6], &[0xAA, 0xAA]);
        assert_eq!(&dst[6..10], &row1);
        assert_eq!(&dst[10..12], &[0xAA, 0xAA]);
        assert_eq!(&dst[12..16], &row2);
        assert_eq!(&dst[16..18], &[0xAA, 0xAA]);
    }

    #[test]
    fn copy_plane_lock_negative_stride_accepts_unpadded_last_memory_row() {
        // 3 rows at stride -8, slice ends right after row 0 (no trailing pad).
        let mut src = vec![0xCC_u8; 8 * 2 + 4];
        src[0..4].copy_from_slice(&[9, 10, 11, 12]);
        src[8..12].copy_from_slice(&[5, 6, 7, 8]);
        src[16..20].copy_from_slice(&[1, 2, 3, 4]);

        let mut dst = vec![0_u8; 4 * 3];
        copy_plane_lock(&src, -8, &mut dst, 4, 4, 3).expect("unpadded last row");
        assert_eq!(dst, [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);
    }

    #[test]
    fn copy_plane_lock2d_positive_stride_honors_offset_and_padding() {
        let mut src = vec![0xFF_u8; 2 + 8 * 3];
        let payload = pattern(8 * 3, 21);
        src[2..].copy_from_slice(&payload);

        let mut dst = vec![0xAA_u8; 6 * 3];
        copy_plane_lock2d(&src, 2, 8, &mut dst, 6, 4, 3).expect("lock2d positive copy");
        for row in 0..3 {
            assert_eq!(&dst[row * 6..row * 6 + 4], &payload[row * 8..row * 8 + 4]);
            assert_eq!(&dst[row * 6 + 4..row * 6 + 6], &[0xAA, 0xAA]);
        }
    }

    #[test]
    fn copy_plane_lock2d_negative_stride_walks_backward_from_scanline0() {
        // Leading and trailing guard bytes stay untouched.
        let mut src = vec![0xDD_u8; 2 + 8 * 2 + 4 + 3];
        let row0 = [10, 20, 30, 40];
        let row1 = [50, 60, 70, 80];
        let row2 = [90, 100, 110, 120];
        src[2..6].copy_from_slice(&row2);
        src[10..14].copy_from_slice(&row1);
        src[18..22].copy_from_slice(&row0);

        let mut dst = vec![0xAA_u8; 6 * 3];
        copy_plane_lock2d(&src, 18, -8, &mut dst, 6, 4, 3).expect("lock2d negative copy");
        assert_eq!(&dst[0..4], &row0);
        assert_eq!(&dst[4..6], &[0xAA, 0xAA]);
        assert_eq!(&dst[6..10], &row1);
        assert_eq!(&dst[10..12], &[0xAA, 0xAA]);
        assert_eq!(&dst[12..16], &row2);
        assert_eq!(&dst[16..18], &[0xAA, 0xAA]);
    }

    #[test]
    fn lock_and_lock2d_produce_identical_top_down_output_for_negative_stride() {
        let (rows, row_bytes, abs_stride) = (5_usize, 4_usize, 8_usize);
        let src = pattern(abs_stride * rows, 42);
        let scanline0 = (rows - 1) * abs_stride;
        let mut dst_lock = vec![0_u8; row_bytes * rows];
        let mut dst_lock2d = vec![0_u8; row_bytes * rows];

        copy_plane_lock(
            &src,
            -(abs_stride as isize),
            &mut dst_lock,
            row_bytes,
            row_bytes,
            rows,
        )
        .expect("lock copy");
        copy_plane_lock2d(
            &src,
            scanline0,
            -(abs_stride as isize),
            &mut dst_lock2d,
            row_bytes,
            row_bytes,
            rows,
        )
        .expect("lock2d copy");

        assert_eq!(dst_lock, dst_lock2d);
        for dst_row in 0..rows {
            let src_row = rows - 1 - dst_row;
            assert_eq!(
                &dst_lock[dst_row * row_bytes..(dst_row + 1) * row_bytes],
                &src[src_row * abs_stride..src_row * abs_stride + row_bytes]
            );
        }
    }

    #[test]
    fn signed_stride_helpers_reject_short_buffers_and_invalid_strides_without_writing() {
        let src = pattern(20, 7);
        let mut dst = vec![0xEE_u8; 12];

        // Row wider than negative stride magnitude.
        assert_eq!(
            copy_plane_lock(&src, -3, &mut dst, 4, 4, 3),
            Err(PlaneCopyError::RowExceedsStride)
        );
        assert_eq!(
            copy_plane_lock2d(&src, 16, -3, &mut dst, 4, 4, 3),
            Err(PlaneCopyError::RowExceedsStride)
        );
        // Zero stride with non-zero row width.
        assert_eq!(
            copy_plane_lock(&src, 0, &mut dst, 4, 4, 3),
            Err(PlaneCopyError::RowExceedsStride)
        );
        assert_eq!(
            copy_plane_lock2d(&src, 0, 0, &mut dst, 4, 4, 3),
            Err(PlaneCopyError::RowExceedsStride)
        );
        // `isize::MIN` magnitude overflows span when rows >= 3 (2 * 2^(N-1) > usize::MAX).
        assert_eq!(
            copy_plane_lock(&src, isize::MIN, &mut dst, 4, 4, 3),
            Err(PlaneCopyError::RowExceedsStride)
        );
        assert_eq!(
            copy_plane_lock2d(&src, 0, isize::MIN, &mut dst, 4, 4, 3),
            Err(PlaneCopyError::RowExceedsStride)
        );
        // With rows == 2, 1 * isize::MIN.unsigned_abs() fits in usize, so bounds checks reject it.
        assert_eq!(
            copy_plane_lock(&src, isize::MIN, &mut dst, 4, 4, 2),
            Err(PlaneCopyError::SrcTooShort {
                needed: isize::MIN.unsigned_abs() + 4,
                len: 20,
            })
        );
        assert_eq!(
            copy_plane_lock2d(&src, 0, isize::MIN, &mut dst, 4, 4, 2),
            Err(PlaneCopyError::InvalidScanlineOffset {
                offset: 0,
                min: isize::MIN.unsigned_abs(),
            })
        );
        // Short source buffer (1 byte shy of unpadded last row).
        assert_eq!(
            copy_plane_lock(&src[..19], -8, &mut dst, 4, 4, 3),
            Err(PlaneCopyError::SrcTooShort {
                needed: 20,
                len: 19
            })
        );
        assert_eq!(
            copy_plane_lock2d(&src[..19], 16, -8, &mut dst, 4, 4, 3),
            Err(PlaneCopyError::SrcTooShort {
                needed: 20,
                len: 19
            })
        );
        // `Lock2D` scanline 0 too close to start of buffer for backward walk.
        assert_eq!(
            copy_plane_lock2d(&src, 15, -8, &mut dst, 4, 4, 3),
            Err(PlaneCopyError::InvalidScanlineOffset {
                offset: 15,
                min: 16,
            })
        );
        // Short destination buffer leaves dst untouched.
        assert_eq!(
            copy_plane_lock(&src, -8, &mut dst[..11], 4, 4, 3),
            Err(PlaneCopyError::DstTooShort {
                needed: 12,
                len: 11
            })
        );
        assert_eq!(
            copy_plane_lock2d(&src, 16, -8, &mut dst[..11], 4, 4, 3),
            Err(PlaneCopyError::DstTooShort {
                needed: 12,
                len: 11
            })
        );
        // `Lock2D` positive stride with offset exceeding slice length.
        assert_eq!(
            copy_plane_lock2d(&src, 1, 8, &mut dst, 4, 4, 3),
            Err(PlaneCopyError::SrcTooShort {
                needed: 21,
                len: 20
            })
        );
        assert_eq!(
            copy_plane_lock2d(&src, 21, 8, &mut dst, 4, 4, 0),
            Err(PlaneCopyError::SrcTooShort {
                needed: 21,
                len: 20
            })
        );
        assert!(dst.iter().all(|&b| b == 0xEE));
    }
}
