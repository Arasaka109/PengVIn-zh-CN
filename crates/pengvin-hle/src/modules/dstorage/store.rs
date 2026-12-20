//! The decoded-result store (`dev.decoded_store_gib`, #1985): the bytes a compressed request
//! from a game file decoded to (after zlib and BCPack, as they land), kept on disk across runs, so
//! that the same request again is a read of the store into its destination, with no inflate and
//! no BCPack decode. The console does both in hardware; here they are a worker's cpu.
//!
//! Ported from larp's store (larp-xmem `crates/larp-hle/src/modules/dstorage/store.rs`,
//! GPL-3.0-or-later), for Linux and PengVIn's settings, and also keeping zlib-only requests.
//!
//! An entry is keyed by what decides its bytes: the game file as the title opened it (its path,
//! size and modification time), the source offset and size, the size between the zlib and BCPack
//! stages (with zlib), the decoding options and the destination size. A request from a memory
//! source is never served, and a decode that failed is never stored.
//!
//! Two files in the store's folder: `data.bin`, records appended one after another (magic, path
//! length, key, path, decoded bytes), and `index.bin`, one fixed record per entry (key, where its
//! data record starts, its lengths, the decoded bytes' CRC-32, the record's own CRC-32), written
//! after the data record. Both start with the store's identity: a magic and the BLAKE3 of the
//! store's format and the BCPack decoder's sources and tables; another identity empties both.
//! At the start the index is read whole: a record whose CRC fails or that points past the data is
//! ignored, and a torn record at the end and data no record names (a run killed while writing)
//! are cut off. A hit reads the record's head and checks its magic, key and path, reads the
//! decoded bytes straight into the destination and checks their CRC; one that fails is dropped
//! from the index and decoded again.
//!
//! Entries are written by one thread at the lowest priority from a queue of at most 256 MiB of
//! decoded bytes (16 MiB under memory pressure). Results that do not fit are skipped, as are
//! duplicates of writes still in flight. The store stops taking entries at its
//! size limit. Only one process at a time uses a store (an exclusive lock on `data.bin`).

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::OpenOptions;
use std::hash::{BuildHasherDefault, Hash, Hasher};
use std::os::unix::fs::{FileExt, MetadataExt};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering::{Acquire, Release}};
use std::sync::{Condvar, Mutex, OnceLock, RwLock, TryLockError};
use std::time::Instant;

use super::{BCPACK, MEMORY_SOURCE, Request, ZLIB, blocks, trim_after};

const MAGIC: &[u8; 16] = b"pengvin decoded\0";
/// The layout of the two files.
const FORMAT: u32 = 1;
/// Magic and identity.
const HEADER: u64 = 48;
const KEY: usize = 48;
/// Key, data offset, path length, decoded length, decoded CRC, own CRC.
const INDEX_RECORD: usize = KEY + 8 + 4 + 4 + 4 + 4;
const RECORD_MAGIC: u32 = u32::from_le_bytes(*b"PDSR");
/// Magic, path length, key.
const RECORD_HEAD: usize = 4 + 4 + KEY;
/// Decoded bytes waiting for the writer.
const QUEUE_BYTES: usize = 256 << 20;
const PRESSURE_BYTES: usize = 16 << 20;
/// Payloads up to this size are merged with their record head into one write.
const WRITE_MERGE_MAX: usize = 16 << 10;
const INDEX_CHUNK_RECORDS: usize = 910;
/// Results smaller than this are decoded each time: a hit would cost about what it saves.
const SMALLEST: usize = 4 << 10;

const OFF: u8 = 0;
const LOADING: u8 = 1;
const READY: u8 = 2;
const FAILED: u8 = 3;
static STATE: AtomicU8 = AtomicU8::new(OFF);

#[derive(Default)]
struct KeyHasher(u64);

impl Hasher for KeyHasher {
    #[inline]
    fn finish(&self) -> u64 {
        let mut h = self.0;
        h ^= h >> 33;
        h = h.wrapping_mul(0xff51_afd7_ed55_8ccd);
        h ^= h >> 33;
        h
    }

    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.0 = (self.0.rotate_left(5) ^ i).wrapping_mul(0x517c_c1b7_2722_0a95);
    }

    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0 ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
        }
    }
}

/// What decides a request's decoded bytes.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Key([u8; KEY]);

impl Hash for Key {
    #[inline]
    fn hash<H: Hasher>(&self, state: &mut H) {
        for chunk in self.0.chunks_exact(8) {
            state.write_u64(u64::from_le_bytes(chunk.try_into().unwrap_or_default()));
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Loc {
    offset: u64,
    path_len: u32,
    len: u32,
    crc: u32,
}

impl Loc {
    fn record_len(&self) -> u64 {
        (RECORD_HEAD + self.path_len as usize + self.len as usize) as u64
    }
}

type IndexMap = HashMap<Key, Loc, BuildHasherDefault<KeyHasher>>;

struct Entry {
    key: Key,
    path: Box<str>,
    bytes: Vec<u8>,
}

#[derive(Default)]
struct Queue {
    entries: VecDeque<Entry>,
    reserved: HashSet<Key, BuildHasherDefault<KeyHasher>>,
    bytes: usize,
}

impl Queue {
    fn reserve(&mut self, key: Key, len: usize, available: usize) -> bool {
        let limit = if available <= blocks::RESERVE { PRESSURE_BYTES } else { QUEUE_BYTES };
        if self.bytes + len > limit || !self.reserved.insert(key) {
            return false;
        }
        self.bytes += len;
        true
    }

    fn release(&mut self, entry: &Entry) {
        if self.reserved.remove(&entry.key) {
            self.bytes -= entry.bytes.len();
        }
    }
}

struct Store {
    data: PathBuf,
    read_lock: OnceLock<std::fs::File>,
    closed: AtomicBool,
    cap: u64,
    index: RwLock<IndexMap>,
    queue: Mutex<Queue>,
    wake: Condvar,
}

impl Store {
    fn new(dir: &Path, cap: u64) -> Self {
        Self {
            data: dir.join("data.bin"),
            read_lock: OnceLock::new(),
            closed: AtomicBool::new(false),
            cap,
            index: RwLock::new(IndexMap::default()),
            queue: Mutex::default(),
            wake: Condvar::new(),
        }
    }

    fn queue(&self) -> std::sync::MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn stop(&self) {
        self.closed.store(true, Release);
        let retired = std::mem::take(&mut *self.queue());
        drop(retired);
    }

    fn enqueue(&self, key: Key, path: &str, bytes: &[u8]) {
        if self.closed.load(Acquire) {
            return;
        }
        let (_, available) = blocks::available();
        {
            let mut queue = self.queue();
            if self.closed.load(Acquire) {
                return;
            }
            // The writer releases keys after publication. Check the index under the same
            // queue lock so a decode racing publication cannot queue a second copy.
            let index = match self.index.try_read() {
                Ok(index) => index,
                Err(TryLockError::Poisoned(e)) => e.into_inner(),
                Err(TryLockError::WouldBlock) => return,
            };
            if index.contains_key(&key) || !queue.reserve(key, bytes.len(), available) {
                return;
            }
        }
        let entry = Entry { key, path: path.into(), bytes: bytes.to_vec() };
        let mut queue = self.queue();
        if self.closed.load(Acquire) {
            queue.release(&entry);
            return;
        }
        queue.entries.push_back(entry);
        drop(queue);
        self.wake.notify_one();
    }
}

static STORE: OnceLock<Store> = OnceLock::new();

/// Keeps decoded results in `dir` across runs, up to `cap` bytes of data. The store is read on
/// a thread of its own; until it is, nothing is served.
pub fn open(dir: PathBuf, cap: u64) {
    if STORE.set(Store::new(&dir, cap)).is_err() {
        return;
    }
    STATE.store(LOADING, Release);
    let started = std::thread::Builder::new().name("decoded store".into()).spawn(move || {
        pengvin_linux::thread::lower_current(19);
        let Some(store) = STORE.get() else { return };
        match load(store, &dir) {
            Ok(files) => {
                STATE.store(READY, Release);
                write(store, files);
            }
            Err(error) => {
                store.stop();
                STATE.store(FAILED, Release);
                tracing::warn!(dir = %dir.display(), %error, "decoded store: cannot be opened; nothing is stored or served");
            }
        }
    });
    if started.is_err() {
        STORE.get().unwrap().stop();
        STATE.store(FAILED, Release);
    }
}

/// The store's identity: its format and the BCPack decoder (its sources and tables), which fix
/// an entry's bytes. A change to what a key means or to the stages before the decoder raises
/// [`FORMAT`].
fn identity() -> [u8; 32] {
    let mut hash = blake3::Hasher::new();
    hash.update(&FORMAT.to_le_bytes());
    for part in pengvin_formats::bcpack::identity() {
        hash.update(&(part.len() as u64).to_le_bytes());
        hash.update(part);
    }
    *hash.finalize().as_bytes()
}

struct Files {
    data: std::fs::File,
    index: std::fs::File,
    data_end: u64,
    index_end: u64,
}

fn read_all_at(file: &std::fs::File, mut out: &mut [u8], mut at: u64) -> std::io::Result<()> {
    while !out.is_empty() {
        match file.read_at(out, at)? {
            0 => return Err(std::io::ErrorKind::UnexpectedEof.into()),
            n => {
                out = &mut out[n..];
                at += n as u64;
            }
        }
    }
    Ok(())
}

fn crc(bytes: &[u8]) -> u32 {
    zlib_rs::crc32::crc32(0, bytes)
}

/// Opens the two files (emptied if another identity made them) and reads the index.
fn load(store: &Store, dir: &Path) -> std::io::Result<Files> {
    std::fs::create_dir_all(dir)?;
    let open = |name: &str| OpenOptions::new().read(true).write(true).create(true).truncate(false).open(dir.join(name));
    let (data, index) = (open("data.bin")?, open("index.bin")?);
    // SAFETY: a file descriptor we hold; flock has no memory effects.
    if unsafe { libc::flock(data.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return Err(std::io::Error::other("another process uses this store"));
    }
    let mut header = [0u8; HEADER as usize];
    header[..16].copy_from_slice(MAGIC);
    header[16..].copy_from_slice(&identity());
    let ours = |file: &std::fs::File| {
        let mut found = [0u8; HEADER as usize];
        read_all_at(file, &mut found, 0).is_ok() && found == header
    };
    if !(ours(&data) && ours(&index)) {
        let had = data.metadata()?.len();
        data.set_len(0)?;
        index.set_len(0)?;
        data.write_all_at(&header, 0)?;
        index.write_all_at(&header, 0)?;
        tracing::info!(dir = %dir.display(), emptied_mib = had >> 20, "decoded store: new (another decoder, format or none before)");
        return Ok(Files { data, index, data_end: HEADER, index_end: HEADER });
    }
    let data_len = data.metadata()?.len();
    let index_len = index.metadata()?.len();
    let whole = (index_len - HEADER) as usize / INDEX_RECORD;
    let capacity = whole.min(store.cap.min(data_len) as usize / SMALLEST);
    let mut map = IndexMap::with_capacity_and_hasher(capacity, Default::default());
    let (mut data_end, mut bad) = (HEADER, 0u64);
    let mut chunk = vec![0u8; INDEX_CHUNK_RECORDS.min(whole.max(1)) * INDEX_RECORD];
    let (mut remaining, mut index_end) = (whole, HEADER);
    'records: while remaining > 0 {
        let take = remaining.min(INDEX_CHUNK_RECORDS);
        let bytes = take * INDEX_RECORD;
        read_all_at(&index, &mut chunk[..bytes], index_end)?;
        for record in chunk[..bytes].chunks_exact(INDEX_RECORD) {
            let word = |off: usize| u32::from_le_bytes(record[off..off + 4].try_into().unwrap_or_default());
            let loc = Loc {
                offset: u64::from_le_bytes(record[KEY..KEY + 8].try_into().unwrap_or_default()),
                path_len: word(KEY + 8),
                len: word(KEY + 12),
                crc: word(KEY + 16),
            };
            if crc(&record[..INDEX_RECORD - 4]) != word(INDEX_RECORD - 4)
                || loc.offset < HEADER
                || loc.offset.saturating_add(loc.record_len()) > data_len
            {
                bad += 1;
            } else {
                let end = loc.offset + loc.record_len();
                if end > store.cap {
                    break 'records;
                }
                map.insert(Key(record[..KEY].try_into().unwrap_or([0; KEY])), loc);
                data_end = data_end.max(end);
            }
            index_end += INDEX_RECORD as u64;
        }
        remaining -= take;
    }
    if index_len > index_end {
        index.set_len(index_end)?;
    }
    if data_len > data_end {
        data.set_len(data_end)?;
    }
    tracing::info!(
        dir = %dir.display(),
        entries = map.len(),
        mib = data_end >> 20,
        cap_gib = store.cap >> 30,
        bad_records = bad,
        trimmed_index_bytes = index_len - index_end,
        trimmed_data_bytes = data_len - data_end,
        "decoded store: read"
    );
    *store.index.write().unwrap_or_else(|e| e.into_inner()) = map;
    Ok(Files { data, index, data_end, index_end })
}

#[derive(Default)]
struct Batch {
    scratch: Vec<u8>,
    records: Vec<u8>,
    pending: Vec<(Key, Loc)>,
}

impl Batch {
    fn append(&mut self, store: &Store, files: &mut Files, entry: &Entry) -> std::io::Result<()> {
        // While the index was loading, a producer could not yet see this record.
        if store.index.read().unwrap_or_else(|e| e.into_inner()).contains_key(&entry.key) {
            return Ok(());
        }
        let buf = &mut self.scratch;
        let bytes = &entry.bytes;
        let (Ok(path_len), Ok(len)) = (u32::try_from(entry.path.len()), u32::try_from(bytes.len())) else {
            return Ok(());
        };
        let mut loc = Loc { offset: files.data_end, path_len, len, crc: 0 };
        if files.data_end.saturating_add(loc.record_len()) > store.cap {
            if !store.closed.swap(true, Release) {
                tracing::info!(cap_gib = store.cap >> 30, "decoded store: full; nothing more is stored");
            }
            return Ok(());
        }
        loc.crc = crc(bytes);
        let head_len = RECORD_HEAD + entry.path.len();
        let merge = bytes.len() <= WRITE_MERGE_MAX;
        buf.clear();
        buf.extend_from_slice(&RECORD_MAGIC.to_le_bytes());
        buf.extend_from_slice(&loc.path_len.to_le_bytes());
        buf.extend_from_slice(&entry.key.0);
        buf.extend_from_slice(entry.path.as_bytes());
        if merge {
            buf.extend_from_slice(bytes);
        }
        let mut record = [0u8; INDEX_RECORD];
        record[..KEY].copy_from_slice(&entry.key.0);
        record[KEY..KEY + 8].copy_from_slice(&loc.offset.to_le_bytes());
        record[KEY + 8..KEY + 12].copy_from_slice(&loc.path_len.to_le_bytes());
        record[KEY + 12..KEY + 16].copy_from_slice(&loc.len.to_le_bytes());
        record[KEY + 16..KEY + 20].copy_from_slice(&loc.crc.to_le_bytes());
        let own = crc(&record[..INDEX_RECORD - 4]);
        record[INDEX_RECORD - 4..].copy_from_slice(&own.to_le_bytes());
        files.data.write_all_at(buf, loc.offset)?;
        if !merge {
            files.data.write_all_at(bytes, loc.offset + head_len as u64)?;
        }
        files.data_end += loc.record_len();
        self.records.extend_from_slice(&record);
        self.pending.push((entry.key, loc));
        Ok(())
    }

    fn publish(&mut self, store: &Store, files: &mut Files) -> std::io::Result<()> {
        if self.records.is_empty() {
            return Ok(());
        }
        files.index.write_all_at(&self.records, files.index_end)?;
        files.index_end += self.records.len() as u64;
        self.records.clear();
        let mut index = store.index.write().unwrap_or_else(|e| e.into_inner());
        for (key, loc) in self.pending.drain(..) {
            index.insert(key, loc);
            pengvin_probe::tally!("streaming: decoded results stored", u64::from(loc.len));
        }
        Ok(())
    }
}

fn write(store: &Store, mut files: Files) {
    const MAX_ENTRIES: usize = 32;
    const MAX_BYTES: usize = 2 << 20;
    let mut entries = Vec::with_capacity(MAX_ENTRIES);
    let mut batch = Batch::default();
    let mut last_write: Option<Instant> = None;
    loop {
        let mut queue = store.queue();
        if queue.entries.is_empty() {
            if store.closed.load(Acquire) {
                break;
            }
            let Some(last) = last_write else {
                drop(store.wake.wait(queue).unwrap_or_else(|e| e.into_inner()));
                continue;
            };
            if last.elapsed() >= blocks::REFRESH {
                drop(queue);
                let (_, available) = blocks::available();
                queue = store.queue();
                if !queue.entries.is_empty() {
                    continue;
                }
                if queue.reserved.is_empty() && last.elapsed() >= trim_after(available) {
                    let retired = std::mem::take(&mut *queue);
                    drop(queue);
                    drop(retired);
                    batch = Batch::default();
                    last_write = None;
                    continue;
                }
            }
            drop(store.wake.wait_timeout(queue, blocks::REFRESH).unwrap_or_else(|e| e.into_inner()));
            continue;
        }
        let mut bytes = 0;
        while entries.len() < MAX_ENTRIES && let Some(entry) = queue.entries.front() {
            let next = bytes + entry.bytes.len();
            if bytes != 0 && next > MAX_BYTES {
                break;
            }
            bytes = next;
            entries.push(queue.entries.pop_front().unwrap());
        }
        drop(queue);
        let result = entries.iter()
            .try_for_each(|entry| batch.append(store, &mut files, entry))
            .and_then(|()| batch.publish(store, &mut files));
        if let Err(error) = result {
            tracing::warn!(%error, "decoded store: a write failed; nothing more is stored in this run");
            break;
        }
        let mut queue = store.queue();
        for entry in &entries {
            queue.release(entry);
        }
        drop(queue);
        entries.clear();
        last_write = Some(Instant::now());
        if batch.scratch.capacity() > (8 << 20) {
            batch.scratch = Vec::new();
        }
    }
    store.stop();
    // Readers still rely on the exclusive flock after the writer stops.
    let _ = store.read_lock.set(files.data);
}

/// A game file the title opened, as the store tells it apart: its path as the title gave it
/// (lower case), its size and its modification time.
pub(super) struct FileId {
    path: Box<str>,
    path_hash: u64,
    size: u64,
    time: u64,
}

impl FileId {
    pub(super) fn of(path: &str, file: &std::fs::File) -> Option<FileId> {
        let meta = file.metadata().ok()?;
        let path: Box<str> = path.to_lowercase().into();
        Some(FileId {
            path_hash: path.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)),
            path,
            size: meta.size(),
            time: (meta.mtime() as u64).wrapping_mul(1_000_000_000).wrapping_add(meta.mtime_nsec() as u64),
        })
    }
}

impl Key {
    fn of(file: &FileId, request: &Request) -> Key {
        let mut key = [0u8; KEY];
        let decoding = request.options & (ZLIB | BCPACK);
        let intermediate = if decoding & ZLIB != 0 { request.intermediate_size } else { 0 };
        for (i, w) in [file.path_hash, file.size, file.time, request.offset].iter().enumerate() {
            key[i * 8..i * 8 + 8].copy_from_slice(&w.to_le_bytes());
        }
        for (i, w) in [request.source_size, intermediate, request.destination_size, decoding as u32].iter().enumerate() {
            key[32 + i * 4..36 + i * 4].copy_from_slice(&w.to_le_bytes());
        }
        Key(key)
    }
}

/// A request the store could serve or keep.
pub(super) struct Wanted<'a> {
    key: Key,
    file: &'a FileId,
}

/// The store's interest in a request: a compressed one (zlib, BCPack or both) from a game file,
/// while the store is open.
pub(super) fn wanted<'a>(request: &Request, file: impl FnOnce() -> Option<&'a FileId>) -> Option<Wanted<'a>> {
    if request.options & (ZLIB | BCPACK) == 0
        || request.options & MEMORY_SOURCE != 0
        || (request.destination_size as usize) < SMALLEST
        || !matches!(STATE.load(Acquire), LOADING | READY)
    {
        return None;
    }
    let file = file()?;
    Some(Wanted { key: Key::of(file, request), file })
}

thread_local! {
    /// This thread's handle on the data file and its buffer for a record's head.
    static READER: RefCell<Option<std::fs::File>> = const { RefCell::new(None) };
}

impl Wanted<'_> {
    /// Fills `out` with the stored result when there is one of exactly its length, checked.
    pub(super) fn get_into(&self, out: &mut [u8]) -> bool {
        if STATE.load(Acquire) != READY {
            return false;
        }
        let Some(store) = STORE.get() else { return false };
        let Some(loc) = store.index.read().unwrap_or_else(|e| e.into_inner()).get(&self.key).copied() else {
            return false;
        };
        if loc.len as usize != out.len() {
            return false;
        }
        let head_len = RECORD_HEAD + loc.path_len as usize;
        let read = READER.with(|cell| {
            let mut reader = cell.borrow_mut();
            if reader.is_none() {
                *reader = std::fs::File::open(&store.data).ok();
            }
            let file = reader.as_ref()?;
            let mut head = vec![0u8; head_len];
            let ok = read_all_at(file, &mut head, loc.offset).is_ok()
                && read_all_at(file, out, loc.offset + head_len as u64).is_ok();
            Some(ok && head[..4] == RECORD_MAGIC.to_le_bytes()
                && head[4..8] == loc.path_len.to_le_bytes()
                && head[8..RECORD_HEAD] == self.key.0
                && head[RECORD_HEAD..] == *self.file.path.as_bytes())
        });
        match read {
            Some(true) if crc(out) == loc.crc => {
                pengvin_probe::tally!("streaming: decoded results served", out.len() as u64);
                true
            }
            Some(_) => {
                pengvin_probe::tally!("streaming: decoded results refused", 1);
                let mut index = store.index.write().unwrap_or_else(|e| e.into_inner());
                if index.get(&self.key) == Some(&loc) {
                    index.remove(&self.key);
                }
                false
            }
            None => false,
        }
    }

    /// Hands a request's decoded bytes to the writer, if its queue has room for them.
    pub(super) fn keep(&self, bytes: &[u8]) {
        let Some(store) = STORE.get() else { return };
        store.enqueue(self.key, &self.file.path, bytes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_stays_reserved_from_enqueue_through_publication() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path(), 1 << 20);
        let mut files = load(&store, dir.path()).unwrap();
        let key = Key([1; KEY]);
        let keep = || store.enqueue(key, "a", &[1; SMALLEST]);
        keep();
        keep();
        let entry = store.queue().entries.pop_front().unwrap();
        let mut batch = Batch::default();
        batch.append(&store, &mut files, &entry).unwrap();
        keep();
        assert!(store.queue().entries.is_empty());
        assert_eq!(store.queue().bytes, SMALLEST);
        batch.publish(&store, &mut files).unwrap();
        store.queue().release(&entry);
        assert_eq!(store.queue().bytes, 0);
        keep();
        assert!(store.queue().entries.is_empty());
    }

    #[test]
    fn a_full_store_drains_smaller_results_and_keeps_the_file_locked_for_readers() {
        let dir = tempfile::tempdir().unwrap();
        let cap = HEADER + (RECORD_HEAD + 1 + SMALLEST) as u64;
        let store = Store::new(dir.path(), cap);
        let files = load(&store, dir.path()).unwrap();
        let fits = Key([2; KEY]);
        store.enqueue(Key([1; KEY]), "a", &[1; SMALLEST + 1]);
        store.enqueue(fits, "a", &[2; SMALLEST]);
        write(&store, files);
        assert!(store.index.read().unwrap().contains_key(&fits));
        store.enqueue(Key([3; KEY]), "a", &[3; SMALLEST]);
        assert!(store.queue().entries.is_empty());

        let other = Store::new(dir.path(), cap);
        assert!(load(&other, dir.path()).is_err());
        drop(store);
        load(&other, dir.path()).unwrap();
        assert!(other.index.read().unwrap().contains_key(&fits));
    }

    #[test]
    fn enqueue_skips_a_busy_index_but_recovers_a_poisoned_one() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path(), 1 << 20);
        let keep = || store.enqueue(Key([1; KEY]), "a", &[1; SMALLEST]);
        {
            let _publishing = store.index.write().unwrap();
            keep();
        }
        assert!(store.queue().entries.is_empty());
        let _ = std::panic::catch_unwind(|| {
            let _publishing = store.index.write().unwrap();
            panic!("publication interrupted");
        });
        keep();
        assert_eq!(store.queue().entries.len(), 1);
    }

    #[test]
    fn failed_publication_releases_in_flight_and_queued_results() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path(), 1 << 20);
        let mut files = load(&store, dir.path()).unwrap();
        files.index = std::fs::File::open(dir.path().join("index.bin")).unwrap();
        for i in 0..33 {
            store.enqueue(Key([i; KEY]), "a", &[1; SMALLEST]);
        }
        write(&store, files);
        assert!(store.index.read().unwrap().is_empty());
        let queue = store.queue();
        assert!(store.closed.load(Acquire) && queue.entries.is_empty() && queue.reserved.is_empty());
        assert_eq!(queue.bytes, 0);
    }

    #[test]
    fn memory_pressure_bounds_the_total_reserved_before_copying() {
        let mut queue = Queue::default();
        let low = blocks::RESERVE;
        let comfortable = low + 1;
        assert!(queue.reserve(Key([1; KEY]), PRESSURE_BYTES - SMALLEST, low));
        assert!(queue.reserve(Key([2; KEY]), SMALLEST, low));
        let next = Key([3; KEY]);
        assert!(!queue.reserve(next, SMALLEST, low));
        assert!(queue.reserve(next, QUEUE_BYTES - PRESSURE_BYTES, comfortable));
        assert!(!queue.reserve(Key([4; KEY]), SMALLEST, comfortable));
    }

    fn request(options: u64, offset: u64, source: u32, intermediate: u32, destination: u32) -> Request {
        Request {
            options,
            destination: std::ptr::null_mut(),
            page_offset: 0,
            destination_size: destination,
            source: std::ptr::null(),
            offset,
            source_size: source,
            intermediate_size: intermediate,
            tag: 0,
            name: std::ptr::null(),
        }
    }

    #[test]
    fn a_key_tells_apart_everything_that_decides_the_bytes() {
        let file = FileId { path: "a".into(), path_hash: 1, size: 2, time: 3 };
        let base = Key::of(&file, &request(ZLIB | BCPACK, 4096, 100, 200, 300));
        for other in [
            request(ZLIB | BCPACK, 4097, 100, 200, 300),
            request(ZLIB | BCPACK, 4096, 101, 200, 300),
            request(ZLIB | BCPACK, 4096, 100, 201, 300),
            request(ZLIB | BCPACK, 4096, 100, 200, 301),
            request(ZLIB, 4096, 100, 200, 300),
        ] {
            assert!(Key::of(&file, &other) != base);
        }
        let moved = FileId { path: "a".into(), path_hash: 1, size: 2, time: 4 };
        assert!(Key::of(&moved, &request(ZLIB | BCPACK, 4096, 100, 200, 300)) != base, "a file changed since");
        assert!(Key::of(&file, &request(BCPACK, 4096, 100, 999, 300)) == Key::of(&file, &request(BCPACK, 4096, 100, 0, 300)), "without zlib the intermediate size decides nothing");
    }
}
