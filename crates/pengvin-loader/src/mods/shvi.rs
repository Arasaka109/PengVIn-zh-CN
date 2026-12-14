//! Clean-room ScriptHook-VI (ABI 1.0–1.14) native plugin host backed by cooperative
//! script-thread fibers, verified native dispatch, unified input edges, retained 2D
//! overlay primitives, and guarded title-image scanning.
#![allow(dead_code)]

use std::cell::{Cell, UnsafeCell};
use std::ffi::{CStr, c_char, c_void};
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Once, OnceLock, mpsc};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use libloading::os::unix::Library;
use pengvin_mod::session::{BLOCK_KEYBOARD, BLOCK_PAD_NAV};

use super::vise::Handle as FiberHandle;
use super::vise::fibers::{Scheduler, wait_current};
use super::{draw2d, input, natives};

#[path = "shvi_win64.rs"]
pub(super) mod win64;

pub const SHVI_OK: i32 = 0;
pub const SHVI_E_INVALID_ARG: i32 = -1;
pub const SHVI_E_NOT_READY: i32 = -2;
pub const SHVI_E_BLOCKED: i32 = -3;
pub const SHVI_E_UNSUPPORTED: i32 = -4;
pub const SHVI_E_ABI_MISMATCH: i32 = -5;
pub const SHVI_E_FAILED: i32 = -6;

pub const SHVI_ABI_MAJOR: u16 = 1;
pub const SHVI_ABI_MINOR: u16 = 14;

const INPUT_BLOCK_MASK: u32 = BLOCK_KEYBOARD | BLOCK_PAD_NAV;
const MAX_NATIVE_ARGS: usize = 32;
const MAX_GAME_CALL_ARGS: usize = 16;
const NATIVE_RESULT_CELLS: usize = 16;
const MAX_WAIT_MS: u32 = 60_000;
const MAX_PATTERN_LEN: usize = 256;
const SCAN_CHUNK_BYTES: usize = 64 * 1024;
const SCAN_PAGE_BYTES: usize = 4096;
const DEFAULT_NOTIFY_DURATION_MS: u32 = 5_000;
const MIN_NOTIFY_DURATION_MS: u32 = 250;
const MAX_NOTIFY_DURATION_MS: u32 = 30_000;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EntityRef {
    pub lo: u64,
    pub hi: u64,
}

/// Pluggable host callback for guarded Win64 direct calls (`ABI 1.14 game_call`).
pub type GameCallCallback =
    unsafe fn(target: usize, abi_flags: u32, args: &[u64]) -> Result<u64, i32>;
/// Pluggable host callback for runtime detour installation (`ABI 1.14 game_hook`).
pub type GameHookCallback =
    unsafe fn(module: usize, target: usize, detour: usize) -> Result<usize, i32>;
/// Pluggable host callback for runtime detour removal (`ABI 1.14 game_unhook`).
pub type GameUnhookCallback = unsafe fn(target: usize) -> Result<(), i32>;
/// Pluggable host callback for pinning a script object (`ABI 1.7 script_object_pin`).
pub type ScriptObjectPinCallback = fn(obj: u64) -> Result<u64, i32>;
/// Pluggable host callback for unpinning a script object (`ABI 1.7 script_object_unpin`).
pub type ScriptObjectUnpinCallback = fn(handle: u64) -> Result<(), i32>;
/// Pluggable host callback for ped creation (`ABI 1.12 ped_create`).
pub type PedCreateCallback =
    fn(model_hash: u64, x: f32, y: f32, z: f32, heading: f32, flags: u32) -> Result<EntityRef, i32>;
/// Pluggable host seam for custom-duration 2D notifications (`Draw2d::notify_for`).
pub type NotifyForCallback = fn(&draw2d::Client, &str, Duration);

/// Pluggable host callbacks for runtime detours, guarded calls, object pinning,
/// ped creation, and timed toast notifications. Unbound slots default safely to
/// `SHVI_E_UNSUPPORTED` (or `Draw2d::notify` for `notify_for`).
#[derive(Clone, Copy, Default)]
pub struct HostCallbacks {
    pub game_call: Option<GameCallCallback>,
    pub game_hook: Option<GameHookCallback>,
    pub game_unhook: Option<GameUnhookCallback>,
    pub script_object_pin: Option<ScriptObjectPinCallback>,
    pub script_object_unpin: Option<ScriptObjectUnpinCallback>,
    pub ped_create: Option<PedCreateCallback>,
    pub notify_for: Option<NotifyForCallback>,
}

#[repr(C)]
pub(super) struct PresentInfo {
    pub struct_size: u32,
    pub width: u32,
    pub height: u32,
    pub format: u32,
    pub swap_chain: *mut c_void,
    pub device: *mut c_void,
    pub queue: *mut c_void,
    pub command_list: *mut c_void,
    pub back_buffer_index: u32,
}

pub(super) type ScriptFn = extern "C" fn(*mut c_void);
pub(super) type KeyboardFn = extern "C" fn(u32, i32, *mut c_void);
pub(super) type TickFn = extern "C" fn(*mut c_void);
pub(super) type PresentFn = extern "C" fn(*const PresentInfo, *mut c_void);

pub(super) type ScriptFnWin64 = extern "win64" fn(*mut c_void);
pub(super) type KeyboardFnWin64 = extern "win64" fn(u32, i32, *mut c_void);
pub(super) type TickFnWin64 = extern "win64" fn(*mut c_void);
pub(super) type PresentFnWin64 = extern "win64" fn(*const PresentInfo, *mut c_void);

type LoadFn = unsafe extern "C" fn(*const ShviApi) -> i32;
type UnloadFn = unsafe extern "C" fn(*const ShviApi);
pub(super) type LoadFnWin64 = unsafe extern "win64" fn(*const win64::ShviHostApiWin64) -> i32;
pub(super) type UnloadFnWin64 = unsafe extern "win64" fn(*const win64::ShviHostApiWin64);

#[repr(C)]
pub(super) struct ShviApi {
    pub size: u32,
    pub abi_major: u16,
    pub abi_minor: u16,
    // ABI 1.0
    pub log: unsafe extern "C" fn(*const c_char),
    pub game_name: extern "C" fn() -> *const c_char,
    pub game_build: extern "C" fn() -> u32,
    pub is_blocked: extern "C" fn() -> i32,
    pub script_register: unsafe extern "C" fn(*mut c_void, Option<ScriptFn>, *mut c_void) -> i32,
    pub module_unregister: unsafe extern "C" fn(*mut c_void),
    pub script_wait: extern "C" fn(u32),
    pub native_init: extern "C" fn(u64),
    pub native_push64: extern "C" fn(u64),
    pub native_call: extern "C" fn() -> *mut u64,
    pub global_ptr: extern "C" fn(i32) -> *mut u64,
    pub keyboard_register: unsafe extern "C" fn(Option<KeyboardFn>, *mut c_void) -> i32,
    // ABI 1.1
    pub tick_register: unsafe extern "C" fn(*mut c_void, Option<TickFn>, *mut c_void) -> i32,
    // ABI 1.2
    pub world_get_all: unsafe extern "C" fn(u32, *mut EntityRef, i32) -> i32,
    pub entity_ptr: unsafe extern "C" fn(*const EntityRef) -> *mut c_void,
    // ABI 1.3
    pub static_ptr: extern "C" fn(u32, u32, u32) -> *mut c_void,
    // ABI 1.4
    pub present_register: unsafe extern "C" fn(Option<PresentFn>, *mut c_void) -> i32,
    pub present_unregister: unsafe extern "C" fn(Option<PresentFn>, *mut c_void) -> i32,
    // ABI 1.5
    pub native_exists: extern "C" fn(u64) -> i32,
    // ABI 1.6
    pub script_function_call: unsafe extern "C" fn(u32, u32, *const u64, u32, *mut u64, u32) -> i32,
    // ABI 1.7
    pub script_object_pin: unsafe extern "C" fn(u64, *mut u64) -> i32,
    pub script_object_unpin: extern "C" fn(u64) -> i32,
    // ABI 1.8
    pub hud_subtitle_show: unsafe extern "C" fn(*const c_char, i32) -> i32,
    pub hud_subtitle_clear: extern "C" fn() -> i32,
    pub hud_help_show: unsafe extern "C" fn(*const c_char, i32, *mut u64) -> i32,
    pub hud_help_clear: extern "C" fn(u64) -> i32,
    // ABI 1.9
    pub script_context_enter: extern "C" fn(u32) -> i32,
    pub script_context_leave: extern "C" fn() -> i32,
    pub script_native_task: unsafe extern "C" fn(u64, u64, *const u64, u32, *mut u64) -> i32,
    pub script_task_is_completed: unsafe extern "C" fn(u64, *mut i32) -> i32,
    // ABI 1.10
    pub script_owner_tick: extern "C" fn() -> i32,
    // ABI 1.11
    pub input_block: extern "C" fn(u32) -> i32,
    pub notify: unsafe extern "C" fn(*const c_char, i32) -> i32,
    pub texture_load: unsafe extern "C" fn(*mut c_void, *const c_char, *mut u32) -> i32,
    pub draw_image: extern "C" fn(u32, f32, f32, f32, f32, u32) -> i32,
    // ABI 1.12
    pub ped_create: unsafe extern "C" fn(u64, f32, f32, f32, f32, u32, *mut EntityRef) -> i32,
    // ABI 1.13
    pub game_image: unsafe extern "C" fn(*mut usize) -> *mut c_void,
    // ABI 1.14
    pub game_find: unsafe extern "C" fn(*const c_char, *mut u32) -> *mut c_void,
    pub game_call: unsafe extern "C" fn(*mut c_void, u32, *const u64, u32, *mut u64) -> i32,
    pub game_hook:
        unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, *mut *mut c_void) -> i32,
    pub game_unhook: unsafe extern "C" fn(*mut c_void) -> i32,
}

static API: ShviApi = ShviApi {
    size: size_of::<ShviApi>() as u32,
    abi_major: SHVI_ABI_MAJOR,
    abi_minor: SHVI_ABI_MINOR,
    log: api_log,
    game_name: api_game_name,
    game_build: api_game_build,
    is_blocked: api_is_blocked,
    script_register: api_script_register,
    module_unregister: api_module_unregister,
    script_wait: api_script_wait,
    native_init: api_native_init,
    native_push64: api_native_push64,
    native_call: api_native_call,
    global_ptr: api_global_ptr,
    keyboard_register: api_keyboard_register,
    tick_register: api_tick_register,
    world_get_all: api_world_get_all,
    entity_ptr: api_entity_ptr,
    static_ptr: api_static_ptr,
    present_register: api_present_register,
    present_unregister: api_present_unregister,
    native_exists: api_native_exists,
    script_function_call: api_script_function_call,
    script_object_pin: api_script_object_pin,
    script_object_unpin: api_script_object_unpin,
    hud_subtitle_show: api_hud_subtitle_show,
    hud_subtitle_clear: api_hud_subtitle_clear,
    hud_help_show: api_hud_help_show,
    hud_help_clear: api_hud_help_clear,
    script_context_enter: api_script_context_enter,
    script_context_leave: api_script_context_leave,
    script_native_task: api_script_native_task,
    script_task_is_completed: api_script_task_is_completed,
    script_owner_tick: api_script_owner_tick,
    input_block: api_input_block,
    notify: api_notify,
    texture_load: api_texture_load,
    draw_image: api_draw_image,
    ped_create: api_ped_create,
    game_image: api_game_image,
    game_find: api_game_find,
    game_call: api_game_call,
    game_hook: api_game_hook,
    game_unhook: api_game_unhook,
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
    static ACTIVE_HOST: Cell<*const ShviHost> = const { Cell::new(std::ptr::null()) };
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
    prev: *const ShviHost,
}

impl HostBindGuard {
    fn bind(host: &ShviHost) -> Self {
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
struct UserPtr(*mut c_void);

// SAFETY: opaque C user-data pointers are forwarded verbatim to the foreign plugin's own
// callbacks per the ScriptHook-VI C ABI contract.
unsafe impl Send for UserPtr {}

#[derive(Clone, Copy)]
enum ScriptCallback {
    SysV(ScriptFn),
    Win64(ScriptFnWin64),
}

impl ScriptCallback {
    fn call(self, user: *mut c_void) {
        match self {
            Self::SysV(f) => f(user),
            Self::Win64(f) => f(user),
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
enum TickCallback {
    SysV(TickFn),
    Win64(TickFnWin64),
}

impl TickCallback {
    fn call(self, user: *mut c_void) {
        match self {
            Self::SysV(f) => f(user),
            Self::Win64(f) => f(user),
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
    SysV(KeyboardFn),
    Win64(KeyboardFnWin64),
}

impl KeyboardCallback {
    fn call(self, vk: u32, is_down: i32, user: *mut c_void) {
        match self {
            Self::SysV(f) => f(vk, is_down, user),
            Self::Win64(f) => f(vk, is_down, user),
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
enum UnloadCallback {
    SysV(UnloadFn),
    Win64(UnloadFnWin64),
}

impl UnloadCallback {
    unsafe fn call(self) {
        match self {
            Self::SysV(f) => unsafe { f(&raw const API) },
            Self::Win64(f) => unsafe { f(&raw const win64::SHVI_API_WIN64) },
        }
    }
}

struct PluginSlot {
    id: usize,
    lines: mpsc::Sender<String>,
    draw2d: draw2d::Client,
    fibers: Arc<Scheduler>,
    unload: Option<UnloadCallback>,
    primary_module: Option<usize>,
    extra_modules: Vec<usize>,
}

impl PluginSlot {
    fn owns_module(&self, module: usize) -> bool {
        module != 0 && (self.primary_module == Some(module) || self.extra_modules.contains(&module))
    }

    fn note_module(&mut self, module: usize) -> bool {
        if module == 0 {
            return false;
        }
        if self.primary_module.is_none() {
            self.primary_module = Some(module);
            return true;
        }
        if self.primary_module != Some(module) && !self.extra_modules.contains(&module) {
            self.extra_modules.push(module);
        }
        false
    }
}

#[derive(Clone, Copy)]
struct FiberEntry {
    id: usize,
    plugin_id: usize,
    module: usize,
    handle: FiberHandle,
    func: ScriptCallback,
    user: UserPtr,
}

#[derive(Clone, Copy)]
struct TickEntry {
    id: usize,
    plugin_id: usize,
    module: usize,
    func: TickCallback,
    user: UserPtr,
}

#[derive(Clone, Copy)]
struct KeyboardEntry {
    id: usize,
    plugin_id: usize,
    module: usize,
    func: KeyboardCallback,
    user: UserPtr,
}

#[derive(Default)]
struct HostState {
    next_id: usize,
    closed: bool,
    plugins: Vec<PluginSlot>,
    fibers: Vec<FiberEntry>,
    ticks: Vec<TickEntry>,
    keyboards: Vec<KeyboardEntry>,
    callbacks: HostCallbacks,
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

    fn bind_plugin_module(&mut self, plugin_id: usize, module: usize) {
        if plugin_id == 0 || module == 0 {
            return;
        }
        let became_primary = self
            .plugins
            .iter_mut()
            .find(|p| p.id == plugin_id)
            .is_some_and(|p| p.note_module(module));
        if became_primary {
            for kbd in &mut self.keyboards {
                if kbd.plugin_id == plugin_id && kbd.module == 0 {
                    kbd.module = module;
                }
            }
        }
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

    fn draw2d_client(&self, ctx: CallContext, module: usize) -> Option<draw2d::Client> {
        if ctx.plugin_id != 0
            && let Some(slot) = self.plugins.iter().find(|p| p.id == ctx.plugin_id)
        {
            return Some(slot.draw2d.clone());
        }
        let target_mod = if module != 0 { module } else { ctx.module };
        if target_mod != 0
            && let Some(slot) = self.plugins.iter().find(|p| p.owns_module(target_mod))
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

struct ShviHost {
    base: AtomicUsize,
    image_size: AtomicUsize,
    timestamp: AtomicU32,
    input_target: InputTarget,
    orphan_fibers: Arc<Scheduler>,
    state: Mutex<HostState>,
}

static HOST: OnceLock<ShviHost> = OnceLock::new();

fn global_host() -> &'static ShviHost {
    HOST.get_or_init(ShviHost::new_global)
}

fn with_current_host<R>(f: impl FnOnce(Option<&ShviHost>) -> R) -> R {
    let ptr = ACTIVE_HOST.get();
    if !ptr.is_null() {
        // SAFETY: `ACTIVE_HOST` is bound with `HostBindGuard` for the synchronous scope of a
        // living `ShviHost`, and preserved across fiber stack yields on that same host.
        return f(Some(unsafe { &*ptr }));
    }
    f(HOST.get())
}

fn with_or_init_host<R>(f: impl FnOnce(&ShviHost) -> R) -> R {
    let ptr = ACTIVE_HOST.get();
    if !ptr.is_null() {
        // SAFETY: `ACTIVE_HOST` is bound with `HostBindGuard` for the synchronous scope of a
        // living `ShviHost`, and preserved across fiber stack yields on that same host.
        return f(unsafe { &*ptr });
    }
    f(global_host())
}

impl ShviHost {
    fn new_global() -> Self {
        Self {
            base: AtomicUsize::new(0),
            image_size: AtomicUsize::new(0),
            timestamp: AtomicU32::new(0),
            input_target: InputTarget::Global,
            orphan_fibers: Arc::new(Scheduler::default()),
            state: Mutex::new(HostState::default()),
        }
    }

    #[cfg(test)]
    fn new_isolated(base: usize, image_size: usize, timestamp: u32) -> Self {
        Self {
            base: AtomicUsize::new(base),
            image_size: AtomicUsize::new(image_size),
            timestamp: AtomicU32::new(timestamp),
            input_target: InputTarget::Isolated(Box::default()),
            orphan_fibers: Arc::new(Scheduler::default()),
            state: Mutex::new(HostState::default()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, HostState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn configure_image(&self, base: usize, image_size: usize, timestamp: u32) {
        self.base.store(base, Ordering::Release);
        self.image_size.store(image_size, Ordering::Release);
        self.timestamp.store(timestamp, Ordering::Release);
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
        unload: Option<UnloadCallback>,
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
            unload,
            primary_module: None,
            extra_modules: Vec::new(),
        });
        id
    }

    fn has_active(&self) -> bool {
        let state = self.lock();
        !state.closed
            && (!state.plugins.is_empty()
                || !state.ticks.is_empty()
                || !state.fibers.is_empty()
                || self.orphan_fibers.has_fibers())
    }

    fn scheduler_for_plugin(&self, state: &HostState, plugin_id: usize) -> Arc<Scheduler> {
        state
            .scheduler_for(plugin_id)
            .unwrap_or_else(|| Arc::clone(&self.orphan_fibers))
    }

    fn register_script(&self, module: usize, func: ScriptCallback, user: UserPtr) -> i32 {
        let ctx = CURRENT_CONTEXT.get();
        let (fiber_id, plugin_id, scheduler) = {
            let mut state = self.lock();
            if state.closed {
                return SHVI_E_NOT_READY;
            }
            let plugin_id = state.resolve_plugin_id(ctx, module);
            state.bind_plugin_module(plugin_id, module);
            let fiber_id = state.alloc_id();
            let scheduler = self.scheduler_for_plugin(&state, plugin_id);
            state.fibers.push(FiberEntry {
                id: fiber_id,
                plugin_id,
                module,
                handle: FiberHandle::default(),
                func,
                user,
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
            return SHVI_E_FAILED;
        }
        if let Some(entry) = state.fibers.iter_mut().find(|f| f.id == fiber_id) {
            entry.handle = handle;
            SHVI_OK
        } else {
            drop(state);
            let _ = scheduler.unregister(handle);
            SHVI_OK
        }
    }

    fn lookup_fiber(&self, fiber_id: usize) -> Option<(CallContext, ScriptCallback, UserPtr)> {
        let state = self.lock();
        state.fibers.iter().find(|f| f.id == fiber_id).map(|f| {
            (
                CallContext {
                    plugin_id: f.plugin_id,
                    module: f.module,
                },
                f.func,
                f.user,
            )
        })
    }

    fn finish_fiber(&self, fiber_id: usize) {
        self.lock().fibers.retain(|f| f.id != fiber_id);
    }

    fn register_tick(&self, module: usize, func: TickCallback, user: UserPtr) -> i32 {
        let ctx = CURRENT_CONTEXT.get();
        let mut state = self.lock();
        if state.closed {
            return SHVI_E_NOT_READY;
        }
        let plugin_id = state.resolve_plugin_id(ctx, module);
        state.bind_plugin_module(plugin_id, module);
        let id = state.alloc_id();
        state.ticks.push(TickEntry {
            id,
            plugin_id,
            module,
            func,
            user,
        });
        SHVI_OK
    }

    fn register_keyboard(&self, func: KeyboardCallback, user: UserPtr) -> i32 {
        let ctx = CURRENT_CONTEXT.get();
        let mut state = self.lock();
        if state.closed {
            return SHVI_E_NOT_READY;
        }
        let plugin_id = state.resolve_plugin_id(ctx, ctx.module);
        let module = if ctx.module != 0 {
            ctx.module
        } else {
            state
                .plugins
                .iter()
                .find(|p| p.id == plugin_id)
                .and_then(|p| p.primary_module)
                .unwrap_or(0)
        };
        let id = state.alloc_id();
        state.keyboards.push(KeyboardEntry {
            id,
            plugin_id,
            module,
            func,
            user,
        });
        SHVI_OK
    }

    fn unregister_module(&self, module: usize) {
        if module == 0 {
            return;
        }
        let to_cancel: Vec<(Arc<Scheduler>, FiberHandle)> = {
            let mut state = self.lock();
            state.ticks.retain(|t| t.module != module);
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
                .ticks
                .retain(|t| t.module != base && !in_range(t.func.addr()));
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
            removed
        };

        for (sched, handle) in to_cancel {
            let _ = sched.unregister(handle);
        }
    }

    fn dispatch_key(&self, plugin_id: usize, vk: u32, down: bool) {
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

        let is_down = i32::from(down);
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
                entry.func.call(vk, is_down, entry.user.0);
            }
        }
    }

    fn tick_plugin(&self, plugin_id: usize, dt: f64) {
        let _host_guard = HostBindGuard::bind(self);
        let (tick_ids, include_orphans, scheduler) = {
            let state = self.lock();
            if state.closed {
                return;
            }
            let is_first = state.plugins.first().is_some_and(|p| p.id == plugin_id);
            let ids = state
                .ticks
                .iter()
                .filter(|t| t.plugin_id == plugin_id || (is_first && t.plugin_id == 0))
                .map(|t| t.id)
                .collect::<Vec<_>>();
            let sched = state.scheduler_for(plugin_id);
            (ids, is_first, sched)
        };

        self.run_tick_ids(&tick_ids);
        if let Some(sched) = scheduler {
            sched.tick(dt);
        }
        if include_orphans {
            self.orphan_fibers.tick(dt);
        }
    }

    fn tick_all(&self, dt: f64) {
        let _host_guard = HostBindGuard::bind(self);
        let (tick_ids, schedulers) = {
            let state = self.lock();
            if state.closed {
                return;
            }
            let ids = state.ticks.iter().map(|t| t.id).collect::<Vec<_>>();
            let scheds = state
                .plugins
                .iter()
                .map(|p| Arc::clone(&p.fibers))
                .collect::<Vec<_>>();
            (ids, scheds)
        };

        self.run_tick_ids(&tick_ids);
        for sched in schedulers {
            sched.tick(dt);
        }
        self.orphan_fibers.tick(dt);
    }

    fn run_tick_ids(&self, ids: &[usize]) {
        for &id in ids {
            let entry = {
                let state = self.lock();
                if state.closed {
                    return;
                }
                state.ticks.iter().find(|t| t.id == id).copied()
            };
            if let Some(entry) = entry {
                let _ctx_guard = ContextGuard::enter(CallContext {
                    plugin_id: entry.plugin_id,
                    module: entry.module,
                });
                entry.func.call(entry.user.0);
            }
        }
    }

    fn shutdown_plugin(&self, plugin_id: usize, call_unload: bool) {
        let _host_guard = HostBindGuard::bind(self);
        let unload = if call_unload {
            let mut state = self.lock();
            state
                .plugins
                .iter_mut()
                .find(|p| p.id == plugin_id)
                .and_then(|p| p.unload.take())
        } else {
            None
        };

        if let Some(unload) = unload {
            let _ctx_guard = ContextGuard::enter(CallContext {
                plugin_id,
                module: 0,
            });
            // SAFETY: library remains resident until unload finishes and host table is static.
            unsafe { unload.call() };
        }

        let scheduler = {
            let mut state = self.lock();
            state.ticks.retain(|t| t.plugin_id != plugin_id);
            state.keyboards.retain(|k| k.plugin_id != plugin_id);
            state.fibers.retain(|f| f.plugin_id != plugin_id);
            let idx = state.plugins.iter().position(|p| p.id == plugin_id);
            idx.map(|i| state.plugins.remove(i).fibers)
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
            state.ticks.clear();
            state.keyboards.clear();
            state.fibers.clear();
        }
        self.orphan_fibers.shutdown();
    }
}

impl Drop for ShviHost {
    fn drop(&mut self) {
        self.shutdown_all();
    }
}

extern "C" fn fiber_trampoline(fiber_id: usize) {
    let Some((ctx, func, user)) = with_current_host(|h| h?.lookup_fiber(fiber_id)) else {
        return;
    };
    {
        let _ctx_guard = ContextGuard::enter(ctx);
        func.call(user.0);
    }
    with_current_host(|h| {
        if let Some(host) = h {
            host.finish_fiber(fiber_id);
        }
    });
}

extern "C" fn on_input_key_edge(user: usize, vk: u32, down: bool, _modifiers: u32) {
    with_current_host(|h| {
        if let Some(host) = h {
            host.dispatch_key(user, vk, down);
        }
    });
}

pub(super) struct Plugin {
    host: &'static ShviHost,
    plugin_id: usize,
    closed: Once,
}

impl Plugin {
    /// Probes `library` for `shvi_plugin_load` and starts the plugin against the shared
    /// ScriptHook-VI host when present.
    ///
    /// # Safety
    /// `library` must remain resident for the process lifetime and `base`/`info` must
    /// describe the mapped title image before title threads start.
    pub(super) unsafe fn try_start(
        library: &Library,
        lines: mpsc::Sender<String>,
        base: usize,
        info: &pengvin_pe::ImageInfo,
        draw2d: draw2d::Client,
        input: &input::Client,
    ) -> Result<Option<Self>> {
        // SAFETY: `shvi_plugin_load` and `shvi_plugin_unload` have fixed C ABI signatures.
        let Some(load) = (unsafe { library.get::<LoadFn>(b"shvi_plugin_load\0") })
            .ok()
            .map(|sym| *sym)
        else {
            return Ok(None);
        };
        let unload = (unsafe { library.get::<UnloadFn>(b"shvi_plugin_unload\0") })
            .ok()
            .map(|sym| *sym);

        let host = global_host();
        host.reopen_if_empty();
        host.configure_image(base, info.size_of_image as usize, info.timestamp);

        let plugin_id = host.insert_plugin(lines, draw2d, unload.map(UnloadCallback::SysV));
        let input_sub = input.subscribe(on_input_key_edge, plugin_id);

        struct LoadCleanup<'a> {
            host: &'static ShviHost,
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

        let status = {
            let _host_guard = HostBindGuard::bind(host);
            let _ctx_guard = ContextGuard::enter(CallContext {
                plugin_id,
                module: 0,
            });
            // SAFETY: `API` is static and valid for the entire process lifetime.
            unsafe { load(&raw const API) }
        };
        ensure!(
            status == SHVI_OK,
            "SHVI plugin initialization failed with status {status}"
        );

        cleanup.active = false;
        drop(cleanup);

        Ok(Some(Self {
            host,
            plugin_id,
            closed: Once::new(),
        }))
    }

    /// Starts a plugin known to export `shvi_plugin_load`.
    ///
    /// # Safety
    /// Same contract as [`Self::try_start`].
    pub(super) unsafe fn start(
        library: &Library,
        lines: mpsc::Sender<String>,
        base: usize,
        info: &pengvin_pe::ImageInfo,
        draw2d: draw2d::Client,
        input: &input::Client,
    ) -> Result<Self> {
        // SAFETY: forwarded under the caller's contract.
        unsafe { Self::try_start(library, lines, base, info, draw2d, input) }?
            .context("missing shvi_plugin_load export")
    }

    pub(super) fn tick(&self, dt: f64) {
        self.host.tick_plugin(self.plugin_id, dt);
    }

    pub(super) fn has_shutdown_export(&self) -> bool {
        self.host
            .lock()
            .plugins
            .iter()
            .find(|p| p.id == self.plugin_id)
            .is_some_and(|p| p.unload.is_some())
    }

    pub(super) fn shutdown(&self) {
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

/// Replaces all pluggable SHVI host callbacks on the global host.
pub fn set_host_callbacks(callbacks: HostCallbacks) {
    global_host().lock().callbacks = callbacks;
}

/// Incrementally updates pluggable SHVI host callbacks on the global host.
pub fn configure_host_callbacks(f: impl FnOnce(&mut HostCallbacks)) {
    let mut state = global_host().lock();
    f(&mut state.callbacks);
}

/// Returns the currently bound global SHVI host callbacks.
pub fn host_callbacks() -> HostCallbacks {
    global_host().lock().callbacks
}

/// Normalizes an SHVI `duration_ms` argument (`<= 0` uses the default 5 s toast
/// lifetime; positive values are clamped to `[250 ms, 30_000 ms]`).
pub fn normalize_notify_duration(duration_ms: i32) -> Duration {
    let ms = if duration_ms <= 0 {
        DEFAULT_NOTIFY_DURATION_MS
    } else {
        (duration_ms as u32).clamp(MIN_NOTIFY_DURATION_MS, MAX_NOTIFY_DURATION_MS)
    };
    Duration::from_millis(u64::from(ms))
}

fn map_callback_error(code: i32) -> i32 {
    if code < 0 { code } else { SHVI_E_FAILED }
}

pub(super) fn has_active() -> bool {
    with_current_host(|h| h.is_some_and(ShviHost::has_active))
}

pub(crate) fn configure_global_defaults(
    base: usize,
    image_size: usize,
    timestamp: u32,
    draw2d: draw2d::Client,
) {
    let host = global_host();
    host.configure_image(base, image_size, timestamp);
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

pub(super) fn tick_all(dt: f64) {
    with_current_host(|h| {
        if let Some(host) = h {
            host.tick_all(dt);
        }
    });
}

pub(super) fn shutdown_all() {
    with_current_host(|h| {
        if let Some(host) = h {
            host.shutdown_all();
        }
    });
}

/// Drops all scripts, ticks, and keyboard handlers registered by `module_base` (for PE unload).
pub(crate) fn unregister_module(module_base: usize) {
    with_current_host(|h| {
        if let Some(host) = h {
            host.unregister_module(module_base);
        }
    });
}

/// Drops all scripts, ticks, and keyboard handlers owned by `base` or pointing into `[base, base + size)`.
pub(crate) fn unregister_module_range(base: usize, size: usize) {
    with_current_host(|h| {
        if let Some(host) = h {
            host.unregister_module_range(base, size);
        }
    });
}

struct Pattern {
    bytes: Vec<Option<u8>>,
    anchor_offset: usize,
    anchor_byte: u8,
}

impl Pattern {
    fn len(&self) -> usize {
        self.bytes.len()
    }
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn parse_pattern(raw: &str) -> Option<Pattern> {
    let mut bytes = Vec::new();
    let mut anchor = None;

    for token in raw.split_ascii_whitespace() {
        if bytes.len() >= MAX_PATTERN_LEN {
            return None;
        }
        let parsed = match token.as_bytes() {
            b"?" | b"??" => None,
            [hi, lo] => {
                let value = (hex_nibble(*hi)? << 4) | hex_nibble(*lo)?;
                if anchor.is_none() {
                    anchor = Some((bytes.len(), value));
                }
                Some(value)
            }
            _ => return None,
        };
        bytes.push(parsed);
    }

    let (anchor_offset, anchor_byte) = anchor?;
    Some(Pattern {
        bytes,
        anchor_offset,
        anchor_byte,
    })
}

fn scan_bytes(haystack: &[u8], pattern: &Pattern) -> (Option<usize>, u32) {
    let pat_len = pattern.len();
    if pat_len == 0 || haystack.len() < pat_len {
        return (None, 0);
    }
    let max_start = haystack.len() - pat_len;
    let anchor_off = pattern.anchor_offset;
    let anchor_val = pattern.anchor_byte;
    let pat_bytes = pattern.bytes.as_slice();

    let mut first = None;
    let mut count = 0_u32;
    let mut cursor = 0;

    while cursor <= max_start {
        let search_slice = &haystack[cursor + anchor_off..=max_start + anchor_off];
        let Some(rel) = search_slice.iter().position(|&b| b == anchor_val) else {
            break;
        };
        let start = cursor + rel;
        let candidate = &haystack[start..start + pat_len];
        let matched = pat_bytes
            .iter()
            .zip(candidate)
            .all(|(want, &got)| want.is_none_or(|b| b == got));
        if matched {
            if first.is_none() {
                first = Some(start);
            }
            count = count.saturating_add(1);
        }
        cursor = start + 1;
    }

    (first, count)
}

fn scan_region(
    base: usize,
    image_size: usize,
    pattern: &Pattern,
    mut read_mem: impl FnMut(usize, &mut [u8]) -> bool,
) -> (Option<usize>, u32) {
    let pat_len = pattern.len();
    if base == 0
        || pat_len == 0
        || image_size < pat_len
        || base
            .checked_add(image_size)
            .and_then(|end| end.checked_add(15))
            .is_none()
    {
        return (None, 0);
    }

    let max_carry = pat_len - 1;
    let mut window = vec![0_u8; max_carry + SCAN_CHUNK_BYTES];
    let mut carry_len = 0_usize;
    let mut first_addr = None;
    let mut total_matches = 0_u32;

    let mut feed_contiguous =
        |chunk_addr: usize, len: usize, window: &mut [u8], carry: &mut usize| {
            let total_len = *carry + len;
            let window_addr = chunk_addr - *carry;
            let (chunk_first, chunk_count) = scan_bytes(&window[..total_len], pattern);
            if first_addr.is_none()
                && let Some(off) = chunk_first
            {
                first_addr = Some(window_addr + off);
            }
            total_matches = total_matches.saturating_add(chunk_count);

            let keep = total_len.min(max_carry);
            if keep > 0 {
                window.copy_within(total_len - keep..total_len, 0);
            }
            *carry = keep;
        };

    let mut offset = 0_usize;
    while offset < image_size {
        let chunk_len = (image_size - offset).min(SCAN_CHUNK_BYTES);
        let chunk_addr = base + offset;
        if read_mem(chunk_addr, &mut window[carry_len..carry_len + chunk_len]) {
            feed_contiguous(chunk_addr, chunk_len, &mut window, &mut carry_len);
        } else {
            let mut sub = 0_usize;
            while sub < chunk_len {
                let page_addr = chunk_addr + sub;
                let page_rem = SCAN_PAGE_BYTES - (page_addr & (SCAN_PAGE_BYTES - 1));
                let page_len = (chunk_len - sub).min(page_rem);
                if read_mem(page_addr, &mut window[carry_len..carry_len + page_len]) {
                    feed_contiguous(page_addr, page_len, &mut window, &mut carry_len);
                } else {
                    carry_len = 0;
                }
                sub += page_len;
            }
        }
        offset += chunk_len;
    }

    (first_addr, total_matches)
}

// --- FFI callbacks ---

unsafe extern "C" fn api_log(msg: *const c_char) {
    if msg.is_null() {
        return;
    }
    // SAFETY: caller lends a nul-terminated C string for the duration of `log`.
    let raw = unsafe { CStr::from_ptr(msg) }.to_string_lossy();
    let trimmed = raw.trim_end_matches(['\r', '\n']);
    let ctx = CURRENT_CONTEXT.get();
    let sender = with_current_host(|h| h.and_then(|host| host.lock().log_sender(ctx)));
    if sender.is_some_and(|tx| tx.send(trimmed.to_owned()).is_ok()) {
        return;
    }
    tracing::info!("{trimmed}");
}

extern "C" fn api_game_name() -> *const c_char {
    c"the title".as_ptr()
}

extern "C" fn api_game_build() -> u32 {
    with_current_host(|h| h.map_or(0, |host| host.timestamp.load(Ordering::Acquire)))
}

extern "C" fn api_is_blocked() -> i32 {
    0
}

unsafe extern "C" fn api_script_register(
    module: *mut c_void,
    func: Option<ScriptFn>,
    user: *mut c_void,
) -> i32 {
    let Some(func) = func else {
        return SHVI_E_INVALID_ARG;
    };
    with_current_host(|h| match h {
        Some(host) => host.register_script(module as usize, ScriptCallback::SysV(func), UserPtr(user)),
        None => SHVI_E_NOT_READY,
    })
}

unsafe extern "C" fn api_module_unregister(module: *mut c_void) {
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
            let out =
                natives::call16(hash, &local_args[..count]).unwrap_or([0_u64; NATIVE_RESULT_CELLS]);
            (*ptr).results = out;
            (&raw mut (*ptr).results).cast::<u64>()
        }
    })
}

extern "C" fn api_global_ptr(_index: i32) -> *mut u64 {
    std::ptr::null_mut()
}

unsafe extern "C" fn api_keyboard_register(func: Option<KeyboardFn>, user: *mut c_void) -> i32 {
    let Some(func) = func else {
        return SHVI_E_INVALID_ARG;
    };
    with_current_host(|h| match h {
        Some(host) => host.register_keyboard(KeyboardCallback::SysV(func), UserPtr(user)),
        None => SHVI_E_NOT_READY,
    })
}

unsafe extern "C" fn api_tick_register(
    module: *mut c_void,
    func: Option<TickFn>,
    user: *mut c_void,
) -> i32 {
    let Some(func) = func else {
        return SHVI_E_INVALID_ARG;
    };
    with_current_host(|h| match h {
        Some(host) => host.register_tick(module as usize, TickCallback::SysV(func), UserPtr(user)),
        None => SHVI_E_NOT_READY,
    })
}

unsafe extern "C" fn api_world_get_all(
    _pool_kind: u32,
    _out_entities: *mut EntityRef,
    _capacity: i32,
) -> i32 {
    SHVI_E_UNSUPPORTED
}

unsafe extern "C" fn api_entity_ptr(_entity: *const EntityRef) -> *mut c_void {
    std::ptr::null_mut()
}

extern "C" fn api_static_ptr(_script_hash: u32, _offset: u32, _size: u32) -> *mut c_void {
    std::ptr::null_mut()
}

unsafe extern "C" fn api_present_register(_func: Option<PresentFn>, _user: *mut c_void) -> i32 {
    SHVI_E_UNSUPPORTED
}

unsafe extern "C" fn api_present_unregister(_func: Option<PresentFn>, _user: *mut c_void) -> i32 {
    SHVI_E_UNSUPPORTED
}

extern "C" fn api_native_exists(hash: u64) -> i32 {
    i32::from(natives::exists(hash))
}

unsafe extern "C" fn api_script_function_call(
    _program_hash: u32,
    _pc: u32,
    _args: *const u64,
    _arg_count: u32,
    _out_ret: *mut u64,
    _ret_count: u32,
) -> i32 {
    SHVI_E_UNSUPPORTED
}

unsafe extern "C" fn api_script_object_pin(obj: u64, out_handle: *mut u64) -> i32 {
    let Some(cb) =
        with_current_host(|h| h.and_then(|host| host.lock().callbacks.script_object_pin))
    else {
        return SHVI_E_UNSUPPORTED;
    };
    if obj == 0 || out_handle.is_null() {
        return SHVI_E_INVALID_ARG;
    }
    match cb(obj) {
        Ok(handle) => {
            // SAFETY: `out_handle` was checked non-null and points to writable `u64`.
            unsafe { out_handle.write(handle) };
            SHVI_OK
        }
        Err(code) => {
            // SAFETY: `out_handle` was checked non-null above.
            unsafe { out_handle.write(0) };
            map_callback_error(code)
        }
    }
}

extern "C" fn api_script_object_unpin(handle: u64) -> i32 {
    let Some(cb) =
        with_current_host(|h| h.and_then(|host| host.lock().callbacks.script_object_unpin))
    else {
        return SHVI_E_UNSUPPORTED;
    };
    if handle == 0 {
        return SHVI_E_INVALID_ARG;
    }
    match cb(handle) {
        Ok(()) => SHVI_OK,
        Err(code) => map_callback_error(code),
    }
}

unsafe extern "C" fn api_hud_subtitle_show(_utf8: *const c_char, _duration_ms: i32) -> i32 {
    SHVI_E_UNSUPPORTED
}

extern "C" fn api_hud_subtitle_clear() -> i32 {
    SHVI_E_UNSUPPORTED
}

unsafe extern "C" fn api_hud_help_show(
    _utf8: *const c_char,
    _beep: i32,
    _out_token: *mut u64,
) -> i32 {
    SHVI_E_UNSUPPORTED
}

extern "C" fn api_hud_help_clear(_token: u64) -> i32 {
    SHVI_E_UNSUPPORTED
}

extern "C" fn api_script_context_enter(_script_hash: u32) -> i32 {
    SHVI_E_UNSUPPORTED
}

extern "C" fn api_script_context_leave() -> i32 {
    SHVI_E_UNSUPPORTED
}

unsafe extern "C" fn api_script_native_task(
    _owner: u64,
    _hash: u64,
    _args: *const u64,
    _arg_count: u32,
    _out_task: *mut u64,
) -> i32 {
    SHVI_E_UNSUPPORTED
}

unsafe extern "C" fn api_script_task_is_completed(_task: u64, _out_done: *mut i32) -> i32 {
    SHVI_E_UNSUPPORTED
}

extern "C" fn api_script_owner_tick() -> i32 {
    SHVI_E_UNSUPPORTED
}

extern "C" fn api_input_block(flags: u32) -> i32 {
    let masked = flags & INPUT_BLOCK_MASK;
    with_current_host(|h| match h {
        Some(host) => host.input_target.state().block(masked),
        None => input::state().block(masked),
    });
    SHVI_OK
}

unsafe extern "C" fn api_notify(utf8: *const c_char, duration_ms: i32) -> i32 {
    if utf8.is_null() {
        return SHVI_E_INVALID_ARG;
    }
    // SAFETY: caller lends a nul-terminated byte string for this call.
    let Ok(text) = (unsafe { CStr::from_ptr(utf8) }).to_str() else {
        return SHVI_E_INVALID_ARG;
    };
    let duration = normalize_notify_duration(duration_ms);
    let ctx = CURRENT_CONTEXT.get();
    let Some((draw2d, notify_for)) = with_current_host(|h| {
        let host = h?;
        let state = host.lock();
        Some((state.draw2d_client(ctx, 0)?, state.callbacks.notify_for))
    }) else {
        return SHVI_E_NOT_READY;
    };
    if let Some(notify_for) = notify_for {
        notify_for(&draw2d, text, duration);
    } else {
        draw2d.notify(text);
    }
    SHVI_OK
}

unsafe extern "C" fn api_texture_load(
    module: *mut c_void,
    utf8_path: *const c_char,
    out_id: *mut u32,
) -> i32 {
    if utf8_path.is_null() || out_id.is_null() {
        return SHVI_E_INVALID_ARG;
    }
    // SAFETY: caller lends a nul-terminated path string for this call.
    let Ok(path) = (unsafe { CStr::from_ptr(utf8_path) }).to_str() else {
        return SHVI_E_INVALID_ARG;
    };
    let ctx = CURRENT_CONTEXT.get();
    let Some(draw2d) =
        with_current_host(|h| h.and_then(|host| host.lock().draw2d_client(ctx, module as usize)))
    else {
        return SHVI_E_NOT_READY;
    };
    let id = draw2d.create_texture(path);
    if id > 0 {
        // SAFETY: `out_id` was checked non-null and points to caller-owned `u32` storage.
        unsafe { out_id.write(id as u32) };
        SHVI_OK
    } else {
        SHVI_E_FAILED
    }
}

extern "C" fn api_draw_image(id: u32, x: f32, y: f32, w: f32, h: f32, rgba: u32) -> i32 {
    let Some(tex_id) = i32::try_from(id).ok().filter(|&v| v > 0) else {
        return SHVI_E_INVALID_ARG;
    };
    let ctx = CURRENT_CONTEXT.get();
    let Some(draw2d) = with_current_host(|h| h.and_then(|host| host.lock().draw2d_client(ctx, 0)))
    else {
        return SHVI_E_NOT_READY;
    };
    let opacity = (rgba & 0xFF) as f32 / 255.0;
    draw2d.draw_image(tex_id, x, y, w, h, opacity);
    SHVI_OK
}

unsafe extern "C" fn api_ped_create(
    model_hash: u64,
    x: f32,
    y: f32,
    z: f32,
    heading: f32,
    flags: u32,
    out_ped: *mut EntityRef,
) -> i32 {
    let Some(cb) = with_current_host(|h| h.and_then(|host| host.lock().callbacks.ped_create))
    else {
        return SHVI_E_UNSUPPORTED;
    };
    if model_hash == 0
        || out_ped.is_null()
        || !x.is_finite()
        || !y.is_finite()
        || !z.is_finite()
        || !heading.is_finite()
    {
        return SHVI_E_INVALID_ARG;
    }
    match cb(model_hash, x, y, z, heading, flags) {
        Ok(entity) => {
            // SAFETY: `out_ped` was checked non-null and points to writable `EntityRef`.
            unsafe { out_ped.write(entity) };
            SHVI_OK
        }
        Err(code) => {
            // SAFETY: `out_ped` was checked non-null above.
            unsafe { out_ped.write(EntityRef::default()) };
            map_callback_error(code)
        }
    }
}

unsafe extern "C" fn api_game_image(out_size: *mut usize) -> *mut c_void {
    let (base, size) = with_current_host(|h| {
        h.map_or((0, 0), |host| {
            (
                host.base.load(Ordering::Acquire),
                host.image_size.load(Ordering::Acquire),
            )
        })
    });
    if !out_size.is_null() {
        // SAFETY: `out_size` was checked non-null and points to writable `usize` storage.
        unsafe { out_size.write(if base == 0 { 0 } else { size }) };
    }
    if base == 0 {
        std::ptr::null_mut()
    } else {
        base as *mut c_void
    }
}

unsafe extern "C" fn api_game_find(pattern: *const c_char, out_matches: *mut u32) -> *mut c_void {
    if !out_matches.is_null() {
        // SAFETY: `out_matches` was checked non-null and points to writable `u32` storage.
        unsafe { out_matches.write(0) };
    }
    if pattern.is_null() {
        return std::ptr::null_mut();
    }
    // SAFETY: caller lends a nul-terminated pattern string for this call.
    let Ok(raw_pattern) = (unsafe { CStr::from_ptr(pattern) }).to_str() else {
        return std::ptr::null_mut();
    };
    let Some(parsed) = parse_pattern(raw_pattern) else {
        return std::ptr::null_mut();
    };
    let (base, image_size) = with_current_host(|h| {
        h.map_or((0, 0), |host| {
            (
                host.base.load(Ordering::Acquire),
                host.image_size.load(Ordering::Acquire),
            )
        })
    });
    let (first, matches) = scan_region(base, image_size, &parsed, |addr, out| {
        crate::title_read::read(addr as u64, out)
    });
    if !out_matches.is_null() {
        // SAFETY: `out_matches` was checked non-null above.
        unsafe { out_matches.write(matches) };
    }
    first.map_or(std::ptr::null_mut(), |addr| addr as *mut c_void)
}

unsafe extern "C" fn api_game_call(
    target: *mut c_void,
    abi_flags: u32,
    args: *const u64,
    arg_count: u32,
    out_ret: *mut u64,
) -> i32 {
    let Some(cb) = with_current_host(|h| h.and_then(|host| host.lock().callbacks.game_call)) else {
        return SHVI_E_UNSUPPORTED;
    };
    let count = arg_count as usize;
    if target.is_null() || count > MAX_GAME_CALL_ARGS || (count > 0 && args.is_null()) {
        return SHVI_E_INVALID_ARG;
    }
    let slice = if count == 0 {
        &[]
    } else {
        // SAFETY: caller lends `count` readable `u64` argument cells for this call.
        unsafe { std::slice::from_raw_parts(args, count) }
    };
    // SAFETY: target and argument slice are validated and forwarded to the bound Win64 caller.
    match unsafe { cb(target as usize, abi_flags, slice) } {
        Ok(ret) => {
            if !out_ret.is_null() {
                // SAFETY: `out_ret` was checked non-null and points to writable `u64`.
                unsafe { out_ret.write(ret) };
            }
            SHVI_OK
        }
        Err(code) => map_callback_error(code),
    }
}

unsafe extern "C" fn api_game_hook(
    module: *mut c_void,
    target: *mut c_void,
    detour: *mut c_void,
    out_original: *mut *mut c_void,
) -> i32 {
    let Some(cb) = with_current_host(|h| h.and_then(|host| host.lock().callbacks.game_hook)) else {
        return SHVI_E_UNSUPPORTED;
    };
    if target.is_null() || detour.is_null() || out_original.is_null() {
        return SHVI_E_INVALID_ARG;
    }
    // SAFETY: validated target and detour pointers are forwarded to the runtime detour installer.
    match unsafe { cb(module as usize, target as usize, detour as usize) } {
        Ok(orig) => {
            // SAFETY: `out_original` was checked non-null and points to writable `*mut c_void`.
            unsafe { out_original.write(orig as *mut c_void) };
            SHVI_OK
        }
        Err(code) => {
            // SAFETY: `out_original` was checked non-null above.
            unsafe { out_original.write(std::ptr::null_mut()) };
            map_callback_error(code)
        }
    }
}

unsafe extern "C" fn api_game_unhook(target: *mut c_void) -> i32 {
    let Some(cb) = with_current_host(|h| h.and_then(|host| host.lock().callbacks.game_unhook))
    else {
        return SHVI_E_UNSUPPORTED;
    };
    if target.is_null() {
        return SHVI_E_INVALID_ARG;
    }
    // SAFETY: validated target pointer is forwarded to the runtime detour remover.
    match unsafe { cb(target as usize) } {
        Ok(()) => SHVI_OK,
        Err(code) => map_callback_error(code),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;
    use std::mem::offset_of;

    #[test]
    fn shvi_api_table_pins_c_abi_v1_14_sizes_offsets_and_sentinels() {
        assert_eq!(size_of::<EntityRef>(), 16);
        assert_eq!(size_of::<PresentInfo>(), 56);
        assert_eq!(size_of::<ShviApi>(), 336);
        assert_eq!(API.size, 336);
        assert_eq!(API.abi_major, 1);
        assert_eq!(API.abi_minor, 14);

        let offsets = [
            ("size", offset_of!(ShviApi, size), 0),
            ("abi_major", offset_of!(ShviApi, abi_major), 4),
            ("abi_minor", offset_of!(ShviApi, abi_minor), 6),
            ("log", offset_of!(ShviApi, log), 8),
            ("script_register", offset_of!(ShviApi, script_register), 40),
            (
                "module_unregister",
                offset_of!(ShviApi, module_unregister),
                48,
            ),
            ("script_wait", offset_of!(ShviApi, script_wait), 56),
            ("native_init", offset_of!(ShviApi, native_init), 64),
            (
                "keyboard_register",
                offset_of!(ShviApi, keyboard_register),
                96,
            ),
            ("tick_register", offset_of!(ShviApi, tick_register), 104),
            ("world_get_all", offset_of!(ShviApi, world_get_all), 112),
            ("static_ptr", offset_of!(ShviApi, static_ptr), 128),
            (
                "present_register",
                offset_of!(ShviApi, present_register),
                136,
            ),
            ("native_exists", offset_of!(ShviApi, native_exists), 152),
            (
                "script_function_call",
                offset_of!(ShviApi, script_function_call),
                160,
            ),
            (
                "script_object_pin",
                offset_of!(ShviApi, script_object_pin),
                168,
            ),
            (
                "hud_subtitle_show",
                offset_of!(ShviApi, hud_subtitle_show),
                184,
            ),
            (
                "script_context_enter",
                offset_of!(ShviApi, script_context_enter),
                216,
            ),
            (
                "script_owner_tick",
                offset_of!(ShviApi, script_owner_tick),
                248,
            ),
            ("input_block", offset_of!(ShviApi, input_block), 256),
            ("notify", offset_of!(ShviApi, notify), 264),
            ("texture_load", offset_of!(ShviApi, texture_load), 272),
            ("draw_image", offset_of!(ShviApi, draw_image), 280),
            ("ped_create", offset_of!(ShviApi, ped_create), 288),
            ("game_image", offset_of!(ShviApi, game_image), 296),
            ("game_find", offset_of!(ShviApi, game_find), 304),
            ("game_call", offset_of!(ShviApi, game_call), 312),
            ("game_hook", offset_of!(ShviApi, game_hook), 320),
            ("game_unhook", offset_of!(ShviApi, game_unhook), 328),
        ];
        for (field, got, want) in offsets {
            assert_eq!(got, want, "offset mismatch on {field}");
        }

        // SAFETY: `game_name` returns a static nul-terminated string literal.
        let name = unsafe { CStr::from_ptr((API.game_name)()) };
        assert_eq!(name.to_bytes(), b"the title");
        assert_eq!((API.is_blocked)(), 0);
        assert!((API.global_ptr)(0).is_null());
        assert!((API.static_ptr)(1, 2, 3).is_null());
        assert!(unsafe { (API.entity_ptr)(std::ptr::null()) }.is_null());

        let unsupported_calls = [
            unsafe { (API.world_get_all)(0, std::ptr::null_mut(), 0) },
            unsafe { (API.present_register)(None, std::ptr::null_mut()) },
            unsafe { (API.present_unregister)(None, std::ptr::null_mut()) },
            unsafe {
                (API.script_function_call)(0, 0, std::ptr::null(), 0, std::ptr::null_mut(), 0)
            },
            unsafe { (API.script_object_pin)(0, std::ptr::null_mut()) },
            (API.script_object_unpin)(0),
            unsafe { (API.hud_subtitle_show)(std::ptr::null(), 0) },
            (API.hud_subtitle_clear)(),
            unsafe { (API.hud_help_show)(std::ptr::null(), 0, std::ptr::null_mut()) },
            (API.hud_help_clear)(0),
            (API.script_context_enter)(0),
            (API.script_context_leave)(),
            unsafe { (API.script_native_task)(0, 0, std::ptr::null(), 0, std::ptr::null_mut()) },
            unsafe { (API.script_task_is_completed)(0, std::ptr::null_mut()) },
            (API.script_owner_tick)(),
            unsafe { (API.ped_create)(0, 0.0, 0.0, 0.0, 0.0, 0, std::ptr::null_mut()) },
            unsafe {
                (API.game_call)(
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null(),
                    0,
                    std::ptr::null_mut(),
                )
            },
            unsafe {
                (API.game_hook)(
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            },
            unsafe { (API.game_unhook)(std::ptr::null_mut()) },
        ];
        for (idx, code) in unsupported_calls.into_iter().enumerate() {
            assert_eq!(code, SHVI_E_UNSUPPORTED, "slot index {idx}");
        }
    }

    #[test]
    fn ida_pattern_parser_and_chunked_scanner_handle_wildcards_boundaries_and_gaps() {
        let too_long = std::iter::repeat_n("90", MAX_PATTERN_LEN + 1)
            .collect::<Vec<_>>()
            .join(" ");
        let invalid_patterns = [
            ("empty", ""),
            ("whitespace", "   \t\r\n "),
            ("single_wildcard", "?"),
            ("all_wildcards", "? ?? ? ??"),
            ("single_nibble", "48 9 C3"),
            ("three_nibbles", "48 89A C3"),
            ("hex_prefix", "0x48 89"),
            ("non_hex", "48 GG C3"),
            ("partial_wildcard_lo", "4? 89"),
            ("partial_wildcard_hi", "?8 89"),
            ("over_256_bytes", too_long.as_str()),
        ];
        for (case, raw) in invalid_patterns {
            assert!(
                parse_pattern(raw).is_none(),
                "expected rejection for {case}"
            );
        }

        let max_len_pat = std::iter::repeat_n("??", MAX_PATTERN_LEN - 1)
            .chain(std::iter::once("C3"))
            .collect::<Vec<_>>()
            .join(" ");
        let parsed_max = parse_pattern(&max_len_pat).expect("256-byte pattern is valid");
        assert_eq!(parsed_max.len(), MAX_PATTERN_LEN);
        assert_eq!(parsed_max.anchor_offset, MAX_PATTERN_LEN - 1);
        assert_eq!(parsed_max.anchor_byte, 0xC3);

        let bytes = [
            0x00, 0x48, 0x89, 0x5C, 0x24, 0x08, 0x90, 0x48, 0x89, 0x74, 0x24, 0x10, 0x48, 0x89,
            0x7C, 0x24,
        ];
        let pat = parse_pattern("? 89 ?? 24").unwrap();
        assert_eq!(scan_bytes(&bytes, &pat), (Some(1), 3));
        assert_eq!(
            scan_bytes(&bytes, &parse_pattern("FF EE DD").unwrap()),
            (None, 0)
        );

        // Straddle a 64 KiB chunk boundary AND place an unreadable 4 KiB page gap inside
        // the first 64 KiB chunk, verifying both page fallback and no false match across gaps.
        let total = SCAN_CHUNK_BYTES * 2 + 128;
        let mut image = vec![0_u8; total];
        let hole_range = SCAN_PAGE_BYTES * 2..SCAN_PAGE_BYTES * 3;
        // Put half a signature right before the unmapped hole and the other half right after it.
        image[hole_range.start - 2..hole_range.start].copy_from_slice(&[0x48, 0x8B]);
        image[hole_range.end..hole_range.end + 2].copy_from_slice(&[0x05, 0xC3]);
        // Put a real match in a mapped page after the hole, and another straddling 64 KiB.
        let match_after_hole = SCAN_PAGE_BYTES * 4 + 17;
        let match_straddling = SCAN_CHUNK_BYTES - 2;
        image[match_after_hole..match_after_hole + 4].copy_from_slice(&[0x48, 0x8B, 0x99, 0xC3]);
        image[match_straddling..match_straddling + 4].copy_from_slice(&[0x48, 0x8B, 0x12, 0xC3]);

        let sig = parse_pattern("48 8b ? c3").unwrap();
        let fake_base = 0x1_4000_0000_usize;
        let (first, count) = scan_region(fake_base, image.len(), &sig, |addr, out| {
            let start = addr - fake_base;
            let end = start + out.len();
            if start < hole_range.end && hole_range.start < end {
                return false;
            }
            out.copy_from_slice(&image[start..end]);
            true
        });
        assert_eq!(first, Some(fake_base + match_after_hole));
        assert_eq!(count, 2);

        // End-to-end FFI check via `API.game_image`, `API.game_build`, and `API.game_find`
        // backed by `crate::title_read::read` against an in-process buffer.
        let mut live_buf = vec![0x90_u8; 512];
        live_buf[64..68].copy_from_slice(&[0xDE, 0xAD, 0x42, 0xEF]);
        live_buf[300..304].copy_from_slice(&[0xDE, 0xAD, 0x77, 0xEF]);
        let live_base = live_buf.as_ptr() as usize;

        let host = ShviHost::new_isolated(live_base, live_buf.len(), 0x6AF7_83D4);
        let _bind = HostBindGuard::bind(&host);

        assert_eq!((API.game_build)(), 0x6AF7_83D4);
        let mut reported_size = 0_usize;
        assert_eq!(
            unsafe { (API.game_image)(&raw mut reported_size) },
            live_base as *mut c_void
        );
        assert_eq!(reported_size, live_buf.len());

        let mut matches = 99_u32;
        let bad = CString::new("?? ??").unwrap();
        assert!(unsafe { (API.game_find)(bad.as_ptr(), &raw mut matches) }.is_null());
        assert_eq!(matches, 0);

        matches = 99;
        assert!(unsafe { (API.game_find)(std::ptr::null(), &raw mut matches) }.is_null());
        assert_eq!(matches, 0);

        let good = CString::new("DE AD ?? EF").unwrap();
        let found = unsafe { (API.game_find)(good.as_ptr(), &raw mut matches) };
        assert_eq!(found, (live_base + 64) as *mut c_void);
        assert_eq!(matches, 2);
    }

    #[test]
    fn native_call_builder_caps_thirty_two_arguments_and_zeroes_results_outside_tick() {
        (API.native_init)(0x1234_5678_9ABC_DEF0);
        for i in 0..40_u64 {
            (API.native_push64)(i + 100);
        }
        NATIVE_STATE.with(|cell| {
            // SAFETY: single-threaded inspection between FFI calls.
            let state = unsafe { &*cell.get() };
            assert_eq!(state.hash, 0x1234_5678_9ABC_DEF0);
            assert_eq!(state.count, MAX_NATIVE_ARGS);
            assert_eq!(state.args[0], 100);
            assert_eq!(state.args[MAX_NATIVE_ARGS - 1], 131);
        });

        let ret_ptr = (API.native_call)();
        assert!(!ret_ptr.is_null());
        // SAFETY: `native_call` returns a thread-local buffer of 16 `u64` result cells.
        let cells = unsafe { std::slice::from_raw_parts_mut(ret_ptr, NATIVE_RESULT_CELLS) };
        assert_eq!(cells, &[0_u64; NATIVE_RESULT_CELLS]);
        cells.fill(0xCAFE_BABE);

        // Calling again outside a tick resets `count` and re-zeroes all 16 result cells.
        (API.native_push64)(7);
        (API.native_init)(0x99);
        let ret_ptr2 = (API.native_call)();
        assert_eq!(ret_ptr2, ret_ptr);
        // SAFETY: same thread-local 16-cell buffer.
        let cells2 = unsafe { std::slice::from_raw_parts(ret_ptr2, NATIVE_RESULT_CELLS) };
        assert_eq!(cells2, &[0_u64; NATIVE_RESULT_CELLS]);
        assert_eq!((API.native_exists)(0), 0);
    }

    #[test]
    fn shvi_host_runs_fibers_ticks_keys_and_draw2d_and_isolates_module_unregister() {
        #[derive(Default)]
        struct ModuleTrace {
            fiber_steps: u32,
            tick_steps: u32,
            keys: Vec<(u32, i32)>,
        }

        extern "C" fn fiber_worker(user: *mut c_void) {
            // SAFETY: `trace` outlives synchronous host ticks.
            let trace = unsafe { &mut *user.cast::<ModuleTrace>() };
            trace.fiber_steps += 1;
            (API.script_wait)(40);
            trace.fiber_steps += 10;
        }

        extern "C" fn tick_worker(user: *mut c_void) {
            // SAFETY: `trace` outlives synchronous host ticks.
            let trace = unsafe { &mut *user.cast::<ModuleTrace>() };
            trace.tick_steps += 1;
        }

        extern "C" fn key_worker(vk: u32, down: i32, user: *mut c_void) {
            // SAFETY: `trace` outlives synchronous input edge dispatch.
            let trace = unsafe { &mut *user.cast::<ModuleTrace>() };
            trace.keys.push((vk, down));
        }

        let dir = tempfile::tempdir().unwrap();
        let png_path = dir.path().join("badge.png");
        let mut png_header = Vec::with_capacity(24);
        png_header.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        png_header.extend_from_slice(&13_u32.to_be_bytes());
        png_header.extend_from_slice(b"IHDR");
        png_header.extend_from_slice(&4_u32.to_be_bytes());
        png_header.extend_from_slice(&4_u32.to_be_bytes());
        std::fs::write(&png_path, png_header).unwrap();

        let mut tag_a = 0_u8;
        let mut tag_b = 0_u8;
        let mod_a = std::ptr::from_mut(&mut tag_a).cast::<c_void>();
        let mod_b = std::ptr::from_mut(&mut tag_b).cast::<c_void>();
        let mut trace_a = ModuleTrace::default();
        let mut trace_b = ModuleTrace::default();

        let shared_draw2d = Arc::new(draw2d::Draw2d::new());
        let host = ShviHost::new_isolated(0x1_4000_0000, 0x1000, 1);
        let _bind = HostBindGuard::bind(&host);

        let (tx_a, rx_a) = mpsc::channel();
        let (tx_b, rx_b) = mpsc::channel();
        let plugin_a = host.insert_plugin(
            tx_a,
            shared_draw2d.client(dir.path().to_path_buf(), dir.path().to_path_buf()),
            None,
        );
        let plugin_b = host.insert_plugin(
            tx_b,
            shared_draw2d.client(dir.path().to_path_buf(), dir.path().to_path_buf()),
            None,
        );
        let input_a = host.input_target.state().client(plugin_a);
        let input_b = host.input_target.state().client(plugin_b);
        let _sub_a = input_a.subscribe(on_input_key_edge, plugin_a).unwrap();
        let _sub_b = input_b.subscribe(on_input_key_edge, plugin_b).unwrap();

        assert_eq!(
            unsafe { (API.script_register)(mod_a, None, std::ptr::null_mut()) },
            SHVI_E_INVALID_ARG
        );
        assert_eq!(
            unsafe { (API.tick_register)(mod_a, None, std::ptr::null_mut()) },
            SHVI_E_INVALID_ARG
        );
        assert_eq!(
            unsafe { (API.keyboard_register)(None, std::ptr::null_mut()) },
            SHVI_E_INVALID_ARG
        );

        {
            let _ctx = ContextGuard::enter(CallContext {
                plugin_id: plugin_a,
                module: 0,
            });
            // Register keyboard before script_register to verify primary_module back-binding.
            assert_eq!(
                unsafe {
                    (API.keyboard_register)(
                        Some(key_worker),
                        std::ptr::from_mut(&mut trace_a).cast(),
                    )
                },
                SHVI_OK
            );
            assert_eq!(
                unsafe {
                    (API.script_register)(
                        mod_a,
                        Some(fiber_worker),
                        std::ptr::from_mut(&mut trace_a).cast(),
                    )
                },
                SHVI_OK
            );
            assert_eq!(
                unsafe {
                    (API.tick_register)(
                        mod_a,
                        Some(tick_worker),
                        std::ptr::from_mut(&mut trace_a).cast(),
                    )
                },
                SHVI_OK
            );
            unsafe { (API.log)(c"loaded A\n".as_ptr()) };
        }

        {
            let _ctx = ContextGuard::enter(CallContext {
                plugin_id: plugin_b,
                module: 0,
            });
            assert_eq!(
                unsafe {
                    (API.script_register)(
                        mod_b,
                        Some(fiber_worker),
                        std::ptr::from_mut(&mut trace_b).cast(),
                    )
                },
                SHVI_OK
            );
            assert_eq!(
                unsafe {
                    (API.tick_register)(
                        mod_b,
                        Some(tick_worker),
                        std::ptr::from_mut(&mut trace_b).cast(),
                    )
                },
                SHVI_OK
            );
            assert_eq!(
                unsafe {
                    (API.keyboard_register)(
                        Some(key_worker),
                        std::ptr::from_mut(&mut trace_b).cast(),
                    )
                },
                SHVI_OK
            );
            unsafe { (API.log)(c"loaded B\r\n".as_ptr()) };
        }

        assert_eq!(rx_a.try_recv().as_deref(), Ok("loaded A"));
        assert_eq!(rx_b.try_recv().as_deref(), Ok("loaded B"));
        assert!(has_active());

        // Tick 1 (16 ms): both ticks run and both fibers advance to their 40 ms wait.
        tick_all(0.016);
        assert_eq!((trace_a.tick_steps, trace_a.fiber_steps), (1, 1));
        assert_eq!((trace_b.tick_steps, trace_b.fiber_steps), (1, 1));

        host.input_target.state().feed_keys(b"F", 0);
        host.input_target.state().feed_keys(&[], 0);
        assert_eq!(trace_a.keys, [(u32::from(b'F'), 1), (u32::from(b'F'), 0)]);
        assert_eq!(trace_b.keys, [(u32::from(b'F'), 1), (u32::from(b'F'), 0)]);

        // Unregistering `mod_a` cancels its suspended fiber, tick, and keyboard listener,
        // while `mod_b` remains active and finishes its timed wait.
        unsafe { (API.module_unregister)(mod_a) };
        tick_all(0.050);
        host.input_target.state().feed_keys(b"G", 0);
        host.input_target.state().feed_keys(&[], 0);

        assert_eq!((trace_a.tick_steps, trace_a.fiber_steps), (1, 1));
        assert_eq!(trace_a.keys.len(), 2);
        assert_eq!((trace_b.tick_steps, trace_b.fiber_steps), (2, 11));
        assert_eq!(
            trace_b.keys,
            [
                (u32::from(b'F'), 1),
                (u32::from(b'F'), 0),
                (u32::from(b'G'), 1),
                (u32::from(b'G'), 0),
            ]
        );

        // ABI 1.11 input_block masks to BLOCK_KEYBOARD | BLOCK_PAD_NAV (0x3) and draw2d calls wire through.
        assert_eq!((API.input_block)(0xFFFF_FFFF), SHVI_OK);
        assert!(host.input_target.state().blocks_keyboard());
        assert!(!host.input_target.state().blocks_mouse());
        assert_eq!(
            host.input_target.state().blocked_pad_mask(),
            input::PAD_NAV_MASK
        );

        assert_eq!(
            unsafe { (API.notify)(std::ptr::null(), 1000) },
            SHVI_E_INVALID_ARG
        );
        assert_eq!(
            unsafe { (API.notify)(c"Toast ready".as_ptr(), 2500) },
            SHVI_OK
        );

        let mut tex_id = 0_u32;
        assert_eq!(
            unsafe { (API.texture_load)(mod_b, c"missing.png".as_ptr(), &raw mut tex_id) },
            SHVI_E_FAILED
        );
        assert_eq!(tex_id, 0);
        assert_eq!(
            unsafe { (API.texture_load)(mod_b, c"badge.png".as_ptr(), &raw mut tex_id) },
            SHVI_OK
        );
        assert!(tex_id > 0);

        shared_draw2d.begin_tick();
        assert_eq!(
            (API.draw_image)(0, 0.1, 0.1, 0.2, 0.2, 0xFFFF_FFFF),
            SHVI_E_INVALID_ARG
        );
        assert_eq!(
            (API.draw_image)(tex_id, 0.1, 0.2, 0.3, 0.4, 0xFFFF_FF80),
            SHVI_OK
        );
        shared_draw2d.commit_tick();
        assert!(shared_draw2d.has_content());

        shutdown_all();
        assert!(!has_active());
    }

    #[test]
    fn bound_host_callbacks_and_notify_duration_seam_wire_end_to_end_through_c_abi() {
        use std::cell::RefCell;

        thread_local! {
            static NOTIFY_LOG: RefCell<Vec<(String, Duration)>> = const { RefCell::new(Vec::new()) };
        }

        unsafe fn fake_game_call(target: usize, abi_flags: u32, args: &[u64]) -> Result<u64, i32> {
            if abi_flags == 0xBAD {
                return Err(SHVI_E_BLOCKED);
            }
            Ok((target as u64)
                .wrapping_add(u64::from(abi_flags))
                .wrapping_add(args.iter().copied().sum::<u64>()))
        }
        unsafe fn fake_game_hook(
            module: usize,
            target: usize,
            detour: usize,
        ) -> Result<usize, i32> {
            if target == detour {
                return Err(SHVI_E_FAILED);
            }
            Ok(target ^ detour ^ module)
        }
        unsafe fn fake_game_unhook(target: usize) -> Result<(), i32> {
            if target == 0xDEAD {
                Err(SHVI_E_NOT_READY)
            } else {
                Ok(())
            }
        }
        fn fake_pin(obj: u64) -> Result<u64, i32> {
            Ok(obj ^ 0x55AA_0000)
        }
        fn fake_unpin(handle: u64) -> Result<(), i32> {
            if handle == 0x1 {
                Err(SHVI_E_FAILED)
            } else {
                Ok(())
            }
        }
        fn fake_ped_create(
            model: u64,
            x: f32,
            y: f32,
            z: f32,
            heading: f32,
            flags: u32,
        ) -> Result<EntityRef, i32> {
            let checksum = (x as u64) + (y as u64) + (z as u64) + (heading as u64);
            Ok(EntityRef {
                lo: model ^ checksum,
                hi: u64::from(flags) + 1,
            })
        }
        fn record_notify(_client: &draw2d::Client, text: &str, duration: Duration) {
            NOTIFY_LOG.with(|log| log.borrow_mut().push((text.to_owned(), duration)));
        }

        // Verify duration normalization boundary table independently.
        let duration_cases = [
            ("negative", -100, Duration::from_millis(5_000)),
            ("zero", 0, Duration::from_millis(5_000)),
            ("below_min", 50, Duration::from_millis(250)),
            ("nominal", 2_500, Duration::from_millis(2_500)),
            ("above_max", 99_999, Duration::from_millis(30_000)),
        ];
        for (label, raw_ms, want) in duration_cases {
            assert_eq!(normalize_notify_duration(raw_ms), want, "case {label}");
        }

        NOTIFY_LOG.with(|log| log.borrow_mut().clear());
        let dir = tempfile::tempdir().unwrap();
        let draw = Arc::new(draw2d::Draw2d::new());
        let host = ShviHost::new_isolated(0x1_4000_0000, 0x1000, 1);
        let (tx, _rx) = mpsc::channel();
        let plugin_id = host.insert_plugin(
            tx,
            draw.client(dir.path().to_path_buf(), dir.path().to_path_buf()),
            None,
        );
        host.lock().callbacks = HostCallbacks {
            game_call: Some(fake_game_call),
            game_hook: Some(fake_game_hook),
            game_unhook: Some(fake_game_unhook),
            script_object_pin: Some(fake_pin),
            script_object_unpin: Some(fake_unpin),
            ped_create: Some(fake_ped_create),
            notify_for: Some(record_notify),
        };
        let _bind = HostBindGuard::bind(&host);
        let _ctx = ContextGuard::enter(CallContext {
            plugin_id,
            module: 0,
        });

        // `game_call`: argument validation, success path, and error propagation.
        let args = [10_u64, 20, 30];
        let mut ret = 0_u64;
        assert_eq!(
            unsafe { (API.game_call)(std::ptr::null_mut(), 0, args.as_ptr(), 3, &raw mut ret) },
            SHVI_E_INVALID_ARG
        );
        assert_eq!(
            unsafe { (API.game_call)(0x1000 as *mut c_void, 0, std::ptr::null(), 1, &raw mut ret) },
            SHVI_E_INVALID_ARG
        );
        assert_eq!(
            unsafe {
                (API.game_call)(
                    0x1000 as *mut c_void,
                    0,
                    args.as_ptr(),
                    (MAX_GAME_CALL_ARGS as u32) + 1,
                    &raw mut ret,
                )
            },
            SHVI_E_INVALID_ARG
        );
        assert_eq!(
            unsafe { (API.game_call)(0x1000 as *mut c_void, 5, args.as_ptr(), 3, &raw mut ret) },
            SHVI_OK
        );
        assert_eq!(ret, 0x1000 + 5 + 60);
        assert_eq!(
            unsafe {
                (API.game_call)(
                    0x1000 as *mut c_void,
                    0xBAD,
                    std::ptr::null(),
                    0,
                    &raw mut ret,
                )
            },
            SHVI_E_BLOCKED
        );

        // `game_hook` and `game_unhook`: validation, trampoline return, and unhook.
        let mut orig: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            unsafe {
                (API.game_hook)(
                    0x10 as *mut c_void,
                    std::ptr::null_mut(),
                    0x20 as *mut c_void,
                    &raw mut orig,
                )
            },
            SHVI_E_INVALID_ARG
        );
        assert_eq!(
            unsafe {
                (API.game_hook)(
                    0x10 as *mut c_void,
                    0x2000 as *mut c_void,
                    0x3000 as *mut c_void,
                    &raw mut orig,
                )
            },
            SHVI_OK
        );
        assert_eq!(orig as usize, 0x10 ^ 0x2000 ^ 0x3000);
        assert_eq!(
            unsafe {
                (API.game_hook)(
                    0x10 as *mut c_void,
                    0x2000 as *mut c_void,
                    0x2000 as *mut c_void,
                    &raw mut orig,
                )
            },
            SHVI_E_FAILED
        );
        assert!(orig.is_null());

        assert_eq!(
            unsafe { (API.game_unhook)(std::ptr::null_mut()) },
            SHVI_E_INVALID_ARG
        );
        assert_eq!(unsafe { (API.game_unhook)(0x2000 as *mut c_void) }, SHVI_OK);
        assert_eq!(
            unsafe { (API.game_unhook)(0xDEAD as *mut c_void) },
            SHVI_E_NOT_READY
        );

        // `script_object_pin` / `script_object_unpin` and `ped_create`.
        let mut pinned = 0_u64;
        assert_eq!(
            unsafe { (API.script_object_pin)(0, &raw mut pinned) },
            SHVI_E_INVALID_ARG
        );
        assert_eq!(
            unsafe { (API.script_object_pin)(0x42, &raw mut pinned) },
            SHVI_OK
        );
        assert_eq!(pinned, 0x55AA_0042);
        assert_eq!((API.script_object_unpin)(0), SHVI_E_INVALID_ARG);
        assert_eq!((API.script_object_unpin)(pinned), SHVI_OK);
        assert_eq!((API.script_object_unpin)(1), SHVI_E_FAILED);

        let mut ped = EntityRef::default();
        assert_eq!(
            unsafe { (API.ped_create)(0, 1.0, 2.0, 3.0, 4.0, 0, &raw mut ped) },
            SHVI_E_INVALID_ARG
        );
        assert_eq!(
            unsafe { (API.ped_create)(0x100, f32::NAN, 2.0, 3.0, 4.0, 0, &raw mut ped) },
            SHVI_E_INVALID_ARG
        );
        assert_eq!(
            unsafe { (API.ped_create)(0x100, 1.0, 2.0, 3.0, 4.0, 7, &raw mut ped) },
            SHVI_OK
        );
        assert_eq!(
            ped,
            EntityRef {
                lo: 0x100 ^ 10,
                hi: 8,
            }
        );

        // `notify` preserves normalized custom `duration_ms` through `notify_for`.
        assert_eq!(unsafe { (API.notify)(c"Short".as_ptr(), 100) }, SHVI_OK);
        assert_eq!(unsafe { (API.notify)(c"Custom".as_ptr(), 7_500) }, SHVI_OK);
        assert_eq!(unsafe { (API.notify)(c"Default".as_ptr(), 0) }, SHVI_OK);
        NOTIFY_LOG.with(|log| {
            assert_eq!(
                *log.borrow(),
                vec![
                    ("Short".to_owned(), Duration::from_millis(250)),
                    ("Custom".to_owned(), Duration::from_millis(7_500)),
                    ("Default".to_owned(), Duration::from_millis(5_000)),
                ]
            );
        });
    }
}
