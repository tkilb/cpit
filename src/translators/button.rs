//! Button-input translators: `btn_to_btn`, `btn_to_axis`, `btn_to_rel`.

use crate::types::{OutBuf, OutputTarget, TimestampNs};

/// Maps a physical button (`EV_KEY`) directly to a virtual button/key (`EV_KEY`).
#[derive(Clone, Debug)]
pub struct BtnToBtn {
    pub out: OutputTarget,
    active: bool,
}

impl BtnToBtn {
    pub const fn new(out: OutputTarget) -> Self {
        Self { out, active: false }
    }

    #[inline]
    pub fn handle_button(&mut self, pressed: bool, out: &mut OutBuf) {
        if pressed != self.active {
            self.active = pressed;
            out.push(self.out.event(i32::from(pressed)));
        }
    }

    #[inline]
    pub fn reset(&mut self, out: &mut OutBuf) {
        if self.active {
            self.active = false;
            out.push(self.out.event(0));
        }
    }

    #[inline]
    pub const fn is_active(&self) -> bool {
        self.active
    }
}

/// Maps a physical button (`EV_KEY`) to a virtual absolute axis (`EV_ABS`) value.
#[derive(Clone, Debug)]
pub struct BtnToAxis {
    pub out: OutputTarget,
    pub pressed_value: i32,
    pub released_value: i32,
    active: bool,
}

impl BtnToAxis {
    pub const fn new(out: OutputTarget, pressed_value: i32, released_value: i32) -> Self {
        Self {
            out,
            pressed_value,
            released_value,
            active: false,
        }
    }

    #[inline]
    pub fn handle_button(&mut self, pressed: bool, out: &mut OutBuf) {
        if pressed != self.active {
            self.active = pressed;
            let val = if pressed {
                self.pressed_value
            } else {
                self.released_value
            };
            out.push(self.out.event(val));
        }
    }

    #[inline]
    pub fn reset(&mut self, out: &mut OutBuf) {
        if self.active {
            self.active = false;
            out.push(self.out.event(self.released_value));
        }
    }
}

/// Maps a physical button (`EV_KEY`) to virtual relative motion (`EV_REL`).
///
/// Emits `step` immediately on press, and optionally repeats every
/// `repeat_interval_ns` while held.
#[derive(Clone, Debug)]
pub struct BtnToRel {
    pub out: OutputTarget,
    pub step: i32,
    pub repeat_interval_ns: Option<u64>,
    active: bool,
    next_tick_ns: Option<TimestampNs>,
}

impl BtnToRel {
    pub const fn new(out: OutputTarget, step: i32, repeat_interval_ns: Option<u64>) -> Self {
        Self {
            out,
            step,
            repeat_interval_ns,
            active: false,
            next_tick_ns: None,
        }
    }

    #[inline]
    pub fn handle_button(&mut self, pressed: bool, now_ns: TimestampNs, out: &mut OutBuf) {
        if pressed && !self.active {
            self.active = true;
            if self.step != 0 {
                out.push(self.out.event(self.step));
            }
            self.next_tick_ns = self
                .repeat_interval_ns
                .filter(|&iv| iv > 0)
                .map(|iv| now_ns.saturating_add(iv));
        } else if !pressed && self.active {
            self.active = false;
            self.next_tick_ns = None;
        }
    }

    #[inline]
    pub fn on_tick(&mut self, now_ns: TimestampNs, out: &mut OutBuf) {
        if !self.active {
            return;
        }
        if let (Some(deadline), Some(interval)) = (self.next_tick_ns, self.repeat_interval_ns) {
            if now_ns >= deadline {
                if self.step != 0 {
                    out.push(self.out.event(self.step));
                }
                self.next_tick_ns = Some(now_ns.saturating_add(interval));
            }
        }
    }

    #[inline]
    pub const fn next_deadline(&self) -> Option<TimestampNs> {
        self.next_tick_ns
    }

    #[inline]
    pub fn reset(&mut self, _out: &mut OutBuf) {
        self.active = false;
        self.next_tick_ns = None;
    }
}
