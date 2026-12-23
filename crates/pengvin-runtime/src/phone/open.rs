//! The app open on the phone: when it opens and closes, the presses that are its own, and what it
//! is told, in order. Plain state: the input threads feed it, the script thread takes the news.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Presses an app gets, whatever they were made on.
pub const UP: u8 = 1;
pub const DOWN: u8 = 2;
pub const LEFT: u8 = 4;
pub const RIGHT: u8 = 8;
pub const ACCEPT: u8 = 16;
pub const BACK: u8 = 32;
/// The pad's X and Y, for the app's own use.
pub const FIRST: u8 = 64;
pub const SECOND: u8 = 128;
const ARROWS: u8 = UP | DOWN | LEFT | RIGHT;
const SIDEWAYS: u8 = LEFT | RIGHT;

/// A held arrow presses again after the first wait, then at every second one.
const AGAIN_AFTER: Duration = Duration::from_millis(400);
const AGAIN_EVERY: Duration = Duration::from_millis(90);
/// The phone's screen is gone once it was not drawn for this long and this many script frames: a
/// hitch passes no frames.
const UNDRAWN: Duration = Duration::from_millis(250);
const UNDRAWN_FRAMES: u32 = 15;
/// And for this long whatever the script does: it can stop with the screen.
const GONE: Duration = Duration::from_secs(2);
/// Presses that wait for the script thread; it takes them every frame.
const MOST_WAITING: usize = 64;

/// Where presses come from; each holds its own.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Source {
    #[default]
    Pad,
    Keys,
    Mouse,
}

/// Why an app closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// Back, which the app had no use for.
    Back,
    /// The home screen under it went: the phone was put away.
    Away,
    /// The phone's screen is no longer drawn.
    Undrawn,
    /// The pause menu or another menu came up.
    Menu,
    Call,
}

/// What an app is told.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum News {
    /// The player chose it, whatever comes of that.
    Chosen,
    Opened,
    /// One press; `again` when a held arrow repeats.
    Press {
        press: u8,
        again: bool,
    },
    /// Wheel notches, up is positive.
    Wheel(i32),
    Closed(Why),
}

#[derive(Clone, Copy, Debug, Default)]
struct Held {
    down: u8,
    hidden: u8,
    /// Not polled since the app opened: what is down was pressed before.
    stale: bool,
    again: Option<Instant>,
    /// When an arrow was last pressed.
    since: Option<Instant>,
    /// The arrows to the side the home took, for the title to have back.
    turned: u8,
}

#[derive(Clone, Copy, Debug)]
struct Open {
    app: u32,
    /// The phone's screen: the first read after the app opened.
    screen: Option<u64>,
    seen: Instant,
    frames: u32,
    /// The app it was opened from, which Back goes to.
    under: Option<u32>,
    /// Whether a menu was up at the last look; the first look only notes it.
    menu: Option<bool>,
}

#[derive(Debug, Default)]
pub(super) struct Apps {
    open: Option<Open>,
    held: [Held; 3],
    /// What the last press was made on.
    source: Source,
    /// The press the home screen took and nobody asked for yet, 0 for none.
    asked: u8,
    /// Whether the home's focus is still on its way to a tile.
    lands: bool,
    news: VecDeque<(u32, News)>,
}

impl Apps {
    pub(super) fn source(&self) -> Source {
        self.source
    }

    /// The home screen or an app takes presses from now on: one that is down already is not its.
    pub(super) fn anew(&mut self) {
        for held in &mut self.held {
            held.stale = true;
            held.again = None;
        }
    }

    pub(super) fn lands(&mut self, lands: bool) {
        self.lands = lands;
    }

    /// The press the home screen took since the last time, 0 for none.
    pub(super) fn asked(&mut self) -> u8 {
        std::mem::take(&mut self.asked)
    }

    pub(super) fn app(&self) -> Option<u32> {
        self.open.map(|o| o.app)
    }

    /// The screen the open app is painted on, once known.
    pub(super) fn screen(&self) -> Option<u64> {
        self.open.and_then(|o| o.screen)
    }

    /// Whether presses are kept from the title, or still are until they are let go.
    pub(super) fn holds(&self) -> bool {
        self.open.is_some() || self.held.iter().any(|h| h.hidden != 0)
    }

    /// Whether [`Apps::next`] has something to tell.
    pub(super) fn waiting(&self) -> bool {
        !self.news.is_empty()
    }

    /// The player chose `app`.
    pub(super) fn chosen(&mut self, app: u32) {
        self.asked = 0;
        self.news.push_back((app, News::Chosen));
    }

    /// The player opened `app`; false while one is open.
    pub(super) fn open(&mut self, app: u32, now: Instant) -> bool {
        self.asked = 0;
        if self.open.is_some() {
            return false;
        }
        self.open = Some(Open {
            app,
            screen: None,
            seen: now,
            frames: 0,
            under: None,
            menu: None,
        });
        self.start(app);
        true
    }

    /// The open app gives its place on the screen to `app`, and has it back when that closes by
    /// Back; false when none is open.
    pub(super) fn enter(&mut self, app: u32) -> bool {
        let Some(open) = &mut self.open else {
            return false;
        };
        open.under = Some(std::mem::replace(&mut open.app, app));
        self.start(app);
        true
    }

    /// `app` has the screen: what was pressed before is not its.
    fn start(&mut self, app: u32) {
        self.drop_presses();
        self.anew();
        self.news.push_back((app, News::Opened));
    }

    fn drop_presses(&mut self) {
        self.news
            .retain(|(_, n)| !matches!(n, News::Press { .. } | News::Wheel(_)));
    }

    /// Closes the open app; true when none has the screen after it. Presses it has not heard go
    /// with it.
    pub(super) fn close(&mut self, why: Why) -> bool {
        let Some(mut open) = self.open.take() else {
            return false;
        };
        self.drop_presses();
        self.news.push_back((open.app, News::Closed(why)));
        let Some(under) = open.under.take().filter(|_| why == Why::Back) else {
            return true;
        };
        open.app = under;
        self.open = Some(open);
        self.start(under);
        false
    }

    /// One poll of `source` with `down` held: the presses to keep from the title, every one while an
    /// app is open. One it had stays kept until it is let go, though the app closed. With none open
    /// only those of `home` are kept, which the home screen takes; an arrow too that was held before it
    /// did, which the title would go on with. A held arrow is asked for again and again;
    /// one to the side goes back to the title once the home has no more use for it, for the title to
    /// go on along the row.
    pub(super) fn poll(&mut self, source: Source, down: u8, now: Instant, home: u8) -> u8 {
        let open = self.open.map(|o| o.app);
        let held = &mut self.held[source as usize];
        let before = std::mem::replace(&mut held.down, down);
        let stale = std::mem::take(&mut held.stale);
        held.hidden &= down;
        let pressed = down & !before;
        if pressed != 0 {
            self.source = source;
        }
        if pressed & ARROWS != 0 {
            held.since = Some(now);
        }
        held.turned &= down;
        let Some(app) = open else {
            let taken = pressed & home;
            let arrow = down & home & ARROWS;
            if stale {
                return held.hidden;
            }
            held.hidden |= taken | arrow;
            held.turned |= arrow & SIDEWAYS;
            if taken != 0 {
                self.asked = taken;
            }
            let again = held.again.filter(|_| pressed == 0);
            held.again = match again {
                Some(at) if arrow == 0 && held.turned != 0 => {
                    if now < at || self.lands {
                        again
                    } else {
                        held.hidden &= !std::mem::take(&mut held.turned);
                        None
                    }
                }
                _ if arrow == 0 => None,
                None => {
                    let tapped = held.since.map_or(now, |since| since + AGAIN_AFTER);
                    Some(tapped.max(now + AGAIN_EVERY))
                }
                Some(at) if now < at => again,
                Some(_) => {
                    self.asked = arrow;
                    Some(now + AGAIN_EVERY)
                }
            };
            return held.hidden;
        };
        held.hidden = down;
        if stale {
            return u8::MAX;
        }
        let mut told = Vec::new();
        for bit in 0..u8::BITS {
            let press = 1 << bit;
            if pressed & press != 0 {
                told.push(News::Press {
                    press,
                    again: false,
                });
            }
        }
        let arrow = down & ARROWS;
        if !arrow.is_power_of_two() || arrow != before & ARROWS {
            held.again = (pressed & ARROWS != 0).then(|| now + AGAIN_AFTER);
        } else if held.again.is_some_and(|at| now >= at) {
            held.again = Some(now + AGAIN_EVERY);
            told.push(News::Press {
                press: arrow,
                again: true,
            });
        }
        for news in told {
            self.tell(app, news);
        }
        u8::MAX
    }

    /// The wheel turned; whether the title must not see it.
    pub(super) fn wheel(&mut self, notches: i32) -> bool {
        let Some(app) = self.app() else { return false };
        if notches != 0 {
            self.tell(app, News::Wheel(notches));
        }
        true
    }

    /// A press the title made of an input that is not polled here.
    pub(super) fn press(&mut self, press: u8) {
        if let Some(app) = self.app() {
            let again = false;
            self.tell(app, News::Press { press, again });
        }
    }

    /// The title drew `screen`, one of the phone's size; true when it is now known to be the
    /// phone's.
    pub(super) fn drawn(&mut self, screen: u64, now: Instant) -> bool {
        let Some(open) = &mut self.open else {
            return false;
        };
        let found = open.screen.is_none();
        if *open.screen.get_or_insert(screen) == screen {
            open.seen = now;
            open.frames = 0;
        }
        found
    }

    /// A frame of the home's script.
    pub(super) fn frame(&mut self, now: Instant) -> bool {
        if let Some(open) = &mut self.open {
            open.frames = open.frames.saturating_add(1);
        }
        self.check(now)
    }

    /// Closes the app when the phone's screen is no longer drawn; whether it did.
    pub(super) fn check(&mut self, now: Instant) -> bool {
        self.open.is_some_and(|open| {
            let since = now.saturating_duration_since(open.seen);
            // Its first read can take a while: only the long wait counts before it.
            let undrawn =
                open.screen.is_some() && open.frames >= UNDRAWN_FRAMES && since >= UNDRAWN;
            undrawn || since >= GONE
        }) && self.close(Why::Undrawn)
    }

    /// Closes the app when a menu that was not up comes `up`; whether it did.
    pub(super) fn menu(&mut self, up: bool) -> bool {
        self.open
            .as_mut()
            .is_some_and(|o| o.menu.replace(up) == Some(false) && up)
            && self.close(Why::Menu)
    }

    /// The next thing to tell an app.
    pub(super) fn next(&mut self) -> Option<(u32, News)> {
        self.news.pop_front()
    }

    fn tell(&mut self, app: u32, news: News) {
        if self.news.len() < MOST_WAITING {
            self.news.push_back((app, news));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const APP: u32 = 7;
    const SCREEN: u64 = 40;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    fn opened(now: Instant) -> Apps {
        let mut apps = Apps::default();
        assert!(apps.open(APP, now));
        assert_eq!(told(&mut apps), [News::Opened]);
        for source in [Source::Pad, Source::Keys, Source::Mouse] {
            apps.poll(source, 0, now, 0);
        }
        apps
    }

    fn told(apps: &mut Apps) -> Vec<News> {
        std::iter::from_fn(|| apps.next())
            .map(|(app, news)| {
                assert_eq!(app, APP);
                news
            })
            .collect()
    }

    fn press(press: u8) -> News {
        News::Press {
            press,
            again: false,
        }
    }

    #[test]
    fn the_press_that_opened_an_app_is_kept_from_the_title_and_not_told() {
        let now = Instant::now();
        // The app can open before the press was polled at all.
        for polled in [true, false] {
            let mut apps = Apps::default();
            if polled {
                assert_eq!(apps.poll(Source::Pad, ACCEPT, now, 0), 0, "none is open");
            }
            apps.open(APP, now);
            assert_eq!(apps.poll(Source::Pad, ACCEPT, now, 0), u8::MAX);
            assert_eq!(told(&mut apps), [News::Opened], "{polled}");
            apps.poll(Source::Pad, 0, now, 0);
            apps.poll(Source::Pad, ACCEPT, now, 0);
            assert_eq!(told(&mut apps), [press(ACCEPT)], "{polled}: the next one");
        }
    }

    #[test]
    fn each_source_s_presses_are_told_once_and_kept_from_the_title() {
        let now = Instant::now();
        let mut apps = opened(now);
        assert_eq!(apps.poll(Source::Pad, ACCEPT | FIRST, now, 0), u8::MAX);
        assert_eq!(apps.poll(Source::Pad, ACCEPT | FIRST, now, 0), u8::MAX);
        assert_eq!(apps.poll(Source::Keys, ACCEPT, now, 0), u8::MAX);
        assert_eq!(
            told(&mut apps),
            [press(ACCEPT), press(FIRST), press(ACCEPT)]
        );
    }

    #[test]
    fn a_press_held_as_the_app_closes_stays_kept_until_let_go() {
        let now = Instant::now();
        let mut apps = opened(now);
        apps.poll(Source::Keys, BACK, now, 0);
        assert!(apps.close(Why::Back));
        assert_eq!(
            told(&mut apps),
            [News::Closed(Why::Back)],
            "the press goes with it"
        );
        assert_eq!(apps.poll(Source::Keys, BACK | UP, now, 0), BACK);
        assert!(apps.holds());
        assert_eq!(apps.poll(Source::Keys, UP, now, 0), 0);
        assert!(!apps.holds());
        assert_eq!(apps.poll(Source::Keys, BACK, now, 0), 0, "a new press");
        assert_eq!(told(&mut apps), []);
        assert!(!apps.close(Why::Away), "it closes once");
    }

    #[test]
    fn a_held_arrow_presses_again_and_nothing_else_does() {
        let cases: [(&str, u8, &[u64], usize); 5] = [
            ("before the wait", DOWN, &[399], 0),
            ("at the wait", DOWN, &[400], 1),
            ("then faster", DOWN, &[400, 489, 490], 2),
            ("accept", ACCEPT, &[400, 800], 0),
            ("two arrows at once", UP | DOWN, &[400, 800], 0),
        ];
        for (name, down, polls, want) in cases {
            let now = Instant::now();
            let mut apps = opened(now);
            apps.poll(Source::Pad, down, now, 0);
            told(&mut apps);
            for &at in polls {
                apps.poll(Source::Pad, down, now + ms(at), 0);
            }
            let again = News::Press {
                press: down,
                again: true,
            };
            assert_eq!(told(&mut apps), vec![again; want], "{name}");
        }
    }

    #[test]
    fn an_app_closes_once_its_screen_is_no_longer_drawn() {
        // When the screen was last drawn, the script's frames since, now; whether it closed.
        let cases = [
            ("a hitch", Some(0), 1, 900, false),
            ("many quick frames", Some(0), 40, 200, false),
            ("not drawn", Some(0), 15, 250, true),
            ("drawn again", Some(200), 15, 300, false),
            ("the script stopped too", Some(0), 0, 2000, true),
            ("the first read is slow", None, 40, 1000, false),
            ("never drawn", None, 40, 2000, true),
        ];
        for (name, drawn, frames, at, closes) in cases {
            let now = Instant::now();
            let mut apps = opened(now);
            if let Some(drawn) = drawn {
                assert!(apps.drawn(SCREEN, now + ms(drawn)), "{name}");
            }
            for _ in 0..frames {
                apps.frame(now);
            }
            assert_eq!(apps.check(now + ms(at)), closes, "{name}");
            let want: &[News] = if closes {
                &[News::Closed(Why::Undrawn)]
            } else {
                &[]
            };
            assert_eq!(told(&mut apps), want, "{name}");
        }
    }

    #[test]
    fn another_picture_of_the_size_is_not_the_phone_s_screen() {
        let now = Instant::now();
        let mut apps = opened(now);
        assert!(apps.drawn(SCREEN, now));
        assert!(!apps.drawn(SCREEN + 1, now + ms(1900)));
        assert_eq!(apps.screen(), Some(SCREEN));
        assert!(apps.check(now + ms(2000)), "it does not keep the app open");
        assert!(!apps.drawn(SCREEN, now), "none is open");
        assert_eq!(apps.screen(), None);
    }

    #[test]
    fn the_wheel_is_the_open_app_s() {
        let now = Instant::now();
        let mut apps = opened(now);
        assert!(apps.wheel(0));
        assert!(apps.wheel(-2));
        assert_eq!(told(&mut apps), [News::Wheel(-2)]);
        apps.close(Why::Call);
        told(&mut apps);
        assert!(!apps.wheel(1));
        assert_eq!(told(&mut apps), []);
    }

    #[test]
    fn a_menu_that_comes_up_closes_the_app() {
        let cases: [(&str, &[bool], bool); 4] = [
            ("none", &[false, false], false),
            ("one comes up", &[false, true], true),
            ("one was up all along", &[true, true], false),
            ("it went and came back", &[true, false, true], true),
        ];
        for (name, looks, closes) in cases {
            let mut apps = opened(Instant::now());
            let closed = looks.iter().filter(|&&up| apps.menu(up)).count();
            assert_eq!(closed == 1, closes, "{name}");
            assert_eq!(apps.app().is_none(), closes, "{name}");
        }
    }

    #[test]
    fn back_from_an_app_goes_to_the_one_it_was_opened_from() {
        const INNER: u32 = 8;
        type Case<'a> = (&'a str, Why, &'a [(u32, News)], Option<u32>);
        let cases: [Case; 2] = [
            (
                "back",
                Why::Back,
                &[(INNER, News::Closed(Why::Back)), (APP, News::Opened)],
                Some(APP),
            ),
            (
                "the phone put away",
                Why::Away,
                &[(INNER, News::Closed(Why::Away))],
                None,
            ),
        ];
        for (name, why, want, open) in cases {
            let now = Instant::now();
            let mut apps = opened(now);
            apps.drawn(SCREEN, now);
            apps.poll(Source::Pad, ACCEPT, now, 0);
            assert!(apps.enter(INNER));
            assert_eq!(apps.next(), Some((INNER, News::Opened)), "{name}");
            apps.poll(Source::Pad, ACCEPT, now, 0);
            assert_eq!(apps.next(), None, "{name}: the press that opened it");
            assert_eq!(apps.screen(), Some(SCREEN), "{name}: the same screen");
            assert_eq!(apps.close(why), open.is_none(), "{name}");
            let news: Vec<_> = std::iter::from_fn(|| apps.next()).collect();
            assert_eq!(news, want, "{name}");
            assert_eq!(apps.app(), open, "{name}");
            assert_eq!(apps.close(Why::Back), open.is_some(), "{name}");
        }
        assert!(!Apps::default().enter(INNER), "none is open");
    }

    #[test]
    fn one_app_is_open_at_a_time() {
        let now = Instant::now();
        let mut apps = opened(now);
        assert!(!apps.open(APP + 1, now));
        assert_eq!(apps.app(), Some(APP));
        assert_eq!(told(&mut apps), []);
    }

    #[test]
    fn the_home_screen_keeps_only_the_presses_it_takes() {
        // What it takes and what is held at each poll, the first of them after it came up.
        let cases: [(&str, u8, &[u8], u8, u8); 7] = [
            ("pressed", SECOND, &[0, SECOND], SECOND, SECOND),
            ("held since before", SECOND, &[SECOND], 0, 0),
            ("still held", SECOND, &[0, SECOND, SECOND], SECOND, SECOND),
            ("another", SECOND, &[0, ACCEPT | DOWN], 0, 0),
            ("one of two", SECOND | DOWN, &[0, LEFT | DOWN], DOWN, DOWN),
            ("not on the home", 0, &[0, SECOND], 0, 0),
            ("an arrow held since before", DOWN, &[DOWN, DOWN], DOWN, 0),
        ];
        for (name, home, held, hidden, asked) in cases {
            let (mut apps, now) = (Apps::default(), Instant::now());
            apps.anew();
            let kept = held.iter().map(|&h| apps.poll(Source::Keys, h, now, home));
            assert_eq!(kept.last(), Some(hidden), "{name}");
            assert_eq!(apps.holds(), hidden != 0, "{name}: until it is let go");
            assert_eq!(apps.asked(), asked, "{name}");
            assert_eq!(apps.asked(), 0, "{name}: once");
        }
    }

    #[test]
    fn a_held_arrow_to_the_side_goes_on_along_the_row() {
        let start = Instant::now();
        let (after, every) = (AGAIN_AFTER, AGAIN_EVERY);
        let mut apps = Apps::default();
        apps.anew();
        let mut poll = |down, at, home, lands| {
            apps.lands(lands);
            let kept = apps.poll(Source::Pad, down, start + at, home);
            (kept, apps.asked())
        };
        let (none, had) = (Duration::ZERO, (RIGHT, 0));
        poll(0, none, RIGHT, false);
        assert_eq!(poll(RIGHT, none, RIGHT, false), (RIGHT, RIGHT));
        let early = after.saturating_sub(every);
        assert_eq!(poll(RIGHT, early, 0, false), had, "a tap");
        assert_eq!(poll(RIGHT, after, 0, true), had, "the focus is on its way");
        assert_eq!(poll(RIGHT, after, 0, false), (0, 0), "the title's again");
        // The title brought the focus to the last tile: no tap's wait again.
        let end = after * 3;
        assert_eq!(poll(RIGHT, end, RIGHT, false), had);
        assert_eq!(poll(RIGHT, end + every, RIGHT, false), (RIGHT, RIGHT));
        assert_eq!(poll(RIGHT, end + every, 0, false), had);
        assert_eq!(poll(RIGHT, end + every * 2, 0, false), (0, 0));
        assert_eq!(poll(0, end + every * 2, 0, false), (0, 0));
    }

    #[test]
    fn a_held_arrow_goes_on_scrolling() {
        let start = Instant::now();
        let (after, every) = (AGAIN_AFTER, AGAIN_EVERY);
        // Held from the start, before the home took it from the first poll on or the second; then let
        // go and pressed again.
        for early in [false, true] {
            let mut apps = Apps::default();
            apps.anew();
            let mut poll = |down, at, home| {
                apps.poll(Source::Pad, down, start + at, home);
                apps.asked()
            };
            let none = Duration::ZERO;
            poll(0, none, DOWN);
            let first = poll(DOWN, none, if early { 0 } else { DOWN });
            assert_eq!(first, if early { 0 } else { DOWN });
            assert_eq!(poll(DOWN, none, DOWN), 0);
            let early = after.saturating_sub(every);
            assert_eq!(poll(DOWN, early, DOWN), 0, "a tap is one press");
            assert_eq!(poll(DOWN, after, DOWN), DOWN);
            assert_eq!(poll(DOWN, after, DOWN), 0);
            assert_eq!(poll(DOWN, after + every, DOWN), DOWN);
            assert_eq!(poll(0, after + every * 3, DOWN), 0);
            assert_eq!(poll(DOWN, after + every * 3, DOWN), DOWN);
            assert_eq!(poll(DOWN, after + every * 4, DOWN), 0);
        }
    }
}
