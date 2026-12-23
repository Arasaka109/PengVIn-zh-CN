#extension GL_EXT_buffer_reference : require
#extension GL_EXT_buffer_reference_uvec2 : require
#extension GL_EXT_control_flow_attributes : require
#extension GL_EXT_samplerless_texture_functions : require
#extension GL_GOOGLE_include_directive : require
#include "glare.glsl"
#define MORE_CONSTANTS Exposure exposure;
#include "geometry.glsl"
#include "travel.glsl"
#define MASK 13
#include "mask.glsl"
#include "squares.glsl"
layout(local_size_x = 8, local_size_y = 8) in;
layout(binding = 0) uniform utexture2D rays;
layout(binding = 3) uniform texture2D motion;
layout(binding = 5) uniform texture2D hit;
layout(binding = 6) uniform texture2D light;
layout(binding = 7, r32f) writeonly uniform image2D linearDepth;
layout(binding = 8, rgba16f) writeonly uniform image2D motionVectors;
layout(binding = 9, rgb10_a2) writeonly uniform image2D normals;
layout(binding = 10, r11f_g11f_b10f) writeonly uniform image2D albedo;
layout(binding = 11, r11f_g11f_b10f) writeonly uniform image2D noisy;
layout(binding = 15) uniform texture2D adapted;

// What the filter was given for a pixel, with its depth.
layout(binding = 22) uniform texture2D before;
layout(binding = 23, rgba16f) writeonly uniform image2D after;

const uint UNTRACED = 1u << 29, NONE = ~0u;
// How much of a pixel's light is that of its new ray.
const float FRESH = 0.25;
const float FULL = 50.0;
const float SOFT = 0.1;
const float FAR = 65504.0;
// One over the distance of light the title has without a ray.
const float UNKNOWN = 0.25 / FAR;
const int REACH = 2;
const int SIDE = 8 + 2 * REACH;

struct Surface {
    float depth;
    vec2 octahedral;
    float roughness;
    vec4 top;
};

#ifdef PANE
// Glass is a mirror: it keeps to its own rays.
const float SHARE = 5.0;
// Its rays are far apart: what lies between two is a blend of them, or edges come out in steps.
const float EVEN = 1.0;
#include "reflectance.glsl"
#include "pane.glsl"
layout(binding = 1) uniform utexture2D surfaces;
layout(binding = 2) uniform texture2D scene;

Surface surfaceAt(ivec2 p, ivec2 q) {
    Layer layer = layerOf(texelFetch(surfaces, q, 0).xy);
    return Surface(layer.facing != 0u && layer.depth > 0.0 ? linear(layer.depth) : 0.0, octahedronOf(layer), layer.roughness, vec4(0.0));
}

vec3 reflects(Surface own, ivec2 q, vec2 uv) {
    return vec3(reflectance(0.04, own.roughness * own.roughness, clamp(-dot(direction(own.octahedral), normalize(viewRay(uv))), 0.0, 1.0)));
}

vec2 movement(Surface own, ivec2 q, vec2 uv, vec2 invSize) {
    return own.depth > 0.0 ? steady(uv, own.depth) + drift(texelFetch(scene, q, 0).x, texelFetch(motion, q, 0).xy, uv, own.depth, invSize) : vec2(0.0);
}
#else
const float SHARE = 50.0;
const float EVEN = SOFT;
#include "coat.glsl"
layout(binding = 1) uniform texture2D specular;
layout(binding = 2) uniform texture2D depth;
layout(binding = 4) uniform texture2D normalGloss;
layout(binding = 14) uniform texture2D reflecting;
layout(binding = 24) uniform texture2D title;

Surface surfaceAt(ivec2 p, ivec2 q) {
    vec4 top = texelFetch(reflecting, q, 0);
    return Surface(texelFetch(depth, p, 0).x, octahedron(top.argb), top.a, top);
}

vec3 reflects(Surface own, ivec2 q, vec2 uv) {
    return reflectedShare(own.top, texelFetch(normalGloss, q, 0).r, texelFetch(specular, q, 0).rgb, uv);
}

vec2 movement(Surface own, ivec2 q, vec2 uv, vec2 invSize) { return texelFetch(motion, q, 0).xy * invSize; }
#endif

struct Ray {
    vec3 color;
    float depth;
    vec3 normal;
    float roughness;
    vec3 place;
    float distance;
};
// Apart, or the pixels of a group wait for each other to read them.
// The first has one over the distance of the hit, or 0 without light.
shared vec4 lit[SIDE * SIDE], facing[SIDE * SIDE], places[SIDE * SIDE];

ivec2 chosen(ivec2 p, uint ray) { return p * 2 + ivec2(uvec2(ray >> 24, ray >> 25) & 1u); }
bool within(float z) { return z > 0.01 && z < 5000.0; }

Ray load(ivec2 p, ivec2 size, float k, float scale) {
    Ray none = Ray(vec3(0.0), 0.0, vec3(0.0), 0.0, vec3(0.0), 0.0);
    if (any(lessThan(p, ivec2(0))) || any(greaterThanEqual(p, size))) return none;
    uint ray = texelFetch(rays, p, 0).x;
    ivec2 q = chosen(p, ray);
#ifdef PANE
    if ((ray & UNTRACED) != 0u) return none;
    vec3 color = texelFetch(light, p, 0).rgb;
#else
    // Where it wants no ray, the title has the light of the few around, weighed by the surface.
    if (ray != NONE && (ray & UNTRACED) != 0u) return none;
    vec3 color = ray == NONE ? texelFetch(title, q, 0).rgb / scale : texelFetch(light, p, 0).rgb;
    if (ray == NONE && color == vec3(0.0)) return none;
#endif
    Surface own = surfaceAt(p, q);
    if (!within(own.depth) || any(isnan(color)) || any(isinf(color))) return none;
    return Ray(holdDown(max(color, vec3(0.0)), k), own.depth, direction(own.octahedral), own.roughness,
               viewRay((vec2(q) + 0.5) / vec2(textureSize(motion, 0))) * own.depth, texelFetch(hit, p, 0).x);
}

struct Light {
    vec3 color;
    float distance, share;
    // One over how far what the rays around show is, 0 for the sky and below without any.
    float nearness;
};

// The title sends a ray from few of the pixels that reflect. The others take the light of the rays around them that left
// the same surface, or the filter would see holes.
Light gathered(int middle, vec3 normal, float roughness, vec3 place, float z) {
    vec4 sum = vec4(0.0);
    vec2 known = vec2(0.0);
    float distance = 0.0, own = dot(normal, place), soft = mix(SOFT, EVEN, mirror(roughness));
    [[unroll]] for (int y = -REACH; y <= REACH; ++y)
        [[unroll]] for (int x = -REACH; x <= REACH; ++x) {
            int at = middle + y * SIDE + x;
            vec4 light = lit[at], other = facing[at], there = places[at];
            float level = max(abs(dot(normal, there.xyz) - own), abs(there.w - dot(other.xyz, place))) / z * 200.0;
            float unlike = max(1.0 - dot(normal, other.xyz), 0.0) * 200.0 + abs(roughness - other.w) * 20.0;
            float apart = float(x * x + y * y) + soft;
            float weight = light.a > 0.0 ? exp2(-level - unlike) / (apart * apart) : 0.0;
            sum += vec4(light.rgb, 1.0) * weight;
            distance += light.a * weight;
            if (light.a > UNKNOWN) known += vec2(light.a, 1.0) * weight;
        }
    if (sum.a < 1e-4) return Light(vec3(0.0), 0.0, 0.0, -1.0);
    return Light(sum.rgb / sum.a, min(sum.a / distance, FAR), min(sum.a * soft * soft * SHARE, 1.0), known.y > 0.0 ? known.x / known.y : -1.0);
}

// The filter expects light for every pixel in every frame, and the title has a ray for one in eight.
vec4 steadied(ivec2 p, ivec2 size, vec2 moved, float z, float k, Light now, float clear) {
    vec2 at = vec2(p) + moved * vec2(size);
    ivec2 corner = ivec2(floor(at));
    vec2 f = at - vec2(corner);
    vec4 sum = vec4(0.0);
    [[unroll]] for (int i = 0; i < 4; ++i) {
        ivec2 offset = ivec2(i & 1, i >> 1), q = corner + offset;
        vec4 old = texelFetch(before, q, 0);
        vec2 share = mix(1.0 - f, f, vec2(offset));
        if (restarted == 0u && all(greaterThanEqual(q, ivec2(0))) && all(lessThan(q, size)) && old.a > 0.0 && abs(old.a - z) <= 0.02 * z)
            sum += vec4(holdDown(old.rgb, k), 1.0) * share.x * share.y;
    }
    if (sum.a <= 0.01) return vec4(now.color, now.share);
    // What a mirror shows does not move with it, and what it showed before would smear.
    float share = mix(now.share * FRESH, min(now.share * FULL, 1.0), clear * min(length(moved * vec2(size)), 1.0));
    return vec4(mix(sum.rgb / sum.a, now.color, share), 1.0);
}

Seen store(ivec2 p, ivec2 size, float k) {
    uint ray = texelFetch(rays, p, 0).x;
    ivec2 q = chosen(p, ray);
    Surface own = surfaceAt(p, q);
    float z = own.depth;
    vec2 invSize = 1.0 / vec2(textureSize(motion, 0));
    vec2 uv = (vec2(q) + 0.5) * invSize;
    vec3 normal = direction(own.octahedral), place = viewRay(uv) * z;
    ivec2 middle = ivec2(gl_LocalInvocationID.xy) + REACH;
    vec4 traced = lit[middle.y * SIDE + middle.x];
    Light lit = within(z) ? gathered(middle.y * SIDE + middle.x, normal, own.roughness, place, z) : Light(vec3(0.0), 0.0, 0.0, -1.0);
    vec2 moved = movement(own, q, uv, invSize);
    float change = depthChange(p, uv, moved, z, invSize);
    float clear = mirror(own.roughness);
    vec4 color = within(z) ? steadied(p, size, moved, z + change, k, lit, clear) : vec4(lit.color, lit.share);
    if (color.a <= 0.0) {
        imageStore(after, p, vec4(0.0));
        imageStore(linearDepth, p, vec4(0.0));
        imageStore(motionVectors, p, vec4(0.0));
        imageStore(normals, p, vec4(0.5, 0.5, 1.0, 0.0));
        imageStore(albedo, p, vec4(0.0));
        imageStore(noisy, p, vec4(0.0));
        return NOTHING;
    }
    // Without the exposure, which moves: held down for another one it would come out far too bright.
    imageStore(after, p, vec4(min(letGo(color.rgb, k), vec3(FAR)), z));
    vec3 share = reflects(own, q, uv);
    imageStore(linearDepth, p, vec4(z));
    imageStore(motionVectors, p, vec4(moved, change, lit.nearness));
    imageStore(normals, p, vec4(own.octahedral, own.roughness, 0.0));
    imageStore(albedo, p, vec4(share, 1.0));
    // The pass that enlarges the picture puts each ray of a mirror where it was traced.
    imageStore(noisy, p, vec4(packable(traced.a > 0.0 ? mix(color.rgb, traced.rgb, clear) : color.rgb), 1.0));
    return Seen(z, normal, own.roughness, lit.distance, color.rgb * share);
}

void main() {
    ivec2 p = ivec2(gl_GlobalInvocationID.xy);
    ivec2 size = imageSize(noisy);
    Seen seen = NOTHING;
    if (closed(size, 0u)) {
        imageStore(linearDepth, p, vec4(0.0));
        imageStore(after, p, vec4(0.0));
        if (closed(size, 2u)) {
            skip(size);
            return;
        }
    } else {
        ivec2 corner = ivec2(gl_WorkGroupID.xy) * 8 - REACH;
        Weight weight = Weight(floatBitsToUint(vec2(right.w, up.w)));
        float k = glareWeight(exposure, weight, texelFetch(adapted, ivec2(0), 0).x);
        float scale = exposure.read * exposure.write;
        if (!(scale > 0.0 && scale < 1e30)) scale = 1.0;
        [[loop]] for (uint i = gl_LocalInvocationIndex; i < uint(SIDE * SIDE); i += 64u) {
            Ray ray = load(corner + ivec2(i % uint(SIDE), i / uint(SIDE)), size, k, scale);
            lit[i] = vec4(ray.color, ray.depth <= 0.0 ? 0.0 : ray.distance == 0.0 ? UNKNOWN : 1.0 / (ray.distance > 0.0 && ray.distance < FAR ? ray.distance : FAR));
            facing[i] = vec4(ray.normal, ray.roughness);
            places[i] = vec4(ray.place, dot(ray.normal, ray.place));
        }
        barrier();
        seen = store(p, size, k);
    }
    square(size, seen);
}
