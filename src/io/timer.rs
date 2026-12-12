//! Linux `CLOCK_MONOTONIC` clock and `timerfd` implementation.

#![allow(unsafe_code)]

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};

use crate::io::traits::{Clock, Timer};
use crate::types::TimestampNs;

const NS_PER_SEC: u64 = 1_000_000_000;

/// Monotonic system clock backed by `clock_gettime(CLOCK_MONOTONIC)`.
#[derive(Copy, Clone, Debug, Default)]
pub struct MonotonicClock;

impl Clock for MonotonicClock {
    #[inline]
    fn now_ns(&self) -> TimestampNs {
        let mut ts = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: `ts` is a valid mutable `libc::timespec` pointer.
        let rc = unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
        if rc != 0 {
            return 0;
        }
        (ts.tv_sec as u64)
            .saturating_mul(NS_PER_SEC)
            .saturating_add(ts.tv_nsec as u64)
    }
}

/// Non-blocking Linux `timerfd` armed with absolute monotonic deadlines.
#[derive(Debug)]
pub struct LinuxTimerFd {
    fd: OwnedFd,
}

impl LinuxTimerFd {
    pub fn new() -> io::Result<Self> {
        // SAFETY: `timerfd_create` with valid clock and flags returns a new FD or -1.
        let raw = unsafe {
            libc::timerfd_create(
                libc::CLOCK_MONOTONIC,
                libc::TFD_NONBLOCK | libc::TFD_CLOEXEC,
            )
        };
        if raw < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `raw` is a newly created valid FD owned exclusively by this struct.
        let fd = unsafe { OwnedFd::from_raw_fd(raw) };
        Ok(Self { fd })
    }
}

impl Timer for LinuxTimerFd {
    #[inline]
    fn raw_fd(&self) -> RawFd {
        self.fd.as_raw_fd()
    }

    fn arm(&mut self, deadline_ns: Option<TimestampNs>) -> io::Result<()> {
        let it_value = match deadline_ns {
            None => libc::timespec {
                tv_sec: 0,
                tv_nsec: 0,
            },
            Some(ns) => {
                // `tv_sec == 0 && tv_nsec == 0` disarms timerfd; clamp minimum to 1 ns.
                let clamped = ns.max(1);
                libc::timespec {
                    tv_sec: (clamped / NS_PER_SEC) as libc::time_t,
                    tv_nsec: (clamped % NS_PER_SEC) as libc::c_long,
                }
            }
        };

        let spec = libc::itimerspec {
            it_interval: libc::timespec {
                tv_sec: 0,
                tv_nsec: 0,
            },
            it_value,
        };

        let flags = if deadline_ns.is_some() {
            libc::TFD_TIMER_ABSTIME
        } else {
            0
        };

        // SAFETY: `self.fd` is a valid timerfd and `spec` is a valid `itimerspec`.
        let rc = unsafe {
            libc::timerfd_settime(self.fd.as_raw_fd(), flags, &spec, core::ptr::null_mut())
        };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn drain(&mut self) -> io::Result<u64> {
        let mut expirations: u64 = 0;
        // SAFETY: reading 8 bytes into `u64` from a valid `timerfd`.
        let n = unsafe {
            libc::read(
                self.fd.as_raw_fd(),
                (&mut expirations as *mut u64).cast::<libc::c_void>(),
                core::mem::size_of::<u64>(),
            )
        };
        if n < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::WouldBlock {
                return Ok(0);
            }
            return Err(err);
        }
        Ok(expirations)
    }
}
