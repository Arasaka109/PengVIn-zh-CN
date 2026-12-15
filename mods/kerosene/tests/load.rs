//! Tier 2: the library cargo built for this run (`libkerosene.so`), as the title's host
//! sees it. The load test opens it in this test's own process, with a stand-in for PengVIn's
//! mod host. Every host function the stand-in does not provide aborts the process, so the
//! test also shows which host functions loading touches.
//!
//! One load test: the library can be loaded only once per process (it pins itself), and the
//! signal handlers it installs are process-wide.
//!
//! The library is built with optimisation in every profile (the workspace's Cargo.toml):
//! only optimised code keeps a thread-local's address across a fiber's move to another
//! thread, which the load test checks.
//!
//! Script fibers run on glibc's ucontext, which PengVIn's fibers resemble: a fiber can wait
//! on one OS thread and be resumed on another.
use pengvin_mod::{
    Host,
    hud::Panel,
    session::{FiberFn, Fibers, InputExt, KeyEdgeFn, Listeners, NativesExt, Pad, Session},
};
use std::{
    ffi::{CStr, CString, c_char, c_int, c_void},
    path::PathBuf,
    sync::{
        Mutex,
        atomic::{AtomicPtr, AtomicUsize, Ordering::SeqCst},
        mpsc,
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
    fn mmap(address: *mut c_void, len: usize, prot: c_int, flags: c_int, fd: c_int, offset: i64) -> *mut c_void;
    fn mprotect(address: *mut c_void, len: usize, prot: c_int) -> c_int;
    fn alarm(seconds: u32) -> u32;
    fn getcontext(c: *mut Context) -> c_int;
    fn makecontext(c: *mut Context, entry: extern "C" fn(), argc: c_int, ...);
    fn swapcontext(from: *mut Context, to: *const Context) -> c_int;
}

/// Room for glibc's ucontext_t (968 bytes on x86-64).
#[repr(C, align(16))]
struct Context([u64; 256]);

type Entry = unsafe extern "C" fn(*const Session, *const c_char, *mut c_void, *mut Listeners) -> bool;

// ---- the stand-in host ------------------------------------------------------------------

static LOG: Mutex<Vec<String>> = Mutex::new(Vec::new());
static SPAWNED: Mutex<Vec<u64>> = Mutex::new(Vec::new());
/// Each spawned fiber's entry and argument.
static FIBERS: Mutex<Vec<(FiberFn, usize)>> = Mutex::new(Vec::new());
/// The fiber the test runs, and the thread running it now: where its waits go back to.
static FIBER: AtomicPtr<Context> = AtomicPtr::new(std::ptr::null_mut());
static HOME: AtomicPtr<Context> = AtomicPtr::new(std::ptr::null_mut());
/// Waits that reached the stand-in from a fiber.
static WAITS: AtomicUsize = AtomicUsize::new(0);
static CANCELLED: Mutex<Vec<u64>> = Mutex::new(Vec::new());
/// Faults PengVIn's router (here: the stand-in below) was handed.
static ROUTED: AtomicUsize = AtomicUsize::new(0);

fn missing() -> ! {
    eprintln!("the port called a host function the stand-in does not provide");
    std::process::abort()
}
extern "C" fn trap() {
    missing()
}
unsafe extern "C" fn read(_: usize, _: *mut u8, _: usize) -> bool {
    false
}
unsafe extern "C" fn log(_: usize, line: *const u8, len: usize) {
    // SAFETY: the shim lends the line for this call.
    let line = unsafe { std::slice::from_raw_parts(line, len) };
    LOG.lock().unwrap().push(String::from_utf8_lossy(line).into_owned());
}
unsafe extern "C" fn show(_: usize, _: *const Panel) {
    missing()
}
unsafe extern "C" fn spawn(_: usize, entry: FiberFn, user: usize) -> u64 {
    FIBERS.lock().unwrap().push((entry, user));
    let mut spawned = SPAWNED.lock().unwrap();
    let handle = spawned.len() as u64 + 1;
    spawned.push(handle);
    handle
}
unsafe extern "C" fn cancel(_: usize, handle: u64) -> bool {
    CANCELLED.lock().unwrap().push(handle);
    true
}
/// As PengVIn: outside a fiber a wait returns at once; inside, the fiber leaves its thread.
extern "C" fn wait(_: f64) -> bool {
    let home = HOME.load(SeqCst);
    if home.is_null() {
        return false;
    }
    WAITS.fetch_add(1, SeqCst);
    // SAFETY: both contexts outlive the switch.
    unsafe { swapcontext(FIBER.load(SeqCst), home) };
    true
}
/// Runs Kerosene's second script, its jobs worker, which only waits while no job is queued.
extern "C" fn fiber_entry() {
    let (entry, user) = FIBERS.lock().unwrap()[1];
    entry(user);
    std::process::abort()
}
/// Runs the fiber on this thread until it waits.
fn resume() {
    let mut home = Context([0; 256]);
    HOME.store(&mut home, SeqCst);
    // SAFETY: the fiber's context is alive and was left at a wait (or never started).
    unsafe { swapcontext(&mut home, FIBER.load(SeqCst)) };
    HOME.store(std::ptr::null_mut(), SeqCst);
}
extern "C" fn block(_: u32) {}
unsafe extern "C" fn pad_state(_: *mut Pad) -> bool {
    false
}
extern "C" fn in_view() -> bool {
    false
}
unsafe extern "C" fn subscribe(_: usize, _: KeyEdgeFn, _: usize) -> u64 {
    missing()
}
unsafe extern "C" fn unsubscribe(_: usize, _: u64) -> bool {
    missing()
}
unsafe extern "C" fn exists(_: u64) -> bool {
    false
}
unsafe extern "C" fn invoke16(_: u64, _: *const u64, _: usize, _: *mut u64) -> bool {
    false
}
extern "C" fn script_thread() -> usize {
    0
}

/// A full 2.5 session: every table the stand-in does not provide points at `trap`.
fn session(timestamp: u32, image: usize, image_size: u32, data_dir: &'static CStr) -> Box<Session> {
    let mut s = Box::<Session>::new_uninit();
    let p = s.as_mut_ptr();
    // SAFETY: the box holds a Session; every word is written before it is read.
    unsafe {
        let words = p.cast::<usize>();
        for i in 0..size_of::<Session>() / size_of::<usize>() {
            words.add(i).write(trap as *const () as usize);
        }
        (&raw mut (*p).size).write(size_of::<Session>() as u32);
        (&raw mut (*p).major).write(2);
        (&raw mut (*p).minor).write(5);
        (&raw mut (*p).host).write(Host::new(image, image_size, timestamp, 0, read, log, show));
        (&raw mut (*p).data_dir).write(data_dir.as_ptr());
        (&raw mut (*p).fibers).write(Fibers::new(0, spawn, cancel, wait));
        (&raw mut (*p).input_ext).write(InputExt::new(0, block, pad_state, in_view, subscribe, unsubscribe));
        (&raw mut (*p).natives_ext).write(NativesExt::new(exists, invoke16, script_thread));
        s.assume_init()
    }
}

/// PengVIn's fault router: it owns the fault and lets the access through.
extern "C" fn router(_: c_int, info: *const u8, _: *mut c_void) {
    ROUTED.fetch_add(1, SeqCst);
    // SAFETY: the kernel's siginfo_t; si_addr is at offset 16 on x86-64.
    let address = unsafe { info.add(16).cast::<usize>().read() };
    // SAFETY: a page this test mapped.
    if address == 0 || unsafe { mprotect((address & !(PAGE - 1)) as *mut c_void, PAGE, PROT_READ | PROT_WRITE) } != 0 {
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
    let mut info = DlInfo { fname: std::ptr::null(), fbase: std::ptr::null_mut(), sname: std::ptr::null(), saddr: std::ptr::null_mut() };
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
    assert_eq!(exported, ["pengvin_mod_v2"]);
    // The launcher's limits (apps/pengvin/src/gui/mods/library.rs): a section of up to 4 KiB,
    // JSON with short printable fields.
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
fn the_port_loads_once_guards_its_own_faults_and_its_scripts_wait_on_any_thread() {
    // A fault loop or a wait that never ends fails the test instead of hanging it.
    // SAFETY: plain libc call.
    unsafe { alarm(60) };
    let library = library();
    let temp = TempDir(std::env::temp_dir().join(format!("kerosene-smoke-{}", std::process::id())));
    let data = temp.0.join(".data/Kerosene");
    std::fs::create_dir_all(&data).unwrap();
    let data: &'static CStr = Box::leak(CString::new(data.to_str().unwrap()).unwrap().into_boxed_c_str());

    let router_action = SigAction { handler: router as *const () as usize, mask: [0; 16], flags: SA_SIGINFO | SA_NODEFER, restorer: 0 };
    // SAFETY: the stand-in router, installed before the library as PengVIn does.
    assert_eq!(unsafe { sigaction(SIGSEGV, &router_action, std::ptr::null_mut()) }, 0);

    let path = CString::new(library.to_str().unwrap()).unwrap();
    // SAFETY: the library under test.
    let handle = unsafe { dlopen(path.as_ptr(), RTLD_NOW) };
    // SAFETY: dlerror's string is valid until the next dl call.
    assert!(!handle.is_null(), "dlopen: {:?}", unsafe { CStr::from_ptr(dlerror()) });
    // SAFETY: the exported entry point.
    let symbol = unsafe { dlsym(handle, c"pengvin_mod_v2".as_ptr()) };
    assert!(!symbol.is_null(), "pengvin_mod_v2 is not exported");
    // SAFETY: pengvin_mod_v2 has PengVIn's Init signature.
    let entry: Entry = unsafe { std::mem::transmute(symbol) };

    // The title image: every page faults, and Kerosene reads its PE header while loading.
    let image = map(PROT_NONE);
    let mut install = [0u64; 8];

    // Another build of the title: refused, and nothing of the process changed.
    let other = session(BUILD + 1, image, (16 * PAGE) as u32, data);
    let mut listeners = Listeners { size: size_of::<Listeners>() as u32, ..Default::default() };
    // SAFETY: a full session table and zeroed listeners, as PengVIn passes them.
    let accepted = unsafe { entry(&*other, c"".as_ptr(), install.as_mut_ptr().cast(), &mut listeners) };
    assert!(!accepted, "a session for another build was accepted");
    assert_eq!(handler_now(), router as *const () as usize, "a refused load changed the fault handler");
    assert!(SPAWNED.lock().unwrap().is_empty(), "a refused load started scripts");
    assert!(listeners.tick.is_none() && listeners.input.captures.is_none(), "a refused load set listeners");

    // The title's build: loaded, and the guarded read of the unreadable image stayed inside
    // the library instead of reaching PengVIn's router.
    let s = session(BUILD, image, (16 * PAGE) as u32, data);
    // SAFETY: as above.
    let accepted = unsafe { entry(&*s, c"".as_ptr(), install.as_mut_ptr().cast(), &mut listeners) };
    assert!(accepted, "refused: {}", log_lines());
    assert_eq!(ROUTED.load(SeqCst), 0, "a guarded fault reached PengVIn's router: {}", log_lines());
    assert_eq!(object_of(handler_now()), object_of(symbol as usize), "the fault guard is not in front");
    assert_eq!(SPAWNED.lock().unwrap().len(), 2, "Kerosene's two scripts (menu, jobs) as fibers");
    assert!(
        listeners.tick.is_some()
            && listeners.shutdown.is_some()
            && listeners.input.keys.is_some()
            && listeners.input.captures.is_some()
            && listeners.input.pad.is_some()
            && listeners.mouse.is_some()
            && listeners.gamepad_mut.is_some(),
        "listeners missing"
    );

    // A fault outside any guarded block goes to PengVIn's router, which lets it through.
    let page = map(PROT_NONE);
    // SAFETY: the router makes the page readable.
    let value = unsafe { std::ptr::read_volatile(page as *const u64) };
    assert_eq!((value, ROUTED.load(SeqCst)), (0, 1), "an unguarded fault was not passed on");

    // Frames: F4 held, no player, then a player: the key reaches Kerosene's handler.
    let keys = [0x73u8];
    // SAFETY: PengVIn's listener calls, with a borrowed key list.
    unsafe { (listeners.input.keys.unwrap())(keys.as_ptr(), keys.len()) };
    (listeners.tick.unwrap())(1, 1.0 / 60.0, false);
    (listeners.tick.unwrap())(2, 1.0 / 60.0, true);
    // SAFETY: as above.
    unsafe { (listeners.input.keys.unwrap())(std::ptr::null(), 0) };
    (listeners.tick.unwrap())(3, 1.0 / 60.0, true);

    // A script waits on one thread and PengVIn resumes it on another, where its next wait
    // must reach PengVIn again instead of returning at once and spinning.
    let stack = vec![0u8; 1 << 20].leak();
    let fiber = Box::leak(Box::new(Context([0; 256])));
    // SAFETY: glibc's ucontext_t: uc_link at 8, uc_stack.ss_sp at 16, ss_size at 32.
    unsafe {
        assert_eq!(getcontext(fiber), 0);
        fiber.0[1] = 0;
        fiber.0[2] = stack.as_mut_ptr() as u64;
        fiber.0[4] = stack.len() as u64;
        makecontext(fiber, fiber_entry, 0);
    }
    FIBER.store(fiber, SeqCst);
    let (left, left_rx) = mpsc::channel();
    let (moved, moved_rx) = mpsc::channel::<()>();
    let first = thread::spawn(move || {
        resume();
        left.send(()).unwrap();
        // This thread lives on while the script runs elsewhere.
        moved_rx.recv().unwrap();
    });
    left_rx.recv().unwrap();
    thread::spawn(resume).join().unwrap();
    moved.send(()).unwrap();
    first.join().unwrap();
    assert_eq!(WAITS.load(SeqCst), 2, "the script's waits on its first and second thread: {}", log_lines());

    // The session ends: Kerosene detaches and its scripts stop.
    (listeners.shutdown.unwrap())();
    let mut cancelled = CANCELLED.lock().unwrap().clone();
    cancelled.sort_unstable();
    assert_eq!(cancelled, *SPAWNED.lock().unwrap(), "scripts left running after the session");
}
