layout(binding = 13, std430) readonly buffer Mask { uint bits[]; };

bool closed(ivec2 size) {
    uint stride = (uint(size.x) + 511u) / 512u;
    uvec2 group = gl_WorkGroupID.xy;
    return ((bits[stride * (1u + group.y) + (group.x >> 6)] >> ((group.x >> 1) & 31u)) & 1u) == 0u;
}
