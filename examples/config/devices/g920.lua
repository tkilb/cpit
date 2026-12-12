-- Sample device config for Logitech G920 Driving Force Racing Wheel & Pedals.
-- Copy to ~/.config/cpit/devices/g920.lua and adjust to taste.

return {
  match = { vendor = 0x046d, product = 0xc262 },
  grab = true,
  ff_target = true, -- reserved for v2 force feedback forwarding
  axes = {
    -- Hardware-inverted pedals (255 = released, 0 = fully pressed)
    ABS_Y  = { invert = true },
    ABS_Z  = { invert = true },
    ABS_RZ = { invert = true },
  },
  aliases = {
    wheel  = "ABS_X",
    gas    = "ABS_Y",
    brake  = "ABS_Z",
    clutch = "ABS_RZ",
  },
}
