//! Strict configuration validation and structured diagnostics.

use core::fmt;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use crate::compiler::{compile, CompileError};
use crate::config::ir::{DeviceConfigIr, ProfileConfigIr};

/// Structured error for YAML loading, config discovery, validation, and compilation.
#[derive(Debug)]
pub enum ConfigError {
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    Yaml {
        context: String,
        message: String,
    },
    Validation(String),
    Compile {
        profile: String,
        source: CompileError,
    },
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => {
                write!(f, "I/O error reading '{}': {source}", path.display())
            }
            Self::Yaml { context, message } => write!(f, "YAML error in {context}: {message}"),
            Self::Validation(msg) => write!(f, "configuration validation error: {msg}"),
            Self::Compile { profile, source } => {
                write!(f, "failed to compile profile '{profile}': {source}")
            }
        }
    }
}

impl std::error::Error for ConfigError {}

/// Validates a loaded set of devices and profiles, returning the Steam App ID index.
///
/// Checks:
/// - Unique, non-empty device IDs
/// - Valid axis calibration bounds (`min < max` when both specified)
/// - Reserved profile name `"idle"` is not shadowed
/// - Unique Steam App IDs across all profiles
/// - Every profile compiles cleanly via `compiler::compile()` (verifying all
///   device references, curves, deadzones, input counts, and band limits)
pub fn validate_config_set(
    devices: &[DeviceConfigIr],
    profiles: &BTreeMap<String, ProfileConfigIr>,
) -> Result<BTreeMap<u32, String>, ConfigError> {
    let mut seen_devices = BTreeSet::new();
    for dev in devices {
        if dev.id.trim().is_empty() {
            return Err(ConfigError::Validation(
                "device id must not be empty".to_string(),
            ));
        }
        if !seen_devices.insert(dev.id.as_str()) {
            return Err(ConfigError::Validation(format!(
                "duplicate device id '{}'",
                dev.id
            )));
        }
        for (&axis_code, cal) in &dev.axes {
            if let (Some(min), Some(max)) = (cal.min, cal.max) {
                if min >= max {
                    return Err(ConfigError::Validation(format!(
                        "device '{}' axis 0x{axis_code:02x}: min ({min}) must be < max ({max})",
                        dev.id
                    )));
                }
            }
        }
    }

    let mut steam_app_index: BTreeMap<u32, String> = BTreeMap::new();
    for (name, profile) in profiles {
        if name == "idle" {
            return Err(ConfigError::Validation(
                "profile name 'idle' is reserved for the built-in idle state".to_string(),
            ));
        }

        for dev_id in profile.device_overrides.keys() {
            if !seen_devices.contains(dev_id.as_str()) {
                return Err(ConfigError::Validation(format!(
                    "profile '{name}': device override references unknown device '{dev_id}'"
                )));
            }
        }

        let mut seen_led_targets = BTreeSet::new();
        for led in &profile.leds {
            if !seen_devices.contains(led.device_id.as_str()) {
                return Err(ConfigError::Validation(format!(
                    "profile '{name}': LED binding references unknown device '{}'",
                    led.device_id
                )));
            }
            if !seen_led_targets.insert((led.device_id.as_str(), led.led_name.as_str())) {
                return Err(ConfigError::Validation(format!(
                    "profile '{name}': duplicate LED binding for '{}.{}'",
                    led.device_id, led.led_name
                )));
            }
        }

        for &app_id in &profile.steam_app_ids {
            if let Some(existing) = steam_app_index.insert(app_id, name.clone()) {
                return Err(ConfigError::Validation(format!(
                    "duplicate steam_app_id {app_id} claimed by both '{existing}' and '{name}'"
                )));
            }
        }

        // Dry-run compile to guarantee every translator, curve, deadzone, and
        // input count is valid before accepting the configuration.
        compile(profile, devices).map_err(|source| ConfigError::Compile {
            profile: name.clone(),
            source,
        })?;
    }

    Ok(steam_app_index)
}
