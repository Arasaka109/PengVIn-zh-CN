//! Ported from the Vicky mod's `wears.rs` (Villain Wear replaces that mod; the logic is the same, the hook
//! module is Villain Wear's fail-closed fork, and the every-frame work runs from Villain Wear's own frame hook
//! instead of a second one on the game's ped-removal call).
//!
//! "Lucia wears": Lucia stays Lucia (her model, animations, phone, story state) and is dressed in
//! another model's look. Ported from the Vicky mod's `playermodel.rs` (alpha 3.2), the part the
//! released mod uses; the old model swap is left out. Game build 1.0.2.1; addresses are offsets
//! from the image's base (RVAs from the preferred base 0x140000000).
//!
//! Wherever a ped of Lucia's model is dressed (`+0x2778520` dresses one that exists,
//! `+0xdc3fb0` builds one dressed), the appearance handed over is replaced by the other model's
//! look. The look's files are asked for with `+0x5bafa20`, again in every session. A change of
//! the look, or of the mod on/off, asks the game to dress the player at once through
//! `+0x19e4e60`; that happens on the game's own thread, in the every-frame hook.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};

use crate::hook::{self, Patch, Regs};
use crate::ident::{APPLY_OUTFIT, APPLY_OUTFIT_PROLOGUE, BUILD_PED, BUILD_PED_PROLOGUE, COMMIT, COMMIT_PROLOGUE, CREATE_PLAYER, CREATE_PLAYER_PROLOGUE, WRAPPER_DRESS_SITE};
use crate::install_state::{InstallState, Installer, Outcome};
use crate::mem;
use crate::settings::{self, Wardrobe};
use crate::wears_logic::{self, commit_gate, commit_handle, plan_add_missing, tick_actions, CommitTally, Gate, Op, RepeatFilter, LUCIA_BODY, OTHER_BODY, PLAYER_COMPOSED, ENTRY_SIZE};

fn say(text: std::fmt::Arguments) {
    crate::log(&text.to_string());
}

/// Where the game keeps its models: a key-to-number map and the models' records.
const MAP_COUNT: usize = 0x076d_5cd4;
const MAP_BUCKETS: usize = 0x076d_5cd8;
const IN_USE: usize = 0x076d_5cc0;
const RECORDS: usize = 0x076d_5c98;
const STRIDE: usize = 0x076d_5ca0;
const BUCKET: usize = 0x58;
const NO_MODEL: u32 = 0x3f_ffff;

const LOCAL_PLAYER: usize = 0x0ab5_6e38;
const DEFAULT_LOOK: usize = 0x05b5_6080;
const REQUEST_METAPED_ASSET: usize = 0x007a_0e80;
const OUTFIT_RECORD_OF: usize = 0x0277_8940;
const DRESS: usize = 0x019e_4e60;
/// Where a model record keeps the hash its outfits are filed under.
const RECORD_WARDROBE: usize = 0x21c;

pub const VICKI_KEY: u64 = 0x6307_3d1e_e4a0_783a;
const LUCIA_KEY: u64 = 0x6b13_b6b4_3f95_9856;


static BASE: AtomicUsize = AtomicUsize::new(0);
static WEARS_KEY: AtomicU64 = AtomicU64::new(0);
static WEARS_LOOK: AtomicUsize = AtomicUsize::new(0);
static WEARS_FILED: AtomicUsize = AtomicUsize::new(0);
static WEARS_LUCIA_RECORD: AtomicUsize = AtomicUsize::new(0);
static WEARS_LUCIA_NUMBER: AtomicUsize = AtomicUsize::new(NO_MODEL as usize);
static WEARS_OWN_LOOK: AtomicUsize = AtomicUsize::new(0);
static WEARS_READY: AtomicBool = AtomicBool::new(false);
static WEARS_BUSY: AtomicBool = AtomicBool::new(false);
static WEARS_SAID: AtomicU64 = AtomicU64::new(0);
/// Cleared when a session starts: the look's files are then asked for again.
static WEARS_LOADED: AtomicBool = AtomicBool::new(true);
type Asked = (u64, [u8; 12], u8, u32);
static WEARS_LAST: std::sync::Mutex<RepeatFilter<Asked>> = std::sync::Mutex::new(RepeatFilter::new());
static T0: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
static WEARS_SKIPPED: AtomicU64 = AtomicU64::new(0);
static AUTO_SEEN: std::sync::Mutex<Vec<(u32, u32, Option<bool>)>> = std::sync::Mutex::new(Vec::new());
/// Set while our own code runs on the game's thread in the every-frame hook.
static IN_TICK: AtomicBool = AtomicBool::new(false);
static TICKS: AtomicU64 = AtomicU64::new(0);
static LOOK_SEEN: AtomicUsize = AtomicUsize::new(usize::MAX);
static RESTORE_SEEN: AtomicUsize = AtomicUsize::new(2);
/// The look number whose 16 bytes `WEARS_LOOK` holds (usize::MAX: none yet).
static LOOK_TAKEN: AtomicUsize = AtomicUsize::new(usize::MAX);
/// Whether the work that calls into the game from the frame hook runs (config `frame_work = on`, default off).
static FRAME_WORK_ON: AtomicBool = AtomicBool::new(false);
/// What the commit hook has done, for the studio.
static COMMIT_TALLY: std::sync::Mutex<CommitTally> = std::sync::Mutex::new(CommitTally::new());
/// How the look hooks stand, for the studio.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HookStatus {
    /// Switched off by the config (`character_hooks = off`, the default): none of the five is installed.
    Disabled,
    NotPlaced,
    Placed,
    /// Placed and working, but a thread would not resume after the write (retried until it does).
    Degraded { stuck: usize },
    /// Nothing was changed. `other_tool`: the repeat filter's call site is not the game's own call any more
    /// (another tool's appearance swap is armed there).
    Refused { reason: String, other_tool: bool },
    /// The game's code may be partly patched; restart the game.
    Unsafe { reason: String },
}
/// The look hooks' installation state (see `install_state`).
pub static INSTALL: Installer = Installer::new();
/// Set by the worker when the config switches the character hooks on; off means `install` is never called.
static HOOKS_ENABLED: AtomicBool = AtomicBool::new(false);

/// Whether `character_hooks = on` is in the config (the studio's look controls write files only then).
pub fn hooks_enabled() -> bool {
    HOOKS_ENABLED.load(Relaxed)
}

pub fn set_hooks_enabled(on: bool) {
    HOOKS_ENABLED.store(on, Relaxed);
}

pub fn hook_status() -> HookStatus {
    if !HOOKS_ENABLED.load(Relaxed) {
        return HookStatus::Disabled;
    }
    match INSTALL.state() {
        InstallState::NotInstalled | InstallState::Installing => HookStatus::NotPlaced,
        InstallState::Installed => HookStatus::Placed,
        InstallState::Degraded => HookStatus::Degraded { stuck: crate::hook::stuck_count() },
        InstallState::FailedBeforeModification => {
            let reason = INSTALL.detail();
            HookStatus::Refused { other_tool: wears_logic::is_other_tool_refusal(&reason), reason }
        }
        InstallState::FailedModified => HookStatus::Unsafe { reason: INSTALL.detail() },
    }
}

/// The commit hook's tally; None until it has seen a commit.
pub fn last_commit() -> Option<CommitTally> {
    COMMIT_TALLY.lock().ok().and_then(|t| t.seen())
}

/// Turns the frame work (look changes, mod on/off, "put on now" from the frame hook) on or off.
pub fn set_frame_work(on: bool) {
    FRAME_WORK_ON.store(on, Relaxed);
}

pub fn frame_work() -> cac_ui::backend::FrameWork {
    use cac_ui::backend::FrameWork;
    if TICK_DEAD.load(Relaxed) {
        FrameWork::Faulted
    } else if FRAME_WORK_ON.load(Relaxed) {
        FrameWork::On
    } else {
        FrameWork::Off
    }
}

/// The composer's only writer of a state's piece list: (pair, state, u8, u8) -> u8.
const ADD_PIECE: usize = 0x01d8_e120;
/// The composer's routine that takes a component out of a state's list: (component, state) -> u8.
const REMOVE_PIECE: usize = 0x0277_7040;
// The game's own "set a piece on a ped" sequence (alloc, begin, capture, remove/add, submit), see notes/re-live-apply.md.
const STATE_ALLOC: usize = 0x01ad_8d40;
const STATE_BEGIN: usize = 0x01aa_b2b0;
const STATE_CAPTURE: usize = 0x01ad_8e10;
const STATE_SUBMIT: usize = 0x0279_93d0;
const STATE_RELEASE: usize = 0x01ad_8a70;
const DONE_CALLBACK: usize = 0x0279_9230;
const FAIL_CALLBACK: usize = 0x0279_9220;
const CLONE_8: usize = 0x0236_c450;
const CLONE_4: usize = 0x013b_41f0;
const NO_DESTROY: usize = 0x0000_4380;
const ECS_COMP_12: usize = 0x04e5_9150;
const ECS_COMP_40: usize = 0x04ef_6280;
const ECS_COMP_7: usize = 0x00fe_83b0;
const IS_COMPOSED: usize = 0x00ab_f950;
const BODY_CATEGORY: usize = 0x011d_6060;
const PED_POOL: usize = 0x0abb_6918;
/// Code of the routines above that is checked before the live dress is used.
const LIVE_CHECKS: [(usize, &[u8]); 6] = [
    (STATE_ALLOC, &[0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x20, 0x48, 0x89, 0xce]),
    (STATE_BEGIN, &[0x56, 0x48, 0x83, 0xec, 0x30, 0x89, 0xce]),
    (STATE_CAPTURE, &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53]),
    (STATE_SUBMIT, &[0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x81, 0xec, 0x98]),
    (DONE_CALLBACK, &[0x56, 0x48, 0x83, 0xec, 0x60, 0x8b, 0x01]),
    (FAIL_CALLBACK, &[0x8b, 0x09, 0xe9]),
];
const GET_ENTRY: usize = 0x0277_2490;
/// The game's item database lookup: (database 0, component) -> item, whose category hash is at +0x18.
const ITEM_OF: usize = 0x0006_5fb0;
/// The composer's states: entries of 0x80 bytes, a state being (generation << 16) | index.
const ENTRY_POOL: usize = 0x078a_34d8;

static BODY_ADDED: AtomicU64 = AtomicU64::new(0);
static COMMIT_LEFT: AtomicU64 = AtomicU64::new(0);
static OUTFIT_LOGGED: AtomicU64 = AtomicU64::new(0);
/// Set by the menu or a key: the next frame puts the saved outfit on the player.
static LIVE_REQUEST: AtomicBool = AtomicBool::new(false);
/// Set while the live dress runs, so that the commit hook leaves the saved outfit to it.
static LIVE_APPLY: AtomicBool = AtomicBool::new(false);
/// The player's wardrobe look as the game last committed it, and the outfit saved from it.
static LAST_LOOK: std::sync::Mutex<Vec<(u32, u32)>> = std::sync::Mutex::new(Vec::new());
static SAVED_OUTFIT: std::sync::Mutex<Vec<(u32, u32)>> = std::sync::Mutex::new(Vec::new());
/// When the session started (the make-the-player routine ran).
static OUTFIT_SINCE: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);

fn at(rva: usize) -> usize {
    BASE.load(Relaxed) + rva
}

#[derive(Clone, Copy)]
struct Model {
    number: u32,
    record: usize,
}

fn record_of(number: u32) -> Option<usize> {
    if number == NO_MODEL {
        return None;
    }
    let in_use = mem::u64(at(IN_USE))? as usize;
    if mem::u8(in_use + (number >> 3) as usize)? >> (number & 7) & 1 == 0 {
        return None;
    }
    let records = mem::u64(at(RECORDS))? as usize;
    let stride = mem::u32(at(STRIDE))? as usize;
    if records == 0 {
        return None;
    }
    let record = mem::u64(records + number as usize * stride)? as usize;
    (record != 0).then_some(record)
}

/// The model of `key`, the way the game's own lookup goes through its map.
fn lookup(key: u64) -> Option<Model> {
    let buckets = u64::from(mem::u32(at(MAP_COUNT))?);
    if key == 0 || buckets == 0 {
        return None;
    }
    let bucket = at(MAP_BUCKETS) + (key % buckets) as usize * BUCKET;
    let entries = (mem::u32(bucket + 4)? as usize).min(1 << 20);
    let (keys, numbers) = (mem::u64(bucket + 8)? as usize, mem::u64(bucket + 0x18)? as usize);
    let i = (0..entries).find(|&i| mem::u64(keys + i * 8) == Some(key))?;
    let number = mem::u32(numbers + i * 4)? & NO_MODEL;
    Some(Model { number, record: record_of(number)? })
}

fn local_player() -> u64 {
    mem::u64(at(LOCAL_PLAYER)).unwrap_or(0)
}

type DefaultLook = unsafe extern "win64" fn(*mut u8, u32, u32);
type OutfitRecordOf = unsafe extern "win64" fn(*const u8) -> u64;
type Dress = unsafe extern "win64" fn(u64, *const u8, u8, u64, *const u8, *const u8) -> u8;

/// The game's routines this calls, on its own threads, with the arguments its own code gives them.
fn default_look() -> DefaultLook {
    unsafe { std::mem::transmute(at(DEFAULT_LOOK)) }
}

/// Non-blocking, fault-guarded asset request (`RequestMetaPedAsset`, `+0x7a0e80`), replacing blocking `LOAD_LOOK`
/// (`+0x5bafa20`) which trips `int3` when the streaming scratch buffer lock is held.
fn ask_files(look: usize) {
    if look < 0x1_0000 || BASE.load(Relaxed) == 0 {
        return;
    }
    #[repr(C, align(16))]
    struct Align16<const N: usize>([u8; N]);
    let mut key = Align16([0u8; 16]);
    if !mem::bytes(look, &mut key.0[..12]) {
        return;
    }
    let mut out = Align16([0u8; 32]);
    let pos = Align16([0u8; 16]);
    let (done, failed) = (Align16([0u8; 32]), Align16([0u8; 32]));
    type RequestMetaPedAsset = unsafe extern "win64" fn(*mut u8, *const u8, u32, *const u8, *const u8, *const u8);
    // SAFETY: RequestMetaPedAsset with aligned local key, zeroed position and delegate blocks; fault-guarded.
    let f: RequestMetaPedAsset = unsafe { std::mem::transmute(at(REQUEST_METAPED_ASSET)) };
    let _ = crate::guard::guarded(|| unsafe {
        f(out.0.as_mut_ptr(), key.0.as_ptr(), 0, pos.0.as_ptr(), done.0.as_ptr(), failed.0.as_ptr());
    });
}

/// Takes the other model's look, once both models are in the game's map, and has the game load
/// that look's files for Lucia's model.
fn wears_ready() -> bool {
    if WEARS_READY.load(Relaxed) {
        return true;
    }
    if WEARS_BUSY.swap(true, Relaxed) {
        return false;
    }
    let ready = (|| {
        let other = lookup(WEARS_KEY.load(Relaxed))?;
        let lucia = lookup(LUCIA_KEY)?;
        let filed = mem::u32(other.record + RECORD_WARDROBE)?;
        let look: &'static mut [u8; 16] = Box::leak(Box::new([0u8; 16]));
        // SAFETY: the game's routine that fills a model's default appearance, 16 bytes of ours.
        unsafe { default_look()(look.as_mut_ptr(), other.number, settings::look() as u32) };
        if u32::from_le_bytes([look[4], look[5], look[6], look[7]]) != filed {
            say(format_args!("Lucia wears: the other model's appearance {:02x?} is not filed under its own {filed:#010x}: off", &look[..12]));
            WEARS_KEY.store(0, Relaxed);
            return None;
        }
        let own: &'static mut [u8; 16] = Box::leak(Box::new([0u8; 16]));
        // SAFETY: as above, for Lucia's own model and its default look.
        unsafe { default_look()(own.as_mut_ptr(), lucia.number, 0) };
        WEARS_OWN_LOOK.store(own.as_ptr() as usize, Relaxed);
        ask_files(look.as_ptr() as usize);
        WEARS_LOOK.store(look.as_ptr() as usize, Relaxed);
        LOOK_TAKEN.store(settings::look(), Relaxed);
        WEARS_FILED.store(filed as usize, Relaxed);
        WEARS_LUCIA_RECORD.store(lucia.record, Relaxed);
        WEARS_LUCIA_NUMBER.store(lucia.number as usize, Relaxed);
        say(format_args!(
            "Lucia wears: peds of Lucia's model {} (record {:#x}) are dressed in {:02x?} (model {}, look {}); its files were asked for",
            lucia.number,
            lucia.record,
            &look[..12],
            other.number,
            settings::look()
        ));
        Some(())
    })()
    .is_some();
    WEARS_READY.store(ready, Relaxed);
    WEARS_BUSY.store(false, Relaxed);
    ready
}

/// Asks the game to dress the player (if a ped of Lucia's model) in `look` at once.
fn dress_player(look: usize, what: &str) {
    let player = local_player();
    if player == 0 || mem::u64(player as usize + 0x20) != Some(WEARS_LUCIA_RECORD.load(Relaxed) as u64) {
        say(format_args!("  the player is not a ped of Lucia's model now: it shows when the game next dresses her"));
        return;
    }
    // SAFETY: two of the game's routines with the arguments its own code gives them.
    let (record_of, dress): (OutfitRecordOf, Dress) = unsafe { (std::mem::transmute(at(OUTFIT_RECORD_OF)), std::mem::transmute(at(DRESS))) };
    // SAFETY: as above, on the game's own thread.
    let record = unsafe { record_of(look as *const u8) } as usize;
    let Some(token) = mem::u64(record + 0x3d8).filter(|_| record >= 0x1_0000) else {
        say(format_args!("  the outfit record of {what} was not found: it shows when the game next dresses her"));
        return;
    };
    let blocks = [[0u8; 32]; 2];
    // SAFETY: as above; the blocks are ours and empty.
    let done = unsafe { dress(player, look as *const u8, 2, token, blocks[0].as_ptr(), blocks[1].as_ptr()) };
    say(format_args!("  the game was asked to dress the player's ped at {player:#x} in {what}: {}", if done != 0 { "taken" } else { "refused" }));
}

/// The other model's look of the current number is taken into the same 16 bytes `wears_ready` leaked (the game's
/// own default-look routine, as there). Returns (those bytes' address, Lucia's model number, the new 16 bytes);
/// None when not possible.
fn retake_look() -> Option<(usize, u32, [u8; 16])> {
    let look = WEARS_LOOK.load(Relaxed);
    if WEARS_KEY.load(Relaxed) == 0 || look == 0 || !WEARS_READY.load(Relaxed) || settings::restore() {
        return None;
    }
    let (Some(other), Some(lucia)) = (lookup(WEARS_KEY.load(Relaxed)), lookup(LUCIA_KEY)) else {
        return None;
    };
    let mut new = [0u8; 16];
    // SAFETY: as in `wears_ready`.
    unsafe { default_look()(new.as_mut_ptr(), other.number, settings::look() as u32) };
    let filed = mem::u32(other.record + RECORD_WARDROBE).unwrap_or(0);
    if u32::from_le_bytes([new[4], new[5], new[6], new[7]]) != filed {
        say(format_args!("Lucia wears: the other model has no look {}: the look stays as it is", settings::look()));
        return None;
    }
    WEARS_FILED.store(filed as usize, Relaxed);
    // SAFETY: the 16 bytes `wears_ready` leaked for this.
    unsafe { std::ptr::copy_nonoverlapping(new.as_ptr(), look as *mut u8, 12) };
    LOOK_TAKEN.store(settings::look(), Relaxed);
    Some((look, lucia.number, new))
}

/// After a change of the look: the other model's look of that number is taken into the same
/// 16 bytes, its files asked for, and the player dressed in it at once.
fn wears_look_changed() {
    let Some((look, _lucia, new)) = retake_look() else { return };
    ask_files(look);
    say(format_args!("Lucia wears: the look is now {:02x?} (look {})", &new[..12], settings::look()));
    dress_player(look, "the other look");
}

/// After the mod was turned off or on: off, the player is dressed in Lucia's own default look at
/// once; on again, as a change of the look.
fn wears_restore_changed(restoring: bool) {
    if WEARS_KEY.load(Relaxed) == 0 || !WEARS_READY.load(Relaxed) {
        return;
    }
    if !restoring {
        wears_look_changed();
        return;
    }
    let own = WEARS_OWN_LOOK.load(Relaxed);
    if own == 0 {
        return;
    }
    ask_files(own);
    dress_player(own, "Lucia's own default look");
}

/// Has the game load the look's files for Lucia's model if this session has not yet.
fn wears_loaded() {
    if WEARS_LOADED.swap(true, Relaxed) {
        return;
    }
    // A change of the look made while the frame work is off takes effect here, at the next dress: on the game's
    // own thread, inside its dress/build routine, like the calls `wears_ready` makes.
    if !settings::restore() && LOOK_TAKEN.load(Relaxed) != settings::look() {
        if let Some((_, _, new)) = retake_look() {
            say(format_args!("Lucia wears: a new session: the look is now {:02x?} (look {})", &new[..12], settings::look()));
        }
    }
    let look = if settings::restore() { WEARS_OWN_LOOK.load(Relaxed) } else { WEARS_LOOK.load(Relaxed) };
    if look == 0 {
        return;
    }
    ask_files(look);
    say(format_args!("Lucia wears: a new session: the look's files were asked for again"));
}

/// The look to put on in place of `appearance`, if any.
fn worn(appearance: u64) -> Option<u64> {
    if appearance < 0x1_0000 {
        return None;
    }
    let filed = mem::u32(appearance as usize + 4)?;
    let kind = mem::u8(appearance as usize + 8);
    let restore = settings::restore();
    let composed = kind.is_some_and(|k| k & 0xf == 3);
    let own = WEARS_OWN_LOOK.load(Relaxed) as u64;
    // the composer is asked exactly when the Vicky mod asked it: restoring (with an own look) or wardrobe auto
    let wardrobe = settings::wardrobe();
    let lucias = if composed && ((restore && own != 0) || (!restore && wardrobe == Wardrobe::Auto)) { lucias_body(appearance) } else { None };
    wears_logic::worn_decision(kind, filed, restore, wardrobe, lucias, own, WEARS_LOOK.load(Relaxed) as u64, WEARS_FILED.load(Relaxed))
}

/// Whether the composed look at `asked` holds one of Lucia's own body parts, read with the
/// game's own composer under its lock. `None`: not readable.
fn lucias_body(asked: u64) -> Option<bool> {
    let (Some(id), Some(filed)) = (mem::u32(asked as usize), mem::u32(asked as usize + 4)) else {
        return None;
    };
    if let Ok(seen) = AUTO_SEEN.lock() {
        if let Some(&(_, _, hers)) = seen.iter().find(|s| s.0 == id && s.1 == filed) {
            return hers;
        }
    }
    type Alloc = unsafe extern "win64" fn(*mut u32, *mut u8, u8);
    type OnState = unsafe extern "win64" fn(u32);
    type AddLook = unsafe extern "win64" fn(u32, *const u8, u8, u32) -> u8;
    type Get = unsafe extern "win64" fn(u32) -> u64;
    type Lock = unsafe extern "win64" fn(usize);
    // SAFETY: the game's routines (see playermodel.rs), with the arguments read for them.
    let (alloc, release, clear, add_look, get, lock, unlock): (Alloc, OnState, OnState, AddLook, Get, Lock, Lock) = unsafe {
        (
            std::mem::transmute(at(0x01ad_8d40)),
            std::mem::transmute(at(0x01ad_8a70)),
            std::mem::transmute(at(0x0277_50b0)),
            std::mem::transmute(at(0x0277_5560)),
            std::mem::transmute(at(0x0277_2490)),
            std::mem::transmute(at(0x0000_4b40)),
            std::mem::transmute(at(0x04d9_dab0)),
        )
    };
    let the_lock = at(0x0789_5ab8);
    let (mut state, mut reused) = (0u32, 0u8);
    let mut pieces: Option<Vec<u32>> = None;
    // SAFETY: on the game's own thread, at a request to dress Lucia; the lock is taken and left
    // as the game's composing routine does, and the state is ours until given back.
    unsafe {
        lock(the_lock);
        alloc(&mut state, &mut reused, 1);
        if state != 0 && state != u32::MAX {
            clear(state);
            add_look(state, asked as *const u8, 0, 0);
            let entry = get(state) as usize;
            if entry >= 0x1_0000 {
                if let (Some(count), Some(pairs)) = (mem::u32(entry + 0x4c).filter(|n| *n <= 128), mem::u64(entry + 0x50)) {
                    pieces = (0..count as usize).map(|i| mem::u32(pairs as usize + i * 8)).collect();
                }
            }
            clear(state);
            release(state);
        }
        unlock(the_lock);
    }
    let hers = pieces.as_ref().map(|p| p.iter().any(|c| LUCIA_BODY.contains(c)));
    say(format_args!(
        "VICKI WARDROBE {}: composed look id {id:#010x} filed {filed:#010x}: {} pieces, Lucia's own body among them: {:?}, the other model's body pieces: {}",
        if settings::restore() { "restore" } else { "auto" },
        pieces.as_ref().map_or(0, Vec::len),
        hers,
        pieces.as_ref().map_or(0, |p| OTHER_BODY.iter().filter(|b| p.contains(&b.0)).count())
    ));
    if let Ok(mut seen) = AUTO_SEEN.lock() {
        if seen.len() < 4096 {
            seen.push((id, filed, hers));
        }
    }
    hers
}

fn wears_said(what: &str, appearance: u64, ped: u64, asker: u64) {
    let n = WEARS_SAID.fetch_add(1, Relaxed);
    if n >= 20_000 {
        return;
    }
    say(format_args!(
        "Lucia wears: {what} (look id {:#010x} filed {:#010x} kind {:#010x}; ped {ped:#x}; asked from game+{:#x}; time {})",
        mem::u32(appearance as usize).unwrap_or(0),
        mem::u32(appearance as usize + 4).unwrap_or(0),
        mem::u32(appearance as usize + 8).unwrap_or(0),
        asker.wrapping_sub(BASE.load(Relaxed) as u64),
        n + 1
    ));
}

/// Entry of the routine that dresses a ped that exists: `rcx` the ped, `rdx` the appearance.
unsafe extern "win64" fn outfit_entered(regs: *mut Regs) {
    let regs = unsafe { &mut *regs };
    if WEARS_KEY.load(Relaxed) == 0 || regs.rcx < 0x1_0000 || !wears_ready() {
        return;
    }
    if mem::u64(regs.rcx as usize + 0x20) != Some(WEARS_LUCIA_RECORD.load(Relaxed) as u64) {
        return;
    }
    match worn(regs.rdx) {
        Some(look) => {
            wears_loaded();
            wears_said(if settings::restore() { "a ped of Lucia's model is dressed in Lucia's own default look" } else { "a ped of Lucia's model is dressed in the other look" }, regs.rdx, regs.rcx, regs.ret);
            regs.rdx = look;
        }
        None => wears_said("a ped of Lucia's model is dressed in a look left as it is", regs.rdx, regs.rcx, regs.ret),
    }
}

/// Before the dress call in the game's wrapper: a repeat of the last replaced request for the
/// same ped within a second is answered "done" (`rax` = 1) and left out.
unsafe extern "win64" fn dress_called(regs: *mut Regs) {
    let regs = unsafe { &mut *regs };
    regs.rax = 0;
    if WEARS_KEY.load(Relaxed) == 0 || regs.rcx < 0x1_0000 || !wears_ready() {
        return;
    }
    if mem::u64(regs.rcx as usize + 0x20) != Some(WEARS_LUCIA_RECORD.load(Relaxed) as u64) || worn(regs.rdx).is_none() {
        return;
    }
    let mut look = [0u8; 12];
    if !mem::bytes(regs.rdx as usize, &mut look) {
        return;
    }
    let asked = (regs.rcx, look, regs.r8 as u8, regs.r9 as u32);
    let now = std::time::Instant::now().duration_since(*T0.get_or_init(std::time::Instant::now));
    let Ok(mut last) = WEARS_LAST.lock() else {
        return;
    };
    if last.is_repeat(asked, now) {
        regs.rax = 1;
        let n = WEARS_SKIPPED.fetch_add(1, Relaxed) + 1;
        if n == 1 || n % 1000 == 0 {
            say(format_args!("Lucia wears: a repeat of the last request for the same ped was left out ({n} so far)"));
        }
    }
}

/// Entry of the routine that builds a ped dressed: `ecx` the model number, `rdx` the appearance.
unsafe extern "win64" fn build_entered(regs: *mut Regs) {
    let regs = unsafe { &mut *regs };
    if WEARS_KEY.load(Relaxed) == 0 || !wears_ready() {
        return;
    }
    if (regs.rcx as u32 & NO_MODEL) as usize != WEARS_LUCIA_NUMBER.load(Relaxed) {
        return;
    }
    if let Some(look) = worn(regs.rdx) {
        wears_loaded();
        wears_said(if settings::restore() { "a ped of Lucia's model is built in Lucia's own default look" } else { "a ped of Lucia's model is built in the other look" }, regs.rdx, 0, regs.ret);
        regs.rdx = look;
    }
}

/// The category (hair, makeup, a body part, a garment slot) the game files a component under.
fn category_of(component: u32) -> Option<u32> {
    type ItemOf = unsafe extern "win64" fn(u8, u32) -> usize;
    // SAFETY: the game's lookup, on its own thread, with the arguments its add-piece routine gives it.
    let item = unsafe { std::mem::transmute::<usize, ItemOf>(at(ITEM_OF))(0, component) };
    if item < 0x1_0000 {
        return None;
    }
    mem::u32(item + 0x18)
}

/// The pieces (component, variant hash) of the composer state entry at `entry`.
fn read_pieces(entry: usize) -> Option<Vec<(u32, u32)>> {
    let count = mem::u32(entry + 0x4c)? as usize;
    let pairs = mem::u64(entry + 0x50)? as usize;
    if count > 0xff {
        return None;
    }
    (0..count).map(|i| Some((mem::u32(pairs + i * 8)?, mem::u32(pairs + i * 8 + 4)?))).collect()
}

/// The saved outfit's file, beside the settings.
fn outfit_file() -> Option<std::path::PathBuf> {
    settings::file().map(|f| f.with_file_name("vicky-outfit.txt"))
}

/// Reads the saved outfit (one `component hash` pair of hex numbers a line).
fn load_outfit() {
    let Some(text) = outfit_file().and_then(|f| std::fs::read_to_string(f).ok()) else {
        return;
    };
    let pairs: Vec<(u32, u32)> = text
        .lines()
        .filter(|l| !l.trim_start().starts_with(';'))
        .filter_map(|l| {
            let mut it = l.split_whitespace().map(|x| u32::from_str_radix(x, 16));
            Some((it.next()?.ok()?, it.next()?.ok()?))
        })
        .collect();
    say(format_args!("Lucia wears: a saved outfit of {} pieces was read", pairs.len()));
    if let Ok(mut saved) = SAVED_OUTFIT.lock() {
        *saved = pairs;
    }
}

/// How many pieces the saved outfit has.
pub fn saved_count() -> usize {
    SAVED_OUTFIT.lock().map_or(0, |s| s.len())
}

/// Saves what the player wears, as the game last committed it, and puts it on at every load.
pub fn save_outfit() -> Result<usize, String> {
    let look = LAST_LOOK.lock().map(|l| l.clone()).unwrap_or_default();
    if look.is_empty() {
        say(format_args!("menu: no outfit to save yet: change something in the wardrobe or load a save first"));
        return Err("no outfit to save yet: change something in the wardrobe or load a save first".into());
    }
    let mut text = String::from("; The saved outfit: the pieces (component and variant hash, hex) put on her at every load.\n");
    for (component, hash) in &look {
        text.push_str(&format!("{component:08x} {hash:08x}\n"));
    }
    let written = outfit_file().is_some_and(|f| std::fs::write(f, text).is_ok());
    say(format_args!("menu: outfit of {} pieces saved{}", look.len(), if written { "" } else { " (the file could not be written)" }));
    let n = look.len();
    if let Ok(mut saved) = SAVED_OUTFIT.lock() {
        *saved = look;
    }
    if written {
        Ok(n)
    } else {
        Err(format!("{n} pieces are kept for this session, but the file could not be written"))
    }
}

/// Forgets the saved outfit.
pub fn clear_outfit() {
    if let Some(f) = outfit_file() {
        let _ = std::fs::remove_file(f);
    }
    if let Ok(mut saved) = SAVED_OUTFIT.lock() {
        saved.clear();
    }
    say(format_args!("menu: saved outfit cleared"));
}

/// Whether the saved outfit is still being put on: for the first seconds of a session only, so that
/// what is taken off afterwards stays off.
fn outfit_window() -> bool {
    wears_logic::outfit_window(OUTFIT_SINCE.lock().ok().and_then(|s| *s).map(|t| t.elapsed()))
}

/// A function object of the game's (context, invoke, clone, destroy).
#[repr(C)]
struct Delegate {
    ctx: *const u32,
    invoke: usize,
    clone: usize,
    destroy: usize,
}

/// Asks for the saved outfit to be put on the player at the next frame.
pub fn request_live() {
    LIVE_REQUEST.store(true, Relaxed);
}

/// The player's handle in the game's ped pool.
fn ped_handle(ped: u64) -> Option<u32> {
    let pool = mem::u64(at(PED_POOL))? as usize;
    let (base, size, count, flags) = (mem::u64(pool)?, u64::from(mem::u32(pool + 8)?), mem::u32(pool + 0xc)?, mem::u64(pool + 0x28)? as usize);
    if size == 0 || ped < base || (ped - base) % size != 0 {
        return None;
    }
    let index = ((ped - base) / size) as u32;
    (index < count).then_some(())?;
    Some((index & 0x1ffff) | (mem::u32(flags + index as usize * 4)? & 0xfffe_0000))
}

/// Puts `target` on the player now, through the game's own sequence for changing a piece: a composer
/// state is filled with what she wears, made to hold `target` (except her body), and submitted; the game
/// then dresses her and frees the state. On the game's thread, with none of our locks held.
fn live_dress(target: &[(u32, u32)]) -> Result<usize, &'static str> {
    for (rva, expected) in LIVE_CHECKS {
        let mut found = vec![0u8; expected.len()];
        if !mem::bytes(at(rva), &mut found) || found != expected {
            return Err("the game's code is not as expected");
        }
    }
    if settings::restore() || settings::wardrobe() == Wardrobe::Off {
        return Err("the Vicky mod is off or its wardrobe is off: set the wardrobe to auto or on");
    }
    let ped = local_player();
    if ped < 0x1_0000 || ped & 3 != 0 {
        return Err("no player");
    }
    let id = mem::u32(ped as usize + 0x9c).ok_or("no player")?;
    if id & 0x3e_0000 != 0x6_0000 || mem::u64(ped as usize + 0x28).unwrap_or(0) == 0 {
        return Err("the player cannot be dressed now");
    }
    type Comp = unsafe extern "win64" fn(u32) -> u64;
    type IsComposed = unsafe extern "win64" fn(u64) -> u8;
    // SAFETY: the game's lookups by entity id, on its thread.
    let (comp7, comp12, comp40, is_composed): (Comp, Comp, Comp, IsComposed) = unsafe {
        (std::mem::transmute(at(ECS_COMP_7)), std::mem::transmute(at(ECS_COMP_12)), std::mem::transmute(at(ECS_COMP_40)), std::mem::transmute(at(IS_COMPOSED)))
    };
    let (meta, c12, c40) = unsafe { (comp7(id), comp12(id), comp40(id)) };
    if meta == 0 || unsafe { is_composed(meta) } == 0 {
        return Err("the player wears no composed look yet: change something in the wardrobe first");
    }
    if c40 != 0 && (mem::u8(c40 as usize + 0x94).unwrap_or(0) & 0x80 != 0 || mem::u8(c40 as usize + 0x120).unwrap_or(0) & 0x80 != 0) {
        return Err("the game does not allow a change now");
    }
    if c12 == 0 {
        return Err("the player has no outfit state");
    }
    let flag = mem::u8(c12 as usize + 0x2a).ok_or("the player has no outfit state")?;
    let handle = ped_handle(ped).ok_or("the player is not in the ped pool")?;

    type Alloc = unsafe extern "win64" fn(*mut u32, *mut u8, u8);
    type OnState = unsafe extern "win64" fn(u32) -> u8;
    type Release = unsafe extern "win64" fn(u32);
    type Capture = unsafe extern "win64" fn(u64, u32, u8) -> u8;
    type AddP = unsafe extern "win64" fn(*const u32, u32, u8, u8) -> u8;
    type RemP = unsafe extern "win64" fn(u32, u32) -> u8;
    type Submit = unsafe extern "win64" fn(u32, u32, *const Delegate, *const Delegate) -> u8;
    type GetE = unsafe extern "win64" fn(u32) -> u64;
    type BodyCat = unsafe extern "win64" fn(u32) -> u8;
    // SAFETY: the game's routines, called as its own code calls them (notes/re-live-apply.md).
    let (alloc, begin, release, capture, add_piece, remove_piece, submit, get_entry, body_cat): (Alloc, OnState, Release, Capture, AddP, RemP, Submit, GetE, BodyCat) = unsafe {
        (
            std::mem::transmute(at(STATE_ALLOC)),
            std::mem::transmute(at(STATE_BEGIN)),
            std::mem::transmute(at(STATE_RELEASE)),
            std::mem::transmute(at(STATE_CAPTURE)),
            std::mem::transmute(at(ADD_PIECE)),
            std::mem::transmute(at(REMOVE_PIECE)),
            std::mem::transmute(at(STATE_SUBMIT)),
            std::mem::transmute(at(GET_ENTRY)),
            std::mem::transmute(at(BODY_CATEGORY)),
        )
    };
    let (mut state, mut reused) = (u32::MAX, 0u8);
    unsafe { alloc(&mut state, &mut reused, flag) };
    if state & 0xffff == 0xffff {
        return Err("the game has no free outfit state now");
    }
    let fail = |why: &'static str| {
        // SAFETY: the state is ours and was not submitted.
        unsafe { release(state) };
        Err(why)
    };
    let entry = unsafe { get_entry(state) } as usize;
    if reused != 0 || entry == 0 || mem::u8(entry + 0x7a) != Some(1) {
        return fail("the outfit state was not as expected");
    }
    if unsafe { begin(state) } as u8 == 0 {
        return fail("the game would not begin an outfit change");
    }
    if unsafe { capture(ped, state, 2) } as u8 == 0 {
        return fail("the game would not read what she wears");
    }
    let Some(worn) = read_pieces(entry) else {
        return fail("what she wears could not be read");
    };
    let mut removed = 0;
    for (component, _) in worn {
        let keep = target.iter().any(|t| t.0 == component)
            || OTHER_BODY.iter().any(|b| b.0 == component)
            || LUCIA_BODY.contains(&component)
            || category_of(component).is_some_and(|k| unsafe { body_cat(k) } != 0);
        if !keep {
            // SAFETY: as above.
            unsafe { remove_piece(component, state) };
            removed += 1;
        }
    }
    let mut added = 0;
    for &(component, hash) in target {
        let pair = [component, if hash == 0 { 0x44e2_1c90 } else { hash }];
        // SAFETY: as above; the pair is ours.
        added += usize::from(unsafe { add_piece(pair.as_ptr(), state, 0, 0) });
    }
    let count = mem::u32(entry + 0x4c).unwrap_or(0) as usize;
    if count == 0 || count + OTHER_BODY.len() > 0xff {
        return fail("the outfit would hold too many pieces");
    }
    let (done_ctx, fail_ctx) = ([handle, state], [state, 0]);
    let done = Delegate { ctx: done_ctx.as_ptr(), invoke: at(DONE_CALLBACK), clone: at(CLONE_8), destroy: at(NO_DESTROY) };
    let failed = Delegate { ctx: fail_ctx.as_ptr(), invoke: at(FAIL_CALLBACK), clone: at(CLONE_4), destroy: at(NO_DESTROY) };
    LIVE_APPLY.store(true, Relaxed);
    // SAFETY: the game copies the function objects; it dresses her and frees the state itself.
    let accepted = unsafe { submit(state, 1, &done, &failed) } as u8;
    LIVE_APPLY.store(false, Relaxed);
    if accepted == 0 {
        return fail("the game refused the outfit");
    }
    say(format_args!("Lucia wears: the saved outfit was put on: {added} pieces added, {removed} taken off, {count} in all"));
    Ok(count)
}

/// Entry of the game's commit of a composed look: the other model's body, and the saved outfit during
/// the first seconds of a session, are added to the pieces of the player's wardrobe look before they
/// are copied into the look database. A piece whose category the look already holds is left out, so
/// that what was chosen in the wardrobe is not undone.
unsafe extern "win64" fn commit_entered(regs: *mut Regs) {
    let regs = unsafe { &mut *regs };
    if WEARS_KEY.load(Relaxed) == 0 || !WEARS_READY.load(Relaxed) || settings::restore() || settings::wardrobe() == Wardrobe::Off {
        return;
    }
    let (entry, pool) = (regs.rcx as usize, at(ENTRY_POOL));
    if entry < pool || (entry - pool) % ENTRY_SIZE != 0 {
        return;
    }
    let (Some(generation), Some(pieces)) = (mem::u16(entry + 0x78), read_pieces(entry)) else {
        return;
    };
    let count = pieces.len();
    let ids: Vec<u32> = pieces.iter().map(|p| p.0).collect();
    if let Gate::LeaveAlone { lucia, shared } = commit_gate(&ids) {
        if let Ok(mut t) = COMMIT_TALLY.lock() {
            t.note_left_alone();
        }
        if count != 0 && count + OTHER_BODY.len() <= 0xff && COMMIT_LEFT.fetch_add(1, Relaxed) < 60 {
            say(format_args!("Lucia wears: a commit of {count} pieces was left alone (Lucia's body {lucia}, shared {shared} of {})", PLAYER_COMPOSED.len()));
        }
        return;
    }
    let Some(handle) = commit_handle(entry, pool, generation) else { return };
    type GetEntry = unsafe extern "win64" fn(u32) -> u64;
    type AddPiece = unsafe extern "win64" fn(*const u32, u32, u8, u8) -> u8;
    // SAFETY: the game's routines, on its own thread inside a commit (the composer's lock is held, and it is recursive).
    let (get_entry, add_piece): (GetEntry, AddPiece) = unsafe { (std::mem::transmute(at(GET_ENTRY)), std::mem::transmute(at(ADD_PIECE))) };
    if unsafe { get_entry(handle) } as usize != entry {
        return;
    }
    type RemovePiece = unsafe extern "win64" fn(u32, u32) -> u8;
    // SAFETY: the game's routine that takes a component out of a state's list, called as the others are.
    let remove_piece: RemovePiece = unsafe { std::mem::transmute(at(REMOVE_PIECE)) };
    // Adds the pieces of `wanted` the look does not hold. One whose category is held by another piece is
    // left out, or with `replace` it takes that piece's place (unless that piece is in `wanted` too).
    // Returns (added, left out, replaced).
    let add_missing = |wanted: &[(u32, u32)], limit: usize, replace: bool| -> (usize, usize, usize) {
        let Some(now) = read_pieces(entry) else {
            return (0, 0, 0);
        };
        let held: Vec<(u32, Option<u32>)> = now.iter().map(|p| (p.0, category_of(p.0))).collect();
        let plan = plan_add_missing(&held, wanted, limit, replace, &category_of);
        let mut added = 0;
        for op in &plan.ops {
            match *op {
                // SAFETY: as above.
                Op::Remove(other) => unsafe { remove_piece(other, handle) },
                Op::Add { component, hash } => {
                    let pair = [component, hash];
                    // SAFETY: as above; the pair is ours.
                    added += usize::from(unsafe { add_piece(pair.as_ptr(), handle, 0, 0) });
                    0
                }
            };
        }
        (added, plan.left_out, plan.replaced)
    };
    let (body_added, body_left_out, _) = add_missing(&OTHER_BODY, 0xff, false);
    if BODY_ADDED.fetch_add(1, Relaxed) < 20 {
        say(format_args!("Lucia wears: the other model's body was added to a composed look of {count} pieces ({body_added} taken, {body_left_out} left out for their category)"));
    }
    if outfit_window() && !LIVE_APPLY.load(Relaxed) {
        let saved = SAVED_OUTFIT.lock().map(|s| s.clone()).unwrap_or_default();
        if !saved.is_empty() {
            let (added, _, replaced) = add_missing(&saved, 0xf0, true);
            if OUTFIT_LOGGED.fetch_add(1, Relaxed) < 20 {
                say(format_args!("Lucia wears: the saved outfit of {} pieces: {added} added, {replaced} of them in place of other pieces", saved.len()));
            }
        }
    }
    let after = read_pieces(entry);
    if let Ok(mut t) = COMMIT_TALLY.lock() {
        t.note_acted(after.as_ref().map_or(count + body_added, |l| l.len()), body_added, body_left_out);
    }
    if let Some(look) = after {
        if let Ok(mut last) = LAST_LOOK.lock() {
            *last = look;
        }
    }
}

/// Entry of the make-the-player routine (a session starts): the look's files are asked for anew.
unsafe extern "win64" fn create_entered(_regs: *mut Regs) {
    if IN_TICK.load(Relaxed) {
        return;
    }
    WEARS_LOADED.store(false, Relaxed);
    if let Ok(mut last) = WEARS_LAST.lock() {
        last.reset();
    }
    if let Ok(mut seen) = AUTO_SEEN.lock() {
        seen.clear();
    }
    if let Ok(mut since) = OUTFIT_SINCE.lock() {
        *since = Some(std::time::Instant::now());
    }
}

/// Before the game's every-frame removal of peds, on its own thread: acts on a change of the
/// look or of the mod on/off.
/// Set when the frame work faulted once: it is not run again this session.
static TICK_DEAD: AtomicBool = AtomicBool::new(false);

pub fn tick_failed() {
    TICK_DEAD.store(true, Relaxed);
    // a fault inside the tick must not leave the session reset or the saved-outfit add switched off for good
    IN_TICK.store(false, Relaxed);
    LIVE_APPLY.store(false, Relaxed);
}

pub fn tick() {
    if TICK_DEAD.load(Relaxed) {
        return;
    }
    if !WEARS_READY.load(Relaxed) && WEARS_KEY.load(Relaxed) == 0 {
        return; // the hooks are not placed (yet): nothing to act on
    }
    let on = FRAME_WORK_ON.load(Relaxed);
    // What changed is tracked in either state, so that turning the frame work on later does not fire stale changes.
    let restoring = settings::restore() as usize;
    let before = RESTORE_SEEN.swap(restoring, Relaxed);
    let restore_changed = before != 2 && before != restoring;
    let look = settings::look();
    let seen = LOOK_SEEN.swap(look, Relaxed);
    let look_changed = seen != usize::MAX && seen != look;
    // A request made while the work is off is dropped, not kept for later.
    let live = LIVE_REQUEST.swap(false, Relaxed);
    let actions = tick_actions(on, look_changed, restore_changed, live);
    if !on {
        return; // nothing here touches the game with the frame work off
    }
    if TICKS.fetch_add(1, Relaxed) == 0 {
        say(format_args!("the frame work runs (from Villain Wear's frame hook)"));
    }
    if !actions.any() || IN_TICK.swap(true, Relaxed) {
        return;
    }
    if actions.restore {
        say(format_args!("VICKY MOD is now {}", if restoring == 1 { "OFF: she is Lucia" } else { "ON" }));
        wears_restore_changed(restoring == 1);
    }
    if actions.live {
        let saved = SAVED_OUTFIT.lock().map(|s| s.clone()).unwrap_or_default();
        if saved.is_empty() {
            say(format_args!("menu: no outfit is saved"));
        } else if let Err(why) = live_dress(&saved) {
            say(format_args!("Lucia wears: the saved outfit could not be put on: {why}"));
        }
    }
    if actions.look {
        say(format_args!("VICKI LOOK is now {look}"));
        wears_look_changed();
    }
    IN_TICK.store(false, Relaxed);
}

/// Places the hooks, all at once with the game's other threads held. `key` is the model whose
/// look Lucia wears.
pub fn install(base: usize, key: u64) -> Result<(), String> {
    if !HOOKS_ENABLED.load(Relaxed) {
        return Err("the character hooks are switched off (character_hooks = off)".into());
    }
    let state = INSTALL.run(|| {
        // The executable is identified by its code before any fixed address is touched.
        if let Err(e) = crate::ident::verify_code(&mut |rva, b| mem::bytes(base + rva, b)) {
            return Outcome::FailedBefore(format!("this is not the game build the hooks were made for: {e}"));
        }
        install_hooks(base, key)
    });
    let result = match state {
        Ok(s) if s.is_working() => Ok(()),
        Ok(s) => Err(format!("{s:?}: {}", INSTALL.detail())),
        Err(s) => Err(format!("not attempted: the look hooks are already {s:?}")),
    };
    if !INSTALL.state().is_working() {
        // no hook of ours is live (or may be): the hook bodies, if ever reached, do nothing
        WEARS_KEY.store(0, Relaxed);
    }
    result
}

fn install_hooks(base: usize, key: u64) -> Outcome {
    BASE.store(base, Relaxed);
    WEARS_KEY.store(key, Relaxed);
    load_outfit();
    LOOK_SEEN.store(settings::look(), Relaxed);
    // Every patch is built (and its site checked) before any is written, so the order of the list does not matter.
    let built: Result<Vec<Patch>, String> = (|| {
        Ok(vec![
            hook::hook_entry(base + APPLY_OUTFIT, &APPLY_OUTFIT_PROLOGUE, outfit_entered, "dress hook")?,
            hook::hook_entry(base + BUILD_PED, &BUILD_PED_PROLOGUE, build_entered, "build hook")?,
            hook::redirect_call(base + WRAPPER_DRESS_SITE, base + APPLY_OUTFIT, dress_called, true, "repeat filter")?,
            hook::hook_entry(base + CREATE_PLAYER, &CREATE_PLAYER_PROLOGUE, create_entered, "session hook")?,
            hook::hook_entry(base + COMMIT, &COMMIT_PROLOGUE, commit_entered, "commit hook")?,
        ])
    })();
    let patches = match built {
        Ok(p) => p,
        Err(why) => return Outcome::FailedBefore(why),
    };
    let outcome = hook::outcome_of(hook::write_live(&patches));
    if matches!(outcome, Outcome::Clean | Outcome::Degraded(_)) {
        say(format_args!("Lucia wears: {} hooks placed (dress, build, repeat filter, session, commit); the frame work runs from the frame hook", patches.len()));
    }
    outcome
}

/// Whether every address the look hooks touch has this game build's code (`ident::verify_code`). Where the
/// dress call at 0x19E4EC8 goes is NOT part of this: another tool may have redirected it (Menyoo's appearance
/// swap), and `install` then refuses with a reason the studio can show instead of waiting here for ever.
pub fn code_ready(base: usize) -> bool {
    crate::ident::verify_code(&mut |rva, b| mem::bytes(base + rva, b)).is_ok()
}

/// The game routines the garment-capture self-test probes call (findings/BR-probe-build.md; `live::LiveGame` wired and
/// `probe_live`). They sit here because this file is the DLL's one place for calls into game functions (source audit in
/// wears-pure `hardened_audit`). Contract for every caller: the routine's prologue was checked against
/// `probe_logic::PROLOGUES` for this `base` (`probe_live::configure` refuses otherwise), the call runs on the frame hook
/// thread inside `guard::guarded`, and pointers passed are the caller's own buffers. Nothing here is reached unless
/// `probe_e0` or `probe_hat` is on.
pub mod probe_calls {
    use crate::probe_logic::{lock_taken, ForceCall, FN_AUTOSAVE, FN_BUILD_KEY, FN_EQUIP, FN_LOCK_LEAVE, FN_LOOKUP, FN_REMOVE, FN_REQUEST, FN_RESIDENT, LOCK_COUNT_OFFSET, LOCK_FREE, SAVE_LOCK};

    #[repr(C, align(32))]
    struct Block32([u8; 32]);
    #[repr(C, align(16))]
    struct Pos16([u8; 16]);

    /// metaped_lookup_item 0x65FB0(type, item) -> item record or 0 (pure table lookup).
    pub fn lookup(base: usize, mtype: u8, item: u32) -> u64 {
        // SAFETY: see the module contract.
        unsafe {
            let f: unsafe extern "win64" fn(u8, u32) -> u64 = std::mem::transmute(base + FN_LOOKUP);
            f(mtype, item)
        }
    }

    /// BuildItemKey 0x1A67930(key, item, metaped type, pack): writes only the 12-byte key (zeroed when refused).
    pub fn build_key(base: usize, key: &mut [u8; 12], item: u32, mtype: u32, pack: u32) {
        // SAFETY: see the module contract; `key` is 12 bytes of ours.
        unsafe {
            let f: unsafe extern "win64" fn(*mut u8, u32, u32, u32) -> *mut u8 = std::mem::transmute(base + FN_BUILD_KEY);
            f(key.as_mut_ptr(), item, mtype, pack);
        }
    }

    /// RequestMetaPedAsset 0x7A0E80(out, key, flag, pos, delegate, delegate): zeroed 16-aligned pos and zeroed 32-byte
    /// delegate blocks (never null, A-wardrobe s2).
    pub fn request(base: usize, key: &[u8; 12], flag: u32) {
        let mut out = Block32([0; 32]);
        let pos = Pos16([0; 16]);
        let (a, b) = (Block32([0; 32]), Block32([0; 32]));
        // SAFETY: see the module contract; all blocks are ours and live across the call.
        unsafe {
            let f: unsafe extern "win64" fn(*mut u8, *const u8, u32, *const u8, *const u8, *const u8) = std::mem::transmute(base + FN_REQUEST);
            f(out.0.as_mut_ptr(), key.as_ptr(), flag, pos.0.as_ptr(), a.0.as_ptr(), b.0.as_ptr());
        }
    }

    /// IsResident 0x19E4DD0(key) -> nonzero when the item's files are loaded.
    pub fn resident(base: usize, key: &[u8; 12]) -> u8 {
        // SAFETY: see the module contract.
        unsafe {
            let f: unsafe extern "win64" fn(*const u8) -> u8 = std::mem::transmute(base + FN_RESIDENT);
            f(key.as_ptr())
        }
    }

    /// DirectEquipItem 0x19E4E60(ped, key, mode, null list, delegate, delegate) -> 0 when refused. Mode 1 = additive.
    pub fn equip(base: usize, ped: usize, key: &[u8; 12], mode: u8) -> u8 {
        let (a, b) = (Block32([0; 32]), Block32([0; 32]));
        // SAFETY: see the module contract; `ped` is the live player CPed the caller just re-read.
        unsafe {
            let f: unsafe extern "win64" fn(usize, *const u8, u8, *const u8, *const u8, *const u8) -> u8 = std::mem::transmute(base + FN_EQUIP);
            f(ped, key.as_ptr(), mode, std::ptr::null(), a.0.as_ptr(), b.0.as_ptr())
        }
    }

    /// RemoveMetaPedItem 0x19E50C0(entity id, item, hide).
    pub fn remove(base: usize, ent: u32, item: u32, hide: u32) {
        // SAFETY: see the module contract.
        unsafe {
            let f: unsafe extern "win64" fn(u32, u32, u32) = std::mem::transmute(base + FN_REMOVE);
            f(ent, item, hide);
        }
    }

    /// The autosave native's own sequence (handler 0x4461180, findings/BP s3) with a bounded lock enter: take lock
    /// 0xAAD44E0 by one `lock cmpxchg` from LOCK_FREE to (tid << 32) | 1 and set its count to 1 (what 0x4B40 does on a
    /// free lock, findings/BR s9), or give up at once with the word found; never 0x4B40 itself, which can block. Then
    /// 0x44817F0() -> bool (starts the autosave task or refuses), then the game's own leave 0x4D9DAB0(0xAAD44E0).
    /// `tid` = this thread's game thread id; the caller checked the lock is 8-aligned and readable.
    pub fn force_autosave(base: usize, tid: u32) -> ForceCall {
        use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::{Acquire, Relaxed}};
        let lock = base + SAVE_LOCK;
        // SAFETY: see the module contract; the lock object is the game's global the native passes, 8-aligned.
        unsafe {
            let word = AtomicU64::from_ptr(lock as *mut u64);
            if let Err(found) = word.compare_exchange(LOCK_FREE, lock_taken(tid), Acquire, Relaxed) {
                return ForceCall::LockBusy(found);
            }
            AtomicU32::from_ptr((lock + LOCK_COUNT_OFFSET) as *mut u32).store(1, Relaxed);
            let request: unsafe extern "win64" fn() -> u8 = std::mem::transmute(base + FN_AUTOSAVE);
            let leave: unsafe extern "win64" fn(usize) = std::mem::transmute(base + FN_LOCK_LEAVE);
            let r = request();
            leave(lock);
            ForceCall::Ret(r)
        }
    }
}
