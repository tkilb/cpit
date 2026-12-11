# CPit Agent State

## Current Status
- **Phase**: Phase 0 — Requirements & Planning Complete (ready to begin Phase 1)
- **Active Blockers**: None
- **Next Step**: Initialize Rust crate (`Cargo.toml`) and begin Phase 1 (core types, translators, response curves, and flat profile compiler + unit tests).

## Phase Checklist
- [x] **Phase 0**: Requirements (`reqs.md`), architecture plan (`plan.md`), repo-native agent kit (`AGENTS.md`, `.planning/STATE.md`, `scripts/verify.sh`), and initial `docs/tech/` + `docs/user/`.
- [ ] **Phase 1**: Core types, all v1 translators + response curves, flat `CompiledProfile` compiler, and unit tests.
- [ ] **Phase 2**: `mlua` configuration loader, DSL helpers, validation, and config tests.
- [ ] **Phase 3**: Linux I/O layer (`evdev`, `uinput`, `udev`, `timerfd`, `inotify`, `flock` + Unix socket IPC) behind testable traits.
- [ ] **Phase 4**: Single-threaded `epoll` daemon loop, V-Device diffing, `release`/`grab`, fail-safe hot-reload, and fake-I/O integration tests.
- [ ] **Phase 5**: CLI (`daemon`, `launch`, `profile`, `reload`, `release`, `grab`, `status`, `stop`), Steam `AppId` resolution, optional `systemd` unit, and concurrency/race tests.
- [ ] **Phase 6**: Hot-path benchmarks (`criterion`), real-hardware validation, and sample configs.

## Locked Architectural Decisions
- **Language**: Rust (zero GC, LLVM performance, compile-time race safety).
- **Translators**: Baked into Rust (`enum` static dispatch); no external translator plugin system.
- **Virtual Devices**: 4 types (`CPit V-Keyboard`, `CPit V-Mouse`, `CPit V-Joystick`, `CPit V-Gamepad`), profile-driven with diffing on profile switch (unchanged V-Devices stay open across same-profile hot-reloads).
- **Physical Devices**: `EVIOCGRAB` by default with optional `grab = false`; never mutate `/dev/input` permissions; device `id` defaults to filename stem with optional explicit `id` override.
- **Profiles**: Reference devices by `id` key in `mappings` + optional `devices` override table; support device-level and translator-level `invert = true`; first-class response curves (exponent/gamma, cubic, piecewise control points).
- **Lifecycle**: Persistent single-instance daemon (`$XDG_RUNTIME_DIR/cpit.sock` + `flock`), auto-started on demand by `cpit launch` (optional `systemd --user`), reverts to empty `idle` on game exit (`--no-revert` escape hatch); mid-game `cpit release/grab [device]` keeps V-Devices alive.
- **Hot-Reload**: `inotify` inside `epoll` loop (debounced, fail-safe) + manual `cpit reload`.
- **v2 Hooks**: Force feedback/haptics (`ff_target`, `O_RDWR`, off-hot-path worker design) and state telemetry (`StateObserver`, named toggles/layers, `$XDG_RUNTIME_DIR/cpit/state.json`, `cpit watch --json`).
