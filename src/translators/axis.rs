//! Axis and pedal translators: `axis_to_axis`, `axis_to_btn`, `axis_to_signal`,
//! `axis_to_rel`, `pedal_to_btn`.

use crate::translators::curve::{apply_deadzone, scale_axis, CompiledCurve};
use crate::types::{
    OutBuf, OutputTarget, StateEvent, StateObserver, TimestampNs, DEFAULT_AXIS_MAX,
    DEFAULT_AXIS_MIN,
};

/// Maps a normalized bipolar axis (`[-1.0, 1.0]`) to a virtual absolute axis (`EV_ABS`)
/// with inversion, inner/outer deadzones, response curve, and sensitivity.
#[derive(Clone, Debug)]
pub struct AxisToAxis {
    pub out: OutputTarget,
    pub invert: bool,
    pub deadzone: f32,
    pub outer_deadzone: f32,
    pub sensitivity: f32,
    pub curve: CompiledCurve,
    pub out_min: i32,
    pub out_max: i32,
    last_out: i32,
    has_emitted: bool,
}

impl AxisToAxis {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        out: OutputTarget,
        invert: bool,
        deadzone: f32,
        outer_deadzone: f32,
        sensitivity: f32,
        curve: CompiledCurve,
        out_min: i32,
        out_max: i32,
    ) -> Self {
        Self {
            out,
            invert,
            deadzone,
            outer_deadzone,
            sensitivity,
            curve,
            out_min,
            out_max,
            last_out: scale_axis(0.0, out_min, out_max),
            has_emitted: false,
        }
    }

    pub fn with_default_range(
        out: OutputTarget,
        invert: bool,
        deadzone: f32,
        outer_deadzone: f32,
        sensitivity: f32,
        curve: CompiledCurve,
    ) -> Self {
        Self::new(
            out,
            invert,
            deadzone,
            outer_deadzone,
            sensitivity,
            curve,
            DEFAULT_AXIS_MIN,
            DEFAULT_AXIS_MAX,
        )
    }

    #[inline]
    pub fn handle_axis(&mut self, norm: f32, out: &mut OutBuf) {
        let x = if self.invert { -norm } else { norm };
        let dz = apply_deadzone(x, self.deadzone, self.outer_deadzone);
        let curved = self.curve.eval(dz) * self.sensitivity;
        let scaled = scale_axis(curved, self.out_min, self.out_max);
        if !self.has_emitted || scaled != self.last_out {
            self.last_out = scaled;
            self.has_emitted = true;
            out.push(self.out.event(scaled));
        }
    }

    #[inline]
    pub fn reset(&mut self, out: &mut OutBuf) {
        let center = scale_axis(0.0, self.out_min, self.out_max);
        if self.has_emitted && self.last_out != center {
            self.last_out = center;
            out.push(self.out.event(center));
        }
        self.has_emitted = false;
    }
}

/// Direction for threshold-based axis-to-button activation.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum ThresholdDirection {
    /// Active when axis >= threshold.
    #[default]
    Positive,
    /// Active when axis <= -threshold.
    Negative,
    /// Active when |axis| >= threshold.
    Both,
}

/// Maps a normalized bipolar axis (`[-1.0, 1.0]`) to a virtual button/key when
/// crossing a threshold.
#[derive(Clone, Debug)]
pub struct AxisToBtn {
    pub out: OutputTarget,
    pub threshold: f32,
    pub invert: bool,
    pub direction: ThresholdDirection,
    active: bool,
}

impl AxisToBtn {
    pub const fn new(
        out: OutputTarget,
        threshold: f32,
        invert: bool,
        direction: ThresholdDirection,
    ) -> Self {
        Self {
            out,
            threshold,
            invert,
            direction,
            active: false,
        }
    }

    #[inline]
    pub fn handle_axis(&mut self, norm: f32, out: &mut OutBuf) {
        let x = if self.invert { -norm } else { norm };
        let pressed = match self.direction {
            ThresholdDirection::Positive => x >= self.threshold,
            ThresholdDirection::Negative => x <= -self.threshold,
            ThresholdDirection::Both => x.abs() >= self.threshold,
        };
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
}

/// Maps a normalized bipolar axis (`[-1.0, 1.0]`) to a discrete telemetry signal
/// (`StateEvent::Signal`) when crossing a threshold, with zero heap allocations
/// on the hot path and zero virtual `uinput` output.
#[derive(Clone, Debug)]
pub struct AxisToSignal {
    pub name: String,
    pub threshold: f32,
    pub invert: bool,
    pub direction: ThresholdDirection,
    active: bool,
}

impl AxisToSignal {
    pub fn new(
        name: impl Into<String>,
        threshold: f32,
        invert: bool,
        direction: ThresholdDirection,
    ) -> Self {
        Self {
            name: name.into(),
            threshold,
            invert,
            direction,
            active: false,
        }
    }

    #[inline]
    pub fn handle_axis<O: StateObserver + ?Sized>(&mut self, norm: f32, observer: &mut O) {
        let x = if self.invert { -norm } else { norm };
        let pressed = match self.direction {
            ThresholdDirection::Positive => x >= self.threshold,
            ThresholdDirection::Negative => x <= -self.threshold,
            ThresholdDirection::Both => x.abs() >= self.threshold,
        };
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
}

/// Maps a normalized bipolar axis (`[-1.0, 1.0]`) to periodic virtual relative
/// events (`EV_REL`), e.g. stick-to-mouse look with deadzones and response curves.
#[derive(Clone, Debug)]
pub struct AxisToRel {
    pub out: OutputTarget,
    pub invert: bool,
    pub deadzone: f32,
    pub outer_deadzone: f32,
    pub sensitivity: f32,
    pub curve: CompiledCurve,
    pub tick_interval_ns: u64,
    current_rate: f32,
    residual: f32,
    next_tick_ns: Option<TimestampNs>,
}

impl AxisToRel {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        out: OutputTarget,
        invert: bool,
        deadzone: f32,
        outer_deadzone: f32,
        sensitivity: f32,
        curve: CompiledCurve,
        tick_interval_ns: u64,
    ) -> Self {
        Self {
            out,
            invert,
            deadzone,
            outer_deadzone,
            sensitivity,
            curve,
            tick_interval_ns,
            current_rate: 0.0,
            residual: 0.0,
            next_tick_ns: None,
        }
    }

    #[inline]
    pub fn handle_axis(&mut self, norm: f32, now_ns: TimestampNs, out: &mut OutBuf) {
        let x = if self.invert { -norm } else { norm };
        let dz = apply_deadzone(x, self.deadzone, self.outer_deadzone);
        if dz == 0.0 {
            self.current_rate = 0.0;
            self.residual = 0.0;
            self.next_tick_ns = None;
            return;
        }
        let was_idle = self.next_tick_ns.is_none();
        self.current_rate = self.curve.eval(dz) * self.sensitivity;
        if was_idle {
            self.emit_step(out);
            if self.tick_interval_ns > 0 {
                self.next_tick_ns = Some(now_ns.saturating_add(self.tick_interval_ns));
            }
        }
    }

    #[inline]
    pub fn on_tick(&mut self, now_ns: TimestampNs, out: &mut OutBuf) {
        if let Some(deadline) = self.next_tick_ns {
            if now_ns >= deadline && self.current_rate != 0.0 {
                self.emit_step(out);
                if self.tick_interval_ns > 0 {
                    self.next_tick_ns = Some(now_ns.saturating_add(self.tick_interval_ns));
                } else {
                    self.next_tick_ns = None;
                }
            }
        }
    }

    #[inline]
    fn emit_step(&mut self, out: &mut OutBuf) {
        let total = self.current_rate + self.residual;
        let whole = total.trunc() as i32;
        self.residual = total - (whole as f32);
        if whole != 0 {
            out.push(self.out.event(whole));
        }
    }

    #[inline]
    pub const fn next_deadline(&self) -> Option<TimestampNs> {
        self.next_tick_ns
    }

    #[inline]
    pub fn reset(&mut self, _out: &mut OutBuf) {
        self.current_rate = 0.0;
        self.residual = 0.0;
        self.next_tick_ns = None;
    }
}

/// Converts a bipolar normalized value `[-1.0, 1.0]` to a unipolar pedal position `[0.0, 1.0]`.
#[inline]
pub fn bipolar_to_pedal(norm: f32, invert: bool) -> f32 {
    let x = if invert { -norm } else { norm };
    ((x + 1.0) * 0.5).clamp(0.0, 1.0)
}

/// Maps a unipolar pedal axis (`[0.0, 1.0]`) to a virtual button/key.
#[derive(Clone, Debug)]
pub struct PedalToBtn {
    pub out: OutputTarget,
    pub threshold: f32,
    pub invert: bool,
    active: bool,
}

impl PedalToBtn {
    pub const fn new(out: OutputTarget, threshold: f32, invert: bool) -> Self {
        Self {
            out,
            threshold,
            invert,
            active: false,
        }
    }

    #[inline]
    pub fn handle_axis(&mut self, norm: f32, out: &mut OutBuf) {
        let pedal = bipolar_to_pedal(norm, self.invert);
        let pressed = pedal >= self.threshold;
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
}
