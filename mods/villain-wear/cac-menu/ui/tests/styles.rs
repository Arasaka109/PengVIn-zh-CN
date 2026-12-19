//! Wear styles (findings/CS-wear-styles.md): the open strip's Style row offers the selected variation's styles
//! (tucked, open, hood up, ...); hovering a style tries the piece on in it, a click or A keeps it; the kept piece keeps
//! its style through Keep, Undo / Redo / Reset and the look the host saves and wears. Embedded font: these never skip.

mod common;
use common::*;

use cac_core::{Catalog, Gender, Piece, StyleTable, TryOnStatus as S, DEFAULT_PACK};
use cac_ui::app::{Hit, Key};

const TUCKED: u32 = 0x7374_b376;
const ROLLED: u32 = 0x8b0d_4335;
const CLOSED: u32 = 0x668e_b5c3;

const CATALOG: &str = "00000010\tU\tT-Shirts & Tops\tCrew Tee\tRed\tkerosene\n\
00000011\tU\tT-Shirts & Tops\tCrew Tee\tBlue\tkerosene\n\
00000020\tU\tJackets & Coats\tBomber\tOlive\tkerosene\n\
00000030\tU\tPants\tSlacks\tCharcoal\tkerosene\n";

fn styles_tsv() -> String {
    let mut s = String::from("# item\tvar\tlabel\tdrawable\tsource\n");
    for item in ["00000010", "00000011"] {
        s.push_str(&format!("{item}\t44e21c90\tbase\ttshirtcrewneck_fr1_000_slim_cc_un_long_full\tr\n"));
        s.push_str(&format!("{item}\t7374b376\ttucked_long_tshirt\ttshirtcrewneck_fr1_000_slim_cc_tu_long_full\tr\n"));
        s.push_str(&format!("{item}\t8b0d4335\tuntucked_rolled_tshirt\ttshirtcrewneck_fr1_000_slim_cc_un_roll_full\tr\n"));
    }
    s.push_str("00000020\t44e21c90\tbase\tjacketbomber_fr1_000_regular_o_hl_long_full\tr\n");
    s.push_str("00000020\t668eb5c3\t\tjacketbomber_fr1_000_regular_c_hl_long_full\tr\n");
    s
}

impl Rig {
    fn new(with_styles: bool) -> Rig {
        let mut c = Catalog::from_tsv(CATALOG).unwrap();
        if with_styles {
            c.set_styles(StyleTable::from_tsv(&styles_tsv()).unwrap());
        }
        let mut r = Rig::on(start_app(c, &[], Gender::Female), 1920, 1080);
        r.idle(100);
        r
    }
    fn press(&mut self) {
        self.click();
        self.idle(50);
    }
    fn worn(&self) -> Vec<Piece> {
        self.app.status_view().committed.outfit.pieces().to_vec()
    }
    /// Clicks the card holding `item`: its strip opens under its row.
    fn open(&mut self, item: u32) -> usize {
        let i = self.card_holding(item);
        self.mouse = self.app.pos(Hit::Card(i));
        self.idle(50);
        self.press();
        // the pointer moves a little: the hold after opening ends
        self.mouse = self.mouse.map(|(x, y)| (x + 8.0, y));
        self.idle(50);
        i
    }
    fn pill(&mut self, k: usize) {
        self.mouse = self.app.pos(Hit::Style(k));
        assert!(self.mouse.is_some(), "style pill {k} is not laid out");
        self.idle(700);
    }
}

#[test]
fn the_strip_offers_the_styles_with_readable_labels() {
    let mut r = Rig::new(true);
    let i = r.open(0x10);
    let (item, labels, cur) = r.app.style_row(i).expect("a Style row under the tee's colours");
    assert_eq!(item, 0x10);
    assert_eq!(labels, vec!["Untucked, long", "Tucked, long", "Untucked, rolled sleeves"]);
    assert_eq!(cur, 0, "nothing chosen or worn: the default style");
    // a card without styles has no row
    r.mouse = None;
    let j = r.open(0x30);
    assert!(r.app.style_row(j).is_none(), "the slacks have one version and no styles: no strip");
}

#[test]
fn hovering_a_style_previews_it_and_a_click_keeps_it() {
    let mut r = Rig::new(true);
    r.open(0x10);
    r.pill(1);
    assert_eq!(r.status(), S::Previewing(Piece { item: 0x10, pack: TUCKED }), "hover tries the tee on tucked");
    r.press();
    r.idle(300);
    assert!(r.worn().contains(&Piece { item: 0x10, pack: TUCKED }), "kept tucked: {:?}", r.worn());
    assert_eq!(r.app.take_kept_styled(), vec![(0x10, Some(TUCKED))], "the host hears the style with the keep");
    // the other colour of the card is tried in the same style
    let blue = r.app.pos(Hit::Swatch(1)).expect("Blue swatch");
    r.mouse = Some(blue);
    r.idle(700);
    assert_eq!(r.status(), S::Previewing(Piece { item: 0x11, pack: TUCKED }));
}

#[test]
fn a_worn_piece_changes_style_instead_of_coming_off_and_undo_brings_the_old_one() {
    let mut r = Rig::new(true);
    let i = r.open(0x10);
    r.pill(1);
    r.press();
    r.idle(300);
    assert!(r.worn().contains(&Piece { item: 0x10, pack: TUCKED }));
    r.app.take_kept_styled();
    // rolled sleeves on the worn tee: kept in the new style, not taken off
    r.pill(2);
    assert_eq!(r.status(), S::Previewing(Piece { item: 0x10, pack: ROLLED }));
    r.press();
    r.idle(300);
    assert!(r.worn().contains(&Piece { item: 0x10, pack: ROLLED }), "{:?}", r.worn());
    assert!(!r.worn().iter().any(|p| p.item == 0x10 && p.pack == TUCKED), "one tee, in one style");
    assert_eq!(r.app.take_kept_styled(), vec![(0x10, Some(ROLLED))]);
    // the row shows the worn style as current
    assert_eq!(r.app.style_row(i).map(|x| x.2), Some(2));
    // the default style is a choice too
    r.pill(0);
    r.press();
    r.idle(300);
    assert!(r.worn().contains(&Piece { item: 0x10, pack: DEFAULT_PACK }));
    assert_eq!(r.app.take_kept_styled(), vec![(0x10, Some(DEFAULT_PACK))]);
    // Undo: rolled again; Undo: tucked; Redo: rolled; Reset: nothing
    r.mouse = None;
    r.key(Key::Undo);
    r.idle(300);
    assert!(r.worn().contains(&Piece { item: 0x10, pack: ROLLED }), "{:?}", r.worn());
    r.key(Key::Undo);
    r.idle(300);
    assert!(r.worn().contains(&Piece { item: 0x10, pack: TUCKED }), "{:?}", r.worn());
    r.key(Key::Redo);
    r.idle(300);
    assert!(r.worn().contains(&Piece { item: 0x10, pack: ROLLED }));
    // a hover of the worn tee (no style chosen since the undo) goes out in the style it is worn in
    let c = r.card_holding(0x10);
    r.mouse = r.app.pos(Hit::Card(c));
    r.idle(700);
    assert_eq!(r.status(), S::Previewing(Piece { item: 0x10, pack: ROLLED }));
}

#[test]
fn a_single_version_with_styles_opens_its_strip_and_keeps_a_style() {
    let mut r = Rig::new(true);
    let i = r.open(0x20);
    assert!(!r.worn().iter().any(|p| p.item == 0x20), "a click on the card opens the styles, it does not keep: {:?}", r.worn());
    let (_, labels, _) = r.app.style_row(i).expect("the bomber's styles");
    assert_eq!(labels, vec!["Open", "Closed"]);
    r.pill(1);
    assert_eq!(r.status(), S::Previewing(Piece { item: 0x20, pack: CLOSED }));
    r.press();
    r.idle(300);
    assert!(r.worn().contains(&Piece { item: 0x20, pack: CLOSED }));
}

#[test]
fn the_pad_walks_into_the_style_row_and_keeps_a_style() {
    let mut r = Rig::new(true);
    let c = r.card_holding(0x10);
    while !matches!(r.app.cursor(), Hit::Card(_)) {
        r.key(Key::Down);
    }
    while r.app.focus_index() != c {
        r.key(if r.app.focus_index() < c { Key::Right } else { Key::Left });
    }
    r.key(Key::Accept); // keeps the shown colour and opens the strip
    r.idle(300);
    assert!(matches!(r.app.cursor(), Hit::Swatch(_) | Hit::Style(_) | Hit::StripZones));
    r.key(Key::Down); // from the only swatch row: into the Style row
    assert!(r.app.style_row(c).is_some());
    r.key(Key::Right);
    r.idle(700);
    assert_eq!(r.status(), S::Previewing(Piece { item: 0x10, pack: TUCKED }), "focus on a style tries it on");
    r.key(Key::Up);
    r.key(Key::Down);
    r.key(Key::Right);
    r.key(Key::Right);
    r.idle(700);
    assert_eq!(r.status(), S::Previewing(Piece { item: 0x10, pack: ROLLED }));
    r.key(Key::Accept);
    r.idle(300);
    assert!(matches!(r.app.cursor(), Hit::Card(_)));
    assert!(r.worn().contains(&Piece { item: 0x10, pack: ROLLED }), "{:?}", r.worn());
}

#[test]
fn without_a_style_table_nothing_changes() {
    let mut r = Rig::new(false);
    let i = r.open(0x10);
    assert!(r.app.style_row(i).is_none());
    // the bomber has one version and no styles: a click keeps it as before
    r.mouse = None;
    r.idle(50);
    let b = r.card_holding(0x20);
    r.mouse = r.app.pos(Hit::Card(b));
    r.idle(700);
    r.press();
    r.idle(300);
    assert!(r.worn().contains(&Piece::new(0x20)));
}
