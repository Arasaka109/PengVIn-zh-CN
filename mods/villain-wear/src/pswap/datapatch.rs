//! The Vicky mod's two data rules (vicky-rules.txt), done in memory. Darner's build changed the
//! bytes of Vicki's wardrobe piece (packs.rpf at 0x3c74010, 128 KiB) as the title read them; a DLL
//! cannot sit at that place on every runtime, so the piece is looked for in the title's memory and
//! the same entries are changed there.
//!
//! 1. Look 14, her plain skin: in the list of her last look, five entries (a clothing piece or
//!    her lipstick layer each) are given to a piece she has anyway, the lash colour 72c83830.
//! 2. Her lipstick layer (4ddc4266) off on the other looks that carry it: it draws broken.
//!
//! The list is an array of {component hash, filed hash} pairs (8 bytes; her pieces are filed
//! under 0x44e21c90). Version 0.3.1 looked for all 120 bytes of the list at once and found only
//! copies the title did not dress her from (seen on 2026-12-05: look 14 kept its clothes, the
//! lipstick stayed): one of its entries ({fca45848, 0}) is likely changed by the title once the
//! piece is in place. So the list is found by four of its entries that never change (9 to 12)
//! and the entries to change are checked and changed one by one; the search goes on all the
//! time, because the title loads the piece again (in each session, and as it pleases).



/// Her pieces' filed hash, and the lash colour every switched-off entry is given.
const FILED: u32 = 0x44e2_1c90;
const LASH: u32 = 0x72c8_3830;
const LIPSTICK: u32 = 0x4ddc_4266;
/// The list of look 14 as the file has it: (index, component). Index 5 is {fca45848, 0}.
const ANCHOR_FIRST: usize = 9;
const ANCHOR: [u32; 4] = [0xce4d_ee0e, 0xb6eb_5ca8, 0xc4f3_abea, 0x72c8_3830];
/// Entries that must be there for the list to be hers: index 0 and 6.
const CHECKS: [(usize, u32); 2] = [(0, 0x614a_8cef), (6, 0x2ad6_cf0d)];
/// The five entries rule 1 switches off: (index, component it holds in the file).
const OFF: [(usize, u32); 5] = [(1, 0x5981_b546), (7, 0x11a1_bdcf), (8, 0xb987_1841), (13, LIPSTICK), (14, 0x5445_1fcd)];
const PIECE: usize = 128 * 1024;
const CHUNK: usize = 8 << 20;

static BUFFER: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
static PASSES: AtomicUsize = AtomicUsize::new(0);

fn pair(component: u32) -> [u8; 8] {
    let mut p = [0u8; 8];
    p[..4].copy_from_slice(&component.to_le_bytes());
    p[4..].copy_from_slice(&FILED.to_le_bytes());
    p
}

/// The anchor's 32 bytes, built on the stack (a copy on the heap could be found by the search).
fn anchor() -> [u8; 32] {
    let mut a = [0u8; 32];
    for (i, c) in ANCHOR.iter().enumerate() {
        a[i * 8..i * 8 + 8].copy_from_slice(&pair(*c));
    }
    a
}

use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

fn buffer() -> Option<&'static mut [u8]> {
    let at = *BUFFER.get_or_init(|| {
        let v: &'static mut [u8] = vec![0u8; CHUNK + 4096].leak();
        v.as_mut_ptr() as usize
    });
    (at != 0).then(|| unsafe { std::slice::from_raw_parts_mut(at as *mut u8, CHUNK + 4096) })
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    let first = needle[0];
    let last = hay.len() - needle.len();
    let mut i = 0;
    while i <= last {
        let p = hay[i..=last].iter().position(|&b| b == first)?;
        let at = i + p;
        if &hay[at..at + needle.len()] == needle {
            return Some(at);
        }
        i = at + 1;
    }
    None
}

fn read_pair(at: usize) -> Option<[u8; 8]> {
    let mut b = [0u8; 8];
    super::mem::bytes(at, &mut b).then_some(b)
}

/// Writes `to` over the 8 bytes at `at` if they are still `from`.
fn swap_pair(at: usize, from: [u8; 8], to: [u8; 8]) -> bool {
    if read_pair(at) != Some(from) {
        return false;
    }
    // SAFETY: the title's writable memory, read just now: one entry of her wardrobe piece, as
    // Darner's rule changed it on the way in.
    unsafe { std::ptr::copy_nonoverlapping(to.as_ptr(), at as *mut u8, 8) };
    true
}

/// One pass over the title's writable private memory. Returns a line for the log when something
/// was changed (with what), or every 20th pass a line saying how many lists were seen.
pub fn pass() -> Option<String> {
    let n = PASSES.fetch_add(1, Relaxed) + 1;
    let started = std::time::Instant::now();
    let hits = search(&anchor());
    let mut said = Vec::new();
    for &hit in &hits {
        let list = hit - ANCHOR_FIRST * 8;
        if !CHECKS.iter().all(|&(i, c)| read_pair(list + i * 8) == Some(pair(c))) {
            continue;
        }
        let changed: Vec<usize> = OFF.iter().filter(|&&(i, c)| swap_pair(list + i * 8, pair(c), pair(LASH))).map(|&(i, _)| i).collect();
        // Rule 2 within the piece around it: every {lipstick, hers} entry.
        let mut lipstick = 0;
        let start = list.saturating_sub(PIECE) & !7;
        let mut page = [0u8; 4096];
        for p in (start..list + PIECE).step_by(4096) {
            if !super::mem::bytes(p, &mut page) {
                continue;
            }
            for o in (0..4096 - 7).step_by(4) {
                if page[o..o + 8] == pair(LIPSTICK) && swap_pair(p + o, pair(LIPSTICK), pair(LASH)) {
                    lipstick += 1;
                }
            }
        }
        if !changed.is_empty() || lipstick > 0 {
            said.push(format!("list at {list:#x}: look 14 entries {changed:?} switched off, lipstick off in {lipstick} other place(s)"));
        }
    }
    let ms = started.elapsed().as_millis();
    if !said.is_empty() {
        Some(format!("Vicki's outfit data (pass {n}, {ms} ms, {} list(s) of hers in memory): {}", hits.len(), said.join("; ")))
    } else if n % 20 == 1 {
        Some(format!("Vicki's outfit data: pass {n}, {ms} ms, {} list(s) of hers in memory, nothing left to change", hits.len()))
    } else {
        None
    }
}

fn search(needle: &[u8]) -> Vec<usize> {
    let mut out = Vec::new();
    let Some(buf) = buffer() else { return out };
    let own = buf.as_ptr() as usize..buf.as_ptr() as usize + buf.len();
    for (base, end) in crate::mem::vmas(true) {
        if out.len() >= 32 {
            break;
        }
        if own.contains(&base) {
            continue;
        }
        let size = end - base;
        let mut off = 0;
        while off < size {
            let len = (size - off).min(CHUNK + needle.len()).min(buf.len());
            let at = base + off;
            if super::mem::bytes(at, &mut buf[..len]) {
                let mut i = 0;
                while let Some(p) = find(&buf[i..len], needle) {
                    out.push(at + i + p);
                    i += p + needle.len();
                }
            }
            off += CHUNK;
        }
    }
    out
}
