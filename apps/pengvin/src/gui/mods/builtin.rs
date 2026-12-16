//! The mods PengVIn carries itself: the loader finds them beside the program, the mods folder's
//! state switches them, and each keeps its files in that folder's `.pengvin/data/<id>`.
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use pengvin_gui::{ModEntry, StylePack};
use pengvin_loader::mods::{self, BuiltinMod, DiscoveredMod, ModStatus};

use super::s;

pub(super) struct BuiltIn {
    /// The loader's id for it.
    pub id: &'static str,
    /// Names its row: no file the loader lists starts with `/`.
    key: &'static str,
    title: &'static str,
    author: &'static str,
    description: &'static str,
    /// Optional embedded Markdown README shown in the Mods page detail pane.
    pub readme: Option<&'static str>,
    /// Bundled pictures referenced by `readme`, as `(filename, bytes)`.
    pub pictures: &'static [(&'static str, &'static [u8])],
}

const VILLAIN_WEAR_PREVIEW: &[u8] = include_bytes!("villain-wear-preview.jpg");
const VILLAIN_WEAR_PICTURES: &[(&str, &[u8])] = &[("villain-wear-preview.jpg", VILLAIN_WEAR_PREVIEW)];

const VILLAIN_WEAR_README: &str = "\
### Studio
Press **F5**, or hold **RB** and press **D-pad Left**. Pressing Left first keeps the radio controls active.

### Animation wheel
Set `anim_wheel_mode = standalone` in `villain-wear-render.txt`. Hold **6**, or hold **LB** and press **D-pad Up**.

### Optional styles
Both packs include hair adjustments for hats. You can hide the Fur tab in Studio settings without removing the models.

![Villain Wear illustration](villain-wear-preview.jpg)

*Illustration, not a screenshot.*
";

pub(super) const BUILT_IN: [BuiltIn; 2] = [
    BuiltIn {
        id: "cheat-menu",
        key: "/cheat-menu",
        title: "Cheat Menu",
        author: "PengVIn",
        description: "F11, or Down and Y on a controller, opens player, vehicle, teleport, weather and world options in the title.",
        readme: None,
        pictures: &[],
    },
    BuiltIn {
        id: "villain-wear",
        key: "/villain-wear",
        title: "Villain Wear",
        author: "Villain",
        description: "Change outfits, hair, face and body, or switch characters.",
        readme: Some(VILLAIN_WEAR_README),
        pictures: VILLAIN_WEAR_PICTURES,
    },
];

pub(super) fn find(row: &str) -> Option<&'static BuiltIn> {
    BUILT_IN.iter().find(|mod_| mod_.key == row)
}

/// Where a built-in mod keeps its files, with the mods folder `root`.
pub(super) fn folder(root: &Path, id: &str) -> PathBuf {
    root.join(".pengvin").join("data").join(id)
}

/// One built-in mod as the title's loader sees it.
pub(super) struct Found {
    built_in: &'static BuiltIn,
    pub(super) enabled: bool,
    switchable: bool,
    problem: String,
    folder: PathBuf,
    styles: StylePack,
    readme: Option<PathBuf>,
}

/// The discovered entry that is the built-in `id` itself, not a mod in the folder with its id.
fn own<'a>(all: &'a [DiscoveredMod], located: &[BuiltinMod], id: &str) -> Option<&'a DiscoveredMod> {
    let dir = &located.iter().find(|mod_| mod_.id == id)?.dir;
    all.iter().find(|mod_| mod_.id == id && &mod_.dir == dir)
}

/// The built-in mods `located`, with the mods folder `root`. One a mod in that folder replaces
/// is left out; with no mods folder, none can be switched.
pub(super) fn read(root: Option<&Path>, located: &[BuiltinMod]) -> Vec<Found> {
    let readme = |dir: &Path| super::readme::named(dir, "README.md");
    let Some(root) = root else {
        return BUILT_IN
            .iter()
            .filter_map(|built_in| {
                let found = located.iter().find(|mod_| mod_.id == built_in.id)?;
                Some(Found {
                    built_in,
                    enabled: false,
                    switchable: false,
                    problem: "Choose a mods folder to use it.".into(),
                    folder: PathBuf::new(),
                    styles: StylePack::Unavailable,
                    readme: readme(&found.dir),
                })
            })
            .collect();
    };
    let plan = mods::discover_packages_with_builtins(root, located);
    BUILT_IN
        .iter()
        .filter_map(|built_in| {
            let found = own(&plan.all, located, built_in.id)?;
            let problem = match &found.status {
                ModStatus::Failed(why) => why.clone(),
                ModStatus::Active | ModStatus::Disabled => String::new(),
            };
            let folder = folder(root, built_in.id);
            let styles = if built_in.key == super::assets::VILLAIN_WEAR_KEY {
                super::assets::discover(&folder, &found.dir, root)
            } else {
                StylePack::Unavailable
            };
            Some(Found {
                built_in,
                enabled: found.enabled,
                // One that can't load can still be switched off.
                switchable: found.enabled || problem.is_empty(),
                problem,
                folder,
                styles,
                readme: readme(&found.dir),
            })
        })
        .collect()
}

/// Switch the built-in `id` in the mods folder `root`, as found again now.
pub(super) fn toggle(root: &Path, located: &[BuiltinMod], id: &str, enable: bool) -> Result<()> {
    let plan = mods::discover_packages_with_builtins(root, located);
    let found = own(&plan.all, located, id)
        .filter(|found| found.enabled != enable)
        .context("The mod list changed, so refresh it.")?;
    if enable && let ModStatus::Failed(why) = &found.status {
        bail!("{why}");
    }
    mods::save_enabled_override(root, id, enable)
}

impl Found {
    pub(super) fn row(self) -> ModEntry {
        ModEntry {
            file: s(self.built_in.key),
            title: s(self.built_in.title),
            label: s("Built in"),
            byline: s(self.built_in.author),
            description: s(self.built_in.description),
            problem: s(self.problem),
            enabled: self.enabled,
            switchable: self.switchable,
            built_in: true,
            folder: s(self.folder.display().to_string()),
            readme: s(self.readme.and_then(|path| path.into_os_string().into_string().ok()).unwrap_or_default()),
            styles: self.styles,
            ..ModEntry::default()
        }
    }
}
