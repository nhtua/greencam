//! Tier-2 interactive Wasm proof plugin: `golden-aura`.
//!
//! Stateful, `no_std`, zero-allocation effect driven by the compact matting
//! silhouette summary (`SilhouetteSummary`). Charges glow energy with person
//! motion, decays smoothly when idle or occluded, and returns
//! `UpdateResult { active: 0, uniform_len: 0 }` when `energy < 0.005` so the
//! host skips the GPU pass completely (`AM-32`).

#![cfg_attr(target_arch = "wasm32", no_std)]

use core::cell::UnsafeCell;

use greencam_wasm_abi::{
    read_f32_le, read_u32_le, write_f32_le, write_output_header, PARAMS_OFFSET,
    TIER1_HEADER_OFFSET, WASM_INPUT_HEADER_BYTES, WASM_OUTPUT_HEADER_BYTES,
};

/// Exact byte size of `std140` `AuraUniforms` sent to `golden_aura.wgsl`.
pub const AURA_UNIFORM_BYTES: usize = 48;

/// Input buffer capacity (header + up to 256 B of manifest params).
pub const INPUT_CAP: usize = WASM_INPUT_HEADER_BYTES + 256;

/// Output buffer capacity (`UpdateResult` header + `AuraUniforms`).
pub const OUTPUT_CAP: usize = WASM_OUTPUT_HEADER_BYTES + AURA_UNIFORM_BYTES;

/// Minimum `params_len` expected from the host (`Tier1UniformHeader` + 32 B params).
const MIN_PARAMS_LEN: u32 = 64;

/// Byte offset of `SilhouetteSummary` inside `WasmUpdateInputHeader`.
const SILHOUETTE_OFFSET: usize = 32;
/// Byte offset of `Tier1UniformHeader::opacity` inside the input buffer.
const OPACITY_OFFSET: usize = TIER1_HEADER_OFFSET + 16; // 2944

const ENERGY_ACTIVE_THRESHOLD: f32 = 0.005;
const CHARGE_RATE_PER_SEC: f32 = 5.0;
const DECAY_RATE_PER_SEC: f32 = 2.5;
const CENTROID_RATE_PER_SEC: f32 = 8.0;
const MAX_DT_SEC: f32 = 0.05;
const TAU: f32 = core::f32::consts::TAU;

/// Persistent per-instance state across frames.
#[derive(Clone, Copy, Debug)]
struct AuraState {
    energy: f32,
    pulse_phase: f32,
    smooth_centroid: [f32; 2],
}

impl AuraState {
    const fn new() -> Self {
        Self {
            energy: 0.0,
            pulse_phase: 0.0,
            smooth_centroid: [0.5, 0.5],
        }
    }
}

#[repr(transparent)]
struct SyncCell<T>(UnsafeCell<T>);

// SAFETY: Wasm guest execution is single-threaded and non-reentrant inside the
// host's per-LayerInstance `wasmi::Store`. No references escape ABI entry points.
unsafe impl<T> Sync for SyncCell<T> {}

impl<T> SyncCell<T> {
    const fn new(value: T) -> Self {
        Self(UnsafeCell::new(value))
    }

    #[inline]
    fn as_ptr(&self) -> *mut T {
        self.0.get()
    }
}

static INPUT_BUF: SyncCell<[u8; INPUT_CAP]> = SyncCell::new([0u8; INPUT_CAP]);
static OUTPUT_BUF: SyncCell<[u8; OUTPUT_CAP]> = SyncCell::new([0u8; OUTPUT_CAP]);
static STATE: SyncCell<AuraState> = SyncCell::new(AuraState::new());

#[inline]
fn clamp_f32(v: f32, min: f32, max: f32) -> f32 {
    if v < min {
        min
    } else if v > max {
        max
    } else {
        v
    }
}

#[inline]
fn sanitize_clamp(v: f32, min: f32, max: f32, fallback: f32) -> f32 {
    if v.is_finite() {
        clamp_f32(v, min, max)
    } else {
        fallback
    }
}

/// Core per-frame update step separated from static globals for pure unit tests.
fn step_aura(
    state: &mut AuraState,
    input: &[u8],
    params_len: u32,
    output: &mut [u8; OUTPUT_CAP],
) -> i32 {
    if params_len < MIN_PARAMS_LEN || input.len() < PARAMS_OFFSET + 32 {
        return -1;
    }

    let dt = sanitize_clamp(read_f32_le(input, 0), 0.0, MAX_DT_SEC, 0.0);
    let time_sec = sanitize_clamp(read_f32_le(input, 4), 0.0, 1.0e9, 0.0);
    let width = read_u32_le(input, 16) as f32;
    let height = read_u32_le(input, 20) as f32;
    let aspect = if height > 1.0 { width / height } else { width };
    let aspect = sanitize_clamp(aspect, 0.1, 10.0, 16.0 / 9.0);

    // SilhouetteSummary (32..88).
    let valid = read_u32_le(input, SILHOUETTE_OFFSET);
    let coverage = sanitize_clamp(read_f32_le(input, SILHOUETTE_OFFSET + 4), 0.0, 1.0, 0.0);
    let centroid_u = sanitize_clamp(read_f32_le(input, SILHOUETTE_OFFSET + 24), 0.0, 1.0, 0.5);
    let centroid_v = sanitize_clamp(read_f32_le(input, SILHOUETTE_OFFSET + 28), 0.0, 1.0, 0.5);
    let motion_energy = sanitize_clamp(read_f32_le(input, SILHOUETTE_OFFSET + 32), 0.0, 1.0, 0.0);

    // Tier1UniformHeader::opacity (2944..2948).
    let opacity = sanitize_clamp(read_f32_le(input, OPACITY_OFFSET), 0.0, 1.0, 0.0);

    // Manifest std140 params (2960..2992).
    let color = [
        sanitize_clamp(read_f32_le(input, PARAMS_OFFSET), 0.0, 1.0, 1.0),
        sanitize_clamp(read_f32_le(input, PARAMS_OFFSET + 4), 0.0, 1.0, 0.78),
        sanitize_clamp(read_f32_le(input, PARAMS_OFFSET + 8), 0.0, 1.0, 0.22),
        sanitize_clamp(read_f32_le(input, PARAMS_OFFSET + 12), 0.0, 1.0, 1.0),
    ];
    let intensity = sanitize_clamp(read_f32_le(input, PARAMS_OFFSET + 16), 0.0, 2.0, 1.0);
    let radius = sanitize_clamp(read_f32_le(input, PARAMS_OFFSET + 20), 0.05, 0.50, 0.30);
    // Anchor halo pixel radius to the short side so 9:16 portrait matches 16:9.
    let size_scale = if height > 1.0 {
        width.min(height) / height
    } else {
        1.0
    };
    let radius = radius * size_scale;
    let pulse_speed = sanitize_clamp(read_f32_le(input, PARAMS_OFFSET + 24), 0.0, 4.0, 1.4);
    let motion_boost = sanitize_clamp(read_f32_le(input, PARAMS_OFFSET + 28), 0.0, 2.0, 1.0);

    let has_silhouette = valid != 0 && coverage >= 0.005;
    let target = if has_silhouette && intensity > 0.001 && opacity > 0.001 {
        clamp_f32(
            intensity * (0.75 + motion_energy * 6.0 * motion_boost),
            0.0,
            2.5,
        )
    } else {
        0.0
    };

    let rate = if target > state.energy {
        CHARGE_RATE_PER_SEC
    } else {
        DECAY_RATE_PER_SEC
    };
    let alpha = clamp_f32(dt * rate, 0.0, 1.0);
    state.energy = sanitize_clamp(
        state.energy + (target - state.energy) * alpha,
        0.0,
        2.5,
        0.0,
    );

    if has_silhouette {
        let c_alpha = clamp_f32(dt * CENTROID_RATE_PER_SEC, 0.0, 1.0);
        state.smooth_centroid[0] += (centroid_u - state.smooth_centroid[0]) * c_alpha;
        state.smooth_centroid[1] += (centroid_v - state.smooth_centroid[1]) * c_alpha;
    }

    state.pulse_phase += dt * pulse_speed;
    if !state.pulse_phase.is_finite() || state.pulse_phase < 0.0 {
        state.pulse_phase = 0.0;
    } else if state.pulse_phase >= TAU {
        state.pulse_phase -= TAU;
    }

    if state.energy < ENERGY_ACTIVE_THRESHOLD {
        write_output_header(output, false, 0);
        return 0;
    }

    write_output_header(output, true, AURA_UNIFORM_BYTES as u32);
    let dst = &mut output[WASM_OUTPUT_HEADER_BYTES..WASM_OUTPUT_HEADER_BYTES + AURA_UNIFORM_BYTES];
    write_f32_le(dst, 0, color[0]);
    write_f32_le(dst, 4, color[1]);
    write_f32_le(dst, 8, color[2]);
    write_f32_le(dst, 12, color[3]);
    write_f32_le(dst, 16, state.energy);
    write_f32_le(dst, 20, radius);
    write_f32_le(dst, 24, state.pulse_phase);
    write_f32_le(dst, 28, aspect);
    write_f32_le(dst, 32, state.smooth_centroid[0]);
    write_f32_le(dst, 36, state.smooth_centroid[1]);
    write_f32_le(dst, 40, time_sec);
    write_f32_le(dst, 44, opacity);
    0
}

/// Returns the guest linear-memory address of the input buffer.
#[no_mangle]
pub extern "C" fn gc_input_ptr() -> u32 {
    INPUT_BUF.as_ptr() as usize as u32
}

/// Returns the input buffer capacity in bytes.
#[no_mangle]
pub extern "C" fn gc_input_cap() -> u32 {
    INPUT_CAP as u32
}

/// Returns the guest linear-memory address of the output buffer.
#[no_mangle]
pub extern "C" fn gc_output_ptr() -> u32 {
    OUTPUT_BUF.as_ptr() as usize as u32
}

/// Returns the output buffer capacity in bytes.
#[no_mangle]
pub extern "C" fn gc_output_cap() -> u32 {
    OUTPUT_CAP as u32
}

/// Initializes or resets per-instance aura state.
#[no_mangle]
pub extern "C" fn gc_init() -> i32 {
    // SAFETY: Single-threaded, non-reentrant Wasm guest execution; no other
    // reference to `STATE` or `OUTPUT_BUF` is live during `gc_init`.
    unsafe {
        *STATE.as_ptr() = AuraState::new();
        let output = &mut *OUTPUT_BUF.as_ptr();
        write_output_header(output, false, 0);
    }
    0
}

/// Advances aura state from `INPUT_BUF` and writes `UpdateResult` + `AuraUniforms`
/// to `OUTPUT_BUF`.
#[no_mangle]
pub extern "C" fn gc_update(params_len: u32) -> i32 {
    // SAFETY: Single-threaded, non-reentrant Wasm guest execution; disjoint
    // static buffers are borrowed exclusively for the duration of this call.
    unsafe {
        let state = &mut *STATE.as_ptr();
        let input = &*INPUT_BUF.as_ptr();
        let output = &mut *OUTPUT_BUF.as_ptr();
        step_aura(state, input, params_len, output)
    }
}

#[cfg(target_arch = "wasm32")]
#[panic_handler]
fn panic(_info: &core::panic::PanicInfo<'_>) -> ! {
    core::arch::wasm32::unreachable()
}

#[cfg(test)]
mod tests {
    use super::*;
    use greencam_wasm_abi::{write_u32_le, HOST_API_VERSION, UPDATE_RESULT_MAGIC};

    fn make_input(
        dt: f32,
        valid: u32,
        coverage: f32,
        centroid: [f32; 2],
        motion: f32,
        opacity: f32,
        intensity: f32,
    ) -> [u8; INPUT_CAP] {
        let mut input = [0u8; INPUT_CAP];
        write_f32_le(&mut input, 0, dt);
        write_f32_le(&mut input, 4, 1.25); // time_sec
        write_u32_le(&mut input, 16, 1280);
        write_u32_le(&mut input, 20, 720);

        write_u32_le(&mut input, SILHOUETTE_OFFSET, valid);
        write_f32_le(&mut input, SILHOUETTE_OFFSET + 4, coverage);
        write_f32_le(&mut input, SILHOUETTE_OFFSET + 24, centroid[0]);
        write_f32_le(&mut input, SILHOUETTE_OFFSET + 28, centroid[1]);
        write_f32_le(&mut input, SILHOUETTE_OFFSET + 32, motion);

        write_f32_le(&mut input, OPACITY_OFFSET, opacity);

        write_f32_le(&mut input, PARAMS_OFFSET, 1.0);
        write_f32_le(&mut input, PARAMS_OFFSET + 4, 0.78);
        write_f32_le(&mut input, PARAMS_OFFSET + 8, 0.22);
        write_f32_le(&mut input, PARAMS_OFFSET + 12, 1.0);
        write_f32_le(&mut input, PARAMS_OFFSET + 16, intensity);
        write_f32_le(&mut input, PARAMS_OFFSET + 20, 0.30);
        write_f32_le(&mut input, PARAMS_OFFSET + 24, 1.4);
        write_f32_le(&mut input, PARAMS_OFFSET + 28, 1.0);
        input
    }

    fn read_header(output: &[u8; OUTPUT_CAP]) -> (u32, u16, u16, u32) {
        (
            read_u32_le(output, 0),
            u16::from_le_bytes([output[4], output[5]]),
            u16::from_le_bytes([output[6], output[7]]),
            read_u32_le(output, 8),
        )
    }

    #[test]
    fn idle_returns_inactive_without_silhouette() {
        let mut state = AuraState::new();
        let mut output = [0u8; OUTPUT_CAP];
        let input = make_input(0.016, 0, 0.0, [0.5, 0.5], 0.0, 1.0, 1.0);

        assert_eq!(step_aura(&mut state, &input, 64, &mut output), 0);
        let (magic, ver, active, len) = read_header(&output);
        assert_eq!(magic, UPDATE_RESULT_MAGIC);
        assert_eq!(ver, HOST_API_VERSION as u16);
        assert_eq!(active, 0);
        assert_eq!(len, 0);
    }

    #[test]
    fn motion_charges_aura_energy_and_writes_48b_uniforms() {
        let mut state = AuraState::new();
        let mut output = [0u8; OUTPUT_CAP];
        let input_still = make_input(0.05, 1, 0.35, [0.4, 0.6], 0.0, 1.0, 1.0);
        let input_moving = make_input(0.05, 1, 0.35, [0.4, 0.6], 0.2, 1.0, 1.0);

        for _ in 0..10 {
            assert_eq!(step_aura(&mut state, &input_still, 64, &mut output), 0);
        }
        let still_energy = read_f32_le(&output, WASM_OUTPUT_HEADER_BYTES + 16);

        for _ in 0..10 {
            assert_eq!(step_aura(&mut state, &input_moving, 64, &mut output), 0);
        }
        let (magic, ver, active, len) = read_header(&output);
        assert_eq!(magic, UPDATE_RESULT_MAGIC);
        assert_eq!(ver, HOST_API_VERSION as u16);
        assert_eq!(active, 1);
        assert_eq!(len, AURA_UNIFORM_BYTES as u32);

        let moving_energy = read_f32_le(&output, WASM_OUTPUT_HEADER_BYTES + 16);
        assert!(
            moving_energy > still_energy,
            "motion should boost energy: {moving_energy} <= {still_energy}"
        );
        let aspect = read_f32_le(&output, WASM_OUTPUT_HEADER_BYTES + 28);
        assert!((aspect - (1280.0 / 720.0)).abs() < 1e-4);
        let opacity = read_f32_le(&output, WASM_OUTPUT_HEADER_BYTES + 44);
        assert!((opacity - 1.0).abs() < 1e-6);
    }

    #[test]
    fn decays_back_to_inactive_when_silhouette_disappears() {
        let mut state = AuraState::new();
        let mut output = [0u8; OUTPUT_CAP];
        let active_in = make_input(0.05, 1, 0.35, [0.5, 0.5], 0.25, 1.0, 1.0);
        for _ in 0..10 {
            assert_eq!(step_aura(&mut state, &active_in, 64, &mut output), 0);
        }
        assert_eq!(read_header(&output).2, 1);

        let empty_in = make_input(0.05, 0, 0.0, [0.5, 0.5], 0.0, 1.0, 1.0);
        for _ in 0..80 {
            assert_eq!(step_aura(&mut state, &empty_in, 64, &mut output), 0);
        }
        let (_, _, active, len) = read_header(&output);
        assert_eq!(active, 0);
        assert_eq!(len, 0);
    }

    #[test]
    fn zero_intensity_and_short_params_behave_safely() {
        let mut state = AuraState::new();
        let mut output = [0u8; OUTPUT_CAP];
        let zero_in = make_input(0.05, 1, 0.5, [0.5, 0.5], 0.5, 1.0, 0.0);
        assert_eq!(step_aura(&mut state, &zero_in, 64, &mut output), 0);
        assert_eq!(read_header(&output).2, 0);
        assert_eq!(step_aura(&mut state, &zero_in, 32, &mut output), -1);
    }

    #[test]
    fn exported_abi_symbols_work() {
        assert!(gc_input_cap() as usize >= WASM_INPUT_HEADER_BYTES + 64);
        assert!(gc_output_cap() as usize >= WASM_OUTPUT_HEADER_BYTES + AURA_UNIFORM_BYTES);
        assert_eq!(gc_init(), 0);
        assert_eq!(gc_update(64), 0);
    }

    #[test]
    fn portrait_matches_landscape_pixel_radius() {
        let mut s_l = AuraState::new();
        let mut s_p = AuraState::new();
        let in_l = make_input(0.05, 1, 0.35, [0.5, 0.5], 0.25, 1.0, 1.0);
        let mut in_p = in_l;
        write_u32_le(&mut in_p, 16, 720);
        write_u32_le(&mut in_p, 20, 1280);
        let mut out_l = [0u8; OUTPUT_CAP];
        let mut out_p = [0u8; OUTPUT_CAP];
        assert_eq!(step_aura(&mut s_l, &in_l, 64, &mut out_l), 0);
        assert_eq!(step_aura(&mut s_p, &in_p, 64, &mut out_p), 0);
        let r_l = read_f32_le(&out_l, WASM_OUTPUT_HEADER_BYTES + 20);
        let r_p = read_f32_le(&out_p, WASM_OUTPUT_HEADER_BYTES + 20);
        let px_l = r_l * 720.0;
        let px_p = r_p * 1280.0;
        assert!((px_l - px_p).abs() < 1e-3, "px_l={px_l} px_p={px_p}");
    }
}
