//! Shared types for the GreenCam v2 pipeline. This crate links nothing: no wgpu, no ONNX
//! runtime, no Wasm, no camera framework, no display server. Platform crates implement against
//! these types, and dependencies stay one-way (`greencam-ui` -> platform crates -> core).

/// Pixel format at a pipeline edge. Design doc §3 Stage 1 and §8.2.1: raw YUV never lives in a
/// wgpu texture, it is unpacked from a buffer into [`FrameFormat::Rgba8Unorm`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FrameFormat {
    /// The single working format inside the pipeline.
    Rgba8Unorm,
    /// Sink-facing swap of the working format, for consumers that reject `Rgba8Unorm` (§7).
    Bgra8Unorm,
    /// Packed 4:2:2, 2 bytes per pixel (V4L2 `V4L2_PIX_FMT_YUYV`).
    Yuyv,
    /// Bi-planar 4:2:0: full luma plane, then a half-height interleaved UV plane (V4L2 `NV12`).
    Nv12,
}

/// Geometry of one image in memory.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FrameLayout {
    pub width: u32,
    pub height: u32,
    pub stride_bytes: u32,
    pub format: FrameFormat,
}

impl FrameFormat {
    /// Minimum bytes per row for `width` pixels. NV12 counts the luma plane; its chroma plane
    /// is half height at the same stride, which [`FrameLayout::byte_len`] adds.
    pub const fn min_row_bytes(&self, width: u32) -> usize {
        match self {
            FrameFormat::Rgba8Unorm | FrameFormat::Bgra8Unorm => width as usize * 4,
            FrameFormat::Yuyv => width as usize * 2,
            FrameFormat::Nv12 => width as usize,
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
        let rows = self.height as usize;
        let stride = self.stride_bytes as usize;
        if self.format == FrameFormat::Nv12 {
            rows * stride + rows.div_ceil(2) * stride
        } else {
            rows * stride
        }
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
}
