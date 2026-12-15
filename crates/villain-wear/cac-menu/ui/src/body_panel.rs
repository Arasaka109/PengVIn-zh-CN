//! The Body screen's sliders (owner 2026-12-10: body sliders now). A widget over `cac_body_pure::shared`: the DLL
//! publishes what the game holds (the character's own values, whether a ped stands), this draws the sliders and writes
//! the player's choices back. It depends on no game code. Method credit "KLVS and Z-ROX", control names SixNG
//! (findings/CJ-body-shape.NOTICE-additions.md).
//!
//! Slider position is the change from the character's own value (centre mark = own). Size is whole-body scale:
//! allowed down to 0.80, never above 1.25 (fixed in `cac_body_pure`).
//! Pointer: press on a track and drag, press on the value to put that slider back, wheel scrolls.
//! Pad / keyboard (`key`): Up / Down pick a row (the Reset all button first), Left / Right change a slider by a step (the
//! host repeats a held direction), A puts the slider back or presses Reset all.

use cac_body_pure as bp;
use cac_body_pure::fitness as fit;
use cac_body_pure::jiggle as jg;
use cac_body_pure::shared;

use crate::app::Key;
use crate::canvas::Rect;
use crate::gfx::{Align, Gfx};
use crate::text::Weight;
use crate::theme::*;

const ROW_H: f32 = 64.0;
const HEAD_H: f32 = 56.0;
const LABEL_W: f32 = 270.0;
const VALUE_W: f32 = 130.0;
const TOP_H: f32 = 76.0;
/// Fraction of the track either side of the own-value mark in which a drag snaps to "own".
const SNAP: f32 = 0.025;
/// A Left / Right step, as a fraction of the track (smaller than `SNAP`'s span would hide: keys land on own exactly).
const STEP: f32 = 0.02;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Row {
    Size,
    Head(bp::Group),
    Slider(usize),
    /// Native game physique attributes (Weight = 14, Muscle = 29; Kerosene 0.12.0).
    FitnessHead,
    Fitness(usize),
    /// The Bounce section (`jiggle = on`; Modmee jiggle.inc, KLVS and Z-ROX): its heading and its four sliders.
    BounceHead,
    Bounce(usize),
}

fn fit_live() -> bool {
    let g = fit::lock();
    g.enabled && g.ready
}

fn rows() -> Vec<Row> {
    let mut v = vec![Row::Size];
    if fit_live() {
        v.push(Row::FitnessHead);
        v.extend((0..fit::CTLS.len()).map(Row::Fitness));
    }
    for g in bp::Group::ORDER {
        v.push(Row::Head(g));
        for (i, s) in bp::SLIDERS.iter().enumerate() {
            if s.group == g {
                v.push(Row::Slider(i));
            }
        }
    }
    if jg::lock().enabled {
        v.push(Row::BounceHead);
        v.extend((0..jg::JG_CTLS.len()).map(Row::Bounce));
    }
    v
}

fn row_h(r: Row) -> f32 {
    if matches!(r, Row::Head(_) | Row::FitnessHead | Row::BounceHead) {
        HEAD_H
    } else {
        ROW_H
    }
}

/// What the screen needs of the shared state, copied once per frame.
struct View {
    ready: bool,
    reason: String,
    own: Option<f32>,
    ov: bp::Overrides,
    base: Vec<(u32, f32)>,
    let_go: Vec<u32>,
}

fn view() -> View {
    let g = shared::lock();
    View { ready: g.enabled && g.ready, reason: g.reason.clone(), own: g.own_size, ov: g.ov.clone(), base: g.base.clone(), let_go: g.let_go.clone() }
}

impl View {
    fn base(&self, id: u32) -> f32 {
        self.base.iter().find(|(i, _)| *i == id).map_or(0.0, |(_, v)| *v)
    }
    /// (position, lo, hi) of a row.
    fn track(&self, r: Row) -> (f32, f32, f32) {
        match r {
            Row::Size => {
                let own = self.own.unwrap_or(1.0);
                (self.ov.size.unwrap_or(own), bp::size_floor(self.own), bp::CC_MAX_SIZE)
            }
            Row::Slider(i) => {
                let b = |id: u32| self.base(id);
                let k = bp::SLIDERS[i].kind;
                let (lo, hi) = bp::range(k, &b);
                (bp::position(k, &b, &self.ov), lo, hi)
            }
            Row::Fitness(i) => (fit::lock().values[i] as f32, fit::MIN_RANK as f32, fit::MAX_RANK as f32),
            Row::Bounce(i) => (jg::lock().values.0[i], jg::JG_CTLS[i].lo, jg::JG_CTLS[i].hi),
            Row::Head(_) | Row::FitnessHead | Row::BounceHead => (0.0, 0.0, 1.0),
        }
    }
    /// The row's "own" value: size its own, fitness its loaded rank, bounce its default, sliders 0.
    fn own_at(&self, r: Row) -> f32 {
        match r {
            Row::Size => self.own.unwrap_or(1.0),
            Row::Fitness(_) => fit::DEFAULT_RANK as f32,
            Row::Bounce(i) => jg::JG_CTLS[i].def,
            _ => 0.0,
        }
    }
    /// Where "own" sits on the track, 0..1.
    fn own_mark(&self, r: Row) -> f32 {
        let (_, lo, hi) = self.track(r);
        let at = self.own_at(r);
        if hi > lo {
            ((at - lo) / (hi - lo)).clamp(0.0, 1.0)
        } else {
            0.0
        }
    }
    fn let_go(&self, r: Row) -> bool {
        matches!(r, Row::Slider(i) if bp::SLIDERS[i].kind.ids().iter().any(|id| self.let_go.contains(id)))
    }
}

/// Sliders are live: the feature is on, its game routines matched, and a ped stands.
pub fn available() -> bool {
    shared::available()
}

/// The feature is on and its game routines matched (the DLL may not have a ped yet): the screen shows the sliders
/// (dimmed with the reason) instead of the locked rows.
pub fn enabled() -> bool {
    shared::lock().enabled || fit_live() || jg::lock().enabled
}

fn row_live(r: Row) -> bool {
    match r {
        Row::Bounce(_) => jg::lock().enabled,
        Row::Fitness(_) => fit_live(),
        Row::Size | Row::Slider(_) => shared::available(),
        Row::Head(_) | Row::FitnessHead | Row::BounceHead => false,
    }
}

#[derive(Default)]
pub struct BodyPanel {
    scroll: f32,
    drag: Option<Row>,
    /// Pad / keyboard focus: index into `focus_list()`.
    focus: usize,
}

/// The rows the pad can stop on: `None` = the Reset all button, then Size and the sliders.
fn focus_list() -> Vec<Option<Row>> {
    let mut v = vec![None];
    v.extend(rows().into_iter().filter(|r| !matches!(r, Row::Head(_) | Row::FitnessHead | Row::BounceHead)).map(Some));
    v
}

/// The position after a Left / Right step of `dir` (+1 / -1) from `pos` on a track `lo..hi` whose own value is `own`.
/// Crossing (or reaching) own lands on own exactly, so the character's own value is always one step away; the result
/// stays inside the track.
fn step_pos(pos: f32, lo: f32, hi: f32, own: f32, dir: f32) -> f32 {
    let new = (pos + dir * STEP * (hi - lo)).clamp(lo, hi);
    if (pos - own) * (new - own) <= 0.0 && (pos - own).abs() > 1e-6 {
        own
    } else {
        new
    }
}

impl BodyPanel {
    pub fn new() -> BodyPanel {
        BodyPanel::default()
    }

    pub fn clear_drag(&mut self) {
        self.drag = None;
    }

    fn reset_all() {
        shared::ui_reset_all();
        fit::ui_reset_all();
        if jg::lock().enabled {
            for (i, c) in jg::JG_CTLS.iter().enumerate() {
                jg::ui_set(i, c.def);
            }
        }
    }

    pub fn content_h(&self) -> f32 {
        TOP_H + rows().into_iter().map(row_h).sum::<f32>() + 20.0
    }

    fn clamp_scroll(&mut self, view: Rect) {
        self.scroll = self.scroll.clamp(0.0, (self.content_h() - view.h).max(0.0));
    }

    /// Row rectangles against `view` (scrolled), top row first.
    fn layout(&self, view: Rect) -> Vec<(Row, Rect)> {
        let mut y = view.y + TOP_H - self.scroll;
        rows()
            .into_iter()
            .map(|r| {
                let rect = Rect::new(view.x + PAD, y, view.w - 2.0 * PAD - 16.0, row_h(r));
                y += row_h(r);
                (r, rect)
            })
            .collect()
    }

    fn reset_button(view: Rect) -> Rect {
        Rect::new(view.right() - PAD - 16.0 - 190.0, view.y + 14.0, 190.0, 44.0)
    }

    fn track_rect(r: Rect) -> Rect {
        Rect::new(r.x + LABEL_W, r.y + 29.0, (r.w - LABEL_W - VALUE_W).max(10.0), 6.0)
    }

    /// Pad / keyboard. True when the key was used. `view` = the widget's rectangle (for scrolling the focus into view).
    pub fn key(&mut self, view: Rect, k: Key) -> bool {
        let list = focus_list();
        self.focus = self.focus.min(list.len() - 1);
        match k {
            Key::Up => self.focus = self.focus.saturating_sub(1),
            Key::Down => self.focus = (self.focus + 1).min(list.len() - 1),
            Key::Left | Key::Right => {
                if let (Some(r), true) = (list[self.focus], shared::available() || matches!(list[self.focus], Some(Row::Bounce(_) | Row::Fitness(_)))) {
                    let v = self::view();
                    let (pos, lo, hi) = v.track(r);
                    let own = v.own_at(r);
                    let new = step_pos(pos, lo, hi, own, if k == Key::Right { 1.0 } else { -1.0 });
                    Self::put(r, if (new - own).abs() <= 1e-6 { None } else { Some(new) });
                }
            }
            Key::Accept => match list[self.focus] {
                None => Self::reset_all(),
                Some(r) => Self::put(r, None),
            },
            _ => return false,
        }
        self.scroll_to_focus(view);
        true
    }

    fn scroll_to_focus(&mut self, view: Rect) {
        let Some(Some(r)) = focus_list().get(self.focus).copied() else {
            self.scroll = 0.0;
            return;
        };
        if let Some((_, rect)) = self.layout(view).into_iter().find(|(x, _)| *x == r) {
            if rect.y < view.y + TOP_H {
                self.scroll -= view.y + TOP_H - rect.y;
            } else if rect.bottom() > view.bottom() - 10.0 {
                self.scroll += rect.bottom() - view.bottom() + 10.0;
            }
        }
        self.clamp_scroll(view);
    }

    /// `pad`: the pad / keyboard is the active device, so the focus ring shows.
    pub fn draw(&self, g: &mut Gfx, view: Rect, pad: bool) {
        let fl = focus_list();
        let focus = if pad { fl.get(self.focus).copied() } else { None };
        let v = self::view();
        g.clip(view);
        let note = if !v.ready {
            if v.reason.is_empty() { "Waiting for the character to stand. Sliders work once it does.".to_string() } else { v.reason.clone() }
        } else {
            "Changes preview live on the character in front of you; press Wear to save.".to_string()
        };
        g.text(&note, view.x + PAD, view.y + 24.0, T_BODY - 2.0, Weight::Regular, if v.ready { MIST_DIM } else { WARNING });
        let rb = Self::reset_button(view);
        g.rrect(rb, RADIUS, STEEL_HI);
        g.text_in("Reset all", rb, T_BODY, Weight::Semibold, if v.ready { IVORY } else { MIST_DIM }, Align::Center);
        if focus == Some(None) {
            g.stroke(rb.inset(-3.0), RADIUS + 3.0, 3.0, CHAMPAGNE_HI);
        }
        g.unclip();
        let body = Rect::new(view.x, view.y + TOP_H, view.w, (view.h - TOP_H).max(0.0));
        g.clip(body);
        for (r, rect) in self.layout(view) {
            if rect.bottom() < body.y || rect.y > body.bottom() {
                continue;
            }
            match r {
                Row::Head(gr) => {
                    g.text(gr.label(), rect.x, rect.y + 20.0, T_SECTION, Weight::Semibold, CHAMPAGNE);
                    g.line(rect.x, rect.bottom() - 6.0, rect.right(), rect.bottom() - 6.0, 1.0, STEEL);
                }
                Row::FitnessHead => {
                    g.text("Physique (Lucia & Jason only — does not affect NPC models)", rect.x, rect.y + 20.0, T_SECTION, Weight::Semibold, CHAMPAGNE);
                    g.line(rect.x, rect.bottom() - 6.0, rect.right(), rect.bottom() - 6.0, 1.0, STEEL);
                }
                Row::BounceHead => {
                    g.text("Bounce", rect.x, rect.y + 20.0, T_SECTION, Weight::Semibold, CHAMPAGNE);
                    g.line(rect.x, rect.bottom() - 6.0, rect.right(), rect.bottom() - 6.0, 1.0, STEEL);
                }
                _ => {
                    self.draw_row(g, &v, r, rect);
                    if focus == Some(Some(r)) {
                        g.stroke(rect.inset(-3.0), RADIUS, 3.0, CHAMPAGNE_HI);
                    }
                }
            }
        }
        g.unclip();
        // scroll indicator
        let total = self.content_h();
        if total > view.h + 0.5 {
            let track = Rect::new(view.right() - 12.0, view.y + 8.0, 4.0, view.h - 16.0);
            g.rrect(track, 2.0, STEEL.faded(0.5));
            let th = (view.h / total * track.h).max(36.0);
            let ty = track.y + (self.scroll / (total - view.h)).clamp(0.0, 1.0) * (track.h - th);
            g.rrect(Rect::new(track.x, ty, 4.0, th), 2.0, MIST_DIM);
        }
    }

    fn draw_row(&self, g: &mut Gfx, v: &View, r: Row, rect: Rect) {
        let label = match r {
            Row::Size => "Size".to_string(),
            Row::Fitness(i) => fit::CTLS[i].label.to_string(),
            Row::Slider(i) => bp::SLIDERS[i].label.to_string(),
            Row::Bounce(i) => jg::JG_CTLS[i].label.to_string(),
            Row::Head(_) | Row::FitnessHead | Row::BounceHead => return,
        };
        let live = match r {
            Row::Bounce(_) => jg::lock().enabled,
            Row::Fitness(_) => fit_live(),
            _ => v.ready,
        };
        let (pos, lo, hi) = v.track(r);
        let tr = Self::track_rect(rect);
        let t = if hi > lo { ((pos - lo) / (hi - lo)).clamp(0.0, 1.0) } else { 0.0 };
        let mark = v.own_mark(r);
        let held = v.let_go(r);
        g.text(&label, rect.x, rect.y + 18.0, T_BODY, Weight::Regular, if live { MIST } else { MIST_DIM });
        g.rrect(tr, 3.0, STEEL.faded(0.7));
        // the own-value mark
        g.rrect(Rect::new(tr.x + tr.w * mark - 1.0, tr.y - 7.0, 2.0, 20.0), 1.0, MIST_DIM);
        let changed = match r {
            Row::Size => v.ov.size.is_some(),
            Row::Fitness(i) => fit::lock().values[i] != fit::DEFAULT_RANK,
            Row::Bounce(i) => (pos - jg::JG_CTLS[i].def).abs() > 1e-6,
            _ => pos.abs() > bp::EPS,
        };
        if changed && live {
            let (a, b) = (tr.x + tr.w * mark.min(t), tr.x + tr.w * mark.max(t));
            g.rrect(Rect::new(a, tr.y, (b - a).max(2.0), tr.h), 3.0, CHAMPAGNE.faded(0.8));
        }
        let knob = if !live { STEEL_HI } else if self.drag == Some(r) { CHAMPAGNE_HI } else if changed { CHAMPAGNE } else { MIST };
        g.circle(tr.x + tr.w * t, tr.y + 3.0, 11.0, knob);
        let text = match r {
            Row::Size => format!("{:.3}x", pos),
            Row::Fitness(_) => format!("{}", pos.round() as i32),
            Row::Bounce(_) => format!("{:.2}", pos),
            _ => format!("{:+.2}", pos),
        };
        let vr = Rect::new(rect.right() - VALUE_W + 20.0, rect.y, VALUE_W - 20.0, ROW_H);
        g.text_in(&text, vr, T_BODY, Weight::Regular, if held { WARNING } else if changed { IVORY } else { MIST_DIM }, Align::Right);
        if held {
            g.text("held by the game", rect.x + LABEL_W, rect.y + 46.0, T_CAPTION, Weight::Regular, WARNING);
        }
    }

    /// Pointer handling, design coordinates. `click`: the press edge; `down`: the button is held. True when the
    /// pointer was used here (the caller should not also scroll or click behind it).
    pub fn update(&mut self, view: Rect, mouse: Option<(f32, f32)>, down: bool, click: bool, wheel: f32) -> bool {
        if !down {
            self.drag = None;
        }
        let inside = mouse.is_some_and(|(x, y)| view.contains(x, y));
        let mut used = false;
        if wheel != 0.0 && inside {
            self.scroll += wheel * 120.0; // as the wardrobe grid: the app adds the wheel
            used = true;
        }
        self.clamp_scroll(view);
        let Some((mx, my)) = mouse else { return used };
        let any_live = shared::available() || fit_live() || jg::lock().enabled;
        if !any_live {
            return used || inside && click;
        }
        if click && inside {
            used = true;
            if Self::reset_button(view).contains(mx, my) {
                Self::reset_all();
                return true;
            }
            if my >= view.y + TOP_H {
                for (r, rect) in self.layout(view) {
                    if !row_live(r) || !rect.contains(mx, my) {
                        continue;
                    }
                    let tr = Self::track_rect(rect);
                    if mx >= tr.x - 14.0 && mx <= tr.right() + 14.0 {
                        self.drag = Some(r);
                    } else if mx > tr.right() + 14.0 {
                        // the value: back to the character's own
                        Self::put(r, None);
                    }
                    break;
                }
            }
        }
        if let (Some(r), true) = (self.drag, down || click) {
            used = true;
            if let Some((_, rect)) = self.layout(view).into_iter().find(|(x, _)| *x == r) {
                let tr = Self::track_rect(rect);
                let t = ((mx - tr.x) / tr.w).clamp(0.0, 1.0);
                let v = self::view();
                let (_, lo, hi) = v.track(r);
                let mut pos = lo + t * (hi - lo);
                let own_pos = v.own_at(r);
                if (pos - own_pos).abs() <= SNAP * (hi - lo) {
                    Self::put(r, None);
                } else {
                    if r == Row::Size {
                        pos = pos.clamp(lo, hi);
                    }
                    Self::put(r, Some(pos));
                }
            }
        }
        used
    }

    /// `None` = the character's own.
    fn put(r: Row, pos: Option<f32>) {
        match r {
            Row::Size => {
                shared::ui_set_size(pos);
            }
            Row::Slider(i) => {
                shared::ui_set_slider(i, pos.unwrap_or(0.0));
            }
            Row::Fitness(i) => match pos {
                Some(v) => {
                    fit::ui_set(i, v.round() as i32);
                }
                None => {
                    fit::ui_reset_one(i);
                }
            },
            Row::Bounce(i) => {
                jg::ui_set(i, pos.unwrap_or(jg::JG_CTLS[i].def));
            }
            Row::Head(_) | Row::FitnessHead | Row::BounceHead => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn step_lands_on_own_when_crossing() {
        // track -0.5..1.5 (span 2.0), step 0.04; own 0
        assert!((step_pos(0.02, -0.5, 1.5, 0.0, -1.0)).abs() < 1e-9, "crossing own stops on it");
        assert!((step_pos(0.0, -0.5, 1.5, 0.0, 1.0) - 0.04).abs() < 1e-6, "from own it moves off");
        assert!((step_pos(0.0, -0.5, 1.5, 0.0, -1.0) + 0.04).abs() < 1e-6);
        assert_eq!(step_pos(1.5, -0.5, 1.5, 0.0, 1.0), 1.5, "clamped at the end");
        assert_eq!(step_pos(-0.5, -0.5, 1.5, 0.0, -1.0), -0.5);
    }

    #[test]
    fn focus_list_starts_at_reset_and_skips_headings() {
        let _g = crate::GLOBAL_BODY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let l = focus_list();
        assert_eq!(l[0], None);
        assert_eq!(l[1], Some(Row::Size));
        assert!(l.iter().flatten().all(|r| !matches!(r, Row::Head(_))));
        assert_eq!(l.len(), 2 + bp::SLIDERS.len());
    }

    #[test]
    fn fitness_enabled_does_not_deadlock_rows_or_enabled() {
        let _g = crate::GLOBAL_BODY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev = fit::lock().clone();
        {
            let mut g = fit::lock();
            g.enabled = true;
            g.ready = true;
            g.lead = Some(0);
            g.values = [70, 50];
            g.own = [50, 50];
        }
        assert!(enabled());
        assert!(row_live(Row::Fitness(0)));
        assert!(rows().contains(&Row::Fitness(0)));
        *fit::lock() = prev;
    }
}
