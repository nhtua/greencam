//! Linux `v4l2loopback` virtual-camera output backend implementing
//! `greencam_core::Output` (`01` §5–§6, Spike 9.7-3, AM-24, AM-33).
//!
//! Exact V4L2 `VIDEO_OUTPUT` mmap semantics (plan §2 decision 2): unlike
//! `VIDEO_CAPTURE` (where empty buffers are `QBUF`ed before `STREAMON`),
//! `V4L2_BUF_TYPE_VIDEO_OUTPUT` starts with **all** `REQBUFS` buffers owned by
//! userspace. [`V4l2LoopbackOutput::submit`] drains completed buffers via
//! non-blocking `DQBUF`, drops cleanly when none are free (zero blocking, zero
//! allocation), copies into the mapped buffer, `QBUF`s with the monotonic
//! `pts_ns` timestamp, and calls `STREAMON` on the first queued frame. Format
//! negotiation is unconditional `V4L2_PIX_FMT_YUYV` (AM-24) with optional
//! `NV12` only when requested and accepted by the kernel; the driver-negotiated
//! `bytesperline` is exposed via [`V4l2LoopbackOutput::negotiated_layout`]
//! (AM-33).

use std::borrow::Cow;
use std::os::fd::{AsFd, OwnedFd};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};

use greencam_core::{
    FrameFormat, FrameLayout, FrameSeq, HostError, Output, OutputFrame, SinkKind, SinkState,
};
use nix::errno::Errno;
use nix::fcntl::{open, OFlag};
use nix::sys::stat::Mode;

use super::v4l2_sys::{
    self, v4l2_buffer, v4l2_format, v4l2_fract, v4l2_requestbuffers, v4l2_streamparm, MmapBuffer,
    V4L2_BUF_TYPE_VIDEO_OUTPUT, V4L2_FIELD_ANY, V4L2_FIELD_NONE, V4L2_MEMORY_MMAP,
    V4L2_PIX_FMT_NV12, V4L2_PIX_FMT_YUYV,
};
use super::{enumerate_output_devices, errno_to_host_error, is_video_output_device};

/// Verbatim `01` §6 `NeedsSystemInstall` remediation when the `v4l2loopback`
/// module is absent. The app never loads kernel modules or asks for root
/// (`01` §9.5).
pub const V4L2LOOPBACK_REMEDIATION: &str =
    "sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1";

/// `REQBUFS` ring depth for `VIDEO_OUTPUT` (spec §5.3: `count = 2..=4`).
/// Hardware verification of the depth against the consumer `max_buffers` is
/// the spike 9.7-3 test's job (Task 8).
const OUTPUT_BUFFER_DEPTH: u32 = 4;

/// Ring-depth upper bound; also fixes the size of the zero-allocation free
/// tracking array inside [`V4l2LoopbackOutput::submit`].
const MAX_OUTPUT_BUFFERS: usize = 4;

/// Frame rate offered through `VIDIOC_S_PARM` (best effort: `ENOTTY`/`EINVAL`
/// are tolerated, spec §5.3 step 1).
const OUTPUT_FPS_NUM: u32 = 30;
const OUTPUT_FPS_DEN: u32 = 1;

/// Internal seam isolating raw V4L2 ioctls and the `mmap` ring from
/// [`V4l2LoopbackOutput`] so every state transition, `bytesperline` readback,
/// queue-full drop, and errno mapping is unit-testable headlessly via
/// `MockV4l2OutputDevice` (spec §5.3).
pub(crate) trait V4l2OutputBackend: Send {
    /// Opens `path` `O_RDWR | O_NONBLOCK | O_CLOEXEC` and verifies via
    /// `QUERYCAP` that it is a video output node.
    fn open_device(&mut self, path: &Path) -> Result<(), i32>;

    /// `S_FMT` (`VIDEO_OUTPUT`) plus best-effort `S_PARM`, returning the
    /// driver-negotiated layout (AM-33: driver `bytesperline`, never assumed).
    fn set_format(
        &mut self,
        fourcc: u32,
        width: u32,
        height: u32,
        fps_num: u32,
        fps_den: u32,
    ) -> Result<FrameLayout, i32>;

    /// `REQBUFS` + `QUERYBUF` + `mmap` per buffer, returning the ring depth
    /// the driver granted. After this returns, on `VIDEO_OUTPUT` **all**
    /// buffers are owned by userspace (plan §2 decision 2).
    fn request_buffers(&mut self, count: u32) -> Result<u32, i32>;

    /// `STREAMON` for `V4L2_BUF_TYPE_VIDEO_OUTPUT`.
    fn stream_on(&mut self) -> Result<(), i32>;

    /// Non-blocking `DQBUF`; `Ok(None)` means the driver queue is empty
    /// (`EAGAIN`). Never blocks.
    fn try_dequeue(&mut self) -> Result<Option<u32>, i32>;

    /// Copies `data` into the mapped buffer `index`, clamped to the mapped
    /// length; the tail is zero-filled so consumers never read stale bytes.
    fn copy_into(&mut self, index: u32, data: &[u8]) -> Result<(), i32>;

    /// `QBUF`s buffer `index` carrying the monotonic `pts_ns` timestamp.
    fn queue(&mut self, index: u32, pts_ns: u64) -> Result<(), i32>;
}

/// Builds the verbatim `01` §6 error for "no `v4l2loopback` device exists".
fn no_loopback_device_error() -> HostError {
    HostError::NeedsSystemInstall {
        remediation: Cow::Borrowed(V4L2LOOPBACK_REMEDIATION),
    }
}

/// Maps a pipeline `FrameFormat` to its V4L2 FourCC for the two formats this
/// sink can emit; `None` for the RGBA swaps `v4l2loopback` cannot consume.
fn frame_format_to_fourcc(format: FrameFormat) -> Option<u32> {
    match format {
        FrameFormat::Yuyv => Some(V4L2_PIX_FMT_YUYV),
        FrameFormat::Nv12 => Some(V4L2_PIX_FMT_NV12),
        FrameFormat::Rgba8Unorm | FrameFormat::Bgra8Unorm => None,
        // Planar YUV is a capture-only staging format; the loopback cannot emit it.
        FrameFormat::PlanarYuv420 | FrameFormat::PlanarYuv422 | FrameFormat::PlanarYuv444 => None,
    }
}

/// Maps a driver-echoed FourCC back to a `FrameFormat` for the negotiated layout.
fn fourcc_to_frame_format(fourcc: u32) -> Option<FrameFormat> {
    match fourcc {
        V4L2_PIX_FMT_YUYV => Some(FrameFormat::Yuyv),
        V4L2_PIX_FMT_NV12 => Some(FrameFormat::Nv12),
        _ => None,
    }
}

/// Maps the current UI-facing sink state back to the seam-facing error so a
/// `submit()` after a failed `start()` preserves the exact remediation string.
fn sink_state_to_host_error(state: &SinkState) -> HostError {
    match state {
        SinkState::Ready => HostError::ProducerNotConnected,
        SinkState::PermissionDenied {
            denied_by,
            remediation,
        } => HostError::PermissionDenied {
            denied_by: *denied_by,
            remediation: remediation.clone(),
        },
        SinkState::NeedsSystemInstall { remediation } => HostError::NeedsSystemInstall {
            remediation: remediation.clone(),
        },
        SinkState::DeviceBusy => HostError::DeviceBusy,
        SinkState::DeviceLost => HostError::DeviceLost,
        SinkState::ProducerNotConnected => HostError::ProducerNotConnected,
        SinkState::GpuDeviceLost => HostError::GpuDeviceLost,
    }
}

/// Production [`V4l2OutputBackend`] backed by `v4l2_sys` ioctls and
/// `MmapBuffer` — the only module-adjacent code touching raw fds, mirroring
/// the `RealV4l2Backend` capture idiom.
#[derive(Debug, Default)]
pub struct RealV4l2OutputDevice {
    fd: Option<OwnedFd>,
    buffers: Vec<MmapBuffer>,
    /// `bytesused` recorded per buffer by [`V4l2OutputBackend::copy_into`],
    /// reused verbatim by [`V4l2OutputBackend::queue`].
    copy_lens: Vec<usize>,
}

impl RealV4l2OutputDevice {
    pub(crate) fn new() -> Self {
        Self::default()
    }
}

impl V4l2OutputBackend for RealV4l2OutputDevice {
    fn open_device(&mut self, path: &Path) -> Result<(), i32> {
        let fd = open(
            path,
            OFlag::O_RDWR | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC,
            Mode::empty(),
        )
        .map_err(|err| err as i32)?;
        let cap = v4l2_sys::querycap(fd.as_fd()).map_err(|err| err as i32)?;
        if !is_video_output_device(&cap) {
            return Err(libc::ENODEV);
        }
        self.fd = Some(fd);
        Ok(())
    }

    fn set_format(
        &mut self,
        fourcc: u32,
        width: u32,
        height: u32,
        fps_num: u32,
        fps_den: u32,
    ) -> Result<FrameLayout, i32> {
        let fd = self.fd.as_ref().ok_or(libc::EBADF)?.as_fd();
        let mut fmt = v4l2_format {
            type_: V4L2_BUF_TYPE_VIDEO_OUTPUT,
            ..Default::default()
        };
        {
            let pix = fmt.pix_mut().ok_or(libc::EINVAL)?;
            pix.width = width;
            pix.height = height;
            pix.pixelformat = fourcc;
            pix.field = V4L2_FIELD_ANY;
        }
        v4l2_sys::s_fmt(fd, &mut fmt).map_err(|err| err as i32)?;
        let negotiated = fmt.pix().ok_or(libc::EINVAL)?;
        if negotiated.pixelformat != fourcc {
            // Driver echoed a different format: treat as a rejection so the
            // caller can fall back cleanly (AM-24 NV12 path).
            return Err(libc::EINVAL);
        }
        // Best-effort frame rate: `ENOTTY`/`EINVAL` tolerated, others fatal.
        let mut parm = v4l2_streamparm {
            type_: V4L2_BUF_TYPE_VIDEO_OUTPUT,
            ..Default::default()
        };
        parm.parm.output.timeperframe = v4l2_fract {
            numerator: fps_num,
            denominator: fps_den,
        };
        if let Err(err) = v4l2_sys::s_parm(fd, &mut parm) {
            if !matches!(err, Errno::ENOTTY | Errno::EINVAL) {
                return Err(err as i32);
            }
        }
        let format = fourcc_to_frame_format(negotiated.pixelformat).ok_or(libc::EINVAL)?;
        Ok(FrameLayout {
            width: negotiated.width,
            height: negotiated.height,
            stride_bytes: negotiated.bytesperline,
            format,
        })
    }

    fn request_buffers(&mut self, count: u32) -> Result<u32, i32> {
        let fd = self.fd.as_ref().ok_or(libc::EBADF)?.as_fd();
        let mut req = v4l2_requestbuffers {
            count,
            type_: V4L2_BUF_TYPE_VIDEO_OUTPUT,
            memory: V4L2_MEMORY_MMAP,
            ..Default::default()
        };
        v4l2_sys::reqbufs(fd, &mut req).map_err(|err| err as i32)?;
        let granted = req.count;
        self.buffers.clear();
        self.copy_lens.clear();
        for index in 0..granted {
            let mut buf = v4l2_buffer {
                index,
                type_: V4L2_BUF_TYPE_VIDEO_OUTPUT,
                memory: V4L2_MEMORY_MMAP,
                ..Default::default()
            };
            v4l2_sys::querybuf(fd, &mut buf).map_err(|err| err as i32)?;
            let offset = buf.mmap_offset().ok_or(libc::EINVAL)?;
            let mapped =
                MmapBuffer::new(fd, buf.length as usize, offset).map_err(|err| err as i32)?;
            self.buffers.push(mapped);
            self.copy_lens.push(0);
        }
        Ok(granted)
    }

    fn stream_on(&mut self) -> Result<(), i32> {
        let fd = self.fd.as_ref().ok_or(libc::EBADF)?.as_fd();
        v4l2_sys::streamon(fd, V4L2_BUF_TYPE_VIDEO_OUTPUT).map_err(|err| err as i32)
    }

    fn try_dequeue(&mut self) -> Result<Option<u32>, i32> {
        let fd = self.fd.as_ref().ok_or(libc::EBADF)?.as_fd();
        let mut buf = v4l2_buffer {
            type_: V4L2_BUF_TYPE_VIDEO_OUTPUT,
            memory: V4L2_MEMORY_MMAP,
            ..Default::default()
        };
        match v4l2_sys::dqbuf(fd, &mut buf) {
            Ok(()) => Ok(Some(buf.index)),
            Err(Errno::EAGAIN) => Ok(None),
            Err(err) => Err(err as i32),
        }
    }

    fn copy_into(&mut self, index: u32, data: &[u8]) -> Result<(), i32> {
        let index = index as usize;
        let mapped = self
            .buffers
            .get(index)
            .map(MmapBuffer::len)
            .ok_or(libc::EINVAL)?;
        let copy_len = data.len().min(mapped);
        {
            let dst = self.buffers[index].as_mut_slice(mapped);
            dst[..copy_len].copy_from_slice(&data[..copy_len]);
            if copy_len < mapped {
                dst[copy_len..].fill(0);
            }
        }
        self.copy_lens[index] = copy_len;
        Ok(())
    }

    fn queue(&mut self, index: u32, pts_ns: u64) -> Result<(), i32> {
        let fd = self.fd.as_ref().ok_or(libc::EBADF)?.as_fd();
        let bytesused = self.copy_lens.get(index as usize).copied().unwrap_or(0);
        let mut buf = v4l2_buffer {
            index,
            type_: V4L2_BUF_TYPE_VIDEO_OUTPUT,
            memory: V4L2_MEMORY_MMAP,
            bytesused: bytesused as u32,
            field: V4L2_FIELD_NONE,
            timestamp: libc::timeval {
                tv_sec: (pts_ns / 1_000_000_000) as libc::time_t,
                tv_usec: ((pts_ns % 1_000_000_000) / 1_000) as libc::suseconds_t,
            },
            ..Default::default()
        };
        v4l2_sys::qbuf(fd, &mut buf).map_err(|err| err as i32)
    }
}

/// Linux `v4l2loopback` primary virtual-camera sink (`SinkKind::VirtualCamera`,
/// `01` §5–§6, Spike 9.7-3). `Output::start` negotiates the format and mmap
/// ring once; every later [`Output::submit`] is non-blocking, allocation-free,
/// and drops cleanly when the consumer stalls.
#[allow(private_bounds)]
#[derive(Debug)]
pub struct V4l2LoopbackOutput<B: V4l2OutputBackend = RealV4l2OutputDevice> {
    backend: B,
    device_path: Option<PathBuf>,
    state: SinkState,
    negotiated: Option<FrameLayout>,
    /// `true` once the first frame was `QBUF`ed and `STREAMON` called.
    streaming: bool,
    /// Per-slot "owned by userspace" tracker (spec §5.3: fixed-size array,
    /// zero heap alloc in `submit`). `true` = free to `QBUF`.
    free: [bool; MAX_OUTPUT_BUFFERS],
    /// Ring depth granted by the driver (`<= MAX_OUTPUT_BUFFERS`).
    free_len: usize,
    dropped_frames: u64,
    frames_submitted: u64,
    last_seq: Option<FrameSeq>,
    last_pts_ns: u64,
}

#[allow(private_bounds)]
impl<B: V4l2OutputBackend> V4l2LoopbackOutput<B> {
    /// Injects a backend seam for headless testing (crate-internal, mirroring
    /// `V4l2Capture::with_backend`).
    pub(crate) fn with_backend(backend: B, device_path: Option<PathBuf>) -> Self {
        Self {
            backend,
            device_path,
            state: SinkState::ProducerNotConnected,
            negotiated: None,
            streaming: false,
            free: [true; MAX_OUTPUT_BUFFERS],
            free_len: 0,
            dropped_frames: 0,
            frames_submitted: 0,
            last_seq: None,
            last_pts_ns: 0,
        }
    }

    /// Returns the driver-negotiated layout (`bytesperline` from
    /// `VIDIOC_S_FMT`, AM-33), or `None` before a successful `start`.
    pub fn negotiated_layout(&self) -> Option<FrameLayout> {
        self.negotiated
    }

    /// Frames dropped because the consumer stalled (kernel queue full).
    pub fn dropped_frames(&self) -> u64 {
        self.dropped_frames
    }

    /// Frames successfully `QBUF`ed to the driver.
    pub fn frames_submitted(&self) -> u64 {
        self.frames_submitted
    }

    fn start_inner(&mut self, layout: FrameLayout) -> Result<(), HostError> {
        if frame_format_to_fourcc(layout.format).is_none() {
            return self.fail_start(HostError::BackendMismatch {
                remediation: Cow::Borrowed(
                    "v4l2loopback sink accepts only YUYV or NV12 output layouts",
                ),
            });
        }
        let Some(path) = self.device_path.clone() else {
            // No output loopback device exists at all (`01` §6).
            return self.fail_start(no_loopback_device_error());
        };
        if let Err(errno) = self.backend.open_device(&path) {
            return self.fail_start_errno(errno);
        }
        let requested =
            frame_format_to_fourcc(layout.format).expect("layout format validated above");
        let negotiated = match self.backend.set_format(
            requested,
            layout.width,
            layout.height,
            OUTPUT_FPS_NUM,
            OUTPUT_FPS_DEN,
        ) {
            Ok(layout) => layout,
            Err(errno) => {
                if requested != V4L2_PIX_FMT_NV12 {
                    return self.fail_start_errno(errno);
                }
                // Kernel build without the NV12 `#ifdef` (AM-24): fall back
                // cleanly to the unconditional YUYV negotiation.
                match self.backend.set_format(
                    V4L2_PIX_FMT_YUYV,
                    layout.width,
                    layout.height,
                    OUTPUT_FPS_NUM,
                    OUTPUT_FPS_DEN,
                ) {
                    Ok(layout) => layout,
                    Err(errno) => return self.fail_start_errno(errno),
                }
            }
        };
        if !negotiated.stride_is_valid() {
            // Driver echoed a geometry we cannot trust (AM-33).
            return self.fail_start_errno(libc::EINVAL);
        }
        let granted = match self.backend.request_buffers(OUTPUT_BUFFER_DEPTH) {
            Ok(count) => count,
            Err(errno) => return self.fail_start_errno(errno),
        };
        if granted == 0 || granted as usize > MAX_OUTPUT_BUFFERS {
            return self.fail_start_errno(libc::EINVAL);
        }
        self.negotiated = Some(negotiated);
        self.free = [true; MAX_OUTPUT_BUFFERS];
        self.free_len = granted as usize;
        self.streaming = false;
        self.state = SinkState::Ready;
        Ok(())
    }

    /// Maps a `start`-phase errno: missing device (`ENOENT`/`ENODEV`) is the
    /// verbatim `NeedsSystemInstall` remediation (`01` §6); everything else
    /// goes through the frozen errno mapping (`EACCES`/`EPERM` →
    /// `PermissionDenied(Policy)`, `EBUSY` → `DeviceBusy`, `ENODEV`/`EIO` →
    /// `DeviceLost`, spec §5.3).
    fn fail_start_errno(&mut self, errno: i32) -> Result<(), HostError> {
        let err = if errno == libc::ENOENT || errno == libc::ENODEV {
            no_loopback_device_error()
        } else {
            errno_to_host_error(errno)
        };
        self.fail_start(err)
    }

    fn fail_start(&mut self, err: HostError) -> Result<(), HostError> {
        self.state = SinkState::from(err.clone());
        Err(err)
    }

    fn submit_inner(&mut self, frame: OutputFrame<'_>) -> Result<(), HostError> {
        if self.state != SinkState::Ready {
            return Err(sink_state_to_host_error(&self.state));
        }
        let Some(layout) = self.negotiated else {
            return Err(HostError::ProducerNotConnected);
        };
        if frame.layout != layout {
            return Err(HostError::DeviceLost);
        }
        if frame.bytes.len() < layout.byte_len() {
            return Err(HostError::ProducerNotConnected);
        }
        // Drain completed buffers first: on VIDEO_OUTPUT the consumer returns
        // finished buffers via DQBUF; EAGAIN means "queue empty", never a
        // block (plan §2 decision 2). Bounded by the owned-buffer count: we
        // can never own more than `free_len` buffers, so anything past that
        // is kernel noise, not our queue. v4l2loopback with `exclusive_caps=1`
        // and no actively reading consumer has been observed cycling buffers
        // back without ever answering EAGAIN (hardware observation
        // 2026-12-18) — an unbounded drain livelocked at 100% CPU there.
        if self.streaming {
            for _ in 0..self.free_len {
                match self.backend.try_dequeue() {
                    Ok(Some(index)) => {
                        let idx = index as usize;
                        if idx < self.free_len {
                            self.free[idx] = true;
                        }
                    }
                    Ok(None) => break,
                    Err(errno) => return self.fail_submit(errno),
                }
            }
        }
        let Some(idx) = self.free[..self.free_len].iter().position(|free| *free) else {
            // Consumer stalled / driver queue full: drop this frame cleanly —
            // never blocks, never allocates (AM-26, AM-29).
            self.dropped_frames = self.dropped_frames.saturating_add(1);
            return Ok(());
        };
        if let Err(errno) = self.backend.copy_into(idx as u32, frame.bytes) {
            return self.fail_submit(errno);
        }
        if let Err(errno) = self.backend.queue(idx as u32, frame.pts_ns) {
            return self.fail_submit(errno);
        }
        self.free[idx] = false;
        if !self.streaming {
            // STREAMON on the first queued frame (plan §2 decision 2).
            if let Err(errno) = self.backend.stream_on() {
                return self.fail_submit(errno);
            }
            self.streaming = true;
        }
        self.frames_submitted = self.frames_submitted.saturating_add(1);
        self.last_seq = Some(frame.seq);
        self.last_pts_ns = frame.pts_ns;
        Ok(())
    }

    /// Maps a `submit`-phase errno through the frozen mapping and moves the
    /// sink state so later calls keep reporting the exact failure.
    fn fail_submit(&mut self, errno: i32) -> Result<(), HostError> {
        let err = errno_to_host_error(errno);
        self.state = SinkState::from(err.clone());
        Err(err)
    }
}

impl V4l2LoopbackOutput<RealV4l2OutputDevice> {
    /// Creates the sink for an explicit `/dev/videoN` path, or — when `None` —
    /// for the first enumerated `V4L2_CAP_VIDEO_OUTPUT` node
    /// (`enumerate_output_devices()`, spec §5.3). Device absence is only
    /// diagnosed at `start`, never here.
    pub fn new(device_path: Option<PathBuf>) -> Self {
        let resolved = match device_path {
            Some(path) => Some(path),
            None => enumerate_output_devices()
                .first()
                .map(|device| device.path.clone()),
        };
        Self::with_backend(RealV4l2OutputDevice::new(), resolved)
    }
}

#[allow(private_bounds)]
impl<B: V4l2OutputBackend> Output for V4l2LoopbackOutput<B> {
    fn kind(&self) -> SinkKind {
        SinkKind::VirtualCamera
    }

    fn state(&self) -> SinkState {
        self.state.clone()
    }

    fn start(&mut self, layout: FrameLayout) -> Result<(), HostError> {
        // `§9.1` rule 4: a panic must never cross the sink seam.
        catch_unwind(AssertUnwindSafe(|| self.start_inner(layout)))
            .unwrap_or(Err(HostError::DeviceLost))
    }

    fn submit(&mut self, frame: OutputFrame<'_>) -> Result<(), HostError> {
        catch_unwind(AssertUnwindSafe(|| self.submit_inner(frame)))
            .unwrap_or(Err(HostError::DeviceLost))
    }
}

/// Reads the `v4l2loopback` consumer-side ring depth from
/// `/sys/module/v4l2loopback/parameters/max_buffers` for diagnostics and the
/// M3 gate report (`01` §5). `None` when the module is absent or the value is
/// unparsable.
pub fn read_max_buffers_sysfs() -> Option<u32> {
    read_max_buffers_sysfs_from(Path::new("/sys/module/v4l2loopback/parameters/max_buffers"))
}

fn read_max_buffers_sysfs_from(path: &Path) -> Option<u32> {
    let raw = std::fs::read_to_string(path).ok()?;
    raw.trim().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verbatim `01` §6 remediation strings the sink must preserve unchanged.
    const MODPROBE: &str = "sudo modprobe v4l2loopback video_nr=10 exclusive_caps=1";
    const USERMOD: &str =
        "Add the camera device: run `sudo usermod -aG video $USER`, then sign out and back in.";

    const YUYV_640X480: FrameLayout = FrameLayout {
        width: 640,
        height: 480,
        stride_bytes: 1280,
        format: FrameFormat::Yuyv,
    };
    const NV12_640X480: FrameLayout = FrameLayout {
        width: 640,
        height: 480,
        stride_bytes: 1280,
        format: FrameFormat::Nv12,
    };
    const LOOPBACK: &str = "/dev/video10";

    /// Headless [`V4l2OutputBackend`] double: configurable per-ioctl errno,
    /// driver-negotiated stride, simulated consumer completions, and full call
    /// recording (spec §5.3 item 5).
    #[derive(Debug, Default)]
    struct MockV4l2OutputDevice {
        /// errno returned by `open_device` (`None` = success).
        open_error: Option<i32>,
        /// errno returned by `set_format` for any fourcc (`None` = success).
        format_error: Option<i32>,
        /// When set, an `NV12` `S_FMT` is rejected with this errno (kernel
        /// build without the NV12 `#ifdef`, AM-24).
        nv12_error: Option<i32>,
        /// Driver-negotiated stride echoed back from `S_FMT` (AM-33); `0`
        /// falls back to `width * 2`.
        bytesperline: u32,
        /// errno returned by `request_buffers`.
        reqbufs_error: Option<i32>,
        /// errno returned by `stream_on`.
        streamon_error: Option<i32>,
        /// errno returned by `copy_into`.
        copy_error: Option<i32>,
        /// errno returned by `queue`.
        queue_error: Option<i32>,
        /// errno returned by `try_dequeue` (overrides the `completed` queue).
        dequeue_error: Option<i32>,
        /// Panics instead of answering `set_format` (catch_unwind test).
        panic_on_format: bool,
        /// Panics instead of answering `queue` (catch_unwind test).
        panic_on_queue: bool,
        /// Indices the simulated consumer has finished reading (DQBUF source).
        completed: Vec<u32>,
        /// Simulates the observed kernel state where DQBUF never yields
        /// EAGAIN (v4l2loopback `exclusive_caps=1` with no active reader:
        /// buffers cycle back without bound — hardware observation
        /// 2026-12-18). Every call answers `Ok(Some(0))` and panics past
        /// [`MAX_OUTPUT_BUFFERS`] so an unbounded drain fails fast instead
        /// of hanging the suite.
        dequeue_forever: bool,
        /// `try_dequeue` calls while [`Self::dequeue_forever`] is armed.
        dequeue_forever_calls: u32,
        /// Observed calls.
        opened: Vec<PathBuf>,
        set_formats: Vec<(u32, u32, u32)>,
        streamon_count: u32,
        queued: Vec<(u32, u64)>,
        copied: Vec<(u32, Vec<u8>)>,
    }

    impl V4l2OutputBackend for MockV4l2OutputDevice {
        fn open_device(&mut self, path: &Path) -> Result<(), i32> {
            self.opened.push(path.to_path_buf());
            self.open_error.map_or(Ok(()), Err)
        }

        fn set_format(
            &mut self,
            fourcc: u32,
            width: u32,
            height: u32,
            _fps_num: u32,
            _fps_den: u32,
        ) -> Result<FrameLayout, i32> {
            if self.panic_on_format {
                panic!("simulated backend panic inside S_FMT");
            }
            // Record every attempt, including rejected ones (fallback audit).
            self.set_formats.push((fourcc, width, height));
            let errno = if fourcc == V4L2_PIX_FMT_NV12 {
                self.nv12_error.or(self.format_error)
            } else {
                self.format_error
            };
            if let Some(errno) = errno {
                return Err(errno);
            }
            let format = match fourcc {
                V4L2_PIX_FMT_YUYV => FrameFormat::Yuyv,
                V4L2_PIX_FMT_NV12 => FrameFormat::Nv12,
                other => panic!("unexpected fourcc {other:#010x}"),
            };
            let stride = if self.bytesperline == 0 {
                width * 2
            } else {
                self.bytesperline
            };
            Ok(FrameLayout {
                width,
                height,
                stride_bytes: stride,
                format,
            })
        }

        fn request_buffers(&mut self, count: u32) -> Result<u32, i32> {
            self.reqbufs_error.map_or(Ok(count), Err)
        }

        fn stream_on(&mut self) -> Result<(), i32> {
            self.streamon_count += 1;
            self.streamon_error.map_or(Ok(()), Err)
        }

        fn try_dequeue(&mut self) -> Result<Option<u32>, i32> {
            if self.dequeue_forever {
                self.dequeue_forever_calls += 1;
                assert!(
                    self.dequeue_forever_calls <= MAX_OUTPUT_BUFFERS as u32,
                    "drain exceeded {MAX_OUTPUT_BUFFERS} dequeues — unbounded drain livelock"
                );
                return Ok(Some(0));
            }
            if let Some(errno) = self.dequeue_error {
                return Err(errno);
            }
            Ok(if self.completed.is_empty() {
                None
            } else {
                Some(self.completed.remove(0))
            })
        }

        fn copy_into(&mut self, index: u32, data: &[u8]) -> Result<(), i32> {
            if let Some(errno) = self.copy_error {
                return Err(errno);
            }
            self.copied.push((index, data.to_vec()));
            Ok(())
        }

        fn queue(&mut self, index: u32, pts_ns: u64) -> Result<(), i32> {
            if self.panic_on_queue {
                panic!("simulated backend panic inside QBUF");
            }
            if let Some(errno) = self.queue_error {
                return Err(errno);
            }
            self.queued.push((index, pts_ns));
            Ok(())
        }
    }

    fn output_with(
        mock: MockV4l2OutputDevice,
        device_path: Option<PathBuf>,
    ) -> V4l2LoopbackOutput<MockV4l2OutputDevice> {
        V4l2LoopbackOutput::with_backend(mock, device_path)
    }

    fn started(mock: MockV4l2OutputDevice) -> V4l2LoopbackOutput<MockV4l2OutputDevice> {
        let mut out = output_with(mock, Some(PathBuf::from(LOOPBACK)));
        out.start(YUYV_640X480).expect("start should succeed");
        out
    }

    fn frame_bytes(len: usize, fill: u8) -> Vec<u8> {
        vec![fill; len]
    }

    /// Builds an [`OutputFrame`] borrowing `bytes` (test-owned backing store).
    fn frame<'a>(layout: FrameLayout, pts_ns: u64, bytes: &'a [u8]) -> OutputFrame<'a> {
        OutputFrame {
            seq: FrameSeq(pts_ns),
            pts_ns,
            layout,
            bytes,
        }
    }

    use greencam_core::DeniedBy;

    #[test]
    fn absent_device_returns_verbatim_needs_system_install() {
        // Explicit path, open fails with ENOENT: the module is not loaded and
        // /dev/video10 does not exist.
        let mut out = output_with(
            MockV4l2OutputDevice {
                open_error: Some(libc::ENOENT),
                ..Default::default()
            },
            Some(PathBuf::from(LOOPBACK)),
        );
        let err = out.start(YUYV_640X480).unwrap_err();
        assert_eq!(
            err,
            HostError::NeedsSystemInstall {
                remediation: Cow::Borrowed(MODPROBE),
            }
        );
        assert_eq!(
            out.state(),
            SinkState::NeedsSystemInstall {
                remediation: Cow::Borrowed(MODPROBE),
            }
        );
        // Later submits keep reporting the exact same verbatim remediation.
        let bytes = frame_bytes(YUYV_640X480.byte_len(), 0);
        assert_eq!(
            out.submit(frame(YUYV_640X480, 0, &bytes)).unwrap_err(),
            HostError::NeedsSystemInstall {
                remediation: Cow::Borrowed(MODPROBE),
            }
        );
    }

    #[test]
    fn enodev_at_start_maps_to_needs_system_install() {
        // Device vanishes between enumeration and S_FMT: still the verbatim
        // `01` §6 remediation, never a bare DeviceLost (`01` §6).
        let mut out = output_with(
            MockV4l2OutputDevice {
                format_error: Some(libc::ENODEV),
                ..Default::default()
            },
            Some(PathBuf::from(LOOPBACK)),
        );
        assert_eq!(
            out.start(YUYV_640X480).unwrap_err(),
            HostError::NeedsSystemInstall {
                remediation: Cow::Borrowed(MODPROBE),
            }
        );
    }

    #[test]
    fn no_output_device_at_all_fails_before_touching_the_backend() {
        // `new(None)` with nothing enumerated leaves the path unset; `start`
        // must produce the verbatim remediation without any ioctl.
        let mut out = output_with(MockV4l2OutputDevice::default(), None);
        assert_eq!(
            out.start(YUYV_640X480).unwrap_err(),
            HostError::NeedsSystemInstall {
                remediation: Cow::Borrowed(MODPROBE),
            }
        );
        assert!(out.backend.opened.is_empty());
        assert!(out.backend.set_formats.is_empty());
    }

    #[test]
    fn s_fmt_bytesperline_propagates_to_negotiated_layout() {
        // Odd driver stride: AM-33 — the driver's `bytesperline`, never ours.
        let mut out = output_with(
            MockV4l2OutputDevice {
                bytesperline: 1288,
                ..Default::default()
            },
            Some(PathBuf::from(LOOPBACK)),
        );
        out.start(YUYV_640X480).expect("start");
        let negotiated = out.negotiated_layout().expect("negotiated layout");
        assert_eq!(
            negotiated,
            FrameLayout {
                width: 640,
                height: 480,
                stride_bytes: 1288,
                format: FrameFormat::Yuyv,
            }
        );
        assert_eq!(out.state(), SinkState::Ready);
        // `submit` validates against the driver stride, not the requested layout.
        let bytes = frame_bytes(negotiated.byte_len(), 0);
        out.submit(frame(negotiated, 1, &bytes))
            .expect("submit with driver stride");
        assert_eq!(out.backend.set_formats, vec![(V4L2_PIX_FMT_YUYV, 640, 480)]);
    }

    #[test]
    fn nv12_rejection_falls_back_to_yuyv() {
        // Kernel build without the NV12 `#ifdef` (AM-24): NV12 S_FMT rejected,
        // clean fallback to the unconditional YUYV negotiation.
        let mut out = output_with(
            MockV4l2OutputDevice {
                nv12_error: Some(libc::EINVAL),
                ..Default::default()
            },
            Some(PathBuf::from(LOOPBACK)),
        );
        out.start(NV12_640X480)
            .expect("NV12 rejection must fall back cleanly");
        assert_eq!(
            out.negotiated_layout().map(|l| l.format),
            Some(FrameFormat::Yuyv)
        );
        assert_eq!(
            out.backend.set_formats,
            vec![(V4L2_PIX_FMT_NV12, 640, 480), (V4L2_PIX_FMT_YUYV, 640, 480),]
        );
    }

    #[test]
    fn yuyv_negotiates_unconditionally() {
        let mut out = output_with(
            MockV4l2OutputDevice::default(),
            Some(PathBuf::from(LOOPBACK)),
        );
        out.start(YUYV_640X480)
            .expect("YUYV must succeed unconditionally");
        assert_eq!(
            out.negotiated_layout().map(|l| l.format),
            Some(FrameFormat::Yuyv)
        );
        assert_eq!(out.backend.set_formats, vec![(V4L2_PIX_FMT_YUYV, 640, 480)]);
    }

    #[test]
    fn nv12_is_used_when_requested_and_accepted() {
        let mut out = output_with(
            MockV4l2OutputDevice::default(),
            Some(PathBuf::from(LOOPBACK)),
        );
        out.start(NV12_640X480).expect("NV12 accepted");
        assert_eq!(
            out.negotiated_layout().map(|l| l.format),
            Some(FrameFormat::Nv12)
        );
        assert_eq!(out.backend.set_formats, vec![(V4L2_PIX_FMT_NV12, 640, 480)]);
    }

    #[test]
    fn submit_drops_cleanly_when_all_buffers_are_queued() {
        let mut out = started(MockV4l2OutputDevice::default());
        let bytes = frame_bytes(YUYV_640X480.byte_len(), 0xAB);
        // Fill the whole granted ring (default mock grants the requested depth).
        for pts in 0..4 {
            out.submit(frame(YUYV_640X480, pts, &bytes))
                .expect("frame queued");
        }
        assert_eq!(out.backend.queued.len(), 4);
        assert_eq!(out.backend.streamon_count, 1);
        // Fifth frame: every slot is held by the driver (consumer stalled) →
        // clean drop: Ok(()), no block, no allocation, queue untouched.
        out.submit(frame(YUYV_640X480, 4, &bytes))
            .expect("queue-full drop must be Ok");
        assert_eq!(out.backend.queued.len(), 4);
        assert_eq!(out.dropped_frames(), 1);
        // The consumer finishes buffer 0 → the next frame reuses that slot.
        out.backend.completed.push(0);
        out.submit(frame(YUYV_640X480, 5, &bytes))
            .expect("frame queued after drain");
        assert_eq!(out.backend.queued.last(), Some(&(0, 5)));
        assert_eq!(out.frames_submitted(), 5);
    }

    #[test]
    fn drain_stays_bounded_when_dequeue_never_yields_eagain() {
        // Hardware-observed kernel state (v4l2loopback, `exclusive_caps=1`,
        // no actively reading consumer — 2026-12-18): producer-side DQBUF
        // cycles the owned buffers back without ever answering EAGAIN. The
        // drain must stay bounded by the owned-buffer count; an unbounded
        // drain livelocked at 100% CPU and queued no frames (OBS showed
        // all-green zeros). The mock panics past MAX_OUTPUT_BUFFERS dequeues
        // and `catch_unwind` turns that into Err, so the bug fails fast as
        // Err instead of hanging the suite.
        let mut out = started(MockV4l2OutputDevice {
            dequeue_forever: true,
            ..Default::default()
        });
        let bytes = frame_bytes(YUYV_640X480.byte_len(), 0x77);
        out.submit(frame(YUYV_640X480, 0, &bytes))
            .expect("first frame streams");
        out.submit(frame(YUYV_640X480, 1, &bytes))
            .expect("bounded drain must still submit");
        assert!(out.backend.dequeue_forever_calls <= MAX_OUTPUT_BUFFERS as u32);
    }

    #[test]
    fn qbuf_carries_pts_ns_timestamps() {
        let mut out = started(MockV4l2OutputDevice::default());
        let bytes = frame_bytes(YUYV_640X480.byte_len(), 0x5A);
        out.submit(frame(YUYV_640X480, 33_333_333, &bytes))
            .expect("queued");
        out.submit(frame(YUYV_640X480, 66_666_666, &bytes))
            .expect("queued");
        assert_eq!(out.backend.queued, vec![(0, 33_333_333), (1, 66_666_666)]);
    }

    #[test]
    fn streamon_runs_once_on_the_first_queued_frame() {
        let mut out = started(MockV4l2OutputDevice::default());
        let bytes = frame_bytes(YUYV_640X480.byte_len(), 0);
        // `start` alone never streams: VIDEO_OUTPUT buffers are userspace-owned
        // until the first frame is queued (plan §2 decision 2).
        assert_eq!(out.backend.streamon_count, 0);
        out.submit(frame(YUYV_640X480, 1, &bytes)).expect("queued");
        assert_eq!(out.backend.streamon_count, 1);
        out.submit(frame(YUYV_640X480, 2, &bytes)).expect("queued");
        assert_eq!(out.backend.streamon_count, 1);
    }

    #[test]
    fn eacces_maps_to_permission_denied_with_verbatim_remediation() {
        let mut out = output_with(
            MockV4l2OutputDevice {
                format_error: Some(libc::EACCES),
                ..Default::default()
            },
            Some(PathBuf::from(LOOPBACK)),
        );
        let err = out.start(YUYV_640X480).unwrap_err();
        assert_eq!(
            err,
            HostError::PermissionDenied {
                denied_by: DeniedBy::Policy,
                remediation: Cow::Borrowed(USERMOD),
            }
        );
        assert_eq!(
            out.state(),
            SinkState::PermissionDenied {
                denied_by: DeniedBy::Policy,
                remediation: Cow::Borrowed(USERMOD),
            }
        );
    }

    #[test]
    fn ebusy_maps_to_device_busy() {
        let mut out = output_with(
            MockV4l2OutputDevice {
                reqbufs_error: Some(libc::EBUSY),
                ..Default::default()
            },
            Some(PathBuf::from(LOOPBACK)),
        );
        assert_eq!(out.start(YUYV_640X480).unwrap_err(), HostError::DeviceBusy);
        assert_eq!(out.state(), SinkState::DeviceBusy);
    }

    #[test]
    fn submit_errnos_map_to_exact_host_errors() {
        let bytes = frame_bytes(YUYV_640X480.byte_len(), 0);
        // EACCES on QBUF → PermissionDenied(Policy) with the verbatim `01` §6 string.
        let mut out = started(MockV4l2OutputDevice::default());
        out.backend.queue_error = Some(libc::EACCES);
        assert_eq!(
            out.submit(frame(YUYV_640X480, 1, &bytes)).unwrap_err(),
            HostError::PermissionDenied {
                denied_by: DeniedBy::Policy,
                remediation: Cow::Borrowed(USERMOD),
            }
        );
        // EIO on copy → DeviceLost.
        let mut out = started(MockV4l2OutputDevice::default());
        out.backend.copy_error = Some(libc::EIO);
        assert_eq!(
            out.submit(frame(YUYV_640X480, 1, &bytes)).unwrap_err(),
            HostError::DeviceLost
        );
        // ENODEV mid-stream (device disappears) → DeviceLost, state follows.
        let mut out = started(MockV4l2OutputDevice::default());
        out.submit(frame(YUYV_640X480, 1, &bytes)).expect("queued");
        out.backend.dequeue_error = Some(libc::ENODEV);
        assert_eq!(
            out.submit(frame(YUYV_640X480, 2, &bytes)).unwrap_err(),
            HostError::DeviceLost
        );
        assert_eq!(out.state(), SinkState::DeviceLost);
    }

    #[test]
    fn submit_before_start_reports_producer_not_connected() {
        let mut out = output_with(
            MockV4l2OutputDevice::default(),
            Some(PathBuf::from(LOOPBACK)),
        );
        let bytes = frame_bytes(YUYV_640X480.byte_len(), 0);
        assert_eq!(
            out.submit(frame(YUYV_640X480, 1, &bytes)).unwrap_err(),
            HostError::ProducerNotConnected
        );
        assert_eq!(out.state(), SinkState::ProducerNotConnected);
    }

    #[test]
    fn submit_validates_layout_and_length() {
        let mut out = started(MockV4l2OutputDevice::default());
        // Wrong layout → DeviceLost; state stays Ready (wiring bug, not a
        // device failure).
        let nv12_bytes = frame_bytes(NV12_640X480.byte_len(), 0);
        assert_eq!(
            out.submit(frame(NV12_640X480, 1, &nv12_bytes)).unwrap_err(),
            HostError::DeviceLost
        );
        assert_eq!(out.state(), SinkState::Ready);
        // Short frame → ProducerNotConnected (seam precedent: `MockOutput`).
        let short = frame_bytes(16, 0);
        assert_eq!(
            out.submit(frame(YUYV_640X480, 1, &short)).unwrap_err(),
            HostError::ProducerNotConnected
        );
    }

    #[test]
    fn unsupported_output_layout_is_rejected() {
        // v4l2loopback cannot consume the RGBA swaps: config mismatch.
        let rgba = FrameLayout {
            width: 640,
            height: 480,
            stride_bytes: 2560,
            format: FrameFormat::Rgba8Unorm,
        };
        let mut out = output_with(
            MockV4l2OutputDevice::default(),
            Some(PathBuf::from(LOOPBACK)),
        );
        assert!(matches!(
            out.start(rgba).unwrap_err(),
            HostError::BackendMismatch { .. }
        ));
    }

    #[test]
    fn backend_panics_never_cross_the_sink_seam() {
        // `§9.1` rule 4: catch_unwind on start and submit.
        let mut out = output_with(
            MockV4l2OutputDevice {
                panic_on_format: true,
                ..Default::default()
            },
            Some(PathBuf::from(LOOPBACK)),
        );
        assert_eq!(out.start(YUYV_640X480).unwrap_err(), HostError::DeviceLost);

        let mut out = started(MockV4l2OutputDevice {
            panic_on_queue: true,
            ..Default::default()
        });
        let bytes = frame_bytes(YUYV_640X480.byte_len(), 0);
        assert_eq!(
            out.submit(frame(YUYV_640X480, 1, &bytes)).unwrap_err(),
            HostError::DeviceLost
        );
    }

    #[test]
    fn read_max_buffers_sysfs_parses_module_parameter() {
        let dir = std::env::temp_dir().join("greencam-m3-t4-sysfs-test");
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("max_buffers");
        std::fs::write(&path, "4\n").expect("write");
        assert_eq!(read_max_buffers_sysfs_from(&path), Some(4));
        std::fs::write(&path, "not-a-number\n").expect("write");
        assert_eq!(read_max_buffers_sysfs_from(&path), None);
        assert_eq!(read_max_buffers_sysfs_from(&dir.join("absent")), None);
        std::fs::remove_dir_all(&dir).ok();
        // Smoke: the fixed-path wrapper never panics, module present or not.
        let _ = read_max_buffers_sysfs();
    }
}
