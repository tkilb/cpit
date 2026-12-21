//! Typed Intermediate Representation (IR) for devices, profiles, and translators.
//!
//! The YAML loader populates these structs from `.yaml`/`.yml` files and
//! passes them through strict validation before `compiler::compile()` turns
//! them into a flat, zero-allocation `CompiledProfile`.

use std::collections::BTreeMap;

use crate::translators::axis::ThresholdDirection;
use crate::translators::curve::CurveSpec;
use crate::types::{OutputTarget, VirtualDevicesConfig};

/// Physical device matching criteria (used by `udev` in Phase 3).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeviceMatchIr {
    pub vendor: Option<u16>,
    pub product: Option<u16>,
    pub name: Option<String>,
    pub phys: Option<String>,
}

/// Device-level per-axis calibration and inversion settings.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AxisCalibrationIr {
    /// Optional explicit minimum raw value (overrides kernel `absinfo.minimum`).
    pub min: Option<i32>,
    /// Optional explicit maximum raw value (overrides kernel `absinfo.maximum`).
    pub max: Option<i32>,
    /// Device-level inversion (e.g. hardware-inverted pedals).
    pub invert: bool,
}

/// Device configuration IR (`~/.config/cpit/devices/<name>.yaml`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceConfigIr {
    pub id: String,
    pub matcher: DeviceMatchIr,
    pub grab: bool,
    /// Reserved for v2 Force Feedback forwarding (`O_RDWR` open mode).
    pub ff_target: bool,
    /// Per-`ABS_*` axis calibration/inversion overrides.
    pub axes: BTreeMap<u16, AxisCalibrationIr>,
    /// Named event aliases -> `(ev_type, ev_code)`.
    pub aliases: BTreeMap<String, (u16, u16)>,
}

impl DeviceConfigIr {
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            matcher: DeviceMatchIr::default(),
            grab: true,
            ff_target: false,
            axes: BTreeMap::new(),
            aliases: BTreeMap::new(),
        }
    }
}

/// Per-profile device overrides (`grab`, `ff_target`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeviceOverrideIr {
    pub grab: Option<bool>,
    pub ff_target: Option<bool>,
}

/// Identifies a single physical input event source.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct InputSourceIr {
    pub device_id: String,
    pub ev_type: u16,
    pub code: u16,
}

impl InputSourceIr {
    pub fn new(device_id: impl Into<String>, ev_type: u16, code: u16) -> Self {
        Self {
            device_id: device_id.into(),
            ev_type,
            code,
        }
    }
}

/// Cold-path specification of any v1 translator.
#[derive(Clone, Debug, PartialEq)]
pub enum TranslatorSpec {
    BtnToBtn {
        out: OutputTarget,
    },
    BtnToAxis {
        out: OutputTarget,
        pressed_value: i32,
        released_value: i32,
    },
    BtnToRel {
        out: OutputTarget,
        step: i32,
        repeat_interval_ns: Option<u64>,
    },
    AxisToAxis {
        out: OutputTarget,
        invert: bool,
        deadzone: f32,
        outer_deadzone: f32,
        sensitivity: f32,
        curve: CurveSpec,
        out_min: i32,
        out_max: i32,
    },
    AxisToBtn {
        out: OutputTarget,
        threshold: f32,
        invert: bool,
        direction: ThresholdDirection,
    },
    AxisToSignal {
        name: String,
        threshold: f32,
        invert: bool,
        direction: ThresholdDirection,
    },
    AxisToRel {
        out: OutputTarget,
        invert: bool,
        deadzone: f32,
        outer_deadzone: f32,
        sensitivity: f32,
        curve: CurveSpec,
        tick_interval_ns: u64,
    },
    PedalToBtn {
        out: OutputTarget,
        threshold: f32,
        invert: bool,
    },
    Toggle {
        out: OutputTarget,
        name: Option<String>,
    },
    Pulse {
        out: OutputTarget,
        duration_ns: u64,
    },
    DoubleTap {
        out: OutputTarget,
        window_ns: u64,
    },
    Multi {
        targets: Vec<OutputTarget>,
    },
    Signal {
        name: String,
    },
    Chord {
        out: OutputTarget,
    },
    CombinedAxis {
        out: OutputTarget,
        invert: bool,
        invert_neg: bool,
        invert_pos: bool,
        deadzone: f32,
        outer_deadzone: f32,
        sensitivity: f32,
        curve: CurveSpec,
        out_min: i32,
        out_max: i32,
    },
    Thumbstick {
        out_x: OutputTarget,
        out_y: OutputTarget,
        invert_x: bool,
        invert_y: bool,
        deadzone: f32,
        outer_deadzone: f32,
        sensitivity: f32,
        curve: CurveSpec,
        out_min: i32,
        out_max: i32,
    },
    LayerSwitch {
        layer_id: u8,
        name: Option<String>,
    },
}

/// A single mapping binding one or more physical inputs on a layer to a translator.
#[derive(Clone, Debug, PartialEq)]
pub struct MappingIr {
    /// `0` = base layer, `1..16` = shift/modifier layers.
    pub layer_id: u8,
    /// Physical inputs (1 for standard translators, 2 for `Thumbstick`, 2..8 for `Chord`).
    pub inputs: Vec<InputSourceIr>,
    pub spec: TranslatorSpec,
}

/// Where an incomplete mapping placeholder was declared inside a profile.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlaceholderSourceIr {
    /// Declared inline on a specific physical device input (base or named layer).
    Inline {
        layer_id: u8,
        layer_name: Option<String>,
        input: InputSourceIr,
        input_label: String,
    },
    /// Declared in the profile's top-level `unmapped = { ... }` action inventory.
    Inventory,
}

/// An unmapped action placeholder kept as cold-path metadata.
///
/// Placeholders have zero hot-path overhead and are surfaced on profile
/// load/reload, `cpit status`, and `cpit todo [profile]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaceholderIr {
    pub action: String,
    pub out: Option<OutputTarget>,
    pub note: Option<String>,
    pub source: PlaceholderSourceIr,
}

impl PlaceholderIr {
    /// Formats a human-readable location label for CLI/status output.
    pub fn location_label(&self) -> String {
        match &self.source {
            PlaceholderSourceIr::Inventory => "unmapped".to_string(),
            PlaceholderSourceIr::Inline {
                layer_name,
                input,
                input_label,
                ..
            } => match layer_name {
                Some(layer) => format!("layers.{layer}.{}.{input_label}", input.device_id),
                None => format!("{}.{input_label}", input.device_id),
            },
        }
    }
}

/// Source driving a declarative `sysfs` LED binding in a profile.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LedSourceIr {
    /// Constant brightness while the profile is active.
    Static(u32),
    /// Active when the named modifier layer is active.
    Layer(String),
    /// Active when the named latching toggle is active.
    Toggle(String),
    /// Active while the named edge-triggered signal is active.
    Signal(String),
}

/// Declarative `sysfs` LED binding (`leds:` section in a profile YAML).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LedBindingIr {
    /// Configured physical device ID (from `devices/<id>.yaml`).
    pub device_id: String,
    /// `sysfs` LED suffix after `::` (e.g. `"a-a"`, `"a-g"`, `"backlight"`).
    pub led_name: String,
    /// State source driving this LED.
    pub source: LedSourceIr,
    /// Brightness when active (`None` defaults to device `max_brightness`).
    pub on_value: Option<u32>,
    /// Brightness when inactive (`None` defaults to `0`).
    pub off_value: Option<u32>,
}

/// Parses a `<device_id>.<led_name>` LED target string, rejecting empty segments
/// or path traversal characters.
pub fn parse_led_target(target: &str) -> Result<(&str, &str), String> {
    let Some((dev_id, led_name)) = target.split_once('.') else {
        return Err(format!(
            "invalid LED target '{target}': expected '<device_id>.<led_name>'"
        ));
    };
    let dev_id = dev_id.trim();
    let led_name = led_name.trim();
    if dev_id.is_empty() || led_name.is_empty() {
        return Err(format!(
            "invalid LED target '{target}': device_id and led_name must be non-empty"
        ));
    }
    if led_name.contains('/') || led_name.contains('\\') || led_name.contains("..") {
        return Err(format!(
            "invalid LED name '{led_name}' in target '{target}': must not contain path separators"
        ));
    }
    Ok((dev_id, led_name))
}

/// Profile configuration IR (`~/.config/cpit/profiles/<name>.yaml`).
#[derive(Clone, Debug, PartialEq)]
pub struct ProfileConfigIr {
    pub name: String,
    pub steam_app_ids: Vec<u32>,
    pub virtual_devices: VirtualDevicesConfig,
    pub device_overrides: BTreeMap<String, DeviceOverrideIr>,
    /// Optional companion commands spawned by `cpit launch` while this profile is active.
    pub companions: Vec<Vec<String>>,
    /// Declarative off-hot-path `sysfs` LED bindings for this profile.
    pub leds: Vec<LedBindingIr>,
    pub mappings: Vec<MappingIr>,
    pub placeholders: Vec<PlaceholderIr>,
}

impl ProfileConfigIr {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            steam_app_ids: Vec::new(),
            virtual_devices: VirtualDevicesConfig::default(),
            device_overrides: BTreeMap::new(),
            companions: Vec::new(),
            leds: Vec::new(),
            mappings: Vec::new(),
            placeholders: Vec::new(),
        }
    }
}
