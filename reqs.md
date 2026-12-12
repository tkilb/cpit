# CPit Requirements

## Summary

CPit is a high-performance Linux input remapping daemon and Steam launcher designed as a clean, auditable successor to [MoltenGamepad](https://github.com/jgeumlek/MoltenGamepad) (including personal fork additions in `molten-gamepad`) and `molten-driver`.

CPit focuses on single-user cockpit/sim-pit and general gaming setups (HOTAS, wheels, pedals, gamepads, keyboards, mice), eliminating MoltenGamepad's multi-player slot manager, per-device threading overhead, recursive-lock profile trees, and permission-mutating device hiding.

## Related References

- Local fork reference: `~/Git/molten-gamepad` (virtual joystick, pedal/axis translators, toggle, pulse, outer deadzone, profile hot-reload)
- Local launcher reference: `~/Git/molten-driver` (Steam `AppId` resolution and passthrough game launch)

---

## Core Architecture & Tech Stack

- **Language**: Rust (LLVM-optimized native code, zero GC pauses, compile-time data-race safety).
- **Two-World Architecture**:
  - **Hot Path**: Single-threaded `epoll` event loop owning all physical `evdev` FDs, virtual `uinput` FDs, `udev` hotplug FD, `timerfd` (for pulse/timing translators), `inotify` FD (for config hot-reload), and Unix socket IPC FD. Zero mutexes, zero heap allocations, and zero Lua execution on the hot path.
  - **Cold Path**: Lua config evaluation, strict validation, and compilation into a flat, dense `CompiledProfile` indexed directly by `(device_id, ev_type, ev_code)` for O(1) dispatch.
- **No External Translator Plugins**: All translators are baked into Rust as small, pure, auditable state machines compiled directly into the binary.

---

## Functional Requirements (v1)

### 1. Virtual Devices

CPit manages four virtual `uinput` device types:

- **CPit V-Keyboard**: Full standard Linux keyboard key set.
- **CPit V-Mouse**: Relative X/Y movement, vertical/horizontal scroll wheels, mouse buttons.
- **CPit V-Joystick**: High-capacity sim/HOTAS joystick (8 analog axes: `ABS_X/Y/Z/RX/RY/RZ/THROTTLE/RUDDER`, 2 hats: `ABS_HAT0/1`, 56 buttons).
- **CPit V-Gamepad**: Standard Xbox 360 (`xpad`) mimic gamepad for XInput/SDL games.

**Profile-Driven Visibility & Diffing**:

- Each profile explicitly declares which virtual devices are enabled (allowing games to see only `CPit V-Joystick` or only `CPit V-Gamepad`, avoiding device conflicts).
- On **profile switch**, CPit diffs active vs. desired virtual devices—creating only newly enabled ones and destroying disabled ones.
- On **hot-reload of the same profile**, unchanged virtual devices remain open and undisturbed so running games never see a controller disconnect.

### 2. Physical Device Matching & Grabbing

- Match physical `/dev/input/event*` devices via `udev` (startup enumeration + live hotplug) using `vendor`/`product`, `name`, or `phys`.
- **Exclusive Grab (`EVIOCGRAB`)**: Enabled by default (`grab = true`) on matched devices so games do not receive duplicate raw events.
- **Optional Override**: Per-device `grab = false` flag in Lua (e.g., for passive keyboard/mouse listeners).
- **No Permission Hacks**: CPit never runs `chmod` or mutates `/dev/input` node permissions; kernel automatically releases `EVIOCGRAB` if FDs close or the process exits.
- **Device-Level Calibration & Inversion**: Support per-axis `invert = true` and input range normalization at the device definition level (e.g., for inverted hardware pedals like Logitech G920) as well as per-translator overrides.

### 3. Single-Instance Daemon, CLI & Steam Integration

A single `cpit` binary provides daemon, launcher, and control commands over a Unix domain socket (`$XDG_RUNTIME_DIR/cpit.sock`), with single-instance enforcement via `flock` lockfile (`$XDG_RUNTIME_DIR/cpit.lock`).

- **`cpit daemon`**: Starts the daemon (fails cleanly if another instance is already running). Supports optional `systemd --user` service usage.
- **`cpit launch [--no-revert] [--] <command...>`**: Assumes `molten-driver`'s Steam launch capabilities:
  - Extracts Steam App ID from passthrough arguments (`AppId=<id>`) and/or `SteamAppId` environment variable.
  - Resolves the matching Lua profile.
  - Auto-starts `cpit daemon` on demand if not already running (waiting until IPC and V-Devices are ready).
  - Instructs the daemon to switch to the matched profile.
  - Executes and waits on the passthrough game command.
  - On game exit (unless `--no-revert` is passed), reverts the daemon to the `idle` profile—destroying virtual devices and closing physical FDs (immediately releasing `EVIOCGRAB`).
- **`cpit profile <name>`**: Manually switch active profile (including `idle`).
- **`cpit reload`**: Manually trigger hot-reload of the active profile.
- **`cpit release [device]`**: Clears held virtual outputs and releases `EVIOCGRAB` on all (or one named) physical device while keeping the daemon and active Virtual Devices alive for mid-game troubleshooting.
- **`cpit grab [device]`** (alias `cpit resume`): Re-acquires `EVIOCGRAB` and resumes routing inputs.
- **`cpit status`**: Reports daemon status, active profile, active virtual devices, physical device states (`grabbed`, `released`, `disconnected`), and any pending `todo` placeholders.
- **`cpit todo [profile]`**: Lists all unmapped `todo(...)` placeholders (both inline device inputs and profile-level `unmapped` inventory) so you can audit and finish remapping game actions.
- **`cpit stop`**: Cleanly shuts down the running daemon.

### 4. Lua Configuration (`~/.config/cpit/`)

- **`devices/<name>.lua`**:
  - Device `id` defaults to the filename stem (e.g., `devices/g920.lua` → `"g920"`), with an optional explicit `id = "..."` override inside the file (duplicate IDs fail validation).
  - Physical matcher (`vendor`/`product`, `match.name` for kernel evdev name, or `phys`), `grab` flag (default `true`), optional `ff_target` flag (reserved for v2), per-axis calibration/inverts, and named event aliases.
- **`profiles/<name>.lua`**:
  - Optional `steam_app_id` (single ID or list of IDs), `virtual_devices` enable flags, optional per-profile `devices` overrides (e.g., `grab`, `ff_target`), and `mappings` keyed by device `id`.
  - CPit only opens/grabs physical devices referenced by the active profile.
- **Action Inventory & Placeholders (`todo` / `unmapped`)**:
  - Profiles support `todo(...)` placeholders both **inline** on physical inputs (e.g., `BTN_THUMB2 = todo("Override Shutdown")`) and in a top-level **`unmapped = { ... }`** inventory list (with optional `out`/`default` target and `note`) so users can catalog all game actions first and bind them later.
  - Placeholders compile to zero-cost no-ops on the hot path (never grabbing a device that only has placeholders) and stand out prominently in load/reload logs, `cpit status`, and `cpit todo [profile]`.
- Strict validation on load: unknown device IDs, unknown event names/aliases, invalid ranges, duplicate device IDs, or Lua syntax errors produce clear diagnostics.

### 5. Built-in Translators (v1)

All axis/pedal/relative translators support `invert = true` overrides:

- **Direct / Passthrough**: `btn_to_btn` (gamepad/joy/key/mouse), `axis_to_axis` (invert, inner deadzone, outer deadzone, sensitivity, response curves), `btn_to_axis`, `btn_to_rel`, `axis_to_rel` (with response curves).
- **Response Curves** (usable on `axis_to_axis`, `axis_to_rel`, and `thumbstick`, and switchable on the fly via `layer`/`shift` for precision/sniper modes):
  - **Exponent / Gamma**: `curve = 2.0` (`1.0` linear, `> 1.0` finer center precision, `< 1.0` faster center response).
  - **Cubic / S-curve**: `cubic = 0.5` (fast `a*x^3 + (1-a)*x` polynomial, zero `powf`).
  - **Custom Piecewise Points**: `points = { {0.0, 0.0}, {0.3, 0.1}, {0.7, 0.5}, {1.0, 1.0} }` (symmetric by default, or full `-1..1` asymmetric), compiled into a fast lookup/interpolation table at load time.
- **Threshold / Band**: `axis_to_btn` (threshold/direction), `pedal_to_btn`, `pedal_to_numpad` (configurable axis bands).
- **Stateful / Timing**: `toggle` (latching button with optional `name` for v2 telemetry), `pulse` (timed press/release burst driven by `timerfd`), `multi` (one input → multiple outputs).
- **Group / Modifiers**: `chord` (multi-button combo), `layer` / `shift` (hold modifier to switch active bindings/curves, with optional `name`), `thumbstick` (2-axis radial deadzone + radial curve).

### 6. Hot-Reloading

- Automatic `inotify` watching of `~/.config/cpit/` integrated into the main `epoll` loop (debounced ~100 ms for editor atomic saves), plus manual `cpit reload`.
- **Fail-Safe**: If a modified Lua file fails to parse or validate, log the error and keep the last known-good compiled profile active.
- **No Stuck Inputs**: Clear all held virtual outputs before swapping in the new compiled profile.

---

## Designed-In Extensions (v2 — Architectural Hooks in v1)

1. **Force Feedback & Haptics**:
   - Architecture accounts for a dedicated off-hot-path FF worker (so blocking USB `EVIOCSFF` ioctls never stall input `epoll`).
   - v1 includes `ff_target` device config field, `O_RDWR` open-mode plumbing, and extensible V-Joystick / V-Gamepad FF descriptor hooks.
2. **State Telemetry (MangoHud / Waybar / Overlays)**:
   - Event-driven updates on discrete state transitions only (profile switch, named toggle flip, active layer change, device grab/release)—never raw axis ticks.
   - Off-hot-thread non-blocking channel writing an atomic RAM-backed `$XDG_RUNTIME_DIR/cpit/state.json` plus streaming `cpit watch --json` over IPC.
   - v1 includes optional `name` fields on `toggle`/`layer` and an internal `StateObserver` hook.

## Planned Extensions (v3 — Performance Tuning)

1. **Real-Time Scheduling & Memory Locking**:
   - Configure `CPUSchedulingPolicy=fifo` (or elevated `Nice`) and `MemoryLock=yes` (`mlockall`) in `systemd/cpit.service` (and/or optional daemon startup flags) to prevent scheduler preemption and page faults under heavy game CPU/disk load.
2. **Eliminate Redundant `EAGAIN` `read()` Syscalls**:
   - In level-triggered `epoll` event draining (`DaemonState::process_device_events`), break early when `read_count < event_buf.len()` instead of forcing a second `read()` syscall just to observe `WouldBlock`.
3. **Release Build Profile Tuning**:
   - Add an explicit `[profile.release]` in `Cargo.toml` (`lto = "fat"`, `codegen-units = 1`, `panic = "abort"`, `strip = true`) for cross-module hot-path inlining and smaller binary/instruction-cache footprint.
4. **Eliminate Hot-Path Stack Zeroing & Output Demux Copies**:
   - Replace per-call zero-initialized stack buffers in `LinuxEvdev::read_events` and `LinuxUinput::write_events` with `MaybeUninit` or reusable struct-owned buffers.
   - Pre-bucket `DaemonState`'s output buffer by `VirtualDeviceKind` (4 fixed buffers) to eliminate the stack `per_dev` demux array zeroing and double-copy in `flush_out_buf()`.
5. **Structural Ceiling Evaluation (Optional / Trade-Off Gated)**:
   - Evaluate whether `io_uring` batching or optional `hidraw` bypass is ever justified by real-hardware latency measurements; only adopt if profiling shows measurable end-to-end benefit without compromising CPit's clean `evdev` architecture.

---

## Non-Functional Requirements & Considerations

- **Performance First**: Performance always takes precedence over code patterns on the hot path (flat arrays, zero allocations, zero locks, zero Lua calls), while keeping module boundaries clean and auditable.
- **Testing**:
  - Comprehensive unit tests for every translator (including edge cases, deadzones, inverts, timing/pulse with fake clocks, and stuck-output clearing).
  - Integration tests driving the full daemon loop via trait-abstracted fake `evdev`/`uinput`/`timerfd`/`inotify`/IPC backends (no real hardware required).
  - Concurrency and race-condition tests covering single-instance locking, IPC client/daemon races, hot-reload debouncing, and rapid profile switches.
