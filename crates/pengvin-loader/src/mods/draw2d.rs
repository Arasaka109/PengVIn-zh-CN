//! Retained script-tick 2D primitives, asset-jailed texture handles, and corner
//! toast notifications rendered onto the composited HUD overlay.

use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::{self, BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::mods::hud::{Overlay, Utf8};

const MAX_COMMANDS_PER_TICK: usize = 4096;
const MAX_TEXT_BYTES: usize = 1024;
const MAX_PATH_BYTES: usize = 1024;
const MAX_CANONICAL_PATH_BYTES: usize = 4096;
const MAX_TEXTURES: usize = 256;
const MAX_TEXTURE_DIM: u32 = 4096;
const MAX_MEMORY_TEXTURE_BYTES: usize = 16 << 20;
const MAX_JPEG_SCAN_BYTES: u64 = 4 << 20;
const MAX_TEXT_SCALE: f32 = 16.0;
/// A mod's text size is the em of ViceHook's Segoe UI Semibold as a fraction of the picture's
/// height, and mods lay out their rows by that font's widths. In it, `SAMPLE` is this many em wide.
const SAMPLE: &str = "The quick brown fox jumps over the lazy dog";
const SAMPLE_EM: f32 = 20.764;

const MAX_TOASTS: usize = 5;
const MAX_TOAST_BYTES: usize = 256;
const TOAST_DEFAULT_MS: u32 = 5_000;
const TOAST_MIN_MS: u32 = 250;
const TOAST_MAX_MS: u32 = 30_000;
const TOAST_FADE_WINDOW_SECS: f64 = 0.5;
const TOAST_BG_ALPHA: f32 = 0.88;

#[derive(Clone)]
enum Command {
    Rect {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        rgba: u32,
    },
    Text {
        x: f32,
        y: f32,
        size: f32,
        rgba: u32,
        align: i32,
        text: Arc<str>,
    },
    Image {
        tex_id: i32,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        opacity: f32,
    },
    ImageAdd {
        tex_id: i32,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        rgba_overdrive: u32,
    },
    Line {
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        thickness: f32,
        rgba: u32,
    },
    Circle {
        cx: f32,
        cy: f32,
        r: f32,
        rgba: u32,
    },
}

#[derive(Default)]
struct CommandBuffers {
    staging: Vec<Command>,
    committed: Vec<Command>,
}

#[derive(Clone)]
pub(crate) enum TextureSource {
    File {
        canonical: PathBuf,
        path: Arc<str>,
    },
    Memory {
        key: u64,
        bytes: Arc<[u8]>,
    },
}

#[derive(Clone)]
pub(crate) struct TextureInfo {
    pub source: TextureSource,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TextureEviction {
    File(Arc<str>),
    Memory(u64),
}

#[derive(Default)]
struct TextureRegistry {
    entries: Vec<Option<TextureInfo>>,
    by_path: HashMap<PathBuf, i32>,
    by_hash: HashMap<[u8; 32], i32>,
    active_count: usize,
    next_memory_key: u64,
    pending_evictions: Vec<TextureEviction>,
}

impl TextureRegistry {
    fn alloc_slot(&mut self, entry: TextureInfo) -> Option<i32> {
        if self.active_count >= MAX_TEXTURES {
            return None;
        }
        if let Some((idx, slot)) = self
            .entries
            .iter_mut()
            .enumerate()
            .find(|(_, slot)| slot.is_none())
        {
            *slot = Some(entry);
            self.active_count += 1;
            return Some((idx + 1) as i32);
        }
        self.entries.push(Some(entry));
        self.active_count += 1;
        Some(self.entries.len() as i32)
    }

    fn alloc_memory_key(&mut self) -> u64 {
        self.next_memory_key = self.next_memory_key.wrapping_add(1);
        if self.next_memory_key == 0 {
            self.next_memory_key = 1;
        }
        self.next_memory_key
    }
}

/// Optional callbacks allowing the overlay host to bind extended v2.5
/// operations (additive overdrive blending, in-memory image decoding, GPU
/// cache eviction, and native anti-aliased circles) onto `Draw2d::render_with_hooks`.
#[allow(clippy::type_complexity)]
#[derive(Default)]
pub(crate) struct RenderHooks<'a> {
    pub release_file: Option<&'a mut dyn FnMut(&str)>,
    pub release_memory: Option<&'a mut dyn FnMut(u64)>,
    pub image_add: Option<&'a mut dyn FnMut(&str, f32, f32, f32, f32, [f32; 4])>,
    pub image_memory: Option<&'a mut dyn FnMut(u64, &[u8], f32, f32, f32, f32, [f32; 4])>,
    pub image_memory_add: Option<&'a mut dyn FnMut(u64, &[u8], f32, f32, f32, f32, [f32; 4])>,
    pub circle: Option<&'a mut dyn FnMut(f32, f32, f32, [f32; 4])>,
}

struct Toast {
    text: Arc<str>,
    created: Instant,
    lifetime: Duration,
}

#[derive(Default)]
pub(crate) struct Draw2d {
    has_committed: AtomicBool,
    has_toasts: AtomicBool,
    commands: Mutex<CommandBuffers>,
    textures: Mutex<TextureRegistry>,
    toasts: Mutex<VecDeque<Toast>>,
}

#[derive(Clone)]
pub(crate) struct Client {
    pub(super) shared: Arc<Draw2d>,
    pub(super) jail_root: PathBuf,
    pub(super) base_dir: PathBuf,
}

#[allow(dead_code)]
pub(super) type Draw2dClient = Client;

#[allow(dead_code)]
impl Draw2d {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn client(self: &Arc<Self>, jail_root: PathBuf, base_dir: PathBuf) -> Client {
        Client::new(Arc::clone(self), jail_root, base_dir)
    }

    pub fn begin_tick(&self) {
        self.commands
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .staging
            .clear();
    }

    pub fn commit_tick(&self) {
        let mut cmds = self.commands.lock().unwrap_or_else(|e| e.into_inner());
        let CommandBuffers { staging, committed } = &mut *cmds;
        committed.clear();
        std::mem::swap(staging, committed);
        self.has_committed
            .store(!committed.is_empty(), Ordering::Release);
    }

    pub fn clear(&self) {
        {
            let mut cmds = self.commands.lock().unwrap_or_else(|e| e.into_inner());
            cmds.staging.clear();
            cmds.committed.clear();
            self.has_committed.store(false, Ordering::Release);
        }
        {
            let mut tex = self.textures.lock().unwrap_or_else(|e| e.into_inner());
            tex.entries.clear();
            tex.by_path.clear();
            tex.by_hash.clear();
            tex.active_count = 0;
            tex.pending_evictions.clear();
        }
        {
            let mut toasts = self.toasts.lock().unwrap_or_else(|e| e.into_inner());
            toasts.clear();
            self.has_toasts.store(false, Ordering::Release);
        }
    }

    pub fn has_content(&self) -> bool {
        if self.has_committed.load(Ordering::Acquire) {
            return true;
        }
        if !self.has_toasts.load(Ordering::Acquire) {
            return false;
        }
        let now = Instant::now();
        let mut toasts = self.toasts.lock().unwrap_or_else(|e| e.into_inner());
        toasts.retain(|t| now.saturating_duration_since(t.created) < t.lifetime);
        let active = !toasts.is_empty();
        self.has_toasts.store(active, Ordering::Release);
        active
    }

    pub fn has_content_at(&self, now: Instant) -> bool {
        if self.has_committed.load(Ordering::Acquire) {
            return true;
        }
        if !self.has_toasts.load(Ordering::Acquire) {
            return false;
        }
        let toasts = self.toasts.lock().unwrap_or_else(|e| e.into_inner());
        toasts
            .iter()
            .any(|t| now.saturating_duration_since(t.created) < t.lifetime)
    }

    pub fn rect(&self, x: f32, y: f32, w: f32, h: f32, rgba: u32) {
        if (rgba & 0xFF) == 0
            || !x.is_finite()
            || !y.is_finite()
            || !w.is_finite()
            || !h.is_finite()
            || w <= 0.0
            || h <= 0.0
        {
            return;
        }
        let mut cmds = self.commands.lock().unwrap_or_else(|e| e.into_inner());
        if cmds.staging.len() < MAX_COMMANDS_PER_TICK {
            cmds.staging.push(Command::Rect { x, y, w, h, rgba });
        }
    }

    pub fn text(&self, x: f32, y: f32, size: f32, rgba: u32, align: i32, text: &str) {
        if (rgba & 0xFF) == 0
            || !x.is_finite()
            || !y.is_finite()
            || !size.is_finite()
            || size <= 0.0
        {
            return;
        }
        let truncated = truncate_utf8(text, MAX_TEXT_BYTES);
        if truncated.is_empty() {
            return;
        }
        let align = match align {
            1 | 2 => align,
            _ => 0,
        };
        let mut cmds = self.commands.lock().unwrap_or_else(|e| e.into_inner());
        if cmds.staging.len() < MAX_COMMANDS_PER_TICK {
            cmds.staging.push(Command::Text {
                x,
                y,
                size,
                rgba,
                align,
                text: Arc::from(truncated),
            });
        }
    }

    pub fn line(&self, x1: f32, y1: f32, x2: f32, y2: f32, thickness: f32, rgba: u32) {
        if (rgba & 0xFF) == 0
            || !x1.is_finite()
            || !y1.is_finite()
            || !x2.is_finite()
            || !y2.is_finite()
            || !thickness.is_finite()
            || thickness <= 0.0
        {
            return;
        }
        let mut cmds = self.commands.lock().unwrap_or_else(|e| e.into_inner());
        if cmds.staging.len() < MAX_COMMANDS_PER_TICK {
            cmds.staging.push(Command::Line {
                x1,
                y1,
                x2,
                y2,
                thickness,
                rgba,
            });
        }
    }

    pub fn circle(&self, cx: f32, cy: f32, r: f32, rgba: u32) {
        if (rgba & 0xFF) == 0
            || !cx.is_finite()
            || !cy.is_finite()
            || !r.is_finite()
            || r <= 0.0
        {
            return;
        }
        let mut cmds = self.commands.lock().unwrap_or_else(|e| e.into_inner());
        if cmds.staging.len() < MAX_COMMANDS_PER_TICK {
            cmds.staging.push(Command::Circle { cx, cy, r, rgba });
        }
    }

    /// Registers either raw in-memory image bytes (PNG/JPEG/BMP/GIF/WebP detected
    /// by header magic) or a jailed UTF-8 file path. GIF images use the first frame.
    pub fn create_texture(
        &self,
        jail_root: &Path,
        base_dir: &Path,
        data: impl AsRef<[u8]>,
    ) -> i32 {
        let bytes = data.as_ref();
        if bytes.is_empty() {
            return -1;
        }
        if is_image_magic(bytes) && parse_image_dimensions_bytes(bytes).is_some() {
            return self.create_texture_memory(bytes);
        }
        let Ok(raw_path) = std::str::from_utf8(bytes) else {
            return -1;
        };
        self.create_texture_path(jail_root, base_dir, raw_path)
    }

    fn create_texture_path(&self, jail_root: &Path, base_dir: &Path, raw_path: &str) -> i32 {
        if raw_path.is_empty() || raw_path.len() > MAX_PATH_BYTES || raw_path.contains('\0') {
            return -1;
        }
        let Ok(canonical_jail) = jail_root.canonicalize() else {
            return -1;
        };
        let normalized = raw_path.replace('\\', "/");
        let candidate = Path::new(&normalized);
        let joined = if candidate.is_absolute() {
            PathBuf::from(&normalized)
        } else {
            base_dir.join(candidate)
        };
        let Ok(canonical) = joined.canonicalize() else {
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
            if let Some(&existing) = tex.by_path.get(&canonical) {
                return existing;
            }
            if tex.active_count >= MAX_TEXTURES {
                return -1;
            }
        }

        let Some((width, height)) = parse_image_dimensions(&canonical) else {
            return -1;
        };

        let mut tex = self.textures.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(&existing) = tex.by_path.get(&canonical) {
            return existing;
        }
        let Some(id) = tex.alloc_slot(TextureInfo {
            source: TextureSource::File {
                canonical: canonical.clone(),
                path: Arc::from(canonical_str),
            },
            width,
            height,
        }) else {
            return -1;
        };
        tex.by_path.insert(canonical, id);
        id
    }

    /// Registers a texture directly from an in-memory PNG/JPEG/BMP/GIF/WebP buffer.
    /// GIF images use the first frame.
    pub fn create_texture_memory(&self, bytes: &[u8]) -> i32 {
        if bytes.is_empty() || bytes.len() > MAX_MEMORY_TEXTURE_BYTES {
            return -1;
        }
        let Some((width, height)) = parse_image_dimensions_bytes(bytes) else {
            return -1;
        };
        let hash = *blake3::hash(bytes).as_bytes();
        let mut tex = self.textures.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(&existing) = tex.by_hash.get(&hash)
            && let Some(idx) = existing.checked_sub(1).and_then(|v| usize::try_from(v).ok())
            && let Some(Some(entry)) = tex.entries.get(idx)
            && let TextureSource::Memory {
                bytes: ref stored, ..
            } = entry.source
            && stored.as_ref() == bytes
        {
            return existing;
        }
        if tex.active_count >= MAX_TEXTURES {
            return -1;
        }
        let key = tex.alloc_memory_key();
        let Some(id) = tex.alloc_slot(TextureInfo {
            source: TextureSource::Memory {
                key,
                bytes: Arc::from(bytes),
            },
            width,
            height,
        }) else {
            return -1;
        };
        tex.by_hash.insert(hash, id);
        id
    }

    /// Frees a texture handle and queues its backing path or memory key for GPU
    /// cache eviction on the next render.
    pub fn release_texture(&self, id: i32) -> bool {
        let Some(idx) = id.checked_sub(1).and_then(|v| usize::try_from(v).ok()) else {
            return false;
        };
        let mut tex = self.textures.lock().unwrap_or_else(|e| e.into_inner());
        let Some(slot) = tex.entries.get_mut(idx) else {
            return false;
        };
        let Some(entry) = slot.take() else {
            return false;
        };
        tex.active_count = tex.active_count.saturating_sub(1);
        match entry.source {
            TextureSource::File { canonical, path } => {
                tex.by_path.remove(&canonical);
                tex.pending_evictions.push(TextureEviction::File(path));
            }
            TextureSource::Memory { key, bytes } => {
                let hash = *blake3::hash(&bytes).as_bytes();
                if tex.by_hash.get(&hash) == Some(&id) {
                    tex.by_hash.remove(&hash);
                }
                tex.pending_evictions.push(TextureEviction::Memory(key));
            }
        }
        true
    }

    pub fn take_pending_evictions(&self) -> Vec<TextureEviction> {
        let mut tex = self.textures.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut tex.pending_evictions)
    }

    pub fn draw_image(&self, tex_id: i32, x: f32, y: f32, w: f32, h: f32, opacity: f32) {
        if tex_id <= 0
            || !x.is_finite()
            || !y.is_finite()
            || !w.is_finite()
            || !h.is_finite()
            || !opacity.is_finite()
            || w <= 0.0
            || opacity <= 0.0
        {
            return;
        }
        let opacity = opacity.clamp(0.0, 1.0);
        let mut cmds = self.commands.lock().unwrap_or_else(|e| e.into_inner());
        if cmds.staging.len() < MAX_COMMANDS_PER_TICK {
            cmds.staging.push(Command::Image {
                tex_id,
                x,
                y,
                w,
                h,
                opacity,
            });
        }
    }

    /// Draws a registered texture with additive blending. `rgba_overdrive` packs
    /// `0xRRGGBBAA` where RGB bytes map `0..=255` onto `0.0..=2.0` overdrive tint
    /// and alpha maps `0..=255` onto `0.0..=1.0`.
    pub fn draw_image_add(
        &self,
        id: i32,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        rgba_overdrive: u32,
    ) {
        if id <= 0
            || (rgba_overdrive & 0xFF) == 0
            || !x.is_finite()
            || !y.is_finite()
            || !w.is_finite()
            || !h.is_finite()
            || w <= 0.0
        {
            return;
        }
        let mut cmds = self.commands.lock().unwrap_or_else(|e| e.into_inner());
        if cmds.staging.len() < MAX_COMMANDS_PER_TICK {
            cmds.staging.push(Command::ImageAdd {
                tex_id: id,
                x,
                y,
                w,
                h,
                rgba_overdrive,
            });
        }
    }

    pub fn notify(&self, message: &str) {
        self.notify_for_at(message, TOAST_DEFAULT_MS, Instant::now());
    }

    pub fn notify_for(&self, text: &str, duration_ms: u32) {
        self.notify_for_at(text, duration_ms, Instant::now());
    }

    pub fn notify_at(&self, message: &str, now: Instant) {
        self.notify_for_at(message, TOAST_DEFAULT_MS, now);
    }

    pub fn notify_for_at(&self, text: &str, duration_ms: u32, now: Instant) {
        let Some(clean) = sanitize_notification(text) else {
            return;
        };
        let lifetime = resolve_toast_lifetime(duration_ms);
        let mut toasts = self.toasts.lock().unwrap_or_else(|e| e.into_inner());
        toasts.retain(|t| now.saturating_duration_since(t.created) < t.lifetime);
        while toasts.len() >= MAX_TOASTS {
            toasts.pop_front();
        }
        toasts.push_back(Toast {
            text: Arc::from(clean),
            created: now,
            lifetime,
        });
        self.has_toasts.store(true, Ordering::Release);
    }

    pub fn render(&self, surface: &Overlay) {
        self.render_at(surface, Instant::now());
    }

    pub fn render_at(&self, surface: &Overlay, now: Instant) {
        self.render_with_hooks_at(surface, now, &mut RenderHooks::default());
    }

    pub fn render_with_hooks(&self, surface: &Overlay, hooks: &mut RenderHooks<'_>) {
        self.render_with_hooks_at(surface, Instant::now(), hooks);
    }

    pub fn render_with_hooks_at(
        &self,
        surface: &Overlay,
        now: Instant,
        hooks: &mut RenderHooks<'_>,
    ) {
        if hooks.release_file.is_some() || hooks.release_memory.is_some() {
            for eviction in self.take_pending_evictions() {
                match eviction {
                    TextureEviction::File(path) => {
                        if let Some(cb) = hooks.release_file.as_deref_mut() {
                            cb(&path);
                        }
                    }
                    TextureEviction::Memory(key) => {
                        if let Some(cb) = hooks.release_memory.as_deref_mut() {
                            cb(key);
                        }
                    }
                }
            }
        }

        let active_toasts = self.collect_active_toasts(now);
        let vw = surface.width;
        let vh = surface.height;
        if !vw.is_finite() || !vh.is_finite() || vw <= 0.0 || vh <= 0.0 {
            return;
        }

        if self.has_committed.load(Ordering::Acquire) {
            let snapshot = self
                .commands
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .committed
                .clone();
            let mut scales: Vec<(f32, f32)> = Vec::new();
            for cmd in snapshot {
                match cmd {
                    Command::Rect { x, y, w, h, rgba } => {
                        let [r, g, b, a] = unpack_rgba(rgba);
                        unsafe {
                            (surface.rect)(
                                surface.ctx,
                                x * vw,
                                y * vh,
                                w * vw,
                                h * vh,
                                r,
                                g,
                                b,
                                a,
                                0.0,
                            );
                        }
                    }
                    Command::Text {
                        x,
                        y,
                        size,
                        rgba,
                        align,
                        text,
                    } => {
                        let [r, g, b, a] = unpack_rgba(rgba);
                        let known = scales.iter().find(|(of, _)| *of == size);
                        let scale = known.map_or_else(|| text_scale(surface, size), |known| known.1);
                        if known.is_none() {
                            scales.push((size, scale));
                        }
                        unsafe {
                            (surface.text)(
                                surface.ctx,
                                x * vw,
                                y * vh,
                                Utf8::new(&text),
                                scale,
                                r,
                                g,
                                b,
                                a,
                                align,
                            );
                        }
                    }
                    Command::Image {
                        tex_id,
                        x,
                        y,
                        w,
                        h,
                        opacity,
                    } => {
                        let Some(entry) = self.lookup_texture(tex_id) else {
                            continue;
                        };
                        let pw = w * vw;
                        let ph = if h <= 0.0 {
                            pw * (entry.height as f32 / entry.width as f32)
                        } else {
                            h * vh
                        };
                        match entry.source {
                            TextureSource::File { path, .. } => {
                                let _ = unsafe {
                                    (surface.image)(
                                        surface.ctx,
                                        Utf8::new(&path),
                                        x * vw,
                                        y * vh,
                                        pw,
                                        ph,
                                        1.0,
                                        1.0,
                                        1.0,
                                        opacity,
                                    )
                                };
                            }
                            TextureSource::Memory { key, bytes } => {
                                if let Some(cb) = hooks.image_memory.as_deref_mut() {
                                    cb(key, &bytes, x * vw, y * vh, pw, ph, [1.0, 1.0, 1.0, opacity]);
                                }
                            }
                        }
                    }
                    Command::ImageAdd {
                        tex_id,
                        x,
                        y,
                        w,
                        h,
                        rgba_overdrive,
                    } => {
                        let Some(entry) = self.lookup_texture(tex_id) else {
                            continue;
                        };
                        let pw = w * vw;
                        let ph = if h <= 0.0 {
                            pw * (entry.height as f32 / entry.width as f32)
                        } else {
                            h * vh
                        };
                        let tint = unpack_rgba_overdrive(rgba_overdrive);
                        match entry.source {
                            TextureSource::File { path, .. } => {
                                if let Some(cb) = hooks.image_add.as_deref_mut() {
                                    cb(&path, x * vw, y * vh, pw, ph, tint);
                                } else {
                                    let _ = unsafe {
                                        (surface.image)(
                                            surface.ctx,
                                            Utf8::new(&path),
                                            x * vw,
                                            y * vh,
                                            pw,
                                            ph,
                                            tint[0].clamp(0.0, 1.0),
                                            tint[1].clamp(0.0, 1.0),
                                            tint[2].clamp(0.0, 1.0),
                                            tint[3],
                                        )
                                    };
                                }
                            }
                            TextureSource::Memory { key, bytes } => {
                                if let Some(cb) = hooks.image_memory_add.as_deref_mut() {
                                    cb(key, &bytes, x * vw, y * vh, pw, ph, tint);
                                } else if let Some(cb) = hooks.image_memory.as_deref_mut() {
                                    cb(
                                        key,
                                        &bytes,
                                        x * vw,
                                        y * vh,
                                        pw,
                                        ph,
                                        [
                                            tint[0].clamp(0.0, 1.0),
                                            tint[1].clamp(0.0, 1.0),
                                            tint[2].clamp(0.0, 1.0),
                                            tint[3],
                                        ],
                                    );
                                }
                            }
                        }
                    }
                    Command::Line {
                        x1,
                        y1,
                        x2,
                        y2,
                        thickness,
                        rgba,
                    } => {
                        let [r, g, b, a] = unpack_rgba(rgba);
                        let px_thick = (thickness * vh).clamp(1.0, 64.0);
                        unsafe {
                            (surface.line)(
                                surface.ctx,
                                x1 * vw,
                                y1 * vh,
                                x2 * vw,
                                y2 * vh,
                                r,
                                g,
                                b,
                                a,
                                px_thick,
                            );
                        }
                    }
                    Command::Circle { cx, cy, r, rgba } => {
                        let [cr, cg, cb_, ca] = unpack_rgba(rgba);
                        let pr = r * vh;
                        if let Some(cb) = hooks.circle.as_deref_mut() {
                            cb(cx * vw, cy * vh, pr, [cr, cg, cb_, ca]);
                        } else {
                            unsafe {
                                (surface.rect)(
                                    surface.ctx,
                                    cx * vw - pr,
                                    cy * vh - pr,
                                    pr * 2.0,
                                    pr * 2.0,
                                    cr,
                                    cg,
                                    cb_,
                                    ca,
                                    pr,
                                );
                            }
                        }
                    }
                }
            }
        }

        if !active_toasts.is_empty() {
            render_toasts(surface, vw, vh, &active_toasts);
        }
    }

    pub fn lookup_texture(&self, tex_id: i32) -> Option<TextureInfo> {
        let idx = usize::try_from(tex_id.checked_sub(1)?).ok()?;
        self.textures
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .get(idx)
            .and_then(|slot| slot.clone())
    }

    fn collect_active_toasts(&self, now: Instant) -> Vec<(Arc<str>, f32)> {
        if !self.has_toasts.load(Ordering::Acquire) {
            return Vec::new();
        }
        let mut toasts = self.toasts.lock().unwrap_or_else(|e| e.into_inner());
        toasts.retain(|t| now.saturating_duration_since(t.created) < t.lifetime);
        let has_any = !toasts.is_empty();
        self.has_toasts.store(has_any, Ordering::Release);
        if !has_any {
            return Vec::new();
        }
        toasts
            .iter()
            .filter_map(|t| {
                let fade = toast_fade_alpha(now.saturating_duration_since(t.created), t.lifetime);
                (fade > 0.0).then(|| (Arc::clone(&t.text), fade))
            })
            .collect()
    }
}

#[allow(dead_code)]
impl Client {
    pub fn new(shared: Arc<Draw2d>, jail_root: PathBuf, base_dir: PathBuf) -> Self {
        Self {
            shared,
            jail_root,
            base_dir,
        }
    }

    pub fn rect(&self, x: f32, y: f32, w: f32, h: f32, rgba: u32) {
        self.shared.rect(x, y, w, h, rgba);
    }

    pub fn text(&self, x: f32, y: f32, size: f32, rgba: u32, align: i32, text: &str) {
        self.shared.text(x, y, size, rgba, align, text);
    }

    pub fn line(&self, x1: f32, y1: f32, x2: f32, y2: f32, thickness: f32, rgba: u32) {
        self.shared.line(x1, y1, x2, y2, thickness, rgba);
    }

    pub fn circle(&self, cx: f32, cy: f32, r: f32, rgba: u32) {
        self.shared.circle(cx, cy, r, rgba);
    }

    pub fn create_texture(&self, data: impl AsRef<[u8]>) -> i32 {
        self.shared
            .create_texture(&self.jail_root, &self.base_dir, data)
    }

    pub fn create_texture_memory(&self, bytes: &[u8]) -> i32 {
        self.shared.create_texture_memory(bytes)
    }

    pub fn release_texture(&self, id: i32) -> bool {
        self.shared.release_texture(id)
    }

    pub fn draw_image(&self, tex_id: i32, x: f32, y: f32, w: f32, h: f32, opacity: f32) {
        self.shared.draw_image(tex_id, x, y, w, h, opacity);
    }

    pub fn draw_image_add(
        &self,
        id: i32,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        rgba_overdrive: u32,
    ) {
        self.shared
            .draw_image_add(id, x, y, w, h, rgba_overdrive);
    }

    pub fn notify(&self, message: &str) {
        self.shared.notify(message);
    }

    pub fn notify_for(&self, text: &str, duration_ms: u32) {
        self.shared.notify_for(text, duration_ms);
    }
}

/// The overlay's scale for text of a mod's `size`: the one that draws `SAMPLE` as wide as ViceHook
/// does. The overlay changes fonts with the scale and the picture's height, so every step measures
/// at the scale it would draw.
pub fn text_scale(surface: &Overlay, size: f32) -> f32 {
    let want = SAMPLE_EM * size * surface.height;
    let mut scale = (size * surface.height / 16.0).clamp(0.25, MAX_TEXT_SCALE);
    let mut best = (f32::INFINITY, scale);
    for _ in 0..4 {
        let mut width = 0.0;
        unsafe {
            (surface.measure)(
                surface.ctx,
                Utf8::new(SAMPLE),
                scale,
                &mut width,
                std::ptr::null_mut(),
            );
        }
        if !width.is_finite() || width <= 0.0 {
            break;
        }
        let miss = (width - want).abs();
        if miss < best.0 {
            best = (miss, scale);
        }
        scale = (scale * want / width).clamp(0.25, MAX_TEXT_SCALE);
    }
    best.1
}

fn unpack_rgba(rgba: u32) -> [f32; 4] {
    [
        ((rgba >> 24) & 0xFF) as f32 / 255.0,
        ((rgba >> 16) & 0xFF) as f32 / 255.0,
        ((rgba >> 8) & 0xFF) as f32 / 255.0,
        (rgba & 0xFF) as f32 / 255.0,
    ]
}

fn unpack_rgba_overdrive(rgba: u32) -> [f32; 4] {
    [
        (((rgba >> 24) & 0xFF) as f32 / 255.0) * 2.0,
        (((rgba >> 16) & 0xFF) as f32 / 255.0) * 2.0,
        (((rgba >> 8) & 0xFF) as f32 / 255.0) * 2.0,
        (rgba & 0xFF) as f32 / 255.0,
    ]
}

fn resolve_toast_lifetime(duration_ms: u32) -> Duration {
    let ms = if duration_ms == 0 {
        TOAST_DEFAULT_MS
    } else {
        duration_ms.clamp(TOAST_MIN_MS, TOAST_MAX_MS)
    };
    Duration::from_millis(u64::from(ms))
}

fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn sanitize_notification(raw: &str) -> Option<String> {
    let mut cleaned = String::with_capacity(raw.len().min(MAX_TOAST_BYTES));
    let mut prev_cr = false;
    for ch in raw.chars() {
        if ch == '\n' && prev_cr {
            prev_cr = false;
            continue;
        }
        prev_cr = ch == '\r';
        let out = if ch == '\r' || ch == '\n' {
            ' '
        } else if ch.is_control() {
            continue;
        } else {
            ch
        };
        if cleaned.is_empty() && out.is_whitespace() {
            continue;
        }
        if cleaned.len() + out.len_utf8() > MAX_TOAST_BYTES {
            break;
        }
        cleaned.push(out);
    }
    let trimmed_len = cleaned.trim_end().len();
    if trimmed_len == 0 {
        None
    } else {
        cleaned.truncate(trimmed_len);
        Some(cleaned)
    }
}

fn toast_fade_alpha(elapsed: Duration, lifetime: Duration) -> f32 {
    if elapsed >= lifetime {
        return 0.0;
    }
    let total = lifetime.as_secs_f64();
    let fade_window = TOAST_FADE_WINDOW_SECS.min(total);
    let fade_start = total - fade_window;
    let age = elapsed.as_secs_f64();
    if age <= fade_start {
        1.0
    } else {
        ((total - age) / fade_window).clamp(0.0, 1.0) as f32
    }
}

fn render_toasts(surface: &Overlay, vw: f32, vh: f32, toasts: &[(Arc<str>, f32)]) {
    struct MeasuredToast<'a> {
        text: &'a str,
        fade: f32,
        card_w: f32,
        card_h: f32,
        text_w: f32,
        text_h: f32,
    }

    let ui_scale = (vh / 1080.0).clamp(0.5, 3.0);
    let margin_x = (24.0 * ui_scale).round();
    let margin_bottom = (24.0 * ui_scale).round();
    let gap_y = (8.0 * ui_scale).round();
    let bar_w = (4.0 * ui_scale).round().max(2.0);
    let pad_x = (12.0 * ui_scale).round();
    let pad_y = (8.0 * ui_scale).round();
    let radius = (4.0 * ui_scale).round();
    let max_card_w = (vw - margin_x * 2.0).max(80.0);
    let min_card_w = (160.0 * ui_scale).min(max_card_w);
    let can_clip = (surface.size as usize) >= size_of::<Overlay>();

    let mut measured = Vec::with_capacity(toasts.len());
    let mut total_h = 0.0_f32;
    for (idx, (text, fade)) in toasts.iter().enumerate() {
        let mut text_w = 0.0_f32;
        let mut text_h = 0.0_f32;
        unsafe {
            (surface.measure)(surface.ctx, Utf8::new(text), 1.0, &mut text_w, &mut text_h);
        }
        if !text_h.is_finite() || text_h <= 0.0 {
            text_h = (16.0 * ui_scale).round().max(12.0);
        }
        if !text_w.is_finite() || text_w <= 0.0 {
            text_w = (text.chars().count() as f32 * 8.0 * ui_scale)
                .round()
                .max(40.0);
        }
        let card_h = (text_h + pad_y * 2.0).round();
        let card_w = (bar_w + pad_x * 2.0 + text_w)
            .round()
            .clamp(min_card_w, max_card_w);
        if idx > 0 {
            total_h += gap_y;
        }
        total_h += card_h;
        measured.push(MeasuredToast {
            text,
            fade: *fade,
            card_w,
            card_h,
            text_w,
            text_h,
        });
    }

    let mut y = vh - margin_bottom - total_h;
    for item in measured {
        let bg_a = TOAST_BG_ALPHA * item.fade;
        let fg_a = item.fade;
        unsafe {
            (surface.rect)(
                surface.ctx,
                margin_x,
                y,
                item.card_w,
                item.card_h,
                0.06,
                0.06,
                0.08,
                bg_a,
                radius,
            );
            (surface.rect)(
                surface.ctx,
                margin_x,
                y,
                bar_w,
                item.card_h,
                0.86,
                0.12,
                0.28,
                fg_a,
                0.0,
            );
        }
        let text_x = margin_x + bar_w + pad_x;
        let text_y = (y + (item.card_h - item.text_h) * 0.5).round();
        let avail_w = (item.card_w - bar_w - pad_x * 2.0).max(1.0);
        let clipped = can_clip && item.text_w > avail_w;
        if clipped {
            unsafe {
                (surface.push_clip)(surface.ctx, text_x, y, avail_w, item.card_h);
            }
        }
        unsafe {
            (surface.text)(
                surface.ctx,
                text_x,
                text_y,
                Utf8::new(item.text),
                1.0,
                0.96,
                0.96,
                0.97,
                fg_a,
                0,
            );
        }
        if clipped {
            unsafe {
                (surface.pop_clip)(surface.ctx);
            }
        }
        y += item.card_h + gap_y;
    }
}

fn is_image_magic(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\x89PNG\r\n\x1a\n")
        || bytes.starts_with(&[0xFF, 0xD8])
        || bytes.starts_with(b"BM")
        || bytes.starts_with(b"GIF87a")
        || bytes.starts_with(b"GIF89a")
        || (bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP")
}

fn parse_image_dimensions_bytes(bytes: &[u8]) -> Option<(u32, u32)> {
    let (width, height) = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        parse_png_dimensions(bytes)?
    } else if bytes.starts_with(&[0xFF, 0xD8]) {
        let limit = bytes.len().min(MAX_JPEG_SCAN_BYTES as usize);
        parse_jpeg_dimensions(io::Cursor::new(&bytes[..limit]))?
    } else if bytes.starts_with(b"BM") {
        parse_bmp_dimensions(bytes)?
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        parse_gif_dimensions(bytes)?
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        parse_webp_dimensions(bytes)?
    } else {
        return None;
    };

    if !(1..=MAX_TEXTURE_DIM).contains(&width) || !(1..=MAX_TEXTURE_DIM).contains(&height) {
        return None;
    }
    Some((width, height))
}

fn parse_image_dimensions(path: &Path) -> Option<(u32, u32)> {
    let mut file = File::open(path).ok()?;
    let mut header = [0_u8; 32];
    let mut n = 0;
    while n < header.len() {
        match file.read(&mut header[n..]) {
            Ok(0) => break,
            Ok(read) => n += read,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return None,
        }
    }
    let prefix = &header[..n];
    let (width, height) = if prefix.starts_with(b"\x89PNG\r\n\x1a\n") {
        parse_png_dimensions(prefix)?
    } else if prefix.starts_with(&[0xFF, 0xD8]) {
        let chained = io::Cursor::new(prefix).chain(file.take(MAX_JPEG_SCAN_BYTES));
        parse_jpeg_dimensions(BufReader::new(chained))?
    } else if prefix.starts_with(b"BM") {
        parse_bmp_dimensions(prefix)?
    } else if prefix.starts_with(b"GIF87a") || prefix.starts_with(b"GIF89a") {
        parse_gif_dimensions(prefix)?
    } else if prefix.len() >= 12 && &prefix[0..4] == b"RIFF" && &prefix[8..12] == b"WEBP" {
        parse_webp_dimensions(prefix)?
    } else {
        return None;
    };

    if !(1..=MAX_TEXTURE_DIM).contains(&width) || !(1..=MAX_TEXTURE_DIM).contains(&height) {
        return None;
    }
    Some((width, height))
}

fn parse_png_dimensions(b: &[u8]) -> Option<(u32, u32)> {
    if b.len() < 24 {
        return None;
    }
    let ihdr_len = u32::from_be_bytes([b[8], b[9], b[10], b[11]]);
    if ihdr_len != 13 || &b[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes([b[16], b[17], b[18], b[19]]);
    let height = u32::from_be_bytes([b[20], b[21], b[22], b[23]]);
    Some((width, height))
}

fn parse_jpeg_dimensions(mut reader: impl Read) -> Option<(u32, u32)> {
    let mut soi = [0_u8; 2];
    reader.read_exact(&mut soi).ok()?;
    if soi != [0xFF, 0xD8] {
        return None;
    }

    loop {
        let mut byte = [0_u8; 1];
        reader.read_exact(&mut byte).ok()?;
        if byte[0] != 0xFF {
            return None;
        }
        let marker = loop {
            reader.read_exact(&mut byte).ok()?;
            if byte[0] != 0xFF {
                break byte[0];
            }
        };

        match marker {
            0x00 | 0xD9 | 0xDA => return None,
            0x01 | 0xD0..=0xD8 => continue,
            _ => {}
        }

        let mut len_bytes = [0_u8; 2];
        reader.read_exact(&mut len_bytes).ok()?;
        let seg_len = usize::from(u16::from_be_bytes(len_bytes));
        if seg_len < 2 {
            return None;
        }
        let payload_len = seg_len - 2;

        if matches!(marker, 0xC0..=0xC2) {
            if payload_len < 5 {
                return None;
            }
            let mut sof = [0_u8; 5];
            reader.read_exact(&mut sof).ok()?;
            let tail = (payload_len - 5) as u64;
            if tail > 0 {
                let skipped = io::copy(&mut (&mut reader).take(tail), &mut io::sink()).ok()?;
                if skipped != tail {
                    return None;
                }
            }
            let height = u32::from(u16::from_be_bytes([sof[1], sof[2]]));
            let width = u32::from(u16::from_be_bytes([sof[3], sof[4]]));
            return Some((width, height));
        }

        let want = payload_len as u64;
        let skipped = io::copy(&mut (&mut reader).take(want), &mut io::sink()).ok()?;
        if skipped != want {
            return None;
        }
    }
}

fn parse_bmp_dimensions(b: &[u8]) -> Option<(u32, u32)> {
    if b.len() < 22 {
        return None;
    }
    let dib_size = u32::from_le_bytes([b[14], b[15], b[16], b[17]]);
    if dib_size == 12 {
        let width = u32::from(u16::from_le_bytes([b[18], b[19]]));
        let height = u32::from(u16::from_le_bytes([b[20], b[21]]));
        return Some((width, height));
    }
    if b.len() < 26 || (dib_size < 40 && dib_size != 16) {
        return None;
    }
    let raw_w = i32::from_le_bytes([b[18], b[19], b[20], b[21]]);
    let raw_h = i32::from_le_bytes([b[22], b[23], b[24], b[25]]);
    if raw_w <= 0 || raw_h == 0 {
        return None;
    }
    let width = u32::try_from(raw_w).ok()?;
    let height = raw_h.unsigned_abs();
    Some((width, height))
}

fn parse_gif_dimensions(b: &[u8]) -> Option<(u32, u32)> {
    if b.len() < 10 {
        return None;
    }
    let width = u32::from(u16::from_le_bytes([b[6], b[7]]));
    let height = u32::from(u16::from_le_bytes([b[8], b[9]]));
    Some((width, height))
}

fn parse_webp_dimensions(b: &[u8]) -> Option<(u32, u32)> {
    if b.len() < 20 {
        return None;
    }
    let chunk = &b[12..16];
    let chunk_len = u32::from_le_bytes([b[16], b[17], b[18], b[19]]);
    match chunk {
        b"VP8 " => {
            if b.len() < 30 || chunk_len < 10 {
                return None;
            }
            if (b[20] & 1) != 0 || b[23..26] != [0x9D, 0x01, 0x2A] {
                return None;
            }
            let width = u32::from(u16::from_le_bytes([b[26], b[27]]) & 0x3FFF);
            let height = u32::from(u16::from_le_bytes([b[28], b[29]]) & 0x3FFF);
            Some((width, height))
        }
        b"VP8L" => {
            if b.len() < 25 || chunk_len < 5 || b[20] != 0x2F {
                return None;
            }
            let bits = u32::from_le_bytes([b[21], b[22], b[23], b[24]]);
            if (bits >> 29) != 0 {
                return None;
            }
            let width = (bits & 0x3FFF) + 1;
            let height = ((bits >> 14) & 0x3FFF) + 1;
            Some((width, height))
        }
        b"VP8X" => {
            if b.len() < 30 || chunk_len < 10 {
                return None;
            }
            let width = (u32::from(b[24]) | (u32::from(b[25]) << 8) | (u32::from(b[26]) << 16)) + 1;
            let height =
                (u32::from(b[27]) | (u32::from(b[28]) << 8) | (u32::from(b[29]) << 16)) + 1;
            Some((width, height))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[derive(Debug, PartialEq)]
    struct RecordedRect {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        rgba: [f32; 4],
        radius: f32,
    }

    #[derive(Debug, PartialEq)]
    struct RecordedText {
        x: f32,
        y: f32,
        text: String,
        scale: f32,
        rgba: [f32; 4],
        align: i32,
    }

    #[derive(Debug, PartialEq)]
    struct RecordedImage {
        path: String,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        rgba: [f32; 4],
    }

    #[derive(Debug, PartialEq)]
    struct RecordedLine {
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        rgba: [f32; 4],
        thickness: f32,
    }

    #[derive(Debug, PartialEq)]
    enum DrawOp {
        Rect(RecordedRect),
        Line(RecordedLine),
        Text(RecordedText),
        Image(RecordedImage),
    }

    #[derive(Default)]
    struct MockRecorder {
        ops: Vec<DrawOp>,
    }

    unsafe extern "C" fn mock_image_add(
        _: usize,
        _: Utf8,
        _: f32,
        _: f32,
        _: f32,
        _: f32,
        _: f32,
        _: f32,
        _: f32,
        _: f32,
    ) -> i32 {
        1
    }
    unsafe extern "C" fn mock_image_release(_: usize, _: Utf8) -> i32 {
        1
    }
    unsafe extern "C" fn mock_image_load_memory(
        _: usize,
        _: u64,
        _: *const u8,
        _: usize,
        _: *mut u32,
        _: *mut u32,
    ) -> i32 {
        1
    }
    unsafe extern "C" fn mock_image_draw_memory(
        _: usize,
        _: u64,
        _: f32,
        _: f32,
        _: f32,
        _: f32,
        _: f32,
        _: f32,
        _: f32,
        _: f32,
        _: i32,
    ) -> i32 {
        1
    }
    unsafe extern "C" fn mock_image_release_memory(_: usize, _: u64) -> i32 {
        1
    }
    unsafe extern "C" fn mock_canvas_update_rect(
        _: usize,
        _: u32,
        _: u32,
        _: u32,
        _: u32,
        _: u32,
        _: *const u8,
        _: usize,
        _: u32,
    ) -> i32 {
        1
    }
    unsafe extern "C" fn mock_canvas_draw_add(
        _: usize,
        _: u32,
        _: f32,
        _: f32,
        _: f32,
        _: f32,
        _: f32,
        _: f32,
        _: f32,
        _: f32,
    ) -> i32 {
        1
    }
    unsafe extern "C" fn mock_circle(_: usize, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32) {}
    unsafe extern "C" fn mock_triangle(_: usize, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32) {}
    unsafe extern "C" fn mock_rect_gradient(_: usize, _: f32, _: f32, _: f32, _: f32, _: *const [f32; 4]) {}
    unsafe extern "C" fn mock_draw_mesh(_: usize, _: u32, _: *const crate::mods::hud::MeshVertex, _: usize, _: *const u32, _: usize) {}

    impl MockRecorder {
        fn render_with(&mut self, width: f32, height: f32, draw: impl FnOnce(&Overlay)) {
            let surface = Overlay {
                size: size_of::<Overlay>() as u32,
                ctx: std::ptr::from_mut(self) as usize,
                width,
                height,
                rect: mock_rect,
                outline: mock_outline,
                line: mock_line,
                text: mock_text,
                measure: mock_measure,
                image: mock_image,
                push_clip: mock_push_clip,
                pop_clip: mock_pop_clip,
                canvas_create: mock_canvas_create,
                canvas_update: mock_canvas_update,
                canvas_draw: mock_canvas_draw,
                canvas_destroy: mock_canvas_destroy,
                image_add: mock_image_add,
                image_release: mock_image_release,
                image_load_memory: mock_image_load_memory,
                image_draw_memory: mock_image_draw_memory,
                image_release_memory: mock_image_release_memory,
                canvas_update_rect: mock_canvas_update_rect,
                canvas_draw_add: mock_canvas_draw_add,
                circle: mock_circle,
                triangle: mock_triangle,
                rect_gradient: mock_rect_gradient,
                draw_mesh: mock_draw_mesh,
            };
            draw(&surface);
        }
    }

    unsafe fn recorder<'a>(ctx: usize) -> &'a mut MockRecorder {
        unsafe { &mut *(ctx as *mut MockRecorder) }
    }

    unsafe extern "C" fn mock_rect(
        ctx: usize,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        r: f32,
        g: f32,
        b: f32,
        a: f32,
        radius: f32,
    ) {
        unsafe { recorder(ctx) }
            .ops
            .push(DrawOp::Rect(RecordedRect {
                x,
                y,
                w,
                h,
                rgba: [r, g, b, a],
                radius,
            }));
    }

    unsafe extern "C" fn mock_outline(
        _: usize,
        _: f32,
        _: f32,
        _: f32,
        _: f32,
        _: f32,
        _: f32,
        _: f32,
        _: f32,
        _: f32,
        _: f32,
    ) {
    }

    unsafe extern "C" fn mock_line(
        ctx: usize,
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        r: f32,
        g: f32,
        b: f32,
        a: f32,
        thickness: f32,
    ) {
        unsafe { recorder(ctx) }
            .ops
            .push(DrawOp::Line(RecordedLine {
                x1,
                y1,
                x2,
                y2,
                rgba: [r, g, b, a],
                thickness,
            }));
    }

    unsafe extern "C" fn mock_text(
        ctx: usize,
        x: f32,
        y: f32,
        value: Utf8,
        scale: f32,
        r: f32,
        g: f32,
        b: f32,
        a: f32,
        align: i32,
    ) {
        let s = unsafe { value.text(16384) }.unwrap_or("");
        unsafe { recorder(ctx) }
            .ops
            .push(DrawOp::Text(RecordedText {
                x,
                y,
                text: s.to_owned(),
                scale,
                rgba: [r, g, b, a],
                align,
            }));
    }

    unsafe extern "C" fn mock_measure(_: usize, value: Utf8, scale: f32, w: *mut f32, h: *mut f32) {
        let s = unsafe { value.text(16384) }.unwrap_or("");
        if let Some(out_w) = unsafe { w.as_mut() } {
            *out_w = s.chars().count() as f32 * 8.0 * scale;
        }
        if let Some(out_h) = unsafe { h.as_mut() } {
            *out_h = 16.0 * scale;
        }
    }

    unsafe extern "C" fn mock_image(
        ctx: usize,
        path: Utf8,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        r: f32,
        g: f32,
        b: f32,
        a: f32,
    ) -> i32 {
        let p = unsafe { path.text(16384) }.unwrap_or("");
        unsafe { recorder(ctx) }
            .ops
            .push(DrawOp::Image(RecordedImage {
                path: p.to_owned(),
                x,
                y,
                w,
                h,
                rgba: [r, g, b, a],
            }));
        1
    }

    unsafe extern "C" fn mock_push_clip(_: usize, _: f32, _: f32, _: f32, _: f32) {}
    unsafe extern "C" fn mock_pop_clip(_: usize) {}
    unsafe extern "C" fn mock_canvas_create(_: usize, _: u32, _: u32) -> u32 {
        0
    }
    unsafe extern "C" fn mock_canvas_update(
        _: usize,
        _: u32,
        _: *const u8,
        _: usize,
        _: u32,
    ) -> i32 {
        0
    }
    unsafe extern "C" fn mock_canvas_draw(
        _: usize,
        _: u32,
        _: f32,
        _: f32,
        _: f32,
        _: f32,
        _: f32,
        _: f32,
        _: f32,
        _: f32,
    ) -> i32 {
        0
    }
    unsafe extern "C" fn mock_canvas_destroy(_: usize, _: u32) {}

    fn minimal_png(width: u32, height: u32) -> Vec<u8> {
        let mut buf = Vec::with_capacity(29);
        buf.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        buf.extend_from_slice(&13_u32.to_be_bytes());
        buf.extend_from_slice(b"IHDR");
        buf.extend_from_slice(&width.to_be_bytes());
        buf.extend_from_slice(&height.to_be_bytes());
        buf.extend_from_slice(&[8, 6, 0, 0, 0]);
        buf
    }

    fn minimal_jpeg(sof_marker: u8, width: u16, height: u16) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(&[0xFF, 0xD8]);
        // Include a realistic APP0 JFIF segment ahead of SOF to verify segment skipping.
        buf.extend_from_slice(&[0xFF, 0xE0, 0x00, 0x07, b'J', b'F', b'I', b'F', 0x00]);
        buf.extend_from_slice(&[0xFF, 0xFF, sof_marker, 0x00, 0x08, 0x08]);
        buf.extend_from_slice(&height.to_be_bytes());
        buf.extend_from_slice(&width.to_be_bytes());
        buf.push(3);
        buf
    }

    fn minimal_bmp_info(width: i32, height: i32) -> Vec<u8> {
        let mut buf = vec![0_u8; 54];
        buf[0..2].copy_from_slice(b"BM");
        buf[14..18].copy_from_slice(&40_u32.to_le_bytes());
        buf[18..22].copy_from_slice(&width.to_le_bytes());
        buf[22..26].copy_from_slice(&height.to_le_bytes());
        buf
    }

    fn minimal_bmp_core(width: u16, height: u16) -> Vec<u8> {
        let mut buf = vec![0_u8; 26];
        buf[0..2].copy_from_slice(b"BM");
        buf[14..18].copy_from_slice(&12_u32.to_le_bytes());
        buf[18..20].copy_from_slice(&width.to_le_bytes());
        buf[20..22].copy_from_slice(&height.to_le_bytes());
        buf
    }

    fn minimal_gif(width: u16, height: u16) -> Vec<u8> {
        let mut buf = Vec::with_capacity(14);
        buf.extend_from_slice(b"GIF89a");
        buf.extend_from_slice(&width.to_le_bytes());
        buf.extend_from_slice(&height.to_le_bytes());
        buf.extend_from_slice(&[0x80, 0x00, 0x00, 0x3B]);
        buf
    }

    fn minimal_webp_vp8(width: u16, height: u16) -> Vec<u8> {
        let mut buf = Vec::with_capacity(30);
        buf.extend_from_slice(b"RIFF");
        buf.extend_from_slice(&22_u32.to_le_bytes());
        buf.extend_from_slice(b"WEBP");
        buf.extend_from_slice(b"VP8 ");
        buf.extend_from_slice(&10_u32.to_le_bytes());
        buf.extend_from_slice(&[0x00, 0x00, 0x00, 0x9D, 0x01, 0x2A]);
        buf.extend_from_slice(&(width & 0x3FFF).to_le_bytes());
        buf.extend_from_slice(&(height & 0x3FFF).to_le_bytes());
        buf
    }

    fn minimal_webp_vp8l(width: u32, height: u32) -> Vec<u8> {
        let mut buf = Vec::with_capacity(25);
        buf.extend_from_slice(b"RIFF");
        buf.extend_from_slice(&17_u32.to_le_bytes());
        buf.extend_from_slice(b"WEBP");
        buf.extend_from_slice(b"VP8L");
        buf.extend_from_slice(&5_u32.to_le_bytes());
        buf.push(0x2F);
        let packed = ((width - 1) & 0x3FFF) | (((height - 1) & 0x3FFF) << 14);
        buf.extend_from_slice(&packed.to_le_bytes());
        buf
    }

    fn minimal_webp_vp8x(width: u32, height: u32) -> Vec<u8> {
        let mut buf = Vec::with_capacity(30);
        buf.extend_from_slice(b"RIFF");
        buf.extend_from_slice(&22_u32.to_le_bytes());
        buf.extend_from_slice(b"WEBP");
        buf.extend_from_slice(b"VP8X");
        buf.extend_from_slice(&10_u32.to_le_bytes());
        buf.extend_from_slice(&[0x00, 0x00, 0x00, 0x00]);
        let wm1 = width - 1;
        let hm1 = height - 1;
        buf.extend_from_slice(&[wm1 as u8, (wm1 >> 8) as u8, (wm1 >> 16) as u8]);
        buf.extend_from_slice(&[hm1 as u8, (hm1 >> 8) as u8, (hm1 >> 16) as u8]);
        buf
    }

    #[test]
    fn double_buffered_tick_lifecycle_hides_staging_clears_empty_ticks_and_caps_at_4096() {
        let draw2d = Draw2d::new();
        let now = Instant::now();
        let mut rec = MockRecorder::default();

        draw2d.begin_tick();
        draw2d.rect(0.1, 0.2, 0.3, 0.4, 0xFF00_00FF);
        draw2d.text(0.5, 0.5, 0.02, 0x00FF_00FF, 1, "staged");
        assert!(!draw2d.has_content_at(now));
        rec.render_with(1000.0, 800.0, |s| draw2d.render_at(s, now));
        assert!(rec.ops.is_empty());

        draw2d.commit_tick();
        assert!(draw2d.has_content_at(now));
        rec.render_with(1000.0, 800.0, |s| draw2d.render_at(s, now));
        assert_eq!(rec.ops.len(), 2);

        // Staged commands on the next tick do not overwrite the committed snapshot until commit.
        draw2d.begin_tick();
        draw2d.rect(0.0, 0.0, 1.0, 1.0, 0x0000_FFFF);
        rec.ops.clear();
        rec.render_with(1000.0, 800.0, |s| draw2d.render_at(s, now));
        assert_eq!(rec.ops.len(), 2);
        assert!(matches!(&rec.ops[1], DrawOp::Text(t) if t.text == "staged"));

        // An empty tick clears the previous committed snapshot cleanly.
        draw2d.begin_tick();
        draw2d.commit_tick();
        assert!(!draw2d.has_content_at(now));
        rec.ops.clear();
        rec.render_with(1000.0, 800.0, |s| draw2d.render_at(s, now));
        assert!(rec.ops.is_empty());

        // Per-tick command queue is bounded at 4096 entries.
        draw2d.begin_tick();
        for i in 0..4100_u32 {
            draw2d.rect((i % 100) as f32 * 0.01, 0.0, 0.01, 0.01, 0xFFFF_FFFF);
        }
        draw2d.commit_tick();
        rec.ops.clear();
        rec.render_with(1000.0, 800.0, |s| draw2d.render_at(s, now));
        assert_eq!(rec.ops.len(), MAX_COMMANDS_PER_TICK);

        draw2d.clear();
        assert!(!draw2d.has_content_at(now));
    }

    #[test]
    fn normalized_coordinates_colors_culling_alignment_and_text_scaling_map_to_overlay() {
        let draw2d = Draw2d::new();
        let now = Instant::now();

        draw2d.begin_tick();
        // Culled rect inputs: alpha 0, non-finite coordinates, and non-positive extents.
        let culled_rects = [
            ("alpha_zero", 0.1, 0.1, 0.2, 0.2, 0xFF00_0000_u32),
            ("nan_x", f32::NAN, 0.1, 0.2, 0.2, 0xFFFF_FFFF),
            ("inf_y", 0.1, f32::INFINITY, 0.2, 0.2, 0xFFFF_FFFF),
            ("zero_w", 0.1, 0.1, 0.0, 0.2, 0xFFFF_FFFF),
            ("neg_h", 0.1, 0.1, 0.2, -0.1, 0xFFFF_FFFF),
        ];
        for (_name, x, y, w, h, rgba) in culled_rects {
            draw2d.rect(x, y, w, h, rgba);
        }

        // Culled text inputs: empty, alpha 0, non-finite, and non-positive size.
        let culled_texts = [
            ("empty", 0.1, 0.1, 0.02, 0xFFFF_FFFF_u32, ""),
            ("alpha_zero", 0.1, 0.1, 0.02, 0xFFFF_FF00, "hidden"),
            ("nan_y", 0.1, f32::NAN, 0.02, 0xFFFF_FFFF, "nan"),
            ("zero_size", 0.1, 0.1, 0.0, 0xFFFF_FFFF, "zero"),
            ("neg_size", 0.1, 0.1, -0.02, 0xFFFF_FFFF, "neg"),
        ];
        for (_name, x, y, size, rgba, text) in culled_texts {
            draw2d.text(x, y, size, rgba, 0, text);
        }

        draw2d.rect(0.25, 0.5, 0.125, 0.25, 0xFF80_00CC);

        // Text alignment & size -> scale clamping on an 800px-tall viewport. The sample is 20.764 em
        // wide, and 43 characters of 8 px at scale 1 here: size * 800 * 20.764 / 344.
        let text_cases = [
            (0.02_f32, 0, "left", 0.9658_f32, 0),
            (0.001, 1, "center_min", 0.25, 1),
            (0.20, 2, "right_large", 9.6577, 2),
            (0.50, 2, "right_max", 16.0, 2),
            (0.04, 7, "unknown_pos", 1.9315, 0),
            (0.04, -3, "unknown_neg", 1.9315, 0),
        ];
        for (size, align, label, _, _) in text_cases {
            draw2d.text(0.5, 0.25, size, 0x00FF_80FF, align, label);
        }

        // Multi-byte UTF-8 string straddling the 1024-byte cap must truncate on a char boundary.
        let mut overlong = "a".repeat(MAX_TEXT_BYTES - 1);
        overlong.push('é'); // 2 bytes in UTF-8 -> 1025 bytes total.
        draw2d.text(0.0, 0.0, 0.02, 0xFFFF_FFFF, 0, &overlong);

        draw2d.commit_tick();

        let mut rec = MockRecorder::default();
        rec.render_with(1600.0, 800.0, |s| draw2d.render_at(s, now));
        assert_eq!(rec.ops.len(), 1 + text_cases.len() + 1);

        assert_eq!(
            rec.ops[0],
            DrawOp::Rect(RecordedRect {
                x: 400.0,
                y: 400.0,
                w: 200.0,
                h: 200.0,
                rgba: [1.0, 128.0 / 255.0, 0.0, 204.0 / 255.0],
                radius: 0.0,
            })
        );

        for (idx, (_, _, label, want_scale, want_align)) in text_cases.into_iter().enumerate() {
            let DrawOp::Text(got) = &rec.ops[1 + idx] else {
                panic!("text case {label}: got {:?}", rec.ops[1 + idx]);
            };
            assert!(
                (got.scale - want_scale).abs() < 1e-3,
                "text case {label}: scale {}",
                got.scale
            );
            assert_eq!(
                *got,
                RecordedText {
                    x: 800.0,
                    y: 200.0,
                    text: label.to_owned(),
                    scale: got.scale,
                    rgba: [0.0, 1.0, 128.0 / 255.0, 1.0],
                    align: want_align,
                },
                "text case {label}"
            );
        }

        match &rec.ops[1 + text_cases.len()] {
            DrawOp::Text(t) => assert_eq!(t.text.len(), MAX_TEXT_BYTES - 1),
            other => panic!("expected truncated text op, got {other:?}"),
        }
    }

    #[test]
    fn texture_registry_enforces_path_jail_parses_headers_deduplicates_and_preserves_aspect() {
        let temp = tempfile::tempdir().unwrap();
        let jail = temp.path().join("jail");
        let base = jail.join("mod_a");
        let sub = base.join("assets");
        let outside = temp.path().join("outside");
        fs::create_dir_all(&sub).unwrap();
        fs::create_dir_all(&outside).unwrap();

        let outside_png = outside.join("secret.png");
        fs::write(&outside_png, minimal_png(32, 32)).unwrap();
        std::os::unix::fs::symlink(&outside_png, sub.join("escape_link.png")).unwrap();

        let shared = Arc::new(Draw2d::new());
        let client = shared.client(jail.clone(), base.clone());

        let long_path = format!("{}.png", "x".repeat(MAX_PATH_BYTES));
        let escape_cases = [
            ("dotdot_escape", "../../outside/secret.png"),
            ("abs_outside", outside_png.to_str().unwrap()),
            ("symlink_outside", "assets/escape_link.png"),
            ("missing_file", "assets/does_not_exist.png"),
            ("directory", "assets"),
            ("embedded_nul", "assets/bad\0.png"),
            ("empty_path", ""),
            ("over_1024_bytes", long_path.as_str()),
        ];
        for (name, bad_path) in escape_cases {
            assert_eq!(client.create_texture(bad_path), -1, "jail case {name}");
        }

        let valid_formats: [(&str, Vec<u8>, (u32, u32)); 10] = [
            ("icon.png", minimal_png(100, 50), (100, 50)),
            ("photo_sof0.jpg", minimal_jpeg(0xC0, 120, 60), (120, 60)),
            ("photo_sof1.jpg", minimal_jpeg(0xC1, 96, 48), (96, 48)),
            ("photo_sof2.jpg", minimal_jpeg(0xC2, 80, 40), (80, 40)),
            ("bottom_up.bmp", minimal_bmp_info(64, 32), (64, 32)),
            ("top_down.bmp", minimal_bmp_info(64, -16), (64, 16)),
            ("os2_core.bmp", minimal_bmp_core(24, 12), (24, 12)),
            ("anim.gif", minimal_gif(50, 25), (50, 25)),
            ("lossy.webp", minimal_webp_vp8(64, 48), (64, 48)),
            ("lossless.webp", minimal_webp_vp8l(4096, 2048), (4096, 2048)),
        ];
        let mut ids = Vec::new();
        for (file_name, bytes, want_dims) in &valid_formats {
            let path = sub.join(file_name);
            fs::write(&path, bytes).unwrap();
            let id = client.create_texture(format!("assets/{file_name}"));
            assert!(id >= 1, "expected valid id for {file_name}, got {id}");
            let entry = shared.lookup_texture(id).unwrap();
            assert_eq!(
                (entry.width, entry.height),
                *want_dims,
                "dims for {file_name}"
            );
            ids.push(id);
        }

        let vp8x_path = sub.join("extended.webp");
        fs::write(&vp8x_path, minimal_webp_vp8x(200, 100)).unwrap();
        let vp8x_id = client.create_texture(vp8x_path.to_str().unwrap());
        assert_eq!(vp8x_id, ids.len() as i32 + 1);
        let vp8x_entry = shared.lookup_texture(vp8x_id).unwrap();
        assert_eq!((vp8x_entry.width, vp8x_entry.height), (200, 100));

        // Deduplication across backslash, relative dot, and canonical absolute spellings.
        let png_id = ids[0];
        assert_eq!(client.create_texture("assets\\icon.png"), png_id);
        assert_eq!(client.create_texture("./assets/icon.png"), png_id);
        assert_eq!(
            client.create_texture(sub.join("icon.png").to_str().unwrap()),
            png_id
        );

        // Invalid or out-of-range headers are rejected without consuming texture slots.
        let bad_headers: [(&str, Vec<u8>); 6] = [
            ("garbage.bin", b"not an image header".to_vec()),
            ("zero_w.png", minimal_png(0, 32)),
            ("over_w.png", minimal_png(4097, 32)),
            ("over_h.gif", minimal_gif(32, 4097)),
            (
                "trunc.png",
                b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0DIHDR".to_vec(),
            ),
            ("trunc.jpg", vec![0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x08, 0x08]),
        ];
        for (file_name, bytes) in bad_headers {
            fs::write(sub.join(file_name), bytes).unwrap();
            assert_eq!(
                client.create_texture(format!("assets/{file_name}")),
                -1,
                "bad header {file_name}"
            );
        }

        // Aspect-ratio preservation (`h <= 0.0`) and explicit height (`h > 0.0`) on 1920x1080.
        shared.begin_tick();
        for (tid, x, y, w, h, opacity) in [
            (0, 0.1_f32, 0.1_f32, 0.2_f32, 0.0_f32, 1.0_f32),
            (-1, 0.1, 0.1, 0.2, 0.0, 1.0),
            (png_id, 0.1, 0.1, 0.0, 0.0, 1.0),
            (png_id, 0.1, 0.1, 0.2, 0.0, 0.0),
            (png_id, 0.1, 0.1, 0.2, f32::NAN, 1.0),
        ] {
            client.draw_image(tid, x, y, w, h, opacity);
        }
        client.draw_image(png_id, 0.1, 0.2, 0.25, 0.0, 1.5);
        client.draw_image(png_id, 0.1, 0.2, 0.25, -1.0, 0.5);
        client.draw_image(png_id, 0.1, 0.2, 0.25, 0.1, 0.75);
        shared.commit_tick();

        let mut rec = MockRecorder::default();
        rec.render_with(1920.0, 1080.0, |s| shared.render_at(s, Instant::now()));
        assert_eq!(rec.ops.len(), 3);

        let canonical_icon = sub.join("icon.png").canonicalize().unwrap();
        let want_path = canonical_icon.to_str().unwrap().to_owned();
        assert_eq!(
            rec.ops[0],
            DrawOp::Image(RecordedImage {
                path: want_path.clone(),
                x: 192.0,
                y: 216.0,
                w: 480.0,
                h: 240.0,
                rgba: [1.0, 1.0, 1.0, 1.0],
            })
        );
        assert_eq!(
            rec.ops[1],
            DrawOp::Image(RecordedImage {
                path: want_path.clone(),
                x: 192.0,
                y: 216.0,
                w: 480.0,
                h: 240.0,
                rgba: [1.0, 1.0, 1.0, 0.5],
            })
        );
        assert_eq!(
            rec.ops[2],
            DrawOp::Image(RecordedImage {
                path: want_path,
                x: 192.0,
                y: 216.0,
                w: 480.0,
                h: 108.0,
                rgba: [1.0, 1.0, 1.0, 0.75],
            })
        );
    }

    #[test]
    fn texture_registry_caps_at_256_unique_files_while_allowing_existing_lookups() {
        let temp = tempfile::tempdir().unwrap();
        let jail = temp.path();
        let draw2d = Draw2d::new();
        let png = minimal_png(16, 16);

        for i in 1..=MAX_TEXTURES {
            let name = format!("t_{i}.png");
            fs::write(jail.join(&name), &png).unwrap();
            assert_eq!(draw2d.create_texture(jail, jail, &name), i as i32);
        }

        fs::write(jail.join("overflow.png"), &png).unwrap();
        assert_eq!(draw2d.create_texture(jail, jail, "overflow.png"), -1);
        assert_eq!(draw2d.create_texture(jail, jail, "t_1.png"), 1);
        assert_eq!(
            draw2d.create_texture(jail, jail, "t_256.png"),
            MAX_TEXTURES as i32
        );
    }

    #[test]
    fn corner_notifications_sanitize_evict_above_5_fade_linearly_at_4_75s_and_expire_at_5s() {
        let draw2d = Draw2d::new();
        let t0 = Instant::now();

        for ignored in ["", "   ", "\0\x01\x1F", "\r\n\t\0"] {
            draw2d.notify_at(ignored, t0);
        }
        assert!(!draw2d.has_content_at(t0));

        for i in 1..=7 {
            draw2d.notify_at(&format!("toast {i}"), t0);
        }
        assert!(draw2d.has_content_at(t0));

        let mut rec = MockRecorder::default();
        rec.render_with(1920.0, 1080.0, |s| {
            draw2d.render_at(s, t0 + Duration::from_millis(4500));
        });
        let texts_at_4_5: Vec<&RecordedText> = rec
            .ops
            .iter()
            .filter_map(|op| match op {
                DrawOp::Text(t) => Some(t),
                _ => None,
            })
            .collect();
        assert_eq!(texts_at_4_5.len(), MAX_TOASTS);
        assert_eq!(
            texts_at_4_5
                .iter()
                .map(|t| t.text.as_str())
                .collect::<Vec<_>>(),
            ["toast 3", "toast 4", "toast 5", "toast 6", "toast 7"]
        );
        for t in &texts_at_4_5 {
            assert_eq!(t.rgba[3], 1.0);
            assert!(t.x < 1920.0 * 0.25 && t.y > 1080.0 * 0.5);
        }

        // At 4.75s (halfway through the final 0.5s fade window), alpha scales linearly by 0.5.
        rec.ops.clear();
        let t_fade = t0 + Duration::from_millis(4750);
        assert!(draw2d.has_content_at(t_fade));
        rec.render_with(1920.0, 1080.0, |s| draw2d.render_at(s, t_fade));
        let mut text_alphas = Vec::new();
        let mut rect_alphas = Vec::new();
        for op in &rec.ops {
            match op {
                DrawOp::Text(t) => text_alphas.push(t.rgba[3]),
                DrawOp::Rect(r) => rect_alphas.push(r.rgba[3]),
                DrawOp::Line(_) | DrawOp::Image(_) => {}
            }
        }
        let eps = 1.0 / 1024.0;
        assert_eq!(text_alphas.len(), MAX_TOASTS);
        for a in text_alphas {
            assert!((a - 0.5).abs() < eps, "expected 0.5 text alpha, got {a}");
        }
        assert_eq!(rect_alphas.len(), MAX_TOASTS * 2);
        for pair in rect_alphas.as_chunks::<2>().0 {
            assert!(
                (pair[0] - TOAST_BG_ALPHA * 0.5).abs() < eps,
                "card bg alpha {}",
                pair[0]
            );
            assert!((pair[1] - 0.5).abs() < eps, "accent bar alpha {}", pair[1]);
        }

        // At 5.0s, notifications are expired and pruned.
        let t_expired = t0 + Duration::from_secs(5);
        assert!(!draw2d.has_content_at(t_expired));
        rec.ops.clear();
        rec.render_with(1920.0, 1080.0, |s| draw2d.render_at(s, t_expired));
        assert!(rec.ops.is_empty());

        // Control characters, CRLF replacement, and 256-byte UTF-8 boundary cap.
        let mut long_msg = "\0Line 1\r\nLine 2\n\x07".to_owned();
        long_msg.push_str(&"x".repeat(MAX_TOAST_BYTES));
        let t1 = t_expired + Duration::from_secs(1);
        draw2d.notify_at(&long_msg, t1);
        rec.ops.clear();
        rec.render_with(1920.0, 1080.0, |s| draw2d.render_at(s, t1));
        let rendered = rec
            .ops
            .iter()
            .find_map(|op| match op {
                DrawOp::Text(t) => Some(t.text.as_str()),
                _ => None,
            })
            .unwrap();
        assert!(rendered.starts_with("Line 1 Line 2 x"));
        assert_eq!(rendered.len(), MAX_TOAST_BYTES);

        // Bound Client delegates rect, text, and live wall-clock notify/render cleanly.
        let shared = Arc::new(Draw2d::new());
        let client = Client::new(Arc::clone(&shared), PathBuf::new(), PathBuf::new());
        shared.begin_tick();
        client.rect(0.2, 0.3, 0.4, 0.5, 0x1122_33FF);
        client.text(0.1, 0.1, 0.025, 0xFFFF_FFFF, 0, "hud");
        shared.commit_tick();
        client.notify("ready");
        assert!(shared.has_content());
        rec.ops.clear();
        rec.render_with(1280.0, 720.0, |s| shared.render(s));
        assert_eq!(rec.ops.len(), 5);
    }

    #[test]
    fn custom_toast_durations_clamp_default_zero_fade_and_expire_independently() {
        let draw2d = Draw2d::new();
        let t0 = Instant::now();
        let eps = 1.0 / 1024.0;

        let cases = [
            ("clamped_min", 50_u32, Duration::from_millis(250)),
            ("explicit_1s", 1_000, Duration::from_millis(1_000)),
            ("zero_default", 0, Duration::from_millis(5_000)),
            ("clamped_max", 90_000, Duration::from_millis(30_000)),
        ];
        for (label, raw_ms, expected) in cases {
            assert_eq!(resolve_toast_lifetime(raw_ms), expected, "case {label}");
            draw2d.notify_for_at(label, raw_ms, t0);
        }

        let mut rec = MockRecorder::default();
        let texts_at = |rec: &mut MockRecorder, at: Instant| -> Vec<(String, f32)> {
            rec.ops.clear();
            rec.render_with(1280.0, 720.0, |s| draw2d.render_at(s, at));
            rec.ops
                .iter()
                .filter_map(|op| match op {
                    DrawOp::Text(t) => Some((t.text.clone(), t.rgba[3])),
                    _ => None,
                })
                .collect()
        };

        // At 125ms, 250ms toast is halfway through its fade (0.5); others remain opaque (1.0).
        let at_125 = texts_at(&mut rec, t0 + Duration::from_millis(125));
        assert_eq!(at_125.len(), 4);
        assert!((at_125[0].1 - 0.5).abs() < eps, "min toast fade {}", at_125[0].1);
        assert_eq!(at_125[1].1, 1.0);
        assert_eq!(at_125[2].1, 1.0);
        assert_eq!(at_125[3].1, 1.0);

        // At 750ms, 250ms toast is gone; 1s toast is halfway through its 500ms fade.
        let at_750 = texts_at(&mut rec, t0 + Duration::from_millis(750));
        assert_eq!(at_750.len(), 3);
        assert_eq!(at_750[0].0, "explicit_1s");
        assert!((at_750[0].1 - 0.5).abs() < eps, "1s toast fade {}", at_750[0].1);

        // At 5s, only the clamped 30s toast survives until 30s.
        let at_5s = texts_at(&mut rec, t0 + Duration::from_secs(5));
        assert_eq!(at_5s, vec![("clamped_max".to_owned(), 1.0)]);
        assert!(draw2d.has_content_at(t0 + Duration::from_millis(29_999)));
        assert!(!draw2d.has_content_at(t0 + Duration::from_secs(30)));
    }

    #[test]
    fn in_memory_textures_and_release_deduplicate_reuse_slots_and_queue_evictions() {
        let temp = tempfile::tempdir().unwrap();
        let jail = temp.path();
        let file_path = jail.join("sprite.png");
        fs::write(&file_path, minimal_png(64, 32)).unwrap();

        let shared = Arc::new(Draw2d::new());
        let client = shared.client(jail.to_path_buf(), jail.to_path_buf());

        // Reject empty, garbage, and out-of-range in-memory buffers.
        let bad_mem: [(&str, Vec<u8>); 4] = [
            ("empty", Vec::new()),
            ("garbage", b"not image bytes".to_vec()),
            ("zero_dim", minimal_png(0, 16)),
            ("over_dim", minimal_png(4097, 16)),
        ];
        for (name, bytes) in bad_mem {
            assert_eq!(client.create_texture_memory(&bytes), -1, "bad mem {name}");
        }

        // Valid formats accepted via both create_texture_memory and polymorphic create_texture.
        let png_bytes = minimal_png(80, 40);
        let jpg_bytes = minimal_jpeg(0xC0, 48, 24);
        let gif_bytes = minimal_gif(32, 32);
        let file_id = client.create_texture("sprite.png");
        let mem_png_id = client.create_texture(&png_bytes);
        let mem_jpg_id = client.create_texture_memory(&jpg_bytes);
        let mem_gif_id = client.create_texture(&gif_bytes);
        assert_eq!(file_id, 1);
        assert_eq!(mem_png_id, 2);
        assert_eq!(mem_jpg_id, 3);
        assert_eq!(mem_gif_id, 4);

        // Deduplication of identical in-memory payloads.
        assert_eq!(client.create_texture_memory(&png_bytes), mem_png_id);
        assert_eq!(client.create_texture(&jpg_bytes), mem_jpg_id);

        let mem_key = match shared.lookup_texture(mem_png_id).unwrap().source {
            TextureSource::Memory { key, .. } => key,
            TextureSource::File { .. } => panic!("expected Memory source"),
        };
        let want_file_path = file_path.canonicalize().unwrap().to_str().unwrap().to_owned();

        // Release frees slots, rejects double-release & invalid IDs, and queues GPU evictions.
        assert!(!client.release_texture(0));
        assert!(!client.release_texture(-1));
        assert!(!client.release_texture(999));
        assert!(client.release_texture(file_id));
        assert!(!client.release_texture(file_id));
        assert!(client.release_texture(mem_png_id));
        assert!(shared.lookup_texture(file_id).is_none());
        assert!(shared.lookup_texture(mem_png_id).is_none());

        // Slot reuse: new memory texture reuses lowest freed slot (id 1) with a fresh key.
        let reused_id = client.create_texture_memory(&minimal_webp_vp8(16, 16));
        assert_eq!(reused_id, 1);

        // Evictions stay queued until drained by RenderHooks (or take_pending_evictions).
        let mut evicted_files = Vec::new();
        let mut evicted_mem = Vec::new();
        let mut rec = MockRecorder::default();
        rec.render_with(1000.0, 500.0, |s| {
            let mut hooks = RenderHooks {
                release_file: Some(&mut |p: &str| evicted_files.push(p.to_owned())),
                release_memory: Some(&mut |k: u64| evicted_mem.push(k)),
                ..RenderHooks::default()
            };
            shared.render_with_hooks_at(s, Instant::now(), &mut hooks);
        });
        assert_eq!(evicted_files, vec![want_file_path]);
        assert_eq!(evicted_mem, vec![mem_key]);
        assert!(shared.take_pending_evictions().is_empty());
    }

    #[test]
    fn line_circle_and_draw_image_add_queue_cull_and_render_with_fallback_and_hooks() {
        let temp = tempfile::tempdir().unwrap();
        let jail = temp.path();
        let icon = jail.join("flare.png");
        fs::write(&icon, minimal_png(100, 50)).unwrap();

        let shared = Arc::new(Draw2d::new());
        let client = shared.client(jail.to_path_buf(), jail.to_path_buf());
        let file_id = client.create_texture("flare.png");
        let mem_bytes = minimal_png(40, 20);
        let mem_id = client.create_texture_memory(&mem_bytes);

        shared.begin_tick();
        // Culled invalid inputs for line, circle, and draw_image_add.
        client.line(0.0, 0.0, 1.0, 1.0, 0.0, 0xFFFF_FFFF);
        client.line(f32::NAN, 0.0, 1.0, 1.0, 0.01, 0xFFFF_FFFF);
        client.line(0.0, 0.0, 1.0, 1.0, 0.01, 0xFFFF_FF00);
        client.circle(0.5, 0.5, 0.0, 0xFFFF_FFFF);
        client.circle(0.5, f32::INFINITY, 0.1, 0xFFFF_FFFF);
        client.circle(0.5, 0.5, 0.1, 0xFF00_0000);
        client.draw_image_add(0, 0.1, 0.1, 0.2, 0.0, 0xFFFF_FFFF);
        client.draw_image_add(file_id, 0.1, 0.1, 0.0, 0.0, 0xFFFF_FFFF);
        client.draw_image_add(file_id, 0.1, 0.1, 0.2, 0.0, 0xFFFF_FF00);

        // Valid draws: line, circle, file additive, memory regular, memory additive.
        client.line(0.1, 0.2, 0.6, 0.8, 0.005, 0xFF00_80FF);
        client.circle(0.5, 0.5, 0.1, 0x00FF_00CC);
        client.draw_image_add(file_id, 0.2, 0.25, 0.25, 0.0, 0xFF80_00FF);
        client.draw_image(mem_id, 0.0, 0.0, 0.2, 0.0, 0.5);
        client.draw_image_add(mem_id, 0.1, 0.1, 0.2, 0.1, 0xFFFF_FFFF);
        shared.commit_tick();

        // 1. Plain Overlay v1 render: line native, circle falls back to rounded rect,
        //    file draw_image_add falls back to surface.image with clamped 0..=1 RGB.
        let mut rec = MockRecorder::default();
        rec.render_with(1000.0, 800.0, |s| shared.render_at(s, Instant::now()));
        assert_eq!(rec.ops.len(), 3);
        assert_eq!(
            rec.ops[0],
            DrawOp::Line(RecordedLine {
                x1: 100.0,
                y1: 160.0,
                x2: 600.0,
                y2: 640.0,
                rgba: [1.0, 0.0, 128.0 / 255.0, 1.0],
                thickness: 4.0,
            })
        );
        assert_eq!(
            rec.ops[1],
            DrawOp::Rect(RecordedRect {
                x: 420.0,
                y: 320.0,
                w: 160.0,
                h: 160.0,
                rgba: [0.0, 1.0, 0.0, 204.0 / 255.0],
                radius: 80.0,
            })
        );
        match &rec.ops[2] {
            DrawOp::Image(img) => {
                assert_eq!((img.x, img.y, img.w, img.h), (200.0, 200.0, 250.0, 125.0));
                assert_eq!(img.rgba[0], 1.0, "fallback image clamps overdrive RGB to 1.0");
                assert_eq!(img.rgba[3], 1.0);
            }
            other => panic!("expected fallback Image op, got {other:?}"),
        }

        // 2. RenderHooks path: overdrive RGB (0..=2.0), memory images, and native circle all dispatch.
        let mut add_calls = Vec::new();
        let mut mem_calls = Vec::new();
        let mut mem_add_calls = Vec::new();
        let mut circle_calls = Vec::new();
        rec.ops.clear();
        rec.render_with(1000.0, 800.0, |s| {
            let mut hooks = RenderHooks {
                image_add: Some(&mut |p: &str, x, y, w, h, tint| {
                    add_calls.push((p.to_owned(), x, y, w, h, tint));
                }),
                image_memory: Some(&mut |k, b, x, y, w, h, tint| {
                    mem_calls.push((k, b.len(), x, y, w, h, tint));
                }),
                image_memory_add: Some(&mut |k, b, x, y, w, h, tint| {
                    mem_add_calls.push((k, b.len(), x, y, w, h, tint));
                }),
                circle: Some(&mut |cx, cy, r, rgba| {
                    circle_calls.push((cx, cy, r, rgba));
                }),
                ..RenderHooks::default()
            };
            shared.render_with_hooks_at(s, Instant::now(), &mut hooks);
        });
        assert_eq!(rec.ops.len(), 1, "only native line should hit Overlay v1 when hooks handle rest");
        assert_eq!(circle_calls, vec![(500.0, 400.0, 80.0, [0.0, 1.0, 0.0, 204.0 / 255.0])]);
        assert_eq!(add_calls.len(), 1);
        assert!((add_calls[0].5[0] - 2.0).abs() < 1e-6);
        assert!((add_calls[0].5[1] - (128.0 / 255.0) * 2.0).abs() < 1e-6);
        assert_eq!(add_calls[0].5[2], 0.0);
        assert_eq!(add_calls[0].5[3], 1.0);
        assert_eq!(mem_calls.len(), 1);
        assert_eq!(mem_calls[0].1, mem_bytes.len());
        assert_eq!((mem_calls[0].4, mem_calls[0].5), (200.0, 100.0));
        assert_eq!(mem_add_calls.len(), 1);
        assert_eq!(mem_add_calls[0].6, [2.0, 2.0, 2.0, 1.0]);
    }
}
