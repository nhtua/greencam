//! Manual COM implementation of `IMFMediaStream` with fps-paced `RequestSample`
//! delivery via `MFScheduleWorkItem` and `MFCreate2DMediaBuffer` NV12 output (spec §6.1).

#![allow(unsafe_code)]

use std::collections::VecDeque;
use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use windows::Win32::Foundation::{E_FAIL, E_NOINTERFACE, E_POINTER, S_OK};
use windows::Win32::Media::MediaFoundation::{
    IMF2DBuffer, IMF2DBuffer2, IMFAsyncCallback, IMFAsyncCallback_Vtbl, IMFAsyncResult,
    IMFMediaBuffer, IMFMediaEventGenerator, IMFMediaEventGenerator_Vtbl, IMFMediaEventQueue,
    IMFMediaSource, IMFMediaStream, IMFMediaStream_Vtbl, IMFMediaType, IMFStreamDescriptor,
    MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS, MEMediaSample, MEStreamStarted, MEStreamStopped,
    MF_E_MEDIA_SOURCE_WRONGSTATE, MF_E_SHUTDOWN, MF_MT_ALL_SAMPLES_INDEPENDENT,
    MF_MT_DEFAULT_STRIDE, MF_MT_FIXED_SIZE_SAMPLES, MF_MT_FRAME_RATE, MF_MT_FRAME_RATE_RANGE_MAX,
    MF_MT_FRAME_RATE_RANGE_MIN, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE,
    MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SAMPLE_SIZE, MF_MT_SUBTYPE, MF2DBuffer_LockFlags_Write,
    MFASYNC_CALLBACK_QUEUE_MULTITHREADED, MFCancelWorkItem, MFCreate2DMediaBuffer,
    MFCreateEventQueue, MFCreateMediaType, MFCreateSample, MFCreateStreamDescriptor,
    MFGetSystemTime, MFMediaType_Video, MFSampleExtension_Token, MFScheduleWorkItem,
    MFVideoFormat_NV12, MFVideoInterlace_Progressive,
};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::core::{GUID, HRESULT, IUnknown, IUnknown_Vtbl, Interface};

use crate::ipc::{FrameRead, IpcReader};
use crate::{GREENCAM_ATTR_PTS_NS, obj_add, obj_sub};

const NV12_FOURCC: u32 = u32::from_le_bytes(*b"NV12");

#[inline]
fn pack_u32_pair(hi: u32, lo: u32) -> u64 {
    ((hi as u64) << 32) | (lo as u64)
}

pub(crate) fn create_stream_descriptor(
    stream_id: u32,
    width: u32,
    height: u32,
    stride_bytes: u32,
    fps: u32,
) -> Result<IMFStreamDescriptor, HRESULT> {
    let media_type = build_nv12_media_type(width, height, stride_bytes, fps)?;
    let types = [Some(media_type.clone())];
    // SAFETY: `types` holds one valid NV12 `IMFMediaType`.
    let desc = unsafe { MFCreateStreamDescriptor(stream_id, &types) }.map_err(|e| e.code())?;
    // SAFETY: set the initial active media type on the descriptor's type handler.
    let handler = unsafe { desc.GetMediaTypeHandler() }.map_err(|e| e.code())?;
    // SAFETY: `media_type` is the single advertised type.
    unsafe { handler.SetCurrentMediaType(&media_type) }.map_err(|e| e.code())?;
    Ok(desc)
}

fn build_nv12_media_type(
    width: u32,
    height: u32,
    stride_bytes: u32,
    fps: u32,
) -> Result<IMFMediaType, HRESULT> {
    // SAFETY: creates a blank `IMFMediaType`.
    let mt = unsafe { MFCreateMediaType() }.map_err(|e| e.code())?;
    let fps = fps.max(1);
    let sample_size = width.saturating_mul(height).saturating_mul(3) / 2;
    let rate = pack_u32_pair(fps, 1);
    // SAFETY: `mt` is a valid `IMFMediaType`.
    unsafe {
        mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .map_err(|e| e.code())?;
        mt.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)
            .map_err(|e| e.code())?;
        mt.SetUINT64(&MF_MT_FRAME_SIZE, pack_u32_pair(width, height))
            .map_err(|e| e.code())?;
        mt.SetUINT64(&MF_MT_FRAME_RATE, rate)
            .map_err(|e| e.code())?;
        mt.SetUINT64(&MF_MT_FRAME_RATE_RANGE_MIN, rate)
            .map_err(|e| e.code())?;
        mt.SetUINT64(&MF_MT_FRAME_RATE_RANGE_MAX, rate)
            .map_err(|e| e.code())?;
        mt.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u32_pair(1, 1))
            .map_err(|e| e.code())?;
        mt.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
            .map_err(|e| e.code())?;
        mt.SetUINT32(&MF_MT_ALL_SAMPLES_INDEPENDENT, 1)
            .map_err(|e| e.code())?;
        mt.SetUINT32(&MF_MT_FIXED_SIZE_SAMPLES, 1)
            .map_err(|e| e.code())?;
        mt.SetUINT32(&MF_MT_DEFAULT_STRIDE, stride_bytes)
            .map_err(|e| e.code())?;
        mt.SetUINT32(&MF_MT_SAMPLE_SIZE, sample_size)
            .map_err(|e| e.code())?;
    }
    Ok(mt)
}

struct SendUnknown(IUnknown);

// SAFETY: request tokens are opaque COM `IUnknown` objects transferred across
// MF work-queue callbacks (MTA).
unsafe impl Send for SendUnknown {}

struct StreamInner {
    running: bool,
    shutdown: bool,
    next_due_hns: i64,
    timer_key: Option<u64>,
    pending_tokens: VecDeque<Option<SendUnknown>>,
    scratch: Vec<u8>,
}

pub(crate) struct MediaStreamState {
    ipc: Arc<IpcReader>,
    event_queue: IMFMediaEventQueue,
    stream_desc: IMFStreamDescriptor,
    width: u32,
    height: u32,
    stride_bytes: u32,
    frame_duration_hns: i64,
    inner: Mutex<StreamInner>,
}

// SAFETY: `event_queue` and `stream_desc` are thread-safe MF objects; mutable
// scheduling state and scratch memory are synchronized by `inner: Mutex`.
unsafe impl Send for MediaStreamState {}
// SAFETY: same as `Send`.
unsafe impl Sync for MediaStreamState {}

impl MediaStreamState {
    pub(crate) fn new(
        ipc: Arc<IpcReader>,
        stream_desc: IMFStreamDescriptor,
        width: u32,
        height: u32,
        stride_bytes: u32,
        fps: u32,
    ) -> Result<Self, HRESULT> {
        // SAFETY: creates MF event queue for this stream.
        let event_queue = unsafe { MFCreateEventQueue() }.map_err(|e| e.code())?;
        let fps = fps.max(1);
        let frame_duration_hns = 10_000_000_i64 / i64::from(fps);
        let scratch_len = (stride_bytes as usize)
            .saturating_mul(height as usize)
            .saturating_mul(3)
            / 2;
        Ok(Self {
            ipc,
            event_queue,
            stream_desc,
            width,
            height,
            stride_bytes,
            frame_duration_hns,
            inner: Mutex::new(StreamInner {
                running: false,
                shutdown: false,
                next_due_hns: 0,
                timer_key: None,
                pending_tokens: VecDeque::new(),
                scratch: vec![0_u8; scratch_len],
            }),
        })
    }

    pub(crate) fn start(&self, var_start_pos: *const PROPVARIANT) {
        {
            let mut st = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            if st.shutdown {
                return;
            }
            st.running = true;
            st.next_due_hns = 0;
        }
        let guid_null = GUID::zeroed();
        // SAFETY: queues `MEStreamStarted` on the stream event queue.
        let _ = unsafe {
            self.event_queue.QueueEventParamVar(
                MEStreamStarted.0 as u32,
                &guid_null,
                S_OK,
                var_start_pos,
            )
        };
    }

    pub(crate) fn stop(&self) {
        let timer_key = {
            let mut st = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            if st.shutdown {
                return;
            }
            st.running = false;
            st.pending_tokens.clear();
            st.timer_key.take()
        };
        if let Some(key) = timer_key {
            // SAFETY: cancels a pending `MFScheduleWorkItem` timer.
            let _ = unsafe { MFCancelWorkItem(key) };
        }
        let guid_null = GUID::zeroed();
        // SAFETY: queues `MEStreamStopped` on the stream event queue.
        let _ = unsafe {
            self.event_queue.QueueEventParamVar(
                MEStreamStopped.0 as u32,
                &guid_null,
                S_OK,
                std::ptr::null(),
            )
        };
    }

    pub(crate) fn shutdown(&self) {
        let timer_key = {
            let mut st = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            if st.shutdown {
                return;
            }
            st.shutdown = true;
            st.running = false;
            st.pending_tokens.clear();
            st.timer_key.take()
        };
        if let Some(key) = timer_key {
            // SAFETY: cancels a pending `MFScheduleWorkItem` timer.
            let _ = unsafe { MFCancelWorkItem(key) };
        }
        // SAFETY: shuts down MF's `IMFMediaEventQueue`.
        let _ = unsafe { self.event_queue.Shutdown() };
    }

    fn request_sample(self: &Arc<Self>, token: Option<SendUnknown>) -> HRESULT {
        // SAFETY: monotonic Media Foundation system clock (100-ns units).
        let now_hns = unsafe { MFGetSystemTime() };
        let immediate = {
            let mut st = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            if st.shutdown {
                return MF_E_SHUTDOWN;
            }
            if !st.running {
                return MF_E_MEDIA_SOURCE_WRONGSTATE;
            }
            if st.pending_tokens.is_empty() && now_hns >= st.next_due_hns {
                st.next_due_hns = now_hns.saturating_add(self.frame_duration_hns);
                true
            } else {
                let wait_hns = st.next_due_hns.saturating_sub(now_hns);
                st.pending_tokens.push_back(token);
                if st.timer_key.is_none() {
                    let delay_ms = (wait_hns / 10_000).max(1);
                    let cb = make_timer_callback(Arc::clone(self));
                    let mut key = 0_u64;
                    // SAFETY: negative timeout instructs `MFScheduleWorkItem` to wait `delay_ms` ms.
                    if unsafe {
                        MFScheduleWorkItem(&cb, None::<&IUnknown>, -delay_ms, Some(&mut key))
                    }
                    .is_ok()
                    {
                        st.timer_key = Some(key);
                    }
                }
                return S_OK;
            }
        };

        if immediate {
            return self.emit_sample(token, now_hns);
        }
        S_OK
    }

    fn on_timer(self: &Arc<Self>) {
        // SAFETY: monotonic Media Foundation system clock (100-ns units).
        let now_hns = unsafe { MFGetSystemTime() };
        let (token, reschedule_ms) = {
            let mut st = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            st.timer_key = None;
            if st.shutdown || !st.running {
                st.pending_tokens.clear();
                return;
            }
            let tok = match st.pending_tokens.pop_front() {
                Some(t) => t,
                None => return,
            };
            st.next_due_hns = now_hns.saturating_add(self.frame_duration_hns);
            let next_ms = if st.pending_tokens.is_empty() {
                None
            } else {
                Some((self.frame_duration_hns / 10_000).max(1))
            };
            (tok, next_ms)
        };

        let _ = self.emit_sample(token, now_hns);

        if let Some(delay_ms) = reschedule_ms {
            let mut st = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            if !st.shutdown && st.running && !st.pending_tokens.is_empty() && st.timer_key.is_none()
            {
                let cb = make_timer_callback(Arc::clone(self));
                let mut key = 0_u64;
                // SAFETY: schedules the next paced sample delivery.
                if unsafe { MFScheduleWorkItem(&cb, None::<&IUnknown>, -delay_ms, Some(&mut key)) }
                    .is_ok()
                {
                    st.timer_key = Some(key);
                }
            }
        }
    }

    fn emit_sample(&self, token: Option<SendUnknown>, sample_time_hns: i64) -> HRESULT {
        // SAFETY: creates a blank `IMFSample`.
        let sample = match unsafe { MFCreateSample() } {
            Ok(s) => s,
            Err(e) => return e.code(),
        };
        // SAFETY: allocates a 2D NV12 buffer suitable for Frame Server consumption.
        let buffer =
            match unsafe { MFCreate2DMediaBuffer(self.width, self.height, NV12_FOURCC, false) } {
                Ok(b) => b,
                Err(e) => return e.code(),
            };

        let read_kind = {
            let mut st = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            let kind =
                self.ipc
                    .read_frame(&mut st.scratch, self.width, self.height, self.stride_bytes);
            if let Err(hr) = copy_nv12_to_buffer(
                &buffer,
                &st.scratch,
                self.width,
                self.height,
                self.stride_bytes,
            ) {
                return hr;
            }
            kind
        };

        // SAFETY: attaches the populated NV12 buffer and stamps timestamps on the sample.
        unsafe {
            if let Err(e) = sample.AddBuffer(&buffer) {
                return e.code();
            }
            let _ = sample.SetSampleTime(sample_time_hns);
            let _ = sample.SetSampleDuration(self.frame_duration_hns);
            if let FrameRead::Live { pts_ns } = read_kind {
                let _ = sample.SetUINT64(&GREENCAM_ATTR_PTS_NS, pts_ns);
            }
            if let Some(tok) = token {
                let _ = sample.SetUnknown(&MFSampleExtension_Token, &tok.0);
            }
        }

        let guid_null = GUID::zeroed();
        // SAFETY: delivers `MEMediaSample` to the stream event queue.
        match unsafe {
            self.event_queue
                .QueueEventParamUnk(MEMediaSample.0 as u32, &guid_null, S_OK, &sample)
        } {
            Ok(()) => S_OK,
            Err(e) => e.code(),
        }
    }
}

fn copy_nv12_to_buffer(
    buffer: &IMFMediaBuffer,
    src: &[u8],
    width: u32,
    height: u32,
    src_stride: u32,
) -> Result<(), HRESULT> {
    let w = width as usize;
    let h = height as usize;
    let ss = src_stride as usize;
    let uv_h = h / 2;

    if let Ok(buf2d2) = buffer.cast::<IMF2DBuffer2>() {
        let mut scanline0: *mut u8 = std::ptr::null_mut();
        let mut pitch: i32 = 0;
        let mut buf_start: *mut u8 = std::ptr::null_mut();
        let mut buf_len: u32 = 0;
        // SAFETY: locks the 2D NV12 buffer for writing via `IMF2DBuffer2::Lock2DSize`.
        unsafe {
            buf2d2
                .Lock2DSize(
                    MF2DBuffer_LockFlags_Write,
                    &mut scanline0,
                    &mut pitch,
                    &mut buf_start,
                    &mut buf_len,
                )
                .map_err(|e| e.code())?;
        }
        // SAFETY: `scanline0` and `pitch` describe the locked 2D NV12 plane layout.
        let copy_res = unsafe {
            copy_nv12_planes(
                scanline0,
                pitch,
                buf_start,
                buf_len as usize,
                src,
                w,
                h,
                uv_h,
                ss,
            )
        };
        // SAFETY: balances the preceding `Lock2DSize` call.
        let _ = unsafe { buf2d2.Unlock2D() };
        let written = copy_res?;
        // SAFETY: updates the contiguous buffer length.
        let _ = unsafe { buffer.SetCurrentLength(written.min(buf_len as usize) as u32) };
        return Ok(());
    }

    if let Ok(buf2d) = buffer.cast::<IMF2DBuffer>() {
        let mut scanline0: *mut u8 = std::ptr::null_mut();
        let mut pitch: i32 = 0;
        // SAFETY: locks the 2D NV12 buffer for writing via `IMF2DBuffer::Lock2D`.
        unsafe {
            buf2d
                .Lock2D(&mut scanline0, &mut pitch)
                .map_err(|e| e.code())?;
        }
        // SAFETY: `scanline0` and `pitch` describe the locked 2D NV12 plane layout.
        let copy_res = unsafe {
            copy_nv12_planes(
                scanline0,
                pitch,
                std::ptr::null_mut(),
                usize::MAX,
                src,
                w,
                h,
                uv_h,
                ss,
            )
        };
        // SAFETY: balances the preceding `Lock2D` call.
        let _ = unsafe { buf2d.Unlock2D() };
        let written = copy_res?;
        // SAFETY: updates the contiguous buffer length.
        let _ = unsafe { buffer.SetCurrentLength(written as u32) };
        return Ok(());
    }

    let mut dst_ptr: *mut u8 = std::ptr::null_mut();
    let mut max_len: u32 = 0;
    // SAFETY: fallback linear lock on `IMFMediaBuffer`.
    unsafe {
        buffer
            .Lock(&mut dst_ptr, Some(&mut max_len), None)
            .map_err(|e| e.code())?;
    }
    let total = (ss.saturating_mul(h + uv_h)).min(src.len());
    let copy_len = total.min(max_len as usize);
    if !dst_ptr.is_null() && copy_len > 0 {
        // SAFETY: `dst_ptr` is valid for `max_len` bytes and `src` has at least `copy_len` bytes.
        unsafe { std::ptr::copy_nonoverlapping(src.as_ptr(), dst_ptr, copy_len) };
    }
    // SAFETY: balances the preceding `Lock` call.
    let _ = unsafe { buffer.Unlock() };
    // SAFETY: updates valid byte count.
    let _ = unsafe { buffer.SetCurrentLength(copy_len as u32) };
    Ok(())
}

#[allow(clippy::too_many_arguments)]
unsafe fn copy_nv12_planes(
    scanline0: *mut u8,
    pitch: i32,
    buf_start: *mut u8,
    buf_len: usize,
    src: &[u8],
    w: usize,
    h: usize,
    uv_h: usize,
    src_stride: usize,
) -> Result<usize, HRESULT> {
    if scanline0.is_null() || pitch == 0 {
        return Err(E_FAIL);
    }
    let abs_pitch = pitch.unsigned_abs() as usize;
    let copy_len = w.min(src_stride).min(abs_pitch);
    let total_rows = h + uv_h;
    let has_bounds = !buf_start.is_null() && buf_len != usize::MAX;
    let start_addr = buf_start as usize;
    let end_addr = start_addr.saturating_add(buf_len);

    for row in 0..total_rows {
        let src_off = row.saturating_mul(src_stride);
        if src_off.saturating_add(copy_len) > src.len() {
            break;
        }
        // SAFETY: caller holds the 2D lock on the buffer; bounds checked below when `buf_start` is known.
        let dst_row = if pitch > 0 {
            unsafe { scanline0.add(row * abs_pitch) }
        } else {
            unsafe { scanline0.sub(row * abs_pitch) }
        };
        if has_bounds {
            let row_addr = dst_row as usize;
            if row_addr < start_addr || row_addr.saturating_add(copy_len) > end_addr {
                return Err(E_FAIL);
            }
        }
        // SAFETY: `src` slice and `dst_row` are valid non-overlapping buffers for `copy_len` bytes.
        unsafe {
            std::ptr::copy_nonoverlapping(src.as_ptr().add(src_off), dst_row, copy_len);
        }
    }
    Ok(abs_pitch.saturating_mul(total_rows))
}

// ============================================================================
// IMFMediaStream COM object
// ============================================================================

#[repr(C)]
struct MediaStreamObj {
    vtbl: *const IMFMediaStream_Vtbl,
    ref_count: AtomicU32,
    parent_source: IMFMediaSource,
    state: Arc<MediaStreamState>,
}

static MEDIA_STREAM_VTBL: IMFMediaStream_Vtbl = IMFMediaStream_Vtbl {
    base__: IMFMediaEventGenerator_Vtbl {
        base__: IUnknown_Vtbl {
            QueryInterface: st_query_interface,
            AddRef: st_add_ref,
            Release: st_release,
        },
        GetEvent: st_get_event,
        BeginGetEvent: st_begin_get_event,
        EndGetEvent: st_end_get_event,
        QueueEvent: st_queue_event,
    },
    GetMediaSource: st_get_media_source,
    GetStreamDescriptor: st_get_stream_descriptor,
    RequestSample: st_request_sample,
};

pub(crate) fn create_media_stream(
    parent_source: IMFMediaSource,
    state: Arc<MediaStreamState>,
) -> IMFMediaStream {
    let raw = Box::into_raw(Box::new(MediaStreamObj {
        vtbl: &MEDIA_STREAM_VTBL,
        ref_count: AtomicU32::new(1),
        parent_source,
        state,
    }));
    obj_add();
    // SAFETY: `raw` is a valid heap-allocated `MediaStreamObj` with `ref_count == 1`.
    unsafe { IMFMediaStream::from_raw(raw.cast()) }
}

fn st_ref<'a>(this: *mut c_void) -> Option<&'a MediaStreamObj> {
    if this.is_null() {
        return None;
    }
    // SAFETY: caller guarantees `this` points to a live `MediaStreamObj`.
    Some(unsafe { &*this.cast::<MediaStreamObj>() })
}

unsafe extern "system" fn st_query_interface(
    this: *mut c_void,
    iid: *const GUID,
    out: *mut *mut c_void,
) -> HRESULT {
    catch_unwind(AssertUnwindSafe(|| {
        if out.is_null() {
            return E_POINTER;
        }
        // SAFETY: `out` was verified non-null.
        unsafe { *out = std::ptr::null_mut() };
        let Some(obj) = st_ref(this) else {
            return E_POINTER;
        };
        if iid.is_null() {
            return E_POINTER;
        }
        // SAFETY: `iid` was verified non-null.
        let req = unsafe { *iid };
        if req == <IUnknown as Interface>::IID
            || req == <IMFMediaEventGenerator as Interface>::IID
            || req == <IMFMediaStream as Interface>::IID
        {
            obj.ref_count.fetch_add(1, Ordering::Relaxed);
            // SAFETY: `out` was verified non-null.
            unsafe { *out = this };
            S_OK
        } else {
            E_NOINTERFACE
        }
    }))
    .unwrap_or(E_FAIL)
}

unsafe extern "system" fn st_add_ref(this: *mut c_void) -> u32 {
    catch_unwind(AssertUnwindSafe(|| {
        st_ref(this)
            .map(|o| o.ref_count.fetch_add(1, Ordering::Relaxed) + 1)
            .unwrap_or(0)
    }))
    .unwrap_or(1)
}

unsafe extern "system" fn st_release(this: *mut c_void) -> u32 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(obj) = st_ref(this) else {
            return 0;
        };
        let prev = obj.ref_count.fetch_sub(1, Ordering::Release);
        if prev == 1 {
            std::sync::atomic::fence(Ordering::Acquire);
            // SAFETY: no references remain; allocated via `Box::into_raw`.
            unsafe { drop(Box::from_raw(this.cast::<MediaStreamObj>())) };
            obj_sub();
            0
        } else {
            prev.saturating_sub(1)
        }
    }))
    .unwrap_or(0)
}

unsafe extern "system" fn st_get_event(
    this: *mut c_void,
    flags: MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS,
    pp_event: *mut *mut c_void,
) -> HRESULT {
    catch_unwind(AssertUnwindSafe(|| {
        if pp_event.is_null() {
            return E_POINTER;
        }
        // SAFETY: `pp_event` was verified non-null.
        unsafe { *pp_event = std::ptr::null_mut() };
        let Some(obj) = st_ref(this) else {
            return E_POINTER;
        };
        // SAFETY: delegates to MF's `IMFMediaEventQueue`.
        match unsafe { obj.state.event_queue.GetEvent(flags.0) } {
            Ok(ev) => {
                // SAFETY: `pp_event` was verified non-null; caller receives owning ref.
                unsafe { *pp_event = ev.into_raw().cast() };
                S_OK
            }
            Err(e) => e.code(),
        }
    }))
    .unwrap_or(E_FAIL)
}

unsafe extern "system" fn st_begin_get_event(
    this: *mut c_void,
    p_callback: *mut c_void,
    p_state: *mut c_void,
) -> HRESULT {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(obj) = st_ref(this) else {
            return E_POINTER;
        };
        // SAFETY: borrowed COM arguments for the duration of `BeginGetEvent`.
        let cb = unsafe { IMFAsyncCallback::from_raw_borrowed(&p_callback) };
        // SAFETY: borrowed COM argument for the duration of `BeginGetEvent`.
        let st = unsafe { IUnknown::from_raw_borrowed(&p_state) };
        // SAFETY: delegates to MF's `IMFMediaEventQueue`.
        match unsafe { obj.state.event_queue.BeginGetEvent(cb, st) } {
            Ok(()) => S_OK,
            Err(e) => e.code(),
        }
    }))
    .unwrap_or(E_FAIL)
}

unsafe extern "system" fn st_end_get_event(
    this: *mut c_void,
    p_result: *mut c_void,
    pp_event: *mut *mut c_void,
) -> HRESULT {
    catch_unwind(AssertUnwindSafe(|| {
        if pp_event.is_null() {
            return E_POINTER;
        }
        // SAFETY: `pp_event` was verified non-null.
        unsafe { *pp_event = std::ptr::null_mut() };
        let Some(obj) = st_ref(this) else {
            return E_POINTER;
        };
        // SAFETY: borrowed COM argument for the duration of `EndGetEvent`.
        let res = unsafe { IMFAsyncResult::from_raw_borrowed(&p_result) };
        // SAFETY: delegates to MF's `IMFMediaEventQueue`.
        match unsafe { obj.state.event_queue.EndGetEvent(res) } {
            Ok(ev) => {
                // SAFETY: `pp_event` was verified non-null; caller receives owning ref.
                unsafe { *pp_event = ev.into_raw().cast() };
                S_OK
            }
            Err(e) => e.code(),
        }
    }))
    .unwrap_or(E_FAIL)
}

unsafe extern "system" fn st_queue_event(
    this: *mut c_void,
    met: u32,
    guid_ext: *const GUID,
    hr_status: HRESULT,
    pv_value: *const PROPVARIANT,
) -> HRESULT {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(obj) = st_ref(this) else {
            return E_POINTER;
        };
        // SAFETY: delegates to MF's `IMFMediaEventQueue`.
        match unsafe {
            obj.state
                .event_queue
                .QueueEventParamVar(met, guid_ext, hr_status, pv_value)
        } {
            Ok(()) => S_OK,
            Err(e) => e.code(),
        }
    }))
    .unwrap_or(E_FAIL)
}

unsafe extern "system" fn st_get_media_source(
    this: *mut c_void,
    pp_source: *mut *mut c_void,
) -> HRESULT {
    catch_unwind(AssertUnwindSafe(|| {
        if pp_source.is_null() {
            return E_POINTER;
        }
        // SAFETY: `pp_source` was verified non-null.
        unsafe { *pp_source = std::ptr::null_mut() };
        let Some(obj) = st_ref(this) else {
            return E_POINTER;
        };
        if obj
            .state
            .inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .shutdown
        {
            return MF_E_SHUTDOWN;
        }
        // SAFETY: `pp_source` receives an owning reference to the parent source.
        unsafe { *pp_source = obj.parent_source.clone().into_raw().cast() };
        S_OK
    }))
    .unwrap_or(E_FAIL)
}

unsafe extern "system" fn st_get_stream_descriptor(
    this: *mut c_void,
    pp_sd: *mut *mut c_void,
) -> HRESULT {
    catch_unwind(AssertUnwindSafe(|| {
        if pp_sd.is_null() {
            return E_POINTER;
        }
        // SAFETY: `pp_sd` was verified non-null.
        unsafe { *pp_sd = std::ptr::null_mut() };
        let Some(obj) = st_ref(this) else {
            return E_POINTER;
        };
        if obj
            .state
            .inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .shutdown
        {
            return MF_E_SHUTDOWN;
        }
        // SAFETY: `pp_sd` receives an owning reference to the stream descriptor.
        unsafe { *pp_sd = obj.state.stream_desc.clone().into_raw().cast() };
        S_OK
    }))
    .unwrap_or(E_FAIL)
}

unsafe extern "system" fn st_request_sample(this: *mut c_void, p_token: *mut c_void) -> HRESULT {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(obj) = st_ref(this) else {
            return E_POINTER;
        };
        // SAFETY: borrow and clone optional token so it outlives `RequestSample`.
        let token =
            unsafe { IUnknown::from_raw_borrowed(&p_token) }.map(|t| SendUnknown(t.clone()));
        obj.state.request_sample(token)
    }))
    .unwrap_or(E_FAIL)
}

// ============================================================================
// IMFAsyncCallback for MFScheduleWorkItem pacing timer
// ============================================================================

#[repr(C)]
struct TimerCallbackObj {
    vtbl: *const IMFAsyncCallback_Vtbl,
    ref_count: AtomicU32,
    state: Arc<MediaStreamState>,
}

static TIMER_CALLBACK_VTBL: IMFAsyncCallback_Vtbl = IMFAsyncCallback_Vtbl {
    base__: IUnknown_Vtbl {
        QueryInterface: tcb_query_interface,
        AddRef: tcb_add_ref,
        Release: tcb_release,
    },
    GetParameters: tcb_get_parameters,
    Invoke: tcb_invoke,
};

fn make_timer_callback(state: Arc<MediaStreamState>) -> IMFAsyncCallback {
    let raw = Box::into_raw(Box::new(TimerCallbackObj {
        vtbl: &TIMER_CALLBACK_VTBL,
        ref_count: AtomicU32::new(1),
        state,
    }));
    obj_add();
    // SAFETY: `raw` points to a newly constructed `TimerCallbackObj` with `ref_count == 1`.
    unsafe { IMFAsyncCallback::from_raw(raw.cast()) }
}

unsafe extern "system" fn tcb_query_interface(
    this: *mut c_void,
    iid: *const GUID,
    out: *mut *mut c_void,
) -> HRESULT {
    catch_unwind(AssertUnwindSafe(|| {
        if out.is_null() {
            return E_POINTER;
        }
        // SAFETY: `out` was verified non-null.
        unsafe { *out = std::ptr::null_mut() };
        if this.is_null() || iid.is_null() {
            return E_POINTER;
        }
        // SAFETY: `iid` was verified non-null.
        let req = unsafe { *iid };
        if req == <IUnknown as Interface>::IID || req == <IMFAsyncCallback as Interface>::IID {
            // SAFETY: `this` points to a live `TimerCallbackObj`.
            unsafe {
                (*this.cast::<TimerCallbackObj>())
                    .ref_count
                    .fetch_add(1, Ordering::Relaxed);
                *out = this;
            }
            S_OK
        } else {
            E_NOINTERFACE
        }
    }))
    .unwrap_or(E_FAIL)
}

unsafe extern "system" fn tcb_add_ref(this: *mut c_void) -> u32 {
    catch_unwind(AssertUnwindSafe(|| {
        if this.is_null() {
            return 0;
        }
        // SAFETY: `this` points to a live `TimerCallbackObj`.
        let obj = unsafe { &*this.cast::<TimerCallbackObj>() };
        obj.ref_count.fetch_add(1, Ordering::Relaxed) + 1
    }))
    .unwrap_or(1)
}

unsafe extern "system" fn tcb_release(this: *mut c_void) -> u32 {
    catch_unwind(AssertUnwindSafe(|| {
        if this.is_null() {
            return 0;
        }
        // SAFETY: `this` points to a live `TimerCallbackObj` allocated via `Box::into_raw`.
        let prev = unsafe {
            (*this.cast::<TimerCallbackObj>())
                .ref_count
                .fetch_sub(1, Ordering::Release)
        };
        if prev == 1 {
            std::sync::atomic::fence(Ordering::Acquire);
            // SAFETY: no references remain.
            unsafe { drop(Box::from_raw(this.cast::<TimerCallbackObj>())) };
            obj_sub();
            0
        } else {
            prev.saturating_sub(1)
        }
    }))
    .unwrap_or(0)
}

unsafe extern "system" fn tcb_get_parameters(
    _this: *mut c_void,
    pdw_flags: *mut u32,
    pdw_queue: *mut u32,
) -> HRESULT {
    catch_unwind(AssertUnwindSafe(|| {
        if pdw_flags.is_null() || pdw_queue.is_null() {
            return E_POINTER;
        }
        // SAFETY: out-pointers were verified non-null.
        unsafe {
            *pdw_flags = 0;
            *pdw_queue = MFASYNC_CALLBACK_QUEUE_MULTITHREADED;
        }
        S_OK
    }))
    .unwrap_or(E_FAIL)
}

unsafe extern "system" fn tcb_invoke(this: *mut c_void, _p_result: *mut c_void) -> HRESULT {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if this.is_null() {
            return;
        }
        // SAFETY: `this` points to a live `TimerCallbackObj`.
        let state = unsafe { &(*this.cast::<TimerCallbackObj>()).state };
        state.on_timer();
    }));
    S_OK
}
