//! M5 Task 1 UI boundary gate (M5 spec §3/§6.3, plan Task 1).
//!
//! Enforces the framework-blind app/surface layers: no `.rs` file under
//! `crates/greencam-ui/src/{app,surface}/` may import `egui`, `egui_winit`,
//! `winit`, or `rfd` (via `use` paths or `extern crate` declarations). The
//! `frontend-egui` feature-gated `src/frontend/` layer is the ONLY place those
//! imports are legal, and `cargo test -p greencam-ui --no-default-features`
//! proves the app core compiles without any of them.
//!
//! Scanner logic is factored into `scan_source_str` so the synthetic
//! self-test (copied from `greencam-core/tests/cfg_and_abi_gates.rs`) can
//! prove detection without touching the real tree.

#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};

/// Built dynamically so this test source file never contains a literal banned
/// import path (keeps the scanner honest about `frontend/` too).
const BANNED_CRATES: [&str; 4] = ["egui", "egui_winit", "winit", "rfd"];

#[derive(Debug, Eq, PartialEq)]
struct BoundaryViolation {
    path: PathBuf,
    line_num: usize,
    line: String,
}

/// True when `line` imports any banned crate via `use` or `extern crate`.
///
/// Matches `use egui::…` / `use winit;` (including `pub`/`crate`/`super`
/// prefixes and aliasing tails) and `extern crate egui;`. Comments and
/// doc-links are not code, but conservative over-matching is safe here:
/// `frontend/` is never scanned, so the only way to trip a false positive in
/// `app/`/`surface/` is a genuinely banned import.
fn line_imports_banned_crate(line: &str) -> bool {
    let trimmed = line.trim();
    let Some(rest) = trimmed
        .strip_prefix("use ")
        .or_else(|| trimmed.strip_prefix("pub use "))
        .or_else(|| trimmed.strip_prefix("pub(crate) use "))
        .or_else(|| trimmed.strip_prefix("pub(super) use "))
        .or_else(|| trimmed.strip_prefix("extern crate "))
    else {
        return false;
    };
    let root = rest
        .split([':', '<', ' ', '{', ';'])
        .next()
        .unwrap_or_default()
        .trim();
    BANNED_CRATES.contains(&root)
}

fn scan_source_str(path: &Path, contents: &str) -> Vec<BoundaryViolation> {
    contents
        .lines()
        .enumerate()
        .filter(|(_, line)| line_imports_banned_crate(line))
        .map(|(idx, line)| BoundaryViolation {
            path: path.to_path_buf(),
            line_num: idx + 1,
            line: line.trim().to_owned(),
        })
        .collect()
}

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries =
        fs::read_dir(dir).unwrap_or_else(|err| panic!("failed to read {}: {err}", dir.display()));
    for entry in entries {
        let entry = entry
            .unwrap_or_else(|err| panic!("failed to read entry under {}: {err}", dir.display()));
        let path = entry.path();
        if path.is_dir() {
            collect_rs_files(&path, out);
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

/// Verifies the frozen app/surface layers import zero UI-framework types.
#[test]
fn app_and_surface_import_no_ui_framework_types() {
    let crate_root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let src = crate_root.join("src");

    let mut scanned = 0usize;
    let mut violations = Vec::new();
    for layer in ["app", "surface"] {
        let layer_dir = src.join(layer);
        assert!(
            layer_dir.is_dir(),
            "expected {} at {}",
            layer,
            layer_dir.display()
        );
        let mut rs_files = Vec::new();
        collect_rs_files(&layer_dir, &mut rs_files);
        rs_files.sort();
        assert!(
            !rs_files.is_empty(),
            "expected .rs files under {}",
            layer_dir.display()
        );
        for path in rs_files {
            scanned += 1;
            let contents = fs::read_to_string(&path)
                .unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
            violations.extend(scan_source_str(&path, &contents));
        }
    }

    assert!(
        violations.is_empty(),
        "found UI-framework imports in app/ or surface/ (only src/frontend/ may import \
         egui/egui_winit/winit/rfd, M5 spec §3): {violations:#?}"
    );
    // Sanity: the scan actually saw the Task 1 scaffold, not an empty tree.
    assert!(
        scanned >= 15,
        "boundary scan only saw {scanned} files; expected the full app/+surface/ scaffold"
    );
}

/// Proves the scanner detects synthetic banned imports and ignores clean code.
#[test]
fn boundary_scan_self_test_detects_synthetic_ui_framework_imports() {
    let synthetic_path = Path::new("crates/greencam-ui/src/synthetic.rs");

    let clean = "pub fn ok() -> u32 {\n    42\n}\n";
    assert!(scan_source_str(synthetic_path, clean).is_empty());

    let banned_lines = [
        "use egui::Context;",
        "pub use winit::event_loop::EventLoop;",
        "use egui_winit::State;",
        "use rfd::FileDialog;",
        "extern crate egui;",
    ];
    for banned in banned_lines {
        let violations = scan_source_str(synthetic_path, banned);
        assert_eq!(
            violations.len(),
            1,
            "expected detection of {banned:?}, got {violations:#?}"
        );
        assert_eq!(violations[0].path, synthetic_path);
        assert_eq!(violations[0].line_num, 1);
    }

    // Crate-prefixed/aliased forms and lookalikes: `winit`/`egui` as path
    // segments inside a longer crate name must not match, `winit` aliasing
    // via `as` must match, and plain code mentioning the names is fine.
    let aliased = "use winit as w;\n";
    assert_eq!(scan_source_str(synthetic_path, aliased).len(), 1);

    let lookalikes = [
        "use greencam_ui::frontend::egui::theme;\n",
        "let path = \"egui_winit\";\n",
        "// use winit::event_loop::EventLoop;\n",
    ];
    for clean_line in lookalikes {
        assert!(
            scan_source_str(synthetic_path, clean_line).is_empty(),
            "false positive on {clean_line:?}"
        );
    }
}
