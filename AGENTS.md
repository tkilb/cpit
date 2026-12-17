# CPit Agent Guidelines (`AGENTS.md`)

This file defines the non-negotiable architectural invariants, coding standards, and session workflow for any AI agent working in this repository.

## Source of Truth
- **Requirements**: [reqs.md](reqs.md)
- **Implementation Plan**: [plan.md](plan.md)
- **Live Agent State**: [.planning/STATE.md](.planning/STATE.md)
- **Technical Docs**: [docs/tech/](docs/tech/)
- **User Docs**: [docs/user/](docs/user/)

## Session Protocol
1. **Start of session**: Read `.planning/STATE.md` first to see the current phase, completed work, active decisions, and next step.
2. **One phase at a time**: Implement one phase (or clearly scoped sub-task) from `plan.md`, keeping diffs focused and auditable.
3. **Keep docs in sync**: Whenever a phase changes architecture, IPC, CLI flags, YAML schema, or translators, update the relevant files in `docs/tech/` and `docs/user/`. Specifically, **whenever any translator is added, modified, or removed, you MUST update [docs/user/translators.md](docs/user/translators.md), [docs/user/mapping-schema.md](docs/user/mapping-schema.md), and [docs/user/README.md](docs/user/README.md) in the same commit**.
4. **Verify before finishing**: Run `./scripts/verify.sh` and ensure all checks and tests pass with zero warnings.
5. **End of session**: Update `.planning/STATE.md` with what was completed, any new decisions/trade-offs, and the exact next step.
6. **Commit after each feature/phase**: Once verified, commit each completed feature or phase as its own Conventional Commit. Any subsequent QA corrections must be committed as a separate `fix:` commit rather than amended into the feature commit.

## Non-Negotiable Architecture & Performance Invariants
Performance ALWAYS comes first on the hot path, while keeping module boundaries clean and auditable:
1. **Zero heap allocations on the hot path**: No `Vec`, `String`, `Box`, or dynamic allocation inside event handling (`handle_event`). Use fixed-capacity stack buffers and pre-allocated dense arrays.
2. **Zero locks on the hot path**: The input event loop is single-threaded (`epoll`) and exclusively owns all active physical FDs, virtual FDs, and translator state. Do not introduce `Arc<Mutex<...>>` on the hot path.
3. **Zero config parsing on the hot path**: YAML (`serde_yaml_ng`) runs strictly on the cold path (startup and hot-reload) and compiles into an immutable, flat `CompiledProfile`.
4. **Static dispatch for translators**: Translators are baked into Rust as an `enum` (no `Box<dyn Translator>`, no external `.so` plugin ABI).
5. **No `/dev/input` permission hacks**: Use `EVIOCGRAB` exclusively (default `true`, optional `grab = false` per device). Never `chmod` or mutate device node permissions.
6. **No stuck outputs**: Every profile switch, hot-reload, or `cpit release` MUST clear all currently held virtual outputs before swapping/detaching.
7. **Fail-safe hot-reload**: Invalid YAML or validation errors during hot-reload MUST log the error and preserve the last known-good active profile.
8. **Preserve v2 hooks**: Keep `ff_target` / `O_RDWR` / V-Device FF descriptor hooks and `StateObserver` (for named toggles/layers) clean and unbroken.
9. **Strictly generic, zero game-specific logic**: CPit's Rust codebase must never contain game-specific behavior, game names, hardcoded HUD/keybind assumptions, or per-title workarounds. All game-specific mappings, curves, signals, and companions belong strictly in user YAML profiles (and optional `examples/`).

## Testing Standards
- **Unit tests**: Every translator must have thorough unit tests covering normal paths, device-level & translator-level inverts, deadzone/curve edge cases, timing/pulse with fake clocks, and `reset()` output clearing.
- **Integration tests**: Drive the full daemon state machine through trait-abstracted fake I/O (`EvdevSource`, `UinputSink`, `HotplugMonitor`, `Timer`, `ConfigWatcher`)—no real hardware required.
- **Concurrency / race tests**: Explicitly test single-instance `flock` races, concurrent IPC clients, rapid profile switches, and debounced hot-reloads.

## Commit & Shell Conventions
- Use Conventional Commits (`feat:`, `fix:`, `chore:`, `docs:`, `refactor:`, `test:`).
- Commit after each completed feature/phase; QA corrections must be recorded in a separate `fix:` commit.
- Shell scripts must use `#!/usr/bin/env bash` and `set -euo pipefail`.
