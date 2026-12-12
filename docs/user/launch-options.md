# Co-Existing with Other Launch Options (`cpit launch`)

`cpit launch` is designed to compose cleanly with Steam environment variables, wrappers (`gamescope`, `mangohud`, `gamemoderun`, `prime-run`, `obs-gamecapture`), and game-specific CLI flags.

## The 5 Rules of Launch Option Ordering

A Steam Launch Options line follows this structure:

```text
[ENV_VARS...] cpit launch [cpit-flags] -- [other-wrappers...] %command% [game-flags...]
```

1. **Put environment variables FIRST** (before `cpit launch`): Steam runs your launch options through `/bin/sh`, so `FOO=1 BAR=2 cpit launch -- %command%` exports them to both `cpit` and the game. Do **not** put `FOO=1` after `--` (`cpit` executes the next token directly without a shell, unless prefixed with `env`).
2. **Put `cpit launch` flags BEFORE `--`**: Flags like `--profile <name>` and `--no-revert` belong between `launch` and `--`.
3. **Always include `--` before wrappers or `%command%`**: This stops `cpit` from trying to parse flags belonging to `gamescope`, `mangohud`, or the game.
4. **Put `cpit launch --` OUTSIDE (before) other wrappers**: Running `cpit` as the outermost wrapper ensures your profile is active and `SDL_GAMECONTROLLER_IGNORE_DEVICES` is injected *before* `gamescope`, `mangohud`, Proton, or SDL initializes—and ensures `cpit` waits for the whole chain to exit before reverting to `idle`.
5. **Put game flags AFTER `%command%`**: Anything after `%command%` is passed straight to the game executable.

> **Tip (`PATH` in Steam):** Steam does not always inherit `PATH` additions from `~/.bashrc` / `~/.zshrc`. If you installed CPit to `~/bin/cpit` (the default `make install` target), use `$HOME/bin/cpit` instead of bare `cpit` in Steam Launch Options.

---

## Steam Launch Option Examples

### 1. Basic (Auto-Matched by `steam_app_id`)
```bash
cpit launch -- %command%
```
Or with an explicit binary path:
```bash
$HOME/bin/cpit launch -- %command%
```

### 2. With Environment Variables (Proton / Audio / DXVK / Wayland)
```bash
PULSE_SINK=stereo_upmix $HOME/bin/cpit launch -- %command%
```
```bash
PROTON_ENABLE_NVAPI=1 PROTON_HIDE_NVIDIA_GPU=0 DXVK_HUD=fps cpit launch -- %command%
```
```bash
PROTON_ENABLE_WAYLAND=1 PROTON_ENABLE_HDR=1 cpit launch -- %command%
```

### 3. With `gamemoderun`
```bash
cpit launch -- gamemoderun %command%
```

### 4. With `mangohud`
Using the `MANGOHUD=1` env var (cleanest for Vulkan/Proton games):
```bash
MANGOHUD=1 cpit launch -- %command%
```
Or using the `mangohud` wrapper binary (works for OpenGL too):
```bash
cpit launch -- mangohud %command%
```

### 5. With `gamescope` (Note the Two `--` Separators)
`gamescope` also uses `--` to separate its own flags from `%command%`. Put `cpit launch --` first, then `gamescope ... -- %command%`:
```bash
cpit launch -- gamescope -W 3440 -H 1440 -r 144 -f -- %command%
```
With HDR and VRR / adaptive sync:
```bash
ENABLE_HDR_WSI=1 DXVK_HDR=1 cpit launch -- gamescope -W 2560 -H 1440 -r 165 -f --hdr-enabled --adaptive-sync -- %command%
```

### 6. Full Stack: Env Vars + `cpit` + `gamemoderun` + `mangohud` + `gamescope` + Game Flags
```bash
PULSE_SINK=stereo_upmix PROTON_ENABLE_NVAPI=1 $HOME/bin/cpit launch -- gamemoderun mangohud gamescope -W 3440 -H 1440 -f -- %command% -skipintro -dx12
```

### 7. Hybrid GPU Offloading (NVIDIA Optimus / PRIME)
Using `prime-run`:
```bash
cpit launch -- prime-run %command%
```
Or using environment variables directly:
```bash
__NV_PRIME_RENDER_OFFLOAD=1 __GLX_VENDOR_LIBRARY_NAME=nvidia cpit launch -- %command%
```

### 8. With OBS Game Capture (`obs-gamecapture`)
```bash
cpit launch -- obs-gamecapture %command%
```

### 9. Combining with Your Own `SDL_GAMECONTROLLER_IGNORE_DEVICES`
`cpit launch` automatically appends grabbed physical devices (as `0xVVVV/0xPPPP`) to `SDL_GAMECONTROLLER_IGNORE_DEVICES` while **preserving and deduplicating** any entries you already set:
```bash
SDL_GAMECONTROLLER_IGNORE_DEVICES=0x1234/0x5678 cpit launch -- %command%
```

### 10. Forcing a Specific Profile (`--profile`)
Useful for non-Steam games added to Steam, testing an alternate layout, or games without a `steam_app_id` in the profile:
```bash
cpit launch --profile cyborg -- %command%
```
```bash
MANGOHUD=1 cpit launch --profile nuclear-option -- gamemoderun %command%
```

### 11. Games with Intermediate Launchers (`--no-revert`)
Some games spawn a third-party launcher (EA App, Ubisoft Connect, launcher updaters) that exits immediately while the actual game keeps running. Use `--no-revert` so CPit stays on the profile instead of reverting to `idle` prematurely:
```bash
cpit launch --no-revert -- %command%
```
When you finish playing, manually return to `idle`:
```bash
cpit profile idle
```

### 12. Game-Specific CLI Flags After `%command%`
```bash
cpit launch -- %command% -dx11 -novid +fps_max 144
```

### 13. Passing Env Vars *Only* to the Inner Command (`env`)
If you ever need an environment variable scoped strictly after `cpit launch` (so `cpit` itself doesn't see it), use `env`:
```bash
cpit launch -- env LD_PRELOAD="" %command%
```

---

## Non-Steam Launchers

Because non-Steam launchers do not set `SteamAppId`, pass `--profile <name>` explicitly.

### Lutris
In Lutris → Configure Game → **System options** → **Command prefix**:
```text
/home/<user>/bin/cpit launch --profile mw5 --
```
*(Lutris appends the game command automatically after the command prefix.)*

### Heroic Games Launcher
In Heroic → Game Settings → **Advanced** → **Wrapper**:
- **Wrapper**: `/home/<user>/bin/cpit`
- **Arguments**: `launch --profile mw5 --`

### Terminal / Desktop Shortcut
```bash
cpit launch --profile cyborg -- /path/to/game --fullscreen
```

---

## Common Pitfalls & Troubleshooting

| Problem | Cause | Fix |
| :--- | :--- | :--- |
| `failed to execute 'FOO=1': No such file or directory` | Env var placed after `cpit launch --` | Move `FOO=1` **before** `cpit launch`, or prefix with `env`: `cpit launch -- env FOO=1 %command%` |
| `error: unexpected argument '-W' found` | Missing `--` before `gamescope` or game flags | Add `--` right before the inner wrapper: `cpit launch -- gamescope -W ... -- %command%` |
| Game fails to start in Steam with no error | `cpit` is in `~/bin`, which isn't in Steam's `PATH` | Use `$HOME/bin/cpit launch -- %command%` |
| Profile switches back to `idle` while game is still running | Intermediate game launcher exited early | Add `--no-revert` before `--`, then run `cpit profile idle` after closing the game |
| Game sees duplicate inputs from physical HOTAS/wheel | Steam Input or SDL raw access reading physical device | Disable **Steam Input** per-game (Game Properties → Controller → *Disable Steam Input*), and ensure `vendor`/`product` are set in your device YAML so `SDL_GAMECONTROLLER_IGNORE_DEVICES` hides it |
