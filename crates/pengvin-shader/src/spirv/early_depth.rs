use std::collections::HashMap;

use crate::ir::Module;
use crate::ir::ops::*;

const OP_COPY_MEMORY: u32 = 63;
const OP_COPY_MEMORY_SIZED: u32 = 64;
const OP_KILL: u32 = 252;
const OP_TERMINATE_INVOCATION: u32 = 4416;
const OP_ATOMIC_LOAD: u32 = 227;
const OP_ATOMIC_FLAG_CLEAR: u32 = 244;
const OP_ATOMIC_F_MIN_EXT: u32 = 5614;
const OP_ATOMIC_F_MAX_EXT: u32 = 5615;
const OP_ATOMIC_F_ADD_EXT: u32 = 6035;

const EXEC_MODE_DEPTH_UNCHANGED: u32 = 13;
const EXEC_MODE_POST_DEPTH_COVERAGE: u32 = 4446;
const EXEC_MODE_EARLY_AND_LATE_FRAGMENT_TESTS_AMD: u32 = 5017;
const EXEC_MODE_STENCIL_REF_UNCHANGED_FRONT_AMD: u32 = 5079;
const EXEC_MODE_STENCIL_REF_GREATER_FRONT_AMD: u32 = 5080;
const EXEC_MODE_STENCIL_REF_LESS_FRONT_AMD: u32 = 5081;
const EXEC_MODE_STENCIL_REF_UNCHANGED_BACK_AMD: u32 = 5082;
const EXEC_MODE_STENCIL_REF_GREATER_BACK_AMD: u32 = 5083;
const EXEC_MODE_STENCIL_REF_LESS_BACK_AMD: u32 = 5084;

/// Adds `OpExecutionMode EarlyFragmentTests` to a post-optimization fragment module when
/// no remaining instruction, output builtin, or execution mode can observe late depth testing.
///
/// Returns `true` if `EXEC_MODE_EARLY_FRAGMENT_TESTS` was appended.
pub(crate) fn recover_early_fragment_tests(module: &mut Module) -> bool {
    if module.model != EXEC_MODEL_FRAGMENT {
        return false;
    }

    for (inst, args) in module.modes.iter() {
        if inst.op != OP_EXECUTION_MODE || args.len() < 2 {
            continue;
        }
        let mode = args[1];
        if mode == EXEC_MODE_EARLY_FRAGMENT_TESTS || conflicts_with_early_depth(mode) {
            return false;
        }
    }

    let mut ptr_sc = HashMap::new();
    let mut id_type = HashMap::new();
    for (inst, args) in module.decls.iter() {
        if inst.op == OP_TYPE_POINTER && !args.is_empty() {
            ptr_sc.insert(inst.id, args[0]);
        }
        if inst.id != 0 && inst.ty != 0 {
            id_type.insert(inst.id, inst.ty);
        }
    }
    for (inst, _) in module.functions.iter() {
        if inst.id != 0 && inst.ty != 0 {
            id_type.insert(inst.id, inst.ty);
        }
    }

    for (inst, args) in module.annotations.iter() {
        if inst.op == OP_DECORATE && args.len() >= 3 && args[1] == DEC_BUILTIN {
            let builtin = args[2];
            if matches!(builtin, BUILTIN_FRAG_DEPTH | BUILTIN_FRAG_STENCIL_REF_EXT | BUILTIN_SAMPLE_MASK) {
                let sc = id_type.get(&args[0]).and_then(|ty| ptr_sc.get(ty)).copied();
                if sc != Some(SC_INPUT) {
                    return false;
                }
            }
        }
    }

    for (inst, args) in module.functions.iter() {
        match inst.op {
            OP_KILL
            | OP_TERMINATE_INVOCATION
            | OP_DEMOTE_TO_HELPER_INVOCATION
            | OP_IMAGE_WRITE
            | OP_COPY_MEMORY
            | OP_COPY_MEMORY_SIZED
            | OP_ATOMIC_LOAD..=OP_ATOMIC_FLAG_CLEAR
            | OP_ATOMIC_F_MIN_EXT
            | OP_ATOMIC_F_MAX_EXT
            | OP_ATOMIC_F_ADD_EXT
            | OP_UAV_STORE
            | OP_UAV_ATOMIC
            | OP_BUFFER_STORE
            | OP_BUFFER_ATOMIC
            | OP_EXT_INST => return false,
            OP_STORE => {
                let Some(&ptr) = args.first() else { return false };
                let sc = id_type.get(&ptr).and_then(|ty| ptr_sc.get(ty)).copied();
                if !matches!(sc, Some(SC_FUNCTION | SC_PRIVATE | SC_OUTPUT)) {
                    return false;
                }
            }
            _ => {}
        }
    }

    module.modes.push(OP_EXECUTION_MODE, 0, 0, &[module.entry, EXEC_MODE_EARLY_FRAGMENT_TESTS]);
    true
}

fn conflicts_with_early_depth(mode: u32) -> bool {
    matches!(
        mode,
        EXEC_MODE_DEPTH_REPLACING
            | EXEC_MODE_DEPTH_GREATER
            | EXEC_MODE_DEPTH_LESS
            | EXEC_MODE_DEPTH_UNCHANGED
            | EXEC_MODE_STENCIL_REF_REPLACING_EXT
            | EXEC_MODE_STENCIL_REF_UNCHANGED_FRONT_AMD
            | EXEC_MODE_STENCIL_REF_GREATER_FRONT_AMD
            | EXEC_MODE_STENCIL_REF_LESS_FRONT_AMD
            | EXEC_MODE_STENCIL_REF_UNCHANGED_BACK_AMD
            | EXEC_MODE_STENCIL_REF_GREATER_BACK_AMD
            | EXEC_MODE_STENCIL_REF_LESS_BACK_AMD
            | EXEC_MODE_POST_DEPTH_COVERAGE
            | EXEC_MODE_EARLY_AND_LATE_FRAGMENT_TESTS_AMD
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::builder::Builder;

    fn base_fragment() -> (Builder, u32, u32, u32) {
        let mut b = Builder::new(EXEC_MODEL_FRAGMENT, "main");
        b.add_execution_mode(EXEC_MODE_ORIGIN_UPPER_LEFT, &[]);
        let f32_ty = b.ty_f32();
        let u32_ty = b.ty_u32();
        let out_ptr = b.ty_ptr(SC_OUTPUT, f32_ty);
        let out = b.global_var(out_ptr, SC_OUTPUT);
        b.add_interface_var(out);
        let one = b.const_f32(1.0);
        b.store(out, one);
        (b, f32_ty, u32_ty, out)
    }

    fn build_module(mut b: Builder) -> Module {
        let entry = b.alloc_id();
        b.ret();
        b.build(entry, None)
    }

    fn has_early_depth(module: &Module) -> bool {
        module.modes.iter().any(|(inst, args)| {
            inst.op == OP_EXECUTION_MODE && args.get(1) == Some(&EXEC_MODE_EARLY_FRAGMENT_TESTS)
        })
    }

    #[test]
    fn recovery_respects_stage_modes_and_builtins() {
        enum Case {
            SafeFragment,
            AlreadyEarly,
            ComputeStage,
            DepthReplacing,
            StencilReplacing,
            DepthGreater,
            DepthLess,
            DepthUnchanged,
            PostDepthCoverage,
            EarlyAndLateAmd,
            FragDepthOutput,
            FragStencilOutput,
            SampleMaskOutput,
            SampleMaskInput,
        }

        let cases = [
            ("safe_fragment", Case::SafeFragment, true),
            ("already_early", Case::AlreadyEarly, false),
            ("compute_stage", Case::ComputeStage, false),
            ("depth_replacing", Case::DepthReplacing, false),
            ("stencil_replacing", Case::StencilReplacing, false),
            ("depth_greater", Case::DepthGreater, false),
            ("depth_less", Case::DepthLess, false),
            ("depth_unchanged", Case::DepthUnchanged, false),
            ("post_depth_coverage", Case::PostDepthCoverage, false),
            ("early_and_late_amd", Case::EarlyAndLateAmd, false),
            ("frag_depth_output", Case::FragDepthOutput, false),
            ("frag_stencil_output", Case::FragStencilOutput, false),
            ("sample_mask_output", Case::SampleMaskOutput, false),
            ("sample_mask_input", Case::SampleMaskInput, true),
        ];

        for (name, case, want) in cases {
            let mut m = match case {
                Case::SafeFragment => build_module(base_fragment().0),
                Case::AlreadyEarly => {
                    let (mut b, _, _, _) = base_fragment();
                    b.add_execution_mode(EXEC_MODE_EARLY_FRAGMENT_TESTS, &[]);
                    build_module(b)
                }
                Case::ComputeStage => {
                    let mut b = Builder::new(EXEC_MODEL_GL_COMPUTE, "main");
                    b.add_execution_mode(EXEC_MODE_LOCAL_SIZE, &[1, 1, 1]);
                    build_module(b)
                }
                Case::DepthReplacing => {
                    let (mut b, _, _, _) = base_fragment();
                    b.add_execution_mode(EXEC_MODE_DEPTH_REPLACING, &[]);
                    build_module(b)
                }
                Case::StencilReplacing => {
                    let (mut b, _, _, _) = base_fragment();
                    b.add_execution_mode(EXEC_MODE_STENCIL_REF_REPLACING_EXT, &[]);
                    build_module(b)
                }
                Case::DepthGreater => {
                    let (mut b, _, _, _) = base_fragment();
                    b.add_execution_mode(EXEC_MODE_DEPTH_GREATER, &[]);
                    build_module(b)
                }
                Case::DepthLess => {
                    let (mut b, _, _, _) = base_fragment();
                    b.add_execution_mode(EXEC_MODE_DEPTH_LESS, &[]);
                    build_module(b)
                }
                Case::DepthUnchanged => {
                    let (mut b, _, _, _) = base_fragment();
                    b.add_execution_mode(EXEC_MODE_DEPTH_UNCHANGED, &[]);
                    build_module(b)
                }
                Case::PostDepthCoverage => {
                    let (mut b, _, _, _) = base_fragment();
                    b.add_execution_mode(EXEC_MODE_POST_DEPTH_COVERAGE, &[]);
                    build_module(b)
                }
                Case::EarlyAndLateAmd => {
                    let (mut b, _, _, _) = base_fragment();
                    b.add_execution_mode(EXEC_MODE_EARLY_AND_LATE_FRAGMENT_TESTS_AMD, &[]);
                    build_module(b)
                }
                Case::FragDepthOutput => {
                    let (mut b, f32_ty, _, _) = base_fragment();
                    let ptr = b.ty_ptr(SC_OUTPUT, f32_ty);
                    let v = b.global_var(ptr, SC_OUTPUT);
                    b.decorate(v, DEC_BUILTIN, &[BUILTIN_FRAG_DEPTH]);
                    build_module(b)
                }
                Case::FragStencilOutput => {
                    let (mut b, _, u32_ty, _) = base_fragment();
                    let ptr = b.ty_ptr(SC_OUTPUT, u32_ty);
                    let v = b.global_var(ptr, SC_OUTPUT);
                    b.decorate(v, DEC_BUILTIN, &[BUILTIN_FRAG_STENCIL_REF_EXT]);
                    build_module(b)
                }
                Case::SampleMaskOutput => {
                    let (mut b, _, u32_ty, _) = base_fragment();
                    let ptr = b.ty_ptr(SC_OUTPUT, u32_ty);
                    let v = b.global_var(ptr, SC_OUTPUT);
                    b.decorate(v, DEC_BUILTIN, &[BUILTIN_SAMPLE_MASK]);
                    build_module(b)
                }
                Case::SampleMaskInput => {
                    let (mut b, _, u32_ty, _) = base_fragment();
                    let ptr = b.ty_ptr(SC_INPUT, u32_ty);
                    let v = b.global_var(ptr, SC_INPUT);
                    b.decorate(v, DEC_BUILTIN, &[BUILTIN_SAMPLE_MASK]);
                    build_module(b)
                }
            };

            let got = recover_early_fragment_tests(&mut m);
            assert_eq!(got, want, "case {name}");
            if want {
                assert!(has_early_depth(&m), "case {name} missing EarlyFragmentTests");
            }
        }
    }

    #[test]
    fn recovery_rejects_side_effecting_and_discard_ops() {
        enum OpCase {
            Kill,
            Terminate,
            Demote,
            ImageWrite,
            CopyMemory,
            CopyMemorySized,
            AtomicIAdd,
            AtomicFAddExt,
            RawDescUavStore,
            RawDescUavAtomic,
            RawDescBufferStore,
            RawDescBufferAtomic,
            UnknownExtInst,
            StorageBufferStore,
            WorkgroupStore,
            PrivateStore,
            FunctionStore,
            RawDescBufferLoad,
        }

        let cases = [
            ("kill", OpCase::Kill, false),
            ("terminate", OpCase::Terminate, false),
            ("demote", OpCase::Demote, false),
            ("image_write", OpCase::ImageWrite, false),
            ("copy_memory", OpCase::CopyMemory, false),
            ("copy_memory_sized", OpCase::CopyMemorySized, false),
            ("atomic_iadd", OpCase::AtomicIAdd, false),
            ("atomic_fadd_ext", OpCase::AtomicFAddExt, false),
            ("raw_desc_uav_store", OpCase::RawDescUavStore, false),
            ("raw_desc_uav_atomic", OpCase::RawDescUavAtomic, false),
            ("raw_desc_buffer_store", OpCase::RawDescBufferStore, false),
            ("raw_desc_buffer_atomic", OpCase::RawDescBufferAtomic, false),
            ("unknown_ext_inst", OpCase::UnknownExtInst, false),
            ("storage_buffer_store", OpCase::StorageBufferStore, false),
            ("workgroup_store", OpCase::WorkgroupStore, false),
            ("private_store", OpCase::PrivateStore, true),
            ("function_store", OpCase::FunctionStore, true),
            ("raw_desc_buffer_load", OpCase::RawDescBufferLoad, true),
        ];

        for (name, case, want) in cases {
            let (b, _, u32_ty, _) = base_fragment();
            let mut m = build_module(b);
            let id = m.fresh();
            match case {
                OpCase::Kill => m.functions.push(OP_KILL, 0, 0, &[]),
                OpCase::Terminate => m.functions.push(OP_TERMINATE_INVOCATION, 0, 0, &[]),
                OpCase::Demote => m.functions.push(OP_DEMOTE_TO_HELPER_INVOCATION, 0, 0, &[]),
                OpCase::ImageWrite => m.functions.push(OP_IMAGE_WRITE, 0, 0, &[1, 2, 3]),
                OpCase::CopyMemory => m.functions.push(OP_COPY_MEMORY, 0, 0, &[1, 2]),
                OpCase::CopyMemorySized => m.functions.push(OP_COPY_MEMORY_SIZED, 0, 0, &[1, 2, 3]),
                OpCase::AtomicIAdd => m.functions.push(OP_ATOMIC_I_ADD, u32_ty, id, &[1, 2, 3, 4]),
                OpCase::AtomicFAddExt => m.functions.push(OP_ATOMIC_F_ADD_EXT, u32_ty, id, &[1, 2, 3, 4]),
                OpCase::RawDescUavStore => m.functions.push(OP_UAV_STORE, 0, 0, &[0, 1, 2, 3]),
                OpCase::RawDescUavAtomic => m.functions.push(OP_UAV_ATOMIC, u32_ty, id, &[0, 1, 2, 3]),
                OpCase::RawDescBufferStore => m.functions.push(OP_BUFFER_STORE, 0, 0, &[0, 0, 1, 2, 3, 4, 5]),
                OpCase::RawDescBufferAtomic => m.functions.push(OP_BUFFER_ATOMIC, u32_ty, id, &[0, 0, 1, 2, 3, 4, 5]),
                OpCase::UnknownExtInst => m.functions.push(OP_EXT_INST, u32_ty, id, &[99, 1]),
                OpCase::StorageBufferStore => {
                    let ty = id;
                    let var = m.fresh();
                    m.decls.push(OP_TYPE_POINTER, 0, ty, &[SC_STORAGE_BUFFER, u32_ty]);
                    m.decls.push(OP_VARIABLE, ty, var, &[SC_STORAGE_BUFFER]);
                    m.functions.push(OP_STORE, 0, 0, &[var, 1]);
                }
                OpCase::WorkgroupStore => {
                    let ty = id;
                    let var = m.fresh();
                    m.decls.push(OP_TYPE_POINTER, 0, ty, &[SC_WORKGROUP, u32_ty]);
                    m.decls.push(OP_VARIABLE, ty, var, &[SC_WORKGROUP]);
                    m.functions.push(OP_STORE, 0, 0, &[var, 1]);
                }
                OpCase::PrivateStore => {
                    let ty = id;
                    let var = m.fresh();
                    m.decls.push(OP_TYPE_POINTER, 0, ty, &[SC_PRIVATE, u32_ty]);
                    m.decls.push(OP_VARIABLE, ty, var, &[SC_PRIVATE]);
                    m.functions.push(OP_STORE, 0, 0, &[var, 1]);
                }
                OpCase::FunctionStore => {
                    let ty = id;
                    let var = m.fresh();
                    m.decls.push(OP_TYPE_POINTER, 0, ty, &[SC_FUNCTION, u32_ty]);
                    m.functions.push(OP_VARIABLE, ty, var, &[SC_FUNCTION]);
                    m.functions.push(OP_STORE, 0, 0, &[var, 1]);
                }
                OpCase::RawDescBufferLoad => {
                    m.functions.push(OP_BUFFER_LOAD, u32_ty, id, &[0, 0, 1, 2, 3, 4]);
                }
            }

            let got = recover_early_fragment_tests(&mut m);
            assert_eq!(got, want, "case {name}");
            assert_eq!(has_early_depth(&m), want, "case {name} mode presence");
        }
    }
}
