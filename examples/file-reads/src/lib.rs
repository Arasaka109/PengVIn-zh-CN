//! file-reads: a native mod that shows what the file hooks (ABI 2.6) hand a mod. It claims every
//! file whose path ends with the `suffix` in its ini, logs each read of it, and with `dump = 1`
//! saves each read's bytes into its data folder. The title is served the same bytes, counts and
//! errors as without it. One trace remains: a `ReadFile` of a claimed file zeroes the title's
//! buffer past the bytes read.
//!
//! Every callback catches its own panics: a panic must never unwind into the host.

use std::ffi::{CStr, c_char};
use std::mem::offset_of;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use pengvin_mod::session::{
    self, COMPRESSION_BCPACK, COMPRESSION_ZLIB, FileHooks, FileWatcher, Listeners, PATH_DSTORAGE,
    ReadInfo, Session,
};
use pengvin_mod::{Host, Install};

/// What the callbacks use. Set once in init and never dropped: the callbacks run on several
/// threads at once for the rest of the process.
struct Mod {
    host: Host,
    /// Claims a path ending with this; case and slash direction are ignored.
    suffix: String,
    /// The folder each read's bytes are saved into, with `dump = 1`.
    dump: Option<PathBuf>,
    /// The next claim's token (tokens must be nonzero).
    next_token: AtomicU64,
}

static MOD: OnceLock<Mod> = OnceLock::new();

const _: session::Init = pengvin_mod_v2;

/// The host's entry point. `ini` is the path of this library's ini, beside it.
///
/// # Safety
/// Called by the host only, with the arguments its ABI promises.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pengvin_mod_v2(
    session: &Session,
    ini: *const c_char,
    _install: &mut Install,
    _listeners: &mut Listeners,
) -> bool {
    // SAFETY: the host's promise, passed on.
    catch_unwind(AssertUnwindSafe(|| unsafe { init(session, ini) })).unwrap_or(false)
}

/// # Safety
/// As for [`pengvin_mod_v2`].
unsafe fn init(session: &Session, ini: *const c_char) -> bool {
    let host = session.host;
    // A host older than ABI 2.6 hands a shorter Session, without `file_hooks`. Check that table
    // alone: a newer crate's Session may be longer than this host's.
    let has_file_hooks = session.minor >= 6
        && session.size as usize >= offset_of!(Session, file_hooks) + size_of::<FileHooks>();
    if !has_file_hooks {
        host.log("file-reads: this host has no file hooks (ABI 2.6); not loading");
        return false;
    }
    // SAFETY: the host lends both nul-terminated paths for this call.
    let (ini, data_dir) = unsafe { (CStr::from_ptr(ini), CStr::from_ptr(session.data_dir)) };
    let ini = PathBuf::from(ini.to_string_lossy().into_owned());
    let Ok(text) = std::fs::read_to_string(&ini) else {
        host.log(&format!(
            "file-reads: no {}; watching nothing",
            ini.display()
        ));
        return true;
    };
    let (suffix, dump) = settings(&text);
    let Some(suffix) = suffix else {
        host.log("file-reads: no `suffix` in the ini; watching nothing");
        return true;
    };
    let dump = dump.then(|| PathBuf::from(data_dir.to_string_lossy().into_owned()));
    let m = MOD.get_or_init(|| Mod {
        host,
        suffix,
        dump,
        next_token: AtomicU64::new(1),
    });

    let watcher = FileWatcher {
        size: size_of::<FileWatcher>() as u32,
        on_open: Some(on_open),
        on_close: Some(on_close),
        // Absent: every read goes as usual, and `after_read` gets cookie 0.
        before_read: None,
        after_read: Some(after_read),
    };
    // The host copies `watcher`. `user` is unused here: the callbacks read `MOD`.
    match session.file_hooks.watch(&watcher, 0) {
        Some(_) => host.log(&format!(
            "file-reads: watching paths ending in {:?}{}",
            m.suffix,
            match &m.dump {
                Some(dir) => format!(", saving reads into {}", dir.display()),
                None => String::new(),
            }
        )),
        None => host.log("file-reads: the host refused the watcher"),
    }
    true
}

/// `suffix` (None if absent or empty) and `dump` from the ini's `key = value` lines.
fn settings(text: &str) -> (Option<String>, bool) {
    let (mut suffix, mut dump) = (None, false);
    for line in text.lines().map(str::trim) {
        if line.starts_with(['#', ';']) {
            continue;
        }
        match line.split_once('=').map(|(k, v)| (k.trim(), v.trim())) {
            Some(("suffix", v)) => suffix = Some(v.to_owned()).filter(|v| !v.is_empty()),
            Some(("dump", v)) => dump = v == "1",
            _ => {}
        }
    }
    (suffix, dump)
}

/// Whether `path` ends with `suffix`, ignoring ASCII case and slash direction. No allocation:
/// this runs on every open of a file to read.
fn ends_with(path: &[u8], suffix: &[u8]) -> bool {
    let fold = |b: u8| {
        if b == b'\\' {
            b'/'
        } else {
            b.to_ascii_lowercase()
        }
    };
    path.len() >= suffix.len()
        && path[path.len() - suffix.len()..]
            .iter()
            .zip(suffix)
            .all(|(&a, &b)| fold(a) == fold(b))
}

/// The title opened `path` to read. Claims it (a nonzero token) if it ends with the suffix.
unsafe extern "C" fn on_open(_user: usize, path: *const u8, len: usize, size: u64) -> u64 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(m) = MOD.get() else {
            return 0;
        };
        // SAFETY: the host lends the path for this call.
        let path = unsafe { std::slice::from_raw_parts(path, len) };
        if !ends_with(path, m.suffix.as_bytes()) {
            return 0;
        }
        let token = m.next_token.fetch_add(1, Ordering::Relaxed);
        let path = String::from_utf8_lossy(path);
        m.host
            .log(&format!("file-reads: #{token} open {path} ({size} bytes)"));
        token
    }))
    .unwrap_or(0)
}

/// The last handle to a claimed file is gone.
extern "C" fn on_close(_user: usize, token: u64) {
    let _ = catch_unwind(|| {
        if let Some(m) = MOD.get() {
            m.host.log(&format!("file-reads: #{token} closed"));
        }
    });
}

/// After a read of a claimed file: logs it, saves its bytes with `dump = 1`, and serves what was
/// filled unchanged. Serving `filled` keeps the host's own outcome: a DirectStorage request whose
/// bytes fell short still fails, with the error it would get with no watcher.
unsafe extern "C" fn after_read(
    _user: usize,
    token: u64,
    info: *const ReadInfo,
    out: *mut u8,
    out_len: usize,
    filled: usize,
    _cookie: u64,
) -> i64 {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let Some(m) = MOD.get() else {
            return;
        };
        // SAFETY: the host lends `info`, its name and `out` (writable for `out_len` bytes, the
        // first `filled` of them produced) for this call.
        let (info, name, bytes) = unsafe {
            let info = &*info;
            let name = if info.name.is_null() {
                &[][..]
            } else {
                std::slice::from_raw_parts(info.name, info.name_len)
            };
            (
                info,
                name,
                std::slice::from_raw_parts(out, filled.min(out_len)),
            )
        };
        m.host.log(&describe(token, info, name, out_len, filled));
        if let Some(dir) = &m.dump {
            // The token keeps two files, or two opens of one file, apart.
            let file = dir.join(format!("{token}-{}-{}.bin", info.offset, bytes.len()));
            if let Err(why) = std::fs::write(&file, bytes) {
                m.host.log(&format!(
                    "file-reads: #{token} could not save {}: {why}",
                    file.display()
                ));
            }
        }
    }));
    filled as i64
}

/// One log line for a read, e.g.
/// `#1 DirectStorage zlib offset=4096 source=812 destination=2048 out=2048 filled=2048 at=0x… "a name"`.
fn describe(token: u64, info: &ReadInfo, name: &[u8], out_len: usize, filled: usize) -> String {
    let path = if info.path_kind == PATH_DSTORAGE {
        "DirectStorage"
    } else {
        "ReadFile"
    };
    let c = info.compression;
    // A request may be zlib, then BCPack: both are shown, as `zlib+bcpack4`.
    let compression = match (c & COMPRESSION_ZLIB != 0, c & COMPRESSION_BCPACK != 0) {
        (false, false) => "stored".to_owned(),
        (true, false) => "zlib".to_owned(),
        (false, true) => format!("bcpack{}", c >> 8),
        (true, true) => format!("zlib+bcpack{}", c >> 8),
    };
    let mut line = format!(
        "file-reads: #{token} {path} {compression} offset={} source={} destination={} out={out_len} filled={filled}",
        info.offset, info.source_size, info.destination_size,
    );
    if info.destination != 0 {
        line += &format!(" at={:#x}", info.destination);
    }
    if !name.is_empty() {
        line += &format!(" {:?}", String::from_utf8_lossy(name));
    }
    line
}
