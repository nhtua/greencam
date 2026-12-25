// First-party Tier-2 interactive shader (`plugins/golden-aura.gcplug`, M7 spec.md §6.5).
//
// In-place `Additive` pass targeting `Rgba8UnormSrgb` (`LoadOp::Load`, 0 swaps).
// Samples only `mask_tex` (output-preset space, y-down) across a constant-bounded
// 16-direction x 8-ring staggered quadratic contour loop (default radius = 30%
// of camera height) to emit a wide, smoothly fading golden halo with outward
// traveling waves and shifting angular light rays scaled by `energy * opacity`.
//
// `AuraUniforms` std140 layout (exact 48 B written by `golden-aura/src/lib.rs`):
//   0..16:  color (vec4<f32>, sRGB RGBA)
//   16..20: energy (f32)
//   20..24: radius (f32)
//   24..28: pulse_phase (f32)
//   28..32: aspect (f32)
//   32..40: centroid (vec2<f32>)
//   40..44: time_sec (f32)
//   44..48: opacity (f32)

struct AuraUniforms {
    color: vec4<f32>,
    energy: f32,
    radius: f32,
    pulse_phase: f32,
    aspect: f32,
    centroid: vec2<f32>,
    time_sec: f32,
    opacity: f32,
}

@group(0) @binding(0) var<uniform> uniforms: AuraUniforms;
@group(0) @binding(2) var mask_tex: texture_2d<f32>;
@group(0) @binding(3) var linear_sampler: sampler;

const DIRS: u32 = 16u;
const RINGS: u32 = 8u;
const TWO_PI: f32 = 6.2831853;
const RING_ANGLE_STEP: f32 = 0.23561945;

const TRIANGLE_XY: array<vec2<f32>, 3> = array<vec2<f32>, 3>(
    vec2<f32>(0.0, 0.0),
    vec2<f32>(2.0, 0.0),
    vec2<f32>(0.0, 2.0),
);

struct VertexOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

// Exact IEC 61966-2-1 sRGB EOTF so additive output blends in linear space.
fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> VertexOut {
    let xy = TRIANGLE_XY[index];
    var out: VertexOut;
    out.position = vec4<f32>(xy * 2.0 - 1.0, 0.0, 1.0);
    out.uv = xy;
    return out;
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    let uv = vec2<f32>(in.uv.x, 1.0 - in.uv.y);
    let center_mask = textureSampleLevel(mask_tex, linear_sampler, uv, 0.0).r;
    if center_mask >= 0.99 {
        return vec4<f32>(0.0);
    }

    let inv_aspect = 1.0 / max(uniforms.aspect, 0.1);
    let r_step = vec2<f32>(uniforms.radius * inv_aspect, uniforms.radius);

    var weighted_sum: f32 = 0.0;
    var weight_total: f32 = 0.0;
    var max_accum: f32 = 0.0;
    var max_w_total: f32 = 0.0;

    for (var r = 0u; r < RINGS; r += 1u) {
        let frac = f32(r + 1u) / f32(RINGS);
        // Quadratic spacing concentrates rings near the silhouette edge while
        // reaching the full configured radius smoothly with zero banding.
        let t = 0.35 * frac + 0.65 * frac * frac;
        let ring_w = pow(max(1.0 - t, 0.0), 1.8);
        let ring_rot = f32(r) * RING_ANGLE_STEP;

        var ring_max: f32 = 0.0;
        var ring_sum: f32 = 0.0;
        for (var i = 0u; i < DIRS; i += 1u) {
            let a = (f32(i) / f32(DIRS)) * TWO_PI + ring_rot;
            let dir = vec2<f32>(cos(a), sin(a));
            let s_uv = uv + dir * r_step * t;
            let in_bounds = f32(s_uv.x >= 0.0 && s_uv.x <= 1.0 && s_uv.y >= 0.0 && s_uv.y <= 1.0);
            let m = textureSampleLevel(
                mask_tex,
                linear_sampler,
                clamp(s_uv, vec2<f32>(0.0), vec2<f32>(1.0)),
                0.0,
            ).r * in_bounds;
            ring_max = max(ring_max, m);
            ring_sum += m;
        }

        weighted_sum += (ring_sum / f32(DIRS)) * ring_w;
        weight_total += ring_w;
        max_accum += ring_max * ring_w;
        max_w_total += ring_w;
    }

    let avg_glow = weighted_sum / max(weight_total, 1e-4);
    let max_glow = max_accum / max(max_w_total, 1e-4);
    let raw_halo = mix(avg_glow, max_glow, 0.65);
    let halo_fade = pow(clamp(raw_halo * 1.45, 0.0, 1.0), 1.35);

    // Keep the outer glow outside the person so faces/bodies stay crisp.
    let outer_mask = 1.0 - smoothstep(0.15, 0.90, center_mask);
    let halo = halo_fade * outer_mask;

    // Subtle rim glow on semi-transparent silhouette boundary pixels.
    let rim = center_mask * (1.0 - center_mask) * 4.0 * 0.45;

    // Aspect-corrected polar coordinates from silhouette centroid for angled waves.
    let delta = vec2<f32>((uv.x - uniforms.centroid.x) * uniforms.aspect, uv.y - uniforms.centroid.y);
    let angle = atan2(delta.y, delta.x);
    let dist = length(delta);

    // Integer multiples of `pulse_phase` wrap seamlessly at TAU.
    let outward_wave = 0.5 + 0.5 * sin(dist * 22.0 - uniforms.pulse_phase * 2.0 - uniforms.time_sec * 1.5);
    let ray_a = 0.5 + 0.5 * sin(angle * 3.0 - uniforms.time_sec * 0.8 + dist * 7.0);
    let ray_b = 0.5 + 0.5 * sin(angle * 5.0 + uniforms.time_sec * 1.2 - uniforms.pulse_phase);
    let angular_wave = 0.50 + 0.50 * (ray_a * 0.6 + ray_b * 0.4);
    let pulse = 0.86 + 0.14 * sin(uniforms.pulse_phase);
    let wave_mod = (0.58 + 0.42 * outward_wave) * angular_wave * pulse;

    let base_lin = srgb_to_linear(clamp(uniforms.color.rgb, vec3<f32>(0.0), vec3<f32>(1.0)));
    let hot_core = vec3<f32>(1.0, 0.96, 0.72);
    let warm_tail = base_lin * vec3<f32>(1.0, 0.62, 0.25);
    let mid_tint = mix(warm_tail, base_lin, smoothstep(0.0, 0.45, halo_fade));
    let tint_lin = mix(mid_tint, hot_core, smoothstep(0.45, 0.95, halo_fade) * 0.65 + rim * 0.5);

    let gain = clamp((halo * 1.35 * wave_mod + rim * pulse) * uniforms.energy * uniforms.opacity, 0.0, 3.5);
    return vec4<f32>(tint_lin * gain, 0.0);
}
