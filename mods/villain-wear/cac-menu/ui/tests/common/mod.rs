#![allow(dead_code)]

use std::sync::Arc;

use cac_core::{Catalog, GateInfo, Gender, TryOnStatus};
use cac_ui::app::{Hit, card_plate, App, Input, Key, CARD_PLATE_H, THUMB_D};
use cac_ui::backend::{Controls, FrameWork, HookState, WardrobeMode};
use cac_ui::canvas::{Canvas, Rect};
use cac_ui::draw::PRINT_BADGE_R;
use cac_ui::mock::{MockBackend, MockControls};
use cac_ui::text::Text;
use cac_ui::thumbs::AtlasError;

pub const MODELS: &str = "# c\n\
    0x63073d1ee4a0783a\tcs_vicki\tVicki\tped\tnpc\tkerosene,menyoo\n\
    0x6b13b6b43f959856\tplayer_story000_00\tLucia\tplayer\tplayer\tkerosene,menyoo\n\
    0xfbf1dae41545b75d\tplayer_story000_01\tJason\tplayer\tplayer\tmenyoo\n\
    0x95460bfdb3907738\tcs_mandy\tMandy\tped\tnpc\tkerosene\n\
    0xb829b6f94cbeb681\t\tActivity NPC (M) #B829\tped\tnpc\tmenyoo\n\
    0x0000000000000042\t\t\tped\tnpc\tmenyoo\n\
    0x0000000000000043\ta_m_y_beach_00\tBeach Guy\tped\tnpc\tmenyoo\n\
    0x0000000000000044\tcrm_dog_01\tDog\tanimal\tAnimals/Mammals/Land\tmenyoo\n\
    0x0000000000000045\tcs_zed\tZed\tped\tnpc\tmenyoo\n\
    0x00408eadca42bef4\t\tHulls Seacab\tvehicle\tvehicle\tmenyoo\n";

pub fn start_app(cat: Catalog, start: &[u32], body: Gender) -> App {
    let mut backend = MockBackend::new(Arc::new(cat), start, body);
    backend.slow = false;
    start_app_with(backend, body)
}

pub fn start_app_with(backend: MockBackend, body: Gender) -> App {
    App::new(Box::new(backend), Text::embedded().expect("embedded font"), body)
}

pub fn frames(app: &mut App, cv: &mut Canvas, n: usize) {
    for _ in 0..n {
        app.frame(&Input { dt_ms: 16, ..Input::default() }, cv);
    }
}

pub fn step(app: &mut App, cv: &mut Canvas, keys: &[Key]) {
    let i = Input { keys: keys.to_vec(), pad: true, dt_ms: 16, ..Input::default() };
    app.frame(&i, cv);
}

pub struct Rig {
    pub app: App,
    pub cv: Canvas,
    pub mouse: Option<(f32, f32)>,
    pub dt: u32,
}

impl Rig {
    pub fn on(app: App, w: u32, h: u32) -> Rig {
        Rig { app, cv: Canvas::new(w, h), mouse: None, dt: 16 }
    }

    pub fn step(&mut self, f: impl FnOnce(&mut Input)) {
        let mut i = Input { mouse: self.mouse, dt_ms: self.dt, ..Input::default() };
        f(&mut i);
        self.app.frame(&i, &mut self.cv);
        if self.dt < 16 {
            self.idle(16 - self.dt);
        }
    }

    pub fn frames(&mut self, ms: u32, f: impl Fn(&mut Input)) {
        let mut left = ms;
        while left > 0 {
            let dt = left.min(self.dt);
            let mut i = Input { mouse: self.mouse, dt_ms: dt, ..Input::default() };
            f(&mut i);
            self.app.frame(&i, &mut self.cv);
            left -= dt;
        }
    }

    pub fn idle(&mut self, ms: u32) {
        self.frames(ms, |_| {});
    }

    pub fn click(&mut self) {
        self.step(|i| i.click = true);
    }

    pub fn right_click(&mut self) {
        self.step(|i| i.right_click = true);
    }

    pub fn key(&mut self, k: Key) {
        self.step(|i| {
            i.pad = true;
            i.keys = vec![k];
        });
    }

    pub fn click_at(&mut self, p: (f32, f32)) {
        self.mouse = Some(p);
        self.click();
        self.mouse = None;
        self.step(|_| {});
    }

    pub fn type_search(&mut self, s: &str) {
        self.step(|i| i.keys.push(Key::Search));
        let s = s.to_string();
        self.step(move |i| i.typed = s);
        self.step(|i| i.keys.push(Key::Accept));
        self.idle(50);
    }

    pub fn status(&self) -> TryOnStatus {
        self.app.status_view().status.clone()
    }

    pub fn card_holding(&self, item: u32) -> usize {
        (0..self.app.result_count()).find(|&i| self.app.card_items(i).is_some_and(|v| v.contains(&item))).unwrap_or_else(|| panic!("no card for {item:x}"))
    }

    pub fn var(&self, item: u32) -> (usize, usize) {
        let c = self.card_holding(item);
        (c, self.app.card_items(c).unwrap().iter().position(|&i| i == item).unwrap())
    }

    pub fn show(&mut self, item: u32) -> usize {
        let (c, v) = self.var(item);
        self.mouse = Some(self.app.pos(Hit::CardChip(c, v)).unwrap_or_else(|| panic!("chip of {item:x} laid out")));
        self.idle(40);
        c
    }

    pub fn px(&self, x: f32, y: f32) -> [u8; 4] {
        let i = ((y as u32 * self.cv.w + x as u32) * 4) as usize;
        [self.cv.px[i], self.cv.px[i + 1], self.cv.px[i + 2], self.cv.px[i + 3]]
    }

    pub fn scale(&self, card: usize) -> f32 {
        self.app.card_picture_rect(card).unwrap().h / THUMB_D
    }

    pub fn plate(&self, card: usize) -> Rect {
        let pic = self.app.card_picture_rect(card).unwrap();
        let k = self.scale(card);
        let cr = self.app.card_rect(card).unwrap();
        let inset = card_plate(Rect::new(0.0, 0.0, 100.0, 100.0)).x * k;
        let cy = pic.y + pic.h / 2.0;
        Rect::new(cr.x + inset, cy - CARD_PLATE_H * k / 2.0, cr.w - 2.0 * inset, CARD_PLATE_H * k)
    }

    pub fn badge(&self, card: usize) -> [u8; 4] {
        let p = self.plate(card);
        let k = self.scale(card);
        self.px(p.x + p.w - (PRINT_BADGE_R + 10.0) * k, p.y + p.h - (PRINT_BADGE_R + 10.0) * k)
    }
}

pub struct R {
    pub tx: Text,
    pub cv: Canvas,
}

pub fn rig(w: u32, h: u32) -> R {
    R { tx: Text::embedded().expect("embedded font"), cv: Canvas::new(w, h) }
}

pub fn canvas_hash(cv: &Canvas) -> u64 {
    cv.px.iter().fold(0xcbf29ce484222325u64, |h, b| (h ^ *b as u64).wrapping_mul(0x100000001b3))
}

pub fn centre(r: &Rect) -> (f32, f32) {
    (r.x + r.w / 2.0, r.y + r.h / 2.0)
}

pub const DOG: u64 = 0x44;

pub const ZED: u64 = 0x45;

pub fn click(app: &mut App, cv: &mut Canvas, p: (f32, f32)) {
    app.frame(&Input { mouse: Some(p), dt_ms: 16, ..Input::default() }, cv);
    app.frame(&Input { mouse: Some(p), click: true, dt_ms: 16, ..Input::default() }, cv);
    frames(app, cv, 3);
}

pub const TABLE: &str = include_str!("../../../core/tests/fixtures/basemesh.tsv");

pub const CYAN: [u8; 4] = [0, 255, 255, 255]; // print panel

pub const YELLOW: [u8; 4] = [255, 255, 0, 255]; // print chip

pub fn cell(px: u32, rgba: [u8; 4]) -> Vec<u8> {
    rgba.iter().copied().cycle().take((px * px * 4) as usize).collect()
}

pub fn rgb(c: [u8; 4]) -> [u8; 3] {
    [c[0], c[1], c[2]]
}

pub fn catalog_tsv() -> String {
    let mut s = String::new();
    let mut id = 1;
    for (cat, n) in [("Hats & Caps", 40), ("Jackets & Coats", 14), ("Shoes", 12), ("Hairstyles", 30), ("Hair Color", 18), ("Tattoos", 20), ("Makeup", 9)] {
        for i in 0..n {
            s.push_str(&format!("{id}\tU\t{cat}\t{cat} {i:02}\n"));
            id += 1;
        }
    }
    s
}

pub fn controls(worst: bool) -> MockControls {
    let mut c = MockControls::new();
    if worst {
        // the tallest Character screen: the 4 line hook banner, the commit card and a fault
        c.state = Controls {
            mod_on: true,
            look: 14,
            look_count: 15,
            wardrobe: WardrobeMode::Auto,
            saved_pieces: 7,
            commit: c.state.commit.clone(),
            hooks: HookState::Refused { reason: "a patch site is already in use by another tool".into(), other_tool: true },
            frame_work: FrameWork::On,
        };
    }
    c
}

pub const CLOTHES: &str = "1\tU\tHats & Caps\tAlpha Hat\n5\tF\tShoes\tBoot\n6\tU\tJackets & Coats\tDenim Jacket\n";

pub const VEHICLE: u64 = 0x00408eadca42bef4;

pub fn e(line: usize, what: &'static str) -> AtlasError {
    AtlasError { line, what }
}

pub fn calm() -> GateInfo {
    GateInfo {
        player_present: Some(true),
        paused: Some(false),
        in_vehicle: Some(false),
        wanted_stars: Some(0),
        health_fraction: Some(1.0),
        loading: Some(false),
        cutscene: Some(false),
        mission: Some(false),
        interior_transition: Some(false),
        phone_open: Some(false),
        swimming: Some(false),
        ragdoll: Some(false),
    }
}
