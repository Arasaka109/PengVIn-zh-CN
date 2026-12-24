mod epochs;

use std::collections::HashMap;

use super::flow::{Flow, blocks_of, functions};
use super::ops::*;
use super::{DOMINATED, Inst, Module, invariants, opaque_ids, pure, resolve, value_operands};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ExprKey {
    op: u32,
    ty: u32,
    version: usize,
    args: Vec<u32>,
    decorations: Vec<Vec<u32>>,
}

fn commutes(op: u32) -> bool {
    matches!(
        op,
        OP_I_ADD | OP_I_MUL | OP_BITWISE_AND | OP_BITWISE_OR | OP_BITWISE_XOR | OP_I_EQUAL | OP_I_NOT_EQUAL
            | OP_LOGICAL_AND | OP_LOGICAL_OR | OP_LOGICAL_EQUAL | OP_LOGICAL_NOT_EQUAL
    )
}

pub(super) fn shared(op: u32) -> bool {
    pure(op) & DOMINATED != 0
}

pub(super) fn run(module: &mut Module, reuse_inputs: bool) {
    let inputs = reuse_inputs.then(|| invariants::Inputs::analyze(module));
    if let Some(inputs) = &inputs {
        invariants::hoist(module, inputs);
    }
    let memory = reuse_inputs.then(|| epochs::Epochs::new(module));
    let mut versions = if reuse_inputs { vec![0; module.functions.len()] } else { Vec::new() };
    let constant = |inst: &Inst| inputs.as_ref().is_some_and(|inputs| inputs.reusable(inst));
    let reusable = |inst: &Inst| {
        shared(inst.op)
            || constant(inst)
            || memory.as_ref().is_some_and(|memory| inst.op == OP_CONVERT_U_TO_PTR || memory.read[inst.id as usize])
    };
    let bound = module.bound as usize;
    let mut decorations: HashMap<u32, Vec<Vec<u32>>> = HashMap::new();
    let mut pinned = vec![false; bound];
    for (inst, args) in module.annotations.iter() {
        if !matches!(inst.op, OP_DECORATE | OP_DECORATE_ID) {
            continue;
        }
        if args[1] == DEC_NO_CONTRACTION {
            decorations.entry(args[0]).or_default().push(args[1..].to_vec());
        } else if let Some(p) = pinned.get_mut(args[0] as usize) {
            *p = true;
        }
    }
    let code = &mut module.functions;
    opaque_ids(code, &mut pinned);
    for of in decorations.values_mut() {
        of.sort();
    }

    let mut replace = vec![0u32; bound];
    let mut found = false;
    for (begin, end) in functions(code) {
        let blocks = blocks_of(code, begin, end);
        if blocks.is_empty() || !reuse_inputs && blocks.len() < 2 {
            continue;
        }
        let flow = Flow::new(blocks);
        if let Some(memory) = &memory {
            memory.assign(&flow, &mut versions);
        }
        enum Frame {
            Enter(usize),
            Leave(usize),
        }
        let mut table: HashMap<ExprKey, u32> = HashMap::new();
        let mut undo: Vec<ExprKey> = Vec::new();
        let mut walk = vec![Frame::Enter(0)];
        while let Some(frame) = walk.pop() {
            let b = match frame {
                Frame::Leave(mark) => {
                    for key in undo.drain(mark..) {
                        table.remove(&key);
                    }
                    continue;
                }
                Frame::Enter(b) => b,
            };
            walk.push(Frame::Leave(undo.len()));
            let block = &flow.blocks[b];
            for k in block.start + 1..block.end {
                let inst = &code.insts[k];
                if !reusable(inst) || pinned[inst.id as usize] {
                    continue;
                }
                let mut args = code.args(inst).to_vec();
                let Some(read) = value_operands(inst.op, args.len()) else { continue };
                for i in read {
                    args[i] = resolve(&replace, args[i]);
                }
                if commutes(inst.op) && args.len() == 2 && args[0] > args[1] {
                    args.swap(0, 1);
                }
                let key = ExprKey {
                    op: inst.op,
                    ty: inst.ty,
                    version: if reuse_inputs && !constant(inst) { versions[k] } else { 0 },
                    args,
                    decorations: decorations.get(&inst.id).cloned().unwrap_or_default(),
                };
                if let Some(&existing) = table.get(&key) {
                    replace[inst.id as usize] = existing;
                    found = true;
                } else {
                    table.insert(key.clone(), inst.id);
                    undo.push(key);
                }
            }
            for &child in flow.children[b].iter().rev() {
                walk.push(Frame::Enter(child));
            }
        }
    }
    if !found {
        return;
    }

    let replaced = |id: u32| replace.get(id as usize).is_some_and(|&to| to != 0);
    module.names.retain(|_, inst, args| inst.op != OP_NAME || !replaced(args[0]));
    module.annotations.retain(|_, inst, args| !matches!(inst.op, OP_DECORATE | OP_DECORATE_ID) || !replaced(args[0]));
    code.retain(|_, inst, args| {
        if reusable(inst) && replaced(inst.id) {
            return false;
        }
        if let Some(read) = value_operands(inst.op, args.len()) {
            for i in read {
                args[i] = resolve(&replace, args[i]);
            }
        }
        true
    });
}

#[cfg(test)]
mod tests {
    use super::super::{builder::Builder, flow::instructions};
    use super::*;

    fn count_op(words: &[u32], target_op: u32) -> usize {
        instructions(words)
            .into_iter()
            .filter(|&(_, op, _)| op == target_op)
            .count()
    }

    /// Sibling arms of a selection diamond do not dominate each other; identical pure expressions
    /// in the two arms must remain distinct so SPIR-V dominance stays valid.
    #[test]
    fn sibling_branches_do_not_reuse_each_others_values() {
        let mut b = Builder::new(EXEC_MODEL_GL_COMPUTE, "main");
        b.enable_dominator_cse();
        let u32_ty = b.ty_u32();
        let bool_ty = b.ty_bool();
        let v_a = b.local_var(u32_ty);
        let v_b = b.local_var(u32_ty);
        let out_ptr_ty = b.ty_ptr(SC_PHYSICAL_STORAGE_BUFFER, u32_ty);
        let out_addr = b.const_u64(0x1000);
        let zero = b.const_u32(0);

        let entry = b.alloc_id();
        b.enter_entry_block(entry);
        let out_ptr = b.emit_res(OP_CONVERT_U_TO_PTR, out_ptr_ty, &[out_addr]);
        let a = b.load(u32_ty, v_a);
        let c = b.load(u32_ty, v_b);
        let cond = b.emit_res(OP_I_NOT_EQUAL, bool_ty, &[a, zero]);

        let left = b.alloc_id();
        let right = b.alloc_id();
        let merge = b.alloc_id();
        b.selection_merge(merge);
        b.branch_cond(cond, left, right);

        b.label(left);
        let l_and = b.emit_res(OP_BITWISE_AND, u32_ty, &[a, c]);
        b.store_aligned(out_ptr, l_and, 4);
        b.branch(merge);

        b.label(right);
        let r_and = b.emit_res(OP_BITWISE_AND, u32_ty, &[a, c]);
        b.store_aligned(out_ptr, r_and, 4);
        b.branch(merge);

        b.label(merge);
        b.ret();

        let words = b.finish(entry);
        assert_eq!(
            count_op(&words, OP_BITWISE_AND),
            2,
            "sibling branches do not dominate each other"
        );
    }

    /// Float-to-integer conversions (`OpConvertFToU`/`OpConvertFToS`) and loads are never reused
    /// across dominating blocks.
    #[test]
    fn non_reusable_ops_are_not_deduplicated_across_blocks() {
        let mut b = Builder::new(EXEC_MODEL_GL_COMPUTE, "main");
        b.enable_dominator_cse();
        let f32_ty = b.ty_f32();
        let u32_ty = b.ty_u32();
        let v_f = b.local_var(f32_ty);
        let out_ptr_ty = b.ty_ptr(SC_PHYSICAL_STORAGE_BUFFER, u32_ty);
        let out_addr = b.const_u64(0x2000);

        let entry = b.alloc_id();
        b.enter_entry_block(entry);
        let out_ptr = b.emit_res(OP_CONVERT_U_TO_PTR, out_ptr_ty, &[out_addr]);
        let x = b.load(f32_ty, v_f);
        let c1 = b.emit_res(OP_CONVERT_F_TO_U, u32_ty, &[x]);
        b.store_aligned(out_ptr, c1, 4);
        let next = b.alloc_id();
        b.branch(next);

        b.label(next);
        let c2 = b.emit_res(OP_CONVERT_F_TO_U, u32_ty, &[x]);
        let sum = b.emit_res(OP_I_ADD, u32_ty, &[c1, c2]);
        b.store_aligned(out_ptr, sum, 4);
        b.ret();

        let words = b.finish(entry);
        assert_eq!(count_op(&words, OP_CONVERT_F_TO_U), 2);
    }

    /// A `NoContraction` float op must not be merged with an undecorated float op (or vice versa),
    /// while two identically decorated float ops across dominating blocks do merge.
    #[test]
    fn respects_float_decoration_boundaries() {
        let mut b = Builder::new(EXEC_MODEL_GL_COMPUTE, "main");
        b.enable_dominator_cse();
        let f32_ty = b.ty_f32();
        let v_a = b.local_var(f32_ty);
        let v_b = b.local_var(f32_ty);
        let out_ptr_ty = b.ty_ptr(SC_PHYSICAL_STORAGE_BUFFER, f32_ty);
        let out_addr = b.const_u64(0x3000);

        let entry = b.alloc_id();
        b.enter_entry_block(entry);
        let out_ptr = b.emit_res(OP_CONVERT_U_TO_PTR, out_ptr_ty, &[out_addr]);
        let x = b.load(f32_ty, v_a);
        let y = b.load(f32_ty, v_b);
        // `emit_res` decorates OP_F_ADD with NoContraction automatically.
        let s1 = b.emit_res(OP_F_ADD, f32_ty, &[x, y]);
        b.store_aligned(out_ptr, s1, 4);
        let next = b.alloc_id();
        b.branch(next);

        b.label(next);
        let s2 = b.emit_res(OP_F_ADD, f32_ty, &[x, y]);
        let s3 = b.emit_res(OP_F_ADD, f32_ty, &[s1, s2]);
        b.store_aligned(out_ptr, s3, 4);
        b.ret();

        let words = b.finish(entry);
        // s1 and s2 share identical NoContraction decoration -> collapsed to 1, plus s3 = 2 total.
        assert_eq!(count_op(&words, OP_F_ADD), 2);
    }

}
