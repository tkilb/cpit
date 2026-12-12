//! Daemon lifecycle integration tests using fake I/O:
//! - Profile switching & virtual device diffing (unchanged V-Devices stay open)
//! - Same-profile hot-reload preserving V-Device handles + clearing stuck outputs
//! - Switching to `idle` destroying V-Devices & releasing physical grabs
//! - Mid-game `release` / `grab` (all & per-device) keeping V-Devices alive
//! - Hotplug connect & disconnect mid-profile
//! - Fail-safe debounced hot-reload preserving last known-good profile on invalid Lua

mod common;

use std::path::PathBuf;

use common::{FakeBackend, FakeClock, FakeEvdevShared};
use cpit::daemon::state::{DaemonBackend, DaemonState};
use cpit::event_codes::*;
use cpit::io::traits::{Clock, HotplugEvent, PhysicalDeviceInfo};
use cpit::protocol::{IpcRequest, IpcResponse, PhysicalDeviceState};
use cpit::types::{InputEvent, NoopObserver, OutputEvent, VirtualDeviceKind};

const STICK_LUA: &str = r#"
return {
  match = { vendor = 0x231d, product = 0x0200 },
  grab = true,
}
"#;

const PROFILE_A_LUA: &str = r#"
return {
  virtual_devices = { joystick = true, keyboard = true, gamepad = false },
  mappings = {
    stick = {
      BTN_TRIGGER = btn_to_btn(key("KEY_SPACE")),
    },
  },
}
"#;

const PROFILE_B_LUA: &str = r#"
return {
  virtual_devices = { joystick = true, keyboard = false, gamepad = true },
  mappings = {
    stick = {
      BTN_TRIGGER = btn_to_btn(gamepad_btn("A")),
    },
  },
}
"#;

#[test]
fn profile_switching_diffs_virtual_devices_and_clears_held_outputs() {
    let mut backend = FakeBackend::new(
        vec![("stick", STICK_LUA)],
        vec![("a", PROFILE_A_LUA), ("b", PROFILE_B_LUA)],
    );
    let stick_hw = FakeEvdevShared::new(PhysicalDeviceInfo {
        path: PathBuf::from("/dev/input/event1"),
        vendor: 0x231d,
        product: 0x0200,
        name: "Stick".into(),
        phys: "usb-1".into(),
    });
    backend.add_hardware(stick_hw.clone());

    let cfg = backend.load_config().unwrap();
    let hw = backend.hardware_infos();
    let mut daemon = DaemonState::new(backend, cfg, NoopObserver);
    daemon.sync_hardware(hw);

    // Switch to profile A: creates V-Joystick & V-Keyboard.
    daemon.switch_profile("a").unwrap();
    let joy_id_a = daemon
        .virtual_device(VirtualDeviceKind::VJoystick)
        .unwrap()
        .creation_id;
    let kb_id_a = daemon
        .virtual_device(VirtualDeviceKind::VKeyboard)
        .unwrap()
        .creation_id;
    assert!(daemon.virtual_device(VirtualDeviceKind::VGamepad).is_none());

    // Hold BTN_TRIGGER so KEY_SPACE is currently pressed.
    stick_hw
        .borrow_mut()
        .push(InputEvent::new(EV_KEY, BTN_TRIGGER, 1));
    daemon.process_device_events(0, 100).unwrap();
    assert_eq!(
        daemon.backend().take_outputs(),
        vec![OutputEvent::new(
            VirtualDeviceKind::VKeyboard,
            EV_KEY,
            KEY_SPACE,
            1
        )]
    );

    // Switch to profile B:
    // - Clears held KEY_SPACE before destroying V-Keyboard!
    // - Preserves V-Joystick (identical creation_id!).
    // - Destroys V-Keyboard and creates V-Gamepad.
    daemon.switch_profile("b").unwrap();
    assert_eq!(
        daemon.backend().take_outputs(),
        vec![OutputEvent::new(
            VirtualDeviceKind::VKeyboard,
            EV_KEY,
            KEY_SPACE,
            0
        )]
    );
    assert_eq!(
        daemon
            .virtual_device(VirtualDeviceKind::VJoystick)
            .unwrap()
            .creation_id,
        joy_id_a
    );
    assert!(daemon
        .backend()
        .destroyed_vdevice_ids
        .borrow()
        .contains(&kb_id_a));
    assert!(daemon
        .virtual_device(VirtualDeviceKind::VKeyboard)
        .is_none());
    assert!(daemon.virtual_device(VirtualDeviceKind::VGamepad).is_some());

    // Switch to `idle`: destroys all V-Devices and closes physical FD (releasing grab).
    daemon.switch_profile("idle").unwrap();
    assert!(daemon
        .virtual_device(VirtualDeviceKind::VJoystick)
        .is_none());
    assert!(daemon.virtual_device(VirtualDeviceKind::VGamepad).is_none());
    assert!(!stick_hw.borrow().is_open);
    assert!(!stick_hw.borrow().grabbed);
}

#[test]
fn mid_game_release_and_grab_clears_outputs_and_keeps_vdevices_alive() {
    let mut backend = FakeBackend::new(vec![("stick", STICK_LUA)], vec![("a", PROFILE_A_LUA)]);
    let stick_hw = FakeEvdevShared::new(PhysicalDeviceInfo {
        path: PathBuf::from("/dev/input/event1"),
        vendor: 0x231d,
        product: 0x0200,
        name: "Stick".into(),
        phys: "usb-1".into(),
    });
    backend.add_hardware(stick_hw.clone());

    let cfg = backend.load_config().unwrap();
    let hw = backend.hardware_infos();
    let mut daemon = DaemonState::new(backend, cfg, NoopObserver);
    daemon.sync_hardware(hw);
    daemon.switch_profile("a").unwrap();

    let kb_id = daemon
        .virtual_device(VirtualDeviceKind::VKeyboard)
        .unwrap()
        .creation_id;

    // Hold KEY_SPACE.
    stick_hw
        .borrow_mut()
        .push(InputEvent::new(EV_KEY, BTN_TRIGGER, 1));
    daemon.process_device_events(0, 100).unwrap();
    daemon.backend().take_outputs();

    // `cpit release stick`: clears held KEY_SPACE, releases EVIOCGRAB, keeps V-Keyboard alive!
    let resp = daemon.handle_ipc(IpcRequest::Release {
        device: Some("stick".into()),
    });
    assert!(matches!(resp, IpcResponse::Ok { .. }));
    assert_eq!(
        daemon.backend().take_outputs(),
        vec![OutputEvent::new(
            VirtualDeviceKind::VKeyboard,
            EV_KEY,
            KEY_SPACE,
            0
        )]
    );
    assert!(!stick_hw.borrow().grabbed);
    assert_eq!(
        daemon
            .virtual_device(VirtualDeviceKind::VKeyboard)
            .unwrap()
            .creation_id,
        kb_id
    );
    assert_eq!(
        daemon.status().physical_devices[0].state,
        PhysicalDeviceState::Released
    );

    // Events arriving while released are drained and produce zero virtual outputs.
    stick_hw
        .borrow_mut()
        .push(InputEvent::new(EV_KEY, BTN_TRIGGER, 1));
    daemon.process_device_events(0, 200).unwrap();
    assert!(daemon.backend().take_outputs().is_empty());

    // `cpit grab stick`: re-acquires EVIOCGRAB and resumes routing.
    let resp = daemon.handle_ipc(IpcRequest::Grab {
        device: Some("stick".into()),
    });
    assert!(matches!(resp, IpcResponse::Ok { .. }));
    assert!(stick_hw.borrow().grabbed);
    assert_eq!(
        daemon.status().physical_devices[0].state,
        PhysicalDeviceState::Grabbed
    );

    stick_hw
        .borrow_mut()
        .push(InputEvent::new(EV_KEY, BTN_TRIGGER, 1));
    daemon.process_device_events(0, 300).unwrap();
    assert_eq!(
        daemon.backend().take_outputs(),
        vec![OutputEvent::new(
            VirtualDeviceKind::VKeyboard,
            EV_KEY,
            KEY_SPACE,
            1
        )]
    );
}

#[test]
fn hotplug_disconnect_clears_outputs_and_reconnect_reattaches() {
    let mut backend = FakeBackend::new(vec![("stick", STICK_LUA)], vec![("a", PROFILE_A_LUA)]);
    let stick_info = PhysicalDeviceInfo {
        path: PathBuf::from("/dev/input/event9"),
        vendor: 0x231d,
        product: 0x0200,
        name: "Stick".into(),
        phys: "usb-9".into(),
    };
    let stick_hw = FakeEvdevShared::new(stick_info.clone());
    backend.add_hardware(stick_hw.clone());

    let cfg = backend.load_config().unwrap();
    let mut daemon = DaemonState::new(backend, cfg, NoopObserver);
    // Start profile A before device is plugged in.
    daemon.switch_profile("a").unwrap();
    assert_eq!(
        daemon.status().physical_devices[0].state,
        PhysicalDeviceState::Disconnected
    );

    // Plug in device -> auto-attaches and grabs.
    daemon.handle_hotplug(HotplugEvent::Added(stick_info.clone()));
    assert_eq!(
        daemon.status().physical_devices[0].state,
        PhysicalDeviceState::Grabbed
    );

    // Hold button, then unplug -> held KEY_SPACE is cleared immediately.
    stick_hw
        .borrow_mut()
        .push(InputEvent::new(EV_KEY, BTN_TRIGGER, 1));
    daemon.process_device_events(0, 100).unwrap();
    daemon.backend().take_outputs();

    daemon.handle_hotplug(HotplugEvent::Removed(stick_info.path.clone()));
    assert_eq!(
        daemon.backend().take_outputs(),
        vec![OutputEvent::new(
            VirtualDeviceKind::VKeyboard,
            EV_KEY,
            KEY_SPACE,
            0
        )]
    );
    assert_eq!(
        daemon.status().physical_devices[0].state,
        PhysicalDeviceState::Disconnected
    );
}

#[test]
fn fail_safe_debounced_hot_reload_preserves_active_profile_and_vdevices() {
    let mut backend = FakeBackend::new(vec![("stick", STICK_LUA)], vec![("a", PROFILE_A_LUA)]);
    let stick_hw = FakeEvdevShared::new(PhysicalDeviceInfo {
        path: PathBuf::from("/dev/input/event1"),
        vendor: 0x231d,
        product: 0x0200,
        name: "Stick".into(),
        phys: "usb-1".into(),
    });
    backend.add_hardware(stick_hw.clone());

    let cfg = backend.load_config().unwrap();
    let hw = backend.hardware_infos();
    let mut daemon = DaemonState::new(backend, cfg, NoopObserver);
    daemon.sync_hardware(hw);
    daemon.switch_profile("a").unwrap();

    let kb_id_before = daemon
        .virtual_device(VirtualDeviceKind::VKeyboard)
        .unwrap()
        .creation_id;
    let joy_id_before = daemon
        .virtual_device(VirtualDeviceKind::VJoystick)
        .unwrap()
        .creation_id;

    let mut clock = FakeClock::new(10_000_000);

    // 1. Corrupt profile A with invalid Lua and trigger debounced hot-reload.
    daemon.backend_mut().profiles_lua[0].1 = "return { broken syntax".into();
    daemon.notify_config_changed(clock.now_ns());

    // Before 100 ms debounce expires -> no reload yet.
    let t = clock.advance_ms(50);
    assert!(daemon.process_tick(t).unwrap().is_none());

    // At 100 ms -> reload attempts and FAILS, preserving last known-good profile A!
    let t = clock.advance_ms(50);
    let reload_err = daemon.process_tick(t).unwrap().unwrap();
    assert!(reload_err.is_err());
    assert_eq!(daemon.active_profile().name, "a");

    // Existing KEY_SPACE binding still works untouched.
    stick_hw
        .borrow_mut()
        .push(InputEvent::new(EV_KEY, BTN_TRIGGER, 1));
    daemon.process_device_events(0, clock.now_ns()).unwrap();
    assert_eq!(
        daemon.backend().take_outputs(),
        vec![OutputEvent::new(
            VirtualDeviceKind::VKeyboard,
            EV_KEY,
            KEY_SPACE,
            1
        )]
    );

    // 2. Fix profile A to map BTN_TRIGGER -> KEY_E (same V-Devices!) and reload.
    daemon.backend_mut().profiles_lua[0].1 = r#"
    return {
      virtual_devices = { joystick = true, keyboard = true, gamepad = false },
      mappings = {
        stick = {
          BTN_TRIGGER = btn_to_btn(key("KEY_E")),
        },
      },
    }
    "#
    .into();
    daemon.notify_config_changed(clock.now_ns());
    let t = clock.advance_ms(100);
    let reload_ok = daemon.process_tick(t).unwrap().unwrap();
    assert!(reload_ok.is_ok());

    // Held KEY_SPACE was cleared before swapping in the new profile!
    assert_eq!(
        daemon.backend().take_outputs(),
        vec![OutputEvent::new(
            VirtualDeviceKind::VKeyboard,
            EV_KEY,
            KEY_SPACE,
            0
        )]
    );

    // Both V-Devices kept the EXACT same creation_id (no game disconnect!).
    assert_eq!(
        daemon
            .virtual_device(VirtualDeviceKind::VKeyboard)
            .unwrap()
            .creation_id,
        kb_id_before
    );
    assert_eq!(
        daemon
            .virtual_device(VirtualDeviceKind::VJoystick)
            .unwrap()
            .creation_id,
        joy_id_before
    );

    // Pressing BTN_TRIGGER now emits KEY_E.
    stick_hw
        .borrow_mut()
        .push(InputEvent::new(EV_KEY, BTN_TRIGGER, 1));
    daemon.process_device_events(0, clock.now_ns()).unwrap();
    assert_eq!(
        daemon.backend().take_outputs(),
        vec![OutputEvent::new(
            VirtualDeviceKind::VKeyboard,
            EV_KEY,
            KEY_E,
            1
        )]
    );
}
