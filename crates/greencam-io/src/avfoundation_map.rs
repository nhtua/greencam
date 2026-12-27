//! Pure AVFoundation mapping tables and the one-slot frame mailbox
//! (M8 spec §5.1–§5.3). No `target_os` cfg and no Objective-C types: the
//! macOS capture backend (`macos/capture.rs`, `macos/permission.rs`) feeds
//! raw values in, and the unit tests run on every OS (spec §4.1).

use std::borrow::Cow;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError, TryLockError};

use greencam_core::{CaptureReq, DeniedBy, HostError, PermissionState};

use crate::negotiate::{
    clamp_fps_to_range, interval_to_fps_range, rank_candidates, CaptureModeCandidate,
};
use crate::RawCaptureFormat;

/// `kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange` (`'420v'`).
pub(crate) const FOURCC_420V: u32 = u32::from_be_bytes(*b"420v");
/// `kCVPixelFormatType_420YpCbCr8BiPlanarFullRange` (`'420f'`).
pub(crate) const FOURCC_420F: u32 = u32::from_be_bytes(*b"420f");

/// macOS `PermissionDenied` remediation, verbatim from
/// `docs/design/01-io-portability.md` §6.
pub(crate) const MACOS_CAMERA_PERMISSION_REMEDIATION: &str = "Camera access denied — approve GreenCam in System Settings › Privacy & Security › Camera (macOS 13+; macOS 12 and earlier: Security & Privacy › Privacy › Camera), then relaunch.";

/// `AVAuthorizationStatus` raw values (`AVCaptureDevice.h`).
const AV_AUTH_NOT_DETERMINED: isize = 0;
const AV_AUTH_RESTRICTED: isize = 1;
const AV_AUTH_DENIED: isize = 2;
const AV_AUTH_AUTHORIZED: isize = 3;

/// `AVError` codes the capture open can return (`AVError.h`).
const AV_ERROR_DEVICE_ALREADY_USED_BY_ANOTHER_SESSION: isize = -11804;
const AV_ERROR_DEVICE_IN_USE_BY_ANOTHER_APPLICATION: isize = -11815;
const AV_ERROR_APPLICATION_IS_NOT_AUTHORIZED: isize = -11836;
const AV_ERROR_APPLICATION_IS_NOT_AUTHORIZED_TO_USE_DEVICE: isize = -11852;

/// `kCMTimeFlags_Valid`.
const CM_TIME_FLAGS_VALID: u32 = 1;

/// Native device subtype → `RawCaptureFormat` (spec §5.3): `420f` is
/// `Fmt420y`; `420v` and every other subtype (`yuvs`, `2vuy`, `dmb1`) is
/// requested as `420v`, which AVFoundation converts to.
pub(crate) const fn raw_format_for_fourcc(fourcc: u32) -> RawCaptureFormat {
    match fourcc {
        FOURCC_420F => RawCaptureFormat::Fmt420y,
        _ => RawCaptureFormat::Fmt420v,
    }
}

/// Output pixel format (`kCVPixelBufferPixelFormatTypeKey`) for a macOS
/// raw format; `None` for formats AVFoundation is never asked for.
pub(crate) const fn fourcc_for_raw_format(format: RawCaptureFormat) -> Option<u32> {
    match format {
        RawCaptureFormat::Fmt420v => Some(FOURCC_420V),
        RawCaptureFormat::Fmt420y => Some(FOURCC_420F),
        RawCaptureFormat::Yuyv
        | RawCaptureFormat::Nv12
        | RawCaptureFormat::Mjpg
        | RawCaptureFormat::Rgba8 => None,
    }
}

/// `AVAuthorizationStatus` → `PermissionState` (spec §5.2).
pub(crate) const fn permission_from_authorization_status(status: isize) -> PermissionState {
    match status {
        AV_AUTH_AUTHORIZED => PermissionState::Granted,
        AV_AUTH_DENIED => PermissionState::Denied(DeniedBy::Tcc),
        AV_AUTH_RESTRICTED => PermissionState::Denied(DeniedBy::Policy),
        AV_AUTH_NOT_DETERMINED => PermissionState::Unknown,
        _ => PermissionState::Unknown,
    }
}

/// `HostError::PermissionDenied` with the macOS remediation text.
pub(crate) const fn permission_denied(denied_by: DeniedBy) -> HostError {
    HostError::PermissionDenied {
        denied_by,
        remediation: Cow::Borrowed(MACOS_CAMERA_PERMISSION_REMEDIATION),
    }
}

/// Whether `open` may proceed after the permission step. `Unknown` here
/// means the request was not answered in time: treated as a TCC denial.
pub(crate) const fn permission_gate(state: PermissionState) -> Result<(), HostError> {
    match state {
        PermissionState::Granted | PermissionState::NotRequired => Ok(()),
        PermissionState::Denied(denied_by) => Err(permission_denied(denied_by)),
        PermissionState::Unknown => Err(permission_denied(DeniedBy::Tcc)),
    }
}

/// `NSError.code` from an AVFoundation capture call → `HostError` (§9.5).
pub(crate) const fn host_error_for_av_error(code: isize) -> HostError {
    match code {
        AV_ERROR_DEVICE_ALREADY_USED_BY_ANOTHER_SESSION
        | AV_ERROR_DEVICE_IN_USE_BY_ANOTHER_APPLICATION => HostError::DeviceBusy,
        AV_ERROR_APPLICATION_IS_NOT_AUTHORIZED
        | AV_ERROR_APPLICATION_IS_NOT_AUTHORIZED_TO_USE_DEVICE => permission_denied(DeniedBy::Tcc),
        _ => HostError::DeviceLost,
    }
}

/// `CMTime` → nanoseconds. `None` when invalid, negative, or a
/// non-positive timescale.
pub(crate) fn cmtime_to_ns(value: i64, timescale: i32, flags: u32) -> Option<u64> {
    if flags & CM_TIME_FLAGS_VALID == 0 || timescale <= 0 || value < 0 {
        return None;
    }
    let ns = i128::from(value) * 1_000_000_000 / i128::from(timescale);
    u64::try_from(ns).ok()
}

/// A `CMTime` duration as `(value, timescale)`.
pub(crate) type CmDuration = (i64, i32);

/// One `AVCaptureDeviceFormat` × `AVFrameRateRange` pair.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct NativeMode {
    /// Index into `AVCaptureDevice.formats`.
    pub format_index: usize,
    pub width: i32,
    pub height: i32,
    /// `CMFormatDescriptionGetMediaSubType`.
    pub fourcc: u32,
    /// Range `minFrameDuration` (fastest rate).
    pub min_duration: CmDuration,
    /// Range `maxFrameDuration` (slowest rate).
    pub max_duration: CmDuration,
}

/// A negotiable mode: the ranking candidate plus how to configure it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ModeChoice {
    pub candidate: CaptureModeCandidate,
    pub format_index: usize,
    /// Value for both `activeVideoMinFrameDuration` and `…MaxFrameDuration`.
    pub frame_duration: CmDuration,
}

/// `1/fps` when it lies inside `[min_duration, max_duration]`, else the
/// range's `min_duration`: an out-of-range duration makes AVFoundation throw.
pub(crate) fn frame_duration_for(
    fps: u32,
    min_duration: CmDuration,
    max_duration: CmDuration,
) -> CmDuration {
    let fits = || -> Option<bool> {
        let (min_v, min_ts) = min_duration;
        let (max_v, max_ts) = max_duration;
        if fps == 0 || min_ts <= 0 || max_ts <= 0 {
            return Some(false);
        }
        let fps = i128::from(fps);
        // min_v/min_ts <= 1/fps <= max_v/max_ts
        let lower = i128::from(min_v).checked_mul(fps)? <= i128::from(min_ts);
        let upper = i128::from(max_ts) <= i128::from(max_v).checked_mul(fps)?;
        Some(lower && upper)
    };
    if fits().unwrap_or(false) {
        (1, i32::try_from(fps).unwrap_or(i32::MAX))
    } else {
        min_duration
    }
}

/// Native modes → ranking candidates (spec §5.2 "Modes"): fps range from the
/// range's durations (`interval_to_fps_range`), `req_fps` clamped into it.
/// `420v` candidates are listed before `420f`, so rank ties pick `420v`.
pub(crate) fn mode_choices(modes: &[NativeMode], req_fps: u32) -> Vec<ModeChoice> {
    let mut choices: Vec<ModeChoice> = modes
        .iter()
        .filter_map(|mode| {
            let width = u32::try_from(mode.width).ok().filter(|w| *w > 0)?;
            let height = u32::try_from(mode.height).ok().filter(|h| *h > 0)?;
            let (min_fps, max_fps) = interval_to_fps_range(
                u32::try_from(mode.min_duration.0).ok()?,
                u32::try_from(mode.min_duration.1).ok()?,
                u32::try_from(mode.max_duration.0).ok()?,
                u32::try_from(mode.max_duration.1).ok()?,
            )?;
            let fps = clamp_fps_to_range(req_fps, min_fps, max_fps);
            Some(ModeChoice {
                candidate: CaptureModeCandidate {
                    format: raw_format_for_fourcc(mode.fourcc),
                    width,
                    height,
                    fps,
                },
                format_index: mode.format_index,
                frame_duration: frame_duration_for(fps, mode.min_duration, mode.max_duration),
            })
        })
        .collect();
    choices.sort_by_key(|choice| choice.candidate.format != RawCaptureFormat::Fmt420v);
    choices
}

/// Best mode for `req` by the shared AM-33 ranking; `None` when empty.
pub(crate) fn pick_mode(req: &CaptureReq, choices: &[ModeChoice]) -> Option<ModeChoice> {
    let candidates: Vec<CaptureModeCandidate> =
        choices.iter().map(|choice| choice.candidate).collect();
    let best = *rank_candidates(req, &candidates).first()?;
    choices
        .iter()
        .copied()
        .find(|choice| choice.candidate == best)
}

/// One-slot newest-frame mailbox (spec §5.1). The producer (`store`)
/// replaces the held frame and counts the replaced one as stale; the
/// consumer (`try_take`) never blocks. No allocation after `new`.
pub(crate) struct LatestFrameSlot<T> {
    slot: Mutex<Option<(T, u64)>>,
    dropped_stale_frames: AtomicU64,
}

impl<T> LatestFrameSlot<T> {
    pub(crate) const fn new() -> Self {
        Self {
            slot: Mutex::new(None),
            dropped_stale_frames: AtomicU64::new(0),
        }
    }

    /// Stores the newest frame. The replaced frame is dropped after the
    /// lock is released and counted in `dropped_stale_frames`.
    pub(crate) fn store(&self, frame: T, pts_ns: u64) {
        let replaced = {
            let mut slot = self.slot.lock().unwrap_or_else(PoisonError::into_inner);
            slot.replace((frame, pts_ns))
        };
        if replaced.is_some() {
            self.dropped_stale_frames.fetch_add(1, Ordering::Relaxed);
        }
        drop(replaced);
    }

    /// Takes the held frame; `None` when empty or the producer holds the
    /// lock right now. Never blocks.
    pub(crate) fn try_take(&self) -> Option<(T, u64)> {
        match self.slot.try_lock() {
            Ok(mut slot) => slot.take(),
            Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner().take(),
            Err(TryLockError::WouldBlock) => None,
        }
    }

    /// Empties the slot (shutdown), waiting for the lock.
    pub(crate) fn clear(&self) {
        let held = self
            .slot
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        drop(held);
    }

    /// Frames replaced before a consumer took them.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn dropped_stale_frames(&self) -> u64 {
        self.dropped_stale_frames.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use greencam_core::FrameFormat;

    use super::*;

    fn req(width: u32, height: u32, fps: u32) -> CaptureReq {
        CaptureReq {
            device_id: None,
            width,
            height,
            fps,
            preferred_formats: vec![FrameFormat::Nv12],
            prefer_mjpg: false,
        }
    }

    fn mode(format_index: usize, width: i32, height: i32, fourcc: u32, rate: i32) -> NativeMode {
        NativeMode {
            format_index,
            width,
            height,
            fourcc,
            min_duration: (1, rate),
            max_duration: (1, 1),
        }
    }

    #[test]
    fn fourcc_constants_match_core_video() {
        assert_eq!(FOURCC_420V, 0x3432_3076);
        assert_eq!(FOURCC_420F, 0x3432_3066);
    }

    #[test]
    fn native_subtypes_map_per_spec_5_3() {
        assert_eq!(
            raw_format_for_fourcc(FOURCC_420V),
            RawCaptureFormat::Fmt420v
        );
        assert_eq!(
            raw_format_for_fourcc(FOURCC_420F),
            RawCaptureFormat::Fmt420y
        );
        for other in [*b"yuvs", *b"2vuy", *b"dmb1"] {
            assert_eq!(
                raw_format_for_fourcc(u32::from_be_bytes(other)),
                RawCaptureFormat::Fmt420v
            );
        }
    }

    #[test]
    fn output_fourcc_round_trips_and_ingests_as_nv12() {
        for raw in [RawCaptureFormat::Fmt420v, RawCaptureFormat::Fmt420y] {
            let fourcc = fourcc_for_raw_format(raw).expect("macOS format has a fourcc");
            assert_eq!(raw_format_for_fourcc(fourcc), raw);
            assert_eq!(raw.ingest_encoding(), Some(crate::IngestEncoding::Nv12));
        }
        for raw in [
            RawCaptureFormat::Yuyv,
            RawCaptureFormat::Nv12,
            RawCaptureFormat::Mjpg,
            RawCaptureFormat::Rgba8,
        ] {
            assert_eq!(fourcc_for_raw_format(raw), None);
        }
    }

    #[test]
    fn authorization_status_maps_per_spec_5_2() {
        assert_eq!(
            permission_from_authorization_status(0),
            PermissionState::Unknown
        );
        assert_eq!(
            permission_from_authorization_status(1),
            PermissionState::Denied(DeniedBy::Policy)
        );
        assert_eq!(
            permission_from_authorization_status(2),
            PermissionState::Denied(DeniedBy::Tcc)
        );
        assert_eq!(
            permission_from_authorization_status(3),
            PermissionState::Granted
        );
        assert_eq!(
            permission_from_authorization_status(99),
            PermissionState::Unknown
        );
    }

    #[test]
    fn permission_gate_carries_verbatim_remediation() {
        assert_eq!(permission_gate(PermissionState::Granted), Ok(()));
        assert_eq!(permission_gate(PermissionState::NotRequired), Ok(()));
        for (state, denied_by) in [
            (PermissionState::Denied(DeniedBy::Tcc), DeniedBy::Tcc),
            (PermissionState::Denied(DeniedBy::Policy), DeniedBy::Policy),
            (PermissionState::Unknown, DeniedBy::Tcc),
        ] {
            assert_eq!(
                permission_gate(state),
                Err(HostError::PermissionDenied {
                    denied_by,
                    remediation: Cow::Borrowed(
                        "Camera access denied — approve GreenCam in System Settings › Privacy & Security › Camera (macOS 13+; macOS 12 and earlier: Security & Privacy › Privacy › Camera), then relaunch."
                    ),
                })
            );
        }
    }

    #[test]
    fn av_errors_map_to_host_error_names() {
        assert_eq!(host_error_for_av_error(-11804), HostError::DeviceBusy);
        assert_eq!(host_error_for_av_error(-11815), HostError::DeviceBusy);
        assert_eq!(
            host_error_for_av_error(-11836),
            permission_denied(DeniedBy::Tcc)
        );
        assert_eq!(
            host_error_for_av_error(-11852),
            permission_denied(DeniedBy::Tcc)
        );
        assert_eq!(host_error_for_av_error(-11814), HostError::DeviceLost);
        assert_eq!(host_error_for_av_error(0), HostError::DeviceLost);
    }

    #[test]
    fn cmtime_converts_to_ns() {
        assert_eq!(cmtime_to_ns(1, 30, 1), Some(33_333_333));
        assert_eq!(cmtime_to_ns(90_000, 90_000, 1), Some(1_000_000_000));
        // Host-time clock: nanosecond timescale, large value.
        assert_eq!(
            cmtime_to_ns(123_456_789_012_345, 1_000_000_000, 1 | 2),
            Some(123_456_789_012_345)
        );
        assert_eq!(cmtime_to_ns(1, 30, 0), None, "invalid flag");
        assert_eq!(cmtime_to_ns(1, 0, 1), None, "zero timescale");
        assert_eq!(cmtime_to_ns(-1, 30, 1), None, "negative");
        assert_eq!(cmtime_to_ns(i64::MAX, 1, 1), None, "overflows u64 ns");
    }

    #[test]
    fn frame_duration_is_one_over_fps_inside_the_range() {
        assert_eq!(frame_duration_for(30, (1, 30), (1, 1)), (1, 30));
        assert_eq!(frame_duration_for(15, (1, 30), (1, 1)), (1, 15));
        // 29.97 fixed range: 1/29 is slower than the max duration → use the range.
        let ntsc = (1001, 30_000);
        assert_eq!(frame_duration_for(29, ntsc, ntsc), ntsc);
        assert_eq!(frame_duration_for(0, (1, 30), (1, 1)), (1, 30));
    }

    #[test]
    fn mode_choices_clamp_fps_and_list_420v_first() {
        let modes = [
            mode(0, 1920, 1080, FOURCC_420F, 30),
            mode(1, 1920, 1080, FOURCC_420V, 30),
            mode(2, 1280, 720, u32::from_be_bytes(*b"yuvs"), 60),
        ];
        let choices = mode_choices(&modes, 60);
        let formats: Vec<(usize, RawCaptureFormat, u32)> = choices
            .iter()
            .map(|c| (c.format_index, c.candidate.format, c.candidate.fps))
            .collect();
        assert_eq!(
            formats,
            vec![
                (1, RawCaptureFormat::Fmt420v, 30),
                (2, RawCaptureFormat::Fmt420v, 60),
                (0, RawCaptureFormat::Fmt420y, 30),
            ]
        );
        assert_eq!(choices[0].frame_duration, (1, 30));
    }

    #[test]
    fn mode_choices_skip_invalid_geometry_and_durations() {
        let mut bad_duration = mode(0, 640, 480, FOURCC_420V, 30);
        bad_duration.min_duration = (0, 30);
        let modes = [mode(1, 0, 480, FOURCC_420V, 30), bad_duration];
        assert!(mode_choices(&modes, 30).is_empty());
    }

    #[test]
    fn pick_mode_prefers_exact_size_then_420v_on_ties() {
        let modes = [
            mode(0, 1280, 720, FOURCC_420V, 30),
            mode(1, 1920, 1080, FOURCC_420F, 30),
            mode(2, 1920, 1080, FOURCC_420V, 30),
        ];
        let choices = mode_choices(&modes, 30);
        let best = pick_mode(&req(1920, 1080, 30), &choices).expect("a mode");
        assert_eq!(best.format_index, 2);
        assert_eq!(best.candidate.format, RawCaptureFormat::Fmt420v);
        assert_eq!(pick_mode(&req(1920, 1080, 30), &[]), None);
    }

    #[test]
    fn latest_frame_slot_keeps_the_newest_and_counts_replaced() {
        let slot = LatestFrameSlot::new();
        assert_eq!(slot.try_take(), None);
        slot.store("a", 1);
        slot.store("b", 2);
        slot.store("c", 3);
        assert_eq!(slot.try_take(), Some(("c", 3)));
        assert_eq!(slot.try_take(), None);
        assert_eq!(slot.dropped_stale_frames(), 2);
        slot.store("d", 4);
        slot.clear();
        assert_eq!(slot.try_take(), None);
        assert_eq!(slot.dropped_stale_frames(), 2);
    }

    #[test]
    fn latest_frame_slot_try_take_never_blocks() {
        let slot = LatestFrameSlot::new();
        slot.store(1_u8, 1);
        let guard = slot.slot.lock().expect("lock");
        assert_eq!(slot.try_take(), None, "producer holds the lock");
        drop(guard);
        assert_eq!(slot.try_take(), Some((1, 1)));
    }

    #[test]
    fn latest_frame_slot_releases_replaced_frames() {
        use std::sync::Arc;
        let first = Arc::new(());
        let slot = LatestFrameSlot::new();
        slot.store(Arc::clone(&first), 1);
        slot.store(Arc::new(()), 2);
        assert_eq!(Arc::strong_count(&first), 1, "replaced frame released");
    }
}
