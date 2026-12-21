//! Declarative YAML configuration loader for devices and profiles.
//!
//! YAML parsing runs strictly on the cold path (startup and hot-reload) and
//! lowers into the format-agnostic IR in [`crate::config::ir`].

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;

use crate::compiler::MAX_LAYERS;
use crate::config::ir::{
    parse_led_target, AxisCalibrationIr, DeviceConfigIr, DeviceMatchIr, DeviceOverrideIr,
    InputSourceIr, LedBindingIr, LedSourceIr, MappingIr, PlaceholderIr, PlaceholderSourceIr,
    ProfileConfigIr, TranslatorSpec,
};
use crate::config::validate::ConfigError;
use crate::event_codes::{
    joy_btn_index_to_code, parse_abs_name, parse_event_name, parse_gamepad_btn_name,
    parse_key_name, parse_rel_name, parse_vgamepad_abs_name, parse_vjoy_abs_name, EV_ABS, EV_KEY,
    EV_REL,
};
use crate::translators::axis::ThresholdDirection;
use crate::translators::curve::CurveSpec;
use crate::types::{
    OutputTarget, VirtualDeviceKind, VirtualDevicesConfig, DEFAULT_AXIS_MAX, DEFAULT_AXIS_MIN,
};

const NS_PER_MS: u64 = 1_000_000;
const DEFAULT_TICK_MS: u64 = 8;
const DEFAULT_PULSE_MS: u64 = 50;
const DEFAULT_DOUBLE_TAP_WINDOW_MS: u64 = 400;

/// Helper for YAML fields that accept either a single value or a sequence of values.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum OneOrMany<T> {
    One(T),
    Many(Vec<T>),
}

impl<T> OneOrMany<T> {
    fn into_vec(self) -> Vec<T> {
        match self {
            Self::One(v) => vec![v],
            Self::Many(vs) => vs,
        }
    }
}

// ---------------------------------------------------------------------------
// Raw Device YAML Schema
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDeviceMatch {
    vendor: Option<u16>,
    product: Option<u16>,
    name: Option<String>,
    phys: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawAxisCalibration {
    min: Option<i32>,
    max: Option<i32>,
    #[serde(default)]
    invert: bool,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDeviceYaml {
    id: Option<String>,
    #[serde(rename = "match")]
    matcher: Option<RawDeviceMatch>,
    grab: Option<bool>,
    ff_target: Option<bool>,
    #[serde(default)]
    axes: BTreeMap<String, RawAxisCalibration>,
    #[serde(default)]
    aliases: BTreeMap<String, String>,
}

// ---------------------------------------------------------------------------
// Raw Profile YAML Schema
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawVirtualDevices {
    #[serde(default)]
    keyboard: bool,
    #[serde(default)]
    mouse: bool,
    #[serde(default)]
    joystick: bool,
    #[serde(default)]
    gamepad: bool,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDeviceOverride {
    grab: Option<bool>,
    ff_target: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawProfileYaml {
    steam_app_id: Option<OneOrMany<u32>>,
    #[serde(default)]
    virtual_devices: RawVirtualDevices,
    #[serde(default)]
    devices: BTreeMap<String, RawDeviceOverride>,
    #[serde(default)]
    companions: Vec<Vec<String>>,
    #[serde(default)]
    leds: Vec<RawLedBinding>,
    #[serde(default)]
    maps: Vec<RawMapEntry>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawLedBinding {
    target: String,
    value: Option<u32>,
    layer: Option<String>,
    toggle: Option<String>,
    signal: Option<String>,
    on: Option<u32>,
    off: Option<u32>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawMapEntry {
    name: Option<String>,
    note: Option<String>,
    layer: Option<String>,
    from: Option<OneOrMany<String>>,
    neg: Option<String>,
    pos: Option<String>,
    x: Option<String>,
    y: Option<String>,
    to: Option<OneOrMany<RawTo>>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum RawTo {
    Target(String),
    Translator(RawTranslator),
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum TargetOrOut {
    Target(String),
    Table { out: String },
}

impl TargetOrOut {
    fn into_target_str(self) -> String {
        match self {
            Self::Target(s) | Self::Table { out: s } => s,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum MultiTargets {
    List(Vec<String>),
    Outs { outs: Vec<String> },
    Targets { targets: Vec<String> },
}

impl MultiTargets {
    fn into_vec(self) -> Vec<String> {
        match self {
            Self::List(v) | Self::Outs { outs: v } | Self::Targets { targets: v } => v,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum LayerRef {
    Name(String),
    Table { name: String },
}

impl LayerRef {
    fn into_name(self) -> String {
        match self {
            Self::Name(s) | Self::Table { name: s } => s,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCurveFields {
    curve: Option<f32>,
    cubic: Option<f32>,
    points: Option<Vec<[f32; 2]>>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawBtnToAxis {
    out: String,
    pressed: Option<i32>,
    released: Option<i32>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawBtnToRel {
    out: String,
    step: i32,
    repeat_ms: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawAxisToAxis {
    out: String,
    #[serde(default)]
    invert: bool,
    deadzone: Option<f32>,
    outer_deadzone: Option<f32>,
    sensitivity: Option<f32>,
    out_min: Option<i32>,
    out_max: Option<i32>,
    #[serde(flatten)]
    curve: RawCurveFields,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawAxisToBtn {
    out: String,
    threshold: f32,
    #[serde(default)]
    invert: bool,
    direction: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawAxisToRel {
    out: String,
    #[serde(default)]
    invert: bool,
    deadzone: Option<f32>,
    outer_deadzone: Option<f32>,
    sensitivity: Option<f32>,
    tick_ms: Option<u64>,
    #[serde(flatten)]
    curve: RawCurveFields,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPedalToBtn {
    out: String,
    threshold: f32,
    #[serde(default)]
    invert: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawToggle {
    out: String,
    name: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPulse {
    out: String,
    duration_ms: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDoubleTap {
    out: String,
    window_ms: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCombinedAxis {
    out: String,
    #[serde(default)]
    invert: bool,
    #[serde(default)]
    invert_neg: bool,
    #[serde(default)]
    invert_pos: bool,
    deadzone: Option<f32>,
    outer_deadzone: Option<f32>,
    sensitivity: Option<f32>,
    out_min: Option<i32>,
    out_max: Option<i32>,
    #[serde(flatten)]
    curve: RawCurveFields,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawThumbstick {
    out_x: String,
    out_y: String,
    #[serde(default)]
    invert_x: bool,
    #[serde(default)]
    invert_y: bool,
    deadzone: Option<f32>,
    outer_deadzone: Option<f32>,
    sensitivity: Option<f32>,
    out_min: Option<i32>,
    out_max: Option<i32>,
    #[serde(flatten)]
    curve: RawCurveFields,
}

/// Externally-tagged YAML translator object (e.g. `axis_to_axis: { out: ... }` or `shift: sniper`).
#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum RawTranslator {
    BtnToBtn(TargetOrOut),
    BtnToAxis(RawBtnToAxis),
    BtnToRel(RawBtnToRel),
    AxisToAxis(RawAxisToAxis),
    AxisToBtn(RawAxisToBtn),
    AxisToSignal(RawAxisToBtn),
    AxisToRel(RawAxisToRel),
    PedalToBtn(RawPedalToBtn),
    Toggle(RawToggle),
    Pulse(RawPulse),
    DoubleTap(RawDoubleTap),
    Multi(MultiTargets),
    Signal(LayerRef),
    Chord(TargetOrOut),
    CombinedAxis(RawCombinedAxis),
    Thumbstick(RawThumbstick),
    Shift(LayerRef),
    Layer(LayerRef),
}

// ---------------------------------------------------------------------------
// Public Entrypoints
// ---------------------------------------------------------------------------

/// Parses a device YAML file (`~/.config/cpit/devices/<name>.yaml`) into [`DeviceConfigIr`].
pub fn load_device_from_str(default_id: &str, src: &str) -> Result<DeviceConfigIr, ConfigError> {
    let raw: RawDeviceYaml = serde_yaml_ng::from_str(src).map_err(|e| ConfigError::Yaml {
        context: format!("device '{default_id}'"),
        message: e.to_string(),
    })?;

    let id = raw.id.unwrap_or_else(|| default_id.to_string());
    let mut cfg = DeviceConfigIr::new(id.clone());

    if let Some(grab) = raw.grab {
        cfg.grab = grab;
    }
    if let Some(ff) = raw.ff_target {
        cfg.ff_target = ff;
    }
    if let Some(m) = raw.matcher {
        cfg.matcher = DeviceMatchIr {
            vendor: m.vendor,
            product: m.product,
            name: m.name,
            phys: m.phys,
        };
    }

    for (axis_name, axis_cal) in raw.axes {
        let code = parse_abs_name(&axis_name).ok_or_else(|| {
            ConfigError::Validation(format!(
                "device '{id}': unknown ABS axis '{axis_name}' in axes table"
            ))
        })?;
        cfg.axes.insert(
            code,
            AxisCalibrationIr {
                min: axis_cal.min,
                max: axis_cal.max,
                invert: axis_cal.invert,
            },
        );
    }

    for (alias_name, target_event) in raw.aliases {
        let parsed = parse_event_name(&target_event).ok_or_else(|| {
            ConfigError::Validation(format!(
                "device '{id}': alias '{alias_name}' points to unknown event '{target_event}'"
            ))
        })?;
        cfg.aliases.insert(alias_name, parsed);
    }

    Ok(cfg)
}

/// Parses a profile YAML file (`~/.config/cpit/profiles/<name>.yaml`) into [`ProfileConfigIr`].
pub fn load_profile_from_str(
    name: &str,
    src: &str,
    devices: &BTreeMap<String, DeviceConfigIr>,
) -> Result<ProfileConfigIr, ConfigError> {
    let raw: RawProfileYaml = serde_yaml_ng::from_str(src).map_err(|e| ConfigError::Yaml {
        context: format!("profile '{name}'"),
        message: e.to_string(),
    })?;

    let mut profile = ProfileConfigIr::new(name);

    if let Some(app_ids) = raw.steam_app_id {
        profile.steam_app_ids = app_ids.into_vec();
    }

    profile.virtual_devices = VirtualDevicesConfig {
        keyboard: raw.virtual_devices.keyboard,
        mouse: raw.virtual_devices.mouse,
        joystick: raw.virtual_devices.joystick,
        gamepad: raw.virtual_devices.gamepad,
    };

    for (dev_id, ov) in raw.devices {
        profile.device_overrides.insert(
            dev_id,
            DeviceOverrideIr {
                grab: ov.grab,
                ff_target: ov.ff_target,
            },
        );
    }

    for (idx, argv) in raw.companions.into_iter().enumerate() {
        if argv.is_empty() || argv[0].trim().is_empty() {
            return Err(ConfigError::Validation(format!(
                "profile '{name}': companions[{idx}] must be a non-empty command array"
            )));
        }
        profile.companions.push(argv);
    }

    // Discover named layers first so `shift` / `layer` translators can resolve layer IDs.
    let mut layer_names_set: BTreeSet<String> = BTreeSet::new();
    for entry in &raw.maps {
        if let Some(ref lname) = entry.layer {
            let trimmed = lname.trim();
            if trimmed.is_empty() {
                return Err(ConfigError::Validation(format!(
                    "profile '{name}': layer name must not be empty"
                )));
            }
            layer_names_set.insert(trimmed.to_string());
        }
    }

    if layer_names_set.len() >= MAX_LAYERS {
        return Err(ConfigError::Validation(format!(
            "profile '{name}': defines {} layers, maximum is {}",
            layer_names_set.len(),
            MAX_LAYERS - 1
        )));
    }
    let mut layer_ids: BTreeMap<String, u8> = BTreeMap::new();
    for (i, lname) in layer_names_set.into_iter().enumerate() {
        layer_ids.insert(lname, (i + 1) as u8);
    }

    // Lower each entry in `maps:`.
    for (idx, entry) in raw.maps.into_iter().enumerate() {
        lower_map_entry(
            name,
            idx,
            entry,
            devices,
            &layer_ids,
            &mut profile.mappings,
            &mut profile.placeholders,
        )?;
    }

    // Lower each entry in `leds:`.
    let mut seen_led_targets: BTreeSet<(String, String)> = BTreeSet::new();
    for (idx, led) in raw.leds.into_iter().enumerate() {
        let binding = lower_led_binding(name, idx, led, devices)?;
        let key = (binding.device_id.clone(), binding.led_name.clone());
        if !seen_led_targets.insert(key) {
            return Err(ConfigError::Validation(format!(
                "profile '{name}': duplicate LED binding for '{}.{}'",
                binding.device_id, binding.led_name
            )));
        }
        profile.leds.push(binding);
    }

    Ok(profile)
}

fn lower_led_binding(
    profile_name: &str,
    idx: usize,
    raw: RawLedBinding,
    devices: &BTreeMap<String, DeviceConfigIr>,
) -> Result<LedBindingIr, ConfigError> {
    let (dev_id, led_name) = parse_led_target(&raw.target).map_err(|msg| {
        ConfigError::Validation(format!("profile '{profile_name}' leds[{idx}]: {msg}"))
    })?;
    if !devices.contains_key(dev_id) {
        return Err(ConfigError::Validation(format!(
            "profile '{profile_name}' leds[{idx}]: unknown device '{dev_id}'"
        )));
    }

    let source_count = usize::from(raw.value.is_some())
        + usize::from(raw.layer.is_some())
        + usize::from(raw.toggle.is_some())
        + usize::from(raw.signal.is_some());
    if source_count != 1 {
        return Err(ConfigError::Validation(format!(
            "profile '{profile_name}' leds[{idx}] ('{}'): specify exactly one of 'value', 'layer', 'toggle', or 'signal'",
            raw.target
        )));
    }

    let source = if let Some(val) = raw.value {
        if raw.on.is_some() || raw.off.is_some() {
            return Err(ConfigError::Validation(format!(
                "profile '{profile_name}' leds[{idx}] ('{}'): 'on'/'off' cannot be combined with static 'value'",
                raw.target
            )));
        }
        LedSourceIr::Static(val)
    } else if let Some(layer) = raw.layer {
        let trimmed = layer.trim();
        if trimmed.is_empty() {
            return Err(ConfigError::Validation(format!(
                "profile '{profile_name}' leds[{idx}] ('{}'): layer name must not be empty",
                raw.target
            )));
        }
        LedSourceIr::Layer(trimmed.to_string())
    } else if let Some(toggle) = raw.toggle {
        let trimmed = toggle.trim();
        if trimmed.is_empty() {
            return Err(ConfigError::Validation(format!(
                "profile '{profile_name}' leds[{idx}] ('{}'): toggle name must not be empty",
                raw.target
            )));
        }
        LedSourceIr::Toggle(trimmed.to_string())
    } else if let Some(signal) = raw.signal {
        let trimmed = signal.trim();
        if trimmed.is_empty() {
            return Err(ConfigError::Validation(format!(
                "profile '{profile_name}' leds[{idx}] ('{}'): signal name must not be empty",
                raw.target
            )));
        }
        LedSourceIr::Signal(trimmed.to_string())
    } else {
        unreachable!("source_count == 1");
    };

    Ok(LedBindingIr {
        device_id: dev_id.to_string(),
        led_name: led_name.to_string(),
        source,
        on_value: raw.on,
        off_value: raw.off,
    })
}

// ---------------------------------------------------------------------------
// Lowering & Validation Helpers
// ---------------------------------------------------------------------------

fn lower_map_entry(
    profile_name: &str,
    idx: usize,
    entry: RawMapEntry,
    devices: &BTreeMap<String, DeviceConfigIr>,
    layer_ids: &BTreeMap<String, u8>,
    out_mappings: &mut Vec<MappingIr>,
    out_placeholders: &mut Vec<PlaceholderIr>,
) -> Result<(), ConfigError> {
    let label = entry
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let ctx = match &label {
        Some(n) => format!("profile '{profile_name}'.maps['{n}']"),
        None => format!("profile '{profile_name}'.maps[{idx}]"),
    };

    // Validate partial pairs (`neg` without `pos`, `x` without `y`).
    if entry.neg.is_some() != entry.pos.is_some() {
        return Err(ConfigError::Validation(format!(
            "{ctx}: 'neg' and 'pos' must both be specified together"
        )));
    }
    if entry.x.is_some() != entry.y.is_some() {
        return Err(ConfigError::Validation(format!(
            "{ctx}: 'x' and 'y' must both be specified together"
        )));
    }

    let source_modes = usize::from(entry.from.is_some())
        + usize::from(entry.neg.is_some())
        + usize::from(entry.x.is_some());
    if source_modes > 1 {
        return Err(ConfigError::Validation(format!(
            "{ctx}: specify only one of 'from', 'neg'+'pos', or 'x'+'y'"
        )));
    }

    let layer_name = entry.layer.as_deref().map(str::trim).map(str::to_string);
    let layer_id = match layer_name.as_deref() {
        None => 0u8,
        Some(lname) => *layer_ids.get(lname).ok_or_else(|| {
            ConfigError::Validation(format!("{ctx}: references unknown layer '{lname}'"))
        })?,
    };

    // No physical input -> unbound TODO inventory placeholder.
    if source_modes == 0 {
        let mut out: Option<OutputTarget> = None;
        let mut target_label: Option<String> = None;
        if let Some(to_val) = entry.to {
            let items = to_val.into_vec();
            if let Some(RawTo::Target(s)) = items.first() {
                if !s.starts_with("signal:") {
                    out = Some(parse_target_str(&ctx, s)?);
                }
                target_label = Some(s.clone());
            }
        }
        let action = label
            .or(target_label)
            .or_else(|| entry.note.clone())
            .unwrap_or_else(|| "(unnamed)".to_string());
        out_placeholders.push(PlaceholderIr {
            action,
            out,
            note: entry.note,
            source: PlaceholderSourceIr::Inventory,
        });
        return Ok(());
    }

    // Resolve physical inputs (and retain original human-readable input labels for inline TODOs).
    let resolved_inputs: Vec<(InputSourceIr, String)> =
        if let (Some(neg), Some(pos)) = (entry.neg, entry.pos) {
            vec![
                resolve_qualified_input(profile_name, devices, &neg)?,
                resolve_qualified_input(profile_name, devices, &pos)?,
            ]
        } else if let (Some(x), Some(y)) = (entry.x, entry.y) {
            vec![
                resolve_qualified_input(profile_name, devices, &x)?,
                resolve_qualified_input(profile_name, devices, &y)?,
            ]
        } else {
            let specs = entry.from.expect("source_modes == 1").into_vec();
            if specs.is_empty() {
                return Err(ConfigError::Validation(format!(
                    "{ctx}: 'from' list must not be empty"
                )));
            }
            let mut list = Vec::with_capacity(specs.len());
            for spec in specs {
                list.push(resolve_qualified_input(profile_name, devices, &spec)?);
            }
            list
        };

    // Missing `to` (with physical input provided) -> inline TODO placeholder (zero hot-path cost).
    let Some(to_val) = entry.to else {
        for (input, input_label) in resolved_inputs {
            let action = label
                .clone()
                .or_else(|| entry.note.clone())
                .unwrap_or_else(|| format!("{}.{input_label}", input.device_id));
            out_placeholders.push(PlaceholderIr {
                action,
                out: None,
                note: entry.note.clone(),
                source: PlaceholderSourceIr::Inline {
                    layer_id,
                    layer_name: layer_name.clone(),
                    input,
                    input_label,
                },
            });
        }
        return Ok(());
    };

    let to_items = to_val.into_vec();
    if to_items.is_empty() {
        return Err(ConfigError::Validation(format!(
            "{ctx}: 'to' list must not be empty"
        )));
    }

    let inputs: Vec<InputSourceIr> = resolved_inputs.into_iter().map(|(src, _)| src).collect();

    for item in to_items {
        let (mut spec, is_group) = match item {
            RawTo::Target(target_str) => {
                if let Some(sig_name) = target_str.strip_prefix("signal:") {
                    let sig_name = sig_name.trim();
                    if sig_name.is_empty() {
                        return Err(ConfigError::Validation(format!(
                            "{ctx}: signal target name must not be empty"
                        )));
                    }
                    (
                        TranslatorSpec::Signal {
                            name: sig_name.to_string(),
                        },
                        false,
                    )
                } else {
                    let out = parse_target_str(&ctx, &target_str)?;
                    (TranslatorSpec::BtnToBtn { out }, false)
                }
            }
            RawTo::Translator(tr) => parse_translator(profile_name, &ctx, tr, layer_ids)?,
        };
        if let TranslatorSpec::Toggle {
            name: ref mut toggle_name,
            ..
        } = spec
        {
            if toggle_name.is_none() {
                *toggle_name = label.clone();
            }
        }

        if is_group {
            out_mappings.push(MappingIr {
                layer_id,
                inputs: inputs.clone(),
                spec,
            });
        } else {
            for input in &inputs {
                out_mappings.push(MappingIr {
                    layer_id,
                    inputs: vec![input.clone()],
                    spec: spec.clone(),
                });
            }
        }
    }

    Ok(())
}

fn resolve_qualified_input(
    profile_name: &str,
    devices: &BTreeMap<String, DeviceConfigIr>,
    spec: &str,
) -> Result<(InputSourceIr, String), ConfigError> {
    let (device_id, event_name) = spec.split_once('.').ok_or_else(|| {
        ConfigError::Validation(format!(
            "profile '{profile_name}': expected '<device>.<input>', got '{spec}'"
        ))
    })?;
    let dev_cfg = devices.get(device_id).ok_or_else(|| {
        ConfigError::Validation(format!(
            "profile '{profile_name}': references unknown device '{device_id}'"
        ))
    })?;
    let (ev_type, code) = resolve_device_event(profile_name, dev_cfg, event_name)?;
    Ok((
        InputSourceIr::new(device_id.to_string(), ev_type, code),
        event_name.to_string(),
    ))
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

/// Parses a prefixed output target string (`key:KEY_SPACE`, `joy_btn:1`, `joy_axis:ABS_X`, etc.).
pub fn parse_target_str(ctx: &str, s: &str) -> Result<OutputTarget, ConfigError> {
    let (kind, val) = s.split_once(':').ok_or_else(|| {
        ConfigError::Validation(format!(
            "{ctx}: invalid output target '{s}' (expected '<kind>:<value>', e.g. 'key:KEY_SPACE', 'joy_btn:1', 'joy_axis:ABS_X')"
        ))
    })?;

    match kind {
        "key" => {
            let code = parse_key_name(val).ok_or_else(|| {
                ConfigError::Validation(format!("{ctx}: unknown keyboard key name '{val}'"))
            })?;
            Ok(OutputTarget::new(VirtualDeviceKind::VKeyboard, EV_KEY, code))
        }
        "mouse_btn" => {
            let code = parse_key_name(val).ok_or_else(|| {
                ConfigError::Validation(format!("{ctx}: unknown mouse button name '{val}'"))
            })?;
            Ok(OutputTarget::new(VirtualDeviceKind::VMouse, EV_KEY, code))
        }
        "mouse_rel" => {
            let code = parse_rel_name(val).ok_or_else(|| {
                ConfigError::Validation(format!("{ctx}: unknown mouse relative axis '{val}'"))
            })?;
            Ok(OutputTarget::new(VirtualDeviceKind::VMouse, EV_REL, code))
        }
        "joy_btn" => {
            let code = if let Ok(n) = val.parse::<u32>() {
                joy_btn_index_to_code(n).ok_or_else(|| {
                    ConfigError::Validation(format!(
                        "{ctx}: joy_btn index must be in 1..=56, got {n}"
                    ))
                })?
            } else {
                parse_key_name(val).ok_or_else(|| {
                    ConfigError::Validation(format!("{ctx}: unknown joystick button name '{val}'"))
                })?
            };
            Ok(OutputTarget::new(VirtualDeviceKind::VJoystick, EV_KEY, code))
        }
        "joy_axis" => {
            let code = parse_vjoy_abs_name(val).ok_or_else(|| {
                ConfigError::Validation(format!(
                    "{ctx}: unsupported joystick axis '{val}' (Windows DirectInput supports ABS_X, ABS_Y, ABS_Z, ABS_RX, ABS_RY, ABS_RZ, ABS_THROTTLE, ABS_RUDDER, ABS_HAT0X/Y, ABS_HAT1X/Y)"
                ))
            })?;
            Ok(OutputTarget::new(VirtualDeviceKind::VJoystick, EV_ABS, code))
        }
        "gamepad_btn" => {
            let code = parse_gamepad_btn_name(val).ok_or_else(|| {
                ConfigError::Validation(format!("{ctx}: unknown gamepad button name '{val}'"))
            })?;
            Ok(OutputTarget::new(VirtualDeviceKind::VGamepad, EV_KEY, code))
        }
        "gamepad_axis" => {
            let code = parse_vgamepad_abs_name(val).ok_or_else(|| {
                ConfigError::Validation(format!(
                    "{ctx}: unsupported gamepad axis '{val}' (Windows XInput supports ABS_X, ABS_Y, ABS_Z, ABS_RX, ABS_RY, ABS_RZ, ABS_HAT0X, ABS_HAT0Y)"
                ))
            })?;
            Ok(OutputTarget::new(VirtualDeviceKind::VGamepad, EV_ABS, code))
        }
        other => Err(ConfigError::Validation(format!(
            "{ctx}: unknown output target kind '{other}' in '{s}' (expected key, mouse_btn, mouse_rel, joy_btn, joy_axis, gamepad_btn, or gamepad_axis)"
        ))),
    }
}

fn parse_curve(ctx: &str, raw: RawCurveFields) -> Result<CurveSpec, ConfigError> {
    let specified = usize::from(raw.curve.is_some())
        + usize::from(raw.cubic.is_some())
        + usize::from(raw.points.is_some());
    if specified > 1 {
        return Err(ConfigError::Validation(format!(
            "{ctx}: specify at most one of 'curve', 'cubic', or 'points'"
        )));
    }
    if let Some(gamma) = raw.curve {
        return Ok(CurveSpec::Exponent(gamma));
    }
    if let Some(a) = raw.cubic {
        return Ok(CurveSpec::Cubic(a));
    }
    if let Some(raw_pts) = raw.points {
        let mut pts = Vec::with_capacity(raw_pts.len());
        let mut has_negative_x = false;
        for [x, y] in raw_pts {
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

fn parse_translator(
    profile_name: &str,
    ctx: &str,
    tr: RawTranslator,
    layer_ids: &BTreeMap<String, u8>,
) -> Result<(TranslatorSpec, bool), ConfigError> {
    match tr {
        RawTranslator::BtnToBtn(t) => {
            let out = parse_target_str(ctx, &t.into_target_str())?;
            Ok((TranslatorSpec::BtnToBtn { out }, false))
        }
        RawTranslator::BtnToAxis(r) => {
            let out = parse_target_str(ctx, &r.out)?;
            Ok((
                TranslatorSpec::BtnToAxis {
                    out,
                    pressed_value: r.pressed.unwrap_or(DEFAULT_AXIS_MAX),
                    released_value: r.released.unwrap_or(0),
                },
                false,
            ))
        }
        RawTranslator::BtnToRel(r) => {
            let out = parse_target_str(ctx, &r.out)?;
            Ok((
                TranslatorSpec::BtnToRel {
                    out,
                    step: r.step,
                    repeat_interval_ns: r.repeat_ms.map(|ms| ms.saturating_mul(NS_PER_MS)),
                },
                false,
            ))
        }
        RawTranslator::AxisToAxis(r) => {
            let out = parse_target_str(ctx, &r.out)?;
            let curve = parse_curve(ctx, r.curve)?;
            Ok((
                TranslatorSpec::AxisToAxis {
                    out,
                    invert: r.invert,
                    deadzone: r.deadzone.unwrap_or(0.0),
                    outer_deadzone: r.outer_deadzone.unwrap_or(1.0),
                    sensitivity: r.sensitivity.unwrap_or(1.0),
                    curve,
                    out_min: r.out_min.unwrap_or(DEFAULT_AXIS_MIN),
                    out_max: r.out_max.unwrap_or(DEFAULT_AXIS_MAX),
                },
                false,
            ))
        }
        RawTranslator::AxisToBtn(r) => {
            let out = parse_target_str(ctx, &r.out)?;
            let direction = match r.direction.as_deref() {
                None | Some("positive") => ThresholdDirection::Positive,
                Some("negative") => ThresholdDirection::Negative,
                Some("both") => ThresholdDirection::Both,
                Some(other) => {
                    return Err(ConfigError::Validation(format!(
                        "{ctx}: direction must be 'positive', 'negative', or 'both', got '{other}'"
                    )));
                }
            };
            Ok((
                TranslatorSpec::AxisToBtn {
                    out,
                    threshold: r.threshold,
                    invert: r.invert,
                    direction,
                },
                false,
            ))
        }
        RawTranslator::AxisToSignal(r) => {
            let name = r
                .out
                .strip_prefix("signal:")
                .unwrap_or(&r.out)
                .trim()
                .to_string();
            if name.is_empty() {
                return Err(ConfigError::Validation(format!(
                    "{ctx}: axis_to_signal out signal name must not be empty"
                )));
            }
            let direction = match r.direction.as_deref() {
                None | Some("positive") => ThresholdDirection::Positive,
                Some("negative") => ThresholdDirection::Negative,
                Some("both") => ThresholdDirection::Both,
                Some(other) => {
                    return Err(ConfigError::Validation(format!(
                        "{ctx}: direction must be 'positive', 'negative', or 'both', got '{other}'"
                    )));
                }
            };
            Ok((
                TranslatorSpec::AxisToSignal {
                    name,
                    threshold: r.threshold,
                    invert: r.invert,
                    direction,
                },
                false,
            ))
        }
        RawTranslator::AxisToRel(r) => {
            let out = parse_target_str(ctx, &r.out)?;
            let curve = parse_curve(ctx, r.curve)?;
            Ok((
                TranslatorSpec::AxisToRel {
                    out,
                    invert: r.invert,
                    deadzone: r.deadzone.unwrap_or(0.05),
                    outer_deadzone: r.outer_deadzone.unwrap_or(1.0),
                    sensitivity: r.sensitivity.unwrap_or(10.0),
                    curve,
                    tick_interval_ns: r
                        .tick_ms
                        .unwrap_or(DEFAULT_TICK_MS)
                        .saturating_mul(NS_PER_MS),
                },
                false,
            ))
        }
        RawTranslator::PedalToBtn(r) => {
            let out = parse_target_str(ctx, &r.out)?;
            Ok((
                TranslatorSpec::PedalToBtn {
                    out,
                    threshold: r.threshold,
                    invert: r.invert,
                },
                false,
            ))
        }
        RawTranslator::Toggle(r) => {
            let out = parse_target_str(ctx, &r.out)?;
            Ok((TranslatorSpec::Toggle { out, name: r.name }, false))
        }
        RawTranslator::Pulse(r) => {
            let out = parse_target_str(ctx, &r.out)?;
            Ok((
                TranslatorSpec::Pulse {
                    out,
                    duration_ns: r
                        .duration_ms
                        .unwrap_or(DEFAULT_PULSE_MS)
                        .saturating_mul(NS_PER_MS),
                },
                false,
            ))
        }
        RawTranslator::DoubleTap(r) => {
            let out = parse_target_str(ctx, &r.out)?;
            let window_ms = r.window_ms.unwrap_or(DEFAULT_DOUBLE_TAP_WINDOW_MS);
            if window_ms == 0 {
                return Err(ConfigError::Validation(format!(
                    "{ctx}: double_tap window_ms must be greater than 0"
                )));
            }
            Ok((
                TranslatorSpec::DoubleTap {
                    out,
                    window_ns: window_ms.saturating_mul(NS_PER_MS),
                },
                false,
            ))
        }
        RawTranslator::Multi(m) => {
            let raw_targets = m.into_vec();
            let mut targets = Vec::with_capacity(raw_targets.len());
            for t in raw_targets {
                targets.push(parse_target_str(ctx, &t)?);
            }
            if targets.is_empty() {
                return Err(ConfigError::Validation(format!(
                    "{ctx}: multi requires at least one output target"
                )));
            }
            Ok((TranslatorSpec::Multi { targets }, false))
        }
        RawTranslator::Signal(sig) => {
            let sig_name = sig.into_name();
            if sig_name.trim().is_empty() {
                return Err(ConfigError::Validation(format!(
                    "{ctx}: signal name must not be empty"
                )));
            }
            Ok((
                TranslatorSpec::Signal {
                    name: sig_name.trim().to_string(),
                },
                false,
            ))
        }
        RawTranslator::Chord(t) => {
            let out = parse_target_str(ctx, &t.into_target_str())?;
            Ok((TranslatorSpec::Chord { out }, true))
        }
        RawTranslator::CombinedAxis(r) => {
            let out = parse_target_str(ctx, &r.out)?;
            let curve = parse_curve(ctx, r.curve)?;
            Ok((
                TranslatorSpec::CombinedAxis {
                    out,
                    invert: r.invert,
                    invert_neg: r.invert_neg,
                    invert_pos: r.invert_pos,
                    deadzone: r.deadzone.unwrap_or(0.0),
                    outer_deadzone: r.outer_deadzone.unwrap_or(1.0),
                    sensitivity: r.sensitivity.unwrap_or(1.0),
                    curve,
                    out_min: r.out_min.unwrap_or(DEFAULT_AXIS_MIN),
                    out_max: r.out_max.unwrap_or(DEFAULT_AXIS_MAX),
                },
                true,
            ))
        }
        RawTranslator::Thumbstick(r) => {
            let out_x = parse_target_str(ctx, &r.out_x)?;
            let out_y = parse_target_str(ctx, &r.out_y)?;
            let curve = parse_curve(ctx, r.curve)?;
            Ok((
                TranslatorSpec::Thumbstick {
                    out_x,
                    out_y,
                    invert_x: r.invert_x,
                    invert_y: r.invert_y,
                    deadzone: r.deadzone.unwrap_or(0.0),
                    outer_deadzone: r.outer_deadzone.unwrap_or(1.0),
                    sensitivity: r.sensitivity.unwrap_or(1.0),
                    curve,
                    out_min: r.out_min.unwrap_or(DEFAULT_AXIS_MIN),
                    out_max: r.out_max.unwrap_or(DEFAULT_AXIS_MAX),
                },
                true,
            ))
        }
        RawTranslator::Shift(l) | RawTranslator::Layer(l) => {
            let layer_name = l.into_name();
            let &layer_id = layer_ids.get(&layer_name).ok_or_else(|| {
                ConfigError::Validation(format!(
                    "profile '{profile_name}': layer/shift references unknown layer '{layer_name}'"
                ))
            })?;
            Ok((
                TranslatorSpec::LayerSwitch {
                    layer_id,
                    name: Some(layer_name),
                },
                false,
            ))
        }
    }
}
