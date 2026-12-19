//! Load-time WGSL shader lint gate integration tests (plan Task 2, spec §5.2).
//!
//! Fixtures are inline WGSL strings: `validate_plugin_wgsl` consumes `&str`
//! source directly, so no on-disk fixture files are needed.

use greencam_core::PipelineError;
use greencam_gpu::limits::GpuLimits;
use greencam_gpu::lint::validate_plugin_wgsl;

/// `while.wgsl`: a `while` loop. naga 31 lowers `while` into `Statement::Loop`
/// (hiding the keyword from an IR-only pass), so the comment/string-aware
/// lexical pre-pass must reject it before parsing.
const WHILE_SHADER: &str = r#"
@compute @workgroup_size(64)
fn main() {
    var i: u32 = 0u;
    var acc: u32 = 0u;
    while i < 1024u {
        acc += i;
        i += 1u;
    }
    if acc > 100000u {
        acc = 0u;
    }
}"#;

/// `unbounded_loop.wgsl`: a `loop` with no constant-bounded guard — it can
/// never terminate, so `LOOP_UNBOUNDED` must fire.
const UNBOUNDED_SHADER: &str = r#"
@compute @workgroup_size(64)
fn main() {
    var acc: u32 = 0u;
    loop {
        acc += 1u;
    }
    if acc > 100000u {
        acc = 0u;
    }
}"#;

/// `loop_conditional_init.wgsl`: the loop counter `i` is initialized ONLY by
/// a constant store inside an `if` branch with no `else`. The store walk is
/// per-path: a branch-local store must not leak into the sibling path, so
/// `check_loop` sees no prior constant store for `i` and the counter's
/// `LocalVariable::init` stays `None` — `LOOP_UNBOUNDED` must fire.
const LOOP_CONDITIONAL_INIT_SHADER: &str = r#"
@compute @workgroup_size(64)
fn main() {
    var acc: u32 = 0u;
    var i: u32;
    if (acc == 0u) {
        i = 8u;
    }
    loop {
        if i >= 16u {
            break;
        }
        acc += 1u;
        i += 1u;
    }
}"#;

/// `uniform_bound.wgsl`: the loop bound is read from a uniform buffer at
/// runtime — `UNIFORM_BOUND` must fire.
const UNIFORM_BOUND_SHADER: &str = r#"
struct Params {
    trip_count: u32,
}

@group(0) @binding(0)
var<uniform> params: Params;

@compute @workgroup_size(64)
fn main() {
    var i: u32 = 0u;
    loop {
        if i >= params.trip_count {
            break;
        }
        i += 1u;
    }
}"#;

/// `array_over_limit.wgsl`: a storage array longer than
/// `GpuLimits::max_array_len` (1024) — `ARRAY_OVER_LIMIT` must fire.
const ARRAY_OVER_LIMIT_SHADER: &str = r#"
@group(0) @binding(0)
var<storage, read> samples: array<u32, 2048>;

@compute @workgroup_size(64)
fn main() {
}"#;

/// `bounded_ok.wgsl`: mentions the literal `while` only inside a `//` line
/// comment and a `/* */` block comment, and uses constant-bounded `for` /
/// `loop` constructs with `+= 1` steps and bounds `<= 1024` (including a
/// module-constant bound, an if-break guard, nested loops, and `break if`).
const BOUNDED_OK_SHADER: &str = r#"
// Plugin note: a `while` loop would be rejected here — while is banned.
/* Block comment: while is disallowed; use for or loop with break. */

const MAX_STEPS: u32 = 64u;

struct Params {
    strength: f32,
}

@group(0) @binding(0)
var<uniform> params: Params;

@compute @workgroup_size(64)
fn main() {
    var acc: f32 = 0.0;

    // for-loop shape with a module-constant bound.
    for (var i: u32 = 0u; i < MAX_STEPS; i += 1u) {
        acc += params.strength * f32(i);
    }

    // loop + if-break shape.
    var j: u32 = 0u;
    loop {
        if j >= 16u {
            break;
        }
        acc += f32(j);
        j += 1u;
    }

    // Nested bounded loops: each level must individually satisfy the bound.
    for (var a: u32 = 0u; a < 8u; a += 1u) {
        for (var b: u32 = 0u; b < 8u; b += 1u) {
            acc += f32(a * b);
        }
    }

    // break-if shape inside continuing.
    var k: u32 = 0u;
    loop {
        acc += f32(k);
        continuing {
            k += 1u;
            break if k >= 4u;
        }
    }

    if acc > 100000.0 {
        acc = 0.0;
    }
}"#;

/// Asserts `source` is rejected with a `PipelineError::ShaderRejected` whose
/// message names lint ID `id`.
fn assert_rejected_with(source: &str, id: &str) {
    match validate_plugin_wgsl(source, &GpuLimits::default()) {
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
    assert_rejected_with(WHILE_SHADER, "WHILE_NOT_ALLOWED");
}

#[test]
fn rejects_unbounded_loop() {
    assert_rejected_with(UNBOUNDED_SHADER, "LOOP_UNBOUNDED");
}

#[test]
fn rejects_loop_counter_initialized_only_in_a_branch() {
    // Reviewer fixture: `i` is initialized only inside one `if` branch (no
    // else). The branch store must not leak into the sibling path, so the
    // loop has no provable constant initialization.
    assert_rejected_with(LOOP_CONDITIONAL_INIT_SHADER, "LOOP_UNBOUNDED");
}

#[test]
fn rejects_uniform_bound() {
    assert_rejected_with(UNIFORM_BOUND_SHADER, "UNIFORM_BOUND");
}

#[test]
fn rejects_array_over_limit() {
    assert_rejected_with(ARRAY_OVER_LIMIT_SHADER, "ARRAY_OVER_LIMIT");
}

#[test]
fn accepts_bounded_ok_even_with_while_in_comments() {
    match validate_plugin_wgsl(BOUNDED_OK_SHADER, &GpuLimits::default()) {
        Ok(validated) => {
            assert_eq!(validated.source(), BOUNDED_OK_SHADER);
            assert_eq!(validated.entry_points().len(), 1);
            assert_eq!(validated.entry_points()[0].name, "main");
        }
        Err(err) => panic!("bounded_ok must be accepted, got: {err:?}"),
    }
}

#[test]
fn rejects_trip_bound_above_limit() {
    // Bound 64 is fine at the default 1024 ceiling, but not at a limit of 8.
    let limits = GpuLimits {
        max_loop_trip_bound: 8,
        ..GpuLimits::default()
    };
    match validate_plugin_wgsl(BOUNDED_OK_SHADER, &limits) {
        Ok(_) => panic!("expected LOOP_UNBOUNDED rejection at max_loop_trip_bound = 8"),
        Err(PipelineError::ShaderRejected(msg)) => {
            assert!(msg.contains("LOOP_UNBOUNDED"), "got: {msg}");
        }
        Err(other) => panic!("expected PipelineError::ShaderRejected, got: {other:?}"),
    }
}

#[test]
fn rejects_runtime_sized_array() {
    // Runtime-sized (dynamically sized) arrays are banned in plugin shaders.
    let source = r#"
@group(0) @binding(0)
var<storage, read_write> samples: array<u32>;

@compute @workgroup_size(64)
fn main() {
}"#;
    assert_rejected_with(source, "UNIFORM_BOUND");
}

#[test]
fn rejects_nested_unbounded_loop() {
    // The outer loop is bounded, but the inner one has no guard: every
    // nested loop must individually satisfy the bound.
    let source = r#"
@compute @workgroup_size(64)
fn main() {
    var acc: u32 = 0u;
    for (var i: u32 = 0u; i < 8u; i += 1u) {
        loop {
            acc += 1u;
        }
    }
    if acc > 100000u {
        acc = 0u;
    }
}"#;
    assert_rejected_with(source, "LOOP_UNBOUNDED");
}
