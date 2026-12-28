//! `IClassFactory` and `IMFActivate` manual COM implementations (spec §6.1).

#![allow(unsafe_code)]

use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, PoisonError};

use windows::Win32::Foundation::{CLASS_E_NOAGGREGATION, E_FAIL, E_NOINTERFACE, E_POINTER, S_OK};
use windows::Win32::Media::MediaFoundation::{
    IMFActivate, IMFActivate_Vtbl, IMFAttributes, IMFAttributes_Vtbl, IMFMediaSourceEx,
    MF_ATTRIBUTE_TYPE, MF_ATTRIBUTES_MATCH_TYPE, MFCreateAttributes,
};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{IClassFactory, IClassFactory_Vtbl};
use windows::core::{BOOL, GUID, HRESULT, IUnknown, IUnknown_Vtbl, Interface, PCWSTR, PWSTR};

use crate::{media_source, obj_add, obj_sub};

// ============================================================================
// IClassFactory
// ============================================================================

#[repr(C)]
struct ClassFactoryObj {
    vtbl: *const IClassFactory_Vtbl,
    ref_count: AtomicU32,
}

static CLASS_FACTORY_VTBL: IClassFactory_Vtbl = IClassFactory_Vtbl {
    base__: IUnknown_Vtbl {
        QueryInterface: cf_query_interface,
        AddRef: cf_add_ref,
        Release: cf_release,
    },
    CreateInstance: cf_create_instance,
    LockServer: cf_lock_server,
};

pub(crate) fn create_class_factory(riid: *const GUID, ppv: *mut *mut c_void) -> HRESULT {
    let raw = Box::into_raw(Box::new(ClassFactoryObj {
        vtbl: &CLASS_FACTORY_VTBL,
        ref_count: AtomicU32::new(1),
    }));
    obj_add();
    // SAFETY: `raw` points to a newly constructed `ClassFactoryObj` with `ref_count == 1`.
    let hr = unsafe { cf_query_interface(raw.cast(), riid, ppv) };
    // SAFETY: release our initial creation ref (if `QueryInterface` succeeded, caller holds one).
    unsafe { cf_release(raw.cast()) };
    hr
}

unsafe extern "system" fn cf_query_interface(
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
        if req == <IUnknown as Interface>::IID || req == <IClassFactory as Interface>::IID {
            // SAFETY: `this` points to a live `ClassFactoryObj`.
            unsafe {
                (*this.cast::<ClassFactoryObj>())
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

unsafe extern "system" fn cf_add_ref(this: *mut c_void) -> u32 {
    catch_unwind(AssertUnwindSafe(|| {
        if this.is_null() {
            return 0;
        }
        // SAFETY: `this` points to a live `ClassFactoryObj`.
        let obj = unsafe { &*this.cast::<ClassFactoryObj>() };
        obj.ref_count.fetch_add(1, Ordering::Relaxed) + 1
    }))
    .unwrap_or(1)
}

unsafe extern "system" fn cf_release(this: *mut c_void) -> u32 {
    catch_unwind(AssertUnwindSafe(|| {
        if this.is_null() {
            return 0;
        }
        // SAFETY: `this` points to a live `ClassFactoryObj` allocated via `Box::into_raw`.
        let prev = unsafe {
            (*this.cast::<ClassFactoryObj>())
                .ref_count
                .fetch_sub(1, Ordering::Release)
        };
        if prev == 1 {
            std::sync::atomic::fence(Ordering::Acquire);
            // SAFETY: no references remain.
            unsafe { drop(Box::from_raw(this.cast::<ClassFactoryObj>())) };
            obj_sub();
            0
        } else {
            prev.saturating_sub(1)
        }
    }))
    .unwrap_or(0)
}

unsafe extern "system" fn cf_create_instance(
    _this: *mut c_void,
    punk_outer: *mut c_void,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    catch_unwind(AssertUnwindSafe(|| {
        if ppv.is_null() {
            return E_POINTER;
        }
        // SAFETY: `ppv` was verified non-null.
        unsafe { *ppv = std::ptr::null_mut() };
        if riid.is_null() {
            return E_POINTER;
        }
        if !punk_outer.is_null() {
            return CLASS_E_NOAGGREGATION;
        }
        // SAFETY: `riid` was verified non-null.
        let req = unsafe { *riid };
        if req == <IMFActivate as Interface>::IID || req == <IMFAttributes as Interface>::IID {
            create_activate(riid, ppv)
        } else {
            media_source::create_media_source(None, riid, ppv)
        }
    }))
    .unwrap_or(E_FAIL)
}

unsafe extern "system" fn cf_lock_server(_this: *mut c_void, lock: BOOL) -> HRESULT {
    catch_unwind(AssertUnwindSafe(|| {
        if lock.as_bool() {
            obj_add();
        } else {
            obj_sub();
        }
        S_OK
    }))
    .unwrap_or(E_FAIL)
}

// ============================================================================
// IMFActivate (delegates IMFAttributes to MFCreateAttributes store)
// ============================================================================

struct SendSource(IMFMediaSourceEx);

// SAFETY: `IMFMediaSourceEx` is implemented as a thread-safe MTA COM object in `media_source.rs`.
unsafe impl Send for SendSource {}

#[repr(C)]
struct ActivateObj {
    vtbl: *const IMFActivate_Vtbl,
    ref_count: AtomicU32,
    attrs: IMFAttributes,
    active_source: Mutex<Option<SendSource>>,
}

static ACTIVATE_VTBL: IMFActivate_Vtbl = IMFActivate_Vtbl {
    base__: IMFAttributes_Vtbl {
        base__: IUnknown_Vtbl {
            QueryInterface: act_query_interface,
            AddRef: act_add_ref,
            Release: act_release,
        },
        GetItem: act_get_item,
        GetItemType: act_get_item_type,
        CompareItem: act_compare_item,
        Compare: act_compare,
        GetUINT32: act_get_uint32,
        GetUINT64: act_get_uint64,
        GetDouble: act_get_double,
        GetGUID: act_get_guid,
        GetStringLength: act_get_string_length,
        GetString: act_get_string,
        GetAllocatedString: act_get_allocated_string,
        GetBlobSize: act_get_blob_size,
        GetBlob: act_get_blob,
        GetAllocatedBlob: act_get_allocated_blob,
        GetUnknown: act_get_unknown,
        SetItem: act_set_item,
        DeleteItem: act_delete_item,
        DeleteAllItems: act_delete_all_items,
        SetUINT32: act_set_uint32,
        SetUINT64: act_set_uint64,
        SetDouble: act_set_double,
        SetGUID: act_set_guid,
        SetString: act_set_string,
        SetBlob: act_set_blob,
        SetUnknown: act_set_unknown,
        LockStore: act_lock_store,
        UnlockStore: act_unlock_store,
        GetCount: act_get_count,
        GetItemByIndex: act_get_item_by_index,
        CopyAllItems: act_copy_all_items,
    },
    ActivateObject: act_activate_object,
    ShutdownObject: act_shutdown_object,
    DetachObject: act_detach_object,
};

fn create_activate(riid: *const GUID, ppv: *mut *mut c_void) -> HRESULT {
    let mut attrs: Option<IMFAttributes> = None;
    // SAFETY: `attrs` is a valid out-pointer for `MFCreateAttributes`.
    if let Err(err) = unsafe { MFCreateAttributes(&mut attrs, 8) } {
        return err.code();
    }
    let Some(attrs) = attrs else {
        return E_FAIL;
    };
    let raw = Box::into_raw(Box::new(ActivateObj {
        vtbl: &ACTIVATE_VTBL,
        ref_count: AtomicU32::new(1),
        attrs,
        active_source: Mutex::new(None),
    }));
    obj_add();
    // SAFETY: `raw` is a valid `ActivateObj` with `ref_count == 1`.
    let hr = unsafe { act_query_interface(raw.cast(), riid, ppv) };
    // SAFETY: release initial construction ref.
    unsafe { act_release(raw.cast()) };
    hr
}

fn act_ref<'a>(this: *mut c_void) -> Option<&'a ActivateObj> {
    if this.is_null() {
        return None;
    }
    // SAFETY: caller guarantees `this` points to a live `ActivateObj`.
    Some(unsafe { &*this.cast::<ActivateObj>() })
}

unsafe extern "system" fn act_query_interface(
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
        let Some(obj) = act_ref(this) else {
            return E_POINTER;
        };
        if iid.is_null() {
            return E_POINTER;
        }
        // SAFETY: `iid` was verified non-null.
        let req = unsafe { *iid };
        if req == <IUnknown as Interface>::IID
            || req == <IMFAttributes as Interface>::IID
            || req == <IMFActivate as Interface>::IID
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

unsafe extern "system" fn act_add_ref(this: *mut c_void) -> u32 {
    catch_unwind(AssertUnwindSafe(|| {
        act_ref(this)
            .map(|o| o.ref_count.fetch_add(1, Ordering::Relaxed) + 1)
            .unwrap_or(0)
    }))
    .unwrap_or(1)
}

unsafe extern "system" fn act_release(this: *mut c_void) -> u32 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(obj) = act_ref(this) else {
            return 0;
        };
        let prev = obj.ref_count.fetch_sub(1, Ordering::Release);
        if prev == 1 {
            std::sync::atomic::fence(Ordering::Acquire);
            // SAFETY: no references remain; allocated via `Box::into_raw`.
            unsafe { drop(Box::from_raw(this.cast::<ActivateObj>())) };
            obj_sub();
            0
        } else {
            prev.saturating_sub(1)
        }
    }))
    .unwrap_or(0)
}

unsafe extern "system" fn act_activate_object(
    this: *mut c_void,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    catch_unwind(AssertUnwindSafe(|| {
        if ppv.is_null() {
            return E_POINTER;
        }
        // SAFETY: `ppv` was verified non-null.
        unsafe { *ppv = std::ptr::null_mut() };
        let Some(obj) = act_ref(this) else {
            return E_POINTER;
        };
        if riid.is_null() {
            return E_POINTER;
        }
        let mut guard = obj
            .active_source
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(src) = guard.as_ref() {
            // SAFETY: `src.0` is a valid `IMFMediaSourceEx`.
            return unsafe { src.0.query(riid, ppv) };
        }
        let mut raw_src: *mut c_void = std::ptr::null_mut();
        let hr = media_source::create_media_source(
            Some(&obj.attrs),
            &<IMFMediaSourceEx as Interface>::IID,
            &mut raw_src,
        );
        if hr.is_err() || raw_src.is_null() {
            return if hr.is_err() { hr } else { E_FAIL };
        }
        // SAFETY: `create_media_source` returned an owning `IMFMediaSourceEx` reference.
        let src = unsafe { IMFMediaSourceEx::from_raw(raw_src) };
        // SAFETY: `riid` and `ppv` were verified non-null.
        let qhr = unsafe { src.query(riid, ppv) };
        if qhr.is_ok() {
            *guard = Some(SendSource(src));
        }
        qhr
    }))
    .unwrap_or(E_FAIL)
}

unsafe extern "system" fn act_shutdown_object(this: *mut c_void) -> HRESULT {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(obj) = act_ref(this) else {
            return E_POINTER;
        };
        let src = obj
            .active_source
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(src) = src {
            // SAFETY: shuts down the owned media source created by `ActivateObject`.
            let _ = unsafe { src.0.Shutdown() };
        }
        S_OK
    }))
    .unwrap_or(E_FAIL)
}

unsafe extern "system" fn act_detach_object(this: *mut c_void) -> HRESULT {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(obj) = act_ref(this) else {
            return E_POINTER;
        };
        let _ = obj
            .active_source
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        S_OK
    }))
    .unwrap_or(E_FAIL)
}

// --- IMFAttributes forwarding helpers ---

macro_rules! fwd_attr {
    ($this:expr, $method:ident ( $($arg:expr),* )) => {{
        catch_unwind(AssertUnwindSafe(|| {
            let Some(obj) = act_ref($this) else {
                return E_POINTER;
            };
            let vtbl = Interface::vtable(&obj.attrs);
            // SAFETY: forwards verbatim to the owned `IMFAttributes` COM object.
            unsafe { (vtbl.$method)(Interface::as_raw(&obj.attrs), $($arg),*) }
        }))
        .unwrap_or(E_FAIL)
    }};
}

unsafe extern "system" fn act_get_item(
    this: *mut c_void,
    key: *const GUID,
    val: *mut PROPVARIANT,
) -> HRESULT {
    fwd_attr!(this, GetItem(key, val))
}
unsafe extern "system" fn act_get_item_type(
    this: *mut c_void,
    key: *const GUID,
    ty: *mut MF_ATTRIBUTE_TYPE,
) -> HRESULT {
    fwd_attr!(this, GetItemType(key, ty))
}
unsafe extern "system" fn act_compare_item(
    this: *mut c_void,
    key: *const GUID,
    val: *const PROPVARIANT,
    res: *mut BOOL,
) -> HRESULT {
    fwd_attr!(this, CompareItem(key, val, res))
}
unsafe extern "system" fn act_compare(
    this: *mut c_void,
    theirs: *mut c_void,
    match_type: MF_ATTRIBUTES_MATCH_TYPE,
    res: *mut BOOL,
) -> HRESULT {
    fwd_attr!(this, Compare(theirs, match_type, res))
}
unsafe extern "system" fn act_get_uint32(
    this: *mut c_void,
    key: *const GUID,
    val: *mut u32,
) -> HRESULT {
    fwd_attr!(this, GetUINT32(key, val))
}
unsafe extern "system" fn act_get_uint64(
    this: *mut c_void,
    key: *const GUID,
    val: *mut u64,
) -> HRESULT {
    fwd_attr!(this, GetUINT64(key, val))
}
unsafe extern "system" fn act_get_double(
    this: *mut c_void,
    key: *const GUID,
    val: *mut f64,
) -> HRESULT {
    fwd_attr!(this, GetDouble(key, val))
}
unsafe extern "system" fn act_get_guid(
    this: *mut c_void,
    key: *const GUID,
    val: *mut GUID,
) -> HRESULT {
    fwd_attr!(this, GetGUID(key, val))
}
unsafe extern "system" fn act_get_string_length(
    this: *mut c_void,
    key: *const GUID,
    len: *mut u32,
) -> HRESULT {
    fwd_attr!(this, GetStringLength(key, len))
}
unsafe extern "system" fn act_get_string(
    this: *mut c_void,
    key: *const GUID,
    val: PWSTR,
    cap: u32,
    len: *mut u32,
) -> HRESULT {
    fwd_attr!(this, GetString(key, val, cap, len))
}
unsafe extern "system" fn act_get_allocated_string(
    this: *mut c_void,
    key: *const GUID,
    val: *mut PWSTR,
    len: *mut u32,
) -> HRESULT {
    fwd_attr!(this, GetAllocatedString(key, val, len))
}
unsafe extern "system" fn act_get_blob_size(
    this: *mut c_void,
    key: *const GUID,
    len: *mut u32,
) -> HRESULT {
    fwd_attr!(this, GetBlobSize(key, len))
}
unsafe extern "system" fn act_get_blob(
    this: *mut c_void,
    key: *const GUID,
    buf: *mut u8,
    cap: u32,
    len: *mut u32,
) -> HRESULT {
    fwd_attr!(this, GetBlob(key, buf, cap, len))
}
unsafe extern "system" fn act_get_allocated_blob(
    this: *mut c_void,
    key: *const GUID,
    buf: *mut *mut u8,
    len: *mut u32,
) -> HRESULT {
    fwd_attr!(this, GetAllocatedBlob(key, buf, len))
}
unsafe extern "system" fn act_get_unknown(
    this: *mut c_void,
    key: *const GUID,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    fwd_attr!(this, GetUnknown(key, riid, ppv))
}
unsafe extern "system" fn act_set_item(
    this: *mut c_void,
    key: *const GUID,
    val: *const PROPVARIANT,
) -> HRESULT {
    fwd_attr!(this, SetItem(key, val))
}
unsafe extern "system" fn act_delete_item(this: *mut c_void, key: *const GUID) -> HRESULT {
    fwd_attr!(this, DeleteItem(key))
}
unsafe extern "system" fn act_delete_all_items(this: *mut c_void) -> HRESULT {
    fwd_attr!(this, DeleteAllItems())
}
unsafe extern "system" fn act_set_uint32(this: *mut c_void, key: *const GUID, val: u32) -> HRESULT {
    fwd_attr!(this, SetUINT32(key, val))
}
unsafe extern "system" fn act_set_uint64(this: *mut c_void, key: *const GUID, val: u64) -> HRESULT {
    fwd_attr!(this, SetUINT64(key, val))
}
unsafe extern "system" fn act_set_double(this: *mut c_void, key: *const GUID, val: f64) -> HRESULT {
    fwd_attr!(this, SetDouble(key, val))
}
unsafe extern "system" fn act_set_guid(
    this: *mut c_void,
    key: *const GUID,
    val: *const GUID,
) -> HRESULT {
    fwd_attr!(this, SetGUID(key, val))
}
unsafe extern "system" fn act_set_string(
    this: *mut c_void,
    key: *const GUID,
    val: PCWSTR,
) -> HRESULT {
    fwd_attr!(this, SetString(key, val))
}
unsafe extern "system" fn act_set_blob(
    this: *mut c_void,
    key: *const GUID,
    buf: *const u8,
    len: u32,
) -> HRESULT {
    fwd_attr!(this, SetBlob(key, buf, len))
}
unsafe extern "system" fn act_set_unknown(
    this: *mut c_void,
    key: *const GUID,
    unk: *mut c_void,
) -> HRESULT {
    fwd_attr!(this, SetUnknown(key, unk))
}
unsafe extern "system" fn act_lock_store(this: *mut c_void) -> HRESULT {
    fwd_attr!(this, LockStore())
}
unsafe extern "system" fn act_unlock_store(this: *mut c_void) -> HRESULT {
    fwd_attr!(this, UnlockStore())
}
unsafe extern "system" fn act_get_count(this: *mut c_void, count: *mut u32) -> HRESULT {
    fwd_attr!(this, GetCount(count))
}
unsafe extern "system" fn act_get_item_by_index(
    this: *mut c_void,
    index: u32,
    key: *mut GUID,
    val: *mut PROPVARIANT,
) -> HRESULT {
    fwd_attr!(this, GetItemByIndex(index, key, val))
}
unsafe extern "system" fn act_copy_all_items(this: *mut c_void, dest: *mut c_void) -> HRESULT {
    fwd_attr!(this, CopyAllItems(dest))
}
