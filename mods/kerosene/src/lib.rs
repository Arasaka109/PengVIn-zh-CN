//! Kerosene (MIT, ACDevkit), a trainer for the title, as a PengVIn mod on the native Linux
//! Mod ABI v1 (`pengvin_mod_entry`).
//!
//! Kerosene is a ViceHook plug-in written in C++ (`upstream/`). The C++ half of the port
//! (`compat/`) stands in for the Win32 calls it makes and for the `PV_TRY` fault guard; this
//! crate is the Rust half: ViceHook's plug-in SDK (Script Hook V's shape) and the `pv_*`
//! extensions of the old PengVIn Mods runtime, over `pengvin_mod::Host`. `build.rs` compiles
//! the C++ and links it into this library only. The library exports `pengvin_mod_entry` and
//! nothing else; it hands the shim its [`host::Port`] through `kerosene_start` (`port/kerosene.cpp`).
//!
//! - [`fibers`]: cooperative script fibers over glibc `ucontext` with guarded 1 MiB stacks.
//! - [`draw`]: retained script-tick 2D primitives and jailed textures replayed onto `Overlay`.
//! - [`keyboard`], [`pad`], [`mouse`]: input as ViceHook delivers it, and what is kept from
//!   the title while the plug-in takes it.
//! - [`native`]: the `nativeInit` / `nativePush64` / `nativeCall` builder.
//! - [`text`]: text for PengVIn's HUD font and locale-aware upper case.
//! - [`wide`]: Win32's UTF-8 / UTF-16 (here UTF-32) conversions.
//! - [`near`]: memory within `rel32` reach of the title image.
pub mod api;
pub mod draw;
pub mod fibers;
pub mod host;
pub mod keyboard;
pub mod mouse;
pub mod native;
pub mod near;
pub mod pad;
pub mod text;
pub mod wide;

// The C++ half calls these by name, so they carry `no_mangle`, and a cdylib would export
// them all. Hidden, they still bind inside the library and leave `pengvin_mod_entry` the only
// export (tests/load.rs checks it).
std::arch::global_asm!(
    ".hidden blockGameInput, createTexture, drawImage, drawRect, drawText, gameInView",
    ".hidden getGameBase, getGameVersion, getHookKey, getHookVersion, getPadState",
    ".hidden keyboardHandlerRegister, keyboardHandlerUnregister, logLine",
    ".hidden nativeCall, nativeExists, nativeInit, nativePush64",
    ".hidden pv_capture_key, pv_capture_mode, pv_capture_mouse, pv_capture_status",
    ".hidden pv_check_update, pv_enumerate, pv_mouse_down, pv_near_code, pv_pad_family",
    ".hidden pv_persistent, pv_script_program, pv_startup, pv_take_wheel, pv_tls_block",
    ".hidden pv_uppercase, scriptRegister, scriptUnregister, setHookKey, showNotification",
    ".hidden vhshim_attach, vhshim_data_dir, vhshim_image, vhshim_in_script, vhshim_in_view",
    ".hidden vhshim_stopping, vhshim_utf8_to_wide, vhshim_wait, vhshim_wide_to_utf8",
    ".hidden vhshim_window_size",
);

// The C++ is linked into the cdylib only, not into this crate's unit tests.
#[cfg(not(test))]
mod entry {
    use pengvin_mod::{EntryFn, HostApi, ModCallbacks};

    unsafe extern "C" {
        /// `port/kerosene.cpp`: installs the fault guard and attaches the shim. False: refused.
        fn kerosene_start(host: *const HostApi, callbacks: *mut ModCallbacks) -> bool;
    }

    const _: EntryFn = pengvin_mod_entry;

    /// # Safety
    /// PengVIn's call: host and callbacks tables valid for the ABI v1 entry call.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn pengvin_mod_entry(
        host: *const HostApi,
        callbacks: *mut ModCallbacks,
    ) -> bool {
        // SAFETY: forwarded directly from the host's ABI v1 entry call.
        unsafe { kerosene_start(host, callbacks) }
    }
}
