//! Unified Windows PE32+ (`.dll` core + `.asi` plugin) drop-in mod loader
//! under `title.mods`.
//!
//! Handles deterministic discovery (cores before plugins), real-name shadow
//! copies with sibling symlinks, strict census-gated loading via a pluggable
//! app-side reloader, ordered PE unload (host shutdown -> TLS detach ->
//! `DllMain(DLL_PROCESS_DETACH)` -> post-detach sweep -> loader forget ->
//! memory release -> shadow cleanup), and debounced hot-reload with
//! reverse-order core teardown.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime};

const SHADOW_DIR_NAME: &str = ".shadow";
const DATA_DIR_NAME: &str = ".data";
const DEFAULT_POLL_INTERVAL: Duration = Duration::from_millis(250);

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn is_dll(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("dll"))
}

fn is_asi(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("asi"))
}

fn is_pe_mod(path: &Path) -> bool {
    is_dll(path) || is_asi(path)
}

fn is_binary_extension(path: &Path) -> bool {
    path.extension().is_some_and(|ext| {
        ext.eq_ignore_ascii_case("dll")
            || ext.eq_ignore_ascii_case("asi")
            || ext.eq_ignore_ascii_case("so")
    })
}

/// Resolve the flat PE discovery directory for `root`: `<root>/plugins` when it
/// exists as a real directory, otherwise `root` itself.
pub fn plugins_dir(root: &Path) -> PathBuf {
    let plugins = root.join("plugins");
    if plugins
        .symlink_metadata()
        .is_ok_and(|meta| meta.file_type().is_dir())
    {
        plugins
    } else {
        root.to_path_buf()
    }
}

/// Include underscore-prefixed entries for the launcher's disabled list.
pub(super) fn candidates(root: &Path) -> impl Iterator<Item = (PathBuf, bool)> {
    fs::read_dir(plugins_dir(root)).into_iter().flatten().flatten().filter_map(|entry| {
        if !entry.file_type().ok()?.is_file() {
            return None;
        }
        let path = entry.path();
        let name = path.file_name()?.to_str()?;
        if !is_pe_mod(&path) || name.starts_with('.') {
            return None;
        }
        let enabled = !name.starts_with('_');
        Some((path, enabled))
    })
}

/// Discover loadable Windows PE mods in `plugins_dir(root)` (flat; never
/// descending into `.shadow/`, `.data/`, or nested subdirectories).
///
/// Order is deterministic: all `.dll` cores first (sorted case-insensitively
/// by filename, then path), followed by all `.asi` plugins (sorted
/// case-insensitively by filename, then path). Hidden (`.`-prefixed),
/// disabled (`_`-prefixed), non-file, and symlink entries are skipped.
pub(crate) fn scan(root: &Path) -> Vec<PathBuf> {
    let mut files: Vec<_> = candidates(root)
        .filter_map(|(path, enabled)| enabled.then_some(path))
        .collect();

    fn sort_key(path: &Path) -> (u8, String, &Path) {
        let rank: u8 = if is_dll(path) { 0 } else { 1 };
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        (rank, name, path)
    }

    files.sort_by(|a, b| sort_key(a).cmp(&sort_key(b)));
    files
}

/// Lowercased filenames of `.dll` cores that are currently loaded.
///
/// Passed to the reloader so synthetic built-in host shims (`ViceHook.dll`,
/// `ScriptHookVI.dll`) stand down only when a real core with that filename
/// actually loaded (a refused/broken `.dll` core does not suppress synthetic
/// fallback).
fn loaded_core_dlls(loaded: &[LoadedPe]) -> HashSet<String> {
    loaded
        .iter()
        .filter(|entry| entry.is_core)
        .filter_map(|entry| entry.real_path.file_name())
        .map(|name| name.to_string_lossy().to_ascii_lowercase())
        .collect()
}

/// A prepared shadow copy of one PE module in `<root>/.shadow/<generation>/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ShadowCopy {
    pub dir: PathBuf,
    pub file: PathBuf,
    pub file_name: String,
}

/// Remove stale generation directories (and any leftover files) inside
/// `<root>/.shadow/` on startup. Never follows a symlinked `.shadow`.
pub(crate) fn clean_stale_shadows(root: &Path) {
    let shadow_root = root.join(SHADOW_DIR_NAME);
    if !shadow_root
        .symlink_metadata()
        .is_ok_and(|meta| meta.file_type().is_dir())
    {
        return;
    }
    let Ok(entries) = fs::read_dir(&shadow_root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if entry
            .file_type()
            .is_ok_and(|kind| kind.is_dir() && !kind.is_symlink())
        {
            let _ = fs::remove_dir_all(&path);
        } else {
            let _ = fs::remove_file(&path);
        }
    }
}

/// Remove one module's shadow generation directory.
pub(crate) fn remove_shadow(shadow_dir: &Path) {
    let _ = fs::remove_dir_all(shadow_dir);
}

fn absolute_target(path: &Path) -> PathBuf {
    if let Ok(canon) = fs::canonicalize(path) {
        return canon;
    }
    if path.is_absolute() {
        return path.to_path_buf();
    }
    std::env::current_dir()
        .map(|cwd| cwd.join(path))
        .unwrap_or_else(|_| path.to_path_buf())
}

/// Copy `real` into `<root>/.shadow/<generation>/<real_filename>` preserving
/// the exact filename, and symlink sibling files/directories sharing the same
/// case-insensitive stem plus any sibling `scripts/` directory.
pub(crate) fn prepare_shadow(root: &Path, real: &Path, generation: u64) -> io::Result<ShadowCopy> {
    let file_name = real
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid PE filename"))?
        .to_owned();
    let shadow_dir = root.join(SHADOW_DIR_NAME).join(generation.to_string());
    fs::create_dir_all(&shadow_dir)?;

    if !real
        .symlink_metadata()
        .is_ok_and(|m| m.file_type().is_file())
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "PE mod source must be a regular file",
        ));
    }
    let shadow_file = shadow_dir.join(&file_name);
    let _ = fs::remove_file(&shadow_file);
    if let Err(err) = fs::copy(real, &shadow_file) {
        let _ = fs::remove_dir_all(&shadow_dir);
        return Err(err);
    }

    let real_stem = real
        .file_stem()
        .map(|s| s.to_string_lossy().to_ascii_lowercase());
    if let Some(parent) = real.parent()
        && let Ok(entries) = fs::read_dir(parent)
    {
        for entry in entries.flatten() {
            let sibling = entry.path();
            if sibling == real {
                continue;
            }
            let Some(name_os) = sibling.file_name() else {
                continue;
            };
            let name_str = name_os.to_string_lossy();
            if name_str == SHADOW_DIR_NAME || name_str == DATA_DIR_NAME {
                continue;
            }
            let Ok(meta) = sibling.symlink_metadata() else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            let is_dir = meta.is_dir();
            if !is_dir && is_binary_extension(&sibling) {
                continue;
            }
            let stem_matches = real_stem.as_deref().is_some_and(|want| {
                sibling
                    .file_stem()
                    .is_some_and(|stem| stem.to_string_lossy().eq_ignore_ascii_case(want))
            });
            let is_scripts_dir = is_dir && name_str.eq_ignore_ascii_case("scripts");
            if !stem_matches && !is_scripts_dir {
                continue;
            }
            let link = shadow_dir.join(name_os);
            if link.symlink_metadata().is_ok() {
                continue;
            }
            let target = absolute_target(&sibling);
            let _ = std::os::unix::fs::symlink(&target, &link);
        }
    }

    Ok(ShadowCopy {
        dir: shadow_dir,
        file: shadow_file,
        file_name,
    })
}

/// Summary returned by the app-side reloader for one loaded PE image.
#[derive(Debug, Clone)]
pub struct PeLoadedInfo {
    pub base: usize,
    pub image_size: usize,
    pub lines: Vec<String>,
}

/// App-side strict loader callback:
/// `(real_path, shadow_dir, shadow_filename, strict, present_cores)`.
pub type PeReloader = Box<
    dyn Fn(&Path, &Path, &str, bool, &HashSet<String>) -> Result<Option<PeLoadedInfo>, String>
        + Send
        + Sync,
>;

/// Result reported by [`PeAttachedHook`] when a host plugin initialized.
#[derive(Debug, Clone)]
pub struct PeAttachOutcome {
    pub label: String,
    /// `true` only when the plugin explicitly exports a cooperative shutdown
    /// entry point (e.g. `vise_plugin_shutdown`, `shvi_plugin_unload`,
    /// `vicehook_shutdown`) so runtime hot-unload is safe.
    pub has_shutdown: bool,
}

/// Callback invoked after strict load succeeds: `(base, image_size, real_path, root)`.
pub type PeAttachedHook =
    Arc<dyn Fn(usize, usize, &Path, &Path) -> Option<PeAttachOutcome> + Send + Sync>;

/// Callback invoked before TLS detach and `DllMain(DLL_PROCESS_DETACH)`:
/// `(base, image_size, real_path)`.
pub type PeDetachingHook = Arc<dyn Fn(usize, usize, &Path) + Send + Sync>;

/// Callback invoked after `DllMain(DLL_PROCESS_DETACH)` before unmapping:
/// `(base, image_size)`.
pub type PePostDetachHook = Arc<dyn Fn(usize, usize) + Send + Sync>;

/// Pluggable host lifecycle hooks invoked around PE attach and detach.
#[derive(Clone)]
pub struct PePluginHooks {
    /// Called after strict load succeeds: `(base, image_size, real_path, root)`.
    /// Returns `Some(description)` if a host plugin initialized, or `None` for
    /// plain `DllMain`-only ASIs.
    pub on_attached: PeAttachedHook,
    /// Called before TLS detach and `DllMain(DLL_PROCESS_DETACH)`:
    /// `(base, image_size, real_path)`.
    pub on_detaching: PeDetachingHook,
    /// Called after `DllMain(DLL_PROCESS_DETACH)` before loader forget and
    /// unmapping to sweep any registrations recreated during detach:
    /// `(base, image_size)`.
    pub on_post_detach: PePostDetachHook,
}

impl Default for PePluginHooks {
    fn default() -> Self {
        Self {
            on_attached: Arc::new(|_, _, _, _| None),
            on_detaching: Arc::new(|_, _, _| {}),
            on_post_detach: Arc::new(|_, _| {}),
        }
    }
}

/// Low-level PE detach and memory-release operations. Production uses the real
/// TEB/PEB, `DllMain`, `native_loader::forget_loaded`, and `mem::release`;
/// unit tests inject recorders to verify teardown order without mapping real
/// x86-64 code.
struct PeOps {
    detach_image: Box<dyn Fn(usize, usize) + Send + Sync>,
    release_image: Box<dyn Fn(usize, &Path) + Send + Sync>,
}

impl PeOps {
    fn real() -> Self {
        Self {
            detach_image: Box::new(real_detach_image),
            release_image: Box::new(real_release_image),
        }
    }
}

fn parse_entry_rva(size: usize, read: impl Fn(usize, &mut [u8]) -> bool) -> Option<usize> {
    if size < 0x40 {
        return None;
    }
    let mut mz = [0u8; 2];
    if !read(0, &mut mz) || u16::from_le_bytes(mz) != 0x5A4D {
        return None;
    }
    let mut lf_bytes = [0u8; 4];
    if !read(0x3c, &mut lf_bytes) {
        return None;
    }
    let lf = u32::from_le_bytes(lf_bytes) as usize;
    if lf.checked_add(24 + 20)? > size {
        return None;
    }
    let mut pe_sig = [0u8; 4];
    if !read(lf, &mut pe_sig) || u32::from_le_bytes(pe_sig) != 0x0000_4550 {
        return None;
    }
    let mut magic = [0u8; 2];
    if !read(lf + 24, &mut magic) || u16::from_le_bytes(magic) != 0x020B {
        return None;
    }
    let mut rva_bytes = [0u8; 4];
    if !read(lf + 24 + 16, &mut rva_bytes) {
        return None;
    }
    let entry_rva = u32::from_le_bytes(rva_bytes) as usize;
    (entry_rva != 0 && entry_rva < size).then_some(entry_rva)
}

/// Parse a PE32+ image's entry-point RVA from a byte slice with strict bounds
/// checks against `image.len()`.
#[allow(dead_code)]
pub(crate) fn entry_point_rva(image: &[u8]) -> Option<usize> {
    parse_entry_rva(image.len(), |off, dst| {
        let Some(end) = off.checked_add(dst.len()) else {
            return false;
        };
        if end > image.len() {
            return false;
        }
        dst.copy_from_slice(&image[off..end]);
        true
    })
}

/// Read a mapped PE32+ image's entry-point VA from its headers, bounds-checked
/// against `size`.
///
/// # Safety
/// `base` must point to a readable mapped PE image whose headers lie within
/// `[base, base + size)`.
pub(crate) unsafe fn entry_point(base: usize, size: usize) -> Option<usize> {
    if base == 0 || size < 0x40 {
        return None;
    }
    let rva = parse_entry_rva(size, |off, dst| {
        let Some(end) = off.checked_add(dst.len()) else {
            return false;
        };
        if end > size {
            return false;
        }
        let Some(src) = base.checked_add(off) else {
            return false;
        };
        // SAFETY: caller guarantees header bytes within `[base, base + size)`
        // are readable; `dst` is a disjoint stack buffer.
        unsafe {
            std::ptr::copy_nonoverlapping(src as *const u8, dst.as_mut_ptr(), dst.len());
        }
        true
    })?;
    base.checked_add(rva)
}

fn real_detach_image(base: usize, size: usize) {
    crate::teb_peb::run_module_tls_callbacks(base, crate::teb_peb::DLL_PROCESS_DETACH);
    // SAFETY: `base` is still mapped with `size` bytes until `real_release_image`.
    if let Some(entry) = unsafe { entry_point(base, size) } {
        type DllMain = unsafe extern "win64" fn(usize, u32, usize) -> i32;
        // SAFETY: the image is still mapped; signature matches the attach call.
        let dll_main: DllMain = unsafe { std::mem::transmute(entry) };
        // SAFETY: as above.
        unsafe { dll_main(base, crate::teb_peb::DLL_PROCESS_DETACH, 0) };
    }
}

fn real_release_image(base: usize, real_path: &Path) {
    crate::native_loader::forget_loaded(base);
    match pengvin_linux::mem::release(base) {
        Ok(_) => tracing::info!("mods/pe: unloaded {} (memory released)", real_path.display()),
        Err(why) => tracing::warn!(
            "mods/pe: unloaded {} but its reservation release was refused ({why:?}); memory leaked",
            real_path.display()
        ),
    }
}

fn pe_size_of_image(path: &Path) -> Option<usize> {
    let bytes = fs::read(path).ok()?;
    let info = pengvin_pe::ImageInfo::parse(&bytes).ok()?;
    Some(info.size_of_image as usize)
}

/// File-system change detected by the hot-reload watcher after stability
/// confirmation.
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReloadEvent {
    Added(PathBuf),
    Modified(PathBuf),
    Removed(PathBuf),
}

impl ReloadEvent {
    pub fn path(&self) -> &Path {
        match self {
            Self::Added(p) | Self::Modified(p) | Self::Removed(p) => p,
        }
    }
}

pub(crate) type FileStamp = (SystemTime, u64);

fn snapshot_of(root: &Path) -> HashMap<PathBuf, FileStamp> {
    scan(root)
        .into_iter()
        .filter_map(|path| {
            let meta = fs::metadata(&path).ok()?;
            let stamp = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            Some((path, (stamp, meta.len())))
        })
        .collect()
}

/// Two-poll stability tracker so half-written file copies are not loaded
/// mid-write. A path must show the same changed `(mtime, len)` (or absence)
/// across two consecutive polls before a [`ReloadEvent`] is emitted.
#[derive(Debug)]
pub(crate) struct WatchTracker {
    committed: HashMap<PathBuf, FileStamp>,
    pending: HashMap<PathBuf, Option<FileStamp>>,
}

impl WatchTracker {
    pub(crate) fn new(initial: HashMap<PathBuf, FileStamp>) -> Self {
        Self {
            committed: initial,
            pending: HashMap::new(),
        }
    }

    pub(crate) fn poll(&mut self, now: &HashMap<PathBuf, FileStamp>) -> Vec<ReloadEvent> {
        let mut paths = BTreeSet::new();
        for key in self
            .committed
            .keys()
            .chain(self.pending.keys())
            .chain(now.keys())
        {
            paths.insert(key.clone());
        }

        let mut events = Vec::new();
        for path in paths {
            let cur = now.get(&path).copied();
            let base = self.committed.get(&path).copied();
            if cur == base {
                self.pending.remove(&path);
                continue;
            }
            if self.pending.get(&path) == Some(&cur) {
                self.pending.remove(&path);
                match (base, cur) {
                    (None, Some(stamp)) => {
                        self.committed.insert(path.clone(), stamp);
                        events.push(ReloadEvent::Added(path));
                    }
                    (Some(_), Some(stamp)) => {
                        self.committed.insert(path.clone(), stamp);
                        events.push(ReloadEvent::Modified(path));
                    }
                    (Some(_), None) => {
                        self.committed.remove(&path);
                        events.push(ReloadEvent::Removed(path));
                    }
                    (None, None) => {}
                }
            } else {
                self.pending.insert(path, cur);
            }
        }
        events
    }
}

fn push_coalesced(queue: &mut VecDeque<ReloadEvent>, event: ReloadEvent) {
    if let Some(existing) = queue.iter_mut().find(|e| e.path() == event.path()) {
        *existing = event;
    } else {
        queue.push_back(event);
    }
}

struct WatcherHandle {
    stop: Arc<(Mutex<bool>, Condvar)>,
    thread: Option<JoinHandle<()>>,
}

impl WatcherHandle {
    fn stop(&mut self) {
        {
            let mut stopped = lock(&self.stop.0);
            *stopped = true;
            self.stop.1.notify_all();
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for WatcherHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

struct LoadedPe {
    real_path: PathBuf,
    base: usize,
    size: usize,
    shadow_dir: PathBuf,
    is_core: bool,
    cooperative_shutdown: bool,
}

/// Manages discovered, loaded, and hot-reloaded PE32+ mods for one `dev.mods`
/// root directory.
pub(crate) struct Manager {
    root: PathBuf,
    reloader: PeReloader,
    hooks: PePluginHooks,
    ops: PeOps,
    /// Loaded PE modules in exact load order (oldest first).
    loaded: Vec<LoadedPe>,
    next_gen: u64,
    queue: Arc<Mutex<VecDeque<ReloadEvent>>>,
    watcher: Option<WatcherHandle>,
}

#[allow(dead_code)]
impl Manager {
    pub(crate) fn new(root: PathBuf, reloader: PeReloader, hooks: PePluginHooks) -> Self {
        Self::with_ops(root, reloader, hooks, PeOps::real())
    }

    fn with_ops(root: PathBuf, reloader: PeReloader, hooks: PePluginHooks, ops: PeOps) -> Self {
        Self {
            root,
            reloader,
            hooks,
            ops,
            loaded: Vec::new(),
            next_gen: 1,
            queue: Arc::new(Mutex::new(VecDeque::new())),
            watcher: None,
        }
    }

    /// Clean stale shadow directories and load every discovered `.dll` core
    /// and `.asi` plugin in deterministic order. Strict census refusals are
    /// logged and skipped without blocking subsequent mods.
    pub(crate) fn load_all(&mut self) -> usize {
        clean_stale_shadows(&self.root);
        let files = scan(&self.root);
        let core_candidates = files.iter().filter(|path| is_dll(path)).count();
        tracing::info!(
            "mods/pe: {} PE mod(s) discovered in {} ({} core DLL candidate(s))",
            files.len(),
            plugins_dir(&self.root).display(),
            core_candidates
        );
        let mut count = 0;
        for path in &files {
            // Compute `loaded_cores` dynamically after each load so a core DLL
            // that actually loaded suppresses synthetic hosts for subsequent
            // `.asi` plugins, while a census-refused core DLL does not.
            let loaded_cores = loaded_core_dlls(&self.loaded);
            if self.load_one(path, &loaded_cores) {
                count += 1;
            }
        }
        count
    }

    fn load_one(&mut self, real: &Path, present_cores: &HashSet<String>) -> bool {
        let generation = self.next_gen;
        self.next_gen += 1;
        let shadow = match prepare_shadow(&self.root, real, generation) {
            Ok(shadow) => shadow,
            Err(why) => {
                tracing::warn!(
                    "mods/pe: cannot shadow-copy {}: {why}",
                    real.display()
                );
                self.record(real, Err(format!("cannot shadow-copy: {why}")));
                return false;
            }
        };

        match (self.reloader)(real, &shadow.dir, &shadow.file_name, true, present_cores) {
            Ok(Some(info)) => {
                for line in &info.lines {
                    tracing::info!("{line}");
                }
                if info.base == 0 {
                    tracing::warn!("mods/pe: {} returned null image base", real.display());
                    self.record(real, Err("returned a null image base".to_owned()));
                    remove_shadow(&shadow.dir);
                    return false;
                }
                let size = if info.image_size > 0 {
                    info.image_size
                } else {
                    pe_size_of_image(real).unwrap_or(0)
                };
                // Register the mapped image BEFORE running `on_attached` so
                // plugin init callbacks (e.g. `register_tick`) see the image
                // as loaded immediately.
                let slot_idx = self.loaded.len();
                self.loaded.push(LoadedPe {
                    real_path: real.to_path_buf(),
                    base: info.base,
                    size,
                    shadow_dir: shadow.dir,
                    is_core: is_dll(real),
                    cooperative_shutdown: false,
                });
                // Before the host starts it, so a failed plug-in init is recorded over this.
                self.record(real, Ok(()));
                let attached = (self.hooks.on_attached)(info.base, size, real, &self.root);
                if let Some(entry) = self.loaded.get_mut(slot_idx) {
                    entry.cooperative_shutdown = !entry.is_core
                        && attached
                            .as_ref()
                            .is_some_and(|outcome| outcome.has_shutdown);
                }
                match attached {
                    Some(outcome) => tracing::info!(
                        "mods/pe: attached {} ({}{})",
                        real.display(),
                        outcome.label,
                        if outcome.has_shutdown {
                            ""
                        } else {
                            ", no shutdown export"
                        }
                    ),
                    None => tracing::info!(
                        "mods/pe: attached {} (DllMain-only)",
                        real.display()
                    ),
                }
                true
            }
            Ok(None) => {
                tracing::warn!(
                    "mods/pe: {} not found after shadow copy",
                    real.display()
                );
                self.record(real, Err("not found after the shadow copy".to_owned()));
                remove_shadow(&shadow.dir);
                false
            }
            Err(why) => {
                tracing::warn!(
                    "mods/pe: refusing {}: {why}",
                    real.display()
                );
                self.record(real, Err(why));
                remove_shadow(&shadow.dir);
                false
            }
        }
    }

    /// For the launcher's Mods page, beside the native mods of the same start.
    fn record(&self, real: &Path, outcome: Result<(), String>) {
        let entry = super::last_load::LastLoad::now(&self.root, real, outcome);
        super::last_load::update(&self.root, entry);
    }

    /// Full ordered PE teardown:
    /// 1. `on_detaching` (plugin shutdown + host handle teardown while mapped)
    /// 2. TLS detach callbacks
    /// 3. `DllMain(DLL_PROCESS_DETACH)` via bounds-checked PE header entry point
    /// 4. `on_post_detach` (sweep registrations recreated during detach)
    /// 5. `native_loader::forget_loaded`
    /// 6. `pengvin_linux::mem::release`
    /// 7. Shadow directory removal
    fn unload_entry(&self, entry: LoadedPe) {
        (self.hooks.on_detaching)(entry.base, entry.size, &entry.real_path);
        (self.ops.detach_image)(entry.base, entry.size);
        (self.hooks.on_post_detach)(entry.base, entry.size);
        (self.ops.release_image)(entry.base, &entry.real_path);
        remove_shadow(&entry.shadow_dir);
    }

    fn unload_path(&mut self, real: &Path) -> bool {
        let Some(pos) = self.loaded.iter().position(|m| m.real_path == real) else {
            return false;
        };
        let entry = self.loaded.remove(pos);
        self.unload_entry(entry);
        true
    }

    /// Start the background polling watcher thread. Events are queued and
    /// applied only when [`Self::drain_reloads`] runs on the script thread.
    pub(crate) fn start_watcher(&mut self) {
        self.start_watcher_with_interval(DEFAULT_POLL_INTERVAL);
    }

    fn start_watcher_with_interval(&mut self, interval: Duration) {
        if self.watcher.is_some() {
            return;
        }
        let root = self.root.clone();
        let queue = Arc::clone(&self.queue);
        let stop = Arc::new((Mutex::new(false), Condvar::new()));
        let stop_thread = Arc::clone(&stop);
        let initial = snapshot_of(&root);
        let spawned = thread::Builder::new()
            .name("pengvin-pe-watch".into())
            .spawn(move || {
                let mut tracker = WatchTracker::new(initial);
                let mut stopped = lock(&stop_thread.0);
                while !*stopped {
                    let (guard, _) = stop_thread
                        .1
                        .wait_timeout(stopped, interval)
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    stopped = guard;
                    if *stopped {
                        break;
                    }
                    drop(stopped);
                    let now = snapshot_of(&root);
                    let events = tracker.poll(&now);
                    if !events.is_empty() {
                        let mut q = lock(&queue);
                        for event in events {
                            push_coalesced(&mut q, event);
                        }
                    }
                    stopped = lock(&stop_thread.0);
                }
            });
        match spawned {
            Ok(handle) => {
                self.watcher = Some(WatcherHandle {
                    stop,
                    thread: Some(handle),
                });
            }
            Err(why) => {
                tracing::warn!("mods/pe: failed to spawn watch thread: {why}");
            }
        }
    }

    pub(crate) fn stop_watcher(&mut self) {
        if let Some(mut handle) = self.watcher.take() {
            handle.stop();
        }
    }

    /// Queue a reload event (primarily for deterministic testing or manual
    /// triggers).
    pub(crate) fn push_event(&self, event: ReloadEvent) {
        push_coalesced(&mut lock(&self.queue), event);
    }

    /// Drain queued watcher events on the script thread between ticks.
    /// Returns the number of events processed.
    pub(crate) fn drain_reloads(&mut self) -> usize {
        let events: Vec<ReloadEvent> = lock(&self.queue).drain(..).collect();
        if events.is_empty() {
            return 0;
        }
        let processed = events.len();
        self.apply_events(events);
        processed
    }

    fn apply_events(&mut self, events: Vec<ReloadEvent>) {
        let eligible = scan(&self.root);
        let changed_paths: HashSet<PathBuf> =
            events.iter().map(|e| e.path().to_path_buf()).collect();

        // 1. Existing `.dll` cores are never hot-unloaded at runtime: dependent
        //    plugins or guest threads may still be executing inside them. Newly
        //    added `.dll` cores load immediately without disturbing already-loaded
        //    modules.
        for event in &events {
            if !is_dll(event.path()) {
                continue;
            }
            if self.loaded.iter().any(|m| m.real_path == event.path()) {
                tracing::warn!(
                    "mods/pe: skipping hot-unload of core DLL {} (restart the title to reload)",
                    event.path().display()
                );
            }
        }
        for path in &eligible {
            if is_dll(path)
                && changed_paths.contains(path)
                && !self.loaded.iter().any(|m| m.real_path == *path)
            {
                let loaded_cores = loaded_core_dlls(&self.loaded);
                self.load_one(path, &loaded_cores);
            }
        }

        // 2. Unload removed or modified `.asi` plugins in reverse load order,
        //    only when they explicitly export a cooperative shutdown function.
        let mut to_unload = Vec::new();
        for m in self.loaded.iter().rev() {
            if m.is_core || !changed_paths.contains(&m.real_path) {
                continue;
            }
            if !m.cooperative_shutdown {
                tracing::warn!(
                    "mods/pe: skipping hot-reload of {} (no cooperative shutdown export; restart the title to reload)",
                    m.real_path.display()
                );
                continue;
            }
            to_unload.push(m.real_path.clone());
        }
        for path in to_unload {
            tracing::info!("mods/pe: unloading {}", path.display());
            self.unload_path(&path);
        }

        // 3. Load newly added or unloaded-and-modified `.asi` plugins still
        //    present on disk, in scan order, against the live loaded core set.
        for path in &eligible {
            if !is_dll(path)
                && changed_paths.contains(path)
                && !self.loaded.iter().any(|m| m.real_path == *path)
            {
                let loaded_cores = loaded_core_dlls(&self.loaded);
                self.load_one(path, &loaded_cores);
            }
        }
    }

    /// Stop the background watcher and unload every loaded PE module in
    /// reverse load order. Idempotent.
    pub(crate) fn shutdown_all(&mut self) {
        self.stop_watcher();
        lock(&self.queue).clear();
        let all: Vec<LoadedPe> = std::mem::take(&mut self.loaded);
        for entry in all.into_iter().rev() {
            self.unload_entry(entry);
        }
    }

    pub(crate) fn loaded_paths(&self) -> Vec<PathBuf> {
        self.loaded.iter().map(|m| m.real_path.clone()).collect()
    }

    pub(crate) fn loaded_count(&self) -> usize {
        self.loaded.len()
    }

    pub(crate) fn contains_address(&self, addr: usize) -> bool {
        self.loaded
            .iter()
            .any(|m| m.size > 0 && addr >= m.base && addr < m.base.saturating_add(m.size))
    }
}

// --- Process-wide singleton seam for `apps/pengvin` and `mods/mod.rs` ---

static RELOADER: OnceLock<Mutex<Option<PeReloader>>> = OnceLock::new();
static HOOKS: OnceLock<Mutex<Option<PePluginHooks>>> = OnceLock::new();
static MANAGER: OnceLock<Mutex<Option<Manager>>> = OnceLock::new();

fn reloader_slot() -> &'static Mutex<Option<PeReloader>> {
    RELOADER.get_or_init(|| Mutex::new(None))
}

fn hooks_slot() -> &'static Mutex<Option<PePluginHooks>> {
    HOOKS.get_or_init(|| Mutex::new(None))
}

fn manager_slot() -> &'static Mutex<Option<Manager>> {
    MANAGER.get_or_init(|| Mutex::new(None))
}

/// Install the app-side PE reloader closure before PE mods are loaded.
pub fn install_reloader(reloader: PeReloader) {
    *lock(reloader_slot()) = Some(reloader);
}

/// Install host plugin lifecycle hooks before PE mods are loaded.
pub(crate) fn install_hooks(hooks: PePluginHooks) {
    *lock(hooks_slot()) = Some(hooks);
}

/// Initialize the global PE mod manager for `root`, load all discovered PE
/// mods using the installed reloader and hooks, and start the hot-reload
/// watcher. Returns the number of loaded PE modules.
pub(crate) fn load_all(root: &Path) -> usize {
    let Some(reloader) = lock(reloader_slot()).take() else {
        tracing::warn!(
            "mods/pe: no reloader installed; skipping PE mods in {}",
            root.display()
        );
        return 0;
    };
    let hooks = lock(hooks_slot()).clone().unwrap_or_default();
    start_with(root, reloader, hooks)
}

/// Initialize the global PE mod manager with explicit reloader and hooks,
/// load all discovered PE mods, and start the hot-reload watcher.
pub(crate) fn start_with(root: &Path, reloader: PeReloader, hooks: PePluginHooks) -> usize {
    let mut manager = Manager::new(root.to_path_buf(), reloader, hooks);
    let count = manager.load_all();
    manager.start_watcher();
    *lock(manager_slot()) = Some(manager);
    count
}

/// Drain queued hot-reload events on the script thread between ticks.
pub(crate) fn drain_reloads() -> usize {
    let mut slot = lock(manager_slot());
    slot.as_mut().map_or(0, Manager::drain_reloads)
}

/// Stop the watcher and unload all loaded PE modules in reverse load order.
pub(crate) fn shutdown_all() {
    let manager = lock(manager_slot()).take();
    if let Some(mut manager) = manager {
        manager.shutdown_all();
    }
}

/// Whether `addr` falls within a currently loaded PE module's mapped image.
#[allow(dead_code)]
pub(crate) fn contains_address(addr: usize) -> bool {
    lock(manager_slot())
        .as_ref()
        .is_some_and(|m| m.contains_address(addr))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Clone, Default)]
    struct Trace {
        events: Arc<Mutex<Vec<String>>>,
        cores_seen: Arc<Mutex<Vec<(String, Vec<String>)>>>,
    }

    impl Trace {
        fn push(&self, entry: impl Into<String>) {
            lock(&self.events).push(entry.into());
        }

        fn take(&self) -> Vec<String> {
            std::mem::take(&mut *lock(&self.events))
        }

        fn record_cores(&self, name: &str, cores: &HashSet<String>) {
            let mut sorted: Vec<String> = cores.iter().cloned().collect();
            sorted.sort();
            lock(&self.cores_seen).push((name.to_owned(), sorted));
        }

        fn take_cores(&self) -> Vec<(String, Vec<String>)> {
            std::mem::take(&mut *lock(&self.cores_seen))
        }
    }

    fn base_name(path: &Path) -> String {
        path.file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned()
    }

    fn make_mock_manager(
        root: &Path,
        trace: &Trace,
        refuse: HashSet<String>,
        plain: HashSet<String>,
    ) -> Manager {
        let next_base = Arc::new(AtomicUsize::new(0x1000_0000));
        let trace_load = trace.clone();
        let reloader: PeReloader = Box::new(move |real, shadow_dir, shadow_file, strict, cores| {
            assert!(strict, "PE mod loading must always enforce strict census gate");
            assert!(
                shadow_dir.join(shadow_file).is_file(),
                "shadow file must exist before reloader runs"
            );
            let name = base_name(real);
            trace_load.record_cores(&name, cores);
            if refuse.contains(&name) {
                trace_load.push(format!("refuse:{name}"));
                return Err(format!("{name}: missing imports (foo.dll!Bar)"));
            }
            trace_load.push(format!("load:{name}"));
            let base = next_base.fetch_add(0x10_0000, Ordering::Relaxed);
            Ok(Some(PeLoadedInfo {
                base,
                image_size: 0x1_0000,
                lines: Vec::new(),
            }))
        });

        let trace_attach = trace.clone();
        let trace_detach = trace.clone();
        let trace_post = trace.clone();
        let base_names: Arc<Mutex<HashMap<usize, String>>> = Arc::new(Mutex::new(HashMap::new()));
        let names_attach = Arc::clone(&base_names);
        let names_post = Arc::clone(&base_names);
        let names_detach_img = Arc::clone(&base_names);

        let hooks = PePluginHooks {
            on_attached: Arc::new(move |base, _size, real, _root| {
                let name = base_name(real);
                lock(&names_attach).insert(base, name.clone());
                trace_attach.push(format!("on_attached:{name}"));
                if plain.contains(&name) {
                    None
                } else {
                    Some(PeAttachOutcome {
                        label: format!("plugin:{name}"),
                        has_shutdown: true,
                    })
                }
            }),
            on_detaching: Arc::new(move |_base, _size, real| {
                trace_detach.push(format!("on_detaching:{}", base_name(real)));
            }),
            on_post_detach: Arc::new(move |base, _size| {
                let name = lock(&names_post)
                    .get(&base)
                    .cloned()
                    .unwrap_or_else(|| format!("{base:#x}"));
                trace_post.push(format!("on_post_detach:{name}"));
            }),
        };

        let trace_img = trace.clone();
        let trace_rel = trace.clone();
        let ops = PeOps {
            detach_image: Box::new(move |base, _size| {
                let name = lock(&names_detach_img)
                    .get(&base)
                    .cloned()
                    .unwrap_or_else(|| format!("{base:#x}"));
                trace_img.push(format!("detach_image:{name}"));
            }),
            release_image: Box::new(move |_base, real| {
                trace_rel.push(format!("release_image:{}", base_name(real)));
            }),
        };

        Manager::with_ops(root.to_path_buf(), reloader, hooks, ops)
    }

    fn build_pe32_plus_header(lf: usize, entry_rva: u32, size: usize) -> Vec<u8> {
        let mut buf = vec![0u8; size];
        buf[0..2].copy_from_slice(&0x5A4Du16.to_le_bytes());
        buf[0x3c..0x40].copy_from_slice(&(lf as u32).to_le_bytes());
        buf[lf..lf + 4].copy_from_slice(&0x0000_4550u32.to_le_bytes());
        buf[lf + 24..lf + 26].copy_from_slice(&0x020Bu16.to_le_bytes());
        buf[lf + 24 + 16..lf + 24 + 20].copy_from_slice(&entry_rva.to_le_bytes());
        buf
    }

    #[test]
    fn scan_orders_cores_before_plugins_case_insensitively_and_skips_ignored_entries() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let plugins = root.join("plugins");
        fs::create_dir_all(&plugins).unwrap();
        fs::create_dir_all(root.join(".shadow/1")).unwrap();
        fs::create_dir_all(root.join(".data")).unwrap();
        fs::create_dir_all(plugins.join("nested")).unwrap();

        for name in [
            "RootCore.dll",
            "root_mod.asi",
            "native.so",
            "settings.ini",
            "_disabled.asi",
            ".hidden.asi",
        ] {
            fs::write(root.join(name), b"x").unwrap();
        }
        fs::write(root.join(".shadow/1/stale.asi"), b"x").unwrap();
        fs::write(root.join(".data/ignored.dll"), b"x").unwrap();
        std::os::unix::fs::symlink(root.join("root_mod.asi"), root.join("link_root.asi")).unwrap();

        for name in [
            "ViceHook.dll",
            "alpha.dll",
            "Zebra.asi",
            "alpha.asi",
            "UPPER.ASI",
            "_skip.dll",
            "notes.txt",
        ] {
            fs::write(plugins.join(name), b"x").unwrap();
        }
        fs::write(plugins.join("nested/deep.asi"), b"x").unwrap();
        std::os::unix::fs::symlink(plugins.join("alpha.asi"), plugins.join("link.asi")).unwrap();

        // When `<root>/plugins` exists, scan stays flat inside `<root>/plugins`
        // (matching `#2499`'s layout and preventing same-basename double loads
        // against files left in `<root>`).
        let found = scan(root);
        let names: Vec<String> = found.iter().map(|p| base_name(p)).collect();
        assert_eq!(
            names,
            [
                "alpha.dll",
                "ViceHook.dll",
                "alpha.asi",
                "UPPER.ASI",
                "Zebra.asi",
            ]
        );

        // Bare root without a `plugins/` subdirectory discovers root-level mods.
        let bare = tempfile::tempdir().unwrap();
        fs::write(bare.path().join("only.asi"), b"x").unwrap();
        fs::write(bare.path().join("RootCore.dll"), b"x").unwrap();
        assert_eq!(
            scan(bare.path()),
            vec![bare.path().join("RootCore.dll"), bare.path().join("only.asi")]
        );
    }

    #[test]
    fn prepare_shadow_preserves_real_name_symlinks_siblings_and_cleans_stale_dirs() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let plugins = root.join("plugins");
        fs::create_dir_all(plugins.join("Kerosene")).unwrap();
        fs::create_dir_all(plugins.join("scripts")).unwrap();
        fs::create_dir_all(root.join(".shadow/99")).unwrap();
        fs::write(root.join(".shadow/99/old.asi"), b"stale").unwrap();

        let real = plugins.join("Kerosene.asi");
        fs::write(&real, b"pe-bytes").unwrap();
        fs::write(plugins.join("kerosene.ini"), b"[cfg]").unwrap();
        fs::write(plugins.join("KEROSENE.json"), b"{}").unwrap();
        fs::write(plugins.join("other.ini"), b"ignore").unwrap();
        fs::write(plugins.join("Kerosene.dll"), b"core").unwrap();
        fs::write(plugins.join("Kerosene.so"), b"elf").unwrap();

        clean_stale_shadows(root);
        assert!(!root.join(".shadow/99").exists());

        let shadow = prepare_shadow(root, &real, 1).unwrap();
        assert_eq!(shadow.file_name, "Kerosene.asi");
        assert_eq!(shadow.file, root.join(".shadow/1/Kerosene.asi"));
        assert_eq!(fs::read(&shadow.file).unwrap(), b"pe-bytes");

        for expected in ["Kerosene", "kerosene.ini", "KEROSENE.json", "scripts"] {
            let link = shadow.dir.join(expected);
            let meta = fs::symlink_metadata(&link)
                .unwrap_or_else(|e| panic!("missing sibling symlink {expected}: {e}"));
            assert!(meta.file_type().is_symlink(), "{expected} must be symlinked");
            assert_eq!(
                fs::canonicalize(&link).unwrap(),
                fs::canonicalize(plugins.join(expected)).unwrap()
            );
        }

        for excluded in ["other.ini", "Kerosene.dll", "Kerosene.so"] {
            assert!(
                shadow.dir.join(excluded).symlink_metadata().is_err(),
                "{excluded} must not be symlinked"
            );
        }

        remove_shadow(&shadow.dir);
        assert!(!shadow.dir.exists());
    }

    #[test]
    fn manager_skips_refused_files_and_tracks_plain_asi_until_shutdown() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for name in ["Alpha.asi", "Bad.asi", "Plain.asi"] {
            fs::write(root.join(name), b"pe").unwrap();
        }
        let trace = Trace::default();
        let mut mgr = make_mock_manager(
            root,
            &trace,
            HashSet::from(["Bad.asi".to_owned()]),
            HashSet::from(["Plain.asi".to_owned()]),
        );

        assert_eq!(mgr.load_all(), 2);
        assert_eq!(
            mgr.loaded_paths(),
            vec![root.join("Alpha.asi"), root.join("Plain.asi")]
        );
        // Refused file's shadow directory (generation 2) must be removed immediately.
        assert!(root.join(".shadow/1").is_dir());
        assert!(!root.join(".shadow/2").exists());
        assert!(root.join(".shadow/3").is_dir());

        trace.take();
        mgr.shutdown_all();
        assert_eq!(mgr.loaded_count(), 0);
        assert_eq!(
            trace.take(),
            vec![
                "on_detaching:Plain.asi",
                "detach_image:Plain.asi",
                "on_post_detach:Plain.asi",
                "release_image:Plain.asi",
                "on_detaching:Alpha.asi",
                "detach_image:Alpha.asi",
                "on_post_detach:Alpha.asi",
                "release_image:Alpha.asi",
            ]
        );
        assert!(!root.join(".shadow/1").exists());
        assert!(!root.join(".shadow/3").exists());
    }

    #[test]
    fn manager_hot_reload_single_asi_runs_full_ordered_teardown_then_reloads() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("ModA.asi"), b"v1").unwrap();
        fs::write(root.join("ModB.asi"), b"v1").unwrap();
        let trace = Trace::default();
        let mut mgr = make_mock_manager(root, &trace, HashSet::new(), HashSet::new());

        assert_eq!(mgr.load_all(), 2);
        trace.take();

        fs::write(root.join("ModA.asi"), b"v2").unwrap();
        mgr.push_event(ReloadEvent::Modified(root.join("ModA.asi")));
        assert_eq!(mgr.drain_reloads(), 1);

        assert_eq!(
            trace.take(),
            vec![
                "on_detaching:ModA.asi",
                "detach_image:ModA.asi",
                "on_post_detach:ModA.asi",
                "release_image:ModA.asi",
                "load:ModA.asi",
                "on_attached:ModA.asi",
            ]
        );
        assert!(!root.join(".shadow/1").exists(), "old shadow dir removed");
        assert!(root.join(".shadow/2").is_dir(), "untouched mod kept");
        assert!(root.join(".shadow/3").is_dir(), "reloaded mod got fresh generation");
    }

    #[test]
    fn manager_never_hot_unloads_cores_loads_added_cores_and_falls_back_on_refused_core() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for name in ["BadCore.dll", "CoreA.dll", "Mod1.asi", "Plain.asi"] {
            fs::write(root.join(name), b"v1").unwrap();
        }
        let trace = Trace::default();
        let mut mgr = make_mock_manager(
            root,
            &trace,
            HashSet::from(["BadCore.dll".to_owned()]),
            HashSet::from(["Plain.asi".to_owned()]),
        );

        // BadCore.dll is refused: it must NOT appear in loaded_cores passed to subsequent ASIs.
        assert_eq!(mgr.load_all(), 3);
        assert_eq!(
            mgr.loaded_paths(),
            vec![
                root.join("CoreA.dll"),
                root.join("Mod1.asi"),
                root.join("Plain.asi"),
            ]
        );
        assert_eq!(
            trace.take_cores(),
            vec![
                ("BadCore.dll".to_owned(), Vec::new()),
                ("CoreA.dll".to_owned(), Vec::new()),
                ("Mod1.asi".to_owned(), vec!["corea.dll".to_owned()]),
                ("Plain.asi".to_owned(), vec!["corea.dll".to_owned()]),
            ]
        );
        trace.take();

        // Modifying or deleting an already-loaded core DLL must NOT hot-unload it or dependents.
        fs::write(root.join("CoreA.dll"), b"v2").unwrap();
        mgr.push_event(ReloadEvent::Modified(root.join("CoreA.dll")));
        assert_eq!(mgr.drain_reloads(), 1);
        assert!(trace.take().is_empty(), "loaded core must not hot-unload on modify");

        fs::remove_file(root.join("CoreA.dll")).unwrap();
        mgr.push_event(ReloadEvent::Removed(root.join("CoreA.dll")));
        assert_eq!(mgr.drain_reloads(), 1);
        assert!(trace.take().is_empty(), "loaded core must not hot-unload on delete");

        // Adding a brand-new core DLL while a plain ASI is loaded loads the new core
        // immediately without aborting or detaching already-loaded ASIs.
        trace.take_cores();
        fs::write(root.join("ViceHook.dll"), b"v1").unwrap();
        mgr.push_event(ReloadEvent::Added(root.join("ViceHook.dll")));
        assert_eq!(mgr.drain_reloads(), 1);
        assert_eq!(
            trace.take(),
            vec!["load:ViceHook.dll", "on_attached:ViceHook.dll"]
        );
        assert!(
            mgr.loaded
                .iter()
                .all(|m| !m.is_core || !m.cooperative_shutdown),
            "core DLLs are never marked cooperatively hot-unloadable"
        );
    }

    #[test]
    fn watcher_stops_promptly_on_shutdown() {
        let dir = tempfile::tempdir().unwrap();
        let trace = Trace::default();
        let mut mgr = make_mock_manager(dir.path(), &trace, HashSet::new(), HashSet::new());
        mgr.start_watcher_with_interval(Duration::from_secs(60));
        assert!(mgr.watcher.is_some());
        mgr.shutdown_all();
        assert!(mgr.watcher.is_none());
    }

    #[test]
    fn manager_handles_added_and_deleted_plugins_and_idempotent_shutdown() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("Core.dll"), b"v1").unwrap();
        fs::write(root.join("Mod1.asi"), b"v1").unwrap();
        let trace = Trace::default();
        let mut mgr = make_mock_manager(root, &trace, HashSet::new(), HashSet::new());

        assert_eq!(mgr.load_all(), 2);
        trace.take();

        // Add Mod2.asi dynamically.
        fs::write(root.join("Mod2.asi"), b"v1").unwrap();
        mgr.push_event(ReloadEvent::Added(root.join("Mod2.asi")));
        assert_eq!(mgr.drain_reloads(), 1);
        assert_eq!(
            mgr.loaded_paths(),
            vec![
                root.join("Core.dll"),
                root.join("Mod1.asi"),
                root.join("Mod2.asi"),
            ]
        );

        // Delete Mod1.asi dynamically.
        trace.take();
        fs::remove_file(root.join("Mod1.asi")).unwrap();
        mgr.push_event(ReloadEvent::Removed(root.join("Mod1.asi")));
        assert_eq!(mgr.drain_reloads(), 1);
        assert_eq!(
            mgr.loaded_paths(),
            vec![root.join("Core.dll"), root.join("Mod2.asi")]
        );
        assert_eq!(
            trace.take(),
            vec![
                "on_detaching:Mod1.asi",
                "detach_image:Mod1.asi",
                "on_post_detach:Mod1.asi",
                "release_image:Mod1.asi",
            ]
        );

        // Shutdown unloads in reverse order and is idempotent.
        mgr.shutdown_all();
        assert_eq!(
            trace.take(),
            vec![
                "on_detaching:Mod2.asi",
                "detach_image:Mod2.asi",
                "on_post_detach:Mod2.asi",
                "release_image:Mod2.asi",
                "on_detaching:Core.dll",
                "detach_image:Core.dll",
                "on_post_detach:Core.dll",
                "release_image:Core.dll",
            ]
        );
        mgr.shutdown_all();
        assert!(trace.take().is_empty());
    }

    #[test]
    fn watch_tracker_debounces_unstable_writes_and_emits_after_two_matching_polls() {
        let t0 = SystemTime::UNIX_EPOCH + Duration::from_secs(100);
        let t1 = t0 + Duration::from_secs(1);
        let t2 = t0 + Duration::from_secs(2);
        let a = PathBuf::from("a.asi");
        let b = PathBuf::from("b.asi");

        let mut tracker = WatchTracker::new(HashMap::from([(a.clone(), (t0, 100))]));

        // Half-written new file `b.asi` changes size across consecutive polls: must not emit.
        let p1 = HashMap::from([(a.clone(), (t0, 100)), (b.clone(), (t1, 50))]);
        assert!(tracker.poll(&p1).is_empty());
        let p2 = HashMap::from([(a.clone(), (t0, 100)), (b.clone(), (t2, 200))]);
        assert!(tracker.poll(&p2).is_empty());
        // Confirming poll with same `(mtime, len)` emits `Added`.
        assert_eq!(tracker.poll(&p2), vec![ReloadEvent::Added(b.clone())]);
        assert!(tracker.poll(&p2).is_empty());

        // Transient change to `a.asi` that reverts before confirmation emits nothing.
        let transient = HashMap::from([(a.clone(), (t1, 101)), (b.clone(), (t2, 200))]);
        assert!(tracker.poll(&transient).is_empty());
        assert!(tracker.poll(&p2).is_empty());

        // Confirmed modification of `a.asi` and removal of `b.asi`.
        let p3 = HashMap::from([(a.clone(), (t2, 120))]);
        assert!(tracker.poll(&p3).is_empty());
        assert_eq!(
            tracker.poll(&p3),
            vec![ReloadEvent::Modified(a), ReloadEvent::Removed(b)]
        );
    }

    #[test]
    fn entry_point_validates_pe32_plus_header_bounds() {
        let mut bad_mz = build_pe32_plus_header(0x80, 0x100, 0x200);
        bad_mz[0] = b'X';

        let mut bad_pe = build_pe32_plus_header(0x80, 0x100, 0x200);
        bad_pe[0x80] = b'X';

        let mut pe32_magic = build_pe32_plus_header(0x80, 0x100, 0x200);
        pe32_magic[0x80 + 24..0x80 + 26].copy_from_slice(&0x010Bu16.to_le_bytes());

        let mut lf_overflow = build_pe32_plus_header(0x80, 0x100, 0x200);
        lf_overflow[0x3c..0x40].copy_from_slice(&u32::MAX.to_le_bytes());

        let mut lf_oob = build_pe32_plus_header(0x80, 0x100, 0x200);
        lf_oob[0x3c..0x40].copy_from_slice(&0x1F0u32.to_le_bytes());

        let valid = build_pe32_plus_header(0x80, 0x120, 0x200);

        let cases: [(&str, Vec<u8>, Option<usize>); 9] = [
            ("empty", Vec::new(), None),
            ("truncated_dos", vec![0x4D, 0x5A, 0, 0], None),
            ("bad_mz", bad_mz, None),
            ("bad_pe_signature", bad_pe, None),
            ("pe32_not_pe32_plus", pe32_magic, None),
            ("e_lfanew_overflow", lf_overflow, None),
            ("e_lfanew_out_of_bounds", lf_oob, None),
            ("zero_entry_rva", build_pe32_plus_header(0x80, 0, 0x200), None),
            (
                "entry_rva_out_of_range",
                build_pe32_plus_header(0x80, 0x200, 0x200),
                None,
            ),
        ];

        for (name, buf, want) in cases {
            assert_eq!(entry_point_rva(&buf), want, "case {name}");
            // SAFETY: `buf` is a live readable allocation of `buf.len()` bytes.
            assert_eq!(
                unsafe { entry_point(buf.as_ptr() as usize, buf.len()) },
                None,
                "mapped case {name}"
            );
        }

        assert_eq!(entry_point_rva(&valid), Some(0x120));
        // SAFETY: `valid` is a live readable allocation of `valid.len()` bytes.
        assert_eq!(
            unsafe { entry_point(valid.as_ptr() as usize, valid.len()) },
            Some(valid.as_ptr() as usize + 0x120)
        );
    }

    #[test]
    fn plain_asi_skips_destructive_hot_reload_and_registers_before_attach() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("Plain.asi"), b"v1").unwrap();
        fs::write(root.join("Coop.asi"), b"v1").unwrap();

        let trace = Trace::default();
        let mut mgr = make_mock_manager(
            root,
            &trace,
            HashSet::new(),
            HashSet::from(["Plain.asi".to_owned()]),
        );

        assert_eq!(mgr.load_all(), 2);
        assert!(mgr.loaded.iter().any(|m| m.real_path.ends_with("Plain.asi") && !m.cooperative_shutdown));
        assert!(mgr.loaded.iter().any(|m| m.real_path.ends_with("Coop.asi") && m.cooperative_shutdown));
        trace.take();

        // Modifying a plain DllMain-only ASI must NOT destructively unload/unmap it.
        fs::write(root.join("Plain.asi"), b"v2").unwrap();
        mgr.push_event(ReloadEvent::Modified(root.join("Plain.asi")));
        assert_eq!(mgr.drain_reloads(), 1);
        assert!(
            trace.take().is_empty(),
            "plain ASI without cooperative shutdown must not be hot-unloaded"
        );
        assert_eq!(mgr.loaded_count(), 2);

        // Cooperative plugin in the same directory still hot-reloads cleanly.
        fs::write(root.join("Coop.asi"), b"v2").unwrap();
        mgr.push_event(ReloadEvent::Modified(root.join("Coop.asi")));
        assert_eq!(mgr.drain_reloads(), 1);
        assert_eq!(
            trace.take(),
            vec![
                "on_detaching:Coop.asi",
                "detach_image:Coop.asi",
                "on_post_detach:Coop.asi",
                "release_image:Coop.asi",
                "load:Coop.asi",
                "on_attached:Coop.asi",
            ]
        );
    }

    #[test]
    fn host_plugin_without_shutdown_export_is_not_hot_unloaded() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("NoShutdown.asi"), b"v1").unwrap();

        let trace = Trace::default();
        let mut mgr = make_mock_manager(root, &trace, HashSet::new(), HashSet::new());
        let trace_attach = trace.clone();
        mgr.hooks.on_attached = Arc::new(move |_base, _size, real, _root| {
            trace_attach.push(format!("on_attached:{}", base_name(real)));
            Some(PeAttachOutcome {
                label: "vise-win64".to_owned(),
                has_shutdown: false,
            })
        });

        assert_eq!(mgr.load_all(), 1);
        assert!(
            !mgr.loaded[0].cooperative_shutdown,
            "plugin without explicit shutdown export must not be marked cooperative"
        );
        trace.take();

        fs::write(root.join("NoShutdown.asi"), b"v2").unwrap();
        mgr.push_event(ReloadEvent::Modified(root.join("NoShutdown.asi")));
        assert_eq!(mgr.drain_reloads(), 1);
        assert!(
            trace.take().is_empty(),
            "plugin without shutdown export must not hot-unload"
        );
        assert_eq!(mgr.loaded_count(), 1);
    }

    #[test]
    fn a_start_records_every_native_and_pe_library_once_and_forgets_the_last_start() {
        use super::super::{last_load::{LastLoad, Record}, last_loads};
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let start = |native: &[(&str, bool)]| {
            let mut record = Record::new(root);
            for (name, loads) in native {
                let path = root.join(name);
                record.loaded(&path);
                if !loads {
                    let why = anyhow::anyhow!("inner cause").context("outer context");
                    record.failed(&path, &why);
                }
            }
            record.write();
        };
        start(&[("Gone.so", true)]);
        start(&[("Broken.so", false), ("Native.so", true)]);
        for name in ["Good.asi", "Refused.asi", "Init.asi"] {
            fs::write(root.join(name), b"pe").unwrap();
        }
        let trace = Trace::default();
        let refuse = HashSet::from(["Refused.asi".to_owned()]);
        let mut mgr = make_mock_manager(root, &trace, refuse, HashSet::new());
        // As the host does when a plug-in's own init fails once its image is mapped.
        mgr.hooks.on_attached = Arc::new(|_base, _size, real, root| {
            if real.ends_with("Init.asi") {
                let failed = LastLoad::now(root, real, Err("init failed".to_owned()));
                super::super::last_load::update(root, failed);
            }
            None
        });
        assert_eq!(mgr.load_all(), 2);

        let record = last_loads(root);
        let mut outcomes: Vec<_> = record
            .iter()
            .map(|entry| (entry.file.as_str(), entry.error.is_some()))
            .collect();
        outcomes.sort_unstable();
        assert_eq!(
            outcomes,
            [
                ("Broken.so", true),
                ("Good.asi", false),
                ("Init.asi", true),
                ("Native.so", false),
                ("Refused.asi", true),
            ]
        );
        let broken = record
            .iter()
            .find(|entry| entry.file == "Broken.so")
            .unwrap();
        assert!(
            broken
                .error
                .as_ref()
                .is_some_and(|why| why.contains("inner cause")),
            "the whole chain, not only its last context: {broken:?}"
        );
        mgr.shutdown_all();
    }
}
