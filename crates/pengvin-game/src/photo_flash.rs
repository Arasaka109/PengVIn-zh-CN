//! The phone camera's photo is copied once its shutter flash has faded, at any frame rate.
//!
//! R2 lays a white flash over the camera's image (+0x28ed280, drawn from the render pass at
//! +0x17bd7f0 with the flash's colour at +0x10fe0 of that pass's state, its alpha at +0x10fec).
//! The flash's alpha starts at 0.5 and fades in time, over about 200 ms. The photo is copied from
//! that same image by +0x28c04d0, called right after the flash is drawn, once the photo's state
//! (+0x78d545c) reaches 2: a count of frames from the press, not of time (about 8). At 30 fps
//! the flash is gone by then; at 50 fps its alpha is still near 0.13 and every photo keeps a
//! white veil (its blacks near 33 of 255).
//!
//! The call to the copy now waits while the alpha this frame drew is above [`FADED`]. The state
//! stays at 2 meanwhile (only the copy moves it on, through +0x2627820), so the copy runs on the
//! first frame the flash is gone, as on the console. A frame with no photo asked calls the copy
//! only to step the encoder's own frame waits (+0x2627890), which a few frames later loses
//! nothing. Past [`MOST_FRAMES`] held in a row the copy runs anyway.

use std::sync::atomic::AtomicU32;

use crate::frame_rate::Patched;
use crate::resolution::{Site, matches, write};

/// In +0x17bd7f0, the load of the flash colour (RGBA f32, alpha at `+0x10fec`) from `rdi`.
const FLASH_LOAD: Site = Site {
    at: 0x17c1aa2,
    what: "the shutter flash's colour load",
    bytes: &[0xc5, 0xf8, 0x28, 0x87, 0xe0, 0x0f, 0x01, 0x00], // vmovaps xmm0, [rdi + 0x10fe0]
};
/// In +0x17bd7f0 (its pass state in rdi from its start), the call of the photo's copy.
const COPY_CALL: Site = Site {
    at: 0x17c1b25,
    what: "the phone photo's copy, right after the shutter flash",
    bytes: &[0xe8, 0xa6, 0xe9, 0x0f, 0x01], // call +0x28c04d0
};
const COPY: usize = 0x28c04d0;
/// The flash's alpha in the pass state, as +0x17c1aa2 hands it to the flash's draw.
const FLASH_ALPHA: i32 = 0x10fec;
/// 0.004 (about one level of 255).
const FADED: f32 = 0.004;
const MOST_FRAMES: u32 = 45;

static HELD_FRAMES: AtomicU32 = AtomicU32::new(0);

fn stub(target: usize, at: usize, held: *mut u32) -> Option<Vec<u8>> {
    let held = held as usize as u64;
    let mut code = Vec::with_capacity(64);
    code.extend([0x8b, 0x87]); // mov eax, [rdi + FLASH_ALPHA]
    code.extend(FLASH_ALPHA.to_le_bytes());
    code.push(0x3d); // cmp eax, FADED (an alpha of 0 or more compares as its bits)
    code.extend(FADED.to_bits().to_le_bytes());
    code.extend([0x7e, 0x15]); // jle faded
    code.extend([0x48, 0xb8]); // mov rax, &HELD_FRAMES
    code.extend(held.to_le_bytes());
    code.extend([0xff, 0x00]); // inc dword [rax]
    code.extend([0x81, 0x38]); // cmp dword [rax], MOST_FRAMES
    code.extend(MOST_FRAMES.to_le_bytes());
    code.extend([0x73, 0x01]); // jae faded
    code.push(0xc3); // ret: the copy waits
    // faded:
    code.extend([0x48, 0xb8]); // mov rax, &HELD_FRAMES
    code.extend(held.to_le_bytes());
    code.extend([0xc7, 0x00, 0, 0, 0, 0]); // mov dword [rax], 0
    let jump = pengvin_loader::near::jump(at + code.len(), target)?;
    code.extend(jump);
    Some(code)
}

/// # Safety
/// The image of `size` bytes at `base` stays mapped and no thread runs its code yet.
pub unsafe fn apply(base: usize, size: usize) {
    for site in [&FLASH_LOAD, &COPY_CALL] {
        // SAFETY: the caller's promise.
        let found = unsafe { matches(base, size, site) };
        if found != Patched::Done {
            tracing::warn!(
                site = format_args!("{:#x}", site.at),
                what = site.what,
                ?found,
                "photo flash: the copy does not wait for it, the title's bytes there are not the ones expected (another build?)"
            );
            return;
        }
    }
    let at = base + COPY_CALL.at;
    // Within reach of both the call and the copy the stub jumps on to.
    let reach = at..base + COPY + 5;
    let Some(mut call) =
        pengvin_loader::near::emit_near_stub_reaching("photo flash", at, reach, |stub_at| {
            stub(base + COPY, stub_at, HELD_FRAMES.as_ptr())
        })
    else {
        tracing::warn!(
            "photo flash: the copy does not wait for it, no memory for its stub within reach"
        );
        return;
    };
    call[0] = 0xe8;
    // SAFETY: the caller's promise; the bytes were compared above.
    let done = unsafe { write(base, size, &COPY_CALL, &call) };
    tracing::info!(
        site = format_args!("{:#x}", COPY_CALL.at),
        ?done,
        "photo flash: the phone photo is copied once the shutter flash has faded"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced_x86::{Decoder, DecoderOptions, Mnemonic, Register};

    #[test]
    fn the_site_is_the_call_of_the_copy_and_matches_the_flash_load() {
        let rel = i32::from_le_bytes(COPY_CALL.bytes[1..].try_into().unwrap());
        assert_eq!((COPY_CALL.at + 5) as i64 + rel as i64, COPY as i64);
        let load_disp = i32::from_le_bytes(FLASH_LOAD.bytes[4..8].try_into().unwrap());
        assert_eq!(load_disp + 12, FLASH_ALPHA);
    }

    #[test]
    fn the_stub_waits_while_the_flash_is_up_and_jumps_to_the_copy_after() {
        let (base, at) = (0x1_4000_0000usize, 0x1_4000_0000 + 0x6000_0000);
        let mut held = 0u32;
        let code = stub(base + COPY, at, &raw mut held).expect("stub within rel32 reach");

        let mut decoder = Decoder::with_ip(64, &code, at as u64, DecoderOptions::NONE);
        let insns: Vec<_> = decoder.iter().collect();
        assert_eq!(
            insns.iter().map(|i| i.mnemonic()).collect::<Vec<_>>(),
            [
                Mnemonic::Mov,
                Mnemonic::Cmp,
                Mnemonic::Jle,
                Mnemonic::Mov,
                Mnemonic::Inc,
                Mnemonic::Cmp,
                Mnemonic::Jae,
                Mnemonic::Ret,
                Mnemonic::Mov,
                Mnemonic::Mov,
                Mnemonic::Jmp,
            ]
        );
        assert_eq!(insns[0].memory_base(), Register::RDI);
        assert_eq!(insns[0].memory_displacement32(), FLASH_ALPHA as u32);
        assert_eq!(insns[1].immediate32(), FADED.to_bits());
        assert_eq!(insns[5].immediate32(), MOST_FRAMES);
        let reset_ip = insns[8].ip();
        assert_eq!(
            insns[2].near_branch_target(),
            reset_ip,
            "jle lands on the reset"
        );
        assert_eq!(
            insns[6].near_branch_target(),
            reset_ip,
            "jae lands on the reset"
        );
        assert_eq!(insns[10].near_branch_target(), (base + COPY) as u64);

        // Out of rel32 reach returns None instead of truncating.
        assert!(stub(base + COPY, base + 0x1_0000_0000, &raw mut held).is_none());
    }

    #[test]
    fn the_emitted_stub_holds_until_faded_or_cap_and_preserves_copy_arg() {
        const SENTINEL: u64 = 0x1234_5678_9abc_def0;
        let mut called_with = 0u64;
        let mut held = 0u32;

        // Fake copy target: stores `rcx` into `called_with` and returns.
        let mut fake_copy_bytes = vec![0x48, 0xb8]; // mov rax, &called_with
        fake_copy_bytes.extend(((&raw mut called_with) as usize as u64).to_le_bytes());
        fake_copy_bytes.extend([0x48, 0x89, 0x08, 0xc3]); // mov [rax], rcx; ret
        let fake_copy = pengvin_linux::mem::code(&fake_copy_bytes).expect("executable fake copy");
        let target = fake_copy.as_ptr() as usize;

        let mut stub_addr = 0usize;
        pengvin_loader::near::emit_near_stub_reaching(
            "photo flash test",
            target,
            target..target + 16,
            |at| {
                stub_addr = at;
                stub(target, at, &raw mut held)
            },
        )
        .expect("stub placed near fake copy");

        // SysV x86-64 puts arg0 in `rdi` and arg3 in `rcx`, matching the call site's registers.
        // SAFETY: `stub_addr` is a sealed executable page containing `stub(target, stub_addr, &held)`.
        let run: extern "C" fn(*const u8, usize, usize, u64) =
            unsafe { std::mem::transmute(stub_addr) };

        let mut pass_state = vec![0u8; FLASH_ALPHA as usize + 4];
        let set_alpha = |buf: &mut [u8], alpha: f32| {
            buf[FLASH_ALPHA as usize..FLASH_ALPHA as usize + 4]
                .copy_from_slice(&alpha.to_le_bytes());
        };

        // Above FADED: holds for MOST_FRAMES - 1 frames, then runs on the MOST_FRAMES-th frame.
        set_alpha(&mut pass_state, 0.13);
        for frame in 1..MOST_FRAMES {
            called_with = 0;
            run(pass_state.as_ptr(), 0, 0, SENTINEL);
            assert_eq!(called_with, 0, "copy must wait on held frame {frame}");
            assert_eq!(held, frame);
        }
        run(pass_state.as_ptr(), 0, 0, SENTINEL);
        assert_eq!(
            called_with, SENTINEL,
            "copy runs with rcx intact once cap is reached"
        );
        assert_eq!(held, 0, "held counter resets once copy runs");

        // Boundary alpha values: just above waits; at/below FADED (including -0.0 and negative) runs.
        for (name, alpha, should_run) in [
            ("just above faded", 0.0041_f32, false),
            ("at faded", FADED, true),
            ("zero", 0.0_f32, true),
            ("negative zero", -0.0_f32, true),
            ("negative", -0.5_f32, true),
        ] {
            set_alpha(&mut pass_state, alpha);
            called_with = 0;
            run(pass_state.as_ptr(), 0, 0, SENTINEL);
            assert_eq!(
                called_with,
                if should_run { SENTINEL } else { 0 },
                "case {name}"
            );
            if should_run {
                assert_eq!(held, 0, "case {name}");
            }
        }
    }
}
