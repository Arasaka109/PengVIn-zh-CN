//! Regression tests for the 2026-12-13 UI bug hunt: search focus owns the editing keys, a tab switch resets the focus
//! zone, a search that matches nothing in the chosen category keeps the category, a changed search starts at the first
//! card, and the model browser's list returns to its top when a filter changes.

mod common;
use common::*;

use cac_core::{Catalog, Gender};
use cac_ui::app::{Hit, Key};

const CATALOG: &str = "\
1\tU\tShirts\tAlpha Hat\n\
2\tU\tShirts\tBeta Hat\tRed\n\
3\tU\tShirts\tBeta Hat\tBlue\n\
8\tU\tShirts\tGamma Hat\n\
5\tF\tShoes\tBoot\n\
6\tU\tJackets & Coats\tDenim Jacket\n\
7\tU\tHairstyles\tBob\n";

fn rig() -> Rig {
    let mut app = start_app(Catalog::from_tsv(CATALOG).unwrap(), &[6], Gender::Female);
    app.choose_all_chip();
    Rig::on(app, 960, 540)
}

#[test]
fn editing_keys_do_nothing_while_the_search_box_is_focused() {
    let mut r = rig();
    r.idle(96);
    r.key(Key::Search);
    r.step(|i| i.typed = "hat".into());
    r.idle(48);
    let n = r.app.result_count();
    assert!(n > 0);
    for k in [Key::TabNext, Key::TabPrev, Key::Reset, Key::ClearKind, Key::Undo, Key::Redo, Key::Save, Key::Wear, Key::CatNext, Key::Fits] {
        r.key(k);
        r.idle(32);
        assert_eq!(r.app.result_count(), n, "{k:?} acted while typing");
    }
    // Accept leaves the box; Tab then switches the tab (the search is cleared with it)
    r.key(Key::Accept);
    r.key(Key::TabNext);
    r.key(Key::Accept);
    r.idle(48);
    assert_ne!(r.app.result_count(), n);
}

#[test]
fn a_tab_switch_returns_the_focus_to_the_grid() {
    let mut r = rig();
    r.idle(96);
    r.key(Key::Categories);
    assert!(matches!(r.app.cursor(), Hit::Chip(_)));
    r.key(Key::TabNext);
    r.key(Key::Accept);
    r.idle(48);
    assert!(matches!(r.app.cursor(), Hit::Card(_)));
}

#[test]
fn a_search_with_no_match_in_the_chosen_category_keeps_the_category() {
    let mut r = rig();
    r.idle(96);
    r.app.set_category(Some("Shirts".into()));
    r.idle(48);
    r.key(Key::Search);
    r.step(|i| i.typed = "boot".into());
    r.idle(48);
    assert_eq!(r.app.result_count(), 1, "the search falls back to every category");
    assert_eq!(r.app.current_category(), Some("Shirts"), "the chosen chip is kept");
    for _ in 0..4 {
        r.key(Key::Backspace);
    }
    r.idle(48);
    assert_eq!(r.app.result_count(), 6, "clearing the search brings the chosen category back (3 cards, its None / Default and Random)");
}

#[test]
fn a_changed_search_starts_at_the_first_card() {
    let mut r = rig();
    r.idle(96);
    r.key(Key::Right);
    r.key(Key::Right);
    assert!(r.app.focus_index() > 0);
    r.key(Key::Search);
    r.step(|i| i.typed = "o".into());
    r.idle(48);
    assert_eq!(r.app.focus_index(), 0);
}

#[test]
fn the_tab_keys_highlight_a_tab_and_accept_opens_it() {
    let mut r = rig();
    r.idle(96);
    let start = r.app.tab;
    r.key(Key::TabNext);
    let picked = r.app.rail_pick().expect("Tab highlights a tab");
    assert_ne!(picked, start);
    assert_eq!(r.app.tab, start, "the highlight alone opens nothing");
    r.key(Key::Down);
    let next = r.app.rail_pick().expect("Down moves the highlight");
    assert_ne!(next, picked);
    r.key(Key::Back);
    assert_eq!(r.app.rail_pick(), None, "B drops the highlight");
    assert_eq!(r.app.tab, start);
    r.key(Key::TabNext);
    r.key(Key::Accept);
    assert_eq!(r.app.tab, picked, "A opens the highlighted tab");
    assert_eq!(r.app.rail_pick(), None);
}
