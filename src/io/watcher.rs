//! Linux `inotify` configuration watcher and hot-reload debounce helper.

#![allow(unsafe_code)]

use std::ffi::{CStr, CString};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use crate::io::traits::ConfigWatcher;
use crate::types::TimestampNs;

/// Default hot-reload debounce window (100 ms) to coalesce atomic editor saves.
pub const DEFAULT_DEBOUNCE_NS: u64 = 100_000_000;

/// Pure state machine for debouncing hot-reload notifications inside the `epoll` loop.
#[derive(Copy, Clone, Debug)]
pub struct ReloadDebouncer {
    debounce_ns: u64,
    pending_deadline_ns: Option<TimestampNs>,
}

impl ReloadDebouncer {
    pub const fn new(debounce_ns: u64) -> Self {
        Self {
            debounce_ns,
            pending_deadline_ns: None,
        }
    }

    /// Marks that a config file changed at `now_ns`, pushing the reload deadline forward.
    #[inline]
    pub fn mark_dirty(&mut self, now_ns: TimestampNs) {
        self.pending_deadline_ns = Some(now_ns.saturating_add(self.debounce_ns));
    }

    /// Returns the pending reload deadline, if any (for arming the daemon's `timerfd`).
    #[inline]
    pub const fn next_deadline(&self) -> Option<TimestampNs> {
        self.pending_deadline_ns
    }

    /// Returns `true` and clears the pending state if `now_ns` has reached the deadline.
    #[inline]
    pub fn take_if_ready(&mut self, now_ns: TimestampNs) -> bool {
        if let Some(deadline) = self.pending_deadline_ns {
            if now_ns >= deadline {
                self.pending_deadline_ns = None;
                return true;
            }
        }
        false
    }

    #[inline]
    pub fn clear(&mut self) {
        self.pending_deadline_ns = None;
    }
}

/// Linux `inotify` watcher monitoring `<config_dir>/{devices,profiles}` for `.yaml`/`.yml` changes.
#[derive(Debug)]
pub struct LinuxConfigWatcher {
    fd: OwnedFd,
}

impl LinuxConfigWatcher {
    pub fn new(config_dir: &Path) -> io::Result<Self> {
        // SAFETY: `inotify_init1` with valid flags returns a new FD or -1.
        let raw = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        if raw < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `raw` is a newly created valid FD owned exclusively by this struct.
        let fd = unsafe { OwnedFd::from_raw_fd(raw) };

        let watcher = Self { fd };
        let mask = libc::IN_CLOSE_WRITE
            | libc::IN_MOVED_TO
            | libc::IN_MOVED_FROM
            | libc::IN_CREATE
            | libc::IN_DELETE;

        for dir in [
            config_dir.to_path_buf(),
            config_dir.join("devices"),
            config_dir.join("profiles"),
        ] {
            if dir.is_dir() {
                watcher.add_watch(&dir, mask)?;
            }
        }

        Ok(watcher)
    }

    fn add_watch(&self, path: &Path, mask: u32) -> io::Result<()> {
        let c_path = CString::new(path.as_os_str().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL byte"))?;
        // SAFETY: `self.fd` is a valid inotify FD and `c_path` is NUL-terminated.
        let wd = unsafe { libc::inotify_add_watch(self.fd.as_raw_fd(), c_path.as_ptr(), mask) };
        if wd < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

impl ConfigWatcher for LinuxConfigWatcher {
    #[inline]
    fn raw_fd(&self) -> RawFd {
        self.fd.as_raw_fd()
    }

    fn poll_changed(&mut self) -> io::Result<bool> {
        let mut buf = [0u8; 4096];
        let mut changed = false;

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
                    let name_bytes = &buf[name_start..name_end];
                    if let Ok(cstr) = CStr::from_bytes_until_nul(name_bytes) {
                        if let Ok(s) = cstr.to_str() {
                            if s.ends_with(".yaml") || s.ends_with(".yml") {
                                changed = true;
                            }
                        }
                    }
                } else {
                    // Directory-level event without filename (e.g. Q_OVERFLOW) -> reload safely.
                    changed = true;
                }

                offset = name_end;
            }
        }

        Ok(changed)
    }
}
