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
use std::ffi::OsString;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use greencam_core::{EpName, PipelineError};
use ort::environment::Environment;
use ort::ep::{self, ExecutionProvider, ExecutionProviderDispatch};
use ort::session::builder::{AutoDevicePolicy, GraphOptimizationLevel};
use ort::session::Session;

/// Returns the default OS app-cache directory for compiled MIGraphX models.
pub fn default_migraphx_cache_dir() -> Option<PathBuf> {
    directories::ProjectDirs::from(
        greencam_core::APP_DIRS_ID.0,
        greencam_core::APP_DIRS_ID.1,
        greencam_core::APP_DIRS_ID.2,
    )
    .map(|d| d.cache_dir().join("migraphx-cache"))
}

/// Returns the default OS app-cache directory for compiled CoreML models (AI-4).
pub fn default_coreml_cache_dir() -> Option<PathBuf> {
    directories::ProjectDirs::from(
        greencam_core::APP_DIRS_ID.0,
        greencam_core::APP_DIRS_ID.1,
        greencam_core::APP_DIRS_ID.2,
    )
    .map(|d| d.cache_dir().join("coreml-cache"))
}

/// Returns `<base>/<first 16 hex digits of the model's SHA-256>`, the CoreML cache dir for
/// `model_path`, or `None` when the model cannot be read.
///
/// ORT 1.32 keys its CoreML cache by `COREML_CACHE_KEY` model metadata, else by a hash of the
/// model path, and never checks that the cached compile still matches the file
/// (`coreml_provider_factory.h`). Keying the directory by content makes a replaced model
/// recompile instead of loading a stale compile. Directories of replaced models are not removed.
/// MLProgram and NeuralNetwork compiles do not collide: ORT stores them in separate
/// `<n>_dynamic_mlprogram` and `<n>_dynamic_nn` subdirectories.
fn coreml_cache_dir_for(base: &Path, model_path: &Path) -> Option<PathBuf> {
    use sha2::{Digest, Sha256};
    let mut file = File::open(model_path).ok()?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let key: String = digest[..8].iter().map(|b| format!("{b:02x}")).collect();
    Some(base.join(key))
}

/// Returns the default thread count for MIGraphX parallel GPU compilation
/// (at least 50% of available logical CPUs, minimum 1).
pub fn default_migraphx_compile_threads() -> usize {
    let cpus = std::thread::available_parallelism()
        .map(NonZeroUsize::get)
        .unwrap_or(1);
    cpus.div_ceil(2)
}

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
    /// Enable FP16 execution for MIGraphX EP.
    pub migraphx_fp16: bool,
    /// Device index for MIGraphX EP.
    pub migraphx_device_id: i32,
    /// Directory created for MIGraphX model cache before building a session.
    pub migraphx_cache_dir: Option<PathBuf>,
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
            migraphx_fp16: true,
            migraphx_device_id: 0,
            migraphx_cache_dir: default_migraphx_cache_dir(),
        }
    }
}

/// Detected weight/graph precision of an ONNX model file.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum OnnxPrecision {
    Fp32,
    Fp16,
    Bf16,
    Int8,
    Fp8,
    Int4,
}

impl OnnxPrecision {
    /// Human-readable precision label.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Fp32 => "fp32",
            Self::Fp16 => "fp16",
            Self::Bf16 => "bf16",
            Self::Int8 => "int8",
            Self::Fp8 => "fp8",
            Self::Int4 => "int4",
        }
    }
}

/// Summary of an ONNX file's header metadata inspected without loading weight payloads.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OnnxHeaderInfo {
    pub precision: OnnxPrecision,
    pub primary_input_elem_type: Option<u64>,
    pub primary_output_elem_type: Option<u64>,
    pub is_rvm_graph: bool,
    pub is_ben3_graph: bool,
}

/// Human-readable label for an ONNX `TensorProto.DataType` enum value.
pub const fn onnx_elem_type_label(elem_type: u64) -> &'static str {
    match elem_type {
        1 => "FP32",
        2 => "UINT8",
        3 => "INT8",
        4 => "UINT16",
        5 => "INT16",
        6 => "INT32",
        7 => "INT64",
        9 => "BOOL",
        10 => "FP16",
        11 => "FP64",
        16 => "BF16",
        17..=20 => "FP8",
        21..=22 => "INT4",
        23 => "FP4",
        _ => "unsupported",
    }
}

#[derive(Default)]
struct OnnxPrecisionCounts {
    has_int8_quant_ops: bool,
    has_int4_quant_ops: bool,
    fp32_elems: u64,
    fp16_elems: u64,
    bf16_elems: u64,
    int8_elems: u64,
    fp8_elems: u64,
    int4_elems: u64,
    io_fp32: u64,
    io_fp16: u64,
    io_bf16: u64,
    io_int8: u64,
    io_fp8: u64,
    io_int4: u64,
    input_count: usize,
    has_r1i_input: bool,
    has_ben3_rope: bool,
    has_ben3_mask_heads: bool,
    primary_input_elem_type: Option<u64>,
    primary_output_elem_type: Option<u64>,
}

impl OnnxPrecisionCounts {
    fn resolve(&self) -> Option<OnnxPrecision> {
        let float_total = self
            .fp32_elems
            .saturating_add(self.fp16_elems)
            .saturating_add(self.bf16_elems);
        if self.has_int4_quant_ops || (self.int4_elems > 0 && self.int4_elems >= float_total) {
            return Some(OnnxPrecision::Int4);
        }
        if self.fp8_elems > 0 && self.fp8_elems >= float_total {
            return Some(OnnxPrecision::Fp8);
        }
        if self.has_int8_quant_ops || (self.int8_elems > 0 && self.int8_elems > float_total) {
            return Some(OnnxPrecision::Int8);
        }
        if self.fp16_elems > 0
            && self.fp16_elems >= self.fp32_elems
            && self.fp16_elems >= self.bf16_elems
        {
            return Some(OnnxPrecision::Fp16);
        }
        if self.bf16_elems > 0 && self.bf16_elems >= self.fp32_elems {
            return Some(OnnxPrecision::Bf16);
        }
        if self.fp32_elems > 0 {
            return Some(OnnxPrecision::Fp32);
        }
        if self.io_int4 > 0 {
            return Some(OnnxPrecision::Int4);
        }
        if self.io_fp8 > 0 {
            return Some(OnnxPrecision::Fp8);
        }
        if self.io_int8 > 0 && self.io_int8 >= self.io_fp32 && self.io_int8 >= self.io_fp16 {
            return Some(OnnxPrecision::Int8);
        }
        if self.io_fp16 > 0 && self.io_fp16 >= self.io_fp32 && self.io_fp16 >= self.io_bf16 {
            return Some(OnnxPrecision::Fp16);
        }
        if self.io_bf16 > 0 && self.io_bf16 >= self.io_fp32 {
            return Some(OnnxPrecision::Bf16);
        }
        if self.io_fp32 > 0 {
            return Some(OnnxPrecision::Fp32);
        }
        None
    }
}

fn read_pb_varint(file: &mut File, pos: &mut u64, end: u64) -> Option<u64> {
    let mut result = 0u64;
    let mut shift = 0u32;
    let mut byte = [0u8; 1];
    while *pos < end && shift < 70 {
        file.read_exact(&mut byte).ok()?;
        *pos += 1;
        let b = byte[0];
        if shift == 63 && b > 1 {
            return None;
        }
        result |= u64::from(b & 0x7f) << shift;
        if b & 0x80 == 0 {
            return Some(result);
        }
        shift += 7;
    }
    None
}

fn skip_pb_field(file: &mut File, wire: u64, pos: &mut u64, end: u64) -> Option<()> {
    let skip_len = match wire {
        0 => {
            read_pb_varint(file, pos, end)?;
            return Some(());
        }
        1 => 8u64,
        2 => read_pb_varint(file, pos, end)?,
        5 => 4u64,
        _ => return None,
    };
    if skip_len > end.saturating_sub(*pos) {
        return None;
    }
    *pos += skip_len;
    file.seek(SeekFrom::Start(*pos)).ok()?;
    Some(())
}

fn read_pb_len_end(file: &mut File, pos: &mut u64, end: u64) -> Option<u64> {
    let len = read_pb_varint(file, pos, end)?;
    if len > end.saturating_sub(*pos) {
        return None;
    }
    Some(*pos + len)
}

fn is_int8_quant_op_type(op_type: &str) -> bool {
    op_type.starts_with("QLinear")
        || matches!(
            op_type,
            "QuantizeLinear"
                | "DequantizeLinear"
                | "DynamicQuantizeLinear"
                | "ConvInteger"
                | "MatMulInteger"
        )
}

fn is_int4_quant_op_type(op_type: &str) -> bool {
    matches!(op_type, "MatMulNBits" | "MatMul4Bits")
}

fn mark_ben3_marker(name: &str, counts: &mut OnnxPrecisionCounts) {
    if name.contains("rope_embeddings") {
        counts.has_ben3_rope = true;
    }
    if name.contains("mask_heads") {
        counts.has_ben3_mask_heads = true;
    }
}

fn scan_node_proto(
    file: &mut File,
    pos: &mut u64,
    end: u64,
    counts: &mut OnnxPrecisionCounts,
) -> Option<()> {
    while *pos < end {
        let tag = read_pb_varint(file, pos, end)?;
        let field = tag >> 3;
        let wire = tag & 0x7;
        if (field == 3 || field == 4) && wire == 2 {
            let len = read_pb_varint(file, pos, end)?;
            if len > end.saturating_sub(*pos) {
                return None;
            }
            if len <= 128 {
                let mut buf = [0u8; 128];
                let n = len as usize;
                file.read_exact(&mut buf[..n]).ok()?;
                *pos += len;
                if let Ok(text) = std::str::from_utf8(&buf[..n]) {
                    if field == 3 {
                        mark_ben3_marker(text, counts);
                    } else if is_int4_quant_op_type(text) {
                        counts.has_int4_quant_ops = true;
                    } else if is_int8_quant_op_type(text) {
                        counts.has_int8_quant_ops = true;
                    }
                }
            } else {
                *pos += len;
                file.seek(SeekFrom::Start(*pos)).ok()?;
            }
        } else {
            skip_pb_field(file, wire, pos, end)?;
        }
    }
    Some(())
}

fn scan_tensor_proto(
    file: &mut File,
    pos: &mut u64,
    end: u64,
    counts: &mut OnnxPrecisionCounts,
) -> Option<()> {
    let mut data_type = 0u64;
    let mut elems = 1u64;
    while *pos < end {
        let tag = read_pb_varint(file, pos, end)?;
        let field = tag >> 3;
        let wire = tag & 0x7;
        match (field, wire) {
            (1, 0) => {
                let dim = read_pb_varint(file, pos, end)?;
                elems = elems.saturating_mul(dim);
            }
            (1, 2) => {
                let sub_end = read_pb_len_end(file, pos, end)?;
                while *pos < sub_end {
                    let dim = read_pb_varint(file, pos, sub_end)?;
                    elems = elems.saturating_mul(dim);
                }
            }
            (2, 0) => {
                data_type = read_pb_varint(file, pos, end)?;
            }
            (8, 2) => {
                let len = read_pb_varint(file, pos, end)?;
                if len > end.saturating_sub(*pos) {
                    return None;
                }
                if len <= 128 {
                    let mut buf = [0u8; 128];
                    let n = len as usize;
                    file.read_exact(&mut buf[..n]).ok()?;
                    *pos += len;
                    if let Ok(name) = std::str::from_utf8(&buf[..n]) {
                        mark_ben3_marker(name, counts);
                    }
                } else {
                    *pos += len;
                    file.seek(SeekFrom::Start(*pos)).ok()?;
                }
            }
            _ => skip_pb_field(file, wire, pos, end)?,
        }
    }
    match data_type {
        1 => counts.fp32_elems = counts.fp32_elems.saturating_add(elems),
        2 | 3 => counts.int8_elems = counts.int8_elems.saturating_add(elems),
        10 => counts.fp16_elems = counts.fp16_elems.saturating_add(elems),
        16 => counts.bf16_elems = counts.bf16_elems.saturating_add(elems),
        17..=20 => counts.fp8_elems = counts.fp8_elems.saturating_add(elems),
        21..=28 => counts.int4_elems = counts.int4_elems.saturating_add(elems),
        _ => {}
    }
    Some(())
}

fn scan_value_info_proto(
    file: &mut File,
    pos: &mut u64,
    end: u64,
    is_input: bool,
    counts: &mut OnnxPrecisionCounts,
) -> Option<()> {
    if is_input {
        counts.input_count = counts.input_count.saturating_add(1);
    }
    while *pos < end {
        let tag = read_pb_varint(file, pos, end)?;
        let field = tag >> 3;
        let wire = tag & 0x7;
        if field == 1 && wire == 2 && is_input {
            let len = read_pb_varint(file, pos, end)?;
            if len > end.saturating_sub(*pos) {
                return None;
            }
            if len <= 64 {
                let mut buf = [0u8; 64];
                let n = len as usize;
                file.read_exact(&mut buf[..n]).ok()?;
                *pos += len;
                if &buf[..n] == b"r1i" {
                    counts.has_r1i_input = true;
                }
            } else {
                *pos += len;
                file.seek(SeekFrom::Start(*pos)).ok()?;
            }
        } else if field == 2 && wire == 2 {
            let type_end = read_pb_len_end(file, pos, end)?;
            while *pos < type_end {
                let t_tag = read_pb_varint(file, pos, type_end)?;
                let t_field = t_tag >> 3;
                let t_wire = t_tag & 0x7;
                if t_field == 1 && t_wire == 2 {
                    let tensor_end = read_pb_len_end(file, pos, type_end)?;
                    while *pos < tensor_end {
                        let tt_tag = read_pb_varint(file, pos, tensor_end)?;
                        let tt_field = tt_tag >> 3;
                        let tt_wire = tt_tag & 0x7;
                        if tt_field == 1 && tt_wire == 0 {
                            let elem_type = read_pb_varint(file, pos, tensor_end)?;
                            if elem_type != 0 {
                                if is_input && counts.primary_input_elem_type.is_none() {
                                    counts.primary_input_elem_type = Some(elem_type);
                                } else if !is_input && counts.primary_output_elem_type.is_none() {
                                    counts.primary_output_elem_type = Some(elem_type);
                                }
                            }
                            match elem_type {
                                1 => counts.io_fp32 += 1,
                                2 | 3 => counts.io_int8 += 1,
                                10 => counts.io_fp16 += 1,
                                16 => counts.io_bf16 += 1,
                                17..=20 => counts.io_fp8 += 1,
                                21..=28 => counts.io_int4 += 1,
                                _ => {}
                            }
                        } else {
                            skip_pb_field(file, tt_wire, pos, tensor_end)?;
                        }
                    }
                } else {
                    skip_pb_field(file, t_wire, pos, type_end)?;
                }
            }
        } else {
            skip_pb_field(file, wire, pos, end)?;
        }
    }
    Some(())
}

/// Inspects an ONNX file's protobuf headers without loading weight payloads to detect its
/// effective precision and primary I/O tensor dtypes. Returns `None` if unreadable or not
/// a valid ONNX protobuf.
pub fn inspect_onnx_header(model_path: &Path) -> Option<OnnxHeaderInfo> {
    let mut file = File::open(model_path).ok()?;
    let file_len = file.metadata().ok()?.len();
    if file_len == 0 {
        return None;
    }
    let mut pos = 0u64;
    let mut counts = OnnxPrecisionCounts::default();
    let mut saw_graph = false;

    while pos < file_len {
        let tag = read_pb_varint(&mut file, &mut pos, file_len)?;
        let field = tag >> 3;
        let wire = tag & 0x7;
        if field == 7 && wire == 2 {
            saw_graph = true;
            let graph_end = read_pb_len_end(&mut file, &mut pos, file_len)?;
            while pos < graph_end {
                let g_tag = read_pb_varint(&mut file, &mut pos, graph_end)?;
                let g_field = g_tag >> 3;
                let g_wire = g_tag & 0x7;
                match (g_field, g_wire) {
                    (1, 2) => {
                        let sub_end = read_pb_len_end(&mut file, &mut pos, graph_end)?;
                        scan_node_proto(&mut file, &mut pos, sub_end, &mut counts)?;
                    }
                    (5, 2) => {
                        let sub_end = read_pb_len_end(&mut file, &mut pos, graph_end)?;
                        scan_tensor_proto(&mut file, &mut pos, sub_end, &mut counts)?;
                    }
                    (11, 2) => {
                        let sub_end = read_pb_len_end(&mut file, &mut pos, graph_end)?;
                        scan_value_info_proto(&mut file, &mut pos, sub_end, true, &mut counts)?;
                    }
                    (12, 2) => {
                        let sub_end = read_pb_len_end(&mut file, &mut pos, graph_end)?;
                        scan_value_info_proto(&mut file, &mut pos, sub_end, false, &mut counts)?;
                    }
                    _ => skip_pb_field(&mut file, g_wire, &mut pos, graph_end)?,
                }
            }
        } else {
            skip_pb_field(&mut file, wire, &mut pos, file_len)?;
        }
    }

    let precision = saw_graph.then(|| counts.resolve()).flatten()?;
    Some(OnnxHeaderInfo {
        precision,
        primary_input_elem_type: counts.primary_input_elem_type,
        primary_output_elem_type: counts.primary_output_elem_type,
        is_rvm_graph: counts.has_r1i_input || counts.input_count == 6,
        is_ben3_graph: counts.has_ben3_rope && counts.has_ben3_mask_heads,
    })
}

/// Returns `true` when ONNX Runtime initializes and reports `MIGraphX` EP available.
pub fn migraphx_ep_available() -> bool {
    init_environment().is_ok() && ep_is_available(EpName::MiGraphX).unwrap_or(false)
}

/// Inspects an ONNX file's protobuf headers without loading weight payloads to detect its
/// effective precision (`fp32`, `fp16`, `bf16`, `int8`, `fp8`, or `int4`). Returns `None`
/// if unreadable or not a valid ONNX protobuf.
pub fn detect_onnx_precision(model_path: &Path) -> Option<OnnxPrecision> {
    inspect_onnx_header(model_path).map(|info| info.precision)
}

impl EpChainConfig {
    /// Returns the default EP chain configured for `model_id` (disables MIGraphX FP16
    /// re-quantization on catalog entries already stored in FP16 to avoid double-quantization).
    pub fn for_model_id(model_id: &str) -> Self {
        let is_fp16 = crate::catalog::lookup_downloadable(model_id).is_some_and(|e| e.is_fp16);
        Self {
            migraphx_fp16: !is_fp16,
            ..Self::default()
        }
    }

    /// Returns the default EP chain configured for `model_id` and its on-disk `model_path`.
    ///
    /// Inspects the ONNX graph's actual weight/op precision so imported FP16, BF16, and INT8
    /// models are not double-quantized by MIGraphX FP16 mode. Falls back to
    /// [`Self::for_model_id`] when the file cannot be inspected.
    pub fn for_model_path(model_id: &str, model_path: &Path) -> Self {
        let migraphx_fp16 = match inspect_onnx_header(model_path) {
            Some(info) => info.precision == OnnxPrecision::Fp32,
            None => !crate::catalog::lookup_downloadable(model_id).is_some_and(|e| e.is_fp16),
        };
        Self {
            migraphx_fp16,
            ..Self::default()
        }
    }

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

    /// Returns `1` when XNNPACK is available so ORT's pool does not contend with it,
    /// otherwise hands `self.xnnpack_threads` to ORT's intra-op pool.
    pub fn effective_intra_threads_for(&self, xnnpack_available: bool) -> usize {
        if xnnpack_available {
            1
        } else {
            self.xnnpack_threads.get()
        }
    }

    /// Disables ORT intra-op busy-spinning when XNNPACK is present in the EP chain.
    pub const fn effective_allow_spinning(&self) -> &'static str {
        "0"
    }

    /// Disables ORT intra-op busy-spinning when XNNPACK is available, else enables it.
    pub const fn effective_allow_spinning_for(&self, xnnpack_available: bool) -> &'static str {
        if xnnpack_available {
            "0"
        } else {
            "1"
        }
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
        EpName::WebGpu => {
            if WEBGPU_PLUGIN_GPU_AVAILABLE.load(Ordering::Acquire) {
                Ok(true)
            } else {
                ep::WebGPU::is_available()
            }
        }
        EpName::Xnnpack => ep::XNNPACK::is_available(),
        EpName::Cpu => ep::CPU::is_available(),
    }
}

/// CoreML model format used by one session attempt (AI-7).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum CoreMlFormat {
    MlProgram,
    NeuralNetwork,
}

/// One `commit_from_file` attempt: the providers to register and the EP that builds the session.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct SessionAttempt {
    pub(crate) providers: Vec<EpName>,
    /// First available provider: the EP reported when this attempt commits.
    pub(crate) label: EpName,
    pub(crate) coreml_format: CoreMlFormat,
    /// Sets `AutoDevicePolicy::PreferCPU` so ORT cannot insert CoreML on its own (AI-6).
    pub(crate) prefer_cpu: bool,
}

impl SessionAttempt {
    /// Log suffix naming the CoreML model format when CoreML builds this attempt.
    const fn format_note(&self) -> &'static str {
        match (self.label, self.coreml_format) {
            (EpName::CoreMl, CoreMlFormat::MlProgram) => " (MLProgram)",
            (EpName::CoreMl, CoreMlFormat::NeuralNetwork) => " (NeuralNetwork)",
            _ => "",
        }
    }
}

/// Plans session attempts for `order` (AI-2, AI-6, AI-7).
///
/// Any chain led by a non-CPU EP gets one attempt per later available EP down to the CPU EP.
/// When CoreML leads, it also gets a retry with the NeuralNetwork format before falling back.
/// Attempts after the first set `prefer_cpu`: `ort` only logs a failed EP registration, and the
/// default `MaxEfficiency` policy would otherwise re-insert an earlier EP under another label.
pub(crate) fn session_attempts(
    order: &[EpName],
    cpu_only: bool,
    available: impl Fn(EpName) -> bool,
) -> Vec<SessionAttempt> {
    let label_of = |eps: &[EpName]| {
        eps.iter()
            .copied()
            .find(|&ep| available(ep))
            .unwrap_or(EpName::Cpu)
    };
    let first = SessionAttempt {
        providers: order.to_vec(),
        label: label_of(order),
        coreml_format: CoreMlFormat::MlProgram,
        prefer_cpu: cpu_only,
    };
    if is_cpu_ep(first.label) {
        return vec![first];
    }
    let mut attempts = vec![first.clone()];
    if first.label == EpName::CoreMl {
        attempts.push(SessionAttempt {
            coreml_format: CoreMlFormat::NeuralNetwork,
            ..first
        });
    }
    let mut head = first.label;
    while let Some(at) = order.iter().position(|&ep| ep == head) {
        let rest = &order[at + 1..];
        let label = label_of(rest);
        attempts.push(SessionAttempt {
            providers: rest.to_vec(),
            label,
            coreml_format: CoreMlFormat::MlProgram,
            prefer_cpu: true,
        });
        if is_cpu_ep(label) {
            break;
        }
        head = label;
    }
    attempts
}

/// Runs `build` for each attempt in order and returns the first session with its attempt's
/// label, or the last error.
fn commit_first_success<T>(
    attempts: &[SessionAttempt],
    mut build: impl FnMut(&SessionAttempt) -> Result<T, PipelineError>,
) -> Result<(T, EpName), PipelineError> {
    let mut last_err = PipelineError::ModelLoadFailed(Cow::Borrowed("no session attempts"));
    for (i, attempt) in attempts.iter().enumerate() {
        match build(attempt) {
            Ok(built) => return Ok((built, attempt.label)),
            Err(err) => {
                if let Some(next) = attempts.get(i + 1) {
                    greencam_core::gc_info!(
                        greencam_core::LogChannel::Ai,
                        "build_session: {}{} failed: {err}; trying {}{}",
                        attempt.label,
                        attempt.format_note(),
                        next.label,
                        next.format_note()
                    );
                }
                last_err = err;
            }
        }
    }
    Err(last_err)
}

#[derive(Clone, Copy)]
enum MiGraphXCacheMode<'a> {
    Load(&'a Path),
    Save(&'a Path),
}

/// Returns the deterministic compiled MIGraphX cache path (`.mxr`) for `model_path` and `cfg`.
pub fn migraphx_compiled_cache_path(
    cache_dir: &Path,
    model_path: &Path,
    cfg: &EpChainConfig,
) -> PathBuf {
    let stem = model_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("model");
    let fp16 = u8::from(cfg.migraphx_fp16);
    cache_dir.join(format!("{stem}.dev{}.fp{fp16}.mxr", cfg.migraphx_device_id))
}

fn is_fresh_cache_file(cache_path: &Path, model_path: &Path) -> bool {
    let (Ok(cache_meta), Ok(model_meta)) =
        (std::fs::metadata(cache_path), std::fs::metadata(model_path))
    else {
        return false;
    };
    if !cache_meta.is_file() || cache_meta.len() == 0 {
        return false;
    }
    match (cache_meta.modified(), model_meta.modified()) {
        (Ok(cache_mtime), Ok(model_mtime)) => cache_mtime >= model_mtime,
        _ => false,
    }
}

fn dispatch_for_ep(
    ep: EpName,
    cfg: &EpChainConfig,
    mgx_cache: Option<MiGraphXCacheMode<'_>>,
    coreml_format: CoreMlFormat,
    coreml_cache_dir: Option<&Path>,
) -> ExecutionProviderDispatch {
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
        EpName::MiGraphX => {
            let mut mgx = ep::MIGraphX::default()
                .with_device_id(cfg.migraphx_device_id)
                .with_fp16(cfg.migraphx_fp16);
            match mgx_cache {
                Some(MiGraphXCacheMode::Load(path)) => {
                    mgx = mgx.with_load_model(path.to_string_lossy());
                }
                Some(MiGraphXCacheMode::Save(path)) => {
                    mgx = mgx.with_save_model(path.to_string_lossy());
                }
                None => {}
            }
            mgx.build()
        }
        EpName::Rocm => ep::ROCm::default().build(),
        EpName::CoreMl => {
            let format = match coreml_format {
                CoreMlFormat::MlProgram => ep::coreml::ModelFormat::MLProgram,
                CoreMlFormat::NeuralNetwork => ep::coreml::ModelFormat::NeuralNetwork,
            };
            let mut coreml = ep::CoreML::default()
                .with_subgraphs(true)
                .with_model_format(format)
                .with_static_input_shapes(true)
                .with_compute_units(ep::coreml::ComputeUnits::CPUAndNeuralEngine);
            if let Some(dir) = coreml_cache_dir {
                coreml = coreml.with_model_cache_dir(dir.to_string_lossy());
            }
            coreml.build()
        }
        EpName::DirectMl => ep::DirectML::default().build(),
        EpName::OpenVino => ep::OpenVINO::default().build(),
        EpName::WebGpu => ep::WebGPU::default().build(),
        EpName::Xnnpack => ep::XNNPACK::default()
            .with_intra_op_num_threads(cfg.xnnpack_threads)
            .build(),
        EpName::Cpu => ep::CPU::default().build(),
    }
}

/// ONNX Runtime library found by the host (`greencam_io::onnxruntime_library_path()`),
/// set by the app at startup and after the Dependencies Installer (spec §7.4).
/// A value here, not an environment variable, so it can change after threads start.
static RUNTIME_LIBRARY_HINT: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Sets (or clears) the ONNX Runtime library hint used by [`init_environment`].
///
/// Only an `init_environment` that has not yet succeeded reads it: once ONNX
/// Runtime is loaded, the library and the global environment are fixed for
/// the process, so a later hint has no effect. A failed load leaves nothing
/// cached, so a hint set after an install makes the next attempt use it.
pub fn set_runtime_library_hint(path: Option<PathBuf>) {
    *RUNTIME_LIBRARY_HINT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = path;
}

/// The current [`set_runtime_library_hint`] value.
pub fn runtime_library_hint() -> Option<PathBuf> {
    RUNTIME_LIBRARY_HINT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

/// Whether [`init_environment`] may fall back to the bare platform library name
/// (e.g. `onnxruntime.dll`) when `ORT_DYLIB_PATH` and [`set_runtime_library_hint`]
/// are unset or missing. Disabled on Windows (`IO-4`) to avoid loading the inbox
/// `System32\onnxruntime.dll`.
static ALLOW_BARE_RUNTIME_NAME: AtomicBool = AtomicBool::new(true);

/// Enables or disables bare-name ONNX Runtime fallback in [`init_environment`].
pub fn set_allow_bare_runtime_name(allow: bool) {
    ALLOW_BARE_RUNTIME_NAME.store(allow, Ordering::Release);
}

/// Returns whether [`init_environment`] permits bare-name ONNX Runtime fallback.
pub fn allow_bare_runtime_name() -> bool {
    ALLOW_BARE_RUNTIME_NAME.load(Ordering::Acquire)
}

/// Set after [`init_environment_from`] registers the WebGPU plugin EP and detects
/// a `WebGpuExecutionProvider` GPU device on the `ort::Environment`.
static WEBGPU_PLUGIN_GPU_AVAILABLE: AtomicBool = AtomicBool::new(false);

fn has_webgpu_plugin_gpu(env: &Environment) -> bool {
    env.devices().any(|d| {
        d.hardware_device().ty() == ort::memory::DeviceType::GPU
            && d.ep().is_ok_and(|n| n == "WebGpuExecutionProvider")
    })
}

/// Resolves the library [`init_environment`] loads: `ORT_DYLIB_PATH` when it names
/// a file (`is_file`), then `hint` (verified with `is_file` when `allow_bare` is
/// `false`), then the platform default name when `allow_bare` is `true`.
fn resolve_runtime_library_path(
    env_path: Option<OsString>,
    hint: Option<PathBuf>,
    allow_bare: bool,
    is_file: impl Fn(&Path) -> bool,
) -> Result<PathBuf, PipelineError> {
    if let Some(path) = env_path
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty() && is_file(p))
    {
        return Ok(path);
    }
    if let Some(path) = hint.filter(|p| allow_bare || is_file(p)) {
        return Ok(path);
    }
    if !allow_bare {
        return Err(PipelineError::ModelLoadFailed(Cow::Borrowed(
            "ONNX Runtime library was not found — run the Dependencies Installer (Install System Dependencies…) to install onnxruntime, or set ORT_DYLIB_PATH",
        )));
    }
    Ok(PathBuf::from(format!(
        "{}onnxruntime{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    )))
}

/// Initializes the global ONNX Runtime environment without panicking when
/// `ORT_DYLIB_PATH` is unset or `libonnxruntime` is missing under `load-dynamic`.
///
/// Library order: `ORT_DYLIB_PATH` (if it names a file), the
/// [`set_runtime_library_hint`] value, then the platform default library name
/// (`libonnxruntime.so` / `.dylib` / `.dll`) unless disabled via
/// [`set_allow_bare_runtime_name`].
pub fn init_environment() -> Result<Environment, PipelineError> {
    if let Some(env) = ORT_ENV.get() {
        return Ok(env.clone());
    }
    let path = resolve_runtime_library_path(
        std::env::var_os("ORT_DYLIB_PATH"),
        runtime_library_hint(),
        allow_bare_runtime_name(),
        Path::is_file,
    )?;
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
    let mut builder = ort::init_from(path).map_err(|err| {
        PipelineError::ModelLoadFailed(Cow::Owned(format!(
            "ONNX Runtime library ({}) could not be loaded: {err} — install onnxruntime or set ORT_DYLIB_PATH",
            path.display()
        )))
    })?;
    builder = builder.with_logger(std::sync::Arc::new(
        |lvl: ort::logging::LogLevel, cat: &str, _id: &str, loc: &str, msg: &str| {
            let gc_lvl = match lvl {
                ort::logging::LogLevel::Verbose => greencam_core::LogLevel::Debug,
                ort::logging::LogLevel::Info | ort::logging::LogLevel::Warning => {
                    greencam_core::LogLevel::Info
                }
                ort::logging::LogLevel::Error | ort::logging::LogLevel::Fatal => {
                    greencam_core::LogLevel::Error
                }
            };
            greencam_core::gc_log!(
                greencam_core::LogChannel::Ort,
                gc_lvl,
                "[{lvl:?}:{cat}] {loc}: {msg}"
            );
        },
    ));
    let env = builder.build().map_err(map_load_err)?;
    env.set_log_level(desired_ort_log_level());
    if let Some(webgpu_dll) = path
        .parent()
        .map(|d| d.join("onnxruntime_providers_webgpu.dll"))
        .filter(|p| p.is_file())
    {
        if let Err(err) = env.register_ep_library("WebGpu", &webgpu_dll) {
            greencam_core::gc_info!(
                greencam_core::LogChannel::Ai,
                "Warning: failed to register WebGPU plugin EP ({}): {err}",
                webgpu_dll.display()
            );
        }
    }
    WEBGPU_PLUGIN_GPU_AVAILABLE.store(has_webgpu_plugin_gpu(&env), Ordering::Release);
    Ok(ORT_ENV.get_or_init(|| env).clone())
}

/// Maps `greencam_core::logging` state (plus legacy `GREENCAM_ORT_LOG`) to the ORT C++ log floor.
#[must_use]
pub fn desired_ort_log_level() -> ort::logging::LogLevel {
    if let Some(level) =
        greencam_core::logging::max_active_level_for(greencam_core::LogChannel::Ort)
    {
        return match level {
            greencam_core::LogLevel::Debug => ort::logging::LogLevel::Verbose,
            greencam_core::LogLevel::Info => ort::logging::LogLevel::Info,
            greencam_core::LogLevel::Error => ort::logging::LogLevel::Error,
        };
    }
    ort_log_level_from_env().unwrap_or(ort::logging::LogLevel::Fatal)
}

/// Synchronizes the live ONNX Runtime environment's log level with `greencam_core::logging`.
/// Safe to call before ORT is initialized (becomes a no-op until init).
pub fn sync_ort_log_level() {
    if let Some(env) = ORT_ENV.get() {
        env.set_log_level(desired_ort_log_level());
    }
}

fn ort_log_level_from_env() -> Option<ort::logging::LogLevel> {
    let val = std::env::var("GREENCAM_ORT_LOG").ok()?;
    match val.trim().to_ascii_lowercase().as_str() {
        "verbose" | "debug" | "0" => Some(ort::logging::LogLevel::Verbose),
        "info" | "1" => Some(ort::logging::LogLevel::Info),
        "warning" | "warn" | "2" => Some(ort::logging::LogLevel::Warning),
        "error" | "3" => Some(ort::logging::LogLevel::Error),
        _ => None,
    }
}

fn build_session_once(
    env: &Environment,
    model_path: &Path,
    cfg: &EpChainConfig,
    xnnpack_available: bool,
    thread_cfg: &SessionThreadConfig,
    mgx_cache: Option<MiGraphXCacheMode<'_>>,
) -> Result<(Session, EpName), PipelineError> {
    let mode_label = match mgx_cache {
        Some(MiGraphXCacheMode::Load(p)) => format!("load-cache {}", p.display()),
        Some(MiGraphXCacheMode::Save(p)) => format!("save-cache {}", p.display()),
        None => "no-cache".to_owned(),
    };
    let compile_threads =
        std::env::var("MIGRAPHX_GPU_COMPILE_PARALLEL").unwrap_or_else(|_| "unset".to_owned());
    let t0 = std::time::Instant::now();
    greencam_core::gc_debug!(
        greencam_core::LogChannel::Ai,
        "build_session: committing {} (cpu_only={}, migraphx_fp16={}, compile_threads={compile_threads}, {mode_label})",
        model_path.display(),
        cfg.cpu_only,
        cfg.migraphx_fp16
    );
    let attempts = session_attempts(&thread_cfg.provider_order, cfg.cpu_only, |ep| {
        ep_is_available(ep).unwrap_or(false)
    });
    let coreml_cache_dir = attempts
        .iter()
        .any(|a| a.label == EpName::CoreMl)
        .then(default_coreml_cache_dir)
        .flatten()
        .and_then(|base| coreml_cache_dir_for(&base, model_path));
    // The MIGraphX label says nothing about CoreML, which has its own cache.
    let mode_label = match (&coreml_cache_dir, mgx_cache) {
        (Some(dir), None) => format!("coreml-cache {}", dir.display()),
        _ => mode_label,
    };
    let (session, selected_ep) = commit_first_success(&attempts, |attempt| {
        let webgpu_gpu_devs: Vec<_> = if attempt.label == EpName::WebGpu {
            env.devices()
                .filter(|d| {
                    d.hardware_device().ty() == ort::memory::DeviceType::GPU
                        && d.ep().is_ok_and(|n| n == "WebGpuExecutionProvider")
                })
                .collect()
        } else {
            Vec::new()
        };
        let mut builder = Session::builder(env).map_err(map_load_err)?;
        if attempt.prefer_cpu && webgpu_gpu_devs.is_empty() {
            builder = builder
                .with_auto_device(AutoDevicePolicy::PreferCPU)
                .map_err(map_load_err)?;
        }
        if attempt.label == EpName::DirectMl {
            builder = builder
                .with_memory_pattern(false)
                .map_err(map_load_err)?
                .with_parallel_execution(false)
                .map_err(map_load_err)?;
        }
        builder = builder
            .with_optimization_level(GraphOptimizationLevel::Level3)
            .map_err(map_load_err)?
            .with_intra_threads(cfg.effective_intra_threads_for(xnnpack_available))
            .map_err(map_load_err)?
            .with_config_entry(
                "session.intra_op.allow_spinning",
                cfg.effective_allow_spinning_for(xnnpack_available),
            )
            .map_err(map_load_err)?;
        builder = if !webgpu_gpu_devs.is_empty() {
            builder
                .with_devices(webgpu_gpu_devs, None)
                .map_err(map_load_err)?
        } else {
            let dispatches: Vec<ExecutionProviderDispatch> = attempt
                .providers
                .iter()
                .map(|&ep| {
                    dispatch_for_ep(
                        ep,
                        cfg,
                        mgx_cache,
                        attempt.coreml_format,
                        coreml_cache_dir.as_deref(),
                    )
                })
                .collect();
            builder
                .with_execution_providers(dispatches)
                .map_err(map_load_err)?
        };
        builder.commit_from_file(model_path).map_err(map_load_err)
    })?;
    greencam_core::gc_info!(
        greencam_core::LogChannel::Ai,
        "build_session: committed in {:.1} ms on {selected_ep} ({mode_label})",
        t0.elapsed().as_secs_f64() * 1000.0
    );

    Ok((session, selected_ep))
}

fn next_migraphx_disable_passes(current: Option<&str>, stderr: &str) -> Option<String> {
    if !stderr.contains("simplify_algebra") {
        return None;
    }
    let existing = current.unwrap_or("").trim();
    if existing.split(',').any(|p| p.trim() == "simplify_algebra") {
        return None;
    }
    if existing.is_empty() {
        Some("simplify_algebra".to_owned())
    } else {
        Some(format!("{existing},simplify_algebra"))
    }
}

fn precompile_exe_path() -> Option<PathBuf> {
    std::env::current_exe().ok().filter(|p| {
        p.file_stem()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s == "greencam")
    })
}

fn emit_stderr_tail(stderr: &str, on_log: &mut dyn FnMut(&str)) {
    for line in stderr
        .lines()
        .rev()
        .take(8)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
    {
        if !line.trim().is_empty() {
            on_log(line);
        }
    }
}

/// Runs `exe --precompile-model <model_path> --model-id <model_id>` in an isolated subprocess so
/// native C++ `SIGABRT`s inside MIGraphX never terminate the studio UI process.
///
/// If MIGraphX aborts in its `simplify_algebra` pass, retries once with
/// `MIGRAPHX_DISABLE_PASSES=simplify_algebra` (preserving any existing passes).
pub fn run_precompile_subprocess(
    exe: &Path,
    model_path: &Path,
    model_id: &str,
    on_log: &mut dyn FnMut(&str),
) -> Result<(), PipelineError> {
    let existing_disable = std::env::var("MIGRAPHX_DISABLE_PASSES").ok();
    let mut disable_override: Option<String> = None;

    for attempt in 0..2 {
        let mut cmd = Command::new(exe);
        cmd.arg("--precompile-model")
            .arg(model_path)
            .arg("--model-id")
            .arg(model_id)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(passes) = &disable_override {
            cmd.env("MIGRAPHX_DISABLE_PASSES", passes);
        }
        let output = cmd.output().map_err(|err| {
            PipelineError::ModelLoadFailed(Cow::Owned(format!(
                "failed to spawn precompile subprocess: {err}"
            )))
        })?;
        if output.status.success() {
            return Ok(());
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        if attempt == 0 {
            if let Some(next_passes) =
                next_migraphx_disable_passes(existing_disable.as_deref(), &stderr)
            {
                on_log(&format!(
                    "[greencam-ai] MIGraphX hit simplify_algebra bug; retrying with MIGRAPHX_DISABLE_PASSES={next_passes}"
                ));
                disable_override = Some(next_passes);
                continue;
            }
        }
        emit_stderr_tail(&stderr, on_log);
        let detail = stderr
            .lines()
            .rev()
            .find(|l| l.contains("[ERROR]") || l.contains("Assertion") || l.contains("failed"))
            .map(str::trim)
            .unwrap_or("");
        return Err(PipelineError::ModelLoadFailed(Cow::Owned(
            if detail.is_empty() {
                format!("precompile subprocess exited with status {}", output.status)
            } else {
                format!(
                    "precompile subprocess exited with status {}: {detail}",
                    output.status
                )
            },
        )));
    }

    unreachable!("loop returns on attempt 1")
}

/// Builds an `ort::session::Session` registering execution providers in exact `AM-28` order.
///
/// When MIGraphX is active and `cfg.migraphx_cache_dir` is set, loads a fresh compiled `.mxr`
/// binary if present (retrying with a fresh compile if loading fails). Uncached MIGraphX
/// compilation runs in an isolated `greencam --precompile-model` subprocess when available so a
/// native MIGraphX `SIGABRT` cannot crash the studio UI process.
pub fn build_session(
    env: &Environment,
    model_path: &Path,
    cfg: &EpChainConfig,
) -> Result<(Session, EpName), PipelineError> {
    build_session_inner(env, model_path, cfg, true)
}

fn build_session_inner(
    env: &Environment,
    model_path: &Path,
    cfg: &EpChainConfig,
    isolate_migraphx_compile: bool,
) -> Result<(Session, EpName), PipelineError> {
    let thread_cfg = SessionThreadConfig::from_chain_config(cfg);
    let xnnpack_available = ep_is_available(EpName::Xnnpack).unwrap_or(false);
    let use_mgx_cache = !cfg.cpu_only && ep_is_available(EpName::MiGraphX).unwrap_or(false);
    let cache_paths = if use_mgx_cache {
        cfg.migraphx_cache_dir.as_ref().and_then(|dir| {
            std::fs::create_dir_all(dir).ok()?;
            let final_mxr = migraphx_compiled_cache_path(dir, model_path, cfg);
            let tmp_mxr = dir.join(format!(
                "{}.tmp",
                final_mxr
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("model.mxr")
            ));
            Some((final_mxr, tmp_mxr))
        })
    } else {
        None
    };

    if let Some((final_mxr, tmp_mxr)) = cache_paths {
        if is_fresh_cache_file(&final_mxr, model_path) {
            match build_session_once(
                env,
                model_path,
                cfg,
                xnnpack_available,
                &thread_cfg,
                Some(MiGraphXCacheMode::Load(&final_mxr)),
            ) {
                Ok(ok) => return Ok(ok),
                Err(err) => {
                    greencam_core::gc_info!(
                        greencam_core::LogChannel::Ai,
                        "MIGraphX cache {} failed to load ({err}); recompiling",
                        final_mxr.display()
                    );
                    let _ = std::fs::remove_file(&final_mxr);
                }
            }
        }
        if isolate_migraphx_compile {
            if let Some(exe) = precompile_exe_path() {
                let model_id = model_path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or_default();
                let mut log_line = |line: &str| {
                    greencam_core::gc_debug!(greencam_core::LogChannel::Ai, "{line}");
                };
                if let Err(err) =
                    run_precompile_subprocess(&exe, model_path, model_id, &mut log_line)
                {
                    let _ = std::fs::remove_file(&tmp_mxr);
                    return Err(err);
                }
                if is_fresh_cache_file(&final_mxr, model_path) {
                    return build_session_once(
                        env,
                        model_path,
                        cfg,
                        xnnpack_available,
                        &thread_cfg,
                        Some(MiGraphXCacheMode::Load(&final_mxr)),
                    );
                }
            }
        }
        let _ = std::fs::remove_file(&tmp_mxr);
        let res = build_session_once(
            env,
            model_path,
            cfg,
            xnnpack_available,
            &thread_cfg,
            Some(MiGraphXCacheMode::Save(&tmp_mxr)),
        );
        match res {
            Ok(ok) => {
                if tmp_mxr.is_file() {
                    let _ = std::fs::rename(&tmp_mxr, &final_mxr);
                }
                return Ok(ok);
            }
            Err(err) => {
                let _ = std::fs::remove_file(&tmp_mxr);
                return Err(err);
            }
        }
    }

    build_session_once(env, model_path, cfg, xnnpack_available, &thread_cfg, None)
}

/// Precompiles the GPU execution provider cache (`.mxr` for MIGraphX) for `model_path` off the
/// render/UI thread. Returns `Ok(true)` if compilation ran, or `Ok(false)` when no compilable
/// GPU EP is available on this machine.
pub fn precompile_model(model_path: &Path, cfg: &EpChainConfig) -> Result<bool, PipelineError> {
    if cfg.cpu_only {
        return Ok(false);
    }
    let env = init_environment()?;
    if !ep_is_available(EpName::MiGraphX).unwrap_or(false) {
        return Ok(false);
    }
    let (session, _ep) = build_session_inner(&env, model_path, cfg, false)?;
    drop(session);
    Ok(true)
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

    fn runtime_library_path(
        env_path: Option<OsString>,
        hint: Option<PathBuf>,
        is_file: impl Fn(&Path) -> bool,
    ) -> PathBuf {
        resolve_runtime_library_path(env_path, hint, true, is_file)
            .expect("allow_bare=true always returns Ok")
    }

    /// Spec §7.4: `ORT_DYLIB_PATH` naming a file beats the hint; a missing
    /// or empty one falls through; the hint beats the platform default name.
    #[test]
    fn runtime_library_path_prefers_env_then_hint_then_default() {
        let hint = PathBuf::from("/ort/lib/libonnxruntime.dylib");
        let default_name = PathBuf::from(format!(
            "{}onnxruntime{}",
            std::env::consts::DLL_PREFIX,
            std::env::consts::DLL_SUFFIX
        ));
        let env = || Some(OsString::from("/env/libort"));
        let exists = |p: &Path| p == Path::new("/env/libort");
        assert_eq!(
            runtime_library_path(env(), Some(hint.clone()), exists),
            PathBuf::from("/env/libort")
        );
        assert_eq!(
            runtime_library_path(env(), Some(hint.clone()), |_| false),
            hint,
            "ORT_DYLIB_PATH names no file"
        );
        assert_eq!(
            runtime_library_path(env(), None, |_| false),
            default_name,
            "ORT_DYLIB_PATH names no file, no hint"
        );
        assert_eq!(
            runtime_library_path(Some(OsString::new()), Some(hint.clone()), |_| true),
            hint
        );
        assert_eq!(
            runtime_library_path(None, Some(hint.clone()), |_| true),
            hint
        );
        assert_eq!(runtime_library_path(None, None, |_| true), default_name);
    }

    #[test]
    fn resolve_runtime_library_path_rejects_bare_fallback_when_disabled() {
        assert!(allow_bare_runtime_name());
        let err = resolve_runtime_library_path(None, None, false, |_| false)
            .expect_err("bare fallback disabled must return Err");
        assert!(matches!(err, PipelineError::ModelLoadFailed(_)));
        assert!(err.to_string().contains("Dependencies Installer"));

        let missing_hint = PathBuf::from("/missing/onnxruntime.dll");
        let err_missing = resolve_runtime_library_path(None, Some(missing_hint), false, |_| false)
            .expect_err("missing hint with bare fallback disabled must return Err");
        assert!(err_missing.to_string().contains("Dependencies Installer"));

        let valid_hint = PathBuf::from("/ort/lib/onnxruntime.dll");
        assert_eq!(
            resolve_runtime_library_path(None, Some(valid_hint.clone()), false, |p| p
                == valid_hint)
            .expect("existing hint succeeds"),
            valid_hint
        );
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

    #[test]
    fn for_model_id_matches_catalog_fp16_flag() {
        for entry in crate::catalog::DOWNLOADABLE_CATALOG {
            assert_eq!(
                EpChainConfig::for_model_id(entry.id).migraphx_fp16,
                !entry.is_fp16,
                "mismatch for {}",
                entry.id
            );
        }
    }

    fn pb_varint(out: &mut Vec<u8>, mut val: u64) {
        loop {
            let mut byte = (val & 0x7f) as u8;
            val >>= 7;
            if val != 0 {
                byte |= 0x80;
            }
            out.push(byte);
            if val == 0 {
                break;
            }
        }
    }

    fn pb_len(out: &mut Vec<u8>, field: u64, payload: &[u8]) {
        pb_varint(out, (field << 3) | 2);
        pb_varint(out, payload.len() as u64);
        out.extend_from_slice(payload);
    }

    fn pb_tensor(dims: &[u64], data_type: u64, raw_len: usize) -> Vec<u8> {
        let mut buf = Vec::new();
        let mut packed = Vec::new();
        for &d in dims {
            pb_varint(&mut packed, d);
        }
        pb_len(&mut buf, 1, &packed);
        pb_varint(&mut buf, 2 << 3);
        pb_varint(&mut buf, data_type);
        pb_len(&mut buf, 9, &vec![0u8; raw_len]);
        buf
    }

    fn pb_value_info(elem_type: u64) -> Vec<u8> {
        let mut tensor_type = Vec::new();
        pb_varint(&mut tensor_type, 1 << 3);
        pb_varint(&mut tensor_type, elem_type);
        let mut type_proto = Vec::new();
        pb_len(&mut type_proto, 1, &tensor_type);
        let mut vi = Vec::new();
        pb_len(&mut vi, 2, &type_proto);
        vi
    }

    fn pb_node(op_type: &str) -> Vec<u8> {
        let mut node = Vec::new();
        pb_len(&mut node, 4, op_type.as_bytes());
        node
    }

    fn pb_model(nodes: &[&str], initializers: &[Vec<u8>], io_types: &[u64]) -> Vec<u8> {
        let mut graph = Vec::new();
        for op in nodes {
            pb_len(&mut graph, 1, &pb_node(op));
        }
        for init in initializers {
            pb_len(&mut graph, 5, init);
        }
        for &dt in io_types {
            pb_len(&mut graph, 11, &pb_value_info(dt));
        }
        let mut model = Vec::new();
        pb_len(&mut model, 7, &graph);
        model
    }

    #[test]
    fn detect_onnx_precision_and_for_model_path_handle_all_precisions() {
        let dir = std::env::temp_dir().join(format!("greencam_ep_prec_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let write = |name: &str, bytes: &[u8]| {
            let path = dir.join(name);
            std::fs::write(&path, bytes).unwrap();
            path
        };

        // FP16 model with keep_io_types=True (FP32 graph input + dominant FP16 weights).
        let mixed_fp16 = write(
            "model.fp16.onnx",
            &pb_model(
                &["Cast", "Conv"],
                &[pb_tensor(&[16, 16], 10, 512), pb_tensor(&[4], 1, 16)],
                &[1],
            ),
        );
        assert_eq!(
            detect_onnx_precision(&mixed_fp16),
            Some(OnnxPrecision::Fp16)
        );
        assert!(!EpChainConfig::for_model_path("custom", &mixed_fp16).migraphx_fp16);

        // Pure FP32 model.
        let fp32 = write(
            "custom.fp32.onnx",
            &pb_model(&["Conv"], &[pb_tensor(&[8, 8], 1, 256)], &[1]),
        );
        assert_eq!(detect_onnx_precision(&fp32), Some(OnnxPrecision::Fp32));
        assert!(EpChainConfig::for_model_path("custom", &fp32).migraphx_fp16);

        // BF16 model.
        let bf16 = write(
            "custom.bf16.onnx",
            &pb_model(&["Conv"], &[pb_tensor(&[8, 8], 16, 128)], &[16]),
        );
        assert_eq!(detect_onnx_precision(&bf16), Some(OnnxPrecision::Bf16));
        assert!(!EpChainConfig::for_model_path("custom", &bf16).migraphx_fp16);

        // INT8 QDQ model (has QuantizeLinear/DequantizeLinear despite FP32 scales).
        let int8 = write(
            "custom.int8.onnx",
            &pb_model(
                &["QuantizeLinear", "DequantizeLinear", "Conv"],
                &[pb_tensor(&[4], 1, 16), pb_tensor(&[2, 2], 3, 4)],
                &[1],
            ),
        );
        assert_eq!(detect_onnx_precision(&int8), Some(OnnxPrecision::Int8));
        assert!(!EpChainConfig::for_model_path("custom", &int8).migraphx_fp16);

        // FP8 and INT4 models.
        let fp8 = write(
            "custom.fp8.onnx",
            &pb_model(&["Conv"], &[pb_tensor(&[8, 8], 17, 64)], &[1]),
        );
        assert_eq!(detect_onnx_precision(&fp8), Some(OnnxPrecision::Fp8));
        assert!(!EpChainConfig::for_model_path("custom", &fp8).migraphx_fp16);

        let int4 = write(
            "custom.int4.onnx",
            &pb_model(&["MatMulNBits"], &[pb_tensor(&[8, 8], 1, 64)], &[1]),
        );
        assert_eq!(detect_onnx_precision(&int4), Some(OnnxPrecision::Int4));
        assert!(!EpChainConfig::for_model_path("custom", &int4).migraphx_fp16);

        // Unparseable bytes fall back cleanly to catalog metadata.
        let bad = write("fake.onnx", b"fake-onnx-payload");
        assert_eq!(detect_onnx_precision(&bad), None);
        assert!(EpChainConfig::for_model_path("matting.ben3.v1", &bad).migraphx_fp16);
        assert!(EpChainConfig::for_model_path("custom", &bad).migraphx_fp16);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn migraphx_compile_threads_is_at_least_half_available_cpus() {
        let cpus = std::thread::available_parallelism()
            .map(NonZeroUsize::get)
            .unwrap_or(1);
        let threads = default_migraphx_compile_threads();
        assert!(threads >= 1);
        assert!(threads * 2 >= cpus);
        assert!(threads <= cpus);
    }

    #[test]
    fn migraphx_compiled_cache_path_includes_stem_device_and_precision() {
        let dir = Path::new("/tmp/mgx-cache");
        let cfg = EpChainConfig::default();
        assert_eq!(
            migraphx_compiled_cache_path(dir, Path::new("/models/matting.rvm.v1.m512.onnx"), &cfg),
            PathBuf::from("/tmp/mgx-cache/matting.rvm.v1.m512.dev0.fp1.mxr")
        );
        let mut fp32 = cfg;
        fp32.migraphx_fp16 = false;
        fp32.migraphx_device_id = 1;
        assert_eq!(
            migraphx_compiled_cache_path(dir, Path::new("/models/custom.onnx"), &fp32),
            PathBuf::from("/tmp/mgx-cache/custom.dev1.fp0.mxr")
        );
    }

    #[test]
    fn migraphx_defaults_and_thread_policy_for_xnnpack_availability() {
        let cfg = EpChainConfig::default();
        assert!(cfg.migraphx_fp16);
        assert_eq!(cfg.migraphx_device_id, 0);
        assert_eq!(cfg.effective_intra_threads_for(true), 1);
        assert_eq!(
            cfg.effective_intra_threads_for(false),
            cfg.xnnpack_threads.get()
        );
        assert_eq!(cfg.effective_allow_spinning_for(true), "0");
        assert_eq!(cfg.effective_allow_spinning_for(false), "1");
    }

    #[test]
    fn next_migraphx_disable_passes_handles_simplify_algebra_once() {
        let err = "validate_pass: simplify_algebra pass produces invalid program";
        assert_eq!(
            next_migraphx_disable_passes(None, err),
            Some("simplify_algebra".to_owned())
        );
        assert_eq!(
            next_migraphx_disable_passes(Some("eliminate_common_subexpression"), err),
            Some("eliminate_common_subexpression,simplify_algebra".to_owned())
        );
        assert_eq!(
            next_migraphx_disable_passes(Some("simplify_algebra"), err),
            None
        );
        assert_eq!(
            next_migraphx_disable_passes(Some("foo, simplify_algebra, bar"), err),
            None
        );
        assert_eq!(next_migraphx_disable_passes(None, "unrelated error"), None);
    }

    #[test]
    fn desired_ort_log_level_follows_logging_channel_and_levels() {
        greencam_core::logging::set_enabled(false);
        greencam_core::logging::set_channel_enabled(greencam_core::LogChannel::Ort, false);
        assert_eq!(desired_ort_log_level(), ort::logging::LogLevel::Fatal);

        greencam_core::logging::set_enabled(true);
        // Ort is off by default when UI logging enables.
        assert_eq!(desired_ort_log_level(), ort::logging::LogLevel::Fatal);

        greencam_core::logging::set_channel_enabled(greencam_core::LogChannel::Ort, true);
        greencam_core::logging::set_level_enabled(greencam_core::LogLevel::Error, true);
        greencam_core::logging::set_level_enabled(greencam_core::LogLevel::Info, false);
        greencam_core::logging::set_level_enabled(greencam_core::LogLevel::Debug, false);
        assert_eq!(desired_ort_log_level(), ort::logging::LogLevel::Error);

        greencam_core::logging::set_level_enabled(greencam_core::LogLevel::Info, true);
        assert_eq!(desired_ort_log_level(), ort::logging::LogLevel::Info);

        greencam_core::logging::set_level_enabled(greencam_core::LogLevel::Debug, true);
        assert_eq!(desired_ort_log_level(), ort::logging::LogLevel::Verbose);

        // Restore defaults so other tests see clean state.
        greencam_core::logging::set_level_enabled(greencam_core::LogLevel::Debug, false);
        greencam_core::logging::set_channel_enabled(greencam_core::LogChannel::Ort, false);
        greencam_core::logging::set_enabled(false);
        assert_eq!(desired_ort_log_level(), ort::logging::LogLevel::Fatal);
    }

    fn attempt(
        providers: &[EpName],
        label: EpName,
        coreml_format: CoreMlFormat,
        prefer_cpu: bool,
    ) -> SessionAttempt {
        SessionAttempt {
            providers: providers.to_vec(),
            label,
            coreml_format,
            prefer_cpu,
        }
    }

    #[test]
    fn cpu_only_attempt_sets_prefer_cpu_and_reports_a_cpu_ep() {
        let order = EpChainConfig::cpu_fallback().provider_order();
        // macOS: no XNNPACK, ORT would otherwise insert CoreML (AI-6).
        let mac = session_attempts(&order, true, |ep| {
            matches!(ep, EpName::CoreMl | EpName::Cpu)
        });
        assert_eq!(
            mac,
            vec![attempt(&order, EpName::Cpu, CoreMlFormat::MlProgram, true)]
        );
        let linux = session_attempts(&order, true, is_cpu_ep);
        assert_eq!(
            linux,
            vec![attempt(
                &order,
                EpName::Xnnpack,
                CoreMlFormat::MlProgram,
                true
            )]
        );
    }

    #[test]
    fn coreml_failure_retries_neural_network_then_walks_the_chain_to_cpu() {
        let order = EpChainConfig::default().provider_order();
        let after = |ep| &order[order.iter().position(|&e| e == ep).unwrap() + 1..];
        let attempts = session_attempts(&order, false, |ep| {
            matches!(ep, EpName::CoreMl | EpName::WebGpu | EpName::Cpu)
        });
        assert_eq!(
            attempts,
            vec![
                attempt(&order, EpName::CoreMl, CoreMlFormat::MlProgram, false),
                attempt(&order, EpName::CoreMl, CoreMlFormat::NeuralNetwork, false),
                attempt(
                    after(EpName::CoreMl),
                    EpName::WebGpu,
                    CoreMlFormat::MlProgram,
                    true
                ),
                attempt(
                    after(EpName::WebGpu),
                    EpName::Cpu,
                    CoreMlFormat::MlProgram,
                    true
                ),
            ]
        );
    }

    #[test]
    fn non_coreml_leaders_cascade_down_the_chain_to_cpu() {
        let order = EpChainConfig::default().provider_order();
        let after = |ep| &order[order.iter().position(|&e| e == ep).unwrap() + 1..];

        let cuda_attempts = session_attempts(&order, false, |ep| {
            matches!(ep, EpName::Cuda | EpName::Xnnpack | EpName::Cpu)
        });
        assert_eq!(
            cuda_attempts,
            vec![
                attempt(&order, EpName::Cuda, CoreMlFormat::MlProgram, false),
                attempt(
                    after(EpName::Cuda),
                    EpName::Xnnpack,
                    CoreMlFormat::MlProgram,
                    true
                ),
            ]
        );

        let dml_attempts = session_attempts(&order, false, |ep| {
            matches!(ep, EpName::DirectMl | EpName::WebGpu | EpName::Cpu)
        });
        assert_eq!(
            dml_attempts,
            vec![
                attempt(&order, EpName::DirectMl, CoreMlFormat::MlProgram, false),
                attempt(
                    after(EpName::DirectMl),
                    EpName::WebGpu,
                    CoreMlFormat::MlProgram,
                    true
                ),
                attempt(
                    after(EpName::WebGpu),
                    EpName::Cpu,
                    CoreMlFormat::MlProgram,
                    true
                ),
            ]
        );

        let webgpu_attempts = session_attempts(&order, false, |ep| {
            matches!(ep, EpName::WebGpu | EpName::Cpu)
        });
        assert_eq!(
            webgpu_attempts,
            vec![
                attempt(&order, EpName::WebGpu, CoreMlFormat::MlProgram, false),
                attempt(
                    after(EpName::WebGpu),
                    EpName::Cpu,
                    CoreMlFormat::MlProgram,
                    true
                ),
            ]
        );
    }

    #[test]
    fn fallback_commits_the_label_of_the_attempt_that_built_the_session() {
        let order = EpChainConfig::default().provider_order();
        let attempts = session_attempts(&order, false, |ep| {
            matches!(ep, EpName::CoreMl | EpName::Cpu)
        });
        let mut tried = Vec::new();
        let (built, ep) = commit_first_success(&attempts, |a| {
            tried.push((a.label, a.coreml_format));
            if a.label == EpName::CoreMl {
                Err(PipelineError::ModelLoadFailed(Cow::Borrowed("parse")))
            } else {
                Ok(a.prefer_cpu)
            }
        })
        .expect("cpu attempt succeeds");
        assert_eq!(ep, EpName::Cpu);
        assert!(built, "the CPU fallback must set PreferCPU");
        assert_eq!(
            tried,
            vec![
                (EpName::CoreMl, CoreMlFormat::MlProgram),
                (EpName::CoreMl, CoreMlFormat::NeuralNetwork),
                (EpName::Cpu, CoreMlFormat::MlProgram),
            ]
        );

        let err = commit_first_success(&attempts, |a| {
            Err::<(), _>(PipelineError::ModelLoadFailed(Cow::Owned(format!(
                "{}",
                a.label
            ))))
        })
        .expect_err("all attempts fail");
        assert!(err.to_string().contains(&EpName::Cpu.to_string()));
    }

    #[test]
    fn coreml_cache_dir_is_under_the_app_cache_dir() {
        let dir = default_coreml_cache_dir().expect("home dir resolves in tests");
        assert!(dir.ends_with("coreml-cache"));
        assert_eq!(
            dir.parent(),
            default_migraphx_cache_dir()
                .as_deref()
                .and_then(Path::parent)
        );
    }

    #[test]
    fn coreml_cache_dir_changes_when_the_model_file_is_replaced() {
        let dir = std::env::temp_dir().join(format!("greencam_coreml_key_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let model = dir.join("model.onnx");
        let base = Path::new("/cache/coreml-cache");

        std::fs::write(&model, b"weights-v1").unwrap();
        let v1 = coreml_cache_dir_for(base, &model).expect("readable model");
        assert_eq!(v1.parent(), Some(base));
        assert_eq!(v1.file_name().unwrap().len(), 16);
        assert_eq!(coreml_cache_dir_for(base, &model), Some(v1.clone()));

        std::fs::write(&model, b"weights-v2").unwrap();
        let v2 = coreml_cache_dir_for(base, &model).expect("readable model");
        assert_ne!(v1, v2, "a replaced model must not reuse the old compile");

        assert_eq!(coreml_cache_dir_for(base, &dir.join("missing.onnx")), None);
        let _ = std::fs::remove_dir_all(&dir);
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
