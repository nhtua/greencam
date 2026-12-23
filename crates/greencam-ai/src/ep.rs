//! `ort 2.0.0-rc.15` execution provider builder chain (`AM-28`).
//!
//! # Verified `ort 2.0.0-rc.15` Spike Notes (Task 1, MSRV 1.92, `load-dynamic`)
//!
//! * **Feature flags (`crates/greencam-ai/Cargo.toml`):**
//!   `ort = { version = "=2.0.0-rc.15", default-features = false, features = ["std", "api-29",
//!   "load-dynamic", "tensorrt", "cuda", "coreml", "directml", "openvino", "xnnpack", "webgpu"] }`
//!   * Default `ort` features pull in `tls-native` (`openssl-sys` / `native-tls`), `ndarray`,
//!     `tracing`, and `download-binaries`. Disabling default features and enabling `load-dynamic`
//!     sets `ort-sys/disable-linking` (zero OpenSSL, zero build-time binary downloads, all EP
//!     builder types compile cleanly together including `cuda` + `webgpu` because linking is
//!     deferred to runtime dynamic loading via `libloading`).
//!   * Runtime EP builder structs (`TensorRT`, `CUDA`, `CoreML`, `DirectML`, `OpenVINO`,
//!     `XNNPACK`, `WebGPU`) are **all feature-gated** behind their matching Cargo features;
//!     only `ep::CPU` is unconditional.
//! * **Verified `Session::builder` signature (API drift vs `02` §5 sketch):**
//!   * `Session::builder(environment: &ort::environment::Environment) -> ort::Result<SessionBuilder>`
//!     **requires** an `&Environment` argument (not 0 args).
//!   * Confirmed builder methods:
//!     * `.with_optimization_level(GraphOptimizationLevel::Level3)?`
//!     * `.with_intra_threads(1)?`
//!     * `.with_config_entry("session.intra_op.allow_spinning", "0")?`
//!     * `.with_execution_providers([...])?`
//!     * `.commit_from_file(model_path)?`
//! * **Verified EP builder methods (`AM-28` order + `02` #11, #15, #20):**
//!   * `ep::TensorRT::default().with_engine_cache(true).with_engine_cache_path(dir).build()`
//!   * `ep::CUDA::default().build()`
//!   * `ep::CoreML::default().with_subgraphs(true).with_model_format(ep::coreml::ModelFormat::MLProgram).with_static_input_shapes(true).with_compute_units(ep::coreml::ComputeUnits::CPUAndNeuralEngine).build()`
//!     (note: `with_subgraphs` takes a `bool`, NOT 0 args).
//!   * `ep::DirectML::default().build()` (maintenance mode on Windows).
//!   * `ep::OpenVINO::default().build()` (legacy built-in EP deprecated upstream in favor of
//!     `onnxruntime-ep-openvino` plugin EP; plugin library probe exposed on `EpChainConfig`).
//!   * `ep::XNNPACK::default().with_intra_op_num_threads(NonZeroUsize).build()`
//!     (note: takes `std::num::NonZeroUsize`, NOT `usize`).
//!   * `ep::WebGPU::default().build()` (compiles cleanly; frozen 7-variant `EpName` is kept
//!     intact in M6 per `02` #15 — adding `EpName::WebGpu` requires a future AM-28 amendment).
//!   * `ep::CPU::default().build()` (unconditional).
//!   * `ExecutionProvider::is_available()` is an **associated function** (`ep::TensorRT::is_available()`),
//!     NOT a `&self` method.
//! * **Verified `IoBinding` signatures (`02` #6):**
//!   * `let mut binding = session.create_binding()?;`
//!   * `binding.bind_input("src", &tensor_ref)?;`
//!   * `binding.bind_output("pha", tensor_ref_mut)?;`
//!   * `let outputs = session.run_binding(&binding)?;`
//! * **Dynamic runtime note:** With `load-dynamic`, real model execution requires loading an
//!   ONNX Runtime shared library (`ORT_DYLIB_PATH` or `ort::init_from(...)`). Prebuilt
//!   `ort-artifacts` binaries are not downloaded at build time, keeping `cargo test` offline and
//!   avoiding `cuda`/`webgpu` link-time conflicts.
//! * **OpenVINO / TensorRT / MSRV:** Verified under `rustc 1.100.0` with workspace
//!   `rust-version = "1.92"`. `Cargo.lock` license audit confirms zero GPL-only/AGPL crates
//!   (only dual-licensed `r-efi`: `MIT OR Apache-2.0 OR LGPL-2.1-or-later`, and `self_cell`:
//!   `Apache-2.0 OR GPL-2.0-only`).

use std::borrow::Cow;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use greencam_core::{EpName, PipelineError};
use ort::environment::Environment;
use ort::ep::{self, ExecutionProvider, ExecutionProviderDispatch};
use ort::session::builder::GraphOptimizationLevel;
use ort::session::Session;

/// Configuration for building an `ort::session::Session` along the frozen `AM-28` EP chain.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EpChainConfig {
    /// Directory for persistent TensorRT engine cache (`02` #11, OS app-cache `trt-cache/`).
    pub trt_cache_dir: Option<PathBuf>,
    /// When `true`, skips all GPU EPs and runs `Xnnpack -> Cpu` (`M-C1` fallback).
    pub cpu_only: bool,
    /// Thread count handed to XNNPACK's internal threadpool (physical cores preferred).
    pub xnnpack_threads: NonZeroUsize,
    /// Optional path to standalone `onnxruntime-ep-openvino` plugin shared library (`02` #20).
    pub openvino_plugin_path: Option<PathBuf>,
    /// Optional user/test EP override hoisted to the front of the chain.
    pub preferred_ep_override: Option<EpName>,
}

impl Default for EpChainConfig {
    fn default() -> Self {
        let cores = std::thread::available_parallelism().unwrap_or(NonZeroUsize::MIN);
        Self {
            trt_cache_dir: None,
            cpu_only: false,
            xnnpack_threads: cores,
            openvino_plugin_path: None,
            preferred_ep_override: None,
        }
    }
}

impl EpChainConfig {
    /// Returns the CPU-only fallback profile (`Xnnpack -> Cpu`) used for `M-C1`.
    pub fn cpu_fallback() -> Self {
        Self {
            cpu_only: true,
            ..Self::default()
        }
    }

    /// Returns `1` so ORT's intra-op pool does not contend with XNNPACK's internal threadpool.
    pub const fn effective_intra_threads(&self) -> usize {
        1
    }

    /// Disables ORT intra-op busy-spinning when XNNPACK is present in the EP chain.
    pub const fn effective_allow_spinning(&self) -> &'static str {
        "0"
    }

    /// Returns the ordered EP registration list matching `AM-28`.
    /// `EpName::Cpu` is always retained as the terminal fallback.
    pub fn provider_order(&self) -> Vec<EpName> {
        if self.cpu_only {
            return vec![EpName::Xnnpack, EpName::Cpu];
        }

        let mut order = Vec::with_capacity(EpName::PREFERENCE_CHAIN.len());
        if let Some(preferred) = self.preferred_ep_override {
            if preferred != EpName::Cpu {
                order.push(preferred);
            }
        }
        for ep in EpName::PREFERENCE_CHAIN {
            if !order.contains(&ep) {
                order.push(ep);
            }
        }
        order
    }

    /// Probes whether a configured standalone OpenVINO plugin library exists on disk (`02` #20).
    pub fn openvino_plugin_probe(&self) -> Option<&Path> {
        self.openvino_plugin_path
            .as_deref()
            .filter(|path| path.is_file())
    }
}

/// Resolved threadpool and provider settings derived from [`EpChainConfig`] before calling ORT.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionThreadConfig {
    pub intra_threads: usize,
    pub allow_spinning: &'static str,
    pub xnnpack_threads: NonZeroUsize,
    pub engine_cache_dir: Option<PathBuf>,
    pub provider_order: Vec<EpName>,
}

impl SessionThreadConfig {
    /// Derives exact ORT session options from `cfg` without invoking the native runtime.
    pub fn from_chain_config(cfg: &EpChainConfig) -> Self {
        Self {
            intra_threads: cfg.effective_intra_threads(),
            allow_spinning: cfg.effective_allow_spinning(),
            xnnpack_threads: cfg.xnnpack_threads,
            engine_cache_dir: if cfg.cpu_only {
                None
            } else {
                cfg.trt_cache_dir.clone()
            },
            provider_order: cfg.provider_order(),
        }
    }
}

/// Availability status for one execution provider in the linked/loaded ONNX Runtime binary.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EpAvailabilityEntry {
    pub ep: EpName,
    pub available: bool,
    pub detail: Option<String>,
}

/// Runtime probe report across all execution providers in `EpName::PREFERENCE_CHAIN`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EpAvailabilityReport {
    pub entries: [EpAvailabilityEntry; 10],
}

impl EpAvailabilityReport {
    /// Queries each execution provider's availability in `AM-28` preference order.
    pub fn probe() -> Self {
        let entries = EpName::PREFERENCE_CHAIN.map(|ep| match ep_is_available(ep) {
            Ok(available) => EpAvailabilityEntry {
                ep,
                available,
                detail: None,
            },
            Err(err) => EpAvailabilityEntry {
                ep,
                available: false,
                detail: Some(err.to_string()),
            },
        });
        Self { entries }
    }

    /// Returns whether `ep` was reported available by the runtime.
    pub fn is_available(&self, ep: EpName) -> bool {
        self.entries
            .iter()
            .find(|entry| entry.ep == ep)
            .is_some_and(|entry| entry.available)
    }

    /// Returns the first available EP respecting `cpu_only`, falling back to [`EpName::Cpu`].
    pub fn first_available(&self, cpu_only: bool) -> EpName {
        for entry in &self.entries {
            if cpu_only && !is_cpu_ep(entry.ep) {
                continue;
            }
            if entry.available {
                return entry.ep;
            }
        }
        EpName::Cpu
    }
}

/// Returns `true` for CPU execution providers (`Xnnpack` or `Cpu`).
pub const fn is_cpu_ep(ep: EpName) -> bool {
    matches!(ep, EpName::Xnnpack | EpName::Cpu)
}

/// Queries `ort::ep::*::is_available()` for a single [`EpName`].
pub fn ep_is_available(ep: EpName) -> ort::Result<bool> {
    match ep {
        EpName::TensorRt => ep::TensorRT::is_available(),
        EpName::Cuda => ep::CUDA::is_available(),
        EpName::MiGraphX => ep::MIGraphX::is_available(),
        EpName::Rocm => ep::ROCm::is_available(),
        EpName::CoreMl => ep::CoreML::is_available(),
        EpName::DirectMl => ep::DirectML::is_available(),
        EpName::OpenVino => ep::OpenVINO::is_available(),
        EpName::WebGpu => ep::WebGPU::is_available(),
        EpName::Xnnpack => ep::XNNPACK::is_available(),
        EpName::Cpu => ep::CPU::is_available(),
    }
}

fn dispatch_for_ep(ep: EpName, cfg: &EpChainConfig) -> ExecutionProviderDispatch {
    match ep {
        EpName::TensorRt => {
            let mut trt = ep::TensorRT::default();
            if let Some(dir) = &cfg.trt_cache_dir {
                trt = trt
                    .with_engine_cache(true)
                    .with_engine_cache_path(dir.to_string_lossy().into_owned());
            } else {
                trt = trt.with_engine_cache(false);
            }
            trt.build()
        }
        EpName::Cuda => ep::CUDA::default().build(),
        EpName::MiGraphX => ep::MIGraphX::default().build(),
        EpName::Rocm => ep::ROCm::default().build(),
        EpName::CoreMl => ep::CoreML::default()
            .with_subgraphs(true)
            .with_model_format(ep::coreml::ModelFormat::MLProgram)
            .with_static_input_shapes(true)
            .with_compute_units(ep::coreml::ComputeUnits::CPUAndNeuralEngine)
            .build(),
        EpName::DirectMl => ep::DirectML::default().build(),
        EpName::OpenVino => ep::OpenVINO::default().build(),
        EpName::WebGpu => ep::WebGPU::default().build(),
        EpName::Xnnpack => ep::XNNPACK::default()
            .with_intra_op_num_threads(cfg.xnnpack_threads)
            .build(),
        EpName::Cpu => ep::CPU::default().build(),
    }
}

/// Initializes the global ONNX Runtime environment without panicking when
/// `ORT_DYLIB_PATH` is unset or `libonnxruntime` is missing under `load-dynamic`.
///
/// Always prefers `ORT_DYLIB_PATH` (if set and non-empty), otherwise tries the
/// platform default library name (`libonnxruntime.so` / `.dylib` / `.dll`).
pub fn init_environment() -> Result<Environment, PipelineError> {
    let env_path = std::env::var_os("ORT_DYLIB_PATH").filter(|v| !v.is_empty());
    let default_name = format!(
        "{}onnxruntime{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    );
    let path = env_path.map_or_else(|| PathBuf::from(&default_name), PathBuf::from);
    init_environment_from(&path)
}

static ORT_ENV: OnceLock<Environment> = OnceLock::new();

/// Initializes (or returns the cached) global ONNX Runtime environment from an explicit
/// shared library `path`, returning [`PipelineError::ModelLoadFailed`] instead of panicking
/// if loading fails.
///
/// ONNX Runtime permits only one `Environment` per process; caching prevents duplicate
/// creation across the startup EP probe, model loads, and retries.
pub fn init_environment_from(path: &Path) -> Result<Environment, PipelineError> {
    if let Some(env) = ORT_ENV.get() {
        return Ok(env.clone());
    }
    let env = ort::init_from(path)
        .map_err(|err| {
            PipelineError::ModelLoadFailed(Cow::Owned(format!(
                "ONNX Runtime library ({}) could not be loaded: {err} — install onnxruntime or set ORT_DYLIB_PATH",
                path.display()
            )))
        })?
        .build()
        .map_err(map_load_err)?;
    Ok(ORT_ENV.get_or_init(|| env).clone())
}

/// Builds an `ort::session::Session` registering execution providers in exact `AM-28` order.
///
/// Returns the committed session and the highest-priority provider reported available by the
/// loaded ONNX Runtime binary.
pub fn build_session(
    env: &Environment,
    model_path: &Path,
    cfg: &EpChainConfig,
) -> Result<(Session, EpName), PipelineError> {
    let thread_cfg = SessionThreadConfig::from_chain_config(cfg);
    let dispatches: Vec<ExecutionProviderDispatch> = thread_cfg
        .provider_order
        .iter()
        .map(|&ep| dispatch_for_ep(ep, cfg))
        .collect();

    let session = Session::builder(env)
        .map_err(map_load_err)?
        .with_optimization_level(GraphOptimizationLevel::Level3)
        .map_err(map_load_err)?
        .with_intra_threads(thread_cfg.intra_threads)
        .map_err(map_load_err)?
        .with_config_entry("session.intra_op.allow_spinning", thread_cfg.allow_spinning)
        .map_err(map_load_err)?
        .with_execution_providers(dispatches)
        .map_err(map_load_err)?
        .commit_from_file(model_path)
        .map_err(map_load_err)?;

    let selected_ep = thread_cfg
        .provider_order
        .iter()
        .copied()
        .find(|&ep| ep_is_available(ep).unwrap_or(false))
        .unwrap_or(EpName::Cpu);

    Ok((session, selected_ep))
}

fn map_load_err<R>(err: ort::Error<R>) -> PipelineError {
    PipelineError::ModelLoadFailed(Cow::Owned(err.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ort::value::{TensorRef, TensorRefMut};

    #[test]
    fn default_chain_matches_exact_am28_order_and_xnnpack_thread_policy() {
        let cfg = EpChainConfig {
            trt_cache_dir: Some(PathBuf::from("/tmp/trt-cache")),
            xnnpack_threads: NonZeroUsize::new(4).expect("non-zero"),
            ..EpChainConfig::default()
        };
        let derived = SessionThreadConfig::from_chain_config(&cfg);
        assert_eq!(derived.intra_threads, 1);
        assert_eq!(derived.allow_spinning, "0");
        assert_eq!(derived.xnnpack_threads.get(), 4);
        assert_eq!(derived.engine_cache_dir, cfg.trt_cache_dir);
        assert_eq!(derived.provider_order, EpName::PREFERENCE_CHAIN);
    }

    #[test]
    fn cpu_fallback_skips_gpu_eps_and_disables_trt_cache() {
        let mut cfg = EpChainConfig::cpu_fallback();
        cfg.trt_cache_dir = Some(PathBuf::from("/tmp/trt-cache"));
        let derived = SessionThreadConfig::from_chain_config(&cfg);
        assert_eq!(derived.intra_threads, 1);
        assert_eq!(derived.allow_spinning, "0");
        assert_eq!(derived.engine_cache_dir, None);
        assert_eq!(derived.provider_order, vec![EpName::Xnnpack, EpName::Cpu]);
    }

    #[test]
    fn preferred_ep_override_hoists_without_duplicates_and_keeps_cpu_last() {
        let cfg = EpChainConfig {
            preferred_ep_override: Some(EpName::DirectMl),
            ..EpChainConfig::default()
        };
        let order = cfg.provider_order();
        assert_eq!(order[0], EpName::DirectMl);
        assert_eq!(order.last().copied(), Some(EpName::Cpu));
        assert_eq!(order.len(), EpName::PREFERENCE_CHAIN.len());
    }

    #[test]
    fn availability_report_selects_first_available_respecting_cpu_only() {
        let report = EpAvailabilityReport {
            entries: EpName::PREFERENCE_CHAIN.map(|ep| EpAvailabilityEntry {
                ep,
                available: matches!(ep, EpName::Cuda | EpName::Xnnpack | EpName::Cpu),
                detail: None,
            }),
        };
        assert!(report.is_available(EpName::Cuda));
        assert!(!report.is_available(EpName::TensorRt));
        assert_eq!(report.first_available(false), EpName::Cuda);
        assert_eq!(report.first_available(true), EpName::Xnnpack);
        assert!(!is_cpu_ep(EpName::Cuda));
        assert!(is_cpu_ep(EpName::Xnnpack));
        assert!(is_cpu_ep(EpName::Cpu));
    }

    #[test]
    fn init_environment_from_missing_dylib_errors_without_panicking() {
        let err = init_environment_from(Path::new("/nonexistent/libonnxruntime.so"))
            .expect_err("missing dylib must return Err, not panic");
        assert!(matches!(err, PipelineError::ModelLoadFailed(_)));
        assert!(err.to_string().contains("ORT_DYLIB_PATH"));
    }

    #[test]
    fn openvino_plugin_probe_checks_existing_file() {
        let cfg = EpChainConfig {
            openvino_plugin_path: Some(PathBuf::from("/nonexistent/libopenvino_ep.so")),
            ..EpChainConfig::default()
        };
        assert!(cfg.openvino_plugin_probe().is_none());
    }

    #[allow(dead_code)]
    fn probe_io_binding_and_builder(
        env: &Environment,
        model_path: &Path,
        session: &mut Session,
        data: &[f32],
    ) -> ort::Result<()> {
        let threads = NonZeroUsize::new(4).expect("non-zero");
        let _trt_avail: ort::Result<bool> = ep::TensorRT::is_available();
        let _session = Session::builder(env)?
            .with_optimization_level(GraphOptimizationLevel::Level3)?
            .with_intra_threads(1)?
            .with_config_entry("session.intra_op.allow_spinning", "0")?
            .with_execution_providers([
                ep::TensorRT::default()
                    .with_engine_cache(true)
                    .with_engine_cache_path("/tmp/trt-cache")
                    .build(),
                ep::CUDA::default().build(),
                ep::CoreML::default()
                    .with_subgraphs(true)
                    .with_model_format(ep::coreml::ModelFormat::MLProgram)
                    .with_static_input_shapes(true)
                    .with_compute_units(ep::coreml::ComputeUnits::CPUAndNeuralEngine)
                    .build(),
                ep::DirectML::default().build(),
                ep::OpenVINO::default().build(),
                ep::XNNPACK::default()
                    .with_intra_op_num_threads(threads)
                    .build(),
                ep::WebGPU::default().build(),
                ep::CPU::default().build(),
            ])?
            .commit_from_file(model_path)?;

        let mut binding = session.create_binding()?;
        let tensor = TensorRef::from_array_view(([1usize, 3, 256, 256], data))?;
        binding.bind_input("src", &tensor)?;
        let mut out_buf = vec![0.0f32; 256 * 256];
        let out_tensor =
            TensorRefMut::from_array_view_mut(([1usize, 1, 256, 256], &mut out_buf[..]))?;
        binding.bind_output("pha", out_tensor)?;
        let _outputs = session.run_binding(&binding)?;
        Ok(())
    }
}
