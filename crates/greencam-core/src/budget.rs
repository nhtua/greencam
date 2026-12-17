//! Canonical §5 stage budget, system gate, ring depth, bus size, and YUV range constants.
//!
//! Authority: `docs/design/06-roadmap.md` §2 and `docs/greencam_architecture_design_document.md`
//! §5 (AM-11). Constants here mirror those documents verbatim; never re-baseline locally.

// ---- GPU-EP stage targets (nanoseconds, design doc §5, 06-roadmap.md §2) ----

/// Raw NV12/YUYV capture + mapped ingest + WGSL unpack target: 1.5 ms.
pub const CAPTURE_INGEST_RAW_TARGET_NS: u64 = 1_500_000;
/// MJPG 1080p60 planar-YUV decode (`tjDecompressToYUV2`) + upload proposed ceiling: 5.0 ms (AM-14, AM-29).
pub const CAPTURE_INGEST_MJPG_PROPOSED_NS: u64 = 5_000_000;
/// GPU-EP inference median band lower bound: 3.0 ms.
pub const INFERENCE_GPU_MEDIAN_MIN_NS: u64 = 3_000_000;
/// GPU-EP inference median band upper bound: 6.0 ms.
pub const INFERENCE_GPU_MEDIAN_MAX_NS: u64 = 6_000_000;
/// GPU-EP inference decouple threshold (> 8 ms decouples to 30 Hz).
pub const INFERENCE_DECOUPLE_THRESHOLD_NS: u64 = 8_000_000;
/// Tier-1 declarative `.gcplug` control target: 0 ms (AM-32).
pub const CONTROL_TIER1_TARGET_NS: u64 = 0;
/// Tier-2 opt-in `wasmi` `update()` control target across active plugins: 0.5 ms (AM-32).
pub const CONTROL_TIER2_TARGET_NS: u64 = 500_000;
/// Multi-layer WGSL compositing target band lower bound: 1.5 ms.
pub const COMPOSITE_MIN_NS: u64 = 1_500_000;
/// Multi-layer WGSL compositing target band upper bound: 2.5 ms.
pub const COMPOSITE_MAX_NS: u64 = 2_500_000;
/// Virtual camera pack + async readback output target: 1.0 ms.
pub const OUTPUT_TARGET_NS: u64 = 1_000_000;

// ---- System gates per capture class (nanoseconds, AM-25, 06-roadmap.md §1-§2) ----

/// Raw NV12/YUYV 1080p60 system gate: total active frame time p95 <= 11.5 ms.
pub const SYSTEM_GATE_RAW_YUV_P95_NS: u64 = 11_500_000;
/// MJPG 1080p60 (USB2 mainstream, 30 Hz output path) gate: p95 <= 22.0 ms.
pub const SYSTEM_GATE_MJPG_30HZ_P95_NS: u64 = 22_000_000;
/// Nominal 60 Hz frame period (16.67 ms).
pub const FRAME_PERIOD_60HZ_NS: u64 = 16_666_667;
/// Nominal 30 Hz frame period (33.33 ms).
pub const FRAME_PERIOD_30HZ_NS: u64 = 33_333_333;

// ---- End-to-end glass-to-glass latency (frame periods, AM-15) ----

/// Glass-to-glass median target in frame periods.
pub const GLASS_TO_GLASS_MEDIAN_MAX_PERIODS: u32 = 3;
/// Glass-to-glass p95 ceiling in frame periods.
pub const GLASS_TO_GLASS_P95_MAX_PERIODS: u32 = 4;

// ---- CPU-EP fallback ceilings (nanoseconds, AM-28, M-C1; never compared to 16.67 ms) ----

/// CPU-EP fallback capture + ingest ceiling: 2.0 ms.
pub const CPU_EP_CAPTURE_INGEST_MAX_NS: u64 = 2_000_000;
/// CPU-EP fallback decoupled inference ceiling (256 px): 35.0 ms.
pub const CPU_EP_INFERENCE_MAX_NS: u64 = 35_000_000;
/// CPU-EP fallback control share ceiling: 2.0 ms (AM-4).
pub const CPU_EP_CONTROL_MAX_NS: u64 = 2_000_000;
/// CPU-EP fallback active GPU composite ceiling: 3.0 ms (AM-28).
pub const CPU_EP_GPU_COMPOSITE_MAX_NS: u64 = 3_000_000;
/// CPU-EP fallback output ceiling: 2.0 ms.
pub const CPU_EP_OUTPUT_MAX_NS: u64 = 2_000_000;
/// CPU-EP fallback mask cadence ceiling (>= 20 Hz): 50.0 ms.
pub const CPU_EP_MASK_CADENCE_MAX_NS: u64 = 50_000_000;

// ---- Ring depths & GPU buffer copy alignment (AM-13, AM-29, AM-33) ----

/// Render-owned `MAP_WRITE | COPY_SRC` ingest staging ring depth.
pub const INGEST_RING_SLOTS: usize = 3;
/// Render-owned `MAP_READ | COPY_DST` model-input ring depth (skip-on-full).
pub const MODEL_INPUT_RING_SLOTS: usize = 2;
/// Render-owned `MAP_READ | COPY_DST` sink mailbox ring depth (published vs acquired).
pub const SINK_MAILBOX_SLOTS: usize = 4;
/// WebGPU `COPY_BYTES_PER_ROW_ALIGNMENT` requirement (256 B).
pub const WGPU_COPY_BYTES_PER_ROW_ALIGNMENT: u32 = 256;

// ---- Bus & ABI byte sizes (AM-13, AM-27, AM-29) ----

/// 256x256 RGB8 model-input readback slot size (256 * 256 * 3).
pub const MODEL_INPUT_RGB8_256_BYTES: usize = 196_608;
/// 512x512 RGB8 model-input readback slot size (512 * 512 * 3).
pub const MODEL_INPUT_RGB8_512_BYTES: usize = 786_432;
/// 256x256 MODNet R8Unorm mask upload size (256 * 256).
pub const MASK_R8_256_BYTES: usize = 65_536;
/// 256x256 RVM Rgba8Unorm mask upload size (256 * 256 * 4).
pub const MASK_RGBA8_256_BYTES: usize = 262_144;
/// Frozen per-plugin per-frame uniform ceiling (64 KiB, AM-27).
pub const MAX_UNIFORM_BYTES: usize = 65_536;

// ---- YUV range bounds (AM-17, AM-33) ----

pub const YUV_LIMITED_Y_MIN: u8 = 16;
pub const YUV_LIMITED_Y_MAX: u8 = 235;
pub const YUV_LIMITED_UV_MIN: u8 = 16;
pub const YUV_LIMITED_UV_MAX: u8 = 240;
pub const YUV_FULL_MIN: u8 = 0;
pub const YUV_FULL_MAX: u8 = 255;

// ---- Compile-time arithmetic invariants ----

const _: () = assert!(MODEL_INPUT_RGB8_256_BYTES == 256 * 256 * 3);
const _: () = assert!(MODEL_INPUT_RGB8_512_BYTES == 512 * 512 * 3);
const _: () = assert!(MASK_R8_256_BYTES == 256 * 256);
const _: () = assert!(MASK_RGBA8_256_BYTES == 256 * 256 * 4);
const _: () = assert!(MAX_UNIFORM_BYTES == 64 * 1024);
const _: () = assert!(INGEST_RING_SLOTS == 3);
const _: () = assert!(MODEL_INPUT_RING_SLOTS == 2);
const _: () = assert!(SINK_MAILBOX_SLOTS == 4);
const _: () = assert!(SYSTEM_GATE_RAW_YUV_P95_NS < FRAME_PERIOD_60HZ_NS);
const _: () = assert!(SYSTEM_GATE_MJPG_30HZ_P95_NS < FRAME_PERIOD_30HZ_NS);
const _: () = assert!(GLASS_TO_GLASS_MEDIAN_MAX_PERIODS < GLASS_TO_GLASS_P95_MAX_PERIODS);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpu_ep_stage_targets_stay_within_system_gates() {
        let raw_max_sum = CAPTURE_INGEST_RAW_TARGET_NS
            + INFERENCE_GPU_MEDIAN_MAX_NS
            + CONTROL_TIER2_TARGET_NS
            + COMPOSITE_MAX_NS
            + OUTPUT_TARGET_NS;
        assert_eq!(raw_max_sum, SYSTEM_GATE_RAW_YUV_P95_NS);

        let mjpg_max_sum = CAPTURE_INGEST_MJPG_PROPOSED_NS
            + INFERENCE_GPU_MEDIAN_MAX_NS
            + CONTROL_TIER2_TARGET_NS
            + COMPOSITE_MAX_NS
            + OUTPUT_TARGET_NS;
        assert!(mjpg_max_sum <= SYSTEM_GATE_MJPG_30HZ_P95_NS);
    }

    #[test]
    fn cpu_ep_shares_stay_within_mask_cadence() {
        let cpu_sum = CPU_EP_CAPTURE_INGEST_MAX_NS
            + CPU_EP_INFERENCE_MAX_NS
            + CPU_EP_CONTROL_MAX_NS
            + CPU_EP_GPU_COMPOSITE_MAX_NS
            + CPU_EP_OUTPUT_MAX_NS;
        assert!(cpu_sum <= CPU_EP_MASK_CADENCE_MAX_NS);
    }
}
