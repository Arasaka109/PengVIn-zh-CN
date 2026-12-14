//! Clean-room ViceHook C ABI (`VH_API`) host table and Linux `.so` plugin adapter.
//! Exposes cooperative script fibers, a 32-arg/16-return thread-local native invoker,
//! keyboard/pad input forwarding with per-key blocking, retained 2D overlay/texture
//! helpers, entity pool queries, and pluggable async spawning seams.
#![allow(dead_code)]

use std::cell::{Cell, UnsafeCell};
use std::collections::HashSet;
use std::ffi::{CStr, c_char, c_void};
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Once, OnceLock, mpsc};

use anyhow::{Context, Result, ensure};
use libloading::os::unix::Library;
use pengvin_mod::session::Pad;

use crate::mods::vise::Handle as FiberHandle;
use crate::mods::vise::fibers::{Scheduler, wait_current};
use crate::mods::{draw2d, input, natives};

#[path = "vicehook_win64.rs"]
pub(super) mod win64;

pub const VH_ABI_MAJOR: u16 = 1;
pub const VH_ABI_MINOR: u16 = 0;
pub const VH_HOOK_VERSION: u32 = ((VH_ABI_MAJOR as u32) << 16) | (VH_ABI_MINOR as u32);

pub const VH_OK: i32 = 0;
pub const VH_E_INVALID_ARG: i32 = -1;
pub const VH_E_NOT_READY: i32 = -2;
pub const VH_E_UNSUPPORTED: i32 = -4;
pub const VH_E_FAILED: i32 = -6;

const MAX_NATIVE_ARGS: usize = 32;
const NATIVE_RESULT_CELLS: usize = 16;
const MAX_WAIT_MS: u32 = 60_000;
const MAX_PRELOAD_TEXTURES: usize = 256;

/// Cooperative script fiber entry point registered via `script_register`.
pub type VhScriptFn = extern "C" fn();

/// Win64 cooperative script fiber entry point registered via `scriptRegister`.
pub type VhScriptFnWin64 = extern "win64" fn();

/// Keyboard edge listener registered via `keyboard_handler_register`.
pub type VhKeyboardFn = extern "C" fn(
    key: u32,
    repeats: u16,
    scan_code: u8,
    is_extended: bool,
    is_with_alt: bool,
    was_down_before: bool,
    is_up_now: bool,
);

/// Win64 keyboard edge listener registered via `keyboardHandlerRegister`.
pub type VhKeyboardFnWin64 = extern "win64" fn(
    key: u32,
    repeats: u16,
    scan_code: u8,
    is_extended: bool,
    is_with_alt: bool,
    was_down_before: bool,
    is_up_now: bool,
);

/// Completion callback for asynchronous entity spawn requests: `(entity_handle, user)`.
pub type VhSpawnCallback = extern "C" fn(entity_handle: i32, user: *mut c_void);

/// Win64 completion callback for asynchronous entity spawn requests: `(entity_handle, user)`.
pub type VhSpawnCallbackWin64 = extern "win64" fn(entity_handle: i32, user: *mut c_void);

/// Linux `.so` ViceHook plugin initialization export (`vicehook_init` / `vh_plugin_init`).
pub type VhInitFn = unsafe extern "C" fn(*const VhHostApi) -> bool;

/// Optional Linux `.so` ViceHook plugin shutdown export (`vicehook_shutdown` / `vh_plugin_shutdown`).
pub type VhShutdownFn = unsafe extern "C" fn();

/// Win64 `.asi` ViceHook plugin initialization export (`vicehook_init` / `vh_plugin_init`).
pub type VhInitFnWin64 = unsafe extern "win64" fn(*const win64::VhHostApiWin64) -> bool;

/// Optional Win64 `.asi` ViceHook plugin shutdown export (`vicehook_shutdown` / `vh_plugin_shutdown`).
pub type VhShutdownFnWin64 = unsafe extern "win64" fn();

/// Host seam for async ped/vehicle/object spawning.
pub type VhSpawnHostFn = unsafe fn(
    model_hash: u64,
    x: f32,
    y: f32,
    z: f32,
    heading: f32,
    callback: Option<VhSpawnCallback>,
    user: *mut c_void,
) -> i32;

/// Host seam for weapon grant requests.
pub type VhGiveWeaponHostFn =
    fn(ped_handle: i32, weapon_hash: u64, ammo: i32, equip_now: bool) -> i32;

/// Host seam for 16-cell native invocation overrides.
pub type VhNativeCall16Fn = unsafe fn(hash: u64, args: &[u64]) -> Option<[u64; 16]>;

/// Pluggable host callbacks connecting ViceHook's C ABI to PengVIn's spawn engine
/// and native registry. Unbound slots return safe defaults / [`VH_E_UNSUPPORTED`].
#[derive(Clone, Copy, Default)]
pub struct VhHostCallbacks {
    pub spawn_ped: Option<VhSpawnHostFn>,
    pub spawn_vehicle: Option<VhSpawnHostFn>,
    pub spawn_object: Option<VhSpawnHostFn>,
    pub give_weapon: Option<VhGiveWeaponHostFn>,
    pub native_call16: Option<VhNativeCall16Fn>,
    pub native_exists: Option<fn(u64) -> bool>,
    pub native_count: Option<fn() -> u32>,
    pub global_ptr: Option<fn(i32) -> *mut u64>,
}

/// Complete 36-function clean-room ViceHook C ABI host dispatch table.
#[repr(C)]
pub struct VhHostApi {
    pub size: u32,
    pub abi_major: u16,
    pub abi_minor: u16,
    // Fiber / lifecycle (3)
    pub script_register: unsafe extern "C" fn(*mut c_void, Option<VhScriptFn>),
    pub script_unregister: unsafe extern "C" fn(*mut c_void),
    pub script_wait: extern "C" fn(u32),
    // Native invoker (5)
    pub native_init: extern "C" fn(u64),
    pub native_push64: extern "C" fn(u64),
    pub native_call: extern "C" fn() -> *mut u64,
    pub native_exists: extern "C" fn(u64) -> bool,
    pub get_native_count: extern "C" fn() -> u32,
    // Input (5)
    pub keyboard_handler_register: unsafe extern "C" fn(Option<VhKeyboardFn>),
    pub keyboard_handler_unregister: unsafe extern "C" fn(Option<VhKeyboardFn>),
    pub block_game_input: extern "C" fn(u32),
    pub block_game_key: extern "C" fn(u32, bool),
    pub get_pad_state: unsafe extern "C" fn(*mut Pad) -> bool,
    // 2D overlay & textures (9)
    pub draw_rect: extern "C" fn(f32, f32, f32, f32, u32),
    pub draw_text: unsafe extern "C" fn(*const c_char, f32, f32, f32, u32, i32),
    pub draw_text_font: unsafe extern "C" fn(*const c_char, f32, f32, f32, u32, i32, i32),
    pub create_texture: unsafe extern "C" fn(*const c_char) -> i32,
    pub draw_image: extern "C" fn(i32, f32, f32, f32, f32, f32),
    pub draw_image_add: extern "C" fn(i32, f32, f32, f32, f32, f32, f32),
    pub preload_textures: unsafe extern "C" fn(*const *const c_char, usize) -> u32,
    pub release_texture: extern "C" fn(i32) -> bool,
    pub show_notification: unsafe extern "C" fn(*const c_char),
    // Async spawning & world (4)
    pub spawn_ped:
        unsafe extern "C" fn(u64, f32, f32, f32, f32, Option<VhSpawnCallback>, *mut c_void) -> i32,
    pub spawn_vehicle:
        unsafe extern "C" fn(u64, f32, f32, f32, f32, Option<VhSpawnCallback>, *mut c_void) -> i32,
    pub spawn_object:
        unsafe extern "C" fn(u64, f32, f32, f32, f32, Option<VhSpawnCallback>, *mut c_void) -> i32,
    pub give_weapon: extern "C" fn(i32, u64, i32, bool) -> i32,
    // World pools & globals (6)
    pub get_global_ptr: extern "C" fn(i32) -> *mut u64,
    pub world_get_all_vehicles: unsafe extern "C" fn(*mut i32, i32) -> i32,
    pub world_get_all_peds: unsafe extern "C" fn(*mut i32, i32) -> i32,
    pub world_get_all_objects: unsafe extern "C" fn(*mut i32, i32) -> i32,
    pub world_get_all_pickups: unsafe extern "C" fn(*mut i32, i32) -> i32,
    pub get_script_handle_base_address: extern "C" fn(i32) -> *mut c_void,
    // Image & logging (4)
    pub get_game_base: extern "C" fn() -> usize,
    pub get_game_version: extern "C" fn() -> u32,
    pub get_hook_version: extern "C" fn() -> u32,
    pub log_line: unsafe extern "C" fn(*const c_char),
}

pub static VH_API: VhHostApi = VhHostApi {
    size: size_of::<VhHostApi>() as u32,
    abi_major: VH_ABI_MAJOR,
    abi_minor: VH_ABI_MINOR,
    script_register: api_script_register,
    script_unregister: api_script_unregister,
    script_wait: api_script_wait,
    native_init: api_native_init,
    native_push64: api_native_push64,
    native_call: api_native_call,
    native_exists: api_native_exists,
    get_native_count: api_get_native_count,
    keyboard_handler_register: api_keyboard_handler_register,
    keyboard_handler_unregister: api_keyboard_handler_unregister,
    block_game_input: api_block_game_input,
    block_game_key: api_block_game_key,
    get_pad_state: api_get_pad_state,
    draw_rect: api_draw_rect,
    draw_text: api_draw_text,
    draw_text_font: api_draw_text_font,
    create_texture: api_create_texture,
    draw_image: api_draw_image,
    draw_image_add: api_draw_image_add,
    preload_textures: api_preload_textures,
    release_texture: api_release_texture,
    show_notification: api_show_notification,
    spawn_ped: api_spawn_ped,
    spawn_vehicle: api_spawn_vehicle,
    spawn_object: api_spawn_object,
    give_weapon: api_give_weapon,
    get_global_ptr: api_get_global_ptr,
    world_get_all_vehicles: api_world_get_all_vehicles,
    world_get_all_peds: api_world_get_all_peds,
    world_get_all_objects: api_world_get_all_objects,
    world_get_all_pickups: api_world_get_all_pickups,
    get_script_handle_base_address: api_get_script_handle_base_address,
    get_game_base: api_get_game_base,
    get_game_version: api_get_game_version,
    get_hook_version: api_get_hook_version,
    log_line: api_log_line,
};

#[repr(C)]
struct NativeCallState {
    hash: u64,
    args: [u64; MAX_NATIVE_ARGS],
    count: usize,
    results: [u64; NATIVE_RESULT_CELLS],
}

#[derive(Clone, Copy, Default)]
struct CallContext {
    plugin_id: usize,
    module: usize,
}

thread_local! {
    static NATIVE_STATE: UnsafeCell<NativeCallState> = const {
        UnsafeCell::new(NativeCallState {
            hash: 0,
            args: [0; MAX_NATIVE_ARGS],
            count: 0,
            results: [0; NATIVE_RESULT_CELLS],
        })
    };
    static CURRENT_CONTEXT: Cell<CallContext> = const {
        Cell::new(CallContext {
            plugin_id: 0,
            module: 0,
        })
    };
    static ACTIVE_HOST: Cell<*const VhHost> = const { Cell::new(std::ptr::null()) };
}

struct ContextGuard {
    prev: CallContext,
}

impl ContextGuard {
    fn enter(ctx: CallContext) -> Self {
        Self {
            prev: CURRENT_CONTEXT.replace(ctx),
        }
    }
}

impl Drop for ContextGuard {
    fn drop(&mut self) {
        CURRENT_CONTEXT.set(self.prev);
    }
}

struct HostBindGuard {
    prev: *const VhHost,
}

impl HostBindGuard {
    fn bind(host: &VhHost) -> Self {
        Self {
            prev: ACTIVE_HOST.replace(std::ptr::from_ref(host)),
        }
    }
}

impl Drop for HostBindGuard {
    fn drop(&mut self) {
        ACTIVE_HOST.set(self.prev);
    }
}

#[derive(Clone, Copy)]
enum ScriptCallback {
    SysV(VhScriptFn),
    Win64(VhScriptFnWin64),
}

impl ScriptCallback {
    fn call(self) {
        match self {
            Self::SysV(f) => f(),
            Self::Win64(f) => f(),
        }
    }

    fn addr(self) -> usize {
        match self {
            Self::SysV(f) => f as *const () as usize,
            Self::Win64(f) => f as *const () as usize,
        }
    }
}

#[derive(Clone, Copy)]
enum KeyboardCallback {
    SysV(VhKeyboardFn),
    Win64(VhKeyboardFnWin64),
}

impl KeyboardCallback {
    #[allow(clippy::too_many_arguments)]
    fn call(
        self,
        key: u32,
        repeats: u16,
        scan_code: u8,
        is_extended: bool,
        is_with_alt: bool,
        was_down_before: bool,
        is_up_now: bool,
    ) {
        match self {
            Self::SysV(f) => f(
                key,
                repeats,
                scan_code,
                is_extended,
                is_with_alt,
                was_down_before,
                is_up_now,
            ),
            Self::Win64(f) => f(
                key,
                repeats,
                scan_code,
                is_extended,
                is_with_alt,
                was_down_before,
                is_up_now,
            ),
        }
    }

    fn addr(self) -> usize {
        match self {
            Self::SysV(f) => f as *const () as usize,
            Self::Win64(f) => f as *const () as usize,
        }
    }
}

#[derive(Clone, Copy)]
enum ShutdownCallback {
    SysV(VhShutdownFn),
    Win64(VhShutdownFnWin64),
}

impl ShutdownCallback {
    unsafe fn call(self) {
        match self {
            Self::SysV(f) => unsafe { f() },
            Self::Win64(f) => unsafe { f() },
        }
    }
}

struct PluginSlot {
    id: usize,
    lines: mpsc::Sender<String>,
    draw2d: draw2d::Client,
    fibers: Arc<Scheduler>,
    shutdown: Option<ShutdownCallback>,
    modules: Vec<usize>,
    blocked_keys: [u64; 4],
}

impl PluginSlot {
    fn owns_module(&self, module: usize) -> bool {
        module != 0 && self.modules.contains(&module)
    }

    fn note_module(&mut self, module: usize) -> bool {
        if module == 0 {
            return false;
        }
        let was_empty = self.modules.is_empty();
        if !self.modules.contains(&module) {
            self.modules.push(module);
        }
        was_empty
    }
}

#[derive(Clone, Copy)]
struct FiberEntry {
    id: usize,
    plugin_id: usize,
    module: usize,
    handle: FiberHandle,
    func: ScriptCallback,
}

#[derive(Clone, Copy)]
struct KeyboardEntry {
    id: usize,
    plugin_id: usize,
    module: usize,
    func: KeyboardCallback,
}

#[derive(Default)]
struct HostState {
    next_id: usize,
    closed: bool,
    plugins: Vec<PluginSlot>,
    fibers: Vec<FiberEntry>,
    keyboards: Vec<KeyboardEntry>,
    live_textures: HashSet<i32>,
    orphan_blocked_keys: [u64; 4],
    callbacks: VhHostCallbacks,
    default_draw2d: Option<draw2d::Client>,
}

impl HostState {
    fn alloc_id(&mut self) -> usize {
        self.next_id = self.next_id.wrapping_add(1).max(1);
        self.next_id
    }

    fn resolve_plugin_id(&self, ctx: CallContext, module: usize) -> usize {
        if ctx.plugin_id != 0 && self.plugins.iter().any(|p| p.id == ctx.plugin_id) {
            return ctx.plugin_id;
        }
        if module != 0
            && let Some(slot) = self.plugins.iter().find(|p| p.owns_module(module))
        {
            return slot.id;
        }
        self.plugins.first().map_or(0, |p| p.id)
    }

    fn scheduler_for(&self, plugin_id: usize) -> Option<Arc<Scheduler>> {
        self.plugins
            .iter()
            .find(|p| p.id == plugin_id)
            .map(|p| Arc::clone(&p.fibers))
    }

    fn log_sender(&self, ctx: CallContext) -> Option<mpsc::Sender<String>> {
        if ctx.plugin_id != 0
            && let Some(slot) = self.plugins.iter().find(|p| p.id == ctx.plugin_id)
        {
            return Some(slot.lines.clone());
        }
        if ctx.module != 0
            && let Some(slot) = self.plugins.iter().find(|p| p.owns_module(ctx.module))
        {
            return Some(slot.lines.clone());
        }
        self.plugins.first().map(|slot| slot.lines.clone())
    }

    fn draw2d_client(&self, ctx: CallContext) -> Option<draw2d::Client> {
        if ctx.plugin_id != 0
            && let Some(slot) = self.plugins.iter().find(|p| p.id == ctx.plugin_id)
        {
            return Some(slot.draw2d.clone());
        }
        if ctx.module != 0
            && let Some(slot) = self.plugins.iter().find(|p| p.owns_module(ctx.module))
        {
            return Some(slot.draw2d.clone());
        }
        self.plugins
            .first()
            .map(|slot| slot.draw2d.clone())
            .or_else(|| self.default_draw2d.clone())
    }
}

enum InputTarget {
    Global,
    Isolated(Box<input::State>),
}

impl InputTarget {
    fn state(&self) -> &input::State {
        match self {
            Self::Global => input::state(),
            Self::Isolated(state) => state,
        }
    }
}

struct VhHost {
    base: AtomicUsize,
    version: AtomicU32,
    blocked_keys: [AtomicU64; 4],
    input_target: InputTarget,
    orphan_fibers: Arc<Scheduler>,
    state: Mutex<HostState>,
}

static HOST: OnceLock<VhHost> = OnceLock::new();

fn global_host() -> &'static VhHost {
    HOST.get_or_init(VhHost::new_global)
}

fn with_current_host<R>(f: impl FnOnce(Option<&VhHost>) -> R) -> R {
    let ptr = ACTIVE_HOST.get();
    if !ptr.is_null() {
        // SAFETY: `ACTIVE_HOST` is bound with `HostBindGuard` for the synchronous scope of a
        // living `VhHost`, and preserved across fiber yields on that same host.
        return f(Some(unsafe { &*ptr }));
    }
    f(HOST.get())
}

fn with_or_init_host<R>(f: impl FnOnce(&VhHost) -> R) -> R {
    let ptr = ACTIVE_HOST.get();
    if !ptr.is_null() {
        // SAFETY: `ACTIVE_HOST` is bound with `HostBindGuard` for the synchronous scope of a
        // living `VhHost`, and preserved across fiber yields on that same host.
        return f(unsafe { &*ptr });
    }
    f(global_host())
}

impl VhHost {
    fn new_global() -> Self {
        Self {
            base: AtomicUsize::new(0),
            version: AtomicU32::new(0),
            blocked_keys: [const { AtomicU64::new(0) }; 4],
            input_target: InputTarget::Global,
            orphan_fibers: Arc::new(Scheduler::default()),
            state: Mutex::new(HostState::default()),
        }
    }

    #[cfg(test)]
    fn new_isolated(base: usize, version: u32) -> Self {
        Self {
            base: AtomicUsize::new(base),
            version: AtomicU32::new(version),
            blocked_keys: [const { AtomicU64::new(0) }; 4],
            input_target: InputTarget::Isolated(Box::default()),
            orphan_fibers: Arc::new(Scheduler::default()),
            state: Mutex::new(HostState::default()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, HostState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn configure_image(&self, base: usize, version: u32) {
        self.base.store(base, Ordering::Release);
        self.version.store(version, Ordering::Release);
    }

    fn reopen_if_empty(&self) {
        let mut state = self.lock();
        if state.plugins.is_empty() && state.closed {
            state.closed = false;
        }
    }

    fn insert_plugin(
        &self,
        lines: mpsc::Sender<String>,
        draw2d: draw2d::Client,
        shutdown: Option<ShutdownCallback>,
    ) -> usize {
        let mut state = self.lock();
        if state.plugins.is_empty() {
            state.closed = false;
        }
        let id = state.alloc_id();
        state.plugins.push(PluginSlot {
            id,
            lines,
            draw2d,
            fibers: Arc::new(Scheduler::default()),
            shutdown,
            modules: Vec::new(),
            blocked_keys: [0; 4],
        });
        id
    }

    fn has_active(&self) -> bool {
        let state = self.lock();
        !state.closed
            && (!state.plugins.is_empty()
                || !state.fibers.is_empty()
                || self.orphan_fibers.has_fibers())
    }

    fn scheduler_for_plugin(&self, state: &HostState, plugin_id: usize) -> Arc<Scheduler> {
        state
            .scheduler_for(plugin_id)
            .unwrap_or_else(|| Arc::clone(&self.orphan_fibers))
    }

    fn sync_blocked_keys(&self, state: &HostState) {
        let mut combined = state.orphan_blocked_keys;
        for plugin in &state.plugins {
            for (dst, &src) in combined.iter_mut().zip(&plugin.blocked_keys) {
                *dst |= src;
            }
        }
        for (slot, val) in self.blocked_keys.iter().zip(combined) {
            slot.store(val, Ordering::Release);
        }
    }

    fn set_key_blocked(&self, vk: u32, blocked: bool) {
        if vk >= 256 {
            return;
        }
        let word = (vk >> 6) as usize;
        let bit = 1_u64 << (vk & 63);
        let ctx = CURRENT_CONTEXT.get();
        let mut state = self.lock();
        let target = if let Some(slot) = state.plugins.iter_mut().find(|p| p.id == ctx.plugin_id) {
            &mut slot.blocked_keys[word]
        } else if ctx.module != 0
            && let Some(slot) = state.plugins.iter_mut().find(|p| p.owns_module(ctx.module))
        {
            &mut slot.blocked_keys[word]
        } else {
            &mut state.orphan_blocked_keys[word]
        };
        if blocked {
            *target |= bit;
        } else {
            *target &= !bit;
        }
        self.sync_blocked_keys(&state);
    }

    fn is_key_blocked(&self, vk: u8) -> bool {
        let word = usize::from(vk >> 6);
        let bit = 1_u64 << (vk & 63);
        (self.blocked_keys[word].load(Ordering::Acquire) & bit) != 0
    }

    fn clear_blocked_keys(&self) {
        let mut state = self.lock();
        state.orphan_blocked_keys = [0; 4];
        for plugin in &mut state.plugins {
            plugin.blocked_keys = [0; 4];
        }
        self.sync_blocked_keys(&state);
    }

    fn register_script(&self, module: usize, func: ScriptCallback) {
        let ctx = CURRENT_CONTEXT.get();
        let (fiber_id, plugin_id, scheduler) = {
            let mut state = self.lock();
            if state.closed {
                return;
            }
            let plugin_id = state.resolve_plugin_id(ctx, module);
            let became_primary = state
                .plugins
                .iter_mut()
                .find(|p| p.id == plugin_id)
                .is_some_and(|slot| slot.note_module(module));
            if became_primary && module != 0 {
                for kbd in &mut state.keyboards {
                    if kbd.plugin_id == plugin_id && kbd.module == 0 {
                        kbd.module = module;
                    }
                }
            }
            let fiber_id = state.alloc_id();
            let scheduler = self.scheduler_for_plugin(&state, plugin_id);
            state.fibers.push(FiberEntry {
                id: fiber_id,
                plugin_id,
                module,
                handle: FiberHandle::default(),
                func,
            });
            (fiber_id, plugin_id, scheduler)
        };

        let mut handle = FiberHandle::default();
        // SAFETY: `handle` is writable local stack storage and `fiber_trampoline` is a valid C ABI entry.
        let rc =
            unsafe { scheduler.register(plugin_id, Some(fiber_trampoline), fiber_id, &mut handle) };
        let mut state = self.lock();
        if rc != 0 || state.closed {
            state.fibers.retain(|f| f.id != fiber_id);
            if rc == 0 {
                drop(state);
                let _ = scheduler.unregister(handle);
            }
            return;
        }
        if let Some(entry) = state.fibers.iter_mut().find(|f| f.id == fiber_id) {
            entry.handle = handle;
        } else {
            drop(state);
            let _ = scheduler.unregister(handle);
        }
    }

    fn unregister_module(&self, module: usize) {
        if module == 0 {
            return;
        }
        let to_cancel: Vec<(Arc<Scheduler>, FiberHandle)> = {
            let mut state = self.lock();
            state.keyboards.retain(|k| k.module != module);
            let mut removed = Vec::new();
            let mut idx = 0;
            while idx < state.fibers.len() {
                if state.fibers[idx].module == module {
                    let entry = state.fibers.remove(idx);
                    if entry.handle.id != 0 {
                        let sched = self.scheduler_for_plugin(&state, entry.plugin_id);
                        removed.push((sched, entry.handle));
                    }
                } else {
                    idx += 1;
                }
            }
            for plugin in &mut state.plugins {
                if plugin.owns_module(module) {
                    plugin.blocked_keys = [0; 4];
                }
            }
            self.sync_blocked_keys(&state);
            removed
        };
        for (sched, handle) in to_cancel {
            let _ = sched.unregister(handle);
        }
    }

    fn unregister_module_range(&self, base: usize, size: usize) {
        if base == 0 {
            return;
        }
        let end = base.saturating_add(size);
        let in_range = |addr: usize| size != 0 && addr >= base && addr < end;
        let to_cancel: Vec<(Arc<Scheduler>, FiberHandle)> = {
            let mut state = self.lock();
            state
                .keyboards
                .retain(|k| k.module != base && !in_range(k.func.addr()));
            let mut removed = Vec::new();
            let mut idx = 0;
            while idx < state.fibers.len() {
                if state.fibers[idx].module == base || in_range(state.fibers[idx].func.addr()) {
                    let entry = state.fibers.remove(idx);
                    if entry.handle.id != 0 {
                        let sched = self.scheduler_for_plugin(&state, entry.plugin_id);
                        removed.push((sched, entry.handle));
                    }
                } else {
                    idx += 1;
                }
            }
            for plugin in &mut state.plugins {
                if plugin.modules.iter().any(|&m| m == base || in_range(m)) {
                    plugin.blocked_keys = [0; 4];
                }
            }
            self.sync_blocked_keys(&state);
            removed
        };
        for (sched, handle) in to_cancel {
            let _ = sched.unregister(handle);
        }
    }

    fn lookup_fiber(&self, fiber_id: usize) -> Option<(CallContext, ScriptCallback)> {
        let state = self.lock();
        state.fibers.iter().find(|f| f.id == fiber_id).map(|f| {
            (
                CallContext {
                    plugin_id: f.plugin_id,
                    module: f.module,
                },
                f.func,
            )
        })
    }

    fn finish_fiber(&self, fiber_id: usize) {
        self.lock().fibers.retain(|f| f.id != fiber_id);
    }

    fn register_keyboard(&self, func: KeyboardCallback) {
        let ctx = CURRENT_CONTEXT.get();
        let mut state = self.lock();
        if state.closed {
            return;
        }
        let plugin_id = state.resolve_plugin_id(ctx, ctx.module);
        let module = if ctx.module != 0 {
            ctx.module
        } else {
            state
                .plugins
                .iter()
                .find(|p| p.id == plugin_id)
                .and_then(|p| p.modules.first().copied())
                .unwrap_or(0)
        };
        let target_addr = func.addr();
        if state
            .keyboards
            .iter()
            .any(|k| k.plugin_id == plugin_id && k.func.addr() == target_addr)
        {
            return;
        }
        let id = state.alloc_id();
        state.keyboards.push(KeyboardEntry {
            id,
            plugin_id,
            module,
            func,
        });
    }

    fn unregister_keyboard(&self, target_addr: usize) {
        let mut state = self.lock();
        state.keyboards.retain(|k| k.func.addr() != target_addr);
    }

    fn dispatch_key(&self, plugin_id: usize, vk: u32, down: bool, modifiers: u32) {
        let ids: Vec<usize> = {
            let state = self.lock();
            if state.closed {
                return;
            }
            state
                .keyboards
                .iter()
                .filter(|k| k.plugin_id == plugin_id || (plugin_id == 0 && k.plugin_id == 0))
                .map(|k| k.id)
                .collect()
        };

        let repeats = u16::from(down);
        let is_with_alt = (modifiers & input::MOD_ALT) != 0;
        let was_down_before = !down;
        let is_up_now = !down;

        for id in ids {
            let entry = {
                let state = self.lock();
                if state.closed {
                    return;
                }
                state.keyboards.iter().find(|k| k.id == id).copied()
            };
            if let Some(entry) = entry {
                let _host_guard = HostBindGuard::bind(self);
                let _ctx_guard = ContextGuard::enter(CallContext {
                    plugin_id: entry.plugin_id,
                    module: entry.module,
                });
                entry.func.call(
                    vk,
                    repeats,
                    0,
                    false,
                    is_with_alt,
                    was_down_before,
                    is_up_now,
                );
            }
        }
    }

    fn tick_plugin(&self, plugin_id: usize, dt: f64) {
        let _host_guard = HostBindGuard::bind(self);
        let (include_orphans, scheduler) = {
            let state = self.lock();
            if state.closed {
                return;
            }
            let is_first = state.plugins.first().is_some_and(|p| p.id == plugin_id);
            (is_first, state.scheduler_for(plugin_id))
        };
        if let Some(sched) = scheduler {
            sched.tick(dt);
        }
        if include_orphans {
            self.orphan_fibers.tick(dt);
        }
    }

    fn tick_all(&self, dt: f64) {
        let _host_guard = HostBindGuard::bind(self);
        let schedulers = {
            let state = self.lock();
            if state.closed {
                return;
            }
            state
                .plugins
                .iter()
                .map(|p| Arc::clone(&p.fibers))
                .collect::<Vec<_>>()
        };
        for sched in schedulers {
            sched.tick(dt);
        }
        self.orphan_fibers.tick(dt);
    }

    fn shutdown_plugin(&self, plugin_id: usize, call_shutdown: bool) {
        let _host_guard = HostBindGuard::bind(self);
        let shutdown = if call_shutdown {
            let mut state = self.lock();
            state
                .plugins
                .iter_mut()
                .find(|p| p.id == plugin_id)
                .and_then(|p| p.shutdown.take())
        } else {
            None
        };

        if let Some(shutdown) = shutdown {
            let _ctx_guard = ContextGuard::enter(CallContext {
                plugin_id,
                module: 0,
            });
            // SAFETY: plugin library stays resident until detach/unmap completes.
            unsafe { shutdown.call() };
        }

        let scheduler = {
            let mut state = self.lock();
            state.keyboards.retain(|k| k.plugin_id != plugin_id);
            state.fibers.retain(|f| f.plugin_id != plugin_id);
            let idx = state.plugins.iter().position(|p| p.id == plugin_id);
            let sched = idx.map(|i| state.plugins.remove(i).fibers);
            self.sync_blocked_keys(&state);
            sched
        };
        if let Some(sched) = scheduler {
            sched.shutdown();
        }
    }

    fn shutdown_all(&self) {
        let _host_guard = HostBindGuard::bind(self);
        let plugin_ids: Vec<usize> = {
            let state = self.lock();
            state.plugins.iter().rev().map(|p| p.id).collect()
        };
        for id in plugin_ids {
            self.shutdown_plugin(id, true);
        }
        {
            let mut state = self.lock();
            state.closed = true;
            state.keyboards.clear();
            state.fibers.clear();
            state.live_textures.clear();
        }
        self.clear_blocked_keys();
        self.orphan_fibers.shutdown();
    }
}

impl Drop for VhHost {
    fn drop(&mut self) {
        self.shutdown_all();
    }
}

extern "C" fn fiber_trampoline(fiber_id: usize) {
    let Some((ctx, func)) = with_current_host(|h| h?.lookup_fiber(fiber_id)) else {
        return;
    };
    {
        let _ctx_guard = ContextGuard::enter(ctx);
        func.call();
    }
    with_current_host(|h| {
        if let Some(host) = h {
            host.finish_fiber(fiber_id);
        }
    });
}

extern "C" fn on_input_key_edge(user: usize, vk: u32, down: bool, modifiers: u32) {
    with_current_host(|h| {
        if let Some(host) = h {
            host.dispatch_key(user, vk, down, modifiers);
        }
    });
}

/// Replaces all pluggable ViceHook host callbacks on the global host.
pub fn set_host_callbacks(callbacks: VhHostCallbacks) {
    global_host().lock().callbacks = callbacks;
}

/// Incrementally updates pluggable ViceHook host callbacks on the global host.
pub fn configure_host_callbacks(f: impl FnOnce(&mut VhHostCallbacks)) {
    let mut state = global_host().lock();
    f(&mut state.callbacks);
}

/// Returns the currently bound global ViceHook host callbacks.
pub fn host_callbacks() -> VhHostCallbacks {
    global_host().lock().callbacks
}

/// Loaded Linux `.so` ViceHook plugin instance.
pub struct Plugin {
    host: &'static VhHost,
    plugin_id: usize,
    closed: Once,
}

impl Plugin {
    /// Probes `library` for `vicehook_init` (or `vh_plugin_init`) and starts the plugin
    /// against the shared ViceHook host when present.
    ///
    /// # Safety
    /// `library` must remain resident for the process lifetime and `base`/`info` must
    /// describe the mapped title image before title threads start.
    pub unsafe fn try_start(
        library: &Library,
        lines: mpsc::Sender<String>,
        base: usize,
        info: &pengvin_pe::ImageInfo,
        draw2d: draw2d::Client,
        input: &input::Client,
    ) -> Result<Option<Self>> {
        // SAFETY: `vicehook_init` / `vh_plugin_init` have fixed C ABI signature `VhInitFn`.
        let init = (unsafe { library.get::<VhInitFn>(b"vicehook_init\0") })
            .ok()
            .map(|s| *s)
            .or_else(|| {
                (unsafe { library.get::<VhInitFn>(b"vh_plugin_init\0") })
                    .ok()
                    .map(|s| *s)
            });
        let Some(init) = init else {
            return Ok(None);
        };
        let shutdown = (unsafe { library.get::<VhShutdownFn>(b"vicehook_shutdown\0") })
            .ok()
            .map(|s| *s)
            .or_else(|| {
                (unsafe { library.get::<VhShutdownFn>(b"vh_plugin_shutdown\0") })
                    .ok()
                    .map(|s| *s)
            });

        let host = global_host();
        host.reopen_if_empty();
        host.configure_image(base, info.timestamp);

        let plugin_id = host.insert_plugin(lines, draw2d, shutdown.map(ShutdownCallback::SysV));
        let input_sub = input.subscribe(on_input_key_edge, plugin_id);

        struct LoadCleanup<'a> {
            host: &'static VhHost,
            input: &'a input::Client,
            input_sub: Option<input::Handle>,
            plugin_id: usize,
            active: bool,
        }

        impl Drop for LoadCleanup<'_> {
            fn drop(&mut self) {
                if self.active {
                    if let Some(sub) = self.input_sub {
                        let _ = self.input.unsubscribe(sub);
                    }
                    self.host.shutdown_plugin(self.plugin_id, false);
                }
            }
        }

        let mut cleanup = LoadCleanup {
            host,
            input,
            input_sub,
            plugin_id,
            active: true,
        };

        let accepted = {
            let _host_guard = HostBindGuard::bind(host);
            let _ctx_guard = ContextGuard::enter(CallContext {
                plugin_id,
                module: 0,
            });
            // SAFETY: `VH_API` is static and valid for the entire process lifetime.
            unsafe { init(&raw const VH_API) }
        };
        ensure!(accepted, "ViceHook plugin initialization returned false");

        cleanup.active = false;
        drop(cleanup);

        Ok(Some(Self {
            host,
            plugin_id,
            closed: Once::new(),
        }))
    }

    /// Starts a plugin known to export `vicehook_init` or `vh_plugin_init`.
    ///
    /// # Safety
    /// Same contract as [`Self::try_start`].
    pub unsafe fn start(
        library: &Library,
        lines: mpsc::Sender<String>,
        base: usize,
        info: &pengvin_pe::ImageInfo,
        draw2d: draw2d::Client,
        input: &input::Client,
    ) -> Result<Self> {
        // SAFETY: forwarded under the caller's contract.
        unsafe { Self::try_start(library, lines, base, info, draw2d, input) }?
            .context("missing vicehook_init export")
    }

    pub fn tick(&self, dt: f64) {
        self.host.tick_plugin(self.plugin_id, dt);
    }

    pub fn captures(&self, vk: u8) -> bool {
        self.host.is_key_blocked(vk)
    }

    pub(super) fn has_shutdown_export(&self) -> bool {
        self.host
            .lock()
            .plugins
            .iter()
            .find(|p| p.id == self.plugin_id)
            .is_some_and(|p| p.shutdown.is_some())
    }

    pub fn shutdown(&self) {
        self.closed.call_once(|| {
            self.host.shutdown_plugin(self.plugin_id, true);
        });
    }
}

impl Drop for Plugin {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub fn has_active() -> bool {
    with_current_host(|h| h.is_some_and(VhHost::has_active))
}

pub(crate) fn configure_global_defaults(base: usize, version: u32, draw2d: draw2d::Client) {
    let host = global_host();
    host.configure_image(base, version);
    let mut state = host.lock();
    state.closed = false;
    state.default_draw2d = Some(draw2d);
}

pub(crate) fn tick_orphans(dt: f64) {
    with_current_host(|h| {
        if let Some(host) = h {
            host.tick_plugin(0, dt);
        }
    });
}

pub fn tick_all(dt: f64) {
    with_current_host(|h| {
        if let Some(host) = h {
            host.tick_all(dt);
        }
    });
}

pub fn captures_any(vk: u8) -> bool {
    with_current_host(|h| h.is_some_and(|host| host.is_key_blocked(vk)))
}

pub fn shutdown_all() {
    with_current_host(|h| {
        if let Some(host) = h {
            host.shutdown_all();
        }
    });
}

/// Drops all scripts and keyboard handlers registered by `module_base` (for clean PE unload).
pub(crate) fn unregister_module(module_base: usize) {
    with_current_host(|h| {
        if let Some(host) = h {
            host.unregister_module(module_base);
        }
    });
}

/// Drops all scripts and keyboard handlers owned by `base` or pointing into `[base, base + size)`.
pub(crate) fn unregister_module_range(base: usize, size: usize) {
    with_current_host(|h| {
        if let Some(host) = h {
            host.unregister_module_range(base, size);
        }
    });
}

// --- FFI callbacks (36 ViceHook host functions) ---

unsafe extern "C" fn api_script_register(module: *mut c_void, func: Option<VhScriptFn>) {
    let Some(func) = func else {
        return;
    };
    with_current_host(|h| {
        if let Some(host) = h {
            host.register_script(module as usize, ScriptCallback::SysV(func));
        }
    });
}

unsafe extern "C" fn api_script_unregister(module: *mut c_void) {
    if module.is_null() {
        return;
    }
    with_current_host(|h| {
        if let Some(host) = h {
            host.unregister_module(module as usize);
        }
    });
}

extern "C" fn api_script_wait(ms: u32) {
    let saved_ctx = CURRENT_CONTEXT.replace(CallContext::default());
    let saved_host = ACTIVE_HOST.get();
    let _ = wait_current(f64::from(ms.min(MAX_WAIT_MS)));
    ACTIVE_HOST.set(saved_host);
    CURRENT_CONTEXT.set(saved_ctx);
}

extern "C" fn api_native_init(hash: u64) {
    NATIVE_STATE.with(|cell| {
        let ptr = cell.get();
        // SAFETY: `NATIVE_STATE` is thread-local and accessed exclusively inside this closure.
        unsafe {
            (*ptr).hash = hash;
            (*ptr).count = 0;
        }
    });
}

extern "C" fn api_native_push64(val: u64) {
    NATIVE_STATE.with(|cell| {
        let ptr = cell.get();
        // SAFETY: `NATIVE_STATE` is thread-local and accessed exclusively inside this closure.
        unsafe {
            let count = (*ptr).count;
            if count < MAX_NATIVE_ARGS {
                (*ptr).args[count] = val;
                (*ptr).count = count + 1;
            }
        }
    });
}

extern "C" fn api_native_call() -> *mut u64 {
    let custom_call = with_current_host(|h| h.and_then(|host| host.lock().callbacks.native_call16));
    NATIVE_STATE.with(|cell| {
        let ptr = cell.get();
        // SAFETY: `NATIVE_STATE` is thread-local. Arguments are copied to the stack before
        // invoking the native handler, and the returned pointer addresses `results` directly
        // through the `UnsafeCell` without an intermediate expiring `&mut`.
        unsafe {
            let hash = (*ptr).hash;
            let count = (*ptr).count.min(MAX_NATIVE_ARGS);
            let mut local_args = [0_u64; MAX_NATIVE_ARGS];
            std::ptr::copy_nonoverlapping(
                (&raw const (*ptr).args).cast::<u64>(),
                local_args.as_mut_ptr(),
                count,
            );
            (*ptr).count = 0;
            let out = match custom_call {
                Some(call_fn) => call_fn(hash, &local_args[..count]),
                None => natives::call16(hash, &local_args[..count]),
            }
            .unwrap_or([0_u64; NATIVE_RESULT_CELLS]);
            (*ptr).results = out;
            (&raw mut (*ptr).results).cast::<u64>()
        }
    })
}

extern "C" fn api_native_exists(hash: u64) -> bool {
    let custom_exists =
        with_current_host(|h| h.and_then(|host| host.lock().callbacks.native_exists));
    match custom_exists {
        Some(exists_fn) => exists_fn(hash),
        None => natives::exists(hash),
    }
}

extern "C" fn api_get_native_count() -> u32 {
    with_current_host(|h| {
        h.and_then(|host| host.lock().callbacks.native_count)
            .map_or(0, |f| f())
    })
}

unsafe extern "C" fn api_keyboard_handler_register(func: Option<VhKeyboardFn>) {
    let Some(func) = func else {
        return;
    };
    with_current_host(|h| {
        if let Some(host) = h {
            host.register_keyboard(KeyboardCallback::SysV(func));
        }
    });
}

unsafe extern "C" fn api_keyboard_handler_unregister(func: Option<VhKeyboardFn>) {
    let Some(func) = func else {
        return;
    };
    with_current_host(|h| {
        if let Some(host) = h {
            host.unregister_keyboard(func as *const () as usize);
        }
    });
}

extern "C" fn api_block_game_input(flags: u32) {
    with_current_host(|h| match h {
        Some(host) => host.input_target.state().block(flags),
        None => input::state().block(flags),
    });
}

extern "C" fn api_block_game_key(vk: u32, blocked: bool) {
    with_current_host(|h| {
        if let Some(host) = h {
            host.set_key_blocked(vk, blocked);
        }
    });
}

unsafe extern "C" fn api_get_pad_state(out: *mut Pad) -> bool {
    if out.is_null() {
        return false;
    }
    let pad = with_current_host(|h| match h {
        Some(host) => host.input_target.state().pad_state(),
        None => input::state().pad_state(),
    });
    let Some(pad) = pad else {
        return false;
    };
    // SAFETY: `out` was checked non-null and points to writable `Pad` storage.
    unsafe { out.write(pad) };
    true
}

extern "C" fn api_draw_rect(x: f32, y: f32, w: f32, h: f32, rgba: u32) {
    let ctx = CURRENT_CONTEXT.get();
    if let Some(client) = with_current_host(|h| h.and_then(|host| host.lock().draw2d_client(ctx))) {
        client.rect(x, y, w, h, rgba);
    }
}

unsafe extern "C" fn api_draw_text(
    utf8: *const c_char,
    x: f32,
    y: f32,
    size: f32,
    rgba: u32,
    align: i32,
) {
    if utf8.is_null() {
        return;
    }
    // SAFETY: caller lends a nul-terminated UTF-8 string for this call.
    let Ok(text) = (unsafe { CStr::from_ptr(utf8) }).to_str() else {
        return;
    };
    let ctx = CURRENT_CONTEXT.get();
    if let Some(client) = with_current_host(|h| h.and_then(|host| host.lock().draw2d_client(ctx))) {
        client.text(x, y, size, rgba, align, text);
    }
}

unsafe extern "C" fn api_draw_text_font(
    utf8: *const c_char,
    x: f32,
    y: f32,
    size: f32,
    rgba: u32,
    align: i32,
    _font_id: i32,
) {
    // SAFETY: forwarded under `api_draw_text`'s C string contract.
    unsafe { api_draw_text(utf8, x, y, size, rgba, align) };
}

unsafe extern "C" fn api_create_texture(utf8_path: *const c_char) -> i32 {
    if utf8_path.is_null() {
        return -1;
    }
    // SAFETY: caller lends a nul-terminated path string for this call.
    let Ok(path) = (unsafe { CStr::from_ptr(utf8_path) }).to_str() else {
        return -1;
    };
    let ctx = CURRENT_CONTEXT.get();
    let Some(client) = with_current_host(|h| h.and_then(|host| host.lock().draw2d_client(ctx)))
    else {
        return -1;
    };
    let id = client.create_texture(path);
    if id > 0 {
        with_current_host(|h| {
            if let Some(host) = h {
                host.lock().live_textures.insert(id);
            }
        });
    }
    id
}

extern "C" fn api_draw_image(tex_id: i32, x: f32, y: f32, w: f32, h: f32, opacity: f32) {
    if tex_id <= 0 {
        return;
    }
    let ctx = CURRENT_CONTEXT.get();
    let client = with_current_host(|h| {
        let host = h?;
        let state = host.lock();
        if !state.live_textures.contains(&tex_id) {
            return None;
        }
        state.draw2d_client(ctx)
    });
    if let Some(client) = client {
        client.draw_image(tex_id, x, y, w, h, opacity);
    }
}

extern "C" fn api_draw_image_add(
    tex_id: i32,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    _rotation: f32,
    opacity: f32,
) {
    api_draw_image(tex_id, x, y, w, h, opacity);
}

unsafe extern "C" fn api_preload_textures(paths: *const *const c_char, count: usize) -> u32 {
    if paths.is_null() || count == 0 {
        return 0;
    }
    let capped = count.min(MAX_PRELOAD_TEXTURES);
    let mut loaded = 0_u32;
    for i in 0..capped {
        // SAFETY: caller lends an array of `count` C string pointers for this call.
        let path_ptr = unsafe { *paths.add(i) };
        if !path_ptr.is_null() && unsafe { api_create_texture(path_ptr) } > 0 {
            loaded = loaded.saturating_add(1);
        }
    }
    loaded
}

extern "C" fn api_release_texture(tex_id: i32) -> bool {
    if tex_id <= 0 {
        return false;
    }
    with_current_host(|h| h.is_some_and(|host| host.lock().live_textures.remove(&tex_id)))
}

unsafe extern "C" fn api_show_notification(utf8: *const c_char) {
    if utf8.is_null() {
        return;
    }
    // SAFETY: caller lends a nul-terminated UTF-8 string for this call.
    let Ok(text) = (unsafe { CStr::from_ptr(utf8) }).to_str() else {
        return;
    };
    let ctx = CURRENT_CONTEXT.get();
    if let Some(client) = with_current_host(|h| h.and_then(|host| host.lock().draw2d_client(ctx))) {
        client.notify(text);
    }
}

unsafe extern "C" fn dispatch_spawn(
    select: impl FnOnce(&VhHostCallbacks) -> Option<VhSpawnHostFn>,
    model_hash: u64,
    x: f32,
    y: f32,
    z: f32,
    heading: f32,
    callback: Option<VhSpawnCallback>,
    user: *mut c_void,
) -> i32 {
    let Some(handler) = with_current_host(|h| h.and_then(|host| select(&host.lock().callbacks)))
    else {
        return VH_E_UNSUPPORTED;
    };
    if model_hash == 0 || !x.is_finite() || !y.is_finite() || !z.is_finite() || !heading.is_finite()
    {
        return VH_E_INVALID_ARG;
    }
    // SAFETY: arguments are validated and forwarded to the bound spawn engine callback.
    unsafe { handler(model_hash, x, y, z, heading, callback, user) }
}

unsafe extern "C" fn api_spawn_ped(
    model_hash: u64,
    x: f32,
    y: f32,
    z: f32,
    heading: f32,
    callback: Option<VhSpawnCallback>,
    user: *mut c_void,
) -> i32 {
    // SAFETY: forwarded under caller's callback/user contract.
    unsafe {
        dispatch_spawn(
            |c| c.spawn_ped,
            model_hash,
            x,
            y,
            z,
            heading,
            callback,
            user,
        )
    }
}

unsafe extern "C" fn api_spawn_vehicle(
    model_hash: u64,
    x: f32,
    y: f32,
    z: f32,
    heading: f32,
    callback: Option<VhSpawnCallback>,
    user: *mut c_void,
) -> i32 {
    // SAFETY: forwarded under caller's callback/user contract.
    unsafe {
        dispatch_spawn(
            |c| c.spawn_vehicle,
            model_hash,
            x,
            y,
            z,
            heading,
            callback,
            user,
        )
    }
}

unsafe extern "C" fn api_spawn_object(
    model_hash: u64,
    x: f32,
    y: f32,
    z: f32,
    heading: f32,
    callback: Option<VhSpawnCallback>,
    user: *mut c_void,
) -> i32 {
    // SAFETY: forwarded under caller's callback/user contract.
    unsafe {
        dispatch_spawn(
            |c| c.spawn_object,
            model_hash,
            x,
            y,
            z,
            heading,
            callback,
            user,
        )
    }
}

extern "C" fn api_give_weapon(
    ped_handle: i32,
    weapon_hash: u64,
    ammo: i32,
    equip_now: bool,
) -> i32 {
    let Some(handler) = with_current_host(|h| h.and_then(|host| host.lock().callbacks.give_weapon))
    else {
        return VH_E_UNSUPPORTED;
    };
    if ped_handle <= 0 || weapon_hash == 0 || ammo < 0 {
        return VH_E_INVALID_ARG;
    }
    handler(ped_handle, weapon_hash, ammo, equip_now)
}

extern "C" fn api_get_global_ptr(index: i32) -> *mut u64 {
    if index < 0 {
        return std::ptr::null_mut();
    }
    with_current_host(|h| {
        h.and_then(|host| host.lock().callbacks.global_ptr)
            .map_or(std::ptr::null_mut(), |f| f(index))
    })
}

unsafe extern "C" fn api_world_get_all_vehicles(_out: *mut i32, _capacity: i32) -> i32 {
    0
}

unsafe extern "C" fn api_world_get_all_peds(_out: *mut i32, _capacity: i32) -> i32 {
    0
}

unsafe extern "C" fn api_world_get_all_objects(_out: *mut i32, _capacity: i32) -> i32 {
    0
}

unsafe extern "C" fn api_world_get_all_pickups(_out: *mut i32, _capacity: i32) -> i32 {
    0
}

extern "C" fn api_get_script_handle_base_address(_handle: i32) -> *mut c_void {
    std::ptr::null_mut()
}

extern "C" fn api_get_game_base() -> usize {
    with_current_host(|h| h.map_or(0, |host| host.base.load(Ordering::Acquire)))
}

extern "C" fn api_get_game_version() -> u32 {
    with_current_host(|h| h.map_or(0, |host| host.version.load(Ordering::Acquire)))
}

extern "C" fn api_get_hook_version() -> u32 {
    VH_HOOK_VERSION
}

unsafe extern "C" fn api_log_line(msg: *const c_char) {
    if msg.is_null() {
        return;
    }
    // SAFETY: caller lends a nul-terminated C string for this call.
    let raw = unsafe { CStr::from_ptr(msg) }.to_string_lossy();
    let trimmed = raw.trim_end_matches(['\r', '\n']);
    let ctx = CURRENT_CONTEXT.get();
    let sender = with_current_host(|h| h.and_then(|host| host.lock().log_sender(ctx)));
    if sender.is_some_and(|tx| tx.send(trimmed.to_owned()).is_ok()) {
        return;
    }
    tracing::info!("{trimmed}");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::mem::offset_of;

    use pengvin_mod::session::{BLOCK_ALL_PAD, BLOCK_KEYBOARD, BLOCK_MOUSE, BLOCK_PAD_NAV};

    #[test]
    fn vh_host_api_pins_36_function_c_abi_layout_and_offsets() {
        assert_eq!(size_of::<VhHostApi>(), 8 + 36 * 8);
        assert_eq!(VH_API.size, 296);
        assert_eq!(VH_API.abi_major, 1);
        assert_eq!(VH_API.abi_minor, 0);
        assert_eq!((VH_API.get_hook_version)(), 0x0001_0000);

        let offsets = [
            ("size", offset_of!(VhHostApi, size), 0),
            ("abi_major", offset_of!(VhHostApi, abi_major), 4),
            ("abi_minor", offset_of!(VhHostApi, abi_minor), 6),
            ("script_register", offset_of!(VhHostApi, script_register), 8),
            (
                "script_unregister",
                offset_of!(VhHostApi, script_unregister),
                16,
            ),
            ("script_wait", offset_of!(VhHostApi, script_wait), 24),
            ("native_init", offset_of!(VhHostApi, native_init), 32),
            ("native_push64", offset_of!(VhHostApi, native_push64), 40),
            ("native_call", offset_of!(VhHostApi, native_call), 48),
            ("native_exists", offset_of!(VhHostApi, native_exists), 56),
            (
                "get_native_count",
                offset_of!(VhHostApi, get_native_count),
                64,
            ),
            (
                "keyboard_handler_register",
                offset_of!(VhHostApi, keyboard_handler_register),
                72,
            ),
            (
                "keyboard_handler_unregister",
                offset_of!(VhHostApi, keyboard_handler_unregister),
                80,
            ),
            (
                "block_game_input",
                offset_of!(VhHostApi, block_game_input),
                88,
            ),
            ("block_game_key", offset_of!(VhHostApi, block_game_key), 96),
            ("get_pad_state", offset_of!(VhHostApi, get_pad_state), 104),
            ("draw_rect", offset_of!(VhHostApi, draw_rect), 112),
            ("draw_text", offset_of!(VhHostApi, draw_text), 120),
            ("draw_text_font", offset_of!(VhHostApi, draw_text_font), 128),
            ("create_texture", offset_of!(VhHostApi, create_texture), 136),
            ("draw_image", offset_of!(VhHostApi, draw_image), 144),
            ("draw_image_add", offset_of!(VhHostApi, draw_image_add), 152),
            (
                "preload_textures",
                offset_of!(VhHostApi, preload_textures),
                160,
            ),
            (
                "release_texture",
                offset_of!(VhHostApi, release_texture),
                168,
            ),
            (
                "show_notification",
                offset_of!(VhHostApi, show_notification),
                176,
            ),
            ("spawn_ped", offset_of!(VhHostApi, spawn_ped), 184),
            ("spawn_vehicle", offset_of!(VhHostApi, spawn_vehicle), 192),
            ("spawn_object", offset_of!(VhHostApi, spawn_object), 200),
            ("give_weapon", offset_of!(VhHostApi, give_weapon), 208),
            ("get_global_ptr", offset_of!(VhHostApi, get_global_ptr), 216),
            (
                "world_get_all_vehicles",
                offset_of!(VhHostApi, world_get_all_vehicles),
                224,
            ),
            (
                "world_get_all_peds",
                offset_of!(VhHostApi, world_get_all_peds),
                232,
            ),
            (
                "world_get_all_objects",
                offset_of!(VhHostApi, world_get_all_objects),
                240,
            ),
            (
                "world_get_all_pickups",
                offset_of!(VhHostApi, world_get_all_pickups),
                248,
            ),
            (
                "get_script_handle_base_address",
                offset_of!(VhHostApi, get_script_handle_base_address),
                256,
            ),
            ("get_game_base", offset_of!(VhHostApi, get_game_base), 264),
            (
                "get_game_version",
                offset_of!(VhHostApi, get_game_version),
                272,
            ),
            (
                "get_hook_version",
                offset_of!(VhHostApi, get_hook_version),
                280,
            ),
            ("log_line", offset_of!(VhHostApi, log_line), 288),
        ];
        for (field, got, want) in offsets {
            assert_eq!(got, want, "offset mismatch on {field}");
        }
    }

    #[test]
    fn thread_local_native_builder_round_trips_16_cells_resets_on_init_and_clamps_32_args() {
        unsafe fn synthetic_native(hash: u64, args: &[u64]) -> Option<[u64; 16]> {
            if hash == 0xDEAD {
                return None;
            }
            let mut out = [0_u64; 16];
            out[0] = hash;
            out[1] = args.len() as u64;
            out[2] = args.first().copied().unwrap_or(0);
            out[3] = args.last().copied().unwrap_or(0);
            for (i, slot) in out.iter_mut().enumerate().skip(4) {
                *slot = (i as u64) * 0x10 + args.iter().copied().sum::<u64>();
            }
            Some(out)
        }
        fn synthetic_exists(hash: u64) -> bool {
            hash == 0xCAFE_0001
        }
        fn synthetic_count() -> u32 {
            4321
        }

        let host = VhHost::new_isolated(0x1_4000_0000, 0x6AF7_83D4);
        host.lock().callbacks = VhHostCallbacks {
            native_call16: Some(synthetic_native),
            native_exists: Some(synthetic_exists),
            native_count: Some(synthetic_count),
            ..VhHostCallbacks::default()
        };
        let _bind = HostBindGuard::bind(&host);

        assert_eq!((VH_API.get_game_base)(), 0x1_4000_0000);
        assert_eq!((VH_API.get_game_version)(), 0x6AF7_83D4);
        assert!((VH_API.native_exists)(0xCAFE_0001));
        assert!(!(VH_API.native_exists)(0xDEAD));
        assert_eq!((VH_API.get_native_count)(), 4321);

        // Push 40 args (> 32): builder must clamp cleanly at 32 and preserve args[0..32].
        (VH_API.native_init)(0xCAFE_0001);
        for i in 0..40_u64 {
            (VH_API.native_push64)(100 + i);
        }
        let res_ptr = (VH_API.native_call)();
        assert!(!res_ptr.is_null());
        // SAFETY: `native_call` returns the thread-local 16-cell result buffer.
        let cells = unsafe { std::slice::from_raw_parts(res_ptr, NATIVE_RESULT_CELLS) };
        let expected_sum: u64 = (100..132).sum();
        assert_eq!(cells[0], 0xCAFE_0001);
        assert_eq!(cells[1], 32);
        assert_eq!(cells[2], 100);
        assert_eq!(cells[3], 131);
        assert_eq!(cells[15], 15 * 0x10 + expected_sum);

        // Stray push before a new `native_init` must be discarded when `native_init` resets count.
        (VH_API.native_push64)(999);
        (VH_API.native_init)(0xCAFE_0002);
        (VH_API.native_push64)(7);
        (VH_API.native_push64)(11);
        let res_ptr2 = (VH_API.native_call)();
        assert_eq!(res_ptr2, res_ptr);
        // SAFETY: same thread-local 16-cell result buffer.
        let cells2 = unsafe { std::slice::from_raw_parts(res_ptr2, NATIVE_RESULT_CELLS) };
        assert_eq!(cells2[0], 0xCAFE_0002);
        assert_eq!(cells2[1], 2);
        assert_eq!(cells2[2], 7);
        assert_eq!(cells2[3], 11);

        // Unmapped native zeroes all 16 result cells.
        (VH_API.native_init)(0xDEAD);
        let res_ptr3 = (VH_API.native_call)();
        // SAFETY: same thread-local 16-cell result buffer.
        let cells3 = unsafe { std::slice::from_raw_parts(res_ptr3, NATIVE_RESULT_CELLS) };
        assert_eq!(cells3, &[0_u64; NATIVE_RESULT_CELLS]);
    }

    #[test]
    fn keyboard_handlers_deduplicate_dispatch_edges_and_unregister_cleanly() {
        thread_local! {
            static EVENTS: RefCell<Vec<(u32, u16, bool, bool, bool)>> = const { RefCell::new(Vec::new()) };
        }
        extern "C" fn on_key(
            key: u32,
            repeats: u16,
            _scan: u8,
            _ext: bool,
            with_alt: bool,
            was_down: bool,
            is_up: bool,
        ) {
            EVENTS.with(|ev| {
                ev.borrow_mut()
                    .push((key, repeats, with_alt, was_down, is_up));
            });
        }

        EVENTS.with(|ev| ev.borrow_mut().clear());
        let dir = tempfile::tempdir().unwrap();
        let draw = Arc::new(draw2d::Draw2d::new());
        let host = VhHost::new_isolated(0x1_4000_0000, 1);
        let _bind = HostBindGuard::bind(&host);
        let (tx, _rx) = mpsc::channel();
        let plugin_id = host.insert_plugin(
            tx,
            draw.client(dir.path().to_path_buf(), dir.path().to_path_buf()),
            None,
        );
        let input_client = host.input_target.state().client(plugin_id);
        let _sub = input_client
            .subscribe(on_input_key_edge, plugin_id)
            .unwrap();

        let _ctx = ContextGuard::enter(CallContext {
            plugin_id,
            module: 0,
        });
        // Registering None is a no-op; registering the same function twice deduplicates.
        unsafe {
            (VH_API.keyboard_handler_register)(None);
            (VH_API.keyboard_handler_register)(Some(on_key));
            (VH_API.keyboard_handler_register)(Some(on_key));
        }

        // Press Alt + F8 (0x77), then release both.
        host.input_target.state().feed_keys(&[0x12, 0x77], 0);
        host.input_target.state().feed_keys(&[], 0);
        EVENTS.with(|ev| {
            let log = ev.borrow();
            assert_eq!(
                *log,
                vec![
                    (0x12, 1, true, false, false),
                    (0x77, 1, true, false, false),
                    (0x12, 0, false, true, true),
                    (0x77, 0, false, true, true),
                ]
            );
        });

        // After unregister, no further edges arrive.
        EVENTS.with(|ev| ev.borrow_mut().clear());
        unsafe {
            (VH_API.keyboard_handler_unregister)(None);
            (VH_API.keyboard_handler_unregister)(Some(on_key));
        }
        host.input_target.state().feed_keys(b"K", 0);
        host.input_target.state().feed_keys(&[], 0);
        EVENTS.with(|ev| assert!(ev.borrow().is_empty()));
    }

    #[test]
    fn block_game_input_block_game_key_pad_state_and_spawn_seams_forward_correctly() {
        let host = VhHost::new_isolated(0x1_4000_0000, 1);
        let _bind = HostBindGuard::bind(&host);

        // `block_game_input` forwards valid masks and respects tick rotation.
        (VH_API.block_game_input)(BLOCK_KEYBOARD | BLOCK_PAD_NAV);
        assert!(host.input_target.state().blocks_keyboard());
        assert!(!host.input_target.state().blocks_mouse());
        assert_eq!(
            host.input_target.state().blocked_pad_mask(),
            input::PAD_NAV_MASK
        );

        (VH_API.block_game_input)(BLOCK_ALL_PAD | BLOCK_MOUSE);
        assert!(host.input_target.state().blocks_mouse());
        assert_eq!(host.input_target.state().blocked_pad_mask(), u32::MAX);

        // `block_game_key` tracks individual VK codes across all 4 bitset words and ignores >= 256.
        let key_cases = [0_u32, 0x1B, 0x41, 0x77, 0xC3, 0xFF];
        for vk in key_cases {
            (VH_API.block_game_key)(vk, true);
            assert!(captures_any(vk as u8), "expected vk {vk:#x} blocked");
            (VH_API.block_game_key)(vk, false);
            assert!(!captures_any(vk as u8), "expected vk {vk:#x} unblocked");
        }
        (VH_API.block_game_key)(256, true);
        (VH_API.block_game_key)(u32::MAX, true);
        assert!(!captures_any(0));

        // `get_pad_state` returns false on null or disconnected pad, true when updated.
        let mut pad = Pad::default();
        assert!(!unsafe { (VH_API.get_pad_state)(std::ptr::null_mut()) });
        assert!(!unsafe { (VH_API.get_pad_state)(&raw mut pad) });
        let sample = Pad {
            buttons: input::A | input::UP,
            left_trigger: 0.8,
            ..Pad::default()
        };
        host.input_target.state().update_pad(Some(sample));
        assert!(unsafe { (VH_API.get_pad_state)(&raw mut pad) });
        assert_eq!(pad, sample);

        // Spawn & weapon seams return VH_E_UNSUPPORTED before binding, and invoke bound callbacks after.
        assert_eq!(
            unsafe { (VH_API.spawn_ped)(0x1234, 1.0, 2.0, 3.0, 90.0, None, std::ptr::null_mut()) },
            VH_E_UNSUPPORTED
        );
        assert_eq!((VH_API.give_weapon)(1, 0x9999, 50, true), VH_E_UNSUPPORTED);

        unsafe fn fake_spawn(
            model: u64,
            _x: f32,
            _y: f32,
            _z: f32,
            _h: f32,
            cb: Option<VhSpawnCallback>,
            user: *mut c_void,
        ) -> i32 {
            let handle = (model & 0xFFFF) as i32;
            if let Some(cb) = cb {
                cb(handle, user);
            }
            handle
        }
        fn fake_give_weapon(ped: i32, weapon: u64, ammo: i32, equip: bool) -> i32 {
            ped + (weapon as i32) + ammo + i32::from(equip)
        }
        extern "C" fn capture_spawn(handle: i32, user: *mut c_void) {
            // SAFETY: `user` points to a stack-local `i32`.
            unsafe { *user.cast::<i32>() = handle };
        }

        host.lock().callbacks.spawn_vehicle = Some(fake_spawn);
        host.lock().callbacks.give_weapon = Some(fake_give_weapon);

        assert_eq!(
            unsafe { (VH_API.spawn_vehicle)(0, 0.0, 0.0, 0.0, 0.0, None, std::ptr::null_mut()) },
            VH_E_INVALID_ARG
        );
        assert_eq!(
            unsafe {
                (VH_API.spawn_vehicle)(0x42, f32::NAN, 0.0, 0.0, 0.0, None, std::ptr::null_mut())
            },
            VH_E_INVALID_ARG
        );

        let mut spawned_handle = 0_i32;
        let rc = unsafe {
            (VH_API.spawn_vehicle)(
                0xBEEF,
                10.0,
                20.0,
                30.0,
                180.0,
                Some(capture_spawn),
                std::ptr::from_mut(&mut spawned_handle).cast(),
            )
        };
        assert_eq!(rc, 0xBEEF);
        assert_eq!(spawned_handle, 0xBEEF);
        assert_eq!((VH_API.give_weapon)(10, 20, 30, true), 61);
        assert_eq!((VH_API.give_weapon)(0, 20, 30, true), VH_E_INVALID_ARG);
    }
}
