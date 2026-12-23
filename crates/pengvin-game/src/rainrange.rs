//! Keeps the rain collision volume's height range paired with the view it
//! belongs to on the retail build.
//!
//! In rain, the title renders a top-down depth map of the scene around the
//! camera (the rain collision phase), and `pass_weathering_heightmap_build`
//! converts it into world heights via `top + depth * (bottom - top)`. The
//! phase's update writes the view together with `top` and `bottom`. At the
//! update/render sync, `pass_rain_collision_render_prepare_q` copies the view
//! for the depth draws, but does not copy `top` and `bottom`: the heightmap
//! build reads them later from the phase object, after the next tick may
//! already have updated them.
//!
//! This detours the prepare routine to snapshot `[phase + 0xF50, phase + 0xF58)`
//! right after the view copy, and redirects both calls to
//! `pass_rain_collision_phase_get()` in `pass_weathering_heightmap_build` to
//! return a base pointer whose `+0xF50` offset reads the snapshot. Until the
//! first snapshot they get the title's own phase object.
//!
//! Ported from vodka v0.9.0-rc.4 (GPL-3.0-or-later).

use std::sync::atomic::{
    AtomicBool, AtomicU64, AtomicUsize, Ordering::Acquire, Ordering::Relaxed, Ordering::Release,
};

use pengvin_loader::detour::{DetourError, call_site, detour, restore_bytes};

/// `pass_rain_collision_render_prepare_q(phase) -> u8` (virtual slot `+0x88`).
const PREPARE_RVA: usize = 0x200_E050;
/// `push rsi; push rdi; sub rsp, 38h` — no RIP-relative operands.
const PREPARE_ENTRY: &[u8] = &[0x56, 0x57, 0x48, 0x83, 0xEC, 0x38];

/// `pass_rain_collision_phase_get() -> phase`.
const PHASE_GET_RVA: usize = 0x11A_9430;

/// A `call pass_rain_collision_phase_get` and the load of the phase's field behind it.
type ReadSite = (usize, [u8; 5], [u8; 8]);

/// The two reads in `pass_weathering_heightmap_build`.
const READ_SITES: [ReadSite; 2] = [
    (
        0x359_DEFD,
        [0xE8, 0x2E, 0xB5, 0xC0, 0xFD],
        [0xC5, 0xFA, 0x10, 0x80, 0x50, 0x0F, 0x00, 0x00], // vmovss xmm0, [rax+0xF50]
    ),
    (
        0x359_DF10,
        [0xE8, 0x1B, 0xB5, 0xC0, 0xFD],
        [0xC5, 0xFA, 0x10, 0x80, 0x54, 0x0F, 0x00, 0x00], // vmovss xmm0, [rax+0xF54]
    ),
];

/// Offset of the `[top, bottom]` float pair inside the rain collision phase object.
const RANGE_AT: usize = 0xF50;

static PREPARE_ORIG: AtomicUsize = AtomicUsize::new(0);
static PHASE_GET: AtomicUsize = AtomicUsize::new(0);
static INSTALLED: AtomicBool = AtomicBool::new(false);
static RANGE: Range = Range::new();

/// `[top, bottom]` as float bits, taken at the end of `prepare`. One value, `top` in its low half
/// as in the phase, so that a snapshot is never half stored.
struct Range {
    pair: AtomicU64,
    taken: AtomicBool,
}

impl Range {
    const fn new() -> Self {
        Self {
            pair: AtomicU64::new(0),
            taken: AtomicBool::new(false),
        }
    }

    /// # Safety
    /// `phase` is null or a rain collision phase object, readable through its range.
    unsafe fn take(&self, phase: usize) {
        if phase == 0 {
            return;
        }
        // SAFETY: readable, by contract.
        let pair = unsafe { ((phase + RANGE_AT) as *const u64).read_unaligned() };
        self.pair.store(pair, Relaxed);
        self.taken.store(true, Release);
    }

    /// What a read of the phase's range goes through: the snapshot, or before the first one the
    /// phase itself.
    fn phase(&self, title_s: impl FnOnce() -> usize) -> usize {
        if self.taken.load(Acquire) {
            (self.pair.as_ptr() as usize).wrapping_sub(RANGE_AT)
        } else {
            title_s()
        }
    }
}

extern "win64" fn hook_prepare(phase: usize) -> u64 {
    // SAFETY: detour publishes the trampoline before any title thread runs.
    let orig: extern "win64" fn(usize) -> u64 =
        unsafe { std::mem::transmute(PREPARE_ORIG.load(Acquire)) };
    let result = orig(phase);
    // SAFETY: `phase` is the rain collision phase object passed to `prepare`.
    unsafe { RANGE.take(phase) };
    result
}

extern "win64" fn hook_read() -> usize {
    RANGE.phase(|| {
        // SAFETY: `install` stores the getter's address before it redirects a call to here.
        let get: extern "win64" fn() -> usize =
            unsafe { std::mem::transmute(PHASE_GET.load(Acquire)) };
        get()
    })
}

/// Points the call of every site at `hook`; when one cannot be, puts all of them back.
///
/// # Safety
/// The sites are mapped code at `base` that no thread executes yet; `hook` stands in for the
/// function they call.
unsafe fn redirect(base: usize, sites: &[ReadSite], hook: usize) -> Result<(), DetourError> {
    for (i, (rva, call, _)) in sites.iter().enumerate() {
        // SAFETY: forwarded from the caller.
        if let Err(err) = unsafe { call_site(base + rva, call, hook) } {
            // The bytes of a failed write can be in, so its own site goes back too.
            let written = matches!(&err, DetourError::Write(_, e) if e.written);
            // SAFETY: as above, with the bytes `call_site` found there.
            unsafe { put_back(base, &sites[..i + usize::from(written)]) };
            return Err(err);
        }
    }
    Ok(())
}

/// # Safety
/// As [`redirect`], for sites whose calls it redirected.
unsafe fn put_back(base: usize, sites: &[ReadSite]) {
    for (rva, call, _) in sites {
        // SAFETY: forwarded from the caller.
        if let Err(err) = unsafe { restore_bytes(base + rva, call) } {
            tracing::warn!(
                rva = format_args!("{rva:#x}"),
                "rain range: call not put back, it still reaches the title's phase: {err}"
            );
        }
    }
}

fn inside(size: usize) -> bool {
    READ_SITES
        .iter()
        .map(|(rva, call, load)| rva + call.len() + load.len())
        .chain([PREPARE_RVA + PREPARE_ENTRY.len(), PHASE_GET_RVA + 1])
        .all(|end| end <= size)
}

/// Installs the rain height-range snapshot hooks for the retail build.
///
/// # Safety
/// `base..base+size` must be the mapped retail image and no title thread may be
/// executing yet.
pub unsafe fn install(base: usize, size: usize) {
    if INSTALLED.load(Relaxed) {
        return;
    }
    if !inside(size) {
        tracing::warn!("rain range: the image ends before the hooked code; not installed");
        return;
    }
    for (rva, call, load) in &READ_SITES {
        let expected = [&call[..], &load[..]].concat();
        // SAFETY: inside the mapped image, checked above; no title thread runs yet.
        let actual =
            unsafe { std::slice::from_raw_parts((base + rva) as *const u8, expected.len()) };
        if actual != expected {
            tracing::warn!(
                rva = format_args!("{rva:#x}"),
                "rain range: unexpected heightmap build bytes; not installed"
            );
            return;
        }
    }
    PHASE_GET.store(base + PHASE_GET_RVA, Release);
    // The reads first: without a snapshot they behave as the title's own, so whatever fails
    // from here on changes nothing.
    // SAFETY: verified direct calls with matching signature; no title thread runs yet.
    if let Err(err) = unsafe { redirect(base, &READ_SITES, hook_read as *const () as usize) } {
        tracing::warn!("rain range: heightmap reads not redirected; not installed: {err}");
        return;
    }
    // SAFETY: exact verified prologue with no RIP-relative operands; no title thread runs yet.
    if let Err(err) = unsafe {
        detour(
            base + PREPARE_RVA,
            PREPARE_ENTRY,
            &[],
            hook_prepare as *const () as usize,
            &PREPARE_ORIG,
        )
    } {
        // SAFETY: the sites redirected above; no title thread runs yet.
        unsafe { put_back(base, &READ_SITES) };
        tracing::warn!(
            rva = format_args!("{PREPARE_RVA:#x}"),
            "rain range: prepare hook not placed; not installed: {err}"
        );
        return;
    }
    INSTALLED.store(true, Release);
    tracing::info!("rain range: heightmap range paired with prepared rain collision view");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_go_to_the_phase_until_a_snapshot_is_taken() {
        let mut storage = vec![0u8; RANGE_AT + 8];
        storage[RANGE_AT..RANGE_AT + 4].copy_from_slice(&88.0f32.to_le_bytes());
        storage[RANGE_AT + 4..].copy_from_slice(&(-12.5f32).to_le_bytes());
        let phase = storage.as_ptr() as usize;
        let range = Range::new();

        // SAFETY: a null phase is refused.
        unsafe { range.take(0) };
        assert_eq!(range.phase(|| phase), phase);

        // SAFETY: `storage` is allocated through `RANGE_AT + 8`.
        unsafe { range.take(phase) };
        let read = range.phase(|| panic!("the title's phase is not asked for after a snapshot"));
        // SAFETY: `read + RANGE_AT` is the snapshot in `range`.
        let pair = unsafe { (read.wrapping_add(RANGE_AT) as *const [f32; 2]).read() };
        assert_eq!(pair, [88.0, -12.5]);
    }

    #[test]
    fn both_calls_reach_the_phase_getter() {
        for (rva, call, _) in READ_SITES {
            let displacement = i32::from_le_bytes(call[1..].try_into().unwrap());
            let to = (rva + call.len()).wrapping_add_signed(displacement as isize);
            assert_eq!((call[0], to), (0xE8, PHASE_GET_RVA), "{rva:#x}");
        }
    }

    #[test]
    fn a_read_that_cannot_be_redirected_puts_the_others_back() {
        let call = [0xE8, 0x10, 0, 0, 0];
        let mut code = [0xCC; 0x20];
        code[..5].copy_from_slice(&call);
        let page = pengvin_linux::mem::code(&code).unwrap().as_ptr() as usize;
        let sites = [(0, call, [0; 8]), (0x10, call, [0; 8])];

        // SAFETY: a mapped page of our own that nothing runs; its second site is no call.
        let refused = unsafe { redirect(page, &sites, hook_read as *const () as usize) };

        assert!(matches!(refused, Err(DetourError::OtherCode(at)) if at == page + 0x10));
        // SAFETY: the page written above.
        assert_eq!(
            unsafe { std::slice::from_raw_parts(page as *const u8, code.len()) },
            code
        );
    }

    #[test]
    fn an_image_that_ends_before_the_hooked_code_is_not_read() {
        // SAFETY: nothing is mapped there: a read would fault.
        unsafe { install(0x10000, 0x1000) };
        assert!(!INSTALLED.load(Relaxed));
    }
}
