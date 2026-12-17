//! Linux `uinput` virtual device builders for CPit's four virtual devices:
//! - `CPit V-Keyboard`
//! - `CPit V-Mouse`
//! - `CPit V-Joystick` (8 analog axes, 2 hats, 56 buttons; extensible FF hook)
//! - `CPit V-Gamepad` (Xbox 360 / `xpad` mimic; extensible FF hook)

#![allow(unsafe_code)]

use std::ffi::CString;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};

use crate::event_codes::*;
use crate::io::evdev::{InputAbsInfo, InputId};
use crate::io::traits::UinputSink;
use crate::types::{OutputEvent, VirtualDeviceKind, DEFAULT_AXIS_MAX, DEFAULT_AXIS_MIN};

const IOC_NONE: libc::c_ulong = 0;
const IOC_WRITE: libc::c_ulong = 1;

const fn ioc(dir: libc::c_ulong, ty: u8, nr: u8, size: usize) -> libc::c_ulong {
    (dir << 30)
        | ((size as libc::c_ulong) << 16)
        | ((ty as libc::c_ulong) << 8)
        | (nr as libc::c_ulong)
}

const BUS_USB: u16 = 0x03;
const BUS_VIRTUAL: u16 = 0x06;
const FF_RUMBLE: u16 = 0x50;
const FF_PERIODIC: u16 = 0x51;
const FF_CONSTANT: u16 = 0x52;
const FF_SPRING: u16 = 0x53;
const FF_FRICTION: u16 = 0x54;
const FF_DAMPER: u16 = 0x55;
const FF_INERTIA: u16 = 0x56;
const FF_RAMP: u16 = 0x57;
const FF_GAIN: u16 = 0x60;
const FF_AUTOCENTER: u16 = 0x61;

#[repr(C)]
#[derive(Copy, Clone)]
struct UinputSetup {
    id: InputId,
    name: [u8; 80],
    ff_effects_max: u32,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct UinputAbsSetup {
    code: u16,
    absinfo: InputAbsInfo,
}

const _: () = assert!(core::mem::size_of::<UinputSetup>() == 92);
const _: () = assert!(core::mem::size_of::<UinputAbsSetup>() == 28);

const UI_DEV_CREATE: libc::c_ulong = ioc(IOC_NONE, b'U', 1, 0);
const UI_DEV_DESTROY: libc::c_ulong = ioc(IOC_NONE, b'U', 2, 0);
const UI_DEV_SETUP: libc::c_ulong = ioc(IOC_WRITE, b'U', 3, core::mem::size_of::<UinputSetup>());
const UI_ABS_SETUP: libc::c_ulong = ioc(IOC_WRITE, b'U', 4, core::mem::size_of::<UinputAbsSetup>());
const UI_SET_EVBIT: libc::c_ulong = ioc(IOC_WRITE, b'U', 100, core::mem::size_of::<libc::c_int>());
const UI_SET_KEYBIT: libc::c_ulong = ioc(IOC_WRITE, b'U', 101, core::mem::size_of::<libc::c_int>());
const UI_SET_RELBIT: libc::c_ulong = ioc(IOC_WRITE, b'U', 102, core::mem::size_of::<libc::c_int>());
const UI_SET_ABSBIT: libc::c_ulong = ioc(IOC_WRITE, b'U', 103, core::mem::size_of::<libc::c_int>());
const UI_SET_FFBIT: libc::c_ulong = ioc(IOC_WRITE, b'U', 107, core::mem::size_of::<libc::c_int>());

/// Descriptor metadata for a CPit virtual device (also usable in hardware-free tests).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VirtualDeviceDescriptor {
    pub name: &'static str,
    pub bustype: u16,
    pub vendor: u16,
    pub product: u16,
    pub version: u16,
    pub ff_effects_max: u32,
}

impl VirtualDeviceDescriptor {
    pub const fn for_kind(kind: VirtualDeviceKind, ff_effects_max: u32) -> Self {
        match kind {
            VirtualDeviceKind::VKeyboard => Self {
                name: "CPit V-Keyboard",
                bustype: BUS_VIRTUAL,
                vendor: 0x1d6b,
                product: 0xc001,
                version: 0x0001,
                ff_effects_max: 0,
            },
            VirtualDeviceKind::VMouse => Self {
                name: "CPit V-Mouse",
                bustype: BUS_VIRTUAL,
                vendor: 0x1d6b,
                product: 0xc002,
                version: 0x0001,
                ff_effects_max: 0,
            },
            VirtualDeviceKind::VJoystick => Self {
                name: "CPit V-Joystick",
                bustype: BUS_USB,
                vendor: 0x1d6b,
                product: 0xc003,
                version: 0x0001,
                ff_effects_max,
            },
            // Xbox 360 Controller (xpad) mimic for maximum SDL/XInput compatibility.
            VirtualDeviceKind::VGamepad => Self {
                name: "CPit V-Gamepad",
                bustype: BUS_USB,
                vendor: 0x045e,
                product: 0x028e,
                version: 0x0110,
                ff_effects_max,
            },
        }
    }

    /// Returns the kernel `(min, max)` range configured for `abs_code` on `kind`.
    #[inline]
    pub const fn axis_range(kind: VirtualDeviceKind, abs_code: u16) -> (i32, i32) {
        match kind {
            VirtualDeviceKind::VJoystick => match abs_code {
                ABS_HAT0X | ABS_HAT0Y | ABS_HAT1X | ABS_HAT1Y => (-1, 1),
                _ => (DEFAULT_AXIS_MIN, DEFAULT_AXIS_MAX),
            },
            VirtualDeviceKind::VGamepad => match abs_code {
                ABS_X | ABS_Y | ABS_RX | ABS_RY => (-32768, 32767),
                ABS_Z | ABS_RZ => (0, 255),
                ABS_HAT0X | ABS_HAT0Y => (-1, 1),
                _ => (DEFAULT_AXIS_MIN, DEFAULT_AXIS_MAX),
            },
            VirtualDeviceKind::VKeyboard | VirtualDeviceKind::VMouse => {
                (DEFAULT_AXIS_MIN, DEFAULT_AXIS_MAX)
            }
        }
    }
}

/// Real Linux `/dev/uinput` virtual device.
#[derive(Debug)]
pub struct LinuxUinput {
    fd: OwnedFd,
    kind: VirtualDeviceKind,
    ff_enabled: bool,
}

impl LinuxUinput {
    /// Creates a new virtual `uinput` device of `kind`.
    ///
    /// Pass `ff_effects_max > 0` (v2 hook) on `VJoystick` or `VGamepad` to register
    /// Force Feedback capabilities (`EV_FF`).
    pub fn create(kind: VirtualDeviceKind, ff_effects_max: u32) -> io::Result<Self> {
        let fd = open_uinput_fd()?;
        let desc = VirtualDeviceDescriptor::for_kind(kind, ff_effects_max);

        match kind {
            VirtualDeviceKind::VKeyboard => configure_keyboard(fd.as_raw_fd())?,
            VirtualDeviceKind::VMouse => configure_mouse(fd.as_raw_fd())?,
            VirtualDeviceKind::VJoystick => {
                configure_joystick(fd.as_raw_fd(), desc.ff_effects_max)?
            }
            VirtualDeviceKind::VGamepad => configure_gamepad(fd.as_raw_fd(), desc.ff_effects_max)?,
        }

        let mut name_bytes = [0u8; 80];
        let src = desc.name.as_bytes();
        let copy_len = src.len().min(79);
        name_bytes[..copy_len].copy_from_slice(&src[..copy_len]);

        let setup = UinputSetup {
            id: InputId {
                bustype: desc.bustype,
                vendor: desc.vendor,
                product: desc.product,
                version: desc.version,
            },
            name: name_bytes,
            ff_effects_max: desc.ff_effects_max,
        };

        // SAFETY: `fd` is a valid uinput FD and `setup` is a valid `UinputSetup`.
        ioctl_ptr(fd.as_raw_fd(), UI_DEV_SETUP, &setup)?;
        // SAFETY: `UI_DEV_CREATE` finalizes device creation on a configured uinput FD.
        let rc = unsafe { libc::ioctl(fd.as_raw_fd(), UI_DEV_CREATE as libc::Ioctl) };
        if rc < 0 {
            return Err(io::Error::last_os_error());
        }

        Ok(Self {
            fd,
            kind,
            ff_enabled: desc.ff_effects_max > 0,
        })
    }
}

impl Drop for LinuxUinput {
    fn drop(&mut self) {
        // SAFETY: best-effort cleanup of the virtual device on drop.
        unsafe {
            let _ = libc::ioctl(self.fd.as_raw_fd(), UI_DEV_DESTROY as libc::Ioctl);
        }
    }
}

impl UinputSink for LinuxUinput {
    #[inline]
    fn kind(&self) -> VirtualDeviceKind {
        self.kind
    }

    fn write_events(&mut self, events: &[OutputEvent]) -> io::Result<()> {
        if events.is_empty() {
            return Ok(());
        }
        // Stack buffer for up to 64 events + 1 SYN_REPORT (zero heap allocations on hot path).
        let mut raw = [libc::input_event {
            time: libc::timeval {
                tv_sec: 0,
                tv_usec: 0,
            },
            type_: 0,
            code: 0,
            value: 0,
        }; 65];

        for chunk in events.chunks(64) {
            for (i, ev) in chunk.iter().enumerate() {
                raw[i].type_ = ev.ev_type;
                raw[i].code = ev.code;
                raw[i].value = ev.value;
            }
            let syn_idx = chunk.len();
            raw[syn_idx].type_ = EV_SYN;
            raw[syn_idx].code = 0; // SYN_REPORT
            raw[syn_idx].value = 0;

            let byte_len = (syn_idx + 1) * core::mem::size_of::<libc::input_event>();
            // SAFETY: writing initialized stack array of `libc::input_event` to valid uinput FD.
            let written = unsafe {
                libc::write(
                    self.fd.as_raw_fd(),
                    raw.as_ptr().cast::<libc::c_void>(),
                    byte_len,
                )
            };
            if written < 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(())
    }

    #[inline]
    fn raw_fd(&self) -> RawFd {
        self.fd.as_raw_fd()
    }

    #[inline]
    fn ff_enabled(&self) -> bool {
        self.ff_enabled
    }
}

fn open_uinput_fd() -> io::Result<OwnedFd> {
    let path = CString::new("/dev/uinput").expect("static path has no NUL");
    // SAFETY: static NUL-terminated path opened with O_RDWR | O_NONBLOCK | O_CLOEXEC.
    let raw = unsafe {
        libc::open(
            path.as_ptr(),
            libc::O_RDWR | libc::O_NONBLOCK | libc::O_CLOEXEC,
        )
    };
    if raw < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `raw` is a newly opened valid FD.
    Ok(unsafe { OwnedFd::from_raw_fd(raw) })
}

fn ioctl_int(fd: RawFd, req: libc::c_ulong, val: u16) -> io::Result<()> {
    // SAFETY: `UI_SET_*BIT` ioctls take an integer event/code bit.
    let rc = unsafe { libc::ioctl(fd, req as libc::Ioctl, libc::c_int::from(val)) };
    if rc < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn ioctl_ptr<T>(fd: RawFd, req: libc::c_ulong, val: &T) -> io::Result<()> {
    // SAFETY: `val` is a valid aligned pointer to the expected C struct.
    let rc = unsafe { libc::ioctl(fd, req as libc::Ioctl, val as *const T) };
    if rc < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn setup_abs_axis(fd: RawFd, code: u16, min: i32, max: i32) -> io::Result<()> {
    ioctl_int(fd, UI_SET_ABSBIT, code)?;
    let abs = UinputAbsSetup {
        code,
        absinfo: InputAbsInfo {
            value: 0,
            minimum: min,
            maximum: max,
            fuzz: 0,
            flat: 0,
            resolution: 0,
        },
    };
    ioctl_ptr(fd, UI_ABS_SETUP, &abs)
}

fn configure_keyboard(fd: RawFd) -> io::Result<()> {
    ioctl_int(fd, UI_SET_EVBIT, EV_KEY)?;
    for code in KEY_ESC..=KEY_RIGHTMETA {
        ioctl_int(fd, UI_SET_KEYBIT, code)?;
    }
    Ok(())
}

fn configure_mouse(fd: RawFd) -> io::Result<()> {
    ioctl_int(fd, UI_SET_EVBIT, EV_KEY)?;
    for code in BTN_LEFT..=BTN_TASK {
        ioctl_int(fd, UI_SET_KEYBIT, code)?;
    }
    ioctl_int(fd, UI_SET_EVBIT, EV_REL)?;
    for code in [REL_X, REL_Y, REL_WHEEL, REL_HWHEEL] {
        ioctl_int(fd, UI_SET_RELBIT, code)?;
    }
    Ok(())
}

fn configure_joystick(fd: RawFd, ff_effects_max: u32) -> io::Result<()> {
    ioctl_int(fd, UI_SET_EVBIT, EV_KEY)?;
    // 56 joystick buttons: BTN_TRIGGER..=BTN_DEAD (16) + BTN_TRIGGER_HAPPY1..40 (40)
    for code in BTN_TRIGGER..=BTN_DEAD {
        ioctl_int(fd, UI_SET_KEYBIT, code)?;
    }
    for code in BTN_TRIGGER_HAPPY1..=BTN_TRIGGER_HAPPY40 {
        ioctl_int(fd, UI_SET_KEYBIT, code)?;
    }

    ioctl_int(fd, UI_SET_EVBIT, EV_ABS)?;
    // 8 classic Windows DirectInput analog axes (X, Y, Z, Rx, Ry, Rz, Slider0, Slider1)
    for code in [
        ABS_X,
        ABS_Y,
        ABS_Z,
        ABS_RX,
        ABS_RY,
        ABS_RZ,
        ABS_THROTTLE,
        ABS_RUDDER,
    ] {
        setup_abs_axis(fd, code, DEFAULT_AXIS_MIN, DEFAULT_AXIS_MAX)?;
    }
    // 2 hats
    for code in [ABS_HAT0X, ABS_HAT0Y, ABS_HAT1X, ABS_HAT1Y] {
        setup_abs_axis(fd, code, -1, 1)?;
    }

    if ff_effects_max > 0 {
        enable_ff_bits(fd)?;
    }
    Ok(())
}

fn configure_gamepad(fd: RawFd, ff_effects_max: u32) -> io::Result<()> {
    ioctl_int(fd, UI_SET_EVBIT, EV_KEY)?;
    for code in [
        BTN_SOUTH, BTN_EAST, BTN_NORTH, BTN_WEST, BTN_TL, BTN_TR, BTN_SELECT, BTN_START, BTN_MODE,
        BTN_THUMBL, BTN_THUMBR,
    ] {
        ioctl_int(fd, UI_SET_KEYBIT, code)?;
    }

    ioctl_int(fd, UI_SET_EVBIT, EV_ABS)?;
    for code in [ABS_X, ABS_Y, ABS_RX, ABS_RY] {
        setup_abs_axis(fd, code, -32768, 32767)?;
    }
    for code in [ABS_Z, ABS_RZ] {
        setup_abs_axis(fd, code, 0, 255)?;
    }
    for code in [ABS_HAT0X, ABS_HAT0Y] {
        setup_abs_axis(fd, code, -1, 1)?;
    }

    if ff_effects_max > 0 {
        enable_ff_bits(fd)?;
    }
    Ok(())
}

fn enable_ff_bits(fd: RawFd) -> io::Result<()> {
    ioctl_int(fd, UI_SET_EVBIT, EV_FF)?;
    for bit in [
        FF_RUMBLE,
        FF_PERIODIC,
        FF_CONSTANT,
        FF_SPRING,
        FF_FRICTION,
        FF_DAMPER,
        FF_INERTIA,
        FF_RAMP,
        FF_GAIN,
        FF_AUTOCENTER,
    ] {
        ioctl_int(fd, UI_SET_FFBIT, bit)?;
    }
    Ok(())
}
