//! Session 0 (`NT AUTHORITY\LOCAL SERVICE`) cross-session IPC reader (spec §6.1–§6.2).
//!
//! Creates or opens `Global\GreenCamVCam_v1` (frame ring) and
//! `Global\GreenCamVCamCtrl_v1` (consumer refcount page) with explicit
//! least-privilege SDDL DACLs — never a `NULL` DACL.

#![allow(unsafe_code)]

use std::ffi::c_void;
use std::sync::Mutex;
use std::sync::atomic::Ordering;

use windows::Win32::Foundation::{
    CloseHandle, E_FAIL, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HLOCAL, INVALID_HANDLE_VALUE,
    LocalFree,
};
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP, FILE_MAP_READ, FILE_MAP_WRITE, MEMORY_MAPPED_VIEW_ADDRESS,
    MapViewOfFile, OpenFileMappingW, PAGE_READWRITE, UnmapViewOfFile,
};
use windows::Win32::System::Performance::QueryPerformanceCounter;
use windows::core::{BOOL, HRESULT, PCWSTR};

use crate::vcam_shm::{
    self, ReadFrameResult, VCAM_CTRL_MAGIC, VCAM_CTRL_NAME, VCAM_MAX_HEIGHT, VCAM_MAX_WIDTH,
    VCAM_SHM_MAGIC, VCAM_SHM_NAME, VCAM_SHM_VERSION, VcamCtrlPage, VcamShmLayout,
};
use crate::wide_null;

/// Frame ring DACL: `LOCAL SERVICE` (creator/owner) & `SYSTEM` get GA; interactive
/// user (`IU`) gets GRGW so unprivileged `greencam.exe` can publish frames.
const SHM_SDDL: &str = "D:P(A;;GA;;;SY)(A;;GA;;;LS)(A;;GRGW;;;IU)";

/// Control page DACL: `LOCAL SERVICE` & `SYSTEM` get GA; interactive user (`IU`)
/// gets GR only (read-only view of `consumer_attached`).
const CTRL_SDDL: &str = "D:P(A;;GA;;;SY)(A;;GA;;;LS)(A;;GR;;;IU)";

pub(crate) const DEFAULT_WIDTH: u32 = VCAM_MAX_WIDTH;
pub(crate) const DEFAULT_HEIGHT: u32 = VCAM_MAX_HEIGHT;
pub(crate) const DEFAULT_FPS: u32 = 30;

pub(crate) enum FrameRead {
    Live { pts_ns: u64 },
    Placeholder,
}

struct SecurityDescGuard(PSECURITY_DESCRIPTOR);

impl Drop for SecurityDescGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` was allocated by `ConvertStringSecurityDescriptorToSecurityDescriptorW`
            // and must be freed with `LocalFree`.
            let _ = unsafe { LocalFree(Some(HLOCAL(self.0.0))) };
        }
    }
}

struct MappingGuard {
    handle: HANDLE,
    view: MEMORY_MAPPED_VIEW_ADDRESS,
    byte_len: usize,
    created_new: bool,
}

// SAFETY: kernel file-mapping handles and mapped views are valid across threads
// while kept alive; access to `MappingGuard` is synchronized via `Mutex`.
unsafe impl Send for MappingGuard {}
// SAFETY: same as `Send` above; consumer never mutates the frame ring mapping.
unsafe impl Sync for MappingGuard {}

impl MappingGuard {
    fn create_or_open(
        name: &str,
        byte_len: usize,
        sddl: &str,
        open_access: FILE_MAP,
        map_access: FILE_MAP,
    ) -> Result<Self, HRESULT> {
        let name_w = wide_null(name);
        let sddl_w = wide_null(sddl);
        let mut sd = PSECURITY_DESCRIPTOR::default();

        // SAFETY: `sddl_w` is NUL-terminated and `sd` receives a heap-allocated security descriptor.
        let sd_ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                PCWSTR(sddl_w.as_ptr()),
                SDDL_REVISION_1,
                &mut sd,
                None,
            )
        };
        if sd_ok.is_err() || sd.is_invalid() {
            return Err(E_FAIL);
        }
        let _sd_guard = SecurityDescGuard(sd);

        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0,
            bInheritHandle: BOOL(0),
        };

        let size_high = ((byte_len as u64) >> 32) as u32;
        let size_low = (byte_len as u64) as u32;

        // SAFETY: explicit least-privilege SDDL DACL is attached via `sa`; `name_w` is NUL-terminated.
        let (handle, created_new) = match unsafe {
            CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                Some(&sa),
                PAGE_READWRITE,
                size_high,
                size_low,
                PCWSTR(name_w.as_ptr()),
            )
        } {
            Ok(h) if !h.is_invalid() => {
                // SAFETY: reads thread-local Win32 error immediately after `CreateFileMappingW`.
                let existed = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
                (h, !existed)
            }
            _ => {
                // Fallback when the mapping already exists under a creator ACL we may open
                // with `open_access` (e.g. dev mode when producer started first).
                // SAFETY: `name_w` is NUL-terminated.
                let h = unsafe { OpenFileMappingW(open_access.0, false, PCWSTR(name_w.as_ptr())) }
                    .map_err(|err| err.code())?;
                if h.is_invalid() {
                    return Err(E_FAIL);
                }
                (h, false)
            }
        };

        // SAFETY: `handle` is a valid section handle sized for `byte_len`.
        let view = unsafe { MapViewOfFile(handle, map_access, 0, 0, byte_len) };
        if view.Value.is_null() {
            // SAFETY: closes the valid mapping handle on map failure.
            let _ = unsafe { CloseHandle(handle) };
            return Err(E_FAIL);
        }

        Ok(Self {
            handle,
            view,
            byte_len,
            created_new,
        })
    }

    fn as_ptr(&self) -> *const c_void {
        self.view.Value
    }

    fn as_mut_ptr(&self) -> *mut c_void {
        self.view.Value
    }
}

impl Drop for MappingGuard {
    fn drop(&mut self) {
        if !self.view.Value.is_null() {
            // SAFETY: `self.view` came from `MapViewOfFile` and is unmapped once on drop.
            let _ = unsafe { UnmapViewOfFile(self.view) };
            self.view.Value = std::ptr::null_mut();
        }
        if !self.handle.is_invalid() {
            // SAFETY: `self.handle` is owned by this guard and closed once on drop.
            let _ = unsafe { CloseHandle(self.handle) };
            self.handle = HANDLE::default();
        }
    }
}

struct IpcMappings {
    shm: Option<MappingGuard>,
    ctrl: Option<MappingGuard>,
    attached: bool,
}

pub(crate) struct IpcReader {
    state: Mutex<IpcMappings>,
}

impl IpcReader {
    pub(crate) fn new() -> Self {
        let mut reader = IpcMappings {
            shm: None,
            ctrl: None,
            attached: false,
        };
        Self::ensure_open_locked(&mut reader);
        Self {
            state: Mutex::new(reader),
        }
    }

    fn ensure_open_locked(st: &mut IpcMappings) {
        if st.shm.is_none() {
            let shm_len = std::mem::size_of::<VcamShmLayout>();
            if let Ok(m) = MappingGuard::create_or_open(
                VCAM_SHM_NAME,
                shm_len,
                SHM_SDDL,
                FILE_MAP_READ,
                FILE_MAP_READ,
            ) {
                st.shm = Some(m);
            }
        }
        if st.ctrl.is_none() {
            let ctrl_len = std::mem::size_of::<VcamCtrlPage>();
            let rw = FILE_MAP(FILE_MAP_READ.0 | FILE_MAP_WRITE.0);
            if let Ok(m) = MappingGuard::create_or_open(VCAM_CTRL_NAME, ctrl_len, CTRL_SDDL, rw, rw)
            {
                if m.created_new {
                    // SAFETY: newly created zero-initialized mapping owned by this call before
                    // any consumer refcount update; `byte_len == size_of::<VcamCtrlPage>()` and
                    // `MapViewOfFile` returns 64 KB-aligned memory.
                    unsafe {
                        let page = &mut *m.as_mut_ptr().cast::<VcamCtrlPage>();
                        page.magic = VCAM_CTRL_MAGIC;
                        page.version = VCAM_SHM_VERSION;
                    }
                }
                st.ctrl = Some(m);
            }
        }
    }

    /// Increments `consumer_attached` in the control page (idempotent per `IpcReader`).
    pub(crate) fn attach_consumer(&self) {
        let mut st = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Self::ensure_open_locked(&mut st);
        if st.attached {
            return;
        }
        if let Some(ctrl) = st.ctrl.as_ref()
            && ctrl.byte_len >= std::mem::size_of::<VcamCtrlPage>()
        {
            // SAFETY: mapping covers `VcamCtrlPage` and is 64 KB-aligned.
            let page = unsafe { &*ctrl.as_ptr().cast::<VcamCtrlPage>() };
            if page.magic == VCAM_CTRL_MAGIC && page.version == VCAM_SHM_VERSION {
                page.consumer_attached.fetch_add(1, Ordering::AcqRel);
                st.attached = true;
            }
        }
    }

    /// Decrements `consumer_attached` in the control page (idempotent per `IpcReader`).
    pub(crate) fn detach_consumer(&self) {
        let mut st = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !st.attached {
            return;
        }
        st.attached = false;
        if let Some(ctrl) = st.ctrl.as_ref()
            && ctrl.byte_len >= std::mem::size_of::<VcamCtrlPage>()
        {
            // SAFETY: mapping covers `VcamCtrlPage` and is 64 KB-aligned.
            let page = unsafe { &*ctrl.as_ptr().cast::<VcamCtrlPage>() };
            if page.magic == VCAM_CTRL_MAGIC && page.version == VCAM_SHM_VERSION {
                let _ =
                    page.consumer_attached
                        .try_update(Ordering::AcqRel, Ordering::Acquire, |v| {
                            Some(v.saturating_sub(1))
                        });
            }
        }
    }

    /// Reads the producer's active NV12 layout from the ring header, defaulting to
    /// `1920x1080 @ 30fps` when unattached or not yet initialized.
    pub(crate) fn active_format(&self) -> (u32, u32, u32, u32) {
        let mut st = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Self::ensure_open_locked(&mut st);
        if let Some(shm) = st.shm.as_ref()
            && shm.byte_len >= std::mem::size_of::<VcamShmLayout>()
        {
            // SAFETY: mapping covers `VcamShmLayout` and is 64 KB-aligned.
            let layout = unsafe { &*shm.as_ptr().cast::<VcamShmLayout>() };
            let h = &layout.header;
            if h.magic.load(Ordering::Acquire) == VCAM_SHM_MAGIC
                && h.version.load(Ordering::Acquire) == VCAM_SHM_VERSION
            {
                let w = h.width.load(Ordering::Acquire);
                let ht = h.height.load(Ordering::Acquire);
                let stride = h.stride_bytes.load(Ordering::Acquire);
                let fps = h.fps.load(Ordering::Acquire);
                if (2..=VCAM_MAX_WIDTH).contains(&w)
                    && (2..=VCAM_MAX_HEIGHT).contains(&ht)
                    && w.is_multiple_of(2)
                    && ht.is_multiple_of(2)
                    && stride >= w
                    && fps <= 240
                {
                    let resolved_fps = if fps == 0 { DEFAULT_FPS } else { fps };
                    return (w, ht, stride, resolved_fps);
                }
            }
        }
        (DEFAULT_WIDTH, DEFAULT_HEIGHT, DEFAULT_WIDTH, DEFAULT_FPS)
    }

    /// Reads the latest stable NV12 frame into `dst`, or fills a neutral dark-slate
    /// placeholder when the producer is missing, empty, or stale (> 250 ms).
    pub(crate) fn read_frame(
        &self,
        dst: &mut [u8],
        width: u32,
        height: u32,
        stride_bytes: u32,
    ) -> FrameRead {
        let now_qpc = query_qpc();
        let mut st = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Self::ensure_open_locked(&mut st);

        if let Some(shm) = st.shm.as_ref()
            && shm.byte_len >= std::mem::size_of::<VcamShmLayout>()
        {
            // SAFETY: mapping covers `VcamShmLayout` and is 64 KB-aligned; read-only view.
            let layout = unsafe { &*shm.as_ptr().cast::<VcamShmLayout>() };
            if let ReadFrameResult::Frame {
                pts_ns,
                width: fw,
                height: fh,
                stride_bytes: fs,
                ..
            } = layout.read_latest_nv12(dst, now_qpc)
                && (fw, fh, fs) == (width, height, stride_bytes)
            {
                return FrameRead::Live { pts_ns };
            }
        }

        vcam_shm::fill_placeholder_nv12(dst, width, height, stride_bytes);
        FrameRead::Placeholder
    }
}

impl Drop for IpcReader {
    fn drop(&mut self) {
        self.detach_consumer();
    }
}

fn query_qpc() -> u64 {
    let mut counter = 0_i64;
    // SAFETY: `counter` is a valid writable `i64`.
    let _ = unsafe { QueryPerformanceCounter(&mut counter) };
    counter.max(0) as u64
}
