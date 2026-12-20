//! Draw last on the mod plane. The caret stays visible even when the line is wider than the panel.
use pengvin_core::console_overlay::View;
use pengvin_mod::overlay::Overlay;

use super::paint::Colour;
use super::theme;

fn ink(Colour(r, g, b, a): Colour) -> [f32; 4] {
    [r, g, b, a].map(|part| f32::from(part) / 255.0)
}

fn width(surface: &Overlay, s: &str) -> i32 {
    surface.measure(s, 1.0).0 as i32
}

fn text(surface: &Overlay, x: i32, y: i32, s: &str, colour: Colour) -> i32 {
    surface.text(x as f32, y as f32, s, 1.0, ink(colour), 0);
    x + width(surface, s)
}

fn fill(surface: &Overlay, [x, y, w, h]: [i32; 4], colour: Colour, radius: i32) {
    surface.rect(x as f32, y as f32, w as f32, h as f32, ink(colour), radius as f32);
}

pub fn draw(surface: &Overlay, view: &View) {
    let (width_px, height) = (surface.width as i32, surface.height as i32);
    let font = surface.measure("Ag", 1.0).1 as i32;
    let pad = font / 2;
    let row = font + pad;
    let w = (width_px - 2 * pad).min(58 * font);
    // The achievement plane is composed over this one. Keep the prompt and
    // history above its full slide area, even while the notification fades.
    let bottom = height - (2 * pad).max(height / 6);
    let rows = (bottom / row).min(14);
    if w < 4 * font || rows < 2 {
        return;
    }
    let x = (width_px - w) / 2;
    let hints = (view.matches.len() as i32).min(rows - 2);
    let replies = (view.output.len() as i32).min(rows - 2 - hints);
    let h = row * (2 + replies + hints);
    let y = bottom - h;
    fill(surface, [x, y, w, h], theme::PAGE, pad);
    let left = x + font;
    surface.push_clip(left as f32, y as f32, (w - 2 * font) as f32, h as f32);
    let mut top = y + pad;
    let heading = text(surface, left, top, "Console", theme::TEXT);
    let keys = if view.scroll > 0 {
        "PgDn  Newer replies"
    } else {
        "Tab  Complete     Up/Down  History     PgUp  Replies     Esc  Close"
    };
    text(surface, heading + row, top, keys, theme::MUTED);
    top += row;
    for (line, failed) in view.output.iter().take(replies as usize).rev() {
        text(
            surface,
            left,
            top,
            line,
            if *failed { theme::WARN } else { theme::TEXT },
        );
        top += row;
    }
    for (name, help) in view.matches.iter().take(hints as usize) {
        let end = text(surface, left, top, name, theme::TEXT);
        text(surface, end + font, top, help, theme::MUTED);
        top += row;
    }
    surface.pop_clip();

    fill(surface, [x, top - pad, w, row], theme::RAISED, 0);
    fill(surface, [x, top - pad, pad / 2, row], theme::ACCENT, 0);
    let room = w - 2 * font;
    let before = width(surface, &view.line[..view.cursor]);
    let start = left - (before + pad - room).max(0);
    surface.push_clip(left as f32, top as f32, room as f32, row as f32);
    text(surface, start, top, &view.line, theme::TEXT);
    fill(surface, [start + before, top, (font / 9).max(1), font], theme::TEXT, 0);
    surface.pop_clip();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hud::{ModCanvas, ModFrame};

    fn drawn(output: (u32, u32), view: &View) -> ModFrame {
        ModCanvas::default().render(output, |surface| draw(surface, view)).unwrap()
    }

    #[test]
    fn console_prompt_clears_the_achievement_notification() {
        let output = (1920, 1080);
        let panel = drawn(output, &View {
            line: "get".into(),
            cursor: 3,
            matches: vec![],
            output: vec![],
            scroll: 0,
        });
        let toast = pengvin_core::hud::ToastView {
            content: std::sync::Arc::new(pengvin_core::hud::Toast {
                id: "1".into(),
                name: "Unlocked".into(),
                description: String::new(),
                gamerscore: 10,
                icon: None,
            }),
            alpha: 1.0,
            slide: 0.0,
            progress: 1.0,
        };
        let extent = crate::vk::ffi::VkExtent2D { width: output.0, height: output.1 };
        let card = crate::menu_overlay::paint_achievement_toast(&toast, extent).unwrap();
        let bottom = (panel.origin.1 + panel.size.1) as f32 / output.1 as f32;
        assert!(bottom < card.rect.unwrap()[1]);
    }

    #[test]
    fn console_caret_stays_inside_the_crop_when_the_input_scrolls_horizontally() {
        let output = (192, 96);
        // Spaces have width but no ink, leaving just the caret in the input row.
        let panel = drawn(output, &View {
            line: " ".repeat(100),
            cursor: 100,
            output: vec![],
            matches: vec![],
            scroll: 0,
        });

        let Colour(r, g, b, a) = theme::TEXT;
        let (w, h) = panel.size;
        let row = &panel.pixels[(w * (h - 1)) as usize..];
        assert!(row[(w / 2) as usize..].contains(&[r, g, b, a]));
        assert!(w <= output.0 && h <= output.1);
    }
}
