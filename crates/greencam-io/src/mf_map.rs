//! Pure Media Foundation mapping tables (M8/M9 Windows spec §4.1, §5).
//! No `target_os` cfg and no Win32 types so unit tests run on every OS.

use std::borrow::Cow;

use greencam_core::{CaptureReq, DeniedBy, HostError, PermissionState, YuvColorSpace, YuvRange};

use crate::negotiate::{rank_candidates, CaptureModeCandidate};
use crate::RawCaptureFormat;

/// Windows `PermissionDenied` remediation, verbatim from
/// `docs/design/01-io-portability.md` §6 (spec §5.2).
pub const WINDOWS_CAMERA_PERMISSION_REMEDIATION: &str =
    "Turn on Settings › Privacy & security › Camera › Let desktop apps access your camera.";

/// `MFVideoFormat_NV12` (`{3231564E-0000-0010-8000-00AA00389B71}`).
pub const MF_SUBTYPE_NV12: u128 = 0x3231_564e_0000_0010_8000_00aa_0038_9b71;
/// `MFVideoFormat_YUY2` (`{32595559-0000-0010-8000-00AA00389B71}`).
pub const MF_SUBTYPE_YUY2: u128 = 0x3259_5559_0000_0010_8000_00aa_0038_9b71;
/// `MFVideoFormat_RGB32` (`{00000016-0000-0010-8000-00AA00389B71}`).
pub const MF_SUBTYPE_RGB32: u128 = 0x0000_0016_0000_0010_8000_00aa_0038_9b71;
/// `MFVideoFormat_ARGB32` (`{00000015-0000-0010-8000-00AA00389B71}`).
pub const MF_SUBTYPE_ARGB32: u128 = 0x0000_0015_0000_0010_8000_00aa_0038_9b71;
/// `MFVideoFormat_MJPG` (`{47504A4D-0000-0010-8000-00AA00389B71}`).
pub const MF_SUBTYPE_MJPG: u128 = 0x4750_4a4d_0000_0010_8000_00aa_0038_9b71;

/// `MFNominalRange_Unknown` (`0`).
pub const MF_NOMINAL_RANGE_UNKNOWN: u32 = 0;
/// `MFNominalRange_0_255` / `MFNominalRange_Normal` (`1`).
pub const MF_NOMINAL_RANGE_0_255: u32 = 1;
/// `MFNominalRange_16_235` / `MFNominalRange_Wide` (`2`).
pub const MF_NOMINAL_RANGE_16_235: u32 = 2;

/// `E_ACCESSDENIED` (`0x80070005`).
pub const HRESULT_E_ACCESSDENIED: i32 = 0x8007_0005_u32 as i32;
/// `HRESULT_FROM_WIN32(ERROR_SHARING_VIOLATION)` (`0x80070020`).
pub const HRESULT_ERROR_SHARING_VIOLATION: i32 = 0x8007_0020_u32 as i32;
/// `MF_E_HW_MFT_FAILED_START_STREAMING` (`0xC00D3704`).
pub const HRESULT_MF_E_HW_MFT_FAILED_START_STREAMING: i32 = 0xC00D_3704_u32 as i32;
/// `MF_E_VIDEO_RECORDING_DEVICE_INVALIDATED` (`0xC00D3EA2`).
pub const HRESULT_MF_E_VIDEO_RECORDING_DEVICE_INVALIDATED: i32 = 0xC00D_3EA2_u32 as i32;
/// `MF_E_END_OF_STREAM` (`0xC00D3E84`). Note: Windows SDK 10.0.26100.0
/// `Mferror.h` and `windows 0.62.2` define `MF_E_END_OF_STREAM`, not
/// `MF_E_END_OF_SEGMENT`.
pub const HRESULT_MF_E_END_OF_STREAM: i32 = 0xC00D_3E84_u32 as i32;
/// `MF_E_SHUTDOWN` (`0xC00D3E85`).
pub const HRESULT_MF_E_SHUTDOWN: i32 = 0xC00D_3E85_u32 as i32;

/// Group Policy `LetAppsAccessCamera` Force Deny value (`2`).
pub const POLICY_LET_APPS_ACCESS_CAMERA_DENY: u32 = 2;

/// Registry paths queried by the read-only permission probe (spec §5.2).
pub const POLICY_KEY_PATH: &str = r"SOFTWARE\Policies\Microsoft\Windows\AppPrivacy";
pub const POLICY_VALUE_NAME: &str = "LetAppsAccessCamera";
pub const CONSENT_WEBCAM_KEY_PATH: &str =
    r"SOFTWARE\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\webcam";
pub const CONSENT_WEBCAM_NON_PACKAGED_KEY_PATH: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\webcam\NonPackaged";
pub const CONSENT_VALUE_NAME: &str = "Value";

/// Insider per-app camera prompt string (pending build 26340.x+ verification;
/// spec §5.2). Standard Windows 11 uses `"Allow"` / `"Deny"`.
const INSIDER_PROMPT_VALUE: &str = "Prompt";

/// Maps a Media Foundation video subtype GUID (`u128` matching
/// `windows::core::GUID::to_u128`) to a supported [`RawCaptureFormat`].
/// Unsupported formats (including IR/depth `L8`/`D16`) return `None`.
pub const fn raw_format_from_mf_subtype(guid: u128) -> Option<RawCaptureFormat> {
    match guid {
        MF_SUBTYPE_NV12 => Some(RawCaptureFormat::Nv12),
        MF_SUBTYPE_YUY2 => Some(RawCaptureFormat::Yuyv),
        MF_SUBTYPE_RGB32 | MF_SUBTYPE_ARGB32 => Some(RawCaptureFormat::Rgb32),
        MF_SUBTYPE_MJPG => Some(RawCaptureFormat::Mjpg),
        _ => None,
    }
}

/// Maps a [`RawCaptureFormat`] to its canonical Media Foundation subtype GUID.
pub const fn mf_subtype_from_raw_format(format: RawCaptureFormat) -> Option<u128> {
    match format {
        RawCaptureFormat::Nv12 => Some(MF_SUBTYPE_NV12),
        RawCaptureFormat::Yuyv => Some(MF_SUBTYPE_YUY2),
        RawCaptureFormat::Rgb32 => Some(MF_SUBTYPE_RGB32),
        RawCaptureFormat::Mjpg => Some(MF_SUBTYPE_MJPG),
        RawCaptureFormat::Rgba8 | RawCaptureFormat::Fmt420v | RawCaptureFormat::Fmt420y => None,
    }
}

/// Converts a 16-byte Windows mixed-endian GUID (`Data1` LE, `Data2` LE,
/// `Data3` LE, `Data4` raw) into the `u128` representation used by
/// `windows::core::GUID::to_u128`.
pub const fn guid_bytes_to_u128(bytes: [u8; 16]) -> u128 {
    let data1 = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let data2 = u16::from_le_bytes([bytes[4], bytes[5]]);
    let data3 = u16::from_le_bytes([bytes[6], bytes[7]]);
    let data4 = u64::from_be_bytes([
        bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15],
    ]);
    ((data1 as u128) << 96) | ((data2 as u128) << 80) | ((data3 as u128) << 64) | (data4 as u128)
}

/// Converts a `u128` GUID into the 16-byte Windows mixed-endian GUID layout.
pub const fn u128_to_guid_bytes(guid: u128) -> [u8; 16] {
    let d1 = ((guid >> 96) as u32).to_le_bytes();
    let d2 = (((guid >> 80) & 0xffff) as u16).to_le_bytes();
    let d3 = (((guid >> 64) & 0xffff) as u16).to_le_bytes();
    let d4 = (guid as u64).to_be_bytes();
    [
        d1[0], d1[1], d1[2], d1[3], d2[0], d2[1], d3[0], d3[1], d4[0], d4[1], d4[2], d4[3], d4[4],
        d4[5], d4[6], d4[7],
    ]
}

/// Maps `MF_MT_VIDEO_NOMINAL_RANGE` to [`YuvRange`] (spec §5.3:
/// `MFNominalRange_0_255` -> `Full`, else `Limited`).
pub const fn yuv_range_from_mf_nominal_range(nominal_range: Option<u32>) -> YuvRange {
    match nominal_range {
        Some(MF_NOMINAL_RANGE_0_255) => YuvRange::Full,
        _ => YuvRange::Limited,
    }
}

/// Builds the pipeline [`YuvColorSpace`] for a Media Foundation video stream
/// from its `MF_MT_VIDEO_NOMINAL_RANGE` attribute and frame height.
pub const fn color_space_for_mf(nominal_range: Option<u32>, height: u32) -> YuvColorSpace {
    let base = YuvColorSpace::for_raw_yuv(height);
    YuvColorSpace {
        range: yuv_range_from_mf_nominal_range(nominal_range),
        matrix: base.matrix,
    }
}

/// Converts Media Foundation 100-ns presentation timestamps to nanoseconds.
/// Returns `None` for negative timestamps or `u64` overflow.
pub const fn pts_100ns_to_ns(pts_100ns: i64) -> Option<u64> {
    if pts_100ns < 0 {
        return None;
    }
    (pts_100ns as u64).checked_mul(100)
}

/// Converts Media Foundation 100-ns ticks to nanoseconds, clamping negative
/// ticks to `0` (`ticks.max(0).checked_mul(100)`; spec §5.1).
pub const fn pts_100ns_to_ns_clamped(ticks: i64) -> Option<u64> {
    let clamped = if ticks < 0 { 0_u64 } else { ticks as u64 };
    clamped.checked_mul(100)
}

/// Maps a Media Foundation / Win32 `HRESULT` to the OS-blind [`HostError`].
/// No raw `HRESULT` crosses the `greencam-io` seam (spec §5.1).
pub const fn host_error_for_hresult(hr: i32) -> HostError {
    match hr {
        HRESULT_E_ACCESSDENIED => HostError::PermissionDenied {
            denied_by: DeniedBy::Consent,
            remediation: Cow::Borrowed(WINDOWS_CAMERA_PERMISSION_REMEDIATION),
        },
        HRESULT_MF_E_HW_MFT_FAILED_START_STREAMING | HRESULT_ERROR_SHARING_VIOLATION => {
            HostError::DeviceBusy
        }
        HRESULT_MF_E_VIDEO_RECORDING_DEVICE_INVALIDATED
        | HRESULT_MF_E_END_OF_STREAM
        | HRESULT_MF_E_SHUTDOWN => HostError::DeviceLost,
        _ => HostError::DeviceLost,
    }
}

/// Returns `true` when a ConsentStore string matches `"Deny"` (trimmed, ASCII
/// case-insensitive).
fn is_consent_deny(value: Option<&str>) -> bool {
    value.is_some_and(|s| s.trim().eq_ignore_ascii_case("Deny"))
}

/// Returns `true` when a ConsentStore string matches `"Allow"` (trimmed, ASCII
/// case-insensitive).
fn is_consent_allow(value: Option<&str>) -> bool {
    value.is_some_and(|s| s.trim().eq_ignore_ascii_case("Allow"))
}

/// Returns `true` when a ConsentStore string matches the Insider per-app
/// prompt value (spec §5.2; pending build 26340.x+ verification).
pub fn is_insider_prompt_value(value: Option<&str>) -> bool {
    value.is_some_and(|s| s.trim().eq_ignore_ascii_case(INSIDER_PROMPT_VALUE))
}

/// Pure Group Policy + ConsentStore permission evaluation (spec §5.2):
/// 1. `HKLM\...\AppPrivacy\LetAppsAccessCamera == 2` -> `Denied(Policy)`
/// 2. Any `"Deny"` across HKLM/HKCU/NonPackaged -> `Denied(Consent)`
/// 3. Insider per-app prompt string -> `Unknown`
/// 4. `"Allow"` (NonPackaged, or HKCU/HKLM when NonPackaged is absent) -> `Granted`
/// 5. Missing/unrecognized -> `Unknown`
pub fn consent_permission_state(
    policy_let_apps_access_camera: Option<u32>,
    hklm_webcam_value: Option<&str>,
    hkcu_webcam_value: Option<&str>,
    hkcu_non_packaged_value: Option<&str>,
) -> PermissionState {
    if policy_let_apps_access_camera == Some(POLICY_LET_APPS_ACCESS_CAMERA_DENY) {
        return PermissionState::Denied(DeniedBy::Policy);
    }
    if is_consent_deny(hklm_webcam_value)
        || is_consent_deny(hkcu_webcam_value)
        || is_consent_deny(hkcu_non_packaged_value)
    {
        return PermissionState::Denied(DeniedBy::Consent);
    }
    if is_insider_prompt_value(hklm_webcam_value)
        || is_insider_prompt_value(hkcu_webcam_value)
        || is_insider_prompt_value(hkcu_non_packaged_value)
    {
        return PermissionState::Unknown;
    }
    if is_consent_allow(hkcu_non_packaged_value)
        || (hkcu_non_packaged_value.is_none()
            && (is_consent_allow(hkcu_webcam_value) || is_consent_allow(hklm_webcam_value)))
    {
        return PermissionState::Granted;
    }
    PermissionState::Unknown
}

/// Returns `true` only when ConsentStore reports the Insider per-app prompt
/// value and no higher-precedence policy/consent denial applies (spec §5.2).
pub fn capture_open_may_prompt_from_values(
    policy_let_apps_access_camera: Option<u32>,
    hklm_webcam_value: Option<&str>,
    hkcu_webcam_value: Option<&str>,
    hkcu_non_packaged_value: Option<&str>,
) -> bool {
    if policy_let_apps_access_camera == Some(POLICY_LET_APPS_ACCESS_CAMERA_DENY)
        || is_consent_deny(hklm_webcam_value)
        || is_consent_deny(hkcu_webcam_value)
        || is_consent_deny(hkcu_non_packaged_value)
    {
        return false;
    }
    is_insider_prompt_value(hklm_webcam_value)
        || is_insider_prompt_value(hkcu_webcam_value)
        || is_insider_prompt_value(hkcu_non_packaged_value)
}

/// One supported native media type enumerated from `IMFMediaSource` before
/// `IMFSourceReader` creation (spec §5.1).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MfNativeMode {
    pub stream_index: u32,
    pub type_index: u32,
    pub format: RawCaptureFormat,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// Signed `MF_MT_DEFAULT_STRIDE` (negative indicates bottom-up `Rgb32`).
    pub default_stride: i32,
    pub nominal_range: Option<u32>,
}

/// Ranks enumerated native modes with [`negotiate::rank_candidates`] (AM-33)
/// and returns the highest-ranked mode, if any.
pub fn pick_mode(req: &CaptureReq, modes: &[MfNativeMode]) -> Option<MfNativeMode> {
    if modes.is_empty() {
        return None;
    }
    let candidates: Vec<CaptureModeCandidate> = modes
        .iter()
        .map(|mode| CaptureModeCandidate {
            format: mode.format,
            width: mode.width,
            height: mode.height,
            fps: mode.fps,
        })
        .collect();
    let best = rank_candidates(req, &candidates).into_iter().next()?;
    modes.iter().copied().find(|mode| {
        mode.format == best.format
            && mode.width == best.width
            && mode.height == best.height
            && mode.fps == best.fps
    })
}

/// Converts a Media Foundation packed `MF_MT_FRAME_RATE` (`(num << 32) | den`)
/// into rounded integer FPS. Returns `0` when `den == 0`.
pub const fn frame_rate_ratio_to_fps(numerator: u32, denominator: u32) -> u32 {
    if denominator == 0 {
        return 0;
    }
    let num = numerator as u64;
    let den = denominator as u64;
    ((num + den / 2) / den) as u32
}

#[cfg(test)]
mod tests {
    use greencam_core::{
        CaptureReq, DeniedBy, FrameFormat, HostError, PermissionState, YuvMatrix, YuvRange,
    };

    use super::*;

    #[test]
    fn pts_100ns_converts_valid_and_rejects_invalid() {
        assert_eq!(pts_100ns_to_ns(0), Some(0));
        assert_eq!(pts_100ns_to_ns(333_333), Some(33_333_300));
        assert_eq!(pts_100ns_to_ns(-1), None);
        assert_eq!(pts_100ns_to_ns(i64::MAX), None);
    }

    #[test]
    fn pts_100ns_clamped_clamps_negatives_and_checks_overflow() {
        assert_eq!(pts_100ns_to_ns_clamped(-500), Some(0));
        assert_eq!(pts_100ns_to_ns_clamped(0), Some(0));
        assert_eq!(pts_100ns_to_ns_clamped(166_667), Some(16_666_700));
        assert_eq!(pts_100ns_to_ns_clamped(i64::MAX), None);
    }

    #[test]
    fn mf_subtype_guid_round_trip_and_filtering() {
        assert_eq!(
            raw_format_from_mf_subtype(MF_SUBTYPE_NV12),
            Some(RawCaptureFormat::Nv12)
        );
        assert_eq!(
            raw_format_from_mf_subtype(MF_SUBTYPE_YUY2),
            Some(RawCaptureFormat::Yuyv)
        );
        assert_eq!(
            raw_format_from_mf_subtype(MF_SUBTYPE_RGB32),
            Some(RawCaptureFormat::Rgb32)
        );
        assert_eq!(
            raw_format_from_mf_subtype(MF_SUBTYPE_ARGB32),
            Some(RawCaptureFormat::Rgb32)
        );
        assert_eq!(
            raw_format_from_mf_subtype(MF_SUBTYPE_MJPG),
            Some(RawCaptureFormat::Mjpg)
        );
        // IR/depth L8 (`0x3230_304c`...) and arbitrary GUIDs are rejected.
        assert_eq!(
            raw_format_from_mf_subtype(0x0000_0032_0000_0010_8000_00aa_0038_9b71),
            None
        );

        assert_eq!(
            mf_subtype_from_raw_format(RawCaptureFormat::Nv12),
            Some(MF_SUBTYPE_NV12)
        );
        assert_eq!(
            mf_subtype_from_raw_format(RawCaptureFormat::Yuyv),
            Some(MF_SUBTYPE_YUY2)
        );
        assert_eq!(
            mf_subtype_from_raw_format(RawCaptureFormat::Rgb32),
            Some(MF_SUBTYPE_RGB32)
        );
        assert_eq!(
            mf_subtype_from_raw_format(RawCaptureFormat::Mjpg),
            Some(MF_SUBTYPE_MJPG)
        );
        assert_eq!(mf_subtype_from_raw_format(RawCaptureFormat::Rgba8), None);
        assert_eq!(mf_subtype_from_raw_format(RawCaptureFormat::Fmt420v), None);
        assert_eq!(mf_subtype_from_raw_format(RawCaptureFormat::Fmt420y), None);

        for guid in [
            MF_SUBTYPE_NV12,
            MF_SUBTYPE_YUY2,
            MF_SUBTYPE_RGB32,
            MF_SUBTYPE_ARGB32,
            MF_SUBTYPE_MJPG,
        ] {
            assert_eq!(guid_bytes_to_u128(u128_to_guid_bytes(guid)), guid);
        }
        // Verify NV12 little-endian FourCC prefix ("NV12" = [0x4e, 0x56, 0x31, 0x32]).
        assert_eq!(&u128_to_guid_bytes(MF_SUBTYPE_NV12)[0..4], b"NV12");
        assert_eq!(&u128_to_guid_bytes(MF_SUBTYPE_YUY2)[0..4], b"YUY2");
        assert_eq!(&u128_to_guid_bytes(MF_SUBTYPE_MJPG)[0..4], b"MJPG");
    }

    #[test]
    fn nominal_range_and_color_space_mapping() {
        assert_eq!(
            yuv_range_from_mf_nominal_range(Some(MF_NOMINAL_RANGE_0_255)),
            YuvRange::Full
        );
        assert_eq!(
            yuv_range_from_mf_nominal_range(Some(MF_NOMINAL_RANGE_16_235)),
            YuvRange::Limited
        );
        assert_eq!(
            yuv_range_from_mf_nominal_range(Some(MF_NOMINAL_RANGE_UNKNOWN)),
            YuvRange::Limited
        );
        assert_eq!(yuv_range_from_mf_nominal_range(None), YuvRange::Limited);

        let hd_full = color_space_for_mf(Some(MF_NOMINAL_RANGE_0_255), 1080);
        assert_eq!(hd_full.range, YuvRange::Full);
        assert_eq!(hd_full.matrix, YuvMatrix::Bt709);

        let sd_limited = color_space_for_mf(None, 480);
        assert_eq!(sd_limited.range, YuvRange::Limited);
        assert_eq!(sd_limited.matrix, YuvMatrix::Bt601);
    }

    #[test]
    fn hresult_maps_to_os_blind_host_error() {
        assert_eq!(
            host_error_for_hresult(HRESULT_E_ACCESSDENIED),
            HostError::PermissionDenied {
                denied_by: DeniedBy::Consent,
                remediation: Cow::Borrowed(WINDOWS_CAMERA_PERMISSION_REMEDIATION),
            }
        );
        assert_eq!(
            host_error_for_hresult(HRESULT_MF_E_HW_MFT_FAILED_START_STREAMING),
            HostError::DeviceBusy
        );
        assert_eq!(
            host_error_for_hresult(HRESULT_ERROR_SHARING_VIOLATION),
            HostError::DeviceBusy
        );
        assert_eq!(
            host_error_for_hresult(HRESULT_MF_E_VIDEO_RECORDING_DEVICE_INVALIDATED),
            HostError::DeviceLost
        );
        assert_eq!(
            host_error_for_hresult(HRESULT_MF_E_END_OF_STREAM),
            HostError::DeviceLost
        );
        assert_eq!(
            host_error_for_hresult(HRESULT_MF_E_SHUTDOWN),
            HostError::DeviceLost
        );
        assert_eq!(
            host_error_for_hresult(0x8000_4005_u32 as i32),
            HostError::DeviceLost
        );
    }

    #[test]
    fn consent_store_and_policy_precedence() {
        // Group Policy Force Deny overrides everything.
        assert_eq!(
            consent_permission_state(
                Some(POLICY_LET_APPS_ACCESS_CAMERA_DENY),
                Some("Allow"),
                Some("Allow"),
                Some("Allow"),
            ),
            PermissionState::Denied(DeniedBy::Policy)
        );
        assert!(!capture_open_may_prompt_from_values(
            Some(POLICY_LET_APPS_ACCESS_CAMERA_DENY),
            Some("Prompt"),
            Some("Prompt"),
            Some("Prompt"),
        ));

        // Any explicit Deny returns Denied(Consent).
        assert_eq!(
            consent_permission_state(Some(0), Some("Deny"), Some("Allow"), Some("Allow")),
            PermissionState::Denied(DeniedBy::Consent)
        );
        assert_eq!(
            consent_permission_state(None, Some("Allow"), Some("Deny"), Some("Allow")),
            PermissionState::Denied(DeniedBy::Consent)
        );
        assert_eq!(
            consent_permission_state(None, Some("Allow"), Some("Allow"), Some(" deny ")),
            PermissionState::Denied(DeniedBy::Consent)
        );

        // Insider per-app prompt maps to Unknown and enables capture_open_may_prompt.
        assert_eq!(
            consent_permission_state(None, Some("Allow"), Some("Allow"), Some("Prompt")),
            PermissionState::Unknown
        );
        assert!(capture_open_may_prompt_from_values(
            None,
            Some("Allow"),
            Some("Allow"),
            Some("Prompt"),
        ));

        // Standard Allow grants access and does not prompt.
        assert_eq!(
            consent_permission_state(None, Some("Allow"), Some("Allow"), Some("Allow")),
            PermissionState::Granted
        );
        assert_eq!(
            consent_permission_state(None, None, Some("Allow"), None),
            PermissionState::Granted
        );
        assert_eq!(
            consent_permission_state(None, Some("Allow"), None, None),
            PermissionState::Granted
        );
        assert!(!capture_open_may_prompt_from_values(
            None,
            Some("Allow"),
            Some("Allow"),
            Some("Allow"),
        ));

        // Missing or unrecognized keys return Unknown and do not prompt.
        assert_eq!(
            consent_permission_state(None, None, None, None),
            PermissionState::Unknown
        );
        assert_eq!(
            consent_permission_state(Some(1), Some("Maybe"), None, None),
            PermissionState::Unknown
        );
        assert!(!capture_open_may_prompt_from_values(None, None, None, None));
    }

    #[test]
    fn pick_mode_uses_negotiate_ranking() {
        let modes = [
            MfNativeMode {
                stream_index: 0,
                type_index: 0,
                format: RawCaptureFormat::Yuyv,
                width: 1920,
                height: 1080,
                fps: 5,
                default_stride: 3840,
                nominal_range: None,
            },
            MfNativeMode {
                stream_index: 0,
                type_index: 1,
                format: RawCaptureFormat::Mjpg,
                width: 1920,
                height: 1080,
                fps: 30,
                default_stride: 0,
                nominal_range: Some(MF_NOMINAL_RANGE_0_255),
            },
            MfNativeMode {
                stream_index: 0,
                type_index: 2,
                format: RawCaptureFormat::Nv12,
                width: 1920,
                height: 1080,
                fps: 30,
                default_stride: 1920,
                nominal_range: Some(MF_NOMINAL_RANGE_16_235),
            },
        ];
        let req = CaptureReq {
            device_id: None,
            width: 1920,
            height: 1080,
            fps: 30,
            preferred_formats: vec![FrameFormat::Nv12, FrameFormat::Yuyv],
            prefer_mjpg: false,
        };
        assert_eq!(pick_mode(&req, &modes), Some(modes[2]));

        let mut req_mjpg = req;
        req_mjpg.prefer_mjpg = true;
        assert_eq!(pick_mode(&req_mjpg, &modes), Some(modes[1]));
        assert_eq!(pick_mode(&req_mjpg, &[]), None);
    }

    #[test]
    fn frame_rate_ratio_rounds_ntsc_rates() {
        assert_eq!(frame_rate_ratio_to_fps(30, 1), 30);
        assert_eq!(frame_rate_ratio_to_fps(30_000, 1_001), 30);
        assert_eq!(frame_rate_ratio_to_fps(60_000, 1_001), 60);
        assert_eq!(frame_rate_ratio_to_fps(30, 0), 0);
    }
}
