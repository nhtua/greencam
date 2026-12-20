//! `StringTable` + i18n vocabulary (M5 plan Task 4, spec §6.4): the
//! 7 × 3 `(SinkState, HostPlatform)` remediation matrix byte-for-byte verbatim
//! from [`05` §5](../../../../docs/design/05-ui-and-virtual-camera.md) — which
//! `ui-ux.md` §4.2 rules authoritative over `01` §6 where the two differ
//! (macOS `NeedsSystemInstall`) — plus [`extract_copyable_command`], the Linux
//! `"Command failed?"` troubleshooting copy, the browser-cache advisory toast,
//! and every panel/widget label.
//!
//! Keys live in [`crate::app::keys::StrKey`] (leaf module, breaks the
//! view_model ↔ i18n DAG circularity). Framework-blind: zero egui imports
//! (`tests/ui_boundary_scan.rs`).

use greencam_core::{DeniedBy, HostPlatform, SinkState};

use crate::app::keys::StrKey;

/// The single user-facing string table. Currently locale-less (English,
/// `05` §8 keyed-localization contract: panels hold zero inline literals);
/// the struct exists so a locale map can land additively later.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct StringTable;

impl StringTable {
    /// The built-in (only) table.
    #[must_use]
    pub fn new() -> Self {
        Self
    }

    /// One string per [`StrKey`]. Total: every key maps to a `&'static str`.
    ///
    /// The one deliberate exception is
    /// [`StrKey::RemediationProducerNotConnectedLinux`], which maps to the
    /// empty string: `ProducerNotConnected` is never raised on Linux (`01`
    /// §6, `05` §5), and [`Self::remediation`] reports `None` for that pair.
    #[must_use]
    pub fn get(&self, key: StrKey) -> &'static str {
        match key {
            // ---- 7 × 3 remediation matrix (05 §5, verbatim) ----
            StrKey::RemediationReadyLinux | StrKey::RemediationReadyMacOs | StrKey::RemediationReadyWindows => {
                "Virtual camera is live."
            }
            StrKey::RemediationPermissionDeniedLinux => {
                "Add the camera device: run `sudo usermod -aG video $USER`, then sign out and back in."
            }
            StrKey::RemediationPermissionDeniedMacOs => "Camera access denied — approve GreenCam in System Settings › Privacy & Security › Camera (macOS 13+; macOS 12 and earlier: Security & Privacy › Privacy › Camera), then relaunch.",
            StrKey::RemediationPermissionDeniedWindows => {
                "Turn on Settings › Privacy & security › Camera › Let desktop apps access your camera."
            }
            StrKey::RemediationNeedsSystemInstallLinux => {
                "`sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1`"
            }
            StrKey::RemediationNeedsSystemInstallMacOs => "Click **Allow** on the camera-extension prompt in System Settings › Privacy & Security (admin password required; the app must be Developer ID-signed, notarized and in `/Applications`), then switch GreenCam on under General › Login Items & Extensions › Camera Extensions, and restart GreenCam.",
            StrKey::RemediationNeedsSystemInstallWindows => "Register the GreenCam media source (`regsvr32 greencam_media_source.dll`, writes HKLM) — the installer does this; or require Windows 11 build 22000 or newer.",
            StrKey::RemediationDeviceBusyLinux | StrKey::RemediationDeviceBusyMacOs | StrKey::RemediationDeviceBusyWindows => {
                "The camera is in use by another app. Close it, then Retry."
            }
            StrKey::RemediationDeviceLostLinux | StrKey::RemediationDeviceLostMacOs | StrKey::RemediationDeviceLostWindows => {
                "The camera disappeared. Reconnect it — GreenCam is retrying on a timer, not in a loop."
            }
            // Never raised on Linux (01 §6, 05 §5) — empty placeholder; see
            // `Self::remediation`, which returns `None` for this pair.
            StrKey::RemediationProducerNotConnectedLinux => "",
            StrKey::RemediationProducerNotConnectedMacOs => "The camera extension is not ready yet. Allow it in System Settings › Privacy & Security and switch it on under General › Login Items & Extensions › Camera Extensions; GreenCam retries every 2 s.",
            StrKey::RemediationProducerNotConnectedWindows => {
                "Click Start in the I/O bar to bring up the virtual camera."
            }
            StrKey::RemediationGpuDeviceLostLinux | StrKey::RemediationGpuDeviceLostMacOs | StrKey::RemediationGpuDeviceLostWindows => {
                "The graphics device was lost. GreenCam is rebuilding pipelines and dropping frames; preview stays live."
            }

            // ---- Task 1 keys ----
            StrKey::CommandFailedTroubleshooting => "Module not found → install `v4l2loopback-dkms` + kernel headers\nRequired key not available → Secure Boot MOK signing required\nTemporary until reboot — add `/etc/modules-load.d/v4l2loopback.conf` & `/etc/modprobe.d/v4l2loopback.conf`",
            StrKey::BrowserCacheAdvisory => {
                "Virtual camera is live. Browsers cache the camera list — restart your browser if GreenCam does not appear."
            }

            // ---- I/O bar CTA + tallies (ui-ux §4.1/§4.2) ----
            StrKey::CtaStart => "Start",
            StrKey::CtaStop => "Stop",
            StrKey::CtaStopRetrying => "Stop retrying",
            StrKey::TallyPreviewOnly => "Preview only",
            StrKey::TallyVirtualCameraOn => "Virtual camera on",
            StrKey::TallyNeedsSystemInstall => "Needs System Install",
            StrKey::TallyPermissionDenied => "Permission Denied",
            StrKey::TallyCameraBusy => "Camera Busy",
            StrKey::TallyDisconnected => "Disconnected",
            StrKey::TallyConnecting => "Connecting",
            StrKey::BannerRecoveringGpu => "Recovering GPU…",
            StrKey::BannerGpuRecovered => "GPU Recovered — third-party shaders paused",
            StrKey::ActionReEnableAll => "Re-enable all",
            StrKey::ActionReEnableMayCrashAgain => "Re-enable (may crash again)",
            StrKey::SubjectCamera => "Camera:",
            StrKey::SubjectOutput => "Output:",
            StrKey::ActionCopy => "Copy",
            StrKey::FeedbackCopied => "Copied",
            StrKey::CopyCaption => "GreenCam never runs privileged commands automatically.",
            StrKey::ActionCheckAgain => "Check again",
            StrKey::ActionSetUpVirtualCamera => "Set Up Virtual Camera…",

            // ---- Layers & Look rail (ui-ux §4.3) ----
            StrKey::LookLabel => "Look",
            StrKey::ActionSave => "Save",
            StrKey::ActionSaveAs => "Save As…",
            StrKey::ActionRevert => "Revert",
            StrKey::ActionRename => "Rename",
            StrKey::ActionDelete => "Delete",
            StrKey::ActionAddLayer => "+ Add Layer",
            StrKey::MaxLayersReached => "Maximum 32 layers reached",
            StrKey::RequiresAiMattingM6 => "Requires AI Matting — available in M6",
            StrKey::AnchorForeground => "Foreground",
            StrKey::AnchorBackground => "Background",
            StrKey::StarterWarmTint => "+ Warm tint",
            StrKey::StarterAddSticker => "+ Add sticker",
            StrKey::MenuDuplicate => "Duplicate",
            StrKey::MenuMoveUp => "Move Up",
            StrKey::MenuMoveDown => "Move Down",
            StrKey::MenuMoveToTop => "Move to Top",
            StrKey::MenuMoveToBottom => "Move to Bottom",
            StrKey::MenuMeasureDelta => "Measure Δ",
            StrKey::MenuRemove => "Remove",
            StrKey::BadgeBundled => "Bundled",
            StrKey::BadgeUnverified => "Unverified",
            StrKey::DetailsDisclosure => "Details",
            StrKey::PillTrappedTdr => "Trapped (TDR)",
            StrKey::PillMissingPlugin => "Missing plugin",
            StrKey::PillDefaultsReset => "Defaults reset",

            // ---- Viewport stage (ui-ux §4.4) ----
            StrKey::ViewportGuides => "Guides",
            StrKey::ViewportCompare => "Compare",
            StrKey::MirrorDivergentCaption => "Preview mirrored · Output normal",
            StrKey::PlaceholderConnecting => "Connecting camera…",
            StrKey::PlaceholderNoCamera => "No camera connected — open Camera selector",

            // ---- Dynamic inspector (ui-ux §4.5) ----
            StrKey::SectionLayer => "Layer",
            StrKey::ControlEnabled => "Enabled",
            StrKey::ControlLayerOpacity => "Layer opacity",
            StrKey::ControlMaskScope => "Mask scope",
            StrKey::ScopeAll => "All",
            StrKey::ScopeBg => "BG",
            StrKey::ScopeFg => "FG",
            StrKey::ScopeM6Tooltip => "Requires Person Cutout (M6)",
            StrKey::AdvancedDisclosure => "Advanced",
            StrKey::FileChoose => "Choose File…",
            StrKey::FileClear => "Clear",
            StrKey::FileBuiltinPlaceholder => "Using built-in asset",
            StrKey::FileUnavailableWarning => "File unavailable — using default",
            StrKey::ActionResetAllDefaults => "Reset All to Defaults",

            // ---- Diagnostics (ui-ux §4.6) ----
            StrKey::DiagTabTiming => "Timing",
            StrKey::DiagTabEngine => "Engine",
            StrKey::DiagTabPlugins => "Plugins",
            StrKey::GatePillOver => "Over",

            // ---- Quit modal (ui-ux §5) ----
            StrKey::QuitSaveAndQuit => "Save & Quit",
            StrKey::QuitDiscardAndQuit => "Discard & Quit",
            StrKey::QuitCancel => "Cancel",
        }
    }

    /// The verbatim remediation string for one `(SinkState, DeniedBy,
    /// HostPlatform)` tuple (`05` §5). `denied_by` is accepted but does not
    /// select the string: `PermissionDenied` prints its `DeniedBy` detail
    /// (`policy` / `portal` / `tcc` / `consent`) *beside* this string (`05`
    /// §5), it never changes it.
    ///
    /// Returns `None` exactly when no verbatim copy exists: Linux
    /// `ProducerNotConnected` (never raised) and `HostPlatform::Unknown`.
    #[must_use]
    pub fn remediation(
        &self,
        state: &SinkState,
        denied_by: Option<DeniedBy>,
        platform: HostPlatform,
    ) -> Option<&'static str> {
        // The DeniedBy detail is rendered beside the string by the panel;
        // the string itself is selected by (state, platform) only.
        let _ = denied_by;
        let keys = match state {
            SinkState::Ready => [
                StrKey::RemediationReadyLinux,
                StrKey::RemediationReadyMacOs,
                StrKey::RemediationReadyWindows,
            ],
            SinkState::PermissionDenied { .. } => [
                StrKey::RemediationPermissionDeniedLinux,
                StrKey::RemediationPermissionDeniedMacOs,
                StrKey::RemediationPermissionDeniedWindows,
            ],
            SinkState::NeedsSystemInstall { .. } => [
                StrKey::RemediationNeedsSystemInstallLinux,
                StrKey::RemediationNeedsSystemInstallMacOs,
                StrKey::RemediationNeedsSystemInstallWindows,
            ],
            SinkState::DeviceBusy => [
                StrKey::RemediationDeviceBusyLinux,
                StrKey::RemediationDeviceBusyMacOs,
                StrKey::RemediationDeviceBusyWindows,
            ],
            SinkState::DeviceLost => [
                StrKey::RemediationDeviceLostLinux,
                StrKey::RemediationDeviceLostMacOs,
                StrKey::RemediationDeviceLostWindows,
            ],
            SinkState::ProducerNotConnected => [
                // Never raised on Linux (01 §6, 05 §5) — the empty placeholder
                // key exists only to keep `get()` total; `None` below reports
                // the absence honestly.
                StrKey::RemediationProducerNotConnectedLinux,
                StrKey::RemediationProducerNotConnectedMacOs,
                StrKey::RemediationProducerNotConnectedWindows,
            ],
            SinkState::GpuDeviceLost => [
                StrKey::RemediationGpuDeviceLostLinux,
                StrKey::RemediationGpuDeviceLostMacOs,
                StrKey::RemediationGpuDeviceLostWindows,
            ],
        };
        let key = match platform {
            HostPlatform::Linux => keys[0],
            HostPlatform::MacOs => keys[1],
            HostPlatform::Windows => keys[2],
            // No verbatim copy exists for an unknown platform.
            HostPlatform::Unknown => return None,
        };
        if key == StrKey::RemediationProducerNotConnectedLinux {
            return None;
        }
        Some(self.get(key))
    }

    /// `"retrying in Ns"` countdown line (`05` §5; countdown ticks are never
    /// AccessKit-announced, ui-ux §5).
    #[must_use]
    pub fn retry_countdown(&self, seconds: u32) -> String {
        format!("retrying in {seconds}s")
    }

    /// Inline undo toast after `LoadLook`/`Revert` (ui-ux §4.3: `"Loaded
    /// 'Studio' — Undo"`; the Undo affordance itself is the panel's).
    #[must_use]
    pub fn undo_loaded_toast(&self, look_name: &str) -> String {
        format!("Loaded '{look_name}' — Undo")
    }

    /// Unsaved-Look quit prompt (ui-ux §5: `"You have N unsaved changes in
    /// '<Look>'"`).
    #[must_use]
    pub fn unsaved_changes_prompt(&self, count: usize, look_name: &str) -> String {
        format!("You have {count} unsaved changes in '{look_name}'")
    }

    /// Empty-state onboarding card (ui-ux §4.3: `"Showing your camera
    /// unchanged (0.0 ms effects)"`).
    #[must_use]
    pub fn empty_state_card(&self, cost_ms: f32) -> String {
        format!("Showing your camera unchanged ({cost_ms:.1} ms effects)")
    }

    /// Layer-count header (ui-ux §4.3: `"3 layers (2 on)"`).
    #[must_use]
    pub fn layer_count(&self, total: usize, enabled: usize) -> String {
        format!("{total} layers ({enabled} on)")
    }
}

/// The copyable command inside a remediation string, or `None` when the
/// string carries no command (`05` §5: the Copy button copies **only** the
/// command text — `sudo modprobe …`, `regsvr32 …` — never the whole string,
/// and the app never runs it).
///
/// Commands are the backtick-quoted spans of the verbatim copy. A span is
/// treated as a command only when it contains a space and does not start with
/// `/` — that excludes the macOS `NeedsSystemInstall` path span
/// `` `/Applications` `` (a location, not a command) while catching every
/// command span in the matrix.
#[must_use]
pub fn extract_copyable_command(remediation: &str) -> Option<String> {
    let mut rest = remediation;
    while let Some(start) = rest.find('`') {
        let after = &rest[start + 1..];
        let end = after.find('`')?;
        let span = &after[..end];
        if span.contains(' ') && !span.starts_with('/') {
            return Some(span.to_owned());
        }
        rest = &after[end + 1..];
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The 7 × 3 `(SinkState, HostPlatform)` matrix as literal `(state,
    /// platform, expected)` rows. Every expected string below was extracted
    /// byte-for-byte from `docs/design/05-ui-and-virtual-camera.md` §5 (the
    /// copy `ui-ux.md` §4.2 rules authoritative). `None` = no verbatim copy.
    fn verbatim_matrix() -> Vec<(&'static str, HostPlatform, Option<&'static str>)> {
        use HostPlatform::{Linux, MacOs, Windows};
        let mut rows = Vec::new();
        for platform in [Linux, MacOs, Windows] {
            rows.push(("Ready", platform, Some("Virtual camera is live.")));
        }
        rows.push((
            "PermissionDenied",
            Linux,
            Some("Add the camera device: run `sudo usermod -aG video $USER`, then sign out and back in."),
        ));
        rows.push((
            "PermissionDenied",
            MacOs,
            Some("Camera access denied — approve GreenCam in System Settings › Privacy & Security › Camera (macOS 13+; macOS 12 and earlier: Security & Privacy › Privacy › Camera), then relaunch."),
        ));
        rows.push((
            "PermissionDenied",
            Windows,
            Some("Turn on Settings › Privacy & security › Camera › Let desktop apps access your camera."),
        ));
        rows.push((
            "NeedsSystemInstall",
            Linux,
            Some("`sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1`"),
        ));
        rows.push((
            "NeedsSystemInstall",
            MacOs,
            Some("Click **Allow** on the camera-extension prompt in System Settings › Privacy & Security (admin password required; the app must be Developer ID-signed, notarized and in `/Applications`), then switch GreenCam on under General › Login Items & Extensions › Camera Extensions, and restart GreenCam."),
        ));
        rows.push((
            "NeedsSystemInstall",
            Windows,
            Some("Register the GreenCam media source (`regsvr32 greencam_media_source.dll`, writes HKLM) — the installer does this; or require Windows 11 build 22000 or newer."),
        ));
        for platform in [Linux, MacOs, Windows] {
            rows.push((
                "DeviceBusy",
                platform,
                Some("The camera is in use by another app. Close it, then Retry."),
            ));
            rows.push((
                "DeviceLost",
                platform,
                Some("The camera disappeared. Reconnect it — GreenCam is retrying on a timer, not in a loop."),
            ));
            rows.push((
                "GpuDeviceLost",
                platform,
                Some("The graphics device was lost. GreenCam is rebuilding pipelines and dropping frames; preview stays live."),
            ));
        }
        rows.push((
            "ProducerNotConnected",
            Linux,
            None, // never raised on Linux (01 §6, 05 §5)
        ));
        rows.push((
            "ProducerNotConnected",
            MacOs,
            Some("The camera extension is not ready yet. Allow it in System Settings › Privacy & Security and switch it on under General › Login Items & Extensions › Camera Extensions; GreenCam retries every 2 s."),
        ));
        rows.push((
            "ProducerNotConnected",
            Windows,
            Some("Click Start in the I/O bar to bring up the virtual camera."),
        ));
        rows
    }

    fn state_named(name: &str) -> SinkState {
        match name {
            "Ready" => SinkState::Ready,
            "PermissionDenied" => SinkState::PermissionDenied {
                denied_by: DeniedBy::Policy,
                remediation: std::borrow::Cow::Borrowed(""),
            },
            "NeedsSystemInstall" => SinkState::NeedsSystemInstall {
                remediation: std::borrow::Cow::Borrowed(""),
            },
            "DeviceBusy" => SinkState::DeviceBusy,
            "DeviceLost" => SinkState::DeviceLost,
            "ProducerNotConnected" => SinkState::ProducerNotConnected,
            "GpuDeviceLost" => SinkState::GpuDeviceLost,
            other => panic!("unknown state {other}"),
        }
    }

    fn key_for(state: &str, platform: HostPlatform) -> StrKey {
        use HostPlatform::{Linux, MacOs, Windows};
        let (a, b, c) = match state {
            "Ready" => (
                StrKey::RemediationReadyLinux,
                StrKey::RemediationReadyMacOs,
                StrKey::RemediationReadyWindows,
            ),
            "PermissionDenied" => (
                StrKey::RemediationPermissionDeniedLinux,
                StrKey::RemediationPermissionDeniedMacOs,
                StrKey::RemediationPermissionDeniedWindows,
            ),
            "NeedsSystemInstall" => (
                StrKey::RemediationNeedsSystemInstallLinux,
                StrKey::RemediationNeedsSystemInstallMacOs,
                StrKey::RemediationNeedsSystemInstallWindows,
            ),
            "DeviceBusy" => (
                StrKey::RemediationDeviceBusyLinux,
                StrKey::RemediationDeviceBusyMacOs,
                StrKey::RemediationDeviceBusyWindows,
            ),
            "DeviceLost" => (
                StrKey::RemediationDeviceLostLinux,
                StrKey::RemediationDeviceLostMacOs,
                StrKey::RemediationDeviceLostWindows,
            ),
            "ProducerNotConnected" => (
                StrKey::RemediationProducerNotConnectedLinux,
                StrKey::RemediationProducerNotConnectedMacOs,
                StrKey::RemediationProducerNotConnectedWindows,
            ),
            "GpuDeviceLost" => (
                StrKey::RemediationGpuDeviceLostLinux,
                StrKey::RemediationGpuDeviceLostMacOs,
                StrKey::RemediationGpuDeviceLostWindows,
            ),
            other => panic!("unknown state {other}"),
        };
        match platform {
            Linux => a,
            MacOs => b,
            Windows => c,
            HostPlatform::Unknown => panic!("matrix is 7 × 3"),
        }
    }

    #[test]
    fn all_7x3_remediation_strings_are_verbatim() {
        let table = StringTable::new();
        let rows = verbatim_matrix();
        assert_eq!(rows.len(), 21, "7 SinkStates × 3 platforms");
        for (state, platform, expected) in &rows {
            // Lookup by tuple (with and without the DeniedBy detail).
            let got = table.remediation(&state_named(state), Some(DeniedBy::Policy), *platform);
            assert_eq!(got, *expected, "{state} × {platform:?}");
            // The same string is reachable directly by StrKey.
            let key = key_for(state, *platform);
            assert_eq!(
                table.get(key),
                expected.unwrap_or(""),
                "{state} × {platform:?}"
            );
        }
    }

    #[test]
    fn remediation_unknown_platform_and_linux_producer_are_none() {
        let table = StringTable::new();
        for state in [
            SinkState::Ready,
            SinkState::DeviceBusy,
            SinkState::DeviceLost,
            SinkState::GpuDeviceLost,
            SinkState::ProducerNotConnected,
        ] {
            assert_eq!(
                table.remediation(&state, None, HostPlatform::Unknown),
                None,
                "no verbatim copy for {state:?} × Unknown"
            );
        }
        assert_eq!(
            table.remediation(&SinkState::ProducerNotConnected, None, HostPlatform::Linux),
            None
        );
    }

    #[test]
    fn denied_by_detail_does_not_change_the_string() {
        let table = StringTable::new();
        for denied_by in [
            DeniedBy::Policy,
            DeniedBy::Tcc,
            DeniedBy::Consent,
            DeniedBy::Portal,
        ] {
            let state = SinkState::PermissionDenied {
                denied_by,
                remediation: std::borrow::Cow::Borrowed("ignored"),
            };
            assert_eq!(
                table.remediation(&state, Some(denied_by), HostPlatform::Linux),
                Some("Add the camera device: run `sudo usermod -aG video $USER`, then sign out and back in.")
            );
        }
    }

    #[test]
    fn extract_copyable_command_pulls_only_the_command() {
        let table = StringTable::new();
        assert_eq!(
            extract_copyable_command(table.get(StrKey::RemediationNeedsSystemInstallLinux)),
            Some("sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1".to_owned())
        );
        assert_eq!(
            extract_copyable_command(table.get(StrKey::RemediationPermissionDeniedLinux)),
            Some("sudo usermod -aG video $USER".to_owned())
        );
        assert_eq!(
            extract_copyable_command(table.get(StrKey::RemediationNeedsSystemInstallWindows)),
            Some("regsvr32 greencam_media_source.dll".to_owned())
        );
        // `/Applications` is a location, not a command — no Copy button.
        assert_eq!(
            extract_copyable_command(table.get(StrKey::RemediationNeedsSystemInstallMacOs)),
            None
        );
        // Command-free strings never offer Copy.
        assert_eq!(
            extract_copyable_command(table.get(StrKey::RemediationReadyLinux)),
            None
        );
        assert_eq!(
            extract_copyable_command(table.get(StrKey::RemediationDeviceBusyLinux)),
            None
        );
        assert_eq!(
            extract_copyable_command(table.get(StrKey::RemediationDeviceLostLinux)),
            None
        );
        assert_eq!(extract_copyable_command(""), None);
    }

    #[test]
    fn troubleshooting_and_toast_copy_are_verbatim() {
        let table = StringTable::new();
        let troubleshooting = table.get(StrKey::CommandFailedTroubleshooting);
        assert!(troubleshooting
            .contains("Module not found → install `v4l2loopback-dkms` + kernel headers"));
        assert!(troubleshooting
            .contains("Required key not available → Secure Boot MOK signing required"));
        assert!(troubleshooting.contains("Temporary until reboot — add `/etc/modules-load.d/v4l2loopback.conf` & `/etc/modprobe.d/v4l2loopback.conf`"));
        assert_eq!(
            table.get(StrKey::BrowserCacheAdvisory),
            "Virtual camera is live. Browsers cache the camera list — restart your browser if GreenCam does not appear."
        );
        assert_eq!(
            table.get(StrKey::CopyCaption),
            "GreenCam never runs privileged commands automatically."
        );
    }

    #[test]
    fn panel_labels_and_formatters() {
        let table = StringTable::new();
        assert_eq!(table.get(StrKey::CtaStart), "Start");
        assert_eq!(table.get(StrKey::CtaStop), "Stop");
        assert_eq!(table.get(StrKey::CtaStopRetrying), "Stop retrying");
        assert_eq!(table.get(StrKey::ActionCheckAgain), "Check again");
        assert_eq!(table.get(StrKey::PillMissingPlugin), "Missing plugin");
        assert_eq!(
            table.get(StrKey::BannerGpuRecovered),
            "GPU Recovered — third-party shaders paused"
        );
        assert_eq!(table.retry_countdown(4), "retrying in 4s");
        assert_eq!(table.undo_loaded_toast("Studio"), "Loaded 'Studio' — Undo");
        assert_eq!(
            table.unsaved_changes_prompt(2, "Studio"),
            "You have 2 unsaved changes in 'Studio'"
        );
        assert_eq!(
            table.empty_state_card(0.0),
            "Showing your camera unchanged (0.0 ms effects)"
        );
        assert_eq!(table.layer_count(3, 2), "3 layers (2 on)");
        // Every key must map to a non-empty label except the documented
        // never-raised Linux ProducerNotConnected cell.
        for key in all_keys() {
            assert!(
                !table.get(key).is_empty() || key == StrKey::RemediationProducerNotConnectedLinux,
                "empty label for {key:?}"
            );
        }
    }

    /// Exhaustive-ish key list for the non-empty-label sweep (covers every
    /// variant so a new empty label fails this test).
    fn all_keys() -> Vec<StrKey> {
        use StrKey::*;
        vec![
            CommandFailedTroubleshooting,
            BrowserCacheAdvisory,
            RemediationReadyLinux,
            RemediationReadyMacOs,
            RemediationReadyWindows,
            RemediationPermissionDeniedLinux,
            RemediationPermissionDeniedMacOs,
            RemediationPermissionDeniedWindows,
            RemediationNeedsSystemInstallLinux,
            RemediationNeedsSystemInstallMacOs,
            RemediationNeedsSystemInstallWindows,
            RemediationDeviceBusyLinux,
            RemediationDeviceBusyMacOs,
            RemediationDeviceBusyWindows,
            RemediationDeviceLostLinux,
            RemediationDeviceLostMacOs,
            RemediationDeviceLostWindows,
            RemediationProducerNotConnectedLinux,
            RemediationProducerNotConnectedMacOs,
            RemediationProducerNotConnectedWindows,
            RemediationGpuDeviceLostLinux,
            RemediationGpuDeviceLostMacOs,
            RemediationGpuDeviceLostWindows,
            CtaStart,
            CtaStop,
            CtaStopRetrying,
            TallyPreviewOnly,
            TallyVirtualCameraOn,
            TallyNeedsSystemInstall,
            TallyPermissionDenied,
            TallyCameraBusy,
            TallyDisconnected,
            TallyConnecting,
            BannerRecoveringGpu,
            BannerGpuRecovered,
            ActionReEnableAll,
            ActionReEnableMayCrashAgain,
            SubjectCamera,
            SubjectOutput,
            ActionCopy,
            FeedbackCopied,
            CopyCaption,
            ActionCheckAgain,
            ActionSetUpVirtualCamera,
            LookLabel,
            ActionSave,
            ActionSaveAs,
            ActionRevert,
            ActionRename,
            ActionDelete,
            ActionAddLayer,
            MaxLayersReached,
            RequiresAiMattingM6,
            AnchorForeground,
            AnchorBackground,
            StarterWarmTint,
            StarterAddSticker,
            MenuDuplicate,
            MenuMoveUp,
            MenuMoveDown,
            MenuMoveToTop,
            MenuMoveToBottom,
            MenuMeasureDelta,
            MenuRemove,
            BadgeBundled,
            BadgeUnverified,
            DetailsDisclosure,
            PillTrappedTdr,
            PillMissingPlugin,
            PillDefaultsReset,
            ViewportGuides,
            ViewportCompare,
            MirrorDivergentCaption,
            PlaceholderConnecting,
            PlaceholderNoCamera,
            SectionLayer,
            ControlEnabled,
            ControlLayerOpacity,
            ControlMaskScope,
            ScopeAll,
            ScopeBg,
            ScopeFg,
            ScopeM6Tooltip,
            AdvancedDisclosure,
            FileChoose,
            FileClear,
            FileBuiltinPlaceholder,
            FileUnavailableWarning,
            ActionResetAllDefaults,
            DiagTabTiming,
            DiagTabEngine,
            DiagTabPlugins,
            GatePillOver,
            QuitSaveAndQuit,
            QuitDiscardAndQuit,
            QuitCancel,
        ]
    }
}
