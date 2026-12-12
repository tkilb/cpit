# CPit Implementation Plan

## Workspace & Module Architecture

Single Rust crate (or small workspace if CLI/core separation is helpful; single crate with clean modules keeps build times fast and auditing simple):

```text
cpit/
├── AGENTS.md                     # Repo-level AI guardrails, invariants, and session protocol
├── .planning/
│   └── STATE.md                  # Persistent cross-session agent state & decision log
├── docs/
│   ├── tech/                     # Architecture, hot-path invariants, IPC/uinput internals
│   └── user/                     # End-user setup, Lua config guide, Steam & CLI reference
├── scripts/
│   └── verify.sh                 # Single idempotent verification gate (fmt, clippy, test)
├── Cargo.toml
├── systemd/
│   └── cpit.service              # Optional systemd --user unit
├── src/
│   ├── main.rs                   # CLI entrypoint (clap)
│   ├── cli/                      # Subcommands: daemon, launch, profile, reload, release, grab, status, stop
│   ├── protocol.rs               # Length-prefixed JSON/bincode IPC messages over Unix socket
│   ├── config/
│   │   ├── mod.rs                # XDG config discovery (~/.config/cpit/)
│   │   ├── ir.rs                 # Typed IR for DeviceConfig, ProfileConfig, TranslatorSpec
│   │   ├── lua.rs                # mlua sandbox loader + DSL helpers (key, joy_btn, axis, etc.)
│   │   └── validate.rs           # Strict validation (event codes, ranges, unique Steam App IDs)
│   ├── compiler/
│   │   └── mod.rs                # IR -> flat, zero-alloc CompiledProfile dispatch tables
│   ├── translators/
│   │   ├── mod.rs                # Translator enum (static dispatch, no Box<dyn> on hot path)
│   │   ├── axis.rs               # axis_to_axis, axis_to_btn, axis_to_rel, pedal_to_btn, pedal_to_numpad
│   │   ├── button.rs             # btn_to_btn, btn_to_axis, btn_to_rel
│   │   ├── stateful.rs           # toggle, pulse, multi
│   │   └── group.rs              # chord, layer/shift, thumbstick
│   ├── io/
│   │   ├── traits.rs             # EvdevSource, UinputSink, HotplugMonitor, Clock/Timer, ConfigWatcher
│   │   ├── evdev.rs              # Linux evdev reader + EVIOCGRAB + O_RDONLY/O_RDWR
│   │   ├── uinput.rs             # CPit V-Keyboard, V-Mouse, V-Joystick, V-Gamepad builders + FF hooks
│   │   ├── udev.rs               # libudev enumeration + monitor FD
│   │   ├── timer.rs              # Linux timerfd wrapper
│   │   ├── watcher.rs            # Linux inotify wrapper + debounce
│   │   └── ipc.rs                # UnixListener + flock single-instance lock
│   └── daemon/
│       ├── mod.rs                # Single-threaded epoll event loop
│       ├── state.rs              # Active profile, virtual device diffing, device grab/release, StateObserver hook
│       └── hot_reload.rs         # Fail-safe reload orchestration + clear_outputs()
└── tests/
    ├── fake_io.rs                # In-memory EvdevSource, UinputSink, FakeClock, FakeHotplug
    ├── integration_pipeline.rs   # End-to-end Lua -> compile -> event -> virtual output assertions
    ├── integration_lifecycle.rs  # Profile switching, V-Device diffing, release/grab, hot-reload fail-safe
    └── concurrency.rs            # Single-instance lock races, concurrent IPC clients, rapid reload/switch
```

### Hot-Path Invariants (Enforced Throughout)
1. **Zero heap allocations** inside `handle_event()` (stack/fixed-capacity output buffer, static `enum` dispatch for translators).
2. **Zero locks** on the input event loop (single owner of all mutable hot-path state).
3. **Zero Lua calls** on the input event loop (Lua only runs during cold load/reload).
4. **Clean output reset**: Every profile swap, hot-reload, or `release` clears all currently held keys/buttons/axes before detaching.

---

## Phased Build Plan

### Phase 1: Core Types, Translators & Compiler (Pure Rust, 100% Hardware-Free)
- Initialize Cargo project (`evdev-rs` or raw `nix`/`libc` + `input-linux-sys`, `mlua`, `clap`, `serde`).
- Define canonical event types, `VirtualDeviceKind` (`VKeyboard`, `VMouse`, `VJoystick`, `VGamepad`), output event buffer (`ArrayVec` / fixed stack buffer), and `StateObserver` no-op trait (v2 telemetry hook).
- Implement all v1 translators as pure state machines with explicit `reset(&mut self, out: &mut OutBuf)` methods:
  - `btn_to_btn`, `axis_to_axis` (invert, inner/outer deadzone, sensitivity, response curves: exponent/gamma, cubic, and custom piecewise control points via precompiled LUT/interpolation), `btn_to_axis`, `btn_to_rel`, `axis_to_rel` (with curves)
  - `axis_to_btn`, `pedal_to_btn`, `pedal_to_numpad`
  - `toggle`, `pulse` (clock/deadline-driven), `multi`
  - `chord`, `layer`/`shift` (including on-the-fly curve switching), `thumbstick` (radial deadzone + radial curve)
- Implement `compiler::compile()` turning typed IR into flat, O(1)-indexed `CompiledProfile`.
- **Tests**: Unit tests for every translator (normal operation, invert at device & translator level, deadzone boundaries, pulse timing, toggle/layer state, `reset()` clearing held outputs).

### Phase 2: Lua Configuration Engine & Validation
- Embed `mlua` (Lua 5.4) with a clean, declarative DSL for `~/.config/cpit/devices/*.lua` and `profiles/*.lua`.
- Support device matching (`vendor`/`product`, `name`, `phys`), `grab` (default `true`), `ff_target` (reserved for v2), per-axis calibration/invert, and event aliases.
- Support profile `steam_app_id` (single or list), `virtual_devices` visibility flags, and translator helper constructors.
- Implement strict validation with clear error messages (invalid event names, duplicate Steam App IDs, unknown devices/aliases).
- **Tests**: Unit tests for valid configs, malformed Lua, invalid event codes, device-level + translator-level invert composition, and Steam App ID lookup.

### Phase 3: Linux I/O Layer (`evdev`, `uinput`, `udev`, `timerfd`, `inotify`, IPC)
- Define I/O traits (`EvdevSource`, `UinputSink`, `HotplugMonitor`, `Timer`, `ConfigWatcher`) so the daemon core is decoupled from Linux syscalls.
- Implement real `uinput` builders for:
  - `CPit V-Keyboard`
  - `CPit V-Mouse`
  - `CPit V-Joystick` (8 axes, 2 hats, 56 buttons; extensible FF hook)
  - `CPit V-Gamepad` (Xbox 360 / `xpad` descriptor; extensible FF hook)
- Implement `evdev` wrapper with `EVIOCGRAB` support, `O_RDONLY`/`O_RDWR` open modes, and axis `absinfo` querying for normalization.
- Implement `udev` enumeration + hotplug monitor, `timerfd`, `inotify` (debounced), and `flock` + Unix domain socket IPC in `$XDG_RUNTIME_DIR`.
- **Tests**: Trait-level contract tests + gated Linux smoke tests for `uinput` device creation (when `/dev/uinput` is accessible).

### Phase 4: Daemon Event Loop, Hot-Reload & Virtual Device Diffing
- Build the single-threaded `epoll` daemon loop multiplexing `evdev`, `udev`, `timerfd`, `inotify`, and IPC socket FDs.
- Implement profile-driven virtual device diffing:
  - Switching profiles creates newly enabled V-Devices and destroys disabled ones.
  - Reloading the same profile with identical V-Device flags preserves existing `uinput` FDs.
  - Switching to `idle` clears outputs, destroys V-Devices, and closes physical FDs (releasing `EVIOCGRAB`).
- Implement `release [device]` / `grab [device]` (clearing held outputs and toggling `EVIOCGRAB` without disturbing active V-Devices).
- Implement fail-safe `inotify` hot-reload (invalid Lua logs an error and preserves the active profile).
- **Tests**: Full integration tests using `tests/fake_io.rs` covering event routing, hotplug connect/disconnect, V-Device diffing, mid-game `release`/`grab`, and fail-safe hot-reload.

### Phase 5: CLI & Steam Launcher (`cpit launch`)
- Implement `cpit daemon`, `cpit launch [--no-revert]`, `cpit profile`, `cpit reload`, `cpit release`, `cpit grab`, `cpit status`, `cpit todo [profile]`, and `cpit stop`.
- `cpit launch`:
  - Parse `AppId=<id>` from args and fallback to `SteamAppId` env var.
  - Auto-start `cpit daemon` if not running and wait for socket readiness.
  - Switch to matched profile, run passthrough command, and revert to `idle` on exit (unless `--no-revert`).
- Add optional `systemd/cpit.service` unit file.
- **Tests**: Integration tests for `cpit launch` argument parsing, auto-start, revert-on-exit, `--no-revert`, and **concurrency/race tests** (simultaneous daemon starts contesting `flock`, concurrent IPC commands, rapid profile switches + hot-reloads).

### Phase 6: Benchmarking & Real-Hardware Polish
- Microbenchmark hot-path `handle_event()` throughput and p99 latency (`criterion`) to verify sub-microsecond native dispatch and zero allocations.
- Real-hardware validation with G920 / HOTAS / Steam games + sample config templates.

---

## Future Milestones (v2)
- **Force Feedback & Haptics**: Dedicated FF worker thread reading `UI_FF_UPLOAD` / `UI_FF_ERASE` / `EV_FF` from `V-Joystick` / `V-Gamepad` and forwarding to the profile's `ff_target` device.
- **State Telemetry**: Wire `StateObserver` to a non-blocking background writer producing `$XDG_RUNTIME_DIR/cpit/state.json` (for MangoHud) and `cpit watch --json` IPC streaming.

## Future Milestones (v3 — Performance Tuning)
1. **Real-Time Scheduling & Memory Locking**: Add `CPUSchedulingPolicy=fifo` (or `Nice=-10`) and `MemoryLock=yes` (`mlockall`) to `systemd/cpit.service` (plus optional daemon startup configuration) to eliminate p99 scheduling jitter during heavy game load.
2. **Eliminate Extra `EAGAIN` `read()` Syscalls**: In `src/daemon/state.rs` (`process_device_events`), break out of the drain loop when `read_count < self.event_buf.len()` since `epoll` is level-triggered, cutting `evdev` `read()` syscalls roughly in half.
3. **Release Build Profile (`Cargo.toml`)**: Add `[profile.release]` with `lto = "fat"`, `codegen-units = 1`, `panic = "abort"`, and `strip = true` for cross-module hot-path inlining and smaller binary/RSS footprint.
4. **Eliminate Hot-Path Stack Zeroing & Demux Copies**:
   - Replace per-call zero-initialized `[libc::input_event; 64/65]` stack arrays in `src/io/evdev.rs` (`read_events`) and `src/io/uinput.rs` (`write_events`) with `MaybeUninit` or reusable struct-owned buffers.
   - Pre-bucket `DaemonState`'s output buffer by `VirtualDeviceKind` (4 fixed buffers) to eliminate the stack `per_dev` zeroing and double-copy in `flush_out_buf()`.
5. **Structural Ceiling Evaluation (Optional / Profile-Gated)**: Benchmark whether `io_uring` syscall batching or a `hidraw` fast path provides any measurable end-to-end gain on real hardware before accepting the complexity trade-off.
