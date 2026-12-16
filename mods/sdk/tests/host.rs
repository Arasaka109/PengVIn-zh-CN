//! Libraries the tool builds, started as the mod host starts them: opened with RTLD_NOW |
//! RTLD_LOCAL and called through `pengvin_mod_v2` with a session laid out by the Rust ABI
//! (`crates/pengvin-mod`), whose tables record which of them the mod calls. Needs `c++`.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::ffi::c_char;
use std::io::Write as _;
use std::mem::offset_of;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use std::{fs, thread};

use libloading::os::unix::{Library, RTLD_LOCAL, RTLD_NOW};
use pengvin_mod::hud::Panel;
use pengvin_mod::session::{Draw2d, FiberFn, Fibers, Listeners, Session};
use pengvin_mod::{Hook, Host, Install};
use pengvin_mod_sdk::{Api, Kind, Refusal};

/// What a mod called, per host slot.
#[derive(Default)]
struct Calls {
    log: AtomicU32,
    notify: AtomicU32,
    rect: AtomicU32,
    text: AtomicU32,
    fibers: Mutex<Vec<(FiberFn, usize)>>,
}

impl Calls {
    fn slots(&self) -> Vec<&'static str> {
        [
            ("log", &self.log),
            ("notify", &self.notify),
            ("rect", &self.rect),
            ("text", &self.text),
        ]
        .into_iter()
        .filter(|(_, count)| count.load(Ordering::Relaxed) > 0)
        .map(|(slot, _)| slot)
        .collect()
    }
}

fn calls(ctx: usize) -> &'static Calls {
    // SAFETY: every ctx handed to a mod is a leaked Calls.
    unsafe { &*(ctx as *const Calls) }
}

unsafe extern "C" fn read(_: usize, _: *mut u8, _: usize) -> bool {
    false
}
unsafe extern "C" fn log(ctx: usize, _: *const u8, _: usize) {
    calls(ctx).log.fetch_add(1, Ordering::Relaxed);
}
unsafe extern "C" fn show(_: usize, _: *const Panel) {}
unsafe extern "C" fn spawn(ctx: usize, entry: FiberFn, user: usize) -> u64 {
    calls(ctx).fibers.lock().unwrap().push((entry, user));
    1
}
unsafe extern "C" fn cancel(_: usize, _: u64) -> bool {
    false
}
thread_local! {
    /// How many more waits of a script on this thread return true.
    static WAITS: Cell<u32> = const { Cell::new(0) };
}
extern "C" fn wait(_: f64) -> bool {
    WAITS.with(|waits| waits.replace(waits.get().saturating_sub(1)) > 0)
}
unsafe extern "C" fn rect(ctx: usize, _: f32, _: f32, _: f32, _: f32, _: u32) {
    calls(ctx).rect.fetch_add(1, Ordering::Relaxed);
}
#[allow(clippy::too_many_arguments)]
unsafe extern "C" fn text(
    ctx: usize,
    _: *const u8,
    _: usize,
    _: f32,
    _: f32,
    _: f32,
    _: u32,
    _: i32,
) {
    calls(ctx).text.fetch_add(1, Ordering::Relaxed);
}
unsafe extern "C" fn texture(_: usize, _: *const u8, _: usize) -> i32 {
    -1
}
unsafe extern "C" fn image(_: usize, _: i32, _: f32, _: f32, _: f32, _: f32, _: f32) {}
unsafe extern "C" fn notify(ctx: usize, _: *const u8, _: usize) {
    calls(ctx).notify.fetch_add(1, Ordering::Relaxed);
}
unsafe extern "C" fn stage(
    _: *mut std::ffi::c_void,
    _: usize,
    _: *const u8,
    _: usize,
    _: *const u8,
    _: *const Hook,
) -> bool {
    false
}

/// A session of `size` bytes, as a host of that ABI hands it: zero past what it fills. Only
/// the tables the SDK's helpers use are filled, so it is kept as raw cells and never read as
/// a Rust `Session`.
fn session(calls: &'static Calls, size: usize) -> Vec<u64> {
    let mut cells = vec![0u64; size_of::<Session>() / 8];
    let ctx = std::ptr::from_ref(calls) as usize;
    let s = cells.as_mut_ptr().cast::<Session>();
    // SAFETY: the cells are as large and aligned as a Session; each write fills one field.
    unsafe {
        (&raw mut (*s).size).write(size as u32);
        (&raw mut (*s).major).write(2);
        (&raw mut (*s).minor).write(6);
        (&raw mut (*s).host).write(Host::new(0, 0, 0, ctx, read, log, show));
        (&raw mut (*s).fibers).write(Fibers::new(ctx, spawn, cancel, wait));
        (&raw mut (*s).draw2d).write(Draw2d::new(ctx, rect, text, texture, image, notify));
    }
    cells
}

type Entry =
    unsafe extern "C" fn(*const Session, *const c_char, *mut Install, *mut Listeners) -> bool;

fn start(library: &Library, session: &[u64]) -> (bool, Listeners) {
    // SAFETY: the C header declares pengvin_mod_v2 with this signature (pengvin-mod's tests).
    let entry = unsafe { library.get::<Entry>(b"pengvin_mod_v2\0") }.expect("pengvin_mod_v2");
    let mut listeners = Listeners {
        size: size_of::<Listeners>() as u32,
        ..Listeners::default()
    };
    // SAFETY: the stage function never reads its context.
    let mut install = unsafe { Install::new(std::ptr::null_mut(), stage) };
    let ini = c"/mods/mod.ini";
    // SAFETY: as the host calls it: everything lent for the call.
    let accepted = unsafe {
        entry(
            session.as_ptr().cast(),
            ini.as_ptr(),
            &mut install,
            &mut listeners,
        )
    };
    (accepted, listeners)
}

fn open(path: &Path) -> Library {
    // SAFETY: a library this test built, opened with the host's flags.
    unsafe { Library::open(Some(path), RTLD_NOW | RTLD_LOCAL) }.expect("the host's dlopen")
}

fn leak() -> &'static Calls {
    Box::leak(Box::default())
}

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

#[test]
fn templates_and_examples_build_into_mods_the_host_starts() {
    let root = tempfile::tempdir().unwrap();
    let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples");
    // Project, its template (None: the example of that name), the host slots its first frame
    // calls.
    let cases: [(&str, Option<Kind>, &[&str]); 4] = [
        ("Script", Some(Kind::Script), &["notify"]),
        ("Tick", Some(Kind::Tick), &["notify"]),
        ("hola", None, &["log", "notify", "rect", "text"]),
        ("pulse", None, &["log", "notify"]),
    ];
    let libraries = thread::scope(|scope| {
        let builds = cases.map(|(name, kind, _)| {
            let project = root.path().join(name);
            let example = examples.join(name);
            scope.spawn(move || {
                match kind {
                    Some(kind) => pengvin_mod_sdk::new(&project, kind).unwrap(),
                    None => copy_tree(&example, &project),
                }
                pengvin_mod_sdk::build(&project, "c++", &[])
                    .unwrap()
                    .library
            })
        });
        builds.map(|build| build.join().unwrap())
    });

    for ((name, _, first_frame), path) in cases.into_iter().zip(libraries) {
        assert_eq!(pengvin_mod_sdk::check(&path), Ok(Api::V2), "{name}");
        let library = open(&path);
        let calls = leak();

        // A 2.3 host has no fibers and no drawing, which every helper needs.
        let (accepted, listeners) =
            start(&library, &session(calls, offset_of!(Session, natives_ext)));
        let spawned = calls.fibers.lock().unwrap().len();
        assert!(
            !accepted && listeners.tick.is_none() && spawned == 0,
            "{name} started on a 2.3 host"
        );

        let (accepted, listeners) = start(&library, &session(calls, size_of::<Session>()));
        assert!(accepted, "{name} refused a 2.6 host");
        let fibers = calls.fibers.lock().unwrap().clone();
        match (listeners.tick, fibers.as_slice()) {
            (Some(tick), []) => tick(0, 0.0, true),
            (None, &[(script, user)]) => {
                // Until its first wait, which ends it.
                WAITS.with(|waits| waits.set(0));
                script(user);
            }
            _ => panic!("{name} started neither one script nor a tick"),
        }
        assert_eq!(calls.slots(), first_frame, "{name}");
    }
}

#[test]
fn a_project_builds_from_inside_its_own_folder() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("Inside");
    pengvin_mod_sdk::new(&project, Kind::Tick).unwrap();
    for (from, path) in [(project.clone(), "."), (project.join("src"), "..")] {
        let out = Command::new(env!("CARGO_BIN_EXE_pengvin-mod"))
            .args(["build", path])
            .current_dir(&from)
            .output()
            .unwrap();
        let errors = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "build {path}: {errors}");
        let library = project.join("build/Inside.so");
        assert_eq!(pengvin_mod_sdk::check(&library), Ok(Api::V2), "{path}");
        std::fs::remove_file(library).unwrap();
    }
}

/// Every file and symbolic link under `dir`, with its contents or target.
fn snapshot(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut all = BTreeMap::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let kind = path.symlink_metadata().unwrap().file_type();
        if kind.is_dir() {
            all.extend(snapshot(&path));
        } else if kind.is_symlink() {
            let target = fs::read_link(&path).unwrap();
            all.insert(path, target.into_os_string().into_encoded_bytes());
        } else {
            all.insert(path.clone(), fs::read(&path).unwrap());
        }
    }
    all
}

#[test]
fn port_copies_an_original_and_ticks_its_entry_at_the_interval() {
    let root = tempfile::tempdir().unwrap();
    let original = root.path().join("Windows Mod");
    for (file, body) in [
        (
            "code/tick.cpp",
            "#include <pengvin_mod.hpp>\n#include \"../shared.hpp\"\n\
             void OnTick() { pengvin::log(GREETING); }\n",
        ),
        ("shared.hpp", "#define GREETING \"tick\"\n"),
        (
            "dllmain.cpp",
            "#include <windows.h>\nBOOL APIENTRY DllMain(HMODULE, DWORD, LPVOID) { Sleep(5); }\n",
        ),
        ("build/generated.cpp", "#error build output\n"),
        (".git/hidden.cpp", "#error hidden\n"),
        ("notes.txt", "not a source\n"),
    ] {
        let path = original.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }
    std::os::unix::fs::symlink("code/tick.cpp", original.join("link.cpp")).unwrap();
    let before = snapshot(&original);
    let project = root.path().join("Ported");

    let port = pengvin_mod_sdk::port(&original, &project, Kind::Tick, None, Some(100)).unwrap();

    assert_eq!(
        port.copied,
        [Path::new("code/tick.cpp"), Path::new("shared.hpp")]
    );
    assert_eq!(port.reference, [Path::new("dllmain.cpp")]);
    let copies = snapshot(&project.join("src/original"));
    assert_eq!(
        copies.keys().collect::<Vec<_>>(),
        [
            &project.join("src/original/code/tick.cpp"),
            &project.join("src/original/shared.hpp")
        ]
    );
    assert!(project.join("reference/dllmain.cpp").is_file());
    let hints = port
        .hints
        .iter()
        .map(|h| (h.file.as_path(), h.line, h.word.as_str()));
    assert_eq!(
        hints.collect::<Vec<_>>(),
        [
            (Path::new("dllmain.cpp"), 2, "DllMain"),
            (Path::new("dllmain.cpp"), 2, "Sleep")
        ]
    );
    assert_eq!(snapshot(&original), before, "port changed the original");

    let library = open(
        &pengvin_mod_sdk::build(&project, "c++", &[])
            .unwrap()
            .library,
    );
    let calls = leak();
    let (accepted, listeners) = start(&library, &session(calls, size_of::<Session>()));
    let tick = listeners.tick.filter(|_| accepted).expect("a tick");
    // OnTick logs once per call: on the first frame, then once 100 ms have passed.
    let mut logged = Vec::new();
    for (frame, elapsed) in [(0, 0.0), (1, 0.06), (2, 0.06)] {
        tick(frame, elapsed, true);
        logged.push(calls.log.load(Ordering::Relaxed));
    }
    assert_eq!(logged, [1, 1, 2]);

    // A Windows call left in: the host's RTLD_NOW could not open it, so it must not build.
    let leftover = "void Sleep(unsigned);\nvoid Nap() { Sleep(5); }\n";
    fs::write(project.join("src/original/code/nap.cpp"), leftover).unwrap();
    assert!(
        pengvin_mod_sdk::build(&project, "c++", &[]).is_err(),
        "built with Sleep unresolved"
    );

    let elsewhere = root.path().join("Refused");
    for (what, refused) in [
        (
            "inside the original",
            pengvin_mod_sdk::port(&original, &original.join("Inner"), Kind::Script, None, None),
        ),
        (
            "over an existing project",
            pengvin_mod_sdk::port(&original, &project, Kind::Script, None, None),
        ),
        (
            "with an entry that is not a function name",
            pengvin_mod_sdk::port(&original, &elsewhere, Kind::Script, Some("main();"), None),
        ),
        (
            "with an interval for a script",
            pengvin_mod_sdk::port(&original, &elsewhere, Kind::Script, None, Some(5)),
        ),
        (
            "with an interval over a minute",
            pengvin_mod_sdk::port(&original, &elsewhere, Kind::Tick, None, Some(60_001)),
        ),
    ] {
        assert!(refused.is_err(), "ported {what}");
    }
    assert!(!elsewhere.exists() && project.join("src/main.cpp").is_file());
    assert_eq!(
        snapshot(&original),
        before,
        "a refused port changed the original"
    );
}

fn compile(source: &str, out: &Path) {
    let mut cc = Command::new("c++")
        .args(["-shared", "-fPIC", "-x", "c++", "-", "-o"])
        .arg(out)
        .stdin(Stdio::piped())
        .spawn()
        .expect("a C++ compiler as c++");
    cc.stdin
        .take()
        .unwrap()
        .write_all(source.as_bytes())
        .unwrap();
    assert!(cc.wait().unwrap().success(), "{source}");
}

#[test]
fn check_refuses_what_the_host_would_not_start() {
    const V1: &str = "extern \"C\" bool pengvin_mod_v1() { return true; }\n";
    const V2: &str = "extern \"C\" bool pengvin_mod_v2() { return true; }\n";
    let root = tempfile::tempdir().unwrap();
    let unique = format!(
        "{V2}asm(\".pushsection .bss\\n.type shared_by_mods, @gnu_unique_object\\n\
         shared_by_mods: .zero 4\\n.size shared_by_mods, 4\\n.popsection\");\n"
    );
    let cases = [
        ("v1", V1.to_owned(), Ok(Api::V1)),
        ("v1 and v2", format!("{V1}{V2}"), Ok(Api::V2)),
        (
            "old runtime",
            "extern \"C\" int pengvin_mod_load_v1(void *) { return 1; }\n".to_owned(),
            Err(Refusal::OldRuntime),
        ),
        (
            "hidden entry",
            "extern \"C\" __attribute__((visibility(\"hidden\"))) bool pengvin_mod_v2() { return true; }\n"
                .to_owned(),
            Err(Refusal::NoEntry),
        ),
        (
            "entry as data",
            "extern \"C\" { int pengvin_mod_v2 = 1; }\n".to_owned(),
            Err(Refusal::EntryNotFunction("pengvin_mod_v2")),
        ),
        (
            "unique variable",
            unique,
            Err(Refusal::UniqueSymbols(vec!["shared_by_mods".to_owned()])),
        ),
    ];
    let paths = thread::scope(|scope| {
        let builds = cases.each_ref().map(|(name, source, _)| {
            let path = root.path().join(format!("{}.so", name.replace(' ', "-")));
            scope.spawn(move || {
                compile(source, &path);
                path
            })
        });
        builds.map(|build| build.join().unwrap())
    });
    for ((name, _, want), path) in cases.into_iter().zip(paths) {
        assert_eq!(pengvin_mod_sdk::check(&path), want, "{name}");
    }
    let text = root.path().join("text.so");
    fs::write(&text, "not a library").unwrap();
    assert_eq!(pengvin_mod_sdk::check(&text), Err(Refusal::NotSharedObject));
}
