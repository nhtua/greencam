// Soap Bubble Play (M7 Tier-2 interactive proof plugin, SrcOver in-place).
// Outputs premultiplied linear RGBA for hardware SrcOver (One, OneMinusSrcAlpha, Add).

struct BubbleGpu {
    pos_radius_wobble: vec4<f32>,
    state_timer_hue_alpha: vec4<f32>,
};

struct BubbleUniforms {
    active_count: u32,
    aspect: f32,
    time_sec: f32,
    opacity: f32,
    _pad: vec4<f32>,
    bubbles: array<BubbleGpu, 24>,
};

@group(0) @binding(0) var<uniform> uniforms: BubbleUniforms;
@group(0) @binding(3) var linear_sampler: sampler;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vid: u32) -> VsOut {
    let x = f32((vid << 1u) & 2u);
    let y = f32(vid & 2u);
    var out: VsOut;
    out.pos = vec4<f32>(x * 2.0 - 1.0, y * 2.0 - 1.0, 0.0, 1.0);
    out.uv = vec2<f32>(x, y);
    return out;
}

fn thin_film_rgb(phase: f32) -> vec3<f32> {
    let c = 0.5 + 0.5 * cos(6.2831853 * (phase + vec3<f32>(0.0, 0.33, 0.67)));
    return mix(vec3<f32>(0.88, 0.94, 1.0), c, 0.72);
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    // Flip to y-down output UV matching SilhouetteFrame::grid and BubbleUniforms.
    let uv = vec2<f32>(in.uv.x, 1.0 - in.uv.y);
    let aspect = max(uniforms.aspect, 0.25);

    var out_rgb = vec3<f32>(0.0);
    var out_a = 0.0;

    for (var i = 0u; i < 24u; i += 1u) {
        if (i < uniforms.active_count) {
            let b = uniforms.bubbles[i];
            let state = b.state_timer_hue_alpha.x;
            let pop_t = clamp(b.state_timer_hue_alpha.y, 0.0, 1.0);
            let hue = b.state_timer_hue_alpha.z;
            let b_alpha = b.state_timer_hue_alpha.w;

            let d = vec2<f32>((uv.x - b.pos_radius_wobble.x) * aspect, uv.y - b.pos_radius_wobble.y);
            let r = max(b.pos_radius_wobble.z, 0.001);
            let wobble = b.pos_radius_wobble.w;
            let dist = length(d);

            var src_pm = vec3<f32>(0.0);
            var src_a = 0.0;

            if (state > 0.5 && state < 1.5) {
                let ang = atan2(d.y, d.x);
                let wob_scale = 1.0 + wobble * 0.14 * sin(ang * 3.0 + uniforms.time_sec * 18.0 + hue * 6.2831853);
                let rn = dist / (r * wob_scale);
                if (rn < 1.04) {
                    let edge = 1.0 - smoothstep(0.95, 1.02, rn);
                    let r1 = clamp(rn, 0.0, 1.0);
                    let fresnel = r1 * r1 * r1;
                    let film = thin_film_rgb(hue + rn * 0.55 + ang * 0.1591549 + uniforms.time_sec * 0.12);

                    let rim_band = smoothstep(0.70, 0.96, rn) * edge;
                    let fill_a = (0.04 + 0.34 * fresnel + 0.28 * rim_band) * edge * b_alpha;

                    // Dual specular highlights (y-down: -0.38, -0.38 is top-left).
                    let h1_d = d / r - vec2<f32>(-0.34, -0.36);
                    let h1 = exp(-dot(h1_d, h1_d) * 26.0) * 0.95;
                    let h2_d = d / r - vec2<f32>(0.36, 0.42);
                    let h2 = exp(-dot(h2_d, h2_d) * 44.0) * 0.50;
                    let spec = (h1 + h2) * edge * b_alpha;

                    let body_col = mix(film * 0.9, vec3<f32>(0.92, 0.97, 1.0), 0.25 * rim_band);
                    src_pm = body_col * fill_a + vec3<f32>(1.0) * spec;
                    src_a = clamp(fill_a + spec, 0.0, 1.0);
                }
            } else if (state >= 1.5) {
                let ring_r = r * (0.95 + pop_t * 1.2);
                let ring_w = r * (0.14 * (1.0 - pop_t) + 0.03);
                let band = 1.0 - smoothstep(0.0, ring_w, abs(dist - ring_r));
                let ang = atan2(d.y, d.x);
                let c = max(cos(ang * 8.0 + hue * 12.56637), 0.0);
                let c2 = c * c;
                let sparkle = c2 * c2 * c2;
                let fade = (1.0 - pop_t) * (1.0 - pop_t) * b_alpha;
                let a = clamp(band * (0.35 + 0.65 * sparkle) * fade, 0.0, 1.0);
                let col = thin_film_rgb(hue + pop_t * 0.5 + ang * 0.1591549);
                src_pm = mix(col, vec3<f32>(1.0), sparkle * 0.65) * a;
                src_a = a;
            }

            // Premultiplied SrcOver composite across overlapping bubbles.
            out_rgb = src_pm + out_rgb * (1.0 - src_a);
            out_a = src_a + out_a * (1.0 - src_a);
        }
    }

    let op = clamp(uniforms.opacity, 0.0, 1.0);
    return vec4<f32>(out_rgb * op, out_a * op);
}
