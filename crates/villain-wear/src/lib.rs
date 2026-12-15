//! Villain Wear ported natively to PengVIn (Linux + Vulkan).
//! Author: Villain (Villain-GH) <https://github.com/Villain-GH>

#![allow(dead_code, non_snake_case, static_mut_refs, unsafe_op_in_unsafe_fn, clippy::all)]

pub const AUTHOR_CREDIT: &str = "Villain Wear by Villain (Villain-GH) <https://github.com/Villain-GH> — GPL-3.0-or-later. Any reuse or derivative must credit Villain (Villain-GH).";
#[used]
pub static AUTHOR_CREDIT_BYTES: &[u8] = b"Villain Wear by Villain (Villain-GH) <https://github.com/Villain-GH> - GPL-3.0-or-later\0";

mod ident;
mod install_state;
mod input;
mod render;
mod frame;
mod guard;
#[allow(dead_code)]
mod hook;
mod live;
mod controls;
mod overlay;
mod probe;
mod probe_live;
#[allow(dead_code)]
mod probe_logic;
mod parlor_logic;
mod parlor;
mod gate_feed;
mod live_world;
mod studio_link;
mod settings;
mod wears;
mod pswap;
mod wears_logic;
mod config_audit_logic;
#[allow(dead_code)]
mod mem;
mod preview_copy;
mod anim_play;
mod anim_wheel;
mod coll_dress;
mod outfits;
mod outfits_logic;
mod player_wear;
mod player_wear_logic;
mod model_swap;
mod target;
mod target_logic;
mod section_cam;
mod card_capture;
mod card_capture_logic;
mod owner_input_logic;
mod body_shape;
mod fitness;
mod face_sculpt;
mod hair_colour;
mod tint_test;
mod strand_zones_logic;
#[allow(dead_code)]
mod hair_map_logic;
mod noon;
mod world_freeze;
mod world_freeze_logic;
mod dnd;
mod dnd_logic;
mod nails_cam_logic;
mod shop_cam_log;
mod shop_cam_logic;
mod native_trace;
#[allow(dead_code)]
mod native_trace_logic;
mod photo_spot;
mod appearance;
mod appearance_logic;
mod photo_spot_logic;
mod cam_frame;
mod vise_link;
mod runtime;
mod dropped;
#[allow(dead_code)]
mod recolor_logic;
mod recolor_test;
mod fur_probe;
#[allow(dead_code)]
mod fur_probe_logic;
mod mat_override;
mod mask_texture;
mod eye_colour;
mod addon_host;
mod furry_aggro;
mod furry_aggro_logic;
mod fur_hostility;
mod vehicle_gate;
mod vehicle_gate_logic;
mod fur_hostility_logic;
mod menu_calm;
mod menu_calm_logic;
mod mask_vignette;
mod mask_vignette_logic;
mod add_items;
#[allow(dead_code)]
mod add_items_logic;
mod pack_hold;
#[allow(dead_code)]
mod pack_hold_logic;
mod mesh_patch;
#[allow(dead_code)]
mod mesh_patch_logic;
mod fur_capture;
mod minimap_zoom;
mod vb_refresh;
mod people_slots;
mod characters;
mod saved_looks;

use std::io::Write;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use cac_core::{BaseTable, Catalog, SlotBook};

const VERSION: &str = "0.1.0 (pengvin-native)";

#[used]
pub static VILLAIN_WEAR_ATTRIBUTION: &[u8] =
    b"Villain Wear - Copyright (c) 2026 Villain (https://github.com/Villain-GH) - GPL-3.0-or-later.\0";

pub(crate) static CATALOG: OnceLock<std::sync::Arc<Catalog>> = OnceLock::new();
pub(crate) static PROTAG_SWAP_LOADED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub(crate) static STORY_CAST: OnceLock<cac_core::story_cast::StoryCast> = OnceLock::new();
pub(crate) static GAME_BASE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
pub(crate) static HEIGHTS: std::sync::Mutex<Option<cac_core::height::HeightBook>> = std::sync::Mutex::new(None);
pub(crate) static PEOPLE_PIECES: OnceLock<cac_core::people::PeoplePieces> = OnceLock::new();

static DATA_DIR: OnceLock<PathBuf> = OnceLock::new();

/// Called by the PengVIn host for each external Villain Wear extension `.so` discovered in `/mods`.
pub fn register_addon(dir: PathBuf, init_fn: addon_host::WearAddonInitFn) {
    addon_host::register_addon(dir, init_fn);
}

pub(crate) fn catalog() -> Option<&'static std::sync::Arc<Catalog>> {
    CATALOG.get()
}

pub(crate) fn catalog_category(item: u32) -> Option<String> {
    catalog()?.get(item).map(|it| {
        if it.category == "Underwear" {
            if let Some(p) = crate::probe_logic::underwear_part(&it.name) {
                return p.to_string();
            }
        }
        it.category.clone()
    })
}

pub(crate) fn no_default_var(item: u32) -> Option<u32> {
    catalog().and_then(|c| c.styles().no_default_var(item))
}

pub(crate) fn has_hat_hair(item: u32) -> bool {
    catalog().is_some_and(|c| c.styles().has_hat_hair(item))
}

pub(crate) fn beside(name: &str) -> Option<PathBuf> {
    DATA_DIR.get().map(|d| d.join(name))
}

const STYLES_FILE: &str = "villain-wear-styles.tsv";
const MAX_CATALOG_BYTES: u64 = 24 * 1024 * 1024;
const MAX_SLOTS_BYTES: u64 = 2 * 1024 * 1024;

fn read_small(path: &std::path::Path, max: u64) -> Result<String, String> {
    let len = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    if len > max {
        return Err(format!("{len} bytes is over the {max} byte limit"));
    }
    std::fs::read_to_string(path).map_err(|e| e.to_string())
}

pub(crate) fn local_timestamp() -> String {
    let dur = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let secs = dur.as_secs() as libc::time_t;
    let sub = dur.subsec_millis();
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let ok = unsafe { !libc::localtime_r(&secs, &mut tm).is_null() };
    if ok {
        let year = tm.tm_year + 1900;
        let mon = tm.tm_mon + 1;
        let day = tm.tm_mday;
        let h = tm.tm_hour;
        let m = tm.tm_min;
        let s = tm.tm_sec;
        format!("{year:04}-{mon:02}-{day:02}T{h:02}:{m:02}:{s:02}.{sub:03}")
    } else {
        let s_day = (dur.as_secs()) % 86400;
        format!(
            "1970-01-01T{:02}:{:02}:{:02}.{sub:03}",
            s_day / 3600,
            (s_day % 3600) / 60,
            s_day % 60
        )
    }
}

/// Model menu "dress as": names the story cast id for the played lead in `protagonist-swap.ini`, which the built-in
/// Protagonist Swap (`pswap`) reads again every second.
pub(crate) fn protag_swap_dress(id: Option<&str>) -> Result<&'static str, String> {
    use std::sync::atomic::Ordering::Relaxed;
    if !PROTAG_SWAP_LOADED.load(Relaxed) {
        return Err("Protagonist Swap is not loaded".into());
    }
    let lead = match model_swap::original_lead().or_else(add_items::player_body) {
        Some(cac_core::Gender::Female) => "lucia",
        Some(cac_core::Gender::Male) => "jason",
        _ => return Err("the played lead is not known yet".into()),
    };
    let text = match read_beside(cac_core::story_cast::SWAP_INI, 1 << 16) {
        Some(Ok(t)) => t,
        Some(Err(e)) => return Err(format!("{} not read: {e}", cac_core::story_cast::SWAP_INI)),
        None => String::new(),
    };
    let new = cac_core::story_cast::swap_ini_with(&text, lead, id.unwrap_or(lead));
    if write_beside_atomic(cac_core::story_cast::SWAP_INI, &new) {
        if let Some(line) = crate::pswap::settings::reload() {
            crate::pswap::log(&line);
        }
        Ok(lead)
    } else {
        Err(format!("{} not written", cac_core::story_cast::SWAP_INI))
    }
}

pub(crate) fn builtin_data(name: &str) -> Option<&'static str> {
    match name {
        "catalog-kerosene.tsv" => Some(include_str!("../data/catalog-kerosene.tsv")),
        "catalog-menyoo.tsv" => Some(include_str!("../data/catalog-menyoo.tsv")),
        "catalog-modmee-extra.tsv" => Some(include_str!("../data/catalog-modmee-extra.tsv")),
        "catalog-models.tsv" => Some(include_str!("../data/catalog-models.tsv")),
        "catalog-basemesh.tsv" => Some(include_str!("../data/catalog-basemesh.tsv")),
        "catalog-tattoo-zones.tsv" => Some(include_str!("../data/catalog-tattoo-zones.tsv")),
        "catalog-owner-names.tsv" => Some(include_str!("../data/catalog-owner-names.tsv")),
        "catalog-people.tsv" => Some(include_str!("../data/catalog-people.tsv")),
        "catalog-people-models.tsv" => Some(include_str!("../data/catalog-people-models.tsv")),
        "villain-wear-story-cast.tsv" => Some(include_str!("../data/villain-wear-story-cast.tsv")),
        "villain-wear-furry.tsv" => Some(include_str!("../data/villain-wear-furry.tsv")),
        "villain-wear-fur-palette.tsv" => Some(include_str!("../data/villain-wear-fur-palette.tsv")),
        "villain-wear-anims.tsv" => Some(include_str!("../data/villain-wear-anims.tsv")),
        "villain-wear-unavailable.tsv" => Some(include_str!("../data/villain-wear-unavailable.tsv")),
        "villain-wear-pack-owners.tsv" => Some(include_str!("../data/villain-wear-pack-owners.tsv")),
        "villain-wear-heights.tsv" => Some(include_str!("../data/villain-wear-heights.tsv")),
        _ => None,
    }
}

/// Reads `name` from the data folder when present, falling back to the embedded copy so
/// Villain Wear works out of the box with zero external files on disk.
pub(crate) fn read_data_or_builtin(name: &str, max: u64) -> Option<String> {
    if let Some(path) = beside(name) {
        if let Ok(text) = read_small(&path, max) {
            return Some(text);
        }
    }
    builtin_data(name).map(str::to_owned)
}

pub(crate) fn read_beside(name: &str, max: u64) -> Option<Result<String, String>> {
    if let Some(path) = beside(name) {
        if path.exists() {
            return Some(read_small(&path, max));
        }
    }
    builtin_data(name).map(|s| Ok(s.to_owned()))
}

pub(crate) fn write_beside_atomic(name: &str, text: &str) -> bool {
    let Some(path) = beside(name) else { return false };
    let tmp = path.with_file_name(format!("{name}.new"));
    std::fs::write(&tmp, text).is_ok() && std::fs::rename(&tmp, &path).is_ok()
}

pub(crate) fn append_beside(name: &str, lines: &[String]) {
    let Some(path) = beside(name) else { return };
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        for l in lines {
            let _ = writeln!(f, "{l}");
        }
        let _ = f.flush();
    }
}

pub(crate) fn log(line: &str) {
    tracing::info!(target: "villain_wear", "{line}");
    let Some(file) = beside("villain-wear.log") else { return };
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(file) {
        let _ = writeln!(f, "{}  {line}", local_timestamp());
    }
}

pub(crate) fn heights() -> cac_core::height::HeightBook {
    let Ok(mut g) = HEIGHTS.lock() else { return cac_core::height::HeightBook::new() };
    if g.is_none() {
        let b = read_data_or_builtin(cac_core::height::FILE, 4 * 1024 * 1024)
            .map(|t| cac_core::height::HeightBook::parse(&t))
            .unwrap_or_default();
        *g = Some(b);
    }
    g.clone().unwrap_or_default()
}

pub(crate) fn add_heights(measures: &[(u64, f32)]) -> usize {
    let _ = heights();
    let Ok(mut g) = HEIGHTS.lock() else { return 0 };
    let Some(b) = g.as_mut() else { return 0 };
    let n = measures.iter().filter(|(m, f)| b.set(*m, *f)).count();
    if n > 0 {
        if let Some(path) = beside(cac_core::height::FILE) {
            let tmp = path.with_extension("tsv.tmp");
            let _ = std::fs::write(&tmp, b.serialize()).and_then(|_| std::fs::rename(&tmp, &path));
        }
    }
    n
}

fn load_catalog() -> Catalog {
    let mut all = Catalog::new();
    // catalog-modmee-extra.tsv: Modmee 0.31.16 masks, face covers and head wraps no other catalog lists (12-13)
    for name in ["catalog-kerosene.tsv", "catalog-menyoo.tsv", "catalog-modmee-extra.tsv"] {
        if let Some(text) = read_data_or_builtin(name, MAX_CATALOG_BYTES) {
            if let Ok(c) = Catalog::from_tsv(&text) {
                log(&format!("{name}: {} items", c.len()));
                all.merge(c);
            }
        }
    }
    if let Some(text) = read_data_or_builtin(cac_core::people::PIECES_FILE, MAX_CATALOG_BYTES) {
        // "People's Pieces" go under the worn slot the game's sweep found (people_slots.rs); the rest stay out
        let slots = read_data_or_builtin(cac_core::people::SLOTS_FILE, MAX_CATALOG_BYTES)
            .map(|t| cac_core::people::parse_slots(&t))
            .unwrap_or_default();
        if let Ok(p) = cac_core::people::load_pieces_slotted(&text, &slots, &mut all) {
            log(&format!("{}: {} pieces, {} by worn slot ({} slot rows), {} unsorted", cac_core::people::PIECES_FILE, p.len(), p.slotted, slots.len(), p.unsorted.len()));
            let _ = PEOPLE_PIECES.set(p);
        }
    }
    if let Some(text) = read_data_or_builtin("catalog-basemesh.tsv", MAX_CATALOG_BYTES) {
        if let Ok(t) = BaseTable::from_tsv(&text) {
            all.set_bases(t);
        }
    }
    if let Some(text) = read_data_or_builtin(STYLES_FILE, MAX_CATALOG_BYTES) {
        if let Ok(t) = cac_core::StyleTable::from_tsv(&text) {
            all.set_styles(t);
        }
    }
    if let Some(text) = read_data_or_builtin("catalog-tattoo-zones.tsv", MAX_CATALOG_BYTES) {
        let _ = all.set_tattoo_zones(&text);
    }
    if let Some(text) = read_data_or_builtin("catalog-owner-names.tsv", MAX_CATALOG_BYTES) {
        let _ = all.set_owner_names(&text);
    }
    let fur = crate::characters::fur_list();
    let _ = all.set_unisex(&fur);
    let _ = crate::probe_logic::FUR_ITEMS.set(fur);
    if cac_core::addon::is_loaded() {
        cac_core::addon::add_to_catalog(&mut all);
        log(&format!(
            "addon: external extension tab '{}' loaded into catalog",
            cac_core::addon::tab_label().unwrap_or_default()
        ));
    }
    log(&format!("catalog: {} items in {} categories", all.len(), all.categories().len()));
    all
}

fn load_slots() -> SlotBook {
    let Some(path) = beside("cac-outfits.txt") else { return SlotBook::new() };
    read_small(&path, MAX_SLOTS_BYTES)
        .ok()
        .and_then(|text| SlotBook::parse(&text).ok())
        .unwrap_or_default()
}

/// Installs Villain Wear into the mapped title image at `game` before title threads run.
/// Hands Villain Wear the host's notice for CPU writes into the title's memory (PengVIn:
/// `stream_pager::vram::written`), so its writes into memory the card keeps a copy of reach the card.
/// The size the title draws its frame at (PengVIn's `resolution::output`): the window shows that frame fitted with
/// its own aspect, so the menu's pointer is mapped through the same fit (input/hooks.rs).
pub fn set_title_frame(f: fn() -> (u32, u32)) {
    let _ = input::hooks::TITLE_FRAME.set(f);
}

/// Registers a shared `script_interpret` tick dispatcher (e.g. PengVIn's `script_hook`) so
/// `vise_link` chains cleanly when another subsystem already hooked `+0x3de_2550`.
pub fn set_script_tick_registrar(registrar: fn(fn(usize) -> bool)) {
    vise_link::set_script_tick_registrar(registrar);
}

/// Registers PengVIn's built-in 1.0.2.1 native table so `vise_link` works with zero external files.
pub fn set_builtin_natives(table: &'static [(&'static str, u64, u32)]) {
    vise_link::set_builtin_natives(table);
}

/// True while the Wear studio owns input (the menu is open). Read-only hook for the title's residency.
pub fn studio_open() -> bool {
    input::hooks::studio_open()
}

pub fn set_title_wrote(f: fn(usize, usize) -> u64) {
    mem::set_title_wrote(f);
}

pub unsafe fn install(game: usize, data_dir: PathBuf) {
    let _ = DATA_DIR.set(data_dir.clone());
    log(AUTHOR_CREDIT);
    log(&format!("Villain Wear {VERSION} starting (data_dir={})", data_dir.display()));

    match guard::self_test() {
        Ok(line) => log(&format!("guard self-test: {line}")),
        Err(e) => {
            log(&format!("guard self-test FAILED: {e}; Villain Wear stays off"));
            return;
        }
    }

    GAME_BASE.store(game, std::sync::atomic::Ordering::Release);
    ensure_default_render_config(&data_dir);
    addon_host::init_registered_addons(&data_dir);
    let rt = runtime::start(load_catalog(), load_slots());
    let _ = CATALOG.set(rt.catalog.clone());
    dropped::load();
    overlay::start(rt.catalog.clone());

    let cfg = beside("villain-wear-render.txt")
        .and_then(|p| std::fs::read_to_string(p).ok())
        .unwrap_or_default();
    for (line, key) in config_audit_logic::unknown_keys(&cfg) {
        log(&format!("villain-wear-render.txt line {line}: unknown key `{key}` (typo or an older build's key); ignored"));
    }
    let frame_hook_on = wears_logic::parse_flag(&cfg, "frame_hook");
    let character_hooks_on = wears_logic::parse_flag(&cfg, "character_hooks");
    wears::set_hooks_enabled(character_hooks_on);

    if character_hooks_on {
        if let Some(line) = settings::reload() {
            log(&line);
        }
    }

    mask_texture::configure(&cfg);
    eye_colour::configure(&cfg);
    probe_live::configure(game, &cfg, frame_hook_on, character_hooks_on);
    card_capture::configure(&cfg);
    world_freeze::configure(&cfg);
    dnd::configure(&cfg);
    preview_copy::configure_keep(&cfg);
    parlor::configure(&cfg);
    photo_spot::configure(&cfg);
    furry_aggro::configure(&cfg);
    fur_hostility::configure(&cfg);
    menu_calm::configure(&cfg);
    let builtin_swap = parse_builtin_swap(&cfg, character_hooks_on);
    if builtin_swap {
        if let Some(dir) = DATA_DIR.get() {
            pswap::start(dir.clone(), game);
            log("look swap: Protagonist Swap 2.2 built in (protagonist-swap.ini, protagonist-swap.log)");
        }
    }
    appearance::configure(&cfg, character_hooks_on, builtin_swap, builtin_swap);
    PROTAG_SWAP_LOADED.store(builtin_swap, std::sync::atomic::Ordering::Relaxed);

    if let Some(Ok(text)) = read_beside(cac_core::story_cast::FILE, 1 << 20) {
        let (c, _) = cac_core::story_cast::StoryCast::parse(&text);
        let _ = STORY_CAST.set(c);
    }

    if wears_logic::parse_flag(&cfg, "probe") {
        probe::start(game);
    }
    if wears_logic::parse_flag(&cfg, "gate_feed") {
        gate_feed::start(game);
    }
    if wears_logic::parse_flag(&cfg, "studio_adapter") {
        gate_feed::start_adapter(game);
    }

    if frame_hook_on && frame::code_ready(game) {
        match frame::install(game) {
            Ok(chained) => {
                log(&format!("frame hook placed (chained={chained})"));
                probe_live::hook_result("placed", if chained { "chained" } else { "own" });
            }
            Err(e) => {
                log(&format!("frame hook NOT placed: {e}"));
                probe_live::hook_result("not_placed", &e);
            }
        }
    }

    // `script_host = off` keeps the script-thread features (and their `script_call` hook) out
    // entirely; on unless set.
    let script_host_off = cfg.lines().any(|line| {
        let line = line.split('#').next().unwrap_or("").trim();
        line.split_once('=').is_some_and(|(k, v)| {
            k.trim().eq_ignore_ascii_case("script_host") && v.trim().eq_ignore_ascii_case("off")
        })
    });
    if script_host_off {
        log("vise_link: script host off (script_host = off in villain-wear-render.txt)");
    } else {
        vise_link::configure_skip(&cfg);
        vise_link::install_native_host(game);
    }

    if character_hooks_on && wears::code_ready(game) {
        if let Err(e) = wears::install(game, wears::VICKI_KEY) {
            log(&format!("look hooks NOT placed: {e}"));
        }
    }
}

const DEFAULT_RENDER_CONFIG: &str = include_str!("../release-render.txt");

fn ensure_default_render_config(data_dir: &std::path::Path) {
    let path = data_dir.join("villain-wear-render.txt");
    if !path.exists() {
        match std::fs::write(&path, DEFAULT_RENDER_CONFIG) {
            Ok(()) => log("created default villain-wear-render.txt from release defaults"),
            Err(e) => log(&format!("could not create default villain-wear-render.txt: {e}")),
        }
    }
}

/// Whether the built-in Protagonist Swap (`pswap`) is enabled for this session.
/// Disabled when `character_hooks = on`, or when `look_swap` / `protag_swap` is set to `off|0|false|no`
/// (case-insensitive; last matching line wins).
pub(crate) fn parse_builtin_swap(cfg: &str, character_hooks_on: bool) -> bool {
    if character_hooks_on {
        return false;
    }
    let mut enabled = true;
    for raw in cfg.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        let Some((k, v)) = line.split_once('=') else { continue };
        let k = k.trim();
        if !k.eq_ignore_ascii_case("look_swap") && !k.eq_ignore_ascii_case("protag_swap") {
            continue;
        }
        let v = v.trim();
        if v.eq_ignore_ascii_case("off")
            || v == "0"
            || v.eq_ignore_ascii_case("false")
            || v.eq_ignore_ascii_case("no")
        {
            enabled = false;
        } else if v.eq_ignore_ascii_case("on")
            || v == "1"
            || v.eq_ignore_ascii_case("true")
            || v.eq_ignore_ascii_case("yes")
        {
            enabled = true;
        }
    }
    enabled
}

#[cfg(test)]
mod builtin_swap_tests {
    use super::parse_builtin_swap;

    #[test]
    fn protag_swap_and_look_swap_disable_case_insensitively() {
        assert!(parse_builtin_swap("", false));
        assert!(!parse_builtin_swap("", true));
        for line in [
            "protag_swap = off",
            "PROTAG_SWAP = OFF",
            "protag_swap=0",
            "protag_swap = false",
            "Protag_Swap = No # comment",
            "look_swap = off",
            "LOOK_SWAP = FALSE",
            "look_swap = 0",
            "look_swap = no",
        ] {
            assert!(!parse_builtin_swap(line, false), "expected off for {line:?}");
        }
        assert!(parse_builtin_swap("# protag_swap = off\n", false));
        assert!(parse_builtin_swap("protag_swap = off\nprotag_swap = on\n", false));
        assert!(!parse_builtin_swap("look_swap = on\nprotag_swap = off\n", false));
    }

    #[test]
    fn ensure_default_render_config_seeds_once_and_preserves_existing() {
        let dir = std::env::temp_dir().join(format!(
            "villain-wear-seed-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("villain-wear-render.txt");

        super::ensure_default_render_config(&dir);
        let seeded = std::fs::read_to_string(&file).unwrap();
        assert_eq!(seeded, super::DEFAULT_RENDER_CONFIG);
        assert_eq!(
            crate::wears_logic::parse_value(&seeded, "mode").as_deref(),
            Some("canvas")
        );

        std::fs::write(&file, "mode = off\n").unwrap();
        super::ensure_default_render_config(&dir);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "mode = off\n");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
