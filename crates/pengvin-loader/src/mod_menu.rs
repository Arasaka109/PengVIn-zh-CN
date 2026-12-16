mod movement;

use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use pengvin_probe::Mutex;
use std::time::{Duration, Instant};

use crate::route::downtown;
use crate::route::hold::Hold;
use crate::script_hook::{Cells, Native, Natives};
use pengvin_core::menu::{self, Destination, Request, Vehicle, VehicleCategory, WEATHERS};

use crate::route::tour::World;


const READY_TICKS: u32 = 60;
const POLL_TICKS: u32 = 15;
const STATUS_TICKS: u32 = 30;
const BENCHMARK_TICKS: u32 = 300;
const GOD_TICKS: u32 = 60;
/// Often enough that a vehicle the player gets into is covered before it can be hurt much.
const VEHICLE_GOD_TICKS: u32 = 10;
/// Keep landing protection independent of the title's frame rate.
const NOCLIP_GUARD_TIME: Duration = Duration::from_secs(10);
const DEFAULT_MAX_WANTED: i32 = 5;
const BEGIN_TICKS: u32 = 120;
const TELEPORT_TICKS: u32 = 900;
const QUEUE_MAX: usize = 64;

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Command {
    Teleport { at: [f32; 3], degrees: f32 },
    Clock { hours: u32, minutes: u32 },
    Weather(String),
    Wanted(i32),
    ClearWanted,
    NeverWanted(bool),
    NeverWantedToggle,
    God(bool),
    GodToggle,
    InfiniteStaminaToggle,
    NoRagdollToggle,
    PlayerSpeedStep(i32),
    JumpPowerStep(i32),
    VehicleGodToggle,
    VehicleSpeedStep(i32),
    VehicleBoost,
    VehicleGravityToggle,
    ClockStep(i32),
    WeatherStep(i32),
    WeatherIntervalStep(i32),
    Destination(Destination),
    Spawn(&'static Vehicle),
    AddCash(i64),
    RemoveCash(i64),
    Save,
    RepairVehicle,
    Heal,
    RunBenchmark,
    /// A world hold switch set, or flipped for `None`.
    Hold(menu::Switch, Option<bool>),
}

pub(crate) fn hash(name: &str) -> u32 {
    crate::route::downtown::joaat(name.as_bytes())
}

fn number(word: Option<&str>, what: &str) -> Result<f32, String> {
    let word = word.ok_or_else(|| format!("{what} is missing"))?;
    word.parse::<f32>()
        .ok()
        .filter(|v| v.is_finite())
        .ok_or_else(|| format!("{what}: `{word}` is not a number"))
}

fn parse_cash_amount(verb: &str, word: Option<&str>) -> Result<i64, String> {
    match word {
        None => Ok(menu::CASH_AMOUNTS[0].0),
        Some(word) => word
            .parse::<i64>()
            .ok()
            .filter(|&v| v > 0)
            .ok_or_else(|| format!("{verb}: `{word}` is not a positive amount")),
    }
}

pub(crate) fn parse(line: &str) -> Result<Option<Command>, String> {
    let line = line.split('#').next().unwrap_or("").trim();
    let mut words = line.split_whitespace();
    let Some(verb) = words.next() else {
        return Ok(None);
    };
    let command = match verb.to_ascii_lowercase().as_str() {
        "teleport" => {
            let at = [
                number(words.next(), "x")?,
                number(words.next(), "y")?,
                number(words.next(), "z")?,
            ];
            let degrees = words
                .next()
                .map_or(Ok(0.0), |w| number(Some(w), "heading"))?;
            Command::Teleport { at, degrees }
        }
        "clock" => {
            let hours = number(words.next(), "hours")?;
            let minutes = number(words.next(), "minutes")?;
            if !(0.0..24.0).contains(&hours) || !(0.0..60.0).contains(&minutes) {
                return Err(format!(
                    "clock {hours} {minutes}: hours 0 to 23, minutes 0 to 59"
                ));
            }
            Command::Clock {
                hours: hours as u32,
                minutes: minutes as u32,
            }
        }
        "weather" => {
            let name = words.next().ok_or("weather: no name")?;
            if !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                return Err(format!("weather: `{name}` is not a name"));
            }
            Command::Weather(name.to_ascii_lowercase())
        }
        "wanted" => {
            let level = number(words.next(), "level")?;
            if !(0.0..=9.0).contains(&level) {
                return Err(format!("wanted {level}: 0 to 9"));
            }
            Command::Wanted(level as i32)
        }
        "god" => match words.next() {
            Some("on") => Command::God(true),
            Some("off") => Command::God(false),
            other => return Err(format!("god: `{}` is not on or off", other.unwrap_or(""))),
        },
        "spawn" => {
            let model = words.next().ok_or("spawn: missing vehicle model")?;
            let vehicle =
                menu::vehicle_by_model(model).ok_or_else(|| format!("unknown vehicle `{model}`"))?;
            Command::Spawn(vehicle)
        }
        "destination" => Command::Destination(match words.next() {
            Some("waypoint") => Destination::Waypoint,
            Some("airport") => Destination::Airport,
            Some("beach") => Destination::Beach,
            Some("downtown") => Destination::Downtown,
            Some("golf_island") => Destination::GolfIsland,
            _ => return Err("unknown destination".into()),
        }),
        "clear_wanted" => Command::ClearWanted,
        "never_wanted" => match words.next() {
            None => Command::NeverWantedToggle,
            Some("on") => Command::NeverWanted(true),
            Some("off") => Command::NeverWanted(false),
            other => {
                return Err(format!(
                    "never_wanted: `{}` is not on or off",
                    other.unwrap_or("")
                ));
            }
        },
        action @ ("add_cash" | "remove_cash") => {
            let amount = parse_cash_amount(action, words.next())?;
            if words.next().is_some() {
                return Err(format!("{action}: expected a single amount"));
            }
            if action == "add_cash" {
                Command::AddCash(amount)
            } else {
                Command::RemoveCash(amount)
            }
        }
        "save" => Command::Save,
        "repair" => Command::RepairVehicle,
        "heal" => Command::Heal,
        verb @ ("freeze" | "empty" | "hide_player") => {
            let switch = match verb {
                "freeze" => menu::Switch::Freeze,
                "empty" => menu::Switch::Empty,
                _ => menu::Switch::HidePlayer,
            };
            Command::Hold(
                switch,
                match words.next() {
                    None => None,
                    Some("on") => Some(true),
                    Some("off") => Some(false),
                    Some(other) => return Err(format!("{verb}: `{other}` is not on or off")),
                },
            )
        }
        other => return Err(format!("`{other}` is not a command")),
    };
    Ok(Some(command))
}

struct Teleporting {
    to: [f32; 3],
    since: u32,
    begun: bool,
    /// This teleport went above a waypoint whose ground was unknown: once it has streamed the area
    /// in, look for the surface under it and teleport down onto it.
    find_ground: bool,
    /// Ticks spent looking for that surface.
    probing: u32,
    /// Damage is off for a waypoint teleport: keep it off until `SAFE_AFTER_LANDING` after it ends.
    guarded: bool,
}

/// A waypoint teleport on foot waiting, with the player still where they are, for the ground there.
struct Seeking {
    at: [f32; 3],
    since: u32,
}

/// Before a waypoint teleport on foot, the ground there gets this long (about a second) to load
/// from afar, so the teleport can go straight onto it.
const SEEK_TICKS: u32 = 60;
/// Ask for the waypoint's collision this often while seeking.
const SEEK_REQUEST_TICKS: u32 = 10;
/// When it did not load from afar: after the teleport above it ends, the ground gets this long.
const GROUND_PROBE_TICKS: u32 = 30;
/// A surface within this of the player's feet needs no second teleport.
const GROUND_CLOSE: f32 = 2.0;
/// The engine's teleport puts the player's root this far above the height it is given.
const TELEPORT_ROOT: f32 = 0.942;

/// What was moved by a teleport (the player, or the vehicle with everyone in it), held in the
/// air until the ground or water surface at `x, y` is known.
struct Landing {
    moved: [u64; 2],
    x: f32,
    y: f32,
    fallback_z: Option<f32>,
    label: &'static str,
    since: u32,
    collision_ticks: u32,
}

/// The destination's ground gets this long to load, then what was moved lands on water/fallback or drops.
const LANDING_TICKS: u32 = 120;
/// After collision reports loaded around `(x, y)`, wait this long before settling on water alone
/// so bridges or piers over water have time to register ground first.
const WATER_SETTLE_TICKS: u32 = 30;
/// Damage stays off this long after a teleport lands, so a fall or a bad landing cannot kill.
const SAFE_AFTER_LANDING: Duration = Duration::from_secs(10);
/// How high above solid ground the player/vehicle is put.
const LANDING_LIFT: f32 = 1.0;
/// How high above a water surface the player/vehicle is put.
const WATER_LIFT: f32 = 0.5;
/// Heights probed with `GET_WATER_HEIGHT_NO_WAVES` to catch ocean (`z ~ 0`) and elevated lakes.
const WATER_PROBES: [f32; 4] = [2.0, 25.0, 100.0, 500.0];

#[derive(Clone, Copy, Debug, PartialEq)]
enum Surface {
    Ground(f32),
    Water(f32),
}

impl Surface {
    /// The surface itself.
    fn height(self) -> f32 {
        let (Self::Ground(z) | Self::Water(z)) = self;
        z
    }

    fn z(self) -> f32 {
        match self {
            Self::Ground(z) => z + LANDING_LIFT,
            Self::Water(z) => z + WATER_LIFT,
        }
    }
}

/// Picks the highest surface to land on: a bridge/island above water uses ground; a body of water
/// (no ground, or seabed below the water plane) uses the water surface.
fn landing_surface(ground: Option<f32>, water: Option<f32>) -> Option<Surface> {
    match (ground, water) {
        (Some(g), Some(w)) if w > g => Some(Surface::Water(w)),
        (Some(g), _) => Some(Surface::Ground(g)),
        (None, Some(w)) => Some(Surface::Water(w)),
        (None, None) => None,
    }
}

/// The surface at `x, y`, looked for over `waited` ticks: `None` while the ground may still load
/// (before `limit`), then the highest of ground and water, `Some(None)` when neither is there.
fn probe_surface(
    n: &Natives<'_>,
    x: f32,
    y: f32,
    waited: u32,
    limit: u32,
) -> Option<Option<Surface>> {
    let ground = crate::route::downtown::ground_z(n, x, y).ok().flatten();
    if ground.is_none() && waited < limit {
        return None;
    }
    Some(landing_surface(ground, water_z(n, x, y)))
}

/// Where the waypoint teleport aims before the ground is known: the waypoint's own height when it has
/// one, else high enough to be over every roof while the area loads.
fn waypoint_aim(z: f32) -> f32 {
    if z.is_finite() && z > 1.0 { z + 20.0 } else { 300.0 }
}

/// Released entities have independent deadlines: changing vehicle must not strand an older
/// vehicle in god mode, and re-entering noclip must not revoke its active protection.
#[derive(Default)]
struct FallProtection(Vec<([u64; 2], Instant)>);

impl FallProtection {
    fn protect(&mut self, entity: [u64; 2], now: Instant) {
        self.0.retain(|(old, _)| *old != entity);
        self.0.push((entity, now + NOCLIP_GUARD_TIME));
    }

    fn contains(&self, entity: [u64; 2]) -> bool {
        self.0.iter().any(|(old, _)| *old == entity)
    }

    fn expire(&mut self, now: Instant, mut release: impl FnMut([u64; 2])) {
        self.0.retain(|&(entity, until)| {
            if now < until {
                true
            } else {
                release(entity);
                false
            }
        });
    }
}

struct Menu {
    dir: PathBuf,
    ready: u32,
    ticks: u32,
    queue: VecDeque<Command>,
    teleport: Option<Teleporting>,
    landing: Option<Landing>,
    seeking: Option<Seeking>,
    /// Damage is off for these until then, after a waypoint teleport.
    safe_until: Option<(Instant, Vec<[u64; 2]>)>,
    god: bool,
    infinite_stamina: bool,
    no_ragdoll: bool,
    player_speed: usize,
    jump_power: usize,
    hail: crate::weather::hail::Effect,
    /// The vehicle the player is in is kept invincible; the last one set, to clear when this goes off.
    vehicle_god: bool,
    god_vehicle: Option<[u64; 2]>,
    vehicle_speed: usize,
    tuned_vehicle: Option<[u64; 2]>,
    vehicle_gravity: bool,
    gravity_vehicle: Option<[u64; 2]>,
    /// The player ped whose physics are frozen by on-foot noclip.
    noclip_ped: Option<[u64; 2]>,
    /// The vehicle noclip flies.
    noclip_car: Option<[u64; 2]>,
    /// Each entity noclip released remains protected while landing.
    noclip_guard: FallProtection,
    wanted_max: i32,
    never_wanted: bool,
    never_wanted_applied: bool,
    frame: Option<u32>,
    spawn: Option<Spawn>,
    saving: Option<(u64, Instant)>,
    benchmark: menu::Benchmark,
    benchmark_at: Option<u32>,
    status: String,
    full_said: bool,
    hold: Hold,
    drive_in_menu: bool,
}

static MENU: Mutex<Option<Menu>> = Mutex::new(None);

/// The wanted cap the menu restores after a flight hands control back.
///
/// `None` while the menu is not running, so the flight restores the title's own default.
pub(crate) fn wanted_cap() -> Option<i32> {
    let menu = MENU.lock().unwrap_or_else(|e| e.into_inner());
    menu.as_ref()
        .map(|menu| menu_wanted_cap(menu.never_wanted, menu.wanted_max))
}

/// Never Wanted forbids every star; otherwise the player's chosen cap stands.
fn menu_wanted_cap(never_wanted: bool, wanted_max: i32) -> i32 {
    if never_wanted { 0 } else { wanted_max }
}

pub(crate) fn requested() -> Option<PathBuf> {
    crate::settings::settings().mod_menu.clone().map(PathBuf::from)
}

/// The mod menu's own settings, kept across runs in its folder.
const SETTINGS_FILE: &str = "vehicle-controls.txt";

fn saved_drive_in_menu(dir: &std::path::Path) -> bool {
    std::fs::read_to_string(dir.join(SETTINGS_FILE)).is_ok_and(|text| drive_in_menu_in(&text))
}

fn drive_in_menu_in(text: &str) -> bool {
    text.lines().any(|line| {
        let mut words = line.split_whitespace();
        words.next() == Some("drive_in_menu") && words.next() == Some("on")
    })
}

/// # Safety
/// The title image remains mapped and no title code has run yet.
pub(crate) unsafe fn install_movement(base: usize, size: usize) {
    // SAFETY: forwarded from the loader.
    unsafe { movement::install(base, size) };
}

pub(crate) fn start(dir: PathBuf) {
    if let Err(why) = std::fs::create_dir_all(&dir) {
        tracing::error!(dir = %dir.display(), %why, "mod menu: off: its folder could not be made");
        return;
    }
    for name in command_files(&dir) {
        let _ = std::fs::remove_file(dir.join(name));
    }
    pengvin_core::menu::start();
    let drive_in_menu = saved_drive_in_menu(&dir);
    menu::set_drive_in_menu(drive_in_menu);
    tracing::info!(dir = %dir.display(), "mod menu: on; command files go there, F11 opens the in-game menu");
    *MENU.lock().unwrap_or_else(|e| e.into_inner()) = Some(Menu {
        dir,
        ready: 0,
        ticks: 0,
        queue: VecDeque::new(),
        teleport: None,
        landing: None,
        seeking: None,
        safe_until: None,
        god: false,
        infinite_stamina: false,
        no_ragdoll: false,
        player_speed: menu::DEFAULT_PLAYER_SPEED_INDEX,
        jump_power: 0,
        hail: crate::weather::hail::Effect::default(),
        vehicle_god: false,
        god_vehicle: None,
        vehicle_speed: 0,
        tuned_vehicle: None,
        vehicle_gravity: true,
        gravity_vehicle: None,
        noclip_ped: None,
        noclip_car: None,
        noclip_guard: FallProtection::default(),
        wanted_max: DEFAULT_MAX_WANTED,
        never_wanted: false,
        never_wanted_applied: false,
        frame: None,
        spawn: None,
        saving: None,
        benchmark: menu::Benchmark::default(),
        benchmark_at: None,
        status: String::new(),
        full_said: false,
        hold: Hold::default(),
        drive_in_menu,
    });
}

fn command_files(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.starts_with("cmd-") && n.ends_with(".txt"))
        .collect();
    names.sort();
    names
}

pub(crate) fn tick(frame: u32, ped_exists: bool, natives: &Natives<'_>) -> bool {
    let Ok(mut menu) = MENU.try_lock() else {
        return false;
    };
    let Some(menu) = menu.as_mut() else {
        return false;
    };
    if menu.frame != Some(frame) {
        menu.frame = Some(frame);
        menu.hail.tick(natives, ped_exists);
        menu.tick(ped_exists, natives, Some(natives));
    }
    ped_exists && menu.poll_spawn(natives)
}

impl Menu {
    fn tick(&mut self, ped_exists: bool, world: &dyn World, natives: Option<&Natives<'_>>) {
        self.save_drive_in_menu();
        // No flight owns the screen, so the menu may open again, unless a requested run is still preparing.
        menu::resume_unless(crate::route::flight::preparing);
        if !ped_exists {
            menu::set_noclip(false);
            if let Some(n) = natives {
                // No player yet, so none is asked for: the title may still be loading.
                self.noclip_tick([0, 0], world, n);
            }
            self.ready = 0;
            self.teleport = None;
            self.landing = None;
            self.seeking = None;
            self.safe_until = None;
            self.spawn = None;
            self.never_wanted_applied = false;
            self.noclip_ped = None;
            self.noclip_car = None;
            menu::set_noclip_on_foot(false);
            movement::update(0, false, 1.0, 1.0);
            menu::publish(menu::Published {
                god: self.god,
                infinite_stamina: self.infinite_stamina,
                no_ragdoll: self.no_ragdoll,
                player_speed: self.player_speed,
                jump_power: self.jump_power,
                vehicle_god: self.vehicle_god,
                vehicle_speed: self.vehicle_speed,
                vehicle_gravity: self.vehicle_gravity,
                in_vehicle: false,
                never_wanted: self.never_wanted,
                clock: None,
                weather: None,
                weather_settings: crate::weather::random::settings(),
                status: "",
                benchmark: menu::Benchmark::Unavailable("the benchmark needs gameplay".into()),
                hold: self.shown_hold(),
            });
            return;
        }
        self.ready += 1;
        self.ticks = self.ticks.wrapping_add(1);
        if self.ready < READY_TICKS {
            return;
        }
        if self.never_wanted && !self.never_wanted_applied {
            world.max_wanted_level(0);
            self.never_wanted_applied = true;
        }
        self.hold.tick(world);
        self.poll_save();
        self.take_requests();
        if self.ticks.is_multiple_of(POLL_TICKS) {
            self.take_files();
        }
        let moving = self.teleport.is_some() || self.landing.is_some() || self.seeking.is_some();
        if let Some((_, safe)) = self.safe_until.take_if(|(until, _)| !moving && Instant::now() >= *until) {
            for entity in safe {
                if !(self.god && entity == world.player())
                    && !(self.vehicle_god && self.god_vehicle == Some(entity))
                    && !self.temporary_protection(entity)
                {
                    world.invincible(entity, false);
                }
            }
            tracing::info!("mod menu: damage back on after the waypoint teleport");
        }
        if let Some(landing) = self.landing.take() {
            self.landing = natives.and_then(|n| self.land(landing, world, n));
            self.publish(world, natives, false);
            return;
        }
        if let Some(seeking) = self.seeking.take() {
            self.seeking = natives.and_then(|n| self.seek(seeking, world, n));
            self.publish(world, natives, false);
            return;
        }
        match self.teleport.take() {
            Some(t) => self.teleport = self.follow(t, world, natives),
            None => {
                if self.spawn.is_none()
                    && let Some(command) = self.queue.pop_front()
                {
                    self.run(command, world, natives);
                }
            }
        }
        if self.god && self.ticks.is_multiple_of(GOD_TICKS) {
            world.invincible(world.player(), true);
        }
        if self.vehicle_god
            && self.ticks.is_multiple_of(VEHICLE_GOD_TICKS)
            && let Some(n) = natives
        {
            self.keep_vehicle_god(world, n);
        }
        let in_vehicle = natives.is_some_and(|n| {
            self.noclip_tick(n.player(), world, n);
            self.player_vehicle_tick(n)
        });
        if self.never_wanted {
            self.keep_wanted_clear(world);
        }
        self.publish(world, natives, in_vehicle);
        if self.ticks.is_multiple_of(STATUS_TICKS) {
            self.write_status(world);
        }
    }

    fn take_files(&mut self) {
        for name in command_files(&self.dir) {
            let path = self.dir.join(&name);
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let _ = std::fs::remove_file(&path);
            for line in text.lines() {
                match parse(line) {
                    Ok(None) => {}
                    Ok(Some(command)) => self.enqueue(command),
                    Err(why) => tracing::warn!(file = %name, %why, "mod menu: a line was not run"),
                }
            }
        }
    }

    fn enqueue(&mut self, command: Command) {
        if self.queue.len() >= QUEUE_MAX {
            if !std::mem::replace(&mut self.full_said, true) {
                tracing::warn!("mod menu: {QUEUE_MAX} commands wait; the rest are dropped");
            }
        } else {
            self.queue.push_back(command);
        }
    }

    fn take_requests(&mut self) {
        for request in menu::take_requests() {
            let command = match request {
                Request::GodToggle => Command::GodToggle,
                Request::InfiniteStaminaToggle => Command::InfiniteStaminaToggle,
                Request::NoRagdollToggle => Command::NoRagdollToggle,
                Request::PlayerSpeedStep(delta) => Command::PlayerSpeedStep(delta),
                Request::JumpPowerStep(delta) => Command::JumpPowerStep(delta),
                Request::VehicleGodToggle => Command::VehicleGodToggle,
                Request::VehicleSpeedStep(delta) => Command::VehicleSpeedStep(delta),
                Request::VehicleBoost => Command::VehicleBoost,
                Request::VehicleGravityToggle => Command::VehicleGravityToggle,
                Request::ClearWanted => Command::ClearWanted,
                Request::NeverWantedToggle => Command::NeverWantedToggle,
                Request::ClockStep(delta) => Command::ClockStep(delta),
                Request::WeatherStep(delta) => Command::WeatherStep(delta),
                Request::WeatherIntervalStep(delta) => Command::WeatherIntervalStep(delta),
                Request::Teleport(destination) => Command::Destination(destination),
                Request::Spawn(vehicle) => Command::Spawn(vehicle),
                Request::AddCash(amount) => Command::AddCash(amount),
                Request::RemoveCash(amount) => Command::RemoveCash(amount),
                Request::Save => Command::Save,
                Request::RepairVehicle => Command::RepairVehicle,
                Request::Heal => Command::Heal,
                Request::RunBenchmark => Command::RunBenchmark,
                Request::Hold(switch) => Command::Hold(switch, None),
            };
            // A second Enter before the queued run starts must not launch it twice.
            if command == Command::RunBenchmark && self.queue.contains(&Command::RunBenchmark) {
                continue;
            }
            self.enqueue(command);
        }
    }

    fn publish(&mut self, world: &dyn World, natives: Option<&Natives<'_>>, in_vehicle: bool) {
        self.refresh_benchmark();
        let (hours, minutes) = world.clock();
        menu::publish(menu::Published {
            god: self.god,
            infinite_stamina: self.infinite_stamina,
            no_ragdoll: self.no_ragdoll,
            player_speed: self.player_speed,
            jump_power: self.jump_power,
            vehicle_god: self.vehicle_god,
            vehicle_speed: self.vehicle_speed,
            vehicle_gravity: self.vehicle_gravity,
            in_vehicle,
            never_wanted: self.never_wanted,
            clock: Some((hours.rem_euclid(24) as u32, minutes.rem_euclid(60) as u32)),
            weather: natives.and_then(current_weather),
            weather_settings: crate::weather::random::settings(),
            status: &self.status,
            benchmark: self.benchmark.clone(),
            hold: self.shown_hold(),
        });
    }

    fn shown_hold(&self) -> menu::Hold {
        menu::Hold { freeze: self.hold.frozen(), empty: self.hold.empty(), hidden: self.hold.hidden() }
    }

    fn refresh_benchmark(&mut self) {
        if self
            .benchmark_at
            .is_some_and(|at| self.ticks.wrapping_sub(at) < BENCHMARK_TICKS)
        {
            return;
        }
        self.benchmark = match crate::route::flight::benchmark_availability() {
            crate::route::flight::BenchmarkAvailability::Available => menu::Benchmark::Available,
            crate::route::flight::BenchmarkAvailability::Unavailable(why) => {
                menu::Benchmark::Unavailable(why)
            }
        };
        self.benchmark_at = Some(self.ticks);
    }

    fn run(&mut self, command: Command, world: &dyn World, natives: Option<&Natives<'_>>) {
        tracing::info!(?command, "mod menu: running");
        match command {
            Command::Teleport { at, degrees } => self.teleport(world, natives, at, degrees),
            Command::Destination(Destination::Waypoint) => match natives {
                Some(n) => self.to_waypoint(world, n),
                None => self.feedback("Waypoint unavailable"),
            },
            Command::Destination(destination) => {
                let at = destination_coords(destination);
                match natives {
                    Some(n) => self.teleport_with_vehicle(
                        world,
                        n,
                        at,
                        Some(at[2]),
                        destination_label(destination),
                    ),
                    None => self.teleport(world, natives, at, 0.0),
                }
            }
            Command::Clock { hours, minutes } => world.set_clock(hours, minutes),
            Command::ClockStep(delta) => {
                let (h, m) = world.clock();
                let next = (h + i64::from(delta)).rem_euclid(24) as u32;
                world.set_clock(next, m.rem_euclid(60) as u32);
                tracing::info!(from = h, to = next, minute = m, "mod menu: clock adjusted");
            }
            Command::Weather(name) if name == "hail" || name == "am_hail" => {
                if crate::weather::random::select_hail() {
                    self.feedback("Weather Hail");
                } else {
                    self.feedback("Weather controls unavailable");
                }
            }
            Command::Weather(name) => world.set_weather(hash(&name)),
            Command::WeatherStep(delta) => {
                match crate::weather::random::step_mode(delta) {
                    Some(mode) => self.feedback(format!("Weather: {}", mode.label())),
                    None => self.feedback("Weather controls unavailable"),
                }
            }
            Command::WeatherIntervalStep(delta) => {
                if let Some(hours) = crate::weather::random::step_interval(delta) {
                    self.feedback(format!("Weather changes every {hours} in-game hours"));
                }
            }
            Command::Wanted(level) => {
                self.wanted_max = level;
                world.max_wanted_level(level);
            }
            Command::ClearWanted => self.clear_wanted(world),
            Command::NeverWanted(on) => self.set_never_wanted(on, world),
            Command::NeverWantedToggle => self.set_never_wanted(!self.never_wanted, world),
            Command::God(on) => {
                self.god = on;
                world.invincible(world.player(), on || self.temporary_protection(world.player()));
            }
            Command::GodToggle => {
                self.god = !self.god;
                world.invincible(world.player(), self.god || self.temporary_protection(world.player()));
                self.feedback(if self.god { "God mode on" } else { "God mode off" });
            }
            Command::InfiniteStaminaToggle => {
                self.infinite_stamina = !self.infinite_stamina;
                if self.infinite_stamina
                    && let Some(n) = natives
                {
                    let [ped, ped_ref] = n.player();
                    if ped != 0 {
                        call(n, Native::RestorePedStamina, &[ped, ped_ref, u64::from(100.0f32.to_bits())], 0);
                    }
                }
                self.feedback(if self.infinite_stamina {
                    "Infinite stamina on"
                } else {
                    "Infinite stamina off"
                });
            }
            Command::NoRagdollToggle => {
                self.no_ragdoll = !self.no_ragdoll;
                if let Some(n) = natives {
                    let [ped, ped_ref] = n.player();
                    if ped != 0 {
                        let can_ragdoll = !self.no_ragdoll && self.noclip_ped != Some([ped, ped_ref]);
                        call(n, Native::SetPedCanRagdoll, &[ped, ped_ref, u64::from(can_ragdoll)], 0);
                    }
                }
                self.feedback(if self.no_ragdoll { "No ragdoll on" } else { "No ragdoll off" });
            }
            Command::PlayerSpeedStep(delta) => {
                self.player_speed = menu::cycle(self.player_speed, delta, menu::PLAYER_SPEEDS.len());
                let (label, _) = menu::PLAYER_SPEEDS[self.player_speed];
                self.feedback(format!("Move speed {label}"));
            }
            Command::JumpPowerStep(delta) => {
                self.jump_power = menu::cycle(self.jump_power, delta, menu::JUMP_POWERS.len());
                let (label, _) = menu::JUMP_POWERS[self.jump_power];
                self.feedback(format!("Jump power {label}"));
            }
            Command::VehicleGodToggle => {
                self.vehicle_god = !self.vehicle_god;
                if self.vehicle_god {
                    if let Some(n) = natives {
                        self.keep_vehicle_god(world, n);
                    }
                    self.feedback("Vehicle god mode on");
                } else {
                    if let Some(car) = self.god_vehicle.take() {
                        world.invincible(car, self.temporary_protection(car));
                    }
                    self.feedback("Vehicle god mode off");
                }
            }
            Command::VehicleSpeedStep(delta) => {
                self.vehicle_speed = menu::cycle(self.vehicle_speed, delta, menu::VEHICLE_SPEEDS.len());
                let (label, mult) = menu::VEHICLE_SPEEDS[self.vehicle_speed];
                if let Some(n) = natives {
                    self.apply_vehicle_speed(n, mult);
                }
                self.feedback(format!("Vehicle speed {label}"));
            }
            Command::VehicleBoost => {
                if let Some(n) = natives {
                    self.boost_vehicle(n);
                }
            }
            Command::VehicleGravityToggle => {
                self.vehicle_gravity = !self.vehicle_gravity;
                if let Some(n) = natives {
                    if self.vehicle_gravity {
                        if let Some(car) = self.gravity_vehicle.take() {
                            call(n, Native::SetVehicleGravity, &[car[0], car[1], 1], 0);
                        }
                        let [ped, ped_ref] = n.player();
                        if ped != 0 {
                            let r = call(n, Native::GetVehiclePedIsUsing, &[ped, ped_ref, 0], 2);
                            if r[0] != 0 {
                                call(n, Native::SetVehicleGravity, &[r[0], r[1], 1], 0);
                            }
                        }
                    } else if self.noclip_car.is_none() {
                        let [ped, ped_ref] = n.player();
                        if ped != 0 {
                            let r = call(n, Native::GetVehiclePedIsUsing, &[ped, ped_ref, 0], 2);
                            if r[0] != 0 {
                                call(n, Native::SetVehicleGravity, &[r[0], r[1], 0], 0);
                                self.gravity_vehicle = Some([r[0], r[1]]);
                            }
                        }
                    }
                }
                self.feedback(if self.vehicle_gravity {
                    "Vehicle gravity on"
                } else {
                    "Vehicle gravity off"
                });
            }
            Command::Spawn(vehicle) => {
                self.spawn = Some(Spawn::Looking {
                    vehicle,
                    since: Instant::now(),
                    checked: HashSet::new(),
                    probes: 0,
                    last_error: None,
                });
                self.feedback(format!("Spawning {}...", vehicle.name));
            }
            Command::AddCash(amount) | Command::RemoveCash(amount) => {
                let apply = if matches!(command, Command::AddCash(_)) {
                    crate::mod_menu_wallet::add
                } else {
                    crate::mod_menu_wallet::remove
                };
                let result = natives
                    .ok_or("Wallet unavailable")
                    .and_then(|n| apply(n.title_base(), amount));
                match result {
                    Ok((_, after)) => {
                        self.feedback(format!("Wallet ${after} (HUD updates after next buy)"))
                    }
                    Err(why) => self.feedback(why),
                }
            }
            Command::RepairVehicle => {
                if let Some(n) = natives {
                    self.repair_vehicle(n);
                }
            }
            Command::Heal => {
                if let Some(n) = natives {
                    self.heal(n);
                }
            }
            Command::Save => {
                if let Some(n) = natives {
                    self.request_save(n);
                }
            }
            Command::Hold(switch, on) => {
                let (now, set, name): (bool, fn(&mut Hold, bool), &str) = match switch {
                    menu::Switch::Freeze => (self.hold.frozen(), Hold::set_frozen, "Freeze world"),
                    menu::Switch::Empty => (self.hold.empty(), Hold::set_empty, "Empty streets"),
                    menu::Switch::HidePlayer => (self.hold.hidden(), Hold::set_hidden, "Hide player"),
                };
                let on = on.unwrap_or(!now);
                set(&mut self.hold, on);
                self.feedback(format!("{name}: {}", if on { "On" } else { "Off" }));
            }
            Command::RunBenchmark => match crate::route::flight::request_benchmark() {
                // The flight needs the world running.
                Ok(()) if self.hold.held() => {
                    self.hold.release(world);
                    menu::suspend();
                    self.feedback("Benchmark starting (world released)...");
                }
                Ok(()) => {
                    menu::suspend();
                    self.feedback("Benchmark starting...");
                }
                Err(why) => self.feedback(why),
            },
        }
    }

    fn temporary_protection(&self, entity: [u64; 2]) -> bool {
        self.noclip_ped == Some(entity)
            || self.noclip_car == Some(entity)
            || self.noclip_guard.contains(entity)
            || self.safe_until.as_ref().is_some_and(|(_, entities)| entities.contains(&entity))
    }

    /// Noclip's script-tick half: on foot, `fly.rs` moves the figure directly (avoiding
    /// `SET_ENTITY_COORDS_NO_OFFSET` deadlocks) while we freeze physics and grant invincibility;
    /// in a vehicle, we disable gravity and collision (`keepPhysics = true`)
    /// and drive velocity + leveled rotation directly.
    /// `ped_handle` is zero without a player.
    fn noclip_tick(&mut self, ped_handle: [u64; 2], world: &dyn World, n: &Natives<'_>) {
        let [ped, ped_ref] = ped_handle;
        self.noclip_guard.expire(Instant::now(), |entity| {
            let keep_ped = self.god && entity == ped_handle;
            let keep_car = self.vehicle_god && self.god_vehicle == Some(entity);
            let flying = self.noclip_ped == Some(entity) || self.noclip_car == Some(entity);
            let teleporting = self.safe_until.as_ref().is_some_and(|(_, entities)| entities.contains(&entity));
            if !keep_ped && !keep_car && !flying && !teleporting {
                world.invincible(entity, false);
            }
        });
        let on = menu::noclip_on();
        if !on && self.noclip_car.is_none() && self.noclip_ped.is_none() {
            return;
        }
        let release_ped = |ped: [u64; 2], restore_ragdoll: bool, guard: &mut FallProtection| {
            menu::set_noclip_on_foot(false);
            call(n, Native::SetEntityCompletelyDisableCollision, &[ped[0], ped[1], 1, 1], 0);
            call(n, Native::SetEntityHasGravity, &[ped[0], ped[1], 1], 0);
            call(n, Native::SetPedCanRagdoll, &[ped[0], ped[1], u64::from(restore_ragdoll)], 0);
            call(n, Native::SetEntityVelocity, &[ped[0], ped[1], 0, 0], 0);
            world.freeze(ped, false);
            guard.protect(ped, Instant::now());
            tracing::info!("mod menu: noclip let the player go");
        };
        let release_car = |car: [u64; 2], restore_gravity: bool, guard: &mut FallProtection| {
            call(n, Native::SetEntityCompletelyDisableCollision, &[car[0], car[1], 1, 1], 0);
            call(n, Native::SetVehicleGravity, &[car[0], car[1], u64::from(restore_gravity)], 0);
            call(n, Native::SetEntityVelocity, &[car[0], car[1], 0, 0], 0);
            call(n, Native::SetEntityAngularVelocity, &[car[0], car[1], 0, 0], 0);
            guard.protect(car, Instant::now());
            tracing::info!("mod menu: noclip let the vehicle go");
        };
        if !on || ped == 0 {
            menu::set_noclip_on_foot(false);
            if let Some(old_ped) = self.noclip_ped.take() {
                release_ped(old_ped, !self.no_ragdoll, &mut self.noclip_guard);
            }
            if let Some(old_car) = self.noclip_car.take() {
                release_car(old_car, self.vehicle_gravity, &mut self.noclip_guard);
            }
            return;
        }
        let r = call(n, Native::GetVehiclePedIsUsing, &[ped, ped_ref, 0], 2);
        let car = [r[0], r[1]];
        let facing = menu::noclip_facing();
        let input = menu::noclip_input();
        let heading = menu::noclip_heading(facing);

        if car[0] != 0 {
            menu::set_noclip_on_foot(false);
            if let Some(old_ped) = self.noclip_ped.take() {
                release_ped(old_ped, !self.no_ragdoll, &mut self.noclip_guard);
            }
            if let Some(old_car) = self.noclip_car
                && old_car != car
            {
                release_car(old_car, self.vehicle_gravity, &mut self.noclip_guard);
                self.noclip_car = None;
            }
            if self.noclip_car.is_none() {
                world.invincible(car, true);
                call(n, Native::SetVehicleGravity, &[car[0], car[1], 0], 0);
                call(n, Native::SetEntityCompletelyDisableCollision, &[car[0], car[1], 0, 1], 0);
                call(n, Native::SetEntityAngularVelocity, &[car[0], car[1], 0, 0], 0);
                self.noclip_car = Some(car);
                tracing::info!("mod menu: noclip flies the vehicle");
            }
            let v = menu::noclip_motion(input, facing, menu::NOCLIP_VEHICLE);
            let xy = u64::from(v[0].to_bits()) | (u64::from(v[1].to_bits()) << 32);
            call(n, Native::SetEntityAngularVelocity, &[car[0], car[1], 0, 0], 0);
            call(
                n,
                Native::SetEntityRotation,
                &[car[0], car[1], 0, u64::from(heading.to_bits()), 2, 1],
                0,
            );
            call(n, Native::SetEntityVelocity, &[car[0], car[1], xy, u64::from(v[2].to_bits())], 0);
        } else {
            if let Some(old_car) = self.noclip_car.take() {
                release_car(old_car, self.vehicle_gravity, &mut self.noclip_guard);
            }
            if self.noclip_ped != Some(ped_handle) {
                if let Some(old_ped) = self.noclip_ped.take() {
                    release_ped(old_ped, !self.no_ragdoll, &mut self.noclip_guard);
                }
                world.invincible(ped_handle, true);
                world.freeze(ped_handle, true);
                call(n, Native::SetPedCanRagdoll, &[ped, ped_ref, 0], 0);
                call(n, Native::SetEntityHasGravity, &[ped, ped_ref, 0], 0);
                call(n, Native::SetEntityCompletelyDisableCollision, &[ped, ped_ref, 0, 1], 0);
                self.noclip_ped = Some(ped_handle);
                tracing::info!("mod menu: noclip on foot");
            }
            menu::set_noclip_on_foot(true);
            call(n, Native::SetEntityVelocity, &[ped, ped_ref, 0, 0], 0);
            if self.ticks.is_multiple_of(15) {
                call(n, Native::SetPedCanRagdoll, &[ped, ped_ref, 0], 0);
            }
        }
    }

    fn player_vehicle_tick(&mut self, n: &Natives<'_>) -> bool {
        let [ped, ped_ref] = n.player();
        if ped == 0 {
            movement::update(0, false, 1.0, 1.0);
            return false;
        }
        if self.infinite_stamina && self.ticks.is_multiple_of(10) {
            call(n, Native::RestorePedStamina, &[ped, ped_ref, u64::from(100.0f32.to_bits())], 0);
        }
        if self.no_ragdoll && self.ticks.is_multiple_of(15) {
            call(n, Native::SetPedCanRagdoll, &[ped, ped_ref, 0], 0);
        }
        let free = !menu::noclip_on()
            && self.teleport.is_none()
            && self.landing.is_none()
            && self.seeking.is_none();
        let in_vehicle = free && call(n, Native::GetVehiclePedIsUsing, &[ped, ped_ref, 0], 2)[0] != 0;
        let active = free && !in_vehicle;
        let jumping = active && self.jump_power > 0
            && call(n, Native::IsPedJumping, &[ped, ped_ref], 1)[0] & 0xFF != 0;
        movement::update(
            n.title_base(),
            active,
            menu::PLAYER_SPEEDS[self.player_speed].1,
            if jumping { menu::JUMP_POWERS[self.jump_power].1 } else { 1.0 },
        );
        if self.vehicle_speed > 0 && self.ticks.is_multiple_of(15) {
            let (_, mult) = menu::VEHICLE_SPEEDS[self.vehicle_speed];
            self.apply_vehicle_speed(n, mult);
        }
        if !self.vehicle_gravity && self.noclip_car.is_none() && self.ticks.is_multiple_of(15) {
            let r = call(n, Native::GetVehiclePedIsUsing, &[ped, ped_ref, 0], 2);
            if r[0] != 0 {
                let car = [r[0], r[1]];
                if let Some(old) = self.gravity_vehicle.replace(car)
                    && old != car
                {
                    call(n, Native::SetVehicleGravity, &[old[0], old[1], 1], 0);
                }
                call(n, Native::SetVehicleGravity, &[car[0], car[1], 0], 0);
            }
        }
        in_vehicle
    }

    fn apply_vehicle_speed(&mut self, n: &Natives<'_>, mult: f32) {
        let [ped, ped_ref] = n.player();
        let top_pct = (mult - 1.0) * 100.0;
        let apply = |car: [u64; 2], power: f32, pct: f32| {
            call(n, Native::SetVehicleCheatPowerIncrease, &[car[0], car[1], u64::from(power.to_bits())], 0);
            call(n, Native::ModifyVehicleTopSpeed, &[car[0], car[1], u64::from(pct.to_bits())], 0);
        };
        if ped == 0 {
            return;
        }
        let r = call(n, Native::GetVehiclePedIsUsing, &[ped, ped_ref, 0], 2);
        let car = [r[0], r[1]];
        if car[0] == 0 {
            if self.vehicle_speed == 0
                && let Some(old) = self.tuned_vehicle.take()
            {
                apply(old, 1.0, 0.0);
            }
            return;
        }
        if let Some(old) = self.tuned_vehicle
            && old != car
        {
            apply(old, 1.0, 0.0);
        }
        apply(car, mult, top_pct);
        self.tuned_vehicle = if self.vehicle_speed > 0 { Some(car) } else { None };
    }

    fn boost_vehicle(&mut self, n: &Natives<'_>) {
        let [ped, ped_ref] = n.player();
        if ped == 0 {
            self.feedback("Player unavailable");
            return;
        }
        let r = call(n, Native::GetVehiclePedIsUsing, &[ped, ped_ref, 0], 2);
        let car = [r[0], r[1]];
        if car[0] == 0 {
            self.feedback("Get in a vehicle first");
            return;
        }
        let cur = f32::from_bits(call(n, Native::GetEntitySpeed, &[car[0], car[1]], 1)[0] as u32);
        let next = if cur.is_finite() { (cur + 25.0).min(120.0) } else { 35.0 };
        call(n, Native::SetVehicleForwardSpeed, &[car[0], car[1], u64::from(next.to_bits()), 0], 0);
        self.feedback("Speed boost!");
    }

    /// Sets the vehicle the player is in invincible; a vehicle it left is let go when it gets into another.
    fn keep_vehicle_god(&mut self, world: &dyn World, n: &Natives<'_>) {
        let [ped, ped_ref] = n.player();
        if ped == 0 {
            return;
        }
        let car = call(n, Native::GetVehiclePedIsUsing, &[ped, ped_ref, 0], 2);
        let car = [car[0], car[1]];
        if car[0] == 0 {
            return;
        }
        if let Some(old) = self.god_vehicle.replace(car)
            && old != car
        {
            world.invincible(old, self.temporary_protection(old));
        }
        world.invincible(car, true);
    }

    fn repair_vehicle(&mut self, n: &Natives<'_>) {
        let [ped, ped_ref] = n.player();
        if ped == 0 {
            self.feedback("Player unavailable");
            return;
        }
        let car = call(n, Native::GetVehiclePedIsUsing, &[ped, ped_ref, 0], 2);
        let [car, car_ref] = [car[0], car[1]];
        if car == 0 {
            self.feedback("Get in a vehicle first");
            return;
        }

        let getters = [
            Native::GetVehicleEngineHealth,
            Native::GetVehicleBodyHealth,
            Native::GetVehiclePetrolTankHealth,
        ];
        let read_condition =
            || getters.map(|native| f32::from_bits(call(n, native, &[car, car_ref], 1)[0] as u32));
        let read_headlights = || {
            [
                Native::GetLeftHeadlightDamaged,
                Native::GetRightHeadlightDamaged,
            ]
            .map(|native| call(n, native, &[car, car_ref], 1)[0] != 0)
        };

        let condition_before = read_condition();
        let headlights_before = read_headlights();
        call(n, Native::SetVehicleFixed, &[car, car_ref], 0);
        const FULL_CONDITION: f32 = 1_000.0;
        for native in [
            Native::SetVehicleEngineHealth,
            Native::SetVehicleBodyHealth,
            Native::SetVehiclePetrolTankHealth,
        ] {
            call(
                n,
                native,
                &[car, car_ref, u64::from(FULL_CONDITION.to_bits())],
                0,
            );
        }
        let condition_after = read_condition();
        let headlights_after = read_headlights();
        tracing::info!(
            ?condition_before,
            ?condition_after,
            ?headlights_before,
            ?headlights_after,
            "mod menu: vehicle repair readback"
        );
        let complete = condition_after
            .iter()
            .all(|&health| health >= FULL_CONDITION)
            && headlights_after == [false, false];
        self.feedback(if complete {
            "Vehicle repaired"
        } else {
            "Vehicle repair incomplete"
        });
    }

    fn heal(&mut self, n: &Natives<'_>) {
        let [ped, ped_ref] = n.player();
        if ped == 0 {
            self.feedback("Player unavailable");
            return;
        }
        let before = call(n, Native::GetEntityHealth, &[ped, ped_ref], 1)[0] as i32;
        let maximum = call(n, Native::GetEntityMaxHealth, &[ped, ped_ref, 0], 1)[0] as i32;
        if before <= 0 || maximum <= 0 {
            self.feedback("Health unavailable");
            return;
        }
        if before < maximum {
            call(
                n,
                Native::SetEntityHealth,
                &[ped, ped_ref, maximum as u64, 0, 0, 0, 0],
                0,
            );
        }
        let after = call(n, Native::GetEntityHealth, &[ped, ped_ref], 1)[0] as i32;
        tracing::info!(before, after, maximum, "mod menu: player health readback");
        self.feedback(if after >= maximum {
            "Health full"
        } else {
            "Heal unconfirmed"
        });
    }

    fn clear_wanted(&mut self, world: &dyn World) {
        if world.player() == [0, 0] {
            self.feedback("Player unavailable");
            return;
        }
        let before = world.wanted_level();
        world.clear_wanted_level();
        let after = world.wanted_level();
        tracing::info!(before, after, "mod menu: wanted level readback");
        self.feedback(match (before, after) {
            (0, 0) => "No active wanted level",
            (_, 0) => "Wanted level cleared",
            _ => "Wanted clear unconfirmed",
        });
    }

    fn set_never_wanted(&mut self, on: bool, world: &dyn World) {
        self.never_wanted = on;
        self.never_wanted_applied = on;
        world.max_wanted_level(menu_wanted_cap(on, self.wanted_max));
        if on {
            self.keep_wanted_clear(world);
        }
        self.feedback(if on {
            "Never wanted on"
        } else {
            "Never wanted off"
        });
    }

    fn keep_wanted_clear(&self, world: &dyn World) {
        if world.wanted_level() != 0 {
            world.clear_wanted_level();
        }
    }

    fn request_save(&mut self, n: &Natives<'_>) {
        if self.saving.is_some() {
            self.feedback("Save already requested");
            return;
        }
        let enabled = n.call(Native::AutosaveEnabled, &mut Cells([0; 16]), 0, 1).0[0] != 0;
        tracing::info!(enabled, "mod menu: title autosave setting");
        let before = menu::story_saves();
        let accepted = n
            .call(Native::RequestScriptSave, &mut Cells([0; 16]), 0, 1)
            .0[0]
            != 0;
        if accepted {
            self.saving = Some((before, Instant::now()));
            self.feedback("Save requested...");
        } else {
            self.feedback("Save unavailable right now");
        }
    }

    fn poll_save(&mut self) {
        let Some((before, since)) = self.saving else {
            return;
        };
        if menu::story_saves() != before {
            self.saving = None;
            self.feedback("Story save written");
        } else if since.elapsed() >= Duration::from_secs(30) {
            self.saving = None;
            self.feedback("Save write unconfirmed");
        }
    }

    fn feedback(&mut self, status: impl Into<String>) {
        self.status = status.into();
        tracing::info!(status = %self.status, "mod menu: result");
    }

    fn teleport(&mut self, world: &dyn World, natives: Option<&Natives<'_>>, at: [f32; 3], degrees: f32) {
        // A figure noclip puts every step would fight the teleport.
        menu::set_noclip(false);
        if let Some(n) = natives {
            self.noclip_tick(n.player(), world, n);
        }
        world.start_teleport(at, degrees.to_radians());
        self.teleport = Some(Teleporting {
            to: at,
            since: 0,
            begun: false,
            find_ground: false,
            probing: 0,
            guarded: false,
        });
        self.feedback("Teleporting...");
    }

    fn to_waypoint(&mut self, world: &dyn World, n: &Natives<'_>) {
        if call(n, Native::IsWaypointActive, &[], 1)[0] & 0xFF == 0 {
            self.feedback("No waypoint set");
            return;
        }
        let r = call(n, Native::GetWaypointCoords, &[], 2);
        let (x, y, z) = (
            f32::from_bits(r[0] as u32),
            f32::from_bits((r[0] >> 32) as u32),
            f32::from_bits(r[1] as u32),
        );
        if !x.is_finite() || !y.is_finite() {
            self.feedback("Waypoint unreadable");
            return;
        }
        self.teleport_with_vehicle(world, n, [x, y, z], None, "waypoint");
    }

    fn teleport_with_vehicle(
        &mut self,
        world: &dyn World,
        n: &Natives<'_>,
        at: [f32; 3],
        fallback_z: Option<f32>,
        label: &'static str,
    ) {
        // A figure noclip puts every step would fight the teleport.
        menu::set_noclip(false);
        self.noclip_tick(n.player(), world, n);
        let ped = world.player();
        if ped == [0, 0] {
            self.feedback("Player unavailable");
            return;
        }
        let vehicle = call(n, Native::GetVehiclePedIsUsing, &[ped[0], ped[1], 0], 2);
        let vehicle = [vehicle[0], vehicle[1]];
        // A vehicle carries everyone in it.
        let moved = if vehicle != [0, 0] { vehicle } else { ped };
        // Setting coordinates from the tick can hang the title (see route/tour.rs), and a far jump into
        // unstreamed world made it stop running scripts. On foot, the engine's teleport streams the
        // destination in and puts the player down at the height it is given. A waypoint has no known
        // ground: `seek` looks for it before the player moves, so they are not seen in the air.
        if moved == ped {
            match fallback_z {
                Some(z) => self.teleport(world, Some(n), [at[0], at[1], z], 0.0),
                None => {
                    world.request_collision(at);
                    self.seeking = Some(Seeking { at, since: 0 });
                    self.feedback("Finding the ground...");
                }
            }
            return;
        }
        let mut safe = vec![ped];
        if moved != ped {
            safe.push(moved);
        }
        for &entity in &safe {
            world.invincible(entity, true);
        }
        // Damage stays off from now until 10 s after the landing, which sets the real end.
        for entity in safe {
            self.guard(entity);
        }
        let to = [at[0], at[1], waypoint_aim(at[2])];
        place(n, moved, to);
        world.freeze(moved, true);
        tracing::info!(destination = label, target = ?at, to = ?to, vehicle = moved != ped, "mod menu: teleporting");
        self.landing = Some(Landing {
            moved,
            x: at[0],
            y: at[1],
            fallback_z,
            label,
            since: 0,
            collision_ticks: 0,
        });
        self.feedback("Finding the ground...");
    }

    /// Put what was moved on the highest surface (solid ground or water surface) once collision is
    /// known, or drop it on its fallback height.
    fn land(&mut self, mut l: Landing, world: &dyn World, n: &Natives<'_>) -> Option<Landing> {
        l.since += 1;
        world.request_collision([l.x, l.y, 0.0]);
        let loaded = world.collision_loaded();
        if loaded {
            l.collision_ticks += 1;
        }
        let ground = loaded
            .then(|| crate::route::downtown::ground_z(n, l.x, l.y).ok().flatten())
            .flatten();
        let water = water_z(n, l.x, l.y);
        let ready = ground.is_some()
            || (water.is_some() && l.collision_ticks >= WATER_SETTLE_TICKS)
            || l.since >= LANDING_TICKS;
        if !ready {
            return Some(l);
        }
        match landing_surface(ground, water) {
            Some(surface @ Surface::Ground(z)) => {
                place(n, l.moved, [l.x, l.y, surface.z()]);
                tracing::info!(destination = l.label, ground = z, ticks = l.since, "mod menu: landed on ground");
                self.feedback(format!("Teleported to {}", l.label));
            }
            Some(surface @ Surface::Water(z)) => {
                place(n, l.moved, [l.x, l.y, surface.z()]);
                tracing::info!(destination = l.label, water = z, ground = ?ground, ticks = l.since, "mod menu: landed on water surface");
                self.feedback(format!("Teleported to {} (water)", l.label));
            }
            None => {
                if let Some(z) = l.fallback_z {
                    place(n, l.moved, [l.x, l.y, z + LANDING_LIFT]);
                    tracing::info!(destination = l.label, fallback = z, ticks = l.since, "mod menu: landed on fallback height");
                    self.feedback(format!("Teleported to {}", l.label));
                } else {
                    tracing::warn!(destination = l.label, ticks = l.since, "mod menu: no ground or water found; dropped");
                    self.feedback("Destination ground not found; dropped");
                }
            }
        }
        world.freeze(l.moved, false);
        if let Some((until, _)) = self.safe_until.as_mut() {
            *until = Instant::now() + SAFE_AFTER_LANDING;
        }
        None
    }

    fn poll_spawn(&mut self, n: &Natives<'_>) -> bool {
        let Some(spawn) = self.spawn.take() else {
            return false;
        };
        match spawn {
            Spawn::Looking {
                vehicle,
                since,
                mut checked,
                mut probes,
                mut last_error,
            } => {
                if since.elapsed() >= Duration::from_secs(30) {
                    tracing::warn!(
                        ?vehicle,
                        probes,
                        ?last_error,
                        "mod menu: vehicle script search timed out"
                    );
                    self.feedback("No active vehicle script");
                    return false;
                }
                let candidate = match downtown::current_program(n) {
                    Ok(program) if checked.insert(program) => {
                        probes += 1;
                        match downtown::vehicle_task_token(program) {
                            Ok(token) => Some((program, token)),
                            Err(why) => {
                                last_error = Some(why);
                                None
                            }
                        }
                    }
                    Ok(_) => None,
                    Err(why) => {
                        last_error = Some(why);
                        None
                    }
                };
                if let Some((program, token)) = candidate {
                    tracing::info!(
                        ?vehicle,
                        program = format_args!("{program:#x}"),
                        token,
                        "mod menu: creating vehicle"
                    );
                    match spawn_position(n, vehicle).and_then(|(at, heading)| {
                        downtown::spawn_vehicle(n, vehicle.key, at, heading, token)
                            .map_err(|why| why.to_string())
                    }) {
                        Ok(task) => {
                            self.spawn = Some(Spawn::Creating {
                                task,
                                thread: n.script_thread(),
                                since,
                            })
                        }
                        Err(why) => self.feedback(why),
                    }
                } else {
                    self.spawn = Some(Spawn::Looking {
                        vehicle,
                        since,
                        checked,
                        probes,
                        last_error,
                    });
                }
            }
            Spawn::Creating {
                mut task,
                thread,
                since,
            } => {
                if n.script_thread() == thread {
                    match task.poll(n) {
                        Ok(Some(_)) => self.feedback("Vehicle spawned"),
                        Err(why) => self.feedback(why.to_string()),
                        Ok(None) => {
                            self.spawn = Some(Spawn::Creating {
                                task,
                                thread,
                                since,
                            })
                        }
                    }
                } else if since.elapsed() < Duration::from_secs(60) {
                    self.spawn = Some(Spawn::Creating {
                        task,
                        thread,
                        since,
                    });
                } else {
                    self.feedback("Vehicle script ended before confirmation");
                }
            }
        }
        self.spawn.is_some()
    }

    /// A waypoint on foot: teleports straight onto its surface once that is known, or, if the ground
    /// does not load from afar, above the waypoint, for `follow` to look again once there.
    fn seek(&mut self, mut s: Seeking, world: &dyn World, n: &Natives<'_>) -> Option<Seeking> {
        s.since += 1;
        if s.since.is_multiple_of(SEEK_REQUEST_TICKS) {
            world.request_collision(s.at);
        }
        let Some(surface) = probe_surface(n, s.at[0], s.at[1], s.since, SEEK_TICKS) else {
            return Some(s);
        };
        let (z, find_ground) = match surface {
            Some(surface @ Surface::Ground(_)) => {
                tracing::info!(at = ?s.at, ?surface, ticks = s.since, "mod menu: the waypoint's ground known before the teleport");
                (surface.height(), false)
            }
            Some(Surface::Water(_)) | None => {
                let z = waypoint_aim(s.at[2]);
                tracing::info!(at = ?s.at, ?surface, aim = z, ticks = s.since, "mod menu: the waypoint's ground not loaded from afar; teleporting above it");
                (z, true)
            }
        };
        self.teleport_guarded(world, Some(n), [s.at[0], s.at[1], z], find_ground);
        None
    }

    /// A waypoint teleport: damage off from now until `SAFE_AFTER_LANDING` after it ends.
    fn teleport_guarded(&mut self, world: &dyn World, natives: Option<&Natives<'_>>, at: [f32; 3], find_ground: bool) {
        let ped = world.player();
        world.invincible(ped, true);
        self.guard(ped);
        self.teleport(world, natives, at, 0.0);
        if let Some(t) = self.teleport.as_mut() {
            t.find_ground = find_ground;
            t.guarded = true;
        }
    }

    /// Keeps damage off for `entity` until `SAFE_AFTER_LANDING` from now, adding to what is already guarded.
    fn guard(&mut self, entity: [u64; 2]) {
        let until = Instant::now() + SAFE_AFTER_LANDING;
        match self.safe_until.as_mut() {
            Some((u, list)) => {
                *u = (*u).max(until);
                if !list.contains(&entity) {
                    list.push(entity);
                }
            }
            None => self.safe_until = Some((until, vec![entity])),
        }
    }

    fn follow(
        &mut self,
        mut t: Teleporting,
        world: &dyn World,
        natives: Option<&Natives<'_>>,
    ) -> Option<Teleporting> {
        t.since += 1;
        if world.teleport_active() {
            t.begun = true;
        } else if t.begun {
            let at = world.coords(world.player());
            if t.find_ground
                && let Some(n) = natives
            {
                t.probing += 1;
                world.request_collision(t.to);
                match probe_surface(n, t.to[0], t.to[1], t.probing, GROUND_PROBE_TICKS) {
                    None => return Some(t),
                    Some(Some(surface)) => {
                        let z = surface.height();
                        if (at[2] - TELEPORT_ROOT - z).abs() > GROUND_CLOSE {
                            tracing::info!(to = ?t.to, at = ?at, ?surface, ticks = t.probing, "mod menu: the waypoint's surface found; teleporting down onto it");
                            self.teleport_guarded(world, natives, [t.to[0], t.to[1], z], false);
                            return self.teleport.take();
                        }
                    }
                    Some(None) => {
                        tracing::warn!(to = ?t.to, at = ?at, ticks = t.probing, "mod menu: no ground or water under the waypoint; falling");
                    }
                }
            }
            if t.guarded {
                // The fall, if any, starts now: damage stays off from here, not from the command.
                let ped = world.player();
                world.invincible(ped, true);
                self.guard(ped);
            }
            tracing::info!(to = ?t.to, at = ?at, ticks = t.since, "mod menu: the teleport ended");
            if (at[0] - t.to[0]).hypot(at[1] - t.to[1]) <= 15.0 {
                self.feedback("Teleported");
            } else {
                self.feedback("Teleport destination unconfirmed");
            }
            return None;
        } else if t.since >= BEGIN_TICKS {
            tracing::warn!(to = ?t.to, "mod menu: the teleport never began");
            self.feedback("Teleport did not start");
            return None;
        }
        if t.since >= TELEPORT_TICKS {
            world.stop_teleport();
            tracing::warn!(to = ?t.to, ticks = t.since, "mod menu: the teleport did not end; stopped");
            self.feedback("Teleport timed out");
            return None;
        }
        Some(t)
    }

    fn save_drive_in_menu(&mut self) {
        let on = menu::drive_in_menu();
        if on == self.drive_in_menu {
            return;
        }
        self.drive_in_menu = on;
        let text = format!("drive_in_menu {}\n", if on { "on" } else { "off" });
        let tmp = self.dir.join(".vehicle-controls.tmp");
        if let Err(why) = std::fs::write(&tmp, text).and_then(|()| std::fs::rename(&tmp, self.dir.join(SETTINGS_FILE))) {
            tracing::warn!(%why, "mod menu: drive setting was not saved");
        }
    }

    fn write_status(&self, world: &dyn World) {
        let at = world.coords(world.player());
        let (hours, minutes) = world.clock();
        let text = format!(
            "{:.2} {:.2} {:.2} {hours} {minutes} {} {} {}\n",
            at[0],
            at[1],
            at[2] - 1.03,
            u8::from(self.teleport.is_some()),
            u8::from(self.god),
            u8::from(self.never_wanted)
        );
        let tmp = self.dir.join(".status.tmp");
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, self.dir.join("status.txt"));
        }
    }
}

enum Spawn {
    Looking {
        vehicle: &'static Vehicle,
        since: Instant,
        checked: HashSet<u64>,
        probes: usize,
        last_error: Option<downtown::RouteError>,
    },
    Creating {
        task: downtown::Spawning,
        thread: usize,
        since: Instant,
    },
}

fn call(n: &Natives<'_>, native: Native, args: &[u64], returns: usize) -> [u64; 16] {
    let mut cells = Cells([0; 16]);
    cells.0[..args.len()].copy_from_slice(args);
    n.call(native, &mut cells, args.len(), returns).0
}

fn current_weather(n: &Natives<'_>) -> Option<usize> {
    let current = n.call(Native::GetWeather, &mut Cells([0; 16]), 0, 1).0[0] as u32;
    WEATHERS.iter().position(|&(_, name)| hash(name) == current)
}

fn place(n: &Natives<'_>, entity: [u64; 2], at: [f32; 3]) {
    let v = crate::route::tour::vector(at);
    call(n, Native::SetEntityCoordsNoOffset, &[entity[0], entity[1], v[0], v[1], 0, 0, 0, 0], 0);
}

fn water_z(n: &Natives<'_>, x: f32, y: f32) -> Option<f32> {
    let mut best: Option<f32> = None;
    for probe_z in WATER_PROBES {
        let mut water = f32::NAN;
        let mut args = Cells([0; 16]);
        args.0[0] = u64::from(x.to_bits()) | (u64::from(y.to_bits()) << 32);
        args.0[1] = u64::from(probe_z.to_bits());
        args.0[2] = (&mut water as *mut f32) as u64;
        if n.call(Native::GetWaterHeight, &mut args, 3, 1).0[0] & 0xFF != 0
            && water.is_finite()
            && water > -500.0
        {
            best = Some(best.map_or(water, |b| b.max(water)));
        }
    }
    best
}

fn destination_label(destination: Destination) -> &'static str {
    match destination {
        Destination::Waypoint => "waypoint",
        Destination::Airport => "Airport",
        Destination::Beach => "Beach",
        Destination::Downtown => "Downtown",
        Destination::GolfIsland => "Golf Island",
    }
}

fn destination_coords(destination: Destination) -> [f32; 3] {
    match destination {
        Destination::Waypoint => unreachable!("the waypoint has no fixed place; `to_waypoint` takes it"),
        Destination::Airport => [-2860.3, -273.3, 5.0],
        Destination::Beach => [2201.70, 1547.74, 2.58],
        Destination::Downtown => [-652.87, -182.82, 2.39],
        Destination::GolfIsland => [723.04, 2385.31, 6.41],
    }
}

fn spawn_position(n: &Natives<'_>, vehicle: &Vehicle) -> Result<([f32; 3], f32), String> {
    let ped = n.player();
    let [x, y, z] = n.coords(ped);
    let mut args = Cells([0; 16]);
    args.0[..2].copy_from_slice(&ped);
    let heading = f32::from_bits(n.call(Native::GetHeading, &mut args, 2, 1).0[0] as u32);
    if ![x, y, z, heading].iter().all(|v| v.is_finite()) {
        return Err("Vehicle spawn point unavailable".into());
    }
    let distance = match vehicle.category {
        VehicleCategory::Helicopters | VehicleCategory::Planes => 15.0,
        VehicleCategory::Boats => 8.0,
        _ => 6.0,
    };
    let (sin, cos) = heading.sin_cos();
    let mut at = [x - sin * distance, y + cos * distance, z];
    if vehicle.category == VehicleCategory::Boats {
        let mut water = f32::NAN;
        args.0[0] = u64::from(at[0].to_bits()) | (u64::from(at[1].to_bits()) << 32);
        args.0[1] = u64::from((z + 2.0).to_bits());
        args.0[2] = (&mut water as *mut f32) as u64;
        if n.call(Native::GetWaterHeight, &mut args, 3, 1).0[0] == 0 || !water.is_finite() {
            return Err("Face nearby water to spawn a boat".into());
        }
        at[2] = water + 0.3;
    }
    Ok((at, heading))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drive_in_menu_is_on_only_when_the_settings_file_says_so() {
        let cases = [
            ("on", "drive_in_menu on\n", true),
            ("off", "drive_in_menu off\n", false),
            ("empty", "", false),
            ("other lines around it", "x 1\ndrive_in_menu on\n", true),
            ("unknown value", "drive_in_menu yes\n", false),
        ];
        for (name, text, want) in cases {
            assert_eq!(drive_in_menu_in(text), want, "{name}");
        }
    }

    #[test]
    fn landing_protection_tracks_each_entity_and_refreshes_repeated_releases() {
        let now = Instant::now();
        let ped = [1, 2];
        let car = [3, 4];
        let later = now + Duration::from_secs(2);
        let mut protection = FallProtection::default();
        protection.protect(ped, now);
        protection.protect(car, now);
        protection.protect(ped, later);

        let mut released = Vec::new();
        protection.expire(now + NOCLIP_GUARD_TIME, |entity| released.push(entity));
        assert_eq!(released, [car]);
        assert!(protection.contains(ped));
        assert!(!protection.contains(car));

        protection.expire(later + NOCLIP_GUARD_TIME, |entity| released.push(entity));
        protection.expire(later + NOCLIP_GUARD_TIME, |entity| released.push(entity));
        assert_eq!(released, [car, ped]);
        assert!(!protection.contains(ped));
    }

    #[test]
    fn the_waypoint_aim_is_above_its_height_or_above_the_roofs() {
        assert_eq!(waypoint_aim(12.0), 32.0);
        assert_eq!(waypoint_aim(0.0), 300.0);
        assert_eq!(waypoint_aim(f32::NAN), 300.0);
    }

    #[test]
    fn landing_surface_picks_water_over_submerged_seabed_and_ground_over_bridges() {
        let cases = [
            ("dry land", Some(12.0), None, Some(Surface::Ground(12.0))),
            ("bridge over ocean", Some(18.0), Some(0.0), Some(Surface::Ground(18.0))),
            ("shoreline equal height", Some(0.0), Some(0.0), Some(Surface::Ground(0.0))),
            ("shallow water with seabed", Some(-8.0), Some(0.0), Some(Surface::Water(0.0))),
            ("elevated lake over bed", Some(12.0), Some(18.0), Some(Surface::Water(18.0))),
            ("open ocean without ground", None, Some(0.0), Some(Surface::Water(0.0))),
            ("unloaded area", None, None, None),
        ];
        for (name, ground, water, want) in cases {
            assert_eq!(landing_surface(ground, water), want, "case {name}");
        }
    }

    #[test]
    fn never_wanted_restores_zero_and_otherwise_keeps_the_player_cap() {
        let cases = [
            ("never wanted overrides a custom cap", true, 3, 0),
            ("never wanted overrides the default cap", true, DEFAULT_MAX_WANTED, 0),
            ("custom cap survives", false, 3, 3),
            ("default cap survives", false, DEFAULT_MAX_WANTED, DEFAULT_MAX_WANTED),
        ];
        for (name, never_wanted, wanted_max, want) in cases {
            assert_eq!(menu_wanted_cap(never_wanted, wanted_max), want, "case {name}");
        }
    }

    #[test]
    fn cash_commands_default_to_smallest_step_and_validate_amounts() {
        assert!(matches!(parse("add_cash"), Ok(Some(Command::AddCash(1_000)))));
        assert!(matches!(parse("add_cash 1000000"), Ok(Some(Command::AddCash(1_000_000)))));
        assert!(matches!(parse("remove_cash"), Ok(Some(Command::RemoveCash(1_000)))));
        assert!(matches!(parse("remove_cash 25000"), Ok(Some(Command::RemoveCash(25_000)))));
        assert!(parse("add_cash 0").is_err());
        assert!(parse("remove_cash -5").is_err());
        assert!(parse("remove_cash abc").is_err());
    }
}
