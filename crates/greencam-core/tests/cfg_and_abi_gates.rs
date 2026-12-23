//! M0 seam, ABI layout, enum vocabulary, and §5 budget constant gate tests.
//!
//! Enforces:
//! - Platform `target_os` conditional compilation stays confined to `crates/greencam-io/` (AGENTS.md).
//! - Frozen `#[repr(C)]` / `#[repr(transparent)]` ABI sizes and alignments (`abi.rs`, `layer.rs`, `inference.rs`).
//! - Exact variant counts for frozen seam/error/preset enums (`seam.rs`, `inference.rs`, `layer.rs`).
//! - Exact §5 stage budget, gate, ring-depth, bus-size, and YUV-range constants (`budget.rs`).

#![forbid(unsafe_code)]

use std::borrow::Cow;
use std::fs;
use std::mem::{align_of, size_of};
use std::path::{Path, PathBuf};

use greencam_core::budget;
use greencam_core::{
    DeniedBy, EpName, FrameContext, GestureFlags, HandLandmarks, HostError, Landmark3D, MatteEdge,
    ModelInputPreset, OutputPreset, PipelineError, SinkKind, SinkState, UpdateResult,
    HOST_API_VERSION, UPDATE_RESULT_MAGIC,
};

/// Built dynamically so this test source file never contains the literal banned needle.
const BANNED_TARGET_OS_NEEDLE: &str = concat!("cfg(", "target_os");

#[derive(Debug, Eq, PartialEq)]
struct CfgViolation {
    path: PathBuf,
    line_num: usize,
    line: String,
}

fn scan_source_str(path: &Path, contents: &str) -> Vec<CfgViolation> {
    contents
        .lines()
        .enumerate()
        .filter(|(_, line)| line.contains(BANNED_TARGET_OS_NEEDLE))
        .map(|(idx, line)| CfgViolation {
            path: path.to_path_buf(),
            line_num: idx + 1,
            line: line.trim().to_owned(),
        })
        .collect()
}

fn collect_rs_files_outside_io(dir: &Path, io_dir: &Path, out: &mut Vec<PathBuf>) {
    let entries = fs::read_dir(dir)
        .unwrap_or_else(|err| panic!("failed to read directory {}: {err}", dir.display()));

    for entry in entries {
        let entry = entry.unwrap_or_else(|err| {
            panic!("failed to read entry under {}: {err}", dir.display());
        });
        let path = entry.path();
        if path == io_dir {
            continue;
        }
        if path.is_dir() {
            collect_rs_files_outside_io(&path, io_dir, out);
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

fn scan_crates_outside_io(crates_root: &Path) -> Vec<CfgViolation> {
    let io_dir = crates_root.join("greencam-io");
    let mut rs_files = Vec::new();
    collect_rs_files_outside_io(crates_root, &io_dir, &mut rs_files);
    rs_files.sort();

    assert!(
        !rs_files.is_empty(),
        "expected at least one .rs file under {}",
        crates_root.display()
    );

    let mut violations = Vec::new();
    for path in rs_files {
        let contents = fs::read_to_string(&path)
            .unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
        violations.extend(scan_source_str(&path, &contents));
    }
    violations
}

/// Verifies no `.rs` file under `<workspace_root>/crates/` outside `crates/greencam-io/`
/// uses `target_os` conditional compilation.
#[test]
fn cfg_scan_only_greencam_io() {
    let workspace_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("CARGO_MANIFEST_DIR should have workspace root two levels up");
    let crates_root = workspace_root.join("crates");
    assert!(
        crates_root.is_dir(),
        "expected crates root at {}",
        crates_root.display()
    );

    let violations = scan_crates_outside_io(&crates_root);
    assert!(
        violations.is_empty(),
        "found forbidden target_os cfg outside crates/greencam-io/: {violations:#?}"
    );
}

/// Proves the source scanner detects a synthetic `target_os` cfg attribute and ignores clean code.
#[test]
fn cfg_scan_self_test_detects_synthetic_target_os_attr() {
    let synthetic_path = Path::new("crates/greencam-core/src/synthetic.rs");
    let clean = "pub fn ok() -> u32 {\n    42\n}\n";
    assert!(scan_source_str(synthetic_path, clean).is_empty());

    let bad_attr = concat!(
        "#[cfg(",
        "target_os = \"linux\")]\npub fn linux_only() {}\n"
    );
    let violations = scan_source_str(synthetic_path, bad_attr);
    assert_eq!(violations.len(), 1);
    assert_eq!(violations[0].path, synthetic_path);
    assert_eq!(violations[0].line_num, 1);
    assert!(violations[0].line.contains(BANNED_TARGET_OS_NEEDLE));
}

#[test]
fn abi_struct_sizes_and_alignments_match_frozen_layout() {
    assert_eq!(size_of::<FrameContext>(), 24);
    assert_eq!(align_of::<FrameContext>(), 8);

    assert_eq!(size_of::<UpdateResult>(), 12);
    assert_eq!(align_of::<UpdateResult>(), 4);

    assert_eq!(size_of::<MatteEdge>(), 8);
    assert_eq!(align_of::<MatteEdge>(), 4);

    assert_eq!(size_of::<Landmark3D>(), 12);
    assert_eq!(align_of::<Landmark3D>(), 4);

    assert_eq!(size_of::<HandLandmarks>(), 260);
    assert_eq!(align_of::<HandLandmarks>(), 4);

    assert_eq!(size_of::<GestureFlags>(), 4);
    assert_eq!(align_of::<GestureFlags>(), 4);

    assert_eq!(HOST_API_VERSION, 1);
    assert_eq!(UPDATE_RESULT_MAGIC, 0x5255_4347);
}

fn assert_exhaustive_indices<T, const N: usize>(items: [T; N], index_of: fn(&T) -> usize) {
    let mut seen = [false; N];
    for item in &items {
        let idx = index_of(item);
        assert!(idx < N, "variant index {idx} out of bounds for N={N}");
        assert!(!seen[idx], "duplicate variant index {idx}");
        seen[idx] = true;
    }
    assert!(seen.iter().all(|&present| present));
}

#[test]
fn frozen_enums_have_exact_variant_counts_and_coverage() {
    let sink_states: [SinkState; 7] = [
        SinkState::Ready,
        SinkState::PermissionDenied {
            denied_by: DeniedBy::Policy,
            remediation: Cow::Borrowed("policy"),
        },
        SinkState::NeedsSystemInstall {
            remediation: Cow::Borrowed("install"),
        },
        SinkState::DeviceBusy,
        SinkState::DeviceLost,
        SinkState::ProducerNotConnected,
        SinkState::GpuDeviceLost,
    ];
    assert_exhaustive_indices(sink_states, |s| match s {
        SinkState::Ready => 0,
        SinkState::PermissionDenied { .. } => 1,
        SinkState::NeedsSystemInstall { .. } => 2,
        SinkState::DeviceBusy => 3,
        SinkState::DeviceLost => 4,
        SinkState::ProducerNotConnected => 5,
        SinkState::GpuDeviceLost => 6,
    });

    let host_errors: [HostError; 7] = [
        HostError::PermissionDenied {
            denied_by: DeniedBy::Tcc,
            remediation: Cow::Borrowed("tcc"),
        },
        HostError::NeedsSystemInstall {
            remediation: Cow::Borrowed("install"),
        },
        HostError::DeviceBusy,
        HostError::DeviceLost,
        HostError::ProducerNotConnected,
        HostError::BackendMismatch {
            remediation: Cow::Borrowed("mismatch"),
        },
        HostError::GpuDeviceLost,
    ];
    assert_exhaustive_indices(host_errors, |e| match e {
        HostError::PermissionDenied { .. } => 0,
        HostError::NeedsSystemInstall { .. } => 1,
        HostError::DeviceBusy => 2,
        HostError::DeviceLost => 3,
        HostError::ProducerNotConnected => 4,
        HostError::BackendMismatch { .. } => 5,
        HostError::GpuDeviceLost => 6,
    });

    let sink_kinds: [SinkKind; 3] = [SinkKind::Preview, SinkKind::VirtualCamera, SinkKind::Bridge];
    assert_exhaustive_indices(sink_kinds, |k| match k {
        SinkKind::Preview => 0,
        SinkKind::VirtualCamera => 1,
        SinkKind::Bridge => 2,
    });

    let denied_by: [DeniedBy; 4] = [
        DeniedBy::Policy,
        DeniedBy::Tcc,
        DeniedBy::Consent,
        DeniedBy::Portal,
    ];
    assert_exhaustive_indices(denied_by, |d| match d {
        DeniedBy::Policy => 0,
        DeniedBy::Tcc => 1,
        DeniedBy::Consent => 2,
        DeniedBy::Portal => 3,
    });

    let ep_names: [EpName; 10] = EpName::PREFERENCE_CHAIN;
    assert_exhaustive_indices(ep_names, |ep| match ep {
        EpName::TensorRt => 0,
        EpName::Cuda => 1,
        EpName::MiGraphX => 2,
        EpName::Rocm => 3,
        EpName::CoreMl => 4,
        EpName::DirectMl => 5,
        EpName::OpenVino => 6,
        EpName::WebGpu => 7,
        EpName::Xnnpack => 8,
        EpName::Cpu => 9,
    });

    let pipeline_errors: [PipelineError; 6] = [
        PipelineError::ModelLoadFailed(Cow::Borrowed("load")),
        PipelineError::ModelRunFailed(EpName::Cpu),
        PipelineError::ShaderRejected(Cow::Borrowed("shader")),
        PipelineError::PluginTrapped(Cow::Borrowed("trap")),
        PipelineError::ProviderUnavailable(Cow::Borrowed("provider")),
        PipelineError::AssetBudgetExceeded(Cow::Borrowed("budget")),
    ];
    assert_exhaustive_indices(pipeline_errors, |err| match err {
        PipelineError::ModelLoadFailed(_) => 0,
        PipelineError::ModelRunFailed(_) => 1,
        PipelineError::ShaderRejected(_) => 2,
        PipelineError::PluginTrapped(_) => 3,
        PipelineError::ProviderUnavailable(_) => 4,
        PipelineError::AssetBudgetExceeded(_) => 5,
    });

    let output_presets: [OutputPreset; 3] =
        [OutputPreset::P360, OutputPreset::P720, OutputPreset::P1080];
    assert_exhaustive_indices(output_presets, |p| match p {
        OutputPreset::P360 => 0,
        OutputPreset::P720 => 1,
        OutputPreset::P1080 => 2,
    });

    let model_input_presets: [ModelInputPreset; 2] =
        [ModelInputPreset::M256, ModelInputPreset::M512];
    assert_exhaustive_indices(model_input_presets, |m| match m {
        ModelInputPreset::M256 => 0,
        ModelInputPreset::M512 => 1,
    });
}

#[test]
fn section_5_budget_constants_match_design_doc_values() {
    // GPU-EP stage targets (ns)
    assert_eq!(budget::CAPTURE_INGEST_RAW_TARGET_NS, 1_500_000);
    assert_eq!(budget::CAPTURE_INGEST_MJPG_PROPOSED_NS, 5_000_000);
    assert_eq!(budget::INFERENCE_GPU_MEDIAN_MIN_NS, 3_000_000);
    assert_eq!(budget::INFERENCE_GPU_MEDIAN_MAX_NS, 6_000_000);
    assert_eq!(budget::INFERENCE_DECOUPLE_THRESHOLD_NS, 8_000_000);
    assert_eq!(budget::CONTROL_TIER1_TARGET_NS, 0);
    assert_eq!(budget::CONTROL_TIER2_TARGET_NS, 500_000);
    assert_eq!(budget::COMPOSITE_MIN_NS, 1_500_000);
    assert_eq!(budget::COMPOSITE_MAX_NS, 2_500_000);
    assert_eq!(budget::OUTPUT_TARGET_NS, 1_000_000);

    // System gates per capture class (ns)
    assert_eq!(budget::SYSTEM_GATE_RAW_YUV_P95_NS, 11_500_000);
    assert_eq!(budget::SYSTEM_GATE_MJPG_30HZ_P95_NS, 22_000_000);
    assert_eq!(budget::FRAME_PERIOD_60HZ_NS, 16_666_667);
    assert_eq!(budget::FRAME_PERIOD_30HZ_NS, 33_333_333);

    // End-to-end glass-to-glass latency (frame periods)
    assert_eq!(budget::GLASS_TO_GLASS_MEDIAN_MAX_PERIODS, 3);
    assert_eq!(budget::GLASS_TO_GLASS_P95_MAX_PERIODS, 4);

    // CPU-EP fallback ceilings (ns)
    assert_eq!(budget::CPU_EP_CAPTURE_INGEST_MAX_NS, 2_000_000);
    assert_eq!(budget::CPU_EP_INFERENCE_MAX_NS, 35_000_000);
    assert_eq!(budget::CPU_EP_CONTROL_MAX_NS, 2_000_000);
    assert_eq!(budget::CPU_EP_GPU_COMPOSITE_MAX_NS, 3_000_000);
    assert_eq!(budget::CPU_EP_OUTPUT_MAX_NS, 2_000_000);
    assert_eq!(budget::CPU_EP_MASK_CADENCE_MAX_NS, 50_000_000);

    // Ring depths & GPU buffer copy alignment
    assert_eq!(budget::INGEST_RING_SLOTS, 3);
    assert_eq!(budget::MODEL_INPUT_RING_SLOTS, 2);
    assert_eq!(budget::SINK_MAILBOX_SLOTS, 4);
    assert_eq!(budget::WGPU_COPY_BYTES_PER_ROW_ALIGNMENT, 256);

    // Bus & ABI byte sizes
    assert_eq!(budget::MODEL_INPUT_RGB8_256_BYTES, 196_608);
    assert_eq!(budget::MODEL_INPUT_RGB8_512_BYTES, 786_432);
    assert_eq!(budget::MASK_R8_256_BYTES, 65_536);
    assert_eq!(budget::MASK_RGBA8_256_BYTES, 262_144);
    assert_eq!(budget::MAX_UNIFORM_BYTES, 65_536);

    // YUV range bounds
    assert_eq!(budget::YUV_LIMITED_Y_MIN, 16);
    assert_eq!(budget::YUV_LIMITED_Y_MAX, 235);
    assert_eq!(budget::YUV_LIMITED_UV_MIN, 16);
    assert_eq!(budget::YUV_LIMITED_UV_MAX, 240);
    assert_eq!(budget::YUV_FULL_MIN, 0);
    assert_eq!(budget::YUV_FULL_MAX, 255);
}
