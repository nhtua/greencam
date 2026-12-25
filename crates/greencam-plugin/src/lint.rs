//! Load-time WGSL lint & binding gate for Tier-1 filter plugins
//! (M4 Task 2, spec.md §5.3, AM-21).
//!
//! Every plugin WGSL passes [`validate_tier1_filter_wgsl`] at `.gcplug` load
//! time — never on the render thread. The two-stage validator matches
//! `greencam-gpu::lint::validate_plugin_wgsl` (render-plane defense in
//! depth), and additionally enforces the Tier-1 5-binding filter contract:
//!
//! 1. **Lexical pre-pass (`WHILE_NOT_ALLOWED`):** a comment/string-aware token
//!    scan rejects any standalone `while` identifier. Required because
//!    `naga::front::wgsl::parse_str` lowers WGSL `while` into
//!    `naga::Statement::Loop`, hiding `while` from an IR-only pass.
//! 2. **`naga` parse + validate + IR walk:**
//!    * `ARRAY_OVER_LIMIT` / `UNIFORM_BOUND` for oversized or runtime-sized
//!      arrays (`N <= limits.max_array_len`).
//!    * `LOOP_UNBOUNDED` / `UNIFORM_BOUND` for every `Statement::Loop`,
//!      including nested loops (each must individually satisfy the bound):
//!      a constant-initialized `i32`/`u32` counter, a constant-bounded guard
//!      at the loop top (or `break if`) with trip count
//!      `<= limits.max_loop_trip_bound`, and a single literal `+ 1` step.
//! 3. **Tier-1 filter contract on the validated module:**
//!    * `vertex_entry` (`ShaderStage::Vertex`) and `fragment_entry`
//!      (`ShaderStage::Fragment`) must exist (`ENTRY_POINT_MISSING`).
//!    * No `AddressSpace::Storage` global, no storage texture
//!      (`STORAGE_FORBIDDEN`), no binding outside `@group(0)`
//!      (`BINDING_OUTSIDE_GROUP_0`).
//!    * `@group(0) @binding(0)` is the single `AddressSpace::Uniform` global;
//!      its byte span — `module.types[ty].inner.size(module.to_ctx())` — is
//!      `<= MAX_UNIFORM_BYTES` and `<= max_uniform_bytes`
//!      (`UNIFORM_SPAN_OVER_LIMIT`).
//!    * `@group(0) @binding(1..=3)` only as `texture_2d<f32>`;
//!      `@group(0) @binding(4)` only as a non-comparison sampler
//!      (`COMPARISON_SAMPLER_FORBIDDEN`); anything else
//!      (`UNEXPECTED_BINDING`).
//!
//! Every violation is a `PipelineError::ShaderRejected` whose message names
//! the exact lint ID; the host transitions the package to
//! `PluginState::Rejected(RejectionReason::ShaderLint(_))`.

use std::borrow::Cow;

use greencam_core::{BlendMode, PipelineError, MAX_UNIFORM_BYTES};
use naga::{
    AddressSpace, ArraySize, BinaryOperator, Block, Expression, Function, Handle, ImageClass,
    ImageDimension, Literal, LocalVariable, Module, ScalarKind, Statement, TypeInner,
};

/// AM-21 load-time ceilings (spec.md §5.3). Defaults are the frozen values:
/// constant arrays `<= 1024` elements, loop trip bounds `<= 1024`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LintLimits {
    /// Maximum constant array length in elements.
    pub max_array_len: usize,
    /// Maximum provable loop trip count.
    pub max_loop_trip_bound: usize,
}

impl Default for LintLimits {
    fn default() -> Self {
        Self {
            max_array_len: 1024,
            max_loop_trip_bound: 1024,
        }
    }
}

/// A verified Tier-1 filter shader: the checked WGSL source plus entry-point
/// metadata, so the host can call `device.create_shader_module` exactly once
/// at load time (spec.md §5.3).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LintedShader {
    source: String,
    entry_points: Vec<LintedEntryPoint>,
}

/// One entry point of a [`LintedShader`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LintedEntryPoint {
    /// Entry-point function name as written in the WGSL.
    pub name: String,
    /// Pipeline stage the entry point targets.
    pub stage: naga::ShaderStage,
}

impl LintedShader {
    /// The verified WGSL source, unchanged.
    pub fn source(&self) -> &str {
        &self.source
    }

    /// Entry points found in the module, in declaration order.
    pub fn entry_points(&self) -> &[LintedEntryPoint] {
        &self.entry_points
    }
}

/// Validates one Tier-1 filter WGSL shader at load time (spec.md §5.3).
///
/// `max_uniform_bytes` is the packed-payload ceiling the host derives from
/// `layout.total_bytes.min(effective_max_uniform_bytes)`; the binding(0)
/// uniform span must fit both it and [`MAX_UNIFORM_BYTES`]. The signature is
/// deliberately decoupled from `uniform::ParamLayout` so lint never depends on
/// the packing module.
pub fn validate_tier1_filter_wgsl(
    source: &str,
    vertex_entry: &str,
    fragment_entry: &str,
    max_uniform_bytes: usize,
    limits: &LintLimits,
) -> Result<LintedShader, PipelineError> {
    validate_tier1_filter_wgsl_with_assets(
        source,
        vertex_entry,
        fragment_entry,
        max_uniform_bytes,
        limits,
        false,
    )
}

/// Validates one Tier-1 filter WGSL shader at load time, optionally allowing
/// asset-backed `@group(1)` bindings (`@binding(0) texture_2d_array<f32>` and
/// `@binding(1) sampler`, M6 spec §6.4).
pub fn validate_tier1_filter_wgsl_with_assets(
    source: &str,
    vertex_entry: &str,
    fragment_entry: &str,
    max_uniform_bytes: usize,
    limits: &LintLimits,
    has_assets: bool,
) -> Result<LintedShader, PipelineError> {
    let module = parse_and_lint_wgsl(source, limits)?;
    check_binding_contract(
        &module,
        vertex_entry,
        fragment_entry,
        max_uniform_bytes,
        BindingContract::FiveBinding { has_assets },
    )?;
    Ok(linted_shader_from_module(source, &module))
}

/// Validates one Tier-2 interactive WGSL shader at load time (M7 spec §6.3B).
///
/// Reuses Stage A (`WHILE_NOT_ALLOWED`) and Stage B (`ARRAY_OVER_LIMIT`,
/// `LOOP_UNBOUNDED`, `UNIFORM_BOUND`), rejects bindings outside `@group(0)`
/// (`BINDING_OUTSIDE_GROUP_0`), and enforces:
/// * `BlendMode::Additive | BlendMode::SrcOver`: 4-binding in-place `@group(0)`
///   (`@binding(0)` uniform required, optional `@binding(1..=2)`
///   `texture_2d<f32>`, optional `@binding(3)` filtering `sampler`).
/// * `BlendMode::Replace`: identical 5-binding `@group(0)` contract as Tier-1
///   filters.
pub fn validate_tier2_interactive_wgsl(
    source: &str,
    vertex_entry: &str,
    fragment_entry: &str,
    max_uniform_bytes: usize,
    blend: BlendMode,
    limits: &LintLimits,
) -> Result<LintedShader, PipelineError> {
    let module = parse_and_lint_wgsl(source, limits)?;
    let contract = match blend {
        BlendMode::Additive | BlendMode::SrcOver => BindingContract::FourBindingInPlace,
        BlendMode::Replace => BindingContract::FiveBinding { has_assets: false },
    };
    check_binding_contract(
        &module,
        vertex_entry,
        fragment_entry,
        max_uniform_bytes,
        contract,
    )?;
    Ok(linted_shader_from_module(source, &module))
}

fn parse_and_lint_wgsl(source: &str, limits: &LintLimits) -> Result<Module, PipelineError> {
    // Stage A — lexical pre-pass. naga 31 lowers `while` into
    // `Statement::Loop`, so the keyword must be caught before parsing.
    if contains_bare_while(source) {
        return Err(PipelineError::ShaderRejected(Cow::Borrowed(
            "WHILE_NOT_ALLOWED: while loops are disallowed; use a constant-bounded loop",
        )));
    }

    // Stage B — parse + validate.
    let module = naga::front::wgsl::parse_str(source)
        .map_err(|e| rejected(format!("naga parse error: {e}")))?;
    let mut validator = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    );
    validator
        .validate(&module)
        .map_err(|e| rejected(format!("naga validation error: {e}")))?;

    // Array ceilings first (before the binding contract, so a runtime-sized
    // storage array reports UNIFORM_BOUND rather than a binding violation),
    // then loop bounds across every function.
    check_arrays(&module, limits)?;
    for entry in &module.entry_points {
        check_function(&module, &entry.function, limits)?;
    }
    for (_, function) in module.functions.iter() {
        check_function(&module, function, limits)?;
    }
    Ok(module)
}

fn linted_shader_from_module(source: &str, module: &Module) -> LintedShader {
    LintedShader {
        source: source.to_owned(),
        entry_points: module
            .entry_points
            .iter()
            .map(|entry| LintedEntryPoint {
                name: entry.name.clone(),
                stage: entry.stage,
            })
            .collect(),
    }
}

fn rejected(msg: String) -> PipelineError {
    PipelineError::ShaderRejected(Cow::Owned(msg))
}

// ---------------------------------------------------------------------------
// Stage A — comment/string-aware lexical pre-pass
// ---------------------------------------------------------------------------

/// Scans for a standalone `while` identifier token, skipping `//` line
/// comments, nested `/* */` block comments, and string/char literals — so
/// `while` inside prose is fine but a real loop is rejected before naga can
/// lower it away (spec.md §5.3 Stage A).
fn contains_bare_while(source: &str) -> bool {
    let bytes = source.as_bytes();
    let mut i = 0;
    let mut block_depth = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if block_depth > 0 {
            match (b, bytes.get(i + 1)) {
                (b'*', Some(b'/')) => {
                    block_depth -= 1;
                    i += 2;
                }
                (b'/', Some(b'*')) => {
                    block_depth += 1;
                    i += 2;
                }
                _ => i += 1,
            }
            continue;
        }
        match (b, bytes.get(i + 1)) {
            (b'/', Some(b'/')) => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            (b'/', Some(b'*')) => {
                block_depth = 1;
                i += 2;
            }
            (b'"', _) => i = skip_string(bytes, i + 1),
            (b'\'', _) => i = skip_char(bytes, i + 1),
            _ if is_ident_start(b) => {
                let start = i;
                while i < bytes.len() && is_ident_continue(bytes[i]) {
                    i += 1;
                }
                if &source[start..i] == "while" {
                    return true;
                }
            }
            _ => i += 1,
        }
    }
    false
}

/// Skips a `"..."` string body starting after the opening quote.
fn skip_string(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'"' => return i + 1,
            _ => i += 1,
        }
    }
    i
}

/// Skips a `'...'` char literal body starting after the opening quote.
fn skip_char(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'\'' => return i + 1,
            _ => i += 1,
        }
    }
    i
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_ident_continue(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

// ---------------------------------------------------------------------------
// Stage B — array ceilings
// ---------------------------------------------------------------------------

/// Rejects runtime-/override-sized arrays (`UNIFORM_BOUND`) and constant
/// arrays longer than `limits.max_array_len` (`ARRAY_OVER_LIMIT`) in every
/// `TypeInner::Array` of the module (spec.md §5.3).
fn check_arrays(module: &Module, limits: &LintLimits) -> Result<(), PipelineError> {
    for (_, ty) in module.types.iter() {
        let TypeInner::Array { size, .. } = ty.inner else {
            continue;
        };
        match size {
            ArraySize::Constant(len)
                if usize::try_from(len.get()).unwrap_or(usize::MAX) <= limits.max_array_len => {}
            ArraySize::Constant(len) => {
                return Err(rejected(format!(
                    "ARRAY_OVER_LIMIT: array length {} exceeds max_array_len {}",
                    len.get(),
                    limits.max_array_len
                )));
            }
            ArraySize::Dynamic | ArraySize::Pending(_) => {
                return Err(rejected(
                    "UNIFORM_BOUND: runtime-sized or override-sized arrays are disallowed in plugin shaders"
                        .to_owned(),
                ));
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Stage B — recursive loop walk
// ---------------------------------------------------------------------------

fn check_function(
    module: &Module,
    function: &Function,
    limits: &LintLimits,
) -> Result<(), PipelineError> {
    check_block(module, function, &function.body, limits, &mut Vec::new())
}

/// Recursively walks every statement, enforcing the bounded-loop contract on
/// each `Statement::Loop` — including nested loops, each of which must
/// individually satisfy the bound (spec.md §5.3). `stores` tracks the most
/// recent `Store` to each scalar local in statement order: naga lowers a
/// nested `for (var i = C; ...)` counter's initialization as a `Store`
/// statement *before* the loop (its `LocalVariable::init` stays `None`), so
/// the walk must remember those to prove the counter constant.
fn check_block(
    module: &Module,
    function: &Function,
    block: &Block,
    limits: &LintLimits,
    stores: &mut Vec<(Handle<LocalVariable>, Handle<Expression>)>,
) -> Result<(), PipelineError> {
    for stmt in block.iter() {
        match stmt {
            Statement::Loop {
                body,
                continuing,
                break_if,
            } => {
                check_loop(
                    module, function, body, continuing, *break_if, limits, stores,
                )?;
                // Snapshot the store table before descending: stores inside
                // this loop must not leak into sibling statements or the
                // enclosing block's later loops.
                let mut body_stores = stores.clone();
                check_block(module, function, body, limits, &mut body_stores)?;
                let mut continuing_stores = stores.clone();
                check_block(module, function, continuing, limits, &mut continuing_stores)?;
            }
            Statement::Store { pointer, value } => {
                if let Some(local) = local_counter(module, function, *pointer) {
                    match stores.iter_mut().find(|(l, _)| *l == local) {
                        Some(slot) => slot.1 = *value,
                        None => stores.push((local, *value)),
                    }
                }
            }
            Statement::Block(inner) => check_block(module, function, inner, limits, stores)?,
            // Branch-local stores are per-path: clone the store table per
            // branch/case and discard the child's mutations, so a store inside
            // one branch never leaks into the sibling path (a counter only
            // initialized in one branch is not a proven constant init).
            Statement::If { accept, reject, .. } => {
                let mut accept_stores = stores.clone();
                check_block(module, function, accept, limits, &mut accept_stores)?;
                let mut reject_stores = stores.clone();
                check_block(module, function, reject, limits, &mut reject_stores)?;
            }
            Statement::Switch { cases, .. } => {
                for case in cases {
                    let mut case_stores = stores.clone();
                    check_block(module, function, &case.body, limits, &mut case_stores)?;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// A bounded-loop guard: the counter local compared against a bound
/// expression. `inclusive` marks a trip count of `bound - init + 1` (`<=`
/// continue-while or `>` break-when) versus `bound - init` (`<` continue-while
/// or `>=` break-when). `shape` records when the guard is evaluated relative
/// to the counter step.
struct LoopGuard {
    counter: Handle<LocalVariable>,
    bound: Handle<Expression>,
    inclusive: bool,
    shape: LoopGuardShape,
}

/// When a loop guard is evaluated relative to the counter step — this decides
/// whether a zero trip estimate still executes the increment.
#[derive(Clone, Copy)]
enum LoopGuardShape {
    /// Guard `If` at the top of the loop body (`for`/`while` shape): the guard
    /// runs before the first iteration, so a loop whose trip estimate is 0
    /// never executes the counter step.
    Top,
    /// `break if` in `continuing` that fires when the ascending counter
    /// *reaches* the bound (`i >= B` / `i > B`, or the swapped `B < i` /
    /// `B <= i`).
    BreakIfReach,
    /// `break if` in `continuing` that fires when the counter is *below* the
    /// bound (`i < B` / `i <= B`, or the swapped `B > i` / `B >= i`). An
    /// ascending counter can only fire this before it wraps if the first
    /// post-step value is already below the bound.
    BreakIfBelow,
}

/// Enforces the bounded-loop contract on one `Statement::Loop` (spec.md §5.3):
/// a constant-initialized `i32`/`u32` counter, a constant-bounded guard at the
/// loop top or a `break if`, a single literal `+ 1` step that executes
/// unconditionally, and a trip count within `limits.max_loop_trip_bound` whose
/// counter arithmetic never wraps the counter type. A `break if` guard is
/// evaluated only after the first `continuing` step, so its first increment
/// must be representable even when the estimated trip is 0.
fn check_loop(
    module: &Module,
    function: &Function,
    body: &Block,
    continuing: &Block,
    break_if: Option<Handle<Expression>>,
    limits: &LintLimits,
    prior_stores: &[(Handle<LocalVariable>, Handle<Expression>)],
) -> Result<(), PipelineError> {
    // 1. Guard: loop-top `If` (for-shape or loop-break shape), else `break if`.
    let guard = top_of_body_guard(module, function, body)
        .or_else(|| break_if.and_then(|expr| classify_break_if_guard(module, function, expr)));
    let Some(guard) = guard else {
        return Err(rejected(
            "LOOP_UNBOUNDED: loop needs a constant-bounded guard at the top (for-loop) or a `break if` with a constant bound"
                .to_owned(),
        ));
    };

    // 2. The counter must be initialized to a constant before the loop. Two
    //    naga shapes: `LocalVariable::init` (top-level `var i = C` and
    //    top-level `for` init) or a `Store` statement preceding the loop in
    //    the enclosing block (nested `for (var i = C; ...)`).
    let init = function.local_variables[guard.counter]
        .init
        .or_else(|| {
            prior_stores
                .iter()
                .rev()
                .find(|(local, _)| *local == guard.counter)
                .map(|(_, value)| *value)
        })
        .and_then(|handle| resolve_const_i64(module, ExprSrc::Func(&function.expressions), handle))
        .ok_or_else(|| {
            rejected(
                "LOOP_UNBOUNDED: loop counter must be initialized to a constant before the loop"
                    .to_owned(),
            )
        })?;

    // 3. The bound must be a compile-time constant. A uniform/storage/function
    //    reference is UNIFORM_BOUND; any other non-constant bound is unbounded.
    let bound = match resolve_const_i64(module, ExprSrc::Func(&function.expressions), guard.bound) {
        Some(value) => value,
        None if references_runtime(module, function, guard.bound, 64) => {
            return Err(rejected(
                    "UNIFORM_BOUND: loop bound must be a module constant, not a uniform/storage/function value"
                        .to_owned(),
                ));
        }
        None => {
            return Err(rejected(
                "LOOP_UNBOUNDED: loop bound is not a compile-time constant".to_owned(),
            ));
        }
    };

    // 4. Trip count within the limit — and the counter arithmetic must not
    //    wrap. WGSL scalar `+ 1` wraps at the counter type's maximum, so a
    //    guard value past that maximum is unreachable: a u32 counter
    //    initialized at `u32::MAX` with `<= u32::MAX` computes a trip of 1
    //    but the first increment wraps to 0 and the loop spins forever.
    let trip = bound
        .saturating_sub(init)
        .saturating_add(i64::from(guard.inclusive))
        .max(0);
    if u64::try_from(trip).unwrap_or(u64::MAX) > limits.max_loop_trip_bound as u64 {
        return Err(rejected(format!(
            "LOOP_UNBOUNDED: loop trip bound {trip} exceeds max_loop_trip_bound {}",
            limits.max_loop_trip_bound
        )));
    }
    // The range checks run for every trip estimate, including 0: a `break if`
    // loop evaluates its guard only after the first `continuing` step, so a
    // zero trip estimate does not prove the increment never executes.
    let (min, max) = counter_range(module, function, guard.counter).ok_or_else(|| {
        rejected("LOOP_UNBOUNDED: loop counter type is not an i32/u32 scalar".to_owned())
    })?;
    if init < min || init > max {
        return Err(rejected(
            "LOOP_UNBOUNDED: loop counter initial value overflows the counter type".to_owned(),
        ));
    }
    // The counter takes values `init..=guard_end`, where `guard_end` is
    // the last value it can hold before the guard fires: `bound + 1` for
    // an inclusive guard (`<=` / `>`), `bound` otherwise.
    let guard_end = bound
        .checked_add(i64::from(guard.inclusive))
        .ok_or_else(|| {
            rejected("LOOP_UNBOUNDED: loop guard value overflows the counter arithmetic".to_owned())
        })?;
    if guard_end > max {
        return Err(rejected(format!(
            "LOOP_UNBOUNDED: loop counter arithmetic overflows the counter type (trip {trip} wraps past the counter maximum)"
        )));
    }
    // `break if` shape: the body and the counter step run before the guard is
    // evaluated for the first time, so boundedness needs the step to be
    // representable out of `init` and the guard to fire on the unwrapped
    // ascending path — a zero trip estimate proves nothing here.
    match guard.shape {
        LoopGuardShape::Top => {}
        LoopGuardShape::BreakIfReach => {
            // The first step out of `max` wraps before the guard can fire.
            if init >= max {
                return Err(rejected(
                    "LOOP_UNBOUNDED: loop counter increment wraps before the break-if guard can fire"
                        .to_owned(),
                ));
            }
        }
        LoopGuardShape::BreakIfBelow => {
            // An ascending counter fires this guard only if the first
            // post-step value is already below the fire point; otherwise the
            // counter wraps at the type maximum before the guard can fire.
            if init + 1 >= guard_end {
                return Err(rejected(
                    "LOOP_UNBOUNDED: loop counter increment wraps before the break-if guard can fire"
                        .to_owned(),
                ));
            }
        }
    }

    // 5. Exactly one counter mutation per iteration, and it is `counter += 1`.
    check_counter_step(function, body, continuing, guard.counter)
}

/// Inclusive `(min, max)` of the 4-byte scalar counter type as `i64` values:
/// the `i32` range for a signed counter, `0..=u32::MAX` for an unsigned one.
/// `None` for any other type (unreachable for a validated guard —
/// [`local_counter`] only yields width-4 `Sint`/`Uint` locals).
fn counter_range(
    module: &Module,
    function: &Function,
    counter: Handle<LocalVariable>,
) -> Option<(i64, i64)> {
    match module.types[function.local_variables[counter].ty].inner {
        TypeInner::Scalar(s) => match s.kind {
            ScalarKind::Sint if s.width == 4 => Some((i64::from(i32::MIN), i64::from(i32::MAX))),
            ScalarKind::Uint if s.width == 4 => Some((0, i64::from(u32::MAX))),
            _ => None,
        },
        _ => None,
    }
}

/// The loop-top guard `If`, if the first meaningful (non-`Emit`) statement of
/// the body is one. naga 31 lowers `for (var i = C; i <op> B; ...)` with
/// `Break` in `reject`; `loop { if (...) { break; } }` keeps `Break` in
/// `accept`.
fn top_of_body_guard(module: &Module, function: &Function, body: &Block) -> Option<LoopGuard> {
    for stmt in body.iter() {
        return match stmt {
            Statement::Emit(_) => continue,
            Statement::If {
                condition,
                accept,
                reject,
                ..
            } => classify_reject_guard(module, function, *condition, accept, reject)
                .or_else(|| classify_accept_guard(module, function, *condition, accept, reject)),
            _ => None,
        };
    }
    None
}

/// `for`/`while` shape: `Break` in `reject`, condition `counter < bound` or
/// `counter <= bound`.
fn classify_reject_guard(
    module: &Module,
    function: &Function,
    condition: Handle<Expression>,
    accept: &Block,
    reject: &Block,
) -> Option<LoopGuard> {
    let breaks_reject = reject.iter().any(|s| matches!(s, Statement::Break));
    let breaks_accept = accept.iter().any(|s| matches!(s, Statement::Break));
    if !breaks_reject || breaks_accept {
        return None;
    }
    let (op, left, right) = comparison(function, condition)?;
    let inclusive = match op {
        BinaryOperator::Less => false,
        BinaryOperator::LessEqual => true,
        _ => return None,
    };
    split_guard(module, function, op, left, right, inclusive, false)
}

/// `loop { if (counter >= bound) { break; } }` shape: `Break` in `accept`,
/// condition `counter >= bound` or `counter > bound`.
fn classify_accept_guard(
    module: &Module,
    function: &Function,
    condition: Handle<Expression>,
    accept: &Block,
    reject: &Block,
) -> Option<LoopGuard> {
    let breaks_accept = accept.iter().any(|s| matches!(s, Statement::Break));
    let breaks_reject = reject.iter().any(|s| matches!(s, Statement::Break));
    if !breaks_accept || breaks_reject {
        return None;
    }
    let (op, left, right) = comparison(function, condition)?;
    let inclusive = match op {
        BinaryOperator::GreaterEqual => false,
        BinaryOperator::Greater => true,
        _ => return None,
    };
    split_guard(module, function, op, left, right, inclusive, false)
}

/// `break if (counter <op> bound)` at the end of a `continuing` block.
fn classify_break_if_guard(
    module: &Module,
    function: &Function,
    condition: Handle<Expression>,
) -> Option<LoopGuard> {
    let (op, left, right) = comparison(function, condition)?;
    let inclusive = match op {
        BinaryOperator::Less => false,
        BinaryOperator::LessEqual => true,
        BinaryOperator::GreaterEqual => false,
        BinaryOperator::Greater => true,
        _ => return None,
    };
    split_guard(module, function, op, left, right, inclusive, true)
}

/// One side of the comparison must be the `i32`/`u32` counter local; the
/// other side is the bound expression. A guard written with the counter on
/// the right (`8 >= i`) compares in the opposite direction, so its
/// `inclusive` flag flips; for a `break if`, the shape follows the operator
/// and the counter's side.
fn split_guard(
    module: &Module,
    function: &Function,
    op: BinaryOperator,
    left: Handle<Expression>,
    right: Handle<Expression>,
    inclusive: bool,
    from_break_if: bool,
) -> Option<LoopGuard> {
    let (counter, bound, counter_left) = match (
        local_counter(module, function, left),
        local_counter(module, function, right),
    ) {
        (Some(counter), None) => (counter, right, true),
        (None, Some(counter)) => (counter, left, false),
        _ => return None,
    };
    let inclusive = if counter_left { inclusive } else { !inclusive };
    let shape = if !from_break_if {
        LoopGuardShape::Top
    } else if matches!(
        (op, counter_left),
        (BinaryOperator::Less, true)
            | (BinaryOperator::LessEqual, true)
            | (BinaryOperator::Greater, false)
            | (BinaryOperator::GreaterEqual, false)
    ) {
        LoopGuardShape::BreakIfBelow
    } else {
        LoopGuardShape::BreakIfReach
    };
    Some(LoopGuard {
        counter,
        bound,
        inclusive,
        shape,
    })
}

fn comparison(
    function: &Function,
    handle: Handle<Expression>,
) -> Option<(BinaryOperator, Handle<Expression>, Handle<Expression>)> {
    match function.expressions[handle] {
        Expression::Binary {
            op, left, right, ..
        } => Some((op, left, right)),
        _ => None,
    }
}

/// If `handle` is a load of (or a pointer to) a scalar `i32`/`u32` local
/// variable, returns that variable — the loop-counter candidate.
fn local_counter(
    module: &Module,
    function: &Function,
    handle: Handle<Expression>,
) -> Option<Handle<LocalVariable>> {
    let local = match function.expressions[handle] {
        Expression::Load { pointer } => match function.expressions[pointer] {
            Expression::LocalVariable(h) => h,
            _ => return None,
        },
        Expression::LocalVariable(h) => h,
        _ => return None,
    };
    match module.types[function.local_variables[local].ty].inner {
        TypeInner::Scalar(s)
            if matches!(s.kind, ScalarKind::Sint | ScalarKind::Uint) && s.width == 4 =>
        {
            Some(local)
        }
        _ => None,
    }
}

/// Verifies the counter step: exactly one store to the counter on the
/// unconditional path of `body` and `continuing` — descending only through
/// unconditional `Block` grouping (naga wraps a `for` body's statements in
/// one) — and that store must be a literal `+ 1` (`counter = counter + 1`).
/// A store nested in an `If`, `Switch`, or a nested `Loop` executes
/// conditionally or a variable number of times per iteration, so it cannot
/// prove the increment happens every iteration; any such store rejects the
/// loop. Any other mutation — backwards, duplicated, or from a runtime value
/// — likewise leaves the bound unproven (spec.md §5.3).
fn check_counter_step(
    function: &Function,
    body: &Block,
    continuing: &Block,
    counter: Handle<LocalVariable>,
) -> Result<(), PipelineError> {
    let mut stores = Vec::new();
    let mut ambiguous = Vec::new();
    collect_counter_stores(function, body, counter, &mut stores, &mut ambiguous);
    collect_counter_stores(function, continuing, counter, &mut stores, &mut ambiguous);

    if !ambiguous.is_empty() || stores.len() != 1 {
        let detail = match (stores.is_empty(), ambiguous.is_empty()) {
            (true, true) => "loop counter is never incremented",
            (false, true) => "loop counter is mutated more than once per iteration",
            (_, false) => "loop counter step must execute unconditionally every iteration",
        };
        return Err(rejected(format!("LOOP_UNBOUNDED: {detail}")));
    }

    match function.expressions[stores[0]] {
        Expression::Binary {
            op: BinaryOperator::Add,
            left,
            right,
            ..
        } => {
            let left_is_counter = is_counter_load(function, left, counter);
            let right_is_counter = is_counter_load(function, right, counter);
            let is_one = |handle: Handle<Expression>| {
                matches!(
                    function.expressions[handle],
                    Expression::Literal(
                        Literal::U32(1) | Literal::I32(1) | Literal::AbstractInt(1)
                    )
                )
            };
            if (left_is_counter && is_one(right)) || (right_is_counter && is_one(left)) {
                Ok(())
            } else {
                Err(rejected(
                    "LOOP_UNBOUNDED: loop counter step must be a literal + 1".to_owned(),
                ))
            }
        }
        _ => Err(rejected(
            "LOOP_UNBOUNDED: loop counter step must be a literal + 1".to_owned(),
        )),
    }
}

/// Collects stores to `counter`: `unconditional` receives stores on the
/// loop's straight-line path (through unconditional `Block` grouping only);
/// `ambiguous` receives stores nested under `If` / `Switch` / a nested `Loop`,
/// where execution is conditional or the count per iteration is variable.
fn collect_counter_stores(
    function: &Function,
    block: &Block,
    counter: Handle<LocalVariable>,
    unconditional: &mut Vec<Handle<Expression>>,
    ambiguous: &mut Vec<Handle<Expression>>,
) {
    collect_counter_stores_in(function, block, counter, unconditional, ambiguous, false);
}

fn collect_counter_stores_in(
    function: &Function,
    block: &Block,
    counter: Handle<LocalVariable>,
    unconditional: &mut Vec<Handle<Expression>>,
    ambiguous: &mut Vec<Handle<Expression>>,
    conditional: bool,
) {
    for stmt in block.iter() {
        match stmt {
            Statement::Store { pointer, value } => {
                if points_at_local(function, *pointer, counter) {
                    if conditional {
                        ambiguous.push(*value);
                    } else {
                        unconditional.push(*value);
                    }
                }
            }
            // A nested block is unconditional grouping (naga wraps a `for`
            // body's statements in one); `If` / `Switch` / nested `Loop` make
            // any store inside them conditional or variable-count per
            // iteration, so those recursions flag `conditional`.
            Statement::Block(inner) => collect_counter_stores_in(
                function,
                inner,
                counter,
                unconditional,
                ambiguous,
                conditional,
            ),
            Statement::If { accept, reject, .. } => {
                collect_counter_stores_in(
                    function,
                    accept,
                    counter,
                    unconditional,
                    ambiguous,
                    true,
                );
                collect_counter_stores_in(
                    function,
                    reject,
                    counter,
                    unconditional,
                    ambiguous,
                    true,
                );
            }
            Statement::Loop {
                body, continuing, ..
            } => {
                collect_counter_stores_in(function, body, counter, unconditional, ambiguous, true);
                collect_counter_stores_in(
                    function,
                    continuing,
                    counter,
                    unconditional,
                    ambiguous,
                    true,
                );
            }
            Statement::Switch { cases, .. } => {
                for case in cases {
                    collect_counter_stores_in(
                        function,
                        &case.body,
                        counter,
                        unconditional,
                        ambiguous,
                        true,
                    );
                }
            }
            _ => {}
        }
    }
}

fn points_at_local(
    function: &Function,
    pointer: Handle<Expression>,
    counter: Handle<LocalVariable>,
) -> bool {
    match function.expressions[pointer] {
        Expression::LocalVariable(h) => h == counter,
        Expression::AccessIndex { base, .. } => {
            matches!(function.expressions[base], Expression::LocalVariable(h) if h == counter)
        }
        _ => false,
    }
}

fn is_counter_load(
    function: &Function,
    handle: Handle<Expression>,
    counter: Handle<LocalVariable>,
) -> bool {
    match function.expressions[handle] {
        Expression::Load { pointer } => points_at_local(function, pointer, counter),
        Expression::LocalVariable(h) => h == counter,
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// Stage B — constant folding & runtime references
// ---------------------------------------------------------------------------

/// Which expression arena a handle belongs to. Handles are per-arena indices,
/// so callers must pick the right one: function-body expressions vs
/// module-level constant expressions.
#[derive(Clone, Copy)]
enum ExprSrc<'a> {
    Func(&'a naga::Arena<Expression>),
    Global(&'a naga::Arena<Expression>),
}

impl ExprSrc<'_> {
    fn get(&self, handle: Handle<Expression>) -> Option<&Expression> {
        match self {
            Self::Func(arena) => arena.try_get(handle).ok(),
            Self::Global(arena) => arena.try_get(handle).ok(),
        }
    }
}

/// Folds an expression to a constant integer, following module constants and
/// constant arithmetic (`MAX_STEPS`, `MAX_STEPS + 1`, ...). `None` when the
/// expression is not compile-time constant.
fn resolve_const_i64(module: &Module, src: ExprSrc<'_>, handle: Handle<Expression>) -> Option<i64> {
    match src.get(handle)? {
        Expression::Literal(lit) => literal_i64(*lit),
        Expression::Constant(ch) => {
            let init = module.constants[*ch].init;
            resolve_const_i64(module, ExprSrc::Global(&module.global_expressions), init)
        }
        Expression::Binary {
            op, left, right, ..
        } => {
            let lhs = resolve_const_i64(module, src, *left)?;
            let rhs = resolve_const_i64(module, src, *right)?;
            match op {
                BinaryOperator::Add => lhs.checked_add(rhs),
                BinaryOperator::Subtract => lhs.checked_sub(rhs),
                BinaryOperator::Multiply => lhs.checked_mul(rhs),
                _ => None,
            }
        }
        _ => None,
    }
}

fn literal_i64(lit: Literal) -> Option<i64> {
    match lit {
        Literal::U16(v) => Some(i64::from(v)),
        Literal::I16(v) => Some(i64::from(v)),
        Literal::U32(v) => Some(i64::from(v)),
        Literal::I32(v) => Some(i64::from(v)),
        Literal::U64(v) => i64::try_from(v).ok(),
        Literal::I64(v) => Some(v),
        Literal::AbstractInt(v) => Some(v),
        Literal::AbstractFloat(_)
        | Literal::Bool(_)
        | Literal::F16(_)
        | Literal::F32(_)
        | Literal::F64(_) => None,
    }
}

/// True when the expression reads a runtime-addressable source: a `Uniform`
/// or `Storage` global, an override, or a function argument (spec.md §5.3 —
/// loop bounds must be module constants). Module constants fold to `false`.
fn references_runtime(
    module: &Module,
    function: &Function,
    handle: Handle<Expression>,
    budget: u8,
) -> bool {
    if budget == 0 {
        return true;
    }
    match function.expressions[handle] {
        Expression::Literal(_)
        | Expression::ZeroValue(_)
        | Expression::Constant(_)
        | Expression::LocalVariable(_) => false,
        Expression::FunctionArgument(_) | Expression::Override(_) => true,
        Expression::GlobalVariable(gh) => matches!(
            module.global_variables[gh].space,
            AddressSpace::Uniform | AddressSpace::Storage { .. }
        ),
        Expression::Load { pointer } => references_runtime(module, function, pointer, budget - 1),
        Expression::Access { base, index } => {
            references_runtime(module, function, base, budget - 1)
                || references_runtime(module, function, index, budget - 1)
        }
        Expression::AccessIndex { base, .. } => {
            references_runtime(module, function, base, budget - 1)
        }
        Expression::Binary { left, right, .. } => {
            references_runtime(module, function, left, budget - 1)
                || references_runtime(module, function, right, budget - 1)
        }
        Expression::As { expr, .. } | Expression::Unary { expr, .. } => {
            references_runtime(module, function, expr, budget - 1)
        }
        Expression::Splat { value, .. } => references_runtime(module, function, value, budget - 1),
        Expression::Swizzle { vector, .. } => {
            references_runtime(module, function, vector, budget - 1)
        }
        Expression::Compose { ref components, .. } => components
            .iter()
            .any(|c| references_runtime(module, function, *c, budget - 1)),
        _ => true,
    }
}

// ---------------------------------------------------------------------------
// Stage C — Tier-1 filter binding & entry-point contract
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum BindingContract {
    FiveBinding { has_assets: bool },
    FourBindingInPlace,
}

/// Enforces the binding and entry-point contract on a validated module
/// (spec.md §5.3, M6 spec §6.4, M7 spec §6.3B).
fn check_binding_contract(
    module: &Module,
    vertex_entry: &str,
    fragment_entry: &str,
    max_uniform_bytes: usize,
    contract: BindingContract,
) -> Result<(), PipelineError> {
    let (has_assets, tex_range, sampler_binding) = match contract {
        BindingContract::FiveBinding { has_assets } => (has_assets, 1..=3, 4),
        BindingContract::FourBindingInPlace => (false, 1..=2, 3),
    };
    let tex_min = *tex_range.start();
    let tex_max = *tex_range.end();
    // Entry points: exact name + stage match.
    if !module
        .entry_points
        .iter()
        .any(|entry| entry.name == vertex_entry && entry.stage == naga::ShaderStage::Vertex)
    {
        return Err(rejected(format!(
            "ENTRY_POINT_MISSING: no vertex entry point named \"{vertex_entry}\""
        )));
    }
    if !module
        .entry_points
        .iter()
        .any(|entry| entry.name == fragment_entry && entry.stage == naga::ShaderStage::Fragment)
    {
        return Err(rejected(format!(
            "ENTRY_POINT_MISSING: no fragment entry point named \"{fragment_entry}\""
        )));
    }

    let mut uniform_seen = false;
    for (_, global) in module.global_variables.iter() {
        // Storage buffers and storage textures are never allowed in Tier-1.
        if matches!(global.space, AddressSpace::Storage { .. }) {
            return Err(rejected(
                "STORAGE_FORBIDDEN: storage buffers are disallowed in Tier-1 filter shaders"
                    .to_owned(),
            ));
        }
        if matches!(
            module.types[global.ty].inner,
            TypeInner::Image {
                class: ImageClass::Storage { .. },
                ..
            }
        ) {
            return Err(rejected(
                "STORAGE_FORBIDDEN: storage textures are disallowed in Tier-1 filter shaders"
                    .to_owned(),
            ));
        }

        let Some(binding) = global.binding else {
            // Unbound module-scope resource: uniforms/storage require bindings;
            // anything else bound-optional is not a resource binding.
            if matches!(global.space, AddressSpace::Uniform) {
                return Err(rejected(
                    "UNEXPECTED_BINDING: uniform global must carry @group(0) @binding(0)"
                        .to_owned(),
                ));
            }
            continue;
        };
        if binding.group == 1 && has_assets {
            match (
                global.space,
                binding.binding,
                &module.types[global.ty].inner,
            ) {
                (
                    AddressSpace::Handle,
                    0,
                    TypeInner::Image {
                        dim: ImageDimension::D2,
                        arrayed: true,
                        class:
                            ImageClass::Sampled {
                                kind: ScalarKind::Float,
                                multi: false,
                            },
                    },
                ) => continue,
                (AddressSpace::Handle, 1, TypeInner::Sampler { comparison: false }) => continue,
                (AddressSpace::Handle, 1, TypeInner::Sampler { comparison: true }) => {
                    return Err(rejected(
                        "COMPARISON_SAMPLER_FORBIDDEN: sampler_comparison fails against SamplerBindingType::Filtering"
                            .to_owned(),
                    ));
                }
                _ => {
                    return Err(rejected(format!(
                        "UNEXPECTED_BINDING: @group(1) @binding({}) is not permitted; asset-backed Tier-1 filters allow only @binding(0) texture_2d_array<f32> and @binding(1) sampler",
                        binding.binding
                    )));
                }
            }
        }
        if binding.group != 0 {
            return Err(rejected(format!(
                "BINDING_OUTSIDE_GROUP_0: resource bound to group {} (Tier-1 allows @group(0) only)",
                binding.group
            )));
        }

        match global.space {
            AddressSpace::Uniform => {
                if uniform_seen || binding.binding != 0 {
                    return Err(rejected(format!(
                        "UNEXPECTED_BINDING: uniform bound to @group(0) @binding({}); exactly one uniform at binding 0 is allowed",
                        binding.binding
                    )));
                }
                uniform_seen = true;
                let span = u64::from(module.types[global.ty].inner.size(module.to_ctx()));
                if span > MAX_UNIFORM_BYTES as u64 || span > max_uniform_bytes as u64 {
                    return Err(rejected(format!(
                        "UNIFORM_SPAN_OVER_LIMIT: uniform byte span {span} exceeds max {} (host ceiling {MAX_UNIFORM_BYTES})",
                        max_uniform_bytes.min(MAX_UNIFORM_BYTES)
                    )));
                }
            }
            AddressSpace::Handle => match module.types[global.ty].inner {
                TypeInner::Image {
                    dim,
                    arrayed,
                    class,
                } => {
                    let is_texture_2d_f32 = dim == ImageDimension::D2
                        && !arrayed
                        && matches!(
                            class,
                            ImageClass::Sampled {
                                kind: ScalarKind::Float,
                                multi: false
                            }
                        );
                    if !is_texture_2d_f32 || !tex_range.contains(&binding.binding) {
                        return Err(rejected(format!(
                            "UNEXPECTED_BINDING: texture bound to @group(0) @binding({}); bindings {tex_min}..={tex_max} must be texture_2d<f32>",
                            binding.binding
                        )));
                    }
                }
                TypeInner::Sampler { comparison } => {
                    if comparison {
                        return Err(rejected(
                            "COMPARISON_SAMPLER_FORBIDDEN: sampler_comparison fails against SamplerBindingType::Filtering"
                                .to_owned(),
                        ));
                    }
                    if binding.binding != sampler_binding {
                        return Err(rejected(format!(
                            "UNEXPECTED_BINDING: sampler bound to @group(0) @binding({}); the sampler must be at binding {sampler_binding}",
                            binding.binding
                        )));
                    }
                }
                _ => {
                    return Err(rejected(format!(
                        "UNEXPECTED_BINDING: resource of unsupported type bound to @group(0) @binding({})",
                        binding.binding
                    )));
                }
            },
            // Function/Private/WorkGroup/Immediate spaces carry no resource
            // bindings; nothing else to check here.
            _ => {}
        }
    }

    if !uniform_seen {
        return Err(rejected(
            "UNEXPECTED_BINDING: Tier-1 filter requires @group(0) @binding(0) uniform".to_owned(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepass_skips_comments_and_strings() {
        // `while` only inside comments/strings must not trip the pre-pass.
        assert!(!contains_bare_while("// while\nfn main() {}\n"));
        assert!(!contains_bare_while("/* while */ fn main() {}\n"));
        assert!(!contains_bare_while(
            "/* outer /* nested while */ still */ fn main() {}\n"
        ));
        assert!(!contains_bare_while("let s = \"while\";\n"));
        assert!(!contains_bare_while("let c = 'w'; // while\n"));
        // Standalone `while` in code must trip it.
        assert!(contains_bare_while("while x < 4 {\n}"));
        // Identifier prefixes/suffixes are fine.
        assert!(!contains_bare_while(
            "let whilex = 1u; let y = meanwhile();\n"
        ));
    }

    fn filter_wgsl_with_group1(group1_decls: &str, sample_expr: &str) -> String {
        format!(
            r#"
struct Tier1Params {{
    dt_sec: f32,
    time_sec: f32,
    width: f32,
    height: f32,
    opacity: f32,
    scope: u32,
    matte_threshold: f32,
    asset_slice: u32,
}}

@group(0) @binding(0) var<uniform> params: Tier1Params;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var cam_tex: texture_2d<f32>;
@group(0) @binding(3) var mask_tex: texture_2d<f32>;
@group(0) @binding(4) var linear_sampler: sampler;
{group1_decls}

@vertex
fn vs_main() -> @builtin(position) vec4f {{
    return vec4f(-1.0, -1.0, 0.0, 1.0);
}}

@fragment
fn fs_main() -> @location(0) vec4f {{
    let base = textureSample(src_tex, linear_sampler, vec2f(0.5, 0.5));
    let _c = textureSample(cam_tex, linear_sampler, vec2f(0.5, 0.5));
    let _m = textureSample(mask_tex, linear_sampler, vec2f(0.5, 0.5));
    return {sample_expr} + base * 0.0 + _c * 0.0 + _m * 0.0;
}}
"#
        )
    }

    #[test]
    fn group1_asset_bindings_accepted_only_when_has_assets_true() {
        let src = filter_wgsl_with_group1(
            "@group(1) @binding(0) var asset_tex: texture_2d_array<f32>;\n@group(1) @binding(1) var asset_sampler: sampler;",
            "textureSample(asset_tex, asset_sampler, vec2f(0.5, 0.5), i32(params.asset_slice))",
        );
        validate_tier1_filter_wgsl_with_assets(
            &src,
            "vs_main",
            "fs_main",
            32,
            &LintLimits::default(),
            true,
        )
        .expect("asset-backed filter must allow @group(1) texture_2d_array<f32> + sampler");

        let err =
            validate_tier1_filter_wgsl(&src, "vs_main", "fs_main", 32, &LintLimits::default())
                .unwrap_err();
        assert!(
            err.to_string().contains("BINDING_OUTSIDE_GROUP_0"),
            "non-asset filter must reject @group(1): {err}"
        );
    }

    #[test]
    fn group1_optional_bindings_allow_only_texture_or_none() {
        let tex_only = filter_wgsl_with_group1(
            "@group(1) @binding(0) var asset_tex: texture_2d_array<f32>;",
            "textureSample(asset_tex, linear_sampler, vec2f(0.5, 0.5), i32(params.asset_slice))",
        );
        validate_tier1_filter_wgsl_with_assets(
            &tex_only,
            "vs_main",
            "fs_main",
            32,
            &LintLimits::default(),
            true,
        )
        .expect("optional @group(1) @binding(0) without @binding(1) must pass");

        let group0_only = filter_wgsl_with_group1("", "vec4f(params.opacity)");
        validate_tier1_filter_wgsl_with_assets(
            &group0_only,
            "vs_main",
            "fs_main",
            32,
            &LintLimits::default(),
            true,
        )
        .expect("@group(0) only must pass even when has_assets=true");
    }

    #[test]
    fn group1_rejects_wrong_types_bindings_and_higher_groups() {
        let wrong_tex = filter_wgsl_with_group1(
            "@group(1) @binding(0) var asset_tex: texture_2d<f32>;",
            "textureSample(asset_tex, linear_sampler, vec2f(0.5, 0.5))",
        );
        let err = validate_tier1_filter_wgsl_with_assets(
            &wrong_tex,
            "vs_main",
            "fs_main",
            32,
            &LintLimits::default(),
            true,
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("UNEXPECTED_BINDING"),
            "texture_2d at @group(1) @binding(0) must reject: {err}"
        );

        let wrong_uint_array = filter_wgsl_with_group1(
            "@group(1) @binding(0) var asset_tex: texture_2d_array<u32>;",
            "vec4f(vec4u(textureLoad(asset_tex, vec2i(0, 0), 0, 0)))",
        );
        let err = validate_tier1_filter_wgsl_with_assets(
            &wrong_uint_array,
            "vs_main",
            "fs_main",
            32,
            &LintLimits::default(),
            true,
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("UNEXPECTED_BINDING"),
            "texture_2d_array<u32> at @group(1) @binding(0) must reject: {err}"
        );

        let wrong_slot = filter_wgsl_with_group1(
            "@group(1) @binding(2) var asset_tex: texture_2d_array<f32>;",
            "textureSample(asset_tex, linear_sampler, vec2f(0.5, 0.5), 0)",
        );
        let err = validate_tier1_filter_wgsl_with_assets(
            &wrong_slot,
            "vs_main",
            "fs_main",
            32,
            &LintLimits::default(),
            true,
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("UNEXPECTED_BINDING"),
            "@group(1) @binding(2) must reject: {err}"
        );

        let cmp_sampler = filter_wgsl_with_group1(
            "@group(1) @binding(1) var asset_cmp: sampler_comparison;",
            "vec4f(params.opacity)",
        );
        let err = validate_tier1_filter_wgsl_with_assets(
            &cmp_sampler,
            "vs_main",
            "fs_main",
            32,
            &LintLimits::default(),
            true,
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("COMPARISON_SAMPLER_FORBIDDEN"),
            "sampler_comparison at @group(1) @binding(1) must reject: {err}"
        );

        let group2 = filter_wgsl_with_group1(
            "@group(2) @binding(0) var asset_tex: texture_2d_array<f32>;",
            "textureSample(asset_tex, linear_sampler, vec2f(0.5, 0.5), 0)",
        );
        let err = validate_tier1_filter_wgsl_with_assets(
            &group2,
            "vs_main",
            "fs_main",
            32,
            &LintLimits::default(),
            true,
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("BINDING_OUTSIDE_GROUP_0"),
            "@group(2) must reject even when has_assets=true: {err}"
        );
    }

    #[test]
    fn tier2_interactive_accepts_valid_four_binding_additive_and_src_over() {
        let full_4 = r#"
struct Uniforms { color: vec4f }
@group(0) @binding(0) var<uniform> u: Uniforms;
@group(0) @binding(1) var cam_tex: texture_2d<f32>;
@group(0) @binding(2) var mask_tex: texture_2d<f32>;
@group(0) @binding(3) var linear_sampler: sampler;
@vertex fn vs_main() -> @builtin(position) vec4f { return vec4f(0.0); }
@fragment fn fs_main() -> @location(0) vec4f {
    let c = textureSample(cam_tex, linear_sampler, vec2f(0.5));
    let m = textureSample(mask_tex, linear_sampler, vec2f(0.5));
    return u.color + c * m;
}
"#;
        for blend in [BlendMode::Additive, BlendMode::SrcOver] {
            validate_tier2_interactive_wgsl(
                full_4,
                "vs_main",
                "fs_main",
                64,
                blend,
                &LintLimits::default(),
            )
            .unwrap_or_else(|e| panic!("4-binding {blend:?} must pass: {e}"));
        }

        // Minimal: uniform only (bindings 1..=3 are optional).
        let uniform_only = r#"
struct Uniforms { color: vec4f }
@group(0) @binding(0) var<uniform> u: Uniforms;
@vertex fn vs_main() -> @builtin(position) vec4f { return vec4f(0.0); }
@fragment fn fs_main() -> @location(0) vec4f { return u.color; }
"#;
        validate_tier2_interactive_wgsl(
            uniform_only,
            "vs_main",
            "fs_main",
            16,
            BlendMode::SrcOver,
            &LintLimits::default(),
        )
        .expect("uniform-only SrcOver must pass");
    }

    #[test]
    fn tier2_interactive_replace_accepts_five_binding_contract() {
        let src = filter_wgsl_with_group1("", "vec4f(params.opacity)");
        validate_tier2_interactive_wgsl(
            &src,
            "vs_main",
            "fs_main",
            32,
            BlendMode::Replace,
            &LintLimits::default(),
        )
        .expect("5-binding Replace must pass");
    }

    #[test]
    fn tier2_interactive_rejects_src_tex_on_four_binding_blend_modes() {
        let five_binding = filter_wgsl_with_group1("", "vec4f(params.opacity)");
        for blend in [BlendMode::Additive, BlendMode::SrcOver] {
            let err = validate_tier2_interactive_wgsl(
                &five_binding,
                "vs_main",
                "fs_main",
                32,
                blend,
                &LintLimits::default(),
            )
            .unwrap_err();
            assert!(
                err.to_string().contains("UNEXPECTED_BINDING"),
                "5-binding shader on {blend:?} must reject with UNEXPECTED_BINDING: {err}"
            );
        }
    }

    #[test]
    fn tier2_interactive_rejects_group1_loops_storage_comparison_sampler_and_oversized_uniform() {
        let group1 = filter_wgsl_with_group1(
            "@group(1) @binding(0) var asset_tex: texture_2d_array<f32>;",
            "textureSample(asset_tex, linear_sampler, vec2f(0.5), 0)",
        );
        let err = validate_tier2_interactive_wgsl(
            &group1,
            "vs_main",
            "fs_main",
            32,
            BlendMode::Replace,
            &LintLimits::default(),
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("BINDING_OUTSIDE_GROUP_0"),
            "expected BINDING_OUTSIDE_GROUP_0: {err}"
        );

        let with_while = r#"
struct Uniforms { color: vec4f }
@group(0) @binding(0) var<uniform> u: Uniforms;
@vertex fn vs_main() -> @builtin(position) vec4f { return vec4f(0.0); }
@fragment fn fs_main() -> @location(0) vec4f {
    var i = 0;
    while i < 4 { i = i + 1; }
    return u.color;
}
"#;
        let err = validate_tier2_interactive_wgsl(
            with_while,
            "vs_main",
            "fs_main",
            16,
            BlendMode::Additive,
            &LintLimits::default(),
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("WHILE_NOT_ALLOWED"),
            "expected WHILE_NOT_ALLOWED: {err}"
        );

        let unbounded_loop = r#"
struct Uniforms { count: u32, _p0: u32, _p1: u32, _p2: u32 }
@group(0) @binding(0) var<uniform> u: Uniforms;
@vertex fn vs_main() -> @builtin(position) vec4f { return vec4f(0.0); }
@fragment fn fs_main() -> @location(0) vec4f {
    var acc = 0.0;
    for (var i = 0u; i < u.count; i = i + 1u) { acc = acc + 1.0; }
    return vec4f(acc);
}
"#;
        let err = validate_tier2_interactive_wgsl(
            unbounded_loop,
            "vs_main",
            "fs_main",
            16,
            BlendMode::SrcOver,
            &LintLimits::default(),
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("UNIFORM_BOUND"),
            "expected UNIFORM_BOUND: {err}"
        );

        let storage_buf = r#"
struct Uniforms { color: vec4f }
@group(0) @binding(0) var<uniform> u: Uniforms;
@group(0) @binding(1) var<storage, read> buf: array<vec4f, 4>;
@vertex fn vs_main() -> @builtin(position) vec4f { return vec4f(0.0); }
@fragment fn fs_main() -> @location(0) vec4f { return u.color + buf[0]; }
"#;
        let err = validate_tier2_interactive_wgsl(
            storage_buf,
            "vs_main",
            "fs_main",
            16,
            BlendMode::Additive,
            &LintLimits::default(),
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("STORAGE_FORBIDDEN"),
            "expected STORAGE_FORBIDDEN: {err}"
        );

        let cmp_sampler = r#"
struct Uniforms { color: vec4f }
@group(0) @binding(0) var<uniform> u: Uniforms;
@group(0) @binding(3) var s: sampler_comparison;
@vertex fn vs_main() -> @builtin(position) vec4f { return vec4f(0.0); }
@fragment fn fs_main() -> @location(0) vec4f { return u.color; }
"#;
        let err = validate_tier2_interactive_wgsl(
            cmp_sampler,
            "vs_main",
            "fs_main",
            16,
            BlendMode::Additive,
            &LintLimits::default(),
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("COMPARISON_SAMPLER_FORBIDDEN"),
            "expected COMPARISON_SAMPLER_FORBIDDEN: {err}"
        );

        let oversized_uniform = r#"
struct Uniforms { a: vec4f, b: vec4f }
@group(0) @binding(0) var<uniform> u: Uniforms;
@vertex fn vs_main() -> @builtin(position) vec4f { return vec4f(0.0); }
@fragment fn fs_main() -> @location(0) vec4f { return u.a + u.b; }
"#;
        let err = validate_tier2_interactive_wgsl(
            oversized_uniform,
            "vs_main",
            "fs_main",
            16,
            BlendMode::Additive,
            &LintLimits::default(),
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("UNIFORM_SPAN_OVER_LIMIT"),
            "expected UNIFORM_SPAN_OVER_LIMIT: {err}"
        );
    }
}
