//! Concurrency and race-condition tests:
//! - Single-instance `flock` contention across threads and simultaneous daemon processes
//! - Concurrent IPC clients hitting a live Unix socket server
//! - Rapid interleaved profile switches, hot-reloads, and release/grab cycles

mod common;

use std::fs;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use common::{FakeBackend, FakeEvdevShared};
use cpit::daemon::state::{DaemonBackend, DaemonState};
use cpit::event_codes::{BTN_TRIGGER, EV_KEY, KEY_SPACE};
use cpit::io::ipc::{InstanceLock, IpcClient, IpcServer};
use cpit::io::traits::PhysicalDeviceInfo;
use cpit::protocol::{IpcRequest, IpcResponse};
use cpit::types::{InputEvent, NoopObserver, OutputEvent, VirtualDeviceKind};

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
fn flock_single_instance_race_allows_exactly_one_winner() {
    let dir = unique_temp_dir("cpit_race_flock");
    let lock_path = dir.join("cpit.lock");

    let threads = 8;
    let barrier = Arc::new(Barrier::new(threads));
    let winners = Arc::new(AtomicUsize::new(0));
    let blocked = Arc::new(AtomicUsize::new(0));

    let mut handles = Vec::new();
    for _ in 0..threads {
        let b = Arc::clone(&barrier);
        let w = Arc::clone(&winners);
        let bl = Arc::clone(&blocked);
        let path = lock_path.clone();
        handles.push(thread::spawn(move || {
            b.wait();
            match InstanceLock::acquire(&path) {
                Ok(_guard) => {
                    w.fetch_add(1, Ordering::SeqCst);
                    // Hold the lock briefly so all contenders observe contention.
                    thread::sleep(Duration::from_millis(40));
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    bl.fetch_add(1, Ordering::SeqCst);
                }
                Err(e) => panic!("unexpected flock error: {e}"),
            }
        }));
    }

    for h in handles {
        h.join().unwrap();
    }

    assert_eq!(winners.load(Ordering::SeqCst), 1);
    assert_eq!(blocked.load(Ordering::SeqCst), threads - 1);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn simultaneous_daemon_processes_elect_single_instance() {
    let bin = env!("CARGO_BIN_EXE_cpit");
    let dir = unique_temp_dir("cpit_race_daemon");
    let cfg_dir = dir.join("config");
    fs::create_dir_all(cfg_dir.join("devices")).unwrap();
    fs::create_dir_all(cfg_dir.join("profiles")).unwrap();

    let sock = dir.join("cpit.sock");
    let lock = dir.join("cpit.lock");

    // Launch 4 daemons simultaneously contesting the same lock + socket.
    let mut children = Vec::new();
    for _ in 0..4 {
        let child = Command::new(bin)
            .args([
                "--config-dir",
                cfg_dir.to_str().unwrap(),
                "--socket",
                sock.to_str().unwrap(),
                "--lock",
                lock.to_str().unwrap(),
                "daemon",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        children.push(child);
    }

    // Wait for the winning daemon to become responsive.
    let mut ready = false;
    for _ in 0..60 {
        if matches!(
            IpcClient::send(&sock, &IpcRequest::Ping),
            Ok(IpcResponse::Ok { .. })
        ) {
            ready = true;
            break;
        }
        thread::sleep(Duration::from_millis(25));
    }
    assert!(ready, "one daemon should win the lock and serve IPC");

    // Give losing processes a moment to exit, then count still-running children.
    thread::sleep(Duration::from_millis(100));
    let mut alive = 0;
    for child in &mut children {
        if child.try_wait().unwrap().is_none() {
            alive += 1;
        }
    }
    assert_eq!(alive, 1, "exactly one daemon instance must remain running");

    // Stop the winning daemon cleanly.
    let resp = IpcClient::send(&sock, &IpcRequest::Stop).unwrap();
    assert!(matches!(resp, IpcResponse::Ok { .. }));

    for mut child in children {
        let _ = child.wait();
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn concurrent_ipc_clients_all_receive_valid_responses() {
    let dir = unique_temp_dir("cpit_race_ipc");
    let sock = dir.join("cpit.sock");
    let server = IpcServer::bind(&sock).unwrap();

    let client_count = 16usize;
    let server_handle = thread::spawn(move || {
        let mut backend = FakeBackend::new(
            vec![("stick", "return { match = { name = 'Stick' } }")],
            vec![(
                "p1",
                "return { virtual_devices = { keyboard = true }, mappings = {} }",
            )],
        );
        let cfg = backend.load_config().unwrap();
        let mut daemon = DaemonState::new(backend, cfg, NoopObserver);

        let mut handled = 0;
        while handled < client_count {
            if let Some((mut stream, req)) = server.accept_request().unwrap() {
                let resp = daemon.handle_ipc(req);
                IpcServer::reply(&mut stream, &resp).unwrap();
                handled += 1;
            } else {
                thread::sleep(Duration::from_millis(1));
            }
        }
    });

    let barrier = Arc::new(Barrier::new(client_count));
    let mut handles = Vec::new();
    for i in 0..client_count {
        let b = Arc::clone(&barrier);
        let sock_clone = sock.clone();
        handles.push(thread::spawn(move || {
            b.wait();
            let req = match i % 4 {
                0 => IpcRequest::Ping,
                1 => IpcRequest::Status,
                2 => IpcRequest::SwitchProfile { name: "p1".into() },
                _ => IpcRequest::Reload,
            };
            let resp = IpcClient::send(&sock_clone, &req).expect("IPC request should succeed");
            assert!(
                !matches!(resp, IpcResponse::Error { .. }),
                "unexpected error response: {resp:?}"
            );
        }));
    }

    for h in handles {
        h.join().unwrap();
    }
    server_handle.join().unwrap();

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn rapid_profile_switches_reloads_and_release_grab_never_stick_outputs() {
    let stick_lua = "return { match = { vendor = 0x231d, product = 0x0200 }, grab = true }";
    let p1 = r#"
    return {
      virtual_devices = { keyboard = true, joystick = true },
      mappings = { stick = { BTN_TRIGGER = btn_to_btn(key("KEY_SPACE")) } },
    }
    "#;
    let p2 = r#"
    return {
      virtual_devices = { keyboard = true, gamepad = true },
      mappings = { stick = { BTN_TRIGGER = btn_to_btn(key("KEY_SPACE")) } },
    }
    "#;

    let mut backend = FakeBackend::new(vec![("stick", stick_lua)], vec![("p1", p1), ("p2", p2)]);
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

    let key_press = OutputEvent::new(VirtualDeviceKind::VKeyboard, EV_KEY, KEY_SPACE, 1);
    let key_release = OutputEvent::new(VirtualDeviceKind::VKeyboard, EV_KEY, KEY_SPACE, 0);

    for i in 0..50u64 {
        let target = if i % 2 == 0 { "p1" } else { "p2" };
        daemon.switch_profile(target).unwrap();

        // Press trigger, then immediately hot-reload -> must clear KEY_SPACE.
        stick_hw
            .borrow_mut()
            .push(InputEvent::new(EV_KEY, BTN_TRIGGER, 1));
        daemon.process_device_events(0, i * 1000).unwrap();
        assert_eq!(daemon.backend().take_outputs(), vec![key_press]);

        daemon.hot_reload().unwrap();
        assert_eq!(daemon.backend().take_outputs(), vec![key_release]);

        // Press trigger again, then release/grab -> must clear KEY_SPACE.
        stick_hw
            .borrow_mut()
            .push(InputEvent::new(EV_KEY, BTN_TRIGGER, 1));
        daemon.process_device_events(0, i * 1000 + 500).unwrap();
        assert_eq!(daemon.backend().take_outputs(), vec![key_press]);

        daemon.release(None).unwrap();
        assert_eq!(daemon.backend().take_outputs(), vec![key_release]);
        daemon.grab(None).unwrap();
    }

    daemon.switch_profile("idle").unwrap();
    assert!(!stick_hw.borrow().is_open);
    assert!(!stick_hw.borrow().grabbed);
}
