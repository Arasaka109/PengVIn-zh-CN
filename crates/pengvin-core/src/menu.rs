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
    ("Tropical storm", "am_tropical_storm"),
    ("Hurricane", "am_hurricane"),
    ("Sandstorm", "sandstorm"),
    ("Hail", "hail"),
];

pub const DEFAULT_WEATHER_INTERVAL_HOURS: u32 = 3;
pub const MAX_WEATHER_INTERVAL_HOURS: u32 = 24;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WeatherMode {
    #[default]
    Default,
    Random,
    Fixed(usize),
}

impl WeatherMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Default => "Default",
            Self::Random => "Random",
            Self::Fixed(index) => WEATHERS.get(index).map_or("Default", |weather| weather.0),
        }
    }

    pub fn step(self, delta: i32) -> Self {
        let index = match self {
            Self::Default => 0,
            Self::Random => 1,
            Self::Fixed(index) => index + 2,
        };
        match cycle(index, delta, WEATHERS.len() + 2) {
            0 => Self::Default,
            1 => Self::Random,
            index => Self::Fixed(index - 2),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct WeatherSettings {
    pub available: bool,
    pub mode: WeatherMode,
    pub interval_hours: u32,
}

impl Default for WeatherSettings {
    fn default() -> Self {
        Self {
            available: false,
            mode: WeatherMode::Default,
            interval_hours: DEFAULT_WEATHER_INTERVAL_HOURS,
        }
    }
}

pub const PLAYER_SPEEDS: [(&str, f32); 10] = [
    ("1x", 1.0),
    ("2x", 2.0),
    ("3x", 3.0),
    ("4x", 4.0),
    ("5x", 5.0),
    ("6x", 6.0),
    ("7x", 7.0),
    ("8x", 8.0),
    ("9x", 9.0),
    ("10x", 10.0),
];
pub const DEFAULT_PLAYER_SPEED_INDEX: usize = 0;

pub const JUMP_POWERS: [(&str, f32); 10] = [
    ("1x", 1.0),
    ("2x", 2.0),
    ("3x", 3.0),
    ("4x", 4.0),
    ("5x", 5.0),
    ("6x", 6.0),
    ("7x", 7.0),
    ("8x", 8.0),
    ("9x", 9.0),
    ("10x", 10.0),
];

pub const VEHICLE_SPEEDS: [(&str, f32); 10] = [
    ("1x", 1.0),
    ("2x", 2.0),
    ("3x", 3.0),
    ("4x", 4.0),
    ("5x", 5.0),
    ("6x", 6.0),
    ("7x", 7.0),
    ("8x", 8.0),
    ("9x", 9.0),
    ("10x", 10.0),
];

pub const NOCLIP_SPEEDS: [(&str, f32); 10] = [
    ("1x", 1.0),
    ("2x", 2.0),
    ("3x", 3.0),
    ("4x", 4.0),
    ("5x", 5.0),
    ("6x", 6.0),
    ("7x", 7.0),
    ("8x", 8.0),
    ("9x", 9.0),
    ("10x", 10.0),
];
const DEFAULT_NOCLIP_SPEED_INDEX: u8 = 0;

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

pub const CASH_AMOUNTS: [(i64, &str); 10] = [
    (1_000, "$1K"),
    (5_000, "$5K"),
    (10_000, "$10K"),
    (25_000, "$25K"),
    (100_000, "$100K"),
    (500_000, "$500K"),
    (1_000_000, "$1M"),
    (10_000_000, "$10M"),
    (100_000_000, "$100M"),
    (1_000_000_000, "$1B"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    GodToggle,
    InfiniteStaminaToggle,
    NoRagdollToggle,
    PlayerSpeedStep(i32),
    JumpPowerStep(i32),
    VehicleGodToggle,
    VehicleSpeedStep(i32),
    VehicleBoost,
    VehicleGravityToggle,
    ClearWanted,
    NeverWantedToggle,
    ClockStep(i32),
    WeatherStep(i32),
    WeatherIntervalStep(i32),
    Teleport(Destination),
    Spawn(&'static Vehicle),
    AddCash(i64),
    RemoveCash(i64),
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
const SUBMENU_HINT: &str = "UP/DOWN MOVE   LEFT/RIGHT CHANGE   ENTER RUN   BS BACK   F11 CLOSE";
const SUBMENU_HINT_PAD: &str = "DPAD MOVE/CHANGE   A RUN   B BACK   DOWN+Y CLOSE";
const SPAWN_HINT: &str = "UP/DOWN MOVE   ENTER SPAWN   LEFT/BS BACK   F11 CLOSE";
const SPAWN_HINT_PAD: &str = "DPAD MOVE   A SPAWN   B BACK   DOWN+Y CLOSE";
const SUBMENU_WINDOW: usize = 11;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum MainRow {
    #[default]
    PlayerMenu,
    VehicleMenu,
    Teleport,
    Noclip,
    Time,
    Weather,
    Hold(Switch),
    PerfHud,
    Save,
    Benchmark,
}

const MAIN_ROWS: [MainRow; 11] = [
    MainRow::PlayerMenu,
    MainRow::VehicleMenu,
    MainRow::Teleport,
    MainRow::Noclip,
    MainRow::Time,
    MainRow::Weather,
    MainRow::Hold(Switch::Freeze),
    MainRow::Hold(Switch::Empty),
    MainRow::PerfHud,
    MainRow::Save,
    MainRow::Benchmark,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PlayerRow {
    Back,
    God,
    Heal,
    InfiniteStamina,
    NoRagdoll,
    MoveSpeed,
    JumpPower,
    Noclip,
    NoclipSpeed,
    ClearWanted,
    NeverWanted,
    AddCash,
    RemoveCash,
    HidePlayer,
}

const PLAYER_ROWS: [PlayerRow; 14] = [
    PlayerRow::Back,
    PlayerRow::God,
    PlayerRow::Heal,
    PlayerRow::InfiniteStamina,
    PlayerRow::NoRagdoll,
    PlayerRow::MoveSpeed,
    PlayerRow::JumpPower,
    PlayerRow::Noclip,
    PlayerRow::NoclipSpeed,
    PlayerRow::ClearWanted,
    PlayerRow::NeverWanted,
    PlayerRow::AddCash,
    PlayerRow::RemoveCash,
    PlayerRow::HidePlayer,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VehicleRow {
    Back,
    Spawn,
    VehicleGod,
    RepairVehicle,
    VehicleSpeed,
    SpeedBoost,
    VehicleGravity,
    DriveInMenu,
}

const VEHICLE_ROWS: [VehicleRow; 8] = [
    VehicleRow::Back,
    VehicleRow::Spawn,
    VehicleRow::VehicleGod,
    VehicleRow::RepairVehicle,
    VehicleRow::VehicleSpeed,
    VehicleRow::SpeedBoost,
    VehicleRow::VehicleGravity,
    VehicleRow::DriveInMenu,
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
    Submenu,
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
        parent: &'static str,
        category: &'static str,
        position: String,
        action_label: &'static str,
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
enum ActiveSubmenu {
    Player { selected: usize },
    Vehicle { selected: usize },
    Weather { selected: usize },
    Spawn {
        category: VehicleCategory,
        /// 0 is "< Back"; 1..=len are vehicles in `category`.
        selected: usize,
        return_selected: usize,
    },
}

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
    cash_amount: usize,
    submenu: Option<ActiveSubmenu>,
    god: bool,
    infinite_stamina: bool,
    no_ragdoll: bool,
    player_speed: usize,
    jump_power: usize,
    vehicle_god: bool,
    vehicle_speed: usize,
    vehicle_gravity: bool,
    never_wanted: bool,
    drive_in_menu: bool,
    in_vehicle: bool,
    clock: Option<(u32, u32)>,
    weather: Option<usize>,
    weather_settings: WeatherSettings,
    benchmark: Benchmark,
    hold: Hold,
    status: String,
    requests: Vec<Request>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            visible: false,
            suspended: false,
            held: [false; INPUT_KEYS.len()],
            pad_held: 0,
            chord_held: false,
            pad_hint: false,
            selected: 0,
            destination: 0,
            category: 0,
            cash_amount: 0,
            submenu: None,
            god: false,
            infinite_stamina: false,
            no_ragdoll: false,
            player_speed: DEFAULT_PLAYER_SPEED_INDEX,
            jump_power: 0,
            vehicle_god: false,
            vehicle_speed: 0,
            vehicle_gravity: true,
            drive_in_menu: false,
            in_vehicle: false,
            never_wanted: false,
            clock: None,
            weather: None,
            weather_settings: WeatherSettings::default(),
            benchmark: Benchmark::default(),
            hold: Hold::default(),
            status: String::new(),
            requests: Vec::new(),
        }
    }
}

pub fn cycle(index: usize, delta: i32, len: usize) -> usize {
    (index as i32 + delta).rem_euclid(len as i32) as usize
}

fn choice(
    section: Option<&'static str>,
    label: &str,
    key_badge: Option<&'static str>,
    value: String,
    enter_label: Option<&'static str>,
) -> Item {
    Item {
        section,
        label: String::from(label),
        key_badge,
        kind: ItemKind::Choice { value, enter_label },
    }
}

fn action(section: Option<&'static str>, label: &str, disabled_reason: Option<String>) -> Item {
    Item {
        section,
        label: String::from(label),
        key_badge: None,
        kind: ItemKind::Action { disabled_reason },
    }
}

fn toggle(
    section: Option<&'static str>,
    label: &str,
    key_badge: Option<&'static str>,
    on: bool,
) -> Item {
    Item {
        section,
        label: String::from(label),
        key_badge,
        kind: ItemKind::Toggle(on),
    }
}

fn submenu_item(section: Option<&'static str>, label: &str) -> Item {
    Item {
        section,
        label: String::from(label),
        key_badge: None,
        kind: ItemKind::Submenu,
    }
}

fn back_item() -> Item {
    Item {
        section: None,
        label: "Back".into(),
        key_badge: None,
        kind: ItemKind::Back,
    }
}

impl State {
    fn shown(&self) -> Shown {
        let noclip = noclip_on();
        match self.submenu {
            Some(ActiveSubmenu::Spawn { category, selected, .. }) => {
                let list: Vec<&'static Vehicle> = vehicles_in(category).collect();
                let total = list.len() + 1;
                let selected = selected.min(total - 1);
                let window = total.min(SUBMENU_WINDOW);
                let start = if selected + 1 > window {
                    (selected + 1 - window).min(total - window)
                } else {
                    0
                };
                let mut items = Vec::with_capacity(window);
                for idx in start..(start + window) {
                    if idx == 0 {
                        items.push(back_item());
                    } else {
                        items.push(action(None, list[idx - 1].name, None));
                    }
                }
                let pos = if selected == 0 {
                    format!("{} vehicles", list.len())
                } else {
                    format!("{selected} / {}", list.len())
                };
                return Shown {
                    screen: Screen::Submenu {
                        parent: "PENGVIN  ·  SPAWN VEHICLE",
                        category: category.label(),
                        position: pos,
                        action_label: "Spawn",
                        scroll: (total > window).then_some((start, window, total)),
                    },
                    title: category.label().into(),
                    hint: if self.pad_hint { SPAWN_HINT_PAD } else { SPAWN_HINT }.into(),
                    pad_hint: self.pad_hint,
                    selected: selected - start,
                    status: self.status.clone(),
                    items,
                };
            }
            Some(ActiveSubmenu::Weather { selected }) => {
                let settings = self.weather_settings;
                let mut items = vec![back_item()];
                items.push(if settings.available {
                    choice(None, "Weather", None, settings.mode.label().into(), None)
                } else {
                    action(None, "Weather", Some("Weather controls unavailable".into()))
                });
                if settings.mode == WeatherMode::Random {
                    items.push(choice(None, "Change every", None,
                        format!("{} in-game h", settings.interval_hours), None));
                }
                return Shown {
                    screen: Screen::Submenu {
                        parent: "PENGVIN  ·  MOD MENU",
                        category: "Weather",
                        position: self.weather.map_or("Live", |index| WEATHERS[index].0).into(),
                        action_label: "Change",
                        scroll: None,
                    },
                    title: "Weather".into(),
                    hint: if self.pad_hint { SUBMENU_HINT_PAD } else { SUBMENU_HINT }.into(),
                    pad_hint: self.pad_hint,
                    selected: selected.min(items.len() - 1),
                    status: self.status.clone(),
                    items,
                };
            }
            Some(ActiveSubmenu::Player { selected }) => {
                let speed = PLAYER_SPEEDS[self.player_speed.min(PLAYER_SPEEDS.len() - 1)].0;
                let jump = JUMP_POWERS[self.jump_power.min(JUMP_POWERS.len() - 1)].0;
                let nc_speed = NOCLIP_SPEEDS[noclip_speed_index()].0;
                let items = vec![
                    back_item(),
                    toggle(Some("SURVIVAL"), "God mode", None, self.god),
                    action(None, "Heal to full", None),
                    toggle(None, "Infinite stamina", None, self.infinite_stamina),
                    toggle(None, "No ragdoll", None, self.no_ragdoll),
                    choice(Some("MOVEMENT"), "Move speed", None, speed.into(), None),
                    choice(None, "Jump power", None, jump.into(), None),
                    toggle(None, "Noclip", Some("F10"), noclip),
                    choice(None, "Noclip speed", None, nc_speed.into(), None),
                    action(Some("CHARACTER"), "Clear wanted", None),
                    toggle(None, "Never wanted", None, self.never_wanted),
                    choice(
                        None,
                        "Add cash",
                        None,
                        CASH_AMOUNTS[self.cash_amount].1.into(),
                        Some("Add"),
                    ),
                    choice(
                        None,
                        "Remove cash",
                        None,
                        CASH_AMOUNTS[self.cash_amount].1.into(),
                        Some("Remove"),
                    ),
                    toggle(None, "Hide player", None, self.hold.hidden),
                ];
                return Shown {
                    screen: Screen::Submenu {
                        parent: "PENGVIN  ·  MOD MENU",
                        category: "Player",
                        position: if noclip { "NOCLIP".into() } else { "Player".into() },
                        action_label: match items.get(selected).map(|item| &item.kind) {
                            Some(ItemKind::Choice { enter_label: Some(label), .. }) => label,
                            _ => "Run",
                        },
                        scroll: None,
                    },
                    title: "Player".into(),
                    hint: if self.pad_hint { SUBMENU_HINT_PAD } else { SUBMENU_HINT }.into(),
                    pad_hint: self.pad_hint,
                    selected: selected.min(items.len() - 1),
                    status: self.status.clone(),
                    items,
                };
            }
            Some(ActiveSubmenu::Vehicle { selected }) => {
                let speed = VEHICLE_SPEEDS[self.vehicle_speed.min(VEHICLE_SPEEDS.len() - 1)].0;
                let items = vec![
                    back_item(),
                    choice(
                        Some("VEHICLE"),
                        "Spawn vehicle",
                        None,
                        VEHICLE_CATEGORIES[self.category].label().into(),
                        Some("Open"),
                    ),
                    toggle(None, "Vehicle god mode", None, self.vehicle_god),
                    action(None, "Repair vehicle", None),
                    choice(Some("TUNING"), "Vehicle speed", None, speed.into(), None),
                    action(None, "Speed boost", None),
                    toggle(None, "Vehicle gravity", None, self.vehicle_gravity),
                    toggle(None, "Drive with menu open", None, self.drive_in_menu),
                ];
                return Shown {
                    screen: Screen::Submenu {
                        parent: "PENGVIN  ·  MOD MENU",
                        category: "Vehicle",
                        position: if noclip { "NOCLIP".into() } else { "Vehicle".into() },
                        action_label: "Run",
                        scroll: None,
                    },
                    title: "Vehicle".into(),
                    hint: if self.pad_hint { SUBMENU_HINT_PAD } else { SUBMENU_HINT }.into(),
                    pad_hint: self.pad_hint,
                    selected: selected.min(items.len() - 1),
                    status: self.status.clone(),
                    items,
                };
            }
            None => {}
        }
        let clock = self
            .clock
            .map_or_else(|| "--:--".into(), |(h, m)| format!("{h:02}:{m:02}"));
        Shown {
            screen: Screen::Main { noclip },
            title: MAIN_TITLE.into(),
            hint: if self.pad_hint { MAIN_HINT_PAD } else { MAIN_HINT }.into(),
            pad_hint: self.pad_hint,
            selected: self.selected,
            status: self.status.clone(),
            items: vec![
                submenu_item(Some("QUICK"), "Player"),
                submenu_item(None, "Vehicle"),
                choice(
                    None,
                    "Teleport to",
                    None,
                    DESTINATIONS[self.destination].1.into(),
                    Some("Go"),
                ),
                toggle(None, "Noclip", Some("F10"), noclip),
                choice(Some("WORLD"), "Time", None, clock, None),
                submenu_item(None, "Weather"),
                toggle(None, "Freeze world", None, self.hold.freeze),
                toggle(None, "Empty streets", None, self.hold.empty),
                choice(
                    Some("SESSION"),
                    "Stats HUD",
                    Some("F3"),
                    crate::hud::level().label().into(),
                    None,
                ),
                action(None, "Save game", None),
                action(
                    None,
                    "Run benchmark",
                    self.benchmark.disabled_reason().map(str::to_owned),
                ),
            ],
        }
    }

    fn view(&self) -> Option<Shown> {
        (self.visible && !self.suspended).then(|| self.shown())
    }

    fn push_request(&mut self, request: Request) {
        // Input can arrive while the title has no running script tick.
        if self.requests.len() < 64 {
            self.requests.push(request);
        }
    }

    fn step_back(&mut self) -> bool {
        match self.submenu {
            Some(ActiveSubmenu::Spawn { return_selected, .. }) => {
                self.submenu = Some(ActiveSubmenu::Vehicle {
                    selected: return_selected,
                });
                true
            }
            Some(ActiveSubmenu::Player { .. } | ActiveSubmenu::Vehicle { .. } | ActiveSubmenu::Weather { .. }) => {
                self.submenu = None;
                true
            }
            None => false,
        }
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
        let delta = if matches!(key, KEY_UP | KEY_LEFT) { -1 } else { 1 };
        match self.submenu {
            Some(ActiveSubmenu::Spawn {
                category,
                mut selected,
                return_selected,
            }) => {
                let count = vehicles_in(category).count();
                let total = count + 1;
                match key {
                    KEY_UP | KEY_DOWN => {
                        selected = cycle(selected, delta, total);
                        self.submenu = Some(ActiveSubmenu::Spawn {
                            category,
                            selected,
                            return_selected,
                        });
                    }
                    KEY_LEFT | KEY_BACK => {
                        self.step_back();
                    }
                    KEY_ENTER => {
                        if selected == 0 {
                            self.step_back();
                        } else if let Some(vehicle) = vehicles_in(category).nth(selected - 1) {
                            self.push_request(Request::Spawn(vehicle));
                        }
                    }
                    _ => {}
                }
                return;
            }
            Some(ActiveSubmenu::Weather { mut selected }) => {
                let count = if self.weather_settings.mode == WeatherMode::Random { 3 } else { 2 };
                selected = selected.min(count - 1);
                if key == KEY_BACK || (selected == 0 && matches!(key, KEY_ENTER | KEY_LEFT)) {
                    self.step_back();
                    return;
                }
                if matches!(key, KEY_UP | KEY_DOWN) {
                    self.submenu = Some(ActiveSubmenu::Weather { selected: cycle(selected, delta, count) });
                    return;
                }
                if !self.weather_settings.available {
                    return;
                }
                let request = match (key, selected) {
                    (KEY_ENTER | KEY_LEFT | KEY_RIGHT, 1) => Request::WeatherStep(delta),
                    (KEY_ENTER | KEY_LEFT | KEY_RIGHT, 2) => Request::WeatherIntervalStep(delta),
                    _ => return,
                };
                self.push_request(request);
                return;
            }
            Some(ActiveSubmenu::Player { mut selected }) => {
                if key == KEY_BACK {
                    self.step_back();
                    return;
                }
                if matches!(key, KEY_UP | KEY_DOWN) {
                    selected = cycle(selected, delta, PLAYER_ROWS.len());
                    self.submenu = Some(ActiveSubmenu::Player { selected });
                    return;
                }
                let row = PLAYER_ROWS[selected.min(PLAYER_ROWS.len() - 1)];
                let request = match (key, row) {
                    (KEY_ENTER | KEY_LEFT, PlayerRow::Back) => {
                        self.step_back();
                        return;
                    }
                    (KEY_ENTER | KEY_LEFT | KEY_RIGHT, PlayerRow::God) => Request::GodToggle,
                    (KEY_ENTER, PlayerRow::Heal) => Request::Heal,
                    (KEY_ENTER | KEY_LEFT | KEY_RIGHT, PlayerRow::InfiniteStamina) => {
                        Request::InfiniteStaminaToggle
                    }
                    (KEY_ENTER | KEY_LEFT | KEY_RIGHT, PlayerRow::NoRagdoll) => {
                        Request::NoRagdollToggle
                    }
                    (KEY_LEFT | KEY_RIGHT, PlayerRow::MoveSpeed) => Request::PlayerSpeedStep(delta),
                    (KEY_ENTER, PlayerRow::MoveSpeed) => Request::PlayerSpeedStep(1),
                    (KEY_LEFT | KEY_RIGHT, PlayerRow::JumpPower) => Request::JumpPowerStep(delta),
                    (KEY_ENTER, PlayerRow::JumpPower) => Request::JumpPowerStep(1),
                    (KEY_ENTER | KEY_LEFT | KEY_RIGHT, PlayerRow::Noclip) => {
                        toggle_noclip();
                        return;
                    }
                    (KEY_LEFT | KEY_RIGHT, PlayerRow::NoclipSpeed) => {
                        step_noclip_speed(delta);
                        return;
                    }
                    (KEY_ENTER, PlayerRow::NoclipSpeed) => {
                        step_noclip_speed(1);
                        return;
                    }
                    (KEY_ENTER, PlayerRow::ClearWanted) => Request::ClearWanted,
                    (KEY_ENTER | KEY_LEFT | KEY_RIGHT, PlayerRow::NeverWanted) => {
                        Request::NeverWantedToggle
                    }
                    (KEY_LEFT | KEY_RIGHT, PlayerRow::AddCash | PlayerRow::RemoveCash) => {
                        self.cash_amount = cycle(self.cash_amount, delta, CASH_AMOUNTS.len());
                        return;
                    }
                    (KEY_ENTER, PlayerRow::AddCash) => {
                        Request::AddCash(CASH_AMOUNTS[self.cash_amount].0)
                    }
                    (KEY_ENTER, PlayerRow::RemoveCash) => {
                        Request::RemoveCash(CASH_AMOUNTS[self.cash_amount].0)
                    }
                    (KEY_ENTER | KEY_LEFT | KEY_RIGHT, PlayerRow::HidePlayer) => {
                        Request::Hold(Switch::HidePlayer)
                    }
                    _ => return,
                };
                self.push_request(request);
                return;
            }
            Some(ActiveSubmenu::Vehicle { mut selected }) => {
                if key == KEY_BACK {
                    self.step_back();
                    return;
                }
                if matches!(key, KEY_UP | KEY_DOWN) {
                    selected = cycle(selected, delta, VEHICLE_ROWS.len());
                    self.submenu = Some(ActiveSubmenu::Vehicle { selected });
                    return;
                }
                let row = VEHICLE_ROWS[selected.min(VEHICLE_ROWS.len() - 1)];
                let request = match (key, row) {
                    (KEY_ENTER | KEY_LEFT, VehicleRow::Back) => {
                        self.step_back();
                        return;
                    }
                    (KEY_LEFT | KEY_RIGHT, VehicleRow::Spawn) => {
                        self.category = cycle(self.category, delta, VEHICLE_CATEGORIES.len());
                        return;
                    }
                    (KEY_ENTER, VehicleRow::Spawn) => {
                        let category = VEHICLE_CATEGORIES[self.category];
                        let spawn_sel = usize::from(vehicles_in(category).next().is_some());
                        self.submenu = Some(ActiveSubmenu::Spawn {
                            category,
                            selected: spawn_sel,
                            return_selected: selected,
                        });
                        return;
                    }
                    (KEY_ENTER | KEY_LEFT | KEY_RIGHT, VehicleRow::VehicleGod) => {
                        Request::VehicleGodToggle
                    }
                    (KEY_ENTER, VehicleRow::RepairVehicle) => Request::RepairVehicle,
                    (KEY_LEFT | KEY_RIGHT, VehicleRow::VehicleSpeed) => {
                        Request::VehicleSpeedStep(delta)
                    }
                    (KEY_ENTER, VehicleRow::VehicleSpeed) => Request::VehicleSpeedStep(1),
                    (KEY_ENTER | KEY_LEFT | KEY_RIGHT, VehicleRow::DriveInMenu) => {
                        self.drive_in_menu = !self.drive_in_menu;
                        return;
                    }
                    (KEY_ENTER, VehicleRow::SpeedBoost) => Request::VehicleBoost,
                    (KEY_ENTER | KEY_LEFT | KEY_RIGHT, VehicleRow::VehicleGravity) => {
                        Request::VehicleGravityToggle
                    }
                    _ => return,
                };
                self.push_request(request);
                return;
            }
            None => {}
        }

        let row = MAIN_ROWS[self.selected];
        let request = match (key, row) {
            (KEY_UP | KEY_DOWN, _) => {
                self.selected = cycle(self.selected, delta, MAIN_ROWS.len());
                return;
            }
            (KEY_ENTER | KEY_RIGHT, MainRow::PlayerMenu) => {
                self.submenu = Some(ActiveSubmenu::Player { selected: 1 });
                return;
            }
            (KEY_ENTER | KEY_RIGHT, MainRow::VehicleMenu) => {
                self.submenu = Some(ActiveSubmenu::Vehicle { selected: 1 });
                return;
            }
            (KEY_LEFT | KEY_RIGHT, MainRow::Teleport) => {
                self.destination = cycle(self.destination, delta, DESTINATIONS.len());
                return;
            }
            (KEY_ENTER, MainRow::Teleport) => Request::Teleport(DESTINATIONS[self.destination].0),
            (KEY_LEFT | KEY_RIGHT | KEY_ENTER, MainRow::Noclip) => {
                toggle_noclip();
                return;
            }
            (KEY_LEFT | KEY_RIGHT, MainRow::Time) => Request::ClockStep(delta),
            (KEY_ENTER | KEY_RIGHT, MainRow::Weather) => {
                self.submenu = Some(ActiveSubmenu::Weather { selected: 1 });
                return;
            }
            (KEY_LEFT | KEY_RIGHT | KEY_ENTER, MainRow::Hold(switch)) => Request::Hold(switch),
            (KEY_LEFT | KEY_RIGHT, MainRow::PerfHud) => {
                crate::hud::step(delta);
                return;
            }
            (KEY_ENTER, MainRow::PerfHud) => {
                crate::hud::step(1);
                return;
            }
            (KEY_ENTER, MainRow::Save) => Request::Save,
            (KEY_ENTER, MainRow::Benchmark) if !self.benchmark.enabled() => return,
            (KEY_ENTER, MainRow::Benchmark) => Request::RunBenchmark,
            _ => return,
        };
        self.push_request(request);
    }

    fn pad_state(&self) -> PadMenuState {
        PadMenuState {
            open: self.visible,
            suspended: false,
            passthrough: self.drive_in_menu && self.in_vehicle,
        }
    }

    fn poll_pad(&mut self, buttons: u32, chord: bool) -> PadMenuState {
        let prev_buttons = std::mem::replace(&mut self.pad_held, buttons);
        let prev_chord = std::mem::replace(&mut self.chord_held, chord);
        if self.suspended {
            return PadMenuState { suspended: true, ..Default::default() };
        }
        if chord && !prev_chord {
            self.visible = !self.visible;
            if self.visible {
                self.pad_hint = true;
            }
            return self.pad_state();
        }
        if !self.visible {
            return self.pad_state();
        }
        let pressed = buttons & !prev_buttons;
        if pressed & (PAD_UP | PAD_DOWN | PAD_LEFT | PAD_RIGHT | PAD_A | PAD_B) != 0 {
            self.pad_hint = true;
        }
        if pressed & PAD_B != 0 {
            if !self.step_back() {
                self.visible = false;
            }
            return self.pad_state();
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
        self.pad_state()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PadMenuState {
    pub open: bool,
    pub suspended: bool,
    /// While open, only the menu's own buttons are taken from the title.
    pub passthrough: bool,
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

impl State {
    fn poll_keys(&mut self, down: &[u8]) -> u8 {
        for (index, key) in INPUT_KEYS.into_iter().enumerate() {
            let pressed = down.contains(&key);
            if pressed && !self.held[index] {
                if key == KEY_MENU || (self.visible && !self.suspended && key != KEY_NOCLIP) {
                    self.pad_hint = false;
                }
                self.key(key);
            }
            self.held[index] = pressed;
        }
        if noclip_on() && !self.suspended { noclip_bits(down) } else { 0 }
    }
}

pub fn poll_keys(down: &[u8]) {
    with(|state| NOCLIP_HELD.store(state.poll_keys(down), Ordering::Relaxed));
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

/// Noclip: F10 or the menu's row. Managed on the title's script tick in `mod_menu.rs` for both on
/// foot and in any vehicle, with keyboard and controller movement.
static NOCLIP: AtomicBool = AtomicBool::new(false);
/// The movement keys held, a bit each in [`NoclipHeld`]'s order.
static NOCLIP_HELD: AtomicU8 = AtomicU8::new(0);
/// Analog gamepad axes for noclip (`forward`, `right`, `up`, `fast`), f32 bits + bool.
static NOCLIP_PAD_AXES: [AtomicU32; 3] = [AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0)];
static NOCLIP_PAD_FAST: AtomicBool = AtomicBool::new(false);
/// Index into [`NOCLIP_SPEEDS`].
static NOCLIP_SPEED_IDX: AtomicU8 = AtomicU8::new(DEFAULT_NOCLIP_SPEED_INDEX);
/// The script tick has prepared the on-foot physics before the fly thread may move it.
static NOCLIP_ON_FOOT: AtomicBool = AtomicBool::new(false);
/// The camera's facing (its second row), as the fly thread last read it: f32 bits.
static NOCLIP_FACING: [AtomicU32; 3] = [AtomicU32::new(0), AtomicU32::new(0x3f80_0000), AtomicU32::new(0)];

/// Noclip's base metres a second, Shift/RB boost multiplier, and vehicle scale.
pub const NOCLIP_SPEED: f32 = 20.0;
pub const NOCLIP_FAST: f32 = 4.0;
pub const NOCLIP_VEHICLE: f32 = 1.5;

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

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NoclipInput {
    pub forward: f32,
    pub right: f32,
    pub up: f32,
    pub fast: bool,
}

impl From<NoclipHeld> for NoclipInput {
    fn from(h: NoclipHeld) -> Self {
        let axis = |a: bool, b: bool| f32::from(u8::from(a)) - f32::from(u8::from(b));
        Self {
            forward: axis(h.forward, h.back),
            right: axis(h.right, h.left),
            up: axis(h.up, h.down),
            fast: h.fast,
        }
    }
}

pub fn noclip_speed_index() -> usize {
    (NOCLIP_SPEED_IDX.load(Ordering::Relaxed) as usize).min(NOCLIP_SPEEDS.len() - 1)
}

pub fn noclip_speed_multiplier() -> f32 {
    NOCLIP_SPEEDS[noclip_speed_index()].1
}

fn step_noclip_speed(delta: i32) {
    let cur = noclip_speed_index();
    let next = cycle(cur, delta, NOCLIP_SPEEDS.len()) as u8;
    NOCLIP_SPEED_IDX.store(next, Ordering::Relaxed);
}

/// Noclip's 3D motion over `dt` seconds (with `dt = 1`, its velocity): forward along the full 3D
/// camera `facing` (so looking up/down flies up/down), strafe horizontally right, and vertical
/// up/down; combined direction clamped to length 1 so diagonals are no faster.
pub fn noclip_motion(input: impl Into<NoclipInput>, facing: [f32; 3], dt: f32) -> [f32; 3] {
    let input = input.into();
    let len3 = (facing[0] * facing[0] + facing[1] * facing[1] + facing[2] * facing[2]).sqrt();
    let fwd = if len3 > 1e-3 {
        facing.map(|c| c / len3)
    } else {
        [0.0, 1.0, 0.0]
    };
    let level = facing[0].hypot(facing[1]);
    let (rx, ry) = if level > 1e-3 {
        (facing[1] / level, -facing[0] / level)
    } else {
        (1.0, 0.0)
    };
    let mut v = [
        input.forward * fwd[0] + input.right * rx,
        input.forward * fwd[1] + input.right * ry,
        input.forward * fwd[2] + input.up,
    ];
    let length = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if length > 1.0 {
        v = v.map(|c| c / length);
    }
    let speed = NOCLIP_SPEED
        * noclip_speed_multiplier()
        * if input.fast { NOCLIP_FAST } else { 1.0 }
        * dt;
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

fn clear_noclip_inputs() {
    NOCLIP_ON_FOOT.store(false, Ordering::Release);
    NOCLIP_HELD.store(0, Ordering::Relaxed);
    for cell in &NOCLIP_PAD_AXES {
        cell.store(0, Ordering::Relaxed);
    }
    NOCLIP_PAD_FAST.store(false, Ordering::Relaxed);
}

fn toggle_noclip() {
    let on = !NOCLIP.fetch_xor(true, Ordering::AcqRel);
    if !on {
        clear_noclip_inputs();
    }
}

pub fn noclip_on() -> bool {
    NOCLIP.load(Ordering::Acquire)
}

pub fn set_noclip(on: bool) {
    NOCLIP.store(on, Ordering::Release);
    if !on {
        clear_noclip_inputs();
    }
}

pub fn set_noclip_pad(forward: f32, right: f32, up: f32, fast: bool) {
    for (cell, v) in NOCLIP_PAD_AXES.iter().zip([forward, right, up]) {
        cell.store(v.clamp(-1.0, 1.0).to_bits(), Ordering::Relaxed);
    }
    NOCLIP_PAD_FAST.store(fast, Ordering::Relaxed);
}

pub fn noclip_input() -> NoclipInput {
    let kb: NoclipInput = held_from(NOCLIP_HELD.load(Ordering::Relaxed)).into();
    let pad = NOCLIP_PAD_AXES
        .each_ref()
        .map(|c| f32::from_bits(c.load(Ordering::Relaxed)));
    let pad_fast = NOCLIP_PAD_FAST.load(Ordering::Relaxed);
    NoclipInput {
        forward: (kb.forward + pad[0]).clamp(-1.0, 1.0),
        right: (kb.right + pad[1]).clamp(-1.0, 1.0),
        up: (kb.up + pad[2]).clamp(-1.0, 1.0),
        fast: kb.fast || pad_fast,
    }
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

pub fn noclip_on_foot() -> bool {
    noclip_on() && NOCLIP_ON_FOOT.load(Ordering::Acquire)
}

pub fn set_noclip_on_foot(ready: bool) {
    NOCLIP_ON_FOOT.store(ready, Ordering::Release);
}

pub fn set_noclip_facing(facing: [f32; 3]) {
    for (cell, v) in NOCLIP_FACING.iter().zip(facing) {
        cell.store(v.to_bits(), Ordering::Relaxed);
    }
}

pub fn noclip_facing() -> [f32; 3] {
    NOCLIP_FACING.each_ref().map(|cell| f32::from_bits(cell.load(Ordering::Relaxed)))
}

#[derive(Clone, Debug)]
pub struct Published<'a> {
    pub god: bool,
    pub infinite_stamina: bool,
    pub no_ragdoll: bool,
    pub player_speed: usize,
    pub jump_power: usize,
    pub vehicle_god: bool,
    pub vehicle_speed: usize,
    pub vehicle_gravity: bool,
    pub in_vehicle: bool,
    pub never_wanted: bool,
    pub clock: Option<(u32, u32)>,
    pub weather: Option<usize>,
    pub weather_settings: WeatherSettings,
    pub status: &'a str,
    pub benchmark: Benchmark,
    pub hold: Hold,
}

pub fn publish(p: Published<'_>) {
    with(|state| {
        state.hold = p.hold;
        state.god = p.god;
        state.infinite_stamina = p.infinite_stamina;
        state.no_ragdoll = p.no_ragdoll;
        state.player_speed = p.player_speed.min(PLAYER_SPEEDS.len() - 1);
        state.jump_power = p.jump_power.min(JUMP_POWERS.len() - 1);
        state.vehicle_god = p.vehicle_god;
        state.vehicle_speed = p.vehicle_speed.min(VEHICLE_SPEEDS.len() - 1);
        state.vehicle_gravity = p.vehicle_gravity;
        state.in_vehicle = p.in_vehicle;
        state.never_wanted = p.never_wanted;
        state.clock = p.clock;
        state.weather = p.weather;
        state.weather_settings = p.weather_settings;
        state.benchmark = p.benchmark;
        if state.status != p.status {
            p.status.clone_into(&mut state.status);
        }
    });
}

pub fn drive_in_menu() -> bool {
    with(|state| state.drive_in_menu).unwrap_or(false)
}

pub fn set_drive_in_menu(on: bool) {
    with(|state| state.drive_in_menu = on);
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

    #[test]
    fn weather_submenu_gates_controls_and_exposes_the_interval_only_for_random() {
        let mut state = State { visible: true, ..State::default() };
        select(&mut state, MainRow::Weather);
        state.key(KEY_ENTER);
        state.key(KEY_RIGHT);
        assert!(state.requests.is_empty());

        state.weather_settings.available = true;
        state.key(KEY_RIGHT);
        assert_eq!(state.requests.pop(), Some(Request::WeatherStep(1)));
        assert_eq!(state.shown().items.len(), 2);

        state.weather_settings.mode = WeatherMode::Random;
        assert_eq!(state.shown().items.len(), 3);
        state.key(KEY_DOWN);
        state.key(KEY_LEFT);
        assert_eq!(state.requests.pop(), Some(Request::WeatherIntervalStep(-1)));

        // A mode changed by the title while the interval is selected cannot leave a stale row.
        state.weather_settings.mode = WeatherMode::Default;
        state.key(KEY_RIGHT);
        assert_eq!(state.requests.pop(), Some(Request::WeatherStep(1)));
        state.poll_pad(PAD_B, false);
        assert!(state.submenu.is_none());
        assert_eq!(MAIN_ROWS[state.selected], MainRow::Weather);
    }

    fn select(state: &mut State, row: MainRow) {
        state.selected = MAIN_ROWS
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
        select(&mut state, MainRow::Benchmark);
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
        ON.store(true, Ordering::Release);
        set_noclip(false);
        let mut state = State::default();
        assert!(captures(KEY_NOCLIP), "F10 is ours even with noclip off");
        assert!(!captures(0x57), "W reaches the title while noclip is off");
        let held = held_from(state.poll_keys(&[KEY_NOCLIP, 0x57]));
        assert!(noclip_on());
        assert!(held.forward, "closed menu accepts movement");
        assert!(NOCLIP_MOVE_KEYS.iter().all(|&key| captures(key)));
        let held = held_from(state.poll_keys(&[KEY_MENU, 0x57, 0x20]));
        assert!(state.visible);
        assert!(held.forward && held.up, "opening the menu keeps movement");
        state.suspended = true;
        assert_eq!(state.poll_keys(&[0x57]), 0, "suspension clears movement");
        state.suspended = false;
        state.poll_keys(&[KEY_NOCLIP]);
        assert!(!noclip_on());
        assert!(!captures(0x57));
    }

    #[test]
    fn noclip_moves_in_3d_along_camera_and_no_faster_on_a_diagonal() {
        const NORTH: [f32; 3] = [0.0, 1.0, 0.0];
        NOCLIP_SPEED_IDX.store(DEFAULT_NOCLIP_SPEED_INDEX, Ordering::Relaxed);
        let none = NoclipHeld::default();
        let s = NOCLIP_SPEED;
        let d = s / 2f32.sqrt();
        let pitch_dir = [0.0f32, 0.6, -0.8];
        let cases = [
            ("forward, facing north", NoclipHeld { forward: true, ..none }, NORTH, [0.0, s, 0.0]),
            ("back", NoclipHeld { back: true, ..none }, NORTH, [0.0, -s, 0.0]),
            ("right of north is east", NoclipHeld { right: true, ..none }, NORTH, [s, 0.0, 0.0]),
            ("up", NoclipHeld { up: true, ..none }, NORTH, [0.0, 0.0, s]),
            ("forward and right", NoclipHeld { forward: true, right: true, ..none }, NORTH, [d, d, 0.0]),
            (
                "camera pitched down flies down along facing",
                NoclipHeld { forward: true, ..none },
                pitch_dir,
                [0.0, s * 0.6, s * -0.8],
            ),
            ("Shift", NoclipHeld { forward: true, fast: true, ..none }, NORTH, [0.0, s * NOCLIP_FAST, 0.0]),
            ("nothing held", none, NORTH, [0.0, 0.0, 0.0]),
        ];
        for (what, held, facing, want) in cases {
            let got = noclip_motion(held, facing, 1.0);
            assert!(
                got.iter().zip(&want).all(|(a, b)| (a - b).abs() < 1e-4),
                "{what}: {got:?}, want {want:?}"
            );
        }
    }

    #[test]
    fn noclip_heading_is_zero_north_and_counter_clockwise() {
        let cases = [
            ([0.0, 1.0, 0.0], 0.0),
            ([-1.0, 0.0, 0.0], 90.0),
            ([0.0, -1.0, 0.0], 180.0),
            ([1.0, 0.0, 0.0], -90.0),
        ];
        for (facing, degrees) in cases {
            let got = noclip_heading(facing).to_degrees();
            assert!(
                (got - degrees).abs() < 1e-3
                    || (got.abs() - 180.0).abs() < 1e-3 && degrees == 180.0,
                "{facing:?}: {got}"
            );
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
            request = Some(std::thread::spawn(move || {
                flag.store(true, Ordering::Release);
                suspend();
            }));
            preparing.load(Ordering::Acquire)
        });
        request.unwrap().join().unwrap();
        assert!(
            with(|state| state.suspended).unwrap(),
            "the request's suspend lands after the decision"
        );
        resume_unless(|| preparing.load(Ordering::Acquire));
        assert!(
            with(|state| state.suspended).unwrap(),
            "no resume while the run prepares"
        );
    }

    #[test]
    fn suspended_menu_stays_hidden_and_ignores_enter() {
        let mut state = State {
            benchmark: Benchmark::Available,
            visible: true,
            suspended: true,
            ..State::default()
        };
        select(&mut state, MainRow::Benchmark);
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

        assert_eq!(
            state.poll_pad(PAD_DOWN | PAD_Y, true),
            PadMenuState { open: true, suspended: false, passthrough: false }
        );
        assert_eq!(state.selected, 0);
        assert_eq!(state.shown().hint, MAIN_HINT_PAD);

        assert_eq!(
            state.poll_pad(PAD_DOWN | PAD_Y, true),
            PadMenuState { open: true, suspended: false, passthrough: false }
        );
        assert_eq!(state.selected, 0);

        assert_eq!(
            state.poll_pad(PAD_DOWN, false),
            PadMenuState { open: true, suspended: false, passthrough: false }
        );
        assert_eq!(state.selected, 0);

        assert_eq!(
            state.poll_pad(PAD_DOWN | PAD_Y, true),
            PadMenuState { open: false, suspended: false, passthrough: false }
        );
        assert!(!state.visible);
    }

    #[test]
    fn pad_navigates_player_vehicle_and_spawn_submenus_and_b_steps_back() {
        let mut state = State::default();
        state.poll_pad(PAD_DOWN | PAD_Y, true);
        state.poll_pad(0, false);

        // Open Player submenu (row 0) with A.
        assert_eq!(MAIN_ROWS[state.selected], MainRow::PlayerMenu);
        state.poll_pad(PAD_A, false);
        state.poll_pad(0, false);
        assert_eq!(state.shown().title, "Player");
        assert_eq!(state.shown().hint, SUBMENU_HINT_PAD);

        // Toggle God mode (row 1) with A, then go back to Main with B.
        state.poll_pad(PAD_A, false);
        state.poll_pad(0, false);
        assert_eq!(state.requests, [Request::GodToggle]);
        state.requests.clear();
        state.poll_pad(PAD_B, false);
        state.poll_pad(0, false);
        assert!(state.submenu.is_none());

        // Move to Vehicle submenu (row 1) and open it.
        state.poll_pad(PAD_DOWN, false);
        state.poll_pad(0, false);
        assert_eq!(MAIN_ROWS[state.selected], MainRow::VehicleMenu);
        state.poll_pad(PAD_A, false);
        state.poll_pad(0, false);
        assert_eq!(state.shown().title, "Vehicle");

        // Row 1 is Spawn vehicle: cycle category, then open Spawn list with A.
        state.poll_pad(PAD_RIGHT, false);
        state.poll_pad(0, false);
        assert_eq!(state.category, 1);
        state.poll_pad(PAD_A, false);
        state.poll_pad(0, false);
        assert_eq!(state.shown().hint, SPAWN_HINT_PAD);

        // B from Spawn list returns to Vehicle submenu, B again returns to Main, B again closes.
        state.poll_pad(PAD_B, false);
        state.poll_pad(0, false);
        assert_eq!(state.shown().title, "Vehicle");
        state.poll_pad(PAD_B, false);
        state.poll_pad(0, false);
        assert!(state.submenu.is_none());
        assert!(state.visible);
        assert_eq!(
            state.poll_pad(PAD_B, false),
            PadMenuState { open: false, suspended: false, passthrough: false }
        );
        assert!(!state.visible);
    }

    #[test]
    fn pad_chord_is_ignored_while_suspended_and_keyboard_back_stays_unchanged() {
        let mut state = State { suspended: true, ..State::default() };
        assert_eq!(
            state.poll_pad(PAD_DOWN | PAD_Y, true),
            PadMenuState { open: false, suspended: true, passthrough: false }
        );
        assert!(!state.visible);

        state.suspended = false;
        assert_eq!(
            state.poll_pad(PAD_DOWN | PAD_Y, true),
            PadMenuState { open: false, suspended: false, passthrough: false }
        );
        assert!(!state.visible);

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
        select(&mut state, MainRow::PerfHud);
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

        select(&mut state, MainRow::Noclip);
        state.key(KEY_RIGHT);
        assert!(noclip_on());
        state.key(KEY_LEFT);
        assert!(!noclip_on());

        crate::hud::set(saved_hud);
        set_noclip(saved_noclip);
    }

    #[test]
    fn cash_rows_cycle_all_ten_amounts_and_dispatch_add_and_remove() {
        let mut state = State { visible: true, ..State::default() };
        let expected = [
            (1_000, "$1K"),
            (5_000, "$5K"),
            (10_000, "$10K"),
            (25_000, "$25K"),
            (100_000, "$100K"),
            (500_000, "$500K"),
            (1_000_000, "$1M"),
            (10_000_000, "$10M"),
            (100_000_000, "$100M"),
            (1_000_000_000, "$1B"),
        ];
        let add_idx = PLAYER_ROWS
            .iter()
            .position(|row| *row == PlayerRow::AddCash)
            .expect("AddCash listed");
        state.submenu = Some(ActiveSubmenu::Player { selected: add_idx });
        for (amount, label) in expected {
            assert_eq!(
                state.shown().items[add_idx].kind,
                ItemKind::Choice {
                    value: label.into(),
                    enter_label: Some("Add"),
                }
            );
            state.key(KEY_ENTER);
            assert_eq!(state.requests.pop(), Some(Request::AddCash(amount)));
            state.key(KEY_RIGHT);
        }
        // Wraps back to $1K and applies to RemoveCash as well.
        state.key(KEY_ENTER);
        assert_eq!(state.requests.pop(), Some(Request::AddCash(1_000)));

        let remove_idx = PLAYER_ROWS
            .iter()
            .position(|row| *row == PlayerRow::RemoveCash)
            .expect("RemoveCash listed");
        state.submenu = Some(ActiveSubmenu::Player { selected: remove_idx });
        assert_eq!(
            state.shown().items[remove_idx].kind,
            ItemKind::Choice {
                value: "$1K".into(),
                enter_label: Some("Remove"),
            }
        );
        state.key(KEY_RIGHT);
        state.key(KEY_ENTER);
        assert_eq!(state.requests.pop(), Some(Request::RemoveCash(5_000)));
    }
}
