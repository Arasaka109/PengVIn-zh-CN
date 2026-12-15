use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};

pub use crate::menu_vehicles::{
    VEHICLE_CATEGORIES, VEHICLES, Vehicle, VehicleCategory, vehicle_by_model, vehicles_in,
};

pub const WEATHERS: [(&str, &str); 17] = [
    ("Sunny", "am_sunny"),
    ("Clear", "am_clear"),
    ("Scattered clouds", "am_scattered_clouds"),
    ("Cloudy", "am_clouds"),
    ("Overcast", "am_overcast"),
    ("Haze", "am_haze"),
    ("Misty", "am_misty"),
    ("Fog", "am_fog"),
    ("Drizzle", "am_drizzle"),
    ("Shower", "am_shower"),
    ("Rain", "am_rain"),
    ("Heavy rain", "am_heavyrain"),
    ("Thunderstorm", "am_thunder_storm"),
    ("Hail", "hail"),
    ("Tropical storm", "am_tropical_storm"),
    ("Hurricane", "am_hurricane"),
    ("Sandstorm", "sandstorm"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Destination {
    /// The map's waypoint, on the highest surface there.
    Waypoint,
    Airport,
    Beach,
    Downtown,
    GolfIsland,
}

const DESTINATIONS: [(Destination, &str); 5] = [
    (Destination::Waypoint, "Waypoint"),
    (Destination::Airport, "Airport"),
    (Destination::Beach, "Beach"),
    (Destination::Downtown, "Downtown"),
    (Destination::GolfIsland, "Golf Island"),
];

pub const CASH_STEP: i64 = 1_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    GodToggle,
    VehicleGodToggle,
    ClearWanted,
    NeverWantedToggle,
    ClockStep(i32),
    WeatherStep(i32),
    Teleport(Destination),
    Spawn(&'static Vehicle),
    AddCash,
    Save,
    RepairVehicle,
    Heal,
    RunBenchmark,
    Hold(Switch),
}

/// The world hold's switches (the loader's `route/hold.rs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Switch {
    Freeze,
    Empty,
    HidePlayer,
}

/// What the menu may offer for a benchmark run, published by the loader.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Benchmark {
    Available,
    Unavailable(String),
}

impl Default for Benchmark {
    fn default() -> Self {
        Self::Unavailable("benchmark availability is not checked yet".into())
    }
}

impl Benchmark {
    fn disabled_reason(&self) -> Option<&str> {
        match self {
            Self::Available => None,
            Self::Unavailable(why) => Some(why),
        }
    }

    fn enabled(&self) -> bool {
        matches!(self, Self::Available)
    }
}

const KEY_BACK: u8 = 0x08;
const KEY_ENTER: u8 = 0x0D;
const KEY_LEFT: u8 = 0x25;
const KEY_UP: u8 = 0x26;
const KEY_RIGHT: u8 = 0x27;
const KEY_DOWN: u8 = 0x28;
const KEY_MENU: u8 = 0x7A;
/// F10: noclip on and off, menu open or not.
const KEY_NOCLIP: u8 = 0x79;
const INPUT_KEYS: [u8; 8] = [
    KEY_MENU, KEY_UP, KEY_DOWN, KEY_LEFT, KEY_RIGHT, KEY_ENTER, KEY_BACK, KEY_NOCLIP,
];
/// The keys noclip moves with, kept from the title while it is on: W, S, A, D, Space, then the
/// Ctrl and Shift keys (generic, left and right).
const NOCLIP_MOVE_KEYS: [u8; 11] = [0x57, 0x53, 0x41, 0x44, 0x20, 0x11, 0xA2, 0xA3, 0x10, 0xA0, 0xA1];

/// Pad button bits accepted by [`poll_pad`].
pub const PAD_A: u32 = 1 << 0;
pub const PAD_B: u32 = 1 << 1;
pub const PAD_Y: u32 = 1 << 2;
pub const PAD_UP: u32 = 1 << 3;
pub const PAD_DOWN: u32 = 1 << 4;
pub const PAD_LEFT: u32 = 1 << 5;
pub const PAD_RIGHT: u32 = 1 << 6;

const MAIN_TITLE: &str = "Mod Menu";
const MAIN_HINT: &str = "UP/DOWN MOVE   LEFT/RIGHT CHANGE   ENTER RUN   F10 NOCLIP   F11 CLOSE";
const MAIN_HINT_PAD: &str = "DPAD MOVE/CHANGE   A RUN   B / DOWN+Y CLOSE";
const SUBMENU_HINT: &str = "UP/DOWN MOVE   ENTER SPAWN   LEFT/BS BACK   F11 CLOSE";
const SUBMENU_HINT_PAD: &str = "DPAD MOVE   A SPAWN   B BACK   DOWN+Y CLOSE";
const SUBMENU_WINDOW: usize = 11;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Row {
    #[default]
    Time,
    Weather,
    Teleport,
    Spawn,
    Cash,
    Save,
    God,
    VehicleGod,
    Noclip,
    PerfHud,
    Wanted,
    NeverWanted,
    RepairVehicle,
    Heal,
    Benchmark,
    Hold(Switch),
}

const ROWS: [Row; 18] = [
    Row::Time,
    Row::Weather,
    Row::Teleport,
    Row::Spawn,
    Row::Cash,
    Row::Save,
    Row::God,
    Row::VehicleGod,
    Row::Noclip,
    Row::PerfHud,
    Row::Wanted,
    Row::NeverWanted,
    Row::RepairVehicle,
    Row::Heal,
    Row::Benchmark,
    Row::Hold(Switch::Freeze),
    Row::Hold(Switch::Empty),
    Row::Hold(Switch::HidePlayer),
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ItemKind {
    /// `< value >` cycled with Left/Right; `enter_label` when Enter also runs an action.
    Choice {
        value: String,
        enter_label: Option<&'static str>,
    },
    Toggle(bool),
    Action {
        disabled_reason: Option<String>,
    },
    Back,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub section: Option<&'static str>,
    pub label: String,
    pub key_badge: Option<&'static str>,
    pub kind: ItemKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Screen {
    Main {
        noclip: bool,
    },
    Submenu {
        category: &'static str,
        position: String,
        /// `(start, window, total)` when the list scrolls.
        scroll: Option<(usize, usize, usize)>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shown {
    pub screen: Screen,
    pub title: String,
    pub hint: String,
    pub pad_hint: bool,
    pub selected: usize,
    pub status: String,
    pub items: Vec<Item>,
}

#[derive(Clone, Copy)]
struct VehicleSubmenu {
    category: VehicleCategory,
    /// 0 is "< Back"; 1..=len are vehicles in `category`.
    selected: usize,
}

#[derive(Default)]
struct State {
    visible: bool,
    suspended: bool,
    held: [bool; INPUT_KEYS.len()],
    pad_held: u32,
    chord_held: bool,
    pad_hint: bool,
    selected: usize,
    destination: usize,
    category: usize,
    submenu: Option<VehicleSubmenu>,
    god: bool,
    vehicle_god: bool,
    never_wanted: bool,
    clock: Option<(u32, u32)>,
    weather: Option<usize>,
    benchmark: Benchmark,
    hold: Hold,
    status: String,
    requests: Vec<Request>,
}

pub fn cycle(index: usize, delta: i32, len: usize) -> usize {
    (index as i32 + delta).rem_euclid(len as i32) as usize
}

impl State {
    fn shown(&self) -> Shown {
        if let Some(sub) = self.submenu {
            let list: Vec<&'static Vehicle> = vehicles_in(sub.category).collect();
            let total = list.len() + 1;
            let selected = sub.selected.min(total - 1);
            let window = total.min(SUBMENU_WINDOW);
            let start = if selected + 1 > window {
                (selected + 1 - window).min(total - window)
            } else {
                0
            };
            let mut items = Vec::with_capacity(window);
            for idx in start..(start + window) {
                if idx == 0 {
                    items.push(Item {
                        section: None,
                        label: "Back".into(),
                        key_badge: None,
                        kind: ItemKind::Back,
                    });
                } else {
                    items.push(Item {
                        section: None,
                        label: list[idx - 1].name.into(),
                        key_badge: None,
                        kind: ItemKind::Action { disabled_reason: None },
                    });
                }
            }
            let pos = if selected == 0 {
                format!("{} vehicles", list.len())
            } else {
                format!("{selected} / {}", list.len())
            };
            return Shown {
                screen: Screen::Submenu {
                    category: sub.category.label(),
                    position: pos,
                    scroll: (total > window).then_some((start, window, total)),
                },
                title: sub.category.label().into(),
                hint: if self.pad_hint { SUBMENU_HINT_PAD } else { SUBMENU_HINT }.into(),
                pad_hint: self.pad_hint,
                selected: selected - start,
                status: self.status.clone(),
                items,
            };
        }
        let clock = self
            .clock
            .map_or_else(|| "--:--".into(), |(h, m)| format!("{h:02}:{m:02}"));
        let weather = self.weather.map_or("Live", |index| WEATHERS[index].0);
        let noclip = noclip_on();
        let choice = |section, label, key_badge, value: String, enter_label| Item {
            section,
            label: String::from(label),
            key_badge,
            kind: ItemKind::Choice { value, enter_label },
        };
        let action = |section, label, disabled_reason: Option<String>| Item {
            section,
            label: String::from(label),
            key_badge: None,
            kind: ItemKind::Action { disabled_reason },
        };
        let toggle = |section, label, key_badge, on| Item {
            section,
            label: String::from(label),
            key_badge,
            kind: ItemKind::Toggle(on),
        };
        Shown {
            screen: Screen::Main { noclip },
            title: MAIN_TITLE.into(),
            hint: if self.pad_hint { MAIN_HINT_PAD } else { MAIN_HINT }.into(),
            pad_hint: self.pad_hint,
            selected: self.selected,
            status: self.status.clone(),
            items: vec![
                choice(Some("WORLD"), "Time", None, clock, None),
                choice(None, "Weather", None, weather.into(), None),
                choice(
                    None,
                    "Teleport to",
                    None,
                    DESTINATIONS[self.destination].1.into(),
                    Some("Go"),
                ),
                choice(
                    None,
                    "Spawn vehicle",
                    None,
                    VEHICLE_CATEGORIES[self.category].label().into(),
                    Some("Open"),
                ),
                action(Some("PLAYER & VEHICLE"), "Add $1,000", None),
                action(None, "Save game", None),
                toggle(None, "God mode", None, self.god),
                toggle(None, "Vehicle god mode", None, self.vehicle_god),
                toggle(None, "Noclip", Some("F10"), noclip),
                choice(
                    None,
                    "Stats HUD",
                    Some("F3"),
                    crate::hud::level().label().into(),
                    None,
                ),
                action(None, "Clear wanted", None),
                toggle(None, "Never wanted", None, self.never_wanted),
                action(None, "Repair vehicle", None),
                action(None, "Heal to full", None),
                action(
                    Some("SESSION"),
                    "Run benchmark",
                    self.benchmark.disabled_reason().map(str::to_owned),
                ),
                toggle(None, "Freeze world", None, self.hold.freeze),
                toggle(None, "Empty streets", None, self.hold.empty),
                toggle(None, "Hide player", None, self.hold.hidden),
            ],
        }
    }

    fn view(&self) -> Option<Shown> {
        (self.visible && !self.suspended).then(|| self.shown())
    }

    fn key(&mut self, key: u8) {
        if key == KEY_MENU {
            self.visible = !self.visible;
            return;
        }
        if key == KEY_NOCLIP {
            toggle_noclip();
            return;
        }
        if !self.visible || self.suspended {
            return;
        }
        if let Some(mut sub) = self.submenu {
            let count = vehicles_in(sub.category).count();
            let total = count + 1;
            match key {
                KEY_UP => {
                    sub.selected = cycle(sub.selected, -1, total);
                    self.submenu = Some(sub);
                }
                KEY_DOWN => {
                    sub.selected = cycle(sub.selected, 1, total);
                    self.submenu = Some(sub);
                }
                KEY_LEFT | KEY_BACK => {
                    self.submenu = None;
                }
                KEY_ENTER => {
                    if sub.selected == 0 {
                        self.submenu = None;
                    } else if let Some(vehicle) = vehicles_in(sub.category).nth(sub.selected - 1)
                        && self.requests.len() < 64
                    {
                        self.requests.push(Request::Spawn(vehicle));
                    }
                }
                _ => {}
            }
            return;
        }
        let delta = if matches!(key, KEY_UP | KEY_LEFT) {
            -1
        } else {
            1
        };
        let row = ROWS[self.selected];
        let request = match (key, row) {
            (KEY_UP | KEY_DOWN, _) => {
                self.selected = cycle(self.selected, delta, ROWS.len());
                return;
            }
            (KEY_LEFT | KEY_RIGHT, Row::Teleport) => {
                self.destination = cycle(self.destination, delta, DESTINATIONS.len());
                return;
            }
            (KEY_LEFT | KEY_RIGHT, Row::Spawn) => {
                self.category = cycle(self.category, delta, VEHICLE_CATEGORIES.len());
                return;
            }
            (KEY_ENTER, Row::Spawn) => {
                let category = VEHICLE_CATEGORIES[self.category];
                let selected = usize::from(vehicles_in(category).next().is_some());
                self.submenu = Some(VehicleSubmenu { category, selected });
                return;
            }
            (KEY_LEFT | KEY_RIGHT, Row::Time) => Request::ClockStep(delta),
            (KEY_LEFT | KEY_RIGHT, Row::Weather) => Request::WeatherStep(delta),
            (KEY_ENTER, Row::Teleport) => Request::Teleport(DESTINATIONS[self.destination].0),
            (KEY_ENTER, Row::Cash) => Request::AddCash,
            (KEY_ENTER, Row::Save) => Request::Save,
            (KEY_ENTER, Row::God) => Request::GodToggle,
            (KEY_ENTER, Row::VehicleGod) => Request::VehicleGodToggle,
            (KEY_LEFT | KEY_RIGHT | KEY_ENTER, Row::Noclip) => {
                toggle_noclip();
                return;
            }
            (KEY_LEFT | KEY_RIGHT, Row::PerfHud) => {
                crate::hud::step(delta);
                return;
            }
            (KEY_ENTER, Row::PerfHud) => {
                crate::hud::step(1);
                return;
            }
            (KEY_ENTER, Row::Wanted) => Request::ClearWanted,
            (KEY_ENTER, Row::NeverWanted) => Request::NeverWantedToggle,
            (KEY_ENTER, Row::RepairVehicle) => Request::RepairVehicle,
            (KEY_ENTER, Row::Heal) => Request::Heal,
            (KEY_ENTER, Row::Benchmark) if !self.benchmark.enabled() => return,
            (KEY_ENTER, Row::Benchmark) => Request::RunBenchmark,
            (KEY_ENTER, Row::Hold(switch)) => Request::Hold(switch),
            _ => return,
        };
        // Input can arrive while the title has no running script tick.
        if self.requests.len() < 64 {
            self.requests.push(request);
        }
    }

    fn poll_pad(&mut self, buttons: u32, chord: bool) -> PadMenuState {
        let prev_buttons = std::mem::replace(&mut self.pad_held, buttons);
        let prev_chord = std::mem::replace(&mut self.chord_held, chord);
        if self.suspended {
            return PadMenuState { open: false, suspended: true };
        }
        if chord && !prev_chord {
            self.visible = !self.visible;
            if self.visible {
                self.pad_hint = true;
            }
            return PadMenuState { open: self.visible, suspended: false };
        }
        if !self.visible {
            return PadMenuState { open: false, suspended: false };
        }
        let pressed = buttons & !prev_buttons;
        if pressed & (PAD_UP | PAD_DOWN | PAD_LEFT | PAD_RIGHT | PAD_A | PAD_B) != 0 {
            self.pad_hint = true;
        }
        if pressed & PAD_B != 0 {
            if self.submenu.is_some() {
                self.submenu = None;
            } else {
                self.visible = false;
            }
            return PadMenuState { open: self.visible, suspended: false };
        }
        for (bit, key) in [
            (PAD_UP, KEY_UP),
            (PAD_DOWN, KEY_DOWN),
            (PAD_LEFT, KEY_LEFT),
            (PAD_RIGHT, KEY_RIGHT),
            (PAD_A, KEY_ENTER),
        ] {
            if pressed & bit != 0 {
                self.key(key);
            }
        }
        PadMenuState { open: self.visible, suspended: false }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PadMenuState {
    pub open: bool,
    pub suspended: bool,
}

static STORY_SAVES: AtomicU64 = AtomicU64::new(0);

pub fn story_save_committed() {
    if ON.load(Ordering::Relaxed) {
        STORY_SAVES.fetch_add(1, Ordering::Release);
    }
}

pub fn story_saves() -> u64 {
    STORY_SAVES.load(Ordering::Acquire)
}

static MENU: Mutex<Option<State>> = Mutex::new(None);
/// Set once by [`start`]. Without `title.mod_menu` it stays false and each hook the rest of the
/// port calls (`ready`, `captures`, `shown`, `story_save_committed`) returns on this one load.
static ON: AtomicBool = AtomicBool::new(false);

fn with<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    MENU.lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_mut()
        .map(f)
}

pub fn start() {
    *MENU.lock().unwrap_or_else(|e| e.into_inner()) = Some(State::default());
    ON.store(true, Ordering::Release);
}

pub fn ready() -> bool {
    ON.load(Ordering::Relaxed)
}

pub fn shown() -> Option<Shown> {
    if !ON.load(Ordering::Relaxed) {
        return None;
    }
    with(|state| state.view()).flatten()
}

pub fn captures(key: u8) -> bool {
    if !ON.load(Ordering::Relaxed) {
        return false;
    }
    if key == KEY_NOCLIP || (noclip_on() && NOCLIP_MOVE_KEYS.contains(&key)) {
        return true;
    }
    INPUT_KEYS.contains(&key)
        && with(|state| key == KEY_MENU || (state.visible && !state.suspended)).unwrap_or(false)
}

pub fn poll_keys(down: &[u8]) {
    with(|state| {
        for (index, key) in INPUT_KEYS.into_iter().enumerate() {
            let pressed = down.contains(&key);
            if pressed && !state.held[index] {
                if key == KEY_MENU || (state.visible && !state.suspended && key != KEY_NOCLIP) {
                    state.pad_hint = false;
                }
                state.key(key);
            }
            state.held[index] = pressed;
        }
        let held = if noclip_on() && !state.visible { noclip_bits(down) } else { 0 };
        NOCLIP_HELD.store(held, Ordering::Relaxed);
    });
}

/// Processes one host pad poll (`buttons` in [`PAD_A`]..[`PAD_RIGHT`], `chord` when a single pad
/// holds D-pad down and Y together).
pub fn poll_pad(buttons: u32, chord: bool) -> PadMenuState {
    if !ON.load(Ordering::Relaxed) {
        return PadMenuState::default();
    }
    with(|state| state.poll_pad(buttons, chord)).unwrap_or_default()
}

/// What the loader holds the world in.
#[derive(Clone, Copy, Debug, Default)]
pub struct Hold {
    pub freeze: bool,
    pub empty: bool,
    pub hidden: bool,
}


/// Noclip: F10 or the menu's row. On foot the fly thread moves the player's figure through its
/// memory along the camera, once a frame, through walls. In a vehicle it flies rather than clips:
/// the mod menu's tick gives the vehicle a velocity with its gravity off, so the title's physics
/// still move it and it bumps off what it meets.
static NOCLIP: AtomicBool = AtomicBool::new(false);
/// The movement keys held, a bit each in [`NoclipHeld`]'s order.
static NOCLIP_HELD: AtomicU8 = AtomicU8::new(0);
/// Whether the player is in a vehicle, as the mod menu's tick last found while noclip is on.
static NOCLIP_IN_VEHICLE: AtomicBool = AtomicBool::new(false);
/// The camera's facing (its second row), as the fly thread last read it: f32 bits.
static NOCLIP_FACING: [AtomicU32; 3] = [AtomicU32::new(0), AtomicU32::new(0x3f80_0000), AtomicU32::new(0)];

/// Noclip's metres a second on foot, how many times that with Shift, and how many times faster a vehicle flies.
pub const NOCLIP_SPEED: f32 = 10.0;
pub const NOCLIP_FAST: f32 = 4.0;
pub const NOCLIP_VEHICLE: f32 = 4.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NoclipHeld {
    pub forward: bool,
    pub back: bool,
    pub left: bool,
    pub right: bool,
    pub up: bool,
    pub down: bool,
    pub fast: bool,
}

/// Noclip's motion over `dt` seconds (with `dt` 1, its velocity): along `facing` made level,
/// sideways (that turned right), and up or down; two keys at once no faster than one.
pub fn noclip_motion(held: NoclipHeld, facing: [f32; 3], dt: f32) -> [f32; 3] {
    let level = facing[0].hypot(facing[1]);
    let (fx, fy) = if level > 1e-3 { (facing[0] / level, facing[1] / level) } else { (0.0, 1.0) };
    let axis = |a: bool, b: bool| f32::from(u8::from(a)) - f32::from(u8::from(b));
    let (ahead, side, up) = (axis(held.forward, held.back), axis(held.right, held.left), axis(held.up, held.down));
    let mut v = [ahead * fx + side * fy, ahead * fy - side * fx, up];
    let length = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if length > 1.0 {
        v = v.map(|c| c / length);
    }
    let speed = NOCLIP_SPEED * if held.fast { NOCLIP_FAST } else { 1.0 } * dt;
    v.map(|c| c * speed)
}

/// The heading (radians, 0 north, counter-clockwise) of `facing` made level.
pub fn noclip_heading(facing: [f32; 3]) -> f32 {
    (-facing[0]).atan2(facing[1])
}

fn noclip_bits(down: &[u8]) -> u8 {
    let any = |keys: &[u8]| keys.iter().any(|k| down.contains(k));
    [
        any(&[0x57]),
        any(&[0x53]),
        any(&[0x41]),
        any(&[0x44]),
        any(&[0x20]),
        any(&[0x11, 0xA2, 0xA3]),
        any(&[0x10, 0xA0, 0xA1]),
    ]
    .iter()
    .enumerate()
    .fold(0, |bits, (i, &on)| bits | (u8::from(on) << i))
}

fn toggle_noclip() {
    let on = !NOCLIP.fetch_xor(true, Ordering::AcqRel);
    if !on {
        NOCLIP_HELD.store(0, Ordering::Relaxed);
    }
}

pub fn noclip_on() -> bool {
    NOCLIP.load(Ordering::Acquire)
}

pub fn set_noclip(on: bool) {
    NOCLIP.store(on, Ordering::Release);
    if !on {
        NOCLIP_HELD.store(0, Ordering::Relaxed);
    }
}

pub fn noclip_held() -> NoclipHeld {
    held_from(NOCLIP_HELD.load(Ordering::Relaxed))
}

fn held_from(bits: u8) -> NoclipHeld {
    let bit = |i: u8| bits & (1 << i) != 0;
    NoclipHeld {
        forward: bit(0),
        back: bit(1),
        left: bit(2),
        right: bit(3),
        up: bit(4),
        down: bit(5),
        fast: bit(6),
    }
}

pub fn noclip_in_vehicle() -> bool {
    NOCLIP_IN_VEHICLE.load(Ordering::Acquire)
}

pub fn set_noclip_in_vehicle(on: bool) {
    NOCLIP_IN_VEHICLE.store(on, Ordering::Release);
}

pub fn set_noclip_facing(facing: [f32; 3]) {
    for (cell, v) in NOCLIP_FACING.iter().zip(facing) {
        cell.store(v.to_bits(), Ordering::Relaxed);
    }
}

pub fn noclip_facing() -> [f32; 3] {
    NOCLIP_FACING.each_ref().map(|cell| f32::from_bits(cell.load(Ordering::Relaxed)))
}

pub fn publish(
    god: bool,
    vehicle_god: bool,
    never_wanted: bool,
    clock: Option<(u32, u32)>,
    weather: Option<usize>,
    status: &str,
    benchmark: Benchmark,
    hold: Hold,
) {
    with(|state| {
        state.hold = hold;
        state.god = god;
        state.vehicle_god = vehicle_god;
        state.never_wanted = never_wanted;
        state.clock = clock;
        state.weather = weather;
        state.benchmark = benchmark;
        if state.status != status {
            status.clone_into(&mut state.status);
        }
    });
}

/// Hide the menu and ignore its keys while a benchmark flight or its report owns the screen.
pub fn suspend() {
    with(|state| {
        state.suspended = true;
        state.visible = false;
    });
}

/// Let the menu open again unless `busy`, read under the menu's lock so a racing [`suspend`] wins.
pub fn resume_unless(busy: impl FnOnce() -> bool) {
    with(|state| {
        if !busy() {
            state.suspended = false;
        }
    });
}

pub fn take_requests() -> Vec<Request> {
    with(|state| std::mem::take(&mut state.requests)).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn select(state: &mut State, row: Row) {
        state.selected = ROWS
            .iter()
            .position(|candidate| *candidate == row)
            .expect("the row is listed");
    }

    fn press(benchmark: Benchmark, key: u8) -> State {
        let mut state = State {
            benchmark,
            visible: true,
            ..State::default()
        };
        select(&mut state, Row::Benchmark);
        state.key(key);
        state
    }

    #[test]
    fn noclip_reads_each_movement_key_and_both_sides_of_ctrl_and_shift() {
        let none = NoclipHeld::default();
        let cases: [(&[u8], NoclipHeld); 8] = [
            (&[0x57], NoclipHeld { forward: true, ..none }),
            (&[0x53], NoclipHeld { back: true, ..none }),
            (&[0x41, 0x44], NoclipHeld { left: true, right: true, ..none }),
            (&[0x20], NoclipHeld { up: true, ..none }),
            (&[0xA3], NoclipHeld { down: true, ..none }),
            (&[0x11], NoclipHeld { down: true, ..none }),
            (&[0xA0, 0x57], NoclipHeld { fast: true, forward: true, ..none }),
            (&[0x45, KEY_NOCLIP], none),
        ];
        for (down, want) in cases {
            assert_eq!(held_from(noclip_bits(down)), want, "{down:x?}");
        }
    }

    #[test]
    fn f10_toggles_noclip_with_the_menu_closed_and_noclip_keeps_its_keys_from_the_title() {
        // The menu on without `start`, which would reset the state another test may be using.
        ON.store(true, Ordering::Release);
        set_noclip(false);
        let mut state = State::default();
        assert!(captures(KEY_NOCLIP), "F10 is ours even with noclip off");
        assert!(!captures(0x57), "W reaches the title while noclip is off");
        state.key(KEY_NOCLIP);
        assert!(noclip_on(), "F10 turned it on with the menu closed");
        assert!(NOCLIP_MOVE_KEYS.iter().all(|&key| captures(key)), "every movement key is kept");
        assert!(!captures(0x45), "a key noclip does not use still reaches the title");
        state.key(KEY_NOCLIP);
        assert!(!noclip_on());
        assert!(!captures(0x57));
    }

    #[test]
    fn noclip_moves_along_the_level_camera_and_no_faster_on_a_diagonal() {
        const NORTH: [f32; 3] = [0.0, 1.0, 0.0];
        let none = NoclipHeld::default();
        let s = NOCLIP_SPEED;
        let d = s / 2f32.sqrt();
        let cases = [
            ("forward, facing north", NoclipHeld { forward: true, ..none }, NORTH, [0.0, s, 0.0]),
            ("back", NoclipHeld { back: true, ..none }, NORTH, [0.0, -s, 0.0]),
            ("right of north is east", NoclipHeld { right: true, ..none }, NORTH, [s, 0.0, 0.0]),
            ("up", NoclipHeld { up: true, ..none }, NORTH, [0.0, 0.0, s]),
            ("forward and right", NoclipHeld { forward: true, right: true, ..none }, NORTH, [d, d, 0.0]),
            ("a camera looking down still goes level", NoclipHeld { forward: true, ..none }, [0.0, 0.5, -0.8], [0.0, s, 0.0]),
            ("a camera straight down goes north", NoclipHeld { forward: true, ..none }, [0.0, 0.0, -1.0], [0.0, s, 0.0]),
            ("Shift", NoclipHeld { forward: true, fast: true, ..none }, NORTH, [0.0, s * NOCLIP_FAST, 0.0]),
            ("nothing held", none, NORTH, [0.0, 0.0, 0.0]),
        ];
        for (what, held, facing, want) in cases {
            let got = noclip_motion(held, facing, 1.0);
            assert!(got.iter().zip(&want).all(|(a, b)| (a - b).abs() < 1e-4), "{what}: {got:?}, want {want:?}");
        }
    }

    #[test]
    fn noclip_heading_is_zero_north_and_counter_clockwise() {
        let cases = [([0.0, 1.0, 0.0], 0.0), ([-1.0, 0.0, 0.0], 90.0), ([0.0, -1.0, 0.0], 180.0), ([1.0, 0.0, 0.0], -90.0)];
        for (facing, degrees) in cases {
            let got = noclip_heading(facing).to_degrees();
            assert!((got - degrees).abs() < 1e-3 || (got.abs() - 180.0).abs() < 1e-3 && degrees == 180.0, "{facing:?}: {got}");
        }
    }

    #[test]
    fn one_enter_queues_one_benchmark_request() {
        let state = press(Benchmark::Available, KEY_ENTER);
        assert_eq!(state.requests, [Request::RunBenchmark]);
    }

    #[test]
    fn disabled_benchmark_entry_shows_its_reason_and_queues_nothing() {
        for why in [
            "a benchmark is already active",
            "the route certificate is for a different title build",
        ] {
            let state = press(Benchmark::Unavailable(why.into()), KEY_ENTER);
            assert!(state.requests.is_empty(), "{why}");
            let item = &state.shown().items[state.selected];
            assert_eq!(
                item.kind,
                ItemKind::Action {
                    disabled_reason: Some(why.into()),
                },
                "{why}"
            );
        }
    }

    #[test]
    fn a_suspend_racing_the_resume_decision_leaves_the_menu_suspended() {
        start();
        let preparing = std::sync::Arc::new(AtomicBool::new(false));
        let mut request = None;
        resume_unless(|| {
            let flag = std::sync::Arc::clone(&preparing);
            // The pause page asks for a run while the script thread is deciding.
            request = Some(std::thread::spawn(move || {
                flag.store(true, Ordering::Release);
                suspend();
            }));
            preparing.load(Ordering::Acquire)
        });
        request.unwrap().join().unwrap();
        assert!(with(|state| state.suspended).unwrap(), "the request's suspend lands after the decision");
        resume_unless(|| preparing.load(Ordering::Acquire));
        assert!(with(|state| state.suspended).unwrap(), "no resume while the run prepares");
    }

    #[test]
    fn suspended_menu_stays_hidden_and_ignores_enter() {
        let mut state = State {
            benchmark: Benchmark::Available,
            visible: true,
            suspended: true,
            ..State::default()
        };
        select(&mut state, Row::Benchmark);
        state.key(KEY_ENTER);
        assert!(state.requests.is_empty());
        assert!(state.view().is_none());
        state.suspended = false;
        assert!(state.view().is_some());
    }

    #[test]
    fn pad_chord_toggles_menu_once_per_press_and_does_not_move_selection_on_open() {
        let mut state = State::default();
        assert!(!state.visible);

        // Opening with D-pad down + Y held together toggles once and leaves selection on row 0.
        assert_eq!(
            state.poll_pad(PAD_DOWN | PAD_Y, true),
            PadMenuState { open: true, suspended: false }
        );
        assert_eq!(state.selected, 0);
        assert_eq!(state.shown().hint, MAIN_HINT_PAD);

        // Holding the chord across polls neither flickers nor moves the selection.
        assert_eq!(
            state.poll_pad(PAD_DOWN | PAD_Y, true),
            PadMenuState { open: true, suspended: false }
        );
        assert_eq!(state.selected, 0);

        // Releasing Y while keeping D-pad down held does not trigger a spurious down step.
        assert_eq!(
            state.poll_pad(PAD_DOWN, false),
            PadMenuState { open: true, suspended: false }
        );
        assert_eq!(state.selected, 0);

        // Pressing Y again while D-pad down is held re-fires the chord and closes the menu.
        assert_eq!(
            state.poll_pad(PAD_DOWN | PAD_Y, true),
            PadMenuState { open: false, suspended: false }
        );
        assert!(!state.visible);
    }

    #[test]
    fn pad_dpad_a_and_b_navigate_submenu_and_b_closes_top_level() {
        let mut state = State::default();
        state.poll_pad(PAD_DOWN | PAD_Y, true);
        state.poll_pad(0, false);

        // D-pad up/down/left/right and A mirror the keyboard controls.
        state.poll_pad(PAD_RIGHT, false);
        state.poll_pad(0, false);
        assert_eq!(state.requests, [Request::ClockStep(1)]);
        state.requests.clear();

        // Move to Spawn (row 3) and step category with D-pad right/left, then open submenu with A.
        for _ in 0..4 {
            state.poll_pad(PAD_DOWN, false);
            state.poll_pad(0, false);
        }
        state.poll_pad(PAD_UP, false);
        state.poll_pad(0, false);
        assert_eq!(ROWS[state.selected], Row::Spawn);
        state.poll_pad(PAD_RIGHT, false);
        state.poll_pad(0, false);
        assert_eq!(state.category, 1);
        state.poll_pad(PAD_LEFT, false);
        state.poll_pad(0, false);
        assert_eq!(state.category, 0);

        state.poll_pad(PAD_A, false);
        state.poll_pad(0, false);
        assert!(state.submenu.is_some());
        assert_eq!(state.shown().hint, SUBMENU_HINT_PAD);

        // D-pad left inside the submenu also goes back to the top level without closing.
        state.poll_pad(PAD_LEFT, false);
        state.poll_pad(0, false);
        assert!(state.submenu.is_none());
        assert!(state.visible);

        // Re-open submenu and verify B goes back without closing the menu.
        state.poll_pad(PAD_A, false);
        state.poll_pad(0, false);
        assert!(state.submenu.is_some());
        assert_eq!(
            state.poll_pad(PAD_B, false),
            PadMenuState { open: true, suspended: false }
        );
        assert!(state.submenu.is_none());
        assert!(state.visible);

        // Holding B does not close the top level until B is released and pressed again.
        assert_eq!(
            state.poll_pad(PAD_B, false),
            PadMenuState { open: true, suspended: false }
        );
        state.poll_pad(0, false);
        assert_eq!(
            state.poll_pad(PAD_B, false),
            PadMenuState { open: false, suspended: false }
        );
        assert!(!state.visible);
    }

    #[test]
    fn pad_chord_is_ignored_while_suspended_and_keyboard_back_stays_unchanged() {
        let mut state = State { suspended: true, ..State::default() };
        assert_eq!(
            state.poll_pad(PAD_DOWN | PAD_Y, true),
            PadMenuState { open: false, suspended: true }
        );
        assert!(!state.visible);

        // Resuming while the chord is still held does not open the menu.
        state.suspended = false;
        assert_eq!(
            state.poll_pad(PAD_DOWN | PAD_Y, true),
            PadMenuState { open: false, suspended: false }
        );
        assert!(!state.visible);

        // Keyboard Backspace at top level still leaves the menu open.
        state.key(KEY_MENU);
        assert!(state.visible);
        state.key(KEY_BACK);
        assert!(state.visible);
    }

    #[test]
    fn stats_hud_and_noclip_rows_cycle_with_left_right_and_accept() {
        let saved_hud = crate::hud::level();
        let saved_noclip = noclip_on();
        crate::hud::set(crate::hud::Level::Off);
        set_noclip(false);

        let mut state = State { visible: true, ..State::default() };
        select(&mut state, Row::PerfHud);
        state.key(KEY_RIGHT);
        assert_eq!(crate::hud::level(), crate::hud::Level::Mini);
        state.key(KEY_ENTER);
        assert_eq!(crate::hud::level(), crate::hud::Level::Fps);
        state.key(KEY_LEFT);
        assert_eq!(crate::hud::level(), crate::hud::Level::Mini);
        state.key(KEY_LEFT);
        assert_eq!(crate::hud::level(), crate::hud::Level::Off);
        state.key(KEY_LEFT);
        assert_eq!(crate::hud::level(), crate::hud::Level::Ultra);

        select(&mut state, Row::Noclip);
        state.key(KEY_RIGHT);
        assert!(noclip_on());
        state.key(KEY_LEFT);
        assert!(!noclip_on());

        crate::hud::set(saved_hud);
        set_noclip(saved_noclip);
    }
}
