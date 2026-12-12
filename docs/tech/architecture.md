# CPit Technical Architecture

## Overview

CPit is a single-binary, Rust-based Linux input remapping daemon and Steam launcher built around a **Two-World Architecture** that separates cold configuration/compilation from a zero-lock, zero-allocation hot path.

```text
Cold Path (startup / hot-reload)
  ~/.config/cpit/{devices,profiles}/*.{yaml,yml}
      │  serde_yaml_ng (declarative YAML)
      ▼
  Typed IR + Strict Validation
      │  compiler::compile()
      ▼
  Immutable CompiledProfile (flat arrays, precomputed curve LUTs)
      │  atomic swap between epoll iterations (+ clear_outputs)
      ▼
Hot Path (single-threaded epoll loop)
  evdev FDs ──▶ O(1) array lookup ──▶ Translator enum ──▶ uinput FDs
  udev FD   ──▶ hotplug connect/disconnect
  timerfd   ──▶ pulse / timing deadlines
  inotify   ──▶ debounced fail-safe hot-reload
  IPC sock  ──▶ launch / profile / reload / release / grab / status / watch / stop
  Telemetry ──▶ lock-free SPSC ring + eventfd ──▶ bg thread ──▶ state.json + watch stream
  Force FB  ──▶ dup'd uinput/evdev FDs ──▶ bg thread ──▶ EVIOCSFF / EVIOCRMFF / EV_FF
```

## Hot-Path Design
- **Single-Threaded `epoll` Loop**: Owns all physical `evdev` FDs, virtual `uinput` FDs, `udev`, `timerfd`, `inotify`, and IPC socket connections. Eliminates mutexes, per-device threads, and hot-path data races by construction.
- **O(1) Dispatch**: Physical events are indexed directly by `(device_idx, ev_type, ev_code)` into pre-allocated dense arrays—no hashmaps, string lookups, or dynamic dispatch (`Box<dyn ...>`).
- **Zero Allocations**: Output events are emitted into a fixed-capacity stack buffer (`OutBuf`) and written directly to the target `uinput` FD.
- **Response Curves**: Exponent/gamma, cubic (`a*x^3 + (1-a)*x`), and custom piecewise-linear curves are precompiled into compact L1-resident lookup/interpolation tables at profile compile time.

### Measured Hot-Path Performance (`cargo bench --bench hot_path`)
Verified with `tests/hot_path_zero_alloc.rs` (**0 heap allocations** across 8,000+ `handle_event` / `handle_tick` / `reset_all` calls):

| Hot-Path Operation | Mean Latency | Throughput |
| :--- | ---: | ---: |
| `handle_event/btn_to_btn` | ~11.9 ns | ~84M events/sec |
| `handle_event/pedal_to_numpad` (5-band + hysteresis) | ~21.2 ns | ~47M events/sec |
| `handle_event/axis_linear` (deadzone + scale) | ~32.4 ns | ~31M events/sec |
| `handle_event/axis_cubic_curve` | ~37.2 ns | ~27M events/sec |
| `handle_event/layer_sniper_lut` (shift layer + LUT) | ~42.1 ns | ~24M events/sec |
| `handle_event/axis_lut_curve` (exponent LUT) | ~42.3 ns | ~24M events/sec |
| `handle_event/thumbstick_radial` (radial DZ + LUT) | ~51.6 ns | ~19M events/sec |

## Virtual Device Lifecycle (Diffing)
CPit supports four `uinput` device types:
- `CPit V-Keyboard`
- `CPit V-Mouse`
- `CPit V-Joystick` (8 Windows DirectInput analog axes, 2 hats, 56 buttons)
- `CPit V-Gamepad` (Xbox 360 / `xpad` mimic)

When switching profiles:
1. Clear all held outputs on currently active virtual devices.
2. Diff active vs. desired virtual device flags: create newly enabled devices and destroy disabled ones.
3. On same-profile hot-reload with identical virtual device flags, keep existing `uinput` FDs open so running games never experience a disconnect.
4. On switching to `idle`, destroy all virtual devices and close all physical `evdev` FDs (releasing `EVIOCGRAB` immediately).

## Physical Device Grabbing & Troubleshooting
- Matched devices are opened `O_RDONLY` (or `O_RDWR` when `ff_target = true` in v2) and exclusively grabbed via `ioctl(fd, EVIOCGRAB, 1)` unless `grab = false` is set.
- CPit never modifies `/dev/input` permissions; if CPit exits or crashes, the kernel automatically releases all grabs.
- `cpit release [device]` clears held virtual outputs and calls `EVIOCGRAB(0)` without closing active virtual devices, allowing mid-game troubleshooting; `cpit grab [device]` re-acquires the grab.

## Testability & Race-Condition Coverage
- All Linux I/O (`evdev`, `uinput`, `udev`, `timerfd`, `inotify`) sits behind narrow Rust traits (`src/io/traits.rs`).
- Integration tests drive the full daemon state machine with deterministic in-memory fakes (no real hardware required).
- Concurrency tests exercise `flock` single-instance contention, concurrent IPC clients, and rapid profile switches/reloads.

## State Telemetry (v2 — Implemented)
- **Zero-Alloc, Zero-Lock Hot Path**: `TelemetryObserver` implements `StateObserver` using a pre-allocated 256-slot lock-free SPSC ring buffer with stack-allocated `InlineStr<64>` payloads and a coalesced non-blocking `eventfd` wakeup (`src/telemetry.rs`). Proven to perform **0 heap allocations** on the hot-path thread (`tests/hot_path_zero_alloc.rs`).
- **Off-Hot-Path Worker Thread**: Owns the canonical `TelemetrySnapshot` (`profile`, `layers`, `toggles`, `devices`, `virtual_devices`, `last_event`), atomically writes `$XDG_RUNTIME_DIR/cpit/state.json` via sibling temp file + `rename` (removed on clean daemon exit), and owns all connected `cpit watch` Unix sockets so slow or disconnected subscribers can never stall `epoll`.
- **Discrete Transitions Only**: Emits only on profile switch, named toggle flip, active layer change, device grab/release, or hotplug sync—never on raw axis ticks.

## Force Feedback & Haptics (v2 — Implemented)
- **Virtual Device FF Descriptors**: When a profile designates a physical `ff_target: true` device (at most one per profile, enforced by `compiler::compile()`), `CPit V-Joystick` and `CPit V-Gamepad` are created with `ff_effects_max = 16` and `EV_FF` bits (`FF_RUMBLE`, `FF_PERIODIC`, `FF_CONSTANT`, `FF_SPRING`, `FF_FRICTION`, `FF_DAMPER`, `FF_INERTIA`, `FF_RAMP`, `FF_GAIN`, `FF_AUTOCENTER`). V-Device diffing recreates a V-Device only if its FF capability flag changes.
- **Off-Hot-Path FF Worker (`src/ff.rs`)**: A dedicated background thread (`cpit-ff`) receives duplicated FDs (`F_DUPFD_CLOEXEC`) for active FF-enabled virtual devices and the `O_RDWR` physical `ff_target` device, polling `uinput` for `EV_UINPUT` (`UI_FF_UPLOAD`, `UI_FF_ERASE`) and `EV_FF` (play/stop, `FF_GAIN`, `FF_AUTOCENTER`). Blocking USB `EVIOCSFF` / `EVIOCRMFF` ioctls never touch the input `epoll` loop.
- **Fail-Safe & No Stuck Motors**: Every `UI_BEGIN_FF_UPLOAD` / `UI_BEGIN_FF_ERASE` is unconditionally paired with `UI_END_FF_UPLOAD` / `UI_END_FF_ERASE` (even if the physical device is disconnected), and all uploaded effects are stopped and erased on profile switch, `cpit release`, disconnect, or daemon shutdown.
