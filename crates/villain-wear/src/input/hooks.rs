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
static POST_CLOSE_PAD_UNTIL: AtomicU64 = AtomicU64::new(0);
static POST_CLOSE_KEY_UNTIL: AtomicU64 = AtomicU64::new(0);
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

static MOUSE_CAPTURED: AtomicBool = AtomicBool::new(false);

pub fn on_open() {
    PENDING_OPEN_UNTIL.store(0, Relaxed);
    POST_CLOSE_PAD_UNTIL.store(0, Relaxed);
    POST_CLOSE_KEY_UNTIL.store(0, Relaxed);
    crate::body_shape::reload_on_open();
    crate::face_sculpt::reload_on_open();
    crate::fitness::reload_on_open();
    if !MOUSE_CAPTURED.swap(true, Relaxed) {
        pengvin_hle::set_mod_captures_mouse(true);
    }
    pengvin_win32::window::set_pointer_locked(false);
    // the desktop cursor is the menu's pointer (overlay.rs draws none of its own): shown, not hidden (owner 12-12
    // run 39814: "Cursor isn't appearing on menu")
    pengvin_win32::window::hide_cursor(false);
}

pub fn on_close() {
    let until = now_ms().saturating_add(400);
    POST_CLOSE_PAD_UNTIL.store(until, Relaxed);
    POST_CLOSE_KEY_UNTIL.store(until, Relaxed);
    if MOUSE_CAPTURED.swap(false, Relaxed) {
        pengvin_hle::set_mod_captures_mouse(false);
    }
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
    if !studio_owns {
        if crate::anim_wheel::opener_pad_down(xb) {
            PENDING_OPEN_UNTIL.store(now.saturating_add(500), Relaxed);
            return true;
        }
        if now < PENDING_OPEN_UNTIL.load(Relaxed) {
            return true;
        }
        if now < POST_CLOSE_PAD_UNTIL.load(Relaxed) {
            if xb == 0 {
                POST_CLOSE_PAD_UNTIL.store(0, Relaxed);
            } else {
                return true;
            }
        }
        return false;
    }
    true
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
    if crate::anim_wheel::opener_key_down(down) {
        PENDING_OPEN_UNTIL.store(now.saturating_add(500), Relaxed);
        return true;
    }
    if now < PENDING_OPEN_UNTIL.load(Relaxed) {
        return true;
    }
    if now < POST_CLOSE_KEY_UNTIL.load(Relaxed) {
        if down.is_empty() {
            POST_CLOSE_KEY_UNTIL.store(0, Relaxed);
        } else {
            return true;
        }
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

/// Mouse delta, click edges and wheel notches for the animation wheel on one UI tick.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WheelMouseInput {
    pub dx: i32,
    pub dy: i32,
    pub left_down: bool,
    pub right_down: bool,
    pub wheel: i32,
}

/// Tracks window pointer position and button state while the animation wheel is open,
/// producing relative deltas and press edges (since the native port reads `window::pointer()`
/// rather than Win32 raw input).
#[derive(Default)]
pub struct WheelMouse {
    prev_pos: Option<(i32, i32)>,
    prev_btn: u8,
}

impl WheelMouse {
    pub fn reset(&mut self, sink: &InputSink) {
        let _ = sink.drain();
        let _ = pengvin_win32::window::take_wheel();
        if let Some(ptr) = pengvin_win32::window::pointer() {
            self.prev_pos = ptr.same_screen.then_some((ptr.x, ptr.y));
            self.prev_btn = (ptr.buttons[0] as u8) | ((ptr.buttons[1] as u8) << 1);
        } else {
            self.prev_pos = None;
            self.prev_btn = 0;
        }
    }

    pub fn drain(&mut self, sink: &InputSink) -> WheelMouseInput {
        let raw = sink.drain();
        let ptr = pengvin_win32::window::pointer()
            .filter(|p| p.same_screen)
            .map(|p| (p.x, p.y, p.buttons[0], p.buttons[1]));
        let wheel = pengvin_win32::window::take_wheel();
        self.sample_pointer(ptr, wheel, &raw)
    }

    fn sample_pointer(
        &mut self,
        ptr: Option<(i32, i32, bool, bool)>,
        wheel: i32,
        raw: &cac_input_pure::Drain,
    ) -> WheelMouseInput {
        use cac_input_pure::{BTN_LEFT, BTN_RIGHT};
        let (dx, dy, left_down, right_down) = if let Some((x, y, left, right)) = ptr {
            let (pdx, pdy) = match self.prev_pos {
                Some((px, py)) => (x.saturating_sub(px), y.saturating_sub(py)),
                None => (0, 0),
            };
            self.prev_pos = Some((x, y));
            let cur = (left as u8) | ((right as u8) << 1);
            let pressed = cur & !self.prev_btn;
            self.prev_btn = cur;
            let (dx, dy) = if pdx != 0 || pdy != 0 { (pdx, pdy) } else { (raw.dx, raw.dy) };
            (
                dx,
                dy,
                (pressed & 1) != 0 || (raw.down & BTN_LEFT != 0),
                (pressed & 2) != 0 || (raw.down & BTN_RIGHT != 0),
            )
        } else {
            self.prev_pos = None;
            self.prev_btn = 0;
            (raw.dx, raw.dy, raw.down & BTN_LEFT != 0, raw.down & BTN_RIGHT != 0)
        };
        WheelMouseInput {
            dx,
            dy,
            left_down,
            right_down,
            wheel: if wheel != 0 { wheel } else { raw.wheel },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wheel_mouse_tracks_relative_deltas_click_edges_and_wheel() {
        let mut m = WheelMouse::default();
        let empty = cac_input_pure::Drain::default();
        // First sample seeds position without a jump; an already-held left button does not fire if seeded via prev_btn.
        let s0 = m.sample_pointer(Some((500, 400, false, false)), 0, &empty);
        assert_eq!(s0, WheelMouseInput::default());

        // Moving right+up produces (dx=+80, dy=-60); pressing left fires once.
        let s1 = m.sample_pointer(Some((580, 340, true, false)), 1, &empty);
        assert_eq!(s1, WheelMouseInput { dx: 80, dy: -60, left_down: true, right_down: false, wheel: 1 });

        // Holding left on the next tick does not re-fire left_down; pressing right fires right_down.
        let s2 = m.sample_pointer(Some((580, 340, true, true)), -1, &empty);
        assert_eq!(s2, WheelMouseInput { dx: 0, dy: 0, left_down: false, right_down: true, wheel: -1 });

        // Releasing both buttons fires nothing.
        let s3 = m.sample_pointer(Some((580, 340, false, false)), 0, &empty);
        assert_eq!(s3, WheelMouseInput::default());
    }

    #[test]
    fn wheel_mouse_falls_back_to_raw_sink_when_no_pointer() {
        let mut m = WheelMouse::default();
        let raw = cac_input_pure::Drain {
            dx: 12,
            dy: -34,
            down: cac_input_pure::BTN_LEFT,
            wheel: 120,
            ..cac_input_pure::Drain::default()
        };
        let s = m.sample_pointer(None, 0, &raw);
        assert_eq!(s, WheelMouseInput { dx: 12, dy: -34, left_down: true, right_down: false, wheel: 120 });
    }
}
