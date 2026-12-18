//! Core single-threaded daemon state machine: active profile, virtual device
//! diffing, physical device lifecycle (`grab`/`release`/hotplug), and hot-path
//! event routing with zero locks and zero heap allocations.

use std::collections::BTreeMap;
use std::io;
use std::os::fd::RawFd;
use std::path::{Path, PathBuf};

use crate::compiler::CompiledProfile;
use crate::config::ir::LedBindingIr;
use crate::config::validate::ConfigError;
use crate::config::yaml::parse_target_str;
use crate::config::ConfigSet;
use crate::event_codes::{ABS_COUNT, EV_ABS, EV_KEY, EV_SYN, SYN_DROPPED};
use crate::ff::DEFAULT_FF_EFFECTS_MAX;
use crate::io::evdev::LinuxEvdev;
use crate::io::traits::{EvdevSource, HotplugEvent, OpenMode, PhysicalDeviceInfo, UinputSink};
use crate::io::uinput::{LinuxUinput, VirtualDeviceDescriptor};
use crate::io::watcher::{ReloadDebouncer, DEFAULT_DEBOUNCE_NS};
use crate::protocol::{
    DaemonStatus, DeviceStatusEntry, IpcRequest, IpcResponse, PhysicalDeviceState, TodoEntry,
    MAX_IPC_AXIS_TTL_MS, MAX_IPC_TAP_MS,
};
use crate::types::{
    InputEvent, OutBuf, OutputEvent, OutputTarget, StateEvent, StateObserver, TimestampNs,
    VirtualDeviceKind,
};

const ALL_VDEVICES: [VirtualDeviceKind; 4] = [
    VirtualDeviceKind::VKeyboard,
    VirtualDeviceKind::VMouse,
    VirtualDeviceKind::VJoystick,
    VirtualDeviceKind::VGamepad,
];

/// Factory trait decoupling `DaemonState` from Linux syscalls so the entire
/// daemon state machine can be tested deterministically with fake I/O.
pub trait DaemonBackend {
    type Evdev: EvdevSource;
    type Uinput: UinputSink;

    fn open_evdev(&mut self, path: &Path, mode: OpenMode, grab: bool) -> io::Result<Self::Evdev>;

    fn create_uinput(
        &mut self,
        kind: VirtualDeviceKind,
        ff_effects_max: u32,
    ) -> io::Result<Self::Uinput>;

    fn load_config(&mut self) -> Result<ConfigSet, ConfigError>;
}

/// Production Linux backend backed by real `evdev`, `uinput`, and `~/.config/cpit/`.
#[derive(Clone, Debug)]
pub struct LinuxBackend {
    pub config_dir: PathBuf,
}

impl LinuxBackend {
    pub fn new(config_dir: impl Into<PathBuf>) -> Self {
        Self {
            config_dir: config_dir.into(),
        }
    }
}

impl DaemonBackend for LinuxBackend {
    type Evdev = LinuxEvdev;
    type Uinput = LinuxUinput;

    fn open_evdev(&mut self, path: &Path, mode: OpenMode, grab: bool) -> io::Result<Self::Evdev> {
        LinuxEvdev::open(path, mode, grab)
    }

    fn create_uinput(
        &mut self,
        kind: VirtualDeviceKind,
        ff_effects_max: u32,
    ) -> io::Result<Self::Uinput> {
        LinuxUinput::create(kind, ff_effects_max)
    }

    fn load_config(&mut self) -> Result<ConfigSet, ConfigError> {
        ConfigSet::load_from_dir(&self.config_dir)
    }
}

/// An open physical `evdev` device attached to a slot in `active_profile`.
#[derive(Debug)]
pub struct ActivePhysicalDevice<E: EvdevSource> {
    pub source: E,
    pub released_by_user: bool,
    pub instance_id: u64,
}

/// Identity key for active Force Feedback routes (prevents redundant resets when
/// unrelated devices hotplug or release, even if the kernel reuses `RawFd` numbers).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FfRouteKey {
    pub vdevs: Vec<(VirtualDeviceKind, RawFd, u64)>,
    pub phys: Option<(RawFd, u64)>,
}

/// Single-owner hot-path + cold-path daemon state machine.
pub struct DaemonState<B: DaemonBackend, O: StateObserver> {
    pub(crate) backend: B,
    pub(crate) config: ConfigSet,
    pub(crate) active_profile: CompiledProfile,
    pub(crate) virtual_devices: [Option<B::Uinput>; 4],
    vdev_instance_ids: [u64; 4],
    pub(crate) physical_devices: Vec<Option<ActivePhysicalDevice<B::Evdev>>>,
    pub(crate) known_hardware: Vec<PhysicalDeviceInfo>,
    pub(crate) debouncer: ReloadDebouncer,
    pub(crate) observer: O,
    pub(crate) stop_requested: bool,
    /// Reusable hot-path stack buffers (zero heap allocations in `process_device_events`).
    event_buf: [InputEvent; 64],
    out_buf: OutBuf<64>,
    /// Cold-path IPC-injected timed taps (`(target, release_deadline_ns)`).
    ipc_taps: Vec<(OutputTarget, TimestampNs)>,
    /// Cold-path IPC-injected held button/key targets.
    ipc_holds: Vec<OutputTarget>,
    /// Most recent physical/profile base `EV_ABS` value per `(VirtualDeviceKind, abs_code)`.
    last_axis_base: [[i32; ABS_COUNT]; 4],
    /// Active IPC additive `EV_ABS` offset per `(VirtualDeviceKind, abs_code)`.
    ipc_axis_offsets: [[i32; ABS_COUNT]; 4],
    /// Deadman TTL deadlines for active IPC axis offsets (`(target, expiry_deadline_ns)`).
    ipc_axis_deadlines: Vec<(OutputTarget, TimestampNs)>,
    /// Incremented whenever the set of active physical device FDs changes, so the
    /// `epoll` loop knows to sync its registered device FDs.
    fd_generation: u64,
    /// Monotonic counter assigning unique instance IDs to opened physical/virtual FDs.
    next_instance_id: u64,
}

impl<B: DaemonBackend, O: StateObserver> DaemonState<B, O> {
    pub fn new(backend: B, config: ConfigSet, observer: O) -> Self {
        Self {
            backend,
            config,
            active_profile: CompiledProfile::idle(),
            virtual_devices: [None, None, None, None],
            vdev_instance_ids: [0; 4],
            physical_devices: Vec::new(),
            known_hardware: Vec::new(),
            debouncer: ReloadDebouncer::new(DEFAULT_DEBOUNCE_NS),
            observer,
            stop_requested: false,
            event_buf: [InputEvent::new(0, 0, 0); 64],
            out_buf: OutBuf::new(),
            ipc_taps: Vec::new(),
            ipc_holds: Vec::new(),
            last_axis_base: [[0; ABS_COUNT]; 4],
            ipc_axis_offsets: [[0; ABS_COUNT]; 4],
            ipc_axis_deadlines: Vec::new(),
            fd_generation: 0,
            next_instance_id: 1,
        }
    }

    pub fn with_debounce_ns(mut self, debounce_ns: u64) -> Self {
        self.debouncer = ReloadDebouncer::new(debounce_ns);
        self
    }

    #[inline]
    pub fn backend(&self) -> &B {
        &self.backend
    }

    #[inline]
    pub fn backend_mut(&mut self) -> &mut B {
        &mut self.backend
    }

    #[inline]
    pub fn observer(&self) -> &O {
        &self.observer
    }

    #[inline]
    pub fn active_profile(&self) -> &CompiledProfile {
        &self.active_profile
    }

    #[inline]
    pub fn config(&self) -> &ConfigSet {
        &self.config
    }

    #[inline]
    pub fn virtual_device(&self, kind: VirtualDeviceKind) -> Option<&B::Uinput> {
        self.virtual_devices[kind as usize].as_ref()
    }

    #[inline]
    pub fn physical_devices(&self) -> &[Option<ActivePhysicalDevice<B::Evdev>>] {
        &self.physical_devices
    }

    #[inline]
    pub fn stop_requested(&self) -> bool {
        self.stop_requested
    }

    #[inline]
    pub fn fd_generation(&self) -> u64 {
        self.fd_generation
    }

    /// Replaces the known hardware inventory (typically from startup enumeration)
    /// and attaches any devices matching the active profile.
    pub fn sync_hardware(&mut self, devices: Vec<PhysicalDeviceInfo>) {
        self.known_hardware = devices;
        self.attach_matching_devices();
    }

    /// Processes a live hotplug connect or disconnect event.
    pub fn handle_hotplug(&mut self, event: HotplugEvent) {
        match event {
            HotplugEvent::Added(info) => {
                if let Some(existing) = self.known_hardware.iter_mut().find(|d| d.path == info.path)
                {
                    *existing = info;
                } else {
                    self.known_hardware.push(info);
                }
                self.attach_matching_devices();
            }
            HotplugEvent::Removed(path) => {
                self.known_hardware.retain(|d| d.path != path);
                let mut detached_any = false;
                for idx in 0..self.physical_devices.len() {
                    let matches_path = self.physical_devices[idx]
                        .as_ref()
                        .is_some_and(|d| d.source.device_info().path == path);
                    if matches_path {
                        self.out_buf.clear();
                        let vdevs = &mut self.virtual_devices;
                        self.active_profile.reset_device_streaming(
                            idx,
                            &mut self.out_buf,
                            &mut self.observer,
                            |buf| {
                                let _ = flush_buf_to_vdevs(vdevs, buf);
                            },
                        );
                        let _ = self.flush_out_buf();
                        self.physical_devices[idx] = None;
                        detached_any = true;
                    }
                }
                if detached_any {
                    self.fd_generation = self.fd_generation.wrapping_add(1);
                }
            }
        }
    }

    /// Switches to `name` (`"idle"` or any configured profile).
    ///
    /// Guarantees:
    /// 1. Clears all held virtual outputs before detaching.
    /// 2. Diffs virtual devices (unchanged V-Devices remain open).
    /// 3. Closes old physical FDs (releasing `EVIOCGRAB`) and opens matching ones.
    pub fn switch_profile(&mut self, name: &str) -> Result<(), String> {
        let next_profile = self
            .config
            .compile_profile(name)
            .map_err(|e| e.to_string())?;
        self.install_compiled_profile(next_profile)
    }

    /// Detaches a physical device slot immediately (e.g. on `ENODEV`, `EPOLLERR`,
    /// or `EPOLLHUP`), clearing all held outputs from that device and advancing
    /// `fd_generation` so `epoll` removes the dead FD.
    pub fn detach_device(&mut self, device_idx: usize) {
        if self
            .physical_devices
            .get(device_idx)
            .and_then(|s| s.as_ref())
            .is_none()
        {
            return;
        }
        self.out_buf.clear();
        let vdevs = &mut self.virtual_devices;
        self.active_profile.reset_device_streaming(
            device_idx,
            &mut self.out_buf,
            &mut self.observer,
            |buf| {
                let _ = flush_buf_to_vdevs(vdevs, buf);
            },
        );
        let _ = self.flush_out_buf();
        self.physical_devices[device_idx] = None;
        self.fd_generation = self.fd_generation.wrapping_add(1);
    }

    /// Installs an already-compiled profile, performing output clearing, V-Device
    /// diffing, and physical device re-attachment.
    ///
    /// Transactionally creates new virtual devices before tearing down active
    /// physical device slots so a `create_uinput` failure can never leave
    /// `physical_devices.len()` out of sync with `active_profile.devices().len()`.
    pub(crate) fn install_compiled_profile(
        &mut self,
        next_profile: CompiledProfile,
    ) -> Result<(), String> {
        // 1. Clear all held virtual outputs on currently active virtual devices.
        self.clear_all_outputs();

        // 2. Stage newly enabled V-Devices first so an early creation failure leaves
        //    existing virtual devices, physical devices, and active_profile intact.
        let profile_has_ff = next_profile.has_ff_target();
        let mut staged_new: [Option<B::Uinput>; 4] = [None, None, None, None];
        for kind in ALL_VDEVICES {
            let want = next_profile.virtual_devices.is_enabled(kind);
            let want_ff = profile_has_ff
                && matches!(
                    kind,
                    VirtualDeviceKind::VJoystick | VirtualDeviceKind::VGamepad
                );
            let ff_effects_max = if want_ff { DEFAULT_FF_EFFECTS_MAX } else { 0 };
            if want && self.virtual_devices[kind as usize].is_none() {
                let dev = self
                    .backend
                    .create_uinput(kind, ff_effects_max)
                    .map_err(|e| format!("failed to create {kind:?}: {e}"))?;
                staged_new[kind as usize] = Some(dev);
            }
        }

        // 3. Apply V-Device diff (including FF capability recreates and removals).
        for kind in ALL_VDEVICES {
            let idx = kind as usize;
            let want = next_profile.virtual_devices.is_enabled(kind);
            let want_ff = profile_has_ff
                && matches!(
                    kind,
                    VirtualDeviceKind::VJoystick | VirtualDeviceKind::VGamepad
                );
            let ff_effects_max = if want_ff { DEFAULT_FF_EFFECTS_MAX } else { 0 };
            if let Some(dev) = staged_new[idx].take() {
                self.virtual_devices[idx] = Some(dev);
                self.vdev_instance_ids[idx] = self.alloc_instance_id();
                continue;
            }
            match (want, self.virtual_devices[idx].as_ref()) {
                (true, Some(existing)) if existing.ff_enabled() != want_ff => {
                    self.virtual_devices[idx] = None;
                    self.vdev_instance_ids[idx] = 0;
                    let dev = self
                        .backend
                        .create_uinput(kind, ff_effects_max)
                        .map_err(|e| format!("failed to create {kind:?}: {e}"))?;
                    self.virtual_devices[idx] = Some(dev);
                    self.vdev_instance_ids[idx] = self.alloc_instance_id();
                }
                (false, Some(_)) => {
                    self.virtual_devices[idx] = None;
                    self.vdev_instance_ids[idx] = 0;
                }
                (true, Some(_)) | (false, None) | (true, None) => {
                    // Unchanged: keep existing uinput FD open and undisturbed!
                }
            }
        }

        // 4. Close old physical FDs (releasing EVIOCGRAB automatically), swap in new
        //    compiled profile, and attach matching physical devices.
        if !self.physical_devices.is_empty() {
            self.physical_devices.clear();
            self.fd_generation = self.fd_generation.wrapping_add(1);
        }
        let dev_count = next_profile.devices().len();
        self.active_profile = next_profile;
        self.physical_devices = (0..dev_count).map(|_| None).collect();
        self.attach_matching_devices();

        // 5. Notify telemetry observer.
        self.observer.on_state_event(StateEvent::ProfileChanged {
            name: &self.active_profile.name,
        });

        Ok(())
    }

    /// Releases `EVIOCGRAB` on all (or one named) physical device after clearing
    /// held virtual outputs, keeping active virtual devices alive.
    pub fn release(&mut self, device_id: Option<&str>) -> Result<(), String> {
        if device_id.is_none() {
            self.clear_ipc_outputs();
        }
        let targets = self.resolve_device_indices(device_id)?;
        for idx in targets {
            self.out_buf.clear();
            let vdevs = &mut self.virtual_devices;
            self.active_profile.reset_device_streaming(
                idx,
                &mut self.out_buf,
                &mut self.observer,
                |buf| {
                    let _ = flush_buf_to_vdevs(vdevs, buf);
                },
            );
            let _ = self.flush_out_buf();

            if let Some(active) = self.physical_devices[idx].as_mut() {
                if active.source.is_grabbed() {
                    active
                        .source
                        .set_grab(false)
                        .map_err(|e| format!("failed to release grab: {e}"))?;
                }
                active.released_by_user = true;
                let id = self.active_profile.devices()[idx].id.as_str();
                self.observer.on_state_event(StateEvent::DeviceGrabChanged {
                    device_id: id,
                    grabbed: false,
                });
            }
        }
        Ok(())
    }

    /// Re-acquires `EVIOCGRAB` and resumes routing on all (or one named) physical device.
    pub fn grab(&mut self, device_id: Option<&str>) -> Result<(), String> {
        let targets = self.resolve_device_indices(device_id)?;
        for idx in targets {
            let want_grab = self.active_profile.devices()[idx].grab;
            if let Some(active) = self.physical_devices[idx].as_mut() {
                if want_grab && !active.source.is_grabbed() {
                    active
                        .source
                        .set_grab(true)
                        .map_err(|e| format!("failed to acquire grab: {e}"))?;
                }
                active.released_by_user = false;
                let id = self.active_profile.devices()[idx].id.as_str();
                self.observer.on_state_event(StateEvent::DeviceGrabChanged {
                    device_id: id,
                    grabbed: active.source.is_grabbed(),
                });
            }
        }
        Ok(())
    }

    /// Hot-path input handler for a readable physical device slot.
    ///
    /// Zero heap allocations, zero locks, zero config parsing.
    pub fn process_device_events(
        &mut self,
        device_idx: usize,
        now_ns: TimestampNs,
    ) -> io::Result<()> {
        loop {
            let (read_count, released) = match self.physical_devices.get_mut(device_idx) {
                Some(Some(active)) => match active.source.read_events(&mut self.event_buf) {
                    Ok(n) => (n, active.released_by_user),
                    Err(e) if e.raw_os_error() == Some(libc::ENODEV) => {
                        self.detach_device(device_idx);
                        return Ok(());
                    }
                    Err(e) => return Err(e),
                },
                _ => return Ok(()),
            };
            if read_count == 0 {
                break;
            }
            if released {
                // Drain kernel buffer without emitting virtual outputs while released.
                continue;
            }

            self.out_buf.clear();
            for i in 0..read_count {
                if self.out_buf.remaining() < 16 {
                    self.apply_axis_offsets_to_out_buf();
                    self.flush_out_buf()?;
                }
                let ev = self.event_buf[i];
                if ev.ev_type == EV_SYN && ev.code == SYN_DROPPED {
                    // Kernel event queue overflowed: clear held outputs for this device
                    // so missed release edges can never leave stuck keys.
                    self.apply_axis_offsets_to_out_buf();
                    self.flush_out_buf()?;
                    let vdevs = &mut self.virtual_devices;
                    self.active_profile.reset_device_streaming(
                        device_idx,
                        &mut self.out_buf,
                        &mut self.observer,
                        |buf| {
                            let _ = flush_buf_to_vdevs(vdevs, buf);
                        },
                    );
                    self.flush_out_buf()?;
                    continue;
                }
                self.active_profile.handle_event(
                    device_idx,
                    ev,
                    now_ns,
                    &mut self.out_buf,
                    &mut self.observer,
                );
            }
            self.apply_axis_offsets_to_out_buf();
            self.flush_out_buf()?;
        }
        Ok(())
    }

    /// Marks that `inotify` observed a config file change at `now_ns`.
    #[inline]
    pub fn notify_config_changed(&mut self, now_ns: TimestampNs) {
        self.debouncer.mark_dirty(now_ns);
    }

    /// Advances timer-driven translators, IPC tap/axis-offset releases, and fires a debounced hot-reload if due.
    pub fn process_tick(
        &mut self,
        now_ns: TimestampNs,
    ) -> io::Result<Option<Result<(), ConfigError>>> {
        self.out_buf.clear();
        self.active_profile.handle_tick(now_ns, &mut self.out_buf);
        self.apply_axis_offsets_to_out_buf();

        if !self.ipc_taps.is_empty() {
            let mut i = 0;
            while i < self.ipc_taps.len() {
                if self.ipc_taps[i].1 <= now_ns {
                    let (target, _) = self.ipc_taps.swap_remove(i);
                    if !self.ipc_holds.contains(&target) {
                        self.out_buf.push(target.event(0));
                    }
                } else {
                    i += 1;
                }
            }
        }

        if !self.ipc_axis_deadlines.is_empty() {
            let mut i = 0;
            while i < self.ipc_axis_deadlines.len() {
                if self.ipc_axis_deadlines[i].1 <= now_ns {
                    let (target, _) = self.ipc_axis_deadlines.swap_remove(i);
                    let dev_idx = target.device as usize;
                    let code_idx = target.code as usize;
                    if code_idx < ABS_COUNT {
                        self.ipc_axis_offsets[dev_idx][code_idx] = 0;
                        let base = self.last_axis_base[dev_idx][code_idx];
                        self.out_buf.push(target.event(base));
                    }
                } else {
                    i += 1;
                }
            }
        }

        self.flush_out_buf()?;

        if self.debouncer.take_if_ready(now_ns) {
            return Ok(Some(self.hot_reload()));
        }
        Ok(None)
    }

    /// Returns the earliest deadline needed by timer translators, IPC taps/axis offsets, or the reload debouncer.
    #[inline]
    pub fn next_deadline(&self) -> Option<TimestampNs> {
        let mut earliest = match (
            self.active_profile.next_deadline(),
            self.debouncer.next_deadline(),
        ) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        for &(_, deadline) in &self.ipc_taps {
            earliest = Some(earliest.map_or(deadline, |e| e.min(deadline)));
        }
        for &(_, deadline) in &self.ipc_axis_deadlines {
            earliest = Some(earliest.map_or(deadline, |e| e.min(deadline)));
        }
        earliest
    }

    /// Returns an identity key for the active FF routes so the daemon loop only
    /// resets/updates `cpit-ff` when the FF-enabled V-Devices or physical `ff_target`
    /// actually change.
    pub fn ff_routing_key(&self) -> FfRouteKey {
        let mut vdevs = Vec::new();
        for kind in ALL_VDEVICES {
            let idx = kind as usize;
            if let Some(ref dev) = self.virtual_devices[idx] {
                if dev.ff_enabled() {
                    vdevs.push((kind, dev.raw_fd(), self.vdev_instance_ids[idx]));
                }
            }
        }
        let phys = self
            .active_profile
            .ff_target_device_index()
            .and_then(|idx| {
                self.physical_devices
                    .get(idx)
                    .and_then(|slot| slot.as_ref())
                    .filter(|active| !active.released_by_user)
                    .map(|active| (active.source.raw_fd(), active.instance_id))
            });
        FfRouteKey { vdevs, phys }
    }

    /// Returns the raw FDs of active FF-enabled virtual devices and the active
    /// (connected and not user-released) physical `ff_target` device, if any.
    pub fn ff_routing_fds(&self) -> (Vec<(VirtualDeviceKind, RawFd)>, Option<RawFd>) {
        let key = self.ff_routing_key();
        let vdevs = key.vdevs.into_iter().map(|(k, fd, _)| (k, fd)).collect();
        let phys = key.phys.map(|(fd, _)| fd);
        (vdevs, phys)
    }

    /// Returns the `/dev/input/eventN` path for every configured device currently
    /// connected in `known_hardware`, regardless of active profile or grab state.
    pub fn connected_device_paths(&self) -> BTreeMap<String, PathBuf> {
        let mut out = BTreeMap::new();
        for dev_cfg in self.config.devices() {
            if let Some(hw) = self
                .known_hardware
                .iter()
                .find(|info| info.matches(&dev_cfg.matcher))
            {
                out.insert(dev_cfg.id.clone(), hw.path.clone());
            }
        }
        out
    }

    /// Returns the declarative LED bindings for the currently active profile
    /// (empty when in `idle`).
    pub fn active_led_bindings(&self) -> Vec<LedBindingIr> {
        self.config
            .profile(&self.active_profile.name)
            .map(|p| p.leds.clone())
            .unwrap_or_default()
    }

    /// Builds a `DaemonStatus` snapshot for `cpit status`.
    pub fn status(&self) -> DaemonStatus {
        let mut virtual_devices = Vec::new();
        for kind in ALL_VDEVICES {
            if self.virtual_devices[kind as usize].is_some() {
                virtual_devices.push(VirtualDeviceDescriptor::for_kind(kind, 0).name.to_string());
            }
        }

        let mut physical_devices = Vec::with_capacity(self.active_profile.devices().len());
        for (idx, compiled_dev) in self.active_profile.devices().iter().enumerate() {
            let state = match self.physical_devices.get(idx).and_then(|s| s.as_ref()) {
                None => PhysicalDeviceState::Disconnected,
                Some(active) if active.released_by_user || !active.source.is_grabbed() => {
                    PhysicalDeviceState::Released
                }
                Some(_) => PhysicalDeviceState::Grabbed,
            };
            physical_devices.push(DeviceStatusEntry {
                id: compiled_dev.id.clone(),
                state,
            });
        }

        let pending_todos = self
            .active_profile
            .placeholders()
            .iter()
            .map(|p| TodoEntry {
                action: p.action.clone(),
                location: p.location_label(),
                note: p.note.clone(),
            })
            .collect();

        DaemonStatus {
            active_profile: self.active_profile.name.clone(),
            virtual_devices,
            physical_devices,
            pending_todos,
        }
    }

    /// Executes a single IPC request against the daemon state machine (using timestamp 0).
    pub fn handle_ipc(&mut self, request: IpcRequest) -> IpcResponse {
        self.handle_ipc_at(request, 0)
    }

    /// Executes a single IPC request against the daemon state machine at `now_ns`.
    pub fn handle_ipc_at(&mut self, request: IpcRequest, now_ns: TimestampNs) -> IpcResponse {
        match request {
            IpcRequest::Hello => IpcResponse::Hello {
                protocol_version: crate::protocol::IPC_PROTOCOL_VERSION,
                version: env!("CARGO_PKG_VERSION").to_string(),
            },
            IpcRequest::Ping => IpcResponse::Ok {
                message: Some("pong".into()),
            },
            IpcRequest::Status => IpcResponse::Status(self.status()),
            IpcRequest::ListProfiles => IpcResponse::Profiles {
                active_profile: self.active_profile.name.clone(),
                profiles: self.config.profiles().keys().cloned().collect(),
            },
            IpcRequest::SwitchProfile { name } => match self.switch_profile(&name) {
                Ok(()) => IpcResponse::Ok {
                    message: Some(format!("switched to profile '{name}'")),
                },
                Err(message) => IpcResponse::Error { message },
            },
            IpcRequest::Reload => match self.hot_reload() {
                Ok(()) => IpcResponse::Ok {
                    message: Some(format!("reloaded profile '{}'", self.active_profile.name)),
                },
                Err(e) => IpcResponse::Error {
                    message: e.to_string(),
                },
            },
            IpcRequest::Release { device } => match self.release(device.as_deref()) {
                Ok(()) => IpcResponse::Ok {
                    message: Some("released".into()),
                },
                Err(message) => IpcResponse::Error { message },
            },
            IpcRequest::Grab { device } => match self.grab(device.as_deref()) {
                Ok(()) => IpcResponse::Ok {
                    message: Some("grabbed".into()),
                },
                Err(message) => IpcResponse::Error { message },
            },
            IpcRequest::Tap {
                target,
                duration_ms,
            } => match self.tap_target(&target, duration_ms, now_ns) {
                Ok(()) => IpcResponse::Ok { message: None },
                Err(message) => IpcResponse::Error { message },
            },
            IpcRequest::Hold { target, active } => match self.hold_target(&target, active) {
                Ok(()) => IpcResponse::Ok { message: None },
                Err(message) => IpcResponse::Error { message },
            },
            IpcRequest::AxisOffset {
                target,
                offset,
                ttl_ms,
            } => match self.set_axis_offset(&target, offset, ttl_ms, now_ns) {
                Ok(()) => IpcResponse::Ok { message: None },
                Err(message) => IpcResponse::Error { message },
            },
            IpcRequest::GetAxis { target } => match self.get_axis_base(&target) {
                Ok(value) => IpcResponse::AxisValue { value },
                Err(message) => IpcResponse::Error { message },
            },
            IpcRequest::LedSet { .. }
            | IpcRequest::LedClear { .. }
            | IpcRequest::LedList { .. } => IpcResponse::Error {
                message: "LED control requires a live daemon LED worker".into(),
            },
            IpcRequest::Watch => IpcResponse::Error {
                message: "watch streaming requires a live daemon socket".into(),
            },
            IpcRequest::Stop => {
                let _ = self.switch_profile("idle");
                self.stop_requested = true;
                IpcResponse::Ok {
                    message: Some("stopping daemon".into()),
                }
            }
        }
    }

    /// Presses a virtual button/key target for `duration_ms` and schedules its release via `timerfd`.
    pub fn tap_target(
        &mut self,
        target_spec: &str,
        duration_ms: u32,
        now_ns: TimestampNs,
    ) -> Result<(), String> {
        if duration_ms == 0 || duration_ms > MAX_IPC_TAP_MS {
            return Err(format!(
                "tap duration_ms must be in 1..={MAX_IPC_TAP_MS}, got {duration_ms}"
            ));
        }
        let target = self.resolve_active_button_target(target_spec)?;
        let deadline = now_ns.saturating_add(u64::from(duration_ms) * 1_000_000);

        if let Some((_, existing_deadline)) = self.ipc_taps.iter_mut().find(|(t, _)| *t == target) {
            *existing_deadline = (*existing_deadline).max(deadline);
            return Ok(());
        }

        self.ipc_taps.push((target, deadline));
        if !self.ipc_holds.contains(&target) {
            self.out_buf.clear();
            self.out_buf.push(target.event(1));
            self.flush_out_buf().map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// Press-holds (`active = true`) or releases (`active = false`) a virtual button/key target.
    pub fn hold_target(&mut self, target_spec: &str, active: bool) -> Result<(), String> {
        let target = self.resolve_active_button_target(target_spec)?;
        if active {
            if !self.ipc_holds.contains(&target) {
                self.ipc_holds.push(target);
                self.out_buf.clear();
                self.out_buf.push(target.event(1));
                self.flush_out_buf().map_err(|e| e.to_string())?;
            }
        } else {
            self.ipc_holds.retain(|t| *t != target);
            self.ipc_taps.retain(|(t, _)| *t != target);
            self.out_buf.clear();
            self.out_buf.push(target.event(0));
            self.flush_out_buf().map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// Applies or clears a temporary additive offset on a virtual `EV_ABS` axis.
    ///
    /// Physical axis events remain live and sum with the offset (clamped to
    /// `[DEFAULT_AXIS_MIN, DEFAULT_AXIS_MAX]`). When `ttl_ms` expires—or when
    /// `offset == 0.0` or `ttl_ms == 0`—the axis immediately returns to the
    /// latest physical base value.
    pub fn set_axis_offset(
        &mut self,
        target_spec: &str,
        offset: f32,
        ttl_ms: u32,
        now_ns: TimestampNs,
    ) -> Result<(), String> {
        if !offset.is_finite() || !(-2.0..=2.0).contains(&offset) {
            return Err(format!(
                "axis offset must be finite and in -2.0..=2.0, got {offset}"
            ));
        }
        if ttl_ms > MAX_IPC_AXIS_TTL_MS {
            return Err(format!(
                "axis offset ttl_ms must be in 0..={MAX_IPC_AXIS_TTL_MS}, got {ttl_ms}"
            ));
        }
        let target = self.resolve_active_axis_target(target_spec)?;
        let dev_idx = target.device as usize;
        let code_idx = target.code as usize;
        let (axis_min, axis_max) = VirtualDeviceDescriptor::axis_range(target.device, target.code);
        let half_span = ((axis_max as f64) - (axis_min as f64)) * 0.5;
        let delta = if ttl_ms == 0 || offset == 0.0 {
            0
        } else {
            ((offset as f64) * half_span).round() as i32
        };

        self.ipc_axis_offsets[dev_idx][code_idx] = delta;
        if delta == 0 {
            self.ipc_axis_deadlines.retain(|(t, _)| *t != target);
        } else {
            let deadline = now_ns.saturating_add(u64::from(ttl_ms) * 1_000_000);
            if let Some((_, existing)) = self
                .ipc_axis_deadlines
                .iter_mut()
                .find(|(t, _)| *t == target)
            {
                *existing = deadline;
            } else {
                self.ipc_axis_deadlines.push((target, deadline));
            }
        }

        let base = self.last_axis_base[dev_idx][code_idx];
        let combined = base.saturating_add(delta).clamp(axis_min, axis_max);
        self.out_buf.clear();
        self.out_buf.push(target.event(combined));
        self.flush_out_buf().map_err(|e| e.to_string())?;
        Ok(())
    }

    /// Returns the latest normalized physical/profile base value (`-1.0..=1.0`) of an active
    /// virtual `EV_ABS` axis, excluding any active IPC `AxisOffset`.
    pub fn get_axis_base(&self, target_spec: &str) -> Result<f32, String> {
        let target = self.resolve_active_axis_target(target_spec)?;
        let dev_idx = target.device as usize;
        let code_idx = target.code as usize;
        let (axis_min, axis_max) = VirtualDeviceDescriptor::axis_range(target.device, target.code);
        let base = self.last_axis_base[dev_idx][code_idx];
        let span = (axis_max as f64) - (axis_min as f64);
        if span <= 0.0 {
            return Ok(0.0);
        }
        let norm = if axis_min == -axis_max {
            (base as f64) / (axis_max as f64)
        } else {
            (((base as f64) - (axis_min as f64)) / span) * 2.0 - 1.0
        };
        Ok((norm as f32).clamp(-1.0, 1.0))
    }

    /// Records physical/profile base axis values and adds any active IPC axis offsets in place.
    ///
    /// Zero heap allocations, zero locks — safe on the hot path.
    #[inline]
    fn apply_axis_offsets_to_out_buf(&mut self) {
        let has_offsets = !self.ipc_axis_deadlines.is_empty();
        for ev in self.out_buf.as_mut_slice() {
            if ev.ev_type == EV_ABS {
                let dev_idx = ev.device as usize;
                let code_idx = ev.code as usize;
                if code_idx < ABS_COUNT {
                    self.last_axis_base[dev_idx][code_idx] = ev.value;
                    if has_offsets {
                        let delta = self.ipc_axis_offsets[dev_idx][code_idx];
                        if delta != 0 {
                            let (axis_min, axis_max) =
                                VirtualDeviceDescriptor::axis_range(ev.device, ev.code);
                            ev.value = ev.value.saturating_add(delta).clamp(axis_min, axis_max);
                        }
                    }
                }
            }
        }
    }

    fn resolve_active_axis_target(&self, target_spec: &str) -> Result<OutputTarget, String> {
        let target = parse_target_str("ipc", target_spec).map_err(|e| e.to_string())?;
        if target.ev_type != EV_ABS || (target.code as usize) >= ABS_COUNT {
            return Err(format!(
                "ipc target '{target_spec}' must be a virtual axis (EV_ABS)"
            ));
        }
        if self.virtual_devices[target.device as usize].is_none() {
            return Err(format!(
                "virtual device {:?} is not active in profile '{}'",
                target.device, self.active_profile.name
            ));
        }
        Ok(target)
    }

    fn resolve_active_button_target(&self, target_spec: &str) -> Result<OutputTarget, String> {
        let target = parse_target_str("ipc", target_spec).map_err(|e| e.to_string())?;
        if target.ev_type != EV_KEY {
            return Err(format!(
                "ipc target '{target_spec}' must be a button or key (EV_KEY), not an axis"
            ));
        }
        if self.virtual_devices[target.device as usize].is_none() {
            return Err(format!(
                "virtual device {:?} is not active in profile '{}'",
                target.device, self.active_profile.name
            ));
        }
        Ok(target)
    }

    fn clear_ipc_outputs(&mut self) {
        if self.ipc_taps.is_empty()
            && self.ipc_holds.is_empty()
            && self.ipc_axis_deadlines.is_empty()
        {
            return;
        }
        self.out_buf.clear();
        for (target, _) in self.ipc_taps.drain(..) {
            if self.out_buf.remaining() == 0 {
                let _ = flush_buf_to_vdevs(&mut self.virtual_devices, &mut self.out_buf);
            }
            self.out_buf.push(target.event(0));
        }
        for target in self.ipc_holds.drain(..) {
            if self.out_buf.remaining() == 0 {
                let _ = flush_buf_to_vdevs(&mut self.virtual_devices, &mut self.out_buf);
            }
            self.out_buf.push(target.event(0));
        }
        for (target, _) in self.ipc_axis_deadlines.drain(..) {
            let dev_idx = target.device as usize;
            let code_idx = target.code as usize;
            if code_idx < ABS_COUNT {
                self.ipc_axis_offsets[dev_idx][code_idx] = 0;
                let base = self.last_axis_base[dev_idx][code_idx];
                if self.out_buf.remaining() == 0 {
                    let _ = flush_buf_to_vdevs(&mut self.virtual_devices, &mut self.out_buf);
                }
                self.out_buf.push(target.event(base));
            }
        }
        let _ = self.flush_out_buf();
    }

    pub(crate) fn clear_all_outputs(&mut self) {
        self.clear_ipc_outputs();
        self.last_axis_base = [[0; ABS_COUNT]; 4];
        self.out_buf.clear();
        let vdevs = &mut self.virtual_devices;
        self.active_profile
            .reset_all_streaming(&mut self.out_buf, &mut self.observer, |buf| {
                let _ = flush_buf_to_vdevs(vdevs, buf);
            });
        let _ = self.flush_out_buf();
    }

    fn resolve_device_indices(&self, device_id: Option<&str>) -> Result<Vec<usize>, String> {
        match device_id {
            None => Ok((0..self.active_profile.devices().len()).collect()),
            Some(id) => self
                .active_profile
                .device_index(id)
                .map(|idx| vec![idx])
                .ok_or_else(|| {
                    format!(
                        "device '{id}' is not active in profile '{}'",
                        self.active_profile.name
                    )
                }),
        }
    }

    #[inline]
    fn alloc_instance_id(&mut self) -> u64 {
        let id = self.next_instance_id;
        self.next_instance_id = self.next_instance_id.wrapping_add(1).max(1);
        id
    }

    fn attach_matching_devices(&mut self) {
        let mut attached_any = false;
        let dev_count = self.active_profile.devices().len();
        for idx in 0..dev_count {
            if self.physical_devices[idx].is_some() {
                continue;
            }
            let (dev_id, want_grab, ff_target) = {
                let d = &self.active_profile.devices()[idx];
                (d.id.clone(), d.grab, d.ff_target)
            };
            let Some(dev_cfg) = self.config.device(&dev_id) else {
                continue;
            };
            let Some(hw) = self
                .known_hardware
                .iter()
                .find(|info| info.matches(&dev_cfg.matcher))
            else {
                continue;
            };
            let mode = if ff_target {
                OpenMode::ReadWrite
            } else {
                OpenMode::ReadOnly
            };
            if let Ok(source) = self.backend.open_evdev(&hw.path, mode, want_grab) {
                // Query runtime absinfo bounds for calibration (preserving explicit YAML overrides).
                for axis_code in 0..(ABS_COUNT as u16) {
                    if let Ok(Some((min, max))) = source.abs_info(axis_code) {
                        self.active_profile.devices_mut()[idx]
                            .apply_runtime_absinfo(axis_code, min, max);
                    }
                }
                let instance_id = self.alloc_instance_id();
                self.physical_devices[idx] = Some(ActivePhysicalDevice {
                    source,
                    released_by_user: false,
                    instance_id,
                });
                attached_any = true;
            }
        }
        if attached_any {
            self.fd_generation = self.fd_generation.wrapping_add(1);
        }
    }

    /// Flushes `self.out_buf` to each target `uinput` device using fixed stack
    /// buffers (zero heap allocations on the hot path).
    fn flush_out_buf(&mut self) -> io::Result<()> {
        flush_buf_to_vdevs(&mut self.virtual_devices, &mut self.out_buf)
    }
}

fn flush_buf_to_vdevs<U: UinputSink>(
    virtual_devices: &mut [Option<U>; 4],
    out_buf: &mut OutBuf<64>,
) -> io::Result<()> {
    if out_buf.is_empty() {
        return Ok(());
    }
    let mut per_dev = [[OutputEvent::new(VirtualDeviceKind::VKeyboard, 0, 0, 0); 64]; 4];
    let mut counts = [0usize; 4];

    for &ev in out_buf.as_slice() {
        let idx = ev.device as usize;
        if counts[idx] < 64 {
            per_dev[idx][counts[idx]] = ev;
            counts[idx] += 1;
        }
    }

    for kind in ALL_VDEVICES {
        let idx = kind as usize;
        if counts[idx] > 0 {
            if let Some(sink) = virtual_devices[idx].as_mut() {
                sink.write_events(&per_dev[idx][..counts[idx]])?;
            }
        }
    }
    out_buf.clear();
    Ok(())
}
