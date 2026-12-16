//! Premultiplied alpha. The overlay blends with ONE / INV_SRC_ALPHA, so the texture must hold colour already
//! multiplied by alpha. The UI canvas is straight alpha; conversion is exact (rounded) and per pixel.

/// `dst = premultiply(src)`, both RGBA, equal length (a multiple of 4).
pub fn premultiply_copy(src: &[u8], dst: &mut [u8]) {
    assert_eq!(src.len(), dst.len());
    for (s, d) in src.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
        let a = s[3] as u32;
        if a == 255 {
            d.copy_from_slice(s);
        } else if a == 0 {
            d.copy_from_slice(&[0, 0, 0, 0]);
        } else {
            d[0] = ((s[0] as u32 * a + 127) / 255) as u8;
            d[1] = ((s[1] as u32 * a + 127) / 255) as u8;
            d[2] = ((s[2] as u32 * a + 127) / 255) as u8;
            d[3] = a as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opaque_is_identity_transparent_is_zero_and_half_is_rounded() {
        let src = [10, 20, 30, 255, 200, 100, 50, 0, 255, 255, 255, 128, 1, 1, 1, 1];
        let mut dst = [9u8; 16];
        premultiply_copy(&src, &mut dst);
        assert_eq!(&dst[0..4], &[10, 20, 30, 255]);
        assert_eq!(&dst[4..8], &[0, 0, 0, 0]);
        assert_eq!(&dst[8..12], &[128, 128, 128, 128]);
        assert_eq!(&dst[12..16], &[0, 0, 0, 1]);
    }

    #[test]
    fn never_exceeds_alpha_for_every_value() {
        for a in 0..=255u32 {
            for c in [0u32, 1, 127, 128, 254, 255] {
                let mut d = [0u8; 4];
                premultiply_copy(&[c as u8, c as u8, c as u8, a as u8], &mut d);
                assert!(d[0] as u32 <= a, "c={c} a={a} -> {}", d[0]);
            }
        }
    }
}
