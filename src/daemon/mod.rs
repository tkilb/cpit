//! Single-threaded Linux `epoll` daemon event loop.
//!
//! Multiplexes physical `evdev` FDs, `/dev/input` hotplug FD, `timerfd`,
//! `inotify` config watcher FD, and Unix socket IPC FD with zero locks and
//! zero heap allocations on the input hot path.

#![allow(unsafe_code)]

pub mod hot_reload;
pub mod state;

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::path::Path;

use crate::config::ConfigSet;
use crate::daemon::state::{DaemonState, LinuxBackend};
use crate::ff::{dup_fd_cloexec, spawn_ff_worker, FfController};
use crate::io::ipc::{default_state_path, InstanceLock, IpcServer};
use crate::io::timer::{LinuxTimerFd, MonotonicClock};
use crate::io::traits::{Clock, ConfigWatcher, EvdevSource, HotplugMonitor, Timer};
use crate::io::udev::LinuxHotplugMonitor;
use crate::io::watcher::LinuxConfigWatcher;
use crate::protocol::IpcRequest;
use crate::telemetry::{spawn_telemetry, TelemetryObserver};
use crate::types::TimestampNs;

const TOKEN_IPC: u64 = 1;
const TOKEN_HOTPLUG: u64 = 2;
const TOKEN_TIMER: u64 = 3;
const TOKEN_WATCHER: u64 = 4;
const TOKEN_DEVICE_BASE: u64 = 1024;

struct Epoll {
    fd: OwnedFd,
}

impl Epoll {
    fn new() -> io::Result<Self> {
        // SAFETY: `epoll_create1(EPOLL_CLOEXEC)` returns a new epoll FD or -1.
        let raw = unsafe { libc::epoll_create1(libc::EPOLL_CLOEXEC) };
        if raw < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `raw` is a newly created valid FD.
        Ok(Self {
            fd: unsafe { OwnedFd::from_raw_fd(raw) },
        })
    }

    fn add(&self, fd: RawFd, token: u64) -> io::Result<()> {
        let mut ev = libc::epoll_event {
            events: (libc::EPOLLIN | libc::EPOLLERR | libc::EPOLLHUP) as u32,
            u64: token,
        };
        // SAFETY: `self.fd` is a valid epoll FD and `ev` is a valid pointer.
        let rc = unsafe { libc::epoll_ctl(self.fd.as_raw_fd(), libc::EPOLL_CTL_ADD, fd, &mut ev) };
        if rc < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn del(&self, fd: RawFd) {
        // SAFETY: best-effort removal; closed FDs are automatically removed by kernel.
        unsafe {
            let _ = libc::epoll_ctl(
                self.fd.as_raw_fd(),
                libc::EPOLL_CTL_DEL,
                fd,
                core::ptr::null_mut(),
            );
        }
    }

    fn wait(&self, events: &mut [libc::epoll_event], timeout_ms: i32) -> io::Result<usize> {
        // SAFETY: `events` is a valid mutable slice of `epoll_event`.
        let rc = unsafe {
            libc::epoll_wait(
                self.fd.as_raw_fd(),
                events.as_mut_ptr(),
                events.len() as i32,
                timeout_ms,
            )
        };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                return Ok(0);
            }
            return Err(err);
        }
        Ok(rc as usize)
    }
}

/// Runs the production single-threaded CPit daemon until `cpit stop` is received,
/// writing state telemetry to the default `$XDG_RUNTIME_DIR/cpit/state.json`.
pub fn run_daemon(config_dir: &Path, socket_path: &Path, lock_path: &Path) -> io::Result<()> {
    let state_path = default_state_path();
    run_daemon_with_state(config_dir, socket_path, lock_path, Some(&state_path))
}

/// Runs the production single-threaded CPit daemon with an explicit state telemetry file path.
pub fn run_daemon_with_state(
    config_dir: &Path,
    socket_path: &Path,
    lock_path: &Path,
    state_path: Option<&Path>,
) -> io::Result<()> {
    let _lock = InstanceLock::acquire(lock_path)?;
    let ipc = IpcServer::bind(socket_path)?;
    let mut hotplug = LinuxHotplugMonitor::new()?;
    let mut timer = LinuxTimerFd::new()?;
    let mut watcher = LinuxConfigWatcher::new(config_dir)?;
    let clock = MonotonicClock;

    let initial_config = ConfigSet::load_from_dir(config_dir)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;

    let (observer, telemetry) = spawn_telemetry(state_path.map(Path::to_path_buf))?;
    let ff = spawn_ff_worker()?;
    let backend = LinuxBackend::new(config_dir);
    let mut state = DaemonState::new(backend, initial_config, observer);

    if let Ok(hw) = hotplug.enumerate() {
        state.sync_hardware(hw);
    }
    telemetry.sync_status(state.status());
    sync_ff_routes(&state, &ff);

    let epoll = Epoll::new()?;
    epoll.add(ipc.raw_fd(), TOKEN_IPC)?;
    epoll.add(hotplug.raw_fd(), TOKEN_HOTPLUG)?;
    epoll.add(timer.raw_fd(), TOKEN_TIMER)?;
    epoll.add(watcher.raw_fd(), TOKEN_WATCHER)?;

    let mut registered_device_fds: Vec<RawFd> = Vec::new();
    let mut last_fd_gen = state.fd_generation();
    let mut armed_deadline: Option<TimestampNs> = None;
    let mut epoll_events = [libc::epoll_event { events: 0, u64: 0 }; 32];

    while !state.stop_requested() {
        // Sync active physical device FDs into epoll only when devices changed (cold path).
        if state.fd_generation() != last_fd_gen {
            for fd in registered_device_fds.drain(..) {
                epoll.del(fd);
            }
            for (idx, slot) in state.physical_devices().iter().enumerate() {
                if let Some(active) = slot {
                    let fd = active.source.raw_fd();
                    if epoll.add(fd, TOKEN_DEVICE_BASE + (idx as u64)).is_ok() {
                        registered_device_fds.push(fd);
                    }
                }
            }
            last_fd_gen = state.fd_generation();
        }

        // Arm or disarm timerfd if next deadline changed.
        let desired_deadline = state.next_deadline();
        if desired_deadline != armed_deadline {
            timer.arm(desired_deadline)?;
            armed_deadline = desired_deadline;
        }

        let ready = epoll.wait(&mut epoll_events, -1)?;
        let now_ns = clock.now_ns();

        for ev in &epoll_events[..ready] {
            let token = ev.u64;
            match token {
                TOKEN_IPC => {
                    while let Some((mut stream, req)) = ipc.accept_request()? {
                        if matches!(req, IpcRequest::Watch) {
                            telemetry.add_watcher(stream);
                            continue;
                        }
                        let should_sync =
                            matches!(req, IpcRequest::SwitchProfile { .. } | IpcRequest::Reload);
                        let should_sync_ff = matches!(
                            req,
                            IpcRequest::SwitchProfile { .. }
                                | IpcRequest::Reload
                                | IpcRequest::Release { .. }
                                | IpcRequest::Grab { .. }
                        );
                        let prev_profile = state.active_profile().name.clone();
                        let resp = state.handle_ipc_at(req, now_ns);
                        let _ = IpcServer::reply(&mut stream, &resp);
                        if should_sync {
                            telemetry.sync_status(state.status());
                        }
                        if should_sync_ff {
                            sync_ff_routes(&state, &ff);
                        }
                        if state.active_profile().name != prev_profile {
                            if let Some(banner) = state.format_todo_banner() {
                                eprint!("{banner}");
                            }
                        }
                    }
                }
                TOKEN_HOTPLUG => {
                    if let Ok(hp_events) = hotplug.poll_events() {
                        let any = !hp_events.is_empty();
                        for hp in hp_events {
                            state.handle_hotplug(hp);
                        }
                        if any {
                            telemetry.sync_status(state.status());
                            sync_ff_routes(&state, &ff);
                        }
                    }
                }
                TOKEN_TIMER => {
                    let _ = timer.drain();
                    armed_deadline = None;
                    if let Some(reload_res) = state.process_tick(now_ns)? {
                        match reload_res {
                            Ok(()) => {
                                telemetry.sync_status(state.status());
                                sync_ff_routes(&state, &ff);
                                if let Some(banner) = state.format_todo_banner() {
                                    eprint!("{banner}");
                                }
                            }
                            Err(e) => {
                                eprintln!("[cpit] hot-reload failed (keeping active profile): {e}");
                            }
                        }
                    }
                }
                TOKEN_WATCHER => {
                    if watcher.poll_changed().unwrap_or(false) {
                        state.notify_config_changed(now_ns);
                    }
                }
                token if token >= TOKEN_DEVICE_BASE => {
                    let device_idx = (token - TOKEN_DEVICE_BASE) as usize;
                    if let Err(e) = state.process_device_events(device_idx, now_ns) {
                        eprintln!("[cpit] device read error on slot {device_idx}: {e}");
                    }
                }
                _ => {}
            }
        }
    }

    ff.shutdown();
    telemetry.shutdown();
    Ok(())
}

fn sync_ff_routes(state: &DaemonState<LinuxBackend, TelemetryObserver>, ff: &FfController) {
    let (vdev_raws, phys_raw) = state.ff_routing_fds();
    let vdevs = vdev_raws
        .into_iter()
        .filter_map(|(kind, fd)| dup_fd_cloexec(fd).ok().map(|dup| (kind, dup)))
        .collect();
    let phys = phys_raw.and_then(|fd| dup_fd_cloexec(fd).ok());
    ff.update_routes(vdevs, phys);
}
