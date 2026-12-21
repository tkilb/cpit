//! Unit tests for core types, response curves, all v1 translators,
//! and the flat `CompiledProfile` compiler (100% hardware-free).

use cpit::compiler::{compile, CompileError, CompiledProfile};
use cpit::config::ir::{
    AxisCalibrationIr, DeviceConfigIr, DeviceOverrideIr, InputSourceIr, MappingIr, ProfileConfigIr,
    TranslatorSpec,
};
use cpit::event_codes::*;
use cpit::translators::axis::{AxisToAxis, AxisToBtn, AxisToRel, PedalToBtn, ThresholdDirection};
use cpit::translators::button::{BtnToAxis, BtnToBtn, BtnToRel};
use cpit::translators::curve::{apply_deadzone, CompiledCurve, CurveError, CurveSpec};
use cpit::translators::group::{Chord, CombinedAxis, Thumbstick};
use cpit::translators::stateful::{DoubleTap, Multi, Pulse, Toggle};
use cpit::types::{
    AxisCalibration, InputEvent, NoopObserver, OutBuf, OutputEvent, OutputTarget, StateEvent,
    StateObserver, VirtualDeviceKind, VirtualDevicesConfig, DEFAULT_AXIS_MAX, DEFAULT_AXIS_MIN,
};

#[derive(Default)]
struct RecordingObserver {
    events: Vec<(String, bool)>,
}

impl StateObserver for RecordingObserver {
    fn on_state_event(&mut self, event: StateEvent<'_>) {
        match event {
            StateEvent::ToggleChanged { name, active } => {
                self.events.push((format!("toggle:{name}"), active));
            }
            StateEvent::LayerChanged { name, active } => {
                self.events.push((format!("layer:{name}"), active));
            }
            StateEvent::Signal { name, active } => {
                self.events.push((format!("signal:{name}"), active));
            }
            StateEvent::ProfileChanged { name } => {
                self.events.push((format!("profile:{name}"), true));
            }
            StateEvent::DeviceGrabChanged { device_id, grabbed } => {
                self.events.push((format!("grab:{device_id}"), grabbed));
            }
        }
    }
}

fn key_target(code: u16) -> OutputTarget {
    OutputTarget::new(VirtualDeviceKind::VKeyboard, EV_KEY, code)
}

fn joy_btn(code: u16) -> OutputTarget {
    OutputTarget::new(VirtualDeviceKind::VJoystick, EV_KEY, code)
}

fn joy_axis(code: u16) -> OutputTarget {
    OutputTarget::new(VirtualDeviceKind::VJoystick, EV_ABS, code)
}

fn mouse_rel(code: u16) -> OutputTarget {
    OutputTarget::new(VirtualDeviceKind::VMouse, EV_REL, code)
}

// ---------------------------------------------------------------------------
// Core Types & OutBuf
// ---------------------------------------------------------------------------

#[test]
fn outbuf_fixed_capacity_does_not_panic_on_overflow() {
    let mut buf: OutBuf<2> = OutBuf::new();
    let ev = OutputEvent::new(VirtualDeviceKind::VKeyboard, EV_KEY, KEY_SPACE, 1);
    buf.push(ev);
    buf.push(ev);
    assert_eq!(buf.len(), 2);
    assert!(!buf.overflowed());

    buf.push(ev);
    assert_eq!(buf.len(), 2);
    assert!(buf.overflowed());

    buf.clear();
    assert!(buf.is_empty());
    assert!(!buf.overflowed());
}

#[test]
fn axis_calibration_normalizes_and_inverts() {
    // G920-style hardware-inverted pedal: 255 = released, 0 = fully pressed.
    let pedal_cal = AxisCalibration::new(0, 255, true);
    assert!((pedal_cal.normalize(255) - (-1.0)).abs() < 1e-5);
    assert!((pedal_cal.normalize(0) - 1.0).abs() < 1e-5);

    // Standard signed stick.
    let stick_cal = AxisCalibration::new(-32767, 32767, false);
    assert!((stick_cal.normalize(0)).abs() < 1e-5);
    assert!((stick_cal.normalize(32767) - 1.0).abs() < 1e-5);
    assert!((stick_cal.normalize(-32767) - (-1.0)).abs() < 1e-5);
}

// ---------------------------------------------------------------------------
// Response Curves & Deadzone Math
// ---------------------------------------------------------------------------

#[test]
fn deadzone_inner_outer_boundaries() {
    assert_eq!(apply_deadzone(0.0, 0.1, 0.9), 0.0);
    assert_eq!(apply_deadzone(0.1, 0.1, 0.9), 0.0);
    assert_eq!(apply_deadzone(-0.1, 0.1, 0.9), 0.0);
    assert_eq!(apply_deadzone(0.9, 0.1, 0.9), 1.0);
    assert_eq!(apply_deadzone(-0.95, 0.1, 0.9), -1.0);
    // Midpoint of [0.1, 0.9] is 0.5 -> 0.5
    assert!((apply_deadzone(0.5, 0.1, 0.9) - 0.5).abs() < 1e-5);
    assert!((apply_deadzone(-0.5, 0.1, 0.9) - (-0.5)).abs() < 1e-5);
}

#[test]
fn response_curves_exponent_cubic_and_piecewise() {
    // Exponent gamma = 2.0: 0.5^2 = 0.25, sign preserved.
    let exp = CompiledCurve::compile(&CurveSpec::Exponent(2.0)).unwrap();
    assert!((exp.eval(0.5) - 0.25).abs() < 1e-3);
    assert!((exp.eval(-0.5) - (-0.25)).abs() < 1e-3);
    assert!((exp.eval(1.0) - 1.0).abs() < 1e-5);

    // Cubic a = 0.5: 0.5 * 0.5^3 + 0.5 * 0.5 = 0.0625 + 0.25 = 0.3125.
    let cubic = CompiledCurve::compile(&CurveSpec::Cubic(0.5)).unwrap();
    assert!((cubic.eval(0.5) - 0.3125).abs() < 1e-5);
    assert!((cubic.eval(-0.5) - (-0.3125)).abs() < 1e-5);

    // Piecewise symmetric.
    let pw_sym = CompiledCurve::compile(&CurveSpec::PiecewiseSymmetric(vec![
        (0.0, 0.0),
        (0.5, 0.2),
        (1.0, 1.0),
    ]))
    .unwrap();
    assert!((pw_sym.eval(0.5) - 0.2).abs() < 1e-3);
    assert!((pw_sym.eval(-0.5) - (-0.2)).abs() < 1e-3);
    assert!((pw_sym.eval(0.75) - 0.6).abs() < 1e-2);

    // Piecewise asymmetric.
    let pw_asym = CompiledCurve::compile(&CurveSpec::PiecewiseAsymmetric(vec![
        (-1.0, -0.5),
        (0.0, 0.0),
        (1.0, 1.0),
    ]))
    .unwrap();
    assert!((pw_asym.eval(-1.0) - (-0.5)).abs() < 1e-3);
    assert!((pw_asym.eval(1.0) - 1.0).abs() < 1e-3);

    // Validation errors.
    assert_eq!(
        CompiledCurve::compile(&CurveSpec::Exponent(0.0)),
        Err(CurveError::InvalidExponent)
    );
    assert_eq!(
        CompiledCurve::compile(&CurveSpec::Cubic(1.5)),
        Err(CurveError::InvalidCubicWeight)
    );
    assert_eq!(
        CompiledCurve::compile(&CurveSpec::PiecewiseSymmetric(vec![(0.5, 0.5), (0.5, 0.6)])),
        Err(CurveError::NonMonotonicControlPoints)
    );
}

// ---------------------------------------------------------------------------
// Button Translators
// ---------------------------------------------------------------------------

#[test]
fn btn_to_btn_press_release_and_reset() {
    let mut t = BtnToBtn::new(key_target(KEY_SPACE));
    let mut out = OutBuf::new();

    t.handle_button(true, &mut out);
    t.handle_button(true, &mut out); // duplicate press suppressed
    assert_eq!(out.as_slice(), &[key_target(KEY_SPACE).event(1)]);

    out.clear();
    t.reset(&mut out);
    assert_eq!(out.as_slice(), &[key_target(KEY_SPACE).event(0)]);

    out.clear();
    t.reset(&mut out); // already released -> no duplicate event
    assert!(out.is_empty());
}

#[test]
fn btn_to_axis_press_and_reset() {
    let mut t = BtnToAxis::new(joy_axis(ABS_Z), 32767, -32767);
    let mut out = OutBuf::new();

    t.handle_button(true, &mut out);
    assert_eq!(out.as_slice(), &[joy_axis(ABS_Z).event(32767)]);

    out.clear();
    t.reset(&mut out);
    assert_eq!(out.as_slice(), &[joy_axis(ABS_Z).event(-32767)]);
}

#[test]
fn btn_to_rel_immediate_and_repeat_ticks() {
    let mut t = BtnToRel::new(mouse_rel(REL_WHEEL), 1, Some(10_000_000));
    let mut out = OutBuf::new();

    t.handle_button(true, 100, &mut out);
    assert_eq!(out.as_slice(), &[mouse_rel(REL_WHEEL).event(1)]);
    assert_eq!(t.next_deadline(), Some(10_000_100));

    out.clear();
    t.on_tick(5_000_000, &mut out);
    assert!(out.is_empty());

    t.on_tick(10_000_100, &mut out);
    assert_eq!(out.as_slice(), &[mouse_rel(REL_WHEEL).event(1)]);
    assert_eq!(t.next_deadline(), Some(20_000_100));

    out.clear();
    t.reset(&mut out);
    assert_eq!(t.next_deadline(), None);
}

// ---------------------------------------------------------------------------
// Axis & Pedal Translators
// ---------------------------------------------------------------------------

#[test]
fn axis_to_axis_invert_deadzone_curve_and_reset() {
    let curve = CompiledCurve::compile(&CurveSpec::Exponent(2.0)).unwrap();
    let mut t = AxisToAxis::with_default_range(joy_axis(ABS_X), true, 0.1, 0.9, 1.0, curve);
    let mut out = OutBuf::new();

    // Inside deadzone -> 0
    t.handle_axis(0.05, &mut out);
    assert_eq!(out.as_slice(), &[joy_axis(ABS_X).event(0)]);

    // Midpoint (0.5) inverted -> -0.5, squared -> -0.25 -> ~ -8192
    out.clear();
    t.handle_axis(0.5, &mut out);
    assert_eq!(out.len(), 1);
    assert!((out.as_slice()[0].value - (-8192)).abs() <= 5);

    // Reset returns axis to center (0).
    out.clear();
    t.reset(&mut out);
    assert_eq!(out.as_slice(), &[joy_axis(ABS_X).event(0)]);
}

#[test]
fn axis_to_btn_positive_negative_and_reset() {
    let mut t = AxisToBtn::new(key_target(KEY_W), 0.5, false, ThresholdDirection::Negative);
    let mut out = OutBuf::new();

    t.handle_axis(-0.4, &mut out);
    assert!(out.is_empty());

    t.handle_axis(-0.6, &mut out);
    assert_eq!(out.as_slice(), &[key_target(KEY_W).event(1)]);

    out.clear();
    t.reset(&mut out);
    assert_eq!(out.as_slice(), &[key_target(KEY_W).event(0)]);
}

#[test]
fn axis_to_rel_emits_on_deflection_and_ticks() {
    let mut t = AxisToRel::new(
        mouse_rel(REL_X),
        false,
        0.1,
        1.0,
        10.0,
        CompiledCurve::Linear,
        8_000_000,
    );
    let mut out = OutBuf::new();

    t.handle_axis(1.0, 1_000, &mut out);
    assert_eq!(out.as_slice(), &[mouse_rel(REL_X).event(10)]);
    assert_eq!(t.next_deadline(), Some(8_001_000));

    out.clear();
    t.on_tick(8_001_000, &mut out);
    assert_eq!(out.as_slice(), &[mouse_rel(REL_X).event(10)]);

    // Return to deadzone cancels timer.
    out.clear();
    t.handle_axis(0.05, 9_000_000, &mut out);
    assert!(out.is_empty());
    assert_eq!(t.next_deadline(), None);
}

#[test]
fn pedal_to_btn_threshold_and_reset() {
    let mut pb = PedalToBtn::new(key_target(KEY_SPACE), 0.5, false);
    let mut out = OutBuf::new();
    // norm = -1.0 -> pedal 0.0; norm = 0.0 -> pedal 0.5 (threshold reached!)
    pb.handle_axis(-0.5, &mut out);
    assert!(out.is_empty());
    pb.handle_axis(0.0, &mut out);
    assert_eq!(out.as_slice(), &[key_target(KEY_SPACE).event(1)]);
    out.clear();
    pb.reset(&mut out);
    assert_eq!(out.as_slice(), &[key_target(KEY_SPACE).event(0)]);
}

// ---------------------------------------------------------------------------
// Stateful & Group Translators
// ---------------------------------------------------------------------------

#[test]
fn toggle_pulse_and_multi_with_observer_and_reset() {
    let mut obs = RecordingObserver::default();
    let mut out = OutBuf::new();

    // Toggle
    let mut toggle = Toggle::new(joy_btn(BTN_TRIGGER), Some("fire_lock".into()));
    toggle.handle_button(true, &mut out, &mut obs);
    toggle.handle_button(false, &mut out, &mut obs);
    assert_eq!(out.as_slice(), &[joy_btn(BTN_TRIGGER).event(1)]);
    assert_eq!(obs.events, vec![("toggle:fire_lock".to_string(), true)]);

    out.clear();
    toggle.reset(&mut out, &mut obs);
    assert_eq!(out.as_slice(), &[joy_btn(BTN_TRIGGER).event(0)]);
    assert_eq!(
        obs.events,
        vec![
            ("toggle:fire_lock".to_string(), true),
            ("toggle:fire_lock".to_string(), false)
        ]
    );

    // Pulse
    let mut pulse = Pulse::new(key_target(KEY_R), 25_000_000);
    out.clear();
    pulse.handle_button(true, 100, &mut out);
    assert_eq!(out.as_slice(), &[key_target(KEY_R).event(1)]);
    assert_eq!(pulse.next_deadline(), Some(25_000_100));

    out.clear();
    pulse.on_tick(25_000_100, &mut out);
    assert_eq!(out.as_slice(), &[key_target(KEY_R).event(0)]);
    assert_eq!(pulse.next_deadline(), None);

    // Release physical button, then start a second pulse and reset mid-flight.
    pulse.handle_button(false, 26_000_000, &mut out);
    out.clear();
    pulse.handle_button(true, 30_000_000, &mut out);
    assert_eq!(out.as_slice(), &[key_target(KEY_R).event(1)]);
    out.clear();
    pulse.reset(&mut out);
    assert_eq!(out.as_slice(), &[key_target(KEY_R).event(0)]);
    assert_eq!(pulse.next_deadline(), None);

    // Multi
    let mut multi = Multi::new(&[key_target(KEY_LEFTSHIFT), key_target(KEY_W)]);
    out.clear();
    multi.handle_button(true, &mut out);
    assert_eq!(
        out.as_slice(),
        &[
            key_target(KEY_LEFTSHIFT).event(1),
            key_target(KEY_W).event(1)
        ]
    );
    out.clear();
    multi.reset(&mut out);
    assert_eq!(
        out.as_slice(),
        &[
            key_target(KEY_LEFTSHIFT).event(0),
            key_target(KEY_W).event(0)
        ]
    );
}

#[test]
fn double_tap_requires_second_press_inside_window() {
    let window = 400_000_000;
    let mut dt = DoubleTap::new(key_target(KEY_E), window);
    let mut out = OutBuf::new();

    // A single press (and its release) emits nothing.
    dt.handle_button(true, 1_000, &mut out);
    dt.handle_button(false, 50_000_000, &mut out);
    assert!(out.as_slice().is_empty());

    // Second press inside the window activates; output follows the button.
    dt.handle_button(true, 100_000_000, &mut out);
    assert_eq!(out.as_slice(), &[key_target(KEY_E).event(1)]);
    out.clear();
    dt.handle_button(true, 150_000_000, &mut out); // repeated level, no new edge
    assert!(out.as_slice().is_empty());
    dt.handle_button(false, 200_000_000, &mut out);
    assert_eq!(out.as_slice(), &[key_target(KEY_E).event(0)]);

    // Sequence is consumed: the next press only re-arms.
    out.clear();
    dt.handle_button(true, 250_000_000, &mut out);
    dt.handle_button(false, 260_000_000, &mut out);
    assert!(out.as_slice().is_empty());

    // Second press exactly at the window edge still counts.
    dt.handle_button(true, 250_000_000 + window, &mut out);
    assert_eq!(out.as_slice(), &[key_target(KEY_E).event(1)]);
    dt.handle_button(false, 250_000_000 + window + 1, &mut out);
    out.clear();

    // Second press after the window re-arms instead of firing...
    dt.handle_button(true, 2_000_000_000, &mut out);
    dt.handle_button(false, 2_010_000_000, &mut out);
    dt.handle_button(true, 2_000_000_000 + window + 1, &mut out);
    dt.handle_button(false, 2_500_000_000, &mut out);
    assert!(out.as_slice().is_empty());
    // ...and that late press is itself the new first tap.
    dt.handle_button(true, 2_600_000_000, &mut out);
    assert_eq!(out.as_slice(), &[key_target(KEY_E).event(1)]);
}

#[test]
fn double_tap_reset_clears_output_and_armed_window() {
    let mut dt = DoubleTap::new(key_target(KEY_E), 400_000_000);
    let mut out = OutBuf::new();

    dt.handle_button(true, 0, &mut out);
    dt.handle_button(false, 10, &mut out);
    dt.handle_button(true, 20, &mut out);
    assert_eq!(out.as_slice(), &[key_target(KEY_E).event(1)]);

    out.clear();
    dt.reset(&mut out);
    assert_eq!(out.as_slice(), &[key_target(KEY_E).event(0)]);

    // Reset also disarms: the next press is a fresh first tap.
    out.clear();
    dt.handle_button(false, 30, &mut out);
    dt.handle_button(true, 40, &mut out);
    assert!(out.as_slice().is_empty());
    dt.reset(&mut out);
    dt.handle_button(true, 50, &mut out);
    assert!(out.as_slice().is_empty());
}

#[test]
fn chord_and_thumbstick_radial_deadzone_and_curve() {
    let mut out = OutBuf::new();

    // Chord of 2 buttons
    let mut chord = Chord::new(key_target(KEY_ESC), 2);
    chord.handle_slot(0, true, &mut out);
    assert!(out.is_empty());
    chord.handle_slot(1, true, &mut out);
    assert_eq!(out.as_slice(), &[key_target(KEY_ESC).event(1)]);

    out.clear();
    chord.handle_slot(0, false, &mut out);
    assert_eq!(out.as_slice(), &[key_target(KEY_ESC).event(0)]);

    // Thumbstick with radial deadzone 0.2 and exponent curve 2.0
    let curve = CompiledCurve::compile(&CurveSpec::Exponent(2.0)).unwrap();
    let mut stick = Thumbstick::with_default_range(
        joy_axis(ABS_X),
        joy_axis(ABS_Y),
        false,
        false,
        0.2,
        1.0,
        1.0,
        curve,
    );

    // Diagonal inside radial deadzone: (0.1, 0.1) -> r = 0.1414 < 0.2 -> (0, 0)
    out.clear();
    stick.handle_axis(0, 0.1, &mut out);
    stick.handle_axis(1, 0.1, &mut out);
    assert_eq!(
        out.as_slice(),
        &[joy_axis(ABS_X).event(0), joy_axis(ABS_Y).event(0)]
    );

    // Full deflection along X: first move Y back to 0.0, then X to 1.0 -> (32767, 0).
    out.clear();
    stick.handle_axis(1, 0.0, &mut out);
    stick.handle_axis(0, 1.0, &mut out);
    assert_eq!(out.as_slice(), &[joy_axis(ABS_X).event(32767)]);

    // Reset clears X back to 0.
    out.clear();
    stick.reset(&mut out);
    assert_eq!(out.as_slice(), &[joy_axis(ABS_X).event(0)]);
}

#[test]
fn combined_axis_merges_two_pedals_with_deadzone_invert_and_reset() {
    let mut out = OutBuf::new();
    let mut rudder = CombinedAxis::new(
        joy_axis(ABS_RZ),
        false,
        false,
        false,
        0.05,
        1.0,
        1.0,
        CompiledCurve::Linear,
        DEFAULT_AXIS_MIN,
        DEFAULT_AXIS_MAX,
    );

    // Both pedals released (-1.0 raw norm -> 0.0 pedal): center 0.
    rudder.handle_axis(0, -1.0, &mut out);
    rudder.handle_axis(1, -1.0, &mut out);
    assert_eq!(out.as_slice(), &[joy_axis(ABS_RZ).event(0)]);

    // Full left pedal (slot 0 -> +1.0 raw norm -> 1.0 pedal): -32767.
    out.clear();
    rudder.handle_axis(0, 1.0, &mut out);
    assert_eq!(out.as_slice(), &[joy_axis(ABS_RZ).event(-32767)]);

    // Full right pedal too (both pressed -> 1.0 - 1.0 = 0.0): cancels to 0.
    out.clear();
    rudder.handle_axis(1, 1.0, &mut out);
    assert_eq!(out.as_slice(), &[joy_axis(ABS_RZ).event(0)]);

    // Release left pedal while right stays pressed: +32767.
    out.clear();
    rudder.handle_axis(0, -1.0, &mut out);
    assert_eq!(out.as_slice(), &[joy_axis(ABS_RZ).event(32767)]);

    // Reset centers rudder to 0.
    out.clear();
    rudder.reset(&mut out);
    assert_eq!(out.as_slice(), &[joy_axis(ABS_RZ).event(0)]);
}

// ---------------------------------------------------------------------------
// Compiler & Flat CompiledProfile Integration Tests
// ---------------------------------------------------------------------------

#[test]
fn compiled_profile_device_and_translator_invert_composition() {
    let mut g920 = DeviceConfigIr::new("g920");
    g920.axes.insert(
        ABS_Y,
        AxisCalibrationIr {
            min: Some(0),
            max: Some(255),
            invert: true, // hardware inverted
        },
    );

    let mut profile = ProfileConfigIr::new("sim");
    profile.virtual_devices = VirtualDevicesConfig {
        keyboard: true,
        joystick: true,
        ..Default::default()
    };
    // Translator does NOT invert -> relies on device-level invert (255=released, 0=pressed).
    profile.mappings.push(MappingIr {
        layer_id: 0,
        inputs: vec![InputSourceIr::new("g920", EV_ABS, ABS_Y)],
        spec: TranslatorSpec::PedalToBtn {
            out: key_target(KEY_SPACE),
            threshold: 0.5,
            invert: false,
        },
    });
    // Second binding on same axis DOES invert -> cancels device-level invert!
    profile.mappings.push(MappingIr {
        layer_id: 0,
        inputs: vec![InputSourceIr::new("g920", EV_ABS, ABS_Y)],
        spec: TranslatorSpec::PedalToBtn {
            out: key_target(KEY_E),
            threshold: 0.5,
            invert: true,
        },
    });

    let mut compiled = compile(&profile, &[g920]).unwrap();
    let dev_idx = compiled.device_index("g920").unwrap();
    let mut out = OutBuf::new();
    let mut obs = NoopObserver;

    // Raw 0 = physically pressed on G920:
    // - KEY_SPACE (device invert=true, translator invert=false) -> pedal=1.0 -> pressed
    // - KEY_E     (device invert=true, translator invert=true)  -> pedal=0.0 -> released
    compiled.handle_event(
        dev_idx,
        InputEvent::new(EV_ABS, ABS_Y, 0),
        0,
        &mut out,
        &mut obs,
    );
    assert_eq!(out.as_slice(), &[key_target(KEY_SPACE).event(1)]);

    // Raw 255 = physically released on G920:
    // - KEY_SPACE releases, KEY_E presses
    out.clear();
    compiled.handle_event(
        dev_idx,
        InputEvent::new(EV_ABS, ABS_Y, 255),
        10,
        &mut out,
        &mut obs,
    );
    assert_eq!(
        out.as_slice(),
        &[key_target(KEY_SPACE).event(0), key_target(KEY_E).event(1)]
    );
}

#[test]
fn compiled_profile_layer_switching_curves_and_no_stuck_keys() {
    let stick = DeviceConfigIr::new("stick");
    let mut profile = ProfileConfigIr::new("sniper_test");
    profile.virtual_devices.joystick = true;
    profile.virtual_devices.keyboard = true;
    profile.device_overrides.insert(
        "stick".into(),
        DeviceOverrideIr {
            grab: Some(false),
            ff_target: Some(true),
        },
    );

    // Base layer: linear X axis + BTN_TRIGGER -> KEY_W + BTN_PINKIE -> Layer 1 ("sniper")
    profile.mappings.push(MappingIr {
        layer_id: 0,
        inputs: vec![InputSourceIr::new("stick", EV_ABS, ABS_X)],
        spec: TranslatorSpec::AxisToAxis {
            out: joy_axis(ABS_X),
            invert: false,
            deadzone: 0.0,
            outer_deadzone: 1.0,
            sensitivity: 1.0,
            curve: CurveSpec::Linear,
            out_min: DEFAULT_AXIS_MIN,
            out_max: DEFAULT_AXIS_MAX,
        },
    });
    profile.mappings.push(MappingIr {
        layer_id: 0,
        inputs: vec![InputSourceIr::new("stick", EV_KEY, BTN_TRIGGER)],
        spec: TranslatorSpec::BtnToBtn {
            out: key_target(KEY_W),
        },
    });
    profile.mappings.push(MappingIr {
        layer_id: 0,
        inputs: vec![InputSourceIr::new("stick", EV_KEY, BTN_PINKIE)],
        spec: TranslatorSpec::LayerSwitch {
            layer_id: 1,
            name: Some("sniper".into()),
        },
    });

    // Layer 1: high-precision exponent=3.0 curve on X axis + BTN_TRIGGER -> KEY_E
    profile.mappings.push(MappingIr {
        layer_id: 1,
        inputs: vec![InputSourceIr::new("stick", EV_ABS, ABS_X)],
        spec: TranslatorSpec::AxisToAxis {
            out: joy_axis(ABS_X),
            invert: false,
            deadzone: 0.0,
            outer_deadzone: 1.0,
            sensitivity: 1.0,
            curve: CurveSpec::Exponent(3.0),
            out_min: DEFAULT_AXIS_MIN,
            out_max: DEFAULT_AXIS_MAX,
        },
    });
    profile.mappings.push(MappingIr {
        layer_id: 1,
        inputs: vec![InputSourceIr::new("stick", EV_KEY, BTN_TRIGGER)],
        spec: TranslatorSpec::BtnToBtn {
            out: key_target(KEY_E),
        },
    });

    let mut compiled = compile(&profile, &[stick]).unwrap();
    let idx = compiled.device_index("stick").unwrap();
    assert!(!compiled.devices()[idx].grab);
    assert!(compiled.devices()[idx].ff_target);

    let mut out = OutBuf::new();
    let mut obs = RecordingObserver::default();

    // Base layer: half deflection (~16384) -> linear ~16384.
    compiled.handle_event(
        idx,
        InputEvent::new(EV_ABS, ABS_X, 16384),
        0,
        &mut out,
        &mut obs,
    );
    assert!((out.as_slice()[0].value - 16384).abs() <= 2);

    // Hold BTN_TRIGGER on base layer -> presses KEY_W.
    out.clear();
    compiled.handle_event(
        idx,
        InputEvent::new(EV_KEY, BTN_TRIGGER, 1),
        10,
        &mut out,
        &mut obs,
    );
    assert_eq!(out.as_slice(), &[key_target(KEY_W).event(1)]);

    // Activate Layer 1 ("sniper") -> releases shadowed KEY_W so it can't get stuck!
    out.clear();
    compiled.handle_event(
        idx,
        InputEvent::new(EV_KEY, BTN_PINKIE, 1),
        20,
        &mut out,
        &mut obs,
    );
    assert_eq!(out.as_slice(), &[key_target(KEY_W).event(0)]);
    assert_eq!(obs.events, vec![("layer:sniper".to_string(), true)]);

    // Half deflection on Layer 1 -> 0.5^3 = 0.125 -> ~4096!
    out.clear();
    compiled.handle_event(
        idx,
        InputEvent::new(EV_ABS, ABS_X, 16384),
        30,
        &mut out,
        &mut obs,
    );
    assert!((out.as_slice()[0].value - 4096).abs() <= 16);

    // Press BTN_TRIGGER on Layer 1 -> presses KEY_E.
    out.clear();
    compiled.handle_event(
        idx,
        InputEvent::new(EV_KEY, BTN_TRIGGER, 1),
        40,
        &mut out,
        &mut obs,
    );
    assert_eq!(out.as_slice(), &[key_target(KEY_E).event(1)]);

    // Release Layer 1 -> automatically releases KEY_E and resets layer 1 outputs!
    out.clear();
    compiled.handle_event(
        idx,
        InputEvent::new(EV_KEY, BTN_PINKIE, 0),
        50,
        &mut out,
        &mut obs,
    );
    assert!(out.as_slice().contains(&key_target(KEY_E).event(0)));
    assert_eq!(
        obs.events,
        vec![
            ("layer:sniper".to_string(), true),
            ("layer:sniper".to_string(), false)
        ]
    );
}

#[test]
fn compiled_profile_reset_device_and_validation_errors() {
    let dev_a = DeviceConfigIr::new("a");
    let dev_b = DeviceConfigIr::new("b");
    let mut profile = ProfileConfigIr::new("multi_dev");
    profile.virtual_devices.keyboard = true;
    profile.mappings.push(MappingIr {
        layer_id: 0,
        inputs: vec![InputSourceIr::new("a", EV_KEY, BTN_SOUTH)],
        spec: TranslatorSpec::BtnToBtn {
            out: key_target(KEY_A),
        },
    });
    profile.mappings.push(MappingIr {
        layer_id: 0,
        inputs: vec![InputSourceIr::new("b", EV_KEY, BTN_SOUTH)],
        spec: TranslatorSpec::BtnToBtn {
            out: key_target(KEY_B),
        },
    });

    let mut compiled = compile(&profile, &[dev_a.clone(), dev_b]).unwrap();
    let idx_a = compiled.device_index("a").unwrap();
    let idx_b = compiled.device_index("b").unwrap();
    let mut out = OutBuf::new();
    let mut obs = NoopObserver;

    // Hold both devices' buttons.
    compiled.handle_event(
        idx_a,
        InputEvent::new(EV_KEY, BTN_SOUTH, 1),
        0,
        &mut out,
        &mut obs,
    );
    compiled.handle_event(
        idx_b,
        InputEvent::new(EV_KEY, BTN_SOUTH, 1),
        0,
        &mut out,
        &mut obs,
    );

    // Resetting only device A clears KEY_A and leaves KEY_B held.
    out.clear();
    compiled.reset_device(idx_a, &mut out, &mut obs);
    assert_eq!(out.as_slice(), &[key_target(KEY_A).event(0)]);

    // Global reset_all clears remaining KEY_B.
    out.clear();
    compiled.reset_all(&mut out, &mut obs);
    assert_eq!(out.as_slice(), &[key_target(KEY_B).event(0)]);

    // Idle profile sanity check.
    let idle = CompiledProfile::idle();
    assert_eq!(idle.name, "idle");
    assert!(idle.devices().is_empty());

    // Compile error checks.
    let mut bad = ProfileConfigIr::new("bad");
    bad.mappings.push(MappingIr {
        layer_id: 0,
        inputs: vec![InputSourceIr::new("missing", EV_KEY, BTN_SOUTH)],
        spec: TranslatorSpec::BtnToBtn {
            out: key_target(KEY_A),
        },
    });
    assert_eq!(
        compile(&bad, &[dev_a]).unwrap_err(),
        CompileError::UnknownDevice("missing".into())
    );
}
