//! Command-line interface (`clap`) for the single `cpit` binary.

pub mod launch;

use std::path::{Path, PathBuf};

use clap::{Parser, Subcommand};

use crate::cli::launch::run_launch;
use crate::config::{default_config_dir, ConfigSet};
use crate::daemon::run_daemon;
use crate::io::ipc::{default_lock_path, default_socket_path, IpcClient};
use crate::protocol::{DaemonStatus, IpcRequest, IpcResponse, PhysicalDeviceState};

#[derive(Debug, Parser)]
#[command(
    name = "cpit",
    version,
    about = "High-performance Linux input remapping daemon and Steam launcher"
)]
pub struct Cli {
    /// Override configuration directory (defaults to $XDG_CONFIG_HOME/cpit or ~/.config/cpit).
    #[arg(long, global = true)]
    pub config_dir: Option<PathBuf>,

    /// Override Unix domain socket path (defaults to $XDG_RUNTIME_DIR/cpit.sock).
    #[arg(long, global = true)]
    pub socket: Option<PathBuf>,

    /// Override single-instance flock path (defaults to $XDG_RUNTIME_DIR/cpit.lock).
    #[arg(long, global = true)]
    pub lock: Option<PathBuf>,

    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Start the single-instance CPit daemon.
    Daemon,

    /// Auto-start daemon if needed, activate matching Steam App ID profile, run command, and revert to idle on exit.
    Launch {
        /// Keep the matched profile active after the launched command exits.
        #[arg(long)]
        no_revert: bool,

        /// Explicitly select a profile instead of matching by Steam App ID.
        #[arg(long)]
        profile: Option<String>,

        /// Passthrough command and arguments (e.g. `-- %command%`).
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<String>,
    },

    /// Manually switch the active profile (use `idle` to release all devices).
    Profile { name: String },

    /// Manually trigger a fail-safe hot-reload of the active profile.
    Reload,

    /// Release EVIOCGRAB on all or one named physical device while keeping virtual devices alive.
    Release { device: Option<String> },

    /// Re-acquire EVIOCGRAB and resume routing on all or one named physical device.
    #[command(visible_alias = "resume")]
    Grab { device: Option<String> },

    /// Show daemon status, active profile, virtual devices, physical device states, and pending TODOs.
    Status,

    /// List all incomplete mappings / unmapped placeholders across one or all profiles.
    #[command(visible_alias = "incomplete")]
    Todo { profile: Option<String> },

    /// Validate Lua configs and dry-run compile all (or one named) profile.
    Check { profile: Option<String> },

    /// Cleanly shut down the running daemon.
    Stop,
}

/// Executes the parsed CLI and returns the desired process exit code.
pub fn execute(cli: Cli) -> i32 {
    let config_dir = cli.config_dir.unwrap_or_else(default_config_dir);
    let socket_path = cli.socket.unwrap_or_else(default_socket_path);
    let lock_path = cli.lock.unwrap_or_else(default_lock_path);

    match cli.command {
        Commands::Daemon => match run_daemon(&config_dir, &socket_path, &lock_path) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("[cpit] daemon error: {e}");
                1
            }
        },
        Commands::Launch {
            no_revert,
            profile,
            command,
        } => match run_launch(
            &config_dir,
            &socket_path,
            &lock_path,
            profile.as_deref(),
            no_revert,
            &command,
        ) {
            Ok(code) => code,
            Err(e) => {
                eprintln!("[cpit] launch error: {e}");
                1
            }
        },
        Commands::Profile { name } => {
            send_simple(&socket_path, &IpcRequest::SwitchProfile { name })
        }
        Commands::Reload => send_simple(&socket_path, &IpcRequest::Reload),
        Commands::Release { device } => send_simple(&socket_path, &IpcRequest::Release { device }),
        Commands::Grab { device } => send_simple(&socket_path, &IpcRequest::Grab { device }),
        Commands::Status => match IpcClient::send(&socket_path, &IpcRequest::Status) {
            Ok(IpcResponse::Status(status)) => {
                print!("{}", format_status(&status));
                0
            }
            Ok(IpcResponse::Error { message }) => {
                eprintln!("[cpit] error: {message}");
                1
            }
            Ok(other) => {
                eprintln!("[cpit] unexpected response: {other:?}");
                1
            }
            Err(e) => {
                eprintln!(
                    "[cpit] daemon not reachable ({}): {e}",
                    socket_path.display()
                );
                1
            }
        },
        Commands::Todo { profile } => match run_todo(&config_dir, profile.as_deref()) {
            Ok(output) => {
                print!("{output}");
                0
            }
            Err(e) => {
                eprintln!("[cpit] todo error: {e}");
                1
            }
        },
        Commands::Check { profile } => match run_check(&config_dir, profile.as_deref()) {
            Ok(output) => {
                print!("{output}");
                0
            }
            Err(e) => {
                eprintln!("[cpit] check failed: {e}");
                1
            }
        },
        Commands::Stop => send_simple(&socket_path, &IpcRequest::Stop),
    }
}

fn send_simple(socket_path: &Path, req: &IpcRequest) -> i32 {
    match IpcClient::send(socket_path, req) {
        Ok(IpcResponse::Ok { message }) => {
            if let Some(msg) = message {
                println!("{msg}");
            }
            0
        }
        Ok(IpcResponse::Error { message }) => {
            eprintln!("[cpit] error: {message}");
            1
        }
        Ok(other) => {
            eprintln!("[cpit] unexpected response: {other:?}");
            1
        }
        Err(e) => {
            eprintln!(
                "[cpit] daemon not reachable ({}): {e}",
                socket_path.display()
            );
            1
        }
    }
}

pub fn format_status(status: &DaemonStatus) -> String {
    let mut out = String::new();
    out.push_str(&format!("Profile: {}\n", status.active_profile));

    if status.virtual_devices.is_empty() {
        out.push_str("Virtual Devices: (none)\n");
    } else {
        out.push_str(&format!(
            "Virtual Devices: {}\n",
            status.virtual_devices.join(", ")
        ));
    }

    if status.physical_devices.is_empty() {
        out.push_str("Physical Devices: (none)\n");
    } else {
        out.push_str("Physical Devices:\n");
        for dev in &status.physical_devices {
            let state = match dev.state {
                PhysicalDeviceState::Grabbed => "grabbed",
                PhysicalDeviceState::Released => "released",
                PhysicalDeviceState::Disconnected => "disconnected",
            };
            out.push_str(&format!("  - {}: {state}\n", dev.id));
        }
    }

    if !status.pending_todos.is_empty() {
        out.push_str(&format!(
            "[INCOMPLETE] {} incomplete mapping(s):\n",
            status.pending_todos.len()
        ));
        for todo in &status.pending_todos {
            out.push_str(&format!("  - [{}] {}", todo.location, todo.action));
            if let Some(ref note) = todo.note {
                out.push_str(&format!(" ({note})"));
            }
            out.push('\n');
        }
    }

    out
}

pub fn run_todo(config_dir: &Path, profile_filter: Option<&str>) -> Result<String, String> {
    let cfg = ConfigSet::load_from_dir(config_dir).map_err(|e| e.to_string())?;
    let mut out = String::new();
    let mut total = 0usize;

    let profiles: Vec<_> = match profile_filter {
        Some(name) => {
            let p = cfg
                .profile(name)
                .ok_or_else(|| format!("unknown profile '{name}'"))?;
            vec![p]
        }
        None => cfg.profiles().values().collect(),
    };

    for p in profiles {
        if p.placeholders.is_empty() {
            continue;
        }
        out.push_str(&format!(
            "[INCOMPLETE] profile '{}' ({} incomplete mapping(s)):\n",
            p.name,
            p.placeholders.len()
        ));
        for item in &p.placeholders {
            out.push_str(&format!("  - [{}] {}", item.location_label(), item.action));
            if let Some(ref note) = item.note {
                out.push_str(&format!(" ({note})"));
            }
            out.push('\n');
            total += 1;
        }
    }

    if total == 0 {
        out.push_str("No incomplete mappings.\n");
    }

    Ok(out)
}

pub fn run_check(config_dir: &Path, profile_filter: Option<&str>) -> Result<String, String> {
    let cfg = ConfigSet::load_from_dir(config_dir).map_err(|e| e.to_string())?;
    let mut out = String::new();

    match profile_filter {
        Some(name) => {
            let compiled = cfg.compile_profile(name).map_err(|e| e.to_string())?;
            out.push_str(&format!(
                "OK: profile '{}' compiled cleanly ({} device(s), {} incomplete mapping(s))\n",
                compiled.name,
                compiled.devices().len(),
                compiled.todo_count()
            ));
        }
        None => {
            let total_todos: usize = cfg.profiles().values().map(|p| p.placeholders.len()).sum();
            out.push_str(&format!(
                "OK: {} device(s), {} profile(s) validated and compiled cleanly ({} incomplete mapping(s))\n",
                cfg.devices().len(),
                cfg.profiles().len(),
                total_todos
            ));
        }
    }

    Ok(out)
}
