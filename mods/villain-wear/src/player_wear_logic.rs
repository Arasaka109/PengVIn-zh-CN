//! Wear on the player: the pure part (host-tested through `dll/probe-pure`, `#[path]` include). Which owned wardrobe
//! items come off and which go on so the player's inventory wardrobe matches the menu's base look, how an inventory
//! record reads, and which wardrobe belongs to the played character. The title calls are in `player_wear.rs`.
//!
//! Method: Kerosene (THIRD-PARTY, MIT, Copyright 2026 ACDevkit and the Kerosene contributors; see NOTICE.md),
//! `src/wardrobe.cpp` `load`, `applyList`, `isBody` (issue #13: the body item is never taken off), `Rec`.

/// The body items every story wardrobe holds (Kerosene kMale / kFemale). Never taken off, never put on, never counted.
pub const BODY_MALE: u32 = 0x28B9_713F;
pub const BODY_FEMALE: u32 = 0xF318_83A7;
/// Inventory tree items and slot (Kerosene kCharacterItem, kWardrobeItem, kWardrobeSlot).
pub const CHARACTER_ITEM: u32 = 0x4F31_C2D3;
pub const WARDROBE_ITEM: u32 = 0x350B_CC77;
pub const WARDROBE_SLOT: u32 = 0x3DAB_BFA7;
/// VI_GET_PERSCHAR_CHARACTER_HASH answers for Lucia (Kerosene kLucia); anything else is Jason.
pub const CHAR_LUCIA: u32 = 0xD058_819F;
pub const CHAR_JASON: u32 = 0x072B_3FF4;
/// Size of the record INVENTORY_GET_INVENTORY_ITEM fills (Kerosene `Rec`, 128 bytes, 16-aligned).
pub const REC_SIZE: usize = 128;

pub fn is_body(item: u32) -> bool {
    item == BODY_MALE || item == BODY_FEMALE
}

/// One inventory record (Kerosene `Rec`): +0x00 GUID (16), +0x10 item, +0x14 parent GUID (16), +0x24 slot,
/// +0x28 worn flag, +0x38 child count.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rec {
    pub guid: [u64; 2],
    pub item: u32,
    pub parent: [u64; 2],
    pub slot: u32,
    pub worn: bool,
    pub kids: u32,
}

fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

fn u64_at(b: &[u8], o: usize) -> u64 {
    let mut a = [0u8; 8];
    a.copy_from_slice(&b[o..o + 8]);
    u64::from_le_bytes(a)
}

impl Rec {
    pub fn parse(b: &[u8; REC_SIZE]) -> Rec {
        Rec {
            guid: [u64_at(b, 0), u64_at(b, 8)],
            item: u32_at(b, 0x10),
            // the parent GUID starts at +0x14 (not 8-aligned): two unaligned reads
            parent: [u64_at(b, 0x14), u64_at(b, 0x1C)],
            slot: u32_at(b, 0x24),
            worn: b[0x28] != 0,
            kids: u32_at(b, 0x38),
        }
    }

    /// Kerosene `hasParent`: any of the four parent words is set.
    pub fn has_parent(&self) -> bool {
        self.parent != [0, 0]
    }
}

/// An item in the character's wardrobe.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Owned {
    pub item: u32,
    pub worn: bool,
    pub guid: [u64; 2],
}

/// One character wardrobe found under the inventory root: whose body it holds (`Some(true)` male) and its items.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Wardrobe {
    pub male: Option<bool>,
    pub items: Vec<Owned>,
}

impl Wardrobe {
    /// The body item decides whose wardrobe it is (Kerosene `load`).
    pub fn from_items(items: Vec<Owned>) -> Wardrobe {
        let mut male = None;
        for o in &items {
            if o.item == BODY_MALE {
                male = Some(true);
            }
            if o.item == BODY_FEMALE {
                male = Some(false);
            }
        }
        Wardrobe { male, items }
    }
}

/// Whose wardrobe the played character uses: Lucia's for her character hash, Jason's otherwise (Kerosene `load`).
pub fn male_of_character(char_hash: u32) -> bool {
    char_hash != CHAR_LUCIA
}

/// The wardrobe whose body matches; the first one when none does (Kerosene `load`: `best = 0`). None when empty.
pub fn pick_wardrobe(found: &[Wardrobe], male: bool) -> Option<usize> {
    if found.is_empty() {
        return None;
    }
    Some(found.iter().position(|w| w.male == Some(male)).unwrap_or(0))
}

/// The owned copy of `item` that counts: the worn one, else the first (Kerosene `owned`).
pub fn owned_of(items: &[Owned], item: u32) -> Option<usize> {
    let mut first = None;
    for (i, o) in items.iter().enumerate() {
        if o.item == item {
            if o.worn {
                return Some(i);
            }
            first.get_or_insert(i);
        }
    }
    first
}

/// What Wear does to the wardrobe.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    /// Indices into the wardrobe's items: worn, catalog, not body, not in the look: unequipped.
    pub off: Vec<usize>,
    /// Indices into the wardrobe's items: in the look, owned, not worn yet: equipped.
    pub on: Vec<usize>,
    /// Look pieces (catalog, not body) the wardrobe does not hold: they can only go on the live look (not persistent).
    pub not_owned: Vec<u32>,
    /// Look pieces worn already (nothing to do).
    pub already: Vec<u32>,
    /// Look pieces outside the Villain Wear catalog (the adult wardrobe): never equipped, never taken off.
    pub not_catalog: Vec<u32>,
    /// Worn wardrobe pieces the look lacks but that stay on: the look holds live-only pieces (`not_owned`,
    /// `not_catalog`), and the title rebuilds the player from the wardrobe (menu close, a mask taken off in its item
    /// menu); taken off, the player came back nude (owner 12-13). The live look still shows the look.
    pub kept_on: Vec<usize>,
}

/// Why Wear refuses before any call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refuse {
    /// The look holds no catalog piece: wearing it would only take clothes off.
    EmptyLook,
}

/// The diff from the wardrobe as it is to the look (Kerosene `applyList`, 1:1): what the look does not have comes off
/// (only catalog pieces, never the body item), what it has goes on. `in_catalog` is the Villain Wear catalog.
pub fn plan(items: &[Owned], look: &[u32], in_catalog: &dyn Fn(u32) -> bool) -> Result<Plan, Refuse> {
    let mut want: Vec<u32> = Vec::new();
    let mut p = Plan::default();
    for &id in look {
        if id == 0 || is_body(id) || want.contains(&id) || p.not_catalog.contains(&id) {
            continue;
        }
        if in_catalog(id) {
            want.push(id);
        } else {
            p.not_catalog.push(id);
        }
    }
    if want.is_empty() {
        return Err(Refuse::EmptyLook);
    }
    for (i, o) in items.iter().enumerate() {
        if o.worn && !is_body(o.item) && !want.contains(&o.item) && in_catalog(o.item) {
            p.off.push(i);
        }
    }
    for &id in &want {
        match owned_of(items, id) {
            None => p.not_owned.push(id),
            Some(i) if items[i].worn => p.already.push(id),
            Some(i) => p.on.push(i),
        }
    }
    if !p.not_owned.is_empty() || !p.not_catalog.is_empty() {
        p.kept_on = std::mem::take(&mut p.off);
    }
    Ok(p)
}

/// After the equips: the pieces whose worn flag is not what the plan asked (re-read wardrobe). `(stayed_on, not_on)`:
/// pieces that should have come off and are still worn; pieces that should be on and are not.
pub fn refused(before: &[Owned], p: &Plan, after: &[Owned]) -> (Vec<u32>, Vec<u32>) {
    let worn_now = |item: u32| after.iter().any(|o| o.item == item && o.worn);
    let stayed: Vec<u32> = p.off.iter().map(|&i| before[i].item).filter(|&it| worn_now(it)).collect();
    let not_on: Vec<u32> = p.on.iter().map(|&i| before[i].item).filter(|&it| !worn_now(it)).collect();
    (stayed, not_on)
}

/// The look for the live apply: no zero ids, no repeats, sorted (the collection takes it as it is).
pub fn live_look(look: &[u32]) -> Vec<u32> {
    let mut v: Vec<u32> = look.iter().copied().filter(|i| *i != 0).collect();
    v.sort_unstable();
    v.dedup();
    v
}

/// Whether the live player should be dressed with the saved eye colour's private eye child without the menu (owner
/// 12-17: the title loaded Lucia with stock brown eyes until the menu opened). Pure.
#[derive(Clone, Copy, Debug, Default)]
pub struct LiveEye {
    pub global_scope: bool,
    pub tex_enabled: bool,
    /// `EYE_ON`: the book holds a colour for the live model.
    pub eye_on: bool,
    pub menu_open: bool,
    pub job_busy: bool,
    pub model: u64,
    /// The model this was last started for (0: none since the last load).
    pub done_for: u64,
    /// `add_items` still has an eye child queued, not yet created.
    pub wants_pending: bool,
    /// A guard (loading, cutscene, fade, switch, dead) is up.
    pub blocked: bool,
    pub wears_child: bool,
}

pub fn live_eye_dress_due(s: &LiveEye) -> bool {
    !s.global_scope
        && s.tex_enabled
        && s.eye_on
        && !s.menu_open
        && !s.job_busy
        && s.model != 0
        && s.done_for != s.model
        && !s.wants_pending
        && !s.blocked
        && !s.wears_child
}

#[cfg(test)]
mod tests {
    use super::*;

    fn o(item: u32, worn: bool) -> Owned {
        Owned { item, worn, guid: [u64::from(item), 1] }
    }

    fn cat(id: u32) -> bool {
        id < 0x1000 // the test catalog: small ids
    }

    #[test]
    fn diff_takes_off_what_the_look_lacks_and_puts_on_what_it_has() {
        let w = vec![o(BODY_MALE, true), o(1, true), o(2, true), o(3, false), o(4, false)];
        let p = plan(&w, &[2, 3], &cat).unwrap();
        assert_eq!(p.off, vec![1], "1 is worn and not in the look");
        let p = plan(&w, &[2, 3, 5], &cat).unwrap();
        assert!(p.off.is_empty() && p.kept_on == vec![1], "a live-only piece (5): the wardrobe keeps its clothes on");
        assert_eq!(p.on, vec![3], "3 is owned and not worn");
        assert_eq!(p.already, vec![2]);
        assert_eq!(p.not_owned, vec![5], "5 is not in the wardrobe: live look only");
        assert!(p.not_catalog.is_empty());
    }

    #[test]
    fn body_item_is_never_taken_off_or_put_on() {
        // Kerosene issue #13: the body item is in the wardrobe and worn; a look without it must not remove it
        for body in [BODY_MALE, BODY_FEMALE] {
            let w = vec![o(body, true), o(7, true), o(8, false)];
            let p = plan(&w, &[8], &|_| true).unwrap();
            assert!(p.off.iter().all(|&i| !is_body(w[i].item)), "body sent for removal");
            assert_eq!(p.off, vec![1]);
            // a look holding the body item does not equip it either
            let w = vec![o(body, false), o(7, false)];
            let p = plan(&w, &[body, 7], &|_| true).unwrap();
            assert_eq!(p.on, vec![1]);
            assert!(!p.not_owned.contains(&body) && !p.already.contains(&body));
        }
    }

    #[test]
    fn pieces_outside_the_catalog_are_left_alone() {
        // a worn head or skin piece the catalog does not list stays on; a look piece outside the catalog is not equipped
        let w = vec![o(0x5000, true), o(1, true), o(0x6000, false)];
        let p = plan(&w, &[1, 0x6000], &cat).unwrap();
        assert!(p.off.is_empty(), "{p:?}");
        assert!(p.on.is_empty());
        assert_eq!(p.not_catalog, vec![0x6000]);
        assert_eq!(p.already, vec![1]);
    }

    #[test]
    fn an_empty_look_is_refused() {
        let w = vec![o(BODY_MALE, true), o(1, true)];
        assert_eq!(plan(&w, &[], &cat), Err(Refuse::EmptyLook));
        assert_eq!(plan(&w, &[0, BODY_MALE, 0x7000], &cat), Err(Refuse::EmptyLook));
    }

    #[test]
    fn duplicates_and_zero_ids_count_once_and_the_worn_copy_wins() {
        let w = vec![o(4, false), o(4, true), o(6, false), o(6, false)];
        let p = plan(&w, &[4, 4, 0, 6, 6], &cat).unwrap();
        assert_eq!(p.already, vec![4], "the worn copy of 4 counts");
        assert_eq!(p.on, vec![2], "the first copy of 6, once");
        assert_eq!(owned_of(&w, 4), Some(1));
        assert_eq!(owned_of(&w, 9), None);
    }

    #[test]
    fn refused_lists_flags_that_did_not_change() {
        let before = vec![o(1, true), o(2, true), o(3, false), o(4, false)];
        let p = plan(&before, &[3, 4], &cat).unwrap();
        assert_eq!((p.off.clone(), p.on.clone()), (vec![0, 1], vec![2, 3]));
        let after = vec![o(1, false), o(2, true), o(3, true), o(4, false)];
        assert_eq!(refused(&before, &p, &after), (vec![2], vec![4]));
        let after = vec![o(1, false), o(2, false), o(3, true), o(4, true)];
        assert_eq!(refused(&before, &p, &after), (vec![], vec![]));
    }

    #[test]
    fn record_reads_kerosene_offsets() {
        let mut b = [0u8; REC_SIZE];
        b[0..8].copy_from_slice(&0x1122_3344_5566_7788u64.to_le_bytes());
        b[8..16].copy_from_slice(&0x99AA_BBCC_DDEE_FF00u64.to_le_bytes());
        b[0x10..0x14].copy_from_slice(&WARDROBE_ITEM.to_le_bytes());
        b[0x14..0x1C].copy_from_slice(&7u64.to_le_bytes());
        b[0x24..0x28].copy_from_slice(&WARDROBE_SLOT.to_le_bytes());
        b[0x28] = 1;
        b[0x38..0x3C].copy_from_slice(&42u32.to_le_bytes());
        let r = Rec::parse(&b);
        assert_eq!(r.guid, [0x1122_3344_5566_7788, 0x99AA_BBCC_DDEE_FF00]);
        assert_eq!((r.item, r.slot, r.worn, r.kids), (WARDROBE_ITEM, WARDROBE_SLOT, true, 42));
        assert!(r.has_parent());
        assert!(!Rec::parse(&[0u8; REC_SIZE]).has_parent());
    }

    #[test]
    fn the_played_characters_wardrobe_is_chosen_by_body() {
        let jason = Wardrobe::from_items(vec![o(BODY_MALE, true), o(1, true)]);
        let lucia = Wardrobe::from_items(vec![o(2, true), o(BODY_FEMALE, true)]);
        assert_eq!(jason.male, Some(true));
        assert_eq!(lucia.male, Some(false));
        let found = vec![jason, lucia];
        assert!(!male_of_character(CHAR_LUCIA));
        assert!(male_of_character(CHAR_JASON));
        assert_eq!(pick_wardrobe(&found, male_of_character(CHAR_LUCIA)), Some(1));
        assert_eq!(pick_wardrobe(&found, true), Some(0));
        assert_eq!(pick_wardrobe(&found[1..], true), Some(0), "none matches: the first");
        assert_eq!(pick_wardrobe(&[], true), None);
    }

    #[test]
    fn live_look_is_sorted_without_repeats_or_zeros() {
        assert_eq!(live_look(&[5, 0, 3, 5, BODY_MALE]), vec![3, 5, BODY_MALE]);
    }

    fn due() -> LiveEye {
        LiveEye { tex_enabled: true, eye_on: true, model: 7, ..Default::default() }
    }

    #[test]
    fn live_eye_dress_fires_once_per_model() {
        assert!(live_eye_dress_due(&due()));
        assert!(!live_eye_dress_due(&LiveEye { done_for: 7, ..due() }), "already started for this model");
        assert!(live_eye_dress_due(&LiveEye { done_for: 3, ..due() }), "model changed");
    }

    #[test]
    fn live_eye_dress_waits_or_skips() {
        for s in [
            LiveEye { eye_on: false, ..due() },
            LiveEye { global_scope: true, ..due() },
            LiveEye { tex_enabled: false, ..due() },
            LiveEye { menu_open: true, ..due() },
            LiveEye { job_busy: true, ..due() },
            LiveEye { model: 0, ..due() },
            LiveEye { wants_pending: true, ..due() },
            LiveEye { blocked: true, ..due() },
            LiveEye { wears_child: true, ..due() },
        ] {
            assert!(!live_eye_dress_due(&s), "{s:?}");
        }
    }
}
