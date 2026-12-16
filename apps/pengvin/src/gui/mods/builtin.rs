//! The mods PengVIn carries itself: each is a switch in the config, and a folder for its own files.
use std::path::PathBuf;

use pengvin_gui::ModEntry;

use super::s;
use crate::settings::Settings;

pub(super) struct BuiltIn {
    /// Its switch in the config. It also names its row: nothing the loader lists has such a file name.
    pub key: &'static str,
    /// Its folder in the config.
    pub folder: &'static str,
    title: &'static str,
    author: &'static str,
    description: &'static str,
    set: fn(&Settings) -> (bool, PathBuf),
}

pub(super) const BUILT_IN: [BuiltIn; 2] = [
    BuiltIn {
        key: "title.mod_menu",
        folder: "title.mod_menu_dir",
        title: "Mod menu",
        author: "PengVIn",
        description: "F11, or Down and Y on a controller, opens teleports, vehicles, weather and god mode in the title.",
        set: |settings| (settings.title.mod_menu, settings.title.mod_menu_dir.to_path_buf()),
    },
    BuiltIn {
        key: "title.villain_wear",
        folder: "title.villain_wear_dir",
        title: "Villain Wear",
        author: "Villain",
        description: "F5, or RB and Left on a controller, opens clothes, hair, body and character in the title.",
        set: |settings| (settings.title.villain_wear, settings.villain_wear_folder()),
    },
];

pub(super) fn find(row: &str) -> Option<&'static BuiltIn> {
    BUILT_IN.iter().find(|mod_| mod_.key == row)
}

/// Whether one that is off by default is on.
pub(super) fn chosen(settings: &Settings) -> bool {
    let default = Settings::default();
    BUILT_IN.iter().any(|mod_| (mod_.set)(settings).0 && !(mod_.set)(&default).0)
}

impl BuiltIn {
    pub(super) fn path(&self, settings: &Settings) -> PathBuf {
        (self.set)(settings).1
    }

    pub(super) fn row(&self, settings: &Settings) -> ModEntry {
        let (enabled, folder) = (self.set)(settings);
        let has_assets = self.key == super::assets::VILLAIN_WEAR_KEY;
        let assets_installed = has_assets && super::assets::installed(&folder);
        ModEntry {
            file: s(self.key),
            title: s(self.title),
            label: s("Built in"),
            byline: s(self.author),
            description: s(self.description),
            enabled,
            switchable: true,
            built_in: true,
            folder: s(folder.display().to_string()),
            has_assets,
            assets_installed,
            ..ModEntry::default()
        }
    }
}
