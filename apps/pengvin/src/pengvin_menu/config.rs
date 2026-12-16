#![allow(unsafe_code)]

use pengvin_hle::modules::fidelityfx::models::Fsr4Model;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering};
use pengvin_loader::frame_rate::Interval;
use pengvin_loader::graphics_settings::Graphics;
use pengvin_loader::resolution::Output;
use pengvin_gpu::settings::FrameStart;
use pengvin_gpu::external::dlss::{Active, Preset, Reconstruction};
use pengvin_probe::Mutex;
use crate::settings::FrameGeneration;
use crate::tree_lod;
pub use crate::tree_lod::{scale as tree_lod_distance, set as set_tree_lod_distance};

use super::gameplay_fov::{self, Cam};
use super::shared::{self, Rows};

pub(super) mod draft;

// Window mode, output size, frame rate, VSync, upscaler and quality are config.toml's: see `shared`.
pub const DEFAULT_ASPECT_RATIO: i32 = 0;
pub const DEFAULT_GAMMA: f32 = 15.0;          // 0..=30
pub const DEFAULT_MINIMAP_ZOOM: i32 = 5;

pub const DEFAULT_HUD_SCALE: f32 = 1.0;       // 0.80..=1.50

pub const DEFAULT_FG_MODE: i32 = 0;           // Multiplier: index + 2, up to 6x
pub const DEFAULT_FG_BACKEND: i32 = 0;

pub const DEFAULT_TAA_MODE: i32 = 2;          // 0=Off, 1=TAA, 2=TAA2
pub const DEFAULT_MOTION_BLUR: bool = true;
pub const DEFAULT_MOTION_BLUR_SCALE: f32 = 1.0; // 0.25..=2.0
pub const DEFAULT_VIEW_DISTANCE: f32 = 1.0;  // 1.0..=3.0; 1.0 is the title's own lodScale
pub const DEFAULT_TEXTURE_DETAIL: i32 = 0;    // 0=Full, 1=1 Level Down, 2=2 Levels Down
pub const DEFAULT_HDR_MODE: i32 = 0;          // 0=Auto, 1=Off, 2=On

pub const DEFAULT_VERBOSE_LOGGING: bool = false;
pub const DEFAULT_SOLID_UNFOCUSED: bool = false;
pub const DEFAULT_STROKE_WIDTH: f32 = 3.0;
pub const DEFAULT_ICON_COLOR: i32 = 0;        // 0=White, 1=Vice Pink, 2=Cyan, 3=Gold
pub const DEFAULT_ICON_SIZE_PRESET: i32 = 1;  // 0=Compact, 1=Standard, 2=Large
pub const DEFAULT_ICON_OPACITY: f32 = 1.0;

static INI_LOCK: Mutex<()> = Mutex::new(());
static LAST_INI_MTIME: Mutex<Option<std::time::SystemTime>> = Mutex::new(None);
static CONFIG_DIRTY: AtomicBool = AtomicBool::new(false);

pub fn mark_dirty() {
    CONFIG_DIRTY.store(true, Ordering::Release);
}

pub fn save_if_dirty() -> bool {
    if CONFIG_DIRTY.swap(false, Ordering::AcqRel) {
        return save_or_retry();
    }
    flush_hud_press()
}

/// [`save`], marked dirty again when it fails: what failed stays queued, and the next save, or the one at exit,
/// tries it again.
pub fn save_or_retry() -> bool {
    let saved = save();
    if !saved {
        mark_dirty();
    }
    saved
}

// The shared settings, seeded from the resolved config by `seed`.
static WINDOW_MODE: AtomicI32 = AtomicI32::new(0);
static ASPECT_RATIO: AtomicI32 = AtomicI32::new(DEFAULT_ASPECT_RATIO);
enum OutputEdit {
    Unchanged,
    Pick(Option<Output>),
}

struct OutputChoice {
    confirmed: Option<Output>,
    edit: OutputEdit,
    prior_aspect: Option<i32>,
}

impl OutputChoice {
    fn selected(&self) -> Option<Output> {
        match self.edit {
            OutputEdit::Unchanged => self.confirmed,
            OutputEdit::Pick(value) => value.or(inherited_settings().display.output),
        }
    }

    fn needs_confirm(&self, live: (u32, u32)) -> bool {
        let selected = self.selected();
        selected != self.confirmed && live != (0, 0) && output_pixels(selected, live) != live
    }
}

static OUTPUT: Mutex<OutputChoice> = Mutex::new(OutputChoice { confirmed: None, edit: OutputEdit::Unchanged, prior_aspect: None });
/// The frame rate cap the page holds: the slider's, or config.toml's until the slider is moved.
static FRAME_RATE: Mutex<Interval> = Mutex::new(Interval::Ms(10.0));
static VSYNC_ENABLED: AtomicBool = AtomicBool::new(false);
pub const GAMMA: u32 = 1;
pub const TAA: u32 = 2;
pub const BLUR: u32 = 4;
pub const BLUR_SCALE: u32 = 8;
pub const VIEW_DISTANCE: u32 = 16;
/// Detail distance, grass distance and small objects (`config.toml`, so not in `OVERRIDES`).
pub const GEOMETRY_FIELDS: u32 = 32;
/// The title's global illumination, which follows ray-traced lighting.
pub const GI: u32 = 64;
static OVERRIDES: AtomicU32 = AtomicU32::new(0);
/// The fields changed on the page this run.
static PICKED: AtomicU32 = AtomicU32::new(0);

pub fn overrides() -> u32 {
    OVERRIDES.load(Ordering::Acquire)
}

/// The live rows' fields an explicit [graphics] value still holds: it beats the ini's until the row is picked.
fn held_fields(graphics: &Graphics, picked: u32) -> u32 {
    let set = [
        (graphics.motion_blur.is_some(), BLUR),
        (graphics.motion_blur_scale.is_some(), BLUR_SCALE),
        (graphics.lod_scale.is_some(), VIEW_DISTANCE),
    ];
    set.into_iter().filter(|(set, _)| *set).fold(0, |held, (_, field)| held | field) & !picked
}

/// The run's [graphics], once the menu has read its settings.
static BOOT_GRAPHICS: OnceLock<&Graphics> = OnceLock::new();

/// The run's [graphics] while it holds the live row of `field`.
fn held(field: u32) -> Option<&'static Graphics> {
    let graphics = *BOOT_GRAPHICS.get()?;
    (held_fields(graphics, PICKED.load(Ordering::Acquire)) & field != 0).then_some(graphics)
}

/// The ini's fields to apply at boot: a held one keeps what [graphics] gave the title.
pub fn boot_fields() -> u32 {
    let picked = PICKED.load(Ordering::Acquire);
    overrides() & !BOOT_GRAPHICS.get().map_or(0, |graphics| held_fields(graphics, picked))
}

/// Whether `graphics.lod_scale`, not the View Distance row, is what the title runs with.
pub fn view_distance_held() -> bool { held(VIEW_DISTANCE).is_some() }

/// The value holding the live slider row `sid` when the slider's range and steps cannot show it.
fn off_slider(graphics: &Graphics, picked: u32, sid: u32) -> Option<f32> {
    let (field, value, snap): (_, _, fn(f32) -> f32) = match sid {
        32 => (BLUR_SCALE, graphics.motion_blur_scale, snap_blur_scale),
        50 => (VIEW_DISTANCE, graphics.lod_scale, snap_distance),
        _ => return None,
    };
    value.filter(|&value| held_fields(graphics, picked) & field != 0 && snap(value) != value)
}

/// A row changed or reset on the page counts as picked at once, though the draft applies it when the page closes.
pub(super) fn held_slider_value(sid: u32) -> Option<f32> {
    if draft::edited(sid) {
        return None;
    }
    applied_held_value(sid)
}

// What the title runs with: a held [graphics] value as it is, where the getters give the slider's nearest.
// The title gets a change only once the draft applies it, so these do not count the draft as picked.
fn applied_held_value(sid: u32) -> Option<f32> {
    off_slider(BOOT_GRAPHICS.get()?, PICKED.load(Ordering::Acquire), sid)
}
pub fn running_view_distance() -> f32 { applied_held_value(50).unwrap_or_else(view_distance) }
pub fn running_motion_blur_scale() -> f32 { applied_held_value(32).unwrap_or_else(motion_blur_scale) }

fn change(field: u32) {
    PICKED.fetch_or(field, Ordering::Release);
    OVERRIDES.fetch_or(field, Ordering::Release);
    super::engine::mark_engine_dirty(field);
}

static GAMMA_BITS: AtomicU32 = AtomicU32::new(0x4170_0000);

/// The FOV rows (`gameplay_fov::Cam` order): horizontal degrees at 16:9, 0 = the title's own FOV.
static FOV_DEGREES: [AtomicU32; 4] = [const { AtomicU32::new(0) }; 4];
static HUD_SCALE_BITS: AtomicU32 = AtomicU32::new(0x3f80_0000);
static MINIMAP_ZOOM: AtomicI32 = AtomicI32::new(DEFAULT_MINIMAP_ZOOM);

static UPSCALER_BACKEND: AtomicI32 = AtomicI32::new(6);
static UPSCALER_QUALITY: AtomicI32 = AtomicI32::new(2);
static FSR4_MODEL: AtomicI32 = AtomicI32::new(0);
static DLSS_MODEL: OnceLock<Mutex<(Preset, Reconstruction)>> = OnceLock::new();
static FG_MODE: AtomicI32 = AtomicI32::new(DEFAULT_FG_MODE);
static FG_BACKEND: AtomicI32 = AtomicI32::new(DEFAULT_FG_BACKEND);
static FRAME_START: AtomicI32 = AtomicI32::new(1);
static DEPTH_OF_FIELD: AtomicBool = AtomicBool::new(true);

static TAA_MODE: AtomicI32 = AtomicI32::new(DEFAULT_TAA_MODE);
static MOTION_BLUR: AtomicBool = AtomicBool::new(DEFAULT_MOTION_BLUR);
static MOTION_BLUR_SCALE_BITS: AtomicU32 = AtomicU32::new(0x3f80_0000);
static VIEW_DISTANCE_BITS: AtomicU32 = AtomicU32::new(0x3f80_0000);
static TEXTURE_DETAIL: AtomicI32 = AtomicI32::new(DEFAULT_TEXTURE_DETAIL);
/// `display.ray_tracing` as `RayTracing::ALL`'s index, and the Custom parts in `Part::ALL`'s order.
static RAY_TRACING: AtomicI32 = AtomicI32::new(0);
static RAY_TRACED: [AtomicBool; 3] = [AtomicBool::new(true), AtomicBool::new(true), AtomicBool::new(true)];
/// The Detail Distance, Grass Distance and Small Objects rows (`shared::GEOMETRY`): indexes into `Distance::ALL`,
/// `Distance::ALL` and `SmallObjects::ALL`.
static GEOMETRY: [AtomicI32; 3] = [AtomicI32::new(0), AtomicI32::new(0), AtomicI32::new(0)];
static HDR_MODE: AtomicI32 = AtomicI32::new(DEFAULT_HDR_MODE);

static VERBOSE_LOGGING: AtomicBool = AtomicBool::new(DEFAULT_VERBOSE_LOGGING);
static SOLID_UNFOCUSED: AtomicBool = AtomicBool::new(DEFAULT_SOLID_UNFOCUSED);
static STROKE_WIDTH_BITS: AtomicU32 = AtomicU32::new(0x4040_0000);
static ICON_COLOR: AtomicI32 = AtomicI32::new(DEFAULT_ICON_COLOR);
static ICON_SIZE_PRESET: AtomicI32 = AtomicI32::new(DEFAULT_ICON_SIZE_PRESET);
static ICON_OPACITY_BITS: AtomicU32 = AtomicU32::new(0x3f80_0000);

pub const INI: &str = "pengvin-menu.ini";

pub fn ini_path() -> PathBuf {
    super::data_dir().join(INI)
}

pub(super) fn entries(text: &str) -> impl Iterator<Item = (&str, &str)> {
    text.lines().filter_map(|raw| {
        let line = raw
            .split('#').next().unwrap_or("")
            .split("//").next().unwrap_or("")
            .split(';').next().unwrap_or("")
            .trim();
        let (k, v) = line.split_once('=')?;
        Some((k.trim(), v.trim()))
    })
}

// Frame rate and VSync picked in the menu this run. Until one is, the title runs at the config's, as it booted.
static PICKED_FRAME_RATE: AtomicBool = AtomicBool::new(false);
static PICKED_VSYNC: AtomicBool = AtomicBool::new(false);

pub fn picked_frame_rate() -> bool { PICKED_FRAME_RATE.load(Ordering::Acquire) }
pub fn picked_vsync() -> bool { PICKED_VSYNC.load(Ordering::Acquire) }

#[derive(Debug, Clone, Copy, PartialEq)]
struct Applied {
    window: i32,
    interval: Interval,
    vsync: bool,
}

static BOOT_APPLIED: OnceLock<Applied> = OnceLock::new();

/// What runs once the page's picks are applied: a picked "title timing", an unpicked key or the boot cap's own row
/// (a written 16.667 is 1000/60) keeps the boot pacing.
fn applied(boot: Applied, window: i32, interval: Option<Interval>, vsync: Option<bool>) -> Applied {
    Applied {
        window,
        interval: match interval {
            Some(Interval::Ms(ms)) if !shared::same_interval(Interval::Ms(ms), boot.interval) => Interval::Ms(ms),
            _ => boot.interval,
        },
        vsync: vsync.unwrap_or(boot.vsync),
    }
}

fn different_upscaler(backend: i32, quality: i32, model: i32, preset: i32) -> bool {
    let display = &crate::settings::get().display;
    let initial = shared::backend_of(display.upscaler) as i32;
    let changed = |(b, q)| b != initial || (b != super::gpu_caps::UpscalerBackend::Native as i32 && q != shared::quality_index(display.upscaler_quality));
    let other_network = backend == super::gpu_caps::UpscalerBackend::Fsr4 as i32 && model != display.fsr4_model.row();
    let other_preset = backend == super::gpu_caps::UpscalerBackend::Dlss as i32 && preset != dlss_index(display);
    changed((backend, quality)) || other_network || other_preset || super::ultrawide::running_upscaler().is_some_and(changed)
}

fn different_pacing(window: i32, interval: Interval, vsync: bool, start: i32) -> bool {
    BOOT_APPLIED.get().is_some_and(|&boot| {
        let initial = shared::frame_start_index(crate::settings::get().display.frame_start).min(frame_start_last());
        start != initial || applied(boot, window, Some(interval), Some(vsync)) != boot
    })
}

fn graphics_changed(detail: i32, mode: i32, parts: [bool; 3], geometry: [i32; 3]) -> bool {
    let display = &crate::settings::get().display;
    let mode = crate::settings::RayTracing::ALL[mode as usize];
    live_output() != super::engine::boot_output_size()
        || output_unconfirmed()
        || detail != i32::from(display.texture_detail.drop())
        || geometry != geometry_rows(display)
        || (display.load_ray_tracing && (mode != display.ray_tracing
            || crate::settings::parts_off(mode, parts) != display.ray_tracing_parts_off()))
}

pub fn display_changed() -> bool {
    graphics_changed(texture_detail(), ray_tracing(), [0, 1, 2].map(ray_traced), [0, 1, 2].map(geometry))
        || different_upscaler(upscaler_backend(), upscaler_quality(), fsr4_model(), dlss_preset())
        || different_pacing(window_mode(), frame_rate_interval(), vsync_enabled(), frame_start())
}

/// Changes to the shared settings not yet written to config.toml: a value, or None to remove the key.
struct Pending {
    changes: BTreeMap<&'static str, Option<toml::Value>>,
    hud_press: bool,
}

static PENDING: Mutex<Pending> = Mutex::new(Pending { changes: BTreeMap::new(), hud_press: false });

struct Labelled<T> {
    rows: Rows<T>,
    /// Each row's label as the stepper shows it: `label   N`, NUL-ended.
    labels: Vec<&'static [u8]>,
}

impl<T> Labelled<T> {
    fn new(rows: Rows<T>) -> Self {
        let labels = rows
            .labels
            .iter()
            .enumerate()
            .map(|(at, label)| &*Box::leak(format!("{label}   {}\0", at + 1).into_bytes().into_boxed_slice()))
            .collect();
        Self { rows, labels }
    }
}

/// The output rows of each Aspect Ratio row, made the first time that aspect is picked.
static OUTPUT_ROWS: [OnceLock<Labelled<Option<Output>>>; ASPECTS.len()] = [const { OnceLock::new() }; ASPECTS.len()];

/// The width over height the output rows are at: the Aspect Ratio row's, and the monitor's on Auto.
fn output_aspect(aspect_row: i32) -> f32 {
    aspect_ratio_value(aspect_row).unwrap_or_else(|| {
        let (w, h) = pengvin_win32::window::screen_size().unwrap_or((1920, 1080));
        w as f32 / h.max(1) as f32
    })
}

fn output_rows_at(aspect_row: i32) -> &'static Labelled<Option<Output>> {
    let configs = [crate::settings::get().display.output, inherited_settings().display.output];
    OUTPUT_ROWS[aspect_row.clamp(0, LAST_ASPECT) as usize].get_or_init(|| Labelled::new(shared::output_rows(output_aspect(aspect_row), &configs)))
}

fn output_rows() -> &'static Labelled<Option<Output>> {
    output_rows_at(aspect_ratio())
}

static SEEDED: std::sync::Once = std::sync::Once::new();

/// The shared settings as the run resolved them, once.
pub(super) fn seed() {
    SEEDED.call_once(|| {
        let _ = BOOT_GRAPHICS.set(&crate::settings::get().graphics);
        let display = &crate::settings::get().display;
        WINDOW_MODE.store(i32::from(!display.fullscreen), Ordering::SeqCst);
        OUTPUT.lock().unwrap_or_else(|e| e.into_inner()).confirmed = display.output;
        store_frame_rate(display.frame_interval);
        VSYNC_ENABLED.store(display.vsync, Ordering::SeqCst);
        UPSCALER_BACKEND.store(shared::backend_of(display.upscaler) as i32, Ordering::SeqCst);
        UPSCALER_QUALITY.store(shared::quality_index(display.upscaler_quality), Ordering::SeqCst);
        seed_generation(display);
        HDR_MODE.store(shared::hdr_mode_of(display.hdr), Ordering::SeqCst);
        FRAME_START.store(shared::frame_start_index(display.frame_start), Ordering::SeqCst);
        crate::vignette::set(display.vignette);
        DEPTH_OF_FIELD.store(display.depth_of_field, Ordering::SeqCst);
        let boot = Applied {
            window: window_mode(),
            interval: display.frame_interval,
            vsync: display.vsync,
        };
        let _ = BOOT_APPLIED.set(boot);
        seed_graphics(display);
    });
}

pub(super) fn seed_graphics(display: &crate::settings::Display) {
    TEXTURE_DETAIL.store(i32::from(display.texture_detail.drop()), Ordering::SeqCst);
    FSR4_MODEL.store(display.fsr4_model.row(), Ordering::SeqCst);
    store_ray_tracing(display);
    store_geometry(display);
}

/// Whether a `--set` gave `key` for this run: it wins over config.toml on the next launch too.
pub fn pinned(key: &str) -> bool {
    crate::settings::written().is_some_and(|written| written.pinned.iter().any(|pinned| pinned == key))
}

/// Writes `value` (None removes the key) to config.toml when the menu next saves.
pub(super) fn queue<T: serde::Serialize>(key: &'static str, value: Option<T>) {
    queue_change(key, value, false);
}

fn queue_change<T: serde::Serialize>(key: &'static str, value: Option<T>, hud_press: bool) {
    let value = value.and_then(|value| pengvin_core::config::shown(&value));
    if pinned(key) {
        super::log(&format!("config: {key} is saved to config.toml, but this run's --set gives it and wins on the next launch too"));
    }
    if let Ok(mut pending) = PENDING.lock() {
        pending.changes.insert(key, value);
        if key == shared::PERF_HUD {
            pending.hud_press = hud_press;
        }
    }
}

/// The shared settings the next launch gets once the menu removes a key: the file's top part when the run reads a
/// profile (only the profile's part loses the key), the config's defaults otherwise.
/// Read once, when the rows are built: the rows and every reset then agree on it, even if the file changes
/// during the run.
fn inherited() -> crate::settings::Display {
    inherited_settings().display.clone()
}

fn inherited_settings() -> &'static crate::settings::Settings {
    static INHERITED: OnceLock<crate::settings::Settings> = OnceLock::new();
    INHERITED.get_or_init(|| inherited_from(crate::settings::written()))
}

fn inherited_from(written: Option<&crate::settings::Written>) -> crate::settings::Settings {
    written
        .filter(|written| written.profile.is_some())
        .and_then(|written| crate::settings::resolve(Some(&written.file), None, &[]).ok())
        .map_or_else(crate::settings::Settings::default, |top| top.settings)
}

pub fn window_mode() -> i32 {
    pengvin_win32::window::fullscreen().map_or_else(|| WINDOW_MODE.load(Ordering::Relaxed).clamp(0, 1), |on| i32::from(!on))
}
pub fn set_window_mode(v: i32) {
    let c = v.clamp(0, 1);
    WINDOW_MODE.store(c, Ordering::SeqCst);
    queue(shared::FULLSCREEN, Some(c != super::display::MODE_WINDOWED));
    super::display::apply_live(c);
}

pub const ASPECTS: &[(&str, Option<f32>)] = &[
    ("Auto", None),
    ("16:9", Some(16.0 / 9.0)),
    ("16:10", Some(16.0 / 10.0)),
    ("21:9", Some(21.0 / 9.0)),
    ("32:9", Some(32.0 / 9.0)),
    ("4:3", Some(4.0 / 3.0)),
    ("3:2", Some(3.0 / 2.0)),
];
pub const LAST_ASPECT: i32 = ASPECTS.len() as i32 - 1;

pub fn aspect_ratio() -> i32 { ASPECT_RATIO.load(Ordering::Relaxed) }
pub fn set_aspect_ratio(v: i32) {
    let aspect = v.clamp(0, LAST_ASPECT);
    let mut output = OUTPUT.lock().unwrap_or_else(|e| e.into_inner());
    let old = ASPECT_RATIO.swap(aspect, Ordering::SeqCst);
    if old == aspect {
        return;
    }
    output.prior_aspect.get_or_insert(old);
    let target = output_aspect(aspect);
    if let Some(Output::Size(w, h)) = output.selected()
        && w as f32 / h as f32 != target
        && let Some(moved) = shared::nearest_size(h, target)
        && moved != Output::Size(w, h)
    {
        output.edit = OutputEdit::Pick(Some(moved));
    }
}
pub fn aspect_ratio_name(v: i32) -> &'static str {
    match ASPECTS.get(v as usize) {
        Some(&(name, Some(_))) => name,
        _ => "Auto (Monitor)",
    }
}
pub fn aspect_ratio_value(v: i32) -> Option<f32> {
    ASPECTS.get(v as usize)?.1
}

pub fn output_res_preset() -> i32 {
    let selected = OUTPUT.lock().unwrap_or_else(|e| e.into_inner()).selected();
    shared::output_index(&output_rows().rows, selected) as i32
}
pub fn output_res_last() -> i32 { output_rows().rows.last() }
pub fn output_res_name(v: i32) -> &'static str { output_rows().rows.labels.get(v as usize).map_or("", String::as_str) }
pub fn output_res_label(v: i32) -> Option<&'static [u8]> { output_rows().labels.get(usize::try_from(v).ok()?).copied() }
/// The output size of row `v`: None is the title's own choice.
pub fn output_res_value(v: i32) -> Option<Output> { output_rows().rows.value(v) }
pub fn set_output_res_preset(v: i32) {
    let value = output_res_value(v.clamp(0, output_res_last()));
    OUTPUT.lock().unwrap_or_else(|e| e.into_inner()).edit = OutputEdit::Pick(value);
}

static LIVE_OUTPUT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub(super) fn output_applied(w: u32, h: u32) {
    LIVE_OUTPUT.store(u64::from(w) << 32 | u64::from(h), Ordering::Release);
}

pub(super) fn live_output() -> (u32, u32) {
    match LIVE_OUTPUT.load(Ordering::Acquire) {
        0 => super::engine::boot_output_size(),
        packed => ((packed >> 32) as u32, packed as u32),
    }
}

fn output_pixels(value: Option<Output>, live: (u32, u32)) -> (u32, u32) {
    super::menu_output(value, aspect_ratio_value(aspect_ratio())).unwrap_or(live)
}

pub fn output_unconfirmed() -> bool {
    OUTPUT.lock().unwrap_or_else(|e| e.into_inner()).needs_confirm(live_output())
}

pub fn picked_output_changes_live() -> bool {
    let value = OUTPUT.lock().unwrap_or_else(|e| e.into_inner()).selected();
    let live = live_output();
    let (w, h) = output_pixels(value, live);
    (w, h) == live || super::output_changes_live(w, h)
}

pub fn finish_output(confirmed: bool) {
    let live = live_output();
    let mut output = OUTPUT.lock().unwrap_or_else(|e| e.into_inner());
    let needs_confirm = output.needs_confirm(live);
    let selected = output.selected();
    let edit = std::mem::replace(&mut output.edit, OutputEdit::Unchanged);
    if let Some(old) = output.prior_aspect.take() {
        if needs_confirm && !confirmed {
            ASPECT_RATIO.store(old, Ordering::SeqCst);
        }
        mark_dirty();
    }
    let OutputEdit::Pick(value) = edit else { return };
    if needs_confirm && !confirmed {
        return;
    }
    output.confirmed = selected;
    drop(output);
    queue(shared::OUTPUT, value);
    mark_dirty();
    let (w, h) = output_pixels(selected, live);
    if needs_confirm && super::output_changes_live(w, h) {
        super::engine::request_output(w, h);
        super::display::apply_live(window_mode());
    }
}

fn store_frame_rate(interval: Interval) {
    if let Ok(mut held) = FRAME_RATE.lock() {
        *held = interval;
    }
}

pub fn frame_rate_interval() -> Interval { FRAME_RATE.lock().map_or(Interval::Ms(0.0), |held| *held) }
pub fn frame_rate_name() -> String { shared::rate_name(frame_rate_interval()) }
fn set_frame_rate_interval(picked: Interval) {
    store_frame_rate(picked);
    PICKED_FRAME_RATE.store(true, Ordering::Release);
    let written = match picked {
        Interval::Ms(ms) => Interval::Ms(shared::written_ms(ms)),
        title => title,
    };
    queue(shared::FRAME_INTERVAL, Some(written));
}

pub fn vsync_enabled() -> bool { VSYNC_ENABLED.load(Ordering::Relaxed) }
pub fn set_vsync_enabled(v: bool) {
    VSYNC_ENABLED.store(v, Ordering::SeqCst);
    PICKED_VSYNC.store(true, Ordering::Release);
    queue(shared::VSYNC, Some(v));
}

pub fn frame_generation() -> bool { pengvin_gpu::frame_generation_running() }

pub fn gamma() -> f32 { f32::from_bits(GAMMA_BITS.load(Ordering::Relaxed)).clamp(0.0, 30.0) }
pub fn set_gamma(v: f32) {
    GAMMA_BITS.store(v.round().clamp(0.0, 30.0).to_bits(), Ordering::SeqCst);
    change(GAMMA);
}

/// The FOV row of `cam`: horizontal degrees at 16:9, 0 = "Game default" (nothing written).
pub fn fov_degrees(cam: Cam) -> u32 { FOV_DEGREES[cam as usize].load(Ordering::Relaxed) }
fn set_fov_degrees(cam: Cam, deg: u32) {
    let deg = gameplay_fov::snap_degrees(deg);
    FOV_DEGREES[cam as usize].store(deg, Ordering::SeqCst);
    gameplay_fov::note_changed(cam, deg);
}
pub fn fov_third_foot() -> i32 { fov_degrees(Cam::ThirdFoot) as i32 }
pub fn set_fov_third_foot(v: i32) { set_fov_degrees(Cam::ThirdFoot, v.max(0) as u32) }
pub fn fov_third_vehicle() -> i32 { fov_degrees(Cam::ThirdVehicle) as i32 }
pub fn set_fov_third_vehicle(v: i32) { set_fov_degrees(Cam::ThirdVehicle, v.max(0) as u32) }
pub fn fov_first_foot() -> i32 { fov_degrees(Cam::FirstFoot) as i32 }
pub fn set_fov_first_foot(v: i32) { set_fov_degrees(Cam::FirstFoot, v.max(0) as u32) }
pub fn fov_first_vehicle() -> i32 { fov_degrees(Cam::FirstVehicle) as i32 }
pub fn set_fov_first_vehicle(v: i32) { set_fov_degrees(Cam::FirstVehicle, v.max(0) as u32) }

pub fn hud_scale() -> f32 { f32::from_bits(HUD_SCALE_BITS.load(Ordering::Relaxed)).clamp(0.8, 1.5) }
pub fn set_hud_scale(v: f32) {
    let snapped = ((v * 20.0).round() / 20.0).clamp(0.8, 1.5);
    HUD_SCALE_BITS.store(snapped.to_bits(), Ordering::SeqCst);
    if !super::boot_state().is_some_and(|st| st.use_vi_ultrawide) {
        super::ultrawide::apply_hud_scale(snapped);
    }
}

pub fn minimap_zoom() -> i32 { MINIMAP_ZOOM.load(Ordering::Relaxed) }
pub fn set_minimap_zoom(level: i32) { MINIMAP_ZOOM.store(level.clamp(1, 10), Ordering::Relaxed); }

pub fn upscaler_backend() -> i32 { UPSCALER_BACKEND.load(Ordering::Relaxed).clamp(0, 6) }
pub fn set_upscaler_backend(v: i32) {
    let c = v.clamp(0, 6);
    let b = super::gpu_caps::UpscalerBackend::from_i32(c);
    if !super::gpu_caps::backend_verdict(b).supported {
        super::log(&format!(
            "config: ignoring unsupported upscaler backend {} ({})",
            b.name(),
            super::gpu_caps::backend_verdict(b).reason
        ));
        return;
    }
    UPSCALER_BACKEND.store(c, Ordering::SeqCst);
    if let Some(upscaler) = shared::upscaler_of(b) {
        queue(shared::UPSCALER, Some(upscaler));
        if !supports_generation(c) {
            set_frame_gen_backend(0);
        }
    }
}

fn quality_limit(backend: i32) -> i32 {
    if backend == super::gpu_caps::UpscalerBackend::BuiltIn as i32 { 4 } else { 5 }
}

pub fn upscaler_quality() -> i32 { UPSCALER_QUALITY.load(Ordering::Relaxed).clamp(0, quality_limit(upscaler_backend())) }
pub fn set_upscaler_quality(v: i32) {
    let c = v.clamp(0, quality_limit(upscaler_backend()));
    UPSCALER_QUALITY.store(c, Ordering::SeqCst);
    queue(shared::UPSCALER_QUALITY, Some(shared::quality_of(c)));
}
/// Clamped `<= 1.0` so the game never renders above output resolution.
pub fn upscaler_quality_scale(v: i32) -> f32 {
    match v {
        0 => 1.0,
        1 => 1.0 / 1.3,
        2 => 2.0 / 3.0,
        3 => 1.0 / 1.7,
        4 => 0.5,
        _ => 1.0 / 3.0,
    }
}
pub fn upscaler_quality_name(v: i32) -> &'static str {
    quality_name(upscaler_backend(), v)
}

pub fn quality_name(backend: i32, v: i32) -> &'static str {
    let upscaler = shared::upscaler_of(super::gpu_caps::UpscalerBackend::from_i32(backend));
    shared::quality_of(v).label(upscaler.unwrap_or(pengvin_loader::resolution::Upscaler::Off))
}

fn dlss_rows() -> &'static Labelled<Active> {
    static ROWS: OnceLock<Labelled<Active>> = OnceLock::new();
    ROWS.get_or_init(|| {
        let settings = crate::settings::get();
        let mut values = crate::setup::dlss_models(settings);
        values.sort_by_key(|model| model.ray());
        if values.is_empty() {
            values.push(settings.display.dlss_preset.active());
        }
        let labels = values.iter().map(|p| p.name().trim_start_matches("DLSS ").to_owned()).collect();
        Labelled::new(Rows { values, labels })
    })
}

fn dlss_model() -> &'static Mutex<(Preset, Reconstruction)> {
    DLSS_MODEL.get_or_init(|| {
        let display = &crate::settings::get().display;
        Mutex::new((display.dlss_preset, display.ray_reconstruction))
    })
}

pub fn dlss_selection() -> (Preset, Reconstruction) {
    *dlss_model().lock().unwrap_or_else(|e| e.into_inner())
}

fn model_index(sr: Preset, rr: Reconstruction) -> i32 {
    let active = rr.active().unwrap_or_else(|| sr.active());
    dlss_rows().rows.index(active, |a, b| a == b) as i32
}

fn dlss_index(display: &crate::settings::Display) -> i32 {
    model_index(display.dlss_preset, display.ray_reconstruction)
}

pub fn dlss_preset() -> i32 {
    let (sr, rr) = dlss_selection();
    model_index(sr, rr)
}

pub fn dlss_last() -> i32 { dlss_rows().rows.last() }
pub fn dlss_label(v: i32) -> Option<&'static [u8]> { dlss_rows().labels.get(v as usize).copied() }
pub fn dlss_preset_name(v: i32) -> &'static str { dlss_rows().rows.value(v).name() }

pub fn set_dlss_preset(v: i32) {
    let selected = dlss_rows().rows.value(v);
    let (sr, rr) = selected.selection(dlss_selection().0);
    *dlss_model().lock().unwrap_or_else(|e| e.into_inner()) = (sr, rr);
    if !selected.ray() {
        queue(shared::DLSS_PRESET, Some(sr));
    }
    queue(shared::RECONSTRUCTION, Some(rr));
}

fn reset_dlss_preset() {
    let display = inherited();
    let sr = display.dlss_preset;
    let rr = display.ray_reconstruction;
    if dlss_rows().rows.values.contains(&sr.active()) && rr.active().is_none_or(|p| dlss_rows().rows.values.contains(&p)) {
        *dlss_model().lock().unwrap_or_else(|e| e.into_inner()) = (sr, rr);
    }
    queue::<bool>(shared::DLSS_PRESET, None);
    queue::<bool>(shared::RECONSTRUCTION, None);
}

pub fn fsr_sharpness() -> f32 { pengvin_hle::modules::fidelityfx::sharpness().get() }
pub fn set_fsr_sharpness(v: f32) {
    let strength = pengvin_hle::settings::FsrSharpness::new(((v * 20.0).round() / 20.0).clamp(0.0, 1.0)).unwrap_or_default();
    pengvin_hle::modules::fidelityfx::set_sharpness(strength);
    queue(shared::FSR_SHARPNESS, Some(to_step(strength.get())));
}

fn reset_fsr_sharpness() {
    pengvin_hle::modules::fidelityfx::set_sharpness(inherited_settings().display.fsr_sharpness);
    queue::<bool>(shared::FSR_SHARPNESS, None);
}

fn generation_backend(mode: pengvin_gpu::vk::dlssg::Mode, amd: bool) -> i32 {
    use pengvin_gpu::vk::dlssg::Mode;
    match mode {
        Mode::Off => shared::fg_backend_of(if amd { FrameGeneration::Fsr } else { FrameGeneration::Off }),
        Mode::Lite => 2,
        Mode::Full => 3,
        Mode::Xefg => 4,
        Mode::Apex => 5,
    }
}

fn configured_generation(display: &crate::settings::Display) -> i32 {
    shared::fg_backend_of(display.frame_generation)
}

fn seed_generation(display: &crate::settings::Display) {
    let backend = configured_generation(display);
    FG_BACKEND.store(backend, Ordering::SeqCst);
    FG_MODE.store(display.frame_generation_frames.get() as i32 - 2, Ordering::SeqCst);
}

pub fn generation_note(selected: i32, multiplier: i32) -> Option<String> {
    let (backend, shown) = match pengvin_gpu::vk::dlssg::current() {
        Some((mode, shown)) => (generation_backend(mode, false), shown),
        None if frame_generation() => (1, 2),
        None => (0, 0),
    };
    if backend == selected && (backend < 2 || shown == multiplier as usize + 2) {
        return None;
    }
    let name = frame_gen_backend_name(backend);
    let current = if backend == 0 { name.to_owned() } else { format!("{name} {shown}x") };
    Some(format!("Current: {current}."))
}

fn apply_generation() {
    use pengvin_gpu::vk::dlssg::{self, Mode, Shown};
    let backend = frame_gen_backend();
    let mode = match backend {
        2 => Mode::Lite,
        3 => Mode::Full,
        4 => Mode::Xefg,
        5 => Mode::Apex,
        _ => Mode::Off,
    };
    if let Ok(shown) = Shown::new(frame_gen_mode() as u32 + 2) {
        dlssg::switch(mode, shown, backend == 1);
    }
}

fn selected_multiplier() -> i32 { FG_MODE.load(Ordering::Relaxed).clamp(0, 4) }
pub fn frame_gen_mode() -> i32 {
    if !variable_multiplier(frame_gen_backend()) { 0 } else { selected_multiplier() }
}
pub fn set_frame_gen_mode(v: i32) {
    if !variable_multiplier(frame_gen_backend()) { return; }
    let index = v.clamp(0, 4);
    FG_MODE.store(index, Ordering::SeqCst);
    queue(shared::MULTIPLIER, Some(index + 2));
}
pub fn frame_gen_mode_name(v: i32) -> &'static str {
    match v { 1 => "3x", 2 => "4x", 3 => "5x", 4 => "6x", _ => "2x" }
}

pub fn variable_multiplier(backend: i32) -> bool { matches!(backend, 2..=5) }
pub fn frame_gen_backend() -> i32 { FG_BACKEND.load(Ordering::Relaxed).clamp(0, 5) }
fn supports_generation(backend: i32) -> bool {
    use super::gpu_caps::UpscalerBackend;
    !matches!(UpscalerBackend::from_i32(backend), UpscalerBackend::Native | UpscalerBackend::BuiltIn)
}

pub fn set_frame_gen_backend(v: i32) {
    let v = if supports_generation(upscaler_backend()) { v.clamp(0, 5) } else { 0 };
    FG_BACKEND.store(v, Ordering::SeqCst);
    queue(shared::FRAME_GENERATION, Some(shared::frame_generation_of(v)));
}
pub fn frame_gen_backend_name(v: i32) -> &'static str {
    match v { 1 => "FSR", 2 => "DLSS Lite", 3 => "DLSS Full", 4 => "XeFG", 5 => "Apex NR", _ => "Off" }
}

/// The Low Latency row, `display.frame_start`: Off, Present-Timed or AMD Anti-Lag 2.
pub fn frame_start() -> i32 { FRAME_START.load(Ordering::Relaxed).clamp(0, frame_start_last()) }
/// The row's last choice: AMD Anti-Lag 2 only on a card that offers it.
pub fn frame_start_last() -> i32 { shared::frame_start_last(pengvin_gpu::anti_lag_offered()) }
/// Saved to config.toml and applied from the title's next frame on.
pub fn set_frame_start(v: i32) {
    let c = v.clamp(0, frame_start_last());
    FRAME_START.store(c, Ordering::SeqCst);
    let start = shared::frame_start_of(c);
    queue(shared::FRAME_START, Some(start));
    pengvin_gpu::pacing::set_live_frame_start(start);
}
pub fn frame_start_name(v: i32) -> &'static str {
    match shared::frame_start_of(v) {
        FrameStart::Off => "Off",
        FrameStart::PresentTimed => "Present-Timed",
        FrameStart::AntiLag => "AMD Anti-Lag 2",
    }
}

pub fn perf_hud() -> i32 { shared::perf_hud_index(pengvin_core::hud::level()) }
pub fn set_perf_hud(v: i32) {
    let level = shared::perf_hud_of(v);
    // A benchmark flight holds the HUD at Ultra and puts the player's level back after; a pick then isn't saved.
    if pengvin_core::hud::set(level) {
        queue(shared::PERF_HUD, Some(level));
    }
}
pub fn perf_hud_name(v: i32) -> String {
    use pengvin_core::config::Setting;
    let pengvin_core::config::Shape::Choice { options, .. } = pengvin_core::hud::Level::shape() else { return String::new() };
    options
        .get(usize::try_from(v).unwrap_or(0))
        .map_or_else(String::new, |choice| choice.label.to_string())
}
/// F3 stepped the HUD to `level`: saved to config.toml about a second after the last press, off the input thread.
pub fn perf_hud_pressed(level: pengvin_core::hud::Level) {
    queue_change(shared::PERF_HUD, Some(level), true);
    save_soon();
}

pub(crate) fn flush_hud_press() -> bool {
    let Ok(mut pending) = PENDING.lock() else { return false };
    if !pending.hud_press {
        return false;
    }
    let key = shared::PERF_HUD;
    let Some(level) = pending.changes.get(key) else { return false };
    let Some(run) = crate::settings::written() else { return false };
    if let Err(error) = crate::settings::try_write(&run.file, run.profile.as_deref(), key, level.as_ref()) {
        super::log(&format!("config: could not save {key}: {error}"));
        return false;
    }
    pending.changes.remove(key);
    pending.hud_press = false;
    true
}

fn save_soon() {
    static ASK: OnceLock<Option<std::sync::mpsc::Sender<()>>> = OnceLock::new();
    let ask = ASK.get_or_init(|| {
        let (ask, asked) = std::sync::mpsc::channel::<()>();
        std::thread::Builder::new()
            .name("pengvin-hud-save".into())
            .spawn(move || {
                while asked.recv().is_ok() {
                    while asked.recv_timeout(std::time::Duration::from_secs(1)).is_ok() {}
                    flush_hud_press();
                }
            })
            .inspect_err(|error| super::log(&format!("config: no thread to save the HUD level: {error}")))
            .ok()
            .map(|_| ask)
    });
    if let Some(ask) = ask {
        let _ = ask.send(());
    }
}

fn set_look(change: impl FnOnce(&mut pengvin_gpu::hud::Look)) -> pengvin_gpu::hud::Look {
    let mut look = pengvin_gpu::hud::look();
    change(&mut look);
    pengvin_gpu::hud::set_look(look);
    pengvin_gpu::hud::look()
}

pub fn perf_hud_corner() -> i32 { shared::perf_hud_corner_index(pengvin_gpu::hud::look().corner) }
pub fn set_perf_hud_corner(v: i32) {
    let corner = shared::perf_hud_corner_of(v);
    set_look(|look| look.corner = corner);
    queue(shared::PERF_HUD_CORNER, Some(corner));
}
pub fn perf_hud_corner_name(v: i32) -> String {
    use pengvin_core::config::Setting;
    let pengvin_core::config::Shape::Choice { options, .. } = pengvin_core::hud::Corner::shape() else { return String::new() };
    options
        .get(usize::try_from(v).unwrap_or(0))
        .map_or_else(String::new, |choice| choice.label.to_string())
}

pub fn perf_hud_scale() -> f32 { pengvin_gpu::hud::look().scale }
pub fn set_perf_hud_scale(v: f32) {
    let look = set_look(|look| look.scale = v);
    queue(shared::PERF_HUD_SCALE, Some(to_step(look.scale)));
}

/// What the overlay is drawn at: config.toml's opacity, or the level's own without one.
pub fn perf_hud_alpha() -> f32 {
    pengvin_gpu::hud::drawn_alpha(pengvin_gpu::hud::look().alpha, pengvin_core::hud::level())
}
pub fn set_perf_hud_alpha(v: f32) {
    let look = set_look(|look| look.alpha = Some(v));
    queue(shared::PERF_HUD_ALPHA, look.alpha.map(to_step));
}

pub fn perf_hud_background() -> f32 { pengvin_gpu::hud::look().background }
pub fn set_perf_hud_background(v: f32) {
    let look = set_look(|look| look.background = v);
    queue(shared::PERF_HUD_BACKGROUND, Some(to_step(look.background)));
}

/// A slider value as config.toml shows it: 0.6, not the f32's 0.6000000238418579. Every slider steps by 0.05 or 0.1.
fn to_step(v: f32) -> f64 { (f64::from(v) * 100.0).round() / 100.0 }

pub fn vignette() -> bool { crate::vignette::enabled() }
pub fn set_vignette(v: bool) {
    crate::vignette::set(v);
    queue(shared::VIGNETTE, Some(v));
}

/// The Refresh-Slot Pacing row, `display.refresh_slots`: live, the pacer reads it at its next frame.
pub fn refresh_slots() -> bool { pengvin_gpu::vk::dlssg::refresh_slots() }
pub fn set_refresh_slots(v: bool) {
    pengvin_gpu::vk::dlssg::set_refresh_slots(v);
    queue(shared::REFRESH_SLOTS, Some(v));
}

pub fn heat_haze() -> bool { crate::heat_haze::enabled() }
pub fn set_heat_haze(v: bool) {
    crate::heat_haze::set(v);
    queue(shared::HEAT_HAZE, Some(v));
}

pub fn depth_of_field() -> bool { DEPTH_OF_FIELD.load(Ordering::Relaxed) }
pub fn set_depth_of_field(v: bool) {
    DEPTH_OF_FIELD.store(v, Ordering::SeqCst);
    queue(shared::DEPTH_OF_FIELD, Some(v));
}

pub fn adaptive_triggers() -> bool { pengvin_loader::pad_effects::adaptive_triggers() }
pub fn set_adaptive_triggers(v: bool) {
    pengvin_loader::pad_effects::set_adaptive_triggers(v);
    queue(shared::ADAPTIVE_TRIGGERS, Some(v));
}

pub fn light_bar_brightness() -> f32 { pengvin_loader::pad_effects::light_bar_brightness().get() }
pub fn set_light_bar_brightness(v: f32) {
    if let Ok(level) = pengvin_loader::pad_effects::LightBarBrightness::new((v * 20.0).round() / 20.0) {
        pengvin_loader::pad_effects::set_light_bar_brightness(level);
        queue(shared::LIGHT_BAR_BRIGHTNESS, Some(level));
    }
}

pub fn controller_speaker() -> bool { pengvin_loader::haptics::controller_speaker() }
pub fn set_controller_speaker(v: bool) {
    pengvin_loader::haptics::set_controller_speaker(v);
    queue(shared::CONTROLLER_SPEAKER, Some(v));
}

pub fn taa_mode() -> i32 { TAA_MODE.load(Ordering::Relaxed).clamp(0, 2) }
pub fn set_taa_mode(v: i32) {
    TAA_MODE.store(v.clamp(0, 2), Ordering::SeqCst);
    change(TAA);
}
pub fn taa_mode_name(v: i32) -> &'static str {
    match v { 0 => "Off", 1 => "TAA", _ => "TAA 2" }
}

// Motion blur, its intensity and View Distance: the getters give what runs, the `saved_` ones what the ini keeps.
pub fn motion_blur() -> bool { held(BLUR).and_then(|graphics| graphics.motion_blur).unwrap_or_else(saved_motion_blur) }
fn saved_motion_blur() -> bool { MOTION_BLUR.load(Ordering::Relaxed) }
pub fn set_motion_blur(v: bool) {
    MOTION_BLUR.store(v, Ordering::SeqCst);
    change(BLUR);
}

/// The title's `lodScale`: how far out objects keep their detailed models. The title allows 1.0 at most; PengVIn
/// writes the launch value into its settings from the streaming tick (`mips::lod_scale`), and a change
/// through `SettingsManager::set`. A lower value shows at once; a higher one only from the next launch (blur9).
pub fn view_distance() -> f32 {
    held(VIEW_DISTANCE).and_then(|graphics| graphics.lod_scale).map_or_else(saved_view_distance, |scale| scale.clamp(1.0, 3.0))
}
fn saved_view_distance() -> f32 { f32::from_bits(VIEW_DISTANCE_BITS.load(Ordering::Relaxed)).clamp(1.0, 3.0) }
fn snap_distance(v: f32) -> f32 {
    (v.clamp(1.0, 3.0) * 4.0).round() / 4.0
}

pub fn set_view_distance(v: f32) {
    if !v.is_finite() { return; }
    let bits = snap_distance(v).to_bits();
    if bits == view_distance().to_bits() { return; }
    VIEW_DISTANCE_BITS.store(bits, Ordering::SeqCst);
    change(VIEW_DISTANCE);
}

fn reset_view_distance() {
    let held = view_distance_held();
    let default = DEFAULT_VIEW_DISTANCE.to_bits();
    if VIEW_DISTANCE_BITS.swap(default, Ordering::SeqCst) != default || held {
        change(VIEW_DISTANCE);
    }
}

/// Whether View Distance was changed in the menu this run: from then on `SettingsManager::set` carries it, and the
/// streaming tick no longer writes the launch value.
pub fn picked_view_distance() -> bool { PICKED.load(Ordering::Relaxed) & VIEW_DISTANCE != 0 }

pub fn motion_blur_scale() -> f32 {
    held(BLUR_SCALE).and_then(|graphics| graphics.motion_blur_scale).map_or_else(saved_motion_blur_scale, |scale| scale.clamp(0.25, 2.0))
}
fn saved_motion_blur_scale() -> f32 { f32::from_bits(MOTION_BLUR_SCALE_BITS.load(Ordering::Relaxed)).clamp(0.25, 2.0) }
fn snap_blur_scale(v: f32) -> f32 {
    ((v * 4.0).round() / 4.0).clamp(0.25, 2.0)
}

pub fn set_motion_blur_scale(v: f32) {
    let snapped = snap_blur_scale(v);
    MOTION_BLUR_SCALE_BITS.store(snapped.to_bits(), Ordering::SeqCst);
    change(BLUR_SCALE);
}

/// The FSR 4 Model row (`Fsr4Model::ALL`).
pub fn fsr4_model() -> i32 { FSR4_MODEL.load(Ordering::Relaxed).clamp(0, Fsr4Model::ALL.len() as i32 - 1) }
/// Applies live: FSR 4 is made again with the chosen network at its next upscaling.
pub fn set_fsr4_model(v: i32) {
    let model = Fsr4Model::ALL[v.clamp(0, Fsr4Model::ALL.len() as i32 - 1) as usize];
    FSR4_MODEL.store(model.row(), Ordering::SeqCst);
    pengvin_hle::modules::fidelityfx::models::choose(model);
    queue(shared::FSR4_MODEL, Some(model));
}

pub fn texture_detail() -> i32 { TEXTURE_DETAIL.load(Ordering::Relaxed).clamp(0, 2) }
/// Applies live: the title's next texture requests ask for that many fewer top levels.
pub fn set_texture_detail(v: i32) {
    let v = v.clamp(0, 2);
    TEXTURE_DETAIL.store(v, Ordering::SeqCst);
    let detail = crate::settings::TextureDetail::ALL[v as usize];
    crate::mips::set_texture_detail(detail.drop());
    queue(shared::TEXTURE_DETAIL, Some(detail));
}

/// The Ray Tracing row: 0 On, 1 Off, 2 Custom (`RayTracing::ALL`).
pub fn ray_tracing() -> i32 { RAY_TRACING.load(Ordering::Relaxed).clamp(0, 2) }
pub fn ray_tracing_mode() -> crate::settings::RayTracing { crate::settings::RayTracing::ALL[ray_tracing() as usize] }
/// Applies live: Off empties the next TLAS; a part off in Custom misses from the next dispatch.
pub fn set_ray_tracing(v: i32) {
    RAY_TRACING.store(v.clamp(0, 2), Ordering::SeqCst);
    queue(shared::RAY_TRACING, Some(ray_tracing_mode()));
}

/// A Custom part's row, in `Part::ALL`'s order.
pub fn ray_traced(part: usize) -> bool { RAY_TRACED[part].load(Ordering::Relaxed) }
pub fn set_ray_traced(part: usize, on: bool) {
    RAY_TRACED[part].store(on, Ordering::SeqCst);
    queue(shared::RAY_TRACED[part], Some(on));
}

fn ray_mode_row(display: &crate::settings::Display) -> i32 {
    crate::settings::RayTracing::ALL.iter().position(|m| *m == display.ray_tracing).unwrap_or(0) as i32
}

fn store_ray_tracing(display: &crate::settings::Display) {
    RAY_TRACING.store(ray_mode_row(display), Ordering::SeqCst);
    let on = [display.ray_traced_reflections, display.ray_traced_lighting, display.ray_traced_shadows];
    for (part, on) in RAY_TRACED.iter().zip(on) {
        part.store(on, Ordering::SeqCst);
    }
}

/// A geometry row's choice: 0..=3 for the distances, 0..=2 for Small Objects.
pub fn geometry(row: usize) -> i32 { GEOMETRY[row].load(Ordering::Relaxed).clamp(0, geometry_last(row)) }
pub fn geometry_last(row: usize) -> i32 {
    if row == 2 { crate::settings::SmallObjects::ALL.len() as i32 - 1 } else { crate::settings::Distance::ALL.len() as i32 - 1 }
}
/// Applies live: the title's settings get the multiplied value at the next flush.
pub fn set_geometry(row: usize, v: i32) {
    GEOMETRY[row].store(v.clamp(0, geometry_last(row)), Ordering::SeqCst);
    super::engine::mark_engine_dirty(GEOMETRY_FIELDS);
    let v = geometry(row) as usize;
    match row {
        2 => queue(shared::GEOMETRY[row], Some(crate::settings::SmallObjects::ALL[v])),
        _ => queue(shared::GEOMETRY[row], Some(crate::settings::Distance::ALL[v])),
    }
}
/// What the title's own detail distance, grass distance and small-object size are multiplied by.
pub fn geometry_scales() -> [f32; 3] {
    use crate::settings::{Distance, SmallObjects};
    [Distance::ALL[geometry(0) as usize].scale(), Distance::ALL[geometry(1) as usize].scale(), SmallObjects::ALL[geometry(2) as usize].scale()]
}

fn geometry_rows(display: &crate::settings::Display) -> [i32; 3] {
    use crate::settings::{Distance, SmallObjects};
    let at = |d: Distance| Distance::ALL.iter().position(|x| *x == d).unwrap_or(0) as i32;
    [at(display.detail_distance), at(display.grass_distance), SmallObjects::ALL.iter().position(|x| *x == display.small_objects).unwrap_or(0) as i32]
}

fn store_geometry(display: &crate::settings::Display) {
    for (row, v) in GEOMETRY.iter().zip(geometry_rows(display)) {
        row.store(v, Ordering::SeqCst);
    }
}

fn reset_geometry(row: usize) {
    GEOMETRY[row].store(geometry_rows(&inherited_settings().display)[row], Ordering::SeqCst);
    super::engine::mark_engine_dirty(GEOMETRY_FIELDS);
    queue::<bool>(shared::GEOMETRY[row], None);
}

fn apply_ray_tracing() {
    let mode = ray_tracing_mode();
    pengvin_gpu::host_rt::set_ray_tracing(mode != crate::settings::RayTracing::Off);
    pengvin_gpu::host_rt::parts::set_parts_off(crate::settings::parts_off(mode, [0, 1, 2].map(ray_traced)));
    super::engine::mark_engine_dirty(GI);
}

/// Whether the title's own global illumination goes off: with ray tracing Off, or Custom with Lighting off. Its
/// rays missing alone is not enough: a miss reads the sky, which lights the scene all the same.
pub fn title_gi_off() -> bool {
    !pengvin_gpu::host_rt::ray_tracing_loaded() || gi_off(ray_tracing_mode(), ray_traced(1))
}

fn gi_off(mode: crate::settings::RayTracing, lighting: bool) -> bool {
    use crate::settings::RayTracing;
    match mode {
        RayTracing::Off => true,
        RayTracing::Custom => !lighting,
        RayTracing::On => false,
    }
}

pub fn hdr_mode() -> i32 { HDR_MODE.load(Ordering::Relaxed).clamp(0, 2) }
pub fn set_hdr_mode(v: i32) {
    let v = v.clamp(0, 2);
    HDR_MODE.store(v, Ordering::SeqCst);
    queue(shared::HDR, shared::hdr_of(v));
}

pub fn verbose_logging() -> bool { VERBOSE_LOGGING.load(Ordering::Relaxed) }
pub fn set_verbose_logging(v: bool) { VERBOSE_LOGGING.store(v, Ordering::SeqCst); }

pub fn solid_unfocused_icon() -> bool { SOLID_UNFOCUSED.load(Ordering::Relaxed) }
pub fn set_solid_unfocused_icon(v: bool) {
    SOLID_UNFOCUSED.store(v, Ordering::SeqCst);
    super::icon::mark_style_dirty();
}

pub fn icon_stroke_width() -> f32 { f32::from_bits(STROKE_WIDTH_BITS.load(Ordering::Relaxed)).clamp(1.0, 6.0) }
pub fn set_icon_stroke_width(v: f32) {
    let clamped = (v * 2.0).round() / 2.0;
    STROKE_WIDTH_BITS.store(clamped.clamp(1.0, 6.0).to_bits(), Ordering::SeqCst);
    super::icon::mark_style_dirty();
}

pub fn icon_color() -> i32 { ICON_COLOR.load(Ordering::Relaxed).clamp(0, 3) }
pub fn set_icon_color(v: i32) {
    ICON_COLOR.store(v.clamp(0, 3), Ordering::SeqCst);
    super::icon::mark_style_dirty();
}
pub fn icon_color_name(idx: i32) -> &'static str {
    match idx { 1 => "Vice Pink", 2 => "Cyan", 3 => "Gold", _ => "White" }
}
pub fn icon_color_rgb(idx: i32) -> u32 {
    match idx { 1 => 0x00FF_5CA8, 2 => 0x0038_E8FF, 3 => 0x00FF_D15C, _ => 0x00FF_FFFF }
}

pub fn icon_size_preset() -> i32 { ICON_SIZE_PRESET.load(Ordering::Relaxed).clamp(0, 2) }
pub fn set_icon_size_preset(v: i32) {
    ICON_SIZE_PRESET.store(v.clamp(0, 2), Ordering::SeqCst);
    super::icon::mark_style_dirty();
}
pub fn icon_size_name(idx: i32) -> &'static str {
    match idx { 0 => "Compact (80%)", 2 => "Large (120%)", _ => "Standard (100%)" }
}
pub fn icon_size_scale(idx: i32) -> f32 {
    match idx { 0 => 0.80, 2 => 1.20, _ => 1.00 }
}

pub fn icon_opacity() -> f32 { f32::from_bits(ICON_OPACITY_BITS.load(Ordering::Relaxed)).clamp(0.2, 1.0) }
pub fn set_icon_opacity(v: f32) {
    let rounded = (v * 10.0).round() / 10.0;
    ICON_OPACITY_BITS.store(rounded.clamp(0.2, 1.0).to_bits(), Ordering::SeqCst);
    super::icon::mark_style_dirty();
}


pub(super) fn parse_bool(v: &str) -> Option<bool> {
    match v.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "on" | "yes" => Some(true),
        "0" | "false" | "off" | "no" => Some(false),
        _ => None,
    }
}

/// The upscaler `backend` runs as on this GPU: itself when the GPU can run it, FSR 3.1 for FSR 4 where only
/// that runs (FidelityFX falls back the same way), and Off otherwise.
pub fn on_this_gpu(backend: i32) -> i32 {
    fallback(backend, &super::gpu_caps::supported_upscalers())
}

fn fallback(backend: i32, supported: &[super::gpu_caps::UpscalerBackend]) -> i32 {
    use super::gpu_caps::UpscalerBackend;
    let wanted = UpscalerBackend::from_i32(backend);
    if supported.contains(&wanted) {
        backend
    } else if wanted == UpscalerBackend::Fsr4 && supported.contains(&UpscalerBackend::Fsr3) {
        UpscalerBackend::Fsr3 as i32
    } else {
        UpscalerBackend::Native as i32
    }
}

pub fn reconcile_with_gpu_caps() {
    UPSCALER_BACKEND.store(on_this_gpu(upscaler_backend()), Ordering::SeqCst);
    if !super::gpu_caps::supported_fg_backends().contains(&frame_gen_backend()) {
        FG_BACKEND.store(0, Ordering::SeqCst);
    }
}

pub fn reload_if_changed_on_disk() {
    let path = ini_path();
    let cur_mtime = std::fs::metadata(&path).ok().and_then(|m| m.modified().ok());
    let changed = LAST_INI_MTIME
        .lock()
        .map(|prev| cur_mtime.is_some() && *prev != cur_mtime)
        .unwrap_or(false);
    if changed {
        load();
        reconcile_with_gpu_caps();
    }
}

fn tree_distance_from_ini(text: &str) -> f32 {
    entries(text)
        .filter_map(|(k, v)| (k == "tree_lod_distance").then_some(v))
        .last()
        .and_then(|v| v.parse::<f32>().ok())
        .filter(|v| v.is_finite())
        .unwrap_or(tree_lod::DEFAULT)
}

pub fn load() {
    seed();
    let _g = INI_LOCK.lock();
    let path = ini_path();
    let cur_mtime = std::fs::metadata(&path).ok().and_then(|m| m.modified().ok());
    let Ok(text) = std::fs::read_to_string(&path) else {
        super::log(&format!("config: no {} found, using defaults", path.display()));
        return;
    };
    if let Ok(mut prev) = LAST_INI_MTIME.lock() {
        *prev = cur_mtime;
    }
    let legacy = text.starts_with("// PengVIn native pause-menu options.") && text.contains("log_forwarders = ");
    let mut fields = 0;
    let mut zoom = DEFAULT_MINIMAP_ZOOM;
    let mut old_fov_scale = None;
    let mut fov_rows_seen = false;
    for (k, v) in entries(&text) {
        match k {
            "verbose_logging" => if let Some(b) = parse_bool(v) { VERBOSE_LOGGING.store(b, Ordering::SeqCst); },
            "solid_unfocused_icon" => if let Some(b) = parse_bool(v) { SOLID_UNFOCUSED.store(b, Ordering::SeqCst); },
            "icon_stroke_width" => if let Ok(f) = v.parse::<f32>() && f.is_finite() { STROKE_WIDTH_BITS.store(f.clamp(1.0, 6.0).to_bits(), Ordering::SeqCst); },
            "icon_color" => if let Ok(i) = v.parse::<i32>() { ICON_COLOR.store(i.clamp(0, 3), Ordering::SeqCst); },
            "icon_size_preset" => if let Ok(i) = v.parse::<i32>() { ICON_SIZE_PRESET.store(i.clamp(0, 2), Ordering::SeqCst); },
            "icon_opacity" => if let Ok(f) = v.parse::<f32>() && f.is_finite() { ICON_OPACITY_BITS.store(f.clamp(0.2, 1.0).to_bits(), Ordering::SeqCst); },
            "aspect_ratio" => if let Ok(i) = v.parse::<i32>() { ASPECT_RATIO.store(i.clamp(0, LAST_ASPECT), Ordering::SeqCst); },
            "minimap_zoom" => zoom = v.parse().unwrap_or(DEFAULT_MINIMAP_ZOOM),
            "gamma" => if let Ok(f) = v.parse::<f32>() && f.is_finite() { GAMMA_BITS.store(f.clamp(0.0, 30.0).to_bits(), Ordering::SeqCst); fields |= GAMMA; },
            "fov_scale" => old_fov_scale = v.parse::<f32>().ok().filter(|f| f.is_finite()),
            k if Cam::ALL.iter().any(|cam| cam.key() == k) => {
                if let Some(cam) = Cam::ALL.into_iter().find(|cam| cam.key() == k)
                    && let Ok(d) = v.parse::<u32>()
                {
                    FOV_DEGREES[cam as usize].store(gameplay_fov::snap_degrees(d), Ordering::SeqCst);
                    fov_rows_seen = true;
                }
            }
            "hud_scale" => if let Ok(f) = v.parse::<f32>() && f.is_finite() { HUD_SCALE_BITS.store(f.clamp(0.8, 1.5).to_bits(), Ordering::SeqCst); },
            "taa_mode" => if let Ok(i) = v.parse::<i32>() { TAA_MODE.store(i.clamp(0, 2), Ordering::SeqCst); fields |= TAA; },
            "motion_blur" => if let Some(b) = parse_bool(v) { MOTION_BLUR.store(b, Ordering::SeqCst); fields |= BLUR; },
            "motion_blur_scale" => if let Ok(f) = v.parse::<f32>() && f.is_finite() { MOTION_BLUR_SCALE_BITS.store(f.clamp(0.25, 2.0).to_bits(), Ordering::SeqCst); fields |= BLUR_SCALE; },
            "view_distance" => if let Ok(f) = v.parse::<f32>() && f.is_finite() { VIEW_DISTANCE_BITS.store(snap_distance(f).to_bits(), Ordering::SeqCst); },
            _ => {}
        }
    }
    if legacy {
        if gamma() == DEFAULT_GAMMA { fields &= !GAMMA; }
        if taa_mode() == DEFAULT_TAA_MODE { fields &= !TAA; }
        if saved_motion_blur() == DEFAULT_MOTION_BLUR { fields &= !BLUR; }
        if saved_motion_blur_scale() == DEFAULT_MOTION_BLUR_SCALE { fields &= !BLUR_SCALE; }
    }
    if !fov_rows_seen {
        migrate_fov_scale(old_fov_scale);
    }
    OVERRIDES.store(fields, Ordering::Release);
    set_minimap_zoom(zoom);
    set_tree_lod_distance(tree_distance_from_ini(&text));
    super::icon::mark_style_dirty();
    super::log(&format!("config: loaded {} -> {}", path.display(), summary()));
}

/// An ini from before the per-camera FOV rows: its Player FOV Scale becomes the on-foot rows, in the degrees that
/// scale gave each camera (the vehicle rows stay at Game default); 1.00 or no scale leaves every row at Game default.
/// The next save writes the rows and drops `fov_scale`.
fn migrate_fov_scale(old: Option<f32>) {
    let Some(k) = old else { return };
    let (third, first) = gameplay_fov::migrate_old_scale(k);
    FOV_DEGREES[Cam::ThirdFoot as usize].store(third, Ordering::SeqCst);
    FOV_DEGREES[Cam::FirstFoot as usize].store(first, Ordering::SeqCst);
    let shown = |d: u32| if d == 0 { "Game default".to_owned() } else { format!("{d} deg") };
    super::log(&format!(
        "config: old fov_scale = {k:.2} carried over once: third person on foot {}, first person on foot {}, vehicle rows Game default",
        shown(third),
        shown(first)
    ));
    if third != 0 || first != 0 {
        mark_dirty();
    }
}

/// What the menu saves over an ini that holds `before`.
fn ini_text(before: &str) -> String {
    with_unmoved_lines(format_ini(), before)
}

/// `fresh` with the old display lines `before` still holds, as they were: until a run moves them into
/// config.toml (a move that failed tries again next run), the ini is the only place they are kept.
fn with_unmoved_lines(mut fresh: String, before: &str) -> String {
    let unmoved: Vec<&str> = before.lines().filter(|line| shared::is_old_ini_line(line)).collect();
    if !unmoved.is_empty() {
        if !fresh.ends_with('\n') {
            fresh.push('\n');
        }
        for line in unmoved {
            fresh.push_str(line);
            fresh.push('\n');
        }
    }
    fresh
}

fn format_ini() -> String {
    use std::fmt::Write;
    let mut ini = format!(
        "// PengVIn native pause-menu options. Saved automatically when changed in-game.\n\
         // Missing or invalid entries use their default; unknown entries are ignored.\n\
         // Window mode, output size, frame rate, VSync, the upscaler, frame generation, HDR and Anti-Lag 2 are config.toml's.\n\
         \n\
         // Display & Window\n\
         aspect_ratio = {}\n\
         minimap_zoom = {}\n\
         \n\
         // Field of view per camera: horizontal degrees at 16:9 (60 to 130); 0 keeps the title's own\n\
         fov_third_person_foot = {}\n\
         fov_third_person_vehicle = {}\n\
         fov_first_person_foot = {}\n\
         fov_first_person_vehicle = {}\n\
         \n\
         // Ultrawide (VI-Ultrawide)\n\
         hud_scale = {:.2}\n\
         \n\
         // PengVIn UI & Sidebar Vector Icon\n\
         verbose_logging = {}\n\
         solid_unfocused_icon = {}\n\
         icon_stroke_width = {:.1}\n\
         icon_color = {}\n\
         icon_size_preset = {}\n\
         icon_opacity = {:.1}\n",
        OUTPUT.lock().unwrap_or_else(|e| e.into_inner()).prior_aspect.unwrap_or_else(aspect_ratio),
        minimap_zoom(),
        fov_degrees(Cam::ThirdFoot),
        fov_degrees(Cam::ThirdVehicle),
        fov_degrees(Cam::FirstFoot),
        fov_degrees(Cam::FirstVehicle),
        hud_scale(),
        u8::from(verbose_logging()),
        u8::from(solid_unfocused_icon()),
        icon_stroke_width(),
        icon_color(),
        icon_size_preset(),
        icon_opacity(),
    );
    let fields = overrides();
    if fields & GAMMA != 0 { let _ = writeln!(ini, "gamma = {:.0}", gamma()); }
    if fields & TAA != 0 { let _ = writeln!(ini, "taa_mode = {}", taa_mode()); }
    if fields & BLUR != 0 { let _ = writeln!(ini, "motion_blur = {}", u8::from(saved_motion_blur())); }
    if saved_view_distance() != DEFAULT_VIEW_DISTANCE { let _ = writeln!(ini, "view_distance = {:.2}", saved_view_distance()); }
    if tree_lod_distance() != tree_lod::DEFAULT { let _ = writeln!(ini, "tree_lod_distance = {:.2}", tree_lod_distance()); }
    if fields & BLUR_SCALE != 0 { let _ = writeln!(ini, "motion_blur_scale = {:.2}", saved_motion_blur_scale()); }
    ini
}

pub fn save() -> bool {
    let ini = save_ini();
    let config = write_back();
    ini && config
}

fn save_ini() -> bool {
    let _g = INI_LOCK.lock();
    let path = ini_path();
    // Read first, so the old display lines it may still hold are kept; one that cannot be read is left alone.
    let before = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => {
            super::log(&format!("config: FAILED to read {} before saving it: {e}", path.display()));
            return false;
        }
    };
    let content = ini_text(&before);
    match std::fs::write(&path, content) {
        Ok(()) => {
            if let Ok(mut prev) = LAST_INI_MTIME.lock() {
                *prev = std::fs::metadata(&path).ok().and_then(|m| m.modified().ok());
            }
            super::log(&format!("config: saved {} ({})", path.display(), summary()));
            true
        }
        Err(e) => {
            super::log(&format!("config: FAILED to save {}: {e}", path.display()));
            false
        }
    }
}

/// What [`apply_ini_move`] does to a pause-menu ini from before, worked out without writing anything.
pub struct IniMove {
    pub ini: PathBuf,
    text: String,
    /// The profile whose part the keys go to; None for the file's top.
    pub profile: Option<String>,
    /// The keys config.toml gets, with their values.
    pub moved: Vec<(&'static str, toml::Value)>,
    /// The ini's keys left out because config.toml already sets them, with the ini's values.
    pub kept: Vec<(&'static str, toml::Value)>,
}

impl IniMove {
    /// The move in one line, as `pengvin run --dry-run` and the run note it.
    pub fn note(&self) -> String {
        let part = self.profile.as_deref().map_or_else(String::new, |profile| format!(" [profile.{profile}]"));
        let listed = |keys: &[(&str, toml::Value)]| keys.iter().map(|(key, value)| format!("{key} = {value}")).collect::<Vec<_>>().join(", ");
        let mut note = format!("{}: ", self.ini.display());
        if !self.moved.is_empty() {
            note.push_str(&format!("moves {} into config.toml{part}", listed(&self.moved)));
        }
        if !self.kept.is_empty() {
            if !self.moved.is_empty() {
                note.push_str("; ");
            }
            let kept: Vec<&str> = self.kept.iter().map(|(key, _)| *key).collect();
            note.push_str(&format!(
                "leaves out its {} (config.toml{part} already sets {}; the old ini is kept as {})",
                listed(&self.kept),
                kept.join(", "),
                INI_BEFORE
            ));
        }
        if self.moved.is_empty() && self.kept.is_empty() {
            note.push_str("takes out its old display settings");
        }
        note
    }
}

/// The name of the old ini's copy beside it.
const INI_BEFORE: &str = "pengvin-menu.ini.before-config";

/// Moves the shared settings a pause-menu ini from before kept into config.toml, once. The ini belongs to the
/// saves folder it sits in: one a profile's paths.saves names was that profile's, and its keys go to that
/// profile's part; any other was every profile's, and its keys go to the file's top. A key that part already sets
/// stays as the file has it. The ini keeps its other keys, and its old text is kept beside it. A run does this in
/// two steps, [`ini_move`] then [`apply_ini_move`], to tell an ini it cannot read from a file it cannot write.
#[cfg(test)]
fn move_shared_from_ini(resolved: &crate::settings::Resolved) -> Result<Option<IniMove>, crate::run::failure::Failure> {
    match ini_move(resolved)? {
        Some(planned) => apply_ini_move(&resolved.file, planned).map(Some),
        None => Ok(None),
    }
}

/// Makes the move [`ini_move`] worked out, and gives it back as made. Whether a key is set is asked again under
/// config.toml's lock, so a launcher save since then stays.
pub fn apply_ini_move(file: &std::path::Path, planned: IniMove) -> Result<IniMove, crate::run::failure::Failure> {
    use crate::run::failure::At;
    let IniMove { ini, text, profile, moved, mut kept } = planned;
    let wrote = if moved.is_empty() {
        Vec::new()
    } else {
        let changes: Vec<(&str, &toml::Value)> = moved.iter().map(|(key, value)| (*key, value)).collect();
        crate::settings::write_missing(file, profile.as_deref(), &changes)?
    };
    let (moved, set_since): (Vec<_>, Vec<_>) = moved.into_iter().partition(|(key, _)| wrote.iter().any(|wrote| wrote == key));
    kept.extend(set_since);
    // The first move's copy is the ini as it was before any: a later move keeps it.
    let before = ini.with_file_name(INI_BEFORE);
    if !before.exists() {
        replace(&before, &text).at(before.display())?;
    }
    let rest: String = text.lines().filter(|line| !shared::is_old_ini_line(line)).flat_map(|line| [line, "\n"]).collect();
    replace(&ini, &rest).at(ini.display())?;
    Ok(IniMove { ini, text, profile, moved, kept })
}

/// The move [`apply_ini_move`] would make, or None when there is no ini from before to move.
pub fn ini_move(resolved: &crate::settings::Resolved) -> Result<Option<IniMove>, crate::run::failure::Failure> {
    use crate::run::failure::At;
    use pengvin_core::config::Source;
    if !resolved.settings.title.menu {
        return Ok(None);
    }
    let ini = resolved.settings.paths.saves.join(INI);
    let text = match std::fs::read_to_string(&ini) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).at(ini.display()),
    };
    if !text.lines().any(shared::is_old_ini_line) {
        return Ok(None);
    }
    let profile = match resolved.origins.of("paths.saves") {
        Source::Profile(name) => Some(name.clone()),
        _ => None,
    };
    let part = if resolved.found {
        Some(crate::settings::resolve(Some(&resolved.file), profile.as_deref(), &[])?)
    } else {
        None
    };
    // Unset in the part the keys go to: a profile's part does not hold a key that only the file's top sets.
    let unset = |key: &str| {
        part.as_ref()
            .is_none_or(|part| matches!((part.origins.of(key), &profile), (Source::Default, _) | (Source::File, Some(_))))
    };
    let old = shared::from_old_ini(&text);
    // The ini's quality was its upscaler's. When the part keeps another upscaler, the quality would set that
    // one's scale, so it stays out too; with the same upscaler on both sides, it moves.
    let part_upscaler = part.as_ref().map(|part| pengvin_core::config::name(&part.settings.display.upscaler));
    let other_upscaler = old.iter().any(|(key, value)| {
        *key == shared::UPSCALER && !unset(key) && part_upscaler.as_deref() != value.as_str()
    });
    let (moved, kept) = old
        .into_iter()
        .partition(|(key, _)| unset(key) && !(*key == shared::UPSCALER_QUALITY && other_upscaler));
    Ok(Some(IniMove { ini, text, profile, moved, kept }))
}

/// Writes `text` to `file` through a file beside it, so that a write cut short leaves the old file whole.
fn replace(file: &std::path::Path, text: &str) -> std::io::Result<()> {
    let mut temporary = tempfile::NamedTempFile::new_in(file.parent().unwrap_or(std::path::Path::new(".")))?;
    std::io::Write::write_all(&mut temporary, text.as_bytes())?;
    temporary.persist(file).map_err(|error| error.error)?;
    Ok(())
}

/// Writes the shared settings changed in the menu to the config.toml and profile the run read. What fails to
/// write stays queued for the next save.
pub(super) fn write_back() -> bool {
    let Ok(mut pending) = PENDING.lock() else {
        return false;
    };
    let saved = write_pending(crate::settings::written(), &mut pending.changes);
    if saved {
        pending.hud_press = false;
    }
    saved
}

/// Writes `pending` to `written`'s file and profile, and empties it once written.
pub(super) fn write_pending(
    written: Option<&crate::settings::Written>,
    pending: &mut BTreeMap<&'static str, Option<toml::Value>>,
) -> bool {
    if pending.is_empty() {
        return true;
    }
    let keys: Vec<&str> = pending.keys().copied().collect();
    let Some(written) = written else {
        super::log(&format!("config: no run's config.toml to write {} to", keys.join(", ")));
        return false;
    };
    let changes: Vec<(&str, Option<&toml::Value>)> = pending.iter().map(|(key, value)| (*key, value.as_ref())).collect();
    match crate::settings::write_all(&written.file, written.profile.as_deref(), &changes) {
        Ok(()) => {
            let at = written.profile.as_deref().map_or_else(String::new, |profile| format!(" [profile.{profile}]"));
            super::log(&format!("config: wrote {} to {}{at}", keys.join(", "), written.file.display()));
            pending.clear();
            true
        }
        Err(failure) => {
            super::log(&format!("config: FAILED to write {} to {}: {failure}", keys.join(", "), written.file.display()));
            false
        }
    }
}

fn reset_window_mode() {
    let c = i32::from(!inherited().fullscreen);
    WINDOW_MODE.store(c, Ordering::SeqCst);
    queue::<bool>(shared::FULLSCREEN, None);
    super::display::apply_live(c);
}

fn reset_output_res() {
    OUTPUT.lock().unwrap_or_else(|e| e.into_inner()).edit = OutputEdit::Pick(None);
}

fn reset_frame_rate() {
    store_frame_rate(inherited().frame_interval);
    PICKED_FRAME_RATE.store(true, Ordering::Release);
    queue::<Interval>(shared::FRAME_INTERVAL, None);
}

fn reset_vsync() {
    VSYNC_ENABLED.store(inherited().vsync, Ordering::SeqCst);
    PICKED_VSYNC.store(true, Ordering::Release);
    queue::<bool>(shared::VSYNC, None);
}

fn reset_upscaler() {
    let display = inherited();
    UPSCALER_BACKEND.store(shared::backend_of(display.upscaler) as i32, Ordering::SeqCst);
    queue::<bool>(shared::UPSCALER, None);
    reconcile_with_gpu_caps();
    if !supports_generation(upscaler_backend()) {
        set_frame_gen_backend(0);
    }
}

fn reset_upscaler_quality() {
    UPSCALER_QUALITY.store(shared::quality_index(inherited().upscaler_quality), Ordering::SeqCst);
    queue::<bool>(shared::UPSCALER_QUALITY, None);
}

fn reset_frame_generation() {
    let display = inherited();
    seed_generation(&display);
    if !supports_generation(upscaler_backend()) {
        FG_BACKEND.store(0, Ordering::SeqCst);
    }
    queue::<u32>(shared::MULTIPLIER, None);
    queue::<bool>(shared::FRAME_GENERATION, None);
    reconcile_with_gpu_caps();
}

fn reset_hdr() {
    HDR_MODE.store(shared::hdr_mode_of(inherited().hdr), Ordering::SeqCst);
    queue::<bool>(shared::HDR, None);
}

fn reset_fsr4_model() {
    let model = inherited_settings().display.fsr4_model;
    FSR4_MODEL.store(model.row(), Ordering::SeqCst);
    pengvin_hle::modules::fidelityfx::models::choose(model);
    queue::<bool>(shared::FSR4_MODEL, None);
}

fn reset_texture_detail() {
    let v = inherited_settings().display.texture_detail.drop();
    TEXTURE_DETAIL.store(i32::from(v), Ordering::SeqCst);
    crate::mips::set_texture_detail(v);
    queue::<bool>(shared::TEXTURE_DETAIL, None);
}

fn reset_ray_tracing() {
    RAY_TRACING.store(ray_mode_row(&inherited_settings().display), Ordering::SeqCst);
    queue::<bool>(shared::RAY_TRACING, None);
}

fn reset_ray_traced(part: usize) {
    let d = &inherited_settings().display;
    RAY_TRACED[part].store([d.ray_traced_reflections, d.ray_traced_lighting, d.ray_traced_shadows][part], Ordering::SeqCst);
    queue::<bool>(shared::RAY_TRACED[part], None);
}

fn reset_frame_start() {
    let inherited = inherited().frame_start;
    FRAME_START.store(shared::frame_start_index(inherited), Ordering::SeqCst);
    queue::<FrameStart>(shared::FRAME_START, None);
    pengvin_gpu::pacing::set_live_frame_start(inherited);
}

fn reset_perf_hud() {
    if pengvin_core::hud::set(inherited().perf_hud) {
        queue::<bool>(shared::PERF_HUD, None);
    }
}

fn reset_perf_hud_look(key: &'static str) {
    let inherited = inherited().perf_hud_look();
    set_look(|look| match key {
        shared::PERF_HUD_CORNER => look.corner = inherited.corner,
        shared::PERF_HUD_SCALE => look.scale = inherited.scale,
        shared::PERF_HUD_ALPHA => look.alpha = inherited.alpha,
        _ => look.background = inherited.background,
    });
    queue::<bool>(key, None);
}

fn reset_refresh_slots() {
    pengvin_gpu::vk::dlssg::set_refresh_slots(inherited_settings().display.refresh_slots);
    queue::<bool>(shared::REFRESH_SLOTS, None);
}

fn reset_vignette() {
    crate::vignette::set(inherited_settings().display.vignette);
    queue::<bool>(shared::VIGNETTE, None);
}

fn reset_depth_of_field() {
    DEPTH_OF_FIELD.store(inherited_settings().display.depth_of_field, Ordering::SeqCst);
    queue::<bool>(shared::DEPTH_OF_FIELD, None);
}

fn reset_heat_haze() {
    if crate::heat_haze::available() {
        crate::heat_haze::set(inherited_settings().display.heat_haze);
        queue::<bool>(shared::HEAT_HAZE, None);
    }
}

fn reset_adaptive_triggers() {
    pengvin_loader::pad_effects::set_adaptive_triggers(inherited_settings().input.adaptive_triggers);
    queue::<bool>(shared::ADAPTIVE_TRIGGERS, None);
}

fn reset_light_bar_brightness() {
    pengvin_loader::pad_effects::set_light_bar_brightness(inherited_settings().input.light_bar_brightness);
    queue::<pengvin_loader::pad_effects::LightBarBrightness>(shared::LIGHT_BAR_BRIGHTNESS, None);
}

fn reset_controller_speaker() {
    pengvin_loader::haptics::set_controller_speaker(inherited_settings().audio.controller_speaker);
    queue::<bool>(shared::CONTROLLER_SPEAKER, None);
}

pub fn summary() -> String {
    format!(
        "win={} res={} fps={} vsync={} fov={}/{}/{}/{} hud={:.2} ups={} q={} dlss_p={} fg={} fg_backend={} hdr={} frame_start={} tree_lod={:.2} icon=({},{:.1},{},{},{:.1})",
        super::display::mode_name(window_mode()),
        output_res_name(output_res_preset()),
        frame_rate_name(),
        u8::from(vsync_enabled()),
        fov_degrees(Cam::ThirdFoot),
        fov_degrees(Cam::ThirdVehicle),
        fov_degrees(Cam::FirstFoot),
        fov_degrees(Cam::FirstVehicle),
        hud_scale(),
        super::gpu_caps::UpscalerBackend::from_i32(upscaler_backend()).name(),
        upscaler_quality_name(upscaler_quality()),
        dlss_preset_name(dlss_preset()),
        frame_gen_mode_name(frame_gen_mode()),
        frame_gen_backend_name(frame_gen_backend()),
        hdr_mode(),
        frame_start_name(frame_start()),
        tree_lod_distance(),
        u8::from(solid_unfocused_icon()),
        icon_stroke_width(),
        icon_color_name(icon_color()),
        icon_size_name(icon_size_preset()),
        icon_opacity(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::TextureDetail;

    #[test]
    fn tree_lod_ini_defaults_to_stock_for_missing_or_invalid_values() {
        for value in ["NaN", "inf", "-inf", "", "invalid"] {
            assert_eq!(tree_distance_from_ini(&format!("tree_lod_distance = {value}")), 1.0);
        }
        assert_eq!(tree_distance_from_ini("view_distance = 2.5"), 1.0);
        assert_eq!(tree_distance_from_ini("tree_lod_distance = 1.75 # test"), 1.75);
    }

    const BOOT: Applied = Applied { window: 0, interval: Interval::Ms(16.0), vsync: false };

    #[test]
    fn an_explicit_graphics_value_holds_its_live_row_until_the_row_is_picked() {
        let set = Graphics { motion_blur: Some(false), motion_blur_scale: Some(1.5), lod_scale: Some(0.75), ..Graphics::default() };
        let cases = [
            ("nothing set", Graphics::default(), 0, 0),
            ("all three set", set.clone(), 0, BLUR | BLUR_SCALE | VIEW_DISTANCE),
            ("one row picked", set.clone(), BLUR, BLUR_SCALE | VIEW_DISTANCE),
            ("all picked", set, BLUR | BLUR_SCALE | VIEW_DISTANCE, 0),
        ];
        for (name, graphics, picked, want) in cases {
            assert_eq!(held_fields(&graphics, picked), want, "case {name}");
        }
    }

    #[test]
    fn a_held_value_its_slider_cannot_show_is_named() {
        let cases = [
            ("intensity off step", 32, Some(0.6), None, 0, Some(0.6)),
            ("intensity below the slider", 32, Some(0.0), None, 0, Some(0.0)),
            ("intensity above the slider", 32, Some(4.0), None, 0, Some(4.0)),
            ("intensity on a step", 32, Some(1.5), None, 0, None),
            ("intensity picked since", 32, Some(0.6), None, BLUR_SCALE, None),
            ("distance off step", 50, None, Some(1.35), 0, Some(1.35)),
            ("distance below the slider", 50, None, Some(0.75), 0, Some(0.75)),
            ("distance above the slider", 50, None, Some(5.0), 0, Some(5.0)),
            ("distance on a step", 50, None, Some(2.5), 0, None),
            ("distance picked since", 50, None, Some(5.0), VIEW_DISTANCE, None),
            ("another row", 31, Some(0.6), Some(1.35), 0, None),
            ("nothing set", 50, None, None, 0, None),
        ];
        for (name, sid, motion_blur_scale, lod_scale, picked, want) in cases {
            let graphics = Graphics { motion_blur_scale, lod_scale, ..Graphics::default() };
            assert_eq!(off_slider(&graphics, picked, sid), want, "case {name}");
        }
    }

    #[test]
    fn the_view_distance_snaps_to_quarters_between_the_titles_own_and_three() {
        for (asked, kept) in [(2.0, 2.0), (1.1, 1.0), (1.4, 1.5), (0.5, 1.0), (9.0, 3.0)] {
            assert_eq!(snap_distance(asked), kept, "asked {asked}");
        }
    }

    #[test]
    fn the_boot_values_and_picks_back_to_them_are_no_display_change() {
        // Arrange: nothing picked, then a VSync reset and a frame rate pick that land on the boot values.
        let untouched = applied(BOOT, 0, None, None);
        let reset_vsync = applied(BOOT, 0, None, Some(false));
        let same_rate = applied(BOOT, 0, Some(Interval::Ms(16.0)), None);

        // Act + Assert: each still runs as it booted.
        assert_eq!(untouched, BOOT);
        assert_eq!(reset_vsync, BOOT, "resetting VSync to its boot value is no change");
        assert_eq!(same_rate, BOOT);
    }

    #[test]
    fn a_saved_cap_picked_again_after_another_is_no_display_change() {
        for fps in [60.0, 120.0, 144.0] {
            // Arrange: the cap booted as config.toml saved it, rounded; its row holds the exact value.
            let row = 1000.0 / fps;
            let boot = Applied { interval: Interval::Ms(shared::written_ms(row)), ..BOOT };

            // Act: another cap, then that row again.
            let other = applied(boot, 0, Some(Interval::Ms(1000.0 / 30.0)), None);
            let back = applied(boot, 0, Some(Interval::Ms(row)), None);

            // Assert
            assert_ne!(other, boot, "{fps}: another cap is a change");
            assert_eq!(back, boot, "{fps}: back to the boot cap is no change");
        }
    }

    #[test]
    fn title_timing_keeps_the_boot_pacing() {
        // Arrange + Act: "title timing" picked on a run that booted with a cap.
        let title = applied(BOOT, 0, Some(Interval::Title), None);

        // Assert: the frame clock falls back to the boot cap, so the pacing did not change.
        assert_eq!(title, BOOT);
    }

    #[test]
    fn a_live_display_or_pacing_change_differs_from_boot() {
        // Arrange + Act + Assert: each live key on its own; output size has no live path, so it is not one.
        assert_ne!(applied(BOOT, 1, None, None), BOOT, "window mode");
        assert_ne!(applied(BOOT, 0, Some(Interval::Ms(8.0)), None), BOOT, "frame rate");
        assert_ne!(applied(BOOT, 0, None, Some(true)), BOOT, "VSync");
    }

    struct Tree {
        _dir: tempfile::TempDir,
        file: PathBuf,
        ini: PathBuf,
    }

    fn tree(display: &str, menu: bool, ini: &str) -> Tree {
        let dir = tempfile::tempdir().expect("a temporary folder");
        let saves = dir.path().join("saves");
        std::fs::create_dir_all(&saves).expect("saves");
        let ini_path = saves.join(INI);
        std::fs::write(&ini_path, ini).expect("ini");
        let file = dir.path().join("config.toml");
        let text = format!(
            "[paths]\nsaves = {:?}\n\n[title]\nmenu = {menu}\n\n[display]\n{display}",
            saves.display().to_string()
        );
        std::fs::write(&file, text).expect("config.toml");
        Tree { _dir: dir, file, ini: ini_path }
    }

    fn moved(tree: &Tree) -> bool {
        let resolved = crate::settings::resolve(Some(&tree.file), None, &[]).expect("resolves");
        move_shared_from_ini(&resolved).expect("moves").is_some_and(|made| !made.moved.is_empty())
    }

    #[test]
    fn an_old_ini_gives_config_toml_the_keys_it_lacks_and_keeps_the_rest_itself() {
        let tree = tree(
            "fullscreen = true\n",
            true,
            "window_mode = 1\noutput_res_preset = 4\nframe_rate_preset = 6\ngamma = 12\n",
        );
        assert!(moved(&tree), "config.toml changed");
        let display = crate::settings::resolve(Some(&tree.file), None, &[]).expect("resolves").settings.display;
        assert!(display.fullscreen, "a key config.toml sets stays as it has it");
        assert_eq!(display.output, Some(Output::Size(2560, 1440)));
        assert_eq!(display.frame_interval, Interval::Ms(16.667));
        let ini = std::fs::read_to_string(&tree.ini).expect("ini");
        assert_eq!(ini, "gamma = 12\n", "the menu's own key stays in the ini");
        let before = std::fs::read_to_string(tree.ini.with_extension("ini.before-config")).expect("the old ini is kept beside it");
        assert_eq!(before, "window_mode = 1\noutput_res_preset = 4\nframe_rate_preset = 6\ngamma = 12\n");
        assert!(!moved(&tree), "a second run moves nothing");
    }

    #[test]
    fn an_ini_moved_before_loses_its_inert_lines_and_keeps_its_first_copy() {
        // An ini #2169's move already went through: its copy holds the six old keys; the three it left are inert.
        let tree = tree("hdr = true\n", true, "gamma = 12\nframe_gen_backend = 0\nhdr_mode = 0\namd_antilag = 0\n");
        let first = "window_mode = 1\ngamma = 12\n";
        std::fs::write(tree.ini.with_extension("ini.before-config"), first).expect("the first copy");
        assert!(!moved(&tree), "nothing goes to config.toml");
        let display = crate::settings::resolve(Some(&tree.file), None, &[]).expect("resolves").settings.display;
        assert!(display.hdr, "config.toml's HDR stays");
        assert_eq!(std::fs::read_to_string(&tree.ini).expect("ini"), "gamma = 12\n", "the inert lines are out");
        let copy = std::fs::read_to_string(tree.ini.with_extension("ini.before-config")).expect("copy");
        assert_eq!(copy, first, "the first move's copy stays");
    }

    #[test]
    fn working_out_the_move_for_a_dry_run_writes_nothing_and_names_what_moves() {
        let ini = "window_mode = 1\noutput_res_preset = 4\ngamma = 12\n";
        let tree = tree("fullscreen = true\n", true, ini);
        let config_before = std::fs::read_to_string(&tree.file).expect("config.toml");
        let resolved = crate::settings::resolve(Some(&tree.file), None, &[]).expect("resolves");
        let planned = ini_move(&resolved).expect("worked out").expect("an old ini to move");
        assert_eq!(planned.profile, None);
        assert_eq!(planned.moved, [(shared::OUTPUT, toml::Value::String("2560x1440".into()))], "fullscreen stays the file's");
        assert_eq!(planned.kept, [(shared::FULLSCREEN, toml::Value::Boolean(false))], "the ini's windowed is left out");
        assert_eq!(std::fs::read_to_string(&tree.file).expect("config.toml"), config_before);
        assert_eq!(std::fs::read_to_string(&tree.ini).expect("ini"), ini);
        assert!(!tree.ini.with_extension("ini.before-config").exists());
    }

    #[test]
    fn a_menu_save_before_the_move_keeps_the_old_keys_for_the_next_run() {
        let _guard = INI_LOCK.lock().unwrap();
        // A run whose move failed launches; the menu saves gamma; the next run moves the old keys after all.
        let old = "window_mode = 1\noutput_res_preset = 4\ngamma = 12\nframe_rate_preset = 6\n";
        let tree = tree("", true, old);
        let saved = ini_text(old);
        let fresh = format_ini();
        assert!(saved.starts_with(&fresh), "the menu's own keys as it saves them");
        assert_eq!(&saved[fresh.len()..], "window_mode = 1\noutput_res_preset = 4\nframe_rate_preset = 6\n");
        std::fs::write(&tree.ini, &saved).expect("the menu's save");
        assert!(moved(&tree), "the next run still moves them");
        let display = crate::settings::resolve(Some(&tree.file), None, &[]).expect("resolves").settings.display;
        assert!(!display.fullscreen);
        assert_eq!(display.output, Some(Output::Size(2560, 1440)));
        assert_eq!(display.frame_interval, Interval::Ms(16.667));
        assert_eq!(std::fs::read_to_string(&tree.ini).expect("ini"), fresh, "after the move: the menu's keys only");
        assert_eq!(ini_text("gamma = 12\n"), fresh, "nothing old: the menu's keys only");
    }

    #[test]
    fn the_inis_quality_stays_out_when_its_upscaler_does() {
        // config.toml has the launcher's old "off"; the ini ran FSR 4 at Performance.
        let fsr = tree("fsr4 = \"off\"\n", true, "upscaler_backend = 3\nupscaler_quality = 4\n");
        let resolved = crate::settings::resolve(Some(&fsr.file), None, &[]).expect("resolves");
        let planned = ini_move(&resolved).expect("worked out").expect("an old ini");
        assert!(planned.moved.is_empty(), "{:?}", planned.moved);
        let kept: Vec<&str> = planned.kept.iter().map(|(key, _)| *key).collect();
        assert_eq!(kept, [shared::UPSCALER, shared::UPSCALER_QUALITY]);
        let cases = [
            ("config.toml sets neither", "", vec![shared::UPSCALER, shared::UPSCALER_QUALITY]),
            // The ini's title upscaler at Performance, against config.toml's title upscaler: the quality is its.
            ("the same upscaler on both sides", "fsr4 = \"off\"\n", vec![shared::UPSCALER_QUALITY]),
        ];
        for (name, display, want) in cases {
            let tree = tree(display, true, "upscaler_backend = 6\nupscaler_quality = 4\n");
            let resolved = crate::settings::resolve(Some(&tree.file), None, &[]).expect("resolves");
            let planned = ini_move(&resolved).expect("worked out").expect("an old ini");
            let moved: Vec<&str> = planned.moved.iter().map(|(key, _)| *key).collect();
            assert_eq!(moved, want, "case {name}");
        }
    }

    #[test]
    fn the_note_names_an_ini_value_the_move_leaves_out() {
        // The ini ran at 60 FPS; config.toml says uncapped, and keeps it.
        let tree = tree("frame_interval = 0\n", true, "output_res_preset = 4\nframe_rate_preset = 6\ngamma = 12\n");
        let resolved = crate::settings::resolve(Some(&tree.file), None, &[]).expect("resolves");
        let made = move_shared_from_ini(&resolved).expect("moves").expect("an old ini");
        assert_eq!(made.kept, [(shared::FRAME_INTERVAL, toml::Value::Float(16.667))]);
        let note = made.note();
        for named in ["display.frame_interval = 16.667", "already sets display.frame_interval", INI_BEFORE, "display.output = \"2560x1440\""] {
            assert!(note.contains(named), "the note names {named}: {note}");
        }
        let display = crate::settings::resolve(Some(&tree.file), None, &[]).expect("resolves").settings.display;
        assert_eq!(display.frame_interval, Interval::Ms(0.0), "config.toml's value stays");
    }

    #[test]
    fn a_key_set_after_the_move_was_worked_out_keeps_the_files_value() {
        let tree = tree("", true, "output_res_preset = 4\nvsync_enabled = 1\n");
        let resolved = crate::settings::resolve(Some(&tree.file), None, &[]).expect("resolves");
        let planned = ini_move(&resolved).expect("worked out").expect("an old ini");
        assert_eq!(planned.moved.len(), 2, "both keys are unset when worked out");
        // The launcher saves an output size in between.
        crate::settings::write(&tree.file, None, shared::OUTPUT, Some(&toml::Value::String("1920x1080".into()))).expect("a save");
        let made = apply_ini_move(&tree.file, planned).expect("moves");
        assert_eq!(made.moved, [(shared::VSYNC, toml::Value::Boolean(true))]);
        assert_eq!(made.kept, [(shared::OUTPUT, toml::Value::String("2560x1440".into()))]);
        let display = crate::settings::resolve(Some(&tree.file), None, &[]).expect("resolves").settings.display;
        assert_eq!(display.output, Some(Output::Size(1920, 1080)), "the launcher's save stays");
        assert!(display.vsync);
    }

    #[test]
    fn texture_detail_and_ray_tracing_picked_in_the_menu_are_what_the_next_launch_reads() {
        use crate::settings::RayTracing;
        // (case, texture detail row or None to reset, ray tracing row or None to reset, shadows part or None to reset,
        // next launch: detail, ray tracing, shadows)
        let cases = [
            ("quarter, rays off", Some("quarter"), Some("off"), Some(true), (TextureDetail::Quarter, RayTracing::Off, true)),
            ("full, rays on over a file that had them off", Some("full"), Some("on"), Some(true), (TextureDetail::Full, RayTracing::On, true)),
            ("custom without shadows", Some("full"), Some("custom"), Some(false), (TextureDetail::Full, RayTracing::Custom, false)),
            ("half, ray tracing reset", Some("half"), None, Some(false), (TextureDetail::Half, RayTracing::On, false)),
            ("resets take the keys out: the defaults", None, None, None, (TextureDetail::Full, RayTracing::On, true)),
        ];
        for (name, detail, rays, shadows, want) in cases {
            let dir = tempfile::tempdir().expect("a temporary folder");
            let file = dir.path().join("config.toml");
            std::fs::write(&file, "[display]\ntexture_detail = \"half\"\nray_tracing = \"off\"\nray_traced_shadows = false\n").expect("config");
            let written = crate::settings::Written { file: file.clone(), profile: None, pinned: Vec::new() };
            let mut pending = BTreeMap::new();
            if let Some(d) = detail {
                pending.insert(shared::TEXTURE_DETAIL, Some(toml::Value::String(d.into())));
            }
            pending.insert(shared::RAY_TRACING, rays.map(|r| toml::Value::String(r.into())));
            pending.insert(shared::RAY_TRACED[2], shadows.map(toml::Value::Boolean));
            if detail.is_none() && rays.is_none() {
                pending.insert(shared::TEXTURE_DETAIL, None);
            }
            assert!(write_pending(Some(&written), &mut pending), "case {name}: written");
            let next = crate::settings::resolve(Some(&file), None, &[]).expect("resolves").settings;
            assert_eq!((next.display.texture_detail, next.display.ray_tracing, next.display.ray_traced_shadows), want, "case {name}");
        }
    }

    #[test]
    fn the_fsr4_model_picked_in_the_menu_is_what_the_next_launch_reads() {
        use pengvin_hle::modules::fidelityfx::models::Fsr4Model;
        // (case, the row's written value or None to reset, next launch's model) over a file that asks for INT8
        let cases = [
            ("lite", Some(Fsr4Model::Lite), Fsr4Model::Lite),
            ("int8 for rdna 2", Some(Fsr4Model::Int8Rdna2), Fsr4Model::Int8Rdna2),
            ("reset takes the key out: auto", None, Fsr4Model::Auto),
        ];
        for (name, model, want) in cases {
            let dir = tempfile::tempdir().expect("a temporary folder");
            let file = dir.path().join("config.toml");
            std::fs::write(&file, "[display]\nfsr4_model = \"int8\"\n").expect("config");
            let written = crate::settings::Written { file: file.clone(), profile: None, pinned: Vec::new() };
            let mut pending = BTreeMap::new();
            pending.insert(shared::FSR4_MODEL, model.and_then(|m| pengvin_core::config::shown(&m)));
            assert!(write_pending(Some(&written), &mut pending), "case {name}: written");
            let next = crate::settings::resolve(Some(&file), None, &[]).expect("resolves").settings;
            assert_eq!(next.display.fsr4_model, want, "case {name}");
        }
    }

    #[test]
    fn geometry_rows_picked_in_the_menu_are_what_the_next_launch_reads_and_multiply_the_titles_own() {
        use crate::settings::{Distance, SmallObjects};
        // (case, detail row, grass row, small objects row or None to reset each, next launch's multipliers)
        let cases = [
            ("half detail, the rest the file's", Some(2), None, None, [0.5, 0.25, 4.0]),
            ("everything lowest", Some(3), Some(3), Some(2), [0.25, 0.25, 4.0]),
            ("75% detail, fewer small objects", Some(1), Some(0), Some(1), [0.75, 1.0, 2.0]),
            ("back to full", Some(0), Some(0), Some(0), [1.0, 1.0, 1.0]),
        ];
        for (name, detail, grass, small, want) in cases {
            let dir = tempfile::tempdir().expect("a temporary folder");
            let file = dir.path().join("config.toml");
            std::fs::write(&file, "[display]\ngrass_distance = \"quarter\"\nsmall_objects = \"fewest\"\n").expect("config");
            let written = crate::settings::Written { file: file.clone(), profile: None, pinned: Vec::new() };
            let mut pending = BTreeMap::new();
            for (row, pick) in [detail, grass, small].into_iter().enumerate() {
                let Some(pick) = pick else { continue };
                let value = match row {
                    2 => pengvin_core::config::shown(&SmallObjects::ALL[pick]),
                    _ => pengvin_core::config::shown(&Distance::ALL[pick]),
                };
                pending.insert(shared::GEOMETRY[row], value);
            }
            assert!(write_pending(Some(&written), &mut pending), "case {name}: written");
            let next = crate::settings::resolve(Some(&file), None, &[]).expect("resolves").settings;
            let rows = geometry_rows(&next.display);
            let got = [Distance::ALL[rows[0] as usize].scale(), Distance::ALL[rows[1] as usize].scale(), SmallObjects::ALL[rows[2] as usize].scale()];
            assert_eq!(got, want, "case {name}");
        }
    }

    #[test]
    fn the_titles_own_lighting_goes_off_with_ray_tracing_off_or_custom_lighting_off() {
        use crate::settings::RayTracing;
        let cases = [
            ("on", RayTracing::On, true, false),
            ("on, a lighting row left off from Custom", RayTracing::On, false, false),
            ("off", RayTracing::Off, true, true),
            ("custom with lighting", RayTracing::Custom, true, false),
            ("custom without lighting", RayTracing::Custom, false, true),
        ];
        for (name, mode, lighting, off) in cases {
            assert_eq!(gi_off(mode, lighting), off, "case {name}");
        }
    }

    #[test]
    fn only_custom_leaves_a_part_out_and_only_the_parts_switched_off() {
        use crate::settings::{RayTracing, parts_off};
        use pengvin_gpu::host_rt::parts::Part;
        // (mode, reflections, lighting, shadows, parts off)
        let cases = [
            (RayTracing::On, [false, false, false], 0),
            (RayTracing::Off, [false, true, false], 0),
            (RayTracing::Custom, [true, true, true], 0),
            (RayTracing::Custom, [false, true, true], Part::Reflections.bit()),
            (RayTracing::Custom, [true, false, false], Part::Lighting.bit() | Part::Shadows.bit()),
            (RayTracing::Custom, [false, false, false], Part::Reflections.bit() | Part::Lighting.bit() | Part::Shadows.bit()),
        ];
        for (mode, on, want) in cases {
            assert_eq!(parts_off(mode, on), want, "{mode:?} {on:?}");
        }
    }

    #[test]
    fn ray_tracing_reads_the_modes_and_the_earlier_switch() {
        use crate::settings::RayTracing;
        let cases = [
            ("ray_tracing = \"on\"", RayTracing::On),
            ("ray_tracing = \"off\"", RayTracing::Off),
            ("ray_tracing = \"custom\"", RayTracing::Custom),
            ("ray_tracing = true", RayTracing::On),
            ("ray_tracing = false", RayTracing::Off),
        ];
        for (line, want) in cases {
            let dir = tempfile::tempdir().expect("a temporary folder");
            let file = dir.path().join("config.toml");
            std::fs::write(&file, format!("[display]\n{line}\n")).expect("config");
            let got = crate::settings::resolve(Some(&file), None, &[]).expect("resolves").settings.display.ray_tracing;
            assert_eq!(got, want, "{line}");
        }
    }

    #[test]
    fn the_menus_changes_go_to_the_file_and_profile_the_run_read_and_wait_when_they_cannot() {
        let dir = tempfile::tempdir().expect("a temporary folder");
        let file = dir.path().join("own.toml");
        std::fs::write(&file, "[display]\nvsync = true\n\n[profile.p.display]\nvsync = true\n").expect("config");
        let written = crate::settings::Written { file: file.clone(), profile: Some("p".into()), pinned: Vec::new() };
        let mut pending = BTreeMap::from([
            (shared::VSYNC, None),
            (shared::OUTPUT, Some(toml::Value::String("1920x1080".into()))),
        ]);
        assert!(!write_pending(None, &mut pending), "no run's file: nothing written");
        assert_eq!(pending.len(), 2, "and the changes wait");
        assert!(write_pending(Some(&written), &mut pending));
        assert!(pending.is_empty(), "written changes leave the queue");
        let p = crate::settings::resolve(Some(&file), Some("p"), &[]).expect("resolves").settings.display;
        assert_eq!(p.output, Some(Output::Size(1920, 1080)));
        let top = crate::settings::resolve(Some(&file), None, &[]).expect("resolves").settings.display;
        assert_eq!(top.output, None, "the top part is left alone");
        assert!(top.vsync, "the removal was the profile's key only");
        assert!(!std::fs::read_to_string(&file).expect("config").contains("[profile.p.display]\nvsync"), "the profile's vsync went");
    }

    #[test]
    fn shared_menu_choices_reach_the_next_launch() {
        let cases = [
            ("all on, Anti-Lag 2", 1, 2, 2, Some(true), (FrameGeneration::Fsr, true, FrameStart::AntiLag, true)),
            ("all off over a file that had them on", 0, 1, 0, Some(false), (FrameGeneration::Off, false, FrameStart::Off, false)),
            ("HDR Auto takes the key out, the default; present-timed", 1, 0, 1, None, (FrameGeneration::Fsr, false, FrameStart::PresentTimed, true)),
            ("DLSS-G without an upscaler to give it its inputs goes off", 3, 2, 0, Some(false), (FrameGeneration::Off, true, FrameStart::Off, false)),
        ];
        for (name, backend, hdr, frame_start, triggers, want) in cases {
            let dir = tempfile::tempdir().expect("a temporary folder");
            let file = dir.path().join("config.toml");
            std::fs::write(&file, "[display]\nframe_generation = true\nhdr = true\nframe_start = \"anti_lag\"\n[input]\nadaptive_triggers = false\n[audio]\ncontroller_speaker = false\n").expect("config");
            let written = crate::settings::Written { file: file.clone(), profile: None, pinned: Vec::new() };
            let mut pending = BTreeMap::new();
            pending.insert(shared::FRAME_GENERATION, pengvin_core::config::shown(&shared::frame_generation_of(backend)));
            pending.insert(shared::HDR, shared::hdr_of(hdr).map(toml::Value::Boolean));
            pending.insert(shared::ADAPTIVE_TRIGGERS, triggers.map(toml::Value::Boolean));
            pending.insert(shared::CONTROLLER_SPEAKER, triggers.map(toml::Value::Boolean));
            pending.insert(shared::FRAME_START, pengvin_core::config::shown(&shared::frame_start_of(frame_start)));
            assert!(write_pending(Some(&written), &mut pending), "case {name}: written");
            let next = crate::settings::resolve(Some(&file), None, &[]).expect("resolves").settings;
            assert_eq!((next.display.frame_generation, next.display.hdr, next.display.frame_start, next.input.adaptive_triggers, next.audio.controller_speaker), (want.0, want.1, want.2, want.3, want.3), "case {name}");
        }
    }

    #[test]
    fn a_slider_value_is_written_as_the_step_it_shows() {
        let dir = tempfile::tempdir().expect("a temporary folder");
        let file = dir.path().join("config.toml");
        std::fs::write(&file, "[display]\n").expect("config");
        let written = crate::settings::Written { file: file.clone(), profile: None, pinned: Vec::new() };
        let mut pending = BTreeMap::from([
            (shared::PERF_HUD_ALPHA, pengvin_core::config::shown(&to_step(0.6_f32))),
            (shared::PERF_HUD_SCALE, pengvin_core::config::shown(&to_step(1.1_f32))),
        ]);
        assert!(write_pending(Some(&written), &mut pending), "written");
        let text = std::fs::read_to_string(&file).expect("read back");
        assert!(text.contains("perf_hud_alpha = 0.6\n"), "{text}");
        assert!(text.contains("perf_hud_scale = 1.1\n"), "{text}");
    }

    #[test]
    fn the_performance_overlay_picked_in_the_menu_is_what_the_next_launch_reads() {
        use pengvin_core::hud::{Corner, Level};
        use pengvin_gpu::hud::Look;
        let file_had = "[display]\nperf_hud = \"ultra\"\nperf_hud_corner = \"bottom_left\"\nperf_hud_scale = 0.75\n\
                        perf_hud_alpha = 0.5\nperf_hud_background = 0.2\n";
        let defaults = (Level::Off, Look::default());
        // (case, level row, corner row, size, opacity, background; None is the row's reset: the key goes)
        type Rows = (Option<i32>, Option<i32>, Option<f32>, Option<f32>, Option<f32>);
        let cases: [(&str, Rows, (Level, Look)); 2] = [
            (
                "each row moved",
                (Some(1), Some(1), Some(1.5), Some(0.6), Some(0.3)),
                (Level::Mini, Look { alpha: Some(0.6), background: 0.3, scale: 1.5, corner: Corner::TopRight }),
            ),
            ("each row reset over a file that had them", (None, None, None, None, None), defaults),
        ];
        for (name, (level, corner, scale, alpha, background), want) in cases {
            let dir = tempfile::tempdir().expect("a temporary folder");
            let file = dir.path().join("config.toml");
            std::fs::write(&file, file_had).expect("config");
            let written = crate::settings::Written { file: file.clone(), profile: None, pinned: Vec::new() };
            let number = |value: Option<f32>| value.and_then(|value| pengvin_core::config::shown(&value));
            let mut pending = BTreeMap::from([
                (shared::PERF_HUD, level.and_then(|row| pengvin_core::config::shown(&shared::perf_hud_of(row)))),
                (shared::PERF_HUD_CORNER, corner.and_then(|row| pengvin_core::config::shown(&shared::perf_hud_corner_of(row)))),
                (shared::PERF_HUD_SCALE, number(scale)),
                (shared::PERF_HUD_ALPHA, number(alpha)),
                (shared::PERF_HUD_BACKGROUND, number(background)),
            ]);
            assert!(write_pending(Some(&written), &mut pending), "case {name}: written");
            let next = crate::settings::resolve(Some(&file), None, &[]).expect("resolves").settings.display;
            assert_eq!((next.perf_hud, next.perf_hud_look()), want, "case {name}");
        }
    }

    #[test]
    fn a_profiles_own_saves_folder_moves_its_ini_into_that_profiles_part() {
        let dir = tempfile::tempdir().expect("a temporary folder");
        let saves = dir.path().join("saves-a");
        std::fs::create_dir_all(&saves).expect("saves");
        std::fs::write(saves.join(INI), "output_res_preset = 6\n").expect("ini");
        let file = dir.path().join("config.toml");
        let text = format!(
            "[display]\noutput = \"2560x1440\"\n\n[profile.a.paths]\nsaves = {:?}\n",
            saves.display().to_string()
        );
        std::fs::write(&file, text).expect("config.toml");
        let resolved = crate::settings::resolve(Some(&file), Some("a"), &[]).expect("resolves");
        let made = move_shared_from_ini(&resolved).expect("moves").expect("an old ini");
        assert_eq!(made.moved.len(), 1, "config.toml changed");
        let top = crate::settings::resolve(Some(&file), None, &[]).expect("resolves").settings.display;
        assert_eq!(top.output, Some(Output::Size(2560, 1440)), "the top part keeps its own value");
        let a = crate::settings::resolve(Some(&file), Some("a"), &[]).expect("resolves").settings.display;
        assert_eq!(a.output, Some(Output::Size(1920, 1080)), "profile a gets its own ini's value");
    }

    #[test]
    fn an_ini_that_cannot_be_read_stops_the_move_instead_of_counting_as_none() {
        let tree = tree("", true, "");
        std::fs::remove_file(&tree.ini).expect("ini removed");
        assert!(!moved(&tree), "no ini at all is nothing to move");
        std::fs::create_dir(&tree.ini).expect("a folder where the ini goes");
        let resolved = crate::settings::resolve(Some(&tree.file), None, &[]).expect("resolves");
        assert!(move_shared_from_ini(&resolved).is_err());
    }

    #[test]
    fn a_reset_shows_what_the_next_launch_gets() {
        let dir = tempfile::tempdir().expect("a temporary folder");
        let file = dir.path().join("config.toml");
        std::fs::write(&file, "[display]\nvsync = true\n\n[profile.p.display]\nvsync = false\n").expect("config.toml");
        let cases = [
            ("no profile: the key goes, so the default", None, false),
            ("a profile: its key goes, so the top part's", Some("p"), true),
        ];
        for (name, profile, vsync) in cases {
            let written = crate::settings::Written { file: file.clone(), profile: profile.map(str::to_owned), pinned: Vec::new() };
            assert_eq!(inherited_from(Some(&written)).display.vsync, vsync, "case {name}");
        }
    }

    #[test]
    fn a_backend_this_gpu_cannot_run_reads_as_the_one_that_runs() {
        use super::super::gpu_caps::UpscalerBackend::{BuiltIn, Fsr3, Fsr4, Native};
        let cases = [
            ("supported stays", Fsr4, vec![Native, Fsr4, Fsr3], Fsr4),
            ("FSR 4 falls back to FSR 3.1", Fsr4, vec![Native, Fsr3], Fsr3),
            ("FSR 4 with no FSR at all is off", Fsr4, vec![Native], Native),
            ("anything else is off", BuiltIn, vec![Native, Fsr3], Native),
        ];
        for (name, backend, supported, want) in cases {
            assert_eq!(fallback(backend as i32, &supported), want as i32, "case {name}");
        }
    }

    #[test]
    fn with_the_menu_off_the_ini_is_left_as_it_is() {
        let text = "output_res_preset = 4\n";
        let tree = tree("", false, text);
        assert!(!moved(&tree));
        assert_eq!(std::fs::read_to_string(&tree.ini).expect("ini"), text);
    }
}
