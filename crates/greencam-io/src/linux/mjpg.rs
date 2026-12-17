//! MJPEG-to-planar-YUV decoding via libjpeg-turbo (`tjDecompressToYUV2` / `tj3DecompressToYUV8`).

use core::fmt;

use turbojpeg::{Decompressor, Subsamp, YuvImage};

use crate::MjpgSubsampling;

/// Error returned when initializing or decoding an MJPEG frame into planar YUV.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MjpgDecodeError {
    InitFailed(String),
    DimensionMismatch {
        expected_width: u32,
        expected_height: u32,
        actual_width: usize,
        actual_height: usize,
    },
    UnsupportedSubsampling(Subsamp),
    BufferTooSmall {
        required: usize,
        actual: usize,
    },
    TurboJpeg(String),
}

impl fmt::Display for MjpgDecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InitFailed(msg) => {
                write!(f, "failed to initialize TurboJPEG decompressor: {msg}")
            }
            Self::DimensionMismatch {
                expected_width,
                expected_height,
                actual_width,
                actual_height,
            } => write!(
                f,
                "JPEG dimensions {actual_width}x{actual_height} do not match expected {expected_width}x{expected_height}"
            ),
            Self::UnsupportedSubsampling(subsamp) => {
                write!(f, "unsupported JPEG chrominance subsampling: {subsamp:?}")
            }
            Self::BufferTooSmall { required, actual } => write!(
                f,
                "destination buffer too small: need {required} bytes, got {actual}"
            ),
            Self::TurboJpeg(msg) => write!(f, "TurboJPEG decode error: {msg}"),
        }
    }
}

impl std::error::Error for MjpgDecodeError {}

/// Reusable TurboJPEG decompressor for zero-allocation per-frame MJPEG -> planar YUV decode.
#[derive(Debug)]
pub struct MjpgDecoder {
    decompressor: Decompressor,
    #[cfg(test)]
    _instance_count: countme::Count<Self>,
}

impl MjpgDecoder {
    /// Initializes a reusable TurboJPEG decompressor (called once at `open()`, never per frame).
    pub fn new() -> Result<Self, MjpgDecodeError> {
        let decompressor =
            Decompressor::new().map_err(|err| MjpgDecodeError::InitFailed(err.to_string()))?;
        Ok(Self {
            decompressor,
            #[cfg(test)]
            _instance_count: countme::Count::default(),
        })
    }

    /// Decodes `jpeg` directly into planar YUV bytes in `dst` (`align = 1`, zero per-frame alloc).
    pub fn decode_to_yuv_planes(
        &mut self,
        jpeg: &[u8],
        expected_width: u32,
        expected_height: u32,
        dst: &mut [u8],
    ) -> Result<(MjpgSubsampling, usize), MjpgDecodeError> {
        let header = self
            .decompressor
            .read_header(jpeg)
            .map_err(|err| MjpgDecodeError::TurboJpeg(err.to_string()))?;

        let expected_w =
            usize::try_from(expected_width).map_err(|_| MjpgDecodeError::DimensionMismatch {
                expected_width,
                expected_height,
                actual_width: header.width,
                actual_height: header.height,
            })?;
        let expected_h =
            usize::try_from(expected_height).map_err(|_| MjpgDecodeError::DimensionMismatch {
                expected_width,
                expected_height,
                actual_width: header.width,
                actual_height: header.height,
            })?;

        if expected_w == 0
            || expected_h == 0
            || header.width != expected_w
            || header.height != expected_h
        {
            return Err(MjpgDecodeError::DimensionMismatch {
                expected_width,
                expected_height,
                actual_width: header.width,
                actual_height: header.height,
            });
        }

        let mapped_subsamp = match header.subsamp {
            Subsamp::Sub2x2 => MjpgSubsampling::Yuv420,
            Subsamp::Sub2x1 => MjpgSubsampling::Yuv422,
            Subsamp::None => MjpgSubsampling::Yuv444,
            other => return Err(MjpgDecodeError::UnsupportedSubsampling(other)),
        };

        let needed = turbojpeg::yuv_pixels_len(header.width, 1, header.height, header.subsamp)
            .map_err(|err| MjpgDecodeError::TurboJpeg(err.to_string()))?;

        if dst.len() < needed {
            return Err(MjpgDecodeError::BufferTooSmall {
                required: needed,
                actual: dst.len(),
            });
        }

        let output = YuvImage {
            pixels: &mut dst[..needed],
            width: header.width,
            align: 1,
            height: header.height,
            subsamp: header.subsamp,
        };

        self.decompressor
            .decompress_to_yuv(jpeg, output)
            .map_err(|err| MjpgDecodeError::TurboJpeg(err.to_string()))?;

        Ok((mapped_subsamp, needed))
    }
}

#[cfg(test)]
pub(super) static COUNTME_GUARD: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    use turbojpeg::{Compressor, Image, PixelFormat, Subsamp};

    use super::*;

    fn encode_solid_rgb_jpeg(
        width: usize,
        height: usize,
        rgb: [u8; 3],
        subsamp: Subsamp,
    ) -> Vec<u8> {
        let mut pixels = Vec::with_capacity(width * height * 3);
        for _ in 0..(width * height) {
            pixels.extend_from_slice(&rgb);
        }
        let image = Image {
            pixels: pixels.as_slice(),
            width,
            pitch: width * 3,
            height,
            format: PixelFormat::RGB,
        };
        let mut compressor = Compressor::new().expect("turbojpeg compressor should init");
        compressor
            .set_subsamp(subsamp)
            .expect("subsamp should be valid");
        compressor.set_quality(95).expect("quality should be valid");
        compressor
            .compress_to_vec(image)
            .expect("test JPEG compression should succeed")
    }

    #[test]
    fn decodes_420_and_422_jpegs_into_planar_yuv() {
        let _guard = COUNTME_GUARD.lock().unwrap_or_else(|e| e.into_inner());
        let (w, h) = (16_u32, 8_u32);
        // Pure green in RGB: R=0, G=255, B=0 -> Y ~ 150, U ~ 44, V ~ 21 in JFIF full range.
        let jpeg_420 = encode_solid_rgb_jpeg(w as usize, h as usize, [0, 255, 0], Subsamp::Sub2x2);
        let jpeg_422 = encode_solid_rgb_jpeg(w as usize, h as usize, [0, 255, 0], Subsamp::Sub2x1);

        let mut decoder = MjpgDecoder::new().expect("MjpgDecoder should init");
        let mut dst = vec![0_u8; (w * h * 3) as usize];

        let (subsamp_420, len_420) = decoder
            .decode_to_yuv_planes(&jpeg_420, w, h, &mut dst)
            .expect("4:2:0 decode should succeed");
        assert_eq!(subsamp_420, MjpgSubsampling::Yuv420);
        // 16*8 Y + 8*4 U + 8*4 V = 128 + 32 + 32 = 192 bytes.
        assert_eq!(len_420, 192);
        assert!((145..=155).contains(&dst[0]), "Y={}", dst[0]);
        assert!((38..=50).contains(&dst[128]), "U={}", dst[128]);
        assert!((15..=28).contains(&dst[160]), "V={}", dst[160]);

        dst.fill(0);
        let (subsamp_422, len_422) = decoder
            .decode_to_yuv_planes(&jpeg_422, w, h, &mut dst)
            .expect("4:2:2 decode should succeed");
        assert_eq!(subsamp_422, MjpgSubsampling::Yuv422);
        // 16*8 Y + 8*8 U + 8*8 V = 128 + 64 + 64 = 256 bytes.
        assert_eq!(len_422, 256);
        assert!((145..=155).contains(&dst[0]), "Y={}", dst[0]);
        assert!((38..=50).contains(&dst[128]), "U={}", dst[128]);
        assert!((15..=28).contains(&dst[192]), "V={}", dst[192]);
    }

    #[test]
    fn repeated_decodes_reuse_single_decoder_with_zero_countme_growth() {
        let _guard = COUNTME_GUARD.lock().unwrap_or_else(|e| e.into_inner());
        countme::enable(true);
        let (w, h) = (32_u32, 16_u32);
        let jpeg = encode_solid_rgb_jpeg(w as usize, h as usize, [120, 180, 90], Subsamp::Sub2x2);

        let mut decoder = MjpgDecoder::new().expect("MjpgDecoder should init");
        let before = countme::get::<MjpgDecoder>();
        let mut dst = vec![0_u8; (w * h * 3) as usize];
        let mut first_frame = Vec::new();

        for i in 0..32 {
            let (subsamp, written) = decoder
                .decode_to_yuv_planes(&jpeg, w, h, &mut dst)
                .expect("repeated decode should succeed");
            assert_eq!(subsamp, MjpgSubsampling::Yuv420);
            assert_eq!(written, 32 * 16 * 3 / 2);
            if i == 0 {
                first_frame.extend_from_slice(&dst[..written]);
            } else {
                assert_eq!(&dst[..written], first_frame.as_slice());
            }
        }

        let after = countme::get::<MjpgDecoder>();
        assert_eq!(before.live, after.live);
        assert_eq!(before.total, after.total);
    }

    #[test]
    fn rejects_dimension_mismatch_small_buffer_unsupported_subsamp_and_corrupt_jpeg() {
        let _guard = COUNTME_GUARD.lock().unwrap_or_else(|e| e.into_inner());
        let jpeg_420 = encode_solid_rgb_jpeg(16, 8, [64, 128, 192], Subsamp::Sub2x2);
        let jpeg_gray = encode_solid_rgb_jpeg(16, 8, [64, 64, 64], Subsamp::Gray);

        let mut decoder = MjpgDecoder::new().expect("MjpgDecoder should init");
        let mut dst = vec![0_u8; 16 * 8 * 3];

        // Dimension mismatch
        assert_eq!(
            decoder.decode_to_yuv_planes(&jpeg_420, 32, 8, &mut dst),
            Err(MjpgDecodeError::DimensionMismatch {
                expected_width: 32,
                expected_height: 8,
                actual_width: 16,
                actual_height: 8,
            })
        );

        // Destination buffer too small
        let mut tiny = vec![0_u8; 64];
        assert_eq!(
            decoder.decode_to_yuv_planes(&jpeg_420, 16, 8, &mut tiny),
            Err(MjpgDecodeError::BufferTooSmall {
                required: 192,
                actual: 64,
            })
        );

        // Unsupported grayscale subsampling
        assert_eq!(
            decoder.decode_to_yuv_planes(&jpeg_gray, 16, 8, &mut dst),
            Err(MjpgDecodeError::UnsupportedSubsampling(Subsamp::Gray))
        );

        // Corrupt / truncated JPEG returns an error without panicking
        assert!(matches!(
            decoder.decode_to_yuv_planes(b"not-a-jpeg", 16, 8, &mut dst),
            Err(MjpgDecodeError::TurboJpeg(_))
        ));
        let truncated = &jpeg_420[..jpeg_420.len() / 2];
        assert!(matches!(
            decoder.decode_to_yuv_planes(truncated, 16, 8, &mut dst),
            Err(MjpgDecodeError::TurboJpeg(_))
        ));
    }
}
