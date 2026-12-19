//! Retained 2D draw buffer and jailed texture registry for Kerosene's script-tick drawing
//! (`drawRect`, `drawText`, `createTexture`, `drawImage`), replayed onto `pengvin_mod::overlay::Overlay`
//! during `ModCallbacks::overlay`.
//!
//! Coordinates follow Kerosene's normalized `[0.0, 1.0]` viewport units and colors unpack as
//! `0xRRGGBBAA`, matching PengVIn's legacy `draw2d` contract.
use pengvin_mod::overlay::Overlay;
use pengvin_mod::retained::{
    Coordinates, Drawing, JpegRead, MAX_PATH_BYTES, MAX_TEXTURES, file_dimensions,
};
use std::path::{Component, Path};
use std::sync::{Arc, Mutex};

const MAX_CANONICAL_PATH_BYTES: usize = 4096;

struct Texture {
    path: Arc<str>,
    aspect: f32,
}

#[derive(Default)]
pub struct DrawBuffer {
    drawing: Drawing,
    textures: Mutex<Vec<Texture>>,
}

impl DrawBuffer {
    pub const fn new() -> Self {
        Self {
            drawing: Drawing::new(),
            textures: Mutex::new(Vec::new()),
        }
    }

    pub fn begin_tick(&self) {
        self.drawing.begin_tick();
    }

    pub fn commit_tick(&self) {
        self.drawing.commit_tick();
    }

    pub fn clear(&self) {
        self.drawing.clear();
        self.textures
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    pub fn rect(&self, x: f32, y: f32, w: f32, h: f32, rgba: u32) {
        self.drawing.rect(x, y, w, h, rgba);
    }

    pub fn text(&self, text: &str, x: f32, y: f32, size: f32, rgba: u32, align: i32) {
        self.drawing.text(text, x, y, size, rgba, align);
    }

    /// Resolves `raw_path` (relative to `data_dir`, or absolute inside `data_dir`), rejects `..`
    /// traversal and symlinks escaping `data_dir`, validates the image header, and returns a
    /// 1-based texture ID (or `-1` on failure).
    pub fn create_texture(&self, data_dir: &Path, raw_path: &str) -> i32 {
        if raw_path.is_empty() || raw_path.len() > MAX_PATH_BYTES || raw_path.contains('\0') {
            return -1;
        }
        let normalized = raw_path.replace('\\', "/");
        let candidate = Path::new(&normalized);
        if candidate
            .components()
            .any(|c| matches!(c, Component::ParentDir))
        {
            return -1;
        }
        let Ok(canonical_jail) = data_dir.canonicalize() else {
            return -1;
        };
        let Ok(canonical) = data_dir.join(candidate).canonicalize() else {
            return -1;
        };
        if !canonical.starts_with(&canonical_jail) || !canonical.is_file() {
            return -1;
        }
        let Some(canonical_str) = canonical
            .to_str()
            .filter(|s| s.len() <= MAX_CANONICAL_PATH_BYTES)
        else {
            return -1;
        };

        {
            let tex = self.textures.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(pos) = tex.iter().position(|e| e.path.as_ref() == canonical_str) {
                return (pos + 1) as i32;
            }
            if tex.len() >= MAX_TEXTURES {
                return -1;
            }
        }

        let Some((width, height)) = file_dimensions(&canonical, JpegRead::FrameHeader) else {
            return -1;
        };

        let mut tex = self.textures.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pos) = tex.iter().position(|e| e.path.as_ref() == canonical_str) {
            return (pos + 1) as i32;
        }
        if tex.len() >= MAX_TEXTURES {
            return -1;
        }
        tex.push(Texture {
            path: Arc::from(canonical_str),
            aspect: height as f32 / width as f32,
        });
        tex.len() as i32
    }

    pub fn draw_image(&self, tex_id: i32, x: f32, y: f32, w: f32, h: f32, opacity: f32) {
        self.drawing.draw_image(tex_id, x, y, w, h, opacity);
    }

    pub fn render(&self, surface: &Overlay) {
        self.drawing.render(
            surface,
            Coordinates::Viewport,
            |id, [x, y, w, h], tint, _| {
                let Some((path, aspect)) = self
                    .textures
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get((id - 1) as usize)
                    .map(|t| (t.path.clone(), t.aspect))
                else {
                    return;
                };
                let h = if h > 0.0 { h } else { w * aspect };
                surface.image(&path, x, y, w, h, tint);
            },
        );
    }
}

static DRAW: DrawBuffer = DrawBuffer::new();

pub fn begin_tick() {
    DRAW.begin_tick();
}

pub fn commit_tick() {
    DRAW.commit_tick();
}

pub fn clear() {
    DRAW.clear();
}

pub fn rect(x: f32, y: f32, w: f32, h: f32, rgba: u32) {
    DRAW.rect(x, y, w, h, rgba);
}

pub fn text(text: &str, x: f32, y: f32, size: f32, rgba: u32, align: i32) {
    DRAW.text(text, x, y, size, rgba, align);
}

pub fn create_texture(data_dir: &Path, raw_path: &str) -> i32 {
    DRAW.create_texture(data_dir, raw_path)
}

pub fn draw_image(tex_id: i32, x: f32, y: f32, w: f32, h: f32, opacity: f32) {
    DRAW.draw_image(tex_id, x, y, w, h, opacity);
}

pub fn render(surface: &Overlay) {
    DRAW.render(surface);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replays_committed_commands_and_jails_textures() {
        let root = tempfile::tempdir().unwrap();
        let jail = root.path().join("data");
        let outside = root.path().join("secret.png");
        std::fs::create_dir_all(jail.join("sub")).unwrap();
        image::RgbaImage::from_pixel(20, 10, image::Rgba([0, 0, 255, 255]))
            .save(&outside)
            .unwrap();
        std::fs::copy(&outside, jail.join("sub/banner.png")).unwrap();
        std::os::unix::fs::symlink(&outside, jail.join("link.png")).unwrap();

        let buf = DrawBuffer::new();
        assert_eq!(buf.create_texture(&jail, "../secret.png"), -1);
        assert_eq!(buf.create_texture(&jail, outside.to_str().unwrap()), -1);
        assert_eq!(buf.create_texture(&jail, "link.png"), -1);
        let id = buf.create_texture(&jail, r"sub\banner.png");
        assert_eq!(id, 1);
        assert_eq!(
            buf.create_texture(&jail, "sub/banner.png"),
            1,
            "deduplicated"
        );

        buf.begin_tick();
        buf.rect(0.1, 0.2, 0.3, 0.4, 0xFF00_0080);
        buf.text("Hello", 0.5, 0.25, 0.02, 0x00FF_00FF, 1);
        buf.draw_image(id, 0.2, 0.1, 0.25, 0.0, 0.75);
        let mut canvas = pengvin_canvas::ModCanvas::default();
        let mut draw = || canvas.render((1000, 800), |surface| buf.render(surface));
        assert!(draw().is_none());
        buf.commit_tick();
        let frame = draw().unwrap();
        assert_eq!(frame.origin, (100, 80));
        let pixel = |x: usize, y: usize| frame.pixels[(y - 80) * frame.size.0 as usize + x - 100];
        assert_eq!(pixel(100, 160), [128, 0, 0, 128]);
        assert_eq!(pixel(399, 479), [128, 0, 0, 128]);
        assert_eq!(pixel(400, 479), [0; 4]);
        assert_eq!(pixel(200, 80), [0, 0, 191, 191]);
        assert_eq!(pixel(449, 204), [0, 0, 191, 191]);
        assert_eq!(pixel(449, 205), [0; 4]);
        let label = |x| x < 100 + frame.size.0 as usize && (200..230).any(|y| pixel(x, y)[1] > 0);
        assert!((470..500).any(label) && (500..525).any(label));
        buf.begin_tick();
        assert!(draw().unwrap().pixels == frame.pixels);
        buf.commit_tick();
        assert!(draw().is_none());
    }
}
