//! Axis and pedal translators: `axis_to_axis`, `axis_to_btn`, `axis_to_rel`,
//! `pedal_to_btn`, `pedal_to_numpad`.

use crate::translators::curve::{apply_deadzone, scale_axis, CompiledCurve};
use crate::types::{
    OutBuf, OutputTarget, StateEvent, StateObserver, TimestampNs, DEFAULT_AXIS_MAX,
    DEFAULT_AXIS_MIN,
};

/// Maximum number of discrete throttle bands in `PedalToNumpad`.
pub const MAX_PEDAL_BANDS: usize = 16;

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

/// A single range band `[min, max]` in `PedalToNumpad`.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct PedalBand {
    pub min: f32,
    pub max: f32,
    pub out: OutputTarget,
}

/// Output behavior when entering a new band in `PedalToNumpad`.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum BandMode {
    /// Hold the active band's key while the pedal remains in that band.
    #[default]
    Hold,
    /// Pulse the newly entered band's key for `duration_ns`.
    Pulse { duration_ns: u64 },
}

/// Maps a unipolar pedal (`[0.0, 1.0]`) across up to 16 configurable throttle bands
/// (e.g., discrete numpad 0–9 throttle control) with optional hysteresis.
///
/// The band slice is heap-allocated once at compile time (`Box<[PedalBand]>`) to
/// keep `enum Translator` compact and L1-cache-friendly on the hot path.
#[derive(Clone, Debug)]
pub struct PedalToNumpad {
    bands: Box<[PedalBand]>,
    pub invert: bool,
    pub hysteresis: f32,
    pub mode: BandMode,
    active_band: Option<u8>,
    pulsed_band: Option<u8>,
    pulse_deadline_ns: Option<TimestampNs>,
}

impl PedalToNumpad {
    pub fn new(bands: &[PedalBand], invert: bool, hysteresis: f32, mode: BandMode) -> Self {
        let count = bands.len().min(MAX_PEDAL_BANDS);
        Self {
            bands: bands[..count].to_vec().into_boxed_slice(),
            invert,
            hysteresis: hysteresis.max(0.0),
            mode,
            active_band: None,
            pulsed_band: None,
            pulse_deadline_ns: None,
        }
    }

    #[inline]
    pub fn handle_axis(&mut self, norm: f32, now_ns: TimestampNs, out: &mut OutBuf) {
        let pedal = bipolar_to_pedal(norm, self.invert);

        // Hysteresis check: stay in current band if still within expanded bounds.
        if let Some(cur) = self.active_band {
            let b = self.bands[cur as usize];
            if pedal >= (b.min - self.hysteresis) && pedal <= (b.max + self.hysteresis) {
                return;
            }
        }

        // Find matching band.
        let mut next_band = None;
        for (i, b) in self.bands.iter().enumerate() {
            if pedal >= b.min && pedal <= b.max {
                next_band = Some(i as u8);
                break;
            }
        }

        if next_band == self.active_band {
            return;
        }

        match self.mode {
            BandMode::Hold => {
                if let Some(prev) = self.active_band {
                    out.push(self.bands[prev as usize].out.event(0));
                }
                self.active_band = next_band;
                if let Some(next) = next_band {
                    out.push(self.bands[next as usize].out.event(1));
                }
            }
            BandMode::Pulse { duration_ns } => {
                // Release any still-active pulse from a prior band before pulsing the new one.
                if let Some(prev_pulsed) = self.pulsed_band.take() {
                    out.push(self.bands[prev_pulsed as usize].out.event(0));
                    self.pulse_deadline_ns = None;
                }
                self.active_band = next_band;
                if let Some(next) = next_band {
                    out.push(self.bands[next as usize].out.event(1));
                    self.pulsed_band = Some(next);
                    self.pulse_deadline_ns = Some(now_ns.saturating_add(duration_ns));
                }
            }
        }
    }

    #[inline]
    pub fn on_tick(&mut self, now_ns: TimestampNs, out: &mut OutBuf) {
        if let Some(deadline) = self.pulse_deadline_ns {
            if now_ns >= deadline {
                if let Some(band) = self.pulsed_band.take() {
                    out.push(self.bands[band as usize].out.event(0));
                }
                self.pulse_deadline_ns = None;
            }
        }
    }

    #[inline]
    pub const fn next_deadline(&self) -> Option<TimestampNs> {
        self.pulse_deadline_ns
    }

    #[inline]
    pub fn reset(&mut self, out: &mut OutBuf) {
        match self.mode {
            BandMode::Hold => {
                if let Some(cur) = self.active_band.take() {
                    out.push(self.bands[cur as usize].out.event(0));
                }
            }
            BandMode::Pulse { .. } => {
                if let Some(band) = self.pulsed_band.take() {
                    out.push(self.bands[band as usize].out.event(0));
                }
                self.pulse_deadline_ns = None;
                self.active_band = None;
            }
        }
    }
}
