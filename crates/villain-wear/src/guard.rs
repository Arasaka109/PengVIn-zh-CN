//! Linux/PengVIn fault guard: runs a closure and catches hardware faults (SIGSEGV, SIGBUS,
//! SIGILL, SIGFPE) via `pengvin_linux::fault::register` plus a SysV x86_64 setjmp/longjmp pair,
//! and catches Rust panics via `catch_unwind`.

use std::cell::Cell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use pengvin_linux::fault::{self, Order};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fault {
    pub code: u32,
    pub address: usize,
    pub data: usize,
}

pub const PANIC: u32 = 0xE000_0001;

/// Saved SysV x86_64 callee-saved state:
/// rbx 0x00, rbp 0x08, r12 0x10, r13 0x18, r14 0x20, r15 0x28, rsp 0x30, rip 0x38.
#[repr(C, align(16))]
struct JmpBuf {
    regs: [u64; 8],
    faulted: u32,
    code: u32,
    address: usize,
    data: usize,
}

impl JmpBuf {
    fn new() -> Self {
        Self { regs: [0; 8], faulted: 0, code: 0, address: 0, data: 0 }
    }
}

const _: () = {
    use std::mem::{offset_of, size_of};
    assert!(offset_of!(JmpBuf, regs) == 0x00);
    assert!(offset_of!(JmpBuf, faulted) == 0x40);
    assert!(size_of::<[u64; 8]>() == 0x40);
};

thread_local! {
    static ACTIVE: Cell<*mut JmpBuf> = const { Cell::new(std::ptr::null_mut()) };
}

core::arch::global_asm!(
    ".text",
    ".p2align 4",
    ".globl vw_guard_enter",
    "vw_guard_enter:",
    // SysV AMD64: rdi = buf, rsi = fn_ptr, rdx = arg
    "mov [rdi + 0x00], rbx",
    "mov [rdi + 0x08], rbp",
    "mov [rdi + 0x10], r12",
    "mov [rdi + 0x18], r13",
    "mov [rdi + 0x20], r14",
    "mov [rdi + 0x28], r15",
    "lea rax, [rsp + 8]",
    "mov [rdi + 0x30], rax",
    "mov rax, [rsp]",
    "mov [rdi + 0x38], rax",
    "mov rdi, rdx",
    "jmp rsi",

    ".p2align 4",
    ".globl vw_guard_land",
    "vw_guard_land:",
    // rdi = buf (set by signal handler in ucontext gregs[REG_RDI])
    "mov rbx, [rdi + 0x00]",
    "mov rbp, [rdi + 0x08]",
    "mov r12, [rdi + 0x10]",
    "mov r13, [rdi + 0x18]",
    "mov r14, [rdi + 0x20]",
    "mov r15, [rdi + 0x28]",
    "mov rsp, [rdi + 0x30]",
    "mov rax, [rdi + 0x38]",
    "jmp rax",
);

unsafe extern "C" {
    fn vw_guard_enter(buf: *mut JmpBuf, f: extern "C" fn(*mut c_void), arg: *mut c_void);
    fn vw_guard_land();
}

unsafe fn on_signal(sig: libc::c_int, info: &libc::siginfo_t, uc: &mut libc::ucontext_t) -> bool {
    let buf = ACTIVE.with(|c| c.get());
    if buf.is_null() {
        return false;
    }
    let gregs = &mut uc.uc_mcontext.gregs;
    let rip = gregs[libc::REG_RIP as usize] as usize;
    let data = unsafe { info.si_addr() } as usize;
    unsafe {
        (*buf).faulted = 1;
        (*buf).code = sig as u32;
        (*buf).address = rip;
        (*buf).data = data;
    }
    gregs[libc::REG_RDI as usize] = buf as i64;
    gregs[libc::REG_RIP as usize] = vw_guard_land as *const () as usize as i64;
    true
}

static INSTALLED: AtomicBool = AtomicBool::new(false);

pub fn install() -> bool {
    if INSTALLED.load(Relaxed) {
        return true;
    }
    let _ = fault::install();
    if fault::register(
        Order::ModGuard,
        &[libc::SIGSEGV, libc::SIGBUS, libc::SIGILL, libc::SIGFPE],
        on_signal,
    )
    .is_ok()
    {
        INSTALLED.store(true, Relaxed);
        true
    } else {
        false
    }
}

pub fn guarded<F: FnOnce() -> R, R>(f: F) -> Result<R, Fault> {
    if !INSTALLED.load(Relaxed) {
        install();
    }
    struct Env<F, R> {
        f: Option<F>,
        out: Option<std::thread::Result<R>>,
    }
    extern "C" fn trampoline<F: FnOnce() -> R, R>(arg: *mut c_void) {
        let env = unsafe { &mut *(arg as *mut Env<F, R>) };
        if let Some(f) = env.f.take() {
            env.out = Some(std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)));
        }
    }

    let mut env = Env { f: Some(f), out: None };
    let mut buf = JmpBuf::new();
    let prev = ACTIVE.with(|c| c.replace(&mut buf as *mut JmpBuf));
    unsafe {
        vw_guard_enter(
            &mut buf as *mut JmpBuf,
            trampoline::<F, R>,
            (&mut env as *mut Env<F, R>).cast(),
        );
    }
    ACTIVE.with(|c| c.set(prev));

    if buf.faulted != 0 {
        return Err(Fault { code: buf.code, address: buf.address, data: buf.data });
    }
    match env.out {
        Some(Ok(v)) => Ok(v),
        Some(Err(_)) | None => Err(Fault { code: PANIC, address: 0, data: 0 }),
    }
}

pub fn self_test() -> Result<String, String> {
    if !install() {
        return Err("fault::register failed".to_owned());
    }
    let r = guarded(|| unsafe {
        let p: *const u8 = std::ptr::null();
        std::ptr::read_volatile(p)
    });
    match r {
        Err(f) if f.code == libc::SIGSEGV as u32 => Ok(format!("ok (caught SIGSEGV at {:#x})", f.address)),
        Err(f) => Ok(format!("ok (caught signal {} at {:#x})", f.code, f.address)),
        Ok(_) => Err("null dereference did not fault".to_owned()),
    }
}
