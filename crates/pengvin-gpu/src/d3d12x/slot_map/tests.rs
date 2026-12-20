use super::*;
use crate::d3d12x::release_slots::{forget, view_gens, view_of, view_written};
use pengvin_shader::HostGfx;

#[repr(align(32))]
#[derive(Clone, Copy)]
struct AlignedSlot([u32; 8]);

const VSHARP: Tsharp = [0x1234_5678, 0, 64, 0x3000_0000, 0, 0, 0, 0];

fn heap(m: &SlotMap, start: u64, bytes: u64) {
    m.heap_made_impl(start, Heap { bytes, visible: true, placed: false });
}

fn slot(va: u64, image: u64, first: u32) -> Slot {
    Slot::new(va, image, first)
}

fn held_slot(at: u64, words: Tsharp, view: u64) -> HeldSlot {
    HeldSlot { at, words, view }
}

fn set_slot(m: &SlotMap, at: u64, now: Option<Slot>, in_heap: bool) {
    let s = m.slot_shard(at);
    let mut shard = m.lock_slot(s);
    let mut counts = Counts::default();
    shard.put(at, now.map(|slot| slot.placed(in_heap)), Some(0), &mut counts);
    m.done(s, shard, at, at + SLOT, &mut counts);
}

fn slots_for(m: &SlotMap, image: u64) -> u32 {
    m.lock_count(image_shard_index(image)).entries.get(&image).map_or(0, |e| e.slots)
}

fn total_slots(m: &SlotMap) -> usize {
    (0..SHARDS).map(|s| m.lock_slot(s).records).sum()
}

fn holders(m: &SlotMap, id: u64) -> Vec<u64> {
    let mut held: Vec<u64> = (0..SHARDS).flat_map(|s| m.lock_slot(s).holders_of(id)).collect();
    held.sort_unstable();
    held
}

fn held_by(m: &SlotMap, id: u64) -> HeldSlots {
    m.read_holders(id).0
}

fn drained(m: &SlotMap, copies: &[(u64, Tsharp)], next: u64, prev_epoch: u64) -> usize {
    m.table_copied_impl(copies, 0, next, prev_epoch, &[])
}

fn reread_dsts(m: &SlotMap, dsts: &[u64], next: u64) {
    let copies: Vec<(u64, Tsharp)> = dsts.iter().map(|&dst| (dst, [0; 8])).collect();
    drained(m, &copies, next, 0);
}

fn block_aligned(mem: &mut [AlignedSlot]) -> (u64, usize) {
    let k = (0..64u64).find(|k| (mem.as_ptr() as u64 + k * 32).is_multiple_of(2048)).unwrap();
    (mem.as_mut_ptr() as u64 + k * 32, k as usize)
}

#[test]
fn a_handles_holders_follow_views_copies_tables_frees_and_heaps() {
    let m = SlotMap::new();
    let tex = handle_image(HANDLE_IMAGE | 0x1260_0001);
    let other = handle_image(HANDLE_IMAGE | 0x1260_0002);
    let w = [0x4e06_0001, 0x4e06_1001, 0x4e06_2001, 0x9000_0041, 1, 2, 3, 4];
    let w2 = [0x4e06_0002, 0x4e06_1002, 0x4e06_2002, 0x9000_0041, 5, 6, 7, 8];
    view_written(&w, 0x6_0000, 2, tex);
    view_written(&w2, 0x7_0000, 0, other);
    let mut mem = vec![AlignedSlot([0u32; 8]); 128];
    let base = mem.as_mut_ptr() as u64;
    let at = |i: u64| base + i * 32;
    heap(&m, base, 128 * 32);
    let mut outside = vec![AlignedSlot([0u32; 8]); 4];
    let out0 = outside.as_mut_ptr() as u64;

    assert!(m.publish_view_impl(at(0), 0x6_0000, 2, tex, || mem[0] = AlignedSlot(w)));
    assert_eq!(mem[0].0, w, "the publish ran its writer");
    assert!(!m.publish_view_impl(out0, 0x6_0000, 2, tex, || outside[0] = AlignedSlot(w)));
    assert_eq!(holders(&m, tex), { let mut v = vec![at(0), out0]; v.sort(); v });

    m.copy_impl(at(1), at(0), 32);
    let src = vec![AlignedSlot(w); 70];
    m.copy_impl(at(2), src.as_ptr() as u64, 70 * 32);
    mem[100] = AlignedSlot(w);
    drained(&m, &[(at(100), w)], 1, 0);
    assert_eq!(holders(&m, tex).len(), 2 + 1 + 70 + 1);
    assert_eq!(slots_for(&m, tex), 74, "the counts agree with the index");

    assert!(m.publish_view_impl(at(1), 0x7_0000, 0, other, || mem[1] = AlignedSlot(w2)));
    mem[100] = AlignedSlot(VSHARP);
    drained(&m, &[(at(100), VSHARP)], 2, 0);
    mem[2] = AlignedSlot([0x1234, 0, 0, 0, 0, 0, 0, 0]);
    m.title_freed_impl(at(2));
    assert_eq!(holders(&m, other), vec![at(1)]);
    let held = holders(&m, tex);
    assert_eq!(held.len(), 74 - 3);
    assert!([at(1), at(2), at(100)].iter().all(|at| !held.contains(at)));

    heap(&m, out0, 4 * 32);
    assert_eq!(holders(&m, tex).iter().filter(|&&a| a == out0).count(), 1);
    m.heap_gone_impl(base);
    assert_eq!(holders(&m, tex), vec![out0]);
    assert!(holders(&m, other).is_empty());
    m.heap_gone_impl(out0);
    assert!(holders(&m, tex).is_empty());
    assert_eq!(m.holders_total(), (0, 0));
    assert_eq!(slots_for(&m, tex), 0);
    forget(&[tex, other]);
}

#[test]
fn a_holder_is_read_while_readable_and_written_only_while_writable() {
    let m = SlotMap::new();
    let tex = handle_image(HANDLE_IMAGE | 0x1260_0032);
    let w = [0x4e06_0032, 0x4e06_1032, 0x4e06_2032, 0x9000_0041, 1, 2, 3, 4];
    let w2: Tsharp = [0x4e06_0033, 0x4e06_1033, 0x4e06_2033, 0x9000_0041, 5, 6, 7, 8];
    view_written(&w, 0x9_0000, 0, tex);
    let rw = libc::PROT_READ | libc::PROT_WRITE;
    let anonymous = libc::MAP_PRIVATE | libc::MAP_ANONYMOUS;
    let page = unsafe { libc::mmap(std::ptr::null_mut(), 4096, rw, anonymous, -1, 0) };
    assert_ne!(page, libc::MAP_FAILED);
    let at = page as u64 + 96;
    assert!(!m.publish_view_impl(at, 0x9_0000, 0, tex, || unsafe { (at as *mut Tsharp).write_unaligned(w) }));

    assert_eq!(unsafe { libc::mprotect(page, 4096, libc::PROT_READ) }, 0);
    assert_eq!(held_by(&m, tex).as_slice(), [held_slot(at, w, 0)], "still readable: still a holder");
    let bytes: Vec<u8> = w2.iter().flat_map(|v| v.to_le_bytes()).collect();
    let guarded = || unsafe { pengvin_linux::title::write_unchecked(at as usize, &bytes) }.is_ok();
    assert!(!m.rewrite_impl(&held_slot(at, w, 0), tex, None, guarded), "the store is refused");
    assert_eq!(unsafe { (at as *const Tsharp).read_unaligned() }, w, "the slot keeps its words");
    assert_eq!(held_by(&m, tex).as_slice(), [held_slot(at, w, 0)], "the map records nothing new");
    assert!(m.lock_slot(m.slot_shard(at)).unknown.contains(&at));

    assert_eq!(unsafe { libc::mprotect(page, 4096, libc::PROT_NONE) }, 0);
    assert!(held_by(&m, tex).is_empty(), "an unreadable slot is no holder");
    assert!(!m.rewrite_impl(&held_slot(at, w, 0), tex, None, || panic!("nothing is stored at an unreadable slot")));
    assert_eq!(unsafe { libc::munmap(page, 4096) }, 0);
    forget(&[tex]);
}

#[test]
fn copying_clamped_views_replaces_the_request_even_when_the_bytes_match() {
    let m = SlotMap::new();
    let handle = handle_image(HANDLE_IMAGE | 0x1260_0027);
    let mut mem = [AlignedSlot([0; 8]); 6];
    let base = mem.as_mut_ptr() as u64;
    let at = |i: u64| base + i * 32;
    let old = [0x4e06_0027, 0, 0, 0x9165_0fac, 0, 0, 0, 0];
    let (tail, full) = (11, 12);
    view_written(&old, handle, 1, handle);
    heap(&m, base, 6 * 32);
    for (i, view) in [(0, full), (1, tail), (2, tail), (3, full), (4, tail)] {
        m.publish_slot(at(i), slot(handle, handle, 1), view, || mem[i as usize] = AlignedSlot(old));
    }

    let before = held_by(&m, handle);
    let old_dst = before.iter().find(|h| h.at == at(4)).unwrap();
    m.copy_impl(at(4), at(0), 32);
    m.copy_impl(at(2), at(0), 64);
    m.copy_impl(at(5), at(2), 32);

    let mut held = held_by(&m, handle);
    let mut addresses = |view| {
        let mut slots: Vec<_> = take_view(&mut held, &old, view).iter().map(|s| s.at).collect();
        slots.sort_unstable();
        slots
    };
    forget(&[handle]);
    assert_eq!(addresses(tail), [at(1), at(3)]);
    assert_eq!(addresses(full), [at(0), at(2), at(4), at(5)]);
    assert!(!m.rewrite_impl(old_dst, handle, None, || panic!("stale snapshot")));
}

#[test]
fn clamped_views_follow_their_own_slots_when_a_finer_mip_arrives() {
    let m = SlotMap::new();
    let handle = handle_image(HANDLE_IMAGE | 0x1260_0024);
    let mut mem = [AlignedSlot([0; 8]), AlignedSlot([0; 8])];
    let a = mem.as_mut_ptr() as u64;
    let b = a + 32;
    let old = [0x4e06_0024, 0, 0, 0x9165_0fac, 0, 0, 0, 0];
    let fine = [0x4e06_0025, 0, 0, 0x91a6_0fac, 0, 0, 0, 0];
    let (tail, full, promoted) = (11, 12, 13);
    for (i, view) in [(0, tail), (1, tail), (1, full)] {
        m.publish_slot(a + i * 32, slot(handle, handle, 1), view, || mem[i as usize] = AlignedSlot(old));
    }
    heap(&m, a, 64);
    let mut held = held_by(&m, handle);

    assert_eq!(take_view(&mut held, &old, tail).as_slice(), [held_slot(a, old, tail)]);
    assert_eq!(take_view(&mut held, &old, full).as_slice(), [held_slot(b, old, full)]);
    assert!(m.rewrite_impl(&held_slot(a, old, tail), handle, None, || {
        mem[0] = AlignedSlot([0; 8]);
        true
    }));
    assert_eq!(mem[0].0, [0; 8]);
    assert_eq!(mem[1].0, old);
    let now = Some((slot(handle, handle, 0), promoted));
    assert!(m.rewrite_impl(&held_slot(b, old, full), handle, now, || {
        mem[1] = AlignedSlot(fine);
        true
    }));

    let mut held = held_by(&m, handle);
    assert!(take_view(&mut held, &fine, full).is_empty());
    assert_eq!(take_view(&mut held, &fine, promoted).as_slice(), [held_slot(b, fine, promoted)]);
}

/// The title's table writers store into a slot without the shard's lock. A rewrite that has
/// compared the slot and not yet stored must not write over such a store: once both are done the
/// slot holds the title's words, whichever came first. Each round the slot is given a streamed
/// view, then it is rewritten (to a new view, or cleared) while a title thread copies a constant
/// buffer view into it through its table writer's stub, at a delay that sweeps over the rewrite.
#[test]
fn a_rewrite_does_not_write_over_a_title_copy_made_without_the_lock() {
    use std::sync::atomic::{AtomicBool, AtomicU64};
    use std::time::{Duration, Instant};

    let m = SlotMap::new();
    m.table_copy_hold.set(pengvin_game::table_copies::try_rewrite).unwrap();
    let h = handle_image(HANDLE_IMAGE | 0x1260_0031);
    let old = [0x4e06_0031, 0x4e06_1031, 0x4e06_2031, 0x9000_0041, 1, 2, 3, 4];
    let new = [0x4e06_0032, 0x4e06_1032, 0x4e06_2032, 0x9000_0041, 1, 2, 3, 4];
    // A constant buffer view as `encode_cbv_vsharp` writes it.
    let cbv = [0x05b0_1000u32, 0x0010_0000, 0x40, 0x0002_403c, 0, 0, 0, 0];
    view_written(&old, 0x6_4000, 0, h);
    let mut mem = vec![AlignedSlot([0u32; 8]); 64];
    let base = mem.as_mut_ptr() as u64;
    heap(&m, base, 64 * 32);
    let at = base as *mut [u32; 8];
    let (go, done, stop) = (AtomicU64::new(0), AtomicU64::new(0), AtomicBool::new(false));
    let (mut rounds, mut stored, mut lost) = (0u64, 0u64, 0u64);
    std::thread::scope(|s| {
        s.spawn(|| {
            let title = pengvin_game::table_copies::testing::TitleCopier::enter();
            let mut seen = 0;
            while !stop.load(Ordering::Acquire) {
                let round = go.load(Ordering::Acquire);
                if round == seen {
                    std::hint::spin_loop();
                    continue;
                }
                seen = round;
                for _ in 0..round % 4096 {
                    std::hint::spin_loop();
                }
                // SAFETY: `base` is the test's heap, alive for the scope.
                unsafe { title.copy(base as *mut [u32; 8], &raw const cbv) };
                done.store(round, Ordering::Release);
            }
        });
        let begun = Instant::now();
        while begun.elapsed() < Duration::from_secs(2) {
            rounds += 1;
            // A rewrite to a new view and the clear of a view let go, in turn.
            let (words, now) = if rounds.is_multiple_of(2) { (new, Some((slot(0x6_4000, h, 0), 0))) } else { ([0; 8], None) };
            // SAFETY (all three): `at` is the test's heap, alive for the scope.
            assert!(m.publish_view_impl(base, 0x6_4000, 0, h, || unsafe { at.write_volatile(old) }));
            go.store(rounds, Ordering::Release);
            stored += u64::from(m.rewrite_impl(&held_slot(base, old, 0), h, now, || {
                unsafe { at.write_volatile(words) };
                true
            }));
            while done.load(Ordering::Acquire) != rounds {
                std::hint::spin_loop();
            }
            lost += u64::from(unsafe { at.read_volatile() } != cbv);
        }
        stop.store(true, Ordering::Release);
    });
    m.heap_gone_impl(base);
    forget(&[h]);
    assert!(stored != 0, "no rewrite stored in {rounds} rounds: nothing was raced");
    assert_eq!(lost, 0, "of {rounds} rounds ({stored} rewritten): the title's constant buffer view did not stay in the slot");
}

#[test]
fn a_holder_is_rewritten_only_while_it_holds_the_old_view() {
    let m = SlotMap::new();
    let h = handle_image(HANDLE_IMAGE | 0x1260_0021);
    let old = [0x4e06_0021, 0x4e06_1021, 0x4e06_2021, 0x9000_0041, 1, 2, 3, 4];
    let new = [0x4e06_0022, 0x4e06_1022, 0x4e06_2022, 0x9000_0041, 1, 2, 3, 4];
    let other = [0x4e06_0023, 0x4e06_1023, 0x4e06_2023, 0x9000_0041, 1, 2, 3, 4];
    view_written(&old, 0x6_3000, 0, h);
    let mut mem = vec![AlignedSlot([0u32; 8]); 64];
    let base = mem.as_mut_ptr() as u64;
    let at = |i: u64| base + i * 32;
    heap(&m, base, 64 * 32);
    for i in 0..3 {
        assert!(m.publish_view_impl(at(i), 0x6_3000, 0, h, || mem[i as usize] = AlignedSlot(old)));
    }
    mem[1] = AlignedSlot(other);
    let now = Some((slot(0x6_3000, h, 0), 0));
    let mut wrote = Vec::new();
    for i in 0..3u64 {
        if m.rewrite_impl(&held_slot(at(i), old, 0), h, now, || { wrote.push(i); true }) {
            mem[i as usize] = AlignedSlot(new);
        }
    }
    assert_eq!(wrote, [0, 2]);
    assert_eq!(holders(&m, h).len(), 3, "slot 1 is still recorded as the view it held");
    assert!(m.rewrite_impl(&held_slot(at(2), new, 0), h, None, || true));
    assert!(!m.rewrite_impl(&held_slot(at(0), old, 0), h, None, || true), "slot 0 holds the new view");
    assert_eq!(holders(&m, h), { let mut v = vec![at(0), at(1)]; v.sort(); v });
    assert!(!m.rewrite_impl(&held_slot(at(2), [0; 8], 0), h, None, || panic!("not a holder")));
    let mut held = held_by(&m, h);
    held.sort_unstable_by_key(|s| s.at);
    assert_eq!(held.as_slice(), [held_slot(at(0), new, 0), held_slot(at(1), other, 0)]);
    m.heap_gone_impl(base);
    assert!(!m.rewrite_impl(&held_slot(at(0), new, 0), h, None, || panic!("its heap is gone")));
    assert!(held_by(&m, h).is_empty());
    forget(&[h]);
}

#[test]
fn compact_table_copies_keep_the_index_and_born_images_stay_out_of_it() {
    let m = SlotMap::new();
    let tex = handle_image(HANDLE_IMAGE | 0x1260_0011);
    let born = m.image_born_impl(0x1260_9911);
    assert_eq!(born & HANDLE_IMAGE, 0);
    let w = [0x4e06_0011, 0x4e06_1011, 0x4e06_2011, 0x9000_0041, 1, 2, 3, 4];
    let wb = [0x4e06_0012, 0x4e06_1012, 0x4e06_2012, 0x9000_0041, 1, 2, 3, 4];
    view_written(&w, 0x6_1000, 0, tex);
    view_written(&wb, 0x6_2000, 0, born);
    let mut mem = vec![AlignedSlot(VSHARP); 128];
    let base = mem.as_mut_ptr() as u64;
    heap(&m, base, 128 * 32);
    let prev = begin_table_drain();
    let recs: Vec<(u64, Tsharp)> = (0..8u64)
        .map(|i| (base + i * 32, if i < 5 { w } else { wb }))
        .chain((64..67u64).map(|i| (base + i * 32, w)))
        .collect();
    for &(a, words) in &recs {
        mem[((a - base) / 32) as usize] = AlignedSlot(words);
    }
    drained(&m, &recs, recs.len() as u64, prev);
    assert_eq!(holders(&m, tex).len(), 8);
    assert!(holders(&m, born).is_empty());
    assert_eq!(slots_for(&m, born), 3);
    let gone: Vec<(u64, Tsharp)> = (0..5u64).map(|i| (base + i * 32, VSHARP)).collect();
    for &(a, words) in &gone {
        mem[((a - base) / 32) as usize] = AlignedSlot(words);
    }
    drained(&m, &gone, (recs.len() + gone.len()) as u64, prev);
    assert_eq!(holders(&m, tex), (64..67u64).map(|i| base + i * 32).collect::<Vec<_>>());
    assert_eq!(m.holders_total(), (1, 3));
    forget(&[tex, born]);
}

#[test]
fn a_watched_floor_is_every_slots_finest_level_and_finer_slots_after_it_are_told() {
    let m = SlotMap::new();
    let id = m.image_born_impl(0x77);
    let at = |first| Some(slot(0x5000, id, first));
    assert_eq!(m.watch_image(id, 0x5000, || true), Some(u32::MAX), "no slot names it");
    set_slot(&m, 0x100, at(3), true);
    assert_eq!(m.take_lowered_impl(), [(0x5000, 0x77, 3)], "its first slot");
    set_slot(&m, 0x120, at(1), false);
    assert_eq!(m.take_lowered_impl(), [(0x5000, 0x77, 1)], "a slot outside the heaps counts");
    set_slot(&m, 0x140, at(3), true);
    assert_eq!(m.watch_image(id, 0x5000, || true), Some(1), "the finest of all, not the latest");
    set_slot(&m, 0x160, at(2), true);
    set_slot(&m, 0x180, at(1), true);
    assert!(m.take_lowered_impl().is_empty(), "none finer than the floor read");
    set_slot(&m, 0x120, None, false);
    set_slot(&m, 0x180, None, true);
    assert!(m.take_lowered_impl().is_empty());
    assert_eq!(m.watch_image(id, 0x5000, || true), Some(2));
    set_slot(&m, 0x1a0, at(0), true);
    set_slot(&m, 0x1c0, at(0), true);
    set_slot(&m, 0x1e0, at(1), true);
    assert_eq!(m.take_lowered_impl(), [(0x5000, 0x77, 0)], "told once, from the finest on");
    assert!(m.take_lowered_impl().is_empty());
}

#[test]
fn no_floor_is_given_that_the_map_cannot_stand_for() {
    let m = SlotMap::new();
    let a = m.image_born_impl(0x77);
    let b = m.image_born_impl(0x88);
    set_slot(&m, 0x100, Some(slot(0x5000, a, 2)), true);
    assert_eq!(m.watch_image(a, 0x5000, || false), None, "a table write is not applied");
    set_slot(&m, 0x120, Some(slot(0x5000, a, 0)), true);
    assert!(m.take_lowered_impl().is_empty(), "no floor was given: nothing is watched");
    assert_eq!(m.watch_image(a + 100, 0x5000, || true), None, "not an image of the map's");
    set_slot(&m, 0x120, None, true);
    assert_eq!(m.watch_image(a, 0x5000, || true), Some(2));
    m.shared_descriptor_impl(a, b);
    assert_eq!(m.take_lowered_impl(), [(0x5000, 0x77, 0)], "a slot of the other may sample it");
    assert_eq!(m.watch_image(a, 0x5000, || true), None, "shares a descriptor");
    assert_eq!(m.watch_image(b, 0x6000, || true), None);
}

#[test]
fn the_last_slot_overwritten_queues_the_image_at_once() {
    let m = SlotMap::new();
    let named = slot(0x5000, m.image_born_impl(0x700), 0);
    let other = slot(0x6000, m.image_born_impl(0x900), 0);
    set_slot(&m, 0x100, Some(named), true);
    set_slot(&m, 0x120, Some(named), true);
    set_slot(&m, 0x100, Some(other), true);
    assert!(m.take_zeroed_impl().is_empty(), "one slot still names it");
    set_slot(&m, 0x120, Some(other), true);
    assert_eq!(m.take_zeroed_impl(), vec![(0x5000, 0x700)]);
}

#[test]
fn a_slot_is_in_a_heap_only_whole() {
    let slice = vec![(0x1000, Heap { bytes: 0x100, visible: true, placed: false })];
    for (addr, inside) in [(0x1000, true), (0x10e0, true), (0x10f0, false), (0x0fe0, false), (0x1100, false)] {
        assert_eq!(heap_in_slice(&slice, addr).is_some(), inside, "{addr:#x}");
    }
}

#[test]
fn a_slot_given_a_handles_words_names_its_old_image_no_longer() {
    let m = SlotMap::new();
    let id = m.image_born_impl(0xabd);
    let at = 0x20_0000;
    heap(&m, at, 0x1000);
    m.publish_view_impl(at, 0x6000, 0, id, || {});
    assert_eq!(m.named_of_impl(&[0xabd]), vec![(1, false, Some(0))]);
    let mut stored = false;
    m.written_resolved(at, None, || stored = true);
    assert!(stored);
    assert_eq!(m.named_of_impl(&[0xabd]), vec![(0, false, None)]);
    assert_eq!(m.take_zeroed_impl(), vec![(0x6000, 0xabd)]);
    let mut stored = false;
    m.written_resolved(at + 0x20, None, || stored = true);
    assert!(stored, "an empty slot is still stored");
}

#[test]
fn a_copy_of_a_handles_slot_is_not_counted_for_the_store_view_that_held_its_index() {
    use pengvin_shader::spirv::indexed_abi::{SDIM_2D, encode_image_handle};
    heaps_hold_indexed_handles();
    let m = SlotMap::new();
    m.next_id.store(20_000, Ordering::Relaxed);
    let image = 0x4_1260;
    let id = m.image_born_impl(image);
    let words = encode_image_handle(SDIM_2D, 0, false, false, 0x1267, 0);
    assert!(crate::d3d12x::descriptors::held(&words).is_image());
    view_written(&words, 0xa_0000, 0, id);
    let mut clamped = words;
    clamped[4] = 0x100;
    let other = m.image_born_impl(image + 1);
    view_written(&clamped, 0xb_0000, 0, other);

    let mut mem = vec![[0u32; 8]; 4];
    let base = mem.as_mut_ptr() as u64;
    heap(&m, base, 4 * 32);
    let first = mem.as_mut_ptr();
    crate::d3d12x::descriptors::handle_views::card::store_words(&words, || {
        m.written_resolved(base, None, || unsafe { first.write(words) });
    });
    m.copy_impl(base + 32, base, 32);
    assert_eq!(mem[1], words);
    assert_eq!(m.named_of_impl(&[image, image + 1]), vec![(0, false, None); 2], "the copy names neither Store image");
    assert_eq!(view_of(&words), None);
    forget(&[id, other]);
}

#[test]
fn slots_outside_the_heaps_move_in_and_go_with_their_heap() {
    let m = SlotMap::new();
    let id = m.image_born_impl(0xabc);
    let (at1, at2) = (0x10_0000, 0x10_0800);
    let before = m.view_gen(m.slot_shard(at1));
    let mut stored = false;
    m.publish_view_impl(at1, 0x5000, 1, id, || stored = true);
    assert!(stored);
    assert!(m.view_gen(m.slot_shard(at1)) > before);
    m.publish_view_impl(at2, 0x5000, 1, id, || {});
    assert_eq!(m.named_of_impl(&[0xabc]), vec![(2, true, Some(1))]);
    heap(&m, 0x10_0000, 0x1000);
    assert_eq!(m.named_of_impl(&[0xabc]), vec![(2, false, Some(1))]);
    assert!(m.take_zeroed_impl().is_empty());
    m.heap_gone_impl(0x10_0000);
    assert_eq!(m.named_of_impl(&[0xabc]), vec![(0, false, None)]);
    assert_eq!(m.take_zeroed_impl(), vec![(0x5000, 0xabc)]);
}

#[test]
fn concurrent_sharded_view_writes_keep_exact_counts() {
    let m = SlotMap::new();
    heap(&m, 0x20_0000, 0x8000);
    let ids: Vec<u64> = (0..16u64).map(|i| m.image_born_impl(0x1000 + i)).collect();
    let handles: Vec<u64> = (0..16u64).map(|i| 0x1000 + i).collect();
    std::thread::scope(|scope| {
        for t in 0..4u64 {
            let (m, ids) = (&m, &ids);
            scope.spawn(move || {
                for i in 0..32u64 {
                    m.publish_view_impl(0x20_0000 + (t * 256 + i) * 32, 0x5000 + i, 0, ids[i as usize % 16], || {});
                }
                for i in 0..16u64 {
                    assert!(m.written_impl(0x20_0000 + (t * 256 + i) * 32, &VSHARP, || {}));
                }
            });
        }
        for _ in 0..4 {
            m.named_of_impl(&handles);
        }
    });
    let total: u32 = m.named_of_impl(&handles).into_iter().map(|n| n.0).sum();
    assert_eq!(total, 4 * 16);
    assert_eq!(total_slots(&m), 4 * 16);
}

#[test]
fn written_refuses_destroyed_and_copy_spans_shards() {
    let m = SlotMap::new();
    m.next_id.store(10_000, Ordering::Relaxed);
    let live_id = m.image_born_impl(0x4001);
    let dead_id = m.image_born_impl(0x4002);
    let live_w = [0x1010_0001, 0x2020_0001, 0x3030_0001, 0x9000_0011, 1, 2, 3, 4];
    let dead_w = [0x1010_0002, 0x2020_0002, 0x3030_0002, 0x9000_0012, 5, 6, 7, 8];
    view_written(&live_w, 0x8_0000, 0, live_id);
    view_written(&dead_w, 0x9_0000, 0, dead_id);
    m.gone_impl(&[0x4002]);

    let mut src = vec![[0u32; 8]; 128];
    src[..70].fill(live_w);
    let mut dst = vec![[0u32; 8]; 128];
    let dst_at = dst.as_mut_ptr() as u64;
    heap(&m, dst_at, 128 * 32);

    let mut stored = false;
    assert!(!m.written_impl(dst_at, &dead_w, || stored = true));
    assert!(!stored);
    assert_eq!(m.tallies.view_refused.load(Ordering::Relaxed), 1);

    m.copy_impl(dst_at, src.as_ptr() as u64, 70 * 32);
    assert_eq!(m.named_of_impl(&[0x4001]), vec![(70, false, Some(0))]);
    assert_eq!((dst[0], dst[69]), (live_w, live_w));
    forget(&[live_id, dead_id]);
}

#[test]
fn the_resolve_cache_drops_a_cached_miss_once_the_view_is_written() {
    let m = SlotMap::new();
    m.next_id.store(80_000, Ordering::Relaxed);
    let id1 = m.image_born_impl(0x8001);
    let id2 = m.image_born_impl(0x8002);
    let existing = [0x4411_0001, 0x5522_0001, 0x6633_0001, 0x9000_0021, 1, 2, 3, 4];
    let late = [0x4411_0002, 0x5522_0002, 0x6633_0002, 0x9000_0021, 5, 6, 7, 8];
    view_written(&existing, 0xd_0000, 0, id1);

    let mut cache = ResolveCache::default();
    assert_eq!(cache.resolve(&existing), Some(slot(0xd_0000, id1, 0)));
    assert_eq!(cache.resolve(&late), None);
    let before = view_gens();
    view_written(&late, 0xe_0000, 1, id2);
    assert!(view_gens().1 > before.1, "a new view bumps the miss epoch");
    assert_eq!(cache.resolve(&late), Some(slot(0xe_0000, id2, 1)), "the cached miss goes at once");
    assert_eq!(cache.resolve(&existing), Some(slot(0xd_0000, id1, 0)));

    let kept = (0..64u32).any(|i| {
        let fresh = [0x4411_1000 + i, 0x5522_0003, 0x6633_0003, 0x9000_0021, 5, 6, 7, 8];
        let before = view_gens().0;
        view_written(&fresh, 0xf_0000, 0, id2);
        view_gens().0 == before
    });
    assert!(kept, "a new view keeps the hit epoch");
    forget(&[id1, id2]);
}

#[test]
fn copied_indexed_image_handles_resolve_and_sampler_handles_do_not() {
    let m = SlotMap::new();
    m.next_id.store(81_000, Ordering::Relaxed);
    let srv_id = m.image_born_impl(0x8101);
    let uav_id = m.image_born_impl(0x8102);
    let srv = [0x4E56_0001, 5, 0, 0, 256, 0, 0, 0];
    let uav = [0x4E56_0151, 6 | (7 << 16), 0, 0, 0, 0, 0, 0];
    let sampler = [0x4E53_5052, 1024, 0xFF_F000, 0, 0, 0, 0, 0];
    let buffer = [0x10_0000, 0x0008_0000, 0x100, 0x0102_4FAC, 0, 0, 0, 0];
    view_written(&srv, 0xf_0000, 0, srv_id);
    view_written(&uav, 0xf_1000, 2, uav_id);

    let mut cache = ResolveCache::default();
    assert_eq!(cache.resolve_by(&srv, || false), None);
    assert_eq!(cache.resolve_by(&uav, || false), None);
    assert_eq!(cache.resolve_by(&srv, || true), Some(slot(0xf_0000, srv_id, 0)));
    assert_eq!(cache.resolve_by(&uav, || true), Some(slot(0xf_1000, uav_id, 2)));
    for words in [sampler, [0; 8], buffer] {
        assert_eq!(cache.resolve_by(&words, || true), None);
    }
    forget(&[srv_id, uav_id]);
}

#[test]
fn aligned_and_unaligned_records_live_in_the_index_and_the_loose_map() {
    let m = SlotMap::new();
    let (a, b) = (slot(0x5000, 71, 0), slot(0x6000, 72, 1));
    let base = 0x40_0000u64;
    let shard = |at| m.lock_slot(m.slot_shard(at));
    set_slot(&m, base, Some(a), true);
    set_slot(&m, base + 63 * 32, Some(b), true);
    assert_eq!(m.blocks.named(base >> 11), 1 | (1 << 63));
    assert_eq!(shard(base).get(base).map(|s| s.image), Some(71));
    assert_eq!(shard(base).get(base + 32), None);
    set_slot(&m, base + 32, None, true);
    set_slot(&m, base, None, true);
    set_slot(&m, base + 63 * 32, None, true);
    assert_eq!(m.blocks.named(base >> 11), 0);
    assert_eq!(shard(base).records, 0);

    let unaligned = base + 16;
    set_slot(&m, unaligned, Some(a), true);
    assert_eq!(shard(unaligned).loose.len(), 1);
    assert_eq!(shard(unaligned).get(unaligned).map(|s| s.image), Some(71));
    set_slot(&m, unaligned, None, true);
    assert!(shard(unaligned).loose.is_empty());
}

#[test]
fn claim_all_returns_named_and_recent_before_behind() {
    let m = SlotMap::new();
    let named = m.image_born_impl(0x9101);
    let recent = m.image_born_impl(0x9102);
    m.image_born_impl(0x9103);
    set_slot(&m, 0x50_0000, Some(slot(0x7000, named, 0)), true);
    set_slot(&m, 0x50_0020, Some(slot(0x8000, recent, 0)), true);
    set_slot(&m, 0x50_0020, None, true);
    assert_eq!(m.claim_all_impl(&[0x9101], 1, 1), Verdict::Named);
    assert_eq!(m.claim_all_impl(&[0x9102], 1, 1), Verdict::Recent);
    assert_eq!(m.claim_all_impl(&[0x9103], 1, 1), Verdict::Behind);
}

#[test]
fn rescan_clears_lost_destinations_after_table_loss() {
    let m = SlotMap::new();
    m.image_born_impl(0x7001);
    m.table_copied_impl(&[], 1_199, 100, 0, &[]);
    assert!(!m.sure());
    assert_eq!(m.claim_all_impl(&[0x7001], 1, 1), Verdict::Unsure);

    let lost = 0xdead_0000;
    m.lock_slot(m.slot_shard(lost)).unsure_of(lost);
    m.rescan_impl();
    assert!(!m.sure());
    assert_eq!(m.claim_all_impl(&[0x7001], 1, 1), Verdict::Unsure);

    m.lock_slot(m.slot_shard(lost)).sure_of(lost);
    m.rescan_impl();
    assert!(m.sure());
    assert_ne!(m.claim_all_impl(&[0x7001], 1, 1), Verdict::Unsure);
}

#[test]
fn drain_compact_rereads_only_conflicting_duplicates() {
    let m = SlotMap::new();
    m.next_id.store(96_000, Ordering::Relaxed);
    let id1 = m.image_born_impl(0x9601);
    let id2 = m.image_born_impl(0x9602);
    let t1 = [0x6111_3200, 0x7222_4300, 0x8333_5400, 0x9000_0041, 1, 2, 3, 4];
    let t2 = [0x6111_3201, 0x7222_4301, 0x8333_5401, 0x9000_0041, 5, 6, 7, 8];
    let vsharp2 = [0x2222_2222, 0, 128, 0x4000_0000, 0, 0, 0, 0];
    view_written(&t1, 0x16_0000, 0, id1);
    view_written(&t2, 0x17_0000, 1, id2);
    let base = 0x9000_0000u64;
    heap(&m, base, 2048);
    let prev = begin_table_drain();

    let batch = [(base, t1), (base, t1), (base + 32, VSHARP), (base + 32, vsharp2), (base + 64, t2)];
    assert_eq!(drained(&m, &batch, 5, prev), 0, "agreeing image and differing non-image duplicates need no reread");
    assert_eq!(m.named_of_impl(&[0x9601, 0x9602]), vec![(1, false, Some(0)), (1, false, Some(1))]);

    let conflict = [(base, t1), (base, t2), (base + 64, VSHARP)];
    assert_eq!(drained(&m, &conflict, 8, prev), 1, "only the conflicting slot is reread");
    assert_eq!(m.named_of_impl(&[0x9602]), vec![(0, false, None)], "its block neighbour still applies");
    forget(&[id1, id2]);
}

#[test]
fn written_slots_are_kept_per_block_until_older_than_the_epoch_asked_for() {
    let mut w = Written::default();
    w.mark(5, 0b0001);
    w.mark(5, 0b0010);
    w.mark(7, 0b0100);
    assert_eq!(w.since(5), 0b0111);
    assert_eq!(w.since(6), 0b0100, "the epoch-5 slots are older than 6");
    assert_eq!(w.since(5), 0b0100, "and stay gone once dropped");
    w.mark(9, 0b1000);
    assert_eq!(w.since(8), 0b1000);
    assert_eq!(w.since(10), 0);

    let index = Arc::new(BlockIndex::new());
    let mut shard = SlotShard::new(Arc::clone(&index), Arc::new(HolderShards::new()), Arc::default(), 0);
    let blk = 0x9300_0000u64 >> 11;
    let raced = |shard: &SlotShard, blk, ep| shard.raced(index.block(blk), ep);
    let ep = DRAIN_EPOCH.load(Ordering::Acquire);
    shard.mark_range((blk << 11) + 63 * 32, (blk << 11) + 66 * 32);
    assert_eq!(raced(&shard, blk, ep), 1 << 63);
    assert_eq!(raced(&shard, blk + 1, ep), 0b11, "the next block's share spills over");
    shard.mark_written(((blk + 2) << 11) + 40);
    assert_eq!(raced(&shard, blk + 2, ep), 0b110, "an unaligned slot marks both it straddles");
    assert_eq!(raced(&shard, blk + 3, ep), 0);
    shard.written_all = ep;
    assert_eq!(raced(&shard, blk + 3, ep), u64::MAX);
}

#[test]
fn a_drain_rereads_the_slots_we_wrote_and_late_records() {
    let m = SlotMap::new();
    m.next_id.store(99_000, Ordering::Relaxed);
    let id1 = m.image_born_impl(0x9901);
    let id2 = m.image_born_impl(0x9902);
    let t1 = [0x6111_6200, 0x7222_7300, 0x8333_8400, 0x9000_0081, 1, 2, 3, 4];
    let t2 = [0x6111_6201, 0x7222_7301, 0x8333_8401, 0x9000_0081, 5, 6, 7, 8];
    view_written(&t1, 0x1c_0000, 0, id1);
    view_written(&t2, 0x1d_0000, 1, id2);
    let mut mem = vec![AlignedSlot(VSHARP); 192];
    let (base, k0) = block_aligned(&mut mem);
    heap(&m, base, 128 * 32);
    let prev = begin_table_drain();

    let ours = base + 64 * 32;
    assert!(m.written_impl(ours, &t2, || mem[k0 + 64] = AlignedSlot(t2)));
    assert_eq!(drained(&m, &[(ours, t1), (ours + 32, t1)], 2, prev), 1, "only the slot we wrote is reread");
    assert_eq!(m.named_of_impl(&[0x9901, 0x9902]), vec![(1, false, Some(0)), (1, false, Some(1))]);

    mem[k0] = AlignedSlot(t2);
    drained(&m, &[(base, t2)], 3, prev);
    let before = m.named_of_impl(&[0x9901, 0x9902]);
    assert_eq!(before, vec![(1, false, Some(0)), (2, false, Some(1))]);
    m.table_copied_impl(&[(base, t1)], 0, 4, prev, &[base]);
    assert_eq!(m.named_of_impl(&[0x9901, 0x9902]), before, "a late record cannot replace a newer one");
    forget(&[id1, id2]);
}

#[test]
fn levels_follow_every_slot_and_a_move_within_a_drain_never_zeroes() {
    let m = SlotMap::new();
    m.next_id.store(97_000, Ordering::Relaxed);
    let id = m.image_born_impl(0x9701);
    let mip0 = [0x6111_4200, 0x7222_5300, 0x8333_6400, 0x9000_0051, 1, 2, 3, 4];
    let mip2 = [0x6111_4200, 0x7222_5300, 0x8333_6400, 0x9000_0051, 9, 8, 7, 6];
    view_written(&mip0, 0x18_0000, 0, id);
    view_written(&mip2, 0x18_0000, 2, id);
    let base = 0x9100_0000u64;
    heap(&m, base, 2048);
    let prev = begin_table_drain();

    drained(&m, &[(base, mip2), (base + 32, mip2)], 2, prev);
    assert_eq!(m.named_of_impl(&[0x9701]), vec![(2, false, Some(2))]);
    drained(&m, &[(base + 64, mip0)], 3, prev);
    assert_eq!(m.named_of_impl(&[0x9701]), vec![(3, false, Some(0))]);
    drained(&m, &[(base, VSHARP), (base + 32, VSHARP), (base + 64, VSHARP), (base + 96, mip2)], 7, prev);
    assert_eq!(m.named_of_impl(&[0x9701]), vec![(1, false, Some(2))]);
    assert!(m.take_zeroed_impl().is_empty(), "the new slot counts before the old ones go");
    drained(&m, &[(base + 96, VSHARP)], 8, prev);
    assert_eq!(m.named_of_impl(&[0x9701]), vec![(0, false, None)]);
    assert_eq!(m.take_zeroed_impl(), vec![(0x18_0000, 0x9701)]);
    forget(&[id]);
}

#[test]
fn drains_bump_the_generation_of_every_block_they_change() {
    let m = SlotMap::new();
    m.next_id.store(98_000, Ordering::Relaxed);
    let mut mem = vec![0u8; 2048 * (SHARDS + 1)];
    let start = (mem.as_mut_ptr() as u64).next_multiple_of(SLOT);
    heap(&m, start, mem.as_ptr() as u64 + mem.len() as u64 - start);
    let id = m.image_born_impl(0x1_0000_0001);
    let words = [0x3333_4444, 0x5555_6666, 0x7777_8888, 0x9000_0033, 0, 0, 0, 0];
    view_written(&words, 0x55_0000, 1, id);

    let s = m.slot_shard(start);
    let before = m.view_gen(s);
    drained(&m, &[(start, words)], 0, begin_table_drain());
    assert!(m.view_gen(s) > before, "a compact drain bumps so a concurrent free peeks again");
    assert_eq!(m.named_of_impl(&[0x1_0000_0001]), [(1, false, Some(1))]);

    let mut first = [None; SHARDS];
    let (s, a1, a2) = (1..=SHARDS)
        .find_map(|i| {
            let at = start + i as u64 * 2048;
            let s = m.slot_shard(at);
            first[s].replace(at).map(|prev| (s, prev, at))
        })
        .unwrap();
    unsafe {
        (a1 as *mut Tsharp).write_unaligned(words);
        (a2 as *mut Tsharp).write_unaligned(words);
    }
    let before = m.view_gen(s);
    let mut reader = Reader::default();
    m.reread(&[a1, a2], Why::Drain, &mut reader, None);
    m.tally(&mut reader.counts.decs, false);
    assert!(m.view_gen(s) >= before + 2, "every block reread bumps");
    if m.unknown.load(Ordering::Acquire) == 0 {
        assert_eq!(m.named_of_impl(&[0x1_0000_0001]), [(3, false, Some(1))]);
    }
    forget(&[id]);
}

#[test]
fn copies_count_across_empty_replaced_and_cleared_slots() {
    let m = SlotMap::new();
    let mut mem = vec![AlignedSlot([0; 8]); 4];
    let base = mem.as_mut_ptr() as u64;
    heap(&m, base, 4 * 32);
    let a = slot(0xa_0000, m.image_born_impl(0x2_0000_0001), 0);
    let b = slot(0xb_0000, m.image_born_impl(0x2_0000_0002), 2);
    let bytes = |w: u32| -> Vec<u8> { [w; 8].iter().flat_map(|v| v.to_le_bytes()).collect() };
    let words = || unsafe { (base as *const Tsharp).read() };

    m.copy_resolved(base, 0, &bytes(0x1111_0001), &[Some((a, 0))]);
    assert_eq!(m.named_of_impl(&[0x2_0000_0001]), [(1, false, Some(0))]);
    assert_eq!(words(), [0x1111_0001; 8]);
    m.copy_resolved(base, 0, &bytes(0x2222_0002), &[Some((b, 0))]);
    assert_eq!(m.named_of_impl(&[0x2_0000_0001, 0x2_0000_0002]), [(0, false, None), (1, false, Some(2))]);
    assert_eq!(words(), [0x2222_0002; 8]);
    m.copy_resolved(base, 0, &bytes(0), &[None]);
    assert_eq!(m.named_of_impl(&[0x2_0000_0002]), [(0, false, None)]);
    assert_eq!(words(), [0; 8]);
}

#[test]
fn a_slot_the_title_freed_names_nothing_until_written_again() {
    let m = SlotMap::new();
    let mut mem = vec![[7u32; 8]; 4];
    let at: Vec<u64> = (0..4).map(|i| std::ptr::addr_of_mut!(mem[i]) as u64).collect();
    let named = slot(0x5000, 7, 0);
    heap(&m, at[0], 128);
    for &a in &at {
        set_slot(&m, a, Some(named), true);
    }
    assert_eq!(slots_for(&m, 7), 4);
    mem[0][0] = 0x1234;
    m.title_freed_impl(at[0]);
    mem[3][0] = 0x1234;
    m.title_freed_impl(at[3]);
    set_slot(&m, at[3], Some(named), true);
    assert_eq!(slots_for(&m, 7), 3, "a freed slot names nothing");
}

#[test]
fn rereads_peek_contiguous_runs_across_shards() {
    let m = SlotMap::new();
    m.next_id.store(21_000, Ordering::Relaxed);
    let id = m.image_born_impl(0x5001);
    let tsharp = [0x1122_3344, 0x5566_7788, 0x99aa_bbcc, 0x9000_0021, 7, 8, 9, 10];
    view_written(&tsharp, 0xa_0000, 1, id);
    let mut mem = vec![[0u32; 8]; 128];
    mem[..80].fill(tsharp);
    let base = mem.as_mut_ptr() as u64;
    heap(&m, base, 128 * 32);

    reread_dsts(&m, &(0..80u64).map(|i| base + i * 32).collect::<Vec<_>>(), 80);
    assert_eq!(m.named_of_impl(&[0x5001]), vec![(80, false, Some(1))]);
    assert_eq!(m.drained.load(Ordering::Acquire), 80);
    mem[50..80].fill(VSHARP);
    reread_dsts(&m, &(50..80u64).map(|i| base + i * 32).collect::<Vec<_>>(), 160);
    assert_eq!(m.named_of_impl(&[0x5001]), vec![(50, false, Some(1))]);
    assert_eq!(m.drained.load(Ordering::Acquire), 160);
    forget(&[id]);
}

#[test]
fn rereads_skip_the_gaps_they_peek_and_resolve_views_written_since() {
    let m = SlotMap::new();
    m.next_id.store(60_000, Ordering::Relaxed);
    let id1 = m.image_born_impl(0x6001);
    let id2 = m.image_born_impl(0x6002);
    let t1 = [0x3311_2200, 0x4455_6677, 0x8899_aabb, 0x9000_0021, 1, 2, 3, 4];
    let gap = [0x9988_7766, 0x1122_3344, 0x5566_7788, 0x9000_0021, 5, 6, 7, 8];
    view_written(&t1, 0xb_0000, 0, id1);
    view_written(&gap, 0xc_0000, 0, id2);
    let mut mem = vec![gap; 256];
    for i in [0usize, 5, 19, 63, 64, 130, 145] {
        mem[i] = t1;
    }
    let base = mem.as_mut_ptr() as u64;
    heap(&m, base, 256 * 32);

    let dsts: Vec<u64> = [145u64, 5, 19, 5, 0, 64, 63, 130, 145].iter().map(|i| base + i * 32).collect();
    reread_dsts(&m, &dsts, 9);
    assert_eq!(m.named_of_impl(&[0x6001]), vec![(7, false, Some(0))]);
    assert_eq!(m.named_of_impl(&[0x6002]), vec![(0, false, None)], "the gaps peeked are not observed");

    view_written(&t1, 0xc_0000, 2, id2);
    mem[200] = t1;
    reread_dsts(&m, &[base + 200 * 32], 10);
    assert_eq!(m.named_of_impl(&[0x6002]), vec![(1, false, Some(2))], "the new mapping resolves");
    forget(&[id1, id2]);
    mem[201] = t1;
    reread_dsts(&m, &[base + 201 * 32], 11);
    assert_eq!(m.named_of_impl(&[0x6002]), vec![(1, false, Some(2))], "a forgotten view resolves to nothing");
}

#[test]
fn rereads_keep_unchanged_slots_and_skip_empty_ones() {
    let m = SlotMap::new();
    m.next_id.store(90_000, Ordering::Relaxed);
    let id1 = m.image_born_impl(0x9201);
    let id2 = m.image_born_impl(0x9202);
    let t1 = [0x5111_2200, 0x6222_3300, 0x7333_4400, 0x9000_0021, 1, 2, 3, 4];
    let t1_alt_tail = [0x5111_2200, 0x6222_3300, 0x7333_4400, 0x9000_0021, 9, 9, 9, 9];
    let t2 = [0x5111_2201, 0x6222_3301, 0x7333_4401, 0x9000_0021, 5, 6, 7, 8];
    view_written(&t1, 0xf_0000, 0, id1);
    view_written(&t2, 0x10_0000, 1, id2);
    let mut mem = vec![AlignedSlot(VSHARP); 128];
    let base = mem.as_mut_ptr() as u64;
    heap(&m, base, 128 * 32);
    let block: Vec<u64> = (0..64u64).map(|i| base + i * 32).collect();

    reread_dsts(&m, &block, 64);
    assert_eq!(total_slots(&m), 0);
    mem[..4].fill(AlignedSlot(t1));
    reread_dsts(&m, &block, 128);
    assert_eq!(m.named_of_impl(&[0x9201]), vec![(4, false, Some(0))]);
    mem[1] = AlignedSlot(t1_alt_tail);
    reread_dsts(&m, &block, 192);
    assert_eq!(m.named_of_impl(&[0x9201]), vec![(4, false, Some(0))]);
    assert!(m.take_zeroed_impl().is_empty());

    mem[0] = AlignedSlot(t2);
    mem[1..4].fill(AlignedSlot(VSHARP));
    reread_dsts(&m, &block[..4], 196);
    assert_eq!(m.named_of_impl(&[0x9201, 0x9202]), vec![(0, false, None), (1, false, Some(1))]);
    assert_eq!(m.take_zeroed_impl(), vec![(0xf_0000, 0x9201)]);
    forget(&[id1, id2]);
}

#[test]
fn rescan_repairs_a_lost_slot_and_marks_only_it_raced() {
    let m = SlotMap::new();
    m.next_id.store(31_000, Ordering::Relaxed);
    let id = m.image_born_impl(0x8101);
    let tsharp = [0x3344_5566, 0x7788_99aa, 0xbbcc_ddee, 0x9000_0031, 9, 8, 7, 6];
    view_written(&tsharp, 0xc_0000, 0, id);
    let mut mem = vec![AlignedSlot([0u32; 8]); 256];
    let base = mem.as_mut_ptr() as u64;
    heap(&m, base, 256 * 32);
    begin_table_drain();
    let ep = begin_table_drain();

    mem[7] = AlignedSlot(tsharp);
    m.table_copied_impl(&[], 42, 10, 0, &[]);
    assert!(m.rescan_impl());
    assert_eq!(m.named_of_impl(&[0x8101]), vec![(1, false, Some(0))]);
    let at = base + 7 * SLOT;
    let raced = m.lock_slot(m.slot_shard(at)).raced(m.blocks.block(slot_block(at)), ep);
    assert_eq!(raced, slot_bit(at), "only the repaired slot is marked");

    mem[7] = AlignedSlot([0u32; 8]);
    m.table_copied_impl(&[], 1, 11, 0, &[]);
    assert!(m.rescan_impl());
    assert_eq!(m.named_of_impl(&[0x8101]), vec![(0, false, None)]);
    forget(&[id]);
}

#[test]
fn separate_descriptor_blocks_spread_without_splitting_a_block_across_locks() {
    let cases = [
        (Some(HostGfx::Gfx10_1), true, 16),
        (Some(HostGfx::Gfx10_1), false, 2),
        (Some(HostGfx::Gfx10_3), true, 2),
        (Some(HostGfx::Gfx11), true, 2),
        (Some(HostGfx::Gfx12), true, 2),
        (None, true, 2),
    ];
    for (generation, enabled, distinct) in cases {
        let m = SlotMap::for_device(generation, enabled);
        for start in [0x540_0000, 0x2106_0000, 0x1_fffe_8000] {
            let mut used = 0u64;
            for k in 0..16 {
                let base = start + k * 2048;
                let owner = m.slot_shard(base);
                assert!((1..64).all(|i| m.slot_shard(base + i * SLOT) == owner));
                used |= 1 << owner;
            }
            assert_eq!(used.count_ones(), distinct, "{generation:?}, {enabled}");
        }
    }
}

#[test]
fn concurrent_adjacent_writers_publish_and_retire_on_the_same_shards() {
    let m = SlotMap::for_device(Some(HostGfx::Gfx10_1), true);
    let start = 0x540_0000;
    heap(&m, start, 32768);
    let handle = 0x401;
    let id = m.image_born_impl(handle);
    let seen = |at| m.view_gen(m.slot_shard(at));
    let old: [_; 16] = std::array::from_fn(|b| seen(start + b as u64 * 2048));

    std::thread::scope(|s| {
        for worker in 0..4 {
            let m = &m;
            s.spawn(move || {
                for b in (worker..16).step_by(4) {
                    let at = start + b * 2048;
                    for p in [at, at + 2048 - SLOT] {
                        assert!(m.publish_view_impl(p, 0x5000, 7, id, || {}));
                    }
                    assert!(m.written_resolved(at, None, || {}));
                }
            });
        }
    });

    assert_eq!(m.named_of_impl(&[handle]), [(16, false, Some(7))]);
    for (b, before) in old.into_iter().enumerate() {
        let at = start + b as u64 * 2048;
        assert_eq!(seen(at) - before, 3, "block {b}");
        m.written_resolved(at + 2048 - SLOT, None, || {});
    }
    assert_eq!(m.named_of_impl(&[handle])[0].0, 0);
}
