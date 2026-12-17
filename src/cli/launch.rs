//! Steam `AppId` resolution, daemon auto-start, and passthrough game launch (`cpit launch`).

use std::collections::BTreeSet;
use std::io;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::config::ir::ProfileConfigIr;
use crate::config::ConfigSet;
use crate::io::ipc::IpcClient;
use crate::protocol::{IpcRequest, IpcResponse};

const DAEMON_READY_TIMEOUT: Duration = Duration::from_secs(3);
const DAEMON_POLL_INTERVAL: Duration = Duration::from_millis(25);

/// Extracts a Steam App ID from passthrough command arguments (`AppId=<id>`)
/// with fallback to `SteamAppId` (or `STEAM_COMPAT_APP_ID`) environment variable.
pub fn resolve_steam_app_id(
    command_args: &[String],
    steam_app_id_env: Option<&str>,
) -> Option<u32> {
    // 1. Check passthrough args for `AppId=<id>` (case-insensitive prefix).
    for arg in command_args {
        if let Some(rest) = arg
            .strip_prefix("AppId=")
            .or_else(|| arg.strip_prefix("appid="))
        {
            if let Ok(id) = rest.parse::<u32>() {
                return Some(id);
            }
        }
    }

    // 2. Fallback to environment variable.
    if let Some(env_val) = steam_app_id_env {
        if let Ok(id) = env_val.trim().parse::<u32>() {
            return Some(id);
        }
    }

    None
}

/// Ensures `cpit daemon` is running and responding to `Ping` on `socket_path`.
///
/// If not already running, spawns `current_exe() daemon` in the background and
/// waits up to 3 seconds for socket readiness.
pub fn ensure_daemon_running(
    config_dir: &Path,
    socket_path: &Path,
    lock_path: &Path,
    state_path: &Path,
) -> io::Result<()> {
    if is_daemon_alive(socket_path) {
        return Ok(());
    }

    let exe = std::env::current_exe()?;
    let mut child = Command::new(exe)
        .arg("--config-dir")
        .arg(config_dir)
        .arg("--socket")
        .arg(socket_path)
        .arg("--lock")
        .arg(lock_path)
        .arg("--state-file")
        .arg(state_path)
        .arg("daemon")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;

    let start = Instant::now();
    while start.elapsed() < DAEMON_READY_TIMEOUT {
        if is_daemon_alive(socket_path) {
            return Ok(());
        }
        // Check if the spawned daemon exited early (e.g. another instance won the lock race).
        if let Some(_status) = child.try_wait()? {
            if is_daemon_alive(socket_path) {
                return Ok(());
            }
            return Err(io::Error::other("cpit daemon exited before becoming ready"));
        }
        thread::sleep(DAEMON_POLL_INTERVAL);
    }

    Err(io::Error::new(
        io::ErrorKind::TimedOut,
        format!(
            "timed out waiting for cpit daemon socket '{}'",
            socket_path.display()
        ),
    ))
}

fn is_daemon_alive(socket_path: &Path) -> bool {
    matches!(
        IpcClient::send(socket_path, &IpcRequest::Ping),
        Ok(IpcResponse::Ok { .. })
    )
}

/// Runs `cpit launch`: resolves profile, auto-starts daemon, switches profile,
/// executes passthrough command, and reverts to `idle` on exit (unless `no_revert`).
pub fn run_launch(
    config_dir: &Path,
    socket_path: &Path,
    lock_path: &Path,
    state_path: &Path,
    explicit_profile: Option<&str>,
    no_revert: bool,
    command: &[String],
) -> Result<i32, String> {
    if command.is_empty() {
        return Err(
            "cpit launch requires a command to execute (e.g. `cpit launch -- %command%`)".into(),
        );
    }

    let config = ConfigSet::load_from_dir(config_dir).map_err(|e| e.to_string())?;

    let target_profile: Option<String> = if let Some(name) = explicit_profile {
        if name != "idle" && config.profile(name).is_none() {
            return Err(format!("unknown profile '{name}'"));
        }
        Some(name.to_string())
    } else {
        let env_id = std::env::var("SteamAppId")
            .ok()
            .or_else(|| std::env::var("STEAM_COMPAT_APP_ID").ok());
        resolve_steam_app_id(command, env_id.as_deref())
            .and_then(|app_id| config.profile_for_steam_app(app_id))
            .map(|p| p.name.clone())
    };

    let switched = if let Some(ref profile_name) = target_profile {
        ensure_daemon_running(config_dir, socket_path, lock_path, state_path)
            .map_err(|e| format!("failed to start cpit daemon: {e}"))?;
        match IpcClient::send(
            socket_path,
            &IpcRequest::SwitchProfile {
                name: profile_name.clone(),
            },
        ) {
            Ok(IpcResponse::Ok { .. }) => true,
            Ok(IpcResponse::Error { message }) => {
                return Err(format!(
                    "daemon failed to switch to profile '{profile_name}': {message}"
                ));
            }
            Ok(other) => {
                return Err(format!("unexpected daemon response: {other:?}"));
            }
            Err(e) => {
                return Err(format!("IPC error switching profile: {e}"));
            }
        }
    } else {
        false
    };

    let mut child_cmd = Command::new(&command[0]);
    child_cmd.args(&command[1..]);

    let mut companions: Vec<Child> = Vec::new();
    if let Some(ref profile_name) = target_profile {
        if let Some(profile_ir) = config.profile(profile_name) {
            let existing = std::env::var("SDL_GAMECONTROLLER_IGNORE_DEVICES").ok();
            if let Some(ignore_val) =
                build_sdl_ignore_devices(&config, profile_ir, existing.as_deref())
            {
                child_cmd.env("SDL_GAMECONTROLLER_IGNORE_DEVICES", ignore_val);
            }
            for argv in &profile_ir.companions {
                let expanded: Vec<String> = argv.iter().map(|a| expand_tilde(a)).collect();
                match Command::new(&expanded[0])
                    .args(&expanded[1..])
                    .env("CPIT_SOCKET", socket_path)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::inherit())
                    .spawn()
                {
                    Ok(child) => companions.push(child),
                    Err(e) => {
                        eprintln!(
                            "[cpit] warning: failed to start companion '{}': {e}",
                            expanded[0]
                        );
                    }
                }
            }
        }
    }

    let status = child_cmd
        .status()
        .map_err(|e| format!("failed to execute '{}': {e}", command[0]));

    if !no_revert {
        for mut comp in companions {
            terminate_companion(&mut comp);
        }
    }

    if switched && !no_revert {
        let _ = IpcClient::send(
            socket_path,
            &IpcRequest::SwitchProfile {
                name: "idle".into(),
            },
        );
    }

    Ok(status?.code().unwrap_or(1))
}

/// Sends `SIGTERM` to a companion process and waits briefly for a graceful exit
/// before falling back to `SIGKILL`.
#[allow(unsafe_code)]
fn terminate_companion(child: &mut Child) {
    let pid = child.id() as libc::pid_t;
    // SAFETY: sending `SIGTERM` to a child process spawned and owned by this process.
    let _ = unsafe { libc::kill(pid, libc::SIGTERM) };
    let deadline = Instant::now() + Duration::from_millis(200);
    while Instant::now() < deadline {
        if let Ok(Some(_)) = child.try_wait() {
            return;
        }
        thread::sleep(Duration::from_millis(10));
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn expand_tilde(arg: &str) -> String {
    if let Some(rest) = arg.strip_prefix("~/") {
        if let Ok(home) = std::env::var("HOME") {
            if !home.is_empty() {
                return format!("{home}/{rest}");
            }
        }
    }
    arg.to_string()
}

/// Builds a comma-separated `SDL_GAMECONTROLLER_IGNORE_DEVICES` value (`0xVVVV/0xPPPP`)
/// for all grabbed physical devices referenced by `profile`, preserving any pre-existing entries.
pub fn build_sdl_ignore_devices(
    config: &ConfigSet,
    profile: &ProfileConfigIr,
    existing: Option<&str>,
) -> Option<String> {
    let mut entries: Vec<String> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();

    if let Some(prev) = existing {
        for part in prev.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            let owned = part.to_string();
            if seen.insert(owned.to_ascii_lowercase()) {
                entries.push(owned);
            }
        }
    }

    let mut device_ids: BTreeSet<&str> = BTreeSet::new();
    for mapping in &profile.mappings {
        for input in &mapping.inputs {
            device_ids.insert(input.device_id.as_str());
        }
    }

    for dev_id in device_ids {
        let Some(dev_cfg) = config.device(dev_id) else {
            continue;
        };
        let effective_grab = profile
            .device_overrides
            .get(dev_id)
            .and_then(|ov| ov.grab)
            .unwrap_or(dev_cfg.grab);
        if !effective_grab {
            continue;
        }
        if let (Some(vendor), Some(product)) = (dev_cfg.matcher.vendor, dev_cfg.matcher.product) {
            let token = format!("0x{vendor:04x}/0x{product:04x}");
            if seen.insert(token.clone()) {
                entries.push(token);
            }
        }
    }

    if entries.is_empty() {
        None
    } else {
        Some(entries.join(","))
    }
}
