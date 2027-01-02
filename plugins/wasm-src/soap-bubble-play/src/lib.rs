//! Stateful Tier-2 interactive Wasm guest plugin: `soap-bubble-play`.
//!
//! Simulates up to 24 iridescent floating soap bubbles in y-down UV space
//! (`v = 0` at top), colliding against the host's compact `64x36` matting
//! silhouette grid and either bouncing along the silhouette normal or popping
//! into an expanding sparkle ring according to `pop_chance`.

#![cfg_attr(target_arch = "wasm32", no_std)]

use core::cell::UnsafeCell;

use greencam_wasm_abi::{
    read_f32_le, read_u32_le, read_u64_le, write_f32_le, write_output_header, write_u32_le,
    PARAMS_OFFSET, SILHOUETTE_GRID_H, SILHOUETTE_GRID_LEN, SILHOUETTE_GRID_W, TIER1_HEADER_OFFSET,
    WASM_INPUT_HEADER_BYTES, WASM_OUTPUT_HEADER_BYTES,
};

const MAX_BUBBLES: usize = 24;
const UNIFORM_HEADER_BYTES: usize = 48;
const BUBBLE_GPU_BYTES: usize = 32;
const BUBBLE_UNIFORMS_BYTES: usize = UNIFORM_HEADER_BYTES + MAX_BUBBLES * BUBBLE_GPU_BYTES; // 816 B

const INPUT_BUF_CAP: usize = 4_096;
const OUTPUT_BUF_CAP: usize = WASM_OUTPUT_HEADER_BYTES + BUBBLE_UNIFORMS_BYTES; // 832 B

const MIN_REQUIRED_PARAMS_LEN: usize = 32 + 5 * 4; // Tier1UniformHeader (32 B) + 5 f32 params
const DEFAULT_INNER_COLOR: [f32; 4] = [1.0, 1.0, 1.0, 0.1255]; // alpha 32/255
const DEFAULT_COLOR_STRENGTH: f32 = 0.75;

// Input header byte offsets (`WasmUpdateInputHeader`, see `greencam-wasm-abi`).
const OFF_DT_SEC: usize = 0;
const OFF_TIME_SEC: usize = 4;
const OFF_PTS_NS: usize = 8;
const OFF_WIDTH: usize = 16;
const OFF_HEIGHT: usize = 20;
const OFF_INSTANCE_SEED: usize = 24;
const OFF_SIL_VALID: usize = 32;
const OFF_SIL_BBOX_UV: usize = 40;
const OFF_SIL_CENTROID_UV: usize = 56;
const OFF_SIL_MOTION_ENERGY: usize = 64;
const OFF_SIL_GRID: usize = 88;
const OFF_OPACITY: usize = TIER1_HEADER_OFFSET + 16; // 2944

// Manifest param byte offsets (`[[params]]` index 0..5, WGSL std140 aligned).
const OFF_BUBBLE_COUNT: usize = PARAMS_OFFSET; // 2960
const OFF_BUBBLE_SIZE: usize = PARAMS_OFFSET + 4; // 2964
const OFF_POP_CHANCE: usize = PARAMS_OFFSET + 8; // 2968
const OFF_BOUNCE_FORCE: usize = PARAMS_OFFSET + 12; // 2972
const OFF_FLOAT_SPEED: usize = PARAMS_OFFSET + 16; // 2976

// `vec4<f32>` aligns to 16 B: 32 (Tier1Header) + 20 (5 f32) = 52 → padded to 64.
const OFF_INNER_COLOR: usize = PARAMS_OFFSET + 32; // 2992
const OFF_COLOR_STRENGTH: usize = PARAMS_OFFSET + 48; // 3008
const INNER_COLOR_PARAMS_LEN: usize = 32 + 32 + 16; // 80 B
const FULL_PARAMS_LEN: usize = INNER_COLOR_PARAMS_LEN + 4; // 84 B

const STATE_DEAD: u8 = 0;
const STATE_ALIVE: u8 = 1;
const STATE_POPPING: u8 = 2;

const MAX_DT_SEC: f32 = 0.05;
const POP_DURATION_SEC: f32 = 0.28;
const HIT_COOLDOWN_SEC: f32 = 0.14;
const HIT_ALPHA_THRESHOLD: u8 = 128;
const PRNG_SALT: u64 = 0x9E37_79B9_7F4A_7C15;

const PERIM_OFFSETS: [(f32, f32); 8] = [
    (1.0, 0.0),
    (0.707_106_77, 0.707_106_77),
    (0.0, 1.0),
    (-0.707_106_77, 0.707_106_77),
    (-1.0, 0.0),
    (-0.707_106_77, -0.707_106_77),
    (0.0, -1.0),
    (0.707_106_77, -0.707_106_77),
];

#[derive(Clone, Copy)]
struct Bubble {
    x: f32,
    y: f32,
    vx: f32,
    vy: f32,
    radius: f32,
    wobble: f32,
    sway_phase: f32,
    sway_freq: f32,
    speed_mul: f32,
    hue_seed: f32,
    timer: f32,
    cooldown: f32,
    alpha: f32,
    state: u8,
}

impl Bubble {
    const fn dead() -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            vx: 0.0,
            vy: 0.0,
            radius: 0.052,
            wobble: 0.0,
            sway_phase: 0.0,
            sway_freq: 1.0,
            speed_mul: 1.0,
            hue_seed: 0.0,
            timer: 0.0,
            cooldown: 0.0,
            alpha: 0.0,
            state: STATE_DEAD,
        }
    }
}

struct BubbleState {
    bubbles: [Bubble; MAX_BUBBLES],
    rng: u64,
    seeded: bool,
}

impl BubbleState {
    const fn new() -> Self {
        Self {
            bubbles: [Bubble::dead(); MAX_BUBBLES],
            rng: PRNG_SALT,
            seeded: false,
        }
    }
}

#[repr(transparent)]
struct SyncCell<T>(UnsafeCell<T>);

// SAFETY: Tier-2 Wasm guests execute strictly single-threaded inside an isolated
// `wasmi::Store` per layer instance; no concurrent access to guest statics occurs.
unsafe impl<T> Sync for SyncCell<T> {}

static INPUT_BUF: SyncCell<[u8; INPUT_BUF_CAP]> = SyncCell(UnsafeCell::new([0u8; INPUT_BUF_CAP]));
static OUTPUT_BUF: SyncCell<[u8; OUTPUT_BUF_CAP]> =
    SyncCell(UnsafeCell::new([0u8; OUTPUT_BUF_CAP]));
static STATE: SyncCell<BubbleState> = SyncCell(UnsafeCell::new(BubbleState::new()));

#[inline]
fn abs_f32(x: f32) -> f32 {
    f32::from_bits(x.to_bits() & 0x7FFF_FFFF)
}

#[inline]
fn floor_f32(x: f32) -> f32 {
    let i = x as i32;
    let f = i as f32;
    f - ((f > x) as i32 as f32)
}

#[inline]
fn clamp_f32(x: f32, lo: f32, hi: f32) -> f32 {
    if x < lo {
        lo
    } else if x > hi {
        hi
    } else {
        x
    }
}

#[inline]
fn round_f32(x: f32) -> f32 {
    floor_f32(x + 0.5)
}

/// Branchless parabolic sine approximation (avoids `libm` calls under `wasmi`).
#[inline]
fn approx_sin(x: f32) -> f32 {
    const INV_TAU: f32 = 0.159_154_94;
    let cycles = x * INV_TAU;
    let t = cycles - floor_f32(cycles + 0.5);
    let y = 16.0 * t * (0.5 - abs_f32(t));
    0.225 * (y * abs_f32(y) - y) + y
}

/// Portable reciprocal square root via initial bit estimate + 2 Newton steps.
#[inline]
fn inv_sqrt(x: f32) -> f32 {
    if x <= 1.0e-12 {
        return 0.0;
    }
    let half = 0.5 * x;
    let y = f32::from_bits(0x5F37_59DF - (x.to_bits() >> 1));
    let y = y * (1.5 - half * y * y);
    y * (1.5 - half * y * y)
}

#[inline]
fn xorshift64star(state: &mut u64) -> u64 {
    let mut x = *state;
    if x == 0 {
        x = PRNG_SALT;
    }
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    *state = x;
    x.wrapping_mul(0x2545_F491_4F6C_DD1D)
}

#[inline]
fn next_f32_01(state: &mut u64) -> f32 {
    (xorshift64star(state) >> 40) as f32 * (1.0 / 16_777_216.0)
}

#[inline]
fn sample_grid(grid: &[u8], u: f32, v: f32) -> u8 {
    if !(0.0..=1.0).contains(&u) || !(0.0..=1.0).contains(&v) {
        return 0;
    }
    let gx = ((u * SILHOUETTE_GRID_W as f32) as i32).clamp(0, (SILHOUETTE_GRID_W - 1) as i32);
    let gy = ((v * SILHOUETTE_GRID_H as f32) as i32).clamp(0, (SILHOUETTE_GRID_H - 1) as i32);
    grid[gy as usize * SILHOUETTE_GRID_W + gx as usize]
}

fn spawn_bubble(rng: &mut u64, base_size: f32, float_speed: f32, distribute_y: bool) -> Bubble {
    let size_mul = 0.72 + next_f32_01(rng) * 0.58;
    let speed_mul = 0.75 + next_f32_01(rng) * 0.50;
    let y = if distribute_y {
        0.08 + next_f32_01(rng) * 0.96
    } else {
        1.02 + next_f32_01(rng) * 0.12
    };
    Bubble {
        x: 0.06 + next_f32_01(rng) * 0.88,
        y,
        vx: (next_f32_01(rng) - 0.5) * 0.04,
        vy: -float_speed * speed_mul,
        radius: clamp_f32(base_size * size_mul, 0.015, 0.14),
        wobble: 0.15,
        sway_phase: next_f32_01(rng) * 6.283_185_5,
        sway_freq: 0.9 + next_f32_01(rng) * 1.1,
        speed_mul,
        hue_seed: next_f32_01(rng),
        timer: 0.0,
        cooldown: 0.0,
        alpha: 0.88 + next_f32_01(rng) * 0.12,
        state: STATE_ALIVE,
    }
}

fn init_state(state: &mut BubbleState) {
    *state = BubbleState::new();
}

fn hit_test_silhouette(grid: &[u8], x: f32, y: f32, rx: f32, r: f32) -> bool {
    if sample_grid(grid, x, y) >= HIT_ALPHA_THRESHOLD {
        return true;
    }
    let mut i = 0;
    while i < PERIM_OFFSETS.len() {
        let (ox, oy) = PERIM_OFFSETS[i];
        if sample_grid(grid, x + ox * rx, y + oy * r) >= HIT_ALPHA_THRESHOLD {
            return true;
        }
        i += 1;
    }
    false
}

fn silhouette_normal(
    grid: &[u8],
    x: f32,
    y: f32,
    aspect: f32,
    centroid_u: f32,
    centroid_v: f32,
) -> (f32, f32) {
    const DU: f32 = 1.0 / SILHOUETTE_GRID_W as f32;
    const DV: f32 = 1.0 / SILHOUETTE_GRID_H as f32;

    let gx_raw = sample_grid(grid, x - DU, y) as f32 - sample_grid(grid, x + DU, y) as f32;
    let gy_raw = sample_grid(grid, x, y - DV) as f32 - sample_grid(grid, x, y + DV) as f32;
    let nx = gx_raw * (SILHOUETTE_GRID_W as f32) / aspect;
    let ny = gy_raw * (SILHOUETTE_GRID_H as f32);
    let len_sq = nx * nx + ny * ny;
    if len_sq > 1.0e-4 {
        let inv = inv_sqrt(len_sq);
        return (nx * inv, ny * inv);
    }

    let dx = (x - centroid_u) * aspect;
    let dy = y - centroid_v;
    let d_sq = dx * dx + dy * dy;
    if d_sq > 1.0e-6 {
        let inv = inv_sqrt(d_sq);
        return (dx * inv, dy * inv);
    }

    (0.0, -1.0)
}

fn update_state(
    state: &mut BubbleState,
    input: &[u8],
    params_len: usize,
    output: &mut [u8],
) -> i32 {
    if params_len < MIN_REQUIRED_PARAMS_LEN {
        return -1;
    }
    let Some(total_in) = WASM_INPUT_HEADER_BYTES.checked_add(params_len) else {
        return -1;
    };
    if total_in > input.len() || output.len() < OUTPUT_BUF_CAP {
        return -1;
    }

    let dt = clamp_f32(read_f32_le(input, OFF_DT_SEC), 0.0, MAX_DT_SEC);
    let time_sec = read_f32_le(input, OFF_TIME_SEC);
    let pts_ns = read_u64_le(input, OFF_PTS_NS);
    let width = read_u32_le(input, OFF_WIDTH).max(1) as f32;
    let height = read_u32_le(input, OFF_HEIGHT).max(1) as f32;
    let aspect = (width / height).max(0.25);
    // Keep bubble pixel size anchored to the short side so 9:16 portrait
    // matches 16:9 landscape instead of scaling up 16/9x with canvas height.
    let size_scale = width.min(height) / height;
    let instance_seed = read_u64_le(input, OFF_INSTANCE_SEED);

    let sil_valid = read_u32_le(input, OFF_SIL_VALID) != 0;
    let bbox_min_u = read_f32_le(input, OFF_SIL_BBOX_UV);
    let bbox_min_v = read_f32_le(input, OFF_SIL_BBOX_UV + 4);
    let bbox_max_u = read_f32_le(input, OFF_SIL_BBOX_UV + 8);
    let bbox_max_v = read_f32_le(input, OFF_SIL_BBOX_UV + 12);
    let centroid_u = read_f32_le(input, OFF_SIL_CENTROID_UV);
    let centroid_v = read_f32_le(input, OFF_SIL_CENTROID_UV + 4);
    let motion_energy = clamp_f32(read_f32_le(input, OFF_SIL_MOTION_ENERGY), 0.0, 1.0);
    let grid = &input[OFF_SIL_GRID..OFF_SIL_GRID + SILHOUETTE_GRID_LEN];

    let opacity = clamp_f32(read_f32_le(input, OFF_OPACITY), 0.0, 1.0);
    let target_count = clamp_f32(
        round_f32(read_f32_le(input, OFF_BUBBLE_COUNT)),
        0.0,
        MAX_BUBBLES as f32,
    ) as usize;
    let bubble_size = clamp_f32(read_f32_le(input, OFF_BUBBLE_SIZE), 0.02, 0.10);
    let pop_chance = clamp_f32(read_f32_le(input, OFF_POP_CHANCE), 0.0, 1.0);
    let bounce_force = clamp_f32(read_f32_le(input, OFF_BOUNCE_FORCE), 0.2, 2.0);
    let float_speed = clamp_f32(read_f32_le(input, OFF_FLOAT_SPEED), 0.05, 0.60);
    let inner_color = if params_len >= INNER_COLOR_PARAMS_LEN {
        [
            clamp_f32(read_f32_le(input, OFF_INNER_COLOR), 0.0, 1.0),
            clamp_f32(read_f32_le(input, OFF_INNER_COLOR + 4), 0.0, 1.0),
            clamp_f32(read_f32_le(input, OFF_INNER_COLOR + 8), 0.0, 1.0),
            clamp_f32(read_f32_le(input, OFF_INNER_COLOR + 12), 0.0, 1.0),
        ]
    } else {
        DEFAULT_INNER_COLOR
    };
    let color_strength = if params_len >= FULL_PARAMS_LEN {
        clamp_f32(read_f32_le(input, OFF_COLOR_STRENGTH), 0.0, 1.0)
    } else {
        DEFAULT_COLOR_STRENGTH
    };

    let first_frame = !state.seeded;
    if first_frame {
        let seed = instance_seed ^ pts_ns ^ PRNG_SALT;
        state.rng = if seed == 0 { PRNG_SALT } else { seed };
        state.seeded = true;
    }

    let damp = clamp_f32(1.0 - 2.2 * dt, 0.0, 1.0);
    let buoy_blend = clamp_f32(1.8 * dt, 0.0, 1.0);
    let wobble_decay = clamp_f32(1.0 - 4.0 * dt, 0.0, 1.0);

    let mut active_count: usize = 0;
    let mut i = 0;
    while i < MAX_BUBBLES {
        let b = &mut state.bubbles[i];

        if b.state == STATE_DEAD && i < target_count {
            *b = spawn_bubble(&mut state.rng, bubble_size, float_speed, first_frame);
        }

        match b.state {
            STATE_ALIVE => {
                b.cooldown = (b.cooldown - dt).max(0.0);
                b.wobble *= wobble_decay;

                // Upward buoyancy in y-down UV space (`v = 0` at top), sway, and damping.
                let target_vy = -float_speed * b.speed_mul;
                b.vy += (target_vy - b.vy) * buoy_blend;
                let sway_x = approx_sin(time_sec * b.sway_freq + b.sway_phase) * 0.09;
                b.vx = (b.vx + sway_x * dt) * damp;
                b.x += b.vx * dt;
                b.y += b.vy * dt;

                // Respawn or retire bubbles leaving the padded viewport bounds.
                if b.x < -0.15 || b.x > 1.15 || b.y < -0.15 || b.y > 1.15 {
                    if i < target_count {
                        *b = spawn_bubble(&mut state.rng, bubble_size, float_speed, false);
                    } else {
                        b.state = STATE_DEAD;
                    }
                } else if sil_valid && b.cooldown <= 0.0 {
                    let r = b.radius * size_scale;
                    let rx = r / aspect;
                    let overlaps = (b.x + rx) >= bbox_min_u
                        && (b.x - rx) <= bbox_max_u
                        && (b.y + r) >= bbox_min_v
                        && (b.y - r) <= bbox_max_v;
                    if overlaps && hit_test_silhouette(grid, b.x, b.y, rx, r) {
                        if next_f32_01(&mut state.rng) < pop_chance {
                            b.state = STATE_POPPING;
                            b.timer = POP_DURATION_SEC;
                            b.vx = 0.0;
                            b.vy = 0.0;
                        } else {
                            let (nx, ny) =
                                silhouette_normal(grid, b.x, b.y, aspect, centroid_u, centroid_v);
                            let speed = 0.45 * bounce_force + motion_energy * 2.5;
                            let tx = -ny;
                            let ty = nx;
                            let kick = (next_f32_01(&mut state.rng) - 0.5) * 0.14;
                            b.vx = (nx * speed + tx * kick) / aspect;
                            b.vy = ny * speed + ty * kick;
                            b.x += nx * rx * 0.6;
                            b.y += ny * r * 0.6;
                            b.wobble = 1.0;
                            b.cooldown = HIT_COOLDOWN_SEC;
                        }
                    }
                }
            }
            STATE_POPPING => {
                b.timer -= dt;
                if b.timer <= 0.0 {
                    if i < target_count {
                        *b = spawn_bubble(&mut state.rng, bubble_size, float_speed, false);
                    } else {
                        b.state = STATE_DEAD;
                    }
                }
            }
            _ => {}
        }

        if b.state != STATE_DEAD {
            active_count += 1;
        }
        i += 1;
    }

    if active_count == 0 || opacity <= 0.001 {
        write_output_header(output, false, 0);
        return 0;
    }

    write_output_header(output, true, BUBBLE_UNIFORMS_BYTES as u32);
    let u = &mut output[WASM_OUTPUT_HEADER_BYTES..WASM_OUTPUT_HEADER_BYTES + BUBBLE_UNIFORMS_BYTES];

    // Header (48 B): active_count, aspect, time_sec, opacity, inner_color, effects.
    write_u32_le(u, 0, active_count as u32);
    write_f32_le(u, 4, aspect);
    write_f32_le(u, 8, time_sec);
    write_f32_le(u, 12, opacity);
    write_f32_le(u, 16, inner_color[0]);
    write_f32_le(u, 20, inner_color[1]);
    write_f32_le(u, 24, inner_color[2]);
    write_f32_le(u, 28, inner_color[3]);
    write_f32_le(u, 32, color_strength);
    write_f32_le(u, 36, 0.0);
    write_f32_le(u, 40, 0.0);
    write_f32_le(u, 44, 0.0);

    // Pack active/popping bubbles into the 24-slot GPU array (32 B each).
    let mut out_idx = 0usize;
    let mut src_idx = 0usize;
    while src_idx < MAX_BUBBLES {
        let b = state.bubbles[src_idx];
        if b.state != STATE_DEAD {
            let base = UNIFORM_HEADER_BYTES + out_idx * BUBBLE_GPU_BYTES;
            let pop_progress = if b.state == STATE_POPPING {
                clamp_f32(1.0 - b.timer / POP_DURATION_SEC, 0.0, 1.0)
            } else {
                0.0
            };
            write_f32_le(u, base, b.x);
            write_f32_le(u, base + 4, b.y);
            write_f32_le(u, base + 8, b.radius * size_scale);
            write_f32_le(u, base + 12, b.wobble);
            write_f32_le(u, base + 16, b.state as f32);
            write_f32_le(u, base + 20, pop_progress);
            write_f32_le(u, base + 24, b.hue_seed);
            write_f32_le(u, base + 28, b.alpha);
            out_idx += 1;
        }
        src_idx += 1;
    }

    // Zero unused slots so GPU uniform reads stay deterministic.
    while out_idx < MAX_BUBBLES {
        let base = UNIFORM_HEADER_BYTES + out_idx * BUBBLE_GPU_BYTES;
        u[base..base + BUBBLE_GPU_BYTES].fill(0);
        out_idx += 1;
    }

    0
}

#[unsafe(no_mangle)]
pub extern "C" fn gc_input_ptr() -> u32 {
    INPUT_BUF.0.get() as usize as u32
}

#[unsafe(no_mangle)]
pub extern "C" fn gc_input_cap() -> u32 {
    INPUT_BUF_CAP as u32
}

#[unsafe(no_mangle)]
pub extern "C" fn gc_output_ptr() -> u32 {
    OUTPUT_BUF.0.get() as usize as u32
}

#[unsafe(no_mangle)]
pub extern "C" fn gc_output_cap() -> u32 {
    OUTPUT_BUF_CAP as u32
}

#[unsafe(no_mangle)]
pub extern "C" fn gc_init() -> i32 {
    // SAFETY: Single-threaded Wasm guest execution ensures exclusive access to STATE.
    let state = unsafe { &mut *STATE.0.get() };
    init_state(state);
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn gc_update(params_len: u32) -> i32 {
    // SAFETY: Single-threaded Wasm guest execution ensures exclusive access to the
    // static input/output buffers and plugin state for the duration of this call.
    let (state, input, output) = unsafe {
        (
            &mut *STATE.0.get(),
            &*INPUT_BUF.0.get(),
            &mut *OUTPUT_BUF.0.get(),
        )
    };
    update_state(state, input, params_len as usize, output)
}

#[cfg(target_arch = "wasm32")]
#[panic_handler]
fn panic(_info: &core::panic::PanicInfo<'_>) -> ! {
    core::arch::wasm32::unreachable()
}

#[cfg(test)]
mod tests {
    use super::*;
    use greencam_wasm_abi::{HOST_API_VERSION, UPDATE_RESULT_MAGIC};

    fn make_input(
        dt: f32,
        time_sec: f32,
        seed: u64,
        bubble_count: f32,
        pop_chance: f32,
        bounce_force: f32,
    ) -> [u8; INPUT_BUF_CAP] {
        let mut buf = [0u8; INPUT_BUF_CAP];
        write_f32_le(&mut buf, OFF_DT_SEC, dt);
        write_f32_le(&mut buf, OFF_TIME_SEC, time_sec);
        write_u32_le(&mut buf, OFF_WIDTH, 1280);
        write_u32_le(&mut buf, OFF_HEIGHT, 720);
        buf[OFF_INSTANCE_SEED..OFF_INSTANCE_SEED + 8].copy_from_slice(&seed.to_le_bytes());
        write_f32_le(&mut buf, OFF_OPACITY, 1.0);
        write_f32_le(&mut buf, OFF_BUBBLE_COUNT, bubble_count);
        write_f32_le(&mut buf, OFF_BUBBLE_SIZE, 0.052);
        write_f32_le(&mut buf, OFF_POP_CHANCE, pop_chance);
        write_f32_le(&mut buf, OFF_BOUNCE_FORCE, bounce_force);
        write_f32_le(&mut buf, OFF_FLOAT_SPEED, 0.18);
        buf
    }

    fn fill_center_disc(input: &mut [u8], cx: f32, cy: f32, r_uv: f32) {
        write_u32_le(input, OFF_SIL_VALID, 1);
        write_f32_le(input, OFF_SIL_BBOX_UV, (cx - r_uv).max(0.0));
        write_f32_le(input, OFF_SIL_BBOX_UV + 4, (cy - r_uv).max(0.0));
        write_f32_le(input, OFF_SIL_BBOX_UV + 8, (cx + r_uv).min(1.0));
        write_f32_le(input, OFF_SIL_BBOX_UV + 12, (cy + r_uv).min(1.0));
        write_f32_le(input, OFF_SIL_CENTROID_UV, cx);
        write_f32_le(input, OFF_SIL_CENTROID_UV + 4, cy);
        for gy in 0..SILHOUETTE_GRID_H {
            let v = (gy as f32 + 0.5) / SILHOUETTE_GRID_H as f32;
            for gx in 0..SILHOUETTE_GRID_W {
                let u = (gx as f32 + 0.5) / SILHOUETTE_GRID_W as f32;
                let du = u - cx;
                let dv = v - cy;
                if du * du + dv * dv <= r_uv * r_uv {
                    input[OFF_SIL_GRID + gy * SILHOUETTE_GRID_W + gx] = 255;
                }
            }
        }
    }

    #[test]
    fn bubble_count_zero_settles_to_inactive() {
        let mut state = BubbleState::new();
        init_state(&mut state);
        let mut out = [0u8; OUTPUT_BUF_CAP];
        let input = make_input(0.016, 0.0, 42, 0.0, 0.4, 1.0);
        assert_eq!(update_state(&mut state, &input, 64, &mut out), 0);
        assert_eq!(read_u32_le(&out, 0), UPDATE_RESULT_MAGIC);
        assert_eq!(
            u16::from_le_bytes([out[4], out[5]]),
            HOST_API_VERSION as u16
        );
        assert_eq!(u16::from_le_bytes([out[6], out[7]]), 0);
        assert_eq!(read_u32_le(&out, 8), 0);
    }

    #[test]
    fn pop_chance_zero_always_bounces_outward_along_normal() {
        let mut state = BubbleState::new();
        init_state(&mut state);
        let mut input = make_input(0.016, 0.1, 7, 1.0, 0.0, 1.2);
        fill_center_disc(&mut input, 0.5, 0.5, 0.2);

        // Place bubble right at the upper silhouette boundary so normal points up (-y).
        state.seeded = true;
        state.rng = 0x1234_5678_9ABC_DEF0;
        let mut b = Bubble::dead();
        b.state = STATE_ALIVE;
        b.x = 0.5;
        b.y = 0.30;
        b.vx = 0.0;
        b.vy = 0.05;
        b.radius = 0.052;
        state.bubbles[0] = b;

        let mut out = [0u8; OUTPUT_BUF_CAP];
        assert_eq!(update_state(&mut state, &input, 64, &mut out), 0);
        assert_eq!(u16::from_le_bytes([out[6], out[7]]), 1);
        assert_eq!(read_u32_le(&out, 8), BUBBLE_UNIFORMS_BYTES as u32);
        assert_eq!(state.bubbles[0].state, STATE_ALIVE);
        assert!(
            state.bubbles[0].vy < -0.2,
            "expected upward rebound velocity"
        );
        assert!(
            state.bubbles[0].y < 0.30,
            "expected push-out along -y normal"
        );
        assert_eq!(state.bubbles[0].wobble, 1.0);
        assert_eq!(state.bubbles[0].cooldown, HIT_COOLDOWN_SEC);
    }

    #[test]
    fn pop_chance_one_always_pops_on_hit() {
        let mut state = BubbleState::new();
        init_state(&mut state);
        let mut input = make_input(0.016, 0.1, 99, 1.0, 1.0, 1.0);
        fill_center_disc(&mut input, 0.5, 0.5, 0.25);

        state.seeded = true;
        state.rng = 0xDEAD_BEEF_CAFE_BABE;
        let mut b = Bubble::dead();
        b.state = STATE_ALIVE;
        b.x = 0.5;
        b.y = 0.5;
        b.radius = 0.052;
        state.bubbles[0] = b;

        let mut out = [0u8; OUTPUT_BUF_CAP];
        assert_eq!(update_state(&mut state, &input, 64, &mut out), 0);
        assert_eq!(state.bubbles[0].state, STATE_POPPING);
        assert_eq!(state.bubbles[0].timer, POP_DURATION_SEC);
        assert_eq!(u16::from_le_bytes([out[6], out[7]]), 1);
        assert_eq!(read_u32_le(&out, 8), BUBBLE_UNIFORMS_BYTES as u32);
    }

    #[test]
    fn pop_chance_half_yields_both_bounces_and_pops() {
        let mut input = make_input(0.016, 0.1, 1337, 24.0, 0.5, 1.0);
        fill_center_disc(&mut input, 0.5, 0.5, 0.28);

        let mut bounces = 0usize;
        let mut pops = 0usize;
        let mut out = [0u8; OUTPUT_BUF_CAP];

        for trial in 0..48u64 {
            let mut state = BubbleState::new();
            init_state(&mut state);
            state.seeded = true;
            state.rng = (trial + 1).wrapping_mul(PRNG_SALT);
            let mut b = Bubble::dead();
            b.state = STATE_ALIVE;
            b.x = 0.5;
            b.y = 0.5;
            b.radius = 0.052;
            state.bubbles[0] = b;

            assert_eq!(update_state(&mut state, &input, 64, &mut out), 0);
            match state.bubbles[0].state {
                STATE_POPPING => pops += 1,
                STATE_ALIVE if state.bubbles[0].cooldown > 0.0 => bounces += 1,
                _ => {}
            }
        }

        assert!(bounces > 0, "expected at least one bounce, got {bounces}");
        assert!(pops > 0, "expected at least one pop, got {pops}");
    }

    #[test]
    fn uniform_payload_size_matches_std140_spec() {
        assert_eq!(BUBBLE_UNIFORMS_BYTES, 816);
        assert_eq!(OUTPUT_BUF_CAP, 832);
    }

    #[test]
    fn inner_color_and_strength_default_and_forward_clamped() {
        let mut state = BubbleState::new();
        init_state(&mut state);
        let mut input = make_input(0.016, 0.1, 11, 1.0, 0.0, 1.0);
        let mut out = [0u8; OUTPUT_BUF_CAP];

        // Legacy 64 B params buffer defaults inner_color to translucent white (alpha 32/255)
        // and strength to 0.75.
        assert_eq!(update_state(&mut state, &input, 64, &mut out), 0);
        for (ch, expected) in DEFAULT_INNER_COLOR.iter().enumerate() {
            assert_eq!(
                read_f32_le(&out, WASM_OUTPUT_HEADER_BYTES + 16 + ch * 4),
                *expected
            );
        }
        assert_eq!(
            read_f32_le(&out, WASM_OUTPUT_HEADER_BYTES + 32),
            DEFAULT_COLOR_STRENGTH
        );

        // Full 84 B params buffer forwards clamped sRGB RGBA and color strength.
        write_f32_le(&mut input, OFF_INNER_COLOR, 0.25);
        write_f32_le(&mut input, OFF_INNER_COLOR + 4, 0.5);
        write_f32_le(&mut input, OFF_INNER_COLOR + 8, 1.5);
        write_f32_le(&mut input, OFF_INNER_COLOR + 12, 0.8);
        write_f32_le(&mut input, OFF_COLOR_STRENGTH, 0.9);
        assert_eq!(
            update_state(&mut state, &input, FULL_PARAMS_LEN, &mut out),
            0
        );
        assert_eq!(read_f32_le(&out, WASM_OUTPUT_HEADER_BYTES + 16), 0.25);
        assert_eq!(read_f32_le(&out, WASM_OUTPUT_HEADER_BYTES + 20), 0.5);
        assert_eq!(read_f32_le(&out, WASM_OUTPUT_HEADER_BYTES + 24), 1.0);
        assert_eq!(read_f32_le(&out, WASM_OUTPUT_HEADER_BYTES + 28), 0.8);
        assert_eq!(read_f32_le(&out, WASM_OUTPUT_HEADER_BYTES + 32), 0.9);
    }

    #[test]
    fn portrait_matches_landscape_pixel_radius() {
        let mut state_l = BubbleState::new();
        let mut state_p = BubbleState::new();
        for s in [&mut state_l, &mut state_p] {
            s.seeded = true;
            let mut b = Bubble::dead();
            b.state = STATE_ALIVE;
            b.x = 0.5;
            b.y = 0.5;
            b.radius = 0.052;
            s.bubbles[0] = b;
        }
        let in_l = make_input(0.016, 0.1, 7, 1.0, 0.0, 1.0);
        let mut in_p = in_l;
        write_u32_le(&mut in_p, OFF_WIDTH, 720);
        write_u32_le(&mut in_p, OFF_HEIGHT, 1280);
        let mut out_l = [0u8; OUTPUT_BUF_CAP];
        let mut out_p = [0u8; OUTPUT_BUF_CAP];
        assert_eq!(update_state(&mut state_l, &in_l, 64, &mut out_l), 0);
        assert_eq!(update_state(&mut state_p, &in_p, 64, &mut out_p), 0);
        let r_l = read_f32_le(&out_l, WASM_OUTPUT_HEADER_BYTES + UNIFORM_HEADER_BYTES + 8);
        let r_p = read_f32_le(&out_p, WASM_OUTPUT_HEADER_BYTES + UNIFORM_HEADER_BYTES + 8);
        let px_l = r_l * 720.0;
        let px_p = r_p * 1280.0;
        assert!((px_l - px_p).abs() < 1e-3, "px_l={px_l} px_p={px_p}");
    }
}
