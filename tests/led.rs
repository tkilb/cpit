//! Unit and end-to-end tests for off-hot-path `sysfs` LED support (`src/led.rs`,
//! YAML `leds:` schema/validation, telemetry -> LED forwarding, and companion IPC).

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cpit::config::ir::{LedBindingIr, LedSourceIr};
use cpit::config::ConfigSet;
use cpit::led::{spawn_led_worker_with_sysfs, DiscoveredLed, LedEngine, LedSysfs, LinuxLedSysfs};
use cpit::protocol::{IpcRequest, IpcResponse, MAX_IPC_LED_TTL_MS};
use cpit::telemetry::spawn_telemetry_with_leds;
use cpit::types::{StateEvent, StateObserver};

#[derive(Clone, Default)]
struct FakeLedSysfs {
    /// `event_dev_path -> Vec<DiscoveredLed>`
    devices: Arc<Mutex<BTreeMap<PathBuf, Vec<DiscoveredLed>>>>,
    /// Recorded `(brightness_path, value)` writes in order.
    writes: Arc<Mutex<Vec<(PathBuf, u32)>>>,
    /// Optional forced error kind for writes to specific paths.
    fail_paths: Arc<Mutex<BTreeMap<PathBuf, io::ErrorKind>>>,
}

impl FakeLedSysfs {
    fn register_device(&self, event_path: &str, leds: Vec<(&str, &str, u32)>) {
        let mut map = self.devices.lock().unwrap();
        let list = leds
            .into_iter()
            .map(|(suffix, sysfs_name, max_b)| DiscoveredLed {
                led_name: suffix.to_string(),
                sysfs_name: sysfs_name.to_string(),
                brightness_path: PathBuf::from(format!("/fake/leds/{sysfs_name}/brightness")),
                max_brightness: max_b,
            })
            .collect();
        map.insert(PathBuf::from(event_path), list);
    }

    fn writes(&self) -> Vec<(PathBuf, u32)> {
        self.writes.lock().unwrap().clone()
    }

    fn clear_writes(&self) {
        self.writes.lock().unwrap().clear();
    }

    fn set_fail(&self, brightness_path: &str, kind: io::ErrorKind) {
        self.fail_paths
            .lock()
            .unwrap()
            .insert(PathBuf::from(brightness_path), kind);
    }
}

impl LedSysfs for FakeLedSysfs {
    fn discover_leds(&self, event_dev_path: &Path) -> Vec<DiscoveredLed> {
        self.devices
            .lock()
            .unwrap()
            .get(event_dev_path)
            .cloned()
            .unwrap_or_default()
    }

    fn write_brightness(&self, brightness_path: &Path, value: u32) -> io::Result<()> {
        if let Some(&kind) = self.fail_paths.lock().unwrap().get(brightness_path) {
            return Err(io::Error::new(kind, "simulated sysfs error"));
        }
        self.writes
            .lock()
            .unwrap()
            .push((brightness_path.to_path_buf(), value));
        Ok(())
    }
}

fn binding(dev: &str, led: &str, source: LedSourceIr) -> LedBindingIr {
    LedBindingIr {
        device_id: dev.to_string(),
        led_name: led.to_string(),
        source,
        on_value: None,
        off_value: None,
    }
}

#[test]
fn yaml_leds_parse_and_validate() {
    let dev_yaml = r#"
match:
  vendor: 0x4098
  product: 0xbe62
"#;
    let prof_yaml = r#"
virtual_devices:
  keyboard: true
leds:
  - target: orion2.a-a
    toggle: "Master Mode A/A"
  - target: orion2.a-g
    layer: ag
    on: 1
    off: 0
  - target: orion2.backlight
    value: 180
maps:
  - name: Master Mode A/A
    from: orion2.BTN_TRIGGER
    to: { toggle: { out: "key:KEY_1" } }
  - from: orion2.BTN_THUMB
    to: { shift: ag }
  - layer: ag
    from: orion2.BTN_TOP
    to: key:KEY_2
"#;
    let cfg = ConfigSet::load_from_sources(&[("orion2", dev_yaml)], &[("sim", prof_yaml)]).unwrap();
    let prof = cfg.profile("sim").unwrap();
    assert_eq!(prof.leds.len(), 3);
    assert_eq!(prof.leds[0].device_id, "orion2");
    assert_eq!(prof.leds[0].led_name, "a-a");
    assert_eq!(
        prof.leds[0].source,
        LedSourceIr::Toggle("Master Mode A/A".into())
    );
    assert_eq!(prof.leds[1].source, LedSourceIr::Layer("ag".into()));
    assert_eq!(prof.leds[2].source, LedSourceIr::Static(180));
}

#[test]
fn yaml_leds_rejects_invalid_configs() {
    let dev_yaml = "match:\n  name: Test\n";

    // Unknown device
    let bad_dev = "leds:\n  - target: ghost.a-a\n    value: 1\n";
    assert!(ConfigSet::load_from_sources(&[("orion2", dev_yaml)], &[("p", bad_dev)]).is_err());

    // Malformed target / path traversal
    let bad_target = "leds:\n  - target: orion2\n    value: 1\n";
    assert!(ConfigSet::load_from_sources(&[("orion2", dev_yaml)], &[("p", bad_target)]).is_err());

    let bad_path = "leds:\n  - target: orion2.../evil\n    value: 1\n";
    assert!(ConfigSet::load_from_sources(&[("orion2", dev_yaml)], &[("p", bad_path)]).is_err());

    // Conflicting sources
    let two_sources = "leds:\n  - target: orion2.a-a\n    value: 1\n    layer: ag\n";
    assert!(ConfigSet::load_from_sources(&[("orion2", dev_yaml)], &[("p", two_sources)]).is_err());

    // No source
    let no_source = "leds:\n  - target: orion2.a-a\n";
    assert!(ConfigSet::load_from_sources(&[("orion2", dev_yaml)], &[("p", no_source)]).is_err());

    // Static value combined with on/off
    let static_on = "leds:\n  - target: orion2.backlight\n    value: 128\n    on: 255\n";
    assert!(ConfigSet::load_from_sources(&[("orion2", dev_yaml)], &[("p", static_on)]).is_err());

    // Duplicate target
    let dup =
        "leds:\n  - target: orion2.a-a\n    value: 1\n  - target: orion2.a-a\n    layer: ag\n";
    assert!(ConfigSet::load_from_sources(&[("orion2", dev_yaml)], &[("p", dup)]).is_err());
}

#[test]
fn linux_sysfs_discovers_hid_and_input_leds_and_writes() {
    let tmp = std::env::temp_dir().join(format!(
        "cpit-led-sysfs-test-{}-{}",
        std::process::id(),
        Instant::now().elapsed().as_nanos()
    ));
    let _ = fs::remove_dir_all(&tmp);

    // HID-parent style (e.g. hid-winwing): /sys/class/input/event12/device/device/leds/input56::*
    let hid_leds = tmp.join("event12/device/device/leds");
    for (name, max_b) in [
        ("input56::a-a", "1"),
        ("input56::a-g", "1"),
        ("input56::backlight", "255"),
    ] {
        let dir = hid_leds.join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("brightness"), "0\n").unwrap();
        fs::write(dir.join("max_brightness"), format!("{max_b}\n")).unwrap();
    }

    // Input-child style (e.g. keyboard): /sys/class/input/event3/device/input35::capslock
    let kbd_led = tmp.join("event3/device/input35::capslock");
    fs::create_dir_all(&kbd_led).unwrap();
    fs::write(kbd_led.join("brightness"), "0\n").unwrap();
    fs::write(kbd_led.join("max_brightness"), "1\n").unwrap();

    let sysfs = LinuxLedSysfs::with_root(&tmp);

    let orion_leds = sysfs.discover_leds(Path::new("/dev/input/event12"));
    assert_eq!(orion_leds.len(), 3);
    assert_eq!(orion_leds[0].led_name, "a-a");
    assert_eq!(orion_leds[0].max_brightness, 1);
    assert_eq!(orion_leds[1].led_name, "a-g");
    assert_eq!(orion_leds[2].led_name, "backlight");
    assert_eq!(orion_leds[2].max_brightness, 255);

    sysfs
        .write_brightness(&orion_leds[2].brightness_path, 180)
        .unwrap();
    assert_eq!(
        fs::read_to_string(&orion_leds[2].brightness_path).unwrap(),
        "180\n"
    );

    let kbd_leds = sysfs.discover_leds(Path::new("/dev/input/event3"));
    assert_eq!(kbd_leds.len(), 1);
    assert_eq!(kbd_leds[0].led_name, "capslock");

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn engine_declarative_bindings_overrides_ttl_hotplug_and_reset() {
    let sysfs = FakeLedSysfs::default();
    sysfs.register_device(
        "/dev/input/event12",
        vec![
            ("a-a", "input56::a-a", 1),
            ("a-g", "input56::a-g", 1),
            ("backlight", "input56::backlight", 255),
        ],
    );
    let mut engine = LedEngine::new(sysfs.clone());

    let mut devs = BTreeMap::new();
    devs.insert("orion2".to_string(), PathBuf::from("/dev/input/event12"));

    let bindings = vec![
        binding("orion2", "a-a", LedSourceIr::Toggle("aa".into())),
        binding("orion2", "a-g", LedSourceIr::Layer("ag".into())),
        LedBindingIr {
            device_id: "orion2".into(),
            led_name: "backlight".into(),
            source: LedSourceIr::Static(180),
            on_value: None,
            off_value: None,
        },
    ];

    engine.sync_state("dcs".into(), bindings.clone(), devs.clone(), true);
    let aa_path = PathBuf::from("/fake/leds/input56::a-a/brightness");
    let ag_path = PathBuf::from("/fake/leds/input56::a-g/brightness");
    let bl_path = PathBuf::from("/fake/leds/input56::backlight/brightness");

    assert_eq!(
        sysfs.writes(),
        vec![
            (aa_path.clone(), 0),
            (ag_path.clone(), 0),
            (bl_path.clone(), 180)
        ]
    );
    sysfs.clear_writes();

    // Toggle and layer transitions drive declarative LEDs.
    engine.on_toggle_changed("aa", true);
    engine.on_layer_changed("ag", true);
    assert_eq!(
        sysfs.writes(),
        vec![(aa_path.clone(), 1), (ag_path.clone(), 1)]
    );
    sysfs.clear_writes();

    // Companion IPC override takes precedence over YAML binding.
    let t0 = Instant::now();
    engine.set_override("orion2.a-a", 0, Some(500), t0).unwrap();
    assert_eq!(sysfs.writes(), vec![(aa_path.clone(), 0)]);
    sysfs.clear_writes();

    // YAML toggle changes are ignored while override is active.
    engine.on_toggle_changed("aa", false);
    engine.on_toggle_changed("aa", true);
    assert!(sysfs.writes().is_empty());

    // TTL expiry restores current YAML binding state (`aa` is true -> 1).
    engine.expire_overrides(t0 + Duration::from_millis(600));
    assert_eq!(sysfs.writes(), vec![(aa_path.clone(), 1)]);
    sysfs.clear_writes();

    // Manual override + clear_override restores YAML state.
    engine.set_override("orion2.a-g", 0, None, t0).unwrap();
    assert_eq!(sysfs.writes(), vec![(ag_path.clone(), 0)]);
    sysfs.clear_writes();
    engine.clear_override("orion2.a-g").unwrap();
    assert_eq!(sysfs.writes(), vec![(ag_path.clone(), 1)]);
    sysfs.clear_writes();

    // Hotplug reconnect on a new event path re-discovers and re-applies state.
    sysfs.register_device(
        "/dev/input/event19",
        vec![
            ("a-a", "input61::a-a", 1),
            ("a-g", "input61::a-g", 1),
            ("backlight", "input61::backlight", 255),
        ],
    );
    devs.insert("orion2".to_string(), PathBuf::from("/dev/input/event19"));
    engine.sync_state("dcs".into(), bindings, devs.clone(), false);
    let aa_new = PathBuf::from("/fake/leds/input61::a-a/brightness");
    let ag_new = PathBuf::from("/fake/leds/input61::a-g/brightness");
    let bl_new = PathBuf::from("/fake/leds/input61::backlight/brightness");
    assert_eq!(
        sysfs.writes(),
        vec![
            (aa_new.clone(), 1),
            (ag_new.clone(), 1),
            (bl_new.clone(), 180)
        ]
    );
    sysfs.clear_writes();

    // Switching to `idle` resets all touched LEDs to 0.
    engine.sync_state("idle".into(), Vec::new(), devs, true);
    assert_eq!(sysfs.writes(), vec![(aa_new, 0), (ag_new, 0), (bl_new, 0)]);
}

#[test]
fn engine_validates_errors_and_handles_permission_denied_gracefully() {
    let sysfs = FakeLedSysfs::default();
    sysfs.register_device("/dev/input/event12", vec![("a-a", "input56::a-a", 1)]);
    sysfs.set_fail(
        "/fake/leds/input56::a-a/brightness",
        io::ErrorKind::PermissionDenied,
    );

    let mut engine = LedEngine::new(sysfs);
    let mut devs = BTreeMap::new();
    devs.insert("orion2".to_string(), PathBuf::from("/dev/input/event12"));
    engine.sync_state("idle".into(), Vec::new(), devs, true);

    let now = Instant::now();
    // Invalid TTLs and unknown targets return errors.
    assert!(engine.set_override("orion2.a-a", 1, Some(0), now).is_err());
    assert!(engine
        .set_override("orion2.a-a", 1, Some(MAX_IPC_LED_TTL_MS + 1), now)
        .is_err());
    assert!(engine.set_override("ghost.a-a", 1, None, now).is_err());
    assert!(engine.set_override("orion2.missing", 1, None, now).is_err());

    // PermissionDenied does not fail or panic.
    assert!(engine.set_override("orion2.a-a", 1, None, now).is_ok());
}

#[test]
fn threaded_telemetry_to_led_worker_e2e_and_shutdown_reset() {
    let sysfs = FakeLedSysfs::default();
    sysfs.register_device(
        "/dev/input/event12",
        vec![("a-a", "input56::a-a", 1), ("a-g", "input56::a-g", 1)],
    );

    let led = spawn_led_worker_with_sysfs(sysfs.clone()).unwrap();
    let (mut observer, telemetry) =
        spawn_telemetry_with_leds(None, Some(led.state_sender())).unwrap();

    let mut devs = BTreeMap::new();
    devs.insert("orion2".to_string(), PathBuf::from("/dev/input/event12"));
    led.sync_state(
        "sim".into(),
        vec![binding("orion2", "a-a", LedSourceIr::Signal("fire".into()))],
        devs,
        true,
    );

    // Query `list_leds` via controller.
    match led.list_leds(Some("orion2".into())) {
        IpcResponse::Leds { leds } => {
            assert_eq!(leds.len(), 2);
            assert_eq!(leds[0].target, "orion2.a-a");
            assert_eq!(leds[1].target, "orion2.a-g");
        }
        other => panic!("unexpected response: {other:?}"),
    }

    // Drive a signal from the hot-path observer -> telemetry worker -> LED worker.
    observer.on_state_event(StateEvent::Signal {
        name: "fire",
        active: true,
    });

    let aa_path = PathBuf::from("/fake/leds/input56::a-a/brightness");
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if sysfs.writes().contains(&(aa_path.clone(), 1)) {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        sysfs.writes().contains(&(aa_path.clone(), 1)),
        "expected LED worker to write 1 on signal, got {:?}",
        sysfs.writes()
    );

    // Companion override with short TTL auto-expires.
    let ag_path = PathBuf::from("/fake/leds/input56::a-g/brightness");
    assert_eq!(
        led.set_override("orion2.a-g".into(), 1, Some(40)),
        IpcResponse::Ok { message: None }
    );
    assert!(sysfs.writes().contains(&(ag_path.clone(), 1)));

    let expire_deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < expire_deadline {
        if sysfs.writes().last() == Some(&(ag_path.clone(), 0)) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(sysfs.writes().last(), Some(&(ag_path, 0)));

    // Clean shutdown resets touched LEDs (`a-a` was 1 -> 0).
    telemetry.shutdown();
    led.shutdown();
    assert_eq!(sysfs.writes().last(), Some(&(aa_path, 0)));
}

#[test]
fn ipc_led_wire_round_trip() {
    let reqs = [
        IpcRequest::LedSet {
            target: "orion2.a-a".into(),
            value: 1,
            ttl_ms: Some(250),
        },
        IpcRequest::LedClear {
            target: "orion2.a-a".into(),
        },
        IpcRequest::LedList {
            device: Some("orion2".into()),
        },
    ];
    for req in reqs {
        let json = serde_json::to_string(&req).unwrap();
        let back: IpcRequest = serde_json::from_str(&json).unwrap();
        assert_eq!(req, back);
    }
}
