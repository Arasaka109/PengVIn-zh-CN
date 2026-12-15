//! Linux/PengVIn call-site and entry hooks for Villain Wear (`extern "win64"` thunks).

#![allow(dead_code)]

use std::sync::Mutex;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct Regs {
    pub r11: u64,
    pub r10: u64,
    pub r9: u64,
    pub r8: u64,
    pub rdx: u64,
    pub rcx: u64,
    pub rax: u64,
    pub flags: u64,
    pub ret: u64,
}

pub type Before = unsafe extern "win64" fn(*mut Regs);
pub type After = unsafe extern "win64" fn(usize);
pub type AfterTagged = unsafe extern "win64" fn(usize, usize, u64);

static PAGES: Mutex<Vec<(usize, usize)>> = Mutex::new(Vec::new());

pub fn is_call_to(code: &[u8], site: usize, target: usize) -> bool {
    code.len() >= 5
        && code[0] == 0xE8
        && (site as i64 + 5 + i64::from(i32::from_le_bytes([code[1], code[2], code[3], code[4]]))) as usize == target
}

pub fn is_our_code(addr: usize) -> bool {
    let g = PAGES.lock().unwrap_or_else(|e| e.into_inner());
    g.iter().any(|&(lo, hi)| addr >= lo && addr < hi)
}

fn before_thunk(before: usize, replaced: &[u8], resume: usize, skippable: bool) -> Vec<u8> {
    thunk(before, replaced, resume, skippable, false)
}

fn thunk(before: usize, replaced: &[u8], resume: usize, skippable: bool, aligned: bool) -> Vec<u8> {
    let mut c = vec![0x9C, 0x50, 0x51, 0x52, 0x41, 0x50, 0x41, 0x51, 0x41, 0x52, 0x41, 0x53];
    c.extend([0x48, 0x81, 0xEC, 0x88, 0, 0, 0]); // sub rsp, 0x88
    for x in 0..6u8 {
        c.extend([0xF3, 0x0F, 0x7F, 0x44 | (x << 3), 0x24, 0x20 + 0x10 * x]);
    }
    c.extend([0x48, 0x8D, 0x8C, 0x24, 0x88, 0, 0, 0]); // lea rcx, [rsp+0x88]
    if aligned {
        c.extend([0x48, 0x89, 0xE0]); // mov rax, rsp
        c.extend([0x48, 0x83, 0xE4, 0xF0]); // and rsp, -16
        c.extend([0x48, 0x83, 0xEC, 0x30]); // sub rsp, 0x30
        c.extend([0x48, 0x89, 0x44, 0x24, 0x28]); // mov [rsp+0x28], rax
    }
    c.extend([0x48, 0xB8]);
    c.extend((before as u64).to_le_bytes());
    c.extend([0xFF, 0xD0]); // call rax (win64 ABI)
    if aligned {
        c.extend([0x48, 0x8B, 0x64, 0x24, 0x28]); // mov rsp, [rsp+0x28]
    }
    for x in 0..6u8 {
        c.extend([0xF3, 0x0F, 0x6F, 0x44 | (x << 3), 0x24, 0x20 + 0x10 * x]);
    }
    c.extend([0x48, 0x81, 0xC4, 0x88, 0, 0, 0]); // add rsp, 0x88
    c.extend([0x41, 0x5B, 0x41, 0x5A, 0x41, 0x59, 0x41, 0x58, 0x5A, 0x59, 0x58, 0x9D]);
    if skippable {
        // `before` sets `regs.rax = 0` to continue to the target, or non-zero to skip and return `rax`.
        c.extend([0x48, 0x85, 0xC0, 0x74, 0x01, 0xC3]); // test rax, rax; jz +1; ret
    }
    c.extend(replaced);
    c.extend([0xFF, 0x25, 0, 0, 0, 0]);
    c.extend((resume as u64).to_le_bytes());
    c
}

pub fn place(near_to: usize, code: &[u8]) -> Result<usize, String> {
    alloc_sealed(near_to, code)
}

fn alloc_sealed(near_to: usize, code: &[u8]) -> Result<usize, String> {
    if code.len() > 4096 {
        return Err("hook thunk too large".to_owned());
    }
    let page = pengvin_linux::mem::near(near_to..near_to.saturating_add(5), code.len())
        .map_err(|e| format!("mem::near failed: {e}"))?;
    let addr = page.as_ptr() as usize;
    unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), page.as_ptr(), code.len()) };
    pengvin_linux::mem::seal(page, code.len()).map_err(|e| format!("mem::seal failed: {e}"))?;
    PAGES.lock().unwrap_or_else(|e| e.into_inner()).push((addr, addr + 4096));
    Ok(addr)
}

fn rel32(from_end: usize, to: usize) -> Result<[u8; 4], String> {
    let rel = to as i64 - from_end as i64;
    i32::try_from(rel)
        .map(i32::to_le_bytes)
        .map_err(|_| "hook thunk out of rel32 reach".to_owned())
}

#[derive(Clone, Debug)]
pub struct Patch {
    pub at: usize,
    pub expected: Vec<u8>,
    pub new: Vec<u8>,
    pub what: &'static str,
}

pub fn redirect_call(
    site: usize,
    target: usize,
    before: Before,
    skippable: bool,
    what: &'static str,
) -> Result<Patch, String> {
    let mut found = [0u8; 5];
    if !crate::mem::bytes(site, &mut found) {
        return Err(format!("{what}: unreadable at {site:#x}"));
    }
    if !is_call_to(&found, site, target) {
        return Err(format!("{what}: bytes at {site:#x} are {found:02x?}, not call {target:#x}"));
    }
    let thunk = alloc_sealed(site, &before_thunk(before as usize, &[], target, skippable))?;
    let mut new = vec![0xE8];
    new.extend(rel32(site + 5, thunk)?);
    Ok(Patch { at: site, expected: found.to_vec(), new, what })
}

pub fn hook_entry(
    entry: usize,
    prologue: &[u8],
    before: Before,
    what: &'static str,
) -> Result<Patch, String> {
    if prologue.len() < 5 {
        return Err(format!("{what}: prologue < 5 bytes"));
    }
    let mut found = vec![0u8; prologue.len()];
    if !crate::mem::bytes(entry, &mut found) {
        return Err(format!("{what}: unreadable at {entry:#x}"));
    }
    if found != prologue {
        return Err(format!("{what}: bytes at {entry:#x} differ"));
    }
    let thunk = alloc_sealed(entry, &before_thunk(before as usize, prologue, entry + prologue.len(), false))?;
    let mut new = vec![0xE9];
    new.extend(rel32(entry + 5, thunk)?);
    new.resize(prologue.len(), 0x90);
    Ok(Patch { at: entry, expected: found, new, what })
}

/// Mid-function hook: aligns `rsp` to 16 bytes for the Win64 `before` call and restores it afterwards.
pub fn hook_mid(
    place: usize,
    bytes: &[u8],
    before: Before,
    what: &'static str,
) -> Result<Patch, String> {
    if bytes.len() < 5 {
        return Err(format!("{what}: bytes < 5 bytes"));
    }
    let mut found = vec![0u8; bytes.len()];
    if !crate::mem::bytes(place, &mut found) {
        return Err(format!("{what}: unreadable at {place:#x}"));
    }
    if found != bytes {
        return Err(format!("{what}: bytes at {place:#x} differ"));
    }
    let code = alloc_sealed(place, &thunk(before as usize, bytes, place + bytes.len(), false, true))?;
    let mut new = vec![0xE9];
    new.extend(rel32(place + 5, code)?);
    new.resize(bytes.len(), 0x90);
    Ok(Patch { at: place, expected: found, new, what })
}

pub fn after_stub(_page: usize, after: usize, replaced: &[u8], resume: usize) -> Vec<u8> {
    // Runs the original function by calling `orig_entry`, then invokes `after(rax)`.
    // Layout:
    //   sub rsp, 0x28
    //   call rel32(orig)   -> actually simpler: push rbx; sub rsp, 0x20; mov rbx, rcx; call orig; mov rcx, rbx; call after; add rsp, 0x20; pop rbx; ret
    let mut c = Vec::with_capacity(128);
    // sub rsp, 0x28; mov [rsp+0x20], rcx
    c.extend([0x48, 0x83, 0xEC, 0x28]);
    c.extend([0x48, 0x89, 0x4C, 0x24, 0x20]);
    // call +6+replaced.len()+14? Better: emit call to inline trampoline at end.
    // Call `orig` directly via `call rel32` placed right after ret!
    let call_off = 32usize;
    let mut head = Vec::new();
    head.extend([0x48, 0x83, 0xEC, 0x28]); // sub rsp, 0x28
    head.extend([0x48, 0x89, 0x4C, 0x24, 0x20]); // mov [rsp+0x20], rcx
    // Placeholder for call orig (5 bytes)
    let call_pos = head.len();
    head.extend([0xE8, 0, 0, 0, 0]);
    // Save rax across `after(rcx)` call: push rax; sub rsp, 0x28; mov rcx, [rsp+0x50]; mov rax, after; call rax; add rsp, 0x28; pop rax; add rsp, 0x28; ret
    head.extend([0x50]); // push rax
    head.extend([0x48, 0x83, 0xEC, 0x28]); // sub rsp, 0x28
    head.extend([0x48, 0x8B, 0x4C, 0x24, 0x50]); // mov rcx, [rsp+0x50] (saved original rcx)
    head.extend([0x48, 0xB8]);
    head.extend((after as u64).to_le_bytes());
    head.extend([0xFF, 0xD0]); // call after(orig_rcx)
    head.extend([0x48, 0x83, 0xC4, 0x28]); // add rsp, 0x28
    head.extend([0x58]); // pop rax
    head.extend([0x48, 0x83, 0xC4, 0x28]); // add rsp, 0x28
    head.extend([0xC3]); // ret
    let orig_pos = head.len();
    let rel = (orig_pos as i32) - ((call_pos + 5) as i32);
    head[call_pos + 1..call_pos + 5].copy_from_slice(&rel.to_le_bytes());
    let _ = call_off;
    head.extend(replaced);
    head.extend([0xFF, 0x25, 0, 0, 0, 0]);
    head.extend((resume as u64).to_le_bytes());
    c = head;
    c
}

pub fn hook_entry_after(
    entry: usize,
    prologue: &[u8],
    after: After,
    what: &'static str,
) -> Result<Patch, String> {
    if prologue.len() < 5 {
        return Err(format!("{what}: prologue < 5 bytes"));
    }
    let mut found = vec![0u8; prologue.len()];
    if !crate::mem::bytes(entry, &mut found) {
        return Err(format!("{what}: unreadable at {entry:#x}"));
    }
    if found != prologue {
        return Err(format!("{what}: bytes at {entry:#x} differ"));
    }
    let code = after_stub(0, after as usize, prologue, entry + prologue.len());
    let thunk = alloc_sealed(entry, &code)?;
    let mut new = vec![0xE9];
    new.extend(rel32(entry + 5, thunk)?);
    new.resize(prologue.len(), 0x90);
    Ok(Patch { at: entry, expected: found, new, what })
}

pub fn hook_entry_after_tagged(
    entry: usize,
    prologue: &[u8],
    after: AfterTagged,
    tag: u64,
    what: &'static str,
) -> Result<Patch, String> {
    if prologue.len() < 5 {
        return Err(format!("{what}: prologue < 5 bytes"));
    }
    let mut found = vec![0u8; prologue.len()];
    if !crate::mem::bytes(entry, &mut found) {
        return Err(format!("{what}: unreadable at {entry:#x}"));
    }
    if found != prologue {
        return Err(format!("{what}: bytes at {entry:#x} differ"));
    }
    let mut head = Vec::new();
    head.extend([0x48, 0x83, 0xEC, 0x28]); // sub rsp, 0x28
    head.extend([0x48, 0x89, 0x4C, 0x24, 0x20]); // mov [rsp+0x20], rcx
    let call_pos = head.len();
    head.extend([0xE8, 0, 0, 0, 0]); // call orig
    head.extend([0x50]); // push rax
    head.extend([0x48, 0x83, 0xEC, 0x28]); // sub rsp, 0x28
    head.extend([0x48, 0x8B, 0x4C, 0x24, 0x50]); // mov rcx, [rsp+0x50] (orig rcx)
    head.extend([0x48, 0x8B, 0x54, 0x24, 0x28]); // mov rdx, [rsp+0x28] (rax)
    head.extend([0x49, 0xB8]);
    head.extend(tag.to_le_bytes()); // mov r8, tag
    head.extend([0x48, 0xB8]);
    head.extend((after as usize as u64).to_le_bytes());
    head.extend([0xFF, 0xD0]); // call after(orig_rcx, rax, tag)
    head.extend([0x48, 0x83, 0xC4, 0x28]); // add rsp, 0x28
    head.extend([0x58]); // pop rax
    head.extend([0x48, 0x83, 0xC4, 0x28]); // add rsp, 0x28
    head.extend([0xC3]); // ret
    let orig_pos = head.len();
    let rel = (orig_pos as i32) - ((call_pos + 5) as i32);
    head[call_pos + 1..call_pos + 5].copy_from_slice(&rel.to_le_bytes());
    head.extend(prologue);
    head.extend([0xFF, 0x25, 0, 0, 0, 0]);
    head.extend(((entry + prologue.len()) as u64).to_le_bytes());
    let thunk = alloc_sealed(entry, &head)?;
    let mut new = vec![0xE9];
    new.extend(rel32(entry + 5, thunk)?);
    new.resize(prologue.len(), 0x90);
    Ok(Patch { at: entry, expected: found, new, what })
}

pub fn undo(p: &Patch) -> Patch {
    Patch { at: p.at, expected: p.new.clone(), new: p.expected.clone(), what: p.what }
}

#[derive(Debug, Clone)]
pub enum WriteOk {
    Wrote { suspended: usize },
}

#[derive(Debug, Clone)]
pub struct WriteFail {
    pub reason: String,
    pub wrote: usize,
    pub total: usize,
    pub modified: bool,
}

impl std::fmt::Display for WriteFail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({}/{})", self.reason, self.wrote, self.total)
    }
}

pub fn outcome_of(r: Result<WriteOk, WriteFail>) -> crate::install_state::Outcome {
    match r {
        Ok(_) => crate::install_state::Outcome::Clean,
        Err(f) if !f.modified => crate::install_state::Outcome::FailedBefore(f.reason),
        Err(f) => crate::install_state::Outcome::FailedModified(f.reason),
    }
}

pub fn write_live(patches: &[Patch]) -> Result<WriteOk, WriteFail> {
    for (i, p) in patches.iter().enumerate() {
        let mut cur = vec![0u8; p.expected.len()];
        if !crate::mem::bytes(p.at, &mut cur) || cur != p.expected {
            return Err(WriteFail {
                reason: format!("{}: bytes mismatch at {:#x}", p.what, p.at),
                wrote: i,
                total: patches.len(),
                modified: i > 0,
            });
        }
        unsafe {
            pengvin_linux::mem::patch_reporting(p.at, p.new.len(), |entry| {
                entry.copy_from_slice(&p.new);
            })
            .map_err(|e| WriteFail {
                reason: format!("{}: patch failed: {}", p.what, e.source),
                wrote: i,
                total: patches.len(),
                modified: true,
            })?;
        }
    }
    Ok(WriteOk::Wrote { suspended: 0 })
}

pub fn recover_stuck() -> usize {
    0
}

pub fn stuck_count() -> usize {
    0
}

#[cfg(test)]
mod thunk_tests {
    use super::*;

    #[test]
    fn skippable_before_thunk_emits_test_jz_ret_before_resume() {
        let plain = before_thunk(0x1122_3344_5566_7788, &[], 0xAABB_CCDD_EEFF_0011, false);
        let skip = before_thunk(0x1122_3344_5566_7788, &[], 0xAABB_CCDD_EEFF_0011, true);
        assert_eq!(skip.len(), plain.len() + 6);
        let at = plain.len() - 14;
        assert_eq!(plain[at - 1], 0x9D); // popfq
        assert_eq!(&skip[at..at + 6], &[0x48, 0x85, 0xC0, 0x74, 0x01, 0xC3]);
        assert_eq!(&skip[at + 6..], &plain[at..]);
    }

    #[test]
    fn aligned_thunk_emits_stack_alignment_around_call() {
        let unaligned = thunk(0x1122_3344, &[0x90; 5], 0x5566_7788, false, false);
        let aligned = thunk(0x1122_3344, &[0x90; 5], 0x5566_7788, false, true);
        // mov rax, rsp (3) + and rsp, -16 (4) + sub rsp, 0x30 (4) + mov [rsp+0x28], rax (5) + mov rsp, [rsp+0x28] (5) = 21 bytes
        assert_eq!(aligned.len(), unaligned.len() + 21);
        assert!(aligned.windows(4).any(|w| w == [0x48, 0x83, 0xE4, 0xF0]));
        assert!(aligned.windows(5).any(|w| w == [0x48, 0x8B, 0x64, 0x24, 0x28]));
    }
}
