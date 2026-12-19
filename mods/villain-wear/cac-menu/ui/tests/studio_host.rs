mod common;
use common::*;

use cac_core::models::Protagonist as MP;
use cac_core::{Catalog, Gender, ModelCatalog, StudioSample, VICKI_KEY};
use cac_ui::app::{App, Hit, Input};
use cac_ui::canvas::Canvas;
use cac_ui::model_browser::Target as BT;
use cac_ui::studio_bridge::{AVAILABILITY_NOT_ASSESSED};
use cac_ui::studio_host::{StudioHost, LIVE_OPS_DISABLED, LOG_MAX};
use cac_ui::studio_panel::Target as PT;
use cac_ui::world_status::FacetAvail;

struct Bed {
    host: StudioHost,
    app: App,
    cv: Canvas,
    mouse: Option<(f32, f32)>,
}

const MODELS: &str = "# c\n\
    0x63073d1ee4a0783a\tcs_vicki\tVicki\tped\tnpc\tkerosene,menyoo\n\
    0x6b13b6b43f959856\tplayer_story000_00\tLucia\tplayer\tplayer\tkerosene,menyoo\n\
    0xfbf1dae41545b75d\tplayer_story000_01\tJason\tplayer\tplayer\tmenyoo\n\
    0x0000000000000045\tcs_zed\tZed\tped\tnpc\tmenyoo\n";

fn bed() -> Bed {
    let mut app = start_app(Catalog::from_tsv("1\tU\tHats & Caps\tAlpha Hat\n6\tU\tJackets & Coats\tDenim Jacket\n").unwrap(), &[6], Gender::Female);
    app.set_model_catalog(&ModelCatalog::from_tsv(MODELS).unwrap());
    let mut b = Bed {
        host: StudioHost::new(),
        app,
        cv: Canvas::new(1280, 720),
        mouse: None,
    };
    b.frame();
    b
}

impl Bed {
    fn frame(&mut self) {
        let i = Input { mouse: self.mouse, dt_ms: 16, ..Input::default() };
        self.app.frame(&i, &mut self.cv);
    }
    fn click_at(&mut self, p: (f32, f32)) {
        self.mouse = Some(p);
        let i = Input { mouse: self.mouse, dt_ms: 16, click: true, ..Input::default() };
        self.app.frame(&i, &mut self.cv);
        self.mouse = None;
        self.frame();
    }
    fn tick(&mut self) -> cac_ui::studio_host::HostReport {
        let sample = StudioSample { gate: calm(), clock_readable: true };
        let r = self.host.tick(&mut self.app, Some(&sample));
        self.frame();
        r
    }
    fn tick_no_world(&mut self) -> cac_ui::studio_host::HostReport {
        let r = self.host.tick(&mut self.app, None);
        self.frame();
        r
    }
}

// ---- without a world ---------------------------------------------------------------------------------------------------

#[test]
fn without_a_world_facets_are_not_assessed_entry_is_refused_and_nothing_is_claimed() {
    let mut b = bed();
    b.tick();
    b.tick_no_world();
    let v = b.app.world_status();
    assert!(v.entry.is_err());
    for f in &v.facets {
        assert_eq!(f.availability, FacetAvail::Unverified(AVAILABILITY_NOT_ASSESSED), "{:?}", f.facet);
    }
    b.app.set_studio_panel_open(true);
    b.frame();
    b.click_at(b.app.pos(Hit::Studio(PT::Primary)).unwrap());
    assert!(b.app.take_panel_actions().is_empty());
}

#[test]
fn the_character_screen_offers_the_studio_entry_only_after_the_host_enabled_it() {
    let mut b = bed();
    assert!(!b.app.studio_entry_enabled(), "off by default: without a host the entry is not offered");
    b.tick_no_world();
    assert!(b.app.studio_entry_enabled());
    // the entry opens the panel (a view change only)
    let p = b.app.pos(Hit::Tab(cac_ui::app::Tab::Character)).unwrap();
    b.click_at(p);
    let e = b.app.pos(Hit::Ctl(cac_ui::app::Ctl::Studio)).expect("the Studio entry is laid out");
    b.click_at(e);
    assert!(b.app.studio_panel_open() && !b.app.model_browser_open());
}

#[test]
fn the_panel_refuses_to_enter_even_when_the_gate_is_clear() {
    let mut b = bed();
    b.tick();
    b.app.set_studio_panel_open(true);
    b.tick();
    b.frame();
    assert!(b.app.world_status().entry.is_ok(), "a calm world with every signal read lets the gate pass: the Enter button is live");
    let p = b.app.pos(Hit::Studio(PT::Primary)).unwrap();
    b.click_at(p);
    let rep = b.tick();
    assert_eq!(rep.ignored_panel_actions, 1);
    assert!(b.app.note_text().is_some_and(|n| n.contains("not available")), "{:?}", b.app.note_text());
}

// ---- model operations ------------------------------------------------------------------------------------------------------------------

fn pick(b: &mut Bed, key: u64) {
    let i = b.app.model_browser().visible().iter().position(|e| e.key == key).expect("listed");
    let p = b.app.pos(Hit::Browser(BT::Entry(i))).expect("row");
    b.click_at(p);
}

fn click_browser(b: &mut Bed, t: BT) {
    let p = b.app.pos(Hit::Browser(t)).unwrap_or_else(|| panic!("no rect for {t:?}"));
    b.click_at(p);
}

#[test]
fn model_apply_and_switch_back_are_logged_answered_and_reach_no_game_call() {
    let mut b = bed();
    b.app.set_read_protagonist(MP::Lucia);
    b.tick();
    b.app.set_model_browser_open(true);
    b.frame();
    b.frame();
    pick(&mut b, VICKI_KEY);
    click_browser(&mut b, BT::Apply);
    click_browser(&mut b, BT::SwitchBack);
    let rep = b.tick();
    assert_eq!(rep.refused_model_ops, 2);
    assert_eq!(rep.log.len(), 2);
    assert!(rep.log[0].contains("Apply") && rep.log[0].contains("NOT performed") && rep.log[0].contains(LIVE_OPS_DISABLED), "{:?}", rep.log);
    assert!(rep.log[1].contains("Switch back") && rep.log[1].contains("NOT performed"));
    assert_eq!(b.app.note_text(), Some(LIVE_OPS_DISABLED));
    assert!(b.app.take_browser_actions().is_empty(), "the glue drained the queue");
    // the selection is only a selection: the three appearance states are untouched
    assert_eq!(b.app.appearance_state(), Default::default());
    assert_eq!(b.app.read_protagonist(), MP::Lucia);
}

#[test]
fn the_model_operation_log_is_bounded_but_the_answers_never_stop() {
    let mut b = bed();
    b.app.set_read_protagonist(MP::Lucia);
    b.app.set_model_browser_open(true);
    b.frame();
    b.frame();
    let mut lines = 0;
    let mut refused = 0;
    for _ in 0..(LOG_MAX + 30) {
        click_browser(&mut b, BT::SwitchBack);
        let rep = b.tick();
        lines += rep.log.len();
        refused += rep.refused_model_ops;
        assert_eq!(b.app.note_text(), Some(LIVE_OPS_DISABLED), "still answered after the log budget ran out");
    }
    assert_eq!(refused, LOG_MAX + 30);
    assert_eq!(lines, LOG_MAX + 1, "LOG_MAX lines plus one notice, then silence");
}

#[test]
fn browser_bookkeeping_actions_cost_nothing_and_are_not_logged() {
    let mut b = bed();
    b.app.set_model_browser_open(true);
    b.frame();
    b.frame();
    pick(&mut b, 0x45);
    click_browser(&mut b, BT::Mechanism(cac_core::Mechanism::EntitySwap));
    let rep = b.tick();
    assert_eq!((rep.refused_model_ops, rep.log.len()), (0, 0));
    assert!(b.app.take_browser_actions().is_empty());
}

#[test]
fn m7_the_host_answer_re_enables_apply_and_switch_back_and_a_second_click_before_it_is_one_action() {
    use cac_ui::model_browser::PendingOp;
    let mut b = bed();
    b.app.set_read_protagonist(MP::Lucia);
    b.tick();
    b.app.set_model_browser_open(true);
    b.frame();
    b.frame();
    pick(&mut b, VICKI_KEY);
    // two clicks on Apply and two on Switch back before the host's tick: one of each reaches the host
    click_browser(&mut b, BT::Apply);
    click_browser(&mut b, BT::Apply);
    click_browser(&mut b, BT::SwitchBack);
    click_browser(&mut b, BT::SwitchBack);
    assert!(b.app.model_browser().pending(PendingOp::Apply) && b.app.model_browser().pending(PendingOp::SwitchBack));
    let rep = b.tick();
    assert_eq!(rep.refused_model_ops, 2, "exactly one Apply and one Switch back were queued");
    // the glue answered "Not available": both buttons work again
    assert!(!b.app.model_browser().pending(PendingOp::Apply) && !b.app.model_browser().pending(PendingOp::SwitchBack));
    click_browser(&mut b, BT::Apply);
    assert_eq!(b.tick().refused_model_ops, 1);
}
