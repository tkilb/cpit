//! Contract tests for Linux I/O traits, `timerfd`, `inotify` config watching,
//! `flock` single-instance locking, Unix socket IPC, and gated `/dev/uinput`
//! virtual device smoke tests.

use std::fs::{self, OpenOptions};
use std::io::ErrorKind;
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use cpit::config::ir::DeviceMatchIr;
use cpit::event_codes::{EV_KEY, KEY_SPACE};
use cpit::io::ipc::{InstanceLock, IpcClient, IpcServer};
use cpit::io::timer::{LinuxTimerFd, MonotonicClock};
use cpit::io::traits::{Clock, ConfigWatcher, PhysicalDeviceInfo, Timer, UinputSink};
use cpit::io::uinput::{LinuxUinput, VirtualDeviceDescriptor};
use cpit::io::watcher::{LinuxConfigWatcher, ReloadDebouncer, DEFAULT_DEBOUNCE_NS};
use cpit::protocol::{
    DaemonStatus, DeviceStatusEntry, IpcRequest, IpcResponse, PhysicalDeviceState,
};
use cpit::types::{OutputEvent, VirtualDeviceKind};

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
fn physical_device_info_matching_contracts() {
    let info = PhysicalDeviceInfo {
        path: PathBuf::from("/dev/input/event7"),
        vendor: 0x046d,
        product: 0xc262,
        name: "Logitech G920 Driving Force Racing Wheel".into(),
        phys: "usb-0000:00:14.0-2/input0".into(),
    };

    // Empty matcher never matches.
    assert!(!info.matches(&DeviceMatchIr::default()));

    // Exact vendor + product match.
    assert!(info.matches(&DeviceMatchIr {
        vendor: Some(0x046d),
        product: Some(0xc262),
        name: None,
        phys: None,
    }));

    // Wrong product fails even if vendor matches.
    assert!(!info.matches(&DeviceMatchIr {
        vendor: Some(0x046d),
        product: Some(0x1111),
        name: None,
        phys: None,
    }));

    // Exact name and phys match.
    assert!(info.matches(&DeviceMatchIr {
        vendor: None,
        product: None,
        name: Some("Logitech G920 Driving Force Racing Wheel".into()),
        phys: Some("usb-0000:00:14.0-2/input0".into()),
    }));
}

#[test]
fn virtual_device_descriptors_match_spec() {
    let kb = VirtualDeviceDescriptor::for_kind(VirtualDeviceKind::VKeyboard, 0);
    assert_eq!(kb.name, "CPit V-Keyboard");
    assert_eq!(kb.ff_effects_max, 0);

    let mouse = VirtualDeviceDescriptor::for_kind(VirtualDeviceKind::VMouse, 0);
    assert_eq!(mouse.name, "CPit V-Mouse");

    let joy = VirtualDeviceDescriptor::for_kind(VirtualDeviceKind::VJoystick, 16);
    assert_eq!(joy.name, "CPit V-Joystick");
    assert_eq!(joy.ff_effects_max, 16);

    let pad = VirtualDeviceDescriptor::for_kind(VirtualDeviceKind::VGamepad, 16);
    assert_eq!(pad.name, "CPit V-Gamepad");
    assert_eq!(pad.vendor, 0x045e);
    assert_eq!(pad.product, 0x028e);
    assert_eq!(pad.ff_effects_max, 16);
}

#[test]
fn reload_debouncer_coalesces_rapid_edits() {
    let mut debouncer = ReloadDebouncer::new(DEFAULT_DEBOUNCE_NS);
    assert_eq!(debouncer.next_deadline(), None);

    debouncer.mark_dirty(10_000_000);
    assert_eq!(debouncer.next_deadline(), Some(110_000_000));
    assert!(!debouncer.take_if_ready(109_999_999));

    // Another save pushes the deadline forward.
    debouncer.mark_dirty(80_000_000);
    assert_eq!(debouncer.next_deadline(), Some(180_000_000));
    assert!(!debouncer.take_if_ready(150_000_000));

    // Ready at deadline, then cleared.
    assert!(debouncer.take_if_ready(180_000_000));
    assert_eq!(debouncer.next_deadline(), None);
    assert!(!debouncer.take_if_ready(200_000_000));
}

#[test]
fn linux_timerfd_arms_and_fires_monotonically() {
    let clock = MonotonicClock;
    let mut timer = LinuxTimerFd::new().expect("timerfd_create should succeed on Linux");
    assert!(timer.raw_fd() >= 0);

    let now = clock.now_ns();
    assert!(now > 0);

    // Arm 5 ms from now.
    timer.arm(Some(now + 5_000_000)).unwrap();
    assert_eq!(timer.drain().unwrap(), 0);

    thread::sleep(Duration::from_millis(12));
    assert!(timer.drain().unwrap() >= 1);

    // Disarming leaves no pending expirations.
    timer.arm(None).unwrap();
    assert_eq!(timer.drain().unwrap(), 0);
}

#[test]
fn linux_inotify_config_watcher_filters_yaml_files() {
    let dir = unique_temp_dir("cpit_inotify");
    let profiles_dir = dir.join("profiles");
    fs::create_dir_all(&profiles_dir).unwrap();

    let mut watcher = LinuxConfigWatcher::new(&dir).unwrap();
    assert!(watcher.raw_fd() >= 0);
    assert!(!watcher.poll_changed().unwrap());

    // Non-.yaml/.yml file changes are ignored.
    fs::write(profiles_dir.join("notes.txt"), "hello").unwrap();
    assert!(!watcher.poll_changed().unwrap());

    // .yaml file write is detected.
    fs::write(profiles_dir.join("mw5.yaml"), "maps: []\n").unwrap();
    assert!(watcher.poll_changed().unwrap());

    // .yml file write is also detected.
    fs::write(profiles_dir.join("alt.yml"), "maps: []\n").unwrap();
    assert!(watcher.poll_changed().unwrap());

    // Subsequent poll with no new changes returns false.
    assert!(!watcher.poll_changed().unwrap());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn flock_instance_lock_prevents_duplicate_daemons() {
    let dir = unique_temp_dir("cpit_flock");
    let lock_path = dir.join("cpit.lock");

    let guard1 = InstanceLock::acquire(&lock_path).expect("first lock should succeed");
    let err = InstanceLock::acquire(&lock_path).expect_err("second lock must fail with WouldBlock");
    assert_eq!(err.kind(), ErrorKind::WouldBlock);

    drop(guard1);

    let guard2 = InstanceLock::acquire(&lock_path).expect("lock should succeed after drop");
    drop(guard2);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn unix_socket_ipc_round_trip_frames() {
    let dir = unique_temp_dir("cpit_ipc");
    let sock_path = dir.join("cpit.sock");

    let server = IpcServer::bind(&sock_path).unwrap();
    assert!(server.raw_fd() >= 0);

    let sock_clone = sock_path.clone();
    let client_thread = thread::spawn(move || {
        let ping_resp = IpcClient::send(&sock_clone, &IpcRequest::Ping).unwrap();
        assert_eq!(
            ping_resp,
            IpcResponse::Ok {
                message: Some("pong".into())
            }
        );

        let status_resp = IpcClient::send(&sock_clone, &IpcRequest::Status).unwrap();
        match status_resp {
            IpcResponse::Status(s) => {
                assert_eq!(s.active_profile, "mw5");
                assert_eq!(s.physical_devices.len(), 1);
                assert_eq!(s.physical_devices[0].state, PhysicalDeviceState::Grabbed);
            }
            other => panic!("unexpected status response: {other:?}"),
        }
    });

    let mut handled = 0;
    while handled < 2 {
        if let Some((mut stream, req)) = server.accept_request().unwrap() {
            let resp = match req {
                IpcRequest::Ping => IpcResponse::Ok {
                    message: Some("pong".into()),
                },
                IpcRequest::Status => IpcResponse::Status(DaemonStatus {
                    active_profile: "mw5".into(),
                    virtual_devices: vec!["CPit V-Joystick".into()],
                    physical_devices: vec![DeviceStatusEntry {
                        id: "g920".into(),
                        state: PhysicalDeviceState::Grabbed,
                    }],
                    pending_todos: Vec::new(),
                }),
                other => IpcResponse::Error {
                    message: format!("unexpected: {other:?}"),
                },
            };
            IpcServer::reply(&mut stream, &resp).unwrap();
            handled += 1;
        } else {
            thread::sleep(Duration::from_millis(2));
        }
    }

    client_thread.join().unwrap();
    drop(server);
    assert!(!sock_path.exists());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn gated_linux_uinput_smoke_test() {
    let uinput_accessible = OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/uinput")
        .is_ok();
    if !uinput_accessible {
        eprintln!(
            "[skip] /dev/uinput is not writable in this environment; skipping uinput smoke test"
        );
        return;
    }

    for kind in [
        VirtualDeviceKind::VKeyboard,
        VirtualDeviceKind::VMouse,
        VirtualDeviceKind::VJoystick,
        VirtualDeviceKind::VGamepad,
    ] {
        let mut dev = LinuxUinput::create(kind, 0).expect("uinput device creation should succeed");
        assert_eq!(dev.kind(), kind);
        assert!(dev.raw_fd() >= 0);
        if kind == VirtualDeviceKind::VKeyboard {
            dev.write_events(&[
                OutputEvent::new(kind, EV_KEY, KEY_SPACE, 1),
                OutputEvent::new(kind, EV_KEY, KEY_SPACE, 0),
            ])
            .unwrap();
        }
    }
}
