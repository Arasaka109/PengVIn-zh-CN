#include "geometry.glsl"

layout(binding = 0) uniform utexture2D signal;
layout(binding = 2) uniform texture2D depth;
layout(binding = 3) uniform texture2D motion;
layout(binding = 4) uniform texture2D normalGloss;
layout(binding = 7, r32f) writeonly uniform image2D linearDepth;
layout(binding = 8, rgba16f) writeonly uniform image2D motionVectors;
layout(binding = 9, rgba16f) writeonly uniform image2D normals;

Point surfaceAt(ivec2 q, vec2 invSize) {
    float d = texelFetch(depth, q, 0).x;
    return Point(d > 0.0 ? inverseZ(d) : 0.0, viewRay((vec2(q) + 0.5) * invSize),
                 direction(octahedron(texelFetch(normalGloss, q, 0))));
}

void storeSurface(ivec2 p, ivec2 q, vec2 invSize) {
    float d = texelFetch(depth, q, 0).x;
    float z = d > 0.0 ? projection.w / (d - projection.z) : 0.0;
    vec2 xy = (((vec2(q) + 0.5) * invSize) * 2.0 - 1.0) * vec2(1.0, -1.0) * projection.xy;
    float dz = dot(previousZ, vec4(xy * z, z, 1.0)) - z;
    vec4 material = texelFetch(normalGloss, q, 0);
    imageStore(linearDepth, p, vec4(z));
    imageStore(motionVectors, p, vec4(texelFetch(motion, q, 0).xy * invSize, dz, 0.0));
    imageStore(normals, p, vec4(octahedron(material), 1.0 - material.r, 0.0));
}
