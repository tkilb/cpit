# YAML Mapping Schema Reference

CPit uses strict, declarative YAML (`.yaml` or `.yml`) files under `~/.config/cpit/`. Unknown keys are rejected at load time so typos fail fast in `cpit check` (and hot-reload safely preserves your last working profile).

```text
~/.config/cpit/
├── devices/<device_id>.yaml   # Hardware match rules, axis calibration, and friendly aliases
└── profiles/<profile>.yaml    # Per-game virtual devices, companions, and input -> output maps
```

---

## 1. Device File Schema (`devices/*.yaml`)

```yaml
# Optional explicit ID (defaults to filename stem, e.g. `tlcm.yaml` -> `tlcm`)
id: tlcm

# Match criteria (all specified fields must match; at least one is required)
match:
  vendor: 0x044f # Optional u16 (hex or decimal)
  product: 0xb371 # Optional u16 (hex or decimal)
  name: "Thrustmaster Sim Pedals" # Optional exact Linux evdev name
  phys: "usb-0000:00:14.0-1/input0" # Optional exact physical USB port path

# Optional defaults (can be overridden per profile)
grab: true # Default: true (ALWAYS set false for primary desktop keyboard/mouse!)
ff_target: false # Default: false (true for Force Feedback wheel/stick/gamepad)

# Optional per-axis calibration overrides (kernel EVIOCGABS min/max used if omitted)
axes:
  ABS_X: { min: 0, max: 65535, invert: false }
  ABS_Z: { invert: true }

# Optional friendly nicknames for event codes
aliases:
  clutch: ABS_Y
  brake: ABS_Z
  gas: ABS_X
  thumb_1: KEY(713) # Raw numeric syntax for unnamed high-numbered buttons
```

---

## 2. Profile File Schema (`profiles/*.yaml`)

```yaml
# Optional Steam App ID (single integer or list; must be unique across all profiles)
steam_app_id: [223750, 236390]

# Virtual devices to project (send) while this profile is active (all default to false)
virtual_devices:
  keyboard: true
  mouse: false
  joystick: true
  gamepad: false

# Optional per-profile device overrides
devices:
  vkb_right: { grab: true }
  gamepad: { ff_target: true }

# Optional companion processes spawned by `cpit launch` (receive CPIT_SOCKET env var;
# terminated with SIGTERM on game exit unless `--no-revert` is passed)
companions:
  - ["cpit-hud", "run", "--config", "~/.config/cpit-hud/sim.yaml"]

# Optional off-hot-path sysfs LED bindings for matched physical devices
leds:
  - target: orion2.a-a
    toggle: "Master Mode A/A"
  - target: orion2.a-g
    layer: ag
  - target: orion2.backlight
    value: 180

# Unified list of input -> output mappings (block or inline flow style)
maps:
  - name: Primary Fire
    from: vkb_right.BTN_TRIGGER
    to: joy_btn:1
```

> **Reserved profile name**: `idle` is reserved for CPit's built-in idle state (all virtual devices destroyed, all physical grabs released).

---

## 3. Mapping Entry Fields (`maps:` items)

Every item in `maps:` supports these fields (in any key order):

| Field        | Required                               | Description                                                                                                                                                                        |
| :----------- | :------------------------------------- | :--------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `name`       | No                                     | Optional human-readable label. Also inherited automatically by `toggle` if `toggle.name` is omitted, and displayed in `cpit todo` / `cpit status` for placeholders.                |
| `note`       | No                                     | Optional reminder text shown for incomplete (`todo`) placeholders.                                                                                                                 |
| `layer`      | No                                     | Optional layer name (up to 15 named layers per profile). Mapping only fires while that layer is active via a `shift` / `layer` translator.                                         |
| `from`       | One of `from`, `neg`+`pos`, or `x`+`y` | Single `<device>.<event_or_alias>` string or list `["dev1.btn", "dev2.btn"]`. A list fans out into separate bindings for single-input translators, or feeds all slots for `chord`. |
| `neg`, `pos` | Paired                                 | Two `<device>.<event_or_alias>` axis inputs for `combined_axis` (merged as `pos - neg`).                                                                                           |
| `x`, `y`     | Paired                                 | Two `<device>.<event_or_alias>` axis inputs for `thumbstick` (radial deadzone + curve).                                                                                            |
| `to`         | No                                     | Single target string, tagged translator object, or list of targets/translators.                                                                                                    |

### Automatic `todo` Placeholders (Zero Hot-Path Cost)

- **Omit `from`/`neg`/`x`** (keep `name`/`to`/`note`) → registers an **inventory placeholder** ("action I want to bind later").
- **Omit `to`** (keep `from` + optional `name`/`note`) → registers an **inline placeholder** ("button on my stick I haven't assigned yet").

Both compile to zero hot-path overhead and are surfaced in `cpit status` and `cpit todo`.

---

## 4. Output Target Strings

Every output target uses a `<kind>:<value>` prefix so CPit knows which virtual device and event type to emit:

| Prefix                | Virtual Device     | Event Type | Valid Values                                                                                                                                                                                                       |
| :-------------------- | :----------------- | :--------- | :----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `key:<name>`          | `CPit V-Keyboard`  | `EV_KEY`   | Standard Linux `KEY_*` names (`KEY_SPACE`, `KEY_LEFTSHIFT`, `KEY_F1`, `KEY_KP0`, etc.)                                                                                                                             |
| `mouse_btn:<name>`    | `CPit V-Mouse`     | `EV_KEY`   | `BTN_LEFT`, `BTN_RIGHT`, `BTN_MIDDLE`, `BTN_SIDE`, `BTN_EXTRA`, `BTN_FORWARD`, `BTN_BACK`, `BTN_TASK`                                                                                                              |
| `mouse_rel:<name>`    | `CPit V-Mouse`     | `EV_REL`   | `REL_X`, `REL_Y`, `REL_WHEEL`, `REL_HWHEEL`                                                                                                                                                                        |
| `joy_btn:<n\|name>`   | `CPit V-Joystick`  | `EV_KEY`   | `1`..`56` (1-indexed) or `BTN_TRIGGER`..`BTN_DEAD` / `BTN_TRIGGER_HAPPY1`..`40`                                                                                                                                    |
| `joy_axis:<name>`     | `CPit V-Joystick`  | `EV_ABS`   | `ABS_X`, `ABS_Y`, `ABS_Z`, `ABS_RX`, `ABS_RY`, `ABS_RZ`, `ABS_THROTTLE`, `ABS_RUDDER`, `ABS_HAT0X`, `ABS_HAT0Y`, `ABS_HAT1X`, `ABS_HAT1Y`                                                                          |
| `gamepad_btn:<name>`  | `CPit V-Gamepad`   | `EV_KEY`   | `A`/`BTN_SOUTH`, `B`/`BTN_EAST`, `X`/`BTN_NORTH`, `Y`/`BTN_WEST`, `LB`/`BTN_TL`, `RB`/`BTN_TR`, `BACK`/`SELECT`/`BTN_SELECT`, `START`/`BTN_START`, `GUIDE`/`MODE`/`BTN_MODE`, `L3`/`BTN_THUMBL`, `R3`/`BTN_THUMBR` |
| `gamepad_axis:<name>` | `CPit V-Gamepad`   | `EV_ABS`   | `ABS_X`, `ABS_Y`, `ABS_RX`, `ABS_RY` (`-32768..32767`), `ABS_Z`, `ABS_RZ` (`0..255`), `ABS_HAT0X`, `ABS_HAT0Y` (`-1..1`)                                                                                           |
| `signal:<name>`       | _(telemetry only)_ | —          | Any non-empty signal name (emits discrete `StateEvent::Signal` to `cpit watch` / `state.json`; no virtual device needed)                                                                                           |

---

## 5. Translator Reference

> For detailed explanations, option tables, and copy-paste YAML examples of every built-in translator, see [Translators Reference](translators.md).

### Button Input Translators (`EV_KEY`)

| Translator                   | Output Type        | Syntax & Options                                                                                                                |
| :--------------------------- | :----------------- | :------------------------------------------------------------------------------------------------------------------------------ |
| **Shorthand (`btn_to_btn`)** | `EV_KEY`           | `to: key:KEY_SPACE` or `to: joy_btn:1`                                                                                          |
| **`btn_to_btn`**             | `EV_KEY`           | `to: { btn_to_btn: key:KEY_SPACE }` or `to: { btn_to_btn: { out: key:KEY_SPACE } }`                                             |
| **`btn_to_axis`**            | `EV_ABS`           | `to: { btn_to_axis: { out: joy_axis:ABS_Z, pressed: 32767, released: 0 } }` (`pressed` default `32767`, `released` default `0`) |
| **`btn_to_rel`**             | `EV_REL`           | `to: { btn_to_rel: { out: mouse_rel:REL_WHEEL, step: 1, repeat_ms: 100 } }` (`repeat_ms` optional; repeats while held)          |
| **`toggle`**                 | `EV_KEY`           | `to: { toggle: { out: key:KEY_N, name: "Night Vision" } }` (flips on rising edge; `name` optional, inherits entry `name`)       |
| **`pulse`**                  | `EV_KEY`           | `to: { pulse: { out: key:KEY_R, duration_ms: 50 } }` (`duration_ms` default `50`)                                               |
| **`double_tap`**             | `EV_KEY`           | `to: { double_tap: { out: key:KEY_E, window_ms: 400 } }` (fires on 2nd press within `window_ms`, default `400`; follows the button) |
| **`multi`**                  | `EV_KEY` (up to 8) | `to: { multi: [key:KEY_LEFTCTRL, key:KEY_R] }` (also accepts `{ outs: [...] }` or `{ targets: [...] }`)                         |
| **`signal`**                 | Telemetry          | `to: signal:weapons_fire` or `to: { signal: weapons_fire }` (edge-triggered `true`/`false`)                                     |
| **`chord`**                  | `EV_KEY`           | Requires 2–8 `EV_KEY` inputs in `from: [...]`; `to: { chord: key:KEY_F12 }`                                                     |
| **`shift` / `layer`**        | Layer state        | `to: { shift: precision }` or `to: { layer: precision }` (activates named layer while held)                                     |

### Axis Input Translators (`EV_ABS`)

| Translator           | Output Type   | Syntax & Options                                                                                                                                                                                                                     |
| :------------------- | :------------ | :----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **`axis_to_axis`**   | `EV_ABS`      | `out`, `invert` (`false`), `deadzone` (`0.0`), `outer_deadzone` (`1.0`), `sensitivity` (`1.0`), `out_min` (`-32767`), `out_max` (`32767`), plus optional curve (`curve`, `cubic`, or `points`)                                       |
| **`axis_to_btn`**    | `EV_KEY`      | `out`, `threshold` (bipolar `0.0..=1.0`), `invert` (`false`), `direction`: `"positive"` (default), `"negative"`, or `"both"`                                                                                                         |
| **`axis_to_signal`** | Telemetry     | `out` (`"signal:<name>"` or `"<name>"`), `threshold`, `invert` (`false`), `direction`: `"positive"`, `"negative"`, or `"both"`                                                                                                       |
| **`axis_to_rel`**    | `EV_REL`      | `out`, `invert` (`false`), `deadzone` (`0.05`), `outer_deadzone` (`1.0`), `sensitivity` (`10.0`), `tick_ms` (`8`), plus optional curve                                                                                               |
| **`pedal_to_btn`**   | `EV_KEY`      | `out`, `threshold` (unipolar `0.0..=1.0`), `invert` (`false`)                                                                                                                                                                        |
| **`combined_axis`**  | `EV_ABS`      | Uses `neg:` + `pos:`; `out`, `invert` (`false`), `invert_neg` (`false`), `invert_pos` (`false`), `deadzone` (`0.0`), `outer_deadzone` (`1.0`), `sensitivity` (`1.0`), `out_min` (`-32767`), `out_max` (`32767`), plus optional curve |
| **`thumbstick`**     | `EV_ABS` (×2) | Uses `x:` + `y:`; `out_x`, `out_y`, `invert_x` (`false`), `invert_y` (`false`), `deadzone` (`0.0`), `outer_deadzone` (`1.0`), `sensitivity` (`1.0`), `out_min` (`-32767`), `out_max` (`32767`), plus optional curve                  |

### Response Curve Fields (Mutually Exclusive)

Any curve-capable translator (`axis_to_axis`, `axis_to_rel`, `combined_axis`, `thumbstick`) accepts **at most one** of:

- `curve: <gamma>` — exponent curve (`gamma > 0.0`, e.g. `1.8` softens center).
- `cubic: <a>` — S-curve (`0.0 <= a <= 1.0`, `a * x^3 + (1 - a) * x`).
- `points: [[x0, y0], [x1, y1], ...]` — piecewise-linear control points (strictly increasing `x`; `[0..1]` for symmetric, `[-1..1]` for asymmetric).

See [Deadzones & Response Curves](deadzones-and-curves.md) for practical tuning guidance.

---

## 6. Device LED Bindings (`leds:`)

Profiles can declaratively drive Linux `sysfs` LEDs on any matched physical `evdev` device (completely off the hot path via `cpit-led`). Targets use `<device_id>.<led_name>`, where `<led_name>` is the `sysfs` suffix after `::` (discoverable via `cpit led list`).

| Field    | Required          | Description                                                                                             |
| :------- | :---------------- | :------------------------------------------------------------------------------------------------------ |
| `target` | Yes               | `<device_id>.<led_name>` (e.g. `orion2.a-a`, `orion2.backlight`). Must be unique per profile.           |
| `value`  | One of 4 sources  | Static brightness integer (`0..=max_brightness`, clamped) while the profile is active.                  |
| `layer`  | One of 4 sources  | Active when the named modifier layer is active.                                                         |
| `toggle` | One of 4 sources  | Active when the named latching toggle is active.                                                        |
| `signal` | One of 4 sources  | Active while the named edge-triggered signal is active.                                                 |
| `on`     | No (non-static)   | Brightness when active (defaults to the LED's `max_brightness`). Cannot be combined with `value`.       |
| `off`    | No (non-static)   | Brightness when inactive (defaults to `0`). Cannot be combined with `value`.                            |

- **Cleanup**: Every LED modified by a profile (or companion IPC) resets to `0` on profile switch, `idle`, or `stop`; untouched LEDs are left alone.
- **Permissions**: Linux `/sys/class/leds/.../brightness` nodes default to `root:root 0644`. Add a `udev` rule granting `uaccess` or `input`-group write access so `cpit` can write to them unprivileged; if permissions are missing, CPit logs a one-time warning and continues running normally.

---

## 7. Compile-Time Validation Rules (`cpit check`)

When you run `cpit check` (or save a file during live hot-reload), CPit validates:

1. **Strict schema**: Unknown YAML fields are rejected immediately.
2. **Event-type safety**: Button translators require `EV_KEY` inputs; axis translators require `EV_ABS` inputs; output targets must match the translator's output `EV_KEY` / `EV_ABS` / `EV_REL` type.
3. **Virtual device visibility**: Every output target's virtual device must be enabled (`true`) in `virtual_devices:`.
4. **Numeric sanity**: Deadzones must satisfy `0.0 <= deadzone < outer_deadzone <= 1.0`; curves, sensitivities, and thresholds must be finite.
5. **Uniqueness**: Device IDs and `steam_app_id`s must be unique; at most one `ff_target: true` device is allowed per profile.
