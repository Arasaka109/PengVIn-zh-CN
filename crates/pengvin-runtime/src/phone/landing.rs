//! Which tile the title puts the focus on once the grid's view was built anew. Its view asks for the
//! grid's first tile then: the answer becomes the one wanted, and the arrows go on from there. The
//! title 1.0.2.1 only; without it the focus lands on the first tile.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use super::now_ms;
use super::title::{Title, read, write};

/// Picks the tile of a panel that takes the focus.
pub(super) const PICK: usize = 0x232_F000;
const PICK_BYTES: [u8; 15] = [
    0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x40, 0x89, 0xCD, 0x4C, 0x89, 0xC1,
];
/// Where a view built anew has a tile picked and gives it the focus, and what the pick returns to.
const RESET: usize = 0x57C_EFA7;
const RESET_BYTES: [u8; 49] = [
    0x88, 0x5C, 0x24, 0x28, 0xC7, 0x44, 0x24, 0x20, 0, 0, 0, 0, 0x4D, 0x89, 0xE0, 0xE8, 0x45, 0,
    0xB6, 0xFC, 0x41, 0x8B, 0x44, 0x24, 0x0C, 0x45, 0x8B, 0x4C, 0x24, 0x08, 0x4D, 0x8B, 0x04, 0x24,
    0x4C, 0x89, 0xF9, 0x4C, 0x89, 0xF2, 0x89, 0x44, 0x24, 0x20, 0xE8, 0x08, 0xC7, 0xB3, 0xFC,
];
pub(super) const RESET_PICKED: usize = 0x57C_EFBB;
/// The class of the panel the phone's tiles are in.
pub(super) const GRID_PANEL: usize = 0x631_B7F0;

/// A tile's panel, and a panel's tiles.
pub(super) const TILE_PANEL: u64 = 0x70;
pub(super) const PANEL_COUNT: u64 = 0x16C;
pub(super) const PANEL_TILES: u64 = 0x170;

/// How long a grid built anew may take to ask: it does within a few frames.
const WAIT: u64 = 1000;
/// How long it may ask again, for as long as it is not all built.
const AGAIN: u64 = 150;

static BASE: AtomicUsize = AtomicUsize::new(0);
static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
/// The place wanted and how many tiles there are, above [`SET`]; 0 while none is.
static WANTED: AtomicU64 = AtomicU64::new(0);
static UNTIL: AtomicU64 = AtomicU64::new(0);
static LANDED: AtomicBool = AtomicBool::new(false);
const SET: u64 = 1 << 63;

/// What the pick answers.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Pick {
    pub tile: u64,
    pub index: i32,
    pub index_b: i32,
    pub position: i32,
    pub position_b: i32,
}

/// Hooks the title's pick; before the title starts, and after the mods have: a hook of theirs in front
/// of this one would be who asks.
pub(super) fn install(base: usize) -> Result<(), String> {
    (Title { base }).known(&[("focus reset", RESET, &RESET_BYTES)])?;
    BASE.store(base, Ordering::Release);
    let entry = entry as *const () as usize;
    crate::mods::chain_builtin_detour(base + PICK, &PICK_BYTES, entry, &ORIGINAL)
}

/// Has the hook go on to `original` in the title of a test's own at `base`.
#[cfg(test)]
pub(super) fn pretend(base: usize, original: usize) {
    BASE.store(base, Ordering::Release);
    ORIGINAL.store(original, Ordering::Release);
}

/// Whether the focus can be put on any tile.
pub(super) fn ready() -> bool {
    ORIGINAL.load(Ordering::Acquire) != 0
}

/// The grid is about to be built anew with `count` tiles: the focus goes to the one at `slot`.
pub(super) fn want(slot: usize, count: usize) {
    LANDED.store(false, Ordering::Relaxed);
    UNTIL.store(now_ms() + WAIT, Ordering::Relaxed);
    WANTED.store(SET | (count as u64) << 16 | slot as u64, Ordering::Release);
}

/// Whether the focus went to the tile wanted last.
pub(super) fn landed() -> bool {
    LANDED.load(Ordering::Acquire)
}

/// The pick's place in the title: tells [`picked`] who asks. With no tile wanted it leaves the call to
/// the hooks behind it as the title made it: they can tell who asks too.
#[unsafe(naked)]
unsafe extern "win64" fn entry() {
    core::arch::naked_asm!(
        "cmp qword ptr [rip + {wanted}], 0",
        "jne 2f",
        "jmp qword ptr [rip + {original}]",
        "2:",
        "sub rsp, 0x48",
        "mov rax, [rsp + 0x70]",
        "mov [rsp + 0x20], rax",
        "mov rax, [rsp + 0x78]",
        "mov [rsp + 0x28], rax",
        "mov rax, [rsp + 0x48]",
        "mov [rsp + 0x30], rax",
        "call {picked}",
        "add rsp, 0x48",
        "ret",
        wanted = sym WANTED,
        original = sym ORIGINAL,
        picked = sym picked,
    )
}

/// The title asks for the tile of `panel` that takes the focus, from `from`; the answer is in `out`.
pub(super) unsafe extern "win64" fn picked(
    skip: u32,
    option: u32,
    out: *mut Pick,
    panel: usize,
    mode: u32,
    flag: u8,
    from: usize,
) -> usize {
    // SAFETY: the title's own function, as the chain left it.
    let original: extern "win64" fn(u32, u32, *mut Pick, usize, u32, u8) -> usize =
        unsafe { std::mem::transmute(ORIGINAL.load(Ordering::Acquire)) };
    let answer = original(skip, option, out, panel, mode, flag);
    let wanted = WANTED.load(Ordering::Acquire);
    if wanted != 0 && from == BASE.load(Ordering::Acquire) + RESET_PICKED {
        land(out as u64, wanted, now_ms());
    }
    answer
}

/// Makes the pick at `out` the tile `wanted`, when it is the first of the phone's grid.
fn land(out: u64, wanted: u64, now: u64) -> Option<()> {
    let (slot, count) = (wanted & 0xFFFF, wanted >> 16 & 0xFFFF);
    if now > UNTIL.load(Ordering::Relaxed) {
        let _ = WANTED.compare_exchange(wanted, 0, Ordering::AcqRel, Ordering::Relaxed);
        return None;
    }
    let pick = read::<Pick>(out)?;
    let first = pick.tile != 0 && (pick.index, pick.position, pick.position_b) == (0, 0, -1);
    let panel = read::<u64>(pick.tile + TILE_PANEL).filter(|&p| first && p != 0)?;
    let class = (BASE.load(Ordering::Acquire) + GRID_PANEL) as u64;
    let grid = read::<u64>(panel)? == class && read::<u32>(panel + PANEL_COUNT)? as u64 == count;
    let tiles = read::<u64>(panel + PANEL_TILES).filter(|&t| grid && t != 0)?;
    let tile = read::<u64>(tiles + slot * 8).filter(|&t| t != 0 && slot < count)?;
    if read::<u64>(tiles)? != pick.tile || read::<u64>(tile + TILE_PANEL)? != panel {
        return None;
    }
    let landed = Pick {
        tile,
        index: slot as i32,
        position: slot as i32,
        ..pick
    };
    if !write(out, landed) {
        return None;
    }
    UNTIL.fetch_min(now + AGAIN, Ordering::Relaxed);
    LANDED.store(true, Ordering::Release);
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    extern "win64" fn first(_: u32, _: u32, out: *mut Pick, panel: usize, _: u32, _: u8) -> usize {
        let tiles = read::<u64>(panel as u64 + PANEL_TILES).unwrap();
        let pick = Pick {
            tile: read(tiles).unwrap(),
            index: 0,
            index_b: -1,
            position: 0,
            position_b: -1,
        };
        // SAFETY: the caller's.
        unsafe { out.write(pick) };
        0x51
    }

    /// A panel of class `class` with `count` tiles.
    fn panel(class: u64, count: usize) -> (u64, Vec<u64>) {
        let object = |words: usize| Box::leak(vec![0u64; words].into_boxed_slice()).as_ptr() as u64;
        let (panel, array) = (object(64), object(count + 1));
        let tiles: Vec<u64> = (0..count).map(|_| object(32)).collect();
        assert!(write(panel, class) && write(panel + PANEL_COUNT, count as u32));
        assert!(write(panel + PANEL_TILES, array));
        for (at, &tile) in tiles.iter().enumerate() {
            assert!(write(array + at as u64 * 8, tile) && write(tile + TILE_PANEL, panel));
        }
        (panel, tiles)
    }

    /// Answers who called it.
    #[unsafe(naked)]
    unsafe extern "win64" fn who() -> usize {
        core::arch::naked_asm!("mov rax, [rsp]", "ret")
    }

    #[inline(never)]
    fn ask(pick: usize) -> usize {
        type Asked = unsafe extern "win64" fn(u32, u32, usize, usize, u32, u32) -> usize;
        // SAFETY: `who`, or `entry` that goes on to it; neither reads what it is given.
        unsafe { std::mem::transmute::<usize, Asked>(pick)(0, 0, 0, 0, 0, 0) }
    }

    #[test]
    fn hooks_behind_see_who_asks_while_no_tile_is_wanted() {
        let _one = super::super::tests::alone();
        let was = [&BASE, &ORIGINAL].map(|a| a.load(Ordering::Acquire));
        let (who, entry) = (who as *const () as usize, entry as *const () as usize);
        pretend(0x10_0000, who);
        WANTED.store(0, Ordering::Release);
        assert_eq!(ask(entry), ask(who));
        want(1, 2);
        assert_ne!(ask(entry), ask(who));
        WANTED.store(0, Ordering::Release);
        BASE.store(was[0], Ordering::Release);
        ORIGINAL.store(was[1], Ordering::Release);
    }

    #[test]
    fn the_focus_lands_on_the_tile_wanted() {
        let _one = super::super::tests::alone();
        let was = [&BASE, &ORIGINAL].map(|a| a.load(Ordering::Acquire));
        const TITLE: usize = 0x10_0000;
        pretend(TITLE, first as *const () as usize);
        let (reset, class) = (TITLE + RESET_PICKED, (TITLE + GRID_PANEL) as u64);
        // Who asks, the panel's class and tiles, the tile wanted of how many; the one picked.
        let cases = [
            ("the grid", reset, class, 6, (5, 6), 5),
            ("the first", reset, class, 6, (0, 6), 0),
            ("asked from elsewhere", reset + 1, class, 6, (5, 6), 0),
            ("another panel", reset, class + 8, 6, (5, 6), 0),
            ("not all tiles there yet", reset, class, 3, (2, 6), 0),
            ("no such tile", reset, class, 6, (6, 6), 0),
        ];
        for (name, from, class, count, (slot, of), want_slot) in cases {
            let (panel, tiles) = panel(class, count);
            want(slot, of);
            // It may ask more than once.
            for _ in 0..2 {
                let mut out = Pick::default();
                // SAFETY: `first` and `out` are the test's own.
                let answer = unsafe { picked(0, 0, &mut out, panel as usize, 0, 0, from) };
                assert_eq!(answer, 0x51, "{name}");
                assert_eq!((out.index_b, out.position_b), (-1, -1), "{name}");
                assert_eq!((out.index, out.position), (want_slot, want_slot), "{name}");
                assert_eq!(out.tile, tiles[want_slot as usize], "{name}");
            }
            assert_eq!(landed(), slot == want_slot as usize, "{name}");
        }
        // Not for ever: the title may build the grid anew itself.
        let (panel, _) = panel(class, 6);
        let lands = |now| {
            let mut out = Pick::default();
            first(0, 0, &mut out, panel as usize, 0, 0);
            land((&raw mut out) as u64, WANTED.load(Ordering::Acquire), now).is_some()
        };
        want(5, 6);
        assert!(!lands(now_ms() + 2 * WAIT));
        assert_eq!(WANTED.load(Ordering::Acquire), 0);
        want(5, 6);
        assert!(lands(now_ms()));
        assert!(!lands(now_ms() + 2 * AGAIN));
        assert_eq!(WANTED.load(Ordering::Acquire), 0);
        pretend(was[0], was[1]);
    }

    #[test]
    fn the_hook_passes_the_title_s_arguments_and_who_asks() {
        // The hook's own code, with a function of the test's in place of the title's.
        extern "win64" fn args(a: u32, b: u32, out: *mut Pick, d: usize, e: u32, f: u8) -> usize {
            assert!(!out.is_null());
            [a as usize, b as usize, d, e as usize, f as usize]
                .iter()
                .fold(0, |all, n| all * 10 + n)
        }
        let _one = super::super::tests::alone();
        let was = [&BASE, &ORIGINAL].map(|a| a.load(Ordering::Acquire));
        pretend(0, args as *const () as usize);
        WANTED.store(0, Ordering::Release);
        // SAFETY: `entry` takes the pick's arguments.
        let hook: extern "win64" fn(u32, u32, *mut Pick, usize, u32, u8) -> usize =
            unsafe { std::mem::transmute(entry as *const ()) };
        assert_eq!(hook(1, 2, &mut Pick::default(), 4, 5, 6), 12456);
        pretend(was[0], was[1]);
    }
}
