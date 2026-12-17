//! The rows of the mods PengVIn builds itself (`mod_builds::SPECS`) while the mods folder lacks
//! them: switching one on builds it into that folder, where it is a mod like any other.
use std::path::Path;

use pengvin_gui::ModEntry;

use super::s;
use crate::mod_builds::{self, Source, Spec};

/// Names an offer's row: no file the loader lists starts with `/`.
fn key(spec: &Spec) -> String {
    format!("/{}", spec.id)
}

/// The mod the row `row` offers, when it is an offer.
pub(super) fn find(row: &str) -> Option<&'static Spec> {
    row.strip_prefix('/').and_then(mod_builds::spec)
}

const SWITCH_ON_TO_BUILD: &str = "Switching it on builds it first, which takes a few minutes.";

/// One mod the mods folder lacks.
pub(super) struct Offer {
    spec: &'static Spec,
    /// Why switching it on can't build it here; `None` when it can.
    refused: Option<String>,
}

/// The mods the mods folder `root` lacks. `source` is where this program builds mods from, or why
/// it can't; `None` when it can build every one into any folder.
pub(super) fn read(root: &Path, source: &Result<Option<Source>, String>) -> Vec<Offer> {
    mod_builds::SPECS
        .iter()
        .filter(|spec| !spec.present(root))
        .map(|spec| Offer {
            spec,
            refused: match source {
                Err(why) => Some(why.clone()),
                Ok(Some(source)) => source.refuses(spec, root),
                Ok(None) => None,
            },
        })
        .collect()
}

impl Offer {
    pub(super) fn row(self) -> ModEntry {
        let buildable = self.refused.is_none();
        ModEntry {
            file: s(key(self.spec)),
            title: s(self.spec.name),
            label: s("Built in"),
            byline: s(self.spec.author),
            caption: s(self.spec.author),
            description: s(self.spec.description),
            problem: s(self.refused.unwrap_or_else(|| SWITCH_ON_TO_BUILD.to_owned())),
            enabled: false,
            switchable: buildable,
            offered: true,
            ..ModEntry::default()
        }
    }
}
