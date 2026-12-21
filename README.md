# CPit

**High-performance Linux input remapping daemon, virtual sim-rig multiplexer, and Steam launcher written in Rust.**

> **Documentation Site**: Browse searchable docs at **[tkilb.github.io/cpit](https://tkilb.github.io/cpit/)** (built with `mdBook` directly from `docs/`).

CPit merges arbitrary physical Linux `evdev` devices—HOTAS sticks, throttles, racing wheels, dual pedals, button boxes, gamepads, and keyboards—into clean, profile-driven virtual `uinput` devices with sub-microsecond latency, precompiled response curves, Force Feedback passthrough, live hot-reload, and one-line Steam launch integration.

---

## Why CPit Exists

Linux sim gaming (flight sims, mech sims, racing sims, space sims) is chronically underserved by existing input tooling. Modern titles running natively or through Proton frequently:
- Struggle with more than one or two physical USB controllers,
- Expect a single DirectInput joystick or XInput gamepad rather than separate pedals, throttle, and stick devices,
- Lack per-axis response curves, inner/outer/radial deadzones, axis merging (e.g., dual racing pedals → single rudder axis), or axis splitting (e.g., analog axis/pedal → discrete button thresholds or directional outputs),
- Leave you toggling remappers manually before and after every game session.

CPit solves this as a single, self-contained Rust binary that stays completely out of the way until a game launches, projects only the virtual devices that game needs, and cleanly releases everything the moment the game exits.

---

## The Journey: From MoltenGamepad to CPit

CPit was born out of two years of daily use with [MoltenGamepad](https://github.com/jgeumlek/MoltenGamepad) on Linux.

What MoltenGamepad did well was its core insight: **combining multiple physical input devices into a single projected virtual device**. That model worked well enough to build a real sim setup around, and to bridge its biggest ergonomic gap—launching automatically with Steam games—I originally wrote a companion wrapper ([molten-driver](https://github.com/tkilb/molten-driver)) by hand to make it feel like a "just works" experience.

Over two years, however, the mismatch between MoltenGamepad's original design goals and Linux sim gaming became impossible to work around cleanly:

- **Console-first projection**: MoltenGamepad was built primarily for Wii remotes and console controllers, projecting XInput-style gamepads rather than offering a first-class DirectInput-style virtual joystick (8 analog axes, 2 hats, 56 buttons) alongside gamepad, keyboard, and mouse—with per-profile visibility so unused virtual devices stay hidden from games.
- **Missing sim-rig primitives**: Curves, inner/outer/radial deadzones, axis merging (`combined_axis`), and axis splitting (`axis_to_btn`, `pedal_to_btn`) were never first-class concepts.
- **Architectural & operational workarounds**:
  - Relying on `/dev/input` permission and `udev` workarounds rather than exclusive `EVIOCGRAB` isolation with kernel-guaranteed cleanup on exit.
  - Crude, imperative slot-based config files that were difficult to read and maintain even for technical users.
  - No live hot-reload: tuning a curve, deadzone, or binding during initial game setup meant constantly stopping and restarting the mapper.
  - No Force Feedback passthrough to physical wheels or sticks.
- **No native game lifecycle**: Like most Linux remappers, MoltenGamepad had no awareness of game launch/exit, requiring external wrapper scripts (`molten-driver`) just to switch profiles and clean up after a session.

**CPit** is a ground-up re-imagining of that workflow in Rust—combining the multi-device projection model, first-class sim-rig translators, declarative YAML configs with fail-safe hot-reload, Force Feedback, telemetry, and the `molten-driver` Steam launcher into one clean, auditable daemon.

---

## Key Features

- **4 Profile-Driven Virtual Devices (with Live Diffing)**:
  - `CPit V-Keyboard`, `CPit V-Mouse`, `CPit V-Joystick` (8 DirectInput axes, 2 hats, 56 buttons), and `CPit V-Gamepad` (Xbox 360 / `xpad` mimic).
  - Unchanged virtual devices remain open across same-profile hot-reloads so running games never see a USB disconnect.
- **First-Class Sim-Rig Translators & Curves**:
  - `btn_to_btn`, `btn_to_axis`, `btn_to_rel`, `axis_to_axis`, `axis_to_btn`, `axis_to_rel`, `pedal_to_btn`, `combined_axis` (dual pedals → centered axis), `thumbstick` (radial deadzone + radial curve), `toggle`, `pulse`, `double_tap` (guard dangerous buttons), `multi`, `chord`, `layer`/`shift` (up to 16 layers including on-the-fly curve switching), and zero-alloc `signal` / `axis_to_signal` hooks.
  - Precompiled response curves: exponent/gamma LUT, cubic S-curve, and custom symmetric/asymmetric piecewise control points.
- **Zero-Friction Steam & Companion Launcher (`cpit launch`)**:
  - Single launch option: `cpit launch -- %command%`.
  - Auto-starts the single-instance daemon, matches `steam_app_id`, injects `SDL_GAMECONTROLLER_IGNORE_DEVICES` for grabbed devices, spawns/cleans up per-profile `companions`, and reverts to `idle` on game exit (`--no-revert` supported for intermediate launchers).
- **Fail-Safe Live Hot-Reload & Mid-Game Troubleshooting**:
  - Watches `~/.config/cpit/{devices,profiles}/*.{yaml,yml}` via `inotify` (debounced). Invalid YAML logs an error and preserves the last known-good profile.
  - `cpit release [device]` / `cpit grab [device]` temporarily releases `EVIOCGRAB` mid-game while keeping virtual devices alive.
  - Incomplete mappings (omitting `from` or `to`) compile as zero-cost TODO placeholders surfaced in `cpit status` and `cpit todo`.
- **Off-Hot-Path Force Feedback & Haptics**:
  - Dedicated `cpit-ff` worker forwards `UI_FF_UPLOAD`, `UI_FF_ERASE`, and `EV_FF` (`FF_GAIN`, `FF_AUTOCENTER`) to a profile's designated `ff_target` without stalling input latency, automatically erasing effects on release, switch, disconnect, or exit.
- **Lock-Free State Telemetry & Companion IPC**:
  - Atomic `$XDG_RUNTIME_DIR/cpit/state.json` + `cpit watch [--json]` NDJSON streaming for Waybar/HUDs/scripts, driven by a zero-alloc SPSC ring buffer.
  - Versioned Unix-socket Companion IPC (`Hello`, `ListProfiles`, `Tap`, `Hold`, `AxisOffset` with deadman TTL, `GetAxis`).

---

## Guiding Principles & Engineering Standards

CPit is built around strict, mechanically enforced invariants (see [AGENTS.md](AGENTS.md)):

1. **Two-World Architecture**: YAML parsing, validation, and LUT compilation run strictly on the cold path. The hot path is a single-threaded `epoll` loop with **zero heap allocations**, **zero locks**, and **static `enum` dispatch**—measured at **~12–52 ns** per event (`cargo bench --bench hot_path`) and proven to perform **0 heap allocations** via a custom counting `GlobalAlloc` test ([tests/hot_path_zero_alloc.rs](tests/hot_path_zero_alloc.rs)).
2. **No `/dev/input` Permission Hacks**: Exclusive isolation uses `EVIOCGRAB` exclusively (optional `grab: false` per device). If CPit exits or crashes, the kernel automatically releases every grab.
3. **No Stuck Outputs**: Every profile switch, hot-reload, `cpit release`, `SYN_DROPPED`, disconnect, or `SIGTERM` cleanly clears all held virtual outputs before detaching.
4. **Strictly Generic Core**: Zero game-specific logic, hardcoded titles, or per-game workarounds exist in the Rust codebase; all game-specific mappings live in user YAML profiles.
5. **Verifiable Quality & Transparent Audits**:
   - Crate-wide `unsafe_code = "deny"` with tightly scoped `// SAFETY:` blocks confined to Linux syscall wrappers and the lock-free ring.
   - Hardware-free integration & concurrency test suites over narrow I/O traits (`src/io/traits.rs`).
   - GitHub Actions CI ([.github/workflows/ci.yml](.github/workflows/ci.yml)) running `./scripts/verify.sh` (`fmt`, `clippy -D warnings`, all tests), `cargo bench --no-run`, **Miri** on the lock-free `unsafe` telemetry primitives, and `cargo audit`.
   - Public [Software Hygiene Audit & Remediation Plan](docs/tech/audit-remediation.md) tracking all 16 identified reliability, soundness, validation, and performance findings—each closed with a dedicated regression test.

---

## Statement of AI Use

CPit was built using **AI-assisted, agentic engineering workflows** directed by **Tyler Kilburn** ([LinkedIn](https://www.linkedin.com/in/tyler-k-71a45132))—a Solution Architect with **15+ years of professional software engineering experience** (B.S. in Computer Science) and **2+ years of leveraging AI in professional software development**.

This is **not** unreviewed "AI slop": architecture, domain requirements, and invariants ([AGENTS.md](AGENTS.md)) are human-directed, and every core claim is mechanically verified via CI (`fmt`, `clippy -D warnings`, fake-I/O integration/concurrency suites, custom `GlobalAlloc` zero-allocation proof, `criterion` benchmarks, Miri on lock-free `unsafe` primitives, `cargo audit`, and a transparent, regression-tested [security & reliability audit](docs/tech/audit-remediation.md)). See [docs/tech/ai-engineering.md](docs/tech/ai-engineering.md) for the full statement and verification matrix.

---

## Quick Start

```bash
# 1. Build release binary into ~/bin/cpit and seed sample configs in ~/.config/cpit/
make install

# 2. Validate your device and profile YAML files
cpit check

# 3. Optional: install the systemd --user service
make install-service
```

In Steam → Game Properties → Launch Options:

```text
cpit launch -- %command%
```

---

## Documentation

- **Searchable Docs Site (`mdBook`)**: [tkilb.github.io/cpit](https://tkilb.github.io/cpit/)
- **User Guide & YAML Reference**: [docs/user/README.md](docs/user/README.md)
- **Steam & Wrapper Launch Options** (`gamescope`, `mangohud`, `gamemoderun`, Lutris, Heroic): [docs/user/launch-options.md](docs/user/launch-options.md)
- **Technical Architecture & Benchmarks**: [docs/tech/architecture.md](docs/tech/architecture.md)
- **Companion IPC Protocol (v1)**: [docs/tech/companion-ipc.md](docs/tech/companion-ipc.md)
- **Software Hygiene Audit & Remediation**: [docs/tech/audit-remediation.md](docs/tech/audit-remediation.md)
- **Statement of AI Use & Engineering Rigor**: [docs/tech/ai-engineering.md](docs/tech/ai-engineering.md)
- **Changelog**: [CHANGELOG.md](CHANGELOG.md)
- **Sample Config Templates**: [examples/config/](examples/config/)
- **Real-World Production Configs** (10+ devices & 25+ game profiles): [tkilb/gamefiles](https://github.com/tkilb/gamefiles) (`cpit/`)

## Pay It Forward

I don't accept donations—if CPit helped you out, please [pay it forward](docs/pay-it-forward.md) to your favorite charity and make the world a better place.

## License

MIT — see [LICENSE](LICENSE).
