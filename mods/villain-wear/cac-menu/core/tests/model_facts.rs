//! `ModelFacts` derived from the shipped model catalog.

use cac_core::model_facts::{derive, Confidence, ModelClass};
use cac_core::models::{Kind, Level, Mechanism, ModelCatalog, Protagonist, JASON_KEY, LUCIA_KEY, PROVEN, VICKI_KEY};

fn load() -> ModelCatalog {
    ModelCatalog::from_tsv(include_str!("../../../data/catalog-models.tsv")).expect("catalog-models.tsv")
}

const PS: [Protagonist; 3] = [Protagonist::Lucia, Protagonist::Jason, Protagonist::Unknown];
const MS: [Mechanism; 2] = [Mechanism::AppearanceReplacement, Mechanism::EntitySwap];

#[test]
fn no_catalogued_model_but_the_proven_row_reaches_works() {
    let c = load();
    let mut works = 0;
    for m in c.iter() {
        let d = derive(&c, m.key);
        for p in PS {
            for mech in MS {
                let v = d.verdict(p, mech);
                assert!(!v.reason.is_empty());
                if v.level == Level::Works {
                    works += 1;
                    assert!(PROVEN.contains(&(p, m.key, mech)), "{:#x} {p:?} {mech:?}", m.key);
                }
                if mech == Mechanism::AppearanceReplacement {
                    assert_ne!(v.level, Level::Likely, "unmeasured facts cannot give Likely: {:#x}", m.key);
                }
            }
        }
    }
    assert_eq!(works, 1, "Lucia x cs_vicki appearance replacement, once");
}

#[test]
fn both_protagonists_are_present_and_classified() {
    let c = load();
    for k in [LUCIA_KEY, JASON_KEY] {
        let d = derive(&c, k);
        assert!(d.in_catalog);
        assert_eq!(d.class.value, Some(ModelClass::Protagonist));
        assert_eq!(d.class.confidence, Confidence::CatalogStatic);
    }
    assert!(derive(&c, VICKI_KEY).in_catalog);
}

#[test]
fn every_row_keeps_the_runtime_only_facts_unmeasured() {
    let c = load();
    for m in c.iter() {
        let d = derive(&c, m.key);
        let f = d.facts;
        assert_eq!(f.kind, Some(m.kind));
        assert!(f.key_resolves.is_none() && f.meta_ped.is_none() && f.look_data.is_none());
        assert!(f.marker_matches.is_none() && f.filed_hash_matches.is_none() && f.body_pieces_ok.is_none());
        // class is consistent with the catalog kind
        match m.kind {
            Kind::Vehicle => assert_eq!(d.class.value, Some(ModelClass::Vehicle)),
            Kind::Animal => assert_eq!(d.class.value, Some(ModelClass::Animal)),
            _ => assert!(!matches!(d.class.value, Some(ModelClass::Vehicle | ModelClass::Animal))),
        }
        // a name hint is never reported as catalog-static, and unknown has no value
        match d.class.confidence {
            Confidence::Unknown => assert!(d.class.value.is_none()),
            Confidence::NameHint => assert!(matches!(d.class.value, Some(ModelClass::Story | ModelClass::Ambient))),
            Confidence::CatalogStatic => assert!(d.class.value.is_some()),
        }
    }
}

#[test]
fn vehicles_always_block_and_animals_never_pass_appearance_replacement() {
    let c = load();
    for m in c.iter() {
        let d = derive(&c, m.key);
        for p in PS {
            let a = d.verdict(p, Mechanism::AppearanceReplacement).level;
            match m.kind {
                Kind::Vehicle => {
                    assert_eq!(a, Level::Blocked);
                    assert_eq!(d.verdict(p, Mechanism::EntitySwap).level, Level::Blocked);
                }
                Kind::Animal => assert_eq!(a, Level::Blocked),
                _ => assert!(matches!(a, Level::Works | Level::Experimental)),
            }
            // entity swap: at most Likely (never Works until a recorded run), Likely only for a character model
            let b = d.verdict(p, Mechanism::EntitySwap).level;
            assert!(b >= Level::Likely);
            assert!(b != Level::Likely || matches!(m.kind, Kind::Ped | Kind::Player));
        }
    }
}

#[test]
fn a_missing_key_is_experimental() {
    let c = load();
    let key = 0x1234_5678_9abc_def0;
    assert!(c.get(key).is_none());
    let d = derive(&c, key);
    assert_eq!(d.verdict(Protagonist::Lucia, Mechanism::AppearanceReplacement).level, Level::Experimental);
}
