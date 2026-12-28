//! Linux V4L2 camera capture backend implementing `greencam_core::Capture`.

use std::collections::HashSet;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use std::time::Instant;

use greencam_core::{
    Capture, CaptureReq, CapturedMeta, FrameLayout, FrameSeq, HostError, PermissionState,
    YuvColorSpace,
};
use nix::errno::Errno;
use nix::fcntl::{open, OFlag};
use nix::sys::stat::Mode;

use super::cancel::{CancelHandle, WaitOutcome};
use super::mjpg::MjpgDecoder;
use super::v4l2_sys::{
    self, v4l2_buffer, v4l2_captureparm, v4l2_fmtdesc, v4l2_format, v4l2_format_union, v4l2_fract,
    v4l2_frmivalenum, v4l2_frmsizeenum, v4l2_pix_format, v4l2_requestbuffers, v4l2_streamparm,
    v4l2_streamparm_union, MmapBuffer, V4L2_BUF_FLAG_ERROR, V4L2_BUF_FLAG_TIMESTAMP_MASK,
    V4L2_BUF_FLAG_TIMESTAMP_MONOTONIC, V4L2_BUF_TYPE_VIDEO_CAPTURE, V4L2_FIELD_ANY,
    V4L2_FRMIVAL_TYPE_CONTINUOUS, V4L2_FRMIVAL_TYPE_DISCRETE, V4L2_FRMIVAL_TYPE_STEPWISE,
    V4L2_FRMSIZE_TYPE_CONTINUOUS, V4L2_FRMSIZE_TYPE_DISCRETE, V4L2_FRMSIZE_TYPE_STEPWISE,
    V4L2_MEMORY_MMAP, V4L2_PIX_FMT_MJPEG, V4L2_PIX_FMT_NV12, V4L2_PIX_FMT_YUYV,
};
use super::{enumerate_devices, errno_to_host_error, probe_permission, select_device};
use crate::negotiate::{
    clamp_fps_to_range, discrete_interval_to_fps, interval_to_fps_range, rank_candidates,
    validate_negotiated_format, CaptureModeCandidate,
};
use crate::{CaptureDiagnostics, IngestEncoding, LinuxCaptureDevice, RawCaptureFormat};

const RING_BUFFER_COUNT: u32 = 4;

/// Enumerated V4L2 frame-size descriptor.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum FrameSizeDesc {
    Discrete {
        width: u32,
        height: u32,
    },
    Stepwise {
        min_width: u32,
        max_width: u32,
        step_width: u32,
        min_height: u32,
        max_height: u32,
        step_height: u32,
    },
}

/// Enumerated V4L2 frame-interval descriptor.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum FrameIntervalDesc {
    Discrete {
        numerator: u32,
        denominator: u32,
    },
    Stepwise {
        min_num: u32,
        min_den: u32,
        max_num: u32,
        max_den: u32,
    },
}

/// Driver-returned format geometry after `VIDIOC_S_FMT`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct NegotiatedFormat {
    pub format: RawCaptureFormat,
    pub width: u32,
    pub height: u32,
    pub bytesperline: u32,
    pub sizeimage: u32,
}

/// Metadata of a dequeued V4L2 buffer before accessing its mapped byte slice.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct DequeuedBufferMeta {
    pub index: u32,
    pub bytesused: usize,
    pub flags: u32,
    pub timestamp_sec: i64,
    pub timestamp_usec: i64,
}

/// Internal seam isolating raw V4L2 ioctls and `mmap` rings for headless unit testing.
pub(crate) trait V4l2Backend: Send {
    fn enumerate_devices(&self) -> Vec<LinuxCaptureDevice>;
    fn probe_permission(&self, device_id: Option<&str>) -> PermissionState;
    fn open_device(&mut self, path: &Path) -> Result<(), i32>;
    fn enum_formats(&self) -> Result<Vec<u32>, i32>;
    fn enum_frame_sizes(&self, fourcc: u32) -> Result<Vec<FrameSizeDesc>, i32>;
    fn enum_frame_intervals(
        &self,
        fourcc: u32,
        width: u32,
        height: u32,
    ) -> Result<Vec<FrameIntervalDesc>, i32>;
    fn set_format(
        &mut self,
        format: RawCaptureFormat,
        width: u32,
        height: u32,
    ) -> Result<NegotiatedFormat, i32>;
    fn set_fps(&mut self, fps: u32) -> Result<u32, i32>;
    fn start_mmap_stream(&mut self, buffer_count: u32) -> Result<(), i32>;
    fn dequeue_nonblocking(&mut self) -> Result<Option<DequeuedBufferMeta>, i32>;
    fn dequeued_slice(&self, index: u32, bytesused: usize) -> Result<&[u8], i32>;
    fn requeue(&mut self, index: u32) -> Result<(), i32>;
    fn stop_stream(&mut self);
    fn raw_fd(&self) -> Option<BorrowedFd<'_>>;
}

/// Production V4L2 backend backed by `v4l2_sys` ioctls and `MmapBuffer`.
#[derive(Debug, Default)]
pub struct RealV4l2Backend {
    fd: Option<OwnedFd>,
    buffers: Vec<MmapBuffer>,
    streaming: bool,
}

impl RealV4l2Backend {
    pub fn new() -> Self {
        Self::default()
    }
}

impl Drop for RealV4l2Backend {
    fn drop(&mut self) {
        self.stop_stream();
    }
}

fn format_to_fourcc(format: RawCaptureFormat) -> Option<u32> {
    match format {
        RawCaptureFormat::Yuyv => Some(V4L2_PIX_FMT_YUYV),
        RawCaptureFormat::Nv12 => Some(V4L2_PIX_FMT_NV12),
        RawCaptureFormat::Mjpg => Some(V4L2_PIX_FMT_MJPEG),
        RawCaptureFormat::Rgba8
        | RawCaptureFormat::Rgb32
        | RawCaptureFormat::Fmt420v
        | RawCaptureFormat::Fmt420y => None,
    }
}

fn fourcc_to_format(fourcc: u32) -> Option<RawCaptureFormat> {
    match fourcc {
        V4L2_PIX_FMT_YUYV => Some(RawCaptureFormat::Yuyv),
        V4L2_PIX_FMT_NV12 => Some(RawCaptureFormat::Nv12),
        V4L2_PIX_FMT_MJPEG => Some(RawCaptureFormat::Mjpg),
        _ => None,
    }
}

impl V4l2Backend for RealV4l2Backend {
    fn enumerate_devices(&self) -> Vec<LinuxCaptureDevice> {
        enumerate_devices()
    }

    fn probe_permission(&self, device_id: Option<&str>) -> PermissionState {
        probe_permission(device_id)
    }

    fn open_device(&mut self, path: &Path) -> Result<(), i32> {
        self.stop_stream();
        let fd = open(
            path,
            OFlag::O_RDWR | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC,
            Mode::empty(),
        )
        .map_err(|err| err as i32)?;
        self.fd = Some(fd);
        Ok(())
    }

    fn enum_formats(&self) -> Result<Vec<u32>, i32> {
        let fd = self.fd.as_ref().ok_or(libc::ENODEV)?.as_fd();
        let mut formats = Vec::new();
        for index in 0_u32.. {
            let mut desc = v4l2_fmtdesc {
                index,
                type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
                ..Default::default()
            };
            match v4l2_sys::enum_fmt(fd, &mut desc) {
                Ok(()) => formats.push(desc.pixelformat),
                Err(Errno::EINVAL) => break,
                Err(err) => return Err(err as i32),
            }
        }
        Ok(formats)
    }

    fn enum_frame_sizes(&self, fourcc: u32) -> Result<Vec<FrameSizeDesc>, i32> {
        let fd = self.fd.as_ref().ok_or(libc::ENODEV)?.as_fd();
        let mut sizes = Vec::new();
        for index in 0_u32.. {
            let mut frmsize = v4l2_frmsizeenum {
                index,
                pixel_format: fourcc,
                ..Default::default()
            };
            match v4l2_sys::enum_framesizes(fd, &mut frmsize) {
                Ok(()) => match frmsize.type_ {
                    V4L2_FRMSIZE_TYPE_DISCRETE => {
                        if let Some(d) = frmsize.discrete() {
                            sizes.push(FrameSizeDesc::Discrete {
                                width: d.width,
                                height: d.height,
                            });
                        }
                    }
                    V4L2_FRMSIZE_TYPE_CONTINUOUS | V4L2_FRMSIZE_TYPE_STEPWISE => {
                        if let Some(s) = frmsize.stepwise() {
                            sizes.push(FrameSizeDesc::Stepwise {
                                min_width: s.min_width,
                                max_width: s.max_width,
                                step_width: s.step_width,
                                min_height: s.min_height,
                                max_height: s.max_height,
                                step_height: s.step_height,
                            });
                        }
                        break;
                    }
                    _ => break,
                },
                Err(Errno::EINVAL) => break,
                Err(Errno::ENOTTY) if index == 0 => break,
                Err(err) => return Err(err as i32),
            }
        }
        Ok(sizes)
    }

    fn enum_frame_intervals(
        &self,
        fourcc: u32,
        width: u32,
        height: u32,
    ) -> Result<Vec<FrameIntervalDesc>, i32> {
        let fd = self.fd.as_ref().ok_or(libc::ENODEV)?.as_fd();
        let mut intervals = Vec::new();
        for index in 0_u32.. {
            let mut frmival = v4l2_frmivalenum {
                index,
                pixel_format: fourcc,
                width,
                height,
                ..Default::default()
            };
            match v4l2_sys::enum_frameintervals(fd, &mut frmival) {
                Ok(()) => match frmival.type_ {
                    V4L2_FRMIVAL_TYPE_DISCRETE => {
                        if let Some(d) = frmival.discrete() {
                            intervals.push(FrameIntervalDesc::Discrete {
                                numerator: d.numerator,
                                denominator: d.denominator,
                            });
                        }
                    }
                    V4L2_FRMIVAL_TYPE_CONTINUOUS | V4L2_FRMIVAL_TYPE_STEPWISE => {
                        if let Some(s) = frmival.stepwise() {
                            intervals.push(FrameIntervalDesc::Stepwise {
                                min_num: s.min.numerator,
                                min_den: s.min.denominator,
                                max_num: s.max.numerator,
                                max_den: s.max.denominator,
                            });
                        }
                        break;
                    }
                    _ => break,
                },
                Err(Errno::EINVAL) => break,
                Err(Errno::ENOTTY) if index == 0 => break,
                Err(err) => return Err(err as i32),
            }
        }
        Ok(intervals)
    }

    fn set_format(
        &mut self,
        format: RawCaptureFormat,
        width: u32,
        height: u32,
    ) -> Result<NegotiatedFormat, i32> {
        let fd = self.fd.as_ref().ok_or(libc::ENODEV)?.as_fd();
        let fourcc = format_to_fourcc(format).ok_or(libc::EINVAL)?;
        let mut fmt = v4l2_format {
            type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
            fmt: v4l2_format_union {
                pix: v4l2_pix_format {
                    width,
                    height,
                    pixelformat: fourcc,
                    field: V4L2_FIELD_ANY,
                    ..Default::default()
                },
            },
        };
        v4l2_sys::s_fmt(fd, &mut fmt).map_err(|err| err as i32)?;
        let pix = fmt.pix().ok_or(libc::EINVAL)?;
        let negotiated_format = fourcc_to_format(pix.pixelformat).ok_or(libc::EINVAL)?;
        Ok(NegotiatedFormat {
            format: negotiated_format,
            width: pix.width,
            height: pix.height,
            bytesperline: pix.bytesperline,
            sizeimage: pix.sizeimage,
        })
    }

    fn set_fps(&mut self, fps: u32) -> Result<u32, i32> {
        let fd = self.fd.as_ref().ok_or(libc::ENODEV)?.as_fd();
        let target_fps = fps.max(1);
        let mut parm = v4l2_streamparm {
            type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
            parm: v4l2_streamparm_union {
                capture: v4l2_captureparm {
                    timeperframe: v4l2_fract {
                        numerator: 1,
                        denominator: target_fps,
                    },
                    ..Default::default()
                },
            },
        };
        match v4l2_sys::s_parm(fd, &mut parm) {
            Ok(()) => {
                let actual = parm
                    .capture()
                    .and_then(|cap| {
                        discrete_interval_to_fps(
                            cap.timeperframe.numerator,
                            cap.timeperframe.denominator,
                        )
                    })
                    .unwrap_or(target_fps);
                Ok(actual)
            }
            Err(Errno::ENOTTY) => Ok(target_fps),
            Err(err) => Err(err as i32),
        }
    }

    fn start_mmap_stream(&mut self, buffer_count: u32) -> Result<(), i32> {
        let fd = self.fd.as_ref().ok_or(libc::ENODEV)?.as_fd();

        let mut req = v4l2_requestbuffers {
            count: buffer_count,
            type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
            memory: V4L2_MEMORY_MMAP,
            ..Default::default()
        };
        v4l2_sys::reqbufs(fd, &mut req).map_err(|err| err as i32)?;
        if req.count == 0 {
            return Err(libc::ENOMEM);
        }

        let mut buffers = Vec::with_capacity(req.count as usize);
        for index in 0..req.count {
            let mut buf = v4l2_buffer {
                index,
                type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
                memory: V4L2_MEMORY_MMAP,
                ..Default::default()
            };
            if let Err(err) = v4l2_sys::querybuf(fd, &mut buf) {
                drop(buffers);
                return Err(err as i32);
            }
            let Some(offset) = buf.mmap_offset() else {
                drop(buffers);
                return Err(libc::EINVAL);
            };
            match MmapBuffer::new(fd, buf.length as usize, offset) {
                Ok(mapped) => buffers.push(mapped),
                Err(err) => {
                    drop(buffers);
                    return Err(err as i32);
                }
            }
        }

        for index in 0..req.count {
            let mut buf = v4l2_buffer {
                index,
                type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
                memory: V4L2_MEMORY_MMAP,
                ..Default::default()
            };
            if let Err(err) = v4l2_sys::qbuf(fd, &mut buf) {
                drop(buffers);
                return Err(err as i32);
            }
        }

        if let Err(err) = v4l2_sys::streamon(fd, V4L2_BUF_TYPE_VIDEO_CAPTURE) {
            drop(buffers);
            return Err(err as i32);
        }

        self.buffers = buffers;
        self.streaming = true;
        Ok(())
    }

    fn dequeue_nonblocking(&mut self) -> Result<Option<DequeuedBufferMeta>, i32> {
        let fd = self.fd.as_ref().ok_or(libc::ENODEV)?.as_fd();
        let mut buf = v4l2_buffer {
            type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
            memory: V4L2_MEMORY_MMAP,
            ..Default::default()
        };
        match v4l2_sys::dqbuf(fd, &mut buf) {
            Ok(()) => Ok(Some(DequeuedBufferMeta {
                index: buf.index,
                bytesused: buf.bytesused as usize,
                flags: buf.flags,
                #[allow(clippy::unnecessary_cast)]
                timestamp_sec: buf.timestamp.tv_sec as i64,
                #[allow(clippy::unnecessary_cast)]
                timestamp_usec: buf.timestamp.tv_usec as i64,
            })),
            Err(Errno::EAGAIN) => Ok(None),
            Err(err) => Err(err as i32),
        }
    }

    fn dequeued_slice(&self, index: u32, bytesused: usize) -> Result<&[u8], i32> {
        let buf = self.buffers.get(index as usize).ok_or(libc::EINVAL)?;
        Ok(buf.as_slice(bytesused))
    }

    fn requeue(&mut self, index: u32) -> Result<(), i32> {
        let fd = self.fd.as_ref().ok_or(libc::ENODEV)?.as_fd();
        let mut buf = v4l2_buffer {
            index,
            type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
            memory: V4L2_MEMORY_MMAP,
            ..Default::default()
        };
        v4l2_sys::qbuf(fd, &mut buf).map_err(|err| err as i32)
    }

    fn stop_stream(&mut self) {
        if let Some(fd) = self.fd.as_ref() {
            if self.streaming {
                let _ = v4l2_sys::streamoff(fd.as_fd(), V4L2_BUF_TYPE_VIDEO_CAPTURE);
                self.streaming = false;
            }
            self.buffers.clear();
            let mut req = v4l2_requestbuffers {
                count: 0,
                type_: V4L2_BUF_TYPE_VIDEO_CAPTURE,
                memory: V4L2_MEMORY_MMAP,
                ..Default::default()
            };
            let _ = v4l2_sys::reqbufs(fd.as_fd(), &mut req);
        } else {
            self.streaming = false;
            self.buffers.clear();
        }
        self.fd = None;
    }

    fn raw_fd(&self) -> Option<BorrowedFd<'_>> {
        self.fd.as_ref().map(AsFd::as_fd)
    }
}

#[derive(Debug)]
struct ActiveStream {
    raw_format: RawCaptureFormat,
    layout: FrameLayout,
    color: YuvColorSpace,
    ingest_encoding: IngestEncoding,
    diagnostics: CaptureDiagnostics,
    mjpg_decoder: Option<MjpgDecoder>,
}

/// Linux V4L2 camera capture implementation of `greencam_core::Capture`.
#[allow(private_bounds)]
#[derive(Debug)]
pub struct V4l2Capture<B: V4l2Backend = RealV4l2Backend> {
    backend: B,
    device_id_hint: Option<String>,
    active: Option<ActiveStream>,
    seq: FrameSeq,
    corrupt_frames: u64,
    dropped_stale_frames: u64,
    fallback_epoch: Instant,
    last_pts_ns: u64,
}

impl Default for V4l2Capture<RealV4l2Backend> {
    fn default() -> Self {
        Self::new()
    }
}

impl V4l2Capture<RealV4l2Backend> {
    /// Creates a new Linux V4L2 capture instance using the real kernel ioctl backend.
    pub fn new() -> Self {
        Self::with_backend(RealV4l2Backend::new())
    }
}

#[allow(private_bounds)]
impl<B: V4l2Backend> V4l2Capture<B> {
    pub(crate) fn with_backend(backend: B) -> Self {
        Self {
            backend,
            device_id_hint: None,
            active: None,
            seq: FrameSeq::default(),
            corrupt_frames: 0,
            dropped_stale_frames: 0,
            fallback_epoch: Instant::now(),
            last_pts_ns: 0,
        }
    }

    /// Sets a `bus_info` hint used by [`Capture::permission`] before `open` is called.
    pub fn with_device_hint(mut self, device_id: Option<String>) -> Self {
        self.device_id_hint = device_id;
        self
    }

    /// Returns the active decoded staging buffer encoding, updated per frame for MJPEG streams.
    pub fn active_ingest_encoding(&self) -> Option<IngestEncoding> {
        self.active.as_ref().map(|stream| stream.ingest_encoding)
    }

    /// Maximum staging bytes required for the active stream (`width * height * 3` for MJPEG).
    pub fn max_staging_bytes(&self) -> usize {
        let Some(stream) = self.active.as_ref() else {
            return 0;
        };
        if stream.raw_format == RawCaptureFormat::Mjpg {
            (stream.layout.width as usize)
                .saturating_mul(stream.layout.height as usize)
                .saturating_mul(3)
        } else {
            stream.layout.byte_len()
        }
    }

    /// Returns active capture diagnostics for telemetry and UI inspection.
    pub fn diagnostics(&self) -> Option<&CaptureDiagnostics> {
        self.active.as_ref().map(|stream| &stream.diagnostics)
    }

    /// Total frames dropped due to V4L2 buffer errors or corrupt MJPEG payloads.
    pub fn corrupt_frames(&self) -> u64 {
        self.corrupt_frames
    }

    /// Total stale frames re-queued without copy/decode during latest-frame-wins draining.
    pub fn dropped_stale_frames(&self) -> u64 {
        self.dropped_stale_frames
    }

    /// Waits until the V4L2 file descriptor is readable, cancelled, or timed out.
    pub fn wait_for_frame(
        &self,
        cancel: &CancelHandle,
        timeout_ms: i32,
    ) -> Result<WaitOutcome, HostError> {
        let fd = self.backend.raw_fd().ok_or(HostError::DeviceLost)?;
        cancel.wait_readable(fd, timeout_ms)
    }

    /// Stops streaming, unmaps kernel buffers, and closes the device file descriptor.
    pub fn close(&mut self) {
        self.backend.stop_stream();
        self.active = None;
    }

    fn collect_candidates(&self, req: &CaptureReq) -> Result<Vec<CaptureModeCandidate>, HostError> {
        let fourccs = self.backend.enum_formats().map_err(errno_to_host_error)?;
        let mut seen_formats = HashSet::new();
        let mut candidates = Vec::new();

        for fourcc in fourccs {
            let Some(raw_format) = fourcc_to_format(fourcc) else {
                continue;
            };
            if !seen_formats.insert(fourcc) {
                continue;
            }

            let sizes = self
                .backend
                .enum_frame_sizes(fourcc)
                .map_err(errno_to_host_error)?;
            let mut resolutions = Vec::new();
            for size in sizes {
                match size {
                    FrameSizeDesc::Discrete { width, height } => {
                        if width > 0 && height > 0 {
                            resolutions.push((width, height));
                        }
                    }
                    FrameSizeDesc::Stepwise {
                        min_width,
                        max_width,
                        step_width,
                        min_height,
                        max_height,
                        step_height,
                    } => {
                        let w = snap_dimension(req.width.max(1), min_width, max_width, step_width);
                        let h =
                            snap_dimension(req.height.max(1), min_height, max_height, step_height);
                        if w > 0 && h > 0 {
                            resolutions.push((w, h));
                        }
                    }
                }
            }

            for (width, height) in resolutions {
                let intervals = self
                    .backend
                    .enum_frame_intervals(fourcc, width, height)
                    .map_err(errno_to_host_error)?;
                let before_len = candidates.len();
                for interval in intervals {
                    match interval {
                        FrameIntervalDesc::Discrete {
                            numerator,
                            denominator,
                        } => {
                            if let Some(fps) = discrete_interval_to_fps(numerator, denominator) {
                                candidates.push(CaptureModeCandidate {
                                    format: raw_format,
                                    width,
                                    height,
                                    fps,
                                });
                            }
                        }
                        FrameIntervalDesc::Stepwise {
                            min_num,
                            min_den,
                            max_num,
                            max_den,
                        } => {
                            if let Some((min_fps, max_fps)) =
                                interval_to_fps_range(min_num, min_den, max_num, max_den)
                            {
                                let fps = clamp_fps_to_range(req.fps, min_fps, max_fps);
                                candidates.push(CaptureModeCandidate {
                                    format: raw_format,
                                    width,
                                    height,
                                    fps,
                                });
                            }
                        }
                    }
                }
                if candidates.len() == before_len {
                    candidates.push(CaptureModeCandidate {
                        format: raw_format,
                        width,
                        height,
                        fps: req.fps.max(1),
                    });
                }
            }
        }

        Ok(candidates)
    }

    fn open_inner(&mut self, req: CaptureReq) -> Result<FrameLayout, HostError> {
        self.close();
        self.device_id_hint = req.device_id.clone();

        let devices = self.backend.enumerate_devices();
        let selected = select_device(&devices, req.device_id.as_deref())?;

        self.backend
            .open_device(&selected.path)
            .map_err(errno_to_host_error)?;

        let result = (|| -> Result<FrameLayout, HostError> {
            let candidates = self.collect_candidates(&req)?;
            let ranked = rank_candidates(&req, &candidates);
            if ranked.is_empty() {
                return Err(HostError::DeviceLost);
            }

            let mut negotiated_choice = None;
            for cand in &ranked {
                match self
                    .backend
                    .set_format(cand.format, cand.width, cand.height)
                {
                    Ok(fmt) => {
                        negotiated_choice = Some((fmt, cand.fps));
                        break;
                    }
                    Err(libc::EINVAL) => continue,
                    Err(errno) => return Err(errno_to_host_error(errno)),
                }
            }

            let (negotiated, target_fps) = negotiated_choice.ok_or(HostError::DeviceLost)?;
            let (layout, color) = validate_negotiated_format(
                negotiated.format,
                negotiated.width,
                negotiated.height,
                negotiated.bytesperline,
                negotiated.sizeimage,
            )?;
            let negotiated_fps = self
                .backend
                .set_fps(target_fps)
                .map_err(errno_to_host_error)?;

            let (mjpg_decoder, ingest_encoding, decode_mode) = match negotiated.format {
                RawCaptureFormat::Mjpg => (
                    Some(MjpgDecoder::new().map_err(|_| HostError::DeviceLost)?),
                    IngestEncoding::PlanarYuv422,
                    "mjpeg-tjDecompressToYUV2-planar",
                ),
                RawCaptureFormat::Yuyv => (None, IngestEncoding::Yuyv, "raw-yuv-zero-copy"),
                RawCaptureFormat::Nv12 => (None, IngestEncoding::Nv12, "raw-yuv-zero-copy"),
                // macOS-only formats: `fourcc_to_format` never yields them on V4L2.
                RawCaptureFormat::Fmt420v | RawCaptureFormat::Fmt420y => {
                    (None, IngestEncoding::Nv12, "raw-yuv-zero-copy")
                }
                RawCaptureFormat::Rgba8 | RawCaptureFormat::Rgb32 => {
                    (None, IngestEncoding::Rgba8, "raw-rgba-zero-copy")
                }
            };

            self.backend
                .start_mmap_stream(RING_BUFFER_COUNT)
                .map_err(errno_to_host_error)?;

            let diagnostics = CaptureDiagnostics {
                device_id: selected.bus_info,
                card_name: selected.card,
                raw_format: negotiated.format,
                negotiated_layout: layout,
                negotiated_fps,
                color,
                decode_mode,
            };

            self.active = Some(ActiveStream {
                raw_format: negotiated.format,
                layout,
                color,
                ingest_encoding,
                diagnostics,
                mjpg_decoder,
            });
            self.last_pts_ns = 0;

            Ok(layout)
        })();

        if result.is_err() {
            self.close();
        }
        result
    }

    fn compute_pts_ns(&mut self, frame: &DequeuedBufferMeta) -> u64 {
        let pts_ns = if (frame.flags & V4L2_BUF_FLAG_TIMESTAMP_MASK)
            == V4L2_BUF_FLAG_TIMESTAMP_MONOTONIC
            && frame.timestamp_sec >= 0
            && frame.timestamp_usec >= 0
        {
            (frame.timestamp_sec as u64)
                .saturating_mul(1_000_000_000)
                .saturating_add((frame.timestamp_usec as u64).saturating_mul(1_000))
        } else {
            let elapsed = self
                .fallback_epoch
                .elapsed()
                .as_nanos()
                .min(u64::MAX as u128) as u64;
            elapsed.max(self.last_pts_ns)
        };
        self.last_pts_ns = pts_ns;
        pts_ns
    }

    fn poll_inner(&mut self, dst: &mut [u8]) -> Result<Option<CapturedMeta>, HostError> {
        if self.active.is_none() {
            return Err(HostError::DeviceLost);
        }

        let mut latest: Option<DequeuedBufferMeta> = None;
        for _ in 0..RING_BUFFER_COUNT {
            match self.backend.dequeue_nonblocking() {
                Ok(Some(meta)) => {
                    if let Some(stale) = latest.replace(meta) {
                        if let Err(errno) = self.backend.requeue(stale.index) {
                            return Err(errno_to_host_error(errno));
                        }
                        self.dropped_stale_frames = self.dropped_stale_frames.saturating_add(1);
                    }
                }
                Ok(None) => break,
                Err(errno) => {
                    if let Some(stale) = latest {
                        let _ = self.backend.requeue(stale.index);
                    }
                    return Err(errno_to_host_error(errno));
                }
            }
        }

        let Some(frame) = latest else {
            return Ok(None);
        };

        if (frame.flags & V4L2_BUF_FLAG_ERROR) != 0 {
            self.backend
                .requeue(frame.index)
                .map_err(errno_to_host_error)?;
            self.corrupt_frames = self.corrupt_frames.saturating_add(1);
            return Ok(None);
        }

        enum DecodeOutcome {
            Ok,
            Corrupt,
            DstTooSmall,
        }

        let (layout, color, outcome) = {
            let active = self.active.as_mut().ok_or(HostError::DeviceLost)?;
            let bytes = self
                .backend
                .dequeued_slice(frame.index, frame.bytesused)
                .map_err(errno_to_host_error)?;

            // Copy of the negotiate-time layout; for MJPG the decoded bytes are planar,
            // so the returned layout is corrected per frame to describe the real bytes.
            let mut meta_layout = active.layout;
            let outcome = match active.raw_format {
                RawCaptureFormat::Mjpg => {
                    let Some(decoder) = active.mjpg_decoder.as_mut() else {
                        return Err(HostError::DeviceLost);
                    };
                    match decoder.decode_to_yuv_planes(
                        bytes,
                        active.layout.width,
                        active.layout.height,
                        dst,
                    ) {
                        Ok((subsamp, _written)) => {
                            active.ingest_encoding = subsamp.to_ingest_encoding();
                            // Report the decoded planar layout so `fill_from_capture`
                            // picks the planar unpack; the negotiate-time label is YUYV.
                            meta_layout.format = subsamp.to_frame_format();
                            meta_layout.stride_bytes = active.layout.width;
                            DecodeOutcome::Ok
                        }
                        Err(super::mjpg::MjpgDecodeError::BufferTooSmall { .. }) => {
                            DecodeOutcome::DstTooSmall
                        }
                        Err(_) => DecodeOutcome::Corrupt,
                    }
                }
                RawCaptureFormat::Yuyv
                | RawCaptureFormat::Nv12
                | RawCaptureFormat::Rgba8
                | RawCaptureFormat::Rgb32
                | RawCaptureFormat::Fmt420v
                | RawCaptureFormat::Fmt420y => {
                    let needed = active.layout.byte_len();
                    if dst.len() < needed {
                        DecodeOutcome::DstTooSmall
                    } else if bytes.len() < needed {
                        DecodeOutcome::Corrupt
                    } else {
                        dst[..needed].copy_from_slice(&bytes[..needed]);
                        DecodeOutcome::Ok
                    }
                }
            };

            (meta_layout, active.color, outcome)
        };

        self.backend
            .requeue(frame.index)
            .map_err(errno_to_host_error)?;

        match outcome {
            DecodeOutcome::Ok => {
                let pts_ns = self.compute_pts_ns(&frame);
                self.seq = self.seq.next();
                Ok(Some(CapturedMeta {
                    seq: self.seq,
                    pts_ns,
                    layout,
                    color,
                }))
            }
            DecodeOutcome::Corrupt => {
                self.corrupt_frames = self.corrupt_frames.saturating_add(1);
                Ok(None)
            }
            DecodeOutcome::DstTooSmall => Err(HostError::DeviceLost),
        }
    }
}

#[allow(private_bounds)]
impl<B: V4l2Backend> Capture for V4l2Capture<B> {
    fn open(&mut self, req: CaptureReq) -> Result<FrameLayout, HostError> {
        catch_unwind(AssertUnwindSafe(|| self.open_inner(req)))
            .unwrap_or(Err(HostError::DeviceLost))
    }

    fn poll(&mut self, dst: &mut [u8]) -> Result<Option<CapturedMeta>, HostError> {
        catch_unwind(AssertUnwindSafe(|| self.poll_inner(dst)))
            .unwrap_or(Err(HostError::DeviceLost))
    }

    fn permission(&self) -> PermissionState {
        catch_unwind(AssertUnwindSafe(|| {
            self.backend
                .probe_permission(self.device_id_hint.as_deref())
        }))
        .unwrap_or(PermissionState::Unknown)
    }
}

fn snap_dimension(target: u32, min: u32, max: u32, step: u32) -> u32 {
    if min >= max {
        return min;
    }
    let clamped = target.clamp(min, max);
    let step = step.max(1);
    min + ((clamped - min) / step) * step
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::path::PathBuf;

    use greencam_core::{DeniedBy, FrameFormat};
    use turbojpeg::{Compressor, Image, PixelFormat, Subsamp};

    use super::*;

    #[derive(Clone, Debug)]
    struct MockQueuedFrame {
        index: u32,
        payload: Vec<u8>,
        flags: u32,
        timestamp_sec: i64,
        timestamp_usec: i64,
    }

    #[derive(Debug)]
    struct MockV4l2Backend {
        devices: Vec<LinuxCaptureDevice>,
        permission_state: PermissionState,
        open_result: Option<Result<(), i32>>,
        formats: Vec<u32>,
        frame_sizes: Vec<(u32, Vec<FrameSizeDesc>)>,
        intervals: Vec<(u32, u32, u32, Vec<FrameIntervalDesc>)>,
        set_format_override: Option<Result<NegotiatedFormat, i32>>,
        bytesperline_override: Option<u32>,
        set_fps_override: Option<Result<u32, i32>>,
        start_stream_err: Option<i32>,
        dequeue_err: Option<i32>,
        dequeue_queue: VecDeque<MockQueuedFrame>,
        active_buffers: Vec<Vec<u8>>,
        requeued_indices: Vec<u32>,
        opened_paths: Vec<PathBuf>,
        stop_count: usize,
        panic_on_open: bool,
        panic_on_poll: bool,
        panic_on_permission: bool,
    }

    impl Default for MockV4l2Backend {
        fn default() -> Self {
            Self {
                devices: Vec::new(),
                permission_state: PermissionState::Unknown,
                open_result: None,
                formats: Vec::new(),
                frame_sizes: Vec::new(),
                intervals: Vec::new(),
                set_format_override: None,
                bytesperline_override: None,
                set_fps_override: None,
                start_stream_err: None,
                dequeue_err: None,
                dequeue_queue: VecDeque::new(),
                active_buffers: Vec::new(),
                requeued_indices: Vec::new(),
                opened_paths: Vec::new(),
                stop_count: 0,
                panic_on_open: false,
                panic_on_poll: false,
                panic_on_permission: false,
            }
        }
    }

    impl Default for MockQueuedFrame {
        fn default() -> Self {
            Self {
                index: 0,
                payload: Vec::new(),
                flags: V4L2_BUF_FLAG_TIMESTAMP_MONOTONIC,
                timestamp_sec: 1,
                timestamp_usec: 0,
            }
        }
    }

    impl MockV4l2Backend {
        fn with_devices(devices: Vec<LinuxCaptureDevice>) -> Self {
            Self {
                devices,
                permission_state: PermissionState::Granted,
                ..Default::default()
            }
        }
    }

    impl V4l2Backend for MockV4l2Backend {
        fn enumerate_devices(&self) -> Vec<LinuxCaptureDevice> {
            self.devices.clone()
        }

        fn probe_permission(&self, _device_id: Option<&str>) -> PermissionState {
            assert!(!self.panic_on_permission, "simulated permission panic");
            self.permission_state
        }

        fn open_device(&mut self, path: &Path) -> Result<(), i32> {
            assert!(!self.panic_on_open, "simulated open panic");
            self.opened_paths.push(path.to_path_buf());
            self.open_result.unwrap_or(Ok(()))
        }

        fn enum_formats(&self) -> Result<Vec<u32>, i32> {
            Ok(self.formats.clone())
        }

        fn enum_frame_sizes(&self, fourcc: u32) -> Result<Vec<FrameSizeDesc>, i32> {
            Ok(self
                .frame_sizes
                .iter()
                .find(|(f, _)| *f == fourcc)
                .map(|(_, sizes)| sizes.clone())
                .unwrap_or_default())
        }

        fn enum_frame_intervals(
            &self,
            fourcc: u32,
            width: u32,
            height: u32,
        ) -> Result<Vec<FrameIntervalDesc>, i32> {
            Ok(self
                .intervals
                .iter()
                .find(|(f, w, h, _)| *f == fourcc && *w == width && *h == height)
                .map(|(_, _, _, ivals)| ivals.clone())
                .unwrap_or_default())
        }

        fn set_format(
            &mut self,
            format: RawCaptureFormat,
            width: u32,
            height: u32,
        ) -> Result<NegotiatedFormat, i32> {
            if let Some(res) = self.set_format_override {
                return res;
            }
            let (bytesperline, sizeimage) = match format {
                RawCaptureFormat::Yuyv => {
                    let bpl = self.bytesperline_override.unwrap_or(width * 2);
                    (bpl, bpl * height)
                }
                RawCaptureFormat::Nv12 | RawCaptureFormat::Fmt420v | RawCaptureFormat::Fmt420y => {
                    let bpl = self.bytesperline_override.unwrap_or(width);
                    (bpl, bpl * height + bpl * height.div_ceil(2))
                }
                RawCaptureFormat::Mjpg => (0, (width * height / 4).max(1024)),
                RawCaptureFormat::Rgba8 | RawCaptureFormat::Rgb32 => {
                    let bpl = self.bytesperline_override.unwrap_or(width * 4);
                    (bpl, bpl * height)
                }
            };
            Ok(NegotiatedFormat {
                format,
                width,
                height,
                bytesperline,
                sizeimage,
            })
        }

        fn set_fps(&mut self, fps: u32) -> Result<u32, i32> {
            self.set_fps_override.unwrap_or(Ok(fps))
        }

        fn start_mmap_stream(&mut self, buffer_count: u32) -> Result<(), i32> {
            if let Some(err) = self.start_stream_err {
                return Err(err);
            }
            self.active_buffers = vec![Vec::new(); buffer_count as usize];
            Ok(())
        }

        fn dequeue_nonblocking(&mut self) -> Result<Option<DequeuedBufferMeta>, i32> {
            assert!(!self.panic_on_poll, "simulated poll panic");
            if let Some(err) = self.dequeue_err {
                return Err(err);
            }
            let Some(frame) = self.dequeue_queue.pop_front() else {
                return Ok(None);
            };
            let idx = frame.index as usize;
            if idx >= self.active_buffers.len() {
                return Err(libc::EINVAL);
            }
            let bytesused = frame.payload.len();
            self.active_buffers[idx] = frame.payload;
            Ok(Some(DequeuedBufferMeta {
                index: frame.index,
                bytesused,
                flags: frame.flags,
                timestamp_sec: frame.timestamp_sec,
                timestamp_usec: frame.timestamp_usec,
            }))
        }

        fn dequeued_slice(&self, index: u32, bytesused: usize) -> Result<&[u8], i32> {
            let buf = self
                .active_buffers
                .get(index as usize)
                .ok_or(libc::EINVAL)?;
            let count = bytesused.min(buf.len());
            Ok(&buf[..count])
        }

        fn requeue(&mut self, index: u32) -> Result<(), i32> {
            self.requeued_indices.push(index);
            Ok(())
        }

        fn stop_stream(&mut self) {
            self.stop_count += 1;
            self.active_buffers.clear();
        }

        fn raw_fd(&self) -> Option<BorrowedFd<'_>> {
            None
        }
    }

    fn device(bus_info: &str, card: &str, path: &str) -> LinuxCaptureDevice {
        LinuxCaptureDevice {
            bus_info: bus_info.to_owned(),
            card: card.to_owned(),
            driver: "uvcvideo".to_owned(),
            path: PathBuf::from(path),
        }
    }

    fn req_640_yuyv(device_id: Option<&str>) -> CaptureReq {
        CaptureReq {
            device_id: device_id.map(str::to_owned),
            width: 640,
            height: 480,
            fps: 30,
            preferred_formats: vec![FrameFormat::Yuyv],
            prefer_mjpg: false,
        }
    }

    fn setup_yuyv_backend(devices: Vec<LinuxCaptureDevice>) -> MockV4l2Backend {
        let mut backend = MockV4l2Backend::with_devices(devices);
        backend.formats = vec![V4L2_PIX_FMT_YUYV];
        backend.frame_sizes = vec![(
            V4L2_PIX_FMT_YUYV,
            vec![FrameSizeDesc::Discrete {
                width: 640,
                height: 480,
            }],
        )];
        backend.intervals = vec![(
            V4L2_PIX_FMT_YUYV,
            640,
            480,
            vec![FrameIntervalDesc::Discrete {
                numerator: 1,
                denominator: 30,
            }],
        )];
        backend
    }

    fn encode_mjpg_frame(width: usize, height: usize, rgb: [u8; 3], subsamp: Subsamp) -> Vec<u8> {
        let mut pixels = Vec::with_capacity(width * height * 3);
        for _ in 0..(width * height) {
            pixels.extend_from_slice(&rgb);
        }
        let image = Image {
            pixels: pixels.as_slice(),
            width,
            pitch: width * 3,
            height,
            format: PixelFormat::RGB,
        };
        let mut compressor = Compressor::new().expect("compressor should init");
        compressor.set_subsamp(subsamp).expect("subsamp valid");
        compressor.set_quality(90).expect("quality valid");
        compressor
            .compress_to_vec(image)
            .expect("JPEG encode should succeed")
    }

    #[test]
    fn capture_trait_is_send_and_object_safe() {
        fn assert_capture<T: Capture + Send>() {}
        assert_capture::<V4l2Capture<RealV4l2Backend>>();
        assert_capture::<V4l2Capture<MockV4l2Backend>>();
    }

    #[test]
    fn bus_info_matches_across_reordered_video_nodes_and_repeated_open_tears_down() {
        let backend = setup_yuyv_backend(vec![
            device("usb-0000:00:14.0-1", "Built-in", "/dev/video0"),
            device("usb-0000:00:14.0-2", "Logitech Brio", "/dev/video2"),
        ]);
        let mut cap = V4l2Capture::with_backend(backend);

        let layout1 = cap
            .open(req_640_yuyv(Some("usb-0000:00:14.0-2")))
            .expect("first open should match /dev/video2");
        assert_eq!(layout1.width, 640);
        assert_eq!(cap.backend.opened_paths, vec![PathBuf::from("/dev/video2")]);
        assert_eq!(cap.backend.stop_count, 1);

        // Simulate hot-plug / reboot reordering: same bus_info now sits on /dev/video4.
        cap.backend.devices = vec![
            device("usb-0000:00:14.0-2", "Logitech Brio", "/dev/video4"),
            device("usb-0000:00:14.0-1", "Built-in", "/dev/video0"),
        ];

        let layout2 = cap
            .open(req_640_yuyv(Some("usb-0000:00:14.0-2")))
            .expect("second open should follow bus_info to /dev/video4");
        assert_eq!(layout2.height, 480);
        assert_eq!(
            cap.backend.opened_paths,
            vec![PathBuf::from("/dev/video2"), PathBuf::from("/dev/video4")]
        );
        // Second open() tore down the first active stream before opening the new one.
        assert_eq!(cap.backend.stop_count, 2);
    }

    #[test]
    fn poll_drains_four_buffers_latest_frame_wins_and_handles_eagain() {
        let backend = setup_yuyv_backend(vec![device("usb-1", "Cam", "/dev/video0")]);
        let mut cap = V4l2Capture::with_backend(backend);
        let layout = cap.open(req_640_yuyv(None)).expect("open should succeed");
        let frame_len = layout.byte_len();

        for idx in 0_u32..4 {
            cap.backend.dequeue_queue.push_back(MockQueuedFrame {
                index: idx,
                payload: vec![(idx + 1) as u8; frame_len],
                flags: V4L2_BUF_FLAG_TIMESTAMP_MONOTONIC,
                timestamp_sec: 10,
                timestamp_usec: i64::from(idx) * 1_000,
            });
        }

        let mut dst = vec![0_u8; frame_len];
        let meta = cap
            .poll(&mut dst)
            .expect("poll should succeed")
            .expect("latest frame should be returned");

        assert_eq!(cap.dropped_stale_frames(), 3);
        assert_eq!(meta.seq, FrameSeq(1));
        assert_eq!(meta.pts_ns, 10_003_000_000);
        assert!(dst.iter().all(|&b| b == 4));
        assert_eq!(cap.backend.requeued_indices, vec![0, 1, 2, 3]);

        // Empty queue (EAGAIN) returns Ok(None) without incrementing seq or dropped counts.
        assert_eq!(cap.poll(&mut dst), Ok(None));
        assert_eq!(cap.dropped_stale_frames(), 3);
    }

    #[test]
    fn maps_enodev_ebusy_and_eacces_without_std_io_error_leakage() {
        // EACCES on open -> PermissionDenied
        let mut cap_eacces = V4l2Capture::with_backend(setup_yuyv_backend(vec![device(
            "usb-1",
            "Cam",
            "/dev/video0",
        )]));
        cap_eacces.backend.open_result = Some(Err(libc::EACCES));
        assert!(matches!(
            cap_eacces.open(req_640_yuyv(None)),
            Err(HostError::PermissionDenied {
                denied_by: DeniedBy::Policy,
                ..
            })
        ));

        // EBUSY on open -> DeviceBusy
        let mut cap_ebusy = V4l2Capture::with_backend(setup_yuyv_backend(vec![device(
            "usb-1",
            "Cam",
            "/dev/video0",
        )]));
        cap_ebusy.backend.open_result = Some(Err(libc::EBUSY));
        assert_eq!(
            cap_ebusy.open(req_640_yuyv(None)),
            Err(HostError::DeviceBusy)
        );

        // ENODEV on poll -> DeviceLost
        let mut cap_enodev = V4l2Capture::with_backend(setup_yuyv_backend(vec![device(
            "usb-1",
            "Cam",
            "/dev/video0",
        )]));
        let layout = cap_enodev.open(req_640_yuyv(None)).expect("open succeeds");
        cap_enodev.backend.dequeue_err = Some(libc::ENODEV);
        let mut dst = vec![0_u8; layout.byte_len()];
        assert_eq!(cap_enodev.poll(&mut dst), Err(HostError::DeviceLost));
    }

    #[test]
    fn mjpg_decode_in_poll_updates_encoding_and_drops_corrupt_frames_gracefully() {
        let _guard = super::super::mjpg::COUNTME_GUARD
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (w, h) = (32_u32, 16_u32);
        let mut backend =
            MockV4l2Backend::with_devices(vec![device("usb-mjpg", "USB2 Webcam", "/dev/video0")]);
        backend.formats = vec![V4L2_PIX_FMT_MJPEG];
        backend.frame_sizes = vec![(
            V4L2_PIX_FMT_MJPEG,
            vec![FrameSizeDesc::Discrete {
                width: w,
                height: h,
            }],
        )];
        backend.intervals = vec![(
            V4L2_PIX_FMT_MJPEG,
            w,
            h,
            vec![FrameIntervalDesc::Discrete {
                numerator: 1,
                denominator: 30,
            }],
        )];

        let mut cap = V4l2Capture::with_backend(backend);
        let layout = cap
            .open(CaptureReq {
                device_id: None,
                width: w,
                height: h,
                fps: 30,
                preferred_formats: vec![FrameFormat::Yuyv],
                prefer_mjpg: false,
            })
            .expect("MJPG open should succeed");

        assert_eq!(layout.format, FrameFormat::Yuyv);
        assert_eq!(layout.stride_bytes, w * 2);
        assert_eq!(cap.max_staging_bytes(), (w * h * 3) as usize);
        let diag = cap.diagnostics().expect("diagnostics should be populated");
        assert_eq!(diag.raw_format, RawCaptureFormat::Mjpg);
        assert_eq!(diag.color, YuvColorSpace::for_mjpeg_jfif(h));
        assert_eq!(diag.decode_mode, "mjpeg-tjDecompressToYUV2-planar");

        let mut dst = vec![0_u8; cap.max_staging_bytes()];

        // 1. Corrupt JPEG -> requeued, corrupt_frames == 1, returns Ok(None)
        cap.backend.dequeue_queue.push_back(MockQueuedFrame {
            index: 0,
            payload: b"corrupt-jpeg-payload".to_vec(),
            flags: 0,
            ..Default::default()
        });
        assert_eq!(cap.poll(&mut dst), Ok(None));
        assert_eq!(cap.corrupt_frames(), 1);
        assert_eq!(cap.backend.requeued_indices, vec![0]);

        // 2. Real 4:2:0 JPEG -> decoded into planar YUV, encoding updated, seq == 1
        let jpeg_420 = encode_mjpg_frame(w as usize, h as usize, [0, 255, 0], Subsamp::Sub2x2);
        cap.backend.dequeue_queue.push_back(MockQueuedFrame {
            index: 1,
            payload: jpeg_420,
            flags: V4L2_BUF_FLAG_TIMESTAMP_MONOTONIC,
            timestamp_sec: 42,
            timestamp_usec: 500,
        });
        let meta = cap
            .poll(&mut dst)
            .expect("valid MJPG poll should succeed")
            .expect("frame metadata expected");
        assert_eq!(meta.seq, FrameSeq(1));
        assert_eq!(meta.pts_ns, 42_000_500_000);
        assert_eq!(
            cap.active_ingest_encoding(),
            Some(IngestEncoding::PlanarYuv420)
        );
        // The polled layout must describe the decoded planar bytes, not the
        // negotiate-time YUYV label, so fill_from_capture picks the planar unpack.
        assert_eq!(meta.layout.format, FrameFormat::PlanarYuv420);
        assert_eq!(meta.layout.stride_bytes, w);
        assert_eq!(
            meta.layout.byte_len(),
            (w as usize) * (h as usize) + 2 * (w as usize).div_ceil(2) * (h as usize).div_ceil(2)
        );
        assert!((145..=155).contains(&dst[0]));
        assert_eq!(cap.backend.requeued_indices, vec![0, 1]);
    }

    #[test]
    fn catch_unwind_prevents_panics_crossing_capture_seam() {
        let mut backend_perm = MockV4l2Backend::with_devices(vec![]);
        backend_perm.panic_on_permission = true;
        let cap_perm = V4l2Capture::with_backend(backend_perm);
        assert_eq!(cap_perm.permission(), PermissionState::Unknown);

        let mut backend_open = setup_yuyv_backend(vec![device("usb-1", "Cam", "/dev/video0")]);
        backend_open.panic_on_open = true;
        let mut cap_open = V4l2Capture::with_backend(backend_open);
        assert_eq!(
            cap_open.open(req_640_yuyv(None)),
            Err(HostError::DeviceLost)
        );

        let backend_poll = setup_yuyv_backend(vec![device("usb-1", "Cam", "/dev/video0")]);
        let mut cap_poll = V4l2Capture::with_backend(backend_poll);
        let layout = cap_poll.open(req_640_yuyv(None)).expect("open succeeds");
        cap_poll.backend.panic_on_poll = true;
        let mut dst = vec![0_u8; layout.byte_len()];
        assert_eq!(cap_poll.poll(&mut dst), Err(HostError::DeviceLost));
    }
}
