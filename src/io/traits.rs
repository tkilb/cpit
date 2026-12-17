//! Narrow I/O traits decoupling the daemon core from Linux syscalls.
//!
//! Every trait exposes a `RawFd` (for `epoll` multiplexing in production) while
//! allowing deterministic in-memory fakes for hardware-free integration tests.

use std::io;
use std::os::fd::RawFd;
use std::path::PathBuf;

use crate::config::ir::DeviceMatchIr;
use crate::types::{InputEvent, OutputEvent, TimestampNs, VirtualDeviceKind};

/// Open mode for physical `evdev` devices.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum OpenMode {
    /// Default read-only mode (`O_RDONLY`).
    ReadOnly,
    /// Read-write mode (`O_RDWR`), required for v2 Force Feedback forwarding (`ff_target = true`).
    ReadWrite,
}

/// Metadata queried from a physical `/dev/input/event*` device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PhysicalDeviceInfo {
    pub path: PathBuf,
    pub vendor: u16,
    pub product: u16,
    pub name: String,
    pub phys: String,
}

impl PhysicalDeviceInfo {
    /// Returns `true` if this physical device matches all non-`None` criteria in `matcher`.
    ///
    /// An empty matcher (all fields `None`) never matches to avoid accidentally
    /// grabbing every input device on the system.
    pub fn matches(&self, matcher: &DeviceMatchIr) -> bool {
        if matcher.vendor.is_none()
            && matcher.product.is_none()
            && matcher.name.is_none()
            && matcher.phys.is_none()
        {
            return false;
        }
        if let Some(v) = matcher.vendor {
            if self.vendor != v {
                return false;
            }
        }
        if let Some(p) = matcher.product {
            if self.product != p {
                return false;
            }
        }
        if let Some(ref name) = matcher.name {
            if self.name != *name {
                return false;
            }
        }
        if let Some(ref phys) = matcher.phys {
            if self.phys != *phys {
                return false;
            }
        }
        true
    }
}

/// Hotplug connect/disconnect event for `/dev/input/event*`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HotplugEvent {
    Added(PhysicalDeviceInfo),
    Removed(PathBuf),
}

/// Physical `evdev` input source.
pub trait EvdevSource {
    fn raw_fd(&self) -> RawFd;

    /// Non-blocking drain of pending raw events into a caller-supplied buffer.
    /// Returns `Ok(0)` on `EAGAIN`/`WouldBlock`.
    fn read_events(&mut self, buf: &mut [InputEvent]) -> io::Result<usize>;

    /// Acquires (`true`) or releases (`false`) exclusive `EVIOCGRAB`.
    fn set_grab(&mut self, grab: bool) -> io::Result<()>;

    fn is_grabbed(&self) -> bool;

    /// Queries `(min, max)` calibration bounds for an `EV_ABS` axis code.
    fn abs_info(&self, axis: u16) -> io::Result<Option<(i32, i32)>>;

    fn device_info(&self) -> &PhysicalDeviceInfo;
}

/// Virtual `uinput` output sink.
pub trait UinputSink {
    fn kind(&self) -> VirtualDeviceKind;

    /// Writes a batch of virtual output events followed by `EV_SYN`/`SYN_REPORT`.
    fn write_events(&mut self, events: &[OutputEvent]) -> io::Result<()>;

    /// Underlying FD (used by the v2 Force Feedback worker).
    fn raw_fd(&self) -> RawFd;

    /// Whether Force Feedback descriptors were enabled on this virtual device (v2 hook).
    fn ff_enabled(&self) -> bool;
}

/// Physical device enumeration and live hotplug monitor.
pub trait HotplugMonitor {
    fn raw_fd(&self) -> RawFd;
    fn enumerate(&self) -> io::Result<Vec<PhysicalDeviceInfo>>;
    fn poll_events(&mut self) -> io::Result<Vec<HotplugEvent>>;
}

/// Monotonic clock source (injectable for deterministic fake-clock tests).
pub trait Clock {
    fn now_ns(&self) -> TimestampNs;
}

/// One-shot monotonic timer (`timerfd` on Linux).
pub trait Timer {
    fn raw_fd(&self) -> RawFd;

    /// Arms the timer for `Some(abs_deadline_ns)` or disarms it on `None`.
    fn arm(&mut self, deadline_ns: Option<TimestampNs>) -> io::Result<()>;

    /// Drains expirations; returns expiration count (0 on `WouldBlock`).
    fn drain(&mut self) -> io::Result<u64>;
}

/// Watches `~/.config/cpit/` for YAML file changes (`inotify` on Linux).
pub trait ConfigWatcher {
    fn raw_fd(&self) -> RawFd;

    /// Drains pending watch events and returns `true` if any `.yaml`/`.yml` file changed.
    fn poll_changed(&mut self) -> io::Result<bool>;
}
