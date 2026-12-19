mod common;
use common::*;

use std::sync::Arc;
use cac_core::{Catalog, Gender};
use cac_ui::app::{Hit, Ctl, Input, Key, Tab};
use cac_ui::canvas::Rect;
use cac_ui::gfx::{take_text_trace, trace_text, TextDraw};
use cac_ui::mock::MockBackend;
use cac_core::models::ModelCatalog;

/// (width, height, label)
const SIZES: [(u32, u32, &str); 9] = [
    (1280, 720, "16:9 720p"),
    (1920, 1080, "16:9 1080p"),
    (2560, 1440, "16:9 1440p"),
    (2560, 1080, "21:9 1080p"),
    (3440, 1440, "21:9 1440p"),
    (1920, 1200, "16:10"),
    (1024, 768, "4:3"),
    (960, 540, "small 16:9"),
    (800, 600, "small 4:3"),
];

const SCALES: [f32; 5] = [0.8, 1.0, 1.25, 1.5, 1.6];
const TOL: f32 = 0.6;

fn rig(w: u32, h: u32, ui_scale: f32, worst: bool, studio_entry: bool) -> Rig {
    let catalog = Arc::new(Catalog::from_tsv(&catalog_tsv()).unwrap());
    let mut app = start_app_with(MockBackend::new(catalog, &[6, 50, 120], Gender::Female).with_controls(Box::new(controls(worst))), Gender::Female);
    app.ui_scale = ui_scale;
    app.ui_scale_auto = false;
    app.set_studio_entry_enabled(studio_entry);
    let mut r = Rig::on(app, w, h);
    r.settle();
    r
}

impl Rig {
    fn advance(&mut self, f: impl FnOnce(&mut Input)) {
        let mut i = Input { mouse: self.mouse, dt_ms: 250, ..Input::default() };
        f(&mut i);
        let (scale, w, h) = self.app.fit(self.cv.w, self.cv.h);
        self.app.update(&i, w, h, scale);
    }
    fn text_on_screen(&mut self) -> Vec<TextDraw> {
        trace_text(true);
        self.step(|i| i.dt_ms = 250);
        let lines = take_text_trace();
        trace_text(false);
        lines
    }
    fn scroll_dock(&mut self, point: (f32, f32)) {
        self.mouse = Some(point);
        for _ in 0..3 {
            self.step(|i| { i.dt_ms = 250; i.wheel = 40.0; });
        }
        self.step(|i| i.dt_ms = 250);
    }
    fn settle(&mut self) {
        for _ in 0..5 {
            self.advance(|_| {});
        }
    }
    fn goto(&mut self, t: Tab) {
        self.mouse = Some(self.app.pos(Hit::Tab(t)).unwrap());
        self.settle();
        self.advance(|i| i.click = true);
        self.mouse = None;
        self.settle();
        assert_eq!(self.app.tab, t);
    }
    fn navigate(&mut self, k: Key) {
        self.advance(move |i| {
            i.pad = true;
            i.keys.push(k);
        });
        self.settle();
    }
    /// Wheel to the end (down = true) or the start with the pointer over the panel.
    fn wheel_to(&mut self, down: bool) {
        let p = self.app.geo().panel;
        self.mouse = Some(((p.x + p.w / 2.0) * self.app.scale(), (p.y + p.h / 2.0) * self.app.scale()));
        for _ in 0..3 {
            self.advance(|i| i.wheel = if down { 40.0 } else { -40.0 });
        }
        self.settle();
        self.mouse = None;
        self.advance(|_| {});
    }
    fn tag(&self, what: &str) -> String {
        format!("{what} at {}x{} ui_scale {}", self.cv.w, self.cv.h, self.app.ui_scale)
    }
}

fn overlap(a: &Rect, b: &Rect) -> f32 {
    let i = a.intersect(b);
    i.w * i.h
}

fn inside(r: &Rect, v: &Rect, tol: f32) -> bool {
    r.x >= v.x - tol && r.y >= v.y - tol && r.right() <= v.right() + tol && r.bottom() <= v.bottom() + tol
}

fn no_overlap(r: &Rig, rects: &[(String, Rect)], what: &str) {
    for (i, (na, a)) in rects.iter().enumerate() {
        for (nb, b) in &rects[i + 1..] {
            // blocks that merely touch are fine; a shared area of more than a hairline is an overlap
            assert!(overlap(a, b) < 1.0, "{}: {na} {a:?} overlaps {nb} {b:?}", r.tag(what));
        }
    }
}

fn clipped_by(t: &TextDraw) -> bool {
    let vis = t.rect.intersect(&t.clip);
    vis.w * vis.h > 0.5 && !inside(&t.rect, &t.clip, 0.5)
}

fn visible(t: &TextDraw) -> bool {
    let vis = t.rect.intersect(&t.clip);
    vis.w * vis.h > 0.5
}

/// Text stays inside its own box, labels are whole, and nothing is cut by the viewport when the screen fits.
fn check_texts(r: &Rig, texts: &[TextDraw], what: &str, fits: bool, whole_labels: bool) {
    for t in texts {
        let c = r.app.geo().centre;
        let on_stage = t.rect.y >= c.y && t.rect.bottom() <= c.bottom() && t.rect.right() > c.x && t.rect.x < c.right();
        if !visible(t) || on_stage {
            continue;
        }
        if let Some(b) = &t.bounds {
            assert!(inside(&t.rect, b, TOL), "{}: text {:?} {:?} leaves its box {b:?}", r.tag(what), t.text, t.rect);
            let ellipsized = (b.h - 52.0).abs() < 0.5;
            // (and the status line under the stage, which ellipsizes in a narrow window by design)
            let in_panel = t.rect.x >= r.app.geo().panel.x - 1.0 && t.rect.y >= r.app.geo().panel.y;
            if whole_labels && !ellipsized && in_panel {
                assert_eq!(t.text, t.shown, "{}: text {:?} is truncated to {:?} (box {b:?})", r.tag(what), t.text, t.shown);
            }
        }
        let p = r.app.geo().panel;
        if t.rect.x >= p.x - 1.0 && t.rect.y >= p.y {
            assert!(t.rect.right() <= p.right() + TOL, "{}: text {:?} {:?} runs past the panel edge {}", r.tag(what), t.text, t.rect, p.right());
        }
        if fits {
            assert!(!clipped_by(t), "{}: text {:?} {:?} is cut by the clip {:?} on a screen that needs no scrolling", r.tag(what), t.text, t.rect, t.clip);
        }
    }
}

/// Texts drawn in the panel never overlap each other.
fn texts_apart(r: &Rig, texts: &[TextDraw], what: &str) {
    let p = r.app.geo().panel;
    let v: Vec<&TextDraw> = texts.iter().filter(|t| visible(t) && t.rect.x >= p.x && t.rect.right() <= p.right() + 1.0 && t.rect.y >= p.y && t.rect.bottom() <= p.bottom() + 40.0).collect();
    for (i, a) in v.iter().enumerate() {
        for b in &v[i + 1..] {
            // line boxes of stacked lines may touch; a real collision shares more than a few units of area
            // only what is visible through each text's clip counts: a line scrolled under the header is cut there
            let i = a.rect.intersect(&a.clip).intersect(&b.rect.intersect(&b.clip));
            // (line boxes are a little taller than the 1.3 line step, so stacked lines may share a few units)
            assert!(!(i.w > 1.0 && i.h > 3.0), "{}: text {:?} {:?} overlaps {:?} {:?}", r.tag(what), a.text, a.rect, b.text, b.rect);
        }
    }
}

fn page_checks(r: &mut Rig, name: &str) {
    let view = r.app.geo().grid;
    let tag = r.tag(name);
    assert!(view.h > 0.0 && inside(&view, &r.app.geo().panel, TOL), "{tag}: {view:?}");
    let mut first = None;
    for down in [false, true, false] {
        r.wheel_to(down);
        let texts = r.text_on_screen();
        let g = r.app.geo();
        let hits: Vec<_> = ctls(r).into_iter().map(|(c, b)| (format!("{c:?}"), b))
            .chain(g.looks.iter().enumerate().map(|(i, b)| (format!("look {i}"), *b))).collect();
        no_overlap(r, &hits, name);
        let mut lines = texts.iter().filter(|t| {
            if r.app.tab == Tab::Face {
                t.rect.x >= view.x && t.rect.y >= view.y && t.rect.y < view.bottom()
            } else {
                inside(&t.clip, &view, TOL) && inside(&view, &t.clip, TOL)
            }
        }).map(|t| (t.text.as_str(), t.rect)).peekable();
        assert!(lines.peek().is_some(), "{tag}: no page text drawn");
        let mut top = f32::INFINITY;
        let mut bottom = f32::NEG_INFINITY;
        for (label, b) in hits.iter().map(|(k, b)| (k.as_str(), *b)).chain(lines) {
            assert!(b.x >= view.x - TOL && b.right() <= view.right() + TOL && b.h <= view.h, "{tag}: {label} {b:?} outside {view:?}");
            top = top.min(b.y);
            bottom = bottom.max(b.bottom());
        }
        if down {
            assert!(bottom <= view.bottom() + TOL, "{tag}: cannot reach {bottom} in {view:?}");
        } else {
            assert!(top >= view.y - TOL, "{tag}: cannot reach {top} in {view:?}");
            assert!((top - *first.get_or_insert(top)).abs() < 1.0, "{tag}: wheel did not return to the top");
        }
        check_texts(r, &texts, name, g.content_h <= view.h + TOL, true);
        texts_apart(r, &texts, name);
    }
}

fn ctls(r: &Rig) -> Vec<(Ctl, Rect)> {
    r.app.geo().spots.0.iter().filter_map(|&(h, b)| if let Hit::Ctl(c) = h { Some((c, b)) } else { None }).collect()
}

fn focused(r: &Rig) -> Option<(Ctl, Rect)> {
    ctls(r).into_iter().find(|(c, _)| r.app.cursor() == Hit::Ctl(*c))
}

/// Walks the Character controls with the keyboard; each step must leave the focused control fully visible, and every
/// control must be reached.
fn character_focus_walk(r: &mut Rig) {
    r.wheel_to(false);
    let mut seen: Vec<Ctl> = vec![];
    let all: Vec<Ctl> = ctls(r).into_iter().map(|c| c.0).collect();
    // a seeded random walk over the four directions: deterministic, and long enough to reach every control of the
    // grids (a fixed key pattern misses cells of a 5 column grid)
    let dirs = [Key::Down, Key::Right, Key::Up, Key::Left];
    let mut rng: u32 = 0x9E37_79B9;
    for _ in 0..360 {
        rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        r.navigate(dirs[(rng >> 24) as usize % 4]);
        if let Some((c, rect)) = focused(r) {
            let v = r.app.geo().grid;
            assert!(inside(&rect, &v, TOL), "{}: focused {c:?} {rect:?} is not inside the viewport {v:?}", r.tag("Character focus"));
            if !seen.contains(&c) {
                seen.push(c);
            }
        }
    }
    for c in &all {
        assert!(seen.contains(c), "{}: {c:?} is never reached by the keyboard (reached {seen:?})", r.tag("Character focus"));
    }
}

fn character(w: u32, h: u32, ui: f32, worst: bool, studio: bool) {
    let mut r = rig(w, h, ui, worst, studio);
    r.goto(Tab::Character);
    page_checks(&mut r, if worst { "Character (hook banner, studio entry)" } else { "Character" });
    if studio {
        assert!(r.app.pos(Hit::Ctl(Ctl::Studio)).is_some());
    }
    assert!(r.app.pos(Hit::Ctl(Ctl::Models)).is_some());
    character_focus_walk(&mut r);
}

#[test]
fn the_character_screen_never_clips_at_any_scale_and_size() {
    for (w, h, _) in SIZES {
        for ui in SCALES {
            character(w, h, ui, true, true);
            character(w, h, ui, false, false);
            character(w, h, ui, false, true);
        }
    }
}

fn plain(w: u32, h: u32, ui: f32, tab: Tab, name: &str) {
    let mut r = rig(w, h, ui, false, true);
    r.goto(tab);
    page_checks(&mut r, name);
}

#[test]
fn the_locked_body_and_face_screens_never_clip() {
    for (w, h, _) in SIZES {
        for ui in SCALES {
            plain(w, h, ui, Tab::Body, "Body");
            plain(w, h, ui, Tab::Face, "Face");
        }
    }
}

fn looks_rig(w: u32, h: u32, ui: f32, saved: usize) -> Rig {
    let mut r = rig(w, h, ui, true, true);
    for i in 0..saved {
        let look = r.app.status_view().committed.clone();
        r.app.lead.saved.push((format!("Look {:02}", i + 1), look));
    }
    r.goto(Tab::Looks);
    r
}

#[test]
fn the_looks_screen_never_clips_empty_or_full() {
    for (w, h, _) in SIZES {
        for ui in SCALES {
            for saved in [0usize, 1, 5] {
                let mut r = looks_rig(w, h, ui, saved);
                page_checks(&mut r, &format!("Looks ({saved} saved)"));
                // keyboard: down the outfit buttons and the saved looks; the selection stays visible
                r.wheel_to(false);
                for _ in 0..12 {
                    r.navigate(Key::Down);
                    let g = r.app.geo();
                    let v = r.app.geo().grid;
                    if let Some((c, rect)) = focused(&r) {
                        assert!(inside(&rect, &v, TOL), "{}: focused {c:?} {rect:?} outside {v:?}", r.tag("Looks focus"));
                    } else if saved > 0 {
                        let rect = g.looks[r.app.look_selected()];
                        assert!(inside(&rect, &v, TOL), "{}: selected look {} {rect:?} outside {v:?}", r.tag("Looks focus"), r.app.look_selected());
                    }
                }
                if saved > 0 {
                    // Apply / Delete / New stay on screen with the selected look
                    let v = r.app.geo().grid;
                    r.wheel_to(true);
                    for (a, rect) in r.app.geo().look_btns.clone() {
                        assert!(inside(&rect, &v, TOL), "{}: {a:?} {rect:?} outside {v:?}", r.tag("Looks buttons"));
                    }
                }
            }
        }
    }
}

#[test]
fn the_browser_tabs_keep_a_usable_grid_and_scroll_focus_into_view() {
    for (w, h, _) in SIZES {
        for ui in SCALES {
            for tab in [Tab::Clothing, Tab::Hair, Tab::Headwear, Tab::Accessories, Tab::Tattoos] {
                let mut r = rig(w, h, ui, false, true);
                r.goto(tab);
                let what = format!("{tab:?} browser");
                let g = r.app.geo().clone();
                let p = g.panel;
                let mut fixed: Vec<(String, Rect)> = vec![("search".into(), g.search), ("chips".into(), g.chips_clip), ("count".into(), g.count)];
                for (i, t) in g.toggles.iter().enumerate() {
                    fixed.push((format!("toggle{i}"), *t));
                }
                if let Some(l) = g.wear_label {
                    fixed.push(("wear_label".into(), l));
                }
                for (i, (_, w)) in g.wear.iter().enumerate() {
                    fixed.push((format!("wear{i}"), *w));
                }
                if let Some((_, m)) = g.wear_more {
                    fixed.push(("wear_more".into(), m));
                }
                fixed.push(("grid".into(), g.grid));
                if let Some(s) = g.strip {
                    fixed.push(("strip".into(), s));
                }
                for (n, b) in &fixed {
                    assert!(inside(b, &p, TOL), "{}: {n} {b:?} outside the panel {p:?}", r.tag(&what));
                }
                no_overlap(&r, &fixed, &what);
                assert!(g.grid.h >= g.card_h, "{}: the grid ({}) is shorter than one card ({})", r.tag(&what), g.grid.h, g.card_h);
                // keyboard focus walks the grid; the focused card is always fully inside the grid
                for _ in 0..30 {
                    if r.app.result_count() == 0 { break; }
                    r.navigate(Key::Down);
                    let g = r.app.geo();
                    let (_, rect) = g.cards.iter().find(|(i, _)| *i == r.app.focus_index()).expect("focused card left the grid");
                    assert!(inside(rect, &g.grid, TOL), "{}: focused card {rect:?} not inside the grid {:?}", r.tag(&what), g.grid);
                }
                let texts = r.text_on_screen();
                check_texts(&r, &texts, &what, false, false);
            }
        }
    }
}

#[test]
fn the_studio_panel_stays_inside_its_dock_or_scrolls() {
    for (w, h, _) in SIZES {
        for ui in SCALES {
            for gate in [calm(), cac_core::GateInfo::default()] {
                let mut r = rig(w, h, ui, false, true);
                let sample = cac_core::StudioSample { gate, clock_readable: true };
                cac_ui::studio_host::StudioHost::new().tick(&mut r.app, Some(&sample));
                r.app.set_studio_panel_open(true);
                r.step(|i| i.dt_ms = 250);
                let what = "studio panel";
                let l = r.app.studio_panel_layout().expect("layout");
                let area = l.area;
                let mut rects: Vec<(String, Rect)> = vec![("primary".into(), l.primary)];
                for (e, c) in &l.cards {
                    rects.push((format!("{e:?}"), *c));
                }
                if let Some(banner) = l.banner {
                    rects.push(("banner".into(), banner));
                }
                for (n, b) in &rects {
                    assert!(b.x >= area.x - TOL && b.right() <= area.right() + TOL, "{}: {n} {b:?} leaves the dock {area:?} horizontally", r.tag(what));
                }
                no_overlap(&r, &rects, what);
                r.step(|i| i.keys = vec![Key::Down]);
                let button = r.app.studio_panel_layout().expect("focused").primary;
                assert!(button.y >= area.y - TOL && button.bottom() <= area.bottom() + TOL, "{}: {button:?} outside {area:?}", r.tag(what));
            }
        }
    }
}

#[test]
fn the_model_browser_stays_inside_its_dock_or_scrolls() {
    for (w, h, _) in SIZES {
        for ui in SCALES {
            let mut r = rig(w, h, ui, false, true);
            let cat = ModelCatalog::from_tsv(&model_tsv(60)).unwrap();
            r.app.set_model_catalog(&cat);
            r.app.set_model_browser_open(true);
            r.step(|i| i.dt_ms = 250);
            let what = "model browser";
            let l = r.app.model_browser_layout().expect("layout");
            let area = l.area;
            let mut rects: Vec<(String, Rect)> = vec![("search".into(), l.search), ("show_unnamed".into(), l.show_unnamed), ("show_vehicles".into(), l.show_vehicles), ("list".into(), l.list), ("switch_back".into(), l.switch_back), ("apply".into(), l.apply)];
            for (k, b) in &l.kinds {
                rects.push((format!("{k:?}"), *b));
            }
            for (k, b) in &l.levels {
                rects.push((format!("{k:?}"), *b));
            }
            for (m, b) in &l.mechs {
                rects.push((format!("{m:?}"), *b));
            }
            for (n, b) in &rects {
                assert!(b.x >= area.x - TOL && b.right() <= area.right() + TOL, "{}: {n} {b:?} leaves the dock {area:?} horizontally", r.tag(what));
            }
            no_overlap(&r, &rects, what);
            // the wheel (over the right-hand column or the single column) reaches every control
            r.scroll_dock(((area.x + area.w * 0.8) * r.app.scale(), (area.y + area.h * 0.2) * r.app.scale()));
            let l = r.app.model_browser_layout().expect("layout");
            let lastc = [l.apply, l.apply_note, l.state_rows[2], l.state_note].iter().map(|x| x.bottom()).fold(f32::MIN, f32::max);
            if l.wide {
                assert!(l.apply.bottom() <= area.bottom() + TOL, "{}: Apply {:?} below the dock {area:?}", r.tag(what), l.apply);
            } else {
                assert!(lastc <= area.bottom() + TOL, "{}: the last block ends at {lastc} below the dock bottom {}", r.tag(what), area.bottom());
            }
        }
    }
}

fn model_tsv(n: usize) -> String {
    let mut s = String::from("# c\n0x6b13b6b43f959856\tplayer_story000_00\tLucia\tplayer\tplayer\tkerosene,menyoo\n0xfbf1dae41545b75d\tplayer_story000_01\tJason\tplayer\tplayer\tmenyoo\n");
    for i in 0..n {
        s.push_str(&format!("0x{:016x}\tcs_ped{i}\tPerson {i}\tped\tnpc\tmenyoo\n", 0x1000 + i));
    }
    s
}
