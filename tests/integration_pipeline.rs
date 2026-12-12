//! End-to-end integration tests: Lua config -> compile -> DaemonState ->
//! fake evdev input -> fake uinput output assertions (zero real hardware).

mod common;

use std::path::PathBuf;

use common::{FakeBackend, FakeClock, FakeEvdevShared};
use cpit::daemon::state::{DaemonBackend, DaemonState};
use cpit::event_codes::*;
use cpit::io::traits::{Clock, OpenMode, PhysicalDeviceInfo};
use cpit::types::{InputEvent, NoopObserver, OutputEvent, VirtualDeviceKind};

const STICK_LUA: &str = r#"
return {
  match = { vendor = 0x231d, product = 0x0200 },
  grab = true,
  ff_target = true,
  aliases = {
    trigger = "BTN_TRIGGER",
    pinkie  = "BTN_PINKIE",
  },
}
"#;

const PEDALS_LUA: &str = r#"
return {
  match = { vendor = 0x046d, product = 0xc262 },
  grab = true,
  axes = {
    ABS_Z = { invert = true }, -- runtime absinfo supplies min=0, max=255
  },
  aliases = {
    brake = "ABS_Z",
  },
}
"#;

const SIM_PROFILE_LUA: &str = r#"
return {
  steam_app_id = 784080,
  virtual_devices = {
    joystick = true,
    keyboard = true,
  },
  mappings = {
    stick = {
      ABS_X     = axis_to_axis({ out = joy_axis("ABS_X"), curve = 1.0 }),
      trigger   = pulse({ out = joy_btn(1), duration_ms = 50 }),
      pinkie    = shift("sniper"),
      BTN_TOP   = todo("Override Shutdown"),
    },
    pedals = {
      brake = pedal_to_btn({ threshold = 0.5, out = key("KEY_SPACE") }),
    },
  },
  layers = {
    sniper = {
      stick = {
        ABS_X = axis_to_axis({ out = joy_axis("ABS_X"), curve = 3.0 }),
      },
    },
  },
  unmapped = {
    todo("Coolant Flush", { out = key("KEY_C") }),
  },
}
"#;

#[test]
fn end_to_end_pipeline_routes_axes_pulses_layers_and_runtime_absinfo() {
    let mut backend = FakeBackend::new(
        vec![("stick", STICK_LUA), ("pedals", PEDALS_LUA)],
        vec![("sim", SIM_PROFILE_LUA)],
    );

    let stick_hw = FakeEvdevShared::new(PhysicalDeviceInfo {
        path: PathBuf::from("/dev/input/event10"),
        vendor: 0x231d,
        product: 0x0200,
        name: "VKB Stick".into(),
        phys: "usb-1".into(),
    });
    let pedals_hw = FakeEvdevShared::new(PhysicalDeviceInfo {
        path: PathBuf::from("/dev/input/event11"),
        vendor: 0x046d,
        product: 0xc262,
        name: "G920 Pedals".into(),
        phys: "usb-2".into(),
    });
    // Simulate kernel EVIOCGABS reporting 0..255 on the pedal axis.
    pedals_hw.borrow_mut().abs_ranges.insert(ABS_Z, (0, 255));

    backend.add_hardware(stick_hw.clone());
    backend.add_hardware(pedals_hw.clone());

    let initial_cfg = backend.load_config().unwrap();
    let hw_list = backend.hardware_infos();
    let mut daemon = DaemonState::new(backend, initial_cfg, NoopObserver);
    daemon.sync_hardware(hw_list);

    daemon.switch_profile("sim").unwrap();

    // Verify open modes (ff_target opens ReadWrite; normal opens ReadOnly) & grabs.
    assert_eq!(stick_hw.borrow().open_mode, Some(OpenMode::ReadWrite));
    assert!(stick_hw.borrow().grabbed);
    assert_eq!(pedals_hw.borrow().open_mode, Some(OpenMode::ReadOnly));
    assert!(pedals_hw.borrow().grabbed);

    let stick_idx = daemon.active_profile().device_index("stick").unwrap();
    let pedals_idx = daemon.active_profile().device_index("pedals").unwrap();
    let mut clock = FakeClock::new(1_000_000);

    // 1. Hardware-inverted pedal calibrated from runtime absinfo (0..255): raw 0 = pressed!
    pedals_hw
        .borrow_mut()
        .push(InputEvent::new(EV_ABS, ABS_Z, 0));
    daemon
        .process_device_events(pedals_idx, clock.now_ns())
        .unwrap();
    assert_eq!(
        daemon.backend().take_outputs(),
        vec![OutputEvent::new(
            VirtualDeviceKind::VKeyboard,
            EV_KEY,
            KEY_SPACE,
            1
        )]
    );

    // 2. Pulse translator driven by FakeClock + process_tick().
    stick_hw
        .borrow_mut()
        .push(InputEvent::new(EV_KEY, BTN_TRIGGER, 1));
    daemon
        .process_device_events(stick_idx, clock.now_ns())
        .unwrap();
    assert_eq!(
        daemon.backend().take_outputs(),
        vec![OutputEvent::new(
            VirtualDeviceKind::VJoystick,
            EV_KEY,
            BTN_TRIGGER,
            1
        )]
    );
    assert_eq!(daemon.next_deadline(), Some(51_000_000));

    // Tick at +50 ms releases pulse output cleanly.
    let t = clock.advance_ms(50);
    daemon.process_tick(t).unwrap();
    assert_eq!(
        daemon.backend().take_outputs(),
        vec![OutputEvent::new(
            VirtualDeviceKind::VJoystick,
            EV_KEY,
            BTN_TRIGGER,
            0
        )]
    );

    // 3. Layer curve switching ("sniper" curve = 3.0) + inline todo no-op.
    stick_hw
        .borrow_mut()
        .push(InputEvent::new(EV_KEY, BTN_TOP, 1)); // todo("Override Shutdown") -> no-op
    stick_hw
        .borrow_mut()
        .push(InputEvent::new(EV_KEY, BTN_PINKIE, 1)); // enter sniper layer
    stick_hw
        .borrow_mut()
        .push(InputEvent::new(EV_ABS, ABS_X, 16384)); // 0.5^3 = 0.125 -> ~4096
    daemon
        .process_device_events(stick_idx, clock.now_ns())
        .unwrap();
    let outputs = daemon.backend().take_outputs();
    assert_eq!(outputs.len(), 1);
    assert_eq!(outputs[0].device, VirtualDeviceKind::VJoystick);
    assert_eq!(outputs[0].code, ABS_X);
    assert!((outputs[0].value - 4096).abs() <= 16);

    // 4. Status & TODO banner expose both pending placeholders.
    let status = daemon.status();
    assert_eq!(status.pending_todos.len(), 2);
    let banner = daemon.format_todo_banner().unwrap();
    assert!(banner.contains("Override Shutdown"));
    assert!(banner.contains("Coolant Flush"));
}
