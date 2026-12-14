use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::offset_of;
use std::ops::Range;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering, fence};
use std::sync::{Arc, Mutex, OnceLock};

use anyhow::{Result, anyhow};
use pengvin_mod::hooks::{CallbackEx, HookEx, RegsEx};
use pengvin_mod::{Before, Hook, Regs};

use crate::near;
use crate::x86_decode::{Flow, decode_insn};

const MAX_ENTRY_PROLOGUE: usize = 32;
#[allow(dead_code)]
const MIN_VALID_ADDR: usize = 0x1_0000;

const V1_REGS_OFFSET: usize = offset_of!(RegsEx, r11);
const _: () = {
    assert!(size_of::<RegsEx>() == 0x190);
    assert!(offset_of!(RegsEx, xmm) == 0x000);
    assert!(offset_of!(RegsEx, rsp) == 0x100);
    assert!(offset_of!(RegsEx, r15) == 0x108);
    assert!(offset_of!(RegsEx, rax) == 0x178);
    assert!(offset_of!(RegsEx, flags) == 0x180);
    assert!(offset_of!(RegsEx, ret) == 0x188);
    assert!(V1_REGS_OFFSET == 0x148);
    assert!(V1_REGS_OFFSET + size_of::<Regs>() == size_of::<RegsEx>());
};

static APPLIED_TRAMPOLINES: OnceLock<Mutex<HashMap<usize, usize>>> = OnceLock::new();
static RUNTIME_HOOKS: OnceLock<RuntimeHooks> = OnceLock::new();

fn applied_trampolines() -> &'static Mutex<HashMap<usize, usize>> {
    APPLIED_TRAMPOLINES.get_or_init(|| Mutex::new(HashMap::new()))
}

fn runtime_hooks() -> &'static RuntimeHooks {
    RUNTIME_HOOKS.get_or_init(RuntimeHooks::new)
}

/// Returns the callable original-prologue trampoline address for `address`, if either a staged
/// entry hook (post-`Changes::apply`) or an active runtime detour is installed there.
#[allow(dead_code)]
pub fn trampoline_for(address: usize) -> Option<usize> {
    if let Some(addr) = runtime_hooks().trampoline(address) {
        return Some(addr);
    }
    applied_trampolines()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&address)
        .copied()
}

/// Allocates a read-execute Win64 stub within ±2 GiB of `[base, base + image_size)`.
#[allow(dead_code)]
pub fn alloc_near_stub(base: usize, image_size: usize, code: &[u8]) -> Option<usize> {
    if code.is_empty() {
        return None;
    }
    let end = base.checked_add(image_size)?;
    near::place_near_reaching("native mod stub", base..end, code)
}

#[derive(Clone, Copy)]
enum BeforeCallback {
    V1(Before),
    V2(CallbackEx),
}

#[derive(Clone, Copy)]
struct HookEntry {
    before: Option<BeforeCallback>,
    after: Option<CallbackEx>,
    gate: *const u64,
    skippable: bool,
}

impl HookEntry {
    fn is_enabled(&self) -> bool {
        self.gate.is_null() || {
            // SAFETY: non-null gates point to aligned, process-lifetime atomic words.
            unsafe { (*self.gate.cast::<AtomicU64>()).load(Ordering::Acquire) != 0 }
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
enum PrologueInsn {
    /// Non-RIP-relative sequential instruction copied verbatim.
    Raw(Vec<u8>),
    /// RIP-relative sequential instruction with a 4-byte displacement at `disp_offset`.
    RipRel {
        bytes: Vec<u8>,
        disp_offset: usize,
        aimed: usize,
    },
    /// Relative unconditional jump (`eb rel8` or `e9 rel32`) targeting outside the prologue.
    Jmp { aimed: usize },
    /// Relative conditional jump (`70..7f rel8` or `0f 80..8f rel32`) targeting outside the prologue.
    Jcc { cc: u8, aimed: usize },
    /// Direct relative call (`e8 rel32`) targeting outside the prologue.
    Call { aimed: usize },
}

#[derive(PartialEq, Eq)]
enum SiteKind {
    Entry { prologue: Vec<PrologueInsn> },
    Call { target: usize },
}

enum EditKind {
    Patch {
        replacement: Vec<u8>,
    },
    Hook {
        kind: SiteKind,
        hooks: Vec<HookEntry>,
        trampoline_slots: Vec<Arc<AtomicUsize>>,
    },
}

struct Edit {
    at: Range<usize>,
    expected: Vec<u8>,
    kind: EditKind,
}

pub(super) struct Changes {
    image: Range<usize>,
    edits: Vec<Edit>,
}

impl Changes {
    pub(super) fn new(base: usize, size: u32) -> Self {
        Self {
            image: base..base + size as usize,
            edits: Vec::new(),
        }
    }

    /// Returns the callable original trampoline for `address` if already emitted (via
    /// [`Changes::apply`] or an active runtime detour).
    #[allow(dead_code)]
    pub(super) fn entry_trampoline(&self, address: usize) -> Option<usize> {
        if let Some(edit) = self.edits.iter().find(|e| e.at.start == address)
            && let EditKind::Hook {
                kind: SiteKind::Entry { .. },
                trampoline_slots,
                ..
            } = &edit.kind
            && let Some(addr) = trampoline_slots
                .iter()
                .map(|slot| slot.load(Ordering::Acquire))
                .find(|&addr| addr != 0)
        {
            return Some(addr);
        }
        trampoline_for(address)
    }

    /// Attaches a trampoline slot to an already-staged entry hook at `address`. Once
    /// [`Changes::apply`] emits the stub, the slot is populated with the relocated original
    /// prologue + `jmp target + len` address (`Ordering::Release`).
    #[allow(dead_code)]
    pub(super) fn trampoline_slot(&mut self, address: usize) -> Option<Arc<AtomicUsize>> {
        let edit = self.edits.iter_mut().find(|e| e.at.start == address)?;
        let EditKind::Hook {
            kind: SiteKind::Entry { .. },
            trampoline_slots,
            ..
        } = &mut edit.kind
        else {
            return None;
        };
        let slot = Arc::new(AtomicUsize::new(0));
        trampoline_slots.push(Arc::clone(&slot));
        Some(slot)
    }

    /// Stages an extended entry hook and binds `out_original` so [`Changes::apply`] publishes
    /// the callable original-prologue trampoline before patching the entry point.
    #[allow(dead_code)]
    pub(super) fn stage_ex_with_trampoline(
        &mut self,
        address: usize,
        old: &[u8],
        hook: &HookEx,
        out_original: Arc<AtomicUsize>,
    ) -> bool {
        if hook.call_target != 0 || (hook.size as usize) < size_of::<HookEx>() {
            return false;
        }
        self.stage_hook(
            address,
            old.as_ptr(),
            old.len(),
            0,
            HookEntry {
                before: hook.before.map(BeforeCallback::V2),
                after: hook.after,
                gate: hook.gate,
                skippable: hook.skippable,
            },
            Some(out_original),
        )
    }

    fn stage_patch(&mut self, address: usize, expected: &[u8], replacement: &[u8]) -> bool {
        if expected.is_empty() || expected.len() != replacement.len() {
            return false;
        }
        let Some(end) = address.checked_add(expected.len()) else {
            return false;
        };
        if address < self.image.start
            || end > self.image.end
            || self
                .edits
                .iter()
                .any(|e| address < e.at.end && e.at.start < end)
        {
            return false;
        }
        if !matches_title(address, expected) {
            return false;
        }
        self.edits.push(Edit {
            at: address..end,
            expected: expected.to_vec(),
            kind: EditKind::Patch {
                replacement: replacement.to_vec(),
            },
        });
        true
    }

    fn stage_hook(
        &mut self,
        address: usize,
        old: *const u8,
        len: usize,
        call_target: usize,
        entry: HookEntry,
        out_original: Option<Arc<AtomicUsize>>,
    ) -> bool {
        if entry.before.is_none() && entry.after.is_none() {
            return false;
        }
        if entry.skippable && entry.before.is_none() {
            return false;
        }
        let mut call_bytes;
        let (expected, site_kind) = if call_target != 0 {
            if !self.image.contains(&address) || !self.image.contains(&call_target) {
                return false;
            }
            let Some(bytes) = near::jump(address, call_target) else {
                return false;
            };
            call_bytes = bytes;
            call_bytes[0] = 0xe8;
            (
                &call_bytes[..],
                SiteKind::Call {
                    target: call_target,
                },
            )
        } else {
            if !(5..=MAX_ENTRY_PROLOGUE).contains(&len) || old.is_null() {
                return false;
            }
            // SAFETY: the caller lends `len` readable bytes at non-null `old` until return.
            let bytes = unsafe { std::slice::from_raw_parts(old, len) };
            let Some(prologue) = decode_prologue(address, bytes) else {
                return false;
            };
            (bytes, SiteKind::Entry { prologue })
        };

        let Some(end) = address.checked_add(expected.len()) else {
            return false;
        };
        if address < self.image.start || end > self.image.end {
            return false;
        }
        let range = address..end;
        if let Some(existing) = self.edits.iter_mut().find(|e| e.at == range) {
            let EditKind::Hook {
                kind,
                hooks,
                trampoline_slots,
            } = &mut existing.kind
            else {
                return false;
            };
            if *kind != site_kind || existing.expected != expected {
                return false;
            }
            hooks.push(entry);
            if let Some(slot) = out_original {
                trampoline_slots.push(slot);
            }
            return true;
        }
        if self
            .edits
            .iter()
            .any(|e| address < e.at.end && e.at.start < end)
        {
            return false;
        }
        if !matches_title(address, expected) {
            return false;
        }
        let mut trampoline_slots = Vec::new();
        if let Some(slot) = out_original {
            trampoline_slots.push(slot);
        }
        self.edits.push(Edit {
            at: range,
            expected: expected.to_vec(),
            kind: EditKind::Hook {
                kind: site_kind,
                hooks: vec![entry],
                trampoline_slots,
            },
        });
        true
    }

    /// # Safety
    /// The image is still idle. Stop the launch if even one write fails.
    pub(super) unsafe fn apply(self) -> Result<()> {
        let mut prepared = Vec::with_capacity(self.edits.len());
        let mut allocated_sites = Vec::new();
        let mut trampolines_to_publish = Vec::new();
        for edit in self.edits {
            let replacement = match edit.kind {
                EditKind::Patch { replacement } => replacement,
                EditKind::Hook {
                    kind,
                    hooks,
                    trampoline_slots,
                } => {
                    let Some((bytes, site, trampoline)) =
                        build_site(&edit.at, &edit.expected, kind, hooks)
                    else {
                        for ptr in allocated_sites {
                            // SAFETY: no patch was applied yet, so nothing can reach these sites.
                            unsafe { drop(Box::from_raw(ptr)) };
                        }
                        return Err(anyhow!(
                            "could not emit near hook stub for {:#x}",
                            edit.at.start
                        ));
                    };
                    allocated_sites.push(site);
                    if let Some(trampoline_addr) = trampoline {
                        trampolines_to_publish.push((
                            edit.at.start,
                            trampoline_addr,
                            trampoline_slots,
                        ));
                    }
                    bytes
                }
            };
            prepared.push((edit.at.start, edit.expected, replacement));
        }
        if !trampolines_to_publish.is_empty() {
            let mut registry = applied_trampolines()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            for (target, trampoline_addr, slots) in trampolines_to_publish {
                for slot in slots {
                    slot.store(trampoline_addr, Ordering::Release);
                }
                registry.insert(target, trampoline_addr);
            }
        }
        for (at, expected, replacement) in prepared {
            // SAFETY: staging checked this range and prepared valid replacement code.
            unsafe { crate::detour::patch(at, &expected, &replacement) }?;
        }
        Ok(())
    }
}

fn matches_title(address: usize, expected: &[u8]) -> bool {
    let mut found = vec![0; expected.len()];
    crate::title_read::read(address as u64, &mut found) && found == expected
}

fn strip_branch_prefixes(bytes: &[u8]) -> Option<&[u8]> {
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        match b {
            0x66 | 0x67 => return None,
            0x26 | 0x2E | 0x36 | 0x3E | 0x64 | 0x65 | 0xF0 | 0xF2 | 0xF3 | 0x40..=0x4F => {
                i += 1;
            }
            _ => break,
        }
    }
    Some(&bytes[i..])
}

fn decode_prologue(address: usize, expected: &[u8]) -> Option<Vec<PrologueInsn>> {
    let prologue_end = address.checked_add(expected.len())?;
    let prologue_range = address..prologue_end;
    let mut offset = 0;
    let mut out = Vec::new();
    while offset < expected.len() {
        let ip = address.checked_add(offset)? as u64;
        let insn = decode_insn(&expected[offset..], ip)?;
        let insn_end = offset.checked_add(insn.len)?;
        if insn_end > expected.len() {
            return None;
        }
        let raw = &expected[offset..insn_end];
        match insn.flow {
            Flow::Next => {
                if insn.is_ip_rel {
                    if insn.disp_size != 4 {
                        return None;
                    }
                    let disp_offset = insn.disp_offset as usize;
                    if disp_offset + 4 > insn.len {
                        return None;
                    }
                    let aimed = ip
                        .checked_add(insn.len as u64)?
                        .checked_add_signed(insn.disp)? as usize;
                    out.push(PrologueInsn::RipRel {
                        bytes: raw.to_vec(),
                        disp_offset,
                        aimed,
                    });
                } else {
                    out.push(PrologueInsn::Raw(raw.to_vec()));
                }
            }
            Flow::UnconditionalBranch => {
                let aimed = insn.branch_target as usize;
                if prologue_range.contains(&aimed) {
                    return None;
                }
                let op = *strip_branch_prefixes(raw)?.first()?;
                if !matches!(op, 0xEB | 0xE9) {
                    return None;
                }
                out.push(PrologueInsn::Jmp { aimed });
            }
            Flow::ConditionalBranch => {
                let aimed = insn.branch_target as usize;
                if prologue_range.contains(&aimed) {
                    return None;
                }
                let tail = strip_branch_prefixes(raw)?;
                let cc = match tail {
                    [op @ 0x70..=0x7F, _] => op & 0x0F,
                    [0x0F, op2 @ 0x80..=0x8F, _, _, _, _] => op2 & 0x0F,
                    _ => return None,
                };
                out.push(PrologueInsn::Jcc { cc, aimed });
            }
            Flow::DirectCall => {
                let aimed = insn.branch_target as usize;
                if prologue_range.contains(&aimed) {
                    return None;
                }
                let op = *strip_branch_prefixes(raw)?.first()?;
                if op != 0xE8 {
                    return None;
                }
                out.push(PrologueInsn::Call { aimed });
            }
            Flow::Return | Flow::Other => return None,
        }
        offset = insn_end;
    }
    (offset == expected.len()).then_some(out)
}

fn prologue_reach(at: Range<usize>, prologue: &[PrologueInsn]) -> Range<usize> {
    prologue.iter().fold(at, |r, insn| match *insn {
        PrologueInsn::Raw(_) => r,
        PrologueInsn::RipRel { aimed, .. } => {
            r.start.min(aimed)..r.end.max(aimed.saturating_add(4))
        }
        PrologueInsn::Jmp { aimed }
        | PrologueInsn::Jcc { aimed, .. }
        | PrologueInsn::Call { aimed } => r.start.min(aimed)..r.end.max(aimed.saturating_add(1)),
    })
}

fn emit_relocated_prologue(
    stub_base: usize,
    prologue: &[PrologueInsn],
    c: &mut Vec<u8>,
) -> Option<()> {
    for insn in prologue {
        let emit_ip = stub_base.checked_add(c.len())?;
        match insn {
            PrologueInsn::Raw(bytes) => c.extend_from_slice(bytes),
            PrologueInsn::RipRel {
                bytes,
                disp_offset,
                aimed,
            } => {
                let start = c.len();
                c.extend_from_slice(bytes);
                let new_next_ip = emit_ip.checked_add(bytes.len())?;
                let new_disp = i32::try_from(*aimed as i64 - new_next_ip as i64).ok()?;
                c[start + disp_offset..start + disp_offset + 4]
                    .copy_from_slice(&new_disp.to_le_bytes());
            }
            PrologueInsn::Jmp { aimed } => {
                let new_next_ip = emit_ip.checked_add(5)?;
                if let Ok(rel) = i32::try_from(*aimed as i64 - new_next_ip as i64) {
                    c.push(0xE9);
                    c.extend_from_slice(&rel.to_le_bytes());
                } else {
                    c.extend_from_slice(&near::absolute_jump(*aimed));
                }
            }
            PrologueInsn::Jcc { cc, aimed } => {
                let new_next_ip = emit_ip.checked_add(6)?;
                if let Ok(rel) = i32::try_from(*aimed as i64 - new_next_ip as i64) {
                    c.extend_from_slice(&[0x0F, 0x80 | (*cc & 0x0F)]);
                    c.extend_from_slice(&rel.to_le_bytes());
                } else {
                    // Inverted short jcc over 14-byte absolute jump:
                    //   j!cc +14; jmp qword ptr [rip+0]; dq aimed
                    c.extend_from_slice(&[0x70 | ((*cc ^ 1) & 0x0F), 14]);
                    c.extend_from_slice(&near::absolute_jump(*aimed));
                }
            }
            PrologueInsn::Call { aimed } => {
                let new_next_ip = emit_ip.checked_add(5)?;
                if let Ok(rel) = i32::try_from(*aimed as i64 - new_next_ip as i64) {
                    c.push(0xE8);
                    c.extend_from_slice(&rel.to_le_bytes());
                } else {
                    // call qword ptr [rip + 2]; jmp short +8; dq aimed
                    c.extend_from_slice(&[0xFF, 0x15, 0x02, 0x00, 0x00, 0x00, 0xEB, 0x08]);
                    c.extend_from_slice(&(*aimed as u64).to_le_bytes());
                }
            }
        }
    }
    Some(())
}

pub(super) unsafe extern "C" fn stage(
    context: *mut c_void,
    address: usize,
    old: *const u8,
    len: usize,
    new: *const u8,
    hook: *const Hook,
) -> bool {
    if context.is_null() {
        return false;
    }
    // SAFETY: initialization exclusively borrows the batch. The mod lends either a
    // hook descriptor or a pair of equally sized buffers until return.
    let changes = unsafe { &mut *context.cast::<Changes>() };
    if let Some(hook) = unsafe { hook.as_ref() } {
        changes.stage_hook(
            address,
            old,
            len,
            hook.call_target,
            HookEntry {
                before: Some(BeforeCallback::V1(hook.before)),
                after: None,
                gate: hook.gate,
                skippable: hook.skippable,
            },
            None,
        )
    } else {
        if len == 0 || old.is_null() || new.is_null() {
            return false;
        }
        // SAFETY: non-null `old` and `new` point to `len` borrowed bytes for this call.
        let (expected, replacement) = unsafe {
            (
                std::slice::from_raw_parts(old, len),
                std::slice::from_raw_parts(new, len),
            )
        };
        changes.stage_patch(address, expected, replacement)
    }
}

pub(super) unsafe extern "C" fn stage_ex(
    context: *mut c_void,
    address: usize,
    old: *const u8,
    len: usize,
    hook: *const HookEx,
) -> bool {
    if context.is_null() || hook.is_null() {
        return false;
    }
    // SAFETY: read the leading `size` word before dereferencing the full descriptor.
    if (unsafe { (&raw const (*hook).size).read() } as usize) < size_of::<HookEx>() {
        return false;
    }
    // SAFETY: initialization exclusively borrows the batch; `hook` covers `HookEx` until return.
    let hook = unsafe { &*hook };
    let changes = unsafe { &mut *context.cast::<Changes>() };
    changes.stage_hook(
        address,
        old,
        len,
        hook.call_target,
        HookEntry {
            before: hook.before.map(BeforeCallback::V2),
            after: hook.after,
            gate: hook.gate,
            skippable: hook.skippable,
        },
        None,
    )
}

struct Site {
    hooks: Vec<HookEntry>,
    after_stub: AtomicUsize,
}

#[derive(Clone, Copy)]
struct ReturnFrame {
    ret: u64,
    after_mask: u64,
}

thread_local! {
    static SHADOW_RET: RefCell<Vec<ReturnFrame>> = const { RefCell::new(Vec::new()) };
}

unsafe extern "win64" fn dispatch_before(site: *const Site, regs: *mut RegsEx) -> u64 {
    // SAFETY: `site` is a pinned `Site` allocated by `build_site`; `regs` points to the
    // current thread's `RegsEx` frame on the stack. Keep `regs` as a raw pointer across
    // callbacks so v1 `Regs` tail projection retains full stack provenance.
    let site = unsafe { &*site };
    let mut after_mask = 0u64;
    let mut any_extra_after = false;
    for (idx, hook) in site.hooks.iter().enumerate() {
        if !hook.is_enabled() {
            continue;
        }
        if let Some(before) = hook.before {
            match before {
                BeforeCallback::V1(cb) => {
                    // SAFETY: `RegsEx` ends at `0x148..0x190` with the exact layout of `Regs`,
                    // followed on the title stack by shadow space and stack arguments.
                    let v1 = unsafe { regs.cast::<u8>().add(V1_REGS_OFFSET).cast::<Regs>() };
                    unsafe { cb(v1) };
                }
                BeforeCallback::V2(cb) => {
                    unsafe { cb(regs) };
                }
            }
            if hook.skippable && unsafe { (*regs).rax } != 0 {
                return 1;
            }
        }
        if hook.after.is_some() && hook.is_enabled() {
            if idx < 64 {
                after_mask |= 1u64 << idx;
            } else {
                any_extra_after = true;
            }
        }
    }
    if after_mask != 0 || any_extra_after {
        let after_stub = site.after_stub.load(Ordering::Acquire);
        debug_assert_ne!(after_stub, 0);
        // SAFETY: `regs` is valid and unaliased on this thread's stack.
        let orig_ret = unsafe { (*regs).ret };
        if SHADOW_RET
            .try_with(|stack| {
                stack.borrow_mut().push(ReturnFrame {
                    ret: orig_ret,
                    after_mask,
                });
            })
            .is_ok()
        {
            // SAFETY: replacing `[entry_rsp]` in-place preserves `RSP` and all stack arguments.
            unsafe { (*regs).ret = after_stub as u64 };
        }
    }
    0
}

unsafe extern "win64" fn dispatch_after(site: *const Site, regs: *mut RegsEx) {
    // SAFETY: `site` is a pinned `Site`; `regs` is this thread's saved `RegsEx` frame.
    let site = unsafe { &*site };
    let frame = SHADOW_RET
        .with(|stack| stack.borrow_mut().pop())
        .expect("hook shadow return stack underflow");
    // SAFETY: expose the real return address to `after` callbacks and allow overrides.
    unsafe { (*regs).ret = frame.ret };
    for (idx, hook) in site.hooks.iter().enumerate().rev() {
        let Some(after) = hook.after else {
            continue;
        };
        let active = if idx < 64 {
            (frame.after_mask & (1u64 << idx)) != 0
        } else {
            hook.is_enabled()
        };
        if active {
            unsafe { after(regs) };
        }
    }
}

fn build_site(
    at: &Range<usize>,
    expected: &[u8],
    kind: SiteKind,
    hooks: Vec<HookEntry>,
) -> Option<(Vec<u8>, *mut Site, Option<usize>)> {
    let (is_entry, prologue, resume, opcode, reach) = match &kind {
        SiteKind::Entry { prologue } => {
            let reach = prologue_reach(at.clone(), prologue);
            (true, &prologue[..], at.end, 0xe9, reach)
        }
        SiteKind::Call { target } => (false, &[][..], *target, 0xe8, at.clone()),
    };

    let site = Box::into_raw(Box::new(Site {
        hooks,
        after_stub: AtomicUsize::new(0),
    }));
    let trampoline = Cell::new(0usize);
    let jump = near::emit_near_stub_reaching("native mod", at.start, reach, |stub_base| {
        let (code, trampoline_addr) = emit_thunk(stub_base, site, prologue, resume)?;
        trampoline.set(trampoline_addr);
        Some(code)
    });
    let Some(jump) = jump else {
        // SAFETY: stub emission failed and unmapped its page; nothing holds `site`.
        unsafe { drop(Box::from_raw(site)) };
        return None;
    };
    let mut patch = jump.to_vec();
    patch[0] = opcode;
    patch.resize(expected.len(), 0x90);
    let trampoline_opt = is_entry.then(|| trampoline.get()).filter(|&a| a != 0);
    Some((patch, site, trampoline_opt))
}

const PUSH_GPRS: &[u8] = &[
    0x9C, // pushfq          -> 0x180 (flags)
    0x50, // push rax        -> 0x178 (rax)
    0x51, // push rcx        -> 0x170 (rcx)
    0x52, // push rdx        -> 0x168 (rdx)
    0x41, 0x50, // push r8   -> 0x160 (r8)
    0x41, 0x51, // push r9   -> 0x158 (r9)
    0x41, 0x52, // push r10  -> 0x150 (r10)
    0x41, 0x53, // push r11  -> 0x148 (r11)
    0x53, // push rbx        -> 0x140 (rbx)
    0x56, // push rsi        -> 0x138 (rsi)
    0x57, // push rdi        -> 0x130 (rdi)
    0x55, // push rbp        -> 0x128 (rbp)
    0x41, 0x54, // push r12  -> 0x120 (r12)
    0x41, 0x55, // push r13  -> 0x118 (r13)
    0x41, 0x56, // push r14  -> 0x110 (r14)
    0x41, 0x57, // push r15  -> 0x108 (r15)
];

const POP_GPRS: &[u8] = &[
    0x41, 0x5F, // pop r15   <- 0x108
    0x41, 0x5E, // pop r14   <- 0x110
    0x41, 0x5D, // pop r13   <- 0x118
    0x41, 0x5C, // pop r12   <- 0x120
    0x5D, // pop rbp         <- 0x128
    0x5F, // pop rdi         <- 0x130
    0x5E, // pop rsi         <- 0x138
    0x5B, // pop rbx         <- 0x140
    0x41, 0x5B, // pop r11   <- 0x148
    0x41, 0x5A, // pop r10   <- 0x150
    0x41, 0x59, // pop r9    <- 0x158
    0x41, 0x58, // pop r8    <- 0x160
    0x5A, // pop rdx         <- 0x168
    0x59, // pop rcx         <- 0x170
    0x58, // pop rax         <- 0x178
    0x9D, // popfq           <- 0x180
];

fn emit_xmm_op(c: &mut Vec<u8>, opcode_second: u8) {
    for x in 0..16u8 {
        if x >= 8 {
            c.push(0x44); // REX.R
        }
        c.extend([0x0F, opcode_second]);
        let reg_bits = (x & 7) << 3;
        let disp = (x as u32) * 0x10;
        if disp < 0x80 {
            c.extend([0x44 | reg_bits, 0x24, disp as u8]);
        } else {
            c.extend([0x84 | reg_bits, 0x24]);
            c.extend(disp.to_le_bytes());
        }
    }
}

fn emit_save_regs(c: &mut Vec<u8>) {
    c.extend_from_slice(PUSH_GPRS);
    c.extend([0x48, 0x8D, 0x84, 0x24, 0x80, 0, 0, 0]); // lea rax, [rsp + 0x80]
    c.push(0x50); // push rax -> 0x100 (rsp)
    c.extend([0x48, 0x81, 0xEC, 0x00, 0x01, 0, 0]); // sub rsp, 0x100
    emit_xmm_op(c, 0x11); // movups [rsp + 0x10*N], xmmN
}

fn emit_restore_regs(c: &mut Vec<u8>) {
    emit_xmm_op(c, 0x10); // movups xmmN, [rsp + 0x10*N]
    c.extend([0x48, 0x81, 0xC4, 0x08, 0x01, 0, 0]); // add rsp, 0x108 (skips xmm + rsp)
    c.extend_from_slice(POP_GPRS);
}

fn emit_dispatch_call(c: &mut Vec<u8>, site_ptr: usize, helper: usize) {
    c.extend([0x48, 0x89, 0xE5]); // mov rbp, rsp
    c.extend([0x48, 0x83, 0xE4, 0xF0]); // and rsp, -16
    c.extend([0x48, 0x83, 0xEC, 0x20]); // sub rsp, 0x20 (Win64 shadow space)
    c.extend([0x48, 0xB9]);
    c.extend((site_ptr as u64).to_le_bytes()); // movabs rcx, site_ptr
    c.extend([0x48, 0x89, 0xEA]); // mov rdx, rbp (regs: *mut RegsEx)
    c.extend([0x48, 0xB8]);
    c.extend((helper as u64).to_le_bytes()); // movabs rax, helper
    c.extend([0xFF, 0xD0]); // call rax
    c.extend([0x48, 0x89, 0xEC]); // mov rsp, rbp
}

fn emit_thunk(
    stub_base: usize,
    site: *mut Site,
    prologue: &[PrologueInsn],
    resume: usize,
) -> Option<(Vec<u8>, usize)> {
    // SAFETY: `site` was just allocated by `build_site` and is only read/updated via shared access.
    let site_ref = unsafe { &*site };
    let hooks = &site_ref.hooks;
    let any_skippable = hooks.iter().any(|h| h.skippable);
    let any_after = hooks.iter().any(|h| h.after.is_some());
    let all_gated =
        !hooks.is_empty() && hooks.len() <= 16 && hooks.iter().all(|h| !h.gate.is_null());

    let mut c = Vec::with_capacity(1024);
    let mut active_jumps = Vec::new();
    let mut bypass_jump = None;

    if all_gated {
        c.extend([0x50, 0x9C]); // push rax; pushfq
        for hook in hooks {
            c.extend([0x48, 0xB8]);
            c.extend((hook.gate as u64).to_le_bytes()); // movabs rax, gate
            c.extend([0x48, 0x83, 0x38, 0x00]); // cmp qword ptr [rax], 0
            c.extend([0x0F, 0x85, 0, 0, 0, 0]); // jne .Lactive
            active_jumps.push(c.len());
        }
        c.extend([0x9D, 0x58]); // popfq; pop rax
        c.extend([0xE9, 0, 0, 0, 0]); // jmp .Ltail
        bypass_jump = Some(c.len());

        let active_pos = c.len();
        for jne_end in active_jumps {
            let rel = i32::try_from(active_pos - jne_end).ok()?;
            c[jne_end - 4..jne_end].copy_from_slice(&rel.to_le_bytes());
        }
        c.extend([0x9D, 0x58]); // popfq; pop rax
    }

    emit_save_regs(&mut c);
    emit_dispatch_call(&mut c, site as usize, dispatch_before as *const () as usize);

    let mut skip_jump = None;
    if any_skippable {
        c.extend([0x48, 0x85, 0xC0]); // test rax, rax
        c.extend([0x0F, 0x85, 0, 0, 0, 0]); // jnz .Lskip_restore
        skip_jump = Some(c.len());
    }

    emit_restore_regs(&mut c);

    let tail_pos = c.len();
    if let Some(jmp_end) = bypass_jump {
        let rel = i32::try_from(tail_pos - jmp_end).ok()?;
        c[jmp_end - 4..jmp_end].copy_from_slice(&rel.to_le_bytes());
    }

    let trampoline_addr = stub_base.checked_add(c.len())?;
    emit_relocated_prologue(stub_base, prologue, &mut c)?;
    c.extend(near::absolute_jump(resume));

    if let Some(jnz_end) = skip_jump {
        let skip_pos = c.len();
        let rel = i32::try_from(skip_pos - jnz_end).ok()?;
        c[jnz_end - 4..jnz_end].copy_from_slice(&rel.to_le_bytes());
        emit_restore_regs(&mut c);
        c.push(0xC3); // ret
    }

    if any_after {
        let after_pos = c.len();
        let after_addr = stub_base.checked_add(after_pos)?;
        site_ref.after_stub.store(after_addr, Ordering::Release);
        c.extend([0x6A, 0x00]); // push 0 (return slot at [entry_rsp])
        emit_save_regs(&mut c);
        emit_dispatch_call(&mut c, site as usize, dispatch_after as *const () as usize);
        emit_restore_regs(&mut c);
        c.push(0xC3); // ret
    }

    Some((c, trampoline_addr))
}

// ---------------------------------------------------------------------------
// Runtime dynamic detours
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeDetour {
    pub owner: usize,
    pub target: usize,
    pub detour: usize,
    pub trampoline: usize,
    pub original_bytes: Vec<u8>,
}

/// Thread-safe registry of dynamically installed runtime function detours.
pub struct RuntimeHooks {
    active: Mutex<HashMap<usize, RuntimeDetour>>,
}

#[allow(dead_code)]
impl RuntimeHooks {
    pub fn new() -> Self {
        Self {
            active: Mutex::new(HashMap::new()),
        }
    }

    pub fn install(
        &self,
        target: usize,
        detour: usize,
        expected: Option<&[u8]>,
    ) -> std::result::Result<RuntimeDetour, &'static str> {
        self.install_owned(0, target, detour, expected)
    }

    pub fn install_owned(
        &self,
        owner: usize,
        target: usize,
        detour: usize,
        expected: Option<&[u8]>,
    ) -> std::result::Result<RuntimeDetour, &'static str> {
        if target < MIN_VALID_ADDR || detour < MIN_VALID_ADDR {
            return Err("invalid target or detour address");
        }
        let mut active = self.active.lock().unwrap_or_else(|e| e.into_inner());
        let original_bytes = match expected {
            Some(exp) => {
                if !(5..=MAX_ENTRY_PROLOGUE).contains(&exp.len()) {
                    return Err("invalid prologue length");
                }
                if !matches_title(target, exp) {
                    return Err("target bytes do not match expected prologue");
                }
                exp.to_vec()
            }
            None => read_auto_prologue(target)?,
        };
        let len = original_bytes.len();
        let end = target.checked_add(len).ok_or("target range overflow")?;
        if active.values().any(|existing| {
            let existing_end = existing.target.saturating_add(existing.original_bytes.len());
            target < existing_end && existing.target < end
        }) {
            return Err("target overlaps an active runtime detour");
        }

        let prologue =
            decode_prologue(target, &original_bytes).ok_or("prologue cannot be relocated")?;
        let reach = prologue_reach(target..end, &prologue);
        let trampoline = Cell::new(0usize);
        let jump = near::emit_near_stub_reaching("runtime detour", target, reach, |stub_base| {
            let mut c = Vec::with_capacity(128);
            // Relay at stub_base + 0: jmp [rip+0]; dq detour (14 bytes)
            c.extend_from_slice(&near::absolute_jump(detour));
            let tramp_addr = stub_base.checked_add(c.len())?;
            emit_relocated_prologue(stub_base, &prologue, &mut c)?;
            c.extend_from_slice(&near::absolute_jump(end));
            trampoline.set(tramp_addr);
            Some(c)
        })
        .ok_or("could not allocate near runtime detour stub")?;

        let mut patch_bytes = jump.to_vec();
        patch_bytes.resize(len, 0x90);
        // SAFETY: `target..end` is verified readable code; `patch_code_atomic` temporarily opens
        // RWX, writes the leading jump atomically, flushes ordering, and restores RX.
        unsafe { patch_code_atomic(target, &patch_bytes) }
            .map_err(|_err| "failed to patch target code")?;

        let record = RuntimeDetour {
            owner,
            target,
            detour,
            trampoline: trampoline.get(),
            original_bytes,
        };
        active.insert(target, record.clone());
        Ok(record)
    }

    pub fn remove(&self, target: usize) -> bool {
        self.remove_owned(0, target)
    }

    pub fn remove_owned(&self, owner: usize, target: usize) -> bool {
        let mut active = self.active.lock().unwrap_or_else(|e| e.into_inner());
        let Some(existing) = active.get(&target) else {
            return false;
        };
        if owner != 0 && existing.owner != 0 && existing.owner != owner {
            return false;
        }
        let Some(record) = active.remove(&target) else {
            return false;
        };
        // SAFETY: restoring the exact bytes originally displaced at `target`.
        if unsafe { patch_code_atomic(target, &record.original_bytes) }.is_err() {
            active.insert(target, record);
            return false;
        }
        true
    }

    /// Removes every detour owned by a module within `[base, base + size)` or redirecting into it.
    pub fn remove_in_range(&self, base: usize, size: usize) -> usize {
        if base == 0 || size == 0 {
            return 0;
        }
        let end = base.saturating_add(size);
        let in_range = |addr: usize| addr >= base && addr < end;
        let mut active = self.active.lock().unwrap_or_else(|e| e.into_inner());
        let targets: Vec<usize> = active
            .values()
            .filter(|d| in_range(d.owner) || in_range(d.detour))
            .map(|d| d.target)
            .collect();
        let mut removed = 0;
        for target in targets {
            if let Some(record) = active.remove(&target) {
                // SAFETY: restoring the exact bytes originally displaced at `target`.
                if unsafe { patch_code_atomic(target, &record.original_bytes) }.is_ok() {
                    removed += 1;
                } else {
                    active.insert(target, record);
                }
            }
        }
        removed
    }

    pub fn trampoline(&self, target: usize) -> Option<usize> {
        self.active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&target)
            .map(|d| d.trampoline)
    }
}

impl Default for RuntimeHooks {
    fn default() -> Self {
        Self::new()
    }
}

pub fn install_runtime_detour_owned(
    owner: usize,
    target: usize,
    detour: usize,
    expected: Option<&[u8]>,
) -> std::result::Result<RuntimeDetour, &'static str> {
    runtime_hooks().install_owned(owner, target, detour, expected)
}

#[cfg(test)]
pub fn install_runtime_detour(
    target: usize,
    detour: usize,
    expected: Option<&[u8]>,
) -> std::result::Result<RuntimeDetour, &'static str> {
    runtime_hooks().install(target, detour, expected)
}

/// Removes a previously installed runtime detour at `target`, restoring its original bytes
/// atomically. Returns `false` if no active detour was registered at `target`.
pub fn remove_runtime_detour(target: usize) -> bool {
    runtime_hooks().remove(target)
}

/// Removes every runtime detour owned by or targeting `[base, base + size)`.
pub fn remove_runtime_detours_in_range(base: usize, size: usize) -> usize {
    runtime_hooks().remove_in_range(base, size)
}

#[allow(dead_code)]
fn read_auto_prologue(target: usize) -> std::result::Result<Vec<u8>, &'static str> {
    let page = pengvin_linux::mem::page_size();
    let page_rem = page - (target & (page - 1));
    let mut probe = [0u8; MAX_ENTRY_PROLOGUE];
    let probe_len = if crate::title_read::read(target as u64, &mut probe) {
        MAX_ENTRY_PROLOGUE
    } else {
        let fallback = page_rem.min(MAX_ENTRY_PROLOGUE);
        if fallback < 5 || !crate::title_read::read(target as u64, &mut probe[..fallback]) {
            return Err("target code is not readable");
        }
        fallback
    };
    let mut offset = 0usize;
    while offset < 5 {
        let ip = target.checked_add(offset).ok_or("target address overflow")? as u64;
        let insn = decode_insn(&probe[offset..probe_len], ip)
            .ok_or("could not decode target prologue")?;
        offset = offset
            .checked_add(insn.len)
            .ok_or("prologue length overflow")?;
        if offset > MAX_ENTRY_PROLOGUE || offset > probe_len {
            return Err("prologue exceeds maximum relocatable length");
        }
    }
    Ok(probe[..offset].to_vec())
}

/// Temporarily switches the page protection to RWX via `pengvin_linux::mem::patch_reporting`,
/// writes `new_bytes` with an atomic 8-byte store for the leading jump bytes, serializes
/// instruction fetch, and restores the original RX protection.
///
/// # Safety
/// `target..target + new_bytes.len()` must be mapped code with `new_bytes.len() >= 5`.
#[allow(dead_code)]
unsafe fn patch_code_atomic(target: usize, new_bytes: &[u8]) -> std::io::Result<()> {
    let page = pengvin_linux::mem::page_size();
    let len = new_bytes.len();
    // SAFETY: `patch_reporting` opens RWX (preserving EXEC so concurrent threads on the same page
    // never fault) and restores the previous mapping permissions afterwards.
    unsafe {
        pengvin_linux::mem::patch_reporting(target, len, |entry| {
            let ptr = entry.as_mut_ptr();
            if len > 8 {
                entry[8..].copy_from_slice(&new_bytes[8..]);
                fence(Ordering::SeqCst);
            }
            let can_write_qword = (target & (page - 1)) + 8 <= page;
            if len >= 8 {
                let word = u64::from_le_bytes(new_bytes[..8].try_into().expect("8 bytes"));
                // Single 8-byte store updates the 5-byte jmp + trailing bytes together.
                ptr.cast::<u64>().write_unaligned(word);
            } else if can_write_qword {
                let mut merged = ptr.cast::<u64>().read_unaligned().to_le_bytes();
                merged[..len].copy_from_slice(new_bytes);
                ptr.cast::<u64>()
                    .write_unaligned(u64::from_le_bytes(merged));
            } else {
                entry.copy_from_slice(new_bytes);
            }
            fence(Ordering::SeqCst);
        })
    }
    .map_err(|e| e.source)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pengvin_mod::Install;

    fn installer(changes: &mut Changes) -> Install {
        // SAFETY: the caller keeps this batch alive for the installation.
        unsafe { Install::new(std::ptr::from_mut(changes).cast(), stage) }
    }

    fn installer_ex(changes: &mut Changes) -> Install {
        // SAFETY: the caller keeps this batch alive for the installation.
        unsafe { Install::with_ex(std::ptr::from_mut(changes).cast(), stage, stage_ex) }
    }

    #[test]
    fn changes_are_deferred_and_cannot_overlap_or_escape_the_image() {
        let code = pengvin_linux::mem::code(&[0x90; 8]).unwrap();
        let base = code.as_ptr() as usize;
        let mut batch = Changes::new(base, 8);
        let mut install = installer(&mut batch);
        // SAFETY: private, idle test image. Invalid requests must be rejected before a write.
        unsafe {
            assert!(install.patch(base + 2, &[0x90; 2], &[0xcc; 2]));
            for (at, bytes) in [
                (base - 1, [0x90; 2]),
                (base + 7, [0x90; 2]),
                (usize::MAX, [0x90; 2]),
                (base + 1, [0x90; 2]),
                (base + 3, [0x90; 2]),
                (base + 4, [0xcc; 2]),
            ] {
                assert!(!install.patch(at, &bytes, &[0xcc; 2]));
            }
            assert!(install.patch(base + 4, &[0x90; 2], &[0xcc; 2]));
            assert_eq!(code.as_ptr().cast::<[u8; 8]>().read(), [0x90; 8]);
            batch.apply().unwrap();
            assert_eq!(
                code.as_ptr().cast::<[u8; 8]>().read(),
                [0x90, 0x90, 0xcc, 0xcc, 0xcc, 0xcc, 0x90, 0x90]
            );
        }
    }

    #[test]
    fn an_entry_rejects_truncated_internal_branch_indirect_or_returning_prologues() {
        unsafe extern "win64" fn v1(_: *mut Regs) {}
        unsafe extern "win64" fn v2(_: *mut RegsEx) {}
        let rejected: &[(&str, &[u8])] = &[
            ("truncated sub rsp, imm32", &[0x48, 0x81, 0xec, 0x08, 0x01]),
            ("internal jz into displaced prologue", &[0x74, 0x01, 0x90, 0x90, 0x90]),
            ("internal jmp into displaced prologue", &[0xeb, 0x01, 0x90, 0x90, 0x90]),
            ("unsupported jrcxz branch", &[0xe3, 0x10, 0x90, 0x90, 0x90]),
            ("RIP-relative indirect call", &[0xff, 0x15, 0, 0, 0, 0]),
            ("RIP-relative indirect jmp", &[0xff, 0x25, 0, 0, 0, 0]),
            ("near return inside prologue", &[0xc3, 0x90, 0x90, 0x90, 0x90]),
            ("too long (>32 bytes)", &[0x90; 33]),
        ];
        for (name, code) in rejected {
            let base = code.as_ptr() as usize;
            let mut batch = Changes::new(base, code.len() as u32);
            // SAFETY: the test discards the batch without applying it.
            unsafe {
                assert!(
                    !installer(&mut batch).entry(base, code, v1, None),
                    "v1 accepted {name}"
                );
                assert!(
                    !installer_ex(&mut batch).entry_ex(base, code, Some(v2), None, None),
                    "v2 accepted {name}"
                );
            }
        }
    }

    #[test]
    fn a_direct_call_can_skip_a_gated_entry_without_losing_arguments() {
        // Win64 caller reserves shadow space and calls the adjacent add function.
        let image = [
            0x48, 0x83, 0xec, 0x28, 0xe8, 5, 0, 0, 0, 0x48, 0x83, 0xc4, 0x28, 0xc3, 0x8d, 0x04,
            0x11, 0x90, 0x90, 0xc3, // lea eax,[rcx+rdx]; nop; nop; ret
        ];
        let base = pengvin_linux::mem::code(&image).unwrap().as_ptr() as usize;
        let mut batch = Changes::new(base, image.len() as u32);
        let mut install = installer(&mut batch);
        unsafe extern "win64" fn entry(regs: *mut Regs) {
            // SAFETY: the thunk passes its saved Win64 registers.
            unsafe { (*regs).rdx = 100 };
        }
        unsafe extern "win64" fn call(regs: *mut Regs) {
            // SAFETY: as above.
            let regs = unsafe { &mut *regs };
            regs.rax = if regs.rcx == 1 { 42 } else { 0 };
        }
        let gate = AtomicU64::new(0);
        // SAFETY: the test owns this function and gate until the last call. No other thread calls it.
        let add = unsafe {
            assert!(!install.entry(base + 14, &image[14..18], entry, Some(&gate)));
            assert!(install.entry(base + 14, &image[14..19], entry, Some(&gate)));
            assert!(!install.call(base + 4, base + 13, call, None, true));
            assert!(install.call(base + 4, base + 14, call, None, true));
            batch.apply().unwrap();
            std::mem::transmute::<usize, extern "win64" fn(u32, u32) -> u32>(base)
        };
        assert_eq!(add(3, 4), 7);
        gate.store(1, Ordering::Relaxed);
        assert_eq!(add(3, 4), 103);
        assert_eq!(add(1, 4), 42);
    }

    #[test]
    fn rip_relative_entry_prologue_is_relocated_and_after_mutates_return_rax() {
        let page = pengvin_linux::mem::page_size();
        let disp = i32::try_from(page as isize - 6).unwrap();
        let [d0, d1, d2, d3] = disp.to_le_bytes();
        // mov eax, [rip + disp32] (6 bytes); add eax, ecx; ret
        let code = [0x8b, 0x05, d0, d1, d2, d3, 0x01, 0xc8, 0xc3];
        let (code_ptr, data_ptr) = pengvin_linux::mem::code_with_data(&code, 4).unwrap();
        let base = code_ptr.as_ptr() as usize;
        let slot = data_ptr.as_ptr().cast::<u32>();
        // SAFETY: `code_with_data` allocated a writable data page adjacent to `code_ptr`.
        unsafe { slot.write(100) };

        unsafe extern "win64" fn before(regs: *mut RegsEx) {
            // SAFETY: saved `RegsEx` frame on the test thread stack.
            unsafe { (*regs).rcx += 10 };
        }
        unsafe extern "win64" fn after(regs: *mut RegsEx) {
            // SAFETY: as above.
            unsafe { (*regs).rax *= 3 };
        }

        let mut batch = Changes::new(base, (page + 4) as u32);
        let mut install = installer_ex(&mut batch);
        // SAFETY: 6-byte RIP-relative load is one whole sequential instruction in an idle image.
        let run = unsafe {
            assert!(install.entry_ex(base, &code[..6], Some(before), Some(after), None));
            batch.apply().unwrap();
            std::mem::transmute::<usize, extern "win64" fn(u32) -> u32>(base)
        };

        assert_eq!(run(23), 399);
        // SAFETY: exclusive test data page.
        unsafe { slot.write(200) };
        assert_eq!(run(2), 636);
    }

    #[test]
    fn call_after_hook_preserves_stack_arguments_and_mutates_xmm0() {
        let image = [
            0x48, 0x83, 0xec, 0x38, // 0..4:   sub rsp, 0x38
            0x8b, 0x44, 0x24, 0x60, // 4..8:   mov eax, [rsp + 0x60] (5th arg)
            0x89, 0x44, 0x24, 0x20, // 8..12:  mov [rsp + 0x20], eax (outgoing 5th arg)
            0xe8, 0x05, 0x00, 0x00, 0x00, // 12..17: call +5 (target = 22)
            0x48, 0x83, 0xc4, 0x38, // 17..21: add rsp, 0x38
            0xc3, // 21..22: ret
            0xf3, 0x0f, 0x58, 0x44, 0x24, 0x28, // 22..28: addss xmm0, [rsp + 0x28]
            0xc3, // 28..29: ret
        ];
        let base = pengvin_linux::mem::code(&image).unwrap().as_ptr() as usize;
        let mut batch = Changes::new(base, image.len() as u32);
        let mut install = installer_ex(&mut batch);

        unsafe extern "win64" fn before(regs: *mut RegsEx) {
            // SAFETY: `regs` is the active frame; `[regs.rsp + 0x28]` is the outgoing 5th argument.
            let regs = unsafe { &mut *regs };
            let fifth = unsafe {
                (regs.rsp as *const u8)
                    .add(0x28)
                    .cast::<f32>()
                    .read_unaligned()
            };
            assert_eq!(fifth, 4.25);
            let x0 = f32::from_le_bytes(regs.xmm[0][..4].try_into().unwrap());
            regs.xmm[0][..4].copy_from_slice(&(x0 + 0.5).to_le_bytes());
        }
        unsafe extern "win64" fn after(regs: *mut RegsEx) {
            // SAFETY: `regs` holds callee return registers, including `xmm0`.
            let regs = unsafe { &mut *regs };
            let x0 = f32::from_le_bytes(regs.xmm[0][..4].try_into().unwrap());
            regs.xmm[0][..4].copy_from_slice(&(x0 * 2.0).to_le_bytes());
        }

        // SAFETY: `base + 12` is a direct Win64 call to `base + 22` in an idle private page.
        let run = unsafe {
            assert!(install.call_ex(base + 12, base + 22, Some(before), Some(after), None, false));
            batch.apply().unwrap();
            std::mem::transmute::<usize, extern "win64" fn(f32, f32, f32, f32, f32) -> f32>(base)
        };
        assert_eq!(run(1.5, 0.0, 0.0, 0.0, 4.25), 12.5);
    }

    #[test]
    fn regs_ex_preserves_and_mutates_callee_saved_gprs_and_high_xmms() {
        let mut code = Vec::new();
        code.extend([0x41, 0x54]); // push r12
        code.extend([0x41, 0x57]); // push r15
        code.push(0x53); // push rbx
        code.extend([0x48, 0x83, 0xec, 0x30]); // sub rsp, 0x30
        code.extend([0x44, 0x0f, 0x11, 0x7c, 0x24, 0x20]); // movups [rsp + 0x20], xmm15
        code.extend([0x48, 0x89, 0xcb]); // mov rbx, rcx
        code.extend([0x49, 0xbc]);
        code.extend(0x1111_2222_3333_4444u64.to_le_bytes()); // movabs r12, ...
        code.extend([0x49, 0xbf]);
        code.extend(0x5555_6666_7777_8888u64.to_le_bytes()); // movabs r15, ...
        code.extend([0x44, 0x0f, 0x10, 0x3b]); // movups xmm15, [rbx]
        let call_off = code.len();
        code.extend([0xe8, 0, 0, 0, 0]); // call inner
        code.extend([0x44, 0x0f, 0x11, 0x3b]); // movups [rbx], xmm15
        code.extend([0x4c, 0x89, 0xe0]); // mov rax, r12
        code.extend([0x4c, 0x01, 0xf8]); // add rax, r15
        code.extend([0x44, 0x0f, 0x10, 0x7c, 0x24, 0x20]); // movups xmm15, [rsp + 0x20]
        code.extend([0x48, 0x83, 0xc4, 0x30]); // add rsp, 0x30
        code.push(0x5b); // pop rbx
        code.extend([0x41, 0x5f]); // pop r15
        code.extend([0x41, 0x5c]); // pop r12
        code.push(0xc3); // ret
        let inner_off = code.len();
        code.extend([0x90, 0x90, 0x90, 0x90, 0x90, 0xc3]); // nop * 5; ret
        let rel = (inner_off as i32) - ((call_off + 5) as i32);
        code[call_off + 1..call_off + 5].copy_from_slice(&rel.to_le_bytes());

        let base = pengvin_linux::mem::code(&code).unwrap().as_ptr() as usize;
        let mut batch = Changes::new(base, code.len() as u32);
        let mut install = installer_ex(&mut batch);

        unsafe extern "win64" fn inspect_and_mutate(regs: *mut RegsEx) {
            // SAFETY: `regs` points to the thunk's saved `RegsEx` frame.
            let regs = unsafe { &mut *regs };
            assert_eq!(regs.r12, 0x1111_2222_3333_4444);
            assert_eq!(regs.r15, 0x5555_6666_7777_8888);
            assert_eq!(
                regs.xmm[15],
                [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16]
            );
            regs.r12 = 10;
            regs.r15 = 32;
            regs.xmm[15] = [0xaa; 16];
        }

        // SAFETY: `inner_off` starts with 5 NOPs in an idle private code page.
        let run = unsafe {
            assert!(install.entry_ex(
                base + inner_off,
                &[0x90; 5],
                Some(inspect_and_mutate),
                None,
                None,
            ));
            batch.apply().unwrap();
            std::mem::transmute::<usize, extern "win64" fn(*mut [u8; 16]) -> u64>(base)
        };

        let mut xmm_buf = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
        assert_eq!(run(&mut xmm_buf), 42);
        assert_eq!(xmm_buf, [0xaa; 16]);
    }

    #[test]
    fn chained_hooks_run_before_in_order_after_in_reverse_and_stop_on_skip() {
        static TRACE: AtomicU64 = AtomicU64::new(0);
        fn record(tag: u64) {
            let _ = TRACE.try_update(Ordering::Relaxed, Ordering::Relaxed, |v| {
                Some((v << 4) | tag)
            });
        }

        let image = [
            0x48, 0x83, 0xec, 0x28, 0xe8, 5, 0, 0, 0, 0x48, 0x83, 0xc4, 0x28, 0xc3, 0x8d, 0x04,
            0x11, 0x90, 0x90, 0xc3,
        ];
        let base = pengvin_linux::mem::code(&image).unwrap().as_ptr() as usize;
        let mut batch = Changes::new(base, image.len() as u32);
        let mut install = installer_ex(&mut batch);

        unsafe extern "win64" fn c1_before(regs: *mut RegsEx) {
            record(1);
            let regs = unsafe { &mut *regs };
            if regs.rcx == 99 {
                regs.rax = 777;
            } else {
                regs.rax = 0;
                regs.rcx += 1;
            }
        }
        unsafe extern "win64" fn c1_after(regs: *mut RegsEx) {
            record(9);
            unsafe { (*regs).rax += 1000 };
        }
        unsafe extern "win64" fn c2_before(regs: *mut RegsEx) {
            record(2);
            unsafe { (*regs).rcx *= 2 };
        }
        unsafe extern "win64" fn c2_after(regs: *mut RegsEx) {
            record(8);
            unsafe { (*regs).rax *= 2 };
        }
        unsafe extern "win64" fn e1_before(regs: *mut RegsEx) {
            record(3);
            unsafe { (*regs).rdx += 10 };
        }
        unsafe extern "win64" fn e1_after(regs: *mut RegsEx) {
            record(7);
            unsafe { (*regs).rax += 100 };
        }
        unsafe extern "win64" fn e2_before_v1(regs: *mut Regs) {
            record(4);
            unsafe { (*regs).rdx *= 2 };
        }
        unsafe extern "win64" fn e3_before(regs: *mut RegsEx) {
            record(5);
            unsafe { (*regs).rdx += 1 };
        }
        unsafe extern "win64" fn e3_after(regs: *mut RegsEx) {
            record(6);
            unsafe { (*regs).rax += 5 };
        }

        let gate_e1 = AtomicU64::new(1);
        // SAFETY: private idle image; `gate_e1` outlives all calls in this test.
        let add = unsafe {
            assert!(install.call_ex(
                base + 4,
                base + 14,
                Some(c1_before),
                Some(c1_after),
                None,
                true
            ));
            assert!(install.call_ex(
                base + 4,
                base + 14,
                Some(c2_before),
                Some(c2_after),
                None,
                false
            ));
            assert!(install.entry_ex(
                base + 14,
                &image[14..19],
                Some(e1_before),
                Some(e1_after),
                Some(&gate_e1),
            ));
            assert!(install.entry(base + 14, &image[14..19], e2_before_v1, None));
            assert!(install.entry_ex(
                base + 14,
                &image[14..19],
                Some(e3_before),
                Some(e3_after),
                None,
            ));
            batch.apply().unwrap();
            std::mem::transmute::<usize, extern "win64" fn(u32, u32) -> u32>(base)
        };

        TRACE.store(0, Ordering::Relaxed);
        assert_eq!(add(3, 4), 1284);
        assert_eq!(TRACE.load(Ordering::Relaxed), 0x1_2345_6789);

        gate_e1.store(0, Ordering::Relaxed);
        TRACE.store(0, Ordering::Relaxed);
        assert_eq!(add(3, 4), 1044);
        assert_eq!(TRACE.load(Ordering::Relaxed), 0x124_5689);

        TRACE.store(0, Ordering::Relaxed);
        assert_eq!(add(99, 4), 777);
        assert_eq!(TRACE.load(Ordering::Relaxed), 0x1);
    }

    #[test]
    fn shared_sites_reject_partial_overlaps_mismatched_expectations_and_patch_mixing() {
        unsafe extern "win64" fn noop(_: *mut RegsEx) {}

        // 0..14: Win64 caller (`call` at 4..9 -> 14); 14..23: `lea eax,[rcx+rdx]; nop*5; ret`;
        // 23..29: `nop*6` scratch sled for patch/hook overlap checks.
        let image = [
            0x48, 0x83, 0xec, 0x28, 0xe8, 5, 0, 0, 0, 0x48, 0x83, 0xc4, 0x28, 0xc3, 0x8d, 0x04,
            0x11, 0x90, 0x90, 0x90, 0x90, 0x90, 0xc3, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90,
        ];
        let base = pengvin_linux::mem::code(&image).unwrap().as_ptr() as usize;
        let mut batch = Changes::new(base, image.len() as u32);
        let mut install = installer_ex(&mut batch);

        // SAFETY: private idle image; invalid staging calls mutate nothing.
        unsafe {
            assert!(install.patch(base + 23, &[0x90; 5], &[0xcc; 5]));
            assert!(install.entry_ex(base + 14, &image[14..19], Some(noop), None, None));
            assert!(install.call_ex(base + 4, base + 14, Some(noop), None, None, false));

            // Mixing raw patches and hooks (exact range or partial overlap).
            assert!(!install.entry_ex(base + 23, &[0x90; 5], Some(noop), None, None));
            assert!(!install.entry_ex(base + 24, &[0x90; 5], Some(noop), None, None));
            assert!(!install.patch(base + 14, &image[14..19], &[0x90; 5]));
            assert!(!install.patch(base + 4, &image[4..9], &[0x90; 5]));

            // Entry hook partial overlap, length mismatch, and expected-bytes mismatch.
            assert!(!install.entry_ex(base + 17, &image[17..22], Some(noop), None, None));
            assert!(!install.entry_ex(base + 14, &image[14..20], Some(noop), None, None));
            assert!(!install.entry_ex(base + 14, &[0x90; 5], Some(noop), None, None));

            // Call hook target mismatch, invalid skippable-without-before, empty callbacks, bad size.
            assert!(!install.call_ex(base + 4, base + 15, Some(noop), None, None, false));
            assert!(!install.call_ex(base + 4, base + 14, None, Some(noop), None, true));
            assert!(!install.entry_ex(base + 14, &image[14..19], None, None, None));

            let skippable_no_before = HookEx {
                size: size_of::<HookEx>() as u32,
                before: None,
                after: Some(noop),
                gate: std::ptr::null(),
                call_target: 0,
                skippable: true,
            };
            assert!(!stage_ex(
                std::ptr::from_mut(&mut batch).cast(),
                base + 14,
                image[14..19].as_ptr(),
                5,
                &skippable_no_before
            ));

            let undersized = HookEx {
                size: 8,
                before: Some(noop),
                after: None,
                gate: std::ptr::null(),
                call_target: 0,
                skippable: false,
            };
            assert!(!stage_ex(
                std::ptr::from_mut(&mut batch).cast(),
                base + 14,
                image[14..19].as_ptr(),
                5,
                &undersized
            ));
        }
    }

    #[test]
    fn skippable_entry_ex_returns_early_on_nonzero_rax_and_proceeds_on_zero() {
        static TRACE: AtomicU64 = AtomicU64::new(0);
        fn note(tag: u64) {
            let _ = TRACE.try_update(Ordering::Relaxed, Ordering::Relaxed, |v| {
                Some((v << 4) | tag)
            });
        }

        // Body: `lea eax, [rcx + rdx]; nop; nop; ret` (6 bytes, prologue is first 5 bytes).
        let image = [0x8d, 0x04, 0x11, 0x90, 0x90, 0xc3];
        let base = pengvin_linux::mem::code(&image).unwrap().as_ptr() as usize;
        let mut batch = Changes::new(base, image.len() as u32);

        unsafe extern "win64" fn first_before(regs: *mut RegsEx) {
            note(1);
            // SAFETY: saved `RegsEx` frame on this thread's stack.
            let regs = unsafe { &mut *regs };
            if regs.rcx == 7 {
                regs.rax = 999;
            } else {
                regs.rax = 0;
                regs.rcx += 10;
            }
        }
        unsafe extern "win64" fn first_after(regs: *mut RegsEx) {
            note(4);
            // SAFETY: as above.
            unsafe { (*regs).rax += 1 };
        }
        unsafe extern "win64" fn second_before(regs: *mut RegsEx) {
            note(2);
            // SAFETY: as above.
            unsafe { (*regs).rdx += 20 };
        }
        unsafe extern "win64" fn second_after(regs: *mut RegsEx) {
            note(3);
            // SAFETY: as above.
            unsafe { (*regs).rax *= 2 };
        }

        let hook1 = HookEx {
            size: size_of::<HookEx>() as u32,
            before: Some(first_before),
            after: Some(first_after),
            gate: std::ptr::null(),
            call_target: 0,
            skippable: true,
        };
        let hook2 = HookEx {
            size: size_of::<HookEx>() as u32,
            before: Some(second_before),
            after: Some(second_after),
            gate: std::ptr::null(),
            call_target: 0,
            skippable: false,
        };

        // SAFETY: private idle code page.
        let func = unsafe {
            assert!(stage_ex(
                std::ptr::from_mut(&mut batch).cast(),
                base,
                image[..5].as_ptr(),
                5,
                &hook1,
            ));
            assert!(stage_ex(
                std::ptr::from_mut(&mut batch).cast(),
                base,
                image[..5].as_ptr(),
                5,
                &hook2,
            ));
            batch.apply().unwrap();
            std::mem::transmute::<usize, extern "win64" fn(u32, u32) -> u32>(base)
        };

        // Skip path: `first_before` sets rax = 999, skipping `second_before`, body, and both `after` hooks.
        TRACE.store(0, Ordering::Relaxed);
        assert_eq!(func(7, 5), 999);
        assert_eq!(TRACE.load(Ordering::Relaxed), 0x1);

        // Proceed path: `rcx` becomes 15, `rdx` becomes 25, body returns 40, `second_after` -> 80, `first_after` -> 81.
        TRACE.store(0, Ordering::Relaxed);
        assert_eq!(func(5, 5), 81);
        assert_eq!(TRACE.load(Ordering::Relaxed), 0x1234);
    }

    #[test]
    fn entry_trampoline_invokes_original_directly_bypassing_hook() {
        static HOOK_HITS: AtomicU64 = AtomicU64::new(0);

        // `lea eax, [rcx + rdx]; nop; nop; ret`
        let image = [0x8d, 0x04, 0x11, 0x90, 0x90, 0xc3];
        let base = pengvin_linux::mem::code(&image).unwrap().as_ptr() as usize;
        let mut batch = Changes::new(base, image.len() as u32);
        let original_slot = Arc::new(AtomicUsize::new(0));

        unsafe extern "win64" fn before(regs: *mut RegsEx) {
            HOOK_HITS.fetch_add(1, Ordering::Relaxed);
            // SAFETY: saved `RegsEx` frame.
            unsafe { (*regs).rcx += 100 };
        }
        let hook = HookEx {
            size: size_of::<HookEx>() as u32,
            before: Some(before),
            after: None,
            gate: std::ptr::null(),
            call_target: 0,
            skippable: false,
        };
        assert!(batch.stage_ex_with_trampoline(base, &image[..5], &hook, Arc::clone(&original_slot)));
        assert_eq!(original_slot.load(Ordering::Acquire), 0);

        // SAFETY: private idle code page.
        unsafe { batch.apply().unwrap() };

        let tramp_addr = original_slot.load(Ordering::Acquire);
        assert_ne!(tramp_addr, 0);
        assert_eq!(trampoline_for(base), Some(tramp_addr));

        // SAFETY: `base` and `tramp_addr` share the Win64 `fn(u32, u32) -> u32` signature.
        let hooked = unsafe { std::mem::transmute::<usize, extern "win64" fn(u32, u32) -> u32>(base) };
        let original =
            unsafe { std::mem::transmute::<usize, extern "win64" fn(u32, u32) -> u32>(tramp_addr) };

        HOOK_HITS.store(0, Ordering::Relaxed);
        assert_eq!(hooked(3, 4), 107);
        assert_eq!(HOOK_HITS.load(Ordering::Relaxed), 1);

        // Direct trampoline call runs the original prologue + body without triggering `before`.
        assert_eq!(original(3, 4), 7);
        assert_eq!(HOOK_HITS.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn prologue_relocates_short_jcc_jmp_call_and_prologues_longer_than_19_bytes() {
        // Function A (24-byte displaced prologue with `test ecx, ecx`, `jz short .zero`, `call helper`,
        // `nop` sled, followed by `add eax, 100; ret`):
        //   0..2:   test ecx, ecx          (85 C9)
        //   2..4:   jz short .zero         (74 rel8 -> targets offset 32)
        //   4..9:   call helper            (E8 rel32 -> targets offset 40)
        //   9..24:  15 x nop               (total displaced prologue = 24 bytes > 19)
        //  24..27:  add eax, 100           (83 C0 64)
        //  27..31:  add rsp, 0x28          (48 83 C4 28)
        //  31..32:  ret                    (C3)
        // Wait: caller needs stack alignment for `call helper`, so put `sub rsp, 0x28` first:
        //   0..4:   sub rsp, 0x28          (48 83 EC 28)
        //   4..6:   test ecx, ecx          (85 C9)
        //   6..8:   jz short .zero         (74 rel8)
        //   8..13:  call helper            (E8 rel32)
        //  13..24:  11 x nop               (total displaced prologue = 24 bytes!)
        //  24..27:  add eax, 100           (83 C0 64)
        //  27..31:  add rsp, 0x28          (48 83 C4 28)
        //  31..32:  ret                    (C3)
        // .zero (offset 32):
        //  32..37:  mov eax, 777           (B8 09 03 00 00)
        //  37..41:  add rsp, 0x28          (48 83 C4 28)
        //  41..42:  ret                    (C3)
        // helper (offset 48):
        //  48..52:  lea eax, [rcx*2 + 1]   (8D 44 09 01)
        //  52..53:  ret                    (C3)
        //
        // Function B (at offset 64, displaced prologue = 5 bytes: `eb +5` short jmp + 3 nops):
        //  64..66:  jmp short +5 (to 71)   (EB 05)
        //  66..69:  nop * 3                (90 90 90)
        //  69..71:  ud2                    (0F 0B - must be jumped over!)
        //  71..77:  mov eax, ecx; add eax, 5; ret (89 C8 83 C0 05 C3)
        let mut code = vec![0x90u8; 80];
        // Func A
        code[0..4].copy_from_slice(&[0x48, 0x83, 0xEC, 0x28]);
        code[4..6].copy_from_slice(&[0x85, 0xC9]);
        code[6..8].copy_from_slice(&[0x74, (32 - 8) as u8]); // jz -> 32
        let call_rel = (48i32) - 13i32;
        code[8] = 0xE8;
        code[9..13].copy_from_slice(&call_rel.to_le_bytes());
        // 13..24 are already 0x90 (11 nops -> 24-byte prologue)
        code[24..32].copy_from_slice(&[0x83, 0xC0, 0x64, 0x48, 0x83, 0xC4, 0x28, 0xC3]);
        // .zero at 32
        code[32..42].copy_from_slice(&[0xB8, 0x09, 0x03, 0x00, 0x00, 0x48, 0x83, 0xC4, 0x28, 0xC3]);
        // helper at 48
        code[48..53].copy_from_slice(&[0x8D, 0x44, 0x09, 0x01, 0xC3]);
        // Func B at 64
        code[64..69].copy_from_slice(&[0xEB, 0x05, 0x90, 0x90, 0x90]);
        code[69..71].copy_from_slice(&[0x0F, 0x0B]);
        code[71..77].copy_from_slice(&[0x89, 0xC8, 0x83, 0xC0, 0x05, 0xC3]);

        let base = pengvin_linux::mem::code(&code).unwrap().as_ptr() as usize;
        let mut batch = Changes::new(base, code.len() as u32);
        let mut install = installer_ex(&mut batch);

        unsafe extern "win64" fn bump_arg(regs: *mut RegsEx) {
            // SAFETY: saved `RegsEx` frame.
            let regs = unsafe { &mut *regs };
            if regs.rcx != 0 {
                regs.rcx += 1;
            }
        }

        // SAFETY: private idle code page.
        unsafe {
            assert!(install.entry_ex(base, &code[..24], Some(bump_arg), None, None));
            assert!(install.entry_ex(base + 64, &code[64..69], Some(bump_arg), None, None));
            batch.apply().unwrap();
        }

        // SAFETY: valid Win64 functions on our private code page.
        let func_a = unsafe { std::mem::transmute::<usize, extern "win64" fn(u32) -> u32>(base) };
        let func_b =
            unsafe { std::mem::transmute::<usize, extern "win64" fn(u32) -> u32>(base + 64) };

        // Branch taken (rcx == 0): jz promoted to rel32 lands on `.zero` -> 777.
        assert_eq!(func_a(0), 777);
        // Branch not taken (rcx == 5 -> hooked to 6): relocated `call helper` returns 6*2+1=13, +100 = 113.
        assert_eq!(func_a(5), 113);
        // Short jmp promoted to rel32 jumps over ud2 to `mov eax, ecx; add eax, 5`: (10+1)+5 = 16.
        assert_eq!(func_b(10), 16);
    }

    #[test]
    fn runtime_detour_installs_calls_trampoline_and_restores_original_on_remove() {
        static TRAMP: AtomicUsize = AtomicUsize::new(0);

        extern "win64" fn detour_fn(a: u32, b: u32) -> u32 {
            let orig_addr = TRAMP.load(Ordering::Acquire);
            // SAFETY: `orig_addr` is the trampoline emitted by `install_runtime_detour`.
            let orig = unsafe {
                std::mem::transmute::<usize, extern "win64" fn(u32, u32) -> u32>(orig_addr)
            };
            orig(a, b) * 10 + 3
        }

        // `lea eax, [rcx + rdx]; nop; nop; ret` (6 bytes)
        let original_code = [0x8d, 0x04, 0x11, 0x90, 0x90, 0xc3];
        let target = pengvin_linux::mem::code(&original_code).unwrap().as_ptr() as usize;
        // SAFETY: private Win64 function on an RX code page.
        let call = unsafe { std::mem::transmute::<usize, extern "win64" fn(u32, u32) -> u32>(target) };

        assert_eq!(call(2, 5), 7);

        let installed =
            install_runtime_detour(target, detour_fn as *const () as usize, None).unwrap();
        TRAMP.store(installed.trampoline, Ordering::Release);
        assert_eq!(installed.target, target);
        assert_eq!(installed.original_bytes, original_code[..5]);
        assert_eq!(trampoline_for(target), Some(installed.trampoline));

        // Duplicate install on same target is refused cleanly.
        assert!(install_runtime_detour(target, detour_fn as *const () as usize, None).is_err());

        // Calling target now routes through detour -> trampoline -> original.
        assert_eq!(call(2, 5), 73);

        // Removing restores original bytes and behavior.
        assert!(remove_runtime_detour(target));
        assert!(!remove_runtime_detour(target));
        assert_eq!(call(2, 5), 7);
        // SAFETY: target page is readable and restored to original code.
        assert_eq!(
            unsafe { std::slice::from_raw_parts(target as *const u8, original_code.len()) },
            original_code
        );
    }

    #[test]
    fn alloc_near_stub_places_executable_code_within_2gib_of_image() {
        let image = pengvin_linux::mem::code(&[0xc3; 16]).unwrap().as_ptr() as usize;
        // `mov eax, 42; ret`
        let stub_code = [0xb8, 42, 0, 0, 0, 0xc3];
        let stub = alloc_near_stub(image, 4096, &stub_code).expect("near stub allocated");
        assert!(near::jump(image, stub).is_some());
        // SAFETY: `stub` is sealed RX machine code `mov eax, 42; ret`.
        let val = unsafe { std::mem::transmute::<usize, extern "win64" fn() -> u32>(stub)() };
        assert_eq!(val, 42);
        assert_eq!(alloc_near_stub(image, 4096, &[]), None);
    }
}
