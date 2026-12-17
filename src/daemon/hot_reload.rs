//! Fail-safe hot-reload orchestration for `DaemonState`.
//!
//! Guarantees:
//! 1. Invalid YAML or validation errors leave the active `ConfigSet`,
//!    `CompiledProfile`, virtual devices, and physical device grabs completely untouched.
//! 2. Valid reloads clear all held virtual outputs before swapping in the new
//!    compiled profile and preserve unchanged virtual device FDs.

use crate::config::validate::ConfigError;
use crate::daemon::state::{DaemonBackend, DaemonState};
use crate::types::StateObserver;

impl<B: DaemonBackend, O: StateObserver> DaemonState<B, O> {
    /// Attempts a fail-safe hot-reload of all configs and the currently active profile.
    pub fn hot_reload(&mut self) -> Result<(), ConfigError> {
        let new_config = self.backend.load_config()?;
        let active_name = self.active_profile.name.clone();

        // Compile the active profile against the newly loaded config BEFORE touching
        // any live state. If the active profile was deleted or fails to compile,
        // abort and preserve the last known-good active profile.
        let next_profile = new_config.compile_profile(&active_name)?;

        let prev_config = core::mem::replace(&mut self.config, new_config);
        if let Err(err) = self.install_compiled_profile(next_profile) {
            self.config = prev_config;
            return Err(ConfigError::Validation(err));
        }

        Ok(())
    }

    /// Formats a prominent `[TODO]` summary for logging on profile load/reload.
    /// Returns `None` if the active profile has no pending placeholders.
    pub fn format_todo_banner(&self) -> Option<String> {
        let todos = self.active_profile.placeholders();
        if todos.is_empty() {
            return None;
        }
        let mut out = format!(
            "[INCOMPLETE] profile '{}' has {} incomplete mapping(s):\n",
            self.active_profile.name,
            todos.len()
        );
        for p in todos {
            out.push_str(&format!("  - [{}] {}", p.location_label(), p.action));
            if let Some(ref note) = p.note {
                out.push_str(&format!(" ({note})"));
            }
            out.push('\n');
        }
        Some(out)
    }
}
