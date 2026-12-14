use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

const MIB: usize = 1 << 20;

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
struct Key {
    format: u8,
    size: usize,
    packed: usize,
    prefix: [u8; 16],
    suffix: [u8; 16],
}

#[derive(Default)]
struct Blocks {
    data: HashMap<Key, (Arc<Vec<u8>>, bool)>,
    order: VecDeque<Key>,
    bytes: usize,
    limit: usize,
    checked: Option<Instant>,
    refreshing: bool,
}

static BLOCKS: OnceLock<Mutex<Blocks>> = OnceLock::new();
static LARGE: OnceLock<Mutex<Blocks>> = OnceLock::new();

fn blocks(cache: &'static OnceLock<Mutex<Blocks>>) -> MutexGuard<'static, Blocks> {
    cache
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

pub(super) fn clear() {
    for cache in [&BLOCKS, &LARGE] {
        let released = std::mem::take(&mut *blocks(cache));
        drop(released);
    }
}

fn counter(text: &str, name: &str) -> Option<usize> {
    text.lines().find_map(|line| {
        let (key, value) = line.split_once(' ')?;
        if key != name {
            return None;
        }
        value.split_whitespace().next()?.parse().ok()
    })
}

fn available() -> usize {
    let info = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let mut free = counter(&info, "MemAvailable:")
        .unwrap_or_default()
        .saturating_mul(1024);
    if let Ok(group) = std::fs::read_to_string("/proc/self/cgroup")
        && let Some(path) = group.lines().find_map(|line| line.strip_prefix("0::/"))
    {
        let root = std::path::Path::new("/sys/fs/cgroup");
        let here = root.join(path);
        for dir in here.ancestors().take_while(|dir| *dir != root) {
            let bytes = |name| {
                std::fs::read_to_string(dir.join(name))
                    .ok()?
                    .trim()
                    .parse::<usize>()
                    .ok()
            };
            let Some(limit) = ["memory.max", "memory.high"]
                .into_iter()
                .filter_map(bytes)
                .min()
            else {
                continue;
            };
            let Some(used) = bytes("memory.current") else {
                return 0;
            };
            let stat = std::fs::read_to_string(dir.join("memory.stat")).unwrap_or_default();
            let cold = counter(&stat, "inactive_file")
                .unwrap_or_default()
                .saturating_sub(counter(&stat, "file_dirty").unwrap_or_default())
                .saturating_sub(counter(&stat, "file_writeback").unwrap_or_default());
            free = free.min(limit.saturating_sub(used.saturating_sub(cold / 2)));
        }
    }
    free
}

impl Blocks {
    fn make_room(&mut self, bytes: usize) -> Vec<Arc<Vec<u8>>> {
        let mut dropped = Vec::new();
        while self.bytes + bytes > self.limit {
            let Some(key) = self.order.pop_front() else {
                break;
            };
            if let Some((_, used)) = self.data.get_mut(&key)
                && std::mem::take(used)
            {
                self.order.push_back(key);
            } else if let Some((buf, _)) = self.data.remove(&key) {
                self.bytes -= buf.capacity();
                dropped.push(buf);
            }
        }
        dropped
    }
}

fn ready(cache: &'static OnceLock<Mutex<Blocks>>, cap: usize) -> MutexGuard<'static, Blocks> {
    let mut c = blocks(cache);
    let now = Instant::now();
    if c.refreshing
        || c.checked
            .is_some_and(|last| now.duration_since(last) < Duration::from_secs(1))
    {
        return c;
    }
    c.checked = Some(now);
    c.refreshing = true;
    drop(c);
    let limit = (available().saturating_sub(3072 * MIB) / 16).min(cap);
    let mut c = blocks(cache);
    if c.checked == Some(now) {
        c.refreshing = false;
        if limit == 0 {
            let retired = std::mem::take(&mut *c);
            c.checked = Some(now);
            drop(c);
            drop(retired);
            return blocks(cache);
        }
        c.limit = limit;
        if c.bytes > limit {
            let dropped = c.make_room(0);
            drop(c);
            drop(dropped);
            return blocks(cache);
        }
    }
    c
}

pub(super) fn decode<E>(
    format: u8,
    file: bool,
    src: &[u8],
    dst: &mut [u8],
    decode: impl FnOnce(&mut [u8]) -> Result<(), E>,
) -> Result<(), E> {
    let bytes = src.len() + dst.len();
    if src.len() < 256 || !(4096..=8 * MIB).contains(&bytes) {
        return decode(dst);
    }
    let large = format == 7 && file && dst.len() >= MIB;
    let (cache, cap) = if large {
        (&LARGE, 14 * MIB)
    } else {
        (&BLOCKS, 128 * MIB)
    };
    let key = Key {
        format,
        size: dst.len(),
        packed: src.len(),
        prefix: *src.first_chunk().unwrap(),
        suffix: *src.last_chunk().unwrap(),
    };
    let existing = {
        let mut c = ready(cache, cap);
        let max = if large { c.limit } else { c.limit / 8 };
        if bytes > max {
            drop(c);
            return decode(dst);
        }
        if let Some((buf, used)) = c.data.get_mut(&key) {
            *used = true;
            Some(Arc::clone(buf))
        } else {
            None
        }
    };
    if let Some(buf) = existing {
        let (packed, decoded) = buf.split_at(src.len());
        if packed == src {
            dst.copy_from_slice(decoded);
            return Ok(());
        }
        return decode(dst);
    }
    decode(dst)?;
    let mut buf = Vec::new();
    if buf.try_reserve_exact(bytes).is_ok() {
        buf.extend_from_slice(src);
        buf.extend_from_slice(dst);
        let mut c = blocks(cache);
        if buf.capacity() <= c.limit && !c.data.contains_key(&key) {
            let dropped = c.make_room(buf.capacity());
            c.bytes += buf.capacity();
            c.order.push_back(key);
            c.data.insert(key, (Arc::new(buf), false));
            drop(c);
            drop(dropped);
        }
    }
    Ok(())
}
