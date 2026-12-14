//! Win64 (`extern "win64"`) synthetic DLL export resolver and plugin ABI bridge
//! connecting Windows `.asi` mods directly to PengVIn's unified ViceHook host.
#![allow(dead_code)]

use std::ffi::{c_char, c_void};
use std::sync::{Once, mpsc};

use anyhow::{Result, ensure};
use pengvin_mod::session::Pad;

use super::{
    CallContext, ContextGuard, HostBindGuard, KeyboardCallback, Plugin, ScriptCallback,
    ShutdownCallback, VH_ABI_MAJOR, VH_ABI_MINOR, VH_E_INVALID_ARG, VH_E_UNSUPPORTED,
    VhHostCallbacks, VhInitFnWin64, VhKeyboardFnWin64, VhScriptFnWin64, VhShutdownFnWin64,
    VhSpawnCallback, VhSpawnCallbackWin64, VhSpawnHostFn, VhHost, api_create_texture,
    api_draw_image, api_draw_image_add, api_draw_rect, api_draw_text, api_draw_text_font,
    api_get_game_base, api_get_game_version, api_get_global_ptr, api_get_hook_version,
    api_get_native_count, api_get_script_handle_base_address, api_give_weapon, api_log_line,
    api_native_call, api_native_exists, api_native_init, api_native_push64, api_preload_textures,
    api_release_texture, api_script_wait, api_show_notification, api_world_get_all_objects,
    api_world_get_all_peds, api_world_get_all_pickups, api_world_get_all_vehicles, global_host,
    on_input_key_edge, with_or_init_host,
};
use crate::mods::{draw2d, input};

/// Complete 36-function ViceHook Win64 ABI host dispatch table matching
/// [`super::VhHostApi`] byte-for-byte.
#[repr(C)]
pub struct VhHostApiWin64 {
    pub size: u32,
    pub abi_major: u16,
    pub abi_minor: u16,
    // Fiber / lifecycle (3)
    pub script_register: unsafe extern "win64" fn(*mut c_void, Option<VhScriptFnWin64>),
    pub script_unregister: unsafe extern "win64" fn(*mut c_void),
    pub script_wait: extern "win64" fn(u32),
    // Native invoker (5)
    pub native_init: extern "win64" fn(u64),
    pub native_push64: extern "win64" fn(u64),
    pub native_call: extern "win64" fn() -> *mut u64,
    pub native_exists: extern "win64" fn(u64) -> bool,
    pub get_native_count: extern "win64" fn() -> u32,
    // Input (5)
    pub keyboard_handler_register: unsafe extern "win64" fn(Option<VhKeyboardFnWin64>),
    pub keyboard_handler_unregister: unsafe extern "win64" fn(Option<VhKeyboardFnWin64>),
    pub block_game_input: extern "win64" fn(u32),
    pub block_game_key: extern "win64" fn(u32, bool),
    pub get_pad_state: unsafe extern "win64" fn(*mut Pad) -> bool,
    // 2D overlay & textures (9)
    pub draw_rect: extern "win64" fn(f32, f32, f32, f32, u32),
    pub draw_text: unsafe extern "win64" fn(*const c_char, f32, f32, f32, u32, i32),
    pub draw_text_font: unsafe extern "win64" fn(*const c_char, f32, f32, f32, u32, i32, i32),
    pub create_texture: unsafe extern "win64" fn(*const c_char) -> i32,
    pub draw_image: extern "win64" fn(i32, f32, f32, f32, f32, f32),
    pub draw_image_add: extern "win64" fn(i32, f32, f32, f32, f32, f32, f32),
    pub preload_textures: unsafe extern "win64" fn(*const *const c_char, usize) -> u32,
    pub release_texture: extern "win64" fn(i32) -> bool,
    pub show_notification: unsafe extern "win64" fn(*const c_char),
    // Async spawning & world (4)
    pub spawn_ped: unsafe extern "win64" fn(
        u64,
        f32,
        f32,
        f32,
        f32,
        Option<VhSpawnCallbackWin64>,
        *mut c_void,
    ) -> i32,
    pub spawn_vehicle: unsafe extern "win64" fn(
        u64,
        f32,
        f32,
        f32,
        f32,
        Option<VhSpawnCallbackWin64>,
        *mut c_void,
    ) -> i32,
    pub spawn_object: unsafe extern "win64" fn(
        u64,
        f32,
        f32,
        f32,
        f32,
        Option<VhSpawnCallbackWin64>,
        *mut c_void,
    ) -> i32,
    pub give_weapon: extern "win64" fn(i32, u64, i32, bool) -> i32,
    // World pools & globals (6)
    pub get_global_ptr: extern "win64" fn(i32) -> *mut u64,
    pub world_get_all_vehicles: unsafe extern "win64" fn(*mut i32, i32) -> i32,
    pub world_get_all_peds: unsafe extern "win64" fn(*mut i32, i32) -> i32,
    pub world_get_all_objects: unsafe extern "win64" fn(*mut i32, i32) -> i32,
    pub world_get_all_pickups: unsafe extern "win64" fn(*mut i32, i32) -> i32,
    pub get_script_handle_base_address: extern "win64" fn(i32) -> *mut c_void,
    // Image & logging (4)
    pub get_game_base: extern "win64" fn() -> usize,
    pub get_game_version: extern "win64" fn() -> u32,
    pub get_hook_version: extern "win64" fn() -> u32,
    pub log_line: unsafe extern "win64" fn(*const c_char),
}

pub static VH_API_WIN64: VhHostApiWin64 = VhHostApiWin64 {
    size: size_of::<VhHostApiWin64>() as u32,
    abi_major: VH_ABI_MAJOR,
    abi_minor: VH_ABI_MINOR,
    script_register: win64_script_register,
    script_unregister: win64_script_unregister,
    script_wait: win64_script_wait,
    native_init: win64_native_init,
    native_push64: win64_native_push64,
    native_call: win64_native_call,
    native_exists: win64_native_exists,
    get_native_count: win64_get_native_count,
    keyboard_handler_register: win64_keyboard_handler_register,
    keyboard_handler_unregister: win64_keyboard_handler_unregister,
    block_game_input: win64_block_game_input,
    block_game_key: win64_block_game_key,
    get_pad_state: win64_get_pad_state,
    draw_rect: win64_draw_rect,
    draw_text: win64_draw_text,
    draw_text_font: win64_draw_text_font,
    create_texture: win64_create_texture,
    draw_image: win64_draw_image,
    draw_image_add: win64_draw_image_add,
    preload_textures: win64_preload_textures,
    release_texture: win64_release_texture,
    show_notification: win64_show_notification,
    spawn_ped: win64_spawn_ped,
    spawn_vehicle: win64_spawn_vehicle,
    spawn_object: win64_spawn_object,
    give_weapon: win64_give_weapon,
    get_global_ptr: win64_get_global_ptr,
    world_get_all_vehicles: win64_world_get_all_vehicles,
    world_get_all_peds: win64_world_get_all_peds,
    world_get_all_objects: win64_world_get_all_objects,
    world_get_all_pickups: win64_world_get_all_pickups,
    get_script_handle_base_address: win64_get_script_handle_base_address,
    get_game_base: win64_get_game_base,
    get_game_version: win64_get_game_version,
    get_hook_version: win64_get_hook_version,
    log_line: win64_log_line,
};

fn dll_basename(dll: &str) -> &str {
    dll.rsplit(['/', '\\']).next().unwrap_or(dll)
}

/// Resolves synthetic `ViceHook.dll` imports to `extern "win64"` entrypoints
/// backed directly by PengVIn's shared ViceHook host.
pub(crate) fn resolve_synthetic_export(dll: &str, symbol: &str) -> Option<usize> {
    if !dll_basename(dll).eq_ignore_ascii_case("vicehook.dll") {
        return None;
    }
    let addr = match symbol {
        // Fiber / lifecycle (3)
        "scriptRegister" | "script_register" | "vh_script_register" => {
            win64_script_register as *const () as usize
        }
        "scriptUnregister" | "script_unregister" | "vh_script_unregister" => {
            win64_script_unregister as *const () as usize
        }
        "scriptWait" | "script_wait" | "vh_script_wait" => {
            win64_script_wait as *const () as usize
        }
        // Native invoker (5)
        "nativeInit" | "native_init" | "vh_native_init" => {
            win64_native_init as *const () as usize
        }
        "nativePush64" | "native_push64" | "vh_native_push64" => {
            win64_native_push64 as *const () as usize
        }
        "nativeCall" | "native_call" | "vh_native_call" => {
            win64_native_call as *const () as usize
        }
        "nativeExists" | "native_exists" | "vh_native_exists" => {
            win64_native_exists as *const () as usize
        }
        "getNativeCount" | "get_native_count" | "vh_get_native_count" => {
            win64_get_native_count as *const () as usize
        }
        // Input (5)
        "keyboardHandlerRegister"
        | "keyboard_handler_register"
        | "vh_keyboard_handler_register" => {
            win64_keyboard_handler_register as *const () as usize
        }
        "keyboardHandlerUnregister"
        | "keyboard_handler_unregister"
        | "vh_keyboard_handler_unregister" => {
            win64_keyboard_handler_unregister as *const () as usize
        }
        "blockGameInput" | "block_game_input" | "vh_block_game_input" => {
            win64_block_game_input as *const () as usize
        }
        "blockGameKey" | "block_game_key" | "vh_block_game_key" => {
            win64_block_game_key as *const () as usize
        }
        "getPadState" | "get_pad_state" | "vh_get_pad_state" => {
            win64_get_pad_state as *const () as usize
        }
        // 2D overlay & textures (9)
        "drawRect" | "draw_rect" | "vh_draw_rect" => win64_draw_rect as *const () as usize,
        "drawText" | "draw_text" | "vh_draw_text" => win64_draw_text as *const () as usize,
        "drawTextFont" | "draw_text_font" | "vh_draw_text_font" => {
            win64_draw_text_font as *const () as usize
        }
        "createTexture" | "create_texture" | "vh_create_texture" => {
            win64_create_texture as *const () as usize
        }
        "drawImage" | "draw_image" | "vh_draw_image" => win64_draw_image as *const () as usize,
        "drawImageAdd" | "draw_image_add" | "vh_draw_image_add" => {
            win64_draw_image_add as *const () as usize
        }
        "preloadTextures" | "preload_textures" | "vh_preload_textures" => {
            win64_preload_textures as *const () as usize
        }
        "releaseTexture" | "release_texture" | "vh_release_texture" => {
            win64_release_texture as *const () as usize
        }
        "showNotification" | "show_notification" | "vh_show_notification" => {
            win64_show_notification as *const () as usize
        }
        // Async spawning & world (4)
        "spawnPed" | "spawn_ped" | "vh_spawn_ped" => win64_spawn_ped as *const () as usize,
        "spawnVehicle" | "spawn_vehicle" | "vh_spawn_vehicle" => {
            win64_spawn_vehicle as *const () as usize
        }
        "spawnObject" | "spawn_object" | "vh_spawn_object" => {
            win64_spawn_object as *const () as usize
        }
        "giveWeapon" | "give_weapon" | "vh_give_weapon" => {
            win64_give_weapon as *const () as usize
        }
        // World pools & globals (6)
        "getGlobalPtr" | "get_global_ptr" | "vh_get_global_ptr" => {
            win64_get_global_ptr as *const () as usize
        }
        "worldGetAllVehicles" | "world_get_all_vehicles" | "vh_world_get_all_vehicles" => {
            win64_world_get_all_vehicles as *const () as usize
        }
        "worldGetAllPeds" | "world_get_all_peds" | "vh_world_get_all_peds" => {
            win64_world_get_all_peds as *const () as usize
        }
        "worldGetAllObjects" | "world_get_all_objects" | "vh_world_get_all_objects" => {
            win64_world_get_all_objects as *const () as usize
        }
        "worldGetAllPickups" | "world_get_all_pickups" | "vh_world_get_all_pickups" => {
            win64_world_get_all_pickups as *const () as usize
        }
        "getScriptHandleBaseAddress"
        | "get_script_handle_base_address"
        | "vh_get_script_handle_base_address" => {
            win64_get_script_handle_base_address as *const () as usize
        }
        // Image & logging (4)
        "getGameBase" | "get_game_base" | "vh_get_game_base" => {
            win64_get_game_base as *const () as usize
        }
        "getGameVersion" | "get_game_version" | "vh_get_game_version" => {
            win64_get_game_version as *const () as usize
        }
        "getHookVersion" | "get_hook_version" | "vh_get_hook_version" => {
            win64_get_hook_version as *const () as usize
        }
        "logLine" | "log_line" | "vh_log_line" => win64_log_line as *const () as usize,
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

/// Probes a mapped Win64 PE image at `base` for `vicehook_init` / `vh_plugin_init`
/// and starts the plugin against PengVIn's shared ViceHook host when present.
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
    let init = (unsafe { resolve_pe_fn::<VhInitFnWin64>(base, image_size, "vicehook_init") })
        .or_else(|| unsafe { resolve_pe_fn::<VhInitFnWin64>(base, image_size, "vh_plugin_init") });
    let Some(init) = init else {
        return Ok(None);
    };
    let shutdown = (unsafe {
        resolve_pe_fn::<VhShutdownFnWin64>(base, image_size, "vicehook_shutdown")
    })
    .or_else(|| unsafe {
        resolve_pe_fn::<VhShutdownFnWin64>(base, image_size, "vh_plugin_shutdown")
    });
    unsafe {
        try_start_win64_on_host(
            global_host(),
            base,
            init,
            shutdown,
            lines,
            title_base,
            info.timestamp,
            draw2d,
            input,
        )
        .map(Some)
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn try_start_win64_on_host(
    host: &'static VhHost,
    module_base: usize,
    init: VhInitFnWin64,
    shutdown: Option<VhShutdownFnWin64>,
    lines: mpsc::Sender<String>,
    title_base: usize,
    version: u32,
    draw2d: draw2d::Client,
    input: &input::Client,
) -> Result<Plugin> {
    host.reopen_if_empty();
    host.configure_image(title_base, version);

    let plugin_id = host.insert_plugin(lines, draw2d, shutdown.map(ShutdownCallback::Win64));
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
            module: module_base,
        });
        // SAFETY: `VH_API_WIN64` is static and valid for the process lifetime.
        unsafe { init(&raw const VH_API_WIN64) }
    };
    ensure!(accepted, "ViceHook Win64 plugin initialization returned false");

    cleanup.active = false;
    drop(cleanup);

    Ok(Plugin {
        host,
        plugin_id,
        closed: Once::new(),
    })
}

// ---------------------------------------------------------------------------
// 36 `extern "win64"` forwarding entrypoints
// ---------------------------------------------------------------------------

fn cstr_ptr_ok(ptr: *const c_char) -> bool {
    ptr.is_null() || crate::title_read::is_readable(ptr as usize, 1)
}

unsafe extern "win64" fn win64_script_register(
    module: *mut c_void,
    func: Option<VhScriptFnWin64>,
) {
    let Some(func) = func else {
        return;
    };
    with_or_init_host(|host| {
        host.register_script(module as usize, ScriptCallback::Win64(func));
    });
}

unsafe extern "win64" fn win64_script_unregister(module: *mut c_void) {
    if module.is_null() {
        return;
    }
    with_or_init_host(|host| {
        host.unregister_module(module as usize);
    });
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

extern "win64" fn win64_native_exists(hash: u64) -> bool {
    api_native_exists(hash)
}

extern "win64" fn win64_get_native_count() -> u32 {
    api_get_native_count()
}

unsafe extern "win64" fn win64_keyboard_handler_register(func: Option<VhKeyboardFnWin64>) {
    let Some(func) = func else {
        return;
    };
    with_or_init_host(|host| {
        host.register_keyboard(KeyboardCallback::Win64(func));
    });
}

unsafe extern "win64" fn win64_keyboard_handler_unregister(func: Option<VhKeyboardFnWin64>) {
    let Some(func) = func else {
        return;
    };
    with_or_init_host(|host| {
        host.unregister_keyboard(func as *const () as usize);
    });
}

extern "win64" fn win64_block_game_input(flags: u32) {
    with_or_init_host(|host| host.input_target.state().block(flags));
}

extern "win64" fn win64_block_game_key(vk: u32, blocked: bool) {
    with_or_init_host(|host| host.set_key_blocked(vk, blocked));
}

unsafe extern "win64" fn win64_get_pad_state(out: *mut Pad) -> bool {
    if out.is_null() {
        return false;
    }
    let Some(pad) = with_or_init_host(|host| host.input_target.state().pad_state()) else {
        return false;
    };
    // SAFETY: `out` was verified non-null and points to writable `Pad` storage.
    unsafe { out.write(pad) };
    true
}

extern "win64" fn win64_draw_rect(x: f32, y: f32, w: f32, h: f32, rgba: u32) {
    api_draw_rect(x, y, w, h, rgba);
}

unsafe extern "win64" fn win64_draw_text(
    utf8: *const c_char,
    x: f32,
    y: f32,
    size: f32,
    rgba: u32,
    align: i32,
) {
    if !cstr_ptr_ok(utf8) {
        return;
    }
    unsafe { api_draw_text(utf8, x, y, size, rgba, align) };
}

unsafe extern "win64" fn win64_draw_text_font(
    utf8: *const c_char,
    x: f32,
    y: f32,
    size: f32,
    rgba: u32,
    align: i32,
    font_id: i32,
) {
    if !cstr_ptr_ok(utf8) {
        return;
    }
    unsafe { api_draw_text_font(utf8, x, y, size, rgba, align, font_id) };
}

unsafe extern "win64" fn win64_create_texture(utf8_path: *const c_char) -> i32 {
    if !cstr_ptr_ok(utf8_path) {
        return -1;
    }
    unsafe { api_create_texture(utf8_path) }
}

extern "win64" fn win64_draw_image(tex_id: i32, x: f32, y: f32, w: f32, h: f32, opacity: f32) {
    api_draw_image(tex_id, x, y, w, h, opacity);
}

extern "win64" fn win64_draw_image_add(
    tex_id: i32,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    rotation: f32,
    opacity: f32,
) {
    api_draw_image_add(tex_id, x, y, w, h, rotation, opacity);
}

unsafe extern "win64" fn win64_preload_textures(
    paths: *const *const c_char,
    count: usize,
) -> u32 {
    if paths.is_null() || count == 0 || !crate::title_read::is_readable(paths as usize, size_of::<*const c_char>()) {
        return 0;
    }
    unsafe { api_preload_textures(paths, count) }
}

extern "win64" fn win64_release_texture(tex_id: i32) -> bool {
    api_release_texture(tex_id)
}

unsafe extern "win64" fn win64_show_notification(utf8: *const c_char) {
    if !cstr_ptr_ok(utf8) {
        return;
    }
    unsafe { api_show_notification(utf8) };
}

extern "C" fn spawn_cb_win64_trampoline(entity_handle: i32, user: *mut c_void) {
    if user.is_null() {
        return;
    }
    // SAFETY: allocated by `dispatch_spawn_win64` and invoked once on spawn completion.
    let boxed = unsafe { Box::from_raw(user.cast::<(VhSpawnCallbackWin64, usize)>()) };
    (boxed.0)(entity_handle, boxed.1 as *mut c_void);
}

#[allow(clippy::too_many_arguments)]
unsafe fn dispatch_spawn_win64(
    select: impl FnOnce(&VhHostCallbacks) -> Option<VhSpawnHostFn>,
    model_hash: u64,
    x: f32,
    y: f32,
    z: f32,
    heading: f32,
    callback: Option<VhSpawnCallbackWin64>,
    user: *mut c_void,
) -> i32 {
    let Some(handler) = with_or_init_host(|host| select(&host.lock().callbacks)) else {
        return VH_E_UNSUPPORTED;
    };
    if model_hash == 0 || !x.is_finite() || !y.is_finite() || !z.is_finite() || !heading.is_finite()
    {
        return VH_E_INVALID_ARG;
    }
    match callback {
        Some(cb) => {
            let boxed = Box::into_raw(Box::new((cb, user as usize)));
            // SAFETY: trampoline unpacks `boxed` and invokes the Win64 callback.
            let rc = unsafe {
                handler(
                    model_hash,
                    x,
                    y,
                    z,
                    heading,
                    Some(spawn_cb_win64_trampoline as VhSpawnCallback),
                    boxed.cast(),
                )
            };
            if rc < 0 {
                // SAFETY: host rejected the request so the trampoline will not run.
                unsafe { drop(Box::from_raw(boxed)) };
            }
            rc
        }
        None => unsafe { handler(model_hash, x, y, z, heading, None, user) },
    }
}

unsafe extern "win64" fn win64_spawn_ped(
    model_hash: u64,
    x: f32,
    y: f32,
    z: f32,
    heading: f32,
    callback: Option<VhSpawnCallbackWin64>,
    user: *mut c_void,
) -> i32 {
    unsafe {
        dispatch_spawn_win64(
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

unsafe extern "win64" fn win64_spawn_vehicle(
    model_hash: u64,
    x: f32,
    y: f32,
    z: f32,
    heading: f32,
    callback: Option<VhSpawnCallbackWin64>,
    user: *mut c_void,
) -> i32 {
    unsafe {
        dispatch_spawn_win64(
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

unsafe extern "win64" fn win64_spawn_object(
    model_hash: u64,
    x: f32,
    y: f32,
    z: f32,
    heading: f32,
    callback: Option<VhSpawnCallbackWin64>,
    user: *mut c_void,
) -> i32 {
    unsafe {
        dispatch_spawn_win64(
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

extern "win64" fn win64_give_weapon(
    ped_handle: i32,
    weapon_hash: u64,
    ammo: i32,
    equip_now: bool,
) -> i32 {
    api_give_weapon(ped_handle, weapon_hash, ammo, equip_now)
}

extern "win64" fn win64_get_global_ptr(index: i32) -> *mut u64 {
    api_get_global_ptr(index)
}

unsafe extern "win64" fn win64_world_get_all_vehicles(out: *mut i32, capacity: i32) -> i32 {
    unsafe { api_world_get_all_vehicles(out, capacity) }
}

unsafe extern "win64" fn win64_world_get_all_peds(out: *mut i32, capacity: i32) -> i32 {
    unsafe { api_world_get_all_peds(out, capacity) }
}

unsafe extern "win64" fn win64_world_get_all_objects(out: *mut i32, capacity: i32) -> i32 {
    unsafe { api_world_get_all_objects(out, capacity) }
}

unsafe extern "win64" fn win64_world_get_all_pickups(out: *mut i32, capacity: i32) -> i32 {
    unsafe { api_world_get_all_pickups(out, capacity) }
}

extern "win64" fn win64_get_script_handle_base_address(handle: i32) -> *mut c_void {
    api_get_script_handle_base_address(handle)
}

extern "win64" fn win64_get_game_base() -> usize {
    api_get_game_base()
}

extern "win64" fn win64_get_game_version() -> u32 {
    api_get_game_version()
}

extern "win64" fn win64_get_hook_version() -> u32 {
    api_get_hook_version()
}

unsafe extern "win64" fn win64_log_line(msg: *const c_char) {
    if !cstr_ptr_ok(msg) {
        return;
    }
    unsafe { api_log_line(msg) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::mem::offset_of;
    use std::sync::Arc;

    use pengvin_mod::session::{BLOCK_KEYBOARD, BLOCK_PAD_NAV};

    use super::super::VhHostApi;

    #[test]
    fn vh_host_api_win64_matches_sysv_size_and_every_field_offset() {
        assert_eq!(size_of::<VhHostApiWin64>(), size_of::<VhHostApi>());
        assert_eq!(size_of::<VhHostApiWin64>(), 296);
        assert_eq!(VH_API_WIN64.size, 296);
        assert_eq!(VH_API_WIN64.abi_major, VH_ABI_MAJOR);
        assert_eq!(VH_API_WIN64.abi_minor, VH_ABI_MINOR);
        assert_eq!((VH_API_WIN64.get_hook_version)(), 0x0001_0000);

        let pairs = [
            (
                "size",
                offset_of!(VhHostApiWin64, size),
                offset_of!(VhHostApi, size),
            ),
            (
                "abi_major",
                offset_of!(VhHostApiWin64, abi_major),
                offset_of!(VhHostApi, abi_major),
            ),
            (
                "abi_minor",
                offset_of!(VhHostApiWin64, abi_minor),
                offset_of!(VhHostApi, abi_minor),
            ),
            (
                "script_register",
                offset_of!(VhHostApiWin64, script_register),
                offset_of!(VhHostApi, script_register),
            ),
            (
                "script_unregister",
                offset_of!(VhHostApiWin64, script_unregister),
                offset_of!(VhHostApi, script_unregister),
            ),
            (
                "script_wait",
                offset_of!(VhHostApiWin64, script_wait),
                offset_of!(VhHostApi, script_wait),
            ),
            (
                "native_init",
                offset_of!(VhHostApiWin64, native_init),
                offset_of!(VhHostApi, native_init),
            ),
            (
                "native_push64",
                offset_of!(VhHostApiWin64, native_push64),
                offset_of!(VhHostApi, native_push64),
            ),
            (
                "native_call",
                offset_of!(VhHostApiWin64, native_call),
                offset_of!(VhHostApi, native_call),
            ),
            (
                "native_exists",
                offset_of!(VhHostApiWin64, native_exists),
                offset_of!(VhHostApi, native_exists),
            ),
            (
                "get_native_count",
                offset_of!(VhHostApiWin64, get_native_count),
                offset_of!(VhHostApi, get_native_count),
            ),
            (
                "keyboard_handler_register",
                offset_of!(VhHostApiWin64, keyboard_handler_register),
                offset_of!(VhHostApi, keyboard_handler_register),
            ),
            (
                "keyboard_handler_unregister",
                offset_of!(VhHostApiWin64, keyboard_handler_unregister),
                offset_of!(VhHostApi, keyboard_handler_unregister),
            ),
            (
                "block_game_input",
                offset_of!(VhHostApiWin64, block_game_input),
                offset_of!(VhHostApi, block_game_input),
            ),
            (
                "block_game_key",
                offset_of!(VhHostApiWin64, block_game_key),
                offset_of!(VhHostApi, block_game_key),
            ),
            (
                "get_pad_state",
                offset_of!(VhHostApiWin64, get_pad_state),
                offset_of!(VhHostApi, get_pad_state),
            ),
            (
                "draw_rect",
                offset_of!(VhHostApiWin64, draw_rect),
                offset_of!(VhHostApi, draw_rect),
            ),
            (
                "draw_text",
                offset_of!(VhHostApiWin64, draw_text),
                offset_of!(VhHostApi, draw_text),
            ),
            (
                "draw_text_font",
                offset_of!(VhHostApiWin64, draw_text_font),
                offset_of!(VhHostApi, draw_text_font),
            ),
            (
                "create_texture",
                offset_of!(VhHostApiWin64, create_texture),
                offset_of!(VhHostApi, create_texture),
            ),
            (
                "draw_image",
                offset_of!(VhHostApiWin64, draw_image),
                offset_of!(VhHostApi, draw_image),
            ),
            (
                "draw_image_add",
                offset_of!(VhHostApiWin64, draw_image_add),
                offset_of!(VhHostApi, draw_image_add),
            ),
            (
                "preload_textures",
                offset_of!(VhHostApiWin64, preload_textures),
                offset_of!(VhHostApi, preload_textures),
            ),
            (
                "release_texture",
                offset_of!(VhHostApiWin64, release_texture),
                offset_of!(VhHostApi, release_texture),
            ),
            (
                "show_notification",
                offset_of!(VhHostApiWin64, show_notification),
                offset_of!(VhHostApi, show_notification),
            ),
            (
                "spawn_ped",
                offset_of!(VhHostApiWin64, spawn_ped),
                offset_of!(VhHostApi, spawn_ped),
            ),
            (
                "spawn_vehicle",
                offset_of!(VhHostApiWin64, spawn_vehicle),
                offset_of!(VhHostApi, spawn_vehicle),
            ),
            (
                "spawn_object",
                offset_of!(VhHostApiWin64, spawn_object),
                offset_of!(VhHostApi, spawn_object),
            ),
            (
                "give_weapon",
                offset_of!(VhHostApiWin64, give_weapon),
                offset_of!(VhHostApi, give_weapon),
            ),
            (
                "get_global_ptr",
                offset_of!(VhHostApiWin64, get_global_ptr),
                offset_of!(VhHostApi, get_global_ptr),
            ),
            (
                "world_get_all_vehicles",
                offset_of!(VhHostApiWin64, world_get_all_vehicles),
                offset_of!(VhHostApi, world_get_all_vehicles),
            ),
            (
                "world_get_all_peds",
                offset_of!(VhHostApiWin64, world_get_all_peds),
                offset_of!(VhHostApi, world_get_all_peds),
            ),
            (
                "world_get_all_objects",
                offset_of!(VhHostApiWin64, world_get_all_objects),
                offset_of!(VhHostApi, world_get_all_objects),
            ),
            (
                "world_get_all_pickups",
                offset_of!(VhHostApiWin64, world_get_all_pickups),
                offset_of!(VhHostApi, world_get_all_pickups),
            ),
            (
                "get_script_handle_base_address",
                offset_of!(VhHostApiWin64, get_script_handle_base_address),
                offset_of!(VhHostApi, get_script_handle_base_address),
            ),
            (
                "get_game_base",
                offset_of!(VhHostApiWin64, get_game_base),
                offset_of!(VhHostApi, get_game_base),
            ),
            (
                "get_game_version",
                offset_of!(VhHostApiWin64, get_game_version),
                offset_of!(VhHostApi, get_game_version),
            ),
            (
                "get_hook_version",
                offset_of!(VhHostApiWin64, get_hook_version),
                offset_of!(VhHostApi, get_hook_version),
            ),
            (
                "log_line",
                offset_of!(VhHostApiWin64, log_line),
                offset_of!(VhHostApi, log_line),
            ),
        ];
        for (name, got, want) in pairs {
            assert_eq!(got, want, "offset mismatch on {name}");
        }
    }

    #[test]
    fn resolve_synthetic_export_matches_all_36_exports_case_insensitively_and_rejects_others() {
        let all_36 = [
            ("scriptRegister", "script_register", "vh_script_register"),
            (
                "scriptUnregister",
                "script_unregister",
                "vh_script_unregister",
            ),
            ("scriptWait", "script_wait", "vh_script_wait"),
            ("nativeInit", "native_init", "vh_native_init"),
            ("nativePush64", "native_push64", "vh_native_push64"),
            ("nativeCall", "native_call", "vh_native_call"),
            ("nativeExists", "native_exists", "vh_native_exists"),
            ("getNativeCount", "get_native_count", "vh_get_native_count"),
            (
                "keyboardHandlerRegister",
                "keyboard_handler_register",
                "vh_keyboard_handler_register",
            ),
            (
                "keyboardHandlerUnregister",
                "keyboard_handler_unregister",
                "vh_keyboard_handler_unregister",
            ),
            ("blockGameInput", "block_game_input", "vh_block_game_input"),
            ("blockGameKey", "block_game_key", "vh_block_game_key"),
            ("getPadState", "get_pad_state", "vh_get_pad_state"),
            ("drawRect", "draw_rect", "vh_draw_rect"),
            ("drawText", "draw_text", "vh_draw_text"),
            ("drawTextFont", "draw_text_font", "vh_draw_text_font"),
            ("createTexture", "create_texture", "vh_create_texture"),
            ("drawImage", "draw_image", "vh_draw_image"),
            ("drawImageAdd", "draw_image_add", "vh_draw_image_add"),
            (
                "preloadTextures",
                "preload_textures",
                "vh_preload_textures",
            ),
            ("releaseTexture", "release_texture", "vh_release_texture"),
            (
                "showNotification",
                "show_notification",
                "vh_show_notification",
            ),
            ("spawnPed", "spawn_ped", "vh_spawn_ped"),
            ("spawnVehicle", "spawn_vehicle", "vh_spawn_vehicle"),
            ("spawnObject", "spawn_object", "vh_spawn_object"),
            ("giveWeapon", "give_weapon", "vh_give_weapon"),
            ("getGlobalPtr", "get_global_ptr", "vh_get_global_ptr"),
            (
                "worldGetAllVehicles",
                "world_get_all_vehicles",
                "vh_world_get_all_vehicles",
            ),
            (
                "worldGetAllPeds",
                "world_get_all_peds",
                "vh_world_get_all_peds",
            ),
            (
                "worldGetAllObjects",
                "world_get_all_objects",
                "vh_world_get_all_objects",
            ),
            (
                "worldGetAllPickups",
                "world_get_all_pickups",
                "vh_world_get_all_pickups",
            ),
            (
                "getScriptHandleBaseAddress",
                "get_script_handle_base_address",
                "vh_get_script_handle_base_address",
            ),
            ("getGameBase", "get_game_base", "vh_get_game_base"),
            ("getGameVersion", "get_game_version", "vh_get_game_version"),
            ("getHookVersion", "get_hook_version", "vh_get_hook_version"),
            ("logLine", "log_line", "vh_log_line"),
        ];
        assert_eq!(all_36.len(), 36);

        for (camel, snake, prefixed) in all_36 {
            let a = resolve_synthetic_export("ViceHook.dll", camel)
                .unwrap_or_else(|| panic!("missing camelCase export {camel}"));
            let b = resolve_synthetic_export("vicehook.dll", snake)
                .unwrap_or_else(|| panic!("missing snake_case export {snake}"));
            let c = resolve_synthetic_export("VICEHOOK.DLL", prefixed)
                .unwrap_or_else(|| panic!("missing vh_ export {prefixed}"));
            assert_ne!(a, 0);
            assert_eq!(a, b, "alias mismatch between {camel} and {snake}");
            assert_eq!(a, c, "alias mismatch between {camel} and {prefixed}");
        }

        assert!(resolve_synthetic_export("ViceHook.dll", "nonExistentExport").is_none());
        assert!(resolve_synthetic_export("kernel32.dll", "scriptRegister").is_none());
        assert!(resolve_synthetic_export("shvi.dll", "scriptRegister").is_none());
        assert!(resolve_synthetic_export("", "scriptRegister").is_none());
    }

    #[test]
    fn win64_vicehook_script_keyboard_input_draw_spawn_and_module_unload_roundtrip() {
        thread_local! {
            static FIBER_STEPS: RefCell<u32> = const { RefCell::new(0) };
            static KEYS: RefCell<Vec<(u32, bool)>> = const { RefCell::new(Vec::new()) };
            static SHUTDOWN: RefCell<bool> = const { RefCell::new(false) };
        }

        const MODULE_BASE: usize = 0x7000_0000;

        extern "win64" fn script_main() {
            FIBER_STEPS.with(|c| *c.borrow_mut() += 1);
            win64_draw_rect(10.0, 20.0, 30.0, 40.0, 0xFFFF_00FF);
            unsafe {
                win64_draw_text(c"vh-win64".as_ptr(), 1.0, 2.0, 14.0, 0xFFFF_FFFF, 0);
                win64_show_notification(c"vh-toast".as_ptr());
                win64_log_line(c"vh-win64-log\n".as_ptr());
            }
            win64_script_wait(0);
            FIBER_STEPS.with(|c| *c.borrow_mut() += 1);
        }

        extern "win64" fn on_key(
            key: u32,
            _repeats: u16,
            _scan: u8,
            _ext: bool,
            _alt: bool,
            _was_down: bool,
            is_up: bool,
        ) {
            KEYS.with(|k| k.borrow_mut().push((key, !is_up)));
        }

        extern "win64" fn on_spawn_done(handle: i32, user: *mut c_void) {
            unsafe { *user.cast::<i32>() = handle };
        }

        unsafe extern "win64" fn fake_init(api: *const VhHostApiWin64) -> bool {
            let api = unsafe { &*api };
            assert_eq!(api.size, size_of::<VhHostApiWin64>() as u32);
            unsafe {
                (api.script_register)(MODULE_BASE as *mut c_void, Some(script_main));
                (api.keyboard_handler_register)(Some(on_key));
            }
            (api.block_game_input)(BLOCK_KEYBOARD | BLOCK_PAD_NAV);
            (api.block_game_key)(0x74, true);
            true
        }

        unsafe extern "win64" fn fake_shutdown() {
            SHUTDOWN.with(|s| *s.borrow_mut() = true);
        }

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

        FIBER_STEPS.with(|c| *c.borrow_mut() = 0);
        KEYS.with(|k| k.borrow_mut().clear());
        SHUTDOWN.with(|s| *s.borrow_mut() = false);

        let dir = tempfile::tempdir().unwrap();
        let draw = Arc::new(draw2d::Draw2d::new());
        let host: &'static VhHost = Box::leak(Box::new(VhHost::new_isolated(0x1_4000_0000, 7)));
        let _bind = HostBindGuard::bind(host);
        host.lock().callbacks.spawn_vehicle = Some(fake_spawn);
        let (tx, rx) = mpsc::channel();
        let input_client = host.input_target.state().client(1);

        let plugin = unsafe {
            try_start_win64_on_host(
                host,
                MODULE_BASE,
                fake_init,
                Some(fake_shutdown),
                tx,
                0x1_4000_0000,
                7,
                draw.client(dir.path().to_path_buf(), dir.path().to_path_buf()),
                &input_client,
            )
        }
        .unwrap();

        assert!(host.input_target.state().blocks_keyboard());
        assert!(plugin.captures(0x74));

        // Pad state & Win64 spawn callback roundtrip.
        {
            let _bind = HostBindGuard::bind(host);
            let sample = Pad {
                buttons: input::A,
                ..Pad::default()
            };
            host.input_target.state().update_pad(Some(sample));
            let mut got_pad = Pad::default();
            assert!(unsafe { win64_get_pad_state(&raw mut got_pad) });
            assert_eq!(got_pad, sample);

            let mut spawned = 0_i32;
            let rc = unsafe {
                win64_spawn_vehicle(
                    0x1234,
                    1.0,
                    2.0,
                    3.0,
                    90.0,
                    Some(on_spawn_done),
                    std::ptr::from_mut(&mut spawned).cast(),
                )
            };
            assert_eq!(rc, 0x1234);
            assert_eq!(spawned, 0x1234);
        }

        // Tick 1 runs fiber until `scriptWait(0)`, queuing draw commands and log.
        plugin.tick(0.016);
        assert_eq!(FIBER_STEPS.with(|c| *c.borrow()), 1);
        assert_eq!(rx.try_recv().ok().as_deref(), Some("vh-win64-log"));

        // Keyboard edges dispatch to Win64 handler.
        host.input_target.state().feed_keys(&[0x75], 0);
        host.input_target.state().feed_keys(&[], 0);
        assert_eq!(KEYS.with(|k| k.borrow().clone()), [(0x75, true), (0x75, false)]);

        // Unregistering module drops BOTH remaining fiber and keyboard handler cleanly.
        {
            let _bind = HostBindGuard::bind(host);
            super::super::unregister_module(MODULE_BASE);
        }
        plugin.tick(0.016);
        assert_eq!(FIBER_STEPS.with(|c| *c.borrow()), 1);
        KEYS.with(|k| k.borrow_mut().clear());
        host.input_target.state().feed_keys(&[0x76], 0);
        assert!(KEYS.with(|k| k.borrow().is_empty()));

        plugin.shutdown();
        assert!(SHUTDOWN.with(|s| *s.borrow()));
    }
}
