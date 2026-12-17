//! Regression tests for Audit Phase A (Daemon Resilience & Panic Safety):
//! - AUD-01: Malformed/EOF/oversized IPC clients do not crash the daemon
//! - AUD-02: Unrelated hotplug or partial release/grab preserves FF routing identity
//! - AUD-03: Partial `create_uinput` failure leaves state transactional and panic-free
//! - AUD-04: `ENODEV` on device read detaches device, clears held outputs, bumps `fd_generation`
//! - AUD-05: `SIGTERM` triggers clean daemon shutdown and removes `state.json` + `cpit.sock`

#![allow(unsafe_code)]

mod common;

use std::fs;
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use common::{FakeBackend, FakeEvdevShared};
use cpit::daemon::state::{DaemonBackend, DaemonState};
use cpit::event_codes::*;
use cpit::io::ipc::IpcClient;
use cpit::io::traits::{HotplugEvent, PhysicalDeviceInfo};
use cpit::protocol::{IpcRequest, IpcResponse, MAX_FRAME_BYTES};
use cpit::types::{InputEvent, NoopObserver, OutputEvent, VirtualDeviceKind};

const STICK_YAML: &str = r#"
match:
  vendor: 0x231d
  product: 0x0200
grab: true
"#;

const WHEEL_YAML: &str = r#"
match:
  vendor: 0x046d
  product: 0xc262
grab: true
ff_target: true
"#;

fn unique_tmp_dir(tag: &str) -> PathBuf {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("cpit_audit_a_{tag}_{}_{}", std::process::id(), n));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("devices")).unwrap();
    fs::create_dir_all(dir.join("profiles")).unwrap();
    dir
}

fn wait_for_daemon_ping(sock: &std::path::Path) {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(3) {
        if matches!(
            IpcClient::send(sock, &IpcRequest::Ping),
            Ok(IpcResponse::Ok { .. })
        ) {
            return;
        }
        thread::sleep(Duration::from_millis(20));
    }
    panic!("daemon did not become ready at {}", sock.display());
}

#[test]
fn aud01_malformed_and_eof_ipc_clients_do_not_crash_daemon() {
    let tmp = unique_tmp_dir("aud01");
    let sock = tmp.join("cpit.sock");
    let lock = tmp.join("cpit.lock");
    let state_file = tmp.join("state.json");

    let mut child = Command::new(env!("CARGO_BIN_EXE_cpit"))
        .arg("--config-dir")
        .arg(&tmp)
        .arg("--socket")
        .arg(&sock)
        .arg("--lock")
        .arg(&lock)
        .arg("--state-file")
        .arg(&state_file)
        .arg("daemon")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn daemon");

    wait_for_daemon_ping(&sock);

    // 1. Immediate EOF client.
    {
        let _s = UnixStream::connect(&sock).expect("connect eof client");
    }
    // 2. Invalid JSON payload.
    {
        let mut s = UnixStream::connect(&sock).expect("connect garbage client");
        let bad = b"{not valid json";
        s.write_all(&(bad.len() as u32).to_be_bytes()).unwrap();
        s.write_all(bad).unwrap();
    }
    // 3. Oversized frame length header.
    {
        let mut s = UnixStream::connect(&sock).expect("connect oversized client");
        let too_big = (MAX_FRAME_BYTES as u32) + 1024;
        s.write_all(&too_big.to_be_bytes()).unwrap();
    }

    // Daemon must still be alive and responding normally.
    let resp = IpcClient::send(&sock, &IpcRequest::Ping).expect("daemon should survive bad IPC");
    assert!(matches!(resp, IpcResponse::Ok { .. }));

    let _ = IpcClient::send(&sock, &IpcRequest::Stop);
    let status = child.wait().expect("wait daemon");
    assert!(status.success());
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn aud02_unrelated_hotplug_and_partial_release_preserve_ff_route_key() {
    let prof_yaml = r#"
virtual_devices:
  joystick: true
maps:
  - { from: wheel.BTN_TRIGGER, to: joy_btn:1 }
  - { from: stick.BTN_TRIGGER, to: joy_btn:2 }
"#;

    let mut backend = FakeBackend::new(
        vec![("wheel", WHEEL_YAML), ("stick", STICK_YAML)],
        vec![("sim", prof_yaml)],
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
    backend.add_hardware(wheel_hw);
    backend.add_hardware(stick_hw);

    let cfg = backend.load_config().unwrap();
    let hw = backend.hardware_infos();
    let mut state = DaemonState::new(backend, cfg, NoopObserver);
    state.sync_hardware(hw);
    state.switch_profile("sim").unwrap();

    let key_initial = state.ff_routing_key();
    assert!(key_initial.phys.is_some());
    assert_eq!(key_initial.vdevs.len(), 1);

    // Unrelated USB device hotplug add/remove must not alter the FF route key.
    state.handle_hotplug(HotplugEvent::Added(PhysicalDeviceInfo {
        path: PathBuf::from("/dev/input/event99"),
        vendor: 0x1234,
        product: 0x5678,
        name: "USB Headset".into(),
        phys: "usb-audio".into(),
    }));
    assert_eq!(state.ff_routing_key(), key_initial);

    state.handle_hotplug(HotplugEvent::Removed(PathBuf::from("/dev/input/event99")));
    assert_eq!(state.ff_routing_key(), key_initial);

    // Releasing/grabbing a non-FF device (`stick`) must not alter the FF route key.
    state.release(Some("stick")).unwrap();
    assert_eq!(state.ff_routing_key(), key_initial);
    state.grab(Some("stick")).unwrap();
    assert_eq!(state.ff_routing_key(), key_initial);

    // Releasing the actual `ff_target` (`wheel`) MUST change the FF route key.
    state.release(Some("wheel")).unwrap();
    assert_ne!(state.ff_routing_key(), key_initial);
    assert!(state.ff_routing_key().phys.is_none());
}

#[test]
fn aud03_uinput_creation_failure_is_transactional_and_never_panics() {
    let prof_a = r#"
virtual_devices:
  keyboard: true
maps:
  - { from: stick.BTN_TRIGGER, to: key:KEY_SPACE }
"#;
    let prof_b = r#"
virtual_devices:
  keyboard: true
  gamepad: true
maps:
  - { from: stick.BTN_TRIGGER, to: gamepad_btn:A }
"#;

    let mut backend = FakeBackend::new(
        vec![("stick", STICK_YAML)],
        vec![("a", prof_a), ("b", prof_b)],
    );
    let stick_hw = FakeEvdevShared::new(PhysicalDeviceInfo {
        path: PathBuf::from("/dev/input/event1"),
        vendor: 0x231d,
        product: 0x0200,
        name: "Stick".into(),
        phys: "usb-1".into(),
    });
    backend.add_hardware(stick_hw);

    let cfg = backend.load_config().unwrap();
    let hw = backend.hardware_infos();
    let mut state = DaemonState::new(backend, cfg, NoopObserver);
    state.sync_hardware(hw);
    state.switch_profile("a").unwrap();

    // Inject failure on VGamepad creation during switch to profile B.
    state.backend_mut().fail_uinput_kind = Some(VirtualDeviceKind::VGamepad);
    let err = state.switch_profile("b").unwrap_err();
    assert!(err.contains("VGamepad"));

    // Active profile, physical_devices length, and existing VKeyboard must remain intact.
    assert_eq!(state.active_profile().name, "a");
    assert_eq!(
        state.physical_devices().len(),
        state.active_profile().devices().len()
    );
    assert!(state.virtual_device(VirtualDeviceKind::VKeyboard).is_some());

    // Subsequent release/grab/hotplug must not panic.
    state.release(None).unwrap();
    state.grab(None).unwrap();
    state.handle_hotplug(HotplugEvent::Added(PhysicalDeviceInfo {
        path: PathBuf::from("/dev/input/event2"),
        vendor: 0x9999,
        product: 0x8888,
        name: "Other".into(),
        phys: "usb-2".into(),
    }));

    // Same transactional guarantee on hot_reload when new config enables failing VGamepad.
    state.backend_mut().profiles_yaml = vec![("a".to_string(), prof_b.to_string())];
    assert!(state.hot_reload().is_err());
    assert_eq!(state.active_profile().name, "a");
    assert_eq!(
        state.physical_devices().len(),
        state.active_profile().devices().len()
    );
    // Config must have rolled back to the previous working version.
    assert!(!state.config().profile("a").unwrap().virtual_devices.gamepad);
}

#[test]
fn aud04_enodev_on_read_detaches_device_clears_outputs_and_bumps_fd_gen() {
    let prof_yaml = r#"
virtual_devices:
  keyboard: true
maps:
  - { from: stick.BTN_TRIGGER, to: key:KEY_SPACE }
"#;
    let mut backend = FakeBackend::new(vec![("stick", STICK_YAML)], vec![("p", prof_yaml)]);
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
    let mut state = DaemonState::new(backend, cfg, NoopObserver);
    state.sync_hardware(hw);
    state.switch_profile("p").unwrap();

    // Press button so KEY_SPACE is held.
    stick_hw
        .borrow_mut()
        .push(InputEvent::new(EV_KEY, BTN_TRIGGER, 1));
    state.process_device_events(0, 100).unwrap();
    assert_eq!(
        state.backend().take_outputs(),
        vec![OutputEvent::new(
            VirtualDeviceKind::VKeyboard,
            EV_KEY,
            KEY_SPACE,
            1
        )]
    );

    // Simulate USB unplug returning ENODEV on read.
    let gen_before = state.fd_generation();
    stick_hw.borrow_mut().next_read_errno = Some(libc::ENODEV);
    state.process_device_events(0, 200).unwrap();

    assert_ne!(state.fd_generation(), gen_before);
    assert!(state.physical_devices()[0].is_none());
    assert_eq!(
        state.backend().take_outputs(),
        vec![OutputEvent::new(
            VirtualDeviceKind::VKeyboard,
            EV_KEY,
            KEY_SPACE,
            0
        )]
    );
}

#[test]
fn aud05_sigterm_shuts_down_daemon_cleanly_and_removes_runtime_files() {
    let tmp = unique_tmp_dir("aud05");
    let sock = tmp.join("cpit.sock");
    let lock = tmp.join("cpit.lock");
    let state_file = tmp.join("state.json");

    let mut child = Command::new(env!("CARGO_BIN_EXE_cpit"))
        .arg("--config-dir")
        .arg(&tmp)
        .arg("--socket")
        .arg(&sock)
        .arg("--lock")
        .arg(&lock)
        .arg("--state-file")
        .arg(&state_file)
        .arg("daemon")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn daemon");

    wait_for_daemon_ping(&sock);

    // Wait briefly for telemetry worker to materialize state.json.
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(2) && !state_file.exists() {
        thread::sleep(Duration::from_millis(15));
    }
    assert!(state_file.exists(), "state.json should exist while running");

    // Send SIGTERM to the daemon process.
    let pid = child.id() as libc::pid_t;
    // SAFETY: sending SIGTERM to our own spawned child process.
    let rc = unsafe { libc::kill(pid, libc::SIGTERM) };
    assert_eq!(rc, 0, "kill(SIGTERM) should succeed");

    let status = child.wait().expect("wait daemon after SIGTERM");
    assert!(
        status.success(),
        "daemon should exit cleanly (code 0) on SIGTERM, got {status:?}"
    );
    assert!(
        !state_file.exists(),
        "state.json should be removed on SIGTERM shutdown"
    );
    assert!(
        !sock.exists(),
        "cpit.sock should be removed on SIGTERM shutdown"
    );
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn aud06_inline_str_supports_max_255_byte_capacity_and_utf8_truncation() {
    use cpit::telemetry::InlineStr;

    let long_ascii = "a".repeat(300);
    let s = InlineStr::<255>::from_str_trunc(&long_ascii);
    assert_eq!(s.as_str().len(), 255);

    // 64 * 4 = 256 bytes of 4-byte emoji -> must truncate cleanly to 252 bytes (63 emoji).
    let long_utf8 = "🎮".repeat(64);
    let u = InlineStr::<255>::from_str_trunc(&long_utf8);
    assert_eq!(u.as_str().len(), 252);
    assert_eq!(u.as_str().chars().count(), 63);
}

#[test]
fn aud07_large_burst_and_reset_all_exceeding_64_outputs_never_drop_events() {
    // 10 physical buttons each fanning out via `multi` to 8 virtual keys = 80 simultaneous held keys (> 64).
    let mut prof_yaml = String::from("virtual_devices:\n  keyboard: true\nmaps:\n");
    for i in 0..10u16 {
        let btn_name = format!("BTN_TRIGGER_HAPPY{}", i + 1);
        let keys: Vec<String> = (0..8)
            .map(|k| {
                let key_idx = i * 8 + k;
                if key_idx < 56 {
                    format!("joy_btn:{}", key_idx + 1)
                } else {
                    let k_names = [
                        "KEY_A", "KEY_B", "KEY_C", "KEY_D", "KEY_E", "KEY_F", "KEY_G", "KEY_H",
                        "KEY_I", "KEY_J", "KEY_K", "KEY_L", "KEY_M", "KEY_N", "KEY_O", "KEY_P",
                        "KEY_Q", "KEY_R", "KEY_S", "KEY_T", "KEY_U", "KEY_V", "KEY_W", "KEY_X",
                    ];
                    format!("key:{}", k_names[(key_idx - 56) as usize])
                }
            })
            .collect();
        prof_yaml.push_str(&format!(
            "  - {{ from: stick.{btn_name}, to: {{ multi: [{}] }} }}\n",
            keys.join(", ")
        ));
    }
    prof_yaml = prof_yaml.replace(
        "virtual_devices:\n  keyboard: true",
        "virtual_devices:\n  keyboard: true\n  joystick: true",
    );

    let mut backend = FakeBackend::new(vec![("stick", STICK_YAML)], vec![("big", &prof_yaml)]);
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
    let mut state = DaemonState::new(backend, cfg, NoopObserver);
    state.sync_hardware(hw);
    state.switch_profile("big").unwrap();

    // Press all 10 buttons in a single burst -> produces 80 press events (> OutBuf<64>).
    {
        let mut s = stick_hw.borrow_mut();
        for i in 0..10u16 {
            s.push(InputEvent::new(EV_KEY, BTN_TRIGGER_HAPPY1 + i, 1));
        }
    }
    state.process_device_events(0, 100).unwrap();
    let presses = state.backend().take_outputs();
    assert_eq!(
        presses.len(),
        80,
        "all 80 press events must be flushed without dropping"
    );
    assert!(presses.iter().all(|e| e.value == 1));

    // Switch to idle -> reset_all_streaming must emit all 80 release events with 0 drops.
    state.switch_profile("idle").unwrap();
    let releases = state.backend().take_outputs();
    assert_eq!(
        releases.len(),
        80,
        "all 80 release events must be flushed on reset_all without dropping"
    );
    assert!(releases.iter().all(|e| e.value == 0));
}

#[test]
fn aud08_hotplug_filter_excludes_all_cpit_virtual_devices_but_allows_real_xbox360() {
    use cpit::io::udev::is_cpit_virtual_device_name;
    use cpit::io::uinput::VirtualDeviceDescriptor;

    for kind in [
        VirtualDeviceKind::VKeyboard,
        VirtualDeviceKind::VMouse,
        VirtualDeviceKind::VJoystick,
        VirtualDeviceKind::VGamepad,
    ] {
        let desc = VirtualDeviceDescriptor::for_kind(kind, 16);
        assert!(
            is_cpit_virtual_device_name(desc.name),
            "expected '{}' to be filtered as a CPit virtual device",
            desc.name
        );
    }

    assert!(!is_cpit_virtual_device_name("Microsoft X-Box 360 pad"));
    assert!(!is_cpit_virtual_device_name(
        "Logitech G920 Driving Force Racing Wheel"
    ));
}

#[test]
fn aud09_compile_rejects_mismatched_io_types_disabled_vdevices_and_non_finite_params() {
    use cpit::config::ConfigSet;

    // 1. Axis input bound to button translator (`btn_to_btn`).
    let bad_in = r#"
virtual_devices: { keyboard: true }
maps:
  - { from: stick.ABS_X, to: key:KEY_SPACE }
"#;
    assert!(ConfigSet::load_from_sources(&[("stick", STICK_YAML)], &[("p", bad_in)]).is_err());

    // 2. Button input bound to axis translator (`axis_to_axis`).
    let bad_in2 = r#"
virtual_devices: { joystick: true }
maps:
  - { from: stick.BTN_TRIGGER, to: { axis_to_axis: { out: joy_axis:ABS_X } } }
"#;
    assert!(ConfigSet::load_from_sources(&[("stick", STICK_YAML)], &[("p", bad_in2)]).is_err());

    // 3. Relative input (`REL_X`) rejected until a relative translator exists.
    let bad_rel = r#"
virtual_devices: { mouse: true }
maps:
  - { from: stick.REL_X, to: { btn_to_rel: { out: mouse_rel:REL_X, step: 1 } } }
"#;
    assert!(ConfigSet::load_from_sources(&[("stick", STICK_YAML)], &[("p", bad_rel)]).is_err());

    // 4. Mismatched output type (`axis_to_axis` targeting `key:KEY_SPACE`).
    let bad_out = r#"
virtual_devices: { keyboard: true }
maps:
  - { from: stick.ABS_X, to: { axis_to_axis: { out: key:KEY_SPACE } } }
"#;
    assert!(ConfigSet::load_from_sources(&[("stick", STICK_YAML)], &[("p", bad_out)]).is_err());

    // 5. Output targeting a disabled virtual device.
    let disabled_vdev = r#"
virtual_devices: { joystick: true }
maps:
  - { from: stick.BTN_TRIGGER, to: key:KEY_SPACE }
"#;
    assert!(
        ConfigSet::load_from_sources(&[("stick", STICK_YAML)], &[("p", disabled_vdev)]).is_err()
    );

    // 6. Non-finite float parameter (`sensitivity: .nan` / `.inf`).
    let non_finite = r#"
virtual_devices: { joystick: true }
maps:
  - { from: stick.ABS_X, to: { axis_to_axis: { out: joy_axis:ABS_X, sensitivity: .nan } } }
"#;
    assert!(ConfigSet::load_from_sources(&[("stick", STICK_YAML)], &[("p", non_finite)]).is_err());
}

#[test]
fn aud10_companion_axis_offset_and_get_axis_respect_vgamepad_trigger_range() {
    let prof_yaml = r#"
virtual_devices:
  gamepad: true
maps:
  - from: stick.ABS_Z
    to:
      axis_to_axis:
        out: gamepad_axis:ABS_Z
        out_min: 0
        out_max: 255
"#;
    let mut backend = FakeBackend::new(vec![("stick", STICK_YAML)], vec![("gp", prof_yaml)]);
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
    let mut state = DaemonState::new(backend, cfg, NoopObserver);
    state.sync_hardware(hw);
    state.switch_profile("gp").unwrap();

    // Physical midpoint (0 in -32767..32767) -> 128 on VGamepad trigger (0..255).
    stick_hw
        .borrow_mut()
        .push(InputEvent::new(EV_ABS, ABS_Z, 0));
    state.process_device_events(0, 100).unwrap();
    let outputs = state.backend().take_outputs();
    assert_eq!(outputs.last().unwrap().value, 128);

    // `get_axis_base` should report ~0.0 (midpoint of 0..255), NOT 128/32767.
    let base_norm = state.get_axis_base("gamepad_axis:ABS_Z").unwrap();
    assert!(
        base_norm.abs() < 0.02,
        "expected ~0.0 for midpoint of 0..255 trigger, got {base_norm}"
    );

    // Apply +1.0 offset -> adds ~128 and clamps to 255 (NOT 32767!).
    state
        .set_axis_offset("gamepad_axis:ABS_Z", 1.0, 500, 200)
        .unwrap();
    let offset_out = state.backend().take_outputs();
    assert_eq!(offset_out.last().unwrap().value, 255);

    // Apply -2.0 offset -> clamps to 0 (NOT -32767!).
    state
        .set_axis_offset("gamepad_axis:ABS_Z", -2.0, 500, 300)
        .unwrap();
    let offset_low = state.backend().take_outputs();
    assert_eq!(offset_low.last().unwrap().value, 0);
}

#[test]
fn aud14_syn_dropped_clears_held_device_outputs_without_stuck_keys() {
    let prof_yaml = r#"
virtual_devices:
  keyboard: true
maps:
  - { from: stick.BTN_TRIGGER, to: key:KEY_SPACE }
"#;
    let mut backend = FakeBackend::new(vec![("stick", STICK_YAML)], vec![("p", prof_yaml)]);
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
    let mut state = DaemonState::new(backend, cfg, NoopObserver);
    state.sync_hardware(hw);
    state.switch_profile("p").unwrap();

    // Hold BTN_TRIGGER -> KEY_SPACE pressed.
    stick_hw
        .borrow_mut()
        .push(InputEvent::new(EV_KEY, BTN_TRIGGER, 1));
    state.process_device_events(0, 100).unwrap();
    assert_eq!(
        state.backend().take_outputs(),
        vec![OutputEvent::new(
            VirtualDeviceKind::VKeyboard,
            EV_KEY,
            KEY_SPACE,
            1
        )]
    );

    // Kernel injects EV_SYN / SYN_DROPPED -> daemon must release held KEY_SPACE.
    stick_hw
        .borrow_mut()
        .push(InputEvent::new(EV_SYN, SYN_DROPPED, 0));
    state.process_device_events(0, 200).unwrap();
    assert_eq!(
        state.backend().take_outputs(),
        vec![OutputEvent::new(
            VirtualDeviceKind::VKeyboard,
            EV_KEY,
            KEY_SPACE,
            0
        )]
    );
}
