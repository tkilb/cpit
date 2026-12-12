-- Sample Xbox 360 V-Gamepad template demonstrating thumbstick radial deadzone/curve and chords.

return {
  virtual_devices = {
    joystick = false,
    gamepad  = true,
    keyboard = true,
    mouse    = false,
  },
  mappings = {
    vkb_gladiator = {
      thumbstick({
        x = "ABS_X",
        y = "ABS_Y",
        out_x = gamepad_axis("ABS_X"),
        out_y = gamepad_axis("ABS_Y"),
        deadzone = 0.08,
        outer_deadzone = 0.96,
        cubic = 0.4,
      }),
      trigger = btn_to_btn(gamepad_btn("A")),
      thumb   = btn_to_btn(gamepad_btn("B")),
      chord({ inputs = { "BTN_BASE", "BTN_BASE2" }, out = key("KEY_ESC") }),
    },
  },
  unmapped = {
    todo("Menu / Start", { out = gamepad_btn("START") }),
  },
}
