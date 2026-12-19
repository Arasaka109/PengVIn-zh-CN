//! The None / Default cards (owner 12-11, r18g: "Clicking 'default' or 'none' doesn't seem to actually apply those
//! options"): a click on the card changes the look, queues one change for the host's copy, and Undo brings it back.
//! Worn indicators (owner 12-11): a keep shows WORN on the card and WEARING on the character at once; a refusal
//! reverts it with a note; undo clears it; Wear turns the top pill to Worn.

mod common;
use common::*;

use cac_core::wardrobe_reset::Card;
use cac_core::{Catalog, Gender, Piece};
use cac_ui::app::{Hit, Btn, Key, Tab};

const CATALOG: &str = "00000001\tU\tHats & Caps\tCap\n00000002\tU\tHats & Caps\tBeanie\n00000003\tF\tHairstyles\tBob\n\
00000004\tF\tHairstyles\tPixie\n00000005\tU\tShoes\tBoot\n00000006\tU\tHats & Caps\tFedora\n";

impl Rig {
    fn new(start: &[u32]) -> Rig {
        let mut r = Rig::on(start_app(Catalog::from_tsv(CATALOG).unwrap(), start, Gender::Female), 1920, 1080);
        r.idle(100);
        r
    }
    fn press(&mut self) {
        self.click();
        self.idle(100);
    }
    fn tab(&mut self, t: Tab) {
        self.mouse = Some(self.app.pos(Hit::Tab(t)).unwrap());
        self.idle(50);
        self.press();
    }
    fn chip(&mut self, name: &str) {
        self.mouse = Some(self.app.pos(self.app.chip_named(name)).unwrap_or_else(|| panic!("no chip {name}")));
        self.idle(50);
        self.press();
    }
    fn card(&mut self, card: Card) {
        let i = (0..self.app.result_count())
            .find(|&i| self.app.card_items(i).and_then(|v| cac_core::wardrobe_reset::decode(v[0])).is_some_and(|(_, c)| c == card))
            .unwrap_or_else(|| panic!("no card {card:?}"));
        self.mouse = self.app.pos(Hit::Card(i));
        self.idle(50);
        self.press();
    }
    fn worn(&self) -> Vec<u32> {
        self.app.status_view().committed.outfit.pieces().iter().map(|p| p.item).collect()
    }
    fn cap(&mut self) -> usize {
        self.tab(Tab::Headwear);
        self.chip("Hats & Caps");
        self.card_holding(1)
    }
    fn click_card(&mut self, i: usize) {
        self.mouse = self.app.pos(Hit::Card(i));
        self.idle(50);
        self.press();
        self.idle(600);
    }
    fn pad_key(&mut self, k: Key) {
        self.mouse = None;
        self.key(k);
        self.idle(50);
    }
}

#[test]
fn none_card_takes_the_kind_off_and_queues_one_host_change() {
    let mut r = Rig::new(&[1, 5]);
    r.tab(Tab::Headwear);
    r.chip("Hats & Caps");
    r.card(Card::None);
    assert!(!r.worn().contains(&1) && r.worn().contains(&5), "the cap is off, the boots stay: {:?}", r.worn());
    assert_eq!(r.app.take_kind_changes(), vec![(vec![1], vec![])]);
}

#[test]
fn default_card_puts_the_start_piece_back() {
    let mut r = Rig::new(&[1, 5]);
    r.tab(Tab::Headwear);
    r.chip("Hats & Caps");
    r.app.set_default_outfit(Some(vec![Piece::new(2), Piece::new(5)]));
    r.card(Card::Default);
    assert!(r.worn().contains(&2) && r.worn().contains(&5) && !r.worn().contains(&1), "{:?}", r.worn());
    assert_eq!(r.app.take_kind_changes(), vec![(vec![1], vec![(2, cac_core::DEFAULT_PACK)])]);
}

// r18g live: the cards read the menu's own look, but on the preview copy the worn pieces are the takeover's base
// (`set_host_worn`), which holds pieces the menu's look never had. None found nothing to take off ("already").
#[test]
fn none_card_takes_off_what_the_host_copy_wears_not_only_the_menus_look() {
    let mut r = Rig::new(&[5]);
    r.app.set_host_worn(Some(vec![1, 5]));
    r.tab(Tab::Headwear);
    r.chip("Hats & Caps");
    r.card(Card::None);
    assert_eq!(r.app.take_kind_changes(), vec![(vec![1], vec![])], "the host's cap comes off its copy");
    // the host publishes its new base: the cap is no longer shown as kept
    r.app.set_host_worn(Some(vec![5]));
    r.card(Card::None);
    assert!(r.app.take_kind_changes().is_empty(), "nothing left to take off");
}

#[test]
fn default_card_puts_the_default_outfits_piece_on_the_host_copy() {
    let mut r = Rig::new(&[5]);
    r.app.set_host_worn(Some(vec![1, 5]));
    r.app.set_default_outfit(Some(vec![Piece::new(2), Piece::new(5)]));
    r.tab(Tab::Headwear);
    r.chip("Hats & Caps");
    r.card(Card::Default);
    assert_eq!(r.app.take_kind_changes(), vec![(vec![1], vec![(2, cac_core::DEFAULT_PACK)])]);
}

#[test]
fn none_card_is_one_undo_step_that_brings_the_piece_back() {
    let mut r = Rig::new(&[1, 5]);
    r.app.set_host_worn(Some(vec![1, 5]));
    r.tab(Tab::Headwear);
    r.chip("Hats & Caps");
    r.card(Card::None);
    assert!(!r.worn().contains(&1));
    r.app.take_kind_changes();
    r.pad_key(Key::Undo);
    r.idle(50);
    assert!(r.worn().contains(&1), "undo: {:?}", r.worn());
    assert!(!r.app.take_look_actions().is_empty(), "the host hears the undo");
}

// owner 12-13: "all worn items show as removable cards in the proper tabs": a worn piece no catalog lists (a story or
// Protagonist Swap look's) is a chip on Clothing under its id and comes off; a body part is never offered.
#[test]
fn a_worn_piece_no_catalog_lists_is_a_removable_chip_but_a_body_part_is_not() {
    let unknown = 0x9d40_f390;
    let body = 0x322b_75c7;
    assert!(cac_core::people::is_head_or_body(body));
    let mut r = Rig::new(&[5]);
    let lucia = cac_core::outfits::LUCIA_BODY[0];
    // owner 12-13: only pieces the host names as clothing get a chip (teeth and hair did, and taking one off stripped
    // the look), and only under their own category chip (Pants shows pants)
    let teeth = 0x1111_2222;
    let top = 0x3333_4444;
    r.app.set_worn_labels(vec![(unknown, "Mandy's shoes".into(), "Shoes".into()), (top, "Mandy's top".into(), "T-Shirts & Tops".into())]);
    r.app.set_host_worn(Some(vec![5, unknown, body, lucia, teeth, top]));
    r.tab(Tab::Clothing);
    r.idle(100);
    // one Shoes card is too few for its own chip (MIN_CHIP_CARDS): the shoes are under "Other"
    r.app.set_category(Some("Other".into()));
    r.idle(100);
    assert_eq!(r.app.current_category(), Some("Other"));
    let (shown, more) = r.app.wear_counts();
    assert_eq!(shown + more, 2, "the boot and the named shoes; not the body parts, the unnamed piece or the top");
    let i = (0..shown).find(|&i| r.app.wear_item(i) == Some(unknown)).expect("the unlisted piece has a chip");
    r.mouse = r.app.geo().wear.get(i).and_then(|w| r.app.pos(Hit::Wear(w.0)));
    r.idle(50);
    r.press();
    assert!(r.app.take_removed().contains(&unknown), "its chip takes it off the host's copy");
}

// owner 12-16: a Random card first on every kind; it wears one of that kind's cards the body can wear.
#[test]
fn random_card_is_first_and_wears_another_piece_of_the_kind() {
    let mut r = Rig::new(&[1, 5]);
    r.tab(Tab::Headwear);
    r.chip("Hats & Caps");
    let first = r.app.card_items(0).and_then(|v| cac_core::wardrobe_reset::decode(v[0]));
    assert_eq!(first.map(|(_, c)| c), Some(Card::Random), "Random is the first card");
    r.card(Card::Random);
    r.idle(3000);
    let worn = r.worn();
    assert!(worn.contains(&2) || worn.contains(&6), "a new hat: {worn:?}");
    assert!(worn.contains(&5), "the boots stay: {worn:?}");
}

// owner 12-16: Random look in the top bar, left of Undo: a hairstyle goes on, the hat comes off, one host change.
#[test]
fn random_look_button_changes_hair_and_takes_the_hat_off_in_one_change() {
    let mut r = Rig::new(&[1, 5]);
    let undo = r.app.pos(Hit::Btn(Btn::Undo)).expect("Undo");
    let random = r.app.pos(Hit::Btn(Btn::RandomLook)).expect("Random look button");
    let character = r.app.pos(Hit::Btn(Btn::RandomCharacter)).expect("Random character button");
    assert!(random.0 < character.0 && character.0 < undo.0, "Random look, Random character, then Undo");
    r.mouse = Some(random);
    r.idle(50);
    r.press();
    let changes = r.app.take_kind_changes();
    assert_eq!(changes.len(), 1, "{changes:?}");
    let (off, on) = &changes[0];
    assert_eq!(off, &vec![1], "the hat comes off");
    assert!(on.iter().any(|(i, _)| *i == 3 || *i == 4), "a hairstyle goes on: {on:?}");
}

#[test]
fn keep_shows_worn_at_once_and_stays_when_the_host_confirms() {
    let mut r = Rig::new(&[5]);
    r.app.set_host_worn(Some(vec![5]));
    let c = r.cap();
    assert!(!r.app.card_worn(c));
    r.click_card(c);
    assert!(r.app.card_worn(c), "optimistic WORN before the host confirms");
    assert!(r.app.character_wear_label().is_some_and(|t| t.starts_with("WEARING")), "{:?}", r.app.character_wear_label());
    r.app.set_host_worn(Some(vec![1, 5]));
    r.idle(200);
    assert!(r.app.card_worn(c));
    assert!(r.app.card_wear_note(c).is_none());
}

#[test]
fn refusal_reverts_the_card_with_a_note() {
    let mut r = Rig::new(&[5]);
    r.app.set_host_worn(Some(vec![5]));
    let c = r.cap();
    r.click_card(c);
    assert!(r.app.card_worn(c));
    r.app.report_wear_refused(1);
    r.idle(50);
    assert!(!r.app.card_worn(c));
    assert_eq!(r.app.card_wear_note(c), Some("Couldn't wear this"));
    assert_eq!(r.app.character_wear_label(), None);
    r.idle(4500);
    assert_eq!(r.app.card_wear_note(c), None, "the note goes");
}

#[test]
fn an_unconfirmed_keep_times_out_as_a_refusal() {
    let mut r = Rig::new(&[5]);
    r.app.set_host_worn(Some(vec![5]));
    let c = r.cap();
    r.click_card(c);
    r.idle(13000);
    assert!(!r.app.card_worn(c));
    assert_eq!(r.app.card_wear_note(c), Some("Couldn't wear this"));
}

#[test]
fn undo_removes_the_badge_and_the_label() {
    let mut r = Rig::new(&[5]);
    r.app.set_host_worn(Some(vec![5]));
    let c = r.cap();
    r.click_card(c);
    assert!(r.app.card_worn(c));
    r.pad_key(Key::Undo);
    assert!(!r.app.card_worn(c), "undo");
    assert_eq!(r.app.character_wear_label(), None);
}

#[test]
fn label_reads_wearing_with_the_name_then_plain() {
    let mut r = Rig::new(&[5]);
    let c = r.cap();
    r.click_card(c);
    let t = r.app.character_wear_label().expect("label");
    assert!(t.starts_with("WEARING "), "{t}");
    r.idle(2600);
    assert_eq!(r.app.character_wear_label().as_deref(), Some("WEARING"));
}

#[test]
fn pad_accept_keeps_too() {
    let mut r = Rig::new(&[5]);
    r.app.set_host_worn(Some(vec![5]));
    let c = r.cap();
    r.mouse = None;
    for _ in 0..40 {
        if r.app.focus_index() == c {
            break;
        }
        r.pad_key(Key::Right);
    }
    assert_eq!(r.app.focus_index(), c);
    r.idle(700);
    r.pad_key(Key::Accept);
    assert!(r.app.card_worn(c));
}

#[test]
fn wear_turns_the_pill_to_worn_until_the_next_change() {
    let mut r = Rig::new(&[5]);
    let c = r.cap();
    r.click_card(c);
    assert_eq!(r.app.look_chip().0, "Changed");
    r.pad_key(Key::Wear);
    r.pad_key(Key::Accept);
    assert!(r.app.take_wear());
    assert_eq!(r.app.look_chip().0, "Worn");
    r.pad_key(Key::Undo);
    assert_ne!(r.app.look_chip().0, "Worn");
}
