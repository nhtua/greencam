//! OS-blind system dependencies diagnosis and setup-helper contracts.
//!
//! Covers the system prerequisites GreenCam cannot embed in its own process:
//! 1. The Linux `v4l2loopback` virtual-camera kernel module + persistent config.
//! 2. The ONNX Runtime shared library loaded by `greencam-ai`
//!    (`libonnxruntime.so` on Linux, `libonnxruntime.dylib` on macOS).
//! 3. Python 3 with stdlib `venv`/`ensurepip` (for Model Manager ONNX scripts).
//! 4. User-space `onnx` and `onnxsim` packages in `~/.cache/greencam/onnxsim-venv`.
//!
//! Privileged OS package installs run strictly inside a user-initiated `pkexec`
//! or `sudo` call; user-space Python venv creation always runs unprivileged as
//! the current user. macOS never elevates (M8 spec §7.3): the recipe in
//! [`macos_recipe`] runs as the user. Everything here is OS-blind so its unit
//! tests run on every OS.

use std::fmt;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::thread;

use greencam_core::HostPlatform;

/// Detected Linux distribution family from `/etc/os-release`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DistroFamily {
    ArchManjaro,
    DebianUbuntu,
    FedoraRhel,
    Unknown,
}

impl fmt::Display for DistroFamily {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            Self::ArchManjaro => "Arch / Manjaro",
            Self::DebianUbuntu => "Debian / Ubuntu",
            Self::FedoraRhel => "Fedora / RHEL",
            Self::Unknown => "Unknown Linux",
        };
        f.write_str(name)
    }
}

/// Detected primary GPU vendor from PCI sysfs vendor IDs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GpuVendor {
    Amd,
    Nvidia,
    Intel,
    Unknown,
}

impl fmt::Display for GpuVendor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            Self::Amd => "AMD",
            Self::Nvidia => "NVIDIA",
            Self::Intel => "Intel",
            Self::Unknown => "Unknown",
        };
        f.write_str(name)
    }
}

/// Diagnostic snapshot used to decide which system dependencies need installing.
///
/// M8 (spec §7.3): the OS-aware fields (`platform` … `package_manager_ready`)
/// let `greencam-ui` render the Dependencies modal without reasoning about
/// Linux distributions or operating systems.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SystemDepsReport {
    /// OS this report describes (`host::current_platform()`).
    pub platform: HostPlatform,
    /// OS row text: `"Arch / Manjaro (manjaro)"` on Linux, `"macOS 15.2 (arm64)"` on macOS.
    pub os_label: String,
    /// `true` when the virtual camera (`v4l2loopback`) is part of this OS's
    /// dependency set: Linux yes, macOS no until M10. When `false`,
    /// [`Self::all_ready`] and [`Self::needs_elevation`] ignore `v4l2loopback_ready`.
    pub vcam_required: bool,
    /// An automated install recipe exists here (Arch/Manjaro; always on macOS,
    /// where the ONNX Runtime step needs only `curl`, `shasum`, `tar`).
    pub recipe_available: bool,
    /// The package manager the recipe needs is usable: `pkexec` or `sudo` on
    /// Linux, Homebrew on macOS.
    pub package_manager_ready: bool,
    /// Linux distribution family; `Unknown` off Linux.
    pub distro: DistroFamily,
    pub distro_id: String,
    pub kernel_release: String,
    pub gpu_vendor: GpuVendor,
    pub v4l2loopback_ready: bool,
    pub onnxruntime_ready: bool,
    pub python_ready: bool,
    pub python_tools_ready: bool,
    pub pkexec_available: bool,
    pub sudo_available: bool,
}

/// Package manager missing when Python 3 is not installed (M8 spec §7.3, Windows §8.3).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PackageManagerHint {
    /// macOS: Python 3 is missing and Homebrew is not installed.
    Homebrew,
    /// Windows: Python 3 is missing and `winget` is not available.
    Winget,
}

impl SystemDepsReport {
    /// A report with nothing detected: no recipe, nothing ready, Unknown
    /// distro. Platform backends start from it and fill what they diagnose.
    #[must_use]
    pub fn empty(platform: HostPlatform) -> Self {
        Self {
            platform,
            os_label: String::new(),
            vcam_required: false,
            recipe_available: false,
            package_manager_ready: false,
            distro: DistroFamily::Unknown,
            distro_id: String::new(),
            kernel_release: String::new(),
            gpu_vendor: GpuVendor::Unknown,
            v4l2loopback_ready: false,
            onnxruntime_ready: false,
            python_ready: false,
            python_tools_ready: false,
            pkexec_available: false,
            sudo_available: false,
        }
    }

    const fn vcam_ok(&self) -> bool {
        !self.vcam_required || self.v4l2loopback_ready
    }

    /// `true` when every diagnosed dependency is already present
    /// (`v4l2loopback_ready` counts only when `vcam_required`).
    #[must_use]
    pub const fn all_ready(&self) -> bool {
        self.vcam_ok() && self.onnxruntime_ready && self.python_ready && self.python_tools_ready
    }

    /// `true` when at least one privileged OS package or kernel-module step is
    /// needed. Always `false` on macOS and Windows: per-user installs run
    /// without elevation (spec §7.3, Windows §8.3).
    #[must_use]
    pub const fn needs_elevation(&self) -> bool {
        if matches!(self.platform, HostPlatform::MacOs | HostPlatform::Windows) {
            return false;
        }
        !self.vcam_ok() || !self.onnxruntime_ready || !self.python_ready
    }

    /// Returns the missing package manager hint when Python 3 cannot be
    /// installed automatically (macOS Homebrew, Windows `winget`).
    #[must_use]
    pub const fn missing_package_manager_hint(&self) -> Option<PackageManagerHint> {
        if self.python_ready || self.package_manager_ready {
            return None;
        }
        match self.platform {
            HostPlatform::MacOs => Some(PackageManagerHint::Homebrew),
            HostPlatform::Windows => Some(PackageManagerHint::Winget),
            HostPlatform::Linux | HostPlatform::Unknown => None,
        }
    }

    /// `true` when the modal must show the brew.sh install command: macOS,
    /// Python 3 missing, and no Homebrew to install it (spec §7.3). The
    /// recipe then skips the Python line.
    #[must_use]
    pub const fn homebrew_missing_for_python(&self) -> bool {
        matches!(
            self.missing_package_manager_hint(),
            Some(PackageManagerHint::Homebrew)
        )
    }

    /// `true` when the only missing items cannot be installed here: Python 3
    /// needs a missing package manager, and ONNX Runtime needs nothing.
    /// The modal keeps the package-manager hint and hides Install.
    #[must_use]
    pub const fn install_blocked(&self) -> bool {
        self.missing_package_manager_hint().is_some() && self.onnxruntime_ready
    }
}

/// Whether the Linux installer can act on `report` (spec §7.3
/// `recipe_available`). Mirrors the pre-M8 modal, which marked a report
/// unsupported when `needs_elevation() && distro ∈ {Debian/Ubuntu,
/// Fedora/RHEL, Unknown}`: Arch/Manjaro always has a recipe, and any distro
/// does when only the user-space venv step is missing.
#[must_use]
pub fn linux_recipe_available(report: &SystemDepsReport) -> bool {
    report.distro == DistroFamily::ArchManjaro || !report.needs_elevation()
}

/// Linux OS row text, as the Dependencies modal showed it before M8:
/// `"Arch / Manjaro (manjaro)"`, or just the family when the id is empty.
#[must_use]
pub fn linux_os_label(distro: DistroFamily, distro_id: &str) -> String {
    if distro_id.is_empty() {
        distro.to_string()
    } else {
        format!("{distro} ({distro_id})")
    }
}

/// Outcome returned after running the user-initiated setup helper.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SetupResult {
    /// Missing packages/config were installed successfully.
    Installed { message: String },
    /// Everything was already present; no privileged action was needed.
    AlreadyReady,
    /// User dismissed or failed the polkit password dialog.
    Cancelled,
    /// Detected OS/distro does not yet have a verified automated recipe.
    Unsupported { message: String },
    /// Installation exited with an error.
    Failed { message: String },
}

/// Live streaming events emitted during a user-initiated setup run.
#[derive(Clone, Debug, PartialEq)]
pub enum SetupEvent {
    /// One line of installer stdout/stderr.
    Log(String),
    /// Estimated completion fraction (`0.0..=1.0`) and short stage label.
    Progress { fraction: f32, stage: String },
    /// Terminal outcome of the setup run.
    Finished(SetupResult),
}

/// Maps a single `pacman` / shell output line to an approximate `(fraction, stage)` update.
#[must_use]
pub fn parse_pacman_progress(line: &str) -> Option<(f32, &'static str)> {
    let lower = line.to_ascii_lowercase();
    if lower.contains("synchronizing package databases") {
        Some((0.10, "Syncing package databases…"))
    } else if lower.contains("resolving dependencies") {
        Some((0.15, "Resolving dependencies…"))
    } else if lower.contains("looking for conflicting packages") {
        Some((0.20, "Checking packages…"))
    } else if lower.contains("retrieving packages") || lower.contains("downloading ") {
        Some((0.40, "Downloading packages…"))
    } else if lower.contains("checking keys") || lower.contains("checking keyring") {
        Some((0.58, "Checking package keys…"))
    } else if lower.contains("checking package integrity") {
        Some((0.66, "Verifying package integrity…"))
    } else if lower.contains("loading package files") {
        Some((0.72, "Loading packages…"))
    } else if lower.contains("checking for file conflicts") {
        Some((0.78, "Checking file conflicts…"))
    } else if lower.contains("checking available disk space") {
        Some((0.82, "Checking disk space…"))
    } else if lower.contains("installing ")
        || lower.contains("upgrading ")
        || lower.contains("reinstalling ")
    {
        Some((0.88, "Installing packages…"))
    } else if lower.contains("running post-transaction hooks") || lower.contains("dkms") {
        Some((0.94, "Running hooks & DKMS build…"))
    } else if lower.contains("modprobe") {
        Some((0.98, "Loading virtual camera module…"))
    } else {
        None
    }
}

/// Maps one macOS installer output line to an approximate `(fraction, stage)`:
/// the GreenCam ONNX Runtime step markers ([`macos_recipe`]) and Homebrew's
/// `==> Fetching`, `==> Downloading`, `==> Installing`, `==> Pouring`,
/// `==> Summary` headings (spec §7.3).
#[must_use]
pub fn parse_brew_progress(line: &str) -> Option<(f32, &'static str)> {
    let line = line.trim_start();
    if line.starts_with(macos_recipe::MARK_DOWNLOAD) {
        Some((0.10, "Downloading ONNX Runtime…"))
    } else if line.starts_with(macos_recipe::MARK_VERIFY) {
        Some((0.45, "Verifying ONNX Runtime…"))
    } else if line.starts_with(macos_recipe::MARK_EXTRACT) {
        Some((0.55, "Extracting ONNX Runtime…"))
    } else if line.starts_with(macos_recipe::MARK_DONE) {
        Some((0.65, "ONNX Runtime installed"))
    } else if line.starts_with("==> Fetching") {
        Some((0.70, "Fetching Homebrew packages…"))
    } else if line.starts_with("==> Downloading") {
        Some((0.75, "Downloading Homebrew packages…"))
    } else if line.starts_with("==> Installing") {
        Some((0.82, "Installing Homebrew packages…"))
    } else if line.starts_with("==> Pouring") {
        Some((0.88, "Pouring Homebrew packages…"))
    } else if line.starts_with("==> Summary") {
        Some((0.95, "Finishing Homebrew install…"))
    } else {
        None
    }
}

/// Maps one Windows installer output line to an approximate `(fraction, stage)`
/// using the `==> GreenCam:` markers emitted by [`windows_recipe`] (spec §8.3).
#[must_use]
pub fn parse_windows_progress(line: &str) -> Option<(f32, &'static str)> {
    let line = line.trim_start();
    if line.starts_with(windows_recipe::MARK_DOWNLOAD_ORT) {
        Some((0.10, "Downloading ONNX Runtime…"))
    } else if line.starts_with(windows_recipe::MARK_VERIFY_ORT) {
        Some((0.28, "Verifying ONNX Runtime…"))
    } else if line.starts_with(windows_recipe::MARK_DOWNLOAD_WEBGPU_EP) {
        Some((0.36, "Downloading WebGPU Plugin EP…"))
    } else if line.starts_with(windows_recipe::MARK_VERIFY_WEBGPU_EP) {
        Some((0.48, "Verifying WebGPU Plugin EP…"))
    } else if line.starts_with(windows_recipe::MARK_EXTRACT_ORT) {
        Some((0.55, "Extracting ONNX Runtime…"))
    } else if line.starts_with(windows_recipe::MARK_EXTRACT_WEBGPU_EP) {
        Some((0.62, "Extracting WebGPU Plugin EP…"))
    } else if line.starts_with(windows_recipe::MARK_DONE_ORT) {
        Some((0.70, "ONNX Runtime installed"))
    } else if line.starts_with(windows_recipe::MARK_INSTALL_PYTHON) {
        Some((0.78, "Installing Python 3.12…"))
    } else if line.starts_with(windows_recipe::MARK_DONE_PYTHON) {
        Some((0.92, "Python 3.12 installed"))
    } else if line.starts_with(windows_recipe::MARK_SKIP_PYTHON) {
        Some((0.92, "Skipped Python 3.12 (winget unavailable)"))
    } else {
        None
    }
}

const USER_VENV_PREVIEW: &str = "\
# User-space ONNX tools (runs without sudo)\n\
python3 -m venv --clear \"${XDG_CACHE_HOME:-$HOME/.cache}/greencam/onnxsim-venv\"\n\
\"${XDG_CACHE_HOME:-$HOME/.cache}/greencam/onnxsim-venv/bin/pip\" install --upgrade pip onnx onnxsim\n";

/// Returns the human-readable shell script preview if an automated recipe applies.
#[must_use]
pub fn preview_install_command(report: &SystemDepsReport) -> Option<String> {
    let base_dir = if matches!(report.platform, HostPlatform::Windows) {
        std::env::var_os("LOCALAPPDATA")
    } else {
        std::env::var_os("HOME")
    };
    preview_install_command_with_home(report, base_dir.as_deref())
}

fn preview_install_command_with_home(
    report: &SystemDepsReport,
    home: Option<&std::ffi::OsStr>,
) -> Option<String> {
    let mut preview = build_install_script_with_home(report, home).ok()?;
    if !report.python_tools_ready && !matches!(report.platform, HostPlatform::Windows) {
        if !preview.is_empty() && !preview.ends_with('\n') {
            preview.push('\n');
        }
        preview.push_str(USER_VENV_PREVIEW);
    }
    (!preview.is_empty()).then_some(preview)
}

impl SetupResult {
    /// Short human-readable summary suitable for UI toast/status display.
    #[must_use]
    pub fn summary(&self) -> String {
        match self {
            Self::Installed { message } => message.clone(),
            Self::AlreadyReady => "System dependencies are already installed.".to_owned(),
            Self::Cancelled => "System setup was cancelled.".to_owned(),
            Self::Unsupported { message } | Self::Failed { message } => message.clone(),
        }
    }
}

/// Parses `/etc/os-release` content into `(DistroFamily, primary_id)`.
#[must_use]
pub fn parse_os_release(content: &str) -> (DistroFamily, String) {
    let mut id = String::new();
    let mut id_like = String::new();

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if let Some(val) = line.strip_prefix("ID=") {
            id = unquote_os_release(val).to_ascii_lowercase();
        } else if let Some(val) = line.strip_prefix("ID_LIKE=") {
            id_like = unquote_os_release(val).to_ascii_lowercase();
        }
    }

    let matches_any = |needle_set: &[&str]| -> bool {
        needle_set.iter().any(|n| id == *n)
            || id_like
                .split_whitespace()
                .any(|tok| needle_set.contains(&tok))
    };

    let family = if matches_any(&["arch", "manjaro", "endeavouros", "cachyos", "garuda"]) {
        DistroFamily::ArchManjaro
    } else if matches_any(&["debian", "ubuntu", "linuxmint", "pop", "zorin"]) {
        DistroFamily::DebianUbuntu
    } else if matches_any(&["fedora", "rhel", "centos", "rocky", "almalinux"]) {
        DistroFamily::FedoraRhel
    } else {
        DistroFamily::Unknown
    };

    (family, id)
}

fn unquote_os_release(raw: &str) -> &str {
    raw.trim().trim_matches('"').trim_matches('\'')
}

/// Resolves the Arch / Manjaro kernel-headers package name from `uname -r`.
///
/// Examples:
/// - `"7.3.9-1-MANJARO"` → `"linux73-headers"`
/// - `"6.12.4-1-MANJARO"` → `"linux612-headers"`
/// - `"6.12.4-1-lts"` → `"linux-lts-headers"`
/// - `"6.12.4-arch1-1"` → `"linux-headers"`
#[must_use]
pub fn arch_kernel_headers_pkg(distro_id: &str, kernel_release: &str) -> String {
    let lower_rel = kernel_release.to_ascii_lowercase();
    if distro_id == "manjaro" || lower_rel.contains("manjaro") {
        let mut parts = kernel_release.split('.');
        if let (Some(major), Some(minor_raw)) = (parts.next(), parts.next()) {
            let minor: String = minor_raw.chars().take_while(char::is_ascii_digit).collect();
            if !major.is_empty() && major.chars().all(|c| c.is_ascii_digit()) && !minor.is_empty() {
                return format!("linux{major}{minor}-headers");
            }
        }
    }
    if lower_rel.contains("-lts") {
        "linux-lts-headers".to_owned()
    } else if lower_rel.contains("-zen") {
        "linux-zen-headers".to_owned()
    } else if lower_rel.contains("-hardened") {
        "linux-hardened-headers".to_owned()
    } else {
        "linux-headers".to_owned()
    }
}

/// Chooses the primary GPU vendor from PCI vendor ID strings (`"0x1002"`, `"0x10de"`, `"0x8086"`).
///
/// Prefers discrete-capable vendors (`AMD` / `NVIDIA`) over `Intel` when multiple GPUs exist.
#[must_use]
pub fn select_gpu_vendor(vendor_ids: &[&str]) -> GpuVendor {
    let mut saw_amd = false;
    let mut saw_intel = false;
    for raw in vendor_ids {
        match raw.trim().to_ascii_lowercase().as_str() {
            "0x10de" => return GpuVendor::Nvidia,
            "0x1002" => saw_amd = true,
            "0x8086" => saw_intel = true,
            _ => {}
        }
    }
    if saw_amd {
        GpuVendor::Amd
    } else if saw_intel {
        GpuVendor::Intel
    } else {
        GpuVendor::Unknown
    }
}

/// Selects the matching Arch `extra` `onnxruntime` package name for `gpu_vendor`.
#[must_use]
pub const fn arch_onnxruntime_pkg(gpu_vendor: GpuVendor) -> &'static str {
    match gpu_vendor {
        GpuVendor::Nvidia => "onnxruntime-opt-cuda",
        GpuVendor::Amd => "onnxruntime-opt-rocm",
        GpuVendor::Intel | GpuVendor::Unknown => "onnxruntime-cpu",
    }
}

/// Builds a strict, non-interactive **privileged** shell script for the detected distro.
///
/// Returns `Ok("")` when only user-space Python tools (`onnx`/`onnxsim` venv) are
/// missing, so callers skip `sudo`/`pkexec` completely. Only the verified
/// **Arch / Manjaro** recipe executes privileged commands; unverified distros
/// return `Err(SetupResult::Unsupported { .. })` with exact manual guidance.
pub fn build_install_script(report: &SystemDepsReport) -> Result<String, SetupResult> {
    let base_dir = if matches!(report.platform, HostPlatform::Windows) {
        std::env::var_os("LOCALAPPDATA")
    } else {
        std::env::var_os("HOME")
    };
    build_install_script_with_home(report, base_dir.as_deref())
}

fn build_install_script_with_home(
    report: &SystemDepsReport,
    home: Option<&std::ffi::OsStr>,
) -> Result<String, SetupResult> {
    if report.all_ready() {
        return Err(SetupResult::AlreadyReady);
    }
    // macOS/Windows before the elevation check: `needs_elevation()` is always
    // false there, yet the user-level recipe still has steps (spec §7.3, §8.3).
    if matches!(report.platform, HostPlatform::MacOs) {
        let home = home
            .filter(|h| !h.is_empty())
            .ok_or_else(|| SetupResult::Failed {
                message: "HOME is not set: cannot locate the ONNX Runtime install folder."
                    .to_owned(),
            })?;
        let ort_home = macos_recipe::ort_home(&macos_recipe::app_data_dir(Path::new(home)));
        let brew = macos_recipe::homebrew_path(macos_recipe::is_executable);
        return Ok(macos_recipe::install_script(
            report,
            &ort_home,
            brew.as_deref(),
        ));
    }
    if matches!(report.platform, HostPlatform::Windows) {
        let local_app_data = home
            .filter(|h| !h.is_empty())
            .ok_or_else(|| SetupResult::Failed {
                message: "LOCALAPPDATA is not set: cannot locate the ONNX Runtime install folder."
                    .to_owned(),
            })?;
        let app_data_dir = windows_recipe::app_data_dir(Path::new(local_app_data));
        return Ok(windows_recipe::install_script(report, &app_data_dir, None));
    }
    if !report.needs_elevation() {
        return Ok(String::new());
    }

    match report.distro {
        DistroFamily::ArchManjaro => {
            let mut pkgs: Vec<String> = Vec::new();
            if !report.v4l2loopback_ready {
                let headers = arch_kernel_headers_pkg(&report.distro_id, &report.kernel_release);
                debug_assert!(headers
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-'));
                pkgs.push(headers);
                pkgs.push("v4l2loopback-dkms".to_owned());
                pkgs.push("dkms".to_owned());
                pkgs.push("base-devel".to_owned());
            }
            if !report.onnxruntime_ready {
                pkgs.push(arch_onnxruntime_pkg(report.gpu_vendor).to_owned());
            }
            if !report.python_ready {
                pkgs.push("python".to_owned());
            }

            let mut script = String::new();
            if !pkgs.is_empty() {
                script.push_str("pacman -S --needed --noconfirm ");
                script.push_str(&pkgs.join(" "));
                script.push('\n');
            }
            if !report.v4l2loopback_ready {
                script.push_str("printf 'v4l2loopback\\n' > /etc/modules-load.d/v4l2loopback.conf\n");
                script.push_str(
                    "printf 'options v4l2loopback video_nr=10 exclusive_caps=1 card_label=\"VirtualCam\"\\n' > /etc/modprobe.d/v4l2loopback.conf\n",
                );
                script.push_str(
                    "modprobe v4l2loopback video_nr=10 exclusive_caps=1 card_label=\"VirtualCam\"\n",
                );
            }
            Ok(script)
        }
        DistroFamily::DebianUbuntu => Err(SetupResult::Unsupported {
            message: format!(
                "Detected {} (kernel {}): automated OS setup is verified on Arch/Manjaro only. Install v4l2loopback-dkms, libonnxruntime.so (>= 1.29, or set ORT_DYLIB_PATH), and python3 python3-venv manually.",
                report.distro, report.kernel_release
            ),
        }),
        DistroFamily::FedoraRhel => Err(SetupResult::Unsupported {
            message: format!(
                "Detected {} (kernel {}): automated OS setup is verified on Arch/Manjaro only. Enable RPM Fusion free for v4l2loopback (with Secure Boot MOK signing if enabled), provide libonnxruntime.so (>= 1.29) via ORT_DYLIB_PATH, and install python3 manually.",
                report.distro, report.kernel_release
            ),
        }),
        DistroFamily::Unknown => Err(SetupResult::Unsupported {
            message: format!(
                "Unsupported OS/distribution ('{}', kernel {}): install v4l2loopback, libonnxruntime.so (>= 1.29, or set ORT_DYLIB_PATH), and python3 (with venv/ensurepip) manually.",
                report.distro_id, report.kernel_release
            ),
        }),
    }
}

/// Spawns `cmd`, optionally writes `secret` + newline to its stdin (then
/// clears it), and streams every stdout/stderr line to `on_line(is_stderr,
/// line)`. Returns the exit status and the stderr lines.
#[cfg_attr(
    not(any(
        target_os = "linux",
        all(target_os = "macos", feature = "backend-macos"),
        all(target_os = "windows", feature = "backend-windows")
    )),
    allow(dead_code)
)]
pub(crate) fn stream_command(
    cmd: &mut Command,
    secret: Option<String>,
    mut on_line: impl FnMut(bool, String),
) -> Result<(ExitStatus, Vec<String>), String> {
    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("Failed to launch installer: {err}"))?;

    if let (Some(mut secret), Some(mut stdin)) = (secret, child.stdin.take()) {
        let write_res = stdin
            .write_all(secret.as_bytes())
            .and_then(|()| stdin.write_all(b"\n"))
            .and_then(|()| stdin.flush());
        secret.clear();
        drop(secret);
        drop(stdin);
        if let Err(err) = write_res {
            on_line(true, format!("stdin write warning: {err}"));
        }
    }

    let (tx, rx) = mpsc::channel::<(bool, String)>();
    let out_handle = child.stdout.take().map(|stdout| {
        let tx = tx.clone();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send((false, line)).is_err() {
                    break;
                }
            }
        })
    });
    let err_handle = child.stderr.take().map(|stderr| {
        let tx = tx.clone();
        thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                if tx.send((true, line)).is_err() {
                    break;
                }
            }
        })
    });
    drop(tx);

    let mut stderr_lines: Vec<String> = Vec::new();
    for (is_err, line) in rx {
        if is_err {
            stderr_lines.push(line.clone());
        }
        on_line(is_err, line);
    }

    if let Some(h) = out_handle {
        let _ = h.join();
    }
    if let Some(h) = err_handle {
        let _ = h.join();
    }

    let status = child
        .wait()
        .map_err(|err| format!("Failed while waiting for installer: {err}"))?;
    Ok((status, stderr_lines))
}

/// `true` when `path` is a file with an execute bit (any file off Unix).
/// Follows symlinks, so a venv `bin/python` left dangling by a Python
/// upgrade is not executable.
#[must_use]
pub(crate) fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

/// Model Manager Python lookup order (spec §7.4): the onnxsim venv
/// `bin/python` when `is_executable`, else the platform interpreter from
/// `platform` (called only when the venv misses).
#[must_use]
#[cfg_attr(
    not(any(
        target_os = "linux",
        all(target_os = "macos", feature = "backend-macos")
    )),
    allow(dead_code)
)]
pub(crate) fn python3_lookup(
    venv_dir: Option<&Path>,
    is_executable: impl Fn(&Path) -> bool,
    platform: impl FnOnce() -> Option<PathBuf>,
) -> Option<PathBuf> {
    venv_dir
        .map(|dir| dir.join("bin").join("python"))
        .filter(|p| is_executable(p))
        .or_else(platform)
}

/// First `<dir>/<name>` that `is_executable`, for each `dir` in the
/// `PATH`-style list `path_var` (spec §7.4, Linux row). Empty entries are
/// skipped (POSIX reads them as the working directory). Pure: no spawning.
#[must_use]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn find_on_path(
    name: &str,
    path_var: Option<&std::ffi::OsStr>,
    is_executable: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    std::env::split_paths(path_var?)
        .filter(|dir| !dir.as_os_str().is_empty())
        .map(|dir| dir.join(name))
        .find(|p| is_executable(p))
}

/// macOS Dependencies Installer recipe and lookups (M8 spec §7.1 "Install
/// decision", §7.3, §7.4). Pure and OS-blind so the tests run on every OS;
/// `crate::macos::setup_helper` drives it on macOS.
///
/// The ONNX Runtime constants are the single source for the app:
/// `scripts/bootstrap/MacOS.sh` must carry the same `ORT_VERSION`, `ORT_URL`,
/// and `ORT_SHA256` (`bootstrap_script_matches_ort_constants` checks it).
pub mod macos_recipe {
    use std::path::{Path, PathBuf};

    use super::SystemDepsReport;

    /// Microsoft ONNX Runtime release installed on macOS (spec §7.1).
    pub const ORT_VERSION: &str = "1.32.0";
    /// Release archive URL (`onnxruntime-osx-arm64-<ORT_VERSION>.tgz`).
    pub const ORT_URL: &str = "https://github.com/microsoft/onnxruntime/releases/download/v1.32.0/onnxruntime-osx-arm64-1.32.0.tgz";
    /// SHA-256 of [`ORT_URL`]; any mismatch fails the install.
    pub const ORT_SHA256: &str = "8ddca23f532b9d4fbb279ba9b08dab6c0ac94fdc9aec2eb44a1db7049216c043";
    /// Library file name inside `$ORT_HOME/lib`.
    pub const ORT_LIB_NAME: &str = "libonnxruntime.dylib";
    /// Homebrew `onnxruntime` libraries: lookup fallback only (spec §7.4).
    pub const HOMEBREW_ORT_LIBS: [&str; 2] = [
        "/opt/homebrew/opt/onnxruntime/lib/libonnxruntime.dylib",
        "/usr/local/opt/onnxruntime/lib/libonnxruntime.dylib",
    ];
    /// Homebrew executables, absolute: Finder launches have no Homebrew on `PATH`.
    pub const BREW_PATHS: [&str; 2] = ["/opt/homebrew/bin/brew", "/usr/local/bin/brew"];
    /// Homebrew `python3` (Apple silicon, then Intel prefix).
    pub const HOMEBREW_PYTHON_PATHS: [&str; 2] =
        ["/opt/homebrew/bin/python3", "/usr/local/bin/python3"];
    /// Command Line Tools `python3`; probe it only when `xcode-select -p`
    /// succeeds, otherwise running it opens the install dialog (spec §7.4).
    pub const SYSTEM_PYTHON: &str = "/usr/bin/python3";

    /// Progress markers the recipe prints; [`super::parse_brew_progress`] maps them.
    pub const MARK_DOWNLOAD: &str = "==> GreenCam: downloading ONNX Runtime";
    pub const MARK_VERIFY: &str = "==> GreenCam: verifying ONNX Runtime";
    pub const MARK_EXTRACT: &str = "==> GreenCam: extracting ONNX Runtime";
    pub const MARK_DONE: &str = "==> GreenCam: ONNX Runtime installed";

    /// The macOS `data_dir` that the `directories` crate derives from
    /// `greencam_core::APP_DIRS_ID`:
    /// `<home>/Library/Application Support/com.greencam.GreenCam`. Built here
    /// because `greencam-io` does not depend on `directories`.
    #[must_use]
    pub fn app_data_dir(home: &Path) -> PathBuf {
        let (qualifier, organization, application) = greencam_core::APP_DIRS_ID;
        home.join("Library")
            .join("Application Support")
            .join(format!("{qualifier}.{organization}.{application}"))
    }

    /// `ORT_HOME` = `<data_dir>/runtime/onnxruntime-<ORT_VERSION>`.
    #[must_use]
    pub fn ort_home(data_dir: &Path) -> PathBuf {
        data_dir
            .join("runtime")
            .join(format!("onnxruntime-{ORT_VERSION}"))
    }

    /// ONNX Runtime lookup order (spec §7.4, macOS row): `ORT_DYLIB_PATH` if
    /// it names a file, `$ORT_HOME/lib/libonnxruntime.dylib`, then the
    /// Homebrew prefixes. `is_file` is injected for tests.
    #[must_use]
    pub fn onnxruntime_library_path(
        env_dylib: Option<&Path>,
        ort_home: Option<&Path>,
        is_file: impl Fn(&Path) -> bool,
    ) -> Option<PathBuf> {
        if let Some(env) = env_dylib.filter(|p| !p.as_os_str().is_empty() && is_file(p)) {
            return Some(env.to_path_buf());
        }
        ort_home
            .map(|home| home.join("lib").join(ORT_LIB_NAME))
            .into_iter()
            .chain(HOMEBREW_ORT_LIBS.iter().map(PathBuf::from))
            .find(|p| is_file(p))
    }

    /// First Homebrew executable in [`BREW_PATHS`] that `exists`.
    #[must_use]
    pub fn homebrew_path(exists: impl Fn(&Path) -> bool) -> Option<PathBuf> {
        BREW_PATHS
            .iter()
            .map(Path::new)
            .find(|p| exists(p))
            .map(Path::to_path_buf)
    }

    pub(crate) use super::is_executable;

    /// macOS base interpreter order (spec §7.4): [`HOMEBREW_PYTHON_PATHS`]
    /// that are `usable`, then [`SYSTEM_PYTHON`] only when `clt_installed`
    /// (asked only after Homebrew misses; running the stub without the
    /// Command Line Tools opens the install dialog).
    #[must_use]
    pub fn base_python3(
        usable: impl Fn(&Path) -> bool,
        clt_installed: impl FnOnce() -> bool,
    ) -> Option<PathBuf> {
        HOMEBREW_PYTHON_PATHS
            .iter()
            .map(Path::new)
            .find(|p| usable(p))
            .or_else(|| {
                let system = Path::new(SYSTEM_PYTHON);
                (clt_installed() && usable(system)).then_some(system)
            })
            .map(Path::to_path_buf)
    }

    /// The ONNX Runtime archive ([`ORT_URL`]) is arm64-only, so the macOS
    /// recipe exists only when `uname -m` is `arm64`.
    #[must_use]
    pub fn recipe_available(arch: &str) -> bool {
        arch.trim() == "arm64"
    }

    /// OS row text: `"macOS 15.2 (arm64)"`; `"macOS"` when the version is unknown.
    #[must_use]
    pub fn os_label(product_version: &str, arch: &str) -> String {
        match (product_version.trim(), arch.trim()) {
            ("", _) => "macOS".to_owned(),
            (v, "") => format!("macOS {v}"),
            (v, a) => format!("macOS {v} ({a})"),
        }
    }

    /// Single-quotes `s` for `bash` (`'` becomes `'\''`).
    fn sh_quote(s: &str) -> String {
        format!("'{}'", s.replace('\'', r"'\''"))
    }

    /// The user-level install script for `report` (spec §7.1 steps, §7.3
    /// rows), run as `/bin/bash -euo pipefail -c <script>`. Empty when only
    /// the user-space venv is missing. The Python line needs `brew`; without
    /// it the line is skipped and the modal shows the brew.sh command. The
    /// ONNX Runtime step is emitted only when `report.recipe_available`
    /// (arm64; see [`recipe_available`]).
    #[must_use]
    pub fn install_script(
        report: &SystemDepsReport,
        ort_home: &Path,
        brew: Option<&Path>,
    ) -> String {
        let mut script = String::new();
        if !report.onnxruntime_ready && report.recipe_available {
            let home = sh_quote(&ort_home.to_string_lossy());
            let lines = [
                format!(
                    "# ONNX Runtime {ORT_VERSION}: Microsoft archive, SHA-256 checked (no Homebrew)"
                ),
                format!("ORT_HOME={home}"),
                format!("ORT_URL={}", sh_quote(ORT_URL)),
                format!("ORT_SHA256={}", sh_quote(ORT_SHA256)),
                format!("echo '{MARK_DOWNLOAD} {ORT_VERSION}'"),
                "ort_parent=\"$(/usr/bin/dirname \"$ORT_HOME\")\"".to_owned(),
                "mkdir -p \"$ort_parent\"".to_owned(),
                format!(
                    "ort_tmp=\"$(/usr/bin/mktemp \"$ort_parent/onnxruntime-{ORT_VERSION}.tgz.XXXXXX\")\""
                ),
                "trap 'rm -f \"${ort_tmp:-}\"; rm -rf \"$ORT_HOME.partial\"' EXIT".to_owned(),
                "/usr/bin/curl -q -fL --retry 2 -sS -o \"$ort_tmp\" \"$ORT_URL\"".to_owned(),
                format!("echo '{MARK_VERIFY} SHA-256'"),
                "got_sha=\"$(/usr/bin/shasum -a 256 \"$ort_tmp\" | cut -d' ' -f1)\"".to_owned(),
                "if [ \"$got_sha\" != \"$ORT_SHA256\" ]; then echo \"SHA-256 mismatch for $ORT_URL: expected $ORT_SHA256, got $got_sha\" >&2; exit 1; fi".to_owned(),
                format!("echo '{MARK_EXTRACT}'"),
                "rm -rf \"$ORT_HOME.partial\"".to_owned(),
                "mkdir \"$ORT_HOME.partial\"".to_owned(),
                "/usr/bin/tar -xzf \"$ort_tmp\" -C \"$ORT_HOME.partial\" --strip-components 1"
                    .to_owned(),
                "rm -f \"$ort_tmp\"".to_owned(),
                "rm -rf \"$ORT_HOME\"".to_owned(),
                "mv \"$ORT_HOME.partial\" \"$ORT_HOME\"".to_owned(),
                format!("test -f \"$ORT_HOME/lib/{ORT_LIB_NAME}\""),
                format!("echo '{MARK_DONE}: '\"$ORT_HOME\""),
            ];
            for line in lines {
                script.push_str(&line);
                script.push('\n');
            }
        }
        if !report.python_ready {
            if let Some(brew) = brew {
                script.push_str(&sh_quote(&brew.to_string_lossy()));
                script.push_str(" install python\n");
            }
        }
        script
    }
}

/// Windows Dependencies Installer recipe and lookups (M8/M9 spec §8.1–§8.4).
/// Pure and OS-blind so unit tests run on every OS;
/// `crate::windows::setup_helper` drives it on Windows.
///
/// The ONNX Runtime and WebGPU Plugin EP constants are the single source for
/// the app: `scripts/bootstrap/Windows.ps1` must carry the same values
/// (`bootstrap_script_matches_windows_ort_constants` checks it).
pub mod windows_recipe {
    use std::path::{Path, PathBuf};

    use super::SystemDepsReport;

    /// Microsoft ONNX Runtime release installed on Windows x64 (spec §8.1).
    pub const ORT_VERSION: &str = "1.32.0";
    /// Release archive URL (`onnxruntime-win-x64-<ORT_VERSION>.zip`).
    pub const ORT_URL: &str = "https://github.com/microsoft/onnxruntime/releases/download/v1.32.0/onnxruntime-win-x64-1.32.0.zip";
    /// SHA-256 of [`ORT_URL`]; any mismatch fails the install.
    pub const ORT_SHA256: &str = "aaa1d04fcf86bd31e84b90bc0cbde80e632bd0720dcc5d8ba05c4fe45c09d127";
    /// Core runtime DLL inside `%ORT_HOME%\lib`.
    pub const ORT_LIB_NAME: &str = "onnxruntime.dll";

    /// Microsoft WebGPU Plugin EP NuGet version (spec §8.1).
    pub const WEBGPU_EP_VERSION: &str = "0.6.0";
    /// NuGet `.nupkg` URL for `Microsoft.ML.OnnxRuntime.EP.WebGpu`.
    pub const WEBGPU_EP_URL: &str = "https://api.nuget.org/v3-flatcontainer/microsoft.ml.onnxruntime.ep.webgpu/0.6.0/microsoft.ml.onnxruntime.ep.webgpu.0.6.0.nupkg";
    /// SHA-256 of [`WEBGPU_EP_URL`]; any mismatch fails the install.
    pub const WEBGPU_EP_SHA256: &str =
        "ec1123d85edff3dd4aa6ed40adcf55df6d69c60319f4430732d930e3db5f83e7";
    /// WebGPU Plugin EP DLL inside `%ORT_HOME%\lib`.
    pub const WEBGPU_EP_LIB_NAME: &str = "onnxruntime_providers_webgpu.dll";

    /// Progress markers printed by [`install_script`];
    /// [`super::parse_windows_progress`] maps them.
    pub const MARK_DOWNLOAD_ORT: &str = "==> GreenCam: downloading ONNX Runtime";
    pub const MARK_VERIFY_ORT: &str = "==> GreenCam: verifying ONNX Runtime";
    pub const MARK_DOWNLOAD_WEBGPU_EP: &str = "==> GreenCam: downloading WebGPU Plugin EP";
    pub const MARK_VERIFY_WEBGPU_EP: &str = "==> GreenCam: verifying WebGPU Plugin EP";
    pub const MARK_EXTRACT_ORT: &str = "==> GreenCam: extracting ONNX Runtime";
    pub const MARK_EXTRACT_WEBGPU_EP: &str = "==> GreenCam: extracting WebGPU Plugin EP";
    pub const MARK_DONE_ORT: &str = "==> GreenCam: ONNX Runtime installed";
    pub const MARK_INSTALL_PYTHON: &str = "==> GreenCam: installing Python 3.12";
    pub const MARK_DONE_PYTHON: &str = "==> GreenCam: Python 3.12 installed";
    pub const MARK_SKIP_PYTHON: &str = "==> GreenCam: Python 3.12 skipped";

    /// Windows `data_local_dir` matching `greencam_core::APP_DIRS_ID`:
    /// `<LOCALAPPDATA>\greencam\GreenCam\data` (D7).
    #[must_use]
    pub fn app_data_dir(local_app_data: &Path) -> PathBuf {
        let (_qualifier, organization, application) = greencam_core::APP_DIRS_ID;
        local_app_data
            .join(organization)
            .join(application)
            .join("data")
    }

    /// `%ORT_HOME%` = `<data_local_dir>\runtime\onnxruntime-<ORT_VERSION>`.
    #[must_use]
    pub fn ort_home(data_dir: &Path) -> PathBuf {
        data_dir
            .join("runtime")
            .join(format!("onnxruntime-{ORT_VERSION}"))
    }

    /// `%LOCALAPPDATA%\greencam\GreenCam\cache\onnxsim-venv` derived from
    /// `data_dir` when its parent exists.
    #[must_use]
    pub fn onnxsim_venv_dir(data_dir: &Path) -> PathBuf {
        data_dir
            .parent()
            .unwrap_or(data_dir)
            .join("cache")
            .join("onnxsim-venv")
    }

    /// ONNX Runtime lookup order (spec §8.4, Windows row): `ORT_DYLIB_PATH`
    /// if a file, `%ORT_HOME%\lib\onnxruntime.dll`, then `<exe_dir>\onnxruntime.dll`.
    #[must_use]
    pub fn onnxruntime_library_path(
        env_dylib: Option<&Path>,
        ort_home: Option<&Path>,
        exe_dir: Option<&Path>,
        is_file: impl Fn(&Path) -> bool,
    ) -> Option<PathBuf> {
        if let Some(env) = env_dylib.filter(|p| !p.as_os_str().is_empty() && is_file(p)) {
            return Some(env.to_path_buf());
        }
        ort_home
            .map(|home| home.join("lib").join(ORT_LIB_NAME))
            .into_iter()
            .chain(exe_dir.map(|dir| dir.join(ORT_LIB_NAME)))
            .find(|p| is_file(p))
    }

    /// `true` when `path` points to a Microsoft Store alias stub under
    /// `\Microsoft\WindowsApps\` (case-insensitive).
    #[must_use]
    pub fn is_windows_apps_stub(path: &Path) -> bool {
        let lower = path.to_string_lossy().to_ascii_lowercase();
        lower.contains(r"\microsoft\windowsapps\") || lower.contains("/microsoft/windowsapps/")
    }

    /// The Windows ORT + WebGPU Plugin EP bundle is x86_64-only.
    #[must_use]
    pub fn recipe_available(arch: &str) -> bool {
        matches!(arch.trim(), "x86_64" | "AMD64" | "amd64")
    }

    /// OS row text: `"Windows 11 (26300, x86_64)"` (build >= 22000 is Windows 11).
    #[must_use]
    pub fn os_label(build_number: u32, arch: &str) -> String {
        let product = if build_number >= 22000 {
            "Windows 11"
        } else {
            "Windows 10"
        };
        match (build_number, arch.trim()) {
            (0, "") => product.to_owned(),
            (0, a) => format!("{product} ({a})"),
            (b, "") => format!("{product} ({b})"),
            (b, a) => format!("{product} ({b}, {a})"),
        }
    }

    /// Single-quotes `s` for PowerShell (`'` becomes `''`).
    fn ps_quote(s: &str) -> String {
        format!("'{}'", s.replace('\'', "''"))
    }

    /// Emits a PowerShell 5.1+ user-level install script for `report`
    /// (spec §8.1–§8.3). Never requires Administrator.
    #[must_use]
    pub fn install_script(
        report: &SystemDepsReport,
        app_data_dir: &Path,
        python_path: Option<&Path>,
    ) -> String {
        let need_ort = !report.onnxruntime_ready && report.recipe_available;
        let need_python = !report.python_ready;
        let need_venv = !report.python_tools_ready
            && (report.python_ready || report.package_manager_ready || python_path.is_some());
        if !need_ort && !need_python && !need_venv {
            return String::new();
        }

        let mut s = String::new();
        s.push_str("$ErrorActionPreference = 'Stop'\n");
        s.push_str("[Console]::OutputEncoding = [System.Text.Encoding]::UTF8\n");
        s.push_str("$ProgressPreference = 'SilentlyContinue'\n");
        s.push_str("trap { [Console]::Error.WriteLine($_.Exception.Message); exit 1 }\n");

        if need_ort {
            let ort_home_path = ort_home(app_data_dir);
            let ort_parent_path = ort_home_path.parent().unwrap_or(app_data_dir);
            s.push_str(&format!(
                "$ortHome = {}\n",
                ps_quote(&ort_home_path.to_string_lossy())
            ));
            s.push_str(&format!(
                "$ortParent = {}\n",
                ps_quote(&ort_parent_path.to_string_lossy())
            ));
            s.push_str(&format!("$ortUrl = {}\n", ps_quote(ORT_URL)));
            s.push_str(&format!("$ortSha = {}\n", ps_quote(ORT_SHA256)));
            s.push_str(&format!("$epUrl = {}\n", ps_quote(WEBGPU_EP_URL)));
            s.push_str(&format!("$epSha = {}\n", ps_quote(WEBGPU_EP_SHA256)));
            s.push_str(&format!(
                "$ortLib = Join-Path $ortHome 'lib\\{ORT_LIB_NAME}'\n"
            ));
            s.push_str(&format!(
                "$epLib = Join-Path $ortHome 'lib\\{WEBGPU_EP_LIB_NAME}'\n"
            ));
            s.push_str("if (-not ((Test-Path -LiteralPath $ortLib -PathType Leaf) -and (Test-Path -LiteralPath $epLib -PathType Leaf))) {\n");
            s.push_str("  if (-not (Test-Path -LiteralPath $ortParent -PathType Container)) { New-Item -ItemType Directory -Path $ortParent -Force | Out-Null }\n");
            s.push_str("  $runId = [System.Guid]::NewGuid().ToString('N').Substring(0, 8)\n");
            s.push_str(&format!(
                "  $ortTmp = Join-Path $ortParent \"onnxruntime-win-x64-{ORT_VERSION}-$runId.zip\"\n"
            ));
            s.push_str(&format!(
                "  $epTmp = Join-Path $ortParent \"onnxruntime-ep-webgpu-{WEBGPU_EP_VERSION}-$runId.nupkg\"\n"
            ));
            s.push_str("  $ortExt = Join-Path $ortParent \"ort-extract-$runId\"\n");
            s.push_str("  $epExt = Join-Path $ortParent \"ep-extract-$runId\"\n");
            s.push_str("  $partial = \"$ortHome.partial\"\n");
            s.push_str("  try {\n");
            s.push_str("    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12\n");
            s.push_str(&format!(
                "    Write-Host '{MARK_DOWNLOAD_ORT} {ORT_VERSION}'\n"
            ));
            s.push_str("    Invoke-WebRequest -UseBasicParsing -Uri $ortUrl -OutFile $ortTmp\n");
            s.push_str(&format!("    Write-Host '{MARK_VERIFY_ORT} SHA-256'\n"));
            s.push_str("    $got = (Get-FileHash -LiteralPath $ortTmp -Algorithm SHA256).Hash.ToLowerInvariant()\n");
            s.push_str(
                "    if ($got -ne $ortSha) { throw \"SHA-256 mismatch for $ortUrl (got $got)\" }\n",
            );
            s.push_str(&format!(
                "    Write-Host '{MARK_DOWNLOAD_WEBGPU_EP} {WEBGPU_EP_VERSION}'\n"
            ));
            s.push_str("    Invoke-WebRequest -UseBasicParsing -Uri $epUrl -OutFile $epTmp\n");
            s.push_str(&format!(
                "    Write-Host '{MARK_VERIFY_WEBGPU_EP} SHA-256'\n"
            ));
            s.push_str("    $got = (Get-FileHash -LiteralPath $epTmp -Algorithm SHA256).Hash.ToLowerInvariant()\n");
            s.push_str(
                "    if ($got -ne $epSha) { throw \"SHA-256 mismatch for $epUrl (got $got)\" }\n",
            );
            s.push_str("    Add-Type -AssemblyName System.IO.Compression.FileSystem\n");
            s.push_str("    if (Test-Path -LiteralPath $partial) { Remove-Item -LiteralPath $partial -Recurse -Force }\n");
            s.push_str("    New-Item -ItemType Directory -Path $partial -Force | Out-Null\n");
            s.push_str(&format!("    Write-Host '{MARK_EXTRACT_ORT}'\n"));
            s.push_str(
                "    [System.IO.Compression.ZipFile]::ExtractToDirectory($ortTmp, $ortExt)\n",
            );
            s.push_str(&format!(
                "    $ortRoot = Join-Path $ortExt 'onnxruntime-win-x64-{ORT_VERSION}'\n"
            ));
            s.push_str("    if (-not (Test-Path -LiteralPath $ortRoot -PathType Container)) { $ortRoot = (Get-ChildItem -LiteralPath $ortExt -Directory | Select-Object -First 1).FullName }\n");
            s.push_str("    Get-ChildItem -LiteralPath $ortRoot | ForEach-Object { Copy-Item -LiteralPath $_.FullName -Destination $partial -Recurse -Force }\n");
            s.push_str(&format!("    Write-Host '{MARK_EXTRACT_WEBGPU_EP}'\n"));
            s.push_str("    [System.IO.Compression.ZipFile]::ExtractToDirectory($epTmp, $epExt)\n");
            s.push_str("    $epNative = Join-Path $epExt 'runtimes\\win-x64\\native'\n");
            s.push_str("    $partialLib = Join-Path $partial 'lib'\n");
            s.push_str("    if (-not (Test-Path -LiteralPath $partialLib -PathType Container)) { New-Item -ItemType Directory -Path $partialLib -Force | Out-Null }\n");
            s.push_str("    Get-ChildItem -LiteralPath $epNative | ForEach-Object { Copy-Item -LiteralPath $_.FullName -Destination $partialLib -Recurse -Force }\n");
            s.push_str("    if (-not ((Test-Path -LiteralPath (Join-Path $partialLib 'onnxruntime.dll') -PathType Leaf) -and (Test-Path -LiteralPath (Join-Path $partialLib 'onnxruntime_providers_webgpu.dll') -PathType Leaf))) { throw 'Staged ONNX Runtime directory missing required DLLs.' }\n");
            s.push_str("    if (Test-Path -LiteralPath $ortHome) { Remove-Item -LiteralPath $ortHome -Recurse -Force }\n");
            s.push_str("    Move-Item -LiteralPath $partial -Destination $ortHome\n");
            s.push_str(&format!("    Write-Host \"{MARK_DONE_ORT}: $ortHome\"\n"));
            s.push_str("  } finally {\n");
            s.push_str("    foreach ($t in @($ortTmp, $epTmp, $ortExt, $epExt, $partial)) { if (Test-Path -LiteralPath $t) { Remove-Item -LiteralPath $t -Recurse -Force -ErrorAction SilentlyContinue } }\n");
            s.push_str("  }\n");
            s.push_str("}\n");
        }

        if need_python {
            if report.package_manager_ready {
                s.push_str(&format!("Write-Host '{MARK_INSTALL_PYTHON}'\n"));
                s.push_str("$prevPref = $ErrorActionPreference\n");
                s.push_str("try {\n");
                s.push_str("  $ErrorActionPreference = 'Continue'\n");
                s.push_str("  & winget install --id Python.Python.3.12 -e --scope user --silent --accept-package-agreements --accept-source-agreements\n");
                s.push_str("  if ($LASTEXITCODE -ne 0) { throw \"winget failed to install Python 3.12 (exit code $LASTEXITCODE).\" }\n");
                s.push_str("} finally { $ErrorActionPreference = $prevPref }\n");
                s.push_str(&format!("Write-Host '{MARK_DONE_PYTHON}'\n"));
            } else {
                s.push_str(&format!("Write-Host '{MARK_SKIP_PYTHON}'\n"));
            }
        }

        if need_venv {
            let venv_dir = onnxsim_venv_dir(app_data_dir);
            let venv_parent = venv_dir.parent().unwrap_or(app_data_dir);
            s.push_str(&format!(
                "$venvDir = {}\n",
                ps_quote(&venv_dir.to_string_lossy())
            ));
            s.push_str(&format!(
                "$venvParent = {}\n",
                ps_quote(&venv_parent.to_string_lossy())
            ));
            if let Some(py) = python_path {
                s.push_str(&format!("$pyExe = {}\n", ps_quote(&py.to_string_lossy())));
            } else {
                s.push_str("$pyExe = $null\n");
                s.push_str("$pyLauncher = Get-Command -Name 'py.exe' -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1\n");
                s.push_str("if ($null -ne $pyLauncher) { $prevPref = $ErrorActionPreference; try { $ErrorActionPreference = 'Continue'; $out = & $pyLauncher.Source -3.12 -c \"import sys; print(sys.executable)\" 2>$null; if ($LASTEXITCODE -eq 0 -and -not [string]::IsNullOrWhiteSpace($out)) { $pyExe = ($out | Select-Object -First 1).Trim() } } finally { $ErrorActionPreference = $prevPref } }\n");
                s.push_str("if ($null -eq $pyExe -and -not [string]::IsNullOrWhiteSpace($env:LOCALAPPDATA)) { $c = Join-Path $env:LOCALAPPDATA 'Programs\\Python\\Python312\\python.exe'; if (Test-Path -LiteralPath $c -PathType Leaf) { $pyExe = $c } }\n");
                s.push_str("if ($null -eq $pyExe) { foreach ($n in @('python.exe','python3.exe')) { foreach ($cmd in @(Get-Command -Name $n -CommandType Application -All -ErrorAction SilentlyContinue)) { if ($cmd.Source -and $cmd.Source -notlike '*\\Microsoft\\WindowsApps\\*') { $pyExe = $cmd.Source; break } } if ($null -ne $pyExe) { break } } }\n");
                s.push_str("if ($null -eq $pyExe) { throw 'Python 3.12 executable was not found after install.' }\n");
            }
            s.push_str("if (-not (Test-Path -LiteralPath $venvParent -PathType Container)) { New-Item -ItemType Directory -Path $venvParent -Force | Out-Null }\n");
            s.push_str("$venvPy = Join-Path $venvDir 'Scripts\\python.exe'\n");
            s.push_str("$prevPref = $ErrorActionPreference\n");
            s.push_str("try {\n");
            s.push_str("  $ErrorActionPreference = 'Continue'\n");
            s.push_str("  & $pyExe -m venv --clear $venvDir\n");
            s.push_str("  if ($LASTEXITCODE -ne 0) { throw \"Failed to create onnxsim-venv (exit code $LASTEXITCODE).\" }\n");
            s.push_str("  & $venvPy -m pip install --upgrade pip onnx onnxsim\n");
            s.push_str("  if ($LASTEXITCODE -ne 0) { throw \"Failed to install onnx and onnxsim (exit code $LASTEXITCODE).\" }\n");
            s.push_str("} finally { $ErrorActionPreference = $prevPref }\n");
        }

        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_os_release_for_supported_and_unknown_distros() {
        let manjaro = "NAME=\"Manjaro Linux\"\nID=manjaro\nID_LIKE=arch\n";
        assert_eq!(
            parse_os_release(manjaro),
            (DistroFamily::ArchManjaro, "manjaro".to_owned())
        );

        let ubuntu = "ID=ubuntu\nID_LIKE=debian\n";
        assert_eq!(
            parse_os_release(ubuntu),
            (DistroFamily::DebianUbuntu, "ubuntu".to_owned())
        );

        let fedora = "ID=\"fedora\"\n";
        assert_eq!(
            parse_os_release(fedora),
            (DistroFamily::FedoraRhel, "fedora".to_owned())
        );

        let other = "ID=nixos\n";
        assert_eq!(
            parse_os_release(other),
            (DistroFamily::Unknown, "nixos".to_owned())
        );
    }

    #[test]
    fn maps_kernel_headers_and_gpu_onnxruntime_packages() {
        assert_eq!(
            arch_kernel_headers_pkg("manjaro", "7.3.9-1-MANJARO"),
            "linux73-headers"
        );
        assert_eq!(
            arch_kernel_headers_pkg("manjaro", "6.12.14-1-MANJARO"),
            "linux612-headers"
        );
        assert_eq!(
            arch_kernel_headers_pkg("arch", "6.12.1-arch1-1"),
            "linux-headers"
        );
        assert_eq!(
            arch_kernel_headers_pkg("arch", "6.6.70-1-lts"),
            "linux-lts-headers"
        );
        assert_eq!(select_gpu_vendor(&["0x8086", "0x1002"]), GpuVendor::Amd);
        assert_eq!(select_gpu_vendor(&["0x1002", "0x10de"]), GpuVendor::Nvidia);
        assert_eq!(select_gpu_vendor(&["0x8086"]), GpuVendor::Intel);
        assert_eq!(select_gpu_vendor(&[]), GpuVendor::Unknown);
        assert_eq!(arch_onnxruntime_pkg(GpuVendor::Amd), "onnxruntime-opt-rocm");
        assert_eq!(
            arch_onnxruntime_pkg(GpuVendor::Nvidia),
            "onnxruntime-opt-cuda"
        );
        assert_eq!(arch_onnxruntime_pkg(GpuVendor::Intel), "onnxruntime-cpu");
    }

    #[test]
    fn builds_minimal_arch_script_and_rejects_unverified_distros() {
        let all_missing = SystemDepsReport {
            platform: HostPlatform::Linux,
            os_label: "Arch / Manjaro (manjaro)".to_owned(),
            vcam_required: true,
            recipe_available: true,
            package_manager_ready: true,
            distro: DistroFamily::ArchManjaro,
            distro_id: "manjaro".to_owned(),
            kernel_release: "7.3.9-1-MANJARO".to_owned(),
            gpu_vendor: GpuVendor::Amd,
            v4l2loopback_ready: false,
            onnxruntime_ready: false,
            python_ready: false,
            python_tools_ready: false,
            pkexec_available: true,
            sudo_available: true,
        };
        let script = build_install_script(&all_missing).expect("arch script");
        assert!(script.contains("pacman -S --needed --noconfirm linux73-headers v4l2loopback-dkms dkms base-devel onnxruntime-opt-rocm python"));
        assert!(script.contains("/etc/modules-load.d/v4l2loopback.conf"));
        assert!(script.contains("modprobe v4l2loopback video_nr=10 exclusive_caps=1"));

        let ort_only = SystemDepsReport {
            v4l2loopback_ready: true,
            python_ready: true,
            python_tools_ready: true,
            ..all_missing.clone()
        };
        let script = build_install_script(&ort_only).expect("ort-only script");
        assert_eq!(
            script,
            "pacman -S --needed --noconfirm onnxruntime-opt-rocm\n"
        );
        assert!(!script.contains("modprobe"));

        let python_tools_only = SystemDepsReport {
            v4l2loopback_ready: true,
            onnxruntime_ready: true,
            python_ready: true,
            python_tools_ready: false,
            ..all_missing.clone()
        };
        assert!(!python_tools_only.needs_elevation());
        assert_eq!(build_install_script(&python_tools_only), Ok(String::new()));
        let preview = preview_install_command(&python_tools_only).expect("venv preview");
        assert!(preview.contains("onnxsim-venv"));
        assert!(!preview.contains("pacman"));

        let ready = SystemDepsReport {
            v4l2loopback_ready: true,
            onnxruntime_ready: true,
            python_ready: true,
            python_tools_ready: true,
            ..all_missing.clone()
        };
        assert_eq!(build_install_script(&ready), Err(SetupResult::AlreadyReady));
        assert_eq!(preview_install_command(&ready), None);

        let fedora = SystemDepsReport {
            distro: DistroFamily::FedoraRhel,
            distro_id: "fedora".to_owned(),
            ..all_missing
        };
        assert!(matches!(
            build_install_script(&fedora),
            Err(SetupResult::Unsupported { .. })
        ));
        let fedora_tools_only = SystemDepsReport {
            v4l2loopback_ready: true,
            onnxruntime_ready: true,
            python_ready: true,
            python_tools_ready: false,
            ..fedora
        };
        assert_eq!(build_install_script(&fedora_tools_only), Ok(String::new()));
    }

    fn linux_report() -> SystemDepsReport {
        SystemDepsReport {
            vcam_required: true,
            v4l2loopback_ready: true,
            onnxruntime_ready: true,
            python_ready: true,
            python_tools_ready: true,
            ..SystemDepsReport::empty(HostPlatform::Linux)
        }
    }

    #[test]
    fn report_flags_count_vcam_only_when_required() {
        let ready = linux_report();
        assert!(ready.all_ready());
        assert!(!ready.needs_elevation());

        let no_vcam = SystemDepsReport {
            v4l2loopback_ready: false,
            ..linux_report()
        };
        assert!(!no_vcam.all_ready());
        assert!(no_vcam.needs_elevation());

        let vcam_not_required = SystemDepsReport {
            vcam_required: false,
            ..no_vcam
        };
        assert!(vcam_not_required.all_ready());
        assert!(!vcam_not_required.needs_elevation());
    }

    #[test]
    fn report_never_needs_elevation_on_macos() {
        let mac_missing_ort = SystemDepsReport {
            onnxruntime_ready: false,
            python_ready: false,
            ..linux_report()
        };
        assert!(mac_missing_ort.needs_elevation());
        let mac = SystemDepsReport {
            platform: HostPlatform::MacOs,
            vcam_required: false,
            ..mac_missing_ort
        };
        assert!(!mac.needs_elevation());
        assert!(!mac.all_ready());
    }

    #[test]
    fn empty_report_has_nothing_ready_and_no_recipe() {
        let report = SystemDepsReport::empty(HostPlatform::MacOs);
        assert_eq!(report.platform, HostPlatform::MacOs);
        assert!(!report.recipe_available);
        assert!(!report.package_manager_ready);
        assert!(!report.vcam_required);
        assert!(!report.all_ready());
        assert_eq!(report.distro, DistroFamily::Unknown);
    }

    #[test]
    fn linux_recipe_available_matches_pre_m8_modal_rule() {
        let fedora_venv_only = SystemDepsReport {
            distro: DistroFamily::FedoraRhel,
            python_tools_ready: false,
            ..linux_report()
        };
        assert!(!fedora_venv_only.needs_elevation());
        assert!(linux_recipe_available(&fedora_venv_only));

        let fedora_needs_ort = SystemDepsReport {
            onnxruntime_ready: false,
            ..fedora_venv_only.clone()
        };
        assert!(!linux_recipe_available(&fedora_needs_ort));

        let arch_needs_ort = SystemDepsReport {
            distro: DistroFamily::ArchManjaro,
            ..fedora_needs_ort
        };
        assert!(linux_recipe_available(&arch_needs_ort));
    }

    #[test]
    fn linux_os_label_matches_pre_m8_modal_text() {
        assert_eq!(
            linux_os_label(DistroFamily::ArchManjaro, "manjaro"),
            "Arch / Manjaro (manjaro)"
        );
        assert_eq!(linux_os_label(DistroFamily::Unknown, ""), "Unknown Linux");
    }

    #[test]
    fn parses_pacman_progress_milestones() {
        assert_eq!(
            parse_pacman_progress(":: Retrieving packages..."),
            Some((0.40, "Downloading packages…"))
        );
        assert_eq!(
            parse_pacman_progress("installing onnxruntime-opt-rocm..."),
            Some((0.88, "Installing packages…"))
        );
        assert_eq!(
            parse_pacman_progress(":: Running post-transaction hooks..."),
            Some((0.94, "Running hooks & DKMS build…"))
        );
        assert_eq!(parse_pacman_progress("plain noise line"), None);
    }

    fn mac_report() -> SystemDepsReport {
        SystemDepsReport {
            os_label: "macOS 27.2 (arm64)".to_owned(),
            recipe_available: true,
            package_manager_ready: true,
            kernel_release: "Darwin 27.2.0".to_owned(),
            ..SystemDepsReport::empty(HostPlatform::MacOs)
        }
    }

    #[test]
    fn parse_brew_progress_maps_recipe_markers_and_brew_headings() {
        use macos_recipe::{MARK_DONE, MARK_DOWNLOAD, MARK_EXTRACT, MARK_VERIFY};
        let cases = [
            (format!("{MARK_DOWNLOAD} 1.32.0"), 0.10),
            (format!("{MARK_VERIFY} SHA-256"), 0.45),
            (MARK_EXTRACT.to_owned(), 0.55),
            (format!("{MARK_DONE}: /x"), 0.65),
            ("==> Fetching downloads for: python@3.15".to_owned(), 0.70),
            (
                "==> Downloading https://ghcr.io/v2/homebrew/core/python/3.15".to_owned(),
                0.75,
            ),
            (
                "==> Installing dependencies for python@3.15".to_owned(),
                0.82,
            ),
            (
                "==> Pouring python@3.15--3.15.3.arm64.bottle.tar.gz".to_owned(),
                0.88,
            ),
            ("==> Summary".to_owned(), 0.95),
        ];
        let mut last = 0.0;
        for (line, want) in cases {
            let (frac, stage) = parse_brew_progress(&line).expect(&line);
            assert!((frac - want).abs() < f32::EPSILON, "{line}: {frac}");
            assert!(frac > last, "fractions rise in recipe order");
            assert!(!stage.is_empty());
            last = frac;
        }
        assert_eq!(parse_brew_progress("Already downloaded: /x.tgz"), None);
        assert_eq!(parse_brew_progress("100 34.1M  100 34.1M"), None);
    }

    #[test]
    fn macos_recipe_emits_ort_steps_then_brew_python() {
        let ort_home = Path::new(
            "/Users/a b/Library/Application Support/com.greencam.GreenCam/runtime/onnxruntime-1.32.0",
        );
        let brew = Path::new("/opt/homebrew/bin/brew");
        let script = macos_recipe::install_script(&mac_report(), ort_home, Some(brew));
        let steps = [
            format!("ORT_HOME='{}'", ort_home.display()),
            format!("ORT_URL='{}'", macos_recipe::ORT_URL),
            format!("ORT_SHA256='{}'", macos_recipe::ORT_SHA256),
            "/usr/bin/mktemp \"$ort_parent/onnxruntime-1.32.0.tgz.XXXXXX\"".to_owned(),
            "trap 'rm -f \"${ort_tmp:-}\"; rm -rf \"$ORT_HOME.partial\"' EXIT".to_owned(),
            "/usr/bin/curl -q -fL --retry 2 -sS -o \"$ort_tmp\" \"$ORT_URL\"".to_owned(),
            "/usr/bin/shasum -a 256 \"$ort_tmp\"".to_owned(),
            "if [ \"$got_sha\" != \"$ORT_SHA256\" ]".to_owned(),
            "/usr/bin/tar -xzf \"$ort_tmp\" -C \"$ORT_HOME.partial\" --strip-components 1"
                .to_owned(),
            "mv \"$ORT_HOME.partial\" \"$ORT_HOME\"".to_owned(),
            "test -f \"$ORT_HOME/lib/libonnxruntime.dylib\"".to_owned(),
            "'/opt/homebrew/bin/brew' install python".to_owned(),
        ];
        let mut at = 0;
        for step in &steps {
            let found = script[at..]
                .find(step.as_str())
                .unwrap_or_else(|| panic!("missing or out of order: {step}\n{script}"));
            at += found + step.len();
        }
        assert!(!script.contains("sudo"));
        assert!(!script.contains("brew install onnxruntime"));
    }

    #[test]
    fn macos_recipe_skips_ready_items_and_python_without_brew() {
        let home = Path::new("/h/rt/onnxruntime-1.32.0");
        let ort_ready = SystemDepsReport {
            onnxruntime_ready: true,
            ..mac_report()
        };
        assert_eq!(
            macos_recipe::install_script(&ort_ready, home, Some(Path::new("/usr/local/bin/brew"))),
            "'/usr/local/bin/brew' install python\n"
        );
        let no_brew = SystemDepsReport {
            package_manager_ready: false,
            ..ort_ready.clone()
        };
        assert!(no_brew.homebrew_missing_for_python());
        assert_eq!(macos_recipe::install_script(&no_brew, home, None), "");
        let tools_only = SystemDepsReport {
            python_ready: true,
            ..ort_ready
        };
        assert!(!tools_only.homebrew_missing_for_python());
        assert_eq!(macos_recipe::install_script(&tools_only, home, None), "");
    }

    #[test]
    fn build_install_script_runs_macos_branch_without_elevation() {
        let report = mac_report();
        assert!(!report.needs_elevation());
        let script =
            build_install_script_with_home(&report, Some(std::ffi::OsStr::new("/Users/test")))
                .expect("macOS recipe");
        assert!(script.contains(macos_recipe::ORT_SHA256));
        assert!(script.contains(&format!(
            "{}runtime{}onnxruntime-1.32.0'",
            std::path::MAIN_SEPARATOR,
            std::path::MAIN_SEPARATOR
        )));
        let preview =
            preview_install_command_with_home(&report, Some(std::ffi::OsStr::new("/Users/test")))
                .expect("preview");
        assert!(preview.contains("onnxsim-venv"));

        let ready = SystemDepsReport {
            onnxruntime_ready: true,
            python_ready: true,
            python_tools_ready: true,
            ..mac_report()
        };
        assert!(ready.all_ready());
        assert_eq!(build_install_script(&ready), Err(SetupResult::AlreadyReady));
    }

    #[test]
    fn macos_report_flags_ignore_vcam_and_never_elevate() {
        let report = SystemDepsReport {
            onnxruntime_ready: true,
            python_ready: true,
            python_tools_ready: true,
            v4l2loopback_ready: false,
            ..mac_report()
        };
        assert!(report.all_ready());
        assert!(!report.needs_elevation());
        assert!(!report.homebrew_missing_for_python());
        let linux_no_python = SystemDepsReport {
            python_ready: false,
            ..SystemDepsReport::empty(HostPlatform::Linux)
        };
        assert!(!linux_no_python.homebrew_missing_for_python());
    }

    #[test]
    fn macos_onnxruntime_lookup_order() {
        use std::collections::HashSet;
        use std::path::PathBuf;
        let ort_home = Path::new("/d/runtime/onnxruntime-1.32.0");
        let env = Path::new("/custom/libonnxruntime.dylib");
        let own = ort_home.join("lib/libonnxruntime.dylib");
        let brew_arm = PathBuf::from(macos_recipe::HOMEBREW_ORT_LIBS[0]);
        let brew_intel = PathBuf::from(macos_recipe::HOMEBREW_ORT_LIBS[1]);
        let lookup = |files: &[&Path], env: Option<&Path>| {
            let set: HashSet<PathBuf> = files.iter().map(|p| p.to_path_buf()).collect();
            macos_recipe::onnxruntime_library_path(env, Some(ort_home), |p| set.contains(p))
        };
        let all: [&Path; 4] = [env, &own, &brew_arm, &brew_intel];
        assert_eq!(lookup(&all, Some(env)), Some(env.to_path_buf()));
        assert_eq!(
            lookup(&all[1..], Some(env)),
            Some(own.clone()),
            "env not a file"
        );
        assert_eq!(lookup(&all, None), Some(own.clone()));
        assert_eq!(lookup(&all[2..], None), Some(brew_arm.clone()));
        assert_eq!(lookup(&all[3..], None), Some(brew_intel.clone()));
        assert_eq!(lookup(&[], Some(env)), None);
    }

    #[test]
    fn macos_paths_brew_and_os_label() {
        let data = macos_recipe::app_data_dir(Path::new("/Users/u"));
        assert_eq!(
            data,
            Path::new("/Users/u/Library/Application Support/com.greencam.GreenCam")
        );
        assert_eq!(
            macos_recipe::ort_home(&data),
            data.join("runtime/onnxruntime-1.32.0")
        );
        assert_eq!(
            macos_recipe::homebrew_path(|p| p == Path::new("/usr/local/bin/brew")),
            Some(Path::new("/usr/local/bin/brew").to_path_buf())
        );
        assert_eq!(
            macos_recipe::homebrew_path(|_| true),
            Some(Path::new("/opt/homebrew/bin/brew").to_path_buf())
        );
        assert_eq!(macos_recipe::homebrew_path(|_| false), None);
        assert_eq!(
            macos_recipe::os_label("15.2\n", "arm64\n"),
            "macOS 15.2 (arm64)"
        );
        assert_eq!(macos_recipe::os_label("", "arm64"), "macOS");
    }

    /// Spec §7.4 / §11 "python3_path order": venv `bin/python` first, else
    /// the platform interpreter (asked only when the venv misses).
    #[test]
    fn python3_lookup_prefers_the_venv_then_the_platform() {
        let venv = Path::new("/c/greencam/onnxsim-venv");
        let venv_py = venv.join("bin/python");
        let platform = || Some(PathBuf::from("/opt/homebrew/bin/python3"));
        assert_eq!(
            python3_lookup(Some(venv), |p| p == venv_py, || panic!("venv hit")),
            Some(venv_py.clone())
        );
        assert_eq!(
            python3_lookup(Some(venv), |_| false, platform),
            Some(PathBuf::from("/opt/homebrew/bin/python3")),
            "venv python missing or dangling"
        );
        assert_eq!(
            python3_lookup(None, |_| true, platform),
            Some(PathBuf::from("/opt/homebrew/bin/python3")),
            "no cache dir"
        );
        assert_eq!(python3_lookup(None, |_| true, || None), None);
    }

    /// Spec §7.4 macOS row: Homebrew arm64, Homebrew Intel, then
    /// `/usr/bin/python3` only when `xcode-select -p` succeeds.
    #[test]
    fn macos_base_python3_order_gates_the_system_stub_on_clt() {
        let only = |want: &'static str| move |p: &Path| p == Path::new(want);
        assert_eq!(
            macos_recipe::base_python3(|_| true, || panic!("brew hit")),
            Some(PathBuf::from("/opt/homebrew/bin/python3"))
        );
        assert_eq!(
            macos_recipe::base_python3(only("/usr/local/bin/python3"), || panic!("brew hit")),
            Some(PathBuf::from("/usr/local/bin/python3"))
        );
        assert_eq!(
            macos_recipe::base_python3(only("/usr/bin/python3"), || true),
            Some(PathBuf::from("/usr/bin/python3"))
        );
        assert_eq!(
            macos_recipe::base_python3(
                |p| {
                    assert_ne!(p, Path::new("/usr/bin/python3"), "stub probed without CLT");
                    false
                },
                || false
            ),
            None
        );
        assert_eq!(macos_recipe::base_python3(|_| false, || true), None);
    }

    /// Spec §7.4 Linux row: `python3` resolved on `PATH` in order, empty
    /// entries skipped, no `PATH` → `None`.
    #[test]
    fn find_on_path_returns_the_first_executable_entry() {
        let path = std::env::join_paths(["", "/a/bin", "/b/bin"]).expect("join");
        assert_eq!(
            find_on_path("python3", Some(&path), |p| p.starts_with("/b")
                || p.starts_with("/a")),
            Some(PathBuf::from("/a/bin/python3"))
        );
        assert_eq!(
            find_on_path("python3", Some(&path), |p| p == Path::new("/b/bin/python3")),
            Some(PathBuf::from("/b/bin/python3"))
        );
        assert_eq!(
            find_on_path("python3", Some(&path), |p| p == Path::new("python3")),
            None,
            "empty entry must not resolve to the working directory"
        );
        assert_eq!(find_on_path("python3", None, |_| true), None);
    }

    /// Spec §7.1: `scripts/bootstrap/MacOS.sh` carries the same ORT values as
    /// [`macos_recipe`].
    #[test]
    fn bootstrap_script_matches_ort_constants() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/bootstrap/MacOS.sh");
        let script = std::fs::read_to_string(&path).expect("read MacOS.sh");
        for (name, value) in [
            ("ORT_VERSION", macos_recipe::ORT_VERSION),
            ("ORT_URL", macos_recipe::ORT_URL),
            ("ORT_SHA256", macos_recipe::ORT_SHA256),
        ] {
            let line = format!("{name}=\"{value}\"");
            assert!(
                script.lines().any(|l| l.trim() == line),
                "{} must contain `{line}`",
                path.display()
            );
        }
        assert!(script.contains(
            "ORT_HOME=\"$HOME/Library/Application Support/com.greencam.GreenCam/runtime/onnxruntime-$ORT_VERSION\""
        ));
        assert!(macos_recipe::ORT_URL.contains(macos_recipe::ORT_VERSION));
    }

    #[test]
    fn macos_recipe_is_arm64_only() {
        assert!(macos_recipe::recipe_available("arm64\n"));
        assert!(!macos_recipe::recipe_available("x86_64"));
        assert!(!macos_recipe::recipe_available(""));
        let intel = SystemDepsReport {
            recipe_available: false,
            ..mac_report()
        };
        let script = macos_recipe::install_script(
            &intel,
            Path::new("/h/rt/onnxruntime-1.32.0"),
            Some(Path::new("/usr/local/bin/brew")),
        );
        assert_eq!(script, "'/usr/local/bin/brew' install python\n");
    }

    #[test]
    fn install_blocked_only_when_python_needs_missing_homebrew() {
        let blocked = SystemDepsReport {
            onnxruntime_ready: true,
            package_manager_ready: false,
            ..mac_report()
        };
        assert!(blocked.install_blocked());
        let ort_missing = SystemDepsReport {
            onnxruntime_ready: false,
            ..blocked.clone()
        };
        assert!(!ort_missing.install_blocked());
        let has_brew = SystemDepsReport {
            package_manager_ready: true,
            ..blocked
        };
        assert!(!has_brew.install_blocked());
    }

    /// The hand-built macOS data dir equals what `directories` derives from
    /// `APP_DIRS_ID` (only checkable on macOS).
    #[cfg(target_os = "macos")]
    #[test]
    fn macos_app_data_dir_matches_directories() {
        let dirs = directories::ProjectDirs::from(
            greencam_core::APP_DIRS_ID.0,
            greencam_core::APP_DIRS_ID.1,
            greencam_core::APP_DIRS_ID.2,
        )
        .expect("HOME");
        let home = directories::BaseDirs::new().expect("HOME");
        assert_eq!(macos_recipe::app_data_dir(home.home_dir()), dirs.data_dir());
    }

    fn win_report() -> SystemDepsReport {
        SystemDepsReport {
            os_label: "Windows 11 (26300, x86_64)".to_owned(),
            recipe_available: true,
            package_manager_ready: true,
            ..SystemDepsReport::empty(HostPlatform::Windows)
        }
    }

    #[test]
    fn parse_windows_progress_maps_markers_monotonically() {
        use windows_recipe::*;
        let cases = [
            (format!("{MARK_DOWNLOAD_ORT} 1.32.0"), 0.10),
            (format!("{MARK_VERIFY_ORT} SHA-256"), 0.28),
            (format!("{MARK_DOWNLOAD_WEBGPU_EP} 0.6.0"), 0.36),
            (format!("{MARK_VERIFY_WEBGPU_EP} SHA-256"), 0.48),
            (MARK_EXTRACT_ORT.to_owned(), 0.55),
            (MARK_EXTRACT_WEBGPU_EP.to_owned(), 0.62),
            (format!("{MARK_DONE_ORT}: C:\\x"), 0.70),
            (MARK_INSTALL_PYTHON.to_owned(), 0.78),
            (MARK_DONE_PYTHON.to_owned(), 0.92),
        ];
        let mut last = 0.0;
        for (line, want) in cases {
            let (frac, stage) = parse_windows_progress(&line).expect(&line);
            assert!((frac - want).abs() < f32::EPSILON, "{line}: {frac}");
            assert!(frac > last, "fractions rise in recipe order");
            assert!(!stage.is_empty());
            last = frac;
        }
        assert_eq!(
            parse_windows_progress(MARK_SKIP_PYTHON).map(|(f, _)| f),
            Some(0.92)
        );
        assert_eq!(parse_windows_progress("plain noise line"), None);
    }

    #[test]
    fn windows_recipe_emits_ps51_ort_webgpu_winget_and_venv() {
        let app_data = Path::new(r"C:\Users\u\AppData\Local\greencam\GreenCam\data");
        let py = Path::new(r"C:\Users\u\AppData\Local\Programs\Python\Python312\python.exe");
        let script = windows_recipe::install_script(&win_report(), app_data, Some(py));
        let steps = [
            "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8",
            "$ProgressPreference = 'SilentlyContinue'",
            windows_recipe::ORT_URL,
            windows_recipe::ORT_SHA256,
            windows_recipe::WEBGPU_EP_URL,
            windows_recipe::WEBGPU_EP_SHA256,
            "ZipFile]::ExtractToDirectory($ortTmp, $ortExt)",
            "ZipFile]::ExtractToDirectory($epTmp, $epExt)",
            "Move-Item -LiteralPath $partial -Destination $ortHome",
            "winget install --id Python.Python.3.12 -e --scope user --silent --accept-package-agreements --accept-source-agreements",
            "Scripts\\python.exe",
            "-m pip install --upgrade pip onnx onnxsim",
        ];
        let mut at = 0;
        for step in steps {
            let found = script[at..]
                .find(step)
                .unwrap_or_else(|| panic!("missing or out of order: {step}\n{script}"));
            at += found + step.len();
        }
        assert!(!script.contains("Expand-Archive"));
        assert!(!script.contains("pip.exe"));
        assert!(!script.contains("XDG_CACHE_HOME"));
    }

    #[test]
    fn windows_report_flags_and_package_manager_hint() {
        let report = win_report();
        assert!(!report.needs_elevation());
        assert!(!report.all_ready());
        assert_eq!(report.missing_package_manager_hint(), None);

        let no_winget = SystemDepsReport {
            package_manager_ready: false,
            ..report.clone()
        };
        assert_eq!(
            no_winget.missing_package_manager_hint(),
            Some(PackageManagerHint::Winget)
        );
        assert!(!no_winget.homebrew_missing_for_python());
        assert!(!no_winget.install_blocked());

        let blocked = SystemDepsReport {
            onnxruntime_ready: true,
            ..no_winget.clone()
        };
        assert!(blocked.install_blocked());
        assert_eq!(
            windows_recipe::install_script(&blocked, Path::new("data"), None),
            format!(
                "$ErrorActionPreference = 'Stop'\n\
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8\n\
$ProgressPreference = 'SilentlyContinue'\n\
trap {{ [Console]::Error.WriteLine($_.Exception.Message); exit 1 }}\n\
Write-Host '{}'\n",
                windows_recipe::MARK_SKIP_PYTHON
            )
        );

        let ready = SystemDepsReport {
            onnxruntime_ready: true,
            python_ready: true,
            python_tools_ready: true,
            v4l2loopback_ready: false,
            ..report
        };
        assert!(ready.all_ready());
        assert!(!ready.needs_elevation());
        assert_eq!(ready.missing_package_manager_hint(), None);
        assert_eq!(build_install_script(&ready), Err(SetupResult::AlreadyReady));
    }

    #[test]
    fn windows_build_and_preview_use_powershell_recipe_without_posix_venv() {
        let report = win_report();
        let local = std::ffi::OsStr::new(r"C:\Users\u\AppData\Local");
        let script = build_install_script_with_home(&report, Some(local)).expect("win recipe");
        assert!(script.contains(windows_recipe::ORT_SHA256));
        assert!(script.contains(windows_recipe::WEBGPU_EP_SHA256));
        let preview = preview_install_command_with_home(&report, Some(local)).expect("win preview");
        assert!(preview.contains("onnxsim-venv"));
        assert!(!preview.contains("XDG_CACHE_HOME"));
    }

    #[test]
    fn windows_lookup_order_label_and_stub_filter() {
        use std::collections::HashSet;
        let ort_home = Path::new("d/runtime/onnxruntime-1.32.0");
        let env = Path::new("custom/onnxruntime.dll");
        let own = ort_home.join("lib").join(windows_recipe::ORT_LIB_NAME);
        let exe_dir = Path::new("app");
        let exe_dll = exe_dir.join(windows_recipe::ORT_LIB_NAME);
        let lookup = |files: &[&Path], env_p: Option<&Path>| {
            let set: HashSet<PathBuf> = files.iter().map(|p| p.to_path_buf()).collect();
            windows_recipe::onnxruntime_library_path(env_p, Some(ort_home), Some(exe_dir), |p| {
                set.contains(p)
            })
        };
        assert_eq!(
            lookup(&[env, &own, &exe_dll], Some(env)),
            Some(env.to_path_buf())
        );
        assert_eq!(lookup(&[&own, &exe_dll], Some(env)), Some(own.clone()));
        assert_eq!(lookup(&[&exe_dll], None), Some(exe_dll.clone()));
        assert_eq!(lookup(&[], Some(env)), None);

        assert_eq!(
            windows_recipe::os_label(26300, "x86_64"),
            "Windows 11 (26300, x86_64)"
        );
        assert_eq!(
            windows_recipe::os_label(19045, "x86_64"),
            "Windows 10 (19045, x86_64)"
        );
        assert!(windows_recipe::recipe_available("x86_64"));
        assert!(!windows_recipe::recipe_available("aarch64"));
        assert!(windows_recipe::is_windows_apps_stub(Path::new(
            r"C:\Users\u\AppData\Local\Microsoft\WindowsApps\python.exe"
        )));
        assert!(!windows_recipe::is_windows_apps_stub(Path::new(
            r"C:\Users\u\AppData\Local\Programs\Python\Python312\python.exe"
        )));
    }

    /// Spec §8.1: `scripts/bootstrap/Windows.ps1` carries the same ORT and
    /// WebGPU Plugin EP constants as [`windows_recipe`].
    #[test]
    fn bootstrap_script_matches_windows_ort_constants() {
        let path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/bootstrap/Windows.ps1");
        let script = std::fs::read_to_string(&path).expect("read Windows.ps1");
        for (name, value) in [
            ("ORT_VERSION", windows_recipe::ORT_VERSION),
            ("ORT_URL", windows_recipe::ORT_URL),
            ("ORT_SHA256", windows_recipe::ORT_SHA256),
            ("WEBGPU_EP_VERSION", windows_recipe::WEBGPU_EP_VERSION),
            ("WEBGPU_EP_URL", windows_recipe::WEBGPU_EP_URL),
            ("WEBGPU_EP_SHA256", windows_recipe::WEBGPU_EP_SHA256),
        ] {
            let line = format!("${name} = \"{value}\"");
            assert!(
                script.lines().any(|l| l.trim() == line),
                "{} must contain `{line}`",
                path.display()
            );
        }
        assert!(script.contains(
            r#"Join-Path $env:LOCALAPPDATA "greencam\GreenCam\data\runtime\onnxruntime-$ORT_VERSION""#
        ));
        assert!(script
            .contains(r#"Join-Path $env:LOCALAPPDATA 'greencam\GreenCam\cache\onnxsim-venv'"#));
        assert!(windows_recipe::ORT_URL.contains(windows_recipe::ORT_VERSION));
        assert!(windows_recipe::WEBGPU_EP_URL.contains(windows_recipe::WEBGPU_EP_VERSION));
    }

    /// The hand-built Windows `data_local_dir` equals what `directories`
    /// derives from `APP_DIRS_ID` (only checkable on Windows).
    #[cfg(target_os = "windows")]
    #[test]
    fn windows_app_data_dir_matches_directories() {
        let dirs = directories::ProjectDirs::from(
            greencam_core::APP_DIRS_ID.0,
            greencam_core::APP_DIRS_ID.1,
            greencam_core::APP_DIRS_ID.2,
        )
        .expect("LOCALAPPDATA");
        let local_app_data = std::env::var_os("LOCALAPPDATA").expect("LOCALAPPDATA");
        assert_eq!(
            windows_recipe::app_data_dir(Path::new(&local_app_data)),
            dirs.data_local_dir()
        );
    }
}
