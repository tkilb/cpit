# Changelog

All notable changes to CPit are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

- Real-hardware field testing with HOTAS / T-LCM pedals / Steam games.
- Remaining v3 Performance Tuning (hot-path stack-zeroing elimination, level-triggered single-read drain, real-time scheduling / `mlockall`).

## [0.2.0] - 2026-12-17

### Added
- Top-level `README.md` covering the Linux sim-gaming use case, features, guiding principles, and the 2-year MoltenGamepad → `molten-driver` → CPit journey.
- Statement of AI Use & Engineering Rigor (`docs/tech/ai-engineering.md`).
- 11 regression tests in `tests/audit_resilience.rs` verifying all audit findings (`AUD-01`–`AUD-16`).
- `[profile.release]` tuning (`lto = "thin"`, `codegen-units = 1`, `panic = "abort"`, `strip = true`) in `Cargo.toml`.

### Fixed
- **Daemon Resilience (`AUD-01`–`AUD-05`)**: Isolated per-client IPC errors so malformed/EOF clients cannot crash the daemon; added identity-based `FfRouteKey` diffing so unrelated hotplug or partial `release`/`grab` never wipes active FF effects; made `install_compiled_profile()` and `hot_reload()` transactional on `uinput` creation errors; detached dead physical devices immediately on `EPOLLERR | EPOLLHUP` / `ENODEV` and dead `uinput` FDs in `cpit-ff`; added `signalfd` (`SIGTERM`/`SIGINT`) graceful shutdown.
- **Soundness & Device Safety (`AUD-06`–`AUD-08`)**: Added compile-time `N <= 255` bound on `InlineStr<N>`; added streaming `OutBuf` flushes on large bursts and resets (`reset_all_streaming` / `reset_device_streaming`); filtered `"CPit V-*"` devices out of `LinuxHotplugMonitor` to prevent `CPit V-Gamepad` self-grab loops.
- **Validation & Companion IPC (`AUD-09`, `AUD-10`)**: Enforced compile-time input/output `ev_type`, enabled `virtual_devices`, and `is_finite()` checks across all translators; wired `AxisOffset` and `GetAxis` to accurate per-V-Device axis bounds (`VirtualDeviceDescriptor::axis_range`).
- **Performance & Hygiene (`AUD-11`–`AUD-16`)**: Replaced `f32::hypot` with `sqrt` in `Thumbstick::handle_axis`; made `CompiledProfile` and translator hot-path methods generic over `O: StateObserver + ?Sized`; upgraded `SharedTransport::signal` atomic swap to `Ordering::AcqRel`; handled `SYN_DROPPED` by clearing held device outputs; switched `/tmp` fallback to a `0700` per-UID directory; sent `SIGTERM` before `SIGKILL` to companion processes.

### Removed
- **Breaking**: Removed the `pedal_to_numpad` workaround translator (`PedalToNumpad`, `PedalBand`, `BandMode`).

## [0.1.0] - 2026-12-17

Initial tagged release covering the full v1 core, YAML configuration engine, v2 State Telemetry, v2 Force Feedback, and v2.3 Companion IPC.

### Added (2026-12-17 — Release & Audit Hygiene)
- Objective software hygiene audit and 4-phase remediation plan (`docs/tech/audit-remediation.md`).
- GitHub Actions CI workflow (`.github/workflows/ci.yml`) running `./scripts/verify.sh`, `cargo bench --no-run`, Miri on lock-free `SpscRing` / `InlineStr` primitives, and `rustsec/audit-check`.
- `LICENSE` (MIT), `CHANGELOG.md`, and `rust-version = "1.80"` / repository metadata in `Cargo.toml`.

### Added (2026-12-14 — Companion Axis Queries & Full-Span Offsets)
- Cold-path `GetAxis` IPC query returning the latest normalized physical/profile base axis value (`-1.0..=1.0`, excluding active `AxisOffset`).
- Widened `AxisOffset` range to `-2.0..=2.0` to support full-span clamping from either extreme.

### Added (2026-12-13 — Companion Lifecycle & Axis Signals)
- Per-profile `companions` configuration spawned with `CPIT_SOCKET` and cleaned up automatically by `cpit launch`.
- Additive `AxisOffset` IPC command with deadman TTL and zero-allocation hot-path blending.
- Generic `axis_to_signal` translator and `direction: both` threshold support for `axis_to_btn` / `axis_to_signal`.
- Documented strictly generic codebase invariant (zero game-specific logic in Rust source) in `AGENTS.md`.

### Added & Changed (2026-12-12 — YAML Migration, Telemetry, Force Feedback & Companion IPC)
- **Changed**: Replaced the embedded Lua (`mlua`) configuration engine with declarative YAML (`serde_yaml_ng`) lowering into the format-agnostic IR (`src/config/yaml.rs`).
- **Changed**: Restricted `CPit V-Joystick` (8 analog axes, 2 hats, 56 buttons) and `CPit V-Gamepad` (Xbox 360 mimic) descriptors to Windows DirectInput / XInput limits.
- **Added**: `cpit check` config validation/dry-run compilation subcommand and `docs/user/launch-options.md` wrapper co-existence guide.
- **Added (v2.1 State Telemetry)**: Lock-free SPSC ring buffer + `eventfd` `TelemetryObserver`, background worker writing atomic `$XDG_RUNTIME_DIR/cpit/state.json`, and `cpit watch [--json]` NDJSON streaming.
- **Added (v2.2 Force Feedback)**: Dedicated off-hot-path `cpit-ff` worker (`src/ff.rs`) forwarding `UI_FF_UPLOAD`, `UI_FF_ERASE`, and `EV_FF` (`FF_GAIN`, `FF_AUTOCENTER`) to a profile's single `ff_target`, with V-Device FF diffing and automatic effect cleanup.
- **Added (v2.3 Companion IPC)**: `IPC_PROTOCOL_VERSION = 1`, `Hello` and `ListProfiles` (`cpit profiles`) IPC commands, zero-alloc edge-triggered `signal` translator, and cold-path `Tap` / `Hold` virtual button injection.

### Added (2026-12-11 — Core v1 Architecture, Daemon, CLI & Benchmarks)
- Requirements (`reqs.md`), architecture plan (`plan.md`), `AGENTS.md`, `.planning/STATE.md`, and `scripts/verify.sh`.
- Core types, all v1 static-dispatch translators (`btn_to_btn`, `btn_to_axis`, `btn_to_rel`, `axis_to_axis`, `axis_to_btn`, `axis_to_rel`, `pedal_to_btn`, `pedal_to_numpad`, `toggle`, `pulse`, `multi`, `chord`, `combined_axis`, `thumbstick`, `layer`/`shift`), precompiled response curves (exponent LUT, cubic, piecewise LUT), and flat O(1) `CompiledProfile` compiler.
- Raw numeric `KEY`/`ABS`/`REL` event code support for unnamed HOTAS buttons.
- Trait-abstracted Linux I/O layer (`evdev` with `EVIOCGRAB` and `EVIOCGABS`, `uinput` builders for all 4 virtual devices, `/dev/input` `inotify` hotplug monitor, `timerfd`, `inotify` config watcher + `ReloadDebouncer`, `flock` single-instance lock, and Unix domain socket IPC).
- Single-threaded `epoll` daemon loop with V-Device diffing, `release`/`grab`, fail-safe hot-reload, and fake-I/O integration tests.
- `clap` CLI (`daemon`, `launch`, `profile`, `reload`, `release`, `grab`, `status`, `todo`, `stop`), Steam `AppId` resolution, `SDL_GAMECONTROLLER_IGNORE_DEVICES` injection, `systemd/cpit.service`, `Makefile`, `criterion` hot-path benchmarks (`benches/hot_path.rs`), zero-allocation proof test (`tests/hot_path_zero_alloc.rs`), concurrency tests, and sample configs (`examples/config/`).
