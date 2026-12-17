//! Cold-path compiler turning typed IR (`ProfileConfigIr` + `DeviceConfigIr`)
//! into a flat, zero-allocation, O(1)-indexed `CompiledProfile`.

use core::fmt;
use std::collections::BTreeMap;

use crate::config::ir::{DeviceConfigIr, PlaceholderIr, ProfileConfigIr, TranslatorSpec};
use crate::event_codes::{ABS_COUNT, EV_ABS, EV_KEY, EV_REL, KEY_COUNT, REL_COUNT};
use crate::translators::axis::{
    AxisToAxis, AxisToBtn, AxisToRel, AxisToSignal, BandMode, PedalToBtn, PedalToNumpad,
    MAX_PEDAL_BANDS,
};
use crate::translators::button::{BtnToAxis, BtnToBtn, BtnToRel};
use crate::translators::curve::{CompiledCurve, CurveError};
use crate::translators::group::{Chord, CombinedAxis, LayerSwitch, Thumbstick, MAX_CHORD_INPUTS};
use crate::translators::stateful::{Multi, Pulse, Signal, Toggle, MAX_MULTI_TARGETS};
use crate::translators::Translator;
use crate::types::{
    AxisCalibration, InputEvent, OutBuf, OutputTarget, StateObserver, TimestampNs,
    VirtualDeviceKind, VirtualDevicesConfig, DEFAULT_AXIS_MAX, DEFAULT_AXIS_MIN,
};

/// Maximum number of layers per profile (`0` = base, `1..16` = modifier layers).
pub const MAX_LAYERS: usize = 16;

/// Maximum number of physical devices referenced by a single profile.
pub const MAX_PROFILE_DEVICES: usize = 64;

/// Compilation errors produced on the cold path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CompileError {
    UnknownDevice(String),
    TooManyDevices {
        max: usize,
    },
    InvalidLayerId(u8),
    InvalidLayerSwitchTarget(u8),
    UnsupportedEventType(u16),
    EventCodeOutOfRange {
        ev_type: u16,
        code: u16,
    },
    InvalidInputCount {
        translator: &'static str,
        expected: &'static str,
        got: usize,
    },
    InvalidInputType {
        translator: &'static str,
        expected: &'static str,
        got_ev_type: u16,
    },
    InvalidOutputType {
        translator: &'static str,
        expected: &'static str,
        got_ev_type: u16,
    },
    DisabledVirtualDevice {
        translator: &'static str,
        device: VirtualDeviceKind,
    },
    NonFiniteParameter {
        translator: &'static str,
        param: &'static str,
    },
    TooManyMultiTargets {
        max: usize,
        got: usize,
    },
    TooManyPedalBands {
        max: usize,
        got: usize,
    },
    EmptyPedalBands,
    InvalidDeadzone,
    Curve(CurveError),
    TooManyTranslators,
    MultipleFfTargets(Vec<String>),
}

impl fmt::Display for CompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownDevice(id) => write!(f, "unknown device id '{id}'"),
            Self::TooManyDevices { max } => write!(f, "profile references more than {max} devices"),
            Self::InvalidLayerId(id) => {
                write!(f, "layer_id {id} exceeds maximum ({})", MAX_LAYERS - 1)
            }
            Self::InvalidLayerSwitchTarget(id) => {
                write!(
                    f,
                    "layer_switch target must be in 1..{MAX_LAYERS}, got {id}"
                )
            }
            Self::UnsupportedEventType(t) => write!(f, "unsupported input event type 0x{t:02x}"),
            Self::EventCodeOutOfRange { ev_type, code } => {
                write!(
                    f,
                    "event code {code} out of range for event type 0x{ev_type:02x}"
                )
            }
            Self::InvalidInputCount {
                translator,
                expected,
                got,
            } => write!(f, "{translator} requires {expected} input(s), got {got}"),
            Self::InvalidInputType {
                translator,
                expected,
                got_ev_type,
            } => write!(
                f,
                "{translator} requires {expected} input(s), got event type 0x{got_ev_type:02x}"
            ),
            Self::InvalidOutputType {
                translator,
                expected,
                got_ev_type,
            } => write!(
                f,
                "{translator} requires {expected} output target(s), got event type 0x{got_ev_type:02x}"
            ),
            Self::DisabledVirtualDevice { translator, device } => write!(
                f,
                "{translator} targets {device:?}, which is not enabled in profile virtual_devices"
            ),
            Self::NonFiniteParameter { translator, param } => {
                write!(f, "{translator} parameter '{param}' must be finite")
            }
            Self::TooManyMultiTargets { max, got } => {
                write!(
                    f,
                    "multi translator supports at most {max} targets, got {got}"
                )
            }
            Self::TooManyPedalBands { max, got } => {
                write!(f, "pedal_to_numpad supports at most {max} bands, got {got}")
            }
            Self::EmptyPedalBands => write!(f, "pedal_to_numpad requires at least 1 band"),
            Self::InvalidDeadzone => {
                write!(
                    f,
                    "deadzone must be finite with 0.0 <= inner < outer <= 1.0"
                )
            }
            Self::Curve(err) => write!(f, "invalid response curve: {err}"),
            Self::TooManyTranslators => write!(f, "profile exceeds maximum translator count"),
            Self::MultipleFfTargets(ids) => write!(
                f,
                "profile enables ff_target on multiple devices ({}); at most one ff_target per profile is supported",
                ids.join(", ")
            ),
        }
    }
}

impl std::error::Error for CompileError {}

impl From<CurveError> for CompileError {
    fn from(value: CurveError) -> Self {
        Self::Curve(value)
    }
}

/// Contiguous range inside `CompiledProfile::bindings`.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
struct DispatchRange {
    start: u32,
    len: u16,
}

/// A single compiled binding linking an input event to a translator and slot.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
struct BindingRef {
    layer_id: u8,
    translator_idx: u16,
    slot: u8,
}

/// Metadata kept per translator for O(N_translators) layer/device resets without allocations.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
struct TranslatorMeta {
    layer_id: u8,
    device_mask: u64,
    is_key_driven: bool,
}

/// Compiled per-device dispatch tables and axis calibration.
#[derive(Clone, Debug)]
pub struct CompiledDevice {
    pub id: String,
    pub grab: bool,
    pub ff_target: bool,
    axis_calibration: Box<[AxisCalibration; ABS_COUNT]>,
    axis_has_explicit_min: Box<[bool; ABS_COUNT]>,
    axis_has_explicit_max: Box<[bool; ABS_COUNT]>,
    key_slots: Box<[DispatchRange; KEY_COUNT]>,
    rel_slots: Box<[DispatchRange; REL_COUNT]>,
    abs_slots: Box<[DispatchRange; ABS_COUNT]>,
}

impl CompiledDevice {
    /// Updates runtime kernel `absinfo` min/max for an axis unless explicitly
    /// overridden in the device config.
    pub fn apply_runtime_absinfo(&mut self, code: u16, min: i32, max: i32) {
        let idx = code as usize;
        if idx >= ABS_COUNT {
            return;
        }
        if !self.axis_has_explicit_min[idx] {
            self.axis_calibration[idx].min = min;
        }
        if !self.axis_has_explicit_max[idx] {
            self.axis_calibration[idx].max = max;
        }
    }

    #[inline]
    pub fn axis_calibration(&self, code: u16) -> Option<AxisCalibration> {
        self.axis_calibration.get(code as usize).copied()
    }
}

/// Flat, zero-allocation hot-path runtime representation of a profile.
#[derive(Clone, Debug)]
pub struct CompiledProfile {
    pub name: String,
    pub virtual_devices: VirtualDevicesConfig,
    devices: Vec<CompiledDevice>,
    bindings: Vec<BindingRef>,
    translators: Vec<Translator>,
    translator_meta: Vec<TranslatorMeta>,
    timer_translators: Vec<u16>,
    /// Bitmask of currently active layers. Bit 0 (base layer) is always set.
    active_layers_mask: u16,
    /// Cold-path inventory of unmapped placeholder entries (zero hot-path cost).
    placeholders: Vec<PlaceholderIr>,
}

impl CompiledProfile {
    /// Returns an empty `idle` profile with no devices, no virtual devices, and no mappings.
    pub fn idle() -> Self {
        Self {
            name: "idle".to_string(),
            virtual_devices: VirtualDevicesConfig::default(),
            devices: Vec::new(),
            bindings: Vec::new(),
            translators: Vec::new(),
            translator_meta: Vec::new(),
            timer_translators: Vec::new(),
            active_layers_mask: 1,
            placeholders: Vec::new(),
        }
    }

    #[inline]
    pub fn placeholders(&self) -> &[PlaceholderIr] {
        &self.placeholders
    }

    /// Returns the index of the profile's single `ff_target: true` device, if any.
    #[inline]
    pub fn ff_target_device_index(&self) -> Option<usize> {
        self.devices.iter().position(|d| d.ff_target)
    }

    /// Returns `true` if this profile designates a physical Force Feedback target device.
    #[inline]
    pub fn has_ff_target(&self) -> bool {
        self.ff_target_device_index().is_some()
    }

    #[inline]
    pub fn todo_count(&self) -> usize {
        self.placeholders.len()
    }

    #[inline]
    pub fn devices(&self) -> &[CompiledDevice] {
        &self.devices
    }

    #[inline]
    pub fn devices_mut(&mut self) -> &mut [CompiledDevice] {
        &mut self.devices
    }

    #[inline]
    pub fn device_index(&self, device_id: &str) -> Option<usize> {
        self.devices.iter().position(|d| d.id == device_id)
    }

    #[inline]
    pub fn active_layers_mask(&self) -> u16 {
        self.active_layers_mask
    }

    /// Hot-path event handler: zero heap allocations, zero locks, O(1) lookup.
    #[inline]
    pub fn handle_event<O: StateObserver + ?Sized>(
        &mut self,
        device_idx: usize,
        ev: InputEvent,
        now_ns: TimestampNs,
        out: &mut OutBuf,
        observer: &mut O,
    ) {
        let Some(dev) = self.devices.get(device_idx) else {
            return;
        };

        let (range, norm_axis) = match ev.ev_type {
            EV_KEY => {
                let idx = ev.code as usize;
                if idx >= KEY_COUNT {
                    return;
                }
                (dev.key_slots[idx], 0.0f32)
            }
            EV_ABS => {
                let idx = ev.code as usize;
                if idx >= ABS_COUNT {
                    return;
                }
                let norm = dev.axis_calibration[idx].normalize(ev.value);
                (dev.abs_slots[idx], norm)
            }
            EV_REL => {
                let idx = ev.code as usize;
                if idx >= REL_COUNT {
                    return;
                }
                (dev.rel_slots[idx], 0.0f32)
            }
            _ => return,
        };

        if range.len == 0 {
            return;
        }

        let start = range.start as usize;
        let end = start + (range.len as usize);

        // Determine the highest currently active layer that has a binding for this event.
        let mut selected_layer: Option<u8> = None;
        for b in &self.bindings[start..end] {
            let bit = 1u16 << b.layer_id;
            if (self.active_layers_mask & bit) != 0 {
                match selected_layer {
                    None => selected_layer = Some(b.layer_id),
                    Some(cur) if b.layer_id > cur => selected_layer = Some(b.layer_id),
                    _ => {}
                }
            }
        }

        let Some(target_layer) = selected_layer else {
            return;
        };

        // Track up to 4 layer transitions in stack memory (zero allocations).
        let mut layer_changes = [(0u8, false); 4];
        let mut layer_change_count = 0usize;

        let pressed = ev.value != 0;
        for i in start..end {
            let b = self.bindings[i];
            if b.layer_id != target_layer {
                continue;
            }
            let t = &mut self.translators[b.translator_idx as usize];
            match ev.ev_type {
                EV_KEY => {
                    if let Some(change) = t.handle_button(b.slot, pressed, now_ns, out, observer) {
                        if layer_change_count < layer_changes.len() {
                            layer_changes[layer_change_count] = change;
                            layer_change_count += 1;
                        }
                    }
                }
                EV_ABS => {
                    t.handle_axis(b.slot, norm_axis, now_ns, out, observer);
                }
                _ => {}
            }
        }

        for &(layer_id, active) in &layer_changes[..layer_change_count] {
            self.apply_layer_transition(layer_id, active, out, observer);
        }
    }

    fn apply_layer_transition<O: StateObserver + ?Sized>(
        &mut self,
        layer_id: u8,
        active: bool,
        out: &mut OutBuf,
        observer: &mut O,
    ) {
        if layer_id == 0 || (layer_id as usize) >= MAX_LAYERS {
            return;
        }
        let bit = 1u16 << layer_id;
        if active {
            self.active_layers_mask |= bit;
            // Release any lower-layer key-driven translators so holding a button
            // across a layer switch can never leave a stuck key.
            for (idx, meta) in self.translator_meta.iter().enumerate() {
                if meta.layer_id < layer_id && meta.is_key_driven {
                    // Do not reset LayerSwitch itself.
                    if !matches!(self.translators[idx], Translator::LayerSwitch(_)) {
                        self.translators[idx].reset(out, observer);
                    }
                }
            }
        } else {
            self.active_layers_mask &= !bit;
            self.reset_layer(layer_id, out, observer);
        }
    }

    /// Resets all translators belonging to `layer_id`.
    pub fn reset_layer<O: StateObserver + ?Sized>(
        &mut self,
        layer_id: u8,
        out: &mut OutBuf,
        observer: &mut O,
    ) {
        for (idx, meta) in self.translator_meta.iter().enumerate() {
            if meta.layer_id == layer_id {
                self.translators[idx].reset(out, observer);
            }
        }
    }

    /// Advances all timer-driven translators (`Pulse`, `AxisToRel`, `BtnToRel`, `PedalToNumpad`).
    #[inline]
    pub fn handle_tick(&mut self, now_ns: TimestampNs, out: &mut OutBuf) {
        for &idx in &self.timer_translators {
            self.translators[idx as usize].on_tick(now_ns, out);
        }
    }

    /// Returns the earliest pending timer deadline across all active translators.
    #[inline]
    pub fn next_deadline(&self) -> Option<TimestampNs> {
        let mut earliest: Option<TimestampNs> = None;
        for &idx in &self.timer_translators {
            if let Some(d) = self.translators[idx as usize].next_deadline() {
                earliest = Some(match earliest {
                    None => d,
                    Some(cur) => cur.min(d),
                });
            }
        }
        earliest
    }

    /// Clears all held virtual outputs across every translator in the profile.
    ///
    /// Called before every profile switch, hot-reload, or global `cpit release`.
    pub fn reset_all<O: StateObserver + ?Sized>(&mut self, out: &mut OutBuf, observer: &mut O) {
        self.reset_all_streaming(out, observer, |_| {});
    }

    /// Streaming variant of [`Self::reset_all`] that invokes `flush` whenever `out`
    /// approaches capacity so profiles with >64 active outputs never drop a release.
    pub fn reset_all_streaming<O, F>(&mut self, out: &mut OutBuf, observer: &mut O, mut flush: F)
    where
        O: StateObserver + ?Sized,
        F: FnMut(&mut OutBuf),
    {
        self.active_layers_mask = 1;
        for t in &mut self.translators {
            if out.remaining() < 16 {
                flush(out);
            }
            t.reset(out, observer);
        }
    }

    /// Clears all held virtual outputs produced by translators bound to `device_idx`.
    ///
    /// Called on `cpit release <device>` or physical device hotplug disconnect.
    pub fn reset_device<O: StateObserver + ?Sized>(
        &mut self,
        device_idx: usize,
        out: &mut OutBuf,
        observer: &mut O,
    ) {
        self.reset_device_streaming(device_idx, out, observer, |_| {});
    }

    /// Streaming variant of [`Self::reset_device`] that invokes `flush` whenever `out`
    /// approaches capacity so large per-device resets never drop a release.
    pub fn reset_device_streaming<O, F>(
        &mut self,
        device_idx: usize,
        out: &mut OutBuf,
        observer: &mut O,
        mut flush: F,
    ) where
        O: StateObserver + ?Sized,
        F: FnMut(&mut OutBuf),
    {
        if device_idx >= MAX_PROFILE_DEVICES {
            return;
        }
        let bit = 1u64 << device_idx;
        let mut deactivated_layers = [0u8; MAX_LAYERS];
        let mut deactivated_count = 0usize;

        for (idx, meta) in self.translator_meta.iter().enumerate() {
            if (meta.device_mask & bit) != 0 {
                if out.remaining() < 16 {
                    flush(out);
                }
                if let Some(layer_id) = self.translators[idx].reset(out, observer) {
                    if deactivated_count < MAX_LAYERS {
                        deactivated_layers[deactivated_count] = layer_id;
                        deactivated_count += 1;
                    }
                }
            }
        }

        for &layer_id in &deactivated_layers[..deactivated_count] {
            self.active_layers_mask &= !(1u16 << layer_id);
            for (idx, meta) in self.translator_meta.iter().enumerate() {
                if meta.layer_id == layer_id {
                    if out.remaining() < 16 {
                        flush(out);
                    }
                    self.translators[idx].reset(out, observer);
                }
            }
        }
    }
}

/// Compiles a `ProfileConfigIr` and slice of `DeviceConfigIr` into a flat `CompiledProfile`.
pub fn compile(
    profile: &ProfileConfigIr,
    device_configs: &[DeviceConfigIr],
) -> Result<CompiledProfile, CompileError> {
    let device_lookup: BTreeMap<&str, &DeviceConfigIr> =
        device_configs.iter().map(|d| (d.id.as_str(), d)).collect();

    // Collect referenced devices in deterministic order.
    let mut device_id_to_idx: BTreeMap<&str, usize> = BTreeMap::new();
    let mut compiled_devices: Vec<CompiledDevice> = Vec::new();

    for mapping in &profile.mappings {
        for input in &mapping.inputs {
            if !device_id_to_idx.contains_key(input.device_id.as_str()) {
                let dev_cfg = device_lookup
                    .get(input.device_id.as_str())
                    .copied()
                    .ok_or_else(|| CompileError::UnknownDevice(input.device_id.clone()))?;
                if compiled_devices.len() >= MAX_PROFILE_DEVICES {
                    return Err(CompileError::TooManyDevices {
                        max: MAX_PROFILE_DEVICES,
                    });
                }
                let idx = compiled_devices.len();
                device_id_to_idx.insert(dev_cfg.id.as_str(), idx);
                compiled_devices.push(build_compiled_device(dev_cfg, profile));
            }
        }
    }

    // Also include devices explicitly marked `ff_target: true` in profile overrides
    // even if they have no input mappings (e.g., dedicated rumble/FF target).
    for (dev_id, ov) in &profile.device_overrides {
        if ov.ff_target == Some(true) && !device_id_to_idx.contains_key(dev_id.as_str()) {
            let dev_cfg = device_lookup
                .get(dev_id.as_str())
                .copied()
                .ok_or_else(|| CompileError::UnknownDevice(dev_id.clone()))?;
            if compiled_devices.len() >= MAX_PROFILE_DEVICES {
                return Err(CompileError::TooManyDevices {
                    max: MAX_PROFILE_DEVICES,
                });
            }
            let idx = compiled_devices.len();
            device_id_to_idx.insert(dev_cfg.id.as_str(), idx);
            compiled_devices.push(build_compiled_device(dev_cfg, profile));
        }
    }

    // Enforce at most one `ff_target: true` per profile.
    let ff_targets: Vec<String> = compiled_devices
        .iter()
        .filter(|d| d.ff_target)
        .map(|d| d.id.clone())
        .collect();
    if ff_targets.len() > 1 {
        return Err(CompileError::MultipleFfTargets(ff_targets));
    }

    let mut translators: Vec<Translator> = Vec::new();
    let mut translator_meta: Vec<TranslatorMeta> = Vec::new();
    let mut timer_translators: Vec<u16> = Vec::new();

    // Temporary buckets per (device_idx, ev_type, code) -> Vec<BindingRef>.
    let mut buckets: BTreeMap<(usize, u16, u16), Vec<BindingRef>> = BTreeMap::new();

    for mapping in &profile.mappings {
        if (mapping.layer_id as usize) >= MAX_LAYERS {
            return Err(CompileError::InvalidLayerId(mapping.layer_id));
        }

        let (translator, is_timer, is_key_driven) =
            compile_translator(mapping, profile.virtual_devices)?;

        let translator_idx =
            u16::try_from(translators.len()).map_err(|_| CompileError::TooManyTranslators)?;

        let mut device_mask = 0u64;
        for (slot_idx, input) in mapping.inputs.iter().enumerate() {
            validate_event_code(input.ev_type, input.code)?;
            let dev_idx = device_id_to_idx[input.device_id.as_str()];
            device_mask |= 1u64 << dev_idx;

            buckets
                .entry((dev_idx, input.ev_type, input.code))
                .or_default()
                .push(BindingRef {
                    layer_id: mapping.layer_id,
                    translator_idx,
                    slot: slot_idx as u8,
                });
        }

        translators.push(translator);
        translator_meta.push(TranslatorMeta {
            layer_id: mapping.layer_id,
            device_mask,
            is_key_driven,
        });
        if is_timer {
            timer_translators.push(translator_idx);
        }
    }

    // Flatten buckets into a single dense `bindings` Vec and populate O(1) slot ranges.
    let mut bindings: Vec<BindingRef> = Vec::new();
    for ((dev_idx, ev_type, code), refs) in buckets {
        let start = bindings.len() as u32;
        let len = refs.len() as u16;
        bindings.extend(refs);
        let range = DispatchRange { start, len };
        let dev = &mut compiled_devices[dev_idx];
        match ev_type {
            EV_KEY => dev.key_slots[code as usize] = range,
            EV_REL => dev.rel_slots[code as usize] = range,
            EV_ABS => dev.abs_slots[code as usize] = range,
            _ => unreachable!("validated above"),
        }
    }

    Ok(CompiledProfile {
        name: profile.name.clone(),
        virtual_devices: profile.virtual_devices,
        devices: compiled_devices,
        bindings,
        translators,
        translator_meta,
        timer_translators,
        active_layers_mask: 1,
        placeholders: profile.placeholders.clone(),
    })
}

fn build_compiled_device(dev_cfg: &DeviceConfigIr, profile: &ProfileConfigIr) -> CompiledDevice {
    let override_cfg = profile.device_overrides.get(&dev_cfg.id);
    let grab = override_cfg.and_then(|o| o.grab).unwrap_or(dev_cfg.grab);
    let ff_target = override_cfg
        .and_then(|o| o.ff_target)
        .unwrap_or(dev_cfg.ff_target);

    let mut axis_calibration = Box::new([AxisCalibration::default(); ABS_COUNT]);
    let mut axis_has_explicit_min = Box::new([false; ABS_COUNT]);
    let mut axis_has_explicit_max = Box::new([false; ABS_COUNT]);

    for (&code, cal_ir) in &dev_cfg.axes {
        let idx = code as usize;
        if idx < ABS_COUNT {
            axis_calibration[idx] = AxisCalibration {
                min: cal_ir.min.unwrap_or(DEFAULT_AXIS_MIN),
                max: cal_ir.max.unwrap_or(DEFAULT_AXIS_MAX),
                invert: cal_ir.invert,
            };
            axis_has_explicit_min[idx] = cal_ir.min.is_some();
            axis_has_explicit_max[idx] = cal_ir.max.is_some();
        }
    }

    CompiledDevice {
        id: dev_cfg.id.clone(),
        grab,
        ff_target,
        axis_calibration,
        axis_has_explicit_min,
        axis_has_explicit_max,
        key_slots: Box::new([DispatchRange::default(); KEY_COUNT]),
        rel_slots: Box::new([DispatchRange::default(); REL_COUNT]),
        abs_slots: Box::new([DispatchRange::default(); ABS_COUNT]),
    }
}

fn validate_event_code(ev_type: u16, code: u16) -> Result<(), CompileError> {
    let limit = match ev_type {
        EV_KEY => KEY_COUNT,
        EV_REL => REL_COUNT,
        EV_ABS => ABS_COUNT,
        other => return Err(CompileError::UnsupportedEventType(other)),
    };
    if (code as usize) >= limit {
        return Err(CompileError::EventCodeOutOfRange { ev_type, code });
    }
    Ok(())
}

fn validate_deadzone(inner: f32, outer: f32) -> Result<(), CompileError> {
    if !inner.is_finite() || !outer.is_finite() || inner < 0.0 || outer > 1.0 || inner >= outer {
        return Err(CompileError::InvalidDeadzone);
    }
    Ok(())
}

fn validate_finite(
    translator: &'static str,
    param: &'static str,
    v: f32,
) -> Result<(), CompileError> {
    if !v.is_finite() {
        return Err(CompileError::NonFiniteParameter { translator, param });
    }
    Ok(())
}

fn validate_inputs_ev_type(
    translator: &'static str,
    inputs: &[crate::config::ir::InputSourceIr],
    expected_ev_type: u16,
    expected_label: &'static str,
) -> Result<(), CompileError> {
    for input in inputs {
        if input.ev_type != expected_ev_type {
            return Err(CompileError::InvalidInputType {
                translator,
                expected: expected_label,
                got_ev_type: input.ev_type,
            });
        }
    }
    Ok(())
}

fn validate_output_target(
    translator: &'static str,
    target: OutputTarget,
    expected_ev_type: u16,
    expected_label: &'static str,
    vdevs: VirtualDevicesConfig,
) -> Result<(), CompileError> {
    if target.ev_type != expected_ev_type {
        return Err(CompileError::InvalidOutputType {
            translator,
            expected: expected_label,
            got_ev_type: target.ev_type,
        });
    }
    if !vdevs.is_enabled(target.device) {
        return Err(CompileError::DisabledVirtualDevice {
            translator,
            device: target.device,
        });
    }
    Ok(())
}

fn compile_translator(
    mapping: &crate::config::ir::MappingIr,
    vdevs: VirtualDevicesConfig,
) -> Result<(Translator, bool, bool), CompileError> {
    let n = mapping.inputs.len();
    match &mapping.spec {
        TranslatorSpec::BtnToBtn { out } => {
            if n != 1 {
                return Err(CompileError::InvalidInputCount {
                    translator: "btn_to_btn",
                    expected: "1",
                    got: n,
                });
            }
            validate_inputs_ev_type("btn_to_btn", &mapping.inputs, EV_KEY, "button (EV_KEY)")?;
            validate_output_target("btn_to_btn", *out, EV_KEY, "button/key (EV_KEY)", vdevs)?;
            Ok((Translator::BtnToBtn(BtnToBtn::new(*out)), false, true))
        }
        TranslatorSpec::BtnToAxis {
            out,
            pressed_value,
            released_value,
        } => {
            if n != 1 {
                return Err(CompileError::InvalidInputCount {
                    translator: "btn_to_axis",
                    expected: "1",
                    got: n,
                });
            }
            validate_inputs_ev_type("btn_to_axis", &mapping.inputs, EV_KEY, "button (EV_KEY)")?;
            validate_output_target("btn_to_axis", *out, EV_ABS, "axis (EV_ABS)", vdevs)?;
            Ok((
                Translator::BtnToAxis(BtnToAxis::new(*out, *pressed_value, *released_value)),
                false,
                true,
            ))
        }
        TranslatorSpec::BtnToRel {
            out,
            step,
            repeat_interval_ns,
        } => {
            if n != 1 {
                return Err(CompileError::InvalidInputCount {
                    translator: "btn_to_rel",
                    expected: "1",
                    got: n,
                });
            }
            validate_inputs_ev_type("btn_to_rel", &mapping.inputs, EV_KEY, "button (EV_KEY)")?;
            validate_output_target("btn_to_rel", *out, EV_REL, "relative (EV_REL)", vdevs)?;
            let is_timer = repeat_interval_ns.is_some_and(|iv| iv > 0);
            Ok((
                Translator::BtnToRel(BtnToRel::new(*out, *step, *repeat_interval_ns)),
                is_timer,
                true,
            ))
        }
        TranslatorSpec::AxisToAxis {
            out,
            invert,
            deadzone,
            outer_deadzone,
            sensitivity,
            curve,
            out_min,
            out_max,
        } => {
            if n != 1 {
                return Err(CompileError::InvalidInputCount {
                    translator: "axis_to_axis",
                    expected: "1",
                    got: n,
                });
            }
            validate_inputs_ev_type("axis_to_axis", &mapping.inputs, EV_ABS, "axis (EV_ABS)")?;
            validate_output_target("axis_to_axis", *out, EV_ABS, "axis (EV_ABS)", vdevs)?;
            validate_deadzone(*deadzone, *outer_deadzone)?;
            validate_finite("axis_to_axis", "sensitivity", *sensitivity)?;
            let compiled_curve = CompiledCurve::compile(curve)?;
            Ok((
                Translator::AxisToAxis(AxisToAxis::new(
                    *out,
                    *invert,
                    *deadzone,
                    *outer_deadzone,
                    *sensitivity,
                    compiled_curve,
                    *out_min,
                    *out_max,
                )),
                false,
                false,
            ))
        }
        TranslatorSpec::AxisToBtn {
            out,
            threshold,
            invert,
            direction,
        } => {
            if n != 1 {
                return Err(CompileError::InvalidInputCount {
                    translator: "axis_to_btn",
                    expected: "1",
                    got: n,
                });
            }
            validate_inputs_ev_type("axis_to_btn", &mapping.inputs, EV_ABS, "axis (EV_ABS)")?;
            validate_output_target("axis_to_btn", *out, EV_KEY, "button/key (EV_KEY)", vdevs)?;
            validate_finite("axis_to_btn", "threshold", *threshold)?;
            Ok((
                Translator::AxisToBtn(AxisToBtn::new(*out, *threshold, *invert, *direction)),
                false,
                false,
            ))
        }
        TranslatorSpec::AxisToSignal {
            name,
            threshold,
            invert,
            direction,
        } => {
            if n != 1 {
                return Err(CompileError::InvalidInputCount {
                    translator: "axis_to_signal",
                    expected: "1",
                    got: n,
                });
            }
            validate_inputs_ev_type("axis_to_signal", &mapping.inputs, EV_ABS, "axis (EV_ABS)")?;
            validate_finite("axis_to_signal", "threshold", *threshold)?;
            Ok((
                Translator::AxisToSignal(AxisToSignal::new(
                    name.clone(),
                    *threshold,
                    *invert,
                    *direction,
                )),
                false,
                false,
            ))
        }
        TranslatorSpec::AxisToRel {
            out,
            invert,
            deadzone,
            outer_deadzone,
            sensitivity,
            curve,
            tick_interval_ns,
        } => {
            if n != 1 {
                return Err(CompileError::InvalidInputCount {
                    translator: "axis_to_rel",
                    expected: "1",
                    got: n,
                });
            }
            validate_inputs_ev_type("axis_to_rel", &mapping.inputs, EV_ABS, "axis (EV_ABS)")?;
            validate_output_target("axis_to_rel", *out, EV_REL, "relative (EV_REL)", vdevs)?;
            validate_deadzone(*deadzone, *outer_deadzone)?;
            validate_finite("axis_to_rel", "sensitivity", *sensitivity)?;
            let compiled_curve = CompiledCurve::compile(curve)?;
            Ok((
                Translator::AxisToRel(AxisToRel::new(
                    *out,
                    *invert,
                    *deadzone,
                    *outer_deadzone,
                    *sensitivity,
                    compiled_curve,
                    *tick_interval_ns,
                )),
                true,
                false,
            ))
        }
        TranslatorSpec::PedalToBtn {
            out,
            threshold,
            invert,
        } => {
            if n != 1 {
                return Err(CompileError::InvalidInputCount {
                    translator: "pedal_to_btn",
                    expected: "1",
                    got: n,
                });
            }
            validate_inputs_ev_type("pedal_to_btn", &mapping.inputs, EV_ABS, "axis (EV_ABS)")?;
            validate_output_target("pedal_to_btn", *out, EV_KEY, "button/key (EV_KEY)", vdevs)?;
            validate_finite("pedal_to_btn", "threshold", *threshold)?;
            Ok((
                Translator::PedalToBtn(PedalToBtn::new(*out, *threshold, *invert)),
                false,
                false,
            ))
        }
        TranslatorSpec::PedalToNumpad {
            bands,
            invert,
            hysteresis,
            mode,
        } => {
            if n != 1 {
                return Err(CompileError::InvalidInputCount {
                    translator: "pedal_to_numpad",
                    expected: "1",
                    got: n,
                });
            }
            validate_inputs_ev_type("pedal_to_numpad", &mapping.inputs, EV_ABS, "axis (EV_ABS)")?;
            validate_finite("pedal_to_numpad", "hysteresis", *hysteresis)?;
            if bands.is_empty() {
                return Err(CompileError::EmptyPedalBands);
            }
            if bands.len() > MAX_PEDAL_BANDS {
                return Err(CompileError::TooManyPedalBands {
                    max: MAX_PEDAL_BANDS,
                    got: bands.len(),
                });
            }
            for b in bands {
                validate_finite("pedal_to_numpad", "band.min", b.min)?;
                validate_finite("pedal_to_numpad", "band.max", b.max)?;
                validate_output_target(
                    "pedal_to_numpad",
                    b.out,
                    EV_KEY,
                    "button/key (EV_KEY)",
                    vdevs,
                )?;
            }
            let is_timer = matches!(mode, BandMode::Pulse { .. });
            Ok((
                Translator::PedalToNumpad(PedalToNumpad::new(bands, *invert, *hysteresis, *mode)),
                is_timer,
                false,
            ))
        }
        TranslatorSpec::Toggle { out, name } => {
            if n != 1 {
                return Err(CompileError::InvalidInputCount {
                    translator: "toggle",
                    expected: "1",
                    got: n,
                });
            }
            validate_inputs_ev_type("toggle", &mapping.inputs, EV_KEY, "button (EV_KEY)")?;
            validate_output_target("toggle", *out, EV_KEY, "button/key (EV_KEY)", vdevs)?;
            Ok((
                Translator::Toggle(Toggle::new(*out, name.clone())),
                false,
                true,
            ))
        }
        TranslatorSpec::Pulse { out, duration_ns } => {
            if n != 1 {
                return Err(CompileError::InvalidInputCount {
                    translator: "pulse",
                    expected: "1",
                    got: n,
                });
            }
            validate_inputs_ev_type("pulse", &mapping.inputs, EV_KEY, "button (EV_KEY)")?;
            validate_output_target("pulse", *out, EV_KEY, "button/key (EV_KEY)", vdevs)?;
            Ok((
                Translator::Pulse(Pulse::new(*out, *duration_ns)),
                true,
                true,
            ))
        }
        TranslatorSpec::Signal { name } => {
            if n != 1 {
                return Err(CompileError::InvalidInputCount {
                    translator: "signal",
                    expected: "1",
                    got: n,
                });
            }
            validate_inputs_ev_type("signal", &mapping.inputs, EV_KEY, "button (EV_KEY)")?;
            Ok((Translator::Signal(Signal::new(name.clone())), false, true))
        }
        TranslatorSpec::Multi { targets } => {
            if n != 1 {
                return Err(CompileError::InvalidInputCount {
                    translator: "multi",
                    expected: "1",
                    got: n,
                });
            }
            validate_inputs_ev_type("multi", &mapping.inputs, EV_KEY, "button (EV_KEY)")?;
            if targets.len() > MAX_MULTI_TARGETS {
                return Err(CompileError::TooManyMultiTargets {
                    max: MAX_MULTI_TARGETS,
                    got: targets.len(),
                });
            }
            for &t in targets {
                validate_output_target("multi", t, EV_KEY, "button/key (EV_KEY)", vdevs)?;
            }
            Ok((Translator::Multi(Multi::new(targets)), false, true))
        }
        TranslatorSpec::Chord { out } => {
            if n < 2 || n > (MAX_CHORD_INPUTS as usize) {
                return Err(CompileError::InvalidInputCount {
                    translator: "chord",
                    expected: "2..=8",
                    got: n,
                });
            }
            validate_inputs_ev_type("chord", &mapping.inputs, EV_KEY, "button (EV_KEY)")?;
            validate_output_target("chord", *out, EV_KEY, "button/key (EV_KEY)", vdevs)?;
            Ok((Translator::Chord(Chord::new(*out, n as u8)), false, true))
        }
        TranslatorSpec::CombinedAxis {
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
        } => {
            if n != 2 {
                return Err(CompileError::InvalidInputCount {
                    translator: "combined_axis",
                    expected: "2",
                    got: n,
                });
            }
            validate_inputs_ev_type("combined_axis", &mapping.inputs, EV_ABS, "axis (EV_ABS)")?;
            validate_output_target("combined_axis", *out, EV_ABS, "axis (EV_ABS)", vdevs)?;
            validate_deadzone(*deadzone, *outer_deadzone)?;
            validate_finite("combined_axis", "sensitivity", *sensitivity)?;
            let compiled_curve = CompiledCurve::compile(curve)?;
            Ok((
                Translator::CombinedAxis(CombinedAxis::new(
                    *out,
                    *invert,
                    *invert_neg,
                    *invert_pos,
                    *deadzone,
                    *outer_deadzone,
                    *sensitivity,
                    compiled_curve,
                    *out_min,
                    *out_max,
                )),
                false,
                false,
            ))
        }
        TranslatorSpec::Thumbstick {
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
        } => {
            if n != 2 {
                return Err(CompileError::InvalidInputCount {
                    translator: "thumbstick",
                    expected: "2",
                    got: n,
                });
            }
            validate_inputs_ev_type("thumbstick", &mapping.inputs, EV_ABS, "axis (EV_ABS)")?;
            validate_output_target("thumbstick", *out_x, EV_ABS, "axis (EV_ABS)", vdevs)?;
            validate_output_target("thumbstick", *out_y, EV_ABS, "axis (EV_ABS)", vdevs)?;
            validate_deadzone(*deadzone, *outer_deadzone)?;
            validate_finite("thumbstick", "sensitivity", *sensitivity)?;
            let compiled_curve = CompiledCurve::compile(curve)?;
            Ok((
                Translator::Thumbstick(Thumbstick::new(
                    *out_x,
                    *out_y,
                    *invert_x,
                    *invert_y,
                    *deadzone,
                    *outer_deadzone,
                    *sensitivity,
                    compiled_curve,
                    *out_min,
                    *out_max,
                )),
                false,
                false,
            ))
        }
        TranslatorSpec::LayerSwitch { layer_id, name } => {
            if n != 1 {
                return Err(CompileError::InvalidInputCount {
                    translator: "layer_switch",
                    expected: "1",
                    got: n,
                });
            }
            validate_inputs_ev_type("layer_switch", &mapping.inputs, EV_KEY, "button (EV_KEY)")?;
            if *layer_id == 0 || (*layer_id as usize) >= MAX_LAYERS {
                return Err(CompileError::InvalidLayerSwitchTarget(*layer_id));
            }
            Ok((
                Translator::LayerSwitch(LayerSwitch::new(*layer_id, name.clone())),
                false,
                true,
            ))
        }
    }
}
