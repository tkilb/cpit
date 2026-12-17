# CPit User Guide

> Looking for the project overview, guiding principles, Statement of AI Use, and the MoltenGamepad-to-CPit story? See the top-level [README.md](../../README.md).
>
> **Real-World Configs**: Ready-to-copy templates live in [examples/config/](../../examples/config/), and a full library of real daily-driver device maps (Azeron Cyborg, VKB Gladiator, WinWing Orion 2, Thrustmaster T-LCM, Glove80) and 25+ game profiles is available in [tkilb/gamefiles](https://github.com/tkilb/gamefiles) (under `cpit/`).

---

## 0. The Mental Model: Devices vs. Profiles (Read This First!)

If you're new to Linux or controller remapping, CPit splits your configuration into **two simple folders** inside `~/.config/cpit/`:

```text
~/.config/cpit/
├── devices/    ← "What hardware is plugged into my PC?" (write ONCE per controller)
└── profiles/   ← "What should my controllers do in THIS game?" (write ONE per game)
```

- **Device files (`devices/*.yaml`)** describe a physical piece of hardware you own—like your joystick, pedals, or keypad. You set each one up **once** and rarely touch it again. It tells CPit:
  1. How to recognize the hardware when it's plugged in (`match:`),
  2. Any hardware quirks, like a pedal that reads backwards (`axes:`), and
  3. Friendly nicknames for its buttons and pedals (`aliases:`) so you can write `tlcm.gas` or `cyborg.pe` instead of cryptic numbers like `KEY(710)`.
- **Profile files (`profiles/*.yaml`)** describe **one game** (like `alien-swarm.yaml` or `flight-sim.yaml`). A profile picks which virtual controller(s) the game should see (`virtual_devices:`), links to the game's Steam App ID (`steam_app_id:`), and maps your friendly device nicknames to in-game buttons and axes (`maps:`).

**Why split them?** Because if you play 20 games with the same pedals or keypad, you never have to look up button numbers again—and if you ever fix an inverted axis, you fix it **once** in `devices/` and all 20 game profiles inherit the fix automatically.

---

## 1. Prerequisites & Linux Permissions (One-Time Setup)

CPit reads physical controllers from `/dev/input/event*` and creates virtual controllers through `/dev/uinput`.

> **On Bazzite / SteamOS?** Gaming-focused distros like Bazzite usually configure `/dev/uinput` and controller permissions out of the box. You can check by opening a terminal and running `ls -l /dev/uinput`—if your user can read/write it (or you are already in the `input` group via `groups`), you can skip straight to [Installation](#2-installation)!

On standard Linux distros (Arch, Ubuntu, Fedora, etc.), run these one-time commands:

1. **Add your user to the `input` group**:
   ```bash
   sudo usermod -aG input "$USER"
   ```
2. **Allow the `input` group to access `/dev/uinput`** (create `/etc/udev/rules.d/99-cpit-uinput.rules`):
   ```text
   KERNEL=="uinput", MODE="0660", GROUP="input", OPTIONS+="static_node=uinput"
   ```
   Then reload `udev` rules and log out/back in so your group membership takes effect:
   ```bash
   sudo udevadm control --reload-rules && sudo udevadm trigger
   ```

> **Tip**: If you plan to use Force Feedback (`ff_target: true`), `udev` must grant read-write (`0660`) access on the physical wheel/gamepad node to your user/group (most gaming distros and `steam-devices` rules already do this via `TAG+="uaccess"`).

---

## 2. Installation

Build the optimized release binary into `~/bin/cpit` and seed `~/.config/cpit/` with sample templates (preserving any existing configs):

```bash
make install
```

Make sure `~/bin` is in your `$PATH` (and in Steam's environment—on most desktop sessions `~/.profile` or `~/.bash_profile` handles this).

Optionally install the `systemd --user` service if you prefer the daemon running at login (otherwise `cpit launch` auto-starts it on demand):

```bash
make install-service
systemctl --user enable --now cpit.service
```

---

## 3. What Is Device Grabbing (`EVIOCGRAB`)?

Normally on Linux, when you press a button or move a joystick, the kernel broadcasts that event to **every** program listening to `/dev/input/event*` (your desktop, Steam, and your game). If a remapper also emits a virtual key or joystick event, the game sees **both** the raw physical input and the remapped virtual input at the same time (**double input**).

When CPit activates a profile, it uses the Linux kernel's `EVIOCGRAB` ioctl to **grab** each physical device (unless `grab: false` is set).

### Why Grabbing Dedicated Controllers Is Helpful
- **Eliminates double inputs**: While grabbed, the kernel delivers that device's events *only* to CPit. Your game sees only CPit's clean virtual devices (`CPit V-Joystick`, `CPit V-Keyboard`, etc.).
- **Keeps finicky games happy**: Many native and Proton games get confused by 3+ USB controllers, raw pedals, or unnamed high-numbered buttons. Grabbing hides the raw hardware so the game only sees the clean virtual device(s) you chose in `virtual_devices:`.
- **Prevents desktop bleed-through**: Stray stick, throttle, or keypad presses won't accidentally trigger desktop shortcuts or browser actions in the background.
- **Safe by construction**: CPit never `chmod`s `/dev/input` or hides device nodes. Because `EVIOCGRAB` is tied to CPit's open file descriptor, the kernel **automatically releases the grab** the instant you exit the game (returning to `idle`), run `cpit release`, or even if CPit crashes or is killed.

> **WARNING — Never grab your primary desktop keyboard or mouse!**  
> Only use `grab: true` (the default) on dedicated gaming peripherals (joysticks, throttles, pedals, wheels, gamepads, or gaming keypads like an Azeron Cyborg). If you grab your **main desktop keyboard or mouse**, your desktop and terminal will stop receiving input from them while the profile is active—so you won't be able to type `cpit release` or Alt-Tab!  
> If you want CPit to listen to hotkeys on your everyday keyboard or mouse, **always set `grab: false`** in its device config (or under the profile's `devices:` override).

### Mid-Game Escape Hatch (`cpit release` / `cpit grab`)
Need a grabbed peripheral back on the desktop without closing the game? Run `cpit release` (or `cpit release <device_id>`). CPit clears held virtual outputs and drops `EVIOCGRAB` while keeping virtual devices alive so the game never disconnects; run `cpit grab` when ready to resume.

---

## 4. "Hello World" in 5 Minutes: Alien Swarm + Azeron Cyborg

If this is your first time using CPit, **Alien Swarm** (100% free on Steam, App ID `630`—or **Alien Swarm: Reactive Drop**, also free, App ID `563560`) is a great zero-risk "Hello World" to verify your pipeline end-to-end.

Below is a real-world walkthrough using an **Azeron Cyborg Keypad**, which also demonstrates how CPit handles devices with non-standard button codes via `KEY(###)` and human-readable `aliases:`.

### Step 1: Discover Your Device (`udev` & `evtest`)

Before writing a device YAML file, you need two things: how to **match** the device (`name`, `vendor`/`product`, or `phys`) and what **event codes** its buttons and axes emit.

#### A. Find Your Device Node & `udev` Metadata

List readable USB input symlinks to see which `/dev/input/event*` node corresponds to your controller:

```bash
ls -l /dev/input/by-id/
```

Example output:
```text
usb-Azeron_LTD_Azeron_Keypad-event-joystick -> ../event12
usb-Thrustmaster_Thrustmaster_Sim_Pedals-event-joystick -> ../event15
```

Inspect its `udev` properties (vendor/product IDs, device name, and permissions) with `udevadm`:

```bash
udevadm info --query=all --name=/dev/input/event12
```

Look for lines like:
```text
E: ID_VENDOR_ID=16d0
E: ID_MODEL_ID=10bc
E: NAME="Azeron LTD Azeron Keypad"
```

You can also list all USB `vendor:product` hex pairs at a glance with `lsusb`, or inspect parent USB attributes (helpful if you ever write a custom `udev` rule) with:

```bash
udevadm info --attribute-walk --name=/dev/input/event12
```

#### B. Read Live Button & Axis Codes with `evtest`

Install `evtest` if you don't have it yet:

```bash
# Arch / CachyOS / Manjaro
sudo pacman -S evtest

# Debian / Ubuntu / Pop!_OS
sudo apt install evtest

# Fedora
sudo dnf install evtest

# Bazzite / Fedora Atomic (check if already installed with `which evtest`)
rpm-ostree install evtest # or run inside a distrobox container
```

Run `evtest` (if CPit is currently grabbing the device, run `cpit release` first so `evtest` can see live events):

```bash
evtest
```

Pick your device number from the menu (or pass the path directly, e.g. `evtest /dev/input/event12`). `evtest` prints a header followed by live events as you press buttons or move axes:

```text
Input device ID: bus 0x3 vendor 0x044f product 0xb371 version 0x111
Input device name: "Thrustmaster Sim Pedals"
Supported events:
  Event type 3 (EV_ABS)
    Event code 0 (ABS_X)
      Min        0
      Max    65535
...
Testing ... (interrupt to exit)
Event: time 1734460001.123456, type 1 (EV_KEY), code 288 (BTN_TRIGGER), value 1
Event: time 1734460001.456789, type 1 (EV_KEY), code 713 (?), value 1
Event: time 1734460001.789012, type 3 (EV_ABS), code 0 (ABS_X), value 32768
```

How to read that into your CPit device YAML:
- `vendor 0x044f product 0xb371` → `match: { vendor: 0x044f, product: 0xb371 }`
- `Input device name: "Azeron LTD Azeron Keypad"` → `match: { name: "Azeron LTD Azeron Keypad" }`
- `type 1 (EV_KEY), code 288 (BTN_TRIGGER)` → use `BTN_TRIGGER`
- `type 1 (EV_KEY), code 713 (?)` (unnamed high-numbered button) → use raw numeric syntax `KEY(713)`
- `type 3 (EV_ABS), code 0 (ABS_X)` → use `ABS_X` (if the value *decreases* when you press a pedal, set `axes: { ABS_X: { invert: true } }`)

Press `Ctrl-C` to exit `evtest`.

### Step 2: Create a Device Config (`~/.config/cpit/devices/cyborg.yaml`)

Device configs live in `~/.config/cpit/devices/`. The device `id` defaults to the filename stem (`cyborg`), and `aliases:` lets you give ergonomic names to raw codes so your game profiles stay readable:

```yaml
# ~/.config/cpit/devices/cyborg.yaml
id: cyborg
match:
  name: "Azeron LTD Azeron Keypad"
grab: true # exclusively grab while a profile is active; released automatically on idle/exit
aliases:
  # Thumbstick axes
  abs_x: ABS_X
  abs_y: ABS_Y

  # Thumb cluster (raw numeric codes from evtest)
  t1: KEY(713)
  t2: KEY(709)
  t3: KEY(708)
  t4: KEY(707)

  # Index / Middle / Ring / Pinkie examples
  i2: KEY(291)
  i3: KEY(296)
  ie: KEY(292)
  m2: KEY(290)
  m3: KEY(295)
  r2: KEY(289)
  pe: KEY(710)
```

> **Using a standard gamepad or joystick instead?** Swap `match:` for your device's `vendor:` and `product:` (see [examples/config/devices/](../../examples/config/devices/)) and use standard names like `BTN_SOUTH`, `BTN_TRIGGER`, `ABS_X`, `ABS_Y`.

### Step 3: Create a Profile (`~/.config/cpit/profiles/alien-swarm.yaml`)

```yaml
# ~/.config/cpit/profiles/alien-swarm.yaml
steam_app_id: [630, 563560] # Alien Swarm (630) & Alien Swarm: Reactive Drop (563560)

virtual_devices:
  keyboard: true
  mouse: false
  joystick: false
  gamepad: false

maps:
  # Thumbstick -> WASD movement via axis_to_btn
  - name: Move Left
    from: cyborg.abs_x
    to: { axis_to_btn: { threshold: 0.35, direction: negative, out: key:KEY_A } }
  - name: Move Right
    from: cyborg.abs_x
    to: { axis_to_btn: { threshold: 0.35, direction: positive, out: key:KEY_D } }
  - name: Move Up
    from: cyborg.abs_y
    to: { axis_to_btn: { threshold: 0.35, direction: negative, out: key:KEY_W } }
  - name: Move Down
    from: cyborg.abs_y
    to: { axis_to_btn: { threshold: 0.35, direction: positive, out: key:KEY_S } }

  # Direct button -> key bindings
  - { from: cyborg.pe, to: key:KEY_F, name: Secondary Fire }
  - { from: cyborg.ie, to: key:KEY_R, name: Reload }
  - { from: cyborg.m2, to: key:KEY_SPACE, name: Combat Roll }
  - { from: cyborg.r2, to: key:KEY_LEFTSHIFT, name: Walk }
  - { from: cyborg.i2, to: key:KEY_E, name: Use / Interact }
  - { from: cyborg.i3, to: key:KEY_Q, name: Swap Weapon }
  - { from: cyborg.t2, to: key:KEY_TAB, name: Mission Briefing }
  - { from: cyborg.t1, to: key:KEY_ESC, name: Menu / Cancel }
```

### Step 4: Validate, Launch & Test Live Hot-Reload

1. **Validate your YAML before launching**:
   ```bash
   cpit check
   ```
   If you mistyped a key name, alias, or forgot to enable `virtual_devices.keyboard`, `cpit check` tells you immediately.
2. **Set Steam Launch Options** (Steam → Alien Swarm → Properties → General → Launch Options):
   ```text
   cpit launch -- %command%
   ```
3. **Launch the game**: CPit auto-starts the daemon, activates `alien-swarm`, grabs your Cyborg, and projects `CPit V-Keyboard`.
4. **Try live hot-reload**: While the game is open, edit a key in `alien-swarm.yaml` and save. CPit reloads cleanly within ~100 ms without disconnecting the virtual keyboard. If you introduce a syntax error, CPit logs it and keeps your last working profile active.
5. **Exit the game**: CPit automatically switches back to `idle`, destroys the virtual keyboard, and releases `EVIOCGRAB` on your Cyborg.

---

## 5. Free Flight Sim Use Case (HOTAS + Pedals + Curves)

If you want to test multi-device merging, DirectInput virtual joystick projection, response curves, and shift layers without buying a sim first, three great free options work well on Linux:

- **FlightGear** — 100% free, open-source, Linux-native flight simulator (available via your distro package manager or Flatpak; no account required).
- **DCS World Steam Edition** — Free-to-play on Steam (`steam_app_id: 223750`), includes the TF-51D Mustang and Su-25T Frogfoot for free.
- **War Thunder** — Free-to-play on Steam (`steam_app_id: 236390`), Linux-native with full Simulator Battles HOTAS/rudder support.

Here is a complete multi-device pattern merging a joystick (`vkb_gladiator`) and Thrustmaster T-LCM sim pedals (`tlcm`) into a single `CPit V-Joystick`:

```yaml
# ~/.config/cpit/profiles/flight-sim.yaml
steam_app_id: [223750, 236390] # DCS World / War Thunder (or launch manually with `cpit profile flight-sim`)

virtual_devices:
  joystick: true  # 8 DirectInput axes, 2 hats, 56 buttons
  keyboard: true
  gamepad: false  # hidden to prevent XInput conflicts
  mouse: false

maps:
  # Pitch & Roll with exponent response curves (soft center for formation/refueling)
  - name: Roll
    from: vkb_gladiator.ABS_X
    to:
      axis_to_axis: { out: joy_axis:ABS_X, deadzone: 0.04, outer_deadzone: 0.98, curve: 1.8 }

  - name: Pitch
    from: vkb_gladiator.ABS_Y
    to:
      axis_to_axis: { out: joy_axis:ABS_Y, deadzone: 0.04, outer_deadzone: 0.98, curve: 1.8 }

  # Axis Merging: combine left (clutch) + right (gas) pedals into a single centered rudder axis
  - name: Rudder (Combined Pedals)
    neg: tlcm.clutch
    pos: tlcm.gas
    to:
      combined_axis: { out: joy_axis:ABS_RZ, deadzone: 0.03, curve: 1.5 }

  # On-the-fly precision curve layer while holding pinkie trigger
  - name: Precision Shift
    from: vkb_gladiator.BTN_PINKIE
    to: { shift: precision }

  - name: Precision Roll
    layer: precision
    from: vkb_gladiator.ABS_X
    to:
      axis_to_axis: { out: joy_axis:ABS_X, deadzone: 0.04, curve: 3.0, sensitivity: 0.65 }

  - name: Precision Pitch
    layer: precision
    from: vkb_gladiator.ABS_Y
    to:
      axis_to_axis: { out: joy_axis:ABS_Y, deadzone: 0.04, curve: 3.0, sensitivity: 0.65 }

  # Unmapped action inventory (zero runtime cost; surfaced in `cpit status` & `cpit todo`)
  - name: Flaps Toggle
    note: bind on throttle base later
    to: key:KEY_F
```

For non-Steam sims like FlightGear, run:

```bash
cpit launch --profile flight-sim -- fgfs
```

---

## 6. Configuration Layout & YAML Reference

> For the complete field-by-field reference of every device option, profile option, output target prefix, translator, curve option, and `cpit check` validation rule, see [YAML Mapping Schema Reference](mapping-schema.md).

```text
~/.config/cpit/
├── devices/
│   ├── cyborg.yaml        # Device id defaults to filename stem ("cyborg")
│   ├── tlcm.yaml
│   └── vkb_gladiator.yaml
└── profiles/
    ├── alien-swarm.yaml   # Matched by name or steam_app_id
    └── flight-sim.yaml
```

### Device Config Fields
- `id`: Optional override (defaults to filename stem).
- `match`: One or more of `vendor` (hex/int), `product` (hex/int), `name` (exact string), `phys` (exact string).
- `grab`: Default `true`. Set `false` to listen passively without blocking desktop input.
- `ff_target`: Default `false`. Set `true` on a Force Feedback wheel/gamepad (at most one per profile).
- `axes`: Per-axis `{ min, max, invert }` overrides (kernel `EVIOCGABS` bounds are queried automatically when `min`/`max` are omitted).
- `aliases`: Friendly names mapping to `KEY_*`, `BTN_*`, `ABS_*`, or raw numeric `KEY(###)` / `ABS(###)`.

### Profile Config Fields
- `steam_app_id`: Single integer or list of integers (must be unique across profiles).
- `virtual_devices`: `{ keyboard, mouse, joystick, gamepad }` booleans.
- `devices`: Per-profile `{ grab, ff_target }` overrides keyed by device ID.
- `companions`: Optional list of command arrays (e.g. `[["cpit-hud", "run", "--config", "~/.config/cpit-hud/sim.yaml"]]`) automatically spawned with `CPIT_SOCKET` by `cpit launch` and stopped cleanly (`SIGTERM`) on game exit.
- `maps`: Unified list of mapping entries (block or inline flow style).

### Output Targets & Translators
- **Output Targets**: `key:KEY_*`, `mouse_btn:BTN_*`, `mouse_rel:REL_*`, `joy_btn:1..56` (or `joy_btn:BTN_*`), `joy_axis:<axis>` (`ABS_X/Y/Z/RX/RY/RZ/THROTTLE/RUDDER`, `ABS_HAT0X/Y`, `ABS_HAT1X/Y`), `gamepad_btn:A` (or `gamepad_btn:BTN_*`), `gamepad_axis:<axis>` (`ABS_X/Y/Z/RX/RY/RZ`, `ABS_HAT0X/Y`), `signal:<name>` (zero-alloc telemetry signal).
- **Translators**:
  - Bare target string (shorthand `btn_to_btn` or `signal:<name>`)
  - Button inputs: `btn_to_btn`, `btn_to_axis`, `btn_to_rel`, `toggle`, `pulse`, `multi`, `signal`, `chord`, `shift` / `layer`
  - Axis inputs: `axis_to_axis`, `axis_to_btn` (`direction: positive | negative | both`), `axis_to_signal`, `axis_to_rel`, `pedal_to_btn`, `combined_axis` (`neg:` + `pos:`), `thumbstick` (`x:` + `y:`, radial deadzone + radial curve)
- **Response Curves** (on `axis_to_axis`, `axis_to_rel`, `combined_axis`, `thumbstick`):
  - `curve: <gamma>` — exponent curve (`> 1.0` softens center, `< 1.0` sharpens center)
  - `cubic: <0..1>` — smooth S-curve (`a * x^3 + (1 - a) * x`)
  - `points: [[x, y], ...]` — custom symmetric (`[0, 1]`) or asymmetric (`[-1, 1]`) piecewise control points
- **Placeholders (`todo`)**: Omit `from` (inventory placeholder) or omit `to` (inline input placeholder). Zero runtime cost; highlighted on profile load and in `cpit status` / `cpit todo`.

---

## 7. Steam Launch Options & Wrapper Co-Existence

In Steam → Game Properties → Launch Options:

```text
cpit launch -- %command%
```

For games with an intermediate launcher that exits before the game itself:

```text
cpit launch --no-revert -- %command%
```

See [launch-options.md](launch-options.md) for detailed examples combining CPit with `gamescope`, `mangohud`, `gamemoderun`, `prime-run`, environment variables, `SDL_GAMECONTROLLER_IGNORE_DEVICES`, Lutris, and Heroic.

---

## 8. CLI Quick Reference

| Command | Description |
| :--- | :--- |
| `cpit daemon` | Start the single-instance CPit daemon |
| `cpit launch [--no-revert] [--profile <name>] -- %command%` | Auto-start daemon if needed, load matching Steam App ID (or explicit) profile, inject `SDL_GAMECONTROLLER_IGNORE_DEVICES`, spawn companions, run game, revert to `idle` on exit |
| `cpit profile <name>` | Switch active profile manually (use `idle` to release everything) |
| `cpit profiles` | List all profiles configured on the running daemon (marking the active profile) |
| `cpit reload` | Manually hot-reload the active profile (also triggered automatically on file save) |
| `cpit release [device]` | Release `EVIOCGRAB` on all or one physical device mid-game while keeping Virtual Devices alive |
| `cpit grab [device]` | Re-acquire `EVIOCGRAB` and resume routing inputs |
| `cpit tap <target> [--ms 50]` | Pulse a virtual key/button (e.g. `key:KEY_V`, `joy_btn:1`) for companion tools |
| `cpit hold <target> <on\|off>` | Press-hold or release a virtual key/button (auto-cleared on profile switch / `release` / `stop`) |
| `cpit axis-offset <target> <offset> [--ttl-ms 250]` | Apply a temporary additive offset (`-2.0..=2.0`) to a virtual axis with a deadman TTL (`0` clears immediately) |
| `cpit status` | Show active profile, virtual devices, physical device grab states, and pending `todo` placeholders |
| `cpit watch [--json]` | Stream live state transitions (profile, active layers, named toggles, signals, device grab state); `--json` emits NDJSON |
| `cpit todo [profile]` | List all unmapped placeholders across one or all profiles |
| `cpit check [profile]` | Validate YAML syntax, device/alias/event-type references, and dry-run compile all (or one) profile |
| `cpit stop` | Cleanly shut down the daemon |

---

## 9. State Telemetry (`state.json` & `cpit watch`)

While `cpit daemon` is running, it atomically updates `$XDG_RUNTIME_DIR/cpit/state.json` (overrideable with `--state-file`) on every discrete state change (profile switch, named `toggle` flip, `layer`/`shift` activation, `signal` edge, or device `grab`/`release`) and removes it on clean exit:

```json
{
  "profile": "flight-sim",
  "layers": ["precision"],
  "toggles": { "Night Vision": true },
  "devices": { "vkb_gladiator": "grabbed" },
  "virtual_devices": ["CPit V-Joystick", "CPit V-Keyboard"],
  "last_event": { "event": "toggle_changed", "name": "Night Vision", "active": true }
}
```

- **Named toggles**: If a `toggle` does not specify its own `name`, it automatically inherits the `maps:` entry's `name`.
- **Waybar / Scripts**: Run `cpit watch --json` for a live NDJSON stream (one compact JSON line per transition, flushed immediately).

---

## 10. Force Feedback & Haptics

Set `ff_target: true` on a physical Force Feedback wheel, stick, or gamepad in its device config (e.g. `devices/gamepad.yaml`) or in a profile's `devices:` override block (at most one `ff_target: true` per profile):

```yaml
devices:
  gamepad: { ff_target: true }
```

When active, `CPit V-Joystick` and `CPit V-Gamepad` advertise full Force Feedback capabilities and forward game rumble/wheel effects (`UI_FF_UPLOAD`, `UI_FF_ERASE`, `EV_FF`, `FF_GAIN`, `FF_AUTOCENTER`) on a dedicated background thread (`cpit-ff`) without stalling input latency. Active effects are automatically stopped and erased on profile switch, `cpit release`, disconnect, or daemon exit.

---

## 11. Troubleshooting

- **`Permission denied` opening `/dev/uinput` or `/dev/input/event*`**: Verify your user is in the `input` group (`groups`), your `udev` rule for `/dev/uinput` is active (`ls -l /dev/uinput`), and you logged out/back in after running `usermod`.
- **Game sees BOTH the physical device and CPit's virtual device (double input)**:
  - Check `cpit status` to confirm your physical device shows `grabbed` (not `released` or `disconnected`).
  - Disable **Steam Input** for the game (Steam → Game Properties → Controller → *Disable Steam Input*), as Steam Input can read hidraw directly or remap controllers on top of CPit.
  - Ensure you launched via `cpit launch -- %command%`, which automatically injects `SDL_GAMECONTROLLER_IGNORE_DEVICES` for all grabbed devices.
- **Need to use your physical keyboard/stick on the desktop mid-game?** Run `cpit release` (or `cpit release <device_id>`). CPit clears held virtual outputs and drops `EVIOCGRAB` while keeping your virtual devices alive so the game never disconnects; run `cpit grab` when ready to resume.
- **Profile edits didn't apply**: Run `cpit check` to see the exact YAML or type-validation error. Hot-reload is fail-safe and intentionally keeps your previous working profile active until errors are fixed.
- **Game exits immediately via an intermediate launcher (e.g. EA/Ubisoft/custom launcher)**: Use `cpit launch --no-revert -- %command%` and switch back manually with `cpit profile idle` when finished.
