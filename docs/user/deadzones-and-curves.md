# Deadzones & Response Curves

One of the easiest ways to ruin the feel of a joystick, throttle, or set of pedals is **stacking deadzones and curves across three different places** (device firmware, CPit, and the game's own settings menu).

## The Golden Rule: Tune in One Place (CPit)

For the cleanest, most predictable feel across all your games:

1. **Hardware / Firmware**: Set your controller's onboard firmware or vendor configuration tool (e.g., VKBDevCfg, WinWing, Azeron software) to **linear curves** and **0% deadzone** so it sends the full, unmodified raw sensor range to Linux.
2. **In-Game Settings**: Set every game's axis settings to **linear** (no curvature) and **0% deadzone** (or the lowest value the game allows).
3. **CPit Profile**: Configure all **inner/outer deadzones, response curves, sensitivity, and axis merging** in your CPit profile YAML.

---

## Why Stacking Deadzones & Curves Causes Problems

- **Compounded deadzones**: A 5% deadzone in hardware firmware plus a 10% deadzone in-game creates a wide, mushy center where fine corrections do nothing—followed by a sudden jump once you break out of the deadzone.
- **Compounded curves**: A `2.0` curve in firmware stacked with a `2.0` curve in-game multiplies into `x^4`—making the center feel completely numb and the outer travel violently twitchy.
- **Hidden or inconsistent game math**: Some games use square (axial) deadzones on thumbsticks instead of circular (radial) deadzones, some hardcode strange curves, and many games don't expose deadzone or curve sliders at all.

---

## Why Letting CPit Manage Deadzones & Curves Makes Sense

- **Single source of truth**: Every axis setting lives in plain-text YAML under `~/.config/cpit/profiles/`—easy to read, copy between games, and back up in git.
- **Live hot-reload while in-game**: Adjust `deadzone`, `outer_deadzone`, or `curve` in your editor and save. CPit reloads in ~100 ms without disconnecting your virtual controller, so you can dial in feel while flying or driving instead of alt-tabbing through nested game menus.
- **True radial deadzones (`thumbstick`)**: When mapping a 2-axis mini-stick or thumbstick, CPit's `thumbstick` translator applies a circular radial deadzone and radial curve across `(X, Y)` together—eliminating the awkward "cross-shaped" axis snapping caused by per-axis deadzones.
- **On-the-fly curve switching (`layer` / `shift`)**: Hold a shift button to switch from a responsive combat curve (`curve: 1.5`) to a soft precision aiming or aerial-refueling curve (`curve: 3.0`, `sensitivity: 0.65`)—something almost no game supports natively.
- **Consistent math across every title**: Whether a game is Linux-native, Proton, 15 years old, or brand new, your stick and pedals feel identical.
- **Zero runtime overhead**: Exponent and piecewise curves are precompiled into compact lookup tables when the profile loads, keeping hot-path axis evaluation in the tens of nanoseconds.

---

## Practical Starting Values

| Parameter | Typical Starting Value | What It Does |
| :--- | :--- | :--- |
| `deadzone` (inner) | `0.02`–`0.05` (Hall-effect) / `0.05`–`0.10` (potentiometer) | Ignores tiny center wobble/noise and smoothly rescales the remaining travel from `0.0` to `1.0`. |
| `outer_deadzone` | `0.95`–`1.0` | Reaches full `100%` output slightly before the physical stop—useful if a pedal or stick never quite hits its maximum raw value. |
| `curve` (exponent) | `1.0` (linear) · `1.5`–`2.2` (softer center) | Applies `sign(x) * |x|^gamma`. Higher values give finer control near center while still reaching 100% at full deflection. |
| `cubic` (S-curve) | `0.3`–`0.7` | Smooth polynomial blend `a * x^3 + (1 - a) * x` (gentle center, progressive outer edge). |
| `points` (piecewise) | `[[0.0, 0.0], [0.5, 0.25], [1.0, 1.0]]` | Custom control points (symmetric `[0..1]` or asymmetric `[-1..1]`) for exact shaping. |

### Quick YAML Examples

```yaml
maps:
  # Single axis with inner/outer deadzone and exponent curve
  - name: Pitch
    from: vkb_gladiator.ABS_Y
    to:
      axis_to_axis:
        out: joy_axis:ABS_Y
        deadzone: 0.04
        outer_deadzone: 0.98
        curve: 1.8

  # Merged dual pedals -> centered rudder with deadzone + curve
  - name: Rudder
    neg: tlcm.clutch
    pos: tlcm.gas
    to:
      combined_axis:
        out: joy_axis:ABS_RZ
        deadzone: 0.03
        curve: 1.5

  # 2-axis thumbstick with true radial deadzone + cubic curve
  - name: Camera / TDC Slew
    x: vkb_gladiator.ABS_RX
    y: vkb_gladiator.ABS_RY
    to:
      thumbstick:
        out_x: joy_axis:ABS_RX
        out_y: joy_axis:ABS_RY
        deadzone: 0.08
        outer_deadzone: 0.96
        cubic: 0.5
```
