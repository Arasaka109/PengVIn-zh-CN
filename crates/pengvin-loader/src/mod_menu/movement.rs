//! Scale the local player's animation velocity where physics consumes it.
//!
//! Script velocity writes are replaced by locomotion before this point. Keep the
//! scaling local to integration so it cannot compound across physics steps.

use std::sync::atomic::{AtomicUsize, Ordering};

use pengvin_probe::Mutex;

const INTEGRATE: usize = 0x444_7040;
const PLAYER_SLOT: usize = 0x74d_b168;
const PLAYER_TYPE: usize = 0x62f_7170;
const VELOCITY: usize = 0xd0;

static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static SETTINGS: Mutex<Settings> = Mutex::new(Settings {
    source: 0,
    speed: 1.0,
    jump: 1.0,
});

#[derive(Clone, Copy)]
struct Settings {
    source: usize,
    speed: f32,
    jump: f32,
}

fn word(at: usize) -> Option<usize> {
    let mut bytes = [0; 8];
    crate::title_read::read(at as u64, &mut bytes).then(|| usize::from_le_bytes(bytes))
}

pub(super) fn update(base: usize, active: bool, speed: f32, jump: f32) {
    let source = if active && (speed != 1.0 || jump != 1.0) {
        word(base + PLAYER_SLOT)
            .filter(|&ped| word(ped) == Some(base + PLAYER_TYPE))
            .and_then(|ped| word(ped + 0x38))
            .unwrap_or(0)
    } else {
        0
    };
    *SETTINGS.lock().unwrap_or_else(|e| e.into_inner()) = Settings {
        source,
        speed,
        jump,
    };
}

/// # Safety
/// The title image remains mapped and no title thread is running yet.
pub(super) unsafe fn install(base: usize, size: usize) {
    use crate::frame_rate::Patched;
    use crate::resolution::{Site, matches};

    // Verify both the entry and the owner/velocity loads whose layouts we use.
    let sites = [
        Site {
            at: INTEGRATE,
            what: "player velocity integration",
            bytes: &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55],
        },
        Site {
            at: INTEGRATE + 0x9c,
            what: "physics owner and velocity",
            bytes: &[
                0x48, 0x8b, 0x41, 0x08, 0xc5, 0xf8, 0x28, 0xb9, 0xd0, 0, 0, 0,
            ],
        },
    ];
    // SAFETY: the mapped image is provided by the caller; matches checks bounds.
    if !sites
        .iter()
        .all(|site| unsafe { matches(base, size, site) } == Patched::Done)
        || PLAYER_SLOT + 8 > size
    {
        tracing::warn!("mod menu: player movement hook does not match this title");
        return;
    }
    // SAFETY: complete, non-relative push instructions; the verified function
    // takes three pointer arguments using Win64 and the trampoline preserves it.
    match unsafe {
        crate::detour::detour(
            base + INTEGRATE,
            sites[0].bytes,
            &[],
            integrate as *const () as usize,
            &ORIGINAL,
        )
    } {
        Ok(()) => tracing::info!("mod menu: player movement integration hooked"),
        Err(why) => tracing::warn!(%why, "mod menu: player movement hook failed"),
    }
}

type Integrate = extern "win64" fn(usize, usize, usize) -> usize;

extern "win64" fn integrate(actor: usize, step: usize, parent: usize) -> usize {
    // SAFETY: detour publishes the trampoline before installing the jump.
    let original: Integrate = unsafe { std::mem::transmute(ORIGINAL.load(Ordering::Acquire)) };
    let settings = if pengvin_core::menu::noclip_on() {
        None
    } else {
        SETTINGS.try_lock().ok().map(|s| *s)
    };
    // SAFETY: the original function reads this actor's owner and velocity at
    // these verified offsets; this hook executes on that same physics thread.
    unsafe { integrate_with(actor, step, parent, settings, original) }
}

unsafe fn integrate_with(
    actor: usize,
    step: usize,
    parent: usize,
    settings: Option<Settings>,
    original: Integrate,
) -> usize {
    let Some(settings) = settings.filter(|s| s.source != 0) else {
        return original(actor, step, parent);
    };
    // SAFETY: actor is live for the duration of the integration call.
    if unsafe { ((actor + 8) as *const usize).read_unaligned() } != settings.source {
        return original(actor, step, parent);
    }
    let velocity = (actor + VELOCITY) as *mut [f32; 3];
    // SAFETY: verified velocity offset; leave its fourth, packed metadata lane alone.
    let before = unsafe { velocity.read_unaligned() };
    if !before.iter().all(|v| v.is_finite()) {
        return original(actor, step, parent);
    }
    let scaled = [
        before[0] * settings.speed,
        before[1] * settings.speed,
        if before[2] > 0.0 {
            before[2] * settings.jump
        } else {
            before[2]
        },
    ];
    if !scaled.iter().all(|v| v.is_finite()) {
        return original(actor, step, parent);
    }
    // SAFETY: the owning physics thread consumes this temporary input immediately.
    unsafe { velocity.write_unaligned(scaled) };
    let result = original(actor, step, parent);
    // SAFETY: integration does not destroy the actor. Restore the input so a
    // second integration never multiplies a previously scaled velocity.
    unsafe { velocity.write_unaligned(before) };
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[repr(C, align(16))]
    struct Actor {
        header: [usize; 2],
        padding: [u8; VELOCITY - 16],
        velocity: [f32; 3],
        metadata: u32,
    }

    extern "win64" fn observe(actor: usize, output: usize, result: usize) -> usize {
        // SAFETY: the test passes its live Actor and output array.
        unsafe { *(output as *mut [f32; 3]) = (*(actor as *const Actor)).velocity };
        result
    }

    #[test]
    fn integration_scales_only_the_selected_actor_and_restores_its_input() {
        for (source, speed, jump, z, expected) in [
            (7, 2.0, 3.0, 4.0, [4.0, -6.0, 12.0]),
            (7, 2.0, 3.0, -4.0, [4.0, -6.0, -4.0]),
            (7, 1.0, 1.0, 4.0, [2.0, -3.0, 4.0]),
            (8, 2.0, 3.0, 4.0, [2.0, -3.0, 4.0]),
            (0, 2.0, 3.0, 4.0, [2.0, -3.0, 4.0]),
        ] {
            let mut actor = Actor {
                header: [0, 7],
                padding: [0; VELOCITY - 16],
                velocity: [2.0, -3.0, z],
                metadata: 0xffff_ffff,
            };
            let mut output = [0.0f32; 3];
            let settings = Some(Settings {
                source,
                speed,
                jump,
            });
            // Exercise repeated integration: the multiplier must not compound.
            for _ in 0..2 {
                // SAFETY: actor and output remain live for the synchronous call.
                let result = unsafe {
                    integrate_with(
                        &mut actor as *mut _ as usize,
                        &mut output as *mut _ as usize,
                        42,
                        settings,
                        observe,
                    )
                };
                assert_eq!(result, 42);
                assert_eq!(output, expected);
                assert_eq!(actor.velocity, [2.0, -3.0, z]);
                assert_eq!(actor.metadata, 0xffff_ffff);
            }
        }
    }

    #[test]
    fn invalid_or_overflowing_velocity_is_forwarded_unchanged() {
        for x in [f32::NAN, f32::INFINITY, f32::MAX] {
            let mut actor = Actor {
                header: [0, 7],
                padding: [0; VELOCITY - 16],
                velocity: [x, 3.0, 4.0],
                metadata: 0,
            };
            let mut output = [0.0f32; 3];
            // SAFETY: actor and output remain live for the synchronous call.
            unsafe {
                integrate_with(
                    &mut actor as *mut _ as usize,
                    &mut output as *mut _ as usize,
                    0,
                    Some(Settings {
                        source: 7,
                        speed: 10.0,
                        jump: 10.0,
                    }),
                    observe,
                )
            };
            assert_eq!(output.map(f32::to_bits), actor.velocity.map(f32::to_bits));
            assert_eq!(actor.velocity[0].to_bits(), x.to_bits());
        }
    }
}
