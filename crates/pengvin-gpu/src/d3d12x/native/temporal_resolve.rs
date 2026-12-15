use pengvin_shader::{ResourceType, RootType, ShaderOptions, UsedResource};
use sha2::{Digest, Sha256};

// Screen probe temporal resolve with reflective caustics (845c3237).
const TEMPORAL_RESOLVE: [u8; 32] = [
    0x7a, 0x78, 0x4d, 0x90, 0xaa, 0x8c, 0xfd, 0x01, 0x54, 0x5f, 0x1d, 0xc8, 0xa0, 0xaf, 0x08, 0x32,
    0x08, 0xbd, 0x5f, 0x50, 0x70, 0xfc, 0x6b, 0x53, 0x48, 0xbc, 0xfa, 0x29, 0x5c, 0x6c, 0x37, 0x76,
];

const fn cbv(user_data: u8, slot: u8, offset: u32, lower_bound: u32) -> UsedResource {
    UsedResource {
        kind: ResourceType::Cbv,
        root: RootType::Table,
        table_offset_dwords: offset / 4,
        lower_bound,
        stride: 0,
        dwords: 4,
        user_data,
        slot,
    }
}

const CONSTANTS: [UsedResource; 4] = [
    cbv(4, 0, 0xf00, 16),
    cbv(4, 0, 0xf60, 11),
    cbv(5, 1, 0x360, 0),
    cbv(5, 1, 0x380, 3),
];

pub(super) fn matches(code: &[u8], opts: &ShaderOptions) -> bool {
    matches_options(opts) && matches_code(code)
}

pub(super) fn matches_options(opts: &ShaderOptions) -> bool {
    opts.target.native_lanes()
        && opts.target.f2i_sat
        && opts.target.declares_f32_flush()
        && matches_abi(opts)
}

/// The program's own ABI, whatever the target.
pub(super) fn matches_abi(opts: &ShaderOptions) -> bool {
    !opts.wave64
        && opts.vgprs == 64
        && opts.float_mode == 0xc0
        && opts.user_sgpr_count == 6
        && opts.user_sgpr_base == 0
        && opts.lds_bytes == 0
        && opts.scratch_bytes == 0
        && opts.workgroup_size == [8, 4, 1]
        && opts.compute_rsrc2 == 0x98c
        && !opts.vertex_buffer_extents.0
        && opts.table_cbvs.0.as_slice() == CONSTANTS
}

pub(super) fn matches_code(code: &[u8]) -> bool {
    code.len() == 7552 && Sha256::digest(code)[..] == TEMPORAL_RESOLVE
}
