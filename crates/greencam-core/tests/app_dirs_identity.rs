//! Spec §8.1 (AI-1, D7): every `ProjectDirs::from` call uses `greencam_core::APP_DIRS_ID`.
//!
//! A call with a string-literal argument list creates a second app-folder identity, which on
//! macOS is a second folder under `~/Library/Application Support/`.

#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};

use greencam_core::APP_DIRS_ID;

// Built dynamically so this test source file never contains the literal needles.
const TYPE_NAME: &str = concat!("Project", "Dirs");
const FROM_CALL: &str = concat!("Project", "Dirs::from(");
const FROM_PATH_CALL: &str = concat!("Project", "Dirs::from_path(");
const RENAMED_IMPORT: &str = concat!("Project", "Dirs as ");
/// The only argument list allowed, whitespace removed and `greencam_core::` stripped.
const ALLOWED_ARGS: &str = "APP_DIRS_ID.0,APP_DIRS_ID.1,APP_DIRS_ID.2";

fn line_at(contents: &str, start: usize) -> (usize, String) {
    let line_num = contents[..start].matches('\n').count() + 1;
    let line = contents[start..].lines().next().unwrap_or_default();
    (line_num, line.trim().to_owned())
}

/// Returns `(line_num, line)` for each app-folder identity that bypasses `APP_DIRS_ID`:
/// a `from(` call whose argument list is not exactly the three `APP_DIRS_ID` fields
/// (whitespace, newlines, a trailing comma, and a `greencam_core::` prefix ignored), any
/// `from_path(` call, and any renamed import of the type.
fn identity_violations(contents: &str) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    for (start, _) in contents.match_indices(FROM_CALL) {
        let rest = &contents[start + FROM_CALL.len()..];
        let args: String = rest[..rest.find(')').unwrap_or(rest.len())]
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        let args = args.replace("greencam_core::", "");
        if args.trim_end_matches(',') != ALLOWED_ARGS {
            found.push(line_at(contents, start));
        }
    }
    for needle in [FROM_PATH_CALL, RENAMED_IMPORT] {
        for (start, _) in contents.match_indices(needle) {
            found.push(line_at(contents, start));
        }
    }
    found.sort();
    found
}

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries = fs::read_dir(dir)
        .unwrap_or_else(|err| panic!("failed to read directory {}: {err}", dir.display()));
    for entry in entries {
        let path = entry
            .unwrap_or_else(|err| panic!("failed to read entry under {}: {err}", dir.display()))
            .path();
        if path.is_dir() {
            collect_rs_files(&path, out);
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

#[test]
fn app_dirs_id_is_the_d7_identity() {
    assert_eq!(APP_DIRS_ID, ("com", "greencam", "GreenCam"));
}

#[test]
fn app_dirs_scan_self_test() {
    let call = FROM_CALL;
    let ok = [
        format!("let d = {call}APP_DIRS_ID.0, APP_DIRS_ID.1, APP_DIRS_ID.2);"),
        format!("let d = {call}\n    greencam_core::APP_DIRS_ID.0,\n    greencam_core::APP_DIRS_ID.1,\n    greencam_core::APP_DIRS_ID.2,\n);"),
        format!("use directories::{TYPE_NAME};"),
    ];
    for src in &ok {
        assert!(identity_violations(src).is_empty(), "false positive: {src}");
    }
    let bad = [
        format!("a\nlet d = {call}\"\", \"\", \"GreenCam\");"),
        format!("let d = {call}\n    \"io\", \"g\", \"g\");"),
        format!("let d = {call}APP_DIRS_ID.0, \"x\", \"y\");"),
        format!("let d = {call}r\"com\", r\"greencam\", r\"GreenCam\");"),
        format!("let d = {call}Q, O, A);"),
        format!("use directories::{TYPE_NAME} as Dirs;"),
        format!("let d = {TYPE_NAME}::from_path(p);"),
    ];
    for src in &bad {
        assert_eq!(identity_violations(src).len(), 1, "missed: {src}");
    }
}

#[test]
fn app_dirs_single_identity() {
    let crates_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("CARGO_MANIFEST_DIR should sit under crates/");
    let mut rs_files = Vec::new();
    collect_rs_files(crates_root, &mut rs_files);
    rs_files.sort();
    assert!(
        !rs_files.is_empty(),
        "no .rs files under {}",
        crates_root.display()
    );

    let violations: Vec<String> = rs_files
        .iter()
        .flat_map(|path| {
            let contents = fs::read_to_string(path)
                .unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
            identity_violations(&contents)
                .into_iter()
                .map(move |(n, line)| format!("{}:{n}: {line}", path.display()))
        })
        .collect();
    assert!(
        violations.is_empty(),
        "use greencam_core::APP_DIRS_ID for every app-folder identity (spec §8.1): {violations:#?}"
    );
}
