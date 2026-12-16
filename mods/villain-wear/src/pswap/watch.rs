//! RESEARCH (test 19, 2026-12-07 night): the game's own record of what each lead wears, read
//! and written to the log. Nothing here changes anything in the game.
//!
//! Found by reading the game's code (research\deep-look\leadstates.md, save.md, cover.md): a
//! registry with one record per lead (Lucia, Jason). A record has 31 named outfit slots, each
//! holding a composer state (a list of {component, variant} pairs) and two values; two "current
//! outfit" names; 23 gear slots; and more. A lead is dressed from the slot named BASE (body,
//! hair) and the current one (clothes). The game's scripts read and write it, the save stores it.
//!
//! What this module does: `tick` (once a second, on the game's every-frame thread) reads the
//! registry and writes what changed since the last look; `dump` (F6) writes all of it, with the
//! game's tables the cover rules use. Every read goes through `mem` (a read of our own process
//! that fails instead of faulting), so a pointer that went stale mid-read costs a line, not the
//! game.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};



use super::hook::{self, Patch, Regs};
use super::mem;

static BASE: AtomicUsize = AtomicUsize::new(0);

fn say(text: std::fmt::Arguments) {
    super::log(&text.to_string());
}

fn at(rva: usize) -> usize {
    BASE.load(Relaxed) + rva
}

/// The registry: a pointer to the records (sorted by key), their number (u16).
const RECORDS: usize = 0x078a_ba10;
const RECORDS_COUNT: usize = 0x078a_ba18;
const RECORD_SIZE: usize = 0x948;
/// The outfit names that exist: a pointer to 8-byte entries {name, flag byte}, their number (u16).
const NAMES: usize = 0x078a_ba60;
const NAMES_COUNT: usize = 0x078a_ba68;
/// The composer's states: their number, then records of 0x80 bytes.
const STATES_COUNT: usize = 0x078a_34d4;
const STATES: usize = 0x078a_34d8;
const STATE_SIZE: usize = 0x80;
/// The name of the slot that holds a lead's body-side pieces.
const BASE_NAME: u32 = 0x3db5_f65a;
/// The 23 gear slots of a record: 0x58 bytes each from `+0x68`.
const GEAR: usize = 0x68;
const GEAR_SIZE: usize = 0x58;
const GEAR_SLOTS: usize = 23;
/// The clothing manager's nine lists the cover rules use: {room, count, pointer} each.
const COVER_LISTS: usize = 0x0ab5_6888;
/// The slot table: a pointer to rows of 0x28 bytes (the slot's hash first, a flag byte at
/// `+0x20`), their number (u16).
const SLOT_ROWS: usize = 0x0ab5_67f8;
const SLOT_ROWS_COUNT: usize = 0x0ab5_6800;

const LUCIA: u32 = 0xd058_819f;
const JASON: u32 = 0x072b_3ff4;

type Pieces = Vec<(u32, u32)>;

fn words(address: usize, count: usize) -> Option<Vec<u32>> {
    if address < 0x1_0000 || count == 0 {
        return (count == 0).then(Vec::new);
    }
    let mut b = vec![0u8; count * 4];
    mem::bytes(address, &mut b).then(|| b.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect())
}

fn who(key: u32) -> String {
    match key {
        LUCIA => "Lucia".to_string(),
        JASON => "Jason".to_string(),
        other => format!("character {other:08x}"),
    }
}

fn shown(pieces: &[(u32, u32)]) -> String {
    pieces.iter().map(|(c, w)| format!("{c:08x}:{w:08x}")).collect::<Vec<_>>().join(" ")
}

/// One outfit slot of a lead, with the state it holds as it stands now.
#[derive(Clone, PartialEq, Default)]
struct Slot {
    name: u32,
    handle: u32,
    a: u32,
    b: u32,
    /// The state's kind byte (`+0x60`: 1 the game's, 6 a script's) and its marks at
    /// `+0x7a..+0x7e` (in use, open, composed, look made, being let go).
    kind: u8,
    marks: [u8; 5],
    /// `None`: the handle names no live state.
    pieces: Option<Pieces>,
}

#[derive(Clone, PartialEq, Default)]
struct Record {
    key: u32,
    current: [u32; 2],
    slots: Vec<Slot>,
    /// The gear slots that hold a component: (index, the slot's 22 words).
    gear: Vec<(usize, Vec<u32>)>,
    /// The words of the record outside the slots' header, the names and the gear: `+0x28..+0x68`
    /// and `+0x850..+0x948`.
    rest: Vec<u32>,
}

/// The state a handle names: (kind, marks, pieces), or `None` when there is none.
fn state(handle: u32) -> Option<(u8, [u8; 5], Pieces)> {
    let index = (handle & 0xffff) as usize;
    if index >= mem::u32(at(STATES_COUNT))? as usize {
        return None;
    }
    let w = words(at(STATES) + index * STATE_SIZE, STATE_SIZE / 4)?;
    if w[0x78 / 4] & 0xffff != handle >> 16 {
        return None;
    }
    let count = w[0x4c / 4] as usize;
    let pairs = (u64::from(w[0x50 / 4]) | u64::from(w[0x54 / 4]) << 32) as usize;
    let marks = [(w[0x78 / 4] >> 16) as u8, (w[0x78 / 4] >> 24) as u8, w[0x7c / 4] as u8, (w[0x7c / 4] >> 8) as u8, (w[0x7c / 4] >> 16) as u8];
    let pieces = if count == 0 {
        Vec::new()
    } else if count <= 255 {
        words(pairs, count * 2)?.chunks_exact(2).map(|p| (p[0], p[1])).collect()
    } else {
        return None;
    };
    Some((w[0x60 / 4] as u8, marks, pieces))
}

fn read() -> Vec<Record> {
    let mut out = Vec::new();
    let (Some(records), Some(count)) = (mem::u64(at(RECORDS)), mem::u32(at(RECORDS_COUNT))) else {
        return out;
    };
    let count = (count & 0xffff) as usize;
    if records < 0x1_0000 || count > 8 {
        return out;
    }
    for i in 0..count {
        let Some(w) = words(records as usize + i * RECORD_SIZE, RECORD_SIZE / 4) else { continue };
        let slots_at = (u64::from(w[0x10 / 4]) | u64::from(w[0x14 / 4]) << 32) as usize;
        let slots_count = (w[0x18 / 4] & 0xffff) as usize;
        let mut slots = Vec::new();
        if slots_count <= 64 {
            if let Some(s) = words(slots_at, slots_count * 4) {
                for e in s.chunks_exact(4) {
                    let mut slot = Slot { name: e[0], handle: e[1], a: e[2], b: e[3], ..Slot::default() };
                    if let Some((kind, marks, pieces)) = state(e[1]) {
                        slot.kind = kind;
                        slot.marks = marks;
                        slot.pieces = Some(pieces);
                    }
                    slots.push(slot);
                }
            }
        }
        let gear = (0..GEAR_SLOTS)
            .map(|n| (n, w[(GEAR + n * GEAR_SIZE) / 4..(GEAR + (n + 1) * GEAR_SIZE) / 4].to_vec()))
            // An empty slot is not all zero (the game sets a few words of it): its first word,
            // the component's hash, is.
            .filter(|(_, g)| g[0] != 0)
            .collect();
        let mut rest = w[0x28 / 4..0x68 / 4].to_vec();
        rest.extend(&w[0x850 / 4..]);
        out.push(Record { key: w[0], current: [w[0x20 / 4], w[0x24 / 4]], slots, gear, rest });
    }
    out
}

fn slot_label(record: &Record, slot: &Slot) -> &'static str {
    if slot.name == BASE_NAME {
        " (BASE)"
    } else if slot.name == record.current[0] && slot.name == record.current[1] {
        " (current)"
    } else if slot.name == record.current[0] {
        " (current 0)"
    } else if slot.name == record.current[1] {
        " (current 1)"
    } else {
        ""
    }
}

fn slot_line(record: &Record, slot: &Slot) -> String {
    match &slot.pieces {
        Some(p) => format!(
            "slot {:08x}{}: state {:#x} kind {} marks {:?}, A {:08x}, B {:08x}, {} pieces: {}",
            slot.name,
            slot_label(record, slot),
            slot.handle,
            slot.kind,
            slot.marks,
            slot.a,
            slot.b,
            p.len(),
            shown(p)
        ),
        None => format!("slot {:08x}{}: no state (handle {:#x}), A {:08x}, B {:08x}", slot.name, slot_label(record, slot), slot.handle, slot.a, slot.b),
    }
}

fn hex(words: &[u32]) -> String {
    words.iter().map(|w| format!("{w:08x}")).collect::<Vec<_>>().join(" ")
}

static LAST: Mutex<Vec<Record>> = Mutex::new(Vec::new());
static LOOKED: Mutex<Option<Instant>> = Mutex::new(None);
/// When a change of (key, what) was last written, and how many were left out since.
static SAID: Mutex<Vec<((u32, u32), Instant, u32)>> = Mutex::new(Vec::new());
static TABLES_SAID: AtomicBool = AtomicBool::new(false);
const EVERY: Duration = Duration::from_millis(1000);
const QUIET: Duration = Duration::from_millis(4000);

/// Whether a change of `what` in `key`'s record is to be written now; the number left out
/// since the last one written. A change is written at most once in `QUIET`.
fn due(key: u32, what: u32) -> Option<u32> {
    let mut said = SAID.lock().ok()?;
    let now = Instant::now();
    match said.iter_mut().find(|s| s.0 == (key, what)) {
        Some(s) if now.duration_since(s.1) < QUIET => {
            s.2 += 1;
            None
        }
        Some(s) => {
            let left_out = std::mem::take(&mut s.2);
            s.1 = now;
            Some(left_out)
        }
        None => {
            if said.len() < 512 {
                said.push(((key, what), now, 0));
            }
            Some(0)
        }
    }
}

/// The whole registry, written out.
fn write_all(why: &str, records: &[Record]) {
    say(format_args!("registry ({why}): {} records", records.len()));
    for r in records {
        say(format_args!("registry: {} (key {:08x}): current names {:08x} / {:08x}, {} slots", who(r.key), r.key, r.current[0], r.current[1], r.slots.len()));
        for s in &r.slots {
            say(format_args!("registry: {} {}", who(r.key), slot_line(r, s)));
        }
        for (n, g) in &r.gear {
            say(format_args!("registry: {} gear slot {n}: {}", who(r.key), hex(g)));
        }
        say(format_args!("registry: {} rest +0x28..+0x68: {}", who(r.key), hex(&r.rest[..16])));
        say(format_args!("registry: {} rest +0x850..+0x948: {}", who(r.key), hex(&r.rest[16..])));
    }
}

/// The game's tables the outfit code goes by, written once a run (and at every F6).
fn write_tables() {
    if let (Some(names), Some(count)) = (mem::u64(at(NAMES)), mem::u32(at(NAMES_COUNT))) {
        let count = ((count & 0xffff) as usize).min(64);
        if let Some(w) = words(names as usize, count * 2) {
            let text: Vec<String> = w.chunks_exact(2).map(|e| format!("{:08x}/{}", e[0], e[1] & 0xff)).collect();
            say(format_args!("registry: the {count} outfit names (name/flag): {}", text.join(" ")));
        }
    }
    for n in 0..9 {
        let Some(head) = words(at(COVER_LISTS) + n * 0x10, 4) else { continue };
        let count = (head[1] as usize).min(32);
        let list = (u64::from(head[2]) | u64::from(head[3]) << 32) as usize;
        if let Some(w) = words(list, count) {
            say(format_args!("registry: cover list {n} ({count}): {}", hex(&w)));
        }
    }
    if let (Some(rows), Some(count)) = (mem::u64(at(SLOT_ROWS)), mem::u32(at(SLOT_ROWS_COUNT))) {
        let count = ((count & 0xffff) as usize).min(400);
        let mut flagged = Vec::new();
        let mut plain = Vec::new();
        for i in 0..count {
            let Some(w) = words(rows as usize + i * 0x28, 0x28 / 4) else { break };
            if w[0x20 / 4] & 0xff != 0 { flagged.push(w[0]) } else { plain.push(w[0]) }
        }
        say(format_args!("registry: slot table, {count} rows; flagged ({}): {}", flagged.len(), hex(&flagged)));
        say(format_args!("registry: slot table, not flagged ({}): {}", plain.len(), hex(&plain)));
    }
}

/// F6: everything, now.
pub fn dump() {
    let records = read();
    write_tables();
    write_all("asked with F6", &records);
    if let Ok(mut last) = LAST.lock() {
        *last = records;
    }
    write_scripts();
    write_summary("asked with F6");
}

/// Once a second, on the game's every-frame thread: what changed in the registry since the
/// last look.
pub fn tick() {
    {
        let Ok(mut looked) = LOOKED.lock() else { return };
        let now = Instant::now();
        if looked.is_some_and(|t| now.duration_since(t) < EVERY) {
            return;
        }
        *looked = Some(now);
    }
    summary_tick();
    let records = read();
    let Ok(mut last) = LAST.lock() else { return };
    if records.is_empty() {
        if !last.is_empty() {
            say(format_args!("registry: gone (no records)"));
            last.clear();
        }
        return;
    }
    if last.len() != records.len() || last.iter().zip(&records).any(|(a, b)| a.key != b.key || a.slots.len() != b.slots.len()) {
        // At most once in the quiet time; held back, it stays a difference and is written later.
        if due(0, 0).is_none() {
            return;
        }
        if !TABLES_SAID.swap(true, Relaxed) {
            write_tables();
        }
        write_all("first sight, or its shape changed", &records);
        write_scripts();
        *last = records;
        return;
    }
    // What goes into `LAST`: the new state, but with the old part wherever a change was held
    // back, so that it stays a difference and is written once the quiet time is over.
    let mut keep = records.clone();
    for (i, (before, now)) in last.iter().zip(&records).enumerate() {
        if before == now {
            continue;
        }
        let name = who(now.key);
        if before.current != now.current {
            let due_now = due(now.key, 1);
            if due_now.is_none() {
                keep[i].current = before.current;
            }
            if let Some(left_out) = due_now {
                say(format_args!(
                    "registry: {name}: current names {:08x} / {:08x} -> {:08x} / {:08x} ({left_out} changes not written since the last line)",
                    before.current[0], before.current[1], now.current[0], now.current[1]
                ));
            }
        }
        for (j, n) in now.slots.iter().enumerate() {
            let Some(b) = before.slots.iter().find(|b| b.name == n.name) else { continue };
            if b == n {
                continue;
            }
            let Some(left_out) = due(now.key, n.name) else {
                keep[i].slots[j] = b.clone();
                continue;
            };
            let (old, new) = (b.pieces.clone().unwrap_or_default(), n.pieces.clone().unwrap_or_default());
            let added: Pieces = new.iter().filter(|p| !old.contains(p)).copied().collect();
            let removed: Pieces = old.iter().filter(|p| !new.contains(p)).copied().collect();
            say(format_args!(
                "registry: {name} changed ({left_out} changes not written since the last line): was state {:#x} A {:08x} B {:08x} with {} pieces; added [{}], removed [{}]; now {}",
                b.handle,
                b.a,
                b.b,
                old.len(),
                shown(&added),
                shown(&removed),
                slot_line(now, n)
            ));
        }
        if before.gear != now.gear {
            let due_now = due(now.key, 2);
            if due_now.is_none() {
                keep[i].gear = before.gear.clone();
            }
            if let Some(left_out) = due_now {
                say(format_args!("registry: {name}: gear slots changed ({left_out} changes not written since the last line):"));
                for (n, g) in &now.gear {
                    if before.gear.iter().find(|(m, _)| m == n).map(|(_, h)| h) != Some(g) {
                        say(format_args!("registry: {name} gear slot {n}: {}", hex(g)));
                    }
                }
                for (n, _) in &before.gear {
                    if !now.gear.iter().any(|(m, _)| m == n) {
                        say(format_args!("registry: {name} gear slot {n}: now empty"));
                    }
                }
            }
        }
        if before.rest != now.rest {
            let due_now = due(now.key, 3);
            if due_now.is_none() {
                keep[i].rest = before.rest.clone();
            }
            if let Some(left_out) = due_now {
                let changed: Vec<String> = before
                    .rest
                    .iter()
                    .zip(&now.rest)
                    .enumerate()
                    .filter(|(_, (a, b))| a != b)
                    .take(24)
                    .map(|(i, (a, b))| format!("+{:#x}: {a:08x} -> {b:08x}", if i < 16 { 0x28 + i * 4 } else { 0x850 + (i - 16) * 4 }))
                    .collect();
                say(format_args!("registry: {name}: other members changed ({left_out} changes not written since the last line): {}", changed.join(", ")));
            }
        }
    }
    *last = keep;
}

// ---------------------------------------------------------------------------------------------
// Which script is calling (research\deep-look\hooktable.md, section 5)
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Default)]
struct Script {
    /// The script thread object; 0 when no script runs on this thread (the game's own code).
    object: usize,
    /// The script's name hash, the program whose code is running (a script is linked from
    /// several) and the place in it, the script thread's id.
    name: u32,
    module: u32,
    pc: u32,
    thread: u32,
}

/// The thread's TLS array, as the game's own code reads it (`gs:[0x58]`).
fn tls_array() -> usize {
    let p: usize;
    // SAFETY: a read of this thread's own TEB field.
    unsafe { std::arch::asm!("mov {}, gs:[0x58]", out(reg) p, options(nostack, readonly, preserves_flags)) };
    p
}

static VTABLES_SAID: Mutex<Vec<u64>> = Mutex::new(Vec::new());

/// The script running on this thread now: the VM context stands in the game's TLS block (slot 0)
/// at `+0x1478` while the interpreter runs; its `+8` is the script thread object (name hash at
/// `+0x2b8`, id at `+0x348`), its `+0x48` the current call frame (`+0` the instruction being
/// run, `+8` the program whose code it is: hash at `+0x10`, code start at `+0xe8`).
fn script() -> Script {
    let none = Script::default();
    let Some(tls0) = mem::u64(tls_array()).filter(|t| *t >= 0x1_0000) else { return none };
    let Some(ctx) = mem::u64(tls0 as usize + 0x1478).filter(|c| *c >= 0x1_0000) else { return none };
    let Some(t) = mem::u64(ctx as usize + 8).filter(|t| *t >= 0x1_0000) else { return none };
    let t = t as usize;
    let Some(vtable) = mem::u64(t) else { return none };
    let base = BASE.load(Relaxed) as u64;
    if vtable < base || vtable >= base + 0x0b06_d000 {
        return none;
    }
    if let Ok(mut said) = VTABLES_SAID.lock() {
        if said.len() < 8 && !said.contains(&vtable) {
            said.push(vtable);
            say(format_args!("watch: a script thread object with the vtable game+{:#x} (expected game+0x6308290)", vtable - base));
        }
    }
    let mut s = Script { object: t, name: mem::u32(t + 0x2b8).unwrap_or(0), thread: mem::u32(t + 0x348).unwrap_or(0), ..none };
    if let Some(frame) = mem::u64(ctx as usize + 0x48).filter(|f| *f >= 0x1_0000) {
        if let (Some(ip), Some(program)) = (mem::u64(frame as usize), mem::u64(frame as usize + 8).filter(|p| *p >= 0x1_0000)) {
            s.module = mem::u32(program as usize + 0x10).unwrap_or(0);
            s.pc = mem::u64(program as usize + 0xe8).map_or(0, |start| ip.wrapping_sub(start) as u32);
        }
    }
    s
}

fn script_text(s: &Script) -> String {
    if s.object == 0 {
        "the game's own code".to_string()
    } else {
        format!("script {:08x} at {:08x}+{:#x} (thread {})", s.name, s.module, s.pc, s.thread)
    }
}

fn state_text(handle: u32) -> String {
    match state(handle) {
        Some((kind, marks, pieces)) => format!("state {handle:#x} (kind {kind}, marks {marks:?}) {} pieces: {}", pieces.len(), shown(&pieces)),
        None => format!("state {handle:#x}: none"),
    }
}

// ---------------------------------------------------------------------------------------------
// Counting, and what is written
// ---------------------------------------------------------------------------------------------

/// One kind of call: for a script's command (rva, script, module, pc), for a routine of the
/// game (0x1000 + its number here, the caller, two words of what it was asked).
type Key = (u32, u32, u32, u32);

struct Seen {
    key: Key,
    count: u64,
    written: u64,
    /// The count the last summary gave.
    summed: u64,
    last: Instant,
}

static SEEN: Mutex<Vec<Seen>> = Mutex::new(Vec::new());
static CHANGED: AtomicBool = AtomicBool::new(false);
/// The first calls of each kind are written in full; after that one in `AGAIN`.
const FULL: u64 = 4;
const AGAIN: Duration = Duration::from_millis(5000);

/// Counts a call of the kind `key`. `Some((its number, how many were not written since the
/// last one written))` when this one is to be written.
fn count_due(key: Key) -> Option<(u64, u64)> {
    let mut seen = SEEN.lock().ok()?;
    CHANGED.store(true, Relaxed);
    let now = Instant::now();
    if let Some(s) = seen.iter_mut().find(|s| s.key == key) {
        s.count += 1;
        if s.count <= FULL || now.duration_since(s.last) >= AGAIN {
            let left_out = s.count - 1 - s.written;
            s.written = s.count;
            s.last = now;
            return Some((s.count, left_out));
        }
        return None;
    }
    if seen.len() >= 4096 {
        return None;
    }
    seen.push(Seen { key, count: 1, written: 1, summed: 0, last: now });
    Some((1, 0))
}

// ---------------------------------------------------------------------------------------------
// The scripts' commands, at the interpreter
// ---------------------------------------------------------------------------------------------

/// The interpreter's "call a command": the instruction that loads the call block's address, and
/// the first position-independent one after the call. At both the interpreter's frame holds the
/// command's RVA at `+0x30`, the numbers of arguments and results at `+0x34` / `+0x35`, the
/// arguments' address at `+0xa8` and the results' at `+0xb0`.
const BEFORE_COMMAND: usize = 0x03de_7503;
const BEFORE_COMMAND_BYTES: [u8; 8] = [0x48, 0x8D, 0x8C, 0x24, 0xA8, 0x00, 0x00, 0x00];
const AFTER_COMMAND: usize = 0x03de_752a;
const AFTER_COMMAND_BYTES: [u8; 8] = [0x48, 0x8B, 0x84, 0x24, 0x90, 0x00, 0x00, 0x00];

/// The run of command functions the outfit commands lie in, in steps of 16 bytes.
const RANGE_FROM: u32 = 0x03e8_2440;
const RANGE_STEPS: usize = 0x1126;
#[allow(clippy::declare_interior_mutable_const)]
const ZERO32: AtomicU32 = AtomicU32::new(0);
#[allow(clippy::declare_interior_mutable_const)]
const ZERO8: AtomicU8 = AtomicU8::new(0);
/// Calls of every command of the run since the last summary.
static RANGE_COUNTS: [AtomicU32; RANGE_STEPS] = [ZERO32; RANGE_STEPS];
/// For a command of `COMMANDS`: its place there, plus one.
static KNOWN: [AtomicU8; RANGE_STEPS] = [ZERO8; RANGE_STEPS];

/// A command whose calls are written with arguments and result: its function, what it does,
/// the argument slots that hold a state's handle, whether the result is one, and the argument
/// slot that holds a script array (with `true`: an array of state handles).
struct Command {
    rva: u32,
    label: &'static str,
    states: &'static [u8],
    result_state: bool,
    array: Option<(u8, bool)>,
}

const fn command(rva: u32, label: &'static str, states: &'static [u8]) -> Command {
    Command { rva, label, states, result_state: false, array: None }
}

const COMMANDS: &[Command] = &[
    Command { result_state: true, ..command(0x03e8_f4a0, "new state", &[]) },
    command(0x03e8_ee50, "release state", &[]),
    command(0x03e8_2810, "add a piece (a1 = component, variant)", &[0]),
    command(0x03e8_2870, "add an item by name", &[0]),
    command(0x03e8_4630, "put an item on by the rules", &[0]),
    command(0x03e8_45b0, "put an item on by the rules, with cover suggested", &[0]),
    command(0x03e8_f0b0, "take a component out of a state", &[0]),
    command(0x03e9_3010, "change a piece's variant", &[0]),
    command(0x03e8_f230, "strip a state", &[0]),
    command(0x03e8_35f0, "fill a state from the ped (flagged slots)", &[2]),
    command(0x03e8_36b0, "fill a state from the ped (unflagged slots)", &[2]),
    command(0x03e8_3710, "fill a state from the ped (all)", &[2]),
    Command { array: Some((1, false)), ..command(0x03e8_5370, "a state's pieces to the script", &[0]) },
    command(0x03e8_40e0, "compose a state", &[0]),
    Command { array: Some((1, true)), ..command(0x03e8_41c0, "finish a state", &[0]) },
    Command { array: Some((1, true)), ..command(0x03e8_4140, "merge states", &[0]) },
    command(0x03e8_29c0, "dress the ped from a state", &[2]),
    command(0x03e8_2a30, "dress the ped in a look", &[]),
    command(0x03e8_54e0, "a state's look", &[0]),
    command(0x03e9_03e0, "a state's float", &[0]),
    command(0x03e8_f170, "does the state carry the tag", &[0]),
    command(0x03e8_f110, "does the state carry the tag (2)", &[0]),
    command(0x03e8_bf70, "does the ped wear the component (a2)", &[]),
    command(0x03e8_c1c0, "does the ped's outfit carry the tag", &[]),
    command(0x03e8_f1d0, "acts on one component of the ped", &[]),
    Command { array: Some((3, false)), ..command(0x03e8_fc80, "a list of hashes and the ped give a number", &[]) },
    command(0x03e8_3650, "STORE a state as the character's outfit (a0 character, a2 name)", &[1]),
    command(0x03e9_0780, "ADOPT a state as the character's outfit (a0 character, a2 name)", &[1]),
    Command { result_state: true, ..command(0x03e8_5a00, "the state of the character's outfit (a0 character, a1 name)", &[]) },
    command(0x03e8_48e0, "the character's current outfit name", &[]),
    command(0x03e8_7b60, "an outfit's value A, read", &[]),
    command(0x03e9_15e0, "an outfit's value A, set", &[]),
    command(0x03e8_7b00, "an outfit's value B, read", &[]),
    command(0x03e9_1590, "an outfit's value B, set", &[]),
    Command { result_state: true, ..command(0x03e8_5170, "a state from a preset in the data", &[]) },
    command(0x03e8_fb10, "a preset stored as the character's outfit", &[]),
    command(0x03e8_f280, "strip the BASE of the ped's character", &[]),
    command(0x03e8_ed30, "gear: put a component into a slot (a0 character, a1 component, a2 slot)", &[]),
    command(0x03e8_7d60, "gear: read a slot (a0 character, a1 slot)", &[]),
    command(0x03e8_e6b0, "gear: two slots", &[]),
    command(0x03e8_3310, "gear: one slot", &[]),
    command(0x03e8_3e70, "the record's byte +0x40", &[]),
    command(0x03e8_c230, "the record's pair +0x30", &[]),
    command(0x03e8_fda0, "set the character's current outfit name", &[]),
    command(0x03e8_3a50, "registry upkeep (0x27ca080)", &[]),
    command(0x03e8_3e10, "registry upkeep (0x27a3dc0)", &[]),
    command(0x03e8_3fa0, "registry upkeep (0x27c9b70)", &[]),
    command(0x03e8_4af0, "registry upkeep (0x27c5250)", &[]),
    command(0x03e8_6d40, "registry upkeep (0x27c9060)", &[]),
    command(0x03e8_6da0, "registry upkeep (0x27ca320)", &[]),
    command(0x03e8_6e00, "registry upkeep (0x27c8b10)", &[]),
    command(0x03e8_ef60, "registry upkeep (0x27ca3e0)", &[]),
    command(0x03e8_f8b0, "registry upkeep (0x27c96d0)", &[]),
    command(0x03e8_fa30, "registry upkeep (0x27c93d0)", &[]),
    command(0x03e8_fa80, "registry upkeep (0x27c96d0, 2)", &[]),
    command(0x03e9_0e90, "registry upkeep (0x27ca230)", &[]),
    command(0x03e9_0ee0, "registry upkeep (0x2771f40)", &[]),
    command(0x03e9_2970, "registry upkeep (0x27c8c00)", &[]),
    command(0x03e8_f9f0, "registry upkeep (0x3e8f9f0)", &[]),
    command(0x03e8_f500, "make a look (0x3e99700)", &[]),
    command(0x03e8_f570, "make a look for a ped (0x3e98f10)", &[]),
    command(0x03e8_f5e0, "make a look (0x3e98e80)", &[]),
    command(0x03e8_f640, "make a look for a ped (0x3e986c0)", &[]),
    command(0x03e8_f6b0, "make a look (0x3e97f80)", &[]),
    command(0x03e8_f720, "make the look of a named outfit definition", &[]),
    command(0x03e8_f780, "the look of a named outfit definition", &[]),
];

#[derive(Clone, Copy)]
struct Pending {
    rva: u32,
    known: u8,
    nargs: u8,
    nres: u8,
    args: [u64; 8],
    results_at: usize,
    /// The interpreter's stack pointer at the call (the same before and after it): tells this
    /// call from one made inside it on the same thread.
    sp: usize,
    /// The address of the script instruction that makes the call.
    ip: u64,
}

/// The address of the script instruction being run on this thread: the interpreter keeps it in
/// the current call frame (`+0x48` of the VM context, which stands at `+0x1478` of the game's
/// TLS block). 0 when it cannot be read.
fn script_ip() -> u64 {
    let read = |at: u64| mem::u64(at as usize).filter(|v| *v >= 0x1_0000);
    read(tls_array() as u64).and_then(|tls0| read(tls0 + 0x1478)).and_then(|ctx| read(ctx + 0x48)).and_then(|frame| mem::u64(frame as usize)).unwrap_or(0)
}

/// The script behind each place a command was called from, kept when its first line is written.
static SITES: Mutex<Vec<(u64, Script)>> = Mutex::new(Vec::new());

/// A command entered and not yet left, by the OS thread it runs on.
static PENDING: Mutex<Vec<(u32, Pending)>> = Mutex::new(Vec::new());
static PENDING_N: AtomicU32 = AtomicU32::new(0);

/// Before the interpreter calls a command. Runs for EVERY command of every script: all but the
/// commands of the outfit run leave at once.
unsafe extern "win64" fn command_called(regs: *mut Regs) {
    // SAFETY: the address of `ret` is the interpreter's stack pointer on this very thread; the
    // words read are its own frame's (see `BEFORE_COMMAND`).
    let sp = unsafe { std::ptr::addr_of!((*regs).ret) } as usize;
    let rva = unsafe { *((sp + 0x30) as *const u32) };
    let step = rva.wrapping_sub(RANGE_FROM) as usize >> 4;
    if step >= RANGE_STEPS || rva & 0xf != 0 {
        return;
    }
    RANGE_COUNTS[step].fetch_add(1, Relaxed);
    let known = KNOWN[step].load(Relaxed);
    if known == 0 {
        return;
    }
    // SAFETY: as above.
    let (nargs, nres, args_at, results_at) =
        unsafe { (*((sp + 0x34) as *const u8), *((sp + 0x35) as *const u8), *((sp + 0xa8) as *const usize), *((sp + 0xb0) as *const usize)) };
    let mut args = [0u64; 8];
    if args_at >= 0x1_0000 {
        for (i, a) in args.iter_mut().enumerate().take(nargs.min(8) as usize) {
            // SAFETY: the argument slots the interpreter is about to hand to the command, on
            // this thread's own script stack.
            *a = unsafe { *((args_at + i * 8) as *const u64) };
        }
    }
    let p = Pending { rva, known: known - 1, nargs, nres, args, results_at, sp, ip: script_ip() };
    let me = crate::mem::current_tid();
    if let Ok(mut pending) = PENDING.lock() {
        // This thread's entries at or below this stack pointer never came back: dropped. One
        // above it is a command this call is made inside of, and stays.
        pending.retain(|(t, q)| *t != me || q.sp > sp);
        if pending.len() < 64 {
            pending.push((me, p));
        }
        PENDING_N.store(pending.len() as u32, Relaxed);
    }
}

/// After the command: the one this thread entered is written with its result.
unsafe extern "win64" fn command_returned(regs: *mut Regs) {
    if PENDING_N.load(Relaxed) == 0 {
        return;
    }
    // SAFETY: the address of `ret` is the interpreter's stack pointer here.
    let sp = unsafe { std::ptr::addr_of!((*regs).ret) } as usize;
    let me = crate::mem::current_tid();
    let p = {
        let Ok(mut pending) = PENDING.lock() else { return };
        let Some(i) = pending.iter().position(|(t, q)| *t == me && q.sp == sp) else { return };
        let p = pending.swap_remove(i).1;
        PENDING_N.store(pending.len() as u32, Relaxed);
        p
    };
    command_done(&p);
}

/// A script array handed to a command: the count at `+8`, the element size at `+0x10`, the
/// elements from `+0x28`. Returned: (count, element size, the elements' words, 64 at most).
fn script_array(at: usize) -> Option<(u32, u32, Vec<u32>)> {
    let (count, size) = (mem::u32(at + 8)?, mem::u32(at + 0x10)?);
    let words_n = ((count as usize).saturating_mul(size as usize) / 4).min(64);
    Some((count, size, words(at + 0x28, words_n)?))
}

static SCANNED: Mutex<Vec<(u32, u32)>> = Mutex::new(Vec::new());

fn command_done(p: &Pending) {
    let c = &COMMANDS[p.known as usize];
    let Some((n, left_out)) = count_due((p.rva, p.ip as u32, (p.ip >> 32) as u32, 0)) else { return };
    let script = script();
    if let Ok(mut sites) = SITES.lock() {
        if sites.len() < 4096 && !sites.iter().any(|s| s.0 == p.ip) {
            sites.push((p.ip, script));
        }
    }
    let args: Vec<String> = p.args.iter().take(p.nargs.min(8) as usize).map(|a| format!("{a:x}")).collect();
    let results: Vec<u64> = (0..p.nres.min(4) as usize).map(|i| mem::u64(p.results_at + i * 8).unwrap_or(0)).collect();
    let mut more = String::new();
    for slot in c.states {
        more += &format!("; a{slot}: {}", state_text(p.args[*slot as usize] as u32));
    }
    if c.result_state {
        if let Some(r) = results.first() {
            more += &format!("; result: {}", state_text(*r as u32));
        }
    }
    if let Some((slot, handles)) = c.array {
        match script_array(p.args[slot as usize] as usize) {
            Some((count, size, w)) => {
                more += &format!("; a{slot}: an array of {count} elements of {size} bytes: {}", hex(&w));
                if handles && size >= 4 {
                    for h in w.chunks(size as usize / 4).take(count.min(6) as usize) {
                        more += &format!("; in it: {}", state_text(h[0]));
                    }
                }
            }
            None => more += &format!("; a{slot}: an array that could not be read"),
        }
    }
    say(format_args!(
        "watch: {} calls {:#x} \"{}\", call {n} of this place ({left_out} not written since the last line): args [{}] -> [{}]{more}",
        script_text(&script),
        p.rva,
        c.label,
        args.join(", "),
        results.iter().map(|r| format!("{r:x}")).collect::<Vec<_>>().join(", ")
    ));
    // The first time a script adds a given component by value: is the component's hash in the
    // script's own data? (The open question: where "the lead must wear this piece" is kept.)
    if p.rva == 0x03e8_2810 && script.object != 0 {
        let component = p.args[1] as u32;
        let first = SCANNED.lock().is_ok_and(|mut s| {
            let new = s.len() < 48 && !s.contains(&(script.name, component));
            if new {
                s.push((script.name, component));
            }
            new
        });
        if first {
            scan_script_data(&script, component);
        }
    }
}

/// Where `word` stands in the readable bytes from `start` on, `most` bytes at most (it stops at
/// the first unreadable stretch): offsets from `start`.
fn find_word(start: usize, most: usize, word: u32) -> Vec<usize> {
    let mut hits = Vec::new();
    let mut buffer = vec![0u8; 0x1000];
    let mut off = 0;
    while off < most && hits.len() < 16 {
        let n = (most - off).min(buffer.len() - (start + off) % 0x1000);
        if !mem::bytes(start + off, &mut buffer[..n]) {
            break;
        }
        for (i, w) in buffer[..n].chunks_exact(4).enumerate() {
            if u32::from_le_bytes([w[0], w[1], w[2], w[3]]) == word {
                hits.push(off + i * 4);
            }
        }
        off += n;
    }
    hits
}

/// Looks for a component's hash in the calling script's own data block (`+0x2c0` of its thread
/// object, the size at `+0x118` of its program) and in the variable blocks of the programs it
/// is linked with (`+0x144` count, `+0x148` entries of 24 bytes: the program, its key at
/// `+0x10`; a program's block starts at its `+0x158`; the size is not known, 1 MiB is tried).
fn scan_script_data(s: &Script, component: u32) {
    let t = s.object;
    let (Some(block), Some(program)) = (mem::u64(t + 0x2c0), mem::u64(t + 0x270)) else { return };
    let size = mem::u32(program as usize + 0x118).unwrap_or(0) as usize;
    let around = |at: usize| words(at.saturating_sub(16) & !7, 12).map(|w| hex(&w)).unwrap_or_default();
    if block >= 0x1_0000 && size > 0 && size <= 8 << 20 {
        let hits = find_word(block as usize, size, component);
        say(format_args!(
            "watch: script {:08x}'s own data ({size:#x} bytes): {component:08x} stands at {} places{}",
            s.name,
            hits.len(),
            hits.iter().take(4).map(|h| format!("; +{h:#x}: {}", around(block as usize + h))).collect::<String>()
        ));
    } else {
        say(format_args!("watch: script {:08x}'s own data could not be found (block {block:#x}, {size:#x} bytes)", s.name));
    }
    let count = (mem::u32(program as usize + 0x144).unwrap_or(0) as usize).min(16);
    let Some(table) = mem::u64(program as usize + 0x148).filter(|t| *t >= 0x1_0000) else { return };
    for i in 0..count {
        let Some(linked) = mem::u64(table as usize + i * 24).filter(|p| *p >= 0x1_0000) else { continue };
        let Some(vars) = mem::u64(linked as usize + 0x158).filter(|v| *v >= 0x1_0000) else { continue };
        let hits = find_word(vars as usize, 1 << 18, component);
        if !hits.is_empty() {
            say(format_args!(
                "watch: script {:08x}: in the variables of its linked program {:08x} (within 256 KiB of their start; it may run past their end): {component:08x} stands at {} places{}",
                s.name,
                mem::u32(linked as usize + 0x10).unwrap_or(0),
                hits.len(),
                hits.iter().take(4).map(|h| format!("; +{h:#x}: {}", around(vars as usize + h))).collect::<String>()
            ));
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The game's own routines that read or write the registry (research\deep-look\hooktable.md)
// ---------------------------------------------------------------------------------------------

/// (function, its first bytes, what it is). The number of each is its place here.
const ROUTINES: [(usize, &[u8], &str); 16] = [
    (0x027c_4bb0, &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x28], "STORE"),
    (0x027c_4960, &[0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x30], "ADOPT"),
    (0x0277_1980, &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x81, 0xEC, 0xC8, 0x00, 0x00, 0x00], "set current name"),
    (0x0277_2770, &[0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x81, 0xEC, 0xA8, 0x00, 0x00, 0x00], "cover rules"),
    (0x0277_2240, &[0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x81, 0xEC, 0xB0, 0x00, 0x00, 0x00], "dress a lead from BASE and a named outfit"),
    (0x0277_18b0, &[0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x81, 0xEC, 0x88, 0x00, 0x00, 0x00], "dress a lead by outfit name"),
    (0x02f7_be60, &[0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x38], "single-item mirror"),
    (0x027c_55f0, &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x38], "ownership check"),
    (0x027c_b3e0, &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x81, 0xEC, 0x88, 0x00, 0x00, 0x00], "gear: put"),
    (0x027c_b920, &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x81, 0xEC, 0x30, 0x01, 0x00, 0x00], "gear: two slots"),
    (0x027c_bfe0, &[0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x81, 0xEC, 0x30, 0x01, 0x00, 0x00], "gear: one slot"),
    (0x0288_51c0, &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x81, 0xEC, 0xC8, 0x01, 0x00, 0x00], "the save's outfits are read back"),
    (0x027c_60b0, &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x38], "dress everybody after a load"),
    (0x01c3_6490, &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x81, 0xEC, 0x88, 0x0A, 0x00, 0x00], "the registry is set up"),
    (0x01ad_8e10, &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x81, 0xEC, 0x78, 0x01, 0x00, 0x00], "fill a state from a ped"),
    (0x027c_b890, &[0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x20], "gear: read"),
];

fn pair_text(at: u64) -> String {
    if at < 0x1_0000 {
        return "none".to_string();
    }
    match words(at as usize, 2) {
        Some(w) => format!("{:08x}:{:08x}", w[0], w[1]),
        None => "unreadable".to_string(),
    }
}

/// At the first instruction of routine `id` of `ROUTINES`: who asks, and what.
fn routine_entered(id: usize, regs: &Regs) {
    let sp = std::ptr::addr_of!(regs.ret) as usize;
    let slot = |k: usize| mem::u64(sp + k * 8).unwrap_or(0);
    let (rcx, rdx, r8, r9) = (regs.rcx, regs.rdx, regs.r8, regs.r9);
    if id == 14 {
        // Test 20: the fix acts at this routine's way out and needs what it was asked.
        super::wears::fill_entered(rcx, rdx as u32, r8 as u8);
    }
    let caller = regs.ret.wrapping_sub(BASE.load(Relaxed) as u64) as u32;
    // What makes two calls of a routine the same kind, besides the caller.
    let (a, b) = match id {
        0 | 1 => (rcx as u32, r8 as u32),
        2 => (rcx as u32, rdx as u32),
        3 => (mem::u32(r8 as usize).unwrap_or(0), slot(6) as u32),
        4 => (rdx as u32, r8 as u32),
        5 => (rcx as u32, rdx as u32),
        6 => (r8 as u32, rdx as u32 & 0xff),
        8 => (rdx as u32, r8 as u32),
        9 | 10 | 15 => (rcx as u32, rdx as u32),
        14 => (r8 as u32 & 0xff, 0),
        _ => (0, 0),
    };
    let Some((n, left_out)) = count_due((0x1000 + id as u32, caller, a, b)) else { return };
    let what = match id {
        0 | 1 => format!("{}'s outfit {:08x} from {}", who(rcx as u32), r8 as u32, state_text(rdx as u32)),
        2 => format!("{}: name {:08x}, which {}, reason {:#x}", who(rcx as u32), rdx as u32, r8 as u32, r9 as u32),
        3 => format!(
            "on {} for the ped {rdx:#x}: piece {}, chest {}, lower {}, flags {:#x}",
            state_text(rcx as u32),
            pair_text(r8),
            pair_text(r9),
            pair_text(slot(5)),
            slot(6) as u32
        ),
        4 => format!("{}: outfit {:08x} into the new state {:#x}, strip head gear {}", who(rdx as u32), r8 as u32, rcx as u32, slot(6) as u8),
        5 => format!("{}: outfit {:08x}, flags {} {}", who(rcx as u32), rdx as u32, r8 as u8, r9 as u8),
        6 => format!("model handle {:#x}, add {}, piece {:08x}:{:08x}, tag {:08x}", rcx as u32, rdx as u8, r8 as u32, r9 as u32, slot(5) as u32),
        7 => format!("asked with {:#x}", rcx as u32),
        8 => format!("{}: component {:08x} into slot {}", who(rcx as u32), rdx as u32, r8 as u32),
        9 => format!("{}: slots {} and {}", who(rcx as u32), rdx as u32, r8 as u32),
        10 | 15 => format!("{}: slot {}", who(rcx as u32), rdx as u32),
        11 => format!("the save block at {rcx:#x}: {} characters", mem::u32(rcx as usize + 0x18).unwrap_or(0) & 0xffff),
        12 => format!("flags {} {} {}", rcx as u8, rdx as u32, r8 as u8),
        14 => format!("the ped {rcx:#x} into state {:#x}, mode {}", rdx as u32, r8 as u8),
        _ => String::new(),
    };
    say(format_args!(
        "watch: {} (game+{:#x}) is entered from game+{caller:#x} by {}, call {n} of this kind ({left_out} not written since the last line): {what}",
        ROUTINES[id].2,
        ROUTINES[id].0,
        script_text(&script())
    ));
}

macro_rules! routine_hooks {
    ($($name:ident = $id:expr),* $(,)?) => {
        $(unsafe extern "win64" fn $name(regs: *mut Regs) {
            // SAFETY: the thunk's saved registers.
            routine_entered($id, unsafe { &*regs });
        })*
        const ROUTINE_HOOKS: [hook::Before; 16] = [$($name),*];
    };
}

routine_hooks!(r0 = 0, r1 = 1, r2 = 2, r3 = 3, r4 = 4, r5 = 5, r6 = 6, r7 = 7, r8 = 8, r9 = 9, r10 = 10, r11 = 11, r12 = 12, r13 = 13, r14 = 14, r15 = 15);

// ---------------------------------------------------------------------------------------------
// Summaries
// ---------------------------------------------------------------------------------------------

/// The pool of script threads: a pointer to pointers, their number (u16). Of each: the name
/// hash at `+0x2b8`, the id at `+0x348`, the state byte at `+0x344` (7: gone).
const SCRIPT_THREADS: usize = 0x09df_7858;
const SCRIPT_THREADS_COUNT: usize = 0x09df_7860;

fn write_scripts() {
    let (Some(pool), Some(count)) = (mem::u64(at(SCRIPT_THREADS)), mem::u32(at(SCRIPT_THREADS_COUNT))) else { return };
    let count = ((count & 0xffff) as usize).min(1024);
    let Some(pointers) = words(pool as usize, count * 2) else { return };
    let mut alive = Vec::new();
    for p in pointers.chunks_exact(2) {
        let t = (u64::from(p[0]) | u64::from(p[1]) << 32) as usize;
        if t < 0x1_0000 {
            continue;
        }
        let (Some(name), Some(id), Some(st)) = (mem::u32(t + 0x2b8), mem::u32(t + 0x348), mem::u8(t + 0x344)) else { continue };
        if st != 7 && name != 0 {
            alive.push(format!("{name:08x}/{id}/{st}"));
        }
    }
    say(format_args!("watch: script threads in the pool of {count}, alive {} (name/id/state): {}", alive.len(), alive.join(" ")));
}

/// The counts so far: every kind of call seen, and every command of the outfit run that was
/// called since the last summary.
fn write_summary(why: &str) {
    let mut lines = Vec::new();
    let sites: Vec<(u64, Script)> = SITES.lock().map(|s| s.clone()).unwrap_or_default();
    let mut kinds = 0;
    if let Ok(mut seen) = SEEN.lock() {
        kinds = seen.len();
        for s in seen.iter_mut().filter(|s| s.count != s.summed) {
            s.summed = s.count;
            let (what, k) = (s.key.0, s.key);
            if what >= 0x1000 && what < 0x1000 + ROUTINES.len() as u32 {
                lines.push(format!("{} from game+{:#x} ({:08x}, {:08x}) x{}", ROUTINES[(what - 0x1000) as usize].2, k.1, k.2, k.3, s.count));
            } else {
                let label = COMMANDS.iter().find(|c| c.rva == what).map_or("?", |c| c.label);
                let ip = u64::from(k.1) | u64::from(k.2) << 32;
                let from = sites.iter().find(|s| s.0 == ip).map_or_else(|| format!("a script at {ip:#x}"), |s| script_text(&s.1));
                lines.push(format!("{from}: {what:#x} \"{label}\" x{}", s.count));
            }
        }
    }
    say(format_args!("watch: summary ({why}): {kinds} kinds of calls so far, {} of them with new calls", lines.len()));
    for chunk in lines.chunks(8) {
        say(format_args!("watch: summary: {}", chunk.join(" | ")));
    }
    let mut range = Vec::new();
    for (i, c) in RANGE_COUNTS.iter().enumerate() {
        let n = c.swap(0, Relaxed);
        if n != 0 {
            range.push(format!("{:#x}{}x{n}", RANGE_FROM as usize + i * 16, if KNOWN[i].load(Relaxed) != 0 { "" } else { "?" }));
        }
    }
    for chunk in range.chunks(24) {
        say(format_args!("watch: commands of the outfit run called since the last summary (? = not one of the known ones): {}", chunk.join(" ")));
    }
}

static SUMMED: Mutex<Option<Instant>> = Mutex::new(None);
const SUMMARY_EVERY: Duration = Duration::from_secs(30);

/// From `tick`: a summary every half minute in which something was called.
fn summary_tick() {
    let Ok(mut summed) = SUMMED.lock() else { return };
    let now = Instant::now();
    if summed.is_some_and(|t| now.duration_since(t) < SUMMARY_EVERY) {
        return;
    }
    *summed = Some(now);
    drop(summed);
    if CHANGED.swap(false, Relaxed) {
        write_summary("every half minute");
    }
}

/// Sets the watch up: the game's base address for the reads, and the hooks (each left out, with
/// a line, when the game's bytes are not the ones expected).
pub fn install(base: usize, patches: &mut Vec<Patch>) {
    BASE.store(base, Relaxed);
    for (i, c) in COMMANDS.iter().enumerate() {
        let step = c.rva.wrapping_sub(RANGE_FROM) as usize >> 4;
        if step < RANGE_STEPS && c.rva & 0xf == 0 && i < 255 {
            KNOWN[step].store(i as u8 + 1, Relaxed);
        } else {
            say(format_args!("watch: the command {:#x} lies outside the run and is not watched", c.rva));
        }
    }
    let mut placed = 0;
    for (i, (rva, prologue, what)) in ROUTINES.iter().enumerate() {
        match hook::hook_entry(base + rva, prologue, ROUTINE_HOOKS[i], what) {
            Ok(patch) => {
                patches.push(patch);
                placed += 1;
            }
            Err(why) => say(format_args!("watch: no hook on \"{what}\": {why}")),
        }
    }
    // Both or neither: the second only reads what the first left for it.
    match (
        hook::hook_mid(base + BEFORE_COMMAND, &BEFORE_COMMAND_BYTES, command_called, "watch: before a script's command"),
        hook::hook_mid(base + AFTER_COMMAND, &AFTER_COMMAND_BYTES, command_returned, "watch: after a script's command"),
    ) {
        (Ok(before), Ok(after)) => {
            patches.push(before);
            patches.push(after);
            say(format_args!("watch: {placed} of {} routines and the scripts' commands ({} known) are watched", ROUTINES.len(), COMMANDS.len()));
        }
        (before, after) => say(format_args!(
            "watch: {placed} of {} routines are watched; the scripts' commands are not: {} {}",
            ROUTINES.len(),
            before.err().unwrap_or_default(),
            after.err().unwrap_or_default()
        )),
    }
}
