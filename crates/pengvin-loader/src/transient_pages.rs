use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::frame_rate::Patched;
use crate::resolution::{Site, matches};

const PAGE: u64 = 1 << 16;
const HELD: usize = 0x75eaeb8;
const TITLE_FLAGS: u64 = 0x280;

pub(crate) const ROOM_PAGES: u64 = 0x2_0000;

const ARRAY_USES: [Site; 4] = [
    Site { at: 0x2473fa1, what: "the transient page array (lea r11)", bytes: &[0x4c, 0x8d, 0x1d, 0x38, 0x6f, 0x17, 0x05] },
    Site { at: 0x2474079, what: "the transient page array (lea r11)", bytes: &[0x4c, 0x8d, 0x1d, 0x60, 0x6e, 0x17, 0x05] },
    Site { at: 0x24740ec, what: "the transient page array (lea r11)", bytes: &[0x4c, 0x8d, 0x1d, 0xed, 0x6d, 0x17, 0x05] },
    Site { at: 0x5eb278d, what: "the transient page array (lea r8)", bytes: &[0x4c, 0x8d, 0x05, 0x4c, 0x87, 0x73, 0x01] },
];

const CHECK: Site = Site {
    at: 0x2473e74,
    what: "the transient pool's check of what a set of render resources asks",
    bytes: &[
        0x48, 0x8b, 0x0d, 0x3d, 0x70, 0x17, 0x05, 0x48, 0x89, 0x45, 0xe0, 0x48, 0xc1, 0xe1, 0x10, 0x48, 0x39, 0xc8,
        0x76, 0x01, 0xcc,
    ],
};

const ALLOCATE: Site = Site {
    at: 0x5f3fcd0,
    what: "the title's call of XMemAllocatePhysicalPages",
    bytes: &[0xff, 0x25, 0x3a, 0x3d, 0x85, 0x00],
};

static BASE: AtomicUsize = AtomicUsize::new(0);
static ARRAY: AtomicUsize = AtomicUsize::new(0);
static GROWING: Mutex<()> = Mutex::new(());

pub(crate) fn room() -> u64 {
    if ARRAY.load(Ordering::Acquire) == 0 { crate::ultrawide::STOCK_POOL_PAGES as u64 } else { ROOM_PAGES }
}

fn lea_code(site: &Site, base: usize, to: usize) -> Option<Vec<u8>> {
    let end = (base + site.at + site.bytes.len()) as i128;
    let disp = i32::try_from(to as i128 - end).ok()?;
    let mut code = site.bytes[..3].to_vec();
    code.extend(disp.to_le_bytes());
    Some(code)
}

fn stub(grow: usize) -> Vec<u8> {
    // Mid-function call replacing `mov rcx, [rip + HELD]`: preserve RFLAGS, all
    // Win64 volatile GPRs except rcx (which receives `held_for`'s return value),
    // and xmm0-xmm5, while dynamically aligning rsp to 16 bytes before the call.
    let mut code = Vec::with_capacity(140);
    code.extend([
        0x9c,                         // pushfq
        0x50,                         // push rax
        0x52,                         // push rdx
        0x41, 0x50,                   // push r8
        0x41, 0x51,                   // push r9
        0x41, 0x52,                   // push r10
        0x41, 0x53,                   // push r11
        0x55,                         // push rbp
        0x48, 0x89, 0xe5,             // mov rbp, rsp
        0x48, 0x83, 0xe4, 0xf0,       // and rsp, -16
        0x48, 0x81, 0xec, 0x80, 0x00, 0x00, 0x00, // sub rsp, 0x80 (0x20 shadow + 0x60 xmm0-5)
        0xf3, 0x0f, 0x7f, 0x44, 0x24, 0x20,       // movdqu [rsp + 0x20], xmm0
        0xf3, 0x0f, 0x7f, 0x4c, 0x24, 0x30,       // movdqu [rsp + 0x30], xmm1
        0xf3, 0x0f, 0x7f, 0x54, 0x24, 0x40,       // movdqu [rsp + 0x40], xmm2
        0xf3, 0x0f, 0x7f, 0x5c, 0x24, 0x50,       // movdqu [rsp + 0x50], xmm3
        0xf3, 0x0f, 0x7f, 0x64, 0x24, 0x60,       // movdqu [rsp + 0x60], xmm4
        0xf3, 0x0f, 0x7f, 0x6c, 0x24, 0x70,       // movdqu [rsp + 0x70], xmm5
        0x48, 0x89, 0xc1,             // mov rcx, rax
        0x48, 0xb8,                   // movabs rax, grow
    ]);
    code.extend((grow as u64).to_le_bytes());
    code.extend([
        0xff, 0xd0,                   // call rax
        0x48, 0x89, 0xc1,             // mov rcx, rax
        0xf3, 0x0f, 0x6f, 0x44, 0x24, 0x20,       // movdqu xmm0, [rsp + 0x20]
        0xf3, 0x0f, 0x6f, 0x4c, 0x24, 0x30,       // movdqu xmm1, [rsp + 0x30]
        0xf3, 0x0f, 0x6f, 0x54, 0x24, 0x40,       // movdqu xmm2, [rsp + 0x40]
        0xf3, 0x0f, 0x6f, 0x5c, 0x24, 0x50,       // movdqu xmm3, [rsp + 0x50]
        0xf3, 0x0f, 0x6f, 0x64, 0x24, 0x60,       // movdqu xmm4, [rsp + 0x60]
        0xf3, 0x0f, 0x6f, 0x6c, 0x24, 0x70,       // movdqu xmm5, [rsp + 0x70]
        0x48, 0x89, 0xec,             // mov rsp, rbp
        0x5d,                         // pop rbp
        0x41, 0x5b,                   // pop r11
        0x41, 0x5a,                   // pop r10
        0x41, 0x59,                   // pop r9
        0x41, 0x58,                   // pop r8
        0x5a,                         // pop rdx
        0x58,                         // pop rax
        0x9d,                         // popfq
        0xc3,                         // ret
    ]);
    code
}

extern "win64" fn held_for(asked: u64) -> u64 {
    let base = BASE.load(Ordering::Acquire);
    let array = ARRAY.load(Ordering::Acquire);
    let _growing = GROWING.lock().unwrap_or_else(|e| e.into_inner());
    let held_at = (base + HELD) as *mut u64;
    let held = unsafe { held_at.read() };
    let wanted = asked.div_ceil(PAGE);
    if wanted <= held {
        return held;
    }
    if wanted > ROOM_PAGES {
        tracing::error!(asked_mb = asked >> 20, held_mb = held >> 4, "transient pages: a set of render resources asks more than the page array holds");
        return held;
    }
    let allocate: extern "win64" fn(u64, *mut usize, *mut usize) -> i32 = unsafe { std::mem::transmute(base + ALLOCATE.at) };
    let more = (wanted - held) as usize;
    let mut given = more;
    let pages = unsafe { (array as *mut usize).add(held as usize) };
    if allocate(TITLE_FLAGS, &mut given, pages) != 1 || given != more {
        tracing::error!(asked_mb = asked >> 20, held_mb = held >> 4, "transient pages: no memory for the pages a set of render resources asks");
        return held;
    }
    unsafe { held_at.write(wanted) };
    tracing::info!(from_mb = held >> 4, to_mb = wanted >> 4, "transient pages: grown to what a set of render resources asks");
    wanted
}

fn refused(site: &Site, found: Patched) -> String {
    format!("{} at title+{:#x}: {found:?}", site.what, site.at)
}

enum SiteWriteError {
    /// Refused before writing any bytes and with original protections intact.
    Refused(String),
    /// Failed in `mem::patch_reporting`; `written` reports whether bytes went in
    /// and `left` holds any ranges whose original protections could not be restored.
    Patch {
        why: String,
        written: bool,
        left: pengvin_linux::mem::Left,
    },
}

#[derive(Debug, PartialEq, Eq)]
enum PatchSitesError {
    /// All previously written sites were restored and verified against their original
    /// bytes and protections; safe to unmap the new array and stay on the stock one.
    RolledBack(String),
    /// Rollback left at least one site altered or a title page writable; keep the
    /// mapping alive and abort startup.
    Unrecovered(String),
}

enum InstallFailure {
    Soft(String),
    Fatal(String),
}

unsafe fn write_site(base: usize, size: usize, site: &Site, code: &[u8]) -> Result<(), SiteWriteError> {
    if code.len() > site.bytes.len() {
        return Err(SiteWriteError::Refused(refused(
            site,
            Patched::Failed("replacement longer than the bytes compared"),
        )));
    }
    // SAFETY: caller guarantees the image is mapped and no thread runs its code yet.
    let found = unsafe { matches(base, size, site) };
    if found != Patched::Done {
        return Err(SiteWriteError::Refused(refused(site, found)));
    }
    let at = base + site.at;
    // SAFETY: inside the mapped image (checked above); no thread runs its code yet.
    match unsafe {
        pengvin_linux::mem::patch_reporting(at, code.len(), |bytes| {
            bytes.copy_from_slice(code);
        })
    } {
        Ok(()) => Ok(()),
        Err(err) => Err(SiteWriteError::Patch {
            why: format!("{} at title+{:#x}: {err}", site.what, site.at),
            written: err.written,
            left: err.left,
        }),
    }
}

fn patch_sites(
    sites: &[Site],
    codes: &[Vec<u8>],
    mut apply: impl FnMut(&Site, &[u8]) -> Result<(), SiteWriteError>,
    mut restore: impl FnMut(&Site) -> Result<(), String>,
    mut verify_original: impl FnMut(&Site) -> bool,
    mut reprotect_left: impl FnMut(&pengvin_linux::mem::Left) -> Result<(), String>,
) -> Result<(), PatchSitesError> {
    for (i, (site, code)) in sites.iter().zip(codes).enumerate() {
        let err = match apply(site, code) {
            Ok(()) => continue,
            Err(err) => err,
        };
        let (why, written_count, left) = match err {
            SiteWriteError::Refused(why) => (why, i, Vec::new()),
            SiteWriteError::Patch { why, written, left } => (why, if written { i + 1 } else { i }, left),
        };
        let mut rollback_failures = Vec::new();
        for prev in sites[..written_count].iter().rev() {
            if let Err(restore_err) = restore(prev) {
                tracing::error!(
                    site = format_args!("{:#x}", prev.at),
                    what = prev.what,
                    error = %restore_err,
                    "transient pages: failed to restore patched site after partial failure"
                );
                rollback_failures.push(format!("restore {} at title+{:#x}: {restore_err}", prev.what, prev.at));
            }
            if !verify_original(prev) {
                tracing::error!(
                    site = format_args!("{:#x}", prev.at),
                    what = prev.what,
                    "transient pages: site bytes did not match original after rollback"
                );
                rollback_failures.push(format!("{} at title+{:#x} still differs from original bytes", prev.what, prev.at));
            }
        }
        if !left.is_empty()
            && let Err(reprotect_err) = reprotect_left(&left)
        {
            tracing::error!(
                error = %reprotect_err,
                "transient pages: failed to restore page protections after partial failure"
            );
            rollback_failures.push(format!("restore protections: {reprotect_err}"));
        }
        if rollback_failures.is_empty() {
            return Err(PatchSitesError::RolledBack(why));
        }
        return Err(PatchSitesError::Unrecovered(format!(
            "{why}; rollback incomplete ({})",
            rollback_failures.join("; ")
        )));
    }
    Ok(())
}

unsafe fn move_array(base: usize, size: usize) -> Result<usize, InstallFailure> {
    for site in &ARRAY_USES {
        let found = unsafe { matches(base, size, site) };
        if found != Patched::Done {
            return Err(InstallFailure::Soft(refused(site, found)));
        }
    }
    let first = base + ARRAY_USES[0].at;
    let last = base + ARRAY_USES[3].at + ARRAY_USES[3].bytes.len();
    let array = pengvin_linux::mem::near(first..last, (ROOM_PAGES * 8) as usize)
        .map_err(|_refused| InstallFailure::Soft("no memory in reach of the page array's users".to_owned()))?;
    let to = array.as_ptr() as usize;
    let codes: Option<Vec<_>> = ARRAY_USES.iter().map(|site| lea_code(site, base, to)).collect();
    let Some(codes) = codes else {
        pengvin_linux::mem::unmap_near(array);
        return Err(InstallFailure::Soft(format!("the array at {to:#x} is out of reach")));
    };
    let patched = patch_sites(
        &ARRAY_USES,
        &codes,
        |site, code| unsafe { write_site(base, size, site, code) },
        |prev| {
            unsafe {
                pengvin_linux::mem::patch_reporting(base + prev.at, prev.bytes.len(), |bytes| {
                    bytes.copy_from_slice(prev.bytes);
                })
            }
            .map_err(|err| err.to_string())
        },
        |prev| unsafe { matches(base, size, prev) == Patched::Done },
        |left| pengvin_linux::mem::reprotect(left).map_err(|(err, _)| err.to_string()),
    );
    match patched {
        Ok(()) => Ok(to),
        Err(PatchSitesError::RolledBack(why)) => {
            // Every written site was verified restored to its original bytes and protections.
            pengvin_linux::mem::unmap_near(array);
            Err(InstallFailure::Soft(why))
        }
        Err(PatchSitesError::Unrecovered(why)) => {
            // Retain `array` so any unrecovered site cannot jump/load from unmapped memory,
            // and signal startup to abort.
            Err(InstallFailure::Fatal(why))
        }
    }
}

unsafe fn hook_check(base: usize, size: usize) -> Result<(), InstallFailure> {
    for site in [&CHECK, &ALLOCATE] {
        let found = unsafe { matches(base, size, site) };
        if found != Patched::Done {
            return Err(InstallFailure::Soft(refused(site, found)));
        }
    }
    let grow = held_for as *const () as usize;
    let call = unsafe { crate::near::emit_near_stub("the transient pool's growth", base + CHECK.at, |_| Some(stub(grow))) };
    let Some(mut call) = call else {
        return Err(InstallFailure::Soft("no stub in reach of the title's check".to_owned()));
    };
    call[0] = 0xe8;
    let mut check = call.to_vec();
    check.extend([0x66, 0x90]);
    match patch_sites(
        &[CHECK],
        &[check],
        |site, code| unsafe { write_site(base, size, site, code) },
        |prev| {
            unsafe {
                pengvin_linux::mem::patch_reporting(base + prev.at, prev.bytes.len(), |bytes| {
                    bytes.copy_from_slice(prev.bytes);
                })
            }
            .map_err(|err| err.to_string())
        },
        |prev| unsafe { matches(base, size, prev) == Patched::Done },
        |left| pengvin_linux::mem::reprotect(left).map_err(|(err, _)| err.to_string()),
    ) {
        Ok(()) => Ok(()),
        Err(PatchSitesError::RolledBack(why)) => Err(InstallFailure::Soft(why)),
        Err(PatchSitesError::Unrecovered(why)) => Err(InstallFailure::Fatal(why)),
    }
}

#[allow(clippy::missing_safety_doc)]
pub unsafe fn install(base: usize, size: usize) -> Result<(), String> {
    let array = match unsafe { move_array(base, size) } {
        Ok(array) => array,
        Err(InstallFailure::Soft(why)) => {
            println!("transient pages: the page array stays the title's: {why}");
            return Ok(());
        }
        Err(InstallFailure::Fatal(why)) => return Err(why),
    };
    BASE.store(base, Ordering::Release);
    ARRAY.store(array, Ordering::Release);
    match unsafe { hook_check(base, size) } {
        Ok(()) => {
            println!("transient pages: the pool grows when the title's render resources ask for more than it holds");
            Ok(())
        }
        Err(InstallFailure::Soft(why)) => {
            println!("transient pages: the pool stays at its boot size: {why}");
            Ok(())
        }
        Err(InstallFailure::Fatal(why)) => Err(why),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::arch::x86_64::__m128i;
    use std::sync::atomic::{AtomicBool, AtomicU64};

    const STOCK_ARRAY: usize = 0x75eaee0;

    #[test]
    fn the_array_uses_aim_at_the_array_and_can_be_aimed_elsewhere() {
        const IMAGE: usize = 0x1_4000_0000;
        for site in &ARRAY_USES {
            assert_eq!(lea_code(site, IMAGE, IMAGE + STOCK_ARRAY).as_deref(), Some(site.bytes), "{:#x}", site.at);
            let moved = lea_code(site, IMAGE, IMAGE + 0x7000_0000).unwrap();
            assert_eq!(moved[..3], site.bytes[..3]);
            let disp = i32::from_le_bytes(moved[3..].try_into().unwrap()) as i64;
            assert_eq!((IMAGE + site.at + 7) as i64 + disp, (IMAGE + 0x7000_0000) as i64);
        }
        assert_eq!(lea_code(&ARRAY_USES[0], IMAGE, IMAGE + 0x2473fa8 + (1 << 31)), None);
    }

    #[test]
    fn stub_preserves_volatile_registers_flags_and_aligns_stack() {
        static SAW_ASKED: AtomicU64 = AtomicU64::new(0);
        static SAW_ALIGNED: AtomicBool = AtomicBool::new(false);

        #[repr(align(16))]
        struct Probe(u128);

        extern "win64" fn clobber_grow(asked: u64) -> u64 {
            let probe = std::hint::black_box(Probe(0));
            let aligned = std::hint::black_box(&raw const probe.0 as usize).is_multiple_of(16);
            SAW_ASKED.store(asked, Ordering::SeqCst);
            SAW_ALIGNED.store(aligned, Ordering::SeqCst);
            // Deliberately clobber every Win64 volatile register and arithmetic flags.
            unsafe {
                std::arch::asm!(
                    "mov rdx, 0xdead0001",
                    "mov r8,  0xdead0008",
                    "mov r9,  0xdead0009",
                    "mov r10, 0xdead0010",
                    "mov r11, 0xdead0011",
                    "pxor xmm0, xmm0",
                    "pcmpeqd xmm1, xmm1",
                    "pxor xmm2, xmm2",
                    "pcmpeqd xmm3, xmm3",
                    "pxor xmm4, xmm4",
                    "pcmpeqd xmm5, xmm5",
                    "xor eax, eax",
                    out("rax") _,
                    out("rdx") _,
                    out("r8") _,
                    out("r9") _,
                    out("r10") _,
                    out("r11") _,
                    out("xmm0") _,
                    out("xmm1") _,
                    out("xmm2") _,
                    out("xmm3") _,
                    out("xmm4") _,
                    out("xmm5") _,
                );
            }
            asked.wrapping_add(0x55aa)
        }

        let body = stub(clobber_grow as *const () as usize);
        assert!(body.len() <= 256, "stub must fit within MAX_STUB_BYTES (got {})", body.len());
        assert_eq!(body.last().copied(), Some(0xc3));

        let (code, _) = pengvin_linux::mem::code_with_data(&body, 0x1000).unwrap();
        let entry = code.as_ptr() as usize;

        let make_xmm = |i: u128| -> __m128i {
            // SAFETY: 16 bytes to 16 bytes.
            unsafe { std::mem::transmute(i * 0x0101_0101_0101_0101_0101_0101_0101_0101) }
        };

        for pad in [0usize, 8usize] {
            let asked: u64 = 0x1234_5678_9abc_def0;
            let (mut rax, mut rcx, mut rdx) = (asked, 0xc1c1_c1c1_c1c1_c1c1u64, 0xd1d1_d1d1_d1d1_d1d1u64);
            let (mut r8, mut r9, mut r10, mut r11) = (
                0x8888_8888_8888_8888u64,
                0x9999_9999_9999_9999u64,
                0xaaaa_aaaa_aaaa_aaaau64,
                0xbbbb_bbbb_bbbb_bbbbu64,
            );
            let expected_xmm: [u128; 6] = [1, 2, 3, 4, 5, 6].map(|i| i * 0x0101_0101_0101_0101_0101_0101_0101_0101);
            let mut xs = [make_xmm(1), make_xmm(2), make_xmm(3), make_xmm(4), make_xmm(5), make_xmm(6)];
            let before_flags: u64;
            let after_flags: u64;

            SAW_ASKED.store(0, Ordering::SeqCst);
            SAW_ALIGNED.store(false, Ordering::SeqCst);

            // SAFETY: `entry` points to the sealed stub code generated above.
            unsafe {
                std::arch::asm!(
                    "sub rsp, {pad}",
                    "stc",
                    "pushfq",
                    "pop {before_flags}",
                    "call {entry}",
                    "pushfq",
                    "pop {after_flags}",
                    "add rsp, {pad}",
                    entry = in(reg) entry,
                    pad = in(reg) pad,
                    before_flags = out(reg) before_flags,
                    after_flags = out(reg) after_flags,
                    inout("rax") rax,
                    inout("rcx") rcx,
                    inout("rdx") rdx,
                    inout("r8") r8,
                    inout("r9") r9,
                    inout("r10") r10,
                    inout("r11") r11,
                    inout("xmm0") xs[0],
                    inout("xmm1") xs[1],
                    inout("xmm2") xs[2],
                    inout("xmm3") xs[3],
                    inout("xmm4") xs[4],
                    inout("xmm5") xs[5],
                );
            }

            let actual_xmm = xs.map(|v| unsafe { std::mem::transmute::<__m128i, u128>(v) });
            assert_eq!(SAW_ASKED.load(Ordering::SeqCst), asked, "pad={pad}");
            assert!(SAW_ALIGNED.load(Ordering::SeqCst), "stack was not 16-byte aligned for pad={pad}");
            assert_eq!(rcx, asked.wrapping_add(0x55aa), "rcx must hold held_for return value (pad={pad})");
            assert_eq!(rax, asked, "rax must be preserved (pad={pad})");
            assert_eq!(rdx, 0xd1d1_d1d1_d1d1_d1d1u64, "rdx must be preserved (pad={pad})");
            assert_eq!(
                [r8, r9, r10, r11],
                [
                    0x8888_8888_8888_8888u64,
                    0x9999_9999_9999_9999u64,
                    0xaaaa_aaaa_aaaa_aaaau64,
                    0xbbbb_bbbb_bbbb_bbbbu64,
                ],
                "r8-r11 must be preserved (pad={pad})"
            );
            assert_eq!(actual_xmm, expected_xmm, "xmm0-xmm5 must be preserved (pad={pad})");
            assert_eq!(after_flags & 0xcd5, before_flags & 0xcd5, "RFLAGS must be preserved (pad={pad})");
        }
    }

    #[test]
    fn patch_sites_rolls_back_earlier_sites_on_failure() {
        let mut page = vec![0x90u8; 0x1000];
        let s0 = Site { at: 0x10, what: "site 0", bytes: &[0x4c, 0x8d, 0x1d, 0x11, 0x22, 0x33, 0x44] };
        let s1 = Site { at: 0x30, what: "site 1", bytes: &[0x4c, 0x8d, 0x1d, 0x55, 0x66, 0x77, 0x88] };
        let s2 = Site { at: 0x50, what: "site 2", bytes: &[0x4c, 0x8d, 0x05, 0x99, 0xaa, 0xbb, 0xcc] };
        page[s0.at..s0.at + 7].copy_from_slice(s0.bytes);
        page[s1.at..s1.at + 7].copy_from_slice(s1.bytes);
        // Deliberately mismatch s2 so write() fails on the 3rd site after s0 and s1 succeed.
        page[s2.at..s2.at + 7].copy_from_slice(&[0x00; 7]);

        let (code, _) = pengvin_linux::mem::code_with_data(&page, 0x1000).unwrap();
        let base = code.as_ptr() as usize;
        let size = 0x1000;
        let sites = [s0, s1, s2];
        let replacements = vec![
            vec![0x4c, 0x8d, 0x1d, 0x01, 0x02, 0x03, 0x04],
            vec![0x4c, 0x8d, 0x1d, 0x05, 0x06, 0x07, 0x08],
            vec![0x4c, 0x8d, 0x05, 0x09, 0x0a, 0x0b, 0x0c],
        ];

        let err = patch_sites(
            &sites,
            &replacements,
            |site, bytes| unsafe { write_site(base, size, site, bytes) },
            |prev| {
                unsafe {
                    pengvin_linux::mem::patch_reporting(base + prev.at, prev.bytes.len(), |b| {
                        b.copy_from_slice(prev.bytes);
                    })
                }
                .map_err(|e| e.to_string())
            },
            |prev| unsafe { matches(base, size, prev) == Patched::Done },
            |left| pengvin_linux::mem::reprotect(left).map_err(|(e, _)| e.to_string()),
        )
        .unwrap_err();
        let PatchSitesError::RolledBack(msg) = err else {
            panic!("expected clean rollback, got {err:?}");
        };
        assert!(msg.contains("site 2"), "unexpected error: {msg}");

        // Sites 0 and 1 must have been rolled back to their original bytes.
        let mem = unsafe { std::slice::from_raw_parts(base as *const u8, size) };
        assert_eq!(&mem[sites[0].at..sites[0].at + 7], sites[0].bytes);
        assert_eq!(&mem[sites[1].at..sites[1].at + 7], sites[1].bytes);
        assert_eq!(&mem[sites[2].at..sites[2].at + 7], &[0x00; 7]);
    }

    #[test]
    fn patch_sites_restores_post_write_failing_site_and_flags_unrecovered_rollback() {
        use std::cell::RefCell;

        let sites = [
            Site { at: 0x10, what: "site 0", bytes: &[1, 2, 3] },
            Site { at: 0x20, what: "site 1", bytes: &[4, 5, 6] },
        ];
        let replacements = vec![vec![9, 9, 9], vec![8, 8, 8]];

        // 1. Failing AFTER writing site 1 (written = true) with restorable bytes and protections.
        let buf = RefCell::new([sites[0].bytes.to_vec(), sites[1].bytes.to_vec()]);
        let mut restored = Vec::new();
        let mut reprotected = false;
        let err = patch_sites(
            &sites,
            &replacements,
            |site, code| {
                let idx = usize::from(site.at == sites[1].at);
                buf.borrow_mut()[idx].copy_from_slice(code);
                if idx == 1 {
                    Err(SiteWriteError::Patch {
                        why: "reprotect failed after write".into(),
                        written: true,
                        left: vec![(0x1000..0x2000, libc::PROT_READ | libc::PROT_EXEC)],
                    })
                } else {
                    Ok(())
                }
            },
            |prev| {
                let idx = usize::from(prev.at == sites[1].at);
                restored.push(idx);
                buf.borrow_mut()[idx].copy_from_slice(prev.bytes);
                Ok(())
            },
            |prev| {
                let idx = usize::from(prev.at == sites[1].at);
                buf.borrow()[idx].as_slice() == prev.bytes
            },
            |left| {
                assert_eq!(left.len(), 1);
                reprotected = true;
                Ok(())
            },
        )
        .unwrap_err();
        assert!(matches!(err, PatchSitesError::RolledBack(_)), "got {err:?}");
        assert_eq!(restored, vec![1, 0], "failing post-write site 1 must be rolled back before site 0");
        assert!(reprotected, "left-writable protections must be explicitly reprotected");
        assert_eq!(buf.borrow()[0], sites[0].bytes);
        assert_eq!(buf.borrow()[1], sites[1].bytes);

        // 2. If restoring any written site fails (or reprotect fails), report Unrecovered
        //    so caller retains the array mapping and aborts startup.
        let buf2 = RefCell::new([sites[0].bytes.to_vec(), sites[1].bytes.to_vec()]);
        let err = patch_sites(
            &sites,
            &replacements,
            |site, code| {
                let idx = usize::from(site.at == sites[1].at);
                buf2.borrow_mut()[idx].copy_from_slice(code);
                if idx == 1 {
                    Err(SiteWriteError::Patch {
                        why: "reprotect failed after write".into(),
                        written: true,
                        left: vec![(0x1000..0x2000, libc::PROT_READ | libc::PROT_EXEC)],
                    })
                } else {
                    Ok(())
                }
            },
            |prev| {
                if prev.at == sites[1].at {
                    Err("mprotect denied".into())
                } else {
                    buf2.borrow_mut()[0].copy_from_slice(prev.bytes);
                    Ok(())
                }
            },
            |prev| {
                let idx = usize::from(prev.at == sites[1].at);
                buf2.borrow()[idx].as_slice() == prev.bytes
            },
            |_| Ok(()),
        )
        .unwrap_err();
        assert!(matches!(err, PatchSitesError::Unrecovered(_)), "expected Unrecovered, got {err:?}");

        // 3. Even if bytes restore, failing to restore `left` protections must be Unrecovered.
        let buf3 = RefCell::new([sites[0].bytes.to_vec(), sites[1].bytes.to_vec()]);
        let err = patch_sites(
            &sites,
            &replacements,
            |site, code| {
                let idx = usize::from(site.at == sites[1].at);
                buf3.borrow_mut()[idx].copy_from_slice(code);
                if idx == 1 {
                    Err(SiteWriteError::Patch {
                        why: "reprotect failed after write".into(),
                        written: true,
                        left: vec![(0x1000..0x2000, libc::PROT_READ | libc::PROT_EXEC)],
                    })
                } else {
                    Ok(())
                }
            },
            |prev| {
                let idx = usize::from(prev.at == sites[1].at);
                buf3.borrow_mut()[idx].copy_from_slice(prev.bytes);
                Ok(())
            },
            |prev| {
                let idx = usize::from(prev.at == sites[1].at);
                buf3.borrow()[idx].as_slice() == prev.bytes
            },
            |_| Err("still writable".into()),
        )
        .unwrap_err();
        assert!(matches!(err, PatchSitesError::Unrecovered(_)), "expected Unrecovered on protection failure, got {err:?}");
    }

    #[test]
    #[ignore = "title: needs the title's game_scarlett_master.exe in config.toml's game"]
    fn every_site_checks_out_on_the_title() {
        let image = crate::graphics_settings::title_image().expect("game in config.toml holds the title's exe");
        for site in ARRAY_USES.iter().chain([&CHECK, &ALLOCATE]) {
            assert_eq!(unsafe { matches(image.as_ptr() as usize, image.len(), site) }, Patched::Done, "{}", site.what);
        }
    }
}
