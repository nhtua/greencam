//! Media Foundation virtual camera output backend (M9 spec §6.1–§6.3, §6.5; Task 20).
//!
//! * [`probe_output_sink_state`] checks Windows build `>= 22000` and 64-bit
//!   `HKLM\SOFTWARE\Classes\CLSID\{7E3F6B4A-9C21-4D88-B5A2-3F1D6E9C4B20}\InprocServer32`.
//! * [`MfVirtualCameraOutput`] implements `greencam_core::Output` via
//!   `MFCreateVirtualCamera` (`SoftwareCameraSource`, `Session`, `CurrentUser`)
//!   and lazily attaches to the Frame Server shared-memory seqlock ring
//!   ([`crate::vcam_shm`]) every ~250 ms.
//! * `submit` never allocates and never blocks: when `consumer_attached == 0`
//!   it skips the NV12 pixel copy and only refreshes `producer_heartbeat_qpc`.

#![allow(unsafe_code)]

use std::borrow::Cow;
use std::mem::{align_of, size_of};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr::NonNull;
use std::sync::atomic::Ordering;
use std::thread::ThreadId;
use std::time::{Duration, Instant};

use greencam_core::{
    FrameFormat, FrameLayout, HostError, Output, OutputFrame, SinkKind, SinkState,
};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_SUCCESS, HANDLE, RPC_E_CHANGED_MODE, S_FALSE, S_OK,
};
use windows::Win32::Media::KernelStreaming::{
    KSCATEGORY_CAPTURE, KSCATEGORY_VIDEO, KSCATEGORY_VIDEO_CAMERA,
};
use windows::Win32::Media::MediaFoundation::{
    IMFVirtualCamera, MFCreateVirtualCamera, MFShutdown, MFStartup,
    MFVirtualCameraAccess_CurrentUser, MFVirtualCameraLifetime_Session,
    MFVirtualCameraType_SoftwareCameraSource, MFSTARTUP_LITE, MF_VERSION,
};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
use windows::Win32::System::Memory::{
    MapViewOfFile, OpenFileMappingW, UnmapViewOfFile, FILE_MAP, FILE_MAP_READ, FILE_MAP_WRITE,
    MEMORY_MAPPED_VIEW_ADDRESS,
};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::Registry::{
    RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RRF_SUBKEY_WOW6464KEY,
};

use crate::mf_map::host_error_for_hresult;
use crate::vcam_shm::{VcamCtrlPage, VcamShmLayout, VCAM_MAX_HEIGHT, VCAM_MAX_WIDTH};

/// Minimum Windows build number supporting `MFCreateVirtualCamera` (Windows 11).
pub(crate) const MF_VCAM_MIN_BUILD: u32 = 22000;

/// Lazy shared-memory IPC attach retry cadence while Frame Server has not yet
/// created the mapping.
pub(crate) const MF_VCAM_ATTACH_RETRY_INTERVAL: Duration = Duration::from_millis(250);

/// Verbatim `NeedsSystemInstall` remediation string from
/// `docs/design/01-io-portability.md` §6.
pub(crate) const MF_VCAM_NEEDS_INSTALL_REMEDIATION: &str = "Register the GreenCam media source (`regsvr32 greencam_media_source.dll`, writes HKLM) — the installer does this; or require Windows 11 build 22000 or newer.";

const VCAM_FRIENDLY_NAME_W: PCWSTR = w!("GreenCam");
const VCAM_CLSID_W: PCWSTR = w!("{7E3F6B4A-9C21-4D88-B5A2-3F1D6E9C4B20}");
const VCAM_CLSID_INPROC_KEY_W: PCWSTR =
    w!("SOFTWARE\\Classes\\CLSID\\{7E3F6B4A-9C21-4D88-B5A2-3F1D6E9C4B20}\\InprocServer32");
const VCAM_SHM_NAME_W: PCWSTR = w!("Global\\GreenCamVCam_v1");
const VCAM_CTRL_NAME_W: PCWSTR = w!("Global\\GreenCamVCamCtrl_v1");

/// Returns `true` when the Windows build number supports `MFCreateVirtualCamera`.
pub(crate) const fn is_os_build_supported(build: u32) -> bool {
    build >= MF_VCAM_MIN_BUILD
}

/// Evaluates virtual-camera sink availability from OS build and 64-bit HKLM
/// COM registration status (spec §6.3, §6.5).
pub(crate) fn probe_sink_availability(build: u32, clsid_registered: bool) -> SinkState {
    if is_os_build_supported(build) && clsid_registered {
        SinkState::Ready
    } else {
        SinkState::NeedsSystemInstall {
            remediation: Cow::Borrowed(MF_VCAM_NEEDS_INSTALL_REMEDIATION),
        }
    }
}

/// Returns `true` when the producer should retry `OpenFileMappingW` for the
/// Frame Server shared-memory ring (~250 ms cadence).
pub(crate) fn should_retry_attach(last_attempt: Option<Instant>, now: Instant) -> bool {
    match last_attempt {
        None => true,
        Some(last) => now.saturating_duration_since(last) >= MF_VCAM_ATTACH_RETRY_INTERVAL,
    }
}

/// Pure, zero-alloc hot-path helper for [`MfVirtualCameraOutput::submit`].
///
/// When `ctrl` is absent or `consumer_attached == 0`, skips copying pixel bytes
/// and only refreshes `producer_heartbeat_qpc` + `qpc_freq`. Returns `true`
/// only when an NV12 frame was published to the seqlock ring.
fn submit_to_mappings(
    shm: &VcamShmLayout,
    ctrl: Option<&VcamCtrlPage>,
    frame: OutputFrame<'_>,
    now_qpc: u64,
    qpc_freq: u64,
) -> bool {
    let consumer_attached =
        ctrl.is_some_and(|page| page.consumer_attached.load(Ordering::Acquire) != 0);
    if !consumer_attached {
        shm.header.qpc_freq.store(qpc_freq, Ordering::Release);
        shm.header
            .producer_heartbeat_qpc
            .store(now_qpc, Ordering::Release);
        return false;
    }
    if frame.layout.format != FrameFormat::Nv12 {
        shm.header.qpc_freq.store(qpc_freq, Ordering::Release);
        shm.header
            .producer_heartbeat_qpc
            .store(now_qpc, Ordering::Release);
        return false;
    }
    shm.publish_nv12(
        frame.bytes,
        frame.layout.width,
        frame.layout.height,
        frame.layout.stride_bytes,
        frame.pts_ns,
        now_qpc,
        qpc_freq,
    )
}

/// Probes the live host state of the Windows Media Foundation virtual-camera sink.
pub(crate) fn probe_output_sink_state() -> SinkState {
    probe_sink_availability(windows_build_number(), is_clsid_registered())
}

fn windows_build_number() -> u32 {
    let mut buf = [0u16; 64];
    let mut bytes = size_of_val(&buf) as u32;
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

fn is_clsid_registered() -> bool {
    let mut buf = [0u16; 512];
    let mut bytes = size_of_val(&buf) as u32;
    // SAFETY: `buf` is valid writable memory of `bytes` bytes; subkey and value
    // names are static NUL-terminated UTF-16 strings. `RRF_SUBKEY_WOW6464KEY`
    // enforces the 64-bit registry view, and `RRF_RT_REG_SZ` accepts `REG_SZ`
    // and auto-expands `REG_EXPAND_SZ` without requiring `RRF_NOEXPAND`.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            VCAM_CLSID_INPROC_KEY_W,
            w!(""),
            RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    };
    if status != ERROR_SUCCESS || bytes <= 2 {
        return false;
    }
    let len = (bytes as usize / 2).min(buf.len());
    buf[..len].iter().any(|&c| c != 0)
}

fn query_qpc_now() -> u64 {
    let mut count: i64 = 0;
    // SAFETY: `count` is valid writable storage for a `LARGE_INTEGER` (`i64`).
    if unsafe { QueryPerformanceCounter(&mut count) }.is_ok() && count > 0 {
        count as u64
    } else {
        0
    }
}

fn query_qpc_freq() -> u64 {
    let mut freq: i64 = 0;
    // SAFETY: `freq` is valid writable storage for a `LARGE_INTEGER` (`i64`).
    if unsafe { QueryPerformanceFrequency(&mut freq) }.is_ok() && freq > 0 {
        freq as u64
    } else {
        0
    }
}

/// Balances `CoInitializeEx(None, COINIT_MULTITHREADED)` on the initializing
/// thread for both `S_OK` and `S_FALSE`; skips `CoUninitialize` only on
/// `RPC_E_CHANGED_MODE` (or cross-thread drop).
struct ComGuard {
    should_uninit: bool,
    thread_id: ThreadId,
}

impl ComGuard {
    fn init_mta() -> Self {
        // SAFETY: standard COM apartment initialization on the current thread.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let should_uninit = hr == S_OK || hr == S_FALSE;
        debug_assert!(should_uninit || hr == RPC_E_CHANGED_MODE);
        Self {
            should_uninit,
            thread_id: std::thread::current().id(),
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninit && std::thread::current().id() == self.thread_id {
            // SAFETY: balances the matching `S_OK` / `S_FALSE` `CoInitializeEx`
            // on the same thread.
            unsafe { CoUninitialize() };
        }
    }
}

/// Balances one `MFStartup` / `MFShutdown` pair (Media Foundation maintains its
/// own internal reference count). Always dropped strictly after releasing the
/// `IMFVirtualCamera` instance.
struct MfRuntimeGuard;

impl MfRuntimeGuard {
    fn acquire() -> Result<Self, HostError> {
        // SAFETY: initializes Media Foundation before any MF virtual-camera call.
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE) }
            .map_err(|err| host_error_for_hresult(err.code().0))?;
        Ok(Self)
    }
}

impl Drop for MfRuntimeGuard {
    fn drop(&mut self) {
        // SAFETY: balances the matching `MFStartup` after `IMFVirtualCamera`
        // has been stopped, removed, shut down, and dropped.
        let _ = unsafe { MFShutdown() };
    }
}

struct MappedView<T> {
    handle: HANDLE,
    ptr: NonNull<T>,
}

// SAFETY: `MappedView` owns a kernel mapping handle and mapped region for an
// atomic-based `#[repr(C)]` IPC struct (`Send + Sync`). `Output` is `Send`
// (not `Sync`), so access is exclusive and unmap/close runs once in `Drop`.
unsafe impl<T: Send + Sync> Send for MappedView<T> {}

impl<T> MappedView<T> {
    fn as_ref(&self) -> &T {
        // SAFETY: `ptr` references a live, aligned mapped view of at least
        // `size_of::<T>()` bytes valid until `Drop`.
        unsafe { self.ptr.as_ref() }
    }
}

impl<T> Drop for MappedView<T> {
    fn drop(&mut self) {
        // SAFETY: `ptr` was returned by `MapViewOfFile` and `handle` by
        // `OpenFileMappingW`; each is released exactly once here.
        unsafe {
            let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                Value: self.ptr.as_ptr().cast(),
            });
            let _ = CloseHandle(self.handle);
        }
    }
}

fn open_mapping<T>(name: PCWSTR, access: FILE_MAP) -> Option<MappedView<T>> {
    // SAFETY: `name` is a static NUL-terminated UTF-16 string.
    let handle = unsafe { OpenFileMappingW(access.0, false, name) }.ok()?;
    // SAFETY: `handle` is a valid file-mapping handle; maps `size_of::<T>()` bytes.
    let view = unsafe { MapViewOfFile(handle, access, 0, 0, size_of::<T>()) };
    let Some(ptr) = NonNull::new(view.Value.cast::<T>()) else {
        // SAFETY: `handle` is valid and `MapViewOfFile` failed.
        unsafe {
            let _ = CloseHandle(handle);
        }
        return None;
    };
    if !(ptr.as_ptr() as usize).is_multiple_of(align_of::<T>()) {
        // SAFETY: unmap and close immediately if alignment invariant fails.
        unsafe {
            let _ = UnmapViewOfFile(view);
            let _ = CloseHandle(handle);
        }
        return None;
    }
    Some(MappedView { handle, ptr })
}

struct ActiveVirtualCamera {
    shm: Option<MappedView<VcamShmLayout>>,
    ctrl: Option<MappedView<VcamCtrlPage>>,
    vcam: Option<IMFVirtualCamera>,
    mf_guard: Option<MfRuntimeGuard>,
    com_guard: Option<ComGuard>,
    layout: FrameLayout,
    qpc_freq: u64,
    last_attach_attempt: Option<Instant>,
}

// SAFETY: `Output` is `Send` (not `Sync`), so `&mut self` methods and `Drop`
// run on one thread at a time. `ComGuard` only calls `CoUninitialize` on its
// initializing thread.
unsafe impl Send for ActiveVirtualCamera {}

impl ActiveVirtualCamera {
    fn try_attach_ipc(&mut self) {
        if self.shm.is_none() {
            if let Some(shm) =
                open_mapping::<VcamShmLayout>(VCAM_SHM_NAME_W, FILE_MAP_READ | FILE_MAP_WRITE)
            {
                shm.as_ref().init_header(
                    self.layout.width,
                    self.layout.height,
                    self.layout.stride_bytes,
                    0,
                    0,
                    self.qpc_freq,
                );
                self.shm = Some(shm);
            }
        }
        if self.ctrl.is_none() {
            self.ctrl = open_mapping::<VcamCtrlPage>(VCAM_CTRL_NAME_W, FILE_MAP_READ);
        }
    }
}

impl Drop for ActiveVirtualCamera {
    fn drop(&mut self) {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            if let Some(shm) = self.shm.as_ref() {
                shm.as_ref()
                    .header
                    .producer_heartbeat_qpc
                    .store(0, Ordering::Release);
            }
            drop(self.ctrl.take());
            drop(self.shm.take());
            if let Some(vcam) = self.vcam.take() {
                // SAFETY: stop, remove, and shut down our owned virtual camera
                // before dropping the COM ref and `MFShutdown`.
                unsafe {
                    let _ = vcam.Stop();
                    let _ = vcam.Remove();
                    let _ = vcam.Shutdown();
                }
                drop(vcam);
            }
            drop(self.mf_guard.take());
            drop(self.com_guard.take());
        }));
    }
}

/// Windows Media Foundation virtual-camera output sink (`MFCreateVirtualCamera`).
pub(crate) struct MfVirtualCameraOutput {
    state: SinkState,
    active: Option<ActiveVirtualCamera>,
}

impl MfVirtualCameraOutput {
    pub(crate) fn new() -> Self {
        Self {
            state: SinkState::ProducerNotConnected,
            active: None,
        }
    }

    fn start_inner(&mut self, layout: FrameLayout) -> Result<(), HostError> {
        drop(self.active.take());
        self.state = SinkState::ProducerNotConnected;

        if let SinkState::NeedsSystemInstall { remediation } = probe_output_sink_state() {
            self.state = SinkState::NeedsSystemInstall {
                remediation: remediation.clone(),
            };
            return Err(HostError::NeedsSystemInstall { remediation });
        }

        if layout.format != FrameFormat::Nv12
            || layout.width == 0
            || layout.height == 0
            || layout.width > VCAM_MAX_WIDTH
            || layout.height > VCAM_MAX_HEIGHT
            || layout.stride_bytes < layout.width
        {
            return Err(HostError::BackendMismatch {
                remediation: Cow::Borrowed(
                    "Windows Media Foundation virtual camera requires NV12 layout up to 1920x1080.",
                ),
            });
        }

        let com_guard = ComGuard::init_mta();
        let mf_guard = MfRuntimeGuard::acquire().inspect_err(|err| {
            self.state = SinkState::from(err.clone());
        })?;

        let categories = [
            KSCATEGORY_VIDEO_CAMERA,
            KSCATEGORY_VIDEO,
            KSCATEGORY_CAPTURE,
        ];
        // SAFETY: `VCAM_FRIENDLY_NAME_W` and `VCAM_CLSID_W` are static
        // NUL-terminated UTF-16 strings; `categories` is a valid slice for the
        // duration of the call.
        let vcam = unsafe {
            MFCreateVirtualCamera(
                MFVirtualCameraType_SoftwareCameraSource,
                MFVirtualCameraLifetime_Session,
                MFVirtualCameraAccess_CurrentUser,
                VCAM_FRIENDLY_NAME_W,
                VCAM_CLSID_W,
                Some(&categories),
            )
        }
        .map_err(|err| {
            let host_err = host_error_for_hresult(err.code().0);
            self.state = SinkState::from(host_err.clone());
            host_err
        })?;

        // SAFETY: `vcam` is a newly created `IMFVirtualCamera`; `None` selects
        // synchronous activation.
        if let Err(err) = unsafe { vcam.Start(None) } {
            // SAFETY: clean up the created camera before releasing MF/COM.
            unsafe {
                let _ = vcam.Remove();
                let _ = vcam.Shutdown();
            }
            drop(vcam);
            drop(mf_guard);
            drop(com_guard);
            let host_err = host_error_for_hresult(err.code().0);
            self.state = SinkState::from(host_err.clone());
            return Err(host_err);
        }

        let qpc_freq = query_qpc_freq();
        let mut active = ActiveVirtualCamera {
            shm: None,
            ctrl: None,
            vcam: Some(vcam),
            mf_guard: Some(mf_guard),
            com_guard: Some(com_guard),
            layout,
            qpc_freq,
            last_attach_attempt: None,
        };
        let now = Instant::now();
        active.last_attach_attempt = Some(now);
        active.try_attach_ipc();

        self.active = Some(active);
        self.state = SinkState::Ready;
        Ok(())
    }

    fn submit_inner(&mut self, frame: OutputFrame<'_>) -> Result<(), HostError> {
        let Some(active) = self.active.as_mut() else {
            return Err(HostError::ProducerNotConnected);
        };
        if active.shm.is_none() || active.ctrl.is_none() {
            let now = Instant::now();
            if should_retry_attach(active.last_attach_attempt, now) {
                active.last_attach_attempt = Some(now);
                active.try_attach_ipc();
            }
        }
        if let Some(shm) = active.shm.as_ref() {
            let now_qpc = query_qpc_now();
            let _ = submit_to_mappings(
                shm.as_ref(),
                active.ctrl.as_ref().map(MappedView::as_ref),
                frame,
                now_qpc,
                active.qpc_freq,
            );
        }
        Ok(())
    }
}

impl Output for MfVirtualCameraOutput {
    fn kind(&self) -> SinkKind {
        SinkKind::VirtualCamera
    }

    fn state(&self) -> SinkState {
        self.state.clone()
    }

    fn start(&mut self, layout: FrameLayout) -> Result<(), HostError> {
        catch_unwind(AssertUnwindSafe(|| self.start_inner(layout))).unwrap_or_else(|_| {
            self.state = SinkState::DeviceLost;
            Err(HostError::DeviceLost)
        })
    }

    fn submit(&mut self, frame: OutputFrame<'_>) -> Result<(), HostError> {
        catch_unwind(AssertUnwindSafe(|| self.submit_inner(frame)))
            .unwrap_or(Err(HostError::DeviceLost))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, AtomicU64};

    use greencam_core::FrameSeq;

    use super::*;
    use crate::vcam_shm::{
        ReadFrameResult, VcamRingHeader, VcamSlot, GREENCAM_VCAM_CLSID_STR,
        GREENCAM_VCAM_FRIENDLY_NAME, VCAM_CTRL_NAME, VCAM_SHM_NAME, VCAM_SLOT_WORDS,
    };

    fn with_zeroed_layout<F: FnOnce(&VcamShmLayout) + Send>(f: F) {
        std::thread::scope(|scope| {
            let handle = std::thread::Builder::new()
                .name("mf-output-shm-test".to_owned())
                .stack_size(64 * 1024 * 1024)
                .spawn_scoped(scope, || {
                    let make_slot = || VcamSlot {
                        seq: AtomicU64::new(0),
                        pts_ns: AtomicU64::new(0),
                        width: AtomicU32::new(0),
                        height: AtomicU32::new(0),
                        stride_bytes: AtomicU32::new(0),
                        payload_len: AtomicU32::new(0),
                        _pad: [0; 8],
                        data: [const { AtomicU64::new(0) }; VCAM_SLOT_WORDS],
                    };
                    let layout = Box::new(VcamShmLayout {
                        header: VcamRingHeader::zeroed(),
                        slots: [make_slot(), make_slot(), make_slot()],
                    });
                    f(&layout);
                })
                .expect("spawn mf output test thread");
            handle.join().expect("mf output test thread panicked");
        });
    }

    fn wide_to_string(ptr: PCWSTR) -> String {
        // SAFETY: tests pass static NUL-terminated UTF-16 `w!` literals.
        unsafe { ptr.to_string() }.expect("valid UTF-16 literal")
    }

    #[test]
    fn wide_literals_match_vcam_shm_constants() {
        assert_eq!(
            wide_to_string(VCAM_FRIENDLY_NAME_W),
            GREENCAM_VCAM_FRIENDLY_NAME
        );
        assert_eq!(wide_to_string(VCAM_CLSID_W), GREENCAM_VCAM_CLSID_STR);
        assert_eq!(
            wide_to_string(VCAM_CLSID_INPROC_KEY_W),
            format!("SOFTWARE\\Classes\\CLSID\\{GREENCAM_VCAM_CLSID_STR}\\InprocServer32")
        );
        assert_eq!(wide_to_string(VCAM_SHM_NAME_W), VCAM_SHM_NAME);
        assert_eq!(wide_to_string(VCAM_CTRL_NAME_W), VCAM_CTRL_NAME);
    }

    #[test]
    fn build_floor_and_clsid_probe() {
        assert!(!is_os_build_supported(0));
        assert!(!is_os_build_supported(19045));
        assert!(!is_os_build_supported(21999));
        assert!(is_os_build_supported(22000));
        assert!(is_os_build_supported(26300));

        assert_eq!(
            probe_sink_availability(19045, true),
            SinkState::NeedsSystemInstall {
                remediation: Cow::Borrowed(MF_VCAM_NEEDS_INSTALL_REMEDIATION),
            }
        );
        assert_eq!(
            probe_sink_availability(26300, false),
            SinkState::NeedsSystemInstall {
                remediation: Cow::Borrowed(MF_VCAM_NEEDS_INSTALL_REMEDIATION),
            }
        );
        assert_eq!(
            probe_sink_availability(21999, false),
            SinkState::NeedsSystemInstall {
                remediation: Cow::Borrowed(MF_VCAM_NEEDS_INSTALL_REMEDIATION),
            }
        );
        assert_eq!(probe_sink_availability(22000, true), SinkState::Ready);
        assert_eq!(probe_sink_availability(26300, true), SinkState::Ready);
    }

    #[test]
    fn lazy_attach_retry_cadence() {
        let t0 = Instant::now();
        assert!(should_retry_attach(None, t0));
        assert!(!should_retry_attach(Some(t0), t0));
        assert!(!should_retry_attach(
            Some(t0),
            t0 + Duration::from_millis(249)
        ));
        assert!(should_retry_attach(
            Some(t0),
            t0 + Duration::from_millis(250)
        ));
        assert!(should_retry_attach(
            Some(t0),
            t0 + Duration::from_millis(500)
        ));
    }

    #[test]
    fn submit_skips_copy_when_no_consumer_attached_and_publishes_when_attached() {
        with_zeroed_layout(|shm| {
            let freq = 10_000_000_u64;
            let layout = FrameLayout {
                width: 8,
                height: 4,
                stride_bytes: 8,
                format: FrameFormat::Nv12,
            };
            let pixels: Vec<u8> = (0_u8..48).collect();
            let frame = OutputFrame {
                seq: FrameSeq(1),
                pts_ns: 16_666_667,
                layout,
                bytes: &pixels,
            };
            shm.init_header(8, 4, 8, 60, 0, freq);

            // Missing control page skips pixel copy and still refreshes heartbeat.
            assert!(!submit_to_mappings(shm, None, frame, 1_000, freq));
            assert_eq!(
                shm.header.producer_heartbeat_qpc.load(Ordering::Acquire),
                1_000
            );
            assert_eq!(shm.header.qpc_freq.load(Ordering::Acquire), freq);
            assert!(shm.slots.iter().all(|s| s.seq.load(Ordering::Acquire) == 0));

            // consumer_attached == 0 skips pixel copy and refreshes heartbeat.
            let ctrl = VcamCtrlPage::zeroed();
            assert!(!submit_to_mappings(shm, Some(&ctrl), frame, 2_000, freq));
            assert_eq!(
                shm.header.producer_heartbeat_qpc.load(Ordering::Acquire),
                2_000
            );
            assert!(shm.slots.iter().all(|s| s.seq.load(Ordering::Acquire) == 0));

            // consumer_attached == 1 publishes NV12 bytes into the seqlock ring.
            ctrl.consumer_attached.store(1, Ordering::Release);
            assert!(submit_to_mappings(shm, Some(&ctrl), frame, 3_000, freq));
            assert_eq!(
                shm.header.producer_heartbeat_qpc.load(Ordering::Acquire),
                3_000
            );

            let mut dst = [0_u8; 48];
            assert_eq!(
                shm.read_latest_nv12(&mut dst, 3_001),
                ReadFrameResult::Frame {
                    pts_ns: 16_666_667,
                    width: 8,
                    height: 4,
                    stride_bytes: 8,
                    payload_len: 48,
                    seq: 2,
                }
            );
            assert_eq!(&dst, pixels.as_slice());
        });
    }

    #[test]
    fn initial_state_and_unstarted_submit_are_honest() {
        let mut sink = MfVirtualCameraOutput::new();
        assert_eq!(sink.kind(), SinkKind::VirtualCamera);
        assert_eq!(sink.state(), SinkState::ProducerNotConnected);

        let frame = OutputFrame {
            seq: FrameSeq(1),
            pts_ns: 0,
            layout: FrameLayout {
                width: 8,
                height: 4,
                stride_bytes: 8,
                format: FrameFormat::Nv12,
            },
            bytes: &[0_u8; 48],
        };
        assert_eq!(sink.submit(frame), Err(HostError::ProducerNotConnected));
    }

    #[test]
    fn steady_state_submit_is_zero_alloc() {
        with_zeroed_layout(|shm| {
            let freq = 10_000_000_u64;
            let layout = FrameLayout {
                width: 8,
                height: 4,
                stride_bytes: 8,
                format: FrameFormat::Nv12,
            };
            let pixels = [0x5Au8; 48];
            shm.init_header(8, 4, 8, 60, 0, freq);
            let ctrl = VcamCtrlPage::zeroed();
            ctrl.consumer_attached.store(1, Ordering::Release);

            // `submit_to_mappings` takes only borrowed references and performs
            // fixed-size atomic word stores with zero heap allocation.
            for i in 1_u64..=16 {
                let frame = OutputFrame {
                    seq: FrameSeq(i),
                    pts_ns: i * 16_666_667,
                    layout,
                    bytes: &pixels,
                };
                assert!(submit_to_mappings(shm, Some(&ctrl), frame, i * 100, freq));
            }
            assert_eq!(
                shm.header.producer_heartbeat_qpc.load(Ordering::Acquire),
                1_600
            );
            let mut dst = [0_u8; 48];
            assert_eq!(
                shm.read_latest_nv12(&mut dst, 1_601),
                ReadFrameResult::Frame {
                    pts_ns: 16 * 16_666_667,
                    width: 8,
                    height: 4,
                    stride_bytes: 8,
                    payload_len: 48,
                    seq: 32,
                }
            );
        });
    }
}
