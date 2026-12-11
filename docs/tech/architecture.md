# CPit Technical Architecture

## Overview

CPit is a single-binary, Rust-based Linux input remapping daemon and Steam launcher built around a **Two-World Architecture** that separates cold configuration/compilation from a zero-lock, zero-allocation hot path.

```text
Cold Path (startup / hot-reload)
  ~/.config/cpit/{devices,profiles}/*.lua
      │  mlua (Lua 5.4)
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
  IPC sock  ──▶ launch / profile / reload / release / grab / status / stop
```

## Hot-Path Design
- **Single-Threaded `epoll` Loop**: Owns all physical `evdev` FDs, virtual `uinput` FDs, `udev`, `timerfd`, `inotify`, and IPC socket connections. Eliminates mutexes, per-device threads, and hot-path data races by construction.
- **O(1) Dispatch**: Physical events are indexed directly by `(device_idx, ev_type, ev_code)` into pre-allocated dense arrays—no hashmaps, string lookups, or dynamic dispatch (`Box<dyn ...>`).
- **Zero Allocations**: Output events are emitted into a fixed-capacity stack buffer (`OutBuf`) and written directly to the target `uinput` FD.
- **Response Curves**: Exponent/gamma, cubic (`a*x^3 + (1-a)*x`), and custom piecewise-linear curves are precompiled into compact L1-resident lookup/interpolation tables at profile compile time.

## Virtual Device Lifecycle (Diffing)
CPit supports four `uinput` device types:
- `CPit V-Keyboard`
- `CPit V-Mouse`
- `CPit V-Joystick` (8 analog axes, 2 hats, 56 buttons)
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

## Designed-In v2 Extension Hooks
- **Force Feedback / Haptics**: Dedicated off-hot-path FF worker reading `UI_FF_UPLOAD` / `UI_FF_ERASE` / `EV_FF` from `V-Joystick`/`V-Gamepad` and forwarding `EVIOCSFF` to the profile's `ff_target` device so blocking USB writes never stall input `epoll`.
- **State Telemetry**: Internal `StateObserver` hook firing on discrete state transitions (profile change, named toggle flip, layer change, grab/release) into a non-blocking background writer producing `$XDG_RUNTIME_DIR/cpit/state.json` (for MangoHud) and `cpit watch --json`.
