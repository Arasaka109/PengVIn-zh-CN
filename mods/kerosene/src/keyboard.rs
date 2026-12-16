//! Keys: PengVIn delivers low-level keyboard edges via `ModCallbacks::on_key`; a ViceHook
//! plugin wants one transition per key and script frame, modifiers first, and quick taps
//! between frames.
use crate::pad::{self, XPad};
use pengvin_mod::input::{MOD_ALT, MOD_CTRL, MOD_SHIFT};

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
    /// Exact held state per VK from `on_key` edges.
    raw: [bool; 256],
    /// Held now, with the generic modifiers Windows reports beside left and right.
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
        Self {
            raw: [false; 256],
            physical: [false; 256],
            latched: [false; 256],
            sent: [false; 256],
            kept: [false; 256],
        }
    }

    /// Processes one keyboard edge from `ModCallbacks::on_key`.
    ///
    /// `taken` reports whether the plugin captures a key from the title right now. Returns `true`
    /// when this key should be consumed from the title (including repeats while kept until release).
    pub fn on_key(
        &mut self,
        vk: u8,
        down: bool,
        _repeats: u16,
        modifiers: u8,
        taken: impl Fn(usize) -> bool,
    ) -> bool {
        let k = vk as usize;
        if k == 0 {
            return false;
        }
        let was_down = self.physical[k];
        self.raw[k] = down;
        self.physical[k] = down;

        if down {
            if !was_down {
                self.latched[k] = true;
                self.kept[k] |= taken(k);
            }
        } else {
            self.kept[k] = false;
        }

        let shift =
            self.raw[VK_SHIFT] || self.raw[0xA0] || self.raw[0xA1] || (modifiers & MOD_SHIFT != 0);
        let ctrl =
            self.raw[VK_CONTROL] || self.raw[0xA2] || self.raw[0xA3] || (modifiers & MOD_CTRL != 0);
        let alt =
            self.raw[VK_MENU] || self.raw[0xA4] || self.raw[0xA5] || (modifiers & MOD_ALT != 0);
        for (mod_vk, is_down) in [(VK_SHIFT, shift), (VK_CONTROL, ctrl), (VK_MENU, alt)] {
            let mod_was = self.physical[mod_vk];
            self.physical[mod_vk] = is_down;
            if is_down {
                if !mod_was {
                    self.latched[mod_vk] = true;
                    self.kept[mod_vk] |= taken(mod_vk);
                }
            } else {
                self.kept[mod_vk] = false;
            }
        }

        down && self.kept[k]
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

    fn frames(edges: &[&[(u8, bool)]]) -> Vec<(u32, bool)> {
        let mut k = Keyboard::new();
        let mut out = Vec::new();
        for frame in edges {
            for &(vk, down) in *frame {
                k.on_key(vk, down, 0, 0, |_| false);
            }
            k.frame(&XPad::default(), &mut out);
        }
        out.into_iter().map(|t| (t.vk, t.down)).collect()
    }

    #[test]
    fn each_frame_sends_one_transition_per_changed_key() {
        let w = W as u32;
        // Frames, each a list of (vk, down) edge events.
        let cases: [(&str, &[&[(u8, bool)]], &[(u32, bool)]); 4] = [
            ("held over frames", &[&[(W, true)], &[], &[(W, false)]], &[(w, true), (w, false)]),
            ("a tap between two frames", &[&[(W, true), (W, false)], &[]], &[(w, true), (w, false)]),
            ("released and pressed again in one frame", &[&[(W, true)], &[(W, false), (W, true)]], &[(w, true)]),
            ("nothing", &[&[], &[]], &[]),
        ];
        for (name, edges, want) in cases {
            assert_eq!(frames(edges), want, "case {name}");
        }
    }

    #[test]
    fn modifiers_go_first_with_their_generic_key_and_alt_rides_along() {
        let mut k = Keyboard::new();
        let mut out = Vec::new();
        k.on_key(b'E', true, 0, MOD_ALT, |_| false);
        k.on_key(LALT, true, 0, MOD_ALT, |_| false);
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
        k.on_key(W, true, 0, 0, |_| false);
        k.on_key(W, false, 0, 0, |_| false);
        k.idle();
        k.frame(&XPad::default(), &mut out);
        assert!(out.is_empty(), "{out:?}");
    }

    #[test]
    fn a_key_pressed_while_taken_stays_with_the_plugin_until_released() {
        // (vk, down, repeats, taken_now) -> expected consumed return
        let mut k = Keyboard::new();
        assert!(k.on_key(ESC, true, 0, 0, |_| true), "Esc pressed while taken");
        assert!(k.kept(ESC as usize));
        assert!(k.on_key(ESC, true, 1, 0, |_| false), "Esc repeat still consumed after capture ends");
        assert!(k.kept(ESC as usize));
        assert!(!k.on_key(ESC, false, 0, 0, |_| false), "Esc released");
        assert!(!k.kept(ESC as usize));
        assert!(!k.on_key(ESC, true, 0, 0, |_| false), "Esc pressed again after capture ended");

        // Walking key held before capture stays the title's once capture ends.
        let mut k = Keyboard::new();
        assert!(!k.on_key(W, true, 0, 0, |_| false));
        assert!(!k.on_key(W, true, 1, 0, |_| true));
        assert!(!k.kept(W as usize));

        // Multiple keys pressed while taken stay kept until released.
        let mut k = Keyboard::new();
        assert!(k.on_key(W, true, 0, 0, |_| true));
        assert!(k.on_key(BACK, true, 0, 0, |_| true));
        assert!(k.kept(W as usize) && k.kept(BACK as usize));
        k.on_key(BACK, false, 0, 0, |_| false);
        assert!(k.kept(W as usize) && !k.kept(BACK as usize));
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
