use super::{
    BTreeMap, Cfg, ComputeProgram, Fields, HashMap, Instruction, LoweringCtx, Operand, Region,
    ShaderOptions, SpirvBuilder, TableCbvSlot, collect_region_blocks, single_entry_block, word_tag,
};
use crate::spirv::{Descriptors, ops::*};
use sha2::{Digest, Sha256};

const DESCRIPTORS: [usize; 2] = [0x54, 0x338];
const LOOP_ENTRY: usize = 0xa98;

// Gather merges 1124 with 1108 and 1125 with 1109. The digest covers the
// fixed-length program followed by (offset, mask) pairs in strict offset order.
const GATHER_1108: ComputeProgram = ComputeProgram {
    len: 15956,
    sha256: [
        0x22, 0xce, 0xd4, 0x24, 0x3e, 0xa3, 0x62, 0x74, 0xd6, 0x44, 0x46, 0x93, 0xf2, 0x16, 0xf8,
        0x41, 0xad, 0xf9, 0xac, 0x08, 0xe8, 0xea, 0xb9, 0x1f, 0xf4, 0x78, 0x6a, 0x76, 0x7e, 0x24,
        0xde, 0x32,
    ],
    workgroup_size: [8, 4, 1],
    rsrc2: 0x88e,
    vgprs: 144,
    lds_bytes: 0,
    user_sgprs: 7,
    cbvs: &[
        (792, 10, 0),
        (800, 12, 0),
        (808, 11, 0),
        (152, 18, 1),
        (160, 0, 1),
    ],
};

const GATHER_1109: ComputeProgram = ComputeProgram {
    len: 17584,
    sha256: [
        0xad, 0x4b, 0x34, 0x35, 0x9d, 0xc4, 0x4f, 0x9c, 0x7c, 0xc3, 0x8d, 0x32, 0x7c, 0xee, 0x0a,
        0x13, 0xb0, 0x39, 0x3f, 0xec, 0xa7, 0x1b, 0x45, 0xf6, 0xf6, 0x57, 0x6e, 0x4f, 0x87, 0xbc,
        0xa6, 0xe6,
    ],
    ..GATHER_1108
};

fn falls_through(region: &Region) -> bool {
    match region {
        Region::Block(_) => true,
        Region::Seq(items) => items.iter().all(falls_through),
        Region::If {
            then_body,
            else_body,
            ..
        } => falls_through(then_body) && else_body.as_deref().is_none_or(falls_through),
        _ => false,
    }
}

// Only root blocks and root If headers run on every lane. A return in
// either arm would leave holes in the workgroup cache and strand the barrier.
fn uniform_entry(root: &Region, descriptors: [usize; 2]) -> Option<usize> {
    let Region::Seq(items) = root else {
        return None;
    };
    let index = items
        .iter()
        .position(|item| matches!(item, Region::Loop(_)))?;
    let prefix = &items[..index];
    if !prefix.iter().all(falls_through)
        || !descriptors
            .iter()
            .all(|&block| prefix.iter().any(|r| single_entry_block(r) == Some(block)))
    {
        return None;
    }
    single_entry_block(&items[index])
}

pub(super) fn entry(
    cfg: &Cfg,
    root: &Region,
    program: &[u8],
    opts: &ShaderOptions,
) -> Option<usize> {
    let variants = &opts.variants.as_ref()?.0;
    let pin = [&GATHER_1108, &GATHER_1109]
        .into_iter()
        .find(|p| p.matches_abi(program, opts))?;
    if opts.target.descriptors != Descriptors::Indexed
        || opts.wave64
        || opts.card_check.is_some()
        || opts.card_range.is_some()
        || !variants.is_sorted_by(|a, b| a.0 < b.0)
    {
        return None;
    }
    let mut hash = Sha256::new();
    hash.update(program);
    for &(offset, mask) in variants.iter() {
        hash.update(offset.to_le_bytes());
        hash.update(mask.to_le_bytes());
    }
    if hash.finalize()[..] != pin.sha256 {
        return None;
    }
    let [a, b] = DESCRIPTORS.map(|at| {
        cfg.blocks
            .iter()
            .position(|block| block.insts.iter().any(|i| i.offset == at))
    });
    let header = uniform_entry(root, [a?, b?])?;
    (cfg.blocks.get(header)?.offset == LOOP_ENTRY).then_some(header)
}

type PageMasks = BTreeMap<(usize, u32), u32>;

fn page_masks<'a>(
    insts: impl Iterator<Item = &'a Instruction>,
    loads: &HashMap<usize, usize>,
    slots: [usize; 2],
) -> Option<PageMasks> {
    let mut masks = PageMasks::new();
    for inst in insts {
        if let Some(&slot) = loads.get(&inst.offset)
            && slots.contains(&slot)
            && let Fields::Smem {
                data: Some(Operand::Scalar { dwords, .. }),
                offset,
                cache,
                ..
            } = inst.fields(false)
            && !cache.glc
        {
            let first = offset as u32 / 4;
            for word in first..first + u32::from(dwords) {
                *masks.entry((slot, word / 32)).or_default() |= 1 << (word % 32);
            }
        }
    }
    if masks.is_empty() {
        return None;
    }
    Some(masks)
}

pub(super) struct Gather {
    words: u32,
    word_ptr: u32,
    pages: BTreeMap<(usize, u32), (u32, u32)>,
}

impl Gather {
    fn allocate(b: &mut SpirvBuilder, count: usize) -> Self {
        let u = b.ty_u32();
        let array = b.ty_array(u, 32 * count as u32);
        let ptr = b.ty_ptr(SC_WORKGROUP, array);
        let words = b.global_var(ptr, SC_WORKGROUP);
        b.add_interface_var(words);
        let word_ptr = b.ty_ptr(SC_WORKGROUP, u);
        Self {
            words,
            word_ptr,
            pages: BTreeMap::new(),
        }
    }

    fn store(
        &mut self,
        b: &mut SpirvBuilder,
        lane: u32,
        page: (usize, u32),
        mask: u32,
        value: u32,
    ) {
        let u = b.ty_u32();
        let start = self.pages.len() as u32 * 32;
        self.pages.insert(page, (start, mask));
        let first = b.const_u32(start);
        let pos = b.emit_res(OP_I_ADD, u, &[first, lane]);
        let dest = b.access_chain(self.word_ptr, self.words, &[pos]);
        b.store_workgroup(dest, value);
    }

    fn publish(self, b: &mut SpirvBuilder) -> Self {
        let wg = b.const_u32(SCOPE_WORKGROUP);
        let sem = b.const_u32(MEM_SEM_ACQUIRE_RELEASE | MEM_SEM_WORKGROUP_MEMORY);
        b.emit(OP_CONTROL_BARRIER, &[wg, wg, sem]);
        self
    }

    pub(super) fn load(
        &self,
        b: &mut SpirvBuilder,
        read_only: bool,
        slot: usize,
        first: u32,
        count: u8,
    ) -> Option<Vec<u32>> {
        if !read_only {
            return None;
        }
        let mut words = Vec::with_capacity(usize::from(count));
        for word in first..first + u32::from(count) {
            let &(start, mask) = self.pages.get(&(slot, word / 32))?;
            if mask & (1 << (word % 32)) == 0 {
                return None;
            }
            words.push(start + word % 32);
        }
        let ty = b.ty_u32();
        for word in &mut words {
            let at = b.const_u32(*word);
            let src = b.access_chain(self.word_ptr, self.words, &[at]);
            *word = b.load_workgroup(ty, src);
        }
        Some(words)
    }
}

impl LoweringCtx<'_> {
    pub(super) fn gather_constants(&mut self, body: &Region) -> Option<Gather> {
        if single_entry_block(body)? != self.gather_entry?
            || !self.scalar_cache_only
            || self.coherent_access(false, false, true)
            || !self.reads_cannot_fault()
        {
            return None;
        }
        let [a, b] = DESCRIPTORS.map(|at| self.table_cbv.desc_loads.get(&at).copied());
        let slots = [a?, b?];
        let mut blocks = Vec::new();
        collect_region_blocks(body, &mut blocks);
        let insts = blocks.iter().flat_map(|&id| &self.cfg.blocks[id].insts);
        let masks = page_masks(insts, &self.table_cbv.buffer_loads, slots)?;
        let pages = masks
            .into_iter()
            .map(|((slot, page), mask)| {
                let &TableCbvSlot::Software {
                    base_var,
                    limit_var,
                } = self.table_cbv_slots.get(slot)?
                else {
                    return None;
                };
                Some((slot, page, mask, base_var, limit_var))
            })
            .collect::<Option<Vec<_>>>()?;

        // Each lane fetches one word per 128-byte page. Unused and partial
        // words take the same safe address as an out-of-range scalar load.
        let u = self.b.ty_u32();
        let wide = self.b.ty_u64();
        let flag = self.b.ty_bool();
        let zero = self.b.const_u32(0);
        let one = self.b.const_u32(1);
        let four = self.b.const_u32(4);
        let lane = self.load_local_invocation_index();
        let bit = self.b.emit_res(OP_SHIFT_LEFT_LOGICAL, u, &[one, lane]);
        let byte = self.b.emit_res(OP_I_MUL, u, &[lane, four]);
        let mut cache = Gather::allocate(&mut self.b, pages.len());
        let (arena, _) = self.b.arena_and_size();
        for (slot, page, mask, base_var, limit_var) in pages {
            let base = self.b.load(wide, base_var);
            let limit = self.b.load(u, limit_var);
            let start = self.b.const_u32(page * 128);
            let off = self.b.emit_res(OP_I_ADD, u, &[start, byte]);
            let end = self.b.emit_res(OP_I_ADD, u, &[off, four]);
            let fits = self.b.emit_res(OP_U_LESS_THAN_EQUAL, flag, &[end, limit]);
            let lanes = self.b.const_u32(mask);
            let active = self.b.emit_res(OP_BITWISE_AND, u, &[lanes, bit]);
            let used = self.b.emit_res(OP_I_NOT_EQUAL, flag, &[active, zero]);
            let valid = self.b.emit_res(OP_LOGICAL_AND, flag, &[fits, used]);
            let offset = self.b.emit_res(OP_U_CONVERT, wide, &[off]);
            let addr = self.b.emit_res(OP_I_ADD, wide, &[base, offset]);
            let at = self.b.select(wide, valid, addr, arena);
            let source = self.card_ptr(at, u, word_tag(true));
            let raw = self.b.load_aligned(u, source, 4);
            let value = self.b.select(u, valid, raw, zero);
            cache.store(&mut self.b, lane, (slot, page), mask, value);
        }
        Some(cache.publish(&mut self.b))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spirv::cfg::Cond;
    use crate::spirv::tests::{assert_spirv_valid, spirv_ops, words_to_bytes};

    #[test]
    fn gather_needs_every_lane_and_both_descriptors_before_the_loop() {
        use Region::*;
        let branch = |arm| If {
            header: 1,
            cond_op: Cond::Op("s_cbranch_execz"),
            then_body: Box::new(arm),
            else_body: None,
        };
        let march = Loop(Box::new(Block(3)));
        let root = Seq(vec![Block(0), branch(Block(2)), march.clone()]);
        assert_eq!(uniform_entry(&root, [0, 1]), Some(3));
        assert_eq!(uniform_entry(&root, [0, 2]), None);
        let nested = Seq(vec![Block(0), branch(march.clone()), march.clone()]);
        assert_eq!(uniform_entry(&nested, [0, 1]), None);
        for exit in [Return, Exit(0), End(2)] {
            let early = Seq(vec![Block(0), branch(exit), march.clone()]);
            assert_eq!(uniform_entry(&early, [0, 1]), None);
        }
    }

    #[test]
    fn coherent_loads_do_not_populate_gather_pages() {
        // s_buffer_load_dwordx4 at byte 124 crosses the page boundary.
        let loads = HashMap::from([(0, 1)]);
        let masks = |glc: u32| {
            let code = words_to_bytes(&[0xf428_0506 | (glc << 16), (125 << 25) | 124, 0xbf81_0000]);
            let insts = crate::gfx10::decode(&code).unwrap();
            page_masks(insts.iter(), &loads, [0, 1])
        };
        assert_eq!(
            masks(0),
            Some(PageMasks::from([((1, 0), 1 << 31), ((1, 1), 7)]))
        );
        assert_eq!(masks(1), None);
    }

    #[test]
    fn gather_emits_loads_after_the_barrier_only_for_complete_hits() {
        let mut b = SpirvBuilder::new(EXEC_MODEL_GL_COMPUTE, "main");
        b.enable_vulkan_memory_model();
        b.add_execution_mode(EXEC_MODE_LOCAL_SIZE, &[32, 1, 1]);
        let entry = b.alloc_id();
        b.enter_entry_block(entry);
        let u = b.ty_u32();
        let ptr = b.ty_ptr(SC_INPUT, u);
        let index = b.global_var(ptr, SC_INPUT);
        b.decorate(index, DEC_BUILTIN, &[BUILTIN_LOCAL_INVOCATION_INDEX]);
        b.add_interface_var(index);
        let lane = b.load(u, index);
        let mut cache = Gather::allocate(&mut b, 1);
        cache.store(&mut b, lane, (1, 2), (1 << 31) | 1, lane);
        let cache = cache.publish(&mut b);
        assert!(cache.load(&mut b, false, 1, 64, 1).is_none());
        assert!(cache.load(&mut b, true, 2, 64, 1).is_none());
        assert!(cache.load(&mut b, true, 1, 95, 2).is_none());
        assert!(cache.load(&mut b, true, 1, 64, 2).is_none());
        let read = cache.load(&mut b, true, 1, 64, 1).unwrap()[0];
        b.ret();
        let words = b.unoptimized(entry);
        assert_spirv_valid(&words_to_bytes(&words));
        let store = spirv_ops(&words).position(|(op, _)| op == OP_STORE).unwrap();
        let barrier = spirv_ops(&words)
            .position(|(op, _)| op == OP_CONTROL_BARRIER)
            .unwrap();
        let loads: Vec<_> = spirv_ops(&words)
            .enumerate()
            .filter(|(_, (op, args))| *op == OP_LOAD && args[1] != lane)
            .map(|(i, (_, args))| (i, args[1]))
            .collect();
        assert!(store < barrier);
        assert_eq!(loads.len(), 1);
        let (load, result) = loads[0];
        assert!(barrier < load);
        assert_eq!(result, read);
    }
}
