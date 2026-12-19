mod common;
use common::*;

use cac_core::models::{Level, Mechanism, ModelCatalog, Protagonist, Verdict, JASON_KEY, LUCIA_KEY, VICKI_KEY};
use cac_ui::canvas::Rect;
use cac_ui::gfx::Gfx;
use cac_ui::model_browser::*;
use cac_ui::theme::*;

fn small() -> ModelBrowser {
    let mut b = ModelBrowser::new(&ModelCatalog::from_tsv(MODELS).unwrap());
    b.set_view(view(Protagonist::Lucia));
    b
}

fn big(n: usize) -> ModelBrowser {
    let mut t = String::from(MODELS);
    for i in 0..n {
        t.push_str(&format!("0x{:016x}\ta_m_y_filler{i:04}_00\tFiller person number {i}\tped\tnpc\tmenyoo\n", 0x1000 + i));
    }
    let mut b = ModelBrowser::new(&ModelCatalog::from_tsv(&t).unwrap());
    b.set_view(view(Protagonist::Lucia));
    b
}

fn view(p: Protagonist) -> ModelBrowserView {
    ModelBrowserView { protagonist: p, state: AppearanceStateView::default() }
}

fn names(b: &ModelBrowser) -> Vec<String> {
    b.visible().iter().map(|e| e.name.clone()).collect()
}

fn goto(b: &mut ModelBrowser, t: Target) {
    for _ in 0..40 {
        b.key(BrowserKey::Prev);
    }
    for _ in 0..40 {
        if b.focus() == t {
            return;
        }
        b.key(BrowserKey::Next);
    }
    panic!("cannot reach {t:?}");
}

fn select(b: &mut ModelBrowser, key: u64) {
    b.set_query("");
    let i = b.visible().iter().position(|e| e.key == key).expect("visible");
    for _ in 0..40 {
        b.key(BrowserKey::Prev);
    }
    goto(b, Target::Row);
    while b.cursor() < i {
        b.key(BrowserKey::Down);
    }
    while b.cursor() > i {
        b.key(BrowserKey::Up);
    }
    b.key(BrowserKey::Accept);
}

impl R {
    /// Draws over a design area of `aw` x `ah` units fitted to this canvas.
    fn draw(&mut self, b: &mut ModelBrowser, aw: f32, ah: f32) -> BrowserLayout {
        let s = (self.cv.w as f32 / aw).min(self.cv.h as f32 / ah);
        let mut g = Gfx { cv: &mut self.cv, tx: &mut self.tx, s };
        g.clear(GRAPHITE);
        b.draw(&mut g, Rect::new(0.0, 0.0, aw, ah), None, false)
    }
}

// ---- listing, filters, search -------------------------------------------------------------------------------------

#[test]
fn both_protagonists_come_first_even_without_a_catalog_row() {
    let b = small();
    let e = b.entries();
    assert_eq!((e[0].key, e[0].name.as_str()), (LUCIA_KEY, "Lucia"));
    assert_eq!((e[1].key, e[1].name.as_str()), (JASON_KEY, "Jason"));
    assert_eq!(b.visible()[0].key, LUCIA_KEY);
    assert_eq!(b.visible()[1].key, JASON_KEY);
    let empty = ModelBrowser::new(&ModelCatalog::new());
    assert_eq!(empty.entries().len(), 2);
    assert_eq!((empty.entries()[0].key, empty.entries()[1].key), (LUCIA_KEY, JASON_KEY));
    assert_eq!(empty.entries()[0].name, "Lucia");
}

#[test]
fn default_list_hides_unnamed_and_vehicles() {
    let mut b = small();
    let n = names(&b);
    assert!(!n.iter().any(|x| x.contains("Seacab")));
    assert!(!b.visible().iter().any(|e| !e.named));
    assert_eq!(b.vehicle_count(), 1);
    b.set_show_vehicles(true);
    let last = *b.visible().last().unwrap();
    assert_eq!(last.key, 0x00408eadca42bef4);
    assert_eq!(b.verdict_of(last).level, Level::Blocked);
    select(&mut b, 0x00408eadca42bef4);
    assert!(b.selected().is_none() && b.drain_actions().is_empty());
    assert!(n.contains(&"Vicki".to_string()) && n.contains(&"Dog".to_string()));
}

#[test]
fn kind_filters() {
    let mut b = small();
    b.set_kind_filter(KindFilter::Story);
    let n = names(&b);
    assert!(n.contains(&"Lucia".to_string()) && n.contains(&"Vicki".to_string()) && n.contains(&"Zed".to_string()));
    assert!(!n.contains(&"Dog".to_string()) && !n.contains(&"Beach Guy".to_string()));
    b.set_kind_filter(KindFilter::Ambient);
    assert_eq!(names(&b), vec!["Beach Guy".to_string()]);
    b.set_kind_filter(KindFilter::Animal);
    assert_eq!(names(&b), vec!["Dog".to_string()]);
    b.set_kind_filter(KindFilter::Other);
    assert_eq!(names(&b), vec!["Activity NPC (M) #B829".to_string()], "no name pattern to read, unnamed key rows hidden");
    b.set_show_unnamed(true);
    assert_eq!(b.visible_len(), 2);
}

#[test]
fn level_filters_use_the_current_protagonist_and_mechanism() {
    let mut b = small();
    b.set_level_filter(LevelFilter::Only(Level::Works));
    assert_eq!(names(&b), vec!["Vicki".to_string()]);
    b.set_level_filter(LevelFilter::Only(Level::Likely));
    assert_eq!(b.visible_len(), 0, "unmeasured data never gives Likely");
    b.set_level_filter(LevelFilter::Only(Level::Blocked));
    assert_eq!(names(&b), vec!["Dog".to_string()], "animals are blocked for appearance replacement");
    b.set_level_filter(LevelFilter::Only(Level::Experimental));
    assert!(!names(&b).contains(&"Vicki".to_string()) && names(&b).contains(&"Lucia".to_string()));
    // another protagonist: nothing is proven
    b.set_level_filter(LevelFilter::Only(Level::Works));
    b.set_view(view(Protagonist::Jason));
    assert_eq!(b.visible_len(), 0);
    // entity swap: never Works, an animal is no longer blocked
    b.set_view(view(Protagonist::Lucia));
    assert_eq!(b.visible_len(), 1);
    b.key(BrowserKey::Back); // focus is Search: Back with an empty query closes
    b.set_level_filter(LevelFilter::Only(Level::Blocked));
    b.set_show_vehicles(true);
    assert_eq!(b.visible_len(), 2, "animal and vehicle");
}

#[test]
fn text_search_matches_every_word_in_name_model_or_category() {
    let mut b = small();
    b.set_query("vicki");
    assert_eq!(names(&b), vec!["Vicki".to_string()]);
    b.set_query("STORY000");
    assert_eq!(names(&b), vec!["Lucia".to_string(), "Jason".to_string()], "model names are searched too");
    b.set_query("mammals dog");
    assert_eq!(names(&b), vec!["Dog".to_string()]);
    b.set_query("vicki dog");
    assert_eq!(b.visible_len(), 0);
    b.set_query("");
    assert!(b.visible_len() > 5);
    // typed text goes only to the search field
    b.key(BrowserKey::Next);
    b.type_text("x");
    assert_eq!(b.query(), "");
    let mut b = small();
    b.type_text("vi\u{0}cki\n");
    assert_eq!(b.query(), "vicki");
    b.backspace();
    assert_eq!(b.query(), "vick");
    b.type_text(&"z".repeat(500));
    assert!(b.query().chars().count() <= 48);
}

// ---- vehicles, selection and verdicts -------------------------------------------------------------------------------

#[test]
fn apply_gate_for_every_level() {
    let v = |level| Verdict { level, reason: "r" };
    assert_eq!(gate_reason(v(Level::Works), false), Ok(()));
    assert_eq!(gate_reason(v(Level::Likely), false), Ok(()));
    assert!(gate_reason(v(Level::Experimental), false).unwrap_err().contains("Allow experimental"));
    assert_eq!(gate_reason(v(Level::Experimental), true), Ok(()));
    assert_eq!(gate_reason(v(Level::Blocked), false), Err("r"));
    assert_eq!(gate_reason(v(Level::Blocked), true), Err("r"), "Blocked never applies, toggle or not");
}

// ---- navigation -------------------------------------------------------------------------------------------------

#[test]
fn back_clears_search_then_closes_and_page_keys_move_the_cursor() {
    let mut b = big(50);
    b.type_text("filler");
    b.key(BrowserKey::Back);
    assert_eq!(b.query(), "");
    assert!(b.drain_actions().is_empty());
    b.key(BrowserKey::Back);
    assert_eq!(b.drain_actions(), vec![BrowserAction::Close]);
    b.key(BrowserKey::Accept); // search -> list
    assert_eq!(b.focus(), Target::Row);
    let start = b.cursor();
    b.key(BrowserKey::PageDown);
    assert_eq!(b.cursor(), start + 6);
    for _ in 0..4 {
        b.key(BrowserKey::PageUp);
    }
    assert_eq!(b.cursor(), 0);
    b.key(BrowserKey::Up);
    assert_eq!(b.focus(), Target::ShowVehicles, "Up from the first row leaves the list");
    // an empty list has no list stop
    b.set_query("zzzzzz");
    assert!(!b.targets().contains(&Target::Row));
}

// ---- FIX: L1, L2, L3, M7 ----------------------------------------------------------------------------------------------

#[test]
fn l1_a_non_finite_wheel_delta_is_ignored_and_never_empties_the_list() {
    let mut b = big(200);
    let mut r = rig(1920, 1080);
    let l = r.draw(&mut b, 1300.0, 900.0);
    let (x, y) = centre(&l.list);
    b.scroll_by(&l, x, y, 300.0);
    let before = b.list_scroll;
    assert!(before > 0.0);
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        b.scroll_by(&l, x, y, bad);
        assert_eq!(b.list_scroll, before, "{bad} must be ignored");
        assert!(!b.list_scroll.is_nan());
        let l2 = r.draw(&mut b, 1300.0, 900.0);
        assert!(!l2.rows.is_empty(), "rows stay visible after a {bad} wheel");
    }
    // the page scroll (outside the list) too
    let page = b.page_scroll;
    b.scroll_by(&l, l.list.x - 5.0, l.list.y - 5.0, f32::NAN);
    assert_eq!(b.page_scroll, page);
}

// ---- model change in flight ---------------------------------------------------------------------------------------

#[test]
fn applied_card_reads_loading_and_apply_waits_while_the_swap_runs() {
    let mut b = small();
    select(&mut b, VICKI_KEY);
    goto(&mut b, Target::Apply);
    b.key(BrowserKey::Accept);
    b.drain_actions();
    assert!(!b.is_loading(VICKI_KEY), "not before the host says it is busy");
    b.set_swap_busy(true);
    b.clear_pending();
    assert!(b.is_loading(VICKI_KEY));
    assert!(!b.is_loading(ZED));
    select(&mut b, ZED);
    assert_eq!(b.apply_state(), Err("Still loading the previous model...".to_string()), "Apply of any other model is greyed");
    assert!(b.apply_note().starts_with("Still loading"));
    goto(&mut b, Target::Apply);
    b.key(BrowserKey::Accept);
    assert!(b.drain_actions().iter().all(|a| !matches!(a, BrowserAction::Apply { .. })));
    b.set_swap_busy(false);
    assert!(!b.is_loading(VICKI_KEY));
    assert!(b.apply_state().is_ok());
}

#[test]
fn favourites_filter_star_toggle_and_save() {
    let mut b = small();
    b.set_kind_filter(KindFilter::Favourites);
    assert!(b.visible().is_empty());
    b.toggle_favourite(ZED);
    assert_eq!(b.visible().iter().map(|e| e.key).collect::<Vec<_>>(), vec![ZED]);
    assert_eq!(b.take_favourites(), Some(vec![ZED]));
    assert_eq!(b.take_favourites(), None);
    b.key(BrowserKey::Favourite); // cursor on Zed: unstars it
    assert!(b.visible().is_empty());
    assert_eq!(b.take_favourites(), Some(vec![]));
    b.set_favourites([DOG]);
    assert_eq!(b.visible().len(), 1);
}

#[test]
fn starred_models_head_the_list_by_default() {
    let mut b = small();
    let before: Vec<u64> = b.visible().iter().map(|e| e.key).collect();
    assert_ne!(before.first(), Some(&ZED), "fixture: Zed is not first unstarred");
    b.toggle_favourite(ZED);
    assert_eq!(b.visible().first().map(|e| e.key), Some(ZED), "owner 12-13: favourites at the top");
    assert_eq!(b.visible().len(), before.len());
}

#[test]
fn a_changed_filter_returns_the_list_to_its_top() {
    let mut b = big(400);
    let mut r = rig(1280, 720);
    let l = r.draw(&mut b, 2560.0, 1440.0);
    let (x, y) = centre(&l.list);
    b.scroll_by(&l, x, y, 500.0);
    assert!(b.list_scroll > 0.0);
    b.set_query("filler");
    assert_eq!(b.list_scroll, 0.0, "query");
    b.scroll_by(&l, x, y, 500.0);
    b.set_kind_filter(KindFilter::People);
    assert_eq!(b.list_scroll, 0.0, "kind");
    b.scroll_by(&l, x, y, 500.0);
    b.set_level_filter(LevelFilter::All);
    assert_eq!(b.list_scroll, 0.0, "level");
    b.scroll_by(&l, x, y, 500.0);
    b.set_show_unnamed(true);
    assert_eq!(b.list_scroll, 0.0, "unnamed");
}

#[test]
fn every_control_can_be_activated_from_the_keyboard() {
    let mut b = small();
    let mut acted = 0;
    for t in b.targets() {
        goto(&mut b, t);
        let before = (b.kind_filter(), b.level_filter(), b.shows_unnamed(), b.shows_vehicles(), b.mechanism(), b.selected(), b.pending_actions());
        b.key(BrowserKey::Accept);
        let after = (b.kind_filter(), b.level_filter(), b.shows_unnamed(), b.shows_vehicles(), b.mechanism(), b.selected(), b.pending_actions());
        match t {
            Target::Search | Target::Apply => {}
            Target::Mechanism(Mechanism::AppearanceReplacement) => {}
            Target::Kind(KindFilter::All) | Target::Level(LevelFilter::All) => {}
            _ => assert_ne!(before, after, "{t:?} did nothing"),
        }
        if before != after {
            acted += 1;
        }
        b.set_kind_filter(KindFilter::All);
        b.set_level_filter(LevelFilter::All);
    }
    assert!(acted >= 10);
}

#[test]
fn rows_have_room_for_name_and_chip() {
    let layout = rig(810, 1440).draw(&mut big(30), 810.0, 1440.0);
    assert!(!layout.rows.is_empty());
    for (_, row) in &layout.rows {
        assert!(row.w > 226.0 && row.x >= layout.list.x && row.right() <= layout.list.right());
    }
}
