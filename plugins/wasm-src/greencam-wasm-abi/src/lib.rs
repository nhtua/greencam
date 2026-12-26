//! Zero-dependency `no_std` mirror of `greencam-core::abi` and
//! `greencam-plugin::uniform::Tier1UniformHeader` for Tier-2 Wasm guest plugins.

#![no_std]

/// Host ABI version expected in [`UpdateResult::abi_version`].
pub const HOST_API_VERSION: u32 = 1;

/// ASCII `"GCUR"` (`GreenCam UpdateResult`) encoded in little-endian.
pub const UPDATE_RESULT_MAGIC: u32 = 0x5255_4347;

/// Maximum uniform payload size in bytes (`AM-27`).
pub const MAX_UNIFORM_BYTES: usize = 65_536;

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
/// Fixed byte size of [`Tier1UniformHeader`] at `gc_input_ptr() + 2928`.
pub const TIER1_UNIFORM_HEADER_BYTES: usize = 32;
/// Byte offset of [`Tier1UniformHeader`] inside the guest input buffer.
pub const TIER1_HEADER_OFFSET: usize = WASM_INPUT_HEADER_BYTES;
/// Byte offset of manifest params inside the guest input buffer.
pub const PARAMS_OFFSET: usize = WASM_INPUT_HEADER_BYTES + TIER1_UNIFORM_HEADER_BYTES;

/// Guest log severity levels accepted by the optional host import `env::gc_log`.
pub const LOG_LEVEL_ERROR: i32 = 0;
pub const LOG_LEVEL_INFO: i32 = 1;
pub const LOG_LEVEL_DEBUG: i32 = 2;

#[cfg(target_arch = "wasm32")]
extern "C" {
    fn gc_log(level: i32, ptr: i32, len: i32);
}

/// Emits a developer diagnostic message to GreenCam's opt-in `Plugin Guest` log channel.
///
/// No-op when `Plugin Guest` logging is disabled in GreenCam (default) or during native
/// `cargo test` runs. Messages longer than 256 bytes are truncated by the host, control
/// characters are sanitized, and at most 4 logs per `gc_init` / `gc_update` call are kept.
#[inline]
pub fn log_str(level: i32, msg: &str) {
    #[cfg(target_arch = "wasm32")]
    {
        if !msg.is_empty() {
            // SAFETY: `msg.as_ptr()` and `msg.len()` describe a valid slice in guest linear memory
            // for the duration of the synchronous host call; the host validates bounds before reading.
            unsafe {
                gc_log(level, msg.as_ptr() as i32, msg.len() as i32);
            }
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = (level, msg);
    }
}

/// Per-frame timing and surface dimensions passed into Tier-2 plugin `update()`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct FrameContext {
    pub dt_sec: f32,
    pub time_sec: f32,
    pub pts_ns: u64,
    pub width: u32,
    pub height: u32,
}

/// Fixed-layout status header returned by Tier-2 plugin `update()`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[repr(C)]
pub struct UpdateResult {
    pub magic: u32,
    pub abi_version: u16,
    pub active: u16,
    pub uniform_len: u32,
}

/// Hand chirality predicted alongside hand landmarks.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[repr(u32)]
pub enum Handedness {
    #[default]
    Left = 0,
    Right = 1,
}

/// Single normalized 3D keypoint (`#[repr(C)]`, 12 B).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct Landmark3D {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

/// 21 normalized 3D hand keypoints + confidence + handedness (`#[repr(C)]`, 260 B).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct HandLandmarks {
    pub points: [Landmark3D; 21],
    pub confidence: f32,
    pub handedness: Handedness,
}

/// Summary statistics for a compact [`SilhouetteFrame`] (56 B, `#[repr(C)]`).
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
pub struct SilhouetteSummary {
    pub valid: u32,
    pub coverage: f32,
    pub bbox_uv: [f32; 4],
    pub centroid_uv: [f32; 2],
    pub motion_energy: f32,
    pub grid_width: u32,
    pub grid_height: u32,
    pub _pad: u32,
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
    pub hand_mask: u32,
    pub gestures: u32,
    pub pts_ns: u64,
    pub hands: [HandLandmarks; 2],
}

/// Fixed-layout input header written at `gc_input_ptr()` (2,928 B, `#[repr(C)]`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct WasmUpdateInputHeader {
    pub frame: FrameContext,
    pub instance_seed: u64,
    pub silhouette: SilhouetteFrame,
    pub tracking: WasmTrackingInput,
}

/// Canonical 32-byte header mirroring `greencam_plugin::uniform::Tier1UniformHeader`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct Tier1UniformHeader {
    pub dt_sec: f32,
    pub time_sec: f32,
    pub width: f32,
    pub height: f32,
    pub opacity: f32,
    pub scope: u32,
    pub matte_threshold: f32,
    pub asset_slice: u32,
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
const _: () = assert!(core::mem::offset_of!(UpdateResult, magic) == 0);
const _: () = assert!(core::mem::offset_of!(UpdateResult, abi_version) == 4);
const _: () = assert!(core::mem::offset_of!(UpdateResult, active) == 6);
const _: () = assert!(core::mem::offset_of!(UpdateResult, uniform_len) == 8);

const _: () = assert!(core::mem::size_of::<Landmark3D>() == 12);
const _: () = assert!(core::mem::size_of::<HandLandmarks>() == 260);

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

const _: () = assert!(core::mem::size_of::<Tier1UniformHeader>() == TIER1_UNIFORM_HEADER_BYTES);
const _: () = assert!(core::mem::align_of::<Tier1UniformHeader>() == 4);
const _: () = assert!(core::mem::offset_of!(Tier1UniformHeader, dt_sec) == 0);
const _: () = assert!(core::mem::offset_of!(Tier1UniformHeader, time_sec) == 4);
const _: () = assert!(core::mem::offset_of!(Tier1UniformHeader, width) == 8);
const _: () = assert!(core::mem::offset_of!(Tier1UniformHeader, height) == 12);
const _: () = assert!(core::mem::offset_of!(Tier1UniformHeader, opacity) == 16);
const _: () = assert!(core::mem::offset_of!(Tier1UniformHeader, scope) == 20);
const _: () = assert!(core::mem::offset_of!(Tier1UniformHeader, matte_threshold) == 24);
const _: () = assert!(core::mem::offset_of!(Tier1UniformHeader, asset_slice) == 28);

/// Writes the 16-byte Tier-2 output header (`UpdateResult` + 4 B zero pad) into `dst`.
pub fn write_output_header(dst: &mut [u8], active: bool, uniform_len: u32) {
    dst[0..4].copy_from_slice(&UPDATE_RESULT_MAGIC.to_le_bytes());
    dst[4..6].copy_from_slice(&(HOST_API_VERSION as u16).to_le_bytes());
    dst[6..8].copy_from_slice(&u16::from(active).to_le_bytes());
    dst[8..12].copy_from_slice(&uniform_len.to_le_bytes());
    dst[12..16].copy_from_slice(&0u32.to_le_bytes());
}

/// Reads a little-endian `u32` at `offset` from `src`.
#[inline]
pub fn read_u32_le(src: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        src[offset],
        src[offset + 1],
        src[offset + 2],
        src[offset + 3],
    ])
}

/// Reads a little-endian `u64` at `offset` from `src`.
#[inline]
pub fn read_u64_le(src: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes([
        src[offset],
        src[offset + 1],
        src[offset + 2],
        src[offset + 3],
        src[offset + 4],
        src[offset + 5],
        src[offset + 6],
        src[offset + 7],
    ])
}

/// Reads a little-endian `f32` at `offset` from `src`.
#[inline]
pub fn read_f32_le(src: &[u8], offset: usize) -> f32 {
    f32::from_le_bytes([
        src[offset],
        src[offset + 1],
        src[offset + 2],
        src[offset + 3],
    ])
}

/// Writes a little-endian `f32` at `offset` into `dst`.
#[inline]
pub fn write_f32_le(dst: &mut [u8], offset: usize, value: f32) {
    dst[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

/// Writes a little-endian `u32` at `offset` into `dst`.
#[inline]
pub fn write_u32_le(dst: &mut [u8], offset: usize, value: u32) {
    dst[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_header_round_trip_and_constants() {
        let mut buf = [0xAAu8; WASM_OUTPUT_HEADER_BYTES];
        write_output_header(&mut buf, true, 48);
        assert_eq!(&buf[0..4], b"GCUR");
        assert_eq!(
            u16::from_le_bytes([buf[4], buf[5]]),
            HOST_API_VERSION as u16
        );
        assert_eq!(u16::from_le_bytes([buf[6], buf[7]]), 1);
        assert_eq!(read_u32_le(&buf, 8), 48);
        assert_eq!(read_u32_le(&buf, 12), 0);
        assert_eq!(TIER1_HEADER_OFFSET, 2_928);
        assert_eq!(PARAMS_OFFSET, 2_960);
    }
}
