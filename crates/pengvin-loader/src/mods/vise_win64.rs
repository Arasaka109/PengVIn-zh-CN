//! Win64 (`extern "win64"`) ABI bridge connecting mapped Windows `.asi` plugins
//! directly to PengVIn's unified VISE 1.1–1.5 host without duplicating state.
//!
//! On x86-64 Windows, `View` (`{ data: *const u8, len: usize }`, 16 bytes) is
//! passed by hidden pointer, whereas System V `extern "C"` passes it in two
//! registers. Every callback exported to or invoked from a Windows PE image
//! uses a real `extern "win64"` wrapper rather than transmuting ABI boundaries.
#![allow(dead_code)]

use std::ffi::{c_char, c_void};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};

use anyhow::{Context as _, Result, ensure};
use pengvin_mod::hud::MeshVertex;

use super::{
    Action, Bus, Call, Client, Handle, HudWin64, INVALID, Image, Info, KeyWin64, OK, Overlay,
    Plugin, PluginApi, TickWin64, UNAVAILABLE, UNSUPPORTED, UiFnWin64, View, client, events,
    fibers, register, ui,
};

pub(super) type EventWin64 = extern "win64" fn(usize, View, View);
pub(super) type ScriptWin64 = extern "win64" fn(usize);
pub(super) type RemoveWin64 = unsafe extern "win64" fn(usize, Handle) -> i32;
pub(super) type InitWin64 = unsafe extern "win64" fn(&ApiWin64, *mut Info) -> i32;
pub(super) type StopWin64 = unsafe extern "win64" fn(&ApiWin64);
pub(super) type WatchWin64 = unsafe extern "win64" fn(View) -> i32;

pub(super) type ShapeWin64 =
    unsafe extern "win64" fn(usize, f32, f32, f32, f32, f32, f32, f32, f32, f32);
pub(super) type OutlineWin64 =
    unsafe extern "win64" fn(usize, f32, f32, f32, f32, f32, f32, f32, f32, f32, f32);

/// Returns whether `[ptr, ptr + len)` is committed and readable memory so
/// malformed plugin views fail closed instead of faulting host code.
pub(super) fn view_mem_ok(ptr: usize, len: usize) -> bool {
    if len == 0 {
        return true;
    }
    let Some(end) = ptr.checked_add(len) else {
        return false;
    };
    if let Some(info) = pengvin_linux::mem::query(ptr)
        && info.state == pengvin_linux::mem::State::Committed
        && info.run.end >= end
        && matches!(
            info.access,
            pengvin_linux::mem::Access::Read
                | pengvin_linux::mem::Access::ReadWrite
                | pengvin_linux::mem::Access::ReadExecute
                | pengvin_linux::mem::Access::ReadWriteExecute
        )
    {
        return true;
    }
    crate::title_read::is_readable(ptr, len)
}

/// Safely borrows a UTF-8 `View` supplied by a Win64 plugin after verifying
/// length bounds, non-nullity, and readable backing pages.
///
/// # Safety
/// The plugin must keep the backing bytes alive and immutable for the duration
/// of the synchronous host call.
pub(super) unsafe fn view_text<'a>(view: &View, limit: usize) -> Option<&'a str> {
    if view.len == 0 {
        return Some("");
    }
    if view.data.is_null() || view.len > limit || !view_mem_ok(view.data as usize, view.len) {
        return None;
    }
    // SAFETY: `view_mem_ok` proved `[data, data + len)` readable and the caller
    // guarantees the view stays valid for this call.
    std::str::from_utf8(unsafe { std::slice::from_raw_parts(view.data, view.len) }).ok()
}

/// Validates a `PluginInfo` metadata view, accepting empty views or readable
/// UTF-8/lossy byte slices up to `limit` bytes.
unsafe fn info_view_string(view: &View, limit: usize) -> Option<String> {
    if view.len == 0 {
        return Some(String::new());
    }
    if view.data.is_null() || view.len > limit || !view_mem_ok(view.data as usize, view.len) {
        return None;
    }
    // SAFETY: `view_mem_ok` proved `[data, data + len)` readable for this call.
    let bytes = unsafe { std::slice::from_raw_parts(view.data, view.len) };
    Some(String::from_utf8_lossy(bytes).into_owned())
}

/// Probes whether a non-null C-string pointer is readable at least at its
/// leading byte (or null, which callers treat as absent).
fn cstr_ptr_ok(ptr: *const c_char) -> bool {
    ptr.is_null() || view_mem_ok(ptr as usize, 1)
}

// ---------------------------------------------------------------------------
// Win64 `vise_host_api_v1` (ABI 1.1–1.5)
// ---------------------------------------------------------------------------

#[repr(C)]
pub(super) struct ApiWin64 {
    pub(super) size: u32,
    pub(super) major: u16,
    pub(super) minor: u16,
    pub(super) ctx: usize,
    pub(super) log: unsafe extern "win64" fn(usize, u32, View),
    pub(super) register_tick:
        unsafe extern "win64" fn(usize, Option<TickWin64>, usize, *mut Handle) -> i32,
    pub(super) unregister_tick: RemoveWin64,
    pub(super) query: unsafe extern "win64" fn(usize, View, *mut i32) -> i32,
    pub(super) register_ui:
        unsafe extern "win64" fn(usize, View, Option<UiFnWin64>, usize, *mut Handle) -> i32,
    pub(super) unregister_ui: RemoveWin64,
    pub(super) invoke: unsafe extern "win64" fn(usize, u64, *mut Call) -> i32,
    pub(super) interface: unsafe extern "win64" fn(usize, u32, u32, *mut Call) -> i32,
    pub(super) resolve: unsafe extern "win64" fn(usize, View, *mut u64) -> i32,
    pub(super) menu: unsafe extern "win64" fn(usize, *mut i32) -> i32,
    pub(super) target: unsafe extern "win64" fn(usize, *mut Image) -> i32,
    pub(super) subscribe:
        unsafe extern "win64" fn(usize, View, Option<EventWin64>, usize, *mut Handle) -> i32,
    pub(super) unsubscribe: RemoveWin64,
    pub(super) emit: unsafe extern "win64" fn(usize, View, View, u32) -> i32,
    pub(super) script:
        unsafe extern "win64" fn(usize, Option<ScriptWin64>, usize, *mut Handle) -> i32,
    pub(super) unscript: RemoveWin64,
    pub(super) wait: extern "win64" fn(usize, f64) -> i32,
    pub(super) hud: unsafe extern "win64" fn(usize, Option<HudWin64>, usize, *mut Handle) -> i32,
    pub(super) unhud: RemoveWin64,
    pub(super) key: unsafe extern "win64" fn(usize, Option<KeyWin64>, usize, *mut Handle) -> i32,
    pub(super) unkey: RemoveWin64,
    pub(super) pause: unsafe extern "win64" fn(usize, *const c_void, *mut Handle) -> i32,
    pub(super) unpause: RemoveWin64,
    pub(super) set_page: unsafe extern "win64" fn(usize, Handle, i32) -> i32,
    pub(super) return_page: RemoveWin64,
}

impl ApiWin64 {
    pub(super) fn new(c: &Client) -> Self {
        Self {
            size: size_of::<Self>() as u32,
            major: 1,
            minor: 5,
            ctx: std::ptr::from_ref(c) as usize,
            log: win64_log,
            register_tick: win64_tick,
            unregister_tick: win64_remove,
            query: win64_query,
            register_ui: win64_register_ui,
            unregister_ui: win64_unregister_ui,
            invoke: win64_invoke,
            interface: win64_invoke_interface,
            resolve: win64_resolve,
            menu: win64_menu,
            target: win64_target,
            subscribe: win64_subscribe,
            unsubscribe: win64_unsubscribe,
            emit: win64_emit,
            script: win64_register_script,
            unscript: win64_unregister_script,
            wait: win64_wait,
            hud: win64_hud,
            unhud: win64_remove,
            key: win64_key,
            unkey: win64_remove,
            pause: win64_register_pause_entry,
            unpause: win64_unregister_pause_entry,
            set_page: win64_set_pause_page_active,
            return_page: win64_return_to_pause_entry,
        }
    }
}

unsafe extern "win64" fn win64_log(ctx: usize, _level: u32, line: View) {
    if ctx == 0 {
        return;
    }
    if let Some(s) = unsafe { view_text(&line, 1024 * 1024) } {
        let _ = unsafe { client(ctx) }.lines.send(s.to_owned());
    }
}

unsafe extern "win64" fn win64_tick(
    ctx: usize,
    f: Option<TickWin64>,
    user: usize,
    out: *mut Handle,
) -> i32 {
    if ctx == 0 {
        return INVALID;
    }
    unsafe { register(ctx, user, f.map(Action::TickWin64), out) }
}

unsafe extern "win64" fn win64_key(
    ctx: usize,
    f: Option<KeyWin64>,
    user: usize,
    out: *mut Handle,
) -> i32 {
    if ctx == 0 {
        return INVALID;
    }
    unsafe { register(ctx, user, f.map(Action::KeyWin64), out) }
}

unsafe extern "win64" fn win64_hud(
    ctx: usize,
    f: Option<HudWin64>,
    user: usize,
    out: *mut Handle,
) -> i32 {
    if ctx == 0 {
        return INVALID;
    }
    unsafe { register(ctx, user, f.map(Action::HudWin64), out) }
}

unsafe extern "win64" fn win64_register_ui(
    ctx: usize,
    tab_name: View,
    f: Option<UiFnWin64>,
    user: usize,
    out: *mut Handle,
) -> i32 {
    if ctx == 0 {
        return INVALID;
    }
    let Some(name) =
        (unsafe { view_text(&tab_name, 128) }).filter(|s| !s.is_empty() && !s.contains('\0'))
    else {
        return INVALID;
    };
    unsafe { register(ctx, user, f.map(|f| Action::UiWin64(name.into(), f)), out) }
}

unsafe extern "win64" fn win64_unregister_ui(ctx: usize, h: Handle) -> i32 {
    if ctx == 0 {
        return INVALID;
    }
    unsafe { super::unregister_ui(ctx, h) }
}

unsafe extern "win64" fn win64_remove(ctx: usize, h: Handle) -> i32 {
    if ctx == 0 {
        return INVALID;
    }
    unsafe { super::remove(ctx, h) }
}

unsafe extern "win64" fn win64_query(ctx: usize, name: View, present: *mut i32) -> i32 {
    let Some(name) = (unsafe { view_text(&name, 128) }) else {
        return INVALID;
    };
    unsafe { super::query(ctx, View::new(name), present) }
}

unsafe extern "win64" fn win64_invoke(ctx: usize, hash: u64, call: *mut Call) -> i32 {
    if call.is_null() || !view_mem_ok(call as usize, size_of::<u32>()) {
        return INVALID;
    }
    unsafe { super::invoke(ctx, hash, call) }
}

unsafe extern "win64" fn win64_invoke_interface(
    ctx: usize,
    type_id: u32,
    method_slot: u32,
    call: *mut Call,
) -> i32 {
    if call.is_null() || !view_mem_ok(call as usize, size_of::<u32>()) {
        return INVALID;
    }
    unsafe { super::invoke_interface(ctx, type_id, method_slot, call) }
}

unsafe extern "win64" fn win64_resolve(ctx: usize, name: View, hash: *mut u64) -> i32 {
    let Some(name) = (unsafe { view_text(&name, 1024) }) else {
        return INVALID;
    };
    unsafe { super::resolve(ctx, View::new(name), hash) }
}

unsafe extern "win64" fn win64_menu(ctx: usize, out: *mut i32) -> i32 {
    unsafe { super::menu(ctx, out) }
}

unsafe extern "win64" fn win64_target(ctx: usize, image: *mut Image) -> i32 {
    if ctx == 0 || image.is_null() || !view_mem_ok(image as usize, size_of::<u32>()) {
        return INVALID;
    }
    unsafe { super::target(ctx, image) }
}

unsafe extern "win64" fn win64_subscribe(
    ctx: usize,
    name: View,
    f: Option<EventWin64>,
    user: usize,
    out: *mut Handle,
) -> i32 {
    if ctx == 0 {
        return INVALID;
    }
    let (Some(name), Some(f), Some(out)) =
        (unsafe { view_text(&name, 128) }, f, unsafe { out.as_mut() })
    else {
        return INVALID;
    };
    let Some(handle) = unsafe { client(ctx) }
        .events
        .subscribe(name, move |topic, payload| {
            f(user, View::new(topic), View::new(payload));
        })
    else {
        return INVALID;
    };
    *out = Handle {
        id: handle.id,
        generation: handle.generation,
    };
    OK
}

unsafe extern "win64" fn win64_unsubscribe(ctx: usize, h: Handle) -> i32 {
    if ctx == 0 {
        return INVALID;
    }
    unsafe { super::unsubscribe(ctx, h) }
}

unsafe extern "win64" fn win64_emit(ctx: usize, name: View, payload: View, flags: u32) -> i32 {
    if ctx == 0 {
        return INVALID;
    }
    let (Some(name), Some(payload)) = (unsafe { view_text(&name, 128) }, unsafe {
        view_text(&payload, 32768)
    }) else {
        return INVALID;
    };
    match unsafe { client(ctx) }.events.emit(name, payload, flags) {
        Ok(()) => OK,
        Err(events::EmitError::Invalid) => INVALID,
        Err(events::EmitError::Unavailable) => UNAVAILABLE,
    }
}

extern "C" fn run_win64_script(boxed_pair: usize) {
    if boxed_pair == 0 {
        return;
    }
    // SAFETY: allocated by `win64_register_script` and consumed once when the fiber starts.
    let (entry, user) = *unsafe { Box::from_raw(boxed_pair as *mut (ScriptWin64, usize)) };
    entry(user);
}

unsafe extern "win64" fn win64_register_script(
    ctx: usize,
    entry: Option<ScriptWin64>,
    user: usize,
    out: *mut Handle,
) -> i32 {
    if ctx == 0 || out.is_null() {
        return INVALID;
    }
    let Some(entry) = entry else {
        return INVALID;
    };
    let pair = Box::into_raw(Box::new((entry, user)));
    let status = unsafe {
        client(ctx)
            .fibers
            .register(ctx, Some(run_win64_script), pair as usize, out)
    };
    if status != OK {
        // SAFETY: registration failed so `run_win64_script` will never execute.
        unsafe { drop(Box::from_raw(pair)) };
    }
    status
}

unsafe extern "win64" fn win64_unregister_script(ctx: usize, handle: Handle) -> i32 {
    if ctx == 0 {
        return INVALID;
    }
    unsafe { super::unregister_script(ctx, handle) }
}

extern "win64" fn win64_wait(ctx: usize, ms: f64) -> i32 {
    fibers::wait(ctx, ms)
}

unsafe extern "win64" fn win64_register_pause_entry(
    _ctx: usize,
    _desc: *const c_void,
    _out: *mut Handle,
) -> i32 {
    UNSUPPORTED
}

unsafe extern "win64" fn win64_unregister_pause_entry(_ctx: usize, _handle: Handle) -> i32 {
    UNSUPPORTED
}

unsafe extern "win64" fn win64_set_pause_page_active(
    _ctx: usize,
    _handle: Handle,
    _active: i32,
) -> i32 {
    UNSUPPORTED
}

unsafe extern "win64" fn win64_return_to_pause_entry(_ctx: usize, _handle: Handle) -> i32 {
    UNSUPPORTED
}

// ---------------------------------------------------------------------------
// Win64 `Overlay` adapter for HUD callbacks (`Action::HudWin64`)
// ---------------------------------------------------------------------------

#[repr(C)]
pub(super) struct OverlayWin64 {
    pub size: u32,
    pub ctx: usize,
    pub width: f32,
    pub height: f32,
    pub rect: ShapeWin64,
    pub outline: OutlineWin64,
    pub line: ShapeWin64,
    pub text: unsafe extern "win64" fn(usize, f32, f32, View, f32, f32, f32, f32, f32, i32),
    pub measure: unsafe extern "win64" fn(usize, View, f32, *mut f32, *mut f32),
    pub image: unsafe extern "win64" fn(usize, View, f32, f32, f32, f32, f32, f32, f32, f32) -> i32,
    pub push_clip: unsafe extern "win64" fn(usize, f32, f32, f32, f32),
    pub pop_clip: unsafe extern "win64" fn(usize),
    pub canvas_create: unsafe extern "win64" fn(usize, u32, u32) -> u32,
    pub canvas_update: unsafe extern "win64" fn(usize, u32, *const u8, usize, u32) -> i32,
    pub canvas_draw:
        unsafe extern "win64" fn(usize, u32, f32, f32, f32, f32, f32, f32, f32, f32) -> i32,
    pub canvas_destroy: unsafe extern "win64" fn(usize, u32),
    pub image_add:
        unsafe extern "win64" fn(usize, View, f32, f32, f32, f32, f32, f32, f32, f32) -> i32,
    pub image_release: unsafe extern "win64" fn(usize, View) -> i32,
    pub image_load_memory:
        unsafe extern "win64" fn(usize, u64, *const u8, usize, *mut u32, *mut u32) -> i32,
    pub image_draw_memory:
        unsafe extern "win64" fn(usize, u64, f32, f32, f32, f32, f32, f32, f32, f32, i32) -> i32,
    pub image_release_memory: unsafe extern "win64" fn(usize, u64) -> i32,
    pub canvas_update_rect:
        unsafe extern "win64" fn(usize, u32, u32, u32, u32, u32, *const u8, usize, u32) -> i32,
    pub canvas_draw_add:
        unsafe extern "win64" fn(usize, u32, f32, f32, f32, f32, f32, f32, f32, f32) -> i32,
    pub circle: unsafe extern "win64" fn(usize, f32, f32, f32, f32, f32, f32, f32, f32),
    pub triangle: unsafe extern "win64" fn(usize, f32, f32, f32, f32, f32, f32, f32, f32, f32, f32),
    pub rect_gradient: unsafe extern "win64" fn(usize, f32, f32, f32, f32, *const [f32; 4]),
    pub draw_mesh: unsafe extern "win64" fn(usize, u32, *const MeshVertex, usize, *const u32, usize),
}

unsafe fn overlay_ref<'a>(ctx: usize) -> Option<&'a Overlay> {
    if ctx == 0 {
        None
    } else {
        // SAFETY: `ctx` borrows the live `&Overlay` for the synchronous HUD callback.
        Some(unsafe { &*(ctx as *const Overlay) })
    }
}

unsafe extern "win64" fn ov_rect(
    ctx: usize,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    g: f32,
    b: f32,
    a: f32,
    radius: f32,
) {
    if let Some(s) = unsafe { overlay_ref(ctx) } {
        unsafe { (s.rect)(s.ctx, x, y, w, h, r, g, b, a, radius) };
    }
}

unsafe extern "win64" fn ov_outline(
    ctx: usize,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    g: f32,
    b: f32,
    a: f32,
    radius: f32,
    thickness: f32,
) {
    if let Some(s) = unsafe { overlay_ref(ctx) } {
        unsafe { (s.outline)(s.ctx, x, y, w, h, r, g, b, a, radius, thickness) };
    }
}

unsafe extern "win64" fn ov_line(
    ctx: usize,
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    r: f32,
    g: f32,
    b: f32,
    a: f32,
    thickness: f32,
) {
    if let Some(s) = unsafe { overlay_ref(ctx) } {
        unsafe { (s.line)(s.ctx, x1, y1, x2, y2, r, g, b, a, thickness) };
    }
}

unsafe extern "win64" fn ov_text(
    ctx: usize,
    x: f32,
    y: f32,
    text: View,
    scale: f32,
    r: f32,
    g: f32,
    b: f32,
    a: f32,
    align: i32,
) {
    if let (Some(s), Some(t)) = (unsafe { overlay_ref(ctx) }, unsafe {
        view_text(&text, 64 * 1024)
    }) {
        unsafe { (s.text)(s.ctx, x, y, View::new(t), scale, r, g, b, a, align) };
    }
}

unsafe extern "win64" fn ov_measure(
    ctx: usize,
    text: View,
    scale: f32,
    w: *mut f32,
    h: *mut f32,
) {
    if let (Some(s), Some(t)) = (unsafe { overlay_ref(ctx) }, unsafe {
        view_text(&text, 64 * 1024)
    }) {
        unsafe { (s.measure)(s.ctx, View::new(t), scale, w, h) };
    }
}

unsafe extern "win64" fn ov_image(
    ctx: usize,
    path: View,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    g: f32,
    b: f32,
    a: f32,
) -> i32 {
    let (Some(s), Some(p)) = (unsafe { overlay_ref(ctx) }, unsafe {
        view_text(&path, 4096)
    }) else {
        return 0;
    };
    unsafe { (s.image)(s.ctx, View::new(p), x, y, w, h, r, g, b, a) }
}

unsafe extern "win64" fn ov_push_clip(ctx: usize, x: f32, y: f32, w: f32, h: f32) {
    if let Some(s) = unsafe { overlay_ref(ctx) } {
        unsafe { (s.push_clip)(s.ctx, x, y, w, h) };
    }
}

unsafe extern "win64" fn ov_pop_clip(ctx: usize) {
    if let Some(s) = unsafe { overlay_ref(ctx) } {
        unsafe { (s.pop_clip)(s.ctx) };
    }
}

unsafe extern "win64" fn ov_canvas_create(ctx: usize, w: u32, h: u32) -> u32 {
    unsafe { overlay_ref(ctx) }.map_or(0, |s| unsafe { (s.canvas_create)(s.ctx, w, h) })
}

unsafe extern "win64" fn ov_canvas_update(
    ctx: usize,
    id: u32,
    rgba: *const u8,
    len: usize,
    stride: u32,
) -> i32 {
    unsafe { overlay_ref(ctx) }
        .map_or(0, |s| unsafe { (s.canvas_update)(s.ctx, id, rgba, len, stride) })
}

unsafe extern "win64" fn ov_canvas_draw(
    ctx: usize,
    id: u32,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    g: f32,
    b: f32,
    a: f32,
) -> i32 {
    unsafe { overlay_ref(ctx) }.map_or(0, |s| unsafe {
        (s.canvas_draw)(s.ctx, id, x, y, w, h, r, g, b, a)
    })
}

unsafe extern "win64" fn ov_canvas_destroy(ctx: usize, id: u32) {
    if let Some(s) = unsafe { overlay_ref(ctx) } {
        unsafe { (s.canvas_destroy)(s.ctx, id) };
    }
}

unsafe extern "win64" fn ov_image_add(
    ctx: usize,
    path: View,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    g: f32,
    b: f32,
    a: f32,
) -> i32 {
    let (Some(s), Some(p)) = (unsafe { overlay_ref(ctx) }, unsafe {
        view_text(&path, 4096)
    }) else {
        return 0;
    };
    unsafe { (s.image_add)(s.ctx, View::new(p), x, y, w, h, r, g, b, a) }
}

unsafe extern "win64" fn ov_image_release(ctx: usize, path: View) -> i32 {
    let (Some(s), Some(p)) = (unsafe { overlay_ref(ctx) }, unsafe {
        view_text(&path, 4096)
    }) else {
        return 0;
    };
    unsafe { (s.image_release)(s.ctx, View::new(p)) }
}

unsafe extern "win64" fn ov_image_load_memory(
    ctx: usize,
    key: u64,
    bytes: *const u8,
    len: usize,
    out_w: *mut u32,
    out_h: *mut u32,
) -> i32 {
    unsafe { overlay_ref(ctx) }.map_or(0, |s| unsafe {
        (s.image_load_memory)(s.ctx, key, bytes, len, out_w, out_h)
    })
}

unsafe extern "win64" fn ov_image_draw_memory(
    ctx: usize,
    key: u64,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    g: f32,
    b: f32,
    a: f32,
    additive: i32,
) -> i32 {
    unsafe { overlay_ref(ctx) }.map_or(0, |s| unsafe {
        (s.image_draw_memory)(s.ctx, key, x, y, w, h, r, g, b, a, additive)
    })
}

unsafe extern "win64" fn ov_image_release_memory(ctx: usize, key: u64) -> i32 {
    unsafe { overlay_ref(ctx) }.map_or(0, |s| unsafe { (s.image_release_memory)(s.ctx, key) })
}

unsafe extern "win64" fn ov_canvas_update_rect(
    ctx: usize,
    id: u32,
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    rgba: *const u8,
    len: usize,
    stride: u32,
) -> i32 {
    unsafe { overlay_ref(ctx) }.map_or(0, |s| unsafe {
        (s.canvas_update_rect)(s.ctx, id, x, y, w, h, rgba, len, stride)
    })
}

unsafe extern "win64" fn ov_canvas_draw_add(
    ctx: usize,
    id: u32,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    g: f32,
    b: f32,
    a: f32,
) -> i32 {
    unsafe { overlay_ref(ctx) }.map_or(0, |s| unsafe {
        (s.canvas_draw_add)(s.ctx, id, x, y, w, h, r, g, b, a)
    })
}

unsafe extern "win64" fn ov_circle(
    ctx: usize,
    cx: f32,
    cy: f32,
    radius: f32,
    r: f32,
    g: f32,
    b: f32,
    a: f32,
    thickness: f32,
) {
    if let Some(s) = unsafe { overlay_ref(ctx) } {
        unsafe { (s.circle)(s.ctx, cx, cy, radius, r, g, b, a, thickness) };
    }
}

unsafe extern "win64" fn ov_triangle(
    ctx: usize,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    r: f32,
    g: f32,
    b: f32,
    a: f32,
) {
    if let Some(s) = unsafe { overlay_ref(ctx) } {
        unsafe { (s.triangle)(s.ctx, x0, y0, x1, y1, x2, y2, r, g, b, a) };
    }
}

unsafe extern "win64" fn ov_rect_gradient(
    ctx: usize,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    corners: *const [f32; 4],
) {
    if let Some(s) = unsafe { overlay_ref(ctx) } {
        unsafe { (s.rect_gradient)(s.ctx, x, y, w, h, corners) };
    }
}

unsafe extern "win64" fn ov_draw_mesh(
    ctx: usize,
    canvas_id: u32,
    vertices: *const MeshVertex,
    vertex_count: usize,
    indices: *const u32,
    index_count: usize,
) {
    if let Some(s) = unsafe { overlay_ref(ctx) } {
        unsafe { (s.draw_mesh)(s.ctx, canvas_id, vertices, vertex_count, indices, index_count) };
    }
}

pub(super) const WIN64_TICK_FAULT_CUTOFF: u32 = 3;

extern "win64" fn invoke_tick_win64_trampoline(
    func_ptr: u64,
    user: u64,
    dt_bits: u64,
    _: u64,
    _: u64,
    _: u64,
    _: u64,
    _: u64,
) -> u64 {
    // SAFETY: `call_win64_tick_guarded` passes a valid `TickWin64` function pointer.
    let func: TickWin64 = unsafe { std::mem::transmute(func_ptr as usize) };
    func(user as usize, f64::from_bits(dt_bits));
    0
}

/// Invokes a Win64 `.asi` tick callback inside a hardware-fault recovery scope,
/// preserving the Win64 ABI (`rcx` = `user`, `xmm1` = `dt`) and returning
/// `Err(signal)` on `SIGSEGV`/`SIGBUS`/`SIGILL`/`SIGFPE` instead of crashing the title.
///
/// # Safety
/// `func` must be a registered Win64 tick callback expecting `(user: usize, dt: f64)`.
pub(super) unsafe fn call_win64_tick_guarded(
    func: TickWin64,
    user: usize,
    dt: f64,
) -> Result<(), i32> {
    let args = [
        func as usize as u64,
        user as u64,
        dt.to_bits(),
        0,
        0,
        0,
        0,
        0,
    ];
    // SAFETY: `invoke_tick_win64_trampoline` is a valid Win64 8-arg trampoline with
    // no RAII locals that forwards `(user, dt)` via Win64 ABI (`rcx`, `xmm1`).
    unsafe {
        crate::title_read::call_win64_guarded(
            invoke_tick_win64_trampoline as *const () as usize,
            &args,
        )
    }
    .map(|_| ())
    .map_err(|sig| sig as i32)
}

pub(super) fn invoke_hud(f: HudWin64, user: usize, surface: &Overlay) {
    let overlay = OverlayWin64 {
        size: surface.size.min(size_of::<OverlayWin64>() as u32),
        ctx: std::ptr::from_ref(surface) as usize,
        width: surface.width,
        height: surface.height,
        rect: ov_rect,
        outline: ov_outline,
        line: ov_line,
        text: ov_text,
        measure: ov_measure,
        image: ov_image,
        push_clip: ov_push_clip,
        pop_clip: ov_pop_clip,
        canvas_create: ov_canvas_create,
        canvas_update: ov_canvas_update,
        canvas_draw: ov_canvas_draw,
        canvas_destroy: ov_canvas_destroy,
        image_add: ov_image_add,
        image_release: ov_image_release,
        image_load_memory: ov_image_load_memory,
        image_draw_memory: ov_image_draw_memory,
        image_release_memory: ov_image_release_memory,
        canvas_update_rect: ov_canvas_update_rect,
        canvas_draw_add: ov_canvas_draw_add,
        circle: ov_circle,
        triangle: ov_triangle,
        rect_gradient: ov_rect_gradient,
        draw_mesh: ov_draw_mesh,
    };
    f(user, &overlay);
}

// ---------------------------------------------------------------------------
// Win64 `vise_luau_ui_bridge_v1` (28 callbacks)
// ---------------------------------------------------------------------------

#[repr(C)]
pub(super) struct BridgeWin64 {
    pub size: u32,
    pub ctx: usize,
    pub begin_window: unsafe extern "win64" fn(usize, *const c_char, f32, f32, f32, f32, u32) -> i32,
    pub end_window: unsafe extern "win64" fn(usize),
    pub text: unsafe extern "win64" fn(usize, *const c_char),
    pub button: unsafe extern "win64" fn(usize, *const c_char) -> i32,
    pub checkbox: unsafe extern "win64" fn(usize, *const c_char, *mut i32) -> i32,
    pub slider_float: unsafe extern "win64" fn(usize, *const c_char, *mut f32, f32, f32) -> i32,
    pub slider_int: unsafe extern "win64" fn(usize, *const c_char, *mut i32, i32, i32) -> i32,
    pub separator: unsafe extern "win64" fn(usize),
    pub same_line: unsafe extern "win64" fn(usize),
    pub push_color: unsafe extern "win64" fn(usize, u32, f32, f32, f32, f32),
    pub pop_color: unsafe extern "win64" fn(usize, i32),
    pub draw_rect: ShapeWin64,
    pub draw_text: unsafe extern "win64" fn(usize, f32, f32, *const c_char, f32, f32, f32, f32),
    pub draw_line: ShapeWin64,
    pub draw_image:
        unsafe extern "win64" fn(usize, *const c_char, f32, f32, f32, f32, f32, f32, f32, f32) -> i32,
    pub load_font: unsafe extern "win64" fn(usize, *const c_char, f32) -> u32,
    pub push_font: unsafe extern "win64" fn(usize, u32) -> i32,
    pub pop_font: unsafe extern "win64" fn(usize),
    pub measure_text: unsafe extern "win64" fn(usize, *const c_char, u32, *mut f32, *mut f32),
    pub draw_text_ex:
        unsafe extern "win64" fn(usize, f32, f32, *const c_char, f32, f32, f32, f32, u32),
    pub create_canvas: unsafe extern "win64" fn(usize, u32, u32) -> u32,
    pub update_canvas: unsafe extern "win64" fn(usize, u32, *const u8, usize, u32) -> i32,
    pub draw_canvas:
        unsafe extern "win64" fn(usize, u32, f32, f32, f32, f32, f32, f32, f32, f32) -> i32,
    pub destroy_canvas: unsafe extern "win64" fn(usize, u32),
    pub get_viewport_size: unsafe extern "win64" fn(usize, *mut f32, *mut f32),
    pub push_clip_rect: unsafe extern "win64" fn(usize, f32, f32, f32, f32),
    pub pop_clip_rect: unsafe extern "win64" fn(usize),
    pub draw_rect_outline: OutlineWin64,
}

impl BridgeWin64 {
    pub(super) fn new(context: &'static ui::Context) -> Self {
        Self {
            size: size_of::<Self>() as u32,
            ctx: std::ptr::from_ref(context) as usize,
            begin_window: ui_begin_window,
            end_window: ui_end_window,
            text: ui_widget_text,
            button: ui_button,
            checkbox: ui_checkbox,
            slider_float: ui_slider_float,
            slider_int: ui_slider_int,
            separator: ui_separator,
            same_line: ui_same_line,
            push_color: ui_push_color,
            pop_color: ui_pop_color,
            draw_rect: ui_rect,
            draw_text: ui_text,
            draw_line: ui_line,
            draw_image: ui_image,
            load_font: ui_load_font,
            push_font: ui_push_font,
            pop_font: ui_pop_font,
            measure_text: ui_measure,
            draw_text_ex: ui_draw_text_ex,
            create_canvas: ui_create_canvas,
            update_canvas: ui_update_canvas,
            draw_canvas: ui_draw_canvas,
            destroy_canvas: ui_destroy_canvas,
            get_viewport_size: ui_viewport,
            push_clip_rect: ui_push_clip_rect,
            pop_clip_rect: ui_pop_clip_rect,
            draw_rect_outline: ui_outline,
        }
    }
}

unsafe extern "win64" fn ui_begin_window(
    ctx: usize,
    title: *const c_char,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    flags: u32,
) -> i32 {
    let title = if cstr_ptr_ok(title) {
        title
    } else {
        std::ptr::null()
    };
    unsafe { ui::begin_window(ctx, title, x, y, w, h, flags) }
}

unsafe extern "win64" fn ui_end_window(ctx: usize) {
    unsafe { ui::end_window(ctx) }
}

unsafe extern "win64" fn ui_widget_text(ctx: usize, ptr: *const c_char) {
    if !cstr_ptr_ok(ptr) {
        return;
    }
    unsafe { ui::widget_text(ctx, ptr) }
}

unsafe extern "win64" fn ui_button(ctx: usize, label: *const c_char) -> i32 {
    let label = if cstr_ptr_ok(label) {
        label
    } else {
        std::ptr::null()
    };
    unsafe { ui::button(ctx, label) }
}

unsafe extern "win64" fn ui_checkbox(
    ctx: usize,
    label: *const c_char,
    in_out_checked: *mut i32,
) -> i32 {
    let label = if cstr_ptr_ok(label) {
        label
    } else {
        std::ptr::null()
    };
    unsafe { ui::checkbox(ctx, label, in_out_checked) }
}

unsafe extern "win64" fn ui_slider_float(
    ctx: usize,
    label: *const c_char,
    in_out_val: *mut f32,
    min_v: f32,
    max_v: f32,
) -> i32 {
    let label = if cstr_ptr_ok(label) {
        label
    } else {
        std::ptr::null()
    };
    unsafe { ui::slider_float(ctx, label, in_out_val, min_v, max_v) }
}

unsafe extern "win64" fn ui_slider_int(
    ctx: usize,
    label: *const c_char,
    in_out_val: *mut i32,
    min_v: i32,
    max_v: i32,
) -> i32 {
    let label = if cstr_ptr_ok(label) {
        label
    } else {
        std::ptr::null()
    };
    unsafe { ui::slider_int(ctx, label, in_out_val, min_v, max_v) }
}

unsafe extern "win64" fn ui_separator(ctx: usize) {
    unsafe { ui::separator(ctx) }
}

unsafe extern "win64" fn ui_same_line(ctx: usize) {
    unsafe { ui::same_line(ctx) }
}

unsafe extern "win64" fn ui_push_color(ctx: usize, target: u32, r: f32, g: f32, b: f32, a: f32) {
    unsafe { ui::push_color(ctx, target, r, g, b, a) }
}

unsafe extern "win64" fn ui_pop_color(ctx: usize, count: i32) {
    unsafe { ui::pop_color(ctx, count) }
}

unsafe extern "win64" fn ui_rect(
    ctx: usize,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    g: f32,
    b: f32,
    a: f32,
    radius: f32,
) {
    unsafe { ui::rect(ctx, x, y, w, h, r, g, b, a, radius) }
}

unsafe extern "win64" fn ui_text(
    ctx: usize,
    x: f32,
    y: f32,
    ptr: *const c_char,
    r: f32,
    g: f32,
    b: f32,
    a: f32,
) {
    if !cstr_ptr_ok(ptr) {
        return;
    }
    unsafe { ui::text(ctx, x, y, ptr, r, g, b, a) }
}

unsafe extern "win64" fn ui_line(
    ctx: usize,
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    r: f32,
    g: f32,
    b: f32,
    a: f32,
    thickness: f32,
) {
    unsafe { ui::line(ctx, x1, y1, x2, y2, r, g, b, a, thickness) }
}

unsafe extern "win64" fn ui_image(
    ctx: usize,
    ptr: *const c_char,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    g: f32,
    b: f32,
    a: f32,
) -> i32 {
    if !cstr_ptr_ok(ptr) {
        return 0;
    }
    unsafe { ui::image(ctx, ptr, x, y, w, h, r, g, b, a) }
}

unsafe extern "win64" fn ui_load_font(ctx: usize, path: *const c_char, size_px: f32) -> u32 {
    if !cstr_ptr_ok(path) {
        return 0;
    }
    unsafe { ui::load_font(ctx, path, size_px) }
}

unsafe extern "win64" fn ui_push_font(ctx: usize, font_id: u32) -> i32 {
    unsafe { ui::push_font(ctx, font_id) }
}

unsafe extern "win64" fn ui_pop_font(ctx: usize) {
    unsafe { ui::pop_font(ctx) }
}

unsafe extern "win64" fn ui_measure(
    ctx: usize,
    ptr: *const c_char,
    font_id: u32,
    w: *mut f32,
    h: *mut f32,
) {
    let ptr = if cstr_ptr_ok(ptr) {
        ptr
    } else {
        std::ptr::null()
    };
    unsafe { ui::measure(ctx, ptr, font_id, w, h) }
}

unsafe extern "win64" fn ui_draw_text_ex(
    ctx: usize,
    x: f32,
    y: f32,
    ptr: *const c_char,
    r: f32,
    g: f32,
    b: f32,
    a: f32,
    font_id: u32,
) {
    if !cstr_ptr_ok(ptr) {
        return;
    }
    unsafe { ui::draw_text_ex(ctx, x, y, ptr, r, g, b, a, font_id) }
}

unsafe extern "win64" fn ui_create_canvas(ctx: usize, width: u32, height: u32) -> u32 {
    unsafe { ui::create_canvas(ctx, width, height) }
}

unsafe extern "win64" fn ui_update_canvas(
    ctx: usize,
    canvas_id: u32,
    rgba: *const u8,
    byte_len: usize,
    stride_bytes: u32,
) -> i32 {
    if !rgba.is_null() && byte_len > 0 && !view_mem_ok(rgba as usize, byte_len) {
        return 0;
    }
    unsafe { ui::update_canvas(ctx, canvas_id, rgba, byte_len, stride_bytes) }
}

unsafe extern "win64" fn ui_draw_canvas(
    ctx: usize,
    canvas_id: u32,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    g: f32,
    b: f32,
    a: f32,
) -> i32 {
    unsafe { ui::draw_canvas(ctx, canvas_id, x, y, w, h, r, g, b, a) }
}

unsafe extern "win64" fn ui_destroy_canvas(ctx: usize, canvas_id: u32) {
    unsafe { ui::destroy_canvas(ctx, canvas_id) }
}

unsafe extern "win64" fn ui_viewport(ctx: usize, width: *mut f32, height: *mut f32) {
    unsafe { ui::viewport(ctx, width, height) }
}

unsafe extern "win64" fn ui_push_clip_rect(ctx: usize, x: f32, y: f32, w: f32, h: f32) {
    unsafe { ui::push_clip_rect(ctx, x, y, w, h) }
}

unsafe extern "win64" fn ui_pop_clip_rect(ctx: usize) {
    unsafe { ui::pop_clip_rect(ctx) }
}

unsafe extern "win64" fn ui_outline(
    ctx: usize,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    g: f32,
    b: f32,
    a: f32,
    radius: f32,
    thickness: f32,
) {
    unsafe { ui::outline(ctx, x, y, w, h, r, g, b, a, radius, thickness) }
}

// ---------------------------------------------------------------------------
// Win64 PE export resolution & plugin lifecycle
// ---------------------------------------------------------------------------

#[derive(Default)]
pub(super) struct Win64Exports {
    pub init: Option<InitWin64>,
    pub stop: Option<StopWin64>,
    pub watch: Option<WatchWin64>,
    pub set_ui_bridge: Option<ui::BindWin64>,
    pub dispatch_ui: Option<ui::DispatchWin64>,
    pub feed_pad: Option<ui::FeedPadWin64>,
}

unsafe fn resolve_pe_fn<T: Copy>(base: usize, image_size: usize, name: &str) -> Option<T> {
    let addr = crate::native_loader::proc_address(base, name, &|_, _| None)?;
    if addr == 0 {
        return None;
    }
    if image_size != 0 && (addr < base || addr >= base.saturating_add(image_size)) {
        return None;
    }
    // SAFETY: `addr` was resolved from this mapped PE image's own export table
    // and `T` is a plain `extern "win64"` function pointer matching the VISE SDK.
    Some(unsafe { std::mem::transmute_copy(&addr) })
}

fn resolve_scripts_dir(root: &Path) -> Result<PathBuf> {
    let scripts = root.join("scripts");
    let vise_scripts = root.join("vise/scripts");
    let chosen = if scripts.try_exists()? && scripts.symlink_metadata()?.is_dir() {
        scripts
    } else if vise_scripts.try_exists()? && vise_scripts.symlink_metadata()?.is_dir() {
        vise_scripts
    } else {
        if !scripts.try_exists()? {
            std::fs::create_dir_all(&scripts)?;
        }
        ensure!(
            scripts.symlink_metadata()?.is_dir(),
            "expected a local directory at {}",
            scripts.display()
        );
        scripts
    };
    chosen
        .canonicalize()
        .with_context(|| format!("failed to canonicalize {}", chosen.display()))
}

#[repr(C)]
struct InfoBuf([u64; 32]);

#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn start_win64_pe(
    base: usize,
    image_size: usize,
    root: &Path,
    plugin_path: &Path,
    lines: mpsc::Sender<String>,
    title_base: usize,
    bus: Arc<Bus>,
    timestamp: u32,
    title_image_size: u32,
    focus_id: usize,
) -> Result<Option<Plugin>> {
    if base == 0 {
        return Ok(None);
    }
    let exports = Win64Exports {
        init: unsafe { resolve_pe_fn(base, image_size, "vise_plugin_init") },
        stop: unsafe { resolve_pe_fn(base, image_size, "vise_plugin_shutdown") },
        watch: unsafe { resolve_pe_fn(base, image_size, "vise_luau_watch_directory") },
        set_ui_bridge: unsafe { resolve_pe_fn(base, image_size, "vise_luau_set_ui_bridge") },
        dispatch_ui: unsafe { resolve_pe_fn(base, image_size, "vise_luau_dispatch_ui") },
        feed_pad: unsafe { resolve_pe_fn(base, image_size, "vise_luau_feed_pad") },
    };
    unsafe {
        start_win64_with_exports(
            exports,
            root,
            plugin_path,
            lines,
            title_base,
            bus,
            timestamp,
            title_image_size,
            focus_id,
        )
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn start_win64_with_exports(
    exports: Win64Exports,
    root: &Path,
    plugin_path: &Path,
    lines: mpsc::Sender<String>,
    title_base: usize,
    bus: Arc<Bus>,
    timestamp: u32,
    title_image_size: u32,
    focus_id: usize,
) -> Result<Option<Plugin>> {
    let Some(init) = exports.init else {
        return Ok(None);
    };

    let client = Arc::new(Client::new(
        lines,
        title_base,
        timestamp,
        title_image_size,
        bus,
    ));
    let pinned = Arc::into_raw(client.clone());
    let api = Box::leak(Box::new(ApiWin64::new(unsafe { &*pinned })));

    struct InitCleanup<'a> {
        client: &'a Client,
        active: bool,
    }
    impl Drop for InitCleanup<'_> {
        fn drop(&mut self) {
            if self.active {
                self.client.events.close();
                self.client.fibers.shutdown();
                self.client.slots.lock().unwrap().0.clear();
            }
        }
    }
    let mut cleanup = InitCleanup {
        client: &client,
        active: true,
    };

    // Oversized zeroed buffer of aligned u64 cells so a plugin built against a larger
    // `vise_plugin_info_v1` cannot overflow or misalign our stack frame.
    let mut info_buf = InfoBuf([0_u64; 32]);
    // SAFETY: `InfoBuf` is 8-byte aligned and 256 bytes >= `size_of::<Info>()` (56 bytes).
    let info = unsafe { &mut *(info_buf.0.as_mut_ptr().cast::<Info>()) };
    info.size = size_of::<Info>() as u32;

    let status = unsafe { init(api, info) };
    ensure!(
        status == OK,
        "VISE Win64 initialization failed for {} with status {status}",
        plugin_path.display()
    );

    let default_scripts = if root.join("scripts").is_dir() {
        root.join("scripts")
    } else if root.join("vise/scripts").is_dir() {
        root.join("vise/scripts")
    } else {
        root.join("scripts")
    };
    let mut plugin = Plugin {
        abi: PluginApi::Win64 {
            api,
            stop: exports.stop,
        },
        client: client.clone(),
        ui: None,
        focus_id,
        held: Mutex::default(),
        captured: Mutex::default(),
        closed: std::sync::Once::new(),
    };
    cleanup.active = false;
    drop(cleanup);

    ensure!(
        info.size >= size_of::<Info>() as u32
            && info.size <= size_of::<InfoBuf>() as u32
            && info.major == 1
            && info.minor <= api.minor,
        "unsupported VISE Win64 ABI {}.{} (size {}) in {}",
        info.major,
        info.minor,
        info.size,
        plugin_path.display()
    );
    let _meta_ok = (
        unsafe { info_view_string(&info.name, 4096) },
        unsafe { info_view_string(&info.version, 4096) },
        unsafe { info_view_string(&info.author, 4096) },
    );
    ensure!(
        matches!(_meta_ok, (Some(_), Some(_), Some(_))),
        "invalid VISE Win64 plugin metadata views in {}",
        plugin_path.display()
    );

    if let Some(watch) = exports.watch {
        let path = resolve_scripts_dir(root)?;
        let directory = path
            .to_str()
            .context("VISE requires a UTF-8 scripts path")?;
        if let Some(set_ui) = exports.set_ui_bridge {
            let dispatch = exports
                .dispatch_ui
                .context("VISE Win64 plugin exports vise_luau_set_ui_bridge without vise_luau_dispatch_ui")?;
            plugin.ui = Some(unsafe {
                ui::Luau::bind_win64_fns(set_ui, dispatch, exports.feed_pad, &path)?
            });
        }
        let status = unsafe { watch(View::new(directory)) };
        ensure!(
            status == OK,
            "VISE Win64 could not watch {directory} (status {status})"
        );
    } else if let (Some(set_ui), Some(dispatch)) = (exports.set_ui_bridge, exports.dispatch_ui) {
        plugin.ui = Some(unsafe {
            ui::Luau::bind_win64_fns(set_ui, dispatch, exports.feed_pad, &default_scripts)?
        });
    }

    Ok(Some(plugin))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::mem::offset_of;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use pengvin_mod::session::Pad;

    use super::super::{Api, DEFAULT_IMAGE_SIZE, DEFAULT_TIMESTAMP, natives};

    #[test]
    fn win64_vise_tables_match_sysv_sizes_and_every_field_offset() {
        assert_eq!(size_of::<ApiWin64>(), size_of::<Api>());
        assert_eq!(size_of::<ApiWin64>(), 216);
        assert_eq!(offset_of!(ApiWin64, size), offset_of!(Api, size));
        assert_eq!(offset_of!(ApiWin64, major), offset_of!(Api, major));
        assert_eq!(offset_of!(ApiWin64, minor), offset_of!(Api, minor));
        assert_eq!(offset_of!(ApiWin64, ctx), offset_of!(Api, ctx));
        assert_eq!(offset_of!(ApiWin64, log), offset_of!(Api, log));
        assert_eq!(
            offset_of!(ApiWin64, register_tick),
            offset_of!(Api, register_tick)
        );
        assert_eq!(
            offset_of!(ApiWin64, unregister_tick),
            offset_of!(Api, unregister_tick)
        );
        assert_eq!(offset_of!(ApiWin64, query), offset_of!(Api, query));
        assert_eq!(
            offset_of!(ApiWin64, register_ui),
            offset_of!(Api, register_ui)
        );
        assert_eq!(
            offset_of!(ApiWin64, unregister_ui),
            offset_of!(Api, unregister_ui)
        );
        assert_eq!(offset_of!(ApiWin64, invoke), offset_of!(Api, invoke));
        assert_eq!(offset_of!(ApiWin64, interface), offset_of!(Api, interface));
        assert_eq!(offset_of!(ApiWin64, resolve), offset_of!(Api, resolve));
        assert_eq!(offset_of!(ApiWin64, menu), offset_of!(Api, menu));
        assert_eq!(offset_of!(ApiWin64, target), offset_of!(Api, target));
        assert_eq!(offset_of!(ApiWin64, subscribe), offset_of!(Api, subscribe));
        assert_eq!(
            offset_of!(ApiWin64, unsubscribe),
            offset_of!(Api, unsubscribe)
        );
        assert_eq!(offset_of!(ApiWin64, emit), offset_of!(Api, emit));
        assert_eq!(offset_of!(ApiWin64, script), offset_of!(Api, script));
        assert_eq!(offset_of!(ApiWin64, unscript), offset_of!(Api, unscript));
        assert_eq!(offset_of!(ApiWin64, wait), offset_of!(Api, wait));
        assert_eq!(offset_of!(ApiWin64, hud), offset_of!(Api, hud));
        assert_eq!(offset_of!(ApiWin64, unhud), offset_of!(Api, unhud));
        assert_eq!(offset_of!(ApiWin64, key), offset_of!(Api, key));
        assert_eq!(offset_of!(ApiWin64, unkey), offset_of!(Api, unkey));
        assert_eq!(offset_of!(ApiWin64, pause), offset_of!(Api, pause));
        assert_eq!(offset_of!(ApiWin64, unpause), offset_of!(Api, unpause));
        assert_eq!(offset_of!(ApiWin64, set_page), offset_of!(Api, set_page));
        assert_eq!(
            offset_of!(ApiWin64, return_page),
            offset_of!(Api, return_page)
        );

        assert_eq!(size_of::<OverlayWin64>(), size_of::<Overlay>());
        assert_eq!(size_of::<OverlayWin64>(), 208);
        assert_eq!(offset_of!(OverlayWin64, text), offset_of!(Overlay, text));
        assert_eq!(
            offset_of!(OverlayWin64, push_clip),
            offset_of!(Overlay, push_clip)
        );
        assert_eq!(
            offset_of!(OverlayWin64, image_add),
            offset_of!(Overlay, image_add)
        );
        assert_eq!(
            offset_of!(OverlayWin64, draw_mesh),
            offset_of!(Overlay, draw_mesh)
        );

        assert_eq!(size_of::<BridgeWin64>(), size_of::<ui::Bridge>());
        assert_eq!(size_of::<BridgeWin64>(), 240);
        assert_eq!(
            offset_of!(BridgeWin64, begin_window),
            offset_of!(ui::Bridge, begin_window)
        );
        assert_eq!(
            offset_of!(BridgeWin64, draw_rect),
            offset_of!(ui::Bridge, draw_rect)
        );
        assert_eq!(
            offset_of!(BridgeWin64, create_canvas),
            offset_of!(ui::Bridge, create_canvas)
        );
        assert_eq!(
            offset_of!(BridgeWin64, draw_rect_outline),
            offset_of!(ui::Bridge, draw_rect_outline)
        );
    }

    #[test]
    fn view_safety_guards_reject_wild_null_oversized_and_malformed_views() {
        let valid = "vise-win64";
        let bad_utf8 = [0xff_u8, 0xfe];
        let cases = [
            ("valid", View::new(valid), 32, Some(valid)),
            (
                "empty_null",
                View {
                    data: std::ptr::null(),
                    len: 0,
                },
                32,
                Some(""),
            ),
            (
                "nonempty_null",
                View {
                    data: std::ptr::null(),
                    len: 4,
                },
                32,
                None,
            ),
            (
                "unmapped_low_ptr",
                View {
                    data: 0x1000 as *const u8,
                    len: 4,
                },
                32,
                None,
            ),
            (
                "unmapped_high_ptr",
                View {
                    data: 0x0000_7fff_0000_0000 as *const u8,
                    len: 8,
                },
                32,
                None,
            ),
            ("over_limit", View::new(valid), 4, None),
            (
                "invalid_utf8",
                View {
                    data: bad_utf8.as_ptr(),
                    len: bad_utf8.len(),
                },
                32,
                None,
            ),
        ];
        for (name, view, limit, want) in cases {
            assert_eq!(unsafe { view_text(&view, limit) }, want, "case {name}");
        }
    }

    #[test]
    fn win64_vise_plugin_round_trips_init_callbacks_bridges_watch_and_shutdown() {
        struct Harness {
            ticks: usize,
            fiber_steps: usize,
            ui_tabs: usize,
            keys: Vec<(u32, i32)>,
            events: Vec<(String, String)>,
            watched_dir: String,
            ui_dispatches: usize,
            pad_callbacks: usize,
            shutdown_called: bool,
            wait_fn: Option<extern "win64" fn(usize, f64) -> i32>,
            api_ctx: usize,
        }

        thread_local! {
            static STATE: RefCell<Option<Harness>> = const { RefCell::new(None) };
        }

        fn with_state<R>(f: impl FnOnce(&mut Harness) -> R) -> R {
            STATE.with(|cell| f(cell.borrow_mut().as_mut().expect("harness armed")))
        }

        extern "win64" fn on_tick(user: usize, dt: f64) {
            assert_eq!(user, 0xCAFE);
            assert!(dt > 0.0);
            with_state(|s| s.ticks += 1);
        }

        extern "win64" fn on_script(user: usize) {
            assert_eq!(user, 0xBEEF);
            let (ctx, wait_fn) = with_state(|s| {
                s.fiber_steps += 1;
                (s.api_ctx, s.wait_fn.unwrap())
            });
            assert_eq!(wait_fn(ctx, 0.0), OK);
            with_state(|s| s.fiber_steps += 1);
        }

        extern "win64" fn on_ui(user: usize) {
            assert_eq!(user, 0x1111);
            with_state(|s| s.ui_tabs += 1);
        }

        extern "win64" fn on_hud(user: usize, ov: &OverlayWin64) {
            assert_eq!(user, 0x2222);
            unsafe {
                (ov.rect)(ov.ctx, 1.0, 2.0, 3.0, 4.0, 1.0, 0.0, 0.0, 1.0, 0.0);
                (ov.text)(
                    ov.ctx,
                    5.0,
                    6.0,
                    View::new("win64-hud"),
                    1.0,
                    1.0,
                    1.0,
                    1.0,
                    1.0,
                    0,
                );
            }
        }

        extern "win64" fn on_key(user: usize, vk: u32, down: i32, _mods: u32) {
            assert_eq!(user, 0x3333);
            with_state(|s| s.keys.push((vk, down)));
        }

        extern "win64" fn on_event(user: usize, topic: View, payload: View) {
            assert_eq!(user, 0x4444);
            let topic = unsafe { view_text(&topic, 128) }.unwrap().to_owned();
            let payload = unsafe { view_text(&payload, 1024) }.unwrap().to_owned();
            with_state(|s| s.events.push((topic, payload)));
        }

        unsafe extern "win64" fn plugin_init(api: &ApiWin64, info: *mut Info) -> i32 {
            assert_eq!(api.size, size_of::<ApiWin64>() as u32);
            assert_eq!(api.major, 1);
            assert_eq!(api.minor, 5);
            unsafe {
                (*info).major = 1;
                (*info).minor = 5;
                (*info).name = View::new("Win64TestPlugin");
                (*info).version = View::new("1.0.0");
                (*info).author = View::new("PengVIn");
                (api.log)(api.ctx, 2, View::new("win64-hello"));

                let mut cap = 0_i32;
                assert_eq!((api.query)(api.ctx, View::new("fibers"), &mut cap), OK);
                assert_eq!(cap, 1);

                let mut h = Handle::default();
                assert_eq!((api.register_tick)(api.ctx, Some(on_tick), 0xCAFE, &mut h), OK);
                assert_eq!((api.script)(api.ctx, Some(on_script), 0xBEEF, &mut h), OK);
                assert_eq!(
                    (api.register_ui)(api.ctx, View::new("Win64Tab"), Some(on_ui), 0x1111, &mut h),
                    OK
                );
                assert_eq!((api.hud)(api.ctx, Some(on_hud), 0x2222, &mut h), OK);
                assert_eq!((api.key)(api.ctx, Some(on_key), 0x3333, &mut h), OK);
                assert_eq!(
                    (api.subscribe)(
                        api.ctx,
                        View::new("demo.ping"),
                        Some(on_event),
                        0x4444,
                        &mut h
                    ),
                    OK
                );
                assert_eq!(
                    (api.emit)(api.ctx, View::new("demo.ping"), View::new("42"), 0),
                    OK
                );
                let mut ph = Handle::default();
                assert_eq!(
                    (api.pause)(api.ctx, std::ptr::null(), &mut ph),
                    UNSUPPORTED
                );
            }
            with_state(|s| {
                s.api_ctx = api.ctx;
                s.wait_fn = Some(api.wait);
            });
            OK
        }

        unsafe extern "win64" fn plugin_stop(_api: &ApiWin64) {
            with_state(|s| s.shutdown_called = true);
        }

        unsafe extern "win64" fn plugin_watch(dir: View) -> i32 {
            let text = unsafe { view_text(&dir, 4096) }.unwrap().to_owned();
            with_state(|s| s.watched_dir = text);
            OK
        }

        unsafe extern "win64" fn set_ui_bridge(bridge: &BridgeWin64) -> i32 {
            assert_eq!(bridge.size, size_of::<BridgeWin64>() as u32);
            let mut w = -1.0_f32;
            let mut h = -1.0_f32;
            unsafe { (bridge.get_viewport_size)(bridge.ctx, &mut w, &mut h) };
            assert_eq!((w, h), (0.0, 0.0));
            OK
        }

        unsafe extern "win64" fn dispatch_ui(_menu_open: i32) -> i32 {
            with_state(|s| s.ui_dispatches += 1);
            OK
        }

        unsafe extern "win64" fn feed_pad(connected: i32, pad: *const Pad) {
            if connected != 0 && !pad.is_null() {
                with_state(|s| s.pad_callbacks += 1);
            }
        }

        static REC_RECTS: AtomicUsize = AtomicUsize::new(0);
        static REC_TEXT_OK: AtomicBool = AtomicBool::new(false);
        REC_RECTS.store(0, Ordering::SeqCst);
        REC_TEXT_OK.store(false, Ordering::SeqCst);

        unsafe extern "C" fn rec_rect(
            _: usize,
            _: f32,
            _: f32,
            _: f32,
            _: f32,
            _: f32,
            _: f32,
            _: f32,
            _: f32,
            _: f32,
        ) {
            REC_RECTS.fetch_add(1, Ordering::SeqCst);
        }
        unsafe extern "C" fn rec_outline(
            _: usize,
            _: f32,
            _: f32,
            _: f32,
            _: f32,
            _: f32,
            _: f32,
            _: f32,
            _: f32,
            _: f32,
            _: f32,
        ) {
        }
        unsafe extern "C" fn rec_text(
            _: usize,
            _: f32,
            _: f32,
            v: View,
            _: f32,
            _: f32,
            _: f32,
            _: f32,
            _: f32,
            _: i32,
        ) {
            if unsafe { v.text(64) } == Some("win64-hud") {
                REC_TEXT_OK.store(true, Ordering::SeqCst);
            }
        }
        unsafe extern "C" fn rec_measure(_: usize, _: View, _: f32, _: *mut f32, _: *mut f32) {}
        unsafe extern "C" fn rec_image(
            _: usize,
            _: View,
            _: f32,
            _: f32,
            _: f32,
            _: f32,
            _: f32,
            _: f32,
            _: f32,
            _: f32,
        ) -> i32 {
            0
        }
        unsafe extern "C" fn rec_push_clip(_: usize, _: f32, _: f32, _: f32, _: f32) {}
        unsafe extern "C" fn rec_pop_clip(_: usize) {}
        unsafe extern "C" fn rec_canvas_create(_: usize, _: u32, _: u32) -> u32 {
            0
        }
        unsafe extern "C" fn rec_canvas_update(
            _: usize,
            _: u32,
            _: *const u8,
            _: usize,
            _: u32,
        ) -> i32 {
            0
        }
        unsafe extern "C" fn rec_canvas_draw(
            _: usize,
            _: u32,
            _: f32,
            _: f32,
            _: f32,
            _: f32,
            _: f32,
            _: f32,
            _: f32,
            _: f32,
        ) -> i32 {
            0
        }
        unsafe extern "C" fn rec_canvas_destroy(_: usize, _: u32) {}
        unsafe extern "C" fn rec_image_release(_: usize, _: View) -> i32 {
            0
        }
        unsafe extern "C" fn rec_image_load_memory(
            _: usize,
            _: u64,
            _: *const u8,
            _: usize,
            _: *mut u32,
            _: *mut u32,
        ) -> i32 {
            0
        }
        unsafe extern "C" fn rec_image_draw_memory(
            _: usize,
            _: u64,
            _: f32,
            _: f32,
            _: f32,
            _: f32,
            _: f32,
            _: f32,
            _: f32,
            _: f32,
            _: i32,
        ) -> i32 {
            0
        }
        unsafe extern "C" fn rec_image_release_memory(_: usize, _: u64) -> i32 {
            0
        }
        unsafe extern "C" fn rec_canvas_update_rect(
            _: usize,
            _: u32,
            _: u32,
            _: u32,
            _: u32,
            _: u32,
            _: *const u8,
            _: usize,
            _: u32,
        ) -> i32 {
            0
        }
        unsafe extern "C" fn rec_circle(
            _: usize,
            _: f32,
            _: f32,
            _: f32,
            _: f32,
            _: f32,
            _: f32,
            _: f32,
            _: f32,
        ) {
        }
        unsafe extern "C" fn rec_triangle(
            _: usize,
            _: f32,
            _: f32,
            _: f32,
            _: f32,
            _: f32,
            _: f32,
            _: f32,
            _: f32,
            _: f32,
            _: f32,
        ) {
        }
        unsafe extern "C" fn rec_rect_gradient(
            _: usize,
            _: f32,
            _: f32,
            _: f32,
            _: f32,
            _: *const [f32; 4],
        ) {
        }
        unsafe extern "C" fn rec_draw_mesh(
            _: usize,
            _: u32,
            _: *const MeshVertex,
            _: usize,
            _: *const u32,
            _: usize,
        ) {
        }

        let overlay = Overlay {
            size: size_of::<Overlay>() as u32,
            ctx: 0,
            width: 1280.0,
            height: 720.0,
            rect: rec_rect,
            outline: rec_outline,
            line: rec_rect,
            text: rec_text,
            measure: rec_measure,
            image: rec_image,
            push_clip: rec_push_clip,
            pop_clip: rec_pop_clip,
            canvas_create: rec_canvas_create,
            canvas_update: rec_canvas_update,
            canvas_draw: rec_canvas_draw,
            canvas_destroy: rec_canvas_destroy,
            image_add: rec_image,
            image_release: rec_image_release,
            image_load_memory: rec_image_load_memory,
            image_draw_memory: rec_image_draw_memory,
            image_release_memory: rec_image_release_memory,
            canvas_update_rect: rec_canvas_update_rect,
            canvas_draw_add: rec_canvas_draw,
            circle: rec_circle,
            triangle: rec_triangle,
            rect_gradient: rec_rect_gradient,
            draw_mesh: rec_draw_mesh,
        };

        STATE.with(|cell| {
            *cell.borrow_mut() = Some(Harness {
                ticks: 0,
                fiber_steps: 0,
                ui_tabs: 0,
                keys: Vec::new(),
                events: Vec::new(),
                watched_dir: String::new(),
                ui_dispatches: 0,
                pad_callbacks: 0,
                shutdown_called: false,
                wait_fn: None,
                api_ctx: 0,
            });
        });

        let dir = tempfile::tempdir().unwrap();
        let bus = Arc::new(Bus::default());
        let (tx, rx) = mpsc::channel();
        let plugin = unsafe {
            start_win64_with_exports(
                Win64Exports {
                    init: Some(plugin_init),
                    stop: Some(plugin_stop),
                    watch: Some(plugin_watch),
                    set_ui_bridge: Some(set_ui_bridge),
                    dispatch_ui: Some(dispatch_ui),
                    feed_pad: Some(feed_pad),
                },
                dir.path(),
                &dir.path().join("demo.asi"),
                tx,
                0x1_4000_0000,
                bus.clone(),
                DEFAULT_TIMESTAMP,
                DEFAULT_IMAGE_SIZE,
                0,
            )
        }
        .unwrap()
        .expect("plugin should initialize");

        assert_eq!(rx.try_recv().ok().as_deref(), Some("win64-hello"));
        assert!(plugin.has_ui_tabs());
        assert_eq!(plugin.ui_tab_names(), [Arc::<str>::from("Win64Tab")]);
        assert_eq!(
            with_state(|s| s.watched_dir.clone()),
            dir.path().join("scripts").canonicalize().unwrap().to_str().unwrap()
        );

        // Drive two ticks (fiber yields once then finishes), draw, UI tab, keys, pad, events.
        plugin.tick(0.016);
        plugin.tick(0.016);
        plugin.draw(&overlay);
        plugin.draw_ui();
        plugin.keys(&[0x76]);
        plugin.keys(&[]);
        plugin.pad(Some(Pad {
            buttons: 0x4,
            ..Pad::default()
        }));
        natives::during_tick(|| bus.drain());

        with_state(|s| {
            assert_eq!(s.ticks, 2);
            assert_eq!(s.fiber_steps, 2);
            assert_eq!(s.ui_tabs, 1);
            assert_eq!(s.ui_dispatches, 1);
            assert_eq!(s.pad_callbacks, 1);
            assert_eq!(s.keys, [(0x76, 1), (0x76, 0)]);
            assert_eq!(s.events, [("demo.ping".to_owned(), "42".to_owned())]);
        });
        assert_eq!(REC_RECTS.load(Ordering::SeqCst), 1);
        assert!(REC_TEXT_OK.load(Ordering::SeqCst));

        // Shutdown invokes `vise_plugin_shutdown` and stops further dispatch.
        plugin.shutdown();
        with_state(|s| {
            assert!(s.shutdown_called);
        });
        plugin.tick(0.016);
        plugin.draw(&overlay);
        plugin.keys(&[0x76]);
        with_state(|s| {
            assert_eq!(s.ticks, 2);
            assert_eq!(s.ui_dispatches, 1);
            assert_eq!(s.keys.len(), 2);
        });

        STATE.with(|cell| *cell.borrow_mut() = None);
    }

    #[test]
    fn refused_init_drops_ticks_registered_during_init() {
        static TICK_RUNS: AtomicUsize = AtomicUsize::new(0);
        static REGISTERED_OK: AtomicBool = AtomicBool::new(false);

        extern "win64" fn leaked_tick(_user: usize, _dt: f64) {
            TICK_RUNS.fetch_add(1, Ordering::SeqCst);
        }

        unsafe extern "win64" fn init_then_refuse(api: &ApiWin64, _info: *mut Info) -> i32 {
            let mut handle = Handle::default();
            let status = unsafe { (api.register_tick)(api.ctx, Some(leaked_tick), 0, &mut handle) };
            REGISTERED_OK.store(status == OK && handle.id != 0, Ordering::SeqCst);
            INVALID
        }

        let dir = tempfile::tempdir().unwrap();
        let (lines, _rx) = mpsc::channel();
        let bus = Arc::new(Bus::default());
        let exports = Win64Exports {
            init: Some(init_then_refuse),
            stop: None,
            watch: None,
            set_ui_bridge: None,
            dispatch_ui: None,
            feed_pad: None,
        };
        let err = unsafe {
            start_win64_with_exports(
                exports,
                dir.path(),
                &dir.path().join("refused.asi"),
                lines,
                0x0001_4000_0000,
                bus,
                0x6af7_83d4,
                0x1000,
                0x10,
            )
        };
        assert!(err.is_err(), "refused init must return Err");
        assert!(
            REGISTERED_OK.load(Ordering::SeqCst),
            "register_tick during init must succeed before init refuses"
        );
        assert_eq!(TICK_RUNS.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn faulting_win64_tick_quarantines_after_three_faults_while_healthy_sibling_keeps_running() {
        use std::cell::Cell;

        struct TickState {
            fault_ptr: *const u64,
            fault_calls: AtomicUsize,
            fault_dt_ok: AtomicBool,
            healthy_calls: AtomicUsize,
            healthy_dts: Mutex<Vec<f64>>,
        }

        thread_local! {
            static INIT_STATE: Cell<usize> = const { Cell::new(0) };
        }

        extern "win64" fn faulting_tick(user: usize, dt: f64) {
            // SAFETY: `user` points to the pinned `TickState` alive through the ticks;
            // zero locks or Drop locals are held across the intentional fault.
            let state = unsafe { &*(user as *const TickState) };
            state.fault_calls.fetch_add(1, Ordering::SeqCst);
            if (dt - 0.016).abs() < 1e-9 {
                state.fault_dt_ok.store(true, Ordering::SeqCst);
            }
            // SAFETY: intentional read of a PROT_NONE page to trigger SIGSEGV.
            let _ = unsafe { std::ptr::read_volatile(state.fault_ptr) };
        }

        extern "win64" fn healthy_tick(user: usize, dt: f64) {
            // SAFETY: `user` points to the pinned `TickState` alive through the ticks.
            let state = unsafe { &*(user as *const TickState) };
            state.healthy_calls.fetch_add(1, Ordering::SeqCst);
            state.healthy_dts.lock().unwrap().push(dt);
        }

        unsafe extern "win64" fn plugin_init(api: &ApiWin64, info: *mut Info) -> i32 {
            let user = INIT_STATE.with(Cell::get);
            unsafe {
                (*info).major = 1;
                (*info).minor = 5;
                (*info).name = View::new("FaultGuardTest");
                (*info).version = View::new("1.0.0");
                (*info).author = View::new("PengVIn");
                let mut h1 = Handle::default();
                let mut h2 = Handle::default();
                assert_eq!((api.register_tick)(api.ctx, Some(faulting_tick), user, &mut h1), OK);
                assert_eq!((api.register_tick)(api.ctx, Some(healthy_tick), user, &mut h2), OK);
            }
            OK
        }

        let guard_page = pengvin_linux::mem::Mapping::anonymous(
            pengvin_linux::mem::page_size(),
            pengvin_linux::mem::Access::None,
        )
        .expect("allocate PROT_NONE page");
        let state = TickState {
            fault_ptr: guard_page.addr() as *const u64,
            fault_calls: AtomicUsize::new(0),
            fault_dt_ok: AtomicBool::new(false),
            healthy_calls: AtomicUsize::new(0),
            healthy_dts: Mutex::new(Vec::new()),
        };

        // Direct guarded helper verifies SIGSEGV recovery and Win64 ABI arguments.
        let direct = unsafe {
            call_win64_tick_guarded(faulting_tick, std::ptr::from_ref(&state) as usize, 0.016)
        };
        assert_eq!(direct, Err(libc::SIGSEGV));
        assert!(state.fault_dt_ok.load(Ordering::SeqCst));
        state.fault_calls.store(0, Ordering::SeqCst);
        state.fault_dt_ok.store(false, Ordering::SeqCst);

        INIT_STATE.with(|c| c.set(std::ptr::from_ref(&state) as usize));
        let dir = tempfile::tempdir().unwrap();
        let (lines, _rx) = mpsc::channel();
        let bus = Arc::new(Bus::default());
        let exports = Win64Exports {
            init: Some(plugin_init),
            ..Win64Exports::default()
        };
        let plugin = unsafe {
            start_win64_with_exports(
                exports,
                dir.path(),
                &dir.path().join("fault_guard.asi"),
                lines,
                0x0001_4000_0000,
                bus,
                DEFAULT_TIMESTAMP,
                DEFAULT_IMAGE_SIZE,
                0x20,
            )
        }
        .expect("plugin init succeeds")
        .expect("plugin started");
        INIT_STATE.with(|c| c.set(0));

        for _ in 0..5 {
            plugin.tick(0.016);
        }

        assert_eq!(
            state.fault_calls.load(Ordering::SeqCst),
            3,
            "faulting Win64 tick must quarantine after 3 consecutive faults"
        );
        assert!(
            state.fault_dt_ok.load(Ordering::SeqCst),
            "Win64 tick dt argument (xmm1) must arrive intact"
        );
        assert_eq!(
            state.healthy_calls.load(Ordering::SeqCst),
            5,
            "healthy sibling Win64 tick must continue running across all 5 ticks"
        );
        let dts = state.healthy_dts.lock().unwrap();
        assert_eq!(dts.len(), 5);
        assert!(dts.iter().all(|&dt| (dt - 0.016).abs() < 1e-9));

        plugin.shutdown();
    }
}
