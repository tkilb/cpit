//! Standard Linux `input-event-codes.h` constants and cold-path name parsers.
//!
//! Keeping these as plain `u16` constants avoids platform-specific crate coupling
//! in the pure-Rust core and guarantees exact binary compatibility with Linux
//! `evdev` and `uinput`.

// Event types
pub const EV_SYN: u16 = 0x00;
pub const EV_KEY: u16 = 0x01;
pub const EV_REL: u16 = 0x02;
pub const EV_ABS: u16 = 0x03;
pub const EV_FF: u16 = 0x15;

// Sync event codes
pub const SYN_REPORT: u16 = 0;
pub const SYN_DROPPED: u16 = 3;

// Dense dispatch array bounds (Linux kernel input-event-codes.h)
pub const KEY_MAX: usize = 0x2ff;
pub const REL_MAX: usize = 0x0f;
pub const ABS_MAX: usize = 0x3f;

pub const KEY_COUNT: usize = KEY_MAX + 1;
pub const REL_COUNT: usize = REL_MAX + 1;
pub const ABS_COUNT: usize = ABS_MAX + 1;

// Standard Keyboard keys (Linux input-event-codes.h)
pub const KEY_ESC: u16 = 1;
pub const KEY_1: u16 = 2;
pub const KEY_2: u16 = 3;
pub const KEY_3: u16 = 4;
pub const KEY_4: u16 = 5;
pub const KEY_5: u16 = 6;
pub const KEY_6: u16 = 7;
pub const KEY_7: u16 = 8;
pub const KEY_8: u16 = 9;
pub const KEY_9: u16 = 10;
pub const KEY_0: u16 = 11;
pub const KEY_MINUS: u16 = 12;
pub const KEY_EQUAL: u16 = 13;
pub const KEY_BACKSPACE: u16 = 14;
pub const KEY_TAB: u16 = 15;
pub const KEY_Q: u16 = 16;
pub const KEY_W: u16 = 17;
pub const KEY_E: u16 = 18;
pub const KEY_R: u16 = 19;
pub const KEY_T: u16 = 20;
pub const KEY_Y: u16 = 21;
pub const KEY_U: u16 = 22;
pub const KEY_I: u16 = 23;
pub const KEY_O: u16 = 24;
pub const KEY_P: u16 = 25;
pub const KEY_LEFTBRACE: u16 = 26;
pub const KEY_RIGHTBRACE: u16 = 27;
pub const KEY_ENTER: u16 = 28;
pub const KEY_LEFTCTRL: u16 = 29;
pub const KEY_A: u16 = 30;
pub const KEY_S: u16 = 31;
pub const KEY_D: u16 = 32;
pub const KEY_F: u16 = 33;
pub const KEY_G: u16 = 34;
pub const KEY_H: u16 = 35;
pub const KEY_J: u16 = 36;
pub const KEY_K: u16 = 37;
pub const KEY_L: u16 = 38;
pub const KEY_SEMICOLON: u16 = 39;
pub const KEY_APOSTROPHE: u16 = 40;
pub const KEY_GRAVE: u16 = 41;
pub const KEY_LEFTSHIFT: u16 = 42;
pub const KEY_BACKSLASH: u16 = 43;
pub const KEY_Z: u16 = 44;
pub const KEY_X: u16 = 45;
pub const KEY_C: u16 = 46;
pub const KEY_V: u16 = 47;
pub const KEY_B: u16 = 48;
pub const KEY_N: u16 = 49;
pub const KEY_M: u16 = 50;
pub const KEY_COMMA: u16 = 51;
pub const KEY_DOT: u16 = 52;
pub const KEY_SLASH: u16 = 53;
pub const KEY_RIGHTSHIFT: u16 = 54;
pub const KEY_KPASTERISK: u16 = 55;
pub const KEY_LEFTALT: u16 = 56;
pub const KEY_SPACE: u16 = 57;
pub const KEY_CAPSLOCK: u16 = 58;
pub const KEY_F1: u16 = 59;
pub const KEY_F2: u16 = 60;
pub const KEY_F3: u16 = 61;
pub const KEY_F4: u16 = 62;
pub const KEY_F5: u16 = 63;
pub const KEY_F6: u16 = 64;
pub const KEY_F7: u16 = 65;
pub const KEY_F8: u16 = 66;
pub const KEY_F9: u16 = 67;
pub const KEY_F10: u16 = 68;
pub const KEY_NUMLOCK: u16 = 69;
pub const KEY_SCROLLLOCK: u16 = 70;
pub const KEY_KP7: u16 = 71;
pub const KEY_KP8: u16 = 72;
pub const KEY_KP9: u16 = 73;
pub const KEY_KPMINUS: u16 = 74;
pub const KEY_KP4: u16 = 75;
pub const KEY_KP5: u16 = 76;
pub const KEY_KP6: u16 = 77;
pub const KEY_KPPLUS: u16 = 78;
pub const KEY_KP1: u16 = 79;
pub const KEY_KP2: u16 = 80;
pub const KEY_KP3: u16 = 81;
pub const KEY_KP0: u16 = 82;
pub const KEY_KPDOT: u16 = 83;
pub const KEY_F11: u16 = 87;
pub const KEY_F12: u16 = 88;
pub const KEY_KPENTER: u16 = 96;
pub const KEY_RIGHTCTRL: u16 = 97;
pub const KEY_KPSLASH: u16 = 98;
pub const KEY_RIGHTALT: u16 = 100;
pub const KEY_HOME: u16 = 102;
pub const KEY_UP: u16 = 103;
pub const KEY_PAGEUP: u16 = 104;
pub const KEY_LEFT: u16 = 105;
pub const KEY_RIGHT: u16 = 106;
pub const KEY_END: u16 = 107;
pub const KEY_DOWN: u16 = 108;
pub const KEY_PAGEDOWN: u16 = 109;
pub const KEY_INSERT: u16 = 110;
pub const KEY_DELETE: u16 = 111;
pub const KEY_PAUSE: u16 = 119;
pub const KEY_LEFTMETA: u16 = 125;
pub const KEY_RIGHTMETA: u16 = 126;

// Mouse buttons
pub const BTN_LEFT: u16 = 0x110;
pub const BTN_RIGHT: u16 = 0x111;
pub const BTN_MIDDLE: u16 = 0x112;
pub const BTN_SIDE: u16 = 0x113;
pub const BTN_EXTRA: u16 = 0x114;
pub const BTN_FORWARD: u16 = 0x115;
pub const BTN_BACK: u16 = 0x116;
pub const BTN_TASK: u16 = 0x117;

// Joystick buttons (16 classic: 0x120..=0x12f)
pub const BTN_TRIGGER: u16 = 0x120;
pub const BTN_THUMB: u16 = 0x121;
pub const BTN_THUMB2: u16 = 0x122;
pub const BTN_TOP: u16 = 0x123;
pub const BTN_TOP2: u16 = 0x124;
pub const BTN_PINKIE: u16 = 0x125;
pub const BTN_BASE: u16 = 0x126;
pub const BTN_BASE2: u16 = 0x127;
pub const BTN_BASE3: u16 = 0x128;
pub const BTN_BASE4: u16 = 0x129;
pub const BTN_BASE5: u16 = 0x12a;
pub const BTN_BASE6: u16 = 0x12b;
pub const BTN_DEAD: u16 = 0x12f;

// Gamepad buttons (Xbox 360 / xpad)
pub const BTN_SOUTH: u16 = 0x130;
pub const BTN_EAST: u16 = 0x131;
pub const BTN_C: u16 = 0x132;
pub const BTN_NORTH: u16 = 0x133;
pub const BTN_WEST: u16 = 0x134;
pub const BTN_Z: u16 = 0x135;
pub const BTN_TL: u16 = 0x136;
pub const BTN_TR: u16 = 0x137;
pub const BTN_TL2: u16 = 0x138;
pub const BTN_TR2: u16 = 0x139;
pub const BTN_SELECT: u16 = 0x13a;
pub const BTN_START: u16 = 0x13b;
pub const BTN_MODE: u16 = 0x13c;
pub const BTN_THUMBL: u16 = 0x13d;
pub const BTN_THUMBR: u16 = 0x13e;

// Extended joystick buttons (BTN_TRIGGER_HAPPY1..40: 0x2c0..=0x2e7)
pub const BTN_TRIGGER_HAPPY1: u16 = 0x2c0;
pub const BTN_TRIGGER_HAPPY40: u16 = 0x2e7;

// Relative axes
pub const REL_X: u16 = 0x00;
pub const REL_Y: u16 = 0x01;
pub const REL_Z: u16 = 0x02;
pub const REL_RX: u16 = 0x03;
pub const REL_RY: u16 = 0x04;
pub const REL_RZ: u16 = 0x05;
pub const REL_HWHEEL: u16 = 0x06;
pub const REL_DIAL: u16 = 0x07;
pub const REL_WHEEL: u16 = 0x08;
pub const REL_MISC: u16 = 0x09;
pub const REL_WHEEL_HI_RES: u16 = 0x0b;
pub const REL_HWHEEL_HI_RES: u16 = 0x0c;

// Absolute axes
pub const ABS_X: u16 = 0x00;
pub const ABS_Y: u16 = 0x01;
pub const ABS_Z: u16 = 0x02;
pub const ABS_RX: u16 = 0x03;
pub const ABS_RY: u16 = 0x04;
pub const ABS_RZ: u16 = 0x05;
pub const ABS_THROTTLE: u16 = 0x06;
pub const ABS_RUDDER: u16 = 0x07;
pub const ABS_WHEEL: u16 = 0x08;
pub const ABS_GAS: u16 = 0x09;
pub const ABS_BRAKE: u16 = 0x0a;
pub const ABS_HAT0X: u16 = 0x10;
pub const ABS_HAT0Y: u16 = 0x11;
pub const ABS_HAT1X: u16 = 0x12;
pub const ABS_HAT1Y: u16 = 0x13;
pub const ABS_HAT2X: u16 = 0x14;
pub const ABS_HAT2Y: u16 = 0x15;
pub const ABS_HAT3X: u16 = 0x16;
pub const ABS_HAT3Y: u16 = 0x17;

/// Maps 1-based virtual joystick button index (`1..=56`) to its Linux `EV_KEY` code.
///
/// - `1..=16` -> `BTN_TRIGGER..=BTN_DEAD` (`0x120..=0x12f`)
/// - `17..=56` -> `BTN_TRIGGER_HAPPY1..=BTN_TRIGGER_HAPPY40` (`0x2c0..=0x2e7`)
pub fn joy_btn_index_to_code(index: u32) -> Option<u16> {
    match index {
        1..=16 => Some(BTN_TRIGGER + (index as u16 - 1)),
        17..=56 => Some(BTN_TRIGGER_HAPPY1 + (index as u16 - 17)),
        _ => None,
    }
}

/// Parses a Linux `KEY_*` or `BTN_*` event name (or raw `KEY(<code_dec_or_hex>)`)
/// into its `EV_KEY` code.
pub fn parse_key_name(name: &str) -> Option<u16> {
    if let Some(code) = parse_raw_code(name, "KEY(", KEY_MAX) {
        return Some(code);
    }
    if let Some(rest) = name.strip_prefix("BTN_TRIGGER_HAPPY") {
        if let Ok(n) = rest.parse::<u16>() {
            if (1..=40).contains(&n) {
                return Some(BTN_TRIGGER_HAPPY1 + (n - 1));
            }
        }
        return None;
    }

    Some(match name {
        "KEY_ESC" => KEY_ESC,
        "KEY_1" => KEY_1,
        "KEY_2" => KEY_2,
        "KEY_3" => KEY_3,
        "KEY_4" => KEY_4,
        "KEY_5" => KEY_5,
        "KEY_6" => KEY_6,
        "KEY_7" => KEY_7,
        "KEY_8" => KEY_8,
        "KEY_9" => KEY_9,
        "KEY_0" => KEY_0,
        "KEY_MINUS" => KEY_MINUS,
        "KEY_EQUAL" => KEY_EQUAL,
        "KEY_BACKSPACE" => KEY_BACKSPACE,
        "KEY_TAB" => KEY_TAB,
        "KEY_Q" => KEY_Q,
        "KEY_W" => KEY_W,
        "KEY_E" => KEY_E,
        "KEY_R" => KEY_R,
        "KEY_T" => KEY_T,
        "KEY_Y" => KEY_Y,
        "KEY_U" => KEY_U,
        "KEY_I" => KEY_I,
        "KEY_O" => KEY_O,
        "KEY_P" => KEY_P,
        "KEY_LEFTBRACE" => KEY_LEFTBRACE,
        "KEY_RIGHTBRACE" => KEY_RIGHTBRACE,
        "KEY_ENTER" => KEY_ENTER,
        "KEY_LEFTCTRL" => KEY_LEFTCTRL,
        "KEY_A" => KEY_A,
        "KEY_S" => KEY_S,
        "KEY_D" => KEY_D,
        "KEY_F" => KEY_F,
        "KEY_G" => KEY_G,
        "KEY_H" => KEY_H,
        "KEY_J" => KEY_J,
        "KEY_K" => KEY_K,
        "KEY_L" => KEY_L,
        "KEY_SEMICOLON" => KEY_SEMICOLON,
        "KEY_APOSTROPHE" => KEY_APOSTROPHE,
        "KEY_GRAVE" => KEY_GRAVE,
        "KEY_LEFTSHIFT" => KEY_LEFTSHIFT,
        "KEY_BACKSLASH" => KEY_BACKSLASH,
        "KEY_Z" => KEY_Z,
        "KEY_X" => KEY_X,
        "KEY_C" => KEY_C,
        "KEY_V" => KEY_V,
        "KEY_B" => KEY_B,
        "KEY_N" => KEY_N,
        "KEY_M" => KEY_M,
        "KEY_COMMA" => KEY_COMMA,
        "KEY_DOT" => KEY_DOT,
        "KEY_SLASH" => KEY_SLASH,
        "KEY_RIGHTSHIFT" => KEY_RIGHTSHIFT,
        "KEY_KPASTERISK" => KEY_KPASTERISK,
        "KEY_LEFTALT" => KEY_LEFTALT,
        "KEY_SPACE" => KEY_SPACE,
        "KEY_CAPSLOCK" => KEY_CAPSLOCK,
        "KEY_F1" => KEY_F1,
        "KEY_F2" => KEY_F2,
        "KEY_F3" => KEY_F3,
        "KEY_F4" => KEY_F4,
        "KEY_F5" => KEY_F5,
        "KEY_F6" => KEY_F6,
        "KEY_F7" => KEY_F7,
        "KEY_F8" => KEY_F8,
        "KEY_F9" => KEY_F9,
        "KEY_F10" => KEY_F10,
        "KEY_NUMLOCK" => KEY_NUMLOCK,
        "KEY_SCROLLLOCK" => KEY_SCROLLLOCK,
        "KEY_KP7" => KEY_KP7,
        "KEY_KP8" => KEY_KP8,
        "KEY_KP9" => KEY_KP9,
        "KEY_KPMINUS" => KEY_KPMINUS,
        "KEY_KP4" => KEY_KP4,
        "KEY_KP5" => KEY_KP5,
        "KEY_KP6" => KEY_KP6,
        "KEY_KPPLUS" => KEY_KPPLUS,
        "KEY_KP1" => KEY_KP1,
        "KEY_KP2" => KEY_KP2,
        "KEY_KP3" => KEY_KP3,
        "KEY_KP0" => KEY_KP0,
        "KEY_KPDOT" => KEY_KPDOT,
        "KEY_F11" => KEY_F11,
        "KEY_F12" => KEY_F12,
        "KEY_KPENTER" => KEY_KPENTER,
        "KEY_RIGHTCTRL" => KEY_RIGHTCTRL,
        "KEY_KPSLASH" => KEY_KPSLASH,
        "KEY_RIGHTALT" => KEY_RIGHTALT,
        "KEY_HOME" => KEY_HOME,
        "KEY_UP" => KEY_UP,
        "KEY_PAGEUP" => KEY_PAGEUP,
        "KEY_LEFT" => KEY_LEFT,
        "KEY_RIGHT" => KEY_RIGHT,
        "KEY_END" => KEY_END,
        "KEY_DOWN" => KEY_DOWN,
        "KEY_PAGEDOWN" => KEY_PAGEDOWN,
        "KEY_INSERT" => KEY_INSERT,
        "KEY_DELETE" => KEY_DELETE,
        "KEY_PAUSE" => KEY_PAUSE,
        "KEY_LEFTMETA" => KEY_LEFTMETA,
        "KEY_RIGHTMETA" => KEY_RIGHTMETA,
        // Mouse buttons
        "BTN_LEFT" => BTN_LEFT,
        "BTN_RIGHT" => BTN_RIGHT,
        "BTN_MIDDLE" => BTN_MIDDLE,
        "BTN_SIDE" => BTN_SIDE,
        "BTN_EXTRA" => BTN_EXTRA,
        "BTN_FORWARD" => BTN_FORWARD,
        "BTN_BACK" => BTN_BACK,
        "BTN_TASK" => BTN_TASK,
        // Joystick buttons
        "BTN_TRIGGER" => BTN_TRIGGER,
        "BTN_THUMB" => BTN_THUMB,
        "BTN_THUMB2" => BTN_THUMB2,
        "BTN_TOP" => BTN_TOP,
        "BTN_TOP2" => BTN_TOP2,
        "BTN_PINKIE" => BTN_PINKIE,
        "BTN_BASE" => BTN_BASE,
        "BTN_BASE2" => BTN_BASE2,
        "BTN_BASE3" => BTN_BASE3,
        "BTN_BASE4" => BTN_BASE4,
        "BTN_BASE5" => BTN_BASE5,
        "BTN_BASE6" => BTN_BASE6,
        "BTN_DEAD" => BTN_DEAD,
        // Gamepad buttons (plus standard Xbox aliases)
        "BTN_SOUTH" | "BTN_A" => BTN_SOUTH,
        "BTN_EAST" | "BTN_B" => BTN_EAST,
        "BTN_C" => BTN_C,
        "BTN_NORTH" | "BTN_X" => BTN_NORTH,
        "BTN_WEST" | "BTN_Y" => BTN_WEST,
        "BTN_Z" => BTN_Z,
        "BTN_TL" => BTN_TL,
        "BTN_TR" => BTN_TR,
        "BTN_TL2" => BTN_TL2,
        "BTN_TR2" => BTN_TR2,
        "BTN_SELECT" => BTN_SELECT,
        "BTN_START" => BTN_START,
        "BTN_MODE" => BTN_MODE,
        "BTN_THUMBL" => BTN_THUMBL,
        "BTN_THUMBR" => BTN_THUMBR,
        _ => return None,
    })
}

/// Parses a friendly gamepad button name (`"A"`, `"LB"`, `"BTN_SOUTH"`, etc.).
pub fn parse_gamepad_btn_name(name: &str) -> Option<u16> {
    match name {
        "A" => Some(BTN_SOUTH),
        "B" => Some(BTN_EAST),
        "X" => Some(BTN_WEST),
        "Y" => Some(BTN_NORTH),
        "LB" => Some(BTN_TL),
        "RB" => Some(BTN_TR),
        "SELECT" | "BACK" => Some(BTN_SELECT),
        "START" => Some(BTN_START),
        "GUIDE" | "MODE" => Some(BTN_MODE),
        "L3" => Some(BTN_THUMBL),
        "R3" => Some(BTN_THUMBR),
        _ => parse_key_name(name),
    }
}

/// Parses a Linux `ABS_*` event name (or raw `ABS(<code_dec_or_hex>)`) into its `EV_ABS` code.
/// Used for physical device inputs and calibration (accepts any Linux `ABS_*` axis).
pub fn parse_abs_name(name: &str) -> Option<u16> {
    if let Some(code) = parse_raw_code(name, "ABS(", ABS_MAX) {
        return Some(code);
    }
    Some(match name {
        "ABS_X" => ABS_X,
        "ABS_Y" => ABS_Y,
        "ABS_Z" => ABS_Z,
        "ABS_RX" => ABS_RX,
        "ABS_RY" => ABS_RY,
        "ABS_RZ" => ABS_RZ,
        "ABS_THROTTLE" => ABS_THROTTLE,
        "ABS_RUDDER" => ABS_RUDDER,
        "ABS_WHEEL" => ABS_WHEEL,
        "ABS_GAS" => ABS_GAS,
        "ABS_BRAKE" => ABS_BRAKE,
        "ABS_HAT0X" => ABS_HAT0X,
        "ABS_HAT0Y" => ABS_HAT0Y,
        "ABS_HAT1X" => ABS_HAT1X,
        "ABS_HAT1Y" => ABS_HAT1Y,
        "ABS_HAT2X" => ABS_HAT2X,
        "ABS_HAT2Y" => ABS_HAT2Y,
        "ABS_HAT3X" => ABS_HAT3X,
        "ABS_HAT3Y" => ABS_HAT3Y,
        _ => return None,
    })
}

/// Parses a Windows DirectInput-compatible virtual joystick axis name (`CPit V-Joystick`):
/// 8 analog axes (`ABS_X`, `ABS_Y`, `ABS_Z`, `ABS_RX`, `ABS_RY`, `ABS_RZ`, `ABS_THROTTLE`,
/// `ABS_RUDDER`) plus 2 POV hats (`ABS_HAT0X`, `ABS_HAT0Y`, `ABS_HAT1X`, `ABS_HAT1Y`).
pub fn parse_vjoy_abs_name(name: &str) -> Option<u16> {
    Some(match name {
        "ABS_X" => ABS_X,
        "ABS_Y" => ABS_Y,
        "ABS_Z" => ABS_Z,
        "ABS_RX" => ABS_RX,
        "ABS_RY" => ABS_RY,
        "ABS_RZ" => ABS_RZ,
        "ABS_THROTTLE" => ABS_THROTTLE,
        "ABS_RUDDER" => ABS_RUDDER,
        "ABS_HAT0X" => ABS_HAT0X,
        "ABS_HAT0Y" => ABS_HAT0Y,
        "ABS_HAT1X" => ABS_HAT1X,
        "ABS_HAT1Y" => ABS_HAT1Y,
        _ => return None,
    })
}

/// Parses a Windows XInput-compatible virtual gamepad axis name (`CPit V-Gamepad`):
/// 6 analog axes (`ABS_X`, `ABS_Y`, `ABS_Z`, `ABS_RX`, `ABS_RY`, `ABS_RZ`) plus
/// D-pad hat (`ABS_HAT0X`, `ABS_HAT0Y`).
pub fn parse_vgamepad_abs_name(name: &str) -> Option<u16> {
    Some(match name {
        "ABS_X" => ABS_X,
        "ABS_Y" => ABS_Y,
        "ABS_Z" => ABS_Z,
        "ABS_RX" => ABS_RX,
        "ABS_RY" => ABS_RY,
        "ABS_RZ" => ABS_RZ,
        "ABS_HAT0X" => ABS_HAT0X,
        "ABS_HAT0Y" => ABS_HAT0Y,
        _ => return None,
    })
}

/// Parses a Linux `REL_*` event name (or raw `REL(<code_dec_or_hex>)`) into its `EV_REL` code.
pub fn parse_rel_name(name: &str) -> Option<u16> {
    if let Some(code) = parse_raw_code(name, "REL(", REL_MAX) {
        return Some(code);
    }
    Some(match name {
        "REL_X" => REL_X,
        "REL_Y" => REL_Y,
        "REL_Z" => REL_Z,
        "REL_RX" => REL_RX,
        "REL_RY" => REL_RY,
        "REL_RZ" => REL_RZ,
        "REL_HWHEEL" => REL_HWHEEL,
        "REL_DIAL" => REL_DIAL,
        "REL_WHEEL" => REL_WHEEL,
        "REL_MISC" => REL_MISC,
        "REL_WHEEL_HI_RES" => REL_WHEEL_HI_RES,
        "REL_HWHEEL_HI_RES" => REL_HWHEEL_HI_RES,
        _ => return None,
    })
}

/// Parses any standard Linux event name (`KEY_*`, `BTN_*`, `ABS_*`, `REL_*`)
/// into `(ev_type, ev_code)`.
pub fn parse_event_name(name: &str) -> Option<(u16, u16)> {
    if let Some(code) = parse_abs_name(name) {
        return Some((EV_ABS, code));
    }
    if let Some(code) = parse_rel_name(name) {
        return Some((EV_REL, code));
    }
    if let Some(code) = parse_key_name(name) {
        return Some((EV_KEY, code));
    }
    None
}

/// Parses raw numeric event codes like `KEY(300)`, `KEY(0x12c)`, `ABS(16)`, or `REL(0)`.
fn parse_raw_code(name: &str, prefix: &str, max: usize) -> Option<u16> {
    let inner = name.strip_prefix(prefix)?.strip_suffix(')')?.trim();
    let code = if let Some(hex) = inner
        .strip_prefix("0x")
        .or_else(|| inner.strip_prefix("0X"))
    {
        u16::from_str_radix(hex, 16).ok()?
    } else {
        inner.parse::<u16>().ok()?
    };
    if (code as usize) <= max {
        Some(code)
    } else {
        None
    }
}
