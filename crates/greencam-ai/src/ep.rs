//! `ort 2.0.0-rc.15` execution provider builder chain (`AM-28`).
//!
//! # Verified `ort 2.0.0-rc.15` Spike Notes (Task 1, MSRV 1.92, `load-dynamic`)
//!
//! * **Feature flags (`crates/greencam-ai/Cargo.toml`):**
//!   `ort = { version = "=2.0.0-rc.15", default-features = false, features = ["std", "api-31",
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
//!     `onnxruntime-ep-openvino` plugin EP; verify plugin library registration in Task 2 / M6).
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

#[cfg(test)]
mod ort_api_probe {
    use std::num::NonZeroUsize;

    use ort::environment::Environment;
    use ort::ep::{self, ExecutionProvider};
    use ort::session::builder::GraphOptimizationLevel;
    use ort::session::Session;
    use ort::value::{TensorRef, TensorRefMut};

    #[allow(dead_code)]
    fn probe_builder_and_eps(env: &Environment, model_path: &std::path::Path) -> ort::Result<()> {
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
        Ok(())
    }

    #[allow(dead_code)]
    fn probe_io_binding(session: &mut Session, data: &[f32]) -> ort::Result<()> {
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
