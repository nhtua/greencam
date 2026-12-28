//! Windows Dependencies Installer and runtime lookups (M8 spec §8.1–§8.4; Task 14).
//!
//! The recipe, constants, and lookup order live in the OS-blind
//! [`crate::setup_helper::windows_recipe`] so their tests run on every OS;
//! this module only probes the machine and runs the PowerShell script.
//! Nothing here elevates: ONNX Runtime installs into `%LOCALAPPDATA%`,
//! `winget --scope user` installs per user, and `onnxsim-venv` is per user.

#![allow(unsafe_code)]

use std::collections::VecDeque;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};

use greencam_core::HostPlatform;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE,
};
use windows::Win32::System::LibraryLoader::{
    LoadLibraryExW, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
};
use windows::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};

use crate::python_tools::onnxsim_venv_dir;
use crate::setup_helper::{
    parse_windows_progress, select_gpu_vendor, stream_command, windows_recipe, GpuVendor,
    SetupEvent, SetupResult, SystemDepsReport,
};

/// Suppress console window flashes when spawned from a GUI process (spec §7.2).
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// Output lines kept for a failure message.
const FAILURE_TAIL_LINES: usize = 8;
/// Microsoft Basic Render Driver vendor ID (software adapter).
const MICROSOFT_SOFTWARE_VENDOR_ID: u32 = 0x1414;
/// Companion DLLs preloaded from `lib_path.parent()` to bypass `System32`.
const COMPANION_DLLS: [&str; 3] = [
    "onnxruntime_providers_shared.dll",
    "DirectML.dll",
    "dxcompiler.dll",
];

/// Retained `HMODULE` handles (as `usize`) for process-lifetime DLL preloads.
static PRELOADED_DLLS: OnceLock<Mutex<Vec<(PathBuf, usize)>>> = OnceLock::new();

fn local_app_data() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn app_data_dir() -> Option<PathBuf> {
    Some(windows_recipe::app_data_dir(&local_app_data()?))
}

fn ort_home() -> Option<PathBuf> {
    Some(windows_recipe::ort_home(&app_data_dir()?))
}

fn windows_build_number() -> u32 {
    let mut buf = [0u16; 64];
    let mut bytes = std::mem::size_of_val(&buf) as u32;
    // SAFETY: `buf` is valid writable memory of `bytes` bytes; registry subkey
    // and value names are static NUL-terminated UTF-16 strings.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion"),
            w!("CurrentBuildNumber"),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    };
    if status != ERROR_SUCCESS {
        return 0;
    }
    let len = (bytes as usize / 2).min(buf.len());
    String::from_utf16_lossy(&buf[..len])
        .trim_end_matches('\0')
        .trim()
        .parse()
        .unwrap_or(0)
}

fn detect_gpu_vendor() -> GpuVendor {
    // SAFETY: `CreateDXGIFactory1` creates a COM DXGI factory without needing
    // caller-side `CoInitializeEx`; returned interface pointers are owned by
    // the `windows` smart wrappers.
    let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else {
        return GpuVendor::Unknown;
    };
    let mut vendor_ids: Vec<String> = Vec::new();
    for idx in 0u32.. {
        // SAFETY: `factory` is a valid `IDXGIFactory1`; iteration ends on `Err`.
        let Ok(adapter) = (unsafe { factory.EnumAdapters1(idx) }) else {
            break;
        };
        // SAFETY: `adapter` is a valid `IDXGIAdapter1`.
        let Ok(desc) = (unsafe { adapter.GetDesc1() }) else {
            continue;
        };
        if (desc.Flags & (DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32)) != 0
            || desc.VendorId == MICROSOFT_SOFTWARE_VENDOR_ID
        {
            continue;
        }
        vendor_ids.push(format!("0x{:04x}", desc.VendorId));
    }
    let refs: Vec<&str> = vendor_ids.iter().map(String::as_str).collect();
    select_gpu_vendor(&refs)
}

/// Probes `winget` by executing `winget --version` (never `Path::is_file` on
/// WindowsApps reparse points, spec §8.3).
fn winget_available() -> bool {
    Command::new("winget")
        .arg("--version")
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn python_imports_ok_hidden(python: &Path, imports: &str) -> bool {
    Command::new(python)
        .args(["-c", imports])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn python_has_venv_hidden(python: &Path) -> bool {
    python_imports_ok_hidden(python, "import venv, ensurepip")
}

fn python_tools_ready_hidden(fallback: Option<&Path>) -> bool {
    if let Some(venv_dir) = onnxsim_venv_dir() {
        let venv_py = venv_dir.join("Scripts").join("python.exe");
        if venv_py.is_file() && python_imports_ok_hidden(&venv_py, "import onnx, onnxsim") {
            return true;
        }
    }
    fallback.is_some_and(|py| python_imports_ok_hidden(py, "import onnx, onnxsim"))
}

fn py_launcher_executable(version_flag: &str) -> Option<PathBuf> {
    let out = Command::new("py.exe")
        .args([version_flag, "-c", "import sys; print(sys.executable)"])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())?;
    let line = String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()?
        .trim()
        .to_owned();
    (!line.is_empty()).then(|| PathBuf::from(line))
}

fn collect_base_python_candidates(
    py_312: Option<PathBuf>,
    py_3: Option<PathBuf>,
    path_var: Option<&std::ffi::OsStr>,
    programs_dir: Option<&Path>,
    mut extra_version_dirs: Vec<PathBuf>,
) -> Vec<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    candidates.extend(py_312);
    candidates.extend(py_3);
    if let Some(path_var) = path_var {
        for dir in std::env::split_paths(path_var).filter(|d| !d.as_os_str().is_empty()) {
            for name in ["python.exe", "python3.exe"] {
                candidates.push(dir.join(name));
            }
        }
    }
    if let Some(programs) = programs_dir {
        candidates.push(programs.join("Python312").join("python.exe"));
        extra_version_dirs.sort_by(|a, b| b.cmp(a));
        for dir in extra_version_dirs {
            candidates.push(dir.join("python.exe"));
        }
    }
    candidates
}

fn select_python_candidate(
    candidates: impl IntoIterator<Item = PathBuf>,
    is_usable: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    let mut seen: Vec<String> = Vec::new();
    for cand in candidates {
        if windows_recipe::is_windows_apps_stub(&cand) {
            continue;
        }
        let norm = cand.to_string_lossy().to_ascii_lowercase();
        if seen.contains(&norm) {
            continue;
        }
        seen.push(norm);
        if is_usable(&cand) {
            return Some(cand);
        }
    }
    None
}

fn python3_path_with(
    venv_dir: Option<&Path>,
    is_usable: impl Fn(&Path) -> bool,
    find_base: impl FnOnce() -> Option<PathBuf>,
) -> Option<PathBuf> {
    if let Some(venv_py) = venv_dir.map(|dir| dir.join("Scripts").join("python.exe")) {
        if let Some(found) = select_python_candidate([venv_py], &is_usable) {
            return Some(found);
        }
    }
    find_base()
}

/// Base Python 3 interpreter lookup (spec §8.4): `py.exe -3.12`/`-3`,
/// `python.exe`/`python3.exe` on `PATH` (skipping `Microsoft\WindowsApps`
/// stubs), then `%LOCALAPPDATA%\Programs\Python\Python312\python.exe` and
/// sibling `Python3*` folders. Each candidate must import `venv` and `ensurepip`.
fn base_python3() -> Option<PathBuf> {
    let programs = local_app_data().map(|local| local.join("Programs").join("Python"));
    let extra_dirs: Vec<PathBuf> = programs
        .as_deref()
        .and_then(|dir| std::fs::read_dir(dir).ok())
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("Python3") && n != "Python312")
        })
        .collect();
    let candidates = collect_base_python_candidates(
        py_launcher_executable("-3.12"),
        py_launcher_executable("-3"),
        std::env::var_os("PATH").as_deref(),
        programs.as_deref(),
        extra_dirs,
    );
    select_python_candidate(candidates, |cand| {
        cand.is_file() && python_has_venv_hidden(cand)
    })
}

fn onnxruntime_bundle_ready() -> bool {
    onnxruntime_library_path().is_some_and(|lib| {
        lib.with_file_name(windows_recipe::WEBGPU_EP_LIB_NAME)
            .is_file()
    })
}

pub(crate) fn diagnose_system_deps() -> SystemDepsReport {
    let build = windows_build_number();
    let python = base_python3();
    SystemDepsReport {
        os_label: windows_recipe::os_label(build, std::env::consts::ARCH),
        vcam_required: false,
        recipe_available: windows_recipe::recipe_available(std::env::consts::ARCH),
        package_manager_ready: winget_available(),
        kernel_release: String::new(),
        gpu_vendor: detect_gpu_vendor(),
        onnxruntime_ready: onnxruntime_bundle_ready(),
        python_ready: python.is_some(),
        python_tools_ready: python_tools_ready_hidden(python.as_deref()),
        ..SystemDepsReport::empty(HostPlatform::Windows)
    }
}

pub(crate) fn run_system_deps_setup_streaming(
    password: Option<String>, // rayloc:ignore
    on_event: impl FnMut(SetupEvent),
) {
    drop(password);
    run_for_report(&diagnose_system_deps(), on_event);
}

fn run_for_report(report: &SystemDepsReport, mut on_event: impl FnMut(SetupEvent)) {
    if report.all_ready() {
        on_event(SetupEvent::Finished(SetupResult::AlreadyReady));
        return;
    }
    let Some(data_dir) = app_data_dir() else {
        on_event(SetupEvent::Finished(SetupResult::Failed {
            message: "LOCALAPPDATA is not set: cannot locate the ONNX Runtime install folder."
                .to_owned(),
        }));
        return;
    };
    let python = base_python3();
    let script = windows_recipe::install_script(report, &data_dir, python.as_deref());

    if !script.is_empty() {
        on_event(SetupEvent::Progress {
            fraction: 0.05,
            stage: "Starting installer…".to_owned(),
        });
        let mut last_fraction = 0.05f32;
        let mut tail: VecDeque<String> = VecDeque::with_capacity(FAILURE_TAIL_LINES);
        let mut cmd = Command::new("powershell.exe");
        cmd.args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            "-",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::piped());
        let run = stream_command(&mut cmd, Some(script), |_is_err, line| {
            if let Some((frac, stage)) = parse_windows_progress(&line) {
                if frac > last_fraction {
                    last_fraction = frac;
                    on_event(SetupEvent::Progress {
                        fraction: frac,
                        stage: stage.to_owned(),
                    });
                }
            }
            if tail.len() == FAILURE_TAIL_LINES {
                tail.pop_front();
            }
            tail.push_back(line.clone());
            on_event(SetupEvent::Log(line));
        });
        match run {
            Ok((status, _)) if status.success() => {}
            Ok((status, _)) => {
                on_event(SetupEvent::Finished(SetupResult::Failed {
                    message: format!(
                        "System setup failed ({status}):\n{}",
                        Vec::from(tail).join("\n")
                    ),
                }));
                return;
            }
            Err(message) => {
                on_event(SetupEvent::Finished(SetupResult::Failed { message }));
                return;
            }
        }
    }

    if !report.python_ready && !report.package_manager_ready {
        on_event(SetupEvent::Finished(SetupResult::Failed {
            message: "Python 3.12 is missing and winget is not available. Install Python 3.12 from https://www.python.org/downloads/windows/, click Re-check, then Install again.".to_owned(),
        }));
        return;
    }

    on_event(SetupEvent::Progress {
        fraction: 1.0,
        stage: "Done".to_owned(),
    });
    on_event(SetupEvent::Finished(SetupResult::Installed {
        message: "System dependencies installed successfully.".to_owned(),
    }));
}

pub(crate) fn run_system_deps_setup() -> SetupResult {
    let mut final_res = SetupResult::Failed {
        message: "Setup did not report a result.".to_owned(),
    };
    run_system_deps_setup_streaming(None, |ev| {
        if let SetupEvent::Finished(res) = ev {
            final_res = res;
        }
    });
    final_res
}

pub(crate) fn onnxruntime_library_path() -> Option<PathBuf> {
    let env = std::env::var_os("ORT_DYLIB_PATH").map(PathBuf::from);
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));
    windows_recipe::onnxruntime_library_path(
        env.as_deref(),
        ort_home().as_deref(),
        exe_dir.as_deref(),
        Path::is_file,
    )
}

pub(crate) fn python3_path() -> Option<PathBuf> {
    python3_path_with(
        onnxsim_venv_dir().as_deref(),
        |p| p.is_file() && python_has_venv_hidden(p),
        base_python3,
    )
}

pub(crate) fn prepare_runtime_library_dir(lib_path: &Path) {
    let Some(dir) = lib_path.parent().filter(|d| !d.as_os_str().is_empty()) else {
        return;
    };
    let store = PRELOADED_DLLS.get_or_init(|| Mutex::new(Vec::new()));
    let Ok(mut loaded) = store.lock() else {
        return;
    };
    for name in COMPANION_DLLS {
        let dll = dir.join(name);
        if !dll.is_file() {
            continue;
        }
        let abs_dll = std::path::absolute(&dll).unwrap_or(dll);
        if loaded.iter().any(|(p, _)| p == &abs_dll) {
            continue;
        }
        let wide: Vec<u16> = abs_dll
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: `wide` is NUL-terminated UTF-16 pointing to an existing
        // absolute DLL path; the returned `HMODULE` is retained for the process
        // lifetime so ORT resolves companion DLLs from `dir` instead of
        // `System32`.
        if let Ok(module) = unsafe {
            LoadLibraryExW(
                PCWSTR(wide.as_ptr()),
                None,
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
            )
        } {
            loaded.push((abs_dll, module.0 as usize));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn windows_onnxruntime_library_path_order() {
        let env_dll = PathBuf::from(r"C:\override\onnxruntime.dll");
        let ort_home = PathBuf::from(
            r"C:\Users\u\AppData\Local\greencam\GreenCam\data\runtime\onnxruntime-1.32.0",
        );
        let home_dll = ort_home.join("lib").join(windows_recipe::ORT_LIB_NAME);
        let exe_dir = PathBuf::from(r"C:\Program Files\GreenCam");
        let exe_dll = exe_dir.join(windows_recipe::ORT_LIB_NAME);

        let resolve = |present: &[&Path], env: Option<&Path>| {
            let set: HashSet<PathBuf> = present.iter().map(|p| p.to_path_buf()).collect();
            windows_recipe::onnxruntime_library_path(env, Some(&ort_home), Some(&exe_dir), |p| {
                set.contains(p)
            })
        };

        assert_eq!(
            resolve(&[&env_dll, &home_dll, &exe_dll], Some(&env_dll)),
            Some(env_dll.clone())
        );
        assert_eq!(
            resolve(&[&home_dll, &exe_dll], Some(&env_dll)),
            Some(home_dll.clone())
        );
        assert_eq!(resolve(&[&exe_dll], None), Some(exe_dll.clone()));
        assert_eq!(resolve(&[], Some(&env_dll)), None);
    }

    #[test]
    fn windows_python3_resolver_order_and_stub_rejection() {
        let stub_dir = PathBuf::from(r"C:\Users\u\AppData\Local\Microsoft\WindowsApps");
        let real_path_dir = PathBuf::from(r"C:\PythonPath");
        let programs = PathBuf::from(r"C:\Users\u\AppData\Local\Programs\Python");
        let path_var = std::env::join_paths([&stub_dir, &real_path_dir]).expect("join PATH");
        let candidates = collect_base_python_candidates(
            Some(PathBuf::from(r"C:\Py312\python.exe")),
            Some(PathBuf::from(r"C:\Py3\python.exe")),
            Some(&path_var),
            Some(&programs),
            vec![programs.join("Python311"), programs.join("Python313")],
        );

        let expected = vec![
            PathBuf::from(r"C:\Py312\python.exe"),
            PathBuf::from(r"C:\Py3\python.exe"),
            stub_dir.join("python.exe"),
            stub_dir.join("python3.exe"),
            real_path_dir.join("python.exe"),
            real_path_dir.join("python3.exe"),
            programs.join("Python312").join("python.exe"),
            programs.join("Python313").join("python.exe"),
            programs.join("Python311").join("python.exe"),
        ];
        assert_eq!(candidates, expected);

        let checked = RefCell::new(Vec::new());
        let picked = select_python_candidate(
            vec![
                stub_dir.join("python.exe"),
                PathBuf::from(r"C:/users/u/appdata/local/microsoft/windowsapps/python3.exe"),
                real_path_dir.join("python.exe"),
                PathBuf::from(r"c:\pythonpath\python.exe"),
                programs.join("Python312").join("python.exe"),
            ],
            |p| {
                checked.borrow_mut().push(p.to_path_buf());
                p == programs.join("Python312").join("python.exe")
            },
        );
        assert_eq!(picked, Some(programs.join("Python312").join("python.exe")));
        assert_eq!(
            *checked.borrow(),
            vec![
                real_path_dir.join("python.exe"),
                programs.join("Python312").join("python.exe"),
            ],
            "WindowsApps stubs must be rejected before probing and duplicates skipped"
        );
    }

    #[test]
    fn windows_python3_venv_verified_and_falls_back_when_broken() {
        let venv = Path::new(r"C:\Users\u\AppData\Local\greencam\GreenCam\cache\onnxsim-venv");
        let venv_py = venv.join("Scripts").join("python.exe");
        let base = PathBuf::from(r"C:\Users\u\AppData\Local\Programs\Python\Python312\python.exe");

        assert_eq!(
            python3_path_with(Some(venv), |p| p == venv_py, || panic!("venv hit")),
            Some(venv_py)
        );
        assert_eq!(
            python3_path_with(Some(venv), |_| false, || Some(base.clone())),
            Some(base.clone())
        );
        assert_eq!(
            python3_path_with(None, |_| true, || Some(base.clone())),
            Some(base)
        );
        assert_eq!(python3_path_with(None, |_| true, || None), None);
    }
}
