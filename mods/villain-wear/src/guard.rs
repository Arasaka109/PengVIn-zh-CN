//! PengVIn ABI v1.1 fault guard: delegates hardware fault catching (SIGSEGV, SIGBUS, SIGILL,
//! SIGFPE) and panic catching to `host.memory_ext().run_guarded(...)`.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fault {
    pub code: u32,
    pub address: usize,
    pub data: usize,
}

pub const PANIC: u32 = pengvin_mod::hooks::GUARD_PANIC;

pub fn install() -> bool {
    crate::host().is_some()
}

pub fn guarded<F: FnOnce() -> R, R>(f: F) -> Result<R, Fault> {
    if let Some(h) = crate::host() {
        return h
            .memory_ext()
            .run_guarded(f)
            .map_err(|(code, address)| Fault { code, address, data: 0 });
    }
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).map_err(|_| Fault {
        code: PANIC,
        address: 0,
        data: 0,
    })
}

pub fn self_test() -> Result<String, String> {
    if !install() {
        return Err("host memory_ext unavailable".to_owned());
    }
    let r = guarded(|| unsafe {
        let p: *const u8 = std::ptr::null();
        std::ptr::read_volatile(p)
    });
    match r {
        Err(f) if f.code == libc::SIGSEGV as u32 => {
            Ok(format!("ok (caught SIGSEGV at {:#x})", f.address))
        }
        Err(f) => Ok(format!("ok (caught signal {} at {:#x})", f.code, f.address)),
        Ok(_) => Err("null dereference did not fault".to_owned()),
    }
}
