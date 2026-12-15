//! PengVIn native input bridge for Villain Wear (replaces Win32 IAT/WndProc/RawInput/XInput hooks).

#![allow(dead_code)]

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::OnceLock;

pub use cac_input_pure::InputSink;
use cac_input_pure::{pad_chord, xinput::PadState as XPad};
use cac_render::{Focus, Owner};

pub static WHEEL_STICKS: AtomicBool = AtomicBool::new(false);
static PLAYSTATION: AtomicBool = AtomicBool::new(false);
static CANCEL_UNTIL: AtomicU64 = AtomicU64::new(0);
static PENDING_OPEN_UNTIL: AtomicU64 = AtomicU64::new(0);
static FOCUS: OnceLock<&'static Focus> = OnceLock::new();
static SINK: OnceLock<&'static InputSink> = OnceLock::new();
/// The title's frame size (`set_title_frame`).
pub(crate) static TITLE_FRAME: OnceLock<fn() -> (u32, u32)> = OnceLock::new();

pub fn studio_open() -> bool {
    FOCUS.get().is_some_and(|f| f.owner(now_ms()) == Owner::Studio)
}

pub fn now_ms() -> u64 {
    crate::mem::tick_ms()
}

pub fn inject_cancel(ms: u64) {
    let until = now_ms().saturating_add(ms);
    CANCEL_UNTIL.store(until, Relaxed);
}

pub fn real_key_down(vk: u16) -> bool {
    if vk == 0 || vk > 255 {
        return false;
    }
    pengvin_win32::window::keys_down().contains(&(vk as u8))
}

pub fn pad_is_playstation() -> bool {
    PLAYSTATION.load(Relaxed)
}

const VK_TOGGLE: u8 = 0x74; // F5 (F3 stays PengVIn perf HUD)

pub fn poll_toggle() {
    let Some(sink) = SINK.get() else { return };
    let now = now_ms();
    if !sink.poll_due(now) {
        return;
    }
    let keys = pengvin_win32::window::keys_down();
    sink.observe_open_key(keys.contains(&VK_TOGGLE), now);
}

pub fn poll_sdl_pad() {}

pub fn on_open() {
    PENDING_OPEN_UNTIL.store(0, Relaxed);
    crate::body_shape::reload_on_open();
    crate::face_sculpt::reload_on_open();
    crate::fitness::reload_on_open();
    pengvin_hle::set_mod_captures_mouse(true);
    pengvin_win32::window::set_pointer_locked(false);
    // the desktop cursor is the menu's pointer (overlay.rs draws none of its own): shown, not hidden (owner 12-12
    // run 39814: "Cursor isn't appearing on menu")
    pengvin_win32::window::hide_cursor(false);
}

pub fn on_close() {
    pengvin_hle::set_mod_captures_mouse(false);
    pengvin_win32::window::hide_cursor(false);
}

pub fn guard_window(_hwnd: usize) -> Option<String> {
    None
}

fn gameinput_to_xinput(b: u32) -> u16 {
    let mut x = 0u16;
    if b & 0x0001 != 0 { x |= 0x0010; } // Menu -> Start
    if b & 0x0002 != 0 { x |= 0x0020; } // View -> Back
    if b & 0x0004 != 0 { x |= 0x1000; } // A
    if b & 0x0008 != 0 { x |= 0x2000; } // B
    if b & 0x0010 != 0 { x |= 0x4000; } // X
    if b & 0x0020 != 0 { x |= 0x8000; } // Y
    if b & 0x0040 != 0 { x |= 0x0001; } // DPadUp
    if b & 0x0080 != 0 { x |= 0x0002; } // DPadDown
    if b & 0x0100 != 0 { x |= 0x0004; } // DPadLeft
    if b & 0x0200 != 0 { x |= 0x0008; } // DPadRight
    if b & 0x0400 != 0 { x |= 0x0100; } // LB
    if b & 0x0800 != 0 { x |= 0x0200; } // RB
    if b & 0x1000 != 0 { x |= 0x0040; } // LS
    if b & 0x2000 != 0 { x |= 0x0080; } // RS
    x
}

fn on_pad(
    buttons: u32,
    lt: f32,
    rt: f32,
    lx: f32,
    ly: f32,
    rx: f32,
    ry: f32,
    is_sony: bool,
) -> bool {
    PLAYSTATION.store(is_sony, Relaxed);
    let Some(focus) = FOCUS.get() else { return false };
    let Some(sink) = SINK.get() else { return false };
    let now = now_ms();
    let xb = gameinput_to_xinput(buttons);
    if sink.chord_edge(pad_chord(xb)) {
        if focus.owner(now) != Owner::Studio {
            PENDING_OPEN_UNTIL.store(now.saturating_add(500), Relaxed);
        }
        sink.request_toggle(now);
    }
    let state = XPad {
        buttons: xb,
        lt: (lt.clamp(0.0, 1.0) * 255.0).round() as u8,
        rt: (rt.clamp(0.0, 1.0) * 255.0).round() as u8,
        lx: (lx.clamp(-1.0, 1.0) * 32767.0).round() as i16,
        ly: (ly.clamp(-1.0, 1.0) * 32767.0).round() as i16,
        rx: (rx.clamp(-1.0, 1.0) * 32767.0).round() as i16,
        ry: (ry.clamp(-1.0, 1.0) * 32767.0).round() as i16,
    };
    sink.set_pad(state);
    let studio_owns = focus.owner(now) == Owner::Studio;
    if !studio_owns && now < PENDING_OPEN_UNTIL.load(Relaxed) {
        return true;
    }
    if !studio_owns && WHEEL_STICKS.load(Relaxed) {
        return false;
    }
    studio_owns
}

fn on_keys(down: &[u8]) -> bool {
    let Some(focus) = FOCUS.get() else { return false };
    let Some(sink) = SINK.get() else { return false };
    let now = now_ms();
    sink.observe_open_key(down.contains(&VK_TOGGLE), now);
    if focus.owner(now) == Owner::Studio {
        sink.scan_keys(now, |vk| down.contains(&vk));
        return true;
    }
    false
}

pub fn install(focus: &'static Focus, sink: &'static InputSink) -> Result<String, String> {
    let _ = FOCUS.set(focus);
    sink.set_open_key(VK_TOGGLE as u32);
    let _ = SINK.set(sink);
    pengvin_hle::set_mod_pad_hook(on_pad);
    pengvin_hle::set_mod_key_hook(on_keys);
    Ok("pengvin native input hooks installed (F5 / RB+DpadLeft)".to_owned())
}

pub fn rechain() -> Vec<String> {
    Vec::new()
}

pub fn stats_line() -> String {
    "pengvin-native-input".to_owned()
}

pub fn drain_into_pointer(sink: &InputSink, p: &mut cac_render::cursor::Pointer) {
    use std::sync::atomic::{AtomicU8, Ordering::Relaxed};
    static PREV_BTN: AtomicU8 = AtomicU8::new(0);

    let d = sink.drain();
    if let Some(ptr) = pengvin_win32::window::pointer() {
        if ptr.same_screen && ptr.width > 0 && ptr.height > 0 {
            // The title's frame (the menu is drawn over it) is shown fitted into the window with its own aspect (bars beside or
            // above it when they differ: a 2560x1440 frame in a 2560x1366 window has 66 px bars left and right).
            // Owner 12-12: "The physical spot to grab the bar is appearing outside of the actual area of the scroll
            // bar": the pointer was mapped over the whole window, 66 px off at the right edge.
            let (ww, wh) = (ptr.width as f32, ptr.height as f32);
            let (cw, ch) = TITLE_FRAME.get().map_or(p.size(), |f| {
                let (w, h) = f();
                (w as f32, h as f32)
            });
            let (ox, oy, sw, sh) = if cw > 0.0 && ch > 0.0 {
                let s = (ww / cw).min(wh / ch);
                ((ww - cw * s) / 2.0, (wh - ch * s) / 2.0, cw * s, ch * s)
            } else {
                (0.0, 0.0, ww, wh)
            };
            let fx = ((ptr.x as f32 - ox) / sw).clamp(0.0, 1.0);
            let fy = ((ptr.y as f32 - oy) / sh).clamp(0.0, 1.0);
            p.place(fx, fy);
        }
        let cur = (ptr.buttons[0] as u8)
            | ((ptr.buttons[1] as u8) << 1)
            | ((ptr.buttons[2] as u8) << 2);
        let prev = PREV_BTN.swap(cur, Relaxed);
        let diff = cur ^ prev;
        if diff & 1 != 0 {
            p.button(cac_render::cursor::Button::Left, cur & 1 != 0);
        }
        if diff & 2 != 0 {
            p.button(cac_render::cursor::Button::Right, cur & 2 != 0);
        }
        if diff & 4 != 0 {
            p.button(cac_render::cursor::Button::Middle, cur & 4 != 0);
        }
    } else if d.dx != 0 || d.dy != 0 {
        p.motion(d.dx, d.dy);
    }
    let wheel = pengvin_win32::window::take_wheel();
    if wheel != 0 {
        // The window's wheel is whole notches, up positive; the menu takes notches, down positive.
        p.wheel(-(wheel as f32));
    } else if d.wheel != 0 {
        p.wheel(d.wheel as f32 / 120.0);
    }
    while let Some(c) = sink.pop_char() {
        p.typed(c);
    }
}
