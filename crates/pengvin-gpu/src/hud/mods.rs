//! Bridge the borrowed native mod drawing surface to the same canvas as the performance HUD.
use std::ffi::c_void;

use pengvin_loader::mods::hud as api;

use super::font::{self, Font};
use super::paint::{Align, Canvas, Colour};

fn colour(c: api::Colour) -> Colour {
    Colour(c.0, c.1, c.2, c.3)
}

unsafe extern "C" fn rect(ctx: *mut c_void, x: i32, y: i32, w: i32, h: i32, c: api::Colour) {
    // SAFETY: paint lends the canvas exclusively for each drawing operation.
    unsafe { &mut *ctx.cast::<Canvas>() }.rect(x, y, w, h, colour(c));
}

unsafe extern "C" fn line(
    ctx: *mut c_void,
    x: i32,
    y: i32,
    end_x: i32,
    end_y: i32,
    thickness: i32,
    c: api::Colour,
) {
    // SAFETY: as in rect.
    unsafe { &mut *ctx.cast::<Canvas>() }.line((x, y), (end_x, end_y), thickness, colour(c));
}

unsafe extern "C" fn text(ctx: *mut c_void, bytes: *const u8, len: usize, style: api::Text) -> i32 {
    // SAFETY: as in rect. The mod lends the bytes until this call returns.
    let canvas = unsafe { &mut *ctx.cast::<Canvas>() };
    let Ok(s) = std::str::from_utf8(unsafe { std::slice::from_raw_parts(bytes, len) }) else {
        return 0;
    };
    let align = match style.align {
        api::Align::Left => Align::Left,
        api::Align::Center => Align::Center,
        api::Align::Right => Align::Right,
    };
    let font = match style.font {
        api::Font::Label => Font::Label,
        api::Font::Value | api::Font::Heading => Font::Value,
    };
    let heading = matches!(style.font, api::Font::Heading);
    if style.width == 0 {
        return canvas.text_width(font, s, 0) * if heading { 2 } else { 1 };
    }
    let fitted;
    let s = if style.width > 0 {
        fitted = canvas.fit_text(
            font,
            s,
            if heading {
                style.width / 2
            } else {
                style.width
            },
        );
        &fitted
    } else {
        s
    };
    if heading {
        canvas.heading(style.x, style.baseline, s, colour(style.colour), align)
    } else {
        canvas.text(
            style.x,
            style.baseline,
            font,
            s,
            colour(style.colour),
            align,
            0,
        )
    }
}

fn scale(n: u32, milli: u32) -> u32 {
    ((u64::from(n) * u64::from(milli) + 500) / 1000).min(u64::from(u32::MAX)) as u32
}

pub(super) fn paint(panel: &api::Panel, output: (u32, u32)) -> Canvas {
    let atlas = font::atlas_for_rows(output.1);
    let fit = |size, limit| scale(size, atlas.scale_milli).min(limit).max(1) as usize;
    let mut canvas = Canvas::new(
        fit(panel.width, output.0),
        fit(panel.height, output.1),
        colour(panel.ground),
        atlas,
    );
    let scale = atlas.scale_milli as f32 / 1000.0;
    let big = font::atlases().last().unwrap();
    let caps = [
        -i32::from(atlas.glyph(Font::Label, 'H').top),
        -i32::from(atlas.glyph(Font::Value, 'H').top),
        (-f32::from(big.glyph(Font::Value, 'H').top) * scale).round() as i32,
    ];
    // SAFETY: the mod borrows this interface for one synchronous paint only.
    let mut surface = unsafe {
        api::Canvas::new(
            scale,
            caps,
            std::ptr::from_mut(&mut canvas).cast(),
            rect,
            line,
            text,
        )
    };
    (panel.draw)(&mut surface);
    canvas
}

pub(super) fn offset(panel: &api::Panel, canvas: &Canvas, output: (u32, u32)) -> (u32, u32) {
    let place = |p, limit: u32, size: usize| {
        scale(p, canvas.atlas.scale_milli).min(limit.saturating_sub(size as u32))
    };
    (
        place(panel.x, output.0, canvas.width),
        place(panel.y, output.1, canvas.height),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mod_can_paint_a_clipped_panel_and_measure_its_text() {
        extern "C" fn draw(c: &mut api::Canvas) {
            let width = c.text_width(api::Font::Value, "A");
            c.rect(-1, -1, width, 2, api::Colour(255, 0, 0, 255));
        }
        let panel = api::Panel {
            x: 1900,
            y: 1070,
            width: 120,
            height: 40,
            ground: api::Colour(0, 0, 0, 255),
            draw,
        };
        let output = (1920, 1080);
        let canvas = paint(&panel, output);
        assert_eq!(offset(&panel, &canvas, output), (1800, 1040));
        let width = canvas.text_width(Font::Value, "A", 0) as usize;
        assert_eq!(canvas.pixels[width - 2], [255, 0, 0]);
        assert_eq!(canvas.pixels[width - 1], [0, 0, 0]);
        assert_eq!(canvas.pixels[canvas.width], [0, 0, 0]);
    }
}
