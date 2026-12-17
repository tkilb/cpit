# CPit User Guide

> Looking for the project overview, guiding principles, and the MoltenGamepad-to-CPit story? See the top-level [README.md](../../README.md).
>
> **Sample Configs**: Ready-to-copy templates live in `examples/config/` (`devices/g920.yaml`, `devices/vkb_gladiator.yaml`, `profiles/mw5.yaml`, `profiles/gamepad_template.yaml`).

## Installation

Build the release binary into `~/bin/cpit` and seed `~/.config/cpit/` with sample templates (preserving any existing configs):

```bash
make install
```

Optionally install the `systemd --user` unit:

```bash
make install-service
```

## Configuration Layout (`~/.config/cpit/`)

CPit uses declarative YAML (`.yaml` or `.yml`) for device and profile configuration:

```text
~/.config/cpit/
├── devices/
│   ├── g920.yaml          # Device id defaults to "g920"
│   └── vkb_stick.yaml     # Device id defaults to "vkb_stick"
└── profiles/
    └── mw5.yaml           # Profile matched by name or steam_app_id
```

### Example Device Config (`devices/g920.yaml`)
```yaml
# Optional: id: g920 (defaults to filename stem)
match:
  vendor: 0x046d
  product: 0xc262
grab: true # default true; set false to listen passively without blocking desktop input
axes:
  ABS_Y:  { invert: true } # e.g. hardware-inverted pedal
  ABS_Z:  { invert: true }
  ABS_RZ: { invert: true }
aliases:
  gas: ABS_Y
  brake: ABS_Z
  clutch: ABS_RZ
```

### Example Profile Config (`profiles/mw5.yaml`)
Profiles use a unified `maps:` list. Each entry can be written in block or inline flow style, in any key order. `name` is always optional; omitting `from` (or omitting `to`) registers the entry as a zero-cost `todo` placeholder surfaced in `cpit status` and `cpit todo`:

```yaml
steam_app_id: 784080 # or a list: [784080, 123456]
virtual_devices:
  joystick: true
  gamepad: false # hidden from the game to avoid XInput conflicts
  keyboard: true
  mouse: false

maps:
  # Direct button -> target shorthand (implicit btn_to_btn)
  - { from: vkb_stick.BTN_TRIGGER, to: joy_btn:1 }

  # Multi-source binding (either input triggers KEY_ENTER)
  - name: Target Select
    from: [orion2.r, vkb_stick.t2a]
    to: key:KEY_ENTER

  # Axis with response curve
  - name: Torso X
    from: vkb_stick.ABS_X
    to:
      axis_to_axis: { out: joy_axis:ABS_X, deadzone: 0.05, outer_deadzone: 0.95, curve: 2.0 }

  # Combined axis (neg + pos pedals -> single centered axis)
  - name: Yaw Rudder
    neg: tlcm.left
    pos: tlcm.right
    to:
      combined_axis: { out: joy_axis:ABS_RZ, invert: true, deadzone: 0.02 }

  # Layer shift + layer-scoped override
  - name: Sniper Shift
    from: vkb_stick.BTN_PINKIE
    to: { shift: sniper }

  - name: Sniper Aim X
    layer: sniper
    from: vkb_stick.ABS_X
    to:
      axis_to_axis: { out: joy_axis:ABS_X, deadzone: 0.05, curve: 3.0 }

  # Multiple translators on one input
  - name: Slew X
    from: orion2.i_x
    to:
      - axis_to_btn: { threshold: 0.5, direction: negative, out: key:KEY_LEFT }
      - axis_to_btn: { threshold: 0.5, direction: positive, out: key:KEY_RIGHT }

  # Unbound entry (no `from`) -> automatic TODO placeholder!
  - name: Coolant Flush
    note: put on throttle
    to: key:KEY_C
```

### YAML Schema Quick Reference
- **Output Targets**: `key:KEY_*`, `mouse_btn:BTN_*`, `mouse_rel:REL_*`, `joy_btn:1..56` (or `joy_btn:BTN_*`), `joy_axis:<axis>` (`ABS_X/Y/Z/RX/RY/RZ/THROTTLE/RUDDER`, `ABS_HAT0X/Y`, `ABS_HAT1X/Y`), `gamepad_btn:A` (or `gamepad_btn:BTN_*`), `gamepad_axis:<axis>` (`ABS_X/Y/Z/RX/RY/RZ`, `ABS_HAT0X/Y`), `signal:<name>` (zero-alloc telemetry signal).
- **Translators**: bare target string (shorthand `btn_to_btn` or `signal:<name>`), `btn_to_btn`, `btn_to_axis`, `btn_to_rel`, `axis_to_axis`, `axis_to_btn`, `axis_to_signal`, `axis_to_rel`, `pedal_to_btn`, `pedal_to_numpad`, `toggle`, `pulse`, `multi`, `signal`, `chord`, `combined_axis`, `thumbstick`, `shift` / `layer`.
- **Placeholders (`todo`)**: Omit `from` (inventory placeholder) or omit `to` (inline input placeholder). Zero runtime cost; highlighted on load and in `cpit status` / `cpit todo`.
- **Companions (`companions:`)**: Optional list of command arrays (e.g. `[[cpit-hud, run, --config, ~/.config/cpit-hud/nuclear-option.yaml]]`) automatically spawned by `cpit launch` while the profile is active and terminated when the game exits (unless `--no-revert` is passed).
- **Response Curves** (on `axis_to_axis`, `axis_to_rel`, `combined_axis`, `thumbstick`): `curve: <gamma>` (exponent), `cubic: <0..1>` (S-curve), or `points: [[x, y], ...]` (symmetric or asymmetric piecewise).

## Steam Launch Options

In Steam → Game Properties → Launch Options:
```text
cpit launch -- %command%
```
For games with an intermediate launcher that exits before the game itself:
```text
cpit launch --no-revert -- %command%
```

See [launch-options.md](launch-options.md) for detailed guidance and examples on co-existing with `gamescope`, `mangohud`, `gamemoderun`, `prime-run`, environment variables, `SDL_GAMECONTROLLER_IGNORE_DEVICES`, Lutris, and Heroic.

## CLI Quick Reference

| Command | Description |
| :--- | :--- |
| `cpit daemon` | Start the single-instance CPit daemon |
| `cpit launch [--no-revert] -- %command%` | Auto-start daemon if needed, load matching Steam App ID profile, inject `SDL_GAMECONTROLLER_IGNORE_DEVICES` for grabbed devices, run game, revert to `idle` on exit |
| `cpit profile <name>` | Switch active profile manually (use `idle` to release everything) |
| `cpit profiles` | List all profiles configured on the running daemon (marking the active profile) |
| `cpit reload` | Manually hot-reload the active profile (also triggered automatically on file save) |
| `cpit release [device]` | Release `EVIOCGRAB` on all or one physical device mid-game while keeping Virtual Devices alive |
| `cpit grab [device]` | Re-acquire `EVIOCGRAB` and resume routing inputs |
| `cpit tap <target> [--ms 50]` | Pulse a virtual key/button (e.g. `key:KEY_V`, `joy_btn:1`) for companion tools |
| `cpit hold <target> <on\|off>` | Press-hold or release a virtual key/button (auto-cleared on profile switch / `release` / `stop`) |
| `cpit axis-offset <target> <offset> [--ttl-ms 250]` | Apply a temporary additive offset (`-2.0..=2.0`) to a virtual axis with a deadman TTL (`0` clears immediately) |
| `cpit status` | Show active profile, virtual devices, physical device grab states, and pending `todo` placeholders |
| `cpit watch [--json]` | Stream live state transitions (profile, active layers, named toggles, device grab state); `--json` emits one full snapshot + `last_event` JSON object per line (NDJSON) |
| `cpit todo [profile]` | List all unmapped placeholders across one or all profiles |
| `cpit check [profile]` | Validate YAML syntax, device/alias references, and dry-run compile all (or one) profile |
| `cpit stop` | Cleanly shut down the daemon |

## State Telemetry (`state.json` & `cpit watch`)

While `cpit daemon` is running, it atomically updates `$XDG_RUNTIME_DIR/cpit/state.json` (overrideable with `--state-file`) on every discrete state change (profile switch, named `toggle` flip, `layer`/`shift` activation, or device `grab`/`release`) and cleans it up on exit:

```json
{
  "profile": "mw5",
  "layers": ["sniper"],
  "toggles": { "Night Vision": true },
  "devices": { "vkb_stick": "grabbed" },
  "virtual_devices": ["CPit V-Joystick", "CPit V-Keyboard"],
  "last_event": { "event": "toggle_changed", "name": "Night Vision", "active": true }
}
```

- **Named toggles**: If a `toggle` does not specify its own `name`, it automatically inherits the `maps:` entry's `name`.
- **Waybar / Scripts**: Run `cpit watch --json` for a live NDJSON stream (one compact JSON line per transition, flushed immediately).

## Force Feedback & Haptics

Set `ff_target: true` on a physical wheel or gamepad in its device config (e.g. `devices/g920.yaml`) or in a profile's `devices:` override block (at most one `ff_target: true` per profile):

```yaml
devices:
  g920: { ff_target: true }
```

When active, `CPit V-Joystick` and `CPit V-Gamepad` advertise full Force Feedback capabilities and forward game rumble/wheel effects (`UI_FF_UPLOAD`, `UI_FF_ERASE`, `EV_FF`, `FF_GAIN`, `FF_AUTOCENTER`) on a dedicated background thread without stalling input latency. Active effects are automatically stopped and erased on profile switch, `cpit release`, disconnect, or daemon exit.
