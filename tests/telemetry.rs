//! Integration tests for v2 State Telemetry (`state.json` and `cpit watch --json`).

use std::fs;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use cpit::cli::format_watch_line;
use cpit::config::ir::TranslatorSpec;
use cpit::config::ConfigSet;
use cpit::io::ipc::IpcClient;
use cpit::protocol::{IpcRequest, IpcResponse, TelemetryEvent, TelemetrySnapshot};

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
fn yaml_toggle_inherits_map_entry_name_when_omitted() {
    let dev_yaml = "match: { name: Test Stick }\n";
    let prof_yaml = r#"
virtual_devices:
  keyboard: true
maps:
  - name: Night Vision
    from: stick.BTN_TRIGGER
    to: { toggle: { out: key:KEY_N } }
  - name: Override Entry
    from: stick.BTN_THUMB
    to: { toggle: { name: custom_toggle, out: key:KEY_O } }
"#;
    let cfg = ConfigSet::load_from_sources(&[("stick", dev_yaml)], &[("sim", prof_yaml)]).unwrap();
    let prof = cfg.profile("sim").unwrap();
    assert_eq!(prof.mappings.len(), 2);

    match &prof.mappings[0].spec {
        TranslatorSpec::Toggle { name, .. } => {
            assert_eq!(name.as_deref(), Some("Night Vision"));
        }
        other => panic!("expected Toggle, got {other:?}"),
    }
    match &prof.mappings[1].spec {
        TranslatorSpec::Toggle { name, .. } => {
            assert_eq!(name.as_deref(), Some("custom_toggle"));
        }
        other => panic!("expected Toggle, got {other:?}"),
    }
}

#[test]
fn format_watch_line_renders_human_readable_events() {
    let mut snap = TelemetrySnapshot {
        profile: "mw5".into(),
        ..Default::default()
    };
    snap.last_event = Some(TelemetryEvent::ProfileChanged { name: "mw5".into() });
    assert_eq!(format_watch_line(&snap), "[profile] mw5");

    snap.last_event = Some(TelemetryEvent::ToggleChanged {
        name: "night_vision".into(),
        active: true,
    });
    assert_eq!(format_watch_line(&snap), "[toggle] night_vision: on");

    snap.last_event = Some(TelemetryEvent::LayerChanged {
        name: "precision".into(),
        active: false,
    });
    assert_eq!(format_watch_line(&snap), "[layer] precision: off");

    snap.last_event = Some(TelemetryEvent::DeviceGrabChanged {
        device_id: "g920".into(),
        grabbed: false,
    });
    assert_eq!(format_watch_line(&snap), "[device] g920: released");
}

#[test]
fn daemon_writes_state_json_and_streams_cpit_watch_json() {
    let dir = unique_temp_dir("cpit_watch_e2e");
    let cfg_dir = dir.join("config");
    fs::create_dir_all(cfg_dir.join("devices")).unwrap();
    fs::create_dir_all(cfg_dir.join("profiles")).unwrap();

    // Profile with no virtual devices so the test needs zero /dev/uinput privileges.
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

    // 1. Start daemon with custom --state-file.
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
        .expect("spawn cpit daemon");

    // Wait for daemon IPC readiness.
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if matches!(
            IpcClient::send(&sock, &IpcRequest::Ping),
            Ok(IpcResponse::Ok { .. })
        ) {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert!(
        matches!(
            IpcClient::send(&sock, &IpcRequest::Ping),
            Ok(IpcResponse::Ok { .. })
        ),
        "daemon did not become ready"
    );

    // 2. Verify initial state.json exists with profile "idle".
    let initial_state: TelemetrySnapshot = {
        let mut found = None;
        for _ in 0..50 {
            if let Ok(text) = fs::read_to_string(&state_file) {
                if let Ok(snap) = serde_json::from_str::<TelemetrySnapshot>(&text) {
                    found = Some(snap);
                    break;
                }
            }
            thread::sleep(Duration::from_millis(10));
        }
        found.expect("initial state.json should be written")
    };
    assert_eq!(initial_state.profile, "idle");

    // 3. Start `cpit watch --json` subprocess.
    let mut watcher = Command::new(bin)
        .args(["--socket", sock.to_str().unwrap(), "watch", "--json"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn cpit watch --json");

    let stdout = watcher.stdout.take().unwrap();
    let reader_handle = thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut lines = Vec::new();
        let mut line = String::new();
        while reader.read_line(&mut line).unwrap_or(0) > 0 {
            lines.push(line.trim().to_string());
            line.clear();
        }
        lines
    });

    // Give watcher a moment to subscribe and receive initial snapshot.
    thread::sleep(Duration::from_millis(100));

    // 4. Switch profiles alpha -> beta -> idle.
    for name in ["alpha", "beta", "idle"] {
        let resp = IpcClient::send(
            &sock,
            &IpcRequest::SwitchProfile {
                name: name.to_string(),
            },
        )
        .expect("switch profile IPC");
        assert!(matches!(resp, IpcResponse::Ok { .. }));
        thread::sleep(Duration::from_millis(50));
    }

    // Verify state.json reflects final profile ("idle").
    let mut final_disk: Option<TelemetrySnapshot> = None;
    for _ in 0..50 {
        if let Ok(text) = fs::read_to_string(&state_file) {
            if let Ok(snap) = serde_json::from_str::<TelemetrySnapshot>(&text) {
                if snap.profile == "idle"
                    && snap.last_event
                        == Some(TelemetryEvent::ProfileChanged {
                            name: "idle".into(),
                        })
                {
                    final_disk = Some(snap);
                    break;
                }
            }
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert!(
        final_disk.is_some(),
        "state.json should reflect switch back to idle"
    );

    // 5. Stop daemon; both daemon and `cpit watch --json` should exit cleanly with 0,
    // and state.json should be removed.
    let stop_resp = IpcClient::send(&sock, &IpcRequest::Stop).expect("stop IPC");
    assert!(matches!(stop_resp, IpcResponse::Ok { .. }));

    let daemon_status = daemon.wait().expect("wait daemon");
    assert!(daemon_status.success());

    let watch_status = watcher.wait().expect("wait watcher");
    assert!(
        watch_status.success(),
        "cpit watch --json should exit 0 when daemon stops cleanly"
    );

    let lines = reader_handle.join().unwrap();
    let snapshots: Vec<TelemetrySnapshot> = lines
        .iter()
        .map(|l| serde_json::from_str(l).expect("valid NDJSON line"))
        .collect();

    assert!(
        snapshots.len() >= 4,
        "expected initial snapshot + 3 profile switches, got {:?}",
        snapshots
    );
    assert_eq!(snapshots[0].last_event, Some(TelemetryEvent::Snapshot));
    assert!(snapshots.iter().any(|s| {
        s.profile == "alpha"
            && s.last_event
                == Some(TelemetryEvent::ProfileChanged {
                    name: "alpha".into(),
                })
    }));
    assert!(snapshots.iter().any(|s| {
        s.profile == "beta"
            && s.last_event
                == Some(TelemetryEvent::ProfileChanged {
                    name: "beta".into(),
                })
    }));
    assert!(snapshots.iter().any(|s| {
        s.profile == "idle"
            && s.last_event
                == Some(TelemetryEvent::ProfileChanged {
                    name: "idle".into(),
                })
    }));

    assert!(
        !state_file.exists(),
        "state.json should be cleaned up on daemon exit"
    );

    let _ = fs::remove_dir_all(&dir);
}
