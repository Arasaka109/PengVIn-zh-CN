layout(push_constant) uniform Constants {
    vec4 projection;
    vec4 previousX;
    vec4 previousY;
    vec4 previousZ;
    vec4 right;
    vec4 up;
    vec4 forward;
    uint pattern;
    uint restarted;
#ifdef MORE_CONSTANTS
    MORE_CONSTANTS
#endif
};

uint octahedronBits(vec4 material) {
    uvec3 bytes = uvec3(round(material.gba * 255.0));
    return bytes.x | (bytes.y << 8) | (bytes.z << 16);
}

// How much a surface shows its own rays, which the filter would blur, instead of the filter's light.
float mirror(float roughness) { return 1.0 - smoothstep(0.02, 0.08, roughness); }

vec2 octahedron(uint bits) {
    return vec2(bits & 4095u, bits >> 12) / 4095.0;
}

vec2 octahedron(vec4 material) {
    return octahedron(octahedronBits(material));
}

vec3 direction(vec2 octahedral) {
    vec2 xy = octahedral * 2.0 - 1.0;
    vec3 n = vec3(xy, 1.0 - abs(xy.x) - abs(xy.y));
    n.xy += mix(vec2(1.0), vec2(-1.0), greaterThanEqual(xy, vec2(0.0))) * max(-n.z, 0.0);
    return normalize(n);
}

float inverseZ(float deviceDepth) {
    return (deviceDepth - projection.z) / projection.w;
}

vec3 viewRay(vec2 uv) {
    vec2 clip = (uv * 2.0 - 1.0) * vec2(1.0, -1.0);
    return clip.x * right.xyz + clip.y * up.xyz + forward.xyz;
}

vec2 steady(vec2 uv, float z) {
    vec4 point = vec4((uv * 2.0 - 1.0) * vec2(1.0, -1.0) * projection.xy * z, z, 1.0);
    return vec2(dot(previousX, point), dot(previousY, point)) / dot(previousZ, point) * vec2(0.5, -0.5) + 0.5 - uv;
}

struct Point {
    float inverseDepth;
    vec3 ray;
    vec3 normal;
};

bool sameSurface(Point a, float inverseDepth, vec3 ray) {
    if (inverseDepth <= 0.0) return false;
    float reach = 0.02 * a.inverseDepth;
    if (abs(a.inverseDepth - inverseDepth) <= reach) return true;
    float own = dot(a.normal, a.ray), other = dot(a.normal, ray);
    return own * other > 0.0 && abs(a.inverseDepth * other - inverseDepth * own) <= reach * abs(other);
}
