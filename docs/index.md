# What Is CPit?

**CPit** is a high-performance Linux input remapping daemon, virtual sim-rig controller multiplexer, and Steam launcher written in Rust.

If you game on Linux with a **HOTAS stick and throttle, rudder or racing pedals, a steering wheel, a gaming keypad (like an Azeron Cyborg), or multiple controllers at once**, CPit combines your physical hardware into clean, game-specific **virtual controllers** (`CPit V-Joystick`, `CPit V-Gamepad`, `CPit V-Keyboard`, `CPit V-Mouse`)—with sub-microsecond latency, precompiled response curves, Force Feedback passthrough, live hot-reload, and one-line Steam launch integration (`cpit launch -- %command%`).

When your game exits, CPit automatically releases everything and gets completely out of your way.

---

## Why CPit Exists

Linux sim gaming (flight sims, mech sims, racing sims, space sims) is chronically underserved by existing input tooling. Modern titles running natively or through Proton frequently:

- Struggle with more than one or two physical USB controllers,
- Expect a single DirectInput joystick or XInput gamepad rather than separate pedals, throttle, and stick devices,
- Lack per-axis response curves, inner/outer/radial deadzones, axis merging (e.g., dual racing/sim pedals → single centered rudder axis), or axis splitting (e.g., analog axis/pedal → discrete button thresholds),
- Force you to manually start, switch, and stop remappers before and after every game session.

CPit solves this as a single, self-contained Rust binary designed to "just work" from Steam.

---

## The Story: From MoltenGamepad to CPit

CPit was born out of two years of daily Linux gaming with [MoltenGamepad](https://github.com/jgeumlek/MoltenGamepad).

What MoltenGamepad did well was its core insight: **combining multiple physical input devices into a single projected virtual device**. That model worked well enough to build a real sim rig around, and to bridge its biggest ergonomic gap—launching automatically with Steam games—I originally wrote a companion wrapper ([molten-driver](https://github.com/tkilb/molten-driver)) by hand to make it feel like a "just works" experience.

Over two years, however, the gap between MoltenGamepad's original design goals and Linux sim gaming became impossible to work around cleanly:

- **Console-first projection**: MoltenGamepad was built primarily for Wii remotes and console controllers, projecting XInput-style gamepads rather than offering a first-class DirectInput-style virtual joystick (8 analog axes, 2 hats, 56 buttons) alongside gamepad, keyboard, and mouse—with per-profile visibility so unused virtual devices stay hidden from games.
- **Missing sim-rig primitives**: Curves, inner/outer/radial deadzones, axis merging (`combined_axis`), and axis splitting (`axis_to_btn`, `pedal_to_btn`) were never first-class concepts.
- **Architectural & operational friction**:
  - Relying on `/dev/input` permission and `udev` workarounds rather than exclusive `EVIOCGRAB` isolation with kernel-guaranteed cleanup on exit.
  - Crude, imperative slot-based config files that were confusing even for technical users.
  - No live hot-reload: tuning a curve, deadzone, or binding during initial game setup meant constantly stopping and restarting the mapper.
  - No Force Feedback passthrough to physical wheels or sticks.
- **No native game lifecycle**: Like most Linux remappers, MoltenGamepad had no awareness of game launch or exit, requiring external wrapper scripts just to switch profiles and clean up.

**CPit** is a ground-up re-imagining of that workflow in Rust—combining multi-device projection, first-class sim-rig translators, readable YAML configs with fail-safe hot-reload, Force Feedback, live telemetry, and the `molten-driver` Steam launcher into one clean, auditable daemon.

---

## Guiding Principles & Engineering Rigor

- **Zero-allocation, zero-lock hot path**: YAML parsing and curve LUT compilation run strictly on startup/reload. Event dispatch runs in a single-threaded `epoll` loop measured at **~12–52 ns** per event with **0 heap allocations** (mechanically proven by a custom counting `GlobalAlloc` test).
- **Safe device isolation**: Uses Linux `EVIOCGRAB` exclusively—never `chmod`s `/dev/input`. Exiting a game, running `cpit release`, or even killing CPit immediately restores normal input.
- **No stuck outputs**: Every profile switch, hot-reload, `cpit release`, disconnect, or `SIGTERM` cleanly clears all held virtual outputs.
- **Transparent AI-assisted engineering**: CPit is directed by Tyler Kilburn (Solution Architect, 15+ years in professional software engineering) and backed by CI (`fmt`, `clippy -D warnings`, fake-I/O integration & concurrency suites, Miri on lock-free `unsafe` primitives, `cargo audit`, and a public, regression-tested [Software Hygiene Audit](tech/audit-remediation.md)). See [Statement of AI Use & Engineering Rigor](tech/ai-engineering.md) for the full verification matrix.

---

## Where to Go Next

Use the sidebar (or press `S` to search):

- **First time using CPit?** Start with [Getting Started & Walkthroughs](user/README.md) — covers the **Devices vs. Profiles** mental model, one-time permissions (including Bazzite/SteamOS notes), how `EVIOCGRAB` works, `udev`/`evtest` discovery, a 5-minute **Alien Swarm + Azeron Cyborg** "Hello World", and a **free flight sim** (FlightGear / DCS / War Thunder) HOTAS + T-LCM pedals walkthrough.
- **Using `gamescope`, `mangohud`, `gamemoderun`, Lutris, or Heroic?** See [Steam & Wrapper Launch Options](user/launch-options.md).
- **Inspecting internals or building a companion HUD/script?** See [Architecture & Benchmarks](tech/architecture.md) and [Companion IPC Protocol (v1)](tech/companion-ipc.md).
- **Browse real configs**: [github.com/tkilb/gamefiles](https://github.com/tkilb/gamefiles) (10+ real devices & 25+ game profiles) · **Source**: [github.com/tkilb/cpit](https://github.com/tkilb/cpit)
