use super::*;
use pengvin_loader::detour::{detour, patch, restore_bytes};
use pengvin_loader::near::absolute_jump;
use pengvin_loader::replace::rewrite_call;

const RDI_SENTINEL: usize = 0x0bad_f00d_cafe_babe;
const NATIVE_SENTINEL: usize = 0x1111_2222_3333_4444;

static POSE_TEST_GUARD: Guard = Guard::new(0);
static POSE_DETOUR_ORIG: AtomicUsize = AtomicUsize::new(0);
static SEEN_RET: AtomicUsize = AtomicUsize::new(0);
static SEEN_RDI: AtomicUsize = AtomicUsize::new(0);
static SEEN_ARGS: [AtomicUsize; 4] = [
    AtomicUsize::new(0),
    AtomicUsize::new(0),
    AtomicUsize::new(0),
    AtomicUsize::new(0),
];

unsafe extern "win64" fn fake_pose_native(_a: usize, _b: usize, _c: usize, _d: usize) -> usize {
    NATIVE_SENTINEL
}

bypass_thunk!(
    fake_pose_bypass(a: usize, b: usize, c: usize, d: usize) -> usize
    => POSE_TEST_GUARD, fake_pose_native
);

/// Records the live `[rsp]` return address and `rdi` before handing off to `record_detour`,
/// mirroring a mod detour that inspects the caller's stack frame and callee-saved registers.
#[unsafe(naked)]
unsafe extern "win64" fn inspect_detour_entry() {
    core::arch::naked_asm!(
        "mov rax, qword ptr [rsp]",
        "mov qword ptr [rip + {seen_ret}], rax",
        "mov qword ptr [rip + {seen_rdi}], rdi",
        "jmp {body}",
        seen_ret = sym SEEN_RET,
        seen_rdi = sym SEEN_RDI,
        body = sym record_detour,
    );
}

unsafe extern "win64" fn record_detour(a: usize, b: usize, c: usize, d: usize) -> usize {
    SEEN_ARGS[0].store(a, Ordering::Relaxed);
    SEEN_ARGS[1].store(b, Ordering::Relaxed);
    SEEN_ARGS[2].store(c, Ordering::Relaxed);
    SEEN_ARGS[3].store(d, Ordering::Relaxed);
    let orig = POSE_DETOUR_ORIG.load(Ordering::Acquire);
    if orig != 0 {
        let f: unsafe extern "win64" fn(usize, usize, usize, usize) -> usize =
            unsafe { std::mem::transmute(orig) };
        (unsafe { f(a, b, c, d) }) + 100
    } else {
        a + b + c + d + 200
    }
}

#[test]
fn bypass_thunk_delegates_with_exact_caller_frame_when_detoured_or_patched_and_resumes_when_restored()
 {
    // Layout on a 4 KiB RX code page:
    //   0x00: caller(rcx, rdx, r8, r9):
    //         push rdi
    //         sub rsp, 0x20
    //         movabs rdi, RDI_SENTINEL
    //         call target (at offset 0x0f, 5 bytes -> return addr is page + 0x14)
    //         add rsp, 0x20
    //         pop rdi
    //         ret
    //   0x40: target(rcx, rdx, r8, r9) -> rcx + rdx + r8 + r9
    //         14 NOPs + body (so both E9 detour and 14-byte FF 25 indirect jump fit)
    const CALL_OFF: usize = 0x0f;
    const RET_OFF: usize = CALL_OFF + 5;
    const TARGET_OFF: usize = 0x40;

    let mut code = [0xCCu8; 0x80];
    let mut p = 0usize;
    code[p] = 0x57; // push rdi
    p += 1;
    code[p..p + 4].copy_from_slice(&[0x48, 0x83, 0xEC, 0x20]); // sub rsp, 0x20
    p += 4;
    code[p..p + 2].copy_from_slice(&[0x48, 0xBF]); // movabs rdi, imm64
    p += 2;
    code[p..p + 8].copy_from_slice(&(RDI_SENTINEL as u64).to_le_bytes());
    p += 8;
    assert_eq!(p, CALL_OFF);
    let rel = (TARGET_OFF as i32) - (RET_OFF as i32);
    code[p] = 0xE8;
    code[p + 1..p + 5].copy_from_slice(&rel.to_le_bytes());
    let call_bytes: [u8; 5] = code[CALL_OFF..RET_OFF].try_into().unwrap();
    p += 5;
    assert_eq!(p, RET_OFF);
    code[p..p + 6].copy_from_slice(&[0x48, 0x83, 0xC4, 0x20, 0x5F, 0xC3]); // add rsp, 0x20; pop rdi; ret

    // Target at 0x40: 14 NOPs + lea rax, [rcx + rdx]; add rax, r8; add rax, r9; ret
    let mut target_code = [0x90u8; 14].to_vec();
    target_code.extend_from_slice(&[
        0x48, 0x8D, 0x04, 0x11, // lea rax, [rcx + rdx]
        0x4C, 0x01, 0xC0, // add rax, r8
        0x4C, 0x01, 0xC8, // add rax, r9
        0xC3, // ret
    ]);
    let original_prologue = target_code[..14].to_vec();
    code[TARGET_OFF..TARGET_OFF + target_code.len()].copy_from_slice(&target_code);

    let page = pengvin_linux::mem::code(&code).unwrap().as_ptr() as usize;
    let caller: unsafe extern "win64" fn(usize, usize, usize, usize) -> usize =
        unsafe { std::mem::transmute(page) };
    let target = page + TARGET_OFF;

    // Baseline: stock caller reaches stock target.
    assert_eq!(unsafe { caller(1, 2, 3, 4) }, 10);

    // Arm guard and rewrite call site to our bypass thunk (same order as `install()`).
    unsafe {
        POSE_TEST_GUARD.arm(target);
        rewrite_call(
            "pose_test",
            page + CALL_OFF,
            call_bytes,
            fake_pose_bypass as *const () as usize,
        )
        .unwrap();
    }

    // 1. Untouched target -> native fast path runs.
    assert_eq!(unsafe { caller(1, 2, 3, 4) }, NATIVE_SENTINEL);

    // 2. E9 detour installed on target -> bypass delegates with exact return address,
    //    rdi, all 4 register arguments, and return value.
    unsafe {
        detour(
            target,
            &original_prologue[..5],
            &[],
            inspect_detour_entry as *const () as usize,
            &POSE_DETOUR_ORIG,
        )
        .unwrap();
    }
    assert_eq!(unsafe { caller(10, 20, 30, 40) }, 200);
    assert_eq!(SEEN_RET.load(Ordering::Relaxed), page + RET_OFF);
    assert_eq!(SEEN_RDI.load(Ordering::Relaxed), RDI_SENTINEL);
    assert_eq!(
        SEEN_ARGS.each_ref().map(|a| a.load(Ordering::Relaxed)),
        [10, 20, 30, 40]
    );

    // 3. Restoring original bytes automatically resumes the native fast path.
    unsafe { restore_bytes(target, &original_prologue[..5]).unwrap() };
    POSE_DETOUR_ORIG.store(0, Ordering::Release);
    assert_eq!(unsafe { caller(1, 2, 3, 4) }, NATIVE_SENTINEL);

    // 4. Direct 14-byte indirect jump (`FF 25 00 00 00 00 <u64>`) on target -> bypass
    //    delegates with exact caller frame and registers.
    SEEN_RET.store(0, Ordering::Relaxed);
    SEEN_RDI.store(0, Ordering::Relaxed);
    let indirect = absolute_jump(inspect_detour_entry as *const () as usize);
    unsafe { patch(target, &original_prologue, &indirect).unwrap() };
    assert_eq!(unsafe { caller(5, 6, 7, 8) }, 226);
    assert_eq!(SEEN_RET.load(Ordering::Relaxed), page + RET_OFF);
    assert_eq!(SEEN_RDI.load(Ordering::Relaxed), RDI_SENTINEL);
    assert_eq!(
        SEEN_ARGS.each_ref().map(|a| a.load(Ordering::Relaxed)),
        [5, 6, 7, 8]
    );

    // 5. Restoring original bytes resumes the native fast path again.
    unsafe { restore_bytes(target, &original_prologue).unwrap() };
    assert_eq!(unsafe { caller(1, 2, 3, 4) }, NATIVE_SENTINEL);
}

static PAIR_POSE_GUARD: Guard = Guard::new(0);
static PAIR_SETTLE_GUARD: Guard = Guard::new(0);
static PAIR_TRIED_SETTLE: AtomicUsize = AtomicUsize::new(0);
static PAIR_RAN_POSED: AtomicUsize = AtomicUsize::new(0);
static PAIR_POSE_HOOK_CALLS: AtomicUsize = AtomicUsize::new(0);
static PAIR_SETTLE_NATIVE_CALLS: AtomicUsize = AtomicUsize::new(0);
static PAIR_SETTLE_HOOK_CALLS: AtomicUsize = AtomicUsize::new(0);
static PAIR_POSE_DETOUR_ORIG: AtomicUsize = AtomicUsize::new(0);
static PAIR_SETTLE_DETOUR_ORIG: AtomicUsize = AtomicUsize::new(0);

unsafe extern "win64" fn pair_pose_native(skeleton: *mut u8) {
    unsafe {
        run_pose(
            &PAIR_SETTLE_GUARD,
            skeleton,
            || {
                PAIR_TRIED_SETTLE.fetch_add(1, Ordering::Relaxed);
                true
            },
            || {
                PAIR_RAN_POSED.fetch_add(1, Ordering::Relaxed);
            },
        );
    }
}

bypass_thunk!(pair_pose_bypass(skeleton: *mut u8) => PAIR_POSE_GUARD, pair_pose_native);

unsafe extern "win64" fn pair_pose_detour(skeleton: *mut u8) {
    PAIR_POSE_HOOK_CALLS.fetch_add(1, Ordering::Relaxed);
    let orig = PAIR_POSE_DETOUR_ORIG.load(Ordering::Acquire);
    let f: unsafe extern "win64" fn(*mut u8) = unsafe { std::mem::transmute(orig) };
    unsafe { f(skeleton) };
}

unsafe extern "win64" fn pair_settle_native(skeleton: *mut u8) {
    run_settle(skeleton, || {
        PAIR_SETTLE_NATIVE_CALLS.fetch_add(1, Ordering::Relaxed);
    });
}

bypass_thunk!(pair_settle_bypass(skeleton: *mut u8) => PAIR_SETTLE_GUARD, pair_settle_native);

unsafe extern "win64" fn pair_settle_detour(skeleton: *mut u8) {
    PAIR_SETTLE_HOOK_CALLS.fetch_add(1, Ordering::Relaxed);
    let orig = PAIR_SETTLE_DETOUR_ORIG.load(Ordering::Acquire);
    let f: unsafe extern "win64" fn(*mut u8) = unsafe { std::mem::transmute(orig) };
    unsafe { f(skeleton) };
}

#[test]
fn read_pose_settle_skips_settle_only_when_no_entry_is_hooked() {
    // Three 16-byte-aligned dummy entry prologues on one RX code page (15 NOPs + ret each):
    //   0x00: pose entry
    //   0x20: settle entry
    //   0x40: read entry
    let mut code = [0x90u8; 0x60];
    code[0x0f] = 0xC3;
    code[0x2f] = 0xC3;
    code[0x4f] = 0xC3;
    let orig_five = [0x90u8; 5];
    let page = pengvin_linux::mem::code(&code).unwrap().as_ptr() as usize;
    let (pose_entry, settle_entry, read_entry) = (page, page + 0x20, page + 0x40);

    let read_guard = Guard::new(0);
    unsafe {
        PAIR_POSE_GUARD.arm(pose_entry);
        PAIR_SETTLE_GUARD.arm(settle_entry);
        read_guard.arm(read_entry);
    }

    let skel = 0x1234usize as *mut u8;
    let run_pair = |call_pose_inside_read: bool| {
        let b_tried = PAIR_TRIED_SETTLE.load(Ordering::Relaxed);
        let b_posed = PAIR_RAN_POSED.load(Ordering::Relaxed);
        let b_pose_hook = PAIR_POSE_HOOK_CALLS.load(Ordering::Relaxed);
        let b_settle_native = PAIR_SETTLE_NATIVE_CALLS.load(Ordering::Relaxed);
        let b_settle_hook = PAIR_SETTLE_HOOK_CALLS.load(Ordering::Relaxed);
        unsafe {
            run_read(&read_guard, skel, || {
                if call_pose_inside_read {
                    pair_pose_bypass(skel);
                }
            });
            pair_settle_bypass(skel);
        }
        (
            PAIR_TRIED_SETTLE.load(Ordering::Relaxed) - b_tried,
            PAIR_RAN_POSED.load(Ordering::Relaxed) - b_posed,
            PAIR_POSE_HOOK_CALLS.load(Ordering::Relaxed) - b_pose_hook,
            PAIR_SETTLE_NATIVE_CALLS.load(Ordering::Relaxed) - b_settle_native,
            PAIR_SETTLE_HOOK_CALLS.load(Ordering::Relaxed) - b_settle_hook,
        )
    };

    // 1. Nothing hooked: pose fuses settle, so settle is skipped.
    assert_eq!(run_pair(true), (1, 0, 0, 0, 0));

    // 2. Only settle detoured: pose still runs native `posed`, and settle hits the detour.
    unsafe {
        detour(
            settle_entry,
            &orig_five,
            &[],
            pair_settle_detour as *const () as usize,
            &PAIR_SETTLE_DETOUR_ORIG,
        )
        .unwrap();
    }
    assert_eq!(run_pair(true), (0, 1, 0, 0, 1));

    // 3. Even if settle is detoured after SETTLED was already armed, the bypass thunk still
    //    routes to the detoured settle entry; once restored, a read that exits early without
    //    posing does not observe a stale SETTLED pointer.
    SETTLED.set(skel);
    let before_hook = PAIR_SETTLE_HOOK_CALLS.load(Ordering::Relaxed);
    unsafe { pair_settle_bypass(skel) };
    assert_eq!(
        PAIR_SETTLE_HOOK_CALLS.load(Ordering::Relaxed) - before_hook,
        1
    );
    unsafe { restore_bytes(settle_entry, &orig_five).unwrap() };
    assert_eq!(run_pair(false), (0, 0, 0, 1, 0));

    // 4. Only pose detoured: pose routes through the real bypass thunk to the detour (not
    //    `run_pose`), leaving SETTLED unset so settle still runs.
    unsafe {
        detour(
            pose_entry,
            &orig_five,
            &[],
            pair_pose_detour as *const () as usize,
            &PAIR_POSE_DETOUR_ORIG,
        )
        .unwrap();
    }
    assert_eq!(run_pair(true), (0, 0, 1, 1, 0));
    unsafe { restore_bytes(pose_entry, &orig_five).unwrap() };

    // 5. Only read patched: read does not arm WANTED, so pose uses `posed` and settle runs.
    unsafe { patch(read_entry, &orig_five, &[0xE9, 0, 0, 0, 0]).unwrap() };
    assert_eq!(run_pair(true), (0, 1, 0, 1, 0));
    unsafe { restore_bytes(read_entry, &orig_five).unwrap() };

    // 6. All restored: fused fast path resumes.
    assert_eq!(run_pair(true), (1, 0, 0, 0, 0));
}

#[test]
fn settling_direct_compose_matches_identity_compose_past() {
    if !is_x86_feature_detected!("avx2") || !is_x86_feature_detected!("fma") {
        return;
    }
    #[target_feature(enable = "avx2,fma")]
    unsafe fn check() {
        unsafe {
            let same = Bone {
                rotation: _mm_setr_ps(0.0, 0.0, 0.0, 1.0),
                position: _mm_setzero_ps(),
                scale: _mm_set1_ps(1.0),
            };
            let cases = [
                (
                    Bone {
                        rotation: _mm_setr_ps(0.1, -0.2, 0.3, 0.92736185),
                        position: _mm_setr_ps(1.5, -2.25, 3.75, 0.0),
                        scale: _mm_setr_ps(1.0, 1.0, 1.0, 1.0),
                    },
                    Bone {
                        rotation: _mm_setr_ps(-0.3, 0.4, -0.1, 0.86023253),
                        position: _mm_setr_ps(-0.5, 0.75, 1.25, 0.0),
                        scale: _mm_setr_ps(1.2, 0.8, 1.5, 1.0),
                    },
                ),
                (
                    Bone {
                        rotation: _mm_setr_ps(0.5, 0.5, -0.5, 0.5),
                        position: _mm_setr_ps(-10.0, 20.0, -30.0, 0.0),
                        scale: _mm_setr_ps(2.0, 0.5, 1.25, 1.0),
                    },
                    Bone {
                        rotation: _mm_setr_ps(0.0, 0.70710677, 0.0, 0.70710677),
                        position: _mm_setr_ps(0.125, -0.25, 0.5, 0.0),
                        scale: _mm_setr_ps(0.9, 1.1, 0.95, 1.0),
                    },
                ),
            ];
            let to_arr = |v: __m128| -> [f32; 4] { std::mem::transmute(v) };
            for (above, own) in cases {
                let direct = compose(&above, &own);
                let via_past = compose_past(&above, &same, &own);
                for (a, b) in [
                    (to_arr(direct.rotation), to_arr(via_past.rotation)),
                    (to_arr(direct.position), to_arr(via_past.position)),
                    (to_arr(direct.scale), to_arr(via_past.scale)),
                ] {
                    for i in 0..4 {
                        assert!((a[i] - b[i]).abs() <= 1e-6, "lane {i}: {a:?} vs {b:?}");
                    }
                }
            }
        }
    }
    unsafe { check() };
}
