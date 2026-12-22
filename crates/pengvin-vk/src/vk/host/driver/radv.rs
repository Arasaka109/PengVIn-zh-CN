use super::{DriverRules, ShaderRules};
use crate::vk::host::{CompilePolicy, HeadroomRule};

pub(super) const RULES: DriverRules = DriverRules {
    headroom: HeadroomRule {
        share: 32,
        clamp: None,
    },
    spills_to_system_only_memory: false,
    spills_textures_on_budget: false,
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
        pack_half_not_rtz: false,
        uniform_mesh_outputs: false,
        guarded_lane_shuffle: false,
        widen_rcp_f16: false,
        nvidia_shapes: false,
        compute_ssa: false,
        // RADV's conversions are the card's own and keep a NaN's sign and payload.
        keeps_nan_payloads: true,
        split_utof: false,
        // RADV's compiler makes GLSL `Log2` the card's own `v_log_f32`.
        log2: true,
        abs_as_select: false,
    },
};
