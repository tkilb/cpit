# CPit Companion IPC & Hook Architecture

This document defines the stable contract for external companion tools (sim-rig LED/relay controllers, button-box backlighting, stream decks, overlays, trays, or auxiliary input drivers) integrating with `cpit`.

## Design Principles (Performance First)

CPit keeps its `epoll` input loop strictly dedicated to `evdev` → translator → `uinput` with zero heap allocations and zero locks. Companion tools integrate through two clean boundaries:

1. **Control & Feedback (`cpit.sock` + `watch` / `state.json`)** — Cold-path commands and off-thread telemetry streaming for sim-rig toys, overlays, and UI controllers.
2. **Input Sources (`uinput` → `evdev`)** — External hardware/protocol companions (e.g., `hidraw` drivers, gyro-to-axis tools, OSC/MIDI bridges) create a standard Linux `uinput` device that CPit matches and grabs like any physical `evdev` device.

### Performance Do / Don't
- **DO** subscribe via `Watch` (or `cpit watch --json`) for state and sim-rig feedback — event-driven push, 0 ns hot-path overhead.
- **DO** use `Hello` / `ListProfiles` / `SwitchProfile` / `Release` / `Grab` for discrete control actions.
- **DO** write high-frequency `uinput` input companions in a non-GC native language (Rust, Zig, C) with elevated scheduling priority.
- **DON'T** poll `Status` in a tight loop from a companion — subscribe to `Watch` instead.
- **DON'T** stream 1,000 Hz analog axes over JSON IPC — use `uinput` → `evdev`.

---

## Unix Socket Wire Protocol

- **Default socket path**: `$XDG_RUNTIME_DIR/cpit.sock` (override via `cpit --socket <path>`).
- **Framing**: 4-byte unsigned big-endian length prefix (`u32`) followed by UTF-8 JSON payload.
- **Maximum frame size**: `65536` bytes (64 KiB).
- **Current protocol version**: `IPC_PROTOCOL_VERSION = 1`.

### Handshake & Discovery

#### `hello`
Check daemon liveness, protocol version, and binary version before issuing commands:
```json
// Request
{"cmd": "hello"}

// Response
{"status": "hello", "protocol_version": 1, "version": "0.1.0"}
```

#### `list_profiles`
Discover all configured profiles and the currently active profile (note: `"idle"` is always valid for `switch_profile` even though it is not listed as a user profile file):
```json
// Request
{"cmd": "list_profiles"}

// Response
{"status": "profiles", "active_profile": "mw5", "profiles": ["gamepad_template", "mw5"]}
```

### Standard Control Requests

| Request JSON | Response JSON | Notes |
| :--- | :--- | :--- |
| `{"cmd": "ping"}` | `{"status": "ok", "message": "pong"}` | Lightweight liveness check |
| `{"cmd": "status"}` | `{"status": "status", "active_profile": "...", "virtual_devices": [...], "physical_devices": [...], "pending_todos": [...]}` | One-shot snapshot (do not poll in a loop) |
| `{"cmd": "switch_profile", "name": "mw5"}` | `{"status": "ok", "message": "..."}` | Use `"idle"` to release all grabs and destroy V-Devices |
| `{"cmd": "reload"}` | `{"status": "ok", "message": "..."}` | Fail-safe hot-reload of active profile |
| `{"cmd": "release", "device": null}` | `{"status": "ok", "message": "released"}` | Optional `"device": "<id>"` targets one device; keeps V-Devices alive |
| `{"cmd": "grab", "device": null}` | `{"status": "ok", "message": "grabbed"}` | Re-acquires `EVIOCGRAB` |
| `{"cmd": "tap", "target": "key:KEY_V", "duration_ms": 50}` | `{"status": "ok", "message": null}` | Pulses a discrete `EV_KEY` target (`key:*`, `joy_btn:*`, `gamepad_btn:*`, `mouse_btn:*`) via `timerfd` (`1..=5000` ms, default 50) |
| `{"cmd": "hold", "target": "key:KEY_X", "active": true}` | `{"status": "ok", "message": null}` | Press-holds (`true`) or releases (`false`) a discrete `EV_KEY` target; auto-cleared on profile switch, `release`, or `stop` |
| `{"cmd": "axis_offset", "target": "joy_axis:ABS_Y", "offset": 0.05, "ttl_ms": 250}` | `{"status": "ok", "message": null}` | Adds a signed normalized offset (`-1.0..=1.0`) onto a virtual `EV_ABS` axis (blended additively with live physical stick input, clamped to `[-32767, 32767]`) with a deadman TTL (`0` clears immediately, `1..=5000` ms, default 250); auto-cleared on expiry, profile switch, `release`, or `stop` |
| `{"cmd": "led_set", "target": "orion2.a-a", "value": 1, "ttl_ms": null}` | `{"status": "ok", "message": null}` | Sets a physical device `sysfs` LED brightness (clamped to `max_brightness`), overriding any YAML `leds:` binding until cleared, optional TTL (`1..=3600000` ms) expiry, or profile exit |
| `{"cmd": "led_clear", "target": "orion2.a-a"}` | `{"status": "ok", "message": null}` | Releases a companion LED override and restores its YAML `leds:` binding (or `0` if unbound) |
| `{"cmd": "led_list", "device": null}` | `{"status": "leds", "leds": [...]}` | Lists discovered `sysfs` LEDs (`device`, `led`, `target`, `max_brightness`, `current_value`, `overridden`) across all (or one named) connected configured devices |
| `{"cmd": "stop"}` | `{"status": "ok", "message": "stopping daemon"}` | Cleanly reverts to `idle` and exits daemon |

Errors always return:
```json
{"status": "error", "message": "human-readable error"}
```

---

## Live Feedback Stream (`watch`) & `state.json`

### Subscribing over `cpit.sock`
Send a single framed request:
```json
{"cmd": "watch"}
```
The daemon hands the socket off to the off-hot-path `cpit-telemetry` worker thread, which:
1. Immediately sends an initial framed `TelemetrySnapshot` with `last_event: {"event": "snapshot"}`.
2. Streams a new framed `TelemetrySnapshot` on every discrete state transition until the client disconnects or the daemon stops.

For shell/Python companions that prefer newline-delimited JSON without binary framing, spawn `cpit watch --json` and read one JSON object per line from `stdout`.

### `TelemetrySnapshot` Schema
```json
{
  "profile": "mw5",
  "layers": ["sniper"],
  "toggles": {
    "Night Vision": true
  },
  "devices": {
    "stick": "grabbed",
    "pedals": "grabbed"
  },
  "virtual_devices": ["CPit V-Keyboard", "CPit V-Joystick"],
  "last_event": {
    "event": "signal",
    "name": "weapons_fire",
    "active": true
  }
}
```

### `TelemetryEvent` Variants (`last_event`)
- `{"event": "snapshot"}` — initial sync upon connecting to `watch`.
- `{"event": "profile_changed", "name": "..."}` — active profile switched.
- `{"event": "toggle_changed", "name": "...", "active": true|false}` — named latching toggle flipped or reset.
- `{"event": "layer_changed", "name": "...", "active": true|false}` — named modifier layer entered or exited.
- `{"event": "signal", "name": "...", "active": true|false}` — edge-triggered momentary signal pressed (`true`) or released/reset (`false`).
- `{"event": "device_grab_changed", "device_id": "...", "grabbed": true|false}` — physical device released or re-grabbed.
- `{"event": "devices_synced"}` — hotplug connect/disconnect or cold-path status sync.

### Atomic State File (`state.json`)
CPit also atomically writes the latest `TelemetrySnapshot` to `$XDG_RUNTIME_DIR/cpit/state.json` (temp file + rename in RAM-backed tmpfs) and removes it on clean daemon shutdown. This is ideal for stateless readers like MangoHud or Waybar.

---

## Launching Companions Per Profile (`companions:`)

Profiles can declare an optional `companions:` list of command arrays (with `~/` expansion and `CPIT_SOCKET` automatically injected) so `cpit launch` spawns them only while that game is running and terminates them cleanly on game exit:

```yaml
companions:
  - [cpit-hud, run, --config, ~/.config/cpit-hud/nuclear-option.yaml]
```

## Momentary Sim-Rig Hooks (`signal`) in YAML

Any discrete button (`EV_KEY`) binding can emit a named edge-triggered `signal` event alongside or instead of a virtual device output:

```yaml
maps:
  # Fire joystick button 1 AND notify a sim-rig LED/haptic companion simultaneously
  - name: Primary Weapons
    from: stick.BTN_TRIGGER
    to:
      - joy_btn:1
      - signal:weapons_fire

  # Standalone companion-only button (no virtual uinput output)
  - from: stick.BTN_THUMB2
    to: signal:eject_flash

  # Explicit translator object form
  - from: stick.BTN_TOP
    to:
      signal: cockpit_horn
```

### Safety & Performance Guarantees
- **Compile-time guardrail**: `signal` only accepts discrete button (`EV_KEY`) inputs; binding it to raw `EV_ABS` or `EV_REL` axes is rejected at config validation/compile time so high-frequency analog streams cannot flood the telemetry ring.
- **Zero stuck sim-rig outputs**: Switching profiles, exiting a layer, or running `cpit release` automatically emits `{"event": "signal", "name": "...", "active": false}` for any currently active signal.
- **Zero hot-path allocations**: `Signal` pushes a fixed-size `Copy` message into CPit's lock-free 256-slot SPSC ring and wakes `cpit-telemetry` via non-blocking `eventfd`.
