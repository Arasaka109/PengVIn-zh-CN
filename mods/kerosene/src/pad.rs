//! Pads: PengVIn's GameInput state as the XInput layout of ViceHook's `getPadState`, the
//! pad's buttons as `VK_GAMEPAD_*` keys, and what a plugin takes from the title.
use pengvin_mod::session::{Pad, PadVendor};

/// GameInput button bits, as PengVIn reports them.
pub mod gi {
    pub const MENU: u32 = 0x1;
    pub const VIEW: u32 = 0x2;
    pub const A: u32 = 0x4;
    pub const B: u32 = 0x8;
    pub const X: u32 = 0x10;
    pub const Y: u32 = 0x20;
    pub const UP: u32 = 0x40;
    pub const DOWN: u32 = 0x80;
    pub const LEFT: u32 = 0x100;
    pub const RIGHT: u32 = 0x200;
    pub const LEFT_SHOULDER: u32 = 0x400;
    pub const RIGHT_SHOULDER: u32 = 0x800;
    pub const LEFT_STICK: u32 = 0x1000;
    pub const RIGHT_STICK: u32 = 0x2000;
    /// The d-pad, A and B: what `VH_BLOCK_PAD_NAV` keeps from the title.
    pub const NAV: u32 = A | B | UP | DOWN | LEFT | RIGHT;
    /// Every button: what `PV_BLOCK_PAD_MOVEMENT` keeps from the title.
    pub const ALL: u32 = 0x3FFF;
}

/// `XINPUT_GAMEPAD` button bits.
pub mod xi {
    pub const UP: u16 = 0x0001;
    pub const DOWN: u16 = 0x0002;
    pub const LEFT: u16 = 0x0004;
    pub const RIGHT: u16 = 0x0008;
    pub const START: u16 = 0x0010;
    pub const BACK: u16 = 0x0020;
    pub const LEFT_THUMB: u16 = 0x0040;
    pub const RIGHT_THUMB: u16 = 0x0080;
    pub const LEFT_SHOULDER: u16 = 0x0100;
    pub const RIGHT_SHOULDER: u16 = 0x0200;
    pub const A: u16 = 0x1000;
    pub const B: u16 = 0x2000;
    pub const X: u16 = 0x4000;
    pub const Y: u16 = 0x8000;
}

/// ViceHook's `VhPad`: the layout of `XINPUT_GAMEPAD`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct XPad {
    pub buttons: u16,
    pub left_trigger: u8,
    pub right_trigger: u8,
    pub thumb_lx: i16,
    pub thumb_ly: i16,
    pub thumb_rx: i16,
    pub thumb_ry: i16,
}

/// XInput's bit for each GameInput bit, from bit 0 (Menu) to bit 13 (right stick).
const XINPUT_OF_GAMEINPUT: [u16; 14] = [
    xi::START,
    xi::BACK,
    xi::A,
    xi::B,
    xi::X,
    xi::Y,
    xi::UP,
    xi::DOWN,
    xi::LEFT,
    xi::RIGHT,
    xi::LEFT_SHOULDER,
    xi::RIGHT_SHOULDER,
    xi::LEFT_THUMB,
    xi::RIGHT_THUMB,
];

fn trigger(x: f32) -> u8 {
    let x = if x.is_finite() { x.clamp(0., 1.) } else { 0. };
    (x * 255. + 0.5) as u8
}

fn stick(x: f32) -> i16 {
    let x = if x.is_finite() { x.clamp(-1., 1.) } else { 0. };
    (x * if x < 0. { 32768. } else { 32767. }) as i16
}

/// GameInput's sticks are already up and right positive, as XInput's.
pub fn xinput(p: &Pad) -> XPad {
    let mut buttons = 0;
    for (bit, &x) in XINPUT_OF_GAMEINPUT.iter().enumerate() {
        if p.buttons & (1 << bit) != 0 {
            buttons |= x;
        }
    }
    XPad {
        buttons,
        left_trigger: trigger(p.left_trigger),
        right_trigger: trigger(p.right_trigger),
        thumb_lx: stick(p.left_x),
        thumb_ly: stick(p.left_y),
        thumb_rx: stick(p.right_x),
        thumb_ry: stick(p.right_y),
    }
}

pub const VK_GAMEPAD_FIRST: usize = 0xC3;
pub const VK_GAMEPAD_LEFT_TRIGGER: usize = 0xC9;
pub const VK_GAMEPAD_RIGHT_TRIGGER: usize = 0xCA;

/// The XInput bit of `VK_GAMEPAD_A` (0xC3) .. `VK_GAMEPAD_RIGHT_THUMBSTICK_BUTTON` (0xD2);
/// the triggers (0xC9, 0xCA) have none.
const XINPUT_OF_VK: [u16; 16] = [
    xi::A,
    xi::B,
    xi::X,
    xi::Y,
    xi::RIGHT_SHOULDER,
    xi::LEFT_SHOULDER,
    0,
    0,
    xi::UP,
    xi::DOWN,
    xi::LEFT,
    xi::RIGHT,
    xi::START,
    xi::BACK,
    xi::LEFT_THUMB,
    xi::RIGHT_THUMB,
];

/// Marks the pad's buttons in a key state, as Windows' `VK_GAMEPAD_*` keys. A trigger is
/// a key past half travel, and lets go below a quarter (`sent`: its key is down now).
pub fn mark_keys(pad: &XPad, sent: &[bool; 256], state: &mut [bool; 256]) {
    for (i, &bit) in XINPUT_OF_VK.iter().enumerate() {
        if bit != 0 && pad.buttons & bit != 0 {
            state[VK_GAMEPAD_FIRST + i] = true;
        }
    }
    for (vk, value) in [
        (VK_GAMEPAD_LEFT_TRIGGER, pad.left_trigger),
        (VK_GAMEPAD_RIGHT_TRIGGER, pad.right_trigger),
    ] {
        let threshold = if sent[vk] { 64 } else { 128 };
        state[vk] |= value > threshold;
    }
}

/// The old runtime's pad family: -1 without a pad, 1 PlayStation, 2 Switch, else 0.
/// `vendor` answers per slot; the first slot with a known pad decides.
pub fn family(connected: bool, vendor: impl Fn(u32) -> u8) -> i32 {
    if !connected {
        return -1;
    }
    for slot in 0..8 {
        match vendor(slot) {
            v if v == PadVendor::PlayStation as u8 => return 1,
            v if v == PadVendor::Switch as u8 => return 2,
            v if v == PadVendor::Xbox as u8 => return 0,
            _ => {}
        }
    }
    0
}

/// The buttons to take from the title this poll, and those to keep until released:
/// a button pressed while the plugin takes it stays the plugin's until let go, so the
/// press that closes a menu never reaches the title.
pub fn taken(buttons: u32, held: u32, kept: u32, taking: u32) -> (u32, u32) {
    let kept = (kept | (buttons & !held & taking)) & buttons;
    (kept | (buttons & taking), kept)
}

/// `PV_BLOCK_PAD_MOVEMENT` keeps the left stick and the triggers from the title, and
/// `PV_BLOCK_PAD_LOOK` also the right stick.
pub fn hold_axes(pad: &mut Pad, movement: bool, look: bool) {
    if movement {
        pad.left_x = 0.;
        pad.left_y = 0.;
        pad.left_trigger = 0.;
        pad.right_trigger = 0.;
        if look {
            pad.right_x = 0.;
            pad.right_y = 0.;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gameinput_buttons_and_axes_become_xinput() {
        let cases = [
            ("menu and view", gi::MENU | gi::VIEW, xi::START | xi::BACK),
            ("face buttons", gi::A | gi::B | gi::X | gi::Y, xi::A | xi::B | xi::X | xi::Y),
            ("d-pad", gi::UP | gi::DOWN | gi::LEFT | gi::RIGHT, xi::UP | xi::DOWN | xi::LEFT | xi::RIGHT),
            ("shoulders", gi::LEFT_SHOULDER | gi::RIGHT_SHOULDER, xi::LEFT_SHOULDER | xi::RIGHT_SHOULDER),
            ("sticks", gi::LEFT_STICK | gi::RIGHT_STICK, xi::LEFT_THUMB | xi::RIGHT_THUMB),
        ];
        for (name, gameinput, want) in cases {
            let pad = Pad { buttons: gameinput, ..Pad::default() };
            assert_eq!(xinput(&pad).buttons, want, "case {name}");
        }
        let pad = Pad {
            left_trigger: 1.,
            right_trigger: 0.5,
            left_x: -1.,
            left_y: 1.,
            right_x: 2.,
            right_y: f32::NAN,
            ..Pad::default()
        };
        let x = xinput(&pad);
        assert_eq!(
            (x.left_trigger, x.right_trigger, x.thumb_lx, x.thumb_ly, x.thumb_rx, x.thumb_ry),
            (255, 128, -32768, 32767, 32767, 0)
        );
    }

    #[test]
    fn pad_buttons_become_their_gamepad_keys() {
        let cases = [
            ("A", xi::A, 0xC3),
            ("Y", xi::Y, 0xC6),
            ("right shoulder", xi::RIGHT_SHOULDER, 0xC7),
            ("left shoulder", xi::LEFT_SHOULDER, 0xC8),
            ("d-pad up", xi::UP, 0xCB),
            ("d-pad right", xi::RIGHT, 0xCE),
            ("menu", xi::START, 0xCF),
            ("view", xi::BACK, 0xD0),
            ("right stick", xi::RIGHT_THUMB, 0xD2),
        ];
        for (name, bit, vk) in cases {
            let mut state = [false; 256];
            mark_keys(&XPad { buttons: bit, ..XPad::default() }, &[false; 256], &mut state);
            let down: Vec<usize> = (0..256).filter(|&k| state[k]).collect();
            assert_eq!(down, [vk], "case {name}");
        }
    }

    #[test]
    fn a_trigger_presses_past_half_and_lets_go_below_a_quarter() {
        // (travel, key down before) -> key down now
        let cases = [(128, false, false), (129, false, true), (100, true, true), (64, true, false)];
        for (travel, before, want) in cases {
            let mut sent = [false; 256];
            sent[VK_GAMEPAD_RIGHT_TRIGGER] = before;
            let mut state = [false; 256];
            mark_keys(&XPad { right_trigger: travel, ..XPad::default() }, &sent, &mut state);
            assert_eq!(state[VK_GAMEPAD_RIGHT_TRIGGER], want, "travel {travel}, down before {before}");
        }
    }

    #[test]
    fn the_family_is_the_first_known_pad() {
        use PadVendor::*;
        let cases: [(bool, &[PadVendor], i32); 5] = [
            (false, &[PlayStation], -1),
            (true, &[], 0),
            (true, &[Generic, PlayStation], 1),
            (true, &[Switch, PlayStation], 2),
            (true, &[Xbox, Switch], 0),
        ];
        for (connected, slots, want) in cases {
            let vendor = |slot: u32| slots.get(slot as usize).map_or(Generic as u8, |v| *v as u8);
            assert_eq!(family(connected, vendor), want, "{connected} {slots:?}");
        }
    }

    #[test]
    fn buttons_go_to_the_plugin_while_taken_and_until_released() {
        let (a, b, y) = (gi::A, gi::B, gi::Y);
        // buttons now, held before, kept before, taking -> (taken, kept)
        let cases = [
            ("B closes the menu", b, 0, 0, gi::NAV, (b, b)),
            ("B still held after", b, b, b, 0, (b, b)),
            ("B released", 0, b, b, 0, (0, 0)),
            ("Y is not a menu button", y, 0, 0, gi::NAV, (0, 0)),
            ("held before the menu opened", a, a, 0, gi::NAV, (a, 0)),
            ("menu closed", a, 0, 0, 0, (0, 0)),
            ("movement takes every button", y, 0, 0, gi::ALL, (y, y)),
        ];
        for (name, buttons, held, kept, taking, want) in cases {
            assert_eq!(taken(buttons, held, kept, taking), want, "case {name}");
        }
    }

    #[test]
    fn movement_holds_the_left_stick_and_triggers_and_look_the_right_stick() {
        let live = Pad { buttons: gi::A, left_trigger: 1., right_trigger: 1., left_x: 1., left_y: 1., right_x: 1., right_y: 1. };
        let cases = [
            ("free", false, false, live),
            ("movement", true, false, Pad { left_trigger: 0., right_trigger: 0., left_x: 0., left_y: 0., ..live }),
            ("movement and look", true, true, Pad { buttons: gi::A, ..Pad::default() }),
            ("look alone does nothing", false, true, live),
        ];
        for (name, movement, look, want) in cases {
            let mut pad = live;
            hold_axes(&mut pad, movement, look);
            assert_eq!(pad, want, "case {name}");
        }
    }
}
