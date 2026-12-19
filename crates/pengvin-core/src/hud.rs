use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

const F3: u8 = 0x72;
const F9: u8 = 0x78;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    Off,
    /// One line of small figures with no panel behind them: the frame rate, the frames shown with
    /// frame generation and the frame time.
    Mini,
    Fps,
    Frame,
    Full,
    Ultra,
}

impl Level {
    pub const ALL: [Level; 6] = [Level::Off, Level::Mini, Level::Fps, Level::Frame, Level::Full, Level::Ultra];

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Mini => "Mini",
            Self::Fps => "FPS",
            Self::Frame => "Frame timing",
            Self::Full => "Full",
            Self::Ultra => "Ultra",
        }
    }
}

crate::choices!(Level {
    Level::Off => "Off",
    Level::Mini => "Mini",
    Level::Fps => "FPS",
    Level::Frame => "Frame timing",
    Level::Full => "Full",
    Level::Ultra => "Ultra",
});

/// The corner of the picture the performance HUD sits in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Corner {
    #[default]
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl Corner {
    pub const ALL: [Corner; 4] = [Corner::TopLeft, Corner::TopRight, Corner::BottomLeft, Corner::BottomRight];

    pub fn right(self) -> bool {
        matches!(self, Corner::TopRight | Corner::BottomRight)
    }

    pub fn bottom(self) -> bool {
        matches!(self, Corner::BottomLeft | Corner::BottomRight)
    }
}

crate::choices!(Corner {
    Corner::TopLeft => "Top left",
    Corner::TopRight => "Top right",
    Corner::BottomLeft => "Bottom left",
    Corner::BottomRight => "Bottom right",
});

static LEVEL: AtomicU8 = AtomicU8::new(Level::Off as u8);
static WAS_DOWN: AtomicBool = AtomicBool::new(false);
static FG_CAPTURE_WAS_DOWN: AtomicBool = AtomicBool::new(false);
static MARK_WAS_DOWN: AtomicBool = AtomicBool::new(false);
static FG_CAPTURE_TOGGLES: AtomicU8 = AtomicU8::new(0);
static FLIGHT: Mutex<Option<Flight>> = Mutex::new(None);

struct Flight {
    previous: Level,
    now: fn() -> u64,
    changes: Vec<(u64, Level)>,
}

pub fn start(at: Level) {
    set(at);
}

/// Shows `at`. True when it is the player's level to keep: false during a benchmark flight, whose level is its own
/// and gives way to the one before it after the report.
pub fn set(at: Level) -> bool {
    change(|_| at).1
}

/// Steps to `next(level)`, and tells the level it is at and whether that is the player's (no flight), both read
/// under the flight lock so a flight starting at the same moment can't come between them.
fn change(next: impl FnOnce(Level) -> Level) -> (Level, bool) {
    let mut flight = FLIGHT.lock().unwrap_or_else(|error| error.into_inner());
    let at = next(level());
    if at != level() {
        LEVEL.store(at as u8, Ordering::Relaxed);
        if let Some(flight) = flight.as_mut() {
            flight.changes.push(((flight.now)(), at));
        }
    }
    (at, flight.is_none())
}

pub fn start_flight(now: fn() -> u64, initial: Level) {
    let mut flight = FLIGHT.lock().unwrap_or_else(|error| error.into_inner());
    let previous = level();
    LEVEL.store(initial as u8, Ordering::Relaxed);
    *flight = Some(Flight {
        previous,
        now,
        changes: vec![(now(), initial)],
    });
}

pub fn flight_changes() -> Vec<(u64, Level)> {
    FLIGHT.lock().unwrap_or_else(|error| error.into_inner())
        .as_ref().map_or_else(Vec::new, |flight| flight.changes.clone())
}

pub fn finish_flight() {
    let mut flight = FLIGHT.lock().unwrap_or_else(|error| error.into_inner());
    if let Some(flight) = flight.take() {
        LEVEL.store(flight.previous as u8, Ordering::Relaxed);
    }
}

pub fn level() -> Level {
    Level::ALL[usize::from(LEVEL.load(Ordering::Relaxed)) % Level::ALL.len()]
}

/// Told each level F3 steps to outside a benchmark flight, to save it (`display.perf_hud`).
static ON_PRESS: OnceLock<fn(Level)> = OnceLock::new();
static ON_CAPTURE: OnceLock<fn()> = OnceLock::new();

pub fn on_capture(capture: fn()) {
    let _ = ON_CAPTURE.set(capture);
}

static ON_MARK: OnceLock<fn()> = OnceLock::new();
static MARK_KEY: AtomicU32 = AtomicU32::new(MarkKey::OFF.packed());

const NAMED_KEYS: [(&str, u8); 6] =
    [("Insert", 0x2d), ("Delete", 0x2e), ("Home", 0x24), ("End", 0x23), ("PageUp", 0x21), ("PageDown", 0x22)];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MarkKey {
    ctrl: bool,
    shift: bool,
    alt: bool,
    key: u8,
}

impl MarkKey {
    const OFF: Self = Self { ctrl: false, shift: false, alt: false, key: 0 };

    pub fn parse(text: &str) -> Result<Self, String> {
        let expected = || format!("`{text}` is not a key like Shift+F4 or Ctrl+M, or off");
        if text.trim().eq_ignore_ascii_case("off") {
            return Ok(Self::OFF);
        }
        let mut parts: Vec<&str> = text.split('+').map(str::trim).collect();
        let key = parts.pop().and_then(key_code).ok_or_else(expected)?;
        if key == F3 {
            return Err("F3 steps the performance overlay".to_owned());
        }
        let mut mark = Self { key, ..Self::OFF };
        for part in parts {
            let held = match part.to_ascii_lowercase().as_str() {
                "ctrl" => &mut mark.ctrl,
                "shift" => &mut mark.shift,
                "alt" => &mut mark.alt,
                _ => return Err(expected()),
            };
            if std::mem::replace(held, true) {
                return Err(expected());
            }
        }
        Ok(mark)
    }

    pub fn bound(self) -> bool {
        self.key != 0
    }

    const fn packed(self) -> u32 {
        self.key as u32 | (self.ctrl as u32) << 8 | (self.shift as u32) << 9 | (self.alt as u32) << 10
    }

    const fn unpacked(bits: u32) -> Self {
        Self { ctrl: bits & (1 << 8) != 0, shift: bits & (1 << 9) != 0, alt: bits & (1 << 10) != 0, key: bits as u8 }
    }
}

impl Default for MarkKey {
    fn default() -> Self {
        Self::OFF
    }
}

impl std::fmt::Display for MarkKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if !self.bound() {
            return f.write_str("off");
        }
        for (held, name) in [(self.ctrl, "Ctrl+"), (self.shift, "Shift+"), (self.alt, "Alt+")] {
            if held {
                f.write_str(name)?;
            }
        }
        match self.key {
            b'A'..=b'Z' | b'0'..=b'9' => write!(f, "{}", char::from(self.key)),
            0x70..=0x7b => write!(f, "F{}", self.key - 0x6f),
            key => f.write_str(NAMED_KEYS.iter().find(|named| named.1 == key).map_or("", |named| named.0)),
        }
    }
}

impl serde::Serialize for MarkKey {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> serde::Deserialize<'de> for MarkKey {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = <String as serde::Deserialize>::deserialize(deserializer)?;
        Self::parse(&text).map_err(serde::de::Error::custom)
    }
}

crate::text!(MarkKey);

fn key_code(name: &str) -> Option<u8> {
    match name.to_ascii_uppercase().as_bytes() {
        [key @ (b'A'..=b'Z' | b'0'..=b'9')] => Some(*key),
        [b'F', number @ ..] => {
            let number: u8 = std::str::from_utf8(number).ok()?.parse().ok()?;
            (1..=12).contains(&number).then(|| 0x6f + number)
        }
        _ => NAMED_KEYS.iter().find(|named| named.0.eq_ignore_ascii_case(name)).map(|named| named.1),
    }
}

pub fn on_mark(mark: fn()) {
    let _ = ON_MARK.set(mark);
}

pub fn set_mark_key(key: MarkKey) {
    MARK_KEY.store(key.packed(), Ordering::Relaxed);
}

pub fn mark_key() -> MarkKey {
    MarkKey::unpacked(MARK_KEY.load(Ordering::Relaxed))
}

pub fn on_press(keep: fn(Level)) {
    let _ = ON_PRESS.set(keep);
}

pub fn fg_capture_toggles() -> u8 {
    FG_CAPTURE_TOGGLES.load(Ordering::Relaxed)
}

pub fn poll_keys(down: &[u8]) {
    poll(down, ON_PRESS.get().copied());
}

/// Steps the performance HUD by `delta` (wrapping through [`Level::ALL`]) and saves the choice
/// outside a benchmark flight, as F3 does.
pub fn step(delta: i32) -> Level {
    step_with(delta, ON_PRESS.get().copied())
}

fn step_with(delta: i32, keep: Option<fn(Level)>) -> Level {
    let (now, players) = change(|level| {
        let next = (level as i32 + delta).rem_euclid(Level::ALL.len() as i32) as usize;
        Level::ALL[next]
    });
    tracing::info!(level = ?now, "performance HUD");
    if players && let Some(keep) = keep {
        keep(now);
    }
    now
}

fn poll(down: &[u8], keep: Option<fn(Level)>) {
    let shift = down.iter().any(|key| matches!(key, 0x10 | 0xa0 | 0xa1));
    let fg_down = shift && down.contains(&F9);
    if !FG_CAPTURE_WAS_DOWN.swap(fg_down, Ordering::Relaxed) && fg_down {
        let n = FG_CAPTURE_TOGGLES.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        tracing::info!(toggles = n, "Frame generation capture hotkey (Shift+F9)");
    }
    let mark = mark_key();
    let held = |keys: [u8; 3]| down.iter().any(|key| keys.contains(key));
    let mark_down = mark.bound()
        && down.contains(&mark.key)
        && (mark.ctrl, mark.shift, mark.alt) == (held([0x11, 0xa2, 0xa3]), shift, held([0x12, 0xa4, 0xa5]));
    if !MARK_WAS_DOWN.swap(mark_down, Ordering::Relaxed)
        && mark_down
        && let Some(mark) = ON_MARK.get()
    {
        mark();
    }
    let is_down = down.contains(&F3);
    if !WAS_DOWN.swap(is_down, Ordering::Relaxed) && is_down {
        if shift
            && let Some(capture) = ON_CAPTURE.get()
        {
            capture();
            return;
        }
        step_with(1, keep);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_config_offers_every_hud_level() {
        let crate::config::Shape::Choice { options, .. } = <Level as crate::config::Setting>::shape() else {
            panic!("display.perf_hud is not a choice");
        };
        assert_eq!(options.len(), Level::ALL.len(), "one choice per HUD level");
        let labels: Vec<&str> = options.iter().map(|choice| choice.label.as_ref()).collect();
        assert!(labels.contains(&"Ultra"), "the config does not offer the Ultra level: {labels:?}");
    }

    static KEPT: Mutex<Vec<Level>> = Mutex::new(Vec::new());

    fn keep(level: Level) {
        KEPT.lock().unwrap().push(level);
    }

    #[test]
    fn each_press_steps_once_wraps_and_is_kept_outside_a_flight() {
        let start = level();
        set(Level::Off);
        let steps = [Level::Mini, Level::Fps, Level::Frame, Level::Full, Level::Ultra, Level::Off];
        for expected in steps {
            poll(&[F3], Some(keep));
            poll(&[F3], Some(keep));
            poll(&[], Some(keep));
            assert_eq!(level(), expected);
        }
        assert_eq!(*KEPT.lock().unwrap(), steps, "each press outside a flight is kept once");
        assert!(set(Level::Full), "a level set outside a flight is the player's");
        start_flight(|| 42, Level::Ultra);
        assert_eq!(level(), Level::Ultra);
        poll(&[F3], Some(keep));
        poll(&[], Some(keep));
        assert_eq!(flight_changes(), [(42, Level::Ultra), (42, Level::Off)]);
        assert_eq!(KEPT.lock().unwrap().len(), steps.len(), "a press in a flight is not kept");
        assert!(!set(Level::Fps), "a level set in a flight is the flight's");
        finish_flight();
        assert_eq!(level(), Level::Full);
        assert_eq!(step_with(-1, None), Level::Frame);
        set(Level::Off);
        assert_eq!(step_with(-1, None), Level::Ultra);
        set(start);
    }
}
