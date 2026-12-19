//! The studio panel wired into App (UI-SPEC 10b, 10c, 11): drawing in the slot, mouse / wheel / keyboard / pad
//! routing, the action queue and persistence of the selection.

mod common;
use common::*;

use cac_core::{Catalog, Environment, Gender};
use cac_ui::app::{Hit, FocusTarget, Key};
use cac_core::StudioSample;
use cac_ui::studio_host::StudioHost;
use cac_ui::studio_panel::{PanelAction, Target};
use cac_core::TryOnStatus as S;

fn rig() -> Rig {
    let mut r = Rig::on(start_app(Catalog::from_tsv(CLOTHES).unwrap(), &[6], Gender::Female), 1920, 1080);
    r.step(|_| {});
    r
}

impl Rig {
    fn keys(&mut self, ks: &[Key], pad: bool) {
        let ks = ks.to_vec();
        self.step(move |i| {
            i.keys = ks.clone();
            i.pad = pad;
        });
    }
    fn open(&mut self) {
        self.connect(calm());
        self.app.set_studio_panel_open(true);
        self.step(|_| {});
    }

    fn connect(&mut self, gate: cac_core::GateInfo) {
        let sample = StudioSample { gate, clock_readable: true };
        StudioHost::new().tick(&mut self.app, Some(&sample));
        self.step(|_| {});
    }

    fn click_target(&mut self, t: Target) {
        let p = self.app.pos(Hit::Studio(t)).unwrap_or_else(|| panic!("no rect for {t:?}"));
        self.click_at(p);
    }
}

#[test]
fn closed_by_default_draws_nothing_extra_and_queues_nothing() {
    let mut r = rig();
    assert!(!r.app.studio_panel_open());
    assert!(r.app.take_panel_actions().is_empty());
    r.step(|_| {});
    let closed = canvas_hash(&r.cv);
    r.app.set_studio_panel_open(true);
    r.step(|_| {});
    assert_ne!(canvas_hash(&r.cv), closed, "the panel is drawn in the slot");
    assert!(r.app.pos(Hit::Studio(Target::Primary)).is_some());
    r.app.set_studio_panel_open(false);
    r.step(|_| {});
    assert_eq!(canvas_hash(&r.cv), closed, "closing restores the screen");
    assert!(r.app.pos(Hit::Studio(Target::Primary)).is_none());
}

#[test]
fn locked_card_click_selects_nothing() {
    let mut r = rig();
    r.open();
    r.click_target(Target::Card(Environment::DogIsland));
    assert!(r.app.take_panel_actions().is_empty());
    assert_eq!(r.app.selected_environment(), Environment::CurrentLocation);
}

#[test]
fn the_wheel_brings_the_entry_button_into_reach() {
    let mut r = Rig::on(start_app(Catalog::from_tsv(CLOTHES).unwrap(), &[6], Gender::Female), 1280, 720);
    r.app.ui_scale_auto = false;
    r.app.ui_scale = 1.5;
    r.open();
    let a = r.app.studio_panel_area();
    let s = r.app.scale();
    let bottom = a.bottom() * s;
    assert!(r.app.pos(Hit::Studio(Target::Primary)).unwrap().1 > bottom);
    r.mouse = Some(((a.x + a.w / 2.0) * s, (a.y + a.h / 2.0) * s));
    r.step(|i| i.wheel = 1.0);
    assert!(r.app.pos(Hit::Studio(Target::Primary)).unwrap().1 < bottom);
    r.click_target(Target::Primary);
    assert_eq!(r.app.take_panel_actions(), vec![PanelAction::Enter]);
}

// ---- keyboard and pad ---------------------------------------------------------------------------------------------

#[test]
fn keyboard_and_pad_drive_the_panel_when_it_is_the_focus_target() {
    for pad in [false, true] {
        let mut r = rig();
        r.open();
        assert_eq!(r.app.focus_target(), FocusTarget::Panel);
        let browser_focus = r.app.focus_index();
        r.keys(&[Key::Down], pad);
        assert_eq!(r.app.focus_index(), browser_focus, "the browser did not move");
        assert_eq!(r.app.panel_focus(), Target::Primary);
        for env in [Environment::DressingRoom, Environment::DogIsland, Environment::CharacterStudio, Environment::FloatingPlatform] {
            r.keys(&[Key::Down], pad);
            assert_eq!(r.app.panel_focus(), Target::Card(env));
            r.keys(&[Key::Accept], pad);
            assert_eq!(r.app.selected_environment(), Environment::CurrentLocation);
            assert!(r.app.take_panel_actions().is_empty());
        }
        r.keys(&[Key::Down, Key::Down, Key::Accept], pad);
        assert_eq!(r.app.take_panel_actions(), vec![PanelAction::Enter]);
    }
}

#[test]
fn focus_key_cycles_panel_and_browser() {
    let mut r = rig();
    r.step(|_| {});
    assert_eq!(r.app.focus_target(), FocusTarget::Browser);
    r.app.set_studio_panel_open(true);
    assert_eq!(r.app.focus_target(), FocusTarget::Panel);
    r.keys(&[Key::StudioFocus], false);
    assert_eq!(r.app.focus_target(), FocusTarget::Browser);
    r.keys(&[Key::StudioFocus], false);
    assert_eq!(r.app.focus_target(), FocusTarget::Panel);
    let mut q = rig();
    q.keys(&[Key::StudioFocus], false);
    assert_eq!(q.app.focus_target(), FocusTarget::Browser);
    // a click outside the panel returns the focus to the browser
    r.mouse = Some((r.app.pos(Hit::Tab(cac_ui::app::Tab::Hair)).unwrap().0, r.app.pos(Hit::Tab(cac_ui::app::Tab::Hair)).unwrap().1));
    r.step(|i| i.click = true);
    assert_eq!(r.app.focus_target(), FocusTarget::Browser);
}

// ---- BRIDGE: Back with the panel focused never reaches the browser; docking ----------------------------------------------

fn trial_rig() -> Rig {
    let mut r = Rig::on(start_app(Catalog::from_tsv("1\tU\tHats & Caps\tAlpha Hat\n6\tU\tJackets & Coats\tDenim Jacket\n").unwrap(), &[6], Gender::Female), 1920, 1080);
    r.idle(160);
    r
}

fn start_trial(r: &mut Rig) {
    // keyboard focus on a card tries the piece on (no pointer involved)
    r.keys(&[Key::Right], true);
    r.idle(960);
    assert!(matches!(r.app.status_view().status, S::Previewing(_) | S::Loading(_)), "a trial is running: {:?}", r.app.status_view().status);
}

#[test]
fn back_in_the_focused_panel_never_discards_the_try_on_preview() {
    let mut r = trial_rig();
    start_trial(&mut r);
    r.app.set_studio_panel_open(true);
    r.idle(48);
    assert_eq!(r.app.focus_target(), FocusTarget::Panel);
    let before = r.app.status_view().status.clone();
    // move the panel focus off the chosen environment, then Back: a step back inside the panel, trial untouched
    r.keys(&[Key::Down, Key::Down, Key::Down, Key::Down, Key::Down], false);
    assert_ne!(r.app.panel_focus(), Target::Card(r.app.selected_environment()));
    r.keys(&[Key::Back], false);
    r.idle(480);
    assert!(r.app.studio_panel_open(), "the first Back stepped back inside the panel");
    assert_eq!(r.app.panel_focus(), Target::Card(r.app.selected_environment()));
    assert_eq!(r.app.status_view().status, before, "the trial survived");
    // Back with nowhere left to go closes the panel, and still does not reach the browser Back
    r.keys(&[Key::Back], false);
    r.idle(480);
    assert!(!r.app.studio_panel_open());
    assert_eq!(r.app.focus_target(), FocusTarget::Browser);
    assert_eq!(r.app.status_view().status, before, "closing the panel did not discard the preview");
    assert!(r.app.take_panel_actions().is_empty(), "Back queues no action");
    // now the browser has the focus again: its own Back is the one that discards
    r.keys(&[Key::Back], false);
    r.idle(960);
    assert_eq!(r.app.status_view().status, S::Idle, "the browser Back still works for the browser");
}

#[test]
fn back_works_the_same_on_a_pad() {
    let mut r = trial_rig();
    start_trial(&mut r);
    let before = r.app.status_view().status.clone();
    r.open();
    r.keys(&[Key::Back], true);
    r.idle(320);
    assert!(!r.app.studio_panel_open());
    assert_eq!(r.app.status_view().status, before);
}

#[test]
fn the_entry_button_accepts_input_only_after_the_gate_clears() {
    let mut r = rig();
    r.open();
    for gate in [cac_core::GateInfo::default(), cac_core::GateInfo { in_vehicle: Some(true), ..calm() }] {
        r.connect(gate);
        r.click_target(Target::Primary);
        r.keys(&[Key::Accept], true);
        assert!(r.app.take_panel_actions().is_empty());
    }
    r.connect(calm());
    r.click_target(Target::Primary);
    assert_eq!(r.app.take_panel_actions(), vec![PanelAction::Enter]);
}

#[test]
fn the_stage_centre_column_stays_unobstructed_at_16_9_and_21_9() {
    for (w, h) in [(1920u32, 1080u32), (2560, 1080), (3440, 1440)] {
        let mut r = Rig::on(start_app(Catalog::from_tsv(CLOTHES).unwrap(), &[6], Gender::Female), w, h);
        r.app.overlay = true;
        r.idle(80);
        r.open();
        let area = r.app.studio_panel_area();
        let s = r.app.scale();
        let w_design = w as f32 / s;
        // ultrawide screens keep the shell in a centred 16:9 span (commit 5e892e3b3); the stage is inside it
        let (sx, sw) = cac_ui::theme::shell_bounds(w_design, h as f32 / s);
        let (rail, tabs_w) = (r.app.geo().rail.w, r.app.geo().panel.w);
        let centre_l = sx + rail;
        let centre_r = sx + sw - tabs_w;
        // the docked panel sits at the right of the stage and never reaches the middle column
        let mid = (centre_l + centre_r) / 2.0;
        assert!(area.x >= mid + (centre_r - centre_l) * 0.15, "{w}x{h}: panel starts at {} but the middle is {mid}", area.x);
        assert!(area.right() <= sx + sw + 0.5);
        // pixel check: in the overlay the stage is transparent, and with the panel open the middle column still is
        let (cx0, cx1) = (mid - (centre_r - centre_l) * 0.15, mid + (centre_r - centre_l) * 0.15);
        let (y0, y1) = (cac_ui::theme::TOP_BAR_H + 200.0, h as f32 / s - 300.0);
        let mut opaque = 0usize;
        let mut total = 0usize;
        for py in ((y0 * s) as u32..(y1 * s) as u32).step_by(7) {
            for px in ((cx0 * s) as u32..(cx1 * s) as u32).step_by(7) {
                total += 1;
                if r.cv.px[((py * w + px) * 4 + 3) as usize] != 0 {
                    opaque += 1;
                }
            }
        }
        assert!(total > 100);
        assert_eq!(opaque, 0, "{w}x{h}: {opaque} of {total} sampled pixels in the character's column are covered");
    }
}

fn tab_click(r: &mut Rig, t: cac_ui::app::Tab) {
    let p = r.app.pos(Hit::Tab(t)).unwrap();
    r.mouse = Some(p);
    r.step(|i| i.click = true);
    r.mouse = None;
    r.step(|_| {});
}

#[test]
fn while_the_panel_has_the_focus_the_hidden_wardrobe_gets_no_key() {
    let keys = [
        Key::Left,
        Key::Right,
        Key::Save,
        Key::Undo,
        Key::Redo,
        Key::Reset,
        Key::TabNext,
        Key::TabPrev,
        Key::Fits,
        Key::VarNext,
        Key::VarPrev,
        Key::CatNext,
        Key::CatPrev,
        Key::Search,
        Key::Backspace,
    ];
    // control: with the panel closed these keys DO act (Save / Undo / Reset leave a note)
    for k in [Key::Save, Key::Undo, Key::Reset] {
        let mut c = rig();
        c.keys(&[k], true);
        assert!(c.app.note_text().is_some(), "{k:?} acts with the panel closed");
    }
    for pad in [false, true] {
        for k in keys {
            let mut r = rig();
            r.open();
            assert_eq!(r.app.focus_target(), FocusTarget::Panel);
            let (tab, idx) = (r.app.tab, r.app.focus_index());
            r.keys(&[k], pad);
            r.idle(32);
            assert!(r.app.note_text().is_none(), "{k:?}: the hidden wardrobe acted ({:?})", r.app.note_text());
            assert_eq!((r.app.tab, r.app.focus_index()), (tab, idx), "{k:?}: the hidden wardrobe moved");
            assert!(r.app.take_panel_actions().is_empty(), "{k:?}: no panel action either");
            assert!(r.app.studio_panel_open() && r.app.focus_target() == FocusTarget::Panel);
        }
    }
}

#[test]
fn pad_a_and_back_after_a_mouse_click_on_a_tab_touch_neither_the_covered_cards_nor_back() {
    let mut r = trial_rig();
    start_trial(&mut r);
    let before = r.app.status_view().status.clone();
    r.app.set_studio_panel_open(true);
    r.idle(48);
    tab_click(&mut r, cac_ui::app::Tab::Clothing);
    assert_eq!(r.app.focus_target(), FocusTarget::Browser, "the click moved the focus off the panel");
    let idx = r.app.focus_index();
    r.keys(&[Key::Accept], true);
    r.keys(&[Key::Right, Key::Down], true);
    r.keys(&[Key::Back], true);
    r.idle(640);
    assert_eq!(r.app.focus_index(), idx, "no card focus moved");
    assert_eq!(r.app.status_view().status, before, "no try-on started, committed or discarded");
    assert!(r.app.take_panel_actions().is_empty());
    assert!(r.app.studio_panel_open(), "the first Back only returned the focus to the panel");
    assert_eq!(r.app.focus_target(), FocusTarget::Panel);
}

#[test]
fn a_right_click_is_the_panels_back_and_closes_it_when_nothing_is_pending() {
    let mut r = trial_rig();
    start_trial(&mut r);
    let before = r.app.status_view().status.clone();
    r.open();
    r.mouse = r.app.pos(Hit::Studio(Target::Primary));
    let right = |r: &mut Rig| {
        r.step(|i| {
            i.right_click = true;
            i.pad = true;
        });
        r.mouse = None;
        r.idle(480);
    };
    // move the panel focus off the chosen environment: the first right click is a step back inside the panel
    r.keys(&[Key::Down, Key::Down, Key::Down], true);
    assert_ne!(r.app.panel_focus(), Target::Card(r.app.selected_environment()));
    right(&mut r);
    assert!(r.app.studio_panel_open(), "the first Back stepped the focus back to the chosen environment");
    assert_eq!(r.app.panel_focus(), Target::Card(r.app.selected_environment()));
    assert_eq!(r.app.status_view().status, before);
    r.mouse = Some(r.app.pos(Hit::Tab(cac_ui::app::Tab::Hair)).unwrap());
    right(&mut r);
    assert!(!r.app.studio_panel_open(), "nothing is pending, so the last step closes the panel");
    assert_eq!(r.app.status_view().status, before);
    r.mouse = Some(r.app.pos(Hit::Tab(cac_ui::app::Tab::Hair)).unwrap());
    right(&mut r);
    r.idle(960);
    assert_eq!(r.app.status_view().status, S::Idle);
}

#[test]
fn the_model_browser_and_its_confirm_card_keep_taking_the_right_click_as_back_never_a_try_on_discard() {
    let mut r = trial_rig();
    start_trial(&mut r);
    let before = r.app.status_view().status.clone();
    r.app.set_model_browser_open(true);
    r.idle(48);
    r.mouse = Some(r.app.stage_point());
    r.step(|i| {
        i.right_click = true;
        i.pad = true;
    });
    r.mouse = None;
    r.idle(640);
    assert!(!r.app.model_browser_open(), "the right click closed the browser");
    assert_eq!(r.app.status_view().status, before, "and did not discard the preview");
}

#[test]
fn opening_the_panel_and_pressing_accept_never_queues_enter() {
    for pad in [false, true] {
        let mut r = rig();
        r.open();
        assert_eq!(r.app.panel_focus(), Target::Card(Environment::CurrentLocation));
        r.keys(&[Key::Accept], pad);
        assert!(r.app.take_panel_actions().is_empty(), "Accept on the chosen card only selects it");
        r.keys(&[Key::Accept, Key::Accept], pad);
        assert!(r.app.take_panel_actions().is_empty());
        // a click on the chosen card does not enter either
        r.click_target(Target::Card(Environment::CurrentLocation));
        assert!(r.app.take_panel_actions().is_empty());
        // Enter comes only from the primary button
        r.click_target(Target::Primary);
        assert_eq!(r.app.take_panel_actions(), vec![PanelAction::Enter]);
    }
}

#[test]
fn the_dock_and_panel_hold_together_at_4_3_1_1_and_portrait() {
    for (w, h) in [(1440u32, 1080u32), (1080, 1080), (1080, 1920), (800, 600)] {
        let mut r = Rig::on(start_app(Catalog::from_tsv(CLOTHES).unwrap(), &[6], Gender::Female), w, h);
        r.idle(48);
        r.open();
        r.idle(48);
        // the window's width in design units (theme::fit: a narrow window gets a smaller scale, never overlapping columns)
        let w_design = r.app.fit(w, h).1;
        let a = r.app.studio_panel_area();
        assert!(a.w > 0.0 && a.h > 0.0 && a.x >= 0.0 && a.right() <= w_design + 0.5, "{w}x{h}: dock {a:?} in {w_design}");
        assert!(a.w <= cac_ui::theme::PANEL_W + w_design / 3.0, "{w}x{h}: dock {} is not wider than the panel plus a third of the stage", a.w);
        if w_design < cac_ui::theme::RAIL_W + cac_ui::theme::PANEL_W {
            assert!(a.w <= cac_ui::theme::PANEL_W + 0.5, "{w}x{h}: no stage left, so the dock is the panel alone");
        }
        r.keys(&[Key::Down], true);
        let button = r.app.pos(Hit::Studio(Target::Primary)).unwrap();
        assert!(button.0 > 0.0 && button.0 < w as f32 && button.1 > 0.0 && button.1 < h as f32, "{w}x{h}: {button:?}");
        r.click_at(button);
        assert_eq!(r.app.take_panel_actions(), vec![PanelAction::Enter], "{w}x{h}");
    }
}
