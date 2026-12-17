# CPit Software Hygiene Audit & Remediation Plan

**Audit Date:** 2026-12-17  
**Baseline:** `v0.1.0` (`./scripts/verify.sh` passing: `cargo fmt`, `cargo clippy --all-targets -- -D warnings`, all unit/integration/concurrency/zero-alloc tests)  
**Scope:** Full read-only source audit of `src/`, `tests/`, `benches/`, `Cargo.toml`, `Makefile`, `scripts/verify.sh`, and `systemd/cpit.service` against the non-negotiable invariants in [AGENTS.md](../../AGENTS.md).

---

## Executive Summary

The core hot-path invariants hold up well:
- **Zero heap allocations on the hot path**, proven by a custom counting `GlobalAlloc` in `tests/hot_path_zero_alloc.rs`.
- **Zero locks on the input hot path** via the single-threaded `epoll` event loop and lock-free SPSC telemetry ring.
- **Static dispatch** for all built-in translators (`enum Translator`) and tightly scoped `unsafe` blocks (`unsafe_code = "deny"` crate-wide).

The audit identified **16 actionable items** across reliability, memory/type soundness, config validation, and performance (4 High, 6 Medium, 3 Performance beyond existing v3 items, and 3 Low/Hygiene). None require architectural rewrites; all can be resolved in small, test-backed, auditable commits.

---

## Findings Summary

| ID | Severity | Category | Location | Summary | Status |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **AUD-01** | High | Reliability | `src/daemon/mod.rs:174`, `src/io/ipc.rs:135` | Per-client IPC read error crashes the daemon | Fixed (`tests/audit_resilience.rs`) |
| **AUD-02** | High | Force Feedback | `src/daemon/mod.rs:181-214`, `src/ff.rs:268-271` | Unrelated hotplug or partial `release`/`grab` wipes active FF effects | Fixed (`tests/audit_resilience.rs`) |
| **AUD-03** | High | Panic Safety | `src/daemon/state.rs:265-310`, `src/daemon/hot_reload.rs:24-26` | Partial `create_uinput` failure desyncs `physical_devices` length (OOB panic risk) | Fixed (`tests/audit_resilience.rs`) |
| **AUD-04** | High | Event Loop | `src/daemon/mod.rs:239-244`, `src/ff.rs:498-503` | Device unplug (`ENODEV`/`EPOLLHUP`/`EPOLLERR`) can spin `epoll`/`poll` at 100% CPU | Fixed (`tests/audit_resilience.rs`) |
| **AUD-05** | Medium | Lifecycle | `src/daemon/mod.rs:143-253`, `systemd/cpit.service` | Missing `SIGTERM`/`SIGINT` handling leaves stale `state.json` and `cpit.sock` | Fixed (`tests/audit_resilience.rs`) |
| **AUD-06** | Medium | Soundness | `src/telemetry.rs:40-68` | `pub struct InlineStr<const N: usize>` truncates `len as u8` for `N > 255` (UB risk) | Fixed (`tests/audit_resilience.rs`) |
| **AUD-07** | Medium | Stuck Outputs | `src/daemon/state.rs:398-410, 841-848` | `OutBuf<64>` overflow silently drops events during bursts or large `reset_all()` | Fixed (`tests/audit_resilience.rs`) |
| **AUD-08** | Medium | Device Safety | `src/io/udev.rs:70-89`, `src/io/uinput.rs:108-115` | Self-grab feedback loop risk with `CPit V-Gamepad` (`0x045e:0x028e`) | Fixed (`tests/audit_resilience.rs`) |
| **AUD-09** | Medium | Validation | `src/compiler/mod.rs:666-1039`, `src/config/yaml.rs:828-1099` | Missing input/output `ev_type`, disabled V-Device, `EV_REL`, and non-finite float checks | Fixed (`tests/audit_resilience.rs`) |
| **AUD-10** | Medium | Companion IPC | `src/daemon/state.rs:718-779` | `AxisOffset`/`GetAxis` hardcode `-32767..32767` instead of per-V-Device axis range | Fixed (`tests/audit_resilience.rs`) |
| **AUD-11** | Perf | Hot Path | `src/translators/group.rs:156` | `Thumbstick` calls libm `f32::hypot` on bounded `[-1, 1]` inputs instead of `sqrt` | Fixed (`src/translators/group.rs`) |
| **AUD-12** | Perf | Hot Path | `src/compiler/mod.rs:278` | `handle_event` takes `&mut dyn StateObserver`, preventing `NoopObserver` elimination | Fixed (`src/compiler/mod.rs`) |
| **AUD-13** | Perf/Sync | Concurrency | `src/telemetry.rs:199` | `notified.swap(true, Ordering::Release)` has relaxed load semantics (use `AcqRel`/`SeqCst`) | Fixed (`src/telemetry.rs`) |
| **AUD-14** | Low | Evdev Hygiene | `src/io/evdev.rs:205` | `SYN_DROPPED` is silently ignored instead of triggering state resync/reset | Fixed (`tests/audit_resilience.rs`) |
| **AUD-15** | Low | Security | `src/io/ipc.rs:15-22` | `/tmp` fallback uses default umask instead of a `0700` per-UID directory | Fixed (`src/io/ipc.rs`) |
| **AUD-16** | Low | Hygiene | `src/cli/launch.rs:206`, `src/cli/mod.rs:105`, `src/` comments | Companions receive `SIGKILL` directly; minor CLI help & stale Lua/game-name comments | Fixed (`src/cli/`, `src/`) |

*(Note: Hot-path stack zeroing, redundant `EAGAIN` `read()` in level-triggered `epoll`, and `[profile.release]` LTO/strip flags were also confirmed and are already tracked under v3 Performance Tuning in `.planning/STATE.md`.)*

---

## Detailed Root-Cause Notes

### High Severity

- **AUD-01 — Malformed IPC client crashes daemon**: `IpcServer::accept_request()` calls `read_frame(&mut stream)?` inside the accept helper. Any client that disconnects immediately, times out (250 ms), sends invalid JSON, or exceeds `MAX_FRAME_BYTES` causes `accept_request()` to return `Err`, which `run_daemon_with_state()` propagates with `?` and exits the daemon.
- **AUD-02 — Unrelated hotplug/release wipes active FF**: `sync_ff_routes()` is called on every hotplug event and every `release`/`grab` command. `FfRouter::set_target()` unconditionally calls `clear_all()`, erasing all physical effects and clearing `id_map`. If an unrelated USB device is plugged/unplugged or another device is released, the running game's virtual FF effect IDs remain uploaded in `uinput` but are no longer mapped in `cpit-ff`, silently killing force feedback.
- **AUD-03 — Partial `install_compiled_profile()` failure**: Clearing `self.physical_devices` before `create_uinput()` leaves `self.physical_devices.len() == 0` while `self.active_profile` still references `N > 0` devices if `create_uinput()` fails. Subsequent `release()`, `grab()`, or `attach_matching_devices()` index `self.physical_devices[idx]` and panic. In `hot_reload()`, `self.config` is also overwritten before `install_compiled_profile()` succeeds.
- **AUD-04 — `ENODEV` / `EPOLLHUP` spin loop**: When a physical USB device is unplugged, `epoll_wait` immediately wakes with `EPOLLERR | EPOLLHUP` (and `read()` returns `ENODEV`). Because `run_daemon_with_state()` only logs the error without detaching the slot and removing the FD from `epoll`, it spins until `inotify` delivers `IN_DELETE`. In `cpit-ff`, `poll()` similarly ignores `POLLERR | POLLHUP | POLLNVAL`.

### Medium Severity

- **AUD-05 — Missing signal handling**: `run_daemon_with_state()` has no `signalfd` (or `SIGTERM`/`SIGINT` flag), and `systemd/cpit.service` has no `ExecStop`. `systemctl --user stop cpit` terminates without running `telemetry.shutdown()`, `ff.shutdown()`, or `IpcServer::drop()`.
- **AUD-06 — `InlineStr<N>` truncation**: `InlineStr::from_str_trunc` casts `end as u8` and later calls `core::str::from_utf8_unchecked(&self.buf[..self.len as usize])`. Adding `const { assert!(N <= u8::MAX as usize) };` makes the public generic sound for all `N`.
- **AUD-07 — `OutBuf<64>` silent overflow**: Neither `process_device_events()` nor `clear_all_outputs()` checks `out_buf.overflowed()` or flushes incrementally when approaching capacity. A large profile reset or 64-event burst with `Multi`/`Thumbstick` fan-out can drop release events.
- **AUD-08 — `CPit V-Gamepad` self-grab**: `CPit V-Gamepad` mimics Xbox 360 (`0x045e:0x028e`). Because `LinuxHotplugMonitor` enumerates all readable `/dev/input/event*` nodes, a user device config matching an Xbox 360 controller by `vendor`/`product` alone can match and grab `CPit V-Gamepad`.
- **AUD-09 — Compile-time validation gaps**:
  - Only `Signal` verifies `input.ev_type == EV_KEY`; other translators silently accept mismatched `EV_KEY`/`EV_ABS`/`EV_REL` inputs.
  - Output `ev_type` is not checked against translator semantics (e.g., `axis_to_axis` targeting `EV_KEY`), and targeting a disabled `virtual_devices` entry silently drops output.
  - `EV_REL` inputs allocate `rel_slots` but are ignored in `CompiledProfile::handle_event()`.
  - `sensitivity`, `threshold`, and `hysteresis` are not validated for `is_finite()`.
- **AUD-10 — Companion IPC axis scaling**: `set_axis_offset()`, `get_axis_base()`, and `apply_axis_offsets_to_out_buf()` assume `DEFAULT_AXIS_MIN..=DEFAULT_AXIS_MAX` (`-32767..=32767`), which mis-scales `VGamepad` triggers (`0..255`) and hats (`-1..1`).

### Performance & Low-Severity Hygiene

- **AUD-11**: `Thumbstick::handle_axis` calls `f32::hypot` (`hypotf` in libm) on values already clamped to `[-1.0, 1.0]`; `(raw_x * raw_x + raw_y * raw_y).sqrt()` avoids libm overhead and compiles to `sqrtss`.
- **AUD-12**: `CompiledProfile::handle_event` takes `&mut dyn StateObserver`, preventing LLVM from inlining `TelemetryObserver` or eliminating `NoopObserver`.
- **AUD-13**: `SharedTransport::signal` uses `notified.swap(true, Ordering::Release)`; `Ordering::AcqRel` (or `SeqCst`) prevents relaxed-load hoisting on weak memory models (ARM64).
- **AUD-14**: `LinuxEvdev::read_events` skips all `EV_SYN` including `SYN_DROPPED` (code `3`) without resetting/resyncing device state.
- **AUD-15**: `runtime_dir()` falls back to `/tmp` without creating a `0700` per-UID subdirectory.
- **AUD-16**: `cpit launch` kills companions with `SIGKILL` directly instead of `SIGTERM` + brief grace period; `cpit axis-offset` help text says `-1.0..=1.0` instead of `-2.0..=2.0`; minor stale `Lua` / `todo(...)` / game-name comments remain in `src/`.

---

## Phased Remediation Plan

Each phase lands as one or more focused Conventional Commits (`fix:`, `perf:`, `chore:`) verified with `./scripts/verify.sh`, with explicit regression tests proving every fix.

### Phase A: Daemon Resilience & Panic Safety (`AUD-01`, `AUD-02`, `AUD-03`, `AUD-04`, `AUD-05`)
1. **Isolate IPC client errors (`AUD-01`)**: Catch per-client `read_frame()` errors inside `IpcServer::accept_request()` (or log and continue in `TOKEN_IPC`) so only listener-level fatal errors exit the daemon.
   - *Regression test*: Connect a client that immediately closes, sends garbage bytes, or sends an oversized length prefix; assert daemon remains alive and serves a subsequent `Ping`.
2. **Identity-preserving FF route updates (`AUD-02`)**: Track the active `ff_target` physical device identity (e.g., `(path, generation)` or device slot + `RawFd`) in `run_daemon_with_state()` and only send `UpdateRoutes` to `cpit-ff` when the `ff_target` FD or FF-enabled V-Device set actually changes.
   - *Regression test*: Verify in `tests/ff.rs` that unrelated hotplug events and `release`/`grab` of non-FF devices do not trigger `clear_all()` or erase active FF mappings.
3. **Transactional `install_compiled_profile()` & `hot_reload()` (`AUD-03`)**: Create/diff V-Devices before mutating `self.physical_devices` and `self.active_profile` (or ensure `physical_devices` length always matches `active_profile.devices().len()` on rollback), and commit `self.config = new_config` only after `install_compiled_profile()` returns `Ok(())`.
   - *Regression test*: Inject a failing `create_uinput()` in fake-I/O tests; assert `switch_profile()` / `hot_reload()` returns `Err` and subsequent `release()`/`grab()`/`attach_matching_devices()` do not panic.
4. **Immediate disconnect handling in `epoll` and `poll` (`AUD-04`)**: On `EPOLLERR | EPOLLHUP` or `ENODEV` in `TOKEN_DEVICE_BASE`, detach the physical device slot, reset its outputs, and bump `fd_generation` so `epoll` removes the dead FD immediately. Handle `POLLERR | POLLHUP | POLLNVAL` in `cpit-ff`.
   - *Regression test*: Simulate `ENODEV` from fake `EvdevSource::read_events`; assert outputs are cleared, slot is detached, and `fd_generation` increments.
5. **Graceful `SIGTERM`/`SIGINT` shutdown (`AUD-05`)**: Integrate `signalfd` (`SIGTERM`, `SIGINT`) into the `epoll` loop (zero polling overhead) and add `ExecStop=/usr/bin/env cpit stop` (or clean `SIGTERM` exit) in `systemd/cpit.service`.
   - *Regression test*: Spawn `cpit daemon`, send `SIGTERM`, verify exit code `0` and removal of `state.json` and `cpit.sock`.

### Phase B: Soundness & Output/Device Safety (`AUD-06`, `AUD-07`, `AUD-08`)
1. **Compile-time bound on `InlineStr<N>` (`AUD-06`)**: Add `const { assert!(N <= u8::MAX as usize, "InlineStr capacity must be <= 255"); };` in `InlineStr::from_str_trunc`.
   - *Regression test*: Unit test covering `N = 255` boundary and UTF-8 truncation.
2. **Flush-safe `OutBuf` handling (`AUD-07`)**: In `process_device_events()` and `clear_all_outputs()`/`reset_device()`, either flush `out_buf` before it fills (e.g., when remaining capacity `< 16` or per-translator during `reset_all`) or increase buffer capacity + flush incrementally so resets can never silently drop a release event.
   - *Regression test*: Profile with >64 active held outputs; verify `reset_all()` / `switch_profile("idle")` emits every single release event with 0 drops.
3. **Filter CPit virtual devices in `LinuxHotplugMonitor` (`AUD-08`)**: Skip `/dev/input/event*` nodes whose `name` starts with `"CPit V-"` during `enumerate()` and `poll_events()`.
   - *Regression test*: Unit test verifying `is_cpit_virtual_device()` excludes all four `VirtualDeviceDescriptor` names while allowing real Xbox 360 (`0x045e:0x028e`) devices.

### Phase C: Validation & Protocol Accuracy (`AUD-09`, `AUD-10`)
1. **Strict input/output type & float validation (`AUD-09`)**:
   - Validate `input.ev_type` for every translator in `compile_translator()` (`EV_KEY` for button translators, `EV_ABS` for axis/pedal/thumbstick/combined translators; reject unsupported `EV_REL` inputs until a relative translator exists).
   - Validate `out.ev_type` against translator kind and verify the target `VirtualDeviceKind` is enabled in `profile.virtual_devices`.
   - Validate `is_finite()` on `sensitivity`, `threshold`, and `hysteresis`.
   - *Regression tests*: Extend `tests/config_yaml.rs` and `tests/translators_compiler.rs` with negative test cases for each mismatch.
2. **Accurate per-V-Device axis ranges for Companion IPC (`AUD-10`)**: Add a `VirtualDeviceDescriptor::axis_range(kind, abs_code) -> (i32, i32)` helper used by `set_axis_offset()`, `get_axis_base()`, and `apply_axis_offsets_to_out_buf()` so `VGamepad` triggers (`0..255`) and hats (`-1..1`) scale accurately.
   - *Regression test*: Extend `tests/companion.rs` to test `AxisOffset` and `GetAxis` on `gamepad_axis:ABS_Z` (`0..255`).

### Phase D: Performance & Hygiene (`AUD-11`–`AUD-16` + v3 Tuning)
1. **Hot-path micro-optimizations (`AUD-11`, `AUD-12`, `AUD-13`)**:
   - Replace `f32::hypot` with `(raw_x * raw_x + raw_y * raw_y).sqrt()` in `Thumbstick::handle_axis` and re-benchmark with `cargo bench --bench hot_path`.
   - Make `CompiledProfile::handle_event` generic over `O: StateObserver`.
   - Upgrade `SharedTransport::signal` atomic swap to `Ordering::AcqRel`.
   - Combine with v3 items in `.planning/STATE.md` (`[profile.release]` LTO/strip, `MaybeUninit` hot-path buffers, level-triggered single-read optimization).
2. **Hygiene & cleanup (`AUD-14`, `AUD-15`, `AUD-16`)**:
   - Detect `SYN_DROPPED` in `LinuxEvdev::read_events` (log + reset device state to avoid stuck keys).
   - Create a `0700` per-UID subdir (`cpit-<uid>`) when falling back to `/tmp` in `runtime_dir()`.
   - Send `SIGTERM` to companions with a short grace timeout before `SIGKILL`.
   - Fix `cpit axis-offset` CLI help text (`-2.0..=2.0`) and clean up stale `Lua` / `todo(...)` / game-name comments in `src/`.
