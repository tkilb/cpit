# CPit Agent State

## Current Status
- **Phase**: v2 Complete! (State Telemetry + Force Feedback & Haptics implemented and verified)
- **Active Blockers**: None
- **Next Step**: Real-hardware field testing with HOTAS / T-LCM pedals / Steam games and remaining v3 performance tuning.

## Phase Checklist
- [x] **Phase 0**: Requirements (`reqs.md`), architecture plan (`plan.md`), repo-native agent kit (`AGENTS.md`, `.planning/STATE.md`, `scripts/verify.sh`), and initial `docs/tech/` + `docs/user/`.
- [x] **Phase 1**: Core types, all v1 translators + response curves, flat `CompiledProfile` compiler, and unit tests.
- [x] **Phase 2**: `mlua` configuration loader, DSL helpers, validation, and config tests.
- [x] **Phase 3**: Linux I/O layer (`evdev`, `uinput`, `udev`, `timerfd`, `inotify`, `flock` + Unix socket IPC) behind testable traits.
- [x] **Phase 4**: Single-threaded `epoll` daemon loop, V-Device diffing, `release`/`grab`, fail-safe hot-reload, and fake-I/O integration tests.
- [x] **Phase 5**: CLI (`daemon`, `launch`, `profile`, `reload`, `release`, `grab`, `status`, `todo`, `stop`), Steam `AppId` resolution, optional `systemd` unit, and concurrency/race tests.
- [x] **Phase 6**: Hot-path benchmarks (`criterion`), zero-allocation proof test, and validated sample config templates (`examples/config/`).
- [x] **v2.1 State Telemetry**: Lock-free SPSC ring + `eventfd` `TelemetryObserver`, background worker writing atomic `$XDG_RUNTIME_DIR/cpit/state.json`, `cpit watch [--json]` NDJSON streaming, YAML `toggle` name inheritance, zero-alloc proof, and E2E tests.
- [x] **v2.2 Force Feedback & Haptics**: Off-hot-path `cpit-ff` worker (`src/ff.rs`) forwarding `UI_FF_UPLOAD` / `UI_FF_ERASE` / `EV_FF` (`FF_GAIN`, `FF_AUTOCENTER`) via `EVIOCSFF` / `EVIOCRMFF` to the profile's single `ff_target`, V-Device FF diffing, stuck-effect cleanup on release/switch/disconnect/exit, and unit/lifecycle tests (`tests/ff.rs`).
- [x] **v2.3 Companion IPC & Sim-Rig Signal Hooks**: `IPC_PROTOCOL_VERSION = 1`, `Hello` + `ListProfiles` IPC commands (`cpit profiles` CLI), `Tap` + `Hold` cold-path virtual key/button injection (`cpit tap` / `cpit hold`, auto-cleared on profile switch / `release` / `stop`), `AxisOffset` additive virtual axis offset with deadman TTL (`cpit axis-offset`, zero-alloc hot-path blending, auto-cleared on expiry / profile switch / `release` / `stop`), edge-triggered zero-alloc `signal` translator (`signal:<name>` / `signal: <name>`) with compile-time `EV_KEY`-only guardrail, `TelemetryEvent::Signal` streaming, `docs/tech/companion-ipc.md`, and `tests/companion.rs` + zero-alloc proof.
- [x] **v2.4 Off-Hot-Path `sysfs` Device LEDs**: Generic Linux `sysfs` LED discovery & worker (`src/led.rs`, `cpit-led` thread fed by `cpit-telemetry` with zero hot-path overhead), declarative profile `leds:` YAML bindings (`value`, `layer`, `toggle`, `signal`, optional `on`/`off`), companion IPC precedence (`led_set` with optional TTL, `led_clear`, `led_list`) + `cpit led {set,clear,list}` CLI, hotplug re-discovery, graceful `EACCES` one-time warning, automatic reset of modified LEDs to `0` on profile switch / `idle` / `stop`, and `tests/led.rs`.
- [x] **`double_tap` guard translator**: Generic `double_tap: { out, window_ms }` button translator (`DoubleTap` in `src/translators/stateful.rs`): output fires only on the second rising edge within `window_ms` (default 400, must be > 0), then follows the physical button; window is evaluated lazily on event timestamps (no timer, zero alloc); `reset()` clears output and disarms. Intended for guarding destructive binds via YAML. Unit tests + YAML fixture + user docs updated (17 translators).
- [ ] **v3 Performance Tuning**: (1) Real-time scheduling (`CPUSchedulingPolicy=fifo` / `Nice`) & `mlockall`, (2) eliminate redundant `EAGAIN` `read()` syscalls in level-triggered `epoll` drain loop, (3) `[profile.release]` LTO/codegen-units/abort/strip in `Cargo.toml`, (4) eliminate hot-path stack zeroing & `flush_out_buf()` demux copy, (5) profile-gated evaluation of `io_uring` / `hidraw`.

## Locked Architectural Decisions
- **Language**: Rust (zero GC, LLVM performance, compile-time race safety).
- **Translators**: Baked into Rust (`enum` static dispatch); no external translator plugin system.
- **Virtual Devices**: 4 types (`CPit V-Keyboard`, `CPit V-Mouse`, `CPit V-Joystick`, `CPit V-Gamepad`), profile-driven with diffing on profile switch (unchanged V-Devices stay open across same-profile hot-reloads).
- **Physical Devices**: `EVIOCGRAB` by default with optional `grab = false`; never mutate `/dev/input` permissions; device `id` defaults to filename stem with optional explicit `id` override.
- **Profiles**: Reference devices by `id` key in `mappings` + optional `devices` override table; support device-level and translator-level `invert = true`; first-class response curves (exponent/gamma, cubic, piecewise control points).
- **Lifecycle**: Persistent single-instance daemon (`$XDG_RUNTIME_DIR/cpit.sock` + `flock`), auto-started on demand by `cpit launch` (optional `systemd --user`), reverts to empty `idle` on game exit (`--no-revert` escape hatch); mid-game `cpit release/grab [device]` keeps V-Devices alive.
- **Hot-Reload**: `inotify` inside `epoll` loop (debounced, fail-safe) + manual `cpit reload`.
- **v2 Hooks**: Force feedback/haptics (`ff_target`, `O_RDWR`, off-hot-path worker design) and state telemetry (`StateObserver`, named toggles/layers, `$XDG_RUNTIME_DIR/cpit/state.json`, `cpit watch --json`).
- **Phase 1 Implementation Notes**:
  - Pure-Rust core with `unsafe_code = "forbid"` and zero external dependencies in Phase 1.
  - Axis normalization maps raw `evdev` values into `[-1.0, 1.0]` (and `[0.0, 1.0]` for unipolar pedals) so device-level and translator-level `invert = true` compose cleanly via sign flip.
  - `CompiledCurve` precompiles exponent and piecewise curves into 129-sample symmetric or 257-sample asymmetric LUTs (cubic uses inline polynomial); `PedalToNumpad` boxes its band slice at compile time to keep `enum Translator` compact (~72 bytes) for L1 cache locality.
  - `CompiledProfile` supports up to 16 layers (`u16` bitmask), resets shadowed key-driven bindings on layer enter and resets all layer translators on layer exit, and tracks timer-capable translators in a dedicated index list for fast `handle_tick()` / `next_deadline()`.
- **Phase 2 Implementation Notes**:
  - Uses `mlua` 0.10 with vendored Lua 5.4 in a restricted sandbox (`TABLE | STRING | MATH | UTF8` only; `io`/`os`/`package`/`debug` excluded).
  - `ConfigSet::load_from_dir()` / `load_from_sources()` performs full validation including dry-run `compiler::compile()` for every profile, rejecting duplicate device IDs, duplicate Steam App IDs, reserved `"idle"` profile name, unknown devices/aliases/layers, invalid event codes, and conflicting curve options.
- **Phase 3 Implementation Notes**:
  - Narrow I/O traits (`EvdevSource`, `UinputSink`, `HotplugMonitor`, `Clock`, `Timer`, `ConfigWatcher`) in `src/io/traits.rs` decouple the daemon from Linux syscalls while exposing `RawFd` for `epoll`.
  - Direct Linux kernel ABI via `libc` (zero `libudev` C link dependency): `evdev` (`EVIOCGRAB`, `O_RDONLY`/`O_RDWR`, `EVIOCGABS`), `uinput` (`UI_DEV_SETUP`/`UI_ABS_SETUP` for all 4 V-Devices + v2 `EV_FF` hook), `/dev/input` `inotify` hotplug monitor, `timerfd`, `inotify` config watcher + `ReloadDebouncer`, `flock` `InstanceLock`, and length-prefixed JSON IPC over Unix socket.
  - `unsafe_code = "deny"` crate-wide with tightly scoped `#[allow(unsafe_code)]` only in low-level Linux syscall modules under `src/io/`.
- **Action Inventory Placeholders (`todo` / `unmapped`)**:
  - Added `todo(...)` Lua DSL helper usable inline on any device input (base or named layer) and in profile-level `unmapped = { ... }` inventory lists, compiled into cold-path `CompiledProfile::placeholders()` with zero hot-path overhead and surfaced in `DaemonStatus::pending_todos` (and Phase 5 `cpit todo [profile]`).
- **Phase 4 Implementation Notes**:
  - `DaemonState<B: DaemonBackend, O: StateObserver>` owns all hot-path state with zero locks and zero heap allocations in `process_device_events()` / `flush_out_buf()`.
  - Profile switching & hot-reload clear all held virtual outputs, diff active vs. desired V-Devices (preserving unchanged `uinput` FDs), and keep fail-safe rollback on invalid Lua.
  - Real Linux `epoll` loop (`src/daemon/mod.rs`) multiplexes `IpcServer`, `HotplugMonitor`, `Timer`, `ConfigWatcher`, and active physical `EvdevSource` FDs, syncing device FDs only when `fd_generation` changes.
- **Phase 5 Implementation Notes**:
  - `clap` v4 CLI (`src/cli/`) supporting global `--config-dir`, `--socket`, `--lock` overrides and all subcommands (`daemon`, `launch [--no-revert] [--profile]`, `profile`, `reload`, `release`, `grab`/`resume`, `status`, `todo [profile]`, `stop`).
  - `cpit launch` spawns the auto-started daemon with `stdin`/`stdout`/`stderr` detached (`Stdio::null()`) so parent launchers like Steam never hang waiting on inherited pipes.
  - Added optional `systemd/cpit.service` user unit and full subprocess + concurrency/race test suites (`tests/cli_launch.rs`, `tests/concurrency.rs`).
- **Phase 6 Implementation Notes**:
  - `benches/hot_path.rs` (`criterion`) measured native dispatch latencies of 11.9 ns (`btn_to_btn`) to 51.6 ns (`thumbstick_radial`) — 20x–80x faster than the sub-microsecond target.
  - `tests/hot_path_zero_alloc.rs` proves 0 heap allocations on the hot path via a custom counting `GlobalAlloc`.
  - Added validated sample config templates under `examples/config/` (`g920.yaml`, `vkb_gladiator.yaml`, `mw5.yaml`, `gamepad_template.yaml`), regression-tested by `tests/config_yaml.rs`.
- **YAML Config Migration**:
  - Replaced `mlua` (vendored Lua 5.4) completely with `serde_yaml_ng` (`src/config/yaml.rs`) lowering into the unchanged format-agnostic IR (`src/config/ir.rs`).
  - Unified profile schema on `maps:` with always-optional `name`, prefixed output target strings (`key:KEY_SPACE`, `joy_btn:1`, `joy_axis:ABS_X`, etc.), tagged translator objects, and automatic `todo` placeholders when `from` or `to` is omitted.
  - Updated `LinuxConfigWatcher` to watch `.yaml` / `.yml` files, updated `Makefile`, `docs/`, `examples/config/`, and all test/benchmark suites.
