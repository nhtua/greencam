//! AVFoundation camera capture (M8 spec §5.1–§5.3).
//!
//! * [`enumerate_devices`] — `AVCaptureDeviceDiscoverySession` (video;
//!   built-in wide-angle, external, continuity) → `device_id = uniqueID`,
//!   `label = localizedName`, `is_mock = false`. The mock is added by `host.rs`.
//! * [`open`] — resolves `req.device_id` (`None` → first device), opens a
//!   [`MacCapture`], and reports the wire format from
//!   [`MacCapture::diagnostics`] (`Fmt420v` / `Fmt420y`).
//! * [`MacCapture`] implements `greencam_core::Capture`: a sample-buffer
//!   delegate on a private serial queue keeps the newest `CVPixelBuffer` in a
//!   one-slot mailbox; `poll` copies it with `crate::plane_copy::copy_nv12`.
//!   No allocation per frame in `poll` or the delegate.
//!
//! Objective-C exceptions are not caught by `catch_unwind`, so every call
//! that can throw is guarded first: `canAddInput`/`canAddOutput`, the
//! output's `availableVideoCVPixelFormatTypes`, the active format taken from
//! the device's own `formats`, and frame durations inside the chosen range.

#![allow(unsafe_code)]

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchRetained};
use greencam_core::{
    Capture, CaptureReq, CapturedMeta, FrameLayout, FrameSeq, HostError, PermissionState,
    YuvColorSpace,
};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject};
use objc2::{define_class, msg_send, AllocAnyThread, DefinedClass};
use objc2_av_foundation::{
    AVCaptureConnection, AVCaptureDevice, AVCaptureDeviceDiscoverySession, AVCaptureDeviceFormat,
    AVCaptureDeviceInput, AVCaptureDevicePosition, AVCaptureDeviceTypeBuiltInWideAngleCamera,
    AVCaptureDeviceTypeContinuityCamera, AVCaptureDeviceTypeExternal,
    AVCaptureDeviceWasDisconnectedNotification, AVCaptureOutput, AVCaptureSession,
    AVCaptureSessionRuntimeErrorNotification, AVCaptureVideoDataOutput,
    AVCaptureVideoDataOutputSampleBufferDelegate, AVMediaTypeVideo,
};
use objc2_core_foundation::{CFRetained, CFString};
use objc2_core_media::{CMSampleBuffer, CMTime, CMVideoFormatDescriptionGetDimensions};
use objc2_core_video::{
    kCVPixelBufferPixelFormatTypeKey, kCVReturnSuccess, CVPixelBuffer,
    CVPixelBufferGetBaseAddressOfPlane, CVPixelBufferGetBytesPerRowOfPlane, CVPixelBufferGetHeight,
    CVPixelBufferGetHeightOfPlane, CVPixelBufferGetPixelFormatType, CVPixelBufferGetPlaneCount,
    CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags,
    CVPixelBufferUnlockBaseAddress,
};
use objc2_foundation::{
    NSArray, NSDictionary, NSNotification, NSNotificationCenter, NSNotificationName, NSNumber,
    NSObject, NSString,
};

use crate::avfoundation_map::{
    cmtime_to_ns, fourcc_for_raw_format, host_error_for_av_error, mode_choices, pick_mode,
    LatestFrameSlot, NativeMode, FOURCC_420V,
};
use crate::host::{CaptureDeviceInfo, OpenedCapture};
use crate::negotiate::validate_negotiated_format;
use crate::plane_copy::copy_nv12;
use crate::{CaptureDiagnostics, RawCaptureFormat};

/// How long `open` waits for the user to answer the camera prompt.
const PERMISSION_REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// Label of the private serial queue the delegate runs on.
const DELEGATE_QUEUE_LABEL: &str = "com.greencam.capture.avfoundation";
/// Consecutive mismatched frames (about 1 s at 30 fps) before `poll`
/// reports `DeviceLost`.
const MAX_CONSECUTIVE_MISMATCHES: u32 = 30;

/// A retained `CVPixelBuffer` held by the mailbox.
struct PixelBuffer(CFRetained<CVPixelBuffer>);

// SAFETY: `CVPixelBuffer` is a CoreFoundation type whose retain/release is
// thread-safe. The delegate moves a buffer into the mailbox and `poll` moves
// it out under the mailbox mutex; only one thread holds a given buffer at a
// time, and its base address is locked/read/unlocked by that thread alone.
unsafe impl Send for PixelBuffer {}

/// State shared by `MacCapture`, the delegate, and the notification blocks.
struct FrameShared {
    slot: LatestFrameSlot<PixelBuffer>,
    /// Set by the disconnect / runtime-error observers; `poll` → `DeviceLost`.
    lost: AtomicBool,
}

define_class!(
    // SAFETY: `NSObject` has no subclassing requirements and the class does
    // not implement `Drop`.
    #[unsafe(super(NSObject))]
    #[name = "GreenCamAVFSampleBufferDelegate"]
    #[ivars = Arc<FrameShared>]
    struct SampleBufferDelegate;

    unsafe impl NSObjectProtocol for SampleBufferDelegate {}

    unsafe impl AVCaptureVideoDataOutputSampleBufferDelegate for SampleBufferDelegate {
        #[unsafe(method(captureOutput:didOutputSampleBuffer:fromConnection:))]
        fn capture_output_did_output(
            &self,
            _output: &AVCaptureOutput,
            sample_buffer: &CMSampleBuffer,
            _connection: &AVCaptureConnection,
        ) {
            let shared = self.ivars();
            let _ = catch_unwind(AssertUnwindSafe(|| store_sample(shared, sample_buffer)));
        }
    }
);

impl SampleBufferDelegate {
    fn new(shared: Arc<FrameShared>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(shared);
        // SAFETY: `NSObject`'s `init` on a freshly allocated instance.
        unsafe { msg_send![super(this), init] }
    }
}

/// Delegate body: retain the image buffer and replace the mailbox content.
/// Allocation-free (a CF retain and a pointer swap under the mutex).
fn store_sample(shared: &FrameShared, sample_buffer: &CMSampleBuffer) {
    // SAFETY: `sample_buffer` is valid for the duration of the callback.
    // `CMSampleBufferGetImageBuffer` follows the Get rule (not owned); the
    // objc2 wrapper retains it, so the returned `CFRetained` is ours.
    let Some(image) = (unsafe { sample_buffer.image_buffer() }) else {
        return;
    };
    // SAFETY: as above; reads a plain struct.
    let pts = unsafe { sample_buffer.presentation_time_stamp() };
    let Some(pts_ns) = cmtime_to_ns(pts.value, pts.timescale, pts.flags.0) else {
        return;
    };
    shared.slot.store(PixelBuffer(image), pts_ns);
}

/// The running AVFoundation graph. Dropping it stops the session and drains
/// the delegate queue.
struct Session {
    session: Retained<AVCaptureSession>,
    output: Retained<AVCaptureVideoDataOutput>,
    _input: Retained<AVCaptureDeviceInput>,
    _delegate: Retained<SampleBufferDelegate>,
    queue: DispatchRetained<DispatchQueue>,
    observers: Vec<Retained<ProtocolObject<dyn NSObjectProtocol>>>,
    shared: Arc<FrameShared>,
    layout: FrameLayout,
    color: YuvColorSpace,
    fourcc: u32,
}

// SAFETY: the AVFoundation objects here are only touched by the thread that
// owns the `MacCapture` (`&mut self` methods and `Drop`); `Capture` is
// `Send`, not `Sync`, so they are never used from two threads at once.
// AVCaptureSession start/stop and the output's delegate setter are
// documented as callable from any thread. The delegate's ivars (`Arc` of a
// `Sync` mailbox) are the only state shared with the delegate queue.
unsafe impl Send for Session {}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            // SAFETY: stopping a session and clearing the delegate never
            // throw; `setSampleBufferDelegate:nil queue:nil` is the
            // documented way to detach.
            unsafe {
                self.session.stopRunning();
                self.output.setSampleBufferDelegate_queue(None, None);
            }
            // Drain: any callback already queued finishes before this returns.
            // Never waits on a new frame (AM-33).
            self.queue.exec_sync(|| {});
            let center = NSNotificationCenter::defaultCenter();
            for observer in self.observers.drain(..) {
                // SAFETY: `observer` is a token returned by
                // `addObserverForName:object:queue:usingBlock:`.
                unsafe { center.removeObserver(observer.as_ref()) };
            }
            self.shared.slot.clear();
        }));
    }
}

/// AVFoundation capture session behind the OS-blind `Capture` seam.
pub(crate) struct MacCapture {
    session: Option<Session>,
    diagnostics: Option<CaptureDiagnostics>,
    seq: FrameSeq,
    /// Frames skipped because the buffer did not match the negotiated
    /// format, plane count, or size.
    mismatched_frames: u64,
    /// Mismatches since the last good frame; `MAX_CONSECUTIVE_MISMATCHES`
    /// in a row → `DeviceLost` instead of a silent stall.
    consecutive_mismatches: u32,
}

impl MacCapture {
    /// Unopened capture; `Capture::open` configures and starts the session.
    pub(crate) fn new() -> Self {
        Self {
            session: None,
            diagnostics: None,
            seq: FrameSeq(0),
            mismatched_frames: 0,
            consecutive_mismatches: 0,
        }
    }

    /// Negotiated format and decode mode (`decode_mode = "avfoundation"`)
    /// after a successful `open`; `None` before.
    pub(crate) fn diagnostics(&self) -> Option<CaptureDiagnostics> {
        self.diagnostics.clone()
    }

    /// Frames the delegate replaced before `poll` took them (parity with
    /// `V4l2Capture::dropped_stale_frames`).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn dropped_stale_frames(&self) -> u64 {
        self.session
            .as_ref()
            .map_or(0, |s| s.shared.slot.dropped_stale_frames())
    }

    /// Frames skipped for a format, plane-count, or size mismatch.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn mismatched_frames(&self) -> u64 {
        self.mismatched_frames
    }

    fn open_inner(&mut self, req: CaptureReq) -> Result<FrameLayout, HostError> {
        self.session = None;
        self.diagnostics = None;
        super::permission::ensure_access(PERMISSION_REQUEST_TIMEOUT)?;

        let device = resolve_device(req.device_id.as_deref())?;
        // SAFETY: plain property reads on a valid device.
        let formats = unsafe { device.formats() };
        let modes = native_modes(&formats);
        let choice =
            pick_mode(&req, &mode_choices(&modes, req.fps)).ok_or(HostError::DeviceLost)?;
        let format = formats
            .iter()
            .nth(choice.format_index)
            .ok_or(HostError::DeviceLost)?;
        let width = choice.candidate.width;
        let height = choice.candidate.height;

        // SAFETY: plain constructor.
        let output = unsafe { AVCaptureVideoDataOutput::new() };
        let raw_format = supported_output_format(&output, choice.candidate.format)?;
        let fourcc = fourcc_for_raw_format(raw_format).ok_or(HostError::DeviceLost)?;
        let sizeimage = width.saturating_mul(height).saturating_mul(3) / 2;
        let (layout, color) =
            validate_negotiated_format(raw_format, width, height, width, sizeimage)?;

        let shared = Arc::new(FrameShared {
            slot: LatestFrameSlot::new(),
            lost: AtomicBool::new(false),
        });
        // Touch the mutex once so any lazy init happens here, not per frame.
        shared.slot.clear();

        // SAFETY: `device` is a valid capture device; failures come back as
        // `NSError`, not exceptions.
        let input = unsafe { AVCaptureDeviceInput::deviceInputWithDevice_error(&device) }
            .map_err(|err| host_error_for_av_error(err.code()))?;
        // SAFETY: plain constructor.
        let session = unsafe { AVCaptureSession::new() };
        let queue = DispatchQueue::new(DELEGATE_QUEUE_LABEL, None);
        let delegate = SampleBufferDelegate::new(Arc::clone(&shared));

        // SAFETY: every call below is guarded against its documented
        // exceptions: inputs/outputs only after `canAdd*`, a pixel format
        // from `availableVideoCVPixelFormatTypes`, a non-null serial queue
        // with the delegate, an active format from `device.formats`, and
        // durations inside that format's frame-rate range.
        unsafe {
            session.beginConfiguration();
            if !session.canAddInput(&input) {
                session.commitConfiguration();
                return Err(HostError::DeviceBusy);
            }
            session.addInput(&input);

            output.setAlwaysDiscardsLateVideoFrames(true);
            let settings = pixel_format_settings(fourcc);
            output.setVideoSettings(Some(&settings));
            output.setSampleBufferDelegate_queue(
                Some(ProtocolObject::from_ref(&*delegate)),
                Some(&queue),
            );
            if !session.canAddOutput(&output) {
                session.commitConfiguration();
                return Err(HostError::DeviceBusy);
            }
            session.addOutput(&output);

            if let Err(err) = device.lockForConfiguration() {
                session.commitConfiguration();
                return Err(match host_error_for_av_error(err.code()) {
                    HostError::DeviceLost => HostError::DeviceBusy,
                    other => other,
                });
            }
            device.setActiveFormat(&format);
            let (value, timescale) = choice.frame_duration;
            let duration = CMTime::new(value, timescale);
            device.setActiveVideoMinFrameDuration(duration);
            device.setActiveVideoMaxFrameDuration(duration);
            session.commitConfiguration();
        }

        let observers = observe_loss(&session, &device, &shared);
        // SAFETY: the session is fully configured; `startRunning` blocks
        // until running or failed (a failure posts the runtime-error
        // notification observed above). The device stays locked across the
        // start so the session preset cannot override the active format.
        let running = unsafe {
            session.startRunning();
            device.unlockForConfiguration();
            session.isRunning()
        };

        let card_name = unsafe { device.localizedName() }.to_string();
        let device_id = unsafe { device.uniqueID() }.to_string();
        let fps = frame_rate(choice.frame_duration).unwrap_or(choice.candidate.fps);
        let built = Session {
            session,
            output,
            _input: input,
            _delegate: delegate,
            queue,
            observers,
            shared,
            layout,
            color,
            fourcc,
        };
        if !running {
            // Dropping `built` stops and drains.
            return Err(HostError::DeviceBusy);
        }
        self.session = Some(built);
        self.seq = FrameSeq(0);
        self.mismatched_frames = 0;
        self.consecutive_mismatches = 0;
        self.diagnostics = Some(CaptureDiagnostics {
            device_id,
            card_name,
            raw_format,
            negotiated_layout: layout,
            negotiated_fps: fps,
            color,
            decode_mode: "avfoundation",
        });
        Ok(layout)
    }

    fn poll_inner(&mut self, dst: &mut [u8]) -> Result<Option<CapturedMeta>, HostError> {
        let Some(session) = self.session.as_ref() else {
            return Err(HostError::DeviceLost);
        };
        if session.shared.lost.load(Ordering::Acquire) {
            return Err(HostError::DeviceLost);
        }
        let layout = session.layout;
        if dst.len() < layout.byte_len() {
            return Err(HostError::DeviceLost);
        }
        let Some((buffer, pts_ns)) = session.shared.slot.try_take() else {
            return Ok(None);
        };
        let copied = copy_pixel_buffer(&buffer.0, session.fourcc, layout, dst);
        drop(buffer);
        if !copied {
            self.mismatched_frames = self.mismatched_frames.saturating_add(1);
            self.consecutive_mismatches = self.consecutive_mismatches.saturating_add(1);
            if self.consecutive_mismatches >= MAX_CONSECUTIVE_MISMATCHES {
                return Err(HostError::DeviceLost);
            }
            return Ok(None);
        }
        self.consecutive_mismatches = 0;
        self.seq = self.seq.next();
        Ok(Some(CapturedMeta {
            seq: self.seq,
            pts_ns,
            layout,
            color: session.color,
        }))
    }
}

impl Capture for MacCapture {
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

/// Locks the buffer read-only, copies both NV12 planes into `dst` honoring
/// each plane's `bytesPerRow`, and unlocks. `false` (frame skipped) when the
/// buffer does not match the negotiated format or cannot be locked.
fn copy_pixel_buffer(
    buffer: &CVPixelBuffer,
    fourcc: u32,
    layout: FrameLayout,
    dst: &mut [u8],
) -> bool {
    let width = layout.width as usize;
    let height = layout.height as usize;
    if CVPixelBufferGetPixelFormatType(buffer) != fourcc
        || CVPixelBufferGetPlaneCount(buffer) != 2
        || CVPixelBufferGetWidth(buffer) != width
        || CVPixelBufferGetHeight(buffer) != height
    {
        return false;
    }
    // SAFETY: `buffer` is a valid retained pixel buffer; the same flags are
    // passed to the matching unlock below.
    if unsafe { CVPixelBufferLockBaseAddress(buffer, CVPixelBufferLockFlags::ReadOnly) }
        != kCVReturnSuccess
    {
        return false;
    }
    let copied = (|| {
        let y = plane(buffer, 0)?;
        let uv = plane(buffer, 1)?;
        copy_nv12(
            y.0,
            y.1,
            uv.0,
            uv.1,
            width,
            height,
            dst,
            layout.stride_bytes as usize,
        )
        .ok()
    })()
    .is_some();
    // SAFETY: balances the successful lock above with the same flags.
    unsafe { CVPixelBufferUnlockBaseAddress(buffer, CVPixelBufferLockFlags::ReadOnly) };
    copied
}

/// A locked plane as `(bytes, bytes_per_row)`.
fn plane(buffer: &CVPixelBuffer, index: usize) -> Option<(&[u8], usize)> {
    let base = CVPixelBufferGetBaseAddressOfPlane(buffer, index).cast::<u8>();
    let stride = CVPixelBufferGetBytesPerRowOfPlane(buffer, index);
    let rows = CVPixelBufferGetHeightOfPlane(buffer, index);
    let len = stride.checked_mul(rows)?;
    if base.is_null() {
        return None;
    }
    // SAFETY: the base address is locked (caller) and CoreVideo allocates
    // `bytesPerRow × height` bytes per plane; the slice does not outlive
    // the lock because it borrows `buffer` and the caller unlocks after use.
    Some((unsafe { std::slice::from_raw_parts(base, len) }, stride))
}

/// Picks the output pixel format: the negotiated one if the output offers
/// it, else `420v`; `DeviceLost` if neither is offered.
fn supported_output_format(
    output: &AVCaptureVideoDataOutput,
    wanted: RawCaptureFormat,
) -> Result<RawCaptureFormat, HostError> {
    // SAFETY: plain property read.
    let available = unsafe { output.availableVideoCVPixelFormatTypes() };
    let offers = |fourcc: u32| available.iter().any(|n| n.as_u32() == fourcc);
    match fourcc_for_raw_format(wanted) {
        Some(fourcc) if offers(fourcc) => Ok(wanted),
        _ if offers(FOURCC_420V) => Ok(RawCaptureFormat::Fmt420v),
        _ => Err(HostError::DeviceLost),
    }
}

/// `videoSettings = @{ kCVPixelBufferPixelFormatTypeKey: @(fourcc) }`.
fn pixel_format_settings(fourcc: u32) -> Retained<NSDictionary<NSString, AnyObject>> {
    // SAFETY: reads an `extern` static CFString constant.
    let key: &CFString = unsafe { kCVPixelBufferPixelFormatTypeKey };
    // SAFETY: `CFString` is toll-free bridged to `NSString`; same object.
    let key: &NSString = unsafe { &*(key as *const CFString).cast::<NSString>() };
    let value = NSNumber::new_u32(fourcc);
    let value: &AnyObject = &value;
    NSDictionary::from_slices(&[key], &[value])
}

/// Every `formats[i]` × `videoSupportedFrameRateRanges[j]`.
fn native_modes(formats: &NSArray<AVCaptureDeviceFormat>) -> Vec<NativeMode> {
    let mut modes = Vec::new();
    for (format_index, format) in formats.iter().enumerate() {
        // SAFETY: plain property reads on a valid format object.
        let (desc, ranges) = unsafe {
            (
                format.formatDescription(),
                format.videoSupportedFrameRateRanges(),
            )
        };
        // SAFETY: a device video format's description is a video description.
        let dims = unsafe { CMVideoFormatDescriptionGetDimensions(&desc) };
        // SAFETY: plain read.
        let fourcc = unsafe { desc.media_sub_type() };
        for range in ranges.iter() {
            // SAFETY: plain property reads.
            let (min, max) = unsafe { (range.minFrameDuration(), range.maxFrameDuration()) };
            modes.push(NativeMode {
                format_index,
                width: dims.width,
                height: dims.height,
                fourcc,
                min_duration: (min.value, min.timescale),
                max_duration: (max.value, max.timescale),
            });
        }
    }
    modes
}

/// Integer fps of a `(value, timescale)` frame duration, rounded.
fn frame_rate((value, timescale): (i64, i32)) -> Option<u32> {
    if value <= 0 || timescale <= 0 {
        return None;
    }
    u32::try_from((i64::from(timescale) + value / 2) / value).ok()
}

/// Registers the disconnect and runtime-error observers; each sets `lost`.
fn observe_loss(
    session: &AVCaptureSession,
    device: &AVCaptureDevice,
    shared: &Arc<FrameShared>,
) -> Vec<Retained<ProtocolObject<dyn NSObjectProtocol>>> {
    let center = NSNotificationCenter::defaultCenter();
    // SAFETY: reads `extern` static notification-name constants.
    let names: [(&NSNotificationName, &AnyObject); 2] = unsafe {
        [
            (AVCaptureDeviceWasDisconnectedNotification, device.as_ref()),
            (AVCaptureSessionRuntimeErrorNotification, session.as_ref()),
        ]
    };
    names
        .into_iter()
        .map(|(name, object)| {
            let shared = Arc::clone(shared);
            let block = RcBlock::new(move |_note: NonNull<NSNotification>| {
                let _ = catch_unwind(AssertUnwindSafe(|| {
                    shared.lost.store(true, Ordering::Release);
                }));
            });
            // SAFETY: valid name/object; a `nil` queue runs the block on the
            // posting thread, which only stores an atomic.
            unsafe {
                center.addObserverForName_object_queue_usingBlock(
                    Some(name),
                    Some(object),
                    None,
                    &block,
                )
            }
        })
        .collect()
}

/// Connected video devices, in discovery order.
fn discover_devices() -> Vec<Retained<AVCaptureDevice>> {
    // SAFETY: reads `extern` static constants; the discovery session takes
    // a non-empty device-type list and the video media type, which do not
    // throw.
    unsafe {
        let Some(video) = AVMediaTypeVideo else {
            return Vec::new();
        };
        let types = NSArray::from_slice(&[
            AVCaptureDeviceTypeBuiltInWideAngleCamera,
            AVCaptureDeviceTypeExternal,
            AVCaptureDeviceTypeContinuityCamera,
        ]);
        let discovery =
            AVCaptureDeviceDiscoverySession::discoverySessionWithDeviceTypes_mediaType_position(
                &types,
                Some(video),
                AVCaptureDevicePosition::Unspecified,
            );
        discovery.devices().to_vec()
    }
}

/// The device for `device_id` (a `uniqueID`), or the first one for `None`.
fn resolve_device(device_id: Option<&str>) -> Result<Retained<AVCaptureDevice>, HostError> {
    match device_id {
        Some(id) => {
            let id = NSString::from_str(id);
            // SAFETY: class method lookup by unique ID; returns nil if absent.
            let device =
                unsafe { AVCaptureDevice::deviceWithUniqueID(&id) }.ok_or(HostError::DeviceLost)?;
            // SAFETY: reads an `extern` static; `hasMediaType:` does not throw.
            let is_video =
                unsafe { AVMediaTypeVideo.is_some_and(|video| device.hasMediaType(video)) };
            if is_video {
                Ok(device)
            } else {
                Err(HostError::DeviceLost)
            }
        }
        None => discover_devices()
            .into_iter()
            .next()
            .ok_or(HostError::DeviceLost),
    }
}

/// Opens the AVFoundation device named by `req.device_id` (a `uniqueID`;
/// `None` → first device). Never called with the mock id (`host.rs`
/// handles it).
pub(crate) fn open(req: CaptureReq) -> Result<OpenedCapture, HostError> {
    let mut capture = MacCapture::new();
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

/// Lists connected AVFoundation video devices (mock excluded).
pub(crate) fn enumerate_devices() -> Vec<CaptureDeviceInfo> {
    catch_unwind(|| {
        discover_devices()
            .iter()
            .map(|device| {
                // SAFETY: plain property reads on a valid device.
                let (id, name) = unsafe { (device.uniqueID(), device.localizedName()) };
                CaptureDeviceInfo {
                    device_id: id.to_string(),
                    label: name.to_string(),
                    is_mock: false,
                }
            })
            .collect()
    })
    .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use greencam_core::{Capture, CaptureReq, FrameFormat};

    use super::{frame_rate, MacCapture};

    #[test]
    fn frame_rate_rounds_durations() {
        assert_eq!(frame_rate((1, 30)), Some(30));
        assert_eq!(frame_rate((1001, 30_000)), Some(30));
        assert_eq!(frame_rate((0, 30)), None);
    }

    // Setup: grant the terminal camera access in System Settings › Privacy &
    // Security › Camera; connect a camera. Run with `-- --ignored --nocapture`.
    #[ignore]
    #[test]
    fn mac_capture_counts_stale_and_mismatched_frames() {
        let mut cap = MacCapture::new();
        let layout = cap
            .open(CaptureReq {
                device_id: None,
                width: 1920,
                height: 1080,
                fps: 30,
                preferred_formats: vec![FrameFormat::Nv12],
                prefer_mjpg: false,
            })
            .expect("open first camera");
        let mut dst = vec![0_u8; layout.byte_len()];
        let mut wait_frame = |cap: &mut MacCapture| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while cap.poll(&mut dst).expect("poll").is_none() {
                assert!(Instant::now() < deadline, "no frame");
                std::thread::sleep(Duration::from_millis(1));
            }
        };
        wait_frame(&mut cap);
        let before = cap.dropped_stale_frames();
        // No poll for 500 ms: every frame but the newest is stale.
        std::thread::sleep(Duration::from_millis(500));
        wait_frame(&mut cap);
        eprintln!(
            "dropped_stale_frames={} mismatched_frames={}",
            cap.dropped_stale_frames(),
            cap.mismatched_frames()
        );
        assert!(cap.dropped_stale_frames() - before >= 10);
        assert_eq!(cap.mismatched_frames(), 0);
    }
}
