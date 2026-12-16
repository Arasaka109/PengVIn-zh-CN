//! Cooperative x86-64 System V script fibers executed on the title's script tick thread.
//! Each fiber runs on an anonymous stack with a low-address guard page and yields back to
//! the scheduler via `wait`, keeping thread-local native dispatch state intact.

use std::cell::Cell;
use std::ptr::NonNull;
use std::sync::Mutex;

use super::{Handle, INVALID, MISSING, OK, Script, UNAVAILABLE};

const STACK_BYTES: usize = 1024 * 1024;
const MAX_WAIT_MS: f64 = 60_000.0;
const MS_PER_SEC: f64 = 1_000.0;
const READY_EPSILON: f64 = 1e-9;

fn page_size() -> usize {
    // SAFETY: querying `_SC_PAGESIZE` is thread-safe and has no preconditions.
    let size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if size > 0 { size as usize } else { 4096 }
}

struct Stack {
    base: NonNull<u8>,
    guard_bytes: usize,
    total: usize,
}

impl Stack {
    fn usable_bounds(&self) -> (usize, usize) {
        let base = self.base.as_ptr() as usize;
        (base + self.guard_bytes, base + self.total)
    }
}

// SAFETY: `Stack` exclusively owns a private anonymous mapping and is only accessed on
// the tick thread while its fiber is running.
unsafe impl Send for Stack {}

impl Stack {
    fn new(entry: Script, user: usize) -> Option<(Self, usize)> {
        let guard = page_size();
        let usable = STACK_BYTES.next_multiple_of(guard);
        let total = guard.checked_add(usable)?;
        // SAFETY: requests a fresh kernel-placed anonymous mapping.
        let raw = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                total,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                -1,
                0,
            )
        };
        if raw == libc::MAP_FAILED {
            return None;
        }
        // SAFETY: `raw` is page-aligned and `guard` bytes cover the bottom page of the mapping.
        if unsafe { libc::mprotect(raw, guard, libc::PROT_NONE) } != 0 {
            // SAFETY: unmaps the region just allocated above.
            let _ = unsafe { libc::munmap(raw, total) };
            return None;
        }
        let base = NonNull::new(raw.cast::<u8>())?;
        let top = base.as_ptr() as usize + total;
        debug_assert_eq!(top % 16, 0);
        // Popped by `switch_context`: r15, r14, r13, r12, rbx, rbp, followed by `ret` into
        // `fiber_start` with `rsp == top` (16-byte aligned). `fiber_start` then executes
        // `call fiber_run`, entering `fiber_run` with `rsp % 16 == 8` per SysV AMD64 ABI.
        let frame: [usize; 7] = [
            0,
            0,
            user,
            entry as *const () as usize,
            0,
            0,
            fiber_start as *const () as usize,
        ];
        let initial_rsp = top - size_of_val(&frame);
        // SAFETY: `[initial_rsp, top)` lies at the top of the writable stack region and is
        // 8-byte aligned because `top` is page-aligned.
        unsafe {
            std::ptr::copy_nonoverlapping(frame.as_ptr(), initial_rsp as *mut usize, frame.len());
        }
        Some((Self { base, guard_bytes: guard, total }, initial_rsp))
    }
}

impl Drop for Stack {
    fn drop(&mut self) {
        // SAFETY: `base` and `total` come from `mmap` in `Stack::new`, and `Stack` is only
        // dropped from the host stack when the fiber is not executing.
        let _ = unsafe { libc::munmap(self.base.as_ptr().cast(), self.total) };
    }
}

struct ActiveCall {
    ctx: usize,
    sched_rsp: usize,
    fiber_rsp: usize,
    wait_secs: f64,
    finished: bool,
}

thread_local! {
    static ACTIVE: Cell<*mut ActiveCall> = const { Cell::new(std::ptr::null_mut()) };
}

#[cfg(target_arch = "x86_64")]
#[unsafe(naked)]
unsafe extern "C" fn switch_context(_save_rsp: *mut usize, _next_rsp: usize) {
    std::arch::naked_asm!(
        "push rbp",
        "push rbx",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        "mov [rdi], rsp",
        "mov rsp, rsi",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop rbx",
        "pop rbp",
        "ret",
    )
}

#[cfg(target_arch = "x86_64")]
#[unsafe(naked)]
unsafe extern "C" fn fiber_start() {
    std::arch::naked_asm!(
        "mov rdi, r12",
        "mov rsi, r13",
        "call {run}",
        "ud2",
        run = sym fiber_run,
    )
}

unsafe extern "C" fn fiber_run(entry: Script, user: usize) -> ! {
    entry(user);
    let active = ACTIVE.get();
    debug_assert!(!active.is_null());
    // SAFETY: `active` points to the `ActiveCall` on the enclosing `Scheduler::tick` stack
    // frame on this OS thread, with no Rust reference aliasing it across the context switch.
    let sched_rsp = unsafe {
        (*active).finished = true;
        (*active).sched_rsp
    };
    let mut dead_rsp = 0usize;
    // SAFETY: restores the saved scheduler stack on this OS thread; `dead_rsp` is never resumed.
    unsafe { switch_context(&raw mut dead_rsp, sched_rsp) };
    pengvin_linux::sys::abort_now();
}

pub(in crate::mods) extern "C" fn wait_current(ms: f64) -> bool {
    wait(0, ms) == OK
}

pub(super) extern "C" fn wait(ctx: usize, ms: f64) -> i32 {
    let active = ACTIVE.get();
    if active.is_null() {
        return UNAVAILABLE;
    }
    // SAFETY: `active` is valid for the duration of the running fiber turn on this thread.
    let active_ctx = unsafe { (*active).ctx };
    if active_ctx != 0 && ctx != 0 && active_ctx != ctx {
        return UNAVAILABLE;
    }
    if !ms.is_finite() || !(0.0..=MAX_WAIT_MS).contains(&ms) {
        return INVALID;
    }
    // SAFETY: raw field accesses ensure no reference lives across `switch_context`.
    unsafe {
        (*active).wait_secs = ms / MS_PER_SEC;
        let sched_rsp = (*active).sched_rsp;
        let fiber_rsp = &raw mut (*active).fiber_rsp;
        switch_context(fiber_rsp, sched_rsp);
    }
    OK
}

struct Fiber {
    _stack: Stack,
    ctx: usize,
    rsp: usize,
    remaining: f64,
}

enum SlotState {
    Suspended(Box<Fiber>),
    Running { cancelled: bool },
}

struct Slot {
    generation: u32,
    state: Option<SlotState>,
}

#[derive(Default)]
struct State {
    slots: Vec<Slot>,
    order: Vec<Handle>,
    closed: bool,
}

impl State {
    fn insert(&mut self, fiber: Box<Fiber>) -> Handle {
        let idx = self
            .slots
            .iter()
            .position(|s| s.state.is_none())
            .unwrap_or(self.slots.len());
        if idx == self.slots.len() {
            self.slots.push(Slot {
                generation: 0,
                state: None,
            });
        }
        let slot = &mut self.slots[idx];
        slot.generation = slot.generation.wrapping_add(1).max(1);
        slot.state = Some(SlotState::Suspended(fiber));
        let handle = Handle {
            id: idx as u32 + 1,
            generation: slot.generation,
        };
        self.order.push(handle);
        handle
    }

    fn slot_mut(&mut self, h: Handle) -> Option<&mut Slot> {
        self.slots
            .get_mut(h.id.checked_sub(1)? as usize)
            .filter(|s| s.generation == h.generation)
    }
}

#[derive(Default)]
pub(in crate::mods) struct Scheduler {
    state: Mutex<State>,
}

impl Scheduler {
    pub(in crate::mods) fn has_fibers(&self) -> bool {
        !self.state.lock().unwrap().order.is_empty()
    }

    pub(in crate::mods) unsafe fn register(
        &self,
        ctx: usize,
        entry: Option<Script>,
        user: usize,
        out: *mut Handle,
    ) -> i32 {
        let Some(entry) = entry else {
            return INVALID;
        };
        if out.is_null() {
            return INVALID;
        }
        if self.state.lock().unwrap_or_else(|e| e.into_inner()).closed {
            return UNAVAILABLE;
        }
        let Some((stack, rsp)) = Stack::new(entry, user) else {
            return UNAVAILABLE;
        };
        let fiber = Box::new(Fiber {
            _stack: stack,
            ctx,
            rsp,
            remaining: 0.0,
        });
        let handle = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.closed {
                drop(state);
                return UNAVAILABLE;
            }
            state.insert(fiber)
        };
        // SAFETY: `out` was verified non-null and is writable per C ABI contract.
        unsafe { out.write_unaligned(handle) };
        OK
    }

    pub(in crate::mods) fn unregister(&self, handle: Handle) -> i32 {
        let dropped = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(slot) = state.slot_mut(handle) else {
                return MISSING;
            };
            match &mut slot.state {
                None | Some(SlotState::Running { cancelled: true }) => return MISSING,
                Some(SlotState::Running { cancelled }) => {
                    *cancelled = true;
                    state.order.retain(|&h| h != handle);
                    None
                }
                Some(SlotState::Suspended(_)) => {
                    let taken = slot.state.take();
                    state.order.retain(|&h| h != handle);
                    taken
                }
            }
        };
        drop(dropped);
        OK
    }

    pub(in crate::mods) fn tick(&self, dt: f64) {
        if !ACTIVE.get().is_null() {
            return;
        }
        let step = if dt.is_finite() && dt > 0.0 { dt } else { 0.0 };
        let ready: Vec<Handle> = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.closed {
                return;
            }
            let order = state.order.clone();
            let mut ready = Vec::with_capacity(order.len());
            for handle in order {
                if let Some(Slot {
                    state: Some(SlotState::Suspended(fiber)),
                    ..
                }) = state.slot_mut(handle)
                {
                    fiber.remaining = (fiber.remaining - step).max(0.0);
                    if fiber.remaining <= READY_EPSILON {
                        fiber.remaining = 0.0;
                        ready.push(handle);
                    }
                }
            }
            ready
        };

        for handle in ready {
            let mut fiber = {
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if state.closed {
                    break;
                }
                let Some(slot) = state.slot_mut(handle) else {
                    continue;
                };
                let Some(SlotState::Suspended(fiber)) = slot.state.take() else {
                    continue;
                };
                slot.state = Some(SlotState::Running { cancelled: false });
                fiber
            };

            let mut call = ActiveCall {
                ctx: fiber.ctx,
                sched_rsp: 0,
                fiber_rsp: 0,
                wait_secs: 0.0,
                finished: false,
            };
            struct ActiveGuard {
                prev_active: *mut ActiveCall,
                prev_teb_stack: Option<(usize, usize)>,
            }
            impl Drop for ActiveGuard {
                fn drop(&mut self) {
                    if let Some((low, high)) = self.prev_teb_stack {
                        // SAFETY: restores the enclosing OS thread's TEB stack bounds after returning from the fiber.
                        unsafe {
                            let _ = crate::teb_peb::swap_teb_stack(low, high);
                        }
                    }
                    ACTIVE.set(self.prev_active);
                }
            }
            let (fiber_low, fiber_high) = fiber._stack.usable_bounds();
            // SAFETY: `[fiber_low, fiber_high)` is the active fiber's usable stack while switched in.
            let prev_teb_stack = unsafe { crate::teb_peb::swap_teb_stack(fiber_low, fiber_high) };
            let guard = ActiveGuard {
                prev_active: ACTIVE.replace(std::ptr::from_mut(&mut call)),
                prev_teb_stack,
            };
            // SAFETY: `fiber.rsp` points to a valid suspended context on `fiber._stack`,
            // and `call.sched_rsp` receives this thread's scheduler context.
            unsafe {
                switch_context(&raw mut call.sched_rsp, fiber.rsp);
            }
            drop(guard);

            let reclaim = {
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let cancelled = state.closed
                    || state.slot_mut(handle).is_none_or(|slot| {
                        matches!(
                            slot.state,
                            Some(SlotState::Running { cancelled: true }) | None
                        )
                    });
                if call.finished || cancelled {
                    if let Some(slot) = state.slot_mut(handle) {
                        slot.state = None;
                    }
                    state.order.retain(|&h| h != handle);
                    Some(fiber)
                } else {
                    fiber.rsp = call.fiber_rsp;
                    fiber.remaining = if call.wait_secs <= READY_EPSILON {
                        0.0
                    } else {
                        call.wait_secs
                    };
                    if let Some(slot) = state.slot_mut(handle) {
                        slot.state = Some(SlotState::Suspended(fiber));
                    }
                    None
                }
            };
            drop(reclaim);
        }
    }

    pub(in crate::mods) fn shutdown(&self) {
        let mut dropped = Vec::new();
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.closed = true;
            state.order.clear();
            for slot in &mut state.slots {
                match slot.state.take() {
                    Some(SlotState::Suspended(fiber)) => dropped.push(fiber),
                    Some(SlotState::Running { .. }) => {
                        slot.state = Some(SlotState::Running { cancelled: true });
                    }
                    None => {}
                }
            }
        }
        drop(dropped);
    }
}

impl Drop for Scheduler {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mods::natives;

    fn spawn(scheduler: &Scheduler, ctx: usize, entry: Script, user: usize) -> Handle {
        let mut handle = Handle::default();
        assert_eq!(
            unsafe { scheduler.register(ctx, Some(entry), user, &mut handle) },
            OK
        );
        handle
    }

    #[test]
    fn fibers_yield_in_registration_order_and_reclaim_on_natural_return() {
        use std::cell::RefCell;

        extern "C" fn two_step(user: usize) {
            // SAFETY: `trace` outlives synchronous tick execution.
            let trace = unsafe { &*(user as *const RefCell<Vec<&'static str>>) };
            trace.borrow_mut().push("a1");
            assert_eq!(wait(1, 0.0), OK);
            trace.borrow_mut().push("a2");
        }
        extern "C" fn three_step(user: usize) {
            // SAFETY: `trace` outlives synchronous tick execution.
            let trace = unsafe { &*(user as *const RefCell<Vec<&'static str>>) };
            trace.borrow_mut().push("b1");
            assert_eq!(wait(1, 0.0), OK);
            trace.borrow_mut().push("b2");
            assert_eq!(wait(1, 0.0), OK);
            trace.borrow_mut().push("b3");
        }

        let scheduler = Scheduler::default();
        let trace = RefCell::new(Vec::<&'static str>::new());
        let user = std::ptr::from_ref(&trace) as usize;
        let first = spawn(&scheduler, 1, two_step, user);
        let second = spawn(&scheduler, 1, three_step, user);
        assert!(trace.borrow().is_empty());

        scheduler.tick(0.016);
        assert_eq!(*trace.borrow(), ["a1", "b1"]);

        scheduler.tick(0.0);
        assert_eq!(*trace.borrow(), ["a1", "b1", "a2", "b2"]);
        assert_eq!(scheduler.unregister(first), MISSING);

        scheduler.tick(0.016);
        assert_eq!(*trace.borrow(), ["a1", "b1", "a2", "b2", "b3"]);
        assert_eq!(scheduler.unregister(second), MISSING);
    }

    #[test]
    fn timed_wait_accumulates_partial_ticks_on_the_dispatch_thread() {
        #[derive(Default)]
        struct TimedState {
            stage: Cell<u32>,
            on_tick_thread: [Cell<bool>; 2],
        }
        extern "C" fn timed(user: usize) {
            // SAFETY: `state` lives for the test's duration.
            let state = unsafe { &*(user as *const TimedState) };
            state.on_tick_thread[0].set(natives::in_tick());
            state.stage.set(1);
            assert_eq!(wait(1, 50.0), OK);
            state.on_tick_thread[1].set(natives::in_tick());
            state.stage.set(2);
        }

        let scheduler = Scheduler::default();
        let state = TimedState::default();
        spawn(
            &scheduler,
            1,
            timed,
            std::ptr::from_ref(&state) as usize,
        );

        natives::during_tick(|| {
            scheduler.tick(0.016);
            assert_eq!(state.stage.get(), 1);
            for dt in [-0.5, 0.02, 0.029] {
                scheduler.tick(dt);
                assert_eq!(state.stage.get(), 1, "resumed early after dt={dt}");
            }
            scheduler.tick(0.001);
            assert_eq!(state.stage.get(), 2);
        });
        assert!(state.on_tick_thread.iter().all(Cell::get));
    }

    #[test]
    fn cancelling_suspended_or_self_unregistering_fibers_prevents_resume() {
        struct CancelCtx<'a> {
            scheduler: &'a Scheduler,
            self_handle: Cell<Handle>,
            steps: Cell<u32>,
        }
        extern "C" fn suspended(user: usize) {
            // SAFETY: `steps` outlives the scheduler.
            let steps = unsafe { &*(user as *const Cell<u32>) };
            steps.set(steps.get() + 1);
            let _ = wait(1, 0.0);
            steps.set(steps.get() + 100);
        }
        extern "C" fn self_cancel(user: usize) {
            // SAFETY: `ctx` outlives the scheduler.
            let ctx = unsafe { &*(user as *const CancelCtx<'_>) };
            ctx.steps.set(ctx.steps.get() + 1);
            assert_eq!(ctx.scheduler.unregister(ctx.self_handle.get()), OK);
            assert_eq!(ctx.scheduler.unregister(ctx.self_handle.get()), MISSING);
            let _ = wait(1, 0.0);
            ctx.steps.set(ctx.steps.get() + 100);
        }

        let scheduler = Scheduler::default();
        let mut dummy = Handle::default();
        assert_eq!(
            unsafe { scheduler.register(1, None, 0, &mut dummy) },
            INVALID
        );
        assert_eq!(
            unsafe { scheduler.register(1, Some(suspended), 0, std::ptr::null_mut()) },
            INVALID
        );

        let ext_steps = Cell::new(0u32);
        let h_ext = spawn(
            &scheduler,
            1,
            suspended,
            std::ptr::from_ref(&ext_steps) as usize,
        );
        scheduler.tick(0.016);
        assert_eq!(ext_steps.get(), 1);
        assert_eq!(scheduler.unregister(h_ext), OK);
        assert_eq!(scheduler.unregister(h_ext), MISSING);

        let self_ctx = CancelCtx {
            scheduler: &scheduler,
            self_handle: Cell::default(),
            steps: Cell::default(),
        };
        let h_self = spawn(
            &scheduler,
            1,
            self_cancel,
            std::ptr::from_ref(&self_ctx) as usize,
        );
        assert_ne!(h_self, h_ext);
        assert_eq!(scheduler.unregister(h_ext), MISSING);
        self_ctx.self_handle.set(h_self);

        scheduler.tick(0.016);
        scheduler.tick(0.016);
        assert_eq!(ext_steps.get(), 1);
        assert_eq!(self_ctx.steps.get(), 1);
    }

    #[test]
    fn wait_validates_execution_context_and_duration_bounds() {
        assert_eq!(wait(0, 0.0), UNAVAILABLE);
        assert_eq!(wait(1, -1.0), UNAVAILABLE);

        extern "C" fn check_bounds(user: usize) {
            // SAFETY: `done` outlives the fiber.
            let done = unsafe { &*(user as *const Cell<bool>) };
            let invalid_cases = [
                ("negative", 7, -1.0, INVALID),
                ("nan", 7, f64::NAN, INVALID),
                ("pos_inf", 7, f64::INFINITY, INVALID),
                ("neg_inf", 7, f64::NEG_INFINITY, INVALID),
                ("over_max", 7, 60_001.0, INVALID),
                ("mismatched_ctx", 8, 0.0, UNAVAILABLE),
            ];
            for (name, ctx, ms, want) in invalid_cases {
                assert_eq!(wait(ctx, ms), want, "case {name}");
            }
            assert_eq!(wait(7, 60_000.0), OK);
            done.set(true);
        }

        let scheduler = Scheduler::default();
        let done = Cell::new(false);
        spawn(
            &scheduler,
            7,
            check_bounds,
            std::ptr::from_ref(&done) as usize,
        );
        scheduler.tick(0.0);
        assert!(!done.get());
        scheduler.tick(59.5);
        assert!(!done.get());
        scheduler.tick(0.5);
        assert!(done.get());
    }

    #[cfg(target_arch = "x86_64")]
    #[repr(C)]
    struct RegReport {
        entry_mod16: u64,
        wait_status: i32,
        mismatch_mask: u32,
    }

    #[cfg(target_arch = "x86_64")]
    #[unsafe(naked)]
    extern "C" fn probe_callee_saved(_user: usize) {
        std::arch::naked_asm!(
            "mov rax, rsp",
            "and rax, 15",
            "mov [rdi], rax",
            "push rbp",
            "push rbx",
            "push r12",
            "push r13",
            "push r14",
            "push r15",
            "sub rsp, 24",
            "mov [rsp + 16], rdi",
            // Verify 16-byte stack alignment with an aligned SSE store before yielding.
            "xorps xmm0, xmm0",
            "movaps [rsp], xmm0",
            "mov rbx, 0x1111222233334444",
            "mov rbp, 0x2222333344445555",
            "mov r12, 0x3333444455556666",
            "mov r13, 0x4444555566667777",
            "mov r14, 0x5555666677778888",
            "mov r15, 0x6666777788889999",
            "mov rdi, 1",
            "xorpd xmm0, xmm0",
            "call {wait}",
            // Verify 16-byte stack alignment still holds after resume.
            "movaps [rsp], xmm0",
            "mov rdx, [rsp + 16]",
            "mov [rdx + 8], eax",
            "xor ecx, ecx",
            "mov rax, 0x1111222233334444",
            "cmp rbx, rax",
            "setne al",
            "movzx eax, al",
            "or ecx, eax",
            "mov rax, 0x2222333344445555",
            "cmp rbp, rax",
            "setne al",
            "movzx eax, al",
            "shl eax, 1",
            "or ecx, eax",
            "mov rax, 0x3333444455556666",
            "cmp r12, rax",
            "setne al",
            "movzx eax, al",
            "shl eax, 2",
            "or ecx, eax",
            "mov rax, 0x4444555566667777",
            "cmp r13, rax",
            "setne al",
            "movzx eax, al",
            "shl eax, 3",
            "or ecx, eax",
            "mov rax, 0x5555666677778888",
            "cmp r14, rax",
            "setne al",
            "movzx eax, al",
            "shl eax, 4",
            "or ecx, eax",
            "mov rax, 0x6666777788889999",
            "cmp r15, rax",
            "setne al",
            "movzx eax, al",
            "shl eax, 5",
            "or ecx, eax",
            "mov [rdx + 12], ecx",
            "add rsp, 24",
            "pop r15",
            "pop r14",
            "pop r13",
            "pop r12",
            "pop rbx",
            "pop rbp",
            "ret",
            wait = sym wait,
        )
    }

    #[cfg(target_arch = "x86_64")]
    #[unsafe(naked)]
    extern "C" fn clobber_callee_saved(_user: usize) {
        std::arch::naked_asm!(
            "push rbp",
            "push rbx",
            "push r12",
            "push r13",
            "push r14",
            "push r15",
            "sub rsp, 8",
            "mov rbx, -1",
            "mov rbp, -2",
            "mov r12, -3",
            "mov r13, -4",
            "mov r14, -5",
            "mov r15, -6",
            "mov rdi, 1",
            "xorpd xmm0, xmm0",
            "call {wait}",
            "add rsp, 8",
            "pop r15",
            "pop r14",
            "pop r13",
            "pop r12",
            "pop rbx",
            "pop rbp",
            "ret",
            wait = sym wait,
        )
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn context_switch_preserves_callee_saved_registers_and_sse_alignment() {
        let scheduler = Scheduler::default();
        let mut report = RegReport {
            entry_mod16: u64::MAX,
            wait_status: -1,
            mismatch_mask: u32::MAX,
        };
        spawn(
            &scheduler,
            1,
            probe_callee_saved,
            std::ptr::from_mut(&mut report) as usize,
        );
        spawn(&scheduler, 1, clobber_callee_saved, 0);

        scheduler.tick(0.016);
        assert_eq!(report.entry_mod16, 8);
        scheduler.tick(0.016);
        assert_eq!(report.wait_status, OK);
        assert_eq!(report.mismatch_mask, 0);
    }

    #[test]
    fn fiber_stack_provides_one_mib_for_deep_frames_across_yield() {
        extern "C" fn deep_frame(user: usize) {
            // Allocate >256 KiB on the fiber stack to guard the 1 MiB stack invariant.
            let mut buf = [0_u8; 320 * 1024];
            buf[0] = 0x5A;
            buf[buf.len() / 2] = 0xA5;
            buf[buf.len() - 1] = 0x3C;
            let buf = std::hint::black_box(&mut buf);
            assert_eq!(wait(1, 0.0), OK);
            let checksum =
                u32::from(buf[0]) + u32::from(buf[buf.len() / 2]) + u32::from(buf[buf.len() - 1]);
            // SAFETY: `out` outlives synchronous ticks.
            unsafe { *(user as *mut u32) = checksum };
        }

        let (stack, _) = Stack::new(deep_frame, 0).expect("1 MiB stack allocation");
        assert!(stack.total >= 1024 * 1024 + page_size());
        drop(stack);

        let scheduler = Scheduler::default();
        let mut checksum = 0_u32;
        spawn(
            &scheduler,
            1,
            deep_frame,
            std::ptr::from_mut(&mut checksum) as usize,
        );
        scheduler.tick(0.016);
        assert_eq!(checksum, 0);
        scheduler.tick(0.016);
        assert_eq!(checksum, 0x5A + 0xA5 + 0x3C);
    }
}
