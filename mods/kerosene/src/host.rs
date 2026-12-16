//! The ABI v1 host bridge: compatibility checks, `ModCallbacks` dispatch, cooperative script
//! fibers, retained 2D overlay replay, and the input state the plugin API reads.
use crate::{
    draw, fibers,
    keyboard::{Capture, Keyboard},
    mouse::Mouse,
    pad::{self, XPad},
};
use pengvin_mod::{
    ABI_VERSION, Host, HostApi, LogLevel, ModCallbacks,
    input::{BLOCK_MOUSE, Pad},
    overlay::Overlay,
};
use std::{
    cell::Cell,
    ffi::{CString, c_char, c_void},
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    sync::{
        Mutex, MutexGuard, OnceLock,
        atomic::{AtomicBool, AtomicI32, Ordering::*},
    },
};

pub type ScriptMain = unsafe extern "C" fn();
pub type KeyboardHandler = unsafe extern "C" fn(u32, u16, u8, i32, i32, i32, i32);

/// What the plugin's C++ side hands the shim: `VhshimPort` in compat/include/vhshim.h.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Port {
    pub size: u32,
    /// The title's PE timestamp the plugin was written for, or 0 for any build.
    pub build: u32,
    /// The handle the plugin sees as its own module.
    pub module: *mut c_void,
    /// DllMain-style attach, with `pv_startup()` true. Nonzero: loaded.
    pub load: unsafe extern "C" fn(*mut c_void) -> i32,
    /// Detach when the session ends.
    pub unload: unsafe extern "C" fn(*mut c_void),
    /// Runs a script's main function, catching C++ exceptions.
    pub run_script: unsafe extern "C" fn(ScriptMain),
    /// Calls a keyboard handler, catching C++ exceptions.
    pub call_keyboard: unsafe extern "C" fn(KeyboardHandler, u32, u16, u8, i32, i32, i32, i32),
    /// Puts another fault guard (`PV_TRY`) in place on this thread and returns the old one.
    pub swap_guard: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
}

struct Shared {
    host: Host,
    port: Port,
    data_dir_cstr: CString,
    data_dir_path: PathBuf,
}
// SAFETY: PengVIn pins `HostApi` until after `ModCallbacks::shutdown` returns and its services
// are safe to reference from any thread; `Port` holds function pointers and a static handle.
unsafe impl Send for Shared {}
unsafe impl Sync for Shared {}

static SHARED: OnceLock<Shared> = OnceLock::new();

pub fn host() -> Option<Host> {
    SHARED.get().map(|s| s.host)
}

pub fn port() -> Option<&'static Port> {
    SHARED.get().map(|s| &s.port)
}

pub fn data_dir_cstr() -> *const c_char {
    SHARED.get().map_or(c"".as_ptr(), |s| s.data_dir_cstr.as_ptr())
}

pub fn data_dir_path() -> Option<&'static Path> {
    SHARED.get().map(|s| s.data_dir_path.as_path())
}

static WINDOW_W: AtomicI32 = AtomicI32::new(1920);
static WINDOW_H: AtomicI32 = AtomicI32::new(1080);

pub fn window_size() -> (i32, i32) {
    (WINDOW_W.load(Acquire), WINDOW_H.load(Acquire))
}

/// A player is in the world: the old runtime ran scripts and key handlers only then.
pub static PLAYER: AtomicBool = AtomicBool::new(false);
/// The plugin is loading: the only time it may change the title's code.
pub static STARTUP: AtomicBool = AtomicBool::new(false);
/// The session is ending.
pub static STOPPED: AtomicBool = AtomicBool::new(false);

pub fn lock<T>(m: &'static Mutex<T>) -> MutexGuard<'static, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Never unwinds into C or C++: a panic becomes `fallback`.
pub fn guarded<R>(fallback: R, f: impl FnOnce() -> R) -> R {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(fallback)
}

pub fn log(line: &str) {
    if let Some(h) = host() {
        h.log(LogLevel::Info, &line.replace(['\n', '\r'], " "));
    }
}

/// Runs code PengVIn guards itself (natives, Win64 calls) with this thread's `PV_TRY` guard
/// set aside, so PengVIn recovers its faults instead of the plugin jumping over its frames.
pub fn unguarded<R>(f: impl FnOnce() -> R) -> R {
    struct Restore(Option<(&'static Port, *mut c_void)>);
    impl Drop for Restore {
        fn drop(&mut self) {
            if let Some((port, saved)) = self.0 {
                // SAFETY: the guard taken out below, back on the same thread.
                unsafe { (port.swap_guard)(saved) };
            }
        }
    }
    // SAFETY: the port's function swaps this thread's guard pointer only.
    let _restore = Restore(port().map(|p| (p, unsafe { (p.swap_guard)(std::ptr::null_mut()) })));
    f()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Not PengVIn's native Linux mod ABI v1.
    Abi,
    /// Another build of the title than the plugin's addresses are for.
    Build,
}

/// Validates ABI v1 version, struct sizes, and the plugin's title build when it names one.
pub fn compatible(
    abi_version: u32,
    host_size: u32,
    callbacks_size: u32,
    timestamp: u32,
    build: u32,
) -> Result<(), Refusal> {
    if abi_version != ABI_VERSION
        || (host_size as usize) < size_of::<HostApi>()
        || (callbacks_size as usize) < size_of::<ModCallbacks>()
    {
        return Err(Refusal::Abi);
    }
    if build != 0 && timestamp != build {
        return Err(Refusal::Build);
    }
    Ok(())
}

pub struct Input {
    pub keyboard: Keyboard,
    pub capture: Capture,
    pub mouse: Mouse,
    pad_held: [u32; 8],
    pad_kept: [u32; 8],
    pub frame_pad: XPad,
    pub connected: bool,
    pub family: i32,
}

static INPUT: Mutex<Input> = Mutex::new(Input {
    keyboard: Keyboard::new(),
    capture: Capture::new(),
    mouse: Mouse::new(),
    pad_held: [0; 8],
    pad_kept: [0; 8],
    frame_pad: XPad {
        buttons: 0,
        left_trigger: 0,
        right_trigger: 0,
        thumb_lx: 0,
        thumb_ly: 0,
        thumb_rx: 0,
        thumb_ry: 0,
    },
    connected: false,
    family: -1,
});

pub fn input() -> MutexGuard<'static, Input> {
    lock(&INPUT)
}

pub static HANDLERS: Mutex<Vec<KeyboardHandler>> = Mutex::new(Vec::new());

pub struct Script {
    pub module: usize,
    pub main: ScriptMain,
    pub handle: Option<u64>,
    pub live: bool,
}

pub static SCRIPTS: Mutex<Vec<Script>> = Mutex::new(Vec::new());

thread_local! {
    /// This thread runs one of the plugin's script fibers right now.
    static IN_SCRIPT: Cell<bool> = const { Cell::new(false) };
}

// A fiber can wait on one OS thread and resume on another, and optimized code may keep the
// address of a thread's flag across the switch. The flag is read and written only here,
// out of line, so each use finds the flag of the thread it runs on.
#[inline(never)]
pub fn in_script() -> bool {
    IN_SCRIPT.get()
}

#[inline(never)]
fn set_in_script(on: bool) {
    IN_SCRIPT.set(on);
}

/// Gives the title the rest of this frame and `ms` more, then, like the old runtime, waits
/// for a player. Only a script's fiber waits; anywhere else this returns at once.
pub fn wait(ms: u32) {
    if !in_script() {
        return;
    }
    set_in_script(false);
    let mut resumed = fibers::wait(f64::from(ms.min(60_000)));
    while resumed && !PLAYER.load(Acquire) && !STOPPED.load(Acquire) {
        resumed = fibers::wait(0.0);
    }
    // Possibly another OS thread than before the wait.
    set_in_script(true);
}

extern "C" fn script_fiber(index: usize) {
    let Some(port) = port() else { return };
    let main = match lock(&SCRIPTS).get(index) {
        Some(script) if script.live => script.main,
        _ => return,
    };
    set_in_script(true);
    if !PLAYER.load(Acquire) {
        wait(0);
    }
    // SAFETY: the plugin's own script function; C++ exceptions stop in the port.
    let _ = catch_unwind(|| unsafe { (port.run_script)(main) });
    set_in_script(false);
    if let Some(script) = lock(&SCRIPTS).get_mut(index) {
        script.live = false;
    }
}

pub fn register_script(module: usize, main: ScriptMain) {
    if host().is_none() {
        return;
    }
    let index = {
        let mut scripts = lock(&SCRIPTS);
        scripts.push(Script { module, main, handle: None, live: true });
        scripts.len() - 1
    };
    let handle = fibers::spawn(script_fiber, index);
    let mut scripts = lock(&SCRIPTS);
    match handle {
        Some(h) => scripts[index].handle = Some(h),
        None => {
            scripts[index].live = false;
            drop(scripts);
            log("a script could not be started");
        }
    }
}

/// Stops the module's scripts (every script for `None`).
pub fn unregister_scripts(module: Option<usize>) {
    let handles: Vec<u64> = lock(&SCRIPTS)
        .iter_mut()
        .filter(|script| script.live && module.is_none_or(|m| m == script.module))
        .filter_map(|script| {
            script.live = false;
            script.handle
        })
        .collect();
    for h in handles {
        let _ = fibers::cancel(h);
    }
}

fn tick(dt: f64, player: bool) {
    if STOPPED.load(Acquire) {
        return;
    }
    let (Some(h), Some(port)) = (host(), port()) else { return };
    PLAYER.store(player, Release);
    let focus = h.input().window_focused();
    let pad = if focus {
        (0..8).find_map(|slot| h.input().pad_state(slot))
    } else {
        None
    };
    let family = pad::family(pad.is_some(), |slot| h.input().pad_vendor(slot));
    let mut moves = Vec::new();
    let mouse_captured = {
        let mut i = input();
        i.capture.rotate();
        i.frame_pad = pad.as_ref().map(pad::xinput).unwrap_or_default();
        i.connected = pad.is_some();
        i.family = family;
        i.mouse.frame(focus);
        if player {
            let frame_pad = i.frame_pad;
            i.keyboard.frame(&frame_pad, &mut moves);
        } else {
            i.keyboard.idle();
        }
        i.mouse.captured()
    };
    if mouse_captured {
        h.input().block_title(BLOCK_MOUSE);
    }
    if !moves.is_empty() {
        let handlers = lock(&HANDLERS).clone();
        for t in moves {
            let up = i32::from(!t.down);
            for &handler in &handlers {
                // SAFETY: a handler the plugin registered; C++ exceptions stop in the port.
                unsafe { (port.call_keyboard)(handler, t.vk, 1, 0, 0, i32::from(t.alt), up, up) };
            }
        }
    }
    draw::begin_tick();
    fibers::tick(dt);
    draw::commit_tick();
}

unsafe extern "C" fn on_tick(_user: usize, _frame: u32, dt: f64, player_ready: bool) {
    guarded((), || tick(dt, player_ready));
}

unsafe extern "C" fn on_overlay(_user: usize, surface: *const Overlay) {
    if surface.is_null() || STOPPED.load(Acquire) {
        return;
    }
    // SAFETY: read only the leading `size` field before forming `&Overlay`.
    let surface_size = unsafe { (&raw const (*surface).size).read() };
    if (surface_size as usize) < size_of::<Overlay>() {
        return;
    }
    // SAFETY: `surface` is verified non-null and covers `Overlay` for this synchronous call.
    let overlay = unsafe { &*surface };
    guarded((), || {
        let (w, h) = (overlay.width, overlay.height);
        if w > 64.0 && h > 64.0 && w.is_finite() && h.is_finite() {
            WINDOW_W.store(w as i32, Release);
            WINDOW_H.store(h as i32, Release);
        }
        draw::render(overlay);
    });
}

unsafe extern "C" fn on_key(
    _user: usize,
    vk: u8,
    down: bool,
    repeats: u16,
    modifiers: u8,
) -> bool {
    if STOPPED.load(Acquire) {
        return false;
    }
    guarded(false, || {
        let mut i = input();
        let Input { keyboard, capture, .. } = &mut *i;
        keyboard.on_key(vk, down, repeats, modifiers, |k| capture.key(k))
    })
}

unsafe extern "C" fn on_mouse(
    _user: usize,
    buttons: u8,
    _dx: i32,
    _dy: i32,
    wheel: i32,
) -> bool {
    if STOPPED.load(Acquire) {
        return false;
    }
    guarded(false, || {
        let focus = host().is_some_and(|h| h.input().window_focused());
        input().mouse.sample(buttons, wheel, focus)
    })
}

unsafe extern "C" fn on_gamepad(
    _user: usize,
    slot: u32,
    connected: bool,
    pad: *mut Pad,
) -> u32 {
    if pad.is_null() || STOPPED.load(Acquire) {
        return 0;
    }
    // SAFETY: `pad` is exclusively borrowed for this synchronous host call.
    let state = unsafe { &mut *pad };
    guarded(0, || {
        let mut i = input();
        let slot_idx = usize::try_from(slot).ok().filter(|&s| s < 8);
        if !connected {
            if let Some(s) = slot_idx {
                i.pad_held[s] = 0;
                i.pad_kept[s] = 0;
            }
            return 0;
        }
        let taking = i.capture.pad_buttons();
        let buttons = state.buttons;
        let taken = if let Some(s) = slot_idx {
            let (t, k) = pad::taken(buttons, i.pad_held[s], i.pad_kept[s], taking);
            i.pad_held[s] = buttons;
            i.pad_kept[s] = k;
            t
        } else {
            buttons & taking
        };
        let (movement, look) = i.capture.axes();
        pad::hold_axes(state, movement, look);
        taken
    })
}

unsafe extern "C" fn on_shutdown(_user: usize) {
    guarded((), || {
        STOPPED.store(true, Release);
        if let Some(port) = port() {
            // SAFETY: the plugin's detach; C++ exceptions stop in the port.
            unsafe { (port.unload)(port.module) };
        }
        unregister_scripts(None);
        fibers::cancel_all();
        draw::clear();
        lock(&HANDLERS).clear();
    });
}

/// # Safety
/// `host_ptr`, `callbacks_ptr`, and `port_ptr` must be non-null pointers valid for this call.
unsafe fn attach(
    host_ptr: *const HostApi,
    callbacks_ptr: *mut ModCallbacks,
    port_ptr: *const Port,
) -> bool {
    let Some(h) = (unsafe { Host::from_raw(host_ptr) }) else {
        return false;
    };
    // SAFETY: read only the leading `size` fields before forming full references.
    let cb_size = unsafe { (&raw const (*callbacks_ptr).size).read() };
    let port_size = unsafe { (&raw const (*port_ptr).size).read() };
    if (port_size as usize) < size_of::<Port>() {
        h.log(LogLevel::Error, "the plugin's port table is too small for this shim");
        return false;
    }
    // SAFETY: verified `port_size >= size_of::<Port>()`.
    let port = unsafe { *port_ptr };
    match compatible(
        h.raw().abi_version,
        h.raw().size,
        cb_size,
        h.title_timestamp(),
        port.build,
    ) {
        Err(Refusal::Abi) => {
            h.log(
                LogLevel::Error,
                "this plugin needs PengVIn's native mod ABI v1 (pengvin_mod_entry)",
            );
            return false;
        }
        Err(Refusal::Build) => {
            h.log(
                LogLevel::Error,
                &format!(
                    "this plugin is for title build {}, not {}",
                    port.build,
                    h.title_timestamp()
                ),
            );
            return false;
        }
        Ok(()) => {}
    }

    let data_dir = h.data_dir();
    if data_dir.is_empty() {
        h.log(LogLevel::Error, "host provided an empty data_dir");
        return false;
    }
    let Ok(data_dir_cstr) = CString::new(data_dir) else {
        h.log(LogLevel::Error, "host data_dir contains an interior NUL byte");
        return false;
    };
    let shared = Shared {
        host: h,
        port,
        data_dir_cstr,
        data_dir_path: PathBuf::from(data_dir),
    };
    if SHARED.set(shared).is_err() {
        return false;
    }

    STARTUP.store(true, Release);
    // SAFETY: the plugin's attach, once.
    let loaded = unsafe { (port.load)(port.module) } != 0;
    STARTUP.store(false, Release);
    if !loaded {
        unregister_scripts(None);
        fibers::cancel_all();
        log("the plugin refused to load");
        return false;
    }

    // SAFETY: verified `cb_size >= size_of::<ModCallbacks>()` and exclusively borrowed.
    let callbacks = unsafe { &mut *callbacks_ptr };
    callbacks.user = 0;
    callbacks.tick = Some(on_tick);
    callbacks.overlay = Some(on_overlay);
    callbacks.on_key = Some(on_key);
    callbacks.on_mouse = Some(on_mouse);
    callbacks.on_gamepad = Some(on_gamepad);
    callbacks.shutdown = Some(on_shutdown);
    true
}

/// Called from the plugin's `pengvin_mod_entry`.
///
/// # Safety
/// PengVIn's arguments to `pengvin_mod_entry`, and a port whose functions stay valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vhshim_attach(
    host_ptr: *const HostApi,
    callbacks_ptr: *mut ModCallbacks,
    port_ptr: *const Port,
) -> bool {
    if host_ptr.is_null() || callbacks_ptr.is_null() || port_ptr.is_null() {
        return false;
    }
    // SAFETY: valid for this call, the caller's promise.
    guarded(false, || unsafe { attach(host_ptr, callbacks_ptr, port_ptr) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_full_abi_v1_host_for_the_plugins_build_is_accepted() {
        let full_host = size_of::<HostApi>() as u32;
        let full_cb = size_of::<ModCallbacks>() as u32;
        const BUILD: u32 = 1794606036;
        let cases = [
            ("v1 on the build", ABI_VERSION, full_host, full_cb, BUILD, BUILD, Ok(())),
            ("v1 larger tables", ABI_VERSION, full_host + 16, full_cb + 8, BUILD, BUILD, Ok(())),
            ("wrong abi version", ABI_VERSION + 1, full_host, full_cb, BUILD, BUILD, Err(Refusal::Abi)),
            ("short HostApi", ABI_VERSION, full_host - 8, full_cb, BUILD, BUILD, Err(Refusal::Abi)),
            ("short ModCallbacks", ABI_VERSION, full_host, full_cb - 8, BUILD, BUILD, Err(Refusal::Abi)),
            ("another build", ABI_VERSION, full_host, full_cb, BUILD + 1, BUILD, Err(Refusal::Build)),
            ("a plugin for any build", ABI_VERSION, full_host, full_cb, 1, 0, Ok(())),
        ];
        for (name, ver, host_sz, cb_sz, timestamp, build, want) in cases {
            assert_eq!(compatible(ver, host_sz, cb_sz, timestamp, build), want, "case {name}");
        }
    }
}
