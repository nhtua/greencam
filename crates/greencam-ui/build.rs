use std::path::{Path, PathBuf};
use std::process::Command;

fn find_rc_exe() -> Option<PathBuf> {
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join("rc.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    let pf86 =
        std::env::var("ProgramFiles(x86)").unwrap_or_else(|_| r"C:\Program Files (x86)".to_owned());
    let bin_root = Path::new(&pf86).join("Windows Kits").join("10").join("bin");
    let mut versions: Vec<PathBuf> = std::fs::read_dir(&bin_root)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    versions.sort_by(|a, b| b.cmp(a));
    for ver_dir in versions {
        let candidate = ver_dir.join("x64").join("rc.exe");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn find_sdk_include_dirs() -> Vec<PathBuf> {
    let pf86 =
        std::env::var("ProgramFiles(x86)").unwrap_or_else(|_| r"C:\Program Files (x86)".to_owned());
    let inc_root = Path::new(&pf86)
        .join("Windows Kits")
        .join("10")
        .join("Include");
    let Ok(entries) = std::fs::read_dir(&inc_root) else {
        return Vec::new();
    };
    let mut versions: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    versions.sort_by(|a, b| b.cmp(a));
    for ver_dir in versions {
        let um = ver_dir.join("um");
        let shared = ver_dir.join("shared");
        if um.join("winver.h").is_file() {
            let mut dirs = vec![um];
            if shared.is_dir() {
                dirs.push(shared);
            }
            return dirs;
        }
    }
    Vec::new()
}

fn parse_version_parts(version: &str) -> (u32, u32, u32) {
    let mut parts = version
        .split(['.', '-', '+'])
        .filter_map(|p| p.parse::<u32>().ok());
    (
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
    )
}

fn main() {
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_os != "windows" || target_env != "msvc" {
        return;
    }

    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default());
    let rc_path = manifest_dir.join("greencam.rc");
    let ico_path = manifest_dir.join("assets").join("greencam.ico");
    println!("cargo:rerun-if-changed={}", rc_path.display());
    println!("cargo:rerun-if-changed={}", ico_path.display());

    let Some(rc_exe) = find_rc_exe() else {
        panic!("rc.exe not found (install the Windows 10/11 SDK to embed the GreenCam icon and metadata)");
    };

    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".to_owned());
    let (maj, min, patch) = parse_version_parts(&version);
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let res_path = out_dir.join("greencam.res");

    let mut cmd = Command::new(&rc_exe);
    cmd.args(["/nologo"]);
    for dir in find_sdk_include_dirs() {
        cmd.arg("/i").arg(dir);
    }
    let status = cmd
        .args([
            "/d",
            &format!("GREENCAM_VER_MAJOR={maj}"),
            "/d",
            &format!("GREENCAM_VER_MINOR={min}"),
            "/d",
            &format!("GREENCAM_VER_PATCH={patch}"),
            "/d",
            &format!("GREENCAM_VER_STR=\"{version}\""),
            "/fo",
        ])
        .arg(&res_path)
        .arg(&rc_path)
        .status()
        .expect("failed to execute rc.exe");
    assert!(status.success(), "rc.exe failed with status {status}");

    // Link only into the `greencam` binary, not library/unit-test targets.
    println!("cargo:rustc-link-arg-bin=greencam={}", res_path.display());
}
