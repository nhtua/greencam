//! Desktop binary entrypoint (M5 plan Task 11).
//!
//! CLI: `--mock`, `--plugins-dir` (repeatable), `--config-dir`, `--help`.
//! `--help` prints usage and exits 0 headlessly (no GPU, no capture, no
//! window). The windowed run delegates to [`EguiAppRunner::run`]; startup
//! failures inside the event loop surface as a nonzero exit code.

use std::env;
use std::path::PathBuf;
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

fn main() -> ExitCode {
    match parse_args(env::args().skip(1)) {
        Ok(Some(options)) => match EguiAppRunner::run(options) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("greencam: {err}");
                ExitCode::FAILURE
            }
        },
        Ok(None) => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("greencam: {message}\n\n{USAGE}");
            ExitCode::FAILURE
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
        plugins_dirs.push(PathBuf::from("plugins"));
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
