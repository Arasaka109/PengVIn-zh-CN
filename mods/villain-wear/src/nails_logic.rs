//! Fingernails + toenails simultaneous wear and feet-camera routing (clean-room Rust).
//!
//! Separates nail replacement by sub-category (`NailKind::Fingernails` vs `NailKind::Toenails`),
//! matching how makeup sub-categories coexist so equipping fingernails (`0xB7F3ECA1`) never strips
//! toenails and vice versa. Also routes toenail/pedicure browsing to the `Feet` camera framing
//! (`SKEL_L_Foot` `0x3EC3BB37` / `SKEL_R_Foot` `0xAFCE3373`, bone tags 14201 / 52301).

/// Engine slot hashes for fingernails (primary, alt, proxy).
pub const FINGERNAIL_SLOTS: [u32; 3] = [0xB7F3_ECA1, 0xC97C_0C01, 0x2F85_56CD];

/// Bone hashes & GTA V/VI bone tags for the Feet framing preset.
pub const SKEL_L_FOOT_HASH: u32 = 0x3EC3_BB37;
pub const SKEL_R_FOOT_HASH: u32 = 0xAFCE_3373;
pub const SKEL_L_FOOT_TAG: u16 = 14201;
pub const SKEL_R_FOOT_TAG: u16 = 52301;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NailKind {
    Fingernails,
    Toenails,
}

impl NailKind {
    pub fn slot_group(self) -> &'static str {
        match self {
            NailKind::Fingernails => "nails:finger",
            NailKind::Toenails => "nails:toe",
        }
    }

    /// Two nail items conflict (replace one another) only when they target the same sub-category.
    pub fn conflicts(self, other: NailKind) -> bool {
        self == other
    }
}

/// Classifies a nail item from its engine slot hash (when known), catalog category, and item name.
pub fn classify_nail(slot: Option<u32>, category: &str, name: &str) -> Option<NailKind> {
    let cat_l = category.to_ascii_lowercase();
    let name_l = name.to_ascii_lowercase();

    if cat_l == "toenails"
        || cat_l == "pedicure"
        || name_l.contains("toenail")
        || name_l.contains("toe nail")
        || name_l.contains("pedicure")
        || name_l.contains("foot_nail")
        || name_l.contains("toes_")
    {
        return Some(NailKind::Toenails);
    }
    if slot.is_some_and(|s| FINGERNAIL_SLOTS.contains(&s)) {
        return Some(NailKind::Fingernails);
    }
    if cat_l == "nails" || cat_l == "fingernails" || cat_l == "manicure" {
        return Some(NailKind::Fingernails);
    }
    None
}

/// Given currently worn `(item_id, optional_slot, category, name)` tuples and an incoming `NailKind`,
/// returns the worn item IDs that should be replaced while preserving the other nail sub-category.
pub fn nails_to_replace(worn: &[(u32, Option<u32>, &str, &str)], incoming: NailKind) -> Vec<u32> {
    worn.iter()
        .filter_map(|&(id, slot, cat, name)| {
            let k = classify_nail(slot, cat, name)?;
            incoming.conflicts(k).then_some(id)
        })
        .collect()
}

/// Returns `true` when browsing `(category, item_name)` should use the `Feet` camera framing.
pub fn wants_feet_camera(category: &str, item_name: &str) -> bool {
    let cat_l = category.to_ascii_lowercase();
    if matches!(cat_l.as_str(), "shoes" | "socks" | "feet" | "toenails" | "pedicure") {
        return true;
    }
    classify_nail(None, category, item_name) == Some(NailKind::Toenails)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingernails_and_toenails_do_not_conflict() {
        assert!(!NailKind::Fingernails.conflicts(NailKind::Toenails));
        assert!(!NailKind::Toenails.conflicts(NailKind::Fingernails));
        assert!(NailKind::Fingernails.conflicts(NailKind::Fingernails));
        assert!(NailKind::Toenails.conflicts(NailKind::Toenails));
    }

    #[test]
    fn classifies_finger_and_toe_nails_and_preserves_other_kind() {
        assert_eq!(classify_nail(Some(0xB7F3_ECA1), "Nails", "Red Gel"), Some(NailKind::Fingernails));
        assert_eq!(classify_nail(None, "Nails", "French Toenails"), Some(NailKind::Toenails));
        assert_eq!(classify_nail(None, "Toenails", "Glossy Pink"), Some(NailKind::Toenails));
        assert_eq!(classify_nail(None, "Shoes", "Sneakers"), None);

        let worn = [
            (0x1001, Some(0xB7F3_ECA1), "Nails", "Red Gel"),
            (0x2002, None, "Toenails", "Pink Pedicure"),
            (0x3003, None, "Shoes", "Sandals"),
        ];
        // Equipping new fingernails replaces 0x1001 ONLY, keeping toenails 0x2002.
        assert_eq!(nails_to_replace(&worn, NailKind::Fingernails), vec![0x1001]);
        // Equipping new toenails replaces 0x2002 ONLY, keeping fingernails 0x1001.
        assert_eq!(nails_to_replace(&worn, NailKind::Toenails), vec![0x2002]);
    }

    #[test]
    fn feet_camera_routes_toenails_and_feet() {
        assert!(wants_feet_camera("Toenails", "Glossy Red"));
        assert!(wants_feet_camera("Nails", "Glitter Toenails"));
        assert!(wants_feet_camera("Feet", ""));
        assert!(wants_feet_camera("Shoes", "Boots"));
        assert!(!wants_feet_camera("Nails", "Black Gel"));
    }

    #[test]
    fn classification_is_case_insensitive_and_name_toe_markers_beat_finger_slots() {
        let cases: [(Option<u32>, &str, &str, Option<NailKind>); 14] = [
            (None, "NAILS", "Red", Some(NailKind::Fingernails)),
            (None, "Fingernails", "Red", Some(NailKind::Fingernails)),
            (None, "manicure", "Red", Some(NailKind::Fingernails)),
            (Some(FINGERNAIL_SLOTS[1]), "Misc", "Red", Some(NailKind::Fingernails)),
            (Some(FINGERNAIL_SLOTS[2]), "Misc", "Red", Some(NailKind::Fingernails)),
            (Some(0xDEAD_BEEF), "Misc", "Red", None),
            (None, "Pedicure", "Red", Some(NailKind::Toenails)),
            (None, "Misc", "Summer TOE NAIL set", Some(NailKind::Toenails)),
            (None, "Misc", "foot_nail_01", Some(NailKind::Toenails)),
            (None, "Misc", "toes_glitter", Some(NailKind::Toenails)),
            (Some(FINGERNAIL_SLOTS[0]), "Nails", "French Toenails", Some(NailKind::Toenails)),
            (None, "", "", None),
            (None, "Hats", "Nail Polish Hat", None),
            (None, "Nailsalon", "Red", None),
        ];
        for (slot, cat, name, want) in cases {
            assert_eq!(classify_nail(slot, cat, name), want, "{slot:?} {cat:?} {name:?}");
        }
    }

    #[test]
    fn slot_groups_keep_finger_and_toe_wear_apart() {
        assert_ne!(NailKind::Fingernails.slot_group(), NailKind::Toenails.slot_group());
    }

    #[test]
    fn replace_list_covers_every_same_kind_item_and_nothing_else() {
        let worn = [
            (1, Some(FINGERNAIL_SLOTS[0]), "Nails", "Red Gel"),
            (2, None, "Manicure", "Chrome"),
            (3, None, "Pedicure", "Pink"),
            (4, None, "Shoes", "Sandals"),
            (5, None, "Toenails", "Glitter"),
        ];
        assert_eq!(nails_to_replace(&worn, NailKind::Fingernails), vec![1, 2]);
        assert_eq!(nails_to_replace(&worn, NailKind::Toenails), vec![3, 5]);
        assert!(nails_to_replace(&[], NailKind::Toenails).is_empty());
        assert!(nails_to_replace(&worn[3..4], NailKind::Fingernails).is_empty());
    }

    #[test]
    fn feet_camera_choice_ignores_case_and_finger_nails() {
        let cases = [
            ("SHOES", "Boots", true),
            ("Socks", "", true),
            ("Pedicure", "", true),
            ("Manicure", "Black Gel", false),
            ("Nails", "foot_nail_02", true),
            ("Hats", "Cap", false),
            ("", "", false),
        ];
        for (cat, name, want) in cases {
            assert_eq!(wants_feet_camera(cat, name), want, "{cat:?} {name:?}");
        }
    }
}
