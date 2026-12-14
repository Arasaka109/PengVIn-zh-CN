#!/usr/bin/env bash
# Recompiles the RT local shadow composite kernels (crates/pengvin-gpu/src/rt_shadow_composite/*.comp) into the
# SPIR-V the crate embeds. Needs glslc (shaderc) and spirv-val (SPIRV-Tools).
set -euo pipefail
dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/../crates/pengvin-gpu/src/rt_shadow_composite" && pwd)"
for k in scan resolve; do
    glslc --target-env=vulkan1.3 -O "$dir/$k.comp" -o "$dir/$k.spv"
    spirv-val --target-env vulkan1.3 "$dir/$k.spv"
    echo "$dir/$k.spv"
done
