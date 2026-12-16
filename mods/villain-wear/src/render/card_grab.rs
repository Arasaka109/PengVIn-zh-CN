//! Card grab via PengVIn ABI v1.1 `host.gpu_ext().card_grab_*`.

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
    if let Some(host) = crate::host() {
        host.gpu_ext().card_grab_request_cropped(seq, None);
    }
}

pub fn take_ready() -> Option<Grabbed> {
    let (seq, w, h, _crop, rgba) = crate::host()?.gpu_ext().card_grab_take_cropped()?;
    let (side, fov) = PARAMS
        .lock()
        .ok()
        .and_then(|p| p.iter().find(|e| e.0 == seq).map(|e| (e.1, e.2)))
        .unwrap_or((0.0, 0.0));
    let Some(b) = crate::card_capture_logic::crop_box(w, h, side, fov)
        .map(|[l, t, r, b]| [l, t, r - l, b - t])
        .filter(|_| rgba.len() == (w * h * 4) as usize)
    else {
        return Some(Grabbed {
            seq,
            crop: [0, 0, 1, 1],
            fmt: RGBA8,
            px: None,
        });
    };
    Some(Grabbed {
        seq,
        crop: b,
        fmt: RGBA8,
        px: Some(crop(&rgba, w, b)),
    })
}

/// Rows `b[1]..b[1]+b[3]`, columns `b[0]..b[0]+b[2]` of a `w`-wide RGBA8 picture, tightly packed.
fn crop(rgba: &[u8], w: u32, b: [u32; 4]) -> Vec<u8> {
    let [x, y, cw, ch] = b.map(|v| v as usize);
    let stride = w as usize * 4;
    (y..y + ch)
        .flat_map(|r| &rgba[r * stride + x * 4..r * stride + (x + cw) * 4])
        .copied()
        .collect()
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
