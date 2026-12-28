//! Desktop binary entrypoint (M5 plan Task 11).
//!
//! CLI: `--mock`, `--plugins-dir` (repeatable), `--config-dir`, `--help`.
//! `--help` prints usage and exits 0 headlessly (no GPU, no capture, no
//! window). The windowed run delegates to [`EguiAppRunner::run`]; startup
//! failures inside the event loop surface as a nonzero exit code.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::env;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use greencam_ui::app::persistence::SettingsStore;
use greencam_ui::frontend::egui::window::{EguiAppRunner, RunOptions};

const USAGE: &str = "\
GreenCam Studio — desktop virtual-camera studio

USAGE:
    greencam [OPTIONS]

OPTIONS:
    --mock                Open the built-in mock camera (no hardware needed)
    --plugins-dir <DIR>   Scan DIR for .gcplug plugin packages (repeatable;
                          default: ./plugins)
    --config-dir <DIR>    Read/write settings.toml + looks under DIR
                          (default: the OS config directory)
    -h, --help            Print this help and exit
";

fn ensure_migraphx_cache_env() {
    if env::var_os("ORT_MIGRAPHX_MODEL_CACHE_PATH")
        .filter(|v| !v.is_empty())
        .is_none()
    {
        if let Some(dir) = greencam_ai::ep::default_migraphx_cache_dir() {
            let _ = std::fs::create_dir_all(&dir);
            env::set_var("ORT_MIGRAPHX_MODEL_CACHE_PATH", &dir);
        }
    }
    if env::var_os("MIGRAPHX_GPU_COMPILE_PARALLEL")
        .filter(|v| !v.is_empty())
        .is_none()
    {
        let threads = greencam_ai::ep::default_migraphx_compile_threads();
        env::set_var("MIGRAPHX_GPU_COMPILE_PARALLEL", threads.to_string());
    }
}

const CRASH_LOG_FILE: &str = "crash.log";

fn crash_log_path() -> Option<PathBuf> {
    directories::ProjectDirs::from(
        greencam_core::APP_DIRS_ID.0,
        greencam_core::APP_DIRS_ID.1,
        greencam_core::APP_DIRS_ID.2,
    )
    .map(|d| d.data_local_dir().join(CRASH_LOG_FILE))
}

/// Best-effort append to `<data_local_dir>/crash.log`; never panics.
fn append_crash_log(kind: &str, message: &str) {
    let _ = std::panic::catch_unwind(|| {
        let Some(path) = crash_log_path() else {
            return;
        };
        append_crash_log_to(&path, kind, message);
    });
}

fn append_crash_log_to(path: &Path, kind: &str, message: &str) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let _ = writeln!(file, "[{secs}] {kind}: {message}");
    }
}

fn install_panic_hook() {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let msg = info.to_string();
            append_crash_log("panic", &msg);
        }));
        prev(info);
    }));
}

fn report_fatal_startup(message: &str) {
    append_crash_log("startup", message);
    greencam_io::shell::show_fatal_error("GreenCam — Startup Error", message);
}

fn main() -> ExitCode {
    install_panic_hook();
    greencam_core::logging::init_from_env();
    ensure_migraphx_cache_env();
    // Before any ONNX Runtime use, including the precompile subprocess below.
    greencam_ui::app::pipeline::apply_runtime_library_hint();
    let raw_args: Vec<String> = env::args().skip(1).collect();
    if let Some(exit) = maybe_run_precompile_cli(&raw_args) {
        return exit;
    }
    match parse_args(raw_args.into_iter()) {
        Ok(Some(options)) => match EguiAppRunner::run(options) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                let msg = format!("greencam: {err}");
                report_fatal_startup(&msg);
                ExitCode::FAILURE
            }
        },
        Ok(None) => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        Err(message) => {
            let msg = format!("greencam: {message}\n\n{USAGE}");
            report_fatal_startup(&msg);
            ExitCode::FAILURE
        }
    }
}

/// Internal subprocess entrypoint used by `ModelManager` so native MIGraphX compiler
/// aborts (`SIGABRT`) never terminate the studio UI process.
fn maybe_run_precompile_cli(args: &[String]) -> Option<ExitCode> {
    let mut model_path: Option<PathBuf> = None;
    let mut model_id: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--precompile-model" => {
                let Some(val) = args.get(i + 1) else {
                    eprintln!("greencam: --precompile-model requires a path");
                    return Some(ExitCode::FAILURE);
                };
                model_path = Some(PathBuf::from(val));
                i += 2;
            }
            "--model-id" => {
                let Some(val) = args.get(i + 1) else {
                    eprintln!("greencam: --model-id requires an id");
                    return Some(ExitCode::FAILURE);
                };
                model_id = Some(val.clone());
                i += 2;
            }
            _ => i += 1,
        }
    }
    let path = model_path?;
    let id = model_id.unwrap_or_default();
    let cfg = greencam_ai::ep::EpChainConfig::for_model_path(&id, &path);
    match greencam_ai::ep::precompile_model(&path, &cfg) {
        Ok(_) => Some(ExitCode::SUCCESS),
        Err(err) => {
            eprintln!("[greencam-ai] precompile failed: {err}");
            Some(ExitCode::FAILURE)
        }
    }
}

/// `Ok(None)` = `--help` (print usage, exit 0); `Err` = bad usage (nonzero
/// exit with the usage on stderr).
fn parse_args(args: impl Iterator<Item = String>) -> Result<Option<RunOptions>, String> {
    let mut mock = false;
    let mut plugins_dirs = Vec::new();
    let mut config_dir: Option<PathBuf> = None;
    let mut args = args.peekable();

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--help" | "-h" => return Ok(None),
            "--mock" => mock = true,
            "--plugins-dir" => {
                let dir = args.next().ok_or("--plugins-dir needs a path")?;
                plugins_dirs.push(PathBuf::from(dir));
            }
            "--config-dir" => {
                let dir = args.next().ok_or("--config-dir needs a path")?;
                config_dir = Some(PathBuf::from(dir));
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }

    if plugins_dirs.is_empty() {
        let exe_path = env::current_exe().ok();
        let manifest_dir = env::var_os("CARGO_MANIFEST_DIR").map(PathBuf::from);
        let user_plugins_dir = greencam_plugin::manager::PluginManager::default_plugins_dir().ok();
        plugins_dirs = resolve_default_plugins_dirs(
            Path::new("plugins"),
            exe_path.as_deref(),
            manifest_dir.as_deref(),
            user_plugins_dir.as_deref(),
        );
    }
    let store = match config_dir {
        Some(dir) => SettingsStore::with_root(dir),
        None => SettingsStore::open_default()
            .ok_or("no OS config directory found (pass --config-dir)")?,
    };
    Ok(Some(RunOptions {
        mock,
        plugins_dirs,
        store,
    }))
}

/// Resolve the default `.gcplug` scan directory when `--plugins-dir` is omitted:
/// 1. `./plugins` in the current working directory (existing default),
/// 2. `<exe_dir>/plugins` (packaged binary layout),
/// 3. `<exe_dir>/../Resources/plugins` (app bundle `Contents/Resources`, M8 spec §8.2),
/// 4. `<exe_dir>/../share/greencam/plugins` (Linux AppImage / FHS `usr/bin` -> `usr/share/greencam`),
/// 5. `<exe_dir>/../../plugins` (workspace `target/{debug,release}/greencam`),
/// 6. `$CARGO_MANIFEST_DIR/../../plugins` (`cargo run` from `crates/greencam-ui`
///    with an external `CARGO_TARGET_DIR`).
///
/// Falls back to `cwd_plugins` if none exist.
fn resolve_default_plugins_dir(
    cwd_plugins: &Path,
    exe_path: Option<&Path>,
    manifest_dir: Option<&Path>,
) -> PathBuf {
    if cwd_plugins.is_dir() {
        return cwd_plugins.to_path_buf();
    }
    if let Some(exe_dir) = exe_path.and_then(Path::parent) {
        for rel in [
            "plugins",
            "../Resources/plugins",
            "../share/greencam/plugins",
            "../../plugins",
        ] {
            let candidate = exe_dir.join(rel);
            if candidate.is_dir() {
                return candidate;
            }
        }
    }
    if let Some(dir) = manifest_dir {
        let candidate = dir.join("../../plugins");
        if candidate.is_dir() {
            return candidate;
        }
    }
    cwd_plugins.to_path_buf()
}

/// Resolve the ordered `.gcplug` scan directories when `--plugins-dir` is omitted:
/// `[bundled_plugins_dir, user_plugins_dir]` (bundled first so bundled IDs take
/// precedence; missing `user_plugins_dir` skipped cleanly; deduplicated by
/// canonical path so bundled plugins never produce duplicate rejected rows).
fn resolve_default_plugins_dirs(
    cwd_plugins: &Path,
    exe_path: Option<&Path>,
    manifest_dir: Option<&Path>,
    user_plugins_dir: Option<&Path>,
) -> Vec<PathBuf> {
    let bundled = resolve_default_plugins_dir(cwd_plugins, exe_path, manifest_dir);
    let mut dirs = vec![bundled.clone()];
    if let Some(user_dir) = user_plugins_dir {
        if user_dir.is_dir() && !same_canonical_dir(&bundled, user_dir) {
            dirs.push(user_dir.to_path_buf());
        }
    }
    dirs
}

fn same_canonical_dir(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => a == b,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            static SEQ: AtomicUsize = AtomicUsize::new(0);
            let seq = SEQ.fetch_add(1, Ordering::Relaxed);
            let path =
                env::temp_dir().join(format!("greencam-main-{tag}-{}-{seq}", std::process::id()));
            fs::create_dir_all(&path).expect("create temp dir");
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn resolve_default_plugins_dir_prefers_cwd_then_exe_then_manifest() {
        let tmp = TempDir::new("resolve");
        let missing_cwd = tmp.0.join("missing/plugins");
        let exe_dir = tmp.0.join("repo/target/debug");
        let exe_path = exe_dir.join("greencam");
        let manifest_dir = tmp.0.join("ext/crates/greencam-ui");

        // None exist: returns cwd_plugins verbatim.
        assert_eq!(
            resolve_default_plugins_dir(&missing_cwd, Some(&exe_path), Some(&manifest_dir)),
            missing_cwd
        );

        // Only CARGO_MANIFEST_DIR/../../plugins exists.
        let ext_plugins = tmp.0.join("ext/plugins");
        fs::create_dir_all(&manifest_dir).expect("manifest dir");
        fs::create_dir_all(&ext_plugins).expect("ext plugins");
        assert_eq!(
            resolve_default_plugins_dir(&missing_cwd, Some(&exe_path), Some(&manifest_dir)),
            manifest_dir.join("../../plugins")
        );

        // Workspace target/{debug,release}/greencam beats CARGO_MANIFEST_DIR.
        let repo_plugins = tmp.0.join("repo/plugins");
        fs::create_dir_all(&exe_dir).expect("exe dir");
        fs::create_dir_all(&repo_plugins).expect("repo plugins");
        assert_eq!(
            resolve_default_plugins_dir(&missing_cwd, Some(&exe_path), Some(&manifest_dir)),
            exe_dir.join("../../plugins")
        );

        // Adjacent <exe_dir>/plugins beats ../../plugins.
        let adj_plugins = exe_dir.join("plugins");
        fs::create_dir_all(&adj_plugins).expect("adj plugins");
        assert_eq!(
            resolve_default_plugins_dir(&missing_cwd, Some(&exe_path), Some(&manifest_dir)),
            adj_plugins
        );

        // App bundle: <exe_dir>/../Resources/plugins beats ../../plugins.
        let bundle_macos = tmp.0.join("X.app/Contents/MacOS");
        let bundle_exe = bundle_macos.join("greencam");
        let bundle_plugins = tmp.0.join("X.app/Contents/Resources/plugins");
        fs::create_dir_all(&bundle_macos).expect("bundle exe dir");
        fs::create_dir_all(&bundle_plugins).expect("bundle plugins");
        fs::create_dir_all(tmp.0.join("X.app/plugins")).expect("decoy ../../plugins");
        assert_eq!(
            resolve_default_plugins_dir(&missing_cwd, Some(&bundle_exe), Some(&manifest_dir)),
            bundle_macos.join("../Resources/plugins")
        );

        // Linux AppImage / FHS: <exe_dir>/../share/greencam/plugins beats ../../plugins.
        let appimage_bin = tmp.0.join("AppDir/usr/bin");
        let appimage_exe = appimage_bin.join("greencam");
        let appimage_plugins = tmp.0.join("AppDir/usr/share/greencam/plugins");
        fs::create_dir_all(&appimage_bin).expect("appimage bin dir");
        fs::create_dir_all(&appimage_plugins).expect("appimage plugins");
        fs::create_dir_all(tmp.0.join("AppDir/plugins")).expect("decoy ../../plugins");
        assert_eq!(
            resolve_default_plugins_dir(&missing_cwd, Some(&appimage_exe), Some(&manifest_dir)),
            appimage_bin.join("../share/greencam/plugins")
        );

        // cwd/plugins always wins.
        let cwd_plugins = tmp.0.join("cwd/plugins");
        fs::create_dir_all(&cwd_plugins).expect("cwd plugins");
        assert_eq!(
            resolve_default_plugins_dir(&cwd_plugins, Some(&exe_path), Some(&manifest_dir)),
            cwd_plugins
        );
    }

    #[test]
    fn explicit_plugins_dir_overrides_default_resolution() {
        let tmp = TempDir::new("explicit");
        let custom = tmp.0.join("custom");
        let cfg = tmp.0.join("cfg");
        let opts = parse_args(
            [
                "--plugins-dir",
                custom.to_str().expect("utf8"),
                "--config-dir",
                cfg.to_str().expect("utf8"),
            ]
            .into_iter()
            .map(str::to_owned),
        )
        .expect("parse ok")
        .expect("not help");
        assert_eq!(opts.plugins_dirs, vec![custom]);
    }

    #[test]
    fn resolve_default_plugins_dirs_appends_user_dir_and_deduplicates() {
        let tmp = TempDir::new("dual-dirs");
        let bundled = tmp.0.join("bundled");
        let user_missing = tmp.0.join("missing-user");
        let user_existing = tmp.0.join("user-plugins");
        fs::create_dir_all(&bundled).expect("bundled dir");

        // Missing user plugins dir is skipped cleanly.
        assert_eq!(
            resolve_default_plugins_dirs(&bundled, None, None, Some(&user_missing)),
            vec![bundled.clone()]
        );

        // Existing distinct user plugins dir follows bundled dir.
        fs::create_dir_all(&user_existing).expect("user dir");
        assert_eq!(
            resolve_default_plugins_dirs(&bundled, None, None, Some(&user_existing)),
            vec![bundled.clone(), user_existing.clone()]
        );

        // Same path (or non-canonical equivalent) deduplicates to bundled only.
        assert_eq!(
            resolve_default_plugins_dirs(&bundled, None, None, Some(&bundled)),
            vec![bundled.clone()]
        );
        #[cfg(unix)]
        {
            let link = tmp.0.join("bundled-link");
            std::os::unix::fs::symlink(&bundled, &link).expect("symlink bundled");
            assert_eq!(
                resolve_default_plugins_dirs(&bundled, None, None, Some(&link)),
                vec![bundled]
            );
        }
    }

    #[test]
    fn append_crash_log_to_creates_parent_and_appends() {
        let tmp = TempDir::new("crash-log");
        let log_path = tmp.0.join("nested").join(CRASH_LOG_FILE);
        append_crash_log_to(&log_path, "panic", "first failure");
        append_crash_log_to(&log_path, "startup", "second failure");
        let text = fs::read_to_string(&log_path).expect("read crash log");
        assert!(text.contains("panic: first failure"));
        assert!(text.contains("startup: second failure"));
    }
}
