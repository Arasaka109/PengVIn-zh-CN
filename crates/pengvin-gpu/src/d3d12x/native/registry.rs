#[allow(unused_macros)]
macro_rules! variants {
    (Mesh, $emit:ident, $($shader:tt)*) => {
        $emit! {
            $($shader)*;
            ("", [], None, Plain) => [("", Some(true), ".validation")],
        }
    };
    (Pixel, $emit:ident, $($shader:tt)*) => {
        variants!(Mesh, $emit, $($shader)*)
    };
    (Pixel(Quad, F32), $emit:ident, $($shader:tt)*) => {
        $emit! {
            $($shader)*;
            ("", [], None, Plain) => [("", Some(true), ".validation")],
            (".quad", ["-DPENGVIN_QUAD_MASK"], None, QuadMask) => [("", Some(true), ".validation")],
        }
    };
    (Mesh(Grid, F32), $emit:ident, $($shader:tt)*) => {
        $emit! {
            $($shader)*;
            (".rows", [], None, MeshRows) => [("", None)],
        }
    };
    (Compute(Raw, Integer), $emit:ident, $($shader:tt)*) => {
        $emit! {
            $($shader)*;
            (".identity.native", ["-DPENGVIN_GFX12"], Some(Wave64::Native), Plain) => [("", None, ".validation")],
        }
    };
    (Compute(Native, Integer), $emit:ident, $($shader:tt)*) => {
        $emit! {
            $($shader)*;
            (".identity.native", [], Some(Wave64::Native), Plain) => [("", None, ".validation")],
        }
    };
    (Compute(Raw, F32), $emit:ident, $($shader:tt)*) => {
        $emit! {
            $($shader)*;
            (".identity", [], None, Plain) => [
                ("", Some(false), ".validation"),
                (".ftz", Some(true), ".validation")
            ],
        }
    };
}

shaders! {
    cascade("cascade.mesh", ["-g0"]) {
        stage: Mesh(Grid, F32),
        matches: cascade::matches,
        architectures: &[Architecture::Rdna2, Architecture::Rdna4],
        lds_dwords: 0,
        uses_raw_desc: false,
    }
    vehicle("vehicle.mesh", []) {
        stage: Mesh,
        matches: vehicle::matches,
        architectures: &[Architecture::Rdna4],
        lds_dwords: 0,
        uses_raw_desc: true,
    }
    vehicle_skin4("vehicle.mesh", ["-DPENGVIN_SKIN4"]) {
        stage: Mesh,
        matches: vehicle_skin4_gfx103::matches,
        architectures: &[Architecture::Rdna4],
        lds_dwords: 0,
        uses_raw_desc: true,
    }
    vehicle_nodeform("vehicle.mesh", ["-DPENGVIN_NO_DEFORM"]) {
        stage: Mesh,
        matches: vehicle_nodeform_gfx103::matches,
        architectures: &[Architecture::Rdna4],
        lds_dwords: 0,
        uses_raw_desc: true,
    }
    vehicle_gfx103("vehicle.mesh", ["-DPENGVIN_GFX103"]) {
        stage: Mesh,
        matches: vehicle::matches,
        architectures: &[Architecture::Rdna2],
        lds_dwords: 0,
        uses_raw_desc: true,
        automatic: true,
    }
    vehicle_skin4_gfx103("vehicle.mesh", ["-DPENGVIN_GFX103", "-DPENGVIN_SKIN4"]) {
        stage: Mesh,
        matches: vehicle_skin4_gfx103::matches,
        architectures: &[Architecture::Rdna2],
        lds_dwords: 0,
        uses_raw_desc: true,
        automatic: true,
    }
    vehicle_nodeform_gfx103("vehicle.mesh", ["-DPENGVIN_GFX103", "-DPENGVIN_NO_DEFORM"]) {
        stage: Mesh,
        matches: vehicle_nodeform_gfx103::matches,
        architectures: &[Architecture::Rdna2],
        lds_dwords: 0,
        uses_raw_desc: true,
        automatic: true,
    }
    vehicle_pixel("vehicle.frag", []) {
        stage: Pixel,
        matches: vehicle_pixel::matches,
        architectures: &[Architecture::Rdna2],
        lds_dwords: 0,
        uses_raw_desc: true,
        automatic: true,
    }
    vehicle_nodeform_pixel("vehicle.frag", ["-DPENGVIN_NO_DEFORM"]) {
        stage: Pixel,
        matches: vehicle_nodeform_pixel::matches,
        architectures: &[Architecture::Rdna2],
        lds_dwords: 0,
        uses_raw_desc: true,
        automatic: true,
    }
    vehicle_pixel_gfx12("vehicle.frag", ["-DPENGVIN_GFX12"]) {
        stage: Pixel(Quad, F32),
        matches: vehicle_pixel::matches,
        architectures: &[Architecture::Rdna4],
        lds_dwords: 0,
        uses_raw_desc: true,
    }
    vehicle_nodeform_pixel_gfx12("vehicle.frag", ["-DPENGVIN_GFX12", "-DPENGVIN_NO_DEFORM"]) {
        stage: Pixel(Quad, F32),
        matches: vehicle_nodeform_pixel::matches,
        architectures: &[Architecture::Rdna4],
        lds_dwords: 0,
        uses_raw_desc: true,
    }

    cloud_density_gfx103("cloud_density.comp", ["-DPENGVIN_GFX103"]) {
        stage: Compute(Raw, F32),
        matches: compute::CLOUDS,
        architectures: &[Architecture::Rdna2],
        lds_dwords: 0,
        uses_raw_desc: true,
        automatic: true,
    }

    cloud_density("cloud_density.comp", []) {
        stage: Compute(Raw, F32),
        matches: compute::CLOUDS,
        architectures: &[Architecture::Rdna4],
        lds_dwords: 0,
        uses_raw_desc: true,
        automatic: true,
    }

    cloud_density_gfx11("cloud_density.comp", ["-DPENGVIN_GFX11"]) {
        stage: Compute(Raw, F32),
        matches: compute::CLOUDS,
        architectures: &[Architecture::Rdna3],
        lds_dwords: 0,
        uses_raw_desc: true,
        automatic: true,
    }

    // Selected on no card: the ray_bin_offsets replay times the parallel kernel against it.
    ray_bin_offsets("ray_bin_offsets.comp", []) {
        stage: Compute(Raw, Integer),
        matches: ray_bin_offsets::matches,
        architectures: &[],
        lds_dwords: 0,
        uses_raw_desc: true,
        automatic: true,
    }
    ray_bin_offsets_gfx12("ray_bin_offsets.comp", ["-DPARALLEL_TILES"]) {
        stage: Compute(Raw, Integer),
        matches: ray_bin_offsets::matches,
        architectures: &[Architecture::Rdna3, Architecture::Rdna4],
        workgroup_size: [512, 1, 1],
        lds_dwords: 2 * 8 * 64 + 2 * 8,
        uses_raw_desc: true,
        automatic: true,
    }
    ray_bin_offsets_gfx103("ray_bin_offsets.comp", ["-DPENGVIN_GFX103", "-DPARALLEL_TILES"]) {
        stage: Compute(Native, Integer),
        matches: ray_bin_offsets::matches,
        architectures: &[Architecture::Rdna2],
        workgroup_size: [512, 1, 1],
        lds_dwords: 2 * 8 * 64 + 2 * 8,
        uses_raw_desc: true,
        automatic: true,
    }

    radix_scatter("radix_scatter.comp", ["-DAHEAD=16"]) {
        stage: Compute(Raw, F32),
        matches: radix_scatter::matches,
        architectures: &[Architecture::Rdna3, Architecture::Rdna4],
        lds_dwords: 264,
        uses_raw_desc: true,
        automatic: true,
    }

    radix_scatter_gfx103("radix_scatter.comp", ["-DTYPED_BUFFER_GFX103", "-DAHEAD=16"]) {
        stage: Compute(Raw, F32),
        matches: radix_scatter::matches,
        architectures: &[Architecture::Rdna2],
        lds_dwords: 264,
        uses_raw_desc: true,
        automatic: true,
    }

    s13("s13.comp", []) {
        stage: Compute(Raw, F32),
        matches: s13::matches,
        architectures: &[Architecture::Rdna4],
        lds_dwords: 0,
        uses_raw_desc: true,
    }

    s13_gfx103("s13.comp", ["-DPENGVIN_GFX103"]) {
        stage: Compute(Raw, F32),
        matches: s13::matches,
        architectures: &[Architecture::Rdna2],
        lds_dwords: 0,
        uses_raw_desc: true,
    }

    fluid_projection("fluid_projection.comp", []) {
        stage: Compute(Raw, F32),
        matches: fluid_projection::matches,
        architectures: &[Architecture::Rdna2, Architecture::Rdna3, Architecture::Rdna4],
        lds_dwords: 216,
        uses_raw_desc: true,
    }

    temporal_resolve_fast("temporal_resolve.comp", ["-DTEMPORAL_FAST"]) {
        stage: Compute(Raw, F32),
        matches: compute::TEMPORAL_FAST,
        architectures: &[Architecture::Rdna4],
        lds_dwords: 0,
        uses_raw_desc: true,
        automatic: true,
    }

    temporal_resolve_fast_gfx103("temporal_resolve.comp", ["-DPENGVIN_GFX103", "-DTEMPORAL_FAST"]) {
        stage: Compute(Raw, F32),
        matches: compute::TEMPORAL_FAST,
        architectures: &[Architecture::Rdna2],
        lds_dwords: 0,
        uses_raw_desc: true,
        automatic: true,
    }

    temporal_resolve_fast_gfx11("temporal_resolve.comp", ["-DPENGVIN_GFX11", "-DTEMPORAL_FAST"]) {
        stage: Compute(Raw, F32),
        matches: compute::TEMPORAL_FAST,
        architectures: &[Architecture::Rdna3],
        lds_dwords: 0,
        uses_raw_desc: true,
        automatic: true,
    }

    temporal_resolve("temporal_resolve.comp", []) {
        stage: Compute(Raw, F32),
        matches: compute::TEMPORAL,
        architectures: &[Architecture::Rdna4],
        lds_dwords: 0,
        uses_raw_desc: true,
        automatic: true,
    }

    temporal_resolve_gfx103("temporal_resolve.comp", ["-DPENGVIN_GFX103"]) {
        stage: Compute(Raw, F32),
        matches: compute::TEMPORAL,
        architectures: &[Architecture::Rdna2],
        lds_dwords: 0,
        uses_raw_desc: true,
        automatic: true,
    }

    temporal_resolve_gfx11("temporal_resolve.comp", ["-DPENGVIN_GFX11"]) {
        stage: Compute(Raw, F32),
        matches: compute::TEMPORAL,
        architectures: &[Architecture::Rdna3],
        lds_dwords: 0,
        uses_raw_desc: true,
    }

    ped_skinning_gfx103("ped_skinning.comp", ["-DPED_GFX103"]) {
        stage: Compute(Raw, F32),
        matches: compute::SKINNING,
        architectures: &[Architecture::Rdna2],
        lds_dwords: 0,
        uses_raw_desc: true,
    }

    ped_skinning_gfx11("ped_skinning.comp", ["-DPED_NATIVE_RAW"]) {
        stage: Compute(Raw, F32),
        matches: compute::SKINNING,
        architectures: &[Architecture::Rdna3],
        lds_dwords: 0,
        uses_raw_desc: true,
    }

    ped_skinning_gfx12("ped_skinning.comp", ["-DPED_GFX12"]) {
        stage: Compute(Raw, F32),
        matches: compute::SKINNING,
        architectures: &[Architecture::Rdna4],
        lds_dwords: 0,
        uses_raw_desc: true,
    }

    probe_shadow_gfx103("probe_shadow.comp", []) {
        stage: Compute(Raw, F32),
        matches: compute::PROBE_SHADOW,
        architectures: &[Architecture::Rdna2],
        lds_dwords: 0,
        uses_raw_desc: true,
        automatic: true,
    }

    screen_probes_fast_gfx103("screen_probes.comp", ["-DSCREEN_PROBES_FAST"]) {
        stage: Compute(Raw, F32),
        matches: compute::SCREEN_PROBES_FAST,
        architectures: &[Architecture::Rdna2],
        lds_dwords: 0,
        uses_raw_desc: true,
        automatic: true,
    }

    screen_probes_gfx103("screen_probes.comp", []) {
        stage: Compute(Raw, F32),
        matches: compute::SCREEN_PROBES,
        architectures: &[Architecture::Rdna2],
        lds_dwords: 0,
        uses_raw_desc: true,
        automatic: true,
    }

    probe_gather_primary_fast_gfx103("probe_gather.comp", ["-DPRIMARY", "-DPROBE_GATHER_FAST"]) {
        stage: Compute(Raw, F32),
        matches: compute::PROBE_GATHER_PRIMARY_FAST,
        architectures: &[Architecture::Rdna2],
        lds_dwords: 0,
        uses_raw_desc: true,
        automatic: true,
    }

    probe_gather_cache_fast_gfx103("probe_gather.comp", ["-DPROBE_GATHER_FAST"]) {
        stage: Compute(Raw, F32),
        matches: compute::PROBE_GATHER_CACHE_FAST,
        architectures: &[Architecture::Rdna2],
        lds_dwords: 0,
        uses_raw_desc: true,
        automatic: true,
    }

    ray_binning_fast_gfx103("ray_binning.comp", ["-DRAY_BINNING_FAST"]) {
        stage: Compute(Raw, F32),
        matches: compute::RAY_BINNING_FAST,
        architectures: &[Architecture::Rdna2],
        lds_dwords: 0,
        uses_raw_desc: true,
        automatic: true,
    }

    ray_binning_fast_gfx11("ray_binning.comp", ["-DRAY_BINNING_GFX11", "-DRAY_BINNING_FAST"]) {
        stage: Compute(Raw, F32),
        matches: compute::RAY_BINNING_FAST,
        architectures: &[Architecture::Rdna3],
        lds_dwords: 0,
        uses_raw_desc: true,
        automatic: true,
    }

    ray_binning_fast_gfx12("ray_binning.comp", ["-DRAY_BINNING_GFX12", "-DRAY_BINNING_FAST"]) {
        stage: Compute(Raw, F32),
        matches: compute::RAY_BINNING_FAST,
        architectures: &[Architecture::Rdna4],
        lds_dwords: 0,
        uses_raw_desc: true,
        automatic: true,
    }

    ray_binning_gfx103("ray_binning.comp", []) {
        stage: Compute(Raw, F32),
        matches: compute::RAY_BINNING,
        architectures: &[Architecture::Rdna2],
        lds_dwords: 0,
        uses_raw_desc: true,
        automatic: true,
    }

    ray_binning_gfx11("ray_binning.comp", ["-DRAY_BINNING_GFX11"]) {
        stage: Compute(Raw, F32),
        matches: compute::RAY_BINNING,
        architectures: &[Architecture::Rdna3],
        lds_dwords: 0,
        uses_raw_desc: true,
    }

    ray_binning_gfx12("ray_binning.comp", ["-DRAY_BINNING_GFX12"]) {
        stage: Compute(Raw, F32),
        matches: compute::RAY_BINNING,
        architectures: &[Architecture::Rdna4],
        lds_dwords: 0,
        uses_raw_desc: true,
    }

    rigid_skinning_velocity_gfx103("rigid_skinning_velocity.comp", ["-DPENGVIN_GFX103"]) {
        stage: Compute(Raw, F32),
        matches: compute::RIGID,
        architectures: &[Architecture::Rdna2],
        lds_dwords: 0,
        uses_raw_desc: true,
    }

    rigid_skinning_velocity_gfx11("rigid_skinning_velocity.comp", ["-DPENGVIN_GFX11"]) {
        stage: Compute(Raw, F32),
        matches: compute::RIGID,
        architectures: &[Architecture::Rdna3],
        lds_dwords: 0,
        uses_raw_desc: true,
    }

    rigid_skinning_velocity_gfx12("rigid_skinning_velocity.comp", ["-DPENGVIN_GFX12"]) {
        stage: Compute(Raw, F32),
        matches: compute::RIGID,
        architectures: &[Architecture::Rdna4],
        lds_dwords: 0,
        uses_raw_desc: true,
    }

    terrain_material("terrain_material.frag", []) {
        stage: Pixel(Quad, F32),
        matches: terrain_material::matches,
        architectures: &[Architecture::Rdna3, Architecture::Rdna4],
        lds_dwords: 0,
        uses_raw_desc: true,
        uses_demote: true,
    }

    terrain_material_gfx103("terrain_material.frag", ["-DPENGVIN_GFX103"]) {
        stage: Pixel(Quad, F32),
        matches: terrain_material::matches,
        architectures: &[Architecture::Rdna2],
        lds_dwords: 0,
        uses_raw_desc: true,
        uses_demote: true,
    }

    deferred_textured_alpha_clip_mesh("deferred_textured_alpha_clip.mesh", []) {
        stage: Mesh,
        matches: deferred_textured_alpha_clip_mesh::matches,
        architectures: &[Architecture::Rdna2],
        lds_dwords: 0,
        uses_raw_desc: true,
        explicit: true,
    }

    deferred_textured_alpha_clip_pixel("deferred_textured_alpha_clip.frag", []) {
        stage: Pixel,
        matches: deferred_textured_alpha_clip_pixel::matches,
        architectures: &[Architecture::Rdna2],
        lds_dwords: 0,
        uses_raw_desc: true,
        uses_demote: true,
        explicit: true,
    }

    deferred_textured_alpha_clip_mesh_gfx12("deferred_textured_alpha_clip.mesh", ["-DPENGVIN_GFX12"]) {
        stage: Mesh,
        matches: deferred_textured_alpha_clip_mesh::matches,
        architectures: &[Architecture::Rdna4],
        lds_dwords: 0,
        uses_raw_desc: true,
        explicit: true,
    }

    deferred_textured_alpha_clip_pixel_gfx12("deferred_textured_alpha_clip.frag", ["-DPENGVIN_GFX12"]) {
        stage: Pixel,
        matches: deferred_textured_alpha_clip_pixel::matches,
        architectures: &[Architecture::Rdna4],
        lds_dwords: 0,
        uses_raw_desc: true,
        uses_demote: true,
        explicit: true,
    }

    deferred_textured_terrain_normal_tint_mesh("deferred_textured_terrain_normal_tint.mesh", []) {
        stage: Mesh,
        matches: deferred_textured_terrain_normal_tint_mesh::matches,
        architectures: &[Architecture::Rdna2],
        lds_dwords: 0,
        uses_raw_desc: true,
    }

    final_gather_fast_gfx103("final_gather.comp", ["-DPENGVIN_GFX103", "-DFINAL_GATHER_FAST"]) {
        stage: Compute(Raw, F32),
        matches: compute::GATHER_FAST,
        architectures: &[Architecture::Rdna2],
        lds_dwords: 0,
        uses_raw_desc: true,
        automatic: true,
    }

    final_gather_transmission_fast_gfx103("final_gather.comp", ["-DPENGVIN_GFX103", "-DFINAL_GATHER_TRANSMISSION", "-DFINAL_GATHER_FAST"]) {
        stage: Compute(Raw, F32),
        matches: compute::TRANSMISSION_FAST,
        architectures: &[Architecture::Rdna2],
        lds_dwords: 0,
        uses_raw_desc: true,
        automatic: true,
    }

    final_gather_fast_gfx11("final_gather.comp", ["-DPENGVIN_GFX11", "-DFINAL_GATHER_FAST"]) {
        stage: Compute(Raw, F32),
        matches: compute::GATHER_FAST,
        architectures: &[Architecture::Rdna3],
        lds_dwords: 0,
        uses_raw_desc: true,
        automatic: true,
    }

    final_gather_transmission_fast_gfx11("final_gather.comp", ["-DPENGVIN_GFX11", "-DFINAL_GATHER_TRANSMISSION", "-DFINAL_GATHER_FAST"]) {
        stage: Compute(Raw, F32),
        matches: compute::TRANSMISSION_FAST,
        architectures: &[Architecture::Rdna3],
        lds_dwords: 0,
        uses_raw_desc: true,
        automatic: true,
    }

    final_gather_fast_gfx12("final_gather.comp", ["-DPENGVIN_GFX12", "-DFINAL_GATHER_FAST"]) {
        stage: Compute(Raw, F32),
        matches: compute::GATHER_FAST,
        architectures: &[Architecture::Rdna4],
        lds_dwords: 0,
        uses_raw_desc: true,
        automatic: true,
    }

    final_gather_transmission_fast_gfx12("final_gather.comp", ["-DPENGVIN_GFX12", "-DFINAL_GATHER_TRANSMISSION", "-DFINAL_GATHER_FAST"]) {
        stage: Compute(Raw, F32),
        matches: compute::TRANSMISSION_FAST,
        architectures: &[Architecture::Rdna4],
        lds_dwords: 0,
        uses_raw_desc: true,
        automatic: true,
    }

    final_gather_gfx103("final_gather.comp", ["-DPENGVIN_GFX103"]) {
        stage: Compute(Raw, F32),
        matches: compute::GATHER,
        architectures: &[Architecture::Rdna2],
        lds_dwords: 0,
        uses_raw_desc: true,
        automatic: true,
    }

    final_gather_transmission_gfx103("final_gather.comp", ["-DPENGVIN_GFX103", "-DFINAL_GATHER_TRANSMISSION"]) {
        stage: Compute(Raw, F32),
        matches: compute::TRANSMISSION,
        architectures: &[Architecture::Rdna2],
        lds_dwords: 0,
        uses_raw_desc: true,
        automatic: true,
    }

    final_gather_gfx11("final_gather.comp", ["-DPENGVIN_GFX11"]) {
        stage: Compute(Raw, F32),
        matches: compute::GATHER,
        architectures: &[Architecture::Rdna3],
        lds_dwords: 0,
        uses_raw_desc: true,
    }

    final_gather_transmission_gfx11("final_gather.comp", ["-DPENGVIN_GFX11", "-DFINAL_GATHER_TRANSMISSION"]) {
        stage: Compute(Raw, F32),
        matches: compute::TRANSMISSION,
        architectures: &[Architecture::Rdna3],
        lds_dwords: 0,
        uses_raw_desc: true,
    }

    final_gather_regular_gfx12("final_gather.comp", ["-DPENGVIN_GFX12"]) {
        stage: Compute(Raw, F32),
        matches: compute::GATHER,
        architectures: &[Architecture::Rdna4],
        lds_dwords: 0,
        uses_raw_desc: true,
        automatic: true,
    }

    final_gather_gfx12("final_gather.comp", ["-DPENGVIN_GFX12", "-DFINAL_GATHER_TRANSMISSION"]) {
        stage: Compute(Raw, F32),
        matches: compute::TRANSMISSION,
        architectures: &[Architecture::Rdna4],
        lds_dwords: 0,
        uses_raw_desc: true,
        automatic: true,
    }

    irradiance_cache_shade_verify_gfx103("irradiance_cache_shade_verify.comp", []) {
        stage: Compute(Raw, F32),
        matches: compute::SHADE_VERIFY,
        architectures: &[Architecture::Rdna2],
        lds_dwords: 0,
        uses_raw_desc: true,
        automatic: true,
    }

    irradiance_cache_shade_verify_gfx11("irradiance_cache_shade_verify.comp", ["-DPENGVIN_GFX11"]) {
        stage: Compute(Raw, F32),
        matches: compute::SHADE_VERIFY,
        architectures: &[Architecture::Rdna3],
        lds_dwords: 0,
        uses_raw_desc: true,
        automatic: true,
    }

    irradiance_cache_shade_verify_gfx12("irradiance_cache_shade_verify.comp", ["-DPENGVIN_GFX12"]) {
        stage: Compute(Raw, F32),
        matches: compute::SHADE_VERIFY,
        architectures: &[Architecture::Rdna4],
        lds_dwords: 0,
        uses_raw_desc: true,
        automatic: true,
    }

    foliage("foliage.frag", ["-DCAMERA=320u", "-DJITTER=192u"]) {
        stage: Pixel(Quad, F32),
        matches: foliage::matches,
        architectures: &[Architecture::Rdna3, Architecture::Rdna4],
        lds_dwords: 0,
        uses_raw_desc: true,
        uses_demote: true,
    }

    foliage_gfx103("foliage.frag", ["-DCAMERA=320u", "-DJITTER=192u", "-DPENGVIN_GFX103"]) {
        stage: Pixel(Quad, F32),
        matches: foliage::matches,
        architectures: &[Architecture::Rdna2],
        lds_dwords: 0,
        uses_raw_desc: true,
        uses_demote: true,
    }

    animated_foliage("foliage.frag", ["-DCAMERA=384u", "-DJITTER=224u"]) {
        stage: Pixel(Quad, F32),
        matches: animated_foliage::matches,
        architectures: &[Architecture::Rdna3, Architecture::Rdna4],
        lds_dwords: 0,
        uses_raw_desc: true,
        uses_demote: true,
    }

    animated_foliage_gfx103("foliage.frag", ["-DCAMERA=384u", "-DJITTER=224u", "-DPENGVIN_GFX103"]) {
        stage: Pixel(Quad, F32),
        matches: animated_foliage::matches,
        architectures: &[Architecture::Rdna2],
        lds_dwords: 0,
        uses_raw_desc: true,
        uses_demote: true,
    }

    prop_foliage_deferred_mesh_gfx103("prop_foliage_deferred.mesh", []) {
        stage: Mesh,
        matches: prop_foliage_deferred_mesh_gfx103::matches,
        architectures: &[Architecture::Rdna2],
        lds_dwords: 0,
        uses_raw_desc: true,
    }

    irradiance_cache_shade_gfx103("irradiance_cache_shade_verify.comp", ["-DIRRADIANCE_CACHE_SHADE"]) {
        stage: Compute(Raw, F32),
        matches: compute::SHADE,
        architectures: &[Architecture::Rdna2],
        lds_dwords: 0,
        uses_raw_desc: true,
        automatic: true,
    }

    irradiance_cache_shade_gfx12("irradiance_cache_shade_verify.comp", ["-DPENGVIN_GFX12", "-DIRRADIANCE_CACHE_SHADE"]) {
        stage: Compute(Raw, F32),
        matches: compute::SHADE,
        architectures: &[Architecture::Rdna4],
        lds_dwords: 0,
        uses_raw_desc: true,
        automatic: true,
    }

    primary_shade_gfx103("primary_shade.comp", []) {
        stage: Compute(Raw, F32),
        matches: compute::PRIMARY_SHADE,
        architectures: &[Architecture::Rdna2],
        lds_dwords: 0,
        uses_raw_desc: true,
        automatic: true,
    }

    primary_shade_gfx12("primary_shade.comp", ["-DPENGVIN_GFX12"]) {
        stage: Compute(Raw, F32),
        matches: compute::PRIMARY_SHADE,
        architectures: &[Architecture::Rdna4],
        lds_dwords: 0,
        uses_raw_desc: true,
        automatic: true,
    }
}
