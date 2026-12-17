//! Group and modifier translators: `chord`, `thumbstick`, `layer`/`shift`.

use crate::translators::axis::bipolar_to_pedal;
use crate::translators::curve::{
    apply_deadzone, apply_unipolar_deadzone, scale_axis, CompiledCurve,
};
use crate::types::{
    OutBuf, OutputTarget, StateEvent, StateObserver, DEFAULT_AXIS_MAX, DEFAULT_AXIS_MIN,
};

/// Maximum number of simultaneous inputs in a `Chord`.
pub const MAX_CHORD_INPUTS: u8 = 8;

/// Multi-button combo translator: emits press only when all `input_count` slots
/// are held simultaneously, and releases as soon as any slot is released.
#[derive(Clone, Debug)]
pub struct Chord {
    pub out: OutputTarget,
    pub input_count: u8,
    held_mask: u8,
    active: bool,
}

impl Chord {
    pub fn new(out: OutputTarget, input_count: u8) -> Self {
        Self {
            out,
            input_count: input_count.clamp(1, MAX_CHORD_INPUTS),
            held_mask: 0,
            active: false,
        }
    }

    #[inline]
    pub fn handle_slot(&mut self, slot: u8, pressed: bool, out: &mut OutBuf) {
        if slot >= self.input_count {
            return;
        }
        let bit = 1u8 << slot;
        if pressed {
            self.held_mask |= bit;
        } else {
            self.held_mask &= !bit;
        }
        let full_mask = if self.input_count == 8 {
            u8::MAX
        } else {
            (1u8 << self.input_count) - 1
        };
        let should_be_active = self.held_mask == full_mask;
        if should_be_active != self.active {
            self.active = should_be_active;
            out.push(self.out.event(i32::from(should_be_active)));
        }
    }

    #[inline]
    pub fn reset(&mut self, out: &mut OutBuf) {
        self.held_mask = 0;
        if self.active {
            self.active = false;
            out.push(self.out.event(0));
        }
    }
}

/// 2-axis thumbstick translator with radial inner/outer deadzone and radial response curve.
///
/// Slot `0` = X axis, Slot `1` = Y axis.
#[derive(Clone, Debug)]
pub struct Thumbstick {
    pub out_x: OutputTarget,
    pub out_y: OutputTarget,
    pub invert_x: bool,
    pub invert_y: bool,
    pub deadzone: f32,
    pub outer_deadzone: f32,
    pub sensitivity: f32,
    pub curve: CompiledCurve,
    pub out_min: i32,
    pub out_max: i32,
    raw_x: f32,
    raw_y: f32,
    last_out_x: i32,
    last_out_y: i32,
    has_emitted: bool,
}

impl Thumbstick {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        out_x: OutputTarget,
        out_y: OutputTarget,
        invert_x: bool,
        invert_y: bool,
        deadzone: f32,
        outer_deadzone: f32,
        sensitivity: f32,
        curve: CompiledCurve,
        out_min: i32,
        out_max: i32,
    ) -> Self {
        let center = scale_axis(0.0, out_min, out_max);
        Self {
            out_x,
            out_y,
            invert_x,
            invert_y,
            deadzone,
            outer_deadzone,
            sensitivity,
            curve,
            out_min,
            out_max,
            raw_x: 0.0,
            raw_y: 0.0,
            last_out_x: center,
            last_out_y: center,
            has_emitted: false,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn with_default_range(
        out_x: OutputTarget,
        out_y: OutputTarget,
        invert_x: bool,
        invert_y: bool,
        deadzone: f32,
        outer_deadzone: f32,
        sensitivity: f32,
        curve: CompiledCurve,
    ) -> Self {
        Self::new(
            out_x,
            out_y,
            invert_x,
            invert_y,
            deadzone,
            outer_deadzone,
            sensitivity,
            curve,
            DEFAULT_AXIS_MIN,
            DEFAULT_AXIS_MAX,
        )
    }

    #[inline]
    pub fn handle_axis(&mut self, slot: u8, norm: f32, out: &mut OutBuf) {
        match slot {
            0 => self.raw_x = if self.invert_x { -norm } else { norm },
            1 => self.raw_y = if self.invert_y { -norm } else { norm },
            _ => return,
        }

        let r = (self.raw_x * self.raw_x + self.raw_y * self.raw_y).sqrt();
        let (out_nx, out_ny) = if r <= f32::EPSILON {
            (0.0, 0.0)
        } else {
            let r_dz = apply_unipolar_deadzone(r.min(1.0), self.deadzone, self.outer_deadzone);
            if r_dz == 0.0 {
                (0.0, 0.0)
            } else {
                let r_curved = (self.curve.eval_magnitude(r_dz) * self.sensitivity).min(1.0);
                let scale = r_curved / r;
                (
                    (self.raw_x * scale).clamp(-1.0, 1.0),
                    (self.raw_y * scale).clamp(-1.0, 1.0),
                )
            }
        };

        let sx = scale_axis(out_nx, self.out_min, self.out_max);
        let sy = scale_axis(out_ny, self.out_min, self.out_max);

        if !self.has_emitted || sx != self.last_out_x {
            self.last_out_x = sx;
            out.push(self.out_x.event(sx));
        }
        if !self.has_emitted || sy != self.last_out_y {
            self.last_out_y = sy;
            out.push(self.out_y.event(sy));
        }
        self.has_emitted = true;
    }

    #[inline]
    pub fn reset(&mut self, out: &mut OutBuf) {
        let center = scale_axis(0.0, self.out_min, self.out_max);
        self.raw_x = 0.0;
        self.raw_y = 0.0;
        if self.has_emitted {
            if self.last_out_x != center {
                self.last_out_x = center;
                out.push(self.out_x.event(center));
            }
            if self.last_out_y != center {
                self.last_out_y = center;
                out.push(self.out_y.event(center));
            }
        }
        self.has_emitted = false;
    }
}

/// Hold-to-shift modifier that activates a profile layer (for binding overrides
/// and on-the-fly response curve switching).
#[derive(Clone, Debug)]
pub struct LayerSwitch {
    pub layer_id: u8,
    pub name: Option<String>,
    active: bool,
}

impl LayerSwitch {
    pub fn new(layer_id: u8, name: Option<String>) -> Self {
        Self {
            layer_id,
            name,
            active: false,
        }
    }

    /// Updates layer switch state. Returns `Some((layer_id, active))` if state changed.
    #[inline]
    pub fn handle_button<O: StateObserver + ?Sized>(
        &mut self,
        pressed: bool,
        observer: &mut O,
    ) -> Option<(u8, bool)> {
        if pressed != self.active {
            self.active = pressed;
            if let Some(name) = self.name.as_deref() {
                observer.on_state_event(StateEvent::LayerChanged {
                    name,
                    active: pressed,
                });
            }
            Some((self.layer_id, pressed))
        } else {
            None
        }
    }

    /// Resets the switch state. Returns `Some(layer_id)` if it was active.
    #[inline]
    pub fn reset<O: StateObserver + ?Sized>(&mut self, observer: &mut O) -> Option<u8> {
        if self.active {
            self.active = false;
            if let Some(name) = self.name.as_deref() {
                observer.on_state_event(StateEvent::LayerChanged {
                    name,
                    active: false,
                });
            }
            Some(self.layer_id)
        } else {
            None
        }
    }

    #[inline]
    pub const fn is_active(&self) -> bool {
        self.active
    }
}

/// Combines two unipolar pedal/trigger axes into a single bipolar output axis
/// (`pos - neg` in `[-1.0, 1.0]`), e.g. dual sim pedals -> rudder (`ABS_RZ`).
///
/// Slot `0` = negative-direction axis (`neg`), Slot `1` = positive-direction axis (`pos`).
#[derive(Clone, Debug)]
pub struct CombinedAxis {
    pub out: OutputTarget,
    pub invert: bool,
    pub invert_neg: bool,
    pub invert_pos: bool,
    pub deadzone: f32,
    pub outer_deadzone: f32,
    pub sensitivity: f32,
    pub curve: CompiledCurve,
    pub out_min: i32,
    pub out_max: i32,
    neg_pedal: f32,
    pos_pedal: f32,
    last_out: i32,
    has_emitted: bool,
}

impl CombinedAxis {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        out: OutputTarget,
        invert: bool,
        invert_neg: bool,
        invert_pos: bool,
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
            invert_neg,
            invert_pos,
            deadzone,
            outer_deadzone,
            sensitivity,
            curve,
            out_min,
            out_max,
            neg_pedal: 0.0,
            pos_pedal: 0.0,
            last_out: scale_axis(0.0, out_min, out_max),
            has_emitted: false,
        }
    }

    #[inline]
    pub fn handle_axis(&mut self, slot: u8, norm: f32, out: &mut OutBuf) {
        match slot {
            0 => self.neg_pedal = bipolar_to_pedal(norm, self.invert_neg),
            1 => self.pos_pedal = bipolar_to_pedal(norm, self.invert_pos),
            _ => return,
        }

        let mut combined = (self.pos_pedal - self.neg_pedal).clamp(-1.0, 1.0);
        if self.invert {
            combined = -combined;
        }
        let dz = apply_deadzone(combined, self.deadzone, self.outer_deadzone);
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
        self.neg_pedal = 0.0;
        self.pos_pedal = 0.0;
        if self.has_emitted && self.last_out != center {
            self.last_out = center;
            out.push(self.out.event(center));
        }
        self.has_emitted = false;
    }
}
