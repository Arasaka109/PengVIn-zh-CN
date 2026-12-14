// Keep the title layout for calculations such as the mesh's tint width.
// Restore both high mip bits from word 1 only at the image instruction.
uvec4 textureFieldsGfx12(uvec4 lo) {
    uint w1 = lo.y, w3 = lo.w;
    lo.y = (w1 & 0xc1ffffffu) | ((w3 & 0x0000f000u) << 13u) | ((w1 & 0x10000000u) << 1u);
    lo.w = (w3 & 0xfff00fffu) | ((w1 & 0x0e000000u) >> 13u) |
           ((w3 & 0x000f0000u) >> 1u) | ((w1 & 0x20000000u) >> 10u);
    return lo;
}
