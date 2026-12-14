//! The gym screens (leg press and its like) read both triggers as analog values on
//! INPUT_SCRIPT_LT / INPUT_SCRIPT_RT: a rep counts once they have stayed at full for a second or
//! so, and the next begins once they are back at rest. A mouse button is all or nothing, and a
//! controller's reps let go slowly, so on the keyboard a typing test drives them: one word typed
//! raises both triggers a letter at a time, the next lowers them; a wrong letter takes one step
//! back. The level follows the typed target no faster than [`RISE_S`] up and [`FALL_S`] down.

use pengvin_probe::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

/// Upper-case letters only (a key each); the HUD's panel shows the word.
pub(super) const WORDS: [&str; 24] = [
    "QUADS", "SWOLE", "GAINS", "LEGDAY", "SQUAT", "PUMP", "GLUTES", "FLEX", "SHRED", "WHEY",
    "BEAST", "GRIND", "CALVES", "TRAPS", "BURN", "SWEAT", "THIGHS", "KNEES", "POWER", "HEAVY",
    "BULK", "REPS", "CARDIO", "SPOT",
];

/// The next word is this many places on: coprime with the list's length, so every word comes
/// up before one repeats.
const STRIDE: usize = 7;

/// Seconds the triggers take from rest to full.
const RISE_S: f32 = 0.3;
/// Seconds the triggers take from full to rest: inside the releases that counted.
const FALL_S: f32 = 1.5;

/// Where the test is: the `word`-th word of this screen, `at` letters of it typed, raising the
/// triggers or lowering them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Test {
    word: usize,
    at: usize,
    lowering: bool,
}

impl Test {
    pub(super) const fn new(word: usize) -> Self {
        Self { word, at: 0, lowering: false }
    }

    fn letters(self) -> &'static str {
        WORDS[self.word.wrapping_mul(STRIDE) % WORDS.len()]
    }

    /// The letters still to type.
    pub(super) fn left(self) -> &'static str {
        &self.letters()[self.at..]
    }

    /// The trigger level the typed letters ask for.
    pub(super) fn target(self) -> f32 {
        let done = self.at as f32 / self.letters().len() as f32;
        if self.lowering { 1.0 - done } else { done }
    }

    /// The test after `letter` (upper case) is typed.
    pub(super) fn typed(self, letter: u8) -> Self {
        let letters = self.letters().as_bytes();
        if letters[self.at] != letter {
            return Self { at: self.at.saturating_sub(1), ..self };
        }
        if self.at + 1 == letters.len() {
            return Self { word: self.word.wrapping_add(1), at: 0, lowering: !self.lowering };
        }
        Self { at: self.at + 1, ..self }
    }
}

/// `level` moved toward `target` for `dt` seconds.
pub(super) fn eased(level: f32, target: f32, dt: f32) -> f32 {
    if target > level {
        (level + dt / RISE_S).min(target)
    } else {
        (level - dt / FALL_S).max(target)
    }
}

/// The title's prompts (Series 1.0.2.1): the prompt manager's pointer in the image, in it the
/// active prompts' pointer array and its u16 count, and in a prompt the hash of its main label.
/// A gym screen's trigger prompt reads "Pull" until the triggers have stayed at full long enough
/// for the rep to count, then "Return" until they are back at rest (the workout's last rep
/// counts with no flip). The rep is only done once the pull is through: words typed back to
/// back, 0.6 s at full, count no rep. So a done word takes no letter until a label changes.
const PROMPT_MANAGER: usize = 0x9e2_5800;
const ACTIVE_PROMPTS: (usize, usize) = (0x118, 0x120);
const PROMPT_LABEL_HASH: usize = 0xb50 + 0x10;

/// One number for the labels the screen's prompts show, in their order.
pub(super) fn labels_seen(hashes: impl IntoIterator<Item = u32>) -> u64 {
    hashes.into_iter().fold(0x9e37_79b9, |seen: u64, hash| seen.rotate_left(7).wrapping_mul(31) ^ u64::from(hash))
}

/// The labels of the title's active prompts as [`labels_seen`], or `None` while they cannot be read.
pub(super) fn read_labels(base: usize) -> Option<u64> {
    fn word<const N: usize>(at: usize) -> Option<[u8; N]> {
        let mut bytes = [0u8; N];
        (at > 0x1_0000 && pengvin_linux::fault::read(at, &mut bytes)).then_some(bytes)
    }
    let pointer = |at: usize| word::<8>(at).map(usize::from_le_bytes).filter(|&p| p != 0);
    let manager = pointer(base + PROMPT_MANAGER)?;
    let prompts = pointer(manager + ACTIVE_PROMPTS.0)?;
    let count = usize::from(u16::from_le_bytes(word::<2>(manager + ACTIVE_PROMPTS.1)?)).min(64);
    let hashes: Option<Vec<u32>> = (0..count)
        .map(|i| word::<4>(pointer(prompts + 8 * i)? + PROMPT_LABEL_HASH).map(u32::from_le_bytes))
        .collect();
    hashes.map(labels_seen)
}

struct Live {
    test: Test,
    level: f32,
    eased_at: Option<Instant>,
    /// The letters held down (bit 0 = A): a held key repeats its press.
    down: u32,
    /// A word is done and no letter is taken: until the title's prompt changes its label.
    waiting: bool,
    /// The prompts' labels at the last look ([`labels_seen`]).
    labels: Option<u64>,
    /// The prompts' labels when the raising word's first letter was typed: the triggers at rest.
    rest: Option<u64>,
}

impl Live {
    const fn new(word: usize) -> Self {
        Self { test: Test::new(word), level: 0.0, eased_at: None, down: 0, waiting: false, labels: None, rest: None }
    }
}

/// Whether a done word's wait is over with the prompts' labels `seen`, given those at `rest`:
/// before the lowering word the rep has counted (the labels are no longer the rest's), before
/// the next rep's word the triggers are back (they are the rest's again). Never with no `rest`.
pub(super) fn wait_over(lowering_next: bool, rest: Option<u64>, seen: u64) -> bool {
    rest.is_some_and(|rest| (seen != rest) == lowering_next)
}

/// The screen's prompt labels at this look.
pub(super) fn labels(seen: u64) {
    let mut live = LIVE.lock().unwrap_or_else(|p| p.into_inner());
    live.labels = Some(seen);
    if live.waiting && wait_over(live.test.lowering, live.rest, seen) {
        live.waiting = false;
        tracing::info!(target: "keyboard_events", lowering = live.test.lowering, "typing test: the title's prompt says the next word can be typed");
    }
}

static ON: AtomicBool = AtomicBool::new(false);
static LIVE: Mutex<Live> = Mutex::new(Live::new(0));

/// A screen that reads both script triggers is up, by its actions. They are on before the
/// workout begins, so the test comes on with the screen's trigger prompt drawn; from then it
/// stays on while the actions do, about 5 s past the workout's end.
static SCREEN: AtomicBool = AtomicBool::new(false);
/// When the title last asked for a trigger's prompt picture on such a screen, in the caller's
/// milliseconds (0: never). It asks when the picture changes, not every frame: a hold at full
/// goes without an ask, so the asks turn the test on and never off.
static PROMPT_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// A prompt asked for within this long counts as drawn.
const PROMPT_HOLD_MS: u64 = 500;

pub(crate) fn screen() -> bool {
    SCREEN.load(Ordering::Relaxed)
}

pub(super) fn set_screen(up: bool) {
    SCREEN.store(up, Ordering::Relaxed);
}

/// The title asked for a trigger's prompt picture, at `now_ms`.
pub(super) fn note_prompt(now_ms: u64) {
    PROMPT_MS.store(now_ms, Ordering::Relaxed);
}

/// Whether the trigger prompt last asked at `asked_ms` is still drawn at `now_ms`.
pub(super) fn prompt_drawn(now_ms: u64, asked_ms: u64) -> bool {
    asked_ms != 0 && now_ms.saturating_sub(asked_ms) <= PROMPT_HOLD_MS
}

/// Whether the screen's trigger prompt is drawn now.
pub(super) fn prompt_up(now_ms: u64) -> bool {
    prompt_drawn(now_ms, PROMPT_MS.load(Ordering::Relaxed))
}

pub(crate) fn on() -> bool {
    ON.load(Ordering::Relaxed)
}

/// A gym screen came up or went: the test starts from rest at a word picked by `seed`.
pub(super) fn set_on(on: bool, seed: usize) {
    if ON.swap(on, Ordering::Relaxed) == on {
        return;
    }
    let mut live = LIVE.lock().unwrap_or_else(|p| p.into_inner());
    *live = Live::new(seed);
    tracing::info!(target: "keyboard_events", on, word = live.test.left(), "typing test: a screen that reads both script triggers");
}

/// A key event while the test may be on. Whether the test took it: a letter's press is typed,
/// and neither RICO's bindings nor the title's own keys see it.
pub(super) fn key(kind: u32, key: u32) -> bool {
    let Some(bit) = key.checked_sub(0x41).filter(|&i| i < 26) else {
        return false;
    };
    let mut live = LIVE.lock().unwrap_or_else(|p| p.into_inner());
    match kind {
        7 if on() => {
            if live.down & (1 << bit) == 0 && !live.waiting {
                let before = live.test;
                if before.at == 0 && !before.lowering {
                    live.rest = live.labels;
                }
                live.test = before.typed(key as u8);
                live.waiting = live.test.word != before.word;
                tracing::info!(target: "keyboard_events", letter = %(key as u8 as char), right = live.test.at > before.at || live.test.word != before.word, left = live.test.left(), target = live.test.target(), level = live.level, "typing test: a letter typed");
            }
            live.down |= 1 << bit;
            true
        }
        11 => {
            live.down &= !(1 << bit);
            false
        }
        _ => false,
    }
}

/// The level both triggers are at now.
pub(super) fn level() -> f32 {
    level_at(Instant::now())
}

fn level_at(now: Instant) -> f32 {
    if !on() {
        return 0.0;
    }
    let mut live = LIVE.lock().unwrap_or_else(|p| p.into_inner());
    let dt = live.eased_at.map_or(0.0, |was| now.duration_since(was).as_secs_f32().min(0.1));
    live.level = eased(live.level, live.test.target(), dt);
    live.eased_at = Some(now);
    live.level
}

/// The level the triggers were last given at, for a log.
pub(super) fn last_level() -> f32 {
    LIVE.lock().unwrap_or_else(|p| p.into_inner()).level
}

/// What a panel on screen shows of the test: the word, how many of its letters are typed,
/// whether typing it lowers the triggers, and whether no letter is taken yet (the hold at full,
/// the rest: until the title's prompt changes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct View {
    pub word: &'static str,
    pub typed: usize,
    pub lowering: bool,
    pub waiting: bool,
}

/// The test as a panel shows it, while it is on.
pub fn view() -> Option<View> {
    on().then(|| {
        let live = LIVE.lock().unwrap_or_else(|p| p.into_inner());
        View {
            word: live.test.letters(),
            typed: live.test.at,
            lowering: live.test.lowering,
            waiting: live.waiting,
        }
    })
}

/// The letters still to type, while the test is on.
pub(crate) fn left() -> Option<&'static str> {
    on().then(|| LIVE.lock().unwrap_or_else(|p| p.into_inner()).test.left())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn type_all(mut test: Test, letters: &str) -> Test {
        for letter in letters.bytes() {
            test = test.typed(letter);
        }
        test
    }

    #[test]
    fn the_trigger_prompt_is_drawn_while_the_title_keeps_asking_for_it() {
        assert!(!prompt_drawn(1000, 0), "never asked");
        assert!(prompt_drawn(1000, 1000) && prompt_drawn(1500, 1000), "asked this frame, or half a second ago");
        assert!(!prompt_drawn(1501, 1000), "asked too long ago to start the test on");
    }

    #[test]
    fn a_word_raises_the_triggers_a_letter_at_a_time_and_the_next_lowers_them() {
        let start = Test::new(3);
        let word = start.left();
        assert_eq!(start.target(), 0.0);
        let half = type_all(start, &word[..2]);
        assert_eq!(half.left(), &word[2..]);
        assert!((half.target() - 2.0 / word.len() as f32).abs() < 1e-6);
        let raised = type_all(start, word);
        assert_eq!(raised.target(), 1.0, "the whole word: full, and the next word lowers");
        let lower = raised.left();
        assert_ne!(lower, word);
        let one = raised.typed(lower.as_bytes()[0]);
        assert!((one.target() - (1.0 - 1.0 / lower.len() as f32)).abs() < 1e-6);
        assert_eq!(type_all(raised, lower).target(), 0.0);
    }

    #[test]
    fn a_wrong_letter_takes_one_step_back() {
        let start = Test::new(0);
        let word = start.left();
        let wrong = if word.as_bytes()[2] == b'Z' { b'Y' } else { b'Z' };
        let two = type_all(start, &word[..2]);
        assert_eq!(two.typed(wrong).left(), &word[1..]);
        assert_eq!(start.typed(wrong), start, "none typed: nothing to take back");
    }

    #[test]
    fn the_prompts_labels_are_one_number_that_a_changed_label_changes() {
        let (pull, back, quit) = (0x9d78_f1a8, 0x8b54_8ac6, 0xb196_80d1);
        assert_eq!(labels_seen([0, 0, pull, quit]), labels_seen([0, 0, pull, quit]));
        assert_ne!(labels_seen([0, 0, pull, quit]), labels_seen([0, 0, back, quit]), "Pull became Return");
        assert_ne!(labels_seen([pull, quit]), labels_seen([quit, pull]));
        assert_ne!(labels_seen([pull]), labels_seen([pull, 0]), "a prompt came");
    }

    #[test]
    fn a_done_word_waits_for_the_prompt_to_leave_its_rest_label_or_come_back_to_it() {
        // (the lowering word is next, the labels at rest, the labels seen) -> the wait is over
        for (lowering_next, rest, seen, over, why) in [
            (true, Some(1), 1, false, "at full, the rep not counted yet"),
            (true, Some(1), 2, true, "the rep counted"),
            (false, Some(1), 2, false, "the triggers still on their way down"),
            (false, Some(1), 1, true, "back at rest"),
            (true, None, 2, false, "the prompts were never read"),
            (false, None, 2, false, "the prompts were never read"),
        ] {
            assert_eq!(wait_over(lowering_next, rest, seen), over, "{why}");
        }
    }

    #[test]
    fn every_word_comes_up_before_one_repeats() {
        let mut seen: Vec<&str> = (0..WORDS.len()).map(|n| Test::new(n).left()).collect();
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen.len(), WORDS.len());
    }

    #[test]
    fn words_are_capital_letters() {
        for word in WORDS {
            assert!(word.len() >= 2, "{word}");
            assert!(word.bytes().all(|b| b.is_ascii_uppercase()), "{word}");
        }
    }

    #[test]
    fn the_level_falls_no_faster_than_a_release_that_counted() {
        // Full to rest in steps of a 60 Hz poll: 1.2 s at the least (the quickest release that
        // counted on a controller), however fast the word was typed.
        let (mut level, mut steps) = (1.0f32, 0);
        while level > 0.0 {
            level = eased(level, 0.0, 1.0 / 60.0);
            steps += 1;
        }
        assert!((72..=95).contains(&steps), "{steps} polls");
        assert_eq!(eased(0.2, 0.5, 10.0), 0.5, "never past the target");
        assert_eq!(eased(0.9, 0.5, 10.0), 0.5);
        assert!(eased(0.0, 1.0, 0.1) > 1.0 - eased(1.0, 0.0, 0.1), "up is quicker than down");
    }

    /// The one test that turns the shared test on.
    #[test]
    fn a_letter_is_taken_only_while_the_test_is_on_and_a_held_one_types_once() {
        assert!(!key(7, 0x51), "off: the key is the title's");
        set_on(true, 0);
        let at_rest = labels_seen([1, 2]);
        labels(at_rest);
        let word = left().expect("on");
        let first = u32::from(word.as_bytes()[0]);
        assert!(key(7, first), "taken: no binding sees it");
        assert_eq!(left(), Some(&word[1..]));
        assert!(key(7, first), "its repeat is taken too");
        assert_eq!(left(), Some(&word[1..]), "and types nothing");
        assert_eq!(view(), Some(View { word, typed: 1, lowering: false, waiting: false }));
        assert!(!key(11, first), "the release goes on");
        assert!(!key(7, 0x20), "Space is not a letter: the extra effort still works");
        assert!(!key(7, 0x1b), "nor is Esc: the screen can be left");
        let start = Instant::now();
        level_at(start);
        assert!(level_at(start + std::time::Duration::from_millis(20)) > 0.0, "the first letter raises the triggers");
        // The rest of the word: full, and no letter is taken through the hold.
        for letter in word.bytes().skip(1) {
            assert!(key(7, u32::from(letter)));
            key(11, u32::from(letter));
        }
        let lower = left().expect("on");
        assert_ne!(lower, word);
        assert!(view().expect("on").waiting, "the hold at full");
        let next = u32::from(lower.as_bytes()[0]);
        assert!(key(7, next), "taken from the title all the same");
        assert_eq!(left(), Some(lower), "but not typed");
        key(11, next);
        // The title's prompt still reads as at rest, then changes its label: the rep counted.
        labels(at_rest);
        assert!(view().expect("on").waiting, "the rep has not counted");
        labels(labels_seen([1, 3]));
        assert!(!view().expect("on").waiting);
        for letter in lower.bytes() {
            assert!(key(7, u32::from(letter)));
            key(11, u32::from(letter));
        }
        assert_ne!(left(), Some(lower), "the lowering word was typed");
        // The next rep's word waits for the prompt to read as at rest again.
        labels(labels_seen([1, 3]));
        assert!(view().expect("on").waiting);
        labels(at_rest);
        assert!(!view().expect("on").waiting);
        set_on(false, 0);
        assert_eq!(level(), 0.0);
        assert_eq!(left(), None);
        assert_eq!(view(), None);
        assert!(!key(7, first));
    }
}
