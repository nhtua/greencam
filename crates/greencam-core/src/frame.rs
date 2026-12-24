//! Frame geometry, sequence numbers, and YUV color-space metadata (AM-17, AM-33).

use crate::budget::WGPU_COPY_BYTES_PER_ROW_ALIGNMENT;

/// Pixel format at a pipeline edge. Design doc §3 Stage 1 and §8.2.1: raw YUV never lives in a
/// wgpu texture; it is unpacked from a buffer into [`FrameFormat::Rgba8Unorm`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum FrameFormat {
    /// The single working format inside the pipeline.
    Rgba8Unorm,
    /// Sink-facing swap of the working format, for consumers that reject `Rgba8Unorm` (§7).
    Bgra8Unorm,
    /// Packed 4:2:2, 2 bytes per pixel (V4L2 `V4L2_PIX_FMT_YUYV`).
    Yuyv,
    /// Bi-planar 4:2:0: full luma plane, then a half-height interleaved UV plane (V4L2 `NV12`).
    Nv12,
    /// Three-planar 4:2:0 (I420): full-height luma, then half-resolution U and V planes.
    /// Produced by MJPG decode (`tjDecompressToYUV2`); plane geometry is derived from
    /// `width`/`height`, not `stride_bytes`.
    PlanarYuv420,
    /// Three-planar 4:2:2 (I422): full-height luma, then full-height half-resolution U and V planes.
    PlanarYuv422,
    /// Three-planar 4:4:4: three full-resolution planes.
    PlanarYuv444,
}

/// Normalized active-image sub-rectangle `[u0, v0, du, dv]` inside a letterboxed
/// square model-input or model-output frame (`02` §4, §11 #16).
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
pub struct LetterboxUv {
    pub u0: f32,
    pub v0: f32,
    pub du: f32,
    pub dv: f32,
}

const _: () = assert!(core::mem::size_of::<LetterboxUv>() == 16);
const _: () = assert!(core::mem::align_of::<LetterboxUv>() == 4);

impl Default for LetterboxUv {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl LetterboxUv {
    /// Full-frame identity rectangle with no letterbox padding.
    pub const IDENTITY: Self = Self {
        u0: 0.0,
        v0: 0.0,
        du: 1.0,
        dv: 1.0,
    };

    /// Computes aspect-preserving letterbox UVs fitting `(src_w, src_h)` into `(dst_w, dst_h)`.
    /// Returns [`Self::IDENTITY`] if any dimension is zero or aspects already match.
    pub fn fit(src_w: u32, src_h: u32, dst_w: u32, dst_h: u32) -> Self {
        if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 {
            return Self::IDENTITY;
        }
        let src_aspect = f64::from(src_w) / f64::from(src_h);
        let dst_aspect = f64::from(dst_w) / f64::from(dst_h);
        if (src_aspect - dst_aspect).abs() <= f64::EPSILON {
            return Self::IDENTITY;
        }
        if src_aspect > dst_aspect {
            let dv = (dst_aspect / src_aspect) as f32;
            Self {
                u0: 0.0,
                v0: 0.5 * (1.0 - dv),
                du: 1.0,
                dv,
            }
        } else {
            let du = (src_aspect / dst_aspect) as f32;
            Self {
                u0: 0.5 * (1.0 - du),
                v0: 0.0,
                du,
                dv: 1.0,
            }
        }
    }
}

/// Geometry of one image in memory.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FrameLayout {
    pub width: u32,
    pub height: u32,
    pub stride_bytes: u32,
    pub format: FrameFormat,
}

/// Monotonic frame sequence counter assigned at capture (AM-33).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct FrameSeq(pub u64);

impl FrameSeq {
    /// Advances to the next sequence value using wrapping arithmetic.
    pub const fn next(self) -> Self {
        Self(self.0.wrapping_add(1))
    }

    /// Returns the raw integer sequence counter.
    pub const fn raw(self) -> u64 {
        self.0
    }
}

/// YUV signal range (AM-17, AM-33).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum YuvRange {
    /// Video/limited range: Y `16..=235`, Cb/Cr `16..=240` (V4L2 / MSMF / `Fmt420v` default).
    #[default]
    Limited,
    /// Full range `0..=255` (MJPEG JFIF / macOS `Fmt420y`).
    Full,
}

/// YUV color matrix (AM-17).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum YuvMatrix {
    /// HD sources (`height >= 720`).
    #[default]
    Bt709,
    /// Legacy SD sources (`height < 720`).
    Bt601,
}

/// Combined YUV range and matrix uniforms shared by unpack and pack passes (AM-17, AM-33).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub struct YuvColorSpace {
    pub range: YuvRange,
    pub matrix: YuvMatrix,
}

impl YuvColorSpace {
    /// Default color space for raw V4L2/MSMF YUV sources (`Limited`, BT.709 for ≥720p else BT.601).
    pub const fn for_raw_yuv(height: u32) -> Self {
        Self {
            range: YuvRange::Limited,
            matrix: if height >= 720 {
                YuvMatrix::Bt709
            } else {
                YuvMatrix::Bt601
            },
        }
    }

    /// Default color space for MJPEG JFIF sources (`Full`, BT.709 for ≥720p else BT.601).
    pub const fn for_mjpeg_jfif(height: u32) -> Self {
        Self {
            range: YuvRange::Full,
            matrix: if height >= 720 {
                YuvMatrix::Bt709
            } else {
                YuvMatrix::Bt601
            },
        }
    }
}

impl FrameFormat {
    /// Minimum bytes per row for `width` pixels. NV12 counts the luma plane; its chroma plane
    /// is half height at the same stride, which [`FrameLayout::byte_len`] adds.
    pub const fn min_row_bytes(&self, width: u32) -> usize {
        match self {
            FrameFormat::Rgba8Unorm | FrameFormat::Bgra8Unorm => width as usize * 4,
            FrameFormat::Yuyv => width as usize * 2,
            FrameFormat::Nv12 => width as usize,
            // Planar layouts pack each plane at a width-derived stride; the luma row is `width`.
            FrameFormat::PlanarYuv420 | FrameFormat::PlanarYuv422 | FrameFormat::PlanarYuv444 => {
                width as usize
            }
        }
    }
}

impl FrameLayout {
    /// A stride shorter than one row of pixels cannot describe this frame.
    pub fn stride_is_valid(&self) -> bool {
        self.stride_bytes as usize >= self.format.min_row_bytes(self.width)
    }

    /// Total bytes of all planes for one frame at this stride.
    pub fn byte_len(&self) -> usize {
        let w = self.width as usize;
        let h = self.height as usize;
        match self.format {
            // Planar planes pack at width-derived strides (matching `UnpackUniforms::for_format`),
            // so the total is independent of `stride_bytes`.
            FrameFormat::PlanarYuv420 => w * h + 2 * w.div_ceil(2) * h.div_ceil(2),
            FrameFormat::PlanarYuv422 => w * h + 2 * w.div_ceil(2) * h,
            FrameFormat::PlanarYuv444 => w * h * 3,
            FrameFormat::Nv12 => {
                let stride = self.stride_bytes as usize;
                h * stride + h.div_ceil(2) * stride
            }
            FrameFormat::Rgba8Unorm | FrameFormat::Bgra8Unorm | FrameFormat::Yuyv => {
                h * self.stride_bytes as usize
            }
        }
    }

    /// Minimum row byte stride rounded up to `alignment` (typically 256 B for `wgpu` copies, AM-33).
    pub const fn aligned_row_bytes(&self, alignment: u32) -> usize {
        let row = self.format.min_row_bytes(self.width);
        let align = alignment as usize;
        if align <= 1 {
            row
        } else {
            row.div_ceil(align) * align
        }
    }

    /// Whether `stride_bytes` satisfies `wgpu::COPY_BYTES_PER_ROW_ALIGNMENT` (256 B, AM-33).
    pub const fn is_wgpu_row_aligned(&self) -> bool {
        self.stride_bytes
            .is_multiple_of(WGPU_COPY_BYTES_PER_ROW_ALIGNMENT)
    }

    /// Whether either frame dimension is zero.
    pub const fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nv12_counts_luma_and_chroma_planes() {
        let frame = FrameLayout {
            width: 4,
            height: 4,
            stride_bytes: 4,
            format: FrameFormat::Nv12,
        };
        assert_eq!(frame.byte_len(), 24); // 16 luma + 8 chroma
    }

    #[test]
    fn odd_height_nv12_pads_the_chroma_plane() {
        let frame = FrameLayout {
            width: 4,
            height: 3,
            stride_bytes: 4,
            format: FrameFormat::Nv12,
        };
        assert_eq!(frame.byte_len(), 20); // 12 luma + 8 chroma
    }

    #[test]
    fn packed_formats_are_one_plane() {
        let rgba = FrameLayout {
            width: 640,
            height: 480,
            stride_bytes: 2560,
            format: FrameFormat::Rgba8Unorm,
        };
        assert_eq!(rgba.byte_len(), 1_228_800);

        let yuyv = FrameLayout {
            width: 640,
            height: 480,
            stride_bytes: 1280,
            format: FrameFormat::Yuyv,
        };
        assert_eq!(yuyv.byte_len(), 614_400);
        assert_eq!(yuyv.format.min_row_bytes(640), 1280);
    }

    #[test]
    fn stride_below_one_row_is_rejected() {
        let bad = FrameLayout {
            width: 640,
            height: 480,
            stride_bytes: 1024,
            format: FrameFormat::Yuyv,
        };
        assert!(!bad.stride_is_valid());
    }

    #[test]
    fn frame_seq_wraps_on_max() {
        assert_eq!(FrameSeq(0).next(), FrameSeq(1));
        assert_eq!(FrameSeq(41).raw(), 41);
        assert_eq!(FrameSeq(u64::MAX).next(), FrameSeq(0));
    }

    #[test]
    fn aligned_row_bytes_rounds_up_to_256() {
        // 640 * 2 = 1280 = 5 * 256 (already aligned)
        let yuyv_sd = FrameLayout {
            width: 640,
            height: 480,
            stride_bytes: 1280,
            format: FrameFormat::Yuyv,
        };
        assert_eq!(yuyv_sd.aligned_row_bytes(256), 1280);
        assert!(yuyv_sd.is_wgpu_row_aligned());

        // 1920 * 2 = 3840 = 15 * 256
        // 1280 * 4 = 5120; 641 * 4 = 2564 -> 2816
        let odd_rgba = FrameLayout {
            width: 641,
            height: 360,
            stride_bytes: 2564,
            format: FrameFormat::Rgba8Unorm,
        };
        assert_eq!(odd_rgba.aligned_row_bytes(256), 2816);
        assert_eq!(odd_rgba.aligned_row_bytes(0), 2564);
        assert!(!odd_rgba.is_wgpu_row_aligned());
        assert!(!odd_rgba.is_empty());
        assert!(FrameLayout {
            width: 0,
            height: 480,
            stride_bytes: 0,
            format: FrameFormat::Rgba8Unorm,
        }
        .is_empty());
    }

    #[test]
    fn yuv_color_space_selects_range_and_matrix() {
        assert_eq!(
            YuvColorSpace::for_raw_yuv(1080),
            YuvColorSpace {
                range: YuvRange::Limited,
                matrix: YuvMatrix::Bt709,
            }
        );
        assert_eq!(
            YuvColorSpace::for_raw_yuv(720),
            YuvColorSpace {
                range: YuvRange::Limited,
                matrix: YuvMatrix::Bt709,
            }
        );
        assert_eq!(
            YuvColorSpace::for_raw_yuv(480),
            YuvColorSpace {
                range: YuvRange::Limited,
                matrix: YuvMatrix::Bt601,
            }
        );
        assert_eq!(
            YuvColorSpace::for_mjpeg_jfif(1080),
            YuvColorSpace {
                range: YuvRange::Full,
                matrix: YuvMatrix::Bt709,
            }
        );
        assert_eq!(
            YuvColorSpace::for_mjpeg_jfif(480),
            YuvColorSpace {
                range: YuvRange::Full,
                matrix: YuvMatrix::Bt601,
            }
        );
    }

    #[test]
    fn letterbox_uv_fit_preserves_aspect_and_handles_edges() {
        assert_eq!(LetterboxUv::default(), LetterboxUv::IDENTITY);
        assert_eq!(
            LetterboxUv::fit(1920, 1080, 1280, 720),
            LetterboxUv::IDENTITY
        );
        assert_eq!(LetterboxUv::fit(256, 256, 512, 512), LetterboxUv::IDENTITY);
        assert_eq!(LetterboxUv::fit(0, 1080, 256, 256), LetterboxUv::IDENTITY);
        assert_eq!(LetterboxUv::fit(1920, 0, 256, 256), LetterboxUv::IDENTITY);
        assert_eq!(LetterboxUv::fit(1920, 1080, 0, 256), LetterboxUv::IDENTITY);
        assert_eq!(LetterboxUv::fit(1920, 1080, 256, 0), LetterboxUv::IDENTITY);

        let landscape = LetterboxUv::fit(1920, 1080, 256, 256);
        assert_eq!(landscape.u0, 0.0);
        assert_eq!(landscape.du, 1.0);
        assert!((landscape.dv - 0.5625).abs() < 1e-6);
        assert!((landscape.v0 - 0.21875).abs() < 1e-6);
        assert!((landscape.v0 + landscape.dv + landscape.v0 - 1.0).abs() < 1e-6);

        let portrait = LetterboxUv::fit(1080, 1920, 256, 256);
        assert_eq!(portrait.v0, 0.0);
        assert_eq!(portrait.dv, 1.0);
        assert!((portrait.du - 0.5625).abs() < 1e-6);
        assert!((portrait.u0 - 0.21875).abs() < 1e-6);
        assert!((portrait.u0 + portrait.du + portrait.u0 - 1.0).abs() < 1e-6);
    }
}
