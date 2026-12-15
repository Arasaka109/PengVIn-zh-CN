//! Card grab on PengVIn: the title's picture (without the mod overlay) from `pengvin_gpu::card_grab`, cropped to the
//! card box (`card_capture_logic::crop_box`) here. RGBA8 is DXGI format 28 for `card_capture_logic::to_rgba`.

use std::sync::Mutex;

pub struct Grabbed {
    pub seq: u32,
    pub crop: [u32; 4],
    pub fmt: u32,
    pub px: Option<Vec<u8>>,
}

const RGBA8: u32 = 28;
static PARAMS: Mutex<[(u32, f32, f32); 4]> = Mutex::new([(0, 0.0, 0.0); 4]);

pub fn request(seq: u32, side: f32, fov: f32) {
    if let Ok(mut p) = PARAMS.lock() {
        p[(seq as usize) & 3] = (seq, side, fov);
    }
    pengvin_gpu::card_grab::request(seq);
}

pub fn take_ready() -> Option<Grabbed> {
    let (seq, w, h, rgba) = pengvin_gpu::card_grab::take()?;
    let (side, fov) = PARAMS
        .lock()
        .ok()
        .and_then(|p| p.iter().find(|e| e.0 == seq).map(|e| (e.1, e.2)))
        .unwrap_or((0.0, 0.0));
    let Some(b) = crate::card_capture_logic::crop_box(w, h, side, fov).map(|[l, t, r, b]| [l, t, r - l, b - t]).filter(|_| rgba.len() == (w * h * 4) as usize) else {
        return Some(Grabbed { seq, crop: [0, 0, 1, 1], fmt: RGBA8, px: None });
    };
    Some(Grabbed { seq, crop: b, fmt: RGBA8, px: Some(crop(&rgba, w, b)) })
}

/// Rows `b[1]..b[1]+b[3]`, columns `b[0]..b[0]+b[2]` of a `w`-wide RGBA8 picture, tightly packed.
fn crop(rgba: &[u8], w: u32, b: [u32; 4]) -> Vec<u8> {
    let [x, y, cw, ch] = b.map(|v| v as usize);
    let stride = w as usize * 4;
    (y..y + ch).flat_map(|r| &rgba[r * stride + x * 4..r * stride + (x + cw) * 4]).copied().collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn card_grab_crop_rows() {
        let w = 4u32;
        let px: Vec<u8> = (0..(4 * 3 * 4)).map(|v| v as u8).collect();
        let c = super::crop(&px, w, [1, 1, 2, 2]);
        assert_eq!(c.len(), 2 * 2 * 4);
        assert_eq!(&c[..4], &px[(4 + 1) * 4..(4 + 1) * 4 + 4]);
        assert_eq!(&c[8..12], &px[(8 + 1) * 4..(8 + 1) * 4 + 4]);
    }
}
