//! Force Feedback & Haptics (v2) validation, V-Device FF diffing, and routing lifecycle tests.

mod common;

use std::path::PathBuf;

use common::{FakeBackend, FakeEvdevShared};
use cpit::config::ConfigSet;
use cpit::daemon::state::{DaemonBackend, DaemonState};
use cpit::io::traits::{HotplugEvent, OpenMode, PhysicalDeviceInfo, UinputSink};
use cpit::types::{NoopObserver, VirtualDeviceKind};

const WHEEL_YAML: &str = r#"
match:
  vendor: 0x046d
  product: 0xc262
grab: true
ff_target: true
"#;

const GAMEPAD_YAML: &str = r#"
match:
  vendor: 0x045e
  product: 0x028e
grab: true
ff_target: true
"#;

const STICK_YAML: &str = r#"
match:
  vendor: 0x231d
  product: 0x0200
grab: true
"#;

#[test]
fn rejects_multiple_ff_targets_in_single_profile() {
    let prof_yaml = r#"
virtual_devices:
  joystick: true
maps:
  - { from: wheel.BTN_TRIGGER, to: joy_btn:1 }
  - { from: pad.BTN_SOUTH, to: joy_btn:2 }
"#;
    let err = ConfigSet::load_from_sources(
        &[("wheel", WHEEL_YAML), ("pad", GAMEPAD_YAML)],
        &[("sim", prof_yaml)],
    )
    .unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("ff_target") && msg.contains("multiple"),
        "expected multiple ff_target error, got: {msg}"
    );
}

#[test]
fn profile_override_can_disable_duplicate_ff_target() {
    let prof_yaml = r#"
virtual_devices:
  joystick: true
devices:
  pad: { ff_target: false }
maps:
  - { from: wheel.BTN_TRIGGER, to: joy_btn:1 }
  - { from: pad.BTN_SOUTH, to: joy_btn:2 }
"#;
    let cfg = ConfigSet::load_from_sources(
        &[("wheel", WHEEL_YAML), ("pad", GAMEPAD_YAML)],
        &[("sim", prof_yaml)],
    )
    .unwrap();
    let compiled = cfg.compile_profile("sim").unwrap();
    assert!(compiled.has_ff_target());
    let ff_idx = compiled.ff_target_device_index().unwrap();
    assert_eq!(compiled.devices()[ff_idx].id, "wheel");
}

#[test]
fn vdevice_ff_diffing_and_ff_routing_fds_lifecycle() {
    let prof_ff = r#"
virtual_devices:
  joystick: true
  keyboard: true
maps:
  - { from: wheel.BTN_TRIGGER, to: joy_btn:1 }
"#;
    let prof_no_ff = r#"
virtual_devices:
  joystick: true
  keyboard: true
maps:
  - { from: stick.BTN_TRIGGER, to: joy_btn:1 }
"#;

    let mut backend = FakeBackend::new(
        vec![("wheel", WHEEL_YAML), ("stick", STICK_YAML)],
        vec![("ff", prof_ff), ("no_ff", prof_no_ff)],
    );
    let wheel_hw = FakeEvdevShared::new(PhysicalDeviceInfo {
        path: PathBuf::from("/dev/input/event10"),
        vendor: 0x046d,
        product: 0xc262,
        name: "G920 Wheel".into(),
        phys: "usb-wheel".into(),
    });
    let stick_hw = FakeEvdevShared::new(PhysicalDeviceInfo {
        path: PathBuf::from("/dev/input/event11"),
        vendor: 0x231d,
        product: 0x0200,
        name: "VKB Stick".into(),
        phys: "usb-stick".into(),
    });
    backend.add_hardware(wheel_hw.clone());
    backend.add_hardware(stick_hw.clone());

    let cfg = backend.load_config().unwrap();
    let hw_list = backend.hardware_infos();
    let mut state = DaemonState::new(backend, cfg, NoopObserver);
    state.sync_hardware(hw_list);

    // 1. Switch to FF profile: VJoystick created with FF enabled, VKeyboard without FF,
    // and wheel opened in ReadWrite (O_RDWR) mode.
    state.switch_profile("ff").unwrap();
    let joy_id_1 = state
        .virtual_device(VirtualDeviceKind::VJoystick)
        .expect("VJoystick should exist")
        .creation_id;
    assert!(
        state
            .virtual_device(VirtualDeviceKind::VJoystick)
            .unwrap()
            .ff_enabled(),
        "VJoystick should have FF enabled when profile has ff_target"
    );
    assert!(
        !state
            .virtual_device(VirtualDeviceKind::VKeyboard)
            .unwrap()
            .ff_enabled(),
        "VKeyboard should never enable FF"
    );
    assert_eq!(wheel_hw.borrow().open_mode, Some(OpenMode::ReadWrite));

    let (vdevs, phys) = state.ff_routing_fds();
    assert_eq!(vdevs.len(), 1);
    assert_eq!(vdevs[0].0, VirtualDeviceKind::VJoystick);
    assert!(phys.is_some());

    // 2. Same-profile hot-reload preserves the FF-enabled VJoystick handle undisturbed.
    state.hot_reload().unwrap();
    let joy_id_2 = state
        .virtual_device(VirtualDeviceKind::VJoystick)
        .unwrap()
        .creation_id;
    assert_eq!(joy_id_1, joy_id_2);

    // 3. `release()` drops the physical FF target route; `grab()` restores it.
    state.release(None).unwrap();
    assert!(state.ff_routing_fds().1.is_none());
    state.grab(None).unwrap();
    assert!(state.ff_routing_fds().1.is_some());

    // 4. Hotplug disconnect drops the physical FF target route cleanly.
    state.handle_hotplug(HotplugEvent::Removed(PathBuf::from("/dev/input/event10")));
    assert!(state.ff_routing_fds().1.is_none());

    // 5. Switch to non-FF profile: VJoystick is recreated with ff_enabled == false.
    state.switch_profile("no_ff").unwrap();
    let joy_id_3 = state
        .virtual_device(VirtualDeviceKind::VJoystick)
        .unwrap()
        .creation_id;
    assert_ne!(
        joy_id_2, joy_id_3,
        "VJoystick must be recreated when FF capability changes"
    );
    assert!(!state
        .virtual_device(VirtualDeviceKind::VJoystick)
        .unwrap()
        .ff_enabled());
    assert!(state.ff_routing_fds().0.is_empty());
    assert!(state.ff_routing_fds().1.is_none());
}
