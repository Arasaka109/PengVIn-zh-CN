#include "geometry.glsl"
#include "travel.glsl"
#include "mask.glsl"
#include "reflectance.glsl"
layout(local_size_x = 8, local_size_y = 8) in;
layout(binding = 0) uniform utexture2D rays;
layout(binding = 3) uniform texture2D hit;
layout(binding = 4) uniform texture2D light;
layout(binding = 7, r32f) writeonly uniform image2D linearDepth;
layout(binding = 8, rgba16f) writeonly uniform image2D motionVectors;
layout(binding = 9, rgba16f) writeonly uniform image2D normals;
layout(binding = 10, rgba16f) writeonly uniform image2D albedo;
layout(binding = 11, rgba16f) writeonly uniform image2D noisy;

const uint UNTRACED = 1u << 29;
const uint NONE = 0xffffffffu;
const float FAR = 65504.0;

struct Layer {
    uint facing;
    float roughness;
    float depth;
};

Layer layerAt(ivec2 p);
vec2 drift(ivec2 p, vec2 uv, float z, vec2 invSize);

float linear(float deviceDepth) {
    return projection.w / (deviceDepth - projection.z);
}

vec2 steady(vec2 uv, float z) {
    vec4 point = vec4((uv * 2.0 - 1.0) * vec2(1.0, -1.0) * projection.xy * z, z, 1.0);
    return vec2(dot(previousX, point), dot(previousY, point)) / dot(previousZ, point) * vec2(0.5, -0.5) + 0.5 - uv;
}

void store(float f0) {
    ivec2 p = ivec2(gl_GlobalInvocationID.xy);
    ivec2 size = imageSize(noisy);
    if (closed(size) || any(greaterThanEqual(p, size))) return;
    uint ray = texelFetch(rays, p, 0).x;
    vec3 color = texelFetch(light, p, 0).rgb;
    Layer layer = layerAt(p);
    bool traced = ray != NONE && (ray & UNTRACED) == 0u && layer.facing != 0u && layer.depth > 0.0
        && !any(isnan(color)) && !any(isinf(color));
    float z = traced ? linear(layer.depth) : 0.0;
    if (!(z > 0.01 && z < 5000.0)) {
        imageStore(linearDepth, p, vec4(0.0));
        imageStore(motionVectors, p, vec4(0.0));
        imageStore(normals, p, vec4(0.5, 0.5, 1.0, 0.0));
        imageStore(albedo, p, vec4(0.0));
        imageStore(noisy, p, vec4(0.0));
        return;
    }
    vec2 invSize = 1.0 / vec2(size);
    vec2 uv = (vec2(p) + 0.5) * invSize;
    vec2 moved = steady(uv, z) + drift(p, uv, z, invSize);
    vec2 octahedral = vec2(layer.facing & 4095u, (layer.facing >> 12) & 4095u) / 4095.0;
    float facing = clamp(-dot(direction(octahedral), normalize(viewRay(uv))), 0.0, 1.0);
    float distance = texelFetch(hit, p, 0).x;
    imageStore(linearDepth, p, vec4(z));
    imageStore(motionVectors, p, vec4(moved, depthChange(p, uv, moved, z, invSize), 0.0));
    imageStore(normals, p, vec4(octahedral, layer.roughness, 0.0));
    imageStore(albedo, p, vec4(vec3(reflectance(f0, layer.roughness * layer.roughness, facing)), 1.0));
    imageStore(noisy, p, vec4(max(color, vec3(0.0)), distance > 0.0 && distance < FAR ? distance : FAR));
}
