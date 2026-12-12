//! Configuration discovery (`~/.config/cpit/`), YAML parsing, IR, and validation.

pub mod ir;
pub mod validate;
pub mod yaml;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::compiler::{compile, CompiledProfile};
use crate::config::ir::{DeviceConfigIr, ProfileConfigIr};
use crate::config::validate::{validate_config_set, ConfigError};
use crate::config::yaml::{load_device_from_str, load_profile_from_str};

/// Resolves the default CPit configuration directory (`$XDG_CONFIG_HOME/cpit` or `~/.config/cpit`).
pub fn default_config_dir() -> PathBuf {
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
        if !xdg.is_empty() {
            return PathBuf::from(xdg).join("cpit");
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        if !home.is_empty() {
            return PathBuf::from(home).join(".config").join("cpit");
        }
    }
    PathBuf::from(".config/cpit")
}

/// A fully loaded and validated set of CPit device and profile configurations.
#[derive(Clone, Debug)]
pub struct ConfigSet {
    devices: Vec<DeviceConfigIr>,
    profiles: BTreeMap<String, ProfileConfigIr>,
    steam_app_index: BTreeMap<u32, String>,
}

impl ConfigSet {
    /// Loads and validates `devices/*.{yaml,yml}` and `profiles/*.{yaml,yml}` from `root_dir`.
    pub fn load_from_dir(root_dir: &Path) -> Result<Self, ConfigError> {
        let device_files = collect_yaml_files(&root_dir.join("devices"))?;
        let profile_files = collect_yaml_files(&root_dir.join("profiles"))?;

        let mut device_sources: Vec<(String, String)> = Vec::with_capacity(device_files.len());
        for path in device_files {
            let stem = file_stem_str(&path)?;
            let src = fs::read_to_string(&path).map_err(|source| ConfigError::Io {
                path: path.clone(),
                source,
            })?;
            device_sources.push((stem, src));
        }

        let mut profile_sources: Vec<(String, String)> = Vec::with_capacity(profile_files.len());
        for path in profile_files {
            let stem = file_stem_str(&path)?;
            let src = fs::read_to_string(&path).map_err(|source| ConfigError::Io {
                path: path.clone(),
                source,
            })?;
            profile_sources.push((stem, src));
        }

        let dev_refs: Vec<(&str, &str)> = device_sources
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        let prof_refs: Vec<(&str, &str)> = profile_sources
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();

        Self::load_from_sources(&dev_refs, &prof_refs)
    }

    /// Loads and validates devices and profiles directly from `(name, yaml_source)` slices.
    pub fn load_from_sources(
        device_sources: &[(&str, &str)],
        profile_sources: &[(&str, &str)],
    ) -> Result<Self, ConfigError> {
        let mut devices: Vec<DeviceConfigIr> = Vec::with_capacity(device_sources.len());
        let mut devices_map: BTreeMap<String, DeviceConfigIr> = BTreeMap::new();

        for &(default_id, src) in device_sources {
            let dev = load_device_from_str(default_id, src)?;
            if devices_map.contains_key(&dev.id) {
                return Err(ConfigError::Validation(format!(
                    "duplicate device id '{}'",
                    dev.id
                )));
            }
            devices_map.insert(dev.id.clone(), dev.clone());
            devices.push(dev);
        }

        let mut profiles: BTreeMap<String, ProfileConfigIr> = BTreeMap::new();
        for &(name, src) in profile_sources {
            if profiles.contains_key(name) {
                return Err(ConfigError::Validation(format!(
                    "duplicate profile name '{name}'"
                )));
            }
            let profile = load_profile_from_str(name, src, &devices_map)?;
            profiles.insert(name.to_string(), profile);
        }

        let steam_app_index = validate_config_set(&devices, &profiles)?;
        Ok(Self {
            devices,
            profiles,
            steam_app_index,
        })
    }

    #[inline]
    pub fn devices(&self) -> &[DeviceConfigIr] {
        &self.devices
    }

    #[inline]
    pub fn device(&self, id: &str) -> Option<&DeviceConfigIr> {
        self.devices.iter().find(|d| d.id == id)
    }

    #[inline]
    pub fn profiles(&self) -> &BTreeMap<String, ProfileConfigIr> {
        &self.profiles
    }

    #[inline]
    pub fn profile(&self, name: &str) -> Option<&ProfileConfigIr> {
        self.profiles.get(name)
    }

    /// Resolves a Steam App ID to its matching profile, if any.
    #[inline]
    pub fn profile_for_steam_app(&self, app_id: u32) -> Option<&ProfileConfigIr> {
        self.steam_app_index
            .get(&app_id)
            .and_then(|name| self.profiles.get(name))
    }

    /// Compiles a named profile into a flat `CompiledProfile` (`"idle"` returns `CompiledProfile::idle()`).
    pub fn compile_profile(&self, name: &str) -> Result<CompiledProfile, ConfigError> {
        if name == "idle" {
            return Ok(CompiledProfile::idle());
        }
        let profile = self
            .profiles
            .get(name)
            .ok_or_else(|| ConfigError::Validation(format!("unknown profile '{name}'")))?;
        compile(profile, &self.devices).map_err(|source| ConfigError::Compile {
            profile: name.to_string(),
            source,
        })
    }
}

fn collect_yaml_files(dir: &Path) -> Result<Vec<PathBuf>, ConfigError> {
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let mut paths = Vec::new();
    let entries = fs::read_dir(dir).map_err(|source| ConfigError::Io {
        path: dir.to_path_buf(),
        source,
    })?;
    for entry in entries {
        let entry = entry.map_err(|source| ConfigError::Io {
            path: dir.to_path_buf(),
            source,
        })?;
        let path = entry.path();
        if path.is_file()
            && matches!(
                path.extension().and_then(|e| e.to_str()),
                Some("yaml" | "yml")
            )
        {
            paths.push(path);
        }
    }
    paths.sort();
    Ok(paths)
}

fn file_stem_str(path: &Path) -> Result<String, ConfigError> {
    path.file_stem()
        .and_then(|s| s.to_str())
        .map(|s| s.to_string())
        .ok_or_else(|| {
            ConfigError::Validation(format!("invalid UTF-8 filename '{}'", path.display()))
        })
}
