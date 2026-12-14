//! Win64 (`extern "win64"`) synthetic DLL export resolver and plugin ABI bridge
//! connecting Windows `.asi` mods directly to PengVIn's unified ScriptHook-VI host.
#![allow(dead_code)]

use std::ffi::{c_char, c_void};
use std::sync::{Once, mpsc};

use anyhow::{Result, ensure};

use super::{
    CallContext, ContextGuard, EntityRef, HostBindGuard, INPUT_BLOCK_MASK, KeyboardCallback,
    KeyboardFnWin64, LoadFnWin64, Plugin, PresentFnWin64, SHVI_ABI_MAJOR, SHVI_ABI_MINOR,
    SHVI_E_INVALID_ARG, SHVI_E_UNSUPPORTED, SHVI_OK, ScriptCallback, ScriptFnWin64, ShviHost,
    TickCallback, TickFnWin64, UnloadCallback, UnloadFnWin64, UserPtr, api_draw_image,
    api_entity_ptr, api_game_build, api_game_call, api_game_find, api_game_hook, api_game_image,
    api_game_name, api_game_unhook, api_global_ptr, api_hud_help_clear, api_hud_help_show,
    api_hud_subtitle_clear, api_hud_subtitle_show, api_is_blocked, api_log, api_native_call,
    api_native_exists, api_native_init, api_native_push64, api_notify, api_ped_create,
    api_script_context_enter, api_script_context_leave, api_script_function_call,
    api_script_native_task, api_script_object_pin, api_script_object_unpin, api_script_owner_tick,
    api_script_task_is_completed, api_script_wait, api_static_ptr, api_texture_load,
    api_world_get_all, global_host, on_input_key_edge, with_or_init_host,
};
use crate::mods::{draw2d, input};

/// Complete ScriptHook-VI (ABI 1.0–1.14) Win64 host dispatch table matching
/// [`super::ShviApi`] byte-for-byte.
#[repr(C)]
pub struct ShviHostApiWin64 {
    pub size: u32,
    pub abi_major: u16,
    pub abi_minor: u16,
    // ABI 1.0
    pub log: unsafe extern "win64" fn(*const c_char),
    pub game_name: extern "win64" fn() -> *const c_char,
    pub game_build: extern "win64" fn() -> u32,
    pub is_blocked: extern "win64" fn() -> i32,
    pub script_register:
        unsafe extern "win64" fn(*mut c_void, Option<ScriptFnWin64>, *mut c_void) -> i32,
    pub module_unregister: unsafe extern "win64" fn(*mut c_void),
    pub script_wait: extern "win64" fn(u32),
    pub native_init: extern "win64" fn(u64),
    pub native_push64: extern "win64" fn(u64),
    pub native_call: extern "win64" fn() -> *mut u64,
    pub global_ptr: extern "win64" fn(i32) -> *mut u64,
    pub keyboard_register: unsafe extern "win64" fn(Option<KeyboardFnWin64>, *mut c_void) -> i32,
    // ABI 1.1
    pub tick_register:
        unsafe extern "win64" fn(*mut c_void, Option<TickFnWin64>, *mut c_void) -> i32,
    // ABI 1.2
    pub world_get_all: unsafe extern "win64" fn(u32, *mut EntityRef, i32) -> i32,
    pub entity_ptr: unsafe extern "win64" fn(*const EntityRef) -> *mut c_void,
    // ABI 1.3
    pub static_ptr: extern "win64" fn(u32, u32, u32) -> *mut c_void,
    // ABI 1.4
    pub present_register: unsafe extern "win64" fn(Option<PresentFnWin64>, *mut c_void) -> i32,
    pub present_unregister: unsafe extern "win64" fn(Option<PresentFnWin64>, *mut c_void) -> i32,
    // ABI 1.5
    pub native_exists: extern "win64" fn(u64) -> i32,
    // ABI 1.6
    pub script_function_call:
        unsafe extern "win64" fn(u32, u32, *const u64, u32, *mut u64, u32) -> i32,
    // ABI 1.7
    pub script_object_pin: unsafe extern "win64" fn(u64, *mut u64) -> i32,
    pub script_object_unpin: extern "win64" fn(u64) -> i32,
    // ABI 1.8
    pub hud_subtitle_show: unsafe extern "win64" fn(*const c_char, i32) -> i32,
    pub hud_subtitle_clear: extern "win64" fn() -> i32,
    pub hud_help_show: unsafe extern "win64" fn(*const c_char, i32, *mut u64) -> i32,
    pub hud_help_clear: extern "win64" fn(u64) -> i32,
    // ABI 1.9
    pub script_context_enter: extern "win64" fn(u32) -> i32,
    pub script_context_leave: extern "win64" fn() -> i32,
    pub script_native_task: unsafe extern "win64" fn(u64, u64, *const u64, u32, *mut u64) -> i32,
    pub script_task_is_completed: unsafe extern "win64" fn(u64, *mut i32) -> i32,
    // ABI 1.10
    pub script_owner_tick: extern "win64" fn() -> i32,
    // ABI 1.11
    pub input_block: extern "win64" fn(u32) -> i32,
    pub notify: unsafe extern "win64" fn(*const c_char, i32) -> i32,
    pub texture_load: unsafe extern "win64" fn(*mut c_void, *const c_char, *mut u32) -> i32,
    pub draw_image: extern "win64" fn(u32, f32, f32, f32, f32, u32) -> i32,
    // ABI 1.12
    pub ped_create: unsafe extern "win64" fn(u64, f32, f32, f32, f32, u32, *mut EntityRef) -> i32,
    // ABI 1.13
    pub game_image: unsafe extern "win64" fn(*mut usize) -> *mut c_void,
    // ABI 1.14
    pub game_find: unsafe extern "win64" fn(*const c_char, *mut u32) -> *mut c_void,
    pub game_call: unsafe extern "win64" fn(*mut c_void, u32, *const u64, u32, *mut u64) -> i32,
    pub game_hook:
        unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void, *mut *mut c_void) -> i32,
    pub game_unhook: unsafe extern "win64" fn(*mut c_void) -> i32,
}

pub static SHVI_API_WIN64: ShviHostApiWin64 = ShviHostApiWin64 {
    size: size_of::<ShviHostApiWin64>() as u32,
    abi_major: SHVI_ABI_MAJOR,
    abi_minor: SHVI_ABI_MINOR,
    log: win64_log,
    game_name: win64_game_name,
    game_build: win64_game_build,
    is_blocked: win64_is_blocked,
    script_register: win64_script_register,
    module_unregister: win64_module_unregister,
    script_wait: win64_script_wait,
    native_init: win64_native_init,
    native_push64: win64_native_push64,
    native_call: win64_native_call,
    global_ptr: win64_global_ptr,
    keyboard_register: win64_keyboard_register,
    tick_register: win64_tick_register,
    world_get_all: win64_world_get_all,
    entity_ptr: win64_entity_ptr,
    static_ptr: win64_static_ptr,
    present_register: win64_present_register,
    present_unregister: win64_present_unregister,
    native_exists: win64_native_exists,
    script_function_call: win64_script_function_call,
    script_object_pin: win64_script_object_pin,
    script_object_unpin: win64_script_object_unpin,
    hud_subtitle_show: win64_hud_subtitle_show,
    hud_subtitle_clear: win64_hud_subtitle_clear,
    hud_help_show: win64_hud_help_show,
    hud_help_clear: win64_hud_help_clear,
    script_context_enter: win64_script_context_enter,
    script_context_leave: win64_script_context_leave,
    script_native_task: win64_script_native_task,
    script_task_is_completed: win64_script_task_is_completed,
    script_owner_tick: win64_script_owner_tick,
    input_block: win64_input_block,
    notify: win64_notify,
    texture_load: win64_texture_load,
    draw_image: win64_draw_image,
    ped_create: win64_ped_create,
    game_image: win64_game_image,
    game_find: win64_game_find,
    game_call: win64_game_call,
    game_hook: win64_game_hook,
    game_unhook: win64_game_unhook,
};

extern "win64" fn win64_get_api() -> *const ShviHostApiWin64 {
    &raw const SHVI_API_WIN64
}

fn dll_basename(dll: &str) -> &str {
    dll.rsplit(['/', '\\']).next().unwrap_or(dll)
}

/// Resolves synthetic `ScriptHookVI.dll` / `shvi.dll` imports to `extern "win64"`
/// entrypoints backed directly by PengVIn's shared ScriptHook-VI host.
pub(crate) fn resolve_synthetic_export(dll: &str, symbol: &str) -> Option<usize> {
    let base = dll_basename(dll);
    if !base.eq_ignore_ascii_case("scripthookvi.dll") && !base.eq_ignore_ascii_case("shvi.dll") {
        return None;
    }
    let addr = match symbol {
        "shvi_get_api" | "shviGetApi" | "get_api" => win64_get_api as *const () as usize,
        // ABI 1.0
        "shvi_log" | "log" => win64_log as *const () as usize,
        "shvi_game_name" | "game_name" | "gameName" => win64_game_name as *const () as usize,
        "shvi_game_build" | "game_build" | "gameBuild" => win64_game_build as *const () as usize,
        "shvi_is_blocked" | "is_blocked" | "isBlocked" => win64_is_blocked as *const () as usize,
        "shvi_script_register" | "script_register" | "scriptRegister" => {
            win64_script_register as *const () as usize
        }
        "shvi_module_unregister" | "module_unregister" | "moduleUnregister" => {
            win64_module_unregister as *const () as usize
        }
        "shvi_script_wait" | "script_wait" | "scriptWait" => {
            win64_script_wait as *const () as usize
        }
        "shvi_native_init" | "native_init" | "nativeInit" => {
            win64_native_init as *const () as usize
        }
        "shvi_native_push64" | "native_push64" | "nativePush64" => {
            win64_native_push64 as *const () as usize
        }
        "shvi_native_call" | "native_call" | "nativeCall" => {
            win64_native_call as *const () as usize
        }
        "shvi_global_ptr" | "global_ptr" | "globalPtr" => win64_global_ptr as *const () as usize,
        "shvi_keyboard_register" | "keyboard_register" | "keyboardRegister" => {
            win64_keyboard_register as *const () as usize
        }
        // ABI 1.1
        "shvi_tick_register" | "tick_register" | "tickRegister" => {
            win64_tick_register as *const () as usize
        }
        // ABI 1.2
        "shvi_world_get_all" | "world_get_all" | "worldGetAll" => {
            win64_world_get_all as *const () as usize
        }
        "shvi_entity_ptr" | "entity_ptr" | "entityPtr" => win64_entity_ptr as *const () as usize,
        // ABI 1.3
        "shvi_static_ptr" | "static_ptr" | "staticPtr" => win64_static_ptr as *const () as usize,
        // ABI 1.4
        "shvi_present_register" | "present_register" | "presentRegister" => {
            win64_present_register as *const () as usize
        }
        "shvi_present_unregister" | "present_unregister" | "presentUnregister" => {
            win64_present_unregister as *const () as usize
        }
        // ABI 1.5
        "shvi_native_exists" | "native_exists" | "nativeExists" => {
            win64_native_exists as *const () as usize
        }
        // ABI 1.6
        "shvi_script_function_call" | "script_function_call" | "scriptFunctionCall" => {
            win64_script_function_call as *const () as usize
        }
        // ABI 1.7
        "shvi_script_object_pin" | "script_object_pin" | "scriptObjectPin" => {
            win64_script_object_pin as *const () as usize
        }
        "shvi_script_object_unpin" | "script_object_unpin" | "scriptObjectUnpin" => {
            win64_script_object_unpin as *const () as usize
        }
        // ABI 1.8
        "shvi_hud_subtitle_show" | "hud_subtitle_show" | "hudSubtitleShow" => {
            win64_hud_subtitle_show as *const () as usize
        }
        "shvi_hud_subtitle_clear" | "hud_subtitle_clear" | "hudSubtitleClear" => {
            win64_hud_subtitle_clear as *const () as usize
        }
        "shvi_hud_help_show" | "hud_help_show" | "hudHelpShow" => {
            win64_hud_help_show as *const () as usize
        }
        "shvi_hud_help_clear" | "hud_help_clear" | "hudHelpClear" => {
            win64_hud_help_clear as *const () as usize
        }
        // ABI 1.9
        "shvi_script_context_enter" | "script_context_enter" | "scriptContextEnter" => {
            win64_script_context_enter as *const () as usize
        }
        "shvi_script_context_leave" | "script_context_leave" | "scriptContextLeave" => {
            win64_script_context_leave as *const () as usize
        }
        "shvi_script_native_task" | "script_native_task" | "scriptNativeTask" => {
            win64_script_native_task as *const () as usize
        }
        "shvi_script_task_is_completed" | "script_task_is_completed" | "scriptTaskIsCompleted" => {
            win64_script_task_is_completed as *const () as usize
        }
        // ABI 1.10
        "shvi_script_owner_tick" | "script_owner_tick" | "scriptOwnerTick" => {
            win64_script_owner_tick as *const () as usize
        }
        // ABI 1.11
        "shvi_input_block" | "input_block" | "inputBlock" => {
            win64_input_block as *const () as usize
        }
        "shvi_notify" | "notify" => win64_notify as *const () as usize,
        "shvi_texture_load" | "texture_load" | "textureLoad" => {
            win64_texture_load as *const () as usize
        }
        "shvi_draw_image" | "draw_image" | "drawImage" => win64_draw_image as *const () as usize,
        // ABI 1.12
        "shvi_ped_create" | "ped_create" | "pedCreate" => win64_ped_create as *const () as usize,
        // ABI 1.13
        "shvi_game_image" | "game_image" | "gameImage" => win64_game_image as *const () as usize,
        // ABI 1.14
        "shvi_game_find" | "game_find" | "gameFind" => win64_game_find as *const () as usize,
        "shvi_game_call" | "game_call" | "gameCall" => win64_game_call as *const () as usize,
        "shvi_game_hook" | "game_hook" | "gameHook" => win64_game_hook as *const () as usize,
        "shvi_game_unhook" | "game_unhook" | "gameUnhook" => {
            win64_game_unhook as *const () as usize
        }
        _ => return None,
    };
    Some(addr)
}

unsafe fn resolve_pe_fn<T: Copy>(base: usize, image_size: usize, name: &str) -> Option<T> {
    let addr = crate::native_loader::proc_address(base, name, &|_, _| None)?;
    if addr == 0 {
        return None;
    }
    if image_size != 0 && (addr < base || addr >= base.saturating_add(image_size)) {
        return None;
    }
    // SAFETY: `addr` comes from the mapped PE export table and `T` is a plain Win64 fn ptr.
    Some(unsafe { std::mem::transmute_copy(&addr) })
}

/// Probes a mapped Win64 PE image at `base` for `shvi_plugin_load` (and optional
/// `shvi_plugin_unload`) and starts the plugin against PengVIn's shared SHVI host.
///
/// # Safety
/// `base`/`image_size` must describe a mapped Win64 PE image that stays mapped
/// until [`Plugin::shutdown`] finishes.
#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn try_start_win64_pe(
    base: usize,
    image_size: usize,
    lines: mpsc::Sender<String>,
    title_base: usize,
    info: &pengvin_pe::ImageInfo,
    draw2d: draw2d::Client,
    input: &input::Client,
) -> Result<Option<Plugin>> {
    if base == 0 {
        return Ok(None);
    }
    let Some(load) = (unsafe { resolve_pe_fn::<LoadFnWin64>(base, image_size, "shvi_plugin_load") })
    else {
        return Ok(None);
    };
    let unload = unsafe { resolve_pe_fn::<UnloadFnWin64>(base, image_size, "shvi_plugin_unload") };
    unsafe {
        try_start_win64_on_host(
            global_host(),
            base,
            load,
            unload,
            lines,
            title_base,
            info.size_of_image as usize,
            info.timestamp,
            draw2d,
            input,
        )
        .map(Some)
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn try_start_win64_on_host(
    host: &'static ShviHost,
    module_base: usize,
    load: LoadFnWin64,
    unload: Option<UnloadFnWin64>,
    lines: mpsc::Sender<String>,
    title_base: usize,
    title_image_size: usize,
    timestamp: u32,
    draw2d: draw2d::Client,
    input: &input::Client,
) -> Result<Plugin> {
    host.reopen_if_empty();
    host.configure_image(title_base, title_image_size, timestamp);

    let plugin_id = host.insert_plugin(lines, draw2d, unload.map(UnloadCallback::Win64));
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
            module: module_base,
        });
        // SAFETY: `SHVI_API_WIN64` is static and valid for the process lifetime.
        unsafe { load(&raw const SHVI_API_WIN64) }
    };
    ensure!(
        status == SHVI_OK,
        "SHVI Win64 plugin initialization failed with status {status}"
    );

    cleanup.active = false;
    drop(cleanup);

    Ok(Plugin {
        host,
        plugin_id,
        closed: Once::new(),
    })
}

// ---------------------------------------------------------------------------
// 41 `extern "win64"` forwarding entrypoints
// ---------------------------------------------------------------------------

fn cstr_ptr_ok(ptr: *const c_char) -> bool {
    ptr.is_null() || crate::title_read::is_readable(ptr as usize, 1)
}

unsafe extern "win64" fn win64_log(msg: *const c_char) {
    if !cstr_ptr_ok(msg) {
        return;
    }
    unsafe { api_log(msg) };
}

extern "win64" fn win64_game_name() -> *const c_char {
    api_game_name()
}

extern "win64" fn win64_game_build() -> u32 {
    api_game_build()
}

extern "win64" fn win64_is_blocked() -> i32 {
    api_is_blocked()
}

unsafe extern "win64" fn win64_script_register(
    module: *mut c_void,
    func: Option<ScriptFnWin64>,
    user: *mut c_void,
) -> i32 {
    let Some(func) = func else {
        return SHVI_E_INVALID_ARG;
    };
    with_or_init_host(|host| {
        host.register_script(module as usize, ScriptCallback::Win64(func), UserPtr(user))
    })
}

unsafe extern "win64" fn win64_module_unregister(module: *mut c_void) {
    if module.is_null() {
        return;
    }
    with_or_init_host(|host| host.unregister_module(module as usize));
}

extern "win64" fn win64_script_wait(ms: u32) {
    api_script_wait(ms);
}

extern "win64" fn win64_native_init(hash: u64) {
    api_native_init(hash);
}

extern "win64" fn win64_native_push64(val: u64) {
    api_native_push64(val);
}

extern "win64" fn win64_native_call() -> *mut u64 {
    api_native_call()
}

extern "win64" fn win64_global_ptr(index: i32) -> *mut u64 {
    api_global_ptr(index)
}

unsafe extern "win64" fn win64_keyboard_register(
    func: Option<KeyboardFnWin64>,
    user: *mut c_void,
) -> i32 {
    let Some(func) = func else {
        return SHVI_E_INVALID_ARG;
    };
    with_or_init_host(|host| host.register_keyboard(KeyboardCallback::Win64(func), UserPtr(user)))
}

unsafe extern "win64" fn win64_tick_register(
    module: *mut c_void,
    func: Option<TickFnWin64>,
    user: *mut c_void,
) -> i32 {
    let Some(func) = func else {
        return SHVI_E_INVALID_ARG;
    };
    with_or_init_host(|host| {
        host.register_tick(module as usize, TickCallback::Win64(func), UserPtr(user))
    })
}

unsafe extern "win64" fn win64_world_get_all(
    pool_kind: u32,
    out_entities: *mut EntityRef,
    capacity: i32,
) -> i32 {
    unsafe { api_world_get_all(pool_kind, out_entities, capacity) }
}

unsafe extern "win64" fn win64_entity_ptr(entity: *const EntityRef) -> *mut c_void {
    unsafe { api_entity_ptr(entity) }
}

extern "win64" fn win64_static_ptr(script_hash: u32, offset: u32, size: u32) -> *mut c_void {
    api_static_ptr(script_hash, offset, size)
}

unsafe extern "win64" fn win64_present_register(
    _func: Option<PresentFnWin64>,
    _user: *mut c_void,
) -> i32 {
    SHVI_E_UNSUPPORTED
}

unsafe extern "win64" fn win64_present_unregister(
    _func: Option<PresentFnWin64>,
    _user: *mut c_void,
) -> i32 {
    SHVI_E_UNSUPPORTED
}

extern "win64" fn win64_native_exists(hash: u64) -> i32 {
    api_native_exists(hash)
}

unsafe extern "win64" fn win64_script_function_call(
    program_hash: u32,
    pc: u32,
    args: *const u64,
    arg_count: u32,
    out_ret: *mut u64,
    ret_count: u32,
) -> i32 {
    unsafe { api_script_function_call(program_hash, pc, args, arg_count, out_ret, ret_count) }
}

unsafe extern "win64" fn win64_script_object_pin(obj: u64, out_handle: *mut u64) -> i32 {
    unsafe { api_script_object_pin(obj, out_handle) }
}

extern "win64" fn win64_script_object_unpin(handle: u64) -> i32 {
    api_script_object_unpin(handle)
}

unsafe extern "win64" fn win64_hud_subtitle_show(utf8: *const c_char, duration_ms: i32) -> i32 {
    unsafe { api_hud_subtitle_show(utf8, duration_ms) }
}

extern "win64" fn win64_hud_subtitle_clear() -> i32 {
    api_hud_subtitle_clear()
}

unsafe extern "win64" fn win64_hud_help_show(
    utf8: *const c_char,
    beep: i32,
    out_token: *mut u64,
) -> i32 {
    unsafe { api_hud_help_show(utf8, beep, out_token) }
}

extern "win64" fn win64_hud_help_clear(token: u64) -> i32 {
    api_hud_help_clear(token)
}

extern "win64" fn win64_script_context_enter(script_hash: u32) -> i32 {
    api_script_context_enter(script_hash)
}

extern "win64" fn win64_script_context_leave() -> i32 {
    api_script_context_leave()
}

unsafe extern "win64" fn win64_script_native_task(
    owner: u64,
    hash: u64,
    args: *const u64,
    arg_count: u32,
    out_task: *mut u64,
) -> i32 {
    unsafe { api_script_native_task(owner, hash, args, arg_count, out_task) }
}

unsafe extern "win64" fn win64_script_task_is_completed(task: u64, out_done: *mut i32) -> i32 {
    unsafe { api_script_task_is_completed(task, out_done) }
}

extern "win64" fn win64_script_owner_tick() -> i32 {
    api_script_owner_tick()
}

extern "win64" fn win64_input_block(flags: u32) -> i32 {
    let masked = flags & INPUT_BLOCK_MASK;
    with_or_init_host(|host| host.input_target.state().block(masked));
    SHVI_OK
}

unsafe extern "win64" fn win64_notify(utf8: *const c_char, duration_ms: i32) -> i32 {
    if !cstr_ptr_ok(utf8) {
        return SHVI_E_INVALID_ARG;
    }
    unsafe { api_notify(utf8, duration_ms) }
}

unsafe extern "win64" fn win64_texture_load(
    module: *mut c_void,
    utf8_path: *const c_char,
    out_id: *mut u32,
) -> i32 {
    if !cstr_ptr_ok(utf8_path) {
        return SHVI_E_INVALID_ARG;
    }
    unsafe { api_texture_load(module, utf8_path, out_id) }
}

extern "win64" fn win64_draw_image(
    id: u32,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    rgba: u32,
) -> i32 {
    api_draw_image(id, x, y, w, h, rgba)
}

unsafe extern "win64" fn win64_ped_create(
    model_hash: u64,
    x: f32,
    y: f32,
    z: f32,
    heading: f32,
    flags: u32,
    out_ped: *mut EntityRef,
) -> i32 {
    unsafe { api_ped_create(model_hash, x, y, z, heading, flags, out_ped) }
}

unsafe extern "win64" fn win64_game_image(out_size: *mut usize) -> *mut c_void {
    unsafe { api_game_image(out_size) }
}

unsafe extern "win64" fn win64_game_find(
    pattern: *const c_char,
    out_matches: *mut u32,
) -> *mut c_void {
    if !cstr_ptr_ok(pattern) {
        if !out_matches.is_null() {
            unsafe { out_matches.write(0) };
        }
        return std::ptr::null_mut();
    }
    unsafe { api_game_find(pattern, out_matches) }
}

unsafe extern "win64" fn win64_game_call(
    target: *mut c_void,
    abi_flags: u32,
    args: *const u64,
    arg_count: u32,
    out_ret: *mut u64,
) -> i32 {
    unsafe { api_game_call(target, abi_flags, args, arg_count, out_ret) }
}

unsafe extern "win64" fn win64_game_hook(
    module: *mut c_void,
    target: *mut c_void,
    detour: *mut c_void,
    out_original: *mut *mut c_void,
) -> i32 {
    unsafe { api_game_hook(module, target, detour, out_original) }
}

unsafe extern "win64" fn win64_game_unhook(target: *mut c_void) -> i32 {
    unsafe { api_game_unhook(target) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::ffi::CStr;
    use std::mem::offset_of;
    use std::sync::Arc;

    use pengvin_mod::session::BLOCK_KEYBOARD;

    use super::super::ShviApi;

    #[test]
    fn shvi_host_api_win64_matches_sysv_size_and_every_field_offset() {
        assert_eq!(size_of::<ShviHostApiWin64>(), size_of::<ShviApi>());
        assert_eq!(size_of::<ShviHostApiWin64>(), 336);
        assert_eq!(SHVI_API_WIN64.size, 336);
        assert_eq!(SHVI_API_WIN64.abi_major, SHVI_ABI_MAJOR);
        assert_eq!(SHVI_API_WIN64.abi_minor, SHVI_ABI_MINOR);

        let pairs = [
            (
                "size",
                offset_of!(ShviHostApiWin64, size),
                offset_of!(ShviApi, size),
            ),
            (
                "abi_major",
                offset_of!(ShviHostApiWin64, abi_major),
                offset_of!(ShviApi, abi_major),
            ),
            (
                "abi_minor",
                offset_of!(ShviHostApiWin64, abi_minor),
                offset_of!(ShviApi, abi_minor),
            ),
            (
                "log",
                offset_of!(ShviHostApiWin64, log),
                offset_of!(ShviApi, log),
            ),
            (
                "game_name",
                offset_of!(ShviHostApiWin64, game_name),
                offset_of!(ShviApi, game_name),
            ),
            (
                "game_build",
                offset_of!(ShviHostApiWin64, game_build),
                offset_of!(ShviApi, game_build),
            ),
            (
                "is_blocked",
                offset_of!(ShviHostApiWin64, is_blocked),
                offset_of!(ShviApi, is_blocked),
            ),
            (
                "script_register",
                offset_of!(ShviHostApiWin64, script_register),
                offset_of!(ShviApi, script_register),
            ),
            (
                "module_unregister",
                offset_of!(ShviHostApiWin64, module_unregister),
                offset_of!(ShviApi, module_unregister),
            ),
            (
                "script_wait",
                offset_of!(ShviHostApiWin64, script_wait),
                offset_of!(ShviApi, script_wait),
            ),
            (
                "native_init",
                offset_of!(ShviHostApiWin64, native_init),
                offset_of!(ShviApi, native_init),
            ),
            (
                "native_push64",
                offset_of!(ShviHostApiWin64, native_push64),
                offset_of!(ShviApi, native_push64),
            ),
            (
                "native_call",
                offset_of!(ShviHostApiWin64, native_call),
                offset_of!(ShviApi, native_call),
            ),
            (
                "global_ptr",
                offset_of!(ShviHostApiWin64, global_ptr),
                offset_of!(ShviApi, global_ptr),
            ),
            (
                "keyboard_register",
                offset_of!(ShviHostApiWin64, keyboard_register),
                offset_of!(ShviApi, keyboard_register),
            ),
            (
                "tick_register",
                offset_of!(ShviHostApiWin64, tick_register),
                offset_of!(ShviApi, tick_register),
            ),
            (
                "world_get_all",
                offset_of!(ShviHostApiWin64, world_get_all),
                offset_of!(ShviApi, world_get_all),
            ),
            (
                "entity_ptr",
                offset_of!(ShviHostApiWin64, entity_ptr),
                offset_of!(ShviApi, entity_ptr),
            ),
            (
                "static_ptr",
                offset_of!(ShviHostApiWin64, static_ptr),
                offset_of!(ShviApi, static_ptr),
            ),
            (
                "present_register",
                offset_of!(ShviHostApiWin64, present_register),
                offset_of!(ShviApi, present_register),
            ),
            (
                "present_unregister",
                offset_of!(ShviHostApiWin64, present_unregister),
                offset_of!(ShviApi, present_unregister),
            ),
            (
                "native_exists",
                offset_of!(ShviHostApiWin64, native_exists),
                offset_of!(ShviApi, native_exists),
            ),
            (
                "script_function_call",
                offset_of!(ShviHostApiWin64, script_function_call),
                offset_of!(ShviApi, script_function_call),
            ),
            (
                "script_object_pin",
                offset_of!(ShviHostApiWin64, script_object_pin),
                offset_of!(ShviApi, script_object_pin),
            ),
            (
                "script_object_unpin",
                offset_of!(ShviHostApiWin64, script_object_unpin),
                offset_of!(ShviApi, script_object_unpin),
            ),
            (
                "hud_subtitle_show",
                offset_of!(ShviHostApiWin64, hud_subtitle_show),
                offset_of!(ShviApi, hud_subtitle_show),
            ),
            (
                "hud_subtitle_clear",
                offset_of!(ShviHostApiWin64, hud_subtitle_clear),
                offset_of!(ShviApi, hud_subtitle_clear),
            ),
            (
                "hud_help_show",
                offset_of!(ShviHostApiWin64, hud_help_show),
                offset_of!(ShviApi, hud_help_show),
            ),
            (
                "hud_help_clear",
                offset_of!(ShviHostApiWin64, hud_help_clear),
                offset_of!(ShviApi, hud_help_clear),
            ),
            (
                "script_context_enter",
                offset_of!(ShviHostApiWin64, script_context_enter),
                offset_of!(ShviApi, script_context_enter),
            ),
            (
                "script_context_leave",
                offset_of!(ShviHostApiWin64, script_context_leave),
                offset_of!(ShviApi, script_context_leave),
            ),
            (
                "script_native_task",
                offset_of!(ShviHostApiWin64, script_native_task),
                offset_of!(ShviApi, script_native_task),
            ),
            (
                "script_task_is_completed",
                offset_of!(ShviHostApiWin64, script_task_is_completed),
                offset_of!(ShviApi, script_task_is_completed),
            ),
            (
                "script_owner_tick",
                offset_of!(ShviHostApiWin64, script_owner_tick),
                offset_of!(ShviApi, script_owner_tick),
            ),
            (
                "input_block",
                offset_of!(ShviHostApiWin64, input_block),
                offset_of!(ShviApi, input_block),
            ),
            (
                "notify",
                offset_of!(ShviHostApiWin64, notify),
                offset_of!(ShviApi, notify),
            ),
            (
                "texture_load",
                offset_of!(ShviHostApiWin64, texture_load),
                offset_of!(ShviApi, texture_load),
            ),
            (
                "draw_image",
                offset_of!(ShviHostApiWin64, draw_image),
                offset_of!(ShviApi, draw_image),
            ),
            (
                "ped_create",
                offset_of!(ShviHostApiWin64, ped_create),
                offset_of!(ShviApi, ped_create),
            ),
            (
                "game_image",
                offset_of!(ShviHostApiWin64, game_image),
                offset_of!(ShviApi, game_image),
            ),
            (
                "game_find",
                offset_of!(ShviHostApiWin64, game_find),
                offset_of!(ShviApi, game_find),
            ),
            (
                "game_call",
                offset_of!(ShviHostApiWin64, game_call),
                offset_of!(ShviApi, game_call),
            ),
            (
                "game_hook",
                offset_of!(ShviHostApiWin64, game_hook),
                offset_of!(ShviApi, game_hook),
            ),
            (
                "game_unhook",
                offset_of!(ShviHostApiWin64, game_unhook),
                offset_of!(ShviApi, game_unhook),
            ),
        ];
        for (name, got, want) in pairs {
            assert_eq!(got, want, "offset mismatch on {name}");
        }
        assert_eq!(
            unsafe { CStr::from_ptr((SHVI_API_WIN64.game_name)()) }.to_bytes(),
            b"the title"
        );
    }

    #[test]
    fn resolve_synthetic_export_matches_scripthookvi_and_shvi_dlls_case_insensitively() {
        let exports = [
            ("shvi_get_api", "shviGetApi"),
            ("shvi_log", "log"),
            ("shvi_game_name", "gameName"),
            ("shvi_game_build", "gameBuild"),
            ("shvi_is_blocked", "isBlocked"),
            ("shvi_script_register", "scriptRegister"),
            ("shvi_module_unregister", "moduleUnregister"),
            ("shvi_script_wait", "scriptWait"),
            ("shvi_native_init", "nativeInit"),
            ("shvi_native_push64", "nativePush64"),
            ("shvi_native_call", "nativeCall"),
            ("shvi_global_ptr", "globalPtr"),
            ("shvi_keyboard_register", "keyboardRegister"),
            ("shvi_tick_register", "tickRegister"),
            ("shvi_world_get_all", "worldGetAll"),
            ("shvi_entity_ptr", "entityPtr"),
            ("shvi_static_ptr", "staticPtr"),
            ("shvi_present_register", "presentRegister"),
            ("shvi_present_unregister", "presentUnregister"),
            ("shvi_native_exists", "nativeExists"),
            ("shvi_script_function_call", "scriptFunctionCall"),
            ("shvi_script_object_pin", "scriptObjectPin"),
            ("shvi_script_object_unpin", "scriptObjectUnpin"),
            ("shvi_hud_subtitle_show", "hudSubtitleShow"),
            ("shvi_hud_subtitle_clear", "hudSubtitleClear"),
            ("shvi_hud_help_show", "hudHelpShow"),
            ("shvi_hud_help_clear", "hudHelpClear"),
            ("shvi_script_context_enter", "scriptContextEnter"),
            ("shvi_script_context_leave", "scriptContextLeave"),
            ("shvi_script_native_task", "scriptNativeTask"),
            ("shvi_script_task_is_completed", "scriptTaskIsCompleted"),
            ("shvi_script_owner_tick", "scriptOwnerTick"),
            ("shvi_input_block", "inputBlock"),
            ("shvi_notify", "notify"),
            ("shvi_texture_load", "textureLoad"),
            ("shvi_draw_image", "drawImage"),
            ("shvi_ped_create", "pedCreate"),
            ("shvi_game_image", "gameImage"),
            ("shvi_game_find", "gameFind"),
            ("shvi_game_call", "gameCall"),
            ("shvi_game_hook", "gameHook"),
            ("shvi_game_unhook", "gameUnhook"),
        ];
        for (prefixed, alias) in exports {
            let a = resolve_synthetic_export("ScriptHookVI.dll", prefixed)
                .unwrap_or_else(|| panic!("missing ScriptHookVI.dll!{prefixed}"));
            let b = resolve_synthetic_export("SHVI.DLL", alias)
                .unwrap_or_else(|| panic!("missing SHVI.DLL!{alias}"));
            assert_ne!(a, 0);
            assert_eq!(a, b, "alias mismatch for {prefixed}/{alias}");
        }

        let get_api: extern "win64" fn() -> *const ShviHostApiWin64 = unsafe {
            std::mem::transmute(resolve_synthetic_export("shvi.dll", "shvi_get_api").unwrap())
        };
        assert_eq!(get_api(), &raw const SHVI_API_WIN64);

        assert!(resolve_synthetic_export("ScriptHookVI.dll", "unknownSymbol").is_none());
        assert!(resolve_synthetic_export("ViceHook.dll", "shvi_log").is_none());
        assert!(resolve_synthetic_export("kernel32.dll", "shvi_log").is_none());
        assert!(resolve_synthetic_export("", "shvi_log").is_none());
    }

    #[test]
    fn win64_shvi_plugin_load_tick_fiber_keyboard_module_unregister_and_unload_roundtrip() {
        thread_local! {
            static TICKS: RefCell<u32> = const { RefCell::new(0) };
            static FIBERS: RefCell<u32> = const { RefCell::new(0) };
            static KEYS: RefCell<Vec<(u32, i32)>> = const { RefCell::new(Vec::new()) };
            static UNLOADED: RefCell<bool> = const { RefCell::new(false) };
        }

        const MODULE_BASE: usize = 0x7100_0000;

        extern "win64" fn on_tick(user: *mut c_void) {
            assert_eq!(user as usize, 0x101);
            TICKS.with(|c| *c.borrow_mut() += 1);
        }

        extern "win64" fn on_script(user: *mut c_void) {
            assert_eq!(user as usize, 0x202);
            FIBERS.with(|c| *c.borrow_mut() += 1);
            win64_script_wait(0);
            FIBERS.with(|c| *c.borrow_mut() += 1);
        }

        extern "win64" fn on_key(vk: u32, is_down: i32, user: *mut c_void) {
            assert_eq!(user as usize, 0x303);
            KEYS.with(|k| k.borrow_mut().push((vk, is_down)));
        }

        unsafe extern "win64" fn plugin_load(api: *const ShviHostApiWin64) -> i32 {
            let api = unsafe { &*api };
            assert_eq!(api.size, size_of::<ShviHostApiWin64>() as u32);
            let mut img_size = 0_usize;
            let base = unsafe { (api.game_image)(&mut img_size) };
            assert_eq!(base as usize, 0x1_4000_0000);
            assert_eq!(img_size, 0x4000);
            unsafe {
                (api.log)(c"shvi-win64-init\n".as_ptr());
                assert_eq!((api.notify)(c"shvi-toast".as_ptr(), 1500), SHVI_OK);
                assert_eq!((api.input_block)(BLOCK_KEYBOARD), SHVI_OK);
                assert_eq!(
                    (api.tick_register)(
                        MODULE_BASE as *mut c_void,
                        Some(on_tick),
                        0x101 as *mut c_void,
                    ),
                    SHVI_OK
                );
                assert_eq!(
                    (api.script_register)(
                        MODULE_BASE as *mut c_void,
                        Some(on_script),
                        0x202 as *mut c_void,
                    ),
                    SHVI_OK
                );
                assert_eq!(
                    (api.keyboard_register)(Some(on_key), 0x303 as *mut c_void),
                    SHVI_OK
                );
            }
            SHVI_OK
        }

        unsafe extern "win64" fn plugin_unload(api: *const ShviHostApiWin64) {
            assert_eq!(api, &raw const SHVI_API_WIN64);
            UNLOADED.with(|u| *u.borrow_mut() = true);
        }

        TICKS.with(|c| *c.borrow_mut() = 0);
        FIBERS.with(|c| *c.borrow_mut() = 0);
        KEYS.with(|k| k.borrow_mut().clear());
        UNLOADED.with(|u| *u.borrow_mut() = false);

        let dir = tempfile::tempdir().unwrap();
        let draw = Arc::new(draw2d::Draw2d::new());
        let host: &'static ShviHost =
            Box::leak(Box::new(ShviHost::new_isolated(0x1_4000_0000, 0x4000, 42)));
        let _bind = HostBindGuard::bind(host);
        let (tx, rx) = mpsc::channel();
        let input_client = host.input_target.state().client(1);

        let plugin = unsafe {
            try_start_win64_on_host(
                host,
                MODULE_BASE,
                plugin_load,
                Some(plugin_unload),
                tx,
                0x1_4000_0000,
                0x4000,
                42,
                draw.client(dir.path().to_path_buf(), dir.path().to_path_buf()),
                &input_client,
            )
        }
        .unwrap();

        assert_eq!(rx.try_recv().ok().as_deref(), Some("shvi-win64-init"));
        assert!(host.input_target.state().blocks_keyboard());

        plugin.tick(0.016);
        assert_eq!(TICKS.with(|c| *c.borrow()), 1);
        assert_eq!(FIBERS.with(|c| *c.borrow()), 1);

        host.input_target.state().feed_keys(&[0x73], 0);
        host.input_target.state().feed_keys(&[], 0);
        assert_eq!(KEYS.with(|k| k.borrow().clone()), [(0x73, 1), (0x73, 0)]);

        // Unregister module drops tick, suspended fiber, and keyboard callback cleanly.
        {
            let _bind = HostBindGuard::bind(host);
            super::super::unregister_module(MODULE_BASE);
        }
        plugin.tick(0.016);
        assert_eq!(TICKS.with(|c| *c.borrow()), 1);
        assert_eq!(FIBERS.with(|c| *c.borrow()), 1);
        KEYS.with(|k| k.borrow_mut().clear());
        host.input_target.state().feed_keys(&[0x74], 0);
        assert!(KEYS.with(|k| k.borrow().is_empty()));

        plugin.shutdown();
        assert!(UNLOADED.with(|u| *u.borrow()));
    }
}
