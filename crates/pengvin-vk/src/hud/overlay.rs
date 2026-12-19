use super::{Encoding, Painted, Place, SampledPanel, encode, run_regions};
use crate::vk::ffi::{VkBuffer, VkExtent2D};
use pengvin_canvas::ModFrame;

impl SampledPanel {
    pub(super) fn from_frame(frame: ModFrame, output: (u32, u32)) -> Self {
        let (x, y) = frame.origin;
        let (w, h) = (output.0 as f32, output.1 as f32);
        SampledPanel {
            pixels: frame.pixels,
            size: frame.size,
            placement: [
                x as f32 / w,
                y as f32 / h,
                (x + frame.size.0) as f32 / w,
                (y + frame.size.1) as f32 / h,
            ],
        }
    }
}

/// Like the performance HUD, generation uses a copy after presentation and
/// cannot alpha-blend. Skip transparent runs and recover straight colour.
pub(super) fn for_copy(
    panel: &ModFrame,
    encoding: Encoding,
    buffer: VkBuffer,
    dest: &mut [u32],
) -> Option<Painted> {
    let encode = encoding.encoder()?;
    let (width, height) = panel.size;
    let (x, y) = panel.origin;
    let mut alpha = Vec::with_capacity(panel.pixels.len());
    for (out, &[r, g, b, a]) in dest.iter_mut().zip(&panel.pixels) {
        alpha.push(a);
        if a >= 128 {
            let a = u16::from(a);
            *out = encode([r, g, b].map(|v| ((u16::from(v) * 255 + a / 2) / a).min(255) as u8));
        }
    }
    let runs = encode::drawn_runs(&alpha, width as usize);
    if runs.is_empty() {
        return None;
    }
    Some(Painted {
        buffer,
        place: Place::Pixels(x, y),
        size: VkExtent2D { width, height },
        regions: Some(run_regions(&runs, width).into()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::RgbaImage;
    use pengvin_canvas::ModCanvas;
    use pengvin_mod::Utf8;

    #[test]
    fn overlay_crops_clips_and_composites_a_tinted_png_over_transparency() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("icon.png");
        RgbaImage::from_pixel(1, 1, image::Rgba([255, 255, 255, 128]))
            .save(&file)
            .unwrap();
        let output = (8, 8);
        let mut images = ModCanvas::default();
        let panel = images
            .render(output, |d| unsafe {
                (d.rect)(d.ctx, -1., 2., 3., 1., 1., 0., 0., 0.5, 0.);
                assert_eq!(
                    (d.image)(
                        d.ctx,
                        Utf8::new(file.to_str().unwrap()),
                        1.,
                        2.,
                        2.,
                        2.,
                        0.,
                        1.,
                        0.,
                        1.
                    ),
                    1
                );
            })
            .unwrap();
        assert_eq!(panel.size, (3, 2));
        assert_eq!(panel.origin, (0, 2));
        assert_eq!(
            panel.pixels[..4],
            [
                [128, 0, 0, 128],
                [64, 128, 0, 192],
                [0, 128, 0, 128],
                [0; 4]
            ]
        );
        let mut pixels = [0u32; 6];
        let copied = for_copy(
            &panel,
            Encoding(crate::vk::ffi::VK_FORMAT_R8G8B8A8_UNORM, None),
            Default::default(),
            &mut pixels,
        )
        .unwrap();
        assert_eq!(copied.place.at(copied.size, (8, 8)), Some((0, 2)));
        assert_eq!(copied.place.at(copied.size, (8, 3)), None);
        assert_eq!(pixels[0].to_le_bytes(), [255, 0, 0, 255]);
        let regions = copied.regions.unwrap();
        assert_eq!(regions.len(), 2);
        assert_eq!(
            (regions[1].imageOffset.x, regions[1].imageExtent.width),
            (1, 2)
        );
        assert!(images.render(output, |_| {}).is_none());
    }
}
