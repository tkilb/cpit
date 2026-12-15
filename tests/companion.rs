//! Integration and unit tests for Companion IPC (`Hello`, `ListProfiles`, `cpit profiles`)
//! and edge-triggered `signal` telemetry hooks for sim-rig toys.

mod common;

use std::fs;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use common::{FakeBackend, FakeEvdevShared};
use cpit::cli::format_watch_line;
use cpit::compiler::CompileError;
use cpit::config::validate::ConfigError;
use cpit::config::ConfigSet;
use cpit::daemon::state::{DaemonBackend, DaemonState};
use cpit::event_codes::*;
use cpit::io::ipc::IpcClient;
use cpit::io::traits::PhysicalDeviceInfo;
use cpit::protocol::{
    read_frame, IpcRequest, IpcResponse, TelemetryEvent, TelemetrySnapshot, IPC_PROTOCOL_VERSION,
};
use cpit::telemetry::spawn_telemetry;
use cpit::types::{
    InputEvent, NoopObserver, OutBuf, OutputEvent, StateEvent, StateObserver, VirtualDeviceKind,
};

#[derive(Default)]
struct RecordingObserver {
    events: Vec<(String, bool)>,
}

impl StateObserver for RecordingObserver {
    fn on_state_event(&mut self, event: StateEvent<'_>) {
        if let StateEvent::Signal { name, active } = event {
            self.events.push((name.to_string(), active));
        }
    }
}

fn unique_temp_dir(prefix: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("{prefix}_{}_{nanos}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn signal_emits_edge_transitions_and_resets_cleanly() {
    let dev_yaml = "match: { name: Sim Stick }\n";
    let prof_yaml = r#"
virtual_devices:
  keyboard: true
maps:
  - name: Eject
    from: stick.BTN_TRIGGER
    to:
      - key:KEY_E
      - signal:eject_led
  - from: stick.BTN_THUMB
    to:
      signal: cockpit_horn
"#;
    let cfg = ConfigSet::load_from_sources(&[("stick", dev_yaml)], &[("sim", prof_yaml)]).unwrap();
    let mut profile = cfg.compile_profile("sim").unwrap();
    let idx = profile.device_index("stick").unwrap();
    let mut out = OutBuf::new();
    let mut obs = RecordingObserver::default();

    // Press BTN_TRIGGER -> emits virtual key AND signal=true.
    profile.handle_event(
        idx,
        InputEvent::new(EV_KEY, BTN_TRIGGER, 1),
        0,
        &mut out,
        &mut obs,
    );
    assert_eq!(out.len(), 1);
    assert_eq!(out.as_slice()[0].code, KEY_E);
    assert_eq!(out.as_slice()[0].value, 1);
    assert_eq!(obs.events, vec![("eject_led".to_string(), true)]);

    // Repeat press (value=1 again) -> ignored (strictly edge-triggered).
    out.clear();
    profile.handle_event(
        idx,
        InputEvent::new(EV_KEY, BTN_TRIGGER, 1),
        1_000,
        &mut out,
        &mut obs,
    );
    assert_eq!(obs.events.len(), 1);

    // Release -> emits signal=false.
    out.clear();
    profile.handle_event(
        idx,
        InputEvent::new(EV_KEY, BTN_TRIGGER, 0),
        2_000,
        &mut out,
        &mut obs,
    );
    assert_eq!(
        obs.events,
        vec![
            ("eject_led".to_string(), true),
            ("eject_led".to_string(), false),
        ]
    );

    // Press BTN_THUMB (standalone signal, no virtual output) then reset_all -> clears signal.
    out.clear();
    obs.events.clear();
    profile.handle_event(
        idx,
        InputEvent::new(EV_KEY, BTN_THUMB, 1),
        3_000,
        &mut out,
        &mut obs,
    );
    assert!(out.is_empty());
    assert_eq!(obs.events, vec![("cockpit_horn".to_string(), true)]);

    profile.reset_all(&mut out, &mut obs);
    assert_eq!(
        obs.events,
        vec![
            ("cockpit_horn".to_string(), true),
            ("cockpit_horn".to_string(), false),
        ]
    );
}

#[test]
fn signal_rejects_analog_axis_inputs_at_compile_time() {
    let dev_yaml = "match: { name: Sim Stick }\n";
    let prof_yaml = r#"
maps:
  - from: stick.ABS_X
    to: signal:analog_flood
"#;
    let err =
        ConfigSet::load_from_sources(&[("stick", dev_yaml)], &[("sim", prof_yaml)]).unwrap_err();
    match err {
        ConfigError::Compile {
            source:
                CompileError::InvalidInputType {
                    translator: "signal",
                    got_ev_type,
                    ..
                },
            ..
        } => {
            assert_eq!(got_ev_type, EV_ABS);
        }
        other => panic!("expected InvalidInputType for signal on EV_ABS, got {other:?}"),
    }
}

#[test]
fn signal_rejects_empty_name() {
    let dev_yaml = "match: { name: Sim Stick }\n";
    let prof_yaml = r#"
maps:
  - from: stick.BTN_TRIGGER
    to: "signal:   "
"#;
    let err =
        ConfigSet::load_from_sources(&[("stick", dev_yaml)], &[("sim", prof_yaml)]).unwrap_err();
    assert!(
        err.to_string().contains("signal"),
        "expected signal validation error, got: {err}"
    );
}

#[test]
fn signal_streams_through_telemetry_worker_and_formats_for_watch() {
    let (mut obs, ctrl) = spawn_telemetry(None).unwrap();
    let (client_stream, server_stream) = UnixStream::pair().unwrap();
    client_stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    ctrl.add_watcher(server_stream);

    let mut reader = client_stream;
    let initial: TelemetrySnapshot = read_frame(&mut reader).unwrap();
    assert_eq!(initial.last_event, Some(TelemetryEvent::Snapshot));

    obs.on_state_event(StateEvent::Signal {
        name: "weapons_fire",
        active: true,
    });
    let on_snap: TelemetrySnapshot = read_frame(&mut reader).unwrap();
    assert_eq!(
        on_snap.last_event,
        Some(TelemetryEvent::Signal {
            name: "weapons_fire".to_string(),
            active: true,
        })
    );
    assert_eq!(format_watch_line(&on_snap), "[signal] weapons_fire: on");

    obs.on_state_event(StateEvent::Signal {
        name: "weapons_fire",
        active: false,
    });
    let off_snap: TelemetrySnapshot = read_frame(&mut reader).unwrap();
    assert_eq!(format_watch_line(&off_snap), "[signal] weapons_fire: off");

    ctrl.shutdown();
}

#[test]
fn daemon_ipc_hello_and_list_profiles_and_cli_profiles() {
    let dir = unique_temp_dir("cpit_companion_ipc");
    let cfg_dir = dir.join("config");
    fs::create_dir_all(cfg_dir.join("devices")).unwrap();
    fs::create_dir_all(cfg_dir.join("profiles")).unwrap();

    fs::write(
        cfg_dir.join("profiles/alpha.yaml"),
        "virtual_devices: {}\nmaps: []\n",
    )
    .unwrap();
    fs::write(
        cfg_dir.join("profiles/beta.yaml"),
        "virtual_devices: {}\nmaps: []\n",
    )
    .unwrap();

    let sock = dir.join("cpit.sock");
    let lock = dir.join("cpit.lock");
    let state_file = dir.join("state/state.json");
    let bin = env!("CARGO_BIN_EXE_cpit");

    let mut daemon = Command::new(bin)
        .args([
            "--config-dir",
            cfg_dir.to_str().unwrap(),
            "--socket",
            sock.to_str().unwrap(),
            "--lock",
            lock.to_str().unwrap(),
            "--state-file",
            state_file.to_str().unwrap(),
            "daemon",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    // Wait for socket readiness.
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if let Ok(IpcResponse::Hello {
            protocol_version,
            version,
        }) = IpcClient::send(&sock, &IpcRequest::Hello)
        {
            assert_eq!(protocol_version, IPC_PROTOCOL_VERSION);
            assert!(!version.is_empty());
            break;
        }
        assert!(Instant::now() < deadline, "daemon did not become ready");
        thread::sleep(Duration::from_millis(20));
    }

    // ListProfiles while idle.
    let resp = IpcClient::send(&sock, &IpcRequest::ListProfiles).unwrap();
    assert_eq!(
        resp,
        IpcResponse::Profiles {
            active_profile: "idle".to_string(),
            profiles: vec!["alpha".to_string(), "beta".to_string()],
        }
    );

    // Switch to beta and verify via `cpit profiles` CLI.
    let _ = IpcClient::send(
        &sock,
        &IpcRequest::SwitchProfile {
            name: "beta".to_string(),
        },
    )
    .unwrap();

    let cli_out = Command::new(bin)
        .args(["--socket", sock.to_str().unwrap(), "profiles"])
        .output()
        .unwrap();
    assert!(cli_out.status.success());
    let stdout = String::from_utf8_lossy(&cli_out.stdout);
    assert!(stdout.contains("Active: beta"), "stdout was: {stdout}");
    assert!(stdout.contains("  alpha"), "stdout was: {stdout}");
    assert!(stdout.contains("* beta"), "stdout was: {stdout}");

    // Stop daemon cleanly.
    let _ = IpcClient::send(&sock, &IpcRequest::Stop);
    let _ = daemon.wait();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn ipc_tap_and_hold_emit_and_auto_clear_outputs() {
    let prof_yaml = r#"
virtual_devices:
  keyboard: true
  joystick: false
maps: []
"#;
    let mut backend = FakeBackend::new(vec![], vec![("sim", prof_yaml)]);
    let cfg = backend.load_config().unwrap();
    let mut state = DaemonState::new(backend, cfg, NoopObserver);

    // Rejects Tap when V-Keyboard is not active (idle profile).
    let err = state.handle_ipc_at(
        IpcRequest::Tap {
            target: "key:KEY_V".into(),
            duration_ms: 50,
        },
        1_000_000,
    );
    assert!(matches!(err, IpcResponse::Error { .. }));

    state.switch_profile("sim").unwrap();

    // Rejects non-button axis targets and invalid durations.
    assert!(matches!(
        state.handle_ipc_at(
            IpcRequest::Tap {
                target: "joy_axis:ABS_X".into(),
                duration_ms: 50,
            },
            1_000_000,
        ),
        IpcResponse::Error { .. }
    ));
    assert!(matches!(
        state.handle_ipc_at(
            IpcRequest::Tap {
                target: "key:KEY_V".into(),
                duration_ms: 0,
            },
            1_000_000,
        ),
        IpcResponse::Error { .. }
    ));

    // Tap KEY_V for 50ms: emits press immediately, schedules deadline, releases on tick.
    let ok = state.handle_ipc_at(
        IpcRequest::Tap {
            target: "key:KEY_V".into(),
            duration_ms: 50,
        },
        10_000_000,
    );
    assert!(matches!(ok, IpcResponse::Ok { .. }));
    assert_eq!(state.next_deadline(), Some(60_000_000));
    assert_eq!(
        state.backend().take_outputs(),
        vec![OutputEvent::new(
            VirtualDeviceKind::VKeyboard,
            EV_KEY,
            KEY_V,
            1
        )]
    );

    // Advance past 60ms deadline: KEY_V released cleanly.
    state.process_tick(60_000_000).unwrap();
    assert_eq!(state.next_deadline(), None);
    assert_eq!(
        state.backend().take_outputs(),
        vec![OutputEvent::new(
            VirtualDeviceKind::VKeyboard,
            EV_KEY,
            KEY_V,
            0
        )]
    );

    // Hold KEY_X on, then release via `cpit release` (all) -> KEY_X auto-released!
    assert!(matches!(
        state.handle_ipc_at(
            IpcRequest::Hold {
                target: "key:KEY_X".into(),
                active: true,
            },
            70_000_000,
        ),
        IpcResponse::Ok { .. }
    ));
    state.release(None).unwrap();
    assert_eq!(
        state.backend().take_outputs(),
        vec![
            OutputEvent::new(VirtualDeviceKind::VKeyboard, EV_KEY, KEY_X, 1),
            OutputEvent::new(VirtualDeviceKind::VKeyboard, EV_KEY, KEY_X, 0),
        ]
    );

    // Hold KEY_X on and explicitly release via Hold { active: false }.
    assert!(matches!(
        state.handle_ipc_at(
            IpcRequest::Hold {
                target: "key:KEY_X".into(),
                active: true,
            },
            80_000_000,
        ),
        IpcResponse::Ok { .. }
    ));
    assert!(matches!(
        state.handle_ipc_at(
            IpcRequest::Hold {
                target: "key:KEY_X".into(),
                active: false,
            },
            90_000_000,
        ),
        IpcResponse::Ok { .. }
    ));
    assert_eq!(
        state.backend().take_outputs(),
        vec![
            OutputEvent::new(VirtualDeviceKind::VKeyboard, EV_KEY, KEY_X, 1),
            OutputEvent::new(VirtualDeviceKind::VKeyboard, EV_KEY, KEY_X, 0),
        ]
    );
}

#[test]
fn ipc_axis_offset_blends_clamps_expires_and_clears_on_release() {
    let dev_yaml = r#"
match:
  vendor: 0x1234
  product: 0x5678
axes:
  ABS_Y:
    min: -32767
    max: 32767
"#;
    let prof_yaml = r#"
virtual_devices:
  joystick: true
maps:
  - from: stick.ABS_Y
    to:
      axis_to_axis:
        out: joy_axis:ABS_Y
"#;
    let mut backend = FakeBackend::new(vec![("stick", dev_yaml)], vec![("flight", prof_yaml)]);
    let stick_hw = FakeEvdevShared::new(PhysicalDeviceInfo {
        path: PathBuf::from("/dev/input/event0"),
        vendor: 0x1234,
        product: 0x5678,
        name: "Test Stick".into(),
        phys: "usb-0".into(),
    });
    backend.add_hardware(stick_hw.clone());

    let cfg = backend.load_config().unwrap();
    let hw = backend.hardware_infos();
    let mut state = DaemonState::new(backend, cfg, NoopObserver);
    state.sync_hardware(hw);
    state.switch_profile("flight").unwrap();
    state.backend().take_outputs();

    // Validation: non-axis target, out-of-range offset, NaN, and excessive TTL are rejected.
    assert!(matches!(
        state.handle_ipc_at(
            IpcRequest::AxisOffset {
                target: "joy_btn:1".into(),
                offset: 0.1,
                ttl_ms: 250,
            },
            0,
        ),
        IpcResponse::Error { .. }
    ));
    assert!(matches!(
        state.handle_ipc_at(
            IpcRequest::AxisOffset {
                target: "joy_axis:ABS_Y".into(),
                offset: 2.5,
                ttl_ms: 250,
            },
            0,
        ),
        IpcResponse::Error { .. }
    ));
    assert!(matches!(
        state.handle_ipc_at(
            IpcRequest::AxisOffset {
                target: "joy_axis:ABS_Y".into(),
                offset: f32::NAN,
                ttl_ms: 250,
            },
            0,
        ),
        IpcResponse::Error { .. }
    ));
    assert!(matches!(
        state.handle_ipc_at(
            IpcRequest::AxisOffset {
                target: "joy_axis:ABS_Y".into(),
                offset: 0.1,
                ttl_ms: 10_000,
            },
            0,
        ),
        IpcResponse::Error { .. }
    ));

    // Apply +0.10 offset at t=10ms with 250ms TTL (base=0 -> +3277).
    assert!(matches!(
        state.handle_ipc_at(
            IpcRequest::AxisOffset {
                target: "joy_axis:ABS_Y".into(),
                offset: 0.1,
                ttl_ms: 250,
            },
            10_000_000,
        ),
        IpcResponse::Ok { .. }
    ));
    assert_eq!(state.next_deadline(), Some(260_000_000));
    assert_eq!(
        state.backend().take_outputs(),
        vec![OutputEvent::new(
            VirtualDeviceKind::VJoystick,
            EV_ABS,
            ABS_Y,
            3277
        )]
    );

    // Physical stick deflects to +10000 -> blends additively to 13277.
    stick_hw
        .borrow_mut()
        .push(InputEvent::new(EV_ABS, ABS_Y, 10_000));
    state.process_device_events(0, 50_000_000).unwrap();
    assert_eq!(
        state.backend().take_outputs(),
        vec![OutputEvent::new(
            VirtualDeviceKind::VJoystick,
            EV_ABS,
            ABS_Y,
            13_277
        )]
    );

    // Physical stick deflects to +32000 -> clamps cleanly to +32767.
    stick_hw
        .borrow_mut()
        .push(InputEvent::new(EV_ABS, ABS_Y, 32_000));
    state.process_device_events(0, 100_000_000).unwrap();
    assert_eq!(
        state.backend().take_outputs(),
        vec![OutputEvent::new(
            VirtualDeviceKind::VJoystick,
            EV_ABS,
            ABS_Y,
            32_767
        )]
    );

    // GetAxis returns the underlying physical base (~32000/32767), excluding active AxisOffset.
    match state.handle_ipc_at(
        IpcRequest::GetAxis {
            target: "joy_axis:ABS_Y".into(),
        },
        110_000_000,
    ) {
        IpcResponse::AxisValue { value } => {
            assert!((value - (32_000.0 / 32_767.0)).abs() < 1e-4);
        }
        other => panic!("expected AxisValue, got {other:?}"),
    }

    // Deadman TTL expires at t=260ms -> restores exact physical base (+32000)!
    state.process_tick(260_000_000).unwrap();
    assert_eq!(state.next_deadline(), None);
    assert_eq!(
        state.backend().take_outputs(),
        vec![OutputEvent::new(
            VirtualDeviceKind::VJoystick,
            EV_ABS,
            ABS_Y,
            32_000
        )]
    );

    // Re-apply offset and verify `release(None)` clears it back to base before reset.
    assert!(matches!(
        state.handle_ipc_at(
            IpcRequest::AxisOffset {
                target: "joy_axis:ABS_Y".into(),
                offset: -0.2,
                ttl_ms: 500,
            },
            300_000_000,
        ),
        IpcResponse::Ok { .. }
    ));
    state.backend().take_outputs();
    state.release(None).unwrap();
    assert_eq!(state.next_deadline(), None);
    let released_out = state.backend().take_outputs();
    assert!(released_out.contains(&OutputEvent::new(
        VirtualDeviceKind::VJoystick,
        EV_ABS,
        ABS_Y,
        0
    )));
}
