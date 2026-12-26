//! Tier-2 `wasmi` guest sandbox runtime (M7 spec §6.3C).
//!
//! Enforces zero host imports, per-instance linear memory and table limits,
//! deterministic fuel budgets on `start`/`gc_init`/`gc_update`, checked guest
//! pointer arithmetic, and zero heap allocations on the steady-state `update` path.

use std::fmt;
use std::sync::{Arc, OnceLock};

use greencam_core::{
    UpdateResult, HOST_API_VERSION, MAX_UNIFORM_BYTES, UPDATE_RESULT_MAGIC,
    WASM_OUTPUT_HEADER_BYTES,
};
use sha2::{Digest, Sha256};
use wasmi::{
    Caller, Config, Engine, Error, Extern, ExternType, FuncType, Linker, Memory, Module, Store,
    StoreLimits, StoreLimitsBuilder, TrapCode, TypedFunc, ValType,
};

use crate::state::RejectionReason;

/// Maximum accepted `.wasm` binary size (4 MiB).
pub const MAX_WASM_BYTES: usize = 4 * 1024 * 1024;
/// Maximum cached compiled modules in [`WasmModuleCache`] (LRU-64).
pub const MAX_WASM_CACHE_ENTRIES: usize = 64;
/// Allowlisted optional host import module for developer diagnostics (`env::gc_log`).
pub const WASM_LOG_IMPORT_MODULE: &str = "env";
/// Allowlisted optional host import function name (`(level: i32, ptr: i32, len: i32) -> ()`).
pub const WASM_LOG_IMPORT_NAME: &str = "gc_log";
/// Maximum byte length accepted per guest log call (longer messages are truncated).
pub const MAX_WASM_LOG_BYTES: usize = 256;
/// Maximum number of guest log messages recorded per `gc_init` / `gc_update` call.
pub const MAX_WASM_LOGS_PER_CALL: u32 = 4;

const WASM_HEADER_BYTES: usize = 8;
const WASM_MAGIC: [u8; 4] = *b"\0asm";
const WASM_VERSION_1: [u8; 4] = [1, 0, 0, 0];
const WASM_PAGE_BYTES: u64 = 65_536;
const MAX_WASM_TABLES: usize = 4;
const MAX_WASM_INSTANCES: usize = 1;

static SHARED_WASM_ENGINE: OnceLock<Engine> = OnceLock::new();

/// Returns the process-wide `wasmi::Engine` configured with deterministic fuel metering.
pub fn shared_wasm_engine() -> &'static Engine {
    SHARED_WASM_ENGINE.get_or_init(|| {
        let mut config = Config::default();
        config.consume_fuel(true);
        Engine::new(&config)
    })
}

/// Validated, compiled Tier-2 Wasm module paired with its per-instance sandbox limits.
#[derive(Clone, Debug)]
pub struct CompiledWasmModule {
    module: Arc<Module>,
    fuel_budget: u64,
    linear_memory_bytes: usize,
}

impl CompiledWasmModule {
    /// Returns the compiled `wasmi::Module`.
    pub fn module(&self) -> &Module {
        &self.module
    }

    /// Returns the per-call fuel budget assigned to instances of this module.
    pub fn fuel_budget(&self) -> u64 {
        self.fuel_budget
    }

    /// Returns the linear memory byte ceiling assigned to instances of this module.
    pub fn linear_memory_bytes(&self) -> usize {
        self.linear_memory_bytes
    }
}

/// LRU cache of validated, compiled Tier-2 Wasm modules keyed by SHA-256 of `.wasm` bytes.
#[derive(Debug)]
pub struct WasmModuleCache {
    engine: &'static Engine,
    capacity: usize,
    /// Ordered oldest (index 0, LRU) to newest (back, MRU).
    entries: Vec<([u8; 32], Arc<Module>)>,
}

impl Default for WasmModuleCache {
    fn default() -> Self {
        Self::new()
    }
}

impl WasmModuleCache {
    /// Creates an LRU-64 cache backed by [`shared_wasm_engine`].
    pub fn new() -> Self {
        Self::with_capacity(MAX_WASM_CACHE_ENTRIES)
    }

    /// Creates a cache backed by [`shared_wasm_engine`] with a custom entry cap.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            engine: shared_wasm_engine(),
            capacity: capacity.max(1),
            entries: Vec::new(),
        }
    }

    /// Returns the number of cached compiled modules.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` if no compiled modules are cached.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Returns `true` if the cache currently holds the module with `digest`.
    pub fn contains_digest(&self, digest: &[u8; 32]) -> bool {
        self.entries.iter().any(|(key, _)| key == digest)
    }

    /// Validates, compiles (or retrieves from the LRU cache), and wraps a `.wasm` binary.
    pub fn validate_and_compile(
        &mut self,
        bytes: &[u8],
        fuel_budget: u64,
        linear_memory_bytes: usize,
        min_input_bytes: usize,
    ) -> Result<CompiledWasmModule, RejectionReason> {
        validate_wasm_envelope(bytes, linear_memory_bytes, min_input_bytes)?;
        let digest = sha256_bytes(bytes);

        if let Some(idx) = self.entries.iter().position(|(key, _)| *key == digest) {
            let entry = self.entries.remove(idx);
            validate_module_limits(&entry.1, linear_memory_bytes)?;
            let module = Arc::clone(&entry.1);
            self.entries.push(entry);
            return Ok(CompiledWasmModule {
                module,
                fuel_budget,
                linear_memory_bytes,
            });
        }

        let module = Arc::new(compile_and_validate_module(
            self.engine,
            bytes,
            linear_memory_bytes,
        )?);
        if self.entries.len() >= self.capacity {
            self.entries.remove(0);
        }
        self.entries.push((digest, Arc::clone(&module)));

        Ok(CompiledWasmModule {
            module,
            fuel_budget,
            linear_memory_bytes,
        })
    }
}

/// Validates and compiles a `.wasm` binary directly on [`shared_wasm_engine`] without caching.
///
/// Used by static `PluginRegistry::load_package` paths (such as M5b `.staging/` validation).
pub fn validate_and_compile_with_shared_engine(
    bytes: &[u8],
    fuel_budget: u64,
    linear_memory_bytes: usize,
    min_input_bytes: usize,
) -> Result<CompiledWasmModule, RejectionReason> {
    validate_wasm_envelope(bytes, linear_memory_bytes, min_input_bytes)?;
    let module = Arc::new(compile_and_validate_module(
        shared_wasm_engine(),
        bytes,
        linear_memory_bytes,
    )?);
    Ok(CompiledWasmModule {
        module,
        fuel_budget,
        linear_memory_bytes,
    })
}

fn sha256_bytes(bytes: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher.finalize().into()
}

fn validate_wasm_envelope(
    bytes: &[u8],
    linear_memory_bytes: usize,
    min_input_bytes: usize,
) -> Result<(), RejectionReason> {
    if bytes.len() < WASM_HEADER_BYTES {
        return Err(RejectionReason::WasmInvalid(
            "wasm binary shorter than 8-byte header".into(),
        ));
    }
    if bytes.len() > MAX_WASM_BYTES {
        return Err(RejectionReason::WasmInvalid(format!(
            "wasm binary exceeds {MAX_WASM_BYTES} bytes"
        )));
    }
    if bytes[0..4] != WASM_MAGIC {
        return Err(RejectionReason::WasmInvalid("invalid wasm magic".into()));
    }
    if bytes[4..8] != WASM_VERSION_1 {
        return Err(RejectionReason::WasmInvalid(
            "unsupported wasm version".into(),
        ));
    }
    let min_required = min_input_bytes
        .checked_add(WASM_OUTPUT_HEADER_BYTES)
        .ok_or_else(|| RejectionReason::WasmInvalid("input buffer size overflows".into()))?;
    if min_required > linear_memory_bytes {
        return Err(RejectionReason::WasmInvalid(
            "linear memory ceiling smaller than required ABI buffers".into(),
        ));
    }
    Ok(())
}

fn compile_and_validate_module(
    engine: &Engine,
    bytes: &[u8],
    linear_memory_bytes: usize,
) -> Result<Module, RejectionReason> {
    let module = Module::new(engine, bytes).map_err(|err| {
        RejectionReason::WasmInvalid(format!("wasm parse/validate failed: {err}"))
    })?;

    for import in module.imports() {
        let is_log_import =
            import.module() == WASM_LOG_IMPORT_MODULE && import.name() == WASM_LOG_IMPORT_NAME;
        if !is_log_import {
            return Err(RejectionReason::WasmInvalid(
                "wasm host imports are forbidden".into(),
            ));
        }
        let ExternType::Func(func_ty) = import.ty() else {
            return Err(RejectionReason::WasmInvalid(
                "import env::gc_log must be a function (i32, i32, i32) -> ()".into(),
            ));
        };
        if func_ty.params() != [ValType::I32, ValType::I32, ValType::I32]
            || !func_ty.results().is_empty()
        {
            return Err(RejectionReason::WasmInvalid(
                "import env::gc_log must have signature (i32, i32, i32) -> ()".into(),
            ));
        }
    }

    validate_module_limits(&module, linear_memory_bytes)?;
    require_func_export(&module, "gc_input_ptr", &[], &[ValType::I32])?;
    require_func_export(&module, "gc_input_cap", &[], &[ValType::I32])?;
    require_func_export(&module, "gc_output_ptr", &[], &[ValType::I32])?;
    require_func_export(&module, "gc_output_cap", &[], &[ValType::I32])?;
    require_func_export(&module, "gc_init", &[], &[ValType::I32])?;
    require_func_export(&module, "gc_update", &[ValType::I32], &[ValType::I32])?;
    Ok(module)
}

fn validate_module_limits(
    module: &Module,
    linear_memory_bytes: usize,
) -> Result<(), RejectionReason> {
    let memory = match module.get_export("memory") {
        Some(ExternType::Memory(mem_ty)) => mem_ty,
        Some(_) => {
            return Err(RejectionReason::WasmInvalid(
                "export `memory` must be a linear memory".into(),
            ));
        }
        None => {
            return Err(RejectionReason::WasmInvalid(
                "missing required export `memory`".into(),
            ));
        }
    };
    if memory.is_64() {
        return Err(RejectionReason::WasmInvalid(
            "memory64 is not supported".into(),
        ));
    }
    let initial_bytes = memory
        .minimum()
        .checked_mul(WASM_PAGE_BYTES)
        .ok_or_else(|| RejectionReason::WasmInvalid("initial memory size overflows".into()))?;
    let limit_bytes = u64::try_from(linear_memory_bytes).unwrap_or(u64::MAX);
    if initial_bytes > limit_bytes {
        return Err(RejectionReason::WasmInvalid(format!(
            "initial memory {initial_bytes} bytes exceeds limit {linear_memory_bytes} bytes"
        )));
    }
    Ok(())
}

fn require_func_export(
    module: &Module,
    name: &str,
    params: &[ValType],
    results: &[ValType],
) -> Result<(), RejectionReason> {
    let func_ty: FuncType = match module.get_export(name) {
        Some(ExternType::Func(ty)) => ty,
        Some(_) => {
            return Err(RejectionReason::WasmInvalid(format!(
                "export `{name}` must be a function"
            )));
        }
        None => {
            return Err(RejectionReason::WasmInvalid(format!(
                "missing required export `{name}`"
            )));
        }
    };
    if func_ty.params() != params || func_ty.results() != results {
        return Err(RejectionReason::WasmInvalid(format!(
            "export `{name}` has wrong signature"
        )));
    }
    Ok(())
}

/// Zero-allocation fault reason recorded when a Tier-2 Wasm instance traps or violates the ABI.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WasmTrapReason {
    FuelExhausted,
    RuntimeTrap,
    NonZeroReturn,
    BadHeader,
    MemoryOutOfBounds,
    EmptyActiveUniforms,
    UniformOverrun,
}

impl WasmTrapReason {
    /// Returns a static diagnostic string for zero-alloc fault recording.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FuelExhausted => "wasm fuel exhausted",
            Self::RuntimeTrap => "wasm runtime trap",
            Self::NonZeroReturn => "wasm returned non-zero status",
            Self::BadHeader => "invalid UpdateResult header",
            Self::MemoryOutOfBounds => "wasm guest memory out of bounds",
            Self::EmptyActiveUniforms => "active wasm plugin returned uniform_len == 0",
            Self::UniformOverrun => "wasm uniform_len exceeds ceiling",
        }
    }
}

impl fmt::Display for WasmTrapReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Result of one Tier-2 [`WasmPluginInstance::update`] invocation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WasmUpdateOutput {
    /// Guest returned `active == 0`; 0 bytes copied and GPU pass must be skipped.
    Inactive,
    /// Guest returned `active != 0`; contains the 16-byte aligned uniform byte count written.
    Active(usize),
}

struct WasmStoreLimits {
    limits: StoreLimits,
    plugin_id: String,
    logs_this_call: u32,
}

impl WasmStoreLimits {
    fn new(linear_memory_bytes: usize, plugin_id: String) -> Self {
        Self {
            limits: StoreLimitsBuilder::new()
                .memory_size(linear_memory_bytes)
                .tables(MAX_WASM_TABLES)
                .instances(MAX_WASM_INSTANCES)
                .build(),
            plugin_id,
            logs_this_call: 0,
        }
    }
}

fn sanitize_guest_log(raw: &[u8], truncated: bool) -> String {
    let text = String::from_utf8_lossy(raw);
    let mut out = String::with_capacity(text.len() + if truncated { 3 } else { 0 });
    for ch in text.chars() {
        if ch.is_control() {
            out.push(' ');
        } else {
            out.push(ch);
        }
    }
    let trimmed = out.trim();
    if truncated {
        format!("{trimmed}...")
    } else {
        trimmed.to_owned()
    }
}

/// Sandboxed, instantiated Tier-2 Wasm plugin with cached export handles.
pub struct WasmPluginInstance {
    store: Store<WasmStoreLimits>,
    memory: Memory,
    gc_update: TypedFunc<i32, i32>,
    input_ptr: usize,
    input_cap: usize,
    output_ptr: usize,
    output_cap: usize,
    fuel_budget: u64,
}

impl WasmPluginInstance {
    /// Instantiates `compiled` with isolated memory/table/fuel limits and runs `gc_init`.
    pub fn instantiate(
        compiled: &CompiledWasmModule,
        min_input_bytes: usize,
    ) -> Result<Self, WasmTrapReason> {
        Self::instantiate_named(compiled, min_input_bytes, "")
    }

    /// Instantiates `compiled` attributed to `plugin_id` (used to prefix optional
    /// opt-in `env::gc_log` developer diagnostics) and runs `gc_init`.
    pub fn instantiate_named(
        compiled: &CompiledWasmModule,
        min_input_bytes: usize,
        plugin_id: &str,
    ) -> Result<Self, WasmTrapReason> {
        let engine = compiled.module.engine();
        let mut store = Store::new(
            engine,
            WasmStoreLimits::new(compiled.linear_memory_bytes, plugin_id.to_owned()),
        );
        store.limiter(|state| &mut state.limits);
        store
            .set_fuel(compiled.fuel_budget)
            .map_err(|err| classify_wasmi_error(&err))?;

        let mut linker = Linker::new(engine);
        let _ = linker.func_wrap(
            WASM_LOG_IMPORT_MODULE,
            WASM_LOG_IMPORT_NAME,
            |mut caller: Caller<'_, WasmStoreLimits>, level_raw: i32, ptr: i32, len: i32| {
                let level = match level_raw {
                    0 => greencam_core::LogLevel::Error,
                    1 => greencam_core::LogLevel::Info,
                    2 => greencam_core::LogLevel::Debug,
                    _ => return,
                };
                // Fast path: 1 relaxed atomic check — zero guest memory reads or
                // heap allocations when PluginGuest logging is disabled (default).
                if !greencam_core::logging::is_enabled(
                    greencam_core::LogChannel::PluginGuest,
                    level,
                ) {
                    return;
                }
                {
                    let state = caller.data_mut();
                    if state.logs_this_call >= MAX_WASM_LOGS_PER_CALL {
                        return;
                    }
                    state.logs_this_call += 1;
                }
                let Ok(start) = usize::try_from(ptr) else {
                    return;
                };
                let Ok(raw_len) = usize::try_from(len) else {
                    return;
                };
                if raw_len == 0 {
                    return;
                }
                let truncated = raw_len > MAX_WASM_LOG_BYTES;
                let clamped_len = raw_len.min(MAX_WASM_LOG_BYTES);
                let Some(memory) = caller.get_export("memory").and_then(Extern::into_memory) else {
                    return;
                };
                let Some(end) = start.checked_add(clamped_len) else {
                    return;
                };
                let Some(slice) = memory.data(&caller).get(start..end) else {
                    return;
                };
                let sanitized = sanitize_guest_log(slice, truncated);
                if sanitized.is_empty() {
                    return;
                }
                let id = caller.data().plugin_id.as_str();
                if id.is_empty() {
                    greencam_core::gc_log!(
                        greencam_core::LogChannel::PluginGuest,
                        level,
                        "{sanitized}"
                    );
                } else {
                    greencam_core::gc_log!(
                        greencam_core::LogChannel::PluginGuest,
                        level,
                        "[{id}] {sanitized}"
                    );
                }
            },
        );
        let instance = linker
            .instantiate_and_start(&mut store, &compiled.module)
            .map_err(|err| classify_wasmi_error(&err))?;

        let memory = instance
            .get_memory(&store, "memory")
            .ok_or(WasmTrapReason::RuntimeTrap)?;
        let gc_input_ptr = instance
            .get_typed_func::<(), i32>(&store, "gc_input_ptr")
            .map_err(|_| WasmTrapReason::RuntimeTrap)?;
        let gc_input_cap = instance
            .get_typed_func::<(), i32>(&store, "gc_input_cap")
            .map_err(|_| WasmTrapReason::RuntimeTrap)?;
        let gc_output_ptr = instance
            .get_typed_func::<(), i32>(&store, "gc_output_ptr")
            .map_err(|_| WasmTrapReason::RuntimeTrap)?;
        let gc_output_cap = instance
            .get_typed_func::<(), i32>(&store, "gc_output_cap")
            .map_err(|_| WasmTrapReason::RuntimeTrap)?;
        let gc_init = instance
            .get_typed_func::<(), i32>(&store, "gc_init")
            .map_err(|_| WasmTrapReason::RuntimeTrap)?;
        let gc_update = instance
            .get_typed_func::<i32, i32>(&store, "gc_update")
            .map_err(|_| WasmTrapReason::RuntimeTrap)?;

        store
            .set_fuel(compiled.fuel_budget)
            .map_err(|err| classify_wasmi_error(&err))?;
        let input_ptr = gc_input_ptr
            .call(&mut store, ())
            .map_err(|err| classify_wasmi_error(&err))? as u32 as usize;
        let input_cap = gc_input_cap
            .call(&mut store, ())
            .map_err(|err| classify_wasmi_error(&err))? as u32 as usize;
        let output_ptr = gc_output_ptr
            .call(&mut store, ())
            .map_err(|err| classify_wasmi_error(&err))? as u32 as usize;
        let output_cap = gc_output_cap
            .call(&mut store, ())
            .map_err(|err| classify_wasmi_error(&err))? as u32 as usize;

        if input_cap < min_input_bytes || output_cap < WASM_OUTPUT_HEADER_BYTES {
            return Err(WasmTrapReason::MemoryOutOfBounds);
        }

        let mem_size = memory.data_size(&store);
        check_range(input_ptr, input_cap, mem_size)?;
        check_range(output_ptr, output_cap, mem_size)?;

        store.data_mut().logs_this_call = 0;
        store
            .set_fuel(compiled.fuel_budget)
            .map_err(|err| classify_wasmi_error(&err))?;
        let init_rc = gc_init
            .call(&mut store, ())
            .map_err(|err| classify_wasmi_error(&err))?;
        if init_rc != 0 {
            return Err(WasmTrapReason::NonZeroReturn);
        }

        Ok(Self {
            store,
            memory,
            gc_update,
            input_ptr,
            input_cap,
            output_ptr,
            output_cap,
            fuel_budget: compiled.fuel_budget,
        })
    }

    /// Executes one frame of `gc_update(params_len)` without heap allocations on success.
    pub fn update(
        &mut self,
        input_bytes: &[u8],
        params_len: u32,
        max_uniform_bytes: usize,
        uniform_dst: &mut [u8],
    ) -> Result<WasmUpdateOutput, WasmTrapReason> {
        if input_bytes.len() > self.input_cap {
            return Err(WasmTrapReason::MemoryOutOfBounds);
        }
        let mem_size = self.memory.data_size(&self.store);
        check_range(self.input_ptr, input_bytes.len(), mem_size)?;
        self.memory
            .write(&mut self.store, self.input_ptr, input_bytes)
            .map_err(|_| WasmTrapReason::MemoryOutOfBounds)?;

        self.store.data_mut().logs_this_call = 0;
        self.store
            .set_fuel(self.fuel_budget)
            .map_err(|err| classify_wasmi_error(&err))?;
        let rc = self
            .gc_update
            .call(&mut self.store, params_len as i32)
            .map_err(|err| classify_wasmi_error(&err))?;
        if rc != 0 {
            return Err(WasmTrapReason::NonZeroReturn);
        }

        let mem_size = self.memory.data_size(&self.store);
        check_range(self.output_ptr, WASM_OUTPUT_HEADER_BYTES, mem_size)?;

        let mut hdr = [0u8; WASM_OUTPUT_HEADER_BYTES];
        self.memory
            .read(&self.store, self.output_ptr, &mut hdr)
            .map_err(|_| WasmTrapReason::MemoryOutOfBounds)?;

        let result = UpdateResult::from_le_bytes(&hdr[..12]);
        let active = match result.validate() {
            Ok(active) => active,
            Err(_) => {
                if result.magic == UPDATE_RESULT_MAGIC
                    && u32::from(result.abi_version) == HOST_API_VERSION
                    && (result.uniform_len as usize) > MAX_UNIFORM_BYTES
                {
                    return Err(WasmTrapReason::UniformOverrun);
                }
                return Err(WasmTrapReason::BadHeader);
            }
        };

        if !active {
            return Ok(WasmUpdateOutput::Inactive);
        }

        let uniform_len = result.uniform_len as usize;
        if uniform_len == 0 {
            return Err(WasmTrapReason::EmptyActiveUniforms);
        }

        let aligned_len = align_up_16(uniform_len).ok_or(WasmTrapReason::UniformOverrun)?;
        if aligned_len > max_uniform_bytes || aligned_len > uniform_dst.len() {
            return Err(WasmTrapReason::UniformOverrun);
        }

        let total_output = WASM_OUTPUT_HEADER_BYTES
            .checked_add(uniform_len)
            .ok_or(WasmTrapReason::MemoryOutOfBounds)?;
        if total_output > self.output_cap {
            return Err(WasmTrapReason::MemoryOutOfBounds);
        }

        let payload_ptr = self
            .output_ptr
            .checked_add(WASM_OUTPUT_HEADER_BYTES)
            .ok_or(WasmTrapReason::MemoryOutOfBounds)?;
        check_range(payload_ptr, uniform_len, mem_size)?;

        self.memory
            .read(&self.store, payload_ptr, &mut uniform_dst[..uniform_len])
            .map_err(|_| WasmTrapReason::MemoryOutOfBounds)?;
        uniform_dst[uniform_len..aligned_len].fill(0);

        Ok(WasmUpdateOutput::Active(aligned_len))
    }
}

fn classify_wasmi_error(err: &Error) -> WasmTrapReason {
    if matches!(err.as_trap_code(), Some(TrapCode::OutOfFuel)) {
        WasmTrapReason::FuelExhausted
    } else {
        WasmTrapReason::RuntimeTrap
    }
}

fn check_range(ptr: usize, len: usize, mem_size: usize) -> Result<(), WasmTrapReason> {
    let end = ptr
        .checked_add(len)
        .ok_or(WasmTrapReason::MemoryOutOfBounds)?;
    if end > mem_size {
        return Err(WasmTrapReason::MemoryOutOfBounds);
    }
    Ok(())
}

fn align_up_16(len: usize) -> Option<usize> {
    let rem = len % 16;
    if rem == 0 {
        Some(len)
    } else {
        len.checked_add(16 - rem)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FOUR_MIB: usize = 4 * 1024 * 1024;
    const TEST_FUEL: u64 = 50_000;
    const INPUT_PTR: u32 = 0;
    const INPUT_CAP: u32 = 4_096;
    const OUTPUT_PTR: u32 = 4_096;
    const OUTPUT_CAP: u32 = 4_096;

    fn compile_wat(src: &str) -> Vec<u8> {
        wat::parse_str(src).expect("valid WAT fixture")
    }

    fn base_plugin_wat(init_body: &str, update_body: &str) -> String {
        format!(
            r#"(module
                (memory (export "memory") 1)
                (func (export "gc_input_ptr") (result i32) (i32.const {INPUT_PTR}))
                (func (export "gc_input_cap") (result i32) (i32.const {INPUT_CAP}))
                (func (export "gc_output_ptr") (result i32) (i32.const {OUTPUT_PTR}))
                (func (export "gc_output_cap") (result i32) (i32.const {OUTPUT_CAP}))
                (func (export "gc_init") (result i32) {init_body})
                (func (export "gc_update") (param $params_len i32) (result i32) {update_body})
            )"#
        )
    }

    fn write_header_wat(magic: u32, abi_version: u16, active: u16, uniform_len: u32) -> String {
        format!(
            r#"(i32.store (i32.const {OUTPUT_PTR}) (i32.const {magic}))
               (i32.store16 (i32.const {off_ver}) (i32.const {abi_version}))
               (i32.store16 (i32.const {off_act}) (i32.const {active}))
               (i32.store (i32.const {off_len}) (i32.const {uniform_len}))"#,
            off_ver = OUTPUT_PTR + 4,
            off_act = OUTPUT_PTR + 6,
            off_len = OUTPUT_PTR + 8,
        )
    }

    #[test]
    fn valid_init_and_update_inactive_and_active() {
        let mut cache = WasmModuleCache::new();

        let inactive_wat = base_plugin_wat(
            "(i32.const 0)",
            &format!(
                "{} (i32.const 0)",
                write_header_wat(UPDATE_RESULT_MAGIC, HOST_API_VERSION as u16, 0, 0)
            ),
        );
        let compiled_inactive = cache
            .validate_and_compile(&compile_wat(&inactive_wat), TEST_FUEL, FOUR_MIB, 64)
            .expect("compile inactive");
        let mut inst_inactive =
            WasmPluginInstance::instantiate(&compiled_inactive, 64).expect("instantiate");
        let mut dst = [0xAAu8; 64];
        assert_eq!(
            inst_inactive.update(&[1, 2, 3, 4], 4, 64, &mut dst),
            Ok(WasmUpdateOutput::Inactive)
        );
        assert_eq!(dst, [0xAAu8; 64]);

        // Echo 20 payload bytes (aligned to 32, trailing 12 bytes zeroed).
        let active_wat = base_plugin_wat(
            "(i32.const 0)",
            &format!(
                r#"{hdr}
                   (memory.copy (i32.const {payload}) (i32.const {INPUT_PTR}) (i32.const 20))
                   (i32.const 0)"#,
                hdr = write_header_wat(UPDATE_RESULT_MAGIC, HOST_API_VERSION as u16, 1, 20),
                payload = OUTPUT_PTR + 16,
            ),
        );
        let compiled_active = cache
            .validate_and_compile(&compile_wat(&active_wat), TEST_FUEL, FOUR_MIB, 20)
            .expect("compile active");
        let mut inst_active =
            WasmPluginInstance::instantiate(&compiled_active, 20).expect("instantiate");
        let input: Vec<u8> = (1..=20).collect();
        let mut out = [0xCCu8; 64];
        assert_eq!(
            inst_active.update(&input, 0, 64, &mut out),
            Ok(WasmUpdateOutput::Active(32))
        );
        assert_eq!(&out[..20], input.as_slice());
        assert_eq!(&out[20..32], &[0u8; 12]);
        assert_eq!(&out[32..64], &[0xCCu8; 32]);
    }

    #[test]
    fn deterministic_fuel_exhaustion_on_infinite_loop() {
        let loop_wat = base_plugin_wat("(i32.const 0)", "(loop $spin (br $spin)) (i32.const 0)");
        let compiled =
            validate_and_compile_with_shared_engine(&compile_wat(&loop_wat), 200, FOUR_MIB, 0)
                .expect("compile");
        let mut inst = WasmPluginInstance::instantiate(&compiled, 0).expect("instantiate");
        let mut dst = [0u8; 64];
        assert_eq!(
            inst.update(&[], 0, 64, &mut dst),
            Err(WasmTrapReason::FuelExhausted)
        );
    }

    #[test]
    fn rejects_linear_memory_growth_past_four_mib() {
        // Initial 1 page (64 KiB); attempt to grow by 64 pages -> 65 pages (> 4 MiB).
        let grow_wat = base_plugin_wat(
            "(i32.const 0)",
            &format!(
                r#"(if (i32.eq (memory.grow (i32.const 64)) (i32.const -1))
                      (then (unreachable)))
                   {hdr}
                   (i32.const 0)"#,
                hdr = write_header_wat(UPDATE_RESULT_MAGIC, HOST_API_VERSION as u16, 0, 0),
            ),
        );
        let compiled = validate_and_compile_with_shared_engine(
            &compile_wat(&grow_wat),
            TEST_FUEL,
            FOUR_MIB,
            0,
        )
        .expect("compile");
        let mut inst = WasmPluginInstance::instantiate(&compiled, 0).expect("instantiate");
        let mut dst = [0u8; 64];
        assert_eq!(
            inst.update(&[], 0, 64, &mut dst),
            Err(WasmTrapReason::RuntimeTrap)
        );

        // Initial memory declared at 65 pages (> 4 MiB) is rejected at compile time.
        let too_big_init = r#"(module
            (memory (export "memory") 65)
            (func (export "gc_input_ptr") (result i32) (i32.const 0))
            (func (export "gc_input_cap") (result i32) (i32.const 64))
            (func (export "gc_output_ptr") (result i32) (i32.const 64))
            (func (export "gc_output_cap") (result i32) (i32.const 64))
            (func (export "gc_init") (result i32) (i32.const 0))
            (func (export "gc_update") (param i32) (result i32) (i32.const 0))
        )"#;
        let err = validate_and_compile_with_shared_engine(
            &compile_wat(too_big_init),
            TEST_FUEL,
            FOUR_MIB,
            0,
        )
        .expect_err("initial memory > 4 MiB rejected");
        assert!(matches!(err, RejectionReason::WasmInvalid(_)));
    }

    #[test]
    fn rejects_forbidden_host_imports() {
        let import_wat = r#"(module
            (import "env" "log" (func $log (param i32)))
            (memory (export "memory") 1)
            (func (export "gc_input_ptr") (result i32) (i32.const 0))
            (func (export "gc_input_cap") (result i32) (i32.const 64))
            (func (export "gc_output_ptr") (result i32) (i32.const 64))
            (func (export "gc_output_cap") (result i32) (i32.const 64))
            (func (export "gc_init") (result i32) (i32.const 0))
            (func (export "gc_update") (param i32) (result i32) (i32.const 0))
        )"#;
        let err = validate_and_compile_with_shared_engine(
            &compile_wat(import_wat),
            TEST_FUEL,
            FOUR_MIB,
            0,
        )
        .expect_err("imports forbidden");
        assert_eq!(
            err,
            RejectionReason::WasmInvalid("wasm host imports are forbidden".into())
        );
    }

    #[test]
    fn rejects_missing_and_wrong_signature_exports() {
        let missing_update = r#"(module
            (memory (export "memory") 1)
            (func (export "gc_input_ptr") (result i32) (i32.const 0))
            (func (export "gc_input_cap") (result i32) (i32.const 64))
            (func (export "gc_output_ptr") (result i32) (i32.const 64))
            (func (export "gc_output_cap") (result i32) (i32.const 64))
            (func (export "gc_init") (result i32) (i32.const 0))
        )"#;
        assert!(matches!(
            validate_and_compile_with_shared_engine(
                &compile_wat(missing_update),
                TEST_FUEL,
                FOUR_MIB,
                0
            ),
            Err(RejectionReason::WasmInvalid(_))
        ));

        let wrong_sig = r#"(module
            (memory (export "memory") 1)
            (func (export "gc_input_ptr") (result i32) (i32.const 0))
            (func (export "gc_input_cap") (result i32) (i32.const 64))
            (func (export "gc_output_ptr") (result i32) (i32.const 64))
            (func (export "gc_output_cap") (result i32) (i32.const 64))
            (func (export "gc_init") (result i32) (i32.const 0))
            (func (export "gc_update") (result i32) (i32.const 0))
        )"#;
        assert!(matches!(
            validate_and_compile_with_shared_engine(
                &compile_wat(wrong_sig),
                TEST_FUEL,
                FOUR_MIB,
                0
            ),
            Err(RejectionReason::WasmInvalid(_))
        ));
    }

    #[test]
    fn rejects_bad_magic_version_and_header() {
        assert!(matches!(
            validate_and_compile_with_shared_engine(b"short", TEST_FUEL, FOUR_MIB, 0),
            Err(RejectionReason::WasmInvalid(_))
        ));
        assert!(matches!(
            validate_and_compile_with_shared_engine(
                b"NOPE\x01\x00\x00\x00",
                TEST_FUEL,
                FOUR_MIB,
                0
            ),
            Err(RejectionReason::WasmInvalid(_))
        ));
        assert!(matches!(
            validate_and_compile_with_shared_engine(
                b"\0asm\x02\x00\x00\x00",
                TEST_FUEL,
                FOUR_MIB,
                0
            ),
            Err(RejectionReason::WasmInvalid(_))
        ));

        let bad_magic_wat = base_plugin_wat(
            "(i32.const 0)",
            &format!(
                "{} (i32.const 0)",
                write_header_wat(0xDEAD_BEEF, HOST_API_VERSION as u16, 1, 16)
            ),
        );
        let compiled = validate_and_compile_with_shared_engine(
            &compile_wat(&bad_magic_wat),
            TEST_FUEL,
            FOUR_MIB,
            0,
        )
        .expect("compile");
        let mut inst = WasmPluginInstance::instantiate(&compiled, 0).expect("instantiate");
        let mut dst = [0u8; 64];
        assert_eq!(
            inst.update(&[], 0, 64, &mut dst),
            Err(WasmTrapReason::BadHeader)
        );

        let bad_version_wat = base_plugin_wat(
            "(i32.const 0)",
            &format!(
                "{} (i32.const 0)",
                write_header_wat(UPDATE_RESULT_MAGIC, 2, 1, 16)
            ),
        );
        let compiled = validate_and_compile_with_shared_engine(
            &compile_wat(&bad_version_wat),
            TEST_FUEL,
            FOUR_MIB,
            0,
        )
        .expect("compile");
        let mut inst = WasmPluginInstance::instantiate(&compiled, 0).expect("instantiate");
        assert_eq!(
            inst.update(&[], 0, 64, &mut dst),
            Err(WasmTrapReason::BadHeader)
        );
    }

    #[test]
    fn rejects_empty_active_uniforms_and_overruns_including_rounding() {
        let empty_wat = base_plugin_wat(
            "(i32.const 0)",
            &format!(
                "{} (i32.const 0)",
                write_header_wat(UPDATE_RESULT_MAGIC, HOST_API_VERSION as u16, 1, 0)
            ),
        );
        let compiled = validate_and_compile_with_shared_engine(
            &compile_wat(&empty_wat),
            TEST_FUEL,
            FOUR_MIB,
            0,
        )
        .expect("compile");
        let mut inst = WasmPluginInstance::instantiate(&compiled, 0).expect("instantiate");
        let mut dst = [0u8; 64];
        assert_eq!(
            inst.update(&[], 0, 64, &mut dst),
            Err(WasmTrapReason::EmptyActiveUniforms)
        );

        // 20 bytes rounds up to 32 bytes, exceeding a 24-byte ceiling.
        let rounding_wat = base_plugin_wat(
            "(i32.const 0)",
            &format!(
                "{} (i32.const 0)",
                write_header_wat(UPDATE_RESULT_MAGIC, HOST_API_VERSION as u16, 1, 20)
            ),
        );
        let compiled = validate_and_compile_with_shared_engine(
            &compile_wat(&rounding_wat),
            TEST_FUEL,
            FOUR_MIB,
            0,
        )
        .expect("compile");
        let mut inst = WasmPluginInstance::instantiate(&compiled, 0).expect("instantiate");
        assert_eq!(
            inst.update(&[], 0, 24, &mut dst),
            Err(WasmTrapReason::UniformOverrun)
        );

        // uniform_len > MAX_UNIFORM_BYTES (65,537) is rejected as UniformOverrun.
        let huge_wat = base_plugin_wat(
            "(i32.const 0)",
            &format!(
                "{} (i32.const 0)",
                write_header_wat(UPDATE_RESULT_MAGIC, HOST_API_VERSION as u16, 1, 65_537)
            ),
        );
        let compiled = validate_and_compile_with_shared_engine(
            &compile_wat(&huge_wat),
            TEST_FUEL,
            FOUR_MIB,
            0,
        )
        .expect("compile");
        let mut inst = WasmPluginInstance::instantiate(&compiled, 0).expect("instantiate");
        let mut big_dst = vec![0u8; MAX_UNIFORM_BYTES];
        assert_eq!(
            inst.update(&[], 0, MAX_UNIFORM_BYTES, &mut big_dst),
            Err(WasmTrapReason::UniformOverrun)
        );
    }

    #[test]
    fn rejects_integer_overflowing_guest_pointers() {
        let overflow_input = r#"(module
            (memory (export "memory") 1)
            (func (export "gc_input_ptr") (result i32) (i32.const -16)) ;; 0xFFFF_FFF0
            (func (export "gc_input_cap") (result i32) (i32.const 64))
            (func (export "gc_output_ptr") (result i32) (i32.const 64))
            (func (export "gc_output_cap") (result i32) (i32.const 64))
            (func (export "gc_init") (result i32) (i32.const 0))
            (func (export "gc_update") (param i32) (result i32) (i32.const 0))
        )"#;
        let compiled = validate_and_compile_with_shared_engine(
            &compile_wat(overflow_input),
            TEST_FUEL,
            FOUR_MIB,
            0,
        )
        .expect("compile");
        assert!(matches!(
            WasmPluginInstance::instantiate(&compiled, 0),
            Err(WasmTrapReason::MemoryOutOfBounds)
        ));

        let overflow_output = r#"(module
            (memory (export "memory") 1)
            (func (export "gc_input_ptr") (result i32) (i32.const 0))
            (func (export "gc_input_cap") (result i32) (i32.const 64))
            (func (export "gc_output_ptr") (result i32) (i32.const -16)) ;; 0xFFFF_FFF0
            (func (export "gc_output_cap") (result i32) (i32.const 32))
            (func (export "gc_init") (result i32) (i32.const 0))
            (func (export "gc_update") (param i32) (result i32) (i32.const 0))
        )"#;
        let compiled = validate_and_compile_with_shared_engine(
            &compile_wat(overflow_output),
            TEST_FUEL,
            FOUR_MIB,
            0,
        )
        .expect("compile");
        assert!(matches!(
            WasmPluginInstance::instantiate(&compiled, 0),
            Err(WasmTrapReason::MemoryOutOfBounds)
        ));
    }

    #[test]
    fn lru_cache_evicts_oldest_entry_past_64_modules() {
        let mut cache = WasmModuleCache::new();
        let mut digests = Vec::with_capacity(65);

        for i in 0u32..64 {
            let wat = base_plugin_wat(
                "(i32.const 0)",
                &format!("(drop (i32.const {i})) (i32.const 0)"),
            );
            let bytes = compile_wat(&wat);
            digests.push(sha256_bytes(&bytes));
            cache
                .validate_and_compile(&bytes, TEST_FUEL, FOUR_MIB, 0)
                .expect("compile");
        }
        assert_eq!(cache.len(), MAX_WASM_CACHE_ENTRIES);

        // Touch entry 0 so entry 1 becomes the least recently used.
        let wat0 = base_plugin_wat("(i32.const 0)", "(drop (i32.const 0)) (i32.const 0)");
        cache
            .validate_and_compile(&compile_wat(&wat0), TEST_FUEL, FOUR_MIB, 0)
            .expect("cache hit");

        // Insert entry 64 -> evicts entry 1, keeps entry 0.
        let wat64 = base_plugin_wat("(i32.const 0)", "(drop (i32.const 64)) (i32.const 0)");
        let bytes64 = compile_wat(&wat64);
        let digest64 = sha256_bytes(&bytes64);
        cache
            .validate_and_compile(&bytes64, TEST_FUEL, FOUR_MIB, 0)
            .expect("compile 64");

        assert_eq!(cache.len(), MAX_WASM_CACHE_ENTRIES);
        assert!(cache.contains_digest(&digests[0]));
        assert!(!cache.contains_digest(&digests[1]));
        assert!(cache.contains_digest(&digest64));
    }

    #[test]
    fn rejects_wrong_signature_gc_log_import() {
        let wrong_sig = r#"(module
            (import "env" "gc_log" (func $gc_log (param i32 i32)))
            (memory (export "memory") 1)
            (func (export "gc_input_ptr") (result i32) (i32.const 0))
            (func (export "gc_input_cap") (result i32) (i32.const 64))
            (func (export "gc_output_ptr") (result i32) (i32.const 64))
            (func (export "gc_output_cap") (result i32) (i32.const 64))
            (func (export "gc_init") (result i32) (i32.const 0))
            (func (export "gc_update") (param i32) (result i32) (i32.const 0))
        )"#;
        let err = validate_and_compile_with_shared_engine(
            &compile_wat(wrong_sig),
            TEST_FUEL,
            FOUR_MIB,
            0,
        )
        .expect_err("wrong gc_log signature rejected");
        assert!(matches!(err, RejectionReason::WasmInvalid(msg) if msg.contains("env::gc_log")));
    }

    #[test]
    fn allows_optional_gc_log_import_with_gating_sanitization_and_rate_limit() {
        use greencam_core::{LogChannel, LogLevel};

        static LOG_GUARD: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _lock = LOG_GUARD.lock().unwrap_or_else(|e| e.into_inner());
        greencam_core::logging::set_enabled(false);
        greencam_core::logging::set_channel_enabled(LogChannel::PluginGuest, false);

        // Guest data at offset 256: "hi\nfake\x1b[31m" (12 bytes)
        let wat = r#"(module
            (import "env" "gc_log" (func $gc_log (param i32 i32 i32)))
            (memory (export "memory") 1)
            (data (i32.const 256) "hi\0afake\1b[31m")
            (func (export "gc_input_ptr") (result i32) (i32.const 0))
            (func (export "gc_input_cap") (result i32) (i32.const 64))
            (func (export "gc_output_ptr") (result i32) (i32.const 64))
            (func (export "gc_output_cap") (result i32) (i32.const 64))
            (func (export "gc_init") (result i32)
                ;; Emit once during init
                (call $gc_log (i32.const 1) (i32.const 256) (i32.const 12))
                (i32.const 0)
            )
            (func (export "gc_update") (param i32) (result i32)
                ;; Out-of-bounds pointer must be ignored safely without trapping
                (call $gc_log (i32.const 0) (i32.const 999999) (i32.const 10))
                ;; Emit 5 valid logs -> capped at MAX_WASM_LOGS_PER_CALL (4)
                (call $gc_log (i32.const 1) (i32.const 256) (i32.const 12))
                (call $gc_log (i32.const 1) (i32.const 256) (i32.const 12))
                (call $gc_log (i32.const 1) (i32.const 256) (i32.const 12))
                (call $gc_log (i32.const 1) (i32.const 256) (i32.const 12))
                (call $gc_log (i32.const 1) (i32.const 256) (i32.const 12))
                ;; Write inactive UpdateResult header at offset 64
                (i32.store (i32.const 64) (i32.const 0x52554347))
                (i32.store16 (i32.const 68) (i32.const 1))
                (i32.store16 (i32.const 70) (i32.const 0))
                (i32.store (i32.const 72) (i32.const 0))
                (i32.const 0)
            )
        )"#;
        let compiled =
            validate_and_compile_with_shared_engine(&compile_wat(wat), TEST_FUEL, FOUR_MIB, 0)
                .expect("optional env::gc_log compiles");

        // Disabled by default -> zero logs collected.
        let mut inst =
            WasmPluginInstance::instantiate_named(&compiled, 64, "demo-plug").expect("instantiate");
        let mut dst = [0u8; 64];
        assert_eq!(
            inst.update(&[0u8; 16], 0, 64, &mut dst),
            Ok(WasmUpdateOutput::Inactive)
        );
        assert!(greencam_core::logging::snapshot_entries().1.is_empty());

        // Enable UI logging without PluginGuest -> still zero guest logs.
        greencam_core::logging::set_enabled(true);
        assert_eq!(
            inst.update(&[0u8; 16], 0, 64, &mut dst),
            Ok(WasmUpdateOutput::Inactive)
        );
        assert!(greencam_core::logging::snapshot_entries().1.is_empty());

        // Enable PluginGuest -> collects up to MAX_WASM_LOGS_PER_CALL (OOB counts as an
        // attempt and is ignored, leaving 3 valid sanitized messages in this frame).
        greencam_core::logging::set_channel_enabled(LogChannel::PluginGuest, true);
        greencam_core::logging::set_level_enabled(LogLevel::Info, true);
        greencam_core::logging::set_level_enabled(LogLevel::Error, true);
        assert_eq!(
            inst.update(&[0u8; 16], 0, 64, &mut dst),
            Ok(WasmUpdateOutput::Inactive)
        );
        let (_, entries) = greencam_core::logging::snapshot_entries();
        assert_eq!(entries.len(), (MAX_WASM_LOGS_PER_CALL - 1) as usize);
        for entry in &entries {
            assert_eq!(entry.channel, LogChannel::PluginGuest);
            assert_eq!(entry.level, LogLevel::Info);
            assert_eq!(entry.message, "[demo-plug] hi fake [31m");
            assert!(!entry.message.contains('\n'));
            assert!(!entry.message.contains('\x1b'));
        }

        // Next frame resets per-call cap.
        greencam_core::logging::clear();
        assert_eq!(
            inst.update(&[0u8; 16], 0, 64, &mut dst),
            Ok(WasmUpdateOutput::Inactive)
        );
        assert_eq!(
            greencam_core::logging::snapshot_entries().1.len(),
            (MAX_WASM_LOGS_PER_CALL - 1) as usize
        );

        // Clean up global logging state.
        greencam_core::logging::set_channel_enabled(LogChannel::PluginGuest, false);
        greencam_core::logging::set_enabled(false);
    }
}
