//! Optional Luau HUD extension. The runtime copies the bridge on bind. Viewport
//! size, font registration, and canvas staging may also run from a script tick.
use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::ffi::{CStr, c_char};
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use pengvin_mod::session::Pad;

use super::{Library, OK, Overlay, Result, View, ensure};
use crate::mods::hud::{Outline, Shape};

type Dispatch = unsafe extern "C" fn(i32) -> i32;
type Bind = unsafe extern "C" fn(&Bridge) -> i32;
type FeedPad = unsafe extern "C" fn(i32, *const Pad);
pub(super) type DispatchWin64 = unsafe extern "win64" fn(i32) -> i32;
pub(super) type BindWin64 = unsafe extern "win64" fn(&super::win64::BridgeWin64) -> i32;
pub(super) type FeedPadWin64 = unsafe extern "win64" fn(i32, *const Pad);

const PAD_A: u32 = 0x4;
const PAD_B: u32 = 0x8;
const PAD_UP: u32 = 0x40;
const PAD_DOWN: u32 = 0x80;
const PAD_LEFT: u32 = 0x100;
const PAD_RIGHT: u32 = 0x200;
const PAD_NAV_MASK: u32 = PAD_A | PAD_B | PAD_UP | PAD_DOWN | PAD_LEFT | PAD_RIGHT;

const COLOR_WINDOW_BG: usize = 0;
const COLOR_TEXT: usize = 1;
const COLOR_BUTTON: usize = 2;
const COLOR_BUTTON_HOVER: usize = 3;
const COLOR_BORDER: usize = 4;
const COLOR_TITLE_BG: usize = 5;
const COLOR_COUNT: usize = 6;

const DEFAULT_COLORS: [[f32; 4]; COLOR_COUNT] = [
    [0.06, 0.06, 0.07, 0.92], // WINDOW_BG
    [0.96, 0.95, 0.95, 1.0],  // TEXT
    [0.16, 0.15, 0.18, 0.95], // BUTTON
    [0.86, 0.10, 0.26, 0.95], // BUTTON_HOVER
    [0.25, 0.22, 0.24, 0.95], // BORDER
    [0.11, 0.10, 0.12, 0.98], // TITLE_BG
];

const FLAG_NO_TITLE: u32 = 1;
const FLAG_NO_BG: u32 = 8;
const FLAG_AUTO_RESIZE: u32 = 16;

const WIN_PAD: f32 = 10.0;
const WIN_TITLE_H: f32 = 28.0;
const WIN_ROUNDING: f32 = 4.0;
const ITEM_GAP_X: f32 = 8.0;
const ITEM_GAP_Y: f32 = 6.0;

const VK_RETURN: u8 = 0x0D;
const VK_ESCAPE: u8 = 0x1B;
const VK_SPACE: u8 = 0x20;
const VK_LEFT: u8 = 0x25;
const VK_UP: u8 = 0x26;
const VK_RIGHT: u8 = 0x27;
const VK_DOWN: u8 = 0x28;

const MAX_FONTS: usize = 256;
const MAX_FONT_STACK: usize = 64;
const MAX_COLOR_STACK: usize = 128;
const MAX_KEY_QUEUE: usize = 32;
const MAX_CANVAS_DIM: u32 = 2048;
const MAX_CANVASES: usize = 64;
const MAX_CANVAS_BYTES: usize = 64 << 20;

#[repr(C)]
pub(super) struct Bridge {
    pub(super) size: u32,
    pub(super) ctx: usize,
    pub(super) begin_window: unsafe extern "C" fn(usize, *const c_char, f32, f32, f32, f32, u32) -> i32,
    pub(super) end_window: unsafe extern "C" fn(usize),
    pub(super) text: unsafe extern "C" fn(usize, *const c_char),
    pub(super) button: unsafe extern "C" fn(usize, *const c_char) -> i32,
    pub(super) checkbox: unsafe extern "C" fn(usize, *const c_char, *mut i32) -> i32,
    pub(super) slider_float: unsafe extern "C" fn(usize, *const c_char, *mut f32, f32, f32) -> i32,
    pub(super) slider_int: unsafe extern "C" fn(usize, *const c_char, *mut i32, i32, i32) -> i32,
    pub(super) separator: unsafe extern "C" fn(usize),
    pub(super) same_line: unsafe extern "C" fn(usize),
    pub(super) push_color: unsafe extern "C" fn(usize, u32, f32, f32, f32, f32),
    pub(super) pop_color: unsafe extern "C" fn(usize, i32),
    pub(super) draw_rect: Shape,
    pub(super) draw_text: unsafe extern "C" fn(usize, f32, f32, *const c_char, f32, f32, f32, f32),
    pub(super) draw_line: Shape,
    pub(super) draw_image:
        unsafe extern "C" fn(usize, *const c_char, f32, f32, f32, f32, f32, f32, f32, f32) -> i32,
    pub(super) load_font: unsafe extern "C" fn(usize, *const c_char, f32) -> u32,
    pub(super) push_font: unsafe extern "C" fn(usize, u32) -> i32,
    pub(super) pop_font: unsafe extern "C" fn(usize),
    pub(super) measure_text: unsafe extern "C" fn(usize, *const c_char, u32, *mut f32, *mut f32),
    pub(super) draw_text_ex: unsafe extern "C" fn(usize, f32, f32, *const c_char, f32, f32, f32, f32, u32),
    pub(super) create_canvas: unsafe extern "C" fn(usize, u32, u32) -> u32,
    pub(super) update_canvas: unsafe extern "C" fn(usize, u32, *const u8, usize, u32) -> i32,
    pub(super) draw_canvas: unsafe extern "C" fn(usize, u32, f32, f32, f32, f32, f32, f32, f32, f32) -> i32,
    pub(super) destroy_canvas: unsafe extern "C" fn(usize, u32),
    pub(super) get_viewport_size: unsafe extern "C" fn(usize, *mut f32, *mut f32),
    pub(super) push_clip_rect: unsafe extern "C" fn(usize, f32, f32, f32, f32),
    pub(super) pop_clip_rect: unsafe extern "C" fn(usize),
    pub(super) draw_rect_outline: Outline,
}

impl Bridge {
    fn new(context: &'static Context) -> Self {
        Self {
            size: size_of::<Self>() as u32,
            ctx: std::ptr::from_ref(context) as usize,
            begin_window,
            end_window,
            text: widget_text,
            button,
            checkbox,
            slider_float,
            slider_int,
            separator,
            same_line,
            push_color,
            pop_color,
            draw_rect: rect,
            draw_text: text,
            draw_line: line,
            draw_image: image,
            load_font,
            push_font,
            pop_font,
            measure_text: measure,
            draw_text_ex,
            create_canvas,
            update_canvas,
            draw_canvas,
            destroy_canvas,
            get_viewport_size: viewport,
            push_clip_rect,
            pop_clip_rect,
            draw_rect_outline: outline,
        }
    }
}

#[derive(Clone, Copy)]
enum DispatchFn {
    SysV(Dispatch),
    Win64(DispatchWin64),
}

impl DispatchFn {
    unsafe fn call(self, menu_open: i32) -> i32 {
        match self {
            Self::SysV(f) => unsafe { f(menu_open) },
            Self::Win64(f) => unsafe { f(menu_open) },
        }
    }
}

#[derive(Clone, Copy)]
enum FeedPadFn {
    SysV(FeedPad),
    Win64(FeedPadWin64),
}

impl FeedPadFn {
    unsafe fn call(self, connected: i32, pad: *const Pad) {
        match self {
            Self::SysV(f) => unsafe { f(connected, pad) },
            Self::Win64(f) => unsafe { f(connected, pad) },
        }
    }
}

pub(super) struct Luau {
    dispatch: DispatchFn,
    feed_pad_cb: Option<FeedPadFn>,
    context: &'static Context,
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct PadState {
    current: Option<Pad>,
    prev_buttons: u32,
    just_pressed: u32,
}

impl PadState {
    pub(super) fn update(&mut self, pad: Option<Pad>) -> u32 {
        let buttons = pad.map_or(0, |p| p.buttons);
        self.just_pressed = buttons & !self.prev_buttons;
        self.prev_buttons = buttons;
        self.current = pad;
        self.just_pressed
    }

    #[cfg(test)]
    pub(super) fn is_down(&self, button_mask: u32) -> bool {
        self.current.is_some_and(|p| (p.buttons & button_mask) != 0)
    }

    #[cfg(test)]
    pub(super) fn just_pressed(&self, button_mask: u32) -> bool {
        (self.just_pressed & button_mask) != 0
    }

    #[cfg(test)]
    pub(super) fn axis(&self, axis: u32) -> f32 {
        let Some(pad) = self.current else {
            return 0.0;
        };
        let raw = match axis {
            0 => pad.left_x,
            1 => pad.left_y,
            2 => pad.right_x,
            3 => pad.right_y,
            4 => pad.left_trigger,
            5 => pad.right_trigger,
            _ => 0.0,
        };
        if raw.is_finite() { raw } else { 0.0 }
    }
}

/// Strips ImGui-style `##` / `###` widget ID suffixes from a display label.
///
/// The full raw string remains the input to widget/window ID hashing so labels
/// like `"RESET##front_height"` and `"RESET##rear_height"` render as `"RESET"`
/// while staying distinct widgets.
pub(super) fn visible_label(raw: &str) -> &str {
    if let Some(pos) = raw.find("###") {
        // If an earlier `##` precedes `###`, hide from the earlier `##`.
        let split = raw[..pos].find("##").unwrap_or(pos);
        &raw[..split]
    } else if let Some(pos) = raw.find("##") {
        &raw[..pos]
    } else {
        raw
    }
}

fn hash_widget_id(window_key: &str, raw_label: &str, occurrence: u32) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for &b in window_key.as_bytes() {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash ^= 0xff;
    hash = hash.wrapping_mul(0x0100_0000_01b3);
    for &b in raw_label.as_bytes() {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    for b in occurrence.to_le_bytes() {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

struct FontEntry {
    key: (Option<PathBuf>, u32),
    scale: f32,
}

#[derive(Default)]
struct FontTable {
    entries: HashMap<u32, FontEntry>,
    stack: Vec<u32>,
    next_id: u32,
}

struct StagedCanvas {
    width: u32,
    height: u32,
    host_id: Option<u32>,
    dirty_pixels: Option<Vec<u8>>,
}

#[derive(Default)]
struct CanvasTable {
    slots: HashMap<u32, StagedCanvas>,
    pending_destroy: Vec<u32>,
    next_id: u32,
    total_bytes: usize,
}

#[derive(Clone, Copy)]
enum NavKey {
    Up,
    Down,
    Left,
    Right,
    Activate,
}

#[derive(Clone, Copy)]
enum FrameOp {
    Activate,
    Step(i32),
}

struct WindowLayout {
    active: bool,
    title: String,
    flags: u32,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    cursor_x: f32,
    cursor_y: f32,
    last_item_end_x: f32,
    last_item_y: f32,
    last_item_h: f32,
    same_line: bool,
    clip_pushed: bool,
    has_interactive: bool,
    max_end_x: f32,
    max_end_y: f32,
}

impl Default for WindowLayout {
    fn default() -> Self {
        Self {
            active: false,
            title: String::new(),
            flags: 0,
            x: 0.0,
            y: 0.0,
            w: 320.0,
            h: 280.0,
            cursor_x: WIN_PAD,
            cursor_y: WIN_PAD,
            last_item_end_x: WIN_PAD,
            last_item_y: WIN_PAD,
            last_item_h: 0.0,
            same_line: false,
            clip_pushed: false,
            has_interactive: false,
            max_end_x: WIN_PAD,
            max_end_y: WIN_PAD,
        }
    }
}

impl WindowLayout {
    fn bounds_rect(&self) -> [f32; 4] {
        if self.flags & FLAG_AUTO_RESIZE != 0 {
            let rw = self.w.max(self.max_end_x - self.x + WIN_PAD);
            let rh = self.h.max(self.max_end_y - self.y + WIN_PAD);
            [self.x, self.y, rw, rh]
        } else {
            [self.x, self.y, self.w, self.h]
        }
    }
    fn available_width(&self) -> f32 {
        if self.same_line {
            let start = self.last_item_end_x + ITEM_GAP_X;
            (self.x + self.w - WIN_PAD - start).max(80.0)
        } else if self.active {
            (self.w - WIN_PAD * 2.0).max(80.0)
        } else {
            180.0
        }
    }

    fn place_item(&mut self, item_w: f32, item_h: f32) -> (f32, f32) {
        let base_x = if self.active {
            self.x + WIN_PAD
        } else {
            WIN_PAD
        };
        let (ix, iy, row_h) = if self.same_line {
            let x = self.last_item_end_x + ITEM_GAP_X;
            let y = self.last_item_y;
            (x, y, self.last_item_h.max(item_h))
        } else {
            (self.cursor_x, self.cursor_y, item_h)
        };
        self.same_line = false;
        self.last_item_end_x = ix + item_w;
        self.last_item_y = iy;
        self.last_item_h = row_h;
        self.cursor_x = base_x;
        self.cursor_y = iy + row_h + ITEM_GAP_Y;
        self.max_end_x = self.max_end_x.max(ix + item_w);
        self.max_end_y = self.max_end_y.max(iy + row_h);
        (ix, iy)
    }
}

struct UiState {
    menu_open: bool,
    hud_interactive: bool,
    hud_windows: Vec<[f32; 4]>,
    frame_hud_windows: Vec<[f32; 4]>,
    key_queue: VecDeque<NavKey>,
    frame_ops: Vec<(usize, FrameOp)>,
    mouse_x: f32,
    mouse_y: f32,
    mouse_down: bool,
    mouse_active: bool,
    pending_click: Option<(f32, f32)>,
    drag_widget: Option<u64>,
    focused: usize,
    last_widget_count: usize,
    frame_widget_index: usize,
    frame_id_counts: HashMap<u64, u32>,
    in_frame: bool,
    colors: [[f32; 4]; COLOR_COUNT],
    color_stack: Vec<(usize, [f32; 4])>,
    window: WindowLayout,
    auto_sizes: HashMap<String, (f32, f32)>,
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            menu_open: false,
            hud_interactive: false,
            hud_windows: Vec::new(),
            frame_hud_windows: Vec::new(),
            key_queue: VecDeque::new(),
            frame_ops: Vec::new(),
            mouse_x: 0.0,
            mouse_y: 0.0,
            mouse_down: false,
            mouse_active: false,
            pending_click: None,
            drag_widget: None,
            focused: 0,
            last_widget_count: 0,
            frame_widget_index: 0,
            frame_id_counts: HashMap::new(),
            in_frame: false,
            colors: DEFAULT_COLORS,
            color_stack: Vec::new(),
            window: WindowLayout::default(),
            auto_sizes: HashMap::new(),
        }
    }
}

impl UiState {
    fn clear_transient_inputs(&mut self) {
        self.key_queue.clear();
        self.frame_ops.clear();
        self.pending_click = None;
        self.mouse_down = false;
        self.drag_widget = None;
    }

    fn drain_keys_for_frame(&mut self) {
        self.frame_ops.clear();
        let count = self.last_widget_count;
        while let Some(key) = self.key_queue.pop_front() {
            match key {
                NavKey::Down => {
                    self.focused = if count > 0 {
                        (self.focused + 1) % count
                    } else {
                        self.focused.saturating_add(1)
                    };
                }
                NavKey::Up => {
                    self.focused = if self.focused > 0 {
                        self.focused - 1
                    } else {
                        count.saturating_sub(1)
                    };
                }
                NavKey::Activate => self.frame_ops.push((self.focused, FrameOp::Activate)),
                NavKey::Left => self.frame_ops.push((self.focused, FrameOp::Step(-1))),
                NavKey::Right => self.frame_ops.push((self.focused, FrameOp::Step(1))),
            }
        }
    }

    fn next_widget(&mut self, raw_label: &str) -> (usize, u64) {
        let idx = self.frame_widget_index;
        self.frame_widget_index += 1;
        let base_key = hash_widget_id(&self.window.title, raw_label, 0);
        let occ = self.frame_id_counts.entry(base_key).or_insert(0);
        let id = hash_widget_id(&self.window.title, raw_label, *occ);
        *occ = occ.wrapping_add(1);
        (idx, id)
    }

    fn note_interactive_widget(&mut self, ix: f32, iy: f32, iw: f32, ih: f32) {
        if self.window.active {
            self.window.has_interactive = true;
        } else {
            self.frame_hud_windows.push([ix, iy, iw, ih]);
        }
    }

    fn consume_activate(&mut self, idx: usize) -> bool {
        let mut hit = false;
        self.frame_ops.retain(|&(target, op)| {
            if target == idx && matches!(op, FrameOp::Activate) {
                hit = true;
                false
            } else {
                true
            }
        });
        hit
    }

    fn consume_steps(&mut self, idx: usize) -> i32 {
        let mut delta = 0_i32;
        self.frame_ops.retain(|&(target, op)| match op {
            FrameOp::Step(step) if target == idx => {
                delta = delta.saturating_add(step);
                false
            }
            _ => true,
        });
        delta
    }

    fn mouse_in(&self, x: f32, y: f32, w: f32, h: f32) -> bool {
        self.mouse_x >= x && self.mouse_x <= x + w && self.mouse_y >= y && self.mouse_y <= y + h
    }

    fn consume_click_in(&mut self, x: f32, y: f32, w: f32, h: f32) -> Option<(f32, f32)> {
        let (cx, cy) = self.pending_click?;
        if cx >= x && cx <= x + w && cy >= y && cy <= y + h {
            self.pending_click = None;
            Some((cx, cy))
        } else {
            None
        }
    }
}

pub(super) struct Context {
    assets: PathBuf,
    extent: AtomicU64,
    fonts: Mutex<FontTable>,
    canvases: Mutex<CanvasTable>,
    ui: Mutex<UiState>,
    pad: Mutex<PadState>,
}

thread_local! {
    static CURRENT: Cell<*const Overlay> = const { Cell::new(std::ptr::null()) };
}

fn paint<R: Default>(f: impl FnOnce(&Overlay) -> R) -> R {
    // SAFETY: draw lends the table only on this thread for the duration of dispatch.
    unsafe { CURRENT.get().as_ref() }.map(f).unwrap_or_default()
}

fn has_overlay_ext(surface: &Overlay) -> bool {
    (surface.size as usize) >= size_of::<Overlay>()
}

fn clamp_unit(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

impl Context {
    fn new(assets: &Path) -> Self {
        let canonical = assets.canonicalize().unwrap_or_else(|_| assets.to_owned());
        Self {
            assets: canonical,
            extent: AtomicU64::new(0),
            fonts: Mutex::new(FontTable::default()),
            canvases: Mutex::new(CanvasTable::default()),
            ui: Mutex::new(UiState::default()),
            pad: Mutex::new(PadState::default()),
        }
    }

    fn viewport_or_max(&self) -> (f32, f32) {
        let raw = self.extent.load(Ordering::Relaxed);
        let w = f32::from_bits((raw >> 32) as u32);
        let h = f32::from_bits(raw as u32);
        if w > 0.0 && h > 0.0 && w.is_finite() && h.is_finite() {
            (w, h)
        } else {
            (16384.0, 16384.0)
        }
    }

    fn resolve_asset(&self, raw: &str) -> Option<PathBuf> {
        let normalized = raw.replace('\\', "/");
        let rel = Path::new(&normalized);
        if normalized.is_empty() || !rel.components().all(|c| matches!(c, Component::Normal(_))) {
            return None;
        }
        let file = self.assets.join(rel).canonicalize().ok()?;
        if !file.starts_with(&self.assets) || !file.is_file() {
            return None;
        }
        Some(file)
    }

    fn font_scale(&self, font_id: u32) -> f32 {
        let fonts = self.fonts.lock().unwrap_or_else(|e| e.into_inner());
        let id = if font_id != 0 {
            font_id
        } else {
            let Some(&top) = fonts.stack.last() else {
                return 1.0;
            };
            top
        };
        fonts.entries.get(&id).map_or(1.0, |entry| entry.scale)
    }

    fn sync_canvases(&self, surface: &Overlay) {
        if !has_overlay_ext(surface) {
            return;
        }
        let mut table = self.canvases.lock().unwrap_or_else(|e| e.into_inner());
        for host_id in table.pending_destroy.drain(..) {
            unsafe { (surface.canvas_destroy)(surface.ctx, host_id) };
        }
        for slot in table.slots.values_mut() {
            if slot.host_id.is_none() {
                let hid = unsafe { (surface.canvas_create)(surface.ctx, slot.width, slot.height) };
                if hid != 0 {
                    slot.host_id = Some(hid);
                }
            }
            if let Some(hid) = slot.host_id
                && let Some(pixels) = slot.dirty_pixels.take()
            {
                unsafe {
                    (surface.canvas_update)(surface.ctx, hid, pixels.as_ptr(), pixels.len(), 0)
                };
            }
        }
    }

    fn begin_frame(&self, width: f32, height: f32) -> bool {
        self.fonts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .stack
            .clear();
        let mut ui = self.ui.lock().unwrap_or_else(|e| e.into_inner());
        if width > 0.0 && height > 0.0 {
            ui.mouse_x = ui.mouse_x.clamp(0.0, width);
            ui.mouse_y = ui.mouse_y.clamp(0.0, height);
        }
        ui.drain_keys_for_frame();
        ui.frame_widget_index = 0;
        ui.frame_id_counts.clear();
        ui.frame_hud_windows.clear();
        ui.in_frame = true;
        ui.colors = DEFAULT_COLORS;
        ui.color_stack.clear();
        ui.window = WindowLayout::default();
        ui.menu_open
    }

    fn end_frame(&self, surface: &Overlay, menu_open: bool) {
        self.fonts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .stack
            .clear();
        let (unclosed_clip, cursor) = {
            let mut ui = self.ui.lock().unwrap_or_else(|e| e.into_inner());
            let unclosed = ui.window.active && ui.window.clip_pushed;
            if ui.window.active && ui.window.has_interactive {
                let rect = ui.window.bounds_rect();
                ui.frame_hud_windows.push(rect);
            }
            ui.window = WindowLayout::default();
            ui.hud_windows = std::mem::take(&mut ui.frame_hud_windows);
            ui.hud_interactive = !menu_open && !ui.hud_windows.is_empty();
            ui.last_widget_count = ui.frame_widget_index;
            if ui.last_widget_count > 0 && ui.focused >= ui.last_widget_count {
                ui.focused = ui.last_widget_count - 1;
            }
            ui.frame_ops.clear();
            ui.pending_click = None;
            if !ui.mouse_down {
                ui.drag_widget = None;
            }
            ui.in_frame = false;
            ui.colors = DEFAULT_COLORS;
            ui.color_stack.clear();
            let cursor = ((menu_open || ui.hud_interactive) && ui.mouse_active)
                .then_some((ui.mouse_x, ui.mouse_y));
            (unclosed, cursor)
        };
        if unclosed_clip && has_overlay_ext(surface) {
            unsafe { (surface.pop_clip)(surface.ctx) };
        }
        if let Some((mx, my)) = cursor {
            unsafe {
                (surface.rect)(
                    surface.ctx,
                    mx - 1.0,
                    my - 1.0,
                    5.0,
                    5.0,
                    0.0,
                    0.0,
                    0.0,
                    0.9,
                    1.0,
                );
                (surface.rect)(surface.ctx, mx, my, 3.0, 3.0, 1.0, 1.0, 1.0, 1.0, 0.0);
            }
        }
    }
}

impl Luau {
    pub(super) unsafe fn bind(library: &Library, assets: &Path) -> Result<Option<Self>> {
        let Ok(bind) = (unsafe { library.get::<Bind>(b"vise_luau_set_ui_bridge\0") }) else {
            return Ok(None);
        };
        let dispatch = unsafe { *library.get::<Dispatch>(b"vise_luau_dispatch_ui\0")? };
        let feed_pad_cb = unsafe { library.get::<FeedPad>(b"vise_luau_feed_pad\0") }
            .ok()
            .map(|f| *f);
        let context = Box::leak(Box::new(Context::new(assets)));
        let bridge = Bridge::new(context);
        // SAFETY: ABI 1.x copies the table. Its context is pinned with the plugin.
        ensure!(
            unsafe { bind(&bridge) } == OK,
            "incompatible VISE Luau HUD ABI"
        );
        Ok(Some(Self {
            dispatch: DispatchFn::SysV(dispatch),
            feed_pad_cb: feed_pad_cb.map(FeedPadFn::SysV),
            context,
        }))
    }

    pub(super) unsafe fn bind_win64_fns(
        bind: BindWin64,
        dispatch: DispatchWin64,
        feed_pad_cb: Option<FeedPadWin64>,
        assets: &Path,
    ) -> Result<Self> {
        let context = Box::leak(Box::new(Context::new(assets)));
        let bridge = super::win64::BridgeWin64::new(context);
        // SAFETY: ABI 1.x copies the table. Its context is pinned with the plugin.
        ensure!(
            unsafe { bind(&bridge) } == OK,
            "incompatible VISE Luau HUD Win64 ABI"
        );
        Ok(Self {
            dispatch: DispatchFn::Win64(dispatch),
            feed_pad_cb: feed_pad_cb.map(FeedPadFn::Win64),
            context,
        })
    }

    pub(super) fn draw(&self, surface: &Overlay) {
        self.context.extent.store(
            (u64::from(surface.width.to_bits()) << 32) | u64::from(surface.height.to_bits()),
            Ordering::Relaxed,
        );
        self.context.sync_canvases(surface);
        let menu_open = self.context.begin_frame(surface.width, surface.height);
        let prior = CURRENT.replace(surface);
        // SAFETY: dispatch synchronously invokes on_hud (and on_menu when open) on this thread.
        unsafe { self.dispatch.call(i32::from(menu_open)) };
        self.context.end_frame(surface, menu_open);
        CURRENT.set(prior);
    }

    pub(super) fn menu_open(&self) -> bool {
        self.context
            .ui
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .menu_open
    }

    pub(super) fn toggle_menu(&self) -> bool {
        let mut ui = self.context.ui.lock().unwrap_or_else(|e| e.into_inner());
        ui.menu_open = !ui.menu_open;
        ui.clear_transient_inputs();
        ui.menu_open
    }

    pub(super) fn feed_key(&self, vk: u8, down: bool) -> bool {
        let mut ui = self.context.ui.lock().unwrap_or_else(|e| e.into_inner());
        if !ui.menu_open {
            return false;
        }
        let nav = match vk {
            VK_UP => Some(NavKey::Up),
            VK_DOWN => Some(NavKey::Down),
            VK_LEFT => Some(NavKey::Left),
            VK_RIGHT => Some(NavKey::Right),
            VK_RETURN | VK_SPACE => Some(NavKey::Activate),
            VK_ESCAPE => {
                if down {
                    ui.menu_open = false;
                    ui.clear_transient_inputs();
                }
                return true;
            }
            _ => None,
        };
        if let Some(key) = nav
            && down
            && ui.key_queue.len() < MAX_KEY_QUEUE
        {
            ui.key_queue.push_back(key);
        }
        nav.is_some()
    }

    #[cfg(test)]
    pub(super) fn hud_interactive(&self) -> bool {
        self.context
            .ui
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .hud_interactive
    }

    pub(super) fn feed_pad(&self, pad: Option<Pad>) -> u32 {
        let edges = self
            .context
            .pad
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .update(pad);
        if let Some(cb) = self.feed_pad_cb {
            // SAFETY: `pad` pointer is valid for the synchronous FFI notification.
            unsafe {
                cb.call(
                    i32::from(pad.is_some()),
                    pad.as_ref().map_or(std::ptr::null(), std::ptr::from_ref),
                );
            }
        }
        let mut ui = self.context.ui.lock().unwrap_or_else(|e| e.into_inner());
        if !ui.menu_open {
            return 0;
        }
        if edges & PAD_B != 0 {
            ui.menu_open = false;
            ui.clear_transient_inputs();
            return PAD_NAV_MASK;
        }
        for (bit, key) in [
            (PAD_UP, NavKey::Up),
            (PAD_DOWN, NavKey::Down),
            (PAD_LEFT, NavKey::Left),
            (PAD_RIGHT, NavKey::Right),
            (PAD_A, NavKey::Activate),
        ] {
            if edges & bit != 0 && ui.key_queue.len() < MAX_KEY_QUEUE {
                ui.key_queue.push_back(key);
            }
        }
        PAD_NAV_MASK
    }

    #[cfg(test)]
    pub(super) fn pad_is_down(&self, button_mask: u32) -> bool {
        self.context
            .pad
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_down(button_mask)
    }

    #[cfg(test)]
    pub(super) fn pad_just_pressed(&self, button_mask: u32) -> bool {
        self.context
            .pad
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .just_pressed(button_mask)
    }

    #[cfg(test)]
    pub(super) fn pad_axis(&self, axis: u32) -> f32 {
        self.context
            .pad
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .axis(axis)
    }

    pub(super) fn feed_mouse(&self, buttons: u8, dx: i32, dy: i32, wheel: i32) -> bool {
        let (vw, vh) = self.context.viewport_or_max();
        let mut ui = self.context.ui.lock().unwrap_or_else(|e| e.into_inner());
        if !ui.menu_open && !ui.hud_interactive {
            ui.mouse_down = false;
            ui.drag_widget = None;
            ui.pending_click = None;
            return false;
        }
        ui.mouse_x = (ui.mouse_x + dx as f32).clamp(0.0, vw.max(1.0));
        ui.mouse_y = (ui.mouse_y + dy as f32).clamp(0.0, vh.max(1.0));
        let left_down = (buttons & 1) != 0;
        let was_dragging = ui.drag_widget.is_some();
        let over_hud = !ui.menu_open
            && ui
                .hud_windows
                .iter()
                .any(|&[x, y, w, h]| ui.mouse_in(x, y, w, h));
        if left_down && !ui.mouse_down && (ui.menu_open || over_hud) {
            ui.pending_click = Some((ui.mouse_x, ui.mouse_y));
        }
        ui.mouse_down = left_down;
        if !left_down {
            ui.drag_widget = None;
        }
        ui.mouse_active |= dx != 0 || dy != 0 || left_down;
        if wheel != 0 && (ui.menu_open || over_hud) && ui.key_queue.len() < MAX_KEY_QUEUE {
            ui.key_queue
                .push_back(if wheel > 0 { NavKey::Up } else { NavKey::Down });
        }
        ui.menu_open || over_hud || was_dragging || ui.drag_widget.is_some()
    }
}

// SAFETY: every Bridge callback receives the pinned `&'static Context` stored in `Bridge::ctx`.
unsafe fn context<'a>(ctx: usize) -> &'a Context {
    unsafe { &*(ctx as *const Context) }
}

// SAFETY: the runtime lends NUL-terminated strings throughout each callback.
unsafe fn string<'a>(ptr: *const c_char) -> Option<&'a str> {
    if ptr.is_null() {
        return None;
    }
    unsafe { CStr::from_ptr(ptr) }.to_str().ok()
}

fn measure_for_layout(value: &str, scale: f32) -> (f32, f32) {
    let mut w = 0.0_f32;
    let mut h = 0.0_f32;
    let measured = paint(|s| {
        unsafe { (s.measure)(s.ctx, View::new(value), scale, &mut w, &mut h) };
        true
    });
    if !measured || h <= 0.0 {
        let line_h = (14.0 * scale).round().max(8.0);
        let est_w = (value.chars().count() as f32 * 8.0 * scale).round();
        (est_w, line_h)
    } else {
        (w, h)
    }
}

pub(super) unsafe extern "C" fn begin_window(
    ctx: usize,
    title_ptr: *const c_char,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    flags: u32,
) -> i32 {
    let context = unsafe { context(ctx) };
    let raw_title = unsafe { string(title_ptr) }.unwrap_or("");
    let title = visible_label(raw_title);
    let scale = context.font_scale(0);
    let (_, title_th) = if flags & FLAG_NO_TITLE == 0 && !title.is_empty() {
        measure_for_layout(title, scale)
    } else {
        (0.0, 14.0 * scale)
    };

    let wx = if x.is_finite() && x >= 0.0 { x } else { 40.0 };
    let wy = if y.is_finite() && y >= 0.0 { y } else { 40.0 };
    let default_w = if w.is_finite() && w > 0.0 { w } else { 320.0 };
    let default_h = if h.is_finite() && h > 0.0 { h } else { 280.0 };
    let title_h = if flags & FLAG_NO_TITLE == 0 {
        (title_th + 14.0).max(WIN_TITLE_H)
    } else {
        0.0
    };

    let (pop_previous, ww, wh, bg, title_bg, border, text_col) = {
        let mut ui = context.ui.lock().unwrap_or_else(|e| e.into_inner());
        if !ui.in_frame {
            ui.drain_keys_for_frame();
            ui.frame_widget_index = 0;
            ui.frame_id_counts.clear();
        }
        if ui.window.active && ui.window.has_interactive {
            let prev_rect = ui.window.bounds_rect();
            ui.frame_hud_windows.push(prev_rect);
        }
        let pop_prev = ui.window.active && ui.window.clip_pushed;
        let (ww, wh) = if flags & FLAG_AUTO_RESIZE != 0
            && !raw_title.is_empty()
            && let Some(&(aw, ah)) = ui.auto_sizes.get(raw_title)
        {
            (aw.max(120.0), ah.max(title_h + WIN_PAD * 2.0))
        } else {
            (default_w, default_h)
        };
        ui.window = WindowLayout {
            active: true,
            title: raw_title.to_owned(),
            flags,
            x: wx,
            y: wy,
            w: ww,
            h: wh,
            cursor_x: wx + WIN_PAD,
            cursor_y: wy + title_h + WIN_PAD,
            last_item_end_x: wx + WIN_PAD,
            last_item_y: wy + title_h + WIN_PAD,
            last_item_h: 0.0,
            same_line: false,
            clip_pushed: false,
            has_interactive: false,
            max_end_x: wx + WIN_PAD,
            max_end_y: wy + title_h + WIN_PAD,
        };
        (
            pop_prev,
            ww,
            wh,
            ui.colors[COLOR_WINDOW_BG],
            ui.colors[COLOR_TITLE_BG],
            ui.colors[COLOR_BORDER],
            ui.colors[COLOR_TEXT],
        )
    };

    let clipped = paint(|s| {
        if pop_previous && has_overlay_ext(s) {
            unsafe { (s.pop_clip)(s.ctx) };
        }
        if flags & FLAG_NO_BG == 0 {
            unsafe {
                (s.rect)(
                    s.ctx,
                    wx,
                    wy,
                    ww,
                    wh,
                    bg[0],
                    bg[1],
                    bg[2],
                    bg[3],
                    WIN_ROUNDING,
                );
            }
        }
        if flags & FLAG_NO_TITLE == 0 {
            unsafe {
                (s.rect)(
                    s.ctx,
                    wx,
                    wy,
                    ww,
                    title_h,
                    title_bg[0],
                    title_bg[1],
                    title_bg[2],
                    title_bg[3],
                    WIN_ROUNDING,
                );
                (s.line)(
                    s.ctx,
                    wx,
                    wy + title_h,
                    wx + ww,
                    wy + title_h,
                    border[0],
                    border[1],
                    border[2],
                    border[3],
                    1.0,
                );
            }
            if !title.is_empty() {
                unsafe {
                    (s.text)(
                        s.ctx,
                        wx + WIN_PAD,
                        wy + (title_h - title_th) * 0.5,
                        View::new(title),
                        scale,
                        text_col[0],
                        text_col[1],
                        text_col[2],
                        text_col[3],
                        0,
                    );
                }
            }
        }
        if flags & FLAG_NO_BG == 0 {
            unsafe {
                (s.outline)(
                    s.ctx,
                    wx,
                    wy,
                    ww,
                    wh,
                    border[0],
                    border[1],
                    border[2],
                    border[3],
                    WIN_ROUNDING,
                    1.0,
                );
            }
        }
        if has_overlay_ext(s) {
            let body_h = (wh - title_h).max(0.0);
            unsafe { (s.push_clip)(s.ctx, wx, wy + title_h, ww, body_h) };
            true
        } else {
            false
        }
    });

    if clipped {
        context
            .ui
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .window
            .clip_pushed = true;
    }
    1
}

pub(super) unsafe extern "C" fn end_window(ctx: usize) {
    let context = unsafe { context(ctx) };
    let pop_clip = {
        let mut ui = context.ui.lock().unwrap_or_else(|e| e.into_inner());
        if !ui.window.active {
            return;
        }
        if ui.window.flags & FLAG_AUTO_RESIZE != 0 && !ui.window.title.is_empty() {
            let needed_w = ui.window.max_end_x - ui.window.x + WIN_PAD;
            let needed_h = ui.window.max_end_y - ui.window.y + WIN_PAD;
            if ui.auto_sizes.len() < 32 || ui.auto_sizes.contains_key(&ui.window.title) {
                let title = ui.window.title.clone();
                ui.auto_sizes.insert(title, (needed_w, needed_h));
            }
        }
        if ui.window.has_interactive {
            let rect = ui.window.bounds_rect();
            ui.frame_hud_windows.push(rect);
        }
        let should_pop = ui.window.clip_pushed;
        ui.window = WindowLayout::default();
        if !ui.in_frame {
            ui.last_widget_count = ui.frame_widget_index;
            if ui.last_widget_count > 0 && ui.focused >= ui.last_widget_count {
                ui.focused = ui.last_widget_count - 1;
            }
            ui.frame_ops.clear();
            ui.pending_click = None;
        }
        should_pop
    };
    if pop_clip {
        paint(|s| {
            if has_overlay_ext(s) {
                unsafe { (s.pop_clip)(s.ctx) };
            }
        });
    }
}

pub(super) unsafe extern "C" fn widget_text(ctx: usize, ptr: *const c_char) {
    let Some(value) = (unsafe { string(ptr) }) else {
        return;
    };
    let context = unsafe { context(ctx) };
    let scale = context.font_scale(0);
    let (tw, th) = measure_for_layout(value, scale);
    let (ix, iy, col) = {
        let mut ui = context.ui.lock().unwrap_or_else(|e| e.into_inner());
        let (ix, iy) = ui.window.place_item(tw, th);
        (ix, iy, ui.colors[COLOR_TEXT])
    };
    paint(|s| unsafe {
        (s.text)(
            s.ctx,
            ix,
            iy,
            View::new(value),
            scale,
            col[0],
            col[1],
            col[2],
            col[3],
            0,
        );
    });
}

pub(super) unsafe extern "C" fn button(ctx: usize, label_ptr: *const c_char) -> i32 {
    let raw_label = unsafe { string(label_ptr) }.unwrap_or("");
    let label = visible_label(raw_label);
    let context = unsafe { context(ctx) };
    let scale = context.font_scale(0);
    let (tw, th) = measure_for_layout(label, scale);
    let bw = (tw + 20.0).max(48.0);
    let bh = (th + 10.0).max(24.0);

    let (bx, by, bg, border, text_col, activated) = {
        let mut ui = context.ui.lock().unwrap_or_else(|e| e.into_inner());
        let (idx, _widget_id) = ui.next_widget(raw_label);
        let (bx, by) = ui.window.place_item(bw, bh);
        ui.note_interactive_widget(bx, by, bw, bh);
        let clicked = ui.consume_click_in(bx, by, bw, bh).is_some();
        if clicked {
            ui.focused = idx;
        }
        let hovered = ui.mouse_active && ui.mouse_in(bx, by, bw, bh);
        let focused = ui.focused == idx;
        let key_hit = ui.consume_activate(idx);
        let bg = if focused || hovered {
            ui.colors[COLOR_BUTTON_HOVER]
        } else {
            ui.colors[COLOR_BUTTON]
        };
        (
            bx,
            by,
            bg,
            ui.colors[COLOR_BORDER],
            ui.colors[COLOR_TEXT],
            clicked || key_hit,
        )
    };

    paint(|s| unsafe {
        (s.rect)(s.ctx, bx, by, bw, bh, bg[0], bg[1], bg[2], bg[3], 3.0);
        (s.outline)(
            s.ctx, bx, by, bw, bh, border[0], border[1], border[2], border[3], 3.0, 1.0,
        );
        if !label.is_empty() {
            (s.text)(
                s.ctx,
                bx + bw * 0.5,
                by + (bh - th) * 0.5,
                View::new(label),
                scale,
                text_col[0],
                text_col[1],
                text_col[2],
                text_col[3],
                1,
            );
        }
    });
    i32::from(activated)
}

pub(super) unsafe extern "C" fn checkbox(
    ctx: usize,
    label_ptr: *const c_char,
    in_out_checked: *mut i32,
) -> i32 {
    let raw_label = unsafe { string(label_ptr) }.unwrap_or("");
    let label = visible_label(raw_label);
    let context = unsafe { context(ctx) };
    let scale = context.font_scale(0);
    let (tw, th) = measure_for_layout(label, scale);
    let box_sz = th.max(16.0);
    let iw = box_sz + if label.is_empty() { 0.0 } else { 8.0 + tw };
    let ih = box_sz.max(th) + 4.0;

    let (ix, iy, bg, border, text_col, hit) = {
        let mut ui = context.ui.lock().unwrap_or_else(|e| e.into_inner());
        let (idx, _widget_id) = ui.next_widget(raw_label);
        let (ix, iy) = ui.window.place_item(iw, ih);
        ui.note_interactive_widget(ix, iy, iw, ih);
        let clicked = ui.consume_click_in(ix, iy, iw, ih).is_some();
        if clicked {
            ui.focused = idx;
        }
        let hovered = ui.mouse_active && ui.mouse_in(ix, iy, iw, ih);
        let focused = ui.focused == idx;
        let key_hit = ui.consume_activate(idx);
        let bg = if focused || hovered {
            ui.colors[COLOR_BUTTON_HOVER]
        } else {
            ui.colors[COLOR_BUTTON]
        };
        (
            ix,
            iy,
            bg,
            ui.colors[COLOR_BORDER],
            ui.colors[COLOR_TEXT],
            clicked || key_hit,
        )
    };

    let (checked, changed) = if let Some(slot) = unsafe { in_out_checked.as_mut() } {
        let now = if hit { *slot == 0 } else { *slot != 0 };
        if hit {
            *slot = i32::from(now);
        }
        (now, hit)
    } else {
        (false, false)
    };

    let by = iy + (ih - box_sz) * 0.5;
    paint(|s| unsafe {
        (s.rect)(
            s.ctx, ix, by, box_sz, box_sz, bg[0], bg[1], bg[2], bg[3], 2.0,
        );
        (s.outline)(
            s.ctx, ix, by, box_sz, box_sz, border[0], border[1], border[2], border[3], 2.0, 1.0,
        );
        if checked {
            let x0 = ix + 3.0;
            let xm = ix + box_sz * 0.42;
            let x1 = ix + box_sz - 3.0;
            let ym = by + box_sz * 0.52;
            let yb = by + box_sz - 4.0;
            let yt = by + 4.0;
            (s.line)(
                s.ctx,
                x0,
                ym,
                xm,
                yb,
                text_col[0],
                text_col[1],
                text_col[2],
                text_col[3],
                2.0,
            );
            (s.line)(
                s.ctx,
                xm,
                yb,
                x1,
                yt,
                text_col[0],
                text_col[1],
                text_col[2],
                text_col[3],
                2.0,
            );
        }
        if !label.is_empty() {
            (s.text)(
                s.ctx,
                ix + box_sz + 8.0,
                iy + (ih - th) * 0.5,
                View::new(label),
                scale,
                text_col[0],
                text_col[1],
                text_col[2],
                text_col[3],
                0,
            );
        }
    });
    i32::from(changed)
}

struct SliderBox {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    text_h: f32,
    steps: i32,
    mouse_x: f32,
    mouse_hit: bool,
    highlighted: bool,
    track_col: [f32; 4],
    fill_col: [f32; 4],
    border_col: [f32; 4],
    text_col: [f32; 4],
}

fn place_slider(context: &Context, raw_label: &str, display_label: &str, scale: f32) -> SliderBox {
    let (_, th) = measure_for_layout(
        if display_label.is_empty() {
            "0"
        } else {
            display_label
        },
        scale,
    );
    let bar_h = (th + 8.0).max(22.0);
    let mut ui = context.ui.lock().unwrap_or_else(|e| e.into_inner());
    let (idx, widget_id) = ui.next_widget(raw_label);
    let bar_w = ui.window.available_width();
    let (ix, iy) = ui.window.place_item(bar_w, bar_h);
    ui.note_interactive_widget(ix, iy, bar_w, bar_h);
    let click = ui.consume_click_in(ix, iy, bar_w, bar_h);
    if click.is_some() {
        ui.focused = idx;
        ui.drag_widget = Some(widget_id);
    }
    let dragging = ui.drag_widget == Some(widget_id) && ui.mouse_down;
    let sample_x = click.map_or(ui.mouse_x, |(cx, _)| cx);
    let hovered = ui.mouse_active && ui.mouse_in(ix, iy, bar_w, bar_h);
    let focused = ui.focused == idx;
    let steps = ui.consume_steps(idx);
    SliderBox {
        x: ix,
        y: iy,
        w: bar_w,
        h: bar_h,
        text_h: th,
        steps,
        mouse_x: sample_x,
        mouse_hit: click.is_some() || dragging,
        highlighted: focused || hovered || dragging,
        track_col: ui.colors[COLOR_BUTTON],
        fill_col: ui.colors[COLOR_BUTTON_HOVER],
        border_col: ui.colors[COLOR_BORDER],
        text_col: ui.colors[COLOR_TEXT],
    }
}

fn paint_slider(bar: &SliderBox, frac: f32, caption: &str, scale: f32) {
    let outline_col = if bar.highlighted {
        bar.fill_col
    } else {
        bar.border_col
    };
    paint(|s| unsafe {
        (s.rect)(
            s.ctx,
            bar.x,
            bar.y,
            bar.w,
            bar.h,
            bar.track_col[0],
            bar.track_col[1],
            bar.track_col[2],
            bar.track_col[3],
            3.0,
        );
        if frac > 0.0 {
            (s.rect)(
                s.ctx,
                bar.x,
                bar.y,
                (bar.w * frac).max(2.0),
                bar.h,
                bar.fill_col[0],
                bar.fill_col[1],
                bar.fill_col[2],
                bar.fill_col[3],
                3.0,
            );
        }
        (s.outline)(
            s.ctx,
            bar.x,
            bar.y,
            bar.w,
            bar.h,
            outline_col[0],
            outline_col[1],
            outline_col[2],
            outline_col[3],
            3.0,
            1.0,
        );
        (s.text)(
            s.ctx,
            bar.x + bar.w * 0.5,
            bar.y + (bar.h - bar.text_h) * 0.5,
            View::new(caption),
            scale,
            bar.text_col[0],
            bar.text_col[1],
            bar.text_col[2],
            bar.text_col[3],
            1,
        );
    });
}

pub(super) unsafe extern "C" fn slider_float(
    ctx: usize,
    label_ptr: *const c_char,
    in_out_val: *mut f32,
    min_v: f32,
    max_v: f32,
) -> i32 {
    let raw_label = unsafe { string(label_ptr) }.unwrap_or("");
    let label = visible_label(raw_label);
    let context = unsafe { context(ctx) };
    let scale = context.font_scale(0);
    let valid_bounds = min_v.is_finite() && max_v.is_finite();
    let (lo, hi) = if !valid_bounds {
        (0.0, 1.0)
    } else if min_v <= max_v {
        (min_v, max_v)
    } else {
        (max_v, min_v)
    };
    let bar = place_slider(context, raw_label, label, scale);

    let mut changed = false;
    let shown = if let Some(slot) = (unsafe { in_out_val.as_mut() }).filter(|_| valid_bounds) {
        let old = *slot;
        let mut next = if old.is_finite() {
            old.clamp(lo, hi)
        } else {
            lo
        };
        let interacted = bar.steps != 0 || bar.mouse_hit;
        if bar.steps != 0 && hi > lo {
            next = (next + (bar.steps as f32) * (hi - lo) * 0.05).clamp(lo, hi);
        }
        if bar.mouse_hit && bar.w > 0.0 {
            let t = ((bar.mouse_x - bar.x) / bar.w).clamp(0.0, 1.0);
            next = (lo + (hi - lo) * t).clamp(lo, hi);
        }
        if interacted && (!old.is_finite() || (next - old).abs() > f32::EPSILON) {
            *slot = next;
            changed = true;
        }
        next
    } else {
        lo
    };

    let frac = if hi > lo {
        ((shown - lo) / (hi - lo)).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let caption = if label.is_empty() {
        format!("{shown:.2}")
    } else {
        format!("{label}: {shown:.2}")
    };
    paint_slider(&bar, frac, &caption, scale);
    i32::from(changed)
}

pub(super) unsafe extern "C" fn slider_int(
    ctx: usize,
    label_ptr: *const c_char,
    in_out_val: *mut i32,
    min_v: i32,
    max_v: i32,
) -> i32 {
    let raw_label = unsafe { string(label_ptr) }.unwrap_or("");
    let label = visible_label(raw_label);
    let context = unsafe { context(ctx) };
    let scale = context.font_scale(0);
    let (lo, hi) = if min_v <= max_v {
        (min_v, max_v)
    } else {
        (max_v, min_v)
    };
    let bar = place_slider(context, raw_label, label, scale);

    let mut changed = false;
    let span = f64::from(hi) - f64::from(lo);
    let shown = if let Some(slot) = unsafe { in_out_val.as_mut() } {
        let old = *slot;
        let mut next = old.clamp(lo, hi);
        let interacted = bar.steps != 0 || bar.mouse_hit;
        if bar.steps != 0 && hi > lo {
            let step_unit = ((i64::from(hi) - i64::from(lo)) / 100).max(1);
            next = (i64::from(next) + i64::from(bar.steps) * step_unit)
                .clamp(i64::from(lo), i64::from(hi)) as i32;
        }
        if bar.mouse_hit && bar.w > 0.0 {
            let t = f64::from(((bar.mouse_x - bar.x) / bar.w).clamp(0.0, 1.0));
            next = (f64::from(lo) + span * t)
                .round()
                .clamp(f64::from(lo), f64::from(hi)) as i32;
        }
        if interacted && next != old {
            *slot = next;
            changed = true;
        }
        next
    } else {
        lo
    };

    let frac = if span > 0.0 {
        (((f64::from(shown) - f64::from(lo)) / span) as f32).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let caption = if label.is_empty() {
        format!("{shown}")
    } else {
        format!("{label}: {shown}")
    };
    paint_slider(&bar, frac, &caption, scale);
    i32::from(changed)
}

pub(super) unsafe extern "C" fn separator(ctx: usize) {
    let context = unsafe { context(ctx) };
    let (ix, iy, w, border) = {
        let mut ui = context.ui.lock().unwrap_or_else(|e| e.into_inner());
        let w = ui.window.available_width();
        let (ix, iy) = ui.window.place_item(w, 5.0);
        (ix, iy, w, ui.colors[COLOR_BORDER])
    };
    paint(|s| unsafe {
        (s.line)(
            s.ctx,
            ix,
            iy + 2.0,
            ix + w,
            iy + 2.0,
            border[0],
            border[1],
            border[2],
            border[3],
            1.0,
        );
    });
}

pub(super) unsafe extern "C" fn same_line(ctx: usize) {
    unsafe { context(ctx) }
        .ui
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .window
        .same_line = true;
}

pub(super) unsafe extern "C" fn push_color(ctx: usize, target: u32, r: f32, g: f32, b: f32, a: f32) {
    let mut ui = unsafe { context(ctx) }
        .ui
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if ui.color_stack.len() >= MAX_COLOR_STACK {
        return;
    }
    let idx = target as usize;
    if idx < COLOR_COUNT {
        let prev = ui.colors[idx];
        ui.color_stack.push((idx, prev));
        ui.colors[idx] = [clamp_unit(r), clamp_unit(g), clamp_unit(b), clamp_unit(a)];
    } else {
        ui.color_stack.push((usize::MAX, [0.0; 4]));
    }
}

pub(super) unsafe extern "C" fn pop_color(ctx: usize, count: i32) {
    if count <= 0 {
        return;
    }
    let mut ui = unsafe { context(ctx) }
        .ui
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    for _ in 0..count {
        let Some((idx, prev)) = ui.color_stack.pop() else {
            break;
        };
        if idx < COLOR_COUNT {
            ui.colors[idx] = prev;
        }
    }
}

pub(super) unsafe extern "C" fn viewport(ctx: usize, width: *mut f32, height: *mut f32) {
    let extent = unsafe { context(ctx) }.extent.load(Ordering::Relaxed);
    if let Some(w) = unsafe { width.as_mut() } {
        *w = f32::from_bits((extent >> 32) as u32);
    }
    if let Some(h) = unsafe { height.as_mut() } {
        *h = f32::from_bits(extent as u32);
    }
}

pub(super) unsafe extern "C" fn rect(
    _: usize,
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
    paint(|s| unsafe { (s.rect)(s.ctx, x, y, w, h, r, g, b, a, radius) })
}

pub(super) unsafe extern "C" fn outline(
    _: usize,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    g: f32,
    b: f32,
    a: f32,
    radius: f32,
    thickness: f32,
) {
    paint(|s| unsafe { (s.outline)(s.ctx, x, y, w, h, r, g, b, a, radius, thickness) })
}

pub(super) unsafe extern "C" fn line(
    _: usize,
    x: f32,
    y: f32,
    x2: f32,
    y2: f32,
    r: f32,
    g: f32,
    b: f32,
    a: f32,
    thickness: f32,
) {
    paint(|s| unsafe { (s.line)(s.ctx, x, y, x2, y2, r, g, b, a, thickness) })
}

pub(super) unsafe extern "C" fn text(
    ctx: usize,
    x: f32,
    y: f32,
    ptr: *const c_char,
    r: f32,
    g: f32,
    b: f32,
    a: f32,
) {
    if let Some(value) = unsafe { string(ptr) } {
        let scale = unsafe { context(ctx) }.font_scale(0);
        paint(|s| unsafe { (s.text)(s.ctx, x, y, View::new(value), scale, r, g, b, a, 0) });
    }
}

pub(super) unsafe extern "C" fn draw_text_ex(
    ctx: usize,
    x: f32,
    y: f32,
    ptr: *const c_char,
    r: f32,
    g: f32,
    b: f32,
    a: f32,
    font_id: u32,
) {
    if let Some(value) = unsafe { string(ptr) } {
        let scale = unsafe { context(ctx) }.font_scale(font_id);
        paint(|s| unsafe { (s.text)(s.ctx, x, y, View::new(value), scale, r, g, b, a, 0) });
    }
}

pub(super) unsafe extern "C" fn load_font(ctx: usize, path_ptr: *const c_char, size_px: f32) -> u32 {
    if !size_px.is_finite() || !(6.0..=128.0).contains(&size_px) {
        return 0;
    }
    let context = unsafe { context(ctx) };
    let resolved_path = if path_ptr.is_null() {
        None
    } else {
        let Some(raw) = (unsafe { string(path_ptr) }) else {
            return 0;
        };
        if raw.is_empty() {
            None
        } else {
            let Some(file) = context.resolve_asset(raw) else {
                return 0;
            };
            Some(file)
        }
    };

    let key = (resolved_path, size_px.to_bits());
    let scale = (size_px / 16.0).clamp(0.25, 4.0);
    let mut fonts = context.fonts.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((&existing_id, _)) = fonts.entries.iter().find(|(_, entry)| entry.key == key) {
        return existing_id;
    }
    if fonts.entries.len() >= MAX_FONTS {
        return 0;
    }
    let mut id = fonts.next_id.wrapping_add(1);
    if id == 0 {
        id = 1;
    }
    while fonts.entries.contains_key(&id) {
        id = id.wrapping_add(1);
        if id == 0 {
            id = 1;
        }
    }
    fonts.next_id = id;
    fonts.entries.insert(id, FontEntry { key, scale });
    id
}

pub(super) unsafe extern "C" fn push_font(ctx: usize, font_id: u32) -> i32 {
    if font_id == 0 {
        return 0;
    }
    let mut fonts = unsafe { context(ctx) }
        .fonts
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if fonts.stack.len() >= MAX_FONT_STACK || !fonts.entries.contains_key(&font_id) {
        return 0;
    }
    fonts.stack.push(font_id);
    1
}

pub(super) unsafe extern "C" fn pop_font(ctx: usize) {
    unsafe { context(ctx) }
        .fonts
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .stack
        .pop();
}

pub(super) unsafe extern "C" fn measure(
    ctx: usize,
    ptr: *const c_char,
    font_id: u32,
    w: *mut f32,
    h: *mut f32,
) {
    if let Some(out_w) = unsafe { w.as_mut() } {
        *out_w = 0.0;
    }
    if let Some(out_h) = unsafe { h.as_mut() } {
        *out_h = 0.0;
    }
    if let Some(value) = unsafe { string(ptr) } {
        let scale = unsafe { context(ctx) }.font_scale(font_id);
        paint(|s| unsafe { (s.measure)(s.ctx, View::new(value), scale, w, h) });
    }
}

pub(super) unsafe extern "C" fn image(
    ctx: usize,
    ptr: *const c_char,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    g: f32,
    b: f32,
    a: f32,
) -> i32 {
    let Some(name) = (unsafe { string(ptr) }) else {
        return 0;
    };
    let Some(file) = unsafe { context(ctx) }.resolve_asset(name) else {
        return 0;
    };
    let Some(file) = file.to_str() else {
        return 0;
    };
    paint(|s| unsafe { (s.image)(s.ctx, View::new(file), x, y, w, h, r, g, b, a) })
}

pub(super) unsafe extern "C" fn create_canvas(ctx: usize, width: u32, height: u32) -> u32 {
    if !(1..=MAX_CANVAS_DIM).contains(&width) || !(1..=MAX_CANVAS_DIM).contains(&height) {
        return 0;
    }
    let Some(bytes) = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
    else {
        return 0;
    };
    let context = unsafe { context(ctx) };
    let mut table = context.canvases.lock().unwrap_or_else(|e| e.into_inner());
    if table.slots.len() >= MAX_CANVASES
        || table
            .total_bytes
            .checked_add(bytes)
            .is_none_or(|sum| sum > MAX_CANVAS_BYTES)
    {
        return 0;
    }

    let mut host_created = None;
    let in_draw = paint(|s| {
        if has_overlay_ext(s) {
            for hid in table.pending_destroy.drain(..) {
                unsafe { (s.canvas_destroy)(s.ctx, hid) };
            }
            host_created = Some(unsafe { (s.canvas_create)(s.ctx, width, height) });
        }
        true
    });
    if in_draw && host_created == Some(0) {
        return 0;
    }

    let mut id = table.next_id.wrapping_add(1);
    if id == 0 {
        id = 1;
    }
    while table.slots.contains_key(&id) {
        id = id.wrapping_add(1);
        if id == 0 {
            id = 1;
        }
    }
    table.next_id = id;
    table.total_bytes += bytes;
    table.slots.insert(
        id,
        StagedCanvas {
            width,
            height,
            host_id: host_created.filter(|&hid| hid != 0),
            dirty_pixels: None,
        },
    );
    id
}

pub(super) unsafe extern "C" fn update_canvas(
    ctx: usize,
    canvas_id: u32,
    rgba: *const u8,
    byte_len: usize,
    stride_bytes: u32,
) -> i32 {
    if canvas_id == 0 || rgba.is_null() {
        return 0;
    }
    let context = unsafe { context(ctx) };
    let mut table = context.canvases.lock().unwrap_or_else(|e| e.into_inner());
    let Some(slot) = table.slots.get_mut(&canvas_id) else {
        return 0;
    };
    let (w, h) = (slot.width as usize, slot.height as usize);
    let row_bytes = w * 4;
    let stride = if stride_bytes == 0 {
        row_bytes
    } else {
        let s = stride_bytes as usize;
        if s < row_bytes {
            return 0;
        }
        s
    };
    let Some(needed) = (h - 1)
        .checked_mul(stride)
        .and_then(|off| off.checked_add(row_bytes))
    else {
        return 0;
    };
    if byte_len < needed {
        return 0;
    }

    let mut forwarded = None;
    paint(|s| {
        if has_overlay_ext(s) {
            if slot.host_id.is_none() {
                let hid = unsafe { (s.canvas_create)(s.ctx, slot.width, slot.height) };
                if hid != 0 {
                    slot.host_id = Some(hid);
                }
            }
            if let Some(hid) = slot.host_id {
                slot.dirty_pixels = None;
                forwarded =
                    Some(unsafe { (s.canvas_update)(s.ctx, hid, rgba, byte_len, stride_bytes) });
            } else {
                forwarded = Some(0);
            }
        }
    });
    if let Some(status) = forwarded {
        return status;
    }

    // SAFETY: caller lends `byte_len >= needed` readable bytes for this call.
    let src = unsafe { std::slice::from_raw_parts(rgba, needed) };
    let packed_len = row_bytes * h;
    let buf = slot
        .dirty_pixels
        .get_or_insert_with(|| vec![0_u8; packed_len]);
    buf.resize(packed_len, 0);
    if stride == row_bytes {
        buf.copy_from_slice(&src[..packed_len]);
    } else {
        for row in 0..h {
            let s_off = row * stride;
            let d_off = row * row_bytes;
            buf[d_off..d_off + row_bytes].copy_from_slice(&src[s_off..s_off + row_bytes]);
        }
    }
    1
}

pub(super) unsafe extern "C" fn draw_canvas(
    ctx: usize,
    canvas_id: u32,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    g: f32,
    b: f32,
    a: f32,
) -> i32 {
    if canvas_id == 0 {
        return 0;
    }
    let context = unsafe { context(ctx) };
    paint(|s| {
        if !has_overlay_ext(s) {
            return 0;
        }
        let host_id = {
            let mut table = context.canvases.lock().unwrap_or_else(|e| e.into_inner());
            let Some(slot) = table.slots.get_mut(&canvas_id) else {
                return 0;
            };
            if slot.host_id.is_none() {
                let hid = unsafe { (s.canvas_create)(s.ctx, slot.width, slot.height) };
                if hid != 0 {
                    slot.host_id = Some(hid);
                }
            }
            if let Some(hid) = slot.host_id
                && let Some(pixels) = slot.dirty_pixels.take()
            {
                unsafe { (s.canvas_update)(s.ctx, hid, pixels.as_ptr(), pixels.len(), 0) };
            }
            slot.host_id
        };
        let Some(hid) = host_id else {
            return 0;
        };
        unsafe { (s.canvas_draw)(s.ctx, hid, x, y, w, h, r, g, b, a) }
    })
}

pub(super) unsafe extern "C" fn destroy_canvas(ctx: usize, canvas_id: u32) {
    if canvas_id == 0 {
        return;
    }
    let context = unsafe { context(ctx) };
    let mut table = context.canvases.lock().unwrap_or_else(|e| e.into_inner());
    let Some(slot) = table.slots.remove(&canvas_id) else {
        return;
    };
    let bytes = (slot.width as usize) * (slot.height as usize) * 4;
    table.total_bytes = table.total_bytes.saturating_sub(bytes);
    if let Some(hid) = slot.host_id {
        let destroyed_now = paint(|s| {
            if has_overlay_ext(s) {
                unsafe { (s.canvas_destroy)(s.ctx, hid) };
                true
            } else {
                false
            }
        });
        if !destroyed_now {
            table.pending_destroy.push(hid);
        }
    }
}

pub(super) unsafe extern "C" fn push_clip_rect(_: usize, x: f32, y: f32, w: f32, h: f32) {
    paint(|s| {
        if has_overlay_ext(s) {
            unsafe { (s.push_clip)(s.ctx, x, y, w, h) };
        }
    });
}

pub(super) unsafe extern "C" fn pop_clip_rect(_: usize) {
    paint(|s| {
        if has_overlay_ext(s) {
            unsafe { (s.pop_clip)(s.ctx) };
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::offset_of;

    #[derive(Debug, PartialEq)]
    enum Op {
        Rect([f32; 4], [f32; 4]),
        Outline([f32; 4]),
        Line([f32; 4]),
        Text {
            x: f32,
            y: f32,
            text: String,
            scale: f32,
            rgba: [f32; 4],
        },
        PushClip([f32; 4]),
        PopClip,
        CanvasCreate(u32, u32, u32),
        CanvasUpdate(u32, Vec<u8>),
        CanvasDraw(u32, [f32; 4]),
        CanvasDestroy(u32),
    }

    #[derive(Default)]
    struct Recorder {
        ops: Vec<Op>,
        next_canvas: u32,
        canvases: HashMap<u32, (u32, u32)>,
    }

    impl Recorder {
        fn overlay(&mut self, width: f32, height: f32) -> Overlay {
            unsafe extern "C" fn rec_rect(
                ctx: usize,
                x: f32,
                y: f32,
                w: f32,
                h: f32,
                r: f32,
                g: f32,
                b: f32,
                a: f32,
                _radius: f32,
            ) {
                unsafe { &mut *(ctx as *mut Recorder) }
                    .ops
                    .push(Op::Rect([x, y, w, h], [r, g, b, a]));
            }
            unsafe extern "C" fn rec_outline(
                ctx: usize,
                x: f32,
                y: f32,
                w: f32,
                h: f32,
                _r: f32,
                _g: f32,
                _b: f32,
                _a: f32,
                _radius: f32,
                _thick: f32,
            ) {
                unsafe { &mut *(ctx as *mut Recorder) }
                    .ops
                    .push(Op::Outline([x, y, w, h]));
            }
            unsafe extern "C" fn rec_line(
                ctx: usize,
                x1: f32,
                y1: f32,
                x2: f32,
                y2: f32,
                _r: f32,
                _g: f32,
                _b: f32,
                _a: f32,
                _thick: f32,
            ) {
                unsafe { &mut *(ctx as *mut Recorder) }
                    .ops
                    .push(Op::Line([x1, y1, x2, y2]));
            }
            unsafe extern "C" fn rec_text(
                ctx: usize,
                x: f32,
                y: f32,
                value: View,
                scale: f32,
                r: f32,
                g: f32,
                b: f32,
                a: f32,
                _align: i32,
            ) {
                let s = unsafe { value.text(4096) }.unwrap_or("").to_owned();
                unsafe { &mut *(ctx as *mut Recorder) }.ops.push(Op::Text {
                    x,
                    y,
                    text: s,
                    scale,
                    rgba: [r, g, b, a],
                });
            }
            unsafe extern "C" fn rec_measure(
                _ctx: usize,
                value: View,
                scale: f32,
                w: *mut f32,
                h: *mut f32,
            ) {
                let s = unsafe { value.text(4096) }.unwrap_or("");
                let s_eff = if scale.is_finite() {
                    scale.clamp(0.25, 4.0)
                } else {
                    1.0
                };
                if let Some(out_w) = unsafe { w.as_mut() } {
                    *out_w = (s.chars().count() as f32) * 8.0 * s_eff;
                }
                if let Some(out_h) = unsafe { h.as_mut() } {
                    *out_h = 14.0 * s_eff;
                }
            }
            unsafe extern "C" fn rec_image(
                _ctx: usize,
                _path: View,
                _x: f32,
                _y: f32,
                _w: f32,
                _h: f32,
                _r: f32,
                _g: f32,
                _b: f32,
                _a: f32,
            ) -> i32 {
                1
            }
            unsafe extern "C" fn rec_push_clip(ctx: usize, x: f32, y: f32, w: f32, h: f32) {
                unsafe { &mut *(ctx as *mut Recorder) }
                    .ops
                    .push(Op::PushClip([x, y, w, h]));
            }
            unsafe extern "C" fn rec_pop_clip(ctx: usize) {
                unsafe { &mut *(ctx as *mut Recorder) }
                    .ops
                    .push(Op::PopClip);
            }
            unsafe extern "C" fn rec_canvas_create(ctx: usize, w: u32, h: u32) -> u32 {
                let rec = unsafe { &mut *(ctx as *mut Recorder) };
                rec.next_canvas += 1;
                let id = rec.next_canvas;
                rec.canvases.insert(id, (w, h));
                rec.ops.push(Op::CanvasCreate(id, w, h));
                id
            }
            unsafe extern "C" fn rec_canvas_update(
                ctx: usize,
                id: u32,
                rgba: *const u8,
                len: usize,
                _stride: u32,
            ) -> i32 {
                let rec = unsafe { &mut *(ctx as *mut Recorder) };
                if !rec.canvases.contains_key(&id) || rgba.is_null() {
                    return 0;
                }
                let data = unsafe { std::slice::from_raw_parts(rgba, len) }.to_vec();
                rec.ops.push(Op::CanvasUpdate(id, data));
                1
            }
            unsafe extern "C" fn rec_canvas_draw(
                ctx: usize,
                id: u32,
                x: f32,
                y: f32,
                w: f32,
                h: f32,
                _r: f32,
                _g: f32,
                _b: f32,
                _a: f32,
            ) -> i32 {
                let rec = unsafe { &mut *(ctx as *mut Recorder) };
                if !rec.canvases.contains_key(&id) {
                    return 0;
                }
                rec.ops.push(Op::CanvasDraw(id, [x, y, w, h]));
                1
            }
            unsafe extern "C" fn rec_canvas_destroy(ctx: usize, id: u32) {
                let rec = unsafe { &mut *(ctx as *mut Recorder) };
                rec.canvases.remove(&id);
                rec.ops.push(Op::CanvasDestroy(id));
            }
            unsafe extern "C" fn rec_image_add(_: usize, _: crate::mods::hud::Utf8, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32) -> i32 { 1 }
            unsafe extern "C" fn rec_image_release(_: usize, _: crate::mods::hud::Utf8) -> i32 { 1 }
            unsafe extern "C" fn rec_image_load_memory(_: usize, _: u64, _: *const u8, _: usize, _: *mut u32, _: *mut u32) -> i32 { 1 }
            unsafe extern "C" fn rec_image_draw_memory(_: usize, _: u64, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32, _: i32) -> i32 { 1 }
            unsafe extern "C" fn rec_image_release_memory(_: usize, _: u64) -> i32 { 1 }
            unsafe extern "C" fn rec_canvas_update_rect(_: usize, _: u32, _: u32, _: u32, _: u32, _: u32, _: *const u8, _: usize, _: u32) -> i32 { 1 }
            unsafe extern "C" fn rec_canvas_draw_add(_: usize, _: u32, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32) -> i32 { 1 }
            unsafe extern "C" fn rec_circle(_: usize, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32) {}
            unsafe extern "C" fn rec_triangle(_: usize, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32) {}
            unsafe extern "C" fn rec_rect_gradient(_: usize, _: f32, _: f32, _: f32, _: f32, _: *const [f32; 4]) {}
            unsafe extern "C" fn rec_draw_mesh(_: usize, _: u32, _: *const crate::mods::hud::MeshVertex, _: usize, _: *const u32, _: usize) {}

            Overlay {
                size: size_of::<Overlay>() as u32,
                ctx: std::ptr::from_mut(self) as usize,
                width,
                height,
                rect: rec_rect,
                outline: rec_outline,
                line: rec_line,
                text: rec_text,
                measure: rec_measure,
                image: rec_image,
                push_clip: rec_push_clip,
                pop_clip: rec_pop_clip,
                canvas_create: rec_canvas_create,
                canvas_update: rec_canvas_update,
                canvas_draw: rec_canvas_draw,
                canvas_destroy: rec_canvas_destroy,
                image_add: rec_image_add,
                image_release: rec_image_release,
                image_load_memory: rec_image_load_memory,
                image_draw_memory: rec_image_draw_memory,
                image_release_memory: rec_image_release_memory,
                canvas_update_rect: rec_canvas_update_rect,
                canvas_draw_add: rec_canvas_draw_add,
                circle: rec_circle,
                triangle: rec_triangle,
                rect_gradient: rec_rect_gradient,
                draw_mesh: rec_draw_mesh,
            }
        }
    }

    fn run_frame(context: &'static Context, rec: &mut Recorder, body: impl FnOnce(&Bridge, i32)) {
        let bridge = Bridge::new(context);
        let surface = rec.overlay(1280.0, 720.0);
        context.extent.store(
            (u64::from(surface.width.to_bits()) << 32) | u64::from(surface.height.to_bits()),
            Ordering::Relaxed,
        );
        context.sync_canvases(&surface);
        let open = context.begin_frame(surface.width, surface.height);
        let prior = CURRENT.replace(&surface);
        body(&bridge, i32::from(open));
        context.end_frame(&surface, open);
        CURRENT.set(prior);
    }

    #[test]
    fn bridge_matches_vise_luau_ui_bridge_v1_abi_size_and_every_field_offset() {
        assert_eq!(offset_of!(Bridge, size), 0);
        assert_eq!(offset_of!(Bridge, ctx), 8);
        assert_eq!(offset_of!(Bridge, begin_window), 16);
        assert_eq!(offset_of!(Bridge, end_window), 24);
        assert_eq!(offset_of!(Bridge, text), 32);
        assert_eq!(offset_of!(Bridge, button), 40);
        assert_eq!(offset_of!(Bridge, checkbox), 48);
        assert_eq!(offset_of!(Bridge, slider_float), 56);
        assert_eq!(offset_of!(Bridge, slider_int), 64);
        assert_eq!(offset_of!(Bridge, separator), 72);
        assert_eq!(offset_of!(Bridge, same_line), 80);
        assert_eq!(offset_of!(Bridge, push_color), 88);
        assert_eq!(offset_of!(Bridge, pop_color), 96);
        assert_eq!(offset_of!(Bridge, draw_rect), 104);
        assert_eq!(offset_of!(Bridge, draw_text), 112);
        assert_eq!(offset_of!(Bridge, draw_line), 120);
        assert_eq!(offset_of!(Bridge, draw_image), 128);
        assert_eq!(offset_of!(Bridge, load_font), 136);
        assert_eq!(offset_of!(Bridge, push_font), 144);
        assert_eq!(offset_of!(Bridge, pop_font), 152);
        assert_eq!(offset_of!(Bridge, measure_text), 160);
        assert_eq!(offset_of!(Bridge, draw_text_ex), 168);
        assert_eq!(offset_of!(Bridge, create_canvas), 176);
        assert_eq!(offset_of!(Bridge, update_canvas), 184);
        assert_eq!(offset_of!(Bridge, draw_canvas), 192);
        assert_eq!(offset_of!(Bridge, destroy_canvas), 200);
        assert_eq!(offset_of!(Bridge, get_viewport_size), 208);
        assert_eq!(offset_of!(Bridge, push_clip_rect), 216);
        assert_eq!(offset_of!(Bridge, pop_clip_rect), 224);
        assert_eq!(offset_of!(Bridge, draw_rect_outline), 232);
        assert_eq!(size_of::<Bridge>(), 240);
    }

    #[test]
    fn font_loading_enforces_asset_path_jail_size_bounds_and_font_stack_scaling() {
        let root = tempfile::tempdir().unwrap();
        let assets = root.path().join("scripts");
        std::fs::create_dir_all(assets.join("fonts")).unwrap();
        std::fs::write(assets.join("fonts/hud.ttf"), b"font").unwrap();
        std::fs::write(root.path().join("outside.ttf"), b"outside").unwrap();
        std::os::unix::fs::symlink(
            root.path().join("outside.ttf"),
            assets.join("fonts/escape.ttf"),
        )
        .unwrap();

        let context: &'static Context = Box::leak(Box::new(Context::new(&assets)));
        let bridge = Bridge::new(context);

        let rejected = [
            ("too_small", c"".as_ptr(), 4.0_f32),
            ("too_large", c"".as_ptr(), 200.0),
            ("nan_size", c"".as_ptr(), f32::NAN),
            ("parent_traversal", c"../outside.ttf".as_ptr(), 24.0),
            ("absolute_path", c"/etc/passwd".as_ptr(), 24.0),
            ("symlink_escape", c"fonts/escape.ttf".as_ptr(), 24.0),
            ("missing_file", c"fonts/missing.ttf".as_ptr(), 24.0),
        ];
        for (name, path, px) in rejected {
            assert_eq!(
                unsafe { (bridge.load_font)(bridge.ctx, path, px) },
                0,
                "case {name}"
            );
        }

        let f_builtin = unsafe { (bridge.load_font)(bridge.ctx, c"".as_ptr(), 32.0) };
        let f_asset = unsafe { (bridge.load_font)(bridge.ctx, c"fonts/hud.ttf".as_ptr(), 24.0) };
        let f_dup = unsafe { (bridge.load_font)(bridge.ctx, c"fonts/hud.ttf".as_ptr(), 24.0) };
        assert_ne!(f_builtin, 0);
        assert_ne!(f_asset, 0);
        assert_eq!(f_asset, f_dup);
        assert_eq!(unsafe { (bridge.push_font)(bridge.ctx, 0) }, 0);
        assert_eq!(unsafe { (bridge.push_font)(bridge.ctx, 9999) }, 0);

        let mut rec = Recorder::default();
        run_frame(context, &mut rec, |b, _| unsafe {
            let (mut w_def, mut h_def) = (0.0, 0.0);
            (b.measure_text)(b.ctx, c"ABCD".as_ptr(), 0, &mut w_def, &mut h_def);
            assert_eq!((w_def, h_def), (32.0, 14.0));

            assert_eq!((b.push_font)(b.ctx, f_builtin), 1); // 32px -> scale 2.0
            let (mut w_2x, mut h_2x) = (0.0, 0.0);
            (b.measure_text)(b.ctx, c"ABCD".as_ptr(), 0, &mut w_2x, &mut h_2x);
            assert_eq!((w_2x, h_2x), (64.0, 28.0));
            (b.draw_text)(b.ctx, 10.0, 20.0, c"Big".as_ptr(), 1.0, 1.0, 1.0, 1.0);

            // Explicit font_id overrides the active stack top (24px -> scale 1.5).
            (b.draw_text_ex)(
                b.ctx,
                10.0,
                50.0,
                c"Mid".as_ptr(),
                1.0,
                1.0,
                1.0,
                1.0,
                f_asset,
            );
            (b.pop_font)(b.ctx);
            (b.draw_text)(b.ctx, 10.0, 80.0, c"Base".as_ptr(), 1.0, 1.0, 1.0, 1.0);
        });

        let scales: Vec<(&str, f32)> = rec
            .ops
            .iter()
            .filter_map(|op| match op {
                Op::Text { text, scale, .. } => Some((text.as_str(), *scale)),
                _ => None,
            })
            .collect();
        assert_eq!(scales, [("Big", 2.0), ("Mid", 1.5), ("Base", 1.0)]);
    }

    #[test]
    fn widgets_support_layout_same_line_color_stack_and_keyboard_and_mouse_activation() {
        unsafe extern "C" fn noop_dispatch(_: i32) -> i32 {
            0
        }
        let dir = tempfile::tempdir().unwrap();
        let context: &'static Context = Box::leak(Box::new(Context::new(dir.path())));
        let luau = Luau {
            dispatch: DispatchFn::SysV(noop_dispatch),
            feed_pad_cb: None,
            context,
        };

        assert!(!luau.menu_open());
        assert!(!luau.feed_key(VK_RETURN, true));
        assert!(luau.toggle_menu());
        assert!(luau.menu_open());

        let mut checked = 0_i32;
        let mut count = 5_i32;
        let mut gain = 1.0_f32;

        // Frame 1: lay out window with button + same_line checkbox + slider_int + slider_float,
        // verify push_color/pop_color and same_line coordinates, and press Enter on widget 0 (button).
        assert!(luau.feed_key(VK_RETURN, true));
        let mut rec = Recorder::default();
        let mut btn_hit = 0;
        run_frame(context, &mut rec, |b, open| unsafe {
            assert_eq!(open, 1);
            assert_eq!(
                (b.begin_window)(b.ctx, c"Panel".as_ptr(), 10.0, 20.0, 220.0, 200.0, 0),
                1
            );
            (b.push_color)(b.ctx, COLOR_TEXT as u32, 0.25, 0.5, 0.75, 1.0);
            (b.text)(b.ctx, c"Colored".as_ptr());
            (b.pop_color)(b.ctx, 1);
            (b.text)(b.ctx, c"Restored".as_ptr());
            (b.separator)(b.ctx);

            btn_hit = (b.button)(b.ctx, c"Go".as_ptr());
            (b.same_line)(b.ctx);
            assert_eq!((b.checkbox)(b.ctx, c"Flag".as_ptr(), &mut checked), 0);
            assert_eq!(
                (b.slider_int)(b.ctx, c"Count".as_ptr(), &mut count, 0, 10),
                0
            );
            assert_eq!(
                (b.slider_float)(b.ctx, c"Gain".as_ptr(), &mut gain, 0.0, 2.0),
                0
            );
            (b.end_window)(b.ctx);
        });
        assert_eq!(btn_hit, 1);
        assert_eq!(checked, 0);

        // Check color push/pop applied and restored TEXT color, and clip push/pop balanced.
        let colored = rec
            .ops
            .iter()
            .find_map(|op| match op {
                Op::Text { text, rgba, .. } if text == "Colored" => Some(*rgba),
                _ => None,
            })
            .unwrap();
        let restored = rec
            .ops
            .iter()
            .find_map(|op| match op {
                Op::Text { text, rgba, .. } if text == "Restored" => Some(*rgba),
                _ => None,
            })
            .unwrap();
        assert_eq!(colored, [0.25, 0.5, 0.75, 1.0]);
        assert_eq!(restored, DEFAULT_COLORS[COLOR_TEXT]);
        let push_clips = rec
            .ops
            .iter()
            .filter(|op| matches!(op, Op::PushClip(_)))
            .count();
        let pop_clips = rec
            .ops
            .iter()
            .filter(|op| matches!(op, Op::PopClip))
            .count();
        assert_eq!((push_clips, pop_clips), (1, 1));

        // Verify same_line placed checkbox to the right of button at the same Y row.
        let go_y = rec
            .ops
            .iter()
            .find_map(|op| match op {
                Op::Text { text, y, .. } if text == "Go" => Some(*y),
                _ => None,
            })
            .unwrap();
        let flag_tx = rec
            .ops
            .iter()
            .find_map(|op| match op {
                Op::Text { text, x, y, .. } if text == "Flag" => Some((*x, *y)),
                _ => None,
            })
            .unwrap();
        assert!(flag_tx.0 > 60.0);
        assert!((flag_tx.1 - go_y).abs() <= 4.0);

        // Frame 2: keyboard Down -> Space toggles checkbox (widget 1); Down -> Right steps slider_int (widget 2);
        // Down -> Left steps slider_float (widget 3).
        for vk in [VK_DOWN, VK_SPACE, VK_DOWN, VK_RIGHT, VK_DOWN, VK_LEFT] {
            assert!(luau.feed_key(vk, true));
        }
        let mut rec2 = Recorder::default();
        run_frame(context, &mut rec2, |b, _| unsafe {
            (b.begin_window)(b.ctx, c"Panel".as_ptr(), 10.0, 20.0, 220.0, 200.0, 0);
            assert_eq!((b.button)(b.ctx, c"Go".as_ptr()), 0);
            (b.same_line)(b.ctx);
            assert_eq!((b.checkbox)(b.ctx, c"Flag".as_ptr(), &mut checked), 1);
            assert_eq!(
                (b.slider_int)(b.ctx, c"Count".as_ptr(), &mut count, 0, 10),
                1
            );
            assert_eq!(
                (b.slider_float)(b.ctx, c"Gain".as_ptr(), &mut gain, 0.0, 2.0),
                1
            );
            (b.end_window)(b.ctx);
        });
        assert_eq!(checked, 1);
        assert_eq!(count, 6);
        assert!((gain - 0.9).abs() < 0.001);

        // Frame 3: mouse click at 75% across a NO_TITLE window's slider_float at (0, 0, 220, 80)
        // -> inner bar starts at (10, 10) with width 200, so x = 10 + 150 = 160 sets value to 1.5.
        assert!(luau.feed_mouse(0, 160, 20, 0));
        assert!(luau.feed_mouse(1, 0, 0, 0));
        assert!(luau.feed_mouse(0, 0, 0, 0));
        let mut rec3 = Recorder::default();
        run_frame(context, &mut rec3, |b, _| unsafe {
            (b.begin_window)(b.ctx, c"".as_ptr(), 0.0, 0.0, 220.0, 80.0, FLAG_NO_TITLE);
            assert_eq!(
                (b.slider_float)(b.ctx, c"Gain".as_ptr(), &mut gain, 0.0, 2.0),
                1
            );
            (b.end_window)(b.ctx);
        });
        assert!((gain - 1.5).abs() < 0.001);

        // Escape closes the menu and stops consuming input.
        assert!(luau.feed_key(VK_ESCAPE, true));
        assert!(!luau.menu_open());
        assert!(!luau.feed_mouse(0, 10, 10, 0));
    }

    #[test]
    fn canvases_clips_primitives_and_viewport_forward_cleanly_across_ticks_and_frames() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("badge.png"), b"png").unwrap();
        let context: &'static Context = Box::leak(Box::new(Context::new(dir.path())));
        let bridge = Bridge::new(context);

        // Stage creation and strided update outside any active paint frame (as in script init/on_tick).
        let cid = unsafe { (bridge.create_canvas)(bridge.ctx, 2, 2) };
        assert_ne!(cid, 0);
        let strided = [
            10_u8, 20, 30, 255, 40, 50, 60, 255, 0xaa, 0xbb, // row 0 + 2B stride pad
            70, 80, 90, 255, 100, 110, 120, 255, // row 1
        ];
        assert_eq!(
            unsafe { (bridge.update_canvas)(bridge.ctx, cid, strided.as_ptr(), strided.len(), 10) },
            1
        );

        let mut rec = Recorder::default();
        run_frame(context, &mut rec, |b, _| unsafe {
            (b.push_clip_rect)(b.ctx, 4.0, 8.0, 64.0, 48.0);
            (b.draw_rect)(b.ctx, 1.0, 2.0, 10.0, 20.0, 1.0, 0.0, 0.0, 1.0, 0.0);
            (b.draw_rect_outline)(b.ctx, 1.0, 2.0, 10.0, 20.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0);
            (b.draw_line)(b.ctx, 0.0, 0.0, 9.0, 9.0, 1.0, 1.0, 1.0, 1.0, 1.0);
            assert_eq!(
                (b.draw_image)(
                    b.ctx,
                    c"../escape.png".as_ptr(),
                    0.0,
                    0.0,
                    8.0,
                    8.0,
                    1.0,
                    1.0,
                    1.0,
                    1.0
                ),
                0
            );
            assert_eq!(
                (b.draw_image)(
                    b.ctx,
                    c"badge.png".as_ptr(),
                    0.0,
                    0.0,
                    8.0,
                    8.0,
                    1.0,
                    1.0,
                    1.0,
                    1.0
                ),
                1
            );
            assert_eq!(
                (b.draw_canvas)(b.ctx, cid, 5.0, 6.0, 32.0, 32.0, 1.0, 1.0, 1.0, 1.0),
                1
            );
            (b.pop_clip_rect)(b.ctx);
        });
        assert_eq!(
            rec.ops,
            [
                Op::CanvasCreate(1, 2, 2),
                Op::CanvasUpdate(
                    1,
                    vec![
                        10, 20, 30, 255, 40, 50, 60, 255, 70, 80, 90, 255, 100, 110, 120, 255
                    ]
                ),
                Op::PushClip([4.0, 8.0, 64.0, 48.0]),
                Op::Rect([1.0, 2.0, 10.0, 20.0], [1.0, 0.0, 0.0, 1.0]),
                Op::Outline([1.0, 2.0, 10.0, 20.0]),
                Op::Line([0.0, 0.0, 9.0, 9.0]),
                Op::CanvasDraw(1, [5.0, 6.0, 32.0, 32.0]),
                Op::PopClip,
            ]
        );

        // Viewport size remains readable from a tick thread outside an active draw frame.
        let (mut vw, mut vh) = (0.0_f32, 0.0_f32);
        unsafe { (bridge.get_viewport_size)(bridge.ctx, &mut vw, &mut vh) };
        assert_eq!((vw, vh), (1280.0, 720.0));

        // Destroy outside draw queues host destruction for the following frame.
        unsafe { (bridge.destroy_canvas)(bridge.ctx, cid) };
        rec.ops.clear();
        run_frame(context, &mut rec, |b, _| unsafe {
            assert_eq!(
                (b.draw_canvas)(b.ctx, cid, 0.0, 0.0, 8.0, 8.0, 1.0, 1.0, 1.0, 1.0),
                0
            );
        });
        assert_eq!(rec.ops, [Op::CanvasDestroy(1)]);
    }

    #[test]
    fn imgui_id_suffix_strips_display_text_while_preserving_distinct_widget_ids() {
        let cases = [
            ("plain", "Apply", "Apply"),
            ("single_hash", "Slot #1", "Slot #1"),
            ("double_hash", "RESET##front_height", "RESET"),
            ("triple_hash", "Panel###settings_id", "Panel"),
            ("leading_double", "##hidden", ""),
            ("leading_triple", "###id_only", ""),
            ("double_then_triple", "Title##a###b", "Title"),
            ("empty", "", ""),
        ];
        for (name, raw, want) in cases {
            assert_eq!(visible_label(raw), want, "case {name}");
        }
        assert_ne!(
            hash_widget_id("Win##1", "RESET##front_height", 0),
            hash_widget_id("Win##1", "RESET##rear_height", 0)
        );

        let dir = tempfile::tempdir().unwrap();
        let context: &'static Context = Box::leak(Box::new(Context::new(dir.path())));
        let mut checked = 0_i32;
        let mut fval = 1.0_f32;
        let mut ival = 3_i32;
        let mut rec = Recorder::default();
        run_frame(context, &mut rec, |b, _| unsafe {
            (b.begin_window)(
                b.ctx,
                c"Suspension###susp".as_ptr(),
                10.0,
                10.0,
                260.0,
                220.0,
                0,
            );
            let _ = (b.button)(b.ctx, c"RESET##front_height".as_ptr());
            let _ = (b.checkbox)(b.ctx, c"Lock##rear".as_ptr(), &mut checked);
            let _ = (b.slider_float)(b.ctx, c"Height##f1".as_ptr(), &mut fval, 0.0, 2.0);
            let _ = (b.slider_int)(b.ctx, c"Stiff##i1".as_ptr(), &mut ival, 0, 10);
            (b.end_window)(b.ctx);
        });
        let texts: Vec<&str> = rec
            .ops
            .iter()
            .filter_map(|op| match op {
                Op::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            texts,
            ["Suspension", "RESET", "Lock", "Height: 1.00", "Stiff: 3"]
        );
    }

    #[test]
    fn interactive_hud_window_handles_mouse_and_cursor_when_menu_is_closed() {
        unsafe extern "C" fn noop_dispatch(_: i32) -> i32 {
            0
        }
        let dir = tempfile::tempdir().unwrap();
        let context: &'static Context = Box::leak(Box::new(Context::new(dir.path())));
        let luau = Luau {
            dispatch: DispatchFn::SysV(noop_dispatch),
            feed_pad_cb: None,
            context,
        };
        assert!(!luau.menu_open());

        // Passive HUD window (text only) does not activate mouse capture.
        let mut rec0 = Recorder::default();
        run_frame(context, &mut rec0, |b, open| unsafe {
            assert_eq!(open, 0);
            (b.begin_window)(
                b.ctx,
                c"Clock".as_ptr(),
                20.0,
                20.0,
                180.0,
                80.0,
                FLAG_NO_TITLE,
            );
            (b.text)(b.ctx, c"12:00".as_ptr());
            (b.end_window)(b.ctx);
        });
        assert!(!luau.hud_interactive());
        assert!(!luau.feed_mouse(0, 40, 40, 0));

        // Interactive HUD window with button + slider activates mouse handling when menu_open == false.
        let mut val = 0.0_f32;
        let mut rec1 = Recorder::default();
        run_frame(context, &mut rec1, |b, open| unsafe {
            assert_eq!(open, 0);
            (b.begin_window)(
                b.ctx,
                c"".as_ptr(),
                100.0,
                100.0,
                220.0,
                120.0,
                FLAG_NO_TITLE,
            );
            assert_eq!((b.button)(b.ctx, c"Go##hud".as_ptr()), 0);
            assert_eq!(
                (b.slider_float)(b.ctx, c"Mix##hud".as_ptr(), &mut val, 0.0, 1.0),
                0
            );
            (b.end_window)(b.ctx);
        });
        assert!(luau.hud_interactive());

        // Cursor outside window updates position but returns false.
        assert!(!luau.feed_mouse(0, 20, 20, 0));
        // Move inside window onto button at (110..158, 110..134) and click.
        assert!(luau.feed_mouse(0, 100, 100, 0)); // (120, 120)
        assert!(luau.feed_mouse(1, 0, 0, 0));
        assert!(luau.feed_mouse(0, 0, 0, 0));

        let mut rec2 = Recorder::default();
        let mut clicked = 0;
        run_frame(context, &mut rec2, |b, _| unsafe {
            (b.begin_window)(
                b.ctx,
                c"".as_ptr(),
                100.0,
                100.0,
                220.0,
                120.0,
                FLAG_NO_TITLE,
            );
            clicked = (b.button)(b.ctx, c"Go##hud".as_ptr());
            assert_eq!(
                (b.slider_float)(b.ctx, c"Mix##hud".as_ptr(), &mut val, 0.0, 1.0),
                0
            );
            (b.end_window)(b.ctx);
        });
        assert_eq!(clicked, 1);
        // Software cursor rect (3x3 white dot) was painted at (120, 120) even with menu closed.
        assert!(rec2.ops.iter().any(|op| matches!(
            op,
            Op::Rect([x, y, w, h], [r, g, b, a])
                if (*x - 120.0).abs() < 0.1
                    && (*y - 120.0).abs() < 0.1
                    && (*w - 3.0).abs() < 0.1
                    && (*h - 3.0).abs() < 0.1
                    && *r == 1.0 && *g == 1.0 && *b == 1.0 && *a == 1.0
        )));

        // Start dragging slider inside HUD window (button ends at y=134 + 6 = 140, slider at y=140..162, x=110..310).
        assert!(luau.feed_mouse(0, 40, 30, 0)); // (160, 150) => 25% across bar
        assert!(luau.feed_mouse(1, 0, 0, 0));
        let mut rec3 = Recorder::default();
        run_frame(context, &mut rec3, |b, _| unsafe {
            (b.begin_window)(
                b.ctx,
                c"".as_ptr(),
                100.0,
                100.0,
                220.0,
                120.0,
                FLAG_NO_TITLE,
            );
            let _ = (b.button)(b.ctx, c"Go##hud".as_ptr());
            assert_eq!(
                (b.slider_float)(b.ctx, c"Mix##hud".as_ptr(), &mut val, 0.0, 1.0),
                1
            );
            (b.end_window)(b.ctx);
        });
        assert!((val - 0.25).abs() < 0.01);
        // Dragging outside window bounds while holding mouse button still returns true and updates slider.
        assert!(luau.feed_mouse(1, 200, 200, 0)); // (360, 350) outside window, clamped to 1.0
        let mut rec4 = Recorder::default();
        run_frame(context, &mut rec4, |b, _| unsafe {
            (b.begin_window)(
                b.ctx,
                c"".as_ptr(),
                100.0,
                100.0,
                220.0,
                120.0,
                FLAG_NO_TITLE,
            );
            let _ = (b.button)(b.ctx, c"Go##hud".as_ptr());
            assert_eq!(
                (b.slider_float)(b.ctx, c"Mix##hud".as_ptr(), &mut val, 0.0, 1.0),
                1
            );
            (b.end_window)(b.ctx);
        });
        assert!((val - 1.0).abs() < 0.01);
        // Releasing drag consumes release event, then moving outside returns false.
        assert!(luau.feed_mouse(0, 0, 0, 0));
        assert!(!luau.feed_mouse(0, 10, 0, 0));
    }

    #[test]
    fn gamepad_input_queries_state_and_drives_open_menu_navigation() {
        use std::sync::atomic::{AtomicU32, Ordering as AtomicOrdering};
        static CALLBACK_SEEN: AtomicU32 = AtomicU32::new(0);
        unsafe extern "C" fn noop_dispatch(_: i32) -> i32 {
            0
        }
        unsafe extern "C" fn record_pad(connected: i32, pad: *const Pad) {
            if connected != 0 && !pad.is_null() {
                CALLBACK_SEEN.store(unsafe { (*pad).buttons }, AtomicOrdering::Relaxed);
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let context: &'static Context = Box::leak(Box::new(Context::new(dir.path())));
        let luau = Luau {
            dispatch: DispatchFn::SysV(noop_dispatch),
            feed_pad_cb: Some(FeedPadFn::SysV(record_pad)),
            context,
        };

        // Closed menu: queries update, nav mask is 0.
        let p1 = Pad {
            buttons: PAD_A,
            left_x: 0.75,
            right_trigger: 0.5,
            ..Pad::default()
        };
        assert_eq!(luau.feed_pad(Some(p1)), 0);
        assert!(luau.pad_is_down(PAD_A));
        assert!(luau.pad_just_pressed(PAD_A));
        assert!((luau.pad_axis(0) - 0.75).abs() < 1e-5);
        assert!((luau.pad_axis(5) - 0.5).abs() < 1e-5);
        assert_eq!(luau.pad_axis(99), 0.0);
        assert_eq!(CALLBACK_SEEN.load(AtomicOrdering::Relaxed), PAD_A);

        // Holding A across a second poll clears just_pressed.
        assert_eq!(luau.feed_pad(Some(p1)), 0);
        assert!(luau.pad_is_down(PAD_A));
        assert!(!luau.pad_just_pressed(PAD_A));
        assert_eq!(luau.feed_pad(None), 0);
        assert!(!luau.pad_is_down(PAD_A));

        // Open menu: D-Pad Down + A activates second widget (checkbox); B closes menu.
        assert!(luau.toggle_menu());
        let mut checked = 0_i32;
        let mut rec = Recorder::default();
        run_frame(context, &mut rec, |b, _| unsafe {
            (b.begin_window)(b.ctx, c"Pad".as_ptr(), 10.0, 10.0, 200.0, 120.0, 0);
            let _ = (b.button)(b.ctx, c"First".as_ptr());
            let _ = (b.checkbox)(b.ctx, c"Second".as_ptr(), &mut checked);
            (b.end_window)(b.ctx);
        });
        assert_eq!(
            luau.feed_pad(Some(Pad {
                buttons: PAD_DOWN,
                ..Pad::default()
            })),
            PAD_NAV_MASK
        );
        assert_eq!(
            luau.feed_pad(Some(Pad {
                buttons: PAD_A,
                ..Pad::default()
            })),
            PAD_NAV_MASK
        );
        run_frame(context, &mut rec, |b, _| unsafe {
            (b.begin_window)(b.ctx, c"Pad".as_ptr(), 10.0, 10.0, 200.0, 120.0, 0);
            assert_eq!((b.button)(b.ctx, c"First".as_ptr()), 0);
            assert_eq!((b.checkbox)(b.ctx, c"Second".as_ptr(), &mut checked), 1);
            (b.end_window)(b.ctx);
        });
        assert_eq!(checked, 1);

        assert_eq!(
            luau.feed_pad(Some(Pad {
                buttons: PAD_B,
                ..Pad::default()
            })),
            PAD_NAV_MASK
        );
        assert!(!luau.menu_open());
    }
}
