pub mod ask;
pub mod pick;
mod bindings;
mod captures;
mod controls;
mod benchmark;
mod details;
mod experiments;
mod logs;
mod mods;
pub(crate) use mods::keep_one_kerosene;
#[cfg(test)]
pub(crate) use mods::kerosene_test_library;
mod neural;
mod notices;
mod optimizer;
mod photos;
mod priority;
mod privacy;
mod reports;
mod replay;
mod transfer;
pub(crate) mod preferences;
pub(crate) mod shaders;
mod space;
mod updates;
mod view;
mod welcome;

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use pengvin_core::config::Source;
use pengvin_gpu::console::Console;
use pengvin_gui::slint::winit_030::{EventResult, WinitWindowAccessor, winit};
use pengvin_gui::slint::{self, CloseRequestResponse, ComponentHandle, Model, ModelRc, VecModel};
use pengvin_gui::{
    Activity as Shown, App as Ui, AppWindow, BenchmarkRunItem, BenchmarkSummary, Component, FrameBand, Ink, LogItem, Page, RunFact,
    RunScene, RunStat, SettingItem, StepState, Theme, locale::{self, en}, Locale,
};

use crate::benchmark::cli::Mode as BenchmarkMode;
use crate::graphics_ui;
use crate::install::{self, Channel, Updated};
use crate::pengvin_menu::shared;
use crate::run::failure::Failure;
use crate::run::{self, Asked, Event, Phase, Reporter, Said, Stage, child};
use crate::settings;
use crate::setup::{self, Step};
use logs::Output;
use notices::{Check, Notices};
use pengvin_game::graphics_settings::Preset;
use preferences::Preferences;
use pengvin_gpu::vk::context::{Adapter, parse_gpu};
use view::{Snapshot, s, short, strings};

const FLUXER_URL: &str = "https://fluxer.gg/eP3RLDyP";

#[derive(clap::Args)]
pub struct Args {
    /// Open on this [profile.NAME] of the config file.
    #[arg(short, long, value_name = "NAME")]
    profile: Option<String>,
    /// Read and write another config file than ~/.config/PengVIn/config.toml, for play and setup too.
    #[arg(long, value_name = "FILE")]
    config: Option<PathBuf>,
    #[arg(long, hide = true, value_name = "DIR")]
    screenshot: Option<PathBuf>,
    #[arg(long, hide = true, value_name = "NAME")]
    group: Option<String>,
    #[arg(long, hide = true)]
    report_opened: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Activity {
    Idle,
    Playing,
    SettingUp(Step),
    Removing(Step),
    Updating,
    Benchmarking(BenchmarkMode),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Opened {
    None,
    Live,
    File(PathBuf),
}

enum Done {
    Played,
    SetUp(Step, Result<(), Failure>),
    Removed(Step, Result<(), Failure>),
    Updated(Result<Updated, Failure>),
    Benchmarked(Result<ExitCode, String>),
    Tuned(Box<optimizer::Outcome>),
    Panicked,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FailedAction {
    Setup,
    Remove,
}

enum Confirmation {
    Preset(Option<String>, Vec<(&'static str, toml::Value)>),
    Discard(u64),
    DeleteBenchmark(PathBuf, String),
}

struct State {
    /// The graphics card warning closed for this session only.
    card_hidden: Option<String>,
    /// The config file the window reads and writes; None is the usual one.
    config: Option<PathBuf>,
    profile: Option<String>,
    snapshot: Option<Snapshot>,
    reading: u64,
    activity: Activity,
    /// The step the job is at, in English for its error report: the window shows it translated.
    stage: String,
    watch: Option<child::Watch>,
    job_id: u64,
    /// The monitors plugged in, each with its refresh rate in Hz.
    monitors: Vec<(String, Option<u32>)>,
    /// Each monitor's size in pixels, in the order of `monitors`.
    monitor_sizes: Vec<Option<(u32, u32)>>,
    /// The first run's picks, held until Finish.
    welcome: Option<welcome::Welcome>,
    /// True only on the very first startup; false after `welcome_if_new()` runs once (or is skipped).
    first_run: bool,
    /// Friendly EDID display names keyed by connector port (`DP-1` -> `AW3423DWF`).
    monitor_names: std::collections::HashMap<String, String>,
    /// Quick-settings edits buffered in memory until 5 seconds after the last click (or launch/exit).
    pending_quick: std::collections::BTreeMap<&'static str, Option<toml::Value>>,
    quick_write_token: u64,
    /// Counts settings writes, so a burst of them reads the file back once, after the last.
    settle_token: u64,
    history_loading: bool,
    history_pending: bool,
    benchmark_report: Option<String>,
    /// Whether that report has FPS results.
    benchmark_measured: bool,
    output: Output,
    progress: f32,
    shaders: shaders::Preparation,
    failed: Option<(Step, FailedAction, Failure)>,
    group: String,
    diagnostics: bool,
    /// The Settings search; while it holds a word, Settings lists the matching rows of every group.
    query: String,
    /// The layer (the file or a profile) whose rows the Settings model holds.
    listed: Option<Source>,
    /// Incremented on write error so SettingRow clears its flipped/pick state.
    settings_reset: u64,
    files: Vec<logs::File>,
    opened: Opened,
    log_search: Arc<AtomicBool>,
    level: usize,
    /// The log, search and level the Logs page last showed: new text for the same three is that log growing.
    log_view: Option<(Opened, String, usize)>,
    notices: Notices,
    preferences: Preferences,
    neural: Option<Arc<neural::Check>>,
    /// The cards Play can run on, best first, and the one picked.
    gpus: Vec<Adapter>,
    gpu: usize,
    closing: bool,
    confirming: Option<Confirmation>,
    achievements_filter: i32,
    revealed_achievements: std::collections::HashSet<String>,
    /// Achievement icons by file, decoded once off the window's thread; None for a file that would not decode.
    achievement_icons: std::collections::HashMap<String, Option<slint::Image>>,
    photos: photos::Photos,
    /// Icons are being decoded: the list fills in as they arrive.
    icons_loading: bool,
    space: space::Space,
}

#[derive(Default)]
struct Feed {
    said: Mutex<Vec<Said>>,
    pending: AtomicBool,
}

struct App {
    ui: AppWindow,
    state: RefCell<State>,
    feed: Arc<Feed>,
    update_timer: slint::Timer,
    experiment_timer: slint::Timer,
    popup_timer: slint::Timer,
    christmas_timer: slint::Timer,
    experiment_shaders: std::cell::RefCell<shaders::Preparation>,
    experiments: RefCell<Option<Arc<experiments::Session>>>,
    studio_data: RefCell<experiments::Studio>,
    settings: Rc<VecModel<SettingItem>>,
    bindings: RefCell<Option<bindings::Editor>>,
    capture: RefCell<Option<Arc<crate::light::Capture>>>,
    replay: RefCell<replay::Session>,
    mods: RefCell<mods::Shelf>,
    transfer: RefCell<Option<transfer::Dialog>>,
    optimizer: RefCell<Option<optimizer::Dialog>>,
    desk: RefCell<reports::Desk>,
}

thread_local! {
    static APP: RefCell<Option<Rc<App>>> = const { RefCell::new(None) };
}

/// A card as the picker names it: the model without its maker or driver. An integrated card's Vulkan name is often
/// the processor's, so it takes the PCI database's name for it instead ("Radeon 610M"), else "Integrated graphics".

/// Updates the rows in place: a row whose key stays keeps its element, others are dropped or inserted where they
/// belong.
fn patch_rows(model: &VecModel<SettingItem>, items: Vec<SettingItem>) {
    let keys: std::collections::HashSet<slint::SharedString> = items.iter().map(|item| item.key.clone()).collect();
    let mut row = 0;
    for item in items {
        while model.row_data(row).is_some_and(|old| !keys.contains(&old.key)) {
            model.remove(row);
        }
        if model.row_data(row).is_some_and(|old| old.key == item.key) {
            model.set_row_data(row, item);
        } else {
            model.insert(row, item);
        }
        row += 1;
    }
    while model.row_count() > row {
        model.remove(row);
    }
}

fn gpu_label(card: &Adapter, pci_ids: Option<&str>) -> String {
    if card.integrated {
        return pci_ids
            .and_then(|ids| pci_name(ids, card.vendor, card.device))
            .unwrap_or_else(|| en("Integrated graphics").to_owned());
    }
    let name = card.name.split(" (").next().unwrap_or(&card.name);
    ["AMD Radeon ", "NVIDIA GeForce ", "NVIDIA ", "AMD ", "Intel(R) ", "Intel "]
        .iter()
        .find_map(|maker| name.strip_prefix(maker))
        .unwrap_or(name)
        .to_owned()
}

/// A device's name in pci.ids: its marketing name in brackets when there is one ("Granite Ridge [Radeon 610M]").
fn pci_name(ids: &str, vendor: u32, device: u32) -> Option<String> {
    let (vendor, device) = (format!("{vendor:04x} "), format!("\t{device:04x} "));
    let mut lines = ids.lines().skip_while(|line| !line.starts_with(&vendor)).skip(1);
    let line = lines.by_ref().take_while(|line| line.starts_with('\t') || line.starts_with('#')).find(|line| line.starts_with(&device))?;
    let name = line[device.len()..].trim();
    let name = name.split_once('[').and_then(|(_, rest)| rest.split_once(']')).map_or(name, |(inside, _)| inside);
    Some(name.to_owned()).filter(|name| !name.is_empty())
}

/// Decodes achievement icons on a thread, a batch at a time, so the window opens at once and the icons fill in.
fn load_icons(paths: Vec<String>) {
    std::thread::spawn(move || {
        for batch in paths.chunks(12) {
            let decoded: Vec<(String, Option<slint::SharedPixelBuffer<slint::Rgba8Pixel>>)> = batch
                .iter()
                .map(|path| {
                    let pixels = image::open(path).ok().map(|img| {
                        let img = img.thumbnail(128, 128).into_rgba8();
                        slint::SharedPixelBuffer::clone_from_slice(img.as_raw(), img.width(), img.height())
                    });
                    (path.clone(), pixels)
                })
                .collect();
            post(move |app| {
                app.state
                    .borrow_mut()
                    .achievement_icons
                    .extend(decoded.into_iter().map(|(path, pixels)| (path, pixels.map(slint::Image::from_rgba8))));
                app.fill_achievements();
            });
        }
        // Icons the list gained while these loaded start loading now.
        post(|app| {
            app.state.borrow_mut().icons_loading = false;
            app.fill_achievements();
        });
    });
}

fn post(work: impl FnOnce(&App) + Send + 'static) {
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(app) = APP.with(|app| app.borrow().clone()) {
            work(&app);
        }
    });
}

fn work(job: impl FnOnce() -> Done + Send + 'static) {
    std::thread::spawn(move || {
        let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job)).unwrap_or(Done::Panicked);
        let (stopped, signalled) = (child::stopped(), child::signalled());
        post(move |app| app.finished(done, stopped, signalled));
    });
}

fn reporter(feed: &Arc<Feed>) -> Reporter {
    let feed = feed.clone();
    Reporter::to(move |said| {
        feed.said.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).push(said);
        if !feed.pending.swap(true, Ordering::SeqCst) {
            post(App::drain);
        }
    })
}

fn open(path: &str) {
    let _ = std::process::Command::new("xdg-open")
        .arg(path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

/// The in-game screen's one-decimal frame rate, or the page's placeholder.
fn fps_value(value: Option<f64>) -> String {
    value.map_or_else(|| details::NOT_RECORDED.into(), |value| format!("{value:.1}"))
}

fn frame_value(value: Option<f64>) -> String {
    value.map_or_else(|| details::NOT_RECORDED.into(), |value| format!("{value:.1} ms"))
}

impl State {
    fn editable(&self) -> Option<&Snapshot> {
        self.snapshot.as_ref().filter(|snapshot| self.activity == Activity::Idle && snapshot.profile == self.profile)
    }

    fn monitor(&self) -> Option<&str> {
        let loaded = self.snapshot.as_ref()?.loaded.as_ref().ok()?;
        match self.pending_quick.get("display.monitor") {
            Some(Some(value)) => value.as_str(),
            Some(None) => loaded.inherited_monitor.as_deref(),
            None => loaded.resolved.settings.display.monitor.as_ref().map(|m| m.as_str()),
        }
    }

    fn quick_edits(&self) -> Vec<(&'static str, Option<&toml::Value>)> {
        self.pending_quick.iter().map(|(&key, value)| (key, value.as_ref())).collect()
    }
}

fn setup_asked(file: Option<PathBuf>, profile: Option<String>, gpu: Option<(u32, u32)>) -> Result<Asked, Failure> {
    let flags = gpu.into_iter().map(run::gpu_flag).collect::<Result<Vec<_>, _>>()?;
    Ok(Asked { file, profile, flags })
}

impl App {
    fn app(&self) -> Ui<'_> {
        self.ui.global::<Ui>()
    }

    /// The card notice on screen as one English sentence, as a dismissal remembers it.
    fn card_said(&self) -> String {
        let app = self.app();
        locale::fill(&locale::fill(&app.get_card_warning(), "lanes", &app.get_card_lanes()), "max", &app.get_card_lanes_max())
    }

    fn picked_gpu(state: &State) -> Option<(u32, u32)> {
        let index = state.welcome.as_ref().map_or(state.gpu, |welcome| welcome.gpu);
        state.gpus.get(index).map(|card| (card.vendor, card.device))
    }

    fn refresh(&self) {
        let (id, config, profile, gpu) = {
            let mut state = self.state.borrow_mut();
            state.reading += 1;
            if state.snapshot.as_ref().is_some_and(|snapshot| snapshot.profile != state.profile) {
                state.failed = None;
                self.app().set_switching_profile(true);
            }
            (state.reading, state.config.clone(), state.profile.clone(), Self::picked_gpu(&state))
        };
        std::thread::spawn(move || {
            let snapshot = Snapshot::read_for(config.as_deref(), profile, gpu);
            post(move |app| app.loaded(id, snapshot));
        });
        self.read_monitors();
        self.read_priority();
    }

    /// Asks the event loop for the monitors. The window's own list is wrong on Wayland: it holds every monitor
    /// plugged in at the start twice, and keeps one of the two after the monitor is unplugged.
    fn read_monitors(&self) {
        let _ = slint::winit_030::invoke_from_active_event_loop(|event_loop| {
            let (monitors, sizes): (Vec<_>, Vec<_>) = event_loop
                .available_monitors()
                .filter_map(|monitor| {
                    let name = monitor.name().filter(|name| !name.is_empty())?;
                    let hz = monitor.refresh_rate_millihertz().map(|mhz| (mhz + 500) / 1000).filter(|&hz| hz > 0);
                    let size = monitor.size();
                    Some(((name, hz), Some((size.width, size.height)).filter(|&(width, height)| width > 0 && height > 0)))
                })
                .unzip();
            if let Some(app) = APP.with(|app| app.borrow().clone()) {
                app.state.borrow_mut().monitor_sizes = sizes;
                app.show_monitors(monitors, pengvin_linux::drm::connector_display_names);
            }
        });
    }

    fn show_monitors(
        &self,
        monitors: Vec<(String, Option<u32>)>,
        names: impl FnOnce() -> std::collections::HashMap<String, String>,
    ) {
        if self.state.borrow().monitors == monitors {
            // Still refresh welcome if it's active, since monitor list affects its resolution options.
            if self.state.borrow().welcome.is_some() {
                self.fill_welcome();
            }
            return;
        }
        let names = names();
        {
            let mut state = self.state.borrow_mut();
            state.monitors = monitors;
            state.monitor_names = names;
        }
        self.fill_quick_monitors();
        self.fill_settings();
        if self.state.borrow().welcome.is_some() {
            self.fill_welcome();
        }
    }

    fn monitor_labels(monitors: &[(String, Option<u32>)], names: &std::collections::HashMap<String, String>) -> Vec<String> {
        let mut counts = std::collections::HashMap::<&str, usize>::new();
        let raw: Vec<&str> = monitors
            .iter()
            .map(|(port, _)| names.get(port).map_or(port.as_str(), String::as_str))
            .collect();
        for name in &raw {
            *counts.entry(name).or_insert(0) += 1;
        }
        monitors
            .iter()
            .zip(raw)
            .map(|((port, _), name)| {
                if counts.get(name).copied().unwrap_or(0) > 1 && name != port {
                    format!("{name} ({port})")
                } else {
                    name.to_owned()
                }
            })
            .collect()
    }

    fn fill_quick_monitors(&self) {
        let state = self.state.borrow();
        let selected = state.monitor();
        let labels = Self::monitor_labels(&state.monitors, &state.monitor_names);
        let mut names: Vec<String> = std::iter::once(en("Automatic").to_owned())
            .chain(labels)
            .collect();
        let index = match selected {
            None => 0,
            Some(chosen) => {
                if let Some(pos) = state.monitors.iter().position(|(name, _)| name == chosen) {
                    pos + 1
                } else {
                    let display = state.monitor_names.get(chosen).map_or(chosen, String::as_str);
                    names.push(display.to_owned());
                    names.len() - 1
                }
            }
        };
        let app = self.app();
        app.set_monitors(strings(names));
        app.set_monitor(i32::try_from(index).unwrap_or(0));
    }

    fn loaded(&self, id: u64, snapshot: Snapshot) {
        {
            let mut state = self.state.borrow_mut();
            if id != state.reading {
                return;
            }
            state.snapshot = Some(snapshot);
        }
        self.fill();
        self.fill_mods(None);
        self.fill_photos(false);
        self.show_draft();
        self.welcome_if_new();
    }

    fn fill(&self) {
        let app = self.app();
        // The notice and Requirements judge the card Play will use, which Home's picker can change from the one the
        // settings name.
        let picked = { let state = self.state.borrow(); state.gpus.get(state.gpu).map(|card| (card.vendor, card.device)) };
        if let Some(card) = picked {
            let bus = crate::run::bus::Bus::chosen(&crate::run::driver::gpus(), Some(card));
            if let Some(loaded) = self.state.borrow_mut().snapshot.as_mut().and_then(|snapshot| snapshot.loaded.as_mut().ok()) {
                loaded.bus = bus;
            }
        }
        {
            let state = self.state.borrow();
            let Some(snapshot) = &state.snapshot else { return };
            let profile = snapshot.profile.as_deref();
            app.set_profile(s(profile.unwrap_or("default")));
            app.set_switching_profile(false);
            app.set_default_profile(profile.is_none());
            app.set_config_shown(s(short(&snapshot.file())));
            app.set_config_path(s(snapshot.file().to_string_lossy()));
            app.set_config_exists(snapshot.file().is_file());
            let error = snapshot.loaded.as_ref().err().map_or("", Failure::message);
            let detail = error.strip_prefix(&format!("{}: ", snapshot.file().display())).unwrap_or(error);
            app.set_config_error(s(detail));
            app.set_repair_key(s(snapshot.repair.as_ref().map_or("", |(key, _)| key)));
            app.set_profiles(view::model(view::profiles(snapshot)));
            let check_items = view::checks(snapshot);
            let is_ready = snapshot.loaded.as_ref().is_ok_and(|loaded| loaded.plan.is_ok());
            app.set_checks_mark(view::checks_mark(&check_items, is_ready));
            app.set_checks(view::model(check_items));
            app.set_performance_history(snapshot.loaded.as_ref().is_ok_and(|l| l.resolved.settings.run.performance_history));
            pengvin_linux::input::icons::set(snapshot.loaded.as_ref().map_or(Default::default(), |l| {
                l.resolved.settings.input.controller_icons.icons()
            }));
            app.set_ready(is_ready);
            let console = state.pending_quick.get("title.console")
                .and_then(|v| v.as_ref()?.clone().try_into::<Console>().ok())
                .or_else(|| snapshot.loaded.as_ref().ok().map(|l| l.resolved.settings.title.console))
                .unwrap_or_default();
            app.set_console_mode(i32::from(console == Console::SeriesX));
            app.set_headline(s(view::headline(snapshot)));
            let notice = view::card_warning(snapshot);
            let lanes = snapshot.loaded.as_ref().ok().and_then(|loaded| loaded.bus.as_ref()).map(view::card_lanes).unwrap_or_default();
            app.set_card_link(s(lanes.link));
            app.set_card_cause(s(lanes.cause));
            app.set_card_cause_value(s(lanes.cause_value));
            app.set_card_plenty(lanes.plenty);
            let said = notice.said();
            let shown = state.preferences.card_dismissed() != Some(said.as_str()) && state.card_hidden.as_deref() != Some(said.as_str());
            app.set_card_warning(s(if shown { notice.warning } else { "" }));
            app.set_card_lanes(s(notice.lanes));
            app.set_card_lanes_max(s(notice.max));
            app.set_card_fix(s(notice.fix));
            app.set_caption(s(view::caption(snapshot)));
            let last = snapshot.loaded.as_ref().ok().and_then(|loaded| loaded.last.as_ref());
            app.set_has_last(last.is_some());
            if let Some(last) = last {
                let last = view::last(last);
                app.set_last_started(s(last.started));
                app.set_last_detail(s(last.outcome));
                app.set_last_detail_value(s(last.outcome_value));
                app.set_last_profile(s(last.profile));
                app.set_last_bad(last.bad);
            }
            let (played, count) = view::played(snapshot.played.seconds);
            app.set_play_time(s(played));
            app.set_play_time_value(s(count));
            app.set_last_played(s(view::played_last(snapshot.played.last, crate::run::clock::now(), crate::run::clock::date)));
            app.set_places(view::model(view::places(snapshot)));
            app.set_overrides(view::model(view::overrides(snapshot)));
            app.set_settings_place(s(view::settings_place(snapshot)));
            app.set_has_install(snapshot.installed.is_some());
            app.set_has_shortcut(install::has_shortcut());
            app.set_installed(s(snapshot.installed.as_ref().map_or("", |installed| installed.commit.as_str())));
            app.set_on_unstable(snapshot.installed.as_ref().is_some_and(|installed| installed.channel == Channel::Unstable));
            app.set_running(s(en("Running build {build}")));
            app.set_running_value(s(view::running()));
            app.set_restart_offered(snapshot.installed.is_some() && !snapshot.runs_installed);
        }
        self.fill_quick_monitors();
        self.fill_steps();
        self.fill_settings();
        self.fill_logs();
        self.fill_benchmarks();
        self.fill_notices();
        self.fill_achievements();
    }

    fn reload_achievements(&self) {
        let profile = self.state.borrow().profile.clone();
        let fresh = pengvin_win32::achievements::list_for_profile(profile.as_deref());
        if let Some(snapshot) = self.state.borrow_mut().snapshot.as_mut() {
            snapshot.achievements = fresh;
        }
        self.fill_achievements();
    }

    fn fill_achievements(&self) {
        let state = self.state.borrow();
        let items = state
            .snapshot
            .as_ref()
            .map(|snap| snap.achievements.as_slice())
            .unwrap_or(&[]);
        let summary = pengvin_win32::achievements::summary_of(items);
        let pct = summary.percent();
        let ratio = if summary.total == 0 {
            0.0
        } else {
            summary.unlocked as f32 / summary.total as f32
        };
        let app = self.app();
        app.set_achievements_populated(pengvin_win32::achievements::is_catalog_populated());
        app.set_achievements_count(s(format!("{} / {}", summary.unlocked, summary.total)));
        let detail = worded(
            &self.ui,
            en("{unlocked} of {total} unlocked · {score} / {max} G ({percent}%)"),
            &[
                ("unlocked", &summary.unlocked.to_string()),
                ("total", &summary.total.to_string()),
                ("score", &summary.gamerscore_unlocked.to_string()),
                ("max", &summary.gamerscore_total.to_string()),
                ("percent", &pct.to_string()),
            ],
        );
        app.set_achievements_detail(s(detail));
        app.set_achievements_ratio(ratio);
        app.set_achievements_filter(state.achievements_filter);

        let filter = state.achievements_filter;
        let mut platinum: Option<pengvin_gui::AchievementItem> = None;
        let mut unlocked_rows = Vec::new();
        let mut locked_rows = Vec::new();
        let mut hidden_rows = Vec::new();
        for a in items {
            let matches_filter = match filter {
                1 => a.unlocked,
                2 => !a.unlocked,
                _ => true,
            };
            if !matches_filter {
                continue;
            }
            let (has_icon, icon) = a
                .icon
                .as_deref()
                .and_then(|p| state.achievement_icons.get(p).cloned().flatten())
                .map_or_else(|| (false, slint::Image::default()), |img| (true, img));
            let revealed = state.revealed_achievements.contains(&a.id);
            let item = pengvin_gui::AchievementItem {
                id: s(&a.id),
                name: s(&a.name),
                description: s(if a.unlocked || !a.hidden || revealed {
                    &a.description
                } else {
                    &a.locked_description
                }),
                gamerscore: a.gamerscore as i32,
                unlocked: a.unlocked,
                unlocked_at: s(pengvin_win32::achievements::format_timestamp(a.unlocked_at)),
                progress: a.progress as i32,
                hidden: a.hidden,
                revealed,
                has_icon,
                icon,
            };
            if a.gamerscore == 0 && platinum.is_none() {
                platinum = Some(item);
            } else if a.unlocked {
                unlocked_rows.push(item);
            } else if a.hidden {
                hidden_rows.push(item);
            } else {
                locked_rows.push(item);
            }
        }
        match platinum {
            Some(item) => {
                app.set_has_platinum(true);
                app.set_platinum_achievement(item);
            }
            None => {
                app.set_has_platinum(false);
                app.set_platinum_achievement(pengvin_gui::AchievementItem::default());
            }
        }
        app.set_unlocked_achievements(view::model(unlocked_rows));
        app.set_locked_achievements(view::model(locked_rows));
        app.set_hidden_achievements(view::model(hidden_rows));
        let missing: Vec<String> = items
            .iter()
            .filter_map(|a| a.icon.clone())
            .filter(|path| !state.achievement_icons.contains_key(path))
            .collect();
        drop(state);
        if !missing.is_empty() && !self.state.borrow().icons_loading {
            self.state.borrow_mut().icons_loading = true;
            load_icons(missing);
        }
    }

    fn fill_steps(&self) {
        let state = self.state.borrow();
        let Some(Ok(loaded)) = state.snapshot.as_ref().map(|snapshot| &snapshot.loaded) else {
            self.app().set_steps_installed(0);
            return self.app().set_steps(view::model(Vec::new()));
        };
        let show_neural = loaded.neural_installed || neural::candidate(loaded, state.gpus.get(state.gpu));
        let mut steps = Vec::new();
        for status in loaded.components.iter().filter(|status| status.step != Step::Dlssnr || show_neural) {
            let mut step = view::step(status);
            if state.activity == Activity::SettingUp(status.step) || state.activity == Activity::Removing(status.step) {
                step.state = StepState::Running;
                let (words, size, rate) = view::step_job(&self.app().get_job());
                step.meta = s(&words);
                step.size = s(&size);
                step.rate = s(&rate);
                step.progress = state.progress;
            } else if let Some((_, action, why)) = state.failed.as_ref().filter(|(failed, _, _)| *failed == status.step) {
                match action {
                    FailedAction::Setup => view::setup_failure(&mut step, why),
                    FailedAction::Remove => view::remove_failure(&mut step, why),
                }
            }
            steps.push(step);
        }
        let installed = steps.iter().filter(|step| step.state == StepState::Done).count();
        self.app().set_steps_installed(installed as i32);
        self.app().set_steps(view::model(steps));
    }

    fn fill_settings(&self) {
        let app = self.app();
        let mut state = self.state.borrow_mut();
        let state = &mut *state;
        let Some(snapshot) = &state.snapshot else { return };
        let groups = snapshot.groups(state.diagnostics);
        let group = if groups.contains(&state.group.as_str()) {
            state.group.clone()
        } else {
            groups.first().copied().unwrap_or_default().to_owned()
        };
        let own = snapshot.own();
        // Offered only where it changes a value; it still removes every key the group sets.
        app.set_group_reset(snapshot.loaded.as_ref().is_ok_and(|loaded| {
            snapshot.reset(&group).iter().any(|key| loaded.resettable.contains(key))
        }));
        let diagnostics = state.diagnostics;
        let (neural_visible, neural_issue) = snapshot.loaded.as_ref().map_or((false, None), |loaded| {
            neural::Check::status(&mut state.neural, loaded, state.gpus.get(state.gpu))
        });
        let entries = snapshot.loaded.iter().flat_map(|loaded| {
            let show_neural = neural_visible || loaded.resolved.settings.display.neural_rendering
                || loaded.resettable.contains(shared::NEURAL_RENDERING);
            loaded.entries.iter().filter(move |entry| match entry.key.as_str() {
                shared::NEURAL_RENDERING => show_neural,
                key if key.starts_with("display.neural_") => neural_visible && neural_issue.is_none(),
                _ => true,
            })
        }).filter(|entry| diagnostics || !entry.diagnostic);
        let monitors = state.monitors.clone();
        let current_monitor = self.ui.window().with_winit_window(|window| {
            window.current_monitor().and_then(|monitor| monitor.name()).filter(|name| !name.is_empty())
        }).flatten();
        let selected_monitor = state.monitor();
        let vsync_advice = shared::VsyncAdvice::from_context(shared::launcher_vsync_context(
            snapshot.wayland_mailbox,
            selected_monitor,
            current_monitor.as_deref(),
            &snapshot.connectors,
            |name| {
                monitors
                    .iter()
                    .find(|(m, _)| m.eq_ignore_ascii_case(name))
                    .and_then(|(_, hz)| *hz)
            },
        ));
        let items: Vec<SettingItem> = view::rows(entries, &groups, &group, &state.query).into_iter().map(|(entry, section)| {
            let mut item = view::setting(entry, &section, &own);
            if let Ok(loaded) = &snapshot.loaded {
                item.resettable = loaded.resettable.contains(&entry.key);
                if let Some(row) = loaded.graphics.iter().find(|row| row.entry.key == entry.key) {
                    view::graphics(&mut item, row);
                }
                let display = &loaded.resolved.settings.display;
                item.unavailable = match entry.key.as_str() {
                    "input.trigger_strength" => !loaded.resolved.settings.input.adaptive_triggers,
                    "input.light_bar_brightness" => loaded.resolved.settings.input.light_bar_level
                        != pengvin_game::pad_effects::LightBarLevel::Custom,
                    "input.mouse_tune" | "input.mouse_sensitivity" | "input.mouse_aim_sensitivity" => !loaded.resolved.settings.input.keyboard_mouse,
                    shared::NEURAL_RENDERING => {
                        if let Some(reason) = neural_issue {
                            item.help = s(reason);
                        }
                        !display.neural_rendering && neural_issue.is_some()
                    }
                    "display.frame_generation" => display.fidelityfx().preset().is_none()
                        && display.frame_generation == crate::settings::FrameGeneration::Off,
                    "display.render_scale" => display.upscaler != pengvin_game::resolution::Upscaler::Title,
                    "display.hdr_peak" | "display.hdr_ui_white" => !display.hdr,
                    "display.perf_hud_scale" | "display.perf_hud_alpha" | "display.perf_hud_corner" => {
                        display.perf_hud == pengvin_core::hud::Level::Off
                    }
                    // Mini has no panel behind its line.
                    "display.perf_hud_background" => {
                        matches!(display.perf_hud, pengvin_core::hud::Level::Off | pengvin_core::hud::Level::Mini)
                    }
                    "display.hud_config" => !display.hud,
                    "display.full_reflections" => !display.traces_reflections(),
                    "display.full_regeneration" => !(display.ray_regeneration && display.traces_full_reflections()),
                    "display.radiance_cache" => !display.load_ray_tracing
                        || display.ray_tracing == crate::settings::RayTracing::Minimal
                        || (display.ray_tracing == crate::settings::RayTracing::Custom && !display.ray_traced_lighting),
                    key @ ("display.ray_tracing" | "display.ray_traced_reflections" | "display.ray_traced_lighting" | "display.ray_traced_shadows") => {
                        view::ray_tracing_unavailable(key, display.load_ray_tracing, display.ray_tracing)
                    }
                    "display.upscaler_quality" => match display.upscaler {
                        pengvin_game::resolution::Upscaler::Off => true,
                        pengvin_game::resolution::Upscaler::Title => display.render_scale.is_some() || !loaded.resolved.settings.title.menu,
                        _ => false,
                    },
                    _ => false,
                };
            }
            if item.unavailable && entry.key == "display.upscaler_quality" {
                item.shown = s(en("Inactive"));
            }
            if entry.key == "input.key_binds" {
                item.open = false;
                item.unavailable = !entry.help.is_empty();
                item.kind = pengvin_gui::SettingKind::Bindings;
                if item.chosen < 0 && !item.unavailable {
                    item.help = s(en("Custom bindings"));
                }
            }
            if entry.key == shared::VSYNC
                && let Some(advice) = vsync_advice
            {
                item.help = s(advice.description());
                item.warn = item.on;
            }
            if let Some((from, to)) = settings::button_pair(&entry.key, entry.value.as_ref())
                && from != to
            {
                item.help = s(settings::button_line(&entry.title, to, &item.shown));
            }
            if entry.key == "display.monitor" {
                item.kind = pengvin_gui::SettingKind::Choice;
                item.open = monitors.is_empty() || (!item.text.is_empty() && !monitors.iter().any(|(m, _)| m == item.text.as_str()));
                item.help = s("");
                let labels = Self::monitor_labels(&monitors, &state.monitor_names);
                item.choices = strings(std::iter::once(en("Automatic")).chain(labels.iter().map(String::as_str)));
                item.chosen = if item.text.is_empty() {
                    item.shown = s(en("Automatic"));
                    0
                } else if let Some(i) = monitors.iter().position(|(name, _)| name == item.text.as_str()) {
                    // The closed row says what the open list says: the monitor's name, not its port.
                    item.shown = s(&labels[i]);
                    i as i32 + 1
                } else {
                    -1
                };
            }
            if item.open {
                item.choices = view::model(item.choices.iter().chain([s(en("Custom…"))]).collect());
            }
            item
        }).filter(|item| !item.unavailable || item.here || item.key == app.get_focus_key()
            || matches!(item.key.as_str(), shared::NEURAL_RENDERING | "display.frame_generation" | "input.key_binds" | "display.upscaler_quality")).collect();
        // The same rows of the same layer change in place, so a row being edited keeps its place and focus. Rows of
        // another layer are new rows: a value typed for one profile and not applied goes with that profile's rows
        // instead of staying in an editor that would write it to the next one.
        // A switch that shows or hides another row only adds or drops that row, so the page around it stays put.
        if state.listed.as_ref() == Some(&own) {
            patch_rows(&self.settings, items);
        } else {
            self.settings.set_vec(items);
        }
        app.set_group_index(groups.iter().position(|name| *name == group).and_then(|at| i32::try_from(at).ok()).unwrap_or(-1));
        // The title's own groups come first; the developer ones after them have a section of their own.
        app.set_title_groups(i32::try_from(groups.iter().filter(|name| crate::settings::layout::GROUPS.contains(name)).count()).unwrap_or(0));
        app.set_groups(strings(groups));
        if app.get_controls().row_count() == 0 {
            app.set_controls(view::model(controls::layouts()));
        }
        if let Ok(keys) = snapshot.loaded.as_ref().map_err(|_| String::new()).and_then(|loaded| bindings::key_binds(&loaded.resolved.settings.input.key_binds)) {
            let actions = controls::actions(&keys, &bindings::COMMON);
            app.set_key_caps(view::model(controls::keycaps(&keys, bindings::KEYS, &actions, bindings::readable)));
            app.set_key_actions(strings(std::iter::once(en("None").to_owned()).chain(actions.iter().map(|a| bindings::readable(a)))));
        }
        app.set_group(s(&group));
        app.set_show_diagnostics(state.diagnostics);
        app.set_settings_query(s(&state.query));
        app.set_settings_searching(view::searching(&state.query));
        state.group = group;
        state.listed = Some(own);
    }

    fn fill_logs(&self) {
        let app = self.app();
        {
            let mut state = self.state.borrow_mut();
            let folder = state
                .snapshot
                .as_ref()
                .and_then(|snapshot| snapshot.loaded.as_ref().ok())
                .map(|loaded| loaded.resolved.settings.paths.logs.to_path_buf());
            state.files = folder.as_deref().map(logs::list).unwrap_or_default();
            let playing = state.activity == Activity::Playing;
            let valid = match &state.opened {
                Opened::None => false,
                Opened::Live => playing,
                Opened::File(path) => state.files.iter().any(|file| file.path == *path),
            };
            if !valid {
                let logs = state.files.iter().find(|file| file.path.extension().is_some_and(|kind| kind == "log"));
                state.opened = logs.or(state.files.first()).map_or(Opened::None, |file| Opened::File(file.path.clone()));
            }
            let live = playing.then(view::live_item);
            let items: Vec<LogItem> = live.into_iter().chain(state.files.iter().map(view::log_item)).collect();
            app.set_logs(view::model(items));
            app.set_logs_folder(s(folder.filter(|dir| dir.is_dir()).map(|folder| folder.to_string_lossy().into_owned()).unwrap_or_default()));
        }
        self.show_log();
    }

    /// Logs, on the last run's own log while the folder still holds it.
    fn open_run_log(&self) {
        self.app().set_page(Page::Logs);
        self.fill_logs();
        {
            let mut state = self.state.borrow_mut();
            let log = state
                .snapshot
                .as_ref()
                .and_then(|snapshot| snapshot.loaded.as_ref().ok())
                .and_then(|loaded| loaded.last.as_ref())
                .map(|last| last.log.clone());
            let Some(log) = log else { return };
            let shown = match &state.opened {
                Opened::File(path) => Some(path.as_path()),
                Opened::None | Opened::Live => None,
            };
            let picked = logs::run_log(shown, &log, &state.files).filter(|picked| Some(*picked) != shown).map(Path::to_path_buf);
            if let Some(path) = picked {
                state.opened = Opened::File(path);
            }
        }
        self.show_log();
    }

    fn show_log(&self) {
        let app = self.app();
        let mut state = self.state.borrow_mut();
        state.log_search.store(true, Ordering::Relaxed);
        app.set_log_status(s(""));
        let query = app.get_log_query().to_string();
        let view = Some((state.opened.clone(), query.clone(), state.level));
        let changed = state.log_view != view;
        if changed {
            // Another log, search or level: the pane drops a selection made in the old text.
            app.set_log_source(app.get_log_source().wrapping_add(1));
            state.log_view = view;
        }
        let level = logs::LEVELS[state.level].1;
        let (item, text) = match &state.opened {
            Opened::None => (LogItem::default(), Some(String::new())),
            Opened::Live => (view::live_item(), Some(logs::shown(state.output.lines(), &query, level))),
            Opened::File(path) => {
                let item = state.files.iter().find(|file| file.path == *path).map(view::log_item);
                if app.get_page() == Page::Logs {
                    let path = path.clone();
                    let flag = Arc::new(AtomicBool::new(false));
                    state.log_search = flag.clone();
                    let filtering = !query.is_empty() || level.is_some();
                    app.set_log_status(s(if filtering { en("Searching log…") } else { en("Reading log…") }));
                    let delay = if filtering { 180 } else { 0 };
                    slint::Timer::single_shot(std::time::Duration::from_millis(delay), move || {
                        if flag.load(Ordering::Relaxed) { return; }
                        std::thread::spawn(move || {
                            let result = logs::search(&path, &query, level, &flag);
                            post(move |app| {
                                if flag.load(Ordering::Relaxed) { return; }
                                let ui = app.app();
                                match result {
                                    Ok((lines, count)) => {
                                        let status = match count {
                                            0 if filtering => en("No matches").to_owned(),
                                            n if filtering && n > lines.len() => worded(
                                                &app.ui,
                                                en("Last {shown} of {count} matches"),
                                                &[("shown", &lines.len().to_string()), ("count", &n.to_string())],
                                            ),
                                            1 if filtering => en("1 match").to_owned(),
                                            n if filtering => worded(&app.ui, en("{count} matches"), &[("count", &n.to_string())]),
                                            _ => String::new(),
                                        };
                                        ui.set_log_text(s(lines.join("\n")));
                                        ui.set_log_status(s(status));
                                    }
                                    Err(error) => {
                                        ui.set_log_text(s(""));
                                        ui.set_log_status(s(worded(&app.ui, en("Couldn’t read log: {error}"), &[("error", &error.to_string())])));
                                    }
                                }
                            });
                        });
                    });
                }
                // Read again, the same view keeps its text until the lines arrive, and with it the pane's scroll.
                (item.unwrap_or_default(), changed.then(String::new))
            }
        };
        app.set_log(item);
        app.set_log_level(state.level as i32);
        if let Some(text) = text {
            app.set_log_text(s(text));
        }
    }

    fn show_output(&self) {
        let app = self.app();
        if app.get_setup_open() {
            let state = self.state.borrow();
            app.set_output(s(logs::shown(state.output.lines(), "", None)));
        }
        match app.get_page() {
            Page::Setup | Page::Updates | Page::Benchmark => {
                let state = self.state.borrow();
                app.set_output(s(logs::shown(state.output.lines(), "", None)));
            }
            Page::Logs if self.state.borrow().opened == Opened::Live => self.show_log(),
            _ => {}
        }
    }

    fn fill_benchmarks(&self) {
        if self.app().get_page() != Page::Benchmark { return; }
        let mut state = self.state.borrow_mut();
        if state.history_loading {
            state.history_pending = true;
            return;
        }
        state.history_loading = true;
        self.app().set_reading_history(true);
        std::thread::spawn(|| {
            let rows = benchmark::history(&benchmark::folder());
            post(move |app| {
                let pending = {
                    let mut state = app.state.borrow_mut();
                    state.history_loading = false;
                    std::mem::take(&mut state.history_pending)
                };
                app.show_history(rows);
                if pending { app.fill_benchmarks(); }
            });
        });
    }

    fn show_history(&self, rows: Vec<benchmark::Row>) {
        let app = self.app();
        let dir = benchmark::folder();
        let summary = benchmark::summary(&rows);
        app.set_benchmark_summary(summary.map_or_else(BenchmarkSummary::default, |((fps, low, when, setup), (best, best_when))| BenchmarkSummary {
            shown: true,
            fps: s(format!("{fps:.1}")),
            low: s(low.map_or_else(String::new, |low| format!("{low:.1}"))),
            when: s(when),
            setup: s(setup),
            best: s(format!("{best:.1}")),
            best_when: s(best_when),
        }));
        let runs = rows.into_iter().map(|row| BenchmarkRunItem {
            id: s(row.id),
            name: s(row.name),
            when: s(row.when),
            output: s(row.output),
            preset: s(details::upscaler(&row.preset)),
            fps: s(row.fps.map_or_else(String::new, |fps| format!("{fps:.1}"))),
            low: s(row.low.map_or_else(String::new, |low| format!("{low:.1}"))),
            delta: s(row.delta.map_or_else(String::new, |delta| format!("{delta:+.1}%"))),
            baseline: s(row.baseline),
            problem: s(row.problem),
            instrumented: row.instrumented,
            replay: row.replay,
        }).collect();
        app.set_reading_history(false);
        app.set_benchmark_folder(if dir.is_dir() { s(dir.to_string_lossy()) } else { s("") });
        app.set_benchmark_runs(view::model(runs));
    }

    /// Opens one export on the details page. A file that cannot be read is reported on the page.
    fn show_details(&self, run_id: &str, offscreen: bool) {
        self.reset_replay();
        let app = self.app();
        app.set_page(Page::Details);
        app.set_benchmark_detail_id(s(run_id));
        app.set_benchmark_detail_error(s(""));
        app.set_benchmark_detail_name(s(benchmark::names(&benchmark::folder()).remove(run_id).unwrap_or_default()));
        let path = benchmark::export_path(&benchmark::folder(), run_id);
        let meta = std::fs::metadata(&path).and_then(|data| data.modified()).map(benchmark::when).unwrap_or_default();
        app.set_benchmark_detail_meta(s(meta));
        app.set_benchmark_detail_scenes(view::model(Vec::new()));
        app.set_benchmark_detail_work(Default::default());
        let mut report = match details::read(&path) {
            Ok(report) => report,
            Err(error) => {
                app.set_benchmark_detail_fps(view::model(Vec::new()));
                app.set_benchmark_detail_frames(view::model(Vec::new()));
                app.set_benchmark_detail_bands(view::model(Vec::new()));
                app.set_benchmark_detail_graph_note(s(""));
                app.set_benchmark_detail_graph_max(s(""));
                app.set_benchmark_detail_system(view::model(Vec::new()));
                app.set_benchmark_detail_settings(view::model(Vec::new()));
                app.set_benchmark_detail_error(s(error));
                return;
            }
        };
        let fps = |label: &str, value: Option<f64>, hero: bool| RunStat {
            label: s(label),
            value: s(fps_value(value)),
            hero,
        };
        let frame = |label: &str, value: Option<f64>| RunFact {
            label: s(label),
            value: s(frame_value(value)),
        };
        let measurements = report.measurements;
        let rush = report.rush_hour.as_ref();
        let median = rush.and_then(|r| r.total.median_fps);
        app.set_benchmark_detail_fps(view::model(vec![
            fps(en("Median FPS"), median, true),
            fps(en("Average FPS"), measurements.mean_fps, median.is_none()),
            fps(en("1% low FPS"), measurements.low_1_percent_fps, false),
            fps(en("Fastest 1% FPS"), measurements.fastest_1_percent_fps.filter(|_| rush.is_none()), false),
            fps(en("0.1% low FPS"), measurements.low_0_1_percent_fps, false),
            fps(en("Min FPS"), measurements.min_fps, false),
        ].into_iter().filter(|stat| stat.value != details::NOT_RECORDED).collect()));
        let mut times = vec![
            frame(en("P5 frame time"), measurements.p5_frame_ms),
            frame(en("P50 frame time"), measurements.p50_frame_ms),
            frame(en("P95 frame time"), measurements.p95_frame_ms),
            frame(en("P99 frame time"), measurements.p99_frame_ms),
            frame(en("Max frame time"), measurements.max_frame_ms),
        ];
        if let Some(rush) = rush {
            let scene = |item: &pengvin_core::measurement::rush_hour::Slice| RunScene {
                name: s(&item.name),
                time: s(format!("{}–{}", item.start_s, item.end_s)),
                median: s(fps_value(item.median_fps)),
                low: s(fps_value(item.low_1_percent_fps)),
                peak: s(frame_value(item.worst_frame_ms)),
                stalls: s(item.over_50_ms.to_string()),
            };
            app.set_benchmark_detail_scenes(view::model(rush.scenes.iter().map(scene).collect()));
            times.push(frame(en("Sim to present"), rush.total.sim_to_present_p50_ms));
            for (key, count) in [(en("Over 50 ms"), rush.total.over_50_ms), (en("Over 100 ms"), rush.total.over_100_ms)] {
                times.push(RunFact { label: s(key), value: s(count.to_string()) });
            }
            if let Some(bytes) = rush.peak_vram_bytes {
                report.system.push(details::Fact { label: en("Peak VRAM"), value: format!("{:.1} GiB", bytes as f64 / (1u64 << 30) as f64) });
            }
        }
        app.set_benchmark_detail_frames(view::model(times.into_iter().filter(|fact| fact.value != details::NOT_RECORDED).collect()));
        app.set_benchmark_detail_bands(view::model(
            report
                .graph
                .bands
                .iter()
                .map(|band| FrameBand {
                    x: band.x as f32,
                    mean: band.mean as f32,
                    low: band.low as f32,
                    high: band.high as f32,
                    peak: band.peak as f32,
                })
                .collect(),
        ));
        app.set_benchmark_detail_graph_note(s(report.graph.duration_s.map_or_else(String::new, |seconds| format!("{seconds:.1} s"))));
        app.set_benchmark_detail_peak(s(frame_value(measurements.max_frame_ms)));
        app.set_benchmark_detail_graph_max(s(if report.graph.bands.is_empty() {
            String::new()
        } else {
            format!("{:.1} ms", report.graph.max_ms)
        }));
        let facts = |facts: Vec<details::Fact>| {
            view::model(
                facts
                    .into_iter()
                    .filter(|fact| fact.value != details::NOT_RECORDED)
                    .map(|fact| RunFact {
                        label: s(fact.label),
                        value: s(fact.value),
                    })
                    .collect(),
            )
        };
        app.set_benchmark_detail_work(facts(report.work));
        app.set_benchmark_detail_system(facts(report.system));
        app.set_benchmark_detail_settings(facts(report.settings));
        let folder = crate::frame_work::folder(run_id);
        if folder.is_dir() {
            self.open_replay(folder, offscreen);
        }
    }

    fn export_benchmark(&self, run_id: &str) {
        let source = benchmark::export_path(&benchmark::folder(), run_id);
        let Some(destination) = pengvin_gui::pick_save_file(
            &worded(&self.ui, en("Export JSON"), &[]),
            &format!("{run_id}.json"),
        ) else {
            return;
        };
        match benchmark::copy_export(&source, &destination) {
            Ok(()) => self.success(worded(&self.ui, en("Report saved to {path}"), &[("path", &short(&destination))])),
            Err(error) => self.app().set_message(s(worded(&self.ui, en("Couldn't export report: {error}"), &[("error", &error.to_string())]))),
        }
    }

    /// Names the run the details page shows. The field takes back what was kept, so it shows the name as it reads in
    /// the list, or the one it had before when the name could not be saved.
    fn rename_benchmark(&self, run_id: &str, text: &str) {
        let app = self.app();
        match benchmark::name_run(&benchmark::folder(), run_id, text) {
            Ok(name) => {
                if app.get_benchmark_detail_id() == run_id {
                    app.set_benchmark_detail_name(s(name.unwrap_or_default()));
                }
                // The row changes where it is, so a draft open on another row survives.
                let runs = app.get_benchmark_runs();
                for at in 0..runs.row_count() {
                    if let Some(mut row) = runs.row_data(at).filter(|row| row.id == run_id) {
                        row.name = s(benchmark::names(&benchmark::folder()).remove(run_id).unwrap_or_default());
                        runs.set_row_data(at, row);
                    }
                }
            }
            Err(error) => {
                tracing::warn!(%error, run_id, "the run name was not saved");
                app.set_message(s(en("Couldn't save the name")));
            }
        }
    }

    /// Deleting a run asks first on the confirm banner, since the removed export cannot be recovered.
    fn ask_delete_benchmark(&self, run_id: &str) {
        self.ask_delete_benchmark_in(&benchmark::folder(), run_id);
    }

    fn ask_delete_benchmark_in(&self, dir: &Path, run_id: &str) {
        if !benchmark::run_id_shaped(run_id) {
            return;
        }
        let name = benchmark::names(dir).remove(run_id);
        let question = if let Some(name) = name.filter(|name| !name.is_empty()) {
            worded(&self.ui, en("Delete “{name}” permanently?"), &[("name", &name)])
        } else {
            let path = benchmark::export_path(dir, run_id);
            let when = std::fs::metadata(&path)
                .and_then(|data| data.modified())
                .map(benchmark::when)
                .unwrap_or_default();
            if when.is_empty() {
                en("Delete this benchmark run permanently?").to_owned()
            } else {
                worded(&self.ui, en("Delete the benchmark run from {date} permanently?"), &[("date", &when)])
            }
        };
        self.state.borrow_mut().confirming =
            Some(Confirmation::DeleteBenchmark(dir.to_path_buf(), run_id.to_owned()));
        self.app().set_confirm_action(s(en("Delete")));
        self.app().set_confirm(s(question));
    }

    fn delete_benchmark_in(&self, dir: &Path, run_id: &str) {
        let app = self.app();
        let viewing = app.get_page() == Page::Details && app.get_benchmark_detail_id().as_str() == run_id;
        if viewing {
            self.reset_replay();
        }
        match benchmark::delete_export(dir, run_id) {
            Ok(()) => {
                if viewing {
                    app.set_page(Page::Benchmark);
                }
                self.success(en("Benchmark run deleted").into());
            }
            Err(error) => {
                if viewing && !benchmark::export_path(dir, run_id).exists() {
                    app.set_page(Page::Benchmark);
                }
                app.set_message(s(worded(&self.ui, en("Couldn’t delete the run: {error}"), &[("error", &error.to_string())])));
            }
        }
        self.fill_benchmarks();
    }

    fn back_to_benchmark(&self) {
        self.reset_replay();
        self.app().set_page(Page::Benchmark);
        self.fill_benchmarks();
    }

    fn fill_notices(&self) {
        let app = self.app();
        let state = self.state.borrow();
        app.set_notify_updates(state.notices.enabled);
        app.set_unstable_updates(state.notices.channel == Channel::Unstable);
        let (commit, notes) = match &state.notices.check {
            Check::Available(offer) if !app.get_restart_offered() && state.activity != Activity::Updating => {
                (offer.commit.as_str(), offer.notes.as_str())
            }
            _ => ("", ""),
        };
        app.set_update_offer(s(commit));
        app.set_update_notes(s(notes));
        app.set_checking(state.notices.check == Check::Checking);
        app.set_up_to_date(state.notices.check == Check::Current);
        app.set_check_error(s(match &state.notices.check {
            Check::Failed(why) => why,
            _ => "",
        }));
    }

    fn show_activity(&self) {
        let app = self.app();
        let activity = self.state.borrow().activity;
        self.state.borrow_mut().shaders.reset(&app, false);
        let (shown, job, name) = match activity {
            Activity::Idle => (Shown::Idle, "", app.get_output_name().to_string()),
            Activity::Playing => (Shown::Playing, en("Starting…"), "pengvin run".to_owned()),
            Activity::SettingUp(step) => (Shown::SettingUp, en("Installing…"), format!("pengvin setup {}", step.name())),
            Activity::Removing(step) => (Shown::SettingUp, en("Removing…"), format!("pengvin setup --remove {}", step.name())),
            Activity::Updating => (Shown::Updating, en("Syncing with Radicle"), "pengvin update".to_owned()),
            Activity::Benchmarking(_) => (Shown::Benchmarking, en("Starting benchmark…"), "pengvin benchmark".to_owned()),
        };
        app.set_stopping(false);
        app.set_force_available(false);
        app.set_activity(shown);
        app.set_job(s(job));
        self.state.borrow_mut().stage = job.to_owned();
        app.set_job_progress(0.0);
        app.set_output_name(s(name));
    }

    fn check_updates(&self, manual: bool) {
        let (channel, source, check_id) = {
            let mut state = self.state.borrow_mut();
            if (!manual && !state.notices.enabled)
                || state.activity == Activity::Updating
                || state.notices.check == Check::Checking
                || !install::runs_installed()
            {
                return;
            }
            state.notices.check = Check::Checking;
            self.app().set_previous_builds(Default::default());
            self.app().set_installed_notes(s(""));
            self.app().set_update_message(s(""));
            self.app().set_update_error(s(""));
            state.notices.check_id += 1;
            (state.notices.channel, state.preferences.update_source().clone(), state.notices.check_id)
        };
        self.fill_notices();
        std::thread::spawn(move || {
            let found = install::available(channel, &source, manual);
            post(move |app| {
                let mut state = app.state.borrow_mut();
                if state.notices.check != Check::Checking || state.notices.check_id != check_id {
                    return;
                }
                state.notices.check = match found {
                    Ok(releases) => {
                        let builds = releases
                            .previous
                            .into_iter()
                            .map(|build| pengvin_gui::PreviousBuild {
                                id: s(&build.commit),
                                short: s(install::short(&build.commit)),
                                date: s(build.date),
                                subject: s(build.subject),
                                notes: s(build.notes),
                            })
                            .collect();
                        app.app().set_previous_builds(view::model(builds));
                        app.app().set_installed_notes(s(releases.installed_notes));
                        releases.offer.map_or(Check::Current, Check::Available)
                    }
                    Err(failure) => {
                        eprintln!("pengvin: {failure}");
                        let reason = failure.message().lines().next_back().unwrap_or(en("No release information received."));
                        Check::Failed(crate::logging::line(reason).text)
                    }
                };
                drop(state);
                app.fill_notices();
            });
        });
    }

    fn start(&self, activity: Activity) {
        self.start_job(activity, None, Vec::new(), None);
    }

    fn start_job(&self, activity: Activity, restore: Option<String>, flags: Vec<settings::Flag>, model: Option<PathBuf>) {
        if !self.flush_quick(false) { return; }
        let (profile, gpu, config) = {
            let mut state = self.state.borrow_mut();
            if !self.app().get_free() || state.activity != Activity::Idle || self.app().get_restart_offered() && activity == Activity::Updating {
                return;
            }
            state.activity = activity;
            if activity == Activity::Updating {
                state.notices.check = Check::Idle;
            }
            state.job_id += 1;
            // Watch from the UI thread before the Cancel affordance appears, so a click that lands
            // before the work starts is still one this activity honours. Nested watches (the
            // worker's, and the one a session takes) keep it pending.
            state.watch = Some(child::watch());
            state.benchmark_report = None;
            state.benchmark_measured = false;
            state.output.clear();
            state.progress = 0.0;
            state.failed = None;
            if activity == Activity::Playing {
                state.opened = Opened::Live;
            }
            (state.profile.clone(), Self::picked_gpu(&state), state.config.clone())
        };
        let experiments = self.experiments.borrow().clone();
        if activity == Activity::Playing
            && let Some((vendor, device)) = gpu
            && let Err(error) = self.state.borrow_mut().preferences.set_gpu(format!("{vendor:04x}:{device:04x}"))
        {
            self.app().set_message(s(error.message()));
        }
        let app = self.app();
        app.set_message(s(""));
        if activity == Activity::Updating {
            app.set_previous_builds(Default::default());
            app.set_installed_notes(s(""));
            self.start_update(restore.as_deref());
        }
        app.set_output(s(""));
        // A new job's output: the panes drop a selection made in the last one's.
        app.set_output_source(app.get_output_source().wrapping_add(1));
        self.show_activity();
        self.fill_notices();
        self.fill_quick_monitors();
        self.fill_steps();
        self.fill_logs();
        let reporter = reporter(&self.feed);
        match activity {
            Activity::Idle => {}
            Activity::Playing => work(move || {
                if let Some(session) = &experiments { session.stop_for_play(); }
                let _ = run::play(Asked { file: config, profile, flags }, gpu, &reporter);
                if let Some(session) = &experiments { session.resume(); }
                Done::Played
            }),
            Activity::SettingUp(step) => {
                app.set_checks_open(false);
                app.set_setup_open(true);
                work(move || {
                    let _watch = child::watch();
                    let result = setup_asked(config, profile, gpu)
                        .and_then(|asked| asked.resolve())
                        .and_then(|resolved| setup::install(&resolved, &[step], model.as_deref(), "pengvin gui", &reporter));
                    Done::SetUp(step, result)
                });
            }
            Activity::Removing(step) => {
                app.set_checks_open(false);
                app.set_setup_open(true);
                work(move || {
                    let _watch = child::watch();
                    let result = setup_asked(config, profile, gpu)
                        .and_then(|asked| asked.resolve())
                        .and_then(|resolved| setup::remove(&resolved, &[step], "pengvin gui", &reporter));
                    Done::Removed(step, result)
                });
            }
            Activity::Updating => {
                app.set_page(Page::Updates);
                let (channel, source, clean_builds) = {
                    let state = self.state.borrow();
                    (state.notices.channel, state.preferences.update_source().clone(), state.preferences.clean_builds())
                };
                work(move || {
                    let _watch = child::watch();
                    Done::Updated(install::update(&reporter, channel, &source, restore.as_deref(), clean_builds))
                });
            }
            Activity::Benchmarking(mode) => {
                app.set_benchmark_status(s(en("Starting benchmark…")));
                let tuning = match mode {
                    BenchmarkMode::Tuning { full, automatic } => {
                        Some(self.tuning_job(full, automatic))
                    }
                    _ => {
                        app.set_page(Page::Benchmark);
                        None
                    }
                };
                work(move || {
                    if let Some(session) = &experiments { session.stop_for_play(); }
                    let done = match tuning {
                        Some(job) => Done::Tuned(Box::new(job.run(&reporter))),
                        None => Done::Benchmarked(benchmark::run(
                            config.as_deref(),
                            profile.as_deref(),
                            mode,
                            &reporter,
                        )),
                    };
                    if let Some(session) = &experiments { session.resume(); }
                    done
                });
            }
        }
    }

    fn drain(&self) {
        self.feed.pending.store(false, Ordering::SeqCst);
        let said = std::mem::take(&mut *self.feed.said.lock().unwrap_or_else(|poisoned| poisoned.into_inner()));
        if said.is_empty() {
            return;
        }
        let mut stepped = false;
        {
            let app = self.app();
            let mut state = self.state.borrow_mut();
            for said in said {
                match said {
                    Said::Output(bytes) if state.activity == Activity::Updating => {
                        state.output.filtered(&bytes, |line| updates::keep_line(&app, line));
                    }
                    Said::Output(bytes) => state.output.bytes(&bytes),
                    Said::Progress { stage, name, rest } => {
                        app.set_job(s(worded(&self.ui, &stage, &[("name", &name)]) + &rest));
                        state.stage = stage.replacen("{name}", &name, 1) + &rest;
                        stepped = true;
                    }
                    Said::Installing { stage, name } => {
                        let line = stage.replacen("{name}", &name, 1);
                        state.output.line(&line);
                        state.stage = line;
                        let shown = worded(&self.ui, &stage, &[("name", &name)]);
                        app.set_job(s(&shown));
                        if matches!(state.activity, Activity::Playing | Activity::Benchmarking(_)) {
                            app.set_shader_stage(s(shown));
                        }
                        stepped = true;
                    }
                    Said::Event(Event::Started { run, log, .. }) => {
                        state.output.line(&format!("run {run}, log {}", short(&log)));
                    }
                    Said::Event(Event::SessionStarted { session_id, log, .. }) => {
                        state.output.line(&format!("benchmark session {session_id}, log {}", short(&log)));
                        app.set_benchmark_status(s(en("Starting benchmark…")));
                    }
                    Said::Event(Event::BenchmarkStarted { run }) => {
                        state.output.line(&format!("benchmark {run} started"));
                        app.set_benchmark_status(s(match state.activity {
                            Activity::Benchmarking(BenchmarkMode::Record { .. }) => en("Recording Rush hour…"),
                            _ => en("Benchmark running"),
                        }));
                    }
                    Said::Event(Event::BenchmarkEnded {
                        run, status, path, measured, ..
                    }) => {
                        if matches!(
                            state.activity,
                            Activity::Benchmarking(BenchmarkMode::Tuning { .. })
                        ) {
                            state.output.line(&format!("Graphics test {run}: {status}"));
                            continue;
                        }
                        let export = path
                            .as_ref()
                            .map_or_else(String::new, |path| format!(", export {}", short(path)));
                        state.output.line(&format!("benchmark {run}: {status}{export}"));
                        state.benchmark_report = path.map(|_| run);
                        state.benchmark_measured = measured;
                        if state.benchmark_report.is_some() {
                            app.set_benchmark_status(s(report_saved(measured)));
                        }
                    }
                    Said::Event(Event::Note { text }) => state.output.line(&text),
                    Said::Event(Event::Phase { phase, state: stage, code }) => {
                        if (phase, stage) == (Phase::Title, Stage::Started) {
                            pengvin_gui::controller::title_running(true);
                        }
                        if (phase, stage) == (Phase::Shaders, Stage::Finished) && !app.get_stopping() {
                            state.shaders.finish(&app, code.is_some_and(|c| c != 0));
                        }
                        state.shaders.reset(&app, (phase, stage) == (Phase::Shaders, Stage::Started));
                        let message = match (phase, stage) {
                            (Phase::Shaders, Stage::Started) => en("Checking shader cache…"),
                            (Phase::Shaders, Stage::Finished) => en("Launching…"),
                            (Phase::Title, Stage::Started) => en("Playing"),
                            (Phase::Warmup, Stage::Started) => en("Warming up…"),
                            (Phase::Measured, Stage::Started) => en("Measuring…"),
                            (Phase::Cooldown, Stage::Started) => en("Cooling down…"),
                            (_, Stage::Finished) => en("Finishing…"),
                        };
                        app.set_job(s(message));
                        if matches!(state.activity, Activity::Benchmarking(_)) {
                            app.set_benchmark_status(s(message));
                        }
                        app.set_job_progress(0.0);
                    }
                    Said::Event(Event::Shaders(progress)) => {
                        state.shaders.show(&app, progress);
                    }
                    Said::Event(Event::Building { done, total, .. }) => {
                        state.progress = done as f32 / total.max(1) as f32;
                        app.set_job_progress(state.progress);
                        stepped = true;
                    }
                    Said::Event(Event::Bench(benched)) => state.output.line(&benched.to_string()),
                    Said::Event(Event::Scene(scened)) => state.output.line(&scened.to_string()),
                    Said::Event(Event::Ended { code, outcome, record, cause, .. }) => {
                        let outcome = pengvin_core::config::name(&outcome);
                        state.output.line(&format!("ended: {outcome} (exit {code}), record {}", short(&record)));
                        if let Some(cause) = cause {
                            state.output.line(&cause.said());
                            if let crate::run::record::Cause::Display(_) | crate::run::record::Cause::TitleFile { .. } = cause {
                                app.set_message(s(cause.message()));
                            }
                        }
                    }
                    Said::Event(Event::Refused { kind, message, .. }) => {
                        state.output.line(&format!("pengvin: {message}"));
                        app.set_message(s(match kind {
                            "game" => en("Title files missing"),
                            "driver" => state.snapshot.as_ref()
                                .and_then(|snapshot| snapshot.loaded.as_ref().ok())
                                .and_then(view::driver_refusal)
                                .unwrap_or(en("Vulkan driver unavailable")),
                            "requirement" => message.lines().next().unwrap_or(&message),
                            "build" => en("Build failed"),
                            "fetch" => en("Download failed"),
                            _ => &message,
                        }));
                    }
                }
            }
        }
        if stepped {
            self.fill_quick_monitors();
            self.fill_steps();
        }
        self.show_output();
    }

    fn finished(&self, done: Done, stopped: bool, signalled: bool) {
        self.drain();
        let app = self.app();
        let replay = {
            let state = self.state.borrow();
            (matches!(state.activity, Activity::Benchmarking(BenchmarkMode::Record { .. }))
                && matches!(&done, Done::Benchmarked(Ok(code)) if *code == ExitCode::SUCCESS)
                && !stopped && !state.closing && app.get_page() == Page::Benchmark)
                .then(|| state.benchmark_report.clone()).flatten()
        };
        let restart = matches!(&done, Done::Updated(Ok(Updated::To(_)))) && !stopped;
        let recorded = matches!(&done, Done::Played | Done::Benchmarked(_))
            || matches!(&done, Done::Panicked) && self.state.borrow().activity == Activity::Playing;
        let closing = {
            let mut state = self.state.borrow_mut();
            self.update_timer.stop();
            // Cancellation and failures can skip the title's Finished event.
            if matches!(state.activity, Activity::Playing | Activity::Benchmarking(_)) {
                pengvin_gui::controller::title_running(false);
            }
            state.activity = Activity::Idle;
            state.watch = None;
            state.progress = 0.0;
            match done {
                Done::Played => {}
                Done::SetUp(step, Ok(())) => {
                    state.neural = None;
                    self.desk.borrow_mut().mended(Some(step));
                }
                Done::Removed(step, Ok(())) => {
                    if step == Step::Dlssnr {
                        state.neural = None;
                    }
                    self.desk.borrow_mut().mended(Some(step));
                    if state.failed.as_ref().is_some_and(|(failed, _, _)| *failed == step) {
                        state.failed = None;
                    }
                }
                Done::Removed(step, Err(failure)) => {
                    state.output.line(&format!("pengvin: {failure}"));
                    state.failed = Some((step, FailedAction::Remove, failure));
                }
                Done::SetUp(_, Err(_)) if stopped => state.output.line("cancelled"),
                Done::SetUp(step, Err(failure)) => {
                    let trouble = reports::Trouble::new(
                        Some(step),
                        &state.stage,
                        "",
                        &failure,
                        &state.output,
                    );
                    self.desk.borrow_mut().failed(trouble);
                    state.output.line(&format!("pengvin: {failure}"));
                    state.failed = Some((step, FailedAction::Setup, failure));
                }
                Done::Updated(Ok(updated)) => {
                    self.desk.borrow_mut().mended(None);
                    state.notices.check = Check::Current;
                    app.set_has_install(true);
                    app.set_has_shortcut(install::has_shortcut());
                    app.set_restart_offered(!install::runs_installed());
                    // Also when the build stayed: a switch onto the build already installed changes its channel.
                    app.set_on_unstable(install::installed().is_some_and(|installed| installed.channel == Channel::Unstable));
                    if let Updated::To(commit) = updated {
                        app.set_installed(s(commit));
                        app.set_update_message(s(en("Update installed")));
                    }
                }
                Done::Updated(Err(_)) if stopped => app.set_update_message(s(en("Update cancelled"))),
                Done::Updated(Err(failure)) => {
                    let target = app.get_update_progress().target;
                    let trouble = reports::Trouble::new(
                        None,
                        &app.get_job(),
                        &target,
                        &failure,
                        &state.output,
                    );
                    self.desk.borrow_mut().failed(trouble);
                    updates::failure(&app, &state.output, &failure);
                    state.output.line(&format!("pengvin: {failure}"));
                }
                Done::Tuned(outcome) => self.finish_tuning(*outcome, stopped),
                Done::Benchmarked(Ok(code)) => {
                    app.set_benchmark_status(s(if code == ExitCode::from(130) {
                        en("Benchmark cancelled")
                    } else if state.benchmark_report.is_some() {
                        report_saved(state.benchmark_measured)
                    } else if code == ExitCode::SUCCESS {
                        en("Benchmark finished")
                    } else {
                        en("No report saved")
                    }));
                }
                Done::Benchmarked(Err(error)) => {
                    state.output.line(&format!("pengvin: {error}"));
                    app.set_benchmark_status(s(error));
                }
                Done::Panicked => app.set_message(s(en("An unexpected error occurred."))),
            }
            state.closing || signalled
        };
        let saved = self.flush_quick(false);
        self.show_activity();
        self.fill_notices();
        self.show_output();
        self.fill_quick_monitors();
        self.fill_steps();
        if let Some(id) = replay { self.show_details(&id, false); } else { self.fill_benchmarks(); }
        self.show_draft();
        if app.get_page() == Page::Captures && !closing { self.fill_captures(false); }
        if closing && (saved || signalled) {
            if recorded {
                crate::diagnostics::deliver_after_exit();
            }
            let _ = slint::quit_event_loop();
            return;
        }
        if closing {
            self.state.borrow_mut().closing = false;
            self.ask_discard();
            let _ = self.ui.show();
        } else {
            if saved && restart && app.get_restart_offered() {
                self.restart();
            }
            self.refresh();
        }
        if recorded {
            self.read_diagnostics(true);
        }
    }

    fn window_event(&self, event: &winit::event::WindowEvent) {
        if matches!(event, winit::event::WindowEvent::Focused(true)) && self.state.borrow().pending_quick.is_empty() {
            self.refresh();
        }
    }

    /// The `title.console` value the settings spell `wanted` with.
    fn console_value(snapshot: &Snapshot, wanted: &str) -> Option<toml::Value> {
        snapshot.entry("title.console").and_then(|entry| match &entry.shape {
            pengvin_core::config::Shape::Choice { options, .. } => options
                .iter()
                .find(|option| option.value.as_str().is_some_and(|v| v.eq_ignore_ascii_case(wanted)))
                .map(|option| option.value.clone()),
            _ => None,
        })
    }

    fn queue_quick_write(self: &Rc<Self>, key: &'static str, value: Option<toml::Value>) {
        if self.state.borrow().editable().is_none() { return; }
        self.cancel_confirm();
        let token = {
            let mut state = self.state.borrow_mut();
            state.pending_quick.insert(key, value);
            state.quick_write_token += 1;
            state.quick_write_token
        };
        let weak = Rc::downgrade(self);
        slint::Timer::single_shot(std::time::Duration::from_secs(5), move || {
            if let Some(app) = weak.upgrade() && app.state.borrow().quick_write_token == token {
                app.flush_quick(true);
            }
        });
    }

    fn flush_quick(&self, refresh_after: bool) -> bool {
        if let Err(failure) = self.write_quick(refresh_after) {
            self.app().set_message(s(failure.message()));
            return false;
        }
        self.state.borrow().pending_quick.is_empty()
    }

    fn save(&self, file: &Path, changes: &[(&str, Option<&toml::Value>)]) -> Result<(), Failure> {
        let mut state = self.state.borrow_mut();
        if state.pending_quick.is_empty() {
            return settings::write_all(file, state.profile.as_deref(), changes);
        }
        let mut edits = state.quick_edits();
        edits.extend_from_slice(changes);
        settings::write_all(file, state.profile.as_deref(), &edits)?;
        state.quick_write_token += 1;
        state.pending_quick.clear();
        if matches!(state.confirming, Some(Confirmation::Discard(_))) {
            drop(state);
            self.cancel_confirm();
        }
        Ok(())
    }

    fn write_quick(&self, refresh_after: bool) -> Result<(), Failure> {
        let file = {
            let state = self.state.borrow();
            if state.pending_quick.is_empty() { return Ok(()); }
            let Some(snapshot) = state.editable() else { return Ok(()) };
            snapshot.file()
        };
        self.save(&file, &[])?;
        self.app().set_message(s(""));
        if refresh_after {
            self.refresh_experiments();
            self.refresh();
        }
        Ok(())
    }

    fn write(&self, key: &str, value: Option<&toml::Value>) {
        let file = self.state.borrow().editable().map(Snapshot::file);
        let Some(file) = file else {
            self.bump_settings_reset();
            return;
        };
        self.wrote(self.save(&file, &[(key, value)]));
    }

    /// A preset pick sets every graphics setting: it waits for Apply under a question naming that.
    fn ask_preset(&self, preset: Preset) {
        let label = graphics_ui::preset_label(preset);
        let fill = graphics_ui::preset_fill(preset);
        let language = self.ui.global::<Locale>().get_language();
        let question = worded(
            &self.ui,
            en("Replace all {count} graphics settings with the {preset} preset?"),
            &[("count", &(fill.len() - 1).to_string()), ("preset", &locale::lookup(&language, &label))],
        );
        let profile = self.state.borrow().profile.clone();
        self.state.borrow_mut().confirming = Some(Confirmation::Preset(profile, fill));
        self.app().set_confirm_action(s(en("Apply")));
        self.app().set_confirm(s(question));
    }

    fn ask_discard(&self) {
        let token = self.state.borrow().quick_write_token;
        self.state.borrow_mut().confirming = Some(Confirmation::Discard(token));
        self.app().set_message(s(""));
        self.app().set_confirm_action(s(en("Close without saving")));
        self.app().set_confirm(s(en("Quick settings couldn’t be saved.")));
    }

    fn accept_confirm(&self) {
        let fill = self.state.borrow_mut().confirming.take();
        self.app().set_confirm(s(""));
        let (profile, fill) = match fill {
            None => return,
            Some(Confirmation::Preset(profile, fill)) => (profile, fill),
            Some(Confirmation::Discard(token)) => {
                let mut state = self.state.borrow_mut();
                if state.quick_write_token == token && state.activity == Activity::Idle {
                    state.pending_quick.clear();
                    drop(state);
                    self.close_experiments();
                    self.close_browser();
                    let _ = slint::quit_event_loop();
                }
                return;
            }
            Some(Confirmation::DeleteBenchmark(dir, run_id)) => {
                self.delete_benchmark_in(&dir, &run_id);
                return;
            }
        };
        let file = {
            let state = self.state.borrow();
            let Some(snapshot) = state.editable().filter(|s| s.profile == profile) else {
                drop(state);
                self.app().set_message(s(en("Preset not applied. Reopen the profile and try again.")));
                // No write occurred: bump settings_reset so SettingRow clears its optimistic state.
                self.bump_settings_reset();
                return;
            };
            snapshot.file()
        };
        let changes: Vec<(&str, Option<&toml::Value>)> = fill.iter().map(|(key, value)| (*key, Some(value))).collect();
        self.wrote(self.save(&file, &changes));
    }

    /// The open profile as config.toml holds it now, with the quick settings picked a moment ago, the ones a busy
    /// launcher has not written yet too.
    fn profile_now(&self) -> Result<settings::Resolved, Failure> {
        self.write_quick(true)?;
        let state = self.state.borrow();
        settings::preview(state.config.as_deref(), state.profile.as_deref(), &state.quick_edits())
    }

    fn cancel_confirm(&self) {
        self.state.borrow_mut().confirming = None;
        self.app().set_confirm(s(""));
        // Bump settings_reset so SettingRow clears its flipped/pick state (no write occurred).
        self.bump_settings_reset();
    }

    /// Bump the settings_reset counter so SettingRow clears its optimistic flipped/pick state.
    fn bump_settings_reset(&self) {
        let reset = {
            let mut state = self.state.borrow_mut();
            state.settings_reset += 1;
            state.settings_reset
        };
        self.app().set_settings_reset(reset as i32);
    }

    fn reset_group(&self) {
        let (file, keys) = {
            let state = self.state.borrow();
            let Some(snapshot) = state.editable() else { return };
            (snapshot.file(), snapshot.reset(&state.group))
        };
        let changes: Vec<(&str, Option<&toml::Value>)> = keys.iter().map(|key| (key.as_str(), None)).collect();
        self.wrote(self.save(&file, &changes));
    }

    fn wrote(&self, result: Result<(), Failure>) {
        match result {
            Ok(()) => {
                self.app().set_message(s(""));
                // Refresh the snapshot immediately so the UI reflects the write. Debounce only the experiments
                // check (which restarts the hardware probe) to avoid stuttering.
                self.refresh();
                let token = {
                    let mut state = self.state.borrow_mut();
                    state.settle_token += 1;
                    state.settle_token
                };
                slint::Timer::single_shot(std::time::Duration::from_secs(3), move || {
                    if let Some(app) = APP.with(|app| app.borrow().clone()) && app.state.borrow().settle_token == token {
                        app.refresh_experiments();
                    }
                });
            }
            Err(failure) => {
                self.app().set_message(s(failure.message()));
                // The write failed, so the file is unchanged. Re-read to reset any flipped/pick in the UI
                // to the actual saved values, and bump settings_reset so SettingRow clears its flipped/pick.
                self.refresh();
                self.bump_settings_reset();
            }
        }
    }

    fn set_text(&self, key: &str, raw: &str) {
        let raw = raw.trim();
        if key == crate::pengvin_menu::shared::FRAME_INTERVAL {
            return match view::frame_interval(raw) {
                Ok(value) => self.write(key, Some(&value)),
                Err(why) => self.app().set_message(s(why)),
            };
        }
        if raw.is_empty() {
            return self.write(key, None);
        }
        if matches!(key, "discord.custom_icon" | "discord.custom_small_icon") {
            if !raw.starts_with("https://") && !raw.starts_with("http://") {
                return self.app().set_message(s(en("Enter a direct http:// or https:// image link.")));
            }
            return self.write(key, Some(&toml::Value::String(raw.to_owned())));
        }
        if key == "input.key_binds" {
            let path = pengvin_core::paths::Place::new(raw);
            if let Err(why) = settings::binding_file(&path)
                .and_then(|text| rico::keyboard_events::bindings(&text).map(|_| ()))
            {
                return self.app().set_message(s(why));
            }
            return self.write(key, Some(&toml::Value::String(raw.to_owned())));
        }
        if key == "paths.saves"
            && let Some(folder) = settings::saves_folder(&pengvin_core::paths::Place::new(raw))
        {
            return self.write(key, Some(&toml::Value::String(folder.display().to_string())));
        }
        if matches!(key, "input.mouse_tune" | "display.hud_config") {
            let path = pengvin_core::paths::Place::new(raw);
            let file = path.metadata().ok().filter(|m| m.is_file() && m.len() <= 1_048_576)
                .and_then(|_| std::fs::read_to_string(&path).ok());
            let Some(text) = file else {
                return self.app().set_message(s(en("Choose a readable text file up to 1 MB.")));
            };
            if key == "input.mouse_tune" && !rico::mouse_tune::valid(&text) {
                return self.app().set_message(s(en("Invalid mouse tuning file.")));
            }
        }
        match settings::parsed(key, raw) {
            // A graphics number is an f32: written at that width, not as its f64 widening.
            Ok(value) if key.starts_with("graphics.") => self.write(key, Some(&graphics_ui::shortest(&value))),
            Ok(value) => self.write(key, Some(&value)),
            Err(why) => self.app().set_message(s(format!("{key}: {why}"))),
        }
    }

    fn choose(&self, key: &str, index: usize) {
        let graphics = {
            let state = self.state.borrow();
            let loaded = state.snapshot.as_ref().and_then(|snapshot| snapshot.loaded.as_ref().ok());
            loaded.and_then(|loaded| loaded.graphics.iter().find(|row| row.entry.key == key)).map(|row| row.options().0)
        };
        if let Some(picks) = graphics {
            let Some(pick) = picks.get(index) else { return };
            let preset = (key == "graphics.preset").then(|| pick.value.clone()?.try_into::<Preset>().ok()).flatten();
            match preset {
                Some(preset) => self.ask_preset(preset),
                None => self.write(key, pick.value.as_ref()),
            }
            return;
        }
        if key == "display.monitor" {
            let selected = index.checked_sub(1).and_then(|i| self.state.borrow().monitors.get(i).map(|(name, _)| name.clone()));
            if index == 0 || selected.is_some() {
                self.write(key, selected.map(toml::Value::String).as_ref());
            }
            return;
        }
        if view::unset_choice(key).is_some() {
            let selected = index.checked_sub(1).and_then(|i| {
                let state = self.state.borrow();
                let entry = state.snapshot.as_ref().and_then(|snapshot| snapshot.entry(key))?;
                match &entry.shape {
                    pengvin_core::config::Shape::Choice { options, .. } => options.get(i).map(|option| option.value.clone()),
                    _ => None,
                }
            });
            if index == 0 || selected.is_some() {
                self.write(key, selected.as_ref());
            }
            return;
        }
        let value = {
            let state = self.state.borrow();
            let entry = state.snapshot.as_ref().and_then(|snapshot| snapshot.entry(key));
            entry.and_then(|entry| match &entry.shape {
                pengvin_core::config::Shape::Choice { options, .. } => options.get(index).map(|option| option.value.clone()),
                _ => None,
            })
        };
        if let Some(value) = value {
            self.write(key, Some(&value));
        }
    }

    fn pick(&self, key: &str, title: &str) {
        if self.state.borrow().activity != Activity::Idle {
            return;
        }
        let picked = match key {
            "display.hud_config" => pengvin_gui::pick_file(&worded(&self.ui, en("Choose MangoHud config"), &[])),
            "input.mouse_tune" => pengvin_gui::pick_file(&worded(&self.ui, en("Choose mouse tuning file"), &[])),
            "input.key_binds" => pengvin_gui::pick_file(&worded(&self.ui, en("Import key bindings"), &[])),
            _ => pengvin_gui::pick_folder(&worded(&self.ui, title, &[])),
        };
        if let Some(path) = picked {
            self.set_text(key, &path.to_string_lossy());
        }
    }

    /// Settings, on the group that holds `key`, with its row picked out. A diagnostic key turns the diagnostic
    /// groups on so its row is there.
    fn edit_setting(&self, key: &str) {
        {
            let mut state = self.state.borrow_mut();
            let Some(entries) = state.snapshot.as_ref().and_then(|snapshot| snapshot.loaded.as_ref().ok()).map(|loaded| &loaded.entries) else {
                return;
            };
            let Some((group, diagnostic)) = view::group_of(entries, key) else { return };
            let group = group.to_owned();
            state.group = group;
            state.diagnostics |= diagnostic;
            state.query.clear();
        }
        let app = self.app();
        app.set_focus_key(s(key));
        app.set_settings_section(0);
        app.set_page(Page::Settings);
        self.fill_settings();
    }

    /// The cards found, best first; the one Play last ran on is picked if it is still here, else the best.
    fn show_gpus(&self, gpus: Vec<Adapter>) {
        let mut state = self.state.borrow_mut();
        let last = state.preferences.gpu().as_deref().and_then(parse_gpu);
        state.gpu = last.and_then(|ids| gpus.iter().position(|card| (card.vendor, card.device) == ids)).unwrap_or(0);
        let app = self.app();
        let pci_ids = pengvin_core::gpu::pci_table();
        let labels: Vec<String> = gpus.iter().map(|card| gpu_label(card, pci_ids.as_deref())).collect();
        app.set_gpus(strings(labels.iter().cloned()));
        app.set_gpu(i32::try_from(state.gpu).unwrap_or(0));
        state.gpus = gpus;
        drop(state);
        self.show_lab_cards(&labels);
        self.follow_picked_card();
        self.fill();
    }

    fn remember_profile(&self) {
        self.cancel_confirm();
        let mut state = self.state.borrow_mut();
        let profile = state.profile.clone();
        if let Err(error) = state.preferences.set_profile(profile) {
            self.app().set_message(s(error.message()));
        }
        drop(state);
        self.refresh_experiments();
    }

    fn refresh_experiments(&self) {
        if self.experiments.borrow().is_some() && (self.lab().get_ready() || self.lab().get_checking() || self.lab().get_session().automatic) {
            self.lab().set_ready(false);
            self.lab().set_gpu(s(""));
            self.lab().set_experiments(ModelRc::default());
            self.dismiss_experiment_detail();
            self.experiment_command("refresh", "");
        }
    }

    fn repaired(&self) {
        let result = {
            let state = self.state.borrow();
            let Some(snapshot) = state.snapshot.as_ref().filter(|_| state.activity == Activity::Idle) else { return };
            let Some((_, text)) = &snapshot.repair else { return };
            settings::repair(&snapshot.file(), text)
        };
        match result {
            Ok(path) => self.success(worded(&self.ui, en("Setting reset. Backup: {path}"), &[("path", &short(&path))])),
            Err(error) => self.app().set_message(s(error.message())),
        }
        self.refresh();
    }

    fn success(&self, message: String) {
        let app = self.app();
        app.set_message(s(""));
        app.set_success(s(&message));
        let weak = self.ui.as_weak();
        slint::Timer::single_shot(std::time::Duration::from_secs(5), move || {
            if let Some(window) = weak.upgrade() {
                let app = window.global::<Ui>();
                if app.get_success().as_str() == message {
                    app.set_success(s(""));
                }
            }
        });
    }

    fn select_profile(&self, index: usize) {
        if !self.flush_quick(false) { return; }
        {
            let mut state = self.state.borrow_mut();
            if state.activity != Activity::Idle {
                return;
            }
            let Some(snapshot) = &state.snapshot else { return };
            let chosen = index.checked_sub(1).map(|named| snapshot.profiles().get(named).cloned());
            state.profile = match chosen {
                None => None,
                Some(Some(name)) => Some(name),
                Some(None) => return,
            };
            state.revealed_achievements.clear();
            state.opened = Opened::None;
        }
        self.remember_profile();
        self.refresh();
    }

    fn create_profile(&self, name: &str) {
        if !self.flush_quick(false) { return; }
        let file = {
            let state = self.state.borrow();
            let Some(snapshot) = state.snapshot.as_ref().filter(|_| state.activity == Activity::Idle) else {
                return;
            };
            snapshot.file()
        };
        let name = name.trim();
        let saves = self.app().get_new_profile_own_saves().then(|| settings::profile_saves(name));
        match settings::add_profile(&file, name, saves.as_deref()) {
            Ok(()) => {
                self.state.borrow_mut().profile = Some(name.to_owned());
                self.remember_profile();
                self.app().set_new_profile_name(s(""));
                self.app().set_new_profile_own_saves(true);
                self.app().set_message(s(""));
                self.refresh();
            }
            Err(failure) => self.app().set_message(s(failure.message())),
        }
    }

    fn restart(&self) {
        if !self.flush_quick(false) { return; }
        let state = self.state.borrow();
        if state.activity != Activity::Idle {
            return;
        }
        let Some(target) = install::installed() else {
            self.app().set_update_error(s(en("The installed build is missing.")));
            return;
        };
        let mut next = std::process::Command::new(&target.exe);
        next.arg("gui");
        if let Some(profile) = &state.profile {
            next.arg(format!("--profile={profile}"));
        }
        if let Some(config) = &state.config {
            next.arg("--config").arg(config);
        }
        drop(state);
        self.close_experiments();
        pengvin_gui::controller::window_hidden();
        let _ = self.ui.hide();
        std::thread::spawn(move || {
            let result = open_next(next, &target.exe);
            let restored = result.is_err() && install::roll_back(&target.exe);
            post(move |app| match result {
                Ok(()) => {
                    app.close_browser();
                    let _ = slint::quit_event_loop();
                }
                Err(why) => {
                    let _ = app.ui.show();
                    app.refresh();
                    app.app().set_update_message(s(en("Couldn’t open the new build")));
                    app.app().set_update_error(s(if restored { en("The previous build is active again.").into() } else { why.to_string() }));
                }
            });
        });
    }

    fn christmas_check(&self) {
        self.christmas_on(local_date());
    }

    /// On December 25 the theme turns Christmas in a slow fade. The fade starts before the choice is saved, so the
    /// save never holds it up; with the Christmas theme already on, nothing changes on screen.
    fn christmas_on(&self, date: (i32, u32, u32)) {
        let shown = self.state.borrow().preferences.christmas_due(date);
        if shown {
            show_theme(&self.ui, Theme::Christmas, CHRISTMAS_FADE);
        }
        let switched = self.state.borrow_mut().preferences.christmas_day(date);
        if let Err(failure) = &switched {
            tracing::warn!(why = %failure.message(), "christmas theme not saved");
        }
        // Another window may have turned it on, and the player off again, first: then the saved theme comes back.
        if switched.as_ref().is_ok_and(|&on| on) || shown {
            self.take_preferences();
        }
    }

    fn set_snow(&self, on: bool) {
        let saved = self.state.borrow_mut().preferences.set_snow(on);
        self.preference_saved(saved);
    }

    fn set_christmas_splash(&self, on: bool) {
        let saved = self.state.borrow_mut().preferences.set_christmas_splash(on);
        self.preference_saved(saved);
    }

    /// The language menu's pick: the first choice follows the desktop, the others are the languages in order.
    fn set_language(&self, index: i32) {
        let code = usize::try_from(index - 1).ok().and_then(|index| locale::languages().get(index)).map_or("", |language| language.code);
        let saved = self.state.borrow_mut().preferences.set_language(code);
        self.preference_saved(saved);
    }

    /// The theme changes on screen only once it is saved.
    fn set_theme(&self, theme: Theme) {
        let saved = self.state.borrow_mut().preferences.set_theme(theme);
        self.preference_saved(saved);
    }

    fn preference_saved(&self, saved: Result<(), Failure>) {
        match saved {
            Ok(()) => self.take_preferences(),
            Err(failure) => self.app().set_message(s(failure.message())),
        }
    }

    /// Shows what was just saved, which also holds any change another launcher window made.
    fn take_preferences(&self) {
        let (theme, enabled, channel, source) = {
            let state = self.state.borrow();
            let p = &state.preferences;
            (p.theme(), p.notify_updates(), p.update_channel(), p.update_source().clone())
        };
        show_theme(&self.ui, theme, THEME_FADE);
        let spoken = self.ui.global::<Locale>().get_language();
        show_language(&self.ui, self.state.borrow().preferences.language());
        // The welcome's lists, the pages and the notices about reports hold words filled in Rust: a new language fills
        // them again. Experiments' lists take it when they are next read.
        if self.ui.global::<Locale>().get_language() != spoken {
            self.fill_welcome();
            self.fill();
            self.show_reports();
        }
        self.ui.global::<Ink>().set_snow(self.state.borrow().preferences.snow());
        self.ui.global::<Ink>().set_christmas_splash(self.state.borrow().preferences.christmas_splash());
        show_update_source(&self.ui, &source);
        let mut state = self.state.borrow_mut();
        // A new source clears the last check without starting one: its address is typed a key at a time.
        let moved = state.notices.source != source;
        let switched = state.notices.channel != channel;
        let changed = switched || state.notices.enabled != enabled;
        state.notices.enabled = enabled;
        if moved {
            state.notices.source = source;
            state.notices.check = Check::Idle;
        }
        let switched = switched || moved;
        if switched {
            state.notices.channel = channel;
            state.notices.check = Check::Idle;
        }
        drop(state);
        if switched {
            self.app().set_previous_builds(Default::default());
            self.app().set_installed_notes(s(""));
            self.app().set_update_message(s(""));
            self.app().set_update_error(s(""));
        }
        if changed {
            self.check_updates(switched);
        }
        self.fill_notices();
    }

    fn wire(self: &Rc<Self>) {
        self.ui
            .global::<pengvin_gui::GraphicsHelp>()
            .on_lookup(|key| view::impact(key.as_str()));
        let me = self.clone();
        self.ui.global::<Ink>().on_popup_shown(move || {
            if !pengvin_gui::navigation::window_has_popup(me.ui.window()) {
                me.ui.global::<Ink>().set_active_popup(0);
                me.popup_timer.stop();
                return;
            }
            let weak = Rc::downgrade(&me);
            me.popup_timer.start(slint::TimerMode::Repeated, std::time::Duration::from_millis(32), move || {
                let Some(app) = weak.upgrade() else { return };
                if !pengvin_gui::navigation::window_has_popup(app.ui.window()) {
                    app.ui.global::<Ink>().set_active_popup(0);
                    app.popup_timer.stop();
                }
            });
        });
        self.wire_bindings();
        self.wire_transfer();
        self.wire_optimizer();
        self.wire_welcome();
        self.wire_mods();
        self.wire_privacy();
        self.wire_reports();
        let app = self.app();
        let me = self.clone();
        app.on_navigate(move |page| {
            if me.app().get_page() == Page::Bindings && me.app().get_bindings_dirty() {
                return me.app().set_message(s(en("Save or discard your key changes first.")));
            }
            me.bindings.borrow_mut().take();
            me.state.borrow().log_search.store(true, Ordering::Relaxed);
            me.app().set_focus_key(s(""));
            me.app().set_checks_open(false);
            me.app().set_setup_open(false);
            me.app().set_achievements_open(false);
            me.app().set_fluxer_open(false);
            if me.app().get_page() == Page::Experiments {
                me.dismiss_experiment_detail();
            }
            if me.app().get_page() == Page::Photos {
                me.show_photo(-1, false);
            }
            if page != Page::Details && me.app().get_page() == Page::Details {
                me.reset_replay();
            }
            let access = me.read_access();
            me.app().set_page(page);
            if matches!(page, Page::Settings | Page::Experiments | Page::Profiles) {
                me.flush_quick(true);
            }
            match page {
                Page::Logs => me.fill_logs(),
                Page::Experiments if access == pengvin_link::Access::Experiments => {
                    me.browse_experiments()
                }
                Page::Mods => me.fill_mods(None),
                Page::Captures => me.fill_captures(false),
                Page::Photos => me.fill_photos(false),
                Page::Privacy | Page::Reports => me.read_diagnostics(false),
                Page::Setup => me.show_output(),
                Page::Updates => {
                    me.show_output();
                    me.measure_space();
                }
                Page::Benchmark => {
                    me.fill_benchmarks();
                    me.show_output();
                }
                _ => {}
            }
        });
        let me = self.clone();
        app.on_select_profile(move |index| me.select_profile(usize::try_from(index).unwrap_or(0)));
        let me = self.clone();
        app.on_create_profile(move |name| me.create_profile(&name));
        let me = self.clone();
        app.on_play(move || me.start(Activity::Playing));
        let me = self.clone();
        app.on_select_gpu(move |index| {
            let mut state = me.state.borrow_mut();
            state.gpu = usize::try_from(index).unwrap_or(0).min(state.gpus.len().saturating_sub(1));
            me.app().set_gpu(i32::try_from(state.gpu).unwrap_or(0));
            drop(state);
            me.follow_picked_card();
            // The card notice reads the picked card's lanes, and refresh updates driver, checks, and components.
            me.fill();
            me.refresh();
        });
        let me = self.clone();
        app.on_select_monitor(move |index| {
            let index_usize = usize::try_from(index).unwrap_or(0);
            let detected = me.state.borrow().monitors.len();
            if index_usize <= detected {
                let selected = index_usize
                    .checked_sub(1)
                    .and_then(|i| me.state.borrow().monitors.get(i).map(|(name, _)| name.clone()));
                me.queue_quick_write("display.monitor", selected.map(toml::Value::String));
                me.fill_quick_monitors();
            }
        });
        let me = self.clone();
        app.on_select_console(move |index| {
            if !me.app().get_free() || me.state.borrow().editable().is_none() { return; }
            let console = if index == 0 { Console::SeriesS } else { Console::SeriesX };
            me.queue_quick_write("title.console", pengvin_core::config::shown(&console));
            me.app().set_console_mode(index);
        });
        let me = self.clone();
        app.on_open_checks(move || {
            me.app().set_setup_open(false);
            me.app().set_checks_open(true);
        });
        let me = self.clone();
        app.on_open_setup(move || {
            me.app().set_checks_open(false);
            me.app().set_setup_open(true);
            me.show_output();
        });
        app.on_open_fluxer(|| open(FLUXER_URL));
        let me = self.clone();
        app.on_hide_card_warning(move || {
            let warning = me.card_said();
            me.app().set_card_warning(s(""));
            me.state.borrow_mut().card_hidden = Some(warning);
        });
        let me = self.clone();
        app.on_dismiss_card_warning(move || {
            let warning = me.card_said();
            me.app().set_card_warning(s(""));
            let saved = me.state.borrow_mut().preferences.dismiss_card(&warning);
            me.preference_saved(saved);
        });
        let me = self.clone();
        app.on_benchmark(move || me.start(Activity::Benchmarking(BenchmarkMode::Performance)));
        let me = self.clone();
        app.on_record_frames(move |images| me.start(Activity::Benchmarking(BenchmarkMode::Record { images })));
        self.connect_replay();
        self.wire_priority();
        self.wire_experiments();
        let me = self.clone();
        app.on_export_benchmark(move |id| me.export_benchmark(&id));
        let me = self.clone();
        app.on_open_benchmark(move |id| me.show_details(&id, false));
        let me = self.clone();
        app.on_rename_benchmark(move |id, name| me.rename_benchmark(&id, &name));
        let me = self.clone();
        app.on_delete_benchmark(move |id| me.ask_delete_benchmark(&id));
        let me = self.clone();
        app.on_back_to_benchmark(move || me.back_to_benchmark());
        let me = self.clone();
        app.on_stop(move || {
            let state = me.state.borrow();
            let ui = me.app();
            if state.activity == Activity::Idle || ui.get_stopping() || child::stopped() { return; }
            let job = state.job_id;
            ui.set_stopping(true);
            child::stop();
            let weak = Rc::downgrade(&me);
            slint::Timer::single_shot(std::time::Duration::from_secs(8), move || {
                if let Some(app) = weak.upgrade() && app.state.borrow().job_id == job && app.app().get_stopping() {
                    app.app().set_force_available(true);
                }
            });
        });
        let me = self.clone();
        app.on_force_stop(move || {
            if me.app().get_force_available() && me.app().get_stopping() && me.state.borrow().activity != Activity::Idle {
                me.app().set_force_available(false);
                child::stop();
            }
        });
        let step_of = |component| match component {
            Component::Mesa => Step::Mesa,
            Component::Fsr4 => Step::Fsr4,
            Component::FsrMfg => Step::FsrMfg,
            Component::RayRegeneration => Step::RayRegeneration,
            Component::Dlss => Step::Dlss,
            Component::Dlssg => Step::Dlssg,
            Component::Xess => Step::Xess,
            Component::Xefg => Step::Xefg,
            Component::ApexNr => Step::ApexNr,
            Component::Dlssnr => Step::Dlssnr,
        };
        let me = self.clone();
        app.on_setup(move |component| {
            me.start(Activity::SettingUp(step_of(component)));
        });
        let me = self.clone();
        app.on_remove_component(move |component| {
            me.start(Activity::Removing(step_of(component)));
        });
        let me = self.clone();
        app.on_choose_model(move || {
            let title = worded(&me.ui, en("Choose nvngx_dlssnr.dll {versions}, or its ZIP"), &[("versions", &said(setup::dlssnr::VERSIONS, &[]))]);
            if let Some(file) = pengvin_gui::pick_file(&title) {
                me.start_job(Activity::SettingUp(Step::Dlssnr), None, Vec::new(), Some(file));
            }
        });
        let me = self.clone();
        app.on_update(move || me.start(Activity::Updating));
        let me = self.clone();
        app.on_review_cleanup(move |which| me.review_cleanup(which));
        let me = self.clone();
        app.on_confirm_cleanup(move || me.confirm_cleanup());
        let me = self.clone();
        app.on_cancel_cleanup(move || me.cancel_cleanup());
        let me = self.clone();
        app.on_restore_build(move |index| {
            if let Some(build) = me.app().get_previous_builds().row_data(index as usize) {
                me.start_job(Activity::Updating, Some(build.id.to_string()), Vec::new(), None);
            }
        });
        let me = self.clone();
        app.on_check_updates(move || me.check_updates(true));
        let me = self.clone();
        app.on_remove_shortcut(move || {
            match install::remove_shortcut() {
                Ok(()) => me.success(en("Shortcut removed.").to_owned()),
                Err(failure) => me.app().set_message(s(failure.message())),
            }
            me.app().set_has_shortcut(install::has_shortcut());
        });
        let me = self.clone();
        app.on_add_shortcut(move || {
            match install::add_shortcut() {
                Ok(()) => me.success(en("Shortcut added.").to_owned()),
                Err(failure) => me.app().set_message(s(failure.message())),
            }
            me.app().set_has_shortcut(install::has_shortcut());
        });
        let me = self.clone();
        app.on_restart(move || me.restart());
        let me = self.clone();
        app.on_set_update_notice(move |enabled| {
            let saved = me.state.borrow_mut().preferences.set_notify_updates(enabled);
            me.preference_saved(saved);
        });
        let me = self.clone();
        app.on_set_unstable_updates(move |unstable| {
            let channel = if unstable { Channel::Unstable } else { Channel::Stable };
            if !me.app().get_free() || me.state.borrow().notices.channel == channel {
                return;
            }
            let saved = me.state.borrow_mut().preferences.set_update_channel(channel);
            me.preference_saved(saved);
        });
        let me = self.clone();
        app.on_set_theme(move |theme| me.set_theme(theme));
        let me = self.clone();
        app.on_set_language(move |index| me.set_language(index));
        let me = self.clone();
        app.on_set_snow(move |on| me.set_snow(on));
        let me = self.clone();
        app.on_set_christmas_splash(move |on| me.set_christmas_splash(on));
        let me = self.clone();
        app.on_set_update_source(move |host, address, fetch, command| {
            use install::{Fetch, Host};
            let source = install::UpdateSource {
                host: [Host::Radicle, Host::GitHub, Host::GitLab, Host::Custom].get(host as usize).copied().unwrap_or_default(),
                address: address.to_string(),
                fetch: [Fetch::Git, Fetch::Gh, Fetch::Custom].get(fetch as usize).copied().unwrap_or_default(),
                command: command.to_string(),
            };
            if !me.app().get_free() || *me.state.borrow().preferences.update_source() == source {
                return;
            }
            let saved = me.state.borrow_mut().preferences.set_update_source(source);
            me.preference_saved(saved);
        });
        let me = self.clone();
        app.on_repair_config(move || me.repaired());
        let me = self.clone();
        app.on_refresh(move || me.refresh());
        app.on_open(|path| open(&path));
        let me = self.clone();
        app.on_choose_game(move || me.pick("game", en("Choose title folder")));
        let me = self.clone();
        app.on_add_to_steam(move |title, chosen| {
            if !me.app().get_free() || me.app().get_adding_to_steam() {
                return;
            }
            let (config, profile, game) = {
                let state = me.state.borrow();
                // A profile picked from the list: the first is the default one, the rest the named ones in order.
                let profile = match usize::try_from(chosen) {
                    Err(_) => state.profile.clone(),
                    Ok(0) => None,
                    Ok(at) => match state.snapshot.as_ref().and_then(|snapshot| snapshot.profiles().get(at - 1).cloned()) {
                        Some(name) => Some(name),
                        None => return,
                    },
                };
                let game = state.snapshot.as_ref().and_then(|snap| snap.loaded.as_ref().ok())
                    .and_then(|loaded| loaded.resolved.settings.game.as_deref()).map(Path::to_path_buf);
                (state.config.clone().unwrap_or_else(pengvin_core::paths::config_file), profile, game)
            };
            me.app().set_adding_to_steam(true);
            std::thread::spawn(move || {
                use install::steam::{Shortcut, Target};
                let target = if title { Target::Title } else { Target::Launcher };
                let result = Shortcut::new(target, &config, profile.as_deref(), game.as_deref()).and_then(|shortcut| shortcut.add());
                post(move |app| {
                    app.app().set_adding_to_steam(false);
                    app.app().set_message(s(match result {
                        Ok(()) => en("Added to Steam; open Steam to see it in your library.").to_owned(),
                        Err(error) => worded(&app.ui, en("Could not add to Steam: {error}"), &[("error", &format!("{error:#}"))]),
                    }));
                });
            });
        });
        let me = self.clone();
        app.on_choose_path(move |key| me.pick(&key, &key));
        let me = self.clone();
        app.on_set_switch(move |key, on| me.write(&key.to_string(), Some(&toml::Value::Boolean(on))));
        let me = self.clone();
        app.on_set_text(move |key, raw| me.set_text(&key.to_string(), &raw));
        let me = self.clone();
        app.on_set_number(move |key, value| me.set_text(&key.to_string(), &((f64::from(value) * 1e4).round() / 1e4).to_string()));
        let me = self.clone();
        app.on_choose(move |key, index| me.choose(&key.to_string(), usize::try_from(index).unwrap_or(usize::MAX)));
        let me = self.clone();
        app.on_clear(move |key| me.write(&key.to_string(), None));
        let me = self.clone();
        app.on_reset_group(move || me.reset_group());
        let me = self.clone();
        app.on_export_settings(move || me.open_export());
        let me = self.clone();
        app.on_import_settings(move || {
            if let Some(file) = pengvin_gui::pick_file(&worded(&me.ui, en("Import settings"), &[])) {
                me.open_import(&file);
            }
        });
        let me = self.clone();
        app.on_import_saves(move || me.import_saves());
        let me = self.clone();
        app.on_accept_confirm(move || me.accept_confirm());
        let me = self.clone();
        app.on_cancel_confirm(move || me.cancel_confirm());
        let me = self.clone();
        app.on_edit_setting(move |key| me.edit_setting(&key));
        let me = self.clone();
        app.on_select_group(move |group| {
            me.app().set_focus_key(s(""));
            {
                let mut state = me.state.borrow_mut();
                state.group = group.to_string();
                state.query.clear();
            }
            me.fill_settings();
            // A monitor plugged in while the window kept focus shows up when another group is opened.
            me.read_monitors();
        });
        let me = self.clone();
        app.on_search_settings(move |query| {
            me.app().set_focus_key(s(""));
            me.state.borrow_mut().query = query.to_string();
            me.fill_settings();
        });
        let me = self.clone();
        app.on_toggle_diagnostics(move |on| {
            me.state.borrow_mut().diagnostics = on;
            me.fill_settings();
        });
        let me = self.clone();
        app.on_open_capture(move |path| {
            let file = if path.is_empty() { pengvin_gui::pick_file(&worded(&me.ui, en("Open performance capture"), &[])) } else { Some(PathBuf::from(path.as_str())) };
            if let Some(file) = file {
                me.read_capture(file, false);
            }
        });
        let me = self.clone();
        app.on_export_capture(move || me.export_capture());
        let me = self.clone();
        app.on_show_photo(move |row| me.show_photo(row, false));
        let me = self.clone();
        app.on_save_photo(move |row| me.save_photo(row));
        let me = self.clone();
        app.on_delete_photo(move |row| me.delete_photo(row, false));
        app.on_open_photos(photos::open_folder);
        let me = self.clone();
        app.on_open_log(move |item| {
            {
                let mut state = me.state.borrow_mut();
                state.opened = if item.live { Opened::Live } else { Opened::File(PathBuf::from(item.path.as_str())) };
            }
            me.show_log();
        });
        let me = self.clone();
        app.on_open_run_log(move || me.open_run_log());
        let me = self.clone();
        app.on_filter_log(move |index| {
            me.state.borrow_mut().level = usize::try_from(index).unwrap_or(0).min(logs::LEVELS.len() - 1);
            me.show_log();
        });
        let me = self.clone();
        app.on_search_log(move |_| me.show_log());
        let me = self.clone();
        app.on_open_achievements(move || {
            me.state.borrow_mut().revealed_achievements.clear();
            me.reload_achievements();
            me.app().set_achievements_edit(false);
            me.app().set_achievements_reset_confirm(false);
            me.app().set_achievements_reset_seconds(3);
            if !me.app().get_achievements_syncing() {
                me.app().set_achievements_populate_open(false);
                me.app().set_achievements_sync_error(s(""));
            }
            me.app().set_achievements_open(true);
        });
        let me = self.clone();
        app.on_close_achievements(move || {
            if me.app().get_achievements_syncing() {
                return;
            }
            me.state.borrow_mut().revealed_achievements.clear();
            me.app().set_achievements_reset_confirm(false);
            me.app().set_achievements_populate_open(false);
            me.app().set_achievements_sync_error(s(""));
            me.app().set_achievements_edit(false);
            me.app().set_achievements_open(false);
        });
        let me = self.clone();
        app.on_toggle_achievements_edit(move || {
            let next = !me.app().get_achievements_edit();
            me.app().set_achievements_edit(next);
            if !next {
                me.app().set_achievements_reset_confirm(false);
            }
        });
        let me = self.clone();
        app.on_toggle_achievement(move |id| {
            let id = id.to_string();
            let (profile, currently_unlocked) = {
                let st = me.state.borrow();
                let unlocked = st
                    .snapshot
                    .as_ref()
                    .and_then(|snap| snap.achievements.iter().find(|a| a.id == id))
                    .is_some_and(|a| a.unlocked);
                (st.profile.clone(), unlocked)
            };
            if let Err(error) = pengvin_win32::achievements::set_unlocked_manual(profile.as_deref(), &id, !currently_unlocked) {
                return me.app().set_message(s(worded(&me.ui, en("Could not save achievements: {error}"), &[("error", &error.to_string())])));
            }
            me.reload_achievements();
        });
        let me = self.clone();
        app.on_reveal_achievement(move |id| {
            me.state.borrow_mut().revealed_achievements.insert(id.to_string());
            me.fill_achievements();
        });
        let me = self.clone();
        app.on_set_achievements_filter(move |idx| {
            me.state.borrow_mut().achievements_filter = idx;
            me.fill_achievements();
        });
        let me = self.clone();
        app.on_ask_reset_achievements(move || {
            me.app().set_achievements_reset_seconds(3);
            me.app().set_achievements_reset_confirm(true);
        });
        let me = self.clone();
        app.on_cancel_reset_achievements(move || {
            me.app().set_achievements_reset_confirm(false);
            me.app().set_achievements_reset_seconds(3);
        });
        let me = self.clone();
        app.on_confirm_reset_achievements(move || {
            let profile = me.state.borrow().profile.clone();
            if let Err(error) = pengvin_win32::achievements::reset_profile(profile.as_deref()) {
                me.app().set_achievements_reset_confirm(false);
                return me.app().set_message(s(worded(&me.ui, en("Could not reset achievements: {error}"), &[("error", &error.to_string())])));
            }
            me.state.borrow_mut().revealed_achievements.clear();
            me.app().set_achievements_reset_confirm(false);
            me.app().set_achievements_reset_seconds(3);
            me.reload_achievements();
        });
        let me = self.clone();
        app.on_open_populate_achievements(move || {
            me.app().set_achievements_sync_error(s(""));
            me.app().set_achievements_populate_open(true);
        });
        let me = self.clone();
        app.on_cancel_populate_achievements(move || {
            if !me.app().get_achievements_syncing() {
                me.app().set_achievements_populate_open(false);
                me.app().set_achievements_sync_error(s(""));
            }
        });
        let me = self.clone();
        app.on_submit_populate_achievements(move |api_key| {
            if me.app().get_achievements_syncing() {
                return;
            }
            let key = api_key.to_string();
            let game_dir = me
                .state
                .borrow()
                .snapshot
                .as_ref()
                .and_then(|snap| snap.loaded.as_ref().ok())
                .and_then(|loaded| loaded.resolved.settings.game.as_deref())
                .map(Path::to_path_buf);
            me.app().set_achievements_sync_error(s(""));
            me.app().set_achievements_syncing(true);
            std::thread::spawn(move || {
                let res = crate::openxbl::fetch_and_populate(game_dir.as_deref(), &key);
                post(move |app| {
                    app.app().set_achievements_syncing(false);
                    match res {
                        Ok(_count) => {
                            app.app().set_achievements_api_key(s(""));
                            app.app().set_achievements_populate_open(false);
                            app.app().set_achievements_sync_error(s(""));
                            app.reload_achievements();
                        }
                        Err(err) => {
                            app.app().set_achievements_sync_error(s(err));
                        }
                    }
                });
            });
        });
        let me = self.clone();
        self.ui.window().on_winit_window_event(move |_, event| {
            pengvin_gui::controller::window_event(&me.ui, event);
            me.window_event(event);
            if me.app().get_page() == Page::Experiments && me.experiment_back(event) {
                return EventResult::PreventDefault;
            }
            EventResult::Propagate
        });
        self.ui.on_minimize_requested(pengvin_gui::window::minimize(self.ui.as_weak()));
        let me = self.clone();
        self.ui.window().on_close_requested(move || {
            if me.app().get_page() == Page::Bindings && me.app().get_bindings_dirty() {
                me.app().set_message(s(en("Save or discard your key changes first.")));
                return CloseRequestResponse::KeepWindowShown;
            }
            if !me.flush_quick(false) && me.state.borrow().activity == Activity::Idle {
                me.ask_discard();
                return CloseRequestResponse::KeepWindowShown;
            }
            me.close_experiments();
            me.close_browser();
            if me.state.borrow().activity == Activity::Idle {
                let _ = slint::quit_event_loop();
            } else {
                me.state.borrow_mut().closing = true;
                if me.app().get_preparing() {
                    me.app().invoke_stop();
                }
            }
            pengvin_gui::controller::window_hidden();
            CloseRequestResponse::HideWindow
        });
    }
}

fn report_saved(measured: bool) -> &'static str {
    if measured {
        en("Report saved.")
    } else {
        en("The benchmark ended without FPS results.")
    }
}

fn screenshots(app: &App, surface: &pengvin_gui::Offscreen, folder: &Path) -> std::io::Result<()> {
    let card = |vendor, device, name: &str, integrated, local_vram_mib| Adapter {
        vendor,
        device,
        name: name.to_owned(),
        integrated,
        local_vram_mib,
        preference: 0,
    };
    app.show_gpus(vec![
        card(
            0x1002,
            0x744c,
            "AMD Radeon RX 7900 XTX (RADV NAVI31)",
            false,
            24 * 1024,
        ),
        card(0x10de, 0x2487, "NVIDIA GeForce RTX 3060", false, 12 * 1024),
        card(
            0x1002,
            0x13c0,
            "AMD Ryzen 9 9950X3D 16-Core Processor (RADV RAPHAEL_MENDOCINO)",
            true,
            0,
        ),
    ]);
    let pages = [
        ("home", Page::Home),
        ("profiles", Page::Profiles),
        ("settings", Page::Settings),
        ("logs", Page::Logs),
        ("captures", Page::Captures),
        ("photos", Page::Photos),
        ("updates", Page::Updates),
        ("benchmark", Page::Benchmark),
        ("experiments", Page::Experiments),
        ("mods", Page::Mods),
    ];
    let capture = |name: &str| -> std::io::Result<()> {
        let path = folder.join(format!("{name}.png"));
        surface.save(&path)?;
        println!("{}", path.display());
        Ok(())
    };
    for (name, page) in pages {
        app.app().set_page(page);
        if page == Page::Captures { app.fill_captures(true); }
        if page == Page::Mods { app.fill_mods_now(); }
        if page == Page::Benchmark {
            app.show_history(benchmark::history(&benchmark::folder()));
        }
        capture(name)?;
    }
    if app.app().get_group() == "Graphics" {
        app.app().set_page(Page::Settings);
        let optimizer = app.ui.global::<pengvin_gui::Optimizer>();
        optimizer.invoke_open();
        if optimizer.get_opened() {
            capture("optimizer-setup")?;
            pengvin_gui::navigation::activate(&app.ui, "About Upscaler")?;
            capture("optimizer-help")?;
            app.ui.global::<pengvin_gui::GraphicsHelp>().set_active(0);
            optimizer.invoke_suggest();
            capture("optimizer-review")?;
            if optimizer.get_reviewing() {
                let ui = app.app();
                optimizer.set_progress(s("City test 1 of 3"));
                ui.set_activity(Shown::Benchmarking);
                ui.set_stopping(true);
                ui.set_force_available(true);
                capture("optimizer-stop")?;
                ui.set_force_available(false);
                ui.set_stopping(false);
                ui.set_activity(Shown::Idle);
            }
            optimizer.invoke_close();
        }
    }
    // The newest photo shown large, when there is one.
    app.app().set_page(Page::Photos);
    app.show_photo(0, true);
    if app.app().get_photo_zoomed() == 0 {
        let path = folder.join("photo-view.png");
        surface.save(&path)?;
        println!("{}", path.display());
    }
    app.show_photo(-1, true);
    use crate::priority::{State as Priority, Status};
    app.ui.global::<pengvin_gui::Privacy>().set_notice_hidden(true);
    app.app().set_page(Page::Home);
    app.show_priority(Status { state: Priority::Off, other: None });
    app.app().set_priority_invite(true);
    let path = folder.join("home-priority.png");
    surface.save(&path)?;
    println!("{}", path.display());
    app.edit_setting("title.affinity");
    for (name, state) in [("settings-hardware", Priority::Missing), ("settings-priority-off", Priority::Off), ("settings-priority-on", Priority::On)] {
        app.show_priority(Status { state, other: None });
        app.app().set_priority_invite(false);
        let path = folder.join(format!("{name}.png"));
        surface.save(&path)?;
        println!("{}", path.display());
    }
    app.show_priority(Status::default());
    // The Controls section is not out yet; its picture goes with the work in progress.
    app.app().set_page(Page::Settings);
    app.app().set_controls_ready(true);
    for (name, device) in [("controls", 0), ("controls-dualsense", 1), ("controls-ds4", 2), ("controls-switch", 3), ("controls-steam", 4), ("controls-keyboard", 5)] {
        pengvin_gui::navigation::activate(&app.ui, "Controls")?;
        app.app().set_controls_device(device);
        let path = folder.join(format!("{name}.png"));
        surface.save(&path)?;
        println!("{}", path.display());
    }
    app.app().set_controls_ready(false);
    pengvin_gui::navigation::activate(&app.ui, "Import and export")?;
    let path = folder.join("settings-transfer.png");
    surface.save(&path)?;
    println!("{}", path.display());
    // The disk space card as an installed build shows it, and the dialog each Remove… opens.
    let restart_offered = app.app().get_restart_offered();
    app.app().set_has_install(true);
    app.app().set_restart_offered(false);
    app.measure_space_now();
    app.app().set_page(Page::Updates);
    for (name, which) in [("updates-space", None), ("cleanup-builds", Some(0)), ("cleanup-logs", Some(1))] {
        if let Some(which) = which {
            app.review_cleanup(which);
        }
        let path = folder.join(format!("{name}.png"));
        surface.save(&path)?;
        println!("{}", path.display());
        app.cancel_cleanup();
    }
    app.app().set_has_install(false);
    app.app().set_restart_offered(restart_offered);
    app.app().set_setup_open(true);
    let setup_path = folder.join("setup.png");
    surface.save(&setup_path)?;
    println!("{}", setup_path.display());
    app.app().set_setup_open(false);
    // The first run, on a PC with a 5120 × 2160 display, a folder picked and one place to bring saves from.
    app.show_monitors(vec![("DP-1".to_owned(), Some(144))], std::collections::HashMap::new);
    app.state.borrow_mut().monitor_sizes = vec![Some((5120, 2160))];
    let gpu = app.state.borrow().gpu;
    app.state.borrow_mut().welcome = Some(welcome::Welcome::screenshot(gpu));
    app.fill_welcome();
    app.app().set_welcome_open(true);
    for step in 0..5 {
        app.app().set_welcome_step(step);
        let path = folder.join(format!("welcome-{step}.png"));
        surface.save(&path)?;
        println!("{}", path.display());
    }
    app.app().set_welcome_open(false);
    app.state.borrow_mut().welcome = None;
    app.app().set_page(Page::Settings);
    app.app().set_settings_section(1);
    for (name, open) in [("appearance", false), ("ray-tracing-warning", true)] {
        app.app().set_rt_warning_open(open);
        let path = folder.join(format!("{name}.png"));
        surface.save(&path)?;
        println!("{}", path.display());
    }
    app.app().set_rt_warning_open(false);
    // Another update source, on GitHub with a custom fetch.
    let restart = app.app().get_restart_offered();
    app.app().set_restart_offered(false);
    app.app().set_update_host(1);
    app.app().set_update_fetch(2);
    app.app().set_page(Page::Updates);
    let path = folder.join("updates-source.png");
    surface.save(&path)?;
    println!("{}", path.display());
    app.app().set_restart_offered(restart);
    app.app().set_update_host(0);
    app.app().set_update_fetch(0);
    app.app().set_page(Page::Settings);
    app.app().set_settings_section(0);
    app.app().set_page(Page::Home);
    app.app().set_checks_open(true);
    let checks_path = folder.join("checks.png");
    surface.save(&checks_path)?;
    println!("{}", checks_path.display());
    // The same checks on a card with resizable BAR off and half its PCIe lanes.
    let link = crate::run::bus::Link {
        lanes: 8, card_lanes: 16, slot_lanes: Some(8), speed: Some(16.0), card_speed: Some(16.0), slot_speed: Some(32.0),
        cause: crate::run::bus::Cause::Drive("0000:05:00.0".into()),
    };
    let short = crate::run::bus::Bus { vendor: 0x1002, window: 256 << 20, memory: Some(16 << 30), lanes: Some(8), narrowed: Some((8, 16)), link: Some(link) };
    // The notice follows the card picked on Home, read from this PC; without one it reads the snapshot's.
    let picked = std::mem::take(&mut app.state.borrow_mut().gpus);
    let swap = |bus| {
        let mut state = app.state.borrow_mut();
        let loaded = state.snapshot.as_mut().and_then(|snapshot| snapshot.loaded.as_mut().ok());
        loaded.map(|loaded| std::mem::replace(&mut loaded.bus, bus)).flatten()
    };
    let was = swap(Some(short));
    app.fill();
    let short_path = folder.join("checks-short-card.png");
    surface.save(&short_path)?;
    println!("{}", short_path.display());
    app.app().set_checks_open(false);
    let short_path = folder.join("home-short-card.png");
    surface.save(&short_path)?;
    println!("{}", short_path.display());
    app.app().set_lanes_open(true);
    let details_path = folder.join("home-card-details.png");
    surface.save(&details_path)?;
    println!("{}", details_path.display());
    app.app().set_lanes_open(false);
    app.app().set_checks_open(true);
    swap(was);
    app.state.borrow_mut().gpus = picked;
    // The same checks with a DualSense whose hidraw node this user may not write.
    let controller = crate::run::plan::Controller {
        name: "Sony Interactive Entertainment DualSense Edge Wireless Controller".to_owned(),
        off: "Trigger effects and the light bar are off",
        rule: pengvin_core::paths::data_home().join("udev/70-dualsense.rules"),
    };
    let notes = |add: Option<crate::run::plan::Note>| {
        let mut state = app.state.borrow_mut();
        let loaded = state.snapshot.as_mut().and_then(|snapshot| snapshot.loaded.as_mut().ok());
        if let Some(Ok(notes)) = loaded.map(|loaded| loaded.plan.as_mut()) {
            match add {
                Some(note) => notes.push(note),
                None => notes.retain(|note| !matches!(note, crate::run::plan::Note::Controller(_))),
            }
        }
    };
    notes(Some(crate::run::plan::Note::Controller(controller)));
    app.fill();
    let controller_path = folder.join("checks-controller.png");
    surface.save(&controller_path)?;
    println!("{}", controller_path.display());
    notes(None);
    app.fill();
    app.app().set_checks_open(false);
    app.app().set_fluxer_open(true);
    let fluxer_path = folder.join("fluxer.png");
    surface.save(&fluxer_path)?;
    println!("{}", fluxer_path.display());
    app.app().set_fluxer_open(false);
    // Home on a build from the unstable channel, with the moon.
    app.app().set_page(Page::Home);
    let was = app.app().get_on_unstable();
    app.app().set_on_unstable(true);
    let path = folder.join("home-unstable.png");
    surface.save(&path)?;
    println!("{}", path.display());
    app.app().set_on_unstable(was);
    // The new-profile form, open with a name typed in.
    app.app().set_page(Page::Profiles);
    app.app().set_new_profile_name(s("home"));
    let path = folder.join("profile-new.png");
    surface.save(&path)?;
    println!("{}", path.display());
    app.app().set_new_profile_name(s(""));
    app.app().set_page(Page::Experiments);
    app.lab().set_gpu(s("AMD Radeon RX 9070 XT"));
    app.lab().set_ready(true);
    app.lab().set_experiments(view::model(vec![
        pengvin_gui::RunOffer {
            key: s("1"),
            title: s("Shader cache comparison"),
            purpose: s("Shader preparation time"),
            gpu: s("AMD Radeon RX 9070 XT"),
            estimate: s("~18 min"),
            facts: view::model(vec![
                experiments::fact("Source", "Build 1\nBuild 2"),
                experiments::fact("Shader cache", "Cold"),
                experiments::fact("Shares", "Shader compilation"),
            ]),
            ..Default::default()
        },
        pengvin_gui::RunOffer {
            key: s("2"),
            title: s("AMD GPU performance"),
            purpose: s("Average FPS, 1% low and frame times"),
            gpu: s("AMD Radeon RX 9070 XT"),
            estimate: s("~7 min"),
            ..Default::default()
        },
    ]));
    surface.save(&folder.join("experiments.png"))?;
    pengvin_gui::navigation::activate(&app.ui, "Automatic runs")?;
    surface.save(&folder.join("experiments-confirm.png"))?;
    pengvin_gui::navigation::dismiss_popup(&app.ui);
    use pengvin_experiments::session::{
        Event, FrameProgress, Mode, Pace, Progress, RouteProgress, Stage,
    };
    app.experiment_event(Event::Progress {
        id: 1,
        device: false,
        title: "Shader cache comparison".into(),
        progress: Progress {
            stage: Stage::Benchmarking,
            mode: Mode::Performance,
            pass: 2,
            total: 2,
            elapsed: 134,
            stage_started: Some(37),
            shaders: None,
            frames: Some(FrameProgress {
                done: 3659,
                advanced: 134,
                pace: Some(Pace {
                    expected: 354,
                    route: Some(RouteProgress { permille: 200, advanced: 133 }),
                }),
            }),
        },
        tasks: None,
    });
    surface.save(&folder.join("experiments-running.png"))?;
    if let Some(export) = benchmark::exports(&benchmark::folder()).first() {
        app.app().set_page(Page::Benchmark);
        app.app().set_frame_options(true);
        surface.save(&folder.join("benchmark-frames.png"))?;
        app.app().set_frame_options(false);
        app.show_details(&export.run_id, true);
        let replay = app.ui.global::<pengvin_gui::Replay>();
        if replay.get_shown() {
            surface.save(&folder.join("frame-replay.png"))?;
            replay.set_shown(false);
        }
        let path = folder.join("details.png");
        surface.save(&path)?;
        println!("{}", path.display());
    }
    reports::screenshots(app, surface, folder)
}

fn show_update_source(ui: &AppWindow, source: &install::UpdateSource) {
    use install::{Fetch, Host};
    let app = ui.global::<Ui>();
    app.set_update_host(match source.host {
        Host::Radicle => 0,
        Host::GitHub => 1,
        Host::GitLab => 2,
        Host::Custom => 3,
    });
    app.set_update_address(s(&source.address));
    app.set_update_fetch(match source.fetch {
        Fetch::Git => 0,
        Fetch::Gh => 1,
        Fetch::Custom => 2,
    });
    app.set_update_command(s(&source.command));
}

/// A theme change fades over from the theme on screen. The fade's start is set with the theme, so no frame shows the
/// new theme at full strength before the fade begins.
fn show_theme(ui: &AppWindow, theme: Theme, fade: std::time::Duration) {
    let ink = ui.global::<Ink>();
    if ink.get_theme() != theme && ink.get_motion() {
        if theme == ink.get_from_theme() && ink.get_fade() == 0.0 {
            // Back before any of the fade showed: the window never sees a theme change, so nothing would end the fade.
            ink.set_fade(1.0);
        } else {
            ink.set_from_theme(ink.get_theme());
            ink.set_fade(0.0);
            ink.set_fade_time(fade.as_millis() as i64);
        }
    }
    ink.set_theme(theme);
}

/// English text with values in its placeholders, in the window's language as it shows. For a banner, a status or a
/// file dialog written once from one of many places, where a property for each value would only go stale.
fn worded(ui: &AppWindow, text: &str, values: &[(&str, &str)]) -> String {
    let language = ui.global::<Locale>().get_language();
    values.iter().fold(locale::lookup(&language, text), |said, (name, value)| locale::fill(&said, name, value))
}

thread_local! {
    /// The code of the language the windows speak, for words put together in Rust away from any window.
    static SPOKEN: RefCell<String> = const { RefCell::new(String::new()) };
}

/// What `say` gives while the windows speak the language `code` names.
#[cfg(test)]
fn speaking<T>(code: &str, say: impl FnOnce() -> T) -> T {
    SPOKEN.with_borrow_mut(|spoken| *spoken = code.into());
    let said = say();
    SPOKEN.with_borrow_mut(String::clear);
    said
}

/// English text with values in its placeholders, in the language the windows speak. For a label built from parts
/// (a name and a number, a setup and a measure), which `Locale.t` could no longer find whole.
pub(crate) fn said(text: &str, values: &[(&str, &str)]) -> String {
    let language = SPOKEN.with_borrow(Clone::clone);
    values.iter().fold(locale::lookup(&language, text), |said, (name, value)| locale::fill(&said, name, value))
}

/// Gives a small window of its own the launcher's theme and language, or the defaults when its preferences can't be
/// read.
pub(crate) fn dress(ink: Ink<'_>, locale: Locale<'_>) {
    let preferences = Preferences::load().unwrap_or_else(|_| Preferences::fresh(preferences::file()));
    ink.set_theme(preferences.theme());
    speak(locale, preferences.language());
}

/// Shows a window's text in the language `code` names, the desktop's when it is empty or no longer bundled. A test's
/// window speaks English on every desktop.
pub(crate) fn speak(locale: Locale<'_>, code: &str) {
    locale.on_lookup(|code, source| locale::lookup(&code, &source).into());
    locale.on_fill(|text, name, value| locale::fill(&text, &name, &value).into());
    let code = if cfg!(test) && code.is_empty() { "en" } else { locale::chosen(code).code };
    SPOKEN.with_borrow_mut(|spoken| *spoken = code.into());
    locale.set_language(code.into());
}

/// Speaks the main window in `code`'s language and marks it in the settings' language menu.
fn show_language(ui: &AppWindow, code: &str) {
    speak(ui.global::<Locale>(), code);
    let names: Vec<slint::SharedString> =
        std::iter::once(en("System language").into()).chain(locale::languages().iter().map(|language| language.name.as_str().into())).collect();
    let app = ui.global::<Ui>();
    app.set_languages(ModelRc::new(VecModel::from(names)));
    let index = locale::languages().iter().position(|language| !code.is_empty() && language.code == code);
    app.set_language_index(index.map_or(0, |index| index as i32 + 1));
}

/// How long a theme picked by hand takes to fade in, and the Christmas theme turning itself on.
const THEME_FADE: std::time::Duration = std::time::Duration::from_millis(450);
const CHRISTMAS_FADE: std::time::Duration = std::time::Duration::from_secs(5);

/// The launcher's state around its window, wired to it and with the parts that never change filled in.
fn assemble(ui: AppWindow, preferences: Preferences, config: Option<PathBuf>, profile: Option<String>, group: Option<String>) -> Rc<App> {
    show_language(&ui, preferences.language());
    ui.global::<Ink>().set_theme(preferences.theme());
    ui.global::<Ink>().set_snow(preferences.snow());
    ui.global::<Ink>().set_christmas_splash(preferences.christmas_splash());
    show_update_source(&ui, preferences.update_source());
    let notices = Notices {
        enabled: preferences.notify_updates(),
        channel: preferences.update_channel(),
        source: preferences.update_source().clone(),
        check_id: 0,
        check: Check::Idle,
    };
    let app = Rc::new(App {
        bindings: RefCell::default(),
        transfer: RefCell::default(),
        optimizer: RefCell::default(),
        desk: RefCell::default(),
        mods: RefCell::new(mods::Shelf::new(pengvin_core::paths::mods())),
        capture: RefCell::default(),
        replay: RefCell::default(),
        ui,
        state: RefCell::new(State {
            card_hidden: None,
            monitor_sizes: Vec::new(),
            welcome: None,
            config,
            profile,
            snapshot: None,
            reading: 0,
            activity: Activity::Idle,
            stage: String::new(),
            watch: None,
            job_id: 0,
            monitors: Vec::new(),
            monitor_names: std::collections::HashMap::new(),
            pending_quick: Default::default(),
            quick_write_token: 0,
            settle_token: 0,
            history_loading: false,
            history_pending: false,
            benchmark_report: None,
            benchmark_measured: false,
            output: Output::default(),
            progress: 0.0,
            shaders: shaders::Preparation::default(),
            failed: None,
            group: group.unwrap_or_default(),
            diagnostics: false,
            query: String::new(),
            listed: None,
            files: Vec::new(),
            opened: Opened::None,
            log_search: Arc::default(),
            level: 0,
            log_view: None,
            notices,
            preferences,
            neural: None,
            gpus: Vec::new(),
            gpu: 0,
            closing: false,
            confirming: None,
            achievements_filter: 0,
            revealed_achievements: std::collections::HashSet::new(),
            achievement_icons: std::collections::HashMap::new(),
            photos: photos::Photos::default(),
            icons_loading: false,
            space: space::Space::default(),
            first_run: true,
            settings_reset: 0,
        }),
        feed: Arc::new(Feed::default()),
        update_timer: slint::Timer::default(),
        experiment_timer: slint::Timer::default(),
        popup_timer: slint::Timer::default(),
        christmas_timer: slint::Timer::default(),
        experiment_shaders: Default::default(),
        experiments: RefCell::new(None),
        studio_data: Default::default(),
        settings: Rc::new(VecModel::default()),
    });
    APP.with(|slot| *slot.borrow_mut() = Some(app.clone()));
    app.wire();
    let shown = app.app();
    shown.set_fluxer_url(s(FLUXER_URL));
    shown.set_settings(ModelRc::from(app.settings.clone()));
    shown.set_log_levels(strings(logs::LEVELS.map(|(label, _)| label)));
    // December 25 puts on the Christmas theme once, also when it comes while the launcher is open.
    app.christmas_check();
    let me = Rc::downgrade(&app);
    app.christmas_timer.start(slint::TimerMode::Repeated, std::time::Duration::from_secs(60), move || {
        if let Some(app) = me.upgrade() {
            app.christmas_check();
        }
    });
    app
}

/// Today's local date as year, month, day.
pub fn local_date() -> (i32, u32, u32) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs() as libc::time_t);
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: localtime_r fills `tm` from a valid time.
    unsafe { libc::localtime_r(&now, &mut tm) };
    (tm.tm_year + 1900, (tm.tm_mon + 1) as u32, tm.tm_mday as u32)
}

fn open_next(mut next: std::process::Command, exe: &Path) -> std::io::Result<()> {
    use std::io::Read;
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixStream;
    if !exe.parent().is_some_and(|dir| dir.join("source").is_dir()) {
        next.spawn()?;
        return Ok(());
    }
    let (mut receiver, sender) = UnixStream::pair()?;
    receiver.set_read_timeout(Some(std::time::Duration::from_secs(30)))?;
    let mut child = next.arg("--report-opened").stdin(OwnedFd::from(sender)).spawn()?;
    drop(next);
    let mut byte = [0];
    let ready = receiver.read_exact(&mut byte);
    if ready.is_ok() && byte == [1] {
        return Ok(());
    }
    let _ = child.kill();
    let _ = child.wait();
    ready.and(Err(std::io::Error::other("The launcher didn’t confirm startup.")))
}

fn report_opened() {
    use std::io::Write;
    use std::os::fd::AsFd;
    if let Ok(fd) = std::io::stdin().as_fd().try_clone_to_owned() {
        let _ = std::fs::File::from(fd).write_all(&[1]);
    }
}

fn opened(args: Args) -> Result<(), String> {
    let failed = |error: slint::PlatformError| error.to_string();
    let surface = args.screenshot.as_ref().map(|_| pengvin_gui::Offscreen::new(1280, 800)).transpose().map_err(failed)?;
    let ui = AppWindow::new().map_err(failed)?;
    // set_xdg_app_id needs a Slint context; the backend reads it when it creates the OS window on show().
    slint::set_xdg_app_id("pengvin").map_err(failed)?;
    let (preferences, refused) = match Preferences::load() {
        Ok(preferences) => (preferences, None),
        Err(failure) => (Preferences::fresh(preferences::file()), Some(failure)),
    };
    // A relative --config stays the same file for the threads that read and write it.
    let config = args.config.map(|file| std::path::absolute(&file).unwrap_or(file));
    let profile = args.profile.or_else(|| preferences.profile().filter(|name| {
        settings::resolve(config.as_deref(), None, &[]).is_ok_and(|base| base.profiles.contains(name))
    }));
    let app = assemble(ui, preferences, config, profile, args.group);
    let ui = app.app();
    if let Some(failure) = refused {
        ui.set_message(s(failure.message()));
    }
    app.show_activity();
    if args.screenshot.is_none() {
        std::thread::spawn(|| {
            let gpus = pengvin_gpu::vk::context::adapters();
            post(move |app| {
                app.show_gpus(gpus);
                app.refresh();
            });
        });
    }
    if let (Some(surface), Some(folder)) = (&surface, &args.screenshot) {
        let (config, profile) = { let state = app.state.borrow(); (state.config.clone(), state.profile.clone()) };
        app.state.borrow_mut().snapshot = Some(Snapshot::read_from(config.as_deref(), profile));
        app.fill();
        app.fill_photos(true);
        // Captures show settled frames: no opening, no transition caught halfway.
        app.ui.global::<Ink>().set_motion(false);
        app.ui.invoke_skip_intro();
        app.ui.show().map_err(failed)?;
        return screenshots(&app, surface, folder).map_err(|error| format!("{}: {error}", folder.display()));
    }
    app.refresh();
    app.check_updates(false);
    let show_fluxer = !app.state.borrow().preferences.fluxer_dismissed();
    if show_fluxer {
        app.ui.invoke_skip_intro();
        app.app().set_fluxer_open(true);
    }
    // The opening starts once the first frame is on screen, so a slow first frame does not eat into it.
    let window = app.ui.as_weak();
    let mut waiting = true;
    let report = args.report_opened;
    let notified = app.ui.window().set_rendering_notifier(move |state, _| {
        if waiting && matches!(state, slint::RenderingState::AfterRendering) {
            waiting = false;
            if report { report_opened(); }
            if show_fluxer { return; }
            let window = window.clone();
            slint::Timer::single_shot(std::time::Duration::ZERO, move || {
                if let Some(ui) = window.upgrade() {
                    ui.invoke_play_intro();
                }
            });
        }
    });
    app.ui.show().map_err(failed)?;
    if show_fluxer {
        let saved = app.state.borrow_mut().preferences.dismiss_fluxer();
        app.preference_saved(saved);
    }
    // A renderer without frame notifications plays it straight away.
    if notified.is_err() {
        if report { slint::Timer::single_shot(std::time::Duration::ZERO, report_opened); }
        if !show_fluxer { app.ui.invoke_play_intro(); }
    }
    app.desk.borrow_mut().live = true;
    app.read_diagnostics(true);
    let controllers = Rc::new(RefCell::new(None));
    let running = controllers.clone();
    let window = app.ui.as_weak();
    let startup = slint::spawn_local(async move {
        let Some(ui) = window.upgrade() else {
            return;
        };
        match pengvin_gui::controller::ControllerWorker::start(&ui).await {
            Ok(worker) => *running.borrow_mut() = Some(worker),
            Err(error) => tracing::warn!(%error, "launcher controller worker could not start"),
        }
    })
    .map_err(|error| error.to_string())?;
    let ran = slint::run_event_loop_until_quit().map_err(failed);
    app.close_experiments();
    app.shutdown_browser();
    startup.abort();
    drop(controllers.borrow_mut().take());
    APP.with(|slot| slot.borrow_mut().take());
    ran
}

pub fn run(args: Args) -> ExitCode {
    match opened(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("pengvin: the window cannot open: {why}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use slint::platform::{PointerEventButton, WindowEvent};
    use slint::{LogicalPosition, SharedString};

    #[test]
    fn a_label_put_together_in_rust_is_said_in_the_windows_language() {
        let route = || said(en("Route {number}"), &[("number", "3")]);
        assert_eq!(route(), "Route 3");
        assert_eq!(speaking("pt_BR", route), "Rota 3");
    }

    #[test]
    fn a_text_with_a_value_reaches_the_page_translated() {
        let now = crate::run::clock::now() as u64;
        let (when, time) = privacy::stamp(now);
        let missing = || {
            let failure = Failure::Packages(Box::new(crate::run::failure::MissingPackages { message: String::new(), names: "ninja".into(), command: None, note: None }));
            let mut step = pengvin_gui::StepItem::default();
            view::setup_failure(&mut step, &failure);
            step.meta.to_string()
        };
        let refused = || {
            let refusal = crate::run::failure::Refusal::new(en("This nvngx_dlssnr.dll {version} is modified or damaged. Choose NVIDIA's original file."), vec![("version", "310.8.0".into())]);
            let mut step = pengvin_gui::StepItem::default();
            view::setup_failure(&mut step, &Failure::Refused(Box::new(refusal)));
            step.meta.to_string()
        };
        // (what the page gets, its English, the values in it)
        let cases: [(&dyn Fn() -> String, &str, &str, &str); 6] = [
            (&refused, "This nvngx_dlssnr.dll {version} is modified or damaged. Choose NVIDIA's original file.", "version", "310.8.0"),
            (&|| details::upscaler("off"), "Native", "", ""),
            (&|| details::upscaler("title"), "Built-in TAAU", "", ""),
            (&|| privacy::stamped(now), &when, "time", &time),
            (&|| reports::hidden(3), "{count} areas hidden", "count", "3"),
            (&missing, "Missing: {packages}", "packages", "ninja"),
        ];
        for (shown, english, name, value) in cases {
            let translated = locale::lookup("pt_BR", english);
            assert_ne!(translated, english, "{english} has a translation");
            assert_eq!(shown(), locale::fill(english, name, value));
            assert_eq!(speaking("pt_BR", shown), locale::fill(&translated, name, value));
        }
    }

    #[test]
    fn each_line_of_a_list_is_translated() {
        let collects = || experiments::collectors(&serde_json::json!({ "collect": ["frames", "memory"] }));
        let labels = ["Frame times", "RAM and VRAM usage"];
        assert_eq!(collects(), labels.join("\n"));
        assert_eq!(speaking("pt_BR", collects), labels.map(|label| locale::lookup("pt_BR", label)).join("\n"));
    }

    /// The window after its timers ran and the layout settled: changes that wait for a laid-out frame are shown.
    fn settled(surface: &pengvin_gui::Offscreen) -> Vec<slint::Rgb8Pixel> {
        surface.frame();
        surface.frame()
    }

    #[test]
    fn an_installation_error_names_its_step_in_english_while_the_window_speaks_portuguese() {
        let (_surface, _folder, _file, app) = settings_window("", None, "Graphics");
        app.ui.global::<Locale>().set_language("pt_BR".into());
        // (the step as the reporter tells it, the window's words, the report's)
        let cases = [
            (Said::Installing { stage: "Removing {name}…".into(), name: "XeSS".into() }, "Removendo XeSS…", "Step: Removing XeSS"),
            (
                Said::Progress { stage: "Building AMD Ray Regeneration…".into(), name: String::new(), rest: " · 45%".into() },
                "Compilando o AMD Ray Regeneration… · 45%",
                "Step: Building AMD Ray Regeneration… · 45%",
            ),
        ];
        for (said, shown, written) in cases {
            app.feed.said.lock().unwrap().push(said);
            app.drain();
            assert_eq!(app.app().get_job(), shown);

            app.finished(Done::SetUp(Step::RayRegeneration, Err(Failure::Build("ninja failed".into()))), false, false);
            app.reports().invoke_review_trouble();
            let report: Vec<_> = app.reports().get_sheet_lines().iter().collect();
            assert!(report.contains(&written.into()), "{report:?}");
            app.reports().invoke_close_sheet();
        }
    }

    #[test]
    fn a_driver_refusal_recommends_installation_only_when_patched_radv_is_missing() {
        let _surface = pengvin_gui::Offscreen::new(1100, 700).expect("offscreen window");
        let folder = tempfile::tempdir().unwrap();
        let installed = folder.path().join("installed");
        let icd = installed.join("mesa-inst/share/vulkan/icd.d/radeon_icd.x86_64.json");
        std::fs::create_dir_all(icd.parent().unwrap()).unwrap();
        std::fs::write(&icd, "{}").unwrap();
        let empty = folder.path().join("empty");
        let manifest = format!("vulkan = {{ icd = \"{}\", family = \"radv\" }}", folder.path().join("none.json").display());
        // (deps, driver table, recommend installation)
        let cases = [(&empty, "vulkan = \"radv\"", true), (&installed, "vulkan = \"radv\"", false), (&empty, manifest.as_str(), false)];
        for (deps, driver, want) in cases {
            let file = folder.path().join("config.toml");
            std::fs::write(&file, format!("[paths]\ndeps = \"{}\"\n[driver]\n{driver}\n", deps.display())).unwrap();
            let app = assemble(AppWindow::new().unwrap(), Preferences::fresh(folder.path().join("gui.json")), None, None, None);
            app.state.borrow_mut().snapshot = Some(Snapshot::read_from(Some(&file), None));
            let failure = Failure::Driver("no driver".to_owned());
            app.feed.said.lock().unwrap().push(Said::Event(Event::refused(&failure)));
            app.drain();
            assert_eq!(app.app().get_message() == view::RADV_MISSING, want, "deps {} with [driver] {driver:?}", deps.display());
        }
    }

    #[test]
    fn shoulder_tabs_keep_dirty_bindings_and_running_jobs() {
        use pengvin_gui::{controller::Action, navigation::dispatch};
        let (surface, _folder, _file, app) = settings_window("", None, "Graphics");
        app.app().invoke_edit_bindings();
        settled(&surface);
        let row = app.app().get_binding_rows().row_data(0).unwrap();
        app.app().invoke_rebind(row.index, if row.choice == 1 { 2 } else { 1 });
        let mut pages = Vec::new();

        for action in [Action::PreviousTab, Action::NextTab, Action::Cancel] {
            dispatch(&app.ui, action);
            settled(&surface);
            pages.push(app.app().get_page());
        }
        let dirty = app.app().get_bindings_dirty();
        app.app().invoke_discard_bindings();
        app.state.borrow_mut().activity = Activity::Playing;
        app.app().set_activity(Shown::Playing);
        for action in [Action::PreviousTab, Action::Cancel] {
            dispatch(&app.ui, action);
            settled(&surface);
            pages.push(app.app().get_page());
        }

        assert_eq!(
            pages,
            [
                Page::Bindings,
                Page::Bindings,
                Page::Bindings,
                Page::Experiments,
                Page::Experiments
            ]
        );
        assert!(dirty);
        assert_eq!(app.state.borrow().activity, Activity::Playing);
        assert!(!app.state.borrow().closing);
    }

    #[test]
    fn an_override_pencil_brings_its_row_into_view() {
        let surface = pengvin_gui::Offscreen::new(1100, 700).expect("offscreen window");
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("config.toml");
        std::fs::write(&file, "[display]\nadvanced_graphics = true\n").unwrap();
        let app = assemble(AppWindow::new().unwrap(), Preferences::fresh(folder.path().join("gui.json")), None, None, None);
        app.state.borrow_mut().snapshot = Some(Snapshot::read_from(Some(&file), None));
        app.ui.global::<Ink>().set_motion(false);
        app.ui.invoke_skip_intro();
        app.ui.show().unwrap();

        // The longest group, and its last row in the order Settings lists them.
        let (group, last, rows) = {
            let state = app.state.borrow();
            let snapshot = state.snapshot.as_ref().unwrap();
            let entries = &snapshot.loaded.as_ref().unwrap().entries;
            let group = snapshot
                .groups(false)
                .into_iter()
                .max_by_key(|group| entries.iter().filter(|entry| entry.group == *group).count())
                .unwrap()
                .to_owned();
            let mut rows: Vec<_> = entries.iter().filter(|entry| entry.group == group).collect();
            rows.sort_by_key(|entry| view::section(entry).0);
            (group, rows.last().unwrap().key.clone(), rows.len())
        };
        assert!(rows >= 12, "{group} has {rows} rows, too few to run past a 700 px window");

        // The group opened from its tab: the top of it, nothing picked.
        app.state.borrow_mut().group = group;
        app.app().set_page(Page::Settings);
        app.fill_settings();
        let top = settled(&surface);

        // The pencil for its last row, through the same handoff the Profiles page uses.
        app.edit_setting(&last);
        assert_eq!(app.app().get_focus_key(), last.as_str());
        let picked = settled(&surface);
        assert!(top != picked, "the picked row {last} stays out of view");
    }

    /// Keys typed into the window, as a keyboard sends them to the focused field.
    fn typed(app: &App, text: &str) {
        for key in text.chars() {
            pressed(app, SharedString::from(key.to_string()));
        }
    }

    fn pressed(app: &App, key: SharedString) {
        app.ui.window().dispatch_event(WindowEvent::KeyPressed { text: key.clone() });
        app.ui.window().dispatch_event(WindowEvent::KeyReleased { text: key });
    }

    fn click(app: &App, (x, y): (f32, f32)) {
        let position = LogicalPosition::new(x, y);
        let button = PointerEventButton::Left;
        app.ui.window().dispatch_event(WindowEvent::PointerMoved { position });
        app.ui.window().dispatch_event(WindowEvent::PointerPressed { position, button });
        app.ui.window().dispatch_event(WindowEvent::PointerReleased { position, button });
    }

    // Places in the Settings rail, which sits at the same spot from the window's top left at any window size.
    const SEARCH_FIELD: (f32, f32) = (140.0, 118.0);
    const WIDTH: u32 = 900;
    const HEIGHT: u32 = 560;
    // Down the control column, just inside the left edge of its boxes and left of their text: the page's padding and
    // the card's inset in from the right edge.
    const CONTROLS: u32 = WIDTH - 64 - 280 + 4;

    /// The heights at which a control box covers that column, below the header.
    fn control_boxes(app: &App, surface: &pengvin_gui::Offscreen) -> Vec<u32> {
        let frame = settled(surface);
        let shown = app.ui.global::<Ink>().get_control();
        let wanted = (shown.red(), shown.green(), shown.blue());
        let control = |pixel: &slint::Rgb8Pixel| (pixel.r, pixel.g, pixel.b) == wanted;
        (150..HEIGHT).filter(|y| control(&frame[(y * WIDTH + CONTROLS) as usize])).collect()
    }

    /// The launcher on its Settings page over a config file of its own, loaded on `profile` the way a refresh
    /// loads it.
    fn settings_window(config: &str, profile: Option<&str>, group: &str) -> (pengvin_gui::Offscreen, tempfile::TempDir, PathBuf, Rc<App>) {
        let surface = pengvin_gui::Offscreen::new(WIDTH, HEIGHT).expect("offscreen window");
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("config.toml");
        std::fs::write(&file, config).unwrap();
        let preferences = Preferences::fresh(folder.path().join("gui.json"));
        let app = assemble(AppWindow::new().unwrap(), preferences, None, profile.map(str::to_owned), Some(group.to_owned()));
        app.state.borrow_mut().config = Some(file.clone());
        refreshed(&app, &file);
        app.ui.global::<Ink>().set_motion(false);
        app.ui.invoke_skip_intro();
        app.ui.show().unwrap();
        app.app().set_page(Page::Settings);
        (surface, folder, file, app)
    }

    #[test]
    fn steam_buttons_select_separate_targets_and_wait_for_pending_writes() {
        let (surface, _folder, _file, app) = settings_window("game = '/title'", None, "General");
        let selected = Rc::new(RefCell::new(Vec::new()));
        let seen = selected.clone();
        app.app().on_add_to_steam(move |title, _| seen.borrow_mut().push(title));
        settled(&surface);

        pengvin_gui::navigation::activate(&app.ui, "Launcher").unwrap();
        pengvin_gui::navigation::activate(&app.ui, "Game").unwrap();

        assert_eq!(*selected.borrow(), [false, true]);
        app.app().set_adding_to_steam(true);
        settled(&surface);
        // Disabled actions leave the controller's navigation scope too.
        assert!(pengvin_gui::navigation::activate(&app.ui, "Launcher").is_err());
        assert!(pengvin_gui::navigation::activate(&app.ui, "Game").is_err());
        assert_eq!(*selected.borrow(), [false, true]);
    }

    /// The refresh a write or a profile switch started, as far as Settings goes: the file read again on the
    /// window's profile and the page filled from it. (The rest of `fill` reads the player's log folders.)
    fn refreshed(app: &App, file: &Path) {
        let profile = app.state.borrow().profile.clone();
        app.state.borrow_mut().snapshot = Some(Snapshot::read_from(Some(file), profile));
        app.fill_settings();
    }

    /// One setting's value in a layer of the config file: the file's own, or a profile's.
    fn written(file: &Path, profile: Option<&str>, key: &str) -> Option<toml::Value> {
        let text = std::fs::read_to_string(file).unwrap();
        let mut table: toml::Table = toml::from_str(&text).unwrap();
        if let Some(profile) = profile {
            table = table.get("profile")?.get(profile)?.as_table()?.clone();
        }
        let (section, name) = key.split_once('.').unwrap();
        table.get(section)?.get(name).cloned()
    }

    #[test]
    fn optimizer_keeps_unavailable_locks_and_labels_explicit_sizes_without_toml_quotes() {
        let deps = tempfile::tempdir().unwrap();
        let config = format!(
            "[paths]\ndeps = {:?}\n[display]\noutput = '1600x900'\nupscaler = 'fsr4'\nframe_generation = 'fsr'\n",
            deps.path()
        );
        let (_surface, _folder, _file, app) = settings_window(&config, None, "Graphics");
        app.state.borrow_mut().monitor_sizes = vec![Some((1600, 900))];
        app.state.borrow_mut().gpus.push(Adapter {
            vendor: 0x1002,
            device: 0x7550,
            name: "Radeon".into(),
            integrated: false,
            local_vram_mib: 16384,
            preference: 0,
        });
        let ui = app.ui.global::<pengvin_gui::Optimizer>();
        ui.invoke_open();
        // Both components are missing. Preserve the active profile's choices
        // until the player explicitly switches to the installed options.
        for index in [1, 3] {
            let item = ui.get_fields().row_data(index).unwrap();
            assert!(item.selected > 0);
            let count = item.options.row_count();
            ui.invoke_pick(index as i32, 0);
            let auto = ui.get_fields().row_data(index).unwrap();
            assert_eq!(auto.selected, 0);
            assert_eq!(auto.options.row_count() + 1, count);
        }
        ui.invoke_pick(0, 1);
        ui.invoke_pick(1, 2);
        ui.invoke_suggest();
        assert!(ui.get_reviewing(), "{}", ui.get_note());
        let output = ui.get_changes().row_data(0).unwrap();
        assert!(output.before.contains("1600") && output.before.contains("900"));
        assert!(!output.before.contains('"') && !output.after.contains('"'));
        assert!(ui.get_summary().contains("1280 × 720"));
    }

    #[test]
    fn optimizer_warns_before_starting_any_trial_on_a_radeon_without_patched_radv() {
        let deps = tempfile::tempdir().unwrap();
        let config = format!("[paths]\ndeps = {:?}\n[driver]\ngpu = '10de:2487'\n", deps.path());
        let (_surface, _folder, _file, app) = settings_window(&config, None, "Graphics");
        app.state.borrow_mut().gpus.push(Adapter {
            vendor: 0x1002,
            device: 0x7550,
            name: "Radeon".into(),
            integrated: false,
            local_vram_mib: 16384,
            preference: 0,
        });
        let ui = app.ui.global::<pengvin_gui::Optimizer>();
        ui.invoke_open();
        ui.invoke_suggest();
        assert!(ui.get_reviewing(), "{}", ui.get_note());
        for (full, automatic) in [(false, false), (true, false), (false, true)] {
            ui.set_note(s(""));
            ui.invoke_test(full, automatic);
            assert_eq!(app.state.borrow().activity, Activity::Idle);
            assert_eq!(ui.get_note(), view::RADV_MISSING);
        }
    }

    #[test]
    fn optimizer_calls_an_estimate_for_an_nvidia_card_rough_and_knows_the_driver() {
        let shown = |icd: &std::path::Path| {
            let deps = tempfile::tempdir().unwrap();
            let config = format!(
                "[paths]\ndeps = {:?}\n[driver]\nvulkan = {{ icd = {:?}, family = 'nvidia' }}\n\
                 [display]\noutput = '1920x1080'\nupscaler = 'off'\n",
                deps.path(),
                deps.path().join(icd)
            );
            let (_surface, _folder, _file, app) = settings_window(&config, None, "Graphics");
            app.state.borrow_mut().gpus.push(Adapter {
                vendor: 0x10de,
                device: 0x2c05,
                name: "GeForce RTX 5070 Ti".into(),
                integrated: false,
                local_vram_mib: 16384,
                preference: 0,
            });
            let ui = app.ui.global::<pengvin_gui::Optimizer>();
            ui.invoke_open();
            ui.set_priority(4);
            ui.invoke_suggest();
            assert!(ui.get_note().contains("rough"), "{}", ui.get_note());
            ui.get_estimate().to_string()
        };
        // A thread can open one offscreen window.
        let nvidia = std::thread::scope(|scope| scope.spawn(|| shown("nvidia_icd.json".as_ref())).join().unwrap());
        let nvk = shown(&pengvin_core::mesa::Driver::Nvk.icd());
        assert!(nvk.starts_with("Roughly ") && nvidia.starts_with("Roughly "), "{nvk} / {nvidia}");
        assert_ne!(nvk, nvidia);
    }

    #[test]
    fn optimizer_exposes_force_quit_only_after_the_stop_grace_period() {
        let (surface, _folder, _file, app) = settings_window("", None, "Graphics");
        let ui = app.ui.global::<pengvin_gui::Optimizer>();
        ui.set_opened(true);
        ui.set_reviewing(true);
        app.app().set_activity(Shown::Benchmarking);
        app.app().set_stopping(true);
        let forced = Rc::new(std::cell::Cell::new(false));
        let fired = forced.clone();
        app.app().on_force_stop(move || fired.set(true));
        settled(&surface);
        assert!(pengvin_gui::navigation::activate(&app.ui, "Force quit").is_err());
        app.app().set_force_available(true);
        settled(&surface);
        pengvin_gui::navigation::activate(&app.ui, "Force quit").unwrap();
        assert!(forced.get());
    }

    #[test]
    fn optimizer_previews_without_writing_and_copies_only_into_an_unused_profile() {
        let config = "[display]\noutput = '3840x2160'\nupscaler = 'fsr4'\n[profile.play.display]\nupscaler_quality = 'balanced'\n[profile.play.audio]\nmute = true\n";
        let (_surface, _folder, file, app) = settings_window(config, Some("play"), "Graphics");
        app.state.borrow_mut().gpus.push(Adapter {
            vendor: 0x1002,
            device: 0x7550,
            name: "Radeon".into(),
            integrated: false,
            local_vram_mib: 16384,
            preference: 0,
        });
        let ui = app.ui.global::<pengvin_gui::Optimizer>();
        ui.invoke_open();
        ui.set_priority(4);
        ui.invoke_suggest();
        assert!(ui.get_reviewing());
        assert!(ui.get_changes().row_count() > 0);
        ui.set_name(s("play"));
        ui.invoke_save(true);
        assert!(ui.get_opened());
        assert!(!ui.get_note().is_empty() && !ui.get_note().contains(file.to_str().unwrap()));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), config);
        ui.set_name(s("detail"));
        ui.invoke_save(true);
        assert!(!ui.get_opened(), "{}", ui.get_note());
        let before = settings::resolve(Some(&file), Some("play"), &[])
            .unwrap()
            .settings;
        let copy = settings::resolve(Some(&file), Some("detail"), &[])
            .unwrap()
            .settings;
        assert_eq!(copy.display.output, before.display.output);
        assert_eq!(copy.display.upscaler, before.display.upscaler);
        assert_eq!(
            copy.display.upscaler_quality,
            before.display.upscaler_quality
        );
        assert_eq!(
            copy.display.frame_generation,
            before.display.frame_generation
        );
        assert!(copy.audio.mute);
        assert_ne!(copy.graphics.lod_scale, before.graphics.lod_scale);
        assert_eq!(written(&file, Some("play"), "graphics.lod_scale"), None);
        assert_eq!(written(&file, None, "graphics.lod_scale"), None);
    }

    #[test]
    fn optimizer_rejects_external_changes_and_applies_to_the_reviewed_profile_only() {
        let config = "[profile.a.display]\nupscaler = 'fsr3'\n[profile.b.display]\nhdr = true\n";
        let (_surface, _folder, file, app) = settings_window(config, Some("a"), "Graphics");
        app.state.borrow_mut().gpus.push(Adapter {
            vendor: 0x1002,
            device: 0x7550,
            name: "Radeon".into(),
            integrated: false,
            local_vram_mib: 16384,
            preference: 0,
        });
        let ui = app.ui.global::<pengvin_gui::Optimizer>();
        // A pending edit for a different profile must never enter the trial snapshot.
        app.state.borrow_mut().pending_quick.insert("display.vsync", Some(true.into()));
        app.state.borrow_mut().profile = Some("b".into());
        ui.invoke_open();
        assert!(!ui.get_opened());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), config);
        app.state.borrow_mut().profile = Some("a".into());
        app.state.borrow_mut().pending_quick.clear();
        ui.invoke_open();
        ui.invoke_suggest();
        let other = format!("{config}vsync = true\n");
        std::fs::write(&file, &other).unwrap();
        ui.invoke_save(false);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), other);
        assert!(ui.get_opened());
        ui.invoke_close();
        ui.invoke_open();
        ui.invoke_pick(0, 0);
        ui.set_priority(0);
        ui.invoke_suggest();
        ui.invoke_save(false);
        assert!(!ui.get_opened(), "{}", ui.get_note());
        assert!(written(&file, Some("a"), "display.output").is_some());
        assert_eq!(
            written(&file, Some("a"), "display.upscaler"),
            Some("fsr3".into())
        );
        assert_eq!(
            written(&file, Some("b"), "display.vsync"),
            Some(true.into())
        );
        assert_eq!(written(&file, None, "display.output"), None);
    }

    #[test]
    fn a_profile_can_disable_inherited_neural_rendering_when_the_model_is_unavailable() {
        let deps = tempfile::tempdir().unwrap();
        let config = format!(
            "[paths]\ndeps = {:?}\n[display]\nneural_rendering = true\n[profile.a.display]\nhdr = true\n",
            deps.path(),
        );
        let (_surface, _folder, file, app) = settings_window(&config, Some("a"), "Graphics");
        let key = shared::NEURAL_RENDERING;
        let row = item(&app, key);
        assert!(row.on && !row.unavailable);
        app.app().invoke_set_switch(key.into(), false);
        refreshed(&app, &file);
        assert_eq!(written(&file, Some("a"), key), Some(false.into()));
        assert_eq!(written(&file, None, key), Some(true.into()));
        let row = item(&app, key);
        assert!(!row.on && row.unavailable && row.resettable);
        app.app().invoke_clear(key.into());
        refreshed(&app, &file);
        assert_eq!(written(&file, Some("a"), key), None);
        assert!(item(&app, key).on);
    }

    #[test]
    fn neural_setup_unlocks_tuning_without_overwriting_inherited_choices() {
        use pengvin_gpu::vk::dlssnr;
        let deps = tempfile::tempdir().unwrap();
        let root = deps.path().join(format!("dlssnr-{}", dlssnr::RELEASE));
        let config = format!(
            "[paths]\ndeps = {:?}\n[display]\nneural_rendering = true\nneural_style = 'natural'\n[profile.a.display]\nhdr = true\nframe_generation = 'xefg'\nframe_generation_frames = 3\nupscaler = 'fsr4'\n",
            deps.path(),
        );
        let (_surface, _folder, file, app) = settings_window(&config, Some("a"), "Graphics");
        app.state.borrow_mut().gpus = vec![Adapter {
            vendor: 0x1002, device: 0x7550, name: String::new(), integrated: false, local_vram_mib: 0, preference: 0,
        }];
        let visible = |key: &str| app.settings.iter().any(|row| row.key == key);
        let stage = || {
            refreshed(&app, &file);
            app.fill_steps();
            app.app().get_steps().iter().find(|row| row.component == Component::Dlssnr).unwrap().state
        };
        assert_eq!(stage(), StepState::Optional);
        assert!(!visible(shared::NEURAL_STYLE));

        // A pre-controls adapter still works, but cannot apply a style.
        let data = root.join("dlssnr-amd");
        std::fs::create_dir_all(data.join("shaders/temporal")).unwrap();
        std::fs::write(root.join(dlssnr::LIBRARY), []).unwrap();
        std::fs::File::create(data.join(dlssnr::MODEL_SILVER)).unwrap().set_len(147_756_560).unwrap();
        assert_eq!(stage(), StepState::Needed);
        assert!(!visible(shared::NEURAL_STYLE));
        std::fs::write(root.join(dlssnr::BUILD_STAMP), "current").unwrap();
        assert_eq!(stage(), StepState::Done);
        assert!(!visible(shared::NEURAL_GRADE_ACCELERATION));
        assert!(!item(&app, shared::NEURAL_RENDERING).unavailable);
        app.state.borrow().neural.as_ref().unwrap().supported.set(true).unwrap();
        app.fill_settings();
        assert!(!visible(shared::NEURAL_MODEL));
        assert!(visible(shared::NEURAL_GRADE_ACCELERATION));
        assert!(!visible(shared::NEURAL_SKIN_STRUCTURE));

        std::fs::File::create(data.join(dlssnr::MODEL_SMALL)).unwrap().set_len(113_917_248).unwrap();
        app.app().invoke_set_switch(shared::NEURAL_SKIN_LINKED.into(), false);
        refreshed(&app, &file);
        assert!(visible(shared::NEURAL_MODEL));
        assert!(!item(&app, shared::NEURAL_INTENSITY).unavailable);
        assert_eq!(written(&file, Some("a"), shared::FRAME_GENERATION), Some("xefg".into()));
        let detail = shared::NEURAL_SKIN_STRUCTURE;
        let half = choices(&item(&app, detail)).iter().position(|choice| choice == "50%").unwrap();
        app.choose(detail, half);
        refreshed(&app, &file);
        app.choose(shared::NEURAL_STYLE, 0);
        refreshed(&app, &file);
        assert!(!visible(shared::NEURAL_STYLE_GRADE));
        assert!(!visible(shared::NEURAL_GRADE_ACCELERATION));
        assert_eq!(written(&file, Some("a"), detail), Some(0.5.into()));
        assert_eq!(written(&file, None, shared::NEURAL_STYLE), Some("natural".into()));
        app.app().invoke_set_switch("display.hdr".into(), false);
        refreshed(&app, &file);
        assert_eq!(written(&file, Some("a"), "display.hdr"), Some(false.into()));
        assert_eq!(written(&file, Some("a"), shared::FRAME_GENERATION), Some("xefg".into()));
        assert!(!item(&app, shared::NEURAL_INTENSITY).unavailable);
        app.app().invoke_set_switch(shared::NEURAL_AUTOMATIC_MASK.into(), false);
        refreshed(&app, &file);
        assert!(!visible(detail) && !visible(shared::NEURAL_SKIN_LINKED));
        assert_eq!(written(&file, Some("a"), detail), Some(0.5.into()));
    }

    #[test]
    fn neural_rendering_only_accepts_a_positive_probe_for_the_picked_card() {
        let (_surface, _folder, _file, app) = settings_window("", None, "Graphics");
        let key = shared::NEURAL_RENDERING;
        {
            let mut state = app.state.borrow_mut();
            let loaded = state.snapshot.as_mut().unwrap().loaded.as_mut().unwrap();
            loaded.neural_installed = true;
            loaded.driver.family = crate::settings::Family::Nvidia;
            state.gpus = [0x7550, 0x7590].map(|device| Adapter {
                vendor: 0x1002, device, name: String::new(), integrated: false, local_vram_mib: 0, preference: 0,
            }).into();
        }
        let pick = |index| {
            app.state.borrow_mut().gpu = index;
            app.fill_settings();
            app.state.borrow().neural.clone().unwrap()
        };
        let first = pick(0);
        assert!(item(&app, key).unavailable);
        let second = pick(1);
        first.supported.set(true).unwrap();
        app.fill_settings();
        assert!(item(&app, key).unavailable, "late result for the previous card");
        second.supported.set(false).unwrap();
        app.fill_settings();
        assert!(item(&app, key).unavailable);
        pick(0).supported.set(true).unwrap();
        app.fill_settings();
        assert!(!item(&app, key).unavailable);
    }

    #[test]
    fn neural_rendering_follows_the_card_picked_for_play() {
        let (_surface, _folder, _file, app) = settings_window("", None, "Graphics");
        let card = |vendor, device| Adapter {
            vendor, device, name: String::new(), integrated: false, local_vram_mib: 0, preference: 0,
        };
        {
            let mut state = app.state.borrow_mut();
            state.snapshot.as_mut().unwrap().loaded.as_mut().unwrap().driver.family = crate::settings::Family::Nvidia;
            state.gpus = vec![card(0x10de, 0x2487), card(0x1002, 0x7550), card(0x1002, 0x744c)];
        }
        for (gpu, supported) in [(0, false), (1, true), (2, false)] {
            app.state.borrow_mut().gpu = gpu;
            app.fill_settings();
            assert_eq!(app.settings.iter().any(|row| row.key == shared::NEURAL_RENDERING), supported);
            assert_eq!(app.settings.iter().any(|row| row.section == "Neural rendering"), supported);
        }
    }

    #[test]
    fn changing_upscaler_preserves_the_generator_and_no_upscaler_turns_it_off() {
        let deps = tempfile::tempdir().unwrap();
        let config = format!("[paths]\ndeps = {:?}\n[profile.a.display]\nupscaler = 'dlss'\n", deps.path());
        let (_surface, _folder, file, app) = settings_window(&config, Some("a"), "Graphics");
        let pick = |key: &str, value: &str| {
            let index = {
                let state = app.state.borrow();
                let entry = state.snapshot.as_ref().unwrap().entry(key).unwrap();
                let pengvin_core::config::Shape::Choice { options, .. } = &entry.shape else { panic!("{key}") };
                options.iter().position(|o| o.value.as_str() == Some(value)).unwrap()
            };
            app.choose(key, index);
            refreshed(&app, &file);
        };
        let read = |key| written(&file, Some("a"), key).unwrap();
        pick("display.frame_generation", "lite");
        pick("display.upscaler", "xess");
        assert_eq!(read("display.upscaler").as_str(), Some("xess"));
        assert_eq!(read("display.frame_generation").as_str(), Some("lite"));
        let multiplier = "display.frame_generation_frames";
        app.choose(multiplier, 4);
        refreshed(&app, &file);
        assert_eq!(read(multiplier).as_integer(), Some(6));
        pick("display.frame_generation", "fsr");
        {
            let state = app.state.borrow();
            let entry = state.snapshot.as_ref().unwrap().entry(multiplier).unwrap();
            let pengvin_core::config::Shape::Choice { options, .. } = &entry.shape else { panic!("multiplier") };
            assert_eq!(options.iter().map(|o| o.value.as_integer().unwrap()).collect::<Vec<_>>(), (2..=5).collect::<Vec<_>>());
            assert_eq!(entry.value.as_ref().and_then(toml::Value::as_integer), Some(5));
        }
        assert_eq!(read("display.frame_generation").as_str(), Some("fsr"));
        pick("display.upscaler", "off");
        assert_eq!(read("display.frame_generation").as_str(), Some("off"));
    }

    #[test]
    fn an_export_picks_by_group_or_one_setting_and_offers_nothing_of_this_computer() {
        let config = "game = '/g'\n[audio]\nmute = true\n[display]\nhdr = true\nvsync = true\nmonitor = 'DP-1'\n[driver]\nvulkan = 'radv'\n";
        let (_surface, _folder, _file, app) = settings_window(config, None, "Display");
        app.app().invoke_export_settings();
        let items = |app: &App| app.app().get_transfer_items().iter().collect::<Vec<_>>();
        let heading = |app: &App, group: &str| items(app).into_iter().find(|item| item.heading && item.group == group).unwrap();
        let all = app.app().get_transfer_picked();

        app.app().invoke_transfer_toggle(heading(&app, "Display"), false);
        let without_display = app.app().get_transfer_picked();
        app.app().invoke_transfer_expand("Display".into());
        let display: Vec<_> = items(&app).into_iter().filter(|item| !item.heading && item.group == "Display").collect();
        app.app().invoke_transfer_toggle(display.iter().find(|item| item.key == "display.hdr").unwrap().clone(), true);

        let keys: Vec<_> = display.iter().map(|item| item.key.to_string()).collect();
        assert!(keys.contains(&"display.hdr".to_owned()) && keys.contains(&"display.vsync".to_owned()), "{keys:?}");
        assert!(!keys.contains(&"display.monitor".to_owned()));
        assert!(!items(&app).iter().any(|item| item.key == "game" || item.key.starts_with("driver.")));
        assert_eq!(without_display, all - 2);
        assert!(heading(&app, "Display").some);
        assert_eq!(app.app().get_transfer_picked(), all - 1);
    }

    #[test]
    fn an_export_holds_a_quick_setting_a_run_keeps_from_being_written() {
        let (_surface, _folder, file, app) = settings_window("[audio]\nmute = true\n", None, "Display");
        app.state.borrow_mut().pending_quick.insert("title.console", Some("series-s".into()));
        app.state.borrow_mut().activity = Activity::Playing;

        let exported = settings::transfer::exported(&app.profile_now().unwrap());

        let value = |key: &str| exported.iter().find(|(name, _)| name == key).and_then(|(_, value)| value.as_str());
        assert_eq!(value("title.console"), Some("series-s"));
        assert_eq!(value("graphics.preset"), Some("series_s"), "the preset follows the console");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "[audio]\nmute = true\n");
        app.state.borrow_mut().activity = Activity::Idle;
        app.write_quick(false).unwrap();
        assert_eq!(written(&file, None, "title.console"), Some("series-s".into()));
    }

    #[test]
    fn an_export_stops_at_a_quick_setting_that_could_not_be_written() {
        let (_surface, _folder, file, app) = settings_window("", None, "Display");
        app.state.borrow_mut().pending_quick.insert("title.console", Some("series-s".into()));
        std::fs::write(&file, "title = 1\n").unwrap();

        app.app().invoke_export_settings();

        assert!(!app.app().get_transfer_open());
        assert!(!app.app().get_message().is_empty());
        std::fs::write(&file, "").unwrap();
        app.write_quick(false).unwrap();
        assert_eq!(written(&file, None, "title.console"), Some("series-s".into()));
    }

    #[test]
    fn an_import_refused_during_a_run_keeps_its_picks() {
        let config = "[display]\nvsync = true\n";
        let (_surface, folder, file, app) = settings_window(config, None, "Display");
        let given = folder.path().join("given.toml");
        std::fs::write(&given, "settings = 'pengvin'\n[display]\nfullscreen = true\nhdr = true\n").unwrap();
        app.open_import(&given);
        app.app().invoke_transfer_expand("Display".into());
        let hdr = app.app().get_transfer_items().iter().find(|item| item.key == "display.hdr").unwrap();
        app.app().invoke_transfer_toggle(hdr, false);

        app.state.borrow_mut().activity = Activity::Playing;
        app.app().invoke_transfer_apply();
        assert!(app.app().get_transfer_open());
        assert!(!app.app().get_transfer_note().is_empty());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), config);

        app.state.borrow_mut().activity = Activity::Idle;
        app.app().invoke_transfer_apply();
        assert!(!app.app().get_transfer_open());
        assert_eq!(written(&file, None, "display.fullscreen"), Some(true.into()));
        assert_eq!(written(&file, None, "display.hdr"), None);
    }

    #[test]
    fn an_import_of_a_preset_takes_the_presets_values_over_the_profiles_own() {
        let config = "[graphics]\npreset = 'ps5_pro'\nlod_scale = 1.35\n[audio]\nmute = true\n";
        let (_surface, folder, file, app) = settings_window(config, None, "Graphics");
        let given = folder.path().join("given.toml");
        std::fs::write(&given, "settings = 'pengvin'\n[graphics]\npreset = 'ps5'\n").unwrap();

        app.open_import(&given);
        app.app().invoke_transfer_apply();

        assert_eq!(written(&file, None, "graphics.preset"), Some("ps5".into()));
        assert_eq!(written(&file, None, "graphics.lod_scale"), None, "the file's preset decides it");
        assert_eq!(written(&file, None, "audio.mute"), Some(true.into()), "a reset outside graphics still starts off");
    }

    #[test]
    fn an_import_writes_what_the_file_sets_and_with_all_picked_the_file_exactly() {
        let config = "[display]\nvsync = true\n[profile.a.display]\nhdr = true\n";
        let (_surface, folder, file, app) = settings_window(config, Some("a"), "Display");
        let given = folder.path().join("given.toml");
        std::fs::write(&given, "settings = 'pengvin'\n[display]\nfullscreen = true\n").unwrap();

        app.open_import(&given);
        assert!(app.app().get_transfer_open());
        app.app().invoke_transfer_cancel();
        app.app().invoke_transfer_apply();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), config, "a cancelled import writes nothing");

        // As offered: only what the file sets.
        app.open_import(&given);
        app.app().invoke_transfer_apply();
        assert_eq!(written(&file, Some("a"), "display.fullscreen"), Some(true.into()));
        assert_eq!(written(&file, Some("a"), "display.hdr"), Some(true.into()));
        assert_eq!(written(&file, Some("a"), "display.vsync"), None);

        // All picked: the settings the file leaves at default go back to it.
        std::fs::write(&given, "settings = 'pengvin'\n[display]\nfullscreen = false\n").unwrap();
        app.open_import(&given);
        app.app().invoke_transfer_all(true);
        app.app().invoke_transfer_apply();
        assert_eq!(written(&file, Some("a"), "display.fullscreen"), Some(false.into()));
        assert_eq!(written(&file, Some("a"), "display.hdr"), None);
        assert_eq!(written(&file, Some("a"), "display.vsync"), Some(false.into()), "the default, over the base file's value");
        assert_eq!(written(&file, None, "display.vsync"), Some(true.into()));
    }

    #[test]
    fn a_value_typed_for_one_profile_is_written_to_it_and_not_to_the_next() {
        let (surface, _folder, file, app) = settings_window("[profile.a]\n[profile.b]\n", Some("a"), "Display");
        // The one row a search for its key leaves.
        click(&app, SEARCH_FIELD);
        typed(&app, "display.output");
        assert_eq!(app.settings.iter().map(|item| item.key.to_string()).collect::<Vec<_>>(), ["display.output"]);

        // The choice box's last entry, Custom…, opens the value editor: the box clicked open, then picked with the
        // keys, as the list scrolls past the window.
        let choice = control_boxes(&app, &surface)[0];
        click(&app, (CONTROLS as f32 + 100.0, (choice + 16) as f32));
        settled(&surface);
        for _ in 0..app.settings.row_data(0).unwrap().choices.row_count() {
            pressed(&app, slint::platform::Key::DownArrow.into());
        }
        pressed(&app, slint::platform::Key::Return.into());
        // The editor is the second control box down the control column, under the choice box.
        let boxes = control_boxes(&app, &surface);
        let starts: Vec<u32> = boxes.iter().copied().filter(|y| !boxes.contains(&(y - 1))).collect();
        assert_eq!(starts.len(), 2, "the choice box and the editor under it: {starts:?}");
        let editor = (CONTROLS as f32 + 40.0, (starts[1] + 20) as f32);

        // Typed and applied in profile a: it is written there, the search kept.
        click(&app, editor);
        typed(&app, "3000x1200");
        pressed(&app, slint::platform::Key::Return.into());
        assert_eq!(written(&file, Some("a"), "display.output"), Some("3000x1200".into()));
        refreshed(&app, &file);
        assert_eq!(app.app().get_settings_query(), "display.output");
        assert!(app.settings.row_data(0).unwrap().here);

        // A second value typed and not applied, then profile b opened: the draft is not carried over to b.
        for _ in 0.."3000x1200".len() {
            pressed(&app, slint::platform::Key::Backspace.into());
        }
        typed(&app, "2400x1000");
        app.select_profile(2);
        refreshed(&app, &file);
        assert_eq!(app.state.borrow().snapshot.as_ref().unwrap().own(), Source::Profile("b".into()));
        assert_eq!(app.settings.row_data(0).unwrap().key, "display.output");
        pressed(&app, slint::platform::Key::Return.into());
        assert_eq!(written(&file, Some("b"), "display.output"), None);
        assert_eq!(written(&file, Some("a"), "display.output"), Some("3000x1200".into()));
    }

    fn item(app: &App, key: &str) -> SettingItem {
        app.settings.iter().find(|item| item.key == key).unwrap_or_else(|| panic!("no row {key}"))
    }

    fn choices(item: &SettingItem) -> Vec<String> {
        item.choices.iter().map(|label| label.to_string()).collect()
    }

    #[test]
    fn output_resolutions_follow_the_chosen_aspect() {
        let cases = [
            ("16:9", "", &["1600 × 900", "2560 × 1440"][..], &["1440 × 900", "1920 × 1200"][..]),
            ("4:3", "", &["1024 × 768", "1600 × 1200"], &["1920 × 1080"]),
            ("a set size of another aspect stays", "output = \"1920x1200\"\n", &["1920 × 1080", "1920 × 1200"], &["1680 × 1050"]),
        ];
        let (_surface, _folder, file, app) = settings_window("", None, "Display");
        for (name, extra, listed, unlisted) in cases {
            let aspect = if name.contains(':') { name } else { "16:9" };
            std::fs::write(&file, format!("[display]\naspect_ratio = \"{aspect}\"\n{extra}")).unwrap();
            refreshed(&app, &file);
            let shown = choices(&item(&app, "display.output"));
            for size in listed {
                assert!(shown.iter().any(|c| c == size), "case {name}: {size} listed in {shown:?}");
            }
            for size in unlisted {
                assert!(!shown.iter().any(|c| c == size), "case {name}: {size} not listed in {shown:?}");
            }
        }
    }

    #[test]
    fn light_bar_presets_preserve_custom_brightness() {
        let (_surface, _folder, file, app) = settings_window(
            "[input]\nlight_bar_brightness = 0.7\n",
            None,
            "Input",
        );
        let level = "input.light_bar_level";
        let color = "input.light_bar_color";
        let brightness = "input.light_bar_brightness";
        let pick = |key: &str, label: &str| {
            let index = choices(&item(&app, key)).iter().position(|v| v == label).unwrap();
            app.choose(key, index);
            refreshed(&app, &file);
        };
        pick(color, "Purple");
        pick(level, "50%");
        assert!(item(&app, brightness).unavailable);
        assert_eq!(written(&file, None, color), Some("purple".into()));
        assert_eq!(written(&file, None, level), Some("half".into()));
        pick(level, "Custom");
        assert!(!item(&app, brightness).unavailable);
        assert_eq!(written(&file, None, brightness), Some(0.7.into()));
    }

    #[test]
    fn the_monitor_row_offers_the_monitors_last_reported() {
        let (_surface, _folder, file, app) = settings_window("[display]\nmonitor = \"HDMI-1\"\n", None, "Display");
        let monitor = |name: &str| (name.to_owned(), Some(60));

        let names = || std::collections::HashMap::from([("DP-3".to_owned(), "Desk".to_owned())]);
        app.show_monitors(vec![monitor("DP-3"), monitor("HDMI-1")], names);
        let row = item(&app, "display.monitor");
        assert_eq!(choices(&row), ["Automatic", "Desk", "HDMI-1"]);
        assert_eq!(row.chosen, 2);

        // The file's monitor unplugged: it is no longer offered, and a name can be typed instead.
        app.show_monitors(vec![monitor("DP-3")], names);
        let row = item(&app, "display.monitor");
        assert_eq!(choices(&row), ["Automatic", "Desk", "Custom…"]);
        assert_eq!(row.chosen, -1);

        app.choose("display.monitor", 1);
        assert_eq!(written(&file, None, "display.monitor"), Some("DP-3".into()));
    }

    #[test]
    fn the_closed_monitor_row_names_the_monitor_not_its_port() {
        let (_surface, _folder, _file, app) = settings_window("[display]\nmonitor = \"DP-3\"\n", None, "Display");
        let monitor = |name: &str| (name.to_owned(), Some(60));

        let names = || std::collections::HashMap::from([("DP-3".to_owned(), "M27QA".to_owned())]);
        app.show_monitors(vec![monitor("DP-3"), monitor("HDMI-1")], names);
        let row = item(&app, "display.monitor");
        assert_eq!(choices(&row), ["Automatic", "M27QA", "HDMI-1"]);
        assert_eq!((row.shown.as_str(), row.chosen), ("M27QA", 1));
    }

    #[test]
    fn the_performance_overlay_look_rows_offer_percent_steps_and_write_them_as_typed() {
        let (_surface, _folder, file, app) = settings_window(
            "[display]\nperf_hud = \"full\"\nperf_hud_alpha = 0.8\nperf_hud_background = 0.5\nperf_hud_scale = 1.1\n",
            None,
            "Overlays",
        );

        let cases = [
            ("display.perf_hud_alpha", 20, "Level default", "100%", "80%", 15),
            ("display.perf_hud_background", 21, "0%", "100%", "50%", 10),
            ("display.perf_hud_scale", 31, "50%", "200%", "110%", 12),
        ];
        for (key, count, first, last, shown, chosen) in cases {
            let row = item(&app, key);
            let labels = choices(&row);
            assert_eq!(row.kind, pengvin_gui::SettingKind::Choice, "{key}");
            assert_eq!(
                (labels.len(), labels.first().map(String::as_str), labels.last().map(String::as_str)),
                (count, Some(first), Some(last)),
                "{key}"
            );
            assert_eq!((row.shown.as_str(), row.chosen), (shown, chosen), "{key}");
        }

        for (key, label, value) in [
            ("display.perf_hud_alpha", "65%", 0.65),
            ("display.perf_hud_background", "25%", 0.25),
            ("display.perf_hud_scale", "175%", 1.75),
        ] {
            let index = choices(&item(&app, key)).iter().position(|shown| shown == label).unwrap();
            app.choose(key, index);
            refreshed(&app, &file);
            assert_eq!(written(&file, None, key), Some(toml::Value::Float(value)), "{key}");
            assert_eq!(item(&app, key).shown.as_str(), label, "{key}");
        }

        app.choose("display.perf_hud_alpha", 0);
        refreshed(&app, &file);
        assert_eq!(written(&file, None, "display.perf_hud_alpha"), None);
        let alpha = item(&app, "display.perf_hud_alpha");
        assert_eq!((alpha.shown.as_str(), alpha.chosen), ("Level default", 0));
    }

    const LAYERS: &str = "[display]\nadvanced_graphics = true\n[graphics]\nlocal_shadow_quality = \"ultra\"\nlod_scale = 1.35\n\
        [profile.p.graphics]\nvrs_enabled = false\n";

    #[test]
    fn graphics_rows_show_what_the_open_layer_leaves_and_when_it_applies() {
        let (_surface, _folder, _file, app) = settings_window(LAYERS, Some("p"), "Graphics");

        // Keep the section list independent of the test host's graphics card.
        app.state.borrow_mut().snapshot.as_mut().unwrap().loaded.as_mut().unwrap().neural_candidate = true;
        app.fill_settings();

        // Inherited from the base file: the first entry is picked, and the value in effect is warned about.
        let inherited = item(&app, "graphics.local_shadow_quality");
        assert_eq!(inherited.kind, pengvin_gui::SettingKind::Choice);
        assert_eq!(choices(&inherited), ["Ultra *", "Low", "Medium", "High", "Ultra"]);
        assert_eq!((inherited.chosen, inherited.here, inherited.open), (0, false, false));
        assert!(!inherited.problem.is_empty());
        // An optional switch can be left unset.
        let own = item(&app, "graphics.vrs_enabled");
        assert_eq!(choices(&own), ["Off *", "Off", "On"]);
        assert_eq!((own.chosen, own.here), (1, true));
        assert!(own.problem.is_empty());
        // A multiplier is a list of percents, its inherited value among them.
        let number = item(&app, "graphics.lod_scale");
        assert_eq!((number.kind, number.shown.as_str()), (pengvin_gui::SettingKind::Choice, "135% *"));
        assert_eq!(item(&app, "graphics.motion_blur_limit").placeholder, "16 *");

        let mut sections: Vec<String> = app.settings.iter().map(|item| item.section.to_string()).collect();
        sections.dedup();
        let mut expected = vec!["Preset", "Upscaling", "Neural rendering", "Frame generation", "Ray tracing", "Detail", "Effects", "Advanced"];
        expected.extend(graphics_ui::GROUPS[1..].iter().map(|group| group.title));
        assert_eq!(sections, expected);
        let listed: Vec<String> = app.settings.iter().map(|item| item.key.to_string()).filter(|key| key.starts_with("graphics.")).collect();
        // The graphics settings the table places in a main section lead, in its order; the advanced ones follow.
        let main = ["graphics.preset", "graphics.lod_scale", "graphics.grass_lod", "graphics.motion_blur", "graphics.motion_blur_scale"];
        let mut expected: Vec<&str> = main.to_vec();
        expected.extend(graphics_ui::KEYS.iter().copied().filter(|key| !main.contains(key)));
        assert_eq!(listed, expected);

        for key in graphics_ui::KEYS {
            let note = if main[1..].contains(key) { "" } else { graphics_ui::NEXT_LAUNCH };
            assert_eq!(item(&app, key).section_note.as_str(), note, "{key}");
        }
        assert!(item(&app, "display.upscaler").section_note.is_empty());

        // The Profiles page lists the base values the same way.
        let base = Snapshot::read_from(app.state.borrow().config.as_deref(), None);
        let listed = view::overrides(&base);
        let value = |key: &str| listed.iter().find(|row| row.key == key).map(|row| row.value.to_string());
        assert_eq!(value("graphics.lod_scale").as_deref(), Some("135%"));
    }

    #[test]
    fn an_unset_graphics_row_names_the_value_it_takes_and_follows_the_preset_and_profile() {
        const STREAMING: &str = "graphics.texture_streaming_quality";
        let (_surface, _folder, file, app) = settings_window("[display]\nadvanced_graphics = true\n[profile.p]\n", Some("p"), "Graphics");
        let note = |key: &str| {
            let state = app.state.borrow();
            let loaded = state.snapshot.as_ref().unwrap().loaded.as_ref().unwrap();
            loaded.graphics.iter().find(|row| row.entry.key == key).unwrap().source_note()
        };
        let pick = |key: &str, label: &str| {
            let index = choices(&item(&app, key)).iter().position(|listed| listed == label);
            app.choose(key, index.unwrap_or_else(|| panic!("{key} does not offer {label}")));
            app.accept_confirm();
            refreshed(&app, &file);
        };

        let vehicles = || item(&app, "graphics.vehicle_hd_count").placeholder.to_string();
        assert_eq!((item(&app, STREAMING).shown.as_str(), vehicles().as_str()), ("Medium *", "2 *"));
        let console = note(STREAMING);
        assert!(!console.is_empty() && item(&app, STREAMING).help.contains(&console));

        // Another preset, once applied, sets every row to its value.
        assert!(item(&app, "graphics.preset").problem.is_empty());
        app.choose("graphics.preset", 0);
        assert_eq!(written(&file, Some("p"), "graphics.preset"), None, "nothing is written before Apply");
        pick("graphics.preset", "Xbox Series S");
        assert!(item(&app, "graphics.preset").problem.is_empty());
        assert_eq!(item(&app, "graphics.preset").shown.as_str(), "Xbox Series S");
        let low = item(&app, STREAMING);
        assert_eq!((low.shown.as_str(), low.here), ("Low", true));
        assert_eq!(written(&file, Some("p"), STREAMING), Some("low".into()));
        assert_eq!(item(&app, "graphics.vehicle_hd_count").text.as_str(), "0");
        assert!(note(STREAMING).is_empty());

        // A row moved off the preset's value names the preset custom.
        pick(STREAMING, "High");
        assert_eq!(item(&app, "graphics.preset").shown.as_str(), "Custom Xbox Series S");

        // The same value picked by name is set, not inherited, and carries no note.
        pick(STREAMING, "Low");
        let set = item(&app, STREAMING);
        assert_eq!((set.shown.as_str(), set.here), ("Low", true));
        assert_eq!(written(&file, Some("p"), STREAMING), Some("low".into()));
        assert!(note(STREAMING).is_empty() && !set.help.contains('*'));
        pick(STREAMING, "Low *");
        assert_eq!(written(&file, Some("p"), STREAMING), None);

        // The base profile has its own preset.
        app.select_profile(0);
        refreshed(&app, &file);
        assert_eq!((item(&app, STREAMING).shown.as_str(), vehicles().as_str()), ("Medium *", "2 *"));
    }

    #[test]
    fn a_row_offers_a_reset_only_where_removing_its_key_changes_the_value() {
        // (case, file, profile, set here, resettable)
        let cases = [
            ("the default, written", "[audio]\nmute = false\n", None, true, false),
            ("off the default", "[audio]\nmute = true\n", None, true, true),
            ("not written", "", None, false, false),
            ("the base file's value, in a profile", "[audio]\nmute = true\n[profile.p.audio]\nmute = true\n", Some("p"), true, false),
            ("off the base file's value", "[audio]\nmute = true\n[profile.p.audio]\nmute = false\n", Some("p"), true, true),
            ("the default under a base that sets none", "[profile.p.audio]\nmute = false\n", Some("p"), true, false),
        ];
        let (_surface, _folder, file, app) = settings_window("", None, "General");
        for (case, config, profile, here, resettable) in cases {
            std::fs::write(&file, config).unwrap();
            app.state.borrow_mut().profile = profile.map(str::to_owned);
            refreshed(&app, &file);
            let row = item(&app, "audio.mute");
            assert_eq!((row.here, row.resettable), (here, resettable), "case {case}");
        }
    }

    #[test]
    fn a_preset_pick_leaves_nothing_to_reset_until_a_value_moves_off_it() {
        const STREAMING: &str = "graphics.texture_streaming_quality";
        // The advanced rows shown from the base file, so the profile sets nothing but what the test picks.
        let (_surface, _folder, file, app) = settings_window("[display]\nadvanced_graphics = true\n[profile.p]\n", Some("p"), "Graphics");
        let pick = |key: &str, label: &str| {
            let index = choices(&item(&app, key)).iter().position(|listed| listed == label);
            app.choose(key, index.unwrap_or_else(|| panic!("{key} does not offer {label}")));
            app.accept_confirm();
            refreshed(&app, &file);
        };
        let resettable = || -> Vec<String> {
            app.settings.iter().filter(|row| row.resettable).map(|row| row.key.to_string()).collect()
        };

        // The console's own preset: every key written, none a reset would change.
        pick("graphics.preset", "Xbox Series X");
        assert!(graphics_ui::KEYS.iter().all(|key| item(&app, key).here));
        assert_eq!(resettable(), Vec::<String>::new());
        assert!(!app.app().get_group_reset());

        // Another preset: only its own row differs from what removing it leaves.
        pick("graphics.preset", "Xbox Series S");
        assert_eq!(resettable(), ["graphics.preset"]);
        assert!(app.app().get_group_reset());

        // A row moved off the preset's value offers a reset too, and one moved back does not.
        pick(STREAMING, "High");
        assert_eq!(resettable(), ["graphics.preset", STREAMING]);
        pick(STREAMING, "Low");
        assert_eq!(resettable(), ["graphics.preset"]);
    }

    #[test]
    fn a_graphics_pick_is_written_to_the_open_profile_and_the_first_entry_removes_it() {
        let (_surface, _folder, file, app) = settings_window(LAYERS, Some("p"), "Graphics");
        let cases: [(&str, usize, Option<toml::Value>); 5] = [
            ("graphics.local_shadow_quality", 2, Some("medium".into())),
            ("graphics.local_shadow_quality", 0, None),
            ("graphics.vrs_enabled", 2, Some(true.into())),
            ("graphics.vrs_enabled", 0, None),
            ("graphics.preset", 0, Some("series_s".into())),
        ];
        for (key, index, want) in cases {
            app.choose(key, index);
            app.accept_confirm();
            assert_eq!(written(&file, Some("p"), key), want, "{key} entry {index}");
            refreshed(&app, &file);
        }
        assert_eq!(written(&file, None, "graphics.local_shadow_quality"), Some("ultra".into()));
    }

    #[test]
    fn a_number_typed_for_a_graphics_setting_is_written_as_typed() {
        let (_surface, _folder, file, app) = settings_window("", None, "Graphics");
        app.set_text("graphics.lod_scale", " 1.35 ");
        assert_eq!(written(&file, None, "graphics.lod_scale"), Some(1.35.into()));
        refreshed(&app, &file);
        app.set_text("graphics.lod_scale", "inf");
        assert_eq!(written(&file, None, "graphics.lod_scale"), Some(1.35.into()));
        app.set_text("graphics.lod_scale", "");
        assert_eq!(written(&file, None, "graphics.lod_scale"), None);
    }

    #[test]
    fn regaining_focus_and_the_end_of_a_run_read_the_file_again() {
        use slint::winit_030::winit::event::WindowEvent as Winit;
        let (_surface, _folder, _file, app) = settings_window("", None, "Graphics");
        let reading = || app.state.borrow().reading;
        let before = reading();
        app.window_event(&Winit::Focused(false));
        assert_eq!(reading(), before);
        app.window_event(&Winit::Focused(true));
        assert_eq!(reading(), before + 1);
        app.state.borrow_mut().activity = Activity::Playing;
        app.finished(Done::Played, false, false);
        assert_eq!(reading(), before + 2);
    }

    #[test]
    fn a_read_on_focus_keeps_the_log_on_screen_and_another_log_replaces_it() {
        use slint::winit_030::winit::event::WindowEvent as Winit;
        let logs = tempfile::tempdir().unwrap();
        let [shown, other] = ["a.log", "b.log"].map(|name| logs.path().join(name));
        for path in [&shown, &other] {
            std::fs::write(path, "a line\n").unwrap();
        }
        let config = format!("[paths]\nlogs = {:?}\n", logs.path());
        let (_surface, _folder, file, app) = settings_window(&config, None, "General");
        let open = |path: &Path| {
            app.app().invoke_open_log(LogItem { path: s(path.to_string_lossy()), ..LogItem::default() });
        };
        app.app().set_page(Page::Logs);
        app.fill_logs();
        open(&shown);
        // The read runs off the UI thread and no event loop delivers it here, so its result is set by hand.
        app.app().set_log_text(s("a line"));
        let source = app.app().get_log_source();

        app.window_event(&Winit::Focused(true));
        let reading = app.state.borrow().reading;
        app.loaded(reading, Snapshot::read_from(Some(&file), None));
        assert_eq!(app.app().get_log().path, shown.to_string_lossy().as_ref());
        assert_eq!((app.app().get_log_text().as_str(), app.app().get_log_source()), ("a line", source));

        open(&other);
        assert_eq!(app.app().get_log().path, other.to_string_lossy().as_ref());
        assert_eq!(app.app().get_log_text(), "");
    }

    #[test]
    fn a_read_keeps_a_draft_and_shows_an_outside_change_in_the_other_fields() {
        let (surface, _folder, file, app) = settings_window("", None, "Graphics");
        click(&app, SEARCH_FIELD);
        typed(&app, "graphics.manual_mip_bias");
        assert_eq!(app.settings.row_count(), 1);
        let field = (CONTROLS as f32 + 40.0, (control_boxes(&app, &surface)[0] + 20) as f32);

        // A draft survives a read that finds another key changed.
        click(&app, field);
        typed(&app, "1.5");
        settings::write(&file, None, "graphics.grass_lod", Some(&2.0.into())).unwrap();
        refreshed(&app, &file);
        pressed(&app, slint::platform::Key::Return.into());
        assert_eq!(written(&file, None, "graphics.manual_mip_bias"), Some(1.5.into()));
        refreshed(&app, &file);
        settled(&surface);

        // The same field, edited before, follows what another writer saved since.
        settings::write(&file, None, "graphics.manual_mip_bias", Some(&2.0.into())).unwrap();
        refreshed(&app, &file);
        settled(&surface);
        pressed(&app, slint::platform::Key::End.into());
        typed(&app, "5");
        pressed(&app, slint::platform::Key::Return.into());
        assert_eq!(written(&file, None, "graphics.manual_mip_bias"), Some(25.0.into()));
    }

    #[test]
    fn the_settings_search_field_filters_as_typed_and_empties_when_the_search_ends() {
        let (_surface, _folder, _file, app) = settings_window("", None, "Input");
        let listed = || app.settings.iter().map(|item| (item.key.to_string(), item.section.to_string())).collect::<Vec<_>>();
        let only_input = |rows: &[(String, String)]| {
            let state = app.state.borrow();
            let entries = &state.snapshot.as_ref().unwrap().loaded.as_ref().unwrap().entries;
            !rows.is_empty() && rows.iter().all(|(key, _)| view::group_of(entries, key).map(|(group, _)| group) == Some("Input"))
        };
        assert!(only_input(&listed()));
        assert!(!app.app().get_settings_searching());

        // The search field, the first thing in the rail, focused by a click and typed into.
        click(&app, SEARCH_FIELD);
        typed(&app, "hud");
        assert_eq!(app.app().get_settings_query(), "hud");
        assert!(app.app().get_settings_searching());
        let found = listed();
        assert!(found.iter().any(|(key, _)| key.starts_with("display.")), "{found:?}");
        assert!(found.iter().all(|(_, section)| section.starts_with("Display · ") || section.starts_with("Overlays · ")), "{found:?}");
        assert!(found.iter().any(|(key, section)| key == "display.perf_hud" && section == "Overlays · Performance overlay"), "{found:?}");
        // A setting written while searching refills the page with the search kept.
        app.fill_settings();
        assert_eq!(listed(), found);

        // A group's tab ends the search: the group is listed again and the field is empty, so the next key starts a
        // new search instead of adding to the old one.
        app.app().invoke_select_group(s("Input"));
        assert_eq!(app.app().get_settings_query(), "");
        assert!(only_input(&listed()));
        typed(&app, "x");
        assert_eq!(app.app().get_settings_query(), "x");

        // A Profiles pencil ends it the same way, on the pencil's own group.
        app.edit_setting("display.vsync");
        assert_eq!(app.app().get_settings_query(), "");
        let shown = listed();
        assert!(!shown.is_empty() && shown.iter().all(|(key, _)| key.starts_with("display.")), "{shown:?}");
        typed(&app, "y");
        assert_eq!(app.app().get_settings_query(), "y");

        // Appearance ends it too, so the box is not left holding words while the pane shows the theme.
        pengvin_gui::navigation::activate(&app.ui, "Appearance").unwrap();
        assert_eq!(app.app().get_settings_query(), "");
        click(&app, SEARCH_FIELD);
        typed(&app, "z");
        assert_eq!(app.app().get_settings_query(), "z");

        // Spaces alone are no search: the open group stays listed and picked out in the rail.
        app.app().invoke_search_settings(s("  "));
        assert!(!app.app().get_settings_searching());
        assert_eq!(listed(), shown);

        // Diagnostics turned on during a search adds the matches of its groups, with the search kept.
        let diagnostic = {
            let state = app.state.borrow();
            let entries = &state.snapshot.as_ref().unwrap().loaded.as_ref().unwrap().entries;
            entries.iter().find(|entry| entry.diagnostic).expect("a diagnostic setting").key.clone()
        };
        app.app().invoke_search_settings(s(&diagnostic));
        assert!(!listed().iter().any(|(key, _)| *key == diagnostic));
        app.app().invoke_toggle_diagnostics(true);
        assert!(listed().iter().any(|(key, _)| *key == diagnostic));
        assert_eq!(app.app().get_settings_query(), diagnostic.as_str());
    }

    #[test]
    fn launcher_vsync_row_warns_when_enabled_on_wayland_mailbox_or_non_vrr() {
        let _surface = pengvin_gui::Offscreen::new(1100, 700).expect("offscreen window");
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("config.toml");
        let app = assemble(AppWindow::new().unwrap(), Preferences::fresh(folder.path().join("gui.json")), None, None, None);
        app.state.borrow_mut().group = "Display".to_owned();
        app.app().set_page(Page::Settings);

        let fixed = pengvin_linux::drm::ConnectorInfo {
            name: "HDMI-A-1".into(),
            vrr_capable: Some(false),
            refresh_hz: Some(60),
        };
        let vrr = pengvin_linux::drm::ConnectorInfo {
            name: "DP-1".into(),
            vrr_capable: Some(true),
            refresh_hz: Some(144),
        };
        let cases = [
            ("VRR without Wayland mailbox, VSync on", true, false, vec![vrr.clone()], false, false),
            ("Wayland mailbox + fixed 60 Hz, VSync off", false, true, vec![fixed.clone()], true, false),
            ("Wayland mailbox + fixed 60 Hz, VSync on", true, true, vec![fixed.clone()], true, true),
            ("fixed 60 Hz only, VSync on", true, false, vec![fixed.clone()], true, true),
            ("Wayland mailbox only, VSync on", true, true, vec![vrr.clone()], true, true),
        ];
        for (case, vsync, wl_mailbox, connectors, expect_not_rec, expect_warn) in cases {
            std::fs::write(&file, format!("[display]\nvsync = {vsync}\n")).unwrap();
            let mut snap = Snapshot::read_from(Some(&file), None);
            snap.wayland_mailbox = wl_mailbox;
            snap.connectors = connectors;
            app.state.borrow_mut().snapshot = Some(snap);
            app.fill_settings();
            let row = app
                .settings
                .iter()
                .find(|item| item.key == shared::VSYNC)
                .expect("display.vsync row");
            assert_eq!(row.help.starts_with("Not recommended:"), expect_not_rec, "{case}: help={:?}", row.help);
            assert_eq!(row.warn, expect_warn, "{case}: warn");
        }
    }

    #[test]
    fn deleting_a_benchmark_run_waits_for_confirm_and_closes_its_details_page() {
        const RUN: &str = "0123456789abcdef0123456789abcdef";
        let _surface = pengvin_gui::Offscreen::new(1100, 700).expect("offscreen window");
        let folder = tempfile::tempdir().unwrap();
        let benchmarks = folder.path().join("benchmarks");
        std::fs::create_dir(&benchmarks).unwrap();
        let export = benchmark::export_path(&benchmarks, RUN);
        std::fs::write(&export, "{}").unwrap();
        benchmark::name_run(&benchmarks, RUN, "baseline").unwrap();
        let app = assemble(
            AppWindow::new().unwrap(),
            Preferences::fresh(folder.path().join("gui.json")),
            None,
            None,
            None,
        );

        app.ask_delete_benchmark_in(&benchmarks, "../escape");
        assert!(app.app().get_confirm().is_empty(), "non-run IDs never prompt");

        app.ask_delete_benchmark_in(&benchmarks, RUN);
        assert_eq!(app.app().get_confirm_action().as_str(), "Delete");
        assert!(app.app().get_confirm().contains("baseline"));
        assert!(export.exists(), "nothing is deleted before confirm");

        app.cancel_confirm();
        assert!(app.app().get_confirm().is_empty());
        assert!(export.exists(), "cancel leaves the export intact");

        app.app().set_page(Page::Details);
        app.app().set_benchmark_detail_id(s(RUN));
        app.ask_delete_benchmark_in(&benchmarks, RUN);
        app.accept_confirm();

        assert!(app.app().get_confirm().is_empty());
        assert!(!export.exists());
        assert!(benchmark::names(&benchmarks).is_empty());
        assert_eq!(app.app().get_page(), Page::Benchmark);
        assert!(!app.app().get_success().is_empty());
    }

    #[test]
    fn graphics_components_marks_present_steps_removable_and_refreshes_after_removal() {
        let dir = tempfile::tempdir().unwrap();
        let deps = dir.path().join("deps");
        let fsr4 = deps.join("fsr4");
        let xess = deps.join("xess");
        std::fs::create_dir_all(&fsr4).unwrap();
        std::fs::create_dir_all(&xess).unwrap();
        std::fs::write(fsr4.join("marker"), b"fsr4").unwrap();
        std::fs::write(xess.join("marker"), b"xess").unwrap();

        let config = format!("[paths]\ndeps = \"{}\"\n", deps.display());
        let (_surface, _folder, file, app) = settings_window(&config, None, "Graphics");
        app.fill_steps();
        let row = |component| app.app().get_steps().iter().find(|item| item.component == component).unwrap();
        assert!(row(Component::Fsr4).removable);
        assert!(row(Component::Xess).removable);
        assert!(!row(Component::Dlss).removable);

        let resolved = settings::resolve(Some(&file), None, &[]).unwrap();
        setup::remove_in_state(&resolved, &[Step::Xess], _folder.path(), "test", &Reporter::new(false)).unwrap();
        app.state.borrow_mut().snapshot = Some(Snapshot::read_from(Some(&file), None));
        app.fill_steps();
        assert!(!row(Component::Xess).removable);
        assert!(row(Component::Fsr4).removable);

        // A failed removal reports a removal failure instead of an installation failure.
        app.finished(Done::Removed(Step::Fsr4, Err(Failure::Locked("one run at a time".into()))), false, false);
        let failed = row(Component::Fsr4);
        assert_eq!(failed.state, StepState::Failed);
        assert!(failed.remove_failed);
        assert_eq!(failed.meta, "Close the title or wait for setup to finish.");
    }
}

#[cfg(test)]
mod gpu_tests {
    use super::{Adapter, gpu_label};

    #[test]
    fn a_card_is_named_by_its_model_and_an_integrated_one_by_its_pci_name() {
        let card = |vendor, device, name: &str, integrated| Adapter { vendor, device, name: name.to_owned(), integrated, local_vram_mib: 0, preference: 0 };
        let ids = "1002  Advanced Micro Devices, Inc. [AMD/ATI]\n\t13c0  Granite Ridge [Radeon 610M]\n\t\t1043 8877  Board\n\t744c  Navi 31\n10de  NVIDIA Corporation\n\t13c0  Other\n";
        assert_eq!(gpu_label(&card(0x1002, 0x744c, "AMD Radeon RX 7900 XTX (RADV NAVI31)", false), Some(ids)), "RX 7900 XTX");
        assert_eq!(gpu_label(&card(0x10de, 0x2487, "NVIDIA GeForce RTX 3060", false), Some(ids)), "RTX 3060");
        let igpu = card(0x1002, 0x13c0, "AMD Ryzen 9 9950X3D 16-Core Processor (RADV RAPHAEL_MENDOCINO)", true);
        assert_eq!(gpu_label(&igpu, Some(ids)), "Radeon 610M");
        assert_eq!(gpu_label(&igpu, None), "Integrated graphics");
        assert_eq!(super::pci_name(ids, 0x1002, 0x744c).as_deref(), Some("Navi 31"));
        assert_eq!(super::pci_name(ids, 0x1002, 0x1234), None);
    }

    #[test]
    fn setup_asked_forwards_the_picked_gpu_into_driver_selection() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        std::fs::write(&file, "").unwrap();
        let resolved = super::setup_asked(Some(file), None, Some((0x10de, 0x249c)))
            .unwrap()
            .resolve()
            .unwrap();
        assert_eq!(
            resolved.settings.driver.gpu,
            Some(pengvin_gpu::settings::Card { vendor: 0x10de, device: 0x249c })
        );
    }
}
