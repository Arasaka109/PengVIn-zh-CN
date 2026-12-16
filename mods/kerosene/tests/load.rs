//! Tier 2: the library cargo built for this run (`libkerosene.so`), as the title's host
//! sees it. The load test opens it in this test's own process, with a stand-in for PengVIn's
//! ABI v1 mod host. Every host function the stand-in does not provide aborts the process, so
//! the test also shows which host functions loading touches.
//!
//! One load test: the library can be loaded only once per process (it pins itself), and the
//! signal handlers it installs are process-wide.
//!
//! The library is built with optimisation in every profile (the workspace's Cargo.toml):
//! only optimised code keeps a thread-local's address across a fiber's move to another
//! thread, which the load test checks by ticking across two OS threads.
use pengvin_mod::{
    ABI_VERSION, EntryFn, HostApi, ModCallbacks, Utf8,
    hooks::{MemoryApi, NativesApi},
    input::{InputApi, Pad, PadVendor},
    overlay::{MeshVertex, Overlay},
};
use std::{
    ffi::{CStr, CString, c_char, c_int, c_void},
    path::PathBuf,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering::SeqCst},
    },
    thread,
};

const BUILD: u32 = 1794606036;
const RTLD_NOW: c_int = 2;
const SIGSEGV: c_int = 11;
const SA_SIGINFO: c_int = 4;
const SA_NODEFER: c_int = 0x4000_0000;
const PROT_NONE: c_int = 0;
const PROT_READ: c_int = 1;
const PROT_WRITE: c_int = 2;
const MAP_PRIVATE: c_int = 2;
const MAP_ANONYMOUS: c_int = 0x20;
const PAGE: usize = 4096;

/// glibc's `struct sigaction` on x86-64.
#[repr(C)]
struct SigAction {
    handler: usize,
    mask: [u64; 16],
    flags: c_int,
    restorer: usize,
}

#[repr(C)]
struct DlInfo {
    fname: *const c_char,
    fbase: *mut c_void,
    sname: *const c_char,
    saddr: *mut c_void,
}

unsafe extern "C" {
    fn dlopen(file: *const c_char, mode: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
    fn dlerror() -> *const c_char;
    fn dladdr(address: *const c_void, info: *mut DlInfo) -> c_int;
    fn sigaction(sig: c_int, act: *const SigAction, old: *mut SigAction) -> c_int;
    fn mmap(
        address: *mut c_void,
        len: usize,
        prot: c_int,
        flags: c_int,
        fd: c_int,
        offset: i64,
    ) -> *mut c_void;
    fn mprotect(address: *mut c_void, len: usize, prot: c_int) -> c_int;
    fn alarm(seconds: u32) -> u32;
}

// ---- the stand-in ABI v1 host -----------------------------------------------------------

static LOG: Mutex<Vec<String>> = Mutex::new(Vec::new());
static TOASTS: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// Faults PengVIn's router (here: the stand-in below) was handed.
static ROUTED: AtomicUsize = AtomicUsize::new(0);
static OVERLAY_RECTS: AtomicUsize = AtomicUsize::new(0);
static OVERLAY_TEXTS: AtomicUsize = AtomicUsize::new(0);

fn missing() -> ! {
    eprintln!("the port called a host function the stand-in does not provide");
    std::process::abort()
}
extern "C" fn trap() {
    missing()
}

unsafe extern "C" fn host_log(_ctx: usize, _level: u8, msg: Utf8) {
    // SAFETY: the mod lends `msg` for this synchronous call.
    if let Some(text) = unsafe { msg.text(8192) } {
        LOG.lock().unwrap().push(text.to_owned());
    }
}

unsafe extern "C" fn host_toast(_ctx: usize, msg: Utf8, _duration_ms: u32) {
    // SAFETY: the mod lends `msg` for this synchronous call.
    if let Some(text) = unsafe { msg.text(1024) } {
        TOASTS.lock().unwrap().push(text.to_owned());
    }
}

unsafe extern "C" fn natives_resolve(_name: Utf8) -> u64 {
    0
}
extern "C" fn natives_exists(_hash: u64) -> bool {
    false
}
unsafe extern "C" fn natives_invoke(
    _hash: u64,
    _args: *const u64,
    _arg_count: usize,
    _results: *mut u64,
    _result_cap: usize,
) -> bool {
    false
}
extern "C" fn natives_on_script_thread() -> bool {
    true
}
extern "C" fn natives_script_thread() -> usize {
    0
}

unsafe extern "C" fn memory_read(_addr: usize, _out: *mut u8, _len: usize) -> bool {
    false
}
unsafe extern "C" fn memory_write(_addr: usize, _data: *const u8, _len: usize) -> bool {
    false
}
extern "C" fn memory_is_readable(_addr: usize, _len: usize) -> bool {
    false
}
unsafe extern "C" fn memory_find_pattern(_start: usize, _len: usize, _pattern: Utf8) -> usize {
    0
}
unsafe extern "C" fn memory_call_win64(
    _func: usize,
    _args: *const u64,
    _arg_count: usize,
    _out_rax: *mut u64,
    _out_signal: *mut u32,
) -> bool {
    false
}
extern "C" fn memory_title_tls_block() -> usize {
    0
}
extern "C" fn memory_win32_tid() -> u32 {
    1
}

extern "C" fn input_focus(_ctx: usize, _active: bool) -> bool {
    false
}
extern "C" fn input_block_title(_ctx: usize, _mask: u32) {}
extern "C" fn input_is_key_down(_vk: u8) -> bool {
    false
}
unsafe extern "C" fn input_pad_state(_slot: u32, _out: *mut Pad) -> bool {
    false
}
extern "C" fn input_pad_vendor(_slot: u32) -> u8 {
    PadVendor::Generic as u8
}
unsafe extern "C" fn input_pointer_pos(_out_x: *mut f32, _out_y: *mut f32) -> bool {
    false
}
extern "C" fn input_set_cursor_visible(_ctx: usize, _visible: bool) {}
extern "C" fn input_window_focused() -> bool {
    true
}

/// A full ABI v1 `HostApi`: every unused sub-table points at `trap`.
fn mock_host_api(
    timestamp: u32,
    image: usize,
    image_size: u32,
    data_dir: &'static str,
) -> Box<HostApi> {
    let mut h = Box::<HostApi>::new_uninit();
    let p = h.as_mut_ptr();
    // SAFETY: the box holds a `HostApi`; every word is written before it is read.
    unsafe {
        let words = p.cast::<usize>();
        for i in 0..size_of::<HostApi>() / size_of::<usize>() {
            words.add(i).write(trap as *const () as usize);
        }
        (&raw mut (*p).abi_version).write(ABI_VERSION);
        (&raw mut (*p).size).write(size_of::<HostApi>() as u32);
        (&raw mut (*p).title_base).write(image);
        (&raw mut (*p).title_image_size).write(image_size);
        (&raw mut (*p).title_timestamp).write(timestamp);
        (&raw mut (*p).mod_id).write(Utf8::new("Kerosene"));
        (&raw mut (*p).data_dir).write(Utf8::new(data_dir));
        (&raw mut (*p).ctx).write(0);
        (&raw mut (*p).log).write(host_log);
        (&raw mut (*p).toast).write(host_toast);
        (&raw mut (*p).natives).write(NativesApi {
            resolve: natives_resolve,
            exists: natives_exists,
            invoke: natives_invoke,
            on_script_thread: natives_on_script_thread,
            script_thread: natives_script_thread,
        });
        (&raw mut (*p).memory).write(MemoryApi {
            read: memory_read,
            write: memory_write,
            is_readable: memory_is_readable,
            find_pattern: memory_find_pattern,
            call_win64: memory_call_win64,
            title_tls_block: memory_title_tls_block,
            win32_tid: memory_win32_tid,
        });
        (&raw mut (*p).input).write(InputApi {
            ctx: 0,
            focus: input_focus,
            block_title: input_block_title,
            is_key_down: input_is_key_down,
            pad_state: input_pad_state,
            pad_vendor: input_pad_vendor,
            pointer_pos: input_pointer_pos,
            set_cursor_visible: input_set_cursor_visible,
            window_focused: input_window_focused,
        });
        h.assume_init()
    }
}

#[allow(clippy::too_many_arguments)]
mod mock_overlay_fns {
    use super::*;

    pub unsafe extern "C" fn rect(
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
        OVERLAY_RECTS.fetch_add(1, SeqCst);
    }
    pub unsafe extern "C" fn outline(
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
    pub unsafe extern "C" fn line(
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
    }
    pub unsafe extern "C" fn text(
        _: usize,
        _: f32,
        _: f32,
        _: Utf8,
        _: f32,
        _: f32,
        _: f32,
        _: f32,
        _: f32,
        _: i32,
    ) {
        OVERLAY_TEXTS.fetch_add(1, SeqCst);
    }
    pub unsafe extern "C" fn measure(_: usize, _: Utf8, _: f32, _: *mut f32, _: *mut f32) {}
    pub unsafe extern "C" fn image(
        _: usize,
        _: Utf8,
        _: f32,
        _: f32,
        _: f32,
        _: f32,
        _: f32,
        _: f32,
        _: f32,
        _: f32,
    ) -> i32 {
        1
    }
    pub unsafe extern "C" fn push_clip(_: usize, _: f32, _: f32, _: f32, _: f32) {}
    pub unsafe extern "C" fn pop_clip(_: usize) {}
    pub unsafe extern "C" fn canvas_create(_: usize, _: u32, _: u32) -> u32 {
        0
    }
    pub unsafe extern "C" fn canvas_update(
        _: usize,
        _: u32,
        _: *const u8,
        _: usize,
        _: u32,
    ) -> i32 {
        0
    }
    pub unsafe extern "C" fn canvas_draw(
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
    pub unsafe extern "C" fn canvas_destroy(_: usize, _: u32) {}
    pub unsafe extern "C" fn image_release(_: usize, _: Utf8) -> i32 {
        0
    }
    pub unsafe extern "C" fn image_load_memory(
        _: usize,
        _: u64,
        _: *const u8,
        _: usize,
        _: *mut u32,
        _: *mut u32,
    ) -> i32 {
        0
    }
    pub unsafe extern "C" fn image_draw_memory(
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
    pub unsafe extern "C" fn image_release_memory(_: usize, _: u64) -> i32 {
        0
    }
    pub unsafe extern "C" fn canvas_update_rect(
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
    pub unsafe extern "C" fn circle(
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
    pub unsafe extern "C" fn triangle(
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
    pub unsafe extern "C" fn rect_gradient(
        _: usize,
        _: f32,
        _: f32,
        _: f32,
        _: f32,
        _: *const [f32; 4],
    ) {
    }
    pub unsafe extern "C" fn draw_mesh(
        _: usize,
        _: u32,
        _: *const MeshVertex,
        _: usize,
        _: *const u32,
        _: usize,
    ) {
    }
}

fn mock_overlay(width: f32, height: f32) -> Overlay {
    Overlay {
        size: size_of::<Overlay>() as u32,
        ctx: 0,
        width,
        height,
        rect: mock_overlay_fns::rect,
        outline: mock_overlay_fns::outline,
        line: mock_overlay_fns::line,
        text: mock_overlay_fns::text,
        measure: mock_overlay_fns::measure,
        image: mock_overlay_fns::image,
        push_clip: mock_overlay_fns::push_clip,
        pop_clip: mock_overlay_fns::pop_clip,
        canvas_create: mock_overlay_fns::canvas_create,
        canvas_update: mock_overlay_fns::canvas_update,
        canvas_draw: mock_overlay_fns::canvas_draw,
        canvas_destroy: mock_overlay_fns::canvas_destroy,
        image_add: mock_overlay_fns::image,
        image_release: mock_overlay_fns::image_release,
        image_load_memory: mock_overlay_fns::image_load_memory,
        image_draw_memory: mock_overlay_fns::image_draw_memory,
        image_release_memory: mock_overlay_fns::image_release_memory,
        canvas_update_rect: mock_overlay_fns::canvas_update_rect,
        canvas_draw_add: mock_overlay_fns::canvas_draw,
        circle: mock_overlay_fns::circle,
        triangle: mock_overlay_fns::triangle,
        rect_gradient: mock_overlay_fns::rect_gradient,
        draw_mesh: mock_overlay_fns::draw_mesh,
    }
}

/// PengVIn's fault router: it owns the fault and lets the access through.
extern "C" fn router(_: c_int, info: *const u8, _: *mut c_void) {
    ROUTED.fetch_add(1, SeqCst);
    // SAFETY: the kernel's siginfo_t; si_addr is at offset 16 on x86-64.
    let address = unsafe { info.add(16).cast::<usize>().read() };
    // SAFETY: a page this test mapped.
    if address == 0
        || unsafe { mprotect((address & !(PAGE - 1)) as *mut c_void, PAGE, PROT_READ | PROT_WRITE) }
            != 0
    {
        missing()
    }
}

fn handler_now() -> usize {
    let mut now = SigAction { handler: 0, mask: [0; 16], flags: 0, restorer: 0 };
    // SAFETY: reads the current action only.
    assert_eq!(unsafe { sigaction(SIGSEGV, std::ptr::null(), &mut now) }, 0);
    now.handler
}

fn object_of(address: usize) -> usize {
    let mut info = DlInfo {
        fname: std::ptr::null(),
        fbase: std::ptr::null_mut(),
        sname: std::ptr::null(),
        saddr: std::ptr::null_mut(),
    };
    // SAFETY: dladdr only reads the loader's tables.
    if unsafe { dladdr(address as *const c_void, &mut info) } == 0 {
        return 0;
    }
    info.fbase as usize
}

fn map(prot: c_int) -> usize {
    // SAFETY: a fresh anonymous mapping.
    let p = unsafe { mmap(std::ptr::null_mut(), 16 * PAGE, prot, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0) };
    assert_ne!(p as isize, -1, "mmap");
    p as usize
}

struct TempDir(PathBuf);
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn log_lines() -> String {
    LOG.lock().unwrap().join(" | ")
}

/// The library cargo built for this run: a cdylib built for tests is not copied into the
/// profile folder, so it is the newest `libkerosene.so` of the profile's build units (or of
/// `deps/` in cargo's older layout).
fn library() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    for folder in exe.ancestors().skip(1) {
        let units = std::fs::read_dir(folder.join("build/kerosene")).into_iter().flatten().flatten();
        let mut found: Vec<PathBuf> = units
            .map(|unit| unit.path().join("out/libkerosene.so"))
            .chain([folder.join("deps/libkerosene.so")])
            .filter(|path| path.is_file())
            .collect();
        found.sort_by_key(|path| std::fs::metadata(path).and_then(|m| m.modified()).ok());
        if let Some(newest) = found.pop() {
            return newest;
        }
    }
    panic!("no libkerosene.so beside {}", exe.display())
}

#[test]
fn the_library_exports_only_the_mod_entry_and_carries_the_launchers_metadata() {
    use object::{Object, ObjectSection, ObjectSymbol};
    let bytes = std::fs::read(library()).unwrap();
    let elf = object::File::parse(&*bytes).unwrap();
    let exported: Vec<&str> = elf
        .dynamic_symbols()
        .filter(|s| s.is_definition() && s.is_global())
        .map(|s| s.name().unwrap())
        .collect();
    assert_eq!(exported, ["pengvin_mod_entry"]);
    // The launcher's limits: a section of up to 4 KiB, JSON with short printable fields.
    let section = elf.section_by_name(".pengvin.mod").expect("no .pengvin.mod section");
    let raw = section.data().unwrap();
    assert!(raw.len() <= 4096, "{} bytes", raw.len());
    let meta: serde_json::Value = serde_json::from_slice(raw.strip_suffix(b"\0").unwrap_or(raw)).unwrap();
    for (key, limit) in [("name", 64), ("author", 64), ("version", 32), ("description", 320)] {
        let value = meta[key].as_str().unwrap_or_default();
        let fits = !value.is_empty() && value.chars().count() <= limit && !value.chars().any(char::is_control);
        assert!(fits, "{key}: {value:?}");
    }
}

#[test]
fn the_port_loads_once_guards_its_own_faults_and_runs_scripts_across_threads() {
    // A fault loop or a wait that never ends fails the test instead of hanging it.
    // SAFETY: plain libc call.
    unsafe { alarm(60) };
    let library = library();
    let temp = TempDir(std::env::temp_dir().join(format!("kerosene-smoke-{}", std::process::id())));
    let data = temp.0.join(".pengvin/data/Kerosene");
    std::fs::create_dir_all(&data).unwrap();
    let data_str: &'static str = Box::leak(data.to_str().unwrap().to_owned().into_boxed_str());

    let router_action = SigAction {
        handler: router as *const () as usize,
        mask: [0; 16],
        flags: SA_SIGINFO | SA_NODEFER,
        restorer: 0,
    };
    // SAFETY: the stand-in router, installed before the library as PengVIn does.
    assert_eq!(unsafe { sigaction(SIGSEGV, &router_action, std::ptr::null_mut()) }, 0);

    let path = CString::new(library.to_str().unwrap()).unwrap();
    // SAFETY: the library under test.
    let handle = unsafe { dlopen(path.as_ptr(), RTLD_NOW) };
    // SAFETY: dlerror's string is valid until the next dl call.
    assert!(!handle.is_null(), "dlopen: {:?}", unsafe { CStr::from_ptr(dlerror()) });
    // SAFETY: the exported ABI v1 entry point.
    let symbol = unsafe { dlsym(handle, c"pengvin_mod_entry".as_ptr()) };
    assert!(!symbol.is_null(), "pengvin_mod_entry is not exported");
    // SAFETY: pengvin_mod_entry has PengVIn's ABI v1 EntryFn signature.
    let entry: EntryFn = unsafe { std::mem::transmute(symbol) };

    // The title image: every page faults, and Kerosene reads its PE header while loading.
    let image = map(PROT_NONE);

    // Another build of the title: refused, and nothing of the process changed.
    let other = mock_host_api(BUILD + 1, image, (16 * PAGE) as u32, data_str);
    let mut callbacks = ModCallbacks::default();
    // SAFETY: a full HostApi and zeroed ModCallbacks, as PengVIn passes them.
    let accepted = unsafe { entry(&*other, &mut callbacks) };
    assert!(!accepted, "a host for another build was accepted");
    assert_eq!(
        handler_now(),
        router as *const () as usize,
        "a refused load changed the fault handler"
    );
    assert!(
        callbacks.tick.is_none()
            && callbacks.overlay.is_none()
            && callbacks.on_key.is_none()
            && callbacks.on_mouse.is_none()
            && callbacks.on_gamepad.is_none()
            && callbacks.shutdown.is_none(),
        "a refused load populated callbacks"
    );

    // The title's build: loaded, and the guarded read of the unreadable image stayed inside
    // the library instead of reaching PengVIn's router.
    let host = mock_host_api(BUILD, image, (16 * PAGE) as u32, data_str);
    let mut callbacks = ModCallbacks::default();
    // SAFETY: as above.
    let accepted = unsafe { entry(&*host, &mut callbacks) };
    assert!(accepted, "refused: {}", log_lines());
    assert_eq!(ROUTED.load(SeqCst), 0, "a guarded fault reached PengVIn's router: {}", log_lines());
    assert_eq!(object_of(handler_now()), object_of(symbol as usize), "the fault guard is not in front");
    let tick = callbacks.tick.expect("tick callback missing");
    let overlay = callbacks.overlay.expect("overlay callback missing");
    let on_key = callbacks.on_key.expect("on_key callback missing");
    let on_mouse = callbacks.on_mouse.expect("on_mouse callback missing");
    let on_gamepad = callbacks.on_gamepad.expect("on_gamepad callback missing");
    let shutdown = callbacks.shutdown.expect("shutdown callback missing");
    let user = callbacks.user;

    // A fault outside any guarded block goes to PengVIn's router, which lets it through.
    let page = map(PROT_NONE);
    // SAFETY: the router makes the page readable.
    let value = unsafe { std::ptr::read_volatile(page as *const u64) };
    assert_eq!((value, ROUTED.load(SeqCst)), (0, 1), "an unguarded fault was not passed on");

    // Pre-player tick: Kerosene's fibers start and yield while waiting for a player.
    // SAFETY: callbacks come from `pengvin_mod_entry` and `host` stays pinned for this test.
    unsafe {
        tick(user, 1, 1.0 / 60.0, false);
    }

    // First live player tick on Thread 1: Kerosene initializes menus, posts its ready toast,
    // and both fibers yield cleanly.
    thread::spawn(move || {
        // SAFETY: `user` and `tick` stay valid until `shutdown`.
        unsafe { tick(user, 2, 1.0 / 60.0, true) };
    })
    .join()
    .unwrap();
    assert!(
        !TOASTS.lock().unwrap().is_empty(),
        "Kerosene's ready notification did not reach host.toast: {}",
        log_lines()
    );

    // Press F4 and resume the script fibers on a second OS thread to open the menu and verify
    // cross-thread fiber resumption and retained 2D overlay replay.
    // SAFETY: valid ABI v1 input and overlay calls.
    unsafe {
        let _ = on_key(user, 0x73, true, 0, 0);
        let _ = on_mouse(user, 0, 0, 0, 0);
        let mut pad = Pad::default();
        let _ = on_gamepad(user, 0, false, &raw mut pad);
    }
    // Advance wall clock past 1ms so Kerosene's menu fade-in (`g_fade += dt / 0.14`) crosses
    // its visibility threshold (`0.001`) on the next tick.
    thread::sleep(std::time::Duration::from_millis(20));
    thread::spawn(move || {
        // SAFETY: `user` and `tick` stay valid until `shutdown`.
        unsafe { tick(user, 3, 1.0 / 60.0, true) };
    })
    .join()
    .unwrap();
    // SAFETY: release F4 and replay committed 2D primitives onto a mock Overlay.
    unsafe {
        let _ = on_key(user, 0x73, false, 0, 0);
        let surface = mock_overlay(1280.0, 720.0);
        overlay(user, &raw const surface);
    }
    assert!(
        OVERLAY_RECTS.load(SeqCst) > 0 || OVERLAY_TEXTS.load(SeqCst) > 0,
        "opening the menu with F4 emitted no overlay primitives: {}",
        log_lines()
    );

    // Clean shutdown: Kerosene detaches and cancels all script fibers.
    // SAFETY: final lifecycle call before `host` drops.
    unsafe {
        shutdown(user);
        // Subsequent ticks after shutdown must be safe no-ops.
        tick(user, 4, 1.0 / 60.0, true);
    }
    drop(host);
}
