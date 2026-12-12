# CPit User Guide

> **Sample Configs**: Ready-to-copy templates live in `examples/config/` (`devices/g920.lua`, `devices/vkb_gladiator.lua`, `profiles/mw5.lua`, `profiles/gamepad_template.lua`).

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

CPit uses Lua 5.4 for device and profile configuration:

```text
~/.config/cpit/
├── devices/
│   ├── g920.lua          # Device id defaults to "g920"
│   └── vkb_stick.lua     # Device id defaults to "vkb_stick"
└── profiles/
    └── mw5.lua           # Profile matched by name or steam_app_id
```

### Example Device Config (`devices/g920.lua`)
```lua
return {
  -- Optional: id = "g920" (defaults to filename stem)
  match = { vendor = 0x046d, product = 0xc262 },
  grab = true, -- default true; set false to listen passively without blocking desktop input
  axes = {
    ABS_Y  = { invert = true }, -- e.g. hardware-inverted pedal
    ABS_Z  = { invert = true },
    ABS_RZ = { invert = true },
  },
  aliases = {
    gas    = "ABS_Y",
    brake  = "ABS_Z",
    clutch = "ABS_RZ",
  },
}
```

### Example Profile Config (`profiles/mw5.lua`)
```lua
return {
  steam_app_id = 784080, -- or a list: { 784080, 123456 }
  virtual_devices = {
    joystick = true,
    gamepad  = false, -- hidden from the game to avoid XInput conflicts
    keyboard = true,
    mouse    = false,
  },
  mappings = {
    g920 = {
      gas   = pedal_to_numpad({ bands = { ... } }),
      brake = axis_to_btn({ threshold = 0.5, out = key("KEY_SPACE") }),
    },
    vkb_stick = {
      ABS_X       = axis_to_axis({ out = joy_axis("ABS_X"), deadzone = 0.05, outer_deadzone = 0.95, curve = 2.0 }),
      BTN_TRIGGER = toggle({ name = "fire_lock", out = joy_btn(1) }),
      BTN_PINKIE  = shift("sniper"),
      BTN_THUMB2  = todo("Override Shutdown", { out = key("KEY_O") }),
    },
  },
  unmapped = {
    todo("Coolant Flush", { out = key("KEY_C"), note = "put on throttle" }),
    todo("ECM Toggle"),
  },
  layers = {
    sniper = {
      vkb_stick = {
        ABS_X = axis_to_axis({ out = joy_axis("ABS_X"), deadzone = 0.05, curve = 3.0 }),
      },
    },
  },
}
```

### Action-First Declarative Style (`maps = { map(...), ... }`)
You can also organize a profile by **what each bind does** instead of by device (`actions` / `action` also work as aliases). Omitting `from` automatically registers the entry as a `todo` placeholder (in file order), and bare targets (`to = key("KEY_ENTER")`) imply `btn_to_btn`:

```lua
return {
  steam_app_id = 2168680,
  virtual_devices = { joystick = true, keyboard = true },
  maps = {
    map("Target Select",  { from = "vkb_right.p1",  to = key("KEY_ENTER") }),
    map("Fire Single",    { from = "vkb_right.t1a", to = pulse({ out = key("KEY_SPACE"), duration_ms = 50 }) }),
    map("Activate Brake", { from = { "orion2.t2_down", "orion2.t3_forward" }, to = key("KEY_B") }),
    map("Yaw Rudder",     { neg = "tlcm.left", pos = "tlcm.right", to = combined_axis({ out = joy_axis("ABS_RZ"), invert = true }) }),
    map("Toggle Radar",   {                         to = key("KEY_R"), note = "put on base" }), -- automatic TODO!
  },
}
```

### Lua DSL Quick Reference
- **Output Targets**: `key("KEY_*")`, `mouse_btn("BTN_*")`, `mouse_rel("REL_*")`, `joy_btn(1..56 | "BTN_*")`, `joy_axis("ABS_*")`, `gamepad_btn("A" | "BTN_*")`, `gamepad_axis("ABS_*")`.
- **Translators**: `btn_to_btn`, `btn_to_axis`, `btn_to_rel`, `axis_to_axis`, `axis_to_btn`, `axis_to_rel`, `pedal_to_btn`, `pedal_to_numpad`, `toggle`, `pulse`, `multi`, `chord`, `combined_axis`, `thumbstick`, `layer` / `shift`.
- **Placeholders**: `todo("action")` or `todo("action", { out = key("KEY_O"), note = "..." })` — usable inline on any device input or in a profile's top-level `unmapped = { ... }` inventory (zero runtime cost; highlighted on load and in `cpit status` / `cpit todo`).
- **Response Curves** (on `axis_to_axis`, `axis_to_rel`, `thumbstick`): `curve = <gamma>` (exponent), `cubic = <0..1>` (S-curve), or `points = { {x, y}, ... }` (symmetric or asymmetric piecewise).

## Steam Launch Options

In Steam → Game Properties → Launch Options:
```text
cpit launch -- %command%
```
For games with an intermediate launcher that exits before the game itself:
```text
cpit launch --no-revert -- %command%
```

## CLI Quick Reference

| Command | Description |
| :--- | :--- |
| `cpit daemon` | Start the single-instance CPit daemon |
| `cpit launch [--no-revert] -- %command%` | Auto-start daemon if needed, load matching Steam App ID profile, inject `SDL_GAMECONTROLLER_IGNORE_DEVICES` for grabbed devices, run game, revert to `idle` on exit |
| `cpit profile <name>` | Switch active profile manually (use `idle` to release everything) |
| `cpit reload` | Manually hot-reload the active profile (also triggered automatically on file save) |
| `cpit release [device]` | Release `EVIOCGRAB` on all or one physical device mid-game while keeping Virtual Devices alive |
| `cpit grab [device]` | Re-acquire `EVIOCGRAB` and resume routing inputs |
| `cpit status` | Show active profile, virtual devices, physical device grab states, and pending `todo` placeholders |
| `cpit todo [profile]` | List all unmapped `todo(...)` placeholders across one or all profiles |
| `cpit check [profile]` | Validate Lua syntax, device/alias references, and dry-run compile all (or one) profile |
| `cpit stop` | Cleanly shut down the daemon |
