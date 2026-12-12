//! Unit tests for the YAML configuration engine, XDG directory loading,
//! strict validation, and YAML-to-CompiledProfile end-to-end execution.

use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use cpit::config::validate::ConfigError;
use cpit::config::ConfigSet;
use cpit::event_codes::*;
use cpit::types::{InputEvent, NoopObserver, OutBuf, OutputEvent, VirtualDeviceKind};

const G920_YAML: &str = r#"
match:
  vendor: 0x046d
  product: 0xc262
grab: true
ff_target: true
axes:
  ABS_Y:  { min: 0, max: 255, invert: true }
  ABS_Z:  { min: 0, max: 255, invert: true }
  ABS_RZ: { min: 0, max: 255, invert: true }
aliases:
  gas: ABS_Y
  brake: ABS_Z
  clutch: ABS_RZ
"#;

const VKB_STICK_YAML: &str = r#"
match:
  name: VKBsim Gladiator EVO
grab: true
aliases:
  trigger: BTN_TRIGGER
  pinkie: BTN_PINKIE
"#;

const MW5_PROFILE_YAML: &str = r#"
steam_app_id: [784080, 2000890]
virtual_devices:
  joystick: true
  gamepad: false
  keyboard: true
  mouse: false
devices:
  g920: { grab: true, ff_target: false }
maps:
  - name: Throttle Bands
    from: g920.gas
    to:
      pedal_to_numpad:
        hysteresis: 0.02
        mode: hold
        bands:
          - { min: 0.0, max: 0.5, out: key:KEY_KP0 }
          - { min: 0.5, max: 1.0, out: key:KEY_KP9 }

  - name: Brake Dual Threshold
    from: g920.brake
    to:
      - pedal_to_btn: { threshold: 0.5, out: key:KEY_SPACE }
      - pedal_to_btn: { threshold: 0.5, invert: true, out: key:KEY_E }

  - name: Stick X
    from: vkb_stick.ABS_X
    to:
      axis_to_axis:
        out: joy_axis:ABS_X
        deadzone: 0.0
        outer_deadzone: 1.0
        curve: 1.0

  - name: Stick Y
    from: vkb_stick.ABS_Y
    to:
      axis_to_axis:
        out: joy_axis:ABS_Y
        cubic: 0.5

  - name: Stick Z
    from: vkb_stick.ABS_Z
    to:
      axis_to_axis:
        out: joy_axis:ABS_Z
        points: [[0.0, 0.0], [0.5, 0.25], [1.0, 1.0]]

  - name: Fire Group Lock
    from: vkb_stick.trigger
    to: { toggle: { name: fire_lock, out: joy_btn:1 } }

  - name: Sniper Shift
    from: vkb_stick.pinkie
    to: { shift: sniper }

  - name: Reload Pulse
    from: vkb_stick.BTN_THUMB
    to: { pulse: { out: key:KEY_R, duration_ms: 40 } }

  - name: Sprint Forward
    from: vkb_stick.BTN_TOP
    to: { multi: [key:KEY_LEFTSHIFT, key:KEY_W] }

  - name: Escape Chord
    from: [vkb_stick.BTN_BASE, vkb_stick.BTN_BASE2]
    to: { chord: key:KEY_ESC }

  - name: Mini Thumbstick
    x: vkb_stick.ABS_RX
    y: vkb_stick.ABS_RY
    to:
      thumbstick:
        out_x: joy_axis:ABS_RX
        out_y: joy_axis:ABS_RY
        deadzone: 0.1
        curve: 2.0

  - name: Sniper Aim X
    layer: sniper
    from: vkb_stick.ABS_X
    to:
      axis_to_axis:
        out: joy_axis:ABS_X
        curve: 3.0
"#;

#[test]
fn loads_valid_yaml_configs_and_executes_compiled_profile() {
    let cfg = ConfigSet::load_from_sources(
        &[("g920", G920_YAML), ("vkb_stick", VKB_STICK_YAML)],
        &[("mw5", MW5_PROFILE_YAML)],
    )
    .expect("valid config should load and validate");

    // Steam App ID list lookup.
    assert_eq!(
        cfg.profile_for_steam_app(784080).map(|p| p.name.as_str()),
        Some("mw5")
    );
    assert_eq!(
        cfg.profile_for_steam_app(2000890).map(|p| p.name.as_str()),
        Some("mw5")
    );
    assert!(cfg.profile_for_steam_app(999999).is_none());

    // Device match metadata and per-profile overrides.
    let g920 = cfg.device("g920").unwrap();
    assert_eq!(g920.matcher.vendor, Some(0x046d));
    assert_eq!(g920.matcher.product, Some(0xc262));
    assert!(g920.ff_target);

    let mut compiled = cfg.compile_profile("mw5").unwrap();
    let g920_idx = compiled.device_index("g920").unwrap();
    let stick_idx = compiled.device_index("vkb_stick").unwrap();
    assert!(!compiled.devices()[g920_idx].ff_target); // overridden by profile
    assert!(compiled.virtual_devices.joystick);
    assert!(compiled.virtual_devices.keyboard);
    assert!(!compiled.virtual_devices.gamepad);

    let mut out = OutBuf::new();
    let mut obs = NoopObserver;

    // Device-level (invert=true) + translator-level invert composition on brake (ABS_Z):
    // Raw 0 = physically pressed on G920 -> KEY_SPACE pressed, KEY_E stays released.
    compiled.handle_event(
        g920_idx,
        InputEvent::new(EV_ABS, ABS_Z, 0),
        0,
        &mut out,
        &mut obs,
    );
    assert_eq!(
        out.as_slice(),
        &[OutputEvent::new(
            VirtualDeviceKind::VKeyboard,
            EV_KEY,
            KEY_SPACE,
            1
        )]
    );

    // Base layer ABS_X half deflection -> linear ~16384.
    out.clear();
    compiled.handle_event(
        stick_idx,
        InputEvent::new(EV_ABS, ABS_X, 16384),
        10,
        &mut out,
        &mut obs,
    );
    assert!((out.as_slice()[0].value - 16384).abs() <= 2);

    // Hold pinkie -> activates "sniper" layer (curve = 3.0), half deflection -> ~4096.
    out.clear();
    compiled.handle_event(
        stick_idx,
        InputEvent::new(EV_KEY, BTN_PINKIE, 1),
        20,
        &mut out,
        &mut obs,
    );
    out.clear();
    compiled.handle_event(
        stick_idx,
        InputEvent::new(EV_ABS, ABS_X, 16384),
        30,
        &mut out,
        &mut obs,
    );
    assert!((out.as_slice()[0].value - 4096).abs() <= 16);

    // Built-in idle profile always compiles.
    let idle = cfg.compile_profile("idle").unwrap();
    assert_eq!(idle.name, "idle");
    assert!(idle.devices().is_empty());
}

#[test]
fn loads_from_directory_and_respects_explicit_device_id() {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("cpit_test_cfg_{unique}"));
    let dev_dir = root.join("devices");
    let prof_dir = root.join("profiles");
    fs::create_dir_all(&dev_dir).unwrap();
    fs::create_dir_all(&prof_dir).unwrap();

    fs::write(
        dev_dir.join("pedals_file.yaml"),
        "id: pedals\nmatch:\n  name: Pedals\n",
    )
    .unwrap();
    fs::write(
        prof_dir.join("racing.yml"),
        r#"
steam_app_id: 12345
virtual_devices:
  gamepad: true
maps:
  - { from: pedals.BTN_SOUTH, to: gamepad_btn:A }
"#,
    )
    .unwrap();

    let cfg = ConfigSet::load_from_dir(&root).unwrap();
    assert!(cfg.device("pedals").is_some());
    assert!(cfg.device("pedals_file").is_none());
    assert_eq!(
        cfg.profile_for_steam_app(12345).map(|p| p.name.as_str()),
        Some("racing")
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn rejects_malformed_yaml_and_unknown_fields() {
    let err = ConfigSet::load_from_sources(&[("bad", "match: [ unclosed")], &[]).unwrap_err();
    assert!(matches!(err, ConfigError::Yaml { .. }));

    // Unknown field (typo) is rejected immediately via deny_unknown_fields.
    let typo_err = ConfigSet::load_from_sources(&[("dev", "grba: true\n")], &[]).unwrap_err();
    assert!(matches!(typo_err, ConfigError::Yaml { .. }));
}

#[test]
fn validates_duplicate_ids_steam_app_ids_and_reserved_idle() {
    // Duplicate device IDs (filename stem vs explicit id override).
    let dup_dev =
        ConfigSet::load_from_sources(&[("g920", "{}\n"), ("other_file", "id: g920\n")], &[])
            .unwrap_err();
    assert!(dup_dev.to_string().contains("duplicate device id 'g920'"));

    // Duplicate Steam App IDs across two profiles.
    let dup_app = ConfigSet::load_from_sources(
        &[],
        &[
            ("game_a", "steam_app_id: 784080\n"),
            ("game_b", "steam_app_id: [100, 784080]\n"),
        ],
    )
    .unwrap_err();
    assert!(dup_app
        .to_string()
        .contains("duplicate steam_app_id 784080"));

    // Reserved profile name "idle".
    let idle_err = ConfigSet::load_from_sources(&[], &[("idle", "{}\n")]).unwrap_err();
    assert!(idle_err.to_string().contains("reserved"));
}

#[test]
fn validates_unknown_devices_events_aliases_layers_and_curves() {
    // Invalid key name in target string.
    let bad_key = ConfigSet::load_from_sources(
        &[("dev", "{}\n")],
        &[(
            "p",
            "maps:\n  - { from: dev.BTN_SOUTH, to: key:KEY_DOES_NOT_EXIST }\n",
        )],
    )
    .unwrap_err();
    assert!(bad_key.to_string().contains("KEY_DOES_NOT_EXIST"));

    // Out-of-range joy_btn:57.
    let bad_joy_btn = ConfigSet::load_from_sources(
        &[("dev", "{}\n")],
        &[("p", "maps:\n  - { from: dev.BTN_SOUTH, to: joy_btn:57 }\n")],
    )
    .unwrap_err();
    assert!(bad_joy_btn.to_string().contains("1..=56"));

    // Unknown device in maps.
    let unknown_dev = ConfigSet::load_from_sources(
        &[],
        &[("p", "maps:\n  - { from: ghost.BTN_SOUTH, to: key:KEY_A }\n")],
    )
    .unwrap_err();
    assert!(unknown_dev.to_string().contains("unknown device 'ghost'"));

    // Unknown event / alias on device.
    let unknown_alias = ConfigSet::load_from_sources(
        &[("dev", "{}\n")],
        &[(
            "p",
            "maps:\n  - { from: dev.nonexistent_pedal, to: { pedal_to_btn: { threshold: 0.5, out: key:KEY_A } } }\n",
        )],
    )
    .unwrap_err();
    assert!(unknown_alias.to_string().contains("nonexistent_pedal"));

    // Unknown layer name in shift.
    let unknown_layer = ConfigSet::load_from_sources(
        &[("dev", "{}\n")],
        &[(
            "p",
            "maps:\n  - { from: dev.BTN_PINKIE, to: { shift: missing_layer } }\n",
        )],
    )
    .unwrap_err();
    assert!(unknown_layer.to_string().contains("missing_layer"));

    // Conflicting curve options (curve + cubic).
    let bad_curve = ConfigSet::load_from_sources(
        &[("dev", "{}\n")],
        &[(
            "p",
            "maps:\n  - { from: dev.ABS_X, to: { axis_to_axis: { out: joy_axis:ABS_X, curve: 2.0, cubic: 0.5 } } }\n",
        )],
    )
    .unwrap_err();
    assert!(bad_curve.to_string().contains("at most one"));

    // Invalid deadzone caught by dry-run compile during ConfigSet load.
    let bad_dz = ConfigSet::load_from_sources(
        &[("dev", "{}\n")],
        &[(
            "p",
            "maps:\n  - { from: dev.ABS_X, to: { axis_to_axis: { out: joy_axis:ABS_X, deadzone: 0.8, outer_deadzone: 0.5 } } }\n",
        )],
    )
    .unwrap_err();
    assert!(matches!(bad_dz, ConfigError::Compile { .. }));

    // Non-Windows virtual axes are rejected on joy_axis and gamepad_axis,
    // while physical devices may still read Linux-specific input axes like ABS_WHEEL.
    let bad_joy_axis = ConfigSet::load_from_sources(
        &[("dev", "{}\n")],
        &[(
            "p",
            "maps:\n  - { from: dev.ABS_WHEEL, to: { axis_to_axis: { out: joy_axis:ABS_WHEEL } } }\n",
        )],
    )
    .unwrap_err();
    assert!(bad_joy_axis.to_string().contains("ABS_WHEEL"));

    let bad_pad_axis = ConfigSet::load_from_sources(
        &[("dev", "{}\n")],
        &[(
            "p",
            "maps:\n  - { from: dev.ABS_X, to: { axis_to_axis: { out: gamepad_axis:ABS_THROTTLE } } }\n",
        )],
    )
    .unwrap_err();
    assert!(bad_pad_axis.to_string().contains("ABS_THROTTLE"));
}

#[test]
fn supports_inline_and_inventory_todo_placeholders_with_optional_names() {
    let profile_yaml = r#"
virtual_devices:
  keyboard: true
maps:
  - { from: vkb_stick.trigger, to: key:KEY_SPACE }
  - name: Override Shutdown
    note: move to throttle
    from: vkb_stick.BTN_THUMB2
  # Only a placeholder on g920: g920 should NOT be grabbed or added to hot-path devices!
  - name: Airbrake
    from: g920.brake
  - name: Thermal Vision
    layer: sniper
    from: vkb_stick.BTN_TOP
  - name: Coolant Flush
    note: pick thumb button
    to: key:KEY_C
  - name: Center Legs to Torso
  # Unnamed unbound TODO falls back cleanly to target string.
  - { to: key:KEY_J, note: ecm toggle }
"#;

    let cfg = ConfigSet::load_from_sources(
        &[("g920", G920_YAML), ("vkb_stick", VKB_STICK_YAML)],
        &[("todo_test", profile_yaml)],
    )
    .unwrap();

    let compiled = cfg.compile_profile("todo_test").unwrap();
    // Only `vkb_stick` has a real binding; `g920` has only a placeholder and must not be grabbed.
    assert_eq!(compiled.devices().len(), 1);
    assert_eq!(compiled.devices()[0].id, "vkb_stick");

    let todos = compiled.placeholders();
    assert_eq!(todos.len(), 6);
    assert_eq!(todos[0].action, "Override Shutdown");
    assert_eq!(todos[0].location_label(), "vkb_stick.BTN_THUMB2");
    assert_eq!(todos[0].note.as_deref(), Some("move to throttle"));

    assert_eq!(todos[1].action, "Airbrake");
    assert_eq!(todos[1].location_label(), "g920.brake");

    assert_eq!(todos[2].action, "Thermal Vision");
    assert_eq!(todos[2].location_label(), "layers.sniper.vkb_stick.BTN_TOP");

    assert_eq!(todos[3].action, "Coolant Flush");
    assert_eq!(todos[3].location_label(), "unmapped");
    assert!(todos[3].out.is_some());

    assert_eq!(todos[4].action, "Center Legs to Torso");
    assert_eq!(todos[4].location_label(), "unmapped");

    assert_eq!(todos[5].action, "key:KEY_J");
    assert_eq!(todos[5].note.as_deref(), Some("ecm toggle"));
}

#[test]
fn supports_combined_axis_and_multi_source_from() {
    let profile_yaml = r#"
virtual_devices:
  joystick: true
  keyboard: true
maps:
  - name: Yaw Rudder
    neg: g920.brake
    pos: g920.gas
    to:
      combined_axis: { out: joy_axis:ABS_RZ, invert: true, deadzone: 0.02 }

  - name: Target Select
    from: [vkb_stick.trigger, vkb_stick.pinkie]
    to: key:KEY_ENTER
"#;

    let cfg = ConfigSet::load_from_sources(
        &[("g920", G920_YAML), ("vkb_stick", VKB_STICK_YAML)],
        &[("sim", profile_yaml)],
    )
    .unwrap();

    let mut compiled = cfg.compile_profile("sim").unwrap();
    let stick_idx = compiled.device_index("vkb_stick").unwrap();
    let mut out = OutBuf::new();
    let mut obs = NoopObserver;

    // Both trigger and pinkie emit KEY_ENTER.
    compiled.handle_event(
        stick_idx,
        InputEvent::new(EV_KEY, BTN_TRIGGER, 1),
        0,
        &mut out,
        &mut obs,
    );
    assert_eq!(
        out.as_slice(),
        &[OutputEvent::new(
            VirtualDeviceKind::VKeyboard,
            EV_KEY,
            KEY_ENTER,
            1
        )]
    );

    out.clear();
    compiled.handle_event(
        stick_idx,
        InputEvent::new(EV_KEY, BTN_PINKIE, 1),
        1,
        &mut out,
        &mut obs,
    );
    assert_eq!(
        out.as_slice(),
        &[OutputEvent::new(
            VirtualDeviceKind::VKeyboard,
            EV_KEY,
            KEY_ENTER,
            1
        )]
    );
}

#[test]
fn example_configs_in_repo_load_and_compile_cleanly() {
    let examples_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/config");
    let cfg = ConfigSet::load_from_dir(&examples_dir)
        .expect("examples/config/ YAML templates must load and validate cleanly");
    assert!(cfg.device("g920").is_some());
    assert!(cfg.device("vkb_gladiator").is_some());
    assert!(cfg.profile("mw5").is_some());
    assert!(cfg.profile("gamepad_template").is_some());
}
