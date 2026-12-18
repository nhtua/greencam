//! Minimal V4L2 FFI structs, ioctl wrappers, and RAII mmap buffer.
//!
//! This is the sole module in `greencam-io` permitted to contain `unsafe` code.

#![allow(unsafe_code)]
#![allow(non_camel_case_types)]

use core::ffi::{c_int, c_ulong, c_void};
use core::mem::{offset_of, size_of};
use core::num::NonZeroUsize;
use core::ptr::NonNull;
use std::os::fd::{AsRawFd, BorrowedFd};

use nix::errno::Errno;
use nix::sys::mman::{mmap, munmap, MapFlags, ProtFlags};

/// Builds a little-endian V4L2 FourCC pixel format code.
pub const fn v4l2_fourcc(a: u8, b: u8, c: u8, d: u8) -> u32 {
    (a as u32) | ((b as u32) << 8) | ((c as u32) << 16) | ((d as u32) << 24)
}

pub const V4L2_PIX_FMT_YUYV: u32 = v4l2_fourcc(b'Y', b'U', b'Y', b'V');
pub const V4L2_PIX_FMT_NV12: u32 = v4l2_fourcc(b'N', b'V', b'1', b'2');
pub const V4L2_PIX_FMT_MJPEG: u32 = v4l2_fourcc(b'M', b'J', b'P', b'G');

pub const V4L2_CAP_VIDEO_CAPTURE: u32 = 0x0000_0001;
pub const V4L2_CAP_VIDEO_OUTPUT: u32 = 0x0000_0002;
pub const V4L2_CAP_META_CAPTURE: u32 = 0x0080_0000;
pub const V4L2_CAP_STREAMING: u32 = 0x0400_0000;
pub const V4L2_CAP_DEVICE_CAPS: u32 = 0x8000_0000;

pub const V4L2_BUF_TYPE_VIDEO_CAPTURE: u32 = 1;
pub const V4L2_BUF_TYPE_VIDEO_OUTPUT: u32 = 2;
pub const V4L2_MEMORY_MMAP: u32 = 1;
pub const V4L2_FIELD_ANY: u32 = 0;
pub const V4L2_FIELD_NONE: u32 = 1;

pub const V4L2_FRMSIZE_TYPE_DISCRETE: u32 = 1;
pub const V4L2_FRMSIZE_TYPE_CONTINUOUS: u32 = 2;
pub const V4L2_FRMSIZE_TYPE_STEPWISE: u32 = 3;

pub const V4L2_FRMIVAL_TYPE_DISCRETE: u32 = 1;
pub const V4L2_FRMIVAL_TYPE_CONTINUOUS: u32 = 2;
pub const V4L2_FRMIVAL_TYPE_STEPWISE: u32 = 3;

pub const V4L2_FMT_FLAG_COMPRESSED: u32 = 0x0001;
pub const V4L2_FMT_FLAG_EMULATED: u32 = 0x0002;

pub const V4L2_BUF_FLAG_ERROR: u32 = 0x0000_0040;
pub const V4L2_BUF_FLAG_TIMESTAMP_MASK: u32 = 0x0000_e000;
pub const V4L2_BUF_FLAG_TIMESTAMP_MONOTONIC: u32 = 0x0000_2000;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct v4l2_capability {
    pub driver: [u8; 16],
    pub card: [u8; 32],
    pub bus_info: [u8; 32],
    pub version: u32,
    pub capabilities: u32,
    pub device_caps: u32,
    pub reserved: [u32; 3],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct v4l2_fmtdesc {
    pub index: u32,
    pub type_: u32,
    pub flags: u32,
    pub description: [u8; 32],
    pub pixelformat: u32,
    pub mbus_code: u32,
    pub reserved: [u32; 3],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct v4l2_frmsize_discrete {
    pub width: u32,
    pub height: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct v4l2_frmsize_stepwise {
    pub min_width: u32,
    pub max_width: u32,
    pub step_width: u32,
    pub min_height: u32,
    pub max_height: u32,
    pub step_height: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub union v4l2_frmsizeenum_union {
    pub discrete: v4l2_frmsize_discrete,
    pub stepwise: v4l2_frmsize_stepwise,
}

impl Default for v4l2_frmsizeenum_union {
    fn default() -> Self {
        Self {
            stepwise: v4l2_frmsize_stepwise::default(),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct v4l2_frmsizeenum {
    pub index: u32,
    pub pixel_format: u32,
    pub type_: u32,
    pub size: v4l2_frmsizeenum_union,
    pub reserved: [u32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct v4l2_fract {
    pub numerator: u32,
    pub denominator: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct v4l2_frmival_stepwise {
    pub min: v4l2_fract,
    pub max: v4l2_fract,
    pub step: v4l2_fract,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub union v4l2_frmivalenum_union {
    pub discrete: v4l2_fract,
    pub stepwise: v4l2_frmival_stepwise,
}

impl Default for v4l2_frmivalenum_union {
    fn default() -> Self {
        Self {
            stepwise: v4l2_frmival_stepwise::default(),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct v4l2_frmivalenum {
    pub index: u32,
    pub pixel_format: u32,
    pub width: u32,
    pub height: u32,
    pub type_: u32,
    pub ival: v4l2_frmivalenum_union,
    pub reserved: [u32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct v4l2_pix_format {
    pub width: u32,
    pub height: u32,
    pub pixelformat: u32,
    pub field: u32,
    pub bytesperline: u32,
    pub sizeimage: u32,
    pub colorspace: u32,
    pub priv_: u32,
    pub flags: u32,
    pub ycbcr_enc: u32,
    pub quantization: u32,
    pub xfer_func: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub union v4l2_format_union {
    pub pix: v4l2_pix_format,
    pub raw_data: [u8; 200],
    /// Matches pointer alignment of `struct v4l2_window` in `<linux/videodev2.h>`.
    pub _align: [usize; 0],
}

impl Default for v4l2_format_union {
    fn default() -> Self {
        Self { raw_data: [0; 200] }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct v4l2_format {
    pub type_: u32,
    pub fmt: v4l2_format_union,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct v4l2_captureparm {
    pub capability: u32,
    pub capturemode: u32,
    pub timeperframe: v4l2_fract,
    pub extendedmode: u32,
    pub readbuffers: u32,
    pub reserved: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct v4l2_outputparm {
    pub capability: u32,
    pub outputmode: u32,
    pub timeperframe: v4l2_fract,
    pub extendedmode: u32,
    pub writebuffers: u32,
    pub reserved: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub union v4l2_streamparm_union {
    pub capture: v4l2_captureparm,
    pub output: v4l2_outputparm,
    pub raw_data: [u8; 200],
}

impl Default for v4l2_streamparm_union {
    fn default() -> Self {
        Self { raw_data: [0; 200] }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct v4l2_streamparm {
    pub type_: u32,
    pub parm: v4l2_streamparm_union,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct v4l2_requestbuffers {
    pub count: u32,
    pub type_: u32,
    pub memory: u32,
    pub capabilities: u32,
    pub flags: u8,
    pub reserved: [u8; 3],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct v4l2_timecode {
    pub type_: u32,
    pub flags: u32,
    pub frames: u8,
    pub seconds: u8,
    pub minutes: u8,
    pub hours: u8,
    pub userbits: [u8; 4],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub union v4l2_buffer_m {
    pub offset: u32,
    pub userptr: c_ulong,
    pub planes: *mut c_void,
    pub fd: i32,
}

impl Default for v4l2_buffer_m {
    fn default() -> Self {
        Self {
            planes: core::ptr::null_mut(),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub union v4l2_buffer_tail {
    pub request_fd: i32,
    pub reserved: u32,
}

impl Default for v4l2_buffer_tail {
    fn default() -> Self {
        Self { reserved: 0 }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct v4l2_buffer {
    pub index: u32,
    pub type_: u32,
    pub bytesused: u32,
    pub flags: u32,
    pub field: u32,
    pub timestamp: libc::timeval,
    pub timecode: v4l2_timecode,
    pub sequence: u32,
    pub memory: u32,
    pub m: v4l2_buffer_m,
    pub length: u32,
    pub reserved2: u32,
    pub tail: v4l2_buffer_tail,
}

impl Default for v4l2_buffer {
    fn default() -> Self {
        Self {
            index: 0,
            type_: 0,
            bytesused: 0,
            flags: 0,
            field: 0,
            timestamp: libc::timeval {
                tv_sec: 0,
                tv_usec: 0,
            },
            timecode: v4l2_timecode::default(),
            sequence: 0,
            memory: 0,
            m: v4l2_buffer_m::default(),
            length: 0,
            reserved2: 0,
            tail: v4l2_buffer_tail::default(),
        }
    }
}

impl v4l2_frmsizeenum {
    /// Returns the discrete frame size when `type_ == V4L2_FRMSIZE_TYPE_DISCRETE`.
    pub fn discrete(&self) -> Option<v4l2_frmsize_discrete> {
        if self.type_ == V4L2_FRMSIZE_TYPE_DISCRETE {
            // SAFETY: Checked `self.type_ == V4L2_FRMSIZE_TYPE_DISCRETE`, selecting `size.discrete` per V4L2 ABI.
            Some(unsafe { self.size.discrete })
        } else {
            None
        }
    }

    /// Returns the stepwise/continuous frame-size bounds when `type_` is `CONTINUOUS` or `STEPWISE`.
    pub fn stepwise(&self) -> Option<v4l2_frmsize_stepwise> {
        if matches!(
            self.type_,
            V4L2_FRMSIZE_TYPE_CONTINUOUS | V4L2_FRMSIZE_TYPE_STEPWISE
        ) {
            // SAFETY: Checked `self.type_` is CONTINUOUS or STEPWISE, selecting `size.stepwise` per V4L2 ABI.
            Some(unsafe { self.size.stepwise })
        } else {
            None
        }
    }
}

impl v4l2_frmivalenum {
    /// Returns the discrete frame interval when `type_ == V4L2_FRMIVAL_TYPE_DISCRETE`.
    pub fn discrete(&self) -> Option<v4l2_fract> {
        if self.type_ == V4L2_FRMIVAL_TYPE_DISCRETE {
            // SAFETY: Checked `self.type_ == V4L2_FRMIVAL_TYPE_DISCRETE`, selecting `ival.discrete` per V4L2 ABI.
            Some(unsafe { self.ival.discrete })
        } else {
            None
        }
    }

    /// Returns the stepwise/continuous frame-interval bounds when `type_` is `CONTINUOUS` or `STEPWISE`.
    pub fn stepwise(&self) -> Option<v4l2_frmival_stepwise> {
        if matches!(
            self.type_,
            V4L2_FRMIVAL_TYPE_CONTINUOUS | V4L2_FRMIVAL_TYPE_STEPWISE
        ) {
            // SAFETY: Checked `self.type_` is CONTINUOUS or STEPWISE, selecting `ival.stepwise` per V4L2 ABI.
            Some(unsafe { self.ival.stepwise })
        } else {
            None
        }
    }
}

impl v4l2_format {
    /// Returns the single-planar `v4l2_pix_format` when `type_` is a video capture or output node.
    pub fn pix(&self) -> Option<v4l2_pix_format> {
        if matches!(
            self.type_,
            V4L2_BUF_TYPE_VIDEO_CAPTURE | V4L2_BUF_TYPE_VIDEO_OUTPUT
        ) {
            // SAFETY: Checked `self.type_` is CAPTURE or OUTPUT, selecting `fmt.pix` per V4L2 ABI.
            Some(unsafe { self.fmt.pix })
        } else {
            None
        }
    }

    /// Returns a mutable borrow of the single-planar `v4l2_pix_format` for video output nodes.
    pub fn pix_mut(&mut self) -> Option<&mut v4l2_pix_format> {
        if matches!(
            self.type_,
            V4L2_BUF_TYPE_VIDEO_CAPTURE | V4L2_BUF_TYPE_VIDEO_OUTPUT
        ) {
            // SAFETY: Checked `self.type_` is CAPTURE or OUTPUT, so `&mut self.fmt.pix` is valid
            // for the `'a` lifetime of `&mut self` per V4L2 ABI and no other alias exists.
            Some(unsafe { &mut self.fmt.pix })
        } else {
            None
        }
    }
}

impl v4l2_streamparm {
    /// Returns capture stream parameters when `type_ == V4L2_BUF_TYPE_VIDEO_CAPTURE`.
    pub fn capture(&self) -> Option<v4l2_captureparm> {
        if self.type_ == V4L2_BUF_TYPE_VIDEO_CAPTURE {
            // SAFETY: Checked `self.type_ == V4L2_BUF_TYPE_VIDEO_CAPTURE`, selecting `parm.capture` per V4L2 ABI.
            Some(unsafe { self.parm.capture })
        } else {
            None
        }
    }
}

impl v4l2_buffer {
    /// Returns the MMAP offset when `memory == V4L2_MEMORY_MMAP`.
    pub fn mmap_offset(&self) -> Option<u32> {
        if self.memory == V4L2_MEMORY_MMAP {
            // SAFETY: Checked `self.memory == V4L2_MEMORY_MMAP`, selecting `m.offset` per V4L2 ABI.
            Some(unsafe { self.m.offset })
        } else {
            None
        }
    }
}

const _: () = {
    assert!(size_of::<v4l2_capability>() == 104);
    assert!(offset_of!(v4l2_capability, capabilities) == 84);
    assert!(offset_of!(v4l2_capability, device_caps) == 88);

    assert!(size_of::<v4l2_fmtdesc>() == 64);
    assert!(offset_of!(v4l2_fmtdesc, pixelformat) == 44);

    assert!(size_of::<v4l2_frmsizeenum>() == 44);
    assert!(offset_of!(v4l2_frmsizeenum, size) == 12);

    assert!(size_of::<v4l2_frmivalenum>() == 52);
    assert!(offset_of!(v4l2_frmivalenum, ival) == 20);

    assert!(size_of::<v4l2_pix_format>() == 48);
    assert!(offset_of!(v4l2_pix_format, bytesperline) == 16);
    assert!(offset_of!(v4l2_pix_format, sizeimage) == 20);
    assert!(offset_of!(v4l2_pix_format, colorspace) == 24);

    #[cfg(target_pointer_width = "64")]
    {
        assert!(size_of::<v4l2_format>() == 208);
        assert!(offset_of!(v4l2_format, fmt) == 8);
    }
    #[cfg(target_pointer_width = "32")]
    {
        assert!(size_of::<v4l2_format>() == 204);
        assert!(offset_of!(v4l2_format, fmt) == 4);
    }

    assert!(size_of::<v4l2_captureparm>() == 40);
    assert!(size_of::<v4l2_outputparm>() == 40);
    assert!(size_of::<v4l2_streamparm>() == 204);
    assert!(offset_of!(v4l2_streamparm, parm) == 4);
    assert!(offset_of!(v4l2_outputparm, outputmode) == 4);
    assert!(offset_of!(v4l2_outputparm, timeperframe) == 8);
    assert!(offset_of!(v4l2_outputparm, writebuffers) == 20);

    assert!(size_of::<v4l2_requestbuffers>() == 20);
    assert!(size_of::<v4l2_timecode>() == 16);

    #[cfg(target_pointer_width = "64")]
    {
        assert!(size_of::<v4l2_buffer>() == 88);
        assert!(offset_of!(v4l2_buffer, timestamp) == 24);
        assert!(offset_of!(v4l2_buffer, timecode) == 40);
        assert!(offset_of!(v4l2_buffer, sequence) == 56);
        assert!(offset_of!(v4l2_buffer, memory) == 60);
        assert!(offset_of!(v4l2_buffer, m) == 64);
        assert!(offset_of!(v4l2_buffer, length) == 72);
    }
};

mod ioctl_raw {
    use super::*;

    nix::ioctl_read!(vidioc_querycap, b'V', 0, v4l2_capability);
    nix::ioctl_readwrite!(vidioc_enum_fmt, b'V', 2, v4l2_fmtdesc);
    nix::ioctl_readwrite!(vidioc_s_fmt, b'V', 5, v4l2_format);
    nix::ioctl_readwrite!(vidioc_reqbufs, b'V', 8, v4l2_requestbuffers);
    nix::ioctl_readwrite!(vidioc_querybuf, b'V', 9, v4l2_buffer);
    nix::ioctl_readwrite!(vidioc_qbuf, b'V', 15, v4l2_buffer);
    nix::ioctl_readwrite!(vidioc_dqbuf, b'V', 17, v4l2_buffer);
    nix::ioctl_write_ptr!(vidioc_streamon, b'V', 18, c_int);
    nix::ioctl_write_ptr!(vidioc_streamoff, b'V', 19, c_int);
    nix::ioctl_readwrite!(vidioc_s_parm, b'V', 22, v4l2_streamparm);
    nix::ioctl_readwrite!(vidioc_enum_framesizes, b'V', 74, v4l2_frmsizeenum);
    nix::ioctl_readwrite!(vidioc_enum_frameintervals, b'V', 75, v4l2_frmivalenum);
}

/// Queries device capabilities via `VIDIOC_QUERYCAP`.
pub fn querycap(fd: BorrowedFd<'_>) -> Result<v4l2_capability, Errno> {
    let mut cap = v4l2_capability::default();
    // SAFETY: `fd` is a valid borrowed file descriptor and `cap` points to a zeroed `v4l2_capability` matching kernel ABI.
    unsafe { ioctl_raw::vidioc_querycap(fd.as_raw_fd(), &mut cap) }?;
    Ok(cap)
}

/// Enumerates pixel formats via `VIDIOC_ENUM_FMT`.
pub fn enum_fmt(fd: BorrowedFd<'_>, fmtdesc: &mut v4l2_fmtdesc) -> Result<(), Errno> {
    // SAFETY: `fd` is a valid borrowed file descriptor and `fmtdesc` is a valid mutable `v4l2_fmtdesc`.
    unsafe { ioctl_raw::vidioc_enum_fmt(fd.as_raw_fd(), fmtdesc) }?;
    Ok(())
}

/// Enumerates frame sizes via `VIDIOC_ENUM_FRAMESIZES`.
pub fn enum_framesizes(fd: BorrowedFd<'_>, frmsize: &mut v4l2_frmsizeenum) -> Result<(), Errno> {
    // SAFETY: `fd` is a valid borrowed file descriptor and `frmsize` is a valid mutable `v4l2_frmsizeenum`.
    unsafe { ioctl_raw::vidioc_enum_framesizes(fd.as_raw_fd(), frmsize) }?;
    Ok(())
}

/// Enumerates frame intervals via `VIDIOC_ENUM_FRAMEINTERVALS`.
pub fn enum_frameintervals(
    fd: BorrowedFd<'_>,
    frmival: &mut v4l2_frmivalenum,
) -> Result<(), Errno> {
    // SAFETY: `fd` is a valid borrowed file descriptor and `frmival` is a valid mutable `v4l2_frmivalenum`.
    unsafe { ioctl_raw::vidioc_enum_frameintervals(fd.as_raw_fd(), frmival) }?;
    Ok(())
}

/// Negotiates stream pixel format via `VIDIOC_S_FMT`.
pub fn s_fmt(fd: BorrowedFd<'_>, fmt: &mut v4l2_format) -> Result<(), Errno> {
    // SAFETY: `fd` is a valid borrowed file descriptor and `fmt` is a valid mutable `v4l2_format`.
    unsafe { ioctl_raw::vidioc_s_fmt(fd.as_raw_fd(), fmt) }?;
    Ok(())
}

/// Sets stream capture parameters via `VIDIOC_S_PARM`.
pub fn s_parm(fd: BorrowedFd<'_>, parm: &mut v4l2_streamparm) -> Result<(), Errno> {
    // SAFETY: `fd` is a valid borrowed file descriptor and `parm` is a valid mutable `v4l2_streamparm`.
    unsafe { ioctl_raw::vidioc_s_parm(fd.as_raw_fd(), parm) }?;
    Ok(())
}

/// Requests MMAP buffer allocation via `VIDIOC_REQBUFS`.
pub fn reqbufs(fd: BorrowedFd<'_>, req: &mut v4l2_requestbuffers) -> Result<(), Errno> {
    // SAFETY: `fd` is a valid borrowed file descriptor and `req` is a valid mutable `v4l2_requestbuffers`.
    unsafe { ioctl_raw::vidioc_reqbufs(fd.as_raw_fd(), req) }?;
    Ok(())
}

/// Queries MMAP buffer metadata via `VIDIOC_QUERYBUF`.
pub fn querybuf(fd: BorrowedFd<'_>, buf: &mut v4l2_buffer) -> Result<(), Errno> {
    // SAFETY: `fd` is a valid borrowed file descriptor and `buf` is a valid mutable `v4l2_buffer`.
    unsafe { ioctl_raw::vidioc_querybuf(fd.as_raw_fd(), buf) }?;
    Ok(())
}

/// Enqueues a buffer to the driver via `VIDIOC_QBUF`.
pub fn qbuf(fd: BorrowedFd<'_>, buf: &mut v4l2_buffer) -> Result<(), Errno> {
    // SAFETY: `fd` is a valid borrowed file descriptor and `buf` is a valid mutable `v4l2_buffer`.
    unsafe { ioctl_raw::vidioc_qbuf(fd.as_raw_fd(), buf) }?;
    Ok(())
}

/// Dequeues a filled buffer from the driver via `VIDIOC_DQBUF`.
pub fn dqbuf(fd: BorrowedFd<'_>, buf: &mut v4l2_buffer) -> Result<(), Errno> {
    // SAFETY: `fd` is a valid borrowed file descriptor and `buf` is a valid mutable `v4l2_buffer`.
    unsafe { ioctl_raw::vidioc_dqbuf(fd.as_raw_fd(), buf) }?;
    Ok(())
}

/// Starts V4L2 video streaming via `VIDIOC_STREAMON`.
pub fn streamon(fd: BorrowedFd<'_>, buf_type: u32) -> Result<(), Errno> {
    let ty = buf_type as c_int;
    // SAFETY: `fd` is a valid borrowed file descriptor and `&ty` points to a `c_int` buffer type.
    unsafe { ioctl_raw::vidioc_streamon(fd.as_raw_fd(), &ty) }?;
    Ok(())
}

/// Stops V4L2 video streaming via `VIDIOC_STREAMOFF`.
pub fn streamoff(fd: BorrowedFd<'_>, buf_type: u32) -> Result<(), Errno> {
    let ty = buf_type as c_int;
    // SAFETY: `fd` is a valid borrowed file descriptor and `&ty` points to a `c_int` buffer type.
    unsafe { ioctl_raw::vidioc_streamoff(fd.as_raw_fd(), &ty) }?;
    Ok(())
}

/// RAII wrapper around a `mmap`ed V4L2 kernel buffer that unmaps on drop.
#[derive(Debug)]
pub struct MmapBuffer {
    ptr: NonNull<c_void>,
    len: usize,
}

// SAFETY: `MmapBuffer` owns a process-wide kernel mapping created for this V4L2 buffer and
// exposes only shared immutable reads (`&self`) until `munmap` on `Drop` (`&mut self`).
unsafe impl Send for MmapBuffer {}

impl MmapBuffer {
    /// Maps `len` bytes from `fd` at `offset` using `PROT_READ | PROT_WRITE` and `MAP_SHARED`.
    pub fn new(fd: BorrowedFd<'_>, len: usize, offset: u32) -> Result<Self, Errno> {
        let nonzero_len = NonZeroUsize::new(len).ok_or(Errno::EINVAL)?;
        // SAFETY: `fd` is a valid open V4L2 file descriptor, `nonzero_len` and `offset` come from
        // `VIDIOC_QUERYBUF`, and the resulting pointer is owned and unmapped in `Drop`.
        let ptr = unsafe {
            mmap(
                None,
                nonzero_len,
                ProtFlags::PROT_READ | ProtFlags::PROT_WRITE,
                MapFlags::MAP_SHARED,
                fd,
                offset as libc::off_t,
            )
        }?;
        Ok(Self { ptr, len })
    }

    /// Returns the total mapped length in bytes.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Returns `true` if the mapped region has zero length.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Exposes a read-only byte slice clamped to `[..bytesused.min(self.len())]`.
    pub fn as_slice(&self, bytesused: usize) -> &[u8] {
        let count = bytesused.min(self.len);
        // SAFETY: `self.ptr` points to a valid `MAP_SHARED` mapping of `self.len` bytes alive for `&self`.
        unsafe { core::slice::from_raw_parts(self.ptr.as_ptr().cast::<u8>(), count) }
    }

    /// Exposes a mutable byte slice clamped to `[..len.min(self.len())]`.
    pub fn as_mut_slice(&mut self, len: usize) -> &mut [u8] {
        let count = len.min(self.len);
        // SAFETY: `self.ptr` points to a valid `MAP_SHARED` `PROT_READ | PROT_WRITE` mapping of
        // `self.len` bytes alive for `&mut self`, and the unique borrow guarantees no other alias.
        unsafe { core::slice::from_raw_parts_mut(self.ptr.as_ptr().cast::<u8>(), count) }
    }
}

impl Drop for MmapBuffer {
    fn drop(&mut self) {
        // SAFETY: `self.ptr` and `self.len` were returned by `nix::sys::mman::mmap` and are unmapped once here.
        unsafe {
            let _ = munmap(self.ptr, self.len);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v4l2_struct_sizes_and_offsets_match_linux_abi() {
        assert_eq!(size_of::<v4l2_capability>(), 104);
        assert_eq!(offset_of!(v4l2_capability, capabilities), 84);
        assert_eq!(offset_of!(v4l2_capability, device_caps), 88);

        assert_eq!(size_of::<v4l2_fmtdesc>(), 64);
        assert_eq!(offset_of!(v4l2_fmtdesc, pixelformat), 44);

        assert_eq!(size_of::<v4l2_frmsizeenum>(), 44);
        assert_eq!(offset_of!(v4l2_frmsizeenum, size), 12);

        assert_eq!(size_of::<v4l2_frmivalenum>(), 52);
        assert_eq!(offset_of!(v4l2_frmivalenum, ival), 20);

        assert_eq!(size_of::<v4l2_pix_format>(), 48);
        assert_eq!(offset_of!(v4l2_pix_format, bytesperline), 16);
        assert_eq!(offset_of!(v4l2_pix_format, sizeimage), 20);
        assert_eq!(offset_of!(v4l2_pix_format, colorspace), 24);

        #[cfg(target_pointer_width = "64")]
        {
            assert_eq!(size_of::<v4l2_format>(), 208);
            assert_eq!(offset_of!(v4l2_format, fmt), 8);
            assert_eq!(size_of::<v4l2_buffer>(), 88);
            assert_eq!(offset_of!(v4l2_buffer, timestamp), 24);
            assert_eq!(offset_of!(v4l2_buffer, timecode), 40);
            assert_eq!(offset_of!(v4l2_buffer, sequence), 56);
            assert_eq!(offset_of!(v4l2_buffer, memory), 60);
            assert_eq!(offset_of!(v4l2_buffer, m), 64);
            assert_eq!(offset_of!(v4l2_buffer, length), 72);
        }

        assert_eq!(size_of::<v4l2_captureparm>(), 40);
        assert_eq!(size_of::<v4l2_outputparm>(), 40);
        assert_eq!(offset_of!(v4l2_outputparm, outputmode), 4);
        assert_eq!(offset_of!(v4l2_outputparm, timeperframe), 8);
        assert_eq!(offset_of!(v4l2_outputparm, writebuffers), 20);
        assert_eq!(size_of::<v4l2_streamparm>(), 204);
        assert_eq!(offset_of!(v4l2_streamparm, parm), 4);
        assert_eq!(size_of::<v4l2_requestbuffers>(), 20);
    }

    #[test]
    fn v4l2_format_pix_accepts_capture_and_output_types() {
        let mut fmt = v4l2_format {
            type_: V4L2_BUF_TYPE_VIDEO_OUTPUT,
            ..Default::default()
        };
        fmt.pix_mut().expect("OUTPUT must expose pix_mut").width = 640;
        assert_eq!(fmt.pix().expect("OUTPUT must expose pix").width, 640);

        fmt.type_ = V4L2_BUF_TYPE_VIDEO_CAPTURE;
        assert!(fmt.pix().is_some());
        assert!(fmt.pix_mut().is_some());

        fmt.type_ = 3; // V4L2_BUF_TYPE_VIDEO_OVERLAY: not a single-planar video node.
        assert!(fmt.pix().is_none());
        assert!(fmt.pix_mut().is_none());
    }

    #[test]
    fn fourcc_constants_match_v4l2_headers() {
        assert_eq!(&V4L2_PIX_FMT_YUYV.to_le_bytes(), b"YUYV");
        assert_eq!(&V4L2_PIX_FMT_NV12.to_le_bytes(), b"NV12");
        assert_eq!(&V4L2_PIX_FMT_MJPEG.to_le_bytes(), b"MJPG");
    }

    #[test]
    fn mmap_buffer_rejects_zero_length() {
        use std::os::fd::AsFd;

        let file = std::fs::File::open("/dev/null").expect("/dev/null should open");
        assert_eq!(
            MmapBuffer::new(file.as_fd(), 0, 0).unwrap_err(),
            Errno::EINVAL
        );
    }
}
