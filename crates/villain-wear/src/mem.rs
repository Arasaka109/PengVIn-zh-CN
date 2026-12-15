//! Linux/PengVIn fault-safe reads, writes, and address-space queries for Villain Wear.

use std::sync::OnceLock;
use std::time::Instant;

pub fn bytes(address: usize, out: &mut [u8]) -> bool {
    if address < 0x1_0000 {
        return false;
    }
    pengvin_linux::fault::read(address, out)
}

pub fn u8(address: usize) -> Option<u8> {
    let mut b = [0; 1];
    bytes(address, &mut b).then(|| b[0])
}

pub fn u16(address: usize) -> Option<u16> {
    let mut b = [0; 2];
    bytes(address, &mut b).then(|| u16::from_le_bytes(b))
}

pub fn u32(address: usize) -> Option<u32> {
    let mut b = [0; 4];
    bytes(address, &mut b).then(|| u32::from_le_bytes(b))
}

pub fn u64(address: usize) -> Option<u64> {
    let mut b = [0; 8];
    bytes(address, &mut b).then(|| u64::from_le_bytes(b))
}

/// Returns `(start, end, readable, writable)` of the `/proc/self/maps` VMA containing `address`.
/// The process's mappings at one moment, sorted: (start, end, readable, writable).
pub struct Vmas(Vec<(usize, usize, bool, bool)>);

impl Vmas {
    /// One read of `/proc/self/maps`. The title's process has many mappings, so a caller looking up
    /// many addresses reads this once and asks `of` for each.
    pub fn read() -> Option<Self> {
        let maps = std::fs::read_to_string("/proc/self/maps").ok()?;
        let mut out = Vec::new();
        for line in maps.lines() {
            let mut parts = line.split_whitespace();
            let (Some(range), Some(perms)) = (parts.next(), parts.next()) else { continue };
            let Some((lo_s, hi_s)) = range.split_once('-') else { continue };
            let (Ok(lo), Ok(hi)) = (usize::from_str_radix(lo_s, 16), usize::from_str_radix(hi_s, 16)) else { continue };
            let p = perms.as_bytes();
            out.push((lo, hi, p.first() == Some(&b'r'), p.get(1) == Some(&b'w')));
        }
        out.sort_unstable_by_key(|v| v.0);
        Some(Self(out))
    }

    pub fn of(&self, address: usize) -> Option<(usize, usize, bool, bool)> {
        if address < 0x1_0000 {
            return None;
        }
        let i = self.0.partition_point(|v| v.0 <= address).checked_sub(1)?;
        let v = self.0[i];
        (address < v.1).then_some(v)
    }
}

/// How long a shared [`Vmas`] snapshot answers before it is read again (ms).
const SNAPSHOT_MAX_AGE_MS: u64 = 1000;
/// A miss re-reads the snapshot unless it is younger than this (ms): bounds the cost of asking about unmapped memory.
const SNAPSHOT_MISS_MIN_AGE_MS: u64 = 5;

/// Whether the shared snapshot must be read again: too old, or it missed the address and is not brand new.
/// (owner 12-14 perf: the title's process has ~75 000 mappings; one `/proc/self/maps` read is ~54 ms, so a write
/// path that read it per write held the script thread 1.4 s for a fur mask's few dozen pokes.)
fn snapshot_stale(age_ms: u64, hit: bool) -> bool {
    age_ms >= SNAPSHOT_MAX_AGE_MS || (!hit && age_ms >= SNAPSHOT_MISS_MIN_AGE_MS)
}

static SNAPSHOT: std::sync::Mutex<Option<(Instant, std::sync::Arc<Vmas>)>> = std::sync::Mutex::new(None);

/// The mapping holding `address` from a shared snapshot of `/proc/self/maps`, re-read when old or on a miss.
/// A snapshot can be up to a second old: writes stay behind the fault guard, so a mapping that changed since only
/// makes the write fail, as a race with a fresh read could too.
fn snapshot_of(address: usize) -> Option<(usize, usize, bool, bool)> {
    let now = Instant::now();
    let cur = SNAPSHOT.lock().ok().and_then(|g| g.clone());
    if let Some((at, v)) = &cur {
        let found = v.of(address);
        if !snapshot_stale(now.duration_since(*at).as_millis() as u64, found.is_some()) {
            return found;
        }
    }
    let fresh = std::sync::Arc::new(Vmas::read()?);
    let found = fresh.of(address);
    if let Ok(mut g) = SNAPSHOT.lock() {
        *g = Some((Instant::now(), fresh));
    }
    found
}

/// Returns a shared snapshot of `/proc/self/maps`, re-reading at most once per `SNAPSHOT_MAX_AGE_MS` (1 s).
/// Avoids parsing ~75,000 maps (~54-80 ms) on every `mesh_patch` retry tick.
pub fn vmas_snapshot() -> Option<std::sync::Arc<Vmas>> {
    let now = Instant::now();
    if let Some((at, v)) = SNAPSHOT.lock().ok().and_then(|g| g.clone()) {
        if now.duration_since(at).as_millis() < SNAPSHOT_MAX_AGE_MS as u128 {
            return Some(v);
        }
    }
    let fresh = std::sync::Arc::new(Vmas::read()?);
    if let Ok(mut g) = SNAPSHOT.lock() {
        *g = Some((Instant::now(), fresh.clone()));
    }
    Some(fresh)
}

pub fn vma_of(address: usize) -> Option<(usize, usize, bool, bool)> {
    snapshot_of(address)
}

pub fn is_readable(address: usize, len: usize) -> bool {
    if address < 0x1_0000 || len == 0 {
        return false;
    }
    let mut probe = [0u8; 64];
    let mut off = 0;
    while off < len {
        let n = (len - off).min(probe.len());
        if !pengvin_linux::fault::read(address + off, &mut probe[..n]) {
            return false;
        }
        off += n;
    }
    true
}

pub fn is_writable(address: usize, len: usize) -> bool {
    if address < 0x1_0000 || len == 0 {
        return false;
    }
    let Some((_, hi, _, w)) = vma_of(address) else {
        return false;
    };
    w && address.saturating_add(len) <= hi
}

/// The host's "the title's memory was written" notice, set once at install (`crate::set_title_wrote`).
/// PengVIn keeps the card's own copy of placed streaming chunks (`dev.pager_vram`): a CPU write
/// there reaches the card only once the host is told the range, so every write here tells it.
static TITLE_WROTE: std::sync::OnceLock<fn(usize, usize) -> u64> = std::sync::OnceLock::new();

pub(crate) fn set_title_wrote(f: fn(usize, usize) -> u64) {
    let _ = TITLE_WROTE.set(f);
}

/// Writes `data` to `address` using a pre-read [`Vmas`] table (avoids re-reading `/proc/self/maps` per write).
/// A write that lands is told to the host ([`TITLE_WROTE`]) so the card sees it too.
pub fn write_bytes_in(vmas: &Vmas, address: usize, data: &[u8]) -> bool {
    if data.is_empty() {
        return true;
    }
    let Some((_, hi, _, w)) = vmas.of(address) else {
        return false;
    };
    if !w || address.saturating_add(data.len()) > hi {
        return false;
    }
    let ok = crate::guard::guarded(|| unsafe {
        std::ptr::copy_nonoverlapping(data.as_ptr(), address as *mut u8, data.len());
    })
    .is_ok();
    if ok {
        if let Some(tell) = TITLE_WROTE.get() {
            tell(address, data.len());
        }
    }
    ok
}

/// Writes `data` to `address` only if the range is already writable; runs behind the fault guard.
/// A write that lands is told to the host ([`TITLE_WROTE`]) so the card sees it too.
pub fn write_bytes(address: usize, data: &[u8]) -> bool {
    if data.is_empty() {
        return true;
    }
    let Some((_, hi, _, w)) = snapshot_of(address) else {
        return false;
    };
    if !w || address.saturating_add(data.len()) > hi {
        return false;
    }
    let ok = crate::guard::guarded(|| unsafe {
        std::ptr::copy_nonoverlapping(data.as_ptr(), address as *mut u8, data.len());
    })
    .is_ok();
    if ok {
        if let Some(tell) = TITLE_WROTE.get() {
            tell(address, data.len());
        }
    }
    ok
}

pub fn vmas(writable_only: bool) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let Ok(maps) = std::fs::read_to_string("/proc/self/maps") else {
        return out;
    };
    for line in maps.lines() {
        let mut parts = line.split_whitespace();
        let Some(range) = parts.next() else { continue };
        let Some(perms) = parts.next() else { continue };
        let bytes = perms.as_bytes();
        if bytes.first() != Some(&b'r') {
            continue;
        }
        if writable_only && bytes.get(1) != Some(&b'w') {
            continue;
        }
        let Some((lo_s, hi_s)) = range.split_once('-') else { continue };
        let (Ok(lo), Ok(hi)) = (usize::from_str_radix(lo_s, 16), usize::from_str_radix(hi_s, 16)) else {
            continue;
        };
        if lo >= 0x1_0000 && hi > lo {
            out.push((lo, hi));
        }
    }
    out
}

pub fn current_tid() -> u32 {
    unsafe { libc::syscall(libc::SYS_gettid) as u32 }
}

pub fn tick_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

#[cfg(test)]
mod snapshot_tests {
    use super::*;

    #[test]
    fn a_young_snapshot_answers_hits_and_misses_without_a_read() {
        assert!(!snapshot_stale(0, true));
        assert!(!snapshot_stale(999, true));
        assert!(!snapshot_stale(0, false), "a miss right after a read does not read again");
    }

    #[test]
    fn an_old_snapshot_or_a_miss_reads_again() {
        assert!(snapshot_stale(1000, true));
        assert!(snapshot_stale(5, false), "new memory the game just mapped is found on a miss");
    }

    #[test]
    fn writes_to_our_own_memory_use_the_snapshot() {
        let mut buf = vec![0u8; 64];
        let a = buf.as_mut_ptr() as usize;
        assert!(write_bytes(a, &[7; 8]));
        assert!(write_bytes(a + 8, &[9; 8]), "second write from the same snapshot");
        assert_eq!(&buf[..16], &[7, 7, 7, 7, 7, 7, 7, 7, 9, 9, 9, 9, 9, 9, 9, 9]);
        assert!(!write_bytes(0x10, &[1]), "low addresses are never written");
    }
}
