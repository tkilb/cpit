-- Sample MechWarrior 5: Mercenaries profile combining VKB stick + G920 pedals.
-- Steam Launch Options: `cpit launch -- %command%`

return {
  steam_app_id = 784080,
  virtual_devices = {
    joystick = true,
    gamepad  = false, -- hidden to avoid XInput conflicts
    keyboard = true,
    mouse    = false,
  },
  mappings = {
    g920 = {
      -- 10-band throttle via numpad 0..9 pulse on band transitions
      gas = pedal_to_numpad({
        hysteresis = 0.02,
        mode = "pulse",
        pulse_ms = 40,
        bands = {
          { min = 0.0, max = 0.1, out = key("KEY_KP0") },
          { min = 0.1, max = 0.2, out = key("KEY_KP1") },
          { min = 0.2, max = 0.3, out = key("KEY_KP2") },
          { min = 0.3, max = 0.4, out = key("KEY_KP3") },
          { min = 0.4, max = 0.5, out = key("KEY_KP4") },
          { min = 0.5, max = 0.6, out = key("KEY_KP5") },
          { min = 0.6, max = 0.7, out = key("KEY_KP6") },
          { min = 0.7, max = 0.8, out = key("KEY_KP7") },
          { min = 0.8, max = 0.9, out = key("KEY_KP8") },
          { min = 0.9, max = 1.0, out = key("KEY_KP9") },
        },
      }),
      brake  = pedal_to_btn({ threshold = 0.4, out = key("KEY_SPACE") }),
      clutch = todo("Reverse Throttle Toggle"),
    },
    vkb_gladiator = {
      ABS_X   = axis_to_axis({ out = joy_axis("ABS_X"), deadzone = 0.05, outer_deadzone = 0.95, curve = 1.8 }),
      ABS_Y   = axis_to_axis({ out = joy_axis("ABS_Y"), deadzone = 0.05, outer_deadzone = 0.95, curve = 1.8 }),
      trigger = btn_to_btn(joy_btn(1)),
      thumb   = toggle({ name = "fire_group_lock", out = joy_btn(2) }),
      pinkie  = shift("sniper"),
      BTN_TOP = todo("Override Shutdown", { out = key("KEY_O") }),
    },
  },
  layers = {
    -- Hold pinkie switch for high-precision aiming curve
    sniper = {
      vkb_gladiator = {
        ABS_X = axis_to_axis({ out = joy_axis("ABS_X"), deadzone = 0.05, outer_deadzone = 0.95, curve = 3.0 }),
        ABS_Y = axis_to_axis({ out = joy_axis("ABS_Y"), deadzone = 0.05, outer_deadzone = 0.95, curve = 3.0 }),
      },
    },
  },
  -- Game action inventory: run `cpit todo mw5` to review what still needs binding
  unmapped = {
    todo("Night Vision", { out = key("KEY_N"), note = "put on base switch" }),
    todo("Center Legs to Torso", { out = key("KEY_C") }),
  },
}
