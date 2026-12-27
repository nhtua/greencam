//! OS-blind system dependencies diagnosis and setup-helper contracts.
//!
//! Covers the system prerequisites GreenCam cannot embed in its own process:
//! 1. The Linux `v4l2loopback` virtual-camera kernel module + persistent config.
//! 2. The runtime `libonnxruntime.so` shared library loaded by `greencam-ai`.
//! 3. Python 3 with stdlib `venv`/`ensurepip` (for Model Manager ONNX scripts).
//! 4. User-space `onnx` and `onnxsim` packages in `~/.cache/greencam/onnxsim-venv`.
//!
//! Privileged OS package installs run strictly inside a user-initiated `pkexec`
//! or `sudo` call; user-space Python venv creation always runs unprivileged as
//! the current user.

use std::fmt;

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
    /// An automated install recipe exists here (Arch/Manjaro, or macOS with Homebrew).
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
    /// needed. Always `false` on macOS: Homebrew and the venv run as the user
    /// (spec §7.3).
    #[must_use]
    pub const fn needs_elevation(&self) -> bool {
        if matches!(self.platform, HostPlatform::MacOs) {
            return false;
        }
        !self.vcam_ok() || !self.onnxruntime_ready || !self.python_ready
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

const USER_VENV_PREVIEW: &str = "\
# User-space ONNX tools (runs without sudo)\n\
python3 -m venv \"${XDG_CACHE_HOME:-$HOME/.cache}/greencam/onnxsim-venv\"\n\
\"${XDG_CACHE_HOME:-$HOME/.cache}/greencam/onnxsim-venv/bin/pip\" install --upgrade pip onnx onnxsim\n";

/// Returns the human-readable shell script preview if an automated recipe applies.
#[must_use]
pub fn preview_install_command(report: &SystemDepsReport) -> Option<String> {
    let mut preview = build_install_script(report).ok()?;
    if !report.python_tools_ready {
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
    if report.all_ready() {
        return Err(SetupResult::AlreadyReady);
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
}
