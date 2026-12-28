//! Manual COM implementation of `IMFMediaSourceEx`, `IMFGetService`, `IKsControl`,
//! and `IMFSampleAllocatorControl` for the GreenCam virtual camera (spec §6.1).

#![allow(unsafe_code)]

use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use windows::Win32::Foundation::{E_FAIL, E_NOINTERFACE, E_POINTER, ERROR_SET_NOT_FOUND, S_OK};
use windows::Win32::Media::KernelStreaming::{IKsControl, IKsControl_Vtbl, KSIDENTIFIER};
use windows::Win32::Media::MediaFoundation::{
    IMFAsyncCallback, IMFAsyncResult, IMFAttributes, IMFGetService, IMFGetService_Vtbl,
    IMFMediaEventGenerator, IMFMediaEventGenerator_Vtbl, IMFMediaEventQueue, IMFMediaSource,
    IMFMediaSource_Vtbl, IMFMediaSourceEx, IMFMediaSourceEx_Vtbl, IMFMediaStream,
    IMFPresentationDescriptor, IMFSampleAllocatorControl, IMFSampleAllocatorControl_Vtbl,
    IMFStreamDescriptor, MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS, MENewStream, MESourceStarted,
    MESourceStopped, MEUpdatedStream, MF_DEVICESTREAM_ATTRIBUTE_FRAMESOURCE_TYPES,
    MF_DEVICESTREAM_FRAMESERVER_SHARED, MF_DEVICESTREAM_STREAM_CATEGORY, MF_DEVICESTREAM_STREAM_ID,
    MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME, MF_E_INVALID_STATE_TRANSITION, MF_E_INVALIDSTREAMNUMBER,
    MF_E_SHUTDOWN, MF_E_UNSUPPORTED_SERVICE, MF_E_UNSUPPORTED_TIME_FORMAT, MFCreateAttributes,
    MFCreateEventQueue, MFCreatePresentationDescriptor, MFFrameSourceTypes_Color,
    MFMEDIASOURCE_IS_LIVE, MFSampleAllocatorUsage, MFSampleAllocatorUsage_DoesNotAllocate,
};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::core::{GUID, HRESULT, IUnknown, IUnknown_Vtbl, Interface, PCWSTR};

use crate::ipc::IpcReader;
use crate::media_stream::{self, MediaStreamState};
use crate::{obj_add, obj_sub, vcam_shm, wide_null};

const STREAM_ID: u32 = 0;

#[repr(C)]
struct SecondaryHeader<V: 'static> {
    vtbl: *const V,
    owner: *mut MediaSourceObj,
}

struct SourceState {
    started: bool,
    shutdown: bool,
}

#[repr(C)]
struct MediaSourceObj {
    vtbl: *const IMFMediaSourceEx_Vtbl,
    get_service: SecondaryHeader<IMFGetService_Vtbl>,
    ks_control: SecondaryHeader<IKsControl_Vtbl>,
    allocator_ctrl: SecondaryHeader<IMFSampleAllocatorControl_Vtbl>,
    ref_count: AtomicU32,
    state: Mutex<SourceState>,
    event_queue: IMFMediaEventQueue,
    source_attrs: IMFAttributes,
    stream_attrs: IMFAttributes,
    pres_desc: IMFPresentationDescriptor,
    ipc: Arc<IpcReader>,
    stream_state: Arc<MediaStreamState>,
}

static MEDIA_SOURCE_EX_VTBL: IMFMediaSourceEx_Vtbl = IMFMediaSourceEx_Vtbl {
    base__: IMFMediaSource_Vtbl {
        base__: IMFMediaEventGenerator_Vtbl {
            base__: IUnknown_Vtbl {
                QueryInterface: ms_query_interface,
                AddRef: ms_add_ref,
                Release: ms_release,
            },
            GetEvent: ms_get_event,
            BeginGetEvent: ms_begin_get_event,
            EndGetEvent: ms_end_get_event,
            QueueEvent: ms_queue_event,
        },
        GetCharacteristics: ms_get_characteristics,
        CreatePresentationDescriptor: ms_create_presentation_descriptor,
        Start: ms_start,
        Stop: ms_stop,
        Pause: ms_pause,
        Shutdown: ms_shutdown,
    },
    GetSourceAttributes: ms_get_source_attributes,
    GetStreamAttributes: ms_get_stream_attributes,
    SetD3DManager: ms_set_d3d_manager,
};

static GET_SERVICE_VTBL: IMFGetService_Vtbl = IMFGetService_Vtbl {
    base__: IUnknown_Vtbl {
        QueryInterface: sec_query_interface::<IMFGetService_Vtbl>,
        AddRef: sec_add_ref::<IMFGetService_Vtbl>,
        Release: sec_release::<IMFGetService_Vtbl>,
    },
    GetService: gs_get_service,
};

static KS_CONTROL_VTBL: IKsControl_Vtbl = IKsControl_Vtbl {
    base__: IUnknown_Vtbl {
        QueryInterface: sec_query_interface::<IKsControl_Vtbl>,
        AddRef: sec_add_ref::<IKsControl_Vtbl>,
        Release: sec_release::<IKsControl_Vtbl>,
    },
    KsProperty: ks_unsupported,
    KsMethod: ks_unsupported,
    KsEvent: ks_unsupported,
};

static ALLOCATOR_CTRL_VTBL: IMFSampleAllocatorControl_Vtbl = IMFSampleAllocatorControl_Vtbl {
    base__: IUnknown_Vtbl {
        QueryInterface: sec_query_interface::<IMFSampleAllocatorControl_Vtbl>,
        AddRef: sec_add_ref::<IMFSampleAllocatorControl_Vtbl>,
        Release: sec_release::<IMFSampleAllocatorControl_Vtbl>,
    },
    SetDefaultAllocator: sa_set_default_allocator,
    GetAllocatorUsage: sa_get_allocator_usage,
};

fn populate_stream_attrs(attrs: &IMFAttributes) -> Result<(), HRESULT> {
    // SAFETY: `attrs` is a valid `IMFAttributes` created for this source/stream.
    unsafe {
        attrs
            .SetUINT32(&MF_DEVICESTREAM_STREAM_ID, STREAM_ID)
            .map_err(|e| e.code())?;
        attrs
            .SetGUID(
                &MF_DEVICESTREAM_STREAM_CATEGORY,
                &windows::Win32::Media::KernelStreaming::PINNAME_VIDEO_CAPTURE,
            )
            .map_err(|e| e.code())?;
        attrs
            .SetUINT32(
                &MF_DEVICESTREAM_ATTRIBUTE_FRAMESOURCE_TYPES,
                MFFrameSourceTypes_Color.0 as u32,
            )
            .map_err(|e| e.code())?;
        attrs
            .SetUINT32(&MF_DEVICESTREAM_FRAMESERVER_SHARED, 0)
            .map_err(|e| e.code())?;
    }
    Ok(())
}

pub(crate) fn create_media_source(
    activate_attrs: Option<&IMFAttributes>,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let ipc = Arc::new(IpcReader::new());
    let (width, height, stride, fps) = ipc.active_format();

    // SAFETY: MF object factory call with no borrowed pointers.
    let event_queue = match unsafe { MFCreateEventQueue() } {
        Ok(q) => q,
        Err(e) => return e.code(),
    };

    let mut source_attrs: Option<IMFAttributes> = None;
    // SAFETY: `source_attrs` is a valid out-pointer.
    if let Err(e) = unsafe { MFCreateAttributes(&mut source_attrs, 8) } {
        return e.code();
    }
    let Some(source_attrs) = source_attrs else {
        return E_FAIL;
    };
    if let Some(act) = activate_attrs {
        // SAFETY: copies caller-provided activation attributes into our source attribute store.
        let _ = unsafe { act.CopyAllItems(&source_attrs) };
    }
    let friendly_w = wide_null(vcam_shm::GREENCAM_VCAM_FRIENDLY_NAME);
    // SAFETY: `friendly_w` is NUL-terminated.
    let _ = unsafe {
        source_attrs.SetString(
            &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME,
            PCWSTR(friendly_w.as_ptr()),
        )
    };
    if let Err(hr) = populate_stream_attrs(&source_attrs) {
        return hr;
    }

    let mut stream_attrs: Option<IMFAttributes> = None;
    // SAFETY: `stream_attrs` is a valid out-pointer.
    if let Err(e) = unsafe { MFCreateAttributes(&mut stream_attrs, 4) } {
        return e.code();
    }
    let Some(stream_attrs) = stream_attrs else {
        return E_FAIL;
    };
    if let Err(hr) = populate_stream_attrs(&stream_attrs) {
        return hr;
    }

    let stream_desc =
        match media_stream::create_stream_descriptor(STREAM_ID, width, height, stride, fps) {
            Ok(d) => d,
            Err(hr) => return hr,
        };
    let sd_attrs: Result<IMFAttributes, _> = stream_desc.cast();
    if let Ok(sd_attrs) = sd_attrs {
        let _ = populate_stream_attrs(&sd_attrs);
    }

    let sds = [Some(stream_desc.clone())];
    // SAFETY: `sds` contains one valid `IMFStreamDescriptor`.
    let pres_desc = match unsafe { MFCreatePresentationDescriptor(Some(&sds)) } {
        Ok(pd) => pd,
        Err(e) => return e.code(),
    };
    // SAFETY: selects stream index 0 by default.
    let _ = unsafe { pres_desc.SelectStream(0) };

    let stream_state =
        match MediaStreamState::new(Arc::clone(&ipc), stream_desc, width, height, stride, fps) {
            Ok(s) => Arc::new(s),
            Err(hr) => return hr,
        };

    let raw = Box::into_raw(Box::new(MediaSourceObj {
        vtbl: &MEDIA_SOURCE_EX_VTBL,
        get_service: SecondaryHeader {
            vtbl: &GET_SERVICE_VTBL,
            owner: std::ptr::null_mut(),
        },
        ks_control: SecondaryHeader {
            vtbl: &KS_CONTROL_VTBL,
            owner: std::ptr::null_mut(),
        },
        allocator_ctrl: SecondaryHeader {
            vtbl: &ALLOCATOR_CTRL_VTBL,
            owner: std::ptr::null_mut(),
        },
        ref_count: AtomicU32::new(1),
        state: Mutex::new(SourceState {
            started: false,
            shutdown: false,
        }),
        event_queue,
        source_attrs,
        stream_attrs,
        pres_desc,
        ipc,
        stream_state,
    }));
    // SAFETY: wire canonical owner pointers immediately before exposing `raw`.
    unsafe {
        (*raw).get_service.owner = raw;
        (*raw).ks_control.owner = raw;
        (*raw).allocator_ctrl.owner = raw;
    }
    obj_add();

    // SAFETY: `raw` is a live `MediaSourceObj` with `ref_count == 1`.
    let hr = unsafe { ms_query_interface(raw.cast(), riid, ppv) };
    // SAFETY: drop our initial construction reference.
    unsafe { ms_release(raw.cast()) };
    hr
}

fn ms_ref<'a>(this: *mut c_void) -> Option<&'a MediaSourceObj> {
    if this.is_null() {
        return None;
    }
    // SAFETY: caller guarantees `this` points to a live `MediaSourceObj`.
    Some(unsafe { &*this.cast::<MediaSourceObj>() })
}

// ============================================================================
// Secondary interface IUnknown forwarders (canonical identity = owner ptr)
// ============================================================================

unsafe extern "system" fn sec_query_interface<V: 'static>(
    this: *mut c_void,
    iid: *const GUID,
    out: *mut *mut c_void,
) -> HRESULT {
    catch_unwind(AssertUnwindSafe(|| {
        if this.is_null() {
            return E_POINTER;
        }
        // SAFETY: `this` points to a `SecondaryHeader<V>` embedded in a live `MediaSourceObj`.
        let owner = unsafe { (*this.cast::<SecondaryHeader<V>>()).owner };
        // SAFETY: `owner` is valid for the object's lifetime.
        unsafe { ms_query_interface(owner.cast(), iid, out) }
    }))
    .unwrap_or(E_FAIL)
}

unsafe extern "system" fn sec_add_ref<V: 'static>(this: *mut c_void) -> u32 {
    catch_unwind(AssertUnwindSafe(|| {
        if this.is_null() {
            return 0;
        }
        // SAFETY: `this` points to a `SecondaryHeader<V>` embedded in a live `MediaSourceObj`.
        let owner = unsafe { (*this.cast::<SecondaryHeader<V>>()).owner };
        // SAFETY: `owner` is valid for the object's lifetime.
        unsafe { ms_add_ref(owner.cast()) }
    }))
    .unwrap_or(1)
}

unsafe extern "system" fn sec_release<V: 'static>(this: *mut c_void) -> u32 {
    catch_unwind(AssertUnwindSafe(|| {
        if this.is_null() {
            return 0;
        }
        // SAFETY: `this` points to a `SecondaryHeader<V>` embedded in a live `MediaSourceObj`.
        let owner = unsafe { (*this.cast::<SecondaryHeader<V>>()).owner };
        // SAFETY: `owner` is valid for the object's lifetime.
        unsafe { ms_release(owner.cast()) }
    }))
    .unwrap_or(0)
}

// ============================================================================
// IUnknown on canonical MediaSourceObj pointer
// ============================================================================

unsafe extern "system" fn ms_query_interface(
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
        let Some(obj) = ms_ref(this) else {
            return E_POINTER;
        };
        if iid.is_null() {
            return E_POINTER;
        }
        // SAFETY: `iid` was verified non-null.
        let req = unsafe { *iid };
        let raw = this.cast::<MediaSourceObj>();
        let ptr = if req == <IUnknown as Interface>::IID
            || req == <IMFMediaEventGenerator as Interface>::IID
            || req == <IMFMediaSource as Interface>::IID
            || req == <IMFMediaSourceEx as Interface>::IID
        {
            this
        } else if req == <IMFGetService as Interface>::IID {
            // SAFETY: `raw` points to a live `MediaSourceObj`; raw-ptr projection preserves mut provenance.
            unsafe { (&raw mut (*raw).get_service).cast::<c_void>() }
        } else if req == <IKsControl as Interface>::IID {
            // SAFETY: `raw` points to a live `MediaSourceObj`; raw-ptr projection preserves mut provenance.
            unsafe { (&raw mut (*raw).ks_control).cast::<c_void>() }
        } else if req == <IMFSampleAllocatorControl as Interface>::IID {
            // SAFETY: `raw` points to a live `MediaSourceObj`; raw-ptr projection preserves mut provenance.
            unsafe { (&raw mut (*raw).allocator_ctrl).cast::<c_void>() }
        } else {
            return E_NOINTERFACE;
        };
        obj.ref_count.fetch_add(1, Ordering::Relaxed);
        // SAFETY: `out` was verified non-null.
        unsafe { *out = ptr };
        S_OK
    }))
    .unwrap_or(E_FAIL)
}

unsafe extern "system" fn ms_add_ref(this: *mut c_void) -> u32 {
    catch_unwind(AssertUnwindSafe(|| {
        ms_ref(this)
            .map(|o| o.ref_count.fetch_add(1, Ordering::Relaxed) + 1)
            .unwrap_or(0)
    }))
    .unwrap_or(1)
}

unsafe extern "system" fn ms_release(this: *mut c_void) -> u32 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(obj) = ms_ref(this) else {
            return 0;
        };
        let prev = obj.ref_count.fetch_sub(1, Ordering::Release);
        if prev == 1 {
            std::sync::atomic::fence(Ordering::Acquire);
            // SAFETY: no references remain; allocated via `Box::into_raw`.
            unsafe { drop(Box::from_raw(this.cast::<MediaSourceObj>())) };
            obj_sub();
            0
        } else {
            prev.saturating_sub(1)
        }
    }))
    .unwrap_or(0)
}

// ============================================================================
// IMFMediaEventGenerator
// ============================================================================

unsafe extern "system" fn ms_get_event(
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
        let Some(obj) = ms_ref(this) else {
            return E_POINTER;
        };
        // SAFETY: delegates to MF's `IMFMediaEventQueue`.
        match unsafe { obj.event_queue.GetEvent(flags.0) } {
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

unsafe extern "system" fn ms_begin_get_event(
    this: *mut c_void,
    p_callback: *mut c_void,
    p_state: *mut c_void,
) -> HRESULT {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(obj) = ms_ref(this) else {
            return E_POINTER;
        };
        // SAFETY: borrowed COM arguments for the duration of `BeginGetEvent`.
        let cb = unsafe { IMFAsyncCallback::from_raw_borrowed(&p_callback) };
        // SAFETY: borrowed COM argument for the duration of `BeginGetEvent`.
        let st = unsafe { IUnknown::from_raw_borrowed(&p_state) };
        // SAFETY: delegates to MF's `IMFMediaEventQueue`.
        match unsafe { obj.event_queue.BeginGetEvent(cb, st) } {
            Ok(()) => S_OK,
            Err(e) => e.code(),
        }
    }))
    .unwrap_or(E_FAIL)
}

unsafe extern "system" fn ms_end_get_event(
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
        let Some(obj) = ms_ref(this) else {
            return E_POINTER;
        };
        // SAFETY: borrowed COM argument for the duration of `EndGetEvent`.
        let res = unsafe { IMFAsyncResult::from_raw_borrowed(&p_result) };
        // SAFETY: delegates to MF's `IMFMediaEventQueue`.
        match unsafe { obj.event_queue.EndGetEvent(res) } {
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

unsafe extern "system" fn ms_queue_event(
    this: *mut c_void,
    met: u32,
    guid_ext: *const GUID,
    hr_status: HRESULT,
    pv_value: *const PROPVARIANT,
) -> HRESULT {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(obj) = ms_ref(this) else {
            return E_POINTER;
        };
        // SAFETY: delegates to MF's `IMFMediaEventQueue`.
        match unsafe {
            obj.event_queue
                .QueueEventParamVar(met, guid_ext, hr_status, pv_value)
        } {
            Ok(()) => S_OK,
            Err(e) => e.code(),
        }
    }))
    .unwrap_or(E_FAIL)
}

// ============================================================================
// IMFMediaSource
// ============================================================================

unsafe extern "system" fn ms_get_characteristics(
    this: *mut c_void,
    out_chars: *mut u32,
) -> HRESULT {
    catch_unwind(AssertUnwindSafe(|| {
        if out_chars.is_null() {
            return E_POINTER;
        }
        let Some(obj) = ms_ref(this) else {
            return E_POINTER;
        };
        if obj
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .shutdown
        {
            return MF_E_SHUTDOWN;
        }
        // SAFETY: `out_chars` was verified non-null.
        unsafe { *out_chars = MFMEDIASOURCE_IS_LIVE.0 as u32 };
        S_OK
    }))
    .unwrap_or(E_FAIL)
}

unsafe extern "system" fn ms_create_presentation_descriptor(
    this: *mut c_void,
    pp_pd: *mut *mut c_void,
) -> HRESULT {
    catch_unwind(AssertUnwindSafe(|| {
        if pp_pd.is_null() {
            return E_POINTER;
        }
        // SAFETY: `pp_pd` was verified non-null.
        unsafe { *pp_pd = std::ptr::null_mut() };
        let Some(obj) = ms_ref(this) else {
            return E_POINTER;
        };
        if obj
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .shutdown
        {
            return MF_E_SHUTDOWN;
        }
        // SAFETY: clones the presentation descriptor so callers can mutate selection flags freely.
        match unsafe { obj.pres_desc.Clone() } {
            Ok(pd) => {
                // SAFETY: `pp_pd` was verified non-null; caller receives owning ref.
                unsafe { *pp_pd = pd.into_raw().cast() };
                S_OK
            }
            Err(e) => e.code(),
        }
    }))
    .unwrap_or(E_FAIL)
}

unsafe extern "system" fn ms_start(
    this: *mut c_void,
    p_pd: *mut c_void,
    guid_time_format: *const GUID,
    var_start_pos: *const PROPVARIANT,
) -> HRESULT {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(obj) = ms_ref(this) else {
            return E_POINTER;
        };
        if p_pd.is_null() {
            return E_POINTER;
        }
        if !guid_time_format.is_null() {
            // SAFETY: `guid_time_format` was verified non-null.
            let fmt = unsafe { *guid_time_format };
            if fmt != GUID::zeroed() {
                return MF_E_UNSUPPORTED_TIME_FORMAT;
            }
        }
        let was_started = {
            let mut st = obj.state.lock().unwrap_or_else(PoisonError::into_inner);
            if st.shutdown {
                return MF_E_SHUTDOWN;
            }
            let prev = st.started;
            st.started = true;
            prev
        };

        // SAFETY: borrowed presentation descriptor valid for `Start`.
        let pd = match unsafe { IMFPresentationDescriptor::from_raw_borrowed(&p_pd) } {
            Some(pd) => pd,
            None => return E_POINTER,
        };

        let mut selected = false;
        // SAFETY: queries stream descriptor count.
        let count = unsafe { pd.GetStreamDescriptorCount() }.unwrap_or(0);
        for idx in 0..count {
            let mut is_sel = windows::core::BOOL(0);
            let mut sd: Option<IMFStreamDescriptor> = None;
            // SAFETY: valid out-pointers for `GetStreamDescriptorByIndex`.
            if unsafe { pd.GetStreamDescriptorByIndex(idx, &mut is_sel, &mut sd) }.is_ok()
                && let Some(sd) = sd
            {
                // SAFETY: queries the stream identifier.
                let id = unsafe { sd.GetStreamIdentifier() }.unwrap_or(u32::MAX);
                if id == STREAM_ID && is_sel.as_bool() {
                    selected = true;
                }
            }
        }

        if selected {
            obj.ipc.attach_consumer();
            // SAFETY: `this` is a live canonical `MediaSourceObj`; increment refcount for wrapper.
            obj.ref_count.fetch_add(1, Ordering::Relaxed);
            let parent_src = unsafe { IMFMediaSource::from_raw(this) };
            let stream: IMFMediaStream =
                media_stream::create_media_stream(parent_src, Arc::clone(&obj.stream_state));
            let event_type = if was_started {
                MEUpdatedStream.0 as u32
            } else {
                MENewStream.0 as u32
            };
            let guid_null = GUID::zeroed();
            // SAFETY: queues `MENewStream` / `MEUpdatedStream` with the stream object.
            let _ = unsafe {
                obj.event_queue
                    .QueueEventParamUnk(event_type, &guid_null, S_OK, &stream)
            };
            obj.stream_state.start(var_start_pos);
        }

        let guid_null = GUID::zeroed();
        // SAFETY: queues `MESourceStarted` on the source event queue.
        match unsafe {
            obj.event_queue.QueueEventParamVar(
                MESourceStarted.0 as u32,
                &guid_null,
                S_OK,
                var_start_pos,
            )
        } {
            Ok(()) => S_OK,
            Err(e) => e.code(),
        }
    }))
    .unwrap_or(E_FAIL)
}

unsafe extern "system" fn ms_stop(this: *mut c_void) -> HRESULT {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(obj) = ms_ref(this) else {
            return E_POINTER;
        };
        {
            let mut st = obj.state.lock().unwrap_or_else(PoisonError::into_inner);
            if st.shutdown {
                return MF_E_SHUTDOWN;
            }
            st.started = false;
        }
        obj.stream_state.stop();
        obj.ipc.detach_consumer();
        let guid_null = GUID::zeroed();
        // SAFETY: queues `MESourceStopped` on the source event queue.
        match unsafe {
            obj.event_queue.QueueEventParamVar(
                MESourceStopped.0 as u32,
                &guid_null,
                S_OK,
                std::ptr::null(),
            )
        } {
            Ok(()) => S_OK,
            Err(e) => e.code(),
        }
    }))
    .unwrap_or(E_FAIL)
}

unsafe extern "system" fn ms_pause(_this: *mut c_void) -> HRESULT {
    MF_E_INVALID_STATE_TRANSITION
}

unsafe extern "system" fn ms_shutdown(this: *mut c_void) -> HRESULT {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(obj) = ms_ref(this) else {
            return E_POINTER;
        };
        {
            let mut st = obj.state.lock().unwrap_or_else(PoisonError::into_inner);
            if st.shutdown {
                return S_OK;
            }
            st.shutdown = true;
            st.started = false;
        }
        obj.stream_state.shutdown();
        obj.ipc.detach_consumer();
        // SAFETY: shuts down MF's `IMFMediaEventQueue`.
        let _ = unsafe { obj.event_queue.Shutdown() };
        S_OK
    }))
    .unwrap_or(E_FAIL)
}

// ============================================================================
// IMFMediaSourceEx
// ============================================================================

unsafe extern "system" fn ms_get_source_attributes(
    this: *mut c_void,
    pp_attrs: *mut *mut c_void,
) -> HRESULT {
    catch_unwind(AssertUnwindSafe(|| {
        if pp_attrs.is_null() {
            return E_POINTER;
        }
        // SAFETY: `pp_attrs` was verified non-null.
        unsafe { *pp_attrs = std::ptr::null_mut() };
        let Some(obj) = ms_ref(this) else {
            return E_POINTER;
        };
        if obj
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .shutdown
        {
            return MF_E_SHUTDOWN;
        }
        // SAFETY: caller receives an owning reference to `source_attrs`.
        unsafe { *pp_attrs = obj.source_attrs.clone().into_raw().cast() };
        S_OK
    }))
    .unwrap_or(E_FAIL)
}

unsafe extern "system" fn ms_get_stream_attributes(
    this: *mut c_void,
    stream_id: u32,
    pp_attrs: *mut *mut c_void,
) -> HRESULT {
    catch_unwind(AssertUnwindSafe(|| {
        if pp_attrs.is_null() {
            return E_POINTER;
        }
        // SAFETY: `pp_attrs` was verified non-null.
        unsafe { *pp_attrs = std::ptr::null_mut() };
        let Some(obj) = ms_ref(this) else {
            return E_POINTER;
        };
        if obj
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .shutdown
        {
            return MF_E_SHUTDOWN;
        }
        if stream_id != STREAM_ID {
            return MF_E_INVALIDSTREAMNUMBER;
        }
        // SAFETY: caller receives an owning reference to `stream_attrs`.
        unsafe { *pp_attrs = obj.stream_attrs.clone().into_raw().cast() };
        S_OK
    }))
    .unwrap_or(E_FAIL)
}

unsafe extern "system" fn ms_set_d3d_manager(
    _this: *mut c_void,
    _p_manager: *mut c_void,
) -> HRESULT {
    // Baseline uses the CPU 2D buffer path (`MFCreate2DMediaBuffer`, spec §6.1).
    S_OK
}

// ============================================================================
// IMFGetService
// ============================================================================

unsafe extern "system" fn gs_get_service(
    _this: *mut c_void,
    _guid_service: *const GUID,
    _riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    catch_unwind(AssertUnwindSafe(|| {
        if !ppv.is_null() {
            // SAFETY: `ppv` was verified non-null.
            unsafe { *ppv = std::ptr::null_mut() };
        }
        MF_E_UNSUPPORTED_SERVICE
    }))
    .unwrap_or(E_FAIL)
}

// ============================================================================
// IKsControl
// ============================================================================

unsafe extern "system" fn ks_unsupported(
    _this: *mut c_void,
    _ident: *const KSIDENTIFIER,
    _ident_len: u32,
    _data: *mut c_void,
    _data_len: u32,
    bytes_returned: *mut u32,
) -> HRESULT {
    catch_unwind(AssertUnwindSafe(|| {
        if !bytes_returned.is_null() {
            // SAFETY: `bytes_returned` was verified non-null.
            unsafe { *bytes_returned = 0 };
        }
        HRESULT::from_win32(ERROR_SET_NOT_FOUND.0)
    }))
    .unwrap_or(E_FAIL)
}

// ============================================================================
// IMFSampleAllocatorControl
// ============================================================================

unsafe extern "system" fn sa_set_default_allocator(
    _this: *mut c_void,
    output_stream_id: u32,
    _p_allocator: *mut c_void,
) -> HRESULT {
    if output_stream_id == STREAM_ID {
        S_OK
    } else {
        MF_E_INVALIDSTREAMNUMBER
    }
}

unsafe extern "system" fn sa_get_allocator_usage(
    _this: *mut c_void,
    output_stream_id: u32,
    input_stream_id: *mut u32,
    usage: *mut MFSampleAllocatorUsage,
) -> HRESULT {
    catch_unwind(AssertUnwindSafe(|| {
        if output_stream_id != STREAM_ID {
            return MF_E_INVALIDSTREAMNUMBER;
        }
        if !input_stream_id.is_null() {
            // SAFETY: `input_stream_id` was verified non-null.
            unsafe { *input_stream_id = 0 };
        }
        if usage.is_null() {
            return E_POINTER;
        }
        // SAFETY: `usage` was verified non-null.
        unsafe { *usage = MFSampleAllocatorUsage_DoesNotAllocate };
        S_OK
    }))
    .unwrap_or(E_FAIL)
}
