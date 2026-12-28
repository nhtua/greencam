//! M0 seam, ABI layout, enum vocabulary, and §5 budget constant gate tests.
//!
//! Enforces:
//! - Platform conditional compilation (OS, family, and Cargo `target` tables) stays confined to
//!   `crates/greencam-io/` (AGENTS.md, M8 spec §10).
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

// Every token below is split across `concat!` pieces so this test source never contains a
// literal banned needle and does not flag itself.
const CFG_OPEN: &str = concat!("cf", "g(");
const CFG_MACRO_OPEN: &str = concat!("cf", "g!(");
const CFG_ATTR_OPEN: &str = concat!("cf", "g_attr(");
const TARGET_OS: &str = concat!("target", "_os");
const TARGET_FAMILY: &str = concat!("target", "_family");
const UNIX: &str = concat!("un", "ix");
const WINDOWS: &str = concat!("win", "dows");

/// Lines carrying one of these open a cfg predicate.
const CFG_OPENERS: [&str; 3] = [CFG_OPEN, CFG_MACRO_OPEN, CFG_ATTR_OPEN];
/// Whole-word platform predicates flagged on a line that opens a cfg predicate.
const PLATFORM_WORDS: [&str; 4] = [TARGET_OS, TARGET_FAMILY, UNIX, WINDOWS];

/// The M8 spec §10 needle list; each is caught by `line_is_banned` (proved by self-test).
const SPEC_NEEDLES: [&str; 6] = [
    concat!("cf", "g(", "target", "_os"),
    concat!("cf", "g(", "un", "ix"),
    concat!("cf", "g(", "win", "dows"),
    concat!("cf", "g(not(", "un", "ix"),
    concat!("cf", "g(not(", "win", "dows"),
    concat!("target", "_family"),
];

/// Files outside `crates/greencam-io/` allowed to carry banned lines, as
/// `(path relative to the workspace root, expected hit count, reason)`. A count mismatch (more
/// or fewer hits) fails. Adding or changing an entry is a reviewed change.
const CFG_ALLOWLIST: &[(&str, usize, &str)] = &[
    (
        "crates/greencam-ui/src/main.rs",
        2,
        "release windows_subsystem = \"windows\" attribute; test-only Unix symlink case in resolve_default_plugins_dirs test",
    ),
    (
        "crates/greencam-plugin/src/manifest.rs",
        1,
        "test-only: symlink_escape_is_rejected uses std::os::unix::fs::symlink",
    ),
    (
        "crates/greencam-plugin/src/manager/lockfile.rs",
        1,
        "test-only: lockfile_rejects_symlinked_file_tmp_and_dir uses std::os::unix symlink",
    ),
    (
        "crates/greencam-plugin/tests/plugin_manager_install_reject_zipslip.rs",
        1,
        "test-only: strips_suid_sgid_bits_during_extraction uses Unix permission bits",
    ),
    (
        "crates/greencam-ai/tests/model_manager_download_verify.rs",
        1,
        "test-only: symlinked staging .part rejection uses std::os::unix symlink",
    ),
    (
        "crates/greencam-ui/tests/host_state_and_boundary_gates.rs",
        2,
        "not a cfg: concat! needle and fixture strings of the UI boundary scanner",
    ),
];

#[derive(Debug, Eq, PartialEq)]
struct CfgViolation {
    path: PathBuf,
    line_num: usize,
    line: String,
}

fn has_word(line: &str, word: &str) -> bool {
    line.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .any(|token| token == word)
}

/// A line is banned if it names the target family anywhere, or opens a cfg predicate
/// (`cfg(`, `cfg!(`, `cfg_attr(`) and names a platform word as a whole word.
fn line_is_banned(line: &str) -> bool {
    line.contains(TARGET_FAMILY)
        || (CFG_OPENERS.iter().any(|open| line.contains(open))
            && PLATFORM_WORDS.iter().any(|word| has_word(line, word)))
}

/// A Cargo.toml line is banned if it opens or dots into a `target` table (`[target.` or
/// `target.`), covering cfg tables with either quote style and target triples.
fn cargo_line_is_banned(line: &str) -> bool {
    let trimmed = line.trim_start();
    trimmed.starts_with("[target.") || trimmed.starts_with("target.")
}

fn scan_str(path: &Path, contents: &str, banned: fn(&str) -> bool) -> Vec<CfgViolation> {
    contents
        .lines()
        .enumerate()
        .filter(|(_, line)| banned(line))
        .map(|(idx, line)| CfgViolation {
            path: path.to_path_buf(),
            line_num: idx + 1,
            line: line.trim().to_owned(),
        })
        .collect()
}

fn scan_source_str(path: &Path, contents: &str) -> Vec<CfgViolation> {
    scan_str(path, contents, line_is_banned)
}

fn scan_cargo_toml_str(path: &Path, contents: &str) -> Vec<CfgViolation> {
    scan_str(path, contents, cargo_line_is_banned)
}

/// Collects files named by `want` under `dir`, skipping `skip_dir` and build/VCS directories.
fn collect_files(dir: &Path, skip_dir: &Path, want: fn(&Path) -> bool, out: &mut Vec<PathBuf>) {
    let entries = fs::read_dir(dir)
        .unwrap_or_else(|err| panic!("failed to read directory {}: {err}", dir.display()));

    for entry in entries {
        let entry = entry.unwrap_or_else(|err| {
            panic!("failed to read entry under {}: {err}", dir.display());
        });
        let path = entry.path();
        if path == skip_dir {
            continue;
        }
        if path.is_dir() {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if matches!(name, "target" | ".git" | "node_modules" | "boneyard") {
                continue;
            }
            collect_files(&path, skip_dir, want, out);
        } else if want(&path) {
            out.push(path);
        }
    }
}

fn is_rs(path: &Path) -> bool {
    path.extension().and_then(|ext| ext.to_str()) == Some("rs")
}

fn is_cargo_toml(path: &Path) -> bool {
    path.file_name().and_then(|n| n.to_str()) == Some("Cargo.toml")
}

fn scan_files(
    files: &mut [PathBuf],
    scan: fn(&Path, &str) -> Vec<CfgViolation>,
) -> Vec<CfgViolation> {
    files.sort();
    let mut violations = Vec::new();
    for path in files.iter() {
        let contents = fs::read_to_string(path)
            .unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
        violations.extend(scan(path, &contents));
    }
    violations
}

/// An allowlisted path whose hit count differs from the expected count.
#[derive(Debug, Eq, PartialEq)]
struct CountMismatch<'a> {
    path: &'a str,
    expected: usize,
    actual: usize,
}

/// Splits hits into (hits on paths not allowlisted, allowlist entries whose count differs).
fn apply_allowlist<'a>(
    workspace_root: &Path,
    hits: Vec<CfgViolation>,
    allowlist: &[(&'a str, usize, &str)],
) -> (Vec<CfgViolation>, Vec<CountMismatch<'a>>) {
    let rel = |p: &Path| {
        p.strip_prefix(workspace_root)
            .unwrap_or(p)
            .to_string_lossy()
            .replace('\\', "/")
    };
    let mismatches = allowlist
        .iter()
        .map(|&(path, expected, _)| CountMismatch {
            path,
            expected,
            actual: hits.iter().filter(|h| rel(&h.path) == path).count(),
        })
        .filter(|m| m.actual != m.expected)
        .collect();
    let violations = hits
        .into_iter()
        .filter(|h| !allowlist.iter().any(|(path, _, _)| rel(&h.path) == *path))
        .collect();
    (violations, mismatches)
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("CARGO_MANIFEST_DIR should have workspace root two levels up")
        .to_path_buf()
}

/// Verifies no `.rs` file under `crates/` outside `crates/greencam-io/` uses a platform cfg
/// predicate unless allowlisted with its exact count, and no `Cargo.toml` outside
/// `crates/greencam-io/` declares a `target` table (M8 spec §10).
#[test]
fn cfg_scan_only_greencam_io() {
    let workspace_root = workspace_root();
    let crates_root = workspace_root.join("crates");
    assert!(
        crates_root.is_dir(),
        "expected crates root at {}",
        crates_root.display()
    );
    let io_dir = crates_root.join("greencam-io");

    let mut rs_files = Vec::new();
    collect_files(&crates_root, &io_dir, is_rs, &mut rs_files);
    assert!(
        !rs_files.is_empty(),
        "expected at least one .rs file under {}",
        crates_root.display()
    );
    let hits = scan_files(&mut rs_files, scan_source_str);
    let (violations, mismatches) = apply_allowlist(&workspace_root, hits, CFG_ALLOWLIST);
    assert!(
        violations.is_empty(),
        "found platform cfg outside crates/greencam-io/ not on CFG_ALLOWLIST: {violations:#?}"
    );
    assert!(
        mismatches.is_empty(),
        "CFG_ALLOWLIST hit counts differ from expected: {mismatches:#?}"
    );

    let mut tomls = Vec::new();
    collect_files(&workspace_root, &io_dir, is_cargo_toml, &mut tomls);
    assert!(
        tomls
            .iter()
            .any(|p| p == &workspace_root.join("Cargo.toml")),
        "expected the workspace Cargo.toml in the scan"
    );
    let toml_violations = scan_files(&mut tomls, scan_cargo_toml_str);
    assert!(
        toml_violations.is_empty(),
        "found Cargo target table outside crates/greencam-io/: {toml_violations:#?}"
    );
}

/// Proves the source scanner detects each spec needle and ignores clean code.
#[test]
fn cfg_scan_self_test_detects_each_needle() {
    let synthetic_path = Path::new("crates/greencam-core/src/synthetic.rs");
    let clean = "pub fn ok() -> u32 {\n    42\n}\n";
    assert!(scan_source_str(synthetic_path, clean).is_empty());

    for needle in SPEC_NEEDLES {
        let source = format!("#[{needle} = \"x\")]\nfn f() {{}}\n");
        let violations = scan_source_str(synthetic_path, &source);
        assert_eq!(violations.len(), 1, "needle {needle} not detected");
        assert_eq!(violations[0].path, synthetic_path);
        assert_eq!(violations[0].line_num, 1);
        assert!(violations[0].line.contains(needle));
    }
}

/// Proves `any(...)`, `cfg!`, and `cfg_attr` forms are detected and non-words are ignored.
#[test]
fn cfg_scan_self_test_detects_each_form() {
    let path = Path::new("crates/greencam-core/src/synthetic.rs");
    let banned = [
        format!("#[{CFG_OPEN}any({UNIX}, test))]"),
        format!("#[{CFG_OPEN}all(test, not({WINDOWS})))]"),
        format!("if {CFG_MACRO_OPEN}{WINDOWS}) {{}}"),
        format!("#[{CFG_ATTR_OPEN}{TARGET_OS} = \"macos\", allow(dead_code))]"),
    ];
    for line in &banned {
        assert_eq!(scan_source_str(path, line).len(), 1, "not detected: {line}");
    }
    let allowed = [
        format!("#[{CFG_OPEN}test)]"),
        format!("#[{CFG_OPEN}feature = \"{UNIX}y\")]"),
        format!("// runs on {WINDOWS} and {UNIX}"),
    ];
    for line in &allowed {
        assert!(scan_source_str(path, line).is_empty(), "false hit: {line}");
    }
}

/// Proves the Cargo.toml scanner detects `target` tables in every quoting and triple form.
#[test]
fn cfg_scan_self_test_detects_cargo_target_tables() {
    let path = Path::new("crates/greencam-core/Cargo.toml");
    assert!(scan_cargo_toml_str(path, "[dependencies]\nfoo = \"1\"\n").is_empty());
    let banned = [
        concat!("[target.'cf", "g(un", "ix)'.dependencies]"),
        concat!("[target.\"cf", "g(win", "dows)\".dependencies]"),
        "[target.x86_64-unknown-linux-gnu.dependencies]",
        concat!("  target.'cf", "g(un", "ix)'.dependencies.foo = \"1\""),
    ];
    for line in banned {
        let source = format!("[dependencies]\n{line}\n");
        let violations = scan_cargo_toml_str(path, &source);
        assert_eq!(violations.len(), 1, "not detected: {line}");
        assert_eq!(violations[0].line_num, 2);
    }
}

/// Proves allowlisted paths pass at the exact count, others fail, and counts must match.
#[test]
fn cfg_scan_self_test_allowlist() {
    let root = Path::new("/ws");
    let hit = |p: &str| CfgViolation {
        path: root.join(p),
        line_num: 1,
        line: String::new(),
    };
    let allow: &[(&str, usize, &str)] = &[
        ("crates/a/x.rs", 1, "exact"),
        ("crates/b/y.rs", 1, "gone"),
        ("crates/d/w.rs", 1, "grew"),
    ];
    let hits = vec![
        hit("crates/a/x.rs"),
        hit("crates/c/z.rs"),
        hit("crates/d/w.rs"),
        hit("crates/d/w.rs"),
    ];
    let (violations, mismatches) = apply_allowlist(root, hits, allow);
    assert_eq!(violations, vec![hit("crates/c/z.rs")]);
    assert_eq!(
        mismatches,
        vec![
            CountMismatch {
                path: "crates/b/y.rs",
                expected: 1,
                actual: 0
            },
            CountMismatch {
                path: "crates/d/w.rs",
                expected: 1,
                actual: 2
            },
        ]
    );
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
