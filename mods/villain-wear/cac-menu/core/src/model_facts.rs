//! `ModelFacts` from LOCAL STATIC data only: the loaded model catalog (`ModelCatalog`, read from the local
//! `catalog-models.tsv`) and name patterns in that catalog row. Nothing here reads title memory, executes anything,
//! extracts an archive or opens a title binary. Every derived fact keeps its provenance and its confidence next to
//! the value (`Fact`), and only a fact that static data actually establishes is `Some`.
//!
//! What static data establishes (findings/AJ-model-facts.md):
//! - `kind`: the catalog's own kind column (`CatalogStatic`). `None` when the key is not in the catalog.
//! - `class` (protagonist / story / ambient / animal / vehicle): protagonist from the two built-in keys, animal and
//!   vehicle from the catalog kind (`CatalogStatic`), story and ambient from the model name prefix (`NameHint`,
//!   a browsing aid only, never fed to `verdict_for`).
//!
//! What stays runtime-only and therefore `None` here, always (a catalog row cannot say any of it):
//! - `key_resolves`: whether this build's model map contains the key needs a read of the live map.
//! - `meta_ped`: whether the record has a MetaPed needs the live model record.
//! - `look_data`: the default look and its +0x21C consistency test need the live record and look table.
//! - `marker_matches`: the body marker comes from the live record and is compared to the playing character's.
//! - `filed_hash_matches`: the filed hash (+0x21C) comes from the live record.
//! - `body_pieces_ok`: derivability of the shared body pieces needs the live look.
//!
//! Because those facts stay unmeasured, `verdict_for` can only give Works to the one `PROVEN` row, and can give
//! Experimental or Blocked (vehicle, animal under appearance replacement) to everything else; Likely is unreachable
//! from static data alone, which is correct. `with_runtime` is the only way measured facts join, later, from a
//! read-only run.

use crate::models::{
    verdict_for, Kind, Mechanism, ModelCatalog, ModelFacts, Protagonist, Verdict, JASON_KEY, LUCIA_KEY,
};
use crate::catalog::Sources;

/// How sure a derived fact is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Confidence {
    /// Stated by a local static table (the catalog row or the built-in protagonist keys).
    CatalogStatic,
    /// Inferred from a name pattern. A browsing aid; never used for a verdict.
    NameHint,
    /// Nothing established.
    Unknown,
}

impl Confidence {
    pub fn label(self) -> &'static str {
        match self {
            Confidence::CatalogStatic => "catalog",
            Confidence::NameHint => "name hint",
            Confidence::Unknown => "unknown",
        }
    }
}

/// A value with its provenance. `value` is `None` exactly when `confidence` is `Unknown`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fact<T> {
    pub value: Option<T>,
    pub confidence: Confidence,
    /// Where the value came from (plain words, for the findings and the UI).
    pub source: &'static str,
}

impl<T> Fact<T> {
    fn known(value: T, confidence: Confidence, source: &'static str) -> Fact<T> {
        Fact { value: Some(value), confidence, source }
    }
    fn unknown(source: &'static str) -> Fact<T> {
        Fact { value: None, confidence: Confidence::Unknown, source }
    }
}

/// Browsing class. Not a compatibility claim and never an input of `verdict_for`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ModelClass {
    Protagonist,
    Story,
    Ambient,
    Animal,
    Vehicle,
    /// Static data does not say (key not in the catalog, or a name that gives no hint).
    Unclassified,
}

impl ModelClass {
    pub fn label(self) -> &'static str {
        match self {
            ModelClass::Protagonist => "Protagonist",
            ModelClass::Story => "Story character",
            ModelClass::Ambient => "Ambient",
            ModelClass::Animal => "Animal",
            ModelClass::Vehicle => "Vehicle",
            ModelClass::Unclassified => "Other",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DerivedFacts {
    pub key: u64,
    pub in_catalog: bool,
    /// The catalog kind (`CatalogStatic`), unknown when the key is not catalogued.
    pub kind: Fact<Kind>,
    pub class: Fact<ModelClass>,
    /// Which local lists carry this key (catalog corroboration only; not a compatibility claim).
    pub sources: Sources,
    /// The name pattern disagrees with the catalog kind (for example a ped row named like an animal). The catalog
    /// kind wins and the class is left unclassified.
    pub name_conflict: bool,
    /// What `verdict_for` takes. Only `kind` can be `Some`; the six runtime-only fields are `None`.
    pub facts: ModelFacts,
}

fn looks_like_animal(name: &str) -> bool {
    name.starts_with("a_c_") || (name.len() > 4 && name.starts_with("cr") && name.as_bytes()[3] == b'_')
}

/// Derives the facts for `key` from the catalog alone. Pure and deterministic.
pub fn derive(catalog: &ModelCatalog, key: u64) -> DerivedFacts {
    let lead = key == LUCIA_KEY || key == JASON_KEY;
    let Some(m) = catalog.get(key) else {
        return DerivedFacts {
            key,
            in_catalog: false,
            kind: Fact::unknown("key is not in the local catalog"),
            class: if lead {
                Fact::known(ModelClass::Protagonist, Confidence::CatalogStatic, "built-in protagonist key")
            } else {
                Fact::unknown("key is not in the local catalog")
            },
            sources: Sources::NONE,
            name_conflict: false,
            facts: ModelFacts::default(),
        };
    };
    let kind = Fact::known(m.kind, Confidence::CatalogStatic, "catalog kind column");
    let mut name_conflict = false;
    let class = if lead {
        Fact::known(ModelClass::Protagonist, Confidence::CatalogStatic, "built-in protagonist key")
    } else {
        match m.kind {
            Kind::Vehicle => Fact::known(ModelClass::Vehicle, Confidence::CatalogStatic, "catalog kind column"),
            Kind::Animal => Fact::known(ModelClass::Animal, Confidence::CatalogStatic, "catalog kind column"),
            Kind::Ped | Kind::Player => {
                let n = m.model.as_str();
                if n.is_empty() {
                    Fact::unknown("unnamed catalog row: no name pattern to read")
                } else if looks_like_animal(n) {
                    name_conflict = true;
                    Fact::unknown("name looks like an animal but the catalog says ped")
                } else if n.starts_with("cs_") || n.starts_with("player_") {
                    Fact::known(ModelClass::Story, Confidence::NameHint, "model name prefix cs_ or player_")
                } else {
                    Fact::known(ModelClass::Ambient, Confidence::NameHint, "model name is not a story-character name")
                }
            }
        }
    };
    DerivedFacts {
        key,
        in_catalog: true,
        kind,
        class,
        sources: m.sources,
        name_conflict,
        facts: ModelFacts { kind: kind.value, ..ModelFacts::default() },
    }
}

impl DerivedFacts {
    /// The class, `Unclassified` when static data does not say.
    pub fn class_or_other(&self) -> ModelClass {
        self.class.value.unwrap_or(ModelClass::Unclassified)
    }

    /// The verdict, through `verdict_for` unchanged.
    pub fn verdict(&self, protagonist: Protagonist, mechanism: Mechanism) -> Verdict {
        verdict_for(self.key, protagonist, &self.facts, mechanism)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::VICKI_KEY;

    const SAMPLE: &str = "# c\n\
        0x63073d1ee4a0783a\tcs_vicki\tVicki\tped\tnpc\tkerosene,menyoo\n\
        0x6b13b6b43f959856\tplayer_story000_00\tLucia\tplayer\tplayer\tkerosene,menyoo\n\
        0xfbf1dae41545b75d\tplayer_story000_01\tJason\tplayer\tplayer\tmenyoo\n\
        0xb829b6f94cbeb681\t\tActivity NPC (M) #B829\tped\tnpc\tmenyoo\n\
        0x0000000000000042\t\t\tped\tnpc\tmenyoo\n\
        0x0000000000000043\ta_m_y_beach_00\tBeach\tped\tnpc\tmenyoo\n\
        0x0000000000000044\tcrm_dog_01\tDog\tanimal\tAnimals/Mammals/Land\tmenyoo\n\
        0x0000000000000045\tcrm_dog_02\tOddly named\tped\tnpc\tmenyoo\n\
        0x00408eadca42bef4\t\tHulls Seacab\tvehicle\tvehicle\tmenyoo\n";

    fn cat() -> ModelCatalog {
        ModelCatalog::from_tsv(SAMPLE).unwrap()
    }

    #[test]
    fn classes_and_confidence() {
        let c = cat();
        let cls = |k| derive(&c, k);
        assert_eq!(cls(LUCIA_KEY).class.value, Some(ModelClass::Protagonist));
        assert_eq!(cls(JASON_KEY).class.value, Some(ModelClass::Protagonist));
        let v = cls(VICKI_KEY);
        assert_eq!((v.class.value, v.class.confidence), (Some(ModelClass::Story), Confidence::NameHint));
        let b = cls(0x43);
        assert_eq!((b.class.value, b.class.confidence), (Some(ModelClass::Ambient), Confidence::NameHint));
        let a = cls(0x44);
        assert_eq!((a.class.value, a.class.confidence), (Some(ModelClass::Animal), Confidence::CatalogStatic));
        let h = cls(0x00408eadca42bef4);
        assert_eq!((h.class.value, h.class.confidence), (Some(ModelClass::Vehicle), Confidence::CatalogStatic));
        // no name to read: unknown, not guessed
        let u = cls(0x42);
        assert_eq!((u.class.value, u.class.confidence, u.class_or_other()), (None, Confidence::Unknown, ModelClass::Unclassified));
        // a ped row named like an animal: the catalog kind wins, the conflict is recorded, no class is claimed
        let o = cls(0x45);
        assert!(o.name_conflict && o.class.value.is_none() && o.facts.kind == Some(Kind::Ped));
        assert!(!cls(0x43).name_conflict);
    }
}
