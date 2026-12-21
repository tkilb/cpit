# Translators Reference

Translators are the building blocks inside a profile's `maps:` list that transform physical inputs (`EV_KEY` buttons or `EV_ABS` axes) into virtual outputs, layer switches, or telemetry signals.

All 17 built-in translators compile into static-dispatch Rust state machines (`enum Translator`) with zero heap allocations on the hot path and automatic output clearing on profile switch, `cpit release`, disconnect, or exit.

> See [YAML Mapping Schema Reference](mapping-schema.md) for output target prefixes (`key:`, `joy_btn:`, `joy_axis:`, etc.) and [Deadzones & Response Curves](deadzones-and-curves.md) for curve tuning guidance.

---

## Button Input Translators (`EV_KEY`)

### 1. `btn_to_btn` (and Bare Target Shorthand)
Maps a physical button press/release directly to a virtual key or button.

- **Input**: 1 `EV_KEY` (`from:`)
- **Output**: 1 `EV_KEY`
- **Options**: `out` (or bare target string)

```yaml
# Shorthand (recommended)
- { from: vkb_right.BTN_TRIGGER, to: joy_btn:1 }

# Explicit form
- name: Jump
  from: cyborg.m2
  to: { btn_to_btn: { out: key:KEY_SPACE } }
```

---

### 2. `btn_to_axis`
Sets a virtual absolute axis to `pressed` while held and `released` when let go—handy for digital paddles or switches driving an analog axis (like brake/throttle or hat/trim).

- **Input**: 1 `EV_KEY` (`from:`)
- **Output**: 1 `EV_ABS`
- **Options**:
  - `out`: target `EV_ABS` axis
  - `pressed`: integer value while held (default: `32767`)
  - `released`: integer value when released/reset (default: `0`)

```yaml
- name: Full Airbrake Switch
  from: vkb_right.BTN_THUMB
  to: { btn_to_axis: { out: joy_axis:ABS_Z, pressed: 32767, released: -32767 } }
```

---

### 3. `btn_to_rel`
Emits a relative motion step (`EV_REL`) on button press, and optionally repeats while held (e.g., scroll wheel zoom or discrete mouse nudges).

- **Input**: 1 `EV_KEY` (`from:`)
- **Output**: 1 `EV_REL`
- **Options**:
  - `out`: target `EV_REL` axis (`mouse_rel:REL_X`, `REL_Y`, `REL_WHEEL`, `REL_HWHEEL`)
  - `step`: signed integer step per press/tick
  - `repeat_ms`: optional repeat interval in milliseconds while held (omit for single step on press)

```yaml
- name: Zoom In (Scroll Up)
  from: vkb_right.BTN_TOP
  to: { btn_to_rel: { out: mouse_rel:REL_WHEEL, step: 1, repeat_ms: 120 } }
```

---

### 4. `toggle`
Latching on/off switch that flips state on every button press (rising edge). Emits `StateEvent::ToggleChanged` to `state.json` and `cpit watch` when named.

- **Input**: 1 `EV_KEY` (`from:`)
- **Output**: 1 `EV_KEY`
- **Options**:
  - `out`: target `EV_KEY`
  - `name`: optional telemetry name (automatically inherits the `maps:` entry's `name` if omitted)

```yaml
- name: Night Vision
  from: cyborg.t3
  to: { toggle: { out: key:KEY_N } }
```

---

### 5. `pulse`
Emits a timed press-and-release burst on rising edge, driven by monotonic `timerfd` deadlines—useful for latching toggle switches on HOTAS bases that need to send a momentary key tap.

- **Input**: 1 `EV_KEY` (`from:`)
- **Output**: 1 `EV_KEY`
- **Options**:
  - `out`: target `EV_KEY`
  - `duration_ms`: pulse length in milliseconds (default: `50`)

```yaml
- name: Landing Gear Tap
  from: orion2.gear_switch
  to: { pulse: { out: key:KEY_G, duration_ms: 60 } }
```

---

### 6. `double_tap`
Guards a dangerous action behind a deliberate double press. A single press does nothing; the output only activates on the **second** press within `window_ms` of the first, and then follows the physical button (held while held, released on release). A late second press simply starts a new window. Ideal for "nuclear" buttons such as eject or self-destruct so a stray press can't trigger them.

- **Input**: 1 `EV_KEY` (`from:`)
- **Output**: 1 `EV_KEY`
- **Options**:
  - `out`: target `EV_KEY`
  - `window_ms`: max time between the two presses in milliseconds (default: `400`, must be `> 0`)

```yaml
- name: Guarded Eject
  from: vkb_right.BTN_PINKIE
  to: { double_tap: { out: key:KEY_E, window_ms: 400 } }
```

---

### 7. `multi`
Presses and releases up to **8** simultaneous virtual keys/buttons from a single physical button (e.g., `Ctrl+R` or `Alt+F1`).

- **Input**: 1 `EV_KEY` (`from:`)
- **Output**: 1–8 `EV_KEY` targets
- **Options**: list of targets (or `{ outs: [...] }` / `{ targets: [...] }`)

```yaml
- name: Quick Save Combo
  from: cyborg.p5
  to: { multi: [key:KEY_LEFTCTRL, key:KEY_S] }
```

---

### 8. `signal`
Edge-triggered momentary telemetry signal for companion tools, HUDs, or scripts (`cpit watch --json`). Produces zero virtual `uinput` output and zero hot-path allocations.

- **Input**: 1 `EV_KEY` (`from:`)
- **Output**: Telemetry `StateEvent::Signal` (`active: true` on press, `false` on release)
- **Options**: non-empty signal name (shorthand `to: signal:<name>` or `{ signal: <name> }`)

```yaml
- name: Trim Reset Signal
  from: vkb_right.BTN_BASE
  to: signal:trim_reset
```

---

### 9. `chord`
Activates only when **all** listed physical buttons (2–8 inputs) are held simultaneously, and releases as soon as any button is let go.

- **Input**: 2–8 `EV_KEY` inputs in `from: [...]`
- **Output**: 1 `EV_KEY`
- **Options**: `out` (or bare target string)

```yaml
- name: Eject Chord
  from: [vkb_right.BTN_PINKIE, vkb_right.BTN_THUMB]
  to: { chord: key:KEY_E }
```

---

### 10. `shift` / `layer`
Hold-to-shift modifier that activates a named profile layer (up to 15 named layers per profile). While held, any `maps:` entries with `layer: <name>` override base-layer bindings on the same inputs—allowing both button remaps and on-the-fly response curve switching. Lower-layer held keys are automatically released on layer enter to prevent stuck keys.

- **Input**: 1 `EV_KEY` (`from:`)
- **Output**: Layer activation + telemetry `StateEvent::LayerChanged`
- **Options**: layer name (`{ shift: <name> }` or `{ layer: <name> }`)

```yaml
- name: Precision Shift
  from: vkb_right.BTN_PINKIE
  to: { shift: precision }

- name: Precision Roll
  layer: precision
  from: vkb_right.ABS_X
  to: { axis_to_axis: { out: joy_axis:ABS_X, deadzone: 0.04, curve: 3.0, sensitivity: 0.65 } }
```

---

## Axis Input Translators (`EV_ABS`)

### 11. `axis_to_axis`
Maps a single physical analog axis to a virtual absolute axis with optional inversion, inner/outer deadzones, response curve, sensitivity, and output range scaling.

- **Input**: 1 `EV_ABS` (`from:`)
- **Output**: 1 `EV_ABS`
- **Options**:
  - `out`: target `EV_ABS` axis
  - `invert`: `bool` (default: `false`; composes with device-level `invert`)
  - `deadzone`: inner deadzone in `0.0..1.0` (default: `0.0`)
  - `outer_deadzone`: outer deadzone in `deadzone..=1.0` (default: `1.0`)
  - `sensitivity`: multiplier (default: `1.0`)
  - `out_min` / `out_max`: output integer bounds (default: `-32767` / `32767`)
  - `curve` / `cubic` / `points`: optional mutually exclusive response curve

```yaml
- name: Pitch
  from: vkb_right.ABS_Y
  to:
    axis_to_axis:
      out: joy_axis:ABS_Y
      deadzone: 0.04
      outer_deadzone: 0.98
      curve: 1.8
```

---

### 12. `axis_to_btn`
Fires a virtual key/button when a bipolar axis (`[-1.0, 1.0]`) crosses a threshold in a chosen direction—ideal for mapping a thumbstick to WASD, splitting a 2-way axis into two buttons, or triggering an action past half deflection.

- **Input**: 1 `EV_ABS` (`from:`)
- **Output**: 1 `EV_KEY`
- **Options**:
  - `out`: target `EV_KEY`
  - `threshold`: activation threshold (`0.0..=1.0`)
  - `invert`: `bool` (default: `false`)
  - `direction`: `"positive"` (default, `x >= threshold`), `"negative"` (`x <= -threshold`), or `"both"` (`|x| >= threshold`)

```yaml
- name: Slew X to Arrows
  from: cyborg.abs_x
  to:
    - axis_to_btn: { threshold: 0.4, direction: negative, out: key:KEY_LEFT }
    - axis_to_btn: { threshold: 0.4, direction: positive, out: key:KEY_RIGHT }
```

---

### 13. `axis_to_signal`
Threshold-triggered telemetry signal (`StateEvent::Signal`) from a bipolar axis—emits `active: true`/`false` when crossing `threshold`, with zero virtual `uinput` output.

- **Input**: 1 `EV_ABS` (`from:`)
- **Output**: Telemetry `StateEvent::Signal`
- **Options**:
  - `out`: `"signal:<name>"` or `"<name>"`
  - `threshold`: activation threshold (`0.0..=1.0`)
  - `invert`: `bool` (default: `false`)
  - `direction`: `"positive"` (default), `"negative"`, or `"both"`

```yaml
- name: Afterburner Detent Signal
  from: orion2.throttle
  to: { axis_to_signal: { out: signal:afterburner, threshold: 0.85, direction: positive } }
```

---

### 14. `axis_to_rel`
Converts a physical analog axis deflection into periodic virtual relative events (`EV_REL`) with sub-pixel residual accumulation—ideal for stick-to-mouse look or camera pan.

- **Input**: 1 `EV_ABS` (`from:`)
- **Output**: 1 `EV_REL`
- **Options**:
  - `out`: target `EV_REL` axis (`mouse_rel:REL_X`, `REL_Y`, etc.)
  - `invert`: `bool` (default: `false`)
  - `deadzone`: inner deadzone (default: `0.05`)
  - `outer_deadzone`: outer deadzone (default: `1.0`)
  - `sensitivity`: pixels per tick at full deflection (default: `10.0`)
  - `tick_ms`: emission period in milliseconds (default: `8`)
  - `curve` / `cubic` / `points`: optional response curve

```yaml
- name: Mini-Stick Mouse X
  from: vkb_right.ABS_RX
  to: { axis_to_rel: { out: mouse_rel:REL_X, deadzone: 0.08, sensitivity: 14.0, curve: 2.0, tick_ms: 8 } }
```

---

### 15. `pedal_to_btn`
Converts a unipolar pedal axis (`[0.0, 1.0]`, mapped from normalized `[-1.0, 1.0]`) into a virtual key/button when depressed past `threshold`.

- **Input**: 1 `EV_ABS` (`from:`)
- **Output**: 1 `EV_KEY`
- **Options**:
  - `out`: target `EV_KEY`
  - `threshold`: pedal press threshold in `0.0..=1.0`
  - `invert`: `bool` (default: `false`)

```yaml
- name: Brake / Jump Jets
  from: tlcm.brake
  to: { pedal_to_btn: { threshold: 0.4, out: key:KEY_SPACE } }
```

---

### 16. `combined_axis`
Merges two unipolar pedals or triggers (`neg:` and `pos:`) into a single centered bipolar axis (`pos - neg` in `[-1.0, 1.0]`)—the go-to translator for turning dual racing/sim pedals into a flight-sim rudder axis.

- **Input**: Paired `neg:` + `pos:` (`EV_ABS`)
- **Output**: 1 `EV_ABS`
- **Options**:
  - `out`: target `EV_ABS` axis
  - `invert`: invert final merged axis (default: `false`)
  - `invert_neg` / `invert_pos`: invert individual pedals before merging (default: `false`)
  - `deadzone` (`0.0`), `outer_deadzone` (`1.0`), `sensitivity` (`1.0`), `out_min` (`-32767`), `out_max` (`32767`)
  - `curve` / `cubic` / `points`: optional response curve

```yaml
- name: Rudder (Combined Pedals)
  neg: tlcm.clutch
  pos: tlcm.gas
  to:
    combined_axis:
      out: joy_axis:ABS_RZ
      deadzone: 0.03
      curve: 1.5
```

---

### 17. `thumbstick`
Maps a 2-axis stick (`x:` + `y:`) with a **true circular radial deadzone** and **radial response curve** across `sqrt(x^2 + y^2)`, avoiding the cross-shaped snapping of independent per-axis deadzones.

- **Input**: Paired `x:` + `y:` (`EV_ABS`)
- **Output**: 2 `EV_ABS` axes (`out_x`, `out_y`)
- **Options**:
  - `out_x`, `out_y`: target `EV_ABS` axes
  - `invert_x` / `invert_y`: `bool` (default: `false`)
  - `deadzone` (`0.0`), `outer_deadzone` (`1.0`), `sensitivity` (`1.0`), `out_min` (`-32767`), `out_max` (`32767`)
  - `curve` / `cubic` / `points`: optional radial response curve

```yaml
- name: Right Stick (Radial)
  x: vkb_right.ABS_RX
  y: vkb_right.ABS_RY
  to:
    thumbstick:
      out_x: joy_axis:ABS_RX
      out_y: joy_axis:ABS_RY
      deadzone: 0.08
      outer_deadzone: 0.96
      cubic: 0.5
```
