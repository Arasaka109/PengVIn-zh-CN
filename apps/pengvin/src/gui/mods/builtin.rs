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

/// Whether the built-in `id` in the mods folder `root` is there but not built.
pub(super) fn unbuilt(root: &Path, located: &[BuiltinMod], id: &str) -> bool {
    let plan = mods::discover_packages_with_builtins(root, located);
    own(&plan.all, located, id).is_some_and(|found| found.library.is_none())
}

const SWITCH_ON_TO_BUILD: &str = "Switching it on builds it first, which takes a few minutes.";
const SWITCHED_ON_UNBUILT: &str = "Switch it off and on again to build it for this version.";

/// The built-in mods `located`, with the mods folder `root`. One a mod in that folder replaces
/// is left out; with no mods folder, none can be switched. One not built is built when switched
/// on, unless `refused` says why mods can't be built here.
pub(super) fn read(root: Option<&Path>, located: &[BuiltinMod], refused: Option<&str>) -> Vec<Found> {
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
            let unbuilt = found.library.is_none();
            let buildable = unbuilt && refused.is_none();
            let problem = match (&found.status, refused) {
                (ModStatus::Failed(_), Some(why)) if unbuilt => why.to_owned(),
                (ModStatus::Failed(_), _) if buildable && found.enabled => SWITCHED_ON_UNBUILT.to_owned(),
                (ModStatus::Failed(_), _) if buildable => SWITCH_ON_TO_BUILD.to_owned(),
                (ModStatus::Failed(why), _) => why.clone(),
                (ModStatus::Active | ModStatus::Disabled, _) => String::new(),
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
                // One that can't load can still be switched off; one not built, on to build it.
                switchable: found.enabled || problem.is_empty() || buildable,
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

/// The row of Kerosene while the default mods folder lacks it: switching it on builds it into
/// that folder, where it is a library like any other from then on.
pub(super) const KEROSENE_KEY: &str = "/kerosene";

pub(super) fn kerosene_offer() -> ModEntry {
    ModEntry {
        file: s(KEROSENE_KEY),
        title: s("Kerosene"),
        label: s("Built in"),
        byline: s("ACDevkit"),
        description: s("A trainer and sandbox menu that F4 opens."),
        problem: s(SWITCH_ON_TO_BUILD),
        enabled: false,
        switchable: true,
        built_in: true,
        ..ModEntry::default()
    }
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
