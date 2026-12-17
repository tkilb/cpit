//! Static-dispatch translator enum and submodules.
//!
//! All v1 translators are compiled directly into Rust as an `enum` (zero
//! `Box<dyn ...>` overhead, zero heap allocations on the hot path).

pub mod axis;
pub mod button;
pub mod curve;
pub mod group;
pub mod stateful;

use crate::translators::axis::{
    AxisToAxis, AxisToBtn, AxisToRel, AxisToSignal, PedalToBtn, PedalToNumpad,
};
use crate::translators::button::{BtnToAxis, BtnToBtn, BtnToRel};
use crate::translators::group::{Chord, CombinedAxis, LayerSwitch, Thumbstick};
use crate::translators::stateful::{Multi, Pulse, Signal, Toggle};
use crate::types::{OutBuf, StateObserver, TimestampNs};

/// Static-dispatch enum of all built-in v1 translators.
#[derive(Clone, Debug)]
pub enum Translator {
    BtnToBtn(BtnToBtn),
    BtnToAxis(BtnToAxis),
    BtnToRel(BtnToRel),
    AxisToAxis(AxisToAxis),
    AxisToBtn(AxisToBtn),
    AxisToSignal(AxisToSignal),
    AxisToRel(AxisToRel),
    PedalToBtn(PedalToBtn),
    PedalToNumpad(PedalToNumpad),
    Toggle(Toggle),
    Pulse(Pulse),
    Multi(Multi),
    Signal(Signal),
    Chord(Chord),
    CombinedAxis(CombinedAxis),
    Thumbstick(Thumbstick),
    LayerSwitch(LayerSwitch),
}

impl Translator {
    /// Processes a button (`EV_KEY`) event.
    ///
    /// Returns `Some((layer_id, active))` if this event toggled a `LayerSwitch`.
    #[inline]
    pub fn handle_button<O: StateObserver + ?Sized>(
        &mut self,
        slot: u8,
        pressed: bool,
        now_ns: TimestampNs,
        out: &mut OutBuf,
        observer: &mut O,
    ) -> Option<(u8, bool)> {
        match self {
            Self::BtnToBtn(t) => t.handle_button(pressed, out),
            Self::BtnToAxis(t) => t.handle_button(pressed, out),
            Self::BtnToRel(t) => t.handle_button(pressed, now_ns, out),
            Self::Toggle(t) => t.handle_button(pressed, out, observer),
            Self::Pulse(t) => t.handle_button(pressed, now_ns, out),
            Self::Multi(t) => t.handle_button(pressed, out),
            Self::Signal(t) => t.handle_button(pressed, observer),
            Self::Chord(t) => t.handle_slot(slot, pressed, out),
            Self::LayerSwitch(t) => return t.handle_button(pressed, observer),
            // Axis-only translators ignore button inputs.
            Self::AxisToAxis(_)
            | Self::AxisToBtn(_)
            | Self::AxisToSignal(_)
            | Self::AxisToRel(_)
            | Self::PedalToBtn(_)
            | Self::PedalToNumpad(_)
            | Self::CombinedAxis(_)
            | Self::Thumbstick(_) => {}
        }
        None
    }

    /// Processes a normalized bipolar axis (`EV_ABS`) event in `[-1.0, 1.0]`.
    #[inline]
    pub fn handle_axis<O: StateObserver + ?Sized>(
        &mut self,
        slot: u8,
        norm: f32,
        now_ns: TimestampNs,
        out: &mut OutBuf,
        observer: &mut O,
    ) {
        match self {
            Self::AxisToAxis(t) => t.handle_axis(norm, out),
            Self::AxisToBtn(t) => t.handle_axis(norm, out),
            Self::AxisToSignal(t) => t.handle_axis(norm, observer),
            Self::AxisToRel(t) => t.handle_axis(norm, now_ns, out),
            Self::PedalToBtn(t) => t.handle_axis(norm, out),
            Self::PedalToNumpad(t) => t.handle_axis(norm, now_ns, out),
            Self::CombinedAxis(t) => t.handle_axis(slot, norm, out),
            Self::Thumbstick(t) => t.handle_axis(slot, norm, out),
            // Button-only translators ignore axis inputs.
            Self::BtnToBtn(_)
            | Self::BtnToAxis(_)
            | Self::BtnToRel(_)
            | Self::Toggle(_)
            | Self::Pulse(_)
            | Self::Multi(_)
            | Self::Signal(_)
            | Self::Chord(_)
            | Self::LayerSwitch(_) => {}
        }
    }

    /// Advances time-driven translators (`Pulse`, `AxisToRel`, `BtnToRel`, `PedalToNumpad` in Pulse mode).
    #[inline]
    pub fn on_tick(&mut self, now_ns: TimestampNs, out: &mut OutBuf) {
        match self {
            Self::BtnToRel(t) => t.on_tick(now_ns, out),
            Self::AxisToRel(t) => t.on_tick(now_ns, out),
            Self::PedalToNumpad(t) => t.on_tick(now_ns, out),
            Self::Pulse(t) => t.on_tick(now_ns, out),
            _ => {}
        }
    }

    /// Returns the next timer deadline (if any) required by this translator.
    #[inline]
    pub const fn next_deadline(&self) -> Option<TimestampNs> {
        match self {
            Self::BtnToRel(t) => t.next_deadline(),
            Self::AxisToRel(t) => t.next_deadline(),
            Self::PedalToNumpad(t) => t.next_deadline(),
            Self::Pulse(t) => t.next_deadline(),
            _ => None,
        }
    }

    /// Clears any currently held virtual outputs and resets internal state.
    ///
    /// Returns `Some(layer_id)` if resetting deactivated an active `LayerSwitch`.
    #[inline]
    pub fn reset<O: StateObserver + ?Sized>(
        &mut self,
        out: &mut OutBuf,
        observer: &mut O,
    ) -> Option<u8> {
        match self {
            Self::BtnToBtn(t) => t.reset(out),
            Self::BtnToAxis(t) => t.reset(out),
            Self::BtnToRel(t) => t.reset(out),
            Self::AxisToAxis(t) => t.reset(out),
            Self::AxisToBtn(t) => t.reset(out),
            Self::AxisToSignal(t) => t.reset(observer),
            Self::AxisToRel(t) => t.reset(out),
            Self::PedalToBtn(t) => t.reset(out),
            Self::PedalToNumpad(t) => t.reset(out),
            Self::Toggle(t) => t.reset(out, observer),
            Self::Pulse(t) => t.reset(out),
            Self::Multi(t) => t.reset(out),
            Self::Signal(t) => t.reset(observer),
            Self::Chord(t) => t.reset(out),
            Self::CombinedAxis(t) => t.reset(out),
            Self::Thumbstick(t) => t.reset(out),
            Self::LayerSwitch(t) => return t.reset(observer),
        }
        None
    }
}
