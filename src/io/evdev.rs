//! Linux `evdev` physical input reader with `EVIOCGRAB`, `O_RDONLY`/`O_RDWR`
//! open modes, and `EVIOCGABS` calibration queries.
//!
//! CPit NEVER modifies `/dev/input` node permissions. Exclusive input isolation
//! uses `EVIOCGRAB` exclusively, which the kernel automatically releases if the
//! FD closes or the process exits.

#![allow(unsafe_code)]

use std::ffi::{CStr, CString};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use crate::event_codes::{EV_SYN, SYN_DROPPED};
use crate::io::traits::{EvdevSource, OpenMode, PhysicalDeviceInfo};
use crate::types::InputEvent;

const IOC_WRITE: libc::c_ulong = 1;
const IOC_READ: libc::c_ulong = 2;

const fn ioc(dir: libc::c_ulong, ty: u8, nr: u8, size: usize) -> libc::c_ulong {
    (dir << 30)
        | ((size as libc::c_ulong) << 16)
        | ((ty as libc::c_ulong) << 8)
        | (nr as libc::c_ulong)
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Default)]
pub(crate) struct InputId {
    pub bustype: u16,
    pub vendor: u16,
    pub product: u16,
    pub version: u16,
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Default)]
pub(crate) struct InputAbsInfo {
    pub value: i32,
    pub minimum: i32,
    pub maximum: i32,
    pub fuzz: i32,
    pub flat: i32,
    pub resolution: i32,
}

const _: () = assert!(core::mem::size_of::<InputId>() == 8);
const _: () = assert!(core::mem::size_of::<InputAbsInfo>() == 24);

const EVIOCGID: libc::c_ulong = ioc(IOC_READ, b'E', 0x02, core::mem::size_of::<InputId>());
const EVIOCGRAB: libc::c_ulong = ioc(IOC_WRITE, b'E', 0x90, core::mem::size_of::<libc::c_int>());

const fn eviocgname(len: usize) -> libc::c_ulong {
    ioc(IOC_READ, b'E', 0x06, len)
}

const fn eviocgphys(len: usize) -> libc::c_ulong {
    ioc(IOC_READ, b'E', 0x07, len)
}

const fn eviocgabs(axis: u16) -> libc::c_ulong {
    ioc(
        IOC_READ,
        b'E',
        0x40 + (axis as u8),
        core::mem::size_of::<InputAbsInfo>(),
    )
}

/// Queries vendor/product/name/phys metadata from a `/dev/input/event*` node without grabbing it.
pub fn query_device_info(path: &Path) -> io::Result<PhysicalDeviceInfo> {
    let fd = open_evdev_fd(path, OpenMode::ReadOnly)?;
    query_info_from_fd(fd.as_raw_fd(), path)
}

fn open_evdev_fd(path: &Path, mode: OpenMode) -> io::Result<OwnedFd> {
    let c_path = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL byte"))?;
    let access = match mode {
        OpenMode::ReadOnly => libc::O_RDONLY,
        OpenMode::ReadWrite => libc::O_RDWR,
    };
    let flags = access | libc::O_NONBLOCK | libc::O_CLOEXEC;
    // SAFETY: `c_path` is a valid NUL-terminated path string.
    let raw = unsafe { libc::open(c_path.as_ptr(), flags) };
    if raw < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `raw` is a newly opened valid FD.
    Ok(unsafe { OwnedFd::from_raw_fd(raw) })
}

fn query_info_from_fd(fd: RawFd, path: &Path) -> io::Result<PhysicalDeviceInfo> {
    let mut id = InputId::default();
    // SAFETY: `EVIOCGID` writes `InputId` into `&mut id`.
    let rc = unsafe { libc::ioctl(fd, EVIOCGID as libc::Ioctl, &mut id) };
    if rc < 0 {
        return Err(io::Error::last_os_error());
    }

    let name = query_ioctl_string(fd, eviocgname(256)).unwrap_or_default();
    let phys = query_ioctl_string(fd, eviocgphys(256)).unwrap_or_default();

    Ok(PhysicalDeviceInfo {
        path: path.to_path_buf(),
        vendor: id.vendor,
        product: id.product,
        name,
        phys,
    })
}

fn query_ioctl_string(fd: RawFd, req: libc::c_ulong) -> io::Result<String> {
    let mut buf = [0u8; 256];
    // SAFETY: `req` is `EVIOCGNAME(256)` or `EVIOCGPHYS(256)` writing into `buf`.
    let rc = unsafe { libc::ioctl(fd, req as libc::Ioctl, buf.as_mut_ptr()) };
    if rc < 0 {
        return Err(io::Error::last_os_error());
    }
    let s = CStr::from_bytes_until_nul(&buf)
        .map(|c| c.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok(s)
}

/// Real Linux `evdev` physical device handle.
#[derive(Debug)]
pub struct LinuxEvdev {
    fd: OwnedFd,
    info: PhysicalDeviceInfo,
    grabbed: bool,
    mode: OpenMode,
}

impl LinuxEvdev {
    /// Opens a physical `/dev/input/event*` device in `ReadOnly` or `ReadWrite` mode
    /// and optionally acquires `EVIOCGRAB`.
    pub fn open(path: &Path, mode: OpenMode, grab: bool) -> io::Result<Self> {
        let fd = open_evdev_fd(path, mode)?;
        let info = query_info_from_fd(fd.as_raw_fd(), path)?;
        let mut dev = Self {
            fd,
            info,
            grabbed: false,
            mode,
        };
        if grab {
            dev.set_grab(true)?;
        }
        Ok(dev)
    }

    #[inline]
    pub const fn open_mode(&self) -> OpenMode {
        self.mode
    }
}

impl EvdevSource for LinuxEvdev {
    #[inline]
    fn raw_fd(&self) -> RawFd {
        self.fd.as_raw_fd()
    }

    fn read_events(&mut self, buf: &mut [InputEvent]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        // Stack buffer of 64 kernel `input_event` structs (1536 bytes, zero heap allocs).
        let mut raw_buf = [libc::input_event {
            time: libc::timeval {
                tv_sec: 0,
                tv_usec: 0,
            },
            type_: 0,
            code: 0,
            value: 0,
        }; 64];

        let max_events = buf.len().min(raw_buf.len());
        let byte_len = max_events * core::mem::size_of::<libc::input_event>();

        // SAFETY: reading into aligned stack slice of `libc::input_event`.
        let n = unsafe {
            libc::read(
                self.fd.as_raw_fd(),
                raw_buf.as_mut_ptr().cast::<libc::c_void>(),
                byte_len,
            )
        };
        if n < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::WouldBlock {
                return Ok(0);
            }
            return Err(err);
        }

        let read_count = (n as usize) / core::mem::size_of::<libc::input_event>();
        let mut out_count = 0usize;
        for raw in &raw_buf[..read_count] {
            if raw.type_ == EV_SYN && raw.code != SYN_DROPPED {
                continue;
            }
            buf[out_count] = InputEvent::new(raw.type_, raw.code, raw.value);
            out_count += 1;
        }
        Ok(out_count)
    }

    fn set_grab(&mut self, grab: bool) -> io::Result<()> {
        let arg: libc::c_int = i32::from(grab);
        // SAFETY: `EVIOCGRAB` takes an integer value (1 = grab, 0 = release).
        let rc = unsafe { libc::ioctl(self.fd.as_raw_fd(), EVIOCGRAB as libc::Ioctl, arg) };
        if rc < 0 {
            return Err(io::Error::last_os_error());
        }
        self.grabbed = grab;
        Ok(())
    }

    #[inline]
    fn is_grabbed(&self) -> bool {
        self.grabbed
    }

    fn abs_info(&self, axis: u16) -> io::Result<Option<(i32, i32)>> {
        if axis > 0x3f {
            return Ok(None);
        }
        let mut info = InputAbsInfo::default();
        // SAFETY: `EVIOCGABS(axis)` writes `InputAbsInfo` into `&mut info`.
        let rc = unsafe {
            libc::ioctl(
                self.fd.as_raw_fd(),
                eviocgabs(axis) as libc::Ioctl,
                &mut info,
            )
        };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::EINVAL) {
                return Ok(None);
            }
            return Err(err);
        }
        if info.minimum < info.maximum {
            Ok(Some((info.minimum, info.maximum)))
        } else {
            Ok(None)
        }
    }

    #[inline]
    fn device_info(&self) -> &PhysicalDeviceInfo {
        &self.info
    }
}
