//! Media Foundation camera capture backend (M8 spec §5.1–§5.3; Task 12).
//!
//! * [`enumerate_devices`] — `MFEnumDeviceSources` (`VIDCAP_GUID`), skipping
//!   cameras with zero supported NV12/YUY2/RGB32/MJPG modes (filters IR/depth
//!   `L8`/`D16`); `device_id` = symbolic link, `label` = friendly name.
//! * [`open`] — opens [`WinCapture`] and carries `wire_format` out for
//!   diagnostics (`"mf-mjpeg"` when the built-in MJPEG decoder MFT decodes
//!   MJPG to NV12/YUY2, else `"mf-raw"`).
//! * [`WinCapture`] implements `greencam_core::Capture` using an async
//!   `IMFSourceReader` whose manual COM callback owns an `Arc<SharedState>`
//!   (every COM entry point wrapped in `catch_unwind`). `poll` never blocks
//!   and performs zero heap allocations per frame.

#![allow(unsafe_code)]

use std::borrow::Cow;
use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

use greencam_core::{
    Capture, CaptureReq, CapturedMeta, FrameFormat, FrameLayout, FrameSeq, HostError,
    PermissionState, YuvColorSpace,
};
use windows::core::{IUnknown, IUnknown_Vtbl, Interface, GUID, HRESULT, PWSTR};
use windows::Win32::Foundation::{E_NOINTERFACE, E_POINTER, RPC_E_CHANGED_MODE, S_FALSE, S_OK};
use windows::Win32::Media::MediaFoundation::{
    IMF2DBuffer, IMF2DBuffer2, IMFActivate, IMFAttributes, IMFMediaBuffer, IMFMediaEvent,
    IMFMediaSource, IMFMediaType, IMFSample, IMFSourceReader, IMFSourceReaderCallback,
    IMFSourceReaderCallback_Vtbl, MEError, MF2DBuffer_LockFlags_Read, MFCreateAttributes,
    MFCreateMediaType, MFCreateSourceReaderFromMediaSource, MFEnumDeviceSources, MFMediaType_Video,
    MFShutdown, MFStartup, MFVideoFormat_NV12, MFVideoFormat_YUY2, MFSTARTUP_LITE,
    MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME, MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
    MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
    MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK, MF_LOW_LATENCY, MF_MT_DEFAULT_STRIDE,
    MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_MT_VIDEO_NOMINAL_RANGE,
    MF_SOURCE_READERF_ENDOFSTREAM, MF_SOURCE_READERF_ERROR, MF_SOURCE_READER_ALL_STREAMS,
    MF_SOURCE_READER_ASYNC_CALLBACK, MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING,
    MF_SOURCE_READER_FIRST_VIDEO_STREAM, MF_VERSION,
};
use windows::Win32::System::Com::{
    CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_MULTITHREADED,
};

use crate::host::{CaptureDeviceInfo, OpenedCapture};
use crate::mf_map::{
    color_space_for_mf, frame_rate_ratio_to_fps, host_error_for_hresult,
    mf_subtype_from_raw_format, pick_mode, pts_100ns_to_ns_clamped, raw_format_from_mf_subtype,
    MfNativeMode, WINDOWS_CAMERA_PERMISSION_REMEDIATION,
};
use crate::negotiate::validate_negotiated_format;
use crate::plane_copy::{copy_nv12, copy_plane_lock, copy_plane_lock2d};
use crate::vcam_shm::{GREENCAM_VCAM_CLSID_STR, GREENCAM_VCAM_FRIENDLY_NAME};
use crate::{CaptureDiagnostics, RawCaptureFormat};

/// Timeout for `OnFlush` during `Drop` so a stalled camera never hangs shutdown (AM-33).
const FLUSH_TIMEOUT: Duration = Duration::from_millis(500);
/// If no sample arrives within 2 s of `open`, re-probe ConsentStore to catch
/// Windows's silent black/no-frame desktop-app camera toggle denial (spec §5.2).
const SILENT_DENIAL_WATCHDOG: Duration = Duration::from_secs(2);

static MF_REF_COUNT: Mutex<usize> = Mutex::new(0);

struct EnumeratedMode {
    mode: MfNativeMode,
    fps_num: u32,
    fps_den: u32,
    media_type: IMFMediaType,
}

/// Balances `CoInitializeEx(None, COINIT_MULTITHREADED)` on the initializing
/// thread for both `S_OK` and `S_FALSE`; skips `CoUninitialize` only on
/// `RPC_E_CHANGED_MODE` (or if dropped from a different thread).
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

/// Process-wide reference-counted `MFStartup` / `MFShutdown` guard. Every
/// `ActiveSession` drops its `IMFMediaSource` (after `Shutdown()`) strictly
/// before dropping this guard (spec §5.1).
struct MfRuntimeGuard;

impl MfRuntimeGuard {
    fn acquire() -> Result<Self, HostError> {
        let mut count = MF_REF_COUNT.lock().unwrap_or_else(PoisonError::into_inner);
        if *count == 0 {
            // SAFETY: `MFStartup` initializes Media Foundation once before any
            // MF call. Failure leaves `*count == 0`.
            unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE) }
                .map_err(|err| host_error_for_hresult(err.code().0))?;
        }
        *count += 1;
        Ok(Self)
    }
}

impl Drop for MfRuntimeGuard {
    fn drop(&mut self) {
        let mut count = MF_REF_COUNT.lock().unwrap_or_else(PoisonError::into_inner);
        if *count == 0 {
            return;
        }
        *count -= 1;
        if *count == 0 {
            // SAFETY: all `MfRuntimeGuard` holders (and their media sources)
            // have been shut down and dropped.
            let _ = unsafe { MFShutdown() };
        }
    }
}

struct SendReader(IMFSourceReader);

// SAFETY: `IMFSourceReader` is documented as thread-safe for `ReadSample` and
// `Flush` when created in MTA. Access to the `Option<SendReader>` slot is
// serialized by `SharedState::reader`'s mutex and released before any COM call.
unsafe impl Send for SendReader {}
unsafe impl Sync for SendReader {}

/// Pre-allocated 3-slot byte-buffer mailbox so `IMFSample` is copied and
/// released synchronously inside `OnReadSample` (never retained across
/// `ReadSample` calls, preventing UVC / Frame Server sample-pool starvation).
/// Zero allocations after [`FrameMailbox::new`].
struct FrameMailbox {
    inner: Mutex<MailboxInner>,
}

struct MailboxInner {
    free: Vec<Vec<u8>>,
    ready: Option<(Vec<u8>, u64)>,
}

impl FrameMailbox {
    fn new(byte_len: usize) -> Self {
        let mut free = Vec::with_capacity(3);
        for _ in 0..3 {
            free.push(vec![0_u8; byte_len]);
        }
        Self {
            inner: Mutex::new(MailboxInner { free, ready: None }),
        }
    }

    /// Takes a free buffer for the producer, recycling `ready` if all 3 slots
    /// are currently busy. Zero allocations.
    fn take_write_buf(&self) -> Option<Vec<u8>> {
        let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        guard
            .free
            .pop()
            .or_else(|| guard.ready.take().map(|(buf, _)| buf))
    }

    /// Publishes the newest frame and recycles any replaced unread buffer.
    /// Zero allocations.
    fn publish(&self, buf: Vec<u8>, pts_ns: u64) {
        let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((old, _)) = guard.ready.replace((buf, pts_ns)) {
            guard.free.push(old);
        }
    }

    /// Returns a buffer to the free list. Zero allocations.
    fn return_buf(&self, buf: Vec<u8>) {
        let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        guard.free.push(buf);
    }

    /// Takes the newest published frame without blocking. Zero allocations.
    fn try_take_ready(&self) -> Option<(Vec<u8>, u64)> {
        match self.inner.try_lock() {
            Ok(mut guard) => guard.ready.take(),
            Err(std::sync::TryLockError::Poisoned(p)) => p.into_inner().ready.take(),
            Err(std::sync::TryLockError::WouldBlock) => None,
        }
    }

    fn clear(&self) {
        let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((buf, _)) = guard.ready.take() {
            guard.free.push(buf);
        }
    }
}

struct SharedState {
    frame_cfg: OnceLock<(FrameLayout, isize)>,
    mailbox: OnceLock<FrameMailbox>,
    reader: Mutex<Option<SendReader>>,
    stopping: AtomicBool,
    device_lost: AtomicBool,
    got_first_sample: AtomicBool,
    flush_mu: Mutex<bool>,
    flush_cv: Condvar,
}

impl SharedState {
    fn new() -> Self {
        Self {
            frame_cfg: OnceLock::new(),
            mailbox: OnceLock::new(),
            reader: Mutex::new(None),
            stopping: AtomicBool::new(false),
            device_lost: AtomicBool::new(false),
            got_first_sample: AtomicBool::new(false),
            flush_mu: Mutex::new(false),
            flush_cv: Condvar::new(),
        }
    }
}

/// Manual COM implementation of `IMFSourceReaderCallback`.
///
/// Implemented directly against `IMFSourceReaderCallback_Vtbl` so every
/// `extern "system"` entry point wraps in `catch_unwind` and `greencam-io`
/// needs no extra `windows-core` direct dependency for `#[implement]`.
#[repr(C)]
struct SourceReaderCallbackObj {
    vtbl: *const IMFSourceReaderCallback_Vtbl,
    ref_count: AtomicU32,
    shared: Arc<SharedState>,
}

static SOURCE_READER_CALLBACK_VTBL: IMFSourceReaderCallback_Vtbl = IMFSourceReaderCallback_Vtbl {
    base__: IUnknown_Vtbl {
        QueryInterface: cb_query_interface,
        AddRef: cb_add_ref,
        Release: cb_release,
    },
    OnReadSample: cb_on_read_sample,
    OnFlush: cb_on_flush,
    OnEvent: cb_on_event,
};

fn make_source_reader_callback(shared: Arc<SharedState>) -> IMFSourceReaderCallback {
    let raw = Box::into_raw(Box::new(SourceReaderCallbackObj {
        vtbl: &SOURCE_READER_CALLBACK_VTBL,
        ref_count: AtomicU32::new(1),
        shared,
    }));
    // SAFETY: `raw` is a valid heap-allocated COM object starting with
    // `vtbl: *const IMFSourceReaderCallback_Vtbl` and `ref_count == 1`.
    // Ownership of that initial reference moves into `IMFSourceReaderCallback`.
    unsafe { IMFSourceReaderCallback::from_raw(raw.cast()) }
}

unsafe extern "system" fn cb_query_interface(
    this: *mut c_void,
    iid: *const GUID,
    interface: *mut *mut c_void,
) -> HRESULT {
    catch_unwind(AssertUnwindSafe(|| {
        if interface.is_null() {
            return E_POINTER;
        }
        // SAFETY: `interface` was checked non-null.
        unsafe { *interface = std::ptr::null_mut() };
        if this.is_null() || iid.is_null() {
            return E_POINTER;
        }
        // SAFETY: `iid` is non-null and valid for the duration of the call.
        let requested = unsafe { *iid };
        if requested == <IUnknown as Interface>::IID
            || requested == <IMFSourceReaderCallback as Interface>::IID
        {
            // SAFETY: `this` points to a live `SourceReaderCallbackObj`.
            unsafe {
                (*this.cast::<SourceReaderCallbackObj>())
                    .ref_count
                    .fetch_add(1, Ordering::Relaxed);
                *interface = this;
            }
            S_OK
        } else {
            E_NOINTERFACE
        }
    }))
    .unwrap_or(E_NOINTERFACE)
}

unsafe extern "system" fn cb_add_ref(this: *mut c_void) -> u32 {
    catch_unwind(AssertUnwindSafe(|| {
        if this.is_null() {
            return 0;
        }
        // SAFETY: `this` points to a live `SourceReaderCallbackObj`.
        let obj = unsafe { &*this.cast::<SourceReaderCallbackObj>() };
        obj.ref_count.fetch_add(1, Ordering::Relaxed) + 1
    }))
    .unwrap_or(1)
}

unsafe extern "system" fn cb_release(this: *mut c_void) -> u32 {
    catch_unwind(AssertUnwindSafe(|| {
        if this.is_null() {
            return 0;
        }
        // SAFETY: `this` points to a live `SourceReaderCallbackObj` allocated
        // via `Box::into_raw`; the thread observing `prev == 1` owns the final
        // reference and frees it after an `Acquire` fence.
        let prev = unsafe {
            (*this.cast::<SourceReaderCallbackObj>())
                .ref_count
                .fetch_sub(1, Ordering::Release)
        };
        if prev == 1 {
            std::sync::atomic::fence(Ordering::Acquire);
            // SAFETY: no other references remain.
            unsafe { drop(Box::from_raw(this.cast::<SourceReaderCallbackObj>())) };
            0
        } else {
            prev.saturating_sub(1)
        }
    }))
    .unwrap_or(0)
}

unsafe extern "system" fn cb_on_read_sample(
    this: *mut c_void,
    hr_status: HRESULT,
    _stream_index: u32,
    stream_flags: u32,
    timestamp_100ns: i64,
    sample_ptr: *mut c_void,
) -> HRESULT {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if this.is_null() {
            return;
        }
        // SAFETY: `this` points to a live `SourceReaderCallbackObj`.
        let shared = unsafe { &(*this.cast::<SourceReaderCallbackObj>()).shared };
        if shared.stopping.load(Ordering::Acquire) {
            return;
        }
        if hr_status.is_err()
            || (stream_flags & MF_SOURCE_READERF_ERROR.0 as u32) != 0
            || (stream_flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0
        {
            shared.device_lost.store(true, Ordering::Release);
            return;
        }
        if !sample_ptr.is_null() {
            if let (Some(&(layout, default_stride)), Some(mailbox)) =
                (shared.frame_cfg.get(), shared.mailbox.get())
            {
                if let Some(mut buf) = mailbox.take_write_buf() {
                    // SAFETY: `sample_ptr` is a valid borrowed `IMFSample` for the
                    // duration of `OnReadSample`; no `AddRef`/clone is retained so
                    // Frame Server / UVC releases the sample immediately on return.
                    let copied = match unsafe { IMFSample::from_raw_borrowed(&sample_ptr) } {
                        Some(sample) => {
                            copy_sample_to_dst(sample, layout, default_stride, &mut buf)
                        }
                        None => false,
                    };
                    if copied {
                        let pts_ns = pts_100ns_to_ns_clamped(timestamp_100ns).unwrap_or(0);
                        mailbox.publish(buf, pts_ns);
                        shared.got_first_sample.store(true, Ordering::Release);
                    } else {
                        mailbox.return_buf(buf);
                    }
                }
            }
        }
        if shared.stopping.load(Ordering::Acquire) {
            return;
        }
        // Clone the reader under the lock, then release before calling `ReadSample`
        // so `Drop::Flush` can never deadlock against this callback.
        let reader = {
            let guard = shared.reader.lock().unwrap_or_else(PoisonError::into_inner);
            guard.as_ref().map(|r| r.0.clone())
        };
        if let Some(reader) = reader {
            // SAFETY: async `ReadSample` on a valid open `IMFSourceReader`.
            let hr = unsafe {
                reader.ReadSample(
                    MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32,
                    0,
                    None,
                    None,
                    None,
                    None,
                )
            };
            if hr.is_err() {
                shared.device_lost.store(true, Ordering::Release);
            }
        }
    }));
    S_OK
}

unsafe extern "system" fn cb_on_flush(this: *mut c_void, _stream_index: u32) -> HRESULT {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if this.is_null() {
            return;
        }
        // SAFETY: `this` points to a live `SourceReaderCallbackObj`.
        let shared = unsafe { &(*this.cast::<SourceReaderCallbackObj>()).shared };
        let mut flushed = shared
            .flush_mu
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *flushed = true;
        shared.flush_cv.notify_all();
    }));
    S_OK
}

unsafe extern "system" fn cb_on_event(
    this: *mut c_void,
    _stream_index: u32,
    event_ptr: *mut c_void,
) -> HRESULT {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if this.is_null() || event_ptr.is_null() {
            return;
        }
        // SAFETY: `this` is live and `event_ptr` is a borrowed `IMFMediaEvent`.
        let shared = unsafe { &(*this.cast::<SourceReaderCallbackObj>()).shared };
        let Some(event) = (unsafe { IMFMediaEvent::from_raw_borrowed(&event_ptr) }) else {
            return;
        };
        // SAFETY: plain property reads on a valid `IMFMediaEvent`.
        let event_type = unsafe { event.GetType() }.ok();
        let event_status = unsafe { event.GetStatus() }.ok();
        if event_type == Some(MEError.0 as u32) || event_status.is_some_and(|hr| hr.is_err()) {
            shared.device_lost.store(true, Ordering::Release);
        }
    }));
    S_OK
}

struct ActiveSession {
    shared: Arc<SharedState>,
    reader: Option<IMFSourceReader>,
    callback: Option<IMFSourceReaderCallback>,
    media_source: Option<IMFMediaSource>,
    mf_guard: Option<MfRuntimeGuard>,
    com_guard: Option<ComGuard>,
    layout: FrameLayout,
    color: YuvColorSpace,
    opened_at: Instant,
    watchdog_checked: bool,
}

// SAFETY: `Capture` is `Send` (not `Sync`), so `&mut self` methods and `Drop`
// run exclusively on one thread at a time. All COM interfaces live in the MTA
// apartment, and `ComGuard` only calls `CoUninitialize` on its initializing
// thread.
unsafe impl Send for ActiveSession {}

impl Drop for ActiveSession {
    fn drop(&mut self) {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            // 1. Signal callback not to issue further `ReadSample` calls.
            self.shared.stopping.store(true, Ordering::Release);
            // 2. Ask Media Foundation to flush any in-flight async read.
            if let Some(reader) = self.reader.as_ref() {
                // SAFETY: valid open reader; errors ignored during teardown.
                let _ = unsafe { reader.Flush(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32) };
            }
            // 3. Wait up to 500 ms for `OnFlush` so stalled cameras never hang.
            let flushed = self
                .shared
                .flush_mu
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if !*flushed {
                let _ = self
                    .shared
                    .flush_cv
                    .wait_timeout_while(flushed, FLUSH_TIMEOUT, |done| !*done);
            }
            // 4. Break callback->reader cycle and clear mailbox.
            {
                let mut guard = self
                    .shared
                    .reader
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                *guard = None;
            }
            if let Some(mailbox) = self.shared.mailbox.get() {
                mailbox.clear();
            }
            // 5. Release reader and callback COM refs.
            drop(self.reader.take());
            drop(self.callback.take());
            // 6. Shut down `IMFMediaSource` strictly before `MFShutdown`.
            if let Some(source) = self.media_source.take() {
                // SAFETY: shutting down our owned capture source.
                let _ = unsafe { source.Shutdown() };
                drop(source);
            }
            // 7. Drop `MfRuntimeGuard` (`MFShutdown`), then `ComGuard` (`CoUninitialize`).
            drop(self.mf_guard.take());
            drop(self.com_guard.take());
        }));
    }
}

/// Windows Media Foundation capture backend behind the OS-blind `Capture` seam.
pub(crate) struct WinCapture {
    session: Option<ActiveSession>,
    diagnostics: Option<CaptureDiagnostics>,
    seq: FrameSeq,
}

impl WinCapture {
    pub(crate) fn new() -> Self {
        Self {
            session: None,
            diagnostics: None,
            seq: FrameSeq(0),
        }
    }

    pub(crate) fn diagnostics(&self) -> Option<CaptureDiagnostics> {
        self.diagnostics.clone()
    }

    fn open_inner(&mut self, req: CaptureReq) -> Result<FrameLayout, HostError> {
        self.session = None;
        self.diagnostics = None;

        if let PermissionState::Denied(denied_by) = super::permission::probe() {
            return Err(HostError::PermissionDenied {
                denied_by,
                remediation: Cow::Borrowed(WINDOWS_CAMERA_PERMISSION_REMEDIATION),
            });
        }

        let com_guard = ComGuard::init_mta();
        let mf_guard = MfRuntimeGuard::acquire()?;

        let activates = enum_video_activates()?;
        let (device_id, card_name, media_source, modes) =
            select_and_activate_source(&activates, req.device_id.as_deref())?;
        // Release `IMFActivate` refs strictly before `mf_guard` can be dropped
        // on error inside `configure_and_start_reader`.
        drop(activates);

        let open_result = configure_and_start_reader(
            com_guard,
            mf_guard,
            device_id,
            card_name,
            media_source,
            modes,
            &req,
        );
        match open_result {
            Ok((session, diagnostics)) => {
                let layout = session.layout;
                self.session = Some(session);
                self.diagnostics = Some(diagnostics);
                self.seq = FrameSeq(0);
                Ok(layout)
            }
            Err(err) => Err(err),
        }
    }

    fn poll_inner(&mut self, dst: &mut [u8]) -> Result<Option<CapturedMeta>, HostError> {
        let Some(session) = self.session.as_mut() else {
            return Err(HostError::DeviceLost);
        };
        if session.shared.device_lost.load(Ordering::Acquire) {
            return Err(HostError::DeviceLost);
        }
        let layout = session.layout;
        if dst.len() < layout.byte_len() {
            debug_assert!(
                false,
                "capture dst buffer too small: got {}, need {}",
                dst.len(),
                layout.byte_len()
            );
            return Ok(None);
        }
        // 2 s silent-denial watchdog (spec §5.2): desktop-app toggle denial can
        // deliver no frames instead of returning `E_ACCESSDENIED`.
        if !session.shared.got_first_sample.load(Ordering::Acquire)
            && !session.watchdog_checked
            && session.opened_at.elapsed() >= SILENT_DENIAL_WATCHDOG
        {
            session.watchdog_checked = true;
            if let PermissionState::Denied(denied_by) = super::permission::probe() {
                return Err(HostError::PermissionDenied {
                    denied_by,
                    remediation: Cow::Borrowed(WINDOWS_CAMERA_PERMISSION_REMEDIATION),
                });
            }
        }
        let Some(mailbox) = session.shared.mailbox.get() else {
            return Ok(None);
        };
        let Some((buf, pts_ns)) = mailbox.try_take_ready() else {
            return Ok(None);
        };
        let copy_len = layout.byte_len().min(buf.len());
        dst[..copy_len].copy_from_slice(&buf[..copy_len]);
        mailbox.return_buf(buf);
        self.seq = self.seq.next();
        Ok(Some(CapturedMeta {
            seq: self.seq,
            pts_ns,
            layout,
            color: session.color,
        }))
    }
}

impl Capture for WinCapture {
    fn open(&mut self, req: CaptureReq) -> Result<FrameLayout, HostError> {
        catch_unwind(AssertUnwindSafe(|| self.open_inner(req)))
            .unwrap_or(Err(HostError::DeviceLost))
    }

    fn poll(&mut self, dst: &mut [u8]) -> Result<Option<CapturedMeta>, HostError> {
        catch_unwind(AssertUnwindSafe(|| self.poll_inner(dst)))
            .unwrap_or(Err(HostError::DeviceLost))
    }

    fn permission(&self) -> PermissionState {
        super::permission::probe()
    }
}

fn configure_and_start_reader(
    com_guard: ComGuard,
    mf_guard: MfRuntimeGuard,
    device_id: String,
    card_name: String,
    media_source: IMFMediaSource,
    modes: Vec<EnumeratedMode>,
    req: &CaptureReq,
) -> Result<(ActiveSession, CaptureDiagnostics), HostError> {
    let plain_modes: Vec<MfNativeMode> = modes.iter().map(|m| m.mode).collect();
    let Some(picked) = pick_mode(req, &plain_modes) else {
        drop(modes);
        // SAFETY: shutdown before returning error and dropping `mf_guard`.
        let _ = unsafe { media_source.Shutdown() };
        return Err(HostError::DeviceLost);
    };
    let Some(selected) = modes.into_iter().find(|m| {
        m.mode.stream_index == picked.stream_index && m.mode.type_index == picked.type_index
    }) else {
        // SAFETY: shutdown before returning error and dropping `mf_guard`.
        let _ = unsafe { media_source.Shutdown() };
        return Err(HostError::DeviceLost);
    };

    let is_mjpg = selected.mode.format == RawCaptureFormat::Mjpg;
    let selected_format = selected.mode.format;
    let selected_fps = selected.mode.fps;
    let shared = Arc::new(SharedState::new());
    let callback = make_source_reader_callback(Arc::clone(&shared));

    let reader_res = (|| -> Result<IMFSourceReader, HostError> {
        // SAFETY: standard MF attribute creation and configuration.
        unsafe {
            let mut attrs: Option<IMFAttributes> = None;
            MFCreateAttributes(&mut attrs, 3)
                .map_err(|err| host_error_for_hresult(err.code().0))?;
            let attrs = attrs.ok_or(HostError::DeviceLost)?;
            attrs
                .SetUnknown(&MF_SOURCE_READER_ASYNC_CALLBACK, &callback)
                .map_err(|err| host_error_for_hresult(err.code().0))?;
            attrs
                .SetUINT32(&MF_LOW_LATENCY, 1)
                .map_err(|err| host_error_for_hresult(err.code().0))?;
            if is_mjpg {
                attrs
                    .SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)
                    .map_err(|err| host_error_for_hresult(err.code().0))?;
            }
            MFCreateSourceReaderFromMediaSource(&media_source, &attrs)
                .map_err(|err| host_error_for_hresult(err.code().0))
        }
    })();

    let reader = match reader_res {
        Ok(r) => r,
        Err(err) => {
            // SAFETY: shut down source strictly before `mf_guard` drops.
            let _ = unsafe { media_source.Shutdown() };
            return Err(err);
        }
    };

    let (output_format, default_stride, width, height, nominal_range) =
        match negotiate_reader_output(&reader, &selected) {
            Ok(info) => info,
            Err(err) => {
                drop(selected);
                drop(reader);
                drop(callback);
                // SAFETY: shut down source strictly before `mf_guard` drops.
                let _ = unsafe { media_source.Shutdown() };
                return Err(err);
            }
        };
    // Release native `IMFMediaType` ref before any error path shuts down source.
    drop(selected);

    let abs_stride = default_stride.unsigned_abs();
    let sizeimage = width.saturating_mul(height).saturating_mul(3) / 2;
    let (layout, _) =
        match validate_negotiated_format(output_format, width, height, abs_stride, sizeimage) {
            Ok(pair) => pair,
            Err(err) => {
                drop(reader);
                drop(callback);
                // SAFETY: shut down source strictly before `mf_guard` drops.
                let _ = unsafe { media_source.Shutdown() };
                return Err(err);
            }
        };
    let color = if matches!(output_format, RawCaptureFormat::Rgb32) {
        YuvColorSpace::default()
    } else {
        color_space_for_mf(nominal_range, height)
    };

    let _ = shared.frame_cfg.set((layout, default_stride as isize));
    let _ = shared.mailbox.set(FrameMailbox::new(layout.byte_len()));
    {
        let mut guard = shared.reader.lock().unwrap_or_else(PoisonError::into_inner);
        *guard = Some(SendReader(reader.clone()));
    }

    let stream_index = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
    // Deselect all streams first (skips still/photo pins and audio), then
    // explicitly select only the first video stream before issuing `ReadSample`.
    // SAFETY: valid async `IMFSourceReader` with output type configured.
    let sel_res = unsafe {
        reader
            .SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)
            .and_then(|()| reader.SetStreamSelection(stream_index, true))
    };
    if let Err(err) = sel_res {
        shared.stopping.store(true, Ordering::Release);
        {
            let mut guard = shared.reader.lock().unwrap_or_else(PoisonError::into_inner);
            *guard = None;
        }
        if let Some(mailbox) = shared.mailbox.get() {
            mailbox.clear();
        }
        drop(reader);
        drop(callback);
        // SAFETY: no async read started; shut down source before `mf_guard` drops.
        let _ = unsafe { media_source.Shutdown() };
        drop(media_source);
        drop(mf_guard);
        drop(com_guard);
        return Err(host_error_for_hresult(err.code().0));
    }

    // Issue the first async `ReadSample`.
    // SAFETY: valid async `IMFSourceReader` with output type configured.
    let read_res = unsafe { reader.ReadSample(stream_index, 0, None, None, None, None) };
    if let Err(err) = read_res {
        shared.stopping.store(true, Ordering::Release);
        {
            let mut guard = shared.reader.lock().unwrap_or_else(PoisonError::into_inner);
            *guard = None;
        }
        if let Some(mailbox) = shared.mailbox.get() {
            mailbox.clear();
        }
        drop(reader);
        drop(callback);
        // SAFETY: no async read started; shut down source before `mf_guard` drops.
        let _ = unsafe { media_source.Shutdown() };
        drop(media_source);
        drop(mf_guard);
        drop(com_guard);
        return Err(host_error_for_hresult(err.code().0));
    }

    let diagnostics = CaptureDiagnostics {
        device_id,
        card_name,
        raw_format: selected_format,
        negotiated_layout: layout,
        negotiated_fps: selected_fps,
        color,
        decode_mode: if is_mjpg { "mf-mjpeg" } else { "mf-raw" },
    };
    let session = ActiveSession {
        shared,
        reader: Some(reader),
        callback: Some(callback),
        media_source: Some(media_source),
        mf_guard: Some(mf_guard),
        com_guard: Some(com_guard),
        layout,
        color,
        opened_at: Instant::now(),
        watchdog_checked: false,
    };
    Ok((session, diagnostics))
}

fn negotiate_reader_output(
    reader: &IMFSourceReader,
    selected: &EnumeratedMode,
) -> Result<(RawCaptureFormat, i32, u32, u32, Option<u32>), HostError> {
    let stream_index = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
    let mode = &selected.mode;
    let output_format = if mode.format == RawCaptureFormat::Mjpg {
        // Request NV12 from the built-in MJPEG decoder MFT; fall back to YUY2.
        if try_set_output_type(
            reader,
            stream_index,
            MFVideoFormat_NV12,
            mode.width,
            mode.height,
            selected.fps_num,
            selected.fps_den,
        ) {
            RawCaptureFormat::Nv12
        } else if try_set_output_type(
            reader,
            stream_index,
            MFVideoFormat_YUY2,
            mode.width,
            mode.height,
            selected.fps_num,
            selected.fps_den,
        ) {
            RawCaptureFormat::Yuyv
        } else {
            return Err(HostError::DeviceLost);
        }
    } else {
        // Prefer the camera's exact native `IMFMediaType` so driver-specific
        // attributes (frame rate, interlace, stride) stay intact.
        // SAFETY: `selected.media_type` came from this source's media type handler.
        let native_ok = unsafe {
            reader
                .SetCurrentMediaType(stream_index, None, &selected.media_type)
                .is_ok()
        };
        if !native_ok {
            let subtype = mf_subtype_from_raw_format(mode.format)
                .map(GUID::from_u128)
                .ok_or(HostError::DeviceLost)?;
            if !try_set_output_type(
                reader,
                stream_index,
                subtype,
                mode.width,
                mode.height,
                selected.fps_num,
                selected.fps_den,
            ) {
                return Err(HostError::DeviceLost);
            }
        }
        mode.format
    };

    // Query the finalized output media type for exact geometry, stride, and range.
    // SAFETY: valid reader with stream type set.
    let current = unsafe { reader.GetCurrentMediaType(stream_index) }
        .map_err(|err| host_error_for_hresult(err.code().0))?;
    // SAFETY: plain attribute reads on a valid `IMFMediaType`.
    let (width, height) = unsafe {
        let packed = current
            .GetUINT64(&MF_MT_FRAME_SIZE)
            .unwrap_or(((mode.width as u64) << 32) | mode.height as u64);
        ((packed >> 32) as u32, packed as u32)
    };
    let actual_format = unsafe { current.GetGUID(&MF_MT_SUBTYPE) }
        .ok()
        .and_then(|g| raw_format_from_mf_subtype(g.to_u128()))
        .unwrap_or(output_format);
    let default_stride = read_default_stride(&current, actual_format, width);
    let nominal_range = unsafe { current.GetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE) }
        .ok()
        .or(mode.nominal_range);
    Ok((actual_format, default_stride, width, height, nominal_range))
}

fn try_set_output_type(
    reader: &IMFSourceReader,
    stream_index: u32,
    subtype: GUID,
    width: u32,
    height: u32,
    fps_num: u32,
    fps_den: u32,
) -> bool {
    // SAFETY: creating and applying an `IMFMediaType` on an open reader.
    unsafe {
        let Ok(media_type) = MFCreateMediaType() else {
            return false;
        };
        if media_type
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .is_err()
        {
            return false;
        }
        if media_type.SetGUID(&MF_MT_SUBTYPE, &subtype).is_err() {
            return false;
        }
        let packed_size = ((width as u64) << 32) | u64::from(height);
        if media_type
            .SetUINT64(&MF_MT_FRAME_SIZE, packed_size)
            .is_err()
        {
            return false;
        }
        if fps_den > 0 {
            let packed_rate = ((fps_num as u64) << 32) | u64::from(fps_den);
            let _ = media_type.SetUINT64(&MF_MT_FRAME_RATE, packed_rate);
        }
        reader
            .SetCurrentMediaType(stream_index, None, &media_type)
            .is_ok()
    }
}

fn read_default_stride(media_type: &IMFMediaType, format: RawCaptureFormat, width: u32) -> i32 {
    // SAFETY: `MF_MT_DEFAULT_STRIDE` is stored as `UINT32` bit-cast from `i32`.
    if let Ok(bits) = unsafe { media_type.GetUINT32(&MF_MT_DEFAULT_STRIDE) } {
        let stride = bits as i32;
        if stride != 0 {
            return stride;
        }
    }
    match format {
        RawCaptureFormat::Nv12 => width as i32,
        RawCaptureFormat::Yuyv => width.saturating_mul(2) as i32,
        RawCaptureFormat::Rgb32 => width.saturating_mul(4) as i32,
        _ => 0,
    }
}

fn enum_video_activates() -> Result<Vec<IMFActivate>, HostError> {
    // SAFETY: creates MF attribute store and enumerates video capture sources;
    // the returned `CoTaskMemAlloc` array is freed via `CoTaskMemFree`.
    unsafe {
        let mut attrs: Option<IMFAttributes> = None;
        MFCreateAttributes(&mut attrs, 1).map_err(|err| host_error_for_hresult(err.code().0))?;
        let attrs = attrs.ok_or(HostError::DeviceLost)?;
        attrs
            .SetGUID(
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
            )
            .map_err(|err| host_error_for_hresult(err.code().0))?;
        let mut devices_ptr: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count: u32 = 0;
        MFEnumDeviceSources(&attrs, &mut devices_ptr, &mut count)
            .map_err(|err| host_error_for_hresult(err.code().0))?;
        let mut out = Vec::with_capacity(count as usize);
        if !devices_ptr.is_null() {
            let slice = std::slice::from_raw_parts_mut(devices_ptr, count as usize);
            for slot in slice {
                if let Some(activate) = slot.take() {
                    out.push(activate);
                }
            }
            CoTaskMemFree(Some(devices_ptr.cast()));
        }
        Ok(out)
    }
}

fn get_allocated_string(attrs: &IMFAttributes, key: &GUID) -> Option<String> {
    let mut ptr = PWSTR::null();
    let mut len: u32 = 0;
    // SAFETY: `GetAllocatedString` allocates a UTF-16 buffer via `CoTaskMemAlloc`
    // and reports character length excluding the null terminator.
    let res = unsafe { attrs.GetAllocatedString(key, &mut ptr, &mut len) };
    if res.is_err() || ptr.0.is_null() {
        return None;
    }
    // SAFETY: `ptr.0` holds `len` readable UTF-16 code units; freed immediately
    // with `CoTaskMemFree`.
    let text = unsafe {
        let units = std::slice::from_raw_parts(ptr.0, len as usize);
        let s = String::from_utf16_lossy(units);
        CoTaskMemFree(Some(ptr.0.cast()));
        s
    };
    Some(text)
}

fn enumerate_native_modes(source: &IMFMediaSource) -> Vec<EnumeratedMode> {
    let mut modes = Vec::new();
    // SAFETY: reads presentation descriptor -> stream descriptors -> media type
    // handler -> native media types before `IMFSourceReader` creation.
    unsafe {
        let Ok(pd) = source.CreatePresentationDescriptor() else {
            return modes;
        };
        let Ok(stream_count) = pd.GetStreamDescriptorCount() else {
            return modes;
        };
        // Inspect video stream 0 only; skips still/photo capture pins (e.g. stream 1).
        for stream_index in 0..stream_count.min(1) {
            let mut selected = windows::core::BOOL(0);
            let mut sd: Option<windows::Win32::Media::MediaFoundation::IMFStreamDescriptor> = None;
            if pd
                .GetStreamDescriptorByIndex(stream_index, &mut selected, &mut sd)
                .is_err()
            {
                continue;
            }
            let Some(sd) = sd else {
                continue;
            };
            let Ok(handler) = sd.GetMediaTypeHandler() else {
                continue;
            };
            let Ok(type_count) = handler.GetMediaTypeCount() else {
                continue;
            };
            for type_index in 0..type_count {
                let Ok(mt) = handler.GetMediaTypeByIndex(type_index) else {
                    continue;
                };
                if let Ok(major) = mt.GetGUID(&MF_MT_MAJOR_TYPE) {
                    if major != MFMediaType_Video {
                        continue;
                    }
                }
                let Ok(subtype) = mt.GetGUID(&MF_MT_SUBTYPE) else {
                    continue;
                };
                let Some(format) = raw_format_from_mf_subtype(subtype.to_u128()) else {
                    continue;
                };
                let Ok(size_packed) = mt.GetUINT64(&MF_MT_FRAME_SIZE) else {
                    continue;
                };
                let width = (size_packed >> 32) as u32;
                let height = size_packed as u32;
                if width == 0 || height == 0 {
                    continue;
                }
                let (fps_num, fps_den) = mt
                    .GetUINT64(&MF_MT_FRAME_RATE)
                    .map(|packed| ((packed >> 32) as u32, packed as u32))
                    .unwrap_or((0, 0));
                let fps = frame_rate_ratio_to_fps(fps_num, fps_den);
                if fps == 0 {
                    continue;
                }
                let default_stride = read_default_stride(&mt, format, width);
                let nominal_range = mt.GetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE).ok();
                modes.push(EnumeratedMode {
                    mode: MfNativeMode {
                        stream_index,
                        type_index,
                        format,
                        width,
                        height,
                        fps,
                        default_stride,
                        nominal_range,
                    },
                    fps_num,
                    fps_den,
                    media_type: mt,
                });
            }
        }
    }
    modes
}

fn select_and_activate_source(
    activates: &[IMFActivate],
    wanted_id: Option<&str>,
) -> Result<(String, String, IMFMediaSource, Vec<EnumeratedMode>), HostError> {
    let mut last_err = HostError::DeviceLost;
    for activate in activates {
        let Some(sym_link) = get_allocated_string(
            activate,
            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK,
        ) else {
            continue;
        };
        if let Some(wanted) = wanted_id {
            if sym_link != wanted {
                continue;
            }
        }
        let friendly_name = get_allocated_string(activate, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME);
        if is_self_virtual_camera(&sym_link, friendly_name.as_deref()) {
            continue;
        }
        // SAFETY: activates `IMFMediaSource` from an enumerated `IMFActivate`.
        let source: IMFMediaSource = match unsafe { activate.ActivateObject() } {
            Ok(s) => s,
            Err(err) => {
                last_err = host_error_for_hresult(err.code().0);
                if wanted_id.is_some() {
                    return Err(last_err);
                }
                continue;
            }
        };
        let modes = enumerate_native_modes(&source);
        if modes.is_empty() {
            // Skip IR/depth-only cameras (`L8`/`D16`) with no supported modes.
            // SAFETY: shut down unused source before continuing.
            let _ = unsafe { source.Shutdown() };
            continue;
        }
        let label = friendly_name
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| sym_link.clone());
        return Ok((sym_link, label, source, modes));
    }
    Err(last_err)
}

/// Copies a captured `IMFSample` into `dst` with zero heap allocations.
/// Prefers `IMF2DBuffer2::Lock2DSize`, then `IMF2DBuffer::Lock2D`, falling back
/// to `IMFMediaBuffer::Lock` (spec §5.1).
fn copy_sample_to_dst(
    sample: &IMFSample,
    layout: FrameLayout,
    default_stride: isize,
    dst: &mut [u8],
) -> bool {
    // SAFETY: valid borrowed `IMFSample` holding the captured video frame.
    let buffer: IMFMediaBuffer = match unsafe { sample.ConvertToContiguousBuffer() } {
        Ok(b) => b,
        Err(_) => return false,
    };
    let width = layout.width as usize;
    let height = layout.height as usize;
    let dst_stride = layout.stride_bytes as usize;

    // 1. Prefer `IMF2DBuffer2::Lock2DSize`.
    if let Ok(buf2d2) = buffer.cast::<IMF2DBuffer2>() {
        let mut scanline0: *mut u8 = std::ptr::null_mut();
        let mut pitch: i32 = 0;
        let mut buf_start: *mut u8 = std::ptr::null_mut();
        let mut buf_len: u32 = 0;
        // SAFETY: locking the 2D buffer read-only; balanced by `Unlock2D`.
        if unsafe {
            buf2d2.Lock2DSize(
                MF2DBuffer_LockFlags_Read,
                &mut scanline0,
                &mut pitch,
                &mut buf_start,
                &mut buf_len,
            )
        }
        .is_ok()
        {
            let copied = copy_lock2d_size(
                buf_start,
                buf_len as usize,
                scanline0,
                pitch as isize,
                layout.format,
                width,
                height,
                dst,
                dst_stride,
            );
            // SAFETY: balances the successful `Lock2DSize` above.
            let _ = unsafe { buf2d2.Unlock2D() };
            return copied;
        }
    }

    // 2. Next prefer `IMF2DBuffer::Lock2D`.
    if let Ok(buf2d) = buffer.cast::<IMF2DBuffer>() {
        let mut scanline0: *mut u8 = std::ptr::null_mut();
        let mut pitch: i32 = 0;
        // SAFETY: locking the 2D buffer; balanced by `Unlock2D`.
        if unsafe { buf2d.Lock2D(&mut scanline0, &mut pitch) }.is_ok() {
            let copied = copy_lock2d(
                scanline0,
                pitch as isize,
                layout.format,
                width,
                height,
                dst,
                dst_stride,
            );
            // SAFETY: balances the successful `Lock2D` above.
            let _ = unsafe { buf2d.Unlock2D() };
            return copied;
        }
    }

    // 3. Fall back to `IMFMediaBuffer::Lock`.
    let mut buf_start: *mut u8 = std::ptr::null_mut();
    let mut current_len: u32 = 0;
    // SAFETY: locking contiguous buffer; balanced by `Unlock`.
    if unsafe { buffer.Lock(&mut buf_start, None, Some(&mut current_len)) }.is_ok() {
        let copied = copy_linear_lock(
            buf_start,
            current_len as usize,
            default_stride,
            layout.format,
            width,
            height,
            dst,
            dst_stride,
        );
        // SAFETY: balances the successful `Lock` above.
        let _ = unsafe { buffer.Unlock() };
        return copied;
    }

    false
}

#[allow(clippy::too_many_arguments)]
fn copy_lock2d_size(
    buf_start: *mut u8,
    buf_len: usize,
    scanline0: *mut u8,
    pitch: isize,
    format: FrameFormat,
    width: usize,
    height: usize,
    dst: &mut [u8],
    dst_stride: usize,
) -> bool {
    if buf_start.is_null() || scanline0.is_null() || pitch == 0 {
        return false;
    }
    let start_addr = buf_start as usize;
    let s0_addr = scanline0 as usize;
    let Some(scanline0_offset) = s0_addr.checked_sub(start_addr) else {
        return false;
    };
    if scanline0_offset > buf_len {
        return false;
    }
    // SAFETY: `Lock2DSize` guarantees `[buf_start, buf_start + buf_len)` is
    // readable until `Unlock2D`.
    let src = unsafe { std::slice::from_raw_parts(buf_start, buf_len) };
    match format {
        FrameFormat::Nv12 => {
            let abs_pitch = pitch.unsigned_abs();
            let Some(y_bytes) = height.checked_mul(abs_pitch) else {
                return false;
            };
            if pitch >= 0 {
                let Some(uv_offset) = scanline0_offset.checked_add(y_bytes) else {
                    return false;
                };
                if uv_offset > src.len() {
                    return false;
                }
                copy_nv12(
                    &src[scanline0_offset..],
                    abs_pitch,
                    &src[uv_offset..],
                    abs_pitch,
                    width,
                    height,
                    dst,
                    dst_stride,
                )
                .is_ok()
            } else {
                let uv_rows = height.div_ceil(2);
                let uv_row_bytes = width.div_ceil(2) * 2;
                let Some(uv_offset) = scanline0_offset.checked_sub(y_bytes) else {
                    return false;
                };
                let Some(dst_uv_offset) = height.checked_mul(dst_stride) else {
                    return false;
                };
                if dst_uv_offset > dst.len()
                    || width > abs_pitch
                    || uv_row_bytes > abs_pitch
                    || width > dst_stride
                    || uv_row_bytes > dst_stride
                {
                    return false;
                }
                let (dst_y, dst_uv) = dst.split_at_mut(dst_uv_offset);
                copy_plane_lock2d(
                    src,
                    scanline0_offset,
                    pitch,
                    dst_y,
                    dst_stride,
                    width,
                    height,
                )
                .is_ok()
                    && copy_plane_lock2d(
                        src,
                        uv_offset,
                        pitch,
                        dst_uv,
                        dst_stride,
                        uv_row_bytes,
                        uv_rows,
                    )
                    .is_ok()
            }
        }
        FrameFormat::Yuyv => copy_plane_lock2d(
            src,
            scanline0_offset,
            pitch,
            dst,
            dst_stride,
            width * 2,
            height,
        )
        .is_ok(),
        FrameFormat::Bgra8Unorm | FrameFormat::Rgba8Unorm => copy_plane_lock2d(
            src,
            scanline0_offset,
            pitch,
            dst,
            dst_stride,
            width * 4,
            height,
        )
        .is_ok(),
        _ => false,
    }
}

fn copy_lock2d(
    scanline0: *mut u8,
    pitch: isize,
    format: FrameFormat,
    width: usize,
    height: usize,
    dst: &mut [u8],
    dst_stride: usize,
) -> bool {
    if scanline0.is_null() || pitch == 0 {
        return false;
    }
    let abs_pitch = pitch.unsigned_abs();
    match format {
        FrameFormat::Nv12 => {
            let uv_rows = height.div_ceil(2);
            let uv_row_bytes = width.div_ceil(2) * 2;
            let Some(y_bytes) = height.checked_mul(abs_pitch) else {
                return false;
            };
            let Some(uv_back_span) = uv_rows
                .checked_sub(1)
                .and_then(|r| r.checked_mul(abs_pitch))
            else {
                return false;
            };
            if pitch >= 0 {
                let Some(total_len) = uv_back_span
                    .checked_add(uv_row_bytes)
                    .and_then(|uv_span| y_bytes.checked_add(uv_span))
                else {
                    return false;
                };
                // SAFETY: `Lock2D` guarantees the locked 2D NV12 surface covers
                // `height` luma rows plus `uv_rows` chroma rows at `pitch`.
                let src = unsafe { std::slice::from_raw_parts(scanline0, total_len) };
                copy_nv12(
                    src,
                    abs_pitch,
                    &src[y_bytes..],
                    abs_pitch,
                    width,
                    height,
                    dst,
                    dst_stride,
                )
                .is_ok()
            } else {
                let Some(dst_uv_offset) = height.checked_mul(dst_stride) else {
                    return false;
                };
                if dst_uv_offset > dst.len()
                    || width > abs_pitch
                    || uv_row_bytes > abs_pitch
                    || width > dst_stride
                    || uv_row_bytes > dst_stride
                {
                    return false;
                }
                let Some(back_span) = y_bytes.checked_add(uv_back_span) else {
                    return false;
                };
                let Some(total_len) = back_span.checked_add(width) else {
                    return false;
                };
                // SAFETY: for negative pitch, `scanline0` points to Y row 0
                // (highest row address); UV rows precede Y row `height - 1`,
                // so the locked surface starts `back_span` bytes earlier.
                let buf_start = unsafe { scanline0.sub(back_span) };
                // SAFETY: `Lock2D` guarantees `total_len` readable bytes from
                // `buf_start` until `Unlock2D`.
                let src = unsafe { std::slice::from_raw_parts(buf_start, total_len) };
                let (dst_y, dst_uv) = dst.split_at_mut(dst_uv_offset);
                copy_plane_lock2d(src, back_span, pitch, dst_y, dst_stride, width, height).is_ok()
                    && copy_plane_lock2d(
                        src,
                        uv_back_span,
                        pitch,
                        dst_uv,
                        dst_stride,
                        uv_row_bytes,
                        uv_rows,
                    )
                    .is_ok()
            }
        }
        FrameFormat::Yuyv | FrameFormat::Bgra8Unorm | FrameFormat::Rgba8Unorm => {
            let bpp = if matches!(format, FrameFormat::Yuyv) {
                2
            } else {
                4
            };
            let Some(row_bytes) = width.checked_mul(bpp) else {
                return false;
            };
            let Some(back_span) = height.checked_sub(1).and_then(|r| r.checked_mul(abs_pitch))
            else {
                return false;
            };
            let Some(total_len) = back_span.checked_add(row_bytes) else {
                return false;
            };
            let (buf_start, scanline0_offset) = if pitch >= 0 {
                (scanline0, 0)
            } else {
                // SAFETY: for negative pitch, `scanline0` points to the bottom
                // row in memory and the image extends `back_span` bytes earlier.
                (unsafe { scanline0.sub(back_span) }, back_span)
            };
            // SAFETY: `Lock2D` guarantees the locked surface spans `total_len`
            // bytes starting from `buf_start` until `Unlock2D`.
            let src = unsafe { std::slice::from_raw_parts(buf_start, total_len) };
            copy_plane_lock2d(
                src,
                scanline0_offset,
                pitch,
                dst,
                dst_stride,
                row_bytes,
                height,
            )
            .is_ok()
        }
        _ => false,
    }
}

#[allow(clippy::too_many_arguments)]
fn copy_linear_lock(
    buf_start: *mut u8,
    len: usize,
    stride: isize,
    format: FrameFormat,
    width: usize,
    height: usize,
    dst: &mut [u8],
    dst_stride: usize,
) -> bool {
    if buf_start.is_null() || stride == 0 {
        return false;
    }
    // SAFETY: `IMFMediaBuffer::Lock` guarantees `len` readable bytes from
    // `buf_start` until `Unlock`.
    let src = unsafe { std::slice::from_raw_parts(buf_start, len) };
    match format {
        FrameFormat::Nv12 => {
            if stride < 0 {
                return false;
            }
            let abs_stride = stride as usize;
            let Some(uv_offset) = height.checked_mul(abs_stride) else {
                return false;
            };
            if uv_offset > src.len() {
                return false;
            }
            copy_nv12(
                src,
                abs_stride,
                &src[uv_offset..],
                abs_stride,
                width,
                height,
                dst,
                dst_stride,
            )
            .is_ok()
        }
        FrameFormat::Yuyv => {
            copy_plane_lock(src, stride, dst, dst_stride, width * 2, height).is_ok()
        }
        FrameFormat::Bgra8Unorm | FrameFormat::Rgba8Unorm => {
            copy_plane_lock(src, stride, dst, dst_stride, width * 4, height).is_ok()
        }
        _ => false,
    }
}

/// Returns `true` if the enumerated Media Foundation video capture device is
/// GreenCam's own virtual camera (matched case-insensitively by CLSID inside
/// the symbolic link, or by exact friendly name `"GreenCam"`).
pub(crate) fn is_self_virtual_camera(symbolic_link: &str, friendly_name: Option<&str>) -> bool {
    let clsid_bare = GREENCAM_VCAM_CLSID_STR.trim_matches(|c| c == '{' || c == '}');
    if contains_ascii_case_insensitive(symbolic_link, clsid_bare) {
        return true;
    }
    if let Some(name) = friendly_name {
        if name
            .trim()
            .eq_ignore_ascii_case(GREENCAM_VCAM_FRIENDLY_NAME)
        {
            return true;
        }
    }
    false
}

fn contains_ascii_case_insensitive(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n))
}

/// Lists connected Media Foundation video capture cameras that expose at least
/// one supported RGB/YUV/MJPG mode (filters IR/depth-only `L8`/`D16` cameras
/// and excludes GreenCam's own virtual camera).
pub(crate) fn enumerate_devices() -> Vec<CaptureDeviceInfo> {
    catch_unwind(|| {
        let _com = ComGuard::init_mta();
        let Ok(_mf) = MfRuntimeGuard::acquire() else {
            return Vec::new();
        };
        let Ok(activates) = enum_video_activates() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for activate in &activates {
            let Some(sym_link) = get_allocated_string(
                activate,
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK,
            ) else {
                continue;
            };
            let friendly_name =
                get_allocated_string(activate, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME);
            if is_self_virtual_camera(&sym_link, friendly_name.as_deref()) {
                continue;
            }
            // SAFETY: activate briefly to inspect native modes so IR/depth-only
            // cameras (`L8`/`D16`) are skipped.
            let Ok(source) = (unsafe { activate.ActivateObject::<IMFMediaSource>() }) else {
                continue;
            };
            let has_mode = !enumerate_native_modes(&source).is_empty();
            // SAFETY: always shut down before moving on or dropping `_mf`.
            let _ = unsafe { source.Shutdown() };
            drop(source);
            if !has_mode {
                continue;
            }
            let label = friendly_name
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| sym_link.clone());
            out.push(CaptureDeviceInfo {
                device_id: sym_link,
                label,
                is_mock: false,
            });
        }
        out
    })
    .unwrap_or_default()
}

/// Opens the Media Foundation capture device matching `req.device_id`
/// (symbolic link; `None` picks the first camera with supported modes).
pub(crate) fn open(req: CaptureReq) -> Result<OpenedCapture, HostError> {
    let mut capture = WinCapture::new();
    let layout = capture.open(req)?;
    let diagnostics = capture.diagnostics();
    let wire_format = diagnostics.as_ref().map(|diag| diag.raw_format);
    let device_id = diagnostics.map(|diag| diag.device_id);
    Ok(OpenedCapture {
        capture: Box::new(capture),
        layout,
        wire_format,
        device_id,
    })
}

#[cfg(test)]
mod tests {
    use super::is_self_virtual_camera;

    #[test]
    fn self_virtual_camera_filter_matches_clsid_and_friendly_name() {
        assert!(is_self_virtual_camera(
            r"\\?\SWD#MF#VCAM_{7E3F6B4A-9C21-4D88-B5A2-3F1D6E9C4B20}#GLOBAL",
            Some("Some Camera"),
        ));
        assert!(is_self_virtual_camera(
            r"\\?\swd#mf#vcam_7e3f6b4a-9c21-4d88-b5a2-3f1d6e9c4b20#global",
            None,
        ));
        assert!(is_self_virtual_camera(
            r"\\?\SWD#MF#VCAM_UNKNOWN",
            Some("  GreenCam  "),
        ));
        assert!(is_self_virtual_camera(
            r"\\?\SWD#MF#VCAM_UNKNOWN",
            Some("greencam"),
        ));
        assert!(!is_self_virtual_camera(
            r"\\?\usb#vid_046d&pid_0825&mi_00#6&12345&0&0000",
            Some("HD Webcam C270"),
        ));
        assert!(!is_self_virtual_camera(
            r"\\?\usb#vid_046d&pid_0825&mi_00#6&12345&0&0000",
            Some("GreenCamera USB"),
        ));
        assert!(!is_self_virtual_camera(
            r"\\?\usb#vid_046d&pid_0825&mi_00#6&12345&0&0000",
            None,
        ));
    }
}
