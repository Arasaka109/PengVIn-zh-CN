use super::{DUE, FORCED, FRAME, HIDDEN, PED, RATES, TITLE, VIEWS, last_seen};
use super::{part_of, player, rate_of, read, same};
use pengvin_loader::replace::{Call, ReplaceError, replace_all};
use std::sync::OnceLock;

const AFTER_PHYSICS: u8 = 0x4;
const POSE: usize = 0x92e_3528;
const GROUP: usize = 0xe8;

type AfterPhysics = unsafe extern "win64" fn(*const u8, usize, usize, usize) -> u64;
type AfterCamera = unsafe extern "win64" fn(*mut u8, f32, usize) -> u64;

struct Passes {
    after_physics: AfterPhysics,
    after_camera: AfterCamera,
}

static PASSES: OnceLock<Passes> = OnceLock::new();

/// People posed together wait for each other's update, so skipping one stops the frame for good.
unsafe fn grouped(director: *const u8, pose: u8) -> bool {
    unsafe {
        let pose = part_of(director, pose);
        !pose.is_null() && read::<usize>(pose, GROUP) != 0
    }
}

unsafe fn unwatched(director: *const u8, rate: *const u8, frame: u32) -> bool {
    unsafe {
        let entity: *const u8 = read(director, 0);
        !rate.is_null()
            && read::<u8>(entity, 0x30) == PED
            && entity != player(RATES.get().unwrap())
            && read::<u8>(rate, 0xe8) & VIEWS == 0
            && read::<u8>(rate, 0x119) & FORCED == 0
            && last_seen(read(entity, 0x9c)).is_some_and(|last| frame.wrapping_sub(last) > HIDDEN)
            && !grouped(director, TITLE.get().unwrap().global(POSE))
    }
}

unsafe extern "win64" fn after_physics(
    part: *const u8,
    second: usize,
    third: usize,
    counter: usize,
) -> u64 {
    unsafe {
        let director: *const u8 = read(part, 0x30);
        let rate = rate_of(RATES.get().unwrap(), director);
        if !unwatched(director, rate, TITLE.get().unwrap().global(FRAME)) {
            return (PASSES.get().unwrap().after_physics)(part, second, third, counter);
        }
        let marks: u8 = read(rate, 0x119);
        if marks & DUE != 0 || read::<u8>(rate, 0x116) == 0 && read::<u8>(rate, 0x11a) & DUE != 0 {
            rate.add(0x119).write(marks | AFTER_PHYSICS);
        }
        1
    }
}

unsafe extern "win64" fn after_camera(director: *mut u8, step: f32, counter: usize) -> u64 {
    unsafe {
        let frame: u32 = TITLE.get().unwrap().global(FRAME);
        if !unwatched(director, rate_of(RATES.get().unwrap(), director), frame) {
            return (PASSES.get().unwrap().after_camera)(director, step, counter);
        }
        if read::<u32>(director, 0x408) == frame || read::<u32>(director, 0x418) == 1 {
            director.add(0x40c).cast::<u32>().write_unaligned(frame);
        }
        1
    }
}

pub(super) unsafe fn install(base: usize) -> Result<(), ReplaceError> {
    let same = |start, end, expected| unsafe { same(base, start, end, expected) };
    let known = same(
        0x506_4f50,
        0x506_502d,
        "fc26e0c9d445cf72eb75cc68605b14b2b01813688a607d7609adcbf7bbb8970c",
    ) && same(
        0x500_1b40,
        0x500_1cab,
        "85775994050069c31343b4feb3dd52de67f4c236af213a74b07ef8b9ed797779",
    ) && same(
        0x4ed_e945,
        0x4ed_e9ae,
        "9c3f532edef22e0c18ca6ea9de7683d487c1a722db215bc0fcc15bf933fcb83e",
    );
    if !known {
        tracing::warn!("unwatched people: keeping the title's own");
        return Ok(());
    }
    let passes = unsafe {
        Passes {
            after_physics: std::mem::transmute::<usize, AfterPhysics>(base + 0x506_4f50),
            after_camera: std::mem::transmute::<usize, AfterCamera>(base + 0x500_1b40),
        }
    };
    if PASSES.set(passes).is_err() {
        return Ok(());
    }
    let calls = [
        Call {
            name: "unwatched_after_physics",
            at: base + 0x506_4f30,
            expected: [0xe8, 0x1b, 0x00, 0x00, 0x00],
            with: after_physics as *const () as usize,
        },
        Call {
            name: "unwatched_after_camera",
            at: base + 0x399_458d,
            expected: [0xe8, 0xae, 0xd5, 0x66, 0x01],
            with: after_camera as *const () as usize,
        },
    ];
    match unsafe { replace_all(&[], &calls) } {
        Ok(_) => Ok(()),
        Err(error @ ReplaceError::NotPutBack { .. }) => Err(error),
        Err(error) => {
            tracing::warn!(%error, "unwatched people: keeping the title's own");
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_people_posed_together_are_grouped() {
        const KIND: u8 = 2;
        const SLOT: u8 = 3;
        let mut pose = [0u64; 0x20];
        let mut director = [0u64; 0x40];
        let at = director.as_mut_ptr().cast::<u8>();
        let row = 0x18 + usize::from(KIND) * 6;
        unsafe {
            at.add(row).write_bytes(0x1e, 6);
            assert!(!grouped(at, KIND), "no pose");
            at.add(row + 1).write(SLOT);
            let held = at.add(0xa0 + usize::from(SLOT) * 8).cast::<*mut u64>();
            held.write(pose.as_mut_ptr());
            assert!(!grouped(at, KIND), "a pose of their own");
            pose[GROUP / 8] = 1;
            held.write(pose.as_mut_ptr());
            assert!(grouped(at, KIND), "a pose shared with others");
        }
    }
}
