//! Two-tier control-plane ABI headers (AM-27, AM-32, AGENTS.md).

use std::borrow::Cow;

use crate::inference::{HandLandmarks, Handedness, PipelineError};

pub use crate::budget::MAX_UNIFORM_BYTES;

/// Compact silhouette grid width (cells, y-down output-preset space).
pub const SILHOUETTE_GRID_W: usize = 64;
/// Compact silhouette grid height (cells, y-down output-preset space).
pub const SILHOUETTE_GRID_H: usize = 36;
/// Compact silhouette grid cell count (`64 * 36 = 2,304` bytes).
pub const SILHOUETTE_GRID_LEN: usize = SILHOUETTE_GRID_W * SILHOUETTE_GRID_H;
/// Fixed byte size of [`WasmUpdateInputHeader`] at `gc_input_ptr() + 0`.
pub const WASM_INPUT_HEADER_BYTES: usize = 2_928;
/// Fixed byte size of the Tier-2 output header (`UpdateResult` 12 B + 4 B pad).
pub const WASM_OUTPUT_HEADER_BYTES: usize = 16;

/// Host ABI version expected in [`UpdateResult::abi_version`].
pub const HOST_API_VERSION: u32 = 1;

/// ASCII `"GCUR"` (`GreenCam UpdateResult`) encoded in little-endian.
pub const UPDATE_RESULT_MAGIC: u32 = 0x5255_4347;

/// Per-frame timing and surface dimensions passed into Tier 2 plugin `update()`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct FrameContext {
    pub dt_sec: f32,
    pub time_sec: f32,
    pub pts_ns: u64,
    pub width: u32,
    pub height: u32,
}

/// Fixed-layout status header returned by Tier 2 plugin `update()`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[repr(C)]
pub struct UpdateResult {
    pub magic: u32,
    pub abi_version: u16,
    /// `0` skips the plugin's GPU pass completely (0 GPU bandwidth, AM-32); non-zero executes it.
    pub active: u16,
    /// Validated against [`MAX_UNIFORM_BYTES`] (65,536 B, AM-27).
    pub uniform_len: u32,
}

/// Summary statistics for a compact [`SilhouetteFrame`] (56 B, `#[repr(C)]`).
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
pub struct SilhouetteSummary {
    /// `1` when a live matting silhouette is present, `0` otherwise.
    pub valid: u32,
    /// Fraction of active silhouette cells (`0.0..=1.0`).
    pub coverage: f32,
    /// Bounding box `[min_u, min_v, max_u, max_v]` in normalized y-down output UV.
    pub bbox_uv: [f32; 4],
    /// Alpha-weighted center of mass `[u, v]` in normalized y-down output UV.
    pub centroid_uv: [f32; 2],
    /// Mean frame-to-frame L1 silhouette delta (`0.0..=1.0`).
    pub motion_energy: f32,
    /// Always [`SILHOUETTE_GRID_W`] (`64`).
    pub grid_width: u32,
    /// Always [`SILHOUETTE_GRID_H`] (`36`).
    pub grid_height: u32,
    /// Explicit alignment padding.
    pub _pad: u32,
    /// Capture timestamp of the matting frame in nanoseconds.
    pub pts_ns: u64,
}

impl Default for SilhouetteSummary {
    fn default() -> Self {
        Self {
            valid: 0,
            coverage: 0.0,
            bbox_uv: [0.0; 4],
            centroid_uv: [0.5, 0.5],
            motion_energy: 0.0,
            grid_width: SILHOUETTE_GRID_W as u32,
            grid_height: SILHOUETTE_GRID_H as u32,
            _pad: 0,
            pts_ns: 0,
        }
    }
}

/// Compact row-major 64x36 soft-alpha silhouette snapshot (2,360 B, `#[repr(C)]`).
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
pub struct SilhouetteFrame {
    pub summary: SilhouetteSummary,
    /// Row-major `64x36`, row `0` = top, soft alpha `0..=255`.
    pub grid: [u8; SILHOUETTE_GRID_LEN],
}

impl Default for SilhouetteFrame {
    fn default() -> Self {
        Self {
            summary: SilhouetteSummary::default(),
            grid: [0u8; SILHOUETTE_GRID_LEN],
        }
    }
}

/// Hand-tracking input header passed to Tier-2 plugins (536 B, `#[repr(C)]`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct WasmTrackingInput {
    /// Bit 0 = `hands[0]`, bit 1 = `hands[1]` (`0` in M7).
    pub hand_mask: u32,
    /// `GestureFlags` bitmask (`0` in M7).
    pub gestures: u32,
    /// Capture timestamp in nanoseconds (`0` in M7).
    pub pts_ns: u64,
    /// Up to two detected hands (`2 * 260` B; zeroed in M7).
    pub hands: [HandLandmarks; 2],
}

/// Fixed-layout input header written at `gc_input_ptr()` (2,928 B, `#[repr(C)]`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct WasmUpdateInputHeader {
    pub frame: FrameContext,
    /// Stable `LayerInstance::instance_id` for deterministic guest PRNG seeding.
    pub instance_seed: u64,
    pub silhouette: SilhouetteFrame,
    pub tracking: WasmTrackingInput,
}

const _: () = assert!(core::mem::size_of::<FrameContext>() == 24);
const _: () = assert!(core::mem::align_of::<FrameContext>() == 8);
const _: () = assert!(core::mem::offset_of!(FrameContext, dt_sec) == 0);
const _: () = assert!(core::mem::offset_of!(FrameContext, time_sec) == 4);
const _: () = assert!(core::mem::offset_of!(FrameContext, pts_ns) == 8);
const _: () = assert!(core::mem::offset_of!(FrameContext, width) == 16);
const _: () = assert!(core::mem::offset_of!(FrameContext, height) == 20);
const _: () = assert!(core::mem::size_of::<UpdateResult>() == 12);
const _: () = assert!(core::mem::align_of::<UpdateResult>() == 4);
const _: () = assert!(core::mem::size_of::<SilhouetteSummary>() == 56);
const _: () = assert!(core::mem::align_of::<SilhouetteSummary>() == 8);
const _: () = assert!(core::mem::offset_of!(SilhouetteSummary, valid) == 0);
const _: () = assert!(core::mem::offset_of!(SilhouetteSummary, coverage) == 4);
const _: () = assert!(core::mem::offset_of!(SilhouetteSummary, bbox_uv) == 8);
const _: () = assert!(core::mem::offset_of!(SilhouetteSummary, centroid_uv) == 24);
const _: () = assert!(core::mem::offset_of!(SilhouetteSummary, motion_energy) == 32);
const _: () = assert!(core::mem::offset_of!(SilhouetteSummary, grid_width) == 36);
const _: () = assert!(core::mem::offset_of!(SilhouetteSummary, grid_height) == 40);
const _: () = assert!(core::mem::offset_of!(SilhouetteSummary, _pad) == 44);
const _: () = assert!(core::mem::offset_of!(SilhouetteSummary, pts_ns) == 48);
const _: () = assert!(core::mem::size_of::<SilhouetteFrame>() == 2_360);
const _: () = assert!(core::mem::align_of::<SilhouetteFrame>() == 8);
const _: () = assert!(core::mem::offset_of!(SilhouetteFrame, summary) == 0);
const _: () = assert!(core::mem::offset_of!(SilhouetteFrame, grid) == 56);
const _: () = assert!(core::mem::size_of::<WasmTrackingInput>() == 536);
const _: () = assert!(core::mem::align_of::<WasmTrackingInput>() == 8);
const _: () = assert!(core::mem::offset_of!(WasmTrackingInput, hand_mask) == 0);
const _: () = assert!(core::mem::offset_of!(WasmTrackingInput, gestures) == 4);
const _: () = assert!(core::mem::offset_of!(WasmTrackingInput, pts_ns) == 8);
const _: () = assert!(core::mem::offset_of!(WasmTrackingInput, hands) == 16);
const _: () = assert!(core::mem::size_of::<WasmUpdateInputHeader>() == WASM_INPUT_HEADER_BYTES);
const _: () = assert!(core::mem::align_of::<WasmUpdateInputHeader>() == 8);
const _: () = assert!(core::mem::offset_of!(WasmUpdateInputHeader, frame) == 0);
const _: () = assert!(core::mem::offset_of!(WasmUpdateInputHeader, instance_seed) == 24);
const _: () = assert!(core::mem::offset_of!(WasmUpdateInputHeader, silhouette) == 32);
const _: () = assert!(core::mem::offset_of!(WasmUpdateInputHeader, tracking) == 2_392);

#[inline]
fn write_u32_le(dst: &mut [u8], offset: usize, value: u32) {
    dst[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

#[inline]
fn write_u64_le(dst: &mut [u8], offset: usize, value: u64) {
    dst[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

#[inline]
fn write_f32_le(dst: &mut [u8], offset: usize, value: f32) {
    dst[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

impl WasmUpdateInputHeader {
    /// Serializes this header into the first [`WASM_INPUT_HEADER_BYTES`] (2,928)
    /// bytes of `dst` in little-endian layout without `unsafe`.
    ///
    /// # Panics
    /// Panics if `dst.len() < WASM_INPUT_HEADER_BYTES`.
    pub fn write_le_bytes(&self, dst: &mut [u8]) {
        assert!(
            dst.len() >= WASM_INPUT_HEADER_BYTES,
            "dst too small for WasmUpdateInputHeader: {} < {WASM_INPUT_HEADER_BYTES}",
            dst.len()
        );
        // FrameContext (0..24)
        write_f32_le(dst, 0, self.frame.dt_sec);
        write_f32_le(dst, 4, self.frame.time_sec);
        write_u64_le(dst, 8, self.frame.pts_ns);
        write_u32_le(dst, 16, self.frame.width);
        write_u32_le(dst, 20, self.frame.height);
        // instance_seed (24..32)
        write_u64_le(dst, 24, self.instance_seed);
        // SilhouetteSummary (32..88)
        let s = &self.silhouette.summary;
        write_u32_le(dst, 32, s.valid);
        write_f32_le(dst, 36, s.coverage);
        for (i, v) in s.bbox_uv.iter().enumerate() {
            write_f32_le(dst, 40 + i * 4, *v);
        }
        write_f32_le(dst, 56, s.centroid_uv[0]);
        write_f32_le(dst, 60, s.centroid_uv[1]);
        write_f32_le(dst, 64, s.motion_energy);
        write_u32_le(dst, 68, s.grid_width);
        write_u32_le(dst, 72, s.grid_height);
        write_u32_le(dst, 76, s._pad);
        write_u64_le(dst, 80, s.pts_ns);
        // Silhouette grid (88..2392)
        dst[88..88 + SILHOUETTE_GRID_LEN].copy_from_slice(&self.silhouette.grid);
        // WasmTrackingInput (2392..2928)
        let t = &self.tracking;
        write_u32_le(dst, 2_392, t.hand_mask);
        write_u32_le(dst, 2_396, t.gestures);
        write_u64_le(dst, 2_400, t.pts_ns);
        for (h_idx, hand) in t.hands.iter().enumerate() {
            let base = 2_408 + h_idx * 260;
            for (p_idx, pt) in hand.points.iter().enumerate() {
                let off = base + p_idx * 12;
                write_f32_le(dst, off, pt.x);
                write_f32_le(dst, off + 4, pt.y);
                write_f32_le(dst, off + 8, pt.z);
            }
            write_f32_le(dst, base + 252, hand.confidence);
            let handedness = match hand.handedness {
                Handedness::Left => 0u32,
                Handedness::Right => 1u32,
            };
            write_u32_le(dst, base + 256, handedness);
        }
    }
}

impl UpdateResult {
    /// Decodes an [`UpdateResult`] from the first 12 little-endian bytes of `src`
    /// without `unsafe`.
    ///
    /// # Panics
    /// Panics if `src.len() < 12`.
    pub fn from_le_bytes(src: &[u8]) -> Self {
        assert!(
            src.len() >= 12,
            "src too small for UpdateResult: {} < 12",
            src.len()
        );
        Self {
            magic: u32::from_le_bytes([src[0], src[1], src[2], src[3]]),
            abi_version: u16::from_le_bytes([src[4], src[5]]),
            active: u16::from_le_bytes([src[6], src[7]]),
            uniform_len: u32::from_le_bytes([src[8], src[9], src[10], src[11]]),
        }
    }

    /// Validates the ABI header and uniform payload length.
    ///
    /// Returns `Ok(false)` when `active == 0` (pass skipped), `Ok(true)` when
    /// `active != 0` and `uniform_len <= MAX_UNIFORM_BYTES`, or
    /// `Err(PipelineError::PluginTrapped(_))` on magic, version, or budget violations.
    pub fn validate(&self) -> Result<bool, PipelineError> {
        if self.magic != UPDATE_RESULT_MAGIC {
            return Err(PipelineError::PluginTrapped(Cow::Borrowed(
                "invalid UpdateResult magic",
            )));
        }
        if u32::from(self.abi_version) != HOST_API_VERSION {
            return Err(PipelineError::PluginTrapped(Cow::Borrowed(
                "UpdateResult abi_version mismatch",
            )));
        }
        if (self.uniform_len as usize) > MAX_UNIFORM_BYTES {
            return Err(PipelineError::PluginTrapped(Cow::Borrowed(
                "uniform_len exceeds MAX_UNIFORM_BYTES",
            )));
        }
        Ok(self.active != 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_result(active: u16, uniform_len: u32) -> UpdateResult {
        UpdateResult {
            magic: UPDATE_RESULT_MAGIC,
            abi_version: HOST_API_VERSION as u16,
            active,
            uniform_len,
        }
    }

    #[test]
    fn magic_bytes_match_little_endian_gcur() {
        assert_eq!(UPDATE_RESULT_MAGIC.to_le_bytes(), *b"GCUR");
    }

    #[test]
    fn validate_accepts_inactive_pass_and_returns_false() {
        let res = valid_result(0, 0);
        assert_eq!(res.validate(), Ok(false));
    }

    #[test]
    fn validate_accepts_active_pass_at_max_uniform_bytes() {
        assert_eq!(MAX_UNIFORM_BYTES, 65_536);
        let res = valid_result(1, MAX_UNIFORM_BYTES as u32);
        assert_eq!(res.validate(), Ok(true));

        let nonzero_res = valid_result(u16::MAX, 0);
        assert_eq!(nonzero_res.validate(), Ok(true));
    }

    #[test]
    fn validate_rejects_bad_magic() {
        let mut res = valid_result(1, 0);
        res.magic = 0xDEAD_BEEF;
        assert!(matches!(
            res.validate(),
            Err(PipelineError::PluginTrapped(_))
        ));

        res.active = 0;
        assert!(matches!(
            res.validate(),
            Err(PipelineError::PluginTrapped(_))
        ));
    }

    #[test]
    fn validate_rejects_wrong_abi_version() {
        let mut res = valid_result(1, 0);
        res.abi_version = 2;
        assert!(matches!(
            res.validate(),
            Err(PipelineError::PluginTrapped(_))
        ));

        res.abi_version = 0;
        res.active = 0;
        assert!(matches!(
            res.validate(),
            Err(PipelineError::PluginTrapped(_))
        ));
    }

    #[test]
    fn validate_rejects_uniform_len_above_max() {
        let res = valid_result(1, 65_537);
        assert!(matches!(
            res.validate(),
            Err(PipelineError::PluginTrapped(_))
        ));

        let inactive_over = valid_result(0, 65_537);
        assert!(matches!(
            inactive_over.validate(),
            Err(PipelineError::PluginTrapped(_))
        ));
    }

    #[test]
    fn update_result_from_le_bytes_round_trips() {
        let mut bytes = [0u8; 16];
        bytes[0..4].copy_from_slice(&UPDATE_RESULT_MAGIC.to_le_bytes());
        bytes[4..6].copy_from_slice(&(HOST_API_VERSION as u16).to_le_bytes());
        bytes[6..8].copy_from_slice(&1u16.to_le_bytes());
        bytes[8..12].copy_from_slice(&48u32.to_le_bytes());
        bytes[12..16].copy_from_slice(&0xDEAD_BEEFu32.to_le_bytes());

        let decoded = UpdateResult::from_le_bytes(&bytes[..12]);
        assert_eq!(decoded, valid_result(1, 48));
        assert_eq!(decoded.validate(), Ok(true));
    }

    #[test]
    fn wasm_update_input_header_write_le_bytes_matches_offsets() {
        use crate::inference::Landmark3D;

        let mut header = WasmUpdateInputHeader {
            frame: FrameContext {
                dt_sec: 1.0 / 60.0,
                time_sec: 12.5,
                pts_ns: 0x0102_0304_0506_0708,
                width: 1920,
                height: 1080,
            },
            instance_seed: 0xCAFE_BABE_1234_5678,
            silhouette: SilhouetteFrame::default(),
            tracking: WasmTrackingInput::default(),
        };
        header.silhouette.summary = SilhouetteSummary {
            valid: 1,
            coverage: 0.42,
            bbox_uv: [0.1, 0.2, 0.8, 0.9],
            centroid_uv: [0.45, 0.55],
            motion_energy: 0.15,
            grid_width: SILHOUETTE_GRID_W as u32,
            grid_height: SILHOUETTE_GRID_H as u32,
            _pad: 0,
            pts_ns: 999_888,
        };
        header.silhouette.grid[0] = 17;
        header.silhouette.grid[SILHOUETTE_GRID_LEN - 1] = 251;
        header.tracking.hand_mask = 0b10;
        header.tracking.gestures = 0b0101;
        header.tracking.pts_ns = 777_666;
        header.tracking.hands[1].points[20] = Landmark3D {
            x: 0.25,
            y: 0.5,
            z: -0.75,
        };
        header.tracking.hands[1].confidence = 0.91;
        header.tracking.hands[1].handedness = Handedness::Right;

        let mut buf = vec![0xAAu8; WASM_INPUT_HEADER_BYTES];
        header.write_le_bytes(&mut buf);

        assert_eq!(
            f32::from_le_bytes(buf[0..4].try_into().unwrap()),
            1.0 / 60.0
        );
        assert_eq!(f32::from_le_bytes(buf[4..8].try_into().unwrap()), 12.5);
        assert_eq!(
            u64::from_le_bytes(buf[8..16].try_into().unwrap()),
            0x0102_0304_0506_0708
        );
        assert_eq!(u32::from_le_bytes(buf[16..20].try_into().unwrap()), 1920);
        assert_eq!(u32::from_le_bytes(buf[20..24].try_into().unwrap()), 1080);
        assert_eq!(
            u64::from_le_bytes(buf[24..32].try_into().unwrap()),
            0xCAFE_BABE_1234_5678
        );
        assert_eq!(u32::from_le_bytes(buf[32..36].try_into().unwrap()), 1);
        assert_eq!(f32::from_le_bytes(buf[36..40].try_into().unwrap()), 0.42);
        assert_eq!(f32::from_le_bytes(buf[40..44].try_into().unwrap()), 0.1);
        assert_eq!(f32::from_le_bytes(buf[52..56].try_into().unwrap()), 0.9);
        assert_eq!(f32::from_le_bytes(buf[56..60].try_into().unwrap()), 0.45);
        assert_eq!(f32::from_le_bytes(buf[60..64].try_into().unwrap()), 0.55);
        assert_eq!(f32::from_le_bytes(buf[64..68].try_into().unwrap()), 0.15);
        assert_eq!(u32::from_le_bytes(buf[68..72].try_into().unwrap()), 64);
        assert_eq!(u32::from_le_bytes(buf[72..76].try_into().unwrap()), 36);
        assert_eq!(u32::from_le_bytes(buf[76..80].try_into().unwrap()), 0);
        assert_eq!(u64::from_le_bytes(buf[80..88].try_into().unwrap()), 999_888);
        assert_eq!(buf[88], 17);
        assert_eq!(buf[2_391], 251);
        assert_eq!(u32::from_le_bytes(buf[2_392..2_396].try_into().unwrap()), 2);
        assert_eq!(u32::from_le_bytes(buf[2_396..2_400].try_into().unwrap()), 5);
        assert_eq!(
            u64::from_le_bytes(buf[2_400..2_408].try_into().unwrap()),
            777_666
        );
        // hands[1].points[20] at 2408 + 260 + 20*12 = 2908
        assert_eq!(
            f32::from_le_bytes(buf[2_908..2_912].try_into().unwrap()),
            0.25
        );
        assert_eq!(
            f32::from_le_bytes(buf[2_912..2_916].try_into().unwrap()),
            0.5
        );
        assert_eq!(
            f32::from_le_bytes(buf[2_916..2_920].try_into().unwrap()),
            -0.75
        );
        assert_eq!(
            f32::from_le_bytes(buf[2_920..2_924].try_into().unwrap()),
            0.91
        );
        assert_eq!(u32::from_le_bytes(buf[2_924..2_928].try_into().unwrap()), 1);
    }
}
