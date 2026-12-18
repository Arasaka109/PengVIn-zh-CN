//! Wear on the player (owner, 12-10 run 11: "After saving look and exiting, look reverts", "Is there an apply
//! button"). Everything else in the menu dresses the preview copy only; this is the one path that changes the PLAYER,
//! and only after an explicit Wear press confirmed in the menu ("Wear this look? Your character's outfit changes.").
//!
//! On the title's script thread (VISE tick), one job at a time:
//! 1. guards: the title's pause byte (2 = load / menu transition), loading screen, screen faded or fading, a character
//!    switch in progress, the player dead, a model change in flight. Any of them refuses (or stops a job midway);
//! 2. the base look: the takeover's base as published (`publish_base`), else the preview copy's worn list (the menu
//!    takes the preview off when the confirm opens, so the copy wears its base; UNVERIFIED that it has by then);
//! 3. (a) persistent: the played character's inventory wardrobe (Kerosene wardrobe.cpp `load`): unequip the catalog
//!    pieces the look does not have, equip the owned pieces it has, one per tick (Kerosene `applyList`, WAIT(0) between),
//!    with _INVENTORY_EQUIP_ITEM_WITH_GUID and reason 0 (Kerosene's default). The body item is never touched (Kerosene
//!    issue #13). Then the wardrobe is read again and every flag that did not change is logged;
//! 4. (b) the live look: the equip native only flips the worn flag (Kerosene `finishLook`), so the look is also put on
//!    the player ped now by one outfit collection (the preview copy's method, coll_dress.rs; Modmee). Pieces the
//!    inventory refused, or does not own, are worn only this way: logged as NOT persistent.
//!
//! Every step is one `player_wear_*` probe line. Nothing here runs without a request from the menu.
//!
//! Who is dressed follows the menu's target (owner 12-11, `target.rs`): the played lead as above; the OTHER lead
//! (Jason / Lucia edit swap: "It should apply instantly, so if they join you they are wearing their new outfit"):
//! the same steps on the other lead's own ped and inventory (findings/CQ D8: resolved with no fallback to the played
//! ped, its inventory id must be >= 0 and differ from the played character's; the live look is asked from their parked
//! ped, re-checked every tick, and a look that does not load is "saved, shown when they next appear", not a failure);
//! a person (Nearest / Create NPC): the look is on them already (dressed directly); nothing more is written.
//!
//! THIRD-PARTY: Kerosene (MIT, Copyright 2026 ACDevkit and the Kerosene contributors): inventory natives, tree walk,
//! body rule. Modmee (KLVS and Z-ROX, GPL-3.0-or-later): outfit collection apply, routine addresses. VISE (MIT): native
//! hashes. See NOTICE.md.
//!
//! UNVERIFIED in the title (none of this has run): every native's argument shape through VISE (pointer cells as Kerosene's
//! vh::invoke passes them); that the equip reason 0 makes the change stick across a save; that the collection apply
//! on the player keeps the pieces the collection does not list (head, skin) or replaces them; that no cutscene check
//! is needed beyond the fade / loading / cutscene checks (ANIMSCENE::_IS_CUTSCENE_PLAYING 0x5729033625EDA6F2, as
//! mask_vignette.rs and Modmee 0.31.4 dressgate.inc use it; its meaning for this build is INFERRED, findings/DM).

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Mutex, OnceLock};

use crate::player_wear_logic::{self as wl, Owned, Plan, Rec, Wardrobe};
use crate::preview_copy::{base, player, rd, site_ok, Site, H};
use crate::probe_logic as pl;
use crate::vise_link::invoke;

mod nat {
    // Kerosene wardrobe.cpp
    pub const GET_INVENTORY_ID: u64 = 0x5C09_919C_EC2D_CB5D; // (Ped) -> int
    pub const GUID_FROM_ITEM: u64 = 0xE7A3_7576_7792_02C1; // (inv, parent*, item, slot, out*) -> BOOL
    pub const GET_ITEM: u64 = 0x3B54_6F76_68FF_1710; // (inv, guid*, out*, BOOL) -> BOOL
    pub const GET_CHILD: u64 = 0xD4C7_C4BB_3265_B7A0; // (inv, guid*, index, out*) -> BOOL
    pub const EQUIP: u64 = 0x7AD8_9F2F_8CBC_EE1D; // (inv, guid*, BOOL on, Hash reason) -> int
    pub const GET_PERSCHAR_INDEX_FROM_PED_INDEX: u64 = 0xC2AF_EF69_CD5E_1C47; // (Ped) -> PersChar
    pub const PERSCHAR_CHARACTER_HASH: u64 = 0xE14D_40F7_F7B2_B95D; // (PersChar) -> Hash
    pub const GET_STORY_OUTFIT: u64 = 0x8213_FCAC_2369_AA2B; // (Hash character) -> Hash (read only)
    // guards (Kerosene sdk natives.h; the first three as body_shape.rs uses them)
    pub const GET_IS_LOADING_SCREEN_ACTIVE: u64 = 0x6F9A_64F3_8E2B_40A7;
    pub const IS_SCREEN_FADED_OUT: u64 = 0x20D0_07B8_0AB8_D37F;
    pub const IS_SCREEN_FADING_OUT: u64 = 0x1847_72FF_FD0C_6410;
    pub const IS_PLAYER_SWITCH_IN_PROGRESS: u64 = 0xAD68_86E2_12DF_34E0;
    pub const IS_CUTSCENE_PLAYING: u64 = 0x5729_0336_25ED_A6F2; // () -> bool (ANIMSCENE, as mask_vignette.rs)
    pub const IS_SAVE_IN_PROGRESS: u64 = 0xF5B0_5E48_C919_637E; // () -> bool
    pub const IS_AUTOSAVE_QUEUED: u64 = 0x0F62_045B_14D3_B3B1; // () -> bool
    pub const IS_ENTITY_DEAD: u64 = 0x18AF_B445_82A4_E077;
    // outfit collections (as coll_dress.rs; VISE)
    pub const REQUEST_OUTFIT_COLLECTION: u64 = 0xF3C8_7E2F_9F2F_F6B1;
    pub const INSERT_OUTFIT_COLLECTION_ITEM: u64 = 0x7022_29C7_0178_11F7;
    pub const RELEASE_OUTFIT_COLLECTION: u64 = 0x8D7F_C247_5110_7432;
    pub const COPY_PED_OUTFIT_TO_COLLECTION: u64 = 0xB50C_7619_AE6B_8700;
    pub const GET_APPEARANCE_OF_OUTFIT_COLLECTION: u64 = 0xAFA0_9F8B_EEEE_7FB7;
    pub const HAS_OUTFIT_REQUEST_LOADED: u64 = 0xFCB8_DFE9_6657_55DB;
    pub const APPLY_INVENTORY_ITEM_TO_PED: u64 = 0x33E8_0177_B03D_A5B6;
    pub const FORCE_APPLY_OUTFIT_FROM_COLL: u64 = 0x445E_49C5_5E96_BD9E;
    pub const FORCE_APPLY_OUTFIT_AND_OV_FROM_COLL: u64 = 0xE8D8_0305_04D1_80D3;
}

/// Game routines and data as coll_dress.rs / body_shape.rs use them (game_scarlett_master.exe 1.0.2.1; Modmee).
const S_OUTFIT_REQUEST: Site = Site { rva: 0x0279_93D0, bytes: [0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x81, 0xec, 0x98, 0x00, 0x00, 0x00, 0x89, 0xce, 0x48, 0x8d] };
const S_OUTFIT_LOOKUP: Site = Site { rva: 0x0277_2490, bytes: [0x0f, 0xb7, 0xc1, 0x3b, 0x05, 0x3b, 0x10, 0x13, 0x05, 0x73, 0x21, 0xc1, 0xe0, 0x07, 0x48, 0x8d] };
const S_LOCK_ENTER: Site = Site { rva: 0x0000_4B40, bytes: [0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x28, 0x8b, 0x69, 0x1c, 0x48] };
const S_LOCK_LEAVE: Site = Site { rva: 0x04D9_DAB0, bytes: [0x48, 0x8b, 0x01, 0xff, 0x49, 0x10, 0x75, 0x2a, 0x49, 0xb8, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff] };
const RVA_OUTFIT_LOCK: usize = 0x0789_5AB8;
const RVA_PAUSE_BYTE: usize = 0x0744_6278;
const OUTFIT_ITEM_COUNT: usize = 76;
const OUTFIT_ITEMS: usize = 80;
const OWNER_SCRIPT: i32 = 6;
/// The live look that does not load in this long is given up (as coll_dress).
const LIVE_LOAD_MS: u64 = 15_000;
/// Equip calls per script tick (Kerosene waits a frame after each).
const EQUIP_PER_TICK: usize = 1;
/// Kerosene's bounds on the inventory walk.
const MAX_UP: usize = 8;
const MAX_ROOT_KIDS: u32 = 64;
const MAX_CHAR_KIDS: u32 = 256;
const MAX_WARDROBE_KIDS: u32 = 8192;
/// _INVENTORY_EQUIP_ITEM_WITH_GUID reason (Kerosene's default argument). UNVERIFIED which reason the title's own wardrobe uses.
const EQUIP_REASON: u64 = 0;

/// The menu's confirmed Wear (UI thread sets, script thread takes).
static REQUEST: AtomicBool = AtomicBool::new(false);
/// The takeover's base look, when it publishes it (frame thread).
static BASE: Mutex<Option<Vec<u32>>> = Mutex::new(None);
/// The variants a kept outfit (Outfits category) gives the base's pieces (frame thread): they win over the player's.
static BASE_VARS: Mutex<Vec<(u32, u32)>> = Mutex::new(Vec::new());
/// The player's outfit when the menu opened (the first base published this session): Reset after a Wear puts it back
/// (owner 12-10 run 12: "reset should also reset my look back to what it was before opening Villain Wear"). One per
/// edited character (the look book key, `set_look_key`): Jason's and Lucia's starts are kept apart.
static START: Mutex<Vec<(u64, Vec<u32>)>> = Mutex::new(Vec::new());
/// The takeover's look book key for the base being published (frame thread).
static KEY: AtomicU64 = AtomicU64::new(0);
/// The stand-in (CPed*) the published base belongs to (0: not said).
static BASE_FOR: AtomicUsize = AtomicUsize::new(0);
static RESTORE: AtomicBool = AtomicBool::new(false);
/// The model the menu-less eye dress was last started for (0: none since the last load); see `live_eye_tick`.
static LIVE_EYE_DONE: AtomicU64 = AtomicU64::new(0);
/// The job being started is the menu-less eye dress: the live player's own worn list is its base look.
static LIVE_EYE_START: AtomicBool = AtomicBool::new(false);
/// The Villain Wear catalog (the adult wardrobe), sorted: only these pieces are ever equipped or taken off.
static CATALOG: OnceLock<Vec<u32>> = OnceLock::new();
/// Results for the menu's status line: (text, good).
static NOTES: Mutex<Vec<(String, bool)>> = Mutex::new(Vec::new());
static JOB: Mutex<Option<Job>> = Mutex::new(None);
/// Until this time (ms) the next live build is all or nothing: a saved outfit put on the player (startup outfit, Put on
/// now) that the title refuses any piece of is not worn at all (owner 12-17: 13 refused pieces left Lucia in underwear).
static STRICT_UNTIL: AtomicU64 = AtomicU64::new(0);

/// `request()` for a whole saved outfit: none of it is worn when the title refuses a piece.
pub fn request_whole() {
    STRICT_UNTIL.store(crate::preview_copy::now_ms() + 15_000, Relaxed);
    request();
}

fn emit(ev: &str, kv: &[(&str, String)]) {
    crate::probe_live::emit_ext(ev, kv);
}

fn tell(s: &str, good: bool) {
    if let Ok(mut n) = NOTES.lock() {
        if n.len() < 8 {
            n.push((s.to_string(), good));
        }
    }
}

/// UI thread: the confirmed Wear press. A second press while a job runs is dropped (logged by the job).
/// UI thread: Reset after a Wear this session: the player goes back to the outfit they had when the menu opened.
pub fn request_restore() {
    RESTORE.store(true, Release);
    REQUEST.store(true, Release);
    emit("player_wear_restore_requested", &[]);
}

/// UI thread: a confirmed Wear with no outfit change (eyes, face, body or bounce only): those are saved and the player
/// is not dressed again — except under `Lead` eye scope when an eye colour changed or `EYE_ON` is active while the
/// player is not yet wearing an eye child (`0xfffb00c0+`), which swaps the private eye child onto the player via a dress.
pub fn request_saves_only() {
    crate::body_shape::wear_save();
    crate::face_sculpt::wear_save();
    crate::fitness::wear_save();
    let eye_changed = crate::eye_colour::wear_save();
    crate::addon_host::panels_wear_save();
    let global = crate::eye_colour::is_global_scope();
    let eye_on = crate::add_items::EYE_ON.load(Relaxed);
    let has_child = if !global && !eye_changed && eye_on { player_wears_eye_child() } else { false };
    // a player with no eye item at all (a save dropped the runtime-only eye child): dressed again, so the lead's own
    // eye goes on with the look (coll_dress::covered; owner 12-17: default eyes + Wear left empty sockets)
    let no_eye = player_has_no_eye();
    if no_eye || saves_only_needs_eye_wear(eye_changed, global, eye_on, has_child) {
        RESTORE.store(false, Release);
        REQUEST.store(true, Release);
        emit("player_wear_requested", &[("why", "eye_colour".into())]);
    } else {
        emit("player_wear_saves_only", &[]);
    }
}

fn saves_only_needs_eye_wear(eye_changed: bool, global_scope: bool, eye_on: bool, player_has_eye_child: bool) -> bool {
    !global_scope && (eye_changed || (eye_on && !player_has_eye_child))
}

/// Whether the player's worn look holds no eye item (unreadable: false, nothing is done).
fn player_has_no_eye() -> bool {
    let b = base();
    if b == 0 {
        return false;
    }
    let pr = pl::read_player(&crate::live::ProcMem, b);
    let Some(meta) = pr.meta else {
        return false;
    };
    pl::read_worn(&crate::live::ProcMem, meta).ok().is_some_and(|(w, _)| w.len() >= 15 && !w.iter().any(|p| crate::pswap::wears::item_is_eye(b, p.item)))
}

fn player_wears_eye_child() -> bool {
    let b = base();
    if b == 0 {
        return false;
    }
    let pr = pl::read_player(&crate::live::ProcMem, b);
    let Some(meta) = pr.meta else {
        return false;
    };
    pl::read_worn(&crate::live::ProcMem, meta)
        .ok()
        .is_some_and(|(w, _)| w.iter().any(|p| crate::add_items_logic::is_eye_child(p.item)))
}

pub fn request() {
    RESTORE.store(false, Release);
    crate::body_shape::wear_save();
    crate::face_sculpt::wear_save();
    crate::fitness::wear_save();
    crate::eye_colour::wear_save();
    crate::addon_host::panels_wear_save();
    REQUEST.store(true, Release);
    emit("player_wear_requested", &[]);
}

/// UI thread: what to show in the status line since the last call.
/// A Wear is asked for or in flight (the appearance watcher leaves the player alone meanwhile).
pub(crate) fn busy() -> bool {
    REQUEST.load(Relaxed) || JOB.try_lock().map_or(true, |j| j.is_some())
}

pub fn take_notes() -> Vec<(String, bool)> {
    NOTES.lock().map(|mut n| std::mem::take(&mut *n)).unwrap_or_default()
}

/// UI thread, once: the catalog ids (adult wardrobe).
pub fn set_catalog(ids: impl Iterator<Item = u32>) {
    let mut v: Vec<u32> = ids.collect();
    v.sort_unstable();
    v.dedup();
    let _ = CATALOG.set(v);
}

/// Frame thread: the takeover's base look (what Undo / Redo / Reset / Keep leave the copy in). Optional: without it
/// the copy's worn list is used. UNWIRED: needs one call in probe_live's takeover (see findings/CM-wear-on-player.md).
#[allow(dead_code)]
/// The base look last published (the menu marks those cards as worn); `None` before the first.
pub fn published_base() -> Option<Vec<u32>> {
    BASE.try_lock().ok().and_then(|b| b.clone())
}

/// The base outfit variants last published (`BASE_VARS`).
pub fn published_vars() -> Vec<(u32, u32)> {
    BASE_VARS.try_lock().ok().map(|v| v.clone()).unwrap_or_default()
}

/// The base look last published combined with its variants (`DEFAULT_PACK` when no variant is set).
pub fn published_pairs() -> Option<Vec<cac_core::Piece>> {
    let base = BASE.try_lock().ok()?.clone()?;
    let vars = BASE_VARS.try_lock().ok().map(|v| v.clone()).unwrap_or_default();
    Some(
        base.into_iter()
            .map(|item| {
                let pack = vars
                    .iter()
                    .find(|(i, _)| *i == item)
                    .map(|(_, v)| *v)
                    .filter(|v| *v != 0)
                    .unwrap_or(cac_core::DEFAULT_PACK);
                cac_core::Piece { item, pack }
            })
            .collect(),
    )
}

/// UI thread: atomically publishes both base items and variants before `request()` (race-free quick-outfit apply).
pub fn publish_base_and_vars(items: &[u32], vars: &[(u32, u32)]) {
    let mut b = BASE.lock().unwrap_or_else(|e| e.into_inner());
    let mut v = BASE_VARS.lock().unwrap_or_else(|e| e.into_inner());
    *b = Some(items.to_vec());
    *v = vars.to_vec();
    BASE_FOR.store(crate::preview_copy::COPY_PED.load(Acquire), Release);
}

/// Frame thread: the edited character's look book key and stand-in, before `publish_base`.
pub fn set_look_key(key: u64, stand_in: usize) {
    KEY.store(key, Relaxed);
    BASE_FOR.store(stand_in, Relaxed);
}

/// The base last published for this stand-in, with its variants (a person's kept look, preview_copy).
pub fn published_base_for(stand_in: usize) -> Option<(Vec<u32>, Vec<(u32, u32)>)> {
    if stand_in == 0 || BASE_FOR.load(Relaxed) != stand_in {
        return None;
    }
    let b = published_base()?;
    let v = BASE_VARS.try_lock().ok().map(|v| v.clone()).unwrap_or_default();
    (BASE_FOR.load(Relaxed) == stand_in).then_some((b, v))
}

pub fn publish_base(look: &[u32]) {
    let key = KEY.load(Relaxed);
    if let Ok(mut s) = START.try_lock() {
        if look.len() >= 4 && !s.iter().any(|(k, _)| *k == key) && s.len() < 8 {
            let slots = crate::probe_logic::COPY_SLOTS.try_lock().map(|g| g.clone()).unwrap_or_default();
            if slots.is_empty() || crate::fitness::has_valid_anatomy(&slots) {
                s.push((key, look.to_vec()));
            }
        }
    }
    if let Ok(mut b) = BASE.try_lock() {
        if b.as_deref() != Some(look) {
            *b = Some(look.to_vec());
        }
    }
}

/// Frame thread: the base's outfit variants (`Takeover::base_vars`).
pub fn publish_vars(vars: &[(u32, u32)]) {
    if let Ok(mut b) = BASE_VARS.try_lock() {
        if b.as_slice() != vars {
            *b = vars.to_vec();
        }
    }
}

/// The menu closed: a published base belongs to that session only.
pub fn forget_base() {
    if let Ok(mut b) = BASE.lock() {
        *b = None;
    }
    if let Ok(mut v) = BASE_VARS.lock() {
        v.clear();
    }
    if let Ok(mut s) = START.lock() {
        s.clear();
    }
    BASE_FOR.store(0, Relaxed);
    KEY.store(0, Relaxed);
    LIVE_EYE_DONE.store(0, Relaxed);
}

/// The live player's worn items (sorted), read without the menu.
fn live_worn_items() -> Option<Vec<u32>> {
    let b = base();
    if b == 0 {
        return None;
    }
    let pr = pl::read_player(&crate::live::ProcMem, b);
    let w = pl::read_worn(&crate::live::ProcMem, pr.meta?).ok()?.0;
    let items = pl::items_of(&w);
    (!items.is_empty()).then_some(items)
}

/// Script thread, every tick (owner 12-17: the title loaded Lucia with stock brown eyes until the menu opened). Under
/// Lead eye scope the colour shows only on a ped wearing the private eye child, which only a dress puts on. Once the
/// live player is ready, dress them in what they wear now plus the eye child, once per load or model change; nothing
/// when the book has no colour for the model (`EYE_ON` off) or the child is already worn.
fn live_eye_tick() {
    let model = crate::coll_dress::PLAYER_MODEL.load(Relaxed);
    let eye_on = crate::add_items::EYE_ON.load(Relaxed);
    if model == 0 || !eye_on || LIVE_EYE_DONE.load(Relaxed) == model || REQUEST.load(Relaxed) {
        return;
    }
    let Some(me) = player() else { return };
    let mut s = wl::LiveEye {
        global_scope: crate::eye_colour::is_global_scope(),
        tex_enabled: true,
        eye_on,
        menu_open: crate::preview_copy::WANT.load(Relaxed),
        job_busy: busy(),
        model,
        done_for: LIVE_EYE_DONE.load(Relaxed),
        wants_pending: crate::add_items::eye_wants_pending(),
        blocked: false,
        wears_child: false,
    };
    // cheap checks first: the guards and the worn read only run when the rest says it is due
    if !wl::live_eye_dress_due(&wl::LiveEye { blocked: false, wears_child: false, ..s }) {
        return;
    }
    s.blocked = blocked(me).is_some();
    if s.blocked {
        return;
    }
    s.wears_child = player_wears_eye_child();
    if s.wears_child {
        LIVE_EYE_DONE.store(model, Relaxed);
        return;
    }
    if !wl::live_eye_dress_due(&s) {
        return;
    }
    LIVE_EYE_DONE.store(model, Relaxed);
    LIVE_EYE_START.store(true, Release);
    RESTORE.store(false, Release);
    REQUEST.store(true, Release);
    emit("player_wear_requested", &[("why", "eye_colour_at_load".into()), ("model", pl::hex64(model))]);
}

pub(crate) fn in_catalog(id: u32) -> bool {
    CATALOG.get().is_some_and(|c| c.binary_search(&id).is_ok())
}

// ------------------------------------------------------------------------------------------ job

/// Who a job dresses.
#[derive(Clone, Copy, PartialEq)]
enum Who {
    Player,
    /// The other lead (its own ped and inventory).
    Partner,
}

enum Step {
    Equip { next: usize },
    Live,
    LiveWait { coll: u32, key: (u64, u64), since: u64 },
}

struct Job {
    /// The player (the guards); `who` is the ped dressed (the player, or the other lead's ped).
    me: H,
    who: H,
    whom: Who,
    /// "Jason" / "Lucia" for the other lead's lines, "" for the player.
    name: &'static str,
    look: Vec<u32>,
    inv: i32,
    male: bool,
    before: Vec<Owned>,
    plan: Option<Plan>,
    /// (index into `before`, on): unequips first, then equips.
    calls: Vec<(usize, bool)>,
    /// Pieces whose equip call returned 0 or was refused by VISE.
    call_failed: Vec<u32>,
    /// Look pieces that are NOT persistent (not owned, refused, or no wardrobe): live look only.
    live_only: Vec<u32>,
    /// The start outfit goes back (Reset after a Wear): no kept outfit's variants apply.
    restore: bool,
    /// Snapshot of `BASE_VARS` taken at `start()` so closing the menu mid-job cannot wipe kept-outfit variants.
    base_vars: Vec<(u32, u32)>,
    /// Earliest timestamp when `live_begin` started waiting for `add_items::eye_wants_pending()` (bounded 2 s).
    eye_wait_since: Option<u64>,
    step: Step,
    /// The live look's (item, variant) pairs as inserted (the appearance swap keeps what was worn over its look).
    pairs: Vec<(u32, u32)>,
}

/// Why Wear cannot act now (None: it may). Same checks as body_shape.rs `blocked`, plus a character switch, a dead
/// player and a model change in flight.
pub(crate) fn blocked(me: H) -> Option<&'static str> {
    let b = base();
    if b == 0 {
        return Some("game_not_found");
    }
    match crate::mem::u8(b + RVA_PAUSE_BYTE) {
        Some(0) | Some(1) => {}
        Some(_) => return Some("loading_or_transition"),
        None => return Some("pause_unreadable"),
    }
    for (h, why) in [(nat::GET_IS_LOADING_SCREEN_ACTIVE, "loading_screen"), (nat::IS_SCREEN_FADED_OUT, "screen_faded"), (nat::IS_SCREEN_FADING_OUT, "screen_fading"), (nat::IS_PLAYER_SWITCH_IN_PROGRESS, "character_switch"), (nat::IS_CUTSCENE_PLAYING, "cutscene")] {
        match invoke(h, &[]) {
            Some(r) if r[0] & 1 == 0 => {}
            Some(_) => return Some(why),
            None => return Some("guard_native_refused"),
        }
    }
    match invoke(nat::IS_ENTITY_DEAD, &[me.0, me.1]) {
        Some(r) if r[0] & 1 == 0 => {}
        _ => return Some("player_dead_or_unknown"),
    }
    if save_signals_busy(
        crate::mem::u32(b + pl::SIG_SAVE_STATE),
        crate::mem::u32(b + pl::SIG_BUSY2),
        crate::mem::u8(b + pl::SIG_LOAD),
    ) {
        return Some("save_in_progress");
    }
    for (h, why) in [(nat::IS_SAVE_IN_PROGRESS, "save_in_progress"), (nat::IS_AUTOSAVE_QUEUED, "autosave_queued")] {
        if invoke(h, &[]).is_some_and(|r| r[0] & 1 != 0) {
            return Some(why);
        }
    }
    if crate::model_swap::BUSY.load(Relaxed) {
        return Some("model_change");
    }
    None
}

fn guid_buf(g: [u64; 2]) -> G {
    G([g[0], g[1], 0, 0])
}

#[repr(C, align(16))]
struct G([u64; 4]);

#[repr(C, align(16))]
struct RecBuf([u8; wl::REC_SIZE]);

fn get(inv: i32, g: [u64; 2]) -> Option<Rec> {
    let gb = guid_buf(g);
    let mut r = RecBuf([0; wl::REC_SIZE]);
    let ok = invoke(nat::GET_ITEM, &[inv as u32 as u64, gb.0.as_ptr() as u64, r.0.as_mut_ptr() as u64, 0])?;
    (ok[0] as u32 != 0).then(|| Rec::parse(&r.0))
}

fn child(inv: i32, g: [u64; 2], i: u32) -> Option<Rec> {
    let gb = guid_buf(g);
    let mut r = RecBuf([0; wl::REC_SIZE]);
    let ok = invoke(nat::GET_CHILD, &[inv as u32 as u64, gb.0.as_ptr() as u64, u64::from(i), r.0.as_mut_ptr() as u64])?;
    (ok[0] as u32 != 0).then(|| Rec::parse(&r.0))
}

/// The played character's wardrobe (Kerosene `load`): any wardrobe, up to the root, every character under it, the one
/// whose body item matches. Err: why there is none.
fn load_wardrobe(inv: i32, male: bool) -> Result<Vec<Owned>, &'static str> {
    let zero = G([0; 4]);
    let mut g = G([0; 4]);
    let ok = invoke(nat::GUID_FROM_ITEM, &[inv as u32 as u64, zero.0.as_ptr() as u64, u64::from(wl::WARDROBE_ITEM), u64::from(wl::WARDROBE_SLOT), g.0.as_mut_ptr() as u64]).ok_or("GUID_FROM_ITEM refused by VISE")?;
    if ok[0] as u32 == 0 {
        return Err("no wardrobe in this character's inventory");
    }
    let mut at = [g.0[0], g.0[1]];
    for _ in 0..MAX_UP {
        match get(inv, at) {
            Some(r) if r.has_parent() => at = r.parent,
            _ => break,
        }
    }
    let root = get(inv, at).ok_or("inventory root unreadable")?;
    let mut found = Vec::new();
    for i in 0..root.kids.min(MAX_ROOT_KIDS) {
        let Some(c) = child(inv, at, i).filter(|c| c.item == wl::CHARACTER_ITEM) else { continue };
        for j in 0..c.kids.min(MAX_CHAR_KIDS) {
            let Some(w) = child(inv, c.guid, j).filter(|w| w.item == wl::WARDROBE_ITEM) else { continue };
            let mut items = Vec::new();
            for n in 0..w.kids.min(MAX_WARDROBE_KIDS) {
                if let Some(e) = child(inv, w.guid, n) {
                    items.push(Owned { item: e.item, worn: e.worn, guid: e.guid });
                }
            }
            found.push(Wardrobe::from_items(items));
        }
    }
    let i = wl::pick_wardrobe(&found, male).ok_or("no character wardrobe found")?;
    if found[i].male != Some(male) {
        emit("player_wear_wardrobe_guess", &[("wardrobes", found.len().to_string()), ("male", male.to_string())]);
    }
    Ok(std::mem::take(&mut found[i].items))
}

/// The base look and where it came from.
fn base_look(restore: bool) -> Option<(Vec<u32>, &'static str)> {
    if LIVE_EYE_START.load(Acquire) {
        return live_worn_items().map(|w| (w, "live_worn"));
    }
    if restore {
        let key = KEY.load(Relaxed);
        if let Some(s) = START.lock().ok().and_then(|s| s.iter().find(|(k, _)| *k == key).map(|(_, v)| v.clone())).filter(|s| !s.is_empty()) {
            return Some((s, "start_outfit"));
        }
    }
    if let Some(b) = BASE.lock().ok().and_then(|b| b.clone()).filter(|b| !b.is_empty()) {
        // the base must be the edited character's: accept either the lead copy or the Mandy parlor copy
        let bf = BASE_FOR.load(Relaxed);
        if bf != 0 && bf != crate::preview_copy::COPY_PED.load(Acquire) && bf != crate::preview_copy::PARLOR_PED.load(Acquire) {
            return None;
        }
        return Some((b, "takeover_base"));
    }
    let copy = crate::preview_copy::COPY_PED.load(Acquire);
    if copy == 0 {
        return None;
    }
    let r = pl::read_ped(&crate::live::ProcMem, base(), copy);
    let worn = r.meta.and_then(|m| pl::read_worn(&crate::live::ProcMem, m).ok()).map(|(w, _)| pl::items_of(&w))?;
    (!worn.is_empty()).then_some((worn, "copy_worn"))
}

/// The preview copy's worn list with each piece's slot (item, slot), for naming uncatalogued pieces; empty without a copy.
pub fn copy_worn_slots() -> Vec<(u32, u32)> {
    let copy = crate::preview_copy::COPY_PED.load(Acquire);
    if copy == 0 {
        return Vec::new();
    }
    let r = pl::read_ped(&crate::live::ProcMem, base(), copy);
    r.meta.and_then(|m| pl::read_worn(&crate::live::ProcMem, m).ok()).map(|(w, _)| w.iter().map(|w| (w.item, w.cat)).collect()).unwrap_or_default()
}

fn start(now: u64, restore: bool) -> Option<Job> {
    let Some(me) = player() else {
        emit("player_wear_refused", &[("why", "no_player".into())]);
        tell("Wear: no player character right now. Nothing changed.", false);
        return None;
    };
    if let Some(why) = blocked(me) {
        emit("player_wear_blocked", &[("why", why.into()), ("at", "start".into())]);
        tell(&format!("Wear: not now ({}). Nothing changed.", why.replace('_', " ")), false);
        return None;
    }
    // the menu's target (target.rs): a person is dressed directly already; the other lead is dressed here
    let target = crate::target::status().kind;
    if target.is_some_and(|k| k.is_npc()) {
        RESTORE.store(false, Relaxed);
        emit("target_wear_npc", &[("pieces", BASE.lock().ok().and_then(|b| b.as_ref().map(|b| b.len())).unwrap_or(0).to_string())]);
        tell("This person wears the look now and keeps it when the menu closes (people have no wardrobe to save it in).", true);
        return None;
    }
    let mut partner_lead = None;
    let (who, whom, name) = if target == Some(crate::target::Kind::Partner) {
        match crate::target::resolve_partner(me) {
            Ok(p) => {
                partner_lead = Some(usize::from(p.male));
                (p.ped, Who::Partner, crate::target_logic::lead_name(p.male))
            }
            Err(why) => {
                emit("player_wear_refused", &[("why", "partner".into()), ("detail", pl::clean(why))]);
                tell(&format!("Wear: the other lead cannot be dressed now ({why}). Nothing changed."), false);
                return None;
            }
        }
    } else {
        (me, Who::Player, "")
    };
    let Some((mut look, source)) = base_look(restore) else {
        emit("player_wear_refused", &[("why", "no_base_look".into())]);
        tell("Wear: the look is not ready yet. Nothing changed.", false);
        return None;
    };
    // owner 12-13: the previous character's own pieces (stock tattoos, skin) do not carry over to the new character
    if whom == Who::Player && source != "start_outfit" && source != "live_worn" {
        let copy_slots = copy_worn_slots();
        let off = crate::appearance::shed_now(&copy_slots);
        if !off.is_empty() {
            look.retain(|i| !off.contains(i));
            emit("player_wear_shed", &[("items", pl::item_list(&off[..off.len().min(16)])), ("n", off.len().to_string())]);
        }
        // Modmee 0.31.20 story_body.inc: preserve live fitness-slot piece (0x1e047664) across outfit rebuilds
        if let Some(shape) = crate::fitness::preserve_fitness_slot(&copy_slots, &mut look) {
            emit("player_wear_fitness_kept", &[("item", format!("{shape:08x}"))]);
        }
    }
    // owner 12-13: a lead in a Protagonist Swap character's look, and the look worn is exactly one of that character's
    // own outfits: Protagonist Swap puts it on whole (its Outfit row; the title's wardrobe goes off, as there)
    // (only the lead whose character the Outfits table holds: never the other lead's Protagonist Swap settings)
    // (the menu-less eye dress puts back what is worn: no pick, no Protagonist Swap change)
    let swap = crate::outfits_logic::swap().filter(|s| source != "live_worn" && partner_lead.is_none_or(|l| l == s.lead));
    let picked = pl::unpack_pick(pl::TAKEOVER_PICK.load(Relaxed)).map(|(_, i)| i);
    if let Some((s, index)) = crate::outfits_logic::swap_pick(&crate::outfits_logic::snapshot().1, swap, &look, picked) {
        RESTORE.store(false, Relaxed);
        let same = crate::pswap::settings::look(s.lead) == usize::from(index);
        crate::pswap::settings::set_look(s.lead, usize::from(index));
        if same {
            crate::pswap::wears::redress(s.lead); // its number unchanged: Protagonist Swap would not dress it again
        }
        emit("player_wear_swap_look", &[("lead", s.lead.to_string()), ("character", s.name.into()), ("look", index.to_string()), ("source", source.into())]);
        tell(&format!("{} outfit {index} is on (Protagonist Swap). The title's wardrobe is off for this character until you turn it on again.", s.name), true);
        return None;
    }
    // any other look over a Protagonist Swap character is a custom combination: with the title's wardrobe off,
    // Protagonist Swap would put the character's outfit back over it at the next dressing, so the wardrobe goes on
    // (Lucia: AUTO, her own body stays out; Jason: ON; the menu's ON in Protagonist Swap)
    // (a Restore puts back how the session started: it changes no Protagonist Swap setting)
    if let Some(s) = swap.filter(|_| source != "start_outfit") {
        use crate::pswap::settings::{self as ps, Wardrobe as W};
        if ps::wardrobe(s.lead) == W::Off {
            ps::set_wardrobe(s.lead, if s.lead == 0 { W::Auto } else { W::On });
            emit("player_wear_swap_custom", &[("lead", s.lead.to_string()), ("character", s.name.into())]);
            tell(&format!("Now a custom outfit over {}: the title's wardrobe is on again, so it stays on.", s.name), true);
        }
    }
    let pick = pl::unpack_pick(pl::TAKEOVER_PICK.load(Relaxed));
    emit(
        "player_wear_base",
        &[("source", source.into()), ("pieces", look.len().to_string()), ("pick_in_look", pick.is_some_and(|(_, i)| look.contains(&i)).to_string()), ("catalog", CATALOG.get().map_or(0, |c| c.len()).to_string())],
    );
    if CATALOG.get().is_none_or(|c| c.is_empty()) {
        emit("player_wear_refused", &[("why", "no_catalog".into())]);
        tell("Wear: the catalog is not loaded. Nothing changed.", false);
        return None;
    }
    let ch = invoke(nat::GET_PERSCHAR_INDEX_FROM_PED_INDEX, &[who.0, who.1])
        .filter(|r| (r[0] | r[1]) != 0)
        .and_then(|pc| invoke(nat::PERSCHAR_CHARACTER_HASH, &[pc[0], pc[1]]))
        .map_or(0, |r| r[0] as u32);
    // the other lead: by its model (checked in resolve_partner), never the played character's hash
    // owner 12-13: with Lucia playing Mandy (Protagonist Swap) the title answers hash 0; that read as male, Jason's
    // wardrobe was used and a hairstyle went on live only (dropped at the next dress): unknown hash = the edited body
    let male = if whom == Who::Partner {
        name == "Jason"
    } else if ch == 0 {
        pl::edited_body() == Some(cac_core::Gender::Male)
    } else {
        wl::male_of_character(ch)
    };
    if let Some(o) = invoke(nat::GET_STORY_OUTFIT, &[u64::from(if male { wl::CHAR_JASON } else { wl::CHAR_LUCIA })]).map(|r| r[0] as u32).filter(|o| *o != 0) {
        // read only: a mission outfit may win over the wardrobe the next time the title dresses the character (Kerosene)
        emit("player_wear_story_outfit", &[("outfit", pl::hex32(o))]);
    }
    let inv = crate::target::call(nat::GET_INVENTORY_ID, &[who.0, who.1]).map_or(-1, |r| r[0] as u32 as i32);
    if whom == Who::Partner {
        // CQ D7: stop if the other lead's inventory is the played character's (a fallback hit) or missing
        let mine = crate::target::call(nat::GET_INVENTORY_ID, &[me.0, me.1]).map_or(-1, |r| r[0] as u32 as i32);
        emit("player_wear_partner_inventory", &[("inv", inv.to_string()), ("player_inv", mine.to_string()), ("lead", name.into())]);
        if inv >= 0 && crate::target_logic::partner_inventory_ok(inv, mine).is_err() {
            emit("player_wear_refused", &[("why", "partner_inventory_is_players".into())]);
            tell(&format!("Wear: {name}'s wardrobe could not be told apart from yours. Nothing changed."), false);
            return None;
        }
    }
    let wardrobe = if inv == -1 { Err("this ped has no inventory (model change?)") } else { load_wardrobe(inv, male) };
    let base_vars = if source == "start_outfit" { Vec::new() } else { BASE_VARS.lock().map(|v| v.clone()).unwrap_or_default() };
    // never worn nude (owner 12-16): underwear for an uncovered chest or hips, as on the preview copy. Only on the live
    // look: the wardrobe plan and the worn base keep the look as chosen.
    let shown = crate::coll_dress::covered(&look);
    let mut job = Job { me, who, whom, name, look: shown, inv, male, before: Vec::new(), plan: None, calls: Vec::new(), call_failed: Vec::new(), live_only: Vec::new(), restore: source == "start_outfit", base_vars, eye_wait_since: None, step: Step::Live, pairs: Vec::new() };
    match wardrobe {
        Ok(items) => match wl::plan(&items, &look, &in_catalog) {
            Ok(p) => {
                emit(
                    "player_wear_plan",
                    &[("inv", inv.to_string()), ("char", pl::hex32(ch)), ("owned", items.len().to_string()), ("off", p.off.len().to_string()), ("on", p.on.len().to_string()), ("already", p.already.len().to_string()), ("not_owned", p.not_owned.len().to_string()), ("not_catalog", p.not_catalog.len().to_string()), ("kept_on", p.kept_on.len().to_string())],
                );
                job.calls = p.off.iter().map(|&i| (i, false)).chain(p.on.iter().map(|&i| (i, true))).collect();
                job.live_only = p.not_owned.clone();
                if whom == Who::Player {
                    pl::note_dressed(&look, &p.off.iter().map(|&i| items[i].item).collect::<Vec<_>>());
                }
                job.before = items;
                job.plan = Some(p);
                job.step = Step::Equip { next: 0 };
            }
            Err(wl::Refuse::EmptyLook) => {
                emit("player_wear_refused", &[("why", "empty_look".into())]);
                tell("Wear: this look has no wardrobe pieces. Nothing changed.", false);
                return None;
            }
        },
        Err(why) => {
            // (b) only: the whole look goes on the live ped, not persistent
            emit("player_wear_inventory_unavailable", &[("inv", inv.to_string()), ("why", pl::clean(why)), ("char", pl::hex32(ch))]);
            if look.iter().all(|i| wl::is_body(*i) || !in_catalog(*i)) {
                emit("player_wear_refused", &[("why", "empty_look".into())]);
                tell("Wear: this look has no wardrobe pieces. Nothing changed.", false);
                return None;
            }
            job.live_only = look.iter().copied().filter(|i| in_catalog(*i) && !wl::is_body(*i)).collect();
        }
    }
    emit("player_wear_started", &[("at_ms", now.to_string()), ("calls", job.calls.len().to_string()), ("male", job.male.to_string()), ("who", if whom == Who::Partner { name.to_string() } else { "player".into() })]);
    Some(job)
}

/// Script thread (VISE tick), every tick.
pub fn tick() {
    live_eye_tick();
    let now = crate::preview_copy::now_ms();
    let Ok(mut slot) = JOB.try_lock() else { return };
    if REQUEST.swap(false, AcqRel) {
        let restore = RESTORE.swap(false, AcqRel);
        if slot.is_some() {
            emit("player_wear_busy", &[]);
            LIVE_EYE_START.store(false, Release);
            tell("Wear: still wearing the last look.", false);
        } else {
            *slot = start(now, restore);
            LIVE_EYE_START.store(false, Release);
        }
    }
    let Some(job) = slot.as_mut() else { return };
    // the other lead's ped is asked again every tick (Kerosene metaped.cpp: a ped streamed out under a pending request
    // crashed the title): gone or another ped now, the job stops; what the wardrobe took is kept by the title
    let partner_gone = job.whom == Who::Partner && (!crate::preview_copy::exists(job.who) || crate::target::call(crate::target::nat::GET_PARTNER_PED, &[]).map(|r| (r[0], r[1])) != Some(job.who));
    if partner_gone {
        if let Some(c) = live_coll(job) {
            release(c);
        }
        emit("player_wear_aborted", &[("why", "partner_gone".into()), ("calls_done", calls_done(job).to_string())]);
        tell(&format!("Wear stopped: {} left the world. Their wardrobe keeps what was saved so far.", job.name), false);
        *slot = None;
        return;
    }
    if let Some(why) = blocked(job.me) {
        // a guard came up midway: stop, say what is done (the equips so far are kept by the title)
        if let Some(c) = live_coll(job) {
            release(c);
        }
        emit("player_wear_aborted", &[("why", why.into()), ("calls_done", calls_done(job).to_string())]);
        tell("Wear stopped: the title is busy (loading or a cutscene). Try again.", false);
        *slot = None;
        return;
    }
    if let Some(done) = step(job, now) {
        if !done {
            emit("player_wear_failed", &[]);
        }
        *slot = None;
    }
}

fn calls_done(j: &Job) -> usize {
    match j.step {
        Step::Equip { next } => next,
        _ => j.calls.len(),
    }
}

fn live_coll(j: &Job) -> Option<u32> {
    match j.step {
        Step::LiveWait { coll, .. } => Some(coll),
        _ => None,
    }
}

/// One step; Some(ok) when the job is over.
fn step(j: &mut Job, now: u64) -> Option<bool> {
    match j.step {
        Step::Equip { next } => {
            let end = (next + EQUIP_PER_TICK).min(j.calls.len());
            for &(i, on) in &j.calls[next..end] {
                let o = j.before[i];
                let g = guid_buf(o.guid);
                let r = invoke(nat::EQUIP, &[j.inv as u32 as u64, g.0.as_ptr() as u64, on as u64, EQUIP_REASON]);
                let ret = r.map(|r| r[0] as u32 as i32);
                emit("player_wear_equip", &[("item", pl::hex32(o.item)), ("on", on.to_string()), ("ret", ret.map_or("vise_refused".into(), |v| v.to_string()))]);
                if ret.is_none_or(|v| v == 0) {
                    j.call_failed.push(o.item);
                }
            }
            if end < j.calls.len() {
                j.step = Step::Equip { next: end };
                return None;
            }
            // read the wardrobe again: what did the title keep
            match (load_wardrobe(j.inv, j.male), j.plan.as_ref()) {
                (Ok(after), Some(p)) => {
                    let (stayed, not_on) = wl::refused(&j.before, p, &after);
                    emit(
                        "player_wear_verify",
                        &[("stayed_on", stayed.len().to_string()), ("not_on", not_on.len().to_string()), ("stayed_items", list(&stayed)), ("not_on_items", list(&not_on)), ("call_failed", j.call_failed.len().to_string())],
                    );
                    j.live_only.extend(not_on);
                }
                (Err(why), _) => {
                    emit("player_wear_verify", &[("unreadable", pl::clean(why))]);
                    let on: Vec<u32> = j.plan.as_ref().map(|p| p.on.iter().map(|&i| j.before[i].item).collect()).unwrap_or_default();
                    j.live_only.extend(on);
                }
                _ => {}
            }
            j.step = Step::Live;
            None
        }
        Step::Live => live_begin(j, now),
        Step::LiveWait { coll, key, since } => match invoke(nat::HAS_OUTFIT_REQUEST_LOADED, &[key.0, key.1]) {
            None => {
                release(coll);
                emit("player_wear_live_failed", &[("why", "HAS_OUTFIT_REQUEST_LOADED refused by VISE".into())]);
                Some(finish(j, false))
            }
            Some(r) if r[0] as u32 != 0 => {
                let applied = invoke(nat::APPLY_INVENTORY_ITEM_TO_PED, &[j.who.0, j.who.1, key.0, key.1, 0]);
                release(coll);
                let ok = applied.is_some_and(|r| r[0] as u32 != 0);
                emit(if ok { "player_wear_live_applied" } else { "player_wear_live_failed" }, &[("how", "request".into()), ("load_ms", now.saturating_sub(since).to_string()), ("ret", applied.map_or("vise_refused".into(), |r| (r[0] as u32).to_string()))]);
                Some(finish(j, ok))
            }
            Some(_) if now.saturating_sub(since) > LIVE_LOAD_MS => {
                release(coll);
                emit("player_wear_live_failed", &[("why", "the look did not load in 15 s".into())]);
                Some(finish(j, false))
            }
            Some(_) => None,
        },
    }
}

fn list(v: &[u32]) -> String {
    if v.is_empty() { "-".into() } else { pl::item_list(&v[..v.len().min(12)]) }
}

/// The live look on the player: one collection with the look (the player's own variants), requested and applied as
/// coll_dress does for the copy; without the request routine the force apply (Modmee apply_mode 0).
fn live_begin(j: &mut Job, now: u64) -> Option<bool> {
    let look = wl::live_look(&j.look);
    let player_pairs = match capture(j.who) {
        Ok(p) => p,
        Err(e) => {
            emit("player_wear_live_failed", &[("why", pl::clean(&e))]);
            return Some(finish(j, false));
        }
    };
    if player_pairs.is_empty() {
        // without the player's variants every piece would take its default colour: the live look is skipped
        emit("player_wear_live_skipped", &[("why", "player variants unreadable".into())]);
        return Some(finish(j, false));
    }
    // a kept outfit's own variants first (snapshotted at `start()`; none when the restore puts the start outfit back)
    let (mut pairs, known) = pl::with_vars_over(&look[..look.len().min(pl::COLL_MAX_ITEMS)], &j.base_vars, &player_pairs);
    pl::fix_fur_default_vars(&mut pairs, &crate::no_default_var);
    let body = Some(if j.male { cac_core::Gender::Male } else { cac_core::Gender::Female });
    crate::add_items::twin_pairs(&mut pairs, body, "wear");
    dedup_pairs(&mut pairs);
    // If an eye colour is active and `twin_pairs` just queued its eye child in `EYE_WANTS`, wait up to 2 s for
    // `add_items::tick()` (500 ms cadence) to create the child before building the live outfit collection.
    if crate::add_items::eye_wants_pending() {
        let since = *j.eye_wait_since.get_or_insert(now);
        if now.saturating_sub(since) < 2_000 {
            return None;
        }
    }
    let c = match coll_new() {
        Err(e) => {
            emit("player_wear_live_failed", &[("why", pl::clean(&e))]);
            return Some(finish(j, false));
        }
        Ok(None) => {
            emit("player_wear_live_failed", &[("why", "no free outfit collection".into())]);
            return Some(finish(j, false));
        }
        Ok(Some(c)) => c,
    };
    let mut refused = Vec::new();
    for (item, var) in &mut pairs {
        match invoke(nat::INSERT_OUTFIT_COLLECTION_ITEM, &[u64::from(c), pl::coll_pair(*item, *var)]) {
            None => {
                release(c);
                emit("player_wear_live_failed", &[("why", "INSERT_OUTFIT_COLLECTION_ITEM refused by VISE".into())]);
                return Some(finish(j, false));
            }
            Some(r) if r[0] as u32 != 0 => {}
            Some(_) => {
                // Mirror coll_dress.rs: retry stale/foreign variant with DEFAULT_PACK once before refusing.
                if *var != pl::DEFAULT_PACK
                    && invoke(nat::INSERT_OUTFIT_COLLECTION_ITEM, &[u64::from(c), pl::coll_pair(*item, pl::DEFAULT_PACK)])
                        .is_some_and(|r| r[0] as u32 != 0)
                {
                    *var = pl::DEFAULT_PACK;
                    continue;
                }
                if let Some(parent) = crate::add_items_logic::parent_of_added_child(*item) {
                    if invoke(nat::INSERT_OUTFIT_COLLECTION_ITEM, &[u64::from(c), pl::coll_pair(parent, pl::DEFAULT_PACK)])
                        .is_some_and(|r| r[0] as u32 != 0)
                    {
                        *item = parent;
                        *var = pl::DEFAULT_PACK;
                        continue;
                    }
                }
                refused.push(*item);
            }
        }
    }
    let whole = STRICT_UNTIL.swap(0, Relaxed) > crate::preview_copy::now_ms();
    j.pairs = pairs.iter().copied().filter(|(i, _)| !refused.contains(i)).collect();
    emit("player_wear_live_built", &[("pieces", pairs.len().to_string()), ("player_vars", known.to_string()), ("refused", refused.len().to_string()), ("refused_items", list(&refused))]);
    if whole && !refused.is_empty() {
        release(c);
        emit("player_wear_live_failed", &[("why", "a saved outfit with refused pieces: what is worn stays".into())]);
        crate::log(&format!("saved_looks: not worn, the title refused {} of its {} pieces; what is worn stays", refused.len(), pairs.len()));
        return Some(finish(j, false));
    }
    if refused.len() >= pairs.len() {
        release(c);
        emit("player_wear_live_failed", &[("why", "every piece refused".into())]);
        return Some(finish(j, false));
    }
    if pl::own_pieces_lost(pl::OWN_MODEL_LOOKS.load(Relaxed), pairs.len() as u32, refused.len() as u32) {
        release(c);
        emit("player_wear_live_failed", &[("why", "model own pieces refused".into())]);
        return Some(finish(j, false));
    }
    if j.whom == Who::Player {
        // Publish OWNERS_OUTFIT before OUTFIT_REQUEST so pswap's outfit_entered hook lets our Wear look pass through.
        crate::appearance::note_worn(&j.pairs);
    }
    let b = base();
    if b != 0 && site_ok(b, &S_OUTFIT_REQUEST) {
        let (done, failed) = ([0u64; 4], [0u64; 4]);
        // SAFETY: the title's outfit request (bytes checked), a live collection id, two zeroed delegate blocks (Modmee
        // internal_request, as coll_dress); guarded.
        let f: extern "win64" fn(u32, i32, *const u64, *const u64) -> u8 = unsafe { std::mem::transmute(b + S_OUTFIT_REQUEST.rva) };
        let Ok(rq) = crate::guard::guarded(|| f(c, OWNER_SCRIPT, done.as_ptr(), failed.as_ptr())) else {
            release(c);
            emit("player_wear_live_failed", &[("why", "OUTFIT_REQUEST faulted".into())]);
            return Some(finish(j, false));
        };
        let key = invoke(nat::GET_APPEARANCE_OF_OUTFIT_COLLECTION, &[u64::from(c)]).and_then(|r| pl::coll_key(r[0], r[1]));
        if let Some(key) = key {
            emit("player_wear_live_requested", &[("request", rq.to_string())]);
            j.step = Step::LiveWait { coll: c, key, since: now };
            return None;
        }
        emit("player_wear_live_no_key", &[("request", rq.to_string())]);
    }
    let ov = invoke(nat::FORCE_APPLY_OUTFIT_AND_OV_FROM_COLL, &[u64::from(c), 0, j.who.0, j.who.1, 0, 0, 0]);
    let ok = match ov {
        Some(r) if r[0] as u32 != 0 => true,
        _ => invoke(nat::FORCE_APPLY_OUTFIT_FROM_COLL, &[u64::from(c), 0, j.who.0, j.who.1, 0]).is_some_and(|r| r[0] as u32 != 0),
    };
    release(c);
    emit(if ok { "player_wear_live_applied" } else { "player_wear_live_failed" }, &[("how", "force".into())]);
    Some(finish(j, ok))
}

/// The end of a job: one summary line and one status line for the menu. `live` = the live look went on.
fn finish(j: &mut Job, live: bool) -> bool {
    if live && j.whom == Who::Player {
        // worn over an appearance (Lucia as Vicki): kept, so the look comes back with these clothes (appearance.rs)
        crate::appearance::note_worn(&j.pairs);
    }
    j.live_only.sort_unstable();
    j.live_only.dedup();
    let persistent = j.plan.is_some();
    let n_live = j.live_only.len();
    emit(
        "player_wear_done",
        &[("inventory", persistent.to_string()), ("calls", j.calls.len().to_string()), ("call_failed", j.call_failed.len().to_string()), ("not_persistent", n_live.to_string()), ("not_persistent_items", list(&j.live_only)), ("live", live.to_string())],
    );
    if j.whom == Who::Partner {
        // the other lead (parked by the story system): the wardrobe is what the title dresses them from when they appear
        let n = j.name;
        match (persistent, live) {
            (true, true) => tell(&format!("{n} wears this look now; {n}'s wardrobe keeps it."), true),
            (true, false) => tell(&format!("Saved in {n}'s wardrobe; shown when {n} next appears."), true),
            (false, true) => tell(&format!("{n} wears this look for now only: the wardrobe could not keep it."), false),
            (false, false) => tell(&format!("Wear on {n} failed: nothing could go on. See the log."), false),
        }
        return persistent || live;
    }
    match (persistent, n_live, live) {
        (true, 0, _) => tell("Wearing this look. Your wardrobe keeps it.", true),
        (true, n, true) => tell(&format!("Wearing this look. {n} piece{} for now only (not in your wardrobe).", if n == 1 { "" } else { "s" }), true),
        (true, n, false) => tell(&format!("Your wardrobe keeps this look; {n} piece{} could not go on.", if n == 1 { "" } else { "s" }), false),
        (false, _, true) => tell("Wearing this look for now only: your wardrobe could not keep it.", false),
        (false, _, false) => tell("Wear failed: nothing could go on. See the log.", false),
    }
    persistent || live
}

// ------------------------------------------------------------------------------------------ collections (coll_dress)

fn coll_new() -> Result<Option<u32>, String> {
    let r = invoke(nat::REQUEST_OUTFIT_COLLECTION, &[]).ok_or("REQUEST_OUTFIT_COLLECTION refused by VISE")?;
    let c = r[0] as u32;
    Ok(pl::coll_valid(c).then_some(c))
}

fn release(c: u32) {
    if pl::coll_valid(c) {
        let _ = invoke(nat::RELEASE_OUTFIT_COLLECTION, &[u64::from(c)]);
    }
}

/// The collection's (item, variant) pairs under the title's outfit lock (as coll_dress `coll_items`; Modmee).
fn coll_items(c: u32) -> Option<Vec<(u32, u32)>> {
    let b = base();
    if b == 0 || !site_ok(b, &S_OUTFIT_LOOKUP) || !site_ok(b, &S_LOCK_ENTER) || !site_ok(b, &S_LOCK_LEAVE) {
        return None;
    }
    // SAFETY: the title's routines, first bytes checked above; every call guarded.
    let enter: extern "win64" fn(usize) = unsafe { std::mem::transmute(b + S_LOCK_ENTER.rva) };
    let leave: extern "win64" fn(usize) = unsafe { std::mem::transmute(b + S_LOCK_LEAVE.rva) };
    let lookup: extern "win64" fn(u32) -> usize = unsafe { std::mem::transmute(b + S_OUTFIT_LOOKUP.rva) };
    let lock = b + RVA_OUTFIT_LOCK;
    crate::guard::guarded(|| enter(lock)).ok()?;
    let e = crate::guard::guarded(|| lookup(c)).unwrap_or(0);
    let mut out = None;
    if e >= 0x10000 {
        if let (Some(n), Some(p)) = (crate::mem::u32(e + OUTFIT_ITEM_COUNT), rd(e + OUTFIT_ITEMS)) {
            let n = (n as usize).min(pl::COLL_MAX_ITEMS);
            let mut raw = vec![0u8; n * 8];
            if n == 0 || crate::mem::bytes(p, &mut raw) {
                out = Some(raw.chunks_exact(8).map(|k| (u32::from_le_bytes([k[0], k[1], k[2], k[3]]), u32::from_le_bytes([k[4], k[5], k[6], k[7]]))).collect());
            }
        }
    }
    let _ = crate::guard::guarded(|| leave(lock));
    out
}

/// The player's own pairs (its variants). Err: a native refused.
fn capture(me: H) -> Result<Vec<(u32, u32)>, String> {
    let Some(c) = coll_new()? else { return Ok(Vec::new()) };
    let ok = invoke(nat::COPY_PED_OUTFIT_TO_COLLECTION, &[me.0, me.1, u64::from(c)]);
    let items = match ok {
        None => {
            release(c);
            return Err("COPY_PED_OUTFIT_TO_COLLECTION refused by VISE".into());
        }
        Some(r) if r[0] as u32 != 0 => coll_items(c).unwrap_or_default(),
        Some(_) => Vec::new(),
    };
    release(c);
    Ok(items)
}

/// True when any active save/load memory signal is non-zero (`SIG_AUTOSAVE` is sticky after the first autosave and is
/// intentionally not checked; `SIG_BUSY2` tracks active save busy state alongside `SIG_SAVE_STATE` and `SIG_LOAD`).
fn save_signals_busy(save_state: Option<u32>, busy2: Option<u32>, load: Option<u8>) -> bool {
    save_state.is_some_and(|v| v != 0) || busy2.is_some_and(|v| v != 0) || load.is_some_and(|v| v != 0)
}

/// Deduplicates `(item, variant)` pairs by item id, keeping the first occurrence (prevents twin/eye-child rewrites
/// such as `0x9342c964 -> 0xfffb00c0` from creating a duplicate refused item in the outfit collection).
fn dedup_pairs(pairs: &mut Vec<(u32, u32)>) {
    let mut seen = Vec::with_capacity(pairs.len());
    pairs.retain(|(item, _)| {
        if seen.contains(item) {
            false
        } else {
            seen.push(*item);
            true
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_signals_busy_checks_state_busy2_and_load() {
        assert!(!save_signals_busy(Some(0), Some(0), Some(0)));
        assert!(!save_signals_busy(None, None, None));
        assert!(save_signals_busy(Some(1), Some(0), Some(0)));
        assert!(save_signals_busy(Some(0), Some(1), Some(0)));
        assert!(save_signals_busy(Some(0), Some(0), Some(1)));
    }

    #[test]
    fn dedup_pairs_keeps_first_occurrence_by_item_id() {
        let mut pairs = vec![
            (0x1111_1111, 1),
            (0xfffb_00c0, 0x44e2_1c90),
            (0x2222_2222, 2),
            (0xfffb_00c0, 0x9999_9999),
            (0x1111_1111, 3),
        ];
        dedup_pairs(&mut pairs);
        assert_eq!(pairs, vec![(0x1111_1111, 1), (0xfffb_00c0, 0x44e2_1c90), (0x2222_2222, 2)]);
    }

    #[test]
    fn saves_only_triggers_eye_wear_for_presaved_eye_without_child() {
        assert!(!saves_only_needs_eye_wear(true, true, true, false), "global scope never needs dress");
        assert!(saves_only_needs_eye_wear(true, false, true, true), "eye changed triggers dress");
        assert!(saves_only_needs_eye_wear(true, false, false, true), "clearing eye colour triggers dress");
        assert!(saves_only_needs_eye_wear(false, false, true, false), "pre-saved eye without child triggers dress");
        assert!(!saves_only_needs_eye_wear(false, false, true, true), "already wearing eye child skips dress");
        assert!(!saves_only_needs_eye_wear(false, false, false, false), "no eye colour skips dress");
    }
}
