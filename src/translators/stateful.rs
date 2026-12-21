//! Stateful and timing translators: `toggle`, `pulse`, `multi`.

use crate::types::{
    OutBuf, OutputTarget, StateEvent, StateObserver, TimestampNs, VirtualDeviceKind,
};

/// Maximum number of outputs for a `Multi` translator.
pub const MAX_MULTI_TARGETS: usize = 8;

/// Latching toggle button with optional `name` for v2 telemetry.
///
/// Flips latched state on rising edge (`false -> true`).
#[derive(Clone, Debug)]
pub struct Toggle {
    pub out: OutputTarget,
    pub name: Option<String>,
    latched: bool,
    last_in: bool,
}

impl Toggle {
    pub fn new(out: OutputTarget, name: Option<String>) -> Self {
        Self {
            out,
            name,
            latched: false,
            last_in: false,
        }
    }

    #[inline]
    pub fn handle_button<O: StateObserver + ?Sized>(
        &mut self,
        pressed: bool,
        out: &mut OutBuf,
        observer: &mut O,
    ) {
        let rising = pressed && !self.last_in;
        self.last_in = pressed;
        if rising {
            self.latched = !self.latched;
            out.push(self.out.event(i32::from(self.latched)));
            if let Some(name) = self.name.as_deref() {
                observer.on_state_event(StateEvent::ToggleChanged {
                    name,
                    active: self.latched,
                });
            }
        }
    }

    #[inline]
    pub fn reset<O: StateObserver + ?Sized>(&mut self, out: &mut OutBuf, observer: &mut O) {
        self.last_in = false;
        if self.latched {
            self.latched = false;
            out.push(self.out.event(0));
            if let Some(name) = self.name.as_deref() {
                observer.on_state_event(StateEvent::ToggleChanged {
                    name,
                    active: false,
                });
            }
        }
    }

    #[inline]
    pub const fn is_latched(&self) -> bool {
        self.latched
    }
}

/// Timed press/release burst driven by monotonic timestamps (`timerfd` on Linux).
#[derive(Clone, Debug)]
pub struct Pulse {
    pub out: OutputTarget,
    pub duration_ns: u64,
    active: bool,
    deadline_ns: Option<TimestampNs>,
    last_in: bool,
}

impl Pulse {
    pub const fn new(out: OutputTarget, duration_ns: u64) -> Self {
        Self {
            out,
            duration_ns,
            active: false,
            deadline_ns: None,
            last_in: false,
        }
    }

    #[inline]
    pub fn handle_button(&mut self, pressed: bool, now_ns: TimestampNs, out: &mut OutBuf) {
        let rising = pressed && !self.last_in;
        self.last_in = pressed;
        if rising {
            if !self.active {
                self.active = true;
                out.push(self.out.event(1));
            }
            self.deadline_ns = Some(now_ns.saturating_add(self.duration_ns));
        }
    }

    #[inline]
    pub fn on_tick(&mut self, now_ns: TimestampNs, out: &mut OutBuf) {
        if let Some(deadline) = self.deadline_ns {
            if now_ns >= deadline {
                self.deadline_ns = None;
                if self.active {
                    self.active = false;
                    out.push(self.out.event(0));
                }
            }
        }
    }

    #[inline]
    pub const fn next_deadline(&self) -> Option<TimestampNs> {
        self.deadline_ns
    }

    #[inline]
    pub fn reset(&mut self, out: &mut OutBuf) {
        self.last_in = false;
        self.deadline_ns = None;
        if self.active {
            self.active = false;
            out.push(self.out.event(0));
        }
    }
}

/// Guarded button: only the second press within `window_ns` of the first activates the output.
///
/// The output then follows the physical button (press → `1`, release → `0`).
/// A lone press, or a second press after the window has elapsed, emits nothing
/// (the late press simply re-arms a new window). The window is evaluated lazily
/// against event timestamps, so no timer deadline is required.
#[derive(Clone, Debug)]
pub struct DoubleTap {
    pub out: OutputTarget,
    pub window_ns: u64,
    armed_at_ns: Option<TimestampNs>,
    active: bool,
    last_in: bool,
}

impl DoubleTap {
    pub const fn new(out: OutputTarget, window_ns: u64) -> Self {
        Self {
            out,
            window_ns,
            armed_at_ns: None,
            active: false,
            last_in: false,
        }
    }

    #[inline]
    pub fn handle_button(&mut self, pressed: bool, now_ns: TimestampNs, out: &mut OutBuf) {
        let rising = pressed && !self.last_in;
        self.last_in = pressed;
        if rising {
            match self.armed_at_ns {
                Some(first) if now_ns.saturating_sub(first) <= self.window_ns => {
                    self.armed_at_ns = None;
                    self.active = true;
                    out.push(self.out.event(1));
                }
                _ => self.armed_at_ns = Some(now_ns),
            }
        } else if !pressed && self.active {
            self.active = false;
            out.push(self.out.event(0));
        }
    }

    #[inline]
    pub fn reset(&mut self, out: &mut OutBuf) {
        self.last_in = false;
        self.armed_at_ns = None;
        if self.active {
            self.active = false;
            out.push(self.out.event(0));
        }
    }
}

/// Maps one physical button input to multiple simultaneous virtual outputs.
#[derive(Clone, Debug)]
pub struct Multi {
    targets: [OutputTarget; MAX_MULTI_TARGETS],
    count: u8,
    active: bool,
}

impl Multi {
    const EMPTY_TARGET: OutputTarget = OutputTarget::new(VirtualDeviceKind::VKeyboard, 0, 0);

    pub fn new(targets: &[OutputTarget]) -> Self {
        let mut arr = [Self::EMPTY_TARGET; MAX_MULTI_TARGETS];
        let count = targets.len().min(MAX_MULTI_TARGETS);
        arr[..count].copy_from_slice(&targets[..count]);
        Self {
            targets: arr,
            count: count as u8,
            active: false,
        }
    }

    #[inline]
    pub fn handle_button(&mut self, pressed: bool, out: &mut OutBuf) {
        if pressed != self.active {
            self.active = pressed;
            let val = i32::from(pressed);
            for target in &self.targets[..self.count as usize] {
                out.push(target.event(val));
            }
        }
    }

    #[inline]
    pub fn reset(&mut self, out: &mut OutBuf) {
        if self.active {
            self.active = false;
            for target in &self.targets[..self.count as usize] {
                out.push(target.event(0));
            }
        }
    }
}

/// Edge-triggered momentary telemetry signal for companion tools / sim-rig toys.
///
/// Emits [`StateEvent::Signal`] only on discrete press (`true`) and release (`false`)
/// transitions, with zero heap allocations and zero virtual `uinput` output.
#[derive(Clone, Debug)]
pub struct Signal {
    pub name: String,
    active: bool,
}

impl Signal {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            active: false,
        }
    }

    #[inline]
    pub fn handle_button<O: StateObserver + ?Sized>(&mut self, pressed: bool, observer: &mut O) {
        if pressed != self.active {
            self.active = pressed;
            observer.on_state_event(StateEvent::Signal {
                name: &self.name,
                active: pressed,
            });
        }
    }

    #[inline]
    pub fn reset<O: StateObserver + ?Sized>(&mut self, observer: &mut O) {
        if self.active {
            self.active = false;
            observer.on_state_event(StateEvent::Signal {
                name: &self.name,
                active: false,
            });
        }
    }

    #[inline]
    pub const fn is_active(&self) -> bool {
        self.active
    }
}
