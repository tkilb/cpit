-- Sample device config for a VKB Gladiator EVO flight stick.
-- Copy to ~/.config/cpit/devices/vkb_gladiator.lua and verify vendor/product via `evtest`.

return {
  match = { vendor = 0x231d, product = 0x0200 },
  grab = true,
  aliases = {
    trigger = "BTN_TRIGGER",
    thumb   = "BTN_THUMB",
    pinkie  = "BTN_PINKIE",
  },
}
