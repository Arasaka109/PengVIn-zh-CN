//! Updates on the Mods page: PengVIn's build of one of its own mods whose source declares a later
//! version than the build carries, and a mod from the catalog that the catalog has a later build
//! of. Updating builds or installs it again where it is: its switch and its data stay, and one
//! that fails leaves the one there as it was.
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use pengvin_gui::ModEntry;

use super::library::Entry;
use super::offer::Refusals;
use super::{Activity, App, post, s};
use crate::mod_browser::{self, ModStatus};
use crate::mod_builds::{self, Spec};

/// Where an update comes from.
#[derive(Clone)]
pub(super) enum Via {
    /// Built again from this program's source.
    Build(&'static Spec),
    /// Installed again from the catalog, by its entry's key there.
    Catalog(String),
    /// PengVIn's old build of Kerosene, replaced by the catalog's, by its entry's key there.
    Kerosene(String),
}

pub(super) struct Update {
    /// The row it updates.
    pub file: String,
    /// The version in the folder, and the one it updates to, where known.
    pub from: String,
    pub to: String,
    pub via: Via,
}

/// The updates to PengVIn's own builds among `entries`, the mods folder `root`'s: those whose
/// source in `checkout` declares a later version, when `refusals`, what this program's source said
/// about building into `root`, let them be built there.
pub(super) fn built(root: &Path, entries: &[Entry], checkout: &Path, refusals: &Refusals) -> Vec<Update> {
    entries
        .iter()
        .filter_map(|entry| {
            let spec = mod_builds::SPECS.iter().find(|spec| spec.built(root, &entry.file))?;
            let to = mod_builds::declared(checkout, spec)?;
            (refusals.builds(spec) && mod_builds::newer(&to, &entry.meta.version)).then(|| Update {
                file: entry.file.clone(),
                from: entry.meta.version.clone(),
                to,
                via: Via::Build(spec),
            })
        })
        .collect()
}

/// The updates the catalog has, by `statuses` (keyed by catalog entry), to the packages it
/// installed among `rows`. Only the entry from the source a package was installed from offers one.
fn catalogued(rows: &[ModEntry], statuses: &HashMap<String, ModStatus>) -> Vec<Update> {
    rows.iter()
        .filter_map(|row| {
            // An offer's row, `/<id>`, names no package.
            let (id, _) = row.file.split_once('/')?;
            let (key, installed_version, latest_version) = statuses.iter().find_map(|(key, status)| match status {
                ModStatus::UpdateAvailable { installed_version, latest_version } if mod_browser::key_id(key) == id => {
                    Some((key, installed_version, latest_version))
                }
                _ => None,
            })?;
            Some(Update {
                file: row.file.to_string(),
                from: installed_version.clone(),
                to: latest_version.clone(),
                via: Via::Catalog(key.clone()),
            })
        })
        .collect()
}

/// The catalog's Kerosene as the update to PengVIn's old build of it among `rows`, while the
/// catalog's isn't in the folder. Kerosene's port moved from PengVIn to the community mods, so
/// nothing else updates the old build.
fn kerosene_moved(rows: &[ModEntry], snapshot: Option<&mod_browser::CatalogSnapshot>, statuses: &HashMap<String, ModStatus>) -> Option<Update> {
    let item = snapshot?.catalog.entry(mod_browser::KEROSENE)?;
    if !matches!(statuses.get(mod_browser::KEROSENE), Some(ModStatus::NotInstalled)) {
        return None;
    }
    let row = rows.iter().find(|row| row.kerosene && mod_browser::OLD_KEROSENE.contains(&row.file.as_str()))?;
    Some(Update {
        file: row.file.to_string(),
        from: String::new(),
        to: item.version.clone(),
        via: Via::Kerosene(mod_browser::KEROSENE.to_owned()),
    })
}

impl Update {
    /// Puts it on its row: the version it updates to under the title, and what updating changes.
    pub(super) fn mark(&self, row: &mut ModEntry) {
        let to = Some(self.to.as_str()).filter(|to| !to.is_empty() && *to != self.from);
        if row.problem.is_empty() {
            row.caption = s(to.map_or_else(|| "Update available".to_owned(), |to| format!("Update to {to}")));
        }
        if let Via::Kerosene(_) = self.via {
            row.update = s("Switch to the community version of Kerosene and keep your settings.".to_owned());
            return;
        }
        row.update = s(match to {
            Some(to) if !self.from.is_empty() => format!("Updates {} to {to} and keeps your settings.", self.from),
            Some(to) => format!("Updates to {to} and keeps your settings."),
            None => "Gets its newest build and keeps your settings.".to_owned(),
        });
    }
}

impl App {
    /// Marks the listed rows that have an update: the builds the last read found, and the
    /// catalog's, once it is loaded.
    pub(super) fn mark_updates(&self) {
        let mut shelf = self.mods.borrow_mut();
        let shelf = &mut *shelf;
        shelf.updates.retain(|update| matches!(update.via, Via::Build(_)));
        shelf.updates.extend(catalogued(&shelf.all, &shelf.browser.statuses));
        shelf.updates.extend(kerosene_moved(&shelf.all, shelf.browser.snapshot.as_ref(), &shelf.browser.statuses));
    }

    /// Updates the row `file`, when it has an update and nothing else is running.
    pub(super) fn update_mod(&self, file: &str) {
        if self.state.borrow().activity != Activity::Idle || self.mods_ui().get_build_busy() || !self.app().get_free() {
            return self.fill_mods(None);
        }
        let (root, found) = {
            let shelf = self.mods.borrow();
            let found = shelf.updates.iter().find(|update| update.file == file).map(|update| (update.via.clone(), update.to.clone()));
            (shelf.root.clone(), found)
        };
        let (Some(root), Some((via, to))) = (root, found) else { return self.fill_mods(None) };
        match via {
            Via::Build(spec) => self.rebuild_mod(spec, root, file.to_owned(), to),
            Via::Catalog(id) => self.browser_update(&id),
            Via::Kerosene(id) => self.browser_move_kerosene(&id),
        }
    }

    /// Builds `spec` again off the UI thread over its build `file` in the mods folder `root`.
    fn rebuild_mod(&self, spec: &'static Spec, root: PathBuf, file: String, to: String) {
        let working = s(format!("Updating {}…", spec.name));
        self.mods_ui().set_build_busy(true);
        self.mods_ui().set_working(working.clone());
        self.app().set_message(working);
        std::thread::spawn(move || {
            let result = mod_builds::build_for_running(spec, &root).map_err(|why| format!("{why:#}"));
            post(move |app| app.mod_updated(spec, file, &to, result));
        });
    }

    /// What follows [`Self::rebuild_mod`]: the page says what it is now, or why it is as it was.
    pub(super) fn mod_updated(&self, spec: &Spec, file: String, to: &str, result: Result<(), String>) {
        self.mods_ui().set_build_busy(false);
        self.mods_ui().set_working(s(""));
        match result {
            Ok(()) => {
                self.app().set_message(s(""));
                self.app().set_success(s(format!("{} updated to {to}.", spec.name)));
                self.fill_mods(Some(file));
            }
            Err(why) => {
                self.app().set_message(s(why));
                self.fill_mods(None);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use pengvin_gui::slint::Model;

    use super::*;

    fn write(path: &Path, bytes: impl AsRef<[u8]>) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    #[test]
    fn a_build_of_pengvin_s_offers_the_later_version_its_source_declares() {
        use super::super::super::{AppWindow, Preferences, Snapshot, assemble};
        use super::super::kerosene::tests::library_at;

        let _surface = pengvin_gui::Offscreen::new(800, 600).expect("offscreen window");
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("mods");
        let checkout = home.path().join("checkout");
        let config = home.path().join("config.toml");
        // Kerosene 0.12.0 as PengVIn built it before Kerosene moved to the community mods, with the
        // player's settings: nothing updates it now.
        write(&root.join("Kerosene.so"), library_at("Kerosene", "ACDevkit", "0.12.0-alpha"));
        write(&root.join(".pengvin/data/Kerosene/settings.ini"), "language=fr-FR\n");
        // Cheat Menu 0.1.0 as PengVIn built it, and a Villain Wear 0.1.0 a player built.
        for (id, library, ours) in [("cheat-menu", "libcheat_menu.so", true), ("villain-wear", "libvillain_wear.so", false)] {
            write(&root.join(id).join("mod.toml"), format!("name = '{id}'\nversion = '0.1.0'\nlibrary = '{library}'\n"));
            write(&root.join(id).join(library), library_at(id, "PengVIn", "0.1.0"));
            if ours {
                write(&root.join(id).join(".pengvin-build"), "");
            }
        }
        write(&config, format!("[title]\nmods = '{}'\n", root.display()));
        let app = assemble(AppWindow::new().unwrap(), Preferences::fresh(home.path().join("gui.json")), None, None, None);
        app.state.borrow_mut().config = Some(config.clone());
        app.state.borrow_mut().snapshot = Some(Snapshot::read_from(Some(&config), None));
        let updated = || {
            let mut files: Vec<String> = app.mods_ui().get_items().iter().filter(|row| !row.update.is_empty()).map(|row| row.file.to_string()).collect();
            files.sort();
            files
        };

        // A checkout from before the move, with a later Kerosene in it.
        write(&checkout.join("mods/kerosene/upstream/src/version.h"), "#define KEROSENE_VERSION_STRING \"0.13.1-alpha\"\n");
        // (what the source declares for the others, whether it can build, the rows with an update)
        let cases: [(&str, Result<(), &str>, &[&str]); 4] = [
            ("0.2.0", Ok(()), &["cheat-menu/libcheat_menu.so"]),
            ("0.1.0", Ok(()), &[]),
            ("0.0.9", Ok(()), &[]),
            ("0.2.0", Err("No source here."), &[]),
        ];
        for (others, source, want) in cases {
            for id in ["cheat-menu", "villain-wear"] {
                write(&checkout.join("mods").join(id).join("mod.toml"), format!("name = '{id}'\nversion = '{others}'\n"));
            }
            {
                let mut shelf = app.mods.borrow_mut();
                shelf.source = Some(source.map_err(str::to_owned));
                shelf.checkout = Some(checkout.clone());
            }
            app.fill_mods_now();
            assert_eq!(updated(), want, "others {others}, {source:?}");
            if let Some(&first) = want.first() {
                app.mods_ui().set_chosen(app.mods_ui().get_items().iter().find(|row| row.file == first).unwrap());
                app.fill_mods_now();
                assert!(!app.mods_ui().get_chosen().update.is_empty(), "the chosen {first} says so too");
            }
        }
        assert_eq!(fs::read_to_string(root.join(".pengvin/data/Kerosene/settings.ini")).unwrap(), "language=fr-FR\n");
    }

    #[test]
    fn the_page_s_foot_stops_saying_a_mod_updates_once_its_build_ends() {
        use super::super::super::{AppWindow, Preferences, assemble};

        let _surface = pengvin_gui::Offscreen::new(800, 600).expect("offscreen window");
        let home = tempfile::tempdir().unwrap();
        let app = assemble(AppWindow::new().unwrap(), Preferences::fresh(home.path().join("gui.json")), None, None, None);
        let menu = mod_builds::spec("cheat-menu").unwrap();

        for result in [Ok(()), Err("Cheat Menu did not build.".to_owned())] {
            app.mods_ui().set_build_busy(true);
            app.mods_ui().set_working(s("Updating Cheat Menu…"));
            app.mod_updated(menu, "cheat-menu/libcheat_menu.so".to_owned(), "0.2.0", result.clone());
            assert!(!app.mods_ui().get_build_busy(), "{result:?}");
            assert!(app.mods_ui().get_working().is_empty(), "the page's foot still says it updates after {result:?}");
        }
    }

    #[test]
    fn an_installed_row_shows_the_update_the_catalog_has_for_the_package_it_installed() {
        let row = |file: &str, offered: bool| ModEntry { file: s(file), offered, ..ModEntry::default() };
        let rows = [
            row("palmshift/libpalmshift.so", false),
            row("vise/libvise.so", false),
            row("Loose.so", false),
            row("/cheat-menu", true),
        ];
        let update = |from: &str, to: &str| ModStatus::UpdateAvailable { installed_version: from.into(), latest_version: to.into() };
        let statuses: HashMap<String, ModStatus> = [
            ("palmshift".to_owned(), update("0.1.0", "0.1.1")),
            ("vise".to_owned(), ModStatus::Installed { version: "1.0.0".into(), managed: true }),
            ("Loose.so".to_owned(), update("1", "2")),
            ("cheat-menu".to_owned(), update("0.1.0", "0.2.0")),
        ]
        .into();

        let found: Vec<_> = catalogued(&rows, &statuses).into_iter().map(|update| (update.file, update.from, update.to)).collect();

        assert_eq!(found, [("palmshift/libpalmshift.so".to_owned(), "0.1.0".to_owned(), "0.1.1".to_owned())]);

        // VISE installed from an added source: that source's entry offers the update, by its key.
        // The same source's mod `other vise`, whose id ends like VISE's, offers nothing on VISE's row.
        let source = "https://git.gtahub.st/a/b@preview";
        let branch = mod_browser::entry_key(source, "vise");
        let mut statuses: HashMap<String, ModStatus> = [
            ("vise".to_owned(), ModStatus::OtherSource { version: "1.0.0".into() }),
            (mod_browser::entry_key(source, "other vise"), update("0.1.0", "0.2.0")),
        ]
        .into();
        assert!(catalogued(&rows, &statuses).is_empty());
        statuses.insert(branch.clone(), update("1.0.0", "1.1.0"));
        statuses.remove(&mod_browser::entry_key(source, "other vise"));
        let found = catalogued(&rows, &statuses);
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].file.as_str(), found[0].to.as_str()), ("vise/libvise.so", "1.1.0"));
        assert!(matches!(&found[0].via, Via::Catalog(key) if *key == branch));
    }

    #[test]
    fn the_old_kerosene_is_offered_the_catalog_s_until_that_is_installed() {
        let json = r#"{"schema": 1, "mods": [{"id": "kerosene", "name": "Kerosene", "version": "0.14.1-alpha",
            "library": "libkerosene.so", "path": "kerosene"}]}"#;
        let snapshot = mod_browser::CatalogSnapshot::builtin(
            mod_browser::SourceKind::GtaHub,
            String::new(),
            mod_browser::Catalog::parse(json).unwrap(),
        );
        let row = |file: &str, kerosene: bool| ModEntry { file: s(file), kerosene, ..ModEntry::default() };
        let status = |status: ModStatus| HashMap::from([(mod_browser::KEROSENE.to_owned(), status)]);
        let missing = status(ModStatus::NotInstalled);
        let there = status(ModStatus::Installed { version: "0.14.1-alpha".into(), managed: true });
        // (rows, the catalog, its status, the row offered the catalog's Kerosene)
        let cases: [(Vec<ModEntry>, Option<&mod_browser::CatalogSnapshot>, &HashMap<String, ModStatus>, Option<&str>); 6] = [
            (vec![row("Menu.so", false), row("Kerosene.so", true)], Some(&snapshot), &missing, Some("Kerosene.so")),
            (vec![row("Kerosene.so.disabled", true)], Some(&snapshot), &missing, Some("Kerosene.so.disabled")),
            (vec![row("Kerosene.so", true)], Some(&snapshot), &there, None),
            (vec![row("Kerosene.so", true)], None, &missing, None),
            (vec![row("Kerosene.so", false)], Some(&snapshot), &missing, None),
            (vec![row("MyKerosene.so", true)], Some(&snapshot), &missing, None),
        ];
        for (rows, snapshot, statuses, want) in cases {
            let found = kerosene_moved(&rows, snapshot, statuses);
            assert_eq!(found.as_ref().map(|update| update.file.as_str()), want);
            if let Some(update) = found {
                assert_eq!(update.to, "0.14.1-alpha");
                assert!(matches!(&update.via, Via::Kerosene(key) if key == mod_browser::KEROSENE));
                let mut marked = ModEntry::default();
                update.mark(&mut marked);
                assert_eq!(marked.caption.as_str(), "Update to 0.14.1-alpha");
                assert!(marked.update.contains("community"), "{}", marked.update);
            }
        }
    }
}
