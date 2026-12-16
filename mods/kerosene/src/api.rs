//! The plugin API: ViceHook's SDK (`vicehook/inc/main.h`, Script Hook V's shape) and the
//! `pv_*` extensions of the old PengVIn Mods runtime, over `pengvin_mod::Host`. Names and C
//! signatures are the SDK's; `compat/include/vhshim.h` lists the shim's own helpers.
#![allow(non_snake_case)]
use crate::{
    draw,
    host::{self, KeyboardHandler, ScriptMain, guarded, input, lock, log},
    keyboard,
    native::{Builder, RESULT_CELLS},
    near,
    pad::XPad,
    text,
};
use pengvin_mod::input::{BLOCK_ALL_PAD, BLOCK_KEYBOARD, BLOCK_MOUSE, BLOCK_PAD_NAV};
use std::{
    cell::UnsafeCell,
    ffi::{CStr, CString, c_char, c_void},
    ptr::null_mut,
    sync::{Mutex, atomic::Ordering::*},
};

fn c_text<'a>(s: *const c_char) -> Option<std::borrow::Cow<'a, str>> {
    // SAFETY: the SDK passes nul-terminated strings, valid for the call.
    (!s.is_null()).then(|| unsafe { CStr::from_ptr(s) }.to_string_lossy())
}

// ---- Scripts ----------------------------------------------------------------------------

#[unsafe(no_mangle)]
pub extern "C" fn scriptRegister(module: *mut c_void, main: Option<ScriptMain>) {
    guarded((), || {
        if let Some(main) = main {
            host::register_script(module as usize, main);
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn scriptUnregister(module: *mut c_void) {
    guarded((), || host::unregister_scripts(Some(module as usize)))
}

/// `scriptWait` itself is C++ (compat/runtime.cpp): it sets this thread's fault guard aside
/// across the wait, since the fiber may resume on another thread.
#[unsafe(no_mangle)]
pub extern "C" fn vhshim_wait(ms: u32) {
    guarded((), || host::wait(ms))
}

#[unsafe(no_mangle)]
pub extern "C" fn vhshim_in_script() -> bool {
    host::in_script()
}

#[unsafe(no_mangle)]
pub extern "C" fn vhshim_stopping() -> bool {
    host::STOPPED.load(Acquire)
}

// ---- Natives ----------------------------------------------------------------------------

thread_local! {
    static CALL: UnsafeCell<Builder> = const { UnsafeCell::new(Builder::new()) };
}

fn with_call<R>(f: impl FnOnce(&mut Builder) -> R) -> R {
    // SAFETY: this thread's builder; no call below re-enters it.
    CALL.with(|c| f(unsafe { &mut *c.get() }))
}

static WARNED: Mutex<Vec<u64>> = Mutex::new(Vec::new());

fn warn_once(hash: u64, why: &str) {
    let mut warned = lock(&WARNED);
    if warned.len() < 512 && !warned.contains(&hash) {
        warned.push(hash);
        drop(warned);
        log(&format!("native {hash:016X}: {why}"));
    }
}

fn invoke(hash: u64, args: &[u64]) -> Option<[u64; RESULT_CELLS]> {
    let h = host::host()?;
    if !h.natives().exists(hash) {
        warn_once(hash, "not bound in this title");
        return None;
    }
    // SAFETY: the plugin answers for the signature, as with ViceHook; PengVIn checks the
    // thread and argument count and recovers a faulting handler.
    host::unguarded(|| unsafe { h.natives().call::<RESULT_CELLS>(hash, args) })
}

#[unsafe(no_mangle)]
pub extern "C" fn nativeInit(hash: u64) {
    with_call(|b| b.init(hash))
}

#[unsafe(no_mangle)]
pub extern "C" fn nativePush64(cell: u64) {
    with_call(|b| b.push(cell))
}

/// The 16 result cells, zero when the call was not made; valid until the next call on
/// this thread.
#[unsafe(no_mangle)]
pub extern "C" fn nativeCall() -> *mut u64 {
    with_call(|b| {
        if b.overflowed() {
            log("a native call had more than 32 argument cells and was not made");
        }
        let cells = b.call(|hash, args| guarded(None, || invoke(hash, args)));
        cells.as_mut_ptr()
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nativeExists(hash: u64) -> i32 {
    guarded(0, || i32::from(host::host().is_some_and(|h| h.natives().exists(hash))))
}

// ---- Keyboard and pad -------------------------------------------------------------------

#[unsafe(no_mangle)]
pub extern "C" fn keyboardHandlerRegister(handler: Option<KeyboardHandler>) {
    guarded((), || {
        let Some(h) = handler else { return };
        let mut handlers = lock(&host::HANDLERS);
        if !handlers.iter().any(|&x| x as usize == h as usize) {
            handlers.push(h);
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn keyboardHandlerUnregister(handler: Option<KeyboardHandler>) {
    guarded((), || {
        if let Some(h) = handler {
            lock(&host::HANDLERS).retain(|&x| x as usize != h as usize);
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn blockGameInput(what: u32) {
    guarded((), || {
        input().capture.request(what);
        let mut mask = 0u32;
        if what & keyboard::BLOCK_KEYBOARD != 0 {
            mask |= BLOCK_KEYBOARD;
        }
        if what & keyboard::BLOCK_PAD_NAV != 0 {
            mask |= BLOCK_PAD_NAV;
        }
        if what & (keyboard::BLOCK_PAD_MOVEMENT | keyboard::BLOCK_PAD_LOOK)
            == (keyboard::BLOCK_PAD_MOVEMENT | keyboard::BLOCK_PAD_LOOK)
        {
            mask |= BLOCK_ALL_PAD;
        }
        if mask != 0
            && let Some(h) = host::host()
        {
            h.input().block_title(mask);
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn pv_capture_key(vk: i32) {
    guarded((), || input().capture.request_key(vk))
}

/// # Safety
/// `out` is null or points to a `VhPad`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn getPadState(out: *mut XPad) -> i32 {
    if out.is_null() {
        return 0;
    }
    let (pad, connected) = guarded((XPad::default(), false), || {
        let i = input();
        (i.frame_pad, i.connected)
    });
    // SAFETY: checked above; the caller's promise.
    unsafe { out.write(pad) };
    i32::from(connected)
}

#[unsafe(no_mangle)]
pub extern "C" fn pv_pad_family() -> i32 {
    guarded(-1, || input().family)
}

#[unsafe(no_mangle)]
pub extern "C" fn gameInView() -> i32 {
    i32::from(vhshim_in_view())
}

#[unsafe(no_mangle)]
pub extern "C" fn vhshim_in_view() -> bool {
    guarded(false, || host::host().is_some_and(|h| h.input().window_focused()))
}

/// PengVIn has neither ViceHook's console nor its plugin reload: no keys of its own.
#[unsafe(no_mangle)]
pub extern "C" fn getHookKey(which: i32) -> i32 {
    if (0..=1).contains(&which) { 0 } else { -1 }
}

/// Only "no key" can be set, which is what each already has.
#[unsafe(no_mangle)]
pub extern "C" fn setHookKey(which: i32, vk: i32) -> i32 {
    i32::from((0..=1).contains(&which) && vk == 0)
}

#[unsafe(no_mangle)]
pub extern "C" fn pv_capture_mouse(on: i32) {
    guarded((), || {
        let focus = vhshim_in_view();
        input().mouse.set_capture(on != 0, focus);
        if on != 0
            && focus
            && let Some(h) = host::host()
        {
            h.input().block_title(BLOCK_MOUSE);
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn pv_mouse_down(vk: i32) -> i32 {
    guarded(0, || i32::from(input().mouse.down(vk)))
}

#[unsafe(no_mangle)]
pub extern "C" fn pv_take_wheel() -> i32 {
    guarded(0, || input().mouse.take_wheel())
}

// ---- Drawing ----------------------------------------------------------------------------

#[unsafe(no_mangle)]
pub extern "C" fn drawRect(x: f32, y: f32, w: f32, h: f32, rgba: u32) {
    guarded((), || draw::rect(x, y, w, h, rgba))
}

#[unsafe(no_mangle)]
pub extern "C" fn drawText(utf8: *const c_char, x: f32, y: f32, size: f32, rgba: u32, align: i32) {
    guarded((), || {
        if let Some(t) = c_text(utf8) {
            draw::text(&text::fold(&t), x, y, size, rgba, align);
        }
    })
}

/// A path relative to the plugin's data folder, or an absolute one inside it.
#[unsafe(no_mangle)]
pub extern "C" fn createTexture(utf8_path: *const c_char) -> i32 {
    guarded(-1, || match (host::data_dir_path(), utf8_path.is_null()) {
        // SAFETY: a nul-terminated path, valid for the call.
        (Some(dir), false) => match unsafe { CStr::from_ptr(utf8_path) }.to_str() {
            Ok(path) => draw::create_texture(dir, path),
            Err(_) => -1,
        },
        _ => -1,
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn drawImage(texture: i32, x: f32, y: f32, w: f32, h: f32, opacity: f32) {
    guarded((), || draw::draw_image(texture, x, y, w, h, opacity))
}

#[unsafe(no_mangle)]
pub extern "C" fn showNotification(utf8: *const c_char) {
    guarded((), || {
        if let (Some(h), Some(t)) = (host::host(), c_text(utf8)) {
            h.toast(&text::fold(&t), 5000);
        }
    })
}

/// The cached overlay viewport size, falling back to 1920x1080 before the first overlay frame.
///
/// # Safety
/// Both pointers are writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vhshim_window_size(w: *mut i32, h: *mut i32) {
    let (pw, ph) = host::window_size();
    // SAFETY: the caller's promise.
    unsafe {
        if !w.is_null() {
            w.write(pw);
        }
        if !h.is_null() {
            h.write(ph);
        }
    }
}

// ---- The title and the host -------------------------------------------------------------

#[unsafe(no_mangle)]
pub extern "C" fn getGameVersion() -> u32 {
    host::host().map_or(0, |h| h.title_timestamp())
}

/// The ViceHook version the old runtime reported.
#[unsafe(no_mangle)]
pub extern "C" fn getHookVersion() -> u32 {
    0x000900
}

#[unsafe(no_mangle)]
pub extern "C" fn getGameBase() -> *mut c_void {
    host::host().map_or(null_mut(), |h| h.title_base() as *mut c_void)
}

#[unsafe(no_mangle)]
pub extern "C" fn logLine(utf8: *const c_char) {
    guarded((), || {
        if let Some(t) = c_text(utf8) {
            log(&t);
        }
    })
}

/// # Safety
/// Both pointers are writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vhshim_image(base: *mut usize, size: *mut usize) {
    let (b, n) = host::host().map_or((0, 0), |h| (h.title_base(), h.title_image_size() as usize));
    // SAFETY: the caller's promise.
    unsafe {
        base.write(b);
        size.write(n);
    }
}

/// PengVIn's data folder for the plugin, `<mods>/.pengvin/data/<mod-id>`.
#[unsafe(no_mangle)]
pub extern "C" fn vhshim_data_dir() -> *const c_char {
    host::data_dir_cstr()
}

#[unsafe(no_mangle)]
pub extern "C" fn pv_tls_block() -> u64 {
    guarded(0, || host::host().map_or(0, |h| h.memory().title_tls_block() as u64))
}

/// The script program of the title's current script thread: thread +0x48 is its frame,
/// frame +8 the program. Zero outside a script tick.
#[unsafe(no_mangle)]
pub extern "C" fn pv_script_program() -> u64 {
    guarded(0, || {
        let Some(h) = host::host() else { return 0 };
        let word = |at: usize| {
            let mut b = [0; 8];
            if h.memory().read(at, &mut b) {
                u64::from_le_bytes(b) as usize
            } else {
                0
            }
        };
        let thread = h.natives().script_thread();
        if thread == 0 {
            return 0;
        }
        let frame = word(thread + 0x48);
        if frame == 0 {
            return 0;
        }
        word(frame + 8) as u64
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn pv_startup() -> i32 {
    i32::from(host::STARTUP.load(Acquire))
}

static PERSISTENT: Mutex<Vec<(CString, usize)>> = Mutex::new(Vec::new());

/// A named pointer kept for the process: set it with a value, read it with null.
#[unsafe(no_mangle)]
pub extern "C" fn pv_persistent(name: *const c_char, value: *mut c_void) -> *mut c_void {
    guarded(null_mut(), || {
        if name.is_null() {
            return null_mut();
        }
        // SAFETY: a nul-terminated name, valid for the call.
        let name = unsafe { CStr::from_ptr(name) };
        let mut kept = lock(&PERSISTENT);
        let at = match kept.iter().position(|(n, _)| n.as_c_str() == name) {
            Some(i) => i,
            None => {
                kept.push((name.to_owned(), 0));
                kept.len() - 1
            }
        };
        if !value.is_null() {
            kept[at].1 = value as usize;
        }
        kept[at].1 as *mut c_void
    })
}

/// The native host shows a plugin no other mod: add-ons that the old runtime loaded beside
/// Kerosene are not loaded here.
#[unsafe(no_mangle)]
pub extern "C" fn pv_enumerate(_callback: Option<unsafe extern "C" fn(*mut c_void, *const c_char)>) {}

/// Display-capture exclusion needs the compositor plane the old runtime had: unavailable.
#[unsafe(no_mangle)]
pub extern "C" fn pv_capture_status() -> i32 {
    -1
}

#[unsafe(no_mangle)]
pub extern "C" fn pv_capture_mode(_on: i32) {}

/// The upper case of `text` for `language` into `out`, nul-terminated. Its length, or 0
/// when it does not fit.
#[unsafe(no_mangle)]
pub extern "C" fn pv_uppercase(language: *const c_char, utf8: *const c_char, out: *mut c_char, cap: usize) -> i32 {
    guarded(0, || {
        let (Some(t), false) = (c_text(utf8), out.is_null()) else { return 0 };
        let lang = c_text(language).unwrap_or_default();
        let up = text::upper(&lang, &t);
        let Ok(n) = i32::try_from(up.len()) else { return 0 };
        if up.len() >= cap {
            return 0;
        }
        // SAFETY: `cap` bytes, the caller's promise; `up.len() + 1 <= cap`.
        unsafe {
            std::ptr::copy_nonoverlapping(up.as_ptr(), out.cast::<u8>(), up.len());
            out.add(up.len()).write(0);
        }
        n
    })
}

/// No HTTP client in the plugin: the check ends at once without a release tag, which
/// Kerosene shows as "couldn't check".
#[unsafe(no_mangle)]
pub extern "C" fn pv_check_update(tag: *mut c_char, size: usize, source: *mut c_char, cap: usize) -> i32 {
    for (p, n) in [(tag, size), (source, cap)] {
        if !p.is_null() && n > 0 {
            // SAFETY: at least one writable byte.
            unsafe { p.write(0) };
        }
    }
    1
}

// ---- Code near the title ----------------------------------------------------------------

const PAGE: usize = 4096;
const MEM_COMMIT_RESERVE: u64 = 0x3000;
const PAGE_READWRITE: u64 = 0x04;
const PROT_READ_EXEC: i32 = 1 | 4;

unsafe extern "C" {
    fn mprotect(addr: *mut c_void, len: usize, prot: i32) -> i32;
}

fn call_win64(f: usize, args: &[u64]) -> Option<u64> {
    let h = host::host()?;
    // SAFETY: PengVIn guards the call; the arguments are the function's.
    host::unguarded(|| unsafe { h.memory().call_win64(f, args) }).ok()
}

fn near_code(at: usize, code: &[u8]) -> Option<usize> {
    let h = host::host()?;
    let image = h.title_base()..h.title_base() + h.title_image_size() as usize;
    if !image.contains(&at) || code.is_empty() || code.len() > PAGE {
        return None;
    }
    let read = |a: usize, out: &mut [u8]| h.memory().read(a, out);
    // Two pages: the code, then the data page the old runtime's stubs write to.
    let len = 2 * PAGE;
    let (alloc, two) = match near::find_import(&read, image.start, b"VirtualAlloc") {
        Some(f) => (f, false),
        None => (near::find_import(&read, image.start, b"VirtualAlloc2")?, true),
    };
    for hint in near::hints(image, at, len, 4096) {
        let (h_addr, l) = (hint as u64, len as u64);
        let got = if two {
            call_win64(alloc, &[u64::MAX, h_addr, l, MEM_COMMIT_RESERVE, PAGE_READWRITE, 0, 0])
        } else {
            call_win64(alloc, &[h_addr, l, MEM_COMMIT_RESERVE, PAGE_READWRITE])
        };
        match got {
            Some(p) if p == h_addr => {
                // SAFETY: two fresh, committed, writable pages; seal the code page RX, leave data RW.
                unsafe {
                    std::ptr::copy_nonoverlapping(code.as_ptr(), hint as *mut u8, code.len());
                    if mprotect(hint as *mut c_void, PAGE, PROT_READ_EXEC) != 0 {
                        return None;
                    }
                }
                return Some(hint);
            }
            None => return None,
            _ => {}
        }
    }
    None
}

/// `code` in a read-execute page within `rel32` reach of `at` in the title image,
/// followed by a writable page. Null when there is no room.
#[unsafe(no_mangle)]
pub extern "C" fn pv_near_code(at: usize, bytes: *const u8, n: usize) -> *mut c_void {
    guarded(null_mut(), || {
        if bytes.is_null() || n == 0 {
            return null_mut();
        }
        // SAFETY: `n` bytes, the caller's promise.
        let code = unsafe { std::slice::from_raw_parts(bytes, n) };
        match near_code(at, code) {
            Some(p) => p as *mut c_void,
            None => {
                log("no memory near the title for a code stub");
                null_mut()
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upper_case_is_written_with_its_terminator_or_not_at_all() {
        // (text, buffer size) -> (result, bytes written up to the terminator)
        let cases: [(&CStr, usize, i32, &[u8]); 3] = [
            (c"straße", 8, 7, b"STRASSE"),
            (c"straße", 7, 0, b""),
            (c"", 1, 0, b""),
        ];
        for (raw, cap, want, bytes) in cases {
            let mut out = vec![b'#' as c_char; cap];
            let n = pv_uppercase(c"de-DE".as_ptr(), raw.as_ptr(), out.as_mut_ptr(), cap);
            assert_eq!(n, want, "{raw:?} into {cap}");
            if n > 0 {
                // SAFETY: the function wrote a terminator.
                assert_eq!(unsafe { CStr::from_ptr(out.as_ptr()) }.to_bytes(), bytes);
            }
        }
    }

    #[test]
    fn a_persistent_pointer_is_kept_by_name() {
        let (a, b) = (0x1000 as *mut c_void, 0x2000 as *mut c_void);
        assert!(pv_persistent(c"test.unset".as_ptr(), null_mut()).is_null());
        assert_eq!(pv_persistent(c"test.one".as_ptr(), a), a);
        assert_eq!(pv_persistent(c"test.two".as_ptr(), b), b);
        assert_eq!(pv_persistent(c"test.one".as_ptr(), null_mut()), a, "read back by name");
        assert_eq!(pv_persistent(c"test.two".as_ptr(), null_mut()), b);
    }

    #[test]
    fn hook_keys_are_none_and_only_none_can_be_set() {
        let cases = [(0, 0, 1), (1, 0, 1), (0, 0x2D, 0), (2, 0, 0), (-1, 0, 0)];
        for (which, vk, want) in cases {
            assert_eq!(setHookKey(which, vk), want, "set {which} to {vk}");
        }
        assert_eq!([getHookKey(0), getHookKey(1), getHookKey(2)], [0, 0, -1]);
    }
}
