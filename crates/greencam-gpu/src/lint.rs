//! Load-time WGSL shader lint gate (spec §5.2, plan Task 2, AM-21).
//!
//! Every plugin WGSL passes [`validate_plugin_wgsl`] at load time — never on
//! the hot frame loop. Two-stage validation:
//!
//! 1. **Lexical pre-pass (`WHILE_NOT_ALLOWED`):** a comment/string-aware token
//!    scan rejects any standalone `while` identifier. Required because
//!    `naga::front::wgsl::parse_str` lowers WGSL `while` *and* `for` into
//!    `naga::Statement::Loop`, hiding `while` from an IR-only pass.
//! 2. **naga parse + validate + IR walk:**
//!    * `ARRAY_OVER_LIMIT` / `UNIFORM_BOUND` for oversized or runtime-sized
//!      arrays (`N <= limits.max_array_len`).
//!    * `LOOP_UNBOUNDED` / `UNIFORM_BOUND` for every `Statement::Loop`,
//!      including nested loops (each must individually satisfy the bound):
//!      a constant-initialized `i32`/`u32` counter, an unconditional
//!      constant-bounded guard at the loop top (or `break if`) with trip
//!      count `<= limits.max_loop_trip_bound`, and a literal `+ 1` step.
//!
//! Every rejection is a `PipelineError::ShaderRejected` whose message names
//! the lint ID: `WHILE_NOT_ALLOWED`, `LOOP_UNBOUNDED`, `UNIFORM_BOUND`, or
//! `ARRAY_OVER_LIMIT`.

use std::borrow::Cow;

use greencam_core::PipelineError;
use naga::{
    AddressSpace, ArraySize, BinaryOperator, Block, Expression, Function, Handle, Literal,
    LocalVariable, Module, ScalarKind, Statement, TypeInner,
};

use crate::limits::GpuLimits;

/// A verified plugin shader: the checked WGSL source plus entry-point
/// metadata, so `greencam-gpu` can call `device.create_shader_module` exactly
/// once at load time (spec §5.2).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ValidatedShader {
    source: String,
    entry_points: Vec<ValidatedEntryPoint>,
}

/// One entry point of a [`ValidatedShader`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ValidatedEntryPoint {
    /// Entry-point function name as written in the WGSL.
    pub name: String,
    /// Pipeline stage the entry point targets.
    pub stage: naga::ShaderStage,
}

impl ValidatedShader {
    /// The verified WGSL source, unchanged.
    pub fn source(&self) -> &str {
        &self.source
    }

    /// Entry points found in the module, in declaration order.
    pub fn entry_points(&self) -> &[ValidatedEntryPoint] {
        &self.entry_points
    }
}

/// Validates one plugin WGSL shader at load time (spec §5.2). On success
/// returns a [`ValidatedShader`]; every failure is a
/// `PipelineError::ShaderRejected` whose message names the lint ID.
pub fn validate_plugin_wgsl(
    source: &str,
    limits: &GpuLimits,
) -> Result<ValidatedShader, PipelineError> {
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

    // Array ceilings first, then loop bounds across every function.
    check_arrays(&module, limits)?;
    for entry in &module.entry_points {
        check_function(&module, &entry.function, limits)?;
    }
    for (_, function) in module.functions.iter() {
        check_function(&module, function, limits)?;
    }

    Ok(ValidatedShader {
        source: source.to_owned(),
        entry_points: module
            .entry_points
            .iter()
            .map(|entry| ValidatedEntryPoint {
                name: entry.name.clone(),
                stage: entry.stage,
            })
            .collect(),
    })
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
/// lower it away (spec §5.2 Stage A).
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
/// `TypeInner::Array` of the module (spec §5.2).
fn check_arrays(module: &Module, limits: &GpuLimits) -> Result<(), PipelineError> {
    for (_, ty) in module.types.iter() {
        let TypeInner::Array { size, .. } = ty.inner else {
            continue;
        };
        match size {
            ArraySize::Constant(len) if len.get() <= limits.max_array_len => {}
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
    limits: &GpuLimits,
) -> Result<(), PipelineError> {
    check_block(module, function, &function.body, limits, &mut Vec::new())
}

/// Recursively walks every statement, enforcing the bounded-loop contract on
/// each `Statement::Loop` — including nested loops, each of which must
/// individually satisfy the bound (spec §5.2). `stores` tracks the most
/// recent `Store` to each scalar local in statement order: naga lowers a
/// nested `for (var i = C; ...)` counter's initialization as a `Store`
/// statement *before* the loop (its `LocalVariable::init` stays `None`), so
/// the walk must remember those to prove the counter constant.
fn check_block(
    module: &Module,
    function: &Function,
    block: &Block,
    limits: &GpuLimits,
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
/// or `>=` break-when).
struct LoopGuard {
    counter: Handle<LocalVariable>,
    bound: Handle<Expression>,
    inclusive: bool,
}

/// Enforces the bounded-loop contract on one `Statement::Loop` (spec §5.2):
/// a constant-initialized `i32`/`u32` counter, an unconditional
/// constant-bounded guard at the loop top or a `break if`, a literal `+ 1`
/// step, and a trip count within `limits.max_loop_trip_bound`.
fn check_loop(
    module: &Module,
    function: &Function,
    body: &Block,
    continuing: &Block,
    break_if: Option<Handle<Expression>>,
    limits: &GpuLimits,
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

    // 4. Trip count within the limit.
    let trip = bound
        .saturating_sub(init)
        .saturating_add(i64::from(guard.inclusive))
        .max(0);
    if u64::try_from(trip).unwrap_or(u64::MAX) > u64::from(limits.max_loop_trip_bound) {
        return Err(rejected(format!(
            "LOOP_UNBOUNDED: loop trip bound {trip} exceeds max_loop_trip_bound {}",
            limits.max_loop_trip_bound
        )));
    }

    // 5. Exactly one counter mutation per iteration, and it is `counter += 1`.
    check_counter_step(function, body, continuing, guard.counter)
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
    split_guard(module, function, left, right, inclusive)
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
    split_guard(module, function, left, right, inclusive)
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
    split_guard(module, function, left, right, inclusive)
}

/// One side of the comparison must be the `i32`/`u32` counter local; the
/// other side is the bound expression.
fn split_guard(
    module: &Module,
    function: &Function,
    left: Handle<Expression>,
    right: Handle<Expression>,
    inclusive: bool,
) -> Option<LoopGuard> {
    match (
        local_counter(module, function, left),
        local_counter(module, function, right),
    ) {
        (Some(counter), None) => Some(LoopGuard {
            counter,
            bound: right,
            inclusive,
        }),
        (None, Some(counter)) => Some(LoopGuard {
            counter,
            bound: left,
            inclusive,
        }),
        _ => None,
    }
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

/// Verifies the counter step: exactly one store to the counter across `body`
/// and `continuing` (recursively, nested loops included), and that store must
/// be a literal `+ 1` (`counter = counter + 1`). Any other mutation —
/// backwards, duplicated, or from a runtime value — leaves the bound
/// unproven (spec §5.2).
fn check_counter_step(
    function: &Function,
    body: &Block,
    continuing: &Block,
    counter: Handle<LocalVariable>,
) -> Result<(), PipelineError> {
    let mut stores = Vec::new();
    collect_counter_stores(function, body, counter, &mut stores);
    collect_counter_stores(function, continuing, counter, &mut stores);

    if stores.len() != 1 {
        let detail = if stores.is_empty() {
            "loop counter is never incremented"
        } else {
            "loop counter is mutated more than once per iteration"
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

fn collect_counter_stores(
    function: &Function,
    block: &Block,
    counter: Handle<LocalVariable>,
    out: &mut Vec<Handle<Expression>>,
) {
    for stmt in block.iter() {
        match stmt {
            Statement::Store { pointer, value } => {
                if points_at_local(function, *pointer, counter) {
                    out.push(*value);
                }
            }
            Statement::Block(inner) => collect_counter_stores(function, inner, counter, out),
            Statement::If { accept, reject, .. } => {
                collect_counter_stores(function, accept, counter, out);
                collect_counter_stores(function, reject, counter, out);
            }
            Statement::Loop {
                body, continuing, ..
            } => {
                collect_counter_stores(function, body, counter, out);
                collect_counter_stores(function, continuing, counter, out);
            }
            Statement::Switch { cases, .. } => {
                for case in cases {
                    collect_counter_stores(function, &case.body, counter, out);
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
/// or `Storage` global, an override, or a function argument (spec §5.2 —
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
}
