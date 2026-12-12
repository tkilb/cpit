//! Unit tests for the Lua 5.4 configuration engine, DSL helpers, XDG directory
//! loading, strict validation, and Lua-to-CompiledProfile end-to-end execution.

use std::fs;
use std::time::{SystemTime, UNIX_EPOCH};

use cpit::config::validate::ConfigError;
use cpit::config::ConfigSet;
use cpit::event_codes::*;
use cpit::types::{InputEvent, NoopObserver, OutBuf, OutputEvent, VirtualDeviceKind};

const G920_LUA: &str = r#"
return {
  match = { vendor = 0x046d, product = 0xc262 },
  grab = true,
  ff_target = true,
  axes = {
    ABS_Y  = { min = 0, max = 255, invert = true },
    ABS_Z  = { min = 0, max = 255, invert = true },
    ABS_RZ = { min = 0, max = 255, invert = true },
  },
  aliases = {
    gas    = "ABS_Y",
    brake  = "ABS_Z",
    clutch = "ABS_RZ",
  },
}
"#;

const VKB_STICK_LUA: &str = r#"
return {
  match = { name = "VKBsim Gladiator EVO" },
  grab = true,
  aliases = {
    trigger = "BTN_TRIGGER",
    pinkie  = "BTN_PINKIE",
  },
}
"#;

const MW5_PROFILE_LUA: &str = r#"
return {
  steam_app_id = { 784080, 2000890 },
  virtual_devices = {
    joystick = true,
    gamepad  = false,
    keyboard = true,
    mouse    = false,
  },
  devices = {
    g920 = { grab = true, ff_target = false },
  },
  mappings = {
    g920 = {
      gas = pedal_to_numpad({
        hysteresis = 0.02,
        mode = "hold",
        bands = {
          { min = 0.0, max = 0.5, out = key("KEY_KP0") },
          { min = 0.5, max = 1.0, out = key("KEY_KP9") },
        },
      }),
      brake = {
        pedal_to_btn({ threshold = 0.5, out = key("KEY_SPACE") }),
        pedal_to_btn({ threshold = 0.5, invert = true, out = key("KEY_E") }),
      },
    },
    vkb_stick = {
      ABS_X = axis_to_axis({
        out = joy_axis("ABS_X"),
        deadzone = 0.0,
        outer_deadzone = 1.0,
        curve = 1.0,
      }),
      ABS_Y = axis_to_axis({
        out = joy_axis("ABS_Y"),
        cubic = 0.5,
      }),
      ABS_Z = axis_to_axis({
        out = joy_axis("ABS_Z"),
        points = { { 0.0, 0.0 }, { 0.5, 0.25 }, { 1.0, 1.0 } },
      }),
      trigger = toggle({ name = "fire_lock", out = joy_btn(1) }),
      pinkie  = shift("sniper"),
      BTN_THUMB = pulse({ out = key("KEY_R"), duration_ms = 40 }),
      BTN_TOP   = multi({ key("KEY_LEFTSHIFT"), key("KEY_W") }),
      chord({ inputs = { "BTN_BASE", "BTN_BASE2" }, out = key("KEY_ESC") }),
      thumbstick({
        x = "ABS_RX",
        y = "ABS_RY",
        out_x = joy_axis("ABS_RX"),
        out_y = joy_axis("ABS_RY"),
        deadzone = 0.1,
        curve = 2.0,
      }),
    },
  },
  layers = {
    sniper = {
      vkb_stick = {
        ABS_X = axis_to_axis({
          out = joy_axis("ABS_X"),
          curve = 3.0,
        }),
      },
    },
  },
}
"#;

#[test]
fn loads_valid_lua_configs_and_executes_compiled_profile() {
    let cfg = ConfigSet::load_from_sources(
        &[("g920", G920_LUA), ("vkb_stick", VKB_STICK_LUA)],
        &[("mw5", MW5_PROFILE_LUA)],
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
        dev_dir.join("pedals_file.lua"),
        r#"return { id = "pedals", match = { name = "Pedals" } }"#,
    )
    .unwrap();
    fs::write(
        prof_dir.join("racing.lua"),
        r#"
        return {
          steam_app_id = 12345,
          virtual_devices = { gamepad = true },
          mappings = {
            pedals = {
              BTN_SOUTH = btn_to_btn(gamepad_btn("A")),
            },
          },
        }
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
fn rejects_malformed_lua_and_blocks_sandbox_escape() {
    let err = ConfigSet::load_from_sources(&[("bad", "return { invalid syntax")], &[]).unwrap_err();
    assert!(matches!(err, ConfigError::Lua { .. }));

    // `os` and `io` are excluded from the sandbox.
    let sandbox_err =
        ConfigSet::load_from_sources(&[("escape", r#"os.execute("echo pwned"); return {}"#)], &[])
            .unwrap_err();
    assert!(matches!(sandbox_err, ConfigError::Lua { .. }));
}

#[test]
fn validates_duplicate_ids_steam_app_ids_and_reserved_idle() {
    // Duplicate device IDs (filename stem vs explicit id override).
    let dup_dev = ConfigSet::load_from_sources(
        &[
            ("g920", "return {}"),
            ("other_file", r#"return { id = "g920" }"#),
        ],
        &[],
    )
    .unwrap_err();
    assert!(dup_dev.to_string().contains("duplicate device id 'g920'"));

    // Duplicate Steam App IDs across two profiles.
    let dup_app = ConfigSet::load_from_sources(
        &[],
        &[
            ("game_a", "return { steam_app_id = 784080 }"),
            ("game_b", "return { steam_app_id = { 100, 784080 } }"),
        ],
    )
    .unwrap_err();
    assert!(dup_app
        .to_string()
        .contains("duplicate steam_app_id 784080"));

    // Reserved profile name "idle".
    let idle_err = ConfigSet::load_from_sources(&[], &[("idle", "return {}")]).unwrap_err();
    assert!(idle_err.to_string().contains("reserved"));
}

#[test]
fn validates_unknown_devices_events_aliases_layers_and_curves() {
    // Invalid key name in DSL helper.
    let bad_key = ConfigSet::load_from_sources(
        &[("dev", "return {}")],
        &[(
            "p",
            r#"return { mappings = { dev = { BTN_SOUTH = btn_to_btn(key("KEY_DOES_NOT_EXIST")) } } }"#,
        )],
    )
    .unwrap_err();
    assert!(bad_key.to_string().contains("KEY_DOES_NOT_EXIST"));

    // Out-of-range joy_btn(57).
    let bad_joy_btn = ConfigSet::load_from_sources(
        &[("dev", "return {}")],
        &[(
            "p",
            r#"return { mappings = { dev = { BTN_SOUTH = btn_to_btn(joy_btn(57)) } } }"#,
        )],
    )
    .unwrap_err();
    assert!(bad_joy_btn.to_string().contains("1..=56"));

    // Unknown device in mappings.
    let unknown_dev = ConfigSet::load_from_sources(
        &[],
        &[(
            "p",
            r#"return { mappings = { ghost = { BTN_SOUTH = btn_to_btn(key("KEY_A")) } } }"#,
        )],
    )
    .unwrap_err();
    assert!(unknown_dev.to_string().contains("unknown device 'ghost'"));

    // Unknown event / alias on device.
    let unknown_alias = ConfigSet::load_from_sources(
        &[("dev", "return {}")],
        &[(
            "p",
            r#"return { mappings = { dev = { nonexistent_pedal = pedal_to_btn({ threshold = 0.5, out = key("KEY_A") }) } } }"#,
        )],
    )
    .unwrap_err();
    assert!(unknown_alias.to_string().contains("nonexistent_pedal"));

    // Unknown layer name in shift().
    let unknown_layer = ConfigSet::load_from_sources(
        &[("dev", "return {}")],
        &[(
            "p",
            r#"return { mappings = { dev = { BTN_PINKIE = shift("missing_layer") } } }"#,
        )],
    )
    .unwrap_err();
    assert!(unknown_layer.to_string().contains("missing_layer"));

    // Conflicting curve options (curve + cubic).
    let bad_curve = ConfigSet::load_from_sources(
        &[("dev", "return {}")],
        &[(
            "p",
            r#"return { mappings = { dev = { ABS_X = axis_to_axis({ out = joy_axis("ABS_X"), curve = 2.0, cubic = 0.5 }) } } }"#,
        )],
    )
    .unwrap_err();
    assert!(bad_curve.to_string().contains("at most one"));

    // Invalid deadzone caught by dry-run compile during ConfigSet load.
    let bad_dz = ConfigSet::load_from_sources(
        &[("dev", "return {}")],
        &[(
            "p",
            r#"return { mappings = { dev = { ABS_X = axis_to_axis({ out = joy_axis("ABS_X"), deadzone = 0.8, outer_deadzone = 0.5 }) } } }"#,
        )],
    )
    .unwrap_err();
    assert!(matches!(bad_dz, ConfigError::Compile { .. }));
}

#[test]
fn supports_inline_and_inventory_todo_placeholders_with_zero_hot_path_cost() {
    let profile_lua = r#"
    return {
      virtual_devices = { keyboard = true },
      mappings = {
        vkb_stick = {
          trigger    = btn_to_btn(key("KEY_SPACE")),
          BTN_THUMB2 = todo("Override Shutdown", { out = key("KEY_O"), note = "move to throttle" }),
        },
        g920 = {
          -- Only a placeholder on g920: g920 should NOT be grabbed or added to hot-path devices!
          brake = todo("Airbrake"),
        },
      },
      layers = {
        sniper = {
          vkb_stick = {
            BTN_TOP = todo("Thermal Vision"),
          },
        },
      },
      unmapped = {
        todo("Coolant Flush", { default = key("KEY_C"), note = "pick thumb button" }),
        todo({ action = "ECM Toggle", out = key("KEY_J") }),
        "Center Legs to Torso",
      },
    }
    "#;

    let cfg = ConfigSet::load_from_sources(
        &[("g920", G920_LUA), ("vkb_stick", VKB_STICK_LUA)],
        &[("inventory_test", profile_lua)],
    )
    .expect("profile with todo placeholders should validate and compile");

    let mut compiled = cfg.compile_profile("inventory_test").unwrap();

    // g920 only had a placeholder, so it is not grabbed / not in compiled hot-path devices.
    assert!(compiled.device_index("g920").is_none());
    let stick_idx = compiled.device_index("vkb_stick").unwrap();

    // Pressing the inline todo button produces zero output events (no-op on hot path).
    let mut out = OutBuf::new();
    let mut obs = NoopObserver;
    compiled.handle_event(
        stick_idx,
        InputEvent::new(EV_KEY, BTN_THUMB2, 1),
        0,
        &mut out,
        &mut obs,
    );
    assert!(out.is_empty());

    // Real binding on the same device still works normally.
    compiled.handle_event(
        stick_idx,
        InputEvent::new(EV_KEY, BTN_TRIGGER, 1),
        10,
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

    // All 6 placeholders (3 inline + 3 inventory) are preserved in cold-path metadata.
    assert_eq!(compiled.todo_count(), 6);
    let locations: Vec<(String, String)> = compiled
        .placeholders()
        .iter()
        .map(|p| (p.location_label(), p.action.clone()))
        .collect();
    assert!(locations.contains(&("vkb_stick.BTN_THUMB2".into(), "Override Shutdown".into())));
    assert!(locations.contains(&("g920.brake".into(), "Airbrake".into())));
    assert!(locations.contains(&(
        "layers.sniper.vkb_stick.BTN_TOP".into(),
        "Thermal Vision".into()
    )));
    assert!(locations.contains(&("unmapped".into(), "Coolant Flush".into())));
    assert!(locations.contains(&("unmapped".into(), "ECM Toggle".into())));
    assert!(locations.contains(&("unmapped".into(), "Center Legs to Torso".into())));

    // Validation rejects empty todo actions.
    let empty_err = ConfigSet::load_from_sources(
        &[("vkb_stick", VKB_STICK_LUA)],
        &[("bad", r#"return { unmapped = { todo("   ") } }"#)],
    )
    .unwrap_err();
    assert!(empty_err.to_string().contains("must not be empty"));
}

#[test]
fn example_config_templates_validate_and_compile_cleanly() {
    let examples_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/config");
    let cfg = ConfigSet::load_from_dir(&examples_dir)
        .expect("examples/config sample templates must always validate cleanly");
    assert!(cfg.profile("mw5").is_some());
    assert!(cfg.profile("gamepad_template").is_some());
    assert_eq!(cfg.compile_profile("mw5").unwrap().todo_count(), 4);
}

#[test]
fn supports_raw_numeric_event_codes_for_unnamed_hotas_buttons() {
    let dev_lua = r#"
    return {
      match = { vendor = 0x231d, product = 0x0200 },
      aliases = {
        hat2d = "KEY(300)",
        hat2l = "KEY(0x12d)",
        hat0c = "KEY(717)",
      },
    }
    "#;
    let prof_lua = r#"
    return {
      virtual_devices = { joystick = true },
      mappings = {
        vkb = {
          hat2d = btn_to_btn(joy_btn(13)),
          hat2l = btn_to_btn(joy_btn(14)),
          hat0c = btn_to_btn(joy_btn(15)),
        },
      },
    }
    "#;
    let cfg = ConfigSet::load_from_sources(&[("vkb", dev_lua)], &[("p", prof_lua)]).unwrap();
    let mut compiled = cfg.compile_profile("p").unwrap();
    let idx = compiled.device_index("vkb").unwrap();
    let mut out = OutBuf::new();
    let mut obs = NoopObserver;

    compiled.handle_event(idx, InputEvent::new(EV_KEY, 300, 1), 0, &mut out, &mut obs);
    assert_eq!(
        out.as_slice(),
        &[OutputEvent::new(
            VirtualDeviceKind::VJoystick,
            EV_KEY,
            0x12c,
            1
        )]
    );
}

#[test]
fn lua_combined_axis_merges_dual_pedals_into_bipolar_rudder() {
    let tlcm_lua = r#"
    return {
      match = { vendor = 0x044f, product = 0xb371 },
      axes = {
        ABS_X = { min = 0, max = 1023 },
        ABS_Y = { min = 0, max = 1023 },
      },
      aliases = {
        left  = "ABS_X",
        right = "ABS_Y",
      },
    }
    "#;
    let prof_lua = r#"
    return {
      virtual_devices = { joystick = true },
      mappings = {
        tlcm = {
          combined_axis({
            neg = "left",
            pos = "right",
            out = joy_axis("ABS_RZ"),
            deadzone = 0.02,
          }),
        },
      },
    }
    "#;

    let cfg = ConfigSet::load_from_sources(&[("tlcm", tlcm_lua)], &[("sim", prof_lua)]).unwrap();
    let mut compiled = cfg.compile_profile("sim").unwrap();
    let idx = compiled.device_index("tlcm").unwrap();
    let mut out = OutBuf::new();
    let mut obs = NoopObserver;

    // Press left pedal full (1023) -> -32767.
    compiled.handle_event(
        idx,
        InputEvent::new(EV_ABS, ABS_X, 1023),
        0,
        &mut out,
        &mut obs,
    );
    assert_eq!(
        out.as_slice(),
        &[OutputEvent::new(
            VirtualDeviceKind::VJoystick,
            EV_ABS,
            ABS_RZ,
            -32767
        )]
    );

    // Release left (0), press right full (1023) -> +32767.
    out.clear();
    compiled.handle_event(
        idx,
        InputEvent::new(EV_ABS, ABS_X, 0),
        10,
        &mut out,
        &mut obs,
    );
    out.clear();
    compiled.handle_event(
        idx,
        InputEvent::new(EV_ABS, ABS_Y, 1023),
        20,
        &mut out,
        &mut obs,
    );
    assert_eq!(
        out.as_slice(),
        &[OutputEvent::new(
            VirtualDeviceKind::VJoystick,
            EV_ABS,
            ABS_RZ,
            32767
        )]
    );
}

#[test]
fn declarative_actions_dsl_supports_bindings_layers_groups_and_auto_todos() {
    let prof_lua = r#"
    return {
      steam_app_id = 2168680,
      virtual_devices = { joystick = true, keyboard = true },
      actions = {
        -- Bare target shorthand (both `map(...)` and `action(...)` work)
        map("Target Select", { from = "vkb_stick.trigger", to = key("KEY_ENTER") }),
        -- Multi-input from list (both inputs emit KEY_B)
        action("Activate Brake", { from = { "vkb_stick.BTN_THUMB", "vkb_stick.BTN_TOP" }, to = key("KEY_B") }),
        -- Combined axis via neg/pos
        action("Yaw Rudder", {
          neg = "g920.gas",
          pos = "g920.brake",
          to = combined_axis({ out = joy_axis("ABS_RZ"), deadzone = 0.02 }),
        }),
        -- Inline layer declaration without needing a separate `layers = {}` block
        action("Sniper Shift", { from = "vkb_stick.pinkie", to = shift("sniper") }),
        action("Pitch Base",   { from = "vkb_stick.ABS_X",  to = axis_to_axis({ out = joy_axis("ABS_X"), curve = 1.0 }) }),
        action("Pitch Sniper", {
          layer = "sniper",
          from = "vkb_stick.ABS_X",
          to = axis_to_axis({ out = joy_axis("ABS_X"), curve = 3.0 }),
        }),
        -- Omitting `from` OR omitting `to` automatically becomes an incomplete mapping (preserving file order!)
        action("Toggle Radar", { to = key("KEY_R"), note = "assign to base switch" }),
        action("Night Vision", { to = key("KEY_N") }),
        map("Reserved Thumb Button", { from = "vkb_stick.BTN_THUMB2" }),
      },
    }
    "#;

    let cfg = ConfigSet::load_from_sources(
        &[("g920", G920_LUA), ("vkb_stick", VKB_STICK_LUA)],
        &[("decl_sim", prof_lua)],
    )
    .expect("declarative actions profile should validate and compile");

    let mut compiled = cfg.compile_profile("decl_sim").unwrap();
    let stick_idx = compiled.device_index("vkb_stick").unwrap();
    let mut out = OutBuf::new();
    let mut obs = NoopObserver;

    // 1. Bare target shorthand works.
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

    // 2. Multi-input `from` binds both buttons to KEY_B.
    out.clear();
    compiled.handle_event(
        stick_idx,
        InputEvent::new(EV_KEY, BTN_TOP, 1),
        10,
        &mut out,
        &mut obs,
    );
    assert_eq!(
        out.as_slice(),
        &[OutputEvent::new(
            VirtualDeviceKind::VKeyboard,
            EV_KEY,
            KEY_B,
            1
        )]
    );

    // 3. Inline layer switching works (`curve = 3.0` on sniper layer -> ~4096 at half stick).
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

    // 4. Omitted `from` or omitted `to` entries become ordered incomplete mappings.
    assert_eq!(compiled.todo_count(), 3);
    assert_eq!(compiled.placeholders()[0].action, "Toggle Radar");
    assert_eq!(
        compiled.placeholders()[0].note.as_deref(),
        Some("assign to base switch")
    );
    assert_eq!(compiled.placeholders()[1].action, "Night Vision");
    assert_eq!(compiled.placeholders()[2].action, "Reserved Thumb Button");
}
