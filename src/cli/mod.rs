//! Command-line interface (`clap`) for the single `cpit` binary.

pub mod launch;

use std::io::{self, Write};
use std::path::{Path, PathBuf};

use clap::{Parser, Subcommand, ValueEnum};

use crate::cli::launch::run_launch;
use crate::config::{default_config_dir, ConfigSet};
use crate::daemon::run_daemon_with_state;
use crate::io::ipc::{default_lock_path, default_socket_path, default_state_path, IpcClient};
use crate::protocol::{
    read_frame, DaemonStatus, IpcRequest, IpcResponse, PhysicalDeviceState, TelemetryEvent,
    TelemetrySnapshot,
};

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

    /// Override state telemetry JSON file path (defaults to $XDG_RUNTIME_DIR/cpit/state.json).
    #[arg(long, global = true)]
    pub state_file: Option<PathBuf>,

    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, ValueEnum)]
pub enum HoldState {
    On,
    Off,
}

#[derive(Debug, Subcommand)]
pub enum LedCommands {
    /// Set a physical device sysfs LED brightness (overrides YAML bindings until cleared or profile exit).
    Set {
        /// LED target in `<device_id>.<led_name>` format (e.g. `orion2.a-a`, `orion2.backlight`).
        target: String,
        /// Brightness integer (`0..=max_brightness`, clamped to device maximum).
        value: u32,
        /// Optional override timeout in milliseconds (`1..=3600000`).
        #[arg(long)]
        ttl_ms: Option<u32>,
    },
    /// Clear a companion override on an LED, restoring its YAML binding (or `0` if unbound).
    Clear {
        /// LED target in `<device_id>.<led_name>` format (e.g. `orion2.a-a`).
        target: String,
    },
    /// List discovered sysfs LEDs on all (or one named) connected physical devices.
    List {
        /// Optional configured device ID filter (e.g. `orion2`).
        device: Option<String>,
    },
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

    /// List available profiles configured on the running daemon.
    Profiles,

    /// Manually trigger a fail-safe hot-reload of the active profile.
    Reload,

    /// Release EVIOCGRAB on all or one named physical device while keeping virtual devices alive.
    Release { device: Option<String> },

    /// Re-acquire EVIOCGRAB and resume routing on all or one named physical device.
    #[command(visible_alias = "resume")]
    Grab { device: Option<String> },

    /// Pulse a virtual key or button target (e.g. `key:KEY_V`, `joy_btn:1`) for companion tools.
    Tap {
        /// Prefixed virtual output target (e.g. `key:KEY_V`, `joy_btn:1`, `gamepad_btn:A`).
        target: String,
        /// Pulse duration in milliseconds (1..=5000).
        #[arg(long, default_value_t = 50)]
        ms: u32,
    },

    /// Press-hold (`on`) or release (`off`) a virtual key or button target for companion tools.
    Hold {
        /// Prefixed virtual output target (e.g. `key:KEY_X`).
        target: String,
        /// Desired hold state (`on` or `off`).
        state: HoldState,
    },

    /// Apply a temporary additive offset (`-2.0..=2.0`) to a virtual axis with a deadman TTL.
    AxisOffset {
        /// Prefixed virtual axis target (e.g. `joy_axis:ABS_Y`, `gamepad_axis:ABS_Y`).
        target: String,
        /// Normalized signed offset in `-2.0..=2.0` (`0.0` clears immediately).
        #[arg(allow_hyphen_values = true)]
        offset: f32,
        /// Deadman timeout in milliseconds (`0` clears immediately, `1..=5000`).
        #[arg(long, default_value_t = 250)]
        ttl_ms: u32,
    },

    /// Control or inspect physical device sysfs LEDs (`set`, `clear`, `list`).
    Led {
        #[command(subcommand)]
        action: LedCommands,
    },

    /// Show daemon status, active profile, virtual devices, physical device states, and pending TODOs.
    Status,

    /// List all incomplete mappings / unmapped placeholders across one or all profiles.
    #[command(visible_alias = "incomplete")]
    Todo { profile: Option<String> },

    /// Stream live daemon state transitions (profile, layers, toggles, device grab state).
    Watch {
        /// Emit one compact JSON snapshot object per line (NDJSON) for scripts/Waybar.
        #[arg(long)]
        json: bool,
    },

    /// Validate YAML configs and dry-run compile all (or one named) profile.
    Check { profile: Option<String> },

    /// Cleanly shut down the running daemon.
    Stop,
}

/// Executes the parsed CLI and returns the desired process exit code.
pub fn execute(cli: Cli) -> i32 {
    let config_dir = cli.config_dir.unwrap_or_else(default_config_dir);
    let socket_path = cli.socket.unwrap_or_else(default_socket_path);
    let lock_path = cli.lock.unwrap_or_else(default_lock_path);
    let state_path = cli.state_file.unwrap_or_else(default_state_path);

    match cli.command {
        Commands::Daemon => {
            match run_daemon_with_state(&config_dir, &socket_path, &lock_path, Some(&state_path)) {
                Ok(()) => 0,
                Err(e) => {
                    eprintln!("[cpit] daemon error: {e}");
                    1
                }
            }
        }
        Commands::Launch {
            no_revert,
            profile,
            command,
        } => match run_launch(
            &config_dir,
            &socket_path,
            &lock_path,
            &state_path,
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
        Commands::Profiles => match IpcClient::send(&socket_path, &IpcRequest::ListProfiles) {
            Ok(IpcResponse::Profiles {
                active_profile,
                profiles,
            }) => {
                println!("Active: {active_profile}");
                for name in profiles {
                    let marker = if name == active_profile { "*" } else { " " };
                    println!("{marker} {name}");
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
        },
        Commands::Reload => send_simple(&socket_path, &IpcRequest::Reload),
        Commands::Release { device } => send_simple(&socket_path, &IpcRequest::Release { device }),
        Commands::Grab { device } => send_simple(&socket_path, &IpcRequest::Grab { device }),
        Commands::Tap { target, ms } => send_simple(
            &socket_path,
            &IpcRequest::Tap {
                target,
                duration_ms: ms,
            },
        ),
        Commands::Hold { target, state } => send_simple(
            &socket_path,
            &IpcRequest::Hold {
                target,
                active: matches!(state, HoldState::On),
            },
        ),
        Commands::AxisOffset {
            target,
            offset,
            ttl_ms,
        } => send_simple(
            &socket_path,
            &IpcRequest::AxisOffset {
                target,
                offset,
                ttl_ms,
            },
        ),
        Commands::Led { action } => match action {
            LedCommands::Set {
                target,
                value,
                ttl_ms,
            } => send_simple(
                &socket_path,
                &IpcRequest::LedSet {
                    target,
                    value,
                    ttl_ms,
                },
            ),
            LedCommands::Clear { target } => {
                send_simple(&socket_path, &IpcRequest::LedClear { target })
            }
            LedCommands::List { device } => {
                match IpcClient::send(&socket_path, &IpcRequest::LedList { device }) {
                    Ok(IpcResponse::Leds { leds }) => {
                        if leds.is_empty() {
                            println!("No sysfs LEDs discovered on connected configured devices.");
                        } else {
                            for entry in leds {
                                let cur = entry
                                    .current_value
                                    .map_or_else(|| "-".to_string(), |v| v.to_string());
                                let ov = if entry.overridden { " [override]" } else { "" };
                                println!(
                                    "{:<24} max={:<4} cur={}{}",
                                    entry.target, entry.max_brightness, cur, ov
                                );
                            }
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
        },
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
        Commands::Watch { json } => run_watch(&socket_path, json),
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

pub fn format_watch_line(snapshot: &TelemetrySnapshot) -> String {
    match &snapshot.last_event {
        Some(TelemetryEvent::Snapshot) | None => {
            let layers = if snapshot.layers.is_empty() {
                "-".to_string()
            } else {
                snapshot
                    .layers
                    .iter()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(",")
            };
            format!("[snapshot] profile={} layers={layers}", snapshot.profile)
        }
        Some(TelemetryEvent::ProfileChanged { name }) => format!("[profile] {name}"),
        Some(TelemetryEvent::ToggleChanged { name, active }) => {
            let state = if *active { "on" } else { "off" };
            format!("[toggle] {name}: {state}")
        }
        Some(TelemetryEvent::LayerChanged { name, active }) => {
            let state = if *active { "on" } else { "off" };
            format!("[layer] {name}: {state}")
        }
        Some(TelemetryEvent::Signal { name, active }) => {
            let state = if *active { "on" } else { "off" };
            format!("[signal] {name}: {state}")
        }
        Some(TelemetryEvent::DeviceGrabChanged { device_id, grabbed }) => {
            let state = if *grabbed { "grabbed" } else { "released" };
            format!("[device] {device_id}: {state}")
        }
        Some(TelemetryEvent::DevicesSynced) => {
            let devs: Vec<String> = snapshot
                .devices
                .iter()
                .map(|(id, st)| {
                    let s = match st {
                        PhysicalDeviceState::Grabbed => "grabbed",
                        PhysicalDeviceState::Released => "released",
                        PhysicalDeviceState::Disconnected => "disconnected",
                    };
                    format!("{id}={s}")
                })
                .collect();
            format!(
                "[devices] profile={} [{}]",
                snapshot.profile,
                devs.join(", ")
            )
        }
    }
}

fn run_watch(socket_path: &Path, json: bool) -> i32 {
    let mut stream = match IpcClient::connect_watch(socket_path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!(
                "[cpit] daemon not reachable ({}): {e}",
                socket_path.display()
            );
            return 1;
        }
    };

    let stdout = io::stdout();
    let mut out = stdout.lock();
    let mut received_any = false;

    loop {
        match read_frame::<_, TelemetrySnapshot>(&mut stream) {
            Ok(snapshot) => {
                received_any = true;
                let line = if json {
                    match serde_json::to_string(&snapshot) {
                        Ok(s) => s,
                        Err(e) => {
                            eprintln!("[cpit] failed to serialize telemetry: {e}");
                            return 1;
                        }
                    }
                } else {
                    format_watch_line(&snapshot)
                };
                if writeln!(out, "{line}").is_err() || out.flush().is_err() {
                    // Downstream pipe (e.g. `head` / Waybar) closed cleanly.
                    return 0;
                }
            }
            Err(e)
                if e.kind() == io::ErrorKind::UnexpectedEof
                    || e.kind() == io::ErrorKind::ConnectionReset =>
            {
                return if received_any { 0 } else { 1 };
            }
            Err(e) => {
                eprintln!("[cpit] watch stream error: {e}");
                return 1;
            }
        }
    }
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
