//! Verifies the non-negotiable hot-path invariant: ZERO heap allocations during
//! `CompiledProfile::handle_event()`, `handle_tick()`, `next_deadline()`, and `reset_all()`.

#![allow(unsafe_code)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use cpit::config::ConfigSet;
use cpit::event_codes::*;
use cpit::types::{InputEvent, NoopObserver, OutBuf};

struct CountingAlloc;

static ALLOC_COUNT: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

#[test]
fn hot_path_performs_zero_heap_allocations() {
    let dev_lua = r#"
    return {
      match = { name = "ZeroAlloc Stick" },
      axes = { ABS_Z = { min = 0, max = 255, invert = true } },
    }
    "#;
    let prof_lua = r#"
    return {
      virtual_devices = { joystick = true, keyboard = true },
      mappings = {
        stick = {
          BTN_TRIGGER = btn_to_btn(key("KEY_SPACE")),
          BTN_THUMB   = toggle({ name = "fire_lock", out = joy_btn(1) }),
          BTN_TOP     = pulse({ out = key("KEY_R"), duration_ms = 25 }),
          BTN_PINKIE  = shift("sniper"),
          ABS_X       = axis_to_axis({ out = joy_axis("ABS_X"), deadzone = 0.05, curve = 2.0 }),
          ABS_Z       = pedal_to_numpad({
            mode = "hold",
            bands = {
              { min = 0.0, max = 0.5, out = key("KEY_KP0") },
              { min = 0.5, max = 1.0, out = key("KEY_KP9") },
            },
          }),
          thumbstick({
            x = "ABS_RX",
            y = "ABS_RY",
            out_x = joy_axis("ABS_RX"),
            out_y = joy_axis("ABS_RY"),
            deadzone = 0.1,
            cubic = 0.5,
          }),
        },
      },
      layers = {
        sniper = {
          stick = {
            ABS_X = axis_to_axis({ out = joy_axis("ABS_X"), curve = 3.0 }),
          },
        },
      },
    }
    "#;

    // Cold path: Lua evaluation + profile compilation (allocations allowed here).
    let cfg = ConfigSet::load_from_sources(&[("stick", dev_lua)], &[("p", prof_lua)]).unwrap();
    let mut profile = cfg.compile_profile("p").unwrap();
    let idx = profile.device_index("stick").unwrap();
    let mut out = OutBuf::new();
    let mut obs = NoopObserver;

    // Hot path: reset counter and drive every translator type + layer switch + tick + reset.
    let before = ALLOC_COUNT.load(Ordering::SeqCst);

    for i in 0..1000u64 {
        let now = i * 1_000_000;
        out.clear();
        profile.handle_event(
            idx,
            InputEvent::new(EV_KEY, BTN_TRIGGER, (i & 1) as i32),
            now,
            &mut out,
            &mut obs,
        );
        profile.handle_event(
            idx,
            InputEvent::new(EV_KEY, BTN_THUMB, (i & 1) as i32),
            now,
            &mut out,
            &mut obs,
        );
        profile.handle_event(
            idx,
            InputEvent::new(EV_KEY, BTN_TOP, (i & 1) as i32),
            now,
            &mut out,
            &mut obs,
        );
        profile.handle_event(
            idx,
            InputEvent::new(EV_KEY, BTN_PINKIE, ((i / 10) & 1) as i32),
            now,
            &mut out,
            &mut obs,
        );
        profile.handle_event(
            idx,
            InputEvent::new(EV_ABS, ABS_X, ((i as i32 * 97) % 32767) - 16000),
            now,
            &mut out,
            &mut obs,
        );
        profile.handle_event(
            idx,
            InputEvent::new(EV_ABS, ABS_Z, (i % 256) as i32),
            now,
            &mut out,
            &mut obs,
        );
        profile.handle_event(
            idx,
            InputEvent::new(EV_ABS, ABS_RX, ((i as i32 * 53) % 32767) - 16000),
            now,
            &mut out,
            &mut obs,
        );
        profile.handle_event(
            idx,
            InputEvent::new(EV_ABS, ABS_RY, ((i as i32 * 71) % 32767) - 16000),
            now,
            &mut out,
            &mut obs,
        );
        let _ = profile.next_deadline();
        profile.handle_tick(now + 30_000_000, &mut out);
    }
    out.clear();
    profile.reset_all(&mut out, &mut obs);

    let after = ALLOC_COUNT.load(Ordering::SeqCst);
    assert_eq!(
        after - before,
        0,
        "hot path MUST perform 0 heap allocations, performed {}",
        after - before
    );
}
