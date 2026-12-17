# Changelog

All notable changes to CPit are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added
- Objective software hygiene audit and phased remediation plan (`docs/tech/audit-remediation.md`).
- GitHub Actions CI workflow (`.github/workflows/ci.yml`) running `./scripts/verify.sh`, benchmark compilation checks, `cargo audit`, and Miri verification on the lock-free telemetry ring buffer.
- `LICENSE` (MIT), `CHANGELOG.md`, and `rust-version` (MSRV `1.80`) metadata in `Cargo.toml`.

## [0.1.0] - 2026-12-17

### Added
- **Two-World Hot/Cold Architecture**: Single-threaded Linux `epoll` daemon (`src/daemon/`) with zero heap allocations and zero locks on the input hot path, verified by a custom counting `GlobalAlloc` test (`tests/hot_path_zero_alloc.rs`) and `criterion` benchmarks (`benches/hot_path.rs`).
- **Declarative YAML Configuration & Compiler**: `serde_yaml_ng`-backed device and profile loader (`src/config/`) compiling into flat, O(1)-indexed `CompiledProfile` dispatch tables (`src/compiler/`) with fail-safe debounced `inotify` hot-reload.
- **Static-Dispatch Translators & Curves**: Built-in `enum Translator` supporting `btn_to_btn`, `btn_to_axis`, `btn_to_rel`, `axis_to_axis`, `axis_to_btn`, `axis_to_signal`, `axis_to_rel`, `pedal_to_btn`, `pedal_to_numpad`, `toggle`, `pulse`, `multi`, `signal`, `chord`, `combined_axis`, `thumbstick`, and `layer`/`shift` with precompiled exponent, cubic, and piecewise LUT curves.
- **Virtual Device Diffing**: Profile-driven `uinput` management for `CPit V-Keyboard`, `CPit V-Mouse`, `CPit V-Joystick` (8 axes, 2 hats, 56 buttons), and `CPit V-Gamepad` (Xbox 360 mimic), preserving unchanged FDs across same-profile reloads and clearing all held outputs on switch/release.
- **State Telemetry (v2.1)**: Lock-free SPSC ring buffer + `eventfd` `TelemetryObserver`, background worker writing atomic `$XDG_RUNTIME_DIR/cpit/state.json`, and `cpit watch [--json]` NDJSON streaming.
- **Force Feedback & Haptics (v2.2)**: Dedicated off-hot-path `cpit-ff` worker (`src/ff.rs`) forwarding `UI_FF_UPLOAD` / `UI_FF_ERASE` / `EV_FF` (`FF_GAIN`, `FF_AUTOCENTER`) to a profile's designated `ff_target` with automatic stuck-effect cleanup.
- **Companion IPC v1 & Steam Launcher (v2.3)**: Single-instance `flock` + Unix domain socket IPC (`Hello`, `ListProfiles`, `Tap`, `Hold`, `AxisOffset`, `GetAxis`, `Watch`, `Status`, `Reload`, `Release`, `Grab`, `Stop`), `cpit launch` Steam App ID matching with automatic `SDL_GAMECONTROLLER_IGNORE_DEVICES` injection and per-profile companion lifecycle management, and optional `systemd/cpit.service` user unit.
