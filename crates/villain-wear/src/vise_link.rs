//! Native PengVIn script-thread host for Villain Wear (replaces external VISE / `villain-wear.asi`).
//!
//! Hooks the script interpreter's entry (`base + 0x3de_2550`, VISE 0.3.2's `script_tick` site) and ticks the
//! features there once per title frame, inside a script that has a ped task: its caller (`script_call`,
//! `+0x3de_1f10`) has already made that script the current one (`[TLS + 0x1478]`, `+0xf38`) and pushed a live
//! code frame, so `preview_copy` finds the running program and can ask for peds through it. Ticking from
//! `script_call` with no script running (the first port) left no program, and the preview copy never came
//! (owner 12-12 run 9205). `invoke(hash, args)` calls the verified 1.0.2.1 native handlers from
//! `profiles/natives.1.0.2.1.json` directly.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering::*};

use crate::hook::{self, Regs};

pub const MAX_ARGS: usize = 32;
pub const MAX_RETURNS: usize = 4;

const SCRIPT_INTERPRET: usize = 0x3de_2550;
const SCRIPT_INTERPRET_HEAD: [u8; 19] = [
    0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x81, 0xEC, 0xD8, 0x04, 0x00, 0x00,
];
const FRAME_NUMBER: usize = 0xa94_37ac;
const TLS_SCRIPT_THREAD: usize = 0x1478;
const TLS_VM_READY: usize = 0xf48;
/// The script thread's VM state (u8): 1 while it runs (VISE `probe_script_thread_thunk`).
const THREAD_VM_STATE: usize = 0x10;
/// Frames the pinned script may go without running before another script with a ped task takes its place.
const PIN_STALE_FRAMES: u32 = 30;
/// `ANIMSCENE::_IS_CUTSCENE_PLAYING` (`() -> bool`), polled once per script tick.
const NAT_IS_CUTSCENE_PLAYING: u64 = 0x5729_0336_25ED_A6F2;
const RVA_PLAYER_PED: usize = 0x0AB5_6E38;

/// True while `ANIMSCENE::_IS_CUTSCENE_PLAYING` reports an active cutscene (false when detached or save-loading).
pub static CUTSCENE_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Latest cached cutscene state from the script thread.
pub fn cutscene_playing() -> bool {
    CUTSCENE_ACTIVE.load(Relaxed)
}

fn live_player_model(base: usize) -> u64 {
    if base != 0 {
        if let Some(ped) = crate::mem::u64(base + RVA_PLAYER_PED).map(|v| v as usize).filter(|v| *v >= 0x1_0000) {
            if let Some(rec) = crate::mem::u64(ped + 0x20).map(|v| v as usize).filter(|v| *v >= 0x1_0000) {
                if let Some(m) = crate::mem::u64(rec + 0x60).filter(|m| *m != 0) {
                    crate::coll_dress::PLAYER_MODEL.store(m, Relaxed);
                    return m;
                }
            }
        }
    }
    crate::coll_dress::PLAYER_MODEL.load(Relaxed)
}

#[repr(C)]
struct NativeCallCtx {
    args: *mut u64,
    ret: *mut u64,
    argc: i32,
    retc: u32,
}

struct NativeMap {
    by_hash: HashMap<u64, usize>,
    by_name: HashMap<String, u64>,
}

static BASE: AtomicUsize = AtomicUsize::new(0);
static ATTACHED: AtomicBool = AtomicBool::new(false);
static BUSY: AtomicBool = AtomicBool::new(false);
static LAST_FRAME: AtomicU32 = AtomicU32::new(0);
/// The script thread the features tick in, and the frame it last ran.
static PINNED: AtomicUsize = AtomicUsize::new(0);
static PINNED_FRAME: AtomicU32 = AtomicU32::new(0);
/// The frame the preview copy's / model swap's owner script last ticked the features.
static OWNER_FRAME: AtomicU32 = AtomicU32::new(0);
/// The script thread currently executing inside `on_interpret` -> `tick()`.
static CURRENT_THREAD: AtomicUsize = AtomicUsize::new(0);
static WAS_SAVE_LOADING: AtomicBool = AtomicBool::new(false);
static NATIVES: OnceLock<NativeMap> = OnceLock::new();

/// Exact script thread pointer currently hosting feature ticks (0 outside script ticks).
pub(crate) fn current_thread() -> usize {
    CURRENT_THREAD.load(Relaxed)
}

/// True while the title has a save-load in progress (`SIG_LOAD == 1`).
/// Only `SIG_LOAD` is checked (not `GAME_PAUSED_BYTE`, which can read 1 or 2 during ordinary pause/menu transitions).
pub fn save_loading(base: usize) -> bool {
    base != 0 && crate::mem::u8(base + crate::probe_logic::SIG_LOAD) == Some(1)
}

fn parse_natives_json(text: &str) -> NativeMap {
    let mut by_hash = HashMap::with_capacity(6000);
    let mut by_name = HashMap::with_capacity(6000);
    let mut cur_hash: Option<u64> = None;
    let mut cur_name: Option<String> = None;
    let mut cur_rva: Option<usize> = None;

    for raw in text.lines() {
        let line = raw.trim();
        if line.starts_with('{') {
            cur_hash = None;
            cur_name = None;
            cur_rva = None;
        } else if let Some(rest) = line.strip_prefix("\"hash\"") {
            if let Some(hex) = rest.split('"').nth(1).and_then(|s| s.strip_prefix("0x")) {
                cur_hash = u64::from_str_radix(hex, 16).ok();
            }
        } else if let Some(rest) = line.strip_prefix("\"name\"") {
            if let Some(name) = rest.split('"').nth(1) {
                cur_name = Some(name.to_owned());
            }
        } else if let Some(rest) = line.strip_prefix("\"rva\"") {
            if let Some(hex) = rest.split('"').nth(1).and_then(|s| s.strip_prefix("0x")) {
                cur_rva = usize::from_str_radix(hex, 16).ok();
            }
        } else if line.starts_with('}') {
            if let (Some(h), Some(rva)) = (cur_hash.take(), cur_rva.take()) {
                by_hash.insert(h, rva);
                if let Some(name) = cur_name.take() {
                    by_name.insert(name, h);
                }
            }
        }
    }
    NativeMap { by_hash, by_name }
}

unsafe fn title_tls_block() -> Option<usize> {
    let arr: usize;
    core::arch::asm!("mov {}, gs:[0x58]", out(reg) arr, options(nostack, readonly, preserves_flags));
    if arr < 0x1_0000 {
        return None;
    }
    let block = (arr as *const usize).read();
    (block >= 0x1_0000).then_some(block)
}

unsafe extern "win64" fn on_interpret(regs: *mut Regs) {
    let thread = unsafe { (*regs).rcx as usize };
    let _ = on_interpret_thread(thread);
}

fn on_interpret_thread(thread: usize) -> bool {
    let base = BASE.load(Acquire);
    if base == 0 {
        CUTSCENE_ACTIVE.store(false, Relaxed);
        return true;
    }
    let frame = unsafe { ((base + FRAME_NUMBER) as *const u32).read_volatile() };
    let loading = save_loading(base);
    let copy_owner = crate::preview_copy::owner_program();
    let swap_owner = crate::model_swap::owner_program();
    let owner = if crate::model_swap::busy() && swap_owner != 0 {
        swap_owner
    } else if copy_owner != 0 {
        copy_owner
    } else {
        swap_owner
    };
    let loading_needs_run = loading && (!WAS_SAVE_LOADING.load(Acquire) || copy_owner != 0);
    if frame == 0 || (frame == LAST_FRAME.load(Relaxed) && !loading_needs_run) {
        return true;
    }
    let pinned = PINNED.load(Relaxed);
    // While a preview copy or model swap stands, its owner script is looked for on every entry (below); otherwise one pinned script.
    if !loading && owner == 0 && pinned != 0 && pinned != thread && frame.wrapping_sub(PINNED_FRAME.load(Relaxed)) < PIN_STALE_FRAMES {
        return false;
    }
    if BUSY.swap(true, Acquire) {
        return false;
    }
    struct BusyGuard;
    impl Drop for BusyGuard {
        fn drop(&mut self) {
            CURRENT_THREAD.store(0, Relaxed);
            BUSY.store(false, Release);
        }
    }
    let _busy = BusyGuard;

    let Some(block) = (unsafe { title_tls_block() }) else { return false };
    if thread < 0x1_0000 || unsafe { ((block + TLS_VM_READY) as *const u8).read() } == 0 {
        return false;
    }
    // The caller made this script the current one; anything else is not a script entry we can tick in.
    if unsafe { ((block + TLS_SCRIPT_THREAD) as *const usize).read() } != thread
        || crate::mem::u8(thread + THREAD_VM_STATE) != Some(1)
    {
        return false;
    }
    let Some((prog, _)) = crate::preview_copy::current() else { return false };
    let was_loading = WAS_SAVE_LOADING.swap(loading, AcqRel);
    if loading {
        CUTSCENE_ACTIVE.store(false, Relaxed);
        if !was_loading {
            crate::log("save_load: releasing holds, copies, and hooks before teardown");
            PINNED.store(0, Relaxed);
            let _ = std::panic::catch_unwind(crate::model_swap::on_save_load);
            let _ = std::panic::catch_unwind(|| crate::preview_copy::on_save_load(base));
            let _ = std::panic::catch_unwind(crate::appearance::on_save_load);
            let _ = std::panic::catch_unwind(crate::hair_colour::on_save_load);
            let _ = std::panic::catch_unwind(|| crate::pack_hold::on_save_load(base));
            let _ = std::panic::catch_unwind(crate::mesh_patch::on_save_load);
            let _ = std::panic::catch_unwind(crate::mat_override::on_save_load);
            let _ = std::panic::catch_unwind(crate::pswap::wears::on_save_load);
            let _ = std::panic::catch_unwind(crate::section_cam::on_save_load);
            crate::world_freeze::CAPTURING.store(false, Relaxed);
            crate::world_freeze::SESSION.store(false, Relaxed);
            let _ = std::panic::catch_unwind(|| crate::world_freeze::tick(false));
            crate::noon::SESSION.store(false, Relaxed);
            let _ = std::panic::catch_unwind(|| crate::noon::tick(false));
            let _ = std::panic::catch_unwind(|| crate::dnd::tick(false));
            let _ = std::panic::catch_unwind(crate::menu_calm::tick);
        } else if copy_owner != 0 {
            let _ = std::panic::catch_unwind(|| crate::preview_copy::on_save_load(base));
        }
        if crate::preview_copy::owner_program() == 0 {
            LAST_FRAME.store(frame, Relaxed);
        }
        return true;
    }
    if was_loading {
        let _ = std::panic::catch_unwind(crate::preview_copy::on_save_load_done);
    }
    // The copy's / model swap's peds and hides belong to the script that made them: touched, deleted and shown again
    // only from it (a show from another script does not take back its hide: owner 12-12 run 26110, invisible after
    // closing). Another script ticks only when the owner has not run for PIN_STALE_FRAMES.
    let copy_owner = crate::preview_copy::owner_program();
    let swap_owner = crate::model_swap::owner_program();
    let (owner, want_thread) = if crate::model_swap::busy() && swap_owner != 0 {
        (swap_owner, crate::model_swap::owner_thread())
    } else if copy_owner != 0 {
        (copy_owner, 0)
    } else if swap_owner != 0 {
        (swap_owner, crate::model_swap::owner_thread())
    } else {
        (0, 0)
    };
    if owner != 0
        && (prog != owner || (want_thread != 0 && thread != want_thread))
        && frame.wrapping_sub(OWNER_FRAME.load(Relaxed)) < PIN_STALE_FRAMES
    {
        return false;
    }
    if owner != 0 && prog == owner && (want_thread == 0 || thread == want_thread) {
        OWNER_FRAME.store(frame, Relaxed);
    } else if !crate::preview_copy::has_ped_task(prog) {
        return false;
    }
    if pinned != thread {
        PINNED.store(thread, Relaxed);
        crate::log(&format!("vise_link: features tick inside script thread {thread:#x} (program {prog:#x}, ped task)"));
    }
    PINNED_FRAME.store(frame, Relaxed);
    LAST_FRAME.store(frame, Relaxed);
    CURRENT_THREAD.store(thread, Relaxed);
    unsafe { tick(std::ptr::null_mut(), 0.0) };
    true
}

static SCRIPT_TICK_REGISTRAR: OnceLock<fn(fn(usize) -> bool)> = OnceLock::new();
static BUILTIN_NATIVES: OnceLock<&'static [(&'static str, u64, u32)]> = OnceLock::new();

pub fn set_script_tick_registrar(registrar: fn(fn(usize) -> bool)) {
    let _ = SCRIPT_TICK_REGISTRAR.set(registrar);
}

pub fn set_builtin_natives(table: &'static [(&'static str, u64, u32)]) {
    let _ = BUILTIN_NATIVES.set(table);
}

fn native_map_from_builtin(table: &[(&str, u64, u32)]) -> NativeMap {
    let mut by_hash = HashMap::with_capacity(table.len());
    let mut by_name = HashMap::with_capacity(table.len());
    for &(name, hash, rva) in table {
        if hash != 0 && rva != 0 {
            by_hash.insert(hash, rva as usize);
            if !name.is_empty() {
                by_name.insert(name.to_owned(), hash);
            }
        }
    }
    NativeMap { by_hash, by_name }
}

pub fn install_native_host(game: usize) {
    let (map, source) = match crate::read_beside("profiles/natives.1.0.2.1.json", 4 * 1024 * 1024)
        .and_then(|r| r.ok())
        .map(|text| parse_natives_json(&text))
    {
        Some(map) => (map, "profiles/natives.1.0.2.1.json"),
        None => match BUILTIN_NATIVES.get() {
            Some(table) => (native_map_from_builtin(table), "built-in PengVIn 1.0.2.1 native table"),
            None => {
                crate::log("vise_link: no native map available; script host stays off");
                return;
            }
        },
    };
    let count = map.by_hash.len();
    let _ = NATIVES.set(map);
    BASE.store(game, Release);

    if let Some(register) = SCRIPT_TICK_REGISTRAR.get() {
        register(on_interpret_thread);
        ATTACHED.store(true, Release);
        crate::log(&format!(
            "vise_link: PengVIn native script host active (chained via script_hook, {count} natives from {source})"
        ));
        crate::preview_copy::note("vise_attached", &format!("pengvin_native_chained natives={count}"));
        return;
    }

    match hook::hook_entry(game + SCRIPT_INTERPRET, &SCRIPT_INTERPRET_HEAD, on_interpret, "vw_script_interpret") {
        Ok(patch) => match hook::write_live(&[patch]) {
            Ok(_) => {
                ATTACHED.store(true, Release);
                crate::log(&format!(
                    "vise_link: PengVIn native script host active ({count} natives from {source})"
                ));
                crate::preview_copy::note("vise_attached", &format!("pengvin_native natives={count}"));
            }
            Err(e) => {
                crate::log(&format!("vise_link: script_call write failed: {e}"));
            }
        },
        Err(e) => {
            crate::log(&format!("vise_link: script_call hook failed: {e}"));
        }
    }
}

/// The script-thread features, by name, in tick order.
const FEATURES: [(&str, fn()); 27] = [
    ("model_swap", crate::model_swap::tick),
    ("preview_copy", crate::preview_copy::tick),
    ("outfits", crate::outfits::tick),
    ("body_shape", crate::body_shape::tick),
    ("fitness", crate::fitness::tick_script),
    ("face_sculpt", crate::face_sculpt::tick),
    ("hair_colour", crate::hair_colour::tick),
    ("fur_capture", crate::fur_capture::tick),
    ("player_wear", crate::player_wear::tick),
    ("appearance", crate::appearance::tick),
    ("furry_aggro", crate::furry_aggro::tick),
    ("fur_hostility", crate::fur_hostility::tick),
    ("menu_calm", crate::menu_calm::tick),
    ("vehicle_gate", crate::vehicle_gate::tick),
    ("mask_vignette", crate::mask_vignette::tick),
    ("add_items", crate::add_items::tick),
    ("pack_hold", crate::pack_hold::tick),
    ("mesh_patch", crate::mesh_patch::tick),
    ("minimap_zoom", crate::minimap_zoom::tick),
    ("photo_spot", crate::photo_spot::tick),
    ("anim_wheel", crate::anim_wheel::tick),
    ("noon", || crate::noon::tick(crate::preview_copy::WANT.load(Relaxed))),
    ("world_freeze", || crate::world_freeze::tick(crate::preview_copy::WANT.load(Relaxed))),
    ("dnd", || crate::dnd::tick(crate::preview_copy::WANT.load(Relaxed))),
    ("shop_cam_log", crate::shop_cam_log::tick),
    ("native_trace", crate::native_trace::tick),
    ("section_cam", || crate::section_cam::tick(crate::preview_copy::base(), crate::preview_copy::target())),
];

/// Bit i set: FEATURES[i] is skipped (`script_host_skip = name,name` in villain-wear-render.txt).
static SKIP: AtomicU32 = AtomicU32::new(0);
static SLOW_SAID: AtomicU32 = AtomicU32::new(0);

/// Reads `script_host_skip`; `all` skips every feature (the hook alone runs).
pub fn configure_skip(cfg: &str) {
    let mut skip = 0u32;
    for line in cfg.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        let Some((k, v)) = line.split_once('=') else { continue };
        if !k.trim().eq_ignore_ascii_case("script_host_skip") {
            continue;
        }
        for name in v.split(',').map(str::trim).filter(|n| !n.is_empty()) {
            match FEATURES.iter().position(|(n, _)| n.eq_ignore_ascii_case(name)) {
                Some(i) => skip |= 1 << i,
                None if name.eq_ignore_ascii_case("all") => skip = u32::MAX,
                None => crate::log(&format!("vise_link: script_host_skip: no feature `{name}`")),
            }
        }
    }
    if skip != 0 {
        let names: Vec<&str> = FEATURES.iter().enumerate().filter(|(i, _)| skip & (1 << i) != 0).map(|(_, (n, _))| *n).collect();
        crate::log(&format!("vise_link: skipping {}", names.join(",")));
    }
    SKIP.store(skip, Relaxed);
}

unsafe extern "win64" fn tick(_user: *mut c_void, _dt: f64) {
    let base = BASE.load(Acquire);
    if base != 0 && !save_loading(base) {
        let cs = invoke(NAT_IS_CUTSCENE_PLAYING, &[]).is_some_and(|r| r[0] & 1 != 0);
        CUTSCENE_ACTIVE.store(cs, Relaxed);
        let pm = live_player_model(base);
        if pm != 0 {
            let _ = std::panic::catch_unwind(|| {
                crate::eye_colour::sync_live_player(pm);
                crate::addon_host::panels_sync_live_player(pm);
            });
        }
    } else {
        CUTSCENE_ACTIVE.store(false, Relaxed);
    }
    let skip = SKIP.load(Relaxed);
    for (i, (_, feature)) in FEATURES.iter().enumerate() {
        if skip & (1 << i) == 0 {
            let t = std::time::Instant::now();
            let _ = std::panic::catch_unwind(*feature);
            let ms = t.elapsed().as_millis() as u32;
            // a slow feature holds the title's script thread; say so, at most 40 times
            if ms >= 20 && SLOW_SAID.fetch_add(1, Relaxed) < 40 {
                crate::log(&format!("vise_link: {} held the script thread {ms} ms", FEATURES[i].0));
            }
        }
    }
}

pub fn attached() -> bool {
    ATTACHED.load(Acquire)
}

pub fn invoke(hash: u64, args: &[u64]) -> Option<[u64; MAX_RETURNS]> {
    if !attached() || args.len() > MAX_ARGS {
        return None;
    }
    let base = BASE.load(Acquire);
    let map = NATIVES.get()?;
    let &rva = map.by_hash.get(&hash)?;
    if base == 0 || rva == 0 {
        return None;
    }
    #[repr(C, align(16))]
    struct ArgBuf([u64; MAX_ARGS]);
    #[repr(C, align(16))]
    struct RetBuf([u64; MAX_RETURNS]);

    let mut arg_buf = ArgBuf([0; MAX_ARGS]);
    arg_buf.0[..args.len()].copy_from_slice(args);
    let mut ret_buf = RetBuf([0; MAX_RETURNS]);
    let mut ctx = NativeCallCtx {
        args: arg_buf.0.as_mut_ptr(),
        ret: ret_buf.0.as_mut_ptr(),
        argc: args.len() as i32,
        retc: MAX_RETURNS as u32,
    };
    let handler: unsafe extern "win64" fn(*mut NativeCallCtx) = unsafe { std::mem::transmute(base + rva) };
    crate::guard::guarded(|| unsafe { handler(&mut ctx) }).ok()?;
    Some(ret_buf.0)
}

pub fn resolve(name: &str) -> Option<u64> {
    NATIVES.get()?.by_name.get(name).copied()
}
