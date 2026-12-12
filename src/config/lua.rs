//! Sandboxed `mlua` (Lua 5.4) loader and declarative DSL helpers.
//!
//! Lua runs strictly on the cold path (startup and hot-reload). The sandbox
//! omits `io`, `os`, `package`, and `debug` so config files cannot perform
//! arbitrary filesystem or process side effects.

use std::collections::BTreeMap;

use mlua::{Lua, LuaOptions, StdLib, Table, Value};

use crate::compiler::MAX_LAYERS;
use crate::config::ir::{
    AxisCalibrationIr, DeviceConfigIr, DeviceMatchIr, DeviceOverrideIr, InputSourceIr, MappingIr,
    PlaceholderIr, PlaceholderSourceIr, ProfileConfigIr, TranslatorSpec,
};
use crate::config::validate::ConfigError;
use crate::event_codes::{
    joy_btn_index_to_code, parse_abs_name, parse_event_name, parse_gamepad_btn_name,
    parse_key_name, parse_rel_name, EV_ABS, EV_KEY, EV_REL,
};
use crate::translators::axis::{BandMode, PedalBand, ThresholdDirection};
use crate::translators::curve::CurveSpec;
use crate::types::{
    OutputTarget, VirtualDeviceKind, VirtualDevicesConfig, DEFAULT_AXIS_MAX, DEFAULT_AXIS_MIN,
};

const NS_PER_MS: u64 = 1_000_000;
const DEFAULT_TICK_MS: u64 = 8;
const DEFAULT_PULSE_MS: u64 = 50;

/// Creates a sandboxed Lua 5.4 VM with CPit's declarative DSL helpers injected.
fn create_sandbox() -> Result<Lua, ConfigError> {
    let stdlib = StdLib::TABLE | StdLib::STRING | StdLib::MATH | StdLib::UTF8;
    let lua = Lua::new_with(stdlib, LuaOptions::default()).map_err(|e| ConfigError::Lua {
        context: "sandbox init".into(),
        message: e.to_string(),
    })?;

    register_dsl(&lua).map_err(|e| ConfigError::Lua {
        context: "DSL registration".into(),
        message: e.to_string(),
    })?;

    Ok(lua)
}

fn make_target_table(
    lua: &Lua,
    dev: VirtualDeviceKind,
    ev_type: u16,
    code: u16,
) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    t.set("__cpit_target", true)?;
    t.set("device", dev as u8)?;
    t.set("ev_type", ev_type)?;
    t.set("code", code)?;
    Ok(t)
}

fn register_dsl(lua: &Lua) -> mlua::Result<()> {
    let g = lua.globals();

    // Target helpers
    g.set(
        "key",
        lua.create_function(|lua, name: String| {
            let code = parse_key_name(&name).ok_or_else(|| {
                mlua::Error::runtime(format!("unknown keyboard key name '{name}'"))
            })?;
            make_target_table(lua, VirtualDeviceKind::VKeyboard, EV_KEY, code)
        })?,
    )?;

    g.set(
        "mouse_btn",
        lua.create_function(|lua, name: String| {
            let code = parse_key_name(&name).ok_or_else(|| {
                mlua::Error::runtime(format!("unknown mouse button name '{name}'"))
            })?;
            make_target_table(lua, VirtualDeviceKind::VMouse, EV_KEY, code)
        })?,
    )?;

    g.set(
        "mouse_rel",
        lua.create_function(|lua, name: String| {
            let code = parse_rel_name(&name).ok_or_else(|| {
                mlua::Error::runtime(format!("unknown mouse relative axis '{name}'"))
            })?;
            make_target_table(lua, VirtualDeviceKind::VMouse, EV_REL, code)
        })?,
    )?;

    g.set(
        "joy_btn",
        lua.create_function(|lua, val: Value| {
            let code = match val {
                Value::Integer(n) => {
                    let idx = u32::try_from(n).ok().and_then(joy_btn_index_to_code);
                    idx.ok_or_else(|| {
                        mlua::Error::runtime(format!("joy_btn index must be in 1..=56, got {n}"))
                    })?
                }
                Value::String(s) => {
                    let name = s.to_str()?;
                    parse_key_name(&name).ok_or_else(|| {
                        mlua::Error::runtime(format!("unknown joystick button name '{name}'"))
                    })?
                }
                _ => {
                    return Err(mlua::Error::runtime(
                        "joy_btn expects an integer (1..=56) or button name string",
                    ));
                }
            };
            make_target_table(lua, VirtualDeviceKind::VJoystick, EV_KEY, code)
        })?,
    )?;

    g.set(
        "joy_axis",
        lua.create_function(|lua, name: String| {
            let code = parse_abs_name(&name).ok_or_else(|| {
                mlua::Error::runtime(format!("unknown joystick axis name '{name}'"))
            })?;
            make_target_table(lua, VirtualDeviceKind::VJoystick, EV_ABS, code)
        })?,
    )?;

    g.set(
        "gamepad_btn",
        lua.create_function(|lua, name: String| {
            let code = parse_gamepad_btn_name(&name).ok_or_else(|| {
                mlua::Error::runtime(format!("unknown gamepad button name '{name}'"))
            })?;
            make_target_table(lua, VirtualDeviceKind::VGamepad, EV_KEY, code)
        })?,
    )?;

    g.set(
        "gamepad_axis",
        lua.create_function(|lua, name: String| {
            let code = parse_abs_name(&name).ok_or_else(|| {
                mlua::Error::runtime(format!("unknown gamepad axis name '{name}'"))
            })?;
            make_target_table(lua, VirtualDeviceKind::VGamepad, EV_ABS, code)
        })?,
    )?;

    // Translator constructors
    register_tagged_ctor(lua, "btn_to_axis")?;
    register_tagged_ctor(lua, "btn_to_rel")?;
    register_tagged_ctor(lua, "axis_to_axis")?;
    register_tagged_ctor(lua, "axis_to_btn")?;
    register_tagged_ctor(lua, "axis_to_rel")?;
    register_tagged_ctor(lua, "pedal_to_btn")?;
    register_tagged_ctor(lua, "pedal_to_numpad")?;
    register_tagged_ctor(lua, "toggle")?;
    register_tagged_ctor(lua, "pulse")?;
    register_tagged_ctor(lua, "multi")?;
    register_tagged_ctor(lua, "chord")?;
    register_tagged_ctor(lua, "combined_axis")?;
    register_tagged_ctor(lua, "thumbstick")?;

    // `btn_to_btn` accepts either `btn_to_btn(key("KEY_SPACE"))` or `btn_to_btn({ out = ... })`.
    g.set(
        "btn_to_btn",
        lua.create_function(|lua, arg: Table| {
            let is_target: bool = arg.get::<bool>("__cpit_target").unwrap_or(false);
            if is_target {
                let tbl = lua.create_table()?;
                tbl.set("__cpit_translator", "btn_to_btn")?;
                tbl.set("out", arg)?;
                Ok(tbl)
            } else {
                arg.set("__cpit_translator", "btn_to_btn")?;
                Ok(arg)
            }
        })?,
    )?;

    // `layer("sniper")` / `shift("sniper")` or `layer({ name = "sniper" })`.
    let layer_fn = |lua: &Lua, arg: Value| -> mlua::Result<Table> {
        match arg {
            Value::String(name) => {
                let tbl = lua.create_table()?;
                tbl.set("__cpit_translator", "layer")?;
                tbl.set("name", name)?;
                Ok(tbl)
            }
            Value::Table(tbl) => {
                tbl.set("__cpit_translator", "layer")?;
                Ok(tbl)
            }
            _ => Err(mlua::Error::runtime(
                "layer/shift expects a layer name string or table { name = ... }",
            )),
        }
    };
    g.set("layer", lua.create_function(layer_fn)?)?;
    g.set("shift", lua.create_function(layer_fn)?)?;

    // `todo("action")`, `todo("action", { out = ..., note = ... })`, or `todo({ action = ... })`.
    g.set(
        "todo",
        lua.create_function(|lua, (first, second): (Value, Option<Table>)| match first {
            Value::String(action) => {
                let tbl = match second {
                    Some(opts) => opts,
                    None => lua.create_table()?,
                };
                tbl.set("__cpit_placeholder", true)?;
                tbl.set("action", action)?;
                Ok(tbl)
            }
            Value::Table(tbl) => {
                tbl.set("__cpit_placeholder", true)?;
                Ok(tbl)
            }
            _ => Err(mlua::Error::runtime(
                "todo expects an action string or table { action = ..., out = ..., note = ... }",
            )),
        })?,
    )?;

    // `map("Target Select", { from = "vkb_right.p1", to = key("KEY_ENTER") })`
    // (also aliased as `action(...)`). Omitting `from` automatically registers a TODO placeholder.
    let map_fn = |lua: &Lua, (name, opts): (String, Option<Table>)| -> mlua::Result<Table> {
        let tbl = match opts {
            Some(t) => t,
            None => lua.create_table()?,
        };
        tbl.set("__cpit_action", true)?;
        tbl.set("name", name)?;
        Ok(tbl)
    };
    g.set("map", lua.create_function(map_fn)?)?;
    g.set("action", lua.create_function(map_fn)?)?;

    Ok(())
}

fn register_tagged_ctor(lua: &Lua, kind: &'static str) -> mlua::Result<()> {
    let g = lua.globals();
    g.set(
        kind,
        lua.create_function(move |_, tbl: Table| {
            tbl.set("__cpit_translator", kind)?;
            Ok(tbl)
        })?,
    )
}

/// Evaluates a device Lua file (`~/.config/cpit/devices/<name>.lua`) into `DeviceConfigIr`.
pub fn load_device_from_str(default_id: &str, src: &str) -> Result<DeviceConfigIr, ConfigError> {
    let lua = create_sandbox()?;
    let val: Value = lua
        .load(src)
        .set_name(format!("device:{default_id}"))
        .eval()
        .map_err(|e| ConfigError::Lua {
            context: format!("device '{default_id}'"),
            message: e.to_string(),
        })?;

    let tbl = match val {
        Value::Table(t) => t,
        _ => {
            return Err(ConfigError::Validation(format!(
                "device '{default_id}' must return a Lua table"
            )));
        }
    };

    let id: String = tbl
        .get::<Option<String>>("id")
        .map_err(|e| lua_err(&format!("device '{default_id}'"), e))?
        .unwrap_or_else(|| default_id.to_string());

    let mut cfg = DeviceConfigIr::new(id.clone());

    if let Some(grab) = tbl
        .get::<Option<bool>>("grab")
        .map_err(|e| lua_err(&format!("device '{id}'"), e))?
    {
        cfg.grab = grab;
    }

    if let Some(ff) = tbl
        .get::<Option<bool>>("ff_target")
        .map_err(|e| lua_err(&format!("device '{id}'"), e))?
    {
        cfg.ff_target = ff;
    }

    if let Some(m) = tbl
        .get::<Option<Table>>("match")
        .map_err(|e| lua_err(&format!("device '{id}'"), e))?
    {
        cfg.matcher = DeviceMatchIr {
            vendor: m
                .get::<Option<u16>>("vendor")
                .map_err(|e| lua_err(&format!("device '{id}'.match.vendor"), e))?,
            product: m
                .get::<Option<u16>>("product")
                .map_err(|e| lua_err(&format!("device '{id}'.match.product"), e))?,
            name: m
                .get::<Option<String>>("name")
                .map_err(|e| lua_err(&format!("device '{id}'.match.name"), e))?,
            phys: m
                .get::<Option<String>>("phys")
                .map_err(|e| lua_err(&format!("device '{id}'.match.phys"), e))?,
        };
    }

    if let Some(axes) = tbl
        .get::<Option<Table>>("axes")
        .map_err(|e| lua_err(&format!("device '{id}'.axes"), e))?
    {
        for pair in axes.pairs::<String, Table>() {
            let (axis_name, axis_tbl) =
                pair.map_err(|e| lua_err(&format!("device '{id}'.axes"), e))?;
            let code = parse_abs_name(&axis_name).ok_or_else(|| {
                ConfigError::Validation(format!(
                    "device '{id}': unknown ABS axis '{axis_name}' in axes table"
                ))
            })?;
            let cal = AxisCalibrationIr {
                min: axis_tbl
                    .get::<Option<i32>>("min")
                    .map_err(|e| lua_err(&format!("device '{id}'.axes.{axis_name}.min"), e))?,
                max: axis_tbl
                    .get::<Option<i32>>("max")
                    .map_err(|e| lua_err(&format!("device '{id}'.axes.{axis_name}.max"), e))?,
                invert: axis_tbl
                    .get::<Option<bool>>("invert")
                    .map_err(|e| lua_err(&format!("device '{id}'.axes.{axis_name}.invert"), e))?
                    .unwrap_or(false),
            };
            cfg.axes.insert(code, cal);
        }
    }

    if let Some(aliases) = tbl
        .get::<Option<Table>>("aliases")
        .map_err(|e| lua_err(&format!("device '{id}'.aliases"), e))?
    {
        for pair in aliases.pairs::<String, String>() {
            let (alias_name, target_event) =
                pair.map_err(|e| lua_err(&format!("device '{id}'.aliases"), e))?;
            let parsed = parse_event_name(&target_event).ok_or_else(|| {
                ConfigError::Validation(format!(
                    "device '{id}': alias '{alias_name}' points to unknown event '{target_event}'"
                ))
            })?;
            cfg.aliases.insert(alias_name, parsed);
        }
    }

    Ok(cfg)
}

/// Evaluates a profile Lua file (`~/.config/cpit/profiles/<name>.lua`) into `ProfileConfigIr`.
pub fn load_profile_from_str(
    name: &str,
    src: &str,
    devices: &BTreeMap<String, DeviceConfigIr>,
) -> Result<ProfileConfigIr, ConfigError> {
    let lua = create_sandbox()?;
    let val: Value = lua
        .load(src)
        .set_name(format!("profile:{name}"))
        .eval()
        .map_err(|e| ConfigError::Lua {
            context: format!("profile '{name}'"),
            message: e.to_string(),
        })?;

    let tbl = match val {
        Value::Table(t) => t,
        _ => {
            return Err(ConfigError::Validation(format!(
                "profile '{name}' must return a Lua table"
            )));
        }
    };

    let mut profile = ProfileConfigIr::new(name);

    // steam_app_id: single integer or list of integers
    match tbl
        .get::<Value>("steam_app_id")
        .map_err(|e| lua_err(&format!("profile '{name}'.steam_app_id"), e))?
    {
        Value::Nil => {}
        Value::Integer(id) => {
            let app_id = u32::try_from(id).map_err(|_| {
                ConfigError::Validation(format!(
                    "profile '{name}': steam_app_id must be a positive 32-bit integer, got {id}"
                ))
            })?;
            profile.steam_app_ids.push(app_id);
        }
        Value::Table(list) => {
            for item in list.sequence_values::<i64>() {
                let id = item.map_err(|e| lua_err(&format!("profile '{name}'.steam_app_id"), e))?;
                let app_id = u32::try_from(id).map_err(|_| {
                    ConfigError::Validation(format!(
                        "profile '{name}': steam_app_id entry must be a positive 32-bit integer, got {id}"
                    ))
                })?;
                profile.steam_app_ids.push(app_id);
            }
        }
        _ => {
            return Err(ConfigError::Validation(format!(
                "profile '{name}': steam_app_id must be an integer or list of integers"
            )));
        }
    }

    // virtual_devices
    if let Some(vd) = tbl
        .get::<Option<Table>>("virtual_devices")
        .map_err(|e| lua_err(&format!("profile '{name}'.virtual_devices"), e))?
    {
        profile.virtual_devices = VirtualDevicesConfig {
            keyboard: vd
                .get::<Option<bool>>("keyboard")
                .map_err(|e| lua_err(&format!("profile '{name}'.virtual_devices"), e))?
                .unwrap_or(false),
            mouse: vd
                .get::<Option<bool>>("mouse")
                .map_err(|e| lua_err(&format!("profile '{name}'.virtual_devices"), e))?
                .unwrap_or(false),
            joystick: vd
                .get::<Option<bool>>("joystick")
                .map_err(|e| lua_err(&format!("profile '{name}'.virtual_devices"), e))?
                .unwrap_or(false),
            gamepad: vd
                .get::<Option<bool>>("gamepad")
                .map_err(|e| lua_err(&format!("profile '{name}'.virtual_devices"), e))?
                .unwrap_or(false),
        };
    }

    // Per-profile device overrides
    if let Some(dev_overrides) = tbl
        .get::<Option<Table>>("devices")
        .map_err(|e| lua_err(&format!("profile '{name}'.devices"), e))?
    {
        for pair in dev_overrides.pairs::<String, Table>() {
            let (dev_id, ov_tbl) =
                pair.map_err(|e| lua_err(&format!("profile '{name}'.devices"), e))?;
            profile.device_overrides.insert(
                dev_id.clone(),
                DeviceOverrideIr {
                    grab: ov_tbl
                        .get::<Option<bool>>("grab")
                        .map_err(|e| lua_err(&format!("profile '{name}'.devices.{dev_id}"), e))?,
                    ff_target: ov_tbl
                        .get::<Option<bool>>("ff_target")
                        .map_err(|e| lua_err(&format!("profile '{name}'.devices.{dev_id}"), e))?,
                },
            );
        }
    }

    // Discover named layers first (from both `layers = { ... }` and `layer = "..."`
    // inside `actions = { ... }`) so `layer("name")` / `shift("name")` can resolve IDs.
    let mut layer_names_set: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let layers_tbl = tbl
        .get::<Option<Table>>("layers")
        .map_err(|e| lua_err(&format!("profile '{name}'.layers"), e))?;
    if let Some(ref lt) = layers_tbl {
        for pair in lt.pairs::<String, Table>() {
            let (layer_name, _) =
                pair.map_err(|e| lua_err(&format!("profile '{name}'.layers"), e))?;
            layer_names_set.insert(layer_name);
        }
    }
    let maps_tbl = tbl
        .get::<Option<Table>>("maps")
        .map_err(|e| lua_err(&format!("profile '{name}'.maps"), e))?;
    let actions_tbl = tbl
        .get::<Option<Table>>("actions")
        .map_err(|e| lua_err(&format!("profile '{name}'.actions"), e))?;
    for list_tbl in [maps_tbl.as_ref(), actions_tbl.as_ref()]
        .into_iter()
        .flatten()
    {
        for item in list_tbl.sequence_values::<Table>() {
            let act = item.map_err(|e| lua_err(&format!("profile '{name}'.maps"), e))?;
            if let Some(lname) = act
                .get::<Option<String>>("layer")
                .map_err(|e| lua_err(&format!("profile '{name}'.maps.layer"), e))?
            {
                layer_names_set.insert(lname);
            }
        }
    }

    let mut layer_ids: BTreeMap<String, u8> = BTreeMap::new();
    if layer_names_set.len() >= MAX_LAYERS {
        return Err(ConfigError::Validation(format!(
            "profile '{name}': defines {} layers, maximum is {}",
            layer_names_set.len(),
            MAX_LAYERS - 1
        )));
    }
    for (i, lname) in layer_names_set.into_iter().enumerate() {
        layer_ids.insert(lname, (i + 1) as u8);
    }

    // Parse action-first declarative `maps = { map(...), ... }` (and `actions = { action(...), ... }`)
    for list_tbl in [maps_tbl, actions_tbl].into_iter().flatten() {
        parse_actions_list(
            name,
            &list_tbl,
            devices,
            &layer_ids,
            &mut profile.mappings,
            &mut profile.placeholders,
        )?;
    }

    // Parse base layer mappings (layer_id = 0)
    if let Some(mappings_tbl) = tbl
        .get::<Option<Table>>("mappings")
        .map_err(|e| lua_err(&format!("profile '{name}'.mappings"), e))?
    {
        parse_device_mappings_table(
            name,
            0,
            None,
            &mappings_tbl,
            devices,
            &layer_ids,
            &mut profile.mappings,
            &mut profile.placeholders,
        )?;
    }

    // Parse named layer mappings (layer_id = 1..N)
    if let Some(lt) = layers_tbl {
        for (layer_name, layer_id) in &layer_ids {
            let layer_mappings: Table = lt
                .get(layer_name.as_str())
                .map_err(|e| lua_err(&format!("profile '{name}'.layers.{layer_name}"), e))?;
            parse_device_mappings_table(
                name,
                *layer_id,
                Some(layer_name.as_str()),
                &layer_mappings,
                devices,
                &layer_ids,
                &mut profile.mappings,
                &mut profile.placeholders,
            )?;
        }
    }

    // Parse profile-level `unmapped = { todo(...), ... }` action inventory
    if let Some(unmapped_tbl) = tbl
        .get::<Option<Table>>("unmapped")
        .map_err(|e| lua_err(&format!("profile '{name}'.unmapped"), e))?
    {
        for item in unmapped_tbl.sequence_values::<Value>() {
            let val = item.map_err(|e| lua_err(&format!("profile '{name}'.unmapped"), e))?;
            let placeholder = match val {
                Value::String(s) => {
                    let action = s
                        .to_str()
                        .map_err(|e| lua_err(&format!("profile '{name}'.unmapped"), e))?
                        .trim()
                        .to_string();
                    if action.is_empty() {
                        return Err(ConfigError::Validation(format!(
                            "profile '{name}'.unmapped: placeholder action must not be empty"
                        )));
                    }
                    PlaceholderIr {
                        action,
                        out: None,
                        note: None,
                        source: PlaceholderSourceIr::Inventory,
                    }
                }
                Value::Table(t) => {
                    parse_placeholder_table(name, &t, PlaceholderSourceIr::Inventory)?
                }
                _ => {
                    return Err(ConfigError::Validation(format!(
                        "profile '{name}'.unmapped: entries must be todo(...) or action strings"
                    )));
                }
            };
            profile.placeholders.push(placeholder);
        }
    }

    Ok(profile)
}

#[allow(clippy::too_many_arguments)]
fn parse_device_mappings_table(
    profile_name: &str,
    layer_id: u8,
    layer_name: Option<&str>,
    mappings_tbl: &Table,
    devices: &BTreeMap<String, DeviceConfigIr>,
    layer_ids: &BTreeMap<String, u8>,
    out_mappings: &mut Vec<MappingIr>,
    out_placeholders: &mut Vec<PlaceholderIr>,
) -> Result<(), ConfigError> {
    for pair in mappings_tbl.pairs::<String, Table>() {
        let (device_id, dev_map_tbl) =
            pair.map_err(|e| lua_err(&format!("profile '{profile_name}'.mappings"), e))?;
        let dev_cfg = devices.get(&device_id).ok_or_else(|| {
            ConfigError::Validation(format!(
                "profile '{profile_name}': mapping references unknown device '{device_id}'"
            ))
        })?;

        for entry in dev_map_tbl.pairs::<Value, Value>() {
            let (k, v) = entry.map_err(|e| {
                lua_err(&format!("profile '{profile_name}'.mappings.{device_id}"), e)
            })?;
            match k {
                // Keyed single-input binding (or list of translators on that input)
                Value::String(key_str) => {
                    let input_name = key_str
                        .to_str()
                        .map_err(|e| lua_err(profile_name, e))?
                        .to_string();
                    let (ev_type, code) = resolve_device_event(profile_name, dev_cfg, &input_name)?;
                    let input_src = InputSourceIr::new(device_id.clone(), ev_type, code);

                    let val_tbl = match v {
                        Value::Table(t) => t,
                        _ => {
                            return Err(ConfigError::Validation(format!(
                                "profile '{profile_name}': mapping '{device_id}.{input_name}' must be a translator or list of translators"
                            )));
                        }
                    };

                    if val_tbl.get::<bool>("__cpit_placeholder").unwrap_or(false) {
                        let source = PlaceholderSourceIr::Inline {
                            layer_id,
                            layer_name: layer_name.map(str::to_string),
                            input: input_src,
                            input_label: input_name,
                        };
                        out_placeholders.push(parse_placeholder_table(
                            profile_name,
                            &val_tbl,
                            source,
                        )?);
                    } else if val_tbl
                        .get::<Option<String>>("__cpit_translator")
                        .ok()
                        .flatten()
                        .is_some()
                    {
                        let spec = parse_translator_spec(profile_name, &val_tbl, layer_ids)?;
                        out_mappings.push(MappingIr {
                            layer_id,
                            inputs: vec![input_src],
                            spec,
                        });
                    } else {
                        // List of translators (or inline todo placeholders) bound to the same input
                        let mut found_any = false;
                        for item in val_tbl.sequence_values::<Table>() {
                            let t = item.map_err(|e| {
                                lua_err(
                                    &format!("profile '{profile_name}'.mappings.{device_id}.{input_name}"),
                                    e,
                                )
                            })?;
                            if t.get::<bool>("__cpit_placeholder").unwrap_or(false) {
                                let source = PlaceholderSourceIr::Inline {
                                    layer_id,
                                    layer_name: layer_name.map(str::to_string),
                                    input: input_src.clone(),
                                    input_label: input_name.clone(),
                                };
                                out_placeholders.push(parse_placeholder_table(
                                    profile_name,
                                    &t,
                                    source,
                                )?);
                            } else {
                                let spec = parse_translator_spec(profile_name, &t, layer_ids)?;
                                out_mappings.push(MappingIr {
                                    layer_id,
                                    inputs: vec![input_src.clone()],
                                    spec,
                                });
                            }
                            found_any = true;
                        }
                        if !found_any {
                            return Err(ConfigError::Validation(format!(
                                "profile '{profile_name}': mapping '{device_id}.{input_name}' is not a valid translator"
                            )));
                        }
                    }
                }
                // Array entry: multi-input group translator (`chord` or `thumbstick`) on this device
                Value::Integer(_) => {
                    let val_tbl = match v {
                        Value::Table(t) => t,
                        _ => {
                            return Err(ConfigError::Validation(format!(
                                "profile '{profile_name}': array entry in '{device_id}' must be a group translator (chord/thumbstick)"
                            )));
                        }
                    };
                    let kind: String = val_tbl
                        .get::<Option<String>>("__cpit_translator")
                        .map_err(|e| lua_err(profile_name, e))?
                        .ok_or_else(|| {
                            ConfigError::Validation(format!(
                                "profile '{profile_name}': array entry in '{device_id}' must be a translator constructor"
                            ))
                        })?;

                    match kind.as_str() {
                        "chord" => {
                            let inputs_tbl: Table = val_tbl.get("inputs").map_err(|e| {
                                lua_err(&format!("profile '{profile_name}'.chord.inputs"), e)
                            })?;
                            let mut inputs = Vec::new();
                            for item in inputs_tbl.sequence_values::<String>() {
                                let name = item.map_err(|e| {
                                    lua_err(&format!("profile '{profile_name}'.chord.inputs"), e)
                                })?;
                                let (ev_type, code) =
                                    resolve_device_event(profile_name, dev_cfg, &name)?;
                                inputs.push(InputSourceIr::new(device_id.clone(), ev_type, code));
                            }
                            let spec = parse_translator_spec(profile_name, &val_tbl, layer_ids)?;
                            out_mappings.push(MappingIr {
                                layer_id,
                                inputs,
                                spec,
                            });
                        }
                        "combined_axis" => {
                            let neg_name: String = val_tbl.get("neg").map_err(|e| {
                                lua_err(&format!("profile '{profile_name}'.combined_axis.neg"), e)
                            })?;
                            let pos_name: String = val_tbl.get("pos").map_err(|e| {
                                lua_err(&format!("profile '{profile_name}'.combined_axis.pos"), e)
                            })?;
                            let (neg_type, neg_code) =
                                resolve_device_event(profile_name, dev_cfg, &neg_name)?;
                            let (pos_type, pos_code) =
                                resolve_device_event(profile_name, dev_cfg, &pos_name)?;
                            let spec = parse_translator_spec(profile_name, &val_tbl, layer_ids)?;
                            out_mappings.push(MappingIr {
                                layer_id,
                                inputs: vec![
                                    InputSourceIr::new(device_id.clone(), neg_type, neg_code),
                                    InputSourceIr::new(device_id.clone(), pos_type, pos_code),
                                ],
                                spec,
                            });
                        }
                        "thumbstick" => {
                            let x_name: String = val_tbl.get("x").map_err(|e| {
                                lua_err(&format!("profile '{profile_name}'.thumbstick.x"), e)
                            })?;
                            let y_name: String = val_tbl.get("y").map_err(|e| {
                                lua_err(&format!("profile '{profile_name}'.thumbstick.y"), e)
                            })?;
                            let (x_type, x_code) =
                                resolve_device_event(profile_name, dev_cfg, &x_name)?;
                            let (y_type, y_code) =
                                resolve_device_event(profile_name, dev_cfg, &y_name)?;
                            let spec = parse_translator_spec(profile_name, &val_tbl, layer_ids)?;
                            out_mappings.push(MappingIr {
                                layer_id,
                                inputs: vec![
                                    InputSourceIr::new(device_id.clone(), x_type, x_code),
                                    InputSourceIr::new(device_id.clone(), y_type, y_code),
                                ],
                                spec,
                            });
                        }
                        other => {
                            return Err(ConfigError::Validation(format!(
                                "profile '{profile_name}': array entry in '{device_id}' only supports 'chord', 'combined_axis', or 'thumbstick', got '{other}'"
                            )));
                        }
                    }
                }
                _ => {
                    return Err(ConfigError::Validation(format!(
                        "profile '{profile_name}': unexpected key type in mappings.{device_id}"
                    )));
                }
            }
        }
    }
    Ok(())
}

fn resolve_qualified_input(
    profile_name: &str,
    devices: &BTreeMap<String, DeviceConfigIr>,
    spec: &str,
) -> Result<InputSourceIr, ConfigError> {
    let (device_id, event_name) = spec.split_once('.').ok_or_else(|| {
        ConfigError::Validation(format!(
            "profile '{profile_name}': expected '<device>.<input>' in action, got '{spec}'"
        ))
    })?;
    let dev_cfg = devices.get(device_id).ok_or_else(|| {
        ConfigError::Validation(format!(
            "profile '{profile_name}': action references unknown device '{device_id}'"
        ))
    })?;
    let (ev_type, code) = resolve_device_event(profile_name, dev_cfg, event_name)?;
    Ok(InputSourceIr::new(device_id.to_string(), ev_type, code))
}

fn parse_actions_list(
    profile_name: &str,
    actions_tbl: &Table,
    devices: &BTreeMap<String, DeviceConfigIr>,
    layer_ids: &BTreeMap<String, u8>,
    out_mappings: &mut Vec<MappingIr>,
    out_placeholders: &mut Vec<PlaceholderIr>,
) -> Result<(), ConfigError> {
    for item in actions_tbl.sequence_values::<Table>() {
        let act = item.map_err(|e| lua_err(&format!("profile '{profile_name}'.actions"), e))?;
        if !act.get::<bool>("__cpit_action").unwrap_or(false) {
            return Err(ConfigError::Validation(format!(
                "profile '{profile_name}'.actions: entries must be created with action(\"Name\", {{ ... }})"
            )));
        }
        let action_name: String = act
            .get::<String>("name")
            .map_err(|e| lua_err(&format!("profile '{profile_name}'.action.name"), e))?
            .trim()
            .to_string();
        if action_name.is_empty() {
            return Err(ConfigError::Validation(format!(
                "profile '{profile_name}'.actions: action name must not be empty"
            )));
        }

        let layer_name: Option<String> = act.get("layer").map_err(|e| {
            lua_err(
                &format!("profile '{profile_name}'.action('{action_name}').layer"),
                e,
            )
        })?;
        let layer_id = match layer_name.as_deref() {
            None => 0u8,
            Some(lname) => *layer_ids.get(lname).ok_or_else(|| {
                ConfigError::Validation(format!(
                    "profile '{profile_name}': action '{action_name}' references unknown layer '{lname}'"
                ))
            })?,
        };

        let ctx = format!("profile '{profile_name}'.action('{action_name}')");
        let note: Option<String> = act.get("note").map_err(|e| lua_err(&ctx, e))?;
        let from_val: Value = act.get("from").map_err(|e| lua_err(&ctx, e))?;
        let to_val: Value = act.get("to").map_err(|e| lua_err(&ctx, e))?;

        // Check for group-axis shorthand fields directly on `action(...)` (`neg`/`pos` or `x`/`y`).
        let neg_opt: Option<String> = act.get("neg").map_err(|e| lua_err(&ctx, e))?;
        let pos_opt: Option<String> = act.get("pos").map_err(|e| lua_err(&ctx, e))?;
        let x_opt: Option<String> = act.get("x").map_err(|e| lua_err(&ctx, e))?;
        let y_opt: Option<String> = act.get("y").map_err(|e| lua_err(&ctx, e))?;

        let has_from = !matches!(from_val, Value::Nil)
            || (neg_opt.is_some() && pos_opt.is_some())
            || (x_opt.is_some() && y_opt.is_some());

        // No `from` input -> automatically registered as a pending TODO placeholder!
        if !has_from {
            let out = match to_val {
                Value::Table(ref t) if t.get::<bool>("__cpit_target").unwrap_or(false) => {
                    Some(parse_target_table(&ctx, t)?)
                }
                _ => None,
            };
            out_placeholders.push(PlaceholderIr {
                action: action_name,
                out,
                note,
                source: PlaceholderSourceIr::Inventory,
            });
            continue;
        }

        // Resolve `from` inputs.
        let inputs: Vec<InputSourceIr> = if let (Some(neg), Some(pos)) = (neg_opt, pos_opt) {
            vec![
                resolve_qualified_input(profile_name, devices, &neg)?,
                resolve_qualified_input(profile_name, devices, &pos)?,
            ]
        } else if let (Some(x), Some(y)) = (x_opt, y_opt) {
            vec![
                resolve_qualified_input(profile_name, devices, &x)?,
                resolve_qualified_input(profile_name, devices, &y)?,
            ]
        } else {
            match from_val {
                Value::String(s) => {
                    let spec_str = s.to_str().map_err(|e| lua_err(&ctx, e))?;
                    vec![resolve_qualified_input(profile_name, devices, &spec_str)?]
                }
                Value::Table(list) => {
                    let mut out_in = Vec::new();
                    for s in list.sequence_values::<String>() {
                        let spec_str = s.map_err(|e| lua_err(&ctx, e))?;
                        out_in.push(resolve_qualified_input(profile_name, devices, &spec_str)?);
                    }
                    if out_in.is_empty() {
                        return Err(ConfigError::Validation(format!(
                            "{ctx}: `from` list must not be empty"
                        )));
                    }
                    out_in
                }
                _ => {
                    return Err(ConfigError::Validation(format!(
                        "{ctx}: `from` must be a '<device>.<input>' string or list of strings"
                    )));
                }
            }
        };

        // Missing `to` (with `from` provided) -> incomplete mapping on that physical input (zero hot-path cost).
        if matches!(to_val, Value::Nil) {
            for input in inputs {
                let input_label = format!("0x{:02x}:{}", input.ev_type, input.code);
                out_placeholders.push(PlaceholderIr {
                    action: action_name.clone(),
                    out: None,
                    note: note.clone(),
                    source: PlaceholderSourceIr::Inline {
                        layer_id,
                        layer_name: layer_name.clone(),
                        input,
                        input_label,
                    },
                });
            }
            continue;
        }

        // Parse `to`: bare OutputTarget (shorthand btn_to_btn), translator constructor, or list of translators.
        let to_tbl = match to_val {
            Value::Table(t) => t,
            _ => {
                return Err(ConfigError::Validation(format!(
                    "{ctx}: `to` must be an output target, translator, or list of translators"
                )));
            }
        };

        if to_tbl.get::<bool>("__cpit_target").unwrap_or(false) {
            let out = parse_target_table(&ctx, &to_tbl)?;
            for input in inputs {
                out_mappings.push(MappingIr {
                    layer_id,
                    inputs: vec![input],
                    spec: TranslatorSpec::BtnToBtn { out },
                });
            }
        } else if let Some(kind) = to_tbl
            .get::<Option<String>>("__cpit_translator")
            .ok()
            .flatten()
        {
            let spec = parse_translator_spec(profile_name, &to_tbl, layer_ids)?;
            let is_group = matches!(kind.as_str(), "chord" | "combined_axis" | "thumbstick");
            if is_group {
                out_mappings.push(MappingIr {
                    layer_id,
                    inputs,
                    spec,
                });
            } else {
                for input in inputs {
                    out_mappings.push(MappingIr {
                        layer_id,
                        inputs: vec![input],
                        spec: spec.clone(),
                    });
                }
            }
        } else {
            // List of translators bound to the same input(s).
            let mut found_any = false;
            for item in to_tbl.sequence_values::<Table>() {
                let t = item.map_err(|e| lua_err(&ctx, e))?;
                let spec = parse_translator_spec(profile_name, &t, layer_ids)?;
                for input in &inputs {
                    out_mappings.push(MappingIr {
                        layer_id,
                        inputs: vec![input.clone()],
                        spec: spec.clone(),
                    });
                }
                found_any = true;
            }
            if !found_any {
                return Err(ConfigError::Validation(format!(
                    "{ctx}: `to` is not a valid target or translator"
                )));
            }
        }
    }
    Ok(())
}

fn resolve_device_event(
    profile_name: &str,
    dev: &DeviceConfigIr,
    name: &str,
) -> Result<(u16, u16), ConfigError> {
    if let Some(&pair) = dev.aliases.get(name) {
        return Ok(pair);
    }
    if let Some(pair) = parse_event_name(name) {
        return Ok(pair);
    }
    Err(ConfigError::Validation(format!(
        "profile '{profile_name}': unknown event or alias '{name}' on device '{}'",
        dev.id
    )))
}

fn parse_target(ctx: &str, tbl: &Table, field: &str) -> Result<OutputTarget, ConfigError> {
    let target_tbl: Table = tbl
        .get(field)
        .map_err(|e| lua_err(&format!("{ctx}.{field}"), e))?;
    parse_target_table(ctx, &target_tbl)
}

fn parse_target_table(ctx: &str, target_tbl: &Table) -> Result<OutputTarget, ConfigError> {
    let is_target: bool = target_tbl.get::<bool>("__cpit_target").unwrap_or(false);
    if !is_target {
        return Err(ConfigError::Validation(format!(
            "{ctx}: expected output target created by key()/joy_btn()/joy_axis()/gamepad_btn()/gamepad_axis()/mouse_btn()/mouse_rel()"
        )));
    }
    let dev_u8: u8 = target_tbl.get("device").map_err(|e| lua_err(ctx, e))?;
    let device = match dev_u8 {
        0 => VirtualDeviceKind::VKeyboard,
        1 => VirtualDeviceKind::VMouse,
        2 => VirtualDeviceKind::VJoystick,
        3 => VirtualDeviceKind::VGamepad,
        _ => {
            return Err(ConfigError::Validation(format!(
                "{ctx}: invalid virtual device tag {dev_u8}"
            )));
        }
    };
    let ev_type: u16 = target_tbl.get("ev_type").map_err(|e| lua_err(ctx, e))?;
    let code: u16 = target_tbl.get("code").map_err(|e| lua_err(ctx, e))?;
    Ok(OutputTarget::new(device, ev_type, code))
}

fn parse_curve(ctx: &str, tbl: &Table) -> Result<CurveSpec, ConfigError> {
    let exp: Option<f32> = tbl
        .get("curve")
        .map_err(|e| lua_err(&format!("{ctx}.curve"), e))?;
    let cubic: Option<f32> = tbl
        .get("cubic")
        .map_err(|e| lua_err(&format!("{ctx}.cubic"), e))?;
    let points_tbl: Option<Table> = tbl
        .get("points")
        .map_err(|e| lua_err(&format!("{ctx}.points"), e))?;

    let specified = usize::from(exp.is_some())
        + usize::from(cubic.is_some())
        + usize::from(points_tbl.is_some());
    if specified > 1 {
        return Err(ConfigError::Validation(format!(
            "{ctx}: specify at most one of 'curve', 'cubic', or 'points'"
        )));
    }

    if let Some(gamma) = exp {
        return Ok(CurveSpec::Exponent(gamma));
    }
    if let Some(a) = cubic {
        return Ok(CurveSpec::Cubic(a));
    }
    if let Some(pt_tbl) = points_tbl {
        let mut pts = Vec::new();
        let mut has_negative_x = false;
        for item in pt_tbl.sequence_values::<Table>() {
            let pair = item.map_err(|e| lua_err(&format!("{ctx}.points"), e))?;
            let x: f32 = pair
                .get(1)
                .map_err(|e| lua_err(&format!("{ctx}.points[1]"), e))?;
            let y: f32 = pair
                .get(2)
                .map_err(|e| lua_err(&format!("{ctx}.points[2]"), e))?;
            if x < 0.0 {
                has_negative_x = true;
            }
            pts.push((x, y));
        }
        return if has_negative_x {
            Ok(CurveSpec::PiecewiseAsymmetric(pts))
        } else {
            Ok(CurveSpec::PiecewiseSymmetric(pts))
        };
    }
    Ok(CurveSpec::Linear)
}

fn parse_translator_spec(
    profile_name: &str,
    tbl: &Table,
    layer_ids: &BTreeMap<String, u8>,
) -> Result<TranslatorSpec, ConfigError> {
    let kind: String = tbl
        .get::<Option<String>>("__cpit_translator")
        .map_err(|e| lua_err(profile_name, e))?
        .ok_or_else(|| {
            ConfigError::Validation(format!(
                "profile '{profile_name}': expected a translator constructor call"
            ))
        })?;
    let ctx = format!("profile '{profile_name}'.{kind}");

    match kind.as_str() {
        "btn_to_btn" => {
            let out = parse_target(&ctx, tbl, "out")?;
            Ok(TranslatorSpec::BtnToBtn { out })
        }
        "btn_to_axis" => {
            let out = parse_target(&ctx, tbl, "out")?;
            let pressed_value: i32 = tbl
                .get::<Option<i32>>("pressed")
                .map_err(|e| lua_err(&ctx, e))?
                .unwrap_or(DEFAULT_AXIS_MAX);
            let released_value: i32 = tbl
                .get::<Option<i32>>("released")
                .map_err(|e| lua_err(&ctx, e))?
                .unwrap_or(0);
            Ok(TranslatorSpec::BtnToAxis {
                out,
                pressed_value,
                released_value,
            })
        }
        "btn_to_rel" => {
            let out = parse_target(&ctx, tbl, "out")?;
            let step: i32 = tbl.get("step").map_err(|e| lua_err(&ctx, e))?;
            let repeat_ms: Option<u64> = tbl
                .get::<Option<u64>>("repeat_ms")
                .map_err(|e| lua_err(&ctx, e))?;
            Ok(TranslatorSpec::BtnToRel {
                out,
                step,
                repeat_interval_ns: repeat_ms.map(|ms| ms.saturating_mul(NS_PER_MS)),
            })
        }
        "axis_to_axis" => {
            let out = parse_target(&ctx, tbl, "out")?;
            let invert = tbl
                .get::<Option<bool>>("invert")
                .map_err(|e| lua_err(&ctx, e))?
                .unwrap_or(false);
            let deadzone = tbl
                .get::<Option<f32>>("deadzone")
                .map_err(|e| lua_err(&ctx, e))?
                .unwrap_or(0.0);
            let outer_deadzone = tbl
                .get::<Option<f32>>("outer_deadzone")
                .map_err(|e| lua_err(&ctx, e))?
                .unwrap_or(1.0);
            let sensitivity = tbl
                .get::<Option<f32>>("sensitivity")
                .map_err(|e| lua_err(&ctx, e))?
                .unwrap_or(1.0);
            let out_min = tbl
                .get::<Option<i32>>("out_min")
                .map_err(|e| lua_err(&ctx, e))?
                .unwrap_or(DEFAULT_AXIS_MIN);
            let out_max = tbl
                .get::<Option<i32>>("out_max")
                .map_err(|e| lua_err(&ctx, e))?
                .unwrap_or(DEFAULT_AXIS_MAX);
            let curve = parse_curve(&ctx, tbl)?;
            Ok(TranslatorSpec::AxisToAxis {
                out,
                invert,
                deadzone,
                outer_deadzone,
                sensitivity,
                curve,
                out_min,
                out_max,
            })
        }
        "axis_to_btn" => {
            let out = parse_target(&ctx, tbl, "out")?;
            let threshold: f32 = tbl.get("threshold").map_err(|e| lua_err(&ctx, e))?;
            let invert = tbl
                .get::<Option<bool>>("invert")
                .map_err(|e| lua_err(&ctx, e))?
                .unwrap_or(false);
            let dir_str: Option<String> = tbl.get("direction").map_err(|e| lua_err(&ctx, e))?;
            let direction = match dir_str.as_deref() {
                None | Some("positive") => ThresholdDirection::Positive,
                Some("negative") => ThresholdDirection::Negative,
                Some(other) => {
                    return Err(ConfigError::Validation(format!(
                        "{ctx}: direction must be 'positive' or 'negative', got '{other}'"
                    )));
                }
            };
            Ok(TranslatorSpec::AxisToBtn {
                out,
                threshold,
                invert,
                direction,
            })
        }
        "axis_to_rel" => {
            let out = parse_target(&ctx, tbl, "out")?;
            let invert = tbl
                .get::<Option<bool>>("invert")
                .map_err(|e| lua_err(&ctx, e))?
                .unwrap_or(false);
            let deadzone = tbl
                .get::<Option<f32>>("deadzone")
                .map_err(|e| lua_err(&ctx, e))?
                .unwrap_or(0.05);
            let outer_deadzone = tbl
                .get::<Option<f32>>("outer_deadzone")
                .map_err(|e| lua_err(&ctx, e))?
                .unwrap_or(1.0);
            let sensitivity = tbl
                .get::<Option<f32>>("sensitivity")
                .map_err(|e| lua_err(&ctx, e))?
                .unwrap_or(10.0);
            let tick_ms = tbl
                .get::<Option<u64>>("tick_ms")
                .map_err(|e| lua_err(&ctx, e))?
                .unwrap_or(DEFAULT_TICK_MS);
            let curve = parse_curve(&ctx, tbl)?;
            Ok(TranslatorSpec::AxisToRel {
                out,
                invert,
                deadzone,
                outer_deadzone,
                sensitivity,
                curve,
                tick_interval_ns: tick_ms.saturating_mul(NS_PER_MS),
            })
        }
        "pedal_to_btn" => {
            let out = parse_target(&ctx, tbl, "out")?;
            let threshold: f32 = tbl.get("threshold").map_err(|e| lua_err(&ctx, e))?;
            let invert = tbl
                .get::<Option<bool>>("invert")
                .map_err(|e| lua_err(&ctx, e))?
                .unwrap_or(false);
            Ok(TranslatorSpec::PedalToBtn {
                out,
                threshold,
                invert,
            })
        }
        "pedal_to_numpad" => {
            let bands_tbl: Table = tbl.get("bands").map_err(|e| lua_err(&ctx, e))?;
            let mut bands = Vec::new();
            for item in bands_tbl.sequence_values::<Table>() {
                let b = item.map_err(|e| lua_err(&format!("{ctx}.bands"), e))?;
                let min: f32 = b
                    .get("min")
                    .map_err(|e| lua_err(&format!("{ctx}.bands.min"), e))?;
                let max: f32 = b
                    .get("max")
                    .map_err(|e| lua_err(&format!("{ctx}.bands.max"), e))?;
                let out = parse_target(&format!("{ctx}.bands"), &b, "out")?;
                bands.push(PedalBand { min, max, out });
            }
            let invert = tbl
                .get::<Option<bool>>("invert")
                .map_err(|e| lua_err(&ctx, e))?
                .unwrap_or(false);
            let hysteresis = tbl
                .get::<Option<f32>>("hysteresis")
                .map_err(|e| lua_err(&ctx, e))?
                .unwrap_or(0.0);
            let mode_str: Option<String> = tbl.get("mode").map_err(|e| lua_err(&ctx, e))?;
            let mode = match mode_str.as_deref() {
                None | Some("hold") => BandMode::Hold,
                Some("pulse") => {
                    let pulse_ms = tbl
                        .get::<Option<u64>>("pulse_ms")
                        .map_err(|e| lua_err(&ctx, e))?
                        .unwrap_or(DEFAULT_PULSE_MS);
                    BandMode::Pulse {
                        duration_ns: pulse_ms.saturating_mul(NS_PER_MS),
                    }
                }
                Some(other) => {
                    return Err(ConfigError::Validation(format!(
                        "{ctx}: mode must be 'hold' or 'pulse', got '{other}'"
                    )));
                }
            };
            Ok(TranslatorSpec::PedalToNumpad {
                bands,
                invert,
                hysteresis,
                mode,
            })
        }
        "toggle" => {
            let out = parse_target(&ctx, tbl, "out")?;
            let name: Option<String> = tbl.get("name").map_err(|e| lua_err(&ctx, e))?;
            Ok(TranslatorSpec::Toggle { out, name })
        }
        "pulse" => {
            let out = parse_target(&ctx, tbl, "out")?;
            let duration_ms: u64 = tbl
                .get::<Option<u64>>("duration_ms")
                .map_err(|e| lua_err(&ctx, e))?
                .unwrap_or(DEFAULT_PULSE_MS);
            Ok(TranslatorSpec::Pulse {
                out,
                duration_ns: duration_ms.saturating_mul(NS_PER_MS),
            })
        }
        "multi" => {
            let mut targets = Vec::new();
            let list_tbl: Table = tbl
                .get::<Option<Table>>("outs")
                .map_err(|e| lua_err(&ctx, e))?
                .or_else(|| tbl.get::<Option<Table>>("targets").ok().flatten())
                .unwrap_or_else(|| tbl.clone());
            for item in list_tbl.sequence_values::<Table>() {
                let t = item.map_err(|e| lua_err(&ctx, e))?;
                targets.push(parse_target_table(&ctx, &t)?);
            }
            if targets.is_empty() {
                return Err(ConfigError::Validation(format!(
                    "{ctx}: multi requires at least one output target"
                )));
            }
            Ok(TranslatorSpec::Multi { targets })
        }
        "chord" => {
            let out = parse_target(&ctx, tbl, "out")?;
            Ok(TranslatorSpec::Chord { out })
        }
        "combined_axis" => {
            let out = parse_target(&ctx, tbl, "out")?;
            let invert = tbl
                .get::<Option<bool>>("invert")
                .map_err(|e| lua_err(&ctx, e))?
                .unwrap_or(false);
            let invert_neg = tbl
                .get::<Option<bool>>("invert_neg")
                .map_err(|e| lua_err(&ctx, e))?
                .unwrap_or(false);
            let invert_pos = tbl
                .get::<Option<bool>>("invert_pos")
                .map_err(|e| lua_err(&ctx, e))?
                .unwrap_or(false);
            let deadzone = tbl
                .get::<Option<f32>>("deadzone")
                .map_err(|e| lua_err(&ctx, e))?
                .unwrap_or(0.0);
            let outer_deadzone = tbl
                .get::<Option<f32>>("outer_deadzone")
                .map_err(|e| lua_err(&ctx, e))?
                .unwrap_or(1.0);
            let sensitivity = tbl
                .get::<Option<f32>>("sensitivity")
                .map_err(|e| lua_err(&ctx, e))?
                .unwrap_or(1.0);
            let out_min = tbl
                .get::<Option<i32>>("out_min")
                .map_err(|e| lua_err(&ctx, e))?
                .unwrap_or(DEFAULT_AXIS_MIN);
            let out_max = tbl
                .get::<Option<i32>>("out_max")
                .map_err(|e| lua_err(&ctx, e))?
                .unwrap_or(DEFAULT_AXIS_MAX);
            let curve = parse_curve(&ctx, tbl)?;
            Ok(TranslatorSpec::CombinedAxis {
                out,
                invert,
                invert_neg,
                invert_pos,
                deadzone,
                outer_deadzone,
                sensitivity,
                curve,
                out_min,
                out_max,
            })
        }
        "thumbstick" => {
            let out_x = parse_target(&ctx, tbl, "out_x")?;
            let out_y = parse_target(&ctx, tbl, "out_y")?;
            let invert_x = tbl
                .get::<Option<bool>>("invert_x")
                .map_err(|e| lua_err(&ctx, e))?
                .unwrap_or(false);
            let invert_y = tbl
                .get::<Option<bool>>("invert_y")
                .map_err(|e| lua_err(&ctx, e))?
                .unwrap_or(false);
            let deadzone = tbl
                .get::<Option<f32>>("deadzone")
                .map_err(|e| lua_err(&ctx, e))?
                .unwrap_or(0.0);
            let outer_deadzone = tbl
                .get::<Option<f32>>("outer_deadzone")
                .map_err(|e| lua_err(&ctx, e))?
                .unwrap_or(1.0);
            let sensitivity = tbl
                .get::<Option<f32>>("sensitivity")
                .map_err(|e| lua_err(&ctx, e))?
                .unwrap_or(1.0);
            let out_min = tbl
                .get::<Option<i32>>("out_min")
                .map_err(|e| lua_err(&ctx, e))?
                .unwrap_or(DEFAULT_AXIS_MIN);
            let out_max = tbl
                .get::<Option<i32>>("out_max")
                .map_err(|e| lua_err(&ctx, e))?
                .unwrap_or(DEFAULT_AXIS_MAX);
            let curve = parse_curve(&ctx, tbl)?;
            Ok(TranslatorSpec::Thumbstick {
                out_x,
                out_y,
                invert_x,
                invert_y,
                deadzone,
                outer_deadzone,
                sensitivity,
                curve,
                out_min,
                out_max,
            })
        }
        "layer" => {
            let layer_name: String = tbl.get("name").map_err(|e| lua_err(&ctx, e))?;
            let &layer_id = layer_ids.get(&layer_name).ok_or_else(|| {
                ConfigError::Validation(format!(
                    "profile '{profile_name}': layer/shift references unknown layer '{layer_name}'"
                ))
            })?;
            Ok(TranslatorSpec::LayerSwitch {
                layer_id,
                name: Some(layer_name),
            })
        }
        other => Err(ConfigError::Validation(format!(
            "profile '{profile_name}': unknown translator kind '{other}'"
        ))),
    }
}

fn parse_placeholder_table(
    profile_name: &str,
    tbl: &Table,
    source: PlaceholderSourceIr,
) -> Result<PlaceholderIr, ConfigError> {
    let ctx = format!("profile '{profile_name}'.todo");
    if !tbl.get::<bool>("__cpit_placeholder").unwrap_or(false) {
        return Err(ConfigError::Validation(format!(
            "{ctx}: expected a todo(...) placeholder"
        )));
    }
    let action: String = tbl
        .get::<String>("action")
        .map_err(|e| lua_err(&format!("{ctx}.action"), e))?
        .trim()
        .to_string();
    if action.is_empty() {
        return Err(ConfigError::Validation(format!(
            "{ctx}: placeholder action must not be empty"
        )));
    }
    let out_tbl: Option<Table> = tbl
        .get::<Option<Table>>("out")
        .map_err(|e| lua_err(&format!("{ctx}.out"), e))?
        .or(tbl
            .get::<Option<Table>>("default")
            .map_err(|e| lua_err(&format!("{ctx}.default"), e))?);
    let out = match out_tbl {
        Some(t) => Some(parse_target_table(&ctx, &t)?),
        None => None,
    };
    let note: Option<String> = tbl
        .get::<Option<String>>("note")
        .map_err(|e| lua_err(&format!("{ctx}.note"), e))?;
    Ok(PlaceholderIr {
        action,
        out,
        note,
        source,
    })
}

fn lua_err(context: &str, err: mlua::Error) -> ConfigError {
    ConfigError::Lua {
        context: context.to_string(),
        message: err.to_string(),
    }
}
