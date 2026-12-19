//! Cooperative script fibers over glibc `ucontext` (`getcontext` / `makecontext` / `swapcontext`)
//! with `mmap`-allocated 1 MiB stacks guarded by a low-address `PROT_NONE` page.
//!
//! Driven synchronously from `ModCallbacks::tick` on the title's script thread. Thread-local
//! scheduler pointers are accessed only through `#[inline(never)]` helpers so optimized code
//! never caches a thread-local address across a `swapcontext` resume on another OS thread.
use std::{
    cell::Cell,
    ffi::{c_int, c_long, c_void},
    panic::{AssertUnwindSafe, catch_unwind},
    ptr::NonNull,
    sync::Mutex,
};

pub type FiberFn = extern "C" fn(usize);

/// Usable stack size per fiber (1 MiB), plus one `PROT_NONE` guard page below it.
pub const STACK_BYTES: usize = 1024 * 1024;
/// Maximum number of simultaneously live script fibers.
pub const MAX_FIBERS: usize = 32;
/// Maximum single wait duration accepted from a fiber (60 seconds).
const MAX_WAIT_MS: f64 = 60_000.0;
const MS_PER_SEC: f64 = 1_000.0;
const READY_EPSILON: f64 = 1e-9;

const PROT_NONE: c_int = 0;
const PROT_READ: c_int = 1;
const PROT_WRITE: c_int = 2;
const MAP_PRIVATE: c_int = 2;
const MAP_ANONYMOUS: c_int = 0x20;
const SC_PAGESIZE: c_int = 30;
const MAP_FAILED: *mut c_void = usize::MAX as *mut c_void;

/// glibc x86-64 `ucontext_t` header plus storage (actual glibc size is 968 bytes; 2048 bytes
/// provides ample headroom).
///
/// Must stay at a fixed address after `getcontext` / `swapcontext` because glibc points
/// `uc_mcontext.fpregs` at its own inline `__fpregs_mem` field.
#[repr(C, align(16))]
struct UContext {
    uc_flags: u64,
    uc_link: *mut UContext,
    ss_sp: *mut c_void,
    ss_flags: c_int,
    _pad: c_int,
    ss_size: usize,
    _rest: [u64; 251],
}

impl UContext {
    const fn zeroed() -> Self {
        Self {
            uc_flags: 0,
            uc_link: std::ptr::null_mut(),
            ss_sp: std::ptr::null_mut(),
            ss_flags: 0,
            _pad: 0,
            ss_size: 0,
            _rest: [0; 251],
        }
    }
}

unsafe extern "C" {
    fn sysconf(name: c_int) -> c_long;
    fn mmap(
        addr: *mut c_void,
        len: usize,
        prot: c_int,
        flags: c_int,
        fd: c_int,
        offset: i64,
    ) -> *mut c_void;
    fn munmap(addr: *mut c_void, len: usize) -> c_int;
    fn mprotect(addr: *mut c_void, len: usize, prot: c_int) -> c_int;
    fn getcontext(ucp: *mut UContext) -> c_int;
    fn syscall(number: c_long, ...) -> c_long;
    fn makecontext(ucp: *mut UContext, func: extern "C" fn(), argc: c_int, ...);
    fn swapcontext(oucp: *mut UContext, ucp: *const UContext) -> c_int;
}

fn page_size() -> usize {
    // SAFETY: `sysconf(_SC_PAGESIZE)` is thread-safe and has no preconditions.
    let size = unsafe { sysconf(SC_PAGESIZE) };
    if size > 0 { size as usize } else { 4096 }
}

struct Stack {
    base: NonNull<u8>,
    guard: usize,
    usable: usize,
    total: usize,
}

// SAFETY: `Stack` exclusively owns a private anonymous mapping; its fiber runs on one thread at
// a time and is only dropped on the scheduler stack when suspended or finished.
unsafe impl Send for Stack {}

impl Stack {
    fn new() -> Option<Self> {
        let guard = page_size();
        let usable = STACK_BYTES.next_multiple_of(guard);
        let total = guard.checked_add(usable)?;
        // SAFETY: requests a fresh anonymous private mapping from the kernel.
        let raw = unsafe {
            mmap(
                std::ptr::null_mut(),
                total,
                PROT_READ | PROT_WRITE,
                MAP_PRIVATE | MAP_ANONYMOUS,
                -1,
                0,
            )
        };
        if raw.is_null() || raw == MAP_FAILED {
            return None;
        }
        // SAFETY: `raw` is page-aligned and `guard` covers the bottom page of the mapping.
        if unsafe { mprotect(raw, guard, PROT_NONE) } != 0 {
            // SAFETY: unmaps the region just allocated above.
            let _ = unsafe { munmap(raw, total) };
            return None;
        }
        let base = NonNull::new(raw.cast::<u8>())?;
        Some(Self {
            base,
            guard,
            usable,
            total,
        })
    }

    fn usable_ptr(&self) -> *mut c_void {
        // SAFETY: `guard < total`, so `base + guard` is the start of the writable stack region.
        unsafe { self.base.as_ptr().add(self.guard) }.cast()
    }

    /// The writable stack's low and high ends.
    fn bounds(&self) -> (usize, usize) {
        let low = self.usable_ptr() as usize;
        (low, low + self.usable)
    }
}

/// Publishes `[low, high)` as this thread's stack and returns the bounds it had, if it has any.
pub type SwapStackBounds = unsafe fn(low: usize, high: usize) -> Option<(usize, usize)>;

/// The title keeps a thread's stack bounds in its TEB (NtTib.StackBase at +0x08, StackLimit at
/// +0x10, the TEB's own address at +0x30), which a title thread's GS names. Its stack probe
/// (`__chkstk`) walks a large frame down from StackLimit one page at a time, so a native called on
/// a fiber with the thread's own bounds still there probed the pages below the thread's stack
/// instead of the fiber's, and faulted on its guard page: a vehicle create, a ground probe or a
/// seat change from the menu stopped the title. Threads without a TEB have nothing to swap.
///
/// # Safety
/// `[low, high)` must bound the stack running while the swapped bounds stay published.
pub unsafe fn swap_teb_stack(low: usize, high: usize) -> Option<(usize, usize)> {
    const SYS_ARCH_PRCTL: c_long = 158;
    const ARCH_GET_GS: c_int = 0x1004;
    let mut teb = 0usize;
    // SAFETY: arch_prctl only writes the GS base into `teb`.
    if unsafe { syscall(SYS_ARCH_PRCTL, ARCH_GET_GS, &raw mut teb) } != 0 || teb == 0 {
        return None;
    }
    let tib = teb as *mut usize;
    // SAFETY: a non-zero GS base on this thread is the TEB PengVIn mapped for it; its self pointer
    // tells it from anything else, and only this thread writes its stack bounds.
    unsafe {
        if tib.add(6).read() != teb {
            return None;
        }
        let previous = (tib.add(2).read(), tib.add(1).read());
        tib.add(2).write(low);
        tib.add(1).write(high);
        Some(previous)
    }
}

impl Drop for Stack {
    fn drop(&mut self) {
        // SAFETY: `base` and `total` come from `mmap` in `Stack::new`, and `Stack` is only
        // dropped from the scheduler stack when the fiber is not executing.
        let _ = unsafe { munmap(self.base.as_ptr().cast(), self.total) };
    }
}

struct ActiveCall {
    entry: FiberFn,
    user: usize,
    fiber_ctx: *mut UContext,
    sched_ctx: UContext,
    wait_secs: f64,
    finished: bool,
}

thread_local! {
    static ACTIVE: Cell<*mut ActiveCall> = const { Cell::new(std::ptr::null_mut()) };
}

// A fiber may wait on one OS thread and resume on another; keeping TLS access out of line
// prevents optimized code from caching the old thread's TLS address across `swapcontext`.
#[inline(never)]
fn active_get() -> *mut ActiveCall {
    ACTIVE.get()
}

#[inline(never)]
fn active_set(ptr: *mut ActiveCall) {
    ACTIVE.set(ptr);
}

extern "C" fn fiber_trampoline() {
    let (entry, user) = {
        let active = active_get();
        debug_assert!(!active.is_null());
        // SAFETY: `active` points to the live `ActiveCall` on the enclosing `tick` stack frame.
        unsafe { ((*active).entry, (*active).user) }
    };

    // Never allow a Rust panic to unwind off the top of a `makecontext` stack.
    let _ = catch_unwind(AssertUnwindSafe(|| entry(user)));

    // Re-read TLS after `entry` returns: the fiber may now be running on a different OS thread.
    let active = active_get();
    debug_assert!(!active.is_null());
    // SAFETY: `active` points to the live `ActiveCall` on the current thread's `tick` frame.
    unsafe {
        (*active).finished = true;
        let fiber_ctx = (*active).fiber_ctx;
        let sched_ctx = &raw const (*active).sched_ctx;
        swapcontext(fiber_ctx, sched_ctx);
    }
    std::process::abort();
}

struct Fiber {
    stack: Stack,
    ctx: Box<UContext>,
    entry: FiberFn,
    user: usize,
    remaining_secs: f64,
}

// SAFETY: a suspended `Fiber` is exclusively owned by the scheduler and only executed by one
// thread at a time. Its `ctx` stays pinned inside `Box<UContext>` for its entire lifetime.
unsafe impl Send for Fiber {}

impl Fiber {
    fn new(entry: FiberFn, user: usize) -> Option<Box<Self>> {
        let stack = Stack::new()?;
        let mut ctx = Box::new(UContext::zeroed());
        // SAFETY: `ctx` is a valid aligned `UContext` pinned on the heap.
        if unsafe { getcontext(&raw mut *ctx) } != 0 {
            return None;
        }
        ctx.uc_link = std::ptr::null_mut();
        ctx.ss_sp = stack.usable_ptr();
        ctx.ss_size = stack.usable;
        // SAFETY: `ctx` was initialized by `getcontext` with a valid writable stack.
        unsafe { makecontext(&raw mut *ctx, fiber_trampoline, 0) };
        Some(Box::new(Self {
            stack,
            ctx,
            entry,
            user,
            remaining_secs: 0.0,
        }))
    }
}

enum SlotState {
    Suspended(Box<Fiber>),
    Running { cancelled: bool },
}

struct Slot {
    generation: u32,
    state: Option<SlotState>,
}

struct State {
    slots: Vec<Slot>,
    order: Vec<u64>,
    active_count: usize,
}

impl State {
    const fn new() -> Self {
        Self {
            slots: Vec::new(),
            order: Vec::new(),
            active_count: 0,
        }
    }

    fn insert(&mut self, fiber: Box<Fiber>) -> Option<u64> {
        if self.active_count >= MAX_FIBERS {
            return None;
        }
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
        self.active_count += 1;
        let handle = pack_handle(idx, slot.generation);
        self.order.push(handle);
        Some(handle)
    }

    fn slot_mut(&mut self, handle: u64) -> Option<&mut Slot> {
        let (idx, generation) = unpack_handle(handle)?;
        self.slots
            .get_mut(idx)
            .filter(|s| s.generation == generation)
    }
}

fn pack_handle(idx: usize, generation: u32) -> u64 {
    (u64::from(generation) << 32) | (idx as u64 + 1)
}

fn unpack_handle(handle: u64) -> Option<(usize, u32)> {
    let id = (handle & 0xFFFF_FFFF) as u32;
    let generation = (handle >> 32) as u32;
    if id == 0 || generation == 0 {
        return None;
    }
    Some((id as usize - 1, generation))
}

pub struct Scheduler {
    state: Mutex<State>,
    swap_stack: SwapStackBounds,
}

impl Default for Scheduler {
    fn default() -> Self {
        Self::new()
    }
}

impl Scheduler {
    pub const fn new() -> Self {
        Self::with_stack_bounds(swap_teb_stack)
    }

    /// A scheduler that publishes each fiber's stack through `swap_stack` for its turn.
    pub const fn with_stack_bounds(swap_stack: SwapStackBounds) -> Self {
        Self {
            state: Mutex::new(State::new()),
            swap_stack,
        }
    }

    pub fn spawn(&self, entry: FiberFn, user: usize) -> Option<u64> {
        {
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.active_count >= MAX_FIBERS {
                return None;
            }
        }
        let fiber = Fiber::new(entry, user)?;
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.insert(fiber)
    }

    pub fn cancel(&self, handle: u64) -> bool {
        let dropped = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(slot) = state.slot_mut(handle) else {
                return false;
            };
            match &mut slot.state {
                None | Some(SlotState::Running { cancelled: true }) => return false,
                Some(SlotState::Running { cancelled }) => {
                    *cancelled = true;
                    state.order.retain(|&h| h != handle);
                    None
                }
                Some(SlotState::Suspended(_)) => {
                    let taken = slot.state.take();
                    state.active_count = state.active_count.saturating_sub(1);
                    state.order.retain(|&h| h != handle);
                    taken
                }
            }
        };
        drop(dropped);
        true
    }

    pub fn cancel_all(&self) {
        let mut dropped = Vec::new();
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let inner = &mut *state;
            inner.order.clear();
            for slot in &mut inner.slots {
                match slot.state.take() {
                    Some(SlotState::Suspended(fiber)) => {
                        inner.active_count = inner.active_count.saturating_sub(1);
                        dropped.push(fiber);
                    }
                    Some(SlotState::Running { .. }) => {
                        slot.state = Some(SlotState::Running { cancelled: true });
                    }
                    None => {}
                }
            }
        }
        drop(dropped);
    }

    pub fn active_count(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active_count
    }

    /// Advances all suspended fiber wait timers by `dt` seconds and resumes every ready fiber
    /// once in spawn order.
    pub fn tick(&self, dt: f64) {
        if !active_get().is_null() {
            return;
        }
        let step = if dt.is_finite() && dt > 0.0 { dt } else { 0.0 };
        let ready: Vec<u64> = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let order = state.order.clone();
            let mut ready = Vec::with_capacity(order.len());
            for handle in order {
                if let Some(Slot {
                    state: Some(SlotState::Suspended(fiber)),
                    ..
                }) = state.slot_mut(handle)
                {
                    fiber.remaining_secs = (fiber.remaining_secs - step).max(0.0);
                    if fiber.remaining_secs <= READY_EPSILON {
                        fiber.remaining_secs = 0.0;
                        ready.push(handle);
                    }
                }
            }
            ready
        };

        for handle in ready {
            let mut fiber = {
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let Some(slot) = state.slot_mut(handle) else {
                    continue;
                };
                let Some(SlotState::Suspended(fiber)) = slot.state.take() else {
                    continue;
                };
                slot.state = Some(SlotState::Running { cancelled: false });
                fiber
            };

            let fiber_ctx = &raw mut *fiber.ctx;
            let mut call = ActiveCall {
                entry: fiber.entry,
                user: fiber.user,
                fiber_ctx,
                sched_ctx: UContext::zeroed(),
                wait_secs: 0.0,
                finished: false,
            };

            struct ActiveGuard(*mut ActiveCall);
            impl Drop for ActiveGuard {
                fn drop(&mut self) {
                    active_set(self.0);
                }
            }

            let prev = active_get();
            active_set(&raw mut call);
            let guard = ActiveGuard(prev);

            let (low, high) = fiber.stack.bounds();
            // SAFETY: `[low, high)` is the fiber's stack, the only one running until it yields.
            let thread_stack = unsafe { (self.swap_stack)(low, high) };
            // SAFETY: `call.sched_ctx` stays pinned on this stack frame for the duration of the
            // fiber turn, and `fiber_ctx` points to the heap-pinned `Box<UContext>` of `fiber`.
            unsafe {
                swapcontext(&raw mut call.sched_ctx, fiber_ctx);
            }
            if let Some((low, high)) = thread_stack {
                // SAFETY: back on this thread's own stack, the bounds it had before the turn.
                let _ = unsafe { (self.swap_stack)(low, high) };
            }
            drop(guard);

            let reclaim = {
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let cancelled = state.slot_mut(handle).is_none_or(|slot| {
                    matches!(
                        slot.state,
                        Some(SlotState::Running { cancelled: true }) | None
                    )
                });
                if call.finished || cancelled {
                    if let Some(slot) = state.slot_mut(handle)
                        && slot.state.take().is_some()
                    {
                        state.active_count = state.active_count.saturating_sub(1);
                    }
                    state.order.retain(|&h| h != handle);
                    Some(fiber)
                } else {
                    fiber.remaining_secs = if call.wait_secs <= READY_EPSILON {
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
}

impl Drop for Scheduler {
    fn drop(&mut self) {
        self.cancel_all();
    }
}

/// Yields the currently running fiber back to its scheduler for at least `ms` milliseconds.
///
/// Returns `false` if called outside a fiber or with an invalid wait duration.
pub fn wait(ms: f64) -> bool {
    let active = active_get();
    if active.is_null() {
        return false;
    }
    if !ms.is_finite() || !(0.0..=MAX_WAIT_MS).contains(&ms) {
        return false;
    }
    // SAFETY: `active` points to the live `ActiveCall` on the current thread's `tick` frame;
    // no Rust references live across `swapcontext`.
    unsafe {
        (*active).wait_secs = ms / MS_PER_SEC;
        let fiber_ctx = (*active).fiber_ctx;
        let sched_ctx = &raw const (*active).sched_ctx;
        swapcontext(fiber_ctx, sched_ctx);
    }
    true
}

static SCHEDULER: Scheduler = Scheduler::new();

pub fn spawn(entry: FiberFn, user: usize) -> Option<u64> {
    SCHEDULER.spawn(entry, user)
}

pub fn cancel(handle: u64) -> bool {
    SCHEDULER.cancel(handle)
}

pub fn cancel_all() {
    SCHEDULER.cancel_all();
}

pub fn tick(dt: f64) {
    SCHEDULER.tick(dt);
}

pub fn active_count() -> usize {
    SCHEDULER.active_count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        mem::offset_of,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering::SeqCst},
        },
        thread,
    };

    #[test]
    fn ucontext_header_layout_matches_glibc_x86_64() {
        assert_eq!(offset_of!(UContext, uc_flags), 0);
        assert_eq!(offset_of!(UContext, uc_link), 8);
        assert_eq!(offset_of!(UContext, ss_sp), 16);
        assert_eq!(offset_of!(UContext, ss_flags), 24);
        assert_eq!(offset_of!(UContext, ss_size), 32);
        assert!(size_of::<UContext>() >= 968);
    }

    #[test]
    fn wait_outside_a_fiber_returns_false() {
        assert!(!wait(0.0));
        assert!(!wait(10.0));
    }

    #[test]
    fn spawn_wait_deadline_and_completion() {
        extern "C" fn stepper(user: usize) {
            // SAFETY: points to the test's `AtomicUsize` for the duration of synchronous ticks.
            let counter = unsafe { &*(user as *const AtomicUsize) };
            counter.store(1, SeqCst);
            assert!(wait(100.0));
            counter.store(2, SeqCst);
            assert!(wait(0.0));
            counter.store(3, SeqCst);
        }

        let counter = AtomicUsize::new(0);
        let sched = Scheduler::new();
        let handle = sched
            .spawn(stepper, (&raw const counter) as usize)
            .expect("spawn failed");
        assert_eq!(sched.active_count(), 1);

        // First tick starts the fiber and yields for 100 ms.
        sched.tick(0.0);
        assert_eq!(counter.load(SeqCst), 1);

        // 50 ms is not enough to wake a 100 ms wait.
        sched.tick(0.05);
        assert_eq!(counter.load(SeqCst), 1);

        // Another 50 ms reaches the deadline.
        sched.tick(0.05);
        assert_eq!(counter.load(SeqCst), 2);

        // Next tick (even with dt == 0) resumes a 0 ms wait and lets the fiber finish.
        sched.tick(0.0);
        assert_eq!(counter.load(SeqCst), 3);
        assert_eq!(sched.active_count(), 0);
        assert!(!sched.cancel(handle), "finished handle cannot be cancelled");
    }

    #[test]
    fn cancel_stops_a_suspended_fiber_and_cancel_all_clears_all() {
        extern "C" fn looper(user: usize) {
            // SAFETY: points to the test's `AtomicUsize`.
            let counter = unsafe { &*(user as *const AtomicUsize) };
            loop {
                counter.fetch_add(1, SeqCst);
                assert!(wait(0.0));
            }
        }

        let a = AtomicUsize::new(0);
        let b = AtomicUsize::new(0);
        let sched = Scheduler::new();
        let ha = sched.spawn(looper, (&raw const a) as usize).unwrap();
        let hb = sched.spawn(looper, (&raw const b) as usize).unwrap();
        assert_eq!(sched.active_count(), 2);

        sched.tick(0.016);
        assert_eq!((a.load(SeqCst), b.load(SeqCst)), (1, 1));

        assert!(sched.cancel(ha));
        assert!(!sched.cancel(ha), "second cancel fails");
        assert_eq!(sched.active_count(), 1);

        sched.tick(0.016);
        assert_eq!((a.load(SeqCst), b.load(SeqCst)), (1, 2));

        sched.cancel_all();
        assert_eq!(sched.active_count(), 0);
        assert!(!sched.cancel(hb));

        sched.tick(0.016);
        assert_eq!(b.load(SeqCst), 2);
    }

    #[test]
    fn enforces_max_thirty_two_fibers() {
        extern "C" fn sleeper(_: usize) {
            let _ = wait(1000.0);
        }

        let sched = Scheduler::new();
        let mut handles = Vec::new();
        for _ in 0..MAX_FIBERS {
            handles.push(sched.spawn(sleeper, 0).expect("within limit"));
        }
        assert!(sched.spawn(sleeper, 0).is_none(), "33rd fiber refused");
        assert!(sched.cancel(handles.pop().unwrap()));
        assert!(
            sched.spawn(sleeper, 0).is_some(),
            "slot reusable after cancel"
        );
        sched.cancel_all();
    }

    #[test]
    fn a_fiber_runs_with_its_own_stack_published_as_the_thread_s() {
        thread_local! {
            static BOUNDS: Cell<Option<(usize, usize)>> = const { Cell::new(None) };
        }
        #[inline(never)]
        fn bounds() -> Option<(usize, usize)> {
            BOUNDS.get()
        }
        unsafe fn swap(low: usize, high: usize) -> Option<(usize, usize)> {
            let previous = bounds()?;
            BOUNDS.set(Some((low, high)));
            Some(previous)
        }
        #[derive(Default)]
        struct Seen {
            bounds: Cell<Option<(usize, usize)>>,
            stack: Cell<usize>,
        }
        extern "C" fn record(user: usize) {
            // SAFETY: points to the test's `Seen` for the duration of the synchronous tick.
            let seen = unsafe { &*(user as *const Seen) };
            let here = 0u8;
            seen.stack
                .set(std::hint::black_box(&raw const here) as usize);
            seen.bounds.set(bounds());
        }

        let thread = (0x1000, 0x9000);
        // (case, the thread's bounds before the turn)
        for (name, before) in [
            ("a thread with bounds", Some(thread)),
            ("a thread without", None),
        ] {
            BOUNDS.set(before);
            let seen = Seen::default();
            let sched = Scheduler::with_stack_bounds(swap);
            sched.spawn(record, (&raw const seen) as usize).unwrap();
            sched.tick(0.0);
            assert_eq!(
                BOUNDS.get(),
                before,
                "{name}: the thread's bounds after the turn"
            );
            match (before, seen.bounds.get()) {
                (Some(_), Some((low, high))) => {
                    assert!(
                        (low..high).contains(&seen.stack.get()),
                        "{name}: {low:#x}..{high:#x}"
                    );
                    assert_ne!((low, high), thread, "{name}");
                }
                (None, None) => {}
                (_, during) => panic!("{name}: {during:x?} during the turn"),
            }
        }
    }

    #[test]
    fn fiber_resumes_cleanly_on_another_os_thread() {
        extern "C" fn mover(user: usize) {
            // SAFETY: points to the test's `AtomicUsize`.
            let steps = unsafe { &*(user as *const AtomicUsize) };
            steps.fetch_add(1, SeqCst);
            assert!(wait(0.0));
            steps.fetch_add(1, SeqCst);
            assert!(wait(0.0));
            steps.fetch_add(1, SeqCst);
        }

        let sched = Arc::new(Scheduler::new());
        let steps = Arc::new(AtomicUsize::new(0));
        sched
            .spawn(mover, Arc::as_ptr(&steps) as usize)
            .expect("spawn failed");

        let s1 = Arc::clone(&sched);
        thread::spawn(move || s1.tick(0.016)).join().unwrap();
        assert_eq!(steps.load(SeqCst), 1);

        let s2 = Arc::clone(&sched);
        thread::spawn(move || s2.tick(0.016)).join().unwrap();
        assert_eq!(steps.load(SeqCst), 2);

        let s3 = Arc::clone(&sched);
        thread::spawn(move || s3.tick(0.016)).join().unwrap();
        assert_eq!(steps.load(SeqCst), 3);
        assert_eq!(sched.active_count(), 0);
    }
}
