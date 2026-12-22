use super::{CompilePolicy, HeadroomRule};
use crate::vk::ffi::{VK_DRIVER_ID_MESA_NVK, VK_DRIVER_ID_MESA_RADV, VK_DRIVER_ID_NVIDIA_PROPRIETARY};

pub(super) mod nvidia;
mod nvk;
pub(super) mod other;
mod radv;

#[derive(Clone, Copy)]
enum Driver {
    Radv,
    Nvidia,
    Nvk,
    Other,
}

impl Driver {
    const fn of(driver_id: u32) -> Self {
        match driver_id {
            VK_DRIVER_ID_MESA_RADV => Self::Radv,
            VK_DRIVER_ID_NVIDIA_PROPRIETARY => Self::Nvidia,
            VK_DRIVER_ID_MESA_NVK => Self::Nvk,
            _ => Self::Other,
        }
    }
}

/// The choices each driver answers in its own file, always in full: `..` would hide a missing answer.
pub(super) struct DriverRules {
    pub headroom: HeadroomRule,
    pub spills_to_system_only_memory: bool,
    pub spills_textures_on_budget: bool,
    pub compile: CompilePolicy,
    /// Measure whether 32-bit denormals are flushed when the driver reports neither mode.
    pub probes_f32_flush: bool,
    pub shader: ShaderRules,
}

/// The part of `ShaderFacts` that no Vulkan property reports.
pub(super) struct ShaderRules {
    pub pack_half_not_rtz: bool,
    pub uniform_mesh_outputs: bool,
    pub guarded_lane_shuffle: bool,
    pub widen_rcp_f16: bool,
    pub nvidia_shapes: bool,
    pub compute_ssa: bool,
    pub keeps_nan_payloads: bool,
    pub split_utof: bool,
    pub log2: bool,
    pub abs_as_select: bool,
}

pub(super) const fn rules(driver_id: u32) -> &'static DriverRules {
    match Driver::of(driver_id) {
        Driver::Radv => &radv::RULES,
        Driver::Nvidia => &nvidia::RULES,
        Driver::Nvk => &nvk::RULES,
        Driver::Other => &other::RULES,
    }
}
