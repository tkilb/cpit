//! Hot-path microbenchmarks verifying sub-microsecond native dispatch for
//! `CompiledProfile::handle_event()`.

use criterion::{black_box, criterion_group, criterion_main, Criterion};

use cpit::config::ConfigSet;
use cpit::event_codes::*;
use cpit::types::{InputEvent, NoopObserver, OutBuf};

const BENCH_DEVICE_LUA: &str = r#"
return {
  match = { name = "Bench Stick" },
  axes = {
    ABS_Z = { min = 0, max = 255, invert = true },
  },
}
"#;

const BENCH_PROFILE_LUA: &str = r#"
return {
  virtual_devices = { joystick = true, keyboard = true },
  mappings = {
    stick = {
      BTN_TRIGGER = btn_to_btn(key("KEY_SPACE")),
      ABS_X       = axis_to_axis({ out = joy_axis("ABS_X"), deadzone = 0.05, outer_deadzone = 0.95 }),
      ABS_Y       = axis_to_axis({ out = joy_axis("ABS_Y"), deadzone = 0.05, outer_deadzone = 0.95, curve = 2.0 }),
      ABS_RX      = axis_to_axis({ out = joy_axis("ABS_RX"), deadzone = 0.05, outer_deadzone = 0.95, cubic = 0.5 }),
      ABS_Z       = pedal_to_numpad({
        hysteresis = 0.01,
        mode = "hold",
        bands = {
          { min = 0.0, max = 0.2, out = key("KEY_KP0") },
          { min = 0.2, max = 0.4, out = key("KEY_KP2") },
          { min = 0.4, max = 0.6, out = key("KEY_KP5") },
          { min = 0.6, max = 0.8, out = key("KEY_KP7") },
          { min = 0.8, max = 1.0, out = key("KEY_KP9") },
        },
      }),
      BTN_PINKIE  = shift("sniper"),
      thumbstick({
        x = "ABS_THROTTLE",
        y = "ABS_RUDDER",
        out_x = joy_axis("ABS_THROTTLE"),
        out_y = joy_axis("ABS_RUDDER"),
        deadzone = 0.1,
        curve = 2.0,
      }),
    },
  },
  layers = {
    sniper = {
      stick = {
        ABS_Y = axis_to_axis({ out = joy_axis("ABS_Y"), deadzone = 0.05, curve = 3.0 }),
      },
    },
  },
}
"#;

fn bench_hot_path(c: &mut Criterion) {
    let cfg = ConfigSet::load_from_sources(
        &[("stick", BENCH_DEVICE_LUA)],
        &[("bench", BENCH_PROFILE_LUA)],
    )
    .unwrap();
    let mut profile = cfg.compile_profile("bench").unwrap();
    let dev_idx = profile.device_index("stick").unwrap();
    let mut out = OutBuf::new();
    let mut obs = NoopObserver;

    c.bench_function("handle_event/btn_to_btn", |b| {
        let mut pressed = 0;
        b.iter(|| {
            pressed ^= 1;
            out.clear();
            profile.handle_event(
                dev_idx,
                black_box(InputEvent::new(EV_KEY, BTN_TRIGGER, pressed)),
                0,
                &mut out,
                &mut obs,
            );
            black_box(out.len());
        });
    });

    c.bench_function("handle_event/axis_linear", |b| {
        let mut val = -30000i32;
        b.iter(|| {
            val = if val >= 30000 { -30000 } else { val + 137 };
            out.clear();
            profile.handle_event(
                dev_idx,
                black_box(InputEvent::new(EV_ABS, ABS_X, val)),
                0,
                &mut out,
                &mut obs,
            );
            black_box(out.len());
        });
    });

    c.bench_function("handle_event/axis_lut_curve", |b| {
        let mut val = -30000i32;
        b.iter(|| {
            val = if val >= 30000 { -30000 } else { val + 137 };
            out.clear();
            profile.handle_event(
                dev_idx,
                black_box(InputEvent::new(EV_ABS, ABS_Y, val)),
                0,
                &mut out,
                &mut obs,
            );
            black_box(out.len());
        });
    });

    c.bench_function("handle_event/axis_cubic_curve", |b| {
        let mut val = -30000i32;
        b.iter(|| {
            val = if val >= 30000 { -30000 } else { val + 137 };
            out.clear();
            profile.handle_event(
                dev_idx,
                black_box(InputEvent::new(EV_ABS, ABS_RX, val)),
                0,
                &mut out,
                &mut obs,
            );
            black_box(out.len());
        });
    });

    c.bench_function("handle_event/thumbstick_radial", |b| {
        let mut val = -30000i32;
        b.iter(|| {
            val = if val >= 30000 { -30000 } else { val + 137 };
            out.clear();
            profile.handle_event(
                dev_idx,
                black_box(InputEvent::new(EV_ABS, ABS_THROTTLE, val)),
                0,
                &mut out,
                &mut obs,
            );
            black_box(out.len());
        });
    });

    c.bench_function("handle_event/pedal_to_numpad", |b| {
        let mut val = 0i32;
        b.iter(|| {
            val = (val + 17) & 255;
            out.clear();
            profile.handle_event(
                dev_idx,
                black_box(InputEvent::new(EV_ABS, ABS_Z, val)),
                0,
                &mut out,
                &mut obs,
            );
            black_box(out.len());
        });
    });

    // Activate sniper layer for layer-override benchmark.
    profile.handle_event(
        dev_idx,
        InputEvent::new(EV_KEY, BTN_PINKIE, 1),
        0,
        &mut out,
        &mut obs,
    );
    c.bench_function("handle_event/layer_sniper_lut", |b| {
        let mut val = -30000i32;
        b.iter(|| {
            val = if val >= 30000 { -30000 } else { val + 137 };
            out.clear();
            profile.handle_event(
                dev_idx,
                black_box(InputEvent::new(EV_ABS, ABS_Y, val)),
                0,
                &mut out,
                &mut obs,
            );
            black_box(out.len());
        });
    });
}

criterion_group!(benches, bench_hot_path);
criterion_main!(benches);
