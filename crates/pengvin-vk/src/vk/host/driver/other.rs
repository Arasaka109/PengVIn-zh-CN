use super::{DriverRules, ShaderRules};
use crate::vk::host::{CompilePolicy, HeadroomRule};

pub(in crate::vk::host) const RULES: DriverRules = DriverRules {
    headroom: HeadroomRule {
        share: 32,
        clamp: None,
    },
    spills_to_system_only_memory: false,
    spills_textures_on_budget: true,
    compile: CompilePolicy {
        shared_compile_gate: false,
        play_concurrency: None,
        precompile_buckets: None,
        precompile_rss_limit: None,
        precompile_heavy_build_bytes: 512 << 20,
        // No RSS checkpoint: a fixed count, nothing charged.
        precompile_heavy_bytes_per_word: 0,
        precompile_heavy_min_bytes: 0,
    },
    probes_f32_flush: false,
    shader: ShaderRules {
        pack_half_not_rtz: true,
        uniform_mesh_outputs: false,
        guarded_lane_shuffle: false,
        widen_rcp_f16: false,
        nvidia_shapes: false,
        compute_ssa: false,
        keeps_nan_payloads: false,
        split_utof: false,
        // Not known to be the card's own `v_log_f32`, so the translation works the logarithm out itself.
        log2: false,
        abs_as_select: false,
    },
};
