//! Pure-Rust VP8 -> `PlanarYuv420` frame decoder.

use std::fmt;

use greencam_core::{FrameFormat, FrameLayout};

/// Maximum accepted frame width or height in pixels.
#[allow(dead_code)] // Wired into capture/webrtc in Wave 3.
pub const MAX_VP8_DIMENSION: u32 = 1920;

/// Error returned by [`Vp8FrameDecoder::decode_into`].
#[allow(dead_code)] // Wired into capture/webrtc in Wave 3.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DecodeError {
    InvalidBitstream(String),
    UnsupportedDimensions(u32, u32),
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DecodeError::InvalidBitstream(msg) => write!(f, "invalid VP8 bitstream: {msg}"),
            DecodeError::UnsupportedDimensions(w, h) => {
                write!(f, "unsupported VP8 dimensions: {w}x{h}")
            }
        }
    }
}

impl std::error::Error for DecodeError {}

/// Stateful VP8 frame decoder that writes tightly packed `PlanarYuv420` (I420)
/// frames into a caller-owned buffer without reallocating once warmed.
#[allow(dead_code)] // Wired into capture/webrtc in Wave 3.
pub struct Vp8FrameDecoder {
    inner: vp8_decoder::Decoder,
}

impl Default for Vp8FrameDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl Vp8FrameDecoder {
    #[allow(dead_code)] // Wired into capture/webrtc in Wave 3.
    pub fn new() -> Self {
        let mut inner = vp8_decoder::Decoder::new();
        inner.set_max_pixels(u64::from(MAX_VP8_DIMENSION) * u64::from(MAX_VP8_DIMENSION));
        Self { inner }
    }

    /// Decodes a single raw VP8 packet (keyframe or interframe) and packs its
    /// Y, U, and V planes tightly into `out` matching
    /// `FrameLayout { width, height, stride_bytes: width, format: FrameFormat::PlanarYuv420 }`.
    ///
    /// Returns the decoded `(width, height)` on success. Does not reallocate
    /// `out` when its existing capacity is already large enough for the frame.
    #[allow(dead_code)] // Wired into capture/webrtc in Wave 3.
    pub fn decode_into(
        &mut self,
        vp8_packet: &[u8],
        out: &mut Vec<u8>,
    ) -> Result<(u32, u32), DecodeError> {
        // Check keyframe dimensions before calling `frame_info`/`decode` so zero
        // or oversized dimensions always report `UnsupportedDimensions` without
        // allocating internal reference buffers.
        if vp8_packet.len() >= 10
            && (vp8_packet[0] & 1) == 0
            && vp8_packet[3..6] == [0x9d, 0x01, 0x2a]
        {
            let w = u32::from(u16::from_le_bytes([vp8_packet[6], vp8_packet[7]]) & 0x3fff);
            let h = u32::from(u16::from_le_bytes([vp8_packet[8], vp8_packet[9]]) & 0x3fff);
            if w == 0 || h == 0 || w > MAX_VP8_DIMENSION || h > MAX_VP8_DIMENSION {
                return Err(DecodeError::UnsupportedDimensions(w, h));
            }
        }

        let info = vp8_decoder::frame_info(vp8_packet)
            .map_err(|e| DecodeError::InvalidBitstream(e.to_string()))?;
        if let Some(dims) = info.dimensions {
            let w = u32::from(dims.width);
            let h = u32::from(dims.height);
            if w == 0 || h == 0 || w > MAX_VP8_DIMENSION || h > MAX_VP8_DIMENSION {
                return Err(DecodeError::UnsupportedDimensions(w, h));
            }
        }

        let pic = self
            .inner
            .decode(vp8_packet)
            .map_err(|e| DecodeError::InvalidBitstream(e.to_string()))?
            .ok_or_else(|| DecodeError::InvalidBitstream("non-display VP8 frame".to_owned()))?;

        if pic.width == 0
            || pic.height == 0
            || pic.width > MAX_VP8_DIMENSION
            || pic.height > MAX_VP8_DIMENSION
        {
            return Err(DecodeError::UnsupportedDimensions(pic.width, pic.height));
        }

        let w = pic.width as usize;
        let h = pic.height as usize;
        let cw = pic.chroma_width() as usize;
        let ch = pic.chroma_height() as usize;
        let expected_len = FrameLayout {
            width: pic.width,
            height: pic.height,
            stride_bytes: pic.width,
            format: FrameFormat::PlanarYuv420,
        }
        .byte_len();

        out.clear();
        out.reserve(expected_len);

        copy_plane(out, pic.y, pic.y_stride, w, h);
        copy_plane(out, pic.u, pic.uv_stride, cw, ch);
        copy_plane(out, pic.v, pic.uv_stride, cw, ch);
        debug_assert_eq!(out.len(), expected_len);

        Ok((pic.width, pic.height))
    }
}

#[inline]
fn copy_plane(out: &mut Vec<u8>, plane: &[u8], stride: usize, row_w: usize, rows: usize) {
    if stride == row_w {
        out.extend_from_slice(&plane[..row_w * rows]);
    } else {
        for r in 0..rows {
            let start = r * stride;
            out.extend_from_slice(&plane[start..start + row_w]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vp8_decoder::bool_encoder::BoolEncoder;
    use vp8_decoder::tables::{
        COEFF_BANDS, COEFF_UPDATE_PROBS, DC_PRED, DEFAULT_COEFF_PROBS, H_PRED, KF_UV_MODE_PROBS,
        KF_YMODE_PROBS, KF_YMODE_TREE, TM_PRED, UV_MODE_TREE, V_PRED,
    };

    fn encode_block_tokens(
        enc: &mut BoolEncoder,
        probs: &[[[u8; 11]; 3]; 8],
        initial_ctx: usize,
        first: usize,
        coeffs: &[(usize, i32)],
    ) -> u8 {
        let mut c = first;
        let mut ctx = initial_ctx;
        let mut need_eob = true;
        let mut any_nz = false;
        let mut idx = 0;

        while c < 16 {
            let p = &probs[COEFF_BANDS[c]][ctx];
            if idx >= coeffs.len() {
                if need_eob {
                    enc.write(p[0], false);
                }
                break;
            }
            let (pos, val) = coeffs[idx];
            debug_assert!(pos >= c && pos < 16 && val != 0 && val.abs() <= 2);
            if need_eob {
                enc.write(p[0], true);
            }
            if c < pos {
                enc.write(p[1], false);
                ctx = 0;
                need_eob = false;
                c += 1;
                continue;
            }
            any_nz = true;
            enc.write(p[1], true);
            if val.abs() == 1 {
                enc.write(p[2], false);
                ctx = 1;
            } else {
                enc.write(p[2], true);
                enc.write(p[3], false);
                enc.write(p[4], false);
                ctx = 2;
            }
            enc.write_bit(val < 0);
            need_eob = true;
            idx += 1;
            c += 1;
        }

        u8::from(any_nz)
    }

    fn build_valid_keyframe(width: u16, height: u16) -> Vec<u8> {
        let mb_cols = (width as usize).div_ceil(16);
        let mb_rows = (height as usize).div_ceil(16);
        let modes = [DC_PRED, V_PRED, H_PRED, TM_PRED];

        let mut hdr = BoolEncoder::new();
        hdr.write_bit(false); // color_space
        hdr.write_bit(false); // clamping_type
        hdr.write_bit(false); // segmentation disabled
        hdr.write_bit(false); // normal loop filter
        hdr.write_literal(16, 6); // filter_level
        hdr.write_literal(0, 3); // sharpness
        hdr.write_bit(false); // loop filter deltas disabled
        hdr.write_literal(0, 2); // 1 token partition
        hdr.write_literal(32, 7); // q_index
        for _ in 0..5 {
            hdr.write_bit(false); // no quantizer deltas
        }
        hdr.write_bit(true); // refresh_entropy
        for &update in COEFF_UPDATE_PROBS.iter().flatten().flatten().flatten() {
            hdr.write(update, false);
        }
        hdr.write_bit(false); // skip_enabled

        let mut tok = BoolEncoder::new();
        let mut above_ctx = vec![[0u8; 9]; mb_cols];

        for row in 0..mb_rows {
            let mut left_ctx = [0u8; 9];
            for col in 0..mb_cols {
                let y_mode = modes[(row + col) % modes.len()];
                let uv_mode = modes[(row * 3 + col) % modes.len()];
                hdr.write_tree(&KF_YMODE_TREE, &KF_YMODE_PROBS, y_mode);
                hdr.write_tree(&UV_MODE_TREE, &KF_UV_MODE_PROBS, uv_mode);

                let ctx_above = &mut above_ctx[col];
                let y2_ctx = usize::from(ctx_above[8] + left_ctx[8]);
                let y2_val = if (row + col) % 2 == 0 { 2 } else { -1 };
                let nz_y2 = encode_block_tokens(
                    &mut tok,
                    &DEFAULT_COEFF_PROBS[1],
                    y2_ctx,
                    0,
                    &[(0, y2_val)],
                );
                ctx_above[8] = nz_y2;
                left_ctx[8] = nz_y2;

                for b in 0..16 {
                    let ctx = usize::from(ctx_above[b & 3] + left_ctx[b >> 2]);
                    let nz = encode_block_tokens(
                        &mut tok,
                        &DEFAULT_COEFF_PROBS[0],
                        ctx,
                        1,
                        &[(1, if (b + col) % 2 == 0 { 1 } else { -1 })],
                    );
                    ctx_above[b & 3] = nz;
                    left_ctx[b >> 2] = nz;
                }

                for b in 16..24 {
                    let base = if b < 20 { 4 } else { 6 };
                    let j = b & 3;
                    let ai = base + (j & 1);
                    let li = base + (j >> 1);
                    let ctx = usize::from(ctx_above[ai] + left_ctx[li]);
                    let nz = encode_block_tokens(
                        &mut tok,
                        &DEFAULT_COEFF_PROBS[2],
                        ctx,
                        0,
                        &[(0, if b < 20 { 1 } else { -1 })],
                    );
                    ctx_above[ai] = nz;
                    left_ctx[li] = nz;
                }
            }
        }

        let first_part = hdr.finish();
        let token_part = tok.finish();
        let tag = ((first_part.len() as u32) << 5) | (1 << 4); // keyframe, v0, show_frame=1

        let mut frame = Vec::with_capacity(10 + first_part.len() + token_part.len());
        frame.extend_from_slice(&tag.to_le_bytes()[..3]);
        frame.extend_from_slice(&[0x9d, 0x01, 0x2a]);
        frame.extend_from_slice(&width.to_le_bytes());
        frame.extend_from_slice(&height.to_le_bytes());
        frame.extend_from_slice(&first_part);
        frame.extend_from_slice(&token_part);
        frame
    }

    fn keyframe_header_only(width: u16, height: u16) -> [u8; 10] {
        let mut frame = [0u8; 10];
        frame[0] = 1 << 4; // keyframe, v0, show_frame=1, first_partition_size=0
        frame[3..6].copy_from_slice(&[0x9d, 0x01, 0x2a]);
        frame[6..8].copy_from_slice(&width.to_le_bytes());
        frame[8..10].copy_from_slice(&height.to_le_bytes());
        frame
    }

    #[test]
    fn decodes_valid_keyframe_exact_layout_and_zero_realloc() {
        let kf_aligned = build_valid_keyframe(64, 48);
        let kf_odd = build_valid_keyframe(50, 34);
        let mut dec = Vp8FrameDecoder::new();
        let mut out = Vec::new();

        let expected_64x48 = FrameLayout {
            width: 64,
            height: 48,
            stride_bytes: 64,
            format: FrameFormat::PlanarYuv420,
        }
        .byte_len();

        let dims = dec
            .decode_into(&kf_aligned, &mut out)
            .expect("decode 64x48");
        assert_eq!(dims, (64, 48));
        assert_eq!(out.len(), expected_64x48);

        let ptr = out.as_ptr();
        let cap = out.capacity();
        let first_frame = out.clone();

        let dims2 = dec
            .decode_into(&kf_aligned, &mut out)
            .expect("second decode 64x48");
        assert_eq!(dims2, (64, 48));
        assert_eq!(out.len(), expected_64x48);
        assert_eq!(
            out.as_ptr(),
            ptr,
            "buffer must not reallocate on 2nd decode"
        );
        assert_eq!(out.capacity(), cap);
        assert_eq!(out, first_frame);

        // Non-multiple-of-16 dimensions exercise the row-by-row copy path and
        // reuse the larger warmed allocation without reallocating.
        let expected_50x34 = FrameLayout {
            width: 50,
            height: 34,
            stride_bytes: 50,
            format: FrameFormat::PlanarYuv420,
        }
        .byte_len();
        let dims3 = dec.decode_into(&kf_odd, &mut out).expect("decode 50x34");
        assert_eq!(dims3, (50, 34));
        assert_eq!(out.len(), expected_50x34);
        assert_eq!(
            out.as_ptr(),
            ptr,
            "buffer must not reallocate for smaller frame"
        );
        assert_eq!(out.capacity(), cap);
    }

    #[test]
    fn rejects_zero_and_oversized_dimensions() {
        let mut dec = Vp8FrameDecoder::new();
        let mut out = Vec::new();

        for (w, h) in [
            (0, 16),
            (16, 0),
            (0, 0),
            (1921, 1080),
            (1280, 1921),
            (3840, 2160),
        ] {
            let pkt = keyframe_header_only(w, h);
            let err = dec.decode_into(&pkt, &mut out).expect_err("must reject");
            assert_eq!(
                err,
                DecodeError::UnsupportedDimensions(u32::from(w), u32::from(h))
            );
        }
    }

    #[test]
    fn rejects_corrupt_and_truncated_bytes_without_panicking() {
        let valid = build_valid_keyframe(32, 32);
        let mut dec = Vp8FrameDecoder::new();
        let mut out = Vec::new();

        let must_fail_cases: Vec<(&str, Vec<u8>)> = vec![
            ("empty", vec![]),
            ("1-byte", vec![0x10]),
            ("3-byte", vec![0x10, 0x00, 0x00]),
            ("interframe before keyframe", vec![0x11, 0x00, 0x00]),
            (
                "bad start code",
                vec![0x10, 0x00, 0x00, 0xaa, 0xbb, 0xcc, 0x20, 0x00, 0x20, 0x00],
            ),
            ("trunc-1", valid[..1].to_vec()),
            ("trunc-3", valid[..3].to_vec()),
            ("trunc-9", valid[..9].to_vec()),
            ("trunc-10 (missing first partition)", valid[..10].to_vec()),
        ];

        for (label, case) in must_fail_cases {
            let err = dec
                .decode_into(&case, &mut out)
                .expect_err(&format!("{label} must fail"));
            assert!(
                matches!(err, DecodeError::InvalidBitstream(_)),
                "{label}: got {err:?}"
            );
        }

        // Token-partition truncations (past the first partition) must not panic;
        // RFC 6386 bool decoders may zero-pad EOF or return Truncated.
        for cut in [valid.len() / 2, valid.len() - 1] {
            if let Err(err) = dec.decode_into(&valid[..cut], &mut out) {
                assert!(matches!(err, DecodeError::InvalidBitstream(_)));
            }
        }

        // Unsupported bitstream version fails cleanly and a subsequent valid keyframe recovers.
        let mut flipped = valid.clone();
        flipped[0] = 0xfe; // unsupported bitstream version + interframe bit
        let err = dec.decode_into(&flipped, &mut out).expect_err("must fail");
        assert!(matches!(err, DecodeError::InvalidBitstream(_)));

        let dims = dec
            .decode_into(&valid, &mut out)
            .expect("recover with keyframe");
        assert_eq!(dims, (32, 32));
    }
}
