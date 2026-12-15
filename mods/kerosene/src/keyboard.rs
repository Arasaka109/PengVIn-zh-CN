//! Keys: PengVIn lends the held keys on every input poll; a ViceHook plugin wants one
//! transition per key and script frame, modifiers first, and quick taps between frames.
use crate::pad::{self, XPad};

const VK_SHIFT: usize = 0x10;
const VK_CONTROL: usize = 0x11;
const VK_MENU: usize = 0x12;
/// Sent before every other key, so a handler sees Alt held with the key it goes with.
const MODIFIERS: [usize; 9] = [VK_CONTROL, VK_SHIFT, VK_MENU, 0xA2, 0xA3, 0xA0, 0xA1, 0xA4, 0xA5];

/// One transition for the plugin's keyboard handlers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Transition {
    pub vk: u32,
    pub down: bool,
    /// Alt held as this key went.
    pub alt: bool,
}

pub struct Keyboard {
    /// Held on the last poll, with the generic modifiers Windows reports beside left and right.
    physical: [bool; 256],
    /// Pressed since the last frame: a tap that ends between two frames is still a press.
    latched: [bool; 256],
    /// Down as the handlers last heard.
    sent: [bool; 256],
    /// Pressed while the plugin took the key: the title gets it only after its release.
    kept: [bool; 256],
}

impl Default for Keyboard {
    fn default() -> Self {
        Self::new()
    }
}

impl Keyboard {
    pub const fn new() -> Self {
        Self { physical: [false; 256], latched: [false; 256], sent: [false; 256], kept: [false; 256] }
    }

    /// One input poll. `taken` says whether the plugin takes a key from the title now.
    pub fn poll(&mut self, down: &[u8], taken: impl Fn(usize) -> bool) {
        let mut now = [false; 256];
        for &k in down {
            now[k as usize] = true;
        }
        now[VK_SHIFT] |= now[0xA0] || now[0xA1];
        now[VK_CONTROL] |= now[0xA2] || now[0xA3];
        now[VK_MENU] |= now[0xA4] || now[0xA5];
        for k in 1..256 {
            self.kept[k] &= now[k];
            if now[k] && !self.physical[k] {
                self.latched[k] = true;
                self.kept[k] |= taken(k);
            }
        }
        self.physical = now;
    }

    pub fn kept(&self, vk: usize) -> bool {
        self.kept.get(vk).copied().unwrap_or(false)
    }

    /// No live frame (no player): presses made meanwhile are not delivered later.
    pub fn idle(&mut self) {
        self.latched = [false; 256];
    }

    /// One script frame: the transitions since the last, with the pad's buttons as keys.
    pub fn frame(&mut self, pad: &XPad, out: &mut Vec<Transition>) {
        let mut state = [false; 256];
        for k in 0..256 {
            state[k] = self.physical[k] || self.latched[k];
        }
        self.latched = [false; 256];
        pad::mark_keys(pad, &self.sent, &mut state);
        for k in MODIFIERS.into_iter().chain(1..256) {
            if state[k] != self.sent[k] {
                self.sent[k] = state[k];
                out.push(Transition { vk: k as u32, down: state[k], alt: self.sent[VK_MENU] });
            }
        }
    }
}

/// `VH_BLOCK_KEYBOARD`, `VH_BLOCK_PAD_NAV`, `PV_BLOCK_PAD_MOVEMENT`, `PV_BLOCK_PAD_LOOK`.
pub const BLOCK_KEYBOARD: u32 = 1;
pub const BLOCK_PAD_NAV: u32 = 2;
pub const BLOCK_PAD_MOVEMENT: u32 = 4;
pub const BLOCK_PAD_LOOK: u32 = 8;

/// What the plugin keeps from the title. Requests last for the frame they are made in and
/// the next one: a plugin renews them every frame, and they lapse when it stops.
pub struct Capture {
    frame: u32,
    frame_keys: [bool; 256],
    active: u32,
    active_keys: [bool; 256],
}

impl Default for Capture {
    fn default() -> Self {
        Self::new()
    }
}

impl Capture {
    pub const fn new() -> Self {
        Self { frame: 0, frame_keys: [false; 256], active: 0, active_keys: [false; 256] }
    }

    /// Takes effect at once, so input polled later in this frame is already kept.
    pub fn request(&mut self, flags: u32) {
        self.frame |= flags;
        self.active |= flags;
    }

    pub fn request_key(&mut self, vk: i32) {
        if let Ok(k @ 1..=255) = usize::try_from(vk) {
            self.frame_keys[k] = true;
            self.active_keys[k] = true;
        }
    }

    /// A new frame: what the last one asked for is what stays.
    pub fn rotate(&mut self) {
        self.active = std::mem::take(&mut self.frame);
        self.active_keys = std::mem::replace(&mut self.frame_keys, [false; 256]);
    }

    pub fn key(&self, vk: usize) -> bool {
        self.active & BLOCK_KEYBOARD != 0 || self.active_keys.get(vk).copied().unwrap_or(false)
    }

    /// GameInput buttons to keep from the title.
    pub fn pad_buttons(&self) -> u32 {
        if self.active & BLOCK_PAD_MOVEMENT != 0 {
            pad::gi::ALL
        } else if self.active & BLOCK_PAD_NAV != 0 {
            pad::gi::NAV
        } else {
            0
        }
    }

    /// (left stick and triggers, right stick) kept from the title.
    pub fn axes(&self) -> (bool, bool) {
        let movement = self.active & BLOCK_PAD_MOVEMENT != 0;
        (movement, movement && self.active & BLOCK_PAD_LOOK != 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: u8 = 0x57;
    const ESC: u8 = 0x1B;
    const BACK: u8 = 0x08;
    const LALT: u8 = 0xA4;

    fn frames(polls: &[&[&[u8]]]) -> Vec<(u32, bool)> {
        let mut k = Keyboard::new();
        let mut out = Vec::new();
        for frame in polls {
            for poll in *frame {
                k.poll(poll, |_| false);
            }
            k.frame(&XPad::default(), &mut out);
        }
        out.into_iter().map(|t| (t.vk, t.down)).collect()
    }

    #[test]
    fn each_frame_sends_one_transition_per_changed_key() {
        let w = W as u32;
        // Frames, each a list of polls of held keys.
        let cases: [(&str, &[&[&[u8]]], &[(u32, bool)]); 4] = [
            ("held over frames", &[&[&[W]], &[&[W]], &[&[]]], &[(w, true), (w, false)]),
            ("a tap between two frames", &[&[&[W], &[]], &[&[]]], &[(w, true), (w, false)]),
            ("released and pressed again in one frame", &[&[&[W]], &[&[], &[W]]], &[(w, true)]),
            ("nothing", &[&[&[]], &[&[]]], &[]),
        ];
        for (name, polls, want) in cases {
            assert_eq!(frames(polls), want, "case {name}");
        }
    }

    #[test]
    fn modifiers_go_first_with_their_generic_key_and_alt_rides_along() {
        let mut k = Keyboard::new();
        let mut out = Vec::new();
        k.poll(&[b'E', LALT], |_| false);
        k.frame(&XPad::default(), &mut out);
        let got: Vec<(u32, bool, bool)> = out.iter().map(|t| (t.vk, t.down, t.alt)).collect();
        assert_eq!(got, [(0x12, true, true), (0xA4, true, true), (b'E' as u32, true, true)]);
    }

    #[test]
    fn pad_buttons_arrive_as_gamepad_key_transitions() {
        let mut k = Keyboard::new();
        let mut out = Vec::new();
        k.frame(&XPad { buttons: pad::xi::B, ..XPad::default() }, &mut out);
        k.frame(&XPad::default(), &mut out);
        let got: Vec<(u32, bool)> = out.iter().map(|t| (t.vk, t.down)).collect();
        assert_eq!(got, [(0xC4, true), (0xC4, false)]);
    }

    #[test]
    fn presses_made_without_a_live_frame_are_dropped() {
        let mut k = Keyboard::new();
        let mut out = Vec::new();
        k.poll(&[W], |_| false);
        k.poll(&[], |_| false);
        k.idle();
        k.frame(&XPad::default(), &mut out);
        assert!(out.is_empty(), "{out:?}");
    }

    // Polls of held keys, each with whether the plugin took every key then.
    #[test]
    fn a_key_pressed_while_taken_stays_with_the_plugin_until_released() {
        let cases: [(&str, &[(&[u8], bool)], &[u8]); 5] = [
            ("Esc ends a capture and is still down", &[(&[ESC], true), (&[ESC], false)], &[ESC]),
            ("Esc released, pressed again", &[(&[ESC], true), (&[], false), (&[ESC], false)], &[]),
            ("walking keys held before stay the title's", &[(&[W], false), (&[W], true), (&[W], false)], &[]),
            ("Back closes the menu while W is held", &[(&[W], true), (&[W, BACK], true), (&[W, BACK], false)], &[W, BACK]),
            ("pressed after the menu closed", &[(&[], true), (&[W], false)], &[]),
        ];
        for (name, polls, kept) in cases {
            let mut k = Keyboard::new();
            for (down, taken) in polls {
                k.poll(down, |_| *taken);
            }
            let got: Vec<u8> = (0..=255u8).filter(|&v| k.kept(v as usize)).collect();
            let mut want = kept.to_vec();
            want.sort();
            assert_eq!(got, want, "case {name}");
        }
    }

    #[test]
    fn requests_hold_for_their_frame_and_the_next_then_lapse() {
        let mut c = Capture::new();
        c.request(BLOCK_KEYBOARD);
        c.request_key(0x0D);
        assert!(c.key(0x41) && c.key(0x0D), "at once");
        c.rotate();
        assert!(c.key(0x41) && c.key(0x0D), "the next frame");
        c.rotate();
        assert!(!c.key(0x41) && !c.key(0x0D), "lapsed");
        c.request_key(0);
        c.request_key(256);
        assert!((0..256).all(|k| !c.key(k)), "out of range keys are ignored");
    }

    #[test]
    fn pad_requests_choose_buttons_and_axes() {
        let cases = [
            ("nothing", 0, 0, (false, false)),
            ("nav", BLOCK_PAD_NAV, pad::gi::NAV, (false, false)),
            ("movement", BLOCK_PAD_MOVEMENT, pad::gi::ALL, (true, false)),
            ("movement and look", BLOCK_PAD_MOVEMENT | BLOCK_PAD_LOOK, pad::gi::ALL, (true, true)),
            ("look alone", BLOCK_PAD_LOOK, 0, (false, false)),
            ("keyboard only", BLOCK_KEYBOARD, 0, (false, false)),
        ];
        for (name, flags, buttons, axes) in cases {
            let mut c = Capture::new();
            c.request(flags);
            assert_eq!((c.pad_buttons(), c.axes()), (buttons, axes), "case {name}");
        }
    }
}
