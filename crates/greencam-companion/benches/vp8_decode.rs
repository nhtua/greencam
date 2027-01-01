use std::hint::black_box;

use criterion::{criterion_group, criterion_main, Criterion};
use greencam_core::{FrameFormat, FrameLayout};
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

/// Generates a valid intra-only VP8 keyframe with varied intra modes, non-zero
/// DCT residuals across luma and chroma blocks, and the normal loop filter
/// enabled so the benchmark exercises full decode work.
fn build_realistic_keyframe(width: u16, height: u16) -> Vec<u8> {
    let mb_cols = (width as usize).div_ceil(16);
    let mb_rows = (height as usize).div_ceil(16);
    let modes = [DC_PRED, V_PRED, H_PRED, TM_PRED];

    let mut hdr = BoolEncoder::new();
    hdr.write_bit(false); // color_space
    hdr.write_bit(false); // clamping_type
    hdr.write_bit(false); // segmentation disabled
    hdr.write_bit(false); // normal loop filter
    hdr.write_literal(24, 6); // filter_level
    hdr.write_literal(0, 3); // sharpness
    hdr.write_bit(false); // loop filter deltas disabled
    hdr.write_literal(0, 2); // 1 token partition
    hdr.write_literal(40, 7); // q_index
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
            let seed = (row * 131 + col * 37) % 16;
            let y_mode = modes[(row + col) % modes.len()];
            let uv_mode = modes[(row * 3 + col) % modes.len()];
            hdr.write_tree(&KF_YMODE_TREE, &KF_YMODE_PROBS, y_mode);
            hdr.write_tree(&UV_MODE_TREE, &KF_UV_MODE_PROBS, uv_mode);

            let ctx_above = &mut above_ctx[col];
            let y2_ctx = usize::from(ctx_above[8] + left_ctx[8]);
            let y2_coeffs: &[(usize, i32)] = if seed % 2 == 0 {
                &[(0, 2), (1, -1), (2, 1)]
            } else {
                &[(0, -2), (2, 1), (4, -1)]
            };
            let nz_y2 =
                encode_block_tokens(&mut tok, &DEFAULT_COEFF_PROBS[1], y2_ctx, 0, y2_coeffs);
            ctx_above[8] = nz_y2;
            left_ctx[8] = nz_y2;

            for b in 0..16 {
                let ctx = usize::from(ctx_above[b & 3] + left_ctx[b >> 2]);
                let coeffs: &[(usize, i32)] = match (b + seed) % 4 {
                    0 => &[(1, 2), (2, -1), (3, 1), (5, -1)],
                    1 => &[(1, -1), (3, 1)],
                    2 => &[(1, 1), (2, 1), (4, -1)],
                    _ => &[(1, -2), (5, 1)],
                };
                let nz = encode_block_tokens(&mut tok, &DEFAULT_COEFF_PROBS[0], ctx, 1, coeffs);
                ctx_above[b & 3] = nz;
                left_ctx[b >> 2] = nz;
            }

            for b in 16..24 {
                let base = if b < 20 { 4 } else { 6 };
                let j = b & 3;
                let ai = base + (j & 1);
                let li = base + (j >> 1);
                let ctx = usize::from(ctx_above[ai] + left_ctx[li]);
                let coeffs: &[(usize, i32)] = if (b + seed) % 2 == 0 {
                    &[(0, 1), (1, -1)]
                } else {
                    &[(0, -1), (2, 1)]
                };
                let nz = encode_block_tokens(&mut tok, &DEFAULT_COEFF_PROBS[2], ctx, 0, coeffs);
                ctx_above[ai] = nz;
                left_ctx[li] = nz;
            }
        }
    }

    let first_part = hdr.finish();
    let token_part = tok.finish();
    let tag = ((first_part.len() as u32) << 5) | (1 << 4);

    let mut frame = Vec::with_capacity(10 + first_part.len() + token_part.len());
    frame.extend_from_slice(&tag.to_le_bytes()[..3]);
    frame.extend_from_slice(&[0x9d, 0x01, 0x2a]);
    frame.extend_from_slice(&width.to_le_bytes());
    frame.extend_from_slice(&height.to_le_bytes());
    frame.extend_from_slice(&first_part);
    frame.extend_from_slice(&token_part);
    frame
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

/// Mirrors `decode::Vp8FrameDecoder::decode_into` (kept private in `lib.rs`
/// during Wave 2).
fn decode_and_pack(decoder: &mut vp8_decoder::Decoder, packet: &[u8], out: &mut Vec<u8>) {
    let pic = decoder
        .decode(packet)
        .expect("benchmark keyframe must decode")
        .expect("benchmark keyframe must be shown");
    let expected_len = FrameLayout {
        width: pic.width,
        height: pic.height,
        stride_bytes: pic.width,
        format: FrameFormat::PlanarYuv420,
    }
    .byte_len();
    out.clear();
    out.reserve(expected_len);
    copy_plane(
        out,
        pic.y,
        pic.y_stride,
        pic.width as usize,
        pic.height as usize,
    );
    copy_plane(
        out,
        pic.u,
        pic.uv_stride,
        pic.chroma_width() as usize,
        pic.chroma_height() as usize,
    );
    copy_plane(
        out,
        pic.v,
        pic.uv_stride,
        pic.chroma_width() as usize,
        pic.chroma_height() as usize,
    );
    debug_assert_eq!(out.len(), expected_len);
}

fn bench_vp8_decode(c: &mut Criterion) {
    let mut group = c.benchmark_group("vp8_decode_keyframe");
    for (label, width, height) in [
        ("720p_1280x720", 1280u16, 720u16),
        ("1080p_1920x1080", 1920u16, 1080u16),
    ] {
        let packet = build_realistic_keyframe(width, height);
        let mut decoder = vp8_decoder::Decoder::new();
        decoder.set_max_pixels(1920 * 1920);
        let layout_len = FrameLayout {
            width: u32::from(width),
            height: u32::from(height),
            stride_bytes: u32::from(width),
            format: FrameFormat::PlanarYuv420,
        }
        .byte_len();
        let mut out = Vec::with_capacity(layout_len);

        // Warm decoder buffers and output buffer, and verify dimensions once.
        decode_and_pack(&mut decoder, &packet, &mut out);
        assert_eq!(out.len(), layout_len);

        group.bench_function(label, |b| {
            b.iter(|| {
                decode_and_pack(&mut decoder, black_box(&packet), &mut out);
                black_box(out.len())
            });
        });
    }
    group.finish();
}

criterion_group!(benches, bench_vp8_decode);
criterion_main!(benches);
