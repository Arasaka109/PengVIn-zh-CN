//! Independent review of the inline variation strip (BI-inline-review). Written by the reviewer, not the builder.
//! Tests marked `// DEFECT:` assert the behaviour a user would expect; each demonstrated a finding in
//! findings/BI-inline-review.md and failed when written. All of them pass since the fix set of 2026-12-09 (see the
//! report's "Resolution" section): they stay as regression tests. Tests marked `// OK:` pin behaviour that was checked
//! and is right.
//! Embedded font: these never skip.

mod common;
use common::*;

use std::sync::Arc;
use cac_core::{BaseTable, Catalog, Gender, Piece, TryOnStatus as S};
use cac_ui::app::{Hit, Key};
use cac_ui::canvas::Canvas;
use cac_ui::mock::MockBackend;

const FIX_CAT: &str = include_str!("../../core/tests/fixtures/basemesh-catalog.tsv");
const FIX_TABLE: &str = include_str!("../../core/tests/fixtures/basemesh.tsv");

fn tees(n: u32) -> String {
    let mut s = String::new();
    for k in 0..n {
        s.push_str(&format!("{:x}\tU\tShirts\tTee {k:02}\tRed\n{:x}\tU\tShirts\tTee {k:02}\tBlue\n", 0x200 + 2 * k, 0x201 + 2 * k));
    }
    s
}

fn rainbow() -> String {
    let mut s = String::new();
    for i in 1..=15u32 {
        s.push_str(&format!("{:x}\tU\tShirts\tRainbow Tee\tColour {i}\n", 0x500 + i));
    }
    s.push_str(&tees(12));
    s
}

fn rig_cat(cat: Catalog, start: &[u32], slow: bool, w: u32, h: u32) -> Rig {
    let mut b = MockBackend::new(Arc::new(cat), start, Gender::Female);
    b.slow = slow;
    let app = start_app_with(b, Gender::Female);
    let mut r = Rig::on(app, w, h);
    r.idle(100);
    // the tab opens on its first chip; these tests browse All (the last chip)
    r.mouse = r.app.pos(r.app.chip_named("All"));
    r.idle(50);
    r.click();
    r.idle(100);
    r.mouse = None;
    r.idle(50);
    r
}

fn rig(cat: &str, start: &[u32], slow: bool, w: u32, h: u32) -> Rig {
    rig_cat(Catalog::from_tsv(cat).unwrap(), start, slow, w, h)
}

fn rig_fixture(w: u32, h: u32) -> Rig {
    let mut c = Catalog::from_tsv(FIX_CAT).unwrap();
    c.set_bases(BaseTable::from_tsv(FIX_TABLE).unwrap());
    rig_cat(c, &[], false, w, h)
}

impl Rig {
    fn on_card(&mut self, idx: usize) {
        self.idle(16);
        self.mouse = Some(self.app.pos(Hit::Card(idx)).unwrap_or_else(|| panic!("card {idx} not visible")));
        self.idle(16);
    }
    /// Pointer onto card `idx`, click, and 100 ms.
    fn open(&mut self, idx: usize) {
        self.on_card(idx);
        self.click();
        self.idle(100);
    }
    fn on_swatch(&mut self, v: usize) {
        self.mouse = Some(self.app.pos(Hit::Swatch(v)).unwrap_or_else(|| panic!("swatch {v} not laid out")));
    }
    fn worn(&self) -> Vec<u32> {
        let mut v: Vec<u32> = self.app.status_view().committed.outfit.pieces().iter().map(|p| p.item).filter(|i| *i < 0xB0D1_0000).collect();
        v.sort();
        v
    }
    /// Canvas pixels per design unit.
    fn k(&self) -> f32 {
        let c = (0..self.app.result_count()).find_map(|i| self.app.card_rect(i)).expect("a visible card");
        c.h / self.app.geo().card_h
    }
    fn to_grid(&mut self) {
        for _ in 0..12 {
            if matches!(self.app.cursor(), Hit::Card(_)) {
                return;
            }
            self.key(Key::Down);
        }
        assert!(matches!(self.app.cursor(), Hit::Card(_)));
    }
}

fn focus_ok(r: &Rig) {
    let n = r.app.result_count();
    assert!(n == 0 || r.app.focus_index() < n, "focus {} outside {n} results", r.app.focus_index());
    if matches!(r.app.cursor(), Hit::Swatch(_) | Hit::Style(_) | Hit::StripZones) {
        assert!(r.app.geo_has_strip(), "zone Variants with no strip drawn: focus is on nothing");
    }
}

// ---------------------------------------------------------------- rapid switching, scrolling, layout changes

// OK: five clicks on five different cards in consecutive frames (no settle time) end with exactly one strip, on the
// last card, with the focus on it and no panic.
#[test]
fn rapid_clicks_across_cards_settle_on_the_last_one() {
    let mut r = rig(&tees(12), &[], true, 1920, 1080);
    r.on_card(0);
    r.click();
    for idx in [4, 1, 5, 2, 3] {
        // aim at where the card is right now (the layout moves under every click)
        r.mouse = r.app.pos(Hit::Card(idx));
        if r.mouse.is_none() {
            continue;
        }
        r.click();
    }
    r.idle(800);
    let open = r.app.strip_card().expect("a strip is open");
    assert!(r.app.geo_has_strip());
    assert_eq!(r.app.focus_index(), open, "the focus follows the open card");
    focus_ok(&r);
    let g = r.app.geo();
    assert!(g.swatches.len() == 2, "only the open card's two colours are laid out");
}

#[test]
fn clicking_a_card_while_the_scroll_still_glides_ends_with_the_card_in_view() {
    let mut r = rig(&tees(24), &[], false, 1920, 1080);
    r.on_card(0);
    r.step(|i| i.wheel = 4.0);
    r.idle(32);
    let idx = (0..r.app.result_count()).find(|&i| r.app.card_rect(i).is_some_and(|c| c.y > r.app.geo().grid.y * r.k() + 40.0)).unwrap();
    r.mouse = r.app.pos(Hit::Card(idx));
    r.click();
    r.idle(900);
    assert_eq!(r.app.strip_card(), Some(idx));
    let s = r.app.geo().strip.expect("strip open");
    let g = r.app.geo().grid;
    assert!(s.bottom() > g.y && s.y < g.bottom(), "the strip ended outside the grid: {s:?} grid {g:?}");
}

// DEFECT (UX, design question: the same happens with no strip open; pointer safety brief asks for it after wheel
// scrolling): after a wheel notch with a strip open and a still pointer, a different card slides
// under the pointer and is tried on (hover_hold is only armed by open/close/switch, not by the wheel). The trial the
// user was looking at is replaced by one they never pointed at.
#[test]
fn wheel_scroll_with_a_strip_open_does_not_try_on_the_card_that_slides_under_the_pointer() {
    let mut r = rig(&tees(24), &[], false, 1920, 1080);
    r.open(0);
    r.on_swatch(1);
    r.idle(500);
    assert_eq!(r.status(), S::Previewing(Piece::new(0x201)));
    // park the pointer on the swatch row; scroll the grid by a few notches
    for _ in 0..3 {
        r.step(|i| i.wheel = 1.0);
        r.idle(300);
    }
    r.idle(600);
    let ok = matches!(r.status(), S::Previewing(p) if p.item == 0x201);
    assert!(ok, "after wheel scrolling under a still pointer the trial changed to {:?}", r.status());
}

// OK: a swatch straddling the grid's lower edge is hit only inside the grid (the strip is clipped with the grid).
// (12-10 r17o: the strip lost its caption, so the straddle needs only 4 units below the edge; the probe is at +3)
#[test]
fn a_partly_scrolled_out_swatch_is_not_hit_in_its_clipped_part() {
    let mut r = rig(&rainbow(), &[], false, 1280, 720);
    // 1.8 (was 1.6): the compact layout (owner 12-11) fits the whole strip at 1.6, so nothing straddled the edge
    r.app.ui_scale = 1.8;
    r.idle(100);
    r.open(0);
    let mut found = None;
    for _ in 0..80 {
        let g = r.app.geo();
        if let Some((v, sr)) = g.swatches.iter().find(|(_, s)| s.y + 8.0 < g.grid.bottom() && s.bottom() > g.grid.bottom() + 4.0) {
            found = Some((*v, *sr, g.grid.bottom()));
            break;
        }
        r.mouse = Some((10.0, 10.0));
        r.step(|i| i.wheel = 0.1);
        r.idle(120);
    }
    let (v, sr, gb) = found.expect("a straddling swatch while scrolling");
    let k = r.k();
    let item = 0x500 + 1 + v as u32;
    // the clipped part (below the grid, in the panel padding): nothing is tried on
    r.mouse = Some(((sr.x + sr.w / 2.0) * k, (gb + 3.0) * k));
    r.idle(700);
    assert!(!matches!(r.status(), S::Previewing(p) if p.item == item), "clipped part tried the swatch on");
    // the visible part: it is
    r.mouse = Some(((sr.x + sr.w / 2.0) * k, (gb - 3.0) * k));
    r.idle(700);
    assert!(matches!(r.status(), S::Previewing(p) if p.item == item), "visible part of a straddling swatch must try it on, got {:?}", r.status());
}

// OK: raising ui_scale to 1.6 and lowering it to 0.8, and resizing the canvas, while a strip is open keeps one strip,
// inside the panel.
#[test]
fn ui_scale_and_canvas_changes_while_open_keep_the_strip_in_the_panel() {
    let mut r = rig(&rainbow(), &[], false, 1280, 720);
    r.open(0);
    for (w, h, s) in [(1280, 720, 1.6f32), (1280, 720, 0.8), (1280, 720, 1.25), (1280, 720, 1.0), (1024, 768, 1.0), (1920, 1080, 1.0)] {
        r.cv = Canvas::new(w, h);
        r.app.ui_scale = s;
        r.idle(400);
        assert!(r.app.geo_has_strip(), "{w}x{h} scale {s}");
        assert!(r.app.strip_inside_panel(), "{w}x{h} scale {s}");
        let (shown, all) = r.app.strip_counts();
        assert_eq!(shown, all, "{w}x{h} scale {s}");
    }
}

// DEFECT (UX): after a ui_scale change the card the user opened is not kept on screen. The strip is laid out again
// at the new size but the anchor is not applied (no anchor is set by a scale change), so at 1.6 the open card can
// be scrolled out of the grid while its strip is in view.
#[test]
fn ui_scale_change_keeps_the_open_card_in_view() {
    let mut r = rig(&tees(24), &[], false, 1280, 720);
    r.on_card(0);
    r.step(|i| i.wheel = 2.0);
    r.idle(500);
    let idx = (0..r.app.result_count()).find(|&i| r.app.card_rect(i).is_some()).unwrap();
    r.open(idx + r.app.geo().cols);
    let open = r.app.strip_card().unwrap();
    r.mouse = Some((5.0, 5.0));
    for s in [1.6f32, 1.0] {
        r.app.ui_scale = s;
        r.idle(500);
        let c = r.app.card_rect(open);
        let g = r.app.geo().grid;
        let k = r.k();
        let vis = c.is_some_and(|c| c.bottom() > g.y * k && c.y < g.bottom() * k);
        assert!(vis, "scale {s}: the open card {open} is off screen ({c:?}, grid {g:?})");
    }
}

// OK: typing in the search box closes the strip, never leaves the cursor in it, keeps the focus valid.
#[test]
fn search_closes_the_strip_and_the_focus_stays_valid() {
    let mut r = rig_fixture(1920, 1080);
    r.to_grid();
    r.key(Key::Accept);
    assert!(matches!(r.app.cursor(), Hit::Swatch(_) | Hit::Style(_) | Hit::StripZones));
    r.step(|i| i.keys.push(Key::Search));
    r.step(|i| i.typed = "cargo".into());
    r.idle(100);
    assert!(!r.app.geo_has_strip());
    assert!(!matches!(r.app.cursor(), Hit::Swatch(_) | Hit::Style(_) | Hit::StripZones));
    focus_ok(&r);
}

// OK: a category chip click closes the strip.
#[test]
fn category_chip_click_closes_the_strip() {
    let mut r = rig_fixture(1920, 1080);
    r.open(0);
    assert!(r.app.geo_has_strip());
    let cat = ["Jackets & Coats", "Pants", "T-Shirts & Tops"].into_iter().find(|c| r.app.pos(r.app.chip_named(c)).is_some()).unwrap();
    r.mouse = r.app.pos(r.app.chip_named(cat));
    r.idle(16);
    r.click();
    r.idle(100);
    assert!(!r.app.geo_has_strip());
    focus_ok(&r);
}

// DEFECT (bug): with "In this look" on, taking the worn piece off (strip click, Wear cross, undo, reset: everything
// through `set_look`) leaves the card in the results and its strip open. `set_look` records `last_committed` itself, so
// the next frame's "committed changed" check does not mark the list dirty, and the rebuild that frame ran against the
// old view. The list stays stale until something else invalidates it (worn is empty, the card is still listed).
#[test]
fn the_open_card_leaving_the_results_closes_the_strip() {
    let mut r = rig(&tees(2), &[0x200], false, 1920, 1080);
    r.mouse = r.app.pos(Hit::Toggle(1));
    r.idle(32);
    r.click();
    r.idle(100);
    assert_eq!(r.app.result_count(), 1, "In this look shows the worn card only");
    r.open(0);
    assert!(r.app.geo_has_strip());
    // keeping the worn variation takes it off: the card leaves the filtered results
    r.on_swatch(0);
    r.idle(200);
    r.click();
    r.idle(600);
    assert_eq!(r.app.result_count(), 0);
    assert!(!r.app.geo_has_strip());
    focus_ok(&r);
}

// ---------------------------------------------------------------- controller

// UX (observation, passes): "down" from any card of the open card's row enters the strip and moves the focus to the
// OPEN card, not the card the user was on. Up from the strip then lands on the open card, so a column is lost.
#[test]
fn down_from_another_column_of_the_row_enters_the_strip_and_jumps_the_focus() {
    let mut r = rig(&tees(12), &[], false, 1920, 1080);
    r.to_grid();
    r.key(Key::Accept); // card 0 opens
    r.key(Key::Back); // zone back to grid, strip closed? (Back closes it)
    r.key(Key::Accept); // reopen
    r.key(Key::Up); // back on the card
    r.key(Key::Right);
    r.key(Key::Right); // card 2, same row as the open card 0
    assert_eq!(r.app.focus_index(), 2);
    r.key(Key::Down);
    assert!(matches!(r.app.cursor(), Hit::Swatch(_)) && r.app.focus_index() == 0, "the focus jumped from card 2 to card 0");
}

// DEFECT (UX): LB/RB (CatNext/CatPrev) in the strip closes it and resets focus to card 0 and the scroll to the top.
// The trial of the strip's variation stays on the character, but the grid no longer shows the card it belongs to.
// Pins the behaviour (passes) and checks focus validity.
#[test]
fn category_switch_in_the_strip_leaves_a_valid_state() {
    let mut r = rig_fixture(1920, 1080);
    r.to_grid();
    r.key(Key::Accept);
    r.key(Key::Right);
    r.idle(400);
    assert!(matches!(r.app.cursor(), Hit::Swatch(_) | Hit::Style(_) | Hit::StripZones));
    r.key(Key::CatNext);
    r.idle(200);
    assert!(!r.app.geo_has_strip());
    assert!(!matches!(r.app.cursor(), Hit::Swatch(_) | Hit::Style(_) | Hit::StripZones));
    focus_ok(&r);
}

// DEFECT (bug): VarNext on the focused card while the strip is open for a DIFFERENT card (focus has walked down
// onto the card below the strip) switches the strip to that card without the anchor or the pointer hold that
// open_strip applies, so the focused card jumps by the height of the closed strip.
#[test]
fn varnext_on_a_card_below_the_open_strip_keeps_that_card_put() {
    let mut r = rig(&tees(12), &[], false, 1920, 1080);
    r.to_grid();
    r.key(Key::Accept); // strip under row 0, cursor in it
    r.key(Key::Down); // from the bottom row: the first card of row 1
    let c = r.app.geo().cols;
    assert_eq!(r.app.cursor(), Hit::Card(c));
    r.idle(300);
    let y0 = r.app.card_rect(c).unwrap().y;
    r.key(Key::VarNext);
    r.idle(600);
    assert_eq!(r.app.strip_card(), Some(c));
    let y1 = r.app.card_rect(c).map(|c| c.y);
    assert!(y1.is_some_and(|y| (y - y0).abs() < 2.0), "card 3 jumped from {y0} to {y1:?}");
}

// DEFECT (bug): VarNext while the focus is in the chip row (or search, toggles, wear) changes the variation of, and
// opens a strip under, the grid card the stale grid focus index points at. Nothing shows the focus there.
#[test]
fn varnext_outside_the_grid_does_nothing_to_hidden_cards() {
    let mut r = rig(&tees(12), &[], false, 1920, 1080);
    r.to_grid();
    for _ in 0..3 {
        r.key(Key::Up); // out of the grid: wear/toggles/chips
    }
    assert!(!matches!(r.app.cursor(), Hit::Card(_)));
    let before = r.app.selected_variant(0).unwrap().0;
    r.key(Key::VarNext);
    r.idle(100);
    assert!(!r.app.geo_has_strip(), "a strip opened while the focus is in {:?}", r.app.cursor());
    assert_eq!(r.app.selected_variant(0).unwrap().0, before, "card 0's selection changed from the {:?} zone", r.app.cursor());
}

// OK: VarNext / VarPrev inside the strip walk the variations (wrapping) and try each on.
#[test]
fn varnext_walks_the_strip_and_wraps() {
    let mut r = rig(&tees(4), &[], false, 1920, 1080);
    r.to_grid();
    // A keeps the shown variation and opens the strip (owner, 2026-12-10): let the keep land first
    r.key(Key::Accept);
    r.idle(900);
    r.key(Key::VarNext);
    r.idle(400);
    assert_eq!(r.status(), S::Previewing(Piece::new(0x201)));
    r.key(Key::VarNext);
    r.idle(400);
    assert_eq!(r.status(), S::Previewing(Piece::new(0x200)), "wraps to the first");
    r.key(Key::VarPrev);
    r.idle(400);
    assert_eq!(r.status(), S::Previewing(Piece::new(0x201)));
    focus_ok(&r);
}

// OK: B per zone (owner, 2026-12-10): Variants closes the strip, keeps the trial, focus on the grid; the grid and the
// filter rows step up to the category bar; the category bar steps up to the top bar (Save look).
#[test]
fn back_in_each_zone() {
    let mut r = rig(&tees(12), &[], false, 1920, 1080);
    r.to_grid();
    // A keeps the shown variation and opens the strip (owner, 2026-12-10): let the keep land first
    r.key(Key::Accept);
    r.idle(900);
    r.key(Key::Right);
    r.idle(500);
    let trial = r.status();
    assert!(matches!(trial, S::Previewing(_)));
    r.key(Key::Back);
    assert!(!r.app.geo_has_strip());
    assert!(matches!(r.app.cursor(), Hit::Card(_)));
    assert_eq!(r.status(), trial);
    // owner 12-17: A on the card opens the strip on the variation being tried; a second A wears it
    let Piece { item: tried, .. } = match trial { S::Previewing(p) => p, _ => unreachable!() };
    r.key(Key::Accept);
    r.idle(900);
    assert!(r.app.geo_has_strip());
    assert!(!r.worn().contains(&tried), "the first A wears nothing: {:?}", r.worn());
    r.key(Key::Accept);
    r.idle(900);
    assert!(r.worn().contains(&tried), "the second A wears the variation shown: {:?}", r.worn());
    // open the strip again and walk up into the toggles
    r.key(Key::Accept);
    r.idle(900);
    r.key(Key::Up);
    r.key(Key::Up);
    assert!(r.app.geo_has_strip());
    assert!(matches!(r.app.cursor(), Hit::Wear(_) | Hit::Toggle(_)), "{:?}", r.app.cursor());
    r.key(Key::Back);
    assert!(matches!(r.app.cursor(), Hit::Chip(_)), "B from a filter row goes up to the category bar (owner, 2026-12-10)");
    r.key(Key::Back);
    assert!(matches!(r.app.cursor(), Hit::Btn(_)), "then up to Save look");
    r.key(Key::Back);
    r.idle(900);
    assert!(r.worn().contains(&tried), "B never undoes a wear: {:?}", r.worn());
}

// ---------------------------------------------------------------- loading, pending clicks, commit/cancel

// OK: Escape while the picked variation is still LOADING closes the strip, the card shows the variation being loaded,
// the load completes as a preview of that same item, and a second Escape discards it.
#[test]
fn escape_while_a_variation_is_loading() {
    let mut r = rig(&tees(4), &[], true, 1920, 1080);
    r.to_grid();
    r.key(Key::Accept);
    r.key(Key::Right);
    r.idle(130);
    assert!(matches!(r.status(), S::Loading(_) | S::Previewing(_)), "{:?}", r.status());
    let want = Piece::new(0x201);
    r.key(Key::Back);
    assert!(!r.app.geo_has_strip());
    assert_eq!(r.app.selected_variant(0).unwrap().1, 0x201, "the card shows the variation being loaded");
    r.idle(2500);
    assert_eq!(r.status(), S::Previewing(want));
    r.key(Key::Back);
    r.idle(2500);
    assert_eq!(r.status(), S::Idle);
    assert!(r.worn().is_empty());
}

// OK: right click with the pointer on a swatch that is still loading, strip closes, loading goes on, pointer rests
// (hover_hold): nothing else gets tried on.
#[test]
fn right_click_while_loading_under_a_still_pointer() {
    let mut r = rig(&tees(12), &[], true, 1920, 1080);
    r.open(0);
    r.on_swatch(1);
    r.idle(200);
    r.right_click();
    r.idle(3000);
    assert!(!r.app.geo_has_strip());
    assert_eq!(r.status(), S::Previewing(Piece::new(0x201)), "the trial the user was watching survives the close");
}

// OK (scenario corrected): click (keep) on a variation, loading or not, then two Backs (the click was an explicit keep, so
// it still lands: the item shown is the item kept; the second Back discards): a later landing must not keep it.
#[test]
fn a_keep_then_two_backs_keeps_nothing() {
    for (slow, wait, after) in [(true, 32, 4000), (false, 0, 3000)] {
        let mut r = rig(&tees(4), &[], slow, 1920, 1080);
        r.open(0);
        r.on_swatch(1);
        r.idle(wait);
        r.click();
        r.right_click();
        r.right_click();
        r.idle(after);
        assert!(r.worn().is_empty(), "slow {slow}: kept after Back, Back: {:?}", r.worn());
    }
}

// DEFECT (bug): a click on a swatch followed within the debounce by a move to another swatch loses the click: the
// first piece was never previewed (the 120 ms debounce restarts), the pending commit waits for a preview that never
// comes and expires after 8 s. Nothing is kept and nothing tells the user.
#[test]
fn a_click_followed_by_a_quick_move_still_keeps_the_clicked_variation() {
    let mut r = rig(&tees(4), &[], false, 1920, 1080);
    r.open(0);
    r.on_swatch(0);
    r.idle(48);
    r.click();
    r.idle(32);
    r.on_swatch(1);
    r.idle(3000);
    assert_eq!(r.worn(), vec![0x200], "the user clicked Red and moved on; got {:?}", r.worn());
}

// ---------------------------------------------------------------- pointer safety

// OK: open and wear with the pointer parked on a card: nothing but the variation the pointer started is tried or
// worn without a pointer move, across ten operations.
#[test]
fn still_pointer_through_open_switch_close_tries_nothing_new() {
    let mut r = rig(&tees(12), &[], false, 1920, 1080);
    r.on_card(0);
    r.idle(500); // Tee 00 Red tried on by hovering the card
    let base = r.status();
    assert_eq!(base, S::Previewing(Piece::new(0x200)));
    let p = r.mouse;
    // owner 12-17: a click opens the strip, a second click wears the variation shown (here the one being tried)
    r.click();
    r.idle(500);
    assert!(r.app.geo_has_strip());
    assert_eq!(r.status(), base, "open under a still pointer");
    assert!(r.worn().is_empty(), "the first click wears nothing: {:?}", r.worn());
    r.click();
    r.idle(500);
    assert_eq!(r.worn(), vec![0x200], "the second click wears the variation shown");
    // more clicks under the still pointer take that piece off, reopen the strip and wear it again: nothing else is
    // tried or worn
    for n in 0..8 {
        r.mouse = p;
        r.click();
        r.idle(500);
        let w = r.worn();
        assert!(w.is_empty() || w == vec![0x200], "click {} under a still pointer: {:?}", n + 3, w);
        assert!(matches!(r.status(), S::Idle) || r.status() == base, "nothing new is tried: {:?}", r.status());
    }
}

// DEFECT (polish, threshold): the hold is released by a 1-pixel pointer wobble, which on a trackpad or a gamepad-driven cursor is
// constant. After a close, a card that slid under the pointer is tried on at once. The hold should release only
// after a real move (a few pixels).
#[test]
fn a_one_pixel_wobble_after_a_close_does_not_try_on_the_slid_card() {
    let mut r = rig(&tees(12), &[], false, 1920, 1080);
    r.open(0);
    r.on_swatch(1);
    r.idle(500);
    assert_eq!(r.status(), S::Previewing(Piece::new(0x201)));
    r.right_click(); // closes; row 1 slides under the pointer
    r.idle(600);
    let m = r.mouse.unwrap();
    r.mouse = Some((m.0 + 1.0, m.1));
    r.idle(600);
    assert_eq!(r.status(), S::Previewing(Piece::new(0x201)), "a 1 px wobble tried on a card that slid under the pointer: {:?}", r.status());
}

// ---------------------------------------------------------------- search, filters, exact ids

// DEFECT (bug): with a search active ("leopard"), keep a NON-matching variation from the strip (Black, id 1). The
// commit marks the look dirty, `rebuild` runs, sees that the selected variation does not match the search words and
// re-preselects Leopard Print: the card now shows Leopard Print (id 4) while Black (id 1) is the one worn.
#[test]
fn a_search_does_not_override_the_variation_the_user_just_kept() {
    let mut r = rig_fixture(1920, 1080);
    r.type_search("leopard");
    r.on_card(0);
    r.click();
    r.idle(200);
    r.on_swatch(0); // Black, id 1
    r.idle(500);
    r.click();
    r.idle(800);
    assert_eq!(r.worn(), vec![1]);
    let shown = r.app.selected_variant(0).unwrap().1;
    assert_eq!(shown, 1, "the card shows id {shown} but id 1 is worn");
}

// DEFECT (bug): same, from Back: with the search active, hover Black in the strip and close with Escape. close_strip
// sets the card's selection to the trial (Black); the next rebuild flips it back to Leopard Print, so card (4) and
// the trial on the character (1) disagree.
#[test]
fn escape_with_a_search_active_keeps_card_and_trial_in_agreement() {
    let mut r = rig_fixture(1920, 1080);
    r.type_search("leopard");
    r.on_card(0);
    r.click();
    r.idle(200);
    r.on_swatch(0);
    r.idle(500);
    assert_eq!(r.status(), S::Previewing(Piece::new(1)));
    r.right_click();
    r.idle(600);
    // any rebuild (a toggle) makes the app re-run the search preselection
    r.mouse = r.app.pos(Hit::Toggle(0));
    r.idle(32);
    r.click();
    r.click();
    r.idle(600);
    r.mouse = Some((5.0, 5.0));
    r.idle(600);
    let shown = r.app.selected_variant(0).map(|x| x.1);
    let trial = match r.status() {
        S::Previewing(p) => Some(p.item),
        _ => None,
    };
    assert!(trial.is_none() || trial == shown, "card shows {shown:?}, trial is {trial:?}");
}
