//! Trusted native mods. Libraries stay loaded as long as the title can call into them.
pub mod audio;
mod draw2d;
mod events;
mod file_hooks;
mod input;
mod last_load;
mod natives;
mod packages;
mod patches;
pub(crate) mod pe;
mod shvi;
mod vicehook;
mod vise;
mod world_hooks;
pub use draw2d::text_scale;
pub use last_load::{LastLoad, last_loads};
use packages::libraries;
pub use packages::{Inventory, ModFile, inventory};
pub use pe::plugins_dir;

use std::ffi::{CStr, CString, c_char};
use std::fs::OpenOptions;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::RwLock;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use libloading::os::unix::{Library, RTLD_LOCAL, RTLD_NOW};
pub use input::PadVendor;
pub use pe::{PeLoadedInfo, PeReloader};
pub use pengvin_mod::hud;
pub use pengvin_mod::session;
pub use pengvin_mod::session::Pad;
use pengvin_mod::{Host, Init, Install};
use session::Listeners;

/// Optional Villain Wear extension entrypoint exported by native `.so` mods in `/mods`.
pub type WearAddonInitFn =
    unsafe extern "C" fn(host: *const std::ffi::c_void, addon_dir: *const std::ffi::c_char) -> bool;

static WEAR_ADDONS: Mutex<Vec<(PathBuf, WearAddonInitFn)>> = Mutex::new(Vec::new());

/// Registered Villain Wear extension mods discovered in `/mods`.
pub fn wear_addons() -> Vec<(PathBuf, WearAddonInitFn)> {
    WEAR_ADDONS.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn register_wear_addon_if_present(path: &Path, library: &libloading::os::unix::Library) {
    // SAFETY: `villain_wear_addon_v1` is an optional versioned extension entrypoint exported by Villain Wear addon mods.
    let addon_init = unsafe {
        library
            .get::<WearAddonInitFn>(b"villain_wear_addon_v1\0")
            .ok()
            .map(|sym| *sym)
    };
    if let Some(init_fn) = addon_init {
        let addon_dir = path.parent().unwrap_or(path).to_path_buf();
        tracing::info!(
            dir = %addon_dir.display(),
            "mods: registered Villain Wear extension mod"
        );
        WEAR_ADDONS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((addon_dir, init_fn));
    }
}

pub fn install_pe_reloader(reloader: PeReloader) {
    pe::install_reloader(reloader);
}

pub fn resolve_synthetic_host_export(dll: &str, symbol: &str) -> Option<usize> {
    vicehook::win64::resolve_synthetic_export(dll, symbol)
        .or_else(|| shvi::win64::resolve_synthetic_export(dll, symbol))
}

#[derive(Clone, Copy)]
pub struct AudioHost {
    pub play_clip: audio::Play,
    pub open_stream: audio::OpenStream,
    pub register_pcm_tap: fn(session::PcmTapFn, usize) -> u64,
    pub unregister_pcm_tap: fn(u64) -> bool,
    pub clear_pcm_taps: fn(),
    pub register_vfs_override: fn(&str, u64, Vec<u8>) -> u64,
    pub unregister_vfs_override: fn(u64) -> bool,
    pub clear_vfs_overrides: fn(),
    pub register_pre_upscale: fn(session::PreUpscaleHookFn, usize) -> u64,
    pub unregister_pre_upscale: fn(u64) -> bool,
}

struct Services {
    library: Library,
    audio: audio::Channel,
    streams: audio::StreamPool,
    open_stream: audio::OpenStream,
    spatial: Mutex<Option<audio::SpatialDriver>>,
    events: events::Client,
    fibers: vise::fibers::Scheduler,
    input: input::Client,
    draw2d: draw2d::Client,
    data_dir: CString,
    apu_taps: Mutex<Vec<u64>>,
    apu_closed: AtomicBool,
    register_pcm_tap: fn(session::PcmTapFn, usize) -> u64,
    unregister_pcm_tap: fn(u64) -> bool,
    lines: mpsc::Sender<String>,
    panel: Mutex<Option<Arc<hud::Panel>>>,
}

struct Loaded {
    services: &'static Services,
    callbacks: Listeners,
    vise: Option<vise::Plugin>,
    shvi: Option<shvi::Plugin>,
    vicehook: Option<vicehook::Plugin>,
}

struct PeHostSlot {
    base: usize,
    focus_id: usize,
    _input: input::Client,
    vise: Option<vise::Plugin>,
    shvi: Option<shvi::Plugin>,
    vicehook: Option<vicehook::Plugin>,
}

struct Active {
    root: PathBuf,
    title_info: pengvin_pe::ImageInfo,
    loaded: Vec<Loaded>,
    pe_plugins: Mutex<Vec<Arc<PeHostSlot>>>,
    ticking: bool,
    bus: Arc<vise::Bus>,
    draw2d: Arc<draw2d::Draw2d>,
    base: usize,
    image_size: u32,
    clear_pcm_taps: fn(),
    register_vfs_override: fn(&str, u64, Vec<u8>) -> u64,
    unregister_vfs_override: fn(u64) -> bool,
    clear_vfs_overrides: fn(),
    register_pre_upscale: fn(session::PreUpscaleHookFn, usize) -> u64,
    unregister_pre_upscale: fn(u64) -> bool,
    last: Mutex<Option<Instant>>,
    stopped: AtomicBool,
    dispatch: RwLock<()>,
}

static MODS: OnceLock<Active> = OnceLock::new();
static FOCUS: AtomicUsize = AtomicUsize::new(0);
static MOUSE_CONSUMED: AtomicBool = AtomicBool::new(false);

extern "C" fn focus(id: usize, active: bool) -> bool {
    let (from, to) = if active { (0, id) } else { (id, 0) };
    FOCUS
        .compare_exchange(from, to, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
        || FOCUS.load(Ordering::Acquire) == to
}

fn owns_input_id(id: usize) -> bool {
    let owner = FOCUS.load(Ordering::Acquire);
    owner == 0 || owner == id
}

fn owns_input(m: &Loaded) -> bool {
    owns_input_id(std::ptr::from_ref(m.services) as usize)
}

fn pe_snapshot(mods: &Active) -> Vec<Arc<PeHostSlot>> {
    mods.pe_plugins
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

static ACTIVE_MODS: AtomicBool = AtomicBool::new(false);

/// Fast lock-free check used by input/DirectStorage/HUD hot paths to skip all mod
/// work when no native or PE mod is active.
pub fn is_active() -> bool {
    ACTIVE_MODS.load(Ordering::Relaxed)
}

fn dispatch<R: Default>(f: impl FnOnce(&[Loaded]) -> R) -> R {
    let Some(mods) = MODS.get() else {
        return R::default();
    };
    let _guard = mods.dispatch.read().unwrap_or_else(|e| e.into_inner());
    if mods.stopped.load(Ordering::Acquire) {
        return R::default();
    }
    f(&mods.loaded)
}

pub fn shutdown() {
    let Some(mods) = MODS.get() else { return };
    if !mods.stopped.swap(true, Ordering::AcqRel) {
        world_hooks::fire_farewell(0);
        let _guard = mods.dispatch.write().unwrap_or_else(|e| e.into_inner());
        pe::shutdown_all();
        let remaining_pe = std::mem::take(
            &mut *mods.pe_plugins.lock().unwrap_or_else(|e| e.into_inner()),
        );
        for slot in remaining_pe.into_iter().rev() {
            if let Some(plugin) = &slot.vicehook {
                plugin.shutdown();
            }
            if let Some(plugin) = &slot.shvi {
                plugin.shutdown();
            }
            if let Some(plugin) = &slot.vise {
                plugin.shutdown();
            }
        }
        for m in mods.loaded.iter().rev() {
            if let Some(plugin) = &m.vicehook {
                plugin.shutdown();
            }
            if let Some(plugin) = &m.shvi {
                plugin.shutdown();
            }
            if let Some(plugin) = &m.vise {
                plugin.shutdown();
            }
            if let Some(stop) = m.callbacks.shutdown {
                stop();
            }
            m.services.fibers.shutdown();
            m.services.input.close();
            m.services.events.close();
            m.services.apu_closed.store(true, Ordering::Release);
            let taps = std::mem::take(
                &mut *m
                    .services
                    .apu_taps
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()),
            );
            for handle in taps {
                (m.services.unregister_pcm_tap)(handle);
            }
            if let Some(mut driver) = m
                .services
                .spatial
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                driver.close();
            }
            m.services.streams.close_all();
            m.services.audio.close();
        }
        mods.draw2d.clear();
        vicehook::shutdown_all();
        shvi::shutdown_all();
        input::state().clear();
        pengvin_win32::xinput::reset_all();
        MOUSE_CONSUMED.store(false, Ordering::Release);
        (mods.clear_pcm_taps)();
        (mods.clear_vfs_overrides)();
    }
}

pub(crate) fn ticking() -> bool {
    MODS.get()
        .is_some_and(|m| m.ticking && !m.stopped.load(Ordering::Acquire))
}

pub(crate) fn tick(frame: u32, player: bool) {
    let Some(mods) = MODS.get().filter(|m| m.ticking) else {
        return;
    };
    if mods.stopped.load(Ordering::Acquire) {
        return;
    }
    pe::drain_reloads();
    let now = Instant::now();
    let last = mods
        .last
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .replace(now);
    let dt = last.map_or(0., |at| now.duration_since(at).as_secs_f64());
    mods.draw2d.begin_tick();
    let pe_slots = pe_snapshot(mods);
    dispatch(|loaded| {
        natives::during_tick(|| {
            mods.bus.drain();
            for m in loaded {
                if let Some(plugin) = &m.vise {
                    plugin.tick(dt);
                }
                if let Some(plugin) = &m.shvi {
                    plugin.tick(dt);
                }
                if let Some(plugin) = &m.vicehook {
                    plugin.tick(dt);
                }
                if let Some(tick) = m.callbacks.tick {
                    tick(frame, dt, player);
                }
                m.services.fibers.tick(dt);
            }
            for slot in &pe_slots {
                if let Some(plugin) = &slot.vise {
                    plugin.tick(dt);
                }
                if let Some(plugin) = &slot.shvi {
                    plugin.tick(dt);
                }
                if let Some(plugin) = &slot.vicehook {
                    plugin.tick(dt);
                }
            }
            vicehook::tick_orphans(dt);
            shvi::tick_orphans(dt);
        })
    });
    mods.draw2d.commit_tick();
    input::state().end_tick();
}

unsafe extern "C" fn read(address: usize, out: *mut u8, len: usize) -> bool {
    // Leave room for the guarded reader's final 16-byte block.
    if address
        .checked_add(len)
        .and_then(|end| end.checked_add(15))
        .is_none()
    {
        return false;
    }
    // SAFETY: the plugin lends a writable buffer for this call.
    crate::title_read::read(address as u64, unsafe {
        std::slice::from_raw_parts_mut(out, len)
    })
}

unsafe extern "C" fn log(context: usize, bytes: *const u8, len: usize) {
    // SAFETY: the host supplies a stable Services address. The plugin lends the line.
    let services = unsafe { &*(context as *const Services) };
    let line = unsafe { std::slice::from_raw_parts(bytes, len) };
    let _ = services
        .lines
        .send(String::from_utf8_lossy(line).into_owned());
}

unsafe extern "C" fn show(context: usize, panel: *const hud::Panel) {
    // SAFETY: as in log. The panel, if present, is borrowed only for this call.
    let services = unsafe { &*(context as *const Services) };
    let next = unsafe { panel.as_ref() }.copied().map(Arc::new);
    *services.panel.lock().unwrap_or_else(|e| e.into_inner()) = next;
}

unsafe extern "C" fn register_apu_tap(
    context: usize,
    callback: session::PcmTapFn,
    user: usize,
) -> u64 {
    // SAFETY: context is a pinned Services address.
    let services = unsafe { &*(context as *const Services) };
    if services.apu_closed.load(Ordering::Acquire) {
        return 0;
    }
    let mut taps = services.apu_taps.lock().unwrap_or_else(|e| e.into_inner());
    if services.apu_closed.load(Ordering::Acquire) {
        return 0;
    }
    let handle = (services.register_pcm_tap)(callback, user);
    if handle != 0 {
        taps.push(handle);
    }
    handle
}

unsafe extern "C" fn unregister_apu_tap(context: usize, handle: u64) -> bool {
    if handle == 0 {
        return false;
    }
    // SAFETY: context is a pinned Services address.
    let services = unsafe { &*(context as *const Services) };
    let mut taps = services.apu_taps.lock().unwrap_or_else(|e| e.into_inner());
    let Some(pos) = taps.iter().position(|&h| h == handle) else {
        return false;
    };
    taps.swap_remove(pos);
    (services.unregister_pcm_tap)(handle)
}

unsafe extern "C" fn spawn_fiber(ctx: usize, entry: session::FiberFn, user: usize) -> u64 {
    // SAFETY: ctx is a pinned Services address.
    let services = unsafe { &*(ctx as *const Services) };
    let mut handle = vise::Handle::default();
    if unsafe {
        services
            .fibers
            .register(ctx, Some(entry), user, &mut handle)
    } == 0
    {
        (u64::from(handle.generation) << 32) | u64::from(handle.id)
    } else {
        0
    }
}

unsafe extern "C" fn cancel_fiber(ctx: usize, raw: u64) -> bool {
    let id = raw as u32;
    let generation = (raw >> 32) as u32;
    if id == 0 || generation == 0 {
        return false;
    }
    // SAFETY: ctx is a pinned Services address.
    let services = unsafe { &*(ctx as *const Services) };
    services.fibers.unregister(vise::Handle { id, generation }) == 0
}

unsafe extern "C" fn draw2d_rect(ctx: usize, x: f32, y: f32, w: f32, h: f32, rgba: u32) {
    // SAFETY: ctx is a pinned Services address.
    unsafe { &*(ctx as *const Services) }
        .draw2d
        .rect(x, y, w, h, rgba);
}

unsafe extern "C" fn draw2d_text(
    ctx: usize,
    ptr: *const u8,
    len: usize,
    x: f32,
    y: f32,
    size: f32,
    rgba: u32,
    align: i32,
) {
    if ptr.is_null() || len == 0 || len > 1024 {
        return;
    }
    // SAFETY: the plugin lends the UTF-8 slice for this call.
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    if let Ok(text) = std::str::from_utf8(bytes) {
        unsafe { &*(ctx as *const Services) }
            .draw2d
            .text(x, y, size, rgba, align, text);
    }
}

unsafe extern "C" fn draw2d_create_texture(ctx: usize, ptr: *const u8, len: usize) -> i32 {
    if ptr.is_null() || len == 0 || len > (16 << 20) {
        return -1;
    }
    // SAFETY: the plugin lends the byte slice (either UTF-8 path or raw image bytes) for this call.
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    unsafe { &*(ctx as *const Services) }
        .draw2d
        .create_texture(bytes)
}

unsafe extern "C" fn draw2d_draw_image(
    ctx: usize,
    tex_id: i32,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    opacity: f32,
) {
    // SAFETY: ctx is a pinned Services address.
    unsafe { &*(ctx as *const Services) }
        .draw2d
        .draw_image(tex_id, x, y, w, h, opacity);
}

unsafe extern "C" fn draw2d_notify(ctx: usize, ptr: *const u8, len: usize) {
    if ptr.is_null() || len == 0 || len > 1024 {
        return;
    }
    // SAFETY: the plugin lends the UTF-8 slice for this call.
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    if let Ok(text) = std::str::from_utf8(bytes) {
        unsafe { &*(ctx as *const Services) }.draw2d.notify(text);
    }
}

// --- ABI 2.5 FFI trampolines ---

unsafe extern "C" fn host_ext_write(address: usize, data: *const u8, len: usize) -> bool {
    if len == 0 {
        return true;
    }
    if data.is_null() || address.checked_add(len).is_none() {
        return false;
    }
    let slice = unsafe { std::slice::from_raw_parts(data, len) };
    crate::title_read::write(address, slice)
}

extern "C" fn host_ext_is_readable(address: usize, len: usize) -> bool {
    crate::title_read::is_readable(address, len)
}

unsafe extern "C" fn host_ext_call_win64(
    target: usize,
    args: *const u64,
    arg_count: usize,
    out_rax: *mut u64,
    out_signal: *mut u32,
) -> bool {
    if target == 0 || arg_count > 8 || (arg_count > 0 && args.is_null()) {
        return false;
    }
    let mut padded = [0_u64; 8];
    if arg_count > 0 {
        let src = unsafe { std::slice::from_raw_parts(args, arg_count) };
        padded[..arg_count].copy_from_slice(src);
    }
    match unsafe { crate::title_read::call_win64_guarded(target, &padded) } {
        Ok(rax) => {
            if !out_rax.is_null() {
                unsafe { out_rax.write(rax) };
            }
            if !out_signal.is_null() {
                unsafe { out_signal.write(0) };
            }
            true
        }
        Err(sig) => {
            if !out_signal.is_null() {
                unsafe { out_signal.write(sig) };
            }
            false
        }
    }
}

unsafe extern "C" fn host_ext_find_pattern(
    start: usize,
    len: usize,
    pat: *const u8,
    pat_len: usize,
) -> usize {
    if pat.is_null() || pat_len == 0 || pat_len > 2048 {
        return 0;
    }
    let bytes = unsafe { std::slice::from_raw_parts(pat, pat_len) };
    let Ok(pattern) = std::str::from_utf8(bytes) else {
        return 0;
    };
    crate::title_read::find_pattern(start, len, pattern).unwrap_or(0)
}

extern "C" fn host_ext_title_tls_block() -> usize {
    crate::title_read::title_tls_block()
}

extern "C" fn host_ext_win32_tid() -> u32 {
    crate::title_read::win32_tid()
}

extern "C" fn hooks_ext_trampoline_for(address: usize) -> usize {
    patches::trampoline_for(address).unwrap_or(0)
}

unsafe extern "C" fn hooks_ext_alloc_near_stub(code: *const u8, len: usize) -> usize {
    if code.is_null() || len == 0 || len > 4096 {
        return 0;
    }
    let Some(mods) = MODS.get() else {
        return 0;
    };
    let bytes = unsafe { std::slice::from_raw_parts(code, len) };
    patches::alloc_near_stub(mods.base, mods.image_size as usize, bytes).unwrap_or(0)
}

unsafe extern "C" fn hooks_ext_runtime_hook(
    target: usize,
    detour: usize,
    expected: *const u8,
    expected_len: usize,
) -> usize {
    if target == 0 || detour == 0 || (expected_len > 0 && expected.is_null()) || expected_len > 64 {
        return 0;
    }
    let exp = if expected_len == 0 {
        None
    } else {
        Some(unsafe { std::slice::from_raw_parts(expected, expected_len) })
    };
    patches::install_runtime_detour_owned(0, target, detour, exp)
        .map(|d| d.trampoline)
        .unwrap_or(0)
}

extern "C" fn hooks_ext_runtime_unhook(target: usize) -> bool {
    patches::remove_runtime_detour(target)
}

extern "C" fn input_v25_block_key(ctx: usize, vk: u8) {
    unsafe { &*(ctx as *const Services) }.input.block_key(vk);
}

unsafe extern "C" fn input_v25_subscribe_key_edges_ex(
    ctx: usize,
    cb: session::KeyEdgeExFn,
    user: usize,
) -> u64 {
    unsafe { &*(ctx as *const Services) }
        .input
        .subscribe_key_edges_ex(cb, user)
        .map_or(0, |h| h.to_u64())
}

extern "C" fn input_v25_set_want_text(ctx: usize, want: bool) {
    unsafe { &*(ctx as *const Services) }
        .input
        .set_want_text(want);
}

unsafe extern "C" fn input_v25_drain_typed(out: *mut u32, max_len: usize) -> usize {
    if out.is_null() || max_len == 0 {
        return 0;
    }
    let slice = unsafe { std::slice::from_raw_parts_mut(out, max_len.min(1024)) };
    input::state().drain_typed(slice)
}

unsafe extern "C" fn input_v25_pointer_abs(
    out_x: *mut f32,
    out_y: *mut f32,
    out_w: *mut f32,
    out_h: *mut f32,
) {
    let (x, y, w, h) = input::state().pointer_abs();
    if !out_x.is_null() {
        unsafe { out_x.write(x) };
    }
    if !out_y.is_null() {
        unsafe { out_y.write(y) };
    }
    if !out_w.is_null() {
        unsafe { out_w.write(w) };
    }
    if !out_h.is_null() {
        unsafe { out_h.write(h) };
    }
}

extern "C" fn input_v25_set_cursor_visible(ctx: usize, visible: bool) {
    unsafe { &*(ctx as *const Services) }
        .input
        .set_cursor_visible(visible);
}

extern "C" fn input_v25_inject_key(ctx: usize, vk: u8, down: bool) -> bool {
    unsafe { &*(ctx as *const Services) }
        .input
        .inject_key(vk, down)
}

extern "C" fn input_v25_pad_vendor(slot: u32) -> u8 {
    input::state().pad_vendor(slot as usize) as u8
}

fn ensure_spatial(services: &Services) -> bool {
    let mut guard = services.spatial.lock().unwrap_or_else(|e| e.into_inner());
    if guard.is_some() {
        return true;
    }
    let Some(driver) = audio::SpatialMixer::spawn_driver(services.open_stream) else {
        return false;
    };
    *guard = Some(driver);
    true
}

unsafe extern "C" fn audio_v25_stream_pause(ctx: usize, handle: u32, paused: bool) -> bool {
    unsafe { &*(ctx as *const Services) }
        .streams
        .pause(handle, paused)
}

unsafe extern "C" fn audio_v25_stream_flush(ctx: usize, handle: u32) -> bool {
    unsafe { &*(ctx as *const Services) }.streams.flush(handle)
}

unsafe extern "C" fn audio_v25_clip_play_file_slot(
    ctx: usize,
    slot: u32,
    path: *const c_char,
    gain: f32,
) -> bool {
    if path.is_null() {
        return false;
    }
    let cstr = unsafe { CStr::from_ptr(path) };
    unsafe { &*(ctx as *const Services) }
        .audio
        .play_file_slot(slot, cstr, gain)
}

unsafe extern "C" fn audio_v25_clip_play_pcm_slot(
    ctx: usize,
    slot: u32,
    rate: u32,
    channels: u16,
    samples: *const f32,
    len: usize,
    gain: f32,
) -> bool {
    if samples.is_null() || len == 0 {
        return false;
    }
    let slice = unsafe { std::slice::from_raw_parts(samples, len) };
    unsafe { &*(ctx as *const Services) }
        .audio
        .play_pcm_slot(slot, rate, channels, slice, gain)
}

unsafe extern "C" fn audio_v25_clip_volume_slot(ctx: usize, slot: u32, gain: f32) {
    unsafe { &*(ctx as *const Services) }
        .audio
        .volume_slot(slot, gain);
}

unsafe extern "C" fn audio_v25_clip_stop_slot(ctx: usize, slot: u32) {
    unsafe { &*(ctx as *const Services) }.audio.stop_slot(slot);
}

unsafe extern "C" fn audio_v25_clip_is_playing_slot(ctx: usize, slot: u32) -> bool {
    unsafe { &*(ctx as *const Services) }
        .audio
        .is_playing_slot(slot)
}

unsafe extern "C" fn audio_v25_spatial_set_listener(
    ctx: usize,
    x: f32,
    y: f32,
    z: f32,
    yaw_rad: f32,
) {
    let services = unsafe { &*(ctx as *const Services) };
    if ensure_spatial(services)
        && let Some(d) = services
            .spatial
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
    {
        d.set_listener(x, y, z, yaw_rad);
    }
}

unsafe extern "C" fn audio_v25_spatial_play_at(
    ctx: usize,
    pcm: *const f32,
    len: usize,
    rate: u32,
    channels: u16,
    x: f32,
    y: f32,
    z: f32,
    near: f32,
    far: f32,
    volume: f32,
) -> u32 {
    if pcm.is_null() || len == 0 {
        return 0;
    }
    let services = unsafe { &*(ctx as *const Services) };
    if !ensure_spatial(services) {
        return 0;
    }
    let slice = unsafe { std::slice::from_raw_parts(pcm, len) };
    services
        .spatial
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map_or(0, |d| d.play_at(slice, rate, channels, x, y, z, near, far, volume))
}

unsafe extern "C" fn audio_v25_spatial_move_voice(
    ctx: usize,
    id: u32,
    x: f32,
    y: f32,
    z: f32,
) -> bool {
    unsafe { &*(ctx as *const Services) }
        .spatial
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|d| d.move_voice(id, x, y, z))
}

unsafe extern "C" fn audio_v25_spatial_set_volume(ctx: usize, id: u32, vol: f32) -> bool {
    unsafe { &*(ctx as *const Services) }
        .spatial
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|d| d.set_voice_volume(id, vol))
}

unsafe extern "C" fn audio_v25_spatial_set_filter(ctx: usize, id: u32, cutoff_hz: f32) -> bool {
    unsafe { &*(ctx as *const Services) }
        .spatial
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|d| d.set_voice_filter(id, cutoff_hz))
}

unsafe extern "C" fn audio_v25_spatial_stop_voice(ctx: usize, id: u32) -> bool {
    unsafe { &*(ctx as *const Services) }
        .spatial
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|d| d.stop_voice(id))
}

unsafe extern "C" fn audio_v25_spatial_is_playing(ctx: usize, id: u32) -> bool {
    unsafe { &*(ctx as *const Services) }
        .spatial
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|d| d.is_voice_playing(id))
}

unsafe extern "C" fn draw2d_v25_notify_for(
    ctx: usize,
    ptr: *const u8,
    len: usize,
    duration_ms: u32,
) {
    if ptr.is_null() || len == 0 || len > 1024 {
        return;
    }
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    if let Ok(text) = std::str::from_utf8(bytes) {
        unsafe { &*(ctx as *const Services) }
            .draw2d
            .notify_for(text, duration_ms);
    }
}

unsafe extern "C" fn draw2d_v25_create_texture_memory(
    ctx: usize,
    ptr: *const u8,
    len: usize,
) -> i32 {
    if ptr.is_null() || len == 0 || len > (16 << 20) {
        return -1;
    }
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    unsafe { &*(ctx as *const Services) }
        .draw2d
        .create_texture_memory(bytes)
}

unsafe extern "C" fn draw2d_v25_release_texture(ctx: usize, id: i32) -> bool {
    unsafe { &*(ctx as *const Services) }
        .draw2d
        .release_texture(id)
}

unsafe extern "C" fn draw2d_v25_draw_image_add(
    ctx: usize,
    id: i32,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    rgba_overdrive: u32,
) {
    unsafe { &*(ctx as *const Services) }
        .draw2d
        .draw_image_add(id, x, y, w, h, rgba_overdrive);
}

unsafe extern "C" fn draw2d_v25_line(
    ctx: usize,
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    thickness: f32,
    rgba: u32,
) {
    unsafe { &*(ctx as *const Services) }
        .draw2d
        .line(x1, y1, x2, y2, thickness, rgba);
}

unsafe extern "C" fn draw2d_v25_circle(ctx: usize, cx: f32, cy: f32, r: f32, rgba: u32) {
    unsafe { &*(ctx as *const Services) }
        .draw2d
        .circle(cx, cy, r, rgba);
}

extern "C" fn world_ext_register_script_start(
    _cb: session::ScriptStartFilterFn,
    _user: usize,
) -> u64 {
    0
}

extern "C" fn world_ext_unregister_script_start(_handle: u64) -> bool {
    false
}

extern "C" fn world_ext_set_bare_content(_ctx: usize, _enabled: bool) {}

unsafe extern "C" fn world_ext_register_command(
    _name: *const u8,
    _len: usize,
    _cb: session::CommandFn,
    _user: usize,
) -> u64 {
    0
}

extern "C" fn world_ext_unregister_command(_handle: u64) -> bool {
    false
}

extern "C" fn world_ext_register_farewell(cb: session::FarewellFn, user: usize) -> u64 {
    world_hooks::register_farewell(cb, user)
}

extern "C" fn world_ext_unregister_farewell(handle: u64) -> bool {
    world_hooks::unregister_farewell(handle)
}

unsafe extern "C" fn world_ext_world_get_all(
    _kind: u32,
    _out: *mut [u64; 2],
    _max_out: usize,
) -> usize {
    0
}

extern "C" fn world_ext_entity_ptr(_lo: u64, _hi: u64) -> usize {
    0
}

unsafe extern "C" fn world_ext_vfs_register_override(
    path_suffix: *const u8,
    path_len: usize,
    file_offset: u64,
    data: *const u8,
    data_len: usize,
) -> u64 {
    if path_suffix.is_null()
        || path_len == 0
        || path_len > 1024
        || data.is_null()
        || data_len == 0
        || data_len > (64 << 20)
    {
        return 0;
    }
    let Some(mods) = MODS.get() else {
        return 0;
    };
    let path_bytes = unsafe { std::slice::from_raw_parts(path_suffix, path_len) };
    let Ok(suffix) = std::str::from_utf8(path_bytes) else {
        return 0;
    };
    let payload = unsafe { std::slice::from_raw_parts(data, data_len) }.to_vec();
    (mods.register_vfs_override)(suffix, file_offset, payload)
}

extern "C" fn world_ext_vfs_unregister_override(handle: u64) -> bool {
    let Some(mods) = MODS.get() else {
        return false;
    };
    (mods.unregister_vfs_override)(handle)
}

extern "C" fn world_ext_register_pre_upscale(cb: session::PreUpscaleHookFn, user: usize) -> u64 {
    let Some(mods) = MODS.get() else {
        return 0;
    };
    (mods.register_pre_upscale)(cb, user)
}

extern "C" fn world_ext_unregister_pre_upscale(handle: u64) -> bool {
    let Some(mods) = MODS.get() else {
        return false;
    };
    (mods.unregister_pre_upscale)(handle)
}

/// The folder the host gives the library at `path` (the name it loads under) in the mods folder
/// `root`: `.data/<package folder>` for a packaged library, else `.data/<file stem>`.
pub fn data_dir(root: &Path, path: &Path) -> Option<PathBuf> {
    let vise_plugins = root.join("vise/plugins");
    let id = match path.parent() {
        Some(parent) if parent != root && parent != vise_plugins => parent.file_name()?,
        _ => path.file_stem()?,
    };
    Some(root.join(".data").join(id))
}

fn mod_data_dir(root: &Path, path: &Path) -> Result<CString> {
    let data_root = root.join(".data");
    let dir = data_dir(root, path).context("mod library has no folder or file name")?;
    for candidate in [&data_root, &dir] {
        if !candidate.try_exists()? {
            std::fs::create_dir(candidate)?;
        }
        ensure!(
            candidate.symlink_metadata()?.is_dir(),
            "expected a local directory at {}",
            candidate.display()
        );
    }
    let canonical = dir.canonicalize()?;
    Ok(CString::new(canonical.as_os_str().as_bytes())?)
}

#[allow(clippy::too_many_arguments)]
unsafe fn open(
    root: &Path,
    path: &Path,
    base: usize,
    info: &pengvin_pe::ImageInfo,
    changes: &mut patches::Changes,
    events_bus: &events::Bus,
    bus: &Arc<vise::Bus>,
    draw2d: &Arc<draw2d::Draw2d>,
    audio_host: AudioHost,
) -> Result<Loaded> {
    // SAFETY: dev.mods explicitly opts into running trusted native code, including constructors.
    let library = unsafe { Library::open(Some(path), RTLD_NOW | RTLD_LOCAL) }?;
    // SAFETY: the versioned export fixes the signature and every table layout.
    let v2 = unsafe { library.get::<session::Init>(b"pengvin_mod_v2\0") }
        .ok()
        .map(|f| *f);
    let ini = CString::new(path.with_extension("ini").as_os_str().as_bytes())?;
    let data_dir = mod_data_dir(root, path)?;
    let mod_dir = path.parent().unwrap_or(root).to_path_buf();
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path.with_extension("log"))?;
    let (lines, queue) = mpsc::channel::<String>();
    std::thread::Builder::new()
        .name("mod-log".into())
        .spawn(move || {
            for line in queue {
                if writeln!(file, "{line}").is_err() {
                    break;
                }
            }
        })?;
    // A mod may start its own threads in init. Even if a later mod refuses the launch,
    // neither the library nor its host context can be reclaimed before process exit.
    let services: &'static Services = Box::leak(Box::new(Services {
        library,
        audio: audio::Channel::new(audio_host.play_clip),
        streams: audio::StreamPool::new(audio_host.open_stream),
        open_stream: audio_host.open_stream,
        spatial: Mutex::new(None),
        events: events_bus.client(),
        fibers: vise::fibers::Scheduler::default(),
        input: input::state().client(0),
        draw2d: draw2d.client(root.to_path_buf(), mod_dir),
        data_dir,
        apu_taps: Mutex::default(),
        apu_closed: AtomicBool::new(false),
        register_pcm_tap: audio_host.register_pcm_tap,
        unregister_pcm_tap: audio_host.unregister_pcm_tap,
        lines,
        panel: Mutex::new(None),
    }));
    let services_ctx = std::ptr::from_ref(services) as usize;
    services.input.set_owner_id(services_ctx);
    // SAFETY: the pinned context is shared only through thread-safe handles and locks.
    let host = unsafe {
        Host::new(
            base,
            info.size_of_image,
            info.timestamp,
            services_ctx,
            read,
            log,
            show,
        )
    };
    let mut callbacks = Listeners {
        size: size_of::<Listeners>() as u32,
        ..Listeners::default()
    };
    // SAFETY: only this call borrows changes. A failed init aborts startup before any write.
    let mut install = unsafe {
        Install::with_ex(
            std::ptr::from_mut(changes).cast(),
            patches::stage,
            patches::stage_ex,
        )
    };
    let mut vise = None;
    let mut shvi = None;
    let mut vicehook = None;
    let accepted = if let Some(init) = v2 {
        unsafe { natives::prepare(root, base, info)? };
        let session = session::Session {
            size: size_of::<session::Session>() as u32,
            major: 2,
            minor: 6,
            host,
            resolve: natives::resolve,
            invoke: natives::invoke,
            focus,
            // SAFETY: Services and its channels are pinned for the process.
            audio: unsafe { services.audio.api() },
            data_dir: services.data_dir.as_ptr(),
            events: unsafe { services.events.api() },
            streams: unsafe { services.streams.api() },
            apu: unsafe {
                session::ApuTap::new(services_ctx, register_apu_tap, unregister_apu_tap)
            },
            natives_ext: unsafe {
                session::NativesExt::new(
                    natives::exists_ffi,
                    natives::invoke16,
                    natives::script_thread_ffi,
                )
            },
            fibers: unsafe {
                session::Fibers::new(
                    services_ctx,
                    spawn_fiber,
                    cancel_fiber,
                    vise::fibers::wait_current,
                )
            },
            input_ext: unsafe { services.input.api() },
            draw2d: unsafe {
                session::Draw2d::new(
                    services_ctx,
                    draw2d_rect,
                    draw2d_text,
                    draw2d_create_texture,
                    draw2d_draw_image,
                    draw2d_notify,
                )
            },
            host_ext: session::HostExt {
                write: host_ext_write,
                is_readable: host_ext_is_readable,
                call_win64: host_ext_call_win64,
                find_pattern: host_ext_find_pattern,
                title_tls_block: host_ext_title_tls_block,
                win32_tid: host_ext_win32_tid,
            },
            hooks_ext: session::HooksExt {
                trampoline_for: hooks_ext_trampoline_for,
                alloc_near_stub: hooks_ext_alloc_near_stub,
                runtime_hook: hooks_ext_runtime_hook,
                runtime_unhook: hooks_ext_runtime_unhook,
            },
            input_v25: session::InputV25 {
                ctx: services_ctx,
                block_key: input_v25_block_key,
                subscribe_key_edges_ex: input_v25_subscribe_key_edges_ex,
                set_want_text: input_v25_set_want_text,
                drain_typed: input_v25_drain_typed,
                pointer_abs: input_v25_pointer_abs,
                set_cursor_visible: input_v25_set_cursor_visible,
                inject_key: input_v25_inject_key,
                pad_vendor: input_v25_pad_vendor,
            },
            audio_v25: session::AudioV25 {
                ctx: services_ctx,
                stream_pause: audio_v25_stream_pause,
                stream_flush: audio_v25_stream_flush,
                clip_play_file_slot: audio_v25_clip_play_file_slot,
                clip_play_pcm_slot: audio_v25_clip_play_pcm_slot,
                clip_volume_slot: audio_v25_clip_volume_slot,
                clip_stop_slot: audio_v25_clip_stop_slot,
                clip_is_playing_slot: audio_v25_clip_is_playing_slot,
                spatial_set_listener: audio_v25_spatial_set_listener,
                spatial_play_at: audio_v25_spatial_play_at,
                spatial_move_voice: audio_v25_spatial_move_voice,
                spatial_set_volume: audio_v25_spatial_set_volume,
                spatial_set_filter: audio_v25_spatial_set_filter,
                spatial_stop_voice: audio_v25_spatial_stop_voice,
                spatial_is_playing: audio_v25_spatial_is_playing,
            },
            draw2d_v25: session::Draw2dV25 {
                ctx: services_ctx,
                notify_for: draw2d_v25_notify_for,
                create_texture_memory: draw2d_v25_create_texture_memory,
                release_texture: draw2d_v25_release_texture,
                draw_image_add: draw2d_v25_draw_image_add,
                line: draw2d_v25_line,
                circle: draw2d_v25_circle,
            },
            world_ext: session::WorldExt {
                ctx: services_ctx,
                register_script_start_filter: world_ext_register_script_start,
                unregister_script_start_filter: world_ext_unregister_script_start,
                set_bare_content: world_ext_set_bare_content,
                register_command: world_ext_register_command,
                unregister_command: world_ext_unregister_command,
                register_farewell: world_ext_register_farewell,
                unregister_farewell: world_ext_unregister_farewell,
                world_get_all: world_ext_world_get_all,
                entity_ptr: world_ext_entity_ptr,
                vfs_register_override: world_ext_vfs_register_override,
                vfs_unregister_override: world_ext_vfs_unregister_override,
                register_pre_upscale: world_ext_register_pre_upscale,
                unregister_pre_upscale: world_ext_unregister_pre_upscale,
            },
            file_hooks: session::FileHooks {
                ctx: services_ctx,
                watch: file_hooks::watch,
                unwatch: file_hooks::unwatch,
            },
        };
        unsafe { init(&session, ini.as_ptr(), &mut install, &mut callbacks) }
    } else if let Ok(init) = unsafe { services.library.get::<Init>(b"pengvin_mod_v1\0") } {
        unsafe { init(host, ini.as_ptr(), &mut install, &mut callbacks.input) }
    } else {
        unsafe { natives::prepare(root, base, info)? };
        if let Some(plugin) = unsafe {
            shvi::Plugin::try_start(
                &services.library,
                services.lines.clone(),
                base,
                info,
                services.draw2d.clone(),
                &services.input,
            )?
        } {
            shvi = Some(plugin);
        } else if let Some(plugin) = unsafe {
            vicehook::Plugin::try_start(
                &services.library,
                services.lines.clone(),
                base,
                info,
                services.draw2d.clone(),
                &services.input,
            )?
        } {
            vicehook = Some(plugin);
        } else {
            vise = Some(unsafe {
                vise::Plugin::start_with_info(
                    &services.library,
                    services.lines.clone(),
                    root,
                    base,
                    bus.clone(),
                    info.timestamp,
                    info.size_of_image,
                    services_ctx,
                )?
            });
        }
        true
    };
    ensure!(accepted, "mod refused initialization");
    register_wear_addon_if_present(path, &services.library);
    Ok(Loaded {
        services,
        callbacks,
        vise,
        shvi,
        vicehook,
    })
}

/// # Safety
/// The main image is mapped at base, all built-in hooks are installed, and no title thread
/// can run until this succeeds. The launcher calls this once, serially, and stops on error.
pub unsafe fn load(
    folder: &Path,
    base: usize,
    info: &pengvin_pe::ImageInfo,
    audio_host: AudioHost,
) -> Result<()> {
    ensure!(MODS.get().is_none(), "native mods already loaded");
    let mut changes = patches::Changes::new(base, info.size_of_image);
    let mut loaded = Vec::new();
    let events_bus = events::Bus::default();
    let bus = Arc::new(vise::Bus::with_events(events_bus.clone()));
    let draw2d = Arc::new(draw2d::Draw2d::new());
    configure_host_bridges(&draw2d);
    let paths =
        libraries(folder).with_context(|| format!("reading mods in {}", folder.display()))?;
    let mut record = last_load::Record::new(folder);
    for path in paths {
        record.loaded(&path);
        match unsafe {
            open(
                folder,
                &path,
                base,
                info,
                &mut changes,
                &events_bus,
                &bus,
                &draw2d,
                audio_host,
            )
        } {
            Ok(mod_loaded) => loaded.push(mod_loaded),
            Err(why) => {
                tracing::error!(
                    path = %path.display(),
                    %why,
                    "mods: failed to load native .so mod; skipping"
                );
                record.failed(&path, &why);
            }
        }
    }
    record.write();
    let has_pe = !pe::scan(folder).is_empty();
    let default_draw2d = draw2d.client(folder.to_path_buf(), folder.to_path_buf());
    vicehook::configure_global_defaults(base, info.timestamp, default_draw2d.clone());
    shvi::configure_global_defaults(
        base,
        info.size_of_image as usize,
        info.timestamp,
        default_draw2d,
    );
    if has_pe {
        unsafe { natives::prepare(folder, base, info)? };
    } else if loaded.is_empty() {
        let _ = unsafe { natives::prepare(folder, base, info) };
    }
    let ticking = has_pe
        || loaded.iter().any(|m| {
            m.callbacks.tick.is_some()
                || m.vise.is_some()
                || m.shvi.is_some()
                || m.vicehook.is_some()
                || m.services.fibers.has_fibers()
        });
    if !loaded.is_empty() {
        ACTIVE_MODS.store(true, Ordering::Release);
    }
    if ticking {
        unsafe { crate::script_hook::ensure_mod_tick(base, info)? };
    }
    let reload = loaded.iter().any(|m| m.callbacks.input.reload.is_some());
    // SAFETY: no title thread runs yet and every callback target remains resident.
    unsafe { changes.apply() }?;
    let _ = MODS.set(Active {
        root: folder.to_path_buf(),
        title_info: info.clone(),
        loaded,
        pe_plugins: Mutex::default(),
        bus,
        draw2d,
        base,
        image_size: info.size_of_image,
        clear_pcm_taps: audio_host.clear_pcm_taps,
        register_vfs_override: audio_host.register_vfs_override,
        unregister_vfs_override: audio_host.unregister_vfs_override,
        clear_vfs_overrides: audio_host.clear_vfs_overrides,
        register_pre_upscale: audio_host.register_pre_upscale,
        unregister_pre_upscale: audio_host.unregister_pre_upscale,
        ticking,
        last: Mutex::new(None),
        stopped: AtomicBool::new(false),
        dispatch: RwLock::new(()),
    });
    if reload {
        std::thread::Builder::new()
            .name("mod-config".into())
            .spawn(|| {
                loop {
                    std::thread::sleep(Duration::from_secs(1));
                    if !dispatch(|loaded| {
                        for reload in loaded.iter().filter_map(|m| m.callbacks.input.reload) {
                            reload();
                        }
                        true
                    }) {
                        break;
                    }
                }
            })?;
    }
    Ok(())
}

pub fn panel() -> Option<Arc<hud::Panel>> {
    dispatch(|loaded| {
        loaded.iter().filter(|m| owns_input(m)).find_map(|m| {
            m.services
                .panel
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
        })
    })
}

pub fn has_overlay() -> bool {
    if !is_active() {
        return false;
    }
    let Some(mods) = MODS.get() else {
        return false;
    };
    let _guard = mods.dispatch.read().unwrap_or_else(|e| e.into_inner());
    if mods.stopped.load(Ordering::Acquire) {
        return false;
    }
    mods.draw2d.has_content()
        || mods
            .loaded
            .iter()
            .any(|m| m.vise.is_some() || m.callbacks.overlay.is_some())
        || pe_snapshot(mods).iter().any(|slot| slot.vise.is_some())
}

fn spawn_pe_log(real_path: &Path) -> mpsc::Sender<String> {
    let (lines, queue) = mpsc::channel::<String>();
    let log_path = real_path.with_extension("log");
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&log_path) {
        let _ = std::thread::Builder::new()
            .name("mod-pe-log".into())
            .spawn(move || {
                for line in queue {
                    if writeln!(file, "{line}").is_err() {
                        break;
                    }
                }
            });
    }
    lines
}

/// Load drop-in Windows PE32+ (`.dll` cores and `.asi` plugins) from `dev.mods`
/// on a thread with an initialized TEB (title main thread after DLL attach).
pub fn load_pe_mods() {
    let Some(mods) = MODS.get() else { return };
    if mods.stopped.load(Ordering::Acquire) {
        return;
    }
    pe::install_hooks(pe::PePluginHooks {
        on_attached: Arc::new(|base, size, real_path, root| {
            let mods = MODS.get()?;
            let mod_dir = real_path.parent().unwrap_or(root).to_path_buf();
            let draw2d_client = mods.draw2d.client(root.to_path_buf(), mod_dir);
            let input_client = input::state().client(base);
            let lines = spawn_pe_log(real_path);
            let mut vise_plugin = None;
            let mut shvi_plugin = None;
            let mut vh_plugin = None;
            let mut outcome: Option<pe::PeAttachOutcome> = None;
            // The manager recorded the image as loaded; a host init that fails replaces that.
            let mut refused = None;

            // Probe VISE first so dual-export VISE/Luau plugins always bind
            // their VISE init and Luau directory watch before SHVI/ViceHook.
            match unsafe {
                vise::win64::start_win64_pe(
                    base,
                    size,
                    root,
                    real_path,
                    lines.clone(),
                    mods.base,
                    Arc::clone(&mods.bus),
                    mods.title_info.timestamp,
                    mods.image_size,
                    base,
                )
            } {
                Ok(Some(plugin)) => {
                    let has_shutdown = plugin.has_shutdown_export();
                    vise_plugin = Some(plugin);
                    outcome = Some(pe::PeAttachOutcome {
                        label: "vise-win64".to_owned(),
                        has_shutdown,
                    });
                }
                Ok(None) => {}
                Err(why) => {
                    tracing::warn!(
                        path = %real_path.display(),
                        %why,
                        "pe: vise_plugin_init failed"
                    );
                    refused = Some(why);
                }
            }

            if outcome.is_none() {
                match unsafe {
                    shvi::win64::try_start_win64_pe(
                        base,
                        size,
                        lines.clone(),
                        mods.base,
                        &mods.title_info,
                        draw2d_client.clone(),
                        &input_client,
                    )
                } {
                    Ok(Some(plugin)) => {
                        let has_shutdown = plugin.has_shutdown_export();
                        shvi_plugin = Some(plugin);
                        outcome = Some(pe::PeAttachOutcome {
                            label: "shvi-win64".to_owned(),
                            has_shutdown,
                        });
                    }
                    Ok(None) => {}
                    Err(why) => {
                        tracing::warn!(
                            path = %real_path.display(),
                            %why,
                            "pe: shvi_plugin_load failed"
                        );
                        refused = Some(why);
                    }
                }
            }

            if outcome.is_none() {
                match unsafe {
                    vicehook::win64::try_start_win64_pe(
                        base,
                        size,
                        lines,
                        mods.base,
                        &mods.title_info,
                        draw2d_client,
                        &input_client,
                    )
                } {
                    Ok(Some(plugin)) => {
                        let has_shutdown = plugin.has_shutdown_export();
                        vh_plugin = Some(plugin);
                        outcome = Some(pe::PeAttachOutcome {
                            label: "vicehook-win64".to_owned(),
                            has_shutdown,
                        });
                    }
                    Ok(None) => {}
                    Err(why) => {
                        tracing::warn!(
                            path = %real_path.display(),
                            %why,
                            "pe: vicehook_init failed"
                        );
                        refused = Some(why);
                    }
                }
            }

            if let Some(outcome) = outcome {
                ACTIVE_MODS.store(true, Ordering::Release);
                let mut pe_plugins = mods.pe_plugins.lock().unwrap_or_else(|e| e.into_inner());
                pe_plugins.retain(|slot| slot.base != base);
                pe_plugins.push(Arc::new(PeHostSlot {
                    base,
                    focus_id: base,
                    _input: input_client,
                    vise: vise_plugin,
                    shvi: shvi_plugin,
                    vicehook: vh_plugin,
                }));
                Some(outcome)
            } else {
                if let Some(why) = refused {
                    let outcome = Err(format!("{why:#}"));
                    last_load::update(root, LastLoad::now(root, real_path, outcome));
                }
                None
            }
        }),
        on_detaching: Arc::new(|base, size, _real_path| {
            if let Some(mods) = MODS.get() {
                let removed: Vec<Arc<PeHostSlot>> = {
                    let mut pe_plugins = mods.pe_plugins.lock().unwrap_or_else(|e| e.into_inner());
                    let mut out = Vec::new();
                    let mut i = 0;
                    while i < pe_plugins.len() {
                        if pe_plugins[i].base == base {
                            out.push(pe_plugins.remove(i));
                        } else {
                            i += 1;
                        }
                    }
                    out
                };
                for slot in removed {
                    let _ = FOCUS.compare_exchange(
                        slot.focus_id,
                        0,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    );
                    if let Some(plugin) = &slot.vicehook {
                        plugin.shutdown();
                    }
                    if let Some(plugin) = &slot.shvi {
                        plugin.shutdown();
                    }
                    if let Some(plugin) = &slot.vise {
                        plugin.shutdown();
                    }
                }
            }
            vicehook::unregister_module_range(base, size);
            shvi::unregister_module_range(base, size);
            patches::remove_runtime_detours_in_range(base, size);
        }),
        on_post_detach: Arc::new(|base, size| {
            vicehook::unregister_module_range(base, size);
            shvi::unregister_module_range(base, size);
            patches::remove_runtime_detours_in_range(base, size);
        }),
    });
    let count = pe::load_all(&mods.root);
    if count > 0 {
        ACTIVE_MODS.store(true, Ordering::Release);
        tracing::info!(count, root = %mods.root.display(), "pe mods loaded");
    }
}

fn configure_host_bridges(draw2d: &Arc<draw2d::Draw2d>) {
    unsafe fn shvi_game_call(target: usize, _abi_flags: u32, args: &[u64]) -> Result<u64, i32> {
        if args.len() > 8 {
            return Err(shvi::SHVI_E_INVALID_ARG);
        }
        let mut padded = [0_u64; 8];
        padded[..args.len()].copy_from_slice(args);
        unsafe { crate::title_read::call_win64_guarded(target, &padded) }
            .map_err(|_err| shvi::SHVI_E_FAILED)
    }
    unsafe fn shvi_game_hook(module: usize, target: usize, detour: usize) -> Result<usize, i32> {
        patches::install_runtime_detour_owned(module, target, detour, None)
            .map(|d| d.trampoline)
            .map_err(|_err| shvi::SHVI_E_FAILED)
    }
    unsafe fn shvi_game_unhook(target: usize) -> Result<(), i32> {
        if patches::remove_runtime_detour(target) {
            Ok(())
        } else {
            Err(shvi::SHVI_E_FAILED)
        }
    }
    fn shvi_notify_for(client: &draw2d::Client, text: &str, duration: Duration) {
        let ms = duration.as_millis().min(u32::MAX as u128) as u32;
        client.notify_for(text, ms);
    }
    shvi::configure_host_callbacks(|cb| {
        cb.game_call = Some(shvi_game_call);
        cb.game_hook = Some(shvi_game_hook);
        cb.game_unhook = Some(shvi_game_unhook);
        cb.notify_for = Some(shvi_notify_for);
    });

    fn vh_native_count() -> u32 {
        natives::count().min(u32::MAX as usize) as u32
    }
    vicehook::configure_host_callbacks(|cb| {
        cb.native_call16 = Some(natives::call16);
        cb.native_exists = Some(natives::exists);
        cb.native_count = Some(vh_native_count);
    });

    let draw2d_hint = Arc::clone(draw2d);
    vise::pseudo_natives::global().register_hint_callback(Some(Arc::new(move |rec| {
        let ms = if rec.duration_secs.is_finite() && rec.duration_secs > 0.0 {
            (rec.duration_secs * 1000.0).round() as u32
        } else {
            0
        };
        draw2d_hint.notify_for(&rec.formatted, ms);
    })));
}

pub fn overlay(surface: &hud::Overlay) {
    let Some(mods) = MODS.get() else { return };
    let _guard = mods.dispatch.read().unwrap_or_else(|e| e.into_inner());
    if mods.stopped.load(Ordering::Acquire) {
        return;
    }
    for m in &mods.loaded {
        if let Some(plugin) = &m.vise {
            plugin.draw(surface);
        }
        if let Some(draw) = m.callbacks.overlay {
            draw(surface);
        }
    }
    for slot in pe_snapshot(mods) {
        if let Some(plugin) = &slot.vise {
            plugin.draw(surface);
        }
    }
    let has_v25 = surface.size as usize >= size_of::<hud::Overlay>();
    if has_v25 {
        let mut release_file = |path: &str| {
            unsafe { (surface.image_release)(surface.ctx, hud::Utf8::new(path)) };
        };
        let mut release_memory = |key: u64| {
            unsafe { (surface.image_release_memory)(surface.ctx, key) };
        };
        let mut image_add = |path: &str, x: f32, y: f32, w: f32, h: f32, c: [f32; 4]| {
            unsafe {
                (surface.image_add)(
                    surface.ctx,
                    hud::Utf8::new(path),
                    x,
                    y,
                    w,
                    h,
                    c[0],
                    c[1],
                    c[2],
                    c[3],
                )
            };
        };
        let mut image_memory =
            |key: u64, bytes: &[u8], x: f32, y: f32, w: f32, h: f32, c: [f32; 4]| {
                let drawn = unsafe {
                    (surface.image_draw_memory)(
                        surface.ctx,
                        key,
                        x,
                        y,
                        w,
                        h,
                        c[0],
                        c[1],
                        c[2],
                        c[3],
                        0,
                    ) != 0
                };
                if !drawn
                    && unsafe {
                        (surface.image_load_memory)(
                            surface.ctx,
                            key,
                            bytes.as_ptr(),
                            bytes.len(),
                            std::ptr::null_mut(),
                            std::ptr::null_mut(),
                        ) != 0
                    }
                {
                    unsafe {
                        (surface.image_draw_memory)(
                            surface.ctx,
                            key,
                            x,
                            y,
                            w,
                            h,
                            c[0],
                            c[1],
                            c[2],
                            c[3],
                            0,
                        )
                    };
                }
            };
        let mut image_memory_add =
            |key: u64, bytes: &[u8], x: f32, y: f32, w: f32, h: f32, c: [f32; 4]| {
                let drawn = unsafe {
                    (surface.image_draw_memory)(
                        surface.ctx,
                        key,
                        x,
                        y,
                        w,
                        h,
                        c[0],
                        c[1],
                        c[2],
                        c[3],
                        1,
                    ) != 0
                };
                if !drawn
                    && unsafe {
                        (surface.image_load_memory)(
                            surface.ctx,
                            key,
                            bytes.as_ptr(),
                            bytes.len(),
                            std::ptr::null_mut(),
                            std::ptr::null_mut(),
                        ) != 0
                    }
                {
                    unsafe {
                        (surface.image_draw_memory)(
                            surface.ctx,
                            key,
                            x,
                            y,
                            w,
                            h,
                            c[0],
                            c[1],
                            c[2],
                            c[3],
                            1,
                        )
                    };
                }
            };
        let mut circle = |cx: f32, cy: f32, radius: f32, c: [f32; 4]| {
            unsafe {
                (surface.circle)(
                    surface.ctx,
                    cx,
                    cy,
                    radius,
                    c[0],
                    c[1],
                    c[2],
                    c[3],
                    0.0,
                )
            };
        };
        let mut hooks = draw2d::RenderHooks {
            release_file: Some(&mut release_file),
            release_memory: Some(&mut release_memory),
            image_add: Some(&mut image_add),
            image_memory: Some(&mut image_memory),
            image_memory_add: Some(&mut image_memory_add),
            circle: Some(&mut circle),
        };
        mods.draw2d.render_with_hooks(surface, &mut hooks);
    } else {
        mods.draw2d.render(surface);
    }
}

pub fn set_window_focused(focused: bool) {
    input::state().set_in_view(focused);
}

pub fn set_pad_vendor(slot: usize, vendor: PadVendor) {
    input::state().set_pad_vendor(slot, vendor);
}

pub fn set_pointer_abs(x: f32, y: f32, w: f32, h: f32) {
    input::state().set_pointer_abs(x, y, w, h);
}

pub fn push_typed_char(codepoint: u32) {
    input::state().push_char(codepoint);
}

pub fn drain_injected_keys() -> Vec<(u8, bool)> {
    input::state().drain_injected_keys()
}

pub fn cursor_visible() -> bool {
    input::state().cursor_visible()
}

pub fn pad_snapshot(pad: Option<Pad>) {
    dispatch(|loaded| {
        input::state().feed_pad_edges(pad, FOCUS.load(Ordering::Acquire));
        for m in loaded.iter().filter(|m| owns_input(m)) {
            if let Some(plugin) = &m.vise {
                let _ = plugin.pad(pad);
            }
        }
        if let Some(mods) = MODS.get() {
            for slot in pe_snapshot(mods) {
                if owns_input_id(slot.focus_id)
                    && let Some(plugin) = &slot.vise
                {
                    let _ = plugin.pad(pad);
                }
            }
        }
    });
}

pub fn keys(down: &[u8]) {
    dispatch(|loaded| {
        input::state().feed_keys(down, FOCUS.load(Ordering::Acquire));
        for m in loaded {
            let held = if owns_input(m) { down } else { &[] };
            if let Some(plugin) = &m.vise {
                plugin.keys(held);
            }
            if let Some(keys) = m.callbacks.input.keys {
                // SAFETY: the keys remain valid until the callback returns.
                unsafe { keys(held.as_ptr(), held.len()) };
            }
        }
        if let Some(mods) = MODS.get() {
            for slot in pe_snapshot(mods) {
                let held = if owns_input_id(slot.focus_id) {
                    down
                } else {
                    &[]
                };
                if let Some(plugin) = &slot.vise {
                    plugin.keys(held);
                }
            }
        }
    })
}

pub fn captures(vk: u8) -> bool {
    dispatch(|loaded| {
        input::state().blocks_key(vk)
            || vicehook::captures_any(vk)
            || loaded.iter().filter(|m| owns_input(m)).any(|m| {
                m.vise.as_ref().is_some_and(|p| p.captures(vk))
                    || m.callbacks.input.captures.is_some_and(|c| c(vk))
            })
            || MODS.get().is_some_and(|mods| {
                pe_snapshot(mods)
                    .iter()
                    .filter(|slot| owns_input_id(slot.focus_id))
                    .any(|slot| {
                        slot.vise.as_ref().is_some_and(|p| p.captures(vk))
                    })
            })
    })
}

pub fn pad(buttons: u32, left: f32, right: f32) -> u32 {
    dispatch(|loaded| {
        let mut mask = input::state().blocked_pad_mask();
        for m in loaded.iter().filter(|m| owns_input(m)) {
            if let Some(plugin) = &m.vise {
                mask |= plugin.blocked_pad_mask();
            }
            if let Some(f) = m.callbacks.input.pad {
                mask |= f(buttons, left, right);
            }
        }
        if let Some(mods) = MODS.get() {
            for slot in pe_snapshot(mods) {
                if owns_input_id(slot.focus_id)
                    && let Some(plugin) = &slot.vise
                {
                    mask |= plugin.blocked_pad_mask();
                }
            }
        }
        mask
    })
}

pub fn gamepad(slot: usize, pad: Option<Pad>) -> u32 {
    let mut copy = pad;
    gamepad_mut(slot, &mut copy)
}

pub fn gamepad_mut(slot: usize, pad: &mut Option<Pad>) -> u32 {
    dispatch(|loaded| {
        let mut mask = 0u32;
        for m in loaded.iter().filter(|m| owns_input(m)) {
            if let Some(f) = m.callbacks.gamepad {
                mask |= f(slot as u32, pad.is_some(), pad.unwrap_or_default());
            }
            if let Some(f) = m.callbacks.gamepad_mut {
                let mut state = pad.unwrap_or_default();
                mask |= f(slot as u32, pad.is_some(), &mut state);
                if let Some(dst) = pad.as_mut() {
                    *dst = state;
                }
            }
        }
        mask
    })
}

pub fn mouse_suppressed() -> bool {
    input::state().blocks_mouse()
        || MOUSE_CONSUMED.load(Ordering::Acquire)
        || dispatch(|loaded| {
            loaded
                .iter()
                .filter(|m| owns_input(m))
                .any(|m| m.vise.as_ref().is_some_and(|p| p.blocks_mouse()))
                || MODS.get().is_some_and(|mods| {
                    pe_snapshot(mods)
                        .iter()
                        .filter(|slot| owns_input_id(slot.focus_id))
                        .any(|slot| slot.vise.as_ref().is_some_and(|p| p.blocks_mouse()))
                })
        })
}

fn deliver_mouse<F: FnMut(u8, (i32, i32), i32) -> bool>(
    listeners: impl IntoIterator<Item = F>,
    blocked: bool,
    buttons: u8,
    raw: (i32, i32),
    wheel: i32,
) -> (bool, bool) {
    let mut consumed = false;
    for mut listener in listeners {
        if listener(buttons, raw, wheel) {
            consumed = true;
        }
    }
    (consumed, consumed || blocked)
}

fn dispatch_mouse(
    loaded: &[Loaded],
    blocked: bool,
    buttons: u8,
    raw: (i32, i32),
    wheel: i32,
) -> (bool, bool) {
    deliver_mouse(
        loaded.iter().filter(|m| owns_input(m)).map(|m| {
            let vise = m.vise.as_ref();
            let cb = m.callbacks.mouse;
            move |b, (dx, dy), w| {
                let mut hit = false;
                if vise.is_some_and(|p| p.mouse(b, dx, dy, w)) {
                    hit = true;
                }
                if cb.is_some_and(|mouse| mouse(b, dx, dy, w)) {
                    hit = true;
                }
                hit
            }
        }),
        blocked,
        buttons,
        raw,
        wheel,
    )
}

pub fn mouse(buttons: u8, raw: (i32, i32), wheel: i32) -> bool {
    let blocked = input::state().blocks_mouse();
    let (mut consumed, mut suppress) =
        dispatch(|loaded| dispatch_mouse(loaded, blocked, buttons, raw, wheel));
    if let Some(mods) = MODS.get()
        && !mods.stopped.load(Ordering::Acquire)
    {
        for slot in pe_snapshot(mods) {
            if owns_input_id(slot.focus_id)
                && let Some(plugin) = &slot.vise
                && plugin.mouse(buttons, raw.0, raw.1, wheel)
            {
                consumed = true;
                suppress = true;
            }
        }
    }
    MOUSE_CONSUMED.store(consumed, Ordering::Release);
    suppress || blocked
}

pub fn wheel(notches: i32) -> bool {
    notches != 0
        && dispatch(|loaded| {
            loaded
                .iter()
                .filter(|m| owns_input(m))
                .filter_map(|m| m.callbacks.input.wheel)
                .any(|wheel| wheel(notches))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn discovery_is_ordered_and_does_not_follow_links_or_descend() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        fs::create_dir(dir.join("nested.so")).unwrap();
        for name in [
            "z.so",
            "nested.so/hidden.so",
            "a.so",
            "a.ini",
            "z.so.disabled",
        ] {
            fs::write(dir.join(name), []).unwrap();
        }
        std::os::unix::fs::symlink("a.so", dir.join("alias.so")).unwrap();
        assert_eq!(
            libraries(dir).unwrap(),
            [dir.join("a.so"), dir.join("z.so")]
        );
    }

    #[test]
    fn mouse_block_suppresses_title_without_skipping_mod_listeners() {
        let mut seen = Vec::new();
        let (consumed, suppress) = deliver_mouse(
            [|b, raw, w| {
                seen.push((b, raw, w));
                true
            }],
            true,
            1,
            (12, -7),
            -1,
        );
        assert_eq!(seen, [(1, (12, -7), -1)]);
        assert!((consumed, suppress) == (true, true));

        let mut seen_passive = 0usize;
        let (consumed, suppress) = deliver_mouse(
            [|_, _, _| {
                seen_passive += 1;
                false
            }],
            true,
            0,
            (4, 5),
            0,
        );
        assert_eq!(seen_passive, 1);
        assert_eq!((consumed, suppress), (false, true));

        let (consumed, suppress) = deliver_mouse([|_, _, _| false], false, 0, (1, 1), 0);
        assert_eq!((consumed, suppress), (false, false));
    }
}
