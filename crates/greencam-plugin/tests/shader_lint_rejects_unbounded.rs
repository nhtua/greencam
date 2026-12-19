//! M4 exit test: `shader_lint_rejects_unbounded` (plan Task 2, spec.md §5.3).
//!
//! Proves every AM-21 lint ID (`WHILE_NOT_ALLOWED`, `LOOP_UNBOUNDED`,
//! `UNIFORM_BOUND`, `ARRAY_OVER_LIMIT`) plus the Tier-1 binding-contract
//! violations (storage binding, comparison sampler, oversized uniform struct,
//! missing entry point) return `Err(PipelineError::ShaderRejected(_))` with
//! the exact lint ID in the message, and that valid shaders (loop-free tint,
//! constant-bounded `for` with `while` inside comments) pass cleanly.
//!
//! Fixtures are inline WGSL strings: `validate_tier1_filter_wgsl` consumes
//! `&str` source directly, so no on-disk fixture files are needed.

use std::sync::LazyLock;

use greencam_core::PipelineError;
use greencam_plugin::lint::{validate_tier1_filter_wgsl, LintLimits};
// `naga` is a direct dependency of `greencam-plugin`, so integration tests
// link it and can compare entry-point stages without re-exporting the enum.
use naga::ShaderStage;

const VERTEX_ENTRY: &str = "vs_main";
const FRAGMENT_ENTRY: &str = "fs_main";
/// Small host ceiling so a 128-byte uniform struct overflows it in tests.
const MAX_UNIFORM_BYTES_TEST: usize = 64;

/// Contract-compliant preamble: one uniform at binding 0, three `texture_2d<f32>`
/// at bindings 1..=3, one plain `sampler` at binding 4, plus the vertex entry.
const CONTRACT_PRELUDE: &str = r#"
struct FilterParams {
    opacity: f32,
}

@group(0) @binding(0) var<uniform> params: FilterParams;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var cam_tex: texture_2d<f32>;
@group(0) @binding(3) var mask_tex: texture_2d<f32>;
@group(0) @binding(4) var lin_sampler: sampler;

@vertex
fn vs_main(@location(0) pos: vec4<f32>) -> @builtin(position) vec4<f32> {
    return pos;
}
"#;

/// `while.wgsl`: a real `while` loop. naga 31 lowers `while` into
/// `Statement::Loop` (hiding the keyword from an IR-only pass), so the
/// comment/string-aware lexical pre-pass must reject it before parsing.
static WHILE_SHADER: LazyLock<String> = LazyLock::new(|| {
    format!(
        r#"{CONTRACT_PRELUDE}
@fragment
fn fs_main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {{
    var i: u32 = 0u;
    var acc: f32 = 0.0;
    while i < 8u {{
        acc += f32(i);
        i += 1u;
    }}
    return vec4<f32>(acc);
}}"#
    )
});

/// `loop_no_guard.wgsl`: a `loop` with no constant-bounded guard — it can
/// never terminate, so `LOOP_UNBOUNDED` must fire.
static LOOP_NO_GUARD_SHADER: LazyLock<String> = LazyLock::new(|| {
    format!(
        r#"{CONTRACT_PRELUDE}
@fragment
fn fs_main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {{
    var acc: f32 = 0.0;
    loop {{
        acc += 1.0;
    }}
    return vec4<f32>(acc);
}}"#
    )
});

/// `loop_step_two.wgsl`: guard, constant init, and bound are fine, but the
/// step is `+ 2`, not a single literal `+ 1` — `LOOP_UNBOUNDED` must fire.
static LOOP_STEP_TWO_SHADER: LazyLock<String> = LazyLock::new(|| {
    format!(
        r#"{CONTRACT_PRELUDE}
@fragment
fn fs_main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {{
    var acc: f32 = 0.0;
    for (var i: u32 = 0u; i < 8u; i += 2u) {{
        acc += f32(i);
    }}
    return vec4<f32>(acc);
}}"#
    )
});

/// `loop_trip_2048.wgsl`: constant-bounded but the trip count (2048) exceeds
/// the default 1024 ceiling — `LOOP_UNBOUNDED` must fire.
static LOOP_TRIP_2048_SHADER: LazyLock<String> = LazyLock::new(|| {
    format!(
        r#"{CONTRACT_PRELUDE}
@fragment
fn fs_main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {{
    var acc: f32 = 0.0;
    for (var i: u32 = 0u; i < 2048u; i += 1u) {{
        acc += f32(i);
    }}
    return vec4<f32>(acc);
}}"#
    )
});

/// `nested_unbounded.wgsl`: the outer loop is bounded, but the inner one has
/// no guard — every nested loop must individually satisfy the bound.
static NESTED_UNBOUNDED_SHADER: LazyLock<String> = LazyLock::new(|| {
    format!(
        r#"{CONTRACT_PRELUDE}
@fragment
fn fs_main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {{
    var acc: f32 = 0.0;
    for (var i: u32 = 0u; i < 8u; i += 1u) {{
        loop {{
            acc += 1.0;
        }}
    }}
    return vec4<f32>(acc);
}}"#
    )
});

/// `loop_conditional_step.wgsl`: guard and constant init are fine, but the
/// `+ 1` step sits inside an `if` with no `else` — on iterations where the
/// condition is false the counter never advances, so the loop can spin
/// forever even though the store walk sees exactly one `+ 1`. `LOOP_UNBOUNDED`
/// must fire: the increment has to execute on every iteration.
static LOOP_CONDITIONAL_STEP_SHADER: LazyLock<String> = LazyLock::new(|| {
    format!(
        r#"{CONTRACT_PRELUDE}
@fragment
fn fs_main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {{
    var i: u32 = 0u;
    var acc: f32 = 0.0;
    loop {{
        if i >= 8u {{
            break;
        }}
        if params.opacity > 0.5 {{
            i += 1u;
        }}
        acc += f32(i);
    }}
    let src = textureSampleLevel(src_tex, lin_sampler, uv, 0.0);
    return src * acc;
}}"#
    )
});

/// `loop_conditional_init.wgsl`: the loop counter `i` is initialized ONLY by
/// a constant store inside an `if` branch with no `else`. The store walk is
/// per-path: a branch-local store must not leak into the sibling path, so
/// `check_loop` sees no prior constant store for `i` and the counter's
/// `LocalVariable::init` stays `None` — `LOOP_UNBOUNDED` must fire.
static LOOP_CONDITIONAL_INIT_SHADER: LazyLock<String> = LazyLock::new(|| {
    format!(
        r#"{CONTRACT_PRELUDE}
@fragment
fn fs_main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {{
    var acc: f32 = 0.0;
    var i: u32;
    if (params.opacity > 0.5) {{
        i = 8u;
    }}
    loop {{
        if i >= 16u {{
            break;
        }}
        acc += f32(i);
        i += 1u;
    }}
    let src = textureSampleLevel(src_tex, lin_sampler, uv, 0.0);
    return src * acc;
}}"#
    )
});

/// `loop_nested_outer_step.wgsl`: a nested `loop` advances the *outer* loop's
/// counter a variable number of times per outer iteration — ambiguous control
/// flow. Even though the outer `for` step is a clean `+ 1`, `LOOP_UNBOUNDED`
/// must fire.
static LOOP_NESTED_OUTER_STEP_SHADER: LazyLock<String> = LazyLock::new(|| {
    format!(
        r#"{CONTRACT_PRELUDE}
@fragment
fn fs_main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {{
    var acc: f32 = 0.0;
    for (var i: u32 = 0u; i < 8u; i += 1u) {{
        loop {{
            if i >= 4u {{
                break;
            }}
            i += 1u;
        }}
        acc += f32(i);
    }}
    let src = textureSampleLevel(src_tex, lin_sampler, uv, 0.0);
    return src * acc;
}}"#
    )
});

/// `loop_u32_overflow.wgsl`: u32 counter initialized at `u32::MAX` with an
/// inclusive `<= u32::MAX` guard and a `+ 1` step. The trip math says 1, but
/// the first increment wraps the u32 to 0 and the guard never fires — the
/// counter arithmetic overflows the counter type, so `LOOP_UNBOUNDED` must
/// fire.
static LOOP_U32_OVERFLOW_SHADER: LazyLock<String> = LazyLock::new(|| {
    format!(
        r#"{CONTRACT_PRELUDE}
@fragment
fn fs_main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {{
    var acc: f32 = 0.0;
    for (var i: u32 = 4294967295u; i <= 4294967295u; i += 1u) {{
        acc += f32(i);
    }}
    let src = textureSampleLevel(src_tex, lin_sampler, uv, 0.0);
    return src * acc;
}}"#
    )
});

/// `loop_i32_overflow.wgsl`: the signed variant — an i32 counter at
/// `i32::MAX` with `<= i32::MAX`: the step wraps to `i32::MIN`, the guard
/// stays true, and the loop never ends. `LOOP_UNBOUNDED` must fire.
static LOOP_I32_OVERFLOW_SHADER: LazyLock<String> = LazyLock::new(|| {
    format!(
        r#"{CONTRACT_PRELUDE}
@fragment
fn fs_main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {{
    var acc: f32 = 0.0;
    for (var i: i32 = 2147483647; i <= 2147483647; i += 1) {{
        acc += f32(i);
    }}
    let src = textureSampleLevel(src_tex, lin_sampler, uv, 0.0);
    return src * acc;
}}"#
    )
});

/// `loop_breakif_wrap_u32.wgsl`: a `break if` loop whose counter starts at
/// `u32::MAX`. The `break if` guard is evaluated only after the first
/// `continuing` step, which wraps the counter to 0; the loop then spins until
/// the counter climbs back to `u32::MAX` — billions of iterations. The trip
/// estimate is 0, so this is exactly the case the old zero-trip gate skipped:
/// `LOOP_UNBOUNDED` must fire.
static LOOP_BREAKIF_WRAP_U32_SHADER: LazyLock<String> = LazyLock::new(|| {
    format!(
        r#"{CONTRACT_PRELUDE}
@fragment
fn fs_main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {{
    var i: u32 = 4294967295u;
    var acc: f32 = 0.0;
    loop {{
        acc += f32(i);
        continuing {{
            i += 1u;
            break if i >= 4294967295u;
        }}
    }}
    let src = textureSampleLevel(src_tex, lin_sampler, uv, 0.0);
    return src * acc;
}}"#
    )
});

/// `loop_breakif_wrap_i32.wgsl`: the signed variant — an i32 counter at
/// `i32::MAX` with `break if i >= i32::MAX`: the first step wraps to
/// `i32::MIN` and the guard cannot fire until the counter climbs back to
/// `i32::MAX`. `LOOP_UNBOUNDED` must fire.
static LOOP_BREAKIF_WRAP_I32_SHADER: LazyLock<String> = LazyLock::new(|| {
    format!(
        r#"{CONTRACT_PRELUDE}
@fragment
fn fs_main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {{
    var i: i32 = 2147483647;
    var acc: f32 = 0.0;
    loop {{
        acc += f32(i);
        continuing {{
            i += 1;
            break if i >= 2147483647;
        }}
    }}
    let src = textureSampleLevel(src_tex, lin_sampler, uv, 0.0);
    return src * acc;
}}"#
    )
});

/// `loop_breakif_ok.wgsl`: a well-formed `break if` loop — counter from 0 with
/// `break if i >= 8`, so the guard fires on the unwrapped ascending path
/// after 8 steps. Must pass cleanly.
static LOOP_BREAKIF_OK_SHADER: LazyLock<String> = LazyLock::new(|| {
    format!(
        r#"{CONTRACT_PRELUDE}
@fragment
fn fs_main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {{
    var i: u32 = 0u;
    var acc: f32 = 0.0;
    loop {{
        acc += params.opacity * f32(i);
        continuing {{
            i += 1u;
            break if i >= 8u;
        }}
    }}
    let src = textureSampleLevel(src_tex, lin_sampler, uv, 0.0);
    return src + vec4<f32>(acc);
}}"#
    )
});

/// `zero_trip_for_ok.wgsl`: a genuinely zero-trip `for` loop — the loop-top
/// guard `i < 8` is false at `i = 8`, so the body and the `+ 1` step never
/// execute. The trip estimate is 0 and the increment is representable, so the
/// loop must still be accepted.
static ZERO_TRIP_FOR_OK_SHADER: LazyLock<String> = LazyLock::new(|| {
    format!(
        r#"{CONTRACT_PRELUDE}
@fragment
fn fs_main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {{
    var acc: f32 = 0.0;
    for (var i: u32 = 8u; i < 8u; i += 1u) {{
        acc += params.opacity * f32(i);
    }}
    let src = textureSampleLevel(src_tex, lin_sampler, uv, 0.0);
    return src + vec4<f32>(acc);
}}"#
    )
});

/// `uniform_bound.wgsl`: the loop bound is read from the uniform buffer at
/// runtime — `UNIFORM_BOUND` must fire (array lint and loop walk run before
/// the binding contract, so this is not a binding violation).
const UNIFORM_BOUND_SHADER: &str = r#"
struct FilterParams {
    trip_count: u32,
}

@group(0) @binding(0) var<uniform> params: FilterParams;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var cam_tex: texture_2d<f32>;
@group(0) @binding(3) var mask_tex: texture_2d<f32>;
@group(0) @binding(4) var lin_sampler: sampler;

@vertex
fn vs_main(@location(0) pos: vec4<f32>) -> @builtin(position) vec4<f32> {
    return pos;
}

@fragment
fn fs_main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    var acc: f32 = 0.0;
    for (var i: u32 = 0u; i < params.trip_count; i += 1u) {
        acc += f32(i);
    }
    let src = textureSampleLevel(src_tex, lin_sampler, uv, 0.0);
    return src * acc;
}
"#;

/// `arg_bound.wgsl`: the loop bound is a function argument — runtime value,
/// so `UNIFORM_BOUND` must fire.
static ARG_BOUND_SHADER: LazyLock<String> = LazyLock::new(|| {
    format!(
        r#"{CONTRACT_PRELUDE}
fn accumulate(n: u32) -> f32 {{
    var acc: f32 = 0.0;
    for (var i: u32 = 0u; i < n; i += 1u) {{
        acc += f32(i);
    }}
    return acc;
}}

@fragment
fn fs_main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {{
    let src = textureSampleLevel(src_tex, lin_sampler, uv, 0.0);
    return src * accumulate(4u);
}}
"#
    )
});

/// `runtime_array.wgsl`: a runtime-sized storage array. The array lint runs
/// before the binding contract, so `UNIFORM_BOUND` must fire (not a storage
/// or unexpected-binding violation).
static RUNTIME_ARRAY_SHADER: LazyLock<String> = LazyLock::new(|| {
    format!(
        r#"{CONTRACT_PRELUDE}
@group(0) @binding(5) var<storage, read> scratch: array<u32>;

@fragment
fn fs_main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {{
    let src = textureSampleLevel(src_tex, lin_sampler, uv, 0.0);
    return src * params.opacity;
}}
"#
    )
});

/// `array_over_limit.wgsl`: a constant array longer than the 1024 ceiling —
/// `ARRAY_OVER_LIMIT` must fire.
static ARRAY_OVER_LIMIT_SHADER: LazyLock<String> = LazyLock::new(|| {
    format!(
        r#"{CONTRACT_PRELUDE}
var<private> big: array<f32, 2048>;

@fragment
fn fs_main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {{
    let src = textureSampleLevel(src_tex, lin_sampler, uv, 0.0);
    return src * params.opacity;
}}
"#
    )
});

/// `array_over_custom_limit.wgsl`: a 32-element array — fine at the default
/// 1024 ceiling, but over a custom `max_array_len = 16` — `ARRAY_OVER_LIMIT`.
static ARRAY_32_SHADER: LazyLock<String> = LazyLock::new(|| {
    format!(
        r#"{CONTRACT_PRELUDE}
var<private> moderate: array<f32, 32>;

@fragment
fn fs_main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {{
    let src = textureSampleLevel(src_tex, lin_sampler, uv, 0.0);
    return src * params.opacity;
}}
"#
    )
});

/// `storage.wgsl`: a storage buffer binding — `STORAGE_FORBIDDEN` must fire.
static STORAGE_SHADER: LazyLock<String> = LazyLock::new(|| {
    format!(
        r#"{CONTRACT_PRELUDE}
@group(0) @binding(5) var<storage, read_write> buf: array<f32, 4>;

@fragment
fn fs_main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {{
    let src = textureSampleLevel(src_tex, lin_sampler, uv, 0.0);
    return src * params.opacity;
}}
"#
    )
});

/// `comparison_sampler.wgsl`: binding 4 is a `sampler_comparison`, which fails
/// against `SamplerBindingType::Filtering` — `COMPARISON_SAMPLER_FORBIDDEN`.
/// WGSL has no legal way to sample `texture_2d<f32>` with a comparison sampler
/// (`textureSampleCompare` requires depth textures), so the binding is declared
/// but not sampled; the lint rejects it on binding type alone.
const COMPARISON_SAMPLER_SHADER: &str = r#"
struct FilterParams {
    opacity: f32,
}

@group(0) @binding(0) var<uniform> params: FilterParams;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var cam_tex: texture_2d<f32>;
@group(0) @binding(3) var mask_tex: texture_2d<f32>;
@group(0) @binding(4) var cmp_sampler: sampler_comparison;

@vertex
fn vs_main(@location(0) pos: vec4<f32>) -> @builtin(position) vec4<f32> {
    return pos;
}

@fragment
fn fs_main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    return vec4<f32>(uv, 0.0, 1.0) * params.opacity;
}
"#;

/// `oversized_uniform.wgsl`: the binding(0) uniform struct spans 72 bytes
/// (18 f32 fields), over the 64-byte host ceiling — `UNIFORM_SPAN_OVER_LIMIT`
/// must fire. (A uniform `array<f32, 32>` would not validate: naga enforces
/// the std140 16-byte array stride, so scalars are used instead.)
const OVERSIZED_UNIFORM_SHADER: &str = r#"
struct BigParams {
    a0: f32, a1: f32, a2: f32, a3: f32, a4: f32, a5: f32, a6: f32, a7: f32,
    a8: f32, a9: f32, a10: f32, a11: f32, a12: f32, a13: f32, a14: f32, a15: f32,
    a16: f32, a17: f32,
}

@group(0) @binding(0) var<uniform> params: BigParams;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var cam_tex: texture_2d<f32>;
@group(0) @binding(3) var mask_tex: texture_2d<f32>;
@group(0) @binding(4) var lin_sampler: sampler;

@vertex
fn vs_main(@location(0) pos: vec4<f32>) -> @builtin(position) vec4<f32> {
    return pos;
}

@fragment
fn fs_main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    let src = textureSampleLevel(src_tex, lin_sampler, uv, 0.0);
    return src * params.a0;
}
"#;

/// `missing_entry.wgsl`: the fragment entry is named `fs_other`, so the
/// requested `fs_main` is absent — `ENTRY_POINT_MISSING` must fire.
const MISSING_ENTRY_SHADER: &str = r#"
struct FilterParams {
    opacity: f32,
}

@group(0) @binding(0) var<uniform> params: FilterParams;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var cam_tex: texture_2d<f32>;
@group(0) @binding(3) var mask_tex: texture_2d<f32>;
@group(0) @binding(4) var lin_sampler: sampler;

@vertex
fn vs_main(@location(0) pos: vec4<f32>) -> @builtin(position) vec4<f32> {
    return pos;
}

@fragment
fn fs_other(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    let src = textureSampleLevel(src_tex, lin_sampler, uv, 0.0);
    return src * params.opacity;
}
"#;

/// `tint_ok.wgsl`: valid loop-free tint shader over the full 5-binding
/// contract — must pass cleanly.
static TINT_OK_SHADER: LazyLock<String> = LazyLock::new(|| {
    format!(
        r#"{CONTRACT_PRELUDE}
@fragment
fn fs_main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {{
    let src = textureSampleLevel(src_tex, lin_sampler, uv, 0.0);
    let cam = textureSampleLevel(cam_tex, lin_sampler, uv, 0.0);
    let mask = textureSampleLevel(mask_tex, lin_sampler, uv, 0.0);
    return mix(src, cam, mask.r) * params.opacity;
}}
"#
    )
});

/// `bounded_ok.wgsl`: mentions the literal `while` only inside a `//` line
/// comment and a `/* */` block comment, and uses a constant-bounded `for`
/// loop with a literal `+ 1` step — must pass cleanly.
static BOUNDED_OK_SHADER: LazyLock<String> = LazyLock::new(|| {
    format!(
        r#"{CONTRACT_PRELUDE}
// Plugin note: a `while` loop would be rejected here — while is banned.
/* Block comment: while is disallowed; use for or loop with break. */

@fragment
fn fs_main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {{
    var acc: f32 = 0.0;
    for (var i: u32 = 0u; i < 8u; i += 1u) {{
        acc += params.opacity * f32(i);
    }}
    let src = textureSampleLevel(src_tex, lin_sampler, uv, 0.0);
    return src + vec4<f32>(acc);
}}
"#
    )
});

/// Asserts `source` is rejected with a `PipelineError::ShaderRejected` whose
/// message names lint ID `id` exactly.
fn assert_rejected_with(source: &str, id: &str) {
    match validate_tier1_filter_wgsl(
        source,
        VERTEX_ENTRY,
        FRAGMENT_ENTRY,
        MAX_UNIFORM_BYTES_TEST,
        &LintLimits::default(),
    ) {
        Ok(validated) => panic!("expected {id} rejection, shader accepted: {:?}", validated),
        Err(PipelineError::ShaderRejected(msg)) => {
            assert!(
                msg.contains(id),
                "expected rejection to name {id}, got: {msg}"
            );
        }
        Err(other) => panic!("expected PipelineError::ShaderRejected, got: {other:?}"),
    }
}

#[test]
fn rejects_while_keyword() {
    assert_rejected_with(&WHILE_SHADER, "WHILE_NOT_ALLOWED");
}

#[test]
fn rejects_loop_without_guard() {
    assert_rejected_with(&LOOP_NO_GUARD_SHADER, "LOOP_UNBOUNDED");
}

#[test]
fn rejects_loop_step_not_plus_one() {
    assert_rejected_with(&LOOP_STEP_TWO_SHADER, "LOOP_UNBOUNDED");
}

#[test]
fn rejects_trip_bound_above_default_limit() {
    assert_rejected_with(&LOOP_TRIP_2048_SHADER, "LOOP_UNBOUNDED");
}

#[test]
fn rejects_trip_bound_at_custom_limit() {
    // Bound 8 is fine at the default 1024 ceiling, but not at a limit of 4.
    let limits = LintLimits {
        max_loop_trip_bound: 4,
        ..LintLimits::default()
    };
    match validate_tier1_filter_wgsl(
        &LOOP_TRIP_2048_SHADER,
        VERTEX_ENTRY,
        FRAGMENT_ENTRY,
        MAX_UNIFORM_BYTES_TEST,
        &limits,
    ) {
        Ok(_) => panic!("expected LOOP_UNBOUNDED rejection at max_loop_trip_bound = 4"),
        Err(PipelineError::ShaderRejected(msg)) => {
            assert!(msg.contains("LOOP_UNBOUNDED"), "got: {msg}");
        }
        Err(other) => panic!("expected PipelineError::ShaderRejected, got: {other:?}"),
    }
}

#[test]
fn rejects_nested_unbounded_loop() {
    assert_rejected_with(&NESTED_UNBOUNDED_SHADER, "LOOP_UNBOUNDED");
}

#[test]
fn rejects_conditional_counter_step() {
    // The `+ 1` store only executes when `params.opacity > 0.5`: without the
    // increment on every iteration the guard can never fire.
    assert_rejected_with(&LOOP_CONDITIONAL_STEP_SHADER, "LOOP_UNBOUNDED");
}

#[test]
fn rejects_loop_counter_initialized_only_in_a_branch() {
    // Reviewer fixture: `i` is initialized only inside one `if` branch (no
    // else). The branch store must not leak into the sibling path, so the
    // loop has no provable constant initialization.
    assert_rejected_with(&LOOP_CONDITIONAL_INIT_SHADER, "LOOP_UNBOUNDED");
}

#[test]
fn rejects_nested_loop_step_on_outer_counter() {
    // The nested loop advances the outer counter a variable number of times
    // per outer iteration — ambiguous control flow.
    assert_rejected_with(&LOOP_NESTED_OUTER_STEP_SHADER, "LOOP_UNBOUNDED");
}

#[test]
fn rejects_u32_counter_overflow_at_max() {
    // init = u32::MAX with `<= u32::MAX`: trip math says 1, but the first
    // `+ 1` wraps to 0 and the loop never ends.
    assert_rejected_with(&LOOP_U32_OVERFLOW_SHADER, "LOOP_UNBOUNDED");
}

#[test]
fn rejects_i32_counter_overflow_at_max() {
    // Signed variant: i32::MAX + 1 wraps to i32::MIN, guard stays true.
    assert_rejected_with(&LOOP_I32_OVERFLOW_SHADER, "LOOP_UNBOUNDED");
}

#[test]
fn rejects_breakif_loop_wrapping_at_u32_max() {
    // Reviewer fixture: init = u32::MAX with `break if i >= u32::MAX`. The
    // guard is evaluated only after the first step, which wraps the counter
    // to 0 — the trip estimate of 0 must not skip the overflow validation.
    assert_rejected_with(&LOOP_BREAKIF_WRAP_U32_SHADER, "LOOP_UNBOUNDED");
}

#[test]
fn rejects_breakif_loop_wrapping_at_i32_max() {
    // Signed variant: i32::MAX + 1 wraps to i32::MIN before the guard fires.
    assert_rejected_with(&LOOP_BREAKIF_WRAP_I32_SHADER, "LOOP_UNBOUNDED");
}

#[test]
fn accepts_wellformed_breakif_loop() {
    // Counter from 0, `break if i >= 8`: the guard fires on the unwrapped
    // ascending path after 8 steps.
    match validate_tier1_filter_wgsl(
        &LOOP_BREAKIF_OK_SHADER,
        VERTEX_ENTRY,
        FRAGMENT_ENTRY,
        MAX_UNIFORM_BYTES_TEST,
        &LintLimits::default(),
    ) {
        Ok(_) => {}
        Err(err) => panic!("well-formed `break if` loop must be accepted, got: {err:?}"),
    }
}

#[test]
fn accepts_genuine_zero_trip_for_loop() {
    // `for (var i = 8; i < 8)`: the loop-top guard fires before any step, so
    // the zero trip is real and the loop must stay accepted.
    match validate_tier1_filter_wgsl(
        &ZERO_TRIP_FOR_OK_SHADER,
        VERTEX_ENTRY,
        FRAGMENT_ENTRY,
        MAX_UNIFORM_BYTES_TEST,
        &LintLimits::default(),
    ) {
        Ok(_) => {}
        Err(err) => panic!("zero-trip bounded `for` loop must be accepted, got: {err:?}"),
    }
}

#[test]
fn rejects_uniform_loop_bound() {
    assert_rejected_with(UNIFORM_BOUND_SHADER, "UNIFORM_BOUND");
}

#[test]
fn rejects_function_argument_loop_bound() {
    assert_rejected_with(&ARG_BOUND_SHADER, "UNIFORM_BOUND");
}

#[test]
fn rejects_runtime_sized_array() {
    // Array lint runs before the binding contract, so the runtime-sized
    // storage array reports UNIFORM_BOUND rather than a binding violation.
    assert_rejected_with(&RUNTIME_ARRAY_SHADER, "UNIFORM_BOUND");
}

#[test]
fn rejects_array_over_limit() {
    assert_rejected_with(&ARRAY_OVER_LIMIT_SHADER, "ARRAY_OVER_LIMIT");
}

#[test]
fn rejects_array_over_custom_limit() {
    let limits = LintLimits {
        max_array_len: 16,
        ..LintLimits::default()
    };
    match validate_tier1_filter_wgsl(
        &ARRAY_32_SHADER,
        VERTEX_ENTRY,
        FRAGMENT_ENTRY,
        MAX_UNIFORM_BYTES_TEST,
        &limits,
    ) {
        Ok(_) => panic!("expected ARRAY_OVER_LIMIT rejection at max_array_len = 16"),
        Err(PipelineError::ShaderRejected(msg)) => {
            assert!(msg.contains("ARRAY_OVER_LIMIT"), "got: {msg}");
        }
        Err(other) => panic!("expected PipelineError::ShaderRejected, got: {other:?}"),
    }
}

#[test]
fn rejects_storage_binding() {
    assert_rejected_with(&STORAGE_SHADER, "STORAGE_FORBIDDEN");
}

#[test]
fn rejects_comparison_sampler() {
    assert_rejected_with(COMPARISON_SAMPLER_SHADER, "COMPARISON_SAMPLER_FORBIDDEN");
}

#[test]
fn rejects_oversized_uniform_struct() {
    // 72-byte uniform span (18 f32 fields) over the 64-byte test ceiling.
    assert_rejected_with(OVERSIZED_UNIFORM_SHADER, "UNIFORM_SPAN_OVER_LIMIT");
}

#[test]
fn rejects_missing_entry_point() {
    assert_rejected_with(MISSING_ENTRY_SHADER, "ENTRY_POINT_MISSING");
}

#[test]
fn accepts_loop_free_tint_shader() {
    match validate_tier1_filter_wgsl(
        &TINT_OK_SHADER,
        VERTEX_ENTRY,
        FRAGMENT_ENTRY,
        MAX_UNIFORM_BYTES_TEST,
        &LintLimits::default(),
    ) {
        Ok(validated) => {
            assert_eq!(validated.source(), TINT_OK_SHADER.as_str());
            assert_eq!(validated.entry_points().len(), 2);
            assert!(validated
                .entry_points()
                .iter()
                .any(|e| e.name == VERTEX_ENTRY && e.stage == ShaderStage::Vertex));
            assert!(validated
                .entry_points()
                .iter()
                .any(|e| e.name == FRAGMENT_ENTRY && e.stage == ShaderStage::Fragment));
        }
        Err(err) => panic!("loop-free tint shader must be accepted, got: {err:?}"),
    }
}

#[test]
fn accepts_bounded_for_with_while_in_comments() {
    match validate_tier1_filter_wgsl(
        &BOUNDED_OK_SHADER,
        VERTEX_ENTRY,
        FRAGMENT_ENTRY,
        MAX_UNIFORM_BYTES_TEST,
        &LintLimits::default(),
    ) {
        Ok(validated) => {
            assert_eq!(validated.source(), BOUNDED_OK_SHADER.as_str());
            assert_eq!(validated.entry_points().len(), 2);
        }
        Err(err) => panic!("bounded `for` shader must be accepted, got: {err:?}"),
    }
}
