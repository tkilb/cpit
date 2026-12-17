//! Canonical hot-path and cold-path types for CPit.
//!
//! All hot-path types (`InputEvent`, `OutputEvent`, `OutBuf`, `AxisCalibration`)
//! are `Copy` or fixed-capacity stack structures with zero heap allocations.

use crate::event_codes::EV_SYN;

/// Monotonic timestamp in nanoseconds.
pub type TimestampNs = u64;

/// Default signed axis range for virtual joystick / gamepad axes.
pub const DEFAULT_AXIS_MIN: i32 = -32767;
pub const DEFAULT_AXIS_MAX: i32 = 32767;

/// The four virtual `uinput` devices managed by CPit.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum VirtualDeviceKind {
    VKeyboard = 0,
    VMouse = 1,
    VJoystick = 2,
    VGamepad = 3,
}

/// Profile-level visibility flags for virtual devices.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct VirtualDevicesConfig {
    pub keyboard: bool,
    pub mouse: bool,
    pub joystick: bool,
    pub gamepad: bool,
}

impl VirtualDevicesConfig {
    #[inline]
    pub const fn is_enabled(&self, kind: VirtualDeviceKind) -> bool {
        match kind {
            VirtualDeviceKind::VKeyboard => self.keyboard,
            VirtualDeviceKind::VMouse => self.mouse,
            VirtualDeviceKind::VJoystick => self.joystick,
            VirtualDeviceKind::VGamepad => self.gamepad,
        }
    }
}

/// A single raw input event read from a physical `evdev` device.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct InputEvent {
    pub ev_type: u16,
    pub code: u16,
    pub value: i32,
}

impl InputEvent {
    #[inline]
    pub const fn new(ev_type: u16, code: u16, value: i32) -> Self {
        Self {
            ev_type,
            code,
            value,
        }
    }
}

/// Destination virtual device + event type/code for a translator output.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct OutputTarget {
    pub device: VirtualDeviceKind,
    pub ev_type: u16,
    pub code: u16,
}

impl OutputTarget {
    #[inline]
    pub const fn new(device: VirtualDeviceKind, ev_type: u16, code: u16) -> Self {
        Self {
            device,
            ev_type,
            code,
        }
    }

    #[inline]
    pub const fn event(self, value: i32) -> OutputEvent {
        OutputEvent {
            device: self.device,
            ev_type: self.ev_type,
            code: self.code,
            value,
        }
    }
}

/// A single virtual output event ready to write to a `uinput` FD.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct OutputEvent {
    pub device: VirtualDeviceKind,
    pub ev_type: u16,
    pub code: u16,
    pub value: i32,
}

impl OutputEvent {
    const EMPTY: Self = Self {
        device: VirtualDeviceKind::VKeyboard,
        ev_type: EV_SYN,
        code: 0,
        value: 0,
    };

    #[inline]
    pub const fn new(device: VirtualDeviceKind, ev_type: u16, code: u16, value: i32) -> Self {
        Self {
            device,
            ev_type,
            code,
            value,
        }
    }
}

/// Fixed-capacity stack buffer for hot-path output events.
///
/// Guarantees zero heap allocations during `handle_event()`, `handle_tick()`,
/// and `reset()`.
#[derive(Clone, Debug)]
pub struct OutBuf<const N: usize = 64> {
    buf: [OutputEvent; N],
    len: usize,
    overflowed: bool,
}

impl<const N: usize> Default for OutBuf<N> {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> OutBuf<N> {
    #[inline]
    pub const fn new() -> Self {
        Self {
            buf: [OutputEvent::EMPTY; N],
            len: 0,
            overflowed: false,
        }
    }

    /// Appends an output event. If the fixed buffer is full, marks `overflowed`
    /// without panicking or allocating.
    #[inline]
    pub fn push(&mut self, ev: OutputEvent) {
        if self.len < N {
            self.buf[self.len] = ev;
            self.len += 1;
        } else {
            self.overflowed = true;
        }
    }

    #[inline]
    pub fn as_slice(&self) -> &[OutputEvent] {
        &self.buf[..self.len]
    }

    #[inline]
    pub fn as_mut_slice(&mut self) -> &mut [OutputEvent] {
        &mut self.buf[..self.len]
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[inline]
    pub fn remaining(&self) -> usize {
        N - self.len
    }

    #[inline]
    pub fn overflowed(&self) -> bool {
        self.overflowed
    }

    #[inline]
    pub fn clear(&mut self) {
        self.len = 0;
        self.overflowed = false;
    }

    #[inline]
    pub fn iter(&self) -> core::slice::Iter<'_, OutputEvent> {
        self.as_slice().iter()
    }
}

/// Device-level axis normalization and inversion parameters.
///
/// Raw integer `EV_ABS` values in `[min, max]` are normalized into `[-1.0, 1.0]`
/// before being passed to translators. Device-level `invert = true` negates the
/// normalized value (`-x`), which composes cleanly with translator-level `invert`.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct AxisCalibration {
    pub min: i32,
    pub max: i32,
    pub invert: bool,
}

impl Default for AxisCalibration {
    #[inline]
    fn default() -> Self {
        Self {
            min: DEFAULT_AXIS_MIN,
            max: DEFAULT_AXIS_MAX,
            invert: false,
        }
    }
}

impl AxisCalibration {
    #[inline]
    pub const fn new(min: i32, max: i32, invert: bool) -> Self {
        Self { min, max, invert }
    }

    /// Normalizes a raw `evdev` axis value into `[-1.0, 1.0]`, applying
    /// device-level inversion if enabled.
    #[inline]
    pub fn normalize(&self, raw: i32) -> f32 {
        let span = (self.max as f64) - (self.min as f64);
        if span <= 0.0 {
            return 0.0;
        }
        let t = ((raw as f64) - (self.min as f64)) / span;
        let norm = (t * 2.0 - 1.0).clamp(-1.0, 1.0) as f32;
        if self.invert {
            -norm
        } else {
            norm
        }
    }
}

/// Discrete state transitions emitted for v2 telemetry (MangoHud / `cpit watch`).
///
/// Never emitted on raw axis ticks—only on discrete state changes.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum StateEvent<'a> {
    ProfileChanged { name: &'a str },
    ToggleChanged { name: &'a str, active: bool },
    LayerChanged { name: &'a str, active: bool },
    Signal { name: &'a str, active: bool },
    DeviceGrabChanged { device_id: &'a str, grabbed: bool },
}

/// Internal v2 telemetry hook.
///
/// In v1, the hot path uses `NoopObserver`, which compiles away completely.
pub trait StateObserver {
    fn on_state_event(&mut self, event: StateEvent<'_>);
}

/// Zero-cost no-op observer for v1.
#[derive(Copy, Clone, Debug, Default)]
pub struct NoopObserver;

impl StateObserver for NoopObserver {
    #[inline]
    fn on_state_event(&mut self, _event: StateEvent<'_>) {}
}
