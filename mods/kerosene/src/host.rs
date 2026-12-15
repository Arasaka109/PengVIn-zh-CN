//! The session: the compatibility check, the listeners PengVIn calls, script fibers, and the
//! input state the plugin API reads.
use crate::{
    keyboard::{Capture, Keyboard},
    mouse::Mouse,
    pad::{self, XPad},
};
use pengvin_mod::{
    Callbacks,
    session::{Listeners, Pad, Session},
};
use std::{
    cell::Cell,
    ffi::c_void,
    mem::offset_of,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Mutex, MutexGuard, OnceLock,
        atomic::{AtomicBool, Ordering::*},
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
    /// Detach as the session ends.
    pub unload: unsafe extern "C" fn(*mut c_void),
    /// Runs a script's main function, catching C++ exceptions.
    pub run_script: unsafe extern "C" fn(ScriptMain),
    /// Calls a keyboard handler, catching C++ exceptions.
    pub call_keyboard: unsafe extern "C" fn(KeyboardHandler, u32, u16, u8, i32, i32, i32, i32),
    /// Puts another fault guard (`PV_TRY`) in place on this thread and returns the old one.
    pub swap_guard: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
}

struct Shared {
    session: Session,
    port: Port,
}
// SAFETY: PengVIn keeps every table the session points to alive for the process and its
// functions are thread-safe; the port holds functions and a handle that never change.
unsafe impl Send for Shared {}
unsafe impl Sync for Shared {}

static SHARED: OnceLock<Shared> = OnceLock::new();

pub fn session() -> Option<&'static Session> {
    SHARED.get().map(|s| &s.session)
}

pub fn port() -> Option<&'static Port> {
    SHARED.get().map(|s| &s.port)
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
    if let Some(s) = session() {
        s.host.log(&line.replace(['\n', '\r'], " "));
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
    /// Not PengVIn's mod ABI 2.5 or newer.
    Abi,
    /// Another build of the title than the plugin's addresses are for.
    Build,
}

/// The same checks as SixM's: a full 2.5 session table, major 2, minor 5 or later, and the
/// plugin's title build when it names one.
pub fn compatible(size: u32, major: u16, minor: u16, timestamp: u32, build: u32) -> Result<(), Refusal> {
    if (size as usize) < size_of::<Session>() || major != 2 || minor < 5 {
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
    pad_held: u32,
    pad_kept: u32,
    pub frame_pad: XPad,
    pub connected: bool,
    pub family: i32,
}

static INPUT: Mutex<Input> = Mutex::new(Input {
    keyboard: Keyboard::new(),
    capture: Capture::new(),
    mouse: Mouse::new(),
    pad_held: 0,
    pad_kept: 0,
    frame_pad: XPad { buttons: 0, left_trigger: 0, right_trigger: 0, thumb_lx: 0, thumb_ly: 0, thumb_rx: 0, thumb_ry: 0 },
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

// A fiber can wait on one OS thread and go on on another, and optimized code may keep the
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
    let Some(s) = session() else { return };
    if !in_script() {
        return;
    }
    set_in_script(false);
    // PengVIn refuses waits past a minute.
    let mut resumed = s.fibers.wait(f64::from(ms.min(60_000)));
    while resumed && !PLAYER.load(Acquire) && !STOPPED.load(Acquire) {
        resumed = s.fibers.wait(0.);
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
    let Some(s) = session() else { return };
    let index = {
        let mut scripts = lock(&SCRIPTS);
        scripts.push(Script { module, main, handle: None, live: true });
        scripts.len() - 1
    };
    let handle = s.fibers.spawn(script_fiber, index);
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
    let Some(s) = session() else { return };
    let handles: Vec<u64> = lock(&SCRIPTS)
        .iter_mut()
        .filter(|script| script.live && module.is_none_or(|m| m == script.module))
        .filter_map(|script| {
            script.live = false;
            script.handle
        })
        .collect();
    for h in handles {
        s.fibers.cancel(h);
    }
}

fn tick(player: bool) {
    let (Some(s), Some(port)) = (session(), port()) else { return };
    PLAYER.store(player, Release);
    let focus = s.input_ext.in_view();
    let pad = if focus { s.input_ext.pad_state() } else { None };
    let family = pad::family(pad.is_some(), |slot| (s.input_v25.pad_vendor)(slot));
    let mut moves = Vec::new();
    {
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
    }
    if moves.is_empty() {
        return;
    }
    let handlers = lock(&HANDLERS).clone();
    for t in moves {
        let up = i32::from(!t.down);
        for &h in &handlers {
            // SAFETY: a handler the plugin registered; C++ exceptions stop in the port.
            unsafe { (port.call_keyboard)(h, t.vk, 1, 0, 0, i32::from(t.alt), up, up) };
        }
    }
}

extern "C" fn on_tick(_frame: u32, _dt: f64, player: bool) {
    guarded((), || tick(player));
}

unsafe extern "C" fn on_keys(down: *const u8, n: usize) {
    let down = if down.is_null() || n == 0 {
        &[][..]
    } else {
        // SAFETY: PengVIn lends the held keys for this call.
        unsafe { std::slice::from_raw_parts(down, n) }
    };
    guarded((), || {
        let mut i = input();
        let Input { keyboard, capture, .. } = &mut *i;
        keyboard.poll(down, |vk| capture.key(vk));
    });
}

/// Asked per key and input poll, before the title reads it.
extern "C" fn on_captures(vk: u8) -> bool {
    guarded(false, || {
        let i = input();
        i.capture.key(vk as usize) || i.keyboard.kept(vk as usize)
    })
}

extern "C" fn on_pad(buttons: u32, _left: f32, _right: f32) -> u32 {
    guarded(0, || {
        let mut i = input();
        let taking = i.capture.pad_buttons();
        let (taken, kept) = pad::taken(buttons, i.pad_held, i.pad_kept, taking);
        i.pad_held = buttons;
        i.pad_kept = kept;
        taken
    })
}

extern "C" fn on_gamepad(_slot: u32, connected: bool, state: &mut Pad) -> u32 {
    guarded(0, || {
        if connected {
            let (movement, look) = input().capture.axes();
            pad::hold_axes(state, movement, look);
        }
        0
    })
}

extern "C" fn on_mouse(buttons: u8, _dx: i32, _dy: i32, wheel: i32) -> bool {
    guarded(false, || {
        let focus = session().is_some_and(|s| s.input_ext.in_view());
        input().mouse.sample(buttons, wheel, focus)
    })
}

extern "C" fn on_shutdown() {
    guarded((), || {
        STOPPED.store(true, Release);
        if let Some(port) = port() {
            // SAFETY: the plugin's detach; C++ exceptions stop in the port.
            unsafe { (port.unload)(port.module) };
        }
        unregister_scripts(None);
        lock(&HANDLERS).clear();
    });
}

fn listen(l: &mut Listeners) {
    let fits = |end: usize| l.size as usize >= end;
    if fits(offset_of!(Listeners, input) + size_of::<Callbacks>()) {
        l.input.keys = Some(on_keys);
        l.input.captures = Some(on_captures);
        l.input.pad = Some(on_pad);
    }
    if fits(offset_of!(Listeners, tick) + 8) {
        l.tick = Some(on_tick);
    }
    if fits(offset_of!(Listeners, shutdown) + 8) {
        l.shutdown = Some(on_shutdown);
    }
    if fits(offset_of!(Listeners, mouse) + 8) {
        l.mouse = Some(on_mouse);
    }
    if fits(offset_of!(Listeners, gamepad_mut) + 8) {
        l.gamepad_mut = Some(on_gamepad);
    }
}

fn attach(s: &Session, listeners: &mut Listeners, port: &Port) -> bool {
    if (port.size as usize) < size_of::<Port>() {
        s.host.log("the plugin's port table is too small for this shim");
        return false;
    }
    match compatible(s.size, s.major, s.minor, s.host.timestamp, port.build) {
        Err(Refusal::Abi) => {
            s.host.log("this plugin needs PengVIn's mod ABI 2.5 (pengvin_mod_v2)");
            return false;
        }
        Err(Refusal::Build) => {
            s.host.log(&format!("this plugin is for title build {}, not {}", port.build, s.host.timestamp));
            return false;
        }
        Ok(()) => {}
    }
    if s.data_dir.is_null() || SHARED.set(Shared { session: *s, port: *port }).is_err() {
        return false;
    }
    listen(listeners);
    STARTUP.store(true, Release);
    // SAFETY: the plugin's attach, once.
    let loaded = unsafe { (port.load)(port.module) } != 0;
    STARTUP.store(false, Release);
    if !loaded {
        unregister_scripts(None);
        log("the plugin refused to load");
        return false;
    }
    true
}

/// Called from the plugin's `pengvin_mod_v2`.
///
/// # Safety
/// PengVIn's arguments to `pengvin_mod_v2`, and a port whose functions stay valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vhshim_attach(session: *const Session, listeners: *mut Listeners, port: *const Port) -> bool {
    if session.is_null() || listeners.is_null() || port.is_null() {
        return false;
    }
    // SAFETY: valid for this call, the caller's promise.
    guarded(false, || unsafe { attach(&*session, &mut *listeners, &*port) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_full_2_5_session_for_the_plugins_build_is_accepted() {
        let full = size_of::<Session>() as u32;
        const BUILD: u32 = 1794606036;
        let cases = [
            ("2.5 on the build", full, 2, 5, BUILD, BUILD, Ok(())),
            ("2.6 on the build", full, 2, 6, BUILD, BUILD, Ok(())),
            ("2.4", full, 2, 4, BUILD, BUILD, Err(Refusal::Abi)),
            ("3.0", full, 3, 0, BUILD, BUILD, Err(Refusal::Abi)),
            ("a short table", full - 8, 2, 5, BUILD, BUILD, Err(Refusal::Abi)),
            ("another build", full, 2, 5, BUILD + 1, BUILD, Err(Refusal::Build)),
            ("a plugin for any build", full, 2, 5, 1, 0, Ok(())),
        ];
        for (name, size, major, minor, timestamp, build, want) in cases {
            assert_eq!(compatible(size, major, minor, timestamp, build), want, "case {name}");
        }
    }
}
