//! The volume line on the car's and the headphones' radio wheel, as the title shows it on a radio in
//! the world, and the volume it sets heard in the car and on the headphones.
//!
//! The title's radio script fills the wheel with one function of its main program. That function
//! keeps in its first local whether the wheel's source is a radio in the world (the source's kind,
//! +0x10: 0 headphones, 1 vehicle, 2 world), then creates an empty text
//! (`HUD::_CREATE_EMPTY_LOCALIZED_TEXT`) and, only when that local is set, fills the volume label and
//! the VOLUME prompt; the press handler and `AUDIO::_SET_ENTITY_RADIO_VOLUME` follow from them. A
//! hook on that native sets the local for headphones and vehicles when the native is called by that
//! very instruction: the title's code does the rest, on the player for the headphones and on the
//! vehicle for the car.
//!
//! The script VM: the current script thread is the title's TLS +0x1478; its frame (+0x48) holds the
//! program counter of the native call (+0x0, written before the call), the program (+0x8), the
//! arguments (+0x10) and the locals (+0x18). The function's first argument holds the source at +0x28.
//!
//! The title mixes a radio through two channels of its emitter: one heard from outside, which the
//! radio's volume reaches through its sound profile, and one heard inside, from the car's seat or
//! the headphones, which the volume never reaches. A radio in the world has only the first; its
//! profile turns the volume into 2 dB at 0 up to 12 dB at 1. Every frame the emitter's update
//! (`A`) asks its class (vtable +0xb0) to set the inside channel's level, in dB, from its share of
//! the mix; the car's and the headphones' class does so by jumping to the title's level setter. A
//! hook on that setter adds the world radio's change in level to the inside channel when the call
//! comes from there, counted from MEDIUM, where a car's radio starts: MEDIUM sounds as the title
//! plays it. The emitter is `rdi` there, and its volume is at +0x39c.
//!
//! The title never sets the headphones' volume, which then reads 0 and shows as LOW. Every few
//! frames, while it reads 0, the mod sets it to MEDIUM through the native, as the wheel would.

use std::ffi::c_void;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use pengvin_mod::gate::Gate;
use pengvin_mod::hooks::{Memory, Regs};
use pengvin_mod::{Host, LogLevel, NativeMod, declare_mod, native_hook};

/// `HUD::_CREATE_EMPTY_LOCALIZED_TEXT`'s handler, and its first instructions:
/// `push rsi; push rdi; push rbx; sub rsp, 0x30`.
const NATIVE: usize = 0x375_8810;
const NATIVE_HEAD: [u8; 7] = [0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x30];

const TLS_SCRIPT_THREAD: usize = 0x1478;
const THREAD_FRAME: usize = 0x48;
const FRAME_PC: usize = 0x0;
const FRAME_PROGRAM: usize = 0x8;
const FRAME_ARGS: usize = 0x10;
const FRAME_LOCALS: usize = 0x18;
const ARG_SOURCE: usize = 0x28;
const SOURCE_KIND: usize = 0x10;
const HEADPHONES: u32 = 0;
const VEHICLE: u32 = 1;

/// The function's code in the program, from its entry to the test of its first local, as the title
/// 1.0.2.1 has it (its bytecode is encoded); the native call is at `CALL`.
const CODE_AT: usize = 0x12_da07;
const CALL: usize = 0x12_da1d;
const CODE: [u8; 40] = [
    0x37, 0xab, 0x94, 0x03, 0x8b, 0x25, 0x68, 0x40, 0xe0, 0x4f, 0x21, 0xc9, 0xb8, 0x65, 0xb7, 0x8c,
    0x1a, 0x90, 0x24, 0x0a, 0xf4, 0x10, 0x1f, 0xcd, 0xd5, 0x3c, 0x8e, 0x99, 0xc1, 0xb5, 0x18, 0x1b,
    0x19, 0xb7, 0xe3, 0x21, 0x21, 0x94, 0xa7, 0xb6,
];

/// The title's setter of a channel's level (`rcx` the channel, `xmm1` its level in dB), and its
/// first instructions: `vmovd eax, xmm1; and eax, 0x7fffffff`.
const LEVEL_SETTER: usize = 0x4e6_3040;
const LEVEL_SETTER_HEAD: [u8; 9] = [0xc5, 0xf9, 0x7e, 0xc8, 0x25, 0xff, 0xff, 0xff, 0x7f];
/// In the emitter's update `A`: `mov rax, [rdi]; mov rcx, rdi; vmovaps xmm1, xmm6;
/// call [rax + 0xb0]`, the class's setting of the inside channel. The setter, entered by the
/// class's jump, returns where that call does.
const INSIDE_CALL: usize = 0x42_b9a1;
const INSIDE_CALL_CODE: [u8; 16] = [
    0x48, 0x8b, 0x07, 0x48, 0x89, 0xf9, 0xc5, 0xf8, 0x28, 0xce, 0xff, 0x90, 0xb0, 0x00, 0x00, 0x00,
];
const INSIDE_RETURN: usize = INSIDE_CALL + INSIDE_CALL_CODE.len();
const EMITTER_VOLUME: usize = 0x39c;

const PLAYER_PED_ID: u64 = 0x6471_f11f_f69d_8a77;
const GET_ENTITY_RADIO_LOUDNESS: u64 = 0x93d7_d93c_9651_8e53;
const SET_ENTITY_RADIO_VOLUME: u64 = 0x3abe_57d5_95f9_ad3f;
/// How often, in frames, the headphones' volume is looked at.
const HEADPHONES_EVERY: u32 = 30;

/// The volumes the wheel sets.
const LOW: f32 = 0.25;
const MEDIUM: f32 = 0.75;
/// What a world radio's profile adds to its level per unit of volume.
const DB_PER_VOLUME: f32 = 10.0;

/// What the inside channel of a radio at `volume` gains over the title's, in dB. A volume never
/// set, 0, is MEDIUM's.
fn inside_gain(volume: f32) -> f32 {
    if volume <= 0.0 {
        return 0.0;
    }
    DB_PER_VOLUME * (volume.clamp(LOW, 1.0) - MEDIUM)
}

static BASE: AtomicUsize = AtomicUsize::new(0);
static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static MEMORY: OnceLock<Memory> = OnceLock::new();
static GATE: Gate = Gate::new();

/// `size_of::<T>()` bytes at `at`, as `read` finds them.
fn read<T: Copy + Default>(read: &impl Fn(usize, &mut [u8]) -> bool, at: usize) -> Option<T> {
    let mut value = T::default();
    // SAFETY: `value` is plain data of `size_of::<T>()` bytes.
    let bytes =
        unsafe { std::slice::from_raw_parts_mut((&raw mut value).cast::<u8>(), size_of::<T>()) };
    read(at, bytes).then_some(value)
}

/// The first local of the wheel's function, when `thread` is in its native call and the wheel's
/// source is the headphones or a vehicle; `get` reads the title's memory.
fn local_to_set(get: &impl Fn(usize, &mut [u8]) -> bool, thread: usize) -> Option<usize> {
    let frame = read::<usize>(get, thread.wrapping_add(THREAD_FRAME)).filter(|&f| f != 0)?;
    let program = read::<usize>(get, frame.wrapping_add(FRAME_PROGRAM)).filter(|&p| p != 0)?;
    if read::<usize>(get, frame.wrapping_add(FRAME_PC))? != program.wrapping_add(CALL) {
        return None;
    }
    let mut code = [0u8; CODE.len()];
    if !get(program.wrapping_add(CODE_AT), &mut code) || code != CODE {
        return None;
    }
    let args = read::<usize>(get, frame.wrapping_add(FRAME_ARGS))?;
    let first = read::<usize>(get, args)?;
    let source = read::<usize>(get, first.wrapping_add(ARG_SOURCE)).filter(|&s| s != 0)?;
    let kind = read::<u32>(get, source.wrapping_add(SOURCE_KIND))?;
    if kind != HEADPHONES && kind != VEHICLE {
        return None;
    }
    read::<usize>(get, frame.wrapping_add(FRAME_LOCALS)).filter(|&l| l != 0)
}

native_hook!(fn create_empty_text => create_empty_text_from);

extern "win64" fn create_empty_text_from(context: *mut c_void, caller: usize) {
    if let Some(memory) = MEMORY.get() {
        GATE.run(caller, || {
            let get = |at: usize, out: &mut [u8]| memory.read(at, out);
            let block = memory.title_tls_block();
            if block != 0
                && let Some(thread) =
                    read::<usize>(&get, block.wrapping_add(TLS_SCRIPT_THREAD)).filter(|&t| t != 0)
                && let Some(local) = local_to_set(&get, thread)
            {
                // SAFETY: the local the title's function tests next, a script value of 8 bytes.
                unsafe { memory.write(local, &1u64.to_le_bytes()) };
            }
        });
    }
    // SAFETY: the handler as it was, which the host stores before the jump to the hook goes live.
    let original: extern "win64" fn(*mut c_void) =
        unsafe { std::mem::transmute(ORIGINAL.load(Ordering::Acquire)) };
    original(context);
}

/// Before the level setter: raises or lowers the inside channel of the car's or the headphones'
/// radio by its volume.
unsafe extern "C" fn set_level_before(_: usize, regs: *mut Regs) {
    // SAFETY: the host passes this thread's saved frame.
    let regs = unsafe { &mut *regs };
    let base = BASE.load(Ordering::Relaxed);
    if regs.ret as usize != base.wrapping_add(INSIDE_RETURN) {
        return;
    }
    let Some(memory) = MEMORY.get() else { return };
    let emitter = regs.rdi as usize;
    let get = |at: usize, out: &mut [u8]| memory.read(at, out);
    if let Some(volume) = read::<f32>(&get, emitter.wrapping_add(EMITTER_VOLUME)) {
        regs.set_xmm_f32(1, regs.xmm_f32(1) + inside_gain(volume));
    }
}

struct RadioVolume {
    host: Host,
}

impl NativeMod for RadioVolume {
    fn init(host: Host) -> Result<Self, String> {
        let base = host.title_base();
        let mut head = [0u8; NATIVE_HEAD.len()];
        let mut setter = [0u8; LEVEL_SETTER_HEAD.len()];
        let mut inside = [0u8; INSIDE_CALL_CODE.len()];
        let size = host.title_image_size() as usize;
        if base == 0
            || [NATIVE, LEVEL_SETTER, INSIDE_CALL]
                .iter()
                .any(|&at| at + 16 > size)
            || !host.memory().read(base + NATIVE, &mut head)
            || !host.memory().read(base + LEVEL_SETTER, &mut setter)
            || !host.memory().read(base + INSIDE_CALL, &mut inside)
            || head != NATIVE_HEAD
            || setter != LEVEL_SETTER_HEAD
            || inside != INSIDE_CALL_CODE
        {
            return Err("the title's bytes differ".to_owned());
        }
        BASE.store(base, Ordering::Relaxed);
        let _ = MEMORY.set(host.memory());
        // SAFETY: called from the mod's entry, before the title runs; the head is whole
        // instructions of the setter's entry, none relative, and the callback lives as long as the
        // process.
        let staged = unsafe {
            host.hooks().stage_entry(
                base + LEVEL_SETTER,
                &LEVEL_SETTER_HEAD,
                Some(set_level_before),
                None,
                0,
                None,
            )
        };
        if !staged {
            return Err("the level setter could not be hooked".to_owned());
        }
        // SAFETY: the head is whole instructions of the native's Win64 handler, none relative, and
        // `create_empty_text` takes its one argument as the handler does.
        let hooked = unsafe {
            host.hooks().install_detour_into(
                base + NATIVE,
                Some(&NATIVE_HEAD),
                create_empty_text as *const () as usize,
                &ORIGINAL,
            )
        };
        if !hooked {
            return Err("the native's handler could not be hooked".to_owned());
        }
        host.log(
            LogLevel::Info,
            "on the car's and the headphones' radio wheel and in their sound",
        );
        Ok(Self { host })
    }

    fn tick(&self, frame: u32, _: f64, player_ready: bool) {
        if !player_ready || !frame.is_multiple_of(HEADPHONES_EVERY) {
            return;
        }
        let natives = self.host.natives();
        // SAFETY: `tick` runs on the script thread; the natives take the player's two cells and,
        // for the volume, a float and a flag.
        unsafe {
            let Some([lo, hi]) = natives
                .call::<2>(PLAYER_PED_ID, &[])
                .filter(|&[lo, hi]| lo | hi != 0)
            else {
                return;
            };
            let volume = natives.call::<1>(GET_ENTITY_RADIO_LOUDNESS, &[lo, hi]);
            if volume.is_some_and(|[v]| f32::from_bits(v as u32) <= 0.0) {
                natives.call_void(
                    SET_ENTITY_RADIO_VOLUME,
                    &[lo, hi, u64::from(MEDIUM.to_bits()), 0],
                );
            }
        }
    }
}

declare_mod!(RadioVolume);

#[cfg(test)]
mod tests {
    use super::*;

    /// A thread in the wheel's native call, its source of `kind`, in a program of `CODE`.
    struct Wheel {
        program: Vec<u8>,
        frame: [usize; 4],
        args: [usize; 1],
        first: [usize; 6],
        source: [u32; 6],
        locals: [u64; 2],
        thread: [usize; 10],
    }

    impl Wheel {
        fn new(kind: u32) -> Box<Self> {
            let mut program = vec![0u8; CODE_AT + CODE.len()];
            program[CODE_AT..].copy_from_slice(&CODE);
            let mut wheel = Box::new(Wheel {
                program,
                frame: [0; 4],
                args: [0],
                first: [0; 6],
                source: [0; 6],
                locals: [0; 2],
                thread: [0; 10],
            });
            wheel.source[SOURCE_KIND / 4] = kind;
            wheel.first[ARG_SOURCE / 8] = wheel.source.as_ptr() as usize;
            wheel.args[0] = wheel.first.as_ptr() as usize;
            let program = wheel.program.as_ptr() as usize;
            wheel.frame = [
                program + CALL,
                program,
                wheel.args.as_ptr() as usize,
                wheel.locals.as_ptr() as usize,
            ];
            wheel.thread[THREAD_FRAME / 8] = wheel.frame.as_ptr() as usize;
            wheel
        }

        fn set(&self) -> bool {
            // Every address the wheel holds is in its own memory.
            let get = |at: usize, out: &mut [u8]| {
                // SAFETY: as above; `out` is a buffer of its own.
                unsafe {
                    std::ptr::copy_nonoverlapping(at as *const u8, out.as_mut_ptr(), out.len())
                };
                true
            };
            local_to_set(&get, self.thread.as_ptr() as usize) == Some(self.locals.as_ptr() as usize)
        }
    }

    /// What a case changes in the wheel before the native's call.
    type Change = fn(&mut Wheel);

    #[test]
    fn only_the_wheels_call_for_headphones_or_a_vehicle_sets_the_local() {
        let cases: [(&str, u32, Change, bool); 6] = [
            ("headphones", HEADPHONES, |_| {}, true),
            ("vehicle", VEHICLE, |_| {}, true),
            ("world radio, already set by the title", 2, |_| {}, false),
            ("unknown kind", 3, |_| {}, false),
            (
                "another call of the native",
                VEHICLE,
                |w| w.frame[0] += 8,
                false,
            ),
            (
                "other code at the place",
                VEHICLE,
                |w| w.program[CODE_AT + 1] ^= 1,
                false,
            ),
        ];
        for (name, kind, change, want) in cases {
            let mut wheel = Wheel::new(kind);
            change(&mut wheel);
            assert_eq!(wheel.set(), want, "case {name}");
        }
    }
    #[test]
    fn each_volume_is_heard_as_on_a_world_radio_with_medium_as_the_title_plays() {
        let cases = [
            ("never set", 0.0, 0.0),
            ("LOW", LOW, -5.0),
            ("MEDIUM", MEDIUM, 0.0),
            ("HIGH", 1.0, 2.5),
        ];
        for (name, volume, want) in cases {
            let got = inside_gain(volume);
            assert!(
                (got - want).abs() < 1e-4,
                "case {name}: {got} dB, want {want}"
            );
        }
    }
}
