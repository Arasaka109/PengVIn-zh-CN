//! Gamepad chord filter (`D-pad Down + Y`) with 80ms stagger suppression, 50ms quick-tap replay,
//! post-close button latching, and trigger/button zeroing while preserving analog sticks; with
//! noclip on, the left stick, triggers and RB fly instead of reaching the title. With
//! passthrough (driving with the menu open), only the menu's own buttons are taken.

use std::time::{Duration, Instant};

use pengvin_mod::input::{
    PAD_A, PAD_ALL_BUTTONS, PAD_B, PAD_DPAD_DOWN, PAD_DPAD_LEFT, PAD_DPAD_RIGHT, PAD_DPAD_UP,
    PAD_RIGHT_SHOULDER, PAD_Y, Pad,
};

use crate::state::NoclipInput;

pub const PADS: usize = 4;
const MOD_MENU_CHORD: u32 = PAD_DPAD_DOWN | PAD_Y;
/// The buttons the open mod menu reads (D-pad, A, B) and Y of its open/close chord.
const MOD_MENU_BUTTONS: u32 =
    PAD_DPAD_UP | PAD_DPAD_DOWN | PAD_DPAD_LEFT | PAD_DPAD_RIGHT | PAD_A | PAD_B | PAD_Y;
/// Hold back a lone D-pad down or Y briefly so a staggered D-pad down + Y chord never leaks
/// either button to the title; quick taps released earlier are replayed cleanly.
const MOD_MENU_CHORD_WINDOW: Duration = Duration::from_millis(80);
const MOD_MENU_TAP_REPLAY: Duration = Duration::from_millis(50);

/// The menu's answer to one pad poll.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MenuPoll {
    pub open: bool,
    pub passthrough: bool,
}

#[derive(Clone, Copy, Debug, Default)]
struct PadSlot {
    latched: u32,
    pending: Option<(u32, Instant)>,
    replay: Option<(u32, Instant)>,
    prev_phys: u32,
    was_open: bool,
}

#[derive(Default)]
pub struct ModMenuPadFilter {
    slots: [PadSlot; PADS],
    slot_phys: [u32; PADS],
    slot_chord: [bool; PADS],
    slot_motion: [NoclipInput; PADS],
}

/// Noclip movement from one pad: left stick forward/right, right minus left trigger up, RB boost.
fn pad_motion(pad: &Pad) -> NoclipInput {
    let deadzone = |v: f32, dz: f32| {
        if v.abs() <= dz {
            0.0
        } else {
            ((v.abs() - dz) / (1.0 - dz)).copysign(v)
        }
    };
    NoclipInput {
        forward: deadzone(pad.left_y, 0.15),
        right: deadzone(pad.left_x, 0.15),
        up: deadzone(pad.right_trigger, 0.05) - deadzone(pad.left_trigger, 0.05),
        fast: pad.buttons & PAD_RIGHT_SHOULDER != 0,
    }
}

impl ModMenuPadFilter {
    /// Filters one gamepad slot during `NativeMod::on_gamepad`.
    ///
    /// Mutates `pad` in place (zeroing buttons & triggers while open, keeping analog sticks live,
    /// suppressing pending/latched bits, or injecting quick-tap replays) and returns the consumed
    /// button mask for the host (never `u32::MAX`, so the host does not zero analog sticks).
    /// With `noclip` on, the slot's movement is kept for [`Self::noclip_input`] and the left
    /// stick, triggers and RB are taken from the title whether the menu is open or not.
    pub fn apply_slot<R>(
        &mut self,
        slot_index: usize,
        connected: bool,
        noclip: bool,
        pad: &mut Pad,
        now: Instant,
        poll_menu: impl FnOnce(u32, bool) -> (MenuPoll, R),
    ) -> (u32, R) {
        if slot_index >= PADS {
            let (_open, extra) = poll_menu(self.any_buttons(), self.any_chord());
            return (0, extra);
        }

        if !connected {
            self.slots[slot_index] = PadSlot::default();
            self.slot_phys[slot_index] = 0;
            self.slot_chord[slot_index] = false;
            self.slot_motion[slot_index] = NoclipInput::default();
            let (_open, extra) = poll_menu(self.any_buttons(), self.any_chord());
            return (0, extra);
        }

        // Read movement before the open menu masks buttons and triggers.
        self.slot_motion[slot_index] = if noclip {
            pad_motion(pad)
        } else {
            NoclipInput::default()
        };
        let (mask, extra) = self.filter_buttons(slot_index, noclip, pad, now, poll_menu);
        if !noclip {
            return (mask, extra);
        }
        pad.left_x = 0.0;
        pad.left_y = 0.0;
        pad.left_trigger = 0.0;
        pad.right_trigger = 0.0;
        pad.buttons &= !PAD_RIGHT_SHOULDER;
        (mask | PAD_RIGHT_SHOULDER, extra)
    }

    /// Noclip movement across every connected pad: the strongest push on each axis.
    pub fn noclip_input(&self) -> NoclipInput {
        let strongest = |a: f32, b: f32| if b.abs() > a.abs() { b } else { a };
        self.slot_motion
            .iter()
            .fold(NoclipInput::default(), |acc, m| NoclipInput {
                forward: strongest(acc.forward, m.forward),
                right: strongest(acc.right, m.right),
                up: strongest(acc.up, m.up),
                fast: acc.fast || m.fast,
            })
    }

    fn filter_buttons<R>(
        &mut self,
        slot_index: usize,
        noclip: bool,
        pad: &mut Pad,
        now: Instant,
        poll_menu: impl FnOnce(u32, bool) -> (MenuPoll, R),
    ) -> (u32, R) {
        let phys = pad.buttons;
        self.slot_phys[slot_index] = phys;
        self.slot_chord[slot_index] = phys & MOD_MENU_CHORD == MOD_MENU_CHORD;

        let (menu, extra) = poll_menu(self.any_buttons(), self.any_chord());

        let slot = &mut self.slots[slot_index];
        let closed_this_poll = slot.was_open && !menu.open;
        slot.was_open = menu.open;
        let prev_phys = std::mem::replace(&mut slot.prev_phys, phys);

        if menu.open || closed_this_poll {
            slot.pending = None;
            slot.replay = None;
            if menu.passthrough && !noclip {
                slot.latched = phys & MOD_MENU_BUTTONS;
                pad.buttons &= !MOD_MENU_BUTTONS;
                return (MOD_MENU_BUTTONS, extra);
            }
            slot.latched = phys;
            pad.buttons = 0;
            pad.left_trigger = 0.0;
            pad.right_trigger = 0.0;
            return (PAD_ALL_BUTTONS, extra);
        }

        slot.latched &= phys;

        if let Some((rbtn, until)) = slot.replay
            && (now >= until || phys & rbtn != 0)
        {
            slot.replay = None;
        }

        let unlatched = phys & !slot.latched;
        if let Some((pbtn, since)) = slot.pending {
            if unlatched & pbtn == 0 {
                slot.pending = None;
                slot.replay = Some((pbtn, now + MOD_MENU_TAP_REPLAY));
            } else if now.saturating_duration_since(since) >= MOD_MENU_CHORD_WINDOW {
                slot.pending = None;
            }
        }
        if slot.pending.is_none() {
            let rising_chord = (unlatched & !prev_phys) & MOD_MENU_CHORD;
            if rising_chord == PAD_DPAD_DOWN || rising_chord == PAD_Y {
                slot.pending = Some((rising_chord, now));
            }
        }

        let mask = slot.latched | slot.pending.map_or(0, |(b, _)| b);
        if mask != 0 {
            pad.buttons &= !mask;
        }
        let replay_btn = slot.replay.map_or(0, |(b, _)| b);
        if replay_btn != 0 {
            pad.buttons |= replay_btn;
        }
        // Never include a replayed button bit in the consumed mask, or the host will strip it.
        (mask & !replay_btn, extra)
    }

    fn any_buttons(&self) -> u32 {
        self.slot_phys.iter().fold(0u32, |acc, &b| acc | b)
    }

    fn any_chord(&self) -> bool {
        self.slot_chord.iter().any(|&c| c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pengvin_mod::input::{
        PAD_A, PAD_B, PAD_DPAD_LEFT, PAD_DPAD_RIGHT, PAD_DPAD_UP, PAD_LEFT_SHOULDER,
        PAD_LEFT_THUMB, PAD_MENU, PAD_RIGHT_SHOULDER, PAD_RIGHT_THUMB, PAD_VIEW, PAD_X,
    };

    #[derive(Default)]
    struct FakeMenu {
        open: bool,
        prev_chord: bool,
        prev_buttons: u32,
    }

    impl FakeMenu {
        fn poll(&mut self, buttons: u32, chord: bool) -> (MenuPoll, ()) {
            let prev_buttons = std::mem::replace(&mut self.prev_buttons, buttons);
            let prev_chord = std::mem::replace(&mut self.prev_chord, chord);
            if chord && !prev_chord {
                self.open = !self.open;
            } else if self.open && (buttons & !prev_buttons) & PAD_B != 0 {
                self.open = false;
            }
            (shown(self.open), ())
        }
    }

    fn shown(open: bool) -> MenuPoll {
        MenuPoll {
            open,
            passthrough: false,
        }
    }

    fn full_pad(buttons: u32) -> Pad {
        Pad {
            buttons,
            left_trigger: 0.75,
            right_trigger: 0.5,
            left_x: -0.6,
            left_y: 0.8,
            right_x: 0.4,
            right_y: -0.25,
        }
    }

    /// Simulates the host's per-slot loop (`gameinput.rs:2980..2993`).
    fn step_all(
        filter: &mut ModMenuPadFilter,
        pads: &mut [Option<Pad>; PADS],
        now: Instant,
        mut poll_menu: impl FnMut(u32, bool) -> (MenuPoll, ()),
    ) {
        for (slot, entry) in pads.iter_mut().enumerate() {
            let connected = entry.is_some();
            let mut state = entry.unwrap_or_default();
            let (mask, ()) =
                filter.apply_slot(slot, connected, false, &mut state, now, &mut poll_menu);
            if let Some(dst) = entry.as_mut() {
                *dst = state;
                if mask == u32::MAX {
                    *dst = Pad::default();
                } else {
                    dst.buttons &= !mask;
                }
            }
        }
    }

    #[test]
    fn chord_opens_without_leaking_and_blocks_everything_except_analog_sticks() {
        let mut filter = ModMenuPadFilter::default();
        let mut menu = FakeMenu::default();
        let t0 = Instant::now();

        let mut pads = [
            Some(full_pad(
                PAD_DPAD_DOWN | PAD_Y | PAD_A | PAD_LEFT_SHOULDER | PAD_MENU,
            )),
            None,
            None,
            None,
        ];
        step_all(&mut filter, &mut pads, t0, |b, c| menu.poll(b, c));
        assert!(menu.open);
        assert_eq!(
            pads[0].unwrap(),
            Pad {
                buttons: 0,
                left_trigger: 0.0,
                right_trigger: 0.0,
                left_x: -0.6,
                left_y: 0.8,
                right_x: 0.4,
                right_y: -0.25,
            }
        );

        let all_buttons = PAD_MENU
            | PAD_VIEW
            | PAD_A
            | PAD_B
            | PAD_X
            | PAD_Y
            | PAD_DPAD_UP
            | PAD_DPAD_DOWN
            | PAD_DPAD_LEFT
            | PAD_DPAD_RIGHT
            | PAD_LEFT_SHOULDER
            | PAD_RIGHT_SHOULDER
            | PAD_LEFT_THUMB
            | PAD_RIGHT_THUMB;
        let mut pads = [Some(full_pad(all_buttons & !PAD_Y)), None, None, None];
        step_all(
            &mut filter,
            &mut pads,
            t0 + Duration::from_millis(16),
            |b, c| {
                menu.prev_buttons = b;
                menu.prev_chord = c;
                (shown(true), ())
            },
        );
        assert_eq!(pads[0].unwrap().buttons, 0);
        assert_eq!(pads[0].unwrap().left_trigger, 0.0);
        assert_eq!(pads[0].unwrap().right_trigger, 0.0);
        assert_eq!(
            [
                pads[0].unwrap().left_x,
                pads[0].unwrap().left_y,
                pads[0].unwrap().right_x,
                pads[0].unwrap().right_y,
            ],
            [-0.6, 0.8, 0.4, -0.25]
        );
    }

    #[test]
    fn passthrough_blocks_only_the_menu_buttons_and_keeps_triggers_live() {
        let mut filter = ModMenuPadFilter::default();
        let t0 = Instant::now();
        let poll = |open| {
            move |_: u32, _: bool| {
                (
                    MenuPoll {
                        open,
                        passthrough: true,
                    },
                    (),
                )
            }
        };
        let held = PAD_A | PAD_B | PAD_DPAD_UP | PAD_RIGHT_SHOULDER | PAD_X;

        let mut pads = [Some(full_pad(held)), None, None, None];
        step_all(&mut filter, &mut pads, t0, poll(true));
        let pad = pads[0].unwrap();
        assert_eq!(
            pad.buttons,
            PAD_RIGHT_SHOULDER | PAD_X,
            "only D-pad, A, B and Y are taken"
        );
        assert_eq!(
            (pad.left_trigger, pad.right_trigger),
            (0.75, 0.5),
            "triggers stay live"
        );

        // The B that closed the menu stays held back until released; the rest keeps passing.
        let mut pads = [Some(full_pad(held)), None, None, None];
        step_all(
            &mut filter,
            &mut pads,
            t0 + Duration::from_millis(16),
            poll(false),
        );
        let mut pads = [Some(full_pad(held)), None, None, None];
        step_all(
            &mut filter,
            &mut pads,
            t0 + Duration::from_millis(32),
            poll(false),
        );
        assert_eq!(
            pads[0].unwrap().buttons,
            PAD_RIGHT_SHOULDER | PAD_X,
            "menu buttons held across close stay latched"
        );
    }

    #[test]
    fn staggered_chord_in_either_order_opens_without_leaking_either_button() {
        for (name, first, second) in [
            ("down then y", PAD_DPAD_DOWN, PAD_Y),
            ("y then down", PAD_Y, PAD_DPAD_DOWN),
        ] {
            let mut filter = ModMenuPadFilter::default();
            let mut menu = FakeMenu::default();
            let t0 = Instant::now();

            let mut pads = [Some(full_pad(first | PAD_A)), None, None, None];
            step_all(&mut filter, &mut pads, t0, |b, c| menu.poll(b, c));
            assert!(!menu.open, "{name}: first alone does not open");
            assert_eq!(
                pads[0].unwrap().buttons,
                PAD_A,
                "{name}: first button held back, A passes"
            );

            let mut pads = [Some(full_pad(first | second | PAD_A)), None, None, None];
            step_all(
                &mut filter,
                &mut pads,
                t0 + Duration::from_millis(40),
                |b, c| menu.poll(b, c),
            );
            assert!(menu.open, "{name}: chord opened menu");
            assert_eq!(pads[0].unwrap().buttons, 0, "{name}: nothing leaks on open");
        }
    }

    #[test]
    fn standalone_down_or_y_tap_and_hold_still_reach_the_title() {
        for (name, button) in [("dpad down", PAD_DPAD_DOWN), ("y", PAD_Y)] {
            let mut filter = ModMenuPadFilter::default();
            let mut menu = FakeMenu::default();
            let t0 = Instant::now();

            // Quick tap held back during window, then replayed on early release.
            let mut pads = [
                Some(Pad {
                    buttons: button,
                    ..Default::default()
                }),
                None,
                None,
                None,
            ];
            step_all(&mut filter, &mut pads, t0, |b, c| menu.poll(b, c));
            assert_eq!(pads[0].unwrap().buttons, 0, "{name}: held back during window");

            let mut pads = [Some(Pad::default()), None, None, None];
            step_all(
                &mut filter,
                &mut pads,
                t0 + Duration::from_millis(30),
                |b, c| menu.poll(b, c),
            );
            assert_eq!(
                pads[0].unwrap().buttons,
                button,
                "{name}: quick tap replayed on release"
            );

            let mut pads = [Some(Pad::default()), None, None, None];
            step_all(
                &mut filter,
                &mut pads,
                t0 + Duration::from_millis(90),
                |b, c| menu.poll(b, c),
            );
            assert_eq!(pads[0].unwrap().buttons, 0, "{name}: replay ends cleanly");

            // Holding past the chord window passes through continuously.
            let t1 = t0 + Duration::from_millis(200);
            let mut pads = [
                Some(Pad {
                    buttons: button,
                    ..Default::default()
                }),
                None,
                None,
                None,
            ];
            step_all(&mut filter, &mut pads, t1, |b, c| menu.poll(b, c));
            assert_eq!(pads[0].unwrap().buttons, 0, "{name}: hold suppressed initially");

            let mut pads = [
                Some(Pad {
                    buttons: button,
                    ..Default::default()
                }),
                None,
                None,
                None,
            ];
            step_all(
                &mut filter,
                &mut pads,
                t1 + MOD_MENU_CHORD_WINDOW,
                |b, c| menu.poll(b, c),
            );
            assert_eq!(
                pads[0].unwrap().buttons,
                button,
                "{name}: hold passes through after window"
            );
            assert!(!menu.open, "{name}: never opened menu");
        }
    }

    #[test]
    fn closing_by_chord_or_b_latches_held_buttons_until_released() {
        for (name, close_buttons, linger) in [
            ("chord release stagger", PAD_DPAD_DOWN | PAD_Y, PAD_Y),
            ("b close held", PAD_B, PAD_B),
        ] {
            let mut filter = ModMenuPadFilter::default();
            let mut menu = FakeMenu {
                open: true,
                ..Default::default()
            };
            let t0 = Instant::now();

            // Prime filter in open state.
            let mut pads = [Some(Pad::default()), None, None, None];
            step_all(&mut filter, &mut pads, t0, |b, c| menu.poll(b, c));
            assert!(menu.open);

            // Close the menu: close buttons must not leak on close poll.
            let mut pads = [Some(full_pad(close_buttons)), None, None, None];
            step_all(
                &mut filter,
                &mut pads,
                t0 + Duration::from_millis(16),
                |b, c| menu.poll(b, c),
            );
            assert!(!menu.open, "{name}: menu closed");
            assert_eq!(pads[0].unwrap().buttons, 0, "{name}: close poll does not leak");

            // Lingering button stays suppressed.
            let mut pads = [
                Some(Pad {
                    buttons: linger,
                    ..Default::default()
                }),
                None,
                None,
                None,
            ];
            step_all(
                &mut filter,
                &mut pads,
                t0 + Duration::from_millis(120),
                |b, c| menu.poll(b, c),
            );
            assert_eq!(
                pads[0].unwrap().buttons,
                0,
                "{name}: lingering button stays latched"
            );

            // Once released, a fresh press passes through again.
            let mut pads = [Some(Pad::default()), None, None, None];
            step_all(
                &mut filter,
                &mut pads,
                t0 + Duration::from_millis(140),
                |b, c| menu.poll(b, c),
            );
            let mut pads = [
                Some(Pad {
                    buttons: PAD_A,
                    ..Default::default()
                }),
                None,
                None,
                None,
            ];
            step_all(
                &mut filter,
                &mut pads,
                t0 + Duration::from_millis(160),
                |b, c| menu.poll(b, c),
            );
            assert_eq!(
                pads[0].unwrap().buttons,
                PAD_A,
                "{name}: fresh press works after release"
            );
        }
    }

    #[test]
    fn noclip_keeps_movement_while_open_without_leaking_it_to_the_title() {
        for open in [false, true] {
            let mut filter = ModMenuPadFilter::default();
            let mut pad = full_pad(PAD_RIGHT_SHOULDER);
            let (mask, ()) = filter.apply_slot(0, true, true, &mut pad, Instant::now(), |_, _| {
                (shown(open), ())
            });
            let motion = filter.noclip_input();
            assert!((motion.forward - 0.7647059).abs() < 0.00001, "open={open}");
            assert!((motion.right + 0.5294118).abs() < 0.00001, "open={open}");
            assert!((motion.up + 0.2631579).abs() < 0.00001, "open={open}");
            assert!(motion.fast, "open={open}");
            assert_eq!(
                [pad.left_x, pad.left_y, pad.left_trigger, pad.right_trigger],
                [0.0; 4]
            );
            assert_eq!(pad.buttons & PAD_RIGHT_SHOULDER, 0);
            assert_ne!(mask & PAD_RIGHT_SHOULDER, 0);
            assert_eq!([pad.right_x, pad.right_y], [0.4, -0.25], "camera stays live");
        }

        // Noclip off, or the pad unplugged, leaves no movement behind.
        let mut filter = ModMenuPadFilter::default();
        let mut pad = full_pad(PAD_RIGHT_SHOULDER);
        filter.apply_slot(0, true, false, &mut pad, Instant::now(), |_, _| {
            (shown(false), ())
        });
        assert_eq!(filter.noclip_input(), NoclipInput::default());
        assert_eq!(pad, full_pad(PAD_RIGHT_SHOULDER), "the title keeps the pad");
        filter.apply_slot(1, true, true, &mut full_pad(0), Instant::now(), |_, _| (shown(false), ()));
        filter.apply_slot(1, false, true, &mut Pad::default(), Instant::now(), |_, _| {
            (shown(false), ())
        });
        assert_eq!(filter.noclip_input(), NoclipInput::default());
    }

    #[test]
    fn split_pads_do_not_form_a_chord_and_closing_latches_all_connected_slots() {
        let mut filter = ModMenuPadFilter::default();
        let mut menu = FakeMenu::default();
        let t0 = Instant::now();

        let mut pads = [
            Some(Pad {
                buttons: PAD_DPAD_DOWN,
                ..Default::default()
            }),
            Some(Pad {
                buttons: PAD_Y,
                ..Default::default()
            }),
            None,
            None,
        ];
        step_all(&mut filter, &mut pads, t0, |b, c| menu.poll(b, c));
        assert!(
            !menu.open,
            "buttons on two different pads must not form a chord"
        );

        // Open on slot 0, then close on slot 0 while slot 1 holds A: both slots latch cleanly.
        let mut pads = [
            Some(full_pad(PAD_DPAD_DOWN | PAD_Y)),
            Some(full_pad(PAD_A)),
            None,
            None,
        ];
        step_all(
            &mut filter,
            &mut pads,
            t0 + Duration::from_millis(20),
            |b, c| menu.poll(b, c),
        );
        assert!(menu.open);
        assert_eq!(pads[0].unwrap().buttons, 0);
        assert_eq!(pads[1].unwrap().buttons, 0);

        let mut pads = [Some(full_pad(PAD_B)), Some(full_pad(PAD_A)), None, None];
        step_all(
            &mut filter,
            &mut pads,
            t0 + Duration::from_millis(40),
            |b, c| menu.poll(b, c),
        );
        assert!(!menu.open);
        assert_eq!(pads[0].unwrap().buttons, 0);
        assert_eq!(pads[1].unwrap().buttons, 0, "slot 1 also latches on close");
    }
}
