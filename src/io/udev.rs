//! Physical `/dev/input/event*` enumeration and live hotplug monitoring.
//!
//! Uses direct Linux `evdev` metadata queries (`EVIOCGID`/`EVIOCGNAME`/`EVIOCGPHYS`)
//! combined with an `inotify` watch on `/dev/input` so hotplug events integrate
//! cleanly into `epoll` with zero external C library (`libudev`) link dependencies.

#![allow(unsafe_code)]

use std::ffi::{CStr, CString};
use std::fs;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use crate::io::evdev::query_device_info;
use crate::io::traits::{HotplugEvent, HotplugMonitor, PhysicalDeviceInfo};

/// Linux `/dev/input` enumerator + `inotify` hotplug monitor.
#[derive(Debug)]
pub struct LinuxHotplugMonitor {
    fd: OwnedFd,
    input_dir: PathBuf,
}

impl LinuxHotplugMonitor {
    /// Creates a hotplug monitor watching `/dev/input`.
    pub fn new() -> io::Result<Self> {
        Self::for_dir(Path::new("/dev/input"))
    }

    /// Creates a hotplug monitor watching `input_dir` (injectable for tests).
    pub fn for_dir(input_dir: &Path) -> io::Result<Self> {
        // SAFETY: `inotify_init1` with valid flags returns a new FD or -1.
        let raw = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        if raw < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `raw` is a newly created valid FD owned exclusively by this struct.
        let fd = unsafe { OwnedFd::from_raw_fd(raw) };

        let c_path = CString::new(input_dir.as_os_str().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL byte"))?;
        let mask = libc::IN_CREATE | libc::IN_DELETE | libc::IN_ATTRIB;

        // SAFETY: `fd` is a valid inotify FD and `c_path` is NUL-terminated.
        let wd = unsafe { libc::inotify_add_watch(fd.as_raw_fd(), c_path.as_ptr(), mask) };
        if wd < 0 {
            return Err(io::Error::last_os_error());
        }

        Ok(Self {
            fd,
            input_dir: input_dir.to_path_buf(),
        })
    }
}

fn is_event_node_name(name: &str) -> bool {
    name.strip_prefix("event")
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
}

/// Returns `true` if `name` belongs to one of CPit's own virtual `uinput` devices.
///
/// Filtering these out prevents self-grab feedback loops (especially for
/// `CPit V-Gamepad`, which mimics an Xbox 360 `0x045e:0x028e` VID/PID).
pub fn is_cpit_virtual_device_name(name: &str) -> bool {
    name.starts_with("CPit V-")
}

impl HotplugMonitor for LinuxHotplugMonitor {
    #[inline]
    fn raw_fd(&self) -> RawFd {
        self.fd.as_raw_fd()
    }

    fn enumerate(&self) -> io::Result<Vec<PhysicalDeviceInfo>> {
        let mut devices = Vec::new();
        let entries = fs::read_dir(&self.input_dir)?;
        for entry in entries.flatten() {
            let file_name = entry.file_name();
            let Some(name_str) = file_name.to_str() else {
                continue;
            };
            if !is_event_node_name(name_str) {
                continue;
            }
            let path = entry.path();
            // Skip unreadable nodes and CPit's own virtual devices without failing enumeration.
            if let Ok(info) = query_device_info(&path) {
                if !is_cpit_virtual_device_name(&info.name) {
                    devices.push(info);
                }
            }
        }
        devices.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(devices)
    }

    fn poll_events(&mut self) -> io::Result<Vec<HotplugEvent>> {
        let mut buf = [0u8; 4096];
        let mut events = Vec::new();

        loop {
            // SAFETY: reading into stack buffer from valid non-blocking inotify FD.
            let n = unsafe {
                libc::read(
                    self.fd.as_raw_fd(),
                    buf.as_mut_ptr().cast::<libc::c_void>(),
                    buf.len(),
                )
            };
            if n < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::WouldBlock {
                    break;
                }
                return Err(err);
            }
            if n == 0 {
                break;
            }

            let total = n as usize;
            let mut offset = 0usize;
            let header_size = core::mem::size_of::<libc::inotify_event>();

            while offset + header_size <= total {
                // SAFETY: `read_unaligned` safely reads the `inotify_event` header from `buf`.
                let ev = unsafe {
                    buf.as_ptr()
                        .add(offset)
                        .cast::<libc::inotify_event>()
                        .read_unaligned()
                };
                let name_len = ev.len as usize;
                let name_start = offset + header_size;
                let name_end = (name_start + name_len).min(total);

                if name_len > 0 && name_start < name_end {
                    if let Ok(cstr) = CStr::from_bytes_until_nul(&buf[name_start..name_end]) {
                        if let Ok(name_str) = cstr.to_str() {
                            if is_event_node_name(name_str) {
                                let path = self.input_dir.join(name_str);
                                if (ev.mask & libc::IN_DELETE) != 0 {
                                    events.push(HotplugEvent::Removed(path));
                                } else if (ev.mask & (libc::IN_CREATE | libc::IN_ATTRIB)) != 0 {
                                    if let Ok(info) = query_device_info(&path) {
                                        if !is_cpit_virtual_device_name(&info.name) {
                                            events.push(HotplugEvent::Added(info));
                                        }
                                    }
                                }
                            }
                        }
                    }
                }

                offset = name_end;
            }
        }

        Ok(events)
    }
}
