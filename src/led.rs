//! Off-hot-path Linux `sysfs` LED controller for physical `evdev` devices.
//!
//! Architecture:
//! - **Hot path**: Zero overhead. The `epoll` loop never performs `sysfs` I/O;
//!   discrete `layer`, `toggle`, and `signal` transitions are forwarded by the
//!   off-hot-path `cpit-telemetry` worker into `cpit-led`.
//! - **Discovery**: Resolves LEDs from `/sys/class/input/<eventN>/device/` and
//!   `/sys/class/input/<eventN>/device/device/leds/` so device-to-LED mapping
//!   survives `inputN` renumbering and USB hotplug with zero vendor-specific code.
//! - **Ownership**: Declarative profile `leds:` bindings drive LEDs from CPit
//!   state; companion IPC (`cpit led set`) takes precedence until cleared,
//!   TTL expiry, or profile exit. All modified LEDs reset to `0` on profile
//!   switch, `idle`, or `stop`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::config::ir::{parse_led_target, LedBindingIr, LedSourceIr};
use crate::protocol::{IpcResponse, LedInfoEntry, MAX_IPC_LED_TTL_MS};

/// Discovered `sysfs` LED descriptor associated with a physical `evdev` device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoveredLed {
    /// Suffix after `::` (e.g. `"a-a"`, `"a-g"`, `"backlight"`, `"capslock"`).
    pub led_name: String,
    /// Full `sysfs` directory name (e.g. `"input56::a-a"`).
    pub sysfs_name: String,
    /// Absolute path to the `brightness` file.
    pub brightness_path: PathBuf,
    /// Maximum supported brightness read from `max_brightness` (defaults to `1`).
    pub max_brightness: u32,
}

/// Trait abstracting Linux `sysfs` LED discovery and brightness writes for
/// deterministic unit and integration testing without real hardware.
pub trait LedSysfs: Send + 'static {
    /// Discovers all `sysfs` LEDs associated with a `/dev/input/eventN` path.
    fn discover_leds(&self, event_dev_path: &Path) -> Vec<DiscoveredLed>;

    /// Writes a brightness integer to a `sysfs` LED `brightness` file.
    fn write_brightness(&self, brightness_path: &Path, value: u32) -> io::Result<()>;
}

/// Production Linux `sysfs` LED backend.
#[derive(Clone, Debug, Default)]
pub struct LinuxLedSysfs {
    sys_class_input_root: PathBuf,
}

impl LinuxLedSysfs {
    pub fn new() -> Self {
        Self {
            sys_class_input_root: PathBuf::from("/sys/class/input"),
        }
    }

    /// Creates a `LinuxLedSysfs` rooted at a custom directory (for temp-dir tests).
    pub fn with_root(sys_class_input_root: impl Into<PathBuf>) -> Self {
        Self {
            sys_class_input_root: sys_class_input_root.into(),
        }
    }
}

impl LedSysfs for LinuxLedSysfs {
    fn discover_leds(&self, event_dev_path: &Path) -> Vec<DiscoveredLed> {
        let Some(event_name) = event_dev_path.file_name().and_then(|n| n.to_str()) else {
            return Vec::new();
        };
        let input_dev_dir = self.sys_class_input_root.join(event_name).join("device");
        let hid_leds_dir = input_dev_dir.join("device").join("leds");

        let mut by_name: BTreeMap<String, DiscoveredLed> = BTreeMap::new();
        // Scan both input-class LEDs (e.g. keyboard capslock under `device/`)
        // and HID-driver-registered LEDs (e.g. `hid-winwing` under `device/device/leds/`).
        for dir in [&input_dev_dir, &hid_leds_dir] {
            scan_led_dir(dir, &mut by_name);
        }
        by_name.into_values().collect()
    }

    fn write_brightness(&self, brightness_path: &Path, value: u32) -> io::Result<()> {
        fs::write(brightness_path, format!("{value}\n"))
    }
}

fn scan_led_dir(dir: &Path, out: &mut BTreeMap<String, DiscoveredLed>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let Some(sysfs_name) = file_name.to_str() else {
            continue;
        };
        let Some((_, suffix)) = sysfs_name.rsplit_once("::") else {
            continue;
        };
        if suffix.is_empty() {
            continue;
        }
        let led_dir = entry.path();
        let brightness_path = led_dir.join("brightness");
        if !brightness_path.exists() {
            continue;
        }
        let max_brightness = fs::read_to_string(led_dir.join("max_brightness"))
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok())
            .filter(|&v| v > 0)
            .unwrap_or(1);

        out.entry(suffix.to_string())
            .or_insert_with(|| DiscoveredLed {
                led_name: suffix.to_string(),
                sysfs_name: sysfs_name.to_string(),
                brightness_path,
                max_brightness,
            });
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct LedOverride {
    value: u32,
    expires_at: Option<Instant>,
}

/// Core state machine for off-hot-path LED control, independent of threading.
pub struct LedEngine<S: LedSysfs> {
    sysfs: S,
    active_profile: String,
    bindings: Vec<LedBindingIr>,
    device_paths: BTreeMap<String, PathBuf>,
    discovered: BTreeMap<(String, String), DiscoveredLed>,
    active_layers: BTreeSet<String>,
    active_toggles: BTreeMap<String, bool>,
    active_signals: BTreeSet<String>,
    overrides: BTreeMap<(String, String), LedOverride>,
    touched: BTreeSet<(String, String)>,
    last_written: BTreeMap<(String, String), u32>,
    warned_perm: BTreeSet<PathBuf>,
}

impl<S: LedSysfs> LedEngine<S> {
    pub fn new(sysfs: S) -> Self {
        Self {
            sysfs,
            active_profile: "idle".to_string(),
            bindings: Vec::new(),
            device_paths: BTreeMap::new(),
            discovered: BTreeMap::new(),
            active_layers: BTreeSet::new(),
            active_toggles: BTreeMap::new(),
            active_signals: BTreeSet::new(),
            overrides: BTreeMap::new(),
            touched: BTreeSet::new(),
            last_written: BTreeMap::new(),
            warned_perm: BTreeSet::new(),
        }
    }

    pub fn sysfs(&self) -> &S {
        &self.sysfs
    }

    /// Synchronizes the active profile, its declarative LED bindings, and the
    /// current map of connected configured devices (`device_id -> /dev/input/eventN`).
    pub fn sync_state(
        &mut self,
        profile_name: String,
        bindings: Vec<LedBindingIr>,
        device_paths: BTreeMap<String, PathBuf>,
        force_reset: bool,
    ) {
        let profile_changed =
            force_reset || profile_name != self.active_profile || bindings != self.bindings;

        // Track which devices newly connected or changed evdev paths (hotplug).
        let mut changed_devices: BTreeSet<String> = BTreeSet::new();
        for (dev_id, path) in &device_paths {
            if self.device_paths.get(dev_id) != Some(path) {
                changed_devices.insert(dev_id.clone());
            }
        }
        let devices_changed = !changed_devices.is_empty()
            || self.device_paths.len() != device_paths.len()
            || self
                .device_paths
                .keys()
                .any(|k| !device_paths.contains_key(k));

        if devices_changed {
            self.device_paths = device_paths;
            self.rediscover_leds(&changed_devices);
        }

        if profile_changed {
            self.overrides.clear();
            self.active_layers.clear();
            self.active_toggles.clear();
            self.active_signals.clear();

            // Reset every LED touched by the previous profile (or companion) to 0
            // unless the new profile immediately binds it (in which case we write
            // its new initial value directly below).
            let new_targets: BTreeSet<(&str, &str)> = bindings
                .iter()
                .map(|b| (b.device_id.as_str(), b.led_name.as_str()))
                .collect();
            let to_zero: Vec<(String, String)> = self
                .touched
                .iter()
                .filter(|(d, l)| !new_targets.contains(&(d.as_str(), l.as_str())))
                .cloned()
                .collect();
            for key in to_zero {
                self.write_led(&key.0, &key.1, 0, false);
                self.last_written.remove(&key);
            }
            self.touched.clear();

            self.active_profile = profile_name;
            self.bindings = bindings;

            // Apply initial state for all bindings in the new profile.
            let initial_keys: Vec<(String, String)> = self
                .bindings
                .iter()
                .map(|b| (b.device_id.clone(), b.led_name.clone()))
                .collect();
            for (dev_id, led_name) in initial_keys {
                self.apply_binding_for(&dev_id, &led_name);
            }
        } else if !changed_devices.is_empty() {
            // Same profile, but one or more devices reconnected: re-apply active
            // overrides and declarative bindings for those devices.
            let rebind_keys: Vec<(String, String)> = self
                .bindings
                .iter()
                .filter(|b| changed_devices.contains(&b.device_id))
                .map(|b| (b.device_id.clone(), b.led_name.clone()))
                .collect();
            for (dev_id, led_name) in rebind_keys {
                if !self
                    .overrides
                    .contains_key(&(dev_id.clone(), led_name.clone()))
                {
                    self.apply_binding_for(&dev_id, &led_name);
                }
            }
            let override_keys: Vec<((String, String), u32)> = self
                .overrides
                .iter()
                .filter(|((d, _), _)| changed_devices.contains(d))
                .map(|(k, ov)| (k.clone(), ov.value))
                .collect();
            for ((dev_id, led_name), val) in override_keys {
                self.write_led(&dev_id, &led_name, val, true);
            }
        }
    }

    fn rediscover_leds(&mut self, changed_devices: &BTreeSet<String>) {
        self.discovered.clear();
        for (dev_id, path) in &self.device_paths {
            for led in self.sysfs.discover_leds(path) {
                self.discovered
                    .insert((dev_id.clone(), led.led_name.clone()), led);
            }
        }
        // Clear cached last_written for devices whose paths changed so re-apply writes.
        self.last_written
            .retain(|(d, _), _| self.device_paths.contains_key(d) && !changed_devices.contains(d));
    }

    pub fn on_layer_changed(&mut self, name: &str, active: bool) {
        if active {
            self.active_layers.insert(name.to_string());
        } else {
            self.active_layers.remove(name);
        }
        let matching: Vec<(String, String)> = self
            .bindings
            .iter()
            .filter(|b| matches!(&b.source, LedSourceIr::Layer(l) if l == name))
            .map(|b| (b.device_id.clone(), b.led_name.clone()))
            .collect();
        for (dev_id, led_name) in matching {
            if !self
                .overrides
                .contains_key(&(dev_id.clone(), led_name.clone()))
            {
                self.apply_binding_for(&dev_id, &led_name);
            }
        }
    }

    pub fn on_toggle_changed(&mut self, name: &str, active: bool) {
        self.active_toggles.insert(name.to_string(), active);
        let matching: Vec<(String, String)> = self
            .bindings
            .iter()
            .filter(|b| matches!(&b.source, LedSourceIr::Toggle(t) if t == name))
            .map(|b| (b.device_id.clone(), b.led_name.clone()))
            .collect();
        for (dev_id, led_name) in matching {
            if !self
                .overrides
                .contains_key(&(dev_id.clone(), led_name.clone()))
            {
                self.apply_binding_for(&dev_id, &led_name);
            }
        }
    }

    pub fn on_signal(&mut self, name: &str, active: bool) {
        if active {
            self.active_signals.insert(name.to_string());
        } else {
            self.active_signals.remove(name);
        }
        let matching: Vec<(String, String)> = self
            .bindings
            .iter()
            .filter(|b| matches!(&b.source, LedSourceIr::Signal(s) if s == name))
            .map(|b| (b.device_id.clone(), b.led_name.clone()))
            .collect();
        for (dev_id, led_name) in matching {
            if !self
                .overrides
                .contains_key(&(dev_id.clone(), led_name.clone()))
            {
                self.apply_binding_for(&dev_id, &led_name);
            }
        }
    }

    /// Sets a companion IPC override on `<device_id>.<led_name>`.
    pub fn set_override(
        &mut self,
        target: &str,
        value: u32,
        ttl_ms: Option<u32>,
        now: Instant,
    ) -> Result<(), String> {
        let (dev_id, led_name) = parse_led_target(target)?;
        if let Some(ms) = ttl_ms {
            if ms == 0 || ms > MAX_IPC_LED_TTL_MS {
                return Err(format!(
                    "led ttl_ms must be in 1..={MAX_IPC_LED_TTL_MS} (got {ms})"
                ));
            }
        }
        let key = (dev_id.to_string(), led_name.to_string());
        let Some(led) = self.discovered.get(&key) else {
            if !self.device_paths.contains_key(dev_id) {
                return Err(format!(
                    "device '{dev_id}' is not connected or not configured"
                ));
            }
            return Err(format!(
                "LED '{led_name}' not found on connected device '{dev_id}'"
            ));
        };
        let clamped = value.min(led.max_brightness);
        let expires_at = ttl_ms.map(|ms| now + Duration::from_millis(u64::from(ms)));
        self.overrides.insert(
            key.clone(),
            LedOverride {
                value: clamped,
                expires_at,
            },
        );
        self.write_led(&key.0, &key.1, clamped, true);
        Ok(())
    }

    /// Releases a companion IPC override on `<device_id>.<led_name>`, restoring
    /// its declarative YAML binding if present, or resetting it to `0`.
    pub fn clear_override(&mut self, target: &str) -> Result<(), String> {
        let (dev_id, led_name) = parse_led_target(target)?;
        let key = (dev_id.to_string(), led_name.to_string());
        let existed = self.overrides.remove(&key).is_some();
        if !existed && !self.discovered.contains_key(&key) {
            return Err(format!("LED '{target}' not found on any connected device"));
        }
        if self.has_binding(&key.0, &key.1) {
            self.apply_binding_for(&key.0, &key.1);
        } else {
            self.write_led(&key.0, &key.1, 0, false);
            self.touched.remove(&key);
        }
        Ok(())
    }

    /// Expires any companion IPC overrides whose TTL has elapsed at `now`.
    pub fn expire_overrides(&mut self, now: Instant) {
        let expired: Vec<(String, String)> = self
            .overrides
            .iter()
            .filter_map(|(k, ov)| ov.expires_at.filter(|&exp| exp <= now).map(|_| k.clone()))
            .collect();
        for key in expired {
            self.overrides.remove(&key);
            if self.has_binding(&key.0, &key.1) {
                self.apply_binding_for(&key.0, &key.1);
            } else {
                self.write_led(&key.0, &key.1, 0, false);
                self.touched.remove(&key);
            }
        }
    }

    /// Earliest override expiry instant, if any TTL override is active.
    pub fn next_expiry(&self) -> Option<Instant> {
        self.overrides.values().filter_map(|ov| ov.expires_at).min()
    }

    /// Lists all discovered LEDs (optionally filtered to one device ID).
    pub fn list_leds(&self, device_filter: Option<&str>) -> Vec<LedInfoEntry> {
        self.discovered
            .iter()
            .filter(|((dev_id, _), _)| match device_filter {
                None => true,
                Some(f) => f == dev_id,
            })
            .map(|((dev_id, led_name), led)| {
                let key = (dev_id.clone(), led_name.clone());
                LedInfoEntry {
                    device: dev_id.clone(),
                    led: led_name.clone(),
                    target: format!("{dev_id}.{led_name}"),
                    max_brightness: led.max_brightness,
                    current_value: self.last_written.get(&key).copied(),
                    overridden: self.overrides.contains_key(&key),
                }
            })
            .collect()
    }

    /// Resets all touched LEDs back to `0` on daemon shutdown.
    pub fn shutdown_reset(&mut self) {
        let keys: Vec<(String, String)> = self.touched.iter().cloned().collect();
        for (dev_id, led_name) in keys {
            self.write_led(&dev_id, &led_name, 0, false);
        }
        self.touched.clear();
        self.overrides.clear();
        self.last_written.clear();
    }

    fn has_binding(&self, dev_id: &str, led_name: &str) -> bool {
        self.bindings
            .iter()
            .any(|b| b.device_id == dev_id && b.led_name == led_name)
    }

    fn apply_binding_for(&mut self, dev_id: &str, led_name: &str) {
        let Some(binding) = self
            .bindings
            .iter()
            .find(|b| b.device_id == dev_id && b.led_name == led_name)
            .cloned()
        else {
            return;
        };
        let key = (dev_id.to_string(), led_name.to_string());
        let Some(led) = self.discovered.get(&key) else {
            return;
        };
        let desired = match &binding.source {
            LedSourceIr::Static(val) => (*val).min(led.max_brightness),
            LedSourceIr::Layer(name) => {
                let active = self.active_layers.contains(name);
                eval_binary_brightness(
                    active,
                    binding.on_value,
                    binding.off_value,
                    led.max_brightness,
                )
            }
            LedSourceIr::Toggle(name) => {
                let active = self.active_toggles.get(name).copied().unwrap_or(false);
                eval_binary_brightness(
                    active,
                    binding.on_value,
                    binding.off_value,
                    led.max_brightness,
                )
            }
            LedSourceIr::Signal(name) => {
                let active = self.active_signals.contains(name);
                eval_binary_brightness(
                    active,
                    binding.on_value,
                    binding.off_value,
                    led.max_brightness,
                )
            }
        };
        self.write_led(dev_id, led_name, desired, true);
    }

    fn write_led(&mut self, dev_id: &str, led_name: &str, value: u32, mark_touched: bool) {
        let key = (dev_id.to_string(), led_name.to_string());
        let Some(led) = self.discovered.get(&key).cloned() else {
            return;
        };
        let clamped = value.min(led.max_brightness);
        if self.last_written.get(&key).copied() == Some(clamped) {
            if mark_touched {
                self.touched.insert(key);
            }
            return;
        }
        match self.sysfs.write_brightness(&led.brightness_path, clamped) {
            Ok(()) => {
                self.last_written.insert(key.clone(), clamped);
                if mark_touched {
                    self.touched.insert(key);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                if self.warned_perm.insert(led.brightness_path.clone()) {
                    eprintln!(
                        "[cpit] LED write permission denied for '{}': {e} (add a udev rule granting uaccess or input-group write permission to /sys/class/leds brightness files)",
                        led.brightness_path.display()
                    );
                }
            }
            Err(e) => {
                eprintln!(
                    "[cpit] failed to write LED '{}' ({}): {e}",
                    led.sysfs_name,
                    led.brightness_path.display()
                );
            }
        }
    }
}

fn eval_binary_brightness(
    active: bool,
    on_value: Option<u32>,
    off_value: Option<u32>,
    max_brightness: u32,
) -> u32 {
    if active {
        on_value.unwrap_or(max_brightness).min(max_brightness)
    } else {
        off_value.unwrap_or(0).min(max_brightness)
    }
}

/// Internal messages processed by the off-hot-path `cpit-led` worker thread.
enum LedMsg {
    SyncState {
        profile_name: String,
        bindings: Vec<LedBindingIr>,
        device_paths: BTreeMap<String, PathBuf>,
        force_reset: bool,
    },
    LayerChanged {
        name: String,
        active: bool,
    },
    ToggleChanged {
        name: String,
        active: bool,
    },
    Signal {
        name: String,
        active: bool,
    },
    SetOverride {
        target: String,
        value: u32,
        ttl_ms: Option<u32>,
        reply: mpsc::SyncSender<IpcResponse>,
    },
    ClearOverride {
        target: String,
        reply: mpsc::SyncSender<IpcResponse>,
    },
    ListLeds {
        device: Option<String>,
        reply: mpsc::SyncSender<IpcResponse>,
    },
    Shutdown,
}

/// Cloneable sender passed to `cpit-telemetry` so discrete state transitions
/// drive declarative LED bindings completely off the hot path.
#[derive(Clone)]
pub struct LedStateSender {
    tx: mpsc::Sender<LedMsg>,
}

impl LedStateSender {
    pub fn on_layer_changed(&self, name: &str, active: bool) {
        let _ = self.tx.send(LedMsg::LayerChanged {
            name: name.to_string(),
            active,
        });
    }

    pub fn on_toggle_changed(&self, name: &str, active: bool) {
        let _ = self.tx.send(LedMsg::ToggleChanged {
            name: name.to_string(),
            active,
        });
    }

    pub fn on_signal(&self, name: &str, active: bool) {
        let _ = self.tx.send(LedMsg::Signal {
            name: name.to_string(),
            active,
        });
    }
}

/// Cold-path controller owned by `run_daemon` for syncing profile LED bindings,
/// serving `cpit led` IPC requests, and resetting LEDs cleanly on shutdown.
pub struct LedController {
    tx: mpsc::Sender<LedMsg>,
    worker: Option<JoinHandle<()>>,
}

impl LedController {
    /// Returns a sender handle for forwarding off-hot-path telemetry state events.
    pub fn state_sender(&self) -> LedStateSender {
        LedStateSender {
            tx: self.tx.clone(),
        }
    }

    /// Syncs the active profile's LED bindings and connected configured device paths.
    pub fn sync_state(
        &self,
        profile_name: String,
        bindings: Vec<LedBindingIr>,
        device_paths: BTreeMap<String, PathBuf>,
        force_reset: bool,
    ) {
        let _ = self.tx.send(LedMsg::SyncState {
            profile_name,
            bindings,
            device_paths,
            force_reset,
        });
    }

    /// Handles `IpcRequest::LedSet` synchronously via the LED worker thread.
    pub fn set_override(&self, target: String, value: u32, ttl_ms: Option<u32>) -> IpcResponse {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        if self
            .tx
            .send(LedMsg::SetOverride {
                target,
                value,
                ttl_ms,
                reply: reply_tx,
            })
            .is_err()
        {
            return IpcResponse::Error {
                message: "LED worker is not running".to_string(),
            };
        }
        reply_rx
            .recv_timeout(Duration::from_secs(2))
            .unwrap_or_else(|_| IpcResponse::Error {
                message: "LED worker timed out".to_string(),
            })
    }

    /// Handles `IpcRequest::LedClear` synchronously via the LED worker thread.
    pub fn clear_override(&self, target: String) -> IpcResponse {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        if self
            .tx
            .send(LedMsg::ClearOverride {
                target,
                reply: reply_tx,
            })
            .is_err()
        {
            return IpcResponse::Error {
                message: "LED worker is not running".to_string(),
            };
        }
        reply_rx
            .recv_timeout(Duration::from_secs(2))
            .unwrap_or_else(|_| IpcResponse::Error {
                message: "LED worker timed out".to_string(),
            })
    }

    /// Handles `IpcRequest::LedList` synchronously via the LED worker thread.
    pub fn list_leds(&self, device: Option<String>) -> IpcResponse {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        if self
            .tx
            .send(LedMsg::ListLeds {
                device,
                reply: reply_tx,
            })
            .is_err()
        {
            return IpcResponse::Error {
                message: "LED worker is not running".to_string(),
            };
        }
        reply_rx
            .recv_timeout(Duration::from_secs(2))
            .unwrap_or_else(|_| IpcResponse::Error {
                message: "LED worker timed out".to_string(),
            })
    }

    /// Resets all touched LEDs to `0` and joins the background worker thread.
    pub fn shutdown(mut self) {
        self.shutdown_inner();
    }

    fn shutdown_inner(&mut self) {
        if let Some(handle) = self.worker.take() {
            let _ = self.tx.send(LedMsg::Shutdown);
            let _ = handle.join();
        }
    }
}

impl Drop for LedController {
    fn drop(&mut self) {
        self.shutdown_inner();
    }
}

/// Spawns the production `cpit-led` background worker backed by `/sys/class/input`.
pub fn spawn_led_worker() -> io::Result<LedController> {
    spawn_led_worker_with_sysfs(LinuxLedSysfs::new())
}

/// Spawns the `cpit-led` background worker with a custom [`LedSysfs`] backend.
pub fn spawn_led_worker_with_sysfs<S: LedSysfs>(sysfs: S) -> io::Result<LedController> {
    let (tx, rx) = mpsc::channel();
    let handle = thread::Builder::new()
        .name("cpit-led".to_string())
        .spawn(move || run_led_worker(sysfs, rx))?;
    Ok(LedController {
        tx,
        worker: Some(handle),
    })
}

fn run_led_worker<S: LedSysfs>(sysfs: S, rx: mpsc::Receiver<LedMsg>) {
    let mut engine = LedEngine::new(sysfs);
    loop {
        let msg = match engine.next_expiry() {
            Some(deadline) => {
                let wait = deadline.saturating_duration_since(Instant::now());
                match rx.recv_timeout(wait) {
                    Ok(m) => m,
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        engine.expire_overrides(Instant::now());
                        continue;
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
            None => match rx.recv() {
                Ok(m) => m,
                Err(_) => break,
            },
        };

        let now = Instant::now();
        engine.expire_overrides(now);

        match msg {
            LedMsg::SyncState {
                profile_name,
                bindings,
                device_paths,
                force_reset,
            } => {
                engine.sync_state(profile_name, bindings, device_paths, force_reset);
            }
            LedMsg::LayerChanged { name, active } => {
                engine.on_layer_changed(&name, active);
            }
            LedMsg::ToggleChanged { name, active } => {
                engine.on_toggle_changed(&name, active);
            }
            LedMsg::Signal { name, active } => {
                engine.on_signal(&name, active);
            }
            LedMsg::SetOverride {
                target,
                value,
                ttl_ms,
                reply,
            } => {
                let resp = match engine.set_override(&target, value, ttl_ms, now) {
                    Ok(()) => IpcResponse::Ok { message: None },
                    Err(message) => IpcResponse::Error { message },
                };
                let _ = reply.send(resp);
            }
            LedMsg::ClearOverride { target, reply } => {
                let resp = match engine.clear_override(&target) {
                    Ok(()) => IpcResponse::Ok { message: None },
                    Err(message) => IpcResponse::Error { message },
                };
                let _ = reply.send(resp);
            }
            LedMsg::ListLeds { device, reply } => {
                let leds = engine.list_leds(device.as_deref());
                let _ = reply.send(IpcResponse::Leds { leds });
            }
            LedMsg::Shutdown => break,
        }
    }
    engine.shutdown_reset();
}
