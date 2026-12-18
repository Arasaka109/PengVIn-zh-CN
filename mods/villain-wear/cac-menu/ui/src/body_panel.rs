//! The Body screen's sliders (owner 2026-12-10: body sliders now). A widget over `cac_body_pure::shared`: the DLL
//! publishes what the title holds (the character's own values, whether a ped stands), this draws the sliders and writes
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
use cac_body_pure::skin as sk;

use crate::app::Key;
use crate::canvas::Rect;
use crate::gfx::{Align, Gfx};
use crate::text::Weight;
use crate::theme::*;

const SWATCH_H: f32 = 140.0;
const ROW_H: f32 = 64.0;
/// A section heading (Overall, Upper body, Lower body, Bounce): space above, the rule below.
const SECT_H: f32 = 70.0;
/// A group heading inside a section (Chest, Legs, Physique ...).
const GROUP_H: f32 = 44.0;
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
    /// A section heading: the four blocks of the Body page.
    Section(Sect),
    /// A group heading inside a section.
    Head(bp::Group),
    Slider(usize),
    /// Native game physique attributes (Weight = 14, Muscle = 29; Kerosene 0.12.0).
    FitnessHead,
    Fitness(usize),
    /// The Bounce section (`jiggle = on`; Modmee jiggle.inc, KLVS and Z-ROX): its four sliders.
    Bounce(usize),
    /// The Skin page (`skin_tone = on`; Modmee skin.inc, KLVS and Z-ROX): the named swatches, then the sliders.
    Swatches,
    Skin(usize),
}

/// The four blocks of the Body page, in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sect {
    Overall,
    Upper,
    Lower,
    Bounce,
}

impl Sect {
    fn label(self) -> &'static str {
        match self {
            Sect::Overall => "Overall",
            Sect::Upper => "Upper Body",
            Sect::Lower => "Lower Body",
            Sect::Bounce => "Bounce",
        }
    }
}

/// The slider groups under Upper body and Lower body, in the order shown (together: every group of `bp::Group::ORDER`).
const UPPER: [bp::Group; 5] = [bp::Group::Chest, bp::Group::ArmsShoulders, bp::Group::Back, bp::Group::NeckHead, bp::Group::BellyWaist];
const LOWER: [bp::Group; 2] = [bp::Group::HipsButt, bp::Group::Legs];

fn group_label(g: bp::Group) -> &'static str {
    match g {
        bp::Group::BellyWaist => "Belly & Waist",
        bp::Group::HipsButt => "Hips & Butt",
        bp::Group::ArmsShoulders => "Arms & Shoulders",
        other => other.label(),
    }
}

/// Short Title Case slider label (the title's control names are lower case, one has a colon).
fn nice(label: &str) -> String {
    if label == "Breast shape: round" {
        return "Breast Roundness".to_string();
    }
    label
        .split(' ')
        .map(|w| {
            let mut c = w.chars();
            c.next().map_or(String::new(), |f| f.to_uppercase().chain(c).collect())
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Bounce rows are under the Bounce heading: the word "bounce" is not repeated.
fn bounce_label(i: usize) -> &'static str {
    match jg::JG_CTLS[i].key {
        "breast" => "Breasts",
        "butt" => "Butt",
        "soft" => "Softness",
        "settle" => "Settling",
        _ => jg::JG_CTLS[i].label,
    }
}

/// Which page a panel shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Part {
    #[default]
    Body,
    Skin,
}

fn fit_live() -> bool {
    let g = fit::lock();
    g.enabled && g.ready
}

fn rows(part: Part) -> Vec<Row> {
    if part == Part::Skin {
        let mut v = Vec::new();
        if sk::lock().enabled {
            v.push(Row::Swatches);
            v.extend((0..sk::SK_CTLS.len()).map(Row::Skin));
        }
        return v;
    }
    let mut v = vec![Row::Section(Sect::Overall), Row::Size];
    if fit_live() {
        v.push(Row::FitnessHead);
        v.extend((0..fit::CTLS.len()).map(Row::Fitness));
    }
    for (sect, groups) in [(Sect::Upper, &UPPER[..]), (Sect::Lower, &LOWER[..])] {
        v.push(Row::Section(sect));
        for &g in groups {
            v.push(Row::Head(g));
            for (i, s) in bp::SLIDERS.iter().enumerate() {
                if s.group == g {
                    v.push(Row::Slider(i));
                }
            }
        }
    }
    if jg::lock().enabled {
        v.push(Row::Section(Sect::Bounce));
        v.extend((0..jg::JG_CTLS.len()).map(Row::Bounce));
    }
    v
}

fn is_head(r: Row) -> bool {
    matches!(r, Row::Section(_) | Row::Head(_) | Row::FitnessHead)
}

fn row_h(r: Row) -> f32 {
    match r {
        Row::Section(_) => SECT_H,
        Row::Head(_) | Row::FitnessHead => GROUP_H,
        Row::Swatches => SWATCH_H,
        _ => ROW_H,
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
            Row::Skin(i) => (sk::lock().values.0[i], sk::SK_CTLS[i].lo, sk::SK_CTLS[i].hi),
            Row::Section(_) | Row::Head(_) | Row::FitnessHead | Row::Swatches => (0.0, 0.0, 1.0),
        }
    }
    /// The row's "own" value: size its own, fitness its loaded rank, bounce its default, sliders 0.
    fn own_at(&self, r: Row) -> f32 {
        match r {
            Row::Size => self.own.unwrap_or(1.0),
            Row::Fitness(_) => fit::DEFAULT_RANK as f32,
            Row::Bounce(i) => jg::JG_CTLS[i].def,
            Row::Skin(i) => sk::SK_CTLS[i].def,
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

/// The Skin tab's controls are on (`skin_tone = on`).
pub fn skin_enabled() -> bool {
    sk::lock().enabled
}

fn row_live(r: Row) -> bool {
    match r {
        Row::Bounce(_) => jg::lock().enabled,
        Row::Skin(_) | Row::Swatches => sk::lock().enabled,
        Row::Fitness(_) => fit_live(),
        Row::Size | Row::Slider(_) => shared::available(),
        Row::Section(_) | Row::Head(_) | Row::FitnessHead => false,
    }
}

#[derive(Default)]
pub struct BodyPanel {
    part: Part,
    scroll: f32,
    drag: Option<Row>,
    /// Pad / keyboard focus: index into `focus_list()`.
    focus: usize,
}

/// The rows the pad can stop on: `None` = the Reset all button, then Size and the sliders.
fn focus_list(part: Part) -> Vec<Option<Row>> {
    let mut v = vec![None];
    v.extend(rows(part).into_iter().filter(|r| !is_head(*r)).map(Some));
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

    /// The Skin tab's panel (swatches and the skin sliders).
    pub fn skin() -> BodyPanel {
        BodyPanel { part: Part::Skin, ..BodyPanel::default() }
    }

    pub fn clear_drag(&mut self) {
        self.drag = None;
    }

    /// Reset all: every Body control back to the character's own; the Skin page is separate and has its own Reset.
    fn reset(&self) {
        if self.part == Part::Skin {
            sk::ui_reset();
            return;
        }
        shared::ui_reset_all();
        fit::ui_reset_all();
        if jg::lock().enabled {
            for (i, c) in jg::JG_CTLS.iter().enumerate() {
                jg::ui_set(i, c.def);
            }
        }
    }

    pub fn content_h(&self) -> f32 {
        TOP_H + rows(self.part).into_iter().map(row_h).sum::<f32>() + 20.0
    }

    fn clamp_scroll(&mut self, view: Rect) {
        self.scroll = self.scroll.clamp(0.0, (self.content_h() - view.h).max(0.0));
    }

    /// Row rectangles against `view` (scrolled), top row first.
    fn layout(&self, view: Rect) -> Vec<(Row, Rect)> {
        let mut y = view.y + TOP_H - self.scroll;
        rows(self.part)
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

    /// The swatch chips of the swatch row, five to a line.
    fn swatch_rects(row: Rect) -> Vec<Rect> {
        let (cols, gap) = (5usize, 14.0);
        let w = ((row.w - gap * (cols as f32 - 1.0)) / cols as f32).min(150.0);
        (0..sk::PRESETS.len())
            .map(|i| Rect::new(row.x + (i % cols) as f32 * (w + gap), row.y + 6.0 + (i / cols) as f32 * 58.0, w, 30.0))
            .collect()
    }

    fn track_rect(r: Rect) -> Rect {
        Rect::new(r.x + LABEL_W, r.y + 29.0, (r.w - LABEL_W - VALUE_W).max(10.0), 6.0)
    }

    /// Pad / keyboard. True when the key was used. `view` = the widget's rectangle (for scrolling the focus into view).
    /// The first row has the focus (Up from here goes to the top bar).
    pub fn at_top(&self) -> bool {
        self.focus == 0
    }

    pub fn key(&mut self, view: Rect, k: Key) -> bool {
        let list = focus_list(self.part);
        self.focus = self.focus.min(list.len() - 1);
        match k {
            Key::Up => self.focus = self.focus.saturating_sub(1),
            Key::Down => self.focus = (self.focus + 1).min(list.len() - 1),
            Key::Left | Key::Right => {
                if let (Some(r), true) = (list[self.focus], shared::available() || matches!(list[self.focus], Some(Row::Bounce(_) | Row::Fitness(_) | Row::Skin(_) | Row::Swatches))) {
                    if r == Row::Swatches {
                        let dir: i64 = if k == Key::Right { 1 } else { -1 };
                        let at = sk::lock().values.preset_index().map_or(if dir > 0 { -1 } else { sk::PRESETS.len() as i64 }, |i| i as i64);
                        sk::ui_preset((at + dir).clamp(0, sk::PRESETS.len() as i64 - 1) as usize);
                        self.scroll_to_focus(view);
                        return true;
                    }
                    let v = self::view();
                    let (pos, lo, hi) = v.track(r);
                    let own = v.own_at(r);
                    let new = step_pos(pos, lo, hi, own, if k == Key::Right { 1.0 } else { -1.0 });
                    Self::put(r, if (new - own).abs() <= 1e-6 { None } else { Some(new) });
                }
            }
            Key::Accept => match list[self.focus] {
                None => self.reset(),
                Some(Row::Swatches) => {
                    sk::ui_reset();
                }
                Some(r) => Self::put(r, None),
            },
            _ => return false,
        }
        self.scroll_to_focus(view);
        true
    }

    fn scroll_to_focus(&mut self, view: Rect) {
        let Some(Some(r)) = focus_list(self.part).get(self.focus).copied() else {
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
        let fl = focus_list(self.part);
        let focus = if pad { fl.get(self.focus).copied() } else { None };
        let v = self::view();
        g.clip(view);
        if self.part == Part::Skin && !sk::lock().enabled {
            g.text("Skin tone is not available right now.", view.x + PAD, view.y + 24.0, T_BODY - 2.0, Weight::Regular, WARNING);
            g.unclip();
            return;
        }
        let note = if !v.ready {
            if v.reason.is_empty() { "Waiting for the character to stand. Sliders work once it does.".to_string() } else { v.reason.clone() }
        } else {
            "Changes preview live on the character in front of you; press Wear to save.".to_string()
        };
        g.text(&note, view.x + PAD, view.y + 24.0, T_BODY - 2.0, Weight::Regular, if v.ready { MIST_DIM } else { WARNING });
        let rb = Self::reset_button(view);
        g.rrect(rb, RADIUS, STEEL_HI);
        g.text_in(if self.part == Part::Skin { "Reset" } else { "Reset all" }, rb, T_BODY, Weight::Semibold, if v.ready { IVORY } else { MIST_DIM }, Align::Center);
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
                Row::Section(sc) => {
                    g.text(sc.label(), rect.x, rect.y + 40.0, T_SECTION, Weight::Semibold, CHAMPAGNE);
                    g.line(rect.x, rect.bottom() - 6.0, rect.right(), rect.bottom() - 6.0, 1.0, STEEL);
                }
                Row::Head(gr) => {
                    g.text(group_label(gr), rect.x, rect.y + 26.0, T_BODY, Weight::Semibold, IVORY);
                }
                Row::FitnessHead => {
                    g.text("Physique", rect.x, rect.y + 26.0, T_BODY, Weight::Semibold, IVORY);
                    g.text_in("Lucia and Jason only", Rect::new(rect.x, rect.y + 6.0, rect.w, 28.0), T_CAPTION, Weight::Regular, MIST_DIM, Align::Right);
                }
                Row::Swatches => {
                    let cur = sk::lock().values.preset_index();
                    for (i, (chip, p)) in Self::swatch_rects(rect).into_iter().zip(sk::PRESETS.iter()).enumerate() {
                        g.rrect(chip, RADIUS, crate::canvas::Color::rgb(u32::from(p.rgb[0]) << 16 | u32::from(p.rgb[1]) << 8 | u32::from(p.rgb[2])));
                        if cur == Some(i) {
                            g.stroke(chip.inset(-3.0), RADIUS + 3.0, 3.0, CHAMPAGNE_HI);
                        }
                        g.text_in(p.name, Rect::new(chip.x - 10.0, chip.bottom() + 2.0, chip.w + 20.0, 22.0), T_CAPTION, Weight::Regular, if cur == Some(i) { IVORY } else { MIST_DIM }, Align::Center);
                    }
                    if focus == Some(Some(r)) {
                        g.stroke(rect.inset(-3.0), RADIUS, 3.0, CHAMPAGNE_HI);
                    }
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
            Row::Fitness(i) => nice(fit::CTLS[i].label.trim_end_matches(" (Game)")),
            Row::Slider(i) => nice(bp::SLIDERS[i].label),
            Row::Bounce(i) => bounce_label(i).to_string(),
            Row::Skin(i) => nice(sk::SK_CTLS[i].label),
            Row::Section(_) | Row::Head(_) | Row::FitnessHead | Row::Swatches => return,
        };
        let live = match r {
            Row::Bounce(_) => jg::lock().enabled,
            Row::Skin(_) => sk::lock().enabled,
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
            Row::Skin(i) => (pos - sk::SK_CTLS[i].def).abs() > 1e-6,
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
            Row::Skin(_) => format!("{:+}", pos.round() as i32),
            _ => format!("{:+.2}", pos),
        };
        let vr = Rect::new(rect.right() - VALUE_W + 20.0, rect.y, VALUE_W - 20.0, ROW_H);
        g.text_in(&text, vr, T_BODY, Weight::Regular, if held { WARNING } else if changed { IVORY } else { MIST_DIM }, Align::Right);
        if held {
            g.text("held by the title", rect.x + LABEL_W, rect.y + 46.0, T_CAPTION, Weight::Regular, WARNING);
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
        let any_live = if self.part == Part::Skin { sk::lock().enabled } else { shared::available() || fit_live() || jg::lock().enabled };
        if !any_live {
            return used || inside && click;
        }
        if click && inside {
            used = true;
            if Self::reset_button(view).contains(mx, my) {
                self.reset();
                return true;
            }
            if my >= view.y + TOP_H {
                for (r, rect) in self.layout(view) {
                    if r == Row::Swatches && rect.contains(mx, my) {
                        if let Some(i) = Self::swatch_rects(rect).iter().position(|c| c.contains(mx, my)) {
                            sk::ui_preset(i);
                        }
                        break;
                    }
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
            Row::Skin(i) => {
                sk::ui_set(i, pos.unwrap_or(sk::SK_CTLS[i].def));
            }
            Row::Section(_) | Row::Head(_) | Row::FitnessHead | Row::Swatches => {}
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
        let l = focus_list(Part::Body);
        assert_eq!(l[0], None);
        assert_eq!(l[1], Some(Row::Size));
        assert!(l.iter().flatten().all(|r| !is_head(*r)));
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
        assert!(rows(Part::Body).contains(&Row::Fitness(0)));
        *fit::lock() = prev;
    }

    /// Heading names of a page, in order.
    fn heads(part: Part) -> Vec<String> {
        rows(part)
            .into_iter()
            .filter_map(|r| match r {
                Row::Section(s) => Some(s.label().to_string()),
                Row::Head(g) => Some(group_label(g).to_string()),
                Row::FitnessHead => Some("Physique".to_string()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn body_page_sections_run_overall_upper_lower_bounce() {
        let _g = crate::GLOBAL_BODY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev = jg::lock().enabled;
        jg::lock().enabled = true;
        let sections: Vec<Sect> = rows(Part::Body).into_iter().filter_map(|r| if let Row::Section(s) = r { Some(s) } else { None }).collect();
        assert_eq!(sections, [Sect::Overall, Sect::Upper, Sect::Lower, Sect::Bounce]);
        assert_eq!(rows(Part::Body)[..2], [Row::Section(Sect::Overall), Row::Size], "size comes first");
        assert_eq!(heads(Part::Body), ["Overall", "Upper Body", "Chest", "Arms & Shoulders", "Back", "Neck", "Belly & Waist", "Lower Body", "Hips & Butt", "Legs", "Bounce"]);
        jg::lock().enabled = false;
        assert!(!rows(Part::Body).contains(&Row::Section(Sect::Bounce)), "no Bounce heading without Bounce rows");
        jg::lock().enabled = prev;
    }

    #[test]
    fn every_heading_has_rows_and_every_slider_is_shown_once() {
        let _g = crate::GLOBAL_BODY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev = jg::lock().enabled;
        jg::lock().enabled = true;
        let r = rows(Part::Body);
        for (i, x) in r.iter().enumerate() {
            if is_head(*x) {
                let n = r.get(i + 1).copied();
                let ok = match x {
                    Row::Section(_) => matches!(n, Some(Row::Head(_) | Row::Size | Row::Bounce(_))),
                    Row::Head(_) => matches!(n, Some(Row::Slider(_))),
                    _ => matches!(n, Some(Row::Fitness(_))),
                };
                assert!(ok, "orphan heading {x:?}");
            }
        }
        let mut seen: Vec<usize> = r.iter().filter_map(|x| if let Row::Slider(i) = x { Some(*i) } else { None }).collect();
        seen.sort_unstable();
        assert_eq!(seen, (0..bp::SLIDERS.len()).collect::<Vec<_>>(), "all 36 sliders, once each");
        let mut groups: Vec<bp::Group> = UPPER.iter().chain(LOWER.iter()).copied().collect();
        groups.sort_by_key(|g| bp::Group::ORDER.iter().position(|o| o == g));
        assert_eq!(groups, bp::Group::ORDER);
        jg::lock().enabled = prev;
    }

    #[test]
    fn skin_page_is_swatches_then_sliders_and_empty_when_off() {
        let _g = crate::GLOBAL_BODY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev = sk::lock().enabled;
        sk::lock().enabled = true;
        let r = rows(Part::Skin);
        assert_eq!(r[0], Row::Swatches);
        assert_eq!(r.len(), 1 + sk::SK_CTLS.len());
        assert!(r.iter().all(|x| !is_head(*x)));
        sk::lock().enabled = false;
        assert!(rows(Part::Skin).is_empty());
        sk::lock().enabled = prev;
        assert!(rows(Part::Body).iter().all(|x| !matches!(x, Row::Skin(_) | Row::Swatches)), "Skin rows left the Body page");
    }

    #[test]
    fn labels_are_short_title_case() {
        assert_eq!(nice("Breast shape: round"), "Breast Roundness");
        assert_eq!(nice("Love handles fat"), "Love Handles Fat");
        assert_eq!(nice("Weight (Game)".trim_end_matches(" (Game)")), "Weight");
        assert!(bp::SLIDERS.iter().all(|s| !nice(s.label).contains(':')));
    }
}
