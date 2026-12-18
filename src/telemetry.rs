//! Lock-free, zero-allocation state telemetry pipeline (v2).
//!
//! Architecture:
//! - **Hot path (`TelemetryObserver`)**: Implements [`StateObserver`] using a
//!   pre-allocated, fixed-capacity lock-free SPSC ring buffer with stack-allocated
//!   [`InlineStr`] payloads and a coalesced non-blocking `eventfd` wakeup.
//!   Zero heap allocations and zero mutexes on the input hot path.
//! - **Background worker thread**: Owns the canonical [`TelemetrySnapshot`],
//!   atomically writes `$XDG_RUNTIME_DIR/cpit/state.json` (temp file + rename),
//!   and streams length-prefixed [`TelemetrySnapshot`] updates to connected
//!   `cpit watch` subscribers.

#![allow(unsafe_code)]

use std::cell::UnsafeCell;
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::mem::MaybeUninit;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::led::LedStateSender;
use crate::protocol::{
    write_frame, DaemonStatus, PhysicalDeviceState, TelemetryEvent, TelemetrySnapshot,
};
use crate::types::{StateEvent, StateObserver};

/// Capacity of the hot-path SPSC ring buffer (must be a power of 2).
const RING_CAP: usize = 256;

/// Maximum UTF-8 byte length stored inline per telemetry name/device ID.
const INLINE_STR_CAP: usize = 64;

/// Fixed-capacity stack-allocated UTF-8 string (zero heap allocations).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct InlineStr<const N: usize> {
    buf: [u8; N],
    len: u8,
}

impl<const N: usize> InlineStr<N> {
    /// Copies `s` into an inline buffer, truncating safely at a UTF-8 char
    /// boundary if `s.len() > N`.
    #[inline]
    pub fn from_str_trunc(s: &str) -> Self {
        const { assert!(N <= u8::MAX as usize, "InlineStr capacity must be <= 255") };
        let mut buf = [0u8; N];
        let mut end = s.len().min(N);
        while end > 0 && !s.is_char_boundary(end) {
            end -= 1;
        }
        buf[..end].copy_from_slice(&s.as_bytes()[..end]);
        Self {
            buf,
            len: end as u8,
        }
    }

    #[inline]
    pub fn as_str(&self) -> &str {
        // SAFETY: `from_str_trunc` always slices at a valid UTF-8 char boundary.
        unsafe { core::str::from_utf8_unchecked(&self.buf[..self.len as usize]) }
    }
}

/// Fixed-size, `Copy` message pushed from the hot path into the SPSC ring.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum RingMsg {
    Profile {
        name: InlineStr<INLINE_STR_CAP>,
    },
    Toggle {
        name: InlineStr<INLINE_STR_CAP>,
        active: bool,
    },
    Layer {
        name: InlineStr<INLINE_STR_CAP>,
        active: bool,
    },
    Signal {
        name: InlineStr<INLINE_STR_CAP>,
        active: bool,
    },
    DeviceGrab {
        device_id: InlineStr<INLINE_STR_CAP>,
        grabbed: bool,
    },
}

impl RingMsg {
    #[inline]
    fn from_state_event(ev: StateEvent<'_>) -> Self {
        match ev {
            StateEvent::ProfileChanged { name } => Self::Profile {
                name: InlineStr::from_str_trunc(name),
            },
            StateEvent::ToggleChanged { name, active } => Self::Toggle {
                name: InlineStr::from_str_trunc(name),
                active,
            },
            StateEvent::LayerChanged { name, active } => Self::Layer {
                name: InlineStr::from_str_trunc(name),
                active,
            },
            StateEvent::Signal { name, active } => Self::Signal {
                name: InlineStr::from_str_trunc(name),
                active,
            },
            StateEvent::DeviceGrabChanged { device_id, grabbed } => Self::DeviceGrab {
                device_id: InlineStr::from_str_trunc(device_id),
                grabbed,
            },
        }
    }
}

/// Lock-free single-producer, single-consumer bounded ring buffer.
struct SpscRing<const CAP: usize> {
    buf: [UnsafeCell<MaybeUninit<RingMsg>>; CAP],
    head: AtomicUsize,
    tail: AtomicUsize,
}

// SAFETY: `SpscRing` is strictly accessed by one producer (`TelemetryObserver`)
// and one consumer (the telemetry worker thread), synchronized with
// `Acquire`/`Release` atomic operations on `head` and `tail`.
unsafe impl<const CAP: usize> Sync for SpscRing<CAP> {}

impl<const CAP: usize> SpscRing<CAP> {
    fn new() -> Self {
        const { assert!(CAP.is_power_of_two(), "SpscRing CAP must be a power of 2") };
        Self {
            buf: [const { UnsafeCell::new(MaybeUninit::uninit()) }; CAP],
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
        }
    }

    #[inline]
    fn push(&self, msg: RingMsg) -> bool {
        let tail = self.tail.load(Ordering::Relaxed);
        let head = self.head.load(Ordering::Acquire);
        if tail.wrapping_sub(head) >= CAP {
            return false;
        }
        // SAFETY: `tail` slot is exclusively owned by the single producer until
        // `self.tail` is advanced with `Release`.
        unsafe {
            (*self.buf[tail & (CAP - 1)].get()).write(msg);
        }
        self.tail.store(tail.wrapping_add(1), Ordering::Release);
        true
    }

    #[inline]
    fn pop(&self) -> Option<RingMsg> {
        let head = self.head.load(Ordering::Relaxed);
        let tail = self.tail.load(Ordering::Acquire);
        if head == tail {
            return None;
        }
        // SAFETY: `head` slot was initialized before `tail` was published with `Release`.
        let msg = unsafe { (*self.buf[head & (CAP - 1)].get()).assume_init_read() };
        self.head.store(head.wrapping_add(1), Ordering::Release);
        Some(msg)
    }
}

/// Shared hot-path transport state between [`TelemetryObserver`] and the worker thread.
struct SharedTransport {
    ring: SpscRing<RING_CAP>,
    event_fd: OwnedFd,
    notified: AtomicBool,
}

impl SharedTransport {
    fn new() -> io::Result<Self> {
        // SAFETY: `eventfd(0, EFD_NONBLOCK | EFD_CLOEXEC)` creates a new eventfd or returns -1.
        let raw = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) };
        if raw < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `raw` is a valid newly-created FD.
        let event_fd = unsafe { OwnedFd::from_raw_fd(raw) };
        Ok(Self {
            ring: SpscRing::new(),
            event_fd,
            notified: AtomicBool::new(false),
        })
    }

    /// Coalesced non-blocking wakeup of the background worker thread.
    #[inline]
    fn signal(&self) {
        if !self.notified.swap(true, Ordering::AcqRel) {
            let val: u64 = 1;
            // SAFETY: writing an 8-byte `u64` to a valid non-blocking eventfd.
            let _ = unsafe {
                libc::write(
                    self.event_fd.as_raw_fd(),
                    (&val as *const u64).cast::<libc::c_void>(),
                    core::mem::size_of::<u64>(),
                )
            };
        }
    }

    /// Drains pending eventfd counter before consuming queued work.
    fn drain_signal(&self) {
        let mut val: u64 = 0;
        // SAFETY: reading an 8-byte `u64` from a valid non-blocking eventfd.
        let _ = unsafe {
            libc::read(
                self.event_fd.as_raw_fd(),
                (&mut val as *mut u64).cast::<libc::c_void>(),
                core::mem::size_of::<u64>(),
            )
        };
        self.notified.store(false, Ordering::SeqCst);
    }

    /// Blocks until signaled via `eventfd`.
    fn wait_for_signal(&self) {
        let mut pfd = libc::pollfd {
            fd: self.event_fd.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: `pfd` is a valid pointer to 1 `pollfd`.
        let _ = unsafe { libc::poll(&mut pfd, 1, -1) };
    }
}

/// Cold-path control messages sent from the daemon loop to the telemetry worker.
enum ControlMsg {
    SyncStatus(DaemonStatus),
    AddWatcher(UnixStream),
    Shutdown,
}

/// Hot-path [`StateObserver`] pushing discrete transitions into the lock-free ring.
pub struct TelemetryObserver {
    transport: Arc<SharedTransport>,
}

impl StateObserver for TelemetryObserver {
    #[inline]
    fn on_state_event(&mut self, event: StateEvent<'_>) {
        let msg = RingMsg::from_state_event(event);
        if self.transport.ring.push(msg) {
            self.transport.signal();
        }
    }
}

/// Cold-path controller owned by `run_daemon` for syncing status snapshots,
/// handing off `cpit watch` client sockets, and shutting down cleanly.
pub struct TelemetryController {
    transport: Arc<SharedTransport>,
    ctrl_tx: mpsc::Sender<ControlMsg>,
    worker: Option<JoinHandle<()>>,
}

impl TelemetryController {
    /// Syncs the full cold-path status (active profile, virtual devices, physical device states).
    pub fn sync_status(&self, status: DaemonStatus) {
        let _ = self.ctrl_tx.send(ControlMsg::SyncStatus(status));
        self.transport.signal();
    }

    /// Hands off a connected `cpit watch` client socket to the telemetry worker.
    pub fn add_watcher(&self, stream: UnixStream) {
        let _ = self.ctrl_tx.send(ControlMsg::AddWatcher(stream));
        self.transport.signal();
    }

    /// Stops the background telemetry worker and removes `state.json`.
    pub fn shutdown(mut self) {
        self.shutdown_inner();
    }

    fn shutdown_inner(&mut self) {
        if let Some(handle) = self.worker.take() {
            let _ = self.ctrl_tx.send(ControlMsg::Shutdown);
            self.transport.signal();
            let _ = handle.join();
        }
    }
}

impl Drop for TelemetryController {
    fn drop(&mut self) {
        self.shutdown_inner();
    }
}

/// Spawns the background telemetry worker thread and returns the hot-path
/// [`TelemetryObserver`] plus cold-path [`TelemetryController`].
///
/// If `state_path` is `Some(path)`, the worker atomically writes `state.json`
/// on startup and on every discrete state transition, removing it on clean exit.
pub fn spawn_telemetry(
    state_path: Option<PathBuf>,
) -> io::Result<(TelemetryObserver, TelemetryController)> {
    spawn_telemetry_with_leds(state_path, None)
}

/// Spawns the background telemetry worker thread, optionally forwarding discrete
/// `layer`, `toggle`, and `signal` transitions to the off-hot-path LED worker.
pub fn spawn_telemetry_with_leds(
    state_path: Option<PathBuf>,
    led_tx: Option<LedStateSender>,
) -> io::Result<(TelemetryObserver, TelemetryController)> {
    let transport = Arc::new(SharedTransport::new()?);
    let (ctrl_tx, ctrl_rx) = mpsc::channel();

    let worker_transport = Arc::clone(&transport);
    let handle = thread::Builder::new()
        .name("cpit-telemetry".to_string())
        .spawn(move || {
            run_worker(worker_transport, ctrl_rx, state_path, led_tx);
        })?;

    let observer = TelemetryObserver {
        transport: Arc::clone(&transport),
    };
    let controller = TelemetryController {
        transport,
        ctrl_tx,
        worker: Some(handle),
    };
    Ok((observer, controller))
}

fn run_worker(
    transport: Arc<SharedTransport>,
    ctrl_rx: mpsc::Receiver<ControlMsg>,
    state_path: Option<PathBuf>,
    led_tx: Option<LedStateSender>,
) {
    let mut snapshot = TelemetrySnapshot::default();
    let mut watchers: Vec<UnixStream> = Vec::new();

    if let Some(ref path) = state_path {
        let _ = write_state_atomic(path, &snapshot);
    }

    let mut running = true;
    while running {
        transport.drain_signal();

        // 1. Drain all hot-path ring events first so transitions are applied in order.
        while let Some(msg) = transport.ring.pop() {
            if let Some(ref tx) = led_tx {
                match msg {
                    RingMsg::Layer { name, active } => tx.on_layer_changed(name.as_str(), active),
                    RingMsg::Toggle { name, active } => tx.on_toggle_changed(name.as_str(), active),
                    RingMsg::Signal { name, active } => tx.on_signal(name.as_str(), active),
                    RingMsg::Profile { .. } | RingMsg::DeviceGrab { .. } => {}
                }
            }
            if apply_ring_msg(&mut snapshot, msg) {
                publish(&state_path, &snapshot, &mut watchers);
            }
        }

        // 2. Drain cold-path control messages.
        loop {
            match ctrl_rx.try_recv() {
                Ok(ControlMsg::SyncStatus(status)) => {
                    if apply_status_sync(&mut snapshot, status) {
                        publish(&state_path, &snapshot, &mut watchers);
                    }
                }
                Ok(ControlMsg::AddWatcher(mut stream)) => {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_write_timeout(Some(Duration::from_millis(200)));
                    let mut initial = snapshot.clone();
                    initial.last_event = Some(TelemetryEvent::Snapshot);
                    if write_frame(&mut stream, &initial).is_ok() {
                        watchers.push(stream);
                    }
                }
                Ok(ControlMsg::Shutdown) => {
                    running = false;
                    break;
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    running = false;
                    break;
                }
            }
        }

        if !running {
            break;
        }

        // Check once more if new ring events arrived before sleeping.
        if transport.ring.head.load(Ordering::Relaxed)
            != transport.ring.tail.load(Ordering::Acquire)
        {
            continue;
        }

        transport.wait_for_signal();
    }

    // Drop watcher sockets so clients observe clean EOF.
    watchers.clear();

    // Remove state.json on clean daemon exit so overlays don't read stale state.
    if let Some(ref path) = state_path {
        let _ = fs::remove_file(path);
    }
}

/// Applies a hot-path [`RingMsg`] to `snapshot`. Returns `true` if state changed.
fn apply_ring_msg(snapshot: &mut TelemetrySnapshot, msg: RingMsg) -> bool {
    match msg {
        RingMsg::Profile { name } => {
            let name_str = name.as_str().to_string();
            snapshot.profile = name_str.clone();
            snapshot.layers.clear();
            snapshot.toggles.clear();
            snapshot.last_event = Some(TelemetryEvent::ProfileChanged { name: name_str });
            true
        }
        RingMsg::Toggle { name, active } => {
            let name_str = name.as_str().to_string();
            snapshot.toggles.insert(name_str.clone(), active);
            snapshot.last_event = Some(TelemetryEvent::ToggleChanged {
                name: name_str,
                active,
            });
            true
        }
        RingMsg::Layer { name, active } => {
            let name_str = name.as_str().to_string();
            if active {
                snapshot.layers.insert(name_str.clone());
            } else {
                snapshot.layers.remove(&name_str);
            }
            snapshot.last_event = Some(TelemetryEvent::LayerChanged {
                name: name_str,
                active,
            });
            true
        }
        RingMsg::Signal { name, active } => {
            snapshot.last_event = Some(TelemetryEvent::Signal {
                name: name.as_str().to_string(),
                active,
            });
            true
        }
        RingMsg::DeviceGrab { device_id, grabbed } => {
            let id_str = device_id.as_str().to_string();
            let dev_state = if grabbed {
                PhysicalDeviceState::Grabbed
            } else {
                PhysicalDeviceState::Released
            };
            snapshot.devices.insert(id_str.clone(), dev_state);
            snapshot.last_event = Some(TelemetryEvent::DeviceGrabChanged {
                device_id: id_str,
                grabbed,
            });
            true
        }
    }
}

/// Reconciles cold-path `DaemonStatus` (devices & virtual devices) into `snapshot`.
/// Returns `true` if any field changed.
fn apply_status_sync(snapshot: &mut TelemetrySnapshot, status: DaemonStatus) -> bool {
    let mut devices = BTreeMap::new();
    for entry in status.physical_devices {
        devices.insert(entry.id, entry.state);
    }

    let profile_changed = snapshot.profile != status.active_profile;
    let changed = profile_changed
        || snapshot.devices != devices
        || snapshot.virtual_devices != status.virtual_devices;

    if !changed {
        return false;
    }

    if profile_changed {
        snapshot.profile = status.active_profile.clone();
        snapshot.layers.clear();
        snapshot.toggles.clear();
        snapshot.last_event = Some(TelemetryEvent::ProfileChanged {
            name: status.active_profile,
        });
    } else {
        snapshot.last_event = Some(TelemetryEvent::DevicesSynced);
    }

    snapshot.devices = devices;
    snapshot.virtual_devices = status.virtual_devices;
    true
}

fn publish(
    state_path: &Option<PathBuf>,
    snapshot: &TelemetrySnapshot,
    watchers: &mut Vec<UnixStream>,
) {
    if let Some(ref path) = state_path {
        let _ = write_state_atomic(path, snapshot);
    }
    watchers.retain_mut(|stream| write_frame(stream, snapshot).is_ok());
}

/// Atomically writes `snapshot` as JSON to `path` via a sibling temporary file + `rename`.
pub fn write_state_atomic(path: &Path, snapshot: &TelemetrySnapshot) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let payload = serde_json::to_vec(snapshot)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;

    let tmp_name = format!(
        ".{}.tmp.{}",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("state.json"),
        std::process::id()
    );
    let tmp_path = path.with_file_name(tmp_name);

    {
        let mut f = fs::File::create(&tmp_path)?;
        f.write_all(&payload)?;
        f.flush()?;
    }

    fs::rename(&tmp_path, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_str_handles_ascii_and_utf8_truncation() {
        let s = InlineStr::<8>::from_str_trunc("hello");
        assert_eq!(s.as_str(), "hello");

        let exact = InlineStr::<5>::from_str_trunc("hello world");
        assert_eq!(exact.as_str(), "hello");

        // Multi-byte UTF-8: each emoji is 4 bytes; buffer of 6 bytes must truncate cleanly to 4.
        let utf8 = InlineStr::<6>::from_str_trunc("🎮🎯");
        assert_eq!(utf8.as_str(), "🎮");
    }

    #[test]
    fn spsc_ring_fifo_wraparound_and_full() {
        let ring = SpscRing::<4>::new();
        for i in 0..4u8 {
            let msg = RingMsg::Toggle {
                name: InlineStr::from_str_trunc(&format!("t{i}")),
                active: i % 2 == 0,
            };
            assert!(ring.push(msg));
        }
        // Full at capacity 4.
        assert!(!ring.push(RingMsg::Profile {
            name: InlineStr::from_str_trunc("overflow"),
        }));

        // Drain 2, push 2 more to exercise wrap-around.
        assert_eq!(
            ring.pop(),
            Some(RingMsg::Toggle {
                name: InlineStr::from_str_trunc("t0"),
                active: true,
            })
        );
        assert_eq!(
            ring.pop(),
            Some(RingMsg::Toggle {
                name: InlineStr::from_str_trunc("t1"),
                active: false,
            })
        );
        assert!(ring.push(RingMsg::Layer {
            name: InlineStr::from_str_trunc("precision"),
            active: true,
        }));
        assert!(ring.push(RingMsg::DeviceGrab {
            device_id: InlineStr::from_str_trunc("g920"),
            grabbed: false,
        }));

        // Drain remaining 4 in exact FIFO order.
        assert!(matches!(ring.pop(), Some(RingMsg::Toggle { .. })));
        assert!(matches!(ring.pop(), Some(RingMsg::Toggle { .. })));
        assert_eq!(
            ring.pop(),
            Some(RingMsg::Layer {
                name: InlineStr::from_str_trunc("precision"),
                active: true,
            })
        );
        assert_eq!(
            ring.pop(),
            Some(RingMsg::DeviceGrab {
                device_id: InlineStr::from_str_trunc("g920"),
                grabbed: false,
            })
        );
        assert_eq!(ring.pop(), None);
    }

    #[test]
    fn snapshot_transitions_and_atomic_file_lifecycle() {
        let tmp_dir =
            std::env::temp_dir().join(format!("cpit_telemetry_unit_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp_dir);
        let state_path = tmp_dir.join("state.json");

        let (mut obs, ctrl) = spawn_telemetry(Some(state_path.clone())).expect("spawn");
        obs.on_state_event(StateEvent::ProfileChanged { name: "sim" });
        obs.on_state_event(StateEvent::LayerChanged {
            name: "precision",
            active: true,
        });
        obs.on_state_event(StateEvent::ToggleChanged {
            name: "override_shutdown",
            active: true,
        });

        // Poll briefly for background thread to flush state.json.
        let mut parsed: Option<TelemetrySnapshot> = None;
        for _ in 0..50 {
            if let Ok(text) = fs::read_to_string(&state_path) {
                if let Ok(snap) = serde_json::from_str::<TelemetrySnapshot>(&text) {
                    if snap.toggles.get("override_shutdown") == Some(&true) {
                        parsed = Some(snap);
                        break;
                    }
                }
            }
            thread::sleep(Duration::from_millis(10));
        }

        let snap = parsed.expect("state.json should reflect telemetry updates");
        assert_eq!(snap.profile, "sim");
        assert!(snap.layers.contains("precision"));
        assert_eq!(snap.toggles.get("override_shutdown"), Some(&true));
        assert_eq!(
            snap.last_event,
            Some(TelemetryEvent::ToggleChanged {
                name: "override_shutdown".to_string(),
                active: true,
            })
        );

        ctrl.shutdown();
        assert!(
            !state_path.exists(),
            "state.json should be removed on clean shutdown"
        );
        let _ = fs::remove_dir_all(&tmp_dir);
    }
}
