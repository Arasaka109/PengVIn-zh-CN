use super::*;

const MIB: u64 = 1 << 20;
const HEAP: u64 = 0x2_0000_0000;
/// Series X's slot 2: 2,199 MiB, 34 chunks and a short one of 23 MiB.
const SERIES_X: u64 = 0x8970_0000;

#[derive(Default)]
struct Fake {
    commits: Vec<(u64, u64, bool)>,
    releases: Vec<(u64, u64, bool)>,
    refuse: bool,
}

impl Backing for Fake {
    fn commit(&mut self, at: u64, len: u64, cpu_only: bool) -> bool {
        if self.refuse {
            return false;
        }
        self.commits.push((at, len, cpu_only));
        true
    }

    fn release(&mut self, at: u64, len: u64, cpu_only: bool) {
        self.releases.push((at, len, cpu_only));
    }
}

/// A `sysMemPool2Allocator`: 0xa0 bytes, base at +0x20, capacity at +0x30.
struct Guest(Box<[u64; 20]>);

impl Guest {
    fn new(base: u64, capacity: u64) -> Self {
        let mut g = Box::new([0u64; 20]);
        g[BASE / 8] = base;
        g[CAPACITY / 8] = capacity;
        Guest(g)
    }

    fn at(&self) -> usize {
        self.0.as_ptr() as usize
    }

    fn field(&self, at: usize) -> u64 {
        // SAFETY: the box is live.
        unsafe { read(self.at(), at) }
    }
}

fn heap(capacity: u64) -> (Heap<Fake>, Guest) {
    let mut h = Heap::new(Fake::default());
    h.reserved(HEAP, capacity);
    (h, Guest::new(HEAP, capacity))
}

fn low(h: &mut Heap<Fake>, g: &Guest, size: u64, align: u64) -> u64 {
    // SAFETY: the guest object is live.
    unsafe { h.alloc_low(g.at(), size, align, false) }
}

#[test]
fn small_allocations_share_one_chunk_backed_once_and_given_back_with_the_last() {
    let (mut h, g) = heap(SERIES_X);
    let a = low(&mut h, &g, 0x1000, 0x100);
    let b = low(&mut h, &g, 3 * MIB, 0x10000);
    assert_eq!(a, HEAP);
    assert!(b >= a + 0x1000 && b.is_multiple_of(0x10000) && b + 3 * MIB <= HEAP + CHUNK);
    assert_eq!(h.backing.commits, [(HEAP, CHUNK, false)]);
    assert_eq!(g.field(ALLOCATED), 0x1000 + 3 * MIB);
    assert_eq!(g.field(END_OFFSET), SERIES_X);

    // SAFETY: the guest object is live.
    unsafe { h.free(g.at(), a) };
    assert!(h.backing.releases.is_empty(), "b still lives in the chunk");
    // SAFETY: as above.
    unsafe { h.free(g.at(), b) };
    assert_eq!(h.backing.releases, [(HEAP, CHUNK, false)]);
    assert_eq!(g.field(ALLOCATED), 0);
    let s = h.stats();
    assert_eq!((s.gpu_bytes, s.gpu_peak, s.live), (0, CHUNK, 0));
    assert_eq!(
        low(&mut h, &g, 0x1000, 0x100),
        HEAP,
        "the freed chunk is the first again"
    );
}

#[test]
fn a_freed_hole_is_reused_and_the_chunk_fills_before_another_is_backed() {
    let (mut h, g) = heap(SERIES_X);
    let a = low(&mut h, &g, 16 * MIB, 0x100);
    let b = low(&mut h, &g, 16 * MIB, 0x100);
    let c = low(&mut h, &g, 16 * MIB, 0x100);
    // SAFETY: the guest object is live.
    unsafe { h.free(g.at(), b) };
    let d = low(&mut h, &g, 8 * MIB, 0x100);
    assert_eq!(d, b, "the hole wastes less than the chunk's tail");
    let e = low(&mut h, &g, 20 * MIB, 0x100);
    assert_eq!(
        e,
        HEAP + CHUNK,
        "the first chunk has 8 and 16 MiB left, in two pieces"
    );
    assert_eq!(h.backing.commits.len(), 2);
    assert!(a < c);
}

#[test]
fn an_allocation_larger_than_a_chunk_takes_a_span_of_whole_chunks_backed_at_once() {
    let (mut h, g) = heap(SERIES_X);
    let small = low(&mut h, &g, 0x100, 0x100);
    let big = low(&mut h, &g, CHUNK + 1, 0x100);
    assert_eq!(small, HEAP);
    assert_eq!(big, HEAP + CHUNK);
    assert_eq!(h.backing.commits[1], (HEAP + CHUNK, 2 * CHUNK, false));
    assert_eq!(h.get_size(g.at(), big), 2 * CHUNK);
    // SAFETY: the guest object is live.
    unsafe { h.free(g.at(), big) };
    assert_eq!(h.backing.releases, [(HEAP + CHUNK, 2 * CHUNK, false)]);
    assert_eq!(h.get_size(g.at(), big), 0);
}

#[test]
fn the_last_short_chunk_is_backed_only_as_far_as_the_heap_goes() {
    let (mut h, g) = heap(SERIES_X);
    let all = low(&mut h, &g, SERIES_X, 0x100);
    assert_eq!(all, HEAP);
    assert_eq!(h.backing.commits, [(HEAP, SERIES_X, false)]);
    assert_eq!(low(&mut h, &g, 0x100, 0x100), 0, "nothing is left");
    assert_eq!((h.stats().failed_root, h.stats().failed_sub), (1, 0));
}

#[test]
fn what_a_full_sub_heap_has_no_room_for_is_the_heaps_until_freed() {
    let (mut h, g) = heap(SERIES_X);
    let carve = low(&mut h, &g, 2 * MIB, 0x100);
    let sub = Guest::new(carve, 2 * MIB);
    let inside = low(&mut h, &sub, 2 * MIB, 0x100);
    assert_eq!(inside, carve);
    let spilled = low(&mut h, &sub, 4 * MIB, 0x100);
    assert!((carve + 2 * MIB..HEAP + CHUNK).contains(&spilled));
    assert_eq!(h.get_size(sub.at(), spilled), 4 * MIB);
    let s = h.stats();
    assert_eq!((s.failed_root, s.failed_sub, s.spilled, s.live), (0, 0, 1, 3));
    assert_eq!(sub.field(ALLOCATED), 2 * MIB, "only what lies on the carve");

    // SAFETY: the guest objects are live.
    unsafe { h.free(sub.at(), spilled) };
    assert_eq!((h.get_size(sub.at(), spilled), h.stats().live), (0, 2));
    // SAFETY: as above; the carve's own address is no spilled allocation of the sub-heap's.
    unsafe { h.free(sub.at(), inside) };
    // SAFETY: as above.
    unsafe { h.free(sub.at(), inside) };
    assert_eq!(h.get_size(g.at(), carve), 2 * MIB);

    assert_eq!(low(&mut h, &sub, SERIES_X, 0x100), 0, "larger than the heap's room too");
    assert_eq!(h.stats().failed_sub, 1);
}

#[test]
fn a_sub_heap_gone_with_its_carve_gives_back_what_the_heap_took_for_it() {
    let (mut h, g) = heap(SERIES_X);
    let carve = low(&mut h, &g, 2 * MIB, 0x100);
    let sub = Guest::new(carve, 2 * MIB);
    assert_ne!(low(&mut h, &sub, 4 * MIB, 0x100), 0);
    // SAFETY: the guest object is live.
    unsafe { h.free(g.at(), carve) };
    let s = h.stats();
    assert_eq!((s.live, s.gpu_bytes, s.subheaps_dropped), (0, 0, 1));
}

#[test]
fn the_pipeline_caches_code_lives_in_ram_apart_from_card_chunks() {
    let (mut h, g) = heap(SERIES_X);
    let card = low(&mut h, &g, 0x1000, 0x100);
    // SAFETY: the guest object is live.
    let code = unsafe { h.alloc_low(g.at(), 246 * MIB, 0x100, true) };
    assert_eq!(code, HEAP + CHUNK);
    assert_eq!(
        h.backing.commits,
        [(HEAP, CHUNK, false), (code, 256 * MIB, true)]
    );
    let s = h.stats();
    assert_eq!(
        (s.gpu_bytes, s.cpu_bytes, s.cpu_only_allocations),
        (CHUNK, 256 * MIB, 1)
    );
    // Even a small CPU-only allocation gets no room in a card chunk.
    // SAFETY: as above.
    let small = unsafe { h.alloc_low(g.at(), 0x1000, 0x100, true) };
    assert_ne!(small / CHUNK, card / CHUNK);
    assert!(h.backing.commits.last().unwrap().2);
    // SAFETY: as above.
    unsafe { h.free(g.at(), code) };
    assert_eq!(h.backing.releases, [(code, 256 * MIB, true)]);
}

#[test]
fn high_end_allocations_are_permanent_at_the_top_of_the_heap() {
    let (mut h, g) = heap(4 * CHUNK);
    // SAFETY: the guest object is live.
    let top = unsafe { h.alloc_high(g.at(), 0x3000, 0x1000, false) };
    assert_eq!(top, HEAP + 4 * CHUNK - 0x3000);
    assert_eq!(h.backing.commits, [(HEAP + 3 * CHUNK, CHUNK, false)]);
    assert_eq!(g.field(HIGH_BYTES), 0x3000);
    assert_eq!(g.field(END_OFFSET), 4 * CHUNK - 0x3000);
    assert_eq!(
        h.get_size(g.at(), top),
        0,
        "the title's GetSize knows no high-end allocation"
    );
    // SAFETY: as above.
    unsafe { h.free(g.at(), top) };
    assert!(h.backing.releases.is_empty(), "a free of one is ignored");
    // The next one lands below it, in the same chunk, with the room above going with it.
    // SAFETY: as above.
    let next = unsafe { h.alloc_high(g.at(), 0x800, 0x1000, false) };
    assert_eq!(next, top - 0x1000);
    assert_eq!(g.field(HIGH_BYTES), 0x3000 + 0x1000);
}

#[test]
fn alignments_are_kept_relative_to_the_heap_and_small_ones_round_to_4() {
    let (mut h, g) = heap(SERIES_X);
    assert_eq!(
        low(&mut h, &g, 0, 0),
        HEAP,
        "size 0 takes 1 byte, alignment 0 takes 0x10"
    );
    let b = low(&mut h, &g, 1, 2);
    assert_eq!(b, HEAP + 0x10);
    let c = low(&mut h, &g, 1, 1);
    assert_eq!(c, HEAP + 0x14, "b took 4 bytes");
    let d = low(&mut h, &g, 0x10, 0x4000);
    assert_eq!(d % 0x4000, 0);
    assert_eq!(h.get_size(g.at(), b), 4);
}

#[test]
#[should_panic(expected = "no power of two")]
fn an_alignment_the_title_never_asks_stops() {
    let (mut h, g) = heap(SERIES_X);
    low(&mut h, &g, 0x100, 0x30);
}

#[test]
fn a_sub_heap_on_a_carve_commits_nothing_and_goes_with_the_carve() {
    let (mut h, g) = heap(SERIES_X);
    let carve = low(&mut h, &g, 300 * MIB, 0x100);
    assert_eq!(carve, HEAP, "a carve can start at the heap's own base");
    let commits = h.backing.commits.len();
    let sub = Guest::new(carve, 300 * MIB);
    let a = low(&mut h, &sub, 0x10000, 0x100);
    let b = low(&mut h, &sub, 0x10000, 0x100);
    assert_eq!((a, b), (carve, carve + 0x10000));
    assert_eq!(
        h.backing.commits.len(),
        commits,
        "the carve is backed already"
    );
    assert_eq!(sub.field(ALLOCATED), 0x20000);
    // SAFETY: the guest objects are live.
    assert_eq!(unsafe { h.largest_free(sub.at()) }, 300 * MIB - 0x20000);
    // SAFETY: as above.
    unsafe { h.free(sub.at(), a) };
    assert!(h.backing.releases.is_empty());
    assert_eq!(h.stats().subheaps, 1);
    // SAFETY: as above.
    unsafe { h.free(g.at(), carve) };
    assert_eq!(h.backing.releases, [(HEAP, 5 * CHUNK, false)]);
    assert_eq!(
        h.get_size(sub.at(), b),
        0,
        "the sub-heap's arena went with its carve"
    );
    assert_eq!(h.stats().subheaps_dropped, 1);
}

#[test]
#[should_panic(expected = "outside anything it handed out")]
fn an_allocator_on_unbacked_heap_memory_stops() {
    let (mut h, g) = heap(SERIES_X);
    low(&mut h, &g, 0x100, 0x100);
    let stray = Guest::new(HEAP + 10 * CHUNK, CHUNK);
    low(&mut h, &stray, 0x100, 0x100);
}

#[test]
fn an_allocator_outside_the_heap_hands_out_its_own_memory_unbacked() {
    let (mut h, _) = heap(SERIES_X);
    let other = Guest::new(0x9_0000_0000, 8 * MIB);
    assert_eq!(low(&mut h, &other, 0x100, 0x100), 0x9_0000_0000);
    assert!(h.backing.commits.is_empty());
}

#[test]
fn largest_free_is_the_longest_free_run_or_a_card_chunks_largest_hole() {
    let (mut h, g) = heap(4 * CHUNK);
    // SAFETY: the guest object is live.
    assert_eq!(unsafe { h.largest_free(g.at()) }, 4 * CHUNK);
    let a = low(&mut h, &g, CHUNK + 1, 0x100);
    let small = low(&mut h, &g, 0x1000, 0x100);
    assert_eq!((a, small), (HEAP, HEAP + 2 * CHUNK));
    // SAFETY: as above.
    assert_eq!(
        unsafe { h.largest_free(g.at()) },
        CHUNK,
        "the last chunk, free; the third has a hole of CHUNK - 0x1000"
    );
    // SAFETY: as above.
    let cpu = unsafe { h.alloc_low(g.at(), 0x10, 0x10, true) };
    assert_eq!(cpu, HEAP + 3 * CHUNK);
    // SAFETY: as above.
    assert_eq!(unsafe { h.largest_free(g.at()) }, CHUNK - 0x1000);
}

#[test]
fn a_chunk_the_card_cannot_back_fails_the_allocation_and_leaves_nothing_live() {
    let (mut h, g) = heap(SERIES_X);
    h.backing.refuse = true;
    assert_eq!(low(&mut h, &g, 0x100, 0x100), 0);
    let s = h.stats();
    assert_eq!((s.refused, s.failed_root, s.failed_sub, s.live, s.gpu_bytes), (1, 1, 0, 0, 0));
    h.backing.refuse = false;
    assert_eq!(low(&mut h, &g, 0x100, 0x100), HEAP);
}

#[test]
#[should_panic(expected = "the heap's allocator moved")]
fn the_heaps_allocator_never_moves() {
    let (mut h, mut g) = heap(SERIES_X);
    low(&mut h, &g, 0x100, 0x100);
    g.0[BASE / 8] = HEAP + CHUNK;
    low(&mut h, &g, 0x100, 0x100);
}

#[test]
fn extents_join_their_neighbours_when_given_back() {
    let mut free = vec![Extent { off: 0, len: 100 }];
    take(&mut free, 0, 10, 20);
    assert_eq!(
        free,
        [Extent { off: 0, len: 10 }, Extent { off: 30, len: 70 }]
    );
    take(&mut free, 1, 30, 70);
    assert_eq!(free, [Extent { off: 0, len: 10 }]);
    give(&mut free, 30, 70);
    give(&mut free, 10, 20);
    assert_eq!(free, [Extent { off: 0, len: 100 }]);
    assert_eq!(
        best_fit(
            0,
            &[Extent { off: 1, len: 64 }, Extent { off: 96, len: 16 }],
            16,
            16
        ),
        Some((1, 96))
    );
    assert_eq!(
        best_fit(
            0,
            &[Extent { off: 1, len: 64 }, Extent { off: 100, len: 16 }],
            16,
            16
        ),
        Some((0, 16)),
        "100 aligns past the end"
    );
    assert_eq!(
        top_fit(0, &[Extent { off: 0, len: 100 }], 16, 32),
        Some((0, 64))
    );
}

#[test]
fn alignments_use_absolute_va_and_alloc_high_normalizes_zero_align() {
    // 1) Root arena base aligned to 4 MiB (not 8 MiB / 64 MiB):
    let base_4m = HEAP + 4 * MIB;
    let mut h = Heap::new(Fake::default());
    h.reserved(base_4m, 4 * CHUNK);
    let g = Guest::new(base_4m, 4 * CHUNK);

    // Small low allocation requesting 8 MiB alignment must align absolute VA, not offset 0.
    let va_low = low(&mut h, &g, 8 * MIB, 8 * MIB);
    assert_ne!(va_low, 0);
    assert!(va_low.is_multiple_of(8 * MIB), "va_low={va_low:#x}");
    assert_eq!(va_low, base_4m + 4 * MIB);

    // Small high allocation requesting 8 MiB alignment must also align absolute VA.
    // SAFETY: `g` is a live guest allocator.
    let va_high = unsafe { h.alloc_high(g.at(), 8 * MIB, 8 * MIB, false) };
    assert_ne!(va_high, 0);
    assert!(va_high.is_multiple_of(8 * MIB), "va_high={va_high:#x}");

    // Large allocation on 4 MiB-aligned base requesting 0x100 alignment succeeds.
    let va_large = low(&mut h, &g, CHUNK + MIB, 0x100);
    assert_ne!(va_large, 0);
    assert!(va_large.is_multiple_of(0x100));

    // alloc_high with align == 0 and small align (1..5) must normalize instead of panicking.
    // SAFETY: `g` is a live guest allocator.
    let zero_align = unsafe { h.alloc_high(g.at(), 0x20, 0, false) };
    assert_ne!(zero_align, 0);
    assert!(zero_align.is_multiple_of(0x10));
    let small_align = unsafe { h.alloc_high(g.at(), 0x20, 3, false) };
    assert_ne!(small_align, 0);
    assert!(small_align.is_multiple_of(4));

    // 2) Root arena base aligned to 64 MiB (not 128 MiB): large 128 MiB alignment skips chunk 0.
    let base_64m = HEAP + CHUNK;
    let mut h2 = Heap::new(Fake::default());
    h2.reserved(base_64m, 4 * CHUNK);
    let g2 = Guest::new(base_64m, 4 * CHUNK);
    let va_128m = low(&mut h2, &g2, 2 * CHUNK, 2 * CHUNK);
    assert_eq!(va_128m, base_64m + CHUNK);
    assert!(va_128m.is_multiple_of(2 * CHUNK));

    // 3) Flat subheap whose base is only 0x100-aligned: 0x1000 alignment must align absolute VA.
    let carve = low(&mut h2, &g2, 2 * MIB, 0x100);
    let unaligned_sub_base = carve + 0x100;
    let sub = Guest::new(unaligned_sub_base, MIB);
    let sub_low = low(&mut h2, &sub, 0x1000, 0x1000);
    assert_ne!(sub_low, 0);
    assert!(sub_low.is_multiple_of(0x1000), "sub_low={sub_low:#x}");
    assert_eq!(sub_low, unaligned_sub_base + 0xF00);
    // SAFETY: `sub` is a live guest allocator.
    let sub_high = unsafe { h2.alloc_high(sub.at(), 0x1000, 0x1000, false) };
    assert_ne!(sub_high, 0);
    assert!(sub_high.is_multiple_of(0x1000), "sub_high={sub_high:#x}");
}

#[test]
fn high_allocation_larger_than_short_tail_chunk_does_not_underflow() {
    let (mut h, g) = heap(SERIES_X);
    // Series X ends with a 23 MiB short chunk (chunk 34). A 32 MiB high allocation must skip
    // chunk 34 without underflowing `va - chunk_base` and land cleanly in chunk 33.
    // SAFETY: `g` is a live guest allocator.
    let va = unsafe { h.alloc_high(g.at(), 32 * MIB, 8 * MIB, false) };
    assert_ne!(va, 0);
    assert!(va.is_multiple_of(8 * MIB), "va={va:#x}");
    assert!(va >= HEAP + 33 * CHUNK && va + 32 * MIB <= HEAP + 34 * CHUNK);
    assert_eq!(h.backing.commits, [(HEAP + 33 * CHUNK, CHUNK, false)]);

    // Also test `size <= len` where alignment rounds `va` below `chunk_base` on a 23 MiB tail.
    let base_4m = HEAP + 4 * MIB;
    let mut h2 = Heap::new(Fake::default());
    h2.reserved(base_4m, CHUNK + 23 * MIB);
    let g2 = Guest::new(base_4m, CHUNK + 23 * MIB);
    // Chunk 1 starts at `base_4m + 64 MiB` (4 MiB-aligned, NOT 16 MiB-aligned) with len = 23 MiB;
    // `(end_va - 20 MiB) & !(16 MiB - 1)` lands at `base_4m + 60 MiB < chunk_base`, so chunk 1 must
    // be skipped without underflow and the allocation lands in chunk 0.
    // SAFETY: `g2` is a live guest allocator.
    let va2 = unsafe { h2.alloc_high(g2.at(), 20 * MIB, 16 * MIB, false) };
    assert_ne!(va2, 0);
    assert!(va2.is_multiple_of(16 * MIB), "va2={va2:#x}");
    assert!(va2 >= base_4m && va2 + 20 * MIB <= base_4m + CHUNK);
}

#[test]
fn large_allocation_aligns_within_committed_span_and_releases_original_chunks() {
    let base_4m = HEAP + 4 * MIB;
    let mut h = Heap::new(Fake::default());
    h.reserved(base_4m, 4 * CHUNK);
    let g = Guest::new(base_4m, 4 * CHUNK);

    // 72 MiB with 8 MiB alignment on a 4 MiB-aligned root base must succeed within 2 chunks
    // (4 MiB leading padding + 72 MiB = 76 MiB <= 128 MiB) and release the original chunk span.
    let va = low(&mut h, &g, 72 * MIB, 8 * MIB);
    assert_eq!(va, base_4m + 4 * MIB);
    assert!(va.is_multiple_of(8 * MIB));
    assert_eq!(h.backing.commits, [(base_4m, 2 * CHUNK, false)]);
    assert_eq!(h.get_size(g.at(), va), 2 * CHUNK - 4 * MIB);
    assert_eq!(g.field(ALLOCATED), 2 * CHUNK);

    // A sub-heap carved on the aligned VA works and is dropped when the large allocation is freed.
    let sub = Guest::new(va, 72 * MIB);
    assert_eq!(low(&mut h, &sub, MIB, 0x1000), va);
    // SAFETY: `g` is a live guest allocator.
    unsafe { h.free(g.at(), va) };
    assert_eq!(h.backing.releases, [(base_4m, 2 * CHUNK, false)]);
    assert_eq!(h.stats().gpu_bytes, 0);
    assert_eq!(h.stats().subheaps_dropped, 1);
    // SAFETY: `g` is a live guest allocator.
    assert_eq!(unsafe { h.largest_free(g.at()) }, 4 * CHUNK);

    // 128 MiB with 128 MiB alignment on a 4 MiB-aligned base skips unused chunk 0 and commits 3 chunks.
    let va_128m = low(&mut h, &g, 2 * CHUNK, 2 * CHUNK);
    assert_eq!(va_128m, HEAP + 2 * CHUNK);
    assert!(va_128m.is_multiple_of(2 * CHUNK));
    assert_eq!(
        *h.backing.commits.last().unwrap(),
        (base_4m + CHUNK, 3 * CHUNK, false)
    );
    // SAFETY: `g` is a live guest allocator.
    unsafe { h.free(g.at(), va_128m) };
    assert_eq!(
        *h.backing.releases.last().unwrap(),
        (base_4m + CHUNK, 3 * CHUNK, false)
    );
    assert_eq!(h.stats().gpu_bytes, 0);

    // 64 MiB (= CHUNK) with 64 MiB (= CHUNK) alignment on a 4 MiB-aligned base cannot fit inside
    // any single chunk (60 MiB leading pad + 64 MiB > CHUNK) and must route directly to `large()`.
    let va_chunk = low(&mut h, &g, CHUNK, CHUNK);
    assert_ne!(va_chunk, 0);
    assert!(va_chunk.is_multiple_of(CHUNK), "va_chunk={va_chunk:#x}");
    assert!(va_chunk + CHUNK <= base_4m + 4 * CHUNK);
    // SAFETY: `g` is a live guest allocator.
    unsafe { h.free(g.at(), va_chunk) };
    assert_eq!(h.stats().gpu_bytes, 0);

    // High-end 72 MiB allocation with 8 MiB alignment on the 4 MiB-aligned base also succeeds
    // and accounts the full committed span in HIGH_BYTES while reporting usable bytes via get_size.
    // SAFETY: `g` is a live guest allocator.
    let va_hi = unsafe { h.alloc_high(g.at(), 72 * MIB, 8 * MIB, false) };
    assert_ne!(va_hi, 0);
    assert!(va_hi.is_multiple_of(8 * MIB), "va_hi={va_hi:#x}");
    assert!(va_hi + 72 * MIB <= base_4m + 4 * CHUNK);
    assert_eq!(g.field(HIGH_BYTES), 2 * CHUNK);
    assert_eq!(h.get_size(g.at(), va_hi), 0);
}

#[test]
fn high_large_allocation_avoids_stranding_series_x_short_tail_chunk() {
    // Two full 64 MiB chunks + a 23 MiB short tail (same tail geometry as Series X's slot 2).
    let cap = 2 * CHUNK + 23 * MIB;
    let (mut h, g) = heap(cap);
    // Requesting 128 MiB high must place at HEAP (2 chunks) rather than HEAP + 23 MiB (3 chunks),
    // leaving the 23 MiB tail chunk free for subsequent allocations.
    // SAFETY: `g` is a live guest allocator.
    let big = unsafe { h.alloc_high(g.at(), 2 * CHUNK, MIB, false) };
    assert_eq!(big, HEAP);
    assert_eq!(h.backing.commits, [(HEAP, 2 * CHUNK, false)]);
    assert_eq!(g.field(HIGH_BYTES), 2 * CHUNK);
    assert_eq!(g.field(END_OFFSET), 23 * MIB);

    // A subsequent 16 MiB allocation must still fit in the remaining 23 MiB tail chunk.
    let tail = low(&mut h, &g, 16 * MIB, MIB);
    assert_eq!(tail, HEAP + 2 * CHUNK);
    assert_eq!(
        h.backing.commits,
        [(HEAP, 2 * CHUNK, false), (HEAP + 2 * CHUNK, 23 * MIB, false)]
    );
}
