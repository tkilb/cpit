//! Length-prefixed JSON IPC protocol between `cpit` CLI and `cpit daemon`.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize};

/// Current version of the CPit companion IPC wire protocol.
pub const IPC_PROTOCOL_VERSION: u32 = 1;

/// Maximum single IPC frame size (64 KiB) to prevent unbounded allocations.
pub const MAX_FRAME_BYTES: usize = 64 * 1024;

/// Default tap pulse duration (milliseconds) for `IpcRequest::Tap`.
pub const DEFAULT_IPC_TAP_MS: u32 = 50;

/// Maximum allowed tap pulse duration (milliseconds) for `IpcRequest::Tap`.
pub const MAX_IPC_TAP_MS: u32 = 5_000;

/// Default deadman TTL (milliseconds) for `IpcRequest::AxisOffset`.
pub const DEFAULT_IPC_AXIS_TTL_MS: u32 = 250;

/// Maximum allowed deadman TTL (milliseconds) for `IpcRequest::AxisOffset`.
pub const MAX_IPC_AXIS_TTL_MS: u32 = 5_000;

/// Maximum allowed override TTL (milliseconds) for `IpcRequest::LedSet` (1 hour).
pub const MAX_IPC_LED_TTL_MS: u32 = 3_600_000;

const fn default_tap_ms() -> u32 {
    DEFAULT_IPC_TAP_MS
}

const fn default_axis_ttl_ms() -> u32 {
    DEFAULT_IPC_AXIS_TTL_MS
}

/// Request sent from a CLI or companion client to the running `cpit daemon`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum IpcRequest {
    Hello,
    Ping,
    Status,
    ListProfiles,
    SwitchProfile {
        name: String,
    },
    Reload,
    Release {
        device: Option<String>,
    },
    Grab {
        device: Option<String>,
    },
    Tap {
        target: String,
        #[serde(default = "default_tap_ms")]
        duration_ms: u32,
    },
    Hold {
        target: String,
        active: bool,
    },
    AxisOffset {
        target: String,
        /// Normalized signed offset in `[-2.0, 2.0]` added to the physical axis value (clamped to axis limits).
        offset: f32,
        /// Deadman timeout in milliseconds (`0` clears immediately, `1..=5000` auto-zeroes on expiry).
        #[serde(default = "default_axis_ttl_ms")]
        ttl_ms: u32,
    },
    /// Queries the latest normalized physical/profile base value (`-1.0..=1.0`) of a virtual axis
    /// (excluding any active `AxisOffset`).
    GetAxis {
        target: String,
    },
    /// Sets a physical device `sysfs` LED brightness (`<device_id>.<led_name>`), overriding
    /// any declarative YAML binding until cleared, expired, or profile exit.
    LedSet {
        target: String,
        value: u32,
        /// Optional override timeout in milliseconds (`1..=3_600_000`); `None` holds until cleared or profile exit.
        #[serde(default)]
        ttl_ms: Option<u32>,
    },
    /// Releases a companion IPC override on a physical device `sysfs` LED, restoring its
    /// declarative YAML binding (or `0` if unbound).
    LedClear {
        target: String,
    },
    /// Lists discovered `sysfs` LEDs across all (or one named) connected physical devices.
    LedList {
        #[serde(default)]
        device: Option<String>,
    },
    Watch,
    Stop,
}

/// Grab/connection state of a physical device reported by `cpit status`.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PhysicalDeviceState {
    Grabbed,
    Released,
    Disconnected,
}

/// Per-device status summary in `DaemonStatus`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceStatusEntry {
    pub id: String,
    pub state: PhysicalDeviceState,
}

/// Summary of an incomplete mapping placeholder surfaced in `cpit status`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TodoEntry {
    pub action: String,
    pub location: String,
    pub note: Option<String>,
}

/// Snapshot returned by `cpit status`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonStatus {
    pub active_profile: String,
    pub virtual_devices: Vec<String>,
    pub physical_devices: Vec<DeviceStatusEntry>,
    #[serde(default)]
    pub pending_todos: Vec<TodoEntry>,
}

/// Discrete telemetry transition reported in `TelemetrySnapshot::last_event`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum TelemetryEvent {
    Snapshot,
    ProfileChanged { name: String },
    ToggleChanged { name: String, active: bool },
    LayerChanged { name: String, active: bool },
    Signal { name: String, active: bool },
    DeviceGrabChanged { device_id: String, grabbed: bool },
    DevicesSynced,
}

/// Canonical state telemetry snapshot written to `$XDG_RUNTIME_DIR/cpit/state.json`
/// and streamed to `cpit watch --json` subscribers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetrySnapshot {
    pub profile: String,
    pub layers: BTreeSet<String>,
    pub toggles: BTreeMap<String, bool>,
    pub devices: BTreeMap<String, PhysicalDeviceState>,
    pub virtual_devices: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_event: Option<TelemetryEvent>,
}

impl Default for TelemetrySnapshot {
    fn default() -> Self {
        Self {
            profile: "idle".to_string(),
            layers: BTreeSet::new(),
            toggles: BTreeMap::new(),
            devices: BTreeMap::new(),
            virtual_devices: Vec::new(),
            last_event: Some(TelemetryEvent::Snapshot),
        }
    }
}

/// Per-LED summary returned by `IpcResponse::Leds` (`cpit led list`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LedInfoEntry {
    pub device: String,
    pub led: String,
    pub target: String,
    pub max_brightness: u32,
    pub current_value: Option<u32>,
    pub overridden: bool,
}

/// Response sent from `cpit daemon` back to a CLI or companion client.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum IpcResponse {
    Hello {
        protocol_version: u32,
        version: String,
    },
    Ok {
        message: Option<String>,
    },
    AxisValue {
        /// Normalized physical/profile base value in `-1.0..=1.0` (excluding any active `AxisOffset`).
        value: f32,
    },
    Status(DaemonStatus),
    Profiles {
        active_profile: String,
        profiles: Vec<String>,
    },
    Leds {
        leds: Vec<LedInfoEntry>,
    },
    Error {
        message: String,
    },
}

/// Writes a length-prefixed (big-endian `u32`) JSON frame to `writer`.
pub fn write_frame<W: Write, T: Serialize>(writer: &mut W, msg: &T) -> io::Result<()> {
    let payload = serde_json::to_vec(msg)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
    if payload.len() > MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("IPC frame exceeds maximum size ({MAX_FRAME_BYTES} bytes)"),
        ));
    }
    let len_be = (payload.len() as u32).to_be_bytes();
    writer.write_all(&len_be)?;
    writer.write_all(&payload)?;
    writer.flush()
}

/// Reads a length-prefixed (big-endian `u32`) JSON frame from `reader`.
pub fn read_frame<R: Read, T: for<'de> Deserialize<'de>>(reader: &mut R) -> io::Result<T> {
    let mut len_buf = [0u8; 4];
    reader.read_exact(&mut len_buf)?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len == 0 || len > MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid IPC frame length: {len}"),
        ));
    }
    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload)?;
    serde_json::from_slice(&payload)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))
}
